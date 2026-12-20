//! Maps to the PromptInput env-hook notifier registered in
//! `components/PromptInput/Notifications.tsx`.
//!
//! Official Claude Code lets cwd/file-change hook feedback enqueue an `env-hook`
//! footer notification. Cometix keeps this as a pure payload constructor over
//! already-known hook feedback; it does not register file watchers, run hooks, or
//! write settings/session data. `Notifications` registers the notifier that
//! calls it (`components/prompt_input/notifications.rs`).

use crate::context::notifications::{Notification, NotificationColor, NotificationPriority};

pub const ENV_HOOK_NOTIFICATION_KEY: &str = "env-hook";
pub const ENV_HOOK_SUCCESS_TIMEOUT_MS: u64 = 5_000;
pub const ENV_HOOK_ERROR_TIMEOUT_MS: u64 = 8_000;

pub fn env_hook_notification(text: impl Into<String>, is_error: bool) -> Notification {
    let mut notification = Notification::text(
        ENV_HOOK_NOTIFICATION_KEY,
        text.into(),
        if is_error {
            NotificationPriority::Medium
        } else {
            NotificationPriority::Low
        },
    )
    .with_timeout_ms(if is_error {
        ENV_HOOK_ERROR_TIMEOUT_MS
    } else {
        ENV_HOOK_SUCCESS_TIMEOUT_MS
    });

    if is_error {
        notification = notification.with_color(NotificationColor::Error);
    }

    notification
}
