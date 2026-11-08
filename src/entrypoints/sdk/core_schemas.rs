//! Maps to: CC `entrypoints/sdk/coreSchemas.ts`.
//!
//! Only the schemas a ported path reads are here.

use serde::{Deserialize, Serialize};

/// Maps to: CC `entrypoints/sdk/coreSchemas.ts:17-28` `ModelUsageSchema` —
/// one model's usage in the session's `modelUsage` (`bootstrap/state.ts`)
/// and in a result's `modelUsage`. CC's `ModelUsage` type is generated from
/// this schema (`coreTypes.generated.ts`) and its callers import it from
/// `entrypoints/agentSdkTypes.ts`; the struct sits with the schema.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub web_search_requests: u64,
    #[serde(rename = "costUSD")]
    pub cost_usd: f64,
    pub context_window: u64,
    pub max_output_tokens: u64,
}

/// Maps to: CC `entrypoints/sdk/coreSchemas.ts:1268-1270` `SDKStatusSchema` —
/// `'compacting' | null`; the `null` is `None` wherever a status is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SdkStatus {
    Compacting,
}
