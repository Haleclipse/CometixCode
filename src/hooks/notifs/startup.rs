//! Maps to official startup notification assembly in `main.tsx` plus the
//! startup-oriented notification hooks. This keeps Cometix notification
//! producers read-only and main-screen-safe.

use super::settings_errors::settings_errors_notification_from_errors;
use crate::context::notifications::{Notification, NotificationsState};
use crate::utils::settings::{SettingsJson, ValidationError};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartupNotificationState {
    pub has_run: bool,
}

pub fn apply_startup_notifications_once(
    is_remote_mode: bool,
    state: &mut StartupNotificationState,
    notifications: impl IntoIterator<Item = Notification>,
) -> NotificationsState {
    if is_remote_mode || state.has_run {
        return NotificationsState::default();
    }

    state.has_run = true;
    // Maps to: CC main.tsx initialState { current: null, queue: initialNotifications }.
    // Seeding does not execute addNotification policy or start a timer before mount.
    NotificationsState {
        current: None,
        queue: notifications.into_iter().collect(),
    }
}

pub fn startup_notifications(
    settings: &SettingsJson,
    errors: &[ValidationError],
) -> NotificationsState {
    let mut state = StartupNotificationState::default();
    startup_notifications_with_gate(settings, errors, false, &mut state)
}

pub fn startup_notifications_with_gate(
    _settings: &SettingsJson,
    errors: &[ValidationError],
    is_remote_mode: bool,
    state: &mut StartupNotificationState,
) -> NotificationsState {
    let notifications = settings_errors_notification_from_errors(errors).into_iter();
    apply_startup_notifications_once(is_remote_mode, state, notifications)
}
