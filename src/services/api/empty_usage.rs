//! Maps to: CC `services/api/emptyUsage.ts`.
//!
//! The zero usage, kept apart from `logging.ts` in CC so a light importer
//! (`bridge/bridgeMessaging.ts:21`) does not pull the API error stack in
//! with it.

use crate::entrypoints::sdk::sdk_utility_types::{CacheCreation, NonNullableUsage, ServerToolUse};

/// Maps to: CC `services/api/emptyUsage.ts:8-22` `EMPTY_USAGE`. The Rust
/// type leaves unset what CC starts as `'standard'`, `''`, `[]` and
/// `'standard'` (`query_engine::sdk_usage_value` writes those back).
pub const EMPTY_USAGE: NonNullableUsage = NonNullableUsage {
    input_tokens: 0,
    cache_creation_input_tokens: 0,
    cache_read_input_tokens: 0,
    output_tokens: 0,
    server_tool_use: ServerToolUse {
        web_search_requests: 0,
        web_fetch_requests: 0,
    },
    service_tier: None,
    cache_creation: CacheCreation {
        ephemeral_1h_input_tokens: 0,
        ephemeral_5m_input_tokens: 0,
    },
    inference_geo: None,
    iterations: None,
    speed: None,
};
