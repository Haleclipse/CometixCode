//! Maps to: CC `components/VimTextInput.tsx`: what vim mode renders, over the
//! state of the `useVimInput` CC calls here. PromptInput, its one caller,
//! calls the hooks itself (`use_vim_input`, `use_text_input`) and hands the
//! state in. The effect on `initialMode` (`:53-57`) is `use_vim_input`'s, and
//! the clipboard-image hint (`:19`) is not ported.

use crate::components::base_text_input::{BaseInputState, BaseTextInput};
use crate::components::prompt_input::shimmered_input::TextHighlight;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct VimTextInputProps {
    pub input_state: BaseInputState,
    pub value: String,
    pub cursor_offset: usize,
    pub focus: bool,
    pub show_cursor: bool,
    pub placeholder: Option<String>,
    pub highlights: Vec<TextHighlight>,
    pub argument_hint: Option<String>,
}

/// Maps to: CC `components/VimTextInput.tsx#VimTextInput`.
#[component]
pub fn VimTextInput(props: &VimTextInputProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let terminal_focused = hooks.use_terminal_focus();
    element! {
        View(flex_direction: FlexDirection::Column) {
            BaseTextInput(
                // `:21-49` hands `useVimInput` no `inlineGhostText`, so vim
                // mode shows no ghost.
                input_state: BaseInputState {
                    inline_ghost_text: None,
                    ..props.input_state.clone()
                },
                value: props.value.clone(),
                placeholder: props.placeholder.clone(),
                focus: props.focus,
                show_cursor: props.show_cursor,
                terminal_focus: terminal_focused,
                cursor_offset: props.cursor_offset,
                argument_hint: props.argument_hint.clone(),
                highlights: props.highlights.clone(),
            )
        }
    }
}
