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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::theme;

    #[test]
    fn fast_icon_string_matches_plain_and_colored_branches() {
        use crate::components::design_system::color::{ColorType, colorize};
        // chalk's level decides the escapes, as in CC; pin a truecolor one.
        chalk::set_stdout_level(3);
        let theme = *theme::current();
        assert_eq!(get_fast_icon_string(false, false, &theme), LIGHTNING_BOLT);
        assert_eq!(
            get_fast_icon_string(true, false, &theme),
            colorize(LIGHTNING_BOLT, Some(theme.fast_mode), ColorType::Foreground)
        );
        let cooldown = get_fast_icon_string(true, true, &theme);
        assert!(cooldown.starts_with("\x1b[2m"), "{cooldown:?}");
        assert!(cooldown.ends_with("\x1b[22m"), "{cooldown:?}");
        // Without color support chalk emits the bare bolt.
        chalk::set_stdout_level(0);
        assert_eq!(get_fast_icon_string(true, true, &theme), LIGHTNING_BOLT);
    }

    #[test]
    fn fast_icon_component_renders_fast_and_cooldown_colors() {
        let theme = *theme::current();
        let fast = element! {
            ContextProvider(value: Context::owned(theme)) { FastIcon(cooldown: false) }
        }
        .render(Some(20));
        assert_eq!(fast.to_string(), format!("{LIGHTNING_BOLT}\n"));
        assert_eq!(
            fast.resolved_text_style(0, 0).and_then(|style| style.color),
            Some(theme.fast_mode)
        );

        let cooldown = element! {
            ContextProvider(value: Context::owned(theme)) { FastIcon(cooldown: true) }
        }
        .render(Some(20));
        assert_eq!(
            cooldown
                .resolved_text_style(0, 0)
                .and_then(|style| style.color),
            Some(theme.prompt_border)
        );
    }
}
