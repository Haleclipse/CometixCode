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
