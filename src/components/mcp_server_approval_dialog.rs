//! Maps to: CC `components/MCPServerApprovalDialog.tsx`.
//!
//! The choice is logged and written to the local settings by the dialog,
//! as CC's `onChange` does; cancelling it is "no".

use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectOptionData, UseSelectInputOptions, UseSelectStateProps,
    use_select_input, use_select_state,
};
use crate::components::design_system::dialog::Dialog;
use crate::components::mcp_server_dialog_copy::MCPServerDialogCopy;
use crate::services::analytics::log_event;
use crate::utils::settings::{SettingSource, get_initial_settings, update_settings_for_source};
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use serde_json::json;

/// Maps to: CC `MCPServerApprovalDialog.tsx:74-82` `Select` options.
pub fn mcp_server_approval_options() -> Vec<SelectOptionData> {
    vec![
        SelectOptionData {
            label: "Use this and all future MCP servers in this project".to_string(),
            value: "yes_all".to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "Use this MCP server".to_string(),
            value: "yes".to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "Continue without using this MCP server".to_string(),
            value: "no".to_string(),
            ..SelectOptionData::default()
        },
    ]
}

/// Maps to: CC `MCPServerApprovalDialog.tsx:23-65` `onChange`: log the
/// choice, then add the server to the merged settings' enabled (or, for
/// "no", disabled) list in the local settings unless it is already there,
/// "yes_all" also enabling every project server.
fn on_change(server_name: &str, value: &str) {
    log_event("tengu_mcp_dialog_choice", json!({ "choice": value }));
    let write = |key: &str, value: serde_json::Value| {
        let _ = update_settings_for_source(
            SettingSource::Local,
            &serde_json::Map::from_iter([(key.to_string(), value)]),
        );
    };
    match value {
        "yes" | "yes_all" => {
            let enabled_servers = get_initial_settings()
                .enabled_mcpjson_servers
                .clone()
                .unwrap_or_default();
            if !enabled_servers.iter().any(|name| name == server_name) {
                let mut enabled_servers = enabled_servers;
                enabled_servers.push(server_name.to_string());
                write("enabledMcpjsonServers", json!(enabled_servers));
            }
            if value == "yes_all" {
                write("enableAllProjectMcpServers", json!(true));
            }
        }
        "no" => {
            let disabled_servers = get_initial_settings()
                .disabled_mcpjson_servers
                .clone()
                .unwrap_or_default();
            if !disabled_servers.iter().any(|name| name == server_name) {
                let mut disabled_servers = disabled_servers;
                disabled_servers.push(server_name.to_string());
                write("disabledMcpjsonServers", json!(disabled_servers));
            }
        }
        _ => {}
    }
}

/// Maps to: CC `MCPServerApprovalDialog.tsx:14-17` `Props`.
#[derive(Default, Props)]
pub struct MCPServerApprovalDialogProps<'a> {
    pub server_name: String,
    pub on_done: HandlerMut<'a, ()>,
}

/// Maps to: CC `components/MCPServerApprovalDialog.tsx`.
#[component]
pub fn MCPServerApprovalDialog<'a>(
    props: &mut MCPServerApprovalDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // The value chosen, handed from the Select's and the Dialog's handlers
    // to this body, which holds `onDone`.
    let mut chosen = hooks.use_state(|| Option::<String>::None);
    let value = chosen.read().clone();
    if let Some(value) = value {
        chosen.set(None);
        on_change(&props.server_name, &value);
        (props.on_done)(());
    }

    // CC :68-88.
    element! {
        Dialog(
            title: format!("New MCP server found in .mcp.json: {}", props.server_name),
            color: Some(theme.warning),
            on_cancel: move |_| chosen.set(Some("no".to_string())),
        ) {
            MCPServerDialogCopy()
            MCPServerApprovalDialogSelect(
                on_change: move |value: String| chosen.set(Some(value)),
                on_cancel: move |_| chosen.set(Some("no".to_string())),
            )
        }
    }
}

#[derive(Default, Props)]
struct MCPServerApprovalDialogSelectProps<'a> {
    on_change: HandlerMut<'a, String>,
    on_cancel: HandlerMut<'a, ()>,
}

/// Maps to CC `MCPServerApprovalDialog.tsx:74-86`, the `<Select>` inside the
/// Dialog: the default viewport, indexes and layout, `onChange` and
/// `onCancel={() => onChange('no')}`. L1 (inline Select state carrier,
/// PORTING.md): its hooks live in a child of the Dialog, so it sees a key
/// before the Dialog's cancel, as CC's child-first listeners do.
#[component]
fn MCPServerApprovalDialogSelect<'a>(
    props: &mut MCPServerApprovalDialogSelectProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let options = mcp_server_approval_options();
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
    if let Some(value) = events.take_accepted() {
        (props.on_change)(value);
    }
    if events.take_cancelled() {
        (props.on_cancel)(());
    }
    let navigation = state.navigation.snapshot();
    element! {
        Select(
            options: options,
            focused_index: navigation.focused_index().unwrap_or(0),
            selected_value: state.committed_value(),
            visible_option_count: navigation.visible_option_count,
            visible_from_index: navigation.visible_from_index,
        )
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

    /// Plays `keys` on the dialog for `filesystem`, under the keybinding
    /// runtime and store it mounts with, in a project whose settings are
    /// `files`; returns the project's local settings afterwards, the
    /// `onDone` calls and the choices logged.
    fn answer(
        files: &[(&str, &str)],
        keys: Vec<KeyBatch>,
    ) -> (serde_json::Value, usize, Vec<serde_json::Value>) {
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
                                MCPServerApprovalDialog(
                                    server_name: "filesystem".to_string(),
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
        play_keys(app, (120, 30), keys);
        let local = std::fs::read_to_string(project.path().join(".claude/settings.local.json"))
            .map(|content| serde_json::from_str(&content).unwrap())
            .unwrap_or(serde_json::Value::Null);
        reset_settings_cache();
        let choices = queued_events_for_test()
            .into_iter()
            .filter(|(name, _)| name == "tengu_mcp_dialog_choice")
            .map(|(_, metadata)| metadata)
            .collect();
        let dones = *dones.lock().unwrap();
        (local, dones, choices)
    }

    #[test]
    fn mcp_server_approval_dialog_renders_official_copy_and_numbered_options() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let played = play_keys(
            element! {
                ContextProvider(value: Context::owned(KeybindingRuntime::with_default_bindings())) {
                    ContextProvider(value: Context::owned(*theme::current())) {
                        MCPServerApprovalDialog(server_name: "filesystem".to_string())
                    }
                }
            }
            .into_any(),
            (120, 30),
            Vec::new(),
        );
        let text = played.settled[0].to_string();
        assert!(
            text.contains("New MCP server found in .mcp.json: filesystem"),
            "{text}"
        );
        assert!(text.contains("MCP servers may execute code"), "{text}");
        assert!(
            text.contains("1. Use this and all future MCP servers in this project"),
            "{text}"
        );
        assert!(text.contains("2. Use this MCP server"), "{text}");
        assert!(
            text.contains("3. Continue without using this MCP server"),
            "{text}"
        );
    }

    /// CC `MCPServerApprovalDialog.tsx:23-48`: "yes" adds the server to the
    /// merged settings' enabled list, written to the local settings; "yes_all"
    /// also enables every project server.
    #[test]
    fn approving_adds_the_server_to_the_merged_enabled_list_in_local_settings() {
        // The project's own list joins the local one.
        let project_settings = (
            ".claude/settings.json",
            r#"{"enabledMcpjsonServers": ["docs"]}"#,
        );
        let (local, dones, choices) = answer(
            &[project_settings],
            KeyBatch::each(vec![key(KeyCode::Down), key(KeyCode::Enter)]),
        );
        assert_eq!(
            local,
            serde_json::json!({"enabledMcpjsonServers": ["docs", "filesystem"]})
        );
        assert_eq!(dones, 1);
        assert_eq!(choices, vec![serde_json::json!({"choice": "yes"})]);

        let (local, _, _) = answer(&[], KeyBatch::each(vec![key(KeyCode::Enter)]));
        assert_eq!(
            local,
            serde_json::json!({
                "enabledMcpjsonServers": ["filesystem"],
                "enableAllProjectMcpServers": true,
            })
        );

        // Already enabled: nothing written for the list.
        let (local, dones, _) = answer(
            &[(
                ".claude/settings.json",
                r#"{"enabledMcpjsonServers": ["filesystem"]}"#,
            )],
            KeyBatch::each(vec![key(KeyCode::Down), key(KeyCode::Enter)]),
        );
        assert_eq!(local, serde_json::Value::Null);
        assert_eq!(dones, 1);
    }

    /// CC `MCPServerApprovalDialog.tsx:51-63`, `:71`, `:86`: "no", chosen or
    /// by cancelling, adds the server to the disabled list.
    #[test]
    fn declining_or_cancelling_adds_the_server_to_the_disabled_list() {
        for keys in [
            KeyBatch::each(vec![
                key(KeyCode::Down),
                key(KeyCode::Down),
                key(KeyCode::Enter),
            ]),
            KeyBatch::each(vec![key(KeyCode::Esc)]),
        ] {
            let (local, dones, choices) = answer(&[], keys);
            assert_eq!(
                local,
                serde_json::json!({"disabledMcpjsonServers": ["filesystem"]})
            );
            assert_eq!(dones, 1);
            assert_eq!(choices.last(), Some(&serde_json::json!({"choice": "no"})));
        }
    }
}
