//! Bash timeout configuration.
//!
//! Maps to: CC `utils/timeouts.ts`.

use crate::utils::process_env::JsTruthy;
use crate::utils::string_utils::js_parse_int;

const DEFAULT_TIMEOUT_MS: u64 = 120_000;
const MAX_TIMEOUT_MS: u64 = 600_000;

/// Maps to CC `timeouts.ts:12-21` `getDefaultBashTimeoutMs`.
///
/// Deviation: CC accepts any positive value, and one past 2^31-1 reaches
/// `setTimeout` as every command's timeout, which fires after 1 ms and kills
/// the command at once. Such a value falls back here as an invalid one does.
pub fn get_default_bash_timeout_ms() -> u64 {
    if let Some(value) = crate::utils::process_env::var("BASH_DEFAULT_TIMEOUT_MS").truthy() {
        let parsed = js_parse_int(&value, Some(10));
        if !parsed.is_nan() && parsed > 0.0 && parsed <= f64::from(i32::MAX) {
            return parsed as u64;
        }
    }
    DEFAULT_TIMEOUT_MS
}

/// Maps to CC `timeouts.ts:28-38` `getMaxBashTimeoutMs`. The max is prompt
/// and schema text for Bash and a `Math.min` cap for PowerShell, so a large
/// value breaks nothing by itself and is taken as CC takes it; past `u64` it
/// saturates.
pub fn get_max_bash_timeout_ms() -> u64 {
    if let Some(value) = crate::utils::process_env::var("BASH_MAX_TIMEOUT_MS").truthy() {
        let parsed = js_parse_int(&value, Some(10));
        if !parsed.is_nan() && parsed > 0.0 {
            // Ensure max is at least as large as default
            return (parsed as u64).max(get_default_bash_timeout_ms());
        }
    }
    // Always ensure max is at least as large as default
    MAX_TIMEOUT_MS.max(get_default_bash_timeout_ms())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    #[test]
    fn timeout_values_match_js_parse_int_and_max_floor() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let _default = EnvVarGuard::unset("BASH_DEFAULT_TIMEOUT_MS");
        let _max = EnvVarGuard::unset("BASH_MAX_TIMEOUT_MS");
        assert_eq!(get_default_bash_timeout_ms(), 120_000);
        assert_eq!(get_max_bash_timeout_ms(), 600_000);

        // parseInt skips JS whitespace: U+FEFF is skipped, U+0085 is not.
        for (value, expected) in [
            ("  +2500ms", 2_500),
            ("0", 120_000),
            ("-1", 120_000),
            ("\u{feff}5000", 5_000),
            ("\u{85}5000", 120_000),
            ("2147483647", 2_147_483_647),
            // Deviation: past setTimeout's 2^31-1 the value is not taken.
            ("2147483648", 120_000),
        ] {
            let _default = EnvVarGuard::set("BASH_DEFAULT_TIMEOUT_MS", value);
            assert_eq!(get_default_bash_timeout_ms(), expected, "{value:?}");
        }

        let _default = EnvVarGuard::set("BASH_DEFAULT_TIMEOUT_MS", "2500");
        let _max = EnvVarGuard::set("BASH_MAX_TIMEOUT_MS", "1000");
        assert_eq!(get_max_bash_timeout_ms(), 2_500);
        let _default = EnvVarGuard::set("BASH_DEFAULT_TIMEOUT_MS", "700000");
        let _max = EnvVarGuard::unset("BASH_MAX_TIMEOUT_MS");
        assert_eq!(get_max_bash_timeout_ms(), 700_000);
        let _default = EnvVarGuard::unset("BASH_DEFAULT_TIMEOUT_MS");
        let _max = EnvVarGuard::set("BASH_MAX_TIMEOUT_MS", "2147483648");
        assert_eq!(get_max_bash_timeout_ms(), 2_147_483_648);
    }
}
