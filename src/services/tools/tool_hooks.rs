//! Pre/post tool-use hook integration for the tool execution flow.
//!
//! Maps to: CC `services/tools/toolHooks.ts` — PreToolUse, PostToolUse and
//! PostToolUseFailure. The PermissionRequest consumer below maps to
//! `hooks/toolPermission/PermissionContext.ts#runHooks`; PermissionDenied maps
//! to the inline loop in `services/tools/toolExecution.ts:1081`.
//!
//! The lower-level hook command execution pipeline lives in
//! `crate::services::hooks` (pre_tool/post_tool/permission_request); this module
//! owns the tool-execution-facing seam and returns the update shape consumed by
//! `tool_execution.rs`.

use crate::services::hooks::{HookContext, RegisteredHooks};
use crate::types::message::{
    Attachment, AttachmentMessage, Message, RenderableMessage, RenderableMessageKind, StopHookInfo,
    SystemMessage,
};
use crate::types::permissions::{PermissionDecisionReason, PermissionRequest, PermissionUpdate};

#[derive(Clone, Debug, Default)]
pub struct ToolHookSeamResult {
    /// The rows the REPL keeps: each yielded attachment's render half (see
    /// `yield_hook_message`; the list skips the null-rendering kinds when it
    /// draws) and the internal timing row.
    pub messages: Vec<RenderableMessage>,
    /// The history half — every yielded attachment and the timing row under
    /// their rows' uuids — kept apart from the rows so execution can preserve
    /// their source ordering; the normalizer decides which reach the model.
    /// PermissionDenied's is its meta retry message alone, with no row: its
    /// caller sends it with the call's `new_messages`.
    pub model_messages: Vec<Message>,
    pub prevent_continuation: bool,
    /// PostToolUse's last `updatedMCPToolOutput` before any stop: CC
    /// replaces the tool's output with each one it reads
    /// (`toolExecution.ts:1493-1496`), for an MCP tool only.
    pub updated_mcp_tool_output: Option<serde_json::Value>,
    /// Last `stopReason` yielded with a PreToolUse `preventContinuation` item.
    pub stop_reason: Option<String>,
    /// Maps to the distinct `stop` generator item emitted when the run's
    /// signal aborted during the hooks (`toolHooks.ts:581-601`) or the batch
    /// throws (`:645-649`); the per-result catch's (`:604-643`) has no
    /// counterpart here. This
    /// is not the same as `continue: false`, which allows an approved tool to
    /// run before stopping the query continuation. The caller ends the call
    /// with `tool_execution::pre_tool_use_stop_result` and reads nothing else
    /// of this result but the messages and `stop_reason`.
    pub stop_execution: bool,
    /// Maps to CC `runPreToolUseHooks(...)` `hookUpdatedInput` stream item.
    pub updated_input: Option<serde_json::Value>,
    /// Maps to CC `runPreToolUseHooks(...)` `hookPermissionResult` behavior.
    pub permission_behavior: Option<crate::services::hooks::PermissionBehavior>,
    /// CC toolHooks.ts:486-556: message and reason belong to the last yielded
    /// hookPermissionResult, alongside behavior and updatedInput above.
    pub permission_message: Option<String>,
    pub permission_decision_reason: Option<PermissionDecisionReason>,
    /// Carries `updatedPermissions` emitted by PermissionRequest hooks.
    pub permission_updates: Vec<PermissionUpdate>,
    /// Maps to CC PermissionContext.ts:230-262: the first nested decision,
    /// including the deny message that is distinct from a blocking hook error.
    pub permission_request_result: Option<crate::types::hooks::PermissionRequestResult>,
    /// The error the hook batch threw after the values above
    /// (`HookBatch::thrown`), set only by
    /// [`run_permission_denied_hooks_with_config`]: PermissionDenied's catch is
    /// the tool call's own (`toolExecution.ts:469-489`), so its caller reads
    /// this. The other run functions handle a throw as their CC counterparts'
    /// catches do (PreToolUse logs and stops, PermissionRequest logs and
    /// leaves the dialog to follow, PostToolUseFailure logs, PostToolUse logs
    /// unless a hook stopped before it).
    pub thrown: Option<String>,
}

/// CC `logError(error)` for the error a hook batch threw.
fn log_thrown_hook_error(thrown: &str) {
    crate::utils::log::log_error(crate::utils::log::LogError::new(thrown.to_string()));
}

/// Maps to: CC `services/tools/toolHooks.ts` `runPreToolUseHooks(...)`.
///
/// `hook_context` carries CC's `(permissionMode, toolUseContext)` pair — the
/// two arguments every `run*Hooks` function in `toolHooks.ts` hands to
/// `createBaseHookInput` through its `execute*Hooks` call
/// (`:464-471` here, `:52-53`, `:209-210` for the post pair). `base_env` is the
/// flattened env rail built from that same value; before this parameter existed
/// only the env half crossed the seam, so the JSON payload could carry neither
/// `agent_id`/`agent_type` nor `permission_mode`.
pub async fn run_pre_tool_use_hooks(
    request: &PermissionRequest,
    config: &RegisteredHooks,
    hook_context: &HookContext,
    base_env: Vec<(String, String)>,
    abort_controller: Option<&crate::tool::AbortController>,
    on_tool_progress: &crate::tool::ToolProgressSink,
    tool_use_context: Option<&crate::tool::ToolUseContext>,
) -> ToolHookSeamResult {
    // `toolExecution.ts:799` `preToolHookStart`.
    let hook_start = std::time::Instant::now();
    let forward_progress = |data: crate::types::hooks::HookProgress| {
        forward_hook_progress(on_tool_progress, &request.tool_use_id, data);
    };
    let results = crate::services::hooks::pre_tool::execute_pre_tool_hooks(
        config,
        &request.tool_name,
        &request.tool_use_id,
        &request.input,
        hook_context,
        base_env,
        abort_controller,
        Some(&forward_progress),
        tool_use_context,
    )
    .await;
    let hook_name = format!("PreToolUse:{}", request.tool_name);
    let mut output = ToolHookSeamResult::default();
    let mut processed_input_update = None;
    let mut permission_updated_input = None;
    let mut hook_infos = Vec::new();
    for result in &results {
        // CC `toolHooks.ts:477-479` yields each message `executeHooks` yields
        // of the hook (`hooks.ts:2765-2778`): its own — for a hook its
        // timeout or the run's signal killed, the `hook_cancelled` of
        // `:2473-2496`, which stops nothing by itself (a hook's timeout
        // aborts only its own signal, `:2196`); for a JSON block, the
        // `hook_blocking_error` (`:710-735`) — then its system message.
        if let Some(message) = result.message.clone() {
            yield_hook_message(&mut output, &mut hook_infos, message);
        }
        if let Some(content) = result.system_message.clone() {
            yield_hook_message(
                &mut output,
                &mut hook_infos,
                AttachmentMessage::new(Attachment::HookSystemMessage {
                    content,
                    hook_name: hook_name.clone(),
                    tool_use_id: request.tool_use_id.clone(),
                    hook_event: "PreToolUse".to_string(),
                }),
            );
        }
        if let Some(blocking_error) = result.blocking_error.as_ref() {
            // CC toolHooks.ts:481-498, hooks.ts:1882-1887. A later
            // permissionBehavior yield below can replace this whole result.
            let message = crate::services::hooks::get_pre_tool_hook_blocking_message(
                &hook_name,
                blocking_error,
            );
            output.permission_behavior = Some(crate::services::hooks::PermissionBehavior::Deny);
            output.permission_message = Some(message.clone());
            output.permission_decision_reason = Some(PermissionDecisionReason::Hook {
                hook_name: hook_name.clone(),
                hook_source: None,
                reason: Some(message),
            });
            permission_updated_input = None;
        }
        if result.prevent_continuation {
            output.prevent_continuation = true;
            // `if (result.stopReason)`: an empty reason is none.
            if let Some(stop_reason) = result.stop_reason.as_ref().filter(|r| !r.is_empty()) {
                output.stop_reason = Some(stop_reason.clone());
            }
        }
        match result.permission_behavior {
            Some(permission_behavior)
                if permission_behavior
                    != crate::services::hooks::PermissionBehavior::Passthrough =>
            {
                // `toolExecution.ts` overwrites hookPermissionResult as the
                // async-generator yields each result; the final decision wins.
                output.permission_behavior = Some(permission_behavior);
                // executeHooks aggregates behavior, but each completion supplies
                // its own reason/source (hooks.ts:2862-2866). Do not retain an
                // earlier deny's reason when a later allow yields aggregated deny.
                output.permission_decision_reason = Some(PermissionDecisionReason::Hook {
                    hook_name: hook_name.clone(),
                    hook_source: result.hook_source.clone(),
                    reason: result.hook_permission_decision_reason.clone(),
                });
                output.permission_message = match permission_behavior {
                    crate::services::hooks::PermissionBehavior::Allow => None,
                    behavior => Some(result.hook_permission_decision_reason.clone()
                        .filter(|reason| !reason.is_empty())
                        .unwrap_or_else(|| format!("Hook {hook_name} {} this tool",
                            crate::utils::permissions::permission_result::get_rule_behavior_description(
                                if behavior == crate::services::hooks::PermissionBehavior::Deny {
                                    "deny"
                                } else { "ask" }
                            )))),
                };
                permission_updated_input = if matches!(
                    permission_behavior,
                    crate::services::hooks::PermissionBehavior::Allow
                        | crate::services::hooks::PermissionBehavior::Ask
                ) {
                    result.updated_input.clone()
                } else {
                    None
                };
            }
            _ => {
                if let Some(updated_input) = result.updated_input.as_ref() {
                    // hookUpdatedInput mutates processedInput independently of
                    // hookPermissionResult in official toolExecution.ts.
                    processed_input_update = Some(updated_input.clone());
                }
            }
        }
        output
            .permission_updates
            .extend(result.permission_updates.iter().cloned());
        if let Some(additional_context) = result.additional_context.as_ref() {
            yield_hook_message(
                &mut output,
                &mut hook_infos,
                AttachmentMessage::new(Attachment::HookAdditionalContext {
                    content: vec![additional_context.clone()],
                    hook_name: hook_name.clone(),
                    tool_use_id: request.tool_use_id.clone(),
                    hook_event: "PreToolUse".to_string(),
                }),
            );
        }
    }
    // CC `toolHooks.ts:581-601`: after a value, a run whose signal aborted
    // yields `hook_cancelled` and the `stop` that ends the tool call
    // (`toolExecution.ts:848-860`). The batch reaches this port once it has
    // settled, so the check runs once, after the last value, and only if a
    // hook yielded one, as in CC; the throw a batch ends with is then never
    // reached.
    let aborted = abort_controller.is_some_and(crate::tool::AbortController::is_aborted);
    // A cancelled prompt or agent hook yields nothing.
    let yielded_a_value = results.iter().any(|result| {
        result.outcome != crate::services::hooks::HookOutcome::Cancelled || result.message.is_some()
    });
    if aborted && yielded_a_value {
        yield_hook_message(
            &mut output,
            &mut hook_infos,
            AttachmentMessage::new(Attachment::HookCancelled {
                hook_name: hook_name.clone(),
                tool_use_id: request.tool_use_id.clone(),
                hook_event: "PreToolUse".to_string(),
                command: None,
                duration_ms: None,
            }),
        );
        output.stop_execution = true;
    } else if let Some(thrown) = results.thrown.as_ref() {
        // CC `toolHooks.ts:645-649`: the batch threw out of the `for await`,
        // past its per-result try; the outer catch logs it and yields the
        // `stop`.
        log_thrown_hook_error(thrown);
        output.stop_execution = true;
    }
    output.updated_input = match output.permission_behavior {
        Some(crate::services::hooks::PermissionBehavior::Deny) => None,
        Some(crate::services::hooks::PermissionBehavior::Allow)
        | Some(crate::services::hooks::PermissionBehavior::Ask) => {
            permission_updated_input.or(processed_input_update)
        }
        _ => processed_input_update,
    };
    // `toolExecution.ts:848-860`: a `stop` returns before the timing row.
    if !output.stop_execution {
        yield_hook_timing_summary(
            &mut output,
            "PreToolUse",
            hook_infos,
            hook_start.elapsed().as_millis() as u64,
        );
    }
    output
}

/// Maps to: CC `services/tools/toolHooks.ts#runPostToolUseHooks`.
pub async fn run_post_tool_use_hooks(
    request: &PermissionRequest,
    message: Option<&RenderableMessage>,
    raw_tool_response: Option<&serde_json::Value>,
    config: &RegisteredHooks,
    hook_context: &HookContext,
    base_env: Vec<(String, String)>,
    abort_controller: Option<&crate::tool::AbortController>,
    on_tool_progress: &crate::tool::ToolProgressSink,
    tool_use_context: Option<&crate::tool::ToolUseContext>,
) -> ToolHookSeamResult {
    let response = raw_tool_response
        .cloned()
        .unwrap_or_else(|| tool_response_for_hook(message, &request.tool_name));
    // `toolExecution.ts:1482` `postToolHookStart`.
    let hook_start = std::time::Instant::now();
    let announced = std::sync::Mutex::new(Vec::new());
    let collect_progress = |data: crate::types::hooks::HookProgress| {
        announced
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(data);
    };
    let results = crate::services::hooks::tool::execute_post_tool_hooks(
        config,
        &request.tool_name,
        &request.tool_use_id,
        &request.input,
        &response,
        hook_context,
        base_env,
        abort_controller,
        Some(&collect_progress),
        tool_use_context,
    )
    .await;
    for data in announced
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        forward_hook_progress(on_tool_progress, &request.tool_use_id, data);
    }
    let hook_name = format!("PostToolUse:{}", request.tool_name);
    let mut output = ToolHookSeamResult::default();
    let mut hook_infos = Vec::new();
    // CC `executeHooks` yields a hook's `preventContinuation` before
    // anything else of it (`hooks.ts:2747-2756`), and `runPostToolUseHooks`
    // returns on it (`toolHooks.ts:118-130`): that hook's blocking error,
    // messages and context, and every hook settled after it, are dropped —
    // so none of them gives the timing row an info either.
    let mut stopped = false;
    for result in &results {
        if yielded_hook_cancelled(result) {
            // CC `:67-86`: its own `hook_cancelled` instead of the hook's,
            // then `continue`.
            yield_hook_message(
                &mut output,
                &mut hook_infos,
                AttachmentMessage::new(Attachment::HookCancelled {
                    hook_name: hook_name.clone(),
                    tool_use_id: request.tool_use_id.clone(),
                    hook_event: "PostToolUse".to_string(),
                    command: None,
                    duration_ms: None,
                }),
            );
            continue;
        }
        if result.prevent_continuation {
            yield_hook_message(
                &mut output,
                &mut hook_infos,
                AttachmentMessage::new(Attachment::HookStoppedContinuation {
                    message: result
                        .stop_reason
                        .clone()
                        .filter(|reason| !reason.is_empty())
                        .unwrap_or_else(|| "Execution stopped by PostToolUse hook".to_string()),
                    hook_name: hook_name.clone(),
                    tool_use_id: request.tool_use_id.clone(),
                    hook_event: "PostToolUse".to_string(),
                }),
            );
            output.prevent_continuation = true;
            stopped = true;
            break;
        }
        // CC `:88-115`, in `executeHooks`' order (`hooks.ts:2758-2778`): the
        // blocking error as its own `hook_blocking_error` — the whole
        // HookBlockingError object — and the hook's message unless it is
        // that same attachment (#31301), then its system message.
        if let Some(blocking_error) = result.blocking_error.as_ref() {
            yield_hook_message(
                &mut output,
                &mut hook_infos,
                AttachmentMessage::new(Attachment::HookBlockingError {
                    blocking_error: blocking_error.clone(),
                    hook_name: hook_name.clone(),
                    tool_use_id: request.tool_use_id.clone(),
                    hook_event: "PostToolUse".to_string(),
                }),
            );
        }
        if let Some(message) = result
            .message
            .clone()
            .filter(|message| !matches!(message.attachment, Attachment::HookBlockingError { .. }))
        {
            yield_hook_message(&mut output, &mut hook_infos, message);
        }
        if let Some(content) = result.system_message.clone() {
            yield_hook_message(
                &mut output,
                &mut hook_infos,
                AttachmentMessage::new(Attachment::HookSystemMessage {
                    content,
                    hook_name: hook_name.clone(),
                    tool_use_id: request.tool_use_id.clone(),
                    hook_event: "PostToolUse".to_string(),
                }),
            );
        }
        if let Some(additional_context) = result.additional_context.as_ref() {
            yield_hook_message(
                &mut output,
                &mut hook_infos,
                AttachmentMessage::new(Attachment::HookAdditionalContext {
                    content: vec![additional_context.clone()],
                    hook_name: hook_name.clone(),
                    tool_use_id: request.tool_use_id.clone(),
                    hook_event: "PostToolUse".to_string(),
                }),
            );
        }
        // CC `hooks.ts:2810-2818`, last of a hook's yields, when truthy;
        // `runPostToolUseHooks` passes it on for an MCP tool
        // (`toolHooks.ts:145-149`), and the caller replaces the output with it.
        if let Some(updated_output) = result
            .updated_mcp_tool_output
            .as_ref()
            .filter(|updated_output| crate::utils::zod::js_to_boolean(updated_output))
        {
            output.updated_mcp_tool_output = Some(updated_output.clone());
        }
    }
    // CC `toolHooks.ts:188-190`: the outer catch logs it and the generator
    // ends; what was yielded stands, and nothing reaches the tool call. A
    // generator that returned on a stop never reads the batch's throw.
    if !stopped && let Some(thrown) = results.thrown.as_ref() {
        log_thrown_hook_error(thrown);
    }
    yield_hook_timing_summary(
        &mut output,
        "PostToolUse",
        hook_infos,
        hook_start.elapsed().as_millis() as u64,
    );
    output
}

/// Maps to: CC `services/tools/toolHooks.ts:193-221#runPostToolUseFailureHooks`.
///
/// `is_interrupt` is CC's own parameter (`:200`), typed `boolean | undefined`
/// and forwarded verbatim to `executePostToolUseFailureHooks` (`:218`). CC's
/// only caller — `toolExecution.ts:1700-1711` — always passes a boolean, so
/// this port takes a plain `bool` and always puts the key on the wire; the
/// `Option` seam lives one level down, in the builder that mirrors the schema.
pub async fn run_post_tool_use_failure_hooks(
    request: &PermissionRequest,
    message: Option<&RenderableMessage>,
    is_interrupt: bool,
    config: &RegisteredHooks,
    hook_context: &HookContext,
    base_env: Vec<(String, String)>,
    abort_controller: Option<&crate::tool::AbortController>,
    on_tool_progress: &crate::tool::ToolProgressSink,
    tool_use_context: Option<&crate::tool::ToolUseContext>,
) -> ToolHookSeamResult {
    let error = tool_result_content(message).unwrap_or_else(|| "Tool execution failed".to_string());
    let announced = std::sync::Mutex::new(Vec::new());
    let collect_progress = |data: crate::types::hooks::HookProgress| {
        announced
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(data);
    };
    let results = crate::services::hooks::tool::execute_post_tool_use_failure_hooks(
        config,
        &request.tool_name,
        &request.tool_use_id,
        &request.input,
        &error,
        Some(is_interrupt),
        hook_context,
        base_env,
        abort_controller,
        Some(&collect_progress),
        tool_use_context,
    )
    .await;
    for data in announced
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        forward_hook_progress(on_tool_progress, &request.tool_use_id, data);
    }
    let hook_name = format!("PostToolUseFailure:{}", request.tool_name);
    let mut output = ToolHookSeamResult::default();
    // `toolExecution.ts:1695-1735` makes no timing row for these.
    let mut hook_infos = Vec::new();
    for result in &results {
        if yielded_hook_cancelled(result) {
            // CC `:222-243`: its own `hook_cancelled`, then `continue`.
            yield_hook_message(
                &mut output,
                &mut hook_infos,
                AttachmentMessage::new(Attachment::HookCancelled {
                    hook_name: hook_name.clone(),
                    tool_use_id: request.tool_use_id.clone(),
                    hook_event: "PostToolUseFailure".to_string(),
                    command: None,
                    duration_ms: None,
                }),
            );
            continue;
        }
        // CC `:245-267`, as PostToolUse's: the blocking error as its own
        // `hook_blocking_error`, the hook's message unless it is that same
        // attachment (#31301), then its system message.
        if let Some(blocking_error) = result.blocking_error.as_ref() {
            yield_hook_message(
                &mut output,
                &mut hook_infos,
                AttachmentMessage::new(Attachment::HookBlockingError {
                    blocking_error: blocking_error.clone(),
                    hook_name: hook_name.clone(),
                    tool_use_id: request.tool_use_id.clone(),
                    hook_event: "PostToolUseFailure".to_string(),
                }),
            );
        }
        if let Some(message) = result
            .message
            .clone()
            .filter(|message| !matches!(message.attachment, Attachment::HookBlockingError { .. }))
        {
            yield_hook_message(&mut output, &mut hook_infos, message);
        }
        if let Some(content) = result.system_message.clone() {
            yield_hook_message(
                &mut output,
                &mut hook_infos,
                AttachmentMessage::new(Attachment::HookSystemMessage {
                    content,
                    hook_name: hook_name.clone(),
                    tool_use_id: request.tool_use_id.clone(),
                    hook_event: "PostToolUseFailure".to_string(),
                }),
            );
        }
        // CC `runPostToolUseFailureHooks` (`toolHooks.ts:193-321`) has no
        // `preventContinuation` branch: a failure hook's `continue: false`
        // stops nothing, and the rest of its output is read.
        if let Some(additional_context) = result.additional_context.as_ref() {
            yield_hook_message(
                &mut output,
                &mut hook_infos,
                AttachmentMessage::new(Attachment::HookAdditionalContext {
                    content: vec![additional_context.clone()],
                    hook_name: hook_name.clone(),
                    tool_use_id: request.tool_use_id.clone(),
                    hook_event: "PostToolUseFailure".to_string(),
                }),
            );
        }
    }
    // CC `toolHooks.ts:316-318`: the outer catch logs it and the generator
    // ends; the failed call's `tool_result` goes out as before.
    if let Some(thrown) = results.thrown.as_ref() {
        log_thrown_hook_error(thrown);
    }
    output
}

/// Maps to: CC `services/tools/toolExecution.ts:1075-1099` PermissionDenied
/// loop, after an auto-mode classifier denial (the caller's gate).
/// Rust execution-seam extraction; no same-named upstream helper exists.
///
/// The hooks get the classifier's reason (`decisionReason.reason ??
/// 'Permission denied'`), and CC reads nothing of their results but `retry`:
/// any hook asking for one adds a meta message telling the model it may
/// retry. Their messages, blocking errors, context and `continue: false` go
/// nowhere, and nothing of them shows.
pub async fn run_permission_denied_hooks_with_config(
    request: &PermissionRequest,
    // The resolving decision's reason, as the caller's gate reads it.
    decision_reason: Option<&PermissionDecisionReason>,
    config: &RegisteredHooks,
    hook_context: &HookContext,
    base_env: Vec<(String, String)>,
    abort_controller: Option<&crate::tool::AbortController>,
    tool_use_context: Option<&crate::tool::ToolUseContext>,
) -> ToolHookSeamResult {
    let reason = match decision_reason {
        Some(PermissionDecisionReason::Classifier { reason, .. }) => reason.as_str(),
        _ => "Permission denied",
    };
    let results = crate::services::hooks::tool::execute_permission_denied_hooks(
        config,
        &request.tool_name,
        &request.tool_use_id,
        &request.input,
        reason,
        hook_context,
        base_env,
        abort_controller,
        tool_use_context,
    )
    .await;
    let mut output = ToolHookSeamResult::default();
    if results.iter().any(|result| result.retry == Some(true)) {
        output.model_messages.push(Message::User(
            crate::utils::messages::create_user_message_with_meta(
                "The PermissionDenied hook indicated this command is now approved. You may retry it if you would like."
                    .to_string(),
                true,
            ),
        ));
    }
    // CC `toolExecution.ts:1081` has no try: the throw rejects the tool call,
    // and `runToolUse`'s catch (`:469-489`) answers it — the caller does that.
    output.thrown = results.thrown.clone();
    output
}

/// Maps to: CC `hooks/toolPermission/PermissionContext.ts:216-263#runHooks`.
/// Rust execution-seam extraction; `executePermissionRequestHooks` itself is
/// owned by services/hooks/permission_request.rs, not this consumer.
pub async fn run_permission_request_hooks_with_config(
    request: &PermissionRequest,
    config: &RegisteredHooks,
    hook_context: &HookContext,
    base_env: Vec<(String, String)>,
    abort_controller: Option<&crate::tool::AbortController>,
    tool_use_context: Option<&crate::tool::ToolUseContext>,
) -> ToolHookSeamResult {
    let results =
        crate::services::hooks::permission_request::execute_permission_request_hooks_with_context(
            config,
            request,
            hook_context,
            base_env,
            abort_controller,
            tool_use_context,
        )
        .await;
    let mut output = ToolHookSeamResult::default();
    // CC PermissionContext.ts:230-262 consumes the first actual nested
    // PermissionRequest decision. A top-level permissionBehavior is not one,
    // and later hook decisions must not overwrite its input or permissions.
    // executeHooks still materializes its completions here (partial latency).
    if let Some(decision) = results
        .iter()
        .find_map(|result| result.permission_request_result.as_ref())
    {
        output.permission_request_result = Some(decision.clone());
        match decision {
            crate::types::hooks::PermissionRequestResult::Allow {
                updated_input,
                updated_permissions,
            } => {
                output.permission_behavior =
                    Some(crate::services::hooks::PermissionBehavior::Allow);
                output.updated_input = updated_input.clone();
                output.permission_updates = updated_permissions.clone();
            }
            crate::types::hooks::PermissionRequestResult::Deny { interrupt, .. } => {
                output.permission_behavior = Some(crate::services::hooks::PermissionBehavior::Deny);
                if *interrupt == Some(true) {
                    if let Some(abort) = abort_controller {
                        abort.abort();
                    }
                }
            }
        }
    }
    // CC `PermissionContext.ts:216-263` has no catch. A decision yielded
    // before the throw returned first; otherwise the rejection reaches
    // `interactiveHandler.ts:414`'s unawaited call (logged as unhandled) or
    // `coordinatorHandler.ts:31-54`'s `logError`, and the dialog follows
    // either way.
    if output.permission_request_result.is_none() {
        if let Some(thrown) = results.thrown.as_ref() {
            log_thrown_hook_error(thrown);
        }
    }
    // `PermissionContext.ts:222-262` reads only the decision: no rows.
    output
}

/// One message a tool-hook generator yields.
///
/// Maps to: CC `toolExecution.ts:811-830` and `:1500-1530` (PostToolUse
/// and PostToolUseFailure messages likewise): the message goes onto
/// `resultingMessages` once, where the list draws it and the history keeps
/// it, and a message carrying both `command` and `durationMs` gives the
/// timing row an info. The port carries it twice under its one uuid, as
/// `tool_execution::push_hook_permission_decision_attachment` does: the
/// row the REPL keeps and the history half. A kind the list never draws
/// (`nullRenderingAttachments.ts`) gets its row as well: CC's list drops it
/// from what it draws (`Messages.tsx:590-596`) but `buildMessageLookups`
/// reads every message (`:648`), and a `hook_success` is how a quiet hook
/// counts as resolved (`utils/messages.ts:1274-1291`).
fn yield_hook_message(
    output: &mut ToolHookSeamResult,
    hook_infos: &mut Vec<StopHookInfo>,
    message: AttachmentMessage,
) {
    if let Some(info) = yielded_hook_info(&message.attachment) {
        hook_infos.push(info);
    }
    output.messages.push(RenderableMessage {
        uuid: message.uuid.clone(),
        kind: RenderableMessageKind::Attachment(message.attachment.clone()),
    });
    output.model_messages.push(Message::Attachment(message));
}

/// A tool event's `hook_progress`, re-wrapped with the call as parent and
/// handed to the call's progress transport.
///
/// Maps to: CC `toolExecution.ts:812-813` — PreToolUse's progress goes to
/// `onToolProgress` as the batch announces it, which `runToolUse` wraps with
/// `parentToolUseID: toolUseID` (`:549-555`). PostToolUse's and
/// PostToolUseFailure's go onto `resultingMessages` instead (`:1515`,
/// `:1700-1712`) and are released when the call returns, the streaming
/// executor yielding progress ahead of the result
/// (`StreamingToolExecutor.ts:367-369`). Their run functions therefore collect
/// them and send them through this transport once the batch has settled,
/// before the result: the port's carrier for that release.
/// `result.message?.attachment.type === 'hook_cancelled'` (`toolHooks.ts`): a
/// cancelled prompt or agent hook carries no message.
fn yielded_hook_cancelled(result: &crate::services::hooks::HookResult) -> bool {
    matches!(
        result.message.as_ref().map(|message| &message.attachment),
        Some(Attachment::HookCancelled { .. })
    )
}

fn forward_hook_progress(
    on_tool_progress: &crate::tool::ToolProgressSink,
    tool_use_id: &str,
    data: crate::types::hooks::HookProgress,
) {
    if let Some(sink) = on_tool_progress.0.as_ref() {
        sink(crate::types::tools::ToolProgress::HookProgress {
            parent_tool_use_id: crate::types::ids::ToolUseId(tool_use_id.to_string()),
            tool_use_id: tool_use_id.to_string(),
            data,
        });
    }
}

/// CC's `'command' in att && att.command !== undefined && 'durationMs' in att
/// && att.durationMs !== undefined` (`toolExecution.ts:818-828`,
/// `:1503-1527`): the info a yielded hook attachment gives the timing row.
fn yielded_hook_info(attachment: &Attachment) -> Option<StopHookInfo> {
    let (command, duration_ms) = match attachment {
        Attachment::HookSuccess {
            command,
            duration_ms,
            ..
        }
        | Attachment::HookNonBlockingError {
            command,
            duration_ms,
            ..
        }
        | Attachment::HookErrorDuringExecution {
            command,
            duration_ms,
            ..
        }
        | Attachment::HookCancelled {
            command,
            duration_ms,
            ..
        } => (command.as_ref()?, (*duration_ms)?),
        _ => return None,
    };
    Some(StopHookInfo {
        command: Some(command.clone()),
        prompt_text: None,
        duration_ms: Some(duration_ms),
        output: None,
        error: None,
        prevented_continuation: false,
    })
}

/// Maps to: CC `toolExecution.ts:871-890` (PreToolUse) and `:1543-1562`
/// (PostToolUse): an internal build shows a hooks run that took longer than
/// `HOOK_TIMING_DISPLAY_THRESHOLD_MS` of wall-clock time as a timing row,
/// `createStopHookSummaryMessage` (`utils/messages.ts:4398-4426`) with the
/// yielded attachments' infos and nothing else. PostToolUseFailure and
/// PermissionRequest have none. It goes onto `resultingMessages` like the
/// hooks' own messages, so it takes both carriers under one uuid, as
/// `yield_hook_message` does.
fn yield_hook_timing_summary(
    output: &mut ToolHookSeamResult,
    event: &str,
    hook_infos: Vec<StopHookInfo>,
    duration_ms: u64,
) {
    if !crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Ui,
    ) || hook_infos.is_empty()
        || duration_ms <= crate::services::tools::tool_execution::HOOK_TIMING_DISPLAY_THRESHOLD_MS
    {
        return;
    }
    let uuid = uuid::Uuid::new_v4().to_string();
    let summary = SystemMessage::StopHookSummary {
        base: crate::types::message::SystemBase::with_uuid(uuid.clone()),
        hook_label: Some(event.to_string()),
        hook_count: hook_infos.len(),
        hook_infos,
        hook_errors: Vec::new(),
        prevented_continuation: false,
        stop_reason: None,
        has_output: false,
        level: crate::types::message::SystemMessageLevel::Suggestion,
        tool_use_id: None,
        total_duration_ms: Some(duration_ms),
    };
    output.messages.push(RenderableMessage {
        uuid,
        kind: RenderableMessageKind::System(summary.clone()),
    });
    output.model_messages.push(Message::System(summary));
}

fn tool_response_for_hook(
    message: Option<&RenderableMessage>,
    tool_name: &str,
) -> serde_json::Value {
    let Some(tool_result) = message.and_then(user_tool_result_block) else {
        return serde_json::Value::Null;
    };
    let tool_use_id = (!tool_result.tool_use_id.0.is_empty())
        .then(|| serde_json::Value::String(tool_result.tool_use_id.0.clone()))
        .unwrap_or(serde_json::Value::Null);
    serde_json::json!({
        "tool_use_id": tool_use_id,
        "tool_name": tool_name,
        "status": format!("{:?}", tool_result.derived_status()),
        "content": tool_result.content,
    })
}

/// One block per row (normalize-guaranteed): the row's block is the first
/// content block.
fn user_tool_result_block(
    message: &RenderableMessage,
) -> Option<&crate::types::message::ToolResult> {
    match &message.kind {
        RenderableMessageKind::User { message } => match message.first_content_block() {
            Some(crate::types::message::UserContent::ToolResult(tool_result)) => Some(tool_result),
            _ => None,
        },
        _ => None,
    }
}

fn tool_result_content(message: Option<&RenderableMessage>) -> Option<String> {
    message
        .and_then(user_tool_result_block)
        .map(|tool_result| tool_result.content.clone())
}

#[cfg(test)]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::TEST_ENV_LOCK;

    /// Parse a settings-shaped hooks fixture and fold it into the
    /// execution-facing `RegisteredHooks` table.
    fn registered_from_value(
        value: serde_json::Value,
    ) -> Result<RegisteredHooks, serde_json::Error> {
        let config: crate::services::hooks::HooksConfig = serde_json::from_value(value)?;
        Ok(crate::services::hooks::test_support::registered_config(
            &config,
        ))
    }

    fn read_request(tool_use_id: &str) -> PermissionRequest {
        PermissionRequest {
            permission_result: None,
            id: format!("permission-{tool_use_id}"),
            tool_use_id: tool_use_id.to_string(),
            tool_name: "Read".to_string(),
            mcp_info: None,
            decision_reason: None,
            description: "Read".to_string(),
            message: String::new(),
            input_summary: "/tmp/input.txt".to_string(),
            input: serde_json::json!({"file_path":"/tmp/input.txt"}),
            call_input: None,
            rule: crate::types::permissions::PermissionRuleValue::new("Read", None),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: crate::types::permissions::PermissionMode::Default,
        }
    }

    /// One `HookContext` standing in for CC's `(permissionMode,
    /// toolUseContext)` pair — the shape
    /// `services/tools/tool_execution.rs#tool_hook_context` builds in
    /// production.
    #[cfg(unix)]
    fn subagent_hook_context() -> HookContext {
        HookContext {
            session_id: "session-triple".to_string(),
            transcript_path: "/tmp/session-triple.jsonl".to_string(),
            cwd: "/tmp/triple".to_string(),
            permission_mode: Some("acceptEdits".to_string()),
            agent_id: Some("agent-triple".to_string()),
            agent_type: Some("code-reviewer".to_string()),
        }
    }

    /// Maps to: CC `utils/hooks.ts:324-326` — `permission_mode`, `agent_id` and
    /// `agent_type` are BASE keys, spread by `createBaseHookInput` into every
    /// tool-event payload (`:3419`, `:3461`, `:3510`, `:3546`, `:4175`).
    ///
    /// Old shape: `tool_event_base_input()` took no argument and started from
    /// `HookContext::default()`, so all five events shipped without the triple
    /// (PermissionRequest reconstructed `permission_mode` alone). The
    /// assertions below reported `Null` for each missing key.
    ///
    /// This drives the five `run_*` seams — the layer `tool_execution.rs`
    /// actually calls — rather than the builders, so a future seam that forgets
    /// to forward its context fails here too.
    #[cfg(unix)]
    #[tokio::test]
    async fn every_tool_event_payload_carries_the_tool_use_context_triple() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let context = subagent_hook_context();
        let request = read_request("toolu_triple");

        async fn captured(
            event: &str,
            run: impl std::future::Future<Output = ToolHookSeamResult>,
        ) -> serde_json::Value {
            run.await;
            let path = std::env::temp_dir().join(format!("cometix-triple-{event}.json"));
            let raw = std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{event} hook received no stdin: {error}"));
            let _ = std::fs::remove_file(&path);
            serde_json::from_str(&raw).expect("the hook input is JSON")
        }

        fn config(event: &str) -> RegisteredHooks {
            registered_from_value(serde_json::json!({
                event: [{
                    "matcher": "Read",
                    "hooks": [{
                        "type": "command",
                        "command": format!(
                            "cat > '{}'",
                            std::env::temp_dir()
                                .join(format!("cometix-triple-{event}.json"))
                                .display()
                        ),
                        "timeout": 10
                    }]
                }]
            }))
            .expect("the capture fixture parses")
        }

        let payloads = vec![
            (
                "PreToolUse",
                captured(
                    "PreToolUse",
                    run_pre_tool_use_hooks(
                        &request,
                        &config("PreToolUse"),
                        &context,
                        Vec::new(),
                        None,
                        &crate::tool::ToolProgressSink::default(),
                        None,
                    ),
                )
                .await,
            ),
            (
                "PostToolUse",
                captured(
                    "PostToolUse",
                    run_post_tool_use_hooks(
                        &request,
                        None,
                        None,
                        &config("PostToolUse"),
                        &context,
                        Vec::new(),
                        None,
                        &crate::tool::ToolProgressSink::default(),
                        None,
                    ),
                )
                .await,
            ),
            (
                "PostToolUseFailure",
                captured(
                    "PostToolUseFailure",
                    run_post_tool_use_failure_hooks(
                        &request,
                        None,
                        false,
                        &config("PostToolUseFailure"),
                        &context,
                        Vec::new(),
                        None,
                        &crate::tool::ToolProgressSink::default(),
                        None,
                    ),
                )
                .await,
            ),
            (
                "PermissionDenied",
                captured(
                    "PermissionDenied",
                    run_permission_denied_hooks_with_config(
                        &request,
                        None,
                        &config("PermissionDenied"),
                        &context,
                        Vec::new(),
                        None,
                        None,
                    ),
                )
                .await,
            ),
            (
                "PermissionRequest",
                captured(
                    "PermissionRequest",
                    run_permission_request_hooks_with_config(
                        &request,
                        &config("PermissionRequest"),
                        &context,
                        Vec::new(),
                        None,
                        None,
                    ),
                )
                .await,
            ),
        ];

        for (event, payload) in payloads {
            assert_eq!(payload["hook_event_name"], event);
            assert_eq!(payload["agent_id"], "agent-triple", "{event} agent_id");
            assert_eq!(payload["agent_type"], "code-reviewer", "{event} agent_type");
            assert_eq!(
                payload["permission_mode"], "acceptEdits",
                "{event} permission_mode"
            );
            // The three base keys 3933d3e landed stay put.
            assert_eq!(
                payload["session_id"], "session-triple",
                "{event} session_id"
            );
            assert_eq!(
                payload["transcript_path"], "/tmp/session-triple.jsonl",
                "{event} transcript_path"
            );
            assert_eq!(payload["cwd"], "/tmp/triple", "{event} cwd");
        }
    }

    /// Maps to: CC `services/tools/toolExecution.ts:1694`/`:1707` →
    /// `toolHooks.ts:200`/`:218` → `utils/hooks.ts:3516` — `is_interrupt` is
    /// written unconditionally, so `false` IS on the wire and only the
    /// `undefined` parameter drops the key.
    ///
    /// Old shape: `run_post_tool_use_failure_hooks` had no `is_interrupt`
    /// parameter and the builder never wrote the key, so both halves below
    /// reported `Null`.
    #[cfg(unix)]
    #[tokio::test]
    async fn post_tool_use_failure_payload_carries_is_interrupt_both_ways() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let request = read_request("toolu_interrupt");

        async fn captured(is_interrupt: bool, request: &PermissionRequest) -> serde_json::Value {
            let path = std::env::temp_dir().join(format!(
                "cometix-is-interrupt-{}.json",
                uuid::Uuid::new_v4().simple()
            ));
            let config = registered_from_value(serde_json::json!({
                "PostToolUseFailure": [{
                    "matcher": "Read",
                    "hooks": [{"type": "command", "command": format!("cat > '{}'", path.display()), "timeout": 10}]
                }]
            }))
            .expect("the capture fixture parses");
            run_post_tool_use_failure_hooks(
                request,
                None,
                is_interrupt,
                &config,
                &HookContext::default(),
                Vec::new(),
                None,
                &crate::tool::ToolProgressSink::default(),
                None,
            )
            .await;
            let raw = std::fs::read_to_string(&path).expect("the hook received its stdin");
            let _ = std::fs::remove_file(&path);
            serde_json::from_str(&raw).expect("the hook input is JSON")
        }

        let interrupted = captured(true, &request).await;
        assert_eq!(interrupted["is_interrupt"], serde_json::json!(true));
        // The rest of the failure payload is unchanged by the flag.
        assert_eq!(interrupted["hook_event_name"], "PostToolUseFailure");
        assert_eq!(interrupted["tool_use_id"], "toolu_interrupt");
        assert_eq!(interrupted["error"], "Tool execution failed");

        let failed = captured(false, &request).await;
        assert_eq!(
            failed["is_interrupt"],
            serde_json::json!(false),
            "CC writes the key for a plain failure too — `false !== undefined`"
        );
    }

    /// Two PostToolUseFailure callbacks for Read: the first answers with
    /// `additionalContext`, the second, once the first has settled, for
    /// another event.
    fn failure_context_then_wrong_event() -> RegisteredHooks {
        use crate::services::hooks::{HookCallback, RegisteredHook, RegisteredHookMatcher};
        let (settled, first_settled) = async_channel::bounded::<()>(1);
        let context = RegisteredHook::Callback(HookCallback {
            callback: std::sync::Arc::new(move |_, _| {
                let settled = settled.clone();
                Box::pin(async move {
                    let _ = settled.try_send(());
                    serde_json::json!({"hookSpecificOutput": {
                        "hookEventName": "PostToolUseFailure",
                        "additionalContext": "earlier context"
                    }})
                })
            }),
            timeout: Some(30),
            internal: false,
        });
        let wrong_event = RegisteredHook::Callback(HookCallback {
            callback: std::sync::Arc::new(move |_, _| {
                let first_settled = first_settled.clone();
                Box::pin(async move {
                    let _ = first_settled.recv().await;
                    serde_json::json!({"hookSpecificOutput": {"hookEventName": "PreToolUse"}})
                })
            }),
            timeout: Some(30),
            internal: false,
        });
        std::collections::HashMap::from([(
            "PostToolUseFailure".to_string(),
            vec![RegisteredHookMatcher {
                matcher: Some("Read".to_string()),
                hooks: vec![wrong_event, context],
                ..Default::default()
            }],
        )])
    }

    /// CC `toolHooks.ts:316-318`: a PostToolUseFailure batch that throws
    /// (`hooks.ts:582-590`, a callback naming another event) is logged by
    /// the outer catch and the generator ends. What it yielded before the
    /// throw stands, and nothing reaches the tool call: the failed call's
    /// `tool_result` goes out as it was.
    #[tokio::test]
    async fn a_throwing_post_tool_use_failure_batch_keeps_what_settled_like_official() {
        use crate::utils::test_env::EnvVarGuard;
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        // `logError` records nothing under these (`utils/log.ts:158-170`).
        let _reporting: Vec<EnvVarGuard> = [
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
            "DISABLE_ERROR_REPORTING",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
        ]
        .into_iter()
        .map(EnvVarGuard::unset)
        .collect();
        crate::utils::log::_reset_error_log_for_testing();

        let output = run_post_tool_use_failure_hooks(
            &read_request("toolu_failure_throw"),
            None,
            false,
            &failure_context_then_wrong_event(),
            &HookContext::default(),
            Vec::new(),
            None,
            &crate::tool::ToolProgressSink::default(),
            None,
        )
        .await;

        let wires: Vec<serde_json::Value> = output
            .model_messages
            .iter()
            .filter_map(|message| match message {
                Message::Attachment(attachment) => Some(attachment.attachment.to_wire()),
                _ => None,
            })
            .collect();
        // The settled callback's `hook_success` (`hooks.ts:4874-4893`), then
        // its context.
        assert_eq!(wires.len(), 2, "{wires:?}");
        assert_eq!(wires[0]["type"], "hook_success");
        assert_eq!(wires[1]["type"], "hook_additional_context");
        assert_eq!(wires[1]["content"], serde_json::json!(["earlier context"]));
        assert_eq!(wires[1]["hookEvent"], "PostToolUseFailure");
        assert!(
            output.thrown.is_none(),
            "only PermissionDenied hands its throw to the tool call"
        );
        assert!(!output.stop_execution);
        assert!(
            crate::utils::log::get_in_memory_errors().iter().any(|error| error
                .error
                .starts_with(
                    "Error: Hook returned incorrect event name: expected 'PostToolUseFailure' but got 'PreToolUse'. Full stdout: "
                )),
            "the outer catch logs the throw"
        );
    }
}

#[cfg(test)]
mod phase_tp_a_tests {
    //! Phase validation RV-5: what the post-tool hook families read of a
    //! `continue: false`, and PermissionDenied's `retry`.
    use super::*;
    use crate::services::hooks::{HookCallback, RegisteredHook, RegisteredHookMatcher};
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    fn request(tool_use_id: &str) -> PermissionRequest {
        crate::utils::permissions::permissions::mock_permission_request_with_input(
            format!("permission-{tool_use_id}"),
            tool_use_id,
            "Read",
            "/tmp/input.txt",
            json!({"file_path": "/tmp/input.txt"}),
            crate::types::permissions::PermissionMode::Default,
        )
    }

    fn hooks(event: &str, hooks: Vec<RegisteredHook>) -> RegisteredHooks {
        RegisteredHooks::from([(
            event.to_string(),
            vec![RegisteredHookMatcher {
                matcher: None,
                hooks,
                ..Default::default()
            }],
        )])
    }

    fn commands(event: &str, commands: &[&str]) -> RegisteredHooks {
        let config: crate::services::hooks::HooksConfig = serde_json::from_value(json!({
            event: [{"hooks": commands
                .iter()
                .map(|command| json!({"type": "command", "command": command, "timeout": 20}))
                .collect::<Vec<_>>()}]
        }))
        .expect("the hooks fixture parses");
        crate::services::hooks::test_support::registered_config(&config)
    }

    fn capturing(output: Value, seen: Arc<Mutex<Vec<Value>>>) -> RegisteredHook {
        RegisteredHook::Callback(HookCallback {
            callback: Arc::new(move |input, _| {
                seen.lock().unwrap().push(input);
                let output = output.clone();
                Box::pin(async move { output })
            }),
            timeout: Some(30),
            internal: false,
        })
    }

    fn wires(messages: &[Message]) -> Vec<Value> {
        messages
            .iter()
            .filter_map(|message| match message {
                Message::Attachment(attachment) => Some(attachment.attachment.to_wire()),
                _ => None,
            })
            .collect()
    }

    /// CC `hooks.ts:2747-2756` yields a hook's `preventContinuation` first and
    /// `toolHooks.ts:118-130` returns on it: only `hook_stopped_continuation`
    /// comes of the stopping hook — its context and blocking error, and every
    /// hook that settles after it, are dropped — and the rows and the timing
    /// row are the hooks' settled before it.
    #[tokio::test]
    async fn post_tool_use_stops_at_the_first_continue_false_like_official() {
        // The timing row is internal-only (`toolExecution.ts:1546`); the
        // run outlasts its threshold, as the stopping hook alone sleeps 1s.
        let _audience = crate::utils::test_env::AudienceOverrideGuard::set(
            crate::utils::build_profile::BuildAudience::AnthropicInternal,
        );
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let config = commands(
            "PostToolUse",
            &[
                "printf ok",
                r#"sleep 1; printf '%s' '{"continue":false,"stopReason":"post stop","decision":"block","reason":"r","hookSpecificOutput":{"hookEventName":"PostToolUse","additionalContext":"stop ctx"}}'"#,
                r#"sleep 2.5; printf '%s' '{"hookSpecificOutput":{"hookEventName":"PostToolUse","additionalContext":"after ctx"}}'"#,
            ],
        );
        let output = run_post_tool_use_hooks(
            &request("toolu_post_stop"),
            None,
            Some(&json!({"file": "x"})),
            &config,
            &HookContext::default(),
            Vec::new(),
            None,
            &crate::tool::ToolProgressSink::default(),
            None,
        )
        .await;

        // `printf ok`'s `hook_success`, then the stop.
        let wires = wires(&output.model_messages);
        assert_eq!(wires.len(), 2, "{wires:#?}");
        assert_eq!(wires[0]["type"], "hook_success");
        assert_eq!(wires[0]["content"], "ok");
        assert_eq!(wires[1]["type"], "hook_stopped_continuation");
        assert_eq!(wires[1]["message"], "post stop");
        assert!(output.prevent_continuation);
        // The stop is drawn too, under the same uuid as its history half.
        let Message::Attachment(stop) = &output.model_messages[1] else {
            panic!("the stop is an attachment");
        };
        assert!(output.messages.iter().any(|row| row.uuid == stop.uuid
            && matches!(
                row.kind,
                RenderableMessageKind::Attachment(Attachment::HookStoppedContinuation { .. })
            )));
        let rendered = format!("{:?}", output.messages);
        assert!(!rendered.contains("stop ctx") && !rendered.contains("after ctx"));
        let commands: Vec<Vec<Option<String>>> = output
            .messages
            .iter()
            .filter_map(|message| match &message.kind {
                RenderableMessageKind::System(SystemMessage::StopHookSummary {
                    hook_infos,
                    ..
                }) => Some(hook_infos.iter().map(|info| info.command.clone()).collect()),
                _ => None,
            })
            .collect();
        assert_eq!(
            commands,
            [[Some("printf ok".to_string())]],
            "only the hook settled before the stop"
        );
    }

    /// CC `runPostToolUseFailureHooks` (`toolHooks.ts:193-321`) has no
    /// `preventContinuation` branch: a failure hook's `continue: false` adds
    /// no stop, and its blocking error and context go out as usual.
    #[tokio::test]
    async fn post_tool_use_failure_reads_past_continue_false_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let config = hooks(
            "PostToolUseFailure",
            vec![capturing(
                json!({
                    "continue": false,
                    "stopReason": "fail stop",
                    "decision": "block",
                    "reason": "fail block",
                    "hookSpecificOutput": {
                        "hookEventName": "PostToolUseFailure",
                        "additionalContext": "fail ctx"
                    }
                }),
                seen,
            )],
        );
        let failed = RenderableMessage::user_tool_result(
            "row-failure",
            "toolu_failure_continue",
            "it broke",
            true,
        );
        let output = run_post_tool_use_failure_hooks(
            &request("toolu_failure_continue"),
            Some(&failed),
            false,
            &config,
            &HookContext::default(),
            Vec::new(),
            None,
            &crate::tool::ToolProgressSink::default(),
            None,
        )
        .await;

        let types: Vec<Value> = wires(&output.model_messages)
            .into_iter()
            .map(|wire| wire["type"].clone())
            .collect();
        let has = |kind: &str| types.contains(&json!(kind));
        assert!(has("hook_blocking_error"), "{types:?}");
        assert!(has("hook_additional_context"), "{types:?}");
        assert!(!has("hook_stopped_continuation"), "{types:?}");
        assert!(!output.prevent_continuation);
    }

    /// CC `toolExecution.ts:1075-1099`: the PermissionDenied hooks get the
    /// classifier's reason, and of their results only `retry` is read — a
    /// meta user message telling the model it may retry, and nothing shown.
    #[tokio::test]
    async fn permission_denied_reads_only_retry_and_gets_the_classifier_reason_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let config = hooks(
            "PermissionDenied",
            vec![capturing(
                json!({
                    "systemMessage": "not shown",
                    "hookSpecificOutput": {"hookEventName": "PermissionDenied", "retry": true}
                }),
                seen.clone(),
            )],
        );
        let reason = PermissionDecisionReason::Classifier {
            classifier: "auto-mode".to_string(),
            reason: "the classifier says no".to_string(),
        };
        let output = run_permission_denied_hooks_with_config(
            &request("toolu_denied_retry"),
            Some(&reason),
            &config,
            &HookContext::default(),
            Vec::new(),
            None,
            None,
        )
        .await;

        assert_eq!(seen.lock().unwrap()[0]["reason"], "the classifier says no");
        assert!(output.messages.is_empty(), "{:#?}", output.messages);
        assert!(
            matches!(
                &output.model_messages[..],
                [Message::User(user)] if matches!(
                    user.content.as_slice(),
                    [crate::types::message::UserContent::MetaText(text)]
                        if text.text == "The PermissionDenied hook indicated this command is now approved. You may retry it if you would like."
                )
            ),
            "{:#?}",
            output.model_messages
        );
    }
}
