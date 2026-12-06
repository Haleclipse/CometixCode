//! Maps to: CC `components/RemoteCallout.tsx`.
//!
//! The first-time Remote Control dialog: it marks itself seen on mount and
//! reports the selection, as CC's does. Its gate,
//! `shouldShowRemoteCallout`, is called only by `/remote-control`
//! (`commands/bridge/bridge.tsx:86`), not ported.

use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectOptionData, UseSelectInputOptions, UseSelectStateProps,
    use_select_input, use_select_state,
};
use crate::components::permissions::permission_dialog::PermissionDialog;
use iocraft::prelude::*;

/// Maps to CC `RemoteCallout.tsx:79-86` `shouldShowRemoteCallout()`.
pub fn should_show_remote_callout() -> bool {
    let config = crate::utils::config::load_global_config();
    if config.remote_dialog_seen == Some(true) {
        return false;
    }
    if !crate::bridge::bridge_enabled::is_bridge_enabled() {
        return false;
    }
    let tokens = crate::utils::auth::get_claude_ai_oauth_tokens();
    if !tokens.is_some_and(|tokens| !tokens.access_token.is_empty()) {
        return false;
    }
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteCalloutSelection {
    Enable,
    Dismiss,
}

impl RemoteCalloutSelection {
    fn value(self) -> &'static str {
        match self {
            Self::Enable => "enable",
            Self::Dismiss => "dismiss",
        }
    }
}

fn selection_from_value(value: &str) -> RemoteCalloutSelection {
    match value {
        "enable" => RemoteCalloutSelection::Enable,
        _ => RemoteCalloutSelection::Dismiss,
    }
}

/// Maps to CC `RemoteCallout` `options`.
pub fn remote_callout_options() -> Vec<SelectOptionData> {
    vec![
        SelectOptionData {
            label: "Enable Remote Control for this session".to_string(),
            description: Some("Opens a secure connection to claude.ai.".to_string()),
            value: RemoteCalloutSelection::Enable.value().to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "Never mind".to_string(),
            description: Some("You can always enable it later with /remote-control.".to_string()),
            value: RemoteCalloutSelection::Dismiss.value().to_string(),
            ..SelectOptionData::default()
        },
    ]
}

/// Maps to CC `RemoteCallout.tsx:12-14` `Props`.
#[derive(Default, Props)]
pub struct RemoteCalloutProps<'a> {
    pub on_done: HandlerMut<'a, RemoteCalloutSelection>,
}

/// Maps to CC `RemoteCallout.tsx:16-74` `RemoteCallout`.
#[component]
pub fn RemoteCallout<'a>(
    props: &mut RemoteCalloutProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // `:24-30`: permanently mark as seen on mount.
    hooks.use_effect(
        || {
            let _ = crate::utils::config::save_global_config(|current| {
                if current.remote_dialog_seen == Some(true) {
                    return;
                }
                current.remote_dialog_seen = Some(true);
            });
        },
        (),
    );
    // `:65-69` `<Select options onChange={handleSelect}
    // onCancel={handleCancel} />`: the default viewport, indexes and layout.
    // The Select is always shown, so its hooks live here.
    let options = remote_callout_options();
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(5),
            values: options.iter().map(|option| option.value.clone()).collect(),
            default_value: None,
            focus_value: None,
        },
    );
    let events = use_select_input(
        &mut hooks,
        state,
        UseSelectInputOptions {
            has_on_cancel: true,
            option_metas: options
                .iter()
                .map(|option| SelectInputOptionMeta {
                    value: option.value.clone(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );
    // `:32-34` `handleSelect`.
    if let Some(value) = events.take_accepted() {
        (props.on_done)(selection_from_value(&value));
    }
    // `:20-22` `handleCancel`.
    if events.take_cancelled() {
        (props.on_done)(RemoteCalloutSelection::Dismiss);
    }
    let navigation = state.navigation.snapshot();

    element! {
        PermissionDialog(title: "Remote Control".to_string()) {
            View(flex_direction: FlexDirection::Column, padding_left: 2u32, padding_right: 2u32, padding_top: 1u32, padding_bottom: 1u32) {
                View(margin_bottom: 1u32, flex_direction: FlexDirection::Column) {
                    Text(
                        content: "Remote Control lets you access this CLI session from the web (claude.ai/code) or the Claude app, so you can pick up where you left off on any device.".to_string(),
                        wrap: TextWrap::Wrap,
                    )
                    Text(content: " ".to_string())
                    Text(
                        content: "You can disconnect remote access anytime by running /remote-control again.".to_string(),
                        wrap: TextWrap::Wrap,
                    )
                }
                View {
                    Select(
                        options: options,
                        focused_index: navigation.focused_index().unwrap_or(0),
                        selected_value: state.committed_value(),
                        visible_option_count: navigation.visible_option_count,
                        visible_from_index: navigation.visible_from_index,
                    )
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;
    use std::sync::{Arc, Mutex};

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn render_callout() -> String {
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                RemoteCallout
            }
        }
        .render(Some(120))
        .to_string()
    }

    /// Draws the registered overlays.
    #[component]
    fn OverlayProbe(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let overlays = crate::state::app_state::use_app_state(&mut hooks, |state| {
            state
                .active_overlays
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(",")
        });
        element! { Text(content: format!("overlays=[{overlays}]")) }
    }

    /// Plays `batches` on the callout, under the keybinding runtime and the
    /// store it mounts with in the REPL and above an [`OverlayProbe`],
    /// recording each selection it reports in `results`.
    fn drive(batches: Vec<KeyBatch>, results: Arc<Mutex<Vec<RemoteCalloutSelection>>>) {
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let app = element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
            )) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store),
                        children: crate::state::app_state::ProviderChildren::new(move || {
                            let results = Arc::clone(&results);
                            element! {
                                View(flex_direction: FlexDirection::Column, width: 100pct) {
                                    View(width: 100pct) {
                                        RemoteCallout(
                                            on_done: move |selection: RemoteCalloutSelection| {
                                                results.lock().unwrap().push(selection)
                                            },
                                        )
                                    }
                                    OverlayProbe
                                }
                            }
                            .into_any()
                        }),
                    )
                }
            }
        }
        .into_any();
        play_keys(app, (120, 24), batches);
    }

    /// CC `:24-30`: mounting marks the dialog seen for good.
    #[test]
    fn remote_callout_marks_itself_seen_on_mount() {
        let _env_lock = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _home = crate::utils::test_env::IsolatedModelOptions::new(serde_json::json!({}));
        crate::utils::config::set_test_global_config(None);
        crate::utils::config::clear_global_config_cache_for_testing();
        let _writes = crate::utils::test_env::EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        drive(Vec::new(), Arc::new(Mutex::new(Vec::new())));
        crate::utils::config::clear_global_config_cache_for_testing();
        let written: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(crate::utils::env::get_global_claude_file())
                .expect("global config"),
        )
        .expect("global config JSON");
        assert_eq!(written["remoteDialogSeen"], true);
    }

    /// CC `:49-73`, with the Select's defaults (`select.tsx:204-215`):
    /// numbered options.
    #[test]
    fn remote_callout_renders_official_copy_and_options() {
        let text = render_callout();
        assert!(text.contains("Remote Control"), "canvas=\n{text}");
        assert!(text.contains("claude.ai/code"), "canvas=\n{text}");
        assert!(
            text.contains("1. Enable Remote Control for this session"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("Opens a secure connection"),
            "canvas=\n{text}"
        );
        assert!(text.contains("2. Never mind"), "canvas=\n{text}");
    }

    /// CC `:20-34`: Enter reports the focused option, the Select's cancel
    /// `dismiss`. The Select is the `select` overlay while it is shown
    /// (`use-select-input.ts:99-101`).
    #[test]
    fn remote_callout_enter_and_cancel_report_the_selection() {
        let results = Arc::new(Mutex::new(Vec::<RemoteCalloutSelection>::new()));
        let ready = |keys: Vec<TerminalEvent>| KeyBatch::after("overlays=[select]", keys);
        // The second Enter waits for the arrow's frame: read with it, it
        // would take the option focused before it, as CC's does.
        for batches in [
            vec![ready(vec![key(KeyCode::Enter)])],
            vec![
                ready(vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Enter)]),
            ],
            vec![ready(vec![key(KeyCode::Esc)])],
        ] {
            drive(batches, results.clone());
        }

        assert_eq!(
            *results.lock().unwrap(),
            vec![
                RemoteCalloutSelection::Enable,
                RemoteCalloutSelection::Dismiss,
                RemoteCalloutSelection::Dismiss,
            ]
        );
    }
}
