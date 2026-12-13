//! Maps to: CC `hooks/notifs/useFastModeNotification.tsx`.
//!
//! These helpers model official notification payloads for fast-mode runtime
//! events while leaving the live event sources and settings writes out of the
//! main-screen-safe Cometix path.

use crate::context::notifications::{Notification, NotificationColor, NotificationPriority};

pub const FAST_MODE_COOLDOWN_STARTED_KEY: &str = "fast-mode-cooldown-started";
pub const FAST_MODE_COOLDOWN_EXPIRED_KEY: &str = "fast-mode-cooldown-expired";
pub const FAST_MODE_ORG_CHANGED_KEY: &str = "fast-mode-org-changed";
pub const FAST_MODE_OVERAGE_REJECTED_KEY: &str = "fast-mode-overage-rejected";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FastModeCooldownReason {
    Overloaded,
    RateLimit,
}

pub fn format_duration_hide_trailing_zeros(ms: i64) -> String {
    if ms < 60_000 {
        if ms == 0 {
            return "0s".to_string();
        }
        if ms < 1 {
            return "0.0s".to_string();
        }
        return format!("{}s", ms / 1000);
    }

    let mut days = ms / 86_400_000;
    let mut hours = (ms % 86_400_000) / 3_600_000;
    let mut minutes = (ms % 3_600_000) / 60_000;
    let mut seconds = ((ms % 60_000) + 500) / 1000;

    if seconds == 60 {
        seconds = 0;
        minutes += 1;
    }
    if minutes == 60 {
        minutes = 0;
        hours += 1;
    }
    if hours == 24 {
        hours = 0;
        days += 1;
    }

    if days > 0 {
        if hours == 0 && minutes == 0 {
            return format!("{days}d");
        }
        if minutes == 0 {
            return format!("{days}d {hours}h");
        }
        return format!("{days}d {hours}h {minutes}m");
    }
    if hours > 0 {
        if minutes == 0 && seconds == 0 {
            return format!("{hours}h");
        }
        if seconds == 0 {
            return format!("{hours}h {minutes}m");
        }
        return format!("{hours}h {minutes}m {seconds}s");
    }
    if minutes > 0 {
        if seconds == 0 {
            return format!("{minutes}m");
        }
        return format!("{minutes}m {seconds}s");
    }
    format!("{seconds}s")
}

pub fn fast_mode_cooldown_message(reason: FastModeCooldownReason, reset_in: &str) -> String {
    match reason {
        FastModeCooldownReason::Overloaded => {
            format!("Fast mode overloaded and is temporarily unavailable · resets in {reset_in}")
        }
        FastModeCooldownReason::RateLimit => {
            format!("Fast limit reached and temporarily disabled · resets in {reset_in}")
        }
    }
}

pub fn fast_mode_cooldown_started_notification(
    reason: FastModeCooldownReason,
    reset_in_ms: i64,
) -> Notification {
    Notification::text(
        FAST_MODE_COOLDOWN_STARTED_KEY,
        fast_mode_cooldown_message(reason, &format_duration_hide_trailing_zeros(reset_in_ms)),
        NotificationPriority::Immediate,
    )
    .with_color(NotificationColor::Warning)
    .with_invalidates([FAST_MODE_COOLDOWN_EXPIRED_KEY.to_string()])
}

pub fn fast_mode_cooldown_expired_notification() -> Notification {
    Notification::text(
        FAST_MODE_COOLDOWN_EXPIRED_KEY,
        "Fast limit reset · now using fast mode",
        NotificationPriority::Immediate,
    )
    .with_color(NotificationColor::FastMode)
    .with_invalidates([FAST_MODE_COOLDOWN_STARTED_KEY.to_string()])
}

pub fn fast_mode_org_changed_notification(
    org_enabled: bool,
    currently_using_fast_mode: bool,
) -> Option<Notification> {
    if org_enabled {
        return Some(
            Notification::text(
                FAST_MODE_ORG_CHANGED_KEY,
                "Fast mode is now available · /fast to turn on",
                NotificationPriority::Immediate,
            )
            .with_color(NotificationColor::FastMode),
        );
    }

    if !currently_using_fast_mode {
        return None;
    }

    Some(
        Notification::text(
            FAST_MODE_ORG_CHANGED_KEY,
            "Fast mode has been disabled by your organization",
            NotificationPriority::Immediate,
        )
        .with_color(NotificationColor::Warning),
    )
}

pub fn fast_mode_overage_rejected_notification(message: impl Into<String>) -> Notification {
    Notification::text(
        FAST_MODE_OVERAGE_REJECTED_KEY,
        message.into(),
        NotificationPriority::Immediate,
    )
    .with_color(NotificationColor::Warning)
}
