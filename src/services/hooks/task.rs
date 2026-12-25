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
    tool_use_context: Option<&crate::tool::ToolUseContext>,
) -> HookBatch<AggregatedHookResult> {
    let input = task_base_input()
        .set("hook_event_name", "TaskCreated")
        .set("task_id", task_id)
        .set("task_subject", task_subject)
        .set_optional("task_description", task_description)
        .set_optional("teammate_name", teammate_name)
        .set_optional("team_name", team_name)
        .build();
    execute_task_event(
        config,
        HookEvent::TaskCreated,
        &input,
        base_env,
        abort,
        tool_use_context,
    )
    .await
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
    tool_use_context: Option<&crate::tool::ToolUseContext>,
) -> HookBatch<AggregatedHookResult> {
    let input = task_base_input()
        .set("hook_event_name", "TaskCompleted")
        .set("task_id", task_id)
        .set("task_subject", task_subject)
        .set_optional("task_description", task_description)
        .set_optional("teammate_name", teammate_name)
        .set_optional("team_name", team_name)
        .build();
    execute_task_event(
        config,
        HookEvent::TaskCompleted,
        &input,
        base_env,
        abort,
        tool_use_context,
    )
    .await
}

/// Both builders' `yield* executeHooks({hookInput, toolUseID: randomUUID(),
/// signal, timeoutMs, toolUseContext})` (`:3766-3772`, `:3810-3816`): the
/// in-REPL executor every hook of the batch starts in at once, under the
/// signal and the executor's 10-minute default. No `matchQuery`, so CC's
/// `hookName` is the bare event name. The `toolUseContext` supplies the app
/// state whose session hooks, keyed by its `agentId`, join the set
/// (`:2001-2010`, `:1538`), which the callers merge into `config`, and it is
/// what prompt and agent hooks run with (`:2224-2273`). Seams: the callback
/// hooks' `context` argument (`:4858-4863`) and the session hooks'
/// `onHookSuccess` (`:2905-2927`).
async fn execute_task_event(
    config: &RegisteredHooks,
    event: HookEvent,
    input: &serde_json::Value,
    base_env: Vec<(String, String)>,
    abort: Option<&crate::tool::AbortController>,
    tool_use_context: Option<&crate::tool::ToolUseContext>,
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
            tool_use_context,
            force_sync_execution: false,
        },
    )
    .await
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use crate::services::hooks::HooksConfig;
    use crate::services::hooks::test_support::{
        ManagedSettingsGuard, SessionTrustGuard, registered_config,
    };
    use crate::types::message::Attachment;
    use crate::utils::test_env::TEST_ENV_LOCK;
    use std::time::{Duration, Instant};

    fn task_config(event: &str, commands: &[&str]) -> RegisteredHooks {
        let hooks = commands
            .iter()
            .map(|command| {
                serde_json::json!({ "type": "command", "command": command, "timeout": 30 })
            })
            .collect::<Vec<_>>();
        let mut root = serde_json::Map::new();
        root.insert(event.to_string(), serde_json::json!([{ "hooks": hooks }]));
        let config: HooksConfig = serde_json::from_value(serde_json::Value::Object(root)).unwrap();
        registered_config(&config)
    }

    /// CC `hooks.ts:2648-2662`: a plain-output hook that exits 2 blocks with
    /// `[<command>]: <stderr>`, which both task builders turn into their
    /// feedback (`:1914-1918`, `:1925-1929`).
    #[tokio::test]
    async fn exit_two_task_hooks_block_with_their_stderr_like_official() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _trust = SessionTrustGuard::accepted();
        let _managed = ManagedSettingsGuard::install(None);
        let command = "echo no >&2; exit 2";

        let created = execute_task_created_hooks(
            &task_config("TaskCreated", &[command]),
            "1",
            "Review auth",
            None,
            None,
            None,
            Vec::new(),
            None,
            None,
        )
        .await;
        let completed = execute_task_completed_hooks(
            &task_config("TaskCompleted", &[command]),
            "1",
            "Review auth",
            None,
            None,
            None,
            Vec::new(),
            None,
            None,
        )
        .await;

        let expected = HookBlockingError {
            blocking_error: format!("[{command}]: no\n"),
            command: command.to_string(),
        };
        assert_eq!(created.thrown, None);
        assert_eq!(created.len(), 1);
        assert_eq!(created[0].blocking_error.as_ref(), Some(&expected));
        assert_eq!(
            get_task_created_hook_message(&expected),
            format!("TaskCreated hook feedback:\n[{command}]: no\n")
        );
        assert_eq!(completed.thrown, None);
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].blocking_error.as_ref(), Some(&expected));
        assert_eq!(
            get_task_completed_hook_message(&expected),
            format!("TaskCompleted hook feedback:\n[{command}]: no\n")
        );
    }

    /// CC `hooks.ts:2143`: the in-REPL executor starts every matching hook at
    /// once, so two TaskCreated hooks of two seconds each take about two, not
    /// four.
    #[tokio::test]
    async fn task_created_hooks_run_at_once_like_official() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _trust = SessionTrustGuard::accepted();
        let _managed = ManagedSettingsGuard::install(None);
        let config = task_config(
            "TaskCreated",
            &["sleep 2; echo first", "sleep 2; echo second"],
        );

        let started = Instant::now();
        let results = execute_task_created_hooks(
            &config,
            "1",
            "Review auth",
            None,
            None,
            None,
            Vec::new(),
            None,
            None,
        )
        .await;
        let elapsed = started.elapsed();

        assert_eq!(results.thrown, None);
        assert_eq!(results.len(), 2);
        assert!(
            elapsed < Duration::from_millis(3500),
            "the two hooks ran one after the other: {elapsed:?}"
        );
    }

    /// CC `TaskCreateTool.ts:100` hands the tool call's signal to the hooks,
    /// combined with each hook's timeout (`hooks.ts:2196`): aborting the call
    /// cancels a hook still running (`:2473-2497`) rather than waiting it out.
    #[tokio::test]
    async fn the_calls_signal_cancels_a_running_task_created_hook_like_official() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _trust = SessionTrustGuard::accepted();
        let _managed = ManagedSettingsGuard::install(None);
        let config = task_config("TaskCreated", &["sleep 30"]);
        let signal = crate::tool::AbortController::timeout(Duration::from_millis(500));

        let started = Instant::now();
        let results = execute_task_created_hooks(
            &config,
            "1",
            "Review auth",
            None,
            None,
            None,
            Vec::new(),
            Some(&signal),
            None,
        )
        .await;

        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the aborted hook ran out its own time: {:?}",
            started.elapsed()
        );
        assert_eq!(results.thrown, None);
        assert_eq!(results.len(), 1);
        assert!(
            matches!(
                results[0]
                    .message
                    .as_ref()
                    .map(|message| &message.attachment),
                Some(Attachment::HookCancelled { .. })
            ),
            "{:?}",
            results[0]
        );
        assert_eq!(results[0].blocking_error, None);
    }
}
