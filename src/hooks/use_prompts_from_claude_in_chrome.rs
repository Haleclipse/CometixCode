//! Maps to: CC `hooks/usePromptsFromClaudeInChrome.tsx`: prompts the Claude
//! in Chrome extension sends, queued as user prompts, and the session's
//! permission mode kept in step with the extension.

use futures::FutureExt as _;
use iocraft::prelude::*;
use serde_json::Value;

use crate::services::mcp::types::{ConnectedMcpServer, McpServerConnection};
use crate::types::permissions::PermissionMode;
use crate::utils::claude_in_chrome::common::{
    CLAUDE_IN_CHROME_MCP_SERVER_NAME, is_tracked_claude_in_chrome_tab_id,
};
use crate::utils::message_queue_manager::{
    QueuePriority, QueuedCommand, enqueue_pending_notification,
};

/// The method of the prompt notification (CC `:21`).
const PROMPT_NOTIFICATION_METHOD: &str = "notifications/message";

/// The params of a prompt notification, as
/// `ClaudeInChromePromptNotificationSchema` (CC `:19-39`) takes them.
struct ClaudeInChromePrompt {
    prompt: String,
    image: Option<ClaudeInChromePromptImage>,
    tab_id: Option<f64>,
}

/// CC `:24-35`: the image, whose `type` is always `base64`.
struct ClaudeInChromePromptImage {
    media_type: String,
    data: String,
}

/// Maps to: CC `usePromptsFromClaudeInChrome.tsx:19-39`
/// `ClaudeInChromePromptNotificationSchema`'s `params`. `None` where the
/// schema refuses them, which drops the notification: an optional key that is
/// `null` is refused too.
fn parse_prompt_notification_params(params: Option<&Value>) -> Option<ClaudeInChromePrompt> {
    let params = params?.as_object()?;
    let prompt = params.get("prompt")?.as_str()?.to_string();
    let image = match params.get("image") {
        None => None,
        Some(image) => {
            let image = image.as_object()?;
            if image.get("type")?.as_str()? != "base64" {
                return None;
            }
            let media_type = image.get("media_type")?.as_str()?;
            if !["image/jpeg", "image/png", "image/gif", "image/webp"].contains(&media_type) {
                return None;
            }
            Some(ClaudeInChromePromptImage {
                media_type: media_type.to_string(),
                data: image.get("data")?.as_str()?.to_string(),
            })
        }
    };
    let tab_id = match params.get("tabId") {
        None => None,
        Some(tab_id) => Some(tab_id.as_f64()?),
    };
    Some(ClaudeInChromePrompt {
        prompt,
        image,
        tab_id,
    })
}

/// Maps to: CC `usePromptsFromClaudeInChrome.tsx:45-119`
/// `usePromptsFromClaudeInChrome`.
///
/// CC's effects rerun on every `mcpClients` change; a record here is a
/// value, so, as in `use_ide_selection`, they are keyed on the Chrome
/// client's connection: a refreshed record of the same connection registers
/// the same handler again.
///
/// @cometix offset: the mode is sent again only when the Chrome connection or
/// the mode changes, not on another server's change. The call is answered
/// inside the Chrome MCP server and stores nothing over the socket
/// (`toolCalls.ts:191-219`, `mcpSocketClient.ts:372-377`), so the calls CC
/// adds change nothing.
pub fn use_prompts_from_claude_in_chrome(
    hooks: &mut Hooks<'_, '_>,
    mcp_clients: &[McpServerConnection],
    tool_permission_mode: PermissionMode,
) {
    // CC `mcpClientRef` (`:49`): the connection id of the Chrome client the
    // first effect last saw.
    let current_chrome: std::sync::Arc<std::sync::Mutex<Option<u64>>> =
        hooks.use_const(Default::default);
    let chrome_client = find_chrome_client(mcp_clients).cloned();
    let chrome_connection = chrome_client
        .as_ref()
        .map(|server| server.client.connection_id());

    let handler_client = chrome_client.clone();
    hooks.use_effect(
        move || {
            // CC `:52-54`: the prompts are only taken in an internal build.
            if !crate::utils::build_profile::has_internal_capability(
                crate::utils::build_profile::InternalCapability::Tools,
            ) {
                return;
            }

            let mcp_client = handler_client;
            let registered = mcp_client
                .as_ref()
                .map(|server| server.client.connection_id());
            *current_chrome
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = registered;

            let (Some(mcp_client), Some(registered)) = (mcp_client, registered) else {
                return;
            };
            let current_chrome = current_chrome.clone();
            // A notification the schema refuses is dropped, as the IDE
            // selection's is: the SDK passes its parse error to
            // `client.onerror`, which only writes debug lines for it.
            mcp_client
                .client
                .set_notification_handler(PROMPT_NOTIFICATION_METHOD, move |params| {
                    handle_prompt_notification(&current_chrome, registered, params.as_ref());
                    futures::future::ready(()).boxed()
                });
        },
        chrome_connection,
    );

    // Sync permission mode with Chrome extension whenever it changes
    hooks.use_effect(
        move || {
            let Some(chrome_client) = chrome_client else {
                return;
            };

            let chrome_mode = if tool_permission_mode == PermissionMode::BypassPermissions {
                "skip_all_permission_checks"
            } else {
                "ask"
            };

            let mut args = serde_json::Map::new();
            args.insert("mode".to_string(), Value::String(chrome_mode.to_string()));
            drop(crate::utils::process_runtime::run_to_end(async move {
                let _ = crate::services::mcp::client::call_ide_rpc(
                    "set_permission_mode",
                    args,
                    &chrome_client,
                )
                .await;
            }));
        },
        (chrome_connection, tool_permission_mode),
    );
}

/// CC `:64-102`, the handler: a prompt from a tab this session tracks is
/// queued, with its image as a block when there is one.
fn handle_prompt_notification(
    current_chrome: &std::sync::Mutex<Option<u64>>,
    registered: u64,
    params: Option<&Value>,
) {
    let Some(notification) = parse_prompt_notification_params(params) else {
        return;
    };
    if *current_chrome
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        != Some(registered)
    {
        return;
    }
    let ClaudeInChromePrompt {
        tab_id,
        prompt,
        image,
    } = notification;

    // Process notifications from tabs we're tracking since notifications are broadcasted
    let Some(tab_id) = tab_id else {
        return;
    };
    if !is_tracked_claude_in_chrome_tab_id(tab_id) {
        return;
    }

    // Build content blocks if there's an image, otherwise just use the prompt string
    //
    // `enqueuePendingNotification` cannot fail here, so CC's `catch` has
    // nothing to log.
    let command = match image {
        Some(image) => {
            let content_blocks = vec![
                serde_json::json!({ "type": "text", "text": prompt }),
                serde_json::json!({
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": image.media_type,
                        "data": image.data,
                    },
                }),
            ];
            QueuedCommand {
                value_blocks: Some(content_blocks),
                ..QueuedCommand::new(prompt, "prompt")
            }
        }
        None => QueuedCommand::new(prompt, "prompt"),
    };
    // CC `priority ?? 'later'`: the call names no priority.
    enqueue_pending_notification(QueuedCommand {
        priority: QueuePriority::Later,
        ..command
    });
}

/// Maps to: CC `usePromptsFromClaudeInChrome.tsx:121-129` `findChromeClient`.
fn find_chrome_client(clients: &[McpServerConnection]) -> Option<&ConnectedMcpServer> {
    clients.iter().find_map(|client| {
        client
            .as_connected()
            .filter(|client| client.name == CLAUDE_IN_CHROME_MCP_SERVER_NAME)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The hand-written check stands in for zod (CC `:19-39`): optional keys
    /// may be absent but not `null`, unknown keys pass, the image `type` is
    /// only `base64`, `media_type` one of four, `tabId` a number.
    #[test]
    fn prompt_params_are_checked_as_the_official_schema() {
        let accepted = |params: Value| parse_prompt_notification_params(Some(&params)).is_some();
        let image = |kind: &str, media_type: &str| json!({ "prompt": "hi", "image": { "type": kind, "media_type": media_type, "data": "aGk=" } });
        assert!(accepted(json!({ "prompt": "hi" })));
        assert!(accepted(json!({ "prompt": "hi", "extra": 1, "tabId": 7 })));
        assert!(accepted(image("base64", "image/webp")));
        assert!(!accepted(json!({ "prompt": 1 })));
        assert!(!accepted(json!({ "prompt": "hi", "tabId": null })));
        assert!(!accepted(json!({ "prompt": "hi", "image": null })));
        assert!(!accepted(json!({ "prompt": "hi", "tabId": "7" })));
        assert!(!accepted(image("url", "image/png")));
        assert!(!accepted(image("base64", "image/bmp")));
        assert!(!accepted(
            json!({ "prompt": "hi", "image": { "type": "base64", "media_type": "image/png" } })
        ));
        assert!(parse_prompt_notification_params(None).is_none());
        assert!(!accepted(json!(["hi"])));

        let parsed =
            parse_prompt_notification_params(Some(&json!({ "prompt": "p", "tabId": 7.5 })))
                .unwrap();
        assert_eq!(parsed.prompt, "p");
        assert_eq!(parsed.tab_id, Some(7.5));
        assert!(parsed.image.is_none());
    }
}
