//! Maps to: CC `packages/@ant/claude-for-chrome-mcp/src/mcpSocketPool.ts`.
//!
//! Connections to every native host socket (one per Chrome profile), with
//! tool calls routed by tab ID. The routing table is keyed as CC's `Map` is,
//! by SameValueZero: a `tabId` that is an object or array never matches, so
//! it is not entered.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures::future::BoxFuture;
use serde_json::{Map, Value, json};

use crate::utils::process_env::JsTruthy;
use crate::utils::zod::js_string;

use super::mcp_socket_client::{McpSocketClient, SocketConnectionError, create_mcp_socket_client};
use super::types::{
    ClaudeForChromeContext, NotificationHandler, PermissionMode, PermissionOverrides, SocketClient,
};

/// A `tabRoutes` key: a JSON value compared as `Map` compares keys.
#[derive(Clone, Debug, PartialEq)]
enum TabKey {
    Number(u64),
    String(String),
    Bool(bool),
    Null,
}

impl TabKey {
    /// The key for a value, `None` for one no lookup can match.
    fn of(value: &Value) -> Option<Self> {
        match value {
            Value::Number(number) => {
                let number = number.as_f64()?;
                Some(Self::Number(
                    if number == 0.0 { 0.0f64 } else { number }.to_bits(),
                ))
            }
            Value::String(text) => Some(Self::String(text.clone())),
            Value::Bool(flag) => Some(Self::Bool(*flag)),
            Value::Null => Some(Self::Null),
            Value::Array(_) | Value::Object(_) => None,
        }
    }
}

/// The class's fields.
struct State {
    /// `clients`, in insertion order.
    clients: Vec<(String, Arc<McpSocketClient>)>,
    /// `tabRoutes`, in insertion order.
    tab_routes: Vec<(TabKey, String)>,
    notification_handler: Option<NotificationHandler>,
}

/// Maps to: CC `mcpSocketPool.ts:20-321` `McpSocketPool`: manages
/// connections to multiple Chrome native host sockets (one per Chrome
/// profile). Routes tool calls to the correct socket based on tab ID.
///
/// For `tabs_context_mcp`: queries all connected sockets and merges results.
/// For other tools: routes based on the `tabId` argument using a routing
/// table built from tabs_context_mcp responses.
pub struct McpSocketPool {
    context: ClaudeForChromeContext,
    state: Mutex<State>,
}

impl McpSocketPool {
    fn new(context: ClaudeForChromeContext) -> Self {
        Self {
            context,
            state: Mutex::new(State {
                clients: Vec::new(),
                tab_routes: Vec::new(),
                notification_handler: None,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Maps to: CC `mcpSocketPool.ts:134-136` `getConnectedClients`.
    fn get_connected_clients(&self) -> Vec<Arc<McpSocketClient>> {
        self.lock()
            .clients
            .iter()
            .filter(|(_, client)| client.is_connected())
            .map(|(_, client)| Arc::clone(client))
            .collect()
    }

    /// `tabRoutes.set(tabId, socketPath)`.
    fn set_tab_route(state: &mut State, key: TabKey, socket_path: &str) {
        match state.tab_routes.iter_mut().find(|(route, _)| *route == key) {
            Some((_, path)) => *path = socket_path.to_owned(),
            None => state.tab_routes.push((key, socket_path.to_owned())),
        }
    }

    /// Maps to: CC `mcpSocketPool.ts:142-226` `callTabsContext`: query all
    /// connected sockets for tabs and merge results, updating the tab routing
    /// table.
    async fn call_tabs_context(&self, args: Map<String, Value>) -> anyhow::Result<Value> {
        let server_name = &self.context.server_name;
        let logger = &self.context.logger;
        let connected = self.get_connected_clients();

        if connected.is_empty() {
            return Err(SocketConnectionError::new(format!(
                "[{server_name}] No connected sockets available"
            ))
            .into());
        }

        // If only one client, skip merging overhead
        if connected.len() == 1 {
            let result = connected[0]
                .call_tool("tabs_context_mcp".to_owned(), args, None)
                .await?;
            let socket_path = self.get_socket_path_for_client(&connected[0]);
            self.update_tab_routes(&result, &socket_path)?;
            return Ok(result);
        }

        // Query all connected clients in parallel
        let results = futures::future::join_all(connected.iter().map(|client| {
            let args = args.clone();
            async move {
                let result = client
                    .call_tool("tabs_context_mcp".to_owned(), args, None)
                    .await?;
                let socket_path = self.get_socket_path_for_client(client);
                anyhow::Ok((result, socket_path))
            }
        }))
        .await;

        // Merge tab results
        let mut merged_tabs: Vec<Value> = Vec::new();
        self.lock().tab_routes.clear();

        for settled_result in &results {
            let (result, socket_path) = match settled_result {
                Ok(fulfilled) => fulfilled,
                Err(reason) => {
                    // `${reason}`: the error's `toString()`.
                    logger.info(&format!(
                        "[{server_name}] tabs_context_mcp failed on one socket: {}",
                        crate::utils::errors::js_error_string(reason)
                    ));
                    continue;
                }
            };
            self.update_tab_routes(result, socket_path)?;

            if let Some(tabs) = Self::extract_tabs(result)? {
                merged_tabs.extend(tabs);
            }
        }

        // Return merged result in the same format as the extension response
        if !merged_tabs.is_empty() {
            if merged_tabs.iter().any(Value::is_null) {
                return Err(crate::utils::errors::JsTypeError::new(
                    "Cannot read properties of null (reading 'tabId')",
                )
                .into());
            }
            // `${tab.<name>}`: a missing field is `undefined`.
            let tab_field = |tab: &Value, name: &str| {
                tab.as_object()
                    .and_then(|tab| tab.get(name))
                    .map_or_else(|| "undefined".to_owned(), js_string)
            };
            let tab_list_text = merged_tabs
                .iter()
                .map(|tab| {
                    format!(
                        "  • tabId {}: \"{}\" ({})",
                        tab_field(tab, "tabId"),
                        tab_field(tab, "title"),
                        tab_field(tab, "url")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");

            return Ok(json!({
                "result": {
                    "content": [
                        {
                            "type": "text",
                            "text": crate::utils::slow_operations::json_stringify(
                                &json!({ "availableTabs": merged_tabs }),
                                0,
                            ),
                        },
                        {
                            "type": "text",
                            "text": format!("\n\nTab Context:\n- Available tabs:\n{tab_list_text}"),
                        },
                    ],
                },
            }));
        }

        // Fallback: return first successful result as-is
        if let Some(Ok((result, _))) = results.into_iter().find(Result::is_ok) {
            return Ok(result);
        }

        Err(SocketConnectionError::new(format!(
            "[{server_name}] All sockets failed for tabs_context_mcp"
        ))
        .into())
    }

    /// Maps to: CC `mcpSocketPool.ts:231-241` `updateTabRoutes`: extract tab
    /// objects from a tool response to update the routing table.
    fn update_tab_routes(&self, result: &Value, socket_path: &str) -> anyhow::Result<()> {
        let Some(tabs) = Self::extract_tabs(result)? else {
            return Ok(());
        };

        let mut state = self.lock();
        for tab in &tabs {
            if let Some(tab_id) = tab.as_object().and_then(|tab| tab.get("tabId")) {
                if let Some(key) = TabKey::of(tab_id) {
                    Self::set_tab_route(&mut state, key, socket_path);
                }
            }
        }
        Ok(())
    }

    /// Maps to: CC `mcpSocketPool.ts:243-268` `extractTabs`: the tabs in a
    /// response's first text item that holds a JSON array or an
    /// `{ availableTabs: [...] }` object. Reading `type` of a `null` item
    /// throws, as it does in CC.
    fn extract_tabs(result: &Value) -> anyhow::Result<Option<Vec<Value>>> {
        // `!result || typeof result !== "object"`
        if !matches!(result, Value::Object(_) | Value::Array(_)) {
            return Ok(None);
        }

        // Response format: { result: { content: [{ type: "text", text: "{\"availableTabs\":[...],\"tabGroupId\":...}" }] } }
        let content = result
            .as_object()
            .and_then(|result| result.get("result"))
            .and_then(Value::as_object)
            .and_then(|result| result.get("content"));
        let Some(Value::Array(content)) = content else {
            return Ok(None);
        };

        for item in content {
            if item.is_null() {
                return Err(crate::utils::errors::JsTypeError::new(
                    "Cannot read properties of null (reading 'type')",
                )
                .into());
            }
            let Some(item) = item.as_object() else {
                continue;
            };
            let text = item
                .get("text")
                .filter(|text| crate::utils::zod::js_to_boolean(text));
            if item.get("type").and_then(Value::as_str) == Some("text")
                && let Some(text) = text
            {
                // `JSON.parse(item.text)` converts the text to a string first.
                let Ok(parsed) = crate::utils::slow_operations::json_parse(&js_string(text)) else {
                    // Not JSON, skip
                    continue;
                };
                let parsed = parsed.to_json();
                if let Value::Array(parsed) = parsed {
                    return Ok(Some(parsed));
                }
                // Handle { availableTabs: [...] } format
                if let Some(Value::Array(available_tabs)) = parsed
                    .as_object()
                    .and_then(|parsed| parsed.get("availableTabs"))
                {
                    return Ok(Some(available_tabs.clone()));
                }
            }
        }
        Ok(None)
    }

    /// Maps to: CC `mcpSocketPool.ts:270-275` `getSocketPathForClient`.
    fn get_socket_path_for_client(&self, client: &Arc<McpSocketClient>) -> String {
        self.lock()
            .clients
            .iter()
            .find(|(_, candidate)| Arc::ptr_eq(candidate, client))
            .map(|(path, _)| path.clone())
            .unwrap_or_default()
    }

    /// Maps to: CC `mcpSocketPool.ts:280-316` `refreshClients`: scan for
    /// available sockets and create/remove clients as needed.
    fn refresh_clients(&self) {
        let socket_paths = self.get_available_socket_paths();
        let server_name = &self.context.server_name;
        let logger = &self.context.logger;
        let mut state = self.lock();

        // Add new clients for newly discovered sockets
        for path in &socket_paths {
            if !state.clients.iter().any(|(known, _)| known == path) {
                logger.info(&format!("[{server_name}] Adding socket to pool: {path}"));
                let client_context = ClaudeForChromeContext {
                    socket_path: path.clone(),
                    get_socket_path: None,
                    get_socket_paths: None,
                    ..self.context.clone()
                };
                let client = create_mcp_socket_client(client_context);
                client.set_disable_auto_reconnect(true);
                if let Some(handler) = &state.notification_handler {
                    client.set_notification_handler(Arc::clone(handler));
                }
                state.clients.push((path.clone(), Arc::new(client)));
            }
        }

        // Remove clients for sockets that no longer exist
        let mut index = 0;
        while index < state.clients.len() {
            if socket_paths.contains(&state.clients[index].0) {
                index += 1;
                continue;
            }
            let (path, client) = state.clients.remove(index);
            logger.info(&format!(
                "[{server_name}] Removing stale socket from pool: {path}"
            ));
            client.disconnect();
            state
                .tab_routes
                .retain(|(_, socket_path)| *socket_path != path);
        }
    }

    /// Maps to: CC `mcpSocketPool.ts:318-320` `getAvailableSocketPaths`.
    fn get_available_socket_paths(&self) -> Vec<String> {
        self.context
            .get_socket_paths
            .as_ref()
            .map(|get_socket_paths| get_socket_paths())
            .unwrap_or_default()
    }
}

impl SocketClient for McpSocketPool {
    /// Maps to: CC `mcpSocketPool.ts:47-74` `ensureConnected`: discover
    /// available sockets and ensure at least one is connected.
    fn ensure_connected(&self) -> BoxFuture<'_, anyhow::Result<bool>> {
        Box::pin(async move {
            let server_name = &self.context.server_name;
            let logger = &self.context.logger;

            self.refresh_clients();

            // Try to connect any disconnected clients
            let disconnected: Vec<Arc<McpSocketClient>> = self
                .lock()
                .clients
                .iter()
                .filter(|(_, client)| !client.is_connected())
                .map(|(_, client)| Arc::clone(client))
                .collect();
            if !disconnected.is_empty() {
                futures::future::join_all(
                    disconnected
                        .iter()
                        .map(|client| async { client.ensure_connected().await.unwrap_or(false) }),
                )
                .await;
            }

            let connected_count = self.get_connected_clients().len();
            if connected_count == 0 {
                logger.info(&format!("[{server_name}] No connected sockets in pool"));
                return Ok(false);
            }

            logger.info(&format!(
                "[{server_name}] Socket pool: {connected_count} connected"
            ));
            Ok(true)
        })
    }

    /// Maps to: CC `mcpSocketPool.ts:80-110` `callTool`: call a tool,
    /// routing to the correct socket based on tab ID. For tabs_context_mcp,
    /// queries all sockets and merges results.
    fn call_tool(
        &self,
        name: String,
        args: Map<String, Value>,
        _permission_overrides: Option<PermissionOverrides>,
    ) -> BoxFuture<'_, anyhow::Result<Value>> {
        Box::pin(async move {
            if name == "tabs_context_mcp" {
                return self.call_tabs_context(args).await;
            }

            // Route by tabId if present
            if let Some(tab_id) = args.get("tabId") {
                let route = TabKey::of(tab_id).and_then(|key| {
                    let state = self.lock();
                    let socket_path = state
                        .tab_routes
                        .iter()
                        .find(|(route, _)| *route == key)
                        .map(|(_, socket_path)| socket_path.clone())
                        // `if (socketPath)`
                        .truthy()?;
                    state
                        .clients
                        .iter()
                        .find(|(path, _)| *path == socket_path)
                        .map(|(_, client)| Arc::clone(client))
                });
                if let Some(client) = route.filter(|client| client.is_connected()) {
                    return client.call_tool(name, args, None).await;
                }
                // Tab route not found or client disconnected — fall through to any connected
            }

            // Fallback: use first connected client
            let connected = self.get_connected_clients();
            let Some(client) = connected.first() else {
                return Err(SocketConnectionError::new(format!(
                    "[{}] No connected sockets available",
                    self.context.server_name
                ))
                .into());
            };
            client.call_tool(name, args, None).await
        })
    }

    /// Maps to: CC `mcpSocketPool.ts:122-124` `isConnected`.
    fn is_connected(&self) -> bool {
        !self.get_connected_clients().is_empty()
    }

    /// Maps to: CC `mcpSocketPool.ts:126-132` `disconnect`.
    fn disconnect(&self) {
        let mut state = self.lock();
        for (_, client) in &state.clients {
            client.disconnect();
        }
        state.clients.clear();
        state.tab_routes.clear();
    }

    /// Maps to: CC `mcpSocketPool.ts:32-42` `setNotificationHandler`.
    fn set_notification_handler(&self, handler: NotificationHandler) {
        let mut state = self.lock();
        state.notification_handler = Some(Arc::clone(&handler));
        for (_, client) in &state.clients {
            client.set_notification_handler(Arc::clone(&handler));
        }
    }

    /// Maps to: CC `mcpSocketPool.ts:112-120` `setPermissionMode`.
    fn set_permission_mode(
        &self,
        mode: PermissionMode,
        allowed_domains: Option<Value>,
    ) -> Option<BoxFuture<'_, ()>> {
        Some(Box::pin(async move {
            let connected = self.get_connected_clients();
            futures::future::join_all(
                connected
                    .iter()
                    .filter_map(|client| client.set_permission_mode(mode, allowed_domains.clone())),
            )
            .await;
        }))
    }
}

/// Maps to: CC `mcpSocketPool.ts:323-327` `createMcpSocketPool`.
pub fn create_mcp_socket_pool(context: ClaudeForChromeContext) -> McpSocketPool {
    McpSocketPool::new(context)
}
