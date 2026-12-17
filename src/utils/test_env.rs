//! Test infrastructure for process-wide state: the environment lock, the
//! environment-variable guard, the pins for the project directory, and the
//! child-process re-run for code that reads the real OS environment.
//!
//! Rust-only, with no CC counterpart: this crate's unit tests share
//! process-global state (the `process_env` carrier, the settings caches, the
//! bootstrap state) and serialise on these locks. The module is compiled only
//! under `cfg(test)` (`utils/mod.rs`). It used to live at the top of
//! `env_utils.rs` (moved 2026-10-03), which maps to CC `utils/envUtils.ts`
//! and should hold only that file's functions.

use crate::utils::process_env::JsTruthy;

/// Serialises the ~200 test modules that mutate process-wide state.
///
/// `lock()` keeps the `LockResult` shape so both established call forms
/// (`.unwrap()` and `.unwrap_or_else(PoisonError::into_inner)`) compile, but it
/// never yields `Err`. The mutex guards `()`, not data: callers pair it with
/// RAII guards that restore what they touched as the stack unwinds, so a
/// panicking test leaves nothing half-written behind the lock. Propagating the
/// poison instead converted one real panic into a `PoisonError` for every later
/// caller in the same process, which buried the failure that mattered under
/// hundreds of derived ones.
pub struct TestEnvLock(std::sync::Mutex<()>);

impl TestEnvLock {
    pub fn lock(&self) -> std::sync::LockResult<TestEnvGuard<'_>> {
        let guard = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reset_settings_derived_caches();
        Ok(TestEnvGuard(guard))
    }
}

/// Makes `settings_cache.rs:10-12`'s stated contract real: the caches derived
/// from settings are cleared on both edges of the critical section.
///
/// Neither cache is keyed — the merged-settings caches and the hooks-config
/// snapshot memoise a read of `CLAUDE_CONFIG_DIR` plus `get_original_cwd()`,
/// the exact state this lock exists to let a test move, and both populate
/// lazily on first read. A test that moved either and restored it left the
/// snapshot taken from its scratch directory behind for everyone after it, and
/// a test that moved neither pinned THIS repository's hooks for the rest of the
/// run. Clearing can never produce a wrong answer, only drop a stale one: the
/// next read re-derives from disk and the environment as they are then.
///
/// The auto-memory path cache is keyed by the project root only, while its
/// value also derives from the memory variables and the trusted settings
/// sources, so it is cleared on the same edges (CC's tests clear it per test,
/// `memdir/paths.ts:219-222`).
pub struct TestEnvGuard<'a>(#[allow(dead_code)] std::sync::MutexGuard<'a, ()>);

fn reset_settings_derived_caches() {
    crate::utils::settings::settings_cache::reset_settings_cache();
    crate::utils::hooks::hooks_config_snapshot::reset_hooks_config_snapshot();
    crate::memdir::paths::clear_auto_mem_path_cache();
}

impl Drop for TestEnvGuard<'_> {
    fn drop(&mut self) {
        reset_settings_derived_caches();
    }
}

pub static TEST_ENV_LOCK: std::sync::LazyLock<TestEnvLock> =
    std::sync::LazyLock::new(|| TestEnvLock(std::sync::Mutex::new(())));

/// The variable `node_os::homedir()` reads, `USERPROFILE` on Windows and
/// `HOME` elsewhere: tests pin the home directory through it.
pub const HOME_VAR: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

/// Overrides of the source-controlled feature table, which
/// `feature_flags::feature_enabled` reads first in tests: `(guard id, flag,
/// enabled)`, the latest set last.
static FEATURE_OVERRIDES: std::sync::Mutex<
    Vec<(u64, crate::utils::feature_flags::FeatureFlag, bool)>,
> = std::sync::Mutex::new(Vec::new());

/// The override the latest live [`FeatureOverrideGuard`] for `flag` holds,
/// if any.
pub(crate) fn feature_override(flag: crate::utils::feature_flags::FeatureFlag) -> Option<bool> {
    FEATURE_OVERRIDES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .rev()
        .find(|(_, overridden, _)| *overridden == flag)
        .map(|(_, _, enabled)| *enabled)
}

/// Turns a build feature on (or off) for the test holding it, so the code it
/// gates stays tested whatever the production table says. Dropping it takes
/// back its own override: the flag then reads what an earlier live guard
/// set, else the table. Process-wide, as the table is: every thread of the
/// test sees it, and nextest's process per test keeps it from any other
/// test. Set it before mounting a component that reads the flag, and keep it
/// until the component is gone: a hook called under `feature_enabled` must
/// see the same answer on every render.
#[must_use = "the override lasts only while the guard is held"]
pub struct FeatureOverrideGuard {
    id: u64,
}

impl FeatureOverrideGuard {
    pub fn set(flag: crate::utils::feature_flags::FeatureFlag, enabled: bool) -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        FEATURE_OVERRIDES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((id, flag, enabled));
        Self { id }
    }
}

impl Drop for FeatureOverrideGuard {
    fn drop(&mut self) {
        FEATURE_OVERRIDES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(id, _, _)| *id != self.id);
    }
}

/// When `enabled`, the build the Bash corpus oracles' tree-sitter column was
/// generated with: CC with `TREE_SITTER_BASH` on and
/// `TREE_SITTER_BASH_SHADOW` off (`generators/harness/run_perm.sh`
/// `features=TREE_SITTER_BASH`), which no `build.ts` build is — the shadow is
/// on in all of them. In the official build the tree decides no Bash
/// permission and `ParsedCommand` reads the regex, for either audience; a
/// test that checks both columns runs its internal-audience pass with this
/// set.
#[must_use = "the build lasts only while the guards are held"]
pub fn tree_sitter_build(enabled: bool) -> Vec<FeatureOverrideGuard> {
    use crate::utils::feature_flags::FeatureFlag;
    if !enabled {
        return Vec::new();
    }
    vec![
        FeatureOverrideGuard::set(FeatureFlag::TreeSitterBash, true),
        FeatureOverrideGuard::set(FeatureFlag::TreeSitterBashShadow, false),
    ]
}

/// Overrides of the compiled build audience, which
/// `build_profile::build_audience` reads first in tests: `(guard id,
/// audience)`, the latest set last.
static AUDIENCE_OVERRIDES: std::sync::Mutex<
    Vec<(u64, crate::utils::build_profile::BuildAudience)>,
> = std::sync::Mutex::new(Vec::new());

/// The audience the latest live [`AudienceOverrideGuard`] holds, if any.
pub(crate) fn audience_override() -> Option<crate::utils::build_profile::BuildAudience> {
    AUDIENCE_OVERRIDES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .last()
        .map(|(_, audience)| *audience)
}

/// The audit list [`note_unguarded_audience_read`] appends to while it exists:
/// create the file to turn the audit on, delete it to turn it off. A fixed
/// absolute path, so tests that change directory still reach it, and a file
/// rather than an environment variable, so the hook never reads the
/// `process_env` carrier (whose global reads assert outside an open update).
pub(crate) const AUDIENCE_AUDIT_FILE: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/target/audience-audit.txt");

/// Finds the tests that still cover only the compiled audience. While
/// [`AUDIENCE_AUDIT_FILE`] exists, the first time a test process reads the
/// build audience without a live [`AudienceOverrideGuard`], it appends the
/// test's name to that file. Such a test passes for either audience but drives
/// code that branches on it, directly or through a production predicate (the
/// Bash permission tables, the agent-swarms gate), so a single default build
/// exercises one branch only; a phase validation collects the list and
/// converts those tests (`docs/PHASE_VALIDATION_CHECKLIST.md` AU-1). Expected
/// entries: `build_profile`'s own tests, which read it unguarded on purpose, and
/// reads after a test's guard has dropped (runtime teardown). Each line is
/// `<test name>\t<file:line of the read>`: the production call site that
/// first asked for the audience in that process (`build_audience` and
/// `has_internal_capability` are `track_caller` in test builds).
pub(crate) fn note_unguarded_audience_read(caller: &'static std::panic::Location<'static>) {
    static NOTED: std::sync::Once = std::sync::Once::new();
    NOTED.call_once(|| {
        if !std::path::Path::new(AUDIENCE_AUDIT_FILE).is_file() {
            return;
        }
        // nextest runs one test per process as `<binary> --exact <name> ...`.
        let args: Vec<String> = std::env::args().collect();
        let name = args
            .iter()
            .position(|arg| arg == "--exact")
            .and_then(|index| args.get(index + 1))
            .or_else(|| args.iter().skip(1).find(|arg| !arg.starts_with('-')))
            .cloned()
            .unwrap_or_else(|| "<unknown test>".to_string());
        use std::io::Write;
        // One write per line, so concurrent test processes do not interleave.
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .append(true)
            .open(AUDIENCE_AUDIT_FILE)
        {
            let _ = file.write_all(format!("{name}\t{caller}\n").as_bytes());
        }
    });
}

/// Makes `build_audience` answer `audience` for the test holding it, so one
/// test build covers both CC distributions (`USER_TYPE === 'ant'` branches and
/// the external ones). Dropping it takes back its own override. Process-wide
/// like [`FeatureOverrideGuard`], with the same two rules: set it before the
/// first read of anything that memoizes the audience (a `LazyLock`/`OnceLock`
/// such as `constants::tools::ALL_AGENT_DISALLOWED_TOOLS` keeps the audience
/// of its first evaluation for the life of the process), and before mounting a
/// component that reads it, keeping it until the component is gone.
#[must_use = "the override lasts only while the guard is held"]
pub struct AudienceOverrideGuard {
    id: u64,
}

impl AudienceOverrideGuard {
    pub fn set(audience: crate::utils::build_profile::BuildAudience) -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        AUDIENCE_OVERRIDES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((id, audience));
        Self { id }
    }
}

impl Drop for AudienceOverrideGuard {
    fn drop(&mut self) {
        AUDIENCE_OVERRIDES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(id, _)| *id != self.id);
    }
}

/// Runs a test once per build audience. `name` is a plain function taking the
/// audience, whose first statement holds
/// `let _audience = AudienceOverrideGuard::set(audience);`; this defines the
/// module `name` with the tests `external` and `internal` calling it, so each
/// audience runs in its own nextest process and nothing the first one
/// memoizes leaks into the second. Under `cargo test` both would share one
/// process, its guard stack and its memoized values — one more reason only
/// nextest (`just test`) is a valid runner here. The test attribute comes
/// first and is copied onto both tests:
///
/// ```ignore
/// audience_tests!(#[test] fn name);
/// audience_tests!(#[tokio::test(flavor = "multi_thread")] async fn name);
///
/// fn name(audience: BuildAudience) {
///     let _audience = AudienceOverrideGuard::set(audience);
///     // expectations read build_audience() / has_internal_capability()
/// }
/// ```
macro_rules! audience_tests {
    ($(#[$attr:meta])+ fn $name:ident) => {
        mod $name {
            $(#[$attr])+
            fn external() {
                super::$name($crate::utils::build_profile::BuildAudience::External)
            }

            $(#[$attr])+
            fn internal() {
                super::$name($crate::utils::build_profile::BuildAudience::AnthropicInternal)
            }
        }
    };
    ($(#[$attr:meta])+ async fn $name:ident) => {
        mod $name {
            $(#[$attr])+
            async fn external() {
                super::$name($crate::utils::build_profile::BuildAudience::External).await
            }

            $(#[$attr])+
            async fn internal() {
                super::$name($crate::utils::build_profile::BuildAudience::AnthropicInternal).await
            }
        }
    };
}
pub(crate) use audience_tests;

/// The other half of `TEST_ENV_LOCK`'s bargain: the lock serialises the
/// mutations, this undoes them.
///
/// Writes go through the `process_env` carrier and never reach the real OS
/// environment; code that reads the OS environment itself (iocraft) needs
/// [`in_child_process`] instead. The
/// full previous entry (stable insertion ordinal + spelling + value) is captured
/// so restore reproduces the exact prior state — including a non-canonical
/// Windows spelling and first-to-last aggregate drops of distinct-key guards —
/// and `Drop` keeps a panic from leaking the mutation into later tests. Guards
/// nested on the same key must retain normal LIFO ownership.
///
/// The lock stays necessary: the carrier is process-global logical state, so
/// parallel tests mutating the same key still race without serialisation.
pub struct EnvVarGuard {
    previous: Option<crate::utils::process_env::EnvEntryRestore>,
}

impl EnvVarGuard {
    /// Captures a full entry without changing it. Compound fixtures use this
    /// when their existing setup performs several writes after construction.
    pub fn preserve(key: &'static str) -> Self {
        Self {
            previous: Some(crate::utils::process_env::save_entry_for_restore(key)),
        }
    }

    pub fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
        let guard = Self::preserve(key);
        crate::utils::process_env::set(key, value);
        guard
    }

    pub fn unset(key: &'static str) -> Self {
        let guard = Self::preserve(key);
        crate::utils::process_env::remove(key);
        guard
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            crate::utils::process_env::restore_entry(previous);
        }
    }
}

/// Sets `userMsgOptIn` (`bootstrap::state::set_user_msg_opt_in`) the way a
/// startup opt-in would, restoring the previous value on drop. It starts
/// `false` as CC's does; `CLAUDE_CODE_BRIEF` alone grants the entitlement but
/// opts in only through `maybeActivateBrief`, which a test does not run.
#[must_use = "the opt-in lasts only while the guard is held"]
pub struct UserMsgOptInGuard {
    previous: bool,
}

impl UserMsgOptInGuard {
    pub fn set(opted_in: bool) -> Self {
        let previous = crate::bootstrap::state::get_user_msg_opt_in();
        crate::bootstrap::state::set_user_msg_opt_in(opted_in);
        Self { previous }
    }
}

impl Drop for UserMsgOptInGuard {
    fn drop(&mut self) {
        crate::bootstrap::state::set_user_msg_opt_in(self.previous);
    }
}

/// Sets `kairosActive` (`bootstrap::state::set_kairos_active`), restoring the
/// previous value on drop. It entitles the brief layout and tool on its own,
/// apart from `CLAUDE_CODE_BRIEF` and GrowthBook `tengu_kairos_brief`.
#[must_use = "the value lasts only while the guard is held"]
pub struct KairosActiveGuard {
    previous: bool,
}

impl KairosActiveGuard {
    pub fn set(active: bool) -> Self {
        let previous = crate::bootstrap::state::get_kairos_active();
        crate::bootstrap::state::set_kairos_active(active);
        Self { previous }
    }
}

impl Drop for KairosActiveGuard {
    fn drop(&mut self) {
        crate::bootstrap::state::set_kairos_active(self.previous);
    }
}

/// For [`in_child_process`]: an SSH session outside tmux, where iocraft's
/// clipboard sends OSC 52 only and never runs the system clipboard tool.
pub const CLIPBOARD_OFF_SYSTEM: &[(&str, Option<&str>)] =
    &[("SSH_CONNECTION", Some("fixture")), ("TMUX", None)];

/// A `tmux` on `PATH` whose clipboard copy finishes only when the test
/// releases it, for a test that must see something happen while a copy is
/// still running (run it in a child with `TMUX` set). The script reads the
/// copied text into `input`, then starts a background shell that waits on
/// the `release` FIFO, creates `finished` and, if asked to, reports on the
/// `done` FIFO, and the `tmux` process itself exits. So the 2 s clipboard
/// timeout (iocraft `tmux_load_buffer`, CC `osc.ts` `timeout: 2000`), which
/// signals only a direct child still running (`exec_file_no_throw`), never
/// ends the wait, while the background shell holds the copy's stdout and
/// stderr, whose end the copy waits for, so the copy still completes only
/// after the release. The background shell records its pid while it runs;
/// dropping the fixture kills one a failed test left waiting and removes
/// the directory.
#[cfg(unix)]
pub struct HeldTmuxClipboard {
    dir: std::path::PathBuf,
    _path: EnvVarGuard,
    _dir: EnvVarGuard,
}

#[cfg(unix)]
impl HeldTmuxClipboard {
    pub fn install(label: &str, report_done: bool) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::utils::node_os::tmpdir()
            .join(format!("cometix-{label}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let fifos: &[&str] = if report_done {
            &["release", "done"]
        } else {
            &["release"]
        };
        for name in fifos {
            let path = std::ffi::CString::new(dir.join(name).to_str().unwrap()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        }
        let done = if report_done {
            " echo > \"$CLIPBOARD_FIXTURE_DIR/done\";"
        } else {
            ""
        };
        // `PATH` holds only this directory: everything but builtins is spelled
        // out.
        let script = format!(
            "#!/bin/sh\n/bin/cat > \"$CLIPBOARD_FIXTURE_DIR/input\"\n/bin/sh -c 'echo $$ > \"$CLIPBOARD_FIXTURE_DIR/pid\"; read _ < \"$CLIPBOARD_FIXTURE_DIR/release\"; : > \"$CLIPBOARD_FIXTURE_DIR/finished\";{done} /bin/rm -f \"$CLIPBOARD_FIXTURE_DIR/pid\"' &\n"
        );
        let tool = dir.join("tmux");
        std::fs::write(&tool, script).unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _path = EnvVarGuard::set("PATH", &dir);
        let _dir = EnvVarGuard::set("CLIPBOARD_FIXTURE_DIR", &dir);
        Self { dir, _path, _dir }
    }

    /// Lets the copy finish, waiting for the background shell to reach its
    /// wait if it has not yet.
    pub fn release(&self) {
        use std::io::Write as _;
        std::fs::OpenOptions::new()
            .write(true)
            .open(self.dir.join("release"))
            .and_then(|mut fifo| fifo.write_all(b"\n"))
            .unwrap();
    }

    /// Waits for the background shell to report the copy finished.
    pub fn wait_done(&self) {
        use std::io::Read as _;
        std::fs::File::open(self.dir.join("done"))
            .and_then(|mut fifo| fifo.read_to_end(&mut Vec::new()))
            .unwrap();
    }

    pub fn input(&self) -> String {
        std::fs::read_to_string(self.dir.join("input")).unwrap()
    }

    /// Whether a copy has reached the fixture, which then holds it until
    /// [`Self::release`].
    pub fn started(&self) -> bool {
        self.dir.join("input").exists()
    }

    pub fn finished(&self) -> bool {
        self.dir.join("finished").exists()
    }
}

#[cfg(unix)]
impl Drop for HeldTmuxClipboard {
    fn drop(&mut self) {
        if let Some(pid) = std::fs::read_to_string(self.dir.join("pid"))
            .ok()
            .and_then(|pid| pid.trim().parse::<libc::pid_t>().ok())
        {
            // SAFETY: the pid file exists only while that shell runs.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Runs the calling test again in a child process whose real environment has
/// `vars` set (`Some`) or removed (`None`), for code that reads the OS
/// environment rather than the carrier: iocraft's terminal and clipboard
/// detection reads it directly, and the carrier never writes it after startup.
/// Call it first, as
/// `if !in_child_process(module_path!(), "test_name", &[...]) { return; }`:
/// it returns `true` in the child, which then runs the body, and in the parent
/// asserts that the child ran exactly that test and passed.
pub fn in_child_process(module: &str, test: &str, vars: &[(&str, Option<&str>)]) -> bool {
    const CHILD: &str = "COMETIX_TEST_CHILD";
    // libtest names a test by its path without the crate.
    let module = module.split_once("::").map_or("", |(_, rest)| rest);
    let name = format!("{module}::{test}");
    if crate::utils::process_env::var(CHILD).as_deref() == Some(name.as_str()) {
        return true;
    }
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    // The child's stderr goes straight to this test's, so what a hung child
    // printed is there when the harness times the pair out; only stdout is
    // read for the verdict.
    child
        .args(["--exact", &name, "--nocapture"])
        .env(CHILD, &name)
        .stderr(std::process::Stdio::inherit());
    for &(key, value) in vars {
        match value {
            Some(value) => child.env(key, value),
            None => child.env_remove(key),
        };
    }
    let output = child.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{name}: {stdout} (its stderr is above)"
    );
    false
}

/// The same poison-free contract for the other process-global test locks.
///
/// Each of those is an advisory `Mutex<()>` over module state that its tests
/// reset explicitly on entry, so a panic behind one leaves no half-written data
/// for `PoisonError` to protect. All it protects is the next test's ability to
/// report its own result: one timing-sensitive failure used to turn into a
/// `PoisonError` for every later test sharing the lock.
pub struct TestStateLock(std::sync::Mutex<()>);

impl TestStateLock {
    pub const fn new() -> Self {
        Self(std::sync::Mutex::new(()))
    }

    pub fn lock(&self) -> std::sync::LockResult<std::sync::MutexGuard<'_, ()>> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }
}

/// Pins `projectSettings` to the isolated test workdir for the duration of a test.
///
/// `just test` pins `CLAUDE_CONFIG_DIR`, which covers `userSettings` and
/// `~/.claude.json`. But settings merge from five sources and `projectSettings`
/// is `${cwd}/.claude/settings.json` (`utils/settings/mod.rs:1-8`), rooted at
/// `bootstrap::state::get_original_cwd()` — process state, not an env var, so no
/// recipe can pin it. Without this, a test that reads settings reads THIS
/// repository's `.claude/settings.json`, which configures hooks; anything that
/// then runs those hooks tries to spawn a process.
///
/// It pins the hook-free workdir the harness prepared: the justfile's per-run
/// copy of `tests/fixtures/isolated-project` outside the home directory
/// (`COMETIX_TEST_PROJECT_DIR`), the project its `.claude.json` trusts. The
/// tracked fixture itself is only the fallback outside the recipes: it lives
/// in this repository, so memory discovery walking its ancestors reads the
/// repository's and the home directory's `CLAUDE.md` files.
pub struct IsolatedProjectSettings {
    _project: PinnedProjectDir,
}

impl IsolatedProjectSettings {
    pub fn pin() -> Self {
        let project = crate::utils::process_env::var("COMETIX_TEST_PROJECT_DIR")
            .truthy()
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures/isolated-project")
            });
        Self {
            _project: PinnedProjectDir::at(project),
        }
    }
}

/// The inverse pin: the harness defaults `ORIGINAL_CWD` to the isolated
/// workdir (justfile `COMETIX_TEST_PROJECT_DIR`), so a test that needs its
/// own project directory says so explicitly instead of inheriting the process
/// cwd by accident. A test whose fixtures are project-relative files takes a
/// [`TempProjectDir`]; pinning this repository would read its
/// `.claude/settings.json` and `CLAUDE.md` files and run git against it.
///
/// It moves `bootstrap::state`'s original cwd, cwd and project root to one
/// value and restores all three on drop. CC's test reset
/// (`resetStateForTests`, `bootstrap/state.ts:919-931`) re-runs
/// `getInitialState`, which gives the three one value, so a pinned project
/// directory is all three at once. Each setter applies NFC only.
pub struct PinnedProjectDir {
    original_cwd: std::path::PathBuf,
    cwd: std::path::PathBuf,
    project_root: std::path::PathBuf,
}

impl PinnedProjectDir {
    pub fn at(dir: impl AsRef<std::path::Path>) -> Self {
        use crate::bootstrap::state;
        let previous = Self {
            original_cwd: state::get_original_cwd(),
            cwd: state::get_cwd_state(),
            project_root: state::get_project_root(),
        };
        let dir = dir.as_ref();
        state::set_original_cwd(dir);
        state::set_cwd_state(dir);
        state::set_project_root(dir);
        previous
    }
}

impl Drop for PinnedProjectDir {
    fn drop(&mut self) {
        use crate::bootstrap::state;
        state::set_original_cwd(&self.original_cwd);
        state::set_cwd_state(&self.cwd);
        state::set_project_root(&self.project_root);
    }
}

/// A throwaway project directory under the system temp directory — outside
/// this repository, and on macOS and Linux outside the home directory, so no
/// git repository or host `CLAUDE.md` sits above it — pinned as the project
/// dir for the guard's lifetime and removed on drop. Windows' default
/// `%TEMP%` is under the user profile (`docs/WINDOWS_TEST_CHECKLIST.md` W17).
///
/// The path is resolved the way Node's `realpathSync` resolves it: macOS
/// hands out `/var/...` temp paths that are symlinks into `/private/var`, and
/// `std::fs::canonicalize` would add the `\\?\` prefix on Windows that the
/// write safety check rejects as a suspicious path.
pub struct TempProjectDir {
    path: std::path::PathBuf,
    pin: Option<PinnedProjectDir>,
}

impl TempProjectDir {
    /// Creates the directory holding `files`, each a project-relative path
    /// and its contents, and pins it.
    pub fn with_files(files: &[(&str, &str)]) -> Self {
        // Node's `os.tmpdir()`: an empty `TMPDIR` falls back to `/tmp`, where
        // `std::env::temp_dir()` would hand back an empty, cwd-relative path.
        let path = crate::utils::node_os::tmpdir().join(format!(
            "cometix-temp-project-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&path).unwrap();
        let path = crate::utils::fs_operations::get_fs_implementation()
            .realpath_sync(&path)
            .unwrap();
        assert!(
            path.is_absolute()
                && !path.starts_with(std::path::Path::new(env!("CARGO_MANIFEST_DIR"))),
            "a temp project must lie outside this repository: {}",
            path.display()
        );
        for (relative, contents) in files {
            let file = path.join(relative);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, contents).unwrap();
        }
        let pin = PinnedProjectDir::at(&path);
        Self {
            path,
            pin: Some(pin),
        }
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for TempProjectDir {
    fn drop(&mut self) {
        // Unpin first, so the project dir never names a removed directory.
        drop(self.pin.take());
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Moves the process cwd to `dir` and back on drop — for code that resolves a
/// relative path against the process cwd, as Node's `path.resolve` resolves it
/// against `process.cwd()`. Declare it after the directory it enters, so it is
/// restored before that directory goes; hold [`TEST_ENV_LOCK`] while it lives.
pub struct ProcessCwd(std::path::PathBuf);

impl ProcessCwd {
    pub fn set(dir: impl AsRef<std::path::Path>) -> Self {
        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(dir).unwrap();
        Self(previous)
    }
}

impl Drop for ProcessCwd {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.0);
    }
}

/// The model env variables [`IsolatedModelOptions`] clears.
const MODEL_OPTIONS_ENV: &[&str] = &[
    "ANTHROPIC_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME",
    "ANTHROPIC_DEFAULT_SONNET_MODEL_DESCRIPTION",
    "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME",
    "ANTHROPIC_DEFAULT_OPUS_MODEL_DESCRIPTION",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL_DESCRIPTION",
    "ANTHROPIC_CUSTOM_MODEL_OPTION",
    "ANTHROPIC_CUSTOM_MODEL_OPTION_NAME",
    "ANTHROPIC_CUSTOM_MODEL_OPTION_DESCRIPTION",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLAUDE_CODE_DISABLE_1M_CONTEXT",
    "CLAUDE_CODE_DISABLE_FAST_MODE",
    "CLAUDE_CODE_ALWAYS_ENABLE_EFFORT",
    // Credentials outside the config directory (`utils/auth.ts`): any of
    // these makes the process a subscriber.
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
    "ANTHROPIC_UNIX_SOCKET",
];

/// Pins what `getModelOptions` reads (`utils/model/modelOptions.ts`): a fresh
/// `CLAUDE_CONFIG_DIR` holding only the given user settings, so no
/// credentials — the logged-out pay-as-you-go state; a managed-settings root
/// with nothing in it; a default global config; the model and credential env
/// variables cleared; and the bootstrap model overrides reset.
///
/// The recipes' config directory carries the harness's mock subscriber
/// identity (justfile `_prep`, `tests/fixtures/credentials.mock.json`), which
/// selects the subscriber model list; a test that needs the logged-out list
/// establishes it here, as the justfile asks. Hold [`TEST_ENV_LOCK`] while it
/// lives ([`Self::locked`] takes both, releasing the lock last).
pub struct IsolatedModelOptions {
    root: std::path::PathBuf,
    config_dir: Option<EnvVarGuard>,
    managed_dir: Option<EnvVarGuard>,
    cleared_env: Vec<EnvVarGuard>,
}

impl IsolatedModelOptions {
    /// An isolation with no user settings and [`TEST_ENV_LOCK`], for tests
    /// that only need the model list pinned. The tuple drops in order, so the
    /// isolation is undone before the lock is released.
    pub fn locked() -> (Self, TestEnvGuard<'static>) {
        let lock = TEST_ENV_LOCK.lock().unwrap();
        (Self::new(serde_json::json!({})), lock)
    }

    pub fn new(settings: serde_json::Value) -> Self {
        let root = crate::utils::node_os::tmpdir().join(format!(
            "cometix-model-options-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("settings.json"), settings.to_string()).unwrap();
        let config_dir = Some(EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root));
        let managed_dir = Some(EnvVarGuard::set(
            "CLAUDE_CODE_MANAGED_SETTINGS_PATH",
            root.join("managed"),
        ));
        let cleared_env = Self::clear_model_env();

        crate::utils::settings::settings_cache::reset_settings_cache();
        crate::utils::config::set_test_global_config(Some(Default::default()));
        crate::bootstrap::state::set_main_loop_model_override(None);
        crate::bootstrap::state::set_initial_main_loop_model(None);

        Self {
            root,
            config_dir,
            managed_dir,
            cleared_env,
        }
    }

    /// Only the env part, for a test that owns its config directory: the
    /// model and credential variables, unset until the guards drop.
    pub fn clear_model_env() -> Vec<EnvVarGuard> {
        MODEL_OPTIONS_ENV
            .iter()
            .map(|name| EnvVarGuard::unset(name))
            .collect()
    }

    /// Rewrites the user settings and drops the read-through cache, so the
    /// next settings read sees them.
    pub fn write_settings(&self, settings: &str) {
        std::fs::write(self.root.join("settings.json"), settings).unwrap();
        crate::utils::settings::settings_cache::reset_settings_cache();
    }

    /// The isolated user settings directory (`CLAUDE_CONFIG_DIR`).
    pub fn config_dir(&self) -> &std::path::Path {
        &self.root
    }
}

impl Drop for IsolatedModelOptions {
    fn drop(&mut self) {
        self.cleared_env.clear();
        drop(self.managed_dir.take());
        drop(self.config_dir.take());
        crate::utils::settings::settings_cache::reset_settings_cache();
        crate::utils::config::set_test_global_config(None);
        crate::bootstrap::state::set_main_loop_model_override(None);
        crate::bootstrap::state::set_initial_main_loop_model(None);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A local Anthropic API that answers every request with the same reply,
/// reached through `ANTHROPIC_BASE_URL` while the guard lives. The recipes
/// fence the network off (justfile `unhost`), so without it a request fails
/// on the fence, a connection error that the client retries. A side request a
/// test is not about is better not sent at all: the REPL tests turn the
/// session title off with `CLAUDE_CODE_DISABLE_TERMINAL_TITLE`.
///
/// Requests carry a `content-length` body; chunked bodies are not read. Hold
/// [`TEST_ENV_LOCK`] while it lives.
pub struct LocalApi {
    address: std::net::SocketAddr,
    requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    server: Option<std::thread::JoinHandle<()>>,
    _base_url: EnvVarGuard,
}

impl LocalApi {
    /// Every request fails with a 403 `permission_error` — for tests whose
    /// subject is what happens when an API request fails (CC
    /// `countTokensWithAPI` falling back to the estimate). A 403 is retried
    /// neither by the SDK nor by `withRetry`, except under
    /// `CLAUDE_CODE_REMOTE` (`withRetry.ts:712-717`), and unlike a 401 it
    /// starts no OAuth token refresh.
    pub fn failing() -> Self {
        Self::replying(
            "403 Forbidden",
            r#"{"type":"error","error":{"type":"permission_error","message":"test API: every request fails"}}"#,
        )
    }

    /// A Messages API reply whose one text block is `text`.
    pub fn answering_with_text(text: &str) -> Self {
        Self::replying(
            "200 OK",
            serde_json::json!({
                "id": "msg_local_api",
                "type": "message",
                "role": "assistant",
                "model": "claude-haiku-4-5",
                "content": [{ "type": "text", "text": text }],
                "stop_reason": "end_turn",
                "stop_sequence": null,
                "usage": { "input_tokens": 1, "output_tokens": 1 },
            })
            .to_string(),
        )
    }

    /// Every request answered with `status` (`"200 OK"`) and the JSON `body`.
    pub fn replying(status: &'static str, body: impl Into<String>) -> Self {
        use std::sync::atomic::{AtomicBool, Ordering};
        let body: std::sync::Arc<str> = body.into().into();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let server = {
            let requests = std::sync::Arc::clone(&requests);
            let stop = std::sync::Arc::clone(&stop);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    let requests = std::sync::Arc::clone(&requests);
                    let body = std::sync::Arc::clone(&body);
                    std::thread::spawn(move || Self::answer(stream, &requests, status, &body));
                }
            })
        };
        Self {
            address,
            requests,
            stop,
            server: Some(server),
            _base_url: EnvVarGuard::set("ANTHROPIC_BASE_URL", format!("http://{address}")),
        }
    }

    /// The request lines (`POST /v1/messages/count_tokens?beta=true HTTP/1.1`)
    /// answered so far.
    pub fn requests(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Reads one request whole (headers, then a `content-length` body) and
    /// answers it, closing the connection.
    fn answer(
        mut stream: std::net::TcpStream,
        requests: &std::sync::Mutex<Vec<String>>,
        status: &str,
        body: &str,
    ) {
        use std::io::{Read as _, Write as _};
        let mut request = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(read) => request.extend_from_slice(&chunk[..read]),
            }
            if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                break end + 4;
            }
        };
        let head = String::from_utf8_lossy(&request[..header_end]).into_owned();
        let request_line = head.lines().next().unwrap_or_default().to_string();
        let headers = head.to_ascii_lowercase();
        let length = headers
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        while request.len() < header_end + length {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => request.extend_from_slice(&chunk[..read]),
            }
        }
        requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(request_line);
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
    }
}

impl Drop for LocalApi {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        // Wakes the accept loop so it sees the stop.
        let _ = std::net::TcpStream::connect(self.address);
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

/// One request [`FakeOAuthServer`] answered.
#[derive(Clone, Debug)]
pub struct FakeOAuthRequest {
    pub method: String,
    /// Without the query.
    pub path: String,
    pub query: String,
    /// Names lowercased, in order.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl FakeOAuthRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// What a [`FakeOAuthServer::respond_with`] handler answers.
#[derive(Clone, Debug)]
pub struct FakeOAuthReply {
    pub status: u16,
    /// Besides `content-length` and `connection`; `content-type` is
    /// `application/json` unless given.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

type FakeOAuthHandler = std::sync::Arc<dyn Fn(&FakeOAuthRequest) -> FakeOAuthReply + Send + Sync>;

#[derive(Clone)]
enum FakeOAuthResponse {
    Fixed(u16, String),
    Handler(FakeOAuthHandler),
}

/// `notAfter` of `tests/fixtures/tls/server.pem` (2029-03-03T07:57:41Z), in
/// seconds since the epoch; see [`FakeOAuthServer::start_tls`].
pub const TLS_SERVER_CERTIFICATE_NOT_AFTER: u64 = 1_867_219_061;

/// A loopback stand-in for the Anthropic OAuth endpoints, for a test that
/// opens the L2 gate (PORTING.md, `OAuth credential side-effect closure`):
/// every endpoint of the OAuth configuration (`constants/oauth.rs`'s test
/// override, CC's local layout with one base) answers here with a canned
/// success — the token exchange and refresh, the profile, the roles, the API
/// key, the first token date — which [`Self::respond`] replaces per route.
///
/// Starting it gives the test a config home of its own (the run's shared one
/// holds the harness identity, which an opened outlet would change for every
/// other test) and an empty managed settings root (the host's
/// `forceLoginOrgUUID` or `forceLoginMethod` would change what the opened
/// flows do), opens the gate for the process, and leaves the proxy fence as
/// the recipe set it: the clients reach loopback through `NO_PROXY`.
/// Dropping it closes the gate again, during an unwind too, and puts back the
/// endpoint override it found. The exchange and the refresh share
/// `POST /v1/oauth/token`; a chunked request body is not read. Hold
/// [`TEST_ENV_LOCK`] while it lives.
pub struct FakeOAuthServer {
    address: std::net::SocketAddr,
    requests: std::sync::Arc<std::sync::Mutex<Vec<FakeOAuthRequest>>>,
    responses:
        std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, FakeOAuthResponse>>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    server: Option<std::thread::JoinHandle<()>>,
    config_home: std::path::PathBuf,
    previous_config: Option<crate::constants::oauth::OauthConfig>,
    tls: bool,
    _config_home_guard: EnvVarGuard,
    _managed_settings_guard: EnvVarGuard,
    _ca_guard: Option<EnvVarGuard>,
}

impl FakeOAuthServer {
    pub const ACCESS_TOKEN: &'static str = "fake-oauth-access";
    pub const REFRESH_TOKEN: &'static str = "fake-oauth-refresh";
    pub const API_KEY: &'static str = "sk-ant-fake-oauth-key";

    pub fn start() -> Self {
        Self::start_with(None)
    }

    /// [`Self::start`] over TLS, for the flows that refuse a non-HTTPS
    /// endpoint (XAA's token endpoints): the stand-in serves
    /// `tests/fixtures/tls/server.pem` (`127.0.0.1` and `localhost`, signed
    /// by `server-ca.pem`), and the clients trust that CA through
    /// `NODE_EXTRA_CA_CERTS`, as CC's would. The process's CA and mTLS
    /// caches are cleared when it starts and when it is dropped, so clients
    /// built before it do not stop the next ones trusting the CA, and none
    /// built after it still trusts it.
    ///
    /// The pair was made with `openssl req -x509 -newkey ec -pkeyopt
    /// ec_paramgen_curve:prime256v1` (CA: `basicConstraints=critical,CA:TRUE`,
    /// `keyUsage=critical,keyCertSign,cRLSign`) and `openssl x509 -req -days
    /// 825` with `subjectAltName=IP:127.0.0.1,DNS:localhost`,
    /// `basicConstraints=critical,CA:FALSE`,
    /// `keyUsage=critical,digitalSignature`, `extendedKeyUsage=serverAuth`;
    /// the CA key is not in the repository, so a new pair replaces both
    /// files. 825 days is the longest validity macOS accepts for a TLS server
    /// certificate (`errSecCertificateValidityPeriodTooLong`, -67901, through
    /// the platform verifier), so the certificate expires on
    /// [`TLS_SERVER_CERTIFICATE_NOT_AFTER`], and a test says so beforehand.
    pub fn start_tls() -> Self {
        use rustls::pki_types::pem::PemObject as _;
        crate::utils::tls_provider::install_crypto_provider();
        let fixture = |name: &str| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/tls")
                .join(name)
        };
        let certs = rustls::pki_types::CertificateDer::pem_file_iter(fixture("server.pem"))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let key = rustls::pki_types::PrivateKeyDer::from_pem_file(fixture("server.key")).unwrap();
        let config = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .unwrap();
        let ca_guard = EnvVarGuard::set("NODE_EXTRA_CA_CERTS", fixture("server-ca.pem"));
        crate::utils::ca_certs::clear_ca_certs_cache();
        crate::utils::mtls::clear_mtls_cache();
        let mut server = Self::start_with(Some(std::sync::Arc::new(config)));
        server._ca_guard = Some(ca_guard);
        server
    }

    fn start_with(tls: Option<std::sync::Arc<rustls::ServerConfig>>) -> Self {
        use std::sync::atomic::{AtomicBool, Ordering};
        let config_home = crate::utils::node_os::tmpdir()
            .join(format!("cometix-fake-oauth-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&config_home).unwrap();
        let config_home_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home);
        // The gate's guard first: refused, nothing else is set yet.
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(true);
        let managed_settings_guard = EnvVarGuard::set(
            "CLAUDE_CODE_MANAGED_SETTINGS_PATH",
            config_home.join("managed"),
        );
        crate::utils::settings::settings_cache::reset_settings_cache();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let responses = std::sync::Arc::new(std::sync::Mutex::new(Self::default_responses()));
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let scheme = if tls.is_some() { "https" } else { "http" };
        let server = {
            let requests = std::sync::Arc::clone(&requests);
            let responses = std::sync::Arc::clone(&responses);
            let stop = std::sync::Arc::clone(&stop);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    let requests = std::sync::Arc::clone(&requests);
                    let responses = std::sync::Arc::clone(&responses);
                    let tls = tls.clone();
                    std::thread::spawn(move || match tls {
                        None => Self::answer(stream, &requests, &responses),
                        Some(config) => {
                            let Ok(connection) = rustls::ServerConnection::new(config) else {
                                return;
                            };
                            let mut stream = rustls::StreamOwned::new(connection, stream);
                            Self::answer(&mut stream, &requests, &responses);
                            stream.conn.send_close_notify();
                            let _ = std::io::Write::flush(&mut stream);
                        }
                    });
                }
            })
        };
        let previous_config = crate::constants::oauth::set_oauth_config_for_test(Some(
            crate::constants::oauth::local_oauth_config_for_test(&format!("{scheme}://{address}")),
        ));
        Self {
            address,
            requests,
            responses,
            stop,
            server: Some(server),
            config_home,
            previous_config,
            tls: scheme == "https",
            _config_home_guard: config_home_guard,
            _managed_settings_guard: managed_settings_guard,
            _ca_guard: None,
        }
    }

    fn default_responses() -> std::collections::HashMap<String, FakeOAuthResponse> {
        let profile = serde_json::json!({
            "account": {
                "uuid": "fake-account",
                "email": "fake@example.com",
                "display_name": "Fake User",
                "created_at": "2025-01-01T00:00:00Z",
                "has_claude_max": true,
                "has_claude_pro": false,
            },
            "organization": {
                "uuid": "fake-org",
                "organization_type": "claude_max",
                "rate_limit_tier": "default_claude_max_20x",
                "has_extra_usage_enabled": false,
                "billing_type": "stripe_subscription",
                "subscription_created_at": "2025-01-01T00:00:00Z",
            },
        });
        [
            (
                "POST /v1/oauth/token",
                serde_json::json!({
                    "access_token": Self::ACCESS_TOKEN,
                    "refresh_token": Self::REFRESH_TOKEN,
                    "expires_in": 3600,
                    "scope": "user:inference user:profile",
                    "account": {"uuid": "fake-account", "email_address": "fake@example.com"},
                    "organization": {"uuid": "fake-org"},
                }),
            ),
            ("GET /api/oauth/profile", profile.clone()),
            ("GET /api/claude_cli_profile", profile),
            (
                "GET /api/oauth/claude_cli/roles",
                serde_json::json!({
                    "organization_role": "admin",
                    "workspace_role": null,
                    "organization_name": "Fake Org",
                }),
            ),
            (
                "POST /api/oauth/claude_cli/create_api_key",
                serde_json::json!({ "raw_key": Self::API_KEY }),
            ),
            (
                "GET /api/organization/claude_code_first_token_date",
                serde_json::json!({ "first_token_date": "2025-01-02T00:00:00Z" }),
            ),
        ]
        .into_iter()
        .map(|(route, body)| {
            (
                route.to_string(),
                FakeOAuthResponse::Fixed(200, body.to_string()),
            )
        })
        .collect()
    }

    /// Answers `route` (`"POST /v1/oauth/token"`) with `status` and `body`
    /// from now on.
    pub fn respond(&self, route: &str, status: u16, body: impl Into<String>) {
        self.responses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                route.to_string(),
                FakeOAuthResponse::Fixed(status, body.into()),
            );
    }

    /// Answers `route` with what `handler` makes of each request from now
    /// on — for a protocol whose answer depends on the request (an MCP
    /// server behind its own authorization).
    pub fn respond_with(
        &self,
        route: &str,
        handler: impl Fn(&FakeOAuthRequest) -> FakeOAuthReply + Send + Sync + 'static,
    ) {
        self.responses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                route.to_string(),
                FakeOAuthResponse::Handler(std::sync::Arc::new(handler)),
            );
    }

    /// The requests answered so far, in order.
    pub fn requests(&self) -> Vec<FakeOAuthRequest> {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The config home it set as `CLAUDE_CONFIG_DIR` (a later guard in the
    /// test may point elsewhere).
    pub fn config_home(&self) -> &std::path::Path {
        &self.config_home
    }

    /// `http://127.0.0.1:<port>` (`https://` from [`Self::start_tls`]), for a
    /// test that points another protocol's endpoints (an MCP server's
    /// authorization server) here.
    pub fn base_url(&self) -> String {
        format!(
            "{}://{}",
            if self.tls { "https" } else { "http" },
            self.address
        )
    }

    /// Reads one request whole (headers, then a `content-length` body) and
    /// answers it, closing the connection; a route without a response is a
    /// 404.
    fn answer(
        mut stream: impl std::io::Read + std::io::Write,
        requests: &std::sync::Mutex<Vec<FakeOAuthRequest>>,
        responses: &std::sync::Mutex<std::collections::HashMap<String, FakeOAuthResponse>>,
    ) {
        let mut request = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(read) => request.extend_from_slice(&chunk[..read]),
            }
            if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                break end + 4;
            }
        };
        let head = String::from_utf8_lossy(&request[..header_end]).into_owned();
        let mut lines = head.lines();
        let mut request_line = lines.next().unwrap_or_default().split(' ');
        let method = request_line.next().unwrap_or_default().to_string();
        let target = request_line.next().unwrap_or_default();
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let headers = lines
            .filter_map(|line| {
                let (key, value) = line.split_once(':')?;
                Some((key.trim().to_ascii_lowercase(), value.trim().to_string()))
            })
            .collect::<Vec<_>>();
        let length = headers
            .iter()
            .find(|(key, _)| key == "content-length")
            .and_then(|(_, value)| value.parse::<usize>().ok())
            .unwrap_or(0);
        while request.len() < header_end + length {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => request.extend_from_slice(&chunk[..read]),
            }
        }
        let body_end = request.len().min(header_end + length);
        let route = format!("{method} {path}");
        let request = FakeOAuthRequest {
            method: method.clone(),
            path: path.to_string(),
            query: query.to_string(),
            headers,
            body: String::from_utf8_lossy(&request[header_end..body_end]).into_owned(),
        };
        requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(request.clone());
        let response = responses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&route)
            .cloned();
        // The handler runs outside the lock, which it may want for `respond`.
        let reply = match response {
            Some(FakeOAuthResponse::Fixed(status, body)) => FakeOAuthReply {
                status,
                headers: Vec::new(),
                body,
            },
            Some(FakeOAuthResponse::Handler(handler)) => handler(&request),
            None => FakeOAuthReply {
                status: 404,
                headers: Vec::new(),
                body: r#"{"error":"not_found"}"#.to_string(),
            },
        };
        let mut head = format!(
            "HTTP/1.1 {} {}\r\n",
            reply.status,
            if reply.status < 400 { "OK" } else { "Error" }
        );
        if !reply
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        {
            head.push_str("content-type: application/json\r\n");
        }
        for (name, value) in &reply.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        let _ = write!(
            stream,
            "{head}content-length: {}\r\nconnection: close\r\n\r\n{}",
            reply.body.len(),
            reply.body
        );
    }
}

impl Drop for FakeOAuthServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        // Wakes the accept loop so it sees the stop.
        let _ = std::net::TcpStream::connect(self.address);
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
        crate::constants::oauth::set_oauth_config_for_test(self.previous_config.take());
        // Closed again before the config home goes back to the run's shared
        // one, an unwind included: a flow still running on another thread
        // meets a closed outlet there.
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        // The managed root goes back with the guard after this; the settings
        // read under this one go now.
        crate::utils::settings::settings_cache::reset_settings_cache();
        // The CA variable goes back with its guard after this; the trust built
        // on it goes now.
        if self.tls {
            crate::utils::ca_certs::clear_ca_certs_cache();
            crate::utils::mtls::clear_mtls_cache();
        }
        let _ = std::fs::remove_dir_all(&self.config_home);
    }
}

/// The threads waiting to enter a lock that a product module holds for a
/// whole synchronous turn (`LogTurn`, `MemoizeTurn`, the env snapshot read),
/// for a test that holds it and must know another thread is blocked on it.
/// Under `cfg(test)` the gate first tries the lock and, finding it taken,
/// records the thread before it blocks.
///
/// It is a barrier for a negative assertion ("the other thread has not got
/// through yet"): ignoring its condition cannot fail a correct product, so
/// its power shows in product-defect mutations, where the waited-for thread
/// never blocks and the test hangs instead of passing by chance.
pub struct TurnWaiters {
    waiting: std::sync::Mutex<Vec<std::thread::ThreadId>>,
    arrived: std::sync::Condvar,
}

impl TurnWaiters {
    pub const fn new() -> Self {
        Self {
            waiting: std::sync::Mutex::new(Vec::new()),
            arrived: std::sync::Condvar::new(),
        }
    }

    /// Records the current thread as waiting until the guard drops.
    pub fn arrive(&self) -> TurnArrival<'_> {
        let thread = std::thread::current().id();
        self.waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(thread);
        self.arrived.notify_all();
        TurnArrival {
            waiters: self,
            thread,
        }
    }

    /// Returns once `thread` is blocked on the lock; one that never gets there
    /// leaves the test to the harness timeout.
    pub fn wait_for(&self, thread: std::thread::ThreadId) {
        let mut waiting = self
            .waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !waiting.contains(&thread) {
            waiting = self
                .arrived
                .wait(waiting)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

impl Default for TurnWaiters {
    fn default() -> Self {
        Self::new()
    }
}

pub struct TurnArrival<'a> {
    waiters: &'a TurnWaiters,
    thread: std::thread::ThreadId,
}

impl Drop for TurnArrival<'_> {
    fn drop(&mut self) {
        let mut waiting = self
            .waiters
            .waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(index) = waiting.iter().position(|thread| *thread == self.thread) {
            waiting.remove(index);
        }
    }
}

/// A one-way signal from product code (a `cfg(test)` seam) to a test thread:
/// set once, waited on by any number of threads.
pub struct Latch {
    set: std::sync::Mutex<bool>,
    changed: std::sync::Condvar,
}

impl Latch {
    pub const fn new() -> Self {
        Self {
            set: std::sync::Mutex::new(false),
            changed: std::sync::Condvar::new(),
        }
    }

    pub fn set(&self) {
        *self
            .set
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.changed.notify_all();
    }

    /// Returns once the latch is set; one never set leaves the test to the
    /// harness timeout.
    pub fn wait(&self) {
        let mut set = self
            .set
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !*set {
            set = self
                .changed
                .wait(set)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

impl Default for Latch {
    fn default() -> Self {
        Self::new()
    }
}

mod tests {
    use super::*;

    #[test]
    fn auth_token_and_api_key_guards_restore_distinct_sentinels() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _restore_token = EnvVarGuard::preserve("ANTHROPIC_AUTH_TOKEN");
        let _restore_api_key = EnvVarGuard::preserve("ANTHROPIC_API_KEY");
        crate::utils::process_env::set("ANTHROPIC_AUTH_TOKEN", "token-sentinel");
        crate::utils::process_env::set("ANTHROPIC_API_KEY", "api-key-sentinel");

        {
            let _token = EnvVarGuard::set("ANTHROPIC_AUTH_TOKEN", "token-under-test");
            let _api_key = EnvVarGuard::set("ANTHROPIC_API_KEY", "api-key-under-test");
        }

        assert_eq!(
            crate::utils::process_env::var("ANTHROPIC_AUTH_TOKEN").as_deref(),
            Some("token-sentinel")
        );
        assert_eq!(
            crate::utils::process_env::var("ANTHROPIC_API_KEY").as_deref(),
            Some("api-key-sentinel")
        );
    }

    /// The TLS stand-in's certificate is good for 825 days only (macOS's
    /// limit, [`FakeOAuthServer::start_tls`]): this fails 60 days before it
    /// expires, with what to do, instead of every HTTPS test failing on the
    /// day with a handshake error. The date is read from the certificate
    /// too, so a new one without a new constant fails here.
    #[test]
    fn the_tls_stand_ins_certificate_is_not_about_to_expire() {
        use rustls::pki_types::pem::PemObject as _;
        let der = rustls::pki_types::CertificateDer::from_pem_file(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tls/server.pem"),
        )
        .unwrap();
        // The validity's two UTCTimes (tag 0x17, 13 bytes `YYMMDDHHMMSSZ`)
        // are the certificate's first two.
        let times = der
            .windows(15)
            .filter(|window| {
                window[0] == 0x17
                    && window[1] == 13
                    && window[14] == b'Z'
                    && window[2..14].iter().all(u8::is_ascii_digit)
            })
            .map(|window| &window[2..14])
            .collect::<Vec<_>>();
        let not_after = times[1];
        let pair =
            |at: usize| i64::from(not_after[at] - b'0') * 10 + i64::from(not_after[at + 1] - b'0');
        let (year, month, day) = (2000 + pair(0), pair(2), pair(4));
        // Days since the epoch of a civil date (proleptic Gregorian).
        let shifted_year = if month <= 2 { year - 1 } else { year };
        let era = shifted_year.div_euclid(400);
        let year_of_era = shifted_year - era * 400;
        let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        let days = era * 146_097 + day_of_era - 719_468;
        assert_eq!(
            u64::try_from(days * 86_400 + pair(6) * 3_600 + pair(8) * 60 + pair(10)).unwrap(),
            TLS_SERVER_CERTIFICATE_NOT_AFTER,
            "update TLS_SERVER_CERTIFICATE_NOT_AFTER to server.pem's notAfter"
        );

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(
            now + 60 * 24 * 60 * 60 < TLS_SERVER_CERTIFICATE_NOT_AFTER,
            "tests/fixtures/tls/server.pem expires within 60 days: make a new CA and \
             server pair as FakeOAuthServer::start_tls describes, replace \
             server-ca.pem, server.pem and server.key, and update \
             TLS_SERVER_CERTIFICATE_NOT_AFTER"
        );
    }

    /// The harness invariant project-reading tests depend on, asserted once by
    /// name: the project the recipes pin is outside the home directory and
    /// this repository, and none of its ancestors holds what CC reads from
    /// the project's ancestors, so a project inside either reads the host's
    /// files as its own. Memory discovery reads `CLAUDE.md`, `.claude/` and
    /// `CLAUDE.local.md` (`claudemd.ts:851-926`) and MCP discovery `.mcp.json`
    /// (`services/mcp/config.ts:914-920`), both stopping before the root;
    /// `getProjectDirsUpToHome` reads `.claude/<subdir>` up to the home
    /// directory and visits the root too (`markdownConfigLoader.ts:234-282`).
    /// A `.git` above would move the config key and the walks' stop point.
    /// Run through `just`; it fails outside the recipes by design.
    #[test]
    fn the_harness_project_has_no_host_project_files_above_it() {
        let project = crate::utils::process_env::var("COMETIX_TEST_PROJECT_DIR")
            .truthy()
            .map(std::path::PathBuf::from)
            .expect("COMETIX_TEST_PROJECT_DIR is unset: run the tests through `just`");
        assert!(
            project.is_dir(),
            "the run's project copy is gone: {project:?}"
        );
        let home = crate::utils::node_os::homedir();
        let repository = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        // A home that is the root contains everything and walks nothing.
        assert!(
            home.parent().is_none() || !project.starts_with(&home),
            "project={project:?} home={home:?}"
        );
        assert!(
            !project.starts_with(repository),
            "project={project:?} repository={repository:?}"
        );
        for ancestor in project.ancestors().skip(1) {
            let names: &[&str] = if ancestor.parent().is_none() {
                &[".claude", ".git"]
            } else {
                &[
                    "CLAUDE.md",
                    "CLAUDE.local.md",
                    ".mcp.json",
                    ".claude",
                    ".git",
                ]
            };
            for name in names {
                let path = ancestor.join(name);
                assert!(
                    !path.exists(),
                    "host project file above the project: {path:?}"
                );
            }
        }
    }

    /// CC tests isolate writes to the ordered environment object used by
    /// `cli/structuredIO.ts:348-360`; restoration must recover that before-state
    /// across nesting and unwinding.
    #[test]
    fn env_var_guard_restores_absence_nested_lifo_and_panic_cleanup() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let key = "COMETIX_ENV_VAR_GUARD_LIFECYCLE";
        let _restore = EnvVarGuard::preserve(key);
        crate::utils::process_env::remove(key);

        {
            let _first = EnvVarGuard::set(key, "first");
            let panic = std::panic::catch_unwind(|| {
                let _panic = EnvVarGuard::set(key, "panic");
                panic!("guard cleanup");
            });
            assert!(panic.is_err());
            assert_eq!(
                crate::utils::process_env::snapshot().var(key),
                Some("first")
            );

            {
                let _second = EnvVarGuard::set(key, "second");
                assert_eq!(
                    crate::utils::process_env::snapshot().var(key),
                    Some("second")
                );
            }
            assert_eq!(
                crate::utils::process_env::snapshot().var(key),
                Some("first")
            );
        }
        assert_eq!(crate::utils::process_env::snapshot().var_os(key), None);
    }

    /// CC `cli/structuredIO.ts:348-360` mutates one ordered `process.env`;
    /// delete/re-add cleanup must restore its pre-test own-key order.
    #[test]
    fn env_var_guard_order_and_nested_unwind_match_official_process_env() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let keys = [
            "COMETIX_ENV_GUARD_ORDER_A",
            "COMETIX_ENV_GUARD_ORDER_B",
            "COMETIX_ENV_GUARD_ORDER_C",
        ];
        let _cleanup_a = EnvVarGuard::unset(keys[0]);
        let _cleanup_b = EnvVarGuard::unset(keys[1]);
        let _cleanup_c = EnvVarGuard::unset(keys[2]);
        for (key, value) in keys.iter().zip(["a", "before", "c"]) {
            crate::utils::process_env::set(key, value);
        }
        let selected_keys = || {
            crate::utils::process_env::snapshot()
                .iter()
                .map(|(key, _)| key.to_string_lossy().into_owned())
                .filter(|key| keys.contains(&key.as_str()))
                .collect::<Vec<_>>()
        };
        assert_eq!(selected_keys(), keys);

        {
            let _outer = EnvVarGuard::set(keys[1], "outer");
            let panic = std::panic::catch_unwind(|| {
                let _inner = EnvVarGuard::unset(keys[1]);
                crate::utils::process_env::set(keys[1], "tail");
                assert_eq!(selected_keys(), [keys[0], keys[2], keys[1]]);
                panic!("exercise ordered unwind cleanup");
            });
            assert!(panic.is_err());
            assert_eq!(selected_keys(), keys);
            assert_eq!(
                crate::utils::process_env::var(keys[1]).as_deref(),
                Some("outer")
            );
        }

        assert_eq!(selected_keys(), keys);
        assert_eq!(
            crate::utils::process_env::var(keys[1]).as_deref(),
            Some("before")
        );

        // Rust arrays drop elements first-to-last. The second guard therefore
        // cannot restore from an absolute index captured after A was removed.
        let aggregate = [EnvVarGuard::unset(keys[0]), EnvVarGuard::unset(keys[2])];
        assert_eq!(selected_keys(), [keys[1]]);
        drop(aggregate);
        assert_eq!(selected_keys(), keys);
    }

    /// Node v24 on Windows uses case-insensitive key identity while preserving
    /// active spelling and ordinary-key position; see process-env-carrier.md §1.2.
    #[cfg(windows)]
    #[test]
    fn env_var_guard_restore_matches_official_windows_process_env() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let key = "COMETIX_ENV_VAR_GUARD_WINDOWS";
        let neighbor = "COMETIX_ENV_VAR_GUARD_WINDOWS_NEIGHBOR";
        let _restore_key = EnvVarGuard::preserve(key);
        crate::utils::process_env::remove(key);
        let _restore_neighbor = EnvVarGuard::preserve(neighbor);
        crate::utils::process_env::remove(neighbor);
        crate::utils::process_env::set("Cometix_Env_Var_Guard_Windows", "before");
        crate::utils::process_env::set(neighbor, "neighbor");

        {
            let _changed = EnvVarGuard::unset(key);
            crate::utils::process_env::set(key, "during");
            let keys = crate::utils::process_env::snapshot()
                .iter()
                .map(|(key, _)| key.to_string_lossy().into_owned())
                .filter(|candidate| candidate.eq_ignore_ascii_case(key) || candidate == neighbor)
                .collect::<Vec<_>>();
            assert_eq!(keys, [neighbor, key]);
        }

        let snapshot = crate::utils::process_env::snapshot();
        let (spelling, value) = snapshot.entry(key).unwrap();
        assert_eq!(
            spelling,
            std::ffi::OsStr::new("Cometix_Env_Var_Guard_Windows")
        );
        assert_eq!(value, std::ffi::OsStr::new("before"));
        let keys = snapshot
            .iter()
            .map(|(key, _)| key.to_string_lossy().into_owned())
            .filter(|candidate| candidate.eq_ignore_ascii_case(key) || candidate == neighbor)
            .collect::<Vec<_>>();
        assert_eq!(keys, ["Cometix_Env_Var_Guard_Windows", neighbor]);
    }
}
