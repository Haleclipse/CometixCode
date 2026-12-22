//! Maps to: CC `components/mcp/MCPStdioServerMenu.tsx`.
//!
//! Selection callbacks dispatch to the service-owned MCP connection manager;
//! transport lifecycle and settings writes remain in `services/mcp/*`.

use super::capabilities_section::CapabilitiesSection;
use super::types::ServerInfo;
use super::utils::reconnect_helpers::{handle_reconnect_error, handle_reconnect_result};
use crate::components::configurable_shortcut_hint::ConfigurableShortcutHint;
use crate::components::custom_select::select::{Select, SelectLayout, SelectOptionData};
use crate::components::custom_select::{
    SelectInputOptionMeta, UseSelectInputOptions, UseSelectStateProps, use_select_input,
    use_select_state,
};
use crate::components::design_system::byline::Byline;
use crate::components::design_system::keyboard_shortcut_hint::{
    KeyboardShortcutHint, KeyboardShortcutHintStyleContext,
};
use crate::components::spinner::Spinner;
use crate::constants::figures;
use crate::hooks::use_exit_on_ctrl_cd_with_keybindings::use_exit_on_ctrl_cd_with_keybindings;
use crate::services::mcp::types::McpServerConnectionType;
use crate::services::mcp::utils::describe_mcp_config_file_path;
use iocraft::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StdioServerMenuAction {
    ViewTools,
    Reconnect,
    ToggleEnabled,
    Back,
}

#[derive(Default, Props)]
pub struct MCPStdioServerMenuProps<'a> {
    pub server: Option<ServerInfo>,
    pub on_view_tools: HandlerMut<'a, ()>,
    pub on_cancel: HandlerMut<'a, ()>,
    pub on_complete: Handler<crate::types::command::LocalCommandUiDone>,
    pub borderless: bool,
}

fn capitalize(input: &str) -> String {
    let mut chars = input.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

pub fn menu_actions_for_stdio_server(server: &ServerInfo) -> Vec<StdioServerMenuAction> {
    let mut actions = Vec::new();
    if server.official_client_type() != McpServerConnectionType::Disabled
        && !server.tools.is_empty()
    {
        actions.push(StdioServerMenuAction::ViewTools);
    }
    if server.official_client_type() != McpServerConnectionType::Disabled {
        actions.push(StdioServerMenuAction::Reconnect);
    }
    actions.push(StdioServerMenuAction::ToggleEnabled);
    if actions.is_empty() {
        actions.push(StdioServerMenuAction::Back);
    }
    actions
}

fn option_for_action(action: StdioServerMenuAction, server: &ServerInfo) -> SelectOptionData {
    let label = match action {
        StdioServerMenuAction::ViewTools => "View tools".to_string(),
        StdioServerMenuAction::Reconnect => "Reconnect".to_string(),
        StdioServerMenuAction::ToggleEnabled => {
            if server.official_client_type() == McpServerConnectionType::Disabled {
                "Enable".to_string()
            } else {
                "Disable".to_string()
            }
        }
        StdioServerMenuAction::Back => "Back".to_string(),
    };
    SelectOptionData {
        value: format!("{:?}", action),
        label,
        description: None,
        // CC passes no `dimDescription`: Select's default dims it.
        dim_description: true,
        disabled: false,
        input: None,
    }
}

fn status_parts(status: McpServerConnectionType) -> (&'static str, &'static str) {
    let figures = figures::get();
    match status {
        McpServerConnectionType::Disabled => (figures.radio_off, "disabled"),
        McpServerConnectionType::Connected => (figures.tick, "connected"),
        McpServerConnectionType::Pending => (figures.radio_off, "connecting…"),
        McpServerConnectionType::NeedsAuth | McpServerConnectionType::Failed => {
            (figures.cross, "failed")
        }
    }
}

#[component]
pub fn MCPStdioServerMenu<'a>(
    props: &mut MCPStdioServerMenuProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let Some(server) = props.server.clone() else {
        return element! { View {} }.into_any();
    };
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let exit_state = use_exit_on_ctrl_cd_with_keybindings(&mut hooks, None, true);
    let actions = menu_actions_for_stdio_server(&server);
    let mut pending_action = hooks.use_state(|| Option::<StdioServerMenuAction>::None);
    let mut pending_cancel = hooks.use_state(|| false);
    // Maps to: CC `MCPStdioServerMenu.tsx:53-54` — the two manager hooks. The
    // connect/disconnect state writes belong to `useManageMCPConnections`; this
    // menu only invokes them and reports the outcome (`:57-71`).
    let reconnect_mcp_server =
        crate::services::mcp::mcp_connection_manager::use_mcp_reconnect(&mut hooks);
    let toggle_mcp_server =
        crate::services::mcp::mcp_connection_manager::use_mcp_toggle_enabled(&mut hooks);
    let is_reconnecting = hooks.use_state(|| false);
    let mut pending_runtime_result = hooks.use_state(|| Option::<String>::None);
    let mut pending_runtime_cancel = hooks.use_state(|| false);
    let runtime_action = hooks.use_async_handler({
        let server = server.clone();
        let mut is_reconnecting = is_reconnecting;
        let mut pending_runtime_result = pending_runtime_result;
        let mut pending_runtime_cancel = pending_runtime_cancel;
        move |action: StdioServerMenuAction| {
            let server = server.clone();
            let reconnect_mcp_server = reconnect_mcp_server.clone();
            let toggle_mcp_server = toggle_mcp_server.clone();
            // A promise in CC: leaving the menu does not stop it.
            let work = async move {
                match action {
                    StdioServerMenuAction::Reconnect => {
                        // CC `:200-208` — `const result = await reconnectMcpServer(server.name)`,
                        // its not-found throw caught into `handleReconnectError`.
                        is_reconnecting.set(true);
                        let message = match reconnect_mcp_server.call(&server.name).await {
                            Some(updated) => {
                                handle_reconnect_result(updated.connection_type(), &server.name)
                                    .message
                            }
                            None => handle_reconnect_error(
                                format!("MCP server {} not found", server.name),
                                &server.name,
                            ),
                        };
                        pending_runtime_result.set(Some(message));
                        is_reconnecting.set(false);
                    }
                    StdioServerMenuAction::ToggleEnabled => {
                        // CC `:57-71` — `try { await toggleMcpServer(name); onCancel() }
                        // catch { onComplete(msg) }`. Only a THROW reports; an
                        // enable that succeeds but cannot connect is not one.
                        match toggle_mcp_server.call(&server.name).await {
                            Ok(_) => pending_runtime_cancel.set(true),
                            Err(error) => {
                                let action_name = if server.official_client_type()
                                    == McpServerConnectionType::Disabled
                                {
                                    "enable"
                                } else {
                                    "disable"
                                };
                                pending_runtime_result.set(Some(format!(
                                    "Failed to {action_name} MCP server '{}': {error}",
                                    server.name
                                )));
                            }
                        }
                    }
                    StdioServerMenuAction::ViewTools | StdioServerMenuAction::Back => {}
                }
            };
            let ended = crate::utils::process_runtime::run_to_end(work);
            async move {
                let _ = ended.await;
            }
        }
    });

    if pending_cancel.get() {
        pending_cancel.set(false);
        (props.on_cancel)(());
    }
    let pending_runtime_result_value = { pending_runtime_result.read().clone() };
    if let Some(result) = pending_runtime_result_value {
        pending_runtime_result.set(None);
        (props.on_complete)(crate::types::command::LocalCommandUiDone {
            result: Some(result),
            ..Default::default()
        });
    }
    if pending_runtime_cancel.get() {
        pending_runtime_cancel.set(false);
        (props.on_cancel)(());
    }
    let pending_action_value = { pending_action.read().clone() };
    if let Some(action) = pending_action_value {
        pending_action.set(None);
        match action {
            StdioServerMenuAction::ViewTools => (props.on_view_tools)(()),
            StdioServerMenuAction::Reconnect | StdioServerMenuAction::ToggleEnabled => {
                runtime_action(action)
            }
            StdioServerMenuAction::Back => (props.on_cancel)(()),
        }
    }

    if is_reconnecting.get() {
        // CC `:111-124`: a column with `gap={1} padding={1}`; the first line
        // is one `color="text"` text with the name bold inside it.
        let mut prefix = StyledSegment::new("Reconnecting to ");
        prefix.styles.color = Some(theme.text);
        let mut name = StyledSegment::new(server.name.clone());
        name.styles.color = Some(theme.text);
        name.styles.bold = Some(true);
        return element! {
            View(flex_direction: FlexDirection::Column, gap: 1u32, padding: 1u32) {
                Text(segments: Some(vec![prefix, name]), wrap: TextWrap::Wrap)
                View(flex_direction: FlexDirection::Row) {
                    Spinner
                    Text(content: " Restarting MCP server process".to_string(), wrap: TextWrap::Wrap)
                }
                Text(content: "This may take a few moments.".to_string(), color: theme.inactive, wrap: TextWrap::Wrap)
            }
        }.into_any();
    }

    let capitalized = capitalize(&server.name);
    let (status_icon, status_text) = status_parts(server.official_client_type());
    let status_color = match server.official_client_type() {
        McpServerConnectionType::Connected => theme.success,
        McpServerConnectionType::Disabled | McpServerConnectionType::Pending => theme.inactive,
        McpServerConnectionType::NeedsAuth | McpServerConnectionType::Failed => theme.error,
    };
    let options = actions
        .iter()
        .copied()
        .map(|action| option_for_action(action, &server))
        .collect::<Vec<_>>();
    let command = server.config.command.clone().unwrap_or_default();

    // Each label keeps its row's width and the value after it wraps in the
    // rest. CC's label gives up a column too when the value is long, so its
    // trailing space goes (`Args:-I …`).
    element! {
        View(flex_direction: FlexDirection::Column) {
            View(
                flex_direction: FlexDirection::Column,
                border_style: if props.borderless { BorderStyle::None } else { BorderStyle::Round },
                padding_left: 1u32,
                padding_right: 1u32,
            ) {
                View(margin_bottom: 1u32) {
                    Text(content: format!("{capitalized} MCP Server"), weight: Weight::Bold, wrap: TextWrap::Wrap)
                }
                View(flex_direction: FlexDirection::Column) {
                    View(flex_direction: FlexDirection::Row) {
                        Text(content: "Status: ".to_string(), weight: Weight::Bold, wrap: TextWrap::NoWrap)
                        Text(content: status_icon.to_string(), color: status_color, wrap: TextWrap::NoWrap)
                        Text(content: format!(" {status_text}"), wrap: TextWrap::NoWrap)
                    }
                    View(flex_direction: FlexDirection::Row) {
                        Text(content: "Command: ".to_string(), weight: Weight::Bold, wrap: TextWrap::NoWrap)
                        Text(content: command, color: theme.inactive, wrap: TextWrap::Wrap)
                    }
                    #(if server.config.args.is_empty() { None } else { Some(element! {
                        View(flex_direction: FlexDirection::Row) {
                            Text(content: "Args: ".to_string(), weight: Weight::Bold, wrap: TextWrap::NoWrap)
                            Text(content: server.config.args.join(" "), color: theme.inactive, wrap: TextWrap::Wrap)
                        }
                    })})
                    View(flex_direction: FlexDirection::Row) {
                        Text(content: "Config location: ".to_string(), weight: Weight::Bold, wrap: TextWrap::NoWrap)
                        Text(content: describe_mcp_config_file_path(server.scope), color: theme.inactive, wrap: TextWrap::Wrap)
                    }
                    #(if server.official_client_type() == McpServerConnectionType::Connected {
                        Some(element! {
                            CapabilitiesSection(
                                server_tools_count: server.tools.len(),
                                server_prompts_count: server.prompts_count,
                                server_resources_count: server.resources_count,
                            )
                        }.into_any())
                    } else { None })
                    #(if server.official_client_type() == McpServerConnectionType::Connected && !server.tools.is_empty() {
                        Some(element! {
                            View(flex_direction: FlexDirection::Row) {
                                Text(content: "Tools: ".to_string(), weight: Weight::Bold, wrap: TextWrap::NoWrap)
                                Text(content: format!("{} tools", server.tools.len()), color: theme.inactive, wrap: TextWrap::Wrap)
                            }
                        }.into_any())
                    } else { None })
                    View(margin_top: 1u32) {
                        MCPStdioServerMenuSelect(
                            options: options,
                            on_change: move |value: String| {
                                let action = actions
                                    .iter()
                                    .copied()
                                    .find(|action| format!("{action:?}") == value);
                                if let Some(action) = action {
                                    pending_action.set(Some(action));
                                }
                            },
                            on_cancel: move |_| pending_cancel.set(true),
                        )
                    }
                }
            }
            View(margin_top: 1u32) {
                #(if exit_state.pending {
                    Some(element! {
                        Text(
                            content: format!("Press {} again to exit", exit_state.key_name.unwrap_or("Ctrl-C")),
                            color: theme.inactive,
                            italic: true,
                            wrap: TextWrap::NoWrap,
                        )
                    }.into_any())
                } else {
                    Some(element! {
                        ContextProvider(value: Context::owned(KeyboardShortcutHintStyleContext { dim: false, italic: true, color: Some(theme.inactive) })) {
                            Byline {
                                KeyboardShortcutHint(shortcut: "↑↓".to_string(), action: "navigate".to_string())
                                KeyboardShortcutHint(shortcut: "Enter".to_string(), action: "select".to_string())
                                ConfigurableShortcutHint(
                                    action: "confirm:no".to_string(),
                                    context: "Confirmation".to_string(),
                                    fallback: "Esc".to_string(),
                                    description: "back".to_string(),
                                )
                            }
                        }
                    }.into_any())
                })
            }
        }
    }.into_any()
}

#[derive(Default, Props)]
struct MCPStdioServerMenuSelectProps<'a> {
    options: Vec<SelectOptionData>,
    on_change: HandlerMut<'a, String>,
    on_cancel: HandlerMut<'a, ()>,
}

/// Maps to CC `MCPStdioServerMenu.tsx:193-219`, the menu's `<Select>`: the
/// default five-row viewport, indexes and compact layout, `onChange` and
/// `onCancel={onCancel}`. L1 (inline Select state carrier, PORTING.md): it is
/// not mounted while reconnecting (`:111-124`), so its focus starts over
/// after, as CC's does.
#[component]
fn MCPStdioServerMenuSelect<'a>(
    props: &mut MCPStdioServerMenuSelectProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(5),
            values: props
                .options
                .iter()
                .map(|option| option.value.clone())
                .collect(),
            default_value: None,
            focus_value: None,
        },
    );
    let events = use_select_input(
        &mut hooks,
        state,
        UseSelectInputOptions {
            has_on_cancel: true,
            option_metas: props
                .options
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
            options: props.options.clone(),
            focused_index: navigation.focused_index().unwrap_or(0),
            selected_value: state.committed_value(),
            visible_option_count: navigation.visible_option_count,
            visible_from_index: navigation.visible_from_index,
            layout: SelectLayout::Compact,
        )
    }
}
