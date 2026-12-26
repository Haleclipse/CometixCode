//! Maps to: CC `packages/@ant/claude-for-chrome-mcp/src/mcpServer.ts`.
//!
//! CC's MCP SDK `Server` is an rmcp `ServerHandler` here: the two request
//! handlers CC sets, what the SDK adds for them (the `tools/call` result
//! check, `logging/setLevel` for the declared `logging`), and the
//! notification forwarding CC wires to the socket client.
//!
//! - A `tools/call` result that rmcp's `CallToolResult` cannot hold (an item
//!   of an unknown `type`) is the request's `-32602` error, as the SDK's
//!   `CallToolResultSchema` check makes it. Not checked: that an image's
//!   `data` is base64.
//! - `server.notification()` goes to the connected client, known from its
//!   first request or `notifications/initialized` on; before that, or once
//!   its transport has closed, it is "Not connected", as CC's is outside a
//!   connection. Notifications go out in the order they come, one task
//!   sending them. The SDK's capability check is kept for the capabilities
//!   this server lacks (resources, prompts); the client's URL elicitation
//!   capability is not checked. rmcp writes `params: null` where the
//!   notification has none, which CC leaves out, and sends non-object
//!   params as `{}`.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

// rmcp marks logging deprecated (SEP-2577); CC's SDK serves it.
#[allow(deprecated)]
use rmcp::model::SetLevelRequestParams;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, CustomNotification, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, ServerNotification,
};
use rmcp::service::{NotificationContext, RequestContext, ServiceError};
use rmcp::{ErrorData, Peer, RoleServer, ServerHandler};
use serde_json::Value;
use tokio::sync::mpsc;

use super::bridge_client::create_bridge_client;
use super::browser_tools::BROWSER_TOOLS;
use super::mcp_socket_client::create_mcp_socket_client;
use super::mcp_socket_pool::create_mcp_socket_pool;
use super::tool_calls::handle_tool_call;
use super::types::{ClaudeForChromeContext, Notification, SocketClient};

/// Maps to: CC `mcpServer.ts:20-28` `createChromeSocketClient`: the
/// socket/bridge client for the Chrome extension MCP server — the bridge
/// when configured, else a pool when there are socket paths to scan, else
/// one socket.
pub fn create_chrome_socket_client(context: &ClaudeForChromeContext) -> Arc<dyn SocketClient> {
    if context.bridge_config.is_some() {
        create_bridge_client(context)
    } else if context.get_socket_paths.is_some() {
        Arc::new(create_mcp_socket_pool(context.clone()))
    } else {
        Arc::new(create_mcp_socket_client(context.clone()))
    }
}

/// The connected client, which `server.notification()` sends to.
type ConnectedPeer = Arc<Mutex<Option<Peer<RoleServer>>>>;

/// The `Server` `createClaudeForChromeMcpServer` returns.
#[derive(Clone)]
pub struct ClaudeForChromeMcpServer {
    context: ClaudeForChromeContext,
    socket_client: Arc<dyn SocketClient>,
    peer: ConnectedPeer,
}

impl ClaudeForChromeMcpServer {
    /// The client a request or notification came from is connected.
    fn connected(&self, peer: &Peer<RoleServer>) {
        let mut connected = self.peer.lock().unwrap_or_else(PoisonError::into_inner);
        if connected.is_none() {
            *connected = Some(peer.clone());
        }
    }
}

/// The SDK `Server`'s `assertNotificationCapability` for this server's
/// capabilities (`tools`, `logging`): why it refuses a notification.
fn unsupported_notification(method: &str) -> Option<String> {
    match method {
        "notifications/resources/updated" | "notifications/resources/list_changed" => Some(
            format!("Server does not support notifying about resources (required for {method})"),
        ),
        "notifications/prompts/list_changed" => Some(format!(
            "Server does not support notifying of prompt list changes (required for {method})"
        )),
        _ => None,
    }
}

/// Maps to: CC `mcpServer.ts:30-96` `createClaudeForChromeMcpServer`: an MCP
/// server named `serverName` (version `1.0.0`, with tools and logging) whose
/// tools are the browser tools, called through the socket client, and which
/// forwards the extension's notifications.
pub fn create_claude_for_chrome_mcp_server(
    context: ClaudeForChromeContext,
    existing_socket_client: Option<Arc<dyn SocketClient>>,
) -> ClaudeForChromeMcpServer {
    // Choose transport: bridge (WebSocket) > socket pool (multi-profile) > single socket.
    let socket_client =
        existing_socket_client.unwrap_or_else(|| create_chrome_socket_client(&context));
    let peer: ConnectedPeer = Arc::new(Mutex::new(None));

    // The notifications on their way out, in order, and the task sending
    // them; started by the first.
    let outgoing: Arc<OnceLock<Option<mpsc::UnboundedSender<(Peer<RoleServer>, Notification)>>>> =
        Arc::new(OnceLock::new());
    socket_client.set_notification_handler(Arc::new({
        let server_name = context.server_name.clone();
        let logger = Arc::clone(&context.logger);
        let peer = Arc::clone(&peer);
        move |notification: Notification| {
            logger.info(&format!(
                "[{server_name}] Forwarding MCP notification: {}",
                notification.method
            ));
            // Server may not be connected yet (e.g., during startup or after disconnect)
            let failed = |reason: &str| {
                logger.info(&format!(
                    "[{server_name}] Failed to forward MCP notification: {reason}"
                ));
            };
            let connected = peer.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let Some(connected) = connected.filter(|connected| !connected.is_transport_closed())
            else {
                failed("Not connected");
                return;
            };
            if let Some(reason) = unsupported_notification(&notification.method) {
                failed(&reason);
                return;
            }
            let outgoing = outgoing.get_or_init(|| {
                let runtime = crate::utils::process_runtime::runtime_handle_for_detached_work()?;
                let (sender, mut queue) =
                    mpsc::unbounded_channel::<(Peer<RoleServer>, Notification)>();
                let server_name = server_name.clone();
                let logger = Arc::clone(&logger);
                runtime.spawn(
                    crate::utils::process_runtime::AsyncContextSnapshot::capture().scope(
                        async move {
                            while let Some((connected, notification)) = queue.recv().await {
                                let sent = connected
                                    .send_notification(ServerNotification::CustomNotification(
                                        CustomNotification::new(
                                            notification.method,
                                            notification.params,
                                        ),
                                    ))
                                    .await;
                                if let Err(error) = sent {
                                    let reason = match error {
                                        ServiceError::TransportClosed => "Not connected".to_owned(),
                                        error => error.to_string(),
                                    };
                                    logger.info(&format!(
                                        "[{server_name}] Failed to forward MCP notification: {reason}"
                                    ));
                                }
                            }
                        },
                    ),
                );
                Some(sender)
            });
            match outgoing {
                Some(outgoing) => {
                    let _ = outgoing.send((connected, notification));
                }
                None => failed("no process runtime"),
            }
        }
    }));

    ClaudeForChromeMcpServer {
        context,
        socket_client,
        peer,
    }
}

impl ServerHandler for ClaudeForChromeMcpServer {
    // CC declares `logging: {}`, which rmcp marks deprecated (SEP-2577).
    #[allow(deprecated)]
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_logging()
                .build(),
        )
        .with_server_info(Implementation::new(
            self.context.server_name.clone(),
            "1.0.0",
        ))
    }

    /// Maps to: CC `mcpServer.ts:53-62`, the `ListToolsRequestSchema`
    /// handler: none while disabled, else the browser tools, without
    /// `switch_browser` unless bridged.
    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        self.connected(&context.peer);
        if self
            .context
            .is_disabled
            .as_ref()
            .is_some_and(|is_disabled| is_disabled())
        {
            return Ok(ListToolsResult::with_all_items(Vec::new()));
        }
        let tools = BROWSER_TOOLS
            .iter()
            .filter(|tool| self.context.bridge_config.is_some() || tool["name"] != "switch_browser")
            .map(|tool| serde_json::from_value::<rmcp::model::Tool>(tool.clone()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| ErrorData::internal_error(error.to_string(), None))?;
        Ok(ListToolsResult::with_all_items(tools))
    }

    /// Maps to: CC `mcpServer.ts:64-76`, the `CallToolRequestSchema`
    /// handler, with the SDK's check of its result (module docs).
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        self.connected(&context.peer);
        let name = request.name.to_string();
        self.context.logger.info(&format!(
            "[{}] Executing tool: {name}",
            self.context.server_name
        ));

        let result: Value = handle_tool_call(
            &self.context,
            &*self.socket_client,
            &name,
            request.arguments.unwrap_or_default(),
            None,
        )
        .await
        .map_err(|error| ErrorData::internal_error(error.to_string(), None))?;
        let result: CallToolResult = serde_json::from_value(result).map_err(|error| {
            ErrorData::invalid_params(
                format!("MCP error -32602: Invalid tools/call result: {error}"),
                None,
            )
        })?;
        Ok(result.into())
    }

    /// The SDK's `logging/setLevel` handler for a server that declares
    /// `logging`: it takes the level and answers `{}`.
    #[allow(deprecated)]
    async fn set_level(
        &self,
        _request: SetLevelRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        self.connected(&context.peer);
        Ok(())
    }

    /// The client is connected: notifications can go to it.
    async fn on_initialized(&self, context: NotificationContext<RoleServer>) {
        self.connected(&context.peer);
    }
}
