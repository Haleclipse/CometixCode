//! Maps to: CC `components/design-system/StatusIcon.tsx`.
//! Renders a single status glyph with the official status-to-color mapping.

use crate::constants::figures::MAIN_SYMBOLS;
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
    match status {
        StatusIconStatus::Success => (MAIN_SYMBOLS.tick, Some(theme.success)),
        StatusIconStatus::Error => (MAIN_SYMBOLS.cross, Some(theme.error)),
        StatusIconStatus::Warning => (MAIN_SYMBOLS.warning, Some(theme.warning)),
        StatusIconStatus::Info => (MAIN_SYMBOLS.info, Some(theme.suggestion)),
        StatusIconStatus::Pending => (MAIN_SYMBOLS.circle, None),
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
            color: color,
            dim: color.is_none(),
            wrap: TextWrap::NoWrap,
        )
    }
}
