//! Effort helpers.
//! Maps to CC `utils/effort.ts`.

use crate::utils::ultracode::{catalog_entry, normalize_model_name};

use crate::constants::figures::{EFFORT_HIGH, EFFORT_LOW, EFFORT_MAX, EFFORT_MEDIUM, EFFORT_XHIGH};
use crate::utils::model::model_support_overrides::{
    ModelCapabilityOverride, get_3p_model_capability_override,
};
use crate::utils::string_utils::js_parse_int;
use serde::{Deserialize, Serialize};

/// Maps to CC `utils/effort.ts:11` `EffortLevel`, the enumerated half of the
/// level strings in `EFFORT_LEVELS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModelEffortLevel {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl ModelEffortLevel {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }

    pub(crate) fn title_label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Xhigh => "xHigh",
            Self::Max => "Max",
        }
    }

    pub(crate) fn symbol(self) -> &'static str {
        match self {
            Self::Low => EFFORT_LOW,
            Self::Medium => EFFORT_MEDIUM,
            Self::High => EFFORT_HIGH,
            Self::Xhigh => EFFORT_XHIGH,
            Self::Max => EFFORT_MAX,
        }
    }
}

/// Maps to CC `utils/effort.ts:13-18` `EFFORT_LEVELS`, which lists `low`,
/// `medium`, `high` and `max`. `xhigh` has no counterpart in CC 2.1.88; it
/// belongs to the CC 2.1.198 extended effort policy in `utils/ultracode.rs`.
pub const EFFORT_LEVELS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// Maps to CC `utils/effort.ts` `EffortValue`.
/// Can be "high" | "medium" | "low" | "max" or an integer override.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EffortValue {
    Named(String),
    Numeric(i64),
}

impl EffortValue {
    pub fn as_str(&self) -> String {
        match self {
            Self::Named(value) => value.clone(),
            Self::Numeric(value) => value.to_string(),
        }
    }
}

/// Maps to CC `utils/effort.ts#OpusDefaultEffortConfig`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpusDefaultEffortConfig {
    pub enabled: bool,
    pub dialog_title: String,
    pub dialog_description: String,
}

/// Maps to CC `utils/effort.ts#OPUS_DEFAULT_EFFORT_CONFIG_DEFAULT`.
pub fn opus_default_effort_config_default() -> OpusDefaultEffortConfig {
    OpusDefaultEffortConfig {
        enabled: true,
        dialog_title: "We recommend medium effort for Opus".to_string(),
        dialog_description: "Effort determines how long Claude thinks for when completing your task. We recommend medium effort for most tasks to balance speed and intelligence and maximize rate limits. Use ultrathink to trigger high effort when needed.".to_string(),
    }
}

/// Maps to CC `utils/effort.ts#getOpusDefaultEffortConfig`.
///
/// GrowthBook override lookup is intentionally not performed in Cometix; callers
/// receive the official default config unless a future feature-flag service
/// supplies an override at this same boundary.
pub fn get_opus_default_effort_config() -> OpusDefaultEffortConfig {
    opus_default_effort_config_default()
}

/// Maps to CC `utils/effort.ts#isEffortLevel`.
pub fn is_effort_level(value: &str) -> bool {
    EFFORT_LEVELS.contains(&value)
}

/// Maps to CC `utils/effort.ts#parseEffortValue`.
pub fn parse_effort_value(value: &str) -> Option<EffortValue> {
    if value.is_empty() {
        return None;
    }
    // CC does not trim before checking named levels. JavaScript `parseInt`
    // below still accepts leading whitespace for numeric values.
    let lower = value.to_lowercase();
    if is_effort_level(&lower) {
        return Some(EffortValue::Named(lower));
    }
    let numeric_value = js_parse_int(&lower, Some(10));
    if numeric_value.is_nan() || !is_valid_numeric_effort(numeric_value) {
        return None;
    }
    // `EffortValue::Numeric` is an integer: a finite Number past i64
    // saturates.
    Some(EffortValue::Numeric(numeric_value as i64))
}

/// Maps to CC `utils/effort.ts:198-200#isValidNumericEffort`:
/// `Number.isInteger(value)`.
pub fn is_valid_numeric_effort(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0
}

/// Counterpart of CC `utils/effort.ts:23-49` `modelSupportsEffort`; follows
/// the CC 2.1.198 extended effort policy (the model catalog in
/// `utils/ultracode.rs`) and differs from 2.1.88, which checks `CLAUDE_CODE_ALWAYS_ENABLE_EFFORT`
/// before the 3P override, accepts `opus-4-6` and `sonnet-4-6`, rejects every
/// other name containing `haiku`, `sonnet` or `opus`, and otherwise answers
/// true only on the first-party provider.
pub fn model_supports_effort(model: &str) -> bool {
    if let Some(value) = get_3p_model_capability_override(model, ModelCapabilityOverride::Effort) {
        return value;
    }
    let n = normalize_model_name(model);
    if n.contains("claude-3-")
        || matches!(
            n.as_str(),
            "claude-opus-4-0"
                | "claude-opus-4-1"
                | "claude-sonnet-4-0"
                | "claude-sonnet-4-5"
                | "claude-haiku-4-5"
        )
    {
        return false;
    }
    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_ALWAYS_ENABLE_EFFORT").as_deref(),
    ) {
        return true;
    }
    catalog_entry(&n).is_some_and(|entry| entry.capabilities.contains(&"effort"))
        || n == "claude-mythos-5"
        || provider_supports_effort_default()
}

/// Counterpart of CC `utils/effort.ts:53-65` `modelSupportsMaxEffort`;
/// follows the CC 2.1.198 extended effort policy (the model catalog in
/// `utils/ultracode.rs`) and differs from 2.1.88, which after the 3P override
/// accepts only names
/// containing `opus-4-6` and, for internal users, any `resolveAntModel`
/// match.
pub fn model_supports_max_effort(model: &str) -> bool {
    if let Some(value) = get_3p_model_capability_override(model, ModelCapabilityOverride::MaxEffort)
    {
        return value;
    }
    let n = normalize_model_name(model);
    if n.contains("claude-3-")
        || matches!(
            n.as_str(),
            "claude-opus-4-0"
                | "claude-opus-4-1"
                | "claude-opus-4-5"
                | "claude-sonnet-4-0"
                | "claude-sonnet-4-5"
                | "claude-haiku-4-5"
        )
    {
        return false;
    }
    catalog_entry(&n).is_some_and(|entry| entry.capabilities.contains(&"max_effort"))
        || n == "claude-mythos-5"
        || provider_supports_effort_default()
}

/// No counterpart in CC 2.1.88, which has no `xhigh` level; part of the
/// CC 2.1.198 extended effort policy in `utils/ultracode.rs`.
pub fn model_supports_xhigh_effort(model: &str) -> bool {
    if let Some(value) =
        get_3p_model_capability_override(model, ModelCapabilityOverride::XhighEffort)
    {
        return value;
    }
    let n = normalize_model_name(model);
    if n.contains("claude-3-")
        || matches!(
            n.as_str(),
            "claude-opus-4-0"
                | "claude-opus-4-1"
                | "claude-opus-4-5"
                | "claude-opus-4-6"
                | "claude-sonnet-4-0"
                | "claude-sonnet-4-5"
                | "claude-sonnet-4-6"
                | "claude-haiku-4-5"
        )
    {
        return false;
    }
    catalog_entry(&n).is_some_and(|entry| entry.capabilities.contains(&"xhigh_effort"))
        || n == "claude-mythos-5"
        || provider_supports_effort_default()
}

/// No counterpart in CC 2.1.88: the provider default of the CC 2.1.198
/// extended effort policy in `utils/ultracode.rs` (first-party, Bedrock and
/// Foundry). Keep the
/// provider gate; do not copy ALLOW_THIRD_PARTY_WORKFLOWS's bypass.
fn provider_supports_effort_default() -> bool {
    use crate::utils::model::providers::{ApiProvider, get_api_provider};
    matches!(
        get_api_provider(),
        ApiProvider::FirstParty | ApiProvider::Bedrock | ApiProvider::Foundry
    )
}

/// Counterpart of CC `utils/effort.ts:136-142#getEffortEnvOverride`; follows
/// the CC 2.1.198 extended effort policy and differs from 2.1.88: 2.1.88
/// passes the value to `parseEffortValue` (a level or an integer), this reads
/// it with `ultracode::parse_extended_effort_level` (named levels, `xhigh`
/// included, no integers).
///
/// Rust uses `Option<Option<EffortValue>>` for the official three states:
/// `None` = absent/invalid, `Some(None)` = `auto`/`unset`, and
/// `Some(Some(value))` = an explicit override.
pub fn get_effort_env_override() -> Option<Option<EffortValue>> {
    let env_override = crate::utils::process_env::var("CLAUDE_CODE_EFFORT_LEVEL")?;
    let lower = env_override.to_lowercase();
    if matches!(lower.as_str(), "unset" | "auto") {
        return Some(None);
    }
    crate::utils::ultracode::parse_extended_effort_level(&env_override)
        .map(|level| Some(EffortValue::Named(level.to_string())))
}

/// Counterpart of CC `utils/effort.ts:152-167#resolveAppliedEffort`; follows
/// the CC 2.1.198 extended effort policy and differs from 2.1.88, which has
/// no `modelSupportsEffort` gate, no launch-pinned model default, no
/// organization-limit clamp and no `xhigh` clamp: env override (`null` →
/// none) ?? app state ?? model default, then `max` → `high` without max
/// support.
pub fn resolve_applied_effort(
    model: &str,
    app_state_effort: Option<&EffortValue>,
) -> Option<EffortValue> {
    if !model_supports_effort(model) {
        return None;
    }
    let pinned = crate::utils::ultracode::is_launch_effort_pinned(model);
    let model_default = get_default_effort_for_model(model);
    let mut resolved = match get_effort_env_override() {
        Some(None) if !pinned => return None,
        Some(Some(effort)) => Some(effort),
        _ => if pinned { model_default.clone() } else { None }
            .or_else(|| app_state_effort.cloned())
            .or(model_default),
    }?;
    if let EffortValue::Named(level) = &resolved {
        resolved = EffortValue::Named(crate::utils::ultracode::clamp_effort_to_org_limit(
            level, model,
        ));
    }
    clamp_max_effort(model, resolved)
}

/// Maps to: CC `utils/effort.ts:107-111` `getInitialEffortSetting`.
pub fn get_initial_effort_setting() -> Option<EffortValue> {
    crate::utils::settings::get_initial_settings()
        .effort_level
        .as_deref()
        .and_then(parse_effort_value)
        .and_then(|effort| to_persistable_effort(Some(&effort)).map(|_| effort))
}

/// Maps to CC `utils/effort.ts#getDisplayedEffortLevel`.
pub fn get_displayed_effort_level(
    model: &str,
    app_state_effort: Option<&EffortValue>,
) -> &'static str {
    let resolved = resolve_applied_effort(model, app_state_effort)
        .unwrap_or_else(|| EffortValue::Named("high".to_string()));
    convert_effort_value_to_level(&resolved)
}

/// Maps to CC `utils/effort.ts#getEffortSuffix`.
pub fn get_effort_suffix(model: &str, effort_value: Option<&EffortValue>) -> String {
    let Some(effort_value) = effort_value else {
        return String::new();
    };
    let Some(resolved) = resolve_applied_effort(model, Some(effort_value)) else {
        return String::new();
    };
    format!(" with {} effort", convert_effort_value_to_level(&resolved))
}

/// CC's `process.env.USER_TYPE === 'ant'` (`effort.ts:61/:101/:209/:244/:282`)
/// — a build-time `--define` constant, not a runtime env read
/// (`constants/keys.ts:4`, `REPLTool/constants.ts:19`). Maps to the
/// `anthropic_internal` Cargo feature.
fn is_ant_user() -> bool {
    crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Models,
    )
}

/// Maps to CC `utils/effort.ts:95-105` `toPersistableEffort`, which keeps
/// `low`, `medium` and `high`, and `max` for internal users only. `xhigh`
/// has no counterpart in CC 2.1.88; it is the CC 2.1.198 extended effort level
/// of `utils/ultracode.rs`, persisted through this same filter.
pub fn to_persistable_effort(value: Option<&EffortValue>) -> Option<String> {
    match value {
        Some(EffortValue::Named(level))
            // @cometix: persist `max` as a production effortLevel (CC 2.1.88: ant-only).
            if matches!(level.as_str(), "low" | "medium" | "high" | "xhigh" | "max") =>
        {
            Some(level.clone())
        }
        _ => None,
    }
}

/// Maps to CC `utils/effort.ts#resolvePickerEffortPersistence`.
/// A disk-persisted choice or an explicit picker adjustment remains sticky;
/// an untouched model default stays implicit.
pub fn resolve_picker_effort_persistence(
    picked: Option<&EffortValue>,
    model_default: &EffortValue,
    prior_persisted: Option<&str>,
    toggled_in_picker: bool,
) -> Option<EffortValue> {
    let had_explicit = prior_persisted.is_some() || toggled_in_picker;
    (had_explicit || picked != Some(model_default))
        .then(|| picked.cloned())
        .flatten()
}

/// Counterpart of CC `utils/effort.ts:202-216#convertEffortValueToLevel`;
/// follows the CC 2.1.198 extended effort policy and differs from 2.1.88 by
/// keeping `xhigh`, which 2.1.88 does not know and maps to `high`.
pub fn convert_effort_value_to_level(value: &EffortValue) -> &'static str {
    match value {
        EffortValue::Named(level) => {
            if is_effort_level(level) {
                match level.as_str() {
                    "low" => "low",
                    "medium" => "medium",
                    "high" => "high",
                    "xhigh" => "xhigh",
                    "max" => "max",
                    _ => "high",
                }
            } else {
                "high"
            }
        }
        // CC `:209` — `process.env.USER_TYPE === 'ant' && typeof value === 'number'`.
        EffortValue::Numeric(value) if is_ant_user() => {
            if *value <= 50 {
                "low"
            } else if *value <= 85 {
                "medium"
            } else if *value <= 100 {
                "high"
            } else {
                "max"
            }
        }
        EffortValue::Numeric(_) => "high",
    }
}

/// Counterpart of CC `utils/effort.ts:224-235#getEffortLevelDescription`;
/// follows the CC 2.1.198 extended effort policy and differs from 2.1.88,
/// which has no `xhigh` text and describes `max` as "Maximum capability with
/// deepest reasoning (Opus 4.6 only)".
pub fn get_effort_level_description(level: &str) -> &'static str {
    match level {
        "low" => "Quick, straightforward implementation with minimal overhead",
        "medium" => "Balanced approach with standard implementation and testing",
        "high" => "Comprehensive implementation with extensive testing and documentation",
        "xhigh" => "Extended reasoning with thorough analysis (Fable 5, Opus 4.7+, Sonnet 5)",
        "max" => "Maximum capability with deepest reasoning (Fable 5, Opus 4.6+, Sonnet 4.6+)",
        _ => "Balanced approach with standard implementation and testing",
    }
}

/// Maps to CC `utils/effort.ts#getEffortValueDescription`.
pub fn get_effort_value_description(value: &EffortValue) -> String {
    match value {
        // CC `:244` — the same runtime env gate.
        EffortValue::Numeric(value) if is_ant_user() => {
            format!("[ANT-ONLY] Numeric effort value of {value}")
        }
        EffortValue::Named(level) => get_effort_level_description(level).to_string(),
        EffortValue::Numeric(_) => {
            "Balanced approach with standard implementation and testing".to_string()
        }
    }
}

/// Counterpart of CC `utils/effort.ts:279-329#getDefaultEffortForModel`;
/// follows the CC 2.1.198 extended effort policy (the model catalog's default,
/// else `high`) and differs from 2.1.88, which returns the internal model
/// config's level for internal users, `medium` for `opus-4-6` on Pro (and on
/// Max/Team with the Opus default-effort config), `medium` when ultrathink is
/// on and the model supports effort, and otherwise no value.
pub fn get_default_effort_for_model(model: &str) -> Option<EffortValue> {
    let n = normalize_model_name(model);
    Some(EffortValue::Named(
        catalog_entry(&n)
            .map_or("high", |entry| entry.default_effort)
            .to_string(),
    ))
}

fn clamp_max_effort(model: &str, effort: EffortValue) -> Option<EffortValue> {
    match effort {
        EffortValue::Named(level) if level == "max" && !model_supports_max_effort(model) => {
            Some(EffortValue::Named("high".to_string()))
        }
        EffortValue::Named(level) if level == "xhigh" && !model_supports_xhigh_effort(model) => {
            Some(EffortValue::Named("high".to_string()))
        }
        other => Some(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    #[test]
    fn parse_effort_value_matches_official_parse_int_behavior() {
        assert_eq!(
            parse_effort_value("MEDIUM"),
            Some(EffortValue::Named("medium".to_string()))
        );
        assert_eq!(parse_effort_value("101"), Some(EffortValue::Numeric(101)));
        assert_eq!(parse_effort_value("12.9"), Some(EffortValue::Numeric(12)));
        assert_eq!(parse_effort_value("0x10"), Some(EffortValue::Numeric(0)));
        assert_eq!(parse_effort_value("invalid"), None);
        assert_eq!(parse_effort_value(" low "), None);
        assert_eq!(parse_effort_value(" 101 "), Some(EffortValue::Numeric(101)));
        assert_eq!(parse_effort_value(""), None);
        // JS whitespace before the digits, and a Number past i64.
        assert_eq!(
            parse_effort_value("\u{feff}7"),
            Some(EffortValue::Numeric(7))
        );
        assert_eq!(parse_effort_value("\u{85}7"), None);
        assert_eq!(
            parse_effort_value("100000000000000000000"),
            Some(EffortValue::Numeric(i64::MAX))
        );
        // Past 1e308 parseInt gives Infinity, which `Number.isInteger`
        // rejects.
        assert_eq!(parse_effort_value(&format!("1{}", "0".repeat(309))), None);
        assert_eq!(parse_effort_value(&format!("-1{}", "0".repeat(309))), None);
        assert_eq!(
            parse_effort_value(&format!("1{}", "0".repeat(308))),
            Some(EffortValue::Numeric(i64::MAX))
        );
    }

    #[test]
    fn picker_persistence_keeps_explicit_values_and_drops_untouched_defaults() {
        let high = EffortValue::Named("high".to_string());
        let xhigh = EffortValue::Named("xhigh".to_string());

        assert_eq!(
            resolve_picker_effort_persistence(Some(&high), &high, None, false),
            None
        );
        assert_eq!(
            resolve_picker_effort_persistence(Some(&high), &high, Some("high"), false),
            Some(high.clone())
        );
        assert_eq!(
            resolve_picker_effort_persistence(Some(&xhigh), &high, None, false),
            Some(xhigh.clone())
        );
        assert_eq!(
            resolve_picker_effort_persistence(Some(&high), &high, None, true),
            Some(high)
        );
    }

    #[test]
    fn model_supports_effort_matches_official_public_model_gates() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_ALWAYS_ENABLE_EFFORT");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_VERTEX");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_FOUNDRY");

        assert!(model_supports_effort("claude-opus-4-6-20260101"));
        assert!(model_supports_effort("claude-sonnet-4-6-20260101"));
        assert!(model_supports_max_effort("claude-opus-4-6"));
        assert!(model_supports_max_effort("claude-sonnet-4-6"));
        assert!(model_supports_max_effort("unknown-first-party-model"));
        assert!(!model_supports_xhigh_effort("claude-opus-4-6"));
        assert!(!model_supports_xhigh_effort("claude-sonnet-4-6"));
        assert!(!model_supports_max_effort("claude-sonnet-4-5"));
        assert!(!model_supports_effort("claude-sonnet-4-20250514"));
        assert!(!model_supports_effort("claude-3-haiku-20240307"));
        assert!(model_supports_effort("unknown-first-party-model"));

        crate::utils::process_env::set("CLAUDE_CODE_USE_BEDROCK", "1");
        assert!(model_supports_effort("unknown-third-party-model"));

        crate::utils::process_env::set("CLAUDE_CODE_ALWAYS_ENABLE_EFFORT", "1");
        assert!(!model_supports_effort("claude-3-haiku-20240307"));

        crate::utils::process_env::remove("CLAUDE_CODE_ALWAYS_ENABLE_EFFORT");
        crate::utils::process_env::remove("CLAUDE_CODE_USE_BEDROCK");
    }

    #[test]
    fn effort_suffix_matches_official_explicit_effort_display() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_EFFORT_LEVEL");

        assert_eq!(get_effort_suffix("claude-opus-4-6", None), "");
        assert_eq!(
            get_effort_suffix(
                "claude-opus-4-5",
                Some(&EffortValue::Named("max".to_string()))
            ),
            " with high effort"
        );
        assert_eq!(
            get_effort_suffix(
                "claude-opus-4-6",
                Some(&EffortValue::Named("medium".to_string()))
            ),
            " with medium effort"
        );

        crate::utils::process_env::set("CLAUDE_CODE_EFFORT_LEVEL", "low");
        assert_eq!(
            get_effort_suffix(
                "claude-opus-4-6",
                Some(&EffortValue::Named("high".to_string()))
            ),
            " with low effort"
        );
        crate::utils::process_env::remove("CLAUDE_CODE_EFFORT_LEVEL");
    }

    struct InitialSettingsGuard {
        previous_allowed_sources: Vec<String>,
        previous_flag_path: Option<std::path::PathBuf>,
        previous_flag_inline: Option<serde_json::Value>,
        managed_root: std::path::PathBuf,
        _managed_path_env: EnvVarGuard,
    }

    impl InitialSettingsGuard {
        fn new() -> Self {
            let managed_root = std::env::temp_dir().join(format!(
                "cometix-effort-settings-{}",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::create_dir_all(&managed_root).expect("create isolated managed settings root");
            let managed_path_env =
                EnvVarGuard::set("CLAUDE_CODE_MANAGED_SETTINGS_PATH", &managed_root);
            let previous_allowed_sources = crate::bootstrap::state::get_allowed_setting_sources();
            let previous_flag_path = crate::utils::settings::get_flag_settings_path();
            let previous_flag_inline = crate::utils::settings::get_flag_settings_inline();
            crate::bootstrap::state::set_allowed_setting_sources(Vec::new());
            crate::utils::settings::set_flag_settings_path(None);
            crate::utils::settings::set_flag_settings_inline(None);
            Self {
                previous_allowed_sources,
                previous_flag_path,
                previous_flag_inline,
                managed_root,
                _managed_path_env: managed_path_env,
            }
        }

        fn set_effort_level(&self, effort_level: &str) {
            crate::utils::settings::set_flag_settings_inline(Some(serde_json::json!({
                "effortLevel": effort_level,
            })));
        }
    }

    impl Drop for InitialSettingsGuard {
        fn drop(&mut self) {
            crate::bootstrap::state::set_allowed_setting_sources(
                self.previous_allowed_sources.clone(),
            );
            crate::utils::settings::set_flag_settings_path(self.previous_flag_path.clone());
            crate::utils::settings::set_flag_settings_inline(self.previous_flag_inline.clone());
            let _ = std::fs::remove_dir_all(&self.managed_root);
        }
    }

    #[test]
    fn initial_effort_setting_matches_official_canonical_settings() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let settings = InitialSettingsGuard::new();

        settings.set_effort_level("medium");
        assert_eq!(
            get_initial_effort_setting(),
            Some(EffortValue::Named("medium".to_string()))
        );

        // @cometix: persist `max` as a production effortLevel (CC 2.1.88: ant-only).
        settings.set_effort_level("max");
        assert_eq!(
            get_initial_effort_setting(),
            Some(EffortValue::Named("max".to_string()))
        );
    }

    #[test]
    fn effort_env_override_preserves_official_absent_auto_and_explicit_states() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _restore = EnvVarGuard::unset("CLAUDE_CODE_EFFORT_LEVEL");

        crate::utils::process_env::remove("CLAUDE_CODE_EFFORT_LEVEL");
        assert_eq!(get_effort_env_override(), None);
        crate::utils::process_env::set("CLAUDE_CODE_EFFORT_LEVEL", "AUTO");
        assert_eq!(get_effort_env_override(), Some(None));
        crate::utils::process_env::set("CLAUDE_CODE_EFFORT_LEVEL", "medium");
        assert_eq!(
            get_effort_env_override(),
            Some(Some(EffortValue::Named("medium".to_string())))
        );
        crate::utils::process_env::set("CLAUDE_CODE_EFFORT_LEVEL", "not-an-effort");
        assert_eq!(get_effort_env_override(), None);
        crate::utils::process_env::set("CLAUDE_CODE_EFFORT_LEVEL", "101");
        assert_eq!(get_effort_env_override(), None);
    }

    #[test]
    fn resolve_applied_effort_honors_env_unset_and_max_downgrade() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_env::remove("CLAUDE_CODE_EFFORT_LEVEL");

        assert_eq!(
            resolve_applied_effort(
                "claude-opus-4-5-20251101",
                Some(&EffortValue::Named("max".to_string()))
            ),
            Some(EffortValue::Named("high".to_string()))
        );
        assert_eq!(
            resolve_applied_effort(
                "claude-opus-4-6-20260101",
                Some(&EffortValue::Named("max".to_string()))
            ),
            Some(EffortValue::Named("max".to_string()))
        );
        assert_eq!(
            resolve_applied_effort(
                "claude-opus-4-6-20260101",
                Some(&EffortValue::Named("xhigh".to_string()))
            ),
            Some(EffortValue::Named("high".to_string()))
        );
        assert_eq!(
            resolve_applied_effort(
                "claude-opus-4-7",
                Some(&EffortValue::Named("xhigh".to_string()))
            ),
            Some(EffortValue::Named("xhigh".to_string()))
        );

        crate::utils::process_env::set("CLAUDE_CODE_EFFORT_LEVEL", "unset");
        assert_eq!(
            resolve_applied_effort(
                "claude-opus-4-6-20260101",
                Some(&EffortValue::Named("high".to_string()))
            ),
            None
        );
        crate::utils::process_env::set("CLAUDE_CODE_EFFORT_LEVEL", "low");
        assert_eq!(
            resolve_applied_effort(
                "claude-opus-4-6-20260101",
                Some(&EffortValue::Named("high".to_string()))
            ),
            Some(EffortValue::Named("low".to_string()))
        );

        crate::utils::process_env::remove("CLAUDE_CODE_EFFORT_LEVEL");
    }
}
