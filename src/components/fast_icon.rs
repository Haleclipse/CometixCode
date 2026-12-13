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

/// Maps to: CC `components/FastIcon.tsx#FastIcon`.
#[component]
pub fn FastIcon(props: &FastIconProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let (color, dim) = if props.cooldown {
        (theme.prompt_border, true)
    } else {
        (theme.fast_mode, false)
    };

    element! {
        Text(content: LIGHTNING_BOLT.to_string(), color: color, dim: dim, wrap: TextWrap::NoWrap)
    }
}
