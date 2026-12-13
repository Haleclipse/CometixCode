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
