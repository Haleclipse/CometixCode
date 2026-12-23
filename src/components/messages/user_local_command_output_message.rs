//! Maps to: CC `components/messages/UserLocalCommandOutputMessage.tsx`.

use crate::components::markdown::Markdown;
use crate::components::message_response::MessageResponse;
use crate::constants::figures::{DIAMOND_FILLED, DIAMOND_OPEN};
use crate::constants::xml::{LOCAL_COMMAND_STDERR_TAG, LOCAL_COMMAND_STDOUT_TAG};
use crate::utils::messages::{NO_CONTENT_MESSAGE, extract_tag};
use crate::utils::string_utils::JsTrim;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct UserLocalCommandOutputMessageProps {
    /// The whole block, tags and all.
    pub content: String,
}

#[component]
pub fn UserLocalCommandOutputMessage(
    props: &UserLocalCommandOutputMessageProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    // `extractTag` never answers with an empty string.
    let stdout = extract_tag(&props.content, LOCAL_COMMAND_STDOUT_TAG);
    let stderr = extract_tag(&props.content, LOCAL_COMMAND_STDERR_TAG);
    if stdout.is_none() && stderr.is_none() {
        return element! {
            MessageResponse {
                Text(content: NO_CONTENT_MESSAGE, color: theme.inactive)
            }
        }
        .into_any();
    }

    // Output of white space alone draws nothing.
    let lines = [stdout, stderr]
        .into_iter()
        .flatten()
        .map(|text| text.js_trim().to_string())
        .filter(|text| !text.is_empty())
        .map(|text| indented_content(&theme, text));
    element! {
        View(flex_direction: FlexDirection::Column) {
            #(lines)
        }
    }
    .into_any()
}

/// CC `IndentedContent` (`:36-51`).
fn indented_content(theme: &Theme, children: String) -> AnyElement<'static> {
    for diamond in [DIAMOND_OPEN, DIAMOND_FILLED] {
        if let Some(rest) = children
            .strip_prefix(diamond)
            .and_then(|rest| rest.strip_prefix(' '))
        {
            return cloud_launch_content(theme, diamond, rest);
        }
    }
    element! {
        View(flex_direction: FlexDirection::Row) {
            Text(content: "  ⎿  ", color: theme.inactive, wrap: TextWrap::NoWrap)
            View(flex_direction: FlexDirection::Column, flex_grow: 1.0f32) {
                Markdown(content: children)
            }
        }
    }
    .into_any()
}

/// CC `CloudLaunchContent` (`:53-84`), handed what follows the diamond.
fn cloud_launch_content(theme: &Theme, diamond: &str, children: &str) -> AnyElement<'static> {
    let (header, rest) = children.split_once('\n').unwrap_or((children, ""));
    let rest = rest.js_trim().to_string();
    let (label, suffix) = header.split_at(header.find(" · ").unwrap_or(header.len()));
    let mut contents = vec![
        MixedTextContent::new(format!("{diamond} ")).color(theme.background),
        MixedTextContent::new(label).weight(Weight::Bold),
    ];
    if !suffix.is_empty() {
        contents.push(MixedTextContent::new(suffix).color(theme.inactive));
    }
    element! {
        View(flex_direction: FlexDirection::Column) {
            MixedText(contents: contents)
            #((!rest.is_empty()).then(|| element! {
                View(flex_direction: FlexDirection::Row) {
                    Text(content: "  ⎿  ", color: theme.inactive, wrap: TextWrap::NoWrap)
                    Text(content: rest, color: theme.inactive)
                }
            }))
        }
    }
    .into_any()
}
