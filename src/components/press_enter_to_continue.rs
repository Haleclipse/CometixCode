//! Maps to: CC `components/PressEnterToContinue.tsx`:1-10.

use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[component]
pub fn PressEnterToContinue(hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();

    element! {
        View(flex_direction: FlexDirection::Row) {
            Text(content: "Press ".to_string(), color: theme.permission, wrap: TextWrap::NoWrap)
            Text(content: "Enter".to_string(), color: theme.permission, weight: Weight::Bold, wrap: TextWrap::NoWrap)
            Text(content: " to continue…".to_string(), color: theme.permission, wrap: TextWrap::NoWrap)
        }
    }
}
