//! Maps to: CC `hooks/useIdeConnectionStatus.ts`.

use crate::services::mcp::types::{McpServerConnection, McpServerConnectionType, Transport};

/// CC `IdeStatus`; its `null`, with no server named `ide`, is `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IdeStatus {
    Connected,
    Disconnected,
    Pending,
}

/// CC `IdeConnectionResult`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IdeConnectionResult {
    pub status: Option<IdeStatus>,
    pub ide_name: Option<String>,
}

/// Maps to: CC `useIdeConnectionStatus` (`:11-33`). Its `useMemo` only spares
/// the lookup, so this is no hook.
pub fn use_ide_connection_status(mcp_clients: &[McpServerConnection]) -> IdeConnectionResult {
    let Some(ide_client) = mcp_clients.iter().find(|client| client.name() == "ide") else {
        return IdeConnectionResult::default();
    };
    let config = ide_client.config();
    IdeConnectionResult {
        status: Some(match ide_client.connection_type() {
            McpServerConnectionType::Connected => IdeStatus::Connected,
            McpServerConnectionType::Pending => IdeStatus::Pending,
            _ => IdeStatus::Disconnected,
        }),
        ide_name: matches!(config.transport, Transport::SseIde | Transport::WsIde)
            .then(|| config.ide_name.clone())
            .flatten(),
    }
}
