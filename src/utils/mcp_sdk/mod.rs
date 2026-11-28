//! Dependency-library carrier for `@modelcontextprotocol/sdk` 1.27.1 (CC
//! `package.json:49`; PORTING.md, dependency-library carrier).
//!
//! The OAuth client CC's `services/mcp/auth.ts` and its MCP transports call —
//! `auth()` and what it is built from — ported file by file from the
//! package's `dist/esm`: `client/auth.rs` ≙ `client/auth.js`,
//! `shared/auth.rs` ≙ `shared/auth.js`, `shared/auth_utils.rs` ≙
//! `shared/auth-utils.js`. rmcp carries the rest of the SDK (the protocol and
//! the transports); this carrier takes its OAuth orchestration's place.

pub(crate) mod client;
pub(crate) mod shared;

/// Maps to: `types.js:2` `LATEST_PROTOCOL_VERSION`, the
/// `MCP-Protocol-Version` OAuth discovery requests carry.
pub(crate) const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";
