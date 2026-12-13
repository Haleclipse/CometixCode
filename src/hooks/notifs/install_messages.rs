//! Maps to: CC `hooks/notifs/useInstallMessages.tsx`.
//!
//! Cometix keeps native installer checks out of the main-screen path. This file
//! only maps already-known setup messages to runtime notifications, preserving
//! official keys, priority rules, colors, and visible text without probing the
//! installation or mutating files.

use crate::context::notifications::{Notification, NotificationColor, NotificationPriority};

pub const INSTALL_MESSAGE_KEY_PREFIX: &str = "install-message";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallMessageType {
    Path,
    Alias,
    Info,
    Error,
}

impl InstallMessageType {
    pub fn as_official_str(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Alias => "alias",
            Self::Info => "info",
            Self::Error => "error",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallMessage {
    pub message: String,
    pub user_action_required: bool,
    pub message_type: InstallMessageType,
}

impl InstallMessage {
    pub fn new(
        message: impl Into<String>,
        user_action_required: bool,
        message_type: InstallMessageType,
    ) -> Self {
        Self {
            message: message.into(),
            user_action_required,
            message_type,
        }
    }
}

pub fn install_message_notifications(messages: &[InstallMessage]) -> Vec<Notification> {
    messages
        .iter()
        .enumerate()
        .map(|(index, message)| install_message_notification(index, message))
        .collect()
}

pub fn install_message_notification(index: usize, message: &InstallMessage) -> Notification {
    let priority =
        if message.message_type == InstallMessageType::Error || message.user_action_required {
            NotificationPriority::High
        } else if matches!(
            message.message_type,
            InstallMessageType::Path | InstallMessageType::Alias
        ) {
            NotificationPriority::Medium
        } else {
            NotificationPriority::Low
        };
    let color = if message.message_type == InstallMessageType::Error {
        NotificationColor::Error
    } else {
        NotificationColor::Warning
    };

    Notification::text(
        format!(
            "{INSTALL_MESSAGE_KEY_PREFIX}-{index}-{}",
            message.message_type.as_official_str()
        ),
        message.message.clone(),
        priority,
    )
    .with_color(color)
}
