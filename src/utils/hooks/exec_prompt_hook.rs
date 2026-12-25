//! Prompt hook execution.
//! Maps to: CC `utils/hooks/execPromptHook.ts`.
//!
//! Prompt hooks ask a small model to evaluate a condition and return
//! `{ok:boolean, reason?:string}`. This module owns the prompt-hook execution
//! boundary; matching/orchestration remains in the shared hook runner.

use super::hook_helpers::{add_arguments_to_prompt, hook_response_schema};
use crate::schemas::hooks::PromptHook;
use crate::services::api::claude::{Options, query_model_without_streaming};
use crate::services::hooks::{HookBlockingError, HookEvent, HookOutcome, HookResult};
use crate::tool::{AbortController, ToolUseContext};
use crate::types::message::{AssistantContent, Attachment, AttachmentMessage, Message};
use crate::utils::debug::log_for_debugging;
use crate::utils::string_utils::JsTrim;
use crate::utils::thinking::ThinkingConfig;
use std::time::Duration;

const SYSTEM_PROMPT: &str = "You are evaluating a hook in Claude Code.\n\nYour response must be a JSON object matching one of the following schemas:\n1. If the condition is met, return: {\"ok\": true}\n2. If the condition is not met, return: {\"ok\": false, \"reason\": \"Reason for why it is not met\"}";

/// Maps to: CC `execPromptHook(...)` (`:21-211`). `signal` is the hook's: the
/// run's abort under the executor's timeout.
#[allow(clippy::too_many_arguments)]
pub async fn exec_prompt_hook(
    hook: &PromptHook,
    hook_name: &str,
    hook_event: HookEvent,
    json_input: &str,
    signal: Option<&AbortController>,
    tool_use_context: &ToolUseContext,
    messages: Option<&[Message]>,
    tool_use_id: Option<&str>,
) -> HookResult {
    let tool_use_id = tool_use_id
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("hook-{}", uuid::Uuid::new_v4()));
    let non_blocking = |stderr: String, stdout: String| HookResult {
        outcome: HookOutcome::NonBlockingError,
        message: Some(AttachmentMessage::new(Attachment::HookNonBlockingError {
            hook_name: hook_name.to_string(),
            stderr,
            stdout,
            exit_code: 1,
            tool_use_id: tool_use_id.clone(),
            hook_event: hook_event.as_str().to_string(),
            command: None,
            duration_ms: None,
        })),
        ..Default::default()
    };
    let cancelled = || HookResult {
        outcome: HookOutcome::Cancelled,
        ..Default::default()
    };

    let processed_prompt = add_arguments_to_prompt(&hook.prompt, json_input);
    log_for_debugging(&format!(
        "Hooks: Processing prompt hook with prompt: {processed_prompt}"
    ));
    // No `processUserInput`: it would run the UserPromptSubmit hooks again.
    let mut messages_to_query = messages.map_or_else(Vec::new, <[Message]>::to_vec);
    messages_to_query.push(Message::User(crate::utils::messages::create_user_message(
        processed_prompt,
    )));
    log_for_debugging(&format!(
        "Hooks: Querying model with {} messages",
        messages_to_query.len()
    ));

    // `createCombinedAbortSignal(signal, { timeoutMs })` (`:55-59`).
    let timeout =
        Duration::from_millis(crate::schemas::hooks::hook_timeout_ms(hook.timeout, 30_000));
    let stopped = crate::services::hooks::exec::combined_signal_fires(signal, timeout);
    let combined = AbortController::default();

    let mut options = Options::new(
        hook.model
            .clone()
            .unwrap_or_else(crate::utils::model::model::get_small_fast_model),
        "hook_prompt".to_string(),
    );
    options.is_non_interactive_session = true;
    options.has_append_system_prompt = false;
    options.tool_choice = None;
    options.output_format = Some(serde_json::json!({
        "type": "json_schema",
        "schema": {
            "type": "object",
            "properties": {
                "ok": {"type": "boolean"},
                "reason": {"type": "string"}
            },
            "required": ["ok"],
            "additionalProperties": false
        }
    }));
    options.agent_id = tool_use_context
        .agent_id
        .clone()
        .map(crate::types::ids::AgentId);
    // `getToolPermissionContext` (`:75-78`): the tool descriptions read it.
    options.tool_permission_context =
        Some((*tool_use_context.get_app_state().tool_permission_context).clone());
    options.abort_signal = Some(combined.signal());

    let system_prompt = vec![SYSTEM_PROMPT.to_string()];
    let request = query_model_without_streaming(
        &messages_to_query,
        &system_prompt,
        &ThinkingConfig::Disabled,
        &tool_use_context.tools,
        &options,
    );
    // `stopped` first: an already aborted signal sends nothing.
    let response =
        match futures::future::select(std::pin::pin!(stopped), std::pin::pin!(request)).await {
            futures::future::Either::Left(_) => {
                combined.abort();
                return cancelled();
            }
            futures::future::Either::Right((response, _)) => response,
        };
    // CC's `queryModelWithoutStreaming` hands an API error back as the reply,
    // so its `API Error:` text is what gets parsed.
    let response = response.or_else(|error| {
        error
            .downcast::<crate::services::api::claude::QueryModelApiErrorMessage>()
            .map(|api_error| api_error.0.to_assistant_message())
    });
    let response = match response {
        Ok(response) => response,
        Err(_) if signal.is_some_and(AbortController::is_aborted) => return cancelled(),
        Err(error) => {
            log_for_debugging(&format!("Hooks: Prompt hook error: {error}"));
            return non_blocking(
                format!("Error executing prompt hook: {error}"),
                String::new(),
            );
        }
    };

    // `extractTextContent` joins the text blocks with nothing.
    let content = response
        .content
        .iter()
        .filter_map(|block| match block {
            AssistantContent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<String>();
    let units = content.encode_utf16().count();
    tool_use_context
        .response_length_sink
        .set(move |length| length + units);
    let full_response = content.js_trim();
    log_for_debugging(&format!("Hooks: Model response: {full_response}"));

    let json = crate::utils::json::safe_parse_json(Some(full_response), true);
    if !crate::services::hooks::lifecycle::is_truthy(&json) {
        log_for_debugging(&format!(
            "Hooks: error parsing response as JSON: {full_response}"
        ));
        return non_blocking(
            "JSON validation failed".to_string(),
            full_response.to_string(),
        );
    }
    let data = match crate::utils::zod::safe_parse(hook_response_schema(), &json) {
        Ok(data) => data,
        Err(error) => {
            let message = error.message();
            log_for_debugging(&format!(
                "Hooks: model response does not conform to expected schema: {message}"
            ));
            return non_blocking(
                format!("Schema validation failed: {message}"),
                full_response.to_string(),
            );
        }
    };

    if data["ok"] != true {
        let reason = data["reason"].as_str().map(str::to_owned);
        // A template literal spells an absent reason `undefined`.
        let shown = reason.as_deref().unwrap_or("undefined");
        log_for_debugging(&format!(
            "Hooks: Prompt hook condition was not met: {shown}"
        ));
        return HookResult {
            outcome: HookOutcome::Blocking,
            blocking_error: Some(HookBlockingError {
                blocking_error: format!("Prompt hook condition was not met: {shown}"),
                command: hook.prompt.clone(),
            }),
            prevent_continuation: true,
            stop_reason: reason,
            ..Default::default()
        };
    }

    log_for_debugging("Hooks: Prompt hook condition was met");
    HookResult {
        outcome: HookOutcome::Success,
        message: Some(AttachmentMessage::new(Attachment::HookSuccess {
            content: String::new(),
            hook_name: hook_name.to_string(),
            tool_use_id: tool_use_id.clone(),
            hook_event: hook_event.as_str().to_string(),
            stdout: None,
            stderr: None,
            exit_code: None,
            command: None,
            duration_ms: None,
        })),
        ..Default::default()
    }
}
