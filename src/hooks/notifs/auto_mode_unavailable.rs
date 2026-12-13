//! Maps to: CC `hooks/notifs/useAutoModeUnavailableNotification.ts` and
//! `utils/permissions/permissionSetup.ts#getAutoModeUnavailableNotification`.
//!
//! This is a pure main-screen notification seam. Cometix does not enable real
//! auto-mode classification; callers must pass already-known UI state and the
//! resolved official reason.

use crate::context::notifications::{Notification, NotificationColor, NotificationPriority};
use crate::types::permissions::PermissionMode;

pub const AUTO_MODE_UNAVAILABLE_NOTIFICATION_KEY: &str = "auto-mode-unavailable";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoModeUnavailableReason {
    Settings,
    CircuitBreaker,
    Model,
}

pub fn auto_mode_unavailable_text(reason: AutoModeUnavailableReason, is_ant_user: bool) -> String {
    let base = match reason {
        AutoModeUnavailableReason::Settings => "auto mode disabled by settings",
        AutoModeUnavailableReason::CircuitBreaker => "auto mode is unavailable for your plan",
        AutoModeUnavailableReason::Model => "auto mode unavailable for this model",
    };

    if is_ant_user {
        format!("{base} · #claude-code-feedback")
    } else {
        base.to_string()
    }
}

pub fn should_show_auto_mode_unavailable_notification(
    current_mode: PermissionMode,
    previous_mode: PermissionMode,
    is_auto_mode_available: bool,
    has_auto_mode_opt_in: bool,
    transcript_classifier_enabled: bool,
    is_remote_mode: bool,
    already_shown: bool,
) -> bool {
    if !transcript_classifier_enabled || is_remote_mode || already_shown {
        return false;
    }

    current_mode == PermissionMode::Default
        && previous_mode != PermissionMode::Default
        && !is_auto_mode_available
        && has_auto_mode_opt_in
}

pub fn auto_mode_unavailable_notification(
    reason: AutoModeUnavailableReason,
    is_ant_user: bool,
) -> Notification {
    Notification::text(
        AUTO_MODE_UNAVAILABLE_NOTIFICATION_KEY,
        auto_mode_unavailable_text(reason, is_ant_user),
        NotificationPriority::Medium,
    )
    .with_color(NotificationColor::Warning)
}
