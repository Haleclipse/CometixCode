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

/// The body of `onSubmit` (`:42-61`): how many were added.
fn import_servers(
    selected: &[String],
    servers: &IndexMap<String, Value>,
    existing: &[String],
    scope: ConfigScope,
) -> anyhow::Result<usize> {
    let mut imported = 0;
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
        add_mcp_config(&final_name, config, scope)?;
        imported += 1;
    }
    Ok(imported)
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
    let done_message = |count: usize| {
        if count == 0 {
            return "\nNo servers were imported.".to_string();
        }
        let text = format!(
            "Successfully imported {count} MCP {} to {} config.",
            plural(count, "server", None),
            scope.as_str()
        );
        let success = color(Some(theme.success), ColorType::Foreground);
        format!("\n{}\n", success(&text))
    };

    // CC ends the process on the first `done`; keys of the same read still
    // arrive here. A cancel read together with a confirm writes nothing.
    let mut finished = hooks.use_state(|| false);
    let selection = submitted.read().clone();
    if !finished.get() {
        if cancelled.get() {
            finished.set(true);
            (props.on_done)(done_message(0));
        } else if let Some(selection) = selection {
            submitted.set(None);
            let existing = existing_servers.read().clone();
            match import_servers(&selection, &props.servers, &existing, scope) {
                Ok(imported) => {
                    finished.set(true);
                    (props.on_done)(done_message(imported));
                }
                // CC leaves the rejection unhandled and the dialog up.
                Err(error) => crate::utils::log::log_error(crate::utils::log::LogError::new(
                    error.to_string(),
                )),
            }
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
