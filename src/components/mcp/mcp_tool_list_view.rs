//! Maps to: CC `components/mcp/MCPToolListView.tsx`.
//!
//! This is a read-only view over already-known MCP tool metadata. It does not
//! discover tools or call MCP clients.

use super::types::{McpToolInfo, ServerInfo, mcp_client_state_from_parts};
use crate::components::configurable_shortcut_hint::ConfigurableShortcutHint;
use crate::components::custom_select::select::{Select, SelectLayout, SelectOptionData};
use crate::components::custom_select::{
    SelectInputOptionMeta, UseSelectInputOptions, UseSelectStateProps, use_select_input,
    use_select_state,
};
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

    // CC also sets a `descriptionColor` (`:57-61`), which Select never reads.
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
    // The tool picked and the back asked for, handed from the Select's and
    // the Dialog's handlers to this body, which holds the callbacks.
    let mut pending_select = hooks.use_state(|| Option::<usize>::None);
    let mut pending_back = hooks.use_state(|| false);
    if pending_back.get() {
        pending_back.set(false);
        (props.on_back)(());
    }
    // CC `:92-98`: `serverTools[index]`, and only a tool that exists.
    if let Some(index) = pending_select.get() {
        pending_select.set(None);
        if index < tool_count {
            (props.on_select_tool)(index);
        }
    }

    let theme = *hooks.use_context::<crate::utils::theme::Theme>();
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
            on_cancel: move |_| pending_back.set(true),
        ) {
            #(if options.is_empty() {
                Some(element! { Text(content: "No tools available".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap) }.into_any())
            } else {
                Some(element! {
                    MCPToolListViewSelect(
                        options: options,
                        on_change: move |index: usize| pending_select.set(Some(index)),
                        on_cancel: move |_| pending_back.set(true),
                    )
                }.into_any())
            })
        }
    }
}

#[derive(Default, Props)]
struct MCPToolListViewSelectProps<'a> {
    options: Vec<SelectOptionData>,
    on_change: HandlerMut<'a, usize>,
    on_cancel: HandlerMut<'a, ()>,
}

/// Maps to CC `MCPToolListView.tsx:90-100`, the `<Select>` inside the
/// Dialog: the default five-row viewport, indexes and compact layout,
/// `onChange` taking `parseInt(value)` and `onCancel={onBack}`. L1 (inline
/// Select state carrier, PORTING.md): its hooks live in a child of the
/// Dialog, so it sees a key before the Dialog's cancel, as CC's child-first
/// listeners do; `select:*` bindings, number keys and paging come from the
/// shared `use_select_input`.
#[component]
fn MCPToolListViewSelect<'a>(
    props: &mut MCPToolListViewSelectProps<'a>,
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
    if let Some(index) = events
        .take_accepted()
        .and_then(|value| value.parse::<usize>().ok())
    {
        (props.on_change)(index);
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
