//! Maps to: CC `skills/bundled/claudeInChrome.ts`: `claude-in-chrome`, the
//! skill that hands the model the Chrome browser tools' guidelines, for a
//! session where Claude in Chrome turned itself on
//! (`shouldAutoEnableClaudeInChrome`).

use std::sync::LazyLock;

use crate::skills::bundled_skills::{BundledSkillDefinition, register_bundled_skill};
use crate::types::message::UserContent;
use crate::utils::claude_in_chrome::prompt::BASE_CHROME_PROMPT;
use crate::utils::claude_in_chrome::setup::should_auto_enable_claude_in_chrome;

/// Maps to: CC `claudeInChrome.ts:6-8` `CLAUDE_IN_CHROME_MCP_TOOLS`: every
/// browser tool as its MCP tool name, made once for the process. The names
/// are leaked because a skill's `allowed_tools` is `&'static [&'static str]`;
/// this runs once.
static CLAUDE_IN_CHROME_MCP_TOOLS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    crate::utils::claude_for_chrome_mcp::BROWSER_TOOLS
        .iter()
        .map(|tool| {
            &*Box::leak(
                format!(
                    "mcp__claude-in-chrome__{}",
                    tool["name"].as_str().unwrap_or_default()
                )
                .into_boxed_str(),
            )
        })
        .collect()
});

/// Maps to: CC `claudeInChrome.ts:10-14` `SKILL_ACTIVATION_MESSAGE`.
const SKILL_ACTIVATION_MESSAGE: &str = "
Now that this skill is invoked, you have access to Chrome browser automation tools. You can now use the mcp__claude-in-chrome__* tools to interact with web pages.

IMPORTANT: Start by calling mcp__claude-in-chrome__tabs_context_mcp to get information about the user's current browser tabs.
";

/// Maps to: CC `claudeInChrome.ts:16-34` `registerClaudeInChromeSkill`.
pub fn register_claude_in_chrome_skill() {
    register_bundled_skill(BundledSkillDefinition {
        when_to_use: Some(
            "When the user wants to interact with web pages, automate browser tasks, capture screenshots, read console logs, or perform any browser-based actions. Always invoke BEFORE attempting to use any mcp__claude-in-chrome__* tools."
                .into(),
        ),
        allowed_tools: CLAUDE_IN_CHROME_MCP_TOOLS.as_slice(),
        user_invocable: true,
        is_enabled: Some(should_auto_enable_claude_in_chrome),
        ..BundledSkillDefinition::new(
            "claude-in-chrome",
            "Automates your Chrome browser to interact with web pages - clicking elements, filling forms, capturing screenshots, reading console logs, and navigating sites. Opens pages in new tabs within your existing Chrome session. Requires site-level permissions before executing (configured in the extension).",
            get_prompt_for_command,
        )
    });
}

/// CC `claudeInChrome.ts:26-32`: the base prompt and the activation message,
/// then the arguments as the task.
fn get_prompt_for_command(
    args: &str,
    _context: &crate::tool::ToolUseContext,
) -> anyhow::Result<Vec<UserContent>> {
    let mut prompt = format!("{BASE_CHROME_PROMPT}\n{SKILL_ACTIVATION_MESSAGE}");
    if !args.is_empty() {
        prompt.push_str(&format!("\n## Task\n\n{args}"));
    }
    Ok(vec![UserContent::Text(prompt.into())])
}
