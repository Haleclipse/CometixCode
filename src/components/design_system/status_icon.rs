//! Maps to: CC `components/design-system/StatusIcon.tsx`.
//! Renders a single status glyph with the official status-to-color mapping.

use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusIconStatus {
    Success,
    Error,
    Warning,
    Info,
    Pending,
    Loading,
}

impl Default for StatusIconStatus {
    fn default() -> Self {
        Self::Pending
    }
}

pub(crate) fn status_icon_config(
    status: StatusIconStatus,
    theme: &Theme,
) -> (&'static str, Option<Color>) {
    // CC `StatusIcon.tsx:33-37`: `figures.*`, the fallback set without
    // Unicode.
    let figures = crate::constants::figures::get();
    match status {
        StatusIconStatus::Success => (figures.tick, Some(theme.success)),
        StatusIconStatus::Error => (figures.cross, Some(theme.error)),
        StatusIconStatus::Warning => (figures.warning, Some(theme.warning)),
        StatusIconStatus::Info => (figures.info, Some(theme.suggestion)),
        StatusIconStatus::Pending => (figures.circle, None),
        StatusIconStatus::Loading => ("…", None),
    }
}

#[derive(Default, Props)]
pub struct StatusIconProps {
    pub status: StatusIconStatus,
    pub with_space: bool,
}

#[component]
pub fn StatusIcon(props: &StatusIconProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let (icon, color) = status_icon_config(props.status, &theme);

    element! {
        Text(
            content: format!("{}{}", icon, if props.with_space { " " } else { "" }),
            // CC `:67` `dimColor={!config.color}`: ThemedText's inactive
            // foreground, not SGR dim.
            color: color.or(Some(theme.inactive)),
            wrap: TextWrap::NoWrap,
        )
    }
}
