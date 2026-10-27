//! Maps to: CC `utils/envValidation.ts`.
//!
//! Environment variable validation helpers shared by Doctor, shell output
//! limits, and task output formatting. Invalid and capped values are logged
//! as `${name} ${message}` to the debug log, as CC does.

use crate::utils::process_env::JsTruthy;
use crate::utils::string_utils::js_parse_int;
use crate::utils::zod::javascript_number_to_string;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnvVarValidationStatus {
    Valid,
    Capped,
    Invalid,
}

impl EnvVarValidationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Valid => "valid",
            Self::Capped => "capped",
            Self::Invalid => "invalid",
        }
    }
}

/// Maps to CC `utils/envValidation.ts#EnvVarValidationResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvVarValidationResult {
    pub effective: usize,
    pub status: EnvVarValidationStatus,
    pub message: Option<String>,
}

/// Maps to CC `utils/envValidation.ts#validateBoundedIntEnvVar`.
pub fn validate_bounded_int_env_var(
    name: &str,
    value: Option<&str>,
    default_value: usize,
    upper_limit: usize,
) -> EnvVarValidationResult {
    let Some(value) = value.truthy() else {
        return EnvVarValidationResult {
            effective: default_value,
            status: EnvVarValidationStatus::Valid,
            message: None,
        };
    };
    let parsed = js_parse_int(value, Some(10));
    if parsed.is_nan() || parsed <= 0.0 {
        let message = format!("Invalid value \"{value}\" (using default: {default_value})");
        crate::utils::debug::log_for_debugging(&format!("{name} {message}"));
        return EnvVarValidationResult {
            effective: default_value,
            status: EnvVarValidationStatus::Invalid,
            message: Some(message),
        };
    }
    if parsed > upper_limit as f64 {
        let message = format!(
            "Capped from {} to {upper_limit}",
            javascript_number_to_string(parsed)
        );
        crate::utils::debug::log_for_debugging(&format!("{name} {message}"));
        return EnvVarValidationResult {
            effective: upper_limit,
            status: EnvVarValidationStatus::Capped,
            message: Some(message),
        };
    }
    // An integer in `1..=upper_limit`.
    EnvVarValidationResult {
        effective: parsed as usize,
        status: EnvVarValidationStatus::Valid,
        message: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_bounded_int_env_var_matches_official_absent_and_empty_behavior() {
        assert_eq!(
            validate_bounded_int_env_var("X", None, 30_000, 150_000),
            EnvVarValidationResult {
                effective: 30_000,
                status: EnvVarValidationStatus::Valid,
                message: None,
            }
        );
        assert_eq!(
            validate_bounded_int_env_var("X", Some(""), 30_000, 150_000).status,
            EnvVarValidationStatus::Valid
        );
    }

    #[test]
    fn validate_bounded_int_env_var_matches_official_invalid_and_cap_messages() {
        assert_eq!(
            validate_bounded_int_env_var("X", Some("abc"), 30_000, 150_000),
            EnvVarValidationResult {
                effective: 30_000,
                status: EnvVarValidationStatus::Invalid,
                message: Some("Invalid value \"abc\" (using default: 30000)".to_string()),
            }
        );
        assert_eq!(
            validate_bounded_int_env_var("X", Some("0"), 30_000, 150_000).message,
            Some("Invalid value \"0\" (using default: 30000)".to_string())
        );
        assert_eq!(
            validate_bounded_int_env_var("X", Some("200000"), 30_000, 150_000),
            EnvVarValidationResult {
                effective: 150_000,
                status: EnvVarValidationStatus::Capped,
                message: Some("Capped from 200000 to 150000".to_string()),
            }
        );
    }

    #[test]
    fn validate_bounded_int_env_var_uses_js_parse_int_prefix() {
        assert_eq!(
            validate_bounded_int_env_var("X", Some("42abc"), 30_000, 150_000).effective,
            42
        );
        assert_eq!(
            validate_bounded_int_env_var("X", Some("  +7"), 30_000, 150_000).effective,
            7
        );
        assert_eq!(
            validate_bounded_int_env_var("X", Some("  -7"), 30_000, 150_000).status,
            EnvVarValidationStatus::Invalid
        );
        assert_eq!(
            validate_bounded_int_env_var("X", Some("   "), 30_000, 150_000).status,
            EnvVarValidationStatus::Invalid
        );
        // JS whitespace: U+FEFF and VT are skipped, U+0085 is not.
        assert_eq!(
            validate_bounded_int_env_var("X", Some("\u{feff}\u{b}9"), 30_000, 150_000).effective,
            9
        );
        assert_eq!(
            validate_bounded_int_env_var("X", Some("\u{85}9"), 30_000, 150_000).status,
            EnvVarValidationStatus::Invalid
        );
        // Past i64 the Number still caps, printed as JS prints it.
        assert_eq!(
            validate_bounded_int_env_var("X", Some("100000000000000000000000"), 30_000, 150_000),
            EnvVarValidationResult {
                effective: 150_000,
                status: EnvVarValidationStatus::Capped,
                message: Some("Capped from 1e+23 to 150000".to_string()),
            }
        );
    }
}
