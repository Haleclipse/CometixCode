//! Maps to: CC `hooks/notifs/useRateLimitWarningNotification.tsx`.
//!
//! Cometix keeps the limit-fetching/auth pieces out of this file. Callers pass
//! already-computed strings from a read-only status seam; this module preserves
//! the official notification payloads and duplicate suppression rules.

use crate::context::notifications::{
    Notification, NotificationColor, NotificationPriority, NotificationSegment,
};

pub const RATE_LIMIT_WARNING_NOTIFICATION_KEY: &str = "rate-limit-warning";
pub const LIMIT_REACHED_NOTIFICATION_KEY: &str = "limit-reached";

pub fn rate_limit_warning_notification(
    rate_limit_warning: Option<&str>,
    shown_warning: Option<&str>,
) -> Option<Notification> {
    let warning = rate_limit_warning?;
    if Some(warning) == shown_warning {
        return None;
    }

    Some(
        Notification::text(
            RATE_LIMIT_WARNING_NOTIFICATION_KEY,
            warning,
            NotificationPriority::High,
        )
        .with_segments(vec![
            NotificationSegment::text(warning).with_color(NotificationColor::Warning),
        ]),
    )
}

pub fn overage_mode_notification(
    is_using_overage: bool,
    has_shown_overage_notification: bool,
    is_team_or_enterprise: bool,
    has_billing_access: bool,
    using_overage_text: impl Into<String>,
) -> Option<Notification> {
    if !is_using_overage || has_shown_overage_notification {
        return None;
    }
    if is_team_or_enterprise && !has_billing_access {
        return None;
    }

    Some(Notification::text(
        LIMIT_REACHED_NOTIFICATION_KEY,
        using_overage_text,
        NotificationPriority::Immediate,
    ))
}
