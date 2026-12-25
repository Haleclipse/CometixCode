//! Teammate/Subagent hook execution.
//! Maps to: CC utils/hooks.ts:3709-3952 (executeTeammateIdleHooks, executeSubagentStartHooks).
//! SubagentStop is `executeStopHooks`' (`lifecycle::execute_stop_hooks`).

use super::lifecycle::{EventExecution, Executor, execute_hooks, hook_name};
use super::{
    AggregatedHookResult, HookBatch, HookContext, HookEvent, HookInputBuilder, RegisteredHooks,
};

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
///
/// `yield* executeHooks({hookInput, toolUseID: randomUUID(), signal,
/// timeoutMs})` with no matchQuery: the in-REPL executor, every hook at once,
/// under the signal and the executor's 10-minute default.
pub async fn execute_teammate_idle_hooks(
    config: &RegisteredHooks,
    teammate_name: &str,
    team_name: &str,
    permission_mode: Option<&str>,
    base_env: Vec<(String, String)>,
    abort: Option<&crate::tool::AbortController>,
) -> HookBatch<AggregatedHookResult> {
    let input = teammate_base_input(permission_mode, None, None)
        .set("hook_event_name", "TeammateIdle")
        .set("teammate_name", teammate_name)
        .set("team_name", team_name)
        .build();
    let tool_use_id = uuid::Uuid::new_v4().to_string();
    let name = hook_name(HookEvent::TeammateIdle, None);
    execute_hooks(
        config,
        EventExecution {
            event: HookEvent::TeammateIdle,
            match_query: "",
            input: &input,
            base_env,
            executor: Executor::InRepl {
                tool_use_id: &tool_use_id,
                hook_name: &name,
            },
            abort,
            progress: None,
            messages: None,
            tool_use_context: None,
            force_sync_execution: false,
        },
    )
    .await
}

/// Maps to: CC `executeSubagentStartHooks()` (hooks.ts:3932-3952).
///
/// `yield* executeHooks({hookInput, toolUseID: randomUUID(), matchQuery:
/// agentType, signal, timeoutMs})` (`:3945-3951`): the in-REPL executor
/// under the agent's signal (`runAgent.ts:532-536`). `createBaseHookInput
/// (undefined)` (`:3939`) — no permissionMode.
pub async fn execute_subagent_start_hooks(
    config: &RegisteredHooks,
    agent_id: &str,
    agent_type: &str,
    base_env: Vec<(String, String)>,
    abort: Option<&crate::tool::AbortController>,
) -> HookBatch<AggregatedHookResult> {
    let input = teammate_base_input(None, Some(agent_id), Some(agent_type))
        .set("hook_event_name", "SubagentStart")
        .build();
    let tool_use_id = uuid::Uuid::new_v4().to_string();
    let name = hook_name(HookEvent::SubagentStart, Some(agent_type));
    execute_hooks(
        config,
        EventExecution {
            event: HookEvent::SubagentStart,
            match_query: agent_type,
            input: &input,
            base_env,
            executor: Executor::InRepl {
                tool_use_id: &tool_use_id,
                hook_name: &name,
            },
            abort,
            progress: None,
            messages: None,
            tool_use_context: None,
            force_sync_execution: false,
        },
    )
    .await
}

// SubagentStop has no executor here: CC's only one is `executeStopHooks`'
// subagent branch (`hooks.ts:3653-3697`), `lifecycle::execute_stop_hooks`,
// reached from the subagent's own query.

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use crate::services::hooks::test_support::{
        HookInputCapture, ManagedSettingsGuard, SessionTrustGuard,
    };
    use crate::utils::test_env::TEST_ENV_LOCK;

    #[tokio::test]
    async fn execute_subagent_start_hooks_sends_official_input_shape() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _trust = SessionTrustGuard::accepted();
        let _managed = ManagedSettingsGuard::install(None);
        let capture = HookInputCapture::new();

        execute_subagent_start_hooks(
            &capture.config("SubagentStart", Some("general-purpose")),
            "agent-1",
            "general-purpose",
            capture.base_env(),
            None,
        )
        .await;

        let input = capture.read();
        assert_eq!(input["hook_event_name"], "SubagentStart");
        assert_eq!(input["agent_id"], "agent-1");
        assert_eq!(input["agent_type"], "general-purpose");
    }

    /// CC `hooks.ts:2648-2662`: TeammateIdle runs in the in-REPL executor, so
    /// a plain-output hook that exits 2 is a blocking error,
    /// `[<command>]: <stderr>` — the teammate keeps working
    /// (`hooks.ts:3709-3729`).
    #[tokio::test]
    async fn an_exit_two_teammate_idle_hook_blocks_like_official() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _trust = SessionTrustGuard::accepted();
        let _managed = ManagedSettingsGuard::install(None);
        let command = "echo no >&2; exit 2";
        let config: crate::services::hooks::HooksConfig =
            serde_json::from_value(serde_json::json!({
                "TeammateIdle": [{ "hooks": [{ "type": "command", "command": command, "timeout": 5 }] }]
            }))
            .unwrap();

        let results = execute_teammate_idle_hooks(
            &crate::services::hooks::test_support::registered_config(&config),
            "alice",
            "red-team",
            None,
            Vec::new(),
            None,
        )
        .await;

        assert_eq!(results.thrown, None);
        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0]
                .blocking_error
                .as_ref()
                .map(|blocking| blocking.blocking_error.as_str()),
            Some(format!("[{command}]: no\n").as_str())
        );
    }
}
