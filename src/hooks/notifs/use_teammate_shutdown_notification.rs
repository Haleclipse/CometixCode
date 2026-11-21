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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::notifications::NotificationsState;
    use futures::StreamExt;
    use std::sync::Arc;

    #[test]
    fn teammate_lifecycle_notifications_match_official_text_and_timeout() {
        let spawn = teammate_spawn_notification(1);
        let shutdown = teammate_shutdown_notification(2);

        assert_eq!(spawn.key, "teammate-spawn");
        assert_eq!(spawn.text, "1 agent spawned");
        assert_eq!(spawn.priority, NotificationPriority::Low);
        assert_eq!(spawn.timeout_ms, Some(5_000));
        assert!(spawn.fold.is_some());

        assert_eq!(shutdown.key, "teammate-shutdown");
        assert_eq!(shutdown.text, "2 agents shut down");
        assert_eq!(shutdown.priority, NotificationPriority::Low);
        assert_eq!(shutdown.timeout_ms, Some(5_000));
        assert!(shutdown.fold.is_some());
    }

    #[test]
    fn teammate_lifecycle_notifications_fold_repeated_events() {
        let mut notifications = NotificationsState::default();

        notifications.add(teammate_spawn_notification(1), |_, _| {});
        notifications.add(teammate_spawn_notification(1), |_, _| {});
        notifications.add(teammate_spawn_notification(1), |_, _| {});

        // Folding happens inside the mutation; promotion does not (CC's
        // `processQueue()` is the separate trailing transition), so the folded
        // notification is observed in the queue.
        assert_eq!(
            notifications
                .queue
                .first()
                .map(|notification| notification.text.as_str()),
            Some("3 agents spawned")
        );
    }

    fn texts(notifications: &NotificationsState) -> Vec<String> {
        notifications
            .current
            .iter()
            .chain(notifications.queue.iter())
            .map(|notification| notification.text.clone())
            .collect()
    }

    /// Draws the notifications, so each change brings a frame.
    #[component]
    fn LifecycleHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        use_teammate_lifecycle_notification(&mut hooks);
        let notifications = crate::state::app_state::use_app_state(&mut hooks, |state| {
            Arc::clone(&state.notifications)
        });
        element! { Text(content: texts(&notifications).join(" | ")) }
    }

    fn teammate(name: &str) -> crate::tasks::types::TaskState {
        crate::tasks::types::TaskState::InProcessTeammate(
            crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                &format!("task-{name}"),
                name,
                "team",
            ),
        )
    }

    /// CC `useTeammateShutdownNotification.ts:54-78`: two teammates running
    /// fold into "2 agents spawned"; one completing adds "1 agent shut down";
    /// a status seen before notifies no more.
    #[tokio::test]
    async fn teammates_spawning_and_shutting_down_notify_once_each_like_official() {
        // The notification timeouts run on the process runtime.
        crate::utils::process_runtime::initialize_test_process_runtime();
        let mut initial = crate::state::app_state_store::AppState::default();
        for name in ["alpha", "beta"] {
            Arc::make_mut(&mut initial.tasks)
                .insert(format!("task-{name}"), Arc::new(teammate(name)));
        }
        let store = crate::state::store::AppStore::new(initial, None);
        let mut app = element! {
            crate::state::app_state::AppStateProvider(
                prebuilt_store: Some(store.clone()),
                children: crate::state::app_state::ProviderChildren::new(|| element! {
                    LifecycleHarness
                }.into_any()),
            )
        };
        let mut frames = Box::pin(app.mock_terminal_render_loop(MockTerminalConfig::default()));
        eprintln!("teammate notifications: waiting for the spawn notice");
        loop {
            let text = frames.next().await.expect("the harness ended").to_string();
            if text.contains("spawned") {
                assert_eq!(text.trim(), "2 agents spawned");
                break;
            }
        }

        store.replace_with(|state| {
            if let Some(task) = Arc::make_mut(&mut state.tasks).get_mut("task-alpha") {
                if let crate::tasks::types::TaskState::InProcessTeammate(teammate) =
                    Arc::make_mut(task)
                {
                    teammate.status = "completed".to_string();
                }
            }
        });
        // The shutdown notice joins the spawn notice while that one is still
        // shown: both last 5 s (product time, CC
        // useTeammateShutdownNotification.ts:27,44), well past the frame or
        // two between them.
        eprintln!("teammate notifications: waiting for the shutdown notice");
        loop {
            let text = frames.next().await.expect("the harness ended").to_string();
            if text.contains("shut down") {
                assert_eq!(text.trim(), "2 agents spawned | 1 agent shut down");
                break;
            }
        }
    }
}
