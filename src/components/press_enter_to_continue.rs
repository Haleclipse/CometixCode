//! Maps to: CC `components/PressEnterToContinue.tsx`:1-10.

use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[component]
pub fn PressEnterToContinue(hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    // CC `:6-8`: one `<Text color="permission">` flow with the bold `Enter`
    // nested inside it, wrapping as Ink's default `wrap` does.
    let mut key = StyledSegment::new("Enter");
    key.styles.bold = Some(true);

    element! {
        Text(
            segments: Some(vec![
                StyledSegment::new("Press "),
                key,
                StyledSegment::new(" to continue…"),
            ]),
            color: theme.permission,
            wrap: TextWrap::Wrap,
        )
    }
}
