//! Maps to: CC `components/mcp/MCPListPanel.tsx`.
//!
//! This component preserves the official list grouping, heading labels, status
//! text, parsing diagnostics, empty-null behavior, and cancel output shape.
//! Selection/menu actions remain callback seams; no MCP client operations run here.

use super::mcp_parsing_warnings::McpParsingWarnings;
use super::types::{AgentMcpServerInfo, ServerInfo};
use crate::components::configurable_shortcut_hint::ConfigurableShortcutHint;
use crate::components::design_system::byline::Byline;
use crate::components::design_system::dialog::Dialog;
use crate::components::design_system::keyboard_shortcut_hint::{
    KeyboardShortcutHint, KeyboardShortcutHintStyleContext,
};
use crate::constants::figures;
use crate::services::mcp::types::{ConfigScope, McpServerConnectionType, Transport};
use crate::services::mcp::utils::describe_mcp_config_file_path;
use iocraft::prelude::*;
use std::collections::BTreeMap;

const SCOPE_ORDER: [ConfigScope; 4] = [
    ConfigScope::Project,
    ConfigScope::Local,
    ConfigScope::User,
    ConfigScope::Enterprise,
];

#[derive(Default, Props)]
pub struct MCPListPanelProps<'a> {
    pub servers: Vec<ServerInfo>,
    pub agent_servers: Vec<AgentMcpServerInfo>,
    pub on_select_server: HandlerMut<'a, ServerInfo>,
    pub on_select_agent_server: HandlerMut<'a, AgentMcpServerInfo>,
    pub on_complete: Handler<crate::types::command::LocalCommandUiDone>,
    /// Maps to official prop; currently retained for the state round-trip when
    /// returning from a server menu. The official component accepts it but does
    /// not use it in the visible list render.
    pub default_tab: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SelectableMcpItem {
    Server(ServerInfo),
    AgentServer(AgentMcpServerInfo),
}

/// Maps to: CC `components/mcp/MCPListPanel.tsx#getScopeHeading`.
pub fn get_scope_heading(scope: ConfigScope) -> (String, Option<String>) {
    match scope {
        ConfigScope::Project => (
            "Project MCPs".to_string(),
            Some(describe_mcp_config_file_path(scope)),
        ),
        ConfigScope::User => (
            "User MCPs".to_string(),
            Some(describe_mcp_config_file_path(scope)),
        ),
        ConfigScope::Local => (
            "Local MCPs".to_string(),
            Some(describe_mcp_config_file_path(scope)),
        ),
        ConfigScope::Enterprise => ("Enterprise MCPs".to_string(), None),
        ConfigScope::Dynamic => (
            "Built-in MCPs".to_string(),
            Some("always available".to_string()),
        ),
        ConfigScope::ClaudeAi | ConfigScope::Managed => (scope.as_str().to_string(), None),
    }
}

/// Maps to: CC `groupServersByScope(...)`.
pub fn group_servers_by_scope(servers: &[ServerInfo]) -> BTreeMap<ConfigScope, Vec<ServerInfo>> {
    let mut groups = BTreeMap::<ConfigScope, Vec<ServerInfo>>::new();
    for server in servers {
        groups.entry(server.scope).or_default().push(server.clone());
    }
    for group in groups.values_mut() {
        group.sort_by(|a, b| a.name.cmp(&b.name));
    }
    groups
}

pub fn selectable_servers_in_official_order(
    servers: &[ServerInfo],
    agent_servers: &[AgentMcpServerInfo],
) -> Vec<String> {
    let regular = servers
        .iter()
        .filter(|server| server.transport != Transport::ClaudeAiProxy)
        .cloned()
        .collect::<Vec<_>>();
    let groups = group_servers_by_scope(&regular);
    let mut names = Vec::new();
    for scope in SCOPE_ORDER {
        if let Some(scope_servers) = groups.get(&scope) {
            names.extend(scope_servers.iter().map(|server| server.name.clone()));
        }
    }
    let mut claude_ai = servers
        .iter()
        .filter(|server| server.transport == Transport::ClaudeAiProxy)
        .map(|server| server.name.clone())
        .collect::<Vec<_>>();
    claude_ai.sort();
    names.extend(claude_ai);
    names.extend(agent_servers.iter().map(|server| server.name.clone()));
    if let Some(dynamic_servers) = groups.get(&ConfigScope::Dynamic) {
        names.extend(dynamic_servers.iter().map(|server| server.name.clone()));
    }
    names
}

fn selectable_items_in_official_order(
    servers: &[ServerInfo],
    agent_servers: &[AgentMcpServerInfo],
) -> Vec<SelectableMcpItem> {
    let regular = servers
        .iter()
        .filter(|server| server.transport != Transport::ClaudeAiProxy)
        .cloned()
        .collect::<Vec<_>>();
    let groups = group_servers_by_scope(&regular);
    let mut items = Vec::new();
    for scope in SCOPE_ORDER {
        if let Some(scope_servers) = groups.get(&scope) {
            items.extend(scope_servers.iter().cloned().map(SelectableMcpItem::Server));
        }
    }
    let mut claude_ai = servers
        .iter()
        .filter(|server| server.transport == Transport::ClaudeAiProxy)
        .cloned()
        .collect::<Vec<_>>();
    claude_ai.sort_by(|a, b| a.name.cmp(&b.name));
    items.extend(claude_ai.into_iter().map(SelectableMcpItem::Server));
    items.extend(
        agent_servers
            .iter()
            .cloned()
            .map(SelectableMcpItem::AgentServer),
    );
    if let Some(dynamic_servers) = groups.get(&ConfigScope::Dynamic) {
        items.extend(
            dynamic_servers
                .iter()
                .cloned()
                .map(SelectableMcpItem::Server),
        );
    }
    items
}

/// Maps to: CC `MCPListPanel.tsx` `[...new Set(agentServers.flatMap(s =>
/// s.sourceAgents))]`: preserve first-seen source-agent order instead of
/// sorting alphabetically.
pub fn agent_source_order(agent_servers: &[AgentMcpServerInfo]) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut ordered = Vec::new();
    for server in agent_servers {
        for source in &server.source_agents {
            if seen.insert(source.clone()) {
                ordered.push(source.clone());
            }
        }
    }
    ordered
}

pub fn status_text(status: McpServerConnectionType, reconnect: Option<(u32, u32)>) -> &'static str {
    match status {
        McpServerConnectionType::Disabled => "disabled",
        McpServerConnectionType::Connected => "connected",
        McpServerConnectionType::Pending => {
            if reconnect.is_some() {
                "reconnecting…"
            } else {
                "connecting…"
            }
        }
        McpServerConnectionType::NeedsAuth => "needs authentication",
        McpServerConnectionType::Failed => "failed",
    }
}

fn status_icon(status: McpServerConnectionType) -> &'static str {
    let figures = figures::get();
    match status {
        McpServerConnectionType::Disabled | McpServerConnectionType::Pending => figures.radio_off,
        McpServerConnectionType::Connected => figures.tick,
        McpServerConnectionType::NeedsAuth => figures.triangle_up_outline,
        McpServerConnectionType::Failed => figures.cross,
    }
}

fn server_status_text(server: &ServerInfo) -> String {
    if server.official_client_type() == McpServerConnectionType::Pending {
        if let (Some(attempt), Some(max)) =
            (server.reconnect_attempt, server.max_reconnect_attempts)
        {
            return format!("reconnecting ({attempt}/{max})…");
        }
    }
    status_text(server.official_client_type(), None).to_string()
}

fn render_server_item(
    server: ServerInfo,
    index: usize,
    selected_index: usize,
    theme: crate::utils::theme::Theme,
) -> AnyElement<'static> {
    let figures = figures::get();
    let selected = selected_index == index;
    let pointer = if selected {
        format!("{} ", figures.pointer)
    } else {
        "  ".to_string()
    };
    let icon_color = match server.official_client_type() {
        McpServerConnectionType::Connected => theme.success,
        McpServerConnectionType::NeedsAuth => theme.warning,
        McpServerConnectionType::Failed => theme.error,
        McpServerConnectionType::Disabled | McpServerConnectionType::Pending => theme.inactive,
    };
    // CC `:215-225`: an unselected name has no colour of its own. Only the
    // name shrinks (PORTING `Ink row box holding wrapping text`).
    element! {
        View(flex_direction: FlexDirection::Row) {
            Text(content: pointer, color: selected.then_some(theme.suggestion), wrap: TextWrap::NoWrap)
            Text(content: server.name.clone(), color: selected.then_some(theme.suggestion))
            Text(content: " · ".to_string(), color: (!selected).then_some(theme.inactive), wrap: TextWrap::NoWrap)
            Text(content: status_icon(server.official_client_type()).to_string(), color: icon_color, wrap: TextWrap::NoWrap)
            Text(content: format!(" {}", server_status_text(&server)), color: (!selected).then_some(theme.inactive), wrap: TextWrap::NoWrap)
        }
    }.into_any()
}

fn render_agent_server_item(
    agent_server: AgentMcpServerInfo,
    index: usize,
    selected_index: usize,
    theme: crate::utils::theme::Theme,
) -> AnyElement<'static> {
    let figures = figures::get();
    let selected = selected_index == index;
    let pointer = if selected {
        format!("{} ", figures.pointer)
    } else {
        "  ".to_string()
    };
    let status = if agent_server.needs_auth {
        "may need auth"
    } else {
        "agent-only"
    };
    let icon = if agent_server.needs_auth {
        figures.triangle_up_outline
    } else {
        figures.radio_off
    };
    // CC `:237-248`, as the server rows above.
    element! {
        View(flex_direction: FlexDirection::Row) {
            Text(content: pointer, color: selected.then_some(theme.suggestion), wrap: TextWrap::NoWrap)
            Text(content: agent_server.name.clone(), color: selected.then_some(theme.suggestion))
            Text(content: " · ".to_string(), color: (!selected).then_some(theme.inactive), wrap: TextWrap::NoWrap)
            Text(content: icon.to_string(), color: if agent_server.needs_auth { theme.warning } else { theme.inactive }, wrap: TextWrap::NoWrap)
            Text(content: format!(" {status}"), color: (!selected).then_some(theme.inactive), wrap: TextWrap::NoWrap)
        }
    }.into_any()
}

#[component]
pub fn MCPListPanel<'a>(
    props: &mut MCPListPanelProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<crate::utils::theme::Theme>();
    let mut selected_index = hooks.use_state(|| 0usize);
    let servers = props.servers.clone();
    let agent_servers = props.agent_servers.clone();
    let total_servers = servers.len() + agent_servers.len();

    let selectable_items = selectable_items_in_official_order(&servers, &agent_servers);
    let selectable_count = selectable_items.len().max(1);
    let mut pending_selection = hooks.use_state(|| Option::<SelectableMcpItem>::None);
    let mut pending_complete = hooks.use_state(|| Option::<String>::None);
    let runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    let handlers: crate::keybindings::use_keybinding::KeybindingHandlers = vec![
        (
            "confirm:previous".to_string(),
            Box::new(move || {
                let current = selected_index.get();
                selected_index.set(if current == 0 {
                    selectable_count - 1
                } else {
                    current - 1
                });
                true
            }),
        ),
        (
            "confirm:next".to_string(),
            Box::new(move || {
                let current = selected_index.get();
                selected_index.set(if current + 1 >= selectable_count {
                    0
                } else {
                    current + 1
                });
                true
            }),
        ),
        ("confirm:yes".to_string(), {
            let selectable_items = selectable_items.clone();
            Box::new(move || {
                if let Some(item) = selectable_items.get(selected_index.get()) {
                    pending_selection.set(Some(item.clone()));
                }
                true
            })
        }),
        (
            "confirm:no".to_string(),
            Box::new(move || {
                pending_complete.set(Some("MCP dialog dismissed".to_string()));
                true
            }),
        ),
    ];
    crate::keybindings::use_keybinding::use_keybindings(
        &mut hooks,
        runtime,
        handlers,
        crate::keybindings::types::ContextName::Confirmation,
        move || total_servers > 0,
    );

    if total_servers == 0 {
        return element! { View {} };
    }

    let pending_complete_value = { pending_complete.read().clone() };
    // CC MCPListPanel.tsx:134-138 `handleCancel`: `{ display: 'system' }`.
    // The list's only completion is that cancel (both of its setters).
    if let Some(message) = pending_complete_value {
        pending_complete.set(None);
        (props.on_complete)(crate::types::command::LocalCommandUiDone {
            result: Some(message),
            display: Some(crate::types::command::CommandResultDisplay::System),
            ..Default::default()
        });
    }
    let pending_selection_value = { pending_selection.read().clone() };
    if let Some(selection) = pending_selection_value {
        pending_selection.set(None);
        match selection {
            SelectableMcpItem::Server(server) => (props.on_select_server)(server),
            SelectableMcpItem::AgentServer(agent_server) => {
                (props.on_select_agent_server)(agent_server)
            }
        }
    }

    let regular = servers
        .iter()
        .filter(|server| server.transport != Transport::ClaudeAiProxy)
        .cloned()
        .collect::<Vec<_>>();
    let groups = group_servers_by_scope(&regular);
    let claude_ai_servers = {
        let mut list = servers
            .iter()
            .filter(|server| server.transport == Transport::ClaudeAiProxy)
            .cloned()
            .collect::<Vec<_>>();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        list
    };
    let dynamic_servers = groups
        .get(&ConfigScope::Dynamic)
        .cloned()
        .unwrap_or_default();
    let mut flat_index = 0usize;
    let has_failed_clients = servers
        .iter()
        .any(|server| server.official_client_type() == McpServerConnectionType::Failed);
    // CC `MCPListPanel.tsx:180` `isDebugMode()`: any of the launch's debug
    // switches, or /debug mid-session.
    let debug_mode = crate::utils::debug::is_debug_mode();

    element! {
        View(flex_direction: FlexDirection::Column) {
            McpParsingWarnings()
            Dialog(
                title: "Manage MCP servers".to_string(),
                subtitle: Some(format!("{total_servers} {}", if total_servers == 1 { "server" } else { "servers" })),
                color: Some(theme.permission),
                hide_input_guide: true,
                on_cancel: move |_| pending_complete.set(Some("MCP dialog dismissed".to_string())),
            ) {
                View(flex_direction: FlexDirection::Column) {
                    #(SCOPE_ORDER.into_iter().filter_map(|scope| {
                        let servers_for_scope = groups.get(&scope)?.clone();
                        let (label, path) = get_scope_heading(scope);
                        let start_index = flat_index;
                        flat_index += servers_for_scope.len();
                        // CC `:270-274`: the bold label and the dimmed path take
                        // Ink's default `wrap`. Only the path shrinks (PORTING
                        // `Ink row box holding wrapping text`); the label keeps
                        // its width.
                        Some(element! {
                            View(flex_direction: FlexDirection::Column, margin_bottom: 1u32) {
                                View(padding_left: 2u32, flex_direction: FlexDirection::Row) {
                                    View(flex_shrink: 0.0f32) {
                                        Text(content: label, weight: Weight::Bold)
                                    }
                                    #(path.map(|path| element! { Text(content: format!(" ({path})"), color: theme.inactive, wrap: TextWrap::Wrap) }))
                                }
                                #(servers_for_scope.into_iter().enumerate().map(|(offset, server)| {
                                    render_server_item(server, start_index + offset, selected_index.get(), theme)
                                }))
                            }
                        })
                    }))
                    #(if claude_ai_servers.is_empty() { None } else {
                        let start_index = flat_index;
                        flat_index += claude_ai_servers.len();
                        Some(element! {
                            View(flex_direction: FlexDirection::Column, margin_bottom: 1u32) {
                                View(padding_left: 2u32) { Text(content: "claude.ai".to_string(), weight: Weight::Bold, wrap: TextWrap::Wrap) }
                                #(claude_ai_servers.into_iter().enumerate().map(|(offset, server)| render_server_item(server, start_index + offset, selected_index.get(), theme)))
                            }
                        })
                    })
                    #(if agent_servers.is_empty() { None } else {
                        let start_index = flat_index;
                        flat_index += agent_servers.len();
                        let source_agents = agent_source_order(&agent_servers);
                        Some(element! {
                            View(flex_direction: FlexDirection::Column, margin_bottom: 1u32) {
                                View(padding_left: 2u32) { Text(content: "Agent MCPs".to_string(), weight: Weight::Bold, wrap: TextWrap::Wrap) }
                                #(source_agents.into_iter().map(|agent_name| {
                                    let rows = agent_servers.iter().enumerate().filter_map(|(offset, agent_server)| {
                                        agent_server.source_agents.contains(&agent_name).then(|| (offset, agent_server.clone()))
                                    }).collect::<Vec<_>>();
                                    element! {
                                        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
                                            View(padding_left: 2u32) { Text(content: format!("@{agent_name}"), color: theme.inactive, wrap: TextWrap::Wrap) }
                                            #(rows.into_iter().map(|(offset, agent_server)| render_agent_server_item(agent_server, start_index + offset, selected_index.get(), theme)))
                                        }
                                    }
                                }))
                            }
                        })
                    })
                    #(if dynamic_servers.is_empty() { None } else {
                        let start_index = flat_index;
                        let heading = get_scope_heading(ConfigScope::Dynamic);
                        // CC `:313-319`: same heading shape as the scope groups.
                        Some(element! {
                            View(flex_direction: FlexDirection::Column, margin_bottom: 1u32) {
                                View(padding_left: 2u32, flex_direction: FlexDirection::Row) {
                                    View(flex_shrink: 0.0f32) {
                                        Text(content: heading.0, weight: Weight::Bold)
                                    }
                                    #(heading.1.map(|path| element! { Text(content: format!(" ({path})"), color: theme.inactive, wrap: TextWrap::Wrap) }))
                                }
                                #(dynamic_servers.into_iter().enumerate().map(|(offset, server)| render_server_item(server, start_index + offset, selected_index.get(), theme)))
                            }
                        })
                    })
                    View(flex_direction: FlexDirection::Column) {
                        #(if has_failed_clients {
                            // CC `:328-332`: a wrapping `<Text dimColor>`.
                            Some(element! { Text(content: if debug_mode { "※ Error logs shown inline with --debug".to_string() } else { "※ Run claude --debug to see error logs".to_string() }, color: theme.inactive, wrap: TextWrap::Wrap) })
                        } else { None })
                        // CC `:334-339`: the Link inside `<Text dimColor>`
                        // takes its `inactive` foreground.
                        Text(
                            segments: Some({
                                let mut link = link_segment(
                                    "https://code.claude.com/docs/en/mcp".to_string(),
                                    None,
                                    None,
                                    None,
                                );
                                link.styles.color = Some(theme.inactive);
                                let mut text = StyledSegment::new(" for help");
                                text.styles.color = Some(theme.inactive);
                                vec![link, text]
                            }),
                            wrap: TextWrap::Wrap,
                        )
                    }
                }
            }
            View(padding_left: 1u32, padding_right: 1u32) {
                ContextProvider(value: Context::owned(KeyboardShortcutHintStyleContext { dim: false, italic: true, color: Some(theme.inactive) })) {
                    Byline {
                        KeyboardShortcutHint(shortcut: "↑↓".to_string(), action: "navigate".to_string())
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
    use crate::components::mcp::types::mcp_client_state_from_parts;
    use crate::services::mcp::types::{ScopedMcpServerConfig, Transport};
    use crate::utils::theme;

    fn server(name: &str, scope: ConfigScope, status: McpServerConnectionType) -> ServerInfo {
        ServerInfo {
            name: name.to_string(),
            client: mcp_client_state_from_parts(status, Vec::new(), 0, None, None),
            client_type: status,
            scope,
            transport: Transport::Stdio,
            is_authenticated: None,
            config: ScopedMcpServerConfig {
                name: None,
                scope,
                transport: Transport::Stdio,
                command: Some("cmd".to_string()),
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
        }
    }

    #[test]
    fn mcp_list_panel_agent_source_order_preserves_official_first_seen_order() {
        let first = AgentMcpServerInfo {
            name: "shared".to_string(),
            transport: Transport::Http,
            url: Some("https://example.com".to_string()),
            command: None,
            source_agents: vec!["zeta".to_string(), "alpha".to_string()],
            needs_auth: true,
            is_authenticated: false,
        };
        let second = AgentMcpServerInfo {
            name: "other".to_string(),
            transport: Transport::Stdio,
            url: None,
            command: Some("server".to_string()),
            source_agents: vec!["alpha".to_string(), "beta".to_string()],
            needs_auth: false,
            is_authenticated: false,
        };
        assert_eq!(
            agent_source_order(&[first, second]),
            vec!["zeta".to_string(), "alpha".to_string(), "beta".to_string()]
        );
    }

    /// CC `MCPListPanel.tsx:180` `isDebugMode()`: with a failed server the
    /// footer says how to see its errors, and once /debug has turned debug
    /// on mid-session it says they are shown inline.
    #[test]
    fn mcp_list_panel_failed_server_hint_follows_debug_mode_like_official() {
        let _guard = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let _env = ["DEBUG", "DEBUG_SDK", "CLAUDE_CODE_DEBUG"]
            .map(crate::utils::test_env::EnvVarGuard::unset);
        let render = || {
            element! {
                ContextProvider(value: Context::owned(*theme::current())) {
                    MCPListPanel(
                        servers: vec![server("filesystem", ConfigScope::Project, McpServerConnectionType::Failed)],
                        agent_servers: Vec::new(),
                    )
                }
            }
            .render(Some(120))
            .to_string()
        };
        let before = render();
        assert!(
            before.contains("※ Run claude --debug to see error logs"),
            "canvas=\n{before}"
        );
        crate::utils::debug::enable_debug_logging();
        let after = render();
        assert!(
            after.contains("※ Error logs shown inline with --debug"),
            "canvas=\n{after}"
        );
    }
}
