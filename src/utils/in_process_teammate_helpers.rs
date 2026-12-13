//! Maps to: CC `utils/inProcessTeammateHelpers.ts` — in-process teammate
//! lookups and plan-approval task state, used by the inbox poller
//! (`useInboxPoller.ts:638-652`) and ExitPlanMode
//! (`ExitPlanModeV2Tool.ts:297-302`). ExitPlanMode's mark goes through the
//! teammate's own `setAppState`, which in CC is a no-op for an in-process
//! teammate (`isAsync` → `shareSetAppState: false`), so in 2.1.88
//! `awaitingPlanApproval` never becomes true and the poller's reset finds it
//! false.

use crate::state::app_state_store::AppState;
use crate::state::store::AppStore;
use crate::tasks::in_process_teammate_task::{is_in_process_teammate_task, update_task_state};

/// Maps to: CC `findInProcessTeammateTaskId` (`:33-46`): the first
/// in-process teammate task whose agent name matches.
pub fn find_in_process_teammate_task_id(agent_name: &str, app_state: &AppState) -> Option<String> {
    app_state.tasks.values().find_map(|task| {
        is_in_process_teammate_task(task)
            .filter(|teammate| teammate.identity.agent_name == agent_name)
            .map(|teammate| teammate.task_id.clone())
    })
}

/// Maps to: CC `setAwaitingPlanApproval` (`:55-64`). CC's updater spreads a
/// new task object every time, so the write always lands.
pub fn set_awaiting_plan_approval(task_id: &str, set_app_state: &AppStore, awaiting: bool) {
    update_task_state(task_id, set_app_state, |task| {
        let mut next = task.clone();
        next.awaiting_plan_approval = awaiting;
        Some(next)
    });
}

/// Maps to: CC `handlePlanApprovalResponse` (`:77-83`): resets
/// `awaitingPlanApproval`. The response's `permissionMode` is the agent
/// loop's to apply, not this function's.
pub fn handle_plan_approval_response(
    task_id: &str,
    _response: &serde_json::Value,
    set_app_state: &AppStore,
) {
    set_awaiting_plan_approval(task_id, set_app_state, false);
}

/// Maps to: CC `isPermissionRelatedResponse` (`:97-102`): a tool or sandbox
/// permission response.
pub fn is_permission_related_response(message_text: &str) -> bool {
    crate::utils::teammate_mailbox::is_permission_response(message_text).is_some()
        || crate::utils::teammate_mailbox::is_sandbox_permission_response(message_text).is_some()
}
