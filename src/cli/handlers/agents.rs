//! `claude agents` — prints the configured agents.
//! Maps to: CC `cli/handlers/agents.ts`.

use crate::tools::agent_tool::agent_display::{
    AGENT_SOURCE_GROUPS, ResolvedAgent, compare_agents_by_name, get_override_source_label,
    resolve_agent_model_display, resolve_agent_overrides,
};
use crate::tools::agent_tool::load_agents_dir::{
    AgentDefinition, get_active_agents_from_list, get_agent_definitions_with_overrides,
};
use crate::utils::string_utils::JsTrim;

/// Maps to: CC `formatAgent` (`agents.ts:20-30`).
fn format_agent(agent: &AgentDefinition) -> String {
    let mut parts = vec![agent.agent_type.clone()];
    if let Some(model) = resolve_agent_model_display(agent) {
        parts.push(model);
    }
    if let Some(memory) = agent.memory {
        parts.push(format!("{} memory", memory.official_name()));
    }
    parts.join(" · ")
}

/// Maps to: CC `agentsHandler` (`agents.ts:32-70`).
pub fn agents_handler() -> i32 {
    let cwd = crate::utils::cwd::get_cwd();
    let all_agents = get_agent_definitions_with_overrides(&cwd).all_agents;
    let active_agents = get_active_agents_from_list(&all_agents);
    let resolved_agents = resolve_agent_overrides(&all_agents, &active_agents);

    let mut lines = Vec::new();
    let mut total_active = 0;

    for group in AGENT_SOURCE_GROUPS {
        let mut group_agents: Vec<&ResolvedAgent> = resolved_agents
            .iter()
            .filter(|resolved| resolved.agent.source == group.source)
            .collect();
        group_agents.sort_by(|a, b| compare_agents_by_name(&a.agent, &b.agent));

        if group_agents.is_empty() {
            continue;
        }

        lines.push(format!("{}:", group.label));
        for resolved in group_agents {
            if let Some(winner) = resolved.overridden_by {
                lines.push(format!(
                    "  (shadowed by {}) {}",
                    get_override_source_label(winner),
                    format_agent(&resolved.agent)
                ));
            } else {
                lines.push(format!("  {}", format_agent(&resolved.agent)));
                total_active += 1;
            }
        }
        lines.push(String::new());
    }

    if lines.is_empty() {
        println!("No agents found.");
    } else {
        println!("{total_active} active agents\n");
        println!("{}", lines.join("\n").js_trim_end());
    }
    0
}
