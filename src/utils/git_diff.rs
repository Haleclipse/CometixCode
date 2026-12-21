//! Maps to: CC `utils/gitDiff.ts:16-382` — current-working-tree diff
//! statistics/hunks consumed by `useDiffData` and `DiffDialog`.
//!
//! This module deliberately keeps git process execution in `utils/`, not in
//! components. Commands are local, read-only, disable credential prompting,
//! and retain the official five-second timeout.

use crate::types::message::StructuredDiffHunk;
use crate::utils::process_env::JsTruthy;
use crate::utils::string_utils::JS_WHITESPACE_CLASS;
use regex::Regex;
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitDiffStats {
    pub files_count: usize,
    pub lines_added: usize,
    pub lines_removed: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PerFileStats {
    pub added: usize,
    pub removed: usize,
    pub is_binary: bool,
    pub is_untracked: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitDiffResult {
    pub stats: GitDiffStats,
    pub per_file_stats: BTreeMap<String, PerFileStats>,
    pub hunks: BTreeMap<String, Vec<StructuredDiffHunk>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NumstatResult {
    pub stats: GitDiffStats,
    pub per_file_stats: BTreeMap<String, PerFileStats>,
}

const GIT_TIMEOUT_MS: u64 = 5_000;
const MAX_FILES: usize = 50;
const MAX_DIFF_SIZE_BYTES: usize = 1_000_000;
const MAX_LINES_PER_FILE: usize = 400;
const MAX_FILES_FOR_DETAILS: usize = 500;

static HUNK_HEADER_RE: LazyLock<Regex> = LazyLock::new(|| {
    // JS `\d` is ASCII; the regex crate's is Unicode.
    Regex::new(r"^@@ -([0-9]+)(?:,([0-9]+))? \+([0-9]+)(?:,([0-9]+))? @@")
        .expect("valid git hunk regex")
});
/// Maps to: CC `utils/gitDiff.ts:373-375`, with JS's ASCII `\d` and its
/// `\s` (`JS_WHITESPACE_CLASS`: no NEL, BOM included).
static SHORTSTAT_RE: LazyLock<Regex> = LazyLock::new(|| {
    let s = format!("[{JS_WHITESPACE_CLASS}]");
    Regex::new(&format!(
        r"([0-9]+){s}+files?{s}+changed(?:,{s}+([0-9]+){s}+insertions?\(\+\))?(?:,{s}+([0-9]+){s}+deletions?\(-\))?"
    ))
    .expect("valid git shortstat regex")
});

async fn git_output(cwd: &Path, args: &[&str]) -> Option<(i32, String)> {
    let mut command = tokio::process::Command::new(crate::utils::git::git_exe());
    // CC gitDiff.ts runs git through execFileNoThrow: process.env, nothing added.
    crate::utils::subprocess_env::apply_process_env(&mut command);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_millis(GIT_TIMEOUT_MS), command.output())
        .await
        .ok()?
        .ok()?;
    let stdout = strip_final_newline(String::from_utf8_lossy(&output.stdout).into_owned());
    Some((output.status.code().unwrap_or(1), stdout))
}

/// Maps to: npm `strip-final-newline` 3.0.0, execa's default
/// `stripFinalNewline` as `execFileNoThrow` returns stdout
/// (`utils/execFileNoThrow.ts:110-120`): a final LF goes, then a final CR,
/// each on its own — a lone trailing CR goes too.
fn strip_final_newline(mut stdout: String) -> String {
    if stdout.ends_with('\n') {
        stdout.pop();
    }
    if stdout.ends_with('\r') {
        stdout.pop();
    }
    stdout
}

/// Maps to: CC `utils/gitDiff.ts:307-326` `isInTransientGitState`.
async fn is_in_transient_git_state() -> bool {
    // CC `:308` `getGitDir(getCwd())` (`git.ts:231` → `resolveGitDir`).
    let Some(git_dir) =
        crate::utils::git::git_filesystem::resolve_git_dir(&crate::utils::cwd::get_cwd())
    else {
        return false;
    };
    [
        "MERGE_HEAD",
        "REBASE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
    ]
    .iter()
    .any(|name| git_dir.join(name).exists())
}

/// Maps to: CC `utils/gitDiff.ts:334-362` `fetchUntrackedFiles`.
async fn fetch_untracked_files(
    cwd: &Path,
    max_files: usize,
) -> Option<BTreeMap<String, PerFileStats>> {
    let (code, stdout) = git_output(
        cwd,
        &[
            "--no-optional-locks",
            "ls-files",
            "--others",
            "--exclude-standard",
        ],
    )
    .await?;
    if code != 0 || stdout.trim().is_empty() {
        return None;
    }
    let entries = stdout
        .trim()
        .lines()
        .filter(|path| !path.is_empty())
        .take(max_files)
        .map(|path| {
            (
                path.to_string(),
                PerFileStats {
                    is_untracked: true,
                    ..PerFileStats::default()
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
    (!entries.is_empty()).then_some(entries)
}

/// Maps to: CC `utils/gitDiff.ts:49-108` `fetchGitDiff`.
///
/// The repository checks read `getCwd()` (`:50` `getIsGit`, `:55`
/// `isInTransientGitState`); the git subcommands pass no `cwd` to
/// `execFileNoThrow`, so they run in the process cwd.
pub async fn fetch_git_diff() -> Option<GitDiffResult> {
    if !crate::utils::git::get_is_git(&crate::utils::cwd::get_cwd()) {
        return None;
    }
    if is_in_transient_git_state().await {
        return None;
    }
    let cwd = &std::env::current_dir().ok()?;

    if let Some((0, shortstat)) =
        git_output(cwd, &["--no-optional-locks", "diff", "HEAD", "--shortstat"]).await
    {
        if let Some(stats) = parse_shortstat(&shortstat) {
            if stats.files_count > MAX_FILES_FOR_DETAILS {
                return Some(GitDiffResult {
                    stats,
                    ..GitDiffResult::default()
                });
            }
        }
    }

    let (code, numstat) =
        git_output(cwd, &["--no-optional-locks", "diff", "HEAD", "--numstat"]).await?;
    if code != 0 {
        return None;
    }
    let NumstatResult {
        mut stats,
        mut per_file_stats,
    } = parse_git_numstat(&numstat);

    let remaining_slots = MAX_FILES.saturating_sub(per_file_stats.len());
    if remaining_slots > 0 {
        if let Some(untracked) = fetch_untracked_files(cwd, remaining_slots).await {
            stats.files_count += untracked.len();
            per_file_stats.extend(untracked);
        }
    }

    Some(GitDiffResult {
        stats,
        per_file_stats,
        hunks: BTreeMap::new(),
    })
}

/// Maps to: CC `utils/gitDiff.ts:114-135` `fetchGitDiffHunks`.
/// Same cwd split as [`fetch_git_diff`] (`:117` `getIsGit`, `:120`
/// `isInTransientGitState`, `:124-128` no `cwd`).
pub async fn fetch_git_diff_hunks() -> BTreeMap<String, Vec<StructuredDiffHunk>> {
    if !crate::utils::git::get_is_git(&crate::utils::cwd::get_cwd()) {
        return BTreeMap::new();
    }
    if is_in_transient_git_state().await {
        return BTreeMap::new();
    }
    let Ok(cwd) = std::env::current_dir() else {
        return BTreeMap::new();
    };
    let Some((0, stdout)) = git_output(&cwd, &["--no-optional-locks", "diff", "HEAD"]).await else {
        return BTreeMap::new();
    };
    parse_git_diff(&stdout)
}

/// Maps to: CC `utils/gitDiff.ts:148-189` `parseGitNumstat`.
pub fn parse_git_numstat(stdout: &str) -> NumstatResult {
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut valid_file_count = 0usize;
    let mut per_file_stats = BTreeMap::new();

    for line in stdout.trim().lines().filter(|line| !line.is_empty()) {
        let parts = line.split('\t').collect::<Vec<_>>();
        if parts.len() < 3 {
            continue;
        }
        valid_file_count += 1;
        let is_binary = parts[0] == "-" || parts[1] == "-";
        let file_added = if is_binary {
            0
        } else {
            parts[0].parse::<usize>().unwrap_or(0)
        };
        let file_removed = if is_binary {
            0
        } else {
            parts[1].parse::<usize>().unwrap_or(0)
        };
        added += file_added;
        removed += file_removed;
        if per_file_stats.len() < MAX_FILES {
            per_file_stats.insert(
                parts[2..].join("\t"),
                PerFileStats {
                    added: file_added,
                    removed: file_removed,
                    is_binary,
                    is_untracked: false,
                },
            );
        }
    }

    NumstatResult {
        stats: GitDiffStats {
            files_count: valid_file_count,
            lines_added: added,
            lines_removed: removed,
        },
        per_file_stats,
    }
}

fn parse_hunk_number(captures: &regex::Captures<'_>, index: usize, default: usize) -> usize {
    captures
        .get(index)
        .and_then(|value| value.as_str().parse::<usize>().ok())
        .unwrap_or(default)
}

fn is_diff_metadata(line: &str) -> bool {
    line.starts_with("index ")
        || line.starts_with("---")
        || line.starts_with("+++")
        || line.starts_with("new file")
        || line.starts_with("deleted file")
        || line.starts_with("old mode")
        || line.starts_with("new mode")
        || line.starts_with("Binary files")
}

/// JS `string.split(/^marker/m)`: the marker only where a line starts — the
/// input's start or after a JS line terminator (`\n`, `\r`, U+2028, U+2029).
/// Equivalent only for a non-empty marker without line terminators, which is
/// what the one caller passes.
fn split_at_line_starts<'a>(text: &'a str, marker: &str) -> Vec<&'a str> {
    debug_assert!(!marker.is_empty() && !marker.contains(['\n', '\r', '\u{2028}', '\u{2029}']));
    let mut parts = Vec::new();
    let mut start = 0;
    let mut search = 0;
    while let Some(found) = text[search..].find(marker) {
        let at = search + found;
        if at == 0 || text[..at].ends_with(['\n', '\r', '\u{2028}', '\u{2029}']) {
            parts.push(&text[start..at]);
            start = at + marker.len();
        }
        search = at + marker.len();
    }
    parts.push(&text[start..]);
    parts
}

/// Maps to: CC `utils/gitDiff.ts:221-223`,
/// `lines[0]?.match(/^a\/(.+?) b\/(.+)$/)` and its second group. `.` matches
/// no line terminator and `$` only the end, so a header holding `\n`, `\r`,
/// U+2028 or U+2029 does not match; the lazy first group takes at least one
/// character, up to the first ` b/` that leaves a non-empty path.
fn header_file_path(header: &str) -> Option<&str> {
    let rest = header.strip_prefix("a/")?;
    if rest.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return None;
    }
    rest.match_indices(" b/")
        .filter(|(at, _)| *at > 0)
        .map(|(at, marker)| &rest[at + marker.len()..])
        .find(|path| !path.is_empty())
}

/// Maps to: CC `utils/gitDiff.ts:200-298` `parseGitDiff`.
pub fn parse_git_diff(stdout: &str) -> BTreeMap<String, Vec<StructuredDiffHunk>> {
    let mut result = BTreeMap::new();
    if stdout.trim().is_empty() {
        return result;
    }

    // CC `:207` `stdout.split(/^diff --git /m).filter(Boolean)`.
    for file_diff in split_at_line_starts(stdout, "diff --git ")
        .into_iter()
        .filter(|part| !part.is_empty())
    {
        if result.len() >= MAX_FILES {
            break;
        }
        // CC `:214`: `fileDiff.length`, in UTF-16 units (never more than
        // the UTF-8 bytes, so the byte length screens first).
        if file_diff.len() > MAX_DIFF_SIZE_BYTES
            && file_diff.encode_utf16().count() > MAX_DIFF_SIZE_BYTES
        {
            continue;
        }
        let lines = file_diff.split('\n').collect::<Vec<_>>();
        let Some(header) = lines.first().copied() else {
            continue;
        };
        let Some(file_path) = header_file_path(header) else {
            continue;
        };

        let mut file_hunks = Vec::new();
        let mut current_hunk = None::<StructuredDiffHunk>;
        let mut line_count = 0usize;
        for line in lines.into_iter().skip(1) {
            if let Some(captures) = HUNK_HEADER_RE.captures(line) {
                if let Some(hunk) = current_hunk.take() {
                    file_hunks.push(hunk);
                }
                current_hunk = Some(StructuredDiffHunk {
                    old_start: parse_hunk_number(&captures, 1, 0),
                    old_lines: parse_hunk_number(&captures, 2, 1),
                    new_start: parse_hunk_number(&captures, 3, 0),
                    new_lines: parse_hunk_number(&captures, 4, 1),
                    lines: Vec::new(),
                });
                continue;
            }
            if is_diff_metadata(line) {
                continue;
            }
            if let Some(hunk) = current_hunk.as_mut() {
                if line_count < MAX_LINES_PER_FILE
                    && (line.starts_with('+')
                        || line.starts_with('-')
                        || line.starts_with(' ')
                        || line.is_empty())
                {
                    hunk.lines.push(line.to_string());
                    line_count += 1;
                }
            }
        }
        if let Some(hunk) = current_hunk {
            file_hunks.push(hunk);
        }
        if !file_hunks.is_empty() {
            result.insert(file_path.to_string(), file_hunks);
        }
    }
    result
}

/// Maps to: CC `utils/gitDiff.ts:371-382` `parseShortstat`.
pub fn parse_shortstat(stdout: &str) -> Option<GitDiffStats> {
    let captures = SHORTSTAT_RE.captures(stdout)?;
    Some(GitDiffStats {
        files_count: parse_hunk_number(&captures, 1, 0),
        lines_added: parse_hunk_number(&captures, 2, 0),
        lines_removed: parse_hunk_number(&captures, 3, 0),
    })
}

/// Maps to CC `utils/gitDiff.ts#ToolUseDiff`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolUseDiff {
    pub filename: String,
    pub status: ToolUseDiffStatus,
    pub additions: usize,
    pub deletions: usize,
    pub changes: usize,
    pub patch: String,
    pub repository: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolUseDiffStatus {
    Modified,
    Added,
}

impl ToolUseDiff {
    /// CC `gitDiffSchema` wire projection (`FileEditTool/types.ts:46-60`) —
    /// the shape `gitDiff` records inside `toolUseResult`. `repository` is
    /// nullable-optional in the schema; the recorder writes it verbatim, so
    /// an absent value rides as `null`.
    pub fn to_official_json(&self) -> serde_json::Value {
        serde_json::json!({
            "filename": self.filename,
            "status": match self.status {
                ToolUseDiffStatus::Modified => "modified",
                ToolUseDiffStatus::Added => "added",
            },
            "additions": self.additions,
            "deletions": self.deletions,
            "changes": self.changes,
            "patch": self.patch,
            "repository": self.repository,
        })
    }

    /// The Rust stand-in for `gitDiffSchema` validation: six required keys,
    /// `status` a strict two-value enum, `repository` nullable-optional.
    pub fn from_official_json(value: &serde_json::Value) -> Option<Self> {
        let map = value.as_object()?;
        Some(Self {
            filename: map.get("filename")?.as_str()?.to_string(),
            status: match map.get("status")?.as_str()? {
                "modified" => ToolUseDiffStatus::Modified,
                "added" => ToolUseDiffStatus::Added,
                _ => return None,
            },
            additions: map.get("additions")?.as_u64()? as usize,
            deletions: map.get("deletions")?.as_u64()? as usize,
            changes: map.get("changes")?.as_u64()? as usize,
            patch: map.get("patch")?.as_str()?.to_string(),
            repository: match map.get("repository") {
                None | Some(serde_json::Value::Null) => None,
                Some(serde_json::Value::String(repository)) => Some(repository.clone()),
                Some(_) => return None,
            },
        })
    }
}

async fn run_single_file_git(root: &Path, args: &[&str]) -> Option<(bool, String)> {
    let mut command = tokio::process::Command::new(crate::utils::git::git_exe());
    // CC gitDiff.ts runs git through execFileNoThrow: process.env, nothing added.
    crate::utils::subprocess_env::apply_process_env(&mut command);
    command.args(args).current_dir(root);
    let output = tokio::time::timeout(Duration::from_millis(3_000), command.output())
        .await
        .ok()?
        .ok()?;
    // CC `gitDiff.ts:415-431` goes through `execFileNoThrowWithCwd`, the same
    // execa default.
    Some((
        output.status.success(),
        strip_final_newline(String::from_utf8_lossy(&output.stdout).into_owned()),
    ))
}

async fn github_repository(root: &Path) -> Option<String> {
    let (success, stdout) =
        run_single_file_git(root, &["config", "--get", "remote.origin.url"]).await?;
    if !success {
        return None;
    }
    let remote = stdout.trim().trim_end_matches(".git");
    let suffix = remote
        .split_once("github.com:")
        .map(|(_, suffix)| suffix)
        .or_else(|| remote.split_once("github.com/").map(|(_, suffix)| suffix))?;
    let mut components = suffix.trim_matches('/').split('/');
    let owner = components.next()?;
    let repository = components.next()?;
    (!owner.is_empty() && !repository.is_empty()).then(|| format!("{owner}/{repository}"))
}

fn parse_raw_single_file_diff(
    filename: String,
    raw_diff: &str,
    status: ToolUseDiffStatus,
    repository: Option<String>,
) -> ToolUseDiff {
    let mut in_hunks = false;
    let mut additions = 0usize;
    let mut deletions = 0usize;
    let mut patch_lines = Vec::new();
    for line in raw_diff.split('\n') {
        if line.starts_with("@@") {
            in_hunks = true;
        }
        if in_hunks {
            patch_lines.push(line);
            if line.starts_with('+') && !line.starts_with("+++") {
                additions += 1;
            } else if line.starts_with('-') && !line.starts_with("---") {
                deletions += 1;
            }
        }
    }
    ToolUseDiff {
        filename,
        status,
        additions,
        deletions,
        changes: additions + deletions,
        patch: patch_lines.join("\n"),
        repository,
    }
}

async fn get_single_file_diff_ref(root: &Path) -> String {
    let base_branch =
        if let Some(base_ref) = crate::utils::process_env::var("CLAUDE_CODE_BASE_REF").truthy() {
            base_ref
        } else {
            // Maps to cached `getDefaultBranch()`: origin/HEAD, then remote
            // main/master existence, then the official `main` fallback.
            let symbolic = run_single_file_git(
                root,
                &["symbolic-ref", "refs/remotes/origin/HEAD", "--short"],
            )
            .await
            .and_then(|(success, output)| success.then_some(output))
            .map(|output| {
                output
                    .trim()
                    .strip_prefix("origin/")
                    .unwrap_or(output.trim())
                    .to_string()
            });
            if let Some(branch) = symbolic.filter(|branch| !branch.is_empty()) {
                branch
            } else {
                let mut branch = None;
                for candidate in ["main", "master"] {
                    if run_single_file_git(
                        root,
                        &[
                            "rev-parse",
                            "--verify",
                            &format!("refs/remotes/origin/{candidate}"),
                        ],
                    )
                    .await
                    .is_some_and(|(success, _)| success)
                    {
                        branch = Some(candidate.to_string());
                        break;
                    }
                }
                branch.unwrap_or_else(|| "main".to_string())
            }
        };
    let Some((success, stdout)) =
        run_single_file_git(root, &["merge-base", "HEAD", &base_branch]).await
    else {
        return "HEAD".to_string();
    };
    if success && !stdout.trim().is_empty() {
        stdout.trim().to_string()
    } else {
        "HEAD".to_string()
    }
}

/// Maps to CC `utils/gitDiff.ts#fetchSingleFileGitDiff`.
pub async fn fetch_single_file_git_diff(absolute_file_path: &Path) -> Option<ToolUseDiff> {
    const MAX_DIFF_SIZE_BYTES: u64 = 1_000_000;

    let git_root_start = if absolute_file_path.is_dir() {
        absolute_file_path
    } else {
        absolute_file_path.parent().unwrap_or(absolute_file_path)
    };
    let git_root = crate::utils::git::find_git_root(git_root_start)?;
    // Preserve the model/tool's logical path (including a direct symlink)
    // like Node `path.relative`; choose a lexical `.git` ancestor when one is
    // available so macOS `/var` ↔ `/private/var` aliases remain comparable.
    let logical_git_root = absolute_file_path
        .ancestors()
        .skip(1)
        .find(|ancestor| ancestor.join(".git").exists())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| git_root.clone());
    let git_path = absolute_file_path
        .strip_prefix(&logical_git_root)
        .ok()?
        .to_string_lossy()
        .replace('\\', "/");
    let repository = github_repository(&git_root).await;
    let tracked = run_single_file_git(
        &git_root,
        &[
            "--no-optional-locks",
            "ls-files",
            "--error-unmatch",
            &git_path,
        ],
    )
    .await?
    .0;

    if tracked {
        let diff_ref = get_single_file_diff_ref(&git_root).await;
        let (success, stdout) = run_single_file_git(
            &git_root,
            &["--no-optional-locks", "diff", &diff_ref, "--", &git_path],
        )
        .await?;
        if !success || stdout.is_empty() {
            return None;
        }
        return Some(parse_raw_single_file_diff(
            git_path,
            &stdout,
            ToolUseDiffStatus::Modified,
            repository,
        ));
    }

    let metadata = std::fs::metadata(absolute_file_path).ok()?;
    if metadata.len() > MAX_DIFF_SIZE_BYTES || !metadata.is_file() {
        return None;
    }
    let bytes = std::fs::read(absolute_file_path).ok()?;
    let content = String::from_utf8_lossy(&bytes);
    let mut lines = content.split('\n').collect::<Vec<_>>();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let line_count = lines.len();
    let added_lines = lines
        .into_iter()
        .map(|line| format!("+{line}"))
        .collect::<Vec<_>>()
        .join("\n");
    Some(ToolUseDiff {
        filename: git_path,
        status: ToolUseDiffStatus::Added,
        additions: line_count,
        deletions: 0,
        changes: line_count,
        patch: format!("@@ -0,0 +1,{line_count} @@\n{added_lines}"),
        repository,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC `gitDiff.ts:308` `getGitDir(getCwd())`: the transient-state check
    /// reads the scoped directory's repository, not the process cwd's.
    #[tokio::test]
    async fn transient_git_state_reads_get_cwd() {
        let root = std::env::temp_dir().join(format!("cometix-git-diff-{}", uuid::Uuid::new_v4()));
        let merging = root.join("merging");
        let clean = root.join("clean");
        std::fs::create_dir_all(merging.join(".git")).unwrap();
        std::fs::create_dir_all(clean.join(".git")).unwrap();
        std::fs::write(merging.join(".git/MERGE_HEAD"), "0\n").unwrap();
        let cwd_override = &crate::utils::cwd::CWD_OVERRIDE;
        assert!(
            cwd_override
                .scope(merging.join("sub"), is_in_transient_git_state())
                .await
        );
        assert!(!cwd_override.scope(clean, is_in_transient_git_state()).await);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn parse_git_numstat_matches_official_counts_binary_and_tab_paths() {
        let parsed =
            parse_git_numstat("2\t1\tsrc/a.rs\n-\t-\tassets/logo.bin\n3\t0\tpath\twith-tab\n");
        assert_eq!(parsed.stats.files_count, 3);
        assert_eq!(parsed.stats.lines_added, 5);
        assert_eq!(parsed.stats.lines_removed, 1);
        assert!(parsed.per_file_stats["assets/logo.bin"].is_binary);
        assert_eq!(parsed.per_file_stats["path\twith-tab"].added, 3);
    }

    #[tokio::test]
    async fn single_file_diff_covers_tracked_and_untracked_files_without_network() {
        let root = std::env::temp_dir().join(format!(
            "cometix-single-file-git-diff-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(&root)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {:?}: {}",
                args,
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "--quiet"]);
        git(&["config", "user.email", "write-test@example.com"]);
        git(&["config", "user.name", "Write Test"]);
        git(&[
            "remote",
            "add",
            "origin",
            "git@github.com:owner/repository.git",
        ]);
        let tracked = root.join("tracked.txt");
        std::fs::write(&tracked, "old\n").unwrap();
        git(&["add", "tracked.txt"]);
        git(&["commit", "--quiet", "-m", "initial"]);
        std::fs::write(&tracked, "new\n").unwrap();

        let diff = fetch_single_file_git_diff(&tracked).await.unwrap();
        assert_eq!(diff.status, ToolUseDiffStatus::Modified);
        assert_eq!((diff.additions, diff.deletions, diff.changes), (1, 1, 2));
        assert!(diff.patch.starts_with("@@"));
        assert!(diff.patch.contains("-old"));
        assert!(diff.patch.contains("+new"));
        assert_eq!(diff.repository.as_deref(), Some("owner/repository"));

        let added = root.join("added.txt");
        std::fs::write(&added, "one\ntwo\n").unwrap();
        let diff = fetch_single_file_git_diff(&added).await.unwrap();
        assert_eq!(diff.status, ToolUseDiffStatus::Added);
        assert_eq!((diff.additions, diff.deletions, diff.changes), (2, 0, 2));
        assert_eq!(diff.patch, "@@ -0,0 +1,2 @@\n+one\n+two");

        let _ = std::fs::remove_dir_all(root);
    }
}
