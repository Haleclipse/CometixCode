//! Maps to: CC `hooks/notifs/useIDEStatusIndicator.tsx`.

use crate::context::notifications::{
    Notification, NotificationColor, NotificationPriority, NotificationSegment,
    NotificationsWriter, use_notifications,
};
use crate::hooks::use_ide_connection_status::{
    IdeConnectionResult, IdeStatus, use_ide_connection_status,
};
use crate::services::mcp::types::McpServerConnection;
use crate::utils::ide::{IDEExtensionInstallationStatus, is_jetbrains_ide, is_supported_terminal};
use crate::utils::process_env::JsTruthy as _;
use iocraft::prelude::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_IDE_HINT_SHOW_COUNT: u32 = 5;
const HINT_DELAY: std::time::Duration = std::time::Duration::from_millis(3000);

/// Maps to: CC `useIDEStatusIndicator` (`:24-159`), its four effects in order:
/// the `/ide` hint for a terminal outside the editors, and the notices about
/// an IDE that is disconnected, a plugin or an extension that is missing.
///
/// CC's `ideSelection` splits the connected state in two, which no effect
/// tells apart, so it is not taken here.
pub fn use_ide_status_indicator(
    hooks: &mut Hooks,
    mcp_clients: &[McpServerConnection],
    ide_installation_status: Option<&IDEExtensionInstallationStatus>,
) {
    let notifications = use_notifications(hooks);
    let IdeConnectionResult {
        status: ide_status,
        ide_name,
    } = use_ide_connection_status(mcp_clients);
    // CC `hasShownHintRef`.
    let has_shown_hint: Arc<AtomicBool> = hooks.use_const(Default::default);

    let is_connected = ide_status == Some(IdeStatus::Connected);
    let is_jetbrains = ide_installation_status
        .is_some_and(|installation| is_jetbrains_ide(installation.ide_type.as_deref()));
    let has_install_error = ide_installation_status
        .is_some_and(|installation| installation.error.as_deref().truthy().is_some());
    let show_ide_install_error = has_install_error && !is_jetbrains && !is_connected;
    let show_jetbrains_info = is_jetbrains && !is_connected;

    // The first effect's `setTimeout`: `true` starts one, in place of the one
    // before, and `false` only clears that.
    let hint_timer = hooks.use_const(|| Arc::new(async_channel::unbounded::<bool>()));
    hooks.use_future(run_hint_timer(
        hint_timer.1.clone(),
        Arc::clone(&has_shown_hint),
        notifications.clone(),
    ));
    hooks.use_effect(
        {
            let mut notifications = notifications.clone();
            move || {
                if crate::bootstrap::state::get_is_remote_mode() {
                    return;
                }
                if is_supported_terminal() || ide_status.is_some() || show_jetbrains_info {
                    let _ = hint_timer.0.try_send(false);
                    notifications.remove_notification("ide-status-hint");
                    return;
                }
                let has_shown_enough = has_shown_hint.load(Ordering::Relaxed)
                    || crate::utils::config::load_global_config()
                        .ide_hint_shown_count
                        .unwrap_or(0)
                        >= MAX_IDE_HINT_SHOW_COUNT;
                let _ = hint_timer.0.try_send(!has_shown_enough);
            }
        },
        (ide_status, show_jetbrains_info),
    );

    hooks.use_effect(
        {
            let mut notifications = notifications.clone();
            let ide_name = ide_name.clone();
            move || {
                if crate::bootstrap::state::get_is_remote_mode() {
                    return;
                }
                match ide_name.truthy() {
                    Some(ide_name)
                        if ide_status == Some(IdeStatus::Disconnected)
                            && !show_ide_install_error
                            && !show_jetbrains_info =>
                    {
                        notifications.add_notification(
                            Notification::text(
                                "ide-status-disconnected",
                                format!("{ide_name} disconnected"),
                                NotificationPriority::Medium,
                            )
                            .with_color(NotificationColor::Error),
                        );
                    }
                    _ => notifications.remove_notification("ide-status-disconnected"),
                }
            }
        },
        (
            ide_status,
            ide_name,
            show_ide_install_error,
            show_jetbrains_info,
        ),
    );

    hooks.use_effect(
        {
            let mut notifications = notifications.clone();
            move || {
                if crate::bootstrap::state::get_is_remote_mode() {
                    return;
                }
                if !show_jetbrains_info {
                    notifications.remove_notification("ide-status-jetbrains-disconnected");
                    return;
                }
                notifications.add_notification(Notification::text(
                    "ide-status-jetbrains-disconnected",
                    "IDE plugin not connected · /status for info",
                    NotificationPriority::Medium,
                ));
            }
        },
        show_jetbrains_info,
    );

    hooks.use_effect(
        {
            let mut notifications = notifications;
            move || {
                if crate::bootstrap::state::get_is_remote_mode() {
                    return;
                }
                if !show_ide_install_error {
                    notifications.remove_notification("ide-status-install-error");
                    return;
                }
                notifications.add_notification(
                    Notification::text(
                        "ide-status-install-error",
                        "IDE extension install failed (see /status for info)",
                        NotificationPriority::Medium,
                    )
                    .with_color(NotificationColor::Error),
                );
            }
        },
        show_ide_install_error,
    );
}

/// CC `:68-101`: the timer of the first effect ("Wait a bit to let auto-connect
/// happen first, avoiding brief hint flash") and its callback, which, once
/// started, is not taken back.
async fn run_hint_timer(
    timer: async_channel::Receiver<bool>,
    has_shown_hint: Arc<AtomicBool>,
    mut notifications: NotificationsWriter,
) {
    let mut is_set = false;
    loop {
        tokio::select! {
            biased;
            next = timer.recv() => match next {
                Ok(next) => {
                    is_set = next;
                    continue;
                }
                Err(_) => return,
            },
            () = futures_timer::Delay::new(HINT_DELAY), if is_set => is_set = false,
        }
        let ides = crate::utils::process_runtime::run_to_end(crate::utils::ide::detect_ides(true));
        let ide_name = ides
            .await
            .ok()
            .and_then(|ides| ides.into_iter().next())
            .and_then(|ide| Some(ide.name).truthy());
        let Some(ide_name) = ide_name else {
            continue;
        };
        if has_shown_hint.swap(true, Ordering::Relaxed) {
            continue;
        }
        let _ = crate::utils::config::save_global_config(|current| {
            current.ide_hint_shown_count = Some(current.ide_hint_shown_count.unwrap_or(0) + 1);
        });
        // A segment without a color takes that of `dimColor`.
        notifications.add_notification(
            Notification::text(
                "ide-status-hint",
                format!("/ide for {ide_name}"),
                NotificationPriority::Low,
            )
            .with_segments(vec![
                NotificationSegment::text("/ide for "),
                NotificationSegment::text(ide_name).with_color(NotificationColor::Ide),
            ]),
        );
    }
}
