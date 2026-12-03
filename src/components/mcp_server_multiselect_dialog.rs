//! Maps to: CC `components/MCPServerMultiselectDialog.tsx`.
//!
//! The selection is logged and written to the local settings by the dialog,
//! as CC's `onSubmit` does; Esc rejects every server.

use crate::components::configurable_shortcut_hint::ConfigurableShortcutHint;
use crate::components::custom_select::{SelectMulti, SelectOptionData};
use crate::components::design_system::byline::Byline;
use crate::components::design_system::dialog::Dialog;
use crate::components::design_system::keyboard_shortcut_hint::{
    KeyboardShortcutHint, KeyboardShortcutHintStyleContext,
};
use crate::components::mcp_server_dialog_copy::MCPServerDialogCopy;
use crate::services::analytics::log_event;
use crate::utils::settings::{SettingSource, get_initial_settings, update_settings_for_source};
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use serde_json::json;

/// CC `[...new Set([...current, ...added])]`: the current names, then the
/// added ones not among them, in order.
fn union(current: Option<Vec<String>>, added: &[String]) -> Vec<String> {
    let mut names = Vec::new();
    for name in current
        .unwrap_or_default()
        .into_iter()
        .chain(added.iter().cloned())
    {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

fn write_local(key: &str, names: Vec<String>) {
    let _ = update_settings_for_source(
        SettingSource::Local,
        &serde_json::Map::from_iter([(key.to_string(), json!(names))]),
    );
}

/// Maps to: CC `MCPServerMultiselectDialog.tsx:24-58` `onSubmit`: the
/// servers split into the selected and the rest (lodash `partition`), the
/// counts logged, and each non-empty group added to the merged settings'
/// enabled or disabled list in the local settings.
fn on_submit(server_names: &[String], selected_servers: &[String]) {
    let current_settings = get_initial_settings();
    let (approved_servers, rejected_servers): (Vec<String>, Vec<String>) = server_names
        .iter()
        .cloned()
        .partition(|server| selected_servers.contains(server));

    log_event(
        "tengu_mcp_multidialog_choice",
        json!({
            "approved": approved_servers.len(),
            "rejected": rejected_servers.len(),
        }),
    );

    if !approved_servers.is_empty() {
        write_local(
            "enabledMcpjsonServers",
            union(
                current_settings.enabled_mcpjson_servers.clone(),
                &approved_servers,
            ),
        );
    }
    if !rejected_servers.is_empty() {
        write_local(
            "disabledMcpjsonServers",
            union(
                current_settings.disabled_mcpjson_servers.clone(),
                &rejected_servers,
            ),
        );
    }
}

/// Maps to: CC `MCPServerMultiselectDialog.tsx:60-77` `handleEscRejectAll`'s
/// write: every server added to the merged settings' disabled list.
fn reject_all(server_names: &[String]) {
    write_local(
        "disabledMcpjsonServers",
        union(
            get_initial_settings().disabled_mcpjson_servers.clone(),
            server_names,
        ),
    );
}

/// Maps to: CC `MCPServerMultiselectDialog.tsx:16-19` `Props`.
#[derive(Default, Props)]
pub struct MCPServerMultiselectDialogProps<'a> {
    pub server_names: Vec<String>,
    pub on_done: HandlerMut<'a, ()>,
}

/// What the dialog's handlers hand to its body, which holds `onDone`.
#[derive(Clone)]
enum Outcome {
    Submitted(Vec<String>),
    RejectedAll,
}

/// Maps to: CC `components/MCPServerMultiselectDialog.tsx`.
#[component]
pub fn MCPServerMultiselectDialog<'a>(
    props: &mut MCPServerMultiselectDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let mut outcome = hooks.use_state(|| Option::<Outcome>::None);
    let server_names = props.server_names.clone();

    let pending = outcome.read().clone();
    if let Some(pending) = pending {
        outcome.set(None);
        match pending {
            Outcome::Submitted(selected_servers) => on_submit(&server_names, &selected_servers),
            Outcome::RejectedAll => reject_all(&server_names),
        }
        (props.on_done)(());
    }

    let options = server_names
        .iter()
        .map(|server| SelectOptionData {
            label: server.clone(),
            value: server.clone(),
            ..SelectOptionData::default()
        })
        .collect::<Vec<_>>();

    // CC :79-117.
    element! {
        View(flex_direction: FlexDirection::Column) {
            Dialog(
                title: format!("{} new MCP servers found in .mcp.json", server_names.len()),
                subtitle: Some("Select any you wish to enable.".to_string()),
                color: Some(theme.warning),
                hide_input_guide: true,
                on_cancel: move |_| outcome.set(Some(Outcome::RejectedAll)),
            ) {
                MCPServerDialogCopy()
                SelectMulti(
                    options: options,
                    default_value: server_names.clone(),
                    hide_indexes: true,
                    handle_escape: Some(false),
                    on_submit: move |selected_servers: Vec<String>| {
                        outcome.set(Some(Outcome::Submitted(selected_servers)));
                    },
                    on_cancel: move |_| outcome.set(Some(Outcome::RejectedAll)),
                )
            }
            // CC `:103-113` `<Text dimColor italic>`: the parent's style, which
            // the hints inherit (as Dialog's own footer does).
            View(padding_left: 1u32, padding_right: 1u32) {
                ContextProvider(value: Context::owned(KeyboardShortcutHintStyleContext {
                    dim: true,
                    italic: true,
                    color: None,
                })) {
                    Byline {
                        KeyboardShortcutHint(shortcut: "Space".to_string(), action: "select".to_string())
                        KeyboardShortcutHint(shortcut: "Enter".to_string(), action: "confirm".to_string())
                        ConfigurableShortcutHint(
                            action: "confirm:no".to_string(),
                            context: "Confirmation".to_string(),
                            fallback: "Esc".to_string(),
                            description: "reject all".to_string(),
                        )
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybindings::keybinding_context::KeybindingRuntime;
    use crate::services::analytics::queued_events_for_test;
    use crate::state::app_state::{AppStateProvider, ProviderChildren};
    use crate::utils::settings::settings_cache::reset_settings_cache;
    use crate::utils::test_env::{TEST_ENV_LOCK, TempProjectDir};
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;
    use std::sync::{Arc, Mutex};

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    /// Plays `keys` on the dialog for `fs` and `git`, under the keybinding
    /// runtime and store it mounts with, in a project whose settings are
    /// `files`; returns the frames, the project's local settings afterwards,
    /// the `onDone` calls and the choices logged.
    fn answer(
        files: &[(&str, &str)],
        keys: Vec<KeyBatch>,
    ) -> (
        Vec<String>,
        serde_json::Value,
        usize,
        Vec<serde_json::Value>,
    ) {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let project = TempProjectDir::with_files(files);
        reset_settings_cache();
        let dones = Arc::new(Mutex::new(0usize));
        let dones_for_handler = Arc::clone(&dones);
        let app = element! {
            ContextProvider(value: Context::owned(KeybindingRuntime::with_default_bindings())) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    AppStateProvider(
                        children: ProviderChildren::new(move || {
                            let dones = Arc::clone(&dones_for_handler);
                            element! {
                                MCPServerMultiselectDialog(
                                    server_names: vec!["fs".to_string(), "git".to_string()],
                                    on_done: move |_| *dones.lock().unwrap() += 1,
                                )
                            }
                            .into_any()
                        }),
                    )
                }
            }
        }
        .into_any();
        let played = play_keys(app, (120, 30), keys);
        let local = std::fs::read_to_string(project.path().join(".claude/settings.local.json"))
            .map(|content| serde_json::from_str(&content).unwrap())
            .unwrap_or(serde_json::Value::Null);
        reset_settings_cache();
        let choices = queued_events_for_test()
            .into_iter()
            .filter(|(name, _)| name == "tengu_mcp_multidialog_choice")
            .map(|(_, metadata)| metadata)
            .collect();
        let dones = *dones.lock().unwrap();
        let frames = played.settled.iter().map(ToString::to_string).collect();
        (frames, local, dones, choices)
    }

    /// CC `MCPServerMultiselectDialog.tsx:79-117`: every server selected to
    /// start with, and the hints below.
    #[test]
    fn mcp_server_multiselect_dialog_renders_copy_options_and_hints() {
        let (frames, _, _, _) = answer(&[], Vec::new());
        let text = &frames[0];
        assert!(
            text.contains("2 new MCP servers found in .mcp.json"),
            "{text}"
        );
        assert!(text.contains("Select any you wish to enable."), "{text}");
        assert!(text.contains("[✓] fs"), "{text}");
        assert!(text.contains("[✓] git"), "{text}");
        assert!(text.contains("Space to select"), "{text}");
        assert!(text.contains("Esc to reject all"), "{text}");
    }

    /// CC `:24-58`: the selection splits the servers; each group joins the
    /// merged settings' list, written to the local settings, and the counts
    /// are logged.
    #[test]
    fn submitting_writes_the_approved_and_rejected_servers_to_local_settings() {
        let project_settings = (
            ".claude/settings.json",
            r#"{"enabledMcpjsonServers": ["docs", "git"], "disabledMcpjsonServers": ["old"]}"#,
        );
        // Space unselects `fs`.
        let (_, local, dones, choices) = answer(
            &[project_settings],
            KeyBatch::each(vec![key(KeyCode::Char(' ')), key(KeyCode::Enter)]),
        );
        assert_eq!(
            local,
            serde_json::json!({
                "enabledMcpjsonServers": ["docs", "git"],
                "disabledMcpjsonServers": ["old", "fs"],
            })
        );
        assert_eq!(dones, 1);
        assert_eq!(
            choices,
            vec![serde_json::json!({"approved": 1, "rejected": 1})]
        );

        // Both kept: nothing rejected, so no disabled list written.
        let (_, local, _, choices) = answer(&[], KeyBatch::each(vec![key(KeyCode::Enter)]));
        assert_eq!(
            local,
            serde_json::json!({"enabledMcpjsonServers": ["fs", "git"]})
        );
        assert_eq!(
            choices.last(),
            Some(&serde_json::json!({"approved": 2, "rejected": 0}))
        );
    }

    /// CC `:60-77`: Esc rejects every server, without a choice logged.
    #[test]
    fn escape_rejects_every_server() {
        let (_, local, dones, choices) = answer(&[], KeyBatch::each(vec![key(KeyCode::Esc)]));
        assert_eq!(
            local,
            serde_json::json!({"disabledMcpjsonServers": ["fs", "git"]})
        );
        assert_eq!(dones, 1);
        assert!(choices.is_empty(), "{choices:?}");
    }
}
