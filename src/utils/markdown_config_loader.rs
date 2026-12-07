//! Markdown config directory loader.
//! Maps to: CC `utils/markdownConfigLoader.ts`.
//!
//! Collects managed/user/project `.claude/<subdir>/*.md` files, follows
//! symlinks with physical-directory cycle detection, applies worktree fallback
//! and source/policy gates, parses frontmatter, and deduplicates file identity.
//! Telemetry and the alternate ripgrep implementation remain intentionally
//! omitted.

use crate::utils::file::normalize_path_for_comparison;
use crate::utils::frontmatter_parser::{FrontmatterData, parse_frontmatter};
use crate::utils::settings::managed_path::get_managed_file_path;
use crate::utils::string_utils::JsTrim;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Maps to CC `CLAUDE_CONFIG_DIRECTORIES` (`:29-36`): the Claude
/// configuration directory names, `templates` only under `feature('TEMPLATES')`
/// (off in the production build). A function, not a constant, because the
/// build feature is read from the feature table.
pub fn claude_config_directories() -> Vec<&'static str> {
    let mut directories = vec!["commands", "agents", "output-styles", "skills", "workflows"];
    if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::Templates,
    ) {
        directories.push("templates");
    }
    directories
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MarkdownConfigSource {
    PolicySettings,
    UserSettings,
    ProjectSettings,
}

impl MarkdownConfigSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PolicySettings => "policySettings",
            Self::UserSettings => "userSettings",
            Self::ProjectSettings => "projectSettings",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownFile {
    pub file_path: PathBuf,
    pub base_dir: PathBuf,
    pub frontmatter: FrontmatterData,
    pub content: String,
    pub source: MarkdownConfigSource,
}

/// Maps to: CC `utils/markdownConfigLoader.ts#extractDescriptionFromMarkdown`.
pub fn extract_description_from_markdown(content: &str, default_description: &str) -> String {
    for line in content.split('\n') {
        let trimmed = line.js_trim();
        if trimmed.is_empty() {
            continue;
        }
        // `/^#+\s+(.+)$/`: `.` stops at a line terminator.
        let after_hashes = trimmed.trim_start_matches('#');
        let header_text = after_hashes.js_trim_start();
        let text = if after_hashes.len() < trimmed.len()
            && header_text.len() < after_hashes.len()
            && !header_text.is_empty()
            && !header_text.contains(['\r', '\u{2028}', '\u{2029}'])
        {
            header_text
        } else {
            trimmed
        };
        let units: Vec<_> = text.encode_utf16().collect();
        // Existing String boundary projects a cut lone surrogate to U+FFFD.
        return if units.len() > 100 {
            format!("{}...", String::from_utf16_lossy(&units[..97]))
        } else {
            text.to_owned()
        };
    }
    default_description.to_owned()
}

/// Maps to: CC `utils/markdownConfigLoader.ts:191-220` `resolveStopBoundary`:
/// the walk normally stops at the nearest `.git` above `cwd`, but a nested
/// repository (submodule, vendored clone) inside the session's project is
/// walked past to the project's git root, so the project's `.claude/` stays
/// reachable after a `cd` into it (#31905). A worktree resolves back to the
/// main repository and keeps the nearest stop.
fn resolve_stop_boundary(cwd: &Path) -> Option<PathBuf> {
    let (cwd_git_root, session_git_root) = match (
        crate::utils::git::find_git_root(cwd),
        crate::utils::git::find_git_root(&crate::bootstrap::state::get_project_root()),
    ) {
        (Some(cwd_git_root), Some(session_git_root)) => (cwd_git_root, session_git_root),
        (cwd_git_root, _) => return cwd_git_root,
    };
    if crate::utils::git::find_canonical_git_root(cwd).is_some_and(|cwd_canonical| {
        normalize_path_for_comparison(&cwd_canonical)
            == normalize_path_for_comparison(&session_git_root)
    }) {
        return Some(cwd_git_root);
    }
    let n_cwd_git_root = normalize_path_for_comparison(&cwd_git_root);
    let n_session_root = normalize_path_for_comparison(&session_git_root);
    if n_cwd_git_root != n_session_root
        && n_cwd_git_root.starts_with(&format!("{n_session_root}{}", std::path::MAIN_SEPARATOR))
    {
        return Some(session_git_root);
    }
    Some(cwd_git_root)
}

/// Maps to: CC `utils/markdownConfigLoader.ts#getProjectDirsUpToHome`.
pub fn get_project_dirs_up_to_home(subdir: &str, cwd: &Path) -> Vec<PathBuf> {
    use crate::utils::fs_operations::path::SugarPath;
    use unicode_normalization::UnicodeNormalization;

    let mut dirs = Vec::new();
    // CC `:238-240`: `resolve(homedir()).normalize('NFC')` and `resolve(cwd)`,
    // both lexical. A resolved spelling (std `canonicalize` adds Windows'
    // `\\?\`) never equals the literal git root below, so the walk would not
    // stop there and would load every `.claude/` up to the home directory.
    let resolve = |path: &Path| {
        path.try_absolutize()
            .map(|path| path.into_owned())
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let home = PathBuf::from(
        resolve(&crate::utils::node_os::homedir())
            .to_string_lossy()
            .nfc()
            .collect::<String>(),
    );
    let git_root = resolve_stop_boundary(cwd);
    let mut current = resolve(cwd);

    loop {
        if normalize_path_for_comparison(&current) == normalize_path_for_comparison(&home) {
            break;
        }

        let candidate = current.join(".claude").join(subdir);
        if candidate.is_dir() {
            dirs.push(candidate);
        }

        if let Some(git_root) = &git_root {
            if normalize_path_for_comparison(&current) == normalize_path_for_comparison(git_root) {
                break;
            }
        }

        if !current.pop() {
            break;
        }
    }

    dirs
}

/// Maps to: CC `utils/markdownConfigLoader.ts#findMarkdownFilesNative`.
fn find_markdown_files_native(dir: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, files: &mut Vec<PathBuf>, visited_dirs: &mut HashSet<String>) {
        let Ok(metadata) = std::fs::metadata(dir) else {
            return;
        };
        if !metadata.is_dir() {
            return;
        }
        #[cfg(unix)]
        let directory_identity = {
            use std::os::unix::fs::MetadataExt as _;
            format!("{}:{}", metadata.dev(), metadata.ino())
        };
        #[cfg(not(unix))]
        let directory_identity = dir
            .canonicalize()
            .unwrap_or_else(|_| dir.to_path_buf())
            .to_string_lossy()
            .to_string();
        if !visited_dirs.insert(directory_identity) {
            return;
        }

        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            // CC: `entry.name.endsWith('.md')` (and ripgrep `--hidden --glob
            // '*.md'`), so a file named `.md` qualifies.
            let is_markdown = entry.file_name().as_encoded_bytes().ends_with(b".md");
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                walk(&path, files, visited_dirs);
                continue;
            }
            if file_type.is_symlink() {
                let Ok(target_metadata) = std::fs::metadata(&path) else {
                    continue;
                };
                if target_metadata.is_dir() {
                    walk(&path, files, visited_dirs);
                } else if target_metadata.is_file() && is_markdown {
                    files.push(path);
                }
                continue;
            }
            if file_type.is_file() && is_markdown {
                files.push(path);
            }
        }
    }

    let mut files = Vec::new();
    walk(dir, &mut files, &mut HashSet::new());
    files
}

fn load_markdown_files_from_dir(
    base_dir: &Path,
    source: MarkdownConfigSource,
) -> Vec<MarkdownFile> {
    let mut paths = find_markdown_files_native(base_dir);
    paths.sort();
    paths
        .into_iter()
        .filter_map(|file_path| {
            // CC `:580` `fs/promises` `readFile(filePath, { encoding: 'utf-8' })`:
            // invalid UTF-8 decodes to U+FFFD rather than dropping the file.
            let raw = crate::utils::fs_operations::native::read_file_sync(
                &file_path,
                crate::utils::fs_operations::BufferEncoding::Utf8,
            )
            .ok()?
            .to_string_lossy();
            let parsed = parse_frontmatter(&raw);
            Some(MarkdownFile {
                file_path,
                base_dir: base_dir.to_path_buf(),
                frontmatter: parsed.frontmatter,
                content: parsed.content,
                source,
            })
        })
        .collect()
}

/// Maps to: CC `utils/markdownConfigLoader.ts#loadMarkdownFilesForSubdir`.
pub fn load_markdown_files_for_subdir(subdir: &str, cwd: &Path) -> Vec<MarkdownFile> {
    // CC :303-305 order.
    let user_dir = crate::utils::env_utils::get_claude_config_home_dir().join(subdir);
    let managed_dir = get_managed_file_path().join(".claude").join(subdir);
    let mut project_dirs = get_project_dirs_up_to_home(subdir, cwd);

    // Worktree sparse-checkout fallback: only consult the main repository when
    // the worktree itself has no `.claude/<subdir>` directory.
    if let (Some(git_root), Some(canonical_root)) = (
        crate::utils::git::find_git_root(cwd),
        crate::utils::git::find_canonical_git_root(cwd),
    ) {
        if normalize_path_for_comparison(&git_root)
            != normalize_path_for_comparison(&canonical_root)
        {
            let worktree_subdir = git_root.join(".claude").join(subdir);
            let worktree_has_subdir = project_dirs.iter().any(|directory| {
                normalize_path_for_comparison(directory)
                    == normalize_path_for_comparison(&worktree_subdir)
            });
            if !worktree_has_subdir {
                let main_subdir = canonical_root.join(".claude").join(subdir);
                if !project_dirs.iter().any(|directory| {
                    normalize_path_for_comparison(directory)
                        == normalize_path_for_comparison(&main_subdir)
                }) {
                    project_dirs.push(main_subdir);
                }
            }
        }
    }

    let customization_locked = subdir == "agents"
        && crate::utils::settings::plugin_only_policy::is_restricted_to_plugin_only("agents");
    let mut files = Vec::new();
    files.extend(load_markdown_files_from_dir(
        &managed_dir,
        MarkdownConfigSource::PolicySettings,
    ));
    if crate::utils::settings::constants::is_setting_source_enabled(
        crate::utils::settings::constants::SettingSource::User,
    ) && !customization_locked
    {
        files.extend(load_markdown_files_from_dir(
            &user_dir,
            MarkdownConfigSource::UserSettings,
        ));
    }
    if crate::utils::settings::constants::is_setting_source_enabled(
        crate::utils::settings::constants::SettingSource::Project,
    ) && !customization_locked
    {
        for project_dir in project_dirs {
            files.extend(load_markdown_files_from_dir(
                &project_dir,
                MarkdownConfigSource::ProjectSettings,
            ));
        }
    }

    // CC `:375-401`: drop files that are the same physical file (same inode),
    // e.g. `~/.claude` symlinked into the project; managed > user > project.
    let mut seen_file_ids = HashMap::<String, MarkdownConfigSource>::new();
    files
        .into_iter()
        .filter(|file| {
            let Some(file_id) = get_file_identity(&file.file_path) else {
                // Unidentifiable: include it (fail open).
                return true;
            };
            if let Some(existing_source) = seen_file_ids.get(&file_id) {
                crate::utils::debug::log_for_debugging(&format!(
                    "Skipping duplicate file '{}' from {} (same inode already loaded from {})",
                    file.file_path.display(),
                    file.source.as_str(),
                    existing_source.as_str()
                ));
                return false;
            }
            seen_file_ids.insert(file_id, file.source);
            true
        })
        .collect()
}

/// Maps to: CC `utils/markdownConfigLoader.ts:159-172` `getFileIdentity`:
/// `lstat` (not following a final symlink) `dev:ino`; none for an
/// unreadable path or a filesystem that reports 0 for both (NFS, FUSE).
/// Windows has no stable `dev`/`ino` in std, so there the resolved path
/// stands in, as for the directory walk above.
fn get_file_identity(path: &Path) -> Option<String> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if metadata.dev() == 0 && metadata.ino() == 0 {
            return None;
        }
        Some(format!("{}:{}", metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        Some(
            path.canonicalize()
                .unwrap_or_else(|_| path.to_path_buf())
                .to_string_lossy()
                .into_owned(),
        )
    }
}

/// Maps to CC `utils/markdownConfigLoader.ts#parseToolListString`.
fn parse_tool_list_string(value: Option<&serde_json::Value>) -> Option<Vec<String>> {
    let value = value?;
    if value.is_null() {
        return None;
    }
    // `if (!toolsValue) return []`.
    if !crate::utils::zod::js_to_boolean(value) {
        return Some(Vec::new());
    }
    let values = if let Some(value) = value.as_str() {
        vec![value.to_string()]
    } else if let Some(values) = value.as_array() {
        values
            .iter()
            .filter_map(|value| value.as_str().map(ToOwned::to_owned))
            .collect()
    } else {
        Vec::new()
    };
    if values.is_empty() {
        return Some(Vec::new());
    }
    Some(crate::utils::permissions::permission_setup::parse_tool_list_from_cli(&values))
}

/// Maps to CC `utils/markdownConfigLoader.ts#parseAgentToolsFromFrontmatter`.
pub fn parse_agent_tools_from_frontmatter(
    value: Option<&serde_json::Value>,
) -> Option<Vec<String>> {
    if value.is_some_and(serde_json::Value::is_null) {
        return Some(Vec::new());
    }
    let parsed = parse_tool_list_string(value)?;
    if parsed.iter().any(|tool| tool == "*") {
        None
    } else {
        Some(parsed)
    }
}

/// Maps to CC
/// `utils/markdownConfigLoader.ts#parseSlashCommandToolsFromFrontmatter`.
pub fn parse_slash_command_tools_from_frontmatter(
    value: Option<&serde_json::Value>,
) -> Vec<String> {
    parse_tool_list_string(value).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use crate::utils::feature_flags::FeatureFlag;
    use crate::utils::test_env::{EnvVarGuard, FeatureOverrideGuard, TEST_ENV_LOCK};

    /// `TEMPLATES` is off in the production build (SrcRef
    /// `scripts/build.ts:44`).
    #[test]
    fn the_production_build_has_no_templates_config_directory() {
        assert_eq!(
            claude_config_directories(),
            ["commands", "agents", "output-styles", "skills", "workflows"]
        );
    }

    /// CC `markdownConfigLoader.ts:35` under `feature('TEMPLATES')`.
    #[test]
    fn templates_is_a_config_directory_under_its_build_feature() {
        let _templates = FeatureOverrideGuard::set(FeatureFlag::Templates, true);
        assert_eq!(claude_config_directories().last(), Some(&"templates"));
    }

    #[test]
    fn description_fallback_uses_first_non_empty_line_and_truncates() {
        assert_eq!(
            extract_description_from_markdown("\n## Heading\nbody", "Default"),
            "Heading"
        );
        let long = "a".repeat(101);
        assert_eq!(
            extract_description_from_markdown(&long, "Default"),
            format!("{}...", "a".repeat(97))
        );
        assert_eq!(
            extract_description_from_markdown("\n", "Default"),
            "Default"
        );
    }

    use super::*;

    struct AllowedSourcesGuard(Vec<String>);

    impl AllowedSourcesGuard {
        fn capture() -> Self {
            Self(crate::bootstrap::state::get_allowed_setting_sources())
        }
    }

    impl Drop for AllowedSourcesGuard {
        fn drop(&mut self) {
            crate::bootstrap::state::set_allowed_setting_sources(self.0.clone());
        }
    }

    fn temp_dir(prefix: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn markdown_discovery_follows_symlinks_and_breaks_directory_cycles() {
        use crate::utils::test_env::HOME_VAR;
        use std::os::unix::fs::symlink;

        let root = temp_dir("cometix-md-loader-symlink");
        let managed_root = root.join("managed");
        let managed = managed_root.join(".claude/commands");
        let external = root.join("external");
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::create_dir_all(&external).unwrap();
        std::fs::write(external.join("linked.md"), "linked file").unwrap();
        let nested = external.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("nested.md"), "nested file").unwrap();
        symlink(external.join("linked.md"), managed.join("linked.md")).unwrap();
        symlink(&nested, managed.join("nested-link")).unwrap();
        symlink(&managed, nested.join("cycle")).unwrap();

        // Only the managed root has a `commands` dir: the user root is
        // missing, and the project walk from `root` stops at once at home.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _managed = EnvVarGuard::set("CLAUDE_CODE_MANAGED_SETTINGS_PATH", &managed_root);
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", root.join("missing-user"));
        let _home = EnvVarGuard::set(HOME_VAR, &root);
        let files = load_markdown_files_for_subdir("commands", &root);
        let names = files
            .iter()
            .filter_map(|file| file.file_path.file_name()?.to_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["linked.md", "nested.md"]);
        let _ = std::fs::remove_dir_all(root);
    }

    /// CC selects files by `name.endsWith('.md')` (ripgrep `--hidden --glob
    /// '*.md'`), so `.md` itself qualifies and `.MD` does not, and reads them
    /// with a lossy UTF-8 `readFile`.
    #[test]
    fn markdown_files_match_official_suffix_and_lossy_read() {
        let root = temp_dir("cometix-md-loader-suffix");
        std::fs::write(root.join(".md"), "dot").unwrap();
        std::fs::write(root.join("upper.MD"), "upper").unwrap();
        std::fs::write(root.join("latin1.md"), b"caf\xE9").unwrap();
        let files = load_markdown_files_from_dir(&root, MarkdownConfigSource::ProjectSettings);
        let _ = std::fs::remove_dir_all(&root);
        let found = files
            .iter()
            .map(|file| {
                (
                    file.file_path
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    file.content.clone(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            found,
            vec![
                (".md".to_string(), "dot".to_string()),
                ("latin1.md".to_string(), "caf\u{FFFD}".to_string()),
            ]
        );
    }

    /// CC `getFileIdentity` uses `lstat`: a hard link shares the identity of
    /// its original, a symlink has its own.
    #[cfg(unix)]
    #[test]
    fn file_identity_is_lstat_dev_ino_like_official() {
        let root = temp_dir("cometix-md-loader-identity");
        let original = root.join("original.md");
        std::fs::write(&original, "body").unwrap();
        std::fs::hard_link(&original, root.join("hard.md")).unwrap();
        std::os::unix::fs::symlink(&original, root.join("soft.md")).unwrap();
        let original_id = get_file_identity(&original);
        assert!(original_id.is_some());
        assert_eq!(get_file_identity(&root.join("hard.md")), original_id);
        assert_ne!(get_file_identity(&root.join("soft.md")), original_id);
        assert_eq!(get_file_identity(&root.join("missing.md")), None);
        let _ = std::fs::remove_dir_all(root);
    }

    struct RemoveOnDrop(PathBuf);
    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A temporary root for the stop-boundary tests. Canonical, so the walk's
    /// realpath'd directories and the lexical git roots spell the same path
    /// (macOS `/var` is a link to `/private/var`).
    fn stop_boundary_root(name: &str) -> RemoveOnDrop {
        RemoveOnDrop(temp_dir(name).canonicalize().unwrap())
    }

    /// CC `:238-240`: the walk starts from `resolve(cwd)`, lexically, so a
    /// cwd spelled through a link (macOS `/var` is `/private/var`; on Windows
    /// std `canonicalize` would add `\\?\`) still stops at its literal git root
    /// and never reaches the `.claude/` of a directory above the repository.
    #[test]
    fn walk_stops_at_the_literal_git_root_of_a_non_canonical_cwd() {
        let root = RemoveOnDrop(temp_dir("non-canonical-stop"));
        let repo = root.0.join("repo");
        let cwd = repo.join("sub");
        create_dirs(&[
            repo.join(".git"),
            cwd.join(".claude/commands"),
            root.0.join(".claude/commands"),
        ]);

        let dirs = get_project_dirs_up_to_home("commands", &cwd);
        assert_eq!(dirs, vec![cwd.join(".claude/commands")], "{dirs:?}");
    }

    fn create_dirs(dirs: &[PathBuf]) {
        for dir in dirs {
            std::fs::create_dir_all(dir).unwrap();
        }
    }

    /// Lays out `worktree` as a linked worktree of `main` the way `git
    /// worktree add` does, so `findCanonicalGitRoot(worktree)` is `main`.
    fn link_worktree(main: &Path, worktree: &Path) {
        let git_dir = main.join(".git/worktrees/feature");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::create_dir_all(worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", git_dir.display()),
        )
        .unwrap();
        std::fs::write(git_dir.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            git_dir.join("gitdir"),
            format!("{}\n", worktree.join(".git").display()),
        )
        .unwrap();
    }

    /// Maps to: CC `markdownConfigLoader.ts:191-220` `resolveStopBoundary`,
    /// whose session git root is `findGitRoot(getProjectRoot())`. From a
    /// nested repository inside the project the walk goes on to the project's
    /// `.claude/`; the original cwd and the cwd, each a checkout outside the
    /// project, do not decide the boundary.
    #[test]
    fn project_dirs_walk_past_a_nested_repository_to_the_project_root() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = stop_boundary_root("cometix-md-loader-stop-boundary");
        let project = root.0.join("project");
        let nested = project.join("vendor/lib");
        let original = root.0.join("original");
        let cwd = root.0.join("cwd");
        create_dirs(&[
            project.join(".git"),
            project.join(".claude/skills"),
            nested.join(".git"),
            nested.join(".claude/skills"),
            original.join(".git"),
            cwd.join(".git"),
        ]);
        let _project = crate::utils::test_env::PinnedProjectDir::at(&project);
        crate::bootstrap::state::set_original_cwd(&original);
        crate::bootstrap::state::set_cwd_state(&cwd);

        assert_eq!(
            get_project_dirs_up_to_home("skills", &nested),
            [
                nested.join(".claude/skills"),
                project.join(".claude/skills")
            ]
        );
    }

    /// Maps to: CC `markdownConfigLoader.ts:199-207` — a linked worktree of
    /// the session's repository resolves back to it
    /// (`findCanonicalGitRoot`), so the walk keeps stopping at the worktree's
    /// own `.git`: it is not widened to the main checkout around it, and the
    /// main checkout's `.claude/` is not collected a second time.
    #[test]
    fn project_dirs_stop_at_a_worktree_of_the_session_repository() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = stop_boundary_root("cometix-md-loader-same-repo");
        let main = root.0.join("main");
        let worktree = main.join(".claude/worktrees/feature");
        create_dirs(&[main.join(".claude/skills")]);
        link_worktree(&main, &worktree);
        create_dirs(&[worktree.join(".claude/skills"), worktree.join("src")]);
        let _project = crate::utils::test_env::PinnedProjectDir::at(&main);
        crate::bootstrap::state::set_original_cwd(&worktree);
        crate::bootstrap::state::set_cwd_state(worktree.join("src"));

        assert_eq!(
            get_project_dirs_up_to_home("skills", &worktree),
            [worktree.join(".claude/skills")]
        );
    }

    /// Maps to: CC `markdownConfigLoader.ts:194-196` — with no git root above
    /// the project root, the boundary is the cwd's own nearest `.git`: a
    /// `.claude/` above that repository is not collected.
    #[test]
    fn project_dirs_stop_at_the_cwd_repository_when_the_project_has_none() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = stop_boundary_root("cometix-md-loader-no-session-root");
        let project = root.0.join("plain");
        let repo = root.0.join("repo");
        let sub = repo.join("sub");
        create_dirs(&[
            project.clone(),
            root.0.join(".claude/skills"),
            repo.join(".git"),
            repo.join(".claude/skills"),
            sub.join(".claude/skills"),
        ]);
        let _project = crate::utils::test_env::PinnedProjectDir::at(&project);
        crate::bootstrap::state::set_original_cwd(&repo);
        crate::bootstrap::state::set_cwd_state(&sub);

        assert_eq!(
            get_project_dirs_up_to_home("skills", &sub),
            [sub.join(".claude/skills"), repo.join(".claude/skills")]
        );
    }

    /// Maps to: CC `markdownConfigLoader.ts:208-219` — a session started in a
    /// linked worktree has that worktree as its git root. A cwd inside it has
    /// the same nearest `.git` (`nCwdGitRoot === nSessionRoot`), which is not
    /// a nested repository, so the walk stops there and leaves the main
    /// checkout's `.claude/` out.
    #[test]
    fn project_dirs_stop_at_the_worktree_a_session_started_in() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = stop_boundary_root("cometix-md-loader-worktree-session");
        let main = root.0.join("main");
        let worktree = main.join(".claude/worktrees/feature");
        let src = worktree.join("src");
        create_dirs(&[main.join(".claude/skills")]);
        link_worktree(&main, &worktree);
        create_dirs(&[worktree.join(".claude/skills"), src.join(".claude/skills")]);
        let _project = crate::utils::test_env::PinnedProjectDir::at(&worktree);
        crate::bootstrap::state::set_original_cwd(&main);
        crate::bootstrap::state::set_cwd_state(&src);

        assert_eq!(
            get_project_dirs_up_to_home("skills", &src),
            [src.join(".claude/skills"), worktree.join(".claude/skills")]
        );
    }

    #[test]
    fn sparse_worktree_falls_back_to_main_repository_markdown_directory() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let root = temp_dir("cometix-md-loader-worktree");
        let main = root.join("main");
        let worktree = root.join("worktree");
        let worktree_git_dir = main.join(".git/worktrees/worktree");
        std::fs::create_dir_all(&worktree_git_dir).unwrap();
        std::fs::create_dir_all(main.join(".claude/agents")).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            main.join(".claude/agents/reviewer.md"),
            "---\nname: reviewer\n---\nreview",
        )
        .unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", worktree_git_dir.display()),
        )
        .unwrap();
        std::fs::write(worktree_git_dir.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            worktree_git_dir.join("gitdir"),
            format!("{}\n", worktree.join(".git").display()),
        )
        .unwrap();

        let config_home = root.join("config");
        let managed = root.join("managed");
        std::fs::create_dir_all(&config_home).unwrap();
        std::fs::create_dir_all(&managed).unwrap();
        let _config_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home);
        let _managed_guard = EnvVarGuard::set("CLAUDE_CODE_MANAGED_SETTINGS_PATH", &managed);
        let _sources_guard = AllowedSourcesGuard::capture();
        crate::bootstrap::state::set_allowed_setting_sources(vec![
            "userSettings".to_string(),
            "projectSettings".to_string(),
            "localSettings".to_string(),
        ]);

        let files = load_markdown_files_for_subdir("agents", &worktree);

        assert!(files.iter().any(|file| {
            file.source == MarkdownConfigSource::ProjectSettings
                && file.file_path.ends_with(".claude/agents/reviewer.md")
        }));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn load_markdown_files_for_subdir_preserves_official_source_order() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = temp_dir("cometix-md-loader");
        let config_home = root.join("config");
        let managed = root.join("managed");
        let project = root.join("project");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        for dir in [
            config_home.join("output-styles"),
            managed.join(".claude/output-styles"),
            project.join(".claude/output-styles"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(
            managed.join(".claude/output-styles/managed.md"),
            "---\nname: Managed\n---\nmanaged prompt",
        )
        .unwrap();
        std::fs::write(
            config_home.join("output-styles/user.md"),
            "---\nname: User\n---\nuser prompt",
        )
        .unwrap();
        std::fs::write(
            project.join(".claude/output-styles/project.md"),
            "---\nname: Project\n---\nproject prompt",
        )
        .unwrap();

        let _config_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home);
        let _managed_guard = EnvVarGuard::set("CLAUDE_CODE_MANAGED_SETTINGS_PATH", &managed);
        let old_cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(&project).unwrap();
        let files = load_markdown_files_for_subdir("output-styles", &project);
        std::env::set_current_dir(old_cwd).unwrap();
        let _ = std::fs::remove_dir_all(root);

        let sources = files
            .iter()
            .map(|file| file.source.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            sources,
            vec!["policySettings", "userSettings", "projectSettings"]
        );
        assert_eq!(files[0].content, "managed prompt");
    }
    #[test]
    fn description_matches_actual_bun_header_whitespace_and_utf16_oracle() {
        let cases: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/oracles/plugin-command-dependencies-0916/description-oracle.json"
        ))
        .unwrap();
        for case in cases.as_array().unwrap() {
            let input = case["input"].as_str().unwrap();
            let units = case["units"]
                .as_array()
                .unwrap()
                .iter()
                .map(|unit| unit.as_u64().unwrap() as u16)
                .collect::<Vec<_>>();
            // The existing Rust String output projects a cut lone surrogate.
            assert_eq!(
                extract_description_from_markdown(input, "Default"),
                String::from_utf16_lossy(&units),
                "input={input:?}"
            );
        }
    }
}
