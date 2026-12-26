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

/// Maps to: CC `hooks/notifs/useStartupNotification.ts`
/// `useStartupNotification(compute)`: runs `compute` once on the first
/// effect, unless in remote mode, and adds the notifications it yields (CC's
/// `null`, one, or an array is an empty, one-item or longer `Vec`). The
/// computation runs on the process runtime, where CC's `void Promise` chain
/// runs on the event loop; only the first render's `compute` is used, as
/// CC's effect runs once.
pub fn use_startup_notification<F, Fut>(hooks: &mut iocraft::prelude::Hooks, compute: F)
where
    F: FnOnce() -> Fut + Send + Unpin + 'static,
    Fut: std::future::Future<Output = Vec<Notification>> + Send + 'static,
{
    use iocraft::prelude::{UseEffect as _, UseRef as _};
    let notifications = crate::context::notifications::use_notifications(hooks);
    let mut has_run = hooks.use_ref(|| false);
    hooks.use_effect(
        move || {
            if crate::bootstrap::state::get_is_remote_mode() || has_run.get() {
                return;
            }
            has_run.set(true);
            let Some(runtime) = crate::utils::process_runtime::runtime_handle_for_detached_work()
            else {
                crate::utils::log::log_error(crate::utils::log::LogError::new(
                    "Process runtime unavailable for a startup notification".to_string(),
                ));
                return;
            };
            let mut notifications = notifications;
            runtime.spawn(async move {
                for notification in compute().await {
                    notifications.add_notification(notification);
                }
            });
        },
        (),
    );
}
