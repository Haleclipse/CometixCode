//! Maps to: CC `hooks/useMinDisplayTime.ts`.
//!
//! Throttles a value so each distinct value stays visible for at least `min`.
//! Prevents fast-cycling progress text from flickering past before it's
//! readable. Unlike debounce (wait for quiet) or throttle (limit rate), this
//! guarantees each value gets its minimum screen time before being replaced.
//!
//! CC keeps the shown value in state and runs the decision in an effect keyed
//! on `[value, minMs]`, with a `setTimeout` that the next run clears. Here the
//! decision runs when the hook sees a new `(value, min)` during render, and the
//! pending timeout is the hook's own timer, polled by iocraft and replaced —
//! CC's `clearTimeout` — when another value arrives first.

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use futures::FutureExt;
use iocraft::{Hook, Hooks};

/// The effect body (`useMinDisplayTime.ts:14-31`): `None` shows the value now,
/// `Some(wait)` shows it after `wait`. `last_shown_at` is `lastShownAtRef`,
/// whose initial `0` is `None` here — so the first value shows at once.
fn min_display_wait(
    last_shown_at: Option<Instant>,
    now: Instant,
    min: Duration,
) -> Option<Duration> {
    let elapsed = now.saturating_duration_since(last_shown_at?);
    (elapsed < min).then(|| min - elapsed)
}

struct MinDisplayTime<T> {
    /// CC `displayed`.
    displayed: T,
    /// The `[value, minMs]` the effect last ran for.
    observed: Option<(T, Duration)>,
    /// CC `lastShownAtRef`.
    last_shown_at: Option<Instant>,
    /// CC's pending `setTimeout`.
    pending: Option<(T, futures_timer::Delay)>,
}

impl<T: PartialEq + Send + Unpin + 'static> Hook for MinDisplayTime<T> {
    fn poll_change(mut self: Pin<&mut Self>, cx: &mut Context) -> Poll<()> {
        let this = self.as_mut().get_mut();
        let Some((_, delay)) = this.pending.as_mut() else {
            return Poll::Pending;
        };
        if delay.poll_unpin(cx).is_pending() {
            return Poll::Pending;
        }
        // CC `:23-26` — the timeout callback. Setting the value already shown
        // is no change (React bails out of a same-value `setDisplayed`).
        let Some((value, _)) = this.pending.take() else {
            return Poll::Pending;
        };
        this.last_shown_at = Some(Instant::now());
        if this.displayed == value {
            return Poll::Pending;
        }
        this.displayed = value;
        Poll::Ready(())
    }
}

/// Maps to: CC `useMinDisplayTime(value, minMs)`.
pub fn use_min_display_time<T>(hooks: &mut Hooks, value: T, min: Duration) -> T
where
    T: Clone + PartialEq + Send + Unpin + 'static,
{
    let hook = hooks.use_hook(|| MinDisplayTime {
        displayed: value.clone(),
        observed: None,
        last_shown_at: None,
        pending: None,
    });
    let key = (value, min);
    let mut armed = false;
    if hook.observed.as_ref() != Some(&key) {
        let (value, min) = key.clone();
        hook.observed = Some(key);
        match min_display_wait(hook.last_shown_at, Instant::now(), min) {
            None => {
                hook.last_shown_at = Some(Instant::now());
                hook.displayed = value;
                hook.pending = None;
            }
            Some(wait) => {
                hook.pending = Some((value, futures_timer::Delay::new(wait)));
                armed = true;
            }
        }
    }
    let displayed = hook.displayed.clone();
    // The timer is armed during render; it registers its waker only once
    // polled, so ask for that poll (iocraft `Hooks::request_poll`).
    if armed {
        hooks.request_poll();
    }
    displayed
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use iocraft::prelude::*;

    /// CC `:15-20`: the first value has no previous show to wait for; a value
    /// inside the window waits out the rest of it; one past it shows at once.
    #[test]
    fn min_display_wait_matches_official_effect() {
        let min = Duration::from_millis(700);
        let start = Instant::now();
        assert_eq!(min_display_wait(None, start, min), None);
        assert_eq!(
            min_display_wait(Some(start), start + Duration::from_millis(200), min),
            Some(Duration::from_millis(500))
        );
        assert_eq!(min_display_wait(Some(start), start + min, min), None);
        assert_eq!(
            min_display_wait(Some(start), start + Duration::from_secs(5), min),
            None
        );
    }

    #[derive(Default, Props)]
    struct ProbeProps {
        values: Vec<&'static str>,
        min_ms: u64,
    }

    /// Shows `[input|shown]` for `values[i]`; each F9 advances `i`.
    #[component]
    fn Probe(props: &ProbeProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut index = hooks.use_state(|| 0usize);
        hooks.use_terminal_events(move |event| {
            if let TerminalEvent::Key(KeyEvent {
                code: KeyCode::F(9),
                kind: KeyEventKind::Press,
                ..
            }) = event
            {
                index.set(index.get() + 1);
            }
        });
        let value = props.values[index.get().min(props.values.len() - 1)];
        let shown = use_min_display_time(&mut hooks, value, Duration::from_millis(props.min_ms));
        element! { Text(content: format!("[{value}|{shown}]")) }
    }

    /// CC `:21-30`: a value arriving inside the first value's window is held
    /// back — the input changes while the shown value does not — and then
    /// shown by the timeout, a frame driven by the hook's timer with no event
    /// in between. The window is long enough that the key always lands in it.
    #[test]
    fn a_value_inside_the_window_is_held_then_lands_from_the_timeout() {
        futures::executor::block_on(async {
            let (keys, events) = futures::channel::mpsc::unbounded();
            let mut app = element! { Probe(values: vec!["first", "second"], min_ms: 3_000u64) };
            let mut frames =
                Box::pin(app.mock_terminal_render_loop(MockTerminalConfig::with_events(events)));
            let first = frames.next().await.expect("a frame").to_string();
            assert!(first.contains("[first|first]"), "frame=\n{first}");
            keys.unbounded_send(TerminalEvent::Key(KeyEvent::new(
                KeyEventKind::Press,
                KeyCode::F(9),
            )))
            .unwrap();
            let held = frames.next().await.expect("a frame").to_string();
            assert!(held.contains("[second|first]"), "frame=\n{held}");
            let landed = frames.next().await.expect("a frame").to_string();
            assert!(landed.contains("[second|second]"), "frame=\n{landed}");
        });
    }
}
