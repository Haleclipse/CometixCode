//! Maps to: CC `commands/branch/index.ts`.

pub mod branch;

pub const NAME: &str = "branch";
pub const DESCRIPTION: &str = "Create a branch of the current conversation at this point";
pub const ARGUMENT_HINT: &str = "[name]";

/// Maps to: CC `commands/branch/index.ts:4-12` default descriptor.
pub fn command() -> crate::commands::Command {
    let command = crate::commands::Command::local_ui(NAME, DESCRIPTION)
        .argument_hint(ARGUMENT_HINT)
        .executable(dispatch);
    // The source reads the raw build flag, not the session-dependent
    // isForkSubagentEnabled predicate.
    if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::ForkSubagent,
    ) {
        command
    } else {
        command.aliases(&["fork"])
    }
}

/// Native transport for the source descriptor's lazy async `call`.
pub fn dispatch(
    command: &crate::commands::Command,
    args: &str,
    _uuid: Option<String>,
    _context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[crate::types::message::UserContent],
) -> crate::utils::process_user_input::ProcessUserInputBaseResult {
    use crate::utils::process_user_input::process_slash_command::{
        SlashCommandAction, SlashCommandInvocation,
    };
    crate::utils::process_user_input::ProcessUserInputBaseResult {
        messages: Vec::new(),
        should_query: false,
        allowed_tools: None,
        local_action: Some(SlashCommandAction::BranchConversation {
            args: args.to_string(),
            invocation: SlashCommandInvocation::new(command.name.as_ref(), args),
        }),
        query_source: crate::constants::query_source::QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}
