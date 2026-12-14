//! Teammate/Subagent hook execution.
//! Maps to: CC utils/hooks.ts:3709-3952 (executeTeammateIdleHooks, executeSubagentStartHooks).
//! SubagentStop is `executeStopHooks`' (`lifecycle::execute_stop_hooks`).

use super::exec::exec_command_hook;
use super::matching::get_matching_hooks;
use super::parsing::{
    ParsedHookOutput, parse_hook_output, process_hook_json_output, rejected_callback_output,
};
use super::{
    CommandExecResult, HookBatch, HookContext, HookEvent, HookInputBuilder, HookOutcome,
    HookResult, RegisteredHooks,
};
use std::time::{Duration, Instant};

const TOOL_HOOK_TIMEOUT_MS: u64 = 30_000;

/// The `...createBaseHookInput(...)` spread the teammate/subagent builders open
/// with. Neither CC site passes agent info (`hooks.ts:3717`, `:3939`), so the
/// base's `agent_type` is the main thread's (`hooks.ts:319`). SubagentStart
/// assigns its own `agent_id`/`agent_type` over those base slots, so it passes
/// them here.
fn teammate_base_input(
    permission_mode: Option<&str>,
    agent_id: Option<&str>,
    agent_type: Option<&str>,
) -> HookInputBuilder {
    HookInputBuilder::from_base(super::create_base_hook_input_object(&HookContext {
        permission_mode: permission_mode.map(str::to_string),
        agent_id: agent_id.map(str::to_string),
        agent_type: agent_type.map(str::to_string),
        ..Default::default()
    }))
}

/// Maps to: CC `executeTeammateIdleHooks()` (hooks.ts:3709-3729).
/// If a hook blocks (exit code 2), the teammate should continue working.
pub async fn execute_teammate_idle_hooks(
    config: &RegisteredHooks,
    teammate_name: &str,
    team_name: &str,
    permission_mode: Option<&str>,
    base_env: Vec<(String, String)>,
) -> HookBatch<HookResult> {
    // Maps to: CC `hooks.ts:1978-1999`. `executeTeammateIdleHooks`
    // (`:3723-3728`) passes no `matchQuery`.
    if crate::services::hooks::should_skip_hook_execution(HookEvent::TeammateIdle, "") {
        return HookBatch::default();
    }
    let matched = get_matching_hooks(config, HookEvent::TeammateIdle, "", None);
    if matched.is_empty() {
        return HookBatch::default();
    }

    let input_str = teammate_base_input(permission_mode, None, None)
        .set("hook_event_name", "TeammateIdle")
        .set("teammate_name", teammate_name)
        .set("team_name", team_name)
        .build()
        .to_string();

    // `executeHooks({hookInput, toolUseID: randomUUID(), …})` (`:3723-3728`)
    // with no matchQuery.
    let hook_event = HookEvent::TeammateIdle;
    let hook_name = super::lifecycle::hook_name(hook_event, None);
    let tool_use_id = uuid::Uuid::new_v4().to_string();
    let mut results = Vec::new();
    for hook in &matched {
        // CC hooks.ts:2147 — callback hooks resolve via the SDK consumer.
        let result = match &hook.hook {
            // CC hooks.ts:2165-2179 — this builder passes no `messages`.
            crate::schemas::hooks::RegisteredHook::Function(function) => {
                super::exec::function_hook_without_messages(
                    function,
                    &hook_name,
                    &tool_use_id,
                    hook_event,
                )
            }
            crate::schemas::hooks::RegisteredHook::Callback(callback) => {
                // `hooks.ts:2147-2161`: the batch's `toolUseID`, the
                // executor's timeout when the hook has none. No signal: this
                // builder is not given one yet.
                let (json, value) = super::exec::exec_callback_hook(
                    callback,
                    &input_str,
                    Some(tool_use_id.clone()),
                    None,
                    super::env::TOOL_HOOK_EXECUTION_TIMEOUT_MS,
                )
                .await;
                // `processHookJSONOutput` rejecting the answer throws out of
                // the whole batch (`:582-590`, no try around `:2147-2161`),
                // after what the hooks before it yielded.
                if let Some(thrown) = rejected_callback_output(&value, hook_event.as_str()) {
                    return HookBatch {
                        yielded: results,
                        thrown: Some(thrown),
                    };
                }
                process_hook_json_output(&json, "callback")
            }
            crate::schemas::hooks::RegisteredHook::Command(command) => {
                let timeout = command.timeout_ms(TOOL_HOOK_TIMEOUT_MS);
                let start = Instant::now();
                let exec_result = exec_command_hook(
                    command,
                    hook_event.as_str(),
                    &hook_name,
                    &input_str,
                    Duration::from_millis(timeout),
                    base_env.clone(),
                    hook.plugin_root.as_deref(),
                    hook.plugin_id.as_deref(),
                    None,
                    false,
                )
                .await;

                let mut result = match parse_hook_output(&exec_result.stdout) {
                    ParsedHookOutput::Json(json) => {
                        process_hook_json_output(&json, &command.command)
                    }
                    _ => HookResult::default(),
                };
                attach_hook_execution_metadata(&mut result, &command.command, start, &exec_result);
                result
            }
        };

        let should_stop = result.prevent_continuation || result.outcome == HookOutcome::Blocking;
        results.push(result);
        if should_stop {
            break;
        }
    }
    HookBatch::settled(results)
}

/// Maps to: CC `executeSubagentStartHooks()` (hooks.ts:3932-3952).
pub async fn execute_subagent_start_hooks(
    config: &RegisteredHooks,
    agent_id: &str,
    agent_type: &str,
    base_env: Vec<(String, String)>,
) -> HookBatch<HookResult> {
    // Maps to: CC `hooks.ts:1978-1999`. `executeSubagentStartHooks`
    // (`:3945-3951`) passes `matchQuery: agentType`.
    if crate::services::hooks::should_skip_hook_execution(HookEvent::SubagentStart, agent_type) {
        return HookBatch::default();
    }
    let matched = get_matching_hooks(config, HookEvent::SubagentStart, agent_type, None);
    if matched.is_empty() {
        return HookBatch::default();
    }

    // CC `createBaseHookInput(undefined)` (`hooks.ts:3939`) — no permissionMode.
    let input_str = teammate_base_input(None, Some(agent_id), Some(agent_type))
        .set("hook_event_name", "SubagentStart")
        .build()
        .to_string();

    // `executeHooks({hookInput, toolUseID: randomUUID(), matchQuery:
    // agentType, …})` (`:3945-3951`).
    let hook_event = HookEvent::SubagentStart;
    let hook_name = super::lifecycle::hook_name(hook_event, Some(agent_type));
    let tool_use_id = uuid::Uuid::new_v4().to_string();
    let mut results = Vec::new();
    for hook in &matched {
        // CC hooks.ts:2147 — callback hooks resolve via the SDK consumer.
        let result = match &hook.hook {
            // CC hooks.ts:2165-2179 — this builder passes no `messages`.
            crate::schemas::hooks::RegisteredHook::Function(function) => {
                super::exec::function_hook_without_messages(
                    function,
                    &hook_name,
                    &tool_use_id,
                    hook_event,
                )
            }
            crate::schemas::hooks::RegisteredHook::Callback(callback) => {
                // `hooks.ts:2147-2161`: the batch's `toolUseID`, the
                // executor's timeout when the hook has none. No signal: this
                // builder is not given one yet.
                let (json, value) = super::exec::exec_callback_hook(
                    callback,
                    &input_str,
                    Some(tool_use_id.clone()),
                    None,
                    super::env::TOOL_HOOK_EXECUTION_TIMEOUT_MS,
                )
                .await;
                // `processHookJSONOutput` rejecting the answer throws out of
                // the whole batch (`:582-590`, no try around `:2147-2161`),
                // after what the hooks before it yielded.
                if let Some(thrown) = rejected_callback_output(&value, hook_event.as_str()) {
                    return HookBatch {
                        yielded: results,
                        thrown: Some(thrown),
                    };
                }
                process_hook_json_output(&json, "callback")
            }
            crate::schemas::hooks::RegisteredHook::Command(command) => {
                let timeout = command.timeout_ms(TOOL_HOOK_TIMEOUT_MS);
                let start = Instant::now();
                let exec_result = exec_command_hook(
                    command,
                    hook_event.as_str(),
                    &hook_name,
                    &input_str,
                    Duration::from_millis(timeout),
                    base_env.clone(),
                    hook.plugin_root.as_deref(),
                    hook.plugin_id.as_deref(),
                    None,
                    false,
                )
                .await;

                let mut result = match parse_hook_output(&exec_result.stdout) {
                    ParsedHookOutput::Json(json) => {
                        process_hook_json_output(&json, &command.command)
                    }
                    _ => HookResult::default(),
                };
                attach_hook_execution_metadata(&mut result, &command.command, start, &exec_result);
                result
            }
        };

        let should_stop = result.prevent_continuation || result.outcome == HookOutcome::Blocking;
        results.push(result);
        if should_stop {
            break;
        }
    }
    HookBatch::settled(results)
}

// SubagentStop has no executor here: CC's only one is `executeStopHooks`'
// subagent branch (`hooks.ts:3653-3697`), `lifecycle::execute_stop_hooks`,
// reached from the subagent's own query.

fn attach_hook_execution_metadata(
    result: &mut HookResult,
    command: &str,
    start: Instant,
    exec_result: &CommandExecResult,
) {
    result.command = Some(command.to_string());
    result.duration_ms = Some(start.elapsed().as_millis() as u64);
    result.stdout = Some(exec_result.stdout.clone());
    result.stderr = Some(exec_result.stderr.clone());
    if exec_result.status != 0 && result.outcome == HookOutcome::Success {
        result.outcome = HookOutcome::NonBlockingError;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::hooks::HooksConfig;
    use crate::services::hooks::test_support::{SessionTrustGuard, registered_config};

    #[tokio::test]
    async fn execute_subagent_start_hooks_sends_official_input_shape() {
        let _trust = SessionTrustGuard::accepted();
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "SubagentStart": [{
                "matcher": "general-purpose",
                "hooks": [{ "command": "cat", "timeout": 5 }]
            }]
        }))
        .unwrap();
        let config = registered_config(&config);

        let results =
            execute_subagent_start_hooks(&config, "agent-1", "general-purpose", Vec::new()).await;

        assert_eq!(results.len(), 1);
        let stdout = results[0].stdout.as_deref().unwrap_or_default();
        assert!(stdout.contains("\"hook_event_name\":\"SubagentStart\""));
        assert!(stdout.contains("\"agent_id\":\"agent-1\""));
        assert!(stdout.contains("\"agent_type\":\"general-purpose\""));
    }
}
