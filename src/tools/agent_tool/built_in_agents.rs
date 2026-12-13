//! Built-in agent registry.
//!
//! Maps to CC `tools/AgentTool/builtInAgents.ts`.
//!
//! Individual built-in agent definitions live under `built_in/*`, matching CC
//! `tools/AgentTool/built-in/*`. This module only performs the official
//! registry/gating assembly.

use super::built_in::{
    claude_code_guide_agent::claude_code_guide_agent, explore_agent::explore_agent,
    general_purpose_agent::general_purpose_agent, plan_agent::plan_agent,
    statusline_setup::statusline_setup_agent, verification_agent::verification_agent,
};
use super::load_agents_dir::AgentDefinition;

/// Maps to CC `areExplorePlanAgentsEnabled()`.
///
/// Maps to: CC `builtInAgents.ts:13-20` `areExplorePlanAgentsEnabled` —
/// `feature('BUILTIN_EXPLORE_PLAN_AGENTS')` is ON in production builds
/// (SrcRef `scripts/build.ts:45`), then the `tengu_amber_stoat` GrowthBook gate
/// (fallback true). GrowthBook delivery is out of scope for this port
/// (user ruling): the gate lives as a hardcoded switch-table entry.
pub fn are_explore_plan_agents_enabled() -> bool {
    crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::BuiltinExplorePlanAgents,
    )
}

/// Maps to CC `getBuiltInAgents()` (`builtInAgents.ts:22-72`).
pub fn get_built_in_agents() -> Vec<AgentDefinition> {
    // Maps to official SDK/non-interactive escape hatch.
    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_AGENT_SDK_DISABLE_BUILTIN_AGENTS").as_deref(),
    ) && crate::bootstrap::state::get_is_non_interactive_session()
    {
        return Vec::new();
    }

    let mut agents = vec![general_purpose_agent(), statusline_setup_agent()];

    if are_explore_plan_agents_enabled() {
        agents.extend([explore_agent(), plan_agent()]);
    }

    // Maps to official non-SDK entrypoint check.
    if !matches!(
        crate::utils::process_env::var("CLAUDE_CODE_ENTRYPOINT").as_deref(),
        Some("sdk-ts" | "sdk-py" | "sdk-cli")
    ) {
        agents.push(claude_code_guide_agent());
    }

    if is_verification_agent_enabled_readonly() {
        agents.push(verification_agent());
    }

    // The coordinator built-ins are feature/GrowthBook gated upstream and are
    // not materialized until those feature snapshots exist.
    agents
}

/// Maps to CC `builtInAgents.ts` verification feature/GrowthBook gate.
pub fn is_verification_agent_enabled_readonly() -> bool {
    false
}
