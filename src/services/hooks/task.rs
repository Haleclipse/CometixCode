//! Task lifecycle hook execution.
//! Maps to: CC utils/hooks.ts:3745-3817 (executeTaskCreatedHooks, executeTaskCompletedHooks).

use super::lifecycle::{EventExecution, Executor, execute_hooks, hook_name};
use super::{
    AggregatedHookResult, HookBatch, HookBlockingError, HookContext, HookEvent, HookInputBuilder,
    RegisteredHooks,
};

/// The `...createBaseHookInput(permissionMode)` spread both task builders open
/// with (CC `hooks.ts:3757`, `:3801`).
///
/// Both CC call sites pass `undefined` for `permissionMode` — `TaskCreateTool.ts`
/// `executeTaskCreatedHooks(taskId, subject, description, getAgentName(),
/// getTeamName(), undefined, …)` and the identical `TaskUpdateTool.ts:235-245`
/// — and neither passes any agent info, so `permission_mode` and `agent_id`
/// are absent on the wire and `agent_type` is the main thread's
/// (`hooks.ts:319`).
fn task_base_input() -> HookInputBuilder {
    HookInputBuilder::from_base(super::create_base_hook_input_object(&HookContext::default()))
}

/// Maps to: CC `utils/hooks.ts:1914-1918` `getTaskCreatedHookMessage(...)`.
pub fn get_task_created_hook_message(blocking_error: &HookBlockingError) -> String {
    format!(
        "TaskCreated hook feedback:\n{}",
        blocking_error.blocking_error
    )
}

/// Maps to: CC `utils/hooks.ts:1925-1929` `getTaskCompletedHookMessage(...)`.
pub fn get_task_completed_hook_message(blocking_error: &HookBlockingError) -> String {
    format!(
        "TaskCompleted hook feedback:\n{}",
        blocking_error.blocking_error
    )
}

/// Maps to: CC `executeTaskCreatedHooks()` (hooks.ts:3745-3773). `abort` is
/// the tool call's signal (`TaskCreateTool.ts:93-103`
/// `context?.abortController?.signal`).
#[allow(clippy::too_many_arguments)]
pub async fn execute_task_created_hooks(
    config: &RegisteredHooks,
    task_id: &str,
    task_subject: &str,
    task_description: Option<&str>,
    teammate_name: Option<&str>,
    team_name: Option<&str>,
    base_env: Vec<(String, String)>,
    abort: Option<&crate::tool::AbortController>,
) -> HookBatch<AggregatedHookResult> {
    let input = task_base_input()
        .set("hook_event_name", "TaskCreated")
        .set("task_id", task_id)
        .set("task_subject", task_subject)
        .set_optional("task_description", task_description)
        .set_optional("teammate_name", teammate_name)
        .set_optional("team_name", team_name)
        .build();
    execute_task_event(config, HookEvent::TaskCreated, &input, base_env, abort).await
}

/// Maps to: CC `executeTaskCompletedHooks()` (hooks.ts:3789-3817). `abort` is
/// the tool call's signal (`TaskUpdateTool.ts:235-245`).
#[allow(clippy::too_many_arguments)]
pub async fn execute_task_completed_hooks(
    config: &RegisteredHooks,
    task_id: &str,
    task_subject: &str,
    task_description: Option<&str>,
    teammate_name: Option<&str>,
    team_name: Option<&str>,
    base_env: Vec<(String, String)>,
    abort: Option<&crate::tool::AbortController>,
) -> HookBatch<AggregatedHookResult> {
    let input = task_base_input()
        .set("hook_event_name", "TaskCompleted")
        .set("task_id", task_id)
        .set("task_subject", task_subject)
        .set_optional("task_description", task_description)
        .set_optional("teammate_name", teammate_name)
        .set_optional("team_name", team_name)
        .build();
    execute_task_event(config, HookEvent::TaskCompleted, &input, base_env, abort).await
}

/// Both builders' `yield* executeHooks({hookInput, toolUseID: randomUUID(),
/// signal, timeoutMs, toolUseContext})` (`:3766-3772`, `:3810-3816`): the
/// in-REPL executor every hook of the batch starts in at once, under the
/// signal and the executor's 10-minute default. No `matchQuery`, so CC's
/// `hookName` is the bare event name. The `toolUseContext` supplies the app
/// state whose session hooks, keyed by its `agentId`, join the set
/// (`:2001-2010`, `:1538`), which the callers merge into `config`. Seams:
/// what it gives prompt and agent hooks (`:2224-2273`), which the port does
/// not run, so a TaskCreated prompt hook that would block is skipped; the
/// callback hooks' `context` argument (`:4858-4863`); and the session hooks'
/// `onHookSuccess` (`:2905-2927`).
async fn execute_task_event(
    config: &RegisteredHooks,
    event: HookEvent,
    input: &serde_json::Value,
    base_env: Vec<(String, String)>,
    abort: Option<&crate::tool::AbortController>,
) -> HookBatch<AggregatedHookResult> {
    let tool_use_id = uuid::Uuid::new_v4().to_string();
    let name = hook_name(event, None);
    execute_hooks(
        config,
        EventExecution {
            event,
            match_query: "",
            input,
            base_env,
            executor: Executor::InRepl {
                tool_use_id: &tool_use_id,
                hook_name: &name,
            },
            abort,
            progress: None,
            messages: None,
            force_sync_execution: false,
        },
    )
    .await
}
