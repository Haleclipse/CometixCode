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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::{
        AudienceOverrideGuard, EnvVarGuard, TEST_ENV_LOCK, audience_tests,
    };

    fn render(error: &str, retry_attempt: u32, verbose: bool) -> String {
        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                SystemApiErrorMessage(
                    error: error.to_string(),
                    retry_in_ms: 5_400u64,
                    retry_attempt: retry_attempt,
                    max_retries: 10u32,
                    verbose: verbose,
                )
            }
        }
        .render(Some(120))
        .to_string()
    }

    audience_tests!(#[test] fn early_retries_are_hidden_on_external_builds_like_official);

    /// CC `:23`, `:32-34`: external builds hide the first three retries.
    fn early_retries_are_hidden_on_external_builds_like_official(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _timeout = EnvVarGuard::unset("API_TIMEOUT_MS");
        let early = render("Overloaded", 3, false);
        if crate::utils::build_profile::has_internal_capability(
            crate::utils::build_profile::InternalCapability::Ui,
        ) {
            assert!(early.contains("Overloaded"), "{early}");
        } else {
            assert_eq!(early.trim(), "", "{early}");
        }
        assert!(render("Overloaded", 4, false).contains("Overloaded"));
    }

    /// CC `:45-61`: the error in the error colour, then the retry line in the
    /// `inactive` colour (ThemedText `dimColor`) — `Math.round` of the delay,
    /// singular/plural, the attempt count and the `API_TIMEOUT_MS` hint.
    #[test]
    fn retry_line_matches_official_text() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _timeout = EnvVarGuard::unset("API_TIMEOUT_MS");
        let text = render("Overloaded", 4, false);
        assert!(text.contains("Overloaded"), "{text}");
        assert!(
            text.contains("Retrying in 5 seconds\u{2026} (attempt 4/10)"),
            "{text}"
        );
        let canvas = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                SystemApiErrorMessage(
                    error: "Overloaded".to_string(),
                    retry_in_ms: 5_400u64,
                    retry_attempt: 4u32,
                    max_retries: 10u32,
                )
            }
        }
        .render(Some(120));
        let theme = crate::utils::theme::current();
        let rows = canvas.to_string();
        let style_of = |needle: &str| {
            let (y, row) = rows
                .lines()
                .enumerate()
                .find(|(_, row)| row.contains(needle))
                .unwrap_or_else(|| panic!("{needle} in\n{rows}"));
            let x = row[..row.find(needle).expect(needle)].chars().count();
            canvas.resolved_text_style(x, y).expect("styled cell")
        };
        assert_eq!(style_of("Overloaded").color, Some(theme.error));
        let retry = style_of("Retrying");
        assert_eq!(retry.color, Some(theme.inactive), "{retry:?}");
        assert!(!retry.is_dim(), "{retry:?}");
        drop(_timeout);

        let _timeout = EnvVarGuard::set("API_TIMEOUT_MS", "600000");
        let text = render("Overloaded", 4, false);
        assert!(
            text.contains("(attempt 4/10) · API_TIMEOUT_MS=600000ms, try increasing it"),
            "{text}"
        );
    }

    /// CC `:41-52`: past 1000 characters, outside verbose, the error is cut
    /// with `…` and `<CtrlOToExpand />` sits under it.
    #[test]
    fn long_errors_are_cut_with_the_expand_hint_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _timeout = EnvVarGuard::unset("API_TIMEOUT_MS");
        let long = "q".repeat(MAX_API_ERROR_CHARS + 20);
        let cut = render(&long, 4, false);
        assert!(cut.contains("\u{2026}"), "{cut}");
        assert!(cut.contains("(ctrl+o to expand)"), "{cut}");
        assert_eq!(cut.matches('q').count(), MAX_API_ERROR_CHARS, "{cut}");

        let full = render(&long, 4, true);
        assert!(!full.contains("(ctrl+o to expand)"), "{full}");
        assert_eq!(full.matches('q').count(), MAX_API_ERROR_CHARS + 20);
    }

    /// CC `:25-30`: the line counts down once a second, `1 second` in the
    /// singular, and stops at zero.
    #[test]
    fn retry_countdown_ticks_down_like_official() {
        use futures::StreamExt;
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _timeout = EnvVarGuard::unset("API_TIMEOUT_MS");
        let mut app = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                SystemApiErrorMessage(
                    error: "Overloaded".to_string(),
                    retry_in_ms: 2_000u64,
                    retry_attempt: 4u32,
                    max_retries: 10u32,
                )
            }
        };
        futures::executor::block_on(async {
            let (_keys, events) = async_channel::unbounded::<TerminalEvent>();
            let mut frames =
                Box::pin(app.mock_terminal_render_loop(MockTerminalConfig::with_events(events)));
            for expected in [
                "Retrying in 2 seconds\u{2026}",
                "Retrying in 1 second\u{2026}",
                "Retrying in 0 seconds\u{2026}",
            ] {
                loop {
                    let text = frames.next().await.expect("the message ended").to_string();
                    if text.contains(expected) {
                        break;
                    }
                }
            }
        });
    }
}
