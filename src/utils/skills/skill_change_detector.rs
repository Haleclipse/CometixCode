//! Maps to: CC `utils/skills/skillChangeDetector.ts`.
//!
//! A chokidar watch (`utils/chokidar.rs`) on the user and project skill and
//! command directories and the `--add-dir` skill directories. Changes are
//! debounced into one reload, which ConfigChange hooks can block; a reload
//! clears the skill and command caches and tells the subscribers
//! (`useSkillsChange`). Dynamically loaded skills tell them too. The watch's
//! events arrive on its own thread; the reload and its hooks run on the
//! process runtime.
//!
//! CC polls under Bun (`USE_POLLING`), to dodge a deadlock in Bun's
//! `fs.watch`; on Node, where the npm package runs, it does not, and neither
//! does this port. As in CC, a symlinked skill entry is never seen: chokidar
//! hands `ignored` its `lstat`, which is neither a file nor a directory.

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use indexmap::IndexSet;

use crate::utils::chokidar::{AwaitWriteFinish, WatchEvent, WatchOptions};

/// Maps to: CC `FILE_STABILITY_THRESHOLD_MS` (`:27`).
const FILE_STABILITY_THRESHOLD_MS: u64 = 1000;
/// Maps to: CC `FILE_STABILITY_POLL_INTERVAL_MS` (`:32`).
const FILE_STABILITY_POLL_INTERVAL_MS: u64 = 500;
/// Maps to: CC `RELOAD_DEBOUNCE_MS` (`:42`): many changes at once (a git
/// operation, another session) make one reload.
const RELOAD_DEBOUNCE_MS: u64 = 300;
/// Maps to: CC `POLLING_INTERVAL_MS` (`:49`).
const POLLING_INTERVAL_MS: u64 = 2000;
/// Maps to: CC `USE_POLLING = typeof Bun !== 'undefined'` (`:62`), false on
/// Node.
const USE_POLLING: bool = false;

#[derive(Default)]
struct DetectorState {
    watcher: Option<crate::utils::chokidar::FsWatcher>,
    /// CC `reloadTimer`, with the id its work checks when it is due.
    reload_timer: Option<(u64, tokio::task::JoinHandle<()>)>,
    next_timer_id: u64,
    /// CC `pendingChangedPaths`, in insertion order.
    pending_changed_paths: IndexSet<String>,
    initialized: bool,
    disposed: bool,
    dynamic_skills_callback_registered: bool,
    /// CC `unregisterCleanup`.
    unregister_cleanup: Option<crate::utils::cleanup_registry::CleanupRegistration>,
}

static STATE: LazyLock<Mutex<DetectorState>> =
    LazyLock::new(|| Mutex::new(DetectorState::default()));

/// Maps to: CC `skillsChanged` (`:71`).
static SKILLS_CHANGED: LazyLock<crate::utils::signal::Signal<()>> =
    LazyLock::new(crate::utils::signal::create_signal);

fn state() -> MutexGuard<'static, DetectorState> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Maps to: CC `initialize()` (`:85-141`).
///
/// A `dispose` while the paths are read or the watch starts leaves nothing
/// behind: the watch and the cleanup are dropped. CC keeps both; its only
/// `dispose` caller is the shutdown cleanup.
pub fn initialize() {
    {
        let mut state = state();
        if state.initialized || state.disposed {
            return;
        }
        state.initialized = true;
        // The dynamic-skills listener, registered once for the process.
        if !state.dynamic_skills_callback_registered {
            state.dynamic_skills_callback_registered = true;
            // CC keeps it for good; the unsubscribe is dropped unused.
            let _ = crate::skills::load_skills_dir::on_dynamic_skills_loaded(|| {
                // `clearCommandMemoizationCaches`, not `clearCommandsCache`,
                // which would clear the dynamic skills just loaded.
                crate::commands::clear_command_memoization_caches();
                SKILLS_CHANGED.emit(&());
            });
        }
    }

    let paths = get_watchable_paths();
    if paths.is_empty() || state().disposed {
        return;
    }
    // The debounced reload and its hooks run on the process runtime, which
    // the interactive entry publishes at startup.
    let Some(runtime) = crate::utils::process_runtime::runtime_handle_for_detached_work() else {
        crate::utils::debug::log_for_debugging(
            "Not watching skill directories: no process runtime for their reloads",
        );
        return;
    };

    crate::utils::debug::log_for_debugging(&format!(
        "Watching for changes in skill/command directories: {}...",
        paths
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    ));

    let ignored: crate::utils::chokidar::Ignored = std::sync::Arc::new(|path, stats| {
        // Special files (sockets, FIFOs, devices) cannot be watched.
        if stats.is_some_and(|stats| !stats.is_file() && !stats.is_dir()) {
            return true;
        }
        // `.git` directories. CC splits on the native separator the path
        // chokidar normalized to `/`, so on Windows this never matches.
        path.to_string_lossy()
            .split(std::path::MAIN_SEPARATOR)
            .any(|part| part == ".git")
    });
    let watcher = crate::utils::chokidar::watch(
        paths,
        WatchOptions {
            ignore_initial: true,
            // Skills are `skill-name/SKILL.md`.
            depth: Some(2),
            await_write_finish: Some(AwaitWriteFinish {
                stability_threshold: Duration::from_millis(FILE_STABILITY_THRESHOLD_MS),
                poll_interval: Duration::from_millis(FILE_STABILITY_POLL_INTERVAL_MS),
            }),
            ignored: Some(ignored),
            ignore_permission_errors: true,
            use_polling: USE_POLLING,
            interval: Duration::from_millis(POLLING_INTERVAL_MS),
            atomic: true,
        },
        move |event| match event {
            WatchEvent::Add(path) | WatchEvent::Change(path) | WatchEvent::Unlink(path) => {
                handle_change(&runtime, &path)
            }
            // No CC listener for `error`, which its `EventEmitter` throws.
            WatchEvent::Error(error) => {
                crate::utils::debug::log_for_debugging(&format!("Skill watcher error: {error}"))
            }
            WatchEvent::AddDir(_) | WatchEvent::UnlinkDir(_) | WatchEvent::Ready => {}
        },
    );

    let registration = crate::utils::cleanup_registry::register_cleanup(|| async { dispose() });
    let mut state = state();
    if state.disposed {
        drop(state);
        registration.unregister();
        drop(watcher);
        return;
    }
    state.watcher = Some(watcher);
    state.unregister_cleanup = Some(registration);
}

/// Maps to: CC `dispose()` (`:146-164`): the cleanup is unregistered, the
/// watch closed, the pending reload cancelled, and the subscribers dropped.
pub fn dispose() {
    let (registration, watcher, timer) = {
        let mut state = state();
        state.disposed = true;
        state.pending_changed_paths.clear();
        (
            state.unregister_cleanup.take(),
            state.watcher.take(),
            state.reload_timer.take(),
        )
    };
    if let Some(registration) = registration {
        registration.unregister();
    }
    drop(watcher);
    if let Some((_, handle)) = timer {
        handle.abort();
    }
    SKILLS_CHANGED.clear();
}

/// Maps to: CC `subscribe` (`:169`). Returns the unsubscribe function.
pub fn subscribe(
    listener: impl Fn() + Send + Sync + 'static,
) -> impl FnOnce() + Send + Sync + 'static {
    SKILLS_CHANGED.subscribe(move |()| listener())
}

/// Maps to: CC `getWatchablePaths()` (`:171-235`): each directory that
/// exists, the project ones resolved against the process cwd.
fn get_watchable_paths() -> Vec<PathBuf> {
    use crate::skills::load_skills_dir::{SkillsPathSource, get_skills_path};
    use crate::utils::fs_operations::path::SugarPath as _;
    use crate::utils::settings::constants::SettingSource;

    let exists = |path: &Path| std::fs::metadata(path).is_ok();
    let mut paths = Vec::new();
    for dir in ["skills", "commands"] {
        let user = get_skills_path(SkillsPathSource::Setting(SettingSource::User), dir);
        if !user.as_os_str().is_empty() && exists(&user) {
            paths.push(user);
        }
    }
    for dir in ["skills", "commands"] {
        let project = get_skills_path(SkillsPathSource::Setting(SettingSource::Project), dir);
        if project.as_os_str().is_empty() {
            continue;
        }
        let Ok(absolute) = project.try_absolutize() else {
            continue;
        };
        if exists(&absolute) {
            paths.push(absolute.into_owned());
        }
    }
    for dir in crate::bootstrap::state::get_additional_directories_for_claude_md() {
        let additional = dir.join(".claude").join("skills");
        if exists(&additional) {
            paths.push(additional);
        }
    }
    paths
}

/// Maps to: CC `handleChange(path)` (`:237-245`). An event a closing watch
/// had already taken does nothing once disposed.
fn handle_change(runtime: &tokio::runtime::Handle, path: &Path) {
    if state().disposed {
        return;
    }
    crate::utils::debug::log_for_debugging(&format!("Detected skill change: {}", path.display()));
    crate::services::analytics::log_event(
        "tengu_skill_file_changed",
        serde_json::json!({ "source": "chokidar" }),
    );
    schedule_reload(runtime, path);
}

/// Maps to: CC `scheduleReload(changedPath)` (`:255-279`): the changes of
/// one debounce window make one reload, which fires the ConfigChange hooks
/// once, with the first path.
fn schedule_reload(runtime: &tokio::runtime::Handle, changed_path: &Path) {
    let mut detector = state();
    if detector.disposed {
        return;
    }
    detector
        .pending_changed_paths
        .insert(changed_path.to_string_lossy().into_owned());
    if let Some((_, handle)) = detector.reload_timer.take() {
        handle.abort();
    }
    detector.next_timer_id += 1;
    let id = detector.next_timer_id;
    let handle = runtime.spawn(async move {
        tokio::time::sleep(Duration::from_millis(RELOAD_DEBOUNCE_MS)).await;
        let paths = {
            let mut state = state();
            if state
                .reload_timer
                .as_ref()
                .is_none_or(|(current, _)| *current != id)
            {
                return;
            }
            state.reload_timer = None;
            std::mem::take(&mut state.pending_changed_paths)
        };
        let first = paths.first().cloned();
        let results = crate::services::hooks::env::execute_config_change_hooks(
            crate::services::hooks::env::ConfigChangeSource::Skills,
            first.as_deref(),
        )
        .await;
        if crate::services::hooks::env::has_blocking_result(&results) {
            crate::utils::debug::log_for_debugging(&format!(
                "ConfigChange hook blocked skill reload ({} paths)",
                paths.len()
            ));
            return;
        }
        crate::skills::load_skills_dir::clear_skill_caches();
        crate::commands::clear_commands_cache();
        crate::utils::attachments::reset_sent_skill_names();
        SKILLS_CHANGED.emit(&());
    });
    detector.reload_timer = Some((id, handle));
}

/// Maps to: CC `resetForTesting()` (`:284-304`), without its
/// `testOverrides`.
#[cfg(test)]
pub fn reset_for_testing() {
    let (watcher, timer) = {
        let mut state = state();
        state.pending_changed_paths.clear();
        state.initialized = false;
        state.disposed = false;
        (state.watcher.take(), state.reload_timer.take())
    };
    drop(watcher);
    if let Some((_, handle)) = timer {
        handle.abort();
    }
    SKILLS_CHANGED.clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::hooks::test_support::{ManagedSettingsGuard, SessionTrustGuard};
    use crate::utils::test_env::{
        EnvVarGuard, IsolatedProjectSettings, ProcessCwd, TEST_ENV_LOCK, TempProjectDir,
    };

    /// Registers one ConfigChange callback that sends each `file_path` it is
    /// called with and answers what `answer` gives for it.
    fn record_config_change_hooks(
        answer: impl Fn(&str) -> serde_json::Value + Send + Sync + 'static,
    ) -> async_channel::Receiver<String> {
        let (seen, calls) = async_channel::unbounded();
        let answer = std::sync::Arc::new(answer);
        crate::bootstrap::state::clear_registered_hooks();
        crate::bootstrap::state::register_hook_callbacks(std::collections::HashMap::from([(
            "ConfigChange".to_string(),
            vec![crate::schemas::hooks::RegisteredHookMatcher {
                matcher: None,
                hooks: vec![crate::schemas::hooks::RegisteredHook::Callback(
                    crate::schemas::hooks::HookCallback {
                        callback: std::sync::Arc::new(move |input, _tool_use_id| {
                            let path = input["file_path"].as_str().unwrap_or_default().to_string();
                            let reply = answer(&path);
                            let _ = seen.try_send(path);
                            Box::pin(async move { reply })
                        }),
                        timeout: Some(30),
                        internal: false,
                    },
                )],
                plugin_root: None,
                plugin_name: None,
                plugin_id: None,
            }],
        )]));
        calls
    }

    /// Counts what the detector tells its subscribers.
    fn subscribe_reloads() -> (
        async_channel::Receiver<()>,
        impl FnOnce() + Send + Sync + 'static,
    ) {
        let (told, reloads) = async_channel::unbounded();
        let unsubscribe = subscribe(move || {
            let _ = told.try_send(());
        });
        (reloads, unsubscribe)
    }

    async fn next<T>(channel: &async_channel::Receiver<T>, what: &str) -> T {
        // A reload that never comes leaves the test to the harness timeout.
        eprintln!("skill change detector: waiting for {what}");
        channel
            .recv()
            .await
            .expect("the sender lives as long as the test")
    }

    /// The fixture every reload test runs under: no hooks but the recorded
    /// callback, trusted, and a config home of its own.
    struct ReloadFixture {
        _config: EnvVarGuard,
        _managed: ManagedSettingsGuard,
        _trust: SessionTrustGuard,
        _project: IsolatedProjectSettings,
        root: PathBuf,
    }

    impl ReloadFixture {
        fn new(name: &str) -> Self {
            // The hook config load starts the plugin cache on the process
            // runtime.
            crate::utils::process_runtime::initialize_test_process_runtime();
            let root = std::env::temp_dir().join(format!(
                "cometix-skill-detector-{name}-{}",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::create_dir_all(root.join("config")).unwrap();
            let fixture = Self {
                _config: EnvVarGuard::set("CLAUDE_CONFIG_DIR", root.join("config")),
                _managed: ManagedSettingsGuard::install(None),
                _trust: SessionTrustGuard::accepted(),
                _project: IsolatedProjectSettings::pin(),
                root,
            };
            crate::utils::settings::settings_cache::reset_settings_cache();
            reset_for_testing();
            fixture
        }
    }

    impl Drop for ReloadFixture {
        fn drop(&mut self) {
            reset_for_testing();
            crate::bootstrap::state::clear_registered_hooks();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// CC `scheduleReload` (`skillChangeDetector.ts:255-279`): the changes of
    /// one 300 ms window make one reload, whose ConfigChange hooks run once,
    /// with the window's first path, before the subscribers are told. A
    /// change after it is a reload of its own; had each change of the window
    /// reloaded, their hooks would have run before it.
    #[tokio::test(flavor = "multi_thread")]
    async fn one_window_of_changes_makes_one_reload_with_its_first_path_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let _fixture = ReloadFixture::new("debounce");
        let calls = record_config_change_hooks(|_| serde_json::json!({}));
        let (reloads, unsubscribe) = subscribe_reloads();
        let runtime = tokio::runtime::Handle::current();

        for path in [
            "/skills/a/SKILL.md",
            "/skills/b/SKILL.md",
            "/skills/c/SKILL.md",
        ] {
            handle_change(&runtime, Path::new(path));
        }
        let first = next(&calls, "the window's ConfigChange hooks").await;
        next(&reloads, "the window's reload").await;
        handle_change(&runtime, Path::new("/skills/later/SKILL.md"));
        let later = next(&calls, "the later change's ConfigChange hooks").await;
        next(&reloads, "the later change's reload").await;
        unsubscribe();

        assert_eq!(first, "/skills/a/SKILL.md");
        assert_eq!(later, "/skills/later/SKILL.md");
        assert!(calls.is_empty(), "one hook run per window");
        assert!(reloads.is_empty(), "one reload per window");
    }

    /// CC `:268-274`: a ConfigChange hook that blocks the reload leaves the
    /// skill caches as they were — the command list keeps what it had — and
    /// tells no subscriber; an unblocked reload then clears them.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_blocking_config_change_hook_keeps_the_skill_caches_and_tells_no_one_like_official() {
        struct AllowedSourcesRestore(Vec<String>);
        impl Drop for AllowedSourcesRestore {
            fn drop(&mut self) {
                crate::bootstrap::state::set_allowed_setting_sources(self.0.clone());
            }
        }

        let _lock = TEST_ENV_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let _fixture = ReloadFixture::new("blocked");
        let _sources =
            AllowedSourcesRestore(crate::bootstrap::state::get_allowed_setting_sources());
        crate::bootstrap::state::set_allowed_setting_sources(vec!["projectSettings".to_string()]);
        let project = TempProjectDir::with_files(&[(
            ".claude/skills/first/SKILL.md",
            "---\ndescription: First\n---\nBody",
        )]);
        let skill_names = || {
            crate::skills::load_skills_dir::get_skill_dir_commands(project.path())
                .into_iter()
                .map(|skill| skill.name)
                .collect::<Vec<_>>()
        };
        crate::skills::load_skills_dir::clear_skill_caches();
        assert!(skill_names().contains(&"first".to_string()));
        let second = project.path().join(".claude/skills/second/SKILL.md");
        std::fs::create_dir_all(second.parent().unwrap()).unwrap();
        std::fs::write(&second, "---\ndescription: Second\n---\nBody").unwrap();

        let calls = record_config_change_hooks(|path| {
            if path.contains("blocked") {
                serde_json::json!({"decision": "block", "reason": "held"})
            } else {
                serde_json::json!({})
            }
        });
        let (reloads, unsubscribe) = subscribe_reloads();
        let runtime = tokio::runtime::Handle::current();
        handle_change(&runtime, Path::new("/skills/blocked-1/SKILL.md"));
        assert_eq!(
            next(&calls, "the first blocked reload's hooks").await,
            "/skills/blocked-1/SKILL.md"
        );
        // A second blocked window, so the first reload has long finished when
        // the caches are read.
        handle_change(&runtime, Path::new("/skills/blocked-2/SKILL.md"));
        assert_eq!(
            next(&calls, "the second blocked reload's hooks").await,
            "/skills/blocked-2/SKILL.md"
        );
        let held = skill_names();
        let told_while_blocked = !reloads.is_empty();

        handle_change(&runtime, Path::new("/skills/open/SKILL.md"));
        assert_eq!(
            next(&calls, "the unblocked reload's hooks").await,
            "/skills/open/SKILL.md"
        );
        next(&reloads, "the unblocked reload").await;
        let reloaded = skill_names();
        unsubscribe();
        crate::skills::load_skills_dir::clear_skill_caches();

        assert!(!told_while_blocked, "a blocked reload tells no subscriber");
        assert!(
            !held.contains(&"second".to_string()),
            "a blocked reload keeps the cached skills: {held:?}"
        );
        assert!(
            reloaded.contains(&"second".to_string()),
            "an unblocked reload clears them: {reloaded:?}"
        );
    }

    /// CC `dispose()` (`:146-164`): the pending reload is cancelled, its paths
    /// dropped and the subscribers with them; an event the closing watch had
    /// already taken then schedules nothing (`handleChange` after dispose).
    #[tokio::test(flavor = "multi_thread")]
    async fn dispose_cancels_the_pending_reload_and_ignores_late_events_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let _fixture = ReloadFixture::new("dispose");
        let calls = record_config_change_hooks(|_| serde_json::json!({}));
        let told = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = told.clone();
        let _unsubscribe = subscribe(move || {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let runtime = tokio::runtime::Handle::current();

        handle_change(&runtime, Path::new("/skills/pending/SKILL.md"));
        assert!(state().reload_timer.is_some(), "a reload is pending");
        dispose();
        {
            let state = state();
            assert!(state.reload_timer.is_none());
            assert!(state.pending_changed_paths.is_empty());
            assert!(state.disposed);
        }
        // The subscribers went with the dispose.
        SKILLS_CHANGED.emit(&());
        assert_eq!(told.load(std::sync::atomic::Ordering::SeqCst), 0);

        handle_change(&runtime, Path::new("/skills/late/SKILL.md"));
        {
            let state = state();
            assert!(
                state.reload_timer.is_none(),
                "a late event schedules nothing"
            );
            assert!(state.pending_changed_paths.is_empty());
        }

        // Past the cancelled reload's due time, a fresh detector's reload
        // runs the hooks with its own path only.
        reset_for_testing();
        handle_change(&runtime, Path::new("/skills/after/SKILL.md"));
        assert_eq!(
            next(&calls, "a reload after the detector restarts").await,
            "/skills/after/SKILL.md"
        );
        assert!(calls.is_empty());
    }

    /// CC `initialize()` (`:85-141`) watches only the skill and command
    /// directories that exist (`:104`, `getWatchablePaths` `:171-235`), and
    /// `dispose()` closes that watch and unregisters its cleanup; once
    /// disposed, `initialize()` does nothing.
    #[test]
    fn initialize_watches_existing_skill_directories_until_disposed_like_official() {
        struct AdditionalDirsRestore(Vec<PathBuf>);
        impl Drop for AdditionalDirsRestore {
            fn drop(&mut self) {
                crate::bootstrap::state::set_additional_directories_for_claude_md(self.0.clone());
            }
        }

        let _lock = TEST_ENV_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        // Its watch's reloads need the process runtime, which it starts.
        let fixture = ReloadFixture::new("initialize");
        let _additional = AdditionalDirsRestore(
            crate::bootstrap::state::get_additional_directories_for_claude_md(),
        );
        crate::bootstrap::state::set_additional_directories_for_claude_md(Vec::new());
        let project = TempProjectDir::with_files(&[("README.md", "fixture")]);
        let _cwd = ProcessCwd::set(project.path());

        initialize();
        {
            let state = state();
            assert!(state.initialized);
            assert!(state.watcher.is_none(), "no directory, no watch");
            assert!(state.unregister_cleanup.is_none());
        }

        std::fs::create_dir_all(fixture.root.join("config").join("skills")).unwrap();
        reset_for_testing();
        initialize();
        {
            let state = state();
            assert!(
                state.watcher.is_some(),
                "the user skills directory is watched"
            );
            assert!(state.unregister_cleanup.is_some());
        }

        dispose();
        {
            let state = state();
            assert!(state.watcher.is_none());
            assert!(state.unregister_cleanup.is_none());
            assert!(state.disposed);
        }
        initialize();
        assert!(
            state().watcher.is_none(),
            "a disposed detector stays closed"
        );
    }
}
