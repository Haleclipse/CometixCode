//! Tool-event hook execution slice.
//!
//! CC defines these functions in the monolithic `utils/hooks.ts`. The user-authorized
//! Rust decomposition places focused hook owners under `services/hooks/`; this module
//! owns only the PostToolUse, PostToolUseFailure, PermissionDenied, and shared tool-event
//! `executeHooks` slice and is not the canonical counterpart for the whole upstream file.

use crate::services::hooks::exec::exec_command_hook;
use crate::services::hooks::matching::{get_matching_hooks, is_internal_hook};
use crate::services::hooks::parsing::rejected_callback_output;
use crate::services::hooks::{HookBatch, HookContext, HookEvent, HookResult, RegisteredHooks};
use futures::StreamExt;
use std::time::{Duration, Instant};

/// The `...createBaseHookInput(permissionMode, undefined, toolUseContext)`
/// spread every tool-event builder opens with (CC `hooks.ts:3419`, `:3461`,
/// `:3510`, `:3546`, `:4175`).
///
/// `hook_context` is this port's carrier for CC's `(permissionMode,
/// toolUseContext)` pair; `services/tools/tool_execution.rs#tool_hook_context`
/// is the constructor that fills it. It used to be
/// `HookContext::default()` here, which meant PreToolUse / PostToolUse /
/// PostToolUseFailure / PermissionDenied / PermissionRequest could carry
/// NEITHER `agent_id`/`agent_type` (so a hook script could not tell a subagent's
/// tool call from the main thread's — CC's documented use for `agent_id`,
/// `hooks.ts:317-318`) nor `permission_mode` (except PermissionRequest, which
/// built its own).
pub(super) fn tool_event_base_input(
    hook_context: &HookContext,
) -> crate::services::hooks::HookInputBuilder {
    crate::services::hooks::HookInputBuilder::from_base(
        crate::services::hooks::create_base_hook_input_object(hook_context),
    )
}

/// Maps to: CC `utils/hooks.ts:3450-3477#executePostToolHooks`.
pub async fn execute_post_tool_hooks(
    config: &RegisteredHooks,
    tool_name: &str,
    tool_use_id: &str,
    tool_input: &serde_json::Value,
    tool_response: &serde_json::Value,
    hook_context: &HookContext,
    base_env: Vec<(String, String)>,
    abort_controller: Option<&crate::tool::AbortController>,
    on_progress: Option<&(dyn Fn(crate::types::hooks::HookProgress) + Send + Sync)>,
    tool_use_context: Option<&crate::tool::ToolUseContext>,
) -> HookBatch<HookResult> {
    let hook_input = tool_event_base_input(hook_context)
        .set("hook_event_name", "PostToolUse")
        .set("tool_name", tool_name)
        .set("tool_input", tool_input.clone())
        .set("tool_response", tool_response.clone())
        .set("tool_use_id", tool_use_id)
        .build();
    execute_hooks(
        config,
        HookEvent::PostToolUse,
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

/// Maps to: CC `utils/hooks.ts:3492-3527#executePostToolUseFailureHooks`.
///
/// `is_interrupt` (`coreSchemas.ts:456`, `z.boolean().optional()`) is written
/// unconditionally by CC as `is_interrupt: isInterrupt` (`hooks.ts:3516`), so
/// `JSON.stringify` drops the key only when the parameter itself is `undefined`
/// — `false` IS on the wire. `Option<bool>` reproduces that exactly: `Some`
/// emits, `None` omits.
///
/// Its single CC producer is `services/tools/toolExecution.ts:1694` — `const
/// isInterrupt = error instanceof AbortError` — inside the `catch` that calls
/// `runPostToolUseFailureHooks(…, isInterrupt, …)` (`:1707`), forwarded
/// verbatim by `toolHooks.ts:200`/`:218`. The port's counterpart is
/// `tool_execution.rs#thrown_error_is_interrupt`.
pub async fn execute_post_tool_use_failure_hooks(
    config: &RegisteredHooks,
    tool_name: &str,
    tool_use_id: &str,
    tool_input: &serde_json::Value,
    error: &str,
    is_interrupt: Option<bool>,
    hook_context: &HookContext,
    base_env: Vec<(String, String)>,
    abort_controller: Option<&crate::tool::AbortController>,
    on_progress: Option<&(dyn Fn(crate::types::hooks::HookProgress) + Send + Sync)>,
    tool_use_context: Option<&crate::tool::ToolUseContext>,
) -> HookBatch<HookResult> {
    let hook_input = tool_event_base_input(hook_context)
        .set("hook_event_name", "PostToolUseFailure")
        .set("tool_name", tool_name)
        .set("tool_input", tool_input.clone())
        .set("tool_use_id", tool_use_id)
        .set("error", error)
        .set_optional("is_interrupt", is_interrupt)
        .build();
    execute_hooks(
        config,
        HookEvent::PostToolUseFailure,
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

/// Maps to: CC `utils/hooks.ts:3529-3562#executePermissionDeniedHooks`.
pub async fn execute_permission_denied_hooks(
    config: &RegisteredHooks,
    tool_name: &str,
    tool_use_id: &str,
    tool_input: &serde_json::Value,
    reason: &str,
    hook_context: &HookContext,
    base_env: Vec<(String, String)>,
    abort_controller: Option<&crate::tool::AbortController>,
    tool_use_context: Option<&crate::tool::ToolUseContext>,
) -> HookBatch<HookResult> {
    let hook_input = tool_event_base_input(hook_context)
        .set("hook_event_name", "PermissionDenied")
        .set("tool_name", tool_name)
        .set("tool_input", tool_input.clone())
        .set("tool_use_id", tool_use_id)
        .set("reason", reason)
        .build();
    execute_hooks(
        config,
        HookEvent::PermissionDenied,
        tool_name,
        tool_use_id,
        tool_input,
        &hook_input,
        &base_env,
        abort_controller,
        // `toolExecution.ts:1081-1083` reads only `retry`.
        None,
        tool_use_context,
    )
    .await
}

/// Maps to: CC `utils/hooks.ts:1952-2972#executeHooks`, limited to the
/// current command/callback tool-event slice.
/// Deviation (L2): `Hook monolith service decomposition` keeps shared execution
/// here while source-named event modules retain their payload construction.
///
/// `on_progress` takes the `hook_progress` messages CC yields ahead of the
/// results (`:2094-2116`): this executor returns a settled batch, so the
/// caller that wants them supplies where they go, as the lifecycle executor's
/// `HookProgressSink` does. Events whose CC consumer drops them
/// (PermissionDenied, PermissionRequest) pass `None`.
pub(super) async fn execute_hooks(
    config: &RegisteredHooks,
    event: HookEvent,
    tool_name: &str,
    tool_use_id: &str,
    tool_input: &serde_json::Value,
    input_json: &serde_json::Value,
    base_env: &[(String, String)],
    abort_controller: Option<&crate::tool::AbortController>,
    on_progress: Option<&(dyn Fn(crate::types::hooks::HookProgress) + Send + Sync)>,
    tool_use_context: Option<&crate::tool::ToolUseContext>,
) -> HookBatch<HookResult> {
    // Maps to: CC `utils/hooks.ts:1978-1999` — the gate block `executeHooks`
    // opens with, BEFORE it resolves the session id, assembles `getHooksConfig`,
    // or matches anything. Placing it here rather than in each event wrapper is
    // the point: a managed `disableAllHooks` policy and the workspace-trust
    // check are both admin/security controls, so every source that reaches this
    // executor — settings, registered/plugin, and the session-derived hooks the
    // callers merge in — has to be stopped by the same gate. `match_query` is
    // CC's, i.e. the tool name (`:3437`, `:3455`, `:3522`, `:3555`, `:4183`).
    if crate::services::hooks::should_skip_hook_execution(event, tool_name) {
        return HookBatch::default();
    }

    let matched = get_matching_hooks(config, event, tool_name, Some(tool_input));
    if matched.is_empty() {
        return HookBatch::default();
    }
    // CC `hooks.ts:2015-2017`: a signal that has already aborted runs nothing,
    // checked after matching — PostToolUseFailure after an interrupt, say.
    if abort_controller.is_some_and(crate::tool::AbortController::is_aborted) {
        return HookBatch::default();
    }

    // CC `hooks.ts:1987`.
    let hook_name = super::lifecycle::hook_name(event, Some(tool_name));
    let user_hooks = matched
        .iter()
        .filter(|hook| !is_internal_hook(hook))
        .count();
    if user_hooks > 0 {
        // CC: logEvent('tengu_run_hook', ...) with the user hooks' type and
        // plugin counts (`:2021-2033`) — joins with getHookTypeCounts and
        // getPluginHookCounts.
    } else {
        // Fast-path: all hooks are internal callbacks (sessionFileAccessHooks,
        // attributionHooks). These return {} and don't use the abort signal, so we
        // can skip span/progress/abortSignal/processHookJSONOutput/resultLoop.
        // (`:2034-2064`; no timeout either. Only tool events have internal
        // registrations, so the lifecycle executor's events never get here.)
        let batch_start_time = Instant::now();
        for hook in &matched {
            if let crate::schemas::hooks::RegisteredHook::Callback(callback) = &hook.hook {
                (callback.callback)(input_json.clone(), Some(tool_use_id.to_string())).await;
            }
        }
        let total_duration_ms = batch_start_time.elapsed().as_millis() as u64;
        // CC: getStatsStore()?.observe('hook_duration_ms', totalDurationMs) and
        // addToTurnHookDuration(totalDurationMs) — join with the stats store
        // and the turn's hook-duration metric.
        crate::services::analytics::log_event(
            "tengu_repl_hook_finished",
            serde_json::json!({
                "hookName": hook_name,
                "numCommands": matched.len(),
                "numSuccess": matched.len(),
                "numBlocking": 0,
                "numNonBlockingError": 0,
                "numCancelled": 0,
                "totalDurationMs": total_duration_ms,
            }),
        );
        return HookBatch::default();
    }

    // Maps to: CC `hooks.ts:2094-2116` — "Yield progress messages for each
    // hook before execution": every matched hook, an internal one beside a
    // user hook included.
    if let Some(on_progress) = on_progress {
        for hook in &matched {
            let (command, status_message) = super::lifecycle::hook_progress_text(&hook.hook);
            on_progress(crate::types::hooks::HookProgress {
                hook_event: event.as_str().to_string(),
                hook_name: hook_name.clone(),
                command,
                prompt_text: super::lifecycle::hook_prompt_text(&hook.hook),
                status_message,
            });
        }
    }

    let input_str = input_json.to_string();
    // CC hooks.ts:2143,2739 starts every matched hook and observes completion
    // order. A blocking result is data, not permission to skip sibling hooks.
    // This existing Vec boundary still waits for all completions before its
    // consumers see them; PermissionRequest early-return latency remains partial.
    let mut pending = futures::stream::FuturesUnordered::new();
    for hook in &matched {
        let input_str = &input_str;
        pending.push(async move {
            // CC hooks.ts:2147 — callback hooks resolve via the SDK consumer.
            let mut result = match &hook.hook {
                // CC hooks.ts:2165-2179 — no tool-event builder passes
                // `messages`.
                crate::schemas::hooks::RegisteredHook::Function(function) => {
                    super::exec::function_hook_without_messages(
                        function,
                        &super::lifecycle::hook_name(event, Some(tool_name)),
                        tool_use_id,
                        event,
                    )
                }
                crate::schemas::hooks::RegisteredHook::Callback(callback) => {
                    let start = Instant::now();
                    // `hooks.ts:2147-2161`: under the run's signal combined
                    // with its own timeout, or the executor's.
                    let (json, value) = super::exec::exec_callback_hook(
                        callback,
                        input_str,
                        Some(tool_use_id.to_string()),
                        abort_controller,
                        super::env::TOOL_HOOK_EXECUTION_TIMEOUT_MS,
                    )
                    .await;
                    // `processHookJSONOutput` rejecting the answer throws out
                    // of the whole batch (`:582-590`, no try around `:2153`).
                    if let Some(thrown) = rejected_callback_output(&value, event.as_str()) {
                        return Err(thrown);
                    }
                    // `executeHookCallback` (`hooks.ts:4840-4895`): callbacks
                    // have no stdout/stderr/exitCode (`:4879-4888`).
                    let mut result =
                        super::lifecycle::in_repl_callback_hook_result(event, tool_use_id, &json);
                    result.command = Some("callback".to_string());
                    result.duration_ms = Some(start.elapsed().as_millis() as u64);
                    result
                }
                crate::schemas::hooks::RegisteredHook::Command(
                    crate::schemas::hooks::HookCommand::Command(command),
                ) => {
                    let start = Instant::now();
                    // The builders' `timeoutMs = TOOL_HOOK_EXECUTION_TIMEOUT_MS`
                    // (`hooks.ts:3401`, `:3458`, `:3501`, `:3537`, `:4165`),
                    // under the call's signal (`toolUseContext.abortController`).
                    let timeout = Duration::from_millis(
                        command.timeout_ms(super::env::TOOL_HOOK_EXECUTION_TIMEOUT_MS),
                    );
                    let hook_name = super::lifecycle::hook_name(event, Some(tool_name));
                    let exec_result = exec_command_hook(
                        command,
                        event.as_str(),
                        &hook_name,
                        input_str,
                        timeout,
                        base_env.to_vec(),
                        hook.plugin_root.as_deref(),
                        hook.plugin_id.as_deref(),
                        abort_controller,
                        false,
                    )
                    .await;

                    // CC `executeHooks`' command branch (`hooks.ts:2446-2729`)
                    // is one function for every event: its result and the
                    // message it yields are the in-REPL family's.
                    let duration_ms = start.elapsed().as_millis() as u64;
                    let mut result = super::lifecycle::in_repl_command_hook_result(
                        event,
                        &hook_name,
                        tool_use_id,
                        &command.command,
                        &super::lifecycle::hook_display_text(&hook.hook),
                        duration_ms,
                        &exec_result,
                    );
                    // Port-side fields this family's consumers read besides
                    // the message (PreToolUse's `hook_cancelled`).
                    result.command = Some(command.command.clone());
                    result.duration_ms = Some(duration_ms);
                    result.stdout = Some(exec_result.stdout.clone());
                    result.stderr = Some(exec_result.stderr.clone());
                    result
                }
                crate::schemas::hooks::RegisteredHook::Command(
                    crate::schemas::hooks::HookCommand::Http(http),
                ) => {
                    let start = Instant::now();
                    let mut result = super::lifecycle::in_repl_http_hook_result(
                        http,
                        event,
                        &super::lifecycle::hook_name(event, Some(tool_name)),
                        tool_use_id,
                        &super::lifecycle::hook_display_text(&hook.hook),
                        input_str,
                        abort_controller,
                    )
                    .await;
                    result.command = Some(http.url.clone());
                    result.duration_ms = Some(start.elapsed().as_millis() as u64);
                    result
                }
                // Tool events pass no `messages`, so an agent hook fails here
                // as in CC (`:2262-2266`).
                crate::schemas::hooks::RegisteredHook::Command(model_hook) => {
                    super::lifecycle::in_repl_model_hook_result(
                        model_hook,
                        event,
                        &super::lifecycle::hook_name(event, Some(tool_name)),
                        tool_use_id,
                        &super::lifecycle::hook_display_text(&hook.hook),
                        input_str,
                        input_json
                            .get("agent_type")
                            .and_then(serde_json::Value::as_str),
                        abort_controller,
                        super::lifecycle::ModelHookContext {
                            tool_use_context,
                            messages: None,
                        },
                    )
                    .await
                }
            };

            result.hook_source = hook.hook_source.clone();
            Ok(result)
        });
    }

    let mut results = Vec::new();
    let mut permission_behavior = None;
    while let Some(settled) = pending.next().await {
        // `all()` rejects as the throwing hook settles (`utils/generators.ts:
        // 56-57`): what was yielded so far stands, nothing after it is read.
        // The hooks still running are dropped with `pending`, which kills a
        // command hook's child; CC leaves them to finish unobserved.
        let mut result = match settled {
            Ok(result) => result,
            Err(thrown) => {
                return HookBatch {
                    yielded: results,
                    thrown: Some(thrown),
                };
            }
        };
        // Maps to CC hooks.ts:2820-2867. This is executeHooks' aggregation,
        // before toolHooks receives a yield. Ranking the raw results later at
        // the caller loses the separate updatedInput-only yield (:2872-2880).
        let raw_behavior = result.permission_behavior;
        let raw_input = result.updated_input.take();
        use super::PermissionBehavior;
        match raw_behavior {
            Some(PermissionBehavior::Deny) => permission_behavior = Some(PermissionBehavior::Deny),
            Some(PermissionBehavior::Ask)
                if permission_behavior != Some(PermissionBehavior::Deny) =>
            {
                permission_behavior = Some(PermissionBehavior::Ask);
            }
            Some(PermissionBehavior::Allow) if permission_behavior.is_none() => {
                permission_behavior = Some(PermissionBehavior::Allow);
            }
            _ => {}
        }
        result.permission_behavior = permission_behavior;
        if permission_behavior.is_some()
            && matches!(
                raw_behavior,
                Some(PermissionBehavior::Allow | PermissionBehavior::Ask)
            )
        {
            result.updated_input = raw_input.clone();
        } else if permission_behavior.is_none() && raw_behavior.is_none() {
            result.updated_input = raw_input.clone();
        }
        results.push(result);
        if permission_behavior.is_some() && raw_behavior.is_none() && raw_input.is_some() {
            // CC emits an independent hookUpdatedInput even after an earlier
            // decision. No command metadata: this is a second yield, not a
            // second execution or a second user-facing completion summary.
            results.push(HookResult {
                updated_input: raw_input,
                ..HookResult::default()
            });
        }
    }

    HookBatch::settled(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::hooks::HookOutcome;
    use crate::utils::test_env::TEST_ENV_LOCK;

    #[cfg(not(windows))]
    fn post_hook_config(command: &str) -> RegisteredHooks {
        use crate::services::hooks::{BashCommandHook, HookCommand, HookConfigEntry};
        let config: crate::services::hooks::HooksConfig = std::collections::HashMap::from([(
            HookEvent::PostToolUse.as_str().to_string(),
            vec![HookConfigEntry {
                matcher: Some("Read".to_string()),
                hooks: vec![HookCommand::Command(BashCommandHook {
                    command: command.to_string(),
                    shell: None,
                    timeout: Some(5.0),
                    condition: None,
                    status_message: None,
                    once: None,
                    is_async: None,
                    async_rewake: None,
                })],
                plugin_root: None,
                plugin_name: None,
                plugin_id: None,
            }],
        )]);
        crate::services::hooks::test_support::registered_config(&config)
    }

    /// Maps to: CC `entrypoints/sdk/coreSchemas.ts:456`
    /// (`is_interrupt: z.boolean().optional()`) and `utils/hooks.ts:3516`
    /// (`is_interrupt: isInterrupt`, written unconditionally).
    ///
    /// `JSON.stringify` drops a property whose value is `undefined`, so the
    /// `None` arm has to send NO key — hook scripts branch on presence
    /// (`'is_interrupt' in data`). The `Some(false)` arm is the one that would
    /// be wrong under a naive "skip falsy" port: `false` IS on the wire.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn absent_is_interrupt_sends_no_key_at_all() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();

        let capture = crate::services::hooks::test_support::HookInputCapture::new();
        execute_post_tool_use_failure_hooks(
            &capture.config("PostToolUseFailure", Some("Read")),
            "Read",
            "toolu_no_flag",
            &serde_json::json!({"file_path": "/tmp/source.txt"}),
            "boom",
            None,
            &HookContext::default(),
            capture.base_env(),
            None,
            None,
            None,
        )
        .await;
        let payload = capture.read();
        assert_eq!(payload["error"], "boom");
        assert!(
            payload.get("is_interrupt").is_none(),
            "an undefined isInterrupt sends no key, not null: {payload}"
        );
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn non_json_post_tool_exit_two_is_blocking() {
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let command = "printf 'ignored stdout'; printf 'post policy blocked' >&2; exit 2";
        let config = post_hook_config(command);
        let results = execute_post_tool_hooks(
            &config,
            "Read",
            "toolu_read_plain",
            &serde_json::json!({"file_path": "/tmp/source.txt"}),
            &serde_json::json!({"type": "text"}),
            &HookContext::default(),
            vec![],
            None,
            None,
            None,
        )
        .await;

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].outcome, HookOutcome::Blocking);
        assert!(results[0].system_message.is_none());
        let expected = format!("[{command}]: post policy blocked");
        assert_eq!(
            results[0]
                .blocking_error
                .as_ref()
                .map(|error| error.blocking_error.as_str()),
            Some(expected.as_str())
        );
    }
}
