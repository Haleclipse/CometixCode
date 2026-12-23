//! Maps to: CC `commands/mobile/mobile.tsx`.
//!
//! @cometix offset: the QR code is not drawn. The store links, the platform
//! switch and the layout around where it stood are CC's.

use crate::components::design_system::pane::Pane;
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::use_keybinding;
use crate::types::command::LocalCommandUiDone;
use iocraft::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Platform {
    Ios,
    Android,
}

impl Platform {
    /// Maps to: CC `PLATFORMS` (`mobile.tsx:16-23`).
    fn url(self) -> &'static str {
        match self {
            Self::Ios => "https://apps.apple.com/app/claude-by-anthropic/id6473753684",
            Self::Android => "https://play.google.com/store/apps/details?id=com.anthropic.claude",
        }
    }
}

#[derive(Default, Props)]
pub struct MobileQRCodeProps<'a> {
    pub on_done: HandlerMut<'a, LocalCommandUiDone>,
}

/// Maps to: CC `MobileQRCode` (`mobile.tsx:25-111`).
#[component]
pub fn MobileQRCode<'a>(
    props: &mut MobileQRCodeProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'a>> {
    let platform = hooks.use_state(|| Platform::Ios);
    let mut closing = hooks.use_state(|| false);

    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|value| value.clone());
    use_keybinding(
        &mut hooks,
        runtime,
        "confirm:no",
        ContextName::Confirmation,
        || true,
        move || {
            closing.set(true);
            true
        },
    );

    hooks.use_propagated_terminal_events({
        let mut platform = platform;
        move |event| {
            if event.is_propagation_stopped() {
                return;
            }
            let TerminalEvent::Key(key) = event.event() else {
                return;
            };
            if key.kind == KeyEventKind::Release {
                return;
            }
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            match key.code {
                KeyCode::Char('q') => closing.set(true),
                KeyCode::Char('c') if ctrl => closing.set(true),
                KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right => {
                    let next = match platform.get() {
                        Platform::Ios => Platform::Android,
                        Platform::Android => Platform::Ios,
                    };
                    platform.set(next);
                }
                _ => return,
            }
            event.stop_propagation();
        }
    });

    if closing.get() {
        closing.set(false);
        (props.on_done)(LocalCommandUiDone::default());
    }

    // CC's `<Text dimColor>` is the theme's inactive foreground.
    let inactive = hooks
        .try_use_context::<crate::utils::theme::Theme>()
        .map(|theme| theme.inactive)
        .unwrap_or_else(|| crate::utils::theme::current().inactive);
    let selected = platform.get();
    let name_segment = |name: &str, of: Platform| {
        let mut segment = StyledSegment::new(name.to_string());
        if selected == of {
            segment.styles.bold = Some(true);
            segment.styles.underline = Some(true);
        }
        segment
    };
    let mut separator = StyledSegment::new(" / ");
    separator.styles.color = Some(inactive);
    let names = vec![
        name_segment("iOS", Platform::Ios),
        separator,
        name_segment("Android", Platform::Android),
    ];

    element! {
        Pane(color: None) {
            View(flex_direction: FlexDirection::Column) {
                Text(content: " ")
                Text(content: " ")
                Text(content: " ")
                Text(content: " ")
                // Controls
                View(flex_direction: FlexDirection::Row, gap: 2) {
                    Text(segments: Some(names))
                    Text(content: "(tab to switch, esc to close)", color: inactive)
                }
                Text(content: selected.url(), color: inactive)
            }
        }
    }
}
