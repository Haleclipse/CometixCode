//! Maps to: CC `skills/bundled/index.ts`: registers the skills that ship with
//! the CLI, in CC's order, which is the order `getBundledSkills()` returns and
//! the head of the command table. Each skill's registration takes its place
//! below as it is ported (`docs/research/bundled-skills-census-2026-12-08.md`
//! §6).

use crate::utils::feature_flags::{FeatureFlag, feature_enabled};

/// Maps to CC `initBundledSkills` (`index.ts:24-79`).
pub fn init_bundled_skills() {
    // `:25-34`: update-config, keybindings-help, verify (ant), debug,
    // lorem-ipsum (ant), skillify (ant), remember (ant), simplify, batch,
    // stuck (ant), unconditionally and in that order.
    if feature_enabled(FeatureFlag::Kairos) || feature_enabled(FeatureFlag::KairosDream) {
        // `:35-40`: dream, a generated stub in 2.1.88 (SrcRef `STUBS.md`).
    }
    if feature_enabled(FeatureFlag::ReviewArtifact) {
        // `:41-46`: hunter, a generated stub in 2.1.88.
    }
    // `:47-55` loop (AGENT_TRIGGERS), `:56-63` schedule
    // (AGENT_TRIGGERS_REMOTE), `:64-69` claude-api (BUILDING_CLAUDE_APPS),
    // `:70-72` claude-in-chrome (`shouldAutoEnableClaudeInChrome()`).
    if feature_enabled(FeatureFlag::RunSkillGenerator) {
        // `:73-78`: run-skill-generator, a generated stub in 2.1.88.
    }
}
