//! FileChanged/CwdChanged hook watcher state.
//! Maps to: CC `utils/hooks/fileChangedWatcher.ts`.
//!
//! A chokidar watch (`utils/chokidar.rs`) on the files the FileChanged
//! matchers name in the cwd and the `watchPaths` env hooks return; each
//! event runs the FileChanged hooks, detached, whose new `watchPaths` restart
//! the watch and whose messages reach the notifier. A cwd change re-resolves
//! the matchers against the new cwd. The watch's events arrive on its own
//! thread.
//!
//! As in CC, a matcher file that does not exist yet is watched from its
//! directory, and of two such files in one directory only the first is ever
//! found; a file that existed at the start is watched for its return after a
//! delete only while it is the one file watched
//! (docs/research/file-watch-carrier-scout-2026-12-15.md).

use super::hooks_config_snapshot::get_hooks_config_from_snapshot;
use crate::services::hooks::env::{
    EnvHookExecutionResult, TOOL_HOOK_EXECUTION_TIMEOUT_MS, execute_cwd_changed_hooks_with_config,
    execute_file_changed_hooks_with_config,
};
use crate::services::hooks::{HookEvent, RegisteredHooks};

/// Fold the settings-sourced snapshot into the execution-facing table (the
/// same `from_config_entry` merge the loading chain performs). As CC's
/// `getHooksConfigFromSnapshot()`, a missing snapshot is captured first.
fn registered_snapshot() -> Option<RegisteredHooks> {
    if get_hooks_config_from_snapshot().is_none() {
        let _ = super::hooks_config_snapshot::load_hooks_config_from_settings_sources();
    }
    get_hooks_config_from_snapshot().map(|config| {
        config
            .iter()
            .map(|(event, entries)| {
                (
                    event.clone(),
                    entries
                        .iter()
                        .map(crate::schemas::hooks::RegisteredHookMatcher::from_config_entry)
                        .collect(),
                )
            })
            .collect()
    })
}
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

type EnvHookNotifier = Arc<dyn Fn(String, bool) + Send + Sync + 'static>;

#[derive(Default)]
struct FileChangedWatcherState {
    /// CC `watcher`.
    watcher: Option<crate::utils::chokidar::FsWatcher>,
    /// Which watch the handler's events belong to: CC's `close()` drops the
    /// listeners at once, where a closed watch here may still run one call.
    watch_generation: u64,
    current_cwd: String,
    dynamic_watch_paths: Vec<String>,
    dynamic_watch_paths_sorted: Vec<String>,
    watched_paths: Vec<String>,
    initialized: bool,
    has_env_hooks: bool,
    notify_callback: Option<EnvHookNotifier>,
}

/// The watcher state as the tests read it. CC exports no reader of this
/// module's state.
#[cfg(test)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileChangedWatcherSnapshot {
    pub current_cwd: String,
    pub dynamic_watch_paths: Vec<String>,
    pub watched_paths: Vec<String>,
    pub initialized: bool,
    pub has_env_hooks: bool,
}

static FILE_CHANGED_WATCHER_STATE: LazyLock<Mutex<FileChangedWatcherState>> =
    LazyLock::new(|| Mutex::new(FileChangedWatcherState::default()));

fn has_env_hooks(config: Option<&RegisteredHooks>) -> bool {
    config.is_some_and(|config| {
        config
            .get(HookEvent::CwdChanged.as_str())
            .is_some_and(|entries| !entries.is_empty())
            || config
                .get(HookEvent::FileChanged.as_str())
                .is_some_and(|entries| !entries.is_empty())
    })
}

fn path_to_string(path: PathBuf) -> String {
    path.to_string_lossy().to_string()
}

fn push_unique(paths: &mut Vec<String>, path: String) {
    if !paths.contains(&path) {
        paths.push(path);
    }
}

/// Maps to: CC local `resolveWatchPaths(config)`.
pub fn resolve_watch_paths(
    config: Option<&RegisteredHooks>,
    current_cwd: &str,
    dynamic_watch_paths: &[String],
) -> Vec<String> {
    let mut paths = Vec::new();
    let cwd = Path::new(current_cwd);

    let matchers = config
        .and_then(|config| config.get(HookEvent::FileChanged.as_str()))
        .cloned()
        .unwrap_or_default();

    for matcher in matchers {
        let Some(pattern) = matcher.matcher else {
            continue;
        };
        for name in pattern
            .split('|')
            .map(|name| crate::utils::string_utils::JsTrim::js_trim(name))
            .filter(|name| !name.is_empty())
        {
            let path = Path::new(name);
            // `isAbsolute(name) ? name : join(currentCwd, name)`; `join`
            // normalizes.
            let resolved = if crate::utils::fs_operations::native::is_absolute(path) {
                name.to_string()
            } else {
                use crate::utils::fs_operations::path::SugarPath as _;
                path_to_string(cwd.join(path).normalize().into_owned())
            };
            push_unique(&mut paths, resolved);
        }
    }

    for path in dynamic_watch_paths {
        push_unique(&mut paths, path.clone());
    }

    paths
}

/// Maps to: CC `restartWatching()` (`fileChangedWatcher.ts:122-131`): the old
/// watch closes, and a new one starts on the paths resolved now.
fn restart_watching_locked(state: &mut FileChangedWatcherState, config: Option<&RegisteredHooks>) {
    close_watcher_locked(state);
    state.watched_paths =
        resolve_watch_paths(config, &state.current_cwd, &state.dynamic_watch_paths);
    if !state.watched_paths.is_empty() {
        let paths = state.watched_paths.clone();
        start_watching_locked(state, &paths);
    }
}

/// `watcher.close()`; a late event of the closed watch does nothing.
fn close_watcher_locked(state: &mut FileChangedWatcherState) {
    state.watch_generation += 1;
    drop(state.watcher.take());
}

fn is_current_watch(generation: u64) -> bool {
    FILE_CHANGED_WATCHER_STATE
        .lock()
        .expect("file changed watcher poisoned")
        .watch_generation
        == generation
}

/// Maps to: CC `startWatching(paths)` (`fileChangedWatcher.ts:67-78`).
fn start_watching_locked(state: &mut FileChangedWatcherState, paths: &[String]) {
    crate::utils::debug::log_for_debugging(&format!("FileChanged: watching {} paths", paths.len()));
    state.watch_generation += 1;
    let generation = state.watch_generation;
    state.watcher = Some(crate::utils::chokidar::watch(
        paths.iter().map(PathBuf::from).collect(),
        crate::utils::chokidar::WatchOptions {
            ignore_initial: true,
            await_write_finish: Some(crate::utils::chokidar::AwaitWriteFinish {
                stability_threshold: std::time::Duration::from_millis(500),
                poll_interval: std::time::Duration::from_millis(200),
            }),
            ignore_permission_errors: true,
            ..crate::utils::chokidar::WatchOptions::default()
        },
        move |event| match event {
            crate::utils::chokidar::WatchEvent::Change(path) => {
                handle_file_event(generation, &path, "change")
            }
            crate::utils::chokidar::WatchEvent::Add(path) => {
                handle_file_event(generation, &path, "add")
            }
            crate::utils::chokidar::WatchEvent::Unlink(path) => {
                handle_file_event(generation, &path, "unlink")
            }
            // No CC listener for `error`, which its `EventEmitter` throws.
            crate::utils::chokidar::WatchEvent::Error(error) => {
                crate::utils::debug::log_for_debugging(&format!(
                    "FileChanged: watcher error: {error}"
                ))
            }
            crate::utils::chokidar::WatchEvent::AddDir(_)
            | crate::utils::chokidar::WatchEvent::UnlinkDir(_)
            | crate::utils::chokidar::WatchEvent::Ready => {}
        },
    ));
}

/// Maps to: CC `handleFileEvent(path, event)` (`fileChangedWatcher.ts:80-106`):
/// the FileChanged hooks run detached; their `watchPaths` update the watch
/// and their messages and failures reach the notifier.
fn handle_file_event(generation: u64, path: &Path, event: &'static str) {
    if !is_current_watch(generation) {
        return;
    }
    let path = path.to_string_lossy().into_owned();
    crate::utils::debug::log_for_debugging(&format!("FileChanged: {event} {path}"));
    spawn_detached(async move {
        let result = crate::services::hooks::env::execute_file_changed_hooks(&path, event).await;
        if !result.watch_paths.is_empty() {
            update_watch_paths(result.watch_paths.clone());
        }
        notify_results(&result);
    });
}

/// CC's `void promise` on its one event loop: the process runtime, or, with
/// none published (direct SDK adapters, tests), a one-shot runtime of its
/// own, as `utils/shell` does for the cwd hooks.
fn spawn_detached(work: impl std::future::Future<Output = ()> + Send + 'static) {
    if let Some(runtime) = crate::utils::process_runtime::runtime_handle_for_detached_work() {
        runtime.spawn(work);
        return;
    }
    std::thread::spawn(move || {
        if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            runtime.block_on(work);
        }
    });
}

fn notify(text: String, is_error: bool) {
    let callback = FILE_CHANGED_WATCHER_STATE
        .lock()
        .expect("file changed watcher poisoned")
        .notify_callback
        .clone();
    if let Some(callback) = callback {
        callback(text, is_error);
    }
}

fn notify_results(result: &EnvHookExecutionResult) {
    for message in &result.system_messages {
        notify(message.clone(), false);
    }
    for hook_result in &result.results {
        if !hook_result.succeeded && !hook_result.output.is_empty() {
            notify(hook_result.output.clone(), true);
        }
    }
}

/// Maps to: CC `setEnvHookNotifier(cb)`. The replaced callback drops outside
/// the lock.
pub fn set_env_hook_notifier(callback: Option<EnvHookNotifier>) {
    let previous = std::mem::replace(
        &mut FILE_CHANGED_WATCHER_STATE
            .lock()
            .expect("file changed watcher poisoned")
            .notify_callback,
        callback,
    );
    drop(previous);
}

/// A mounted footer's env hook notifier: set on mount, and cleared when it
/// drops, as CC's effect cleanup `setEnvHookNotifier(null)` does
/// (`Notifications.tsx:98-110`). React runs the old mount's cleanup before
/// the new mount's effect; iocraft builds the new component before it drops
/// the old one, so a drop clears only its own callback.
pub struct EnvHookNotifierRegistration {
    callback: EnvHookNotifier,
}

impl EnvHookNotifierRegistration {
    pub fn register(callback: EnvHookNotifier) -> Self {
        set_env_hook_notifier(Some(Arc::clone(&callback)));
        Self { callback }
    }
}

impl Drop for EnvHookNotifierRegistration {
    fn drop(&mut self) {
        let previous = {
            let mut state = FILE_CHANGED_WATCHER_STATE
                .lock()
                .expect("file changed watcher poisoned");
            if !state
                .notify_callback
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &self.callback))
            {
                return;
            }
            state.notify_callback.take()
        };
        drop(previous);
    }
}

/// Testable form of CC `initializeFileChangedWatcher(cwd)`.
pub fn initialize_file_changed_watcher_with_config(cwd: &str, config: Option<&RegisteredHooks>) {
    let mut state = FILE_CHANGED_WATCHER_STATE
        .lock()
        .expect("file changed watcher poisoned");
    if state.initialized {
        return;
    }
    state.initialized = true;
    state.current_cwd = cwd.to_string();
    state.has_env_hooks = has_env_hooks(config);
    if state.has_env_hooks {
        let _ = crate::utils::cleanup_registry::register_cleanup(|| async {
            dispose_file_changed_watcher()
        });
    }
    state.watched_paths =
        resolve_watch_paths(config, &state.current_cwd, &state.dynamic_watch_paths);
    if state.watched_paths.is_empty() {
        return;
    }
    let paths = state.watched_paths.clone();
    start_watching_locked(&mut state, &paths);
}

/// Maps to: CC `initializeFileChangedWatcher(cwd)`.
pub fn initialize_file_changed_watcher(cwd: &str) {
    let snapshot = registered_snapshot();
    initialize_file_changed_watcher_with_config(cwd, snapshot.as_ref());
}

/// Maps to: CC `updateWatchPaths(paths)`.
pub fn update_watch_paths_with_config(paths: Vec<String>, config: Option<&RegisteredHooks>) {
    let mut state = FILE_CHANGED_WATCHER_STATE
        .lock()
        .expect("file changed watcher poisoned");
    if !state.initialized {
        return;
    }
    let mut sorted = paths.clone();
    sorted.sort();
    if sorted == state.dynamic_watch_paths_sorted {
        return;
    }
    state.dynamic_watch_paths = paths;
    state.dynamic_watch_paths_sorted = sorted;
    restart_watching_locked(&mut state, config);
}

/// Maps to: CC `updateWatchPaths(paths)` using the current hook snapshot.
pub fn update_watch_paths(paths: Vec<String>) {
    let snapshot = registered_snapshot();
    update_watch_paths_with_config(paths, snapshot.as_ref());
}

/// Maps to: CC `handleFileEvent(path, event)` body after chokidar receives an event.
pub async fn handle_file_event_with_config(
    path: &str,
    event: &str,
    config: &RegisteredHooks,
    base_input: Value,
    base_env: Vec<(String, String)>,
) -> EnvHookExecutionResult {
    let result = execute_file_changed_hooks_with_config(
        config,
        path,
        event,
        base_input,
        base_env,
        TOOL_HOOK_EXECUTION_TIMEOUT_MS,
    )
    .await;
    if !result.watch_paths.is_empty() {
        update_watch_paths_with_config(result.watch_paths.clone(), Some(config));
    }
    notify_results(&result);
    result
}

/// Maps to: CC `onCwdChangedForHooks(oldCwd, newCwd)` with explicit config.
/// `config` is the settings snapshot, which decides whether env hooks exist
/// and names the files to watch (`fileChangedWatcher.ts:140-144`, `:51`);
/// `execution_config` is what `executeCwdChangedHooks` runs from, plugin
/// hooks included, so a plugin's CwdChanged hook alone does not fire on a cd,
/// as in CC.
pub async fn on_cwd_changed_for_hooks_with_config(
    old_cwd: &str,
    new_cwd: &str,
    config: &RegisteredHooks,
    execution_config: &RegisteredHooks,
    base_input: Value,
    base_env: Vec<(String, String)>,
) -> EnvHookExecutionResult {
    if old_cwd == new_cwd {
        return EnvHookExecutionResult::default();
    }
    if !has_env_hooks(Some(config)) {
        return EnvHookExecutionResult::default();
    }

    {
        let mut state = FILE_CHANGED_WATCHER_STATE
            .lock()
            .expect("file changed watcher poisoned");
        state.current_cwd = new_cwd.to_string();
    }

    // `clearCwdEnvFiles()` (`fileChangedWatcher.ts:147`), which catches its
    // own errors and logs all but a missing directory
    // (`sessionEnvironment.ts:33-53`).
    // With session writes off, a gate CC does not have, no env file was ever
    // written, so there is nothing to clear and nothing to log.
    if crate::utils::session_storage::is_session_write_enabled()
        && let Err(error) = crate::utils::session_environment::clear_cwd_env_files()
        && error.kind() != std::io::ErrorKind::NotFound
    {
        crate::utils::debug::log_for_debugging(&format!("Failed to clear cwd env files: {error}"));
    }
    let result = execute_cwd_changed_hooks_with_config(
        execution_config,
        old_cwd,
        new_cwd,
        base_input,
        base_env,
        TOOL_HOOK_EXECUTION_TIMEOUT_MS,
    )
    .await;

    {
        let mut state = FILE_CHANGED_WATCHER_STATE
            .lock()
            .expect("file changed watcher poisoned");
        state.dynamic_watch_paths = result.watch_paths.clone();
        state.dynamic_watch_paths_sorted = result.watch_paths.clone();
        state.dynamic_watch_paths_sorted.sort();
        if state.initialized {
            restart_watching_locked(&mut state, Some(config));
        }
    }

    notify_results(&result);
    result
}

/// Maps to: CC `onCwdChangedForHooks(oldCwd, newCwd)` using current snapshot.
pub async fn on_cwd_changed_for_hooks(old_cwd: &str, new_cwd: &str) -> EnvHookExecutionResult {
    let Some(config) = registered_snapshot() else {
        return EnvHookExecutionResult::default();
    };
    // CC returns before it reads anything else (`:137`, `:140-144`).
    if old_cwd == new_cwd || !has_env_hooks(Some(&config)) {
        return EnvHookExecutionResult::default();
    }
    // CC `fileChangedWatcher.ts:148` → `hooks.ts:4270` → `:323`: `getCwd()`,
    // which `setCwd` has already moved to `new_cwd`.
    let context = crate::services::hooks::HookContext {
        cwd: crate::utils::cwd::get_cwd().display().to_string(),
        ..Default::default()
    };
    on_cwd_changed_for_hooks_with_config(
        old_cwd,
        new_cwd,
        &config,
        &crate::services::hooks::load_hooks_config().config,
        crate::services::hooks::create_base_hook_input(&context),
        Vec::new(),
    )
    .await
}

/// Maps to: CC `dispose()`.
pub fn dispose_file_changed_watcher() {
    let mut state = FILE_CHANGED_WATCHER_STATE
        .lock()
        .expect("file changed watcher poisoned");
    close_watcher_locked(&mut state);
    state.current_cwd.clear();
    state.dynamic_watch_paths.clear();
    state.dynamic_watch_paths_sorted.clear();
    state.watched_paths.clear();
    state.initialized = false;
    state.has_env_hooks = false;
    let callback = state.notify_callback.take();
    drop(state);
    drop(callback);
}

/// Maps to: CC `resetFileChangedWatcherForTesting()`.
pub fn reset_file_changed_watcher_for_testing() {
    dispose_file_changed_watcher();
}

#[cfg(test)]
pub fn file_changed_watcher_snapshot() -> FileChangedWatcherSnapshot {
    let state = FILE_CHANGED_WATCHER_STATE
        .lock()
        .expect("file changed watcher poisoned");
    FileChangedWatcherSnapshot {
        current_cwd: state.current_cwd.clone(),
        dynamic_watch_paths: state.dynamic_watch_paths.clone(),
        watched_paths: state.watched_paths.clone(),
        initialized: state.initialized,
        has_env_hooks: state.has_env_hooks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::TestStateLock;
    use serde_json::Map;

    static TEST_LOCK: LazyLock<TestStateLock> = LazyLock::new(TestStateLock::new);

    fn config(value: Value) -> RegisteredHooks {
        let config: crate::services::hooks::HooksConfig = serde_json::from_value(value).unwrap();
        crate::services::hooks::test_support::registered_config(&config)
    }

    /// The settings snapshot the production paths read
    /// (`getHooksConfigFromSnapshot`): one FileChanged hook on `matcher`.
    fn capture_file_changed_hook(matcher: &str, command: &str) {
        crate::utils::hooks::hooks_config_snapshot::capture_hooks_config_snapshot(
            &crate::utils::settings::SettingsJson {
                hooks: Some(serde_json::json!({
                    "FileChanged": [{"matcher": matcher, "hooks": [
                        {"type": "command", "command": command, "timeout": 5}
                    ]}]
                })),
                ..Default::default()
            },
            None,
            false,
        );
    }

    /// A hook command that appends its stdin to `inputs`, one line each, and
    /// prints `output`.
    fn recording_hook(inputs: &Path, output: &Value) -> String {
        let inputs = inputs.display().to_string().replace('\'', "'\\''");
        let output = output.to_string().replace('\'', "'\\''");
        format!("cat >> '{inputs}'; printf '\\n' >> '{inputs}'; printf '%s' '{output}'")
    }

    fn recorded_inputs(inputs: &Path) -> Vec<Value> {
        std::fs::read_to_string(inputs)
            .unwrap_or_default()
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// A notifier that hands every notification to the returned receiver.
    fn channel_notifier() -> std::sync::mpsc::Receiver<(String, bool)> {
        let (sender, receiver) = std::sync::mpsc::channel();
        set_env_hook_notifier(Some(Arc::new(move |text, is_error| {
            let _ = sender.send((text, is_error));
        })));
        receiver
    }

    fn watch_generation() -> u64 {
        FILE_CHANGED_WATCHER_STATE
            .lock()
            .expect("file changed watcher poisoned")
            .watch_generation
    }

    struct RemoveOnDrop(PathBuf);

    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            reset_file_changed_watcher_for_testing();
            crate::utils::hooks::hooks_config_snapshot::reset_hooks_config_snapshot();
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_project(name: &str) -> RemoveOnDrop {
        let dir = std::env::temp_dir().join(format!(
            "cometix-file-changed-{name}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        RemoveOnDrop(dir)
    }

    /// CC `fileChangedWatcher.ts:28-65`: no env hooks, no watch; a CwdChanged
    /// hook alone counts as env hooks but names no file; FileChanged matchers
    /// are `|`-separated names, trimmed, joined to the cwd unless absolute,
    /// deduplicated, and a matcher-less entry names none.
    #[test]
    fn only_file_changed_matchers_start_a_watch_like_official() {
        let _guard = TEST_LOCK.lock().unwrap();
        reset_file_changed_watcher_for_testing();

        initialize_file_changed_watcher_with_config("/repo", None);
        let snapshot = file_changed_watcher_snapshot();
        assert!(snapshot.initialized);
        assert!(!snapshot.has_env_hooks);
        assert!(snapshot.watched_paths.is_empty());
        reset_file_changed_watcher_for_testing();

        let cwd_only = config(serde_json::json!({
            "CwdChanged": [{"hooks": [{"type": "command", "command": "true"}]}]
        }));
        initialize_file_changed_watcher_with_config("/repo", Some(&cwd_only));
        let snapshot = file_changed_watcher_snapshot();
        assert!(snapshot.has_env_hooks);
        assert!(snapshot.watched_paths.is_empty());
        reset_file_changed_watcher_for_testing();

        // A real directory: these paths are watched.
        let project = temp_project("start");
        let cwd = project.0.display().to_string();
        let absolute = project.0.join("abs/x.env").display().to_string();
        let file_changed = config(serde_json::json!({
            "FileChanged": [
                {"matcher": format!(" .envrc | .env || {absolute} "), "hooks": [{"type": "command", "command": "true"}]},
                {"matcher": ".env|sub/../.tool", "hooks": [{"type": "command", "command": "true"}]},
                {"hooks": [{"type": "command", "command": "true"}]}
            ]
        }));
        initialize_file_changed_watcher_with_config(&cwd, Some(&file_changed));
        let snapshot = file_changed_watcher_snapshot();
        assert!(snapshot.has_env_hooks);
        assert_eq!(
            snapshot.watched_paths,
            vec![
                format!("{cwd}/.envrc"),
                format!("{cwd}/.env"),
                absolute,
                format!("{cwd}/.tool"),
            ]
        );
        assert!(
            FILE_CHANGED_WATCHER_STATE
                .lock()
                .expect("file changed watcher poisoned")
                .watcher
                .is_some()
        );
        // `if (initialized) return`: a second call changes nothing.
        initialize_file_changed_watcher_with_config("/elsewhere", None);
        assert_eq!(file_changed_watcher_snapshot(), snapshot);
    }

    /// CC `fileChangedWatcher.ts:80-106` `handleFileEvent`, the production
    /// path: the FileChanged hooks of the settings snapshot run detached
    /// (`void executeFileChangedHooks(path, event).then(...)`), their
    /// `watchPaths` restart the watch before their `systemMessage` reaches
    /// the notifier. An event of a watch since closed (CC's `close()` drops
    /// its listeners) runs nothing.
    #[test]
    fn a_file_event_runs_the_snapshot_hooks_detached_like_official() {
        let _env = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _guard = TEST_LOCK.lock().unwrap();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        reset_file_changed_watcher_for_testing();
        let project = temp_project("event");
        let envrc = project.0.join(".envrc");
        std::fs::write(&envrc, "A=1").unwrap();
        let extra = project.0.join("extra.env").display().to_string();
        let inputs = project.0.join("hook-inputs.jsonl");
        capture_file_changed_hook(
            ".envrc",
            &recording_hook(
                &inputs,
                &serde_json::json!({
                    "systemMessage": "envrc changed",
                    "hookSpecificOutput": {"hookEventName": "FileChanged", "watchPaths": [extra]},
                }),
            ),
        );
        let notes = channel_notifier();
        initialize_file_changed_watcher(&project.0.display().to_string());
        let envrc_path = envrc.display().to_string();
        assert_eq!(
            file_changed_watcher_snapshot().watched_paths,
            vec![envrc_path.clone()]
        );

        handle_file_event(watch_generation() - 1, &envrc, "change");
        handle_file_event(watch_generation(), &envrc, "change");

        // A hook that never reports leaves this to the harness timeout.
        let note = notes
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("the detached hooks report");
        assert_eq!(note, ("envrc changed".to_string(), false));
        let recorded = recorded_inputs(&inputs);
        assert_eq!(
            recorded.len(),
            1,
            "the stale event ran nothing: {recorded:?}"
        );
        assert_eq!(recorded[0]["hook_event_name"], "FileChanged");
        assert_eq!(recorded[0]["file_path"], envrc_path);
        assert_eq!(recorded[0]["event"], "change");
        let snapshot = file_changed_watcher_snapshot();
        assert_eq!(snapshot.dynamic_watch_paths, vec![extra.clone()]);
        assert_eq!(snapshot.watched_paths, vec![envrc_path, extra]);
    }

    /// CC `fileChangedWatcher.ts:67-78`, `:177-187`: the chokidar watch on the
    /// matcher's file in the cwd (`ignoreInitial`, `awaitWriteFinish`) turns
    /// a rewrite into a `change` whose hooks run and report, with the path
    /// as it was given; `dispose()` closes the watch and clears the state.
    #[test]
    fn the_watch_runs_the_hooks_on_a_change_until_disposed_like_official() {
        let _env = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _guard = TEST_LOCK.lock().unwrap();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        reset_file_changed_watcher_for_testing();
        let project = temp_project("watch");
        let envrc = project.0.join(".envrc");
        std::fs::write(&envrc, "A=0").unwrap();
        let inputs = project.0.join("hook-inputs.jsonl");
        capture_file_changed_hook(
            ".envrc",
            &recording_hook(&inputs, &serde_json::json!({"systemMessage": "seen"})),
        );
        let notes = channel_notifier();
        initialize_file_changed_watcher(&project.0.display().to_string());

        // A write before the watch is up goes unseen (`ignoreInitial`), so
        // the file is rewritten, a bounded number of times, until the hooks
        // report.
        let mut note = None;
        for attempt in 1..=10 {
            std::fs::write(&envrc, format!("A={attempt}")).unwrap();
            if let Ok(received) = notes.recv_timeout(std::time::Duration::from_secs(3)) {
                note = Some(received);
                break;
            }
        }
        assert_eq!(note, Some(("seen".to_string(), false)));
        let recorded = recorded_inputs(&inputs);
        assert_eq!(recorded[0]["event"], "change");
        assert_eq!(recorded[0]["file_path"], envrc.display().to_string());

        dispose_file_changed_watcher();
        let snapshot = file_changed_watcher_snapshot();
        assert!(!snapshot.initialized);
        assert!(!snapshot.has_env_hooks);
        assert!(snapshot.watched_paths.is_empty());
        assert!(snapshot.dynamic_watch_paths.is_empty());
        assert!(
            FILE_CHANGED_WATCHER_STATE
                .lock()
                .expect("file changed watcher poisoned")
                .watcher
                .is_none()
        );
    }

    #[tokio::test]
    async fn cwd_changed_updates_dynamic_paths_restarts_and_notifies() {
        let _guard = TEST_LOCK.lock().unwrap();
        // Without this the hook executor takes its untrusted-workspace early
        // return (env.rs:165-175) and every assertion below measures the skip
        // path instead of the hook.
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        reset_file_changed_watcher_for_testing();
        let config = config(serde_json::json!({
            "CwdChanged": [{"hooks": [{"type": "command", "command": "printf '{\"systemMessage\":\"cwd ok\",\"hookSpecificOutput\":{\"hookEventName\":\"CwdChanged\",\"watchPaths\":[\"/new/dyn.env\"]}}'", "timeout": 5}]}],
            "FileChanged": [{"matcher": ".env", "hooks": [{"type": "command", "command": "echo file"}]}]
        }));
        initialize_file_changed_watcher_with_config("/old", Some(&config));
        let notifications = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
        let notifications_for_cb = Arc::clone(&notifications);
        set_env_hook_notifier(Some(Arc::new(move |text, is_error| {
            notifications_for_cb
                .lock()
                .expect("notifications")
                .push((text, is_error));
        })));

        let result = on_cwd_changed_for_hooks_with_config(
            "/old",
            "/new",
            &config,
            &config,
            Value::Object(Map::new()),
            vec![],
        )
        .await;

        assert_eq!(result.watch_paths, vec!["/new/dyn.env"]);
        let snapshot = file_changed_watcher_snapshot();
        assert_eq!(snapshot.current_cwd, "/new");
        assert_eq!(snapshot.dynamic_watch_paths, vec!["/new/dyn.env"]);
        assert_eq!(snapshot.watched_paths, vec!["/new/.env", "/new/dyn.env"]);
        assert_eq!(
            notifications.lock().expect("notifications").as_slice(),
            &[("cwd ok".to_string(), false)]
        );
        reset_file_changed_watcher_for_testing();
    }

    #[tokio::test]
    async fn file_event_updates_dynamic_paths_and_reports_failed_output() {
        let _guard = TEST_LOCK.lock().unwrap();
        // Without this the hook executor takes its untrusted-workspace early
        // return (env.rs:165-175) and every assertion below measures the skip
        // path instead of the hook.
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        reset_file_changed_watcher_for_testing();
        let config = config(serde_json::json!({
            "FileChanged": [{"matcher": ".env", "hooks": [
                {"type": "command", "command": "printf '{\"hookSpecificOutput\":{\"hookEventName\":\"FileChanged\",\"watchPaths\":[\"/repo/next.env\"]}}'", "timeout": 5},
                {"type": "command", "command": "sh -c 'echo bad >&2; exit 1'", "timeout": 5}
            ]}]
        }));
        initialize_file_changed_watcher_with_config("/repo", Some(&config));
        let notifications = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
        let notifications_for_cb = Arc::clone(&notifications);
        set_env_hook_notifier(Some(Arc::new(move |text, is_error| {
            notifications_for_cb
                .lock()
                .expect("notifications")
                .push((text, is_error));
        })));

        let result = handle_file_event_with_config(
            "/repo/.env",
            "change",
            &config,
            Value::Object(Map::new()),
            vec![],
        )
        .await;

        assert_eq!(result.results.len(), 2);
        assert_eq!(
            file_changed_watcher_snapshot().dynamic_watch_paths,
            vec!["/repo/next.env"]
        );
        assert_eq!(
            notifications.lock().expect("notifications").as_slice(),
            &[("bad\n".to_string(), true)]
        );
        reset_file_changed_watcher_for_testing();
    }
}
