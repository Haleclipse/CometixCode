//! Dependency-library carrier for `@modelcontextprotocol/sdk` 1.27.1 (CC
//! `package.json:49`; PORTING.md, dependency-library carrier).
//!
//! The OAuth client CC's `services/mcp/auth.ts` and its MCP transports call —
//! `auth()` and what it is built from — and the transports' authorization,
//! ported file by file from the package's `dist/esm`: `client/auth.rs` ≙
//! `client/auth.js`, `client/sse.rs` ≙ `client/sse.js` (the legacy SSE
//! transport whole), `client/streamable_http.rs` ≙ `client/streamableHttp.js`'s
//! `send` and its authorization, `shared/auth.rs` ≙ `shared/auth.js`,
//! `shared/auth_utils.rs` ≙ `shared/auth-utils.js`, `shared/transport.rs` ≙
//! `shared/transport.js`. rmcp carries the rest of the SDK: the protocol, the
//! Streamable HTTP transport sending with the carrier's clients, stdio.

pub(crate) mod client;
pub(crate) mod shared;

/// Maps to: `types.js:2` `LATEST_PROTOCOL_VERSION`, the
/// `MCP-Protocol-Version` OAuth discovery requests carry.
pub(crate) const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";
