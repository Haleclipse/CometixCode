//! Maps to: CC `utils/git/gitFilesystem.ts`.
//!
//! The `.git` readers, the arbitrary-directory and worktree HEAD readers, and
//! the `GitFileWatcher` with its `branch` and `defaultBranch` entries
//! (`getCachedBranch`, `getCachedDefaultBranch`). The watcher's `head` and
//! `remoteUrl` entries are not ported.
//!
//! The readers are synchronous where CC's are `async`: each reads a few small
//! files, and the cached branch is read by synchronous transcript writers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use crate::utils::string_utils::JsTrim as _;

// Maps to: CC utils/git/gitFilesystem.ts:28 resolveGitDirCache.
// Keys are resolved path strings, not PathBuf equality (which folds spelling).
static RESOLVE_GIT_DIR_CACHE: LazyLock<Mutex<HashMap<String, Option<PathBuf>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Maps to: CC utils/git/gitFilesystem.ts:31-33 clearResolveGitDirCache.
/// Deliberately does not clear the separate findGitRoot memo.
pub fn clear_resolve_git_dir_cache() {
    RESOLVE_GIT_DIR_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

/// Maps to: CC utils/git/gitFilesystem.ts:40-76 resolveGitDir. CC's optional
/// `startPath` defaults to `getCwd()`; callers pass it explicitly.
pub fn resolve_git_dir(start_path: &Path) -> Option<PathBuf> {
    let cwd = if start_path.is_absolute() {
        super::normalize_lexically(start_path)
    } else {
        super::resolve_from(&std::env::current_dir().ok()?, start_path)
    };
    let key = cwd.to_string_lossy().into_owned();
    if let Some(cached) = RESOLVE_GIT_DIR_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
        .cloned()
    {
        return cached;
    }
    let result = if let Some(root) = super::find_git_root(&cwd) {
        let git_path = root.join(".git");
        match std::fs::metadata(&git_path) {
            Ok(metadata) => {
                if metadata.is_file() {
                    match read_utf8_trimmed(&git_path) {
                        Ok(content) => {
                            if let Some(raw_dir) = content.strip_prefix("gitdir:") {
                                Some(super::resolve_from(&root, Path::new(raw_dir.js_trim())))
                            } else {
                                Some(git_path)
                            }
                        }
                        Err(_) => None,
                    }
                } else {
                    Some(git_path)
                }
            }
            Err(_) => None,
        }
    } else {
        None
    };
    RESOLVE_GIT_DIR_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(key, result.clone());
    result
}

/// Maps to: CC utils/git/gitFilesystem.ts:98-119 isSafeRefName.
pub fn is_safe_ref_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '/'])
        && !name.contains("..")
        && !name.split('/').any(|part| part == "." || part.is_empty())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/._+@-".contains(&byte))
}

/// Maps to: CC utils/git/gitFilesystem.ts:129-131 isValidGitSha.
pub fn is_valid_git_sha(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Maps to: CC utils/git/gitFilesystem.ts:151-152 readGitHead return union.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitHead {
    Branch { name: String },
    Detached { sha: String },
}

/// Maps to: CC utils/git/gitFilesystem.ts:149-183 readGitHead.
pub fn read_git_head(git_dir: &Path) -> Option<GitHead> {
    let content = read_utf8_trimmed(&git_dir.join("HEAD")).ok()?;
    if let Some(reference) = content.strip_prefix("ref:") {
        let reference = reference.js_trim();
        if let Some(name) = reference.strip_prefix("refs/heads/") {
            return is_safe_ref_name(name).then(|| GitHead::Branch { name: name.into() });
        }
        if !is_safe_ref_name(reference) {
            return None;
        }
        return Some(GitHead::Detached {
            sha: resolve_ref(git_dir, reference).unwrap_or_default(),
        });
    }
    is_valid_git_sha(&content).then_some(GitHead::Detached { sha: content })
}

/// Maps to: CC utils/git/gitFilesystem.ts:203-219 resolveRef.
pub fn resolve_ref(git_dir: &Path, reference: &str) -> Option<String> {
    if let Some(result) = resolve_ref_in_dir(git_dir, reference) {
        return Some(result);
    }
    if let Some(common_dir) = get_common_dir(git_dir) {
        if common_dir.as_os_str() != git_dir.as_os_str() {
            return resolve_ref_in_dir(&common_dir, reference);
        }
    }
    None
}

/// Maps to: CC utils/git/gitFilesystem.ts:221-266 resolveRefInDir.
fn resolve_ref_in_dir(dir: &Path, reference: &str) -> Option<String> {
    // Node path.join does not discard dir when its second string starts '/'.
    let mut joined = dir.as_os_str().to_os_string();
    if !joined.is_empty() {
        joined.push(std::path::MAIN_SEPARATOR_STR);
    }
    joined.push(reference);
    let ref_path = super::normalize_lexically(Path::new(&joined));
    if let Ok(content) = read_utf8_trimmed(&ref_path) {
        if let Some(target) = content.strip_prefix("ref:") {
            let target = target.js_trim();
            if !is_safe_ref_name(target) {
                return None;
            }
            // No source hop limit/cycle fallback to invent here.
            return resolve_ref(dir, target);
        }
        return is_valid_git_sha(&content).then_some(content);
    }
    if let Ok(bytes) = std::fs::read(dir.join("packed-refs")) {
        let packed = String::from_utf8_lossy(&bytes);
        for line in packed.split('\n') {
            if line.starts_with(['#', '^']) {
                continue;
            }
            let Some((sha, name)) = line.split_once(' ') else {
                continue;
            };
            if name == reference {
                return is_valid_git_sha(sha).then(|| sha.to_string());
            }
        }
    }
    None
}

/// Maps to: CC utils/git/gitFilesystem.ts:287-309 readRawSymref: the branch
/// name a loose symref under `branch_prefix` points at, or `None` (not a
/// loose ref, another prefix, or an unsafe name).
pub fn read_raw_symref(git_dir: &Path, ref_path: &str, branch_prefix: &str) -> Option<String> {
    let content = read_utf8_trimmed(&git_dir.join(ref_path)).ok()?;
    let target = content.strip_prefix("ref:")?.js_trim();
    let name = target.strip_prefix(branch_prefix)?;
    // Reject path traversal and argument injection from a tampered symref.
    is_safe_ref_name(name).then(|| name.to_string())
}

/// Maps to: CC utils/git/gitFilesystem.ts:273-280 getCommonDir.
pub fn get_common_dir(git_dir: &Path) -> Option<PathBuf> {
    let content = read_utf8_trimmed(&git_dir.join("commondir")).ok()?;
    let base = if git_dir.is_absolute() {
        git_dir.to_path_buf()
    } else {
        super::resolve_from(&std::env::current_dir().ok()?, git_dir)
    };
    Some(super::resolve_from(&base, Path::new(&content)))
}

// ---------------------------------------------------------------------------
// GitFileWatcher — CC utils/git/gitFilesystem.ts:325-498
// ---------------------------------------------------------------------------

/// Maps to: CC `:331` `WATCH_INTERVAL_MS`, the `fs.watchFile` polling
/// interval. CC drops it to 10 ms under `NODE_ENV=test`; tests here poll by
/// hand instead.
const WATCH_INTERVAL: std::time::Duration = std::time::Duration::from_millis(1000);

/// What a change to a watched path does (CC's `watchPath` callbacks).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WatchedFile {
    /// `.git/HEAD` → `onHeadChanged` (`:366-368`).
    Head,
    /// `config` and the current branch's ref file → `invalidate`
    /// (`:370-372`, `:424-426`).
    Invalidating,
}

/// The `fs.Stats` fields `fs.watchFile` compares between polls; `None` while
/// the path does not exist (a path that appears is a change).
#[derive(Clone, Debug, PartialEq, Eq)]
struct StatSnapshot {
    modified: Option<std::time::SystemTime>,
    len: u64,
    #[cfg(unix)]
    unix: (i64, i64, u64, u32, u64, u32, u32),
}

fn stat_snapshot(path: &Path) -> Option<StatSnapshot> {
    let metadata = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt as _;
    Some(StatSnapshot {
        modified: metadata.modified().ok(),
        len: metadata.len(),
        #[cfg(unix)]
        unix: (
            metadata.ctime(),
            metadata.ctime_nsec(),
            metadata.ino(),
            metadata.mode(),
            metadata.dev(),
            metadata.uid(),
            metadata.gid(),
        ),
    })
}

/// Maps to: CC `:325-329` `CacheEntry`. Only string entries are ported.
struct CacheEntry {
    value: String,
    dirty: bool,
}

/// Maps to: CC `:333-496` `class GitFileWatcher`. `generation` is the
/// Rust-side handle on the polling thread: `stopWatching` and `reset` bump it
/// and the thread of an older generation exits, as `unwatchFile` stops Node's
/// timers.
#[derive(Default)]
struct GitFileWatcher {
    git_dir: Option<PathBuf>,
    common_dir: Option<PathBuf>,
    initialized: bool,
    watched_paths: Vec<(PathBuf, WatchedFile, Option<StatSnapshot>)>,
    branch_ref_path: Option<PathBuf>,
    cache: HashMap<&'static str, CacheEntry>,
    generation: u64,
}

impl GitFileWatcher {
    /// Maps to: CC `:342-351` `ensureStarted`. The start runs under the
    /// watcher lock, which stands in for `initPromise`.
    fn ensure_started(&mut self) {
        if !self.initialized {
            self.start();
        }
    }

    /// Maps to: CC `:353-380` `start`. `resolveGitDir()` without an argument
    /// resolves from `getCwd()`.
    fn start(&mut self) {
        self.git_dir = resolve_git_dir(&crate::utils::cwd::get_cwd());
        self.initialized = true;
        let Some(git_dir) = self.git_dir.clone() else {
            return;
        };
        self.common_dir = get_common_dir(&git_dir);
        self.watch_path(git_dir.join("HEAD"), WatchedFile::Head);
        let config_dir = self.common_dir.clone().unwrap_or_else(|| git_dir.clone());
        self.watch_path(config_dir.join("config"), WatchedFile::Invalidating);
        self.watch_current_branch_ref();

        let generation = self.generation;
        crate::utils::cleanup_registry::register_cleanup(move || async move {
            let mut watcher = lock_git_watcher();
            if watcher.generation == generation {
                watcher.stop_watching();
            }
        });
        let _ = std::thread::Builder::new()
            .name("git-file-watcher".to_string())
            .spawn(move || {
                loop {
                    std::thread::sleep(WATCH_INTERVAL);
                    if !poll_watched_paths(generation) {
                        break;
                    }
                }
            });
    }

    /// Maps to: CC `:382-385` `watchPath`. Node takes the first `stat` when
    /// the watch starts and compares each poll against the previous one.
    fn watch_path(&mut self, path: PathBuf, kind: WatchedFile) {
        let snapshot = stat_snapshot(&path);
        self.watched_paths.push((path, kind, snapshot));
    }

    /// Maps to: CC `:391-427` `watchCurrentBranchRef`.
    fn watch_current_branch_ref(&mut self) {
        let Some(git_dir) = self.git_dir.clone() else {
            return;
        };
        let head = read_git_head(&git_dir);
        // Branch refs live in commonDir for worktrees (gitDir for regular repos)
        let refs_dir = self.common_dir.clone().unwrap_or(git_dir);
        let ref_path = match head {
            Some(GitHead::Branch { name }) => Some(refs_dir.join("refs").join("heads").join(name)),
            _ => None,
        };
        if ref_path == self.branch_ref_path {
            return;
        }
        if let Some(old) = self.branch_ref_path.take() {
            self.watched_paths.retain(|(path, ..)| path != &old);
        }
        self.branch_ref_path = ref_path.clone();
        // The ref file may not exist yet (new branch before first commit);
        // it counts as a change when it appears.
        if let Some(ref_path) = ref_path {
            self.watch_path(ref_path, WatchedFile::Invalidating);
        }
    }

    /// Maps to: CC `:429-438` `onHeadChanged`. CC defers the re-watch until
    /// scrolling settles (`waitForScrollIdle`); there is no such signal here.
    fn on_head_changed(&mut self) {
        self.invalidate();
        self.watch_current_branch_ref();
    }

    /// Maps to: CC `:440-444` `invalidate`.
    fn invalidate(&mut self) {
        for entry in self.cache.values_mut() {
            entry.dirty = true;
        }
    }

    /// Maps to: CC `:446-452` `stopWatching`.
    fn stop_watching(&mut self) {
        self.watched_paths.clear();
        self.branch_ref_path = None;
        self.generation += 1;
    }
}

static GIT_WATCHER: LazyLock<Mutex<GitFileWatcher>> =
    LazyLock::new(|| Mutex::new(GitFileWatcher::default()));

fn lock_git_watcher() -> std::sync::MutexGuard<'static, GitFileWatcher> {
    GIT_WATCHER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One `fs.watchFile` poll over every watched path. Returns `false` once the
/// watcher of `generation` has stopped.
fn poll_watched_paths(generation: u64) -> bool {
    let mut watcher = lock_git_watcher();
    if watcher.generation != generation {
        return false;
    }
    let mut changed = Vec::new();
    for (path, kind, previous) in &mut watcher.watched_paths {
        let current = stat_snapshot(path);
        if current != *previous {
            *previous = current;
            changed.push(*kind);
        }
    }
    for kind in changed {
        match kind {
            WatchedFile::Head => watcher.on_head_changed(),
            WatchedFile::Invalidating => watcher.invalidate(),
        }
    }
    true
}

/// Maps to: CC `:463-486` `GitFileWatcher.get`: a clean entry is served, a
/// dirty one is cleared before the compute so that a change arriving during
/// it marks the entry dirty again and the result is not stored.
fn get_cached(key: &'static str, compute: fn() -> String) -> String {
    {
        let mut watcher = lock_git_watcher();
        watcher.ensure_started();
        match watcher.cache.get_mut(key) {
            Some(entry) if !entry.dirty => return entry.value.clone(),
            Some(entry) => entry.dirty = false,
            None => {}
        }
    }
    let value = compute();
    let mut watcher = lock_git_watcher();
    match watcher.cache.get_mut(key) {
        Some(entry) => {
            if !entry.dirty {
                entry.value = value.clone();
            }
        }
        None => {
            watcher.cache.insert(
                key,
                CacheEntry {
                    value: value.clone(),
                    dirty: false,
                },
            );
        }
    }
    value
}

/// Maps to: CC `:500-510` `computeBranch`: the branch name, or `'HEAD'`
/// outside a repository, for an unreadable HEAD and when detached.
fn compute_branch() -> String {
    let Some(git_dir) = resolve_git_dir(&crate::utils::cwd::get_cwd()) else {
        return "HEAD".to_string();
    };
    match read_git_head(&git_dir) {
        Some(GitHead::Branch { name }) => name,
        _ => "HEAD".to_string(),
    }
}

/// Maps to: CC `:568-570` `getCachedBranch`.
pub fn get_cached_branch() -> String {
    get_cached("branch", compute_branch)
}

/// Maps to: CC `:544-566` `computeDefaultBranch`: `origin/HEAD`'s target,
/// else the first of `main`/`master` that origin has, else `main`. The
/// remote refs live in the common dir, not a worktree's own git dir.
fn compute_default_branch() -> String {
    let Some(git_dir) = resolve_git_dir(&crate::utils::cwd::get_cwd()) else {
        return "main".to_string();
    };
    let common_dir = get_common_dir(&git_dir).unwrap_or(git_dir);
    if let Some(branch) = read_raw_symref(
        &common_dir,
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/",
    ) {
        return branch;
    }
    for candidate in ["main", "master"] {
        if resolve_ref(&common_dir, &format!("refs/remotes/origin/{candidate}")).is_some() {
            return candidate.to_string();
        }
    }
    "main".to_string()
}

/// Maps to: CC `:580-582` `getCachedDefaultBranch`.
pub fn get_cached_default_branch() -> String {
    get_cached("defaultBranch", compute_default_branch)
}

/// Maps to: CC `:585-587` `resetGitFileWatcher` ("For testing only").
#[cfg(test)]
pub(crate) fn reset_git_file_watcher() {
    let mut watcher = lock_git_watcher();
    watcher.stop_watching();
    watcher.cache.clear();
    watcher.initialized = false;
    watcher.git_dir = None;
    watcher.common_dir = None;
}

/// Maps to: CC utils/git/gitFilesystem.ts:593-606 getHeadForDir.
pub fn get_head_for_dir(cwd: &Path) -> Option<String> {
    let git_dir = resolve_git_dir(cwd)?;
    match read_git_head(&git_dir)? {
        GitHead::Branch { name } => resolve_ref(&git_dir, &format!("refs/heads/{name}")),
        GitHead::Detached { sha } => Some(sha),
    }
}

/// Maps to: CC utils/git/gitFilesystem.ts:619-641 readWorktreeHeadSha: the
/// HEAD of the worktree at `worktree_path`, read through its own `.git`
/// `gitdir:` pointer file with no upward walk — so a path that is no
/// worktree (missing, or a plain directory inside the main repository) is
/// `None`, never the parent repository's HEAD.
pub fn read_worktree_head_sha(worktree_path: &Path) -> Option<String> {
    let pointer = read_utf8_trimmed(&worktree_path.join(".git")).ok()?;
    let target = pointer.strip_prefix("gitdir:")?.js_trim();
    let git_dir = super::resolve_from(worktree_path, Path::new(target));
    match read_git_head(&git_dir)? {
        GitHead::Branch { name } => resolve_ref(&git_dir, &format!("refs/heads/{name}")),
        GitHead::Detached { sha } => Some(sha),
    }
}

// Native expressions for source readFile(..., 'utf-8').trim(). Decoding must be
// lossy, and ECMAScript trim includes FEFF but excludes NEL (unlike str::trim).
fn read_utf8_trimmed(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    Ok(String::from_utf8_lossy(&bytes).js_trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("cometix-git-head-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn put(&self, path: &str, bytes: impl AsRef<[u8]>) {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn git_head_reader_matches_official_bun_head_union_and_empty_sha() {
        // Verbatim results of AST-extracted CC gitFilesystem.ts:149-183/593-606,
        // proof/plugin-installed-git-0914/bun-oracle.json (Bun 1.3.14).
        let cases: serde_json::Value = serde_json::from_str(r#"[{"kind":"head","input":"ref: refs/heads/main\n","parsed":{"type":"branch","name":"main"},"result":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},{"kind":"head","input":"ref:\trefs/heads/feature/a+b@c\r\n","parsed":{"type":"branch","name":"feature/a+b@c"},"result":null},{"kind":"head","input":"ref: refs/heads/../escape","parsed":null,"result":null},{"kind":"head","input":"ref: refs/heads/foo//bar","parsed":null,"result":null},{"kind":"head","input":"ref: refs/heads/-bad","parsed":null,"result":null},{"kind":"head","input":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n","parsed":{"type":"detached","sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"result":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},{"kind":"head","input":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","parsed":{"type":"detached","sha":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},"result":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},{"kind":"head","input":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA","parsed":null,"result":null},{"kind":"head","input":"abc","parsed":null,"result":null},{"kind":"head","input":"ref: refs/remotes/origin/HEAD","parsed":{"type":"detached","sha":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},"result":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},{"kind":"head","input":"ref: refs/remotes/origin/missing","parsed":{"type":"detached","sha":""},"result":""},{"kind":"head","input":"\ufeffaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\ufeff","parsed":{"type":"detached","sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"result":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},{"kind":"head","input":"\u0085aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\u0085","parsed":null,"result":null}]"#).unwrap();
        let root = TestDir::new();
        let sha = "a".repeat(40);
        let sha2 = "b".repeat(64);
        for (index, case) in cases.as_array().unwrap().iter().enumerate() {
            let prefix = format!("head-{index}/.git");
            root.put(&format!("{prefix}/HEAD"), case["input"].as_str().unwrap());
            root.put(&format!("{prefix}/refs/heads/main"), &sha);
            root.put(
                &format!("{prefix}/refs/remotes/origin/HEAD"),
                "ref: refs/remotes/origin/main\n",
            );
            root.put(&format!("{prefix}/refs/remotes/origin/main"), &sha2);
            let parsed = read_git_head(&root.0.join(&prefix));
            let parsed = match parsed {
                None => serde_json::Value::Null,
                Some(GitHead::Branch { name }) => serde_json::json!({"type":"branch","name":name}),
                Some(GitHead::Detached { sha }) => serde_json::json!({"type":"detached","sha":sha}),
            };
            assert_eq!(parsed, case["parsed"], "head {index}");
            assert_eq!(
                serde_json::to_value(get_head_for_dir(&root.0.join(format!("head-{index}"))))
                    .unwrap(),
                case["result"],
                "result {index}"
            );
        }
    }

    #[test]
    fn git_ref_reader_matches_official_bun_loose_packed_and_error_order() {
        // CC gitFilesystem.ts:203-266: invalid loose contents return early;
        // only read errors allow packed fallback; packed lines are not trimmed.
        let sha = "a".repeat(40);
        let sha2 = "b".repeat(64);
        let cases: Vec<(&str, Vec<(&str, Vec<u8>)>, Option<&str>)> = vec![
            (
                "loose",
                vec![("refs/heads/main", format!("{sha}\n").into_bytes())],
                Some(&sha),
            ),
            (
                "packed",
                vec![(
                    "packed-refs",
                    format!("# pack-refs with: peeled\n^{sha}\n{sha2} refs/heads/main\n")
                        .into_bytes(),
                )],
                Some(&sha2),
            ),
            (
                "invalid-loose",
                vec![
                    ("refs/heads/main", b"bad".to_vec()),
                    (
                        "packed-refs",
                        format!("{sha} refs/heads/main\n").into_bytes(),
                    ),
                ],
                None,
            ),
            (
                "symref",
                vec![
                    ("refs/heads/main", b"ref: refs/remotes/origin/main".to_vec()),
                    ("refs/remotes/origin/main", sha.as_bytes().to_vec()),
                ],
                Some(&sha),
            ),
            (
                "unsafe-symref",
                vec![
                    ("refs/heads/main", b"ref: ../escape".to_vec()),
                    (
                        "packed-refs",
                        format!("{sha} refs/heads/main\n").into_bytes(),
                    ),
                ],
                None,
            ),
            (
                "crlf",
                vec![(
                    "packed-refs",
                    format!("{sha} refs/heads/main\r\n").into_bytes(),
                )],
                None,
            ),
            (
                "first-invalid",
                vec![(
                    "packed-refs",
                    format!("bad refs/heads/main\n{sha} refs/heads/main\n").into_bytes(),
                )],
                None,
            ),
            (
                "directory",
                vec![(
                    "packed-refs",
                    format!("{sha} refs/heads/main\n").into_bytes(),
                )],
                Some(&sha),
            ),
            (
                "utf8",
                vec![
                    ("refs/heads/main", vec![255, 10]),
                    (
                        "packed-refs",
                        format!("{sha} refs/heads/main\n").into_bytes(),
                    ),
                ],
                None,
            ),
        ];
        for (name, files, expected) in cases {
            let root = TestDir::new();
            for (path, bytes) in files {
                root.put(path, bytes);
            }
            if name == "directory" {
                std::fs::create_dir_all(root.0.join("refs/heads/main")).unwrap();
            }
            assert_eq!(
                resolve_ref(&root.0, "refs/heads/main").as_deref(),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn git_directory_reader_matches_official_bun_worktree_and_lexical_paths() {
        // CC gitFilesystem.ts:40-76/203-219/273-280: worktree-local loose/packed
        // refs precede common refs; pointer paths are lexical, not realpath.
        let root = TestDir::new();
        let sha = "a".repeat(40);
        let sha2 = "b".repeat(64);
        root.put(
            "work/.git",
            " \u{feff}gitdir: ../main/.git/worktrees/work\r\n",
        );
        root.put("main/.git/worktrees/work/HEAD", "ref: refs/heads/main");
        root.put("main/.git/worktrees/work/commondir", "../..\n");
        root.put("main/.git/refs/heads/main", &sha);
        let dir = root.0.join("main/.git/worktrees/work");
        assert_eq!(resolve_git_dir(&root.0.join("work")), Some(dir.clone()));
        assert_eq!(get_common_dir(&dir), Some(root.0.join("main/.git")));
        assert_eq!(
            get_head_for_dir(&root.0.join("work")).as_deref(),
            Some(sha.as_str())
        );
        root.put("main/.git/worktrees/work/refs/heads/main", &sha2);
        assert_eq!(
            get_head_for_dir(&root.0.join("work")).as_deref(),
            Some(sha2.as_str())
        );
        root.put("main/.git/worktrees/work/refs/heads/main", "bad");
        assert_eq!(
            get_head_for_dir(&root.0.join("work")).as_deref(),
            Some(sha.as_str())
        );
        // The original exported helpers also accept relative gitDir strings.
        // Build an equivalent relative spelling without mutating process cwd.
        #[cfg(unix)]
        {
            let cwd = std::env::current_dir().unwrap();
            let mut relative = PathBuf::new();
            for _ in cwd
                .components()
                .filter(|part| matches!(part, std::path::Component::Normal(_)))
            {
                relative.push("..");
            }
            relative.push(dir.strip_prefix("/").unwrap());
            assert_eq!(get_common_dir(&relative), Some(root.0.join("main/.git")));
            assert_eq!(
                resolve_ref(&relative, "refs/heads/main").as_deref(),
                Some(sha.as_str())
            );
        }
        root.put("malformed/.git", "invalid pointer");
        assert_eq!(
            resolve_git_dir(&root.0.join("malformed")),
            Some(root.0.join("malformed/.git"))
        );
        assert_eq!(get_head_for_dir(&root.0.join("malformed")), None);
        root.put(
            "pointer/.git",
            "gitdir: ../absent/../main/.git/worktrees/work",
        );
        assert_eq!(resolve_git_dir(&root.0.join("pointer")), Some(dir));
        root.put("unborn/.git/HEAD", "ref: refs/heads/unborn");
        assert_eq!(get_head_for_dir(&root.0.join("unborn")), None);
    }

    #[test]
    fn git_directory_cache_matches_official_bun_negative_cache_and_separate_reset() {
        // CC gitFilesystem.ts:28-76 and git.ts:27-109: clearing either cache
        // does not clear the other; null resolutions are real cached entries.
        let root = TestDir::new();
        let fresh = root.0.join("fresh");
        std::fs::create_dir(&fresh).unwrap();
        super::super::find_git_root_cache().clear();
        clear_resolve_git_dir_cache();
        assert_eq!(resolve_git_dir(&fresh), None);
        std::fs::create_dir(fresh.join(".git")).unwrap();
        assert_eq!(resolve_git_dir(&fresh), None);
        clear_resolve_git_dir_cache();
        assert_eq!(resolve_git_dir(&fresh), None);
        super::super::find_git_root_cache().clear();
        assert_eq!(resolve_git_dir(&fresh), None);
        clear_resolve_git_dir_cache();
        assert_eq!(resolve_git_dir(&fresh), Some(fresh.join(".git")));
    }

    /// CC `getCachedBranch` (`:568-570`, `:500-510`, `:463-486`): the branch
    /// is read from HEAD once and served from the cache until a watched file
    /// changes; detached and repository-less answers are `'HEAD'`. Polls are
    /// driven by hand rather than by the watcher's interval.
    #[test]
    fn cached_branch_matches_official_watcher_invalidation_and_head_fallback() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = TestDir::new();
        root.put(".git/HEAD", "ref: refs/heads/main\n");
        let outside = TestDir::new();
        let poll = || {
            let generation = lock_git_watcher().generation;
            poll_watched_paths(generation)
        };
        let branch = |cwd: &Path| {
            crate::utils::cwd::CWD_OVERRIDE.sync_scope(cwd.to_path_buf(), get_cached_branch)
        };

        reset_git_file_watcher();
        assert_eq!(branch(&root.0), "main");
        root.put(".git/HEAD", "ref: refs/heads/feature/x\n");
        assert_eq!(
            branch(&root.0),
            "main",
            "served from the cache until a poll"
        );
        assert!(poll());
        assert_eq!(branch(&root.0), "feature/x");
        assert_eq!(
            lock_git_watcher().branch_ref_path,
            Some(root.0.join(".git/refs/heads/feature/x")),
            "the new branch's ref file is watched"
        );
        root.put(".git/HEAD", format!("{}\n", "a".repeat(40)));
        assert!(poll());
        assert_eq!(branch(&root.0), "HEAD");
        assert_eq!(lock_git_watcher().branch_ref_path, None);

        reset_git_file_watcher();
        assert_eq!(branch(&outside.0), "HEAD");
        let generation = lock_git_watcher().generation;
        reset_git_file_watcher();
        assert!(
            !poll_watched_paths(generation),
            "a reset stops the old poller"
        );
    }
}

#[cfg(test)]
mod phase_tp_f_tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn put(&self, path: &str, bytes: &str) {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// CC `gitFilesystem.ts:619-641` `readWorktreeHeadSha`: a relative
    /// `gitdir:` resolves against the worktree, and a branch HEAD whose ref
    /// lives only in the common dir's `packed-refs` (`:287-309`, through
    /// `commondir`) still resolves; a symref to a missing ref is the empty
    /// SHA, which `getOrCreateWorktree` does not resume (`worktree.ts:243-254`).
    #[test]
    fn a_worktree_head_resolves_through_relative_pointers_and_packed_refs_like_official() {
        let root = Scratch(std::env::temp_dir().join(format!(
            "cometix-tp-f-worktree-head-{}",
            uuid::Uuid::new_v4().simple()
        )));
        std::fs::create_dir_all(&root.0).unwrap();
        let sha = "c".repeat(40);
        root.put("wt/.git", "gitdir: ../repo/.git/worktrees/wt\n");
        root.put("repo/.git/worktrees/wt/HEAD", "ref: refs/heads/feature\n");
        root.put("repo/.git/worktrees/wt/commondir", "../..\n");
        root.put(
            "repo/.git/packed-refs",
            &format!("# pack-refs with: peeled fully-peeled sorted \n{sha} refs/heads/feature\n"),
        );
        assert_eq!(
            read_worktree_head_sha(&root.0.join("wt")).as_deref(),
            Some(sha.as_str())
        );

        root.put(
            "repo/.git/worktrees/wt/HEAD",
            "ref: refs/remotes/origin/missing\n",
        );
        assert_eq!(
            read_worktree_head_sha(&root.0.join("wt")).as_deref(),
            Some("")
        );

        // No upward walk: a plain directory is no worktree.
        std::fs::create_dir_all(root.0.join("repo/plain")).unwrap();
        assert_eq!(read_worktree_head_sha(&root.0.join("repo/plain")), None);
    }
}
