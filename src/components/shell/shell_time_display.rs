//! Maps to: CC `components/shell/ShellTimeDisplay.tsx`.

use crate::utils::format::{FormatDurationOptions, format_duration};
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct ShellTimeDisplayProps {
    pub elapsed_time_seconds: Option<u64>,
    pub timeout_ms: Option<u64>,
}

/// Maps to: CC `components/shell/ShellTimeDisplay.tsx#ShellTimeDisplay` text branches.
pub fn shell_time_display_text(
    elapsed_time_seconds: Option<u64>,
    timeout_ms: Option<u64>,
) -> Option<String> {
    // `!timeoutMs`: a zero timeout is no timeout.
    let timeout_ms = timeout_ms.filter(|&timeout_ms| timeout_ms != 0);
    if elapsed_time_seconds.is_none() && timeout_ms.is_none() {
        return None;
    }
    let timeout = timeout_ms.map(|timeout_ms| {
        format_duration(
            timeout_ms,
            Some(FormatDurationOptions {
                hide_trailing_zeros: true,
                ..FormatDurationOptions::default()
            }),
        )
    });
    let Some(elapsed_seconds) = elapsed_time_seconds else {
        return Some(format!("(timeout {})", timeout.unwrap_or_default()));
    };
    let elapsed = format_duration(elapsed_seconds.saturating_mul(1000), None);
    match timeout {
        Some(timeout) => Some(format!("({elapsed} · timeout {timeout})")),
        None => Some(format!("({elapsed})")),
    }
}

/// CC `<Text dimColor>` (`ShellTimeDisplay.tsx:21`, `:25`, `:27`): the
/// theme's `inactive` foreground, not SGR dim.
#[component]
pub fn ShellTimeDisplay(
    props: &ShellTimeDisplayProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    match shell_time_display_text(props.elapsed_time_seconds, props.timeout_ms) {
        Some(text) => element! { Text(content: text, color: theme.inactive) }.into_any(),
        None => element! { View(width: 0u32, height: 0u32) }.into_any(),
    }
}
