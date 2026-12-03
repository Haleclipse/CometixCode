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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::agent_tool::built_in::general_purpose_agent::general_purpose_agent;
    use crate::tools::agent_tool::load_agents_dir::AgentDefinition;

    #[test]
    fn agent_description_tokens_skip_built_in_agents() {
        let definitions = AgentDefinitionsResult {
            active_agents: vec![
                AgentDefinition {
                    agent_type: "general-purpose".to_string(),
                    when_to_use: "Built in".to_string(),
                    ..general_purpose_agent()
                },
                AgentDefinition {
                    agent_type: "reviewer".to_string(),
                    when_to_use: "Review code changes".to_string(),
                    source: AgentDefinitionSource::ProjectSettings,
                    ..general_purpose_agent()
                },
            ],
            ..AgentDefinitionsResult::default()
        };

        // CC `statusNoticeHelpers.ts` sums `roughTokenCountEstimation` over
        // non-built-in agents, and that is `Math.round(content.length / 4)`
        // (`tokenEstimation.ts:203-208`). Only "reviewer" counts here, and
        // `"reviewer: Review code changes"` is 29 UTF-16 units, so the source
        // yields `Math.round(7.25) = 7`. The Rust `(len + 2) / 4` integer form
        // is the same function; the old expectation of 8 was simply wrong.
        assert_eq!(get_agent_descriptions_total_tokens(Some(&definitions)), 7);
        assert_eq!(get_agent_descriptions_total_tokens(None), 0);
    }
}
