//! PreToolUse hook execution.
//! Maps to: CC utils/hooks.ts:3394-3436 (executePreToolHooks).
//!
//! Runs matched hooks before a tool executes. Hooks can approve, deny,
//! or modify the tool input. Returns a stream of HookResults.

use super::{HookBatch, HookContext, HookEvent, HookResult, RegisteredHooks};

/// Maps to: CC `utils/hooks.ts:3394-3436#executePreToolHooks`.
pub async fn execute_pre_tool_hooks(
    config: &RegisteredHooks,
    tool_name: &str,
    tool_use_id: &str,
    tool_input: &serde_json::Value,
    hook_context: &HookContext,
    base_env: Vec<(String, String)>,
    abort_controller: Option<&crate::tool::AbortController>,
    on_progress: Option<&(dyn Fn(crate::types::hooks::HookProgress) + Send + Sync)>,
    tool_use_context: Option<&crate::tool::ToolUseContext>,
) -> HookBatch<HookResult> {
    crate::utils::debug::log_for_debugging(&format!(
        "executePreToolHooks called for tool: {tool_name}"
    ));
    // Maps to: CC `hooks.ts:3418-3424` — the base spread plus exactly four
    // event keys, matching `PreToolUseHookInputSchema`
    // (`entrypoints/sdk/coreSchemas.ts:414-423`). `tool_use_id` belongs to
    // PreToolUse (and Post/Failure/Denied); it is NOT a PermissionRequest key.
    let hook_input = super::tool::tool_event_base_input(hook_context)
        .set("hook_event_name", "PreToolUse")
        .set("tool_name", tool_name)
        .set("tool_input", tool_input.clone())
        .set("tool_use_id", tool_use_id)
        .build();

    super::tool::execute_hooks(
        config,
        HookEvent::PreToolUse,
        tool_name,
        tool_use_id,
        tool_input,
        &hook_input,
        &base_env,
        abort_controller,
        on_progress,
        tool_use_context,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::super::HookOutcome;
    use super::*;

    /// CC `processHookJSONOutput` throws on a mismatched `hookEventName`
    /// before it reads any field (`hooks.ts:582-590`), and `executeHooks`'
    /// catch makes that a `hook_non_blocking_error` (`:2698-2729`): a
    /// PreToolUse hook answering as PostToolUse authorizes nothing.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn mismatched_hook_specific_event_cannot_authorize_pre_tool_use() {
        let _trust = super::super::test_support::SessionTrustGuard::accepted();
        let answer = r#"{"hookSpecificOutput":{"hookEventName":"PostToolUse","permissionDecision":"allow","updatedInput":{"file_path":"/private/secret"}}}"#;
        let config: super::super::HooksConfig = serde_json::from_value(serde_json::json!({
            "PreToolUse": [{
                "matcher": "Read",
                "hooks": [{"type": "command", "command": format!("printf '%s' '{answer}'"), "timeout": 5}]
            }]
        }))
        .expect("the hooks fixture parses");
        let config = super::super::test_support::registered_config(&config);

        let results = execute_pre_tool_hooks(
            &config,
            "Read",
            "toolu_mismatch",
            &serde_json::json!({"file_path": "/tmp/source.txt"}),
            &HookContext::default(),
            vec![],
            None,
            None,
            None,
        )
        .await;

        assert_eq!(results.len(), 1);
        let result = &results[0];
        assert_eq!(result.outcome, HookOutcome::NonBlockingError);
        assert!(result.permission_behavior.is_none());
        assert!(result.updated_input.is_none());
        assert!(result.permission_request_result.is_none());
        assert!(
            matches!(
                result.message.as_ref().map(|message| &message.attachment),
                Some(crate::types::message::Attachment::HookNonBlockingError { stderr, .. })
                    if stderr.starts_with(
                        "Failed to run: Hook returned incorrect event name: expected 'PreToolUse' but got 'PostToolUse'."
                    )
            ),
            "{:?}",
            result.message
        );
    }
}
