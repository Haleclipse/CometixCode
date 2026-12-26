//! Maps to: CC `hooks/notifs/usePluginAutoupdateNotification.tsx`: tells the
//! user to run `/reload-plugins` once the background autoupdate has updated
//! plugins. The producer flattens the official JSX notification into visible
//! text, keeping its key, priority, timeout and copy.
//!
//! The autoupdate calls back from the process runtime, so the callback only
//! sends; the component's future sets the State (Contract C). The
//! registration is held by a `use_state` RAII guard whose `Drop` is CC's
//! effect cleanup (`return unsubscribe`), as in `use_settings_change.rs`.

use crate::context::notifications::{
    Notification, NotificationColor, NotificationPriority, NotificationSegment,
};
use iocraft::prelude::{UseConst as _, UseEffect as _, UseFuture as _, UseState as _};
use std::sync::Arc;

pub const PLUGIN_AUTOUPDATE_RESTART_KEY: &str = "plugin-autoupdate-restart";
pub const PLUGIN_AUTOUPDATE_RESTART_TIMEOUT_MS: u64 = 10_000;

/// Maps to: CC `usePluginAutoupdateNotification.tsx:38-60`, the notification.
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

/// Maps to: CC `usePluginAutoupdateNotification.tsx:38-41`: the name before
/// `@`.
fn plugin_display_name(plugin_id: &str) -> String {
    match plugin_id.find('@') {
        Some(index) if index > 0 => plugin_id[..index].to_string(),
        _ => plugin_id.to_string(),
    }
}

/// The `onPluginsAutoUpdated` registration for one mount; dropping it
/// unsubscribes. Empty in remote mode, where CC registers nothing.
struct AutoUpdateSubscription(Option<Box<dyn FnOnce() + Send + Sync>>);

impl Drop for AutoUpdateSubscription {
    fn drop(&mut self) {
        if let Some(unsubscribe) = self.0.take() {
            unsubscribe();
        }
    }
}

/// Maps to: CC `usePluginAutoupdateNotification.tsx:13-67`
/// `usePluginAutoupdateNotification()`.
pub fn use_plugin_autoupdate_notification(hooks: &mut iocraft::prelude::Hooks) {
    let notifications = crate::context::notifications::use_notifications(hooks);
    let updated_plugins = hooks.use_state(Vec::<String>::new);
    let deliveries = hooks.use_const(|| Arc::new(async_channel::unbounded::<Vec<String>>()));
    hooks.use_future({
        let receiver = deliveries.1.clone();
        let mut updated_plugins = updated_plugins;
        async move {
            while let Ok(plugins) = receiver.recv().await {
                updated_plugins.set(plugins);
            }
        }
    });

    // CC `:18-28`: register for autoupdate notifications once, on mount.
    hooks.use_state(|| {
        if crate::bootstrap::state::get_is_remote_mode() {
            return AutoUpdateSubscription(None);
        }
        let sender = deliveries.0.clone();
        let unsubscribe = crate::utils::plugins::plugin_autoupdate::on_plugins_auto_updated(
            Arc::new(move |plugins: Vec<String>| {
                crate::utils::debug::log_for_debugging(&format!(
                    "Plugin autoupdate notification: {} plugin(s) updated",
                    plugins.len()
                ));
                let _ = sender.try_send(plugins);
            }),
        );
        AutoUpdateSubscription(Some(Box::new(unsubscribe)))
    });

    // CC `:31-66`: show the notification when plugins are updated.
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
