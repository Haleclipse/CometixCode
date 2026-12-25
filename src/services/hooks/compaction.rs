//! Pre/Post compact hook execution.
//! Maps to: CC utils/hooks.ts:3961-4095.

use super::exec::exec_command_hook;
use super::matching::{MatchedHook, get_matching_hooks};
use super::{HookContext, HookEvent, RegisteredHooks, create_base_hook_input};
use std::time::Duration;

/// CC `createBaseHookInput(undefined)` (`hooks.ts:3973`, `:4045`): neither
/// compaction event carries a permission mode or the caller's agent.
fn compact_hook_base(hook_context: &HookContext) -> serde_json::Value {
    create_base_hook_input(&HookContext {
        permission_mode: None,
        agent_id: None,
        agent_type: None,
        ..hook_context.clone()
    })
}

async fn execute_compact_hooks_in_parallel(
    event: HookEvent,
    match_query: &str,
    matched: &[MatchedHook],
    input: &str,
    base_env: &[(String, String)],
    abort_controller: &crate::tool::AbortController,
) -> Vec<(String, super::CommandExecResult)> {
    // CC `hooks.ts:3021`: `matchQuery ? `${hookEvent}:${matchQuery}` : hookEvent`.
    let hook_name = &super::lifecycle::hook_name(event, Some(match_query));
    futures::future::join_all(matched.iter().map(|hook| {
        async move {
            // CC hooks.ts:2147 — callback hooks resolve via the SDK consumer.
            match &hook.hook {
                // CC hooks.ts:3172-3186 — `executeHooksOutsideREPL` refuses a
                // function hook: `succeeded: false` with an internal-error output.
                crate::schemas::hooks::RegisteredHook::Function(_) => {
                    super::exec::log_function_hook_outside_repl(event);
                    (
                        "function".to_string(),
                        super::CommandExecResult {
                            stdout: super::exec::FUNCTION_HOOK_OUTSIDE_REPL_OUTPUT.to_string(),
                            stderr: String::new(),
                            status: 1,
                            aborted: false,
                            backgrounded: false,
                        },
                    )
                }
                crate::schemas::hooks::RegisteredHook::Callback(callback) => {
                    // CC `hooks.ts:3087-3100`: a fresh `randomUUID()` per
                    // callback, under the run's signal combined with its own
                    // timeout or `timeoutMs`.
                    let (json, _) = super::exec::exec_callback_hook(
                        callback,
                        input,
                        Some(uuid::Uuid::new_v4().to_string()),
                        Some(abort_controller),
                        super::env::TOOL_HOOK_EXECUTION_TIMEOUT_MS,
                    )
                    .await;
                    // CC hooks.ts:3122-3133 — a resolved callback succeeds and
                    // surfaces systemMessage as its output; no process exit.
                    (
                        "callback".to_string(),
                        super::CommandExecResult {
                            stdout: json.system_message.clone().unwrap_or_default(),
                            stderr: String::new(),
                            status: 0,
                            aborted: false,
                            backgrounded: false,
                        },
                    )
                }
                crate::schemas::hooks::RegisteredHook::Command(
                    crate::schemas::hooks::HookCommand::Command(command),
                ) => {
                    // `timeoutMs = TOOL_HOOK_EXECUTION_TIMEOUT_MS` (`hooks.ts:
                    // 3967`, `:4040`), under the compaction's signal.
                    let timeout = command.timeout_ms(super::env::TOOL_HOOK_EXECUTION_TIMEOUT_MS);
                    let result = exec_command_hook(
                        command,
                        event.as_str(),
                        hook_name,
                        input,
                        Duration::from_millis(timeout),
                        base_env.to_vec(),
                        hook.plugin_root.as_deref(),
                        hook.plugin_id.as_deref(),
                        Some(abort_controller),
                        false,
                    )
                    .await;
                    (command.command.clone(), result)
                }
                crate::schemas::hooks::RegisteredHook::Command(
                    crate::schemas::hooks::HookCommand::Http(http),
                ) => {
                    let outside = super::env::outside_result_from_http(
                        http,
                        event,
                        input,
                        Some(abort_controller),
                    )
                    .await;
                    // The callers read a process result: the output on the
                    // stream its success names.
                    let (stdout, stderr) = if outside.succeeded {
                        (outside.output, String::new())
                    } else {
                        (String::new(), outside.output)
                    };
                    (
                        outside.command,
                        super::CommandExecResult {
                            stdout,
                            stderr,
                            status: i32::from(!outside.succeeded),
                            aborted: false,
                            backgrounded: false,
                        },
                    )
                }
                crate::schemas::hooks::RegisteredHook::Command(unwired) => {
                    super::exec::log_unwired_hook(unwired, event);
                    (
                        unwired.content().to_string(),
                        super::CommandExecResult {
                            stdout: String::new(),
                            stderr: String::new(),
                            status: 0,
                            aborted: false,
                            backgrounded: false,
                        },
                    )
                }
            }
        }
    }))
    .await
}

/// Maps to: CC `executePreCompactHooks()` (hooks.ts:3961-4033).
/// Returns optional new custom instructions and user display message.
pub async fn execute_pre_compact_hooks(
    config: &RegisteredHooks,
    trigger: &str,
    custom_instructions: Option<&str>,
    hook_context: &HookContext,
    abort_controller: &crate::tool::AbortController,
) -> PreCompactResult {
    // Maps to: CC `hooks.ts:3016-3036` reached through
    // `executeHooksOutsideREPL({hookInput, matchQuery: compactData.trigger})`
    // (`:3979-3983`). This module used to carry a private copy of that whole
    // block; the managed/trust pair now comes from the one entry every executor
    // funnels through, and `--bare` stays a separate call for the reason
    // `bare_mode_disables_hooks` documents.
    if crate::services::hooks::bare_mode_disables_hooks()
        || crate::services::hooks::should_skip_hook_execution(HookEvent::PreCompact, trigger)
    {
        return PreCompactResult::default();
    }
    let matched = get_matching_hooks(config, HookEvent::PreCompact, trigger, None);
    if matched.is_empty() {
        return PreCompactResult::default();
    }
    // CC `hooks.ts:3051-3053`: an already-aborted signal runs nothing.
    if abort_controller.is_aborted() {
        return PreCompactResult::default();
    }

    let mut hook_input = compact_hook_base(hook_context);
    if let Some(object) = hook_input.as_object_mut() {
        object.insert(
            "hook_event_name".to_string(),
            serde_json::json!("PreCompact"),
        );
        object.insert("trigger".to_string(), serde_json::json!(trigger));
        object.insert(
            "custom_instructions".to_string(),
            serde_json::json!(custom_instructions),
        );
    }
    let input_str = hook_input.to_string();
    let base_env = Vec::new();

    let mut successful_outputs = Vec::new();
    let mut display_messages = Vec::new();
    for (command, result) in execute_compact_hooks_in_parallel(
        HookEvent::PreCompact,
        trigger,
        &matched,
        &input_str,
        &base_env,
        abort_controller,
    )
    .await
    {
        let succeeded = result.status == 0 && !result.aborted;
        let output = format!("{}{}", result.stdout, result.stderr)
            .trim()
            .to_string();
        if succeeded && !output.is_empty() {
            successful_outputs.push(output.clone());
        }
        let status = if succeeded {
            "completed successfully"
        } else {
            "failed"
        };
        if output.is_empty() {
            display_messages.push(format!("PreCompact [{command}] {status}"));
        } else {
            display_messages.push(format!("PreCompact [{command}] {status}: {output}"));
        }
    }
    PreCompactResult {
        new_custom_instructions: (!successful_outputs.is_empty())
            .then(|| successful_outputs.join("\n\n")),
        user_display_message: (!display_messages.is_empty()).then(|| display_messages.join("\n")),
    }
}

/// Maps to: CC `executePostCompactHooks()` (hooks.ts:4034-4095).
pub async fn execute_post_compact_hooks(
    config: &RegisteredHooks,
    trigger: &str,
    summary: &str,
    hook_context: &HookContext,
    abort_controller: &crate::tool::AbortController,
) -> PostCompactResult {
    // Maps to: CC `hooks.ts:3016-3036` reached through
    // `executeHooksOutsideREPL({hookInput, matchQuery: compactData.trigger})`
    // (`:4052-4056`).
    if crate::services::hooks::bare_mode_disables_hooks()
        || crate::services::hooks::should_skip_hook_execution(HookEvent::PostCompact, trigger)
    {
        return PostCompactResult::default();
    }
    let matched = get_matching_hooks(config, HookEvent::PostCompact, trigger, None);
    if matched.is_empty() {
        return PostCompactResult::default();
    }
    // CC `hooks.ts:3051-3053`: an already-aborted signal runs nothing.
    if abort_controller.is_aborted() {
        return PostCompactResult::default();
    }

    let mut hook_input = compact_hook_base(hook_context);
    if let Some(object) = hook_input.as_object_mut() {
        object.insert(
            "hook_event_name".to_string(),
            serde_json::json!("PostCompact"),
        );
        object.insert("trigger".to_string(), serde_json::json!(trigger));
        object.insert("compact_summary".to_string(), serde_json::json!(summary));
    }
    let input_str = hook_input.to_string();
    let base_env = Vec::new();
    let mut display_messages = Vec::new();

    for (command, result) in execute_compact_hooks_in_parallel(
        HookEvent::PostCompact,
        trigger,
        &matched,
        &input_str,
        &base_env,
        abort_controller,
    )
    .await
    {
        let succeeded = result.status == 0 && !result.aborted;
        let output = format!("{}{}", result.stdout, result.stderr)
            .trim()
            .to_string();
        let status = if succeeded {
            "completed successfully"
        } else {
            "failed"
        };
        if output.is_empty() {
            display_messages.push(format!("PostCompact [{command}] {status}"));
        } else {
            display_messages.push(format!("PostCompact [{command}] {status}: {output}"));
        }
    }

    PostCompactResult {
        user_display_message: (!display_messages.is_empty()).then(|| display_messages.join("\n")),
    }
}

#[derive(Debug, Clone, Default)]
pub struct PostCompactResult {
    pub user_display_message: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct PreCompactResult {
    pub new_custom_instructions: Option<String>,
    pub user_display_message: Option<String>,
}
