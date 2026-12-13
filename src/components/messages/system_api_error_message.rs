//! Maps to: CC `components/messages/SystemAPIErrorMessage.tsx`.

use crate::components::ctrl_o_to_expand::CtrlOToExpand;
use crate::components::message_response::MessageResponse;
use crate::utils::process_env::JsTruthy;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::time::Duration;

/// Maps to: CC `SystemAPIErrorMessage.tsx:10`.
const MAX_API_ERROR_CHARS: usize = 1000;

#[derive(Default, Props)]
pub struct SystemApiErrorMessageProps {
    /// CC `formatAPIError(error)` (`:41`). The port formats when the retry
    /// loop yields the message (`SystemMessage::ApiError.error`), so this is
    /// already that text.
    pub error: String,
    pub retry_in_ms: u64,
    pub retry_attempt: u32,
    pub max_retries: u32,
    pub verbose: bool,
}

/// Maps to: CC `SystemAPIErrorMessage.tsx:17-64` `SystemAPIErrorMessage`.
#[component]
pub fn SystemApiErrorMessage(
    props: &SystemApiErrorMessageProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // `:21-23`: hidden for early retries on external builds to avoid noise,
    // computed before the interval so a hidden message never ticks.
    let hidden = !crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Ui,
    ) && props.retry_attempt < 4;

    // `:25-30`: a one-second countdown that stops once it reaches the delay.
    let countdown_ms = hooks.use_state(|| 0u64);
    let done = countdown_ms.get() >= props.retry_in_ms;
    let mut tick = countdown_ms;
    hooks.use_interval(
        move || tick.set(tick.get() + 1000),
        (!hidden && !done).then(|| Duration::from_millis(1000)),
    );

    if hidden {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    }

    // `:36-39`: `Math.max(0, Math.round((retryInMs - countdownMs) / 1000))`.
    let remaining_seconds =
        ((props.retry_in_ms as f64 - countdown_ms.get() as f64) / 1000.0 + 0.5).floor();
    let retry_in_seconds_live = remaining_seconds.max(0.0) as u64;

    // `:42`, `:48-50`: JS `.length` / `.slice` count UTF-16 code units; a cut
    // between the halves of a surrogate pair drops the whole character, where
    // JS keeps the lone high half.
    let formatted = &props.error;
    let truncated = !props.verbose && formatted.encode_utf16().count() > MAX_API_ERROR_CHARS;
    let shown = if truncated {
        let mut taken = 0usize;
        let kept = formatted
            .chars()
            .take_while(|ch| {
                taken += ch.len_utf16();
                taken <= MAX_API_ERROR_CHARS
            })
            .collect::<String>();
        format!("{kept}\u{2026}")
    } else {
        formatted.clone()
    };

    // `:53-60`: the timeout hint reads `process.env.API_TIMEOUT_MS` truthily.
    let timeout_hint = crate::utils::process_env::var("API_TIMEOUT_MS")
        .truthy()
        .map(|ms| format!(" · API_TIMEOUT_MS={ms}ms, try increasing it"))
        .unwrap_or_default();
    let retry_text = format!(
        "Retrying in {retry_in_seconds_live} {}\u{2026} (attempt {}/{}){timeout_hint}",
        if retry_in_seconds_live == 1 {
            "second"
        } else {
            "seconds"
        },
        props.retry_attempt,
        props.max_retries,
    );

    // `:44-62`. The retry line's `<Text dimColor>` is `ThemedText`, whose
    // `dimColor` is the `inactive` foreground (`ThemedText.tsx:108-113`), not
    // SGR dim.
    element! {
        MessageResponse {
            View(flex_direction: FlexDirection::Column) {
                Text(content: shown, color: theme.error)
                #(truncated.then(|| element! { CtrlOToExpand }))
                Text(content: retry_text, color: theme.inactive)
            }
        }
    }
    .into_any()
}
