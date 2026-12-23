//! Maps to: CC `commands/createMovedToPluginCommand.ts`.

use crate::types::message::UserContent;

/// Maps to: CC `getPromptForCommand` (`createMovedToPluginCommand.ts:40-63`):
/// internal users are sent to the plugin, everyone else gets the prompt the
/// command keeps while the marketplace is private.
pub fn get_prompt_for_command(
    plugin_name: &str,
    plugin_command: &str,
    prompt_while_marketplace_is_private: impl FnOnce() -> anyhow::Result<String>,
) -> anyhow::Result<Vec<UserContent>> {
    let text = if crate::utils::build_profile::build_audience().is_internal() {
        format!(
            r#"This command has been moved to a plugin. Tell the user:

1. To install the plugin, run:
   claude plugin install {plugin_name}@claude-code-marketplace

2. After installation, use /{plugin_name}:{plugin_command} to run this command

3. For more information, see: https://github.com/anthropics/claude-code-marketplace/blob/main/{plugin_name}/README.md

Do not attempt to run the command. Simply inform the user about the plugin installation."#
        )
    } else {
        prompt_while_marketplace_is_private()?
    };
    Ok(vec![UserContent::Text(text.into())])
}
