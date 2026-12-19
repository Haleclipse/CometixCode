//! Maps to: CC `components/messages/HighlightedThinkingText.tsx:1-91`.

use crate::components::message_actions::MessageActionsSelectedContext;
use crate::utils::format_brief_timestamp::format_brief_timestamp;
use crate::utils::theme::Theme;
use crate::utils::thinking::{
    find_thinking_trigger_positions, get_rainbow_color, is_ultrathink_enabled,
};
use chrono::Local;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct HighlightedThinkingTextProps {
    pub text: String,
    pub use_brief_layout: bool,
    pub timestamp: Option<String>,
}

fn highlighted_contents(
    text: &str,
    theme: &Theme,
    enabled: bool,
    pointer: Color,
) -> Vec<MixedTextContent> {
    // CC `HighlightedThinkingText.tsx:51`, `:87`: `{figures.pointer} `.
    let mut contents = vec![
        MixedTextContent::new(format!("{} ", crate::constants::figures::get().pointer))
            .color(pointer),
    ];
    let triggers = if enabled {
        find_thinking_trigger_positions(text)
    } else {
        Vec::new()
    };
    if triggers.is_empty() {
        contents.push(MixedTextContent::new(text).color(theme.text));
        return contents;
    }

    let mut cursor = 0usize;
    for trigger in triggers {
        if trigger.start > cursor {
            contents.push(MixedTextContent::new(&text[cursor..trigger.start]).color(theme.text));
        }
        for (index, character) in text[trigger.start..trigger.end].chars().enumerate() {
            contents.push(
                MixedTextContent::new(character).color(get_rainbow_color(theme, index, false)),
            );
        }
        cursor = trigger.end;
    }
    if cursor < text.len() {
        contents.push(MixedTextContent::new(&text[cursor..]).color(theme.text));
    }
    contents
}

/// Brief-layout label or normal pointer/rainbow prompt text.
#[component]
pub fn HighlightedThinkingText(
    props: &HighlightedThinkingTextProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // CC `:28` `useQueuedMessage()?.isQueued ?? false`.
    let is_queued = crate::context::queued_message_context::use_queued_message(&hooks)
        .is_some_and(|context| context.is_queued);
    let is_selected = hooks
        .try_use_context::<MessageActionsSelectedContext>()
        .is_some_and(|context| context.0);

    if props.use_brief_layout {
        let timestamp = props
            .timestamp
            .as_deref()
            .map(|value| format_brief_timestamp(value, Local::now()))
            .unwrap_or_default();
        let label_color = if is_queued {
            theme.subtle
        } else {
            theme.brief_label_you
        };
        let text_color = if is_queued { theme.subtle } else { theme.text };
        let mut label = vec![MixedTextContent::new("You").color(label_color)];
        if !timestamp.is_empty() {
            label.push(
                MixedTextContent::new(format!(" {timestamp}"))
                    .color(theme.text)
                    .weight(Weight::Light),
            );
        }
        return element! {
            View(flex_direction: FlexDirection::Column, padding_left: 2u32) {
                MixedText(contents: label, wrap: TextWrap::NoWrap)
                Text(content: props.text.clone(), color: text_color)
            }
        }
        .into_any();
    }

    // CC `:44-46`.
    let highlight_enabled = is_ultrathink_enabled();
    let pointer = if is_selected {
        theme.suggestion
    } else {
        theme.subtle
    };
    let contents = highlighted_contents(&props.text, &theme, highlight_enabled, pointer);
    element! { MixedText(contents: contents, wrap: TextWrap::Wrap) }.into_any()
}
