//! Maps to: CC `services/api/logging.ts`.
//!
//! Callers take `NonNullableUsage` and `EMPTY_USAGE` from here, as CC's do
//! (`logging.ts:42-43` re-exports them).
//!
//! Not yet ported: `logAPIQuery`, `logAPIError`, `logAPISuccess` and
//! `logAPISuccessAndDuration` (`:171-788`), with the state they write — the
//! billing chain's third batch (`docs/BILLING_CHAIN_CENSUS.md` M4).

pub use super::empty_usage::EMPTY_USAGE;
pub use crate::entrypoints::sdk::sdk_utility_types::NonNullableUsage;

/// Maps to: CC `services/api/logging.ts:46` `GlobalCacheStrategy`. The union
/// also names `'tool_based'`, which nothing produces (`claude.ts:1225-1229`
/// yields `'none'` or `'system_prompt'`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GlobalCacheStrategy {
    None,
    SystemPrompt,
}
