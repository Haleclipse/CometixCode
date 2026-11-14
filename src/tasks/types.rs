//! The task state union and its union-wide predicates.
//!
//! Maps to: CC `tasks/types.ts`.

/// Read-only stub for non-teammate task types until registries dissolve into a
/// unified `TaskState` (CC `tasks/types.ts`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskStateOther {
    pub id: String,
    /// `"local_bash"` | `"local_agent"` | …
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
    /// P4 (2026-08-02): added for `evict_terminal_task` guard parity.
    pub notified: bool,
    /// Maps to: CC `LocalAgentTaskState.retain` — `None` = field absent, so
    /// CC's `'retain' in task` narrowing (utils/task/framework.ts:138) is
    /// false and the panel grace window does not apply.
    /// P4 (2026-08-02): added for `evict_terminal_task` guard parity.
    /// Producer: the local_agent registry mirror
    /// (`tasks/local_agent_task.rs::mirror_task_to_app_state`) always writes
    /// `Some(_)` — CC `LocalAgentTask.tsx:191` declares `retain: boolean` as
    /// a required field (created `retain: false`), so a mirrored local_agent
    /// task always has the field present.
    pub retain: Option<bool>,
    /// Maps to: CC `LocalAgentTaskState.evictAfter` (epoch ms) — panel grace
    /// deadline; `None` = unset (CC `task.evictAfter ?? Infinity`,
    /// utils/task/framework.ts:138).
    /// P4 (2026-08-02): added for `evict_terminal_task` guard parity.
    /// Producer: the local_agent registry mirror projects the registry's
    /// terminal-transition deadline (CC `LocalAgentTask.tsx:379/:526/:556`).
    pub evict_after: Option<u64>,
    /// Maps to: CC `LocalAgentTaskState.progress` (`LocalAgentTask.tsx:178`)
    /// — two-field projection (`progress.toolUseCount`); SEAM: the full
    /// progress object (activities, summary) lands with a future
    /// `TaskState::LocalAgent` variant.
    pub progress_tool_uses: Option<usize>,
    /// Maps to: CC `LocalAgentTaskState.progress` (`LocalAgentTask.tsx:178`)
    /// — two-field projection (`progress.tokenCount`); same SEAM as
    /// [`Self::progress_tool_uses`].
    pub progress_tokens: Option<u64>,
}

/// Maps to: CC `tasks/types.ts:12-19` `TaskState`, the union `AppState.tasks`
/// holds (`AppStateStore.ts:17` imports it from here).
/// In-process teammate entries carry the spinner/UI snapshot subset until the
/// full `InProcessTeammateTaskState` (with abort controllers / messages) lives
/// here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskState {
    InProcessTeammate(crate::components::spinner::teammate_tree::TeammateTaskSnapshot),
    /// Maps to CC `tasks/LocalShellTask/guards.ts::LocalShellTaskState`.
    LocalShell(crate::tasks::local_shell_task::guards::LocalShellTaskState),
    /// Maps to CC `tasks/DreamTask/DreamTask.ts::DreamTaskState`.
    Dream(crate::tasks::dream_task::DreamTaskState),
    Other(TaskStateOther),
}

impl TaskState {
    pub fn id(&self) -> &str {
        match self {
            Self::InProcessTeammate(task) => task.id.as_str(),
            Self::LocalShell(task) => task.id.as_str(),
            Self::Dream(task) => task.id.as_str(),
            Self::Other(task) => task.id.as_str(),
        }
    }

    pub fn as_in_process_teammate(
        &self,
    ) -> Option<&crate::components::spinner::teammate_tree::TeammateTaskSnapshot> {
        match self {
            Self::InProcessTeammate(task) => Some(task),
            Self::LocalShell(_) | Self::Dream(_) | Self::Other(_) => None,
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
    let status = match task {
        TaskState::InProcessTeammate(task) => task.status.as_str(),
        TaskState::LocalShell(task) => task.status.as_str(),
        TaskState::Dream(task) => task.status.as_str(),
        TaskState::Other(task) => task.status.as_str(),
    };
    if status != "running" && status != "pending" {
        return false;
    }
    // CC `:42` — `'isBackgrounded' in task && task.isBackgrounded === false`.
    // The field always exists on LocalShell (plain bool), is optional on the
    // `Other` stub (`None` = field absent), and never exists on the teammate
    // or dream states.
    match task {
        TaskState::LocalShell(task) => task.is_backgrounded,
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
            task_type: "local_agent".to_string(),
            status: status.to_string(),
            description: String::new(),
            is_backgrounded,
            notified: false,
            retain: Some(false),
            evict_after: None,
            progress_tool_uses: None,
            progress_tokens: None,
        })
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
