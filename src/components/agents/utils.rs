//! Maps to: CC `components/agents/utils.ts:1-18`.

use crate::tools::agent_tool::load_agents_dir::AgentDefinitionSource;

pub fn get_agent_source_display_name(source: Option<AgentDefinitionSource>) -> &'static str {
    match source {
        None => "Agents",
        Some(AgentDefinitionSource::BuiltIn) => "Built-in agents",
        Some(AgentDefinitionSource::Plugin) => "Plugin agents",
        Some(AgentDefinitionSource::UserSettings) => "User",
        Some(AgentDefinitionSource::ProjectSettings) => "Project",
        Some(AgentDefinitionSource::FlagSettings) => "Cli flag",
        Some(AgentDefinitionSource::PolicySettings) => "Managed",
    }
}
