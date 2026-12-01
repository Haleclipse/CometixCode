//! Claude in Chrome constants and browser integration seams.
//!
//! Maps to CC `utils/claudeInChrome/`. The enable check and the extension
//! check are ported; the MCP server, native messaging and browser launch
//! remain outside this partial module.

pub mod common;
pub mod prompt;
pub mod setup;
pub mod setup_portable;
