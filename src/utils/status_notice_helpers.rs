//! Maps to: CC `utils/statusNoticeHelpers.ts`.

use crate::tools::agent_tool::load_agents_dir::{AgentDefinitionSource, AgentDefinitionsResult};

pub const AGENT_DESCRIPTIONS_THRESHOLD: u64 = 15_000;

/// Maps to CC `getAgentDescriptionsTotalTokens(...)`.
pub fn get_agent_descriptions_total_tokens(
    agent_definitions: Option<&AgentDefinitionsResult>,
) -> u64 {
    let Some(agent_definitions) = agent_definitions else {
        return 0;
    };

    agent_definitions
        .active_agents
        .iter()
        .filter(|agent| agent.source != AgentDefinitionSource::BuiltIn)
        .map(|agent| {
            crate::services::token_estimation::rough_token_count_estimation(&format!(
                "{}: {}",
                agent.agent_type, agent.when_to_use
            )) as u64
        })
        .sum()
}
