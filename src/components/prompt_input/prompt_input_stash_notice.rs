//! Maps to: CC `components/PromptInput/PromptInputStashNotice.tsx:1-19`.

use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct PromptInputStashNoticeProps {
    pub has_stash: bool,
}

#[component]
pub fn PromptInputStashNotice(
    props: &PromptInputStashNoticeProps,
) -> impl Into<AnyElement<'static>> {
    if !props.has_stash {
        return element! { Fragment }.into_any();
    }
    element! {
        View(padding_left: 2u32) {
            Text(
                content: format!(
                    "{} Stashed (auto-restores after submit)",
                    crate::constants::figures::get().pointer_small
                ),
                dim: true,
                wrap: TextWrap::NoWrap,
            )
        }
    }
    .into_any()
}
