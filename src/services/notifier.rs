//! Maps to: CC `services/notifier.ts`: a desktop notification runs the
//! user's `Notification` hooks, then writes the terminal's own notification
//! sequence for the configured channel.

use crate::services::analytics::log_event;
use iocraft::prelude::TerminalNotificationHandle;

/// Maps to: CC `NotificationOptions` (`:12-16`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationOptions {
    pub message: String,
    pub title: Option<String>,
    pub notification_type: &'static str,
}

/// Maps to: CC `sendNotification` (`:18-36`).
pub async fn send_notification(notif: NotificationOptions, terminal: TerminalNotificationHandle) {
    let channel = crate::utils::config::load_global_config()
        .preferred_notif_channel
        .unwrap_or_else(|| "auto".to_string());

    // `executeNotificationHooks` passes no `getAppState` (`utils/hooks.ts:
    // 3587-3591`), so the session's own hooks are not among these (`:1541`).
    let hooks_config = crate::services::hooks::load_hooks_config().config;
    crate::services::hooks::lifecycle::execute_notification_hooks(
        &hooks_config,
        &notif.message,
        notif.notification_type,
        notif.title.as_deref(),
        Vec::new(),
    )
    .await;

    let method_used = send_to_channel(&channel, &notif, &terminal);

    log_event(
        "tengu_notification_method_used",
        serde_json::json!({
            "configured_channel": channel,
            "method_used": method_used,
            "term": crate::utils::env::get().terminal,
        }),
    );
}

/// CC `void sendNotification(notif, terminal)`, as every caller writes it:
/// the send goes on on the process runtime, whatever becomes of the component
/// that asked for it (PORTING A3), under the caller's async context (A5).
pub fn spawn_send_notification(notif: NotificationOptions, terminal: TerminalNotificationHandle) {
    // A test build only records the request: it runs none of the host's hooks.
    #[cfg(test)]
    {
        let _ = terminal;
        SENT_FOR_TEST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(notif);
    }
    #[cfg(not(test))]
    {
        let send = crate::utils::process_runtime::AsyncContextSnapshot::capture()
            .scope(send_notification(notif, terminal));
        match crate::utils::process_runtime::runtime_handle_for_detached_work() {
            Some(runtime) => {
                runtime.spawn(send);
            }
            None => {
                std::thread::spawn(move || crate::services::hooks::block_on_hook_future(send));
            }
        }
    }
}

/// The notifications a test build would have sent, in order.
#[cfg(test)]
static SENT_FOR_TEST: std::sync::Mutex<Vec<NotificationOptions>> =
    std::sync::Mutex::new(Vec::new());

/// CC `DEFAULT_TITLE` (`:38`).
/// @cometix offset: the product's own name, as the logo and `/help` show it.
const DEFAULT_TITLE: &str = "Cometix Code";

/// Maps to: CC `sendToChannel` (`:40-75`), its `'error'` result aside: a
/// terminal write reports no failure here.
fn send_to_channel(
    channel: &str,
    opts: &NotificationOptions,
    terminal: &TerminalNotificationHandle,
) -> &'static str {
    use crate::utils::process_env::JsTruthy;
    let title = opts.title.clone().truthy();
    let title_or_default = title.as_deref().unwrap_or(DEFAULT_TITLE);

    match channel {
        "auto" => send_auto(opts, terminal),
        "iterm2" => {
            terminal.notify_iterm2(&opts.message, title.as_deref());
            "iterm2"
        }
        "iterm2_with_bell" => {
            terminal.notify_iterm2(&opts.message, title.as_deref());
            terminal.notify_bell();
            "iterm2_with_bell"
        }
        "kitty" => {
            terminal.notify_kitty(&opts.message, title_or_default, generate_kitty_id());
            "kitty"
        }
        "ghostty" => {
            terminal.notify_ghostty(&opts.message, title_or_default);
            "ghostty"
        }
        "terminal_bell" => {
            terminal.notify_bell();
            "terminal_bell"
        }
        "notifications_disabled" => "disabled",
        _ => "none",
    }
}

/// Maps to: CC `sendAuto` (`:77-104`).
fn send_auto(opts: &NotificationOptions, terminal: &TerminalNotificationHandle) -> &'static str {
    use crate::utils::process_env::JsTruthy;
    let title = opts.title.clone().truthy();
    let title_or_default = title.as_deref().unwrap_or(DEFAULT_TITLE);

    match crate::utils::env::get().terminal.as_deref() {
        Some("Apple_Terminal") => {
            if is_apple_terminal_bell_disabled() {
                terminal.notify_bell();
                return "terminal_bell";
            }
            "no_method_available"
        }
        Some("iTerm.app") => {
            terminal.notify_iterm2(&opts.message, title.as_deref());
            "iterm2"
        }
        Some("kitty") => {
            terminal.notify_kitty(&opts.message, title_or_default, generate_kitty_id());
            "kitty"
        }
        Some("ghostty") => {
            terminal.notify_ghostty(&opts.message, title_or_default);
            "ghostty"
        }
        _ => "no_method_available",
    }
}

/// Maps to: CC `generateKittyId` (`:106-108`).
fn generate_kitty_id() -> u32 {
    (crate::utils::auth::math_random() * 10_000.0) as u32
}

/// Maps to: CC `isAppleTerminalBellDisabled` (`:110-156`).
///
/// Seam: CC asks `osascript` for the profile of Terminal's front window and
/// reads that profile's `Bell` out of `defaults export com.apple.Terminal -`
/// with the `plist` package, which the port does not depend on. This answers
/// `false`, as CC does when any of those steps fails: `auto` then sends
/// nothing in Terminal.app, where CC rings the bell of a profile whose
/// audible bell is off.
fn is_apple_terminal_bell_disabled() -> bool {
    false
}
