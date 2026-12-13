//! Maps to: CC `components/messages/UserMemoryInputMessage.tsx`.

use crate::components::message_response::MessageResponse;
use crate::utils::messages::extract_tag;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct UserMemoryInputMessageProps {
    pub text: String,
    pub add_margin: bool,
}

#[component]
pub fn UserMemoryInputMessage(
    props: &UserMemoryInputMessageProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let Some(input) = extract_tag(&props.text, "user-memory-input") else {
        return element! { View }.into_any();
    };

    element! {
        View(
            flex_direction: FlexDirection::Column,
            margin_top: if props.add_margin { 1u32 } else { 0u32 },
            width: 100pct,
        ) {
            View(flex_direction: FlexDirection::Row) {
                Text(
                    content: "#".to_string(),
                    color: theme.remember,
                    background_color: theme.memory_bg,
                    wrap: TextWrap::NoWrap,
                )
                Text(
                    content: format!(" {input} "),
                    color: theme.text,
                    background_color: theme.memory_bg,
                )
            }
            MessageResponse(content: "Got it.".to_string(), color: Some(theme.inactive))
        }
    }
    .into_any()
}
