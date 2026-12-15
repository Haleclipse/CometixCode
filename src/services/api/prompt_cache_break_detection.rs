//! Maps to: CC `services/api/promptCacheBreakDetection.ts`.
//!
//! Only the one-hour cache TTL is here: `queryModel` reads it, ungated, for
//! the thinking-clear latch (`claude.ts:1444-1456`). The cache-break
//! detection itself sits behind `PROMPT_CACHE_BREAK_DETECTION`, off in the
//! official build, and is not ported.

/// Maps to: CC `promptCacheBreakDetection.ts:126` `CACHE_TTL_1HOUR_MS`: the
/// server's one-hour prompt cache TTL.
pub const CACHE_TTL_1HOUR_MS: i64 = 60 * 60 * 1000;
