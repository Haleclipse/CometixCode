//! Maps to: CC `components/messages/UserToolResultMessage/RejectedToolUseMessage.tsx`.

use crate::components::message_response::MessageResponse;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// Maps to: CC
/// `components/messages/UserToolResultMessage/RejectedToolUseMessage.tsx:5-11`
/// `RejectedToolUseMessage`. `<Text dimColor>` is the theme's `inactive`
/// (`ThemedText.tsx:108-112`), not terminal dim.
#[component]
pub fn RejectedToolUseMessage(hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    element! {
        MessageResponse(height: Some(1)) {
            Text(content: "Tool use rejected".to_string(), color: theme.inactive)
        }
    }
}
