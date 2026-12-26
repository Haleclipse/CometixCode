//! Maps to: CC `hooks/notifs/usePluginInstallationStatus.tsx`: a notification
//! whenever marketplaces or plugins in `plugins.installationStatus` have
//! failed to install. The producer flattens the official JSX notification
//! into visible text, keeping its key, priority and copy.

use crate::context::notifications::{
    Notification, NotificationColor, NotificationPriority, NotificationSegment,
};

pub const PLUGIN_INSTALL_FAILED_KEY: &str = "plugin-install-failed";

/// Maps to: CC `usePluginInstallationStatus.tsx:62-73`, the notification.
pub fn plugin_install_failed_notification(
    failed_marketplaces_count: usize,
    failed_plugins_count: usize,
) -> Option<Notification> {
    let total_failed = failed_marketplaces_count + failed_plugins_count;
    if total_failed == 0 {
        return None;
    }

    let plugin_word = if total_failed == 1 {
        "plugin"
    } else {
        "plugins"
    };
    let heading = format!("{total_failed} {plugin_word} failed to install");
    let suffix = " · /plugin for details";
    Some(
        Notification::text(
            PLUGIN_INSTALL_FAILED_KEY,
            format!("{heading}{suffix}"),
            NotificationPriority::Medium,
        )
        .with_segments(vec![
            NotificationSegment::text(heading).with_color(NotificationColor::Error),
            NotificationSegment::text(suffix).with_dim(true),
        ]),
    )
}

/// Maps to: CC `usePluginInstallationStatus.tsx:10-80`
/// `usePluginInstallationStatus()`: one notification whenever the failed
/// marketplace or plugin counts change to something other than zero. The
/// status always exists here, so CC's "No installation status to monitor"
/// branch has nothing to report.
pub fn use_plugin_installation_status(hooks: &mut iocraft::prelude::Hooks) {
    use iocraft::prelude::UseEffect as _;
    let notifications = crate::context::notifications::use_notifications(hooks);
    let (failed_marketplaces_count, failed_plugins_count) =
        crate::state::app_state::use_app_state(hooks, |state| {
            let status = &state.plugins.installation_status;
            (
                status
                    .marketplaces
                    .iter()
                    .filter(|marketplace| marketplace.status == "failed")
                    .count(),
                status
                    .plugins
                    .iter()
                    .filter(|plugin| plugin.status == "failed")
                    .count(),
            )
        });
    hooks.use_effect(
        move || {
            if crate::bootstrap::state::get_is_remote_mode() {
                return;
            }
            let total_failed = failed_marketplaces_count + failed_plugins_count;
            if total_failed == 0 {
                return;
            }
            crate::utils::debug::log_for_debugging(&format!(
                "Plugin installation status: {failed_marketplaces_count} failed marketplaces, {failed_plugins_count} failed plugins"
            ));
            crate::utils::debug::log_for_debugging(&format!(
                "Adding notification for {total_failed} failed installations"
            ));
            let mut notifications = notifications;
            if let Some(notification) =
                plugin_install_failed_notification(failed_marketplaces_count, failed_plugins_count)
            {
                notifications.add_notification(notification);
            }
        },
        (failed_marketplaces_count, failed_plugins_count),
    );
}
