//! Maps to: CC `components/permissions/FilePermissionDialog/usePermissionHandler.ts`.
//!
//! CC's handlers answer the row themselves (`onDone()`, then
//! `toolUseConfirm.onAllow(...)` or `onReject(); toolUseConfirm.onReject(...)`).
//! Here the answer is the `PermissionPromptResponse` each handler returns,
//! which the dialog hands up for the REPL to apply; `handleReject`'s
//! `onReject()` is called by `use_file_permission_dialog`'s `on_change`
//! before it hands the answer up. The unary and analytics
//! events (`logPermissionEvent`, `tengu_accept_submitted`,
//! `tengu_reject_submitted`) are not sent.

use super::FileOperationType;
use super::permission_options::{PermissionOption, PermissionSessionScope};
use crate::tool::ToolPermissionContext;
use crate::types::permissions::{
    PermissionBehavior, PermissionPromptChoice, PermissionPromptResponse, PermissionRuleValue,
    PermissionUpdate, PermissionUpdateDestination,
};

pub use crate::tools::file_edit_tool::constants::{
    CLAUDE_FOLDER_PERMISSION_PATTERN, FILE_EDIT_TOOL_NAME, GLOBAL_CLAUDE_FOLDER_PERMISSION_PATTERN,
};

/// Maps to: CC `PermissionHandlerParams` (`:44-54`), the fields the handlers
/// read to shape the answer. `path` is CC's `string | null`, carried as the
/// empty string.
pub struct PermissionHandlerParams<'a> {
    pub path: &'a str,
    pub tool_permission_context: &'a ToolPermissionContext,
    pub operation_type: FileOperationType,
}

/// Maps to: CC `PermissionHandlerOptions` (`:56-61`). `has_feedback` and
/// `entered_feedback_mode` feed only the unsent events.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PermissionHandlerOptions {
    pub has_feedback: bool,
    pub feedback: Option<String>,
    pub entered_feedback_mode: bool,
    pub scope: Option<PermissionSessionScope>,
}

/// Maps to: CC `handleAcceptOnce` (`:63-85`):
/// `toolUseConfirm.onAllow(toolUseConfirm.input, [], options?.feedback)`.
fn handle_accept_once(
    _params: &PermissionHandlerParams<'_>,
    options: PermissionHandlerOptions,
) -> PermissionPromptResponse {
    let response = PermissionPromptResponse::new(PermissionPromptChoice::AllowOnce)
        .with_permission_updates(Vec::new());
    match options.feedback {
        Some(feedback) => response.with_feedback(feedback),
        None => response,
    }
}

/// Maps to: CC `handleAcceptSession` (`:87-139`): a `.claude` scope allows
/// edits to that folder for the session; otherwise the path's
/// `generateSuggestions`, none without a path. No feedback either way.
fn handle_accept_session(
    params: &PermissionHandlerParams<'_>,
    options: PermissionHandlerOptions,
) -> PermissionPromptResponse {
    let suggestions = match options.scope {
        Some(scope) => vec![claude_folder_permission_update(scope)],
        None if !params.path.is_empty() => super::generate_file_permission_suggestions(
            params.path,
            params.operation_type,
            params.tool_permission_context,
        ),
        None => Vec::new(),
    };
    PermissionPromptResponse::new(PermissionPromptChoice::AlwaysAllow)
        .with_permission_updates(suggestions)
}

/// Maps to: CC `handleReject` (`:141-176`):
/// `toolUseConfirm.onReject(options?.feedback)` (its `onReject()` is the
/// hook's, see the module doc).
fn handle_reject(
    _params: &PermissionHandlerParams<'_>,
    options: PermissionHandlerOptions,
) -> PermissionPromptResponse {
    let response = PermissionPromptResponse::new(PermissionPromptChoice::Deny);
    match options.feedback {
        Some(feedback) => response.with_feedback(feedback),
        None => response,
    }
}

/// Maps to: CC `usePermissionHandler.ts:105-129`, the session rule for the
/// `.claude` scopes: `Edit(<pattern>)` allowed for the session.
pub fn claude_folder_permission_update(scope: PermissionSessionScope) -> PermissionUpdate {
    let pattern = match scope {
        PermissionSessionScope::ClaudeFolder => CLAUDE_FOLDER_PERMISSION_PATTERN,
        PermissionSessionScope::GlobalClaudeFolder => GLOBAL_CLAUDE_FOLDER_PERMISSION_PATTERN,
    };
    PermissionUpdate::AddRules {
        destination: PermissionUpdateDestination::Session,
        behavior: PermissionBehavior::Allow,
        rules: vec![PermissionRuleValue::new(
            FILE_EDIT_TOOL_NAME,
            Some(pattern.to_string()),
        )],
    }
}

/// Maps to: CC `PERMISSION_HANDLERS[option.type](params, options)`
/// (`:178-185`).
pub fn handle_permission_option(
    option: &PermissionOption,
    params: &PermissionHandlerParams<'_>,
    options: PermissionHandlerOptions,
) -> PermissionPromptResponse {
    match option {
        PermissionOption::AcceptOnce => handle_accept_once(params, options),
        PermissionOption::AcceptSession { .. } => handle_accept_session(params, options),
        PermissionOption::Reject => handle_reject(params, options),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(context: &ToolPermissionContext) -> PermissionHandlerParams<'_> {
        PermissionHandlerParams {
            path: "",
            tool_permission_context: context,
            operation_type: FileOperationType::Write,
        }
    }

    /// The whole response a handler should give, every field spelled out.
    fn expected(
        choice: PermissionPromptChoice,
        permission_updates: Vec<PermissionUpdate>,
        permission_updates_explicit: bool,
        feedback: Option<&str>,
    ) -> PermissionPromptResponse {
        PermissionPromptResponse {
            choice,
            updated_input: None,
            permission_updates,
            feedback: feedback.map(str::to_string),
            content_blocks: Vec::new(),
            permission_updates_explicit,
            decision_message: None,
            decision_reason: None,
            tool_use_id: None,
            user_modified: None,
        }
    }

    /// CC `:84`, `:175`: accept-once and reject carry the feedback; accept
    /// once passes an explicit empty update list.
    #[test]
    fn permission_handler_accept_once_and_reject_forward_feedback() {
        let context = ToolPermissionContext::default();
        let accept = handle_permission_option(
            &PermissionOption::AcceptOnce,
            &params(&context),
            PermissionHandlerOptions {
                feedback: Some("continue".to_string()),
                ..PermissionHandlerOptions::default()
            },
        );
        assert_eq!(
            accept,
            expected(
                PermissionPromptChoice::AllowOnce,
                Vec::new(),
                true,
                Some("continue")
            )
        );

        let reject = handle_permission_option(
            &PermissionOption::Reject,
            &params(&context),
            PermissionHandlerOptions {
                feedback: Some("try differently".to_string()),
                ..PermissionHandlerOptions::default()
            },
        );
        assert_eq!(
            reject,
            expected(
                PermissionPromptChoice::Deny,
                Vec::new(),
                false,
                Some("try differently")
            )
        );
    }

    /// CC `:105-129`: the `.claude` scopes allow the folder's pattern for the
    /// session, the global one its own pattern; `:131-138`: without a scope or
    /// a path, no updates — explicitly.
    #[test]
    fn permission_handler_accept_session_uses_the_scope_or_the_path() {
        let context = ToolPermissionContext::default();
        for (scope, pattern) in [
            (
                PermissionSessionScope::ClaudeFolder,
                CLAUDE_FOLDER_PERMISSION_PATTERN,
            ),
            (
                PermissionSessionScope::GlobalClaudeFolder,
                GLOBAL_CLAUDE_FOLDER_PERMISSION_PATTERN,
            ),
        ] {
            let response = handle_permission_option(
                &PermissionOption::AcceptSession {
                    scope: Some(scope.clone()),
                },
                &params(&context),
                PermissionHandlerOptions {
                    scope: Some(scope),
                    feedback: Some("ignored".to_string()),
                    ..PermissionHandlerOptions::default()
                },
            );
            assert_eq!(
                response,
                expected(
                    PermissionPromptChoice::AlwaysAllow,
                    vec![PermissionUpdate::AddRules {
                        destination: PermissionUpdateDestination::Session,
                        behavior: PermissionBehavior::Allow,
                        rules: vec![PermissionRuleValue::new(
                            FILE_EDIT_TOOL_NAME,
                            Some(pattern.to_string())
                        )],
                    }],
                    true,
                    None
                )
            );
        }

        let no_path = handle_permission_option(
            &PermissionOption::AcceptSession { scope: None },
            &params(&context),
            PermissionHandlerOptions::default(),
        );
        assert_eq!(
            no_path,
            expected(PermissionPromptChoice::AlwaysAllow, Vec::new(), true, None)
        );
    }
}
