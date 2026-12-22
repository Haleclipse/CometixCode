//! Maps to: CC `hooks/useNotifyAfterTimeout.ts`.

use crate::bootstrap::state::{get_last_interaction_time, update_last_interaction_time};
use crate::services::notifier::{NotificationOptions, spawn_send_notification};
use crate::utils::task::framework::now_ms;
use crate::utils::terminal_notification::use_terminal_notification;
use iocraft::prelude::*;
use std::time::Duration;

/// The time threshold in milliseconds for considering an interaction "recent"
/// (6 seconds).
pub const DEFAULT_INTERACTION_THRESHOLD_MS: u64 = 6000;

/// Maps to: CC `getTimeSinceLastInteraction` (`:11-13`).
fn get_time_since_last_interaction() -> u64 {
    now_ms().saturating_sub(get_last_interaction_time())
}

/// Maps to: CC `hasRecentInteraction` (`:15-17`).
fn has_recent_interaction(threshold: u64) -> bool {
    get_time_since_last_interaction() < threshold
}

/// Maps to: CC `shouldNotify` (`:19-21`). A Cargo test build is CC's
/// `NODE_ENV === 'test'`; the published build has that variable replaced by
/// `'production'` (`scripts/build.ts:157`), so the environment is not read.
fn should_notify(threshold: u64) -> bool {
    !cfg!(test) && !has_recent_interaction(threshold)
}

/// Maps to: CC `useNotifyAfterTimeout(message, notificationType)` (`:38-65`):
/// one desktop notification once the user has been idle for the threshold,
/// checked every threshold while the component stays mounted.
///
/// User interaction is tracked at the root ([`crate::main`]), as CC's
/// `ink/components/App.tsx` does.
pub fn use_notify_after_timeout(
    hooks: &mut Hooks,
    message: impl Into<String>,
    notification_type: &'static str,
) {
    let terminal = use_terminal_notification(hooks);

    // Reset interaction time when hook is called to make sure that requests
    // that took a long time to complete don't pop up a notification right
    // away. Must be immediate because effects run after the render's flush;
    // without it the timestamp stays stale and a premature notification fires
    // if the user is idle (no subsequent renders to flush).
    hooks.use_effect(|| update_last_interaction_time(true), ());

    // CC's `setInterval` is a loop here, which ends with the component; one
    // that an effect re-run cleared finds a newer timer in the ref.
    let interval_timer = hooks.use_ref(|| 0u64);
    let set_interval = hooks.use_async_handler(move |(timer, message): (u64, String)| {
        let terminal = terminal.clone();
        async move {
            loop {
                futures_timer::Delay::new(Duration::from_millis(DEFAULT_INTERACTION_THRESHOLD_MS))
                    .await;
                if interval_timer.get() != timer {
                    return;
                }
                if should_notify(DEFAULT_INTERACTION_THRESHOLD_MS) {
                    spawn_send_notification(
                        NotificationOptions {
                            message,
                            title: None,
                            notification_type,
                        },
                        terminal,
                    );
                    return;
                }
            }
        }
    });
    let message = message.into();
    hooks.use_effect(
        {
            let message = message.clone();
            move || {
                let mut interval_timer = interval_timer;
                let timer = interval_timer.get().wrapping_add(1);
                interval_timer.set(timer);
                set_interval((timer, message));
            }
        },
        (message, notification_type),
    );
}
