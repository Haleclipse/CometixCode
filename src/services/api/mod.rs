//! API service layer.
//! Maps to: CC services/api/ — decomposed into focused submodules.
//!
//! Contains the Claude API interaction layer: client construction, streaming
//! queries, retry logic, error classification, and message conversion.

/// Stage-based API request tracing (`COMETIX_TRACE` → `~/.claude/trace/`).
pub mod api_trace;

/// Claude API interaction: message conversion, caching, usage tracking, query wrappers.
/// Maps to: CC services/api/claude.ts
pub mod claude;

/// Maps to: CC services/api/emptyUsage.ts
pub mod empty_usage;

/// Maps to: CC services/api/logging.ts
pub mod logging;

/// Request/response dump for debugging (`COMETIX_DUMP_PROMPTS` → `dump-prompts/`).
/// Maps to: CC services/api/dumpPrompts.ts
pub mod dump_prompts;

/// Anthropic API client factory (Direct / Bedrock / Foundry / Vertex).
/// Maps to: CC services/api/client.ts
pub mod client;

/// Error formatting, SSL classification, HTML sanitization for API errors.
/// Maps to: CC services/api/errorUtils.ts
pub mod error_utils;

/// The user's first Claude Code token date, fetched after login.
/// Maps to: CC services/api/firstTokenDate.ts
pub mod first_token_date;

/// Overage credit grant cached API helpers.
/// Maps to: CC services/api/overageCreditGrant.ts
pub mod overage_credit_grant;

/// Prompt cache TTL constant; the cache-break detection is not ported.
/// Maps to: CC services/api/promptCacheBreakDetection.ts
pub mod prompt_cache_break_detection;

/// Guest passes referral cached API helpers.
/// Maps to: CC services/api/referral.ts
pub mod referral;

/// API error constants, classification, and user-facing message generation.
/// Maps to: CC services/api/errors.ts
pub mod errors;

/// Retry logic with exponential backoff, jitter, 529 fallback, and keep-alive.
/// Maps to: CC services/api/withRetry.ts
pub mod with_retry;

/// Maps to: CC `services/api/usage.ts`.
pub mod usage;
