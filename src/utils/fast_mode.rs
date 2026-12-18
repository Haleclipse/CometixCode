//! Fast-mode gates.
//! Maps to CC `utils/fastMode.ts`.
//!
//! Cometix-specific deviation: fast mode follows its switch alone — the
//! session's `fastMode` (`/fast`, `meta+o`, `settings.fastMode`) — under
//! `CLAUDE_CODE_DISABLE_FAST_MODE`, which turns it off as in CC. CC gates it
//! further on the org's status from
//! `/api/claude_code_penguin_mode` (`:362-532`) cached as
//! `penguinModeOrgEnabled`, GrowthBook's `tengu_penguins_off`, the Agent SDK
//! (`:99-110`), the provider (`:113-117`), the model (`:167-176`), and a
//! cooldown after a rate limit (`:183-237`); an API rejection of fast mode
//! clears the user's setting for good (`:244-313`). None of that gates the
//! switch: the gates below let it through, and a request the API refuses at
//! fast speed or rate-limits is retried at standard speed that once
//! (`services/api/with_retry.rs`), with the switch left as it is. The model
//! check alone stays on the wire ([`model_takes_fast_mode`]): only Opus 4.6
//! is sent at fast speed. The gate functions keep CC's names and call sites,
//! so the deviation stays here.

pub const FAST_MODE_MODEL_DISPLAY: &str = "Opus 4.6";

/// Maps to CC `isFastModeEnabled()` (`:38-40`).
pub fn is_fast_mode_enabled() -> bool {
    !crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_DISABLE_FAST_MODE").as_deref(),
    )
}

/// Maps to CC `getFastModeUnavailableReason()` (`:72-140`): only its first
/// branch (`:73-75`) is kept; see the module note.
pub fn get_fast_mode_unavailable_reason() -> Option<String> {
    (!is_fast_mode_enabled()).then(|| "Fast mode is not available".to_string())
}

/// Maps to CC `isFastModeAvailable()` (`:42-47`).
pub fn is_fast_mode_available() -> bool {
    is_fast_mode_enabled() && get_fast_mode_unavailable_reason().is_none()
}

/// Maps to CC `isFastModeSupportedByModel(model)` (`:167-176`) at the entry
/// points (`/fast`, `/model`, the model picker, the initial setting): its
/// `isFastModeEnabled()` check (`:170-172`) is kept, the model's is not, so
/// the switch goes on and stays on whatever the model; see the module note.
pub fn is_fast_mode_supported_by_model(_model: Option<&str>) -> bool {
    is_fast_mode_enabled()
}

/// Maps to CC `isFastModeSupportedByModel(model)` (`:167-176`) as written,
/// for the request (`claude.ts:1402`, `:1650`) and the SDK's
/// `supportsFastMode`: only Opus 4.6 takes `speed` and the fast-mode header,
/// so another model under the switch goes at standard speed rather than be
/// refused.
pub fn model_takes_fast_mode(model: Option<&str>) -> bool {
    if !is_fast_mode_enabled() {
        return false;
    }
    let resolved = model
        .map(crate::utils::model::model::parse_user_specified_model)
        .unwrap_or_else(crate::utils::model::model::get_default_main_loop_model);
    resolved.to_ascii_lowercase().contains("opus-4-6")
}

/// Maps to: CC `utils/fastMode.ts:145-147` `getFastModeModel()` —
/// `'opus' + (isOpus1mMergeEnabled() ? '[1m]' : '')`. The gate reads process
/// state itself, exactly as at the source.
pub fn get_fast_mode_model() -> String {
    if crate::utils::model::model::is_opus_1m_merge_enabled() {
        "opus[1m]".to_string()
    } else {
        "opus".to_string()
    }
}

/// Maps to CC `getInitialFastModeSetting(model)` (`:149-165`); settings
/// values are supplied by the startup/main owner so this utility stays
/// independent of the TUI.
pub fn get_initial_fast_mode_setting(
    model: Option<&str>,
    persisted_fast_mode: Option<bool>,
    per_session_opt_in: Option<bool>,
) -> bool {
    is_fast_mode_enabled()
        && is_fast_mode_available()
        && is_fast_mode_supported_by_model(model)
        && per_session_opt_in != Some(true)
        && persisted_fast_mode == Some(true)
}

/// Maps to CC `isFastModeCooldown()` (`:315-317`); the port has no
/// cooldown (see the module note).
pub fn is_fast_mode_cooldown() -> bool {
    false
}

/// Maps to: CC `getFastModeState(model, fastModeUserEnabled)`
/// (`utils/fastMode.ts:319-335`), the `fast_mode_state` an SDK result and
/// the init message carry.
pub fn get_fast_mode_state(model: Option<&str>, fast_mode_user_enabled: bool) -> &'static str {
    let enabled = is_fast_mode_enabled()
        && is_fast_mode_available()
        && fast_mode_user_enabled
        && is_fast_mode_supported_by_model(model);
    if enabled && is_fast_mode_cooldown() {
        return "cooldown";
    }
    if enabled {
        return "on";
    }
    "off"
}

/// Maps to CC `clearFastModeCooldown()` (`:235-237`); with no cooldown there
/// is nothing to clear.
pub fn clear_fast_mode_cooldown() {}

#[cfg(test)]
mod phase_tp_b_tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    /// FM-1. CC `fastMode.ts:38-40`, `:72-75`, `:167-176`, `:319-335`:
    /// `CLAUDE_CODE_DISABLE_FAST_MODE` turns every gate off — no model takes
    /// fast mode (so the SDK's `supportsFastMode`, read from
    /// [`model_takes_fast_mode`] in `cli/print.rs`, is set for none), the
    /// switch is unsupported and unavailable, and the state is `off`.
    #[test]
    fn disabling_fast_mode_turns_every_gate_off_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let models = [
            Some("opus"),
            Some("opus[1m]"),
            Some("claude-opus-4-6"),
            Some("sonnet"),
            None,
        ];

        let enabled = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_FAST_MODE");
        assert!(is_fast_mode_available());
        assert!(model_takes_fast_mode(Some("claude-opus-4-6")));
        assert_eq!(get_fast_mode_state(Some("claude-opus-4-6"), true), "on");
        drop(enabled);

        let _disabled = EnvVarGuard::set("CLAUDE_CODE_DISABLE_FAST_MODE", "1");
        assert!(!is_fast_mode_enabled());
        assert!(!is_fast_mode_available());
        assert_eq!(
            get_fast_mode_unavailable_reason().as_deref(),
            Some("Fast mode is not available")
        );
        for model in models {
            assert!(!model_takes_fast_mode(model), "{model:?}");
            assert!(!is_fast_mode_supported_by_model(model), "{model:?}");
            assert_eq!(get_fast_mode_state(model, true), "off", "{model:?}");
        }
        assert!(!get_initial_fast_mode_setting(
            Some("claude-opus-4-6"),
            Some(true),
            None
        ));
    }
}
