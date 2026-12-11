//! Maps to: `@modelcontextprotocol/sdk` 1.27.1 `dist/esm/types.js`.
//!
//! rmcp carries the protocol's types; what is here is what the carrier reads
//! that rmcp does not have: the protocol version the OAuth discovery
//! requests carry, the result schema the SDK `Client` validates a handler's
//! answer against, and the message `McpError` builds.

use crate::utils::zod::{self, Schema};

/// Maps to: `:2` `LATEST_PROTOCOL_VERSION`, the `MCP-Protocol-Version` OAuth
/// discovery requests carry.
pub(crate) const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";

/// Maps to: `ElicitResultSchema` (`:1797-1812`), `ResultSchema.extend(…)`:
/// an action, and a content whose values are strings, numbers, booleans or
/// arrays of strings; a `null` content is taken as none. `ResultSchema` is a
/// loose object with an optional `_meta` (`:101-107`); the `_meta` field is
/// left out, as a handler's `ElicitationResult` never carries one.
pub(crate) fn elicit_result_schema() -> &'static Schema {
    static SCHEMA: std::sync::OnceLock<Schema> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| {
        zod::passthrough_object(vec![
            (
                "action",
                zod::enumeration(vec!["accept", "decline", "cancel"]),
            ),
            (
                "content",
                zod::preprocess(
                    |value| (!value.is_null()).then(|| value.clone()),
                    zod::record(zod::union(vec![
                        zod::string(),
                        zod::number(),
                        zod::boolean(),
                        zod::array(zod::string()),
                    ]))
                    .optional(),
                ),
            ),
        ])
    })
}

/// Maps to: `new McpError(code, message)` (`:2016-2022`): the error's
/// message is `MCP error <code>: <message>`, and that whole string is what
/// `Protocol` sends as the JSON-RPC error's message when a request handler
/// throws it (`shared/protocol.js:390-398`).
pub(crate) fn mcp_error(code: rmcp::model::ErrorCode, message: &str) -> rmcp::ErrorData {
    rmcp::ErrorData::new(code, format!("MCP error {}: {message}", code.0), None)
}
