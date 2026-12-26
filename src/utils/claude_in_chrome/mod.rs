//! Claude in Chrome constants and browser integration seams.
//!
//! Maps to CC `utils/claudeInChrome/`. Ported: the enable check, the
//! extension check, the native host and its install, browser detection and
//! launch, the bridge socket paths, the MCP server's context and process
//! entry, and the tool rendering overrides. Not yet: `setupClaudeInChrome`
//! (so nothing installs the native host or configures the MCP server yet),
//! `shouldAutoEnableClaudeInChrome` with its cached extension check, and
//! `prompt.ts` beyond the tool search instructions.

pub mod chrome_native_host;
pub mod common;
pub mod mcp_server;
pub mod prompt;
pub mod setup;
pub mod setup_portable;
pub mod tool_rendering;
