//! Maps to: CC `components/FastIcon.tsx`.

use crate::constants::figures::LIGHTNING_BOLT;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct FastIconProps {
    pub cooldown: bool,
}

/// Maps to: CC `components/FastIcon.tsx:24-33` `getFastIconString`: the
/// design-system `color()` (chalk-level aware), dimmed by `chalk.dim` in
/// cooldown.
pub fn get_fast_icon_string(
    apply_color: bool,
    cooldown: bool,
    theme: &crate::utils::theme::Theme,
) -> String {
    use crate::components::design_system::color::{ColorType, colorize};
    if !apply_color {
        return LIGHTNING_BOLT.to_string();
    }
    if cooldown {
        chalk::Chalk::new().dim().apply(&colorize(
            LIGHTNING_BOLT,
            Some(theme.prompt_border),
            ColorType::Foreground,
        ))
    } else {
        colorize(LIGHTNING_BOLT, Some(theme.fast_mode), ColorType::Foreground)
    }
}

/// CC `:13-22`'s colour. The cooldown branch is `<Text color="promptBorder"
/// dimColor>`, and ThemedText lets `dimColor` win (`ThemedText.tsx:108-113`),
/// so it is the inactive foreground.
fn fast_icon_color(cooldown: bool, theme: &crate::utils::theme::Theme) -> Color {
    if cooldown {
        theme.inactive
    } else {
        theme.fast_mode
    }
}

/// `<FastIcon cooldown />` as one run of an enclosing `<Text>` flow
/// (PORTING.md L1 `Explicit structured Ink text-flow carrier`).
pub fn fast_icon_segment(cooldown: bool, theme: &crate::utils::theme::Theme) -> StyledSegment {
    let mut segment = StyledSegment::new(LIGHTNING_BOLT);
    segment.styles.color = Some(fast_icon_color(cooldown, theme));
    segment
}

/// Maps to: CC `components/FastIcon.tsx#FastIcon`.
#[component]
pub fn FastIcon(props: &FastIconProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();

    element! {
        Text(content: LIGHTNING_BOLT.to_string(), color: fast_icon_color(props.cooldown, &theme))
    }
}
