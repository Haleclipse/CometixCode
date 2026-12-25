//! Maps to: CC `components/MCPServerDesktopImportDialog.tsx`.

use crate::components::configurable_shortcut_hint::ConfigurableShortcutHint;
use crate::components::custom_select::{SelectMulti, SelectOptionData};
use crate::components::design_system::byline::Byline;
use crate::components::design_system::color::{ColorType, color};
use crate::components::design_system::dialog::Dialog;
use crate::components::design_system::keyboard_shortcut_hint::{
    KeyboardShortcutHint, KeyboardShortcutHintStyleContext,
};
use crate::services::mcp::config::{add_mcp_config, get_all_mcp_configs};
use crate::services::mcp::types::ConfigScope;
use crate::utils::string_utils::plural;
use crate::utils::theme::Theme;
use indexmap::IndexMap;
use iocraft::prelude::*;
use serde_json::Value;

#[derive(Props)]
pub struct MCPServerDesktopImportDialogProps<'a> {
    pub servers: IndexMap<String, Value>,
    pub scope: ConfigScope,
    /// CC `onDone()`. It is handed what CC writes to stdout just before, which
    /// cannot be written while iocraft is drawing.
    pub on_done: HandlerMut<'a, String>,
}

impl Default for MCPServerDesktopImportDialogProps<'_> {
    fn default() -> Self {
        Self {
            servers: IndexMap::new(),
            scope: ConfigScope::Local,
            on_done: HandlerMut::default(),
        }
    }
}

/// The body of `onSubmit` (`:42-61`): how many were added, and the name and
/// reason of each that was not.
///
/// `@cometix offset:` CC's loop ends at the first rejected `addMcpConfig` and
/// never reaches `done`, with the earlier servers already written. The rest are
/// still imported here and each failure is reported.
fn import_servers(
    selected: &[String],
    servers: &IndexMap<String, Value>,
    existing: &[String],
    scope: ConfigScope,
) -> (usize, Vec<(String, String)>) {
    let mut imported = 0;
    let mut failed = Vec::new();
    for name in selected {
        let Some(config) = servers.get(name) else {
            continue;
        };
        // A name in use takes the first free `_1`, `_2`, …
        let mut final_name = name.clone();
        let mut counter = 0;
        while existing.contains(&final_name) {
            counter += 1;
            final_name = format!("{name}_{counter}");
        }
        match add_mcp_config(&final_name, config, scope) {
            Ok(()) => imported += 1,
            Err(error) => {
                let reason = error.to_string();
                crate::utils::log::log_error(crate::utils::log::LogError::new(reason.clone()));
                failed.push((name.clone(), reason));
            }
        }
    }
    (imported, failed)
}

/// Maps to: CC `MCPServerDesktopImportDialog` (`:24-134`).
#[component]
pub fn MCPServerDesktopImportDialog<'a>(
    props: &mut MCPServerDesktopImportDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    let existing_servers = hooks.use_state(Vec::<String>::new);
    let mut submitted = hooks.use_state(|| Option::<Vec<String>>::None);
    let mut cancelled = hooks.use_state(|| false);
    hooks.use_future({
        let mut existing_servers = existing_servers;
        async move {
            let project_config = crate::utils::config::get_current_project_config();
            if let Ok(configs) = get_all_mcp_configs(&project_config).await {
                existing_servers.set(configs.servers.keys().cloned().collect());
            }
        }
    });

    let scope = props.scope;
    // `done` (`:69-83`); the graceful shutdown after it is the caller's.
    let done_message = |count: usize, failed: &[(String, String)]| {
        let mut message = if count == 0 {
            "\nNo servers were imported.".to_string()
        } else {
            let text = format!(
                "Successfully imported {count} MCP {} to {} config.",
                plural(count, "server", None),
                scope.as_str()
            );
            let success = color(Some(theme.success), ColorType::Foreground);
            format!("\n{}\n", success(&text))
        };
        // Failures follow the count; CC has no such lines (see `import_servers`).
        if !failed.is_empty() {
            if !message.ends_with('\n') {
                message.push('\n');
            }
            let error = color(Some(theme.error), ColorType::Foreground);
            for (name, reason) in failed {
                message.push_str(&error(&format!("Failed to import {name}: {reason}")));
                message.push('\n');
            }
        }
        message
    };

    // CC ends the process on the first `done`; keys of the same read still
    // arrive here. A cancel read together with a confirm writes nothing.
    let mut finished = hooks.use_state(|| false);
    let selection = submitted.read().clone();
    if !finished.get() {
        if cancelled.get() {
            finished.set(true);
            (props.on_done)(done_message(0, &[]));
        } else if let Some(selection) = selection {
            submitted.set(None);
            let existing = existing_servers.read().clone();
            let (imported, failed) = import_servers(&selection, &props.servers, &existing, scope);
            finished.set(true);
            (props.on_done)(done_message(imported, &failed));
        }
    }

    let server_names: Vec<String> = props.servers.keys().cloned().collect();
    let collisions: Vec<String> = {
        let existing = existing_servers.read();
        server_names
            .iter()
            .filter(|name| existing.contains(name))
            .cloned()
            .collect()
    };
    let options: Vec<SelectOptionData> = server_names
        .iter()
        .map(|server| SelectOptionData {
            label: if collisions.contains(server) {
                format!("{server} (already exists)")
            } else {
                server.clone()
            },
            value: server.clone(),
            ..Default::default()
        })
        .collect();
    let default_value: Vec<String> = server_names
        .iter()
        .filter(|name| !collisions.contains(name))
        .cloned()
        .collect();
    let footer_style = KeyboardShortcutHintStyleContext {
        dim: false,
        italic: true,
        color: Some(theme.inactive),
    };

    element! {
        View(flex_direction: FlexDirection::Column) {
            Dialog(
                title: "Import MCP Servers from Claude Desktop".to_string(),
                subtitle: Some(format!(
                    "Found {} MCP {} in Claude Desktop.",
                    server_names.len(),
                    plural(server_names.len(), "server", None)
                )),
                color: Some(theme.success),
                hide_input_guide: true,
                on_cancel: move |_| cancelled.set(true),
            ) {
                #((!collisions.is_empty()).then(|| element! {
                    Text(
                        content: "Note: Some servers already exist with the same name. If selected, they will be imported with a numbered suffix.".to_string(),
                        color: theme.warning,
                        wrap: TextWrap::Wrap,
                    )
                }))
                Text(content: "Please select the servers you want to import:".to_string(), wrap: TextWrap::Wrap)
                SelectMulti(
                    options: options,
                    default_value: default_value,
                    hide_indexes: true,
                    on_submit: move |selected: Vec<String>| submitted.set(Some(selected)),
                    on_cancel: move |_| cancelled.set(true),
                )
            }
            View(padding_left: 1u32, padding_right: 1u32) {
                ContextProvider(value: Context::owned(footer_style)) {
                    Byline {
                        KeyboardShortcutHint(shortcut: "Space".to_string(), action: "select".to_string())
                        KeyboardShortcutHint(shortcut: "Enter".to_string(), action: "confirm".to_string())
                        ConfigurableShortcutHint(
                            action: "confirm:no".to_string(),
                            context: "Confirmation".to_string(),
                            fallback: "Esc".to_string(),
                            description: "cancel".to_string(),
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
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK, TempProjectDir};
    use crate::utils::test_render::{KeyBatch, play_keys_async};
    use std::sync::{Arc, Mutex, PoisonError};

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    // `@cometix offset:` CC's loop ends at the first rejected server.
    #[test]
    fn a_rejected_server_does_not_stop_the_import_of_the_rest() {
        let _env = TEST_ENV_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let root =
            std::env::temp_dir().join(format!("cometix-desktop-reject-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let _config_dir = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _project = TempProjectDir::with_files(&[]);
        let previous = crate::utils::config::replace_test_global_config(None);
        crate::utils::config::clear_global_config_cache_for_testing();
        let file = crate::utils::env::get_global_claude_file();
        assert!(file.starts_with(&root), "{}", file.display());
        let servers: IndexMap<String, Value> = [
            ("alpha", serde_json::json!({"command": "alpha"})),
            ("broken", serde_json::json!({"type": "nope"})),
            ("beta", serde_json::json!({"command": "beta"})),
        ]
        .into_iter()
        .map(|(name, config)| (name.to_string(), config))
        .collect();
        let selected: Vec<String> = servers.keys().cloned().collect();

        let (imported, failed) = import_servers(&selected, &servers, &[], ConfigScope::User);

        assert_eq!(imported, 2);
        let names: Vec<&str> = failed.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["broken"]);
        let disk: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert!(disk["mcpServers"]["alpha"].is_object());
        assert!(disk["mcpServers"]["beta"].is_object());
        assert!(disk["mcpServers"]["broken"].is_null());

        crate::utils::config::replace_test_global_config(previous);
        crate::utils::config::clear_global_config_cache_for_testing();
        let _ = std::fs::remove_dir_all(root);
    }

    /// The configs are read after the first frame: the name they show in use
    /// is unchecked then (`use-multi-select-state.ts:172-180`), and takes the
    /// first free suffix when checked (`:49-56`).
    #[test]
    fn a_name_in_use_starts_unchecked_and_is_added_under_a_suffix() {
        let _env = TEST_ENV_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let root =
            std::env::temp_dir().join(format!("cometix-desktop-import-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let _config_dir = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _project = TempProjectDir::with_files(&[]);
        let previous = crate::utils::config::replace_test_global_config(None);
        crate::utils::config::clear_global_config_cache_for_testing();
        let file = crate::utils::env::get_global_claude_file();
        assert!(file.starts_with(&root), "{}", file.display());
        std::fs::write(
            &file,
            r#"{"mcpServers":{"taken":{"command":"old"},"taken_1":{"command":"old"}}}"#,
        )
        .unwrap();

        let servers: IndexMap<String, Value> = ["alpha", "taken", "beta"]
            .into_iter()
            .map(|name| (name.to_string(), serde_json::json!({"command": name})))
            .collect();
        let written = Arc::new(Mutex::new(Vec::<String>::new()));
        let done = Arc::clone(&written);
        let app = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                MCPServerDesktopImportDialog(
                    servers: servers,
                    scope: ConfigScope::User,
                    on_done: move |text| done.lock().unwrap().push(text),
                )
            }
        }
        .into_any();
        let played = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(play_keys_async(
                app,
                (100, 30),
                vec![
                    KeyBatch::after("(already exists)", vec![key(KeyCode::Down)]),
                    KeyBatch::new(vec![key(KeyCode::Char(' '))]),
                    KeyBatch::new(vec![key(KeyCode::Enter)]),
                ],
            ));

        let loaded = played.settled[0].to_string();
        assert!(loaded.contains("[ ] taken (already exists)"), "{loaded}");
        let written = written.lock().unwrap();
        assert_eq!(written.len(), 1, "{written:?}");
        assert!(
            written[0].contains("3 MCP servers to user config"),
            "{written:?}"
        );
        let disk: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let command = |name: &str| disk["mcpServers"][name]["command"].clone();
        assert_eq!(
            ["taken", "taken_2", "alpha", "beta"].map(command),
            ["old", "taken", "alpha", "beta"].map(Value::from)
        );

        crate::utils::config::replace_test_global_config(previous);
        crate::utils::config::clear_global_config_cache_for_testing();
        let _ = std::fs::remove_dir_all(root);
    }
}
