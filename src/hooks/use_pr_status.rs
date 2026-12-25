//! Maps to: CC `hooks/usePrStatus.ts`: the current branch's PR review state,
//! polled every minute while the session is in use.

use crate::utils::gh_pr_status::PrReviewState;
use iocraft::prelude::*;
use std::time::Duration;

/// Maps to: CC `POLL_INTERVAL_MS`.
const POLL_INTERVAL_MS: u64 = 60_000;
/// Maps to: CC `SLOW_GH_THRESHOLD_MS`: a slower `gh` turns polling off.
const SLOW_GH_THRESHOLD_MS: u64 = 4_000;
/// Maps to: CC `IDLE_STOP_MS`: polling stops after an hour with no input.
const IDLE_STOP_MS: u64 = 60 * 60_000;

/// Maps to: CC `PrStatusState`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrStatusState {
    pub number: Option<u64>,
    pub url: Option<String>,
    pub review_state: Option<PrReviewState>,
    pub last_updated: u64,
}

/// Maps to: CC `usePrStatus(isLoading, enabled)`. A turn starting or ending
/// restarts the loop, scheduled from the last fetch so a boundary does not run
/// `gh` more than once a minute.
///
/// CC's effect cleanup cancels the running loop; here each effect run starts a
/// loop of a newer generation, and an older one stops at its next check.
pub fn use_pr_status(hooks: &mut Hooks, is_loading: bool, enabled: bool) -> PrStatusState {
    let pr_status = hooks.use_state(PrStatusState::default);
    let generation = hooks.use_ref(|| 0u64);
    let disabled = hooks.use_ref(|| false);
    let last_fetch = hooks.use_ref(|| 0u64);

    let start_polling = hooks.use_async_handler(move |current: u64| {
        let mut pr_status = pr_status;
        let mut disabled = disabled;
        let mut last_fetch = last_fetch;
        async move {
            let now = crate::utils::task::framework::now_ms;
            let live = || generation.get() == current;
            let mut last_seen_interaction_time = None;
            let mut last_activity_timestamp = now();

            let elapsed = now().saturating_sub(last_fetch.get());
            if elapsed < POLL_INTERVAL_MS {
                futures_timer::Delay::new(Duration::from_millis(POLL_INTERVAL_MS - elapsed)).await;
            }
            loop {
                if !live() {
                    return;
                }
                let interaction_time = crate::bootstrap::state::get_last_interaction_time();
                if last_seen_interaction_time != Some(interaction_time) {
                    last_seen_interaction_time = Some(interaction_time);
                    last_activity_timestamp = now();
                } else if now().saturating_sub(last_activity_timestamp) >= IDLE_STOP_MS {
                    return;
                }

                let start = now();
                // `gh` and the git reads block: off the render loop.
                let Some(handle) =
                    crate::utils::process_runtime::runtime_handle_for_detached_work()
                else {
                    return;
                };
                let Ok(result) = handle
                    .spawn_blocking(crate::utils::gh_pr_status::fetch_pr_status)
                    .await
                else {
                    return;
                };
                if !live() {
                    return;
                }
                last_fetch.set(start);

                let number = result.as_ref().map(|pr| pr.number);
                let review_state = result.as_ref().map(|pr| pr.review_state);
                let changed = {
                    let previous = pr_status.read();
                    previous.number != number || previous.review_state != review_state
                };
                if changed {
                    pr_status.set(PrStatusState {
                        number,
                        url: result.map(|pr| pr.url),
                        review_state,
                        last_updated: now(),
                    });
                }

                if now().saturating_sub(start) > SLOW_GH_THRESHOLD_MS {
                    disabled.set(true);
                    return;
                }
                futures_timer::Delay::new(Duration::from_millis(POLL_INTERVAL_MS)).await;
            }
        }
    });

    hooks.use_effect(
        move || {
            let mut generation = generation;
            let next = generation.get().wrapping_add(1);
            generation.set(next);
            if enabled && !disabled.get() {
                start_polling(next);
            }
        },
        (is_loading, enabled),
    );

    pr_status.read().clone()
}
