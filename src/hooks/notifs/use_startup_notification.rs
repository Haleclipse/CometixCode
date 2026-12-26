//! Maps to: CC `hooks/notifs/useStartupNotification.ts`: fires notifications
//! once on mount, with the remote-mode gate and the once-per-session guard
//! the notification hooks share.

use crate::context::notifications::Notification;
use futures::FutureExt as _;
use iocraft::prelude::{UseEffect as _, UseRef as _};

/// Maps to: CC `useStartupNotification.ts:19-41` `useStartupNotification(compute)`:
/// runs `compute` once on the first effect, unless in remote mode, and adds
/// the notifications it yields (CC's `null`, one, or an array is an empty,
/// one-item or longer `Vec`). The computation runs on the process runtime,
/// where CC's `void Promise` chain runs on the event loop; only the first
/// render's `compute` is used, as CC's effect runs once. A panic in it is
/// logged, as CC's `.catch(logError)` logs a rejection.
pub fn use_startup_notification<F, Fut>(hooks: &mut iocraft::prelude::Hooks, compute: F)
where
    F: FnOnce() -> Fut + Send + Unpin + 'static,
    Fut: std::future::Future<Output = Vec<Notification>> + Send + 'static,
{
    let notifications = crate::context::notifications::use_notifications(hooks);
    let mut has_run = hooks.use_ref(|| false);
    hooks.use_effect(
        move || {
            if crate::bootstrap::state::get_is_remote_mode() || has_run.get() {
                return;
            }
            has_run.set(true);
            let Some(runtime) = crate::utils::process_runtime::runtime_handle_for_detached_work()
            else {
                crate::utils::log::log_error(crate::utils::log::LogError::new(
                    "Process runtime unavailable for a startup notification".to_string(),
                ));
                return;
            };
            let mut notifications = notifications;
            runtime.spawn(async move {
                match std::panic::AssertUnwindSafe(compute()).catch_unwind().await {
                    Ok(result) => {
                        for notification in result {
                            notifications.add_notification(notification);
                        }
                    }
                    Err(panic) => {
                        let message = panic
                            .downcast_ref::<&str>()
                            .map(|message| (*message).to_string())
                            .or_else(|| panic.downcast_ref::<String>().cloned())
                            .unwrap_or_else(|| "startup notification panicked".to_string());
                        crate::utils::log::log_error(crate::utils::log::LogError::new(message));
                    }
                }
            });
        },
        (),
    );
}
