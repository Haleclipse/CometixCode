//! Maps to: CC `commands/output-style/output-style.tsx`.
/// Maps to CC `call`: synchronous carrier for immediately completed onDone.
pub fn call(
    command: &crate::commands::Command,
    args: &str,
    uuid: Option<String>,
    _context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[crate::types::message::UserContent],
) -> crate::utils::process_user_input::ProcessUserInputBaseResult {
    crate::utils::process_user_input::process_slash_command::system_display_local_command_result(
        uuid,
        command.name.as_ref(),
        args,
        "/output-style has been deprecated. Use /config to change your output style, or set it in your settings file. Changes take effect on the next session.",
    )
}
