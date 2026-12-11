//! Maps to: CC `entrypoints/sdk/controlSchemas.ts`.
//!
//! Only the schemas a ported path reads are here; the rest of the control
//! protocol is still parsed where `cli/print.rs` and `cli/structured_io.rs`
//! read it.

use crate::utils::zod::{self, Schema};

/// Maps to: CC `entrypoints/sdk/controlSchemas.ts:538-545`
/// `SDKControlElicitationResponseSchema` — the SDK consumer's answer to an
/// `elicitation` control request: an action, and a content that is an object
/// when present.
pub fn sdk_control_elicitation_response_schema() -> &'static Schema {
    static SCHEMA: std::sync::OnceLock<Schema> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| {
        zod::object(vec![
            (
                "action",
                zod::enumeration(vec!["accept", "decline", "cancel"]),
            ),
            ("content", zod::record(zod::any()).optional()),
        ])
        .describe("Response from the SDK consumer for an elicitation request.")
    })
}
