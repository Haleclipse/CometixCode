//! Maps to: CC `hooks/notifs/useDeprecationWarningNotification.tsx`.
//!
//! Cometix keeps model deprecation lookup outside this main-screen notification
//! seam. Callers may pass an already-known warning string; this helper only
//! mirrors the official notification payload and duplicate-suppression state.

use crate::context::notifications::{Notification, NotificationColor, NotificationPriority};

pub const MODEL_DEPRECATION_WARNING_KEY: &str = "model-deprecation-warning";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeprecationWarningNotificationState {
    pub last_warning: Option<String>,
}

pub fn deprecation_warning_notification(
    is_remote_mode: bool,
    deprecation_warning: Option<&str>,
    state: &mut DeprecationWarningNotificationState,
) -> Option<Notification> {
    if is_remote_mode {
        return None;
    }

    let Some(warning) = deprecation_warning.filter(|warning| !warning.trim().is_empty()) else {
        state.last_warning = None;
        return None;
    };

    if state.last_warning.as_deref() == Some(warning) {
        return None;
    }

    state.last_warning = Some(warning.to_string());
    Some(
        Notification::text(
            MODEL_DEPRECATION_WARNING_KEY,
            warning,
            NotificationPriority::High,
        )
        .with_color(NotificationColor::Warning),
    )
}
