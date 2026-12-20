//! Claude in Chrome constants and browser integration seams.
//!
//! Maps to CC `utils/claudeInChrome/`. The enable check, the extension check
//! and the tool rendering overrides are ported; the MCP server, native
//! messaging and browser launch remain outside this partial module.

pub mod common;
pub mod prompt;
pub mod setup;
pub mod setup_portable;
pub mod tool_rendering;
