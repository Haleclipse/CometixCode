//! Maps to: CC `keybindings/loadUserBindings.ts`.
//!
//! The synchronous startup loader, merged default/user ordering, cached warning
//! snapshot, explicit reload path, and the chokidar watch on `keybindings.json`
//! (`utils/chokidar.rs`), whose events arrive on the watch's own thread.

use super::default_bindings::default_bindings;
use super::parser::parse_chord;
use super::types::{ContextName, ParsedBinding};
use super::validate::KeybindingWarning;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{LazyLock, RwLock};
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeybindingsLoadResult {
    pub bindings: Vec<ParsedBinding>,
    pub warnings: Vec<KeybindingWarning>,
}

static CACHED_RESULT: LazyLock<RwLock<Option<KeybindingsLoadResult>>> =
    LazyLock::new(|| RwLock::new(None));

type ChangeSubscribers = Vec<(
    u64,
    futures::channel::mpsc::UnboundedSender<KeybindingsLoadResult>,
)>;

/// Maps to: CC `keybindingsChanged = createSignal<[result]>()`
/// (loadUserBindings.ts:71): every mounted KeybindingSetup hears each reload.
static CHANGE_SUBSCRIBERS: LazyLock<std::sync::Mutex<ChangeSubscribers>> =
    LazyLock::new(|| std::sync::Mutex::new(Vec::new()));
static NEXT_SUBSCRIBER_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A live `subscribeToKeybindingChanges` registration; dropping it is CC's
/// returned `unsubscribe()` (KeybindingProviderSetup.tsx:213-216).
pub struct KeybindingChangeSubscription {
    id: u64,
}

impl Drop for KeybindingChangeSubscription {
    fn drop(&mut self) {
        CHANGE_SUBSCRIBERS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|(id, _)| *id != self.id);
    }
}

/// Maps to: CC `subscribeToKeybindingChanges` (loadUserBindings.ts:422).
/// Each reload arrives on the returned receiver.
pub fn subscribe_to_keybinding_changes() -> (
    KeybindingChangeSubscription,
    futures::channel::mpsc::UnboundedReceiver<KeybindingsLoadResult>,
) {
    let id = NEXT_SUBSCRIBER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (sender, receiver) = futures::channel::mpsc::unbounded();
    CHANGE_SUBSCRIBERS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push((id, sender));
    (KeybindingChangeSubscription { id }, receiver)
}

/// Maps to: CC `keybindingsChanged.emit(result)` (loadUserBindings.ts:436).
fn emit_keybinding_change(result: &KeybindingsLoadResult) {
    for (_, sender) in CHANGE_SUBSCRIBERS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
    {
        let _ = sender.unbounded_send(result.clone());
    }
}

/// Maps to: CC `FILE_STABILITY_THRESHOLD_MS` (loadUserBindings.ts:51).
const FILE_STABILITY_THRESHOLD: Duration = Duration::from_millis(500);
/// Maps to: CC `FILE_STABILITY_POLL_INTERVAL_MS` (loadUserBindings.ts:56).
const FILE_STABILITY_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// CC's module-level `watcher`, `initialized` and `disposed`
/// (loadUserBindings.ts:66-68).
#[derive(Default)]
struct WatcherState {
    watcher: Option<crate::utils::chokidar::FsWatcher>,
    initialized: bool,
    disposed: bool,
    /// Which watch the handlers belong to: CC's `close()` drops every
    /// listener at once, where a closed watch here may still run one call.
    generation: u64,
}

static WATCHER: LazyLock<std::sync::Mutex<WatcherState>> =
    LazyLock::new(|| std::sync::Mutex::new(WatcherState::default()));

fn watcher_state() -> std::sync::MutexGuard<'static, WatcherState> {
    WATCHER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Maps to: CC `initializeKeybindingWatcher()` (loadUserBindings.ts:353-404):
/// once per process, a chokidar watch on `keybindings.json` whose stable
/// writes reload the file and whose deletion restores the defaults, each
/// emitted to every `subscribe_to_keybinding_changes` subscriber. Nothing is
/// watched, and a later call tries again, when the config directory is not
/// there.
pub fn initialize_keybinding_watcher() {
    let mut state = watcher_state();
    if state.initialized || state.disposed {
        return;
    }
    if !is_keybinding_customization_enabled() {
        crate::utils::debug::log_for_debugging(
            "[keybindings] Skipping file watcher - user customization disabled",
        );
        return;
    }
    let user_path = get_keybindings_path();
    let watch_dir = user_path
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_default();
    match std::fs::metadata(&watch_dir) {
        Ok(stats) if stats.is_dir() => {}
        Ok(_) => {
            crate::utils::debug::log_for_debugging(&format!(
                "[keybindings] Not watching: {} is not a directory",
                watch_dir.display()
            ));
            return;
        }
        Err(_) => {
            crate::utils::debug::log_for_debugging(&format!(
                "[keybindings] Not watching: {} does not exist",
                watch_dir.display()
            ));
            return;
        }
    }
    state.initialized = true;
    state.generation += 1;
    let generation = state.generation;
    crate::utils::debug::log_for_debugging(&format!(
        "[keybindings] Watching for changes to {}",
        user_path.display()
    ));
    state.watcher = Some(crate::utils::chokidar::watch(
        vec![user_path],
        crate::utils::chokidar::WatchOptions {
            ignore_initial: true,
            await_write_finish: Some(crate::utils::chokidar::AwaitWriteFinish {
                stability_threshold: FILE_STABILITY_THRESHOLD,
                poll_interval: FILE_STABILITY_POLL_INTERVAL,
            }),
            ignore_permission_errors: true,
            use_polling: false,
            atomic: true,
            ..crate::utils::chokidar::WatchOptions::default()
        },
        move |event| match event {
            crate::utils::chokidar::WatchEvent::Add(path)
            | crate::utils::chokidar::WatchEvent::Change(path) => handle_change(generation, &path),
            crate::utils::chokidar::WatchEvent::Unlink(path) => handle_delete(generation, &path),
            // No CC listener for `error`, which its `EventEmitter` throws.
            crate::utils::chokidar::WatchEvent::Error(error) => {
                crate::utils::debug::log_for_debugging(&format!(
                    "[keybindings] Watcher error: {error}"
                ))
            }
            // CC listens to no `ready`; a test waits on it before it writes.
            crate::utils::chokidar::WatchEvent::Ready => {
                #[cfg(test)]
                signal_watcher_ready_for_testing(generation);
            }
            crate::utils::chokidar::WatchEvent::AddDir(_)
            | crate::utils::chokidar::WatchEvent::UnlinkDir(_) => {}
        },
    ));
    drop(state);
    let _ =
        crate::utils::cleanup_registry::register_cleanup(|| async { dispose_keybinding_watcher() });
}

/// Maps to: CC `disposeKeybindingWatcher()` (loadUserBindings.ts:409-416):
/// the watch closes and every subscriber goes.
pub fn dispose_keybinding_watcher() {
    let watcher = {
        let mut state = watcher_state();
        state.disposed = true;
        state.watcher.take()
    };
    drop(watcher);
    CHANGE_SUBSCRIBERS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
}

/// Whether a handler of watch `generation` still speaks for the loader: not
/// after `dispose`, nor once a reset or a later watch has replaced it.
fn is_current_watch(generation: u64) -> bool {
    let state = watcher_state();
    state.generation == generation && !state.disposed
}

/// Maps to: CC `handleChange` (loadUserBindings.ts:424-437): `loadKeybindings()`
/// refills the cache, and the result goes to every subscriber.
fn handle_change(generation: u64, path: &std::path::Path) {
    if !is_current_watch(generation) {
        return;
    }
    crate::utils::debug::log_for_debugging(&format!(
        "[keybindings] Detected change to {}",
        path.display()
    ));
    emit_keybinding_change(&reload_keybindings_sync_with_warnings());
}

/// Maps to: CC `handleDelete` (loadUserBindings.ts:439-448): the defaults,
/// without warnings, cached and emitted.
fn handle_delete(generation: u64, path: &std::path::Path) {
    if !is_current_watch(generation) {
        return;
    }
    crate::utils::debug::log_for_debugging(&format!(
        "[keybindings] Detected deletion of {}",
        path.display()
    ));
    let result = KeybindingsLoadResult {
        bindings: default_bindings(),
        warnings: Vec::new(),
    };
    *CACHED_RESULT
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(result.clone());
    emit_keybinding_change(&result);
}

/// Maps to: CC `isKeybindingCustomizationEnabled()`.
pub fn is_keybinding_customization_enabled() -> bool {
    crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::KeybindingCustomization,
    )
}

/// Maps to: CC `getKeybindingsPath()`.
pub fn get_keybindings_path() -> PathBuf {
    crate::utils::env_utils::get_claude_config_home_dir().join("keybindings.json")
}

fn parse_error(
    message: impl Into<String>,
    suggestion: Option<impl Into<String>>,
) -> Vec<KeybindingWarning> {
    vec![KeybindingWarning::error(message, suggestion)]
}

fn parse_user_bindings(
    content: &str,
) -> Result<(Vec<ParsedBinding>, Vec<KeybindingWarning>), Vec<KeybindingWarning>> {
    let parsed = serde_json::from_str::<Value>(content).map_err(|error| {
        parse_error(
            format!("Failed to parse keybindings.json: {error}"),
            None::<String>,
        )
    })?;
    let Some(blocks) = parsed.get("bindings") else {
        return Err(parse_error(
            "keybindings.json must have a \"bindings\" array",
            Some("Use format: { \"bindings\": [ ... ] }"),
        ));
    };
    let Some(blocks) = blocks.as_array() else {
        return Err(parse_error(
            "\"bindings\" must be an array",
            Some("Set \"bindings\" to an array of keybinding blocks"),
        ));
    };

    let validation_warnings = super::validate::validate_user_bindings(content, blocks);
    let mut parsed_bindings = Vec::new();
    for block in blocks {
        let Some(context) = block.get("context").and_then(Value::as_str) else {
            return Err(parse_error(
                "keybindings.json contains invalid block structure",
                Some("Each block must have \"context\" (string) and \"bindings\" (object)"),
            ));
        };
        let Some(bindings) = block.get("bindings").and_then(Value::as_object) else {
            return Err(parse_error(
                "keybindings.json contains invalid block structure",
                Some("Each block must have \"context\" (string) and \"bindings\" (object)"),
            ));
        };
        for (keys, action) in bindings {
            let action = match action {
                Value::String(action) => Some(action.clone()),
                Value::Null => None,
                // CC validation reports this binding and preserves the other
                // structurally valid entries in the same file.
                _ => continue,
            };
            parsed_bindings.push(ParsedBinding {
                chord: parse_chord(keys),
                action,
                context: ContextName::from_official_str(context),
            });
        }
    }
    Ok((parsed_bindings, validation_warnings))
}

fn load_uncached(report_io_or_json_errors: bool) -> KeybindingsLoadResult {
    let defaults = default_bindings();
    if !is_keybinding_customization_enabled() {
        return KeybindingsLoadResult {
            bindings: defaults,
            warnings: Vec::new(),
        };
    }
    let path = get_keybindings_path();
    let content = match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return KeybindingsLoadResult {
                bindings: defaults,
                warnings: Vec::new(),
            };
        }
        Err(error) => {
            return KeybindingsLoadResult {
                bindings: defaults,
                warnings: if report_io_or_json_errors {
                    parse_error(
                        format!("Failed to parse keybindings.json: {error}"),
                        None::<String>,
                    )
                } else {
                    Vec::new()
                },
            };
        }
    };
    match parse_user_bindings(&content) {
        Ok((user, warnings)) => {
            let mut bindings = defaults;
            bindings.extend(user);
            KeybindingsLoadResult { bindings, warnings }
        }
        Err(warnings) => KeybindingsLoadResult {
            bindings: defaults,
            warnings: if !report_io_or_json_errors
                && warnings.iter().any(|warning| {
                    warning
                        .message
                        .starts_with("Failed to parse keybindings.json:")
                }) {
                Vec::new()
            } else {
                warnings
            },
        },
    }
}

/// Maps to: CC `loadKeybindingsSyncWithWarnings()`.
pub fn load_keybindings_sync_with_warnings() -> KeybindingsLoadResult {
    if let Some(cached) = CACHED_RESULT
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
    {
        return cached;
    }
    let result = load_uncached(false);
    *CACHED_RESULT
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(result.clone());
    result
}

pub fn load_keybindings_sync() -> Vec<ParsedBinding> {
    load_keybindings_sync_with_warnings().bindings
}

/// Maps to: CC `loadKeybindings()` (loadUserBindings.ts:133-237), the
/// watcher's reload: read errors and invalid JSON become warnings, and the
/// cache is refilled.
pub fn reload_keybindings_sync_with_warnings() -> KeybindingsLoadResult {
    let result = load_uncached(true);
    *CACHED_RESULT
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(result.clone());
    result
}

pub fn get_cached_keybinding_warnings() -> Vec<KeybindingWarning> {
    CACHED_RESULT
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .map(|result| result.warnings.clone())
        .unwrap_or_default()
}

/// Emits a reload as the watcher would, without touching the disk.
#[cfg(test)]
pub fn emit_keybinding_change_for_testing(result: KeybindingsLoadResult) {
    emit_keybinding_change(&result);
}

/// How many `subscribe_to_keybinding_changes` registrations are live.
#[cfg(test)]
pub fn keybinding_change_subscriber_count_for_testing() -> usize {
    CHANGE_SUBSCRIBERS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .len()
}

/// Seeds the loader cache the way a `keybindings.json` would, for tests that
/// mount a `KeybindingSetup` (which reads this cache) with custom bindings.
#[cfg(test)]
pub fn set_cached_keybindings_for_testing(bindings: Vec<ParsedBinding>) {
    *CACHED_RESULT
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(KeybindingsLoadResult {
        bindings,
        warnings: Vec::new(),
    });
}

/// The last watch generation whose `ready` came, for a test to wait on.
#[cfg(test)]
static WATCHER_READY: LazyLock<(std::sync::Mutex<u64>, std::sync::Condvar)> =
    LazyLock::new(|| (std::sync::Mutex::new(0), std::sync::Condvar::new()));

#[cfg(test)]
fn signal_watcher_ready_for_testing(generation: u64) {
    let (ready, changed) = &*WATCHER_READY;
    *ready
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = generation;
    changed.notify_all();
}

/// Waits until the current watch has its OS watch in place, so a write made
/// after it is seen. A watch that never gets ready leaves the test to the
/// harness timeout.
#[cfg(test)]
pub fn wait_for_keybinding_watcher_ready_for_testing() {
    let generation = watcher_state().generation;
    let (ready, changed) = &*WATCHER_READY;
    let mut current = ready
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    while *current != generation {
        current = changed
            .wait(current)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
}

/// Maps to: CC `resetKeybindingLoaderForTesting()` (loadUserBindings.ts:461-472):
/// the cache, the watch and its flags, and the subscribers.
#[cfg(test)]
pub fn reset_keybinding_loader_for_testing() {
    *CACHED_RESULT
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    let watcher = {
        let mut state = watcher_state();
        state.initialized = false;
        state.disposed = false;
        state.generation += 1;
        state.watcher.take()
    };
    drop(watcher);
    CHANGE_SUBSCRIBERS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybindings::parser::parse_keystroke;
    use crate::keybindings::resolver::resolve_key_with_chord_state;
    use crate::keybindings::types::ChordResolveResult;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
    use std::collections::HashSet;

    struct RestoreConfigDir {
        value: Option<EnvVarGuard>,
        root: PathBuf,
    }

    impl Drop for RestoreConfigDir {
        fn drop(&mut self) {
            drop(self.value.take());
            reset_keybinding_loader_for_testing();
            crate::utils::config::clear_global_config_cache_for_testing();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn user_bindings_append_after_defaults_and_override_last_wins() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-keybindings-loader-{}",
            uuid::Uuid::new_v4()
        ));
        let _restore = RestoreConfigDir {
            value: Some(EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root)),
            root: root.clone(),
        };
        crate::utils::config::clear_global_config_cache_for_testing();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("keybindings.json"),
            r#"{"bindings":[{"context":"Chat","bindings":{"enter":"chat:cancel"}}]}"#,
        )
        .unwrap();
        reset_keybinding_loader_for_testing();

        let result = load_keybindings_sync_with_warnings();
        assert!(result.warnings.is_empty());
        let contexts = HashSet::from([ContextName::Global, ContextName::Chat]);
        assert_eq!(
            resolve_key_with_chord_state(
                Some(&parse_keystroke("enter")),
                false,
                &contexts,
                &result.bindings,
                None,
            ),
            ChordResolveResult::Match {
                action: "chat:cancel".to_string()
            }
        );
    }

    #[test]
    fn watcher_reloads_after_stable_write_without_retained_frame_io() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-keybindings-watcher-{}",
            uuid::Uuid::new_v4()
        ));
        let _restore = RestoreConfigDir {
            value: Some(EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root)),
            root: root.clone(),
        };
        crate::utils::config::clear_global_config_cache_for_testing();
        std::fs::create_dir_all(&root).unwrap();
        reset_keybinding_loader_for_testing();

        // CC: the watcher emits to every `subscribeToKeybindingChanges`
        // subscriber (loadUserBindings.ts:424-437).
        let (_subscription, mut changes) = subscribe_to_keybinding_changes();
        // Each change comes once the write has been stable for 500 ms
        // (product time, CC loadUserBindings.ts:51,390); one that never comes
        // leaves the test to the harness timeout.
        let mut next_change = |what: &str| -> KeybindingsLoadResult {
            eprintln!("keybindings watcher: waiting until {what}");
            futures::executor::block_on(futures::StreamExt::next(&mut changes))
                .unwrap_or_else(|| panic!("the change subscription ended before {what}"))
        };
        initialize_keybinding_watcher();
        assert!(
            watcher_state().initialized,
            "existing config directory should be watched"
        );
        // The watch is set up on its own thread; a write before it is in
        // would be missed, or taken as initial and ignored.
        wait_for_keybinding_watcher_ready_for_testing();
        std::fs::write(
            root.join("keybindings.json"),
            r#"{"bindings":[{"context":"Chat","bindings":{"enter":"chat:cancel"}}]}"#,
        )
        .unwrap();

        let result = next_change("stable write should trigger reload");
        assert!(result.bindings.iter().any(|binding| {
            binding.context == ContextName::Chat
                && binding.action.as_deref() == Some("chat:cancel")
                && binding.chord == parse_chord("enter")
        }));

        std::fs::remove_file(root.join("keybindings.json")).unwrap();
        let deleted = next_change("stable deletion should restore defaults");
        assert!(!deleted.bindings.iter().any(|binding| {
            binding.context == ContextName::Chat
                && binding.action.as_deref() == Some("chat:cancel")
                && binding.chord == parse_chord("enter")
        }));
        assert!(deleted.warnings.is_empty());
    }
}
