//! Maps to: CC `commands/context/index.ts`.

pub mod context;
pub mod context_noninteractive;

use crate::tool::ToolUseContext;
use crate::tools::agent_tool::load_agents_dir::AgentDefinition;
use crate::utils::system_prompt::CliSystemPromptOverrides;

pub const NAME: &str = "context";
pub const INTERACTIVE_DESCRIPTION: &str = "Visualize current context usage as a colored grid";
pub const NON_INTERACTIVE_DESCRIPTION: &str = "Show current context usage";

/// Strongly typed payload handed from the synchronous descriptor boundary to
/// the REPL-owned worker. Maps to CC's `LocalJSXCommandContext` fields consumed
/// by `commands/context/context.tsx#call`.
#[derive(Clone, Debug, PartialEq)]
pub struct ContextCommandRequest {
    pub context: ToolUseContext,
    pub terminal_width: Option<u16>,
    pub system_prompt_overrides: CliSystemPromptOverrides,
    pub main_thread_agent_definition: Option<AgentDefinition>,
}

impl Eq for ContextCommandRequest {}

impl ContextCommandRequest {
    pub fn new(context: &ToolUseContext) -> Self {
        Self {
            context: context.clone(),
            terminal_width: None,
            system_prompt_overrides: CliSystemPromptOverrides::default(),
            main_thread_agent_definition: None,
        }
    }
}
