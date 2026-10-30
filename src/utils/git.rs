//! Maps to: CC `utils/git.ts`.
//!
//! Git readers and the memoized executable resolver retain their source owner.
//! Broader git-state/cache parity remains tracked in `docs/MODULE_MAP.tsv`.

pub mod git_filesystem;
pub mod gitignore;

use std::path::{Component, Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

/// Maps to: CC `utils/git.ts:212-216#gitExe`.
/// The zero-argument memo retains both a located executable and the `git`
/// fallback for the process. PathBuf carries the source executable string;
/// cloning it does not normalize or re-resolve the cached path.
pub fn git_exe() -> PathBuf {
    static GIT_EXE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    GIT_EXE
        .get_or_init(|| {
            crate::utils::which::which_sync("git").unwrap_or_else(|| PathBuf::from("git"))
        })
        .clone()
}

/// Maps to: CC `utils/git.ts:218-230` `getIsGit`.
/// CC memoizes the zero-argument call for the process: only its first invocation
/// reads getCwd(). The explicit cwd carries that invocation's scoped directory;
/// later invocations retain the first answer, including after a directory change.
pub fn get_is_git(cwd: &Path) -> bool {
    static IS_GIT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *IS_GIT.get_or_init(|| find_git_root(cwd).is_some())
}

/// Maps to: CC `utils/git.ts:27-85` findGitRootImpl memoized closure.
static FIND_GIT_ROOT_IMPL: std::sync::LazyLock<
    crate::utils::memoize::LruMemoizedFunction<PathBuf, Option<PathBuf>>,
> = std::sync::LazyLock::new(|| {
    crate::utils::memoize::memoize_with_lru(
        |start_path: &PathBuf| {
            let absolute = if start_path.is_absolute() {
                start_path.to_path_buf()
            } else {
                std::env::current_dir().ok()?.join(start_path)
            };
            let mut current = normalize_lexically(&absolute);

            loop {
                if std::fs::metadata(current.join(".git"))
                    .is_ok_and(|metadata| metadata.is_dir() || metadata.is_file())
                {
                    return Some(normalize_unicode(current));
                }
                let Some(parent) = current.parent() else {
                    return None;
                };
                if parent == current {
                    return None;
                }
                current = parent.to_path_buf();
            }
        },
        |path| path.to_string_lossy().into_owned(),
        Some(50),
    )
});

/// Maps to: CC `utils/git.ts:97-109` findGitRoot / createFindGitRoot wrapper.
/// The raw argument spelling is the memo key; only the cache miss resolves it.
pub fn find_git_root(start_path: &Path) -> Option<PathBuf> {
    FIND_GIT_ROOT_IMPL.call(&start_path.to_path_buf())
}

/// Maps to: CC `utils/git.ts:107` findGitRoot.cache shared property.
/// A Rust accessor carries the cache property on the source callable object.
pub fn find_git_root_cache() -> &'static crate::utils::memoize::LruMemoizedCache<Option<PathBuf>> {
    &FIND_GIT_ROOT_IMPL.cache
}

/// Resolve worktrees to the canonical main repository identity.
///
/// Maps to CC `utils/git.ts#findCanonicalGitRoot`, including validation of the
/// `.git`/`commondir`/backlink chain before trusting paths controlled by a repo.
pub fn find_canonical_git_root(start_path: &Path) -> Option<PathBuf> {
    let git_root = find_git_root(start_path)?;
    resolve_canonical_root(&git_root).or(Some(git_root))
}

fn resolve_canonical_root(git_root: &Path) -> Option<PathBuf> {
    let git_content = read_small_trimmed(&git_root.join(".git"))?;
    let git_dir = {
        use crate::utils::string_utils::JsTrim as _;
        git_content.strip_prefix("gitdir:")?.js_trim()
    };
    let worktree_git_dir = resolve_from(git_root, Path::new(git_dir));
    let common_dir_value = read_small_trimmed(&worktree_git_dir.join("commondir"))?;
    let common_dir = resolve_from(&worktree_git_dir, Path::new(&common_dir_value));

    // CC `:156` and `:168` compare strings with `!==`; `PathBuf` equality is
    // by component and would equate `c:\r` with `C:\r` on Windows.
    let expected_parent = normalize_lexically(&common_dir.join("worktrees"));
    if worktree_git_dir
        .parent()
        .map(normalize_lexically)
        .is_none_or(|parent| parent.as_os_str() != expected_parent.as_os_str())
    {
        return None;
    }
    let backlink_value = read_small_trimmed(&worktree_git_dir.join("gitdir"))?;
    // CC `git.ts:165-168`: the JavaScript `realpathSync` from `fs` (no NFC),
    // which resolves links but keeps each other component's spelling, on both
    // sides of the comparison.
    let backlink =
        crate::utils::fs_operations::native::realpath_sync(Path::new(&backlink_value)).ok()?;
    let expected = crate::utils::fs_operations::native::realpath_sync(git_root)
        .ok()?
        .join(".git");
    if backlink.as_os_str() != expected.as_os_str() {
        return None;
    }

    if common_dir.file_name().is_some_and(|name| name == ".git") {
        common_dir
            .parent()
            .map(|path| normalize_unicode(path.to_path_buf()))
    } else {
        Some(normalize_unicode(common_dir))
    }
}

/// CC `git.ts:128/140/166` `readFileSync(path, 'utf-8').trim()`: invalid UTF-8
/// decodes to U+FFFD and JS `trim` strips (a BOM goes, NEL stays).
/// DEVIATION(SAFETY): these files are attacker-controlled in a cloned repo;
/// a FIFO there would block CC's read forever and a huge file would be read
/// whole, so only a regular file up to 64 KiB is read. A real `.git` file,
/// `commondir` or `gitdir` is a single path; for anything else the checkout is
/// just not mapped to a main repository (nothing inherited from it).
fn read_small_trimmed(path: &Path) -> Option<String> {
    use crate::utils::string_utils::JsTrim as _;
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > 64 * 1024 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&bytes).js_trim().to_string())
}

fn resolve_from(base: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        normalize_lexically(path)
    } else {
        normalize_lexically(&base.join(path))
    }
}

fn normalize_lexically(path: &Path) -> PathBuf {
    path.components()
        .fold(PathBuf::new(), |mut output, component| {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    if output.file_name().is_some_and(|name| name != "..") {
                        output.pop();
                    } else if !output.has_root() {
                        output.push("..");
                    }
                }
                other => output.push(other.as_os_str()),
            }
            output
        })
}

fn normalize_unicode(path: PathBuf) -> PathBuf {
    PathBuf::from(path.to_string_lossy().nfc().collect::<String>())
}

/// Maps to: CC `utils/git.ts:261-263` `getBranch` → `getCachedBranch()`:
/// the branch name, or `'HEAD'` outside a repository or when detached, read
/// from `.git/HEAD` without a spawn and cached until a watched git file
/// changes. The first call resolves the repository from `getCwd()` and reads
/// files, so UI callers still keep it off the render thread (`LogSelector`
/// lands it through `use_future`, as CC's mount effect does).
pub fn get_branch() -> String {
    git_filesystem::get_cached_branch()
}

/// Maps to: CC `utils/git.ts:876-925#isCurrentDirectoryBareGitRepo`.
///
/// True when the cwd has bare-repository indicators (`HEAD` file, `objects/`
/// or `refs/` directory) and no valid `.git` reference, in which case Git
/// treats the cwd as the repository and runs hooks from it. A `.git` file
/// (worktree, submodule) or a `.git/HEAD` regular file is a valid reference;
/// a `.git/HEAD` that is not a regular file is not. Reads through the active
/// `FsOperations` (`getFsImplementation().statSync`, which follows symlinks)
/// at `getCwd()`; each indicator is checked on its own, an error on one does
/// not mask another.
///
/// The Bash read-only check carries its own copy, `tools/bash_tool/
/// read_only_validation.rs#is_bare_git_repo`, with the same decisions.
pub fn is_current_directory_bare_git_repo() -> bool {
    let fs = crate::utils::fs_operations::get_fs_implementation();
    let cwd = crate::utils::cwd::get_cwd();

    let git_path = cwd.join(".git");
    if let Ok(stats) = fs.stat_sync(&git_path) {
        if stats.is_file() {
            return false;
        }
        if stats.is_dir()
            && fs
                .stat_sync(&git_path.join("HEAD"))
                .is_ok_and(|head| head.is_file())
        {
            return false;
        }
    }

    fs.stat_sync(&cwd.join("HEAD"))
        .is_ok_and(|stats| stats.is_file())
        || fs
            .stat_sync(&cwd.join("objects"))
            .is_ok_and(|stats| stats.is_dir())
        || fs
            .stat_sync(&cwd.join("refs"))
            .is_ok_and(|stats| stats.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC `git.ts:876-925`: a `.git` file or a `.git/HEAD` regular file is a
    /// valid reference; otherwise a `HEAD` file, an `objects/` or a `refs/`
    /// directory in the cwd marks a bare repository.
    #[test]
    fn current_directory_bare_git_repo_follows_official_indicators() {
        struct Root(PathBuf);
        impl Drop for Root {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = Root(std::env::temp_dir().join(format!(
            "cometix-bare-git-{}",
            uuid::Uuid::new_v4().simple()
        )));
        let case = |name: &str, dirs: &[&str], files: &[&str]| {
            let cwd = root.0.join(name);
            std::fs::create_dir_all(&cwd).unwrap();
            for dir in dirs {
                std::fs::create_dir_all(cwd.join(dir)).unwrap();
            }
            for file in files {
                std::fs::write(cwd.join(file), "").unwrap();
            }
            crate::utils::cwd::CWD_OVERRIDE.sync_scope(cwd, is_current_directory_bare_git_repo)
        };
        assert!(!case("empty", &[], &[]));
        assert!(case("head", &[], &["HEAD"]));
        assert!(case("objects", &["objects"], &[]));
        assert!(case("refs", &["refs"], &[]));
        assert!(!case("head-dir", &["HEAD"], &[]));
        assert!(!case("valid", &[".git"], &[".git/HEAD", "HEAD"]));
        assert!(!case("gitfile", &["objects"], &[".git"]));
        assert!(case("git-without-head", &[".git", "refs"], &[]));
        assert!(case("git-head-dir", &[".git/HEAD"], &["HEAD"]));
    }

    #[cfg(unix)]
    #[test]
    fn git_exe_matches_official_first_lookup_memo_for_path_and_fallback() {
        use std::os::unix::fs::PermissionsExt;
        // CC utils/git.ts:212-216. Each case runs in a fresh process so neither
        // the zero-argument memo nor Bun-compatible startup PATH is reset by
        // a test-only production hook. A candidate is never executed.
        const PROBE: &str = "COMETIX_GIT_EXE_MEMO_PROBE";
        if let Some(mode) = crate::utils::process_env::var(PROBE) {
            crate::utils::process_env::capture_startup();
            let directory = PathBuf::from(crate::utils::process_env::var_os("PATH").unwrap());
            let executable = directory.join("git");
            let expected = if mode == "found" {
                executable.clone()
            } else {
                PathBuf::from("git")
            };
            assert_eq!(git_exe().as_os_str(), expected.as_os_str());
            if mode == "found" {
                std::fs::remove_file(&executable).unwrap();
                assert_eq!(crate::utils::which::which_sync("git"), None);
            } else {
                std::fs::write(&executable, "#!/bin/sh\nprintf unexpected > executed\n").unwrap();
                std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))
                    .unwrap();
                assert_eq!(crate::utils::which::which_sync("git"), Some(executable));
            }
            assert_eq!(git_exe().as_os_str(), expected.as_os_str());
            assert_eq!(git_exe().as_os_str(), expected.as_os_str());
            assert!(!directory.join("executed").exists());
            return;
        }
        for mode in ["found", "fallback"] {
            let root = TestDir::new();
            if mode == "found" {
                let executable = root.path().join("git");
                std::fs::write(&executable, "#!/bin/sh\nprintf unexpected > executed\n").unwrap();
                std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))
                    .unwrap();
            }
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "utils::git::tests::git_exe_matches_official_first_lookup_memo_for_path_and_fallback",
                    "--nocapture",
                ])
                .env(PROBE, mode)
                .env("PATH", root.path())
                .current_dir(root.path())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            while child.try_wait().unwrap().is_none() {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("git_exe memo probe timed out: {mode}");
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "{mode}: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(!root.path().join("executed").exists());
        }
    }

    // Test-only RAII fixture; no runtime counterpart or additional dependency.
    struct TestDir(std::path::PathBuf);

    impl TestDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("cometix-git-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&path).expect("create isolated test directory");
            Self(path)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn get_is_git_matches_official_marker_and_first_invocation_cache() {
        let root = TestDir::new();
        // CC utils/git.ts:218-230 delegates to findGitRoot, not git rev-parse.
        // A .git marker is sufficient, even if not a usable Git repository.
        std::fs::write(root.path().join(".git"), "not a git repository").unwrap();
        assert!(get_is_git(root.path()));
        std::fs::remove_file(root.path().join(".git")).unwrap();
        let elsewhere = TestDir::new();
        // The source memoized closure has no arguments: later cwd changes or
        // marker removal cannot cause an uncached second filesystem check.
        assert!(get_is_git(elsewhere.path()));
    }

    #[test]
    fn get_is_git_matches_official_cached_false_after_marker_creation() {
        let root = TestDir::new();
        // CC utils/git.ts:218-230 caches false as well as true.
        assert!(!get_is_git(root.path()));
        std::fs::create_dir(root.path().join(".git")).unwrap();
        assert!(!get_is_git(root.path()));
    }

    #[test]
    fn get_branch_is_total_like_official_cached_reader() {
        // The checkout may or may not be a git repository in test packaging;
        // the API must return a string rather than surfacing process failures.
        let _ = get_branch();
    }

    #[test]
    fn find_git_root_matches_official_bun_raw_key_lru_promotion_and_null() {
        // CC utils/git.ts:27-109 + memoize.ts:234-269. Original Bun oracle:
        // proof/plugin-installed-git-0914/bun-oracle.json root-lru/raw-key.
        let root = TestDir::new();
        let missing = root.path().join("missing");
        find_git_root_cache().clear();
        assert_eq!(find_git_root(&missing), None);
        std::fs::create_dir_all(missing.join(".git")).unwrap();
        for index in 0..49 {
            find_git_root(&root.path().join(format!("miss-{index}")));
        }
        assert_eq!(find_git_root_cache().size(), 50);
        assert_eq!(find_git_root(&missing), None);
        find_git_root(&root.path().join("miss-49"));
        assert!(find_git_root_cache().has(&missing.to_string_lossy()));
        for index in 50..100 {
            find_git_root(&root.path().join(format!("miss-{index}")));
        }
        assert!(!find_git_root_cache().has(&missing.to_string_lossy()));
        assert_eq!(find_git_root(&missing), Some(missing.clone()));
        find_git_root_cache().clear();
        find_git_root(&missing);
        let spelled = format!("{}/./", missing.display());
        find_git_root(Path::new(&spelled));
        assert_eq!(find_git_root_cache().size(), 2);
        assert!(find_git_root_cache().has(&missing.to_string_lossy()));
        assert!(find_git_root_cache().has(&spelled));
        find_git_root_cache().clear();
        assert_eq!(find_git_root_cache().size(), 0);
    }
}
