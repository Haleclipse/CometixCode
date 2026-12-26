//! Maps to: CC's npm dependency `@ant/claude-for-chrome-mcp`
//! (`packages/@ant/claude-for-chrome-mcp/src/`, `index.ts`'s exports): the
//! Claude in Chrome MCP server and its connections to the native host. One
//! module per source file; `bridgeClient.ts` is not ported
//! ([`bridge_client`]).

pub mod bridge_client;
pub mod browser_tools;
pub mod mcp_server;
pub mod mcp_socket_client;
pub mod mcp_socket_pool;
pub mod tool_calls;
pub mod types;

pub use bridge_client::create_bridge_client;
pub use browser_tools::BROWSER_TOOLS;
pub use mcp_server::{create_chrome_socket_client, create_claude_for_chrome_mcp_server};
pub use types::{
    BridgeConfig, ChromeExtensionInfo, ClaudeForChromeContext, Logger, PermissionMode,
    SocketClient, local_platform_label,
};
