//! Maps to: CC `components/messages/UserCommandMessage.tsx:13-58`.
//!
//! Its own column box on `userMessageBackground` (`paddingRight 1`), one text
//! flow `❯ ` (subtle) + the command (text); a skill invocation reads
//! `Skill(name)` (`:25-39`). It has no prompt truncation, no ultrathink
//! highlight and no message-actions background: it is not UserPromptMessage.

use crate::constants::xml::{COMMAND_ARGS_TAG, COMMAND_MESSAGE_TAG};
use crate::utils::messages::extract_tag;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct UserCommandMessageProps {
    pub add_margin: bool,
    /// CC `param: { text }`: the raw text block.
    pub text: String,
}

fn colored(text: impl Into<String>, color: Color) -> StyledSegment {
    let mut segment = StyledSegment::new(text.into());
    segment.styles.color = Some(color);
    segment
}

#[component]
pub fn UserCommandMessage(
    props: &UserCommandMessageProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // CC `:17-19`; `!commandMessage` and `filter(Boolean)` drop empty strings.
    let command_message = extract_tag(&props.text, COMMAND_MESSAGE_TAG).filter(|s| !s.is_empty());
    let args = extract_tag(&props.text, COMMAND_ARGS_TAG).filter(|s| !s.is_empty());
    let is_skill_format = extract_tag(&props.text, "skill-format").as_deref() == Some("true");

    // CC `:21-23`.
    let Some(command_message) = command_message else {
        return element! { Fragment }.into_any();
    };

    let content = if is_skill_format {
        // CC `:26-39`.
        format!("Skill({command_message})")
    } else {
        // CC `:42-43`: "❯ /command args".
        match args {
            Some(args) => format!("/{command_message} {args}"),
            None => format!("/{command_message}"),
        }
    };
    let pointer = crate::constants::figures::get().pointer;

    element! {
        View(
            flex_direction: FlexDirection::Column,
            margin_top: if props.add_margin { 1u32 } else { 0u32 },
            background_color: theme.user_message_bg,
            padding_right: 1u32,
        ) {
            Text(
                segments: Some(vec![
                    colored(format!("{pointer} "), theme.subtle),
                    colored(content, theme.text),
                ]),
            )
        }
    }
    .into_any()
}
