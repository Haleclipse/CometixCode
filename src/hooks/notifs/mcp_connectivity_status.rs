//! Maps to: CC `hooks/notifs/useMcpConnectivityStatus.tsx`.
//!
//! Cometix keeps this as a pure producer seam. It consumes an already-known MCP
//! connection snapshot and emits main-screen runtime notifications; it never
//! starts MCP clients, performs auth, contacts claude.ai, or writes settings.

use crate::context::notifications::{
    Notification, NotificationColor, NotificationPriority, NotificationSegment,
};

pub const MCP_FAILED_KEY: &str = "mcp-failed";
pub const MCP_CLAUDEAI_FAILED_KEY: &str = "mcp-claudeai-failed";
pub const MCP_NEEDS_AUTH_KEY: &str = "mcp-needs-auth";
pub const MCP_CLAUDEAI_NEEDS_AUTH_KEY: &str = "mcp-claudeai-needs-auth";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpConnectionStatus {
    Connected,
    Failed,
    NeedsAuth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpConfigType {
    Local,
    SseIde,
    WsIde,
    ClaudeAiProxy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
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
