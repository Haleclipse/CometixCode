//! Maps to: CC `tools/PowerShellTool/gitSafety.ts`.
//!
//! Git can be weaponized for sandbox escape via two vectors:
//! 1. Bare-repo attack: if cwd contains HEAD + objects/ + refs/ but no valid
//!    .git/HEAD, Git treats cwd as a bare repository and runs hooks from cwd.
//! 2. Git-internal write + git: a compound command creates HEAD/objects/refs/
//!    hooks/ then runs git — the git subcommand executes the freshly-created
//!    malicious hooks.

use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

pub use crate::utils::powershell::parser::PS_TOKENIZER_DASH_CHARS;

const GIT_INTERNAL_PREFIXES: [&str; 4] = ["head", "objects", "refs", "hooks"];

static FILESYSTEM_PROVIDER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:[A-Za-z0-9_.]+\\){0,3}FileSystem::").expect("valid provider prefix regex")
});
static DRIVE_RELATIVE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z]:($|[^/\\])").expect("valid drive-relative regex"));
/// CC `gitSafety.ts:126`, `:175` `/^git~\d+($|\/)/`; JS `\d` is ASCII.
static SHORT_NAME_GIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^git~[0-9]+($|/)").expect("valid 8.3 short name regex"));
static DRIVE_PREFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z]:").expect("valid drive prefix regex"));

/// CC `getCwd()` (`gitSafety.ts:25`, `:107`): the directory the PowerShell
/// command runs in (`utils/Shell.ts:218` spawns at `pwd()`), not the process
/// cwd.
fn cwd() -> String {
    crate::utils::cwd::get_cwd().display().to_string()
}

/// Maps to: CC `gitSafety.ts:23-38#resolveCwdReentry`.
fn resolve_cwd_reentry(normalized: &str) -> String {
    if !normalized.starts_with("../") {
        return normalized.to_string();
    }
    let cwd = cwd();
    let cwd_base = std::path::Path::new(&cwd)
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if cwd_base.is_empty() {
        return normalized.to_string();
    }
    let prefix = format!("../{cwd_base}/");
    let mut value = normalized.to_string();
    while let Some(rest) = value.strip_prefix(&prefix) {
        value = rest.to_string();
    }
    if value == format!("../{cwd_base}") {
        return ".".to_string();
    }
    value
}

/// Maps to: CC `path.posix.normalize(path)` as used by `normalizeGitPathArg`.
fn posix_normalize(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let is_absolute = path.starts_with('/');
    let has_trailing_slash = path.ends_with('/');
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => match segments.last() {
                Some(last) if *last != ".." => {
                    segments.pop();
                }
                _ => {
                    if !is_absolute {
                        segments.push("..");
                    }
                }
            },
            other => segments.push(other),
        }
    }
    let mut joined = segments.join("/");
    if joined.is_empty() {
        return if is_absolute {
            "/".to_string()
        } else if has_trailing_slash {
            "./".to_string()
        } else {
            ".".to_string()
        };
    }
    if has_trailing_slash {
        joined.push('/');
    }
    if is_absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

/// Maps to: CC `gitSafety.ts:48-87#normalizeGitPathArg`.
fn normalize_git_path_arg(arg: &str) -> String {
    let mut value = arg.to_string();

    if value
        .chars()
        .next()
        .is_some_and(|first| PS_TOKENIZER_DASH_CHARS.contains(&first) || first == '/')
    {
        if let Some(colon) = value
            .char_indices()
            .skip(1)
            .find_map(|(index, character)| (character == ':').then_some(index))
        {
            value = value[colon + 1..].to_string();
        }
    }

    value = value
        .strip_prefix(['\'', '"'])
        .unwrap_or(&value)
        .to_string();
    value = value
        .strip_suffix(['\'', '"'])
        .unwrap_or(&value)
        .to_string();
    value = value.replace('`', "");
    value = FILESYSTEM_PROVIDER_RE.replace(&value, "").to_string();
    if DRIVE_RELATIVE_RE.is_match(&value) {
        value = value[2..].to_string();
    }
    value = value.replace('\\', "/");

    // Win32 CreateFileW per-component: iteratively strip trailing spaces, then
    // trailing dots, stopping if the result is `.` or `..`.
    value = value
        .split('/')
        .map(|component| {
            if component.is_empty() {
                return String::new();
            }
            let mut current = component.to_string();
            loop {
                let previous = current.clone();
                current = current.trim_end_matches(' ').to_string();
                if current == "." || current == ".." {
                    return current;
                }
                current = current.trim_end_matches('.').to_string();
                if current == previous {
                    break;
                }
            }
            if current.is_empty() {
                ".".to_string()
            } else {
                current
            }
        })
        .collect::<Vec<_>>()
        .join("/");

    value = posix_normalize(&value);
    if let Some(rest) = value.strip_prefix("./") {
        value = rest.to_string();
    }
    value.to_lowercase()
}

/// Maps to: CC `gitSafety.ts:106-122#resolveEscapingPathToCwdRelative`.
///
/// `resolve(cwd, n)` is Node's `path.resolve`, so on Windows a drive-rooted
/// `/users/me/proj/head` lands on the cwd's drive and `../head` stops at a
/// drive root; the comparison uses the platform separator, as `sep` does.
fn resolve_escaping_path_to_cwd_relative(normalized: &str) -> Option<String> {
    let cwd = cwd();
    // Reconstruct a platform-resolvable path from the posix-normalized form.
    // `normalized` has forward slashes (`normalize_git_path_arg` converted
    // `\` to `/`); `resolve()` handles forward slashes on Windows.
    let absolute =
        crate::utils::fs_operations::native::resolve_path(Path::new(&cwd), Path::new(normalized))
            .map(|path| path.display().to_string())
            .unwrap_or_else(|_| Path::new(&cwd).join(normalized).display().to_string());
    let separator = std::path::MAIN_SEPARATOR_STR;
    let cwd_with_separator = if cwd.ends_with(separator) {
        cwd.clone()
    } else {
        format!("{cwd}{separator}")
    };
    // Case-insensitive comparison: `normalize_git_path_arg` lowercased
    // `normalized`, but cwd may be mixed-case (e.g. C:\Users\...).
    let absolute_lower = absolute.to_lowercase();
    let cwd_lower = cwd.to_lowercase();
    let cwd_with_separator_lower = cwd_with_separator.to_lowercase();
    if absolute_lower == cwd_lower {
        return Some(".".to_string());
    }
    if !absolute_lower.starts_with(&cwd_with_separator_lower) {
        return None;
    }
    Some(
        absolute
            .get(cwd_with_separator.len()..)?
            .replace('\\', "/")
            .to_lowercase(),
    )
}

/// Maps to: CC `gitSafety.ts:124-132#matchesGitInternalPrefix`.
fn matches_git_internal_prefix(normalized: &str) -> bool {
    if normalized == "head" || normalized == ".git" {
        return true;
    }
    if normalized.starts_with(".git/") || SHORT_NAME_GIT_RE.is_match(normalized) {
        return true;
    }
    GIT_INTERNAL_PREFIXES.iter().any(|prefix| {
        *prefix != "head"
            && (normalized == *prefix || normalized.starts_with(&format!("{prefix}/")))
    })
}

/// Maps to: CC `gitSafety.ts:170-176#matchesDotGitPrefix`.
fn matches_dot_git_prefix(normalized: &str) -> bool {
    normalized == ".git"
        || normalized.starts_with(".git/")
        || SHORT_NAME_GIT_RE.is_match(normalized)
}

fn escapes_cwd(normalized: &str) -> bool {
    normalized.starts_with("../")
        || normalized.starts_with('/')
        || DRIVE_PREFIX_RE.is_match(normalized)
}

/// Maps to: CC `gitSafety.ts:139-151#isGitInternalPathPS`.
pub fn is_git_internal_path_ps(arg: &str) -> bool {
    let normalized = resolve_cwd_reentry(&normalize_git_path_arg(arg));
    if matches_git_internal_prefix(&normalized) {
        return true;
    }
    if escapes_cwd(&normalized) {
        if let Some(relative) = resolve_escaping_path_to_cwd_relative(&normalized) {
            return matches_git_internal_prefix(&relative);
        }
    }
    false
}

/// Maps to: CC `gitSafety.ts:158-168#isDotGitPathPS`.
pub fn is_dot_git_path_ps(arg: &str) -> bool {
    let normalized = resolve_cwd_reentry(&normalize_git_path_arg(arg));
    if matches_dot_git_prefix(&normalized) {
        return true;
    }
    if escapes_cwd(&normalized) {
        if let Some(relative) = resolve_escaping_path_to_cwd_relative(&normalized) {
            return matches_dot_git_prefix(&relative);
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC `gitSafety.ts:126`, `:175` `/^git~\d+($|\/)/`: JS `\d` is ASCII, so
    /// an Arabic-Indic digit is not an 8.3 short name.
    #[test]
    fn short_git_name_digits_are_ascii_as_official() {
        let cases = [
            ("git~1", true),
            ("git~1/hooks", true),
            ("git~\u{665}", false),
        ];
        assert_eq!(
            cases.map(|(path, _)| (path, matches_dot_git_prefix(path))),
            cases
        );
    }

    #[test]
    fn git_internal_paths_match_official_prefix_set() {
        for arg in [
            "HEAD",
            "hooks/pre-commit",
            "refs",
            "objects/ab",
            ".git",
            ".git/config",
            "GIT~1/hooks",
            "./hooks/pre-commit",
            ".\\hooks\\pre-commit",
            "'hooks/pre-commit'",
            "-Path:hooks/pre-commit",
            "FileSystem::hooks/pre-commit",
            "hoo`ks/pre-commit",
            "hooks /pre-commit",
        ] {
            assert!(is_git_internal_path_ps(arg), "arg={arg:?}");
        }

        for arg in ["src/main.rs", "headers/x.h", "../../etc/passwd"] {
            assert!(!is_git_internal_path_ps(arg), "arg={arg:?}");
        }
    }

    #[test]
    fn dot_git_paths_exclude_bare_repo_shaped_names() {
        assert!(is_dot_git_path_ps(".git/hooks/pre-commit"));
        assert!(is_dot_git_path_ps("git~1/config"));
        assert!(!is_dot_git_path_ps("hooks/pre-commit"));
        assert!(!is_dot_git_path_ps("HEAD"));
    }

    #[test]
    fn cwd_reentry_resolves_back_into_the_working_directory() {
        let cwd = cwd();
        let base = std::path::Path::new(&cwd)
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if base.is_empty() {
            return;
        }
        assert!(is_git_internal_path_ps(&format!("../{base}/hooks")));
        assert!(is_dot_git_path_ps(&format!("../{base}/.git/config")));
    }

    /// CC `resolveCwdReentry` takes `basename(getCwd())` (`gitSafety.ts:25`)
    /// and `resolveEscapingPathToCwdRelative` resolves against `getCwd()`
    /// (`:107`); after a main-thread `cd` (`Shell.ts:447-464` `setCwd`) both
    /// are the cwd state. The process cwd is neither directory here.
    #[test]
    fn git_internal_paths_resolve_against_the_cwd_state_like_official_get_cwd() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let _project = crate::utils::test_env::PinnedProjectDir::at("/projects/original");
        crate::bootstrap::state::set_cwd_state("/projects/original/sub-repo");

        assert!(is_git_internal_path_ps("../sub-repo/hooks"));
        assert!(is_git_internal_path_ps("/projects/original/sub-repo/HEAD"));
        assert!(!is_git_internal_path_ps("/projects/original/HEAD"));
    }

    /// Inside an agent's `runWithCwdOverride` (`AgentTool.tsx:913-917`) both
    /// `getCwd()` reads (`gitSafety.ts:25`, `:107`) are the agent's worktree,
    /// not the original cwd that is also the main thread's cwd state.
    #[test]
    fn agent_git_internal_paths_match_official_run_with_cwd_override() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let _project = crate::utils::test_env::PinnedProjectDir::at("/projects/original");
        let seen = futures::executor::block_on(crate::utils::cwd::run_with_cwd_override(
            std::path::PathBuf::from("/projects/original/.claude/worktrees/agent"),
            async {
                [
                    "../agent/hooks",
                    "/projects/original/.claude/worktrees/agent/HEAD",
                    "/projects/original/HEAD",
                ]
                .map(is_git_internal_path_ps)
            },
        ));
        assert_eq!(seen, [true, true, false]);
    }

    /// CC `resolveEscapingPathToCwdRelative` resolves with Node's
    /// `path.resolve(cwd, n)` and compares with `cwd + sep`
    /// (`gitSafety.ts:106-122`): on Windows a drive-rooted `\Users\…\HEAD`
    /// lands on the cwd's drive, and `..\HEAD` from a drive root stays at
    /// that root, so both name the cwd's own `HEAD`.
    #[cfg(windows)]
    #[test]
    fn windows_drive_rooted_head_paths_match_official_resolve() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let in_project = {
            let _project = crate::utils::test_env::PinnedProjectDir::at(r"C:\Users\me\proj");
            is_git_internal_path_ps(r"\Users\me\proj\HEAD")
        };
        let _drive_root = crate::utils::test_env::PinnedProjectDir::at(r"C:\");
        assert_eq!(
            (in_project, is_git_internal_path_ps(r"..\HEAD")),
            (true, true)
        );
    }
}
