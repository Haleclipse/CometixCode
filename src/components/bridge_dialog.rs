//! Maps to: CC `components/BridgeDialog.tsx`.
//!
//! The dialog reads its AppState fields itself, registers its overlay, takes
//! the repository from the original cwd and the branch on mount, and on `d`
//! makes CC's writes before closing. Not ported: QR generation
//! (`qrcode.toString`, `:61-73`) — `qr_text` takes a QR a caller already has,
//! and with none (as in production) space toggles nothing visible.

use crate::bridge::bridge_status_util::{
    BridgeStatusColor, FAILED_FOOTER_TEXT, bridge_error_present, build_active_footer_text,
    build_idle_footer_text, get_bridge_status,
};
use crate::components::design_system::dialog::Dialog;
use crate::constants::figures::{BRIDGE_FAILED_INDICATOR, BRIDGE_READY_INDICATOR};
use crate::state::app_state::{use_app_state, use_set_app_state};
use crate::state::store::{AppStore, UpdateDecision};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// Maps to: CC `components/BridgeDialog.tsx:25-27` `Props`.
#[derive(Default, Props)]
pub struct BridgeDialogProps<'a> {
    pub on_done: HandlerMut<'a, ()>,
    /// The UTF-8 QR of the display URL, which CC computes with
    /// `qrcode.toString` (`:61-73`, not ported).
    pub qr_text: Option<String>,
}

/// Maps to: CC `components/BridgeDialog.tsx:114-119` context suffix.
pub fn bridge_context_suffix(repo_name: &str, branch_name: &str) -> String {
    let mut parts = Vec::new();
    if !repo_name.is_empty() {
        parts.push(repo_name);
    }
    if !branch_name.is_empty() {
        parts.push(branch_name);
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" \u{00b7} {}", parts.join(" \u{00b7} "))
    }
}

/// Maps to: CC `components/BridgeDialog.tsx:58` `displayUrl`; an empty URL
/// is falsy where CC reads it.
pub fn bridge_display_url(
    session_active: bool,
    session_url: Option<&str>,
    connect_url: Option<&str>,
) -> Option<String> {
    let url = if session_active {
        session_url
    } else {
        connect_url
    };
    url.filter(|url| !url.is_empty()).map(ToOwned::to_owned)
}

/// Maps to: CC `components/BridgeDialog.tsx:121-128` `footerText`.
pub fn bridge_footer_text(
    error: Option<&str>,
    display_url: Option<&str>,
    session_active: bool,
) -> Option<String> {
    if bridge_error_present(error) {
        return Some(FAILED_FOOTER_TEXT.to_string());
    }
    display_url.map(|url| {
        if session_active {
            build_active_footer_text(url)
        } else {
            build_idle_footer_text(url)
        }
    })
}

fn bridge_status_color_to_theme(color: BridgeStatusColor, theme: &Theme) -> Color {
    match color {
        BridgeStatusColor::Error => theme.error,
        BridgeStatusColor::Warning => theme.warning,
        BridgeStatusColor::Success => theme.success,
    }
}

fn non_empty_qr_lines(qr_text: &str) -> Vec<String> {
    qr_text
        .split('\n')
        .filter(|line| !line.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// A non-empty value, for CC's `{value && …}`.
fn truthy(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.is_empty())
}

/// Maps to: CC `components/BridgeDialog.tsx:29-160` `BridgeDialog`.
#[component]
pub fn BridgeDialog<'a>(
    props: &mut BridgeDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // `:30` `useRegisterOverlay('bridge-dialog')`.
    let overlay_store = hooks
        .try_use_context::<AppStore>()
        .map(|store| store.clone());
    let _overlay = hooks.use_state(move || {
        overlay_store.map(|store| {
            crate::context::overlay_context::OverlayRegistration::register(store, "bridge-dialog")
        })
    });

    // `:32-42`.
    let connected = use_app_state(&mut hooks, |state| state.repl_bridge_connected);
    let session_active = use_app_state(&mut hooks, |state| state.repl_bridge_session_active);
    let reconnecting = use_app_state(&mut hooks, |state| state.repl_bridge_reconnecting);
    let connect_url = use_app_state(&mut hooks, |state| state.repl_bridge_connect_url.clone());
    let session_url = use_app_state(&mut hooks, |state| state.repl_bridge_session_url.clone());
    let error = use_app_state(&mut hooks, |state| state.repl_bridge_error.clone());
    let explicit = use_app_state(&mut hooks, |state| state.repl_bridge_explicit);
    let environment_id =
        use_app_state(&mut hooks, |state| state.repl_bridge_environment_id.clone());
    let session_id = use_app_state(&mut hooks, |state| state.repl_bridge_session_id.clone());
    let verbose = use_app_state(&mut hooks, |state| state.verbose);
    let set_app_state = use_set_app_state(&mut hooks);

    // `:44-46`.
    let mut show_qr = hooks.use_state(|| false);
    let mut branch_name = hooks.use_state(String::new);

    // `:48`.
    let repo_name = crate::bootstrap::state::get_original_cwd()
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();

    // `:51-55`: the branch on mount. `getBranch` reads files on its first
    // call, so it runs off the render thread (as `LogSelector`'s).
    let branch_receiver = hooks.use_const(|| {
        let (sender, receiver) = async_channel::bounded(1);
        let _ = std::thread::Builder::new()
            .name("bridge-dialog-branch".to_string())
            .spawn(move || {
                let _ = sender.send_blocking(crate::utils::git::get_branch());
            });
        std::sync::Arc::new(receiver)
    });
    hooks.use_future(async move {
        if let Ok(branch) = branch_receiver.recv().await {
            branch_name.set(branch);
        }
    });

    // `:58`.
    let display_url = bridge_display_url(
        session_active,
        session_url.as_deref(),
        connect_url.as_deref(),
    );

    let theme = hooks.use_context::<Theme>();
    let mut pending_done = hooks.use_state(|| false);
    let runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    // `:75-83`.
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        runtime.clone(),
        "confirm:yes",
        crate::keybindings::types::ContextName::Confirmation,
        || true,
        move || {
            pending_done.set(true);
            true
        },
    );
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        runtime,
        "confirm:toggle",
        crate::keybindings::types::ContextName::Confirmation,
        || true,
        move || {
            show_qr.set(!show_qr.get());
            true
        },
    );

    // `:85-103`: the raw `d` key.
    hooks.use_propagated_terminal_events(move |event| {
        let TerminalEvent::Key(KeyEvent { code, kind, .. }) = event.event() else {
            return;
        };
        if *kind == KeyEventKind::Release || code != &KeyCode::Char('d') {
            return;
        }
        // `:87-96`: persist the opt-out only for a CLI-flag or
        // command-activated bridge.
        if explicit {
            let _ = crate::utils::config::save_global_config(|current| {
                if current.remote_control_at_startup != Some(false) {
                    current.remote_control_at_startup = Some(false);
                }
            });
        }
        // `:97-100`. CC's `useReplBridge` then clears the connection flags
        // (`useReplBridge.tsx:781-813`); it is not ported, so they stay.
        set_app_state.set_state(|prev| {
            if !prev.repl_bridge_enabled {
                return UpdateDecision::Same(());
            }
            let mut next = (**prev).clone();
            next.repl_bridge_enabled = false;
            UpdateDecision::Replace {
                next: std::sync::Arc::new(next),
                result: (),
            }
        });
        // `:101`.
        let mut pending_done = pending_done;
        pending_done.set(true);
        event.stop_propagation();
    });

    if pending_done.get() {
        pending_done.set(false);
        (props.on_done)(());
    }

    // `:105-111`.
    let status = get_bridge_status(error.as_deref(), connected, session_active, reconnecting);
    let has_error = bridge_error_present(error.as_deref());
    let indicator = if has_error {
        BRIDGE_FAILED_INDICATOR
    } else {
        BRIDGE_READY_INDICATOR
    };
    let status_text = format!("{indicator} {}", status.label);
    let status_color = bridge_status_color_to_theme(status.color, &theme);
    let qr_lines = match (&props.qr_text, show_qr.get() && display_url.is_some()) {
        (Some(qr_text), true) => non_empty_qr_lines(qr_text),
        _ => Vec::new(),
    };
    let context_suffix = bridge_context_suffix(&repo_name, &branch_name.read());
    let footer_text = bridge_footer_text(error.as_deref(), display_url.as_deref(), session_active);
    let environment_id = verbose.then(|| truthy(environment_id)).flatten();
    let session_id = verbose.then(|| truthy(session_id)).flatten();

    // `:130-159`.
    element! {
        Dialog(
            title: "Remote Control".to_string(),
            hide_input_guide: true,
            on_cancel: move |_| pending_done.set(true),
        ) {
            View(flex_direction: FlexDirection::Column, gap: 1u32) {
                View(flex_direction: FlexDirection::Column) {
                    View(flex_direction: FlexDirection::Row) {
                        Text(content: status_text, color: status_color, wrap: TextWrap::NoWrap)
                        Text(content: context_suffix, dim: true, wrap: TextWrap::NoWrap)
                    }
                    #(truthy(error).map(|error| element! {
                        Text(content: error, color: theme.error, wrap: TextWrap::NoWrap)
                    }))
                    #(environment_id.map(|environment_id| element! {
                        Text(content: format!("Environment: {environment_id}"), dim: true, wrap: TextWrap::NoWrap)
                    }))
                    #(session_id.map(|session_id| element! {
                        Text(content: format!("Session: {session_id}"), dim: true, wrap: TextWrap::NoWrap)
                    }))
                }
                #(if !qr_lines.is_empty() {
                    Some(element! {
                        View(flex_direction: FlexDirection::Column) {
                            #(qr_lines.into_iter().map(|line| element! {
                                Text(content: line, wrap: TextWrap::NoWrap)
                            }).collect::<Vec<_>>())
                        }
                    })
                } else {
                    None
                })
                #(footer_text.map(|footer_text| element! {
                    Text(content: footer_text, dim: true, wrap: TextWrap::NoWrap)
                }))
                Text(
                    content: "d to disconnect · space for QR code · Enter/Esc to close".to_string(),
                    dim: true,
                    wrap: TextWrap::NoWrap,
                )
            }
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::app_state_store::AppState;
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;
    use std::sync::{Arc, Mutex};

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn active_state() -> AppState {
        let mut state = AppState::default();
        state.repl_bridge_enabled = true;
        state.repl_bridge_connected = true;
        state.repl_bridge_session_active = true;
        state.repl_bridge_connect_url = Some("https://claude.ai/code?bridge=env_123".to_string());
        state.repl_bridge_session_url =
            Some("https://claude.ai/code/session_abc?bridge=env_123".to_string());
        state.repl_bridge_explicit = true;
        state.repl_bridge_environment_id = Some("env_123".to_string());
        state.repl_bridge_session_id = Some("session_abc".to_string());
        state.verbose = true;
        state
    }

    /// The dialog under the providers it reads: keybindings, the theme and
    /// `store`.
    fn mounted(
        store: AppStore,
        qr_text: Option<String>,
        dones: Arc<Mutex<usize>>,
    ) -> AnyElement<'static> {
        element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
            )) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store),
                        children: crate::state::app_state::ProviderChildren::new(move || {
                            let dones = Arc::clone(&dones);
                            let qr_text = qr_text.clone();
                            element! {
                                BridgeDialog(
                                    qr_text,
                                    on_done: move |_| *dones.lock().expect("dones") += 1,
                                )
                            }
                            .into_any()
                        }),
                    )
                }
            }
        }
        .into_any()
    }

    fn last_frame(store: AppStore, qr_text: Option<String>, keys: Vec<TerminalEvent>) -> String {
        let played = play_keys(
            mounted(store, qr_text, Arc::new(Mutex::new(0))),
            (160, 24),
            KeyBatch::all_at_once(keys),
        );
        played.settled.last().expect("a frame").to_string()
    }

    fn repo_name() -> String {
        crate::bootstrap::state::get_original_cwd()
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// CC `:32-42`, `:105-159`: the dialog reads AppState itself — status,
    /// the repository (`basename(getOriginalCwd())`), the verbose ids, the
    /// active footer and the shortcuts.
    #[test]
    fn bridge_dialog_renders_active_verbose_status_footer_and_shortcuts() {
        let store = AppStore::new(active_state(), None);
        let text = last_frame(store, None, Vec::new());
        assert!(text.contains("Remote Control"), "canvas=\n{text}");
        assert!(
            text.contains("·✔︎· Remote Control active"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains(&format!("· {}", repo_name())),
            "canvas=\n{text}"
        );
        assert!(text.contains("Environment: env_123"), "canvas=\n{text}");
        assert!(text.contains("Session: session_abc"), "canvas=\n{text}");
        assert!(
            text.contains("Continue coding in the Claude app or https://claude.ai/code/session_abc?bridge=env_123"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("d to disconnect · space for QR code · Enter/Esc to close"),
            "canvas=\n{text}"
        );
    }

    #[test]
    fn bridge_dialog_renders_failed_status_and_error_footer() {
        let mut state = AppState::default();
        state.repl_bridge_error = Some("bridge transport failed".to_string());
        let text = last_frame(AppStore::new(state, None), None, Vec::new());
        assert!(text.contains("× Remote Control failed"), "canvas=\n{text}");
        assert!(text.contains("bridge transport failed"), "canvas=\n{text}");
        assert!(
            text.contains("Something went wrong, please try again"),
            "canvas=\n{text}"
        );
    }

    /// CC `:44`, `:78-80`, `:146-152`: space shows the QR of the display URL.
    #[test]
    fn bridge_dialog_renders_idle_footer_and_the_qr_on_space() {
        let mut state = AppState::default();
        state.repl_bridge_connect_url = Some("https://claude.ai/code?bridge=env_123".to_string());
        let text = last_frame(
            AppStore::new(state, None),
            Some("██\n  \n▀▀".to_string()),
            vec![key(KeyCode::Char(' '))],
        );
        assert!(
            text.contains("Remote Control connecting…"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains(
                "Code everywhere with the Claude app or https://claude.ai/code?bridge=env_123"
            ),
            "canvas=\n{text}"
        );
        assert!(text.contains("██"), "canvas=\n{text}");
        assert!(text.contains("▀▀"), "canvas=\n{text}");
    }

    #[test]
    fn bridge_dialog_helpers_match_official_context_and_display_url_branches() {
        assert_eq!(bridge_context_suffix("", ""), "");
        assert_eq!(bridge_context_suffix("repo", ""), " · repo");
        assert_eq!(bridge_context_suffix("repo", "main"), " · repo · main");
        assert_eq!(bridge_context_suffix("", "main"), " · main");

        let session = Some("https://claude.ai/code/session_abc?bridge=env_123");
        let connect = Some("https://claude.ai/code?bridge=env_123");
        assert_eq!(
            bridge_display_url(true, session, connect).as_deref(),
            session
        );
        assert_eq!(
            bridge_display_url(false, session, connect).as_deref(),
            connect
        );
        // An empty URL is falsy (`:62`, `:124`).
        assert_eq!(bridge_display_url(false, session, Some("")), None);
        assert_eq!(bridge_footer_text(None, None, false), None);
        assert_eq!(
            bridge_footer_text(Some("x"), None, false).as_deref(),
            Some(FAILED_FOOTER_TEXT)
        );
    }

    #[test]
    fn bridge_dialog_enter_and_escape_close_via_on_done() {
        for code in [KeyCode::Enter, KeyCode::Esc] {
            let dones = Arc::new(Mutex::new(0usize));
            let store = AppStore::new(active_state(), None);
            play_keys(
                mounted(store, None, Arc::clone(&dones)),
                (120, 24),
                KeyBatch::all_at_once(vec![key(code)]),
            );
            assert_eq!(*dones.lock().expect("dones"), 1);
        }
    }

    /// `d` in a config home of its own with writes on: the global config
    /// file afterwards, if any.
    fn disconnect_with_writes(explicit: bool) -> (AppStore, Option<serde_json::Value>) {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _config_home = crate::utils::test_env::IsolatedModelOptions::new(serde_json::json!({}));
        crate::utils::config::set_test_global_config(None);
        crate::utils::config::clear_global_config_cache_for_testing();
        let _writes = crate::utils::test_env::EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let mut state = active_state();
        state.repl_bridge_explicit = explicit;
        let store = AppStore::new(state, None);
        play_keys(
            mounted(store.clone(), None, Arc::new(Mutex::new(0))),
            (120, 24),
            KeyBatch::all_at_once(vec![key(KeyCode::Char('d'))]),
        );
        let path = crate::utils::env::get_global_claude_file();
        let written = path.exists().then(|| {
            serde_json::from_str(&std::fs::read_to_string(&path).expect("config"))
                .expect("config JSON")
        });
        crate::utils::config::clear_global_config_cache_for_testing();
        (store, written)
    }

    /// CC `:85-103`: `d` turns `replBridgeEnabled` off and closes.
    #[test]
    fn bridge_dialog_disconnect_turns_the_bridge_off_and_closes() {
        let dones = Arc::new(Mutex::new(0usize));
        let store = AppStore::new(active_state(), None);
        play_keys(
            mounted(store.clone(), None, Arc::clone(&dones)),
            (120, 24),
            KeyBatch::all_at_once(vec![key(KeyCode::Char('d'))]),
        );
        assert!(!store.get().repl_bridge_enabled);
        assert_eq!(*dones.lock().expect("dones"), 1);
    }

    /// CC `:87-96`: only a CLI-flag or command-activated bridge persists the
    /// opt-out; a config-driven one disconnects for the session alone.
    #[test]
    fn bridge_dialog_disconnect_persists_the_opt_out_only_when_explicit() {
        let (store, written) = disconnect_with_writes(true);
        assert!(!store.get().repl_bridge_enabled);
        assert_eq!(
            written
                .as_ref()
                .and_then(|config| config.get("remoteControlAtStartup")),
            Some(&serde_json::json!(false)),
            "{written:?}"
        );

        let (store, written) = disconnect_with_writes(false);
        assert!(!store.get().repl_bridge_enabled);
        assert_eq!(written, None, "a session-only disconnect writes nothing");
    }

    /// The dialog over `store`, with [`OverlayProbe`] below it if asked, laid
    /// out as the terminal's root is, for a hand-written frame loop.
    fn dialog_over(store: AppStore, with_overlay_probe: bool) -> AnyElement<'static> {
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store),
                    children: crate::state::app_state::ProviderChildren::new(move || {
                        element! {
                            View(flex_direction: FlexDirection::Column, width: 100pct) {
                                View(width: 100pct) {
                                    BridgeDialog
                                }
                                #(with_overlay_probe.then(|| element! { OverlayProbe }))
                            }
                        }
                        .into_any()
                    }),
                )
            }
        }
        .into_any()
    }

    /// Reads frames until one contains `text`.
    async fn frame_with<S>(frames: &mut S, text: &str) -> String
    where
        S: futures::Stream<Item = Canvas> + Unpin,
    {
        use futures::StreamExt as _;
        eprintln!("waiting for a frame with {text:?}");
        loop {
            let frame = frames.next().await.expect("the dialog ended").to_string();
            if frame.contains(text) {
                return frame;
            }
        }
    }

    /// CC `:51-55`: the branch, read on mount, joins the repository in the
    /// context suffix.
    #[test]
    fn bridge_dialog_shows_the_branch_read_on_mount() {
        let expected = format!(" · {} · {}", repo_name(), crate::utils::git::get_branch());
        futures::executor::block_on(async {
            let (_keys, events) = async_channel::unbounded::<TerminalEvent>();
            let mut app = dialog_over(AppStore::new(active_state(), None), false);
            let mut frames = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(160, 24),
            ));
            frame_with(&mut frames, &expected).await;
        });
    }

    /// CC `:32-42`: the dialog follows the store after it mounted.
    #[test]
    fn bridge_dialog_follows_store_changes() {
        futures::executor::block_on(async {
            let store = AppStore::new(active_state(), None);
            let (_keys, events) = async_channel::unbounded::<TerminalEvent>();
            let mut app = dialog_over(store.clone(), false);
            let mut frames = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(160, 24),
            ));
            frame_with(&mut frames, "Remote Control active").await;
            store.set_state(|prev| {
                let mut next = (**prev).clone();
                next.repl_bridge_error = Some("bridge transport failed".to_string());
                UpdateDecision::Replace {
                    next: std::sync::Arc::new(next),
                    result: (),
                }
            });
            frame_with(&mut frames, "× Remote Control failed").await;
        });
    }

    /// Draws the registered overlays.
    #[component]
    fn OverlayProbe(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let overlays = use_app_state(&mut hooks, |state| {
            state
                .active_overlays
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(",")
        });
        element! { Text(content: format!("overlays=[{overlays}]")) }
    }

    /// CC `:30`: the dialog is an overlay while it is mounted.
    #[test]
    fn bridge_dialog_registers_its_overlay() {
        futures::executor::block_on(async {
            let (_keys, events) = async_channel::unbounded::<TerminalEvent>();
            let mut app = dialog_over(AppStore::new(active_state(), None), true);
            let mut frames = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(160, 24),
            ));
            frame_with(&mut frames, "overlays=[bridge-dialog]").await;
        });
    }
}
