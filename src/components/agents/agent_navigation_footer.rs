//! Maps to: CC `components/agents/AgentNavigationFooter.tsx:1-23`.

use crate::hooks::use_exit_on_ctrl_cd_with_keybindings::use_exit_on_ctrl_cd_with_keybindings;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct AgentNavigationFooterProps {
    pub instructions: Option<String>,
}

#[component]
pub fn AgentNavigationFooter(
    props: &AgentNavigationFooterProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let exit_state = use_exit_on_ctrl_cd_with_keybindings(&mut hooks, None, true);
    let inactive = hooks.use_context::<Theme>().inactive;
    let text = exit_state.hint().map(str::to_string).unwrap_or_else(|| {
        props.instructions.clone().unwrap_or_else(|| {
            "Press ↑↓ to navigate · Enter to select · Esc to go back".to_string()
        })
    });
    element! {
        View(margin_left: 2u32) {
            Text(content: text, color: inactive, wrap: TextWrap::NoWrap)
        }
    }
}
