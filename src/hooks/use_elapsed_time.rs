//! Maps to: CC `hooks/useElapsedTime.ts`.

use crate::utils::format::format_duration;
use iocraft::prelude::*;
use std::time::Duration;

/// CC `useElapsedTime`'s `get`: the formatted duration since `start_time_ms`,
/// frozen at `end_time_ms` when one is given.
fn elapsed_time(
    start_time_ms: u64,
    paused_ms: u64,
    end_time_ms: Option<u64>,
    now_ms: u64,
) -> String {
    format_duration(
        end_time_ms
            .unwrap_or(now_ms)
            .saturating_sub(start_time_ms)
            .saturating_sub(paused_ms),
    )
}

/// Maps to: CC `useElapsedTime(startTime, isRunning, ms = 1000, pausedMs = 0,
/// endTime?)` — the formatted elapsed time since `start_time_ms` (Unix ms).
///
/// CC subscribes `useSyncExternalStore` to a `setInterval(notify, ms)` only
/// while `is_running`, and React re-renders when the snapshot differs from
/// the one it last rendered. Here the interval runs only while `is_running`
/// (`None` pauses it) and schedules a render only when the string it computes
/// differs from the one the last render showed; the value itself is read
/// fresh on every render, as the snapshot is.
pub fn use_elapsed_time(
    hooks: &mut Hooks,
    start_time_ms: u64,
    is_running: bool,
    ms: u64,
    paused_ms: u64,
    end_time_ms: Option<u64>,
) -> String {
    let now_ms = crate::utils::task::framework::now_ms();
    let value = elapsed_time(start_time_ms, paused_ms, end_time_ms, now_ms);
    let mut rendered = hooks.use_ref(String::new);
    rendered.set(value.clone());
    let mut tick = hooks.use_state(|| 0u64);
    hooks.use_interval(
        move || {
            let next = elapsed_time(
                start_time_ms,
                paused_ms,
                end_time_ms,
                crate::utils::task::framework::now_ms(),
            );
            if *rendered.read() != next {
                tick.set(tick.get().wrapping_add(1));
            }
        },
        is_running.then(|| Duration::from_millis(ms)),
    );
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_time_subtracts_paused_time_and_never_goes_negative() {
        assert_eq!(elapsed_time(1_000, 0, None, 6_000), "5s");
        assert_eq!(elapsed_time(1_000, 2_000, None, 6_000), "3s");
        assert_eq!(elapsed_time(1_000, 9_000, None, 6_000), "0s");
        assert_eq!(elapsed_time(9_000, 0, None, 6_000), "0s");
    }

    #[test]
    fn an_end_time_freezes_the_duration() {
        assert_eq!(elapsed_time(1_000, 0, Some(121_000), 9_999_000), "2m 0s");
    }
}
