//! Maps to: CC `hooks/useCancelRequest.ts` — the CancelRequestHandler.
//!
//! CC renders a null component that registers `chat:cancel` (Escape) and
//! `app:interrupt` (CC's Ctrl+C) keybinding handlers with independent isActive
//! gates. Cometix keeps the same action names; `CancelRequestHandler` below is
//! that component, which REPL mounts ahead of PromptInput as CC does
//! (REPL.tsx:5891, :6133).
//!
//! Event-order note: Ink hands a key to listeners in registration order, and
//! this handler registered before PromptInput's TextInput, so it wins Escape
//! while a task runs. iocraft polls earlier siblings first, which puts this
//! component ahead of PromptInput the same way; the input layer's
//! `UseTextInputOptions::cancel_passthrough` also leaves Escape unconsumed.
//!
//! Coverage vs CC (useCancelRequest.ts):
//! - Priority 1 (:97-103): active task → clear permission queue + on_cancel ✓
//! - Priority 2 (:104-111): popping a queued command, and the
//!   `hasQueuedCommands` terms of both gates (:152, :162), are not ported
//!   although the queue (`utils::message_queue_manager`) is; nor is the
//!   `tengu_cancel` event (:98, :113, :245).
//! - isEscapeActive (:129-154): context guards are passed in by Repl as a
//!   single `is_context_blocked` flag (CC receives the same facts as props);
//!   overlay gate reads `context::overlay_context::is_overlay_active` ✓;
//!   while a teammate is viewed, Escape is `useBackgroundTaskNavigation`'s ✓;
//!   the special-mode-empty-input exclusion joins when that state is lifted
//!   out of PromptInput.
//! - `app:interrupt` is CC's Ctrl+C. Cometix binds Ctrl+C to `app:exit`
//!   (2.0.x semantics, `default_bindings.rs`), so the interrupt leg answers
//!   only a key a user binds to it; Ctrl+C stays PromptInput's text-level
//!   clear and double-press exit, running turn or not.

use iocraft::prelude::*;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::use_keybinding;
use crate::state::store::AppStore;

pub struct UseCancelRequestOptions<CanCancel, OnCancel>
where
    CanCancel: Fn() -> bool + Send + 'static,
    OnCancel: Fn() + Send + 'static,
{
    pub app_store: AppStore,
    /// Maps to: CC `abortSignal !== undefined && !abortSignal.aborted`.
    pub can_cancel_running_task: CanCancel,
    /// Maps to: CC `onCancel` — clears the tool-use confirm queue and aborts
    /// the active query (REPL owns both, same as CC's REPL-provided props).
    pub on_cancel: OnCancel,
    /// Maps to: CC `onAgentsKilled` — the REPL appends the agents-killed
    /// system row (REPL.tsx:2905-2906).
    pub on_agents_killed: Arc<dyn Fn() + Send + Sync>,
    /// Maps to: CC context guards (:141-148) — transcript screen, history
    /// search, message selector, local JSX command, help. Repl computes and
    /// passes the aggregate, mirroring CC's prop-driven inputs.
    pub is_context_blocked: bool,
}

/// Maps to: CC `:169-195 killAllAgentsAndNotify`: stops every running local
/// agent with its own notification suppressed, queues one model-facing
/// summary for them all, and tells the REPL. Returns whether anything was
/// running.
fn kill_all_agents_and_notify(
    app_store: &AppStore,
    on_agents_killed: &(dyn Fn() + Send + Sync),
) -> bool {
    // CC `:173-179` — read the running agents, kill them all, mark each
    // notified.
    let killed = crate::tasks::local_agent_task::kill_all_running_agent_tasks(app_store);
    if killed.is_empty() {
        return false;
    }
    // CC `:183-187`: each stopped agent's `task_started` is closed for the
    // SDK, its XML notification being suppressed.
    for task in &killed {
        crate::utils::sdk_event_queue::emit_task_terminated_sdk(
            &task.task_id,
            crate::utils::sdk_event_queue::SdkTaskStatus::Stopped,
            crate::utils::sdk_event_queue::TaskTerminatedSdkOptions {
                tool_use_id: task.tool_use_id.clone(),
                summary: Some(task.description.clone()),
                ..Default::default()
            },
        );
    }
    let descriptions = killed
        .iter()
        .map(|task| format!("\"{}\"", task.description))
        .collect::<Vec<_>>();
    let summary = if descriptions.len() == 1 {
        format!(
            "Background agent {} was stopped by the user.",
            descriptions[0]
        )
    } else {
        format!(
            "{} background agents were stopped by the user: {}.",
            descriptions.len(),
            descriptions.join(", ")
        )
    };
    // CC `useCancelRequest.ts:192` passes only value + mode — priority falls
    // to enqueuePendingNotification's `?? 'later'` and isMeta stays unset
    // (the stop summary is visible).
    let mut notification =
        crate::utils::message_queue_manager::QueuedCommand::new(summary, "task-notification");
    notification.priority = crate::utils::message_queue_manager::QueuePriority::Later;
    crate::utils::message_queue_manager::enqueue_pending_notification(notification);
    on_agents_killed();
    true
}

/// Maps to: CC `CancelRequestHandler` mounting + the
/// `useKeybinding('chat:cancel', handleCancel, {isActive})` registration.
pub fn use_cancel_request<CanCancel, OnCancel>(
    hooks: &mut Hooks,
    options: UseCancelRequestOptions<CanCancel, OnCancel>,
) where
    CanCancel: Fn() -> bool + Send + 'static,
    OnCancel: Fn() + Send + 'static,
{
    let UseCancelRequestOptions {
        app_store,
        can_cancel_running_task,
        on_cancel,
        on_agents_killed,
        is_context_blocked,
    } = options;

    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    let notifications = crate::context::notifications::use_notifications(hooks);
    let mut last_kill_agents_press = hooks.use_state(|| Option::<Instant>::None);
    // CC `:85`, `:137` — Escape and the interrupt both defer to
    // `useBackgroundTaskNavigation` while a teammate's transcript is in view.
    let is_viewing_teammate = crate::state::app_state::use_app_state(hooks, |state| {
        state.view_selection_mode == crate::state::app_state_store::ViewSelectionMode::ViewingAgent
    });
    let can_cancel_running_task = Arc::new(Mutex::new(can_cancel_running_task));
    let on_cancel = Arc::new(Mutex::new(on_cancel));

    // Maps to: CC `useKeybinding('chat:cancel', handleCancel, ...)`.
    use_keybinding(
        hooks,
        runtime.clone(),
        "chat:cancel",
        ContextName::Chat,
        {
            let app_store = app_store.clone();
            let can_cancel_running_task = Arc::clone(&can_cancel_running_task);
            move || {
                !is_context_blocked
                    && !crate::context::overlay_context::is_overlay_active(&app_store)
                    && can_cancel_running_task
                        .lock()
                        .expect("cancel predicate lock")()
                    && !is_viewing_teammate
            }
        },
        {
            let on_cancel = Arc::clone(&on_cancel);
            move || {
                on_cancel.lock().expect("cancel handler lock")();
                true
            }
        },
    );

    // Maps to: CC `useKeybinding('app:interrupt', handleInterrupt, ...)`
    // (`:160-162`, `:200-218`): while a teammate is viewed it stops every
    // agent and returns to the leader, then cancels a live query. The queued
    // command branch remains a queue seam.
    use_keybinding(
        hooks,
        runtime.clone(),
        "app:interrupt",
        ContextName::Global,
        {
            let app_store = app_store.clone();
            let can_cancel_running_task = Arc::clone(&can_cancel_running_task);
            move || {
                !is_context_blocked
                    && !crate::context::overlay_context::is_overlay_active(&app_store)
                    && (can_cancel_running_task
                        .lock()
                        .expect("cancel predicate lock")()
                        || is_viewing_teammate)
            }
        },
        {
            let app_store = app_store.clone();
            let on_agents_killed = Arc::clone(&on_agents_killed);
            let can_cancel_running_task = Arc::clone(&can_cancel_running_task);
            move || {
                if is_viewing_teammate {
                    kill_all_agents_and_notify(&app_store, on_agents_killed.as_ref());
                    crate::state::teammate_view_helpers::exit_teammate_view(&app_store);
                }
                if can_cancel_running_task
                    .lock()
                    .expect("cancel predicate lock")()
                {
                    on_cancel.lock().expect("cancel handler lock")();
                }
                true
            }
        },
    );

    // Maps to: CC `chat:killAgents`' always-registered two-press owner.
    use_keybinding(
        hooks,
        runtime,
        "chat:killAgents",
        ContextName::Chat,
        || true,
        move || {
            // CC `:225-228` — reads the tasks from the store directly.
            let has_running_agents = app_store.get().tasks.values().any(|task| {
                crate::tasks::local_agent_task::is_local_agent_task(task)
                    .is_some_and(|task| task.status == "running")
            });
            let mut notifications = notifications.clone();
            if !has_running_agents {
                notifications.add_notification(
                    crate::context::notifications::Notification::text(
                        "kill-agents-none",
                        "No background agents running",
                        crate::context::notifications::NotificationPriority::Immediate,
                    )
                    .with_timeout_ms(2_000),
                );
                return true;
            }

            let now = Instant::now();
            if last_kill_agents_press
                .get()
                .is_some_and(|last| now.duration_since(last) <= Duration::from_secs(3))
            {
                last_kill_agents_press.set(None);
                notifications.remove_notification("kill-agents-confirm");
                crate::utils::message_queue_manager::clear_command_queue();
                kill_all_agents_and_notify(&app_store, on_agents_killed.as_ref());
                return true;
            }

            last_kill_agents_press.set(Some(now));
            // CC `useCancelRequest.ts:255-259`: `getShortcutDisplay`, read at
            // the press.
            let kill_agents_shortcut = crate::keybindings::shortcut_format::get_shortcut_display(
                "chat:killAgents",
                &ContextName::Chat,
                "ctrl+x ctrl+k",
            );
            notifications.add_notification(
                crate::context::notifications::Notification::text(
                    "kill-agents-confirm",
                    format!("Press {kill_agents_shortcut} again to stop background agents"),
                    crate::context::notifications::NotificationPriority::Immediate,
                )
                .with_timeout_ms(3_000),
            );
            true
        },
    );
}

/// The `CancelRequestHandler` props (`useCancelRequest.ts:40-57`) this REPL
/// supplies. CC's `abortSignal` becomes `can_cancel_running_task`; the
/// screen / local-command-UI facts arrive folded into `is_context_blocked`.
#[derive(Default, Props)]
pub struct CancelRequestHandlerProps {
    pub can_cancel_running_task: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    pub on_cancel: Option<Arc<dyn Fn() + Send + Sync>>,
    pub on_agents_killed: Option<Arc<dyn Fn() + Send + Sync>>,
    pub is_context_blocked: bool,
}

/// Maps to: CC `useCancelRequest.ts:63-276` `CancelRequestHandler`, the
/// null-rendering component REPL mounts inside `KeybindingSetup`.
#[component]
pub fn CancelRequestHandler(
    props: &CancelRequestHandlerProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let app_store = crate::state::app_state::use_set_app_state(&mut hooks);
    let can_cancel = props
        .can_cancel_running_task
        .clone()
        .expect("CancelRequestHandler can_cancel_running_task");
    let on_cancel = props
        .on_cancel
        .clone()
        .expect("CancelRequestHandler on_cancel");
    let on_agents_killed = props
        .on_agents_killed
        .clone()
        .expect("CancelRequestHandler on_agents_killed");
    use_cancel_request(
        &mut hooks,
        UseCancelRequestOptions {
            app_store,
            can_cancel_running_task: move || can_cancel(),
            on_cancel: move || on_cancel(),
            on_agents_killed,
            is_context_blocked: props.is_context_blocked,
        },
    );
    element!(View(width: 0u32, height: 0u32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::types::TaskState;

    /// CC `:169-195`: the running agents stop, one summary for them all goes
    /// to the model, and the REPL hears of it once; with nothing running,
    /// nothing happens.
    #[test]
    fn killing_the_agents_stops_them_with_one_summary_like_official() {
        crate::utils::message_queue_manager::reset_pending_notifications();
        let _env = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _interactive = crate::bootstrap::state::IsInteractiveGuard::capture();
        crate::bootstrap::state::set_is_interactive(false);
        let _ = crate::utils::sdk_event_queue::drain_sdk_events();
        let mut state = crate::state::app_state_store::AppState::default();
        for (id, description, status) in [
            ("agent-1", "lint", "running"),
            ("agent-2", "test", "running"),
            ("agent-3", "done", "completed"),
        ] {
            let mut task =
                crate::tasks::local_agent_task::local_agent_task_state_for_test(id, status);
            task.description = description.to_string();
            Arc::make_mut(&mut state.tasks)
                .insert(id.to_string(), Arc::new(TaskState::LocalAgent(task)));
        }
        let store = AppStore::new(state, None);
        let told = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let on_agents_killed: Arc<dyn Fn() + Send + Sync> = {
            let told = told.clone();
            Arc::new(move || {
                told.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            })
        };

        assert!(kill_all_agents_and_notify(
            &store,
            on_agents_killed.as_ref()
        ));
        let statuses = ["agent-1", "agent-2", "agent-3"].map(|id| {
            store
                .get()
                .tasks
                .get(id)
                .map(|task| task.status().to_string())
        });
        assert_eq!(
            statuses,
            [
                Some("killed".to_string()),
                Some("killed".to_string()),
                Some("completed".to_string())
            ]
        );
        let summaries = crate::utils::message_queue_manager::get_pending_notifications_snapshot()
            .into_iter()
            .map(|command| command.value)
            .collect::<Vec<_>>();
        assert_eq!(
            summaries,
            ["2 background agents were stopped by the user: \"lint\", \"test\"."]
        );
        assert_eq!(told.load(std::sync::atomic::Ordering::SeqCst), 1);
        // CC `:183-187`: each stopped agent's task is closed for the SDK.
        let closed = crate::utils::sdk_event_queue::drain_sdk_events()
            .into_iter()
            .map(|event| {
                (
                    event["task_id"].as_str().unwrap().to_string(),
                    event["status"].as_str().unwrap().to_string(),
                    event["summary"].as_str().unwrap().to_string(),
                )
            })
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            closed,
            [
                (
                    "agent-1".to_string(),
                    "stopped".to_string(),
                    "lint".to_string()
                ),
                (
                    "agent-2".to_string(),
                    "stopped".to_string(),
                    "test".to_string()
                ),
            ]
            .into_iter()
            .collect()
        );

        assert!(!kill_all_agents_and_notify(
            &store,
            on_agents_killed.as_ref()
        ));
        assert_eq!(told.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
