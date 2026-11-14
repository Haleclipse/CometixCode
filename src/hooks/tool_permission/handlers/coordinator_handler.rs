//! Maps to: CC `hooks/toolPermission/handlers/coordinatorHandler.ts`.

use crate::types::permissions::PromptDecision;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AutomatedPermissionCheck {
    #[default]
    Unresolved,
    Resolved(PromptDecision),
    Failed(String),
}

/// Maps to: CC `coordinatorHandler.ts:26-63` `handleCoordinatorPermission` —
/// for an asker whose context says `awaitAutomatedChecksBeforeDialog` (a
/// background agent that may still prompt, `runAgent.ts:458-463`), the
/// automated checks are awaited before any dialog, so the user is only
/// interrupted when they cannot decide.
///
/// The hooks run first (`ctx.runHooks`). The classifier comes second
/// (`BASH_CLASSIFIER` → `ctx.tryClassifier`), which settles nothing without a
/// `pendingClassifierCheck`; `isClassifierPermissionsEnabled()` is false here
/// (`utils/permissions/bash_classifier.rs`), so none is ever built. `None`
/// falls through to the dialog, whose background hooks then do not run again
/// (`interactiveHandler.ts:411`).
pub(crate) async fn handle_coordinator_permission(
    request: &crate::types::permissions::PermissionRequest,
    context: &crate::tool::ToolUseContext,
    set_tool_permission_context: &crate::utils::swarm::leader_permission_bridge::SetToolPermissionContextFn,
) -> Option<crate::types::permissions::PermissionDecision> {
    crate::hooks::tool_permission::permission_context::run_hooks(
        request,
        context,
        set_tool_permission_context,
    )
    .await
}
