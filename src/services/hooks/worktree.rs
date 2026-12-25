//! Worktree hook execution.
//! Maps to: CC utils/hooks.ts:4910-5004 (hasWorktreeCreateHook,
//! executeWorktreeCreateHook, executeWorktreeRemoveHook).

use super::env::{TOOL_HOOK_EXECUTION_TIMEOUT_MS, execute_hooks_outside_repl_with_config};
use super::{HookEvent, RegisteredHooks};
use crate::utils::string_utils::JsTrim;
use serde_json::Value;

/// Maps to: CC `executeWorktreeCreateHook(...)` return shape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeCreateHookResult {
    pub worktree_path: String,
}

/// Maps to: CC `hasWorktreeCreateHook()`.
///
/// This helper checks the same merged `HooksConfig` that execution consumes,
/// so it cannot return true for hooks that execution would filter out.
pub fn has_worktree_create_hook(config: &RegisteredHooks) -> bool {
    config
        .get(HookEvent::WorktreeCreate.as_str())
        .is_some_and(|entries| !entries.is_empty())
}

fn build_hook_input(mut base_input: Value, event_fields: &[(&str, Value)]) -> Value {
    let mut object = base_input.as_object_mut().cloned().unwrap_or_default();
    for (key, value) in event_fields {
        object.insert((*key).to_string(), value.clone());
    }
    Value::Object(object)
}

/// Maps to: CC `executeWorktreeCreateHook(name)` (hooks.ts:4928-4966).
///
/// `executeHooksOutsideREPL({hookInput, timeoutMs})` (`:4937-4940`): every
/// hook starts at once with no signal and the 10-minute default, and all of
/// them settle (`Promise.all`, `:3380`). Then the first successful result
/// with non-empty output is the worktree path; with none, the failed ones'
/// outputs make the thrown message. A gated call gets `[]`, so it throws the
/// "no successful output" text.
pub async fn execute_worktree_create_hook(
    config: &RegisteredHooks,
    name: &str,
    base_input: Value,
    base_env: Vec<(String, String)>,
) -> Result<WorktreeCreateHookResult, String> {
    let hook_input = build_hook_input(
        base_input,
        &[
            (
                "hook_event_name",
                Value::String("WorktreeCreate".to_string()),
            ),
            ("name", Value::String(name.to_string())),
        ],
    );
    let results = execute_hooks_outside_repl_with_config(
        config,
        hook_input,
        None,
        TOOL_HOOK_EXECUTION_TIMEOUT_MS,
        base_env,
        None,
    )
    .await;

    // `:4943-4945`.
    if let Some(successful) = results
        .iter()
        .find(|result| result.succeeded && !result.output.js_trim().is_empty())
    {
        return Ok(WorktreeCreateHookResult {
            worktree_path: successful.output.js_trim().to_string(),
        });
    }
    // `:4947-4953`.
    let failed_outputs = results
        .iter()
        .filter(|result| !result.succeeded)
        .map(|result| {
            let output = result.output.js_trim();
            format!(
                "{}: {}",
                result.command,
                if output.is_empty() {
                    "no output"
                } else {
                    output
                }
            )
        })
        .collect::<Vec<_>>();
    Err(worktree_create_failure(&failed_outputs))
}

/// Maps to: CC `hooks.ts:4948-4953` — the thrown message, whose
/// `failedOutputs.join('; ') || 'no successful output'` falls back on an empty
/// list.
fn worktree_create_failure(failed_outputs: &[String]) -> String {
    format!(
        "WorktreeCreate hook failed: {}",
        if failed_outputs.is_empty() {
            "no successful output".to_string()
        } else {
            failed_outputs.join("; ")
        }
    )
}

/// Maps to: CC `executeWorktreeRemoveHook(worktreePath)` (hooks.ts:4967-5004).
///
/// `executeHooksOutsideREPL({hookInput, timeoutMs})` (`:4984-4987`), as
/// WorktreeCreate's. `false` when no hook ran (`:4989-4991`, a gated call
/// included); otherwise each failure is logged and the answer is `true`.
pub async fn execute_worktree_remove_hook(
    config: &RegisteredHooks,
    worktree_path: &str,
    base_input: Value,
    base_env: Vec<(String, String)>,
) -> bool {
    let hook_input = build_hook_input(
        base_input,
        &[
            (
                "hook_event_name",
                Value::String("WorktreeRemove".to_string()),
            ),
            ("worktree_path", Value::String(worktree_path.to_string())),
        ],
    );
    let results = execute_hooks_outside_repl_with_config(
        config,
        hook_input,
        None,
        TOOL_HOOK_EXECUTION_TIMEOUT_MS,
        base_env,
        None,
    )
    .await;
    if results.is_empty() {
        return false;
    }
    // `:4993-4999`.
    for result in results.iter().filter(|result| !result.succeeded) {
        crate::utils::debug::log_for_debugging_with_level(
            &format!(
                "WorktreeRemove hook failed [{}]: {}",
                result.command,
                result.output.js_trim()
            ),
            crate::utils::debug::DebugLogLevel::Error,
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(value: serde_json::Value) -> RegisteredHooks {
        let config: crate::services::hooks::HooksConfig = serde_json::from_value(value).unwrap();
        crate::services::hooks::test_support::registered_config(&config)
    }

    #[tokio::test]
    async fn worktree_create_hook_returns_first_successful_stdout_path() {
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let config = config(serde_json::json!({
            "WorktreeCreate": [
                { "hooks": [
                    { "type": "command", "command": "sh -c 'echo failed >&2; exit 1'", "timeout": 5 },
                    { "type": "command", "command": "printf '/tmp/cometix-hook-worktree\\n'", "timeout": 5 }
                ] }
            ]
        }));

        assert!(has_worktree_create_hook(&config));
        let result = execute_worktree_create_hook(
            &config,
            "agent-1234",
            serde_json::json!({ "session_id": "s1" }),
            vec![],
        )
        .await
        .unwrap();
        assert_eq!(result.worktree_path, "/tmp/cometix-hook-worktree");
    }

    /// CC `hooks.ts:4943-4953` over `executeHooksOutsideREPL`'s results
    /// (`:3337-3338`): a failed hook's output is its stderr alone, an empty
    /// one reads `no output`, and a hook that exits 0 with nothing to say is
    /// neither the path nor a failure.
    #[tokio::test]
    async fn worktree_create_failure_lists_each_failed_hooks_stderr_like_official() {
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let first = "echo ignored stdout; echo bad >&2; exit 1";
        let second = "echo only stdout; exit 3";
        let silent = "true";
        let config = config(serde_json::json!({
            "WorktreeCreate": [
                { "hooks": [
                    { "type": "command", "command": first, "timeout": 5 },
                    { "type": "command", "command": silent, "timeout": 5 },
                    { "type": "command", "command": second, "timeout": 5 }
                ] }
            ]
        }));

        let error = execute_worktree_create_hook(
            &config,
            "agent-1234",
            serde_json::json!({ "session_id": "s1" }),
            vec![],
        )
        .await
        .unwrap_err();

        assert_eq!(
            error,
            format!("WorktreeCreate hook failed: {first}: bad; {second}: no output")
        );
    }

    /// CC `hooks.ts:4937-4940`, `:3380`: the WorktreeCreate hooks start at
    /// once and the call waits for all of them, so two two-second hooks take
    /// about two seconds, and the first successful output in the hooks' order
    /// wins.
    #[tokio::test]
    async fn worktree_create_hooks_run_at_once_like_official() {
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let config = config(serde_json::json!({
            "WorktreeCreate": [
                { "hooks": [
                    { "type": "command", "command": "sleep 2; echo late >&2; exit 1", "timeout": 30 },
                    { "type": "command", "command": "sleep 2; printf '/tmp/cometix-hook-worktree-b\\n'", "timeout": 30 }
                ] }
            ]
        }));

        let started = std::time::Instant::now();
        let result = execute_worktree_create_hook(
            &config,
            "agent-1234",
            serde_json::json!({ "session_id": "s1" }),
            vec![],
        )
        .await;
        let elapsed = started.elapsed();

        assert_eq!(
            result,
            Ok(WorktreeCreateHookResult {
                worktree_path: "/tmp/cometix-hook-worktree-b".to_string(),
            })
        );
        assert!(
            elapsed < std::time::Duration::from_millis(3500),
            "the two hooks ran one after the other: {elapsed:?}"
        );
    }
}
