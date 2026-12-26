//! Maps to: CC `utils/claudeInChrome/mcpServer.ts`.
//!
//! The context the Claude in Chrome MCP server runs with, both in the
//! `--claude-in-chrome-mcp` process and in-process in the MCP client
//! (`services/mcp/client.rs`), and that process's entry.
//!
//! Not ported, by user decision (`docs/NOT_PORTING.md`): the bridge
//! (`bridgeConfig`, kept behind
//! `claude_for_chrome_mcp::bridge_client::BRIDGE_CLIENT_PORTED`) and the
//! internal audience's `callAnthropicMessages`, which the package's context
//! has no field for and nothing in the package reads (`mcpServer.ts:163-169`
//! says so of its 0.3.0). The context's `onExtensionPaired`,
//! `getPersistedDeviceId` and `trackEvent` are written as CC writes them;
//! only the bridge client calls them. Analytics has no backend here:
//! `initializeAnalyticsSink`, `shutdown1PEventLogging` and `shutdownDatadog`
//! do nothing, and `logEvent` only queues. The process's "MCP server
//! started" is logged once the client has initialized, where CC logs it as
//! soon as the transport is connected.
//!
//! @cometix offset: the bug report link goes to this repository's issues,
//! as `/feedback` does (`components/feedback.rs`), where CC's goes to
//! `anthropics/claude-code`.

use std::sync::Arc;

use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::utils::build_profile::{InternalCapability, has_internal_capability};
use crate::utils::claude_for_chrome_mcp::bridge_client::BRIDGE_CLIENT_PORTED;
use crate::utils::claude_for_chrome_mcp::{
    BridgeConfig, ClaudeForChromeContext, Logger, PermissionMode,
    create_claude_for_chrome_mcp_server,
};
use crate::utils::debug::{DebugLogLevel, log_for_debugging, log_for_debugging_with_level};
use crate::utils::env_utils::is_env_truthy;
use crate::utils::process_env::{self, JsTruthy};

use super::common::{get_all_socket_paths, get_secure_socket_path};

/// Maps to: CC `mcpServer.ts:24` `EXTENSION_DOWNLOAD_URL`.
const EXTENSION_DOWNLOAD_URL: &str = "https://claude.ai/chrome";
/// Maps to: CC `mcpServer.ts:25-26` `BUG_REPORT_URL`, this repository's
/// (module docs).
const BUG_REPORT_URL: &str =
    "https://github.com/Haleclipse/CometixCode/issues/new?labels=bug,claude-in-chrome";

/// Maps to: CC `mcpServer.ts:30-34` `SAFE_BRIDGE_STRING_KEYS`: string
/// metadata keys safe to forward to analytics. Keys like error_message are
/// excluded because they could contain page content or user data.
const SAFE_BRIDGE_STRING_KEYS: [&str; 3] = ["bridge_status", "error_type", "tool_name"];

/// Maps to: CC `mcpServer.ts:36-40` `PERMISSION_MODES`.
const PERMISSION_MODES: [PermissionMode; 3] = [
    PermissionMode::Ask,
    PermissionMode::SkipAllPermissionChecks,
    PermissionMode::FollowAPlan,
];

/// Maps to: CC `mcpServer.ts:42-44` `isPermissionMode`, the type guard as
/// the mode `raw` names, if any.
fn is_permission_mode(raw: &str) -> Option<PermissionMode> {
    PERMISSION_MODES
        .into_iter()
        .find(|mode| mode.as_str() == raw)
}

/// Maps to: CC `mcpServer.ts:51-72` `getChromeBridgeUrl`: the Chrome bridge
/// URL based on environment and feature flag. Bridge is used when the
/// feature flag is enabled; ant users always get bridge. API key / 3P users
/// fall back to native messaging. `USER_TYPE === 'ant'` is the build's
/// internal capability; the bridge is not ported (module docs).
fn get_chrome_bridge_url() -> Option<&'static str> {
    let bridge_enabled = BRIDGE_CLIENT_PORTED
        && (has_internal_capability(InternalCapability::Tools)
            || crate::services::analytics::growthbook::get_feature_value_cached_may_be_stale(
                "tengu_copper_bridge",
                false,
            ));

    if !bridge_enabled {
        return None;
    }

    if is_env_truthy(process_env::var("USE_LOCAL_OAUTH").as_deref())
        || is_env_truthy(process_env::var("LOCAL_BRIDGE").as_deref())
    {
        return Some("ws://localhost:8765");
    }

    if is_env_truthy(process_env::var("USE_STAGING_OAUTH").as_deref()) {
        return Some("wss://bridge-staging.claudeusercontent.com");
    }

    Some("wss://bridge.claudeusercontent.com")
}

/// Maps to: CC `mcpServer.ts:74-79` `isLocalBridge`.
fn is_local_bridge() -> bool {
    is_env_truthy(process_env::var("USE_LOCAL_OAUTH").as_deref())
        || is_env_truthy(process_env::var("LOCAL_BRIDGE").as_deref())
}

/// Maps to: CC `mcpServer.ts:85-246` `createChromeContext`: the
/// `ClaudeForChromeContext` used by both the subprocess MCP server and the
/// in-process path in the MCP client. `env` is the server config's.
pub fn create_chrome_context(env: Option<&IndexMap<String, String>>) -> ClaudeForChromeContext {
    let logger: Arc<dyn Logger> = Arc::new(DebugLogger);
    let chrome_bridge_url = get_chrome_bridge_url();
    logger.info(&format!(
        "Bridge URL: {}",
        chrome_bridge_url.unwrap_or("none (using native socket)")
    ));
    let raw_permission_mode = env
        .and_then(|env| env.get("CLAUDE_CHROME_PERMISSION_MODE").cloned())
        .or_else(|| process_env::var("CLAUDE_CHROME_PERMISSION_MODE"));
    let mut initial_permission_mode = None;
    if let Some(raw_permission_mode) = raw_permission_mode.truthy() {
        match is_permission_mode(&raw_permission_mode) {
            Some(mode) => initial_permission_mode = Some(mode),
            None => logger.warn(&format!(
                "Invalid CLAUDE_CHROME_PERMISSION_MODE \"{raw_permission_mode}\". Valid values: {}",
                PERMISSION_MODES.map(PermissionMode::as_str).join(", ")
            )),
        }
    }

    ClaudeForChromeContext {
        server_name: "Claude in Chrome".to_owned(),
        logger: Arc::clone(&logger),
        socket_path: get_secure_socket_path(),
        get_socket_path: None,
        get_socket_paths: Some(Arc::new(get_all_socket_paths)),
        client_type_id: "claude-code".to_owned(),
        on_authentication_error: Arc::new({
            let logger = Arc::clone(&logger);
            move || {
                logger.warn(
                    "Authentication error occurred. Please ensure you are logged into the Claude browser extension with the same claude.ai account as Claude Code.",
                );
            }
        }),
        on_tool_call_disconnected: Arc::new(|| {
            format!(
                "Browser extension is not connected. Please ensure the Claude browser extension is installed and running ({EXTENSION_DOWNLOAD_URL}), and that you are logged into claude.ai with the same account as Claude Code. If this is your first time connecting to Chrome, you may need to restart Chrome for the installation to take effect. If you continue to experience issues, please report a bug: {BUG_REPORT_URL}"
            )
        }),
        is_disabled: None,
        on_extension_paired: Some(Arc::new({
            let logger = Arc::clone(&logger);
            move |device_id: &str, name: &str| {
                let _ = crate::utils::config::save_global_config(|config| {
                    let paired = config.chrome_extension.as_ref().is_some_and(|pairing| {
                        pairing.paired_device_id.as_deref() == Some(device_id)
                            && pairing.paired_device_name.as_deref() == Some(name)
                    });
                    if paired {
                        return;
                    }
                    config.chrome_extension = Some(crate::utils::config::ChromeExtension {
                        paired_device_id: Some(device_id.to_owned()),
                        paired_device_name: Some(name.to_owned()),
                    });
                });
                logger.info(&format!(
                    "Paired with \"{name}\" ({})",
                    device_id.chars().take(8).collect::<String>()
                ));
            }
        })),
        get_persisted_device_id: Some(Arc::new(|| {
            crate::utils::config::load_global_config()
                .chrome_extension
                .and_then(|pairing| pairing.paired_device_id)
        })),
        bridge_config: chrome_bridge_url.map(|url| BridgeConfig {
            url: url.to_owned(),
            get_user_id: Arc::new(|| {
                Box::pin(async {
                    crate::utils::config::load_global_config()
                        .oauth_account
                        .and_then(|account| account.account_uuid)
                })
            }),
            get_oauth_token: Arc::new(|| {
                Box::pin(async {
                    Some(
                        crate::utils::auth::get_claude_ai_oauth_tokens()
                            .map(|tokens| tokens.access_token)
                            .unwrap_or_default(),
                    )
                })
            }),
            dev_user_id: is_local_bridge().then(|| "dev_user_local".to_owned()),
        }),
        initial_permission_mode,
        // `...(USER_TYPE === 'ant' && { callAnthropicMessages })`: not
        // ported (module docs).
        track_event: Some(Arc::new(
            |event_name: &str, metadata: Option<&Map<String, Value>>| {
                let mut safe_metadata = Map::new();
                if let Some(metadata) = metadata {
                    for (key, value) in metadata {
                        // Rename 'status' to 'bridge_status' to avoid Datadog's reserved field
                        let safe_key = if key == "status" {
                            "bridge_status"
                        } else {
                            key.as_str()
                        };
                        if value.is_boolean() || value.is_number() {
                            safe_metadata.insert(safe_key.to_owned(), value.clone());
                        } else if value.is_string() && SAFE_BRIDGE_STRING_KEYS.contains(&safe_key) {
                            // Only forward allowlisted string keys — fields like error_message
                            // could contain page content or user data
                            safe_metadata.insert(safe_key.to_owned(), value.clone());
                        }
                    }
                }
                crate::services::analytics::log_event(event_name, Value::Object(safe_metadata));
            },
        )),
        on_remote_extension_warning: None,
    }
}

/// Maps to: CC `mcpServer.ts:248-275` `runClaudeInChromeMcpServer`: the
/// Claude in Chrome MCP server on stdio. Returns once stdin has ended, where
/// CC's process exits 0 (`shutdownAndExit`), the server closed; errors when
/// `enable_configs` does (CC's `enableConfigs()` throws only for a config
/// that does not parse; this one also for one it cannot read).
///
/// rmcp's lifecycle differs from the SDK's around it: a first message that
/// is not `initialize` ends the server (logged below; CC goes on serving),
/// a request before `initialize` is refused where the SDK answers it, and
/// once stdin ends, requests still running are given up to 5 seconds to
/// answer where CC exits at once.
pub async fn run_claude_in_chrome_mcp_server() -> anyhow::Result<()> {
    crate::utils::config::enable_configs()?;
    // `initializeAnalyticsSink()`: no backend (module docs).
    let context = create_chrome_context(None);

    let server = create_claude_for_chrome_mcp_server(context, None);
    let transport = rmcp::transport::stdio();

    log_for_debugging("[Claude in Chrome] Starting MCP server");
    // Exit when parent process dies (stdin pipe closes): a stdin that ends
    // before the client initializes ends it too.
    let service = match rmcp::ServiceExt::serve(server, transport).await {
        Ok(service) => service,
        Err(error) => {
            log_for_debugging(&format!(
                "[Claude in Chrome] MCP server ended before it started: {error}"
            ));
            return Ok(());
        }
    };
    log_for_debugging("[Claude in Chrome] MCP server started");
    let _ = service.waiting().await;
    // Flush analytics before exiting: `shutdown1PEventLogging()` and
    // `shutdownDatadog()` have no backend (module docs).
    Ok(())
}

/// Maps to: CC `mcpServer.ts:277-293` `DebugLogger`: each level into the
/// debug log.
struct DebugLogger;

impl Logger for DebugLogger {
    fn silly(&self, message: &str) {
        log_for_debugging_with_level(message, DebugLogLevel::Debug);
    }
    fn debug(&self, message: &str) {
        log_for_debugging_with_level(message, DebugLogLevel::Debug);
    }
    fn info(&self, message: &str) {
        log_for_debugging_with_level(message, DebugLogLevel::Info);
    }
    fn warn(&self, message: &str) {
        log_for_debugging_with_level(message, DebugLogLevel::Warn);
    }
    fn error(&self, message: &str) {
        log_for_debugging_with_level(message, DebugLogLevel::Error);
    }
}
