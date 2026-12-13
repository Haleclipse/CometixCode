//! Maps to: CC `commands/color/index.ts`.

pub mod color;

use crate::commands::Command;
use crate::constants::query_source::QuerySource;
use crate::tool::ToolUseContext;
use crate::utils::process_user_input::ProcessUserInputBaseResult;
use crate::utils::process_user_input::process_slash_command::{
    SlashCommandAction, SlashCommandInvocation,
};
use std::sync::Arc;

/// Maps to: CC `commands/color/index.ts:7-15` default descriptor.
pub fn command() -> Command {
    Command::local_ui("color", "Set the prompt bar color for this session")
        .immediate()
        .argument_hint("<color|default>")
        .executable(dispatch)
}

/// Policy-free synchronous descriptor transport for CC's lazy async `call`.
/// The established local-JSX `SlashCommandAction` carrier in PORTING.md keeps
/// validation, persistence and AppState mutation in `color::call` off-frame.
pub fn dispatch(
    command: &Command,
    args: &str,
    _uuid: Option<String>,
    context: &ToolUseContext,
    _preceding_input_blocks: &[crate::types::message::UserContent],
) -> ProcessUserInputBaseResult {
    ProcessUserInputBaseResult {
        messages: Vec::new(),
        should_query: false,
        allowed_tools: None,
        local_action: Some(SlashCommandAction::SetSessionColor {
            args: args.to_string(),
            context: Arc::new(context.clone()),
            invocation: SlashCommandInvocation::new(command.name.as_ref(), args),
        }),
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}
