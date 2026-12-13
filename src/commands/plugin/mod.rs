//! Maps to: CC `commands/plugin/index.tsx`.
//! All local JSX routes delegate to the source-owned PluginSettings view state.
pub mod parse_args;
pub mod plugin;
pub mod plugin_settings;
pub mod use_pagination;
pub mod validate_plugin;

/// Maps to: CC `commands/plugin/index.tsx:3-10` default descriptor.
pub fn command() -> crate::commands::Command {
    crate::commands::Command::local_ui("plugin", "Manage Claude Code plugins")
        .aliases(&["plugins", "marketplace"])
        .immediate()
        .executable(dispatch)
}

/// Native executable transport for plugin.tsx#call.
/// Domain routing remains PluginSettings.getInitialViewState.
fn dispatch(
    command: &crate::commands::Command,
    args: &str,
    _uuid: Option<String>,
    _context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[crate::types::message::UserContent],
) -> crate::utils::process_user_input::ProcessUserInputBaseResult {
    use crate::utils::process_user_input::ProcessUserInputBaseResult;
    use crate::utils::process_user_input::process_slash_command::{
        LocalCommandUi, SlashCommandAction, SlashCommandInvocation,
    };
    ProcessUserInputBaseResult {
        messages: Vec::new(),
        should_query: false,
        allowed_tools: None,
        local_action: Some(SlashCommandAction::OpenLocalCommandUi {
            command: LocalCommandUi::PluginSettings {
                data: plugin::call(Some(args)),
            },
            invocation: SlashCommandInvocation::new(
                crate::commands::get_command_name(command),
                args,
            ),
        }),
        query_source: crate::constants::query_source::QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}

pub mod add_marketplace;
pub mod browse_marketplace;
pub mod discover_plugins;
pub mod manage_plugins;
pub mod plugin_details_helpers;
pub mod plugin_errors;
pub mod plugin_options_dialog;
pub mod plugin_options_flow;
pub mod plugin_trust_warning;
pub mod unified_installed_cell;
pub mod unified_types;

pub mod manage_marketplaces;
