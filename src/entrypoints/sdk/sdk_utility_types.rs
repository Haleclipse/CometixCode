//! Maps to: CC `entrypoints/sdk/sdkUtilityTypes.ts`.
//!
//! The rebuild has this file only as a generated stub (`NonNullableUsage`
//! with five named token counts and an index signature); the type it stands
//! for is the SDK's `NonNullable<BetaUsage>`, whose fields `EMPTY_USAGE`
//! (`services/api/emptyUsage.ts:8-22`) and `updateUsage`
//! (`services/api/claude.ts:2924-2987`) spell out. That is the shape here.

use serde::{Deserialize, Serialize};

/// Maps to: CC `entrypoints/sdk/sdkUtilityTypes.ts` `NonNullableUsage`.
/// Cumulative token usage statistics with no nullable fields.
/// All fields default to 0 rather than being Option.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NonNullableUsage {
    pub input_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub output_tokens: u64,
    pub server_tool_use: ServerToolUse,
    pub service_tier: Option<String>,
    pub cache_creation: CacheCreation,
    pub inference_geo: Option<String>,
    pub iterations: Option<u64>,
    pub speed: Option<String>,
}

/// Maps to: CC `entrypoints/sdk/sdkUtilityTypes.ts`
/// `NonNullableUsage.server_tool_use`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServerToolUse {
    pub web_search_requests: u64,
    pub web_fetch_requests: u64,
}

/// Maps to: CC `entrypoints/sdk/sdkUtilityTypes.ts`
/// `NonNullableUsage.cache_creation`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CacheCreation {
    pub ephemeral_1h_input_tokens: u64,
    pub ephemeral_5m_input_tokens: u64,
}
