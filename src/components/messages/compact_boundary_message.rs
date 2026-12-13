//! Maps to: CC `components/messages/CompactBoundaryMessage.tsx`.

use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// CC's component takes no props: `Message` hands it nothing, and its
/// `marginY={1}` does not follow `addMargin`.
#[component]
pub fn CompactBoundaryMessage(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let history_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "app:toggleTranscript",
        crate::keybindings::types::ContextName::Global,
        "ctrl+o",
    );
    let theme = hooks.use_context::<Theme>();

    element! {
        View(margin_top: 1u32, margin_bottom: 1u32) {
            // CC `<Text dimColor>` wraps like any Ink text.
            Text(
                content: format!("✻ Conversation compacted ({history_shortcut} for history)"),
                color: theme.inactive,
            )
        }
    }
}
