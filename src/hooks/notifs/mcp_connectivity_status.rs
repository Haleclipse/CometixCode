//! Maps to: CC `hooks/notifs/useMcpConnectivityStatus.tsx`.
//!
//! Cometix keeps this as a pure producer seam. It consumes an already-known MCP
//! connection snapshot and emits main-screen runtime notifications; it never
//! starts MCP clients, performs auth, contacts claude.ai, or writes settings.

use crate::context::notifications::{
    Notification, NotificationColor, NotificationPriority, NotificationSegment,
};
use iocraft::prelude::*;

pub const MCP_FAILED_KEY: &str = "mcp-failed";
pub const MCP_CLAUDEAI_FAILED_KEY: &str = "mcp-claudeai-failed";
pub const MCP_NEEDS_AUTH_KEY: &str = "mcp-needs-auth";
pub const MCP_CLAUDEAI_NEEDS_AUTH_KEY: &str = "mcp-claudeai-needs-auth";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum McpConnectionStatus {
    Connected,
    Failed,
    NeedsAuth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum McpConfigType {
    Local,
    SseIde,
    WsIde,
    ClaudeAiProxy,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct McpConnectivityClient {
    pub name: String,
    pub status: McpConnectionStatus,
    pub config_type: McpConfigType,
    /// Official `hasClaudeAiMcpEverConnected(name)` gate for claude.ai proxy
    /// failures/auth prompts. Local servers do not use this flag.
    pub claude_ai_ever_connected: bool,
}

impl McpConnectivityClient {
    pub fn new(
        name: impl Into<String>,
        status: McpConnectionStatus,
        config_type: McpConfigType,
    ) -> Self {
        Self {
            name: name.into(),
            status,
            config_type,
            claude_ai_ever_connected: false,
        }
    }

    pub fn with_claude_ai_ever_connected(mut self, connected: bool) -> Self {
        self.claude_ai_ever_connected = connected;
        self
    }
}

pub fn mcp_connectivity_notifications(
    clients: &[McpConnectivityClient],
    is_remote_mode: bool,
) -> Vec<Notification> {
    if is_remote_mode {
        return Vec::new();
    }

    let failed_local = clients
        .iter()
        .filter(|client| {
            client.status == McpConnectionStatus::Failed
                && !matches!(
                    client.config_type,
                    McpConfigType::SseIde | McpConfigType::WsIde | McpConfigType::ClaudeAiProxy
                )
        })
        .count();
    let failed_claude_ai = clients
        .iter()
        .filter(|client| {
            client.status == McpConnectionStatus::Failed
                && client.config_type == McpConfigType::ClaudeAiProxy
                && client.claude_ai_ever_connected
        })
        .count();
    let needs_auth_local = clients
        .iter()
        .filter(|client| {
            client.status == McpConnectionStatus::NeedsAuth
                && client.config_type != McpConfigType::ClaudeAiProxy
        })
        .count();
    let needs_auth_claude_ai = clients
        .iter()
        .filter(|client| {
            client.status == McpConnectionStatus::NeedsAuth
                && client.config_type == McpConfigType::ClaudeAiProxy
                && client.claude_ai_ever_connected
        })
        .count();

    let mut notifications = Vec::new();
    if failed_local > 0 {
        let noun = if failed_local == 1 {
            "server"
        } else {
            "servers"
        };
        notifications.push(mcp_segment_notification(
            MCP_FAILED_KEY,
            format!("{failed_local} MCP {noun} failed"),
            NotificationColor::Error,
        ));
    }
    if failed_claude_ai > 0 {
        let noun = if failed_claude_ai == 1 {
            "connector"
        } else {
            "connectors"
        };
        notifications.push(mcp_segment_notification(
            MCP_CLAUDEAI_FAILED_KEY,
            format!("{failed_claude_ai} claude.ai {noun} unavailable"),
            NotificationColor::Error,
        ));
    }
    if needs_auth_local > 0 {
        let auth_copy = if needs_auth_local == 1 {
            "server needs auth"
        } else {
            "servers need auth"
        };
        notifications.push(mcp_segment_notification(
            MCP_NEEDS_AUTH_KEY,
            format!("{needs_auth_local} MCP {auth_copy}"),
            NotificationColor::Warning,
        ));
    }
    if needs_auth_claude_ai > 0 {
        let auth_copy = if needs_auth_claude_ai == 1 {
            "connector needs auth"
        } else {
            "connectors need auth"
        };
        notifications.push(mcp_segment_notification(
            MCP_CLAUDEAI_NEEDS_AUTH_KEY,
            format!("{needs_auth_claude_ai} claude.ai {auth_copy}"),
            NotificationColor::Warning,
        ));
    }

    notifications
}

fn mcp_segment_notification(
    key: &'static str,
    heading: String,
    color: NotificationColor,
) -> Notification {
    let text = format!("{heading} · /mcp");
    Notification::text(key, text, NotificationPriority::Medium).with_segments(vec![
        NotificationSegment::text(heading).with_color(color),
        NotificationSegment::text(" · /mcp").with_dim(true),
    ])
}

/// Maps to: CC `hooks/notifs/useMcpConnectivityStatus.tsx:15-125`
/// `useMcpConnectivityStatus({ mcpClients })`, mounted by REPL (`:1137`).
///
/// `mcp_clients` is the REPL's `mcpClients` — CC's `useMergedClients` over
/// `AppState.mcp.clients` (the merged list equals `mcp.clients` here; see
/// `tool.rs`'s note that `initialMcpClients` is always empty and names are
/// unique). The effect re-runs when that list's connectivity signature
/// changes and adds each failed / needs-auth notification. Nothing in remote
/// mode.
pub fn use_mcp_connectivity_status(
    hooks: &mut Hooks,
    mcp_clients: &[crate::services::mcp::types::McpServerConnection],
) {
    // Pure field projection: the effect deps are hashed on every render, and
    // nothing here may touch the global config.
    let clients = mcp_clients
        .iter()
        .map(connectivity_client)
        .collect::<Vec<McpConnectivityClient>>();
    let notifications = crate::context::notifications::use_notifications(hooks);
    hooks.use_effect(
        {
            let clients = clients.clone();
            move || {
                // CC `:27` `getIsRemoteMode()`.
                if crate::bootstrap::state::get_is_remote_mode() {
                    return;
                }
                // CC `:39-49`: `hasClaudeAiMcpEverConnected` is asked only for
                // failed / needs-auth claude.ai connectors (the `&&` chains
                // short-circuit). It reads the global config, so — as in CC's
                // effect — it runs here, not while rendering.
                let clients = clients
                    .into_iter()
                    .map(|client| {
                        let candidate = matches!(
                            client.status,
                            McpConnectionStatus::Failed | McpConnectionStatus::NeedsAuth
                        ) && client.config_type == McpConfigType::ClaudeAiProxy;
                        let ever_connected = candidate
                            && crate::services::mcp::claudeai::has_claude_ai_mcp_ever_connected(
                                &client.name,
                            );
                        client.with_claude_ai_ever_connected(ever_connected)
                    })
                    .collect::<Vec<_>>();
                let mut notifications = notifications;
                for notification in mcp_connectivity_notifications(&clients, false) {
                    notifications.add_notification(notification);
                }
            }
        },
        clients,
    );
}

/// The `MCPServerConnection` projection into the hook's filter record: only
/// `failed` and `needs-auth` are counted; every other connection type reads
/// as `Connected` and is never matched. Pure: the `hasClaudeAiMcpEverConnected`
/// flag starts false and is filled in by the effect.
fn connectivity_client(
    server: &crate::services::mcp::types::McpServerConnection,
) -> McpConnectivityClient {
    use crate::services::mcp::types::{McpServerConnectionType, Transport};
    let status = match server.connection_type() {
        McpServerConnectionType::Failed => McpConnectionStatus::Failed,
        McpServerConnectionType::NeedsAuth => McpConnectionStatus::NeedsAuth,
        _ => McpConnectionStatus::Connected,
    };
    let config_type = match server.config().transport {
        Transport::SseIde => McpConfigType::SseIde,
        Transport::WsIde => McpConfigType::WsIde,
        Transport::ClaudeAiProxy => McpConfigType::ClaudeAiProxy,
        _ => McpConfigType::Local,
    };
    McpConnectivityClient::new(server.name(), status, config_type)
}
