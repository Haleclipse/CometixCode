//! Teammate model fallback.
//! Maps to: CC `utils/swarm/teammateModel.ts`.
//!
//! CC's file declares EXACTLY ONE symbol. `getDefaultTeammateModel` and
//! `resolveTeammateModel` are declared in `tools/shared/spawnMultiAgent.ts`
//! (`:72` / `:93`) and live in `tools/shared/spawn_multi_agent.rs` here — a
//! symbol belongs to the Rust file named after the CC file that DECLARES it,
//! regardless of which file references it.

/// Maps to: CC `utils/swarm/teammateModel.ts#getHardcodedTeammateModelFallback`.
///
/// `CLAUDE_OPUS_4_6_CONFIG[getAPIProvider()]`: a fixed model per provider,
/// which `ANTHROPIC_DEFAULT_OPUS_MODEL` (read by `getDefaultOpusModel`) does
/// not move.
pub fn get_hardcoded_teammate_model_fallback() -> String {
    crate::utils::model::configs::CLAUDE_OPUS_4_6_CONFIG
        .for_provider(crate::utils::model::providers::get_api_provider())
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    #[test]
    fn hardcoded_teammate_model_fallback_is_opus_like_official() {
        assert!(get_hardcoded_teammate_model_fallback().contains("opus"));
    }

    #[test]
    fn hardcoded_teammate_model_fallback_follows_the_provider_not_the_opus_override() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _opus = EnvVarGuard::set("ANTHROPIC_DEFAULT_OPUS_MODEL", "custom-opus");
        let _vertex = EnvVarGuard::unset("CLAUDE_CODE_USE_VERTEX");
        let _foundry = EnvVarGuard::unset("CLAUDE_CODE_USE_FOUNDRY");
        {
            let _bedrock = EnvVarGuard::unset("CLAUDE_CODE_USE_BEDROCK");
            assert_eq!(get_hardcoded_teammate_model_fallback(), "claude-opus-4-6");
        }
        let _bedrock = EnvVarGuard::set("CLAUDE_CODE_USE_BEDROCK", "1");
        assert_eq!(
            get_hardcoded_teammate_model_fallback(),
            "us.anthropic.claude-opus-4-6-v1"
        );
    }
}
