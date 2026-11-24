//! Maps to: CC `commands/cost/cost.ts`.

use crate::utils::process_user_input::ProcessUserInputBaseResult;
use crate::utils::process_user_input::process_slash_command::{
    local_command_input_row, local_text_command_messages,
};

/// Maps to: CC `commands/cost/cost.ts:6-24` `call`: a Claude.ai subscriber
/// is told what powers the session — the subscription or its overages — and
/// an ant also sees the cost; anyone else gets the session's cost summary.
pub fn call(
    command: &crate::commands::Command,
    args: &str,
    uuid: Option<String>,
    _context: &crate::tool::ToolUseContext,
    preceding_input_blocks: &[crate::types::message::UserContent],
) -> ProcessUserInputBaseResult {
    let value = if crate::utils::auth::is_claude_ai_subscriber() {
        let mut value = if crate::services::claude_ai_limits::current_limits().is_using_overage {
            "You are currently using your overages to power your Claude Code usage. We will automatically switch you back to your subscription rate limits when they reset".to_string()
        } else {
            "You are currently using your subscription to power your Claude Code usage".to_string()
        };
        if crate::commands::is_internal_build() {
            value.push_str(&format!(
                "\n\n[ANT-ONLY] Showing cost anyway:\n {}",
                crate::cost_tracker::format_total_cost()
            ));
        }
        value
    } else {
        crate::cost_tracker::format_total_cost()
    };
    local_text_command_messages(
        local_command_input_row(command, args, uuid, preceding_input_blocks),
        Ok(value),
    )
}
