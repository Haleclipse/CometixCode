//! Shared analytics configuration.
//!
//! Maps to: CC `services/analytics/config.ts`.

/// Maps to: CC `services/analytics/config.ts:16-27` `isAnalyticsDisabled`.
pub fn is_analytics_disabled() -> bool {
    crate::utils::process_env::var("NODE_ENV").as_deref() == Some("test")
        || crate::utils::env_utils::is_env_truthy(
            crate::utils::process_env::var("CLAUDE_CODE_USE_BEDROCK").as_deref(),
        )
        || crate::utils::env_utils::is_env_truthy(
            crate::utils::process_env::var("CLAUDE_CODE_USE_VERTEX").as_deref(),
        )
        || crate::utils::env_utils::is_env_truthy(
            crate::utils::process_env::var("CLAUDE_CODE_USE_FOUNDRY").as_deref(),
        )
        || crate::utils::privacy_level::is_telemetry_disabled()
}
