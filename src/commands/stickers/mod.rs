//! Maps to: CC `commands/stickers/index.ts`.

pub mod stickers;

/// Maps to: CC `commands/stickers/index.ts:3-9` default descriptor.
pub fn command() -> crate::commands::Command {
    crate::commands::Command::local("stickers", "Order Claude Code stickers").executable(dispatch)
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
        LocalTextCall(|| Box::pin(stickers::call())),
    )
}
