//! Maps to: CC `utils/worktree.ts` worktree session shape used by
//! `components/WorktreeExitDialog.tsx`.
//!
//! Agent worktree creation/removal ports the git-backed and
//! `WorktreeCreate` hook-backed `createAgentWorktree` slice.
//! Session-mode helpers `createWorktreeForSession` / `keepWorktree` /
//! `cleanupWorktree` / `killTmuxSession` / `countWorktreeChanges` are live
//! for EnterWorktreeTool / ExitWorktreeTool.
//! `getCurrentWorktreeSession` / `restoreWorktreeSession` are live (process
//! cache) for `/clear` re-persist and ExitFlow wiring.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, RwLock};

const MAX_WORKTREE_SLUG_LENGTH: usize = 64;
static PR_URL_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)^https?://[^/]+/[^/]+/[^/]+/pull/(\d+)/?(?:[?#].*)?$")
        .expect("valid PR URL regex")
});
static PR_HASH_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^#(\d+)$").expect("valid PR hash regex"));

/// Maps to: CC `utils/worktree.ts` `WorktreeSession`.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeSession {
    pub original_cwd: String,
    pub worktree_path: String,
    pub worktree_name: String,
    pub worktree_branch: Option<String>,
    pub original_branch: Option<String>,
    pub original_head_commit: Option<String>,
    pub session_id: String,
    pub tmux_session_name: Option<String>,
    pub hook_based: Option<bool>,
    pub creation_duration_ms: Option<u64>,
    pub used_sparse_paths: Option<bool>,
}

/// Process-level current worktree session (CC `currentWorktreeSession`).
static CURRENT_WORKTREE_SESSION: LazyLock<RwLock<Option<WorktreeSession>>> =
    LazyLock::new(|| RwLock::new(None));

/// Maps to: CC `getCurrentWorktreeSession()`.
pub fn get_current_worktree_session() -> Option<WorktreeSession> {
    CURRENT_WORKTREE_SESSION
        .read()
        .ok()
        .and_then(|slot| slot.clone())
}

/// Maps to: CC `restoreWorktreeSession(session)`.
pub fn restore_worktree_session(session: Option<WorktreeSession>) {
    if let Ok(mut slot) = CURRENT_WORKTREE_SESSION.write() {
        *slot = session;
    }
}

/// Persistable subset written to session metadata (CC `saveWorktreeState` strip).
pub fn worktree_session_to_persisted_json(session: &WorktreeSession) -> serde_json::Value {
    serde_json::json!({
        "originalCwd": session.original_cwd,
        "worktreePath": session.worktree_path,
        "worktreeName": session.worktree_name,
        "worktreeBranch": session.worktree_branch,
        "originalBranch": session.original_branch,
        "originalHeadCommit": session.original_head_commit,
        "sessionId": session.session_id,
        "tmuxSessionName": session.tmux_session_name,
        "hookBased": session.hook_based,
    })
}

/// Maps to: CC `utils/worktree.ts` `createAgentWorktree(...)` return shape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentWorktreeInfo {
    pub worktree_path: String,
    pub worktree_branch: Option<String>,
    pub head_commit: Option<String>,
    pub git_root: Option<String>,
    pub hook_based: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WorktreeCreateResult {
    worktree_path: PathBuf,
    worktree_branch: String,
    head_commit: String,
    existed: bool,
}

/// Maps to: CC `utils/worktree.ts` `validateWorktreeSlug(...)`.
pub fn validate_worktree_slug(slug: &str) -> Result<(), String> {
    if slug.chars().count() > MAX_WORKTREE_SLUG_LENGTH {
        return Err(format!(
            "Invalid worktree name: must be {MAX_WORKTREE_SLUG_LENGTH} characters or fewer (got {})",
            slug.chars().count()
        ));
    }
    for segment in slug.split('/') {
        if segment == "." || segment == ".." {
            return Err(format!(
                "Invalid worktree name \"{slug}\": must not contain \".\" or \"..\" path segments"
            ));
        }
        if segment.is_empty()
            || !segment
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
        {
            return Err(format!(
                "Invalid worktree name \"{slug}\": each \"/\"-separated segment must be non-empty and contain only letters, digits, dots, underscores, and dashes"
            ));
        }
    }
    Ok(())
}

/// Maps to: CC `utils/worktree.ts` `flattenSlug(...)`.
pub fn flatten_worktree_slug(slug: &str) -> String {
    slug.replace('/', "+")
}

/// Maps to: CC `utils/worktree.ts` `worktreeBranchName(...)`.
pub fn worktree_branch_name(slug: &str) -> String {
    format!("worktree-{}", flatten_worktree_slug(slug))
}

/// Maps to: CC `utils/worktree.ts` `worktreesDir(...)`.
pub fn worktrees_dir(repo_root: impl AsRef<Path>) -> PathBuf {
    repo_root.as_ref().join(".claude").join("worktrees")
}

/// Maps to: CC `utils/worktree.ts` `worktreePathFor(...)`.
pub fn worktree_path_for(repo_root: impl AsRef<Path>, slug: &str) -> PathBuf {
    worktrees_dir(repo_root).join(flatten_worktree_slug(slug))
}

/// Maps to: CC `utils/worktree.ts` `generateTmuxSessionName(...)`.
pub fn generate_tmux_session_name(repo_path: impl AsRef<Path>, branch: &str) -> String {
    let repo_name = repo_path
        .as_ref()
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    format!("{repo_name}_{branch}").replace(['/', '.'], "_")
}

/// Maps to: CC `utils/worktree.ts` `parsePRReference(...)`.
pub fn parse_pr_reference(input: &str) -> Option<u64> {
    PR_URL_RE
        .captures(input)
        .and_then(|captures| captures.get(1))
        .or_else(|| {
            PR_HASH_RE
                .captures(input)
                .and_then(|captures| captures.get(1))
        })
        .and_then(|value| value.as_str().parse::<u64>().ok())
}

fn command_output(mut command: Command) -> anyhow::Result<(i32, String, String)> {
    let output = command.output()?;
    Ok((
        output.status.code().unwrap_or(1),
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    ))
}

/// Runs git the way CC worktree.ts does outside its fetches
/// (`execFileNoThrowWithCwd(gitExe(), args, { cwd })`): process.env with
/// nothing added.
fn git_command_output(cwd: &Path, args: &[&str]) -> anyhow::Result<(i32, String, String)> {
    let mut command = Command::new(crate::utils::git::git_exe());
    crate::utils::subprocess_env::apply_process_env_std(&mut command);
    command.args(args).current_dir(cwd);
    command_output(command)
}

/// Maps to: CC `execFileNoThrowWithCwd(gitExe(), args, { cwd })` as
/// `getOrCreateWorktree` calls it: the default 10-minute timeout, the final
/// newline stripped, a git that cannot start reading as code 1.
async fn exec_git(cwd: &Path, args: &[&str]) -> crate::utils::exec_file_no_throw::ExecFileOutput {
    crate::utils::exec_file_no_throw::exec_file_no_throw_with_cwd_options(
        &crate::utils::git::git_exe().to_string_lossy(),
        args,
        crate::utils::exec_file_no_throw::ExecFileWithCwdOptions {
            cwd: Some(cwd),
            ..Default::default()
        },
    )
    .await
}

/// Maps to: CC `worktree.ts:199-202` `GIT_NO_PROMPT_ENV` and the fetches'
/// `{ cwd, stdin: 'ignore', env: { ...process.env, ...GIT_NO_PROMPT_ENV } }`
/// (`:260`, `:269`, `:299`): no credential prompt can hang the fetch.
async fn exec_git_fetch(
    cwd: &Path,
    args: &[&str],
) -> crate::utils::exec_file_no_throw::ExecFileOutput {
    let env = [
        (
            std::ffi::OsString::from("GIT_TERMINAL_PROMPT"),
            Some(std::ffi::OsString::from("0")),
        ),
        (
            std::ffi::OsString::from("GIT_ASKPASS"),
            Some(std::ffi::OsString::new()),
        ),
    ];
    crate::utils::exec_file_no_throw::exec_file_no_throw_with_cwd_options(
        &crate::utils::git::git_exe().to_string_lossy(),
        args,
        crate::utils::exec_file_no_throw::ExecFileWithCwdOptions {
            cwd: Some(cwd),
            env: &env,
            stdin: crate::utils::exec_file_no_throw::ExecFileStdin::Ignore,
            ..Default::default()
        },
    )
    .await
}

/// Maps to: CC `utils/worktree.ts:235-370` `getOrCreateWorktree`: resume the
/// worktree when its `.git` pointer names a HEAD; otherwise create it on the
/// PR's head (`pr_number`), on `origin/<default branch>` — read from the
/// local ref when it exists, fetched when not — or on `HEAD` when that fetch
/// fails, sparse-checked-out when `worktree.sparsePaths` is set.
async fn get_or_create_worktree(
    repo_root: &Path,
    slug: &str,
    pr_number: Option<u64>,
) -> anyhow::Result<WorktreeCreateResult> {
    use crate::utils::string_utils::JsTrim as _;
    let worktree_path = worktree_path_for(repo_root, slug);
    let worktree_branch = worktree_branch_name(slug);

    // `:243-254`: the fast resume path reads the pointer file, no subprocess;
    // an empty SHA (an unresolvable symref) is no HEAD.
    if let Some(existing_head) =
        crate::utils::git::git_filesystem::read_worktree_head_sha(&worktree_path)
            .filter(|sha| !sha.is_empty())
    {
        return Ok(WorktreeCreateResult {
            worktree_path,
            worktree_branch,
            head_commit: existing_head,
            existed: true,
        });
    }

    // `:258`.
    let worktrees_dir = worktrees_dir(repo_root);
    std::fs::create_dir_all(&worktrees_dir).map_err(|error| {
        crate::utils::fs_operations::native_fs_error(error, "mkdir", &worktrees_dir, None)
    })?;

    let (base_branch, mut base_sha) = match pr_number {
        // `:264-276`.
        Some(pr_number) => {
            let fetched = exec_git_fetch(
                repo_root,
                &["fetch", "origin", &format!("pull/{pr_number}/head")],
            )
            .await;
            if fetched.code != 0 {
                let stderr = fetched.stderr.js_trim();
                anyhow::bail!(
                    "Failed to fetch PR #{pr_number}: {}",
                    if stderr.is_empty() {
                        "PR may not exist or the repository may not have a remote named \"origin\""
                    } else {
                        stderr
                    }
                );
            }
            ("FETCH_HEAD".to_string(), None)
        }
        // `:277-303`: a local `origin/<branch>` skips the fetch; a slightly
        // stale base is fine.
        None => {
            let default_branch = crate::utils::git::get_default_branch();
            let origin_ref = format!("origin/{default_branch}");
            let origin_sha = crate::utils::git::git_filesystem::resolve_git_dir(repo_root)
                .and_then(|git_dir| {
                    crate::utils::git::git_filesystem::resolve_ref(
                        &git_dir,
                        &format!("refs/remotes/origin/{default_branch}"),
                    )
                });
            match origin_sha {
                Some(origin_sha) => (origin_ref, Some(origin_sha)),
                None => {
                    let fetched =
                        exec_git_fetch(repo_root, &["fetch", "origin", &default_branch]).await;
                    let base_branch = if fetched.code == 0 {
                        origin_ref
                    } else {
                        "HEAD".to_string()
                    };
                    (base_branch, None)
                }
            }
        }
    };

    // `:305-318`: the fetched bases still need their SHA.
    if base_sha.is_none() {
        let parsed = exec_git(repo_root, &["rev-parse", &base_branch]).await;
        if parsed.code != 0 {
            anyhow::bail!("Failed to resolve base branch \"{base_branch}\": git rev-parse failed");
        }
        base_sha = Some(parsed.stdout.js_trim().to_string());
    }
    let head_commit = base_sha.unwrap_or_default();

    // `:320-333`: `-B` resets an orphan branch a removed worktree left.
    let sparse_paths = crate::utils::settings::get_initial_settings()
        .worktree
        .as_ref()
        .and_then(|worktree| worktree.sparse_paths.clone())
        .filter(|paths| !paths.is_empty());
    let worktree_path_arg = worktree_path.to_string_lossy().to_string();
    let mut add_args = vec!["worktree", "add"];
    if sparse_paths.is_some() {
        add_args.push("--no-checkout");
    }
    add_args.extend(["-B", &worktree_branch, &worktree_path_arg, &base_branch]);
    let created = exec_git(repo_root, &add_args).await;
    if created.code != 0 {
        anyhow::bail!("Failed to create worktree: {}", created.stderr);
    }

    // `:335-363`: a registered worktree whose checkout failed would resume
    // as an empty tree; it is torn down before the error propagates.
    if let Some(sparse_paths) = sparse_paths {
        let tear_down = async |message: String| -> anyhow::Error {
            exec_git(
                repo_root,
                &["worktree", "remove", "--force", &worktree_path_arg],
            )
            .await;
            anyhow::Error::msg(message)
        };
        let mut sparse_args = vec!["sparse-checkout", "set", "--cone", "--"];
        sparse_args.extend(sparse_paths.iter().map(String::as_str));
        let sparse = exec_git(&worktree_path, &sparse_args).await;
        if sparse.code != 0 {
            return Err(tear_down(format!(
                "Failed to configure sparse-checkout: {}",
                sparse.stderr
            ))
            .await);
        }
        let checkout = exec_git(&worktree_path, &["checkout", "HEAD"]).await;
        if checkout.code != 0 {
            return Err(tear_down(format!(
                "Failed to checkout sparse worktree: {}",
                checkout.stderr
            ))
            .await);
        }
    }

    Ok(WorktreeCreateResult {
        worktree_path,
        worktree_branch,
        head_commit,
        existed: false,
    })
}

/// Maps to: CC `worktree.ts:943-947`: `utimes(worktreePath, now, now)`, so the
/// stale-worktree cleanup does not take a resumed worktree past the cutoff;
/// by path, as libuv does it.
fn bump_worktree_mtime(worktree_path: &Path) -> anyhow::Result<()> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_millis() as f64);
    crate::utils::lockfile::set_mtime(worktree_path, now_ms).map_err(|error| {
        crate::utils::fs_operations::native_fs_error(error, "utime", worktree_path, None).into()
    })
}

/// Maps to: CC `utils/worktree.ts:90-92` `mkdirRecursive`, through the
/// filesystem implementation's recursive `mkdir`, in Node's words.
fn mkdir_recursive(dir_path: &Path) -> std::io::Result<()> {
    crate::utils::fs_operations::get_fs_implementation().mkdir_sync(dir_path, None)
}

/// `fs.promises.copyFile(src, dest)`, through the filesystem
/// implementation's: a destination that resolves to the source itself (a
/// symlinked directory) is left alone, as libuv does, not truncated.
fn copy_file(src: &Path, dest: &Path) -> std::io::Result<()> {
    crate::utils::fs_operations::get_fs_implementation().copy_file_sync(src, dest)
}

/// Maps to: CC `utils/worktree.ts:102-138` `symlinkDirectories`: each named
/// directory of the main repository linked into the worktree, so large ones
/// (`node_modules`) are not duplicated. A missing source or an existing
/// destination is expected and skipped quietly.
fn symlink_directories(repo_root_path: &Path, worktree_path: &Path, dirs_to_symlink: &[String]) {
    for dir in dirs_to_symlink {
        // Validate the directory doesn't escape the repository.
        if crate::utils::path::contains_path_traversal(dir) {
            crate::utils::debug::log_for_debugging_with_level(
                &format!("Skipping symlink for \"{dir}\": path traversal detected"),
                crate::utils::debug::DebugLogLevel::Warn,
            );
            continue;
        }

        // Node's `path.join` concatenates: an absolute entry stays inside
        // both trees (`Path::join` would replace them).
        let source_path =
            crate::utils::fs_operations::native::join_path(repo_root_path, Path::new(dir));
        let dest_path =
            crate::utils::fs_operations::native::join_path(worktree_path, Path::new(dir));

        // `fs/promises.symlink(sourcePath, destPath, 'dir')`.
        let linked = crate::utils::fs_operations::native::symlink(
            &source_path,
            &dest_path,
            Some(crate::utils::fs_operations::SymlinkType::Dir),
        );
        match linked {
            Ok(()) => crate::utils::debug::log_for_debugging(&format!(
                "Symlinked {dir} from main repository to worktree to avoid disk bloat"
            )),
            Err(error) => {
                let code = crate::utils::errors::io_errno_code(&error);
                if !matches!(code, Some("ENOENT" | "EEXIST")) {
                    let error = crate::utils::fs_operations::native_fs_error(
                        error,
                        "symlink",
                        &source_path,
                        Some(&dest_path),
                    );
                    crate::utils::debug::log_for_debugging_with_level(
                        &format!(
                            "Failed to symlink {dir} ({}): {error}",
                            code.unwrap_or("unknown")
                        ),
                        crate::utils::debug::DebugLogLevel::Warn,
                    );
                }
            }
        }
    }
}

/// Maps to: CC `utils/worktree.ts:391-504` `copyWorktreeIncludeFiles`: the
/// gitignored files `.worktreeinclude` names (gitignore syntax), copied from
/// the repository into the worktree; the relative paths copied.
///
/// One `git ls-files --others --ignored --exclude-standard --directory`
/// lists the gitignored entries with wholly ignored directories collapsed;
/// a collapsed directory is expanded with a second, scoped `ls-files` only
/// when a pattern names a path inside it, falls under an anchored glob's
/// literal prefix, or matches it itself.
pub async fn copy_worktree_include_files(
    repo_root: &Path,
    worktree_path: &Path,
) -> anyhow::Result<Vec<String>> {
    use crate::utils::string_utils::JsTrim as _;
    let Ok(include_bytes) = std::fs::read(repo_root.join(".worktreeinclude")) else {
        return Ok(Vec::new());
    };
    let include_content = String::from_utf8_lossy(&include_bytes).into_owned();

    let patterns = include_content
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).js_trim())
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect::<Vec<_>>();
    if patterns.is_empty() {
        return Ok(Vec::new());
    }

    let gitignored = exec_git(
        repo_root,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ],
    )
    .await;
    if gitignored.code != 0 || gitignored.stdout.js_trim().is_empty() {
        return Ok(Vec::new());
    }

    let entries = gitignored
        .stdout
        .js_trim()
        .split('\n')
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    let mut matcher = crate::utils::ignore::ignore();
    matcher.add(include_content.as_str());

    // `--directory` gives collapsed directories a trailing slash; everything
    // else is a file.
    let collapsed_dirs = entries
        .iter()
        .filter(|entry| entry.ends_with('/'))
        .collect::<Vec<_>>();
    let mut files = Vec::new();
    for entry in entries.iter().filter(|entry| !entry.ends_with('/')) {
        if matcher.ignores(entry)? {
            files.push(entry.clone());
        }
    }

    let mut dirs_to_expand = Vec::new();
    for dir in collapsed_dirs {
        let named = patterns.iter().any(|pattern| {
            let normalized = pattern.strip_prefix('/').unwrap_or(pattern);
            // Literal prefix: the pattern starts with the collapsed dir.
            if normalized.starts_with(dir.as_str()) {
                return true;
            }
            // Anchored glob: the dir falls under the literal prefix.
            normalized
                .find(['*', '?', '['])
                .filter(|glob_index| *glob_index > 0)
                .is_some_and(|glob_index| dir.starts_with(&normalized[..glob_index]))
        });
        if named || matcher.ignores(&dir[..dir.len() - 1])? {
            dirs_to_expand.push(dir.as_str());
        }
    }
    if !dirs_to_expand.is_empty() {
        let mut args = vec![
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--",
        ];
        args.extend(dirs_to_expand);
        let expanded = exec_git(repo_root, &args).await;
        if expanded.code == 0 && !expanded.stdout.js_trim().is_empty() {
            for file in expanded.stdout.js_trim().split('\n') {
                if !file.is_empty() && matcher.ignores(file)? {
                    files.push(file.to_string());
                }
            }
        }
    }

    let mut copied = Vec::new();
    for relative_path in files {
        let src_path =
            crate::utils::fs_operations::native::join_path(repo_root, Path::new(&relative_path));
        let dest_path = crate::utils::fs_operations::native::join_path(
            worktree_path,
            Path::new(&relative_path),
        );
        let result = dest_path
            .parent()
            .map_or(Ok(()), mkdir_recursive)
            .and_then(|()| copy_file(&src_path, &dest_path));
        match result {
            Ok(()) => copied.push(relative_path),
            Err(error) => crate::utils::debug::log_for_debugging_with_level(
                &format!("Failed to copy {relative_path} to worktree: {error}"),
                crate::utils::debug::DebugLogLevel::Warn,
            ),
        }
    }

    if !copied.is_empty() {
        crate::utils::debug::log_for_debugging(&format!(
            "Copied {} files from .worktreeinclude: {}",
            copied.len(),
            copied.join(", ")
        ));
    }

    Ok(copied)
}

/// Maps to: CC `utils/worktree.ts:510-624` `performPostCreationSetup`, for a
/// newly created worktree: the local settings copied in, git hooks taken
/// from the main repository, the configured directories symlinked, the
/// `.worktreeinclude` files copied. The commit attribution hook behind
/// `COMMIT_ATTRIBUTION` (`:603-623`) is off in this build
/// (`scripts/build.ts:66`).
async fn perform_post_creation_setup(repo_root: &Path, worktree_path: &Path) -> anyhow::Result<()> {
    // `:514-534`: settings.local.json, which may hold secrets, follows the
    // worktree; a missing one is expected.
    let local_settings_relative_path =
        crate::utils::settings::get_relative_settings_file_path_for_source(
            crate::utils::settings::SettingSource::Local,
        );
    let source_settings_local = crate::utils::fs_operations::native::join_path(
        repo_root,
        Path::new(local_settings_relative_path),
    );
    let dest_settings_local = crate::utils::fs_operations::native::join_path(
        worktree_path,
        Path::new(local_settings_relative_path),
    );
    let copied = dest_settings_local
        .parent()
        .map_or(Ok(()), mkdir_recursive)
        .and_then(|()| copy_file(&source_settings_local, &dest_settings_local));
    match copied {
        Ok(()) => crate::utils::debug::log_for_debugging(&format!(
            "Copied settings.local.json to worktree: {}",
            dest_settings_local.display()
        )),
        Err(error) if crate::utils::errors::io_errno_code(&error) != Some("ENOENT") => {
            crate::utils::debug::log_for_debugging_with_level(
                &format!("Failed to copy settings.local.json: {error}"),
                crate::utils::debug::DebugLogLevel::Warn,
            );
        }
        Err(_) => {}
    }

    // `:536-578`: the worktree uses the main repository's hooks (`.husky` or
    // `.git/hooks`), which fixes hooks with relative paths. The value lands
    // in the shared `.git/config`, so a matching one skips the subprocess.
    let husky_path = repo_root.join(".husky");
    let git_hooks_path = repo_root.join(".git").join("hooks");
    let hooks_path = [&husky_path, &git_hooks_path]
        .into_iter()
        .find(|candidate| std::fs::metadata(candidate).is_ok_and(|stats| stats.is_dir()));
    if let Some(hooks_path) = hooks_path {
        let hooks_path = hooks_path.to_string_lossy().to_string();
        let config_dir =
            crate::utils::git::git_filesystem::resolve_git_dir(repo_root).map(|git_dir| {
                crate::utils::git::git_filesystem::get_common_dir(&git_dir).unwrap_or(git_dir)
            });
        let existing = config_dir.and_then(|config_dir| {
            crate::utils::git::git_config_parser::parse_git_config_value(
                &config_dir,
                "core",
                None,
                "hooksPath",
            )
        });
        if existing.as_deref() != Some(hooks_path.as_str()) {
            let configured =
                exec_git(worktree_path, &["config", "core.hooksPath", &hooks_path]).await;
            if configured.code == 0 {
                crate::utils::debug::log_for_debugging(&format!(
                    "Configured worktree to use hooks from main repository: {hooks_path}"
                ));
            } else {
                crate::utils::debug::log_for_debugging_with_level(
                    &format!("Failed to configure hooks path: {}", configured.stderr),
                    crate::utils::debug::DebugLogLevel::Error,
                );
            }
        }
    }

    // `:580-585`: symlinked directories, opt-in.
    let dirs_to_symlink = crate::utils::settings::get_initial_settings()
        .worktree
        .as_ref()
        .and_then(|worktree| worktree.symlink_directories.clone())
        .unwrap_or_default();
    if !dirs_to_symlink.is_empty() {
        symlink_directories(repo_root, worktree_path, &dirs_to_symlink);
    }

    // `:587-588`: best-effort copies.
    copy_worktree_include_files(repo_root, worktree_path).await?;
    Ok(())
}

/// The WorktreeCreate hook table, or `None` when CC's `hasWorktreeCreateHook()`
/// is false.
///
/// Maps to: CC `utils/hooks.ts:4910-4920#hasWorktreeCreateHook` — the
/// allowed-sources snapshot (`getHooksFromAllowedSources`: managed-only,
/// strict plugin-only and `disableAllHooks` fall back to policy hooks) plus
/// registered hooks, plugin ones skipped when managed-only — and `:4928-4941`
/// `executeWorktreeCreateHook`, which runs them through
/// `executeHooksOutsideREPL`, adding the main session's hooks
/// (`getHooksConfig`). The policy `disableAllHooks` and trust gates stay with
/// the executor.
fn load_worktree_hooks_config_and_context(
    cwd: &Path,
) -> Option<(
    crate::services::hooks::RegisteredHooks,
    crate::services::hooks::HookContext,
    Vec<(String, String)>,
)> {
    if !crate::services::hooks::worktree::has_worktree_create_hook(
        &crate::services::hooks::load_hooks_config().config,
    ) {
        return None;
    }
    let config = crate::services::hooks::load_hooks_config_with_session_hooks(
        &crate::bootstrap::state::get_session_id(),
    );
    let cwd = cwd.display().to_string();
    let hook_context = crate::services::hooks::HookContext {
        cwd,
        ..Default::default()
    };
    Some((config, hook_context, Vec::new()))
}

/// Maps to: CC `utils/worktree.ts` `createAgentWorktree(...)`.
///
/// Official `WorktreeCreate` hooks take precedence over git worktrees so custom
/// VCS backends can provide the isolation directory; the git fallback is
/// [`get_or_create_worktree`], as CC's.
///
/// The repository lookup base is CC's `getCwd()` (`worktree.ts:926`
/// `findCanonicalGitRoot(getCwd())`): inside an agent its own override, else
/// the global cwd state.
pub async fn create_agent_worktree(slug: &str) -> anyhow::Result<AgentWorktreeInfo> {
    let cwd = crate::utils::cwd::get_cwd();
    create_agent_worktree_from_cwd(slug, &cwd).await
}

/// Maps to: CC `utils/worktree.ts:902-952` `createAgentWorktree(...)` with the
/// `getCwd()` lookup base passed in for the git root and the hooks. Rust-only
/// split; the callers other than [`create_agent_worktree`] are tests. The
/// default branch is still the global cwd's repository's, as CC's cached
/// `getDefaultBranch()` reads it.
pub async fn create_agent_worktree_from_cwd(
    slug: &str,
    cwd: &Path,
) -> anyhow::Result<AgentWorktreeInfo> {
    validate_worktree_slug(slug).map_err(anyhow::Error::msg)?;

    if let Some((config, hook_context, base_env)) = load_worktree_hooks_config_and_context(cwd) {
        if crate::services::hooks::worktree::has_worktree_create_hook(&config) {
            let base_input = crate::services::hooks::create_base_hook_input(&hook_context);
            let hook_result = crate::services::hooks::worktree::execute_worktree_create_hook(
                &config, slug, base_input, base_env,
            )
            .await
            .map_err(anyhow::Error::msg)?;
            crate::utils::debug::log_for_debugging(&format!(
                "Created hook-based agent worktree at: {}",
                hook_result.worktree_path
            ));
            return Ok(AgentWorktreeInfo {
                worktree_path: hook_result.worktree_path,
                worktree_branch: None,
                head_commit: None,
                git_root: None,
                hook_based: Some(true),
            });
        }
    }

    let git_root = crate::utils::git::find_canonical_git_root(cwd).ok_or_else(|| {
        anyhow::anyhow!(
            "Cannot create agent worktree: not in a git repository and no WorktreeCreate hooks are configured. Configure WorktreeCreate/WorktreeRemove hooks in settings.json to use worktree isolation with other VCS systems."
        )
    })?;
    let created = get_or_create_worktree(&git_root, slug, None).await?;
    if !created.existed {
        crate::utils::debug::log_for_debugging(&format!(
            "Created agent worktree at: {} on branch: {}",
            created.worktree_path.display(),
            created.worktree_branch
        ));
        perform_post_creation_setup(&git_root, &created.worktree_path).await?;
    } else {
        bump_worktree_mtime(&created.worktree_path)?;
        crate::utils::debug::log_for_debugging(&format!(
            "Resuming existing agent worktree at: {}",
            created.worktree_path.display()
        ));
    }
    Ok(AgentWorktreeInfo {
        worktree_path: created.worktree_path.to_string_lossy().to_string(),
        worktree_branch: Some(created.worktree_branch),
        head_commit: Some(created.head_commit),
        git_root: Some(git_root.to_string_lossy().to_string()),
        hook_based: None,
    })
}

/// Maps to: CC `utils/worktree.ts` `removeAgentWorktree(...)`.
pub fn remove_agent_worktree(
    worktree_path: &str,
    worktree_branch: Option<&str>,
    git_root: Option<&str>,
    hook_based: Option<bool>,
) -> bool {
    if hook_based.unwrap_or(false) {
        return false;
    }
    let Some(git_root) = git_root else {
        return false;
    };
    let root = Path::new(git_root);
    let Ok((remove_code, _stdout, _stderr)) =
        git_command_output(root, &["worktree", "remove", "--force", worktree_path])
    else {
        return false;
    };
    if remove_code != 0 {
        return false;
    }
    if let Some(branch) = worktree_branch {
        let _ = git_command_output(root, &["branch", "-D", branch]);
    }
    true
}

/// Maps to: CC `EPHEMERAL_WORKTREE_PATTERNS`: the throwaway slugs of the Agent
/// tool, workflows, the bridge and template jobs. Exact shapes, so a worktree
/// the user named is never swept.
fn is_ephemeral_worktree_slug(slug: &str) -> bool {
    static PATTERNS: LazyLock<regex::RegexSet> = LazyLock::new(|| {
        regex::RegexSet::new([
            r"^agent-a[0-9a-f]{7}$",
            r"^wf_[0-9a-f]{8}-[0-9a-f]{3}-[0-9]+$",
            r"^wf-[0-9]+$",
            r"^bridge-[A-Za-z0-9_]+(-[A-Za-z0-9_]+)*$",
            r"^job-[a-zA-Z0-9._-]{1,55}-[0-9a-f]{8}$",
        ])
        .expect("ephemeral worktree patterns")
    });
    PATTERNS.is_match(slug)
}

/// Maps to: CC `utils/worktree.ts#cleanupStaleAgentWorktrees`: the agent and
/// workflow worktrees a killed process left, older than the cutoff. It fails
/// closed: a tracked change, a commit no remote has, or a git that cannot say
/// keeps the worktree. Returns how many were removed.
pub fn cleanup_stale_agent_worktrees(cutoff_date: std::time::SystemTime) -> usize {
    let Some(git_root) = crate::utils::git::find_canonical_git_root(&crate::utils::cwd::get_cwd())
    else {
        return 0;
    };
    let dir = worktrees_dir(&git_root);
    let fs = crate::utils::fs_operations::get_fs_implementation();
    let Ok(entries) = fs.readdir_sync(&dir) else {
        return 0;
    };
    let current_path = get_current_worktree_session().map(|session| session.worktree_path);
    let root = git_root.to_string_lossy();
    let mut removed = 0;

    for entry in entries {
        let slug = entry.name.to_string_lossy();
        if !is_ephemeral_worktree_slug(&slug) {
            continue;
        }
        let worktree_path = dir.join(&entry.name);
        let path_text = worktree_path.to_string_lossy();
        if current_path.as_deref() == Some(path_text.as_ref()) {
            continue;
        }
        let stale = fs
            .stat_sync(&worktree_path)
            .and_then(|stats| stats.mtime())
            .is_ok_and(|modified| modified < cutoff_date);
        if !stale {
            continue;
        }
        // Both must succeed and print nothing. `-uno`: untracked files in a
        // month-old crashed agent's worktree are build output.
        let silent = |args: &[&str]| {
            git_command_output(&worktree_path, args)
                .is_ok_and(|(code, stdout, _)| code == 0 && stdout.trim().is_empty())
        };
        if !silent(&["--no-optional-locks", "status", "--porcelain", "-uno"])
            || !silent(&["rev-list", "--max-count=1", "HEAD", "--not", "--remotes"])
        {
            continue;
        }
        if remove_agent_worktree(
            &path_text,
            Some(&worktree_branch_name(&slug)),
            Some(&root),
            None,
        ) {
            removed += 1;
        }
    }

    if removed > 0 {
        let _ = git_command_output(&git_root, &["worktree", "prune"]);
        crate::utils::debug::log_for_debugging(&format!(
            "cleanupStaleAgentWorktrees: removed {removed} stale worktree(s)"
        ));
    }
    removed
}

/// Maps to: CC `utils/worktree.ts` `hasWorktreeChanges(...)`.
pub fn has_worktree_changes(worktree_path: &str, head_commit: &str) -> bool {
    let path = Path::new(worktree_path);
    let Ok((status_code, status_stdout, _stderr)) =
        git_command_output(path, &["status", "--porcelain"])
    else {
        return true;
    };
    if status_code != 0 || !status_stdout.trim().is_empty() {
        return true;
    }
    let range = format!("{head_commit}..HEAD");
    let Ok((rev_code, rev_stdout, _stderr)) =
        git_command_output(path, &["rev-list", "--count", &range])
    else {
        return true;
    };
    if rev_code != 0 {
        return true;
    }
    // CC `worktree.ts:1168` `parseInt(revListOutput.trim(), 10) > 0`: output
    // that is not a number counts as no commits.
    crate::utils::string_utils::js_parse_int(&rev_stdout, Some(10)) > 0.0
}

/// Maps to: CC `ExitWorktreeTool.countWorktreeChanges` return shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorktreeChangeSummary {
    pub changed_files: u64,
    pub commits: u64,
}

/// Maps to: CC `ExitWorktreeTool.countWorktreeChanges` — fail-closed (`None` =
/// unknown, treat as unsafe).
pub fn count_worktree_changes(
    worktree_path: &str,
    original_head_commit: Option<&str>,
) -> Option<WorktreeChangeSummary> {
    let path = Path::new(worktree_path);
    let (status_code, status_stdout, _stderr) =
        git_command_output(path, &["status", "--porcelain"]).ok()?;
    if status_code != 0 {
        return None;
    }
    let changed_files = status_stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count() as u64;
    let Some(original_head_commit) = original_head_commit.filter(|s| !s.is_empty()) else {
        // git status succeeded → git repo, but no baseline → fail-closed.
        return None;
    };
    let range = format!("{original_head_commit}..HEAD");
    let (rev_code, rev_stdout, _stderr) =
        git_command_output(path, &["rev-list", "--count", &range]).ok()?;
    if rev_code != 0 {
        return None;
    }
    // CC `ExitWorktreeTool.ts:110` `parseInt(revList.stdout.trim(), 10) || 0`.
    let commits = crate::utils::string_utils::js_parse_int(&rev_stdout, Some(10));
    let commits = if commits.is_nan() { 0 } else { commits as u64 };
    Some(WorktreeChangeSummary {
        changed_files,
        commits,
    })
}

/// Maps to: CC `utils/worktree.ts` `killTmuxSession(...)`.
pub fn kill_tmux_session(session_name: &str) -> bool {
    let mut command = Command::new("tmux");
    // CC killTmuxSession: execFileNoThrow, so process.env.
    crate::utils::subprocess_env::apply_process_env_std(&mut command);
    command.args(["kill-session", "-t", session_name]);
    match command_output(command) {
        Ok((code, _, _)) => code == 0,
        Err(_) => false,
    }
}

/// Maps to: CC `utils/worktree.ts:702-778` `createWorktreeForSession(...)`.
///
/// Creates (or resumes) a session-scoped worktree and records
/// [`CURRENT_WORKTREE_SESSION`]. Caller is responsible for `chdir` /
/// `setOriginalCwd` / prompt cache invalidation (EnterWorktreeTool.call).
/// Unlike an agent's, the session worktree is made under the git root of
/// the cwd as it is (`findGitRoot`), a worktree's own included.
pub async fn create_worktree_for_session(
    session_id: &str,
    slug: &str,
    tmux_session_name: Option<String>,
    pr_number: Option<u64>,
) -> anyhow::Result<WorktreeSession> {
    // `:708-710`: before the hook branch, which hands hooks the raw slug.
    validate_worktree_slug(slug).map_err(anyhow::Error::msg)?;
    // `:712` `const originalCwd = getCwd()`.
    let cwd = crate::utils::cwd::get_cwd();
    let original_cwd = cwd.to_string_lossy().to_string();

    let hook_worktree_path = match load_worktree_hooks_config_and_context(&cwd) {
        Some((config, hook_context, base_env))
            if crate::services::hooks::worktree::has_worktree_create_hook(&config) =>
        {
            let base_input = crate::services::hooks::create_base_hook_input(&hook_context);
            let hook_result = crate::services::hooks::worktree::execute_worktree_create_hook(
                &config, slug, base_input, base_env,
            )
            .await
            .map_err(anyhow::Error::msg)?;
            crate::utils::debug::log_for_debugging(&format!(
                "Created hook-based worktree at: {}",
                hook_result.worktree_path
            ));
            Some(hook_result.worktree_path)
        }
        _ => None,
    };
    let session = match hook_worktree_path {
        // `:715-729`.
        Some(worktree_path) => WorktreeSession {
            original_cwd,
            worktree_path,
            worktree_name: slug.to_string(),
            session_id: session_id.to_string(),
            tmux_session_name,
            hook_based: Some(true),
            ..Default::default()
        },
        // `:729-769`.
        None => {
            let git_root = crate::utils::git::find_git_root(&cwd).ok_or_else(|| {
                anyhow::anyhow!(
                    "Cannot create a worktree: not in a git repository and no WorktreeCreate hooks are configured. Configure WorktreeCreate/WorktreeRemove hooks in settings.json to use worktree isolation with other VCS systems."
                )
            })?;
            let original_branch = crate::utils::git::get_branch();
            let create_start = std::time::Instant::now();
            let created = get_or_create_worktree(&git_root, slug, pr_number).await?;
            let creation_duration_ms = if created.existed {
                crate::utils::debug::log_for_debugging(&format!(
                    "Resuming existing worktree at: {}",
                    created.worktree_path.display()
                ));
                None
            } else {
                crate::utils::debug::log_for_debugging(&format!(
                    "Created worktree at: {} on branch: {}",
                    created.worktree_path.display(),
                    created.worktree_branch
                ));
                perform_post_creation_setup(&git_root, &created.worktree_path).await?;
                Some(create_start.elapsed().as_millis() as u64)
            };
            WorktreeSession {
                original_cwd,
                worktree_path: created.worktree_path.to_string_lossy().to_string(),
                worktree_name: slug.to_string(),
                worktree_branch: Some(created.worktree_branch),
                original_branch: Some(original_branch),
                original_head_commit: Some(created.head_commit),
                session_id: session_id.to_string(),
                tmux_session_name,
                hook_based: None,
                creation_duration_ms,
                used_sparse_paths: Some(
                    crate::utils::settings::get_initial_settings()
                        .worktree
                        .as_ref()
                        .and_then(|worktree| worktree.sparse_paths.as_ref())
                        .is_some_and(|paths| !paths.is_empty()),
                ),
            }
        }
    };
    restore_worktree_session(Some(session.clone()));
    // Maps to: CC `worktree.ts:772-775` — the whole session object persists
    // into the project config for cross-restart recovery.
    let persisted = session.clone();
    let _ = crate::utils::config::save_current_project_config(move |config| {
        config.active_worktree_session = Some(persisted.clone());
    });
    Ok(session)
}

/// Maps to: CC `utils/worktree.ts` `keepWorktree()` — chdir back, clear session,
/// leave worktree on disk.
pub fn keep_worktree() {
    let Some(session) = get_current_worktree_session() else {
        return;
    };
    // CC wraps the whole body in try/catch (:785-811): a failing
    // `process.chdir(originalCwd)` throws into the catch and NOTHING after
    // it runs — the session stays set and the config slot stays populated.
    if std::env::set_current_dir(&session.original_cwd).is_err() {
        return;
    }
    restore_worktree_session(None);
    // Maps to: CC `worktree.ts:795-798` — clear the persisted session slot.
    let _ = crate::utils::config::save_current_project_config(|config| {
        config.active_worktree_session = None;
    });
}

/// Maps to: CC `utils/worktree.ts` `cleanupWorktree()` — chdir back, remove
/// worktree/branch (git) or leave hook-based path, clear session.
pub fn cleanup_worktree() {
    let Some(session) = get_current_worktree_session() else {
        return;
    };
    let original = session.original_cwd.clone();
    // CC wraps the whole body in try/catch (:818-869): a failing
    // `process.chdir(originalCwd)` throws into the catch and nothing after
    // it runs — no removal, session stays set, config slot stays populated.
    if std::env::set_current_dir(&original).is_err() {
        return;
    }

    if !session.hook_based.unwrap_or(false) {
        let git_root = crate::utils::git::find_canonical_git_root(Path::new(&original))
            .map(|p| p.to_string_lossy().to_string());
        let _ = remove_agent_worktree(
            &session.worktree_path,
            session.worktree_branch.as_deref(),
            git_root.as_deref(),
            session.hook_based,
        );
    }
    // The hook-based branch above leaves the directory best-effort when hook
    // execution is not fully wired (matches CC's warn branch); both branches
    // fall through to the shared teardown like CC's single try-block tail.
    restore_worktree_session(None);
    // Maps to: CC `worktree.ts:861-864` — clear the persisted session slot.
    let _ = crate::utils::config::save_current_project_config(|config| {
        config.active_worktree_session = None;
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeExitAction {
    Keep,
    KeepWithTmux,
    KeepKillTmux,
    Remove,
    RemoveWithTmux,
}

impl WorktreeExitAction {
    pub fn value(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::KeepWithTmux => "keep-with-tmux",
            Self::KeepKillTmux => "keep-kill-tmux",
            Self::Remove => "remove",
            Self::RemoveWithTmux => "remove-with-tmux",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeExitOption {
    pub label: String,
    pub value: String,
    pub description: String,
}

pub fn worktree_exit_action_from_value(value: &str) -> Option<WorktreeExitAction> {
    match value {
        "keep" => Some(WorktreeExitAction::Keep),
        "keep-with-tmux" => Some(WorktreeExitAction::KeepWithTmux),
        "keep-kill-tmux" => Some(WorktreeExitAction::KeepKillTmux),
        "remove" => Some(WorktreeExitAction::Remove),
        "remove-with-tmux" => Some(WorktreeExitAction::RemoveWithTmux),
        _ => None,
    }
}

/// Maps to: CC `components/WorktreeExitDialog.tsx` subtitle construction.
pub fn worktree_exit_subtitle(
    session: &WorktreeSession,
    changed_file_count: usize,
    commit_count: usize,
) -> String {
    let branch_name = session.worktree_branch.clone().unwrap_or_default();
    let has_uncommitted = changed_file_count > 0;
    let has_commits = commit_count > 0;

    if has_uncommitted && has_commits {
        format!(
            "You have {changed_file_count} uncommitted {} and {commit_count} {} on {branch_name}. All will be lost if you remove.",
            if changed_file_count == 1 {
                "file"
            } else {
                "files"
            },
            if commit_count == 1 {
                "commit"
            } else {
                "commits"
            },
        )
    } else if has_uncommitted {
        format!(
            "You have {changed_file_count} uncommitted {}. These will be lost if you remove the worktree.",
            if changed_file_count == 1 {
                "file"
            } else {
                "files"
            },
        )
    } else if has_commits {
        format!(
            "You have {commit_count} {} on {branch_name}. The branch will be deleted if you remove the worktree.",
            if commit_count == 1 {
                "commit"
            } else {
                "commits"
            },
        )
    } else {
        "You are working in a worktree. Keep it to continue working there, or remove it to clean up."
            .to_string()
    }
}

/// Maps to: CC `components/WorktreeExitDialog.tsx` `options` and
/// `defaultValue` construction.
pub fn worktree_exit_options(
    session: &WorktreeSession,
    changed_file_count: usize,
    commit_count: usize,
) -> (Vec<WorktreeExitOption>, String) {
    let remove_description = if changed_file_count > 0 || commit_count > 0 {
        "All changes and commits will be lost."
    } else {
        "Clean up the worktree directory."
    };

    if let Some(tmux_session_name) = &session.tmux_session_name {
        (
            vec![
                WorktreeExitOption {
                    label: "Keep worktree and tmux session".to_string(),
                    value: WorktreeExitAction::KeepWithTmux.value().to_string(),
                    description: format!(
                        "Stays at {}. Reattach with: tmux attach -t {}",
                        session.worktree_path, tmux_session_name
                    ),
                },
                WorktreeExitOption {
                    label: "Keep worktree, kill tmux session".to_string(),
                    value: WorktreeExitAction::KeepKillTmux.value().to_string(),
                    description: format!(
                        "Keeps worktree at {}, terminates tmux session.",
                        session.worktree_path
                    ),
                },
                WorktreeExitOption {
                    label: "Remove worktree and tmux session".to_string(),
                    value: WorktreeExitAction::RemoveWithTmux.value().to_string(),
                    description: remove_description.to_string(),
                },
            ],
            WorktreeExitAction::KeepWithTmux.value().to_string(),
        )
    } else {
        (
            vec![
                WorktreeExitOption {
                    label: "Keep worktree".to_string(),
                    value: WorktreeExitAction::Keep.value().to_string(),
                    description: format!("Stays at {}", session.worktree_path),
                },
                WorktreeExitOption {
                    label: "Remove worktree".to_string(),
                    value: WorktreeExitAction::Remove.value().to_string(),
                    description: remove_description.to_string(),
                },
            ],
            WorktreeExitAction::Keep.value().to_string(),
        )
    }
}

/// Maps to: CC `components/WorktreeExitDialog.tsx` `handleSelect` result
/// message construction after keeping/removing.
pub fn worktree_exit_result_message(
    session: &WorktreeSession,
    changed_file_count: usize,
    commit_count: usize,
    action: WorktreeExitAction,
) -> String {
    let has_tmux = session.tmux_session_name.is_some();
    let branch_name = session.worktree_branch.clone().unwrap_or_default();

    match action {
        WorktreeExitAction::Keep | WorktreeExitAction::KeepWithTmux => {
            if let Some(tmux_session_name) = &session.tmux_session_name {
                format!(
                    "Worktree kept. Your work is saved at {} on branch {}. Reattach to tmux session with: tmux attach -t {}",
                    session.worktree_path, branch_name, tmux_session_name
                )
            } else {
                format!(
                    "Worktree kept. Your work is saved at {} on branch {}",
                    session.worktree_path, branch_name
                )
            }
        }
        WorktreeExitAction::KeepKillTmux => format!(
            "Worktree kept at {} on branch {}. Tmux session terminated.",
            session.worktree_path, branch_name
        ),
        WorktreeExitAction::Remove | WorktreeExitAction::RemoveWithTmux => {
            let tmux_note = if has_tmux {
                " Tmux session terminated."
            } else {
                ""
            };
            if commit_count > 0 && changed_file_count > 0 {
                format!(
                    "Worktree removed. {commit_count} {} and uncommitted changes were discarded.{tmux_note}",
                    if commit_count == 1 {
                        "commit"
                    } else {
                        "commits"
                    },
                )
            } else if commit_count > 0 {
                format!(
                    "Worktree removed. {commit_count} {} on {branch_name} {} discarded.{tmux_note}",
                    if commit_count == 1 {
                        "commit"
                    } else {
                        "commits"
                    },
                    if commit_count == 1 { "was" } else { "were" },
                )
            } else if changed_file_count > 0 {
                format!("Worktree removed. Uncommitted changes were discarded.{tmux_note}")
            } else {
                format!("Worktree removed.{tmux_note}")
            }
        }
    }
}

/// Maps to: CC no-change/no-commit silent cleanup result message.
pub fn worktree_exit_clean_result_message() -> &'static str {
    "Worktree removed (no changes)"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK};

    fn session(tmux: bool) -> WorktreeSession {
        WorktreeSession {
            original_cwd: "/repo".to_string(),
            worktree_path: "/repo-feature".to_string(),
            worktree_name: "feature".to_string(),
            worktree_branch: Some("cometix/feature".to_string()),
            original_branch: Some("main".to_string()),
            original_head_commit: Some("abc123".to_string()),
            session_id: "session-1".to_string(),
            tmux_session_name: tmux.then(|| "repo_cometix_feature".to_string()),
            hook_based: None,
            creation_duration_ms: None,
            used_sparse_paths: None,
        }
    }

    fn temp_root(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("cometix-{name}-{}", uuid::Uuid::new_v4()))
    }

    fn git_available() -> bool {
        Command::new("git")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    fn run_git(cwd: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ASKPASS", "")
            .status()
            .unwrap();
        assert!(status.success(), "git {} failed", args.join(" "));
    }

    // A swept worktree is deleted with its branch, so each guard is pinned:
    // the slug's shape, a tracked change, an unpushed commit, and age.
    #[test]
    fn stale_worktree_sweep_keeps_what_it_cannot_prove_disposable() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        if !git_available() {
            return;
        }
        let root = temp_root("worktree-sweep");
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        run_git(&root, &["init", "-q", "--bare", "remote.git"]);
        run_git(&repo, &["init", "-q", "-b", "main"]);
        run_git(&repo, &["config", "user.email", "test@example.com"]);
        run_git(&repo, &["config", "user.name", "Cometix Test"]);
        run_git(&repo, &["config", "commit.gpgsign", "false"]);
        run_git(&repo, &["config", "core.hooksPath", "/dev/null"]);
        std::fs::write(repo.join("tracked.txt"), "one\n").unwrap();
        run_git(&repo, &["add", "tracked.txt"]);
        run_git(&repo, &["commit", "-qm", "first"]);
        run_git(&repo, &["remote", "add", "origin", "../remote.git"]);
        run_git(&repo, &["push", "-q", "origin", "main"]);

        // (slug, survives the sweep)
        let cases = [
            ("agent-a0000001", false),
            ("agent-a0000002", true),  // tracked change
            ("agent-a0000003", true),  // unpushed commit
            ("agent-a0000004", true),  // recent
            ("agent-a0000005", false), // untracked files only
            ("my-feature", true),      // a worktree the user named
        ];
        let worktrees = repo.join(".claude/worktrees");
        for (slug, _) in cases {
            let branch = format!("worktree-{slug}");
            let path = format!(".claude/worktrees/{slug}");
            run_git(&repo, &["worktree", "add", "-q", "-b", &branch, &path]);
        }
        std::fs::write(worktrees.join("agent-a0000002/tracked.txt"), "two\n").unwrap();
        run_git(
            &worktrees.join("agent-a0000003"),
            &["commit", "-q", "--allow-empty", "-m", "unpushed"],
        );
        std::fs::write(worktrees.join("agent-a0000005/build.out"), "x").unwrap();
        let day = std::time::Duration::from_secs(86_400);
        let old = (std::time::SystemTime::now() - day * 60)
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as f64;
        for (slug, _) in cases {
            if slug != "agent-a0000004" {
                crate::utils::lockfile::set_mtime(&worktrees.join(slug), old).unwrap();
            }
        }

        let _project = PinnedProjectDir::at(repo.canonicalize().unwrap());
        let removed = cleanup_stale_agent_worktrees(std::time::SystemTime::now() - day * 30);

        assert_eq!(removed, 2);
        for (slug, survives) in cases {
            assert_eq!(worktrees.join(slug).exists(), survives, "{slug}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    /// Maps to: CC `worktree.ts:795-798` (keepWorktree) and :861-864
    /// (cleanupWorktree) — both clear the persisted project-config slot that
    /// createWorktreeForSession populated (:772-775).
    #[test]
    fn keep_and_cleanup_clear_the_persisted_worktree_session_slot() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        // Without COMETIX_WRITE_ENABLED the config saves are DRY_RUN no-ops
        // and every `is_none()` below passes vacuously.
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let config_dir = temp_root("worktree-session-slot-config");
        std::fs::create_dir_all(&config_dir).unwrap();
        let _config_dir =
            EnvVarGuard::set("CLAUDE_CONFIG_DIR", config_dir.to_string_lossy().as_ref());

        // keep/cleanup now mirror CC's try/catch: a failing chdir aborts the
        // teardown, so the session must point at a real directory.
        let original_dir = temp_root("worktree-session-slot-original");
        std::fs::create_dir_all(&original_dir).unwrap();
        let real_session = |tmux: bool| {
            let mut value = session(tmux);
            value.original_cwd = original_dir.to_string_lossy().to_string();
            value
        };

        restore_worktree_session(Some(real_session(false)));
        let _ = crate::utils::config::save_current_project_config(|config| {
            config.active_worktree_session = Some(real_session(false));
        });
        // The populated slot must be observable first — otherwise the clears
        // below are indistinguishable from writes never happening at all.
        assert!(
            crate::utils::config::get_current_project_config()
                .active_worktree_session
                .is_some()
        );
        keep_worktree();
        assert!(get_current_worktree_session().is_none());
        assert!(
            crate::utils::config::get_current_project_config()
                .active_worktree_session
                .is_none()
        );

        // A failing chdir (CC: throw into the catch) leaves BOTH the session
        // and the persisted slot untouched.
        restore_worktree_session(Some(session(false)));
        let _ = crate::utils::config::save_current_project_config(|config| {
            config.active_worktree_session = Some(session(false));
        });
        keep_worktree();
        assert!(get_current_worktree_session().is_some());
        assert!(
            crate::utils::config::get_current_project_config()
                .active_worktree_session
                .is_some()
        );
        restore_worktree_session(None);
        let _ = crate::utils::config::save_current_project_config(|config| {
            config.active_worktree_session = None;
        });

        // The hook-based branch skips git removal but still reaches the
        // shared teardown tail.
        let mut hook_session = real_session(false);
        hook_session.hook_based = Some(true);
        restore_worktree_session(Some(hook_session.clone()));
        let _ = crate::utils::config::save_current_project_config(|config| {
            config.active_worktree_session = Some(hook_session.clone());
        });
        assert!(
            crate::utils::config::get_current_project_config()
                .active_worktree_session
                .is_some()
        );
        cleanup_worktree();
        assert!(get_current_worktree_session().is_none());
        assert!(
            crate::utils::config::get_current_project_config()
                .active_worktree_session
                .is_none()
        );

        let _ = std::fs::remove_dir_all(config_dir);
    }

    /// Maps to: CC `worktree.ts:772-775` — createWorktreeForSession persists
    /// the WHOLE session object into the project config (the runtime
    /// structural assignment, not config.ts:126-133's declared six-field
    /// subset).
    #[tokio::test(flavor = "current_thread")]
    async fn create_worktree_for_session_persists_the_whole_session_object() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _write_enabled = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let config_dir = temp_root("worktree-create-slot-config");
        std::fs::create_dir_all(&config_dir).unwrap();
        let _config_dir =
            EnvVarGuard::set("CLAUDE_CONFIG_DIR", config_dir.to_string_lossy().as_ref());
        // The scratch root above also relocates `~/.claude.json`
        // (`utils/config.rs:119-120`), leaving the workspace UNTRUSTED — and CC
        // runs no hooks at all in that state (`utils/hooks.ts:1994-1999`,
        // `utils/config.ts:705-743`), which `should_skip_hook_execution` now
        // honours. This test is about the WorktreeCreate hook supplying the
        // path that gets persisted, so it states trust rather than inheriting
        // it from a config root it just replaced.
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let previous_flag_settings = crate::bootstrap::state::get_flag_settings_inline();
        let root = temp_root("worktree-create-slot");
        std::fs::create_dir_all(&root).unwrap();
        let hook_worktree = root.join("hook-created-worktree");
        let command = format!("printf '{}\\n'", hook_worktree.display());
        crate::bootstrap::state::set_flag_settings_inline(Some(serde_json::json!({
            "hooks": {
                "WorktreeCreate": [
                    { "hooks": [{ "type": "command", "command": command, "timeout": 5 }] }
                ]
            }
        })));
        restore_worktree_session(None);

        let session = create_worktree_for_session("session-slot", "slot-hook1234", None, None)
            .await
            .unwrap();
        let persisted = crate::utils::config::get_current_project_config()
            .active_worktree_session
            .expect("createWorktreeForSession persists activeWorktreeSession");
        assert_eq!(persisted, session);
        assert_eq!(persisted.hook_based, Some(true));

        restore_worktree_session(None);
        let _ = crate::utils::config::save_current_project_config(|config| {
            config.active_worktree_session = None;
        });
        crate::bootstrap::state::set_flag_settings_inline(previous_flag_settings);
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(config_dir);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn create_agent_worktree_git_path_detects_changes_and_removes_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let previous_flag_settings = crate::bootstrap::state::get_flag_settings_inline();
        crate::bootstrap::state::set_flag_settings_inline(None);
        if !git_available() {
            crate::bootstrap::state::set_flag_settings_inline(previous_flag_settings);
            return;
        }
        let root = temp_root("agent-worktree");
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init"]);
        run_git(&repo, &["config", "user.email", "test@example.com"]);
        run_git(&repo, &["config", "user.name", "Cometix Test"]);
        std::fs::write(repo.join("README.md"), "initial\n").unwrap();
        run_git(&repo, &["add", "README.md"]);
        run_git(
            &repo,
            &["-c", "commit.gpgsign=false", "commit", "-m", "initial"],
        );
        // `createAgentWorktree` looks the repository up from `getCwd()`
        // (`worktree.ts:926`): the main thread after `cd repo`, whose cwd
        // state is the realpath `setCwd` stores, with the original cwd kept.
        let _project = PinnedProjectDir::at(crate::bootstrap::state::get_original_cwd());
        crate::bootstrap::state::set_cwd_state(&repo.canonicalize().unwrap());

        let info = create_agent_worktree("agent-a1234567").await.unwrap();
        let worktree_path = PathBuf::from(&info.worktree_path);
        assert!(worktree_path.join("README.md").exists());
        assert_eq!(
            info.worktree_branch.as_deref(),
            Some("worktree-agent-a1234567")
        );
        let repo_canonical = repo.canonicalize().unwrap().to_string_lossy().to_string();
        assert_eq!(info.git_root.as_deref(), Some(repo_canonical.as_str()));
        assert!(!has_worktree_changes(
            &info.worktree_path,
            info.head_commit.as_deref().unwrap()
        ));

        std::fs::write(worktree_path.join("README.md"), "changed\n").unwrap();
        assert!(has_worktree_changes(
            &info.worktree_path,
            info.head_commit.as_deref().unwrap()
        ));
        assert!(remove_agent_worktree(
            &info.worktree_path,
            info.worktree_branch.as_deref(),
            info.git_root.as_deref(),
            info.hook_based,
        ));
        assert!(!worktree_path.exists());
        drop(_project);
        crate::bootstrap::state::set_flag_settings_inline(previous_flag_settings);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn create_agent_worktree_prefers_worktree_create_hook_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let previous_flag_settings = crate::bootstrap::state::get_flag_settings_inline();
        let root = temp_root("agent-worktree-hook");
        std::fs::create_dir_all(&root).unwrap();
        let hook_worktree = root.join("hook-created-worktree");
        let command = format!("printf '{}\\n'", hook_worktree.display());
        // The type tag is required: HookCommandSchema discriminates on it, and
        // the settings loader now validates flag settings through the carrier.
        crate::bootstrap::state::set_flag_settings_inline(Some(serde_json::json!({
            "hooks": {
                "WorktreeCreate": [
                    { "hooks": [{ "type": "command", "command": command, "timeout": 5 }] }
                ]
            }
        })));

        let info = create_agent_worktree_from_cwd("agent-hook1234", &root)
            .await
            .unwrap();
        assert_eq!(
            info.worktree_path,
            hook_worktree.to_string_lossy().to_string()
        );
        assert_eq!(info.worktree_branch, None);
        assert_eq!(info.head_commit, None);
        assert_eq!(info.git_root, None);
        assert_eq!(info.hook_based, Some(true));

        crate::bootstrap::state::set_flag_settings_inline(previous_flag_settings);
        let _ = std::fs::remove_dir_all(root);
    }
}

/// FP-5b (`getOrCreateWorktree`, CC `utils/worktree.ts:235-370`, `:702-778`,
/// `:902-952`) and FP-5c (`performPostCreationSetup`, `:90-138`, `:391-624`)
/// against real local repositories: a temp project, a local bare repository
/// as `origin`, no network, git's global and system configuration kept out.
#[cfg(test)]
mod phase_tp_f_tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK, TempProjectDir};

    fn lock() -> crate::utils::test_env::TestEnvGuard<'static> {
        TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn git_available() -> bool {
        Command::new("git")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
    }

    /// The host's git configuration (hooks paths, signing, templates) stays
    /// out of both the product's git and the fixture's.
    fn isolate_git() -> [EnvVarGuard; 2] {
        [
            EnvVarGuard::set("GIT_CONFIG_GLOBAL", "/dev/null"),
            EnvVarGuard::set("GIT_CONFIG_NOSYSTEM", "1"),
        ]
    }

    fn git(cwd: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(["-c", "credential.helper="])
            .args(args)
            .current_dir(cwd)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ASKPASS", "")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// The `.git` reads are cached and watched per process; each fixture
    /// starts from none.
    fn fresh_git_state() {
        crate::utils::git::git_filesystem::reset_git_file_watcher();
        crate::utils::git::git_filesystem::clear_resolve_git_dir_cache();
        crate::utils::git::find_git_root_cache().clear();
    }

    /// `main` with two commits, `c1` then `c2` (HEAD).
    fn init_repo(root: &Path) -> (String, String) {
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "user.email", "test@example.com"]);
        git(root, &["config", "user.name", "Cometix Test"]);
        git(root, &["config", "commit.gpgsign", "false"]);
        std::fs::write(root.join("a.txt"), "1\n").unwrap();
        git(root, &["add", "a.txt"]);
        git(root, &["commit", "-qm", "c1"]);
        let c1 = git(root, &["rev-parse", "HEAD"]);
        std::fs::write(root.join("a.txt"), "2\n").unwrap();
        git(root, &["commit", "-qam", "c2"]);
        let c2 = git(root, &["rev-parse", "HEAD"]);
        fresh_git_state();
        (c1, c2)
    }

    /// A directory removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "cometix-tp-f-{name}-{}",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A bare clone of `root` to serve as `origin`, removed on drop.
    fn bare_origin(root: &Path) -> Scratch {
        let scratch = Scratch::new("origin");
        let bare = scratch.0.join("origin.git");
        git(
            root,
            &[
                "clone",
                "-q",
                "--bare",
                &root.to_string_lossy(),
                &bare.to_string_lossy(),
            ],
        );
        scratch
    }

    /// The inline flag settings, restored on drop.
    struct FlagSettings(Option<serde_json::Value>);

    impl FlagSettings {
        fn set(value: Option<serde_json::Value>) -> Self {
            let previous = crate::bootstrap::state::get_flag_settings_inline();
            crate::bootstrap::state::set_flag_settings_inline(value);
            Self(previous)
        }
    }

    impl Drop for FlagSettings {
        fn drop(&mut self) {
            crate::bootstrap::state::set_flag_settings_inline(self.0.take());
        }
    }

    /// Resets the per-process state a test leaves behind.
    struct Cleanup;

    impl Drop for Cleanup {
        fn drop(&mut self) {
            restore_worktree_session(None);
            fresh_git_state();
        }
    }

    // ---------------------------------------------------------------- FP-5b

    /// CC `worktree.ts:243-254`: only a `.git` pointer naming a HEAD
    /// resumes; a leftover plain directory goes to creation, whose git error
    /// is reported with the final newline stripped (`execFileNoThrow`).
    #[tokio::test(flavor = "current_thread")]
    async fn a_leftover_plain_directory_is_not_resumed_like_official() {
        let _lock = lock();
        if !git_available() {
            return;
        }
        let _git = isolate_git();
        let _cleanup = Cleanup;
        let project = TempProjectDir::with_files(&[(".claude/worktrees/left/stray.txt", "x")]);
        let root = project.path().to_path_buf();
        init_repo(&root);

        let error = get_or_create_worktree(&root, "left", None)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("Failed to create worktree: "), "{error}");
        assert!(error.contains("already exists"), "{error}");
        assert!(!error.ends_with('\n'), "{error:?}");
    }

    /// CC `worktree.ts:243-254`: a worktree whose private HEAD names a commit
    /// is resumed; one whose HEAD is a symref to a missing ref reads as the
    /// empty SHA and is not.
    #[tokio::test(flavor = "current_thread")]
    async fn an_unresolvable_private_head_is_not_resumed_like_official() {
        let _lock = lock();
        if !git_available() {
            return;
        }
        let _git = isolate_git();
        let _cleanup = Cleanup;
        let project = TempProjectDir::with_files(&[]);
        let root = project.path().to_path_buf();
        let (_c1, c2) = init_repo(&root);
        let path = worktree_path_for(&root, "keep");
        git(
            &root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "worktree-keep",
                &path.to_string_lossy(),
                "HEAD",
            ],
        );
        fresh_git_state();

        let resumed = get_or_create_worktree(&root, "keep", None).await.unwrap();
        assert!(resumed.existed);
        assert_eq!(resumed.head_commit, c2);

        std::fs::write(
            root.join(".git/worktrees/keep/HEAD"),
            "ref: refs/remotes/origin/missing\n",
        )
        .unwrap();
        assert_eq!(
            crate::utils::git::git_filesystem::read_worktree_head_sha(&path).as_deref(),
            Some("")
        );
        let again = get_or_create_worktree(&root, "keep", None).await;
        assert!(
            !matches!(again, Ok(WorktreeCreateResult { existed: true, .. })),
            "{again:?}"
        );
    }

    /// CC `worktree.ts:277-303`: a local `origin/<default>` is the base as
    /// it is, with no fetch — a stale one stays stale.
    #[tokio::test(flavor = "current_thread")]
    async fn a_local_origin_ref_is_the_base_without_a_fetch_like_official() {
        let _lock = lock();
        if !git_available() {
            return;
        }
        let _git = isolate_git();
        let _cleanup = Cleanup;
        let project = TempProjectDir::with_files(&[]);
        let root = project.path().to_path_buf();
        let (c1, _c2) = init_repo(&root);
        let origin = bare_origin(&root);
        let bare = origin.0.join("origin.git");
        git(&root, &["remote", "add", "origin", &bare.to_string_lossy()]);
        git(&root, &["update-ref", "refs/remotes/origin/main", &c1]);
        fresh_git_state();

        let created = get_or_create_worktree(&root, "base1", None).await.unwrap();
        assert!(!created.existed);
        assert_eq!(created.head_commit, c1);
        assert_eq!(
            git(&root, &["rev-parse", "refs/remotes/origin/main"]),
            c1,
            "no fetch moved the stale ref"
        );
        assert_eq!(git(&created.worktree_path, &["rev-parse", "HEAD"]), c1);
    }

    /// CC `worktree.ts:290-303`, `:305-318`: with no local `origin/main`
    /// the default branch is fetched and the base is `origin/main`.
    #[tokio::test(flavor = "current_thread")]
    async fn with_no_local_origin_ref_the_base_is_fetched_like_official() {
        let _lock = lock();
        if !git_available() {
            return;
        }
        let _git = isolate_git();
        let _cleanup = Cleanup;
        let project = TempProjectDir::with_files(&[]);
        let root = project.path().to_path_buf();
        let (c1, c2) = init_repo(&root);
        let origin = bare_origin(&root);
        let bare = origin.0.join("origin.git");
        git(&root, &["reset", "-q", "--hard", &c1]);
        git(&root, &["remote", "add", "origin", &bare.to_string_lossy()]);
        fresh_git_state();

        let created = get_or_create_worktree(&root, "base2", None).await.unwrap();
        assert_eq!(created.head_commit, c2);
        assert_eq!(git(&root, &["rev-parse", "refs/remotes/origin/main"]), c2);
        assert_eq!(git(&created.worktree_path, &["rev-parse", "HEAD"]), c2);
    }

    /// CC `worktree.ts:296-300`: a fetch that fails (no `origin`) falls back
    /// to `HEAD`.
    #[tokio::test(flavor = "current_thread")]
    async fn with_no_origin_the_base_is_head_like_official() {
        let _lock = lock();
        if !git_available() {
            return;
        }
        let _git = isolate_git();
        let _cleanup = Cleanup;
        let project = TempProjectDir::with_files(&[]);
        let root = project.path().to_path_buf();
        let (_c1, c2) = init_repo(&root);

        let created = get_or_create_worktree(&root, "base3", None).await.unwrap();
        assert_eq!(created.head_commit, c2);
    }

    /// CC `gitFilesystem.ts:544-566`: `origin/HEAD`'s target is the default
    /// branch, so `origin/develop` is the base, not `origin/main`.
    #[tokio::test(flavor = "current_thread")]
    async fn origin_head_names_the_default_branch_like_official() {
        let _lock = lock();
        if !git_available() {
            return;
        }
        let _git = isolate_git();
        let _cleanup = Cleanup;
        let project = TempProjectDir::with_files(&[]);
        let root = project.path().to_path_buf();
        let (c1, c2) = init_repo(&root);
        git(&root, &["update-ref", "refs/remotes/origin/main", &c2]);
        git(&root, &["update-ref", "refs/remotes/origin/develop", &c1]);
        git(
            &root,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/develop",
            ],
        );
        fresh_git_state();

        assert_eq!(crate::utils::git::get_default_branch(), "develop");
        let created = get_or_create_worktree(&root, "base4", None).await.unwrap();
        assert_eq!(created.head_commit, c1);
    }

    /// CC `worktree.ts:320-363`: `worktree.sparsePaths` checks out only the
    /// listed directories; a sparse-checkout that fails tears the worktree
    /// down before the error leaves.
    #[tokio::test(flavor = "current_thread")]
    async fn sparse_paths_check_out_only_what_they_list_like_official() {
        let _lock = lock();
        if !git_available() {
            return;
        }
        let _git = isolate_git();
        let _cleanup = Cleanup;
        let project = TempProjectDir::with_files(&[]);
        let root = project.path().to_path_buf();
        init_repo(&root);
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::write(root.join("a/x"), "x\n").unwrap();
        std::fs::write(root.join("b/y"), "y\n").unwrap();
        git(&root, &["add", "a", "b"]);
        git(&root, &["commit", "-qm", "dirs"]);
        fresh_git_state();

        {
            let _flags = FlagSettings::set(Some(
                serde_json::json!({"worktree": {"sparsePaths": ["a"]}}),
            ));
            let created = get_or_create_worktree(&root, "sparse1", None)
                .await
                .unwrap();
            assert!(created.worktree_path.join("a/x").exists());
            assert!(!created.worktree_path.join("b").exists());
        }

        let _flags = FlagSettings::set(Some(
            serde_json::json!({"worktree": {"sparsePaths": ["../up"]}}),
        ));
        let error = get_or_create_worktree(&root, "sparse2", None)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("Failed to configure sparse-checkout: "),
            "{error}"
        );
        assert!(!worktree_path_for(&root, "sparse2").exists());
        assert!(
            !git(&root, &["worktree", "list", "--porcelain"]).contains("sparse2"),
            "the worktree is unregistered"
        );
    }

    /// CC `worktree.ts:943-947`: a resumed agent worktree gets a fresh mtime
    /// by path (`utimes`), which needs no read permission on the directory.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn a_resumed_agent_worktree_gets_a_fresh_mtime_like_official() {
        use std::os::unix::fs::PermissionsExt;
        let _lock = lock();
        if !git_available() {
            return;
        }
        let _git = isolate_git();
        let _cleanup = Cleanup;
        let _flags = FlagSettings::set(None);
        let project = TempProjectDir::with_files(&[]);
        let root = project.path().to_path_buf();
        init_repo(&root);
        let first = create_agent_worktree_from_cwd("agent-tpf0001", &root)
            .await
            .unwrap();
        let path = PathBuf::from(&first.worktree_path);
        // 2001-09-09.
        crate::utils::lockfile::set_mtime(&path, 1_000_000_000_000.0).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o300)).unwrap();

        let again = create_agent_worktree_from_cwd("agent-tpf0001", &root).await;
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();

        let again = again.unwrap();
        assert_eq!(again.head_commit, first.head_commit);
        assert!(
            modified
                > std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000 + 86_400),
            "{modified:?}"
        );
    }

    /// CC `worktree.ts:729-733`: outside a repository, with no
    /// WorktreeCreate hook, a session worktree cannot be made.
    #[tokio::test(flavor = "current_thread")]
    async fn a_session_outside_a_repository_cannot_make_a_worktree_like_official() {
        let _lock = lock();
        let _cleanup = Cleanup;
        let _flags = FlagSettings::set(None);
        let _project = TempProjectDir::with_files(&[]);
        fresh_git_state();

        let error = create_worktree_for_session("tp-f-session", "outside1", None, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("Cannot create a worktree: not in a git repository"),
            "{error}"
        );
    }

    /// CC `worktree.ts:715-729`: a hook-made session holds its six fields
    /// and no more.
    #[tokio::test(flavor = "current_thread")]
    async fn session_shapes_follow_how_the_worktree_was_made_like_official() {
        let _lock = lock();
        let _cleanup = Cleanup;
        let config = Scratch::new("session-config");
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config.0);
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();

        {
            let project = TempProjectDir::with_files(&[]);
            let hook_path = project.path().join("hook-made");
            let _flags = FlagSettings::set(Some(serde_json::json!({
                "hooks": {"WorktreeCreate": [{"hooks": [{
                    "type": "command",
                    "command": format!("printf '{}\\n'", hook_path.display()),
                    "timeout": 5
                }]}]}
            })));
            let session = create_worktree_for_session(
                "tp-f-hook",
                "hooksix1",
                Some("tmux-tp-f".to_string()),
                None,
            )
            .await
            .unwrap();
            assert_eq!(session.worktree_path, hook_path.display().to_string());
            assert_eq!(session.hook_based, Some(true));
            let value = serde_json::to_value(&session).unwrap();
            let mut set = value
                .as_object()
                .unwrap()
                .iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(key, _)| key.as_str())
                .collect::<Vec<_>>();
            set.sort_unstable();
            assert_eq!(
                set,
                [
                    "hookBased",
                    "originalCwd",
                    "sessionId",
                    "tmuxSessionName",
                    "worktreeName",
                    "worktreePath"
                ]
            );
        }
    }

    /// CC `worktree.ts:740-769`: a git-made session carries
    /// `creationDurationMs` when the worktree was created, not when it was
    /// resumed. Its own process: the hook-made case above leaves its
    /// WorktreeCreate hook in the captured hooks configuration.
    #[tokio::test(flavor = "current_thread")]
    async fn a_git_made_session_times_only_a_creation_like_official() {
        let _lock = lock();
        let _cleanup = Cleanup;
        let config = Scratch::new("session-config-git");
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config.0);
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        if !git_available() {
            return;
        }
        let _git = isolate_git();
        let _flags = FlagSettings::set(None);
        let project = TempProjectDir::with_files(&[]);
        init_repo(project.path());
        let created = create_worktree_for_session("tp-f-git", "fresh1", None, None)
            .await
            .unwrap();
        assert!(created.creation_duration_ms.is_some());
        assert_eq!(created.used_sparse_paths, Some(false));
        assert_eq!(created.hook_based, None);
        fresh_git_state();
        let resumed = create_worktree_for_session("tp-f-git", "fresh1", None, None)
            .await
            .unwrap();
        assert_eq!(resumed.creation_duration_ms, None);
        assert_eq!(resumed.original_head_commit, created.original_head_commit);
    }

    // ---------------------------------------------------------------- FP-5c

    fn add_worktree(root: &Path, name: &str) -> PathBuf {
        let path = root.join(".claude/worktrees").join(name);
        git(
            root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                name,
                &path.to_string_lossy(),
                "HEAD",
            ],
        );
        fresh_git_state();
        path
    }

    /// CC `worktree.ts:514-578`: `settings.local.json` is copied into the
    /// worktree and `core.hooksPath` points at the main repository's
    /// `.git/hooks`; when the shared config already holds that value, git is
    /// not run to write it again.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn setup_copies_local_settings_and_points_hooks_at_the_main_repo_like_official() {
        use std::os::unix::fs::MetadataExt;
        let _lock = lock();
        if !git_available() {
            return;
        }
        let _git = isolate_git();
        let _cleanup = Cleanup;
        let _flags = FlagSettings::set(None);
        let project = TempProjectDir::with_files(&[(".claude/settings.local.json", "{\"a\":1}\n")]);
        let root = project.path().to_path_buf();
        init_repo(&root);
        std::fs::create_dir_all(root.join(".git/hooks")).unwrap();

        let first = add_worktree(&root, "setup1");
        perform_post_creation_setup(&root, &first).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(first.join(".claude/settings.local.json")).unwrap(),
            "{\"a\":1}\n"
        );
        let hooks = root
            .join(".git")
            .join("hooks")
            .to_string_lossy()
            .to_string();
        assert_eq!(git(&first, &["config", "--get", "core.hooksPath"]), hooks);

        let second = add_worktree(&root, "setup2");
        let config = root.join(".git/config");
        let before = (
            std::fs::metadata(&config).unwrap().ino(),
            std::fs::read_to_string(&config).unwrap(),
        );
        perform_post_creation_setup(&root, &second).await.unwrap();
        let after = (
            std::fs::metadata(&config).unwrap().ino(),
            std::fs::read_to_string(&config).unwrap(),
        );
        assert_eq!(before, after, "the shared config is not rewritten");
    }

    /// CC `worktree.ts:514-534`, `:536-556`: a missing `settings.local.json`
    /// is expected, and `.husky` is preferred to `.git/hooks`.
    #[tokio::test(flavor = "current_thread")]
    async fn setup_takes_husky_and_skips_a_missing_local_settings_file_like_official() {
        let _lock = lock();
        if !git_available() {
            return;
        }
        let _git = isolate_git();
        let _cleanup = Cleanup;
        let _flags = FlagSettings::set(None);
        let project = TempProjectDir::with_files(&[(".husky/pre-commit", "#!/bin/sh\n")]);
        let root = project.path().to_path_buf();
        init_repo(&root);

        let worktree = add_worktree(&root, "husky1");
        perform_post_creation_setup(&root, &worktree).await.unwrap();
        assert!(!worktree.join(".claude/settings.local.json").exists());
        assert_eq!(
            git(&worktree, &["config", "--get", "core.hooksPath"]),
            root.join(".husky").to_string_lossy()
        );
    }

    /// CC `worktree.ts:102-138`: each `symlinkDirectories` entry is linked
    /// from the main repository; a traversal is refused, and an absolute
    /// entry joins onto both trees (Node's `path.join`), never making a link
    /// outside the worktree.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn symlink_directories_link_inside_both_trees_like_official() {
        let _lock = lock();
        if !git_available() {
            return;
        }
        let _git = isolate_git();
        let _cleanup = Cleanup;
        let project = TempProjectDir::with_files(&[("node_modules/pkg/index.js", "x")]);
        let root = project.path().to_path_buf();
        init_repo(&root);
        let outside = Scratch::new("symlink-outside");
        let absolute = outside.0.join("abs-link").display().to_string();
        let joined = absolute.trim_start_matches('/');
        std::fs::create_dir_all(root.join(joined)).unwrap();
        let worktree = add_worktree(&root, "links1");
        std::fs::create_dir_all(worktree.join(joined).parent().unwrap()).unwrap();

        {
            let _flags = FlagSettings::set(Some(serde_json::json!({
                "worktree": {"symlinkDirectories": ["node_modules", "../escape", absolute]}
            })));
            perform_post_creation_setup(&root, &worktree).await.unwrap();
        }

        assert_eq!(
            std::fs::read_link(worktree.join("node_modules")).unwrap(),
            root.join("node_modules")
        );
        assert!(
            std::fs::symlink_metadata(worktree.parent().unwrap().join("escape")).is_err(),
            "a traversal makes no link"
        );
        assert!(
            std::fs::symlink_metadata(&absolute).is_err(),
            "no link outside the worktree"
        );
        assert_eq!(
            std::fs::read_link(worktree.join(joined)).unwrap(),
            root.join(joined)
        );
    }

    /// CC `worktree.ts:391-504`: `.worktreeinclude` copies the gitignored
    /// files it names — not an untracked file that is not ignored — and a
    /// collapsed ignored directory is expanded for a pattern inside it.
    #[tokio::test(flavor = "current_thread")]
    async fn worktree_include_copies_the_ignored_files_it_names_like_official() {
        let _lock = lock();
        if !git_available() {
            return;
        }
        let _git = isolate_git();
        let _cleanup = Cleanup;
        let project = TempProjectDir::with_files(&[
            (".gitignore", ".env\nconfig/\n"),
            (".env", "SECRET=1\n"),
            ("visible.txt", "v\n"),
            ("config/secrets/api.key", "k\n"),
            ("config/secrets/other.key", "o\n"),
            (
                ".worktreeinclude",
                ".env\nvisible.txt\nconfig/secrets/api.key\n",
            ),
        ]);
        let root = project.path().to_path_buf();
        init_repo(&root);
        let worktree = add_worktree(&root, "include1");

        let mut copied = copy_worktree_include_files(&root, &worktree).await.unwrap();
        copied.sort();
        assert_eq!(copied, [".env", "config/secrets/api.key"]);
        assert_eq!(
            std::fs::read_to_string(worktree.join(".env")).unwrap(),
            "SECRET=1\n"
        );
        assert!(!worktree.join("visible.txt").exists());
        assert!(!worktree.join("config/secrets/other.key").exists());
    }

    /// CC `worktree.ts:580-588`: a directory both symlinked and named in
    /// `.worktreeinclude` — the copy's destination is the source itself
    /// through the link, which `copyFile` leaves alone rather than truncate.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn a_symlinked_directory_named_in_worktree_include_keeps_its_files_like_official() {
        let _lock = lock();
        if !git_available() {
            return;
        }
        let _git = isolate_git();
        let _cleanup = Cleanup;
        let project = TempProjectDir::with_files(&[
            (".gitignore", "cache/\n"),
            ("cache/data.txt", "precious\n"),
            (".worktreeinclude", "cache/data.txt\n"),
        ]);
        let root = project.path().to_path_buf();
        init_repo(&root);
        let worktree = add_worktree(&root, "both1");

        {
            let _flags = FlagSettings::set(Some(serde_json::json!({
                "worktree": {"symlinkDirectories": ["cache"]}
            })));
            perform_post_creation_setup(&root, &worktree).await.unwrap();
        }

        assert_eq!(
            std::fs::read_to_string(root.join("cache/data.txt")).unwrap(),
            "precious\n"
        );
        assert!(
            std::fs::symlink_metadata(worktree.join("cache"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }
}
