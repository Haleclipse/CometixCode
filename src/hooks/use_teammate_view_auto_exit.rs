//! Maps to: CC `hooks/useTeammateViewAutoExit.ts`.
//!
//! Leaves a teammate's transcript when the teammate is killed or fails, or
//! when the viewed task is evicted. A teammate that completed stays in view
//! so its transcript can be read through.

use crate::state::teammate_view_helpers::exit_teammate_view;
use crate::tasks::in_process_teammate_task::is_in_process_teammate_task;
use iocraft::prelude::*;

/// Maps to: CC `:11-63 useTeammateViewAutoExit()`. CC selects only the viewed
/// task so other teammates' updates do not re-render; this selects only what
/// the effect reads of it: whether it exists and, for a teammate, its status
/// and error.
pub fn use_teammate_view_auto_exit(hooks: &mut Hooks) {
    let store = crate::state::app_state::use_set_app_state(hooks);
    let viewing_agent_task_id =
        crate::state::app_state::use_app_state(hooks, |state| state.viewing_agent_task_id.clone());
    let viewed = crate::state::app_state::use_app_state(hooks, |state| {
        let task = state
            .viewing_agent_task_id
            .as_ref()
            .and_then(|task_id| state.tasks.get(task_id));
        let teammate = task
            .and_then(|task| is_in_process_teammate_task(task))
            .map(|teammate| (teammate.status.clone(), teammate.error.clone()));
        (task.is_some(), teammate)
    });
    hooks.use_effect(
        {
            let viewing_agent_task_id = viewing_agent_task_id.clone();
            let (task_exists, viewed_teammate) = viewed.clone();
            move || {
                // CC `:31-34`: not viewing any agent.
                if viewing_agent_task_id.is_none() {
                    return;
                }
                // CC `:36-42`: evicted from under the view. A local agent
                // exists without being a teammate, so it is not ejected.
                if !task_exists {
                    exit_teammate_view(&store);
                    return;
                }
                // CC `:43-45`: the status checks are the teammate's only.
                let Some((status, error)) = viewed_teammate else {
                    return;
                };
                // CC `:47-58`.
                if status == "killed"
                    || status == "failed"
                    || error.as_deref().is_some_and(|error| !error.is_empty())
                    || (status != "running" && status != "completed" && status != "pending")
                {
                    exit_teammate_view(&store);
                }
            }
        },
        (viewing_agent_task_id, viewed),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::app_state_store::AppState;
    use crate::state::store::AppStore;
    use crate::state::teammate_view_helpers::enter_teammate_view;
    use crate::tasks::types::TaskState;
    use futures::StreamExt;
    use std::sync::Arc;

    /// The hook under test, with the view and the viewed task's status on
    /// screen.
    #[component]
    fn AutoExitProbe(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        use_teammate_view_auto_exit(&mut hooks);
        let shown = crate::state::app_state::use_app_state(&mut hooks, |state| {
            let status = state
                .tasks
                .values()
                .map(|task| task.status().to_string())
                .collect::<Vec<_>>();
            format!(
                "viewing={:?} statuses={status:?}",
                state.viewing_agent_task_id
            )
        });
        element!(Text(content: shown))
    }

    fn store_with(task_id: &str, task: TaskState) -> AppStore {
        let mut state = AppState::default();
        Arc::make_mut(&mut state.tasks).insert(task_id.to_string(), Arc::new(task));
        let store = AppStore::new(state, None);
        enter_teammate_view(task_id, &store);
        store
    }

    fn set_status(store: &AppStore, task_id: &str, status: &str) {
        store.replace_with(|state| {
            if let Some(task) = Arc::make_mut(&mut state.tasks).get_mut(task_id) {
                match Arc::make_mut(task) {
                    TaskState::InProcessTeammate(task) => task.status = status.to_string(),
                    TaskState::LocalAgent(task) => task.status = status.to_string(),
                    _ => {}
                }
            }
        });
    }

    async fn frame_with(
        frames: &mut std::pin::Pin<Box<impl futures::Stream<Item = Canvas>>>,
        expected: &str,
    ) -> String {
        loop {
            let frame = frames.next().await.expect("the probe ended").to_string();
            if frame.contains(expected) {
                return frame;
            }
        }
    }

    fn probe(store: &AppStore) -> AnyElement<'static> {
        element! {
            crate::state::app_state::AppStateProvider(
                prebuilt_store: Some(store.clone()),
                children: crate::state::app_state::ProviderChildren::new(|| {
                    element!(AutoExitProbe).into_any()
                }),
            )
        }
        .into_any()
    }

    /// CC `:47-58`: a teammate that completed stays in view; one that is
    /// killed takes the view back to the leader.
    #[tokio::test(flavor = "current_thread")]
    async fn a_killed_teammate_leaves_its_transcript_a_completed_one_stays_like_official() {
        let store = store_with(
            "task-a",
            TaskState::InProcessTeammate(
                crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                    "task-a", "alpha", "team",
                ),
            ),
        );
        let mut app = probe(&store);
        let mut frames = Box::pin(
            app.mock_terminal_render_loop(MockTerminalConfig::default().with_size(120, 4)),
        );
        frame_with(
            &mut frames,
            "viewing=Some(\"task-a\") statuses=[\"running\"]",
        )
        .await;
        set_status(&store, "task-a", "completed");
        frame_with(
            &mut frames,
            "viewing=Some(\"task-a\") statuses=[\"completed\"]",
        )
        .await;
        // Still in view once the effect for `completed` has run.
        set_status(&store, "task-a", "pending");
        frame_with(
            &mut frames,
            "viewing=Some(\"task-a\") statuses=[\"pending\"]",
        )
        .await;
        set_status(&store, "task-a", "killed");
        frame_with(&mut frames, "viewing=None statuses=[\"killed\"]").await;
    }

    /// CC `:36-45`: an evicted task takes the view back; a local agent is not
    /// ejected by its status.
    #[tokio::test(flavor = "current_thread")]
    async fn an_evicted_task_leaves_the_view_a_failed_local_agent_stays_like_official() {
        let store = store_with(
            "agent-1",
            TaskState::LocalAgent(
                crate::tasks::local_agent_task::local_agent_task_state_for_test(
                    "agent-1", "running",
                ),
            ),
        );
        let mut app = probe(&store);
        let mut frames = Box::pin(
            app.mock_terminal_render_loop(MockTerminalConfig::default().with_size(120, 4)),
        );
        frame_with(
            &mut frames,
            "viewing=Some(\"agent-1\") statuses=[\"running\"]",
        )
        .await;
        set_status(&store, "agent-1", "failed");
        frame_with(
            &mut frames,
            "viewing=Some(\"agent-1\") statuses=[\"failed\"]",
        )
        .await;
        // Still in view once the effect for `failed` has run.
        set_status(&store, "agent-1", "killed");
        frame_with(
            &mut frames,
            "viewing=Some(\"agent-1\") statuses=[\"killed\"]",
        )
        .await;
        store.replace_with(|state| {
            Arc::make_mut(&mut state.tasks).remove("agent-1");
        });
        frame_with(&mut frames, "viewing=None statuses=[]").await;
    }
}
