//! Privacy-level network gates.
//!
//! Maps to: CC `utils/privacyLevel.ts:1-52`.

use crate::utils::process_env::JsTruthy;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrivacyLevel {
    #[default]
    Default,
    NoTelemetry,
    EssentialTraffic,
}

pub fn get_privacy_level_with(get_env: &impl Fn(&str) -> Option<String>) -> PrivacyLevel {
    if get_env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC")
        .truthy()
        .is_some()
    {
        PrivacyLevel::EssentialTraffic
    } else if get_env("DISABLE_TELEMETRY").truthy().is_some() {
        PrivacyLevel::NoTelemetry
    } else {
        PrivacyLevel::Default
    }
}

pub fn get_privacy_level() -> PrivacyLevel {
    get_privacy_level_with(&|key| crate::utils::process_env::var(key))
}

pub fn is_essential_traffic_only() -> bool {
    get_privacy_level() == PrivacyLevel::EssentialTraffic
}

pub fn is_telemetry_disabled() -> bool {
    get_privacy_level() != PrivacyLevel::Default
}

pub fn get_essential_traffic_only_reason() -> Option<&'static str> {
    crate::utils::process_env::var("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC")
        .truthy()
        .is_some()
        .then_some("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC")
}
