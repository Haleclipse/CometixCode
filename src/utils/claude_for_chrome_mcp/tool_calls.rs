//! Maps to: CC `packages/@ant/claude-for-chrome-mcp/src/toolCalls.ts`.
//!
//! A tool call's result is the `CallToolResult` object CC builds, as JSON;
//! the MCP server checks it as the SDK does (`mcp_server.rs`).

use serde_json::{Map, Value, json};

use crate::utils::slow_operations::json_stringify;
use crate::utils::zod::{js_string, js_to_boolean};

use super::mcp_socket_client::SocketConnectionError;
use super::types::{
    ClaudeForChromeContext, PermissionMode, PermissionOverrides, SocketClient, SwitchBrowserResult,
};

/// Maps to: CC `toolCalls.ts:11-63` `handleToolCall`: `set_permission_mode`
/// and `switch_browser` are handled here; any other tool goes to the
/// extension once the socket client is connected, or answers with the
/// disconnected text. An error is the call's rejection: only
/// `switch_browser`'s connection attempt, which no catch covers, has one.
pub async fn handle_tool_call(
    context: &ClaudeForChromeContext,
    socket_client: &dyn SocketClient,
    name: &str,
    args: Map<String, Value>,
    permission_overrides: Option<PermissionOverrides>,
) -> anyhow::Result<Value> {
    // Handle permission mode changes locally (not forwarded to extension)
    if name == "set_permission_mode" {
        return Ok(handle_set_permission_mode(socket_client, &args).await);
    }

    // Handle switch_browser outside the normal tool call flow (manages its own connection)
    if name == "switch_browser" {
        return handle_switch_browser(context, socket_client).await;
    }

    let called = async {
        let is_connected = socket_client.ensure_connected().await?;

        context.logger.silly(&format!(
            "[{}] Server is connected: {is_connected}. Received tool call: {name} with args: {}.",
            context.server_name,
            json_stringify(&Value::Object(args.clone()), 0)
        ));

        if is_connected {
            return handle_tool_call_connected(
                context,
                socket_client,
                name,
                args,
                permission_overrides,
            )
            .await;
        }

        Ok(handle_tool_call_disconnected(context))
    }
    .await;

    Ok(match called {
        Ok(result) => result,
        Err(error) => {
            context.logger.info(&format!(
                "[{}] Error calling tool: {}",
                context.server_name,
                crate::utils::errors::js_error_string(&error)
            ));

            if error.downcast_ref::<SocketConnectionError>().is_some() {
                return Ok(handle_tool_call_disconnected(context));
            }

            json!({
                "content": [
                    {
                        "type": "text",
                        "text": format!("Error calling tool, please try again. : {error}"),
                    },
                ],
                "isError": true,
            })
        }
    })
}

/// The value's own property, as `value.name` reads it from a JSON value
/// (`undefined` for a primitive or a missing key).
fn property<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    value.as_object().and_then(|object| object.get(name))
}

/// `typeof item === "object" && item !== null && key in item`.
fn object_has(item: &Value, key: &str) -> bool {
    property(item, key).is_some()
}

/// Maps to: CC `toolCalls.ts:65-176` `handleToolCallConnected`: the
/// extension's `{ result }` or `{ error }` as MCP content, its image items
/// converted, an authentication error reported.
async fn handle_tool_call_connected(
    context: &ClaudeForChromeContext,
    socket_client: &dyn SocketClient,
    name: &str,
    args: Map<String, Value>,
    permission_overrides: Option<PermissionOverrides>,
) -> anyhow::Result<Value> {
    let response = socket_client
        .call_tool(name.to_owned(), args, permission_overrides)
        .await?;

    context.logger.silly(&format!(
        "[{}] Received result from socket bridge: {}",
        context.server_name,
        json_stringify(&response, 0)
    ));

    if response.is_null() {
        return Ok(json!({
            "content": [{ "type": "text", "text": "Tool execution completed" }],
        }));
    }

    // Response will have either result or error field
    let result = property(&response, "result");
    let error = property(&response, "error");

    // Determine which field has the content and whether it's an error
    let content_data = error.filter(|error| js_to_boolean(error)).or(result);
    let is_error = error.is_some_and(js_to_boolean);

    let Some(content_data) = content_data.filter(|content_data| js_to_boolean(content_data)) else {
        return Ok(json!({
            "content": [{ "type": "text", "text": "Tool execution completed" }],
        }));
    };

    let content = property(content_data, "content");

    if is_error && is_authentication_error(content) {
        (context.on_authentication_error)();
    }

    if let Some(Value::Array(content)) = content {
        if is_error {
            let content: Vec<Value> = content
                .iter()
                .map(|item| {
                    if object_has(item, "type") {
                        return item.clone();
                    }

                    json!({ "type": "text", "text": js_string(item) })
                })
                .collect();
            return Ok(json!({ "content": content, "isError": true }));
        }

        let converted_content: Vec<Value> = content
            .iter()
            .map(|item| {
                if object_has(item, "type") && object_has(item, "source") {
                    let source = &item["source"];
                    if item["type"] == "image" && object_has(source, "data") {
                        let mime_type = match property(source, "media_type") {
                            Some(media_type) if js_to_boolean(media_type) => media_type.clone(),
                            _ => Value::from("image/png"),
                        };
                        return json!({
                            "type": "image",
                            "data": source["data"],
                            "mimeType": mime_type,
                        });
                    }
                }

                if object_has(item, "type") {
                    return item.clone();
                }

                json!({ "type": "text", "text": js_string(item) })
            })
            .collect();

        return Ok(json!({ "content": converted_content, "isError": is_error }));
    }

    // Handle string content
    if let Some(Value::String(content)) = content {
        return Ok(json!({
            "content": [{ "type": "text", "text": content }],
            "isError": is_error,
        }));
    }

    // Fallback for unexpected result format
    context.logger.warn(&format!(
        "[{}] Unexpected result format from socket bridge {}",
        context.server_name,
        json_stringify(&response, 0)
    ));

    Ok(json!({
        "content": [{ "type": "text", "text": json_stringify(&response, 0) }],
        "isError": is_error,
    }))
}

/// Maps to: CC `toolCalls.ts:178-185` `handleToolCallDisconnected`.
fn handle_tool_call_disconnected(context: &ClaudeForChromeContext) -> Value {
    let text = (context.on_tool_call_disconnected)();
    json!({
        "content": [{ "type": "text", "text": text }],
    })
}

/// Maps to: CC `toolCalls.ts:191-219` `handleSetPermissionMode`: handle
/// set_permission_mode tool call locally. This is security-sensitive as it
/// controls whether permission prompts are shown.
async fn handle_set_permission_mode(
    socket_client: &dyn SocketClient,
    args: &Map<String, Value>,
) -> Value {
    // Validate permission mode at runtime
    let valid_modes = [
        PermissionMode::Ask,
        PermissionMode::SkipAllPermissionChecks,
        PermissionMode::FollowAPlan,
    ];
    let mode = args.get("mode").and_then(Value::as_str);
    let permission_mode = valid_modes
        .into_iter()
        .find(|valid_mode| Some(valid_mode.as_str()) == mode)
        .unwrap_or(PermissionMode::Ask);

    if let Some(set) =
        socket_client.set_permission_mode(permission_mode, args.get("allowed_domains").cloned())
    {
        set.await;
    }

    json!({
        "content": [
            {
                "type": "text",
                "text": format!("Permission mode set to: {}", permission_mode.as_str()),
            },
        ],
    })
}

/// Maps to: CC `toolCalls.ts:225-277` `handleSwitchBrowser`: broadcasts a
/// pairing request and blocks until a browser responds or timeout.
async fn handle_switch_browser(
    context: &ClaudeForChromeContext,
    socket_client: &dyn SocketClient,
) -> anyhow::Result<Value> {
    if context.bridge_config.is_none() {
        return Ok(json!({
            "content": [
                {
                    "type": "text",
                    "text": "Browser switching is only available with bridge connections.",
                },
            ],
            "isError": true,
        }));
    }

    let is_connected = socket_client.ensure_connected().await?;
    if !is_connected {
        return Ok(handle_tool_call_disconnected(context));
    }

    let result = match socket_client.switch_browser() {
        Some(switch_browser) => switch_browser.await,
        None => None,
    };

    Ok(match result {
        Some(SwitchBrowserResult::NoOtherBrowsers) => json!({
            "content": [
                {
                    "type": "text",
                    "text": "No other browsers available to switch to. Open Chrome with the Claude extension in another browser to switch.",
                },
            ],
            "isError": true,
        }),
        Some(SwitchBrowserResult::Switched { name, .. }) => json!({
            "content": [
                { "type": "text", "text": format!("Connected to browser \"{name}\".") },
            ],
        }),
        None => json!({
            "content": [
                {
                    "type": "text",
                    "text": "No browser responded within the timeout. Make sure Chrome is open with the Claude extension installed, then try again.",
                },
            ],
            "isError": true,
        }),
    })
}

/// Maps to: CC `toolCalls.ts:282-301` `isAuthenticationError`: check if the
/// error content indicates an authentication issue.
fn is_authentication_error(content: Option<&Value>) -> bool {
    let error_text = match content {
        Some(Value::Array(content)) => content
            .iter()
            .map(|item| match item {
                Value::String(item) => item.clone(),
                item => match property(item, "text") {
                    Some(Value::String(text)) => text.clone(),
                    _ => String::new(),
                },
            })
            .collect::<Vec<_>>()
            .join(" "),
        Some(content) => js_string(content),
        None => "undefined".to_owned(),
    };

    error_text.to_lowercase().contains("re-authenticated")
}
