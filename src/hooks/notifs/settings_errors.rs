//! Maps to: CC `hooks/notifs/useSettingsErrors.tsx`.
//!
//! Cometix keeps this as a pure notification producer plus a startup wiring
//! seam. It only reports already-loaded settings validation errors and never
//! writes settings, sessions, or filesystem state.

#[cfg(test)]
use crate::context::notifications::NotificationsState;
use crate::context::notifications::{Notification, NotificationColor, NotificationPriority};
use crate::utils::settings::ValidationError;

pub const SETTINGS_ERRORS_NOTIFICATION_KEY: &str = "settings-errors";
pub const SETTINGS_ERRORS_NOTIFICATION_TIMEOUT_MS: u64 = 60_000;

pub fn settings_errors_notification(error_count: usize) -> Option<Notification> {
    if error_count == 0 {
        return None;
    }

    let issue_word = if error_count == 1 { "issue" } else { "issues" };
    Some(
        Notification::text(
            SETTINGS_ERRORS_NOTIFICATION_KEY,
            format!("Found {error_count} settings {issue_word} · /doctor for details"),
            NotificationPriority::High,
        )
        .with_color(NotificationColor::Warning)
        .with_timeout_ms(SETTINGS_ERRORS_NOTIFICATION_TIMEOUT_MS),
    )
}

pub fn settings_errors_notification_from_errors(
    errors: &[ValidationError],
) -> Option<Notification> {
    settings_errors_notification(errors.len())
}

#[cfg(test)]
pub fn notifications_with_settings_errors(errors: &[ValidationError]) -> NotificationsState {
    let mut notifications = NotificationsState::default();
    if let Some(notification) = settings_errors_notification_from_errors(errors) {
        notifications.queue.push(notification);
    }
    notifications
}
