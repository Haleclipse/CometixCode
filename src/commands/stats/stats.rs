//! Maps to: CC `commands/stats/stats.tsx`.

use crate::commands::Command;
use crate::constants::query_source::QuerySource;
use crate::utils::process_user_input::ProcessUserInputBaseResult;
use crate::utils::process_user_input::process_slash_command::{
    LocalCommandUi, SlashCommandAction, SlashCommandInvocation,
};

/// Maps to: CC `commands/stats/stats.tsx#call`.
pub fn call(
    command: &Command,
    args: &str,
    _uuid: Option<String>,
    _context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[crate::types::message::UserContent],
) -> ProcessUserInputBaseResult {
    ProcessUserInputBaseResult {
        messages: Vec::new(),
        should_query: false,
        allowed_tools: None,
        local_action: Some(SlashCommandAction::OpenLocalCommandUi {
            command: LocalCommandUi::Stats,
            invocation: SlashCommandInvocation::new(command.name.as_ref(), args),
        }),
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}
