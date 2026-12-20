//! Maps to: CC `components/PromptInput/PromptInputModeIndicator.tsx:1-105`.

use super::input_modes::PromptInputMode;
use crate::tools::agent_tool::agent_color_manager::AgentColorName;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct PromptInputModeIndicatorProps {
    pub mode: PromptInputMode,
    pub is_loading: bool,
    pub viewing_agent_name: Option<String>,
    pub viewing_agent_color: Option<AgentColorName>,
    /// Resolved process teammate color from the swarm context.
    pub teammate_color: Option<AgentColorName>,
}

/// Renders the prompt character only; mode ownership stays in PromptInput.
#[component]
pub fn PromptInputModeIndicator(
    props: &PromptInputModeIndicatorProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let viewed_color = props.viewing_agent_color.map(|color| {
        crate::utils::iocraft_color::to_iocraft_color(Some(color.official_name()), *theme)
    });
    let teammate_color = props.teammate_color.map(|color| {
        crate::utils::iocraft_color::to_iocraft_color(Some(color.official_name()), *theme)
    });
    let color = if props.viewing_agent_name.is_some() {
        viewed_color
    } else {
        teammate_color
    };
    // CC `:59`, `:93` `dimColor={isLoading}`: while loading the character is
    // ThemedText's inactive foreground, which wins over its `color`.
    let loading_or = |color: Option<Color>| {
        if props.is_loading {
            Some(theme.inactive)
        } else {
            color
        }
    };

    element! {
        View(
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::FLEX_START,
            align_self: AlignSelf::FLEX_START,
            flex_wrap: FlexWrap::NoWrap,
            justify_content: JustifyContent::FLEX_START,
        ) {
            #(if props.viewing_agent_name.is_none() && props.mode == PromptInputMode::Bash {
                Some(element! {
                    // CC `:94` `!&nbsp;`.
                    Text(content: "!\u{a0}".to_string(), color: loading_or(Some(theme.bash_border)), wrap: TextWrap::NoWrap)
                })
            } else {
                Some(element! {
                    // CC `PromptInputModeIndicator.tsx:60` `{figures.pointer}&nbsp;`:
                    // the `&nbsp;` is there because JSX drops a plain space
                    // before the line break, so CC writes U+00A0 — the cell
                    // a plain space would fill, but a different character
                    // when copied out of the terminal (UI-084).
                    Text(content: format!("{}\u{a0}", crate::constants::figures::get().pointer), color: loading_or(color), wrap: TextWrap::NoWrap)
                })
            })
        }
    }
}
