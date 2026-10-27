//! Bash timeout configuration.
//!
//! Maps to: CC `utils/timeouts.ts`.

use crate::utils::process_env::JsTruthy;
use crate::utils::string_utils::js_parse_int;

const DEFAULT_TIMEOUT_MS: u64 = 120_000;
const MAX_TIMEOUT_MS: u64 = 600_000;

/// The timeouts are integer milliseconds: a value past `u64::MAX`, which CC
/// keeps as a Number, saturates.
pub fn get_default_bash_timeout_ms_from_value(value: Option<&str>) -> u64 {
    if let Some(value) = value.truthy() {
        let parsed = js_parse_int(value, Some(10));
        if !parsed.is_nan() && parsed > 0.0 {
            return parsed as u64;
        }
    }
    DEFAULT_TIMEOUT_MS
}

/// Maps to CC `getDefaultBashTimeoutMs(env)`.
pub fn get_default_bash_timeout_ms() -> u64 {
    get_default_bash_timeout_ms_from_value(
        crate::utils::process_env::var("BASH_DEFAULT_TIMEOUT_MS")
            .truthy()
            .as_deref(),
    )
}

pub fn get_max_bash_timeout_ms_from_values(maximum: Option<&str>, default: Option<&str>) -> u64 {
    if let Some(maximum) = maximum.truthy() {
        let parsed = js_parse_int(maximum, Some(10));
        if !parsed.is_nan() && parsed > 0.0 {
            // Ensure max is at least as large as default. Past `u64::MAX`
            // the integer timeout saturates.
            return (parsed as u64).max(get_default_bash_timeout_ms_from_value(default));
        }
    }
    MAX_TIMEOUT_MS.max(get_default_bash_timeout_ms_from_value(default))
}

/// Maps to CC `getMaxBashTimeoutMs(env)`.
pub fn get_max_bash_timeout_ms() -> u64 {
    let maximum = crate::utils::process_env::var("BASH_MAX_TIMEOUT_MS").truthy();
    let default = crate::utils::process_env::var("BASH_DEFAULT_TIMEOUT_MS").truthy();
    get_max_bash_timeout_ms_from_values(maximum.as_deref(), default.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_values_match_js_parse_int_and_max_floor() {
        assert_eq!(get_default_bash_timeout_ms_from_value(None), 120_000);
        assert_eq!(
            get_default_bash_timeout_ms_from_value(Some("  +2500ms")),
            2_500
        );
        assert_eq!(get_default_bash_timeout_ms_from_value(Some("0")), 120_000);
        assert_eq!(get_default_bash_timeout_ms_from_value(Some("-1")), 120_000);
        // parseInt skips JS whitespace: U+FEFF is skipped, U+0085 is not.
        assert_eq!(
            get_default_bash_timeout_ms_from_value(Some("\u{feff}5000")),
            5_000
        );
        assert_eq!(
            get_default_bash_timeout_ms_from_value(Some("\u{85}5000")),
            120_000
        );
        assert_eq!(
            get_max_bash_timeout_ms_from_values(Some("1000"), Some("2500")),
            2_500
        );
        assert_eq!(
            get_max_bash_timeout_ms_from_values(None, Some("700000")),
            700_000
        );
    }
}
