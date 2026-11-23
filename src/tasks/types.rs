//! The task state union and its union-wide predicates.
//!
//! Maps to: CC `tasks/types.ts`.

/// Read-only stub for the task types not yet ported to their own variant
/// (CC `tasks/types.ts`: remote agent, workflow, monitor MCP).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskStateOther {
    pub id: String,
    pub task_type: String,
    pub status: String,
    pub description: String,
    /// Maps to: CC `TaskStateBase.isBackgrounded`.
    /// - `None` — field absent → never kill on `/clear` (CC `'isBackgrounded' in task`)
    /// - `Some(false)` — foreground → kill+remove on `/clear`
    /// - `Some(true)` — background → preserve
    pub is_backgrounded: Option<bool>,
    /// Maps to: CC `TaskStateBase.notified` — set once the model has consumed
    /// the terminal result; eviction guard (`utils/task/framework.ts:133`).
    pub notified: bool,
}

/// Maps to: CC `tasks/types.ts:12-19` `TaskState`, the union `AppState.tasks`
/// holds (`AppStateStore.ts:17` imports it from here).
///
/// `Eq` matters beyond comparisons: `Arc<T>: PartialEq` checks pointer
/// identity first only when `T: Eq`, and the AppState selectors compare the
/// whole task map on every store revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskState {
    /// Maps to CC `tasks/InProcessTeammateTask/types.ts::InProcessTeammateTaskState`.
    InProcessTeammate(crate::tasks::in_process_teammate_task::InProcessTeammateTaskState),
    /// Maps to CC `tasks/LocalShellTask/guards.ts::LocalShellTaskState`.
    LocalShell(crate::tasks::local_shell_task::guards::LocalShellTaskState),
    /// Maps to CC `tasks/LocalAgentTask/LocalAgentTask.tsx::LocalAgentTaskState`
    /// (main-session tasks included, `LocalMainSessionTask.ts:54-57`).
    LocalAgent(crate::tasks::local_agent_task::LocalAgentTaskState),
    /// Maps to CC `tasks/DreamTask/DreamTask.ts::DreamTaskState`.
    Dream(crate::tasks::dream_task::DreamTaskState),
    Other(TaskStateOther),
}

impl TaskState {
    pub fn id(&self) -> &str {
        match self {
            Self::InProcessTeammate(task) => task.task_id.as_str(),
            Self::LocalShell(task) => task.id.as_str(),
            Self::LocalAgent(task) => task.task_id.as_str(),
            Self::Dream(task) => task.id.as_str(),
            Self::Other(task) => task.id.as_str(),
        }
    }

    /// CC `TaskStateBase.status` (`Task.ts`), read off any union member.
    pub fn status(&self) -> &str {
        match self {
            Self::InProcessTeammate(task) => task.status.as_str(),
            Self::LocalShell(task) => task.status.as_str(),
            Self::LocalAgent(task) => task.status.as_str(),
            Self::Dream(task) => task.status.as_str(),
            Self::Other(task) => task.status.as_str(),
        }
    }

    /// CC `TaskStateBase.type`.
    pub fn task_type(&self) -> &str {
        match self {
            Self::InProcessTeammate(task) => task.task_type.as_str(),
            Self::LocalShell(task) => task.task_type.as_str(),
            Self::LocalAgent(task) => task.task_type.as_str(),
            Self::Dream(task) => task.task_type.as_str(),
            Self::Other(task) => task.task_type.as_str(),
        }
    }

    /// CC `TaskStateBase.toolUseId` (`Task.ts:50`), which only some task
    /// types set.
    pub fn tool_use_id(&self) -> Option<&str> {
        match self {
            Self::InProcessTeammate(task) => task.tool_use_id.as_deref(),
            Self::LocalShell(task) => task.tool_use_id.as_deref(),
            Self::LocalAgent(task) => task.tool_use_id.as_deref(),
            Self::Dream(_) | Self::Other(_) => None,
        }
    }

    /// CC `'prompt' in task ? task.prompt : undefined`
    /// (`utils/task/framework.ts:115`): the task types that hold a prompt.
    pub fn prompt(&self) -> Option<&str> {
        match self {
            Self::InProcessTeammate(task) => Some(task.prompt.as_str()),
            Self::LocalAgent(task) => Some(task.prompt.as_str()),
            Self::LocalShell(_) | Self::Dream(_) | Self::Other(_) => None,
        }
    }

    /// CC `TaskStateBase.description`.
    pub fn description(&self) -> &str {
        match self {
            Self::InProcessTeammate(task) => task.description.as_str(),
            Self::LocalShell(task) => task.description.as_str(),
            Self::LocalAgent(task) => task.description.as_str(),
            Self::Dream(task) => task.description.as_str(),
            Self::Other(task) => task.description.as_str(),
        }
    }
}

/// Maps to: CC `tasks/types.ts:37-46` `isBackgroundTask` — a task shows in the
/// background-tasks indicator iff:
/// 1. its status is `running` or `pending`, and
/// 2. it has not opted out via `isBackgrounded === false` (foreground tasks
///    are not yet "background tasks"; CC `:42` narrows with
///    `'isBackgrounded' in task`).
pub fn is_background_task(task: &TaskState) -> bool {
    let status = task.status();
    if status != "running" && status != "pending" {
        return false;
    }
    // CC `:42` — `'isBackgrounded' in task && task.isBackgrounded === false`.
    // The field always exists on LocalShell and LocalAgent (plain bool), is
    // optional on the `Other` stub (`None` = field absent), and never exists
    // on the teammate or dream states.
    match task {
        TaskState::LocalShell(task) => task.is_backgrounded,
        TaskState::LocalAgent(task) => task.is_backgrounded,
        TaskState::Other(task) => task.is_backgrounded != Some(false),
        TaskState::InProcessTeammate(_) | TaskState::Dream(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn other(status: &str, is_backgrounded: Option<bool>) -> TaskState {
        TaskState::Other(TaskStateOther {
            id: "t1".to_string(),
            task_type: "remote_agent".to_string(),
            status: status.to_string(),
            description: String::new(),
            is_backgrounded,
            notified: false,
        })
    }

    /// Dropping `Eq` from any variant compiles everywhere else but silently
    /// turns every `Arc<TaskState>` comparison into a deep one.
    #[test]
    fn task_state_is_eq_so_arc_comparisons_check_identity_first() {
        fn assert_eq<T: Eq>() {}
        assert_eq::<TaskState>();
    }

    #[test]
    fn is_background_task_matches_cc_status_and_foreground_gates() {
        // CC types.ts:38-40 — running|pending only.
        assert!(is_background_task(&other("running", Some(true))));
        assert!(is_background_task(&other("pending", Some(true))));
        assert!(!is_background_task(&other("completed", Some(true))));
        assert!(!is_background_task(&other("failed", Some(true))));
        assert!(!is_background_task(&other("killed", Some(true))));
        // CC types.ts:42-44 — foreground excluded; absent field passes.
        assert!(!is_background_task(&other("running", Some(false))));
        assert!(is_background_task(&other("running", None)));
    }
}
