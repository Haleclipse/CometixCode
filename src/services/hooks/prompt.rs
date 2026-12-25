//! UserPromptSubmit hook execution.
//! Maps to: CC utils/hooks.ts:3826-3855 (executeUserPromptSubmitHooks).
//!
//! CC consumes this in `processUserInput.ts:182-262`, after
//! `processUserInputBase` and only when `shouldQuery` survived; here that is
//! `utils::process_user_input::continue_processed_user_input`, which the REPL
//! submit, its local-command continuation and MCP prompts, and the headless
//! QueryEngine (its MCP prompts included) reach. Inbox-delivered prompts run
//! none in CC either (`handleIncomingPrompt`, `REPL.tsx:5347-5374`, does not
//! go through `processUserInput`).

use super::lifecycle::{EventExecution, Executor, execute_hooks, hook_name};
use super::{AggregatedHookResult, HookBatch, HookBlockingError, HookEvent, RegisteredHooks};

/// Maps to: CC `utils/hooks.ts:1936-1940`
/// `getUserPromptSubmitHookBlockingMessage(...)`.
///
/// Lives here rather than in the `services/hooks` root: the root carries what
/// crosses modules (`HookResult`, `HookEvent`, `create_base_hook_input`), and
/// this is UserPromptSubmit-specific with one consumer. CC keeps it next to
/// `getStopHookMessage` (`:1894`) rather than next to its executor
/// (`:3826`), but that is adjacency inside one 4000-line file, not a grouping
/// this decomposition has to reproduce.
pub fn get_user_prompt_submit_hook_blocking_message(blocking_error: &HookBlockingError) -> String {
    format!(
        "UserPromptSubmit operation blocked by hook:\n{}",
        blocking_error.blocking_error
    )
}

/// Maps to: CC `executeUserPromptSubmitHooks()` (`hooks.ts:3826-3855`).
///
/// CC builds the input and one `toolUseID` and hands the rest to
/// `executeHooks` (`:3847-3854`), the in-REPL executor every hook of this
/// family runs through: a command hook's stdout is parsed whatever its exit
/// code (`:2499-2501`); JSON output decides by itself whether to block
/// (`:2532-2614`), and only plain output turns exit 2 into
/// `[<command>]: <stderr>` (`:2647-2666`). This builder therefore runs through
/// the same [`execute_hooks`] as Stop, SessionStart and Setup, and yields its
/// aggregated results in their order (`:2744-2903`). It had kept its own copy
/// of that loop, which parsed a failing hook's stderr instead (so a
/// `{"decision":"block"}` on stdout with exit 1 let the prompt through), let
/// exit 2 block even with JSON output, showed the JSON `systemMessage` as a
/// plain system notice rather than a `hook_system_message`, saw a hook that
/// both stops and blocks block first, and ran with a 30-second timeout and
/// without the turn's abort signal.
///
/// `timeoutMs: TOOL_HOOK_EXECUTION_TIMEOUT_MS` (`:3851`) is the executor's
/// default; the abort is the turn's `abortController.signal` (`:3850`), which
/// the REPL's Escape and the QueryEngine's `interrupt()` reach while the hooks
/// run. No progress sink: `processUserInput` skips progress rows
/// (`:189-191`).
///
/// Seams shared with the other in-REPL builders: the `onHookSuccess`
/// callback `executeHooks` runs when a `toolUseContext` is passed
/// (`:2905-2927`, `:3852`) is not ported; and the batch reaches
/// `processUserInput`'s loop only once every
/// hook has settled, so a fast blocking hook waits for the slowest one,
/// where CC's loop returns on it (`processUserInput.ts:193-224`) and leaves
/// the rest running unobserved. The outcome is the same: the results come in
/// the order the hooks finished. A batch that throws ends there instead, and
/// the hooks still running are dropped.
pub async fn execute_user_prompt_submit_hooks(
    config: &RegisteredHooks,
    prompt: &str,
    permission_mode: &str,
    base_env: Vec<(String, String)>,
    abort: Option<&crate::tool::AbortController>,
    tool_use_context: Option<&crate::tool::ToolUseContext>,
) -> HookBatch<AggregatedHookResult> {
    // Maps to: CC `hooks.ts:3841-3845` — `createBaseHookInput(permissionMode)`
    // plus `hook_event_name` and `prompt` only
    // (`UserPromptSubmitHookInputSchema`, `coreSchemas.ts:484-491`).
    // `permission_mode` is a BASE key, which is why it stays; what was missing
    // is `session_id` / `transcript_path` / `cwd`.
    let input = super::HookInputBuilder::from_base(super::create_base_hook_input_object(
        &super::HookContext {
            permission_mode: Some(permission_mode.to_string()),
            ..Default::default()
        },
    ))
    .set("hook_event_name", "UserPromptSubmit")
    .set("prompt", prompt)
    .build();

    // CC `:3849`: one `toolUseID: randomUUID()` for the whole run. No
    // `matchQuery` (`:3847-3854`), so `hookName` is `UserPromptSubmit`.
    let tool_use_id = uuid::Uuid::new_v4().to_string();
    let name = hook_name(HookEvent::UserPromptSubmit, None);
    execute_hooks(
        config,
        EventExecution {
            event: HookEvent::UserPromptSubmit,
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
            tool_use_context,
            force_sync_execution: false,
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::hooks::{BashCommandHook, HookCommand, HookConfigEntry, HooksConfig};

    fn config_with(command: &str) -> RegisteredHooks {
        let mut config = HooksConfig::new();
        config.insert(
            "UserPromptSubmit".to_string(),
            vec![HookConfigEntry {
                matcher: None,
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
        );
        crate::services::hooks::test_support::registered_config(&config)
    }

    /// CC `hooks.ts:2647-2666`: a plain-output hook that exits 2 blocks with
    /// `[<command>]: <stderr>`, the stderr as written.
    #[tokio::test(flavor = "current_thread")]
    async fn exit_code_two_blocks_with_its_stderr_like_official() {
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let command = "echo 'nope, not this prompt' >&2; exit 2";
        let config = config_with(command);

        let results = execute_user_prompt_submit_hooks(
            &config,
            "a prompt",
            "default",
            Vec::new(),
            None,
            None,
        )
        .await;

        assert_eq!(results.len(), 1);
        let blocking = results[0]
            .blocking_error
            .as_ref()
            .expect("exit 2 must produce a blocking error");
        assert_eq!(
            blocking.blocking_error,
            format!("[{command}]: nope, not this prompt\n")
        );
    }

    /// CC `hooks.ts:2499-2614`, `:2647-2666`: with JSON on stdout the JSON
    /// alone decides — exit 1 still blocks, and exit 2 blocks once, with the
    /// JSON reason rather than the plain-output `[<command>]: <stderr>`.
    #[tokio::test(flavor = "current_thread")]
    async fn a_json_block_on_stdout_blocks_once_whatever_the_exit_code_like_official() {
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        for code in [1, 2] {
            let config = config_with(&format!(
                r#"printf '%s' '{{"decision":"block","reason":"r"}}'; exit {code}"#
            ));

            let results = execute_user_prompt_submit_hooks(
                &config,
                "a prompt",
                "default",
                Vec::new(),
                None,
                None,
            )
            .await;

            let blocking: Vec<_> = results
                .iter()
                .filter_map(|result| result.blocking_error.as_ref())
                .map(|blocking| blocking.blocking_error.as_str())
                .collect();
            assert_eq!(blocking, vec!["r"], "exit {code}");
            assert_eq!(results.thrown, None, "exit {code}");
        }
    }
}
