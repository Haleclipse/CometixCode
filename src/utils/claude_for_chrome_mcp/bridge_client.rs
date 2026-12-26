//! Maps to: CC `packages/@ant/claude-for-chrome-mcp/src/bridgeClient.ts`
//! (not ported).
//!
//! The WebSocket bridge to the extension through the bridge server's
//! `/chrome` path (`BridgeClient`: discovery, pairing, permission requests,
//! browser switching). CC takes it when the context carries a
//! `bridgeConfig`, which `claudeInChrome/mcpServer.ts` gives only the
//! internal audience or a `tengu_copper_bridge` gate this port holds off.
//! Not ported (`docs/NOT_PORTING.md`): `claude_in_chrome/mcp_server.rs`
//! keeps CC's branch behind [`BRIDGE_CLIENT_PORTED`], so no context carries
//! a bridge configuration and the socket transports are always taken.

use std::sync::Arc;

use super::mcp_socket_client::create_mcp_socket_client;
use super::mcp_socket_pool::create_mcp_socket_pool;
use super::types::{ClaudeForChromeContext, SocketClient};

/// @cometix offset: the bridge client is not ported (module docs). While
/// this is false, `claude_in_chrome/mcp_server.rs#get_chrome_bridge_url`
/// builds no bridge configuration.
pub const BRIDGE_CLIENT_PORTED: bool = false;

/// Maps to: CC `bridgeClient.ts:1122-1126` `createBridgeClient`, as a stub:
/// not reached while [`BRIDGE_CLIENT_PORTED`] is false, and falling back to
/// the socket transport `createChromeSocketClient` would take without a
/// bridge configuration.
pub fn create_bridge_client(context: &ClaudeForChromeContext) -> Arc<dyn SocketClient> {
    if context.get_socket_paths.is_some() {
        Arc::new(create_mcp_socket_pool(context.clone()))
    } else {
        Arc::new(create_mcp_socket_client(context.clone()))
    }
}
