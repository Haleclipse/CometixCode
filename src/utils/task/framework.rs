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

/// Maps to: CC `utils/task/framework.ts:158-206` `generateTaskAttachments`,
/// whose attachments are always none: what it leaves to
/// [`apply_task_offsets_and_evictions`] is the tasks that ended and were
/// notified. CC also reads each running task's new output there, only to move
/// its `outputOffset`, which nothing else reads; neither is ported.
pub fn generate_task_attachments(state: &crate::state::app_state_store::AppState) -> Vec<String> {
    state
        .tasks
        .values()
        .filter(|task| task_notified(task) && is_terminal_task_status(task))
        .map(|task| task.id().to_string())
        .collect()
}

/// Maps to: CC `utils/task/framework.ts:213-249` `applyTaskOffsetsAndEvictions`,
/// in one store write. Each task is judged again as it is now: a resume may
/// have replaced it (`:236-240`), and a local agent still has its panel grace
/// (`:241-243`).
pub fn apply_task_offsets_and_evictions(
    app_store: &crate::tool::AppStoreRef,
    evicted_task_ids: &[String],
) {
    if evicted_task_ids.is_empty() {
        return;
    }
    app_store.set_app_state_decided(|prev| {
        let now = now_ms();
        let evicted = evicted_task_ids
            .iter()
            .filter(|id| {
                prev.tasks.get(*id).is_some_and(|task| {
                    is_terminal_task_status(task)
                        && task_notified(task)
                        && !matches!(
                            task.as_ref(),
                            TaskState::LocalAgent(agent)
                                if agent.evict_after.is_none_or(|deadline| deadline > now)
                        )
                })
            })
            .collect::<Vec<_>>();
        if evicted.is_empty() {
            return UpdateDecision::Same(());
        }
        let mut next = (**prev).clone();
        let tasks = Arc::make_mut(&mut next.tasks);
        for id in evicted {
            tasks.remove(id);
        }
        UpdateDecision::Replace {
            next: Arc::new(next),
            result: (),
        }
    });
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
    use crate::tasks::local_agent_task::local_agent_task_state_for_test;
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
}
