//! Maps to: CC components/Settings/Usage.tsx
//! Usage tab — API token usage, rate limits, cost display.
//! Phase 1: Placeholder. Phase 2: integrate with API usage tracking.
//! Not yet ported: `fetchUtilization`, the error / loading states with
//! `settings:retry`, `LimitBar`, `ExtraUsageSection`, `OverageCreditUpsell`.
//! The placeholder sentence is Rust-only; it takes the `dimColor` (inactive)
//! colour of CC's loading line (`Usage.tsx:174`).

use crate::components::design_system::keyboard_shortcut_hint::keyboard_shortcut_hint_segments;
use iocraft::prelude::*;

#[component]
pub fn Usage(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<crate::utils::theme::Theme>();
    // CC's loading and success states end in `<Text dimColor>
    // <ConfigurableShortcutHint action="confirm:no" context="Settings"
    // fallback="Esc" description="cancel" /></Text>` inside a `gap={1}`
    // column with no padding (`Usage.tsx:173-184`, `:245-252`), in
    // ThemedText's inactive foreground; the error state's footer is a
    // `Byline` of `r to retry` and this hint (`:147-168`).
    let cancel_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "confirm:no",
        crate::keybindings::types::ContextName::Settings,
        "Esc",
    );
    let footer = keyboard_shortcut_hint_segments(&cancel_shortcut, "cancel", false, false);
    element! {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
            Text(content: "Usage data not yet available.", color: theme.inactive)
            Text(segments: Some(footer), color: theme.inactive)
        }
    }
}
