//! Maps to: CC `state/teammateViewHelpers.ts`.
//!
//! The three transitions that own `AppState.viewingAgentTaskId` +
//! `viewSelectionMode`. CC threads a `setAppState` updater into each helper;
//! Rust passes the `AppStore` itself, matching the shape `utils/task/framework.rs`
//! already uses (`evict_terminal_task(task_id, app_store)`) — `setAppState` and
//! the store are the same write channel.

use crate::state::app_state_store::ViewSelectionMode;
use crate::state::store::{AppStore, UpdateDecision};
use crate::tasks::in_process_teammate_task::is_terminal_task_status;
use crate::tasks::local_agent_task::LocalAgentTaskState;
use crate::tasks::types::TaskState;
use crate::utils::task::framework::{PANEL_GRACE_MS, now_ms};
use std::sync::Arc;

/// Maps to: CC `:14-22 isLocalAgent(task)`.
///
/// CC declares this inline rather than importing `isLocalAgentTask`, to break a
/// runtime edge that would cycle through `BackgroundTasksDialog`. Rust has no
/// such cycle, but the narrowing is kept as its own function so the three
/// helpers read the same as the source.
fn as_local_agent(task: &TaskState) -> Option<&LocalAgentTaskState> {
    match task {
        TaskState::LocalAgent(task) => Some(task),
        TaskState::Other(_)
        | TaskState::InProcessTeammate(_)
        | TaskState::LocalShell(_)
        | TaskState::Dream(_) => None,
    }
}

/// Maps to: CC `:28-38 release(task)` — the task back in stub form: retain
/// dropped, messages cleared, `evictAfter` set when terminal so the
/// coordinator-panel row lingers for the grace window. Shared by
/// `exit_teammate_view` and the switch-away path in `enter_teammate_view`.
fn release(task: &LocalAgentTaskState) -> LocalAgentTaskState {
    LocalAgentTaskState {
        retain: false,
        messages: Vec::new(),
        disk_loaded: false,
        evict_after: is_terminal_task_status(&task.status).then(|| now_ms() + PANEL_GRACE_MS),
        ..task.clone()
    }
}

/// Maps to: CC `:46-81 enterTeammateView`.
///
/// Sets `viewingAgentTaskId` and, for a local_agent, `retain: true` (blocks
/// eviction, enables stream-append, triggers disk bootstrap) while clearing
/// `evictAfter`. Switching away from another retained agent releases it first.
pub fn enter_teammate_view(task_id: &str, app_store: &AppStore) {
    // CC `:50`.
    crate::services::analytics::log_event("tengu_transcript_view_enter", serde_json::json!({}));
    app_store.set_state(|prev| {
        let prev_id = prev.viewing_agent_task_id.as_deref();

        // CC `:55-59` — switching away from a *different*, retained local_agent.
        let switching = match prev_id {
            Some(pid) if pid != task_id => prev
                .tasks
                .get(pid)
                .and_then(|task| as_local_agent(task))
                .is_some_and(|task| task.retain),
            _ => false,
        };

        // CC `:60-61` — `isLocalAgent(task) && (!task.retain || task.evictAfter !== undefined)`.
        let needs_retain = prev
            .tasks
            .get(task_id)
            .and_then(|task| as_local_agent(task))
            .is_some_and(|task| !task.retain || task.evict_after.is_some());

        // CC `:62-64`.
        let needs_view =
            prev_id != Some(task_id) || prev.view_selection_mode != ViewSelectionMode::ViewingAgent;

        // CC `:65` — `if (!needsRetain && !needsView && !switching) return prev`.
        if !needs_retain && !needs_view && !switching {
            return UpdateDecision::Same(());
        }

        let mut next = (**prev).clone();
        // CC `:66-73` — the task map is only copied when something in it changes.
        if switching || needs_retain {
            let tasks = Arc::make_mut(&mut next.tasks);
            if switching {
                let pid = prev_id.expect("switching implies a previous id");
                let released = tasks
                    .get(pid)
                    .and_then(|task| as_local_agent(task))
                    .map(release);
                if let Some(released) = released {
                    tasks.insert(pid.to_string(), Arc::new(TaskState::LocalAgent(released)));
                }
            }
            if needs_retain {
                // CC `:71` — `{ ...task, retain: true, evictAfter: undefined }`.
                let retained = tasks
                    .get(task_id)
                    .and_then(|task| as_local_agent(task))
                    .map(|task| LocalAgentTaskState {
                        retain: true,
                        evict_after: None,
                        ..task.clone()
                    });
                if let Some(retained) = retained {
                    tasks.insert(
                        task_id.to_string(),
                        Arc::new(TaskState::LocalAgent(retained)),
                    );
                }
            }
        }
        // CC `:74-79`.
        next.viewing_agent_task_id = Some(task_id.to_string());
        next.view_selection_mode = ViewSelectionMode::ViewingAgent;
        UpdateDecision::Replace {
            next: Arc::new(next),
            result: (),
        }
    });
}

/// Maps to: CC `:88-109 exitTeammateView` — back to the leader's view, dropping
/// retain so a terminal row lingers only for the grace window.
pub fn exit_teammate_view(app_store: &AppStore) {
    // CC `:91`.
    crate::services::analytics::log_event("tengu_transcript_view_exit", serde_json::json!({}));
    app_store.set_state(|prev| {
        // CC `:94-101` — nothing viewed: reset the mode, and only when it is
        // not already 'none' (otherwise `return prev`).
        let Some(id) = prev.viewing_agent_task_id.clone() else {
            if prev.view_selection_mode == ViewSelectionMode::None {
                return UpdateDecision::Same(());
            }
            let mut next = (**prev).clone();
            next.view_selection_mode = ViewSelectionMode::None;
            return UpdateDecision::Replace {
                next: Arc::new(next),
                result: (),
            };
        };

        let mut next = (**prev).clone();
        next.viewing_agent_task_id = None;
        next.view_selection_mode = ViewSelectionMode::None;

        // CC `:102-107` — a non-local_agent or non-retained task is left alone;
        // only `cleared` is returned.
        let released = prev
            .tasks
            .get(&id)
            .and_then(|task| as_local_agent(task))
            .filter(|task| task.retain)
            .map(release);
        if let Some(released) = released {
            Arc::make_mut(&mut next.tasks).insert(id, Arc::new(TaskState::LocalAgent(released)));
        }
        UpdateDecision::Replace {
            next: Arc::new(next),
            result: (),
        }
    });
}

/// Maps to: CC `:116-141 stopOrDismissAgent` — context-sensitive `x`:
/// running → abort, terminal → dismiss (`evictAfter = 0`, so the panel filter
/// hides it immediately). Dismissing the agent currently being viewed also
/// exits to the leader.
pub fn stop_or_dismiss_agent(task_id: &str, app_store: &AppStore) {
    app_store.set_state(|prev| {
        // CC `:121-122` — `if (!isLocalAgent(task)) return prev`.
        let Some(task) = prev
            .tasks
            .get(task_id)
            .and_then(|task| as_local_agent(task))
        else {
            return UpdateDecision::Same(());
        };
        // CC `:123-126` — running: abort, state unchanged.
        if task.status == "running" {
            task.abort_controller.abort();
            return UpdateDecision::Same(());
        }
        // CC `:127` — already dismissed.
        if task.evict_after == Some(0) {
            return UpdateDecision::Same(());
        }
        // CC `:128` + `:135-138`.
        let viewing_this = prev.viewing_agent_task_id.as_deref() == Some(task_id);
        let dismissed = LocalAgentTaskState {
            evict_after: Some(0),
            ..release(task)
        };

        let mut next = (**prev).clone();
        Arc::make_mut(&mut next.tasks).insert(
            task_id.to_string(),
            Arc::new(TaskState::LocalAgent(dismissed)),
        );
        if viewing_this {
            next.viewing_agent_task_id = None;
            next.view_selection_mode = ViewSelectionMode::None;
        }
        UpdateDecision::Replace {
            next: Arc::new(next),
            result: (),
        }
    })
}
