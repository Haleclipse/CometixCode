//! 1M-context entitlement checks.
//! Maps to CC `utils/model/check1mAccess.ts`.
//!
//! Every input is local: the opt-out env var, the cached OAuth scopes, and the
//! `cachedExtraUsageDisabledReason` snapshot last written by a rate-limit
//! header. Nothing here re-fetches an entitlement.

use crate::utils::config::CachedExtraUsageDisabledReason;

/// Maps to: CC `utils/model/check1mAccess.ts:11-43` `isExtraUsageEnabled`.
fn is_extra_usage_enabled() -> bool {
    match crate::utils::config::load_global_config().cached_extra_usage_disabled_reason {
        // No cache yet: treat as not enabled (conservative).
        CachedExtraUsageDisabledReason::Uncached => false,
        // No disabled reason from the API: extra usage is enabled.
        CachedExtraUsageDisabledReason::Enabled => true,
        // Provisioned but credits depleted still counts as enabled; every
        // other reason (and any unrecognized one) does not.
        CachedExtraUsageDisabledReason::Disabled(reason) => reason == "out_of_credits",
    }
}

/// Maps to: CC `utils/model/check1mAccess.ts:46-58` `checkOpus1mAccess`.
pub fn check_opus_1m_access() -> bool {
    if crate::utils::context::is_1m_context_disabled() {
        return false;
    }
    if crate::utils::auth::is_claude_ai_subscriber() {
        return is_extra_usage_enabled();
    }
    true
}

/// Maps to: CC `utils/model/check1mAccess.ts:60-72` `checkSonnet1mAccess`.
pub fn check_sonnet_1m_access() -> bool {
    if crate::utils::context::is_1m_context_disabled() {
        return false;
    }
    if crate::utils::auth::is_claude_ai_subscriber() {
        return is_extra_usage_enabled();
    }
    true
}
