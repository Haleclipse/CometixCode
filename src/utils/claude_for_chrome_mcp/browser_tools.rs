//! Maps to: CC `packages/@ant/claude-for-chrome-mcp/src/browserTools.ts`.
//!
//! `BROWSER_TOOLS` is data. `browser_tools.json` beside this file is the
//! array as `JSON.stringify(BROWSER_TOOLS, null, 2)` writes it (Node and Bun
//! write the same bytes), read once.

use std::sync::LazyLock;

use serde_json::Value;

/// Maps to: CC `browserTools.ts:1-546` `BROWSER_TOOLS`: each tool's `name`,
/// optional `title`, `description` and `inputSchema`, in order.
pub static BROWSER_TOOLS: LazyLock<Vec<Value>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("browser_tools.json")).expect("BROWSER_TOOLS is valid JSON")
});
