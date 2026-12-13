//! Maps to: CC `components/PromptInput/usePromptInputPlaceholder.ts:1-77`.

use crate::utils::message_queue_manager::{QueuedCommand, is_queued_command_editable};

pub const NUM_TIMES_QUEUE_HINT_SHOWN: u32 = 3;
pub const MAX_TEAMMATE_NAME_LENGTH: usize = 20;

#[derive(Clone, Debug)]
pub struct PromptPlaceholderInput<'a> {
    pub input: &'a str,
    pub submit_count: usize,
    pub viewing_agent_name: Option<&'a str>,
    pub queued_commands: &'a [QueuedCommand],
    pub queued_command_up_hint_count: u32,
    pub prompt_suggestion_enabled: bool,
    pub proactive_active: bool,
    pub example_command: Option<&'a str>,
}

pub fn prompt_input_placeholder(input: PromptPlaceholderInput<'_>) -> Option<String> {
    if !input.input.is_empty() {
        return None;
    }
    if let Some(name) = input.viewing_agent_name {
        let units = name.encode_utf16().collect::<Vec<_>>();
        let display = if units.len() > MAX_TEAMMATE_NAME_LENGTH {
            format!(
                "{}...",
                String::from_utf16_lossy(&units[..MAX_TEAMMATE_NAME_LENGTH - 3])
            )
        } else {
            name.to_string()
        };
        return Some(format!("Message @{display}…"));
    }
    if input.queued_commands.iter().any(is_queued_command_editable)
        && input.queued_command_up_hint_count < NUM_TIMES_QUEUE_HINT_SHOWN
    {
        return Some("Press up to edit queued messages".to_string());
    }
    if input.submit_count < 1 && input.prompt_suggestion_enabled && !input.proactive_active {
        return input.example_command.map(str::to_string);
    }
    None
}
