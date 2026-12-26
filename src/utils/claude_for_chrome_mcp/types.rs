//! Maps to: CC `packages/@ant/claude-for-chrome-mcp/src/types.ts`.
//!
//! The package's callbacks are `Arc`'d closures, and its `SocketClient`
//! interface is a trait whose async methods return boxed futures. Logger
//! methods take the finished message: where CC passes rest arguments for
//! `util.format`, the caller formats them into it (an error by its
//! `toString()`, a value by its JSON), not by `util.inspect`.

use std::sync::Arc;

use futures::future::BoxFuture;
use serde_json::{Map, Value};

/// Maps to: CC `types.ts:1-7` `Logger`.
pub trait Logger: Send + Sync {
    fn info(&self, message: &str);
    fn error(&self, message: &str);
    fn warn(&self, message: &str);
    fn debug(&self, message: &str);
    fn silly(&self, message: &str);
}

/// Maps to: CC `types.ts:9-12` `PermissionMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionMode {
    Ask,
    SkipAllPermissionChecks,
    FollowAPlan,
}

impl PermissionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::SkipAllPermissionChecks => "skip_all_permission_checks",
            Self::FollowAPlan => "follow_a_plan",
        }
    }
}

/// Maps to: CC `types.ts:14-23` `BridgeConfig`.
#[derive(Clone)]
pub struct BridgeConfig {
    /// Bridge WebSocket base URL (e.g., wss://bridge.claudeusercontent.com)
    pub url: String,
    /// Returns the user's account UUID for the connection path
    pub get_user_id: Arc<dyn Fn() -> BoxFuture<'static, Option<String>> + Send + Sync>,
    /// Returns a valid OAuth token for bridge authentication
    pub get_oauth_token: Arc<dyn Fn() -> BoxFuture<'static, Option<String>> + Send + Sync>,
    /// Optional dev user ID for local development (bypasses OAuth)
    pub dev_user_id: Option<String>,
}

/// Maps to: CC `types.ts:26-31` `ChromeExtensionInfo`: metadata about a
/// connected Chrome extension instance.
#[derive(Clone, Debug)]
pub struct ChromeExtensionInfo {
    pub device_id: String,
    pub os_platform: Option<String>,
    pub connected_at: f64,
    pub name: Option<String>,
}

/// Maps to: CC `types.ts:33-62` `ClaudeForChromeContext`.
#[derive(Clone)]
pub struct ClaudeForChromeContext {
    pub server_name: String,
    pub logger: Arc<dyn Logger>,
    pub socket_path: String,
    /// Optional dynamic resolver for socket path. When provided, called on
    /// each connection attempt to handle runtime conditions (e.g., TMPDIR
    /// mismatch).
    pub get_socket_path: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// Optional resolver returning all available socket paths (for
    /// multi-profile support). When provided, a socket pool connects to all
    /// sockets and routes by tab ID.
    pub get_socket_paths: Option<Arc<dyn Fn() -> Vec<String> + Send + Sync>>,
    /// "desktop" | "claude-code"
    pub client_type_id: String,
    pub on_tool_call_disconnected: Arc<dyn Fn() -> String + Send + Sync>,
    pub on_authentication_error: Arc<dyn Fn() + Send + Sync>,
    pub is_disabled: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// Bridge WebSocket configuration. When provided, uses bridge instead of
    /// socket.
    pub bridge_config: Option<BridgeConfig>,
    /// If set, permission mode is sent to the extension immediately on
    /// bridge connection.
    pub initial_permission_mode: Option<PermissionMode>,
    /// Optional callback to track telemetry events for bridge connections
    pub track_event: Option<Arc<dyn Fn(&str, Option<&Map<String, Value>>) + Send + Sync>>,
    /// Called when user pairs with an extension via the browser pairing flow.
    pub on_extension_paired: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
    /// Returns the previously paired deviceId, if any.
    pub get_persisted_device_id: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    /// Called when a remote extension is auto-selected (only option
    /// available).
    pub on_remote_extension_warning: Option<Arc<dyn Fn(&ChromeExtensionInfo) + Send + Sync>>,
}

/// Maps to: CC `types.ts:68-74` `localPlatformLabel`: Node's
/// `process.platform` as the platform string Chrome extensions report via
/// `navigator.userAgentData.platform`.
pub fn local_platform_label() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        _ => "Linux",
    }
}

/// Maps to: CC `types.ts:77-88` `BridgePermissionRequest`: permission request
/// forwarded from the extension to the desktop for user approval.
#[derive(Clone, Debug)]
pub struct BridgePermissionRequest {
    /// Links to the pending tool_call
    pub tool_use_id: String,
    /// Unique ID for this permission request
    pub request_id: String,
    /// Tool type, e.g. "navigate", "click", "execute_javascript"
    pub tool_type: String,
    /// The URL/domain context
    pub url: String,
    /// Additional action data (click coordinates, text, etc.)
    pub action_data: Option<Map<String, Value>>,
}

/// Maps to: CC `types.ts:91-94` `BridgePermissionResponse`: desktop response
/// to a bridge permission request.
#[derive(Clone, Debug)]
pub struct BridgePermissionResponse {
    pub request_id: String,
    pub allowed: bool,
}

/// Maps to: CC `types.ts:97-102` `PermissionOverrides`: per-call permission
/// overrides, allowing each session to use its own permission state.
#[derive(Clone)]
pub struct PermissionOverrides {
    pub permission_mode: PermissionMode,
    pub allowed_domains: Option<Vec<String>>,
    /// Callback invoked when the extension requests user permission via the
    /// bridge.
    pub on_permission_request:
        Option<Arc<dyn Fn(BridgePermissionRequest) -> BoxFuture<'static, bool> + Send + Sync>>,
}

/// Maps to: CC `types.ts:115-118`, the notification `setNotificationHandler`'s
/// handler takes: `{ method, params? }`.
#[derive(Clone, Debug)]
pub struct Notification {
    pub method: String,
    pub params: Option<Value>,
}

/// A socket client's notification handler.
pub type NotificationHandler = Arc<dyn Fn(Notification) + Send + Sync>;

/// Maps to: CC `types.ts:126-133`, what `switchBrowser()` resolves to but
/// `null`.
#[derive(Clone, Debug)]
pub enum SwitchBrowserResult {
    Switched { device_id: String, name: String },
    NoOtherBrowsers,
}

/// Maps to: CC `types.ts:105-134` `SocketClient`: shared interface for
/// McpSocketClient and McpSocketPool. A rejection is an `anyhow::Error`,
/// a `SocketConnectionError` when CC's is one. The optional methods return
/// `None` where the client has no such method. `set_permission_mode`'s
/// domains are `args.allowed_domains as string[]`, passed on unchecked.
pub trait SocketClient: Send + Sync {
    fn ensure_connected(&self) -> BoxFuture<'_, anyhow::Result<bool>>;
    fn call_tool(
        &self,
        name: String,
        args: Map<String, Value>,
        permission_overrides: Option<PermissionOverrides>,
    ) -> BoxFuture<'_, anyhow::Result<Value>>;
    fn is_connected(&self) -> bool;
    fn disconnect(&self);
    fn set_notification_handler(&self, handler: NotificationHandler);
    /// Set permission mode for the current session. Only effective on
    /// BridgeClient.
    fn set_permission_mode(
        &self,
        _mode: PermissionMode,
        _allowed_domains: Option<Value>,
    ) -> Option<BoxFuture<'_, ()>> {
        None
    }
    /// Switch to a different browser. Only available on BridgeClient.
    fn switch_browser(&self) -> Option<BoxFuture<'_, Option<SwitchBrowserResult>>> {
        None
    }
}
