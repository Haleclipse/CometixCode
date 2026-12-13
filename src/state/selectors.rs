//! Maps to: CC `state/selectors.ts`.
//!
//! Pure derived views over [`AppState`]. Keep side-effect free.

use super::app_state_store::AppState;
use crate::tasks::in_process_teammate_task::{
    InProcessTeammateTaskState, is_in_process_teammate_task,
};
use crate::tasks::local_agent_task::{LocalAgentTaskState, is_local_agent_task};

/// Maps to: CC `getViewedTeammateTask`.
pub fn get_viewed_teammate_task(app_state: &AppState) -> Option<&InProcessTeammateTaskState> {
    let task_id = app_state.viewing_agent_task_id.as_deref()?;
    app_state
        .tasks
        .get(task_id)
        .and_then(|task| is_in_process_teammate_task(task))
}

/// Maps to: CC `ActiveAgentForInput`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActiveAgentForInput<'a> {
    Leader,
    Viewed {
        task: &'a InProcessTeammateTaskState,
    },
    NamedAgent {
        task: &'a LocalAgentTaskState,
    },
}

/// Maps to: CC `getActiveAgentForInput`.
pub fn get_active_agent_for_input(app_state: &AppState) -> ActiveAgentForInput<'_> {
    if let Some(task) = get_viewed_teammate_task(app_state) {
        return ActiveAgentForInput::Viewed { task };
    }

    if let Some(task) = app_state
        .viewing_agent_task_id
        .as_deref()
        .and_then(|task_id| app_state.tasks.get(task_id))
        .and_then(|task| is_local_agent_task(task))
    {
        return ActiveAgentForInput::NamedAgent { task };
    }

    ActiveAgentForInput::Leader
}
