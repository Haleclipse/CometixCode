//! Maps to: CC `utils/messagePredicates.ts`.

use crate::types::message::{Message, UserContent};
use crate::utils::messages::UserMessageCarrier;

/// Maps to: CC `utils/messagePredicates.ts:6-8` `isHumanTurn` — a user
/// message that is neither meta nor a tool result. CC tells a tool result by
/// its `toolUseResult`; this port's user message carries one as a
/// `UserContent::ToolResult` block.
pub fn is_human_turn(message: &Message) -> bool {
    matches!(
        message,
        Message::User(user)
            if !user.is_meta()
                && !user
                    .content
                    .iter()
                    .any(|content| matches!(content, UserContent::ToolResult(_)))
    )
}
