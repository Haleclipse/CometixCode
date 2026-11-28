//! Maps to: CC `components/mcp/MCPSettings.tsx`.
//!
//! This component owns the official MCP settings view-state boundary and builds
//! `ServerInfo` from `AppState.mcp`. It does not start clients, open OAuth
//! flows, list tools/resources, or write config.

use super::mcp_agent_server_menu::MCPAgentServerMenu;
use super::mcp_list_panel::MCPListPanel;
use super::mcp_remote_server_menu::MCPRemoteServerMenu;
use super::mcp_stdio_server_menu::MCPStdioServerMenu;
use super::mcp_tool_detail_view::MCPToolDetailView;
use super::mcp_tool_list_view::MCPToolListView;
use super::types::{
    MCPViewState, McpToolInfo, McpToolParameterInfo, ServerInfo, mcp_client_state_from_parts,
};
use crate::services::mcp::types::{
    McpServerConnection, McpServerConnectionType, ScopedMcpServerConfig, Transport,
};
use iocraft::prelude::*;
use std::collections::BTreeMap;

fn parameter_infos_from_schema(schema: &serde_json::Value) -> Vec<McpToolParameterInfo> {
    let required = schema
        .get("required")
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect::<std::collections::BTreeSet<_>>()
        })
        .unwrap_or_default();
    let Some(properties) = schema.get("properties").and_then(|value| value.as_object()) else {
        return Vec::new();
    };
    properties
        .iter()
        .map(|(name, value)| McpToolParameterInfo {
            name: name.clone(),
            type_name: value
                .get("type")
                .and_then(|value| value.as_str())
                .unwrap_or("unknown")
                .to_string(),
            description: value
                .get("description")
                .and_then(|value| value.as_str())
                .map(str::to_string),
            required: required.contains(name),
        })
        .collect()
}

/// An `mcp.tools` entry as CC's tool views read it, off the tool itself:
/// `userFacingName()` (`MCPToolListView.tsx:36-42`, `MCPToolDetailView.tsx`),
/// i.e. the FULL `` `${client.name} - ${displayName} (MCP)` `` string that
/// `extractMcpToolDisplayName` then parses; `description()`; and the three
/// annotation methods.
impl From<&crate::types::tools::Tool> for McpToolInfo {
    fn from(tool: &crate::types::tools::Tool) -> Self {
        Self {
            name: tool.name.clone(),
            user_facing_name: tool.mcp_user_facing_name(),
            description: Some(tool.mcp_description.clone()),
            is_read_only: tool.mcp_annotations.read_only_hint,
            is_destructive: tool.mcp_annotations.destructive_hint,
            is_open_world: tool.mcp_annotations.open_world_hint,
            parameters: parameter_infos_from_schema(&tool.input_schema),
        }
    }
}

pub const NO_MCP_SERVERS_CONFIGURED: &str = "No MCP servers configured. Please run /doctor if this is unexpected. Otherwise, run `claude mcp --help` or visit https://code.claude.com/docs/en/mcp to learn more.";

#[derive(Default, Props)]
pub struct MCPSettingsProps {
    /// CC `onComplete`, the command's onDone, handed down to every panel.
    pub on_complete: Handler<crate::types::command::LocalCommandUiDone>,
}

/// Maps to: CC `components/mcp/MCPSettings.tsx:56-83`, `prepareServers`'
/// `isAuthenticated` for one client: an SSE or HTTP server is authenticated
/// with OAuth tokens — its provider's `tokens()`, which may refresh them —
/// with session auth while connected, or while connected with tools; a
/// claude.ai proxy is not; any other has none. A credential refusal from
/// `tokens()` counts as no tokens.
async fn remote_server_authentication_state_for_settings(
    name: &str,
    config: &ScopedMcpServerConfig,
    client_type: McpServerConnectionType,
    tools_count: usize,
) -> Option<bool> {
    match config.transport {
        Transport::Sse | Transport::Http => {
            let has_oauth_tokens =
                crate::services::mcp::auth::ClaudeAuthProvider::new(name, config)
                    .tokens()
                    .await
                    .ok()
                    .flatten()
                    .is_some();
            let has_session_auth = client_type == McpServerConnectionType::Connected
                && crate::utils::session_ingress_auth::get_session_ingress_auth_token().is_some();
            let has_tools_and_connected =
                client_type == McpServerConnectionType::Connected && tools_count > 0;
            Some(has_oauth_tokens || has_session_auth || has_tools_and_connected)
        }
        Transport::ClaudeAiProxy => Some(false),
        _ => None,
    }
}

/// Maps to: CC `components/mcp/MCPSettings.tsx:46-131` `prepareServers`, the
/// part that awaits: every filtered client's `isAuthenticated`, by name. The
/// clients `prepareServers` saw are the keys, so a client that arrives later
/// waits for the next preparation, as CC's `servers` state does.
pub async fn prepare_servers_authentication(
    mcp: &crate::state::app_state_store::McpState,
) -> BTreeMap<String, Option<bool>> {
    let clients = mcp.clients.iter().filter(|client| client.name() != "ide");
    futures::future::join_all(clients.map(|client| async move {
        let name = client.name().to_owned();
        let tools_count =
            crate::services::mcp::utils::filter_tools_by_server(&mcp.tools, &name).len();
        let is_authenticated = remote_server_authentication_state_for_settings(
            &name,
            client.config(),
            client.connection_type(),
            tools_count,
        )
        .await;
        (name, is_authenticated)
    }))
    .await
    .into_iter()
    .collect()
}

/// Maps to CC `MCPSettings.tsx` consuming the already-flattened
/// `mcp.tools`/`mcp.commands` arrays, without authentication: the servers'
/// `isAuthenticated` is `prepareServers`' ([`prepare_servers_authentication`]).
pub fn server_infos_from_mcp_state(
    mcp: &crate::state::app_state_store::McpState,
) -> Vec<ServerInfo> {
    server_infos_from_capability_arrays(
        &mcp.clients,
        &mcp.tools,
        &mcp.commands,
        &mcp.resources,
        &BTreeMap::new(),
    )
}

/// Maps to: CC `components/mcp/MCPSettings.tsx:46-117`: `filteredClients`
/// (every client but `ide`, by name), each projected by the nested
/// `prepareServers` without precomputing the remote menu's Claude.ai
/// authentication URL; `authentication` holds what the last preparation
/// found for each, a client it did not see having none.
fn server_infos_from_capability_arrays(
    runtime_servers: &[McpServerConnection],
    runtime_tools: &[crate::types::tools::Tool],
    runtime_commands: &[crate::commands::Command],
    runtime_resources: &BTreeMap<String, Vec<crate::services::mcp::types::ServerResource>>,
    authentication: &BTreeMap<String, Option<bool>>,
) -> Vec<ServerInfo> {
    let mut servers = runtime_servers
        .iter()
        .filter(|server| server.name() != "ide")
        .map(|server| {
            let name = server.name().to_owned();
            let config = server.config().clone();
            let client_type = server.connection_type();
            let tools = crate::services::mcp::utils::filter_tools_by_server(runtime_tools, &name)
                .iter()
                .map(McpToolInfo::from)
                .collect::<Vec<_>>();
            let resources_count = runtime_resources.get(&name).map_or(0, Vec::len);
            let client = mcp_client_state_from_parts(
                client_type,
                tools.clone(),
                resources_count,
                match server {
                    McpServerConnection::Failed(failed) => failed.error.clone(),
                    _ => None,
                },
                None,
            );
            let (reconnect_attempt, max_reconnect_attempts) = match server {
                McpServerConnection::Pending(pending) => {
                    (pending.reconnect_attempt, pending.max_reconnect_attempts)
                }
                _ => (None, None),
            };
            let is_authenticated = authentication.get(&name).copied().flatten();
            // CC's server menus count `filterMcpPromptsByServer(mcp.commands,
            // name)` (`MCPRemoteServerMenu.tsx:277`, `MCPStdioServerMenu.tsx:75`).
            let prompts_count =
                crate::services::mcp::utils::filter_mcp_prompts_by_server(runtime_commands, &name)
                    .len();
            // `MCPSettings.tsx:89-116`: claudeai-proxy, sse and http keep
            // their transport; every other server is shown as stdio.
            let transport = match config.transport {
                Transport::ClaudeAiProxy | Transport::Sse | Transport::Http => config.transport,
                _ => Transport::Stdio,
            };
            ServerInfo {
                name,
                client,
                client_type,
                scope: config.scope,
                transport,
                is_authenticated,
                config,
                reconnect_attempt,
                max_reconnect_attempts,
                tools,
                prompts_count,
                resources_count,
            }
        })
        .collect::<Vec<_>>();
    servers.sort_by(|a, b| a.name.cmp(&b.name));
    servers
}

/// Maps to CC `MCPSettings.tsx` server-tools/detail render paths, where the
/// selected server name is kept in view state but tool data is read from live
/// `mcp.tools` every render.
fn latest_server_for_view_state(servers: &[ServerInfo], server: ServerInfo) -> ServerInfo {
    servers
        .iter()
        .find(|candidate| candidate.name == server.name)
        .cloned()
        .unwrap_or(server)
}

fn latest_tool_for_detail(
    servers: &[ServerInfo],
    server: ServerInfo,
    tool_index: usize,
) -> (ServerInfo, Option<McpToolInfo>) {
    let server = latest_server_for_view_state(servers, server);
    let tool = server.tools.get(tool_index).cloned();
    (server, tool)
}

#[component]
pub fn MCPSettings(props: &MCPSettingsProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let mut view_state = hooks.use_state(MCPViewState::default);
    let did_complete_empty = hooks.use_state(|| false);
    // Maps to: CC `MCPSettings.tsx` reading `useAppState(s => s.mcp)`.
    let runtime_mcp = crate::state::app_state::use_app_state(&mut hooks, |state| state.mcp.clone());

    // CC `servers` (`:38`), set when a `prepareServers` settles (`:46-131`):
    // the authentication it found, by client; none until the first settles.
    let mut prepared = hooks.use_state(|| None::<BTreeMap<String, Option<bool>>>);
    let preparations = hooks.use_const(|| {
        let (sender, receiver) =
            async_channel::unbounded::<std::sync::Arc<crate::state::app_state_store::McpState>>();
        (sender, std::sync::Arc::new(receiver))
    });
    // The effect's dependencies `[filteredClients, mcp.tools]`, as last seen.
    let prepared_for = hooks.use_const(|| {
        std::sync::Arc::new(std::sync::Mutex::new(
            None::<(Vec<McpServerConnection>, Vec<crate::types::tools::Tool>)>,
        ))
    });
    let filtered_clients = || {
        runtime_mcp
            .clients
            .iter()
            .filter(|client| client.name() != "ide")
    };
    let filtered_count = filtered_clients().count();
    {
        let mut prepared_for = prepared_for
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = prepared_for.as_ref().is_none_or(|(clients, tools)| {
            !clients.iter().eq(filtered_clients()) || *tools != runtime_mcp.tools
        });
        if changed {
            *prepared_for = Some((
                filtered_clients().cloned().collect(),
                runtime_mcp.tools.clone(),
            ));
            let _ = preparations.0.try_send(std::sync::Arc::clone(&runtime_mcp));
        }
    }
    hooks.use_future({
        let receiver = preparations.1.clone();
        async move {
            use futures::FutureExt;
            let Ok(mut mcp) = receiver.recv().await else {
                return;
            };
            loop {
                // A newer preparation starts at once and cancels this one's
                // result (`cancelled = true`); a refresh this one started
                // runs on regardless, as CC's promise does.
                futures::select! {
                    authentication = prepare_servers_authentication(&mcp).fuse() => {
                        prepared.set(Some(authentication));
                        let Ok(next) = receiver.recv().await else {
                            return;
                        };
                        mcp = next;
                    }
                    newer = receiver.recv().fuse() => {
                        let Ok(newer) = newer else {
                            return;
                        };
                        mcp = newer;
                    }
                }
            }
        }
    });
    let authentication = prepared.read().clone();
    let servers = match &authentication {
        Some(authentication) => server_infos_from_capability_arrays(
            &runtime_mcp.clients,
            &runtime_mcp.tools,
            &runtime_mcp.commands,
            &runtime_mcp.resources,
            authentication,
        )
        .into_iter()
        .filter(|server| authentication.contains_key(&server.name))
        .collect(),
        None => Vec::new(),
    };
    // Maps to CC `MCPSettings.tsx:33` `useAppState(s => s.agentDefinitions)` and
    // `:40-43` `extractAgentMcpServers(agentDefinitions.allAgents)`: the loaded
    // definitions in AppState, not a fresh load from disk on every render.
    let all_agents = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state.agent_definitions.all_agents.clone()
    });
    let agent_servers = crate::services::mcp::utils::extract_agent_mcp_servers(&all_agents);

    // CC `:133-137`: no servers yet while clients exist is still loading.
    let still_loading = servers.is_empty() && filtered_count > 0;
    let no_servers = !still_loading && servers.is_empty() && agent_servers.is_empty();
    hooks.use_effect(
        {
            let mut did_complete_empty = did_complete_empty;
            let on_complete = props.on_complete.clone();
            move || {
                // Maps to: CC `MCPSettings.tsx` `useEffect` no-server branch,
                // which calls `onComplete(NO_MCP_SERVERS_CONFIGURED)` instead
                // of rendering a no-client management panel.
                if no_servers && !did_complete_empty.get() {
                    did_complete_empty.set(true);
                    on_complete(crate::types::command::LocalCommandUiDone {
                        result: Some(NO_MCP_SERVERS_CONFIGURED.to_string()),
                        ..Default::default()
                    });
                } else if !no_servers && did_complete_empty.get() {
                    did_complete_empty.set(false);
                }
            }
        },
        no_servers,
    );
    if no_servers {
        return element! { View {} }.into_any();
    }

    let current_view_state = { view_state.read().clone() };
    match current_view_state {
        MCPViewState::List { default_tab } => {
            let mut select_state = view_state;
            let mut select_agent_state = view_state;
            element! {
                MCPListPanel(
                    servers: servers,
                    agent_servers: agent_servers,
                    default_tab: default_tab,
                    on_select_server: move |server: ServerInfo| {
                        select_state.set(MCPViewState::ServerMenu { server });
                    },
                    on_select_agent_server: move |agent_server| {
                        select_agent_state.set(MCPViewState::AgentServerMenu { agent_server });
                    },
                    on_complete: props.on_complete.clone(),
                )
            }
            .into_any()
        }
        MCPViewState::ServerMenu { server } => {
            // Keep the selected identity in view state, but source capability
            // counts/tool rows from the live flat MCP arrays every render.
            let server = latest_server_for_view_state(&servers, server);
            let default_tab = if server.transport == Transport::ClaudeAiProxy {
                "claude.ai".to_string()
            } else {
                "Claude Code".to_string()
            };
            if server.transport == Transport::Stdio {
                let mut cancel_state = view_state;
                let mut tools_state = view_state;
                let server_for_tools = server.clone();
                let default_tab_for_cancel = default_tab.clone();
                element! {
                    MCPStdioServerMenu(
                        server: Some(server),
                        on_view_tools: move |_| {
                            tools_state.set(MCPViewState::ServerTools { server: server_for_tools.clone() });
                        },
                        on_cancel: move |_| {
                            cancel_state.set(MCPViewState::List { default_tab: Some(default_tab_for_cancel.clone()) });
                        },
                        on_complete: props.on_complete.clone(),
                    )
                }
                .into_any()
            } else {
                let mut cancel_state = view_state;
                let mut tools_state = view_state;
                let server_for_tools = server.clone();
                let default_tab_for_cancel = default_tab.clone();
                element! {
                    MCPRemoteServerMenu(
                        server: Some(server),
                        on_view_tools: move |_| {
                            tools_state.set(MCPViewState::ServerTools { server: server_for_tools.clone() });
                        },
                        on_cancel: move |_| {
                            cancel_state.set(MCPViewState::List { default_tab: Some(default_tab_for_cancel.clone()) });
                        },
                        on_complete: props.on_complete.clone(),
                    )
                }
                .into_any()
            }
        }
        MCPViewState::ServerTools { server } => {
            // Maps to CC `MCPToolListView.tsx`: the tool list is derived from
            // live `mcp.tools` each render, not the stale server snapshot kept
            // inside view state.
            let server = latest_server_for_view_state(&servers, server);
            let mut back_state = view_state;
            let mut detail_state = view_state;
            let server_for_detail = server.clone();
            let server_for_back = server.clone();
            element! {
                MCPToolListView(
                    server: Some(server),
                    on_select_tool: move |tool_index: usize| {
                        detail_state.set(MCPViewState::ServerToolDetail {
                            server: server_for_detail.clone(),
                            tool_index,
                        });
                    },
                    on_back: move |_| {
                        back_state.set(MCPViewState::ServerMenu { server: server_for_back.clone() });
                    },
                )
            }
            .into_any()
        }
        MCPViewState::ServerToolDetail { server, tool_index } => {
            // Maps to CC `MCPSettings.tsx` `server-tool-detail`: re-read the
            // selected tool from live MCP tools by index and bounce back to
            // `server-tools` if it disappeared after a list_changed refresh.
            let (server, tool) = latest_tool_for_detail(&servers, server, tool_index);
            if tool.is_none() {
                view_state.set(MCPViewState::ServerTools { server });
                return element! { View {} }.into_any();
            }
            let mut back_state = view_state;
            let server_for_back = server.clone();
            element! {
                MCPToolDetailView(
                    tool: tool,
                    server: Some(server),
                    on_back: move |_| {
                        back_state.set(MCPViewState::ServerTools { server: server_for_back.clone() });
                    },
                )
            }
            .into_any()
        }
        MCPViewState::AgentServerMenu { agent_server } => {
            let mut cancel_state = view_state;
            element! {
                MCPAgentServerMenu(
                    agent_server: Some(agent_server),
                    on_cancel: move |_| {
                        cancel_state.set(MCPViewState::List { default_tab: Some("Agents".to_string()) });
                    },
                    on_complete: props.on_complete.clone(),
                )
            }
            .into_any()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::mcp::types::{ConfigScope, ServerResource};
    use futures::StreamExt;

    #[test]
    fn mcp_settings_no_servers_completes_instead_of_rendering_no_client_panel() {
        use futures::future::{Either, select};
        let (done_tx, done_rx) = async_channel::unbounded();
        let (done, frames) = futures::executor::block_on(async move {
            let mut app = element! {
                // Reads `state.mcp`. Default state IS the fixture here — this
                // test asserts the empty-server path completes instead of
                // rendering a panel, and default AppState has no MCP clients.
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || {
                        let done_tx = done_tx.clone();
                        element! {
                            MCPSettings(
                                on_complete: move |done| done_tx.try_send(done).expect("done channel open"),
                            )
                        }.into_any()
                    }),
                )
            };
            let mut render_loop = Box::pin(
                app.mock_terminal_render_loop(MockTerminalConfig::default().with_size(120, 24)),
            );
            // The onDone ends the wait: it need not change the frame.
            let mut frames = Vec::new();
            loop {
                match select(render_loop.next(), Box::pin(done_rx.recv())).await {
                    Either::Right((done, _)) => break (done.ok(), frames),
                    Either::Left((None, _)) => break (None, frames),
                    Either::Left((Some(canvas), _)) => frames.push(canvas.to_string()),
                }
            }
        });

        // CC MCPSettings.tsx:140: the default display.
        assert_eq!(
            done,
            Some(crate::types::command::LocalCommandUiDone {
                result: Some(NO_MCP_SERVERS_CONFIGURED.to_string()),
                ..Default::default()
            })
        );
        for text in &frames {
            assert!(!text.contains("Manage MCP servers"), "canvas=\n{text}");
            assert!(
                !text.contains("No MCP servers configured"),
                "canvas=\n{text}"
            );
        }
    }

    #[test]
    fn mcp_settings_consumes_flat_tools_and_commands_instead_of_nested_capability_lists() {
        let config = ScopedMcpServerConfig {
            name: None,
            scope: ConfigScope::Project,
            transport: Transport::Stdio,
            command: Some("docs-server".to_string()),
            args: Vec::new(),
            env: BTreeMap::new(),
            url: None,
            headers: BTreeMap::new(),
            headers_helper: None,
            oauth: None,
            ide_running_in_windows: None,
            ide_name: None,
            auth_token: None,
            id: None,
            plugin_source: None,
        };
        let server = McpServerConnection::connected_for_test("docs", config);
        let state = crate::state::app_state_store::McpState {
            plugin_reconnect_key: 0,
            clients: vec![server],
            // The flat `mcp.tools` entry, as `fetchToolsForClient` makes it.
            tools: vec![crate::services::mcp::client::mcp_tool_for_test(
                "docs",
                serde_json::json!({
                    "name": "search",
                    "description": "Search docs",
                    "inputSchema": {"type": "object"},
                    "annotations": {"title": "Search Docs", "readOnlyHint": true}
                }),
            )],
            commands: vec![crate::services::mcp::client::mcp_command_for_test(
                "docs",
                "summarize",
                Some("Summarize docs"),
                &[],
            )],
            resources: BTreeMap::from([(
                "docs".to_string(),
                vec![ServerResource {
                    server: "docs".to_string(),
                    uri: "docs://guide".to_string(),
                    name: "guide".to_string(),
                    description: None,
                    mime_type: Some("text/plain".to_string()),
                }],
            )]),
        };

        let infos = server_infos_from_mcp_state(&state);
        let docs = infos.iter().find(|server| server.name == "docs").unwrap();
        assert_eq!(docs.tools.len(), 1);
        assert_eq!(docs.tools[0].name, "mcp__docs__search");
        assert_eq!(
            docs.tools[0].user_facing_name.as_deref(),
            Some("docs - Search Docs (MCP)")
        );
        assert_eq!(docs.tools[0].description.as_deref(), Some("Search docs"));
        assert!(docs.tools[0].is_read_only);
        assert_eq!(docs.prompts_count, 1);
        assert_eq!(docs.resources_count, 1);
    }

    #[test]
    fn mcp_settings_lists_every_non_ide_client_record_sorted_by_name() {
        // CC `MCPSettings.tsx:46-52`: the list is `mcp.clients` minus `ide`,
        // sorted by name. A configured server that has not connected yet is
        // already a `pending` record there (`initializeServersAsPending`), so
        // each row's scope and status come from its own record.
        let filesystem_config = ScopedMcpServerConfig {
            scope: ConfigScope::Local,
            transport: Transport::Http,
            command: None,
            url: Some("https://example.com/mcp".to_string()),
            ..ScopedMcpServerConfig::stdio_for_test("unused")
        };
        let ide_config = ScopedMcpServerConfig {
            scope: ConfigScope::Dynamic,
            transport: Transport::SseIde,
            command: None,
            url: Some("http://127.0.0.1:1234/sse".to_string()),
            ide_name: Some("IDE".to_string()),
            ..ScopedMcpServerConfig::stdio_for_test("unused")
        };
        let state = crate::state::app_state_store::McpState {
            clients: vec![
                McpServerConnection::pending(
                    "zeta",
                    ScopedMcpServerConfig::stdio_for_test("zeta-mcp"),
                ),
                McpServerConnection::disabled(
                    "github",
                    ScopedMcpServerConfig::stdio_for_test("gh-mcp"),
                ),
                McpServerConnection::connected_for_test("ide", ide_config),
                McpServerConnection::pending("filesystem", filesystem_config),
            ],
            ..Default::default()
        };

        let infos = server_infos_from_mcp_state(&state);

        assert_eq!(
            infos
                .iter()
                .map(|server| server.name.as_str())
                .collect::<Vec<_>>(),
            ["filesystem", "github", "zeta"]
        );
        assert_eq!(
            infos[0].official_client_type(),
            McpServerConnectionType::Pending
        );
        assert_eq!(infos[0].scope, ConfigScope::Local);
        assert_eq!(infos[0].transport, Transport::Http);
        assert_eq!(
            infos[1].official_client_type(),
            McpServerConnectionType::Disabled
        );
        assert_eq!(infos[1].config.command.as_deref(), Some("gh-mcp"));
        assert_eq!(infos[2].scope, ConfigScope::User);
    }

    /// CC `MCPSettings.tsx:89-116` keeps claudeai-proxy, sse and http and
    /// shows every other server as stdio; a failed record's error reaches
    /// its row.
    #[test]
    fn mcp_settings_shows_other_transports_as_stdio_and_carries_failures() {
        let ws_config = ScopedMcpServerConfig {
            transport: Transport::Ws,
            command: None,
            url: Some("ws://127.0.0.1:9000".to_string()),
            ..ScopedMcpServerConfig::stdio_for_test("unused")
        };
        let state = crate::state::app_state_store::McpState {
            clients: vec![
                McpServerConnection::pending("socket", ws_config),
                McpServerConnection::failed(
                    "broken",
                    ScopedMcpServerConfig::stdio_for_test("broken-mcp"),
                    Some("boom".to_string()),
                ),
            ],
            ..Default::default()
        };

        let infos = server_infos_from_mcp_state(&state);

        assert_eq!(infos[0].name, "broken");
        assert_eq!(
            infos[0].client,
            crate::components::mcp::types::MCPClientState::Failed {
                error: Some("boom".to_string())
            }
        );
        assert_eq!(infos[1].name, "socket");
        assert_eq!(infos[1].transport, Transport::Stdio);
        assert_eq!(infos[1].config.transport, Transport::Ws);
    }

    #[test]
    fn mcp_settings_needs_auth_projection_matches_official_without_precomputed_url() {
        let config = ScopedMcpServerConfig {
            name: None,
            scope: ConfigScope::Dynamic,
            transport: Transport::ClaudeAiProxy,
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
            id: Some("mcprs_abc".to_string()),
            plugin_source: None,
        };
        let state = crate::state::app_state_store::McpState {
            clients: vec![McpServerConnection::needs_auth("claudeai", config)],
            ..Default::default()
        };
        let infos = server_infos_from_mcp_state(&state);
        match &infos[0].client {
            super::super::types::MCPClientState::NeedsAuth { auth_url } => {
                assert!(auth_url.is_none());
            }
            other => panic!("expected needs-auth state, got {other:?}"),
        }
    }

    #[test]
    fn mcp_settings_projects_live_runtime_tools_prompts_and_resources_into_server_info() {
        let mut server = McpServerConnection::connected_for_test(
            "github",
            ScopedMcpServerConfig {
                name: None,
                ide_running_in_windows: None,
                scope: ConfigScope::Dynamic,
                transport: Transport::Stdio,
                command: Some("runtime-gh-mcp".to_string()),
                args: Vec::new(),
                env: std::collections::BTreeMap::new(),
                url: None,
                headers: std::collections::BTreeMap::new(),
                headers_helper: None,
                oauth: None,
                ide_name: None,
                auth_token: None,
                id: None,
                plugin_source: None,
            },
        );
        if let McpServerConnection::Connected(connected) = &mut server {
            connected.capabilities.resources = Some(Default::default());
            connected.server_info = Some(rmcp::model::Implementation::new("github", "1.2.3"));
        }
        let runtime_servers = vec![server];
        let state = crate::state::app_state_store::McpState {
            clients: runtime_servers,
            tools: vec![crate::services::mcp::client::mcp_tool_for_test(
                "github",
                serde_json::json!({
                    "name": "create_issue",
                    "description": "Create an issue",
                    "inputSchema": {
                        "type": "object",
                        "required": ["title"],
                        "properties": {
                            "title": { "type": "string", "description": "Issue title" }
                        }
                    },
                    "annotations": {"title": "Create issue", "openWorldHint": true}
                }),
            )],
            commands: vec![crate::services::mcp::client::mcp_command_for_test(
                "github",
                "triage",
                Some("Triage issue"),
                &["issue"],
            )],
            resources: BTreeMap::from([(
                "github".to_string(),
                vec![ServerResource {
                    server: "github".to_string(),
                    uri: "repo://issues".to_string(),
                    name: "issues".to_string(),
                    description: None,
                    mime_type: None,
                }],
            )]),
            ..Default::default()
        };

        let infos = server_infos_from_mcp_state(&state);
        assert_eq!(infos.len(), 1);
        let github = infos
            .iter()
            .find(|server| server.name == "github")
            .expect("github");
        assert_eq!(
            github.official_client_type(),
            McpServerConnectionType::Connected
        );
        assert_eq!(github.scope, ConfigScope::Dynamic);
        assert_eq!(github.config.command.as_deref(), Some("runtime-gh-mcp"));
        assert_eq!(github.prompts_count, 1);
        assert_eq!(github.resources_count, 1);
        assert_eq!(github.tools.len(), 1);
        // Re-derived 2026-08-26 (#128): this asserted the bare annotation title.
        // CC's dynamic MCP tool exposes
        // `` `${client.name} - ${tool.annotations?.title || tool.name} (MCP)` ``
        // (`services/mcp/client.ts:1972-1976`), and `MCPToolListView.tsx:37-42`
        // runs `extractMcpToolDisplayName` over exactly that string to recover
        // `Create issue`. With the bare title there was nothing for
        // `mcp_string_utils::extract_mcp_tool_display_name` to strip — the
        // sibling list/detail tests already encode the full CC shape
        // (`mcp_tool_list_view.rs:205`, `mcp_tool_detail_view.rs:180`).
        assert_eq!(
            github.tools[0].user_facing_name.as_deref(),
            Some("github - Create issue (MCP)")
        );
        assert_eq!(
            crate::services::mcp::mcp_string_utils::extract_mcp_tool_display_name(
                github.tools[0].user_facing_name.as_deref().unwrap()
            ),
            "Create issue"
        );
        assert_eq!(github.tools[0].parameters[0].name, "title");
        assert!(github.tools[0].parameters[0].required);
        assert_eq!(github.is_authenticated, None);
        assert_eq!(
            github.client.client_type(),
            McpServerConnectionType::Connected
        );
    }

    #[test]
    fn mcp_settings_tool_views_use_latest_live_server_snapshot() {
        fn info(name: &str, tool_name: &str) -> ServerInfo {
            let tools = vec![McpToolInfo {
                name: tool_name.to_string(),
                user_facing_name: None,
                description: None,
                is_read_only: true,
                is_destructive: false,
                is_open_world: false,
                parameters: Vec::new(),
            }];
            ServerInfo {
                name: name.to_string(),
                client: mcp_client_state_from_parts(
                    McpServerConnectionType::Connected,
                    tools.clone(),
                    0,
                    None,
                    None,
                ),
                client_type: McpServerConnectionType::Connected,
                scope: ConfigScope::Project,
                transport: Transport::Http,
                is_authenticated: Some(true),
                config: ScopedMcpServerConfig {
                    name: None,
                    scope: ConfigScope::Project,
                    transport: Transport::Http,
                    command: None,
                    args: Vec::new(),
                    env: std::collections::BTreeMap::new(),
                    url: Some("https://example.test/mcp".to_string()),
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
                tools,
                prompts_count: 0,
                resources_count: 0,
            }
        }

        let stale = info("docs", "mcp__docs__old");
        let live = info("docs", "mcp__docs__new");
        let latest = latest_server_for_view_state(&[live.clone()], stale.clone());
        assert_eq!(latest.tools[0].name, "mcp__docs__new");

        let (latest, tool) = latest_tool_for_detail(&[live], stale, 0);
        assert_eq!(latest.name, "docs");
        assert_eq!(tool.unwrap().name, "mcp__docs__new");

        let no_tool = latest_tool_for_detail(&[], info("docs", "mcp__docs__old"), 1).1;
        assert!(no_tool.is_none());
    }

    #[test]
    fn mcp_settings_projects_pending_reconnect_attempts_into_server_info() {
        let runtime_servers = vec![McpServerConnection::Pending(
            crate::services::mcp::types::PendingMcpServer {
                name: "docs".to_string(),
                config: ScopedMcpServerConfig {
                    name: None,
                    ide_running_in_windows: None,
                    scope: ConfigScope::User,
                    transport: Transport::Http,
                    command: None,
                    args: Vec::new(),
                    env: std::collections::BTreeMap::new(),
                    url: Some("https://example.test/mcp".to_string()),
                    headers: std::collections::BTreeMap::new(),
                    headers_helper: None,
                    oauth: None,
                    ide_name: None,
                    auth_token: None,
                    id: None,
                    plugin_source: None,
                },
                reconnect_attempt: Some(2),
                max_reconnect_attempts: Some(5),
            },
        )];

        let state = crate::state::app_state_store::McpState {
            clients: runtime_servers,
            ..Default::default()
        };
        let infos = server_infos_from_mcp_state(&state);
        let docs = infos.iter().find(|server| server.name == "docs").unwrap();
        assert_eq!(
            docs.official_client_type(),
            McpServerConnectionType::Pending
        );
        assert_eq!(docs.reconnect_attempt, Some(2));
        assert_eq!(docs.max_reconnect_attempts, Some(5));
    }

    #[test]
    fn mcp_settings_marks_connected_http_server_with_tools_authenticated_like_official() {
        let runtime_servers = vec![McpServerConnection::connected_for_test(
            "docs",
            ScopedMcpServerConfig {
                name: None,
                ide_running_in_windows: None,
                scope: ConfigScope::User,
                transport: Transport::Http,
                command: None,
                args: Vec::new(),
                env: std::collections::BTreeMap::new(),
                url: Some("https://example.test/mcp".to_string()),
                headers: std::collections::BTreeMap::new(),
                headers_helper: None,
                oauth: None,
                ide_name: None,
                auth_token: None,
                id: None,
                plugin_source: None,
            },
        )];
        // CC `MCPSettings.tsx:80`: connected with tools in `mcp.tools`.
        let state = crate::state::app_state_store::McpState {
            clients: runtime_servers,
            tools: vec![crate::services::mcp::client::mcp_tool_for_test(
                "docs",
                serde_json::json!({"name": "lookup", "inputSchema": {"type": "object"}}),
            )],
            ..Default::default()
        };

        let authentication = futures::executor::block_on(prepare_servers_authentication(&state));
        assert_eq!(authentication.get("docs"), Some(&Some(true)));
        let infos = server_infos_from_capability_arrays(
            &state.clients,
            &state.tools,
            &state.commands,
            &state.resources,
            &authentication,
        );
        let docs = infos.iter().find(|server| server.name == "docs").unwrap();
        assert_eq!(docs.transport, Transport::Http);
        assert_eq!(docs.is_authenticated, Some(true));
    }

    /// CC `MCPSettings.tsx:46-83`: `prepareServers` asks each SSE or HTTP
    /// server's provider for its tokens — one with stored tokens is
    /// authenticated, one without is not while not connected — gives a
    /// claude.ai proxy `false` and a stdio server nothing, and leaves `ide`
    /// out.
    #[test]
    fn mcp_settings_prepares_remote_authentication_from_the_providers_tokens() {
        use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home =
            std::env::temp_dir().join(format!("cometix-mcp-settings-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &home);
        let http = |url: &str| ScopedMcpServerConfig {
            name: None,
            scope: ConfigScope::User,
            transport: Transport::Http,
            command: None,
            args: Vec::new(),
            env: BTreeMap::new(),
            url: Some(url.to_string()),
            headers: BTreeMap::new(),
            headers_helper: None,
            oauth: None,
            ide_running_in_windows: None,
            ide_name: None,
            auth_token: None,
            id: None,
            plugin_source: None,
        };
        let signed_in_key = crate::services::mcp::auth::get_server_key(
            "signed-in",
            "http",
            "https://in.example/mcp",
            &BTreeMap::new(),
        );
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        std::fs::write(
            home.join(crate::utils::secure_storage::plain_text_storage::get_storage_file_name()),
            serde_json::json!({"mcpOAuth": {signed_in_key: {
                "accessToken": "access",
                "expiresAt": now + 10 * 60_000,
            }}})
            .to_string(),
        )
        .unwrap();
        let proxy = ScopedMcpServerConfig {
            transport: Transport::ClaudeAiProxy,
            url: None,
            id: Some("mcprs_abc".to_string()),
            ..http("https://proxy.example/mcp")
        };
        let state = crate::state::app_state_store::McpState {
            clients: vec![
                McpServerConnection::pending("signed-in", http("https://in.example/mcp")),
                McpServerConnection::pending("signed-out", http("https://out.example/mcp")),
                McpServerConnection::needs_auth("claudeai", proxy),
                McpServerConnection::pending("local", ScopedMcpServerConfig::stdio_for_test("x")),
                McpServerConnection::pending("ide", http("https://ide.example/mcp")),
            ],
            ..Default::default()
        };

        let authentication = futures::executor::block_on(prepare_servers_authentication(&state));
        let _ = std::fs::remove_dir_all(&home);

        assert_eq!(
            authentication,
            BTreeMap::from([
                ("claudeai".to_string(), Some(false)),
                ("local".to_string(), None),
                ("signed-in".to_string(), Some(true)),
                ("signed-out".to_string(), Some(false)),
            ])
        );
    }
}
