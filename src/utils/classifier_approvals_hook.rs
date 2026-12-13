//! Maps to: CC `utils/classifierApprovalsHook.ts`.
//!
//! Official Claude Code exposes a tiny React hook around the pure
//! `classifierApprovals` external store. Cometix's iocraft rendering does not
//! have React's `useSyncExternalStore`; this boundary preserves the official
//! file/function split and reads the same process-wide checking store on each
//! render.

use iocraft::prelude::Hooks;

/// Maps to CC `useIsClassifierChecking(toolUseID)`.
pub fn use_is_classifier_checking(_hooks: &Hooks, tool_use_id: &str) -> bool {
    crate::utils::classifier_approvals::is_classifier_checking(tool_use_id)
}
