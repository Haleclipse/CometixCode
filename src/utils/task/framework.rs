//! Maps to: CC `utils/task/framework.ts` — AppState.tasks register/update/evict.
//!
//! Every task lives whole in `AppState.tasks` and is written through these
//! helpers, on the store its caller passes (CC's `setAppState`).

use crate::state::store::{AppStore, UpdateDecision};
use crate::tasks::types::TaskState;
use std::sync::Arc;

/// Maps to: CC `utils/task/framework.ts:25` — how long a killed task stays
/// visible before eviction (`STOPPED_DISPLAY_MS = 3_000`).
pub const STOPPED_DISPLAY_MS: u64 = 3_000;

/// Maps to: CC `utils/task/framework.ts:28` — grace period for terminal
/// local_agent tasks in the coordinator panel (`PANEL_GRACE_MS = 30_000`).
pub const PANEL_GRACE_MS: u64 = 30_000;

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Maps to: CC `Task.ts:27-29` `isTerminalTaskStatus`, applied over the
/// unified `TaskState` variants (each carries its own `status` string).
pub fn is_terminal_task_status(task: &TaskState) -> bool {
    matches!(task.status(), "completed" | "failed" | "killed")
}

/// Maps to: CC `TaskStateBase.notified` read in `evictTerminalTask`
/// (utils/task/framework.ts:133).
fn task_notified(task: &TaskState) -> bool {
    match task {
        TaskState::InProcessTeammate(task) => task.notified,
        TaskState::LocalShell(task) => task.notified,
        TaskState::LocalAgent(task) => task.notified,
        TaskState::Dream(task) => task.notified,
        TaskState::Other(task) => task.notified,
    }
}

/// Maps to: CC `utils/task/framework.ts:77-117` `registerTask` — the
/// `setAppState` install (:79-99). The double spread
/// `{...prev, tasks: {...prev.tasks, [task.id]: merged}}` is
/// `Arc::make_mut(map) + Arc::new(task)` (fresh map + fresh task identity).
///
/// Re-register merge (CC :87-97): when the existing entry carries `retain`
/// (CC `'retain' in existing` — only `LocalAgentTaskState` has the field),
/// the new state wins EXCEPT `retain`/`startTime`/`messages`/`diskLoaded`/
/// `pendingMessages`, preserved from the existing entry. The resume path
/// depends on it: `resume_agent.rs` re-registers a live agent id, and the
/// elapsed time, the viewed transcript and messages queued via SendMessage
/// survive the replace.
///
/// A first registration queues the `task_started` SDK event (:101-116); a
/// replacement (resume) does not, so the task is not started twice.
/// `workflow_name` is absent: workflows are not ported.
pub fn register_task(task: TaskState, app_store: &AppStore) {
    let id = task.id().to_string();
    let started = crate::utils::sdk_event_queue::SdkEvent::TaskStarted {
        task_id: id.clone(),
        tool_use_id: task.tool_use_id().map(str::to_string),
        description: task.description().to_string(),
        task_type: Some(task.task_type().to_string()),
        workflow_name: None,
        prompt: task.prompt().map(str::to_string),
    };
    let is_replacement = app_store.replace_with(|state| {
        let map = Arc::make_mut(&mut state.tasks);
        let is_replacement = map.contains_key(&id);
        let merged = match (map.get(&id).map(|existing| existing.as_ref()), task) {
            // CC :87-97 — `'retain' in existing`.
            (Some(TaskState::LocalAgent(existing)), TaskState::LocalAgent(mut incoming)) => {
                incoming.retain = existing.retain;
                incoming.start_time_ms = existing.start_time_ms;
                incoming.messages = existing.messages.clone();
                incoming.disk_loaded = existing.disk_loaded;
                incoming.pending_messages = existing.pending_messages.clone();
                TaskState::LocalAgent(incoming)
            }
            (_, task) => task,
        };
        map.insert(id, Arc::new(merged));
        is_replacement
    });
    if !is_replacement {
        crate::utils::sdk_event_queue::enqueue_sdk_event(started);
    }
}

/// Maps to: CC `utils/task/framework.ts:48-72` `updateTaskState`.
///
/// The updater receives the store-held `Arc<TaskState>` (CC :58 passes the
/// store-held object) and returns either the same Arc (early-return no-op)
/// or a fresh one. The guard is `Arc::ptr_eq` — exactly CC :59
/// `updated === task` reference identity. (2026-08-02 P4: this retires the
/// former value-equality approximation and its KNOWN DIVERGENCE note; the
/// double-layer `AppState.tasks` Arc makes reference identity expressible.)
pub fn update_task_state(
    task_id: &str,
    app_store: &AppStore,
    updater: impl FnOnce(&Arc<TaskState>) -> Arc<TaskState>,
) {
    app_store.set_state(|prev| {
        // CC framework.ts:55-56 — `if (!task) return prev`.
        let Some(existing) = prev.tasks.get(task_id) else {
            return UpdateDecision::Same(());
        };
        let updated = updater(existing);
        // CC framework.ts:59-63 — same reference → skip the spread so
        // s.tasks subscribers don't re-render on unchanged state.
        if Arc::ptr_eq(&updated, existing) {
            return UpdateDecision::Same(());
        }
        // CC framework.ts:64-70 — `{...prev, tasks: {...prev.tasks,
        // [taskId]: updated}}`.
        let mut next = (**prev).clone();
        Arc::make_mut(&mut next.tasks).insert(task_id.to_string(), updated);
        UpdateDecision::Replace {
            next: Arc::new(next),
            result: (),
        }
    });
}

/// Maps to: CC `utils/task/framework.ts:125-144` `evictTerminalTask`.
///
/// Eagerly evict a terminal task from AppState. The task must be terminal
/// (completed/failed/killed) with `notified: true`; local_agent tasks (the
/// only carriers of `retain`) additionally honor the coordinator-panel grace
/// deadline (`evictAfter ?? Infinity`, [`PANEL_GRACE_MS`]).
pub fn evict_terminal_task(task_id: &str, app_store: &AppStore) {
    app_store.set_state(|prev| {
        // CC :131 — `if (!task) return prev`.
        let Some(task) = prev.tasks.get(task_id) else {
            return UpdateDecision::Same(());
        };
        // CC :132 — `if (!isTerminalTaskStatus(task.status)) return prev`.
        if !is_terminal_task_status(task) {
            return UpdateDecision::Same(());
        }
        // CC :133 — `if (!task.notified) return prev`.
        if !task_notified(task) {
            return UpdateDecision::Same(());
        }
        // CC :138-140 — `'retain' in task && (task.evictAfter ?? Infinity) >
        // Date.now()`. `retain` only exists on LocalAgentTaskState.
        if let TaskState::LocalAgent(agent) = task.as_ref() {
            if agent
                .evict_after
                .map_or(true, |deadline| deadline > now_ms())
            {
                return UpdateDecision::Same(());
            }
        }
        // CC :141-142 — `const {[taskId]: _, ...remainingTasks} = prev.tasks`.
        let mut next = (**prev).clone();
        Arc::make_mut(&mut next.tasks).remove(task_id);
        UpdateDecision::Replace {
            next: Arc::new(next),
            result: (),
        }
    });
}

/// Maps to: CC `utils/task/framework.ts:149-152` `getRunningTasks` — the
/// tasks whose status is `running`. The map is ordered by task id, not by
/// insertion as CC's `Object.values` is.
pub fn get_running_tasks(
    state: &crate::state::app_state_store::AppState,
) -> impl Iterator<Item = &TaskState> {
    state
        .tasks
        .values()
        .map(AsRef::as_ref)
        .filter(|task| task.status() == "running")
}

/// Unconditional removal of `task_id` from `AppState.tasks` — no CC framework
/// counterpart symbol; it carries CC's inline
/// `const {[taskId]: removed, ...rest} = prev.tasks` updater for the
/// main-session exit cleanup (`LocalMainSessionTask.ts:117-120`).
/// Terminal-path eviction must go through [`evict_terminal_task`].
pub fn remove_task(task_id: &str, app_store: &AppStore) {
    app_store.set_state(|prev| {
        if !prev.tasks.contains_key(task_id) {
            return UpdateDecision::Same(());
        }
        let mut next = (**prev).clone();
        Arc::make_mut(&mut next.tasks).remove(task_id);
        UpdateDecision::Replace {
            next: Arc::new(next),
            result: (),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::app_state_store::AppState;
    use crate::tasks::local_agent_task::{LocalAgentTaskState, local_agent_task_state_for_test};
    use crate::tasks::types::TaskStateOther;

    fn other_task(id: &str, status: &str, notified: bool) -> TaskState {
        TaskState::Other(TaskStateOther {
            id: id.to_string(),
            task_type: "remote_agent".to_string(),
            status: status.to_string(),
            description: "test".to_string(),
            is_backgrounded: Some(true),
            notified,
        })
    }

    fn store_with(tasks: Vec<(&str, TaskState)>) -> AppStore {
        let store = AppStore::new(AppState::default(), None);
        store.replace_with(|state| {
            let map = Arc::make_mut(&mut state.tasks);
            for (id, task) in tasks {
                map.insert(id.to_string(), Arc::new(task));
            }
        });
        store
    }

    #[test]
    fn update_task_state_same_arc_early_return_is_ptr_eq_same_like_cc_59() {
        // CC framework.ts:59 — `updated === task` catches an early-return of
        // the SAME reference; a fresh value-equal object would NOT be caught.
        let store = store_with(vec![("t1", other_task("t1", "running", false))]);
        let revision_before = store.revision();
        update_task_state("t1", &store, |task| Arc::clone(task));
        assert_eq!(
            store.revision(),
            revision_before,
            "same Arc → Same, no install"
        );

        // A fresh Arc with an IDENTICAL value installs + notifies (reference
        // identity, not value equality — the P4 fix over the old predicate).
        update_task_state("t1", &store, |task| Arc::new((**task).clone()));
        assert_eq!(
            store.revision(),
            revision_before + 1,
            "value-equal NEW Arc → Replace like CC's spread"
        );
    }

    /// CC `framework.ts:151`: status `running` only — not `pending`, which
    /// `isBackgroundTask` also counts.
    #[test]
    fn get_running_tasks_keeps_only_running_status() {
        let store = store_with(vec![
            ("a", other_task("a", "running", false)),
            ("b", other_task("b", "pending", false)),
            ("c", other_task("c", "completed", true)),
        ]);
        let state = store.get();
        let running = get_running_tasks(&state)
            .map(TaskState::id)
            .collect::<Vec<_>>();
        assert_eq!(running, ["a"]);
    }

    /// CC `framework.ts:101-116`: a first registration is `task_started`
    /// with the task's tool use, description, type and prompt; registering
    /// the same id again (a resume) is not.
    #[test]
    fn register_task_starts_a_task_once_like_official() {
        let _env = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _interactive = crate::bootstrap::state::IsInteractiveGuard::capture();
        crate::bootstrap::state::set_is_interactive(false);
        let _ = crate::utils::sdk_event_queue::drain_sdk_events();
        let store = store_with(vec![]);
        let agent = || {
            let mut task = local_agent_task_state_for_test("a1", "running");
            task.tool_use_id = Some("toolu_1".to_string());
            task.description = "explore".to_string();
            task.prompt = "look around".to_string();
            TaskState::LocalAgent(task)
        };
        register_task(agent(), &store);
        register_task(agent(), &store);
        let events = crate::utils::sdk_event_queue::drain_sdk_events();
        assert_eq!(events.len(), 1, "{events:#?}");
        assert_eq!(events[0]["subtype"], "task_started");
        assert_eq!(events[0]["task_id"], "a1");
        assert_eq!(events[0]["tool_use_id"], "toolu_1");
        assert_eq!(events[0]["description"], "explore");
        assert_eq!(events[0]["task_type"], "local_agent");
        assert_eq!(events[0]["prompt"], "look around");
    }

    #[test]
    fn update_task_state_missing_task_is_same_like_cc_55() {
        let store = store_with(vec![]);
        let revision_before = store.revision();
        update_task_state("missing", &store, |task| Arc::clone(task));
        assert_eq!(store.revision(), revision_before);
    }

    #[test]
    fn update_task_state_replace_installs_fresh_map_and_task_identity() {
        let store = store_with(vec![("t1", other_task("t1", "running", false))]);
        let map_before = Arc::clone(&store.get().tasks);
        let task_before = Arc::clone(map_before.get("t1").unwrap());
        update_task_state("t1", &store, |task| {
            let mut next = (**task).clone();
            if let TaskState::Other(other) = &mut next {
                other.status = "completed".to_string();
            }
            Arc::new(next)
        });
        let state = store.get();
        assert!(
            !Arc::ptr_eq(&state.tasks, &map_before),
            "fresh map identity"
        );
        assert!(
            !Arc::ptr_eq(state.tasks.get("t1").unwrap(), &task_before),
            "fresh per-task identity"
        );
    }

    #[test]
    fn register_task_reregister_preserves_ui_held_fields_like_cc_87_to_97() {
        // CC framework.ts:87-97 — the merge carries forward retain, startTime,
        // messages, diskLoaded and pendingMessages; the new state wins
        // elsewhere.
        let existing = LocalAgentTaskState {
            retain: true,
            start_time_ms: 5,
            disk_loaded: true,
            pending_messages: vec!["queued".to_string()],
            messages: vec![crate::types::message::Message::User(
                crate::utils::messages::create_user_message("seen".to_string()),
            )],
            ..local_agent_task_state_for_test("t1", "running")
        };
        let store = store_with(vec![("t1", TaskState::LocalAgent(existing))]);

        let incoming = LocalAgentTaskState {
            notified: true,
            start_time_ms: 99,
            progress: Some(crate::tasks::local_agent_task::AgentProgress {
                tool_use_count: 3,
                ..Default::default()
            }),
            ..local_agent_task_state_for_test("t1", "completed")
        };
        register_task(TaskState::LocalAgent(incoming), &store);
        let state = store.get();
        let TaskState::LocalAgent(merged) = state.tasks.get("t1").unwrap().as_ref() else {
            panic!("expected LocalAgent");
        };
        assert!(merged.retain, "merge-listed field preserved");
        assert_eq!(merged.start_time_ms, 5);
        assert!(merged.disk_loaded);
        assert_eq!(merged.pending_messages, vec!["queued".to_string()]);
        assert_eq!(merged.messages.len(), 1);
        assert_eq!(merged.status, "completed", "new state wins elsewhere");
        assert!(merged.notified);
        assert_eq!(
            merged
                .progress
                .as_ref()
                .map(|progress| progress.tool_use_count),
            Some(3),
            "progress is NOT merge-listed — the new value wins"
        );

        // CC :88 — `'retain' in existing` false: the new state replaces
        // wholesale.
        let store = store_with(vec![("t2", other_task("t2", "running", false))]);
        register_task(other_task("t2", "completed", true), &store);
        assert_eq!(
            *store.get().tasks.get("t2").unwrap().as_ref(),
            other_task("t2", "completed", true),
            "no merge without an existing retain field"
        );
    }

    #[test]
    fn evict_terminal_task_guards_match_cc_131_to_140() {
        // :132 — non-terminal stays.
        let store = store_with(vec![("t1", other_task("t1", "running", true))]);
        evict_terminal_task("t1", &store);
        assert!(store.get().tasks.contains_key("t1"));

        // :133 — terminal but not notified stays.
        let store = store_with(vec![("t1", other_task("t1", "completed", false))]);
        evict_terminal_task("t1", &store);
        assert!(store.get().tasks.contains_key("t1"));

        // :141-142 — terminal + notified is removed.
        let store = store_with(vec![("t1", other_task("t1", "completed", true))]);
        evict_terminal_task("t1", &store);
        assert!(!store.get().tasks.contains_key("t1"));

        // :131 — missing id: Same (no install).
        let revision_before = store.revision();
        evict_terminal_task("t1", &store);
        assert_eq!(store.revision(), revision_before);
    }

    #[test]
    fn evict_terminal_task_honors_retain_grace_window_like_cc_138() {
        let make = |evict_after: Option<u64>| {
            TaskState::LocalAgent(LocalAgentTaskState {
                notified: true,
                evict_after,
                ..local_agent_task_state_for_test("t1", "killed")
            })
        };
        // `evictAfter ?? Infinity` — retain present, no deadline → blocked.
        let store = store_with(vec![("t1", make(None))]);
        evict_terminal_task("t1", &store);
        assert!(store.get().tasks.contains_key("t1"));

        // Future deadline → blocked.
        let store = store_with(vec![("t1", make(Some(now_ms() + PANEL_GRACE_MS)))]);
        evict_terminal_task("t1", &store);
        assert!(store.get().tasks.contains_key("t1"));

        // Past deadline → evicted.
        let store = store_with(vec![("t1", make(Some(now_ms().saturating_sub(1))))]);
        evict_terminal_task("t1", &store);
        assert!(!store.get().tasks.contains_key("t1"));
    }
}
