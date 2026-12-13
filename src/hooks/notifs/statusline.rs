//! Pure StatusLine notification producers.
//!
//! Maps to the mount-time warning in official `components/StatusLine.tsx` when
//! `executeStatusLineCommand(...)` is skipped because workspace trust has not
//! been accepted. This module only builds a main-screen runtime notification;
//! it does not execute commands or mutate trust/settings state.

use crate::context::notifications::{Notification, NotificationColor, NotificationPriority};
use crate::utils::settings::SettingsJson;

pub const STATUS_LINE_TRUST_BLOCKED_NOTIFICATION_KEY: &str = "statusline-trust-blocked";

pub fn status_line_trust_blocked_notification(
    settings: &SettingsJson,
    workspace_trusted: bool,
) -> Option<Notification> {
    if workspace_trusted {
        return None;
    }
    if !settings
        .status_line
        .as_ref()
        .is_some_and(|status_line| status_line.is_command_type())
    {
        return None;
    }

    Some(
        Notification::text(
            STATUS_LINE_TRUST_BLOCKED_NOTIFICATION_KEY,
            "statusline skipped · restart to fix",
            NotificationPriority::Low,
        )
        .with_color(NotificationColor::Warning),
    )
}
