//! Maps to: CC `hooks/useOfficialMarketplaceNotification.tsx`: runs the
//! official marketplace auto-install once at startup and reports success or
//! failure in the REPL's notification area.

use crate::context::notifications::{Notification, NotificationColor, NotificationPriority};
use crate::utils::debug::log_for_debugging;

/// Maps to: CC `useOfficialMarketplaceNotification.tsx:12-67`
/// `useOfficialMarketplaceNotification()`.
pub fn use_official_marketplace_notification(hooks: &mut iocraft::prelude::Hooks) {
    super::notifs::use_startup_notification::use_startup_notification(hooks, || async {
        let result =
            crate::utils::plugins::official_marketplace_startup_check::check_and_install_official_marketplace()
                .await;
        let mut notifs = Vec::new();

        // Check for config save failure first - this is critical.
        if result.config_save_failed {
            log_for_debugging("Showing marketplace config save failure notification");
            notifs.push(
                Notification::text(
                    "marketplace-config-save-failed",
                    "Failed to save marketplace retry info · Check ~/.claude.json permissions",
                    NotificationPriority::Immediate,
                )
                .with_color(NotificationColor::Error)
                .with_timeout_ms(10_000),
            );
        }

        if result.installed {
            log_for_debugging("Showing marketplace installation success notification");
            notifs.push(
                Notification::text(
                    "marketplace-installed",
                    "✓ Anthropic marketplace installed · /plugin to see available plugins",
                    NotificationPriority::Immediate,
                )
                .with_color(NotificationColor::Success)
                .with_timeout_ms(7_000),
            );
        } else if result.skipped && result.reason.as_deref() == Some("unknown") {
            log_for_debugging("Showing marketplace installation failure notification");
            notifs.push(
                Notification::text(
                    "marketplace-install-failed",
                    "Failed to install Anthropic marketplace · Will retry on next startup",
                    NotificationPriority::Immediate,
                )
                .with_color(NotificationColor::Warning)
                .with_timeout_ms(8_000),
            );
        }
        // No notification for already_installed (the user has it),
        // policy_blocked (enterprise policy, don't nag), already_attempted
        // (handled by the retry logic), or git_unavailable (retried silently
        // on backoff).
        notifs
    });
}
