//! Maps to: CC `utils/settings/changeDetector.ts`.
//!
//! The process-wide settings-change notifier: one change source feeds
//! [`fan_out`], which resets the settings cache exactly once and then emits
//! to every subscriber. Consumers (the `AppStateProvider` subscription, CC
//! `AppState.tsx:104-110`) must NOT reset the cache themselves — CC removed
//! those defensive resets because N listeners each clearing and re-reading
//! caused N full disk reloads per notification (`changeDetector.ts:420-436`).
//!
//! The change source is a chokidar watch (`utils/chokidar.rs`) on the
//! directories that hold a settings file and on the managed drop-in
//! directory (`:84-146`, `:180-250`), with CC's write stabilization, its
//! deletion grace window that turns a delete-and-recreate into a change
//! (`:308-360`), internal-write suppression (`:284-286`), and ConfigChange
//! hooks that can block a change (`:288-301`). The hooks and the grace timers
//! run on the process runtime; the watch's events arrive on its own thread.
//! As in CC, a directory with no settings file at startup is not watched, so
//! one created there later goes unseen, and a settings file that is a
//! symlink is never seen: chokidar hands `ignored` its `lstat`, which is
//! neither a file nor a directory.
//!
//! Not ported: the MDM registry/plist poll (`:381-418`), which lands with the
//! MDM settings it compares (`utils/settings/mdm/`, not yet ported). No CC
//! watcher listens to chokidar's `error`, which its `EventEmitter` throws;
//! here an error is only logged.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use crate::utils::fs_operations::path::SugarPath as _;
use indexmap::IndexSet;

use super::constants::{SETTING_SOURCES, SettingSource};
use super::settings_cache::reset_settings_cache;
use crate::services::hooks::env::ConfigChangeSource;
use crate::utils::chokidar::{AwaitWriteFinish, WatchEvent, WatchOptions};

/// Maps to: CC `FILE_STABILITY_THRESHOLD_MS` (`:31`).
const FILE_STABILITY_THRESHOLD_MS: u64 = 1000;
/// Maps to: CC `FILE_STABILITY_POLL_INTERVAL_MS` (`:38`).
const FILE_STABILITY_POLL_INTERVAL_MS: u64 = 500;
/// Maps to: CC `INTERNAL_WRITE_WINDOW_MS` (`:45`).
const INTERNAL_WRITE_WINDOW_MS: u64 = 5000;
/// Maps to: CC `DELETION_GRACE_MS` (`:62-63`): longer than the write
/// stabilization, so a recreated file's `add` lands inside the window.
const DELETION_GRACE_MS: u64 = FILE_STABILITY_THRESHOLD_MS + FILE_STABILITY_POLL_INTERVAL_MS + 200;

/// Maps to: CC `settingsChanged` signal payload — `[source: SettingSource]`.
pub type SettingsChangeListener = Arc<dyn Fn(SettingSource) + Send + Sync>;

/// Maps to: CC's `subscribe` return value (`utils/signal.ts` unsubscribe
/// closure). Stateless identity delete, same discipline as the AppStore
/// listener registry.
pub struct SettingsChangeUnsubscribe {
    listener: SettingsChangeListener,
}

impl SettingsChangeUnsubscribe {
    pub fn unsubscribe(&self) {
        let mut state = detector();
        state
            .listeners
            .retain(|entry| !Arc::ptr_eq(&entry.listener, &self.listener));
    }
}

/// One registry entry. `generation` is the live-iteration cursor only — never
/// a removal key (removal is pure `Arc::ptr_eq` identity), the same discipline
/// Contract A clause 3 establishes for the AppStore registry.
struct ListenerEntry {
    generation: u64,
    listener: SettingsChangeListener,
}

#[derive(Default)]
struct DetectorState {
    listeners: Vec<ListenerEntry>,
    next_generation: u64,
    initialized: bool,
    disposed: bool,
    watcher: Option<crate::utils::chokidar::FsWatcher>,
    /// `pendingDeletions`: each deleted path's grace timer.
    pending_deletions: HashMap<PathBuf, PendingDeletion>,
    next_timer_id: u64,
}

/// A grace timer: its id tells it, when due, whether it is still the path's.
struct PendingDeletion {
    id: u64,
    handle: tokio::task::JoinHandle<()>,
}

fn detector() -> MutexGuard<'static, DetectorState> {
    static DETECTOR: OnceLock<Mutex<DetectorState>> = OnceLock::new();
    DETECTOR
        .get_or_init(|| Mutex::new(DetectorState::default()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Maps to: CC `initialize()` (:84-146) — start the change source once.
/// Idempotent, and a no-op after [`dispose`] or in remote mode (:85-87).
pub fn initialize() {
    if crate::bootstrap::state::get_is_remote_mode() {
        return;
    }
    {
        let mut state = detector();
        if state.initialized || state.disposed {
            return;
        }
        state.initialized = true;
    }

    // `startMdmPoll()` (:90) is not ported: see the module doc.

    // Dispose during graceful shutdown (:93).
    let _ = crate::utils::cleanup_registry::register_cleanup(|| async { dispose() });

    // The hooks and the grace timers run on the process runtime, which the
    // interactive entry publishes at startup; without it nothing is watched.
    let Some(runtime) = crate::utils::process_runtime::runtime_handle_for_detached_work() else {
        crate::utils::debug::log_for_debugging(
            "Not watching setting files: no process runtime for their hooks and timers",
        );
        return;
    };

    let targets = get_watch_targets();
    if detector().disposed || targets.dirs.is_empty() {
        return;
    }

    let files = targets
        .settings_files
        .iter()
        .map(|file| file.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let drop_in = targets
        .drop_in_dir
        .as_ref()
        .map(|dir| format!(" and drop-in directory {}", dir.display()))
        .unwrap_or_default();
    crate::utils::debug::log_for_debugging(&format!(
        "Watching for changes in setting files {files}...{drop_in}"
    ));

    let settings_files = targets.settings_files;
    let drop_in_dir = targets.drop_in_dir;
    let ignored: crate::utils::chokidar::Ignored = Arc::new(move |path, stats| {
        // Special files (sockets, FIFOs, devices) cannot be watched.
        if stats.is_some_and(|stats| !stats.is_file() && !stats.is_dir()) {
            return true;
        }
        // `.git` directories. CC splits on the native separator the path
        // chokidar normalized to `/`, so on Windows this never matches.
        if path
            .to_string_lossy()
            .split(std::path::MAIN_SEPARATOR)
            .any(|part| part == ".git")
        {
            return true;
        }
        // Directories, and paths not stat'ed yet.
        if stats.is_none_or(|stats| stats.is_dir()) {
            return false;
        }
        // Only the settings files, and `.json` files in the drop-in directory.
        let normalized = path.normalize();
        if settings_files.contains(normalized.as_ref()) {
            return false;
        }
        !drop_in_dir.as_ref().is_some_and(|dir| {
            is_inside(&normalized, dir)
                && normalized
                    .as_os_str()
                    .as_encoded_bytes()
                    .ends_with(b".json")
        })
    });
    let watcher = crate::utils::chokidar::watch(
        targets.dirs,
        WatchOptions {
            ignore_initial: true,
            // Only the directories' own children.
            depth: Some(0),
            await_write_finish: Some(AwaitWriteFinish {
                stability_threshold: Duration::from_millis(FILE_STABILITY_THRESHOLD_MS),
                poll_interval: Duration::from_millis(FILE_STABILITY_POLL_INTERVAL_MS),
            }),
            ignored: Some(ignored),
            ignore_permission_errors: true,
            use_polling: false,
            atomic: true,
            ..WatchOptions::default()
        },
        move |event| match event {
            WatchEvent::Change(path) => handle_change(&runtime, &path),
            WatchEvent::Unlink(path) => handle_delete(&runtime, &path),
            WatchEvent::Add(path) => handle_add(&runtime, &path),
            WatchEvent::Error(error) => {
                crate::utils::debug::log_for_debugging(&format!("Settings watcher error: {error}"))
            }
            WatchEvent::AddDir(_) | WatchEvent::UnlinkDir(_) | WatchEvent::Ready => {}
        },
    );
    let mut state = detector();
    if state.disposed {
        drop(state);
        drop(watcher);
        return;
    }
    state.watcher = Some(watcher);
}

/// Whether `path` is under `dir`: CC's `path.startsWith(dir + sep)`.
fn is_inside(path: &Path, dir: &Path) -> bool {
    let mut prefix = dir.as_os_str().as_encoded_bytes().to_vec();
    prefix.extend_from_slice(std::path::MAIN_SEPARATOR_STR.as_bytes());
    path.as_os_str().as_encoded_bytes().starts_with(&prefix)
}

/// What `getWatchTargets` (:180-250) returns.
struct WatchTargets {
    dirs: Vec<PathBuf>,
    settings_files: IndexSet<PathBuf>,
    drop_in_dir: Option<PathBuf>,
}

/// Maps to: CC `getWatchTargets` (:180-250): the directories holding at
/// least one existing settings file, with every settings file those
/// directories could hold (so one created later is seen), plus the managed
/// drop-in directory when it exists. `flagSettings` is skipped (:191-196):
/// CLI-provided, it does not change in a session and may sit in `$TMPDIR`
/// beside special files.
fn get_watch_targets() -> WatchTargets {
    let mut dir_to_settings_files: indexmap::IndexMap<PathBuf, IndexSet<PathBuf>> =
        indexmap::IndexMap::new();
    let mut dirs_with_existing_files: IndexSet<PathBuf> = IndexSet::new();
    for source in SETTING_SOURCES {
        if source == SettingSource::Flag {
            continue;
        }
        let Some(path) = super::get_settings_file_path_for_source(source) else {
            continue;
        };
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        dir_to_settings_files
            .entry(dir.clone())
            .or_default()
            .insert(path.clone());
        if std::fs::metadata(&path).is_ok_and(|stats| stats.is_file()) {
            dirs_with_existing_files.insert(dir);
        }
    }
    let settings_files = dirs_with_existing_files
        .iter()
        .filter_map(|dir| dir_to_settings_files.get(dir))
        .flatten()
        .cloned()
        .collect();
    let managed_drop_in = super::managed_path::get_managed_settings_drop_in_dir();
    let drop_in_dir = std::fs::metadata(&managed_drop_in)
        .is_ok_and(|stats| stats.is_dir())
        .then(|| {
            dirs_with_existing_files.insert(managed_drop_in.clone());
            managed_drop_in
        });
    WatchTargets {
        dirs: dirs_with_existing_files.into_iter().collect(),
        settings_files,
        drop_in_dir,
    }
}

/// Maps to: CC `settingSourceToConfigChangeSource` (:252-265).
fn setting_source_to_config_change_source(source: SettingSource) -> ConfigChangeSource {
    match source {
        SettingSource::User => ConfigChangeSource::UserSettings,
        SettingSource::Project => ConfigChangeSource::ProjectSettings,
        SettingSource::Local => ConfigChangeSource::LocalSettings,
        SettingSource::Flag | SettingSource::Policy => ConfigChangeSource::PolicySettings,
    }
}

/// `void executeConfigChangeHooks(source, path).then(results => ...)`: a
/// blocking hook keeps the change from the session, otherwise it fans out.
/// None starts once the detector is disposed; one already running finishes,
/// as CC's promise does.
fn run_config_change_hooks(
    runtime: &tokio::runtime::Handle,
    source: SettingSource,
    path: PathBuf,
    blocked: &'static str,
) {
    if detector().disposed {
        return;
    }
    runtime.spawn(async move {
        let file_path = path.to_string_lossy().into_owned();
        let results = crate::services::hooks::env::execute_config_change_hooks(
            setting_source_to_config_change_source(source),
            Some(&file_path),
        )
        .await;
        if crate::services::hooks::env::has_blocking_result(&results) {
            crate::utils::debug::log_for_debugging(&format!(
                "ConfigChange hook blocked {blocked} {file_path}"
            ));
            return;
        }
        fan_out(source);
    });
}

/// Cancels the path's pending deletion, if any.
fn cancel_pending_deletion(path: &Path) -> bool {
    let Some(pending) = detector().pending_deletions.remove(path) else {
        return false;
    };
    pending.handle.abort();
    true
}

/// Maps to: CC `handleChange` (:268-302). The watch can still deliver an
/// event it took before `dispose` closed it, which CC's synchronous `close()`
/// rules out; such an event does nothing.
fn handle_change(runtime: &tokio::runtime::Handle, path: &Path) {
    if detector().disposed {
        return;
    }
    let Some(source) = get_source_for_path(path) else {
        return;
    };
    // A deletion pending for the path (delete-and-recreate) is cancelled;
    // this is a change.
    if cancel_pending_deletion(path) {
        crate::utils::debug::log_for_debugging(&format!(
            "Cancelled pending deletion of {} — file was recreated",
            path.display()
        ));
    }
    if super::internal_writes::consume_internal_write(path, INTERNAL_WRITE_WINDOW_MS) {
        return;
    }
    crate::utils::debug::log_for_debugging(&format!("Detected change to {}", path.display()));
    run_config_change_hooks(runtime, source, path.to_path_buf(), "change to");
}

/// Maps to: CC `handleAdd` (:308-321): a file back after a delete cancels
/// its pending deletion and is a change.
fn handle_add(runtime: &tokio::runtime::Handle, path: &Path) {
    if detector().disposed || get_source_for_path(path).is_none() {
        return;
    }
    if cancel_pending_deletion(path) {
        crate::utils::debug::log_for_debugging(&format!(
            "Cancelled pending deletion of {} — file was re-added",
            path.display()
        ));
    }
    handle_change(runtime, path);
}

/// Maps to: CC `handleDelete` (:330-360): the deletion waits out the grace
/// window, which a recreated file's `add` or `change` cancels; an
/// already-pending one is left to run.
fn handle_delete(runtime: &tokio::runtime::Handle, path: &Path) {
    if detector().disposed {
        return;
    }
    let Some(source) = get_source_for_path(path) else {
        return;
    };
    crate::utils::debug::log_for_debugging(&format!("Detected deletion of {}", path.display()));
    let mut state = detector();
    // `dispose` empties the table under this lock: no timer after it.
    if state.disposed || state.pending_deletions.contains_key(path) {
        return;
    }
    state.next_timer_id += 1;
    let id = state.next_timer_id;
    let path = path.to_path_buf();
    let timer_path = path.clone();
    let timer_runtime = runtime.clone();
    let timer = runtime.spawn(async move {
        tokio::time::sleep(Duration::from_millis(DELETION_GRACE_MS)).await;
        // `pendingDeletions.delete(p)`, if the path's timer is still this one.
        {
            let mut state = detector();
            if state
                .pending_deletions
                .get(&timer_path)
                .is_none_or(|pending| pending.id != id)
            {
                return;
            }
            state.pending_deletions.remove(&timer_path);
        }
        run_config_change_hooks(&timer_runtime, source, timer_path, "deletion of");
    });
    state
        .pending_deletions
        .insert(path, PendingDeletion { id, handle: timer });
}

/// Maps to: CC `getSourceForPath` (:362-376): a path in the drop-in
/// directory is `policySettings`; otherwise the source whose settings file
/// it is.
fn get_source_for_path(path: &Path) -> Option<SettingSource> {
    let normalized = path.normalize();
    if is_inside(
        &normalized,
        &super::managed_path::get_managed_settings_drop_in_dir(),
    ) {
        return Some(SettingSource::Policy);
    }
    SETTING_SOURCES.into_iter().find(|source| {
        super::get_settings_file_path_for_source(*source).as_deref() == Some(normalized.as_ref())
    })
}

/// Maps to: CC `subscribe` (:173) → `signal.ts` `listeners.add(listener)`.
/// `Set` semantics: re-adding the same identity coalesces into the single
/// existing entry.
pub fn subscribe(listener: SettingsChangeListener) -> SettingsChangeUnsubscribe {
    {
        let mut state = detector();
        if !state
            .listeners
            .iter()
            .any(|entry| Arc::ptr_eq(&entry.listener, &listener))
        {
            let generation = state.next_generation;
            state.next_generation += 1;
            state.listeners.push(ListenerEntry {
                generation,
                listener: Arc::clone(&listener),
            });
        }
    }
    SettingsChangeUnsubscribe { listener }
}

/// Maps to: CC `fanOut` (:437-440) — reset the settings cache (single
/// producer), then emit.
///
/// The emit is a **live** pass, matching `signal.ts`
/// `emit(...args) { for (const listener of listeners) listener(...args) }`:
/// JS iterates the `Set` itself, so a listener that unsubscribes during the
/// pass is genuinely skipped and one added during the pass still runs. A
/// snapshot-then-iterate loop would call listeners that had already
/// unsubscribed — i.e. the RAII cleanup would not actually be a cleanup.
/// Each step re-locks the registry and calls with no lock held.
fn fan_out(source: SettingSource) {
    reset_settings_cache();
    let mut visited: Vec<u64> = Vec::new();
    loop {
        let next = {
            let state = detector();
            state
                .listeners
                .iter()
                .find(|entry| !visited.contains(&entry.generation))
                .map(|entry| (entry.generation, Arc::clone(&entry.listener)))
        };
        let Some((generation, listener)) = next else {
            break;
        };
        visited.push(generation);
        listener(source);
    }
}

/// Maps to: CC `notifyChange` (:447-450) — programmatic notification for
/// settings changes that do not come from the filesystem.
pub fn notify_change(source: SettingSource) {
    crate::utils::debug::log_for_debugging(&format!(
        "Programmatic settings change notification for {source:?}"
    ));
    fan_out(source);
}

/// Maps to: CC `dispose()` (:154-168): the grace timers, the internal-write
/// marks and the listeners go, and the watch closes (outside the lock).
pub fn dispose() {
    let (watcher, pending_deletions) = {
        let mut state = detector();
        state.disposed = true;
        let pending_deletions = std::mem::take(&mut state.pending_deletions);
        super::internal_writes::clear_internal_writes();
        state.listeners.clear();
        (state.watcher.take(), pending_deletions)
    };
    for pending in pending_deletions.into_values() {
        pending.handle.abort();
    }
    drop(watcher);
}

/// Maps to: CC `resetForTesting` (:461-480).
#[cfg(test)]
pub fn reset_for_testing() {
    super::internal_writes::clear_internal_writes();
    let (watcher, pending_deletions) = {
        let mut state = detector();
        state.listeners.clear();
        state.initialized = false;
        state.disposed = false;
        (
            state.watcher.take(),
            std::mem::take(&mut state.pending_deletions),
        )
    };
    for pending in pending_deletions.into_values() {
        pending.handle.abort();
    }
    drop(watcher);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Maps to: CC `fanOut` (:437-440) — the cache reset happens once at the
    /// producer, before listeners run, so the first consumer to read pays the
    /// miss and the rest hit the repopulated cache.
    #[test]
    fn fan_out_resets_cache_before_notifying_listeners() {
        reset_for_testing();
        super::super::settings_cache::set_session_settings_cache(Default::default());

        let saw_empty_cache = Arc::new(AtomicUsize::new(0));
        let saw_empty_cache_in_listener = saw_empty_cache.clone();
        let handle = subscribe(Arc::new(move |_source| {
            if super::super::settings_cache::get_session_settings_cache().is_none() {
                saw_empty_cache_in_listener.fetch_add(1, Ordering::SeqCst);
            }
        }));

        notify_change(SettingSource::User);
        assert_eq!(
            saw_empty_cache.load(Ordering::SeqCst),
            1,
            "listeners must observe an already-reset cache"
        );

        handle.unsubscribe();
        notify_change(SettingSource::User);
        assert_eq!(saw_empty_cache.load(Ordering::SeqCst), 1);
        reset_for_testing();
    }

    /// Maps to: CC `signal.ts` `emit` iterating the live `Set`: a listener
    /// that unsubscribes DURING the pass is skipped, and one subscribed during
    /// the pass runs before the pass ends. A snapshot-then-iterate loop fails
    /// the first half — which is what made the RAII cleanup incomplete.
    #[test]
    fn fan_out_is_a_live_pass_like_the_signal_set() {
        reset_for_testing();
        let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let second_calls = Arc::new(AtomicUsize::new(0));
        let late_calls = Arc::new(AtomicUsize::new(0));

        let second: SettingsChangeListener = {
            let order = order.clone();
            let second_calls = second_calls.clone();
            Arc::new(move |_| {
                order.lock().unwrap().push("second");
                second_calls.fetch_add(1, Ordering::SeqCst);
            })
        };
        let late: SettingsChangeListener = {
            let order = order.clone();
            let late_calls = late_calls.clone();
            Arc::new(move |_| {
                order.lock().unwrap().push("late");
                late_calls.fetch_add(1, Ordering::SeqCst);
            })
        };

        // `first` unsubscribes `second` and subscribes `late`, both mid-pass.
        let second_handle = Arc::new(Mutex::new(None::<SettingsChangeUnsubscribe>));
        let first = {
            let order = order.clone();
            let second_handle = second_handle.clone();
            let late = Arc::clone(&late);
            let done = std::sync::atomic::AtomicBool::new(false);
            Arc::new(move |_source| {
                order.lock().unwrap().push("first");
                if !done.swap(true, Ordering::SeqCst) {
                    if let Some(handle) = second_handle.lock().unwrap().as_ref() {
                        handle.unsubscribe();
                    }
                    subscribe(Arc::clone(&late));
                }
            })
        };

        subscribe(first);
        *second_handle.lock().unwrap() = Some(subscribe(second));

        notify_change(SettingSource::User);
        assert_eq!(
            second_calls.load(Ordering::SeqCst),
            0,
            "a listener unsubscribed mid-pass must be skipped, not called from a stale snapshot"
        );
        assert_eq!(
            late_calls.load(Ordering::SeqCst),
            1,
            "a listener subscribed mid-pass runs at the tail of the same pass"
        );
        assert_eq!(&*order.lock().unwrap(), &["first", "late"]);
        reset_for_testing();
    }

    /// Maps to: CC `signal.ts` `listeners.add` — `Set` add coalesces a
    /// duplicate identity into the single existing entry.
    #[test]
    fn duplicate_identity_subscribe_coalesces_like_the_signal_set() {
        reset_for_testing();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_in_listener = calls.clone();
        let shared: SettingsChangeListener = Arc::new(move |_| {
            calls_in_listener.fetch_add(1, Ordering::SeqCst);
        });

        let first = subscribe(Arc::clone(&shared));
        let _second = subscribe(Arc::clone(&shared));
        notify_change(SettingSource::User);
        assert_eq!(calls.load(Ordering::SeqCst), 1, "one Set entry, one call");

        first.unsubscribe(); // either handle removes the single entry
        notify_change(SettingSource::User);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        reset_for_testing();
    }
}
