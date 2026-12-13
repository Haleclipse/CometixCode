//! Maps to: CC `components/MessageTimestamp.tsx`.

use crate::types::message::{AssistantContent, Message};
use chrono::{DateTime, Local, Utc};
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct MessageTimestampProps {
    pub message: Option<Message>,
    pub is_transcript_mode: bool,
}

/// Maps to: CC `MessageTimestamp` `shouldShowTimestamp` predicate.
pub fn message_timestamp_text(
    message: Option<&Message>,
    is_transcript_mode: bool,
) -> Option<String> {
    if !is_transcript_mode {
        return None;
    }
    let Message::Assistant(message) = message? else {
        return None;
    };
    if !message
        .content
        .iter()
        .any(|content| matches!(content, AssistantContent::Text(_)))
    {
        return None;
    }
    Some(format_timestamp_for_message(message.timestamp))
}

/// Maps to: CC `new Date(timestamp).toLocaleTimeString('en-US', ...)`.
pub fn format_timestamp_for_message(timestamp: DateTime<Utc>) -> String {
    timestamp
        .with_timezone(&Local)
        .format("%I:%M %p")
        .to_string()
}

/// Maps to: CC `components/MessageTimestamp.tsx#MessageTimestamp`.
#[component]
pub fn MessageTimestamp(
    props: &MessageTimestampProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let Some(text) = message_timestamp_text(props.message.as_ref(), props.is_transcript_mode)
    else {
        return element! { View(width: 0u32, height: 0u32) };
    };
    let min_width = unicode_width::UnicodeWidthStr::width(text.as_str()) as u32;

    element! {
        View(min_width: min_width) {
            Text(content: text, color: theme.inactive, dim: true, wrap: TextWrap::NoWrap)
        }
    }
}
