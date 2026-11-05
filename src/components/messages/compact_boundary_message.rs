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

#[cfg(test)]
mod tests {
    use super::*;

    /// CC `CompactBoundaryMessage.tsx`: the hint shows the `app:toggleTranscript`
    /// binding as `useShortcutDisplay` formats it — `ctrl+o` by default — with
    /// one blank row above and below whatever `addMargin` says.
    #[test]
    fn boundary_shows_the_configured_history_shortcut_like_official() {
        let mut element = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                View(flex_direction: FlexDirection::Column) {
                    Text(content: "above")
                    CompactBoundaryMessage
                    Text(content: "below")
                }
            }
        };
        let canvas = element.render(Some(80));
        let rows = canvas
            .to_string()
            .lines()
            .map(|line| line.trim_end().to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            [
                "above",
                "",
                "✻ Conversation compacted (ctrl+o for history)",
                "",
                "below"
            ]
        );
    }
}
