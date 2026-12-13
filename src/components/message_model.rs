//! Maps to: CC `components/MessageModel.tsx`.

use crate::types::message::{AssistantContent, Message};
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct MessageModelProps {
    pub message: Option<Message>,
    pub is_transcript_mode: bool,
}

/// Maps to: CC `MessageModel` `shouldShowModel` predicate.
pub fn message_model_text(message: Option<&Message>, is_transcript_mode: bool) -> Option<String> {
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
    message
        .model
        .as_deref()
        .filter(|model| !model.is_empty())
        .map(ToString::to_string)
}

/// Maps to: CC `components/MessageModel.tsx#MessageModel`.
#[component]
pub fn MessageModel(props: &MessageModelProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let Some(model) = message_model_text(props.message.as_ref(), props.is_transcript_mode) else {
        return element! { View(width: 0u32, height: 0u32) };
    };
    let min_width = unicode_width::UnicodeWidthStr::width(model.as_str()) as u32 + 8;

    element! {
        View(min_width: min_width) {
            Text(content: model, color: theme.inactive, dim: true, wrap: TextWrap::NoWrap)
        }
    }
}
