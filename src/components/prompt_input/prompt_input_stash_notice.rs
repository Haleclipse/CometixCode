//! Maps to: CC `components/PromptInput/PromptInputStashNotice.tsx:1-19`.

use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct PromptInputStashNoticeProps {
    pub has_stash: bool,
}

#[component]
pub fn PromptInputStashNotice(
    props: &PromptInputStashNoticeProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    if !props.has_stash {
        return element! { Fragment }.into_any();
    }
    let inactive = hooks.use_context::<crate::utils::theme::Theme>().inactive;
    element! {
        View(padding_left: 2u32) {
            Text(
                content: format!(
                    "{} Stashed (auto-restores after submit)",
                    crate::constants::figures::get().pointer_small
                ),
                color: inactive,
                wrap: TextWrap::NoWrap,
            )
        }
    }
    .into_any()
}
