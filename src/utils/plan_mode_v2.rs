//! Plan-mode V2 feature and concurrency policy.
//!
//! Maps to CC `utils/planModeV2.ts:1-60`.

use crate::utils::process_env::JsTruthy;
use crate::utils::string_utils::js_parse_int;

/// Maps to CC `utils/planModeV2.ts:5-29` `getPlanModeV2AgentCount()`.
pub fn get_plan_mode_v2_agent_count() -> usize {
    // Environment variable override takes precedence
    if let Some(value) = crate::utils::process_env::var("CLAUDE_CODE_PLAN_V2_AGENT_COUNT").truthy()
    {
        let count = js_parse_int(&value, Some(10));
        if !count.is_nan() && count > 0.0 && count <= 10.0 {
            // An integer in `1..=10`.
            return count as usize;
        }
    }
    let subscription = crate::utils::auth::get_subscription_type();
    let rate_limit_tier =
        crate::utils::auth::get_claude_ai_oauth_tokens().and_then(|tokens| tokens.rate_limit_tier);
    if (subscription.as_deref() == Some("max")
        && rate_limit_tier.as_deref() == Some("default_claude_max_20x"))
        || matches!(subscription.as_deref(), Some("enterprise" | "team"))
    {
        return 3;
    }
    1
}

/// Maps to CC `utils/planModeV2.ts:31-43`
/// `getPlanModeV2ExploreAgentCount()`.
pub fn get_plan_mode_v2_explore_agent_count() -> usize {
    if let Some(value) =
        crate::utils::process_env::var("CLAUDE_CODE_PLAN_V2_EXPLORE_AGENT_COUNT").truthy()
    {
        let count = js_parse_int(&value, Some(10));
        if !count.is_nan() && count > 0.0 && count <= 10.0 {
            // An integer in `1..=10`.
            return count as usize;
        }
    }
    3
}

/// Maps to CC `utils/planModeV2.ts:50-62`
/// `isPlanModeInterviewPhaseEnabled()`.
pub fn is_plan_mode_interview_phase_enabled() -> bool {
    if crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Prompts,
    ) {
        return true;
    }
    // The `isEnvDefinedFalsy` branch and the GrowthBook fallback both yield
    // `false`: GrowthBook delivery is intentionally absent. Preserve its source
    // default rather than inventing a cohort assignment.
    crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_PLAN_MODE_INTERVIEW_PHASE").as_deref(),
    )
}

/// Maps to: CC `utils/planModeV2.ts:88-95#getPewterLedgerVariant`.
/// GrowthBook delivery is excluded by the existing project boundary; preserve
/// the source's null fallback without inventing a local experiment assignment.
pub fn get_pewter_ledger_variant() -> Option<&'static str> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    #[test]
    fn plan_counts_match_official_parse_int_prefix_semantics() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        // The explore count falls back to 3 with no subscription input.
        for (input, expected) in [
            ("2x", 2),
            (" +3.5", 3),
            ("\u{feff}\u{b}4", 4),
            ("\u{85}4", 3),
            ("0x10", 3),
            ("11", 3),
            ("-2", 3),
        ] {
            let _env = EnvVarGuard::set("CLAUDE_CODE_PLAN_V2_EXPLORE_AGENT_COUNT", input);
            assert_eq!(
                get_plan_mode_v2_explore_agent_count(),
                expected,
                "{input:?}"
            );
        }
    }

    #[test]
    fn external_interview_gate_and_agent_counts_honor_official_env_precedence() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _interview = EnvVarGuard::set("CLAUDE_CODE_PLAN_MODE_INTERVIEW_PHASE", "true");
        let _agents = EnvVarGuard::set("CLAUDE_CODE_PLAN_V2_AGENT_COUNT", "2");
        let _explore = EnvVarGuard::set("CLAUDE_CODE_PLAN_V2_EXPLORE_AGENT_COUNT", "4");
        assert!(is_plan_mode_interview_phase_enabled());
        assert_eq!(get_plan_mode_v2_agent_count(), 2);
        assert_eq!(get_plan_mode_v2_explore_agent_count(), 4);
    }
}
