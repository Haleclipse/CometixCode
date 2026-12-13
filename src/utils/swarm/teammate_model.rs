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
