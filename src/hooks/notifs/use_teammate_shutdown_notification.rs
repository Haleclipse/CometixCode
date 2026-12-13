//! Maps to: CC `hooks/notifs/useTeammateShutdownNotification.ts`.
//!
//! Folded notifications as in-process teammates spawn and shut down: "3
//! agents spawned", "2 agents shut down".

use crate::context::notifications::{
    Notification, NotificationFold, NotificationPriority, count_prefix_text,
};
use iocraft::prelude::*;
use std::collections::HashSet;

/// Maps to: CC `useTeammateShutdownNotification.ts:27,44` `timeoutMs: 5000`.
const TEAMMATE_LIFECYCLE_TIMEOUT_MS: u64 = 5_000;

fn count_prefix_fold(singular: &str, plural: &str) -> NotificationFold {
    NotificationFold::CountPrefix {
        singular: singular.to_string(),
        plural: plural.to_string(),
    }
}

/// Maps to: CC `useTeammateShutdownNotification.ts:22-30` `makeSpawnNotif`.
pub fn teammate_spawn_notification(count: u32) -> Notification {
    Notification::text(
        "teammate-spawn",
        count_prefix_text(count, "agent spawned", "agents spawned"),
        NotificationPriority::Low,
    )
    .with_timeout_ms(TEAMMATE_LIFECYCLE_TIMEOUT_MS)
    .with_fold(count_prefix_fold("agent spawned", "agents spawned"))
}

/// Maps to: CC `useTeammateShutdownNotification.ts:39-47` `makeShutdownNotif`.
pub fn teammate_shutdown_notification(count: u32) -> Notification {
    Notification::text(
        "teammate-shutdown",
        count_prefix_text(count, "agent shut down", "agents shut down"),
        NotificationPriority::Low,
    )
    .with_timeout_ms(TEAMMATE_LIFECYCLE_TIMEOUT_MS)
    .with_fold(count_prefix_fold("agent shut down", "agents shut down"))
}

/// Maps to: CC `useTeammateShutdownNotification.ts:54-78`
/// `useTeammateLifecycleNotification()`: once per teammate task, a spawn
/// notification when it is first seen running and a shutdown one when it is
/// first seen completed; nothing in remote mode.
///
/// CC subscribes to the whole task map; the effect reads only the in-process
/// teammates' ids and statuses, so this subscribes to those — the REPL does
/// not re-render for other task writes, and the effect runs when they change.
pub fn use_teammate_lifecycle_notification(hooks: &mut Hooks) {
    let teammates = crate::state::app_state::use_app_state(hooks, |state| {
        state
            .tasks
            .iter()
            .filter_map(|(id, task)| {
                crate::tasks::in_process_teammate_task::is_in_process_teammate_task(task)
                    .map(|teammate| (id.clone(), teammate.status.clone()))
            })
            .collect::<Vec<_>>()
    });
    let notifications = crate::context::notifications::use_notifications(hooks);
    let seen_running = hooks.use_ref(HashSet::<String>::new);
    let seen_completed = hooks.use_ref(HashSet::<String>::new);
    hooks.use_effect(
        {
            let teammates = teammates.clone();
            move || {
                if crate::bootstrap::state::get_is_remote_mode() {
                    return;
                }
                let (mut seen_running, mut seen_completed, mut notifications) =
                    (seen_running, seen_completed, notifications);
                for (id, status) in &teammates {
                    if status == "running" && seen_running.write().insert(id.clone()) {
                        notifications.add_notification(teammate_spawn_notification(1));
                    }
                    if status == "completed" && seen_completed.write().insert(id.clone()) {
                        notifications.add_notification(teammate_shutdown_notification(1));
                    }
                }
            }
        },
        teammates,
    );
}
