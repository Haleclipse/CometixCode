//! Maps to: CC `commands/install-slack-app/index.ts`.

pub mod install_slack_app;

/// Maps to: CC `commands/install-slack-app/index.ts:3-10` default descriptor.
pub fn command() -> crate::commands::Command {
    crate::commands::Command::local("install-slack-app", "Install the Claude Slack app")
        .availability(&[crate::commands::CommandAvailability::ClaudeAi])
        .executable(dispatch)
}

fn dispatch(
    command: &crate::commands::Command,
    args: &str,
    _uuid: Option<String>,
    _context: &crate::tool::ToolUseContext,
    preceding_input_blocks: &[crate::types::message::UserContent],
) -> crate::utils::process_user_input::ProcessUserInputBaseResult {
    use crate::utils::process_user_input::process_slash_command::{
        LocalTextCall, defer_local_text_call,
    };
    defer_local_text_call(
        command,
        args,
        preceding_input_blocks,
        LocalTextCall(|| Box::pin(install_slack_app::call())),
    )
}
