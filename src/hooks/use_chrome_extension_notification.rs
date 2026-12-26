//! Maps to: CC `hooks/useChromeExtensionNotification.tsx`: the startup
//! notification about Claude in Chrome — that it needs a claude.ai
//! subscription, that the extension was not found, or, when it is on by
//! default, that it is on.

use crate::context::notifications::{Notification, NotificationColor, NotificationPriority};

/// Maps to: CC `useChromeExtensionNotification.tsx:11-19` `getChromeFlag`:
/// `--chrome` or `--no-chrome` anywhere in `process.argv`.
fn get_chrome_flag() -> Option<bool> {
    if std::env::args().any(|arg| arg == "--chrome") {
        return Some(true);
    }
    if std::env::args().any(|arg| arg == "--no-chrome") {
        return Some(false);
    }
    None
}

/// Maps to: CC `useChromeExtensionNotification.tsx:21-66`
/// `useChromeExtensionNotification`.
pub fn use_chrome_extension_notification(hooks: &mut iocraft::prelude::Hooks) {
    super::notifs::use_startup_notification::use_startup_notification(hooks, || async {
        let chrome_flag = get_chrome_flag();
        if !crate::utils::claude_in_chrome::setup::should_enable_claude_in_chrome(chrome_flag) {
            return Vec::new();
        }

        // Claude in Chrome is only supported for claude.ai subscribers (unless
        // the build is internal)
        if !crate::utils::build_profile::has_internal_capability(
            crate::utils::build_profile::InternalCapability::Authentication,
        ) && !crate::utils::auth::is_claude_ai_subscriber()
        {
            return vec![
                Notification::text(
                    "chrome-requires-subscription",
                    "Claude in Chrome requires a claude.ai subscription",
                    NotificationPriority::Immediate,
                )
                .with_color(NotificationColor::Error)
                .with_timeout_ms(5000),
            ];
        }

        // A check that fails rejects the notification's promise, which is
        // logged.
        let check = crate::utils::claude_in_chrome::setup::is_chrome_extension_installed();
        let installed = match tokio::task::spawn_blocking(check).await {
            Ok(Ok(installed)) => installed,
            Ok(Err(error)) => {
                crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
                return Vec::new();
            }
            Err(error) => {
                crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
                return Vec::new();
            }
        };
        if !installed && !crate::utils::env_utils::is_running_on_homespace() {
            // Skip notification on Homespace since Chrome setup requires different steps (see go/hsproxy)
            return vec![
                Notification::text(
                    "chrome-extension-not-detected",
                    "Chrome extension not detected · https://claude.ai/chrome to install",
                    NotificationPriority::Immediate,
                )
                .with_color(NotificationColor::Warning)
                .with_timeout_ms(3000),
            ];
        }
        if chrome_flag.is_none() {
            // Show low priority notification only when Chrome is enabled by default
            // (not explicitly enabled with --chrome or disabled with --no-chrome)
            return vec![Notification::text(
                "claude-in-chrome-default-enabled",
                "Claude in Chrome enabled · /chrome",
                NotificationPriority::Low,
            )];
        }
        Vec::new()
    });
}
