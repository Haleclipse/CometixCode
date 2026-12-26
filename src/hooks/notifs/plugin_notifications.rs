//! Maps to: CC `hooks/notifs/usePluginAutoupdateNotification.tsx` and
//! `hooks/notifs/usePluginInstallationStatus.tsx`.
//!
//! The two hooks read `plugins.installationStatus` and the background
//! autoupdate's callback; the producers flatten the official JSX
//! notifications into visible text while preserving keys, priorities,
//! timeouts, and copy.

use crate::context::notifications::{
    Notification, NotificationColor, NotificationPriority, NotificationSegment,
};

pub const PLUGIN_AUTOUPDATE_RESTART_KEY: &str = "plugin-autoupdate-restart";
pub const PLUGIN_AUTOUPDATE_RESTART_TIMEOUT_MS: u64 = 10_000;
pub const PLUGIN_INSTALL_FAILED_KEY: &str = "plugin-install-failed";

pub fn plugin_autoupdate_notification(
    updated_plugin_ids: &[impl AsRef<str>],
) -> Option<Notification> {
    if updated_plugin_ids.is_empty() {
        return None;
    }

    let plugin_names = updated_plugin_ids
        .iter()
        .map(|id| plugin_display_name(id.as_ref()))
        .collect::<Vec<_>>();
    let display_names = if plugin_names.len() <= 2 {
        plugin_names.join(" and ")
    } else {
        format!("{} plugins", plugin_names.len())
    };
    let subject = if plugin_names.len() == 1 {
        "Plugin"
    } else {
        "Plugins"
    };

    let heading = format!("{subject} updated: {display_names}");
    let suffix = " · Run /reload-plugins to apply";
    Some(
        Notification::text(
            PLUGIN_AUTOUPDATE_RESTART_KEY,
            format!("{heading}{suffix}"),
            NotificationPriority::Low,
        )
        .with_segments(vec![
            NotificationSegment::text(heading).with_color(NotificationColor::Success),
            NotificationSegment::text(suffix).with_dim(true),
        ])
        .with_timeout_ms(PLUGIN_AUTOUPDATE_RESTART_TIMEOUT_MS),
    )
}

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

fn plugin_display_name(plugin_id: &str) -> String {
    match plugin_id.find('@') {
        Some(index) if index > 0 => plugin_id[..index].to_string(),
        _ => plugin_id.to_string(),
    }
}

/// Maps to: CC `usePluginInstallationStatus()`: one notification whenever
/// the failed marketplace or plugin counts in
/// `plugins.installationStatus` change to something other than zero. The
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

/// Maps to: CC `usePluginAutoupdateNotification()`: registers for the
/// background autoupdate's result and shows the `/reload-plugins` notice.
///
/// iocraft effects have no cleanup, so CC's unsubscribe on unmount is not
/// run: the registration lasts the REPL's session, and once the REPL is gone
/// its callback's State write does nothing.
pub fn use_plugin_autoupdate_notification(hooks: &mut iocraft::prelude::Hooks) {
    use iocraft::prelude::{UseEffect as _, UseState as _};
    let notifications = crate::context::notifications::use_notifications(hooks);
    let updated_plugins = hooks.use_state(Vec::<String>::new);

    // Register for autoupdate notifications.
    hooks.use_effect(
        move || {
            if crate::bootstrap::state::get_is_remote_mode() {
                return;
            }
            let _unsubscribe = crate::utils::plugins::plugin_autoupdate::on_plugins_auto_updated(
                std::sync::Arc::new(move |plugins: Vec<String>| {
                    crate::utils::debug::log_for_debugging(&format!(
                        "Plugin autoupdate notification: {} plugin(s) updated",
                        plugins.len()
                    ));
                    let mut updated_plugins = updated_plugins;
                    updated_plugins.set(plugins);
                }),
            );
        },
        (),
    );

    // Show the notification when plugins are updated.
    let plugins = updated_plugins.read().clone();
    hooks.use_effect(
        {
            let plugins = plugins.clone();
            move || {
                if crate::bootstrap::state::get_is_remote_mode() {
                    return;
                }
                let Some(notification) = plugin_autoupdate_notification(&plugins) else {
                    return;
                };
                let mut notifications = notifications;
                notifications.add_notification(notification);
                crate::utils::debug::log_for_debugging(&format!(
                    "Showing plugin autoupdate notification for: {}",
                    plugins
                        .iter()
                        .map(|id| plugin_display_name(id))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        },
        plugins,
    );
}
