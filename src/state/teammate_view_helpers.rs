//! Maps to: CC `state/teammateViewHelpers.ts`.
//!
//! The three transitions that own `AppState.viewingAgentTaskId` +
//! `viewSelectionMode`. CC threads a `setAppState` updater into each helper;
//! Rust passes the `AppStore` itself, matching the shape `utils/task/framework.rs`
//! already uses (`evict_terminal_task(task_id, app_store)`) — `setAppState` and
//! the store are the same write channel.
//!
//! SEAM (analytics unported): CC calls `logEvent('tengu_transcript_view_enter')`
//! at `:50` and `logEvent('tengu_transcript_view_exit')` at `:91`. There is no
//! `log_event` in this tree yet; the call sites are marked below so they can be
//! filled in one pass when analytics lands.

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
    // SEAM: CC `:50` logEvent('tengu_transcript_view_enter', {}).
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
    // SEAM: CC `:91` logEvent('tengu_transcript_view_exit', {}).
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::app_state_store::AppState;

    fn local_agent(id: &str, status: &str) -> Arc<TaskState> {
        Arc::new(TaskState::LocalAgent(
            crate::tasks::local_agent_task::local_agent_task_state_for_test(id, status),
        ))
    }

    fn agent_of(store: &AppStore, id: &str) -> LocalAgentTaskState {
        crate::tasks::local_agent_task::get_local_agent_task(id, store).expect("task survives")
    }

    fn store_with(tasks: Vec<(&str, Arc<TaskState>)>) -> AppStore {
        let mut state = AppState::default();
        let map = Arc::make_mut(&mut state.tasks);
        for (id, task) in tasks {
            map.insert(id.to_string(), task);
        }
        AppStore::new(state, None)
    }

    fn retain_of(store: &AppStore, id: &str) -> Option<bool> {
        crate::tasks::local_agent_task::get_local_agent_task(id, store).map(|task| task.retain)
    }

    /// Maps to: CC `:60-79` — entering sets both view fields and flips the
    /// target to `retain: true` with `evictAfter` cleared.
    #[test]
    fn entering_retains_the_target_and_sets_both_view_fields() {
        let store = store_with(vec![("a", local_agent("a", "running"))]);

        enter_teammate_view("a", &store);

        let state = store.get();
        assert_eq!(state.viewing_agent_task_id.as_deref(), Some("a"));
        assert_eq!(state.view_selection_mode, ViewSelectionMode::ViewingAgent);
        assert_eq!(retain_of(&store, "a"), Some(true));
    }

    /// Maps to: CC `:65` — `if (!needsRetain && !needsView && !switching)
    /// return prev`. Re-entering the same already-retained view is a no-op, so
    /// it must not bump the store revision.
    #[test]
    fn re_entering_the_same_view_is_a_same_like_official_guard() {
        let store = store_with(vec![("a", local_agent("a", "running"))]);
        enter_teammate_view("a", &store);
        let settled = store.revision();

        enter_teammate_view("a", &store);

        assert_eq!(store.revision(), settled);
    }

    /// Maps to: CC `:55-59` + `:69` — switching releases the previous agent
    /// back to stub form (retain dropped, messages cleared, `:27-38`) while
    /// retaining the new one.
    #[test]
    fn switching_releases_the_previous_agent_like_official() {
        let viewed = Arc::new(TaskState::LocalAgent(LocalAgentTaskState {
            messages: vec![crate::types::message::Message::User(
                crate::utils::messages::create_user_message("seen".to_string()),
            )],
            disk_loaded: true,
            ..crate::tasks::local_agent_task::local_agent_task_state_for_test("a", "running")
        }));
        let store = store_with(vec![("a", viewed), ("b", local_agent("b", "running"))]);
        enter_teammate_view("a", &store);

        enter_teammate_view("b", &store);

        assert_eq!(retain_of(&store, "a"), Some(false), "previous is released");
        let released = agent_of(&store, "a");
        assert!(released.messages.is_empty(), "release clears messages");
        assert!(!released.disk_loaded);
        assert_eq!(retain_of(&store, "b"), Some(true));
        assert_eq!(store.get().viewing_agent_task_id.as_deref(), Some("b"));
    }

    /// Maps to: CC `:94-101` — with nothing viewed and the mode already
    /// 'none', exiting returns `prev`.
    #[test]
    fn exiting_with_nothing_viewed_is_a_same_like_official_guard() {
        let store = store_with(Vec::new());
        let baseline = store.revision();

        exit_teammate_view(&store);

        assert_eq!(store.revision(), baseline);
    }

    /// Maps to: CC `:102-107` — exiting a retained agent releases it and a
    /// terminal one gets the grace deadline rather than immediate eviction.
    #[test]
    fn exiting_releases_a_retained_agent_and_grace_windows_terminal_ones() {
        let store = store_with(vec![("a", local_agent("a", "completed"))]);
        enter_teammate_view("a", &store);

        exit_teammate_view(&store);

        let state = store.get();
        assert!(state.viewing_agent_task_id.is_none());
        assert_eq!(state.view_selection_mode, ViewSelectionMode::None);
        assert_eq!(retain_of(&store, "a"), Some(false));
        assert!(
            agent_of(&store, "a")
                .evict_after
                .is_some_and(|deadline| deadline > now_ms()),
            "a terminal release schedules the panel grace window"
        );
    }

    /// Maps to: CC `:123-126` — a running task's controller is aborted and
    /// the state is left untouched.
    #[test]
    fn stopping_a_running_agent_aborts_it_without_touching_state() {
        let store = store_with(vec![("a", local_agent("a", "running"))]);
        let baseline = store.revision();

        stop_or_dismiss_agent("a", &store);

        assert!(agent_of(&store, "a").abort_controller.is_aborted());
        assert_eq!(store.revision(), baseline, "CC returns prev on this branch");
    }

    /// Maps to: CC `:128-139` — a terminal agent is dismissed with
    /// `evictAfter: 0`, and dismissing the viewed one also exits to leader.
    #[test]
    fn dismissing_the_viewed_terminal_agent_evicts_now_and_exits_to_leader() {
        let store = store_with(vec![("a", local_agent("a", "completed"))]);
        enter_teammate_view("a", &store);

        stop_or_dismiss_agent("a", &store);

        let state = store.get();
        assert!(state.viewing_agent_task_id.is_none());
        assert_eq!(state.view_selection_mode, ViewSelectionMode::None);
        assert_eq!(agent_of(&store, "a").evict_after, Some(0));
    }

    /// Maps to: CC `:121-122` + `:127` — non-local_agent tasks and
    /// already-dismissed ones are both `return prev`.
    #[test]
    fn non_local_agent_and_already_dismissed_are_both_same() {
        let store = store_with(vec![("a", local_agent("a", "completed"))]);
        let baseline = store.revision();

        stop_or_dismiss_agent("missing", &store);
        assert_eq!(store.revision(), baseline);

        stop_or_dismiss_agent("a", &store);
        let after_dismiss = store.revision();
        stop_or_dismiss_agent("a", &store);
        assert_eq!(store.revision(), after_dismiss, "second dismiss is a Same");
    }
}
