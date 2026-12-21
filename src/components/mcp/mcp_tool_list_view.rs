//! Maps to: CC `components/mcp/MCPToolListView.tsx`.
//!
//! This is a read-only view over already-known MCP tool metadata. It does not
//! discover tools or call MCP clients.

use super::types::{McpToolInfo, ServerInfo, mcp_client_state_from_parts};
use crate::components::configurable_shortcut_hint::ConfigurableShortcutHint;
use crate::components::custom_select::select::{Select, SelectLayout, SelectOptionData};
use crate::components::design_system::byline::Byline;
use crate::components::design_system::dialog::Dialog;
use crate::components::design_system::keyboard_shortcut_hint::KeyboardShortcutHint;
use crate::services::mcp::mcp_string_utils::{extract_mcp_tool_display_name, get_mcp_display_name};
use crate::services::mcp::types::McpServerConnectionType;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct MCPToolListViewProps<'a> {
    pub server: Option<ServerInfo>,
    pub on_select_tool: HandlerMut<'a, usize>,
    pub on_back: HandlerMut<'a, ()>,
}

/// Maps to: CC `MCPToolListView.tsx` `serverTools` memo: disconnected
/// servers show no tools even if a stale menu snapshot still carries them.
pub fn tools_for_tool_list_server(server: &ServerInfo) -> Vec<McpToolInfo> {
    if server.official_client_type() != McpServerConnectionType::Connected {
        Vec::new()
    } else {
        server.tools.clone()
    }
}

pub fn tool_option_for_server(
    tool: &McpToolInfo,
    server_name: &str,
    index: usize,
) -> SelectOptionData {
    let tool_name = get_mcp_display_name(&tool.name, server_name);
    let full_display_name = tool.user_facing_name.as_deref().unwrap_or(&tool_name);
    let display_name = extract_mcp_tool_display_name(full_display_name);

    let mut annotations = Vec::new();
    if tool.is_read_only {
        annotations.push("read-only");
    }
    if tool.is_destructive {
        annotations.push("destructive");
    }
    if tool.is_open_world {
        annotations.push("open-world");
    }

    SelectOptionData {
        label: display_name,
        value: index.to_string(),
        description: (!annotations.is_empty()).then(|| annotations.join(", ")),
        // CC passes no `dimDescription`: Select's default dims it.
        dim_description: true,
        disabled: false,
        input: None,
    }
}

#[component]
pub fn MCPToolListView<'a>(
    props: &mut MCPToolListViewProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let server = props.server.clone().unwrap_or_else(|| ServerInfo {
        name: String::new(),
        client: mcp_client_state_from_parts(
            crate::services::mcp::types::McpServerConnectionType::Pending,
            Vec::new(),
            0,
            None,
            None,
        ),
        client_type: crate::services::mcp::types::McpServerConnectionType::Pending,
        scope: crate::services::mcp::types::ConfigScope::Project,
        transport: crate::services::mcp::types::Transport::Stdio,
        is_authenticated: None,
        config: crate::services::mcp::types::ScopedMcpServerConfig {
            name: None,
            scope: crate::services::mcp::types::ConfigScope::Project,
            transport: crate::services::mcp::types::Transport::Stdio,
            command: None,
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            url: None,
            headers: std::collections::BTreeMap::new(),
            headers_helper: None,
            oauth: None,
            ide_running_in_windows: None,
            ide_name: None,
            auth_token: None,
            id: None,
            plugin_source: None,
        },
        reconnect_attempt: None,
        max_reconnect_attempts: None,
        tools: Vec::new(),
        prompts_count: 0,
        resources_count: 0,
    });
    let tools = tools_for_tool_list_server(&server);
    let tool_count = tools.len();
    // CC's Select owns its focus and five-row viewport
    // (`use-select-navigation.ts`); the keys below drive the same reducer, so
    // the viewport follows the focus past the fifth tool.
    let navigation = crate::components::custom_select::use_select_navigation::use_select_navigation(
        &mut hooks,
        crate::components::custom_select::use_select_navigation::UseSelectNavigationProps {
            visible_option_count: Some(5),
            values: (0..tool_count).map(|index| index.to_string()).collect(),
            initial_focus_value: None,
            focus_value: None,
        },
    );
    let mut pending_select = hooks.use_state(|| Option::<usize>::None);
    let mut pending_back = hooks.use_state(|| false);

    hooks.use_propagated_terminal_events({
        let tools = tools.clone();
        move |event| match event.event() {
            TerminalEvent::Key(KeyEvent { code, kind, .. }) if *kind != KeyEventKind::Release => {
                match code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        navigation.focus_previous_option();
                        event.stop_propagation();
                    }
                    KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                        navigation.focus_next_option();
                        event.stop_propagation();
                    }
                    // CC `use-select-input.ts:233-239`.
                    KeyCode::PageDown => {
                        navigation.focus_next_page();
                        event.stop_propagation();
                    }
                    KeyCode::PageUp => {
                        navigation.focus_previous_page();
                        event.stop_propagation();
                    }
                    KeyCode::Enter => {
                        let focused = navigation.snapshot().focused_index();
                        if let Some(index) = focused.filter(|index| *index < tools.len()) {
                            pending_select.set(Some(index));
                        }
                        event.stop_propagation();
                    }
                    // CC `use-select-input.ts:255-281`: a number picks its row
                    // (`onChange` only: the focus stays, the key goes on).
                    KeyCode::Char(character) => {
                        let index =
                            crate::components::custom_select::use_select_input::normalize_digit(
                                *character,
                            )
                            .and_then(|digit| (digit as usize).checked_sub(1))
                            .filter(|index| *index < tools.len());
                        if let Some(index) = index {
                            pending_select.set(Some(index));
                        }
                    }
                    KeyCode::Esc => {
                        pending_back.set(true);
                        event.stop_propagation();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    });

    if pending_back.get() {
        pending_back.set(false);
        (props.on_back)(());
    }
    let pending_select_value = { pending_select.read().clone() };
    if let Some(index) = pending_select_value {
        pending_select.set(None);
        (props.on_select_tool)(index);
    }

    let mut pending_dialog_back = hooks.use_state(|| false);
    if pending_dialog_back.get() {
        pending_dialog_back.set(false);
        (props.on_back)(());
    }

    let theme = *hooks.use_context::<crate::utils::theme::Theme>();
    let navigation_snapshot = navigation.snapshot();
    let options = tools
        .iter()
        .enumerate()
        .map(|(index, tool)| tool_option_for_server(tool, &server.name, index))
        .collect::<Vec<_>>();

    element! {
        Dialog(
            title: format!("Tools for {}", server.name),
            subtitle: Some(format!("{tool_count} {}", if tool_count == 1 { "tool" } else { "tools" })),
            hide_input_guide: false,
            input_guide_children: vec![element! {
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
            }.into_any()],
            on_cancel: move |_| pending_dialog_back.set(true),
        ) {
            #(if options.is_empty() {
                Some(element! { Text(content: "No tools available".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap) }.into_any())
            } else {
                Some(element! {
                    Select(
                        options: options,
                        focused_index: navigation_snapshot.focused_index().unwrap_or(0),
                        visible_from_index: navigation_snapshot.visible_from_index,
                        visible_option_count: 5usize,
                        // CC `MCPToolListView.tsx` sets no `hideIndexes`.
                        layout: SelectLayout::Compact,
                    )
                }.into_any())
            })
        }
    }
}
