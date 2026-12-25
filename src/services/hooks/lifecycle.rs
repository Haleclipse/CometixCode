//! Lifecycle hook execution: Stop, Notification, SessionStart, SessionEnd, Setup.
//! Maps to: CC utils/hooks.ts:3570-3922.
//!
//! CC splits these five builders across its TWO executors, and the split is
//! what [`Executor`] records: Stop (`:3688`), SessionStart (`:3884`) and Setup
//! (`:3914`) end in `yield* executeHooks({…})`, while Notification (`:3587`),
//! StopFailure (`:3621`) and SessionEnd (`:4119`) `await
//! executeHooksOutsideREPL({…})`. Both mint the `toolUseID` a callback hook
//! receives; neither can hand it `undefined`. The other builders that end in
//! `executeHooks` run through [`execute_hooks`] here too: UserPromptSubmit
//! (`prompt.rs`, `:3847`), TaskCreated and TaskCompleted (`task.rs`, `:3766`,
//! `:3810`), TeammateIdle and SubagentStart (`teammate.rs`, `:3723`,
//! `:3945`).

use super::exec::{exec_command_hook, get_session_end_hook_timeout_ms};
use super::matching::get_matching_hooks;
use super::parsing::{
    HookJsonOutput, ParsedHookOutput, parse_hook_output, parse_http_hook_output,
    process_hook_json_output, rejected_callback_output,
};
use super::{
    AggregatedHookResult, CommandExecResult, HookBatch, HookBlockingError, HookContext, HookEvent,
    HookInputBuilder, HookOutcome, HookResult, PermissionBehavior, RegisteredHooks,
};
use crate::types::message::{Attachment, AttachmentMessage};
use std::time::{Duration, Instant};

// CC `TOOL_HOOK_EXECUTION_TIMEOUT_MS` (`hooks.ts:166`, ten minutes), the
// default every builder here takes (`:3576`, `:3597`, `:3642`, `:3873`,
// `:3905`) and every caller leaves in place.
use super::env::TOOL_HOOK_EXECUTION_TIMEOUT_MS;

/// The progress a hook batch reports while it runs.
///
/// Maps to: CC `executeHooks` (hooks.ts:2094-2116) — "Yield progress messages
/// for each hook before execution" — whose payload is `types/hooks.ts:234-241`
/// `HookProgress` inside a progress message carrying `toolUseID`. CC's consumer
/// PULLS an `AsyncGenerator`; this executor returns a settled [`HookBatch`],
/// so the same notifications are PUSHED through a sink the caller supplies.
///
/// `Completed`/`Finished` have no yield of their own in CC: its consumer counts
/// hooks off the resolved attachments that arrive next
/// (`query/stopHooks.ts:217-255`) and stops rendering the suffix when the
/// generator is exhausted. The port's spinner consumes counted events instead
/// (`query.rs#StopHookProgressEvent`), so the executor states both explicitly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookProgress {
    Started {
        tool_use_id: String,
        hook_event: String,
        command: String,
        /// A prompt hook's prompt (`hooks.ts:2104`).
        prompt_text: Option<String>,
        status_message: Option<String>,
        total: usize,
    },
    Completed {
        tool_use_id: String,
        hook_event: String,
    },
    Finished {
        tool_use_id: String,
    },
}

/// Push side of CC's `AsyncGenerator<AggregatedHookResult>`.
///
/// Returns `false` once the consumer is gone, which ends the batch the way a
/// dropped consumer ends CC's generator.
pub type HookProgressSink =
    dyn Fn(HookProgress) -> futures::future::BoxFuture<'static, bool> + Send + Sync;

/// Which of CC's two executors an event's family reaches.
///
/// The distinction is not cosmetic: it decides where the `toolUseID` a callback
/// hook receives is minted, and whether progress is yielded at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Executor<'a> {
    /// CC `executeHooks` (hooks.ts:1955-2116): ONE `toolUseID: randomUUID()`
    /// per batch, minted by the builder — Stop (`:3690`), SessionStart
    /// (`:3886`), Setup (`:3916`), UserPromptSubmit (`:3849`), TaskCreated
    /// (`:3768`), TaskCompleted (`:3812`), TeammateIdle (`:3725`),
    /// SubagentStart (`:3947`) — and shared by
    /// every hook in the batch, by its progress messages (`:2110-2111`) and
    /// by the messages it yields.
    /// `hook_name` is built from the matchQuery the builder passes
    /// ([`hook_name`]), which is not always the one hooks match on: Stop and
    /// SubagentStop pass none. This is the family that yields progress.
    InRepl {
        tool_use_id: &'a str,
        hook_name: &'a str,
    },
    /// CC `executeHooksOutsideREPL` (hooks.ts:3002-3380): yields nothing, and
    /// mints a FRESH `randomUUID()` per callback hook (`:3095`). Notification
    /// (`:3587`), StopFailure (`:3621`) and SessionEnd (`:4119`) are its
    /// lifecycle members.
    OutsideRepl,
}

/// The arguments CC's executors take as one destructured object
/// (`executeHooks({hookInput, toolUseID, matchQuery, signal, …})`,
/// hooks.ts:1955-1977).
pub(super) struct EventExecution<'a> {
    pub(super) event: HookEvent,
    pub(super) match_query: &'a str,
    pub(super) input: &'a serde_json::Value,
    pub(super) base_env: Vec<(String, String)>,
    pub(super) executor: Executor<'a>,
    /// CC `signal?: AbortSignal`. Only the builders CC gives one can supply
    /// it: Stop (`:3641`), SessionStart (`:3872`), Setup (`:3904`),
    /// UserPromptSubmit (`:3850`, the turn's `abortController.signal`),
    /// TaskCreated (`:3752`), TaskCompleted (`:3796`), TeammateIdle (`:3713`)
    /// and SubagentStart (`:3935`).
    /// `executeNotificationHooks` (`:3570-3577`) and `executeStopFailureHooks`
    /// (`:3594-3598`) have no signal parameter at all, so they pass `None` —
    /// CC's `undefined`.
    pub(super) abort: Option<&'a crate::tool::AbortController>,
    /// `None` for every builder whose port-side caller collects results instead
    /// of streaming rows. CC yields progress for the whole `executeHooks`
    /// family, so SessionStart/Setup passing `None` is a consumer-side seam,
    /// not a claim that CC is silent there; Stop is the one lifecycle event
    /// with a live consumer (the REPL spinner).
    pub(super) progress: Option<&'a HookProgressSink>,
    /// CC `messages?: Message[]`, which only `executeStopHooks` passes
    /// (`:3694`); a function hook needs it (`:2165-2179`).
    pub(super) messages: Option<&'a std::sync::Arc<[crate::types::message::Message]>>,
    /// CC `toolUseContext?: ToolUseContext`, which the prompt and agent hooks
    /// need: Stop, UserPromptSubmit, TaskCreated and TaskCompleted pass it.
    pub(super) tool_use_context: Option<&'a crate::tool::ToolUseContext>,
    /// CC `forceSyncExecution?: boolean` (`:1960`, `:1971`), handed to
    /// `execCommandHook` (`:2459`): an async hook is waited for instead of
    /// backgrounded. Only SessionStart (`:3874`) and Setup (`:3906`) take
    /// it, and only `--init-only` passes `true` (`main.tsx:3645-3646`).
    pub(super) force_sync_execution: bool,
}

/// The `...createBaseHookInput(...)` spread every lifecycle builder opens with.
///
/// CC's `agentInfo` argument is only ever `toolUseContext` (and only for
/// PreToolUse/PostToolUse/PostToolUseFailure/PermissionDenied/StopFailure/
/// PermissionRequest). Every lifecycle event this module owns passes NO agent
/// info (`hooks.ts:3580`, `:3672`, `:3681`, `:3877`, `:3909`, `:4114`), so
/// `agent_id` is absent and `agent_type` is the main thread's (`hooks.ts:319`)
/// unless the event declares its own.
fn lifecycle_base_input(
    permission_mode: Option<&str>,
    session_id: Option<&str>,
) -> HookInputBuilder {
    HookInputBuilder::from_base(super::create_base_hook_input_object(&HookContext {
        session_id: session_id.unwrap_or_default().to_string(),
        permission_mode: permission_mode.map(str::to_string),
        ..Default::default()
    }))
}

/// Maps to: CC `executeSessionStartHooks()` (hooks.ts:3867-3892) and
/// `SessionStartHookInputSchema` (`coreSchemas.ts:493-502`).
pub async fn execute_session_start_hooks(
    config: &RegisteredHooks,
    source: &str,
    session_id: Option<&str>,
    agent_type: Option<&str>,
    model: Option<&str>,
    base_env: Vec<(String, String)>,
    abort: Option<&crate::tool::AbortController>,
    force_sync_execution: bool,
) -> HookBatch<AggregatedHookResult> {
    // CC `createBaseHookInput(undefined, sessionId)`: the explicit session id
    // also drives `transcript_path`, and it is the ONLY builder that overrides
    // it (`hooks.ts:3877`). `agent_type: agentType` (`:3880`) replaces the
    // base slot's value, the main thread's included: an undefined one leaves
    // no key. `processSessionStartHooks` has already resolved it against the
    // main thread's type.
    let mut base = super::create_base_hook_input_object(&HookContext {
        session_id: session_id.unwrap_or_default().to_string(),
        agent_type: agent_type.map(str::to_string),
        ..Default::default()
    });
    if agent_type.is_none() {
        base.shift_remove("agent_type");
    }
    let input = HookInputBuilder::from_base(base)
        .set("hook_event_name", "SessionStart")
        .set("source", source)
        .set_optional("model", model)
        .build();
    // `executeHooks({hookInput, toolUseID: randomUUID(), matchQuery: source,
    // …})` (`:3884-3891`).
    let tool_use_id = uuid::Uuid::new_v4().to_string();
    let name = hook_name(HookEvent::SessionStart, Some(source));
    execute_hooks(
        config,
        EventExecution {
            event: HookEvent::SessionStart,
            match_query: source,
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
            force_sync_execution,
        },
    )
    .await
}

/// Maps to: CC `executeSetupHooks()` (hooks.ts:3902-3922).
pub async fn execute_setup_hooks(
    config: &RegisteredHooks,
    trigger: &str,
    base_env: Vec<(String, String)>,
    abort: Option<&crate::tool::AbortController>,
    force_sync_execution: bool,
) -> HookBatch<AggregatedHookResult> {
    let input = lifecycle_base_input(None, None)
        .set("hook_event_name", "Setup")
        .set("trigger", trigger)
        .build();
    // `executeHooks({hookInput, toolUseID: randomUUID(), matchQuery: trigger,
    // …})` (`:3914-3921`).
    let tool_use_id = uuid::Uuid::new_v4().to_string();
    let name = hook_name(HookEvent::Setup, Some(trigger));
    execute_hooks(
        config,
        EventExecution {
            event: HookEvent::Setup,
            match_query: trigger,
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
            force_sync_execution,
        },
    )
    .await
}

/// Maps to: CC `executeStopHooks()` non-subagent branch (hooks.ts:3680-3685)
/// and `StopHookInputSchema` (`coreSchemas.ts:513-527`).
///
/// `stop_hook_active` is REQUIRED by that schema and was missing here. CC's
/// caller supplies `stopHookActive ?? false` (`query/stopHooks.ts:184`) so a
/// hook can tell a re-entrant Stop pass from the first one.
///
/// This is the ONLY Stop and SubagentStop executor, as in CC: `ast-grep run -p
/// 'async function* executeStopHooks' -l ts` returns one hit, whose body is
/// payload construction plus `yield* executeHooks({…})`. `query/stop_hooks.rs`
/// used to carry a second, progress-emitting copy of the loop below; progress
/// is a parameter here because in CC it belongs to the shared executor
/// (`hooks.ts:2094-2116`), not to a Stop-specific variant. A second
/// SubagentStop executor (`teammate::execute_subagent_stop_hooks`, run again
/// by the agent runner after the subagent's query had already run this one)
/// is gone too.
///
/// The empty `match_query` is CC's: `executeStopHooks` passes no `matchQuery`
/// (`:3688-3696`), so `hookName` is the bare event name (`:1987`).
pub async fn execute_stop_hooks(
    config: &RegisteredHooks,
    permission_mode: Option<&str>,
    stop_hook_active: bool,
    last_assistant_message: Option<&str>,
    base_env: Vec<(String, String)>,
    abort: Option<&crate::tool::AbortController>,
    progress: Option<&HookProgressSink>,
    subagent_id: Option<&str>,
    messages: Option<&std::sync::Arc<[crate::types::message::Message]>>,
    agent_type: Option<&str>,
    tool_use_context: Option<&crate::tool::ToolUseContext>,
) -> HookBatch<AggregatedHookResult> {
    // CC hooks.ts:3653,3670-3685: a subagent stops with SubagentStop, never Stop.
    let event = if subagent_id.is_some_and(|id| !id.is_empty()) {
        HookEvent::SubagentStop
    } else {
        HookEvent::Stop
    };
    // The SubagentStop literal assigns `agent_id` and `agent_type` over the
    // base slots and puts `agent_transcript_path` before
    // `last_assistant_message` (`:3671-3679`).
    let input = if event == HookEvent::SubagentStop {
        let subagent_id = subagent_id.unwrap_or_default();
        HookInputBuilder::from_base(super::create_base_hook_input_object(&HookContext {
            permission_mode: permission_mode.map(str::to_string),
            agent_id: Some(subagent_id.to_string()),
            agent_type: Some(agent_type.unwrap_or("").to_string()),
            ..Default::default()
        }))
        .set("hook_event_name", event.as_str())
        .set("stop_hook_active", stop_hook_active)
        .set(
            "agent_transcript_path",
            crate::utils::session_storage::get_agent_transcript_path(subagent_id)
                .display()
                .to_string(),
        )
        .set_optional("last_assistant_message", last_assistant_message)
        .build()
    } else {
        lifecycle_base_input(permission_mode, None)
            .set("hook_event_name", event.as_str())
            .set("stop_hook_active", stop_hook_active)
            .set_optional("last_assistant_message", last_assistant_message)
            .build()
    };
    // `executeHooks({hookInput, toolUseID: randomUUID(), signal, …})`
    // (`:3688-3696`) passes no matchQuery, so `hookName` is the event even for
    // SubagentStop, whose hooks still match on the agent type below.
    let tool_use_id = uuid::Uuid::new_v4().to_string();
    let name = hook_name(event, None);
    execute_hooks(
        config,
        EventExecution {
            event,
            match_query: if event == HookEvent::SubagentStop {
                agent_type.unwrap_or("")
            } else {
                ""
            },
            input: &input,
            base_env,
            executor: Executor::InRepl {
                tool_use_id: &tool_use_id,
                hook_name: &name,
            },
            abort,
            progress,
            messages,
            tool_use_context,
            force_sync_execution: false,
        },
    )
    .await
}

/// Maps to: CC `executeStopFailureHooks()` (hooks.ts:3594-3627).
///
/// CC threads `toolUseContext` into the base here (`:3614`), the one lifecycle
/// builder that carries `agent_id`/`agent_type`: a subagent's query sends its
/// own, the main thread's falls back to the main-thread type (`:319`).
/// `agent_id`/`agent_type` are the querying context's.
pub async fn execute_stop_failure_hooks(
    config: &RegisteredHooks,
    error: &str,
    error_details: Option<&str>,
    last_assistant_message: Option<&str>,
    agent_id: Option<&str>,
    agent_type: Option<&str>,
    base_env: Vec<(String, String)>,
) -> Vec<HookResult> {
    let input = HookInputBuilder::from_base(super::create_base_hook_input_object(&HookContext {
        agent_id: agent_id.map(str::to_string),
        agent_type: agent_type.map(str::to_string),
        ..Default::default()
    }))
    .set("hook_event_name", "StopFailure")
    .set("error", error)
    .set_optional("error_details", error_details)
    .set_optional("last_assistant_message", last_assistant_message)
    .build();
    execute_event(
        config,
        EventExecution {
            event: HookEvent::StopFailure,
            match_query: error,
            input: &input,
            base_env,
            executor: Executor::OutsideRepl,
            // CC `executeStopFailureHooks(lastMessage, toolUseContext,
            // timeoutMs)` (`hooks.ts:3594-3598`) has no signal parameter, so
            // `executeHooksOutsideREPL` sees `signal: undefined` here.
            abort: None,
            progress: None,
            messages: None,
            tool_use_context: None,
            force_sync_execution: false,
        },
    )
    .await
    .yielded
}

/// Maps to: CC `executeNotificationHooks()` (hooks.ts:3570-3592).
/// Fire-and-forget — results are not consumed by the caller.
pub async fn execute_notification_hooks(
    config: &RegisteredHooks,
    message: &str,
    notification_type: &str,
    title: Option<&str>,
    base_env: Vec<(String, String)>,
) {
    // CC's literal order is `message, title, notification_type`
    // (`hooks.ts:3582-3584`); `title` is `z.string().optional()`
    // (`coreSchemas.ts:478`) so an absent title sends no key.
    let input = lifecycle_base_input(None, None)
        .set("hook_event_name", "Notification")
        .set("message", message)
        .set_optional("title", title)
        .set("notification_type", notification_type)
        .build();
    let _ = execute_event(
        config,
        EventExecution {
            event: HookEvent::Notification,
            match_query: notification_type,
            input: &input,
            base_env,
            executor: Executor::OutsideRepl,
            // CC `executeNotificationHooks(notificationData, timeoutMs)`
            // (`hooks.ts:3570-3577`) has no signal parameter either.
            abort: None,
            progress: None,
            messages: None,
            tool_use_context: None,
            force_sync_execution: false,
        },
    )
    .await;
}

/// Maps to: CC `executeSessionEndHooks(reason, ...)` (hooks.ts:4097-4141).
/// Uses the shorter SessionEnd timeout (`get_session_end_hook_timeout_ms`)
/// since the process is exiting or the conversation is being cleared, and
/// the caller's `signal`, which every CC caller makes
/// `AbortSignal.timeout(getSessionEndHookTimeoutMs())`: the budget of the
/// whole run, a hook's own longer `timeout` included. A command hook it
/// cancels fails with `Hook cancelled`; a callback hook it stops answers
/// `{}`.
pub async fn execute_session_end_hooks(
    config: &RegisteredHooks,
    reason: &str,
    base_env: Vec<(String, String)>,
    signal: Option<&crate::tool::AbortController>,
) -> Vec<HookResult> {
    // Maps to: CC `hooks.ts:3016-3036` reached through
    // `executeHooksOutsideREPL({hookInput, matchQuery: reason, …})`
    // (`:4119-4124`). SessionEnd does not share `execute_event`'s loop (it has
    // its own, for the shorter shutdown timeout), so it needs the gate in its
    // own right — the historical vulnerability CC names at `:281` is literally
    // "SessionEnd hooks executing when user declines trust dialog".
    if crate::services::hooks::should_skip_hook_execution(HookEvent::SessionEnd, reason) {
        return Vec::new();
    }
    let matched = get_matching_hooks(config, HookEvent::SessionEnd, reason, None);
    if matched.is_empty() {
        return Vec::new();
    }
    // `:3051-3053`: a run whose signal has already aborted runs nothing.
    if signal.is_some_and(crate::tool::AbortController::is_aborted) {
        return Vec::new();
    }

    // Maps to: CC `hooks.ts:4113-4117` — base spread plus `reason`.
    // `session_id` is a BASE key (`coreSchemas.ts:389`), which this builder used
    // to write by hand while omitting `transcript_path` and `cwd`.
    let input_str = lifecycle_base_input(None, None)
        .set("hook_event_name", "SessionEnd")
        .set("reason", reason)
        .build()
        .to_string();
    // The matched hooks run in parallel, results in hook order
    // (`matchingHooks.map(async …)` under `Promise.all`, `hooks.ts:3083`,
    // `:3380`): one slow hook does not use up the budget of the others.
    let input_str = &input_str;
    let base_env = &base_env;
    // CC `:3021`.
    let session_end_hook_name = &hook_name(HookEvent::SessionEnd, Some(reason));
    let outcomes = futures::future::join_all(matched.iter().map(|hook| async move {
        // CC hooks.ts:2147 — callback hooks resolve via the SDK consumer.
        match &hook.hook {
            // `:3172-3186`, then the failure line `:4127-4134` writes for it.
            crate::schemas::hooks::RegisteredHook::Function(_) => {
                super::exec::log_function_hook_outside_repl(HookEvent::SessionEnd);
                (
                    HookResult {
                        outcome: HookOutcome::NonBlockingError,
                        command: Some("function".to_string()),
                        stderr: Some(super::exec::FUNCTION_HOOK_OUTSIDE_REPL_OUTPUT.to_string()),
                        ..Default::default()
                    },
                    Some(format!(
                        "SessionEnd hook [function] failed: {}\n",
                        super::exec::FUNCTION_HOOK_OUTSIDE_REPL_OUTPUT
                    )),
                )
            }
            crate::schemas::hooks::RegisteredHook::Callback(callback) => {
                // SessionEnd reaches CC's `executeHooksOutsideREPL` (`:4119`),
                // which mints a fresh `randomUUID()` per callback hook
                // (`:3095`). Old shape: `None` — the same null the shared
                // `execute_event` used to hand every other lifecycle event.
                // `:3087-3100`: under the run's signal combined with its own
                // timeout, or the budget.
                let (json, _) = super::exec::exec_callback_hook(
                    callback,
                    input_str,
                    Some(uuid::Uuid::new_v4().to_string()),
                    signal,
                    get_session_end_hook_timeout_ms(),
                )
                .await;
                (process_hook_json_output(&json, "callback"), None)
            }
            crate::schemas::hooks::RegisteredHook::Command(
                crate::schemas::hooks::HookCommand::Command(command),
            ) => {
                // Every CC caller passes `timeoutMs: getSessionEndHookTimeoutMs()`,
                // and the run's `signal` over it (`createCombinedAbortSignal`,
                // `hooks.ts:3279-3283`): whichever ends first cancels the hook.
                let timeout = command.timeout_ms(get_session_end_hook_timeout_ms());
                let start = Instant::now();
                let exec_result = exec_command_hook(
                    command,
                    HookEvent::SessionEnd.as_str(),
                    session_end_hook_name,
                    input_str,
                    Duration::from_millis(timeout),
                    base_env.clone(),
                    hook.plugin_root.as_deref(),
                    hook.plugin_id.as_deref(),
                    signal,
                    false,
                )
                .await;

                let parsed = parse_hook_output(&exec_result.stdout);
                let failure = session_end_failure(&command.command, &exec_result, &parsed);
                let mut result = match parsed {
                    ParsedHookOutput::Json(json) => {
                        process_hook_json_output(&json, &command.command)
                    }
                    _ => HookResult::default(),
                };
                attach_hook_execution_metadata(&mut result, &command.command, start, &exec_result);
                (result, failure)
            }
            crate::schemas::hooks::RegisteredHook::Command(config) => {
                let outside = match config {
                    crate::schemas::hooks::HookCommand::Http(http) => {
                        super::env::outside_result_from_http(
                            http,
                            HookEvent::SessionEnd,
                            input_str,
                            signal,
                        )
                        .await
                    }
                    model_hook => super::env::outside_result_from_model_hook(model_hook),
                };
                let failure = (!outside.succeeded && !outside.output.is_empty()).then(|| {
                    format!(
                        "SessionEnd hook [{}] failed: {}\n",
                        outside.command, outside.output
                    )
                });
                let result = HookResult {
                    outcome: if outside.succeeded {
                        HookOutcome::Success
                    } else {
                        HookOutcome::NonBlockingError
                    },
                    command: Some(outside.command),
                    ..Default::default()
                };
                (result, failure)
            }
        }
    }))
    .await;
    // Maps to: CC `hooks.ts:4127-4134` — each failed hook, in hook order,
    // written to stderr.
    let mut results = Vec::with_capacity(outcomes.len());
    for (result, failure) in outcomes {
        if let Some(line) = failure {
            use std::io::Write as _;
            let _ = std::io::stderr().write_all(line.as_bytes());
        }
        results.push(result);
    }
    results
}

/// The line CC's `executeSessionEndHooks` writes for a failed command hook
/// (`hooks.ts:4127-4134`: `!result.succeeded && result.output`), where the
/// failure and its output are `executeHooksOutsideREPL`'s: a cancelled hook
/// (`:3300-3307`), the validation error it throws for invalid hook JSON
/// (`:3316-3320`, caught at `:3359-3374`), or a non-zero exit with its
/// stderr (`:3335-3352`).
fn session_end_failure(
    command: &str,
    exec_result: &CommandExecResult,
    parsed: &ParsedHookOutput,
) -> Option<String> {
    let output = if exec_result.aborted {
        "Hook cancelled".to_string()
    } else if let ParsedHookOutput::ValidationError { error, .. } = parsed {
        error.clone()
    } else if exec_result.status != 0 {
        exec_result.stderr.clone()
    } else {
        return None;
    };
    (!output.is_empty()).then(|| format!("SessionEnd hook [{command}] failed: {output}\n"))
}

/// The one loop every lifecycle event below runs through, standing in for both
/// of CC's executors (see [`Executor`]).
///
/// Maps to: CC `executeHooks` (hooks.ts:1955-2116, :2143-2700) and
/// `executeHooksOutsideREPL` (`:3002-3380`).
async fn execute_event(
    config: &RegisteredHooks,
    execution: EventExecution<'_>,
) -> HookBatch<HookResult> {
    let EventExecution {
        event,
        match_query,
        input,
        base_env,
        executor,
        abort,
        progress,
        messages,
        tool_use_context,
        force_sync_execution,
    } = execution;

    // Maps to: CC `hooks.ts:1978-1999` / `:3016-3036`. SessionStart, Setup,
    // Stop, StopFailure and Notification all reach `execCommandHook` through
    // this one loop, and none of them was gated before — an enterprise
    // `disableAllHooks` still ran every one of them.
    if crate::services::hooks::should_skip_hook_execution(event, match_query) {
        return HookBatch::default();
    }
    let matched = get_matching_hooks(config, event, match_query, None);
    if matched.is_empty() {
        return HookBatch::default();
    }

    // Maps to: CC `hooks.ts:2015-2017` and `:3051-3053` — both executors bail
    // AFTER matching when the signal is already aborted.
    if abort.is_some_and(crate::tool::AbortController::is_aborted) {
        return HookBatch::default();
    }

    // CC's `toolUseID`, which `executeHookCallback` types as a non-optional
    // `string` (`hooks.ts:4840-4856`). Old shape: `None` — an SDK callback hook
    // on Stop, SessionStart, Setup, StopFailure or Notification received `null`
    // where CC guarantees an id. `Executor` decides the scope: the builder's
    // one id for the whole batch, or a fresh one per callback hook below.
    let batch_tool_use_id = match executor {
        Executor::InRepl { tool_use_id, .. } => tool_use_id.to_string(),
        Executor::OutsideRepl => uuid::Uuid::new_v4().to_string(),
    };
    // CC `:1987`, `:3021`: the name a backgrounded hook is registered under.
    let batch_hook_name = match executor {
        Executor::InRepl { hook_name, .. } => hook_name.to_string(),
        Executor::OutsideRepl => hook_name(event, Some(match_query)),
    };

    // Maps to: CC `hooks.ts:2094-2116` — "Yield progress messages for each hook
    // before execution". The position is load-bearing: every matched hook is
    // announced BEFORE the first one runs, so a consumer that counts them knows
    // the batch size up front.
    if let Some(progress) = progress {
        let total = matched.len();
        for hook in &matched {
            let (command, status_message) = hook_progress_text(&hook.hook);
            let delivered = progress(HookProgress::Started {
                tool_use_id: batch_tool_use_id.clone(),
                hook_event: event.as_str().to_string(),
                command,
                prompt_text: hook_prompt_text(&hook.hook),
                status_message,
                total,
            })
            .await;
            if !delivered {
                return HookBatch::default();
            }
        }
    }

    let input_str = input.to_string();
    let input_str = &input_str;
    let base_env = &base_env;
    let batch_hook_name = &batch_hook_name;
    let progress_tool_use_id = &batch_tool_use_id;
    // CC `:2143`: every matched hook starts at once — `matchingHooks.map(async
    // function* …)`, each its own generator — and `executeHooksOutsideREPL`
    // the same (`:3084`). One slow hook neither delays the others nor adds
    // its time to theirs.
    let runs = matched.iter().map(|hook| {
        async move {
            // CC hooks.ts:2147 — callback hooks resolve via the SDK consumer.
            let mut result = match &hook.hook {
                crate::schemas::hooks::RegisteredHook::Function(function) => match executor {
                    // `:2165-2191`.
                    Executor::InRepl {
                        tool_use_id,
                        hook_name,
                    } => match messages {
                        None => super::exec::function_hook_without_messages(
                            function,
                            hook_name,
                            tool_use_id,
                            event,
                        ),
                        Some(messages) => {
                            super::exec::execute_function_hook(
                                function,
                                messages,
                                TOOL_HOOK_EXECUTION_TIMEOUT_MS,
                                abort,
                            )
                            .await
                        }
                    },
                    // `:3172-3186`: `{command: 'function', succeeded: false,
                    // output: …}`.
                    Executor::OutsideRepl => {
                        super::exec::log_function_hook_outside_repl(event);
                        HookResult {
                            outcome: HookOutcome::NonBlockingError,
                            command: Some("function".to_string()),
                            stderr: Some(
                                super::exec::FUNCTION_HOOK_OUTSIDE_REPL_OUTPUT.to_string(),
                            ),
                            ..Default::default()
                        }
                    }
                },
                crate::schemas::hooks::RegisteredHook::Callback(callback) => {
                    // `:2147-2161` (`:3087-3100` outside the REPL): under the
                    // run's signal combined with its own timeout, or the
                    // executor's.
                    let tool_use_id = match executor {
                        Executor::InRepl { tool_use_id, .. } => tool_use_id.to_string(),
                        Executor::OutsideRepl => uuid::Uuid::new_v4().to_string(),
                    };
                    let (json, value) = super::exec::exec_callback_hook(
                        callback,
                        input_str,
                        Some(tool_use_id),
                        abort,
                        TOOL_HOOK_EXECUTION_TIMEOUT_MS,
                    )
                    .await;
                    match executor {
                        Executor::InRepl { tool_use_id, .. } => {
                            // `processHookJSONOutput` rejecting the answer
                            // throws out of the whole batch (`:582-590`, no
                            // try around `:2147-2161`). Outside the REPL the
                            // answer is not processed that way
                            // (`:3087-3130`), so nothing there throws.
                            if let Some(thrown) = rejected_callback_output(&value, event.as_str()) {
                                return Err(thrown);
                            }
                            in_repl_callback_hook_result(event, tool_use_id, &json)
                        }
                        Executor::OutsideRepl => process_hook_json_output(&json, "callback"),
                    }
                }
                crate::schemas::hooks::RegisteredHook::Command(
                    crate::schemas::hooks::HookCommand::Command(command),
                ) => {
                    let timeout = command.timeout_ms(TOOL_HOOK_EXECUTION_TIMEOUT_MS);
                    let start = Instant::now();
                    // CC combines `signal` with the per-hook timeout and passes it
                    // to `execCommandHook` (`:2196`, `:2453`), so an abort kills a
                    // running hook, which reports as `cancelled` (`:2473-2497`).
                    let exec_result = exec_command_hook(
                        command,
                        event.as_str(),
                        &batch_hook_name,
                        &input_str,
                        Duration::from_millis(timeout),
                        base_env.clone(),
                        hook.plugin_root.as_deref(),
                        hook.plugin_id.as_deref(),
                        abort,
                        force_sync_execution,
                    )
                    .await;

                    match executor {
                        Executor::InRepl {
                            tool_use_id,
                            hook_name,
                        } => in_repl_command_hook_result(
                            event,
                            hook_name,
                            tool_use_id,
                            &command.command,
                            &hook_display_text(&hook.hook),
                            start.elapsed().as_millis() as u64,
                            &exec_result,
                        ),
                        // Seam: not ported to `executeHooksOutsideREPL`'s own
                        // result handling (`:3290-3380`).
                        Executor::OutsideRepl => {
                            let mut result = match parse_hook_output(&exec_result.stdout) {
                                ParsedHookOutput::Json(json) => {
                                    process_hook_json_output(&json, &command.command)
                                }
                                ParsedHookOutput::PlainText(text) => HookResult {
                                    system_message: Some(text),
                                    ..Default::default()
                                },
                                ParsedHookOutput::ValidationError { error, .. } => HookResult {
                                    outcome: HookOutcome::NonBlockingError,
                                    system_message: Some(format!("Hook output error: {error}")),
                                    ..Default::default()
                                },
                                ParsedHookOutput::Empty => HookResult::default(),
                            };
                            attach_hook_execution_metadata(
                                &mut result,
                                &command.command,
                                start,
                                &exec_result,
                            );
                            result
                        }
                    }
                }
                crate::schemas::hooks::RegisteredHook::Command(config) => match executor {
                    Executor::InRepl {
                        tool_use_id,
                        hook_name,
                    } => match config {
                        crate::schemas::hooks::HookCommand::Http(http) => {
                            in_repl_http_hook_result(
                                http,
                                event,
                                hook_name,
                                tool_use_id,
                                &hook_display_text(&hook.hook),
                                input_str,
                                abort,
                            )
                            .await
                        }
                        model_hook => {
                            in_repl_model_hook_result(
                                model_hook,
                                event,
                                hook_name,
                                tool_use_id,
                                &hook_display_text(&hook.hook),
                                input_str,
                                input.get("agent_type").and_then(serde_json::Value::as_str),
                                abort,
                                ModelHookContext {
                                    tool_use_context,
                                    messages: messages.map(|messages| &messages[..]),
                                },
                            )
                            .await
                        }
                    },
                    // Its callers here (Notification, StopFailure) read no
                    // more than whether it succeeded.
                    Executor::OutsideRepl => {
                        let outside = match config {
                            crate::schemas::hooks::HookCommand::Http(http) => {
                                super::env::outside_result_from_http(http, event, input_str, abort)
                                    .await
                            }
                            model_hook => super::env::outside_result_from_model_hook(model_hook),
                        };
                        HookResult {
                            outcome: if outside.succeeded {
                                HookOutcome::Success
                            } else {
                                HookOutcome::NonBlockingError
                            },
                            command: Some(outside.command),
                            ..Default::default()
                        }
                    }
                },
            };

            // The outer loop's `matchingHooks.find(m => m.hook === result.hook)
            // ?.hookSource` (`:2865`).
            result.hook_source = hook.hook_source.clone();

            // The REPL counts a hook done when its attachment arrives
            // (`REPL.tsx:5517-5528`), so one that yields none is never
            // counted: a function hook that ran (`:4792-4819`; it yields one
            // only when it could not, `:2165-2179`), a command hook moved to
            // the background (`:2465-2471`) or answering `{"async":true}`
            // (`:2534-2541`). Sent from the hook's own future, so a consumer
            // slow to take it holds up no other hook: CC's generators run on
            // whatever the consumer does. `false` once the consumer is gone.
            let delivered = match progress.filter(|_| result.message.is_some()) {
                Some(progress) => {
                    progress(HookProgress::Completed {
                        tool_use_id: progress_tool_use_id.clone(),
                        hook_event: event.as_str().to_string(),
                    })
                    .await
                }
                None => true,
            };
            Ok::<_, String>((result, delivered))
        }
    });

    // No early stop on a blocking or stopping result, and none on an abort:
    // only a throw ends the in-REPL batch early. An abort reaches every hook
    // still running through its own signal (combined with its timeout), and
    // each settles — a command or function hook as cancelled, a callback with
    // `{}`. Of these executors' consumers only Stop's looks at the signal
    // between results (`stopHooks.ts:283-294`), which `query/stop_hooks.rs`
    // does once the batch has settled.
    let mut results = Vec::with_capacity(matched.len());
    match executor {
        // `executeHooksOutsideREPL` awaits `Promise.all` (`:3380`): the
        // results in the hooks' order, and no progress.
        Executor::OutsideRepl => {
            results = futures::future::join_all(runs)
                .await
                .into_iter()
                .map(|run| match run {
                    Ok((result, _)) => result,
                    Err(_) => unreachable!("only the in-REPL callback branch throws"),
                })
                .collect();
        }
        // `executeHooks` consumes `all(hookPromises)` (`:2744`,
        // `utils/generators.ts:32-72`): each result as its hook settles.
        Executor::InRepl { .. } => {
            use futures::StreamExt as _;
            let mut pending = runs.collect::<futures::stream::FuturesUnordered<_>>();
            while let Some(settled) = pending.next().await {
                // `all()` rejects as the throwing hook settles
                // (`utils/generators.ts:56-57`): what was yielded so far
                // stands, and the generator ends with the throw, which ends
                // the consumer's progress as its exhaustion does. The hooks
                // still running are dropped with `pending`, which kills a
                // command hook's child; CC leaves them to finish unobserved.
                let (result, delivered) = match settled {
                    Ok(settled) => settled,
                    Err(thrown) => {
                        if let Some(progress) = progress {
                            progress(HookProgress::Finished {
                                tool_use_id: batch_tool_use_id.clone(),
                            })
                            .await;
                        }
                        return HookBatch {
                            yielded: results,
                            thrown: Some(thrown),
                        };
                    }
                };
                results.push(result);
                // Deviation: a gone consumer ends CC's generator and leaves
                // the hooks still running to finish unobserved; dropping
                // `pending` here drops them, which kills a command hook's
                // child (PORTING.md A6).
                if !delivered {
                    return HookBatch::settled(results);
                }
            }
        }
    }

    if let Some(progress) = progress {
        progress(HookProgress::Finished {
            tool_use_id: batch_tool_use_id,
        })
        .await;
    }

    HookBatch::settled(results)
}

/// Maps to: CC `executeHooks` (`hooks.ts:1952-2930`) for the in-REPL family:
/// [`execute_event`] runs the batch, and this is the loop that turns each
/// settled hook into the values the generator yields (`:2744-2903`), in its
/// order. The session hooks' `onHookSuccess` callback (`:2905-2927`) needs the
/// app state of a `toolUseContext`, which the SessionStart and Setup builders
/// do not pass (`:3884-3891`, `:3914-3921`), so it never runs for them. Stop,
/// SubagentStop (`:3688-3696`), TaskCreated and TaskCompleted (`:3766-3772`,
/// `:3810-3816`) do pass one, so CC runs it there — that is what removes a
/// skill's `once: true` hook after its first success
/// (`registerSkillHooks.ts:35-51`). Seam: not ported, so such a hook runs on
/// every batch (hook executor series).
pub(super) async fn execute_hooks(
    config: &RegisteredHooks,
    execution: EventExecution<'_>,
) -> HookBatch<AggregatedHookResult> {
    let Executor::InRepl {
        tool_use_id,
        hook_name,
    } = execution.executor
    else {
        unreachable!("executeHooks is the in-REPL executor");
    };
    let hook_event = execution.event.as_str();
    let mut yielded = Vec::new();
    let mut permission_behavior: Option<PermissionBehavior> = None;
    // The values of the hooks that settled before a throw are yielded, then
    // the generator throws (`HookBatch`).
    let batch = execute_event(config, execution).await;
    for result in batch.yielded {
        if result.prevent_continuation {
            yielded.push(AggregatedHookResult {
                prevent_continuation: true,
                stop_reason: result.stop_reason.clone(),
                ..Default::default()
            });
        }
        if let Some(blocking_error) = result.blocking_error.clone() {
            yielded.push(AggregatedHookResult {
                blocking_error: Some(blocking_error),
                ..Default::default()
            });
        }
        if let Some(message) = result.message.clone() {
            yielded.push(AggregatedHookResult {
                message: Some(message),
                ..Default::default()
            });
        }
        // `:2769-2780` and below test the fields for JS truthiness, so an
        // empty string yields nothing and whitespace does.
        if let Some(content) = result
            .system_message
            .clone()
            .filter(|content| !content.is_empty())
        {
            yielded.push(AggregatedHookResult {
                message: Some(AttachmentMessage::new(Attachment::HookSystemMessage {
                    content,
                    hook_name: hook_name.to_string(),
                    tool_use_id: tool_use_id.to_string(),
                    hook_event: hook_event.to_string(),
                })),
                ..Default::default()
            });
        }
        if let Some(context) = result
            .additional_context
            .clone()
            .filter(|context| !context.is_empty())
        {
            yielded.push(AggregatedHookResult {
                additional_contexts: Some(vec![context]),
                ..Default::default()
            });
        }
        if let Some(message) = result
            .initial_user_message
            .clone()
            .filter(|message| !message.is_empty())
        {
            yielded.push(AggregatedHookResult {
                initial_user_message: Some(message),
                ..Default::default()
            });
        }
        if let Some(paths) = result.watch_paths.clone().filter(|paths| !paths.is_empty()) {
            yielded.push(AggregatedHookResult {
                watch_paths: Some(paths),
                ..Default::default()
            });
        }
        if let Some(output) = result.updated_mcp_tool_output.clone().filter(is_truthy) {
            yielded.push(AggregatedHookResult {
                updated_mcp_tool_output: Some(output),
                ..Default::default()
            });
        }
        // `:2820-2866`: deny > ask > allow, accumulated across the batch.
        match result.permission_behavior {
            Some(PermissionBehavior::Deny) => permission_behavior = Some(PermissionBehavior::Deny),
            Some(PermissionBehavior::Ask) => {
                if permission_behavior != Some(PermissionBehavior::Deny) {
                    permission_behavior = Some(PermissionBehavior::Ask);
                }
            }
            Some(PermissionBehavior::Allow) => {
                if permission_behavior.is_none() {
                    permission_behavior = Some(PermissionBehavior::Allow);
                }
            }
            Some(PermissionBehavior::Passthrough) | None => {}
        }
        if permission_behavior.is_some() {
            yielded.push(AggregatedHookResult {
                permission_behavior,
                hook_permission_decision_reason: result.hook_permission_decision_reason.clone(),
                hook_source: result.hook_source.clone(),
                updated_input: result.updated_input.clone().filter(|_| {
                    matches!(
                        result.permission_behavior,
                        Some(PermissionBehavior::Allow | PermissionBehavior::Ask)
                    )
                }),
                ..Default::default()
            });
        }
        if result.updated_input.is_some() && result.permission_behavior.is_none() {
            yielded.push(AggregatedHookResult {
                updated_input: result.updated_input.clone(),
                ..Default::default()
            });
        }
        if let Some(permission_request_result) = result.permission_request_result.clone() {
            yielded.push(AggregatedHookResult {
                permission_request_result: Some(permission_request_result),
                ..Default::default()
            });
        }
        if result.retry == Some(true) {
            yielded.push(AggregatedHookResult {
                retry: Some(true),
                ..Default::default()
            });
        }
        if let Some(response) = result.elicitation_response.clone() {
            yielded.push(AggregatedHookResult {
                elicitation_response: Some(response),
                ..Default::default()
            });
        }
        if let Some(response) = result.elicitation_result_response.clone() {
            yielded.push(AggregatedHookResult {
                elicitation_result_response: Some(response),
                ..Default::default()
            });
        }
    }
    HookBatch {
        yielded,
        thrown: batch.thrown,
    }
}

/// CC `executeHooks`'s `hookName` (`hooks.ts:1987`): the event, followed by
/// the builder's matchQuery after a colon when that is truthy.
pub(super) fn hook_name(event: HookEvent, match_query: Option<&str>) -> String {
    match match_query.filter(|query| !query.is_empty()) {
        Some(query) => format!("{}:{query}", event.as_str()),
        None => event.as_str().to_string(),
    }
}

/// Maps to: CC `getHookDisplayText` (`utils/hooks/hooksSettings.ts:68-90`):
/// a truthy `statusMessage`, else the command, prompt or URL; `'callback'` for
/// a callback, `'function'` for a function hook.
pub(super) fn hook_display_text(hook: &crate::schemas::hooks::RegisteredHook) -> String {
    match hook {
        crate::schemas::hooks::RegisteredHook::Command(command) => {
            crate::utils::hooks::hooks_settings::get_hook_display_text(command).to_string()
        }
        crate::schemas::hooks::RegisteredHook::Callback(_) => "callback".to_string(),
        // `hooksSettings.ts:72-74`, `:87-88`.
        crate::schemas::hooks::RegisteredHook::Function(function) => function
            .status_message
            .clone()
            .filter(|status| !status.is_empty())
            .unwrap_or_else(|| "function".to_string()),
    }
}

/// JS truthiness of a JSON value (ECMAScript `ToBoolean`).
pub(crate) fn is_truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(value) => *value,
        serde_json::Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        serde_json::Value::String(text) => !text.is_empty(),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => true,
    }
}

/// `processHookJSONOutput` throws on an answer naming another event
/// (`hooks.ts:582-590`): the thrown message. `body` is what the hook answered,
/// printed as CC prints its parsed `json`.
fn mismatched_event_error(json: &HookJsonOutput, hook_event: &str, body: &str) -> Option<String> {
    use crate::utils::string_utils::JsTrim;
    let specific = json.hook_specific_output.as_ref()?;
    let got = specific.hook_event_name.as_deref().unwrap_or("undefined");
    if got == hook_event {
        return None;
    }
    // `jsonParse`, which takes what a strict parser refuses (`1e400`), then
    // the schema.
    let full_stdout = crate::utils::json::parse_json_value(body.js_trim())
        .ok()
        .and_then(|value| {
            crate::utils::zod::safe_parse(crate::types::hooks::hook_json_output_schema(), &value)
                .ok()
        })
        .map(|validated| crate::utils::slow_operations::json_stringify(&validated, 2))
        .unwrap_or_default();
    Some(format!(
        "Hook returned incorrect event name: expected '{hook_event}' but got '{got}'. Full stdout: {full_stdout}"
    ))
}

/// The context the in-REPL executor hands its prompt and agent hooks: CC's
/// `toolUseContext` and `messages`.
#[derive(Clone, Copy, Default)]
pub struct ModelHookContext<'a> {
    pub tool_use_context: Option<&'a crate::tool::ToolUseContext>,
    pub messages: Option<&'a [crate::types::message::Message]>,
}

/// One prompt or agent hook's result in the in-REPL family. `config` is one of
/// those two arms; `agent_type` is the hook input's.
///
/// Maps to: CC `executeHooks`' prompt and agent branches (`hooks.ts:2224-2294`)
/// and the per-hook `catch` a missing context lands in (`:2698-2729`). CC puts
/// the run's signal under `hook.timeout` or the executor's ten minutes; each
/// executor's own shorter limit covers that.
#[allow(clippy::too_many_arguments)]
pub(super) async fn in_repl_model_hook_result(
    config: &crate::schemas::hooks::HookCommand,
    event: HookEvent,
    hook_name: &str,
    tool_use_id: &str,
    display_text: &str,
    json_input: &str,
    agent_type: Option<&str>,
    signal: Option<&crate::tool::AbortController>,
    context: ModelHookContext<'_>,
) -> HookResult {
    use crate::schemas::hooks::HookCommand;
    use crate::utils::hooks::hook_events::{
        HookResponseEvent, HookResponseOutcome, emit_hook_response,
    };
    let start = Instant::now();
    let kind = config.hook_type();
    let missing = match (config, context.tool_use_context, context.messages) {
        (_, None, _) => Some(format!(
            "ToolUseContext is required for {kind} hooks. This is a bug."
        )),
        (HookCommand::Agent(_), Some(_), None) => {
            Some("Messages are required for agent hooks. This is a bug.".to_string())
        }
        _ => None,
    };
    let mut result = match (config, context.tool_use_context) {
        (HookCommand::Prompt(prompt), Some(tool_use_context)) if missing.is_none() => {
            crate::utils::hooks::exec_prompt_hook::exec_prompt_hook(
                prompt,
                hook_name,
                event,
                json_input,
                signal,
                tool_use_context,
                context.messages,
                Some(tool_use_id),
            )
            .await
        }
        (HookCommand::Agent(agent), Some(tool_use_context)) if missing.is_none() => {
            let never = crate::tool::AbortController::default();
            let answer = crate::utils::hooks::exec_agent_hook::exec_agent_hook(
                agent,
                hook_name,
                event,
                json_input,
                signal.unwrap_or(&never),
                tool_use_context,
                Some(tool_use_id),
                context.messages.unwrap_or_default(),
                agent_type,
            )
            .await;
            HookResult {
                outcome: answer.outcome,
                message: answer.message,
                blocking_error: answer.blocking_error,
                ..Default::default()
            }
        }
        _ => {
            let error = format!("Failed to run: {}", missing.unwrap_or_default());
            emit_hook_response(HookResponseEvent {
                hook_id: uuid::Uuid::new_v4().to_string(),
                hook_name: hook_name.to_string(),
                hook_event: event.as_str().to_string(),
                output: error.clone(),
                stdout: String::new(),
                stderr: error.clone(),
                exit_code: Some(1),
                outcome: HookResponseOutcome::Error,
            });
            HookResult {
                outcome: HookOutcome::NonBlockingError,
                message: Some(AttachmentMessage::new(Attachment::HookNonBlockingError {
                    hook_name: hook_name.to_string(),
                    stderr: error,
                    stdout: String::new(),
                    exit_code: 1,
                    tool_use_id: tool_use_id.to_string(),
                    hook_event: event.as_str().to_string(),
                    command: None,
                    duration_ms: None,
                })),
                ..Default::default()
            }
        }
    };
    // `:2240-2250`: the timing fields, on the two attachments that carry them.
    if let Some(AttachmentMessage {
        attachment:
            Attachment::HookSuccess {
                command,
                duration_ms,
                ..
            }
            | Attachment::HookNonBlockingError {
                command,
                duration_ms,
                ..
            },
        ..
    }) = &mut result.message
    {
        *command = Some(display_text.to_string());
        *duration_ms = Some(start.elapsed().as_millis() as u64);
    }
    result
}

/// One HTTP hook's result in the in-REPL family.
///
/// Maps to: CC `executeHooks`' http branch (`hooks.ts:2296-2443`): the request
/// runs under the run's signal (the hook's own timeout is the request's), and
/// its body must be JSON.
pub(super) async fn in_repl_http_hook_result(
    hook: &crate::schemas::hooks::HttpHook,
    event: HookEvent,
    hook_name: &str,
    tool_use_id: &str,
    display_text: &str,
    json_input: &str,
    signal: Option<&crate::tool::AbortController>,
) -> HookResult {
    use crate::utils::hooks::hook_events::{
        HookResponseEvent, HookResponseOutcome, emit_hook_response, emit_hook_started,
    };
    let start = Instant::now();
    let hook_event = event.as_str();
    let hook_id = uuid::Uuid::new_v4().to_string();
    emit_hook_started(hook_id.clone(), hook_name, hook_event);
    let respond = |output: &str,
                   stdout: &str,
                   stderr: &str,
                   exit_code: Option<u16>,
                   outcome: HookResponseOutcome| {
        emit_hook_response(HookResponseEvent {
            hook_id: hook_id.clone(),
            hook_name: hook_name.to_string(),
            hook_event: hook_event.to_string(),
            output: output.to_string(),
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
            exit_code: exit_code.map(i32::from),
            outcome,
        });
    };
    let failed = |stderr: String,
                  stdout: String,
                  exit_code: i64,
                  command: Option<String>,
                  duration_ms: Option<u64>| HookResult {
        outcome: HookOutcome::NonBlockingError,
        message: Some(AttachmentMessage::new(Attachment::HookNonBlockingError {
            hook_name: hook_name.to_string(),
            stderr,
            stdout,
            exit_code,
            tool_use_id: tool_use_id.to_string(),
            hook_event: hook_event.to_string(),
            command,
            duration_ms,
        })),
        ..Default::default()
    };

    let answer =
        crate::utils::hooks::exec_http_hook::exec_http_hook(hook, json_input, signal).await;
    if answer.aborted {
        respond(
            "Hook cancelled",
            "",
            "",
            None,
            HookResponseOutcome::Cancelled,
        );
        return HookResult {
            outcome: HookOutcome::Cancelled,
            message: Some(AttachmentMessage::new(Attachment::HookCancelled {
                hook_name: hook_name.to_string(),
                tool_use_id: tool_use_id.to_string(),
                hook_event: hook_event.to_string(),
                command: None,
                duration_ms: None,
            })),
            ..Default::default()
        };
    }
    let status = answer.status_code;
    let exit_code = i64::from(status.unwrap_or(0));
    let request_error = answer.error.filter(|error| !error.is_empty());
    if request_error.is_some() || !answer.ok {
        let stderr = request_error.unwrap_or_else(|| {
            let status = status.map_or_else(|| "undefined".to_string(), |code| code.to_string());
            format!("HTTP {status} from {}", hook.url)
        });
        respond(&stderr, "", &stderr, status, HookResponseOutcome::Error);
        return failed(stderr, String::new(), exit_code, None, None);
    }
    let body = answer.body;
    let json = match parse_http_hook_output(&body) {
        Ok(json) => json,
        Err(validation_error) => {
            let stderr = format!("JSON validation failed: {validation_error}");
            respond(&body, &body, &stderr, status, HookResponseOutcome::Error);
            return failed(stderr, body, exit_code, None, None);
        }
    };
    if json.is_async == Some(true) {
        respond(&body, &body, "", status, HookResponseOutcome::Success);
        return HookResult::default();
    }
    if let Some(error) = mismatched_event_error(&json, hook_event, &body) {
        let error = format!("Failed to run: {error}");
        respond(&error, "", &error, Some(1), HookResponseOutcome::Error);
        return failed(
            error,
            String::new(),
            1,
            Some(display_text.to_string()),
            Some(start.elapsed().as_millis() as u64),
        );
    }
    let processed = process_hook_json_output(&json, &hook.url);
    respond(&body, &body, "", status, HookResponseOutcome::Success);
    let message = match &processed.blocking_error {
        Some(blocking_error) => AttachmentMessage::new(Attachment::HookBlockingError {
            blocking_error: blocking_error.clone(),
            hook_name: hook_name.to_string(),
            tool_use_id: tool_use_id.to_string(),
            hook_event: hook_event.to_string(),
        }),
        None => AttachmentMessage::new(Attachment::HookSuccess {
            content: String::new(),
            hook_name: hook_name.to_string(),
            tool_use_id: tool_use_id.to_string(),
            hook_event: hook_event.to_string(),
            stdout: Some(body),
            stderr: Some(String::new()),
            exit_code: status.map(i64::from),
            command: Some(hook.url.clone()),
            duration_ms: None,
        }),
    };
    HookResult {
        message: Some(message),
        outcome: HookOutcome::Success,
        ..processed
    }
}

/// One command hook's result in the in-REPL family, once `execCommandHook`
/// has returned.
///
/// Maps to: CC `executeHooks`' command branch (`hooks.ts:2446-2729`):
/// cancelled, JSON that fails validation, JSON (async, mismatched event,
/// processed), and plain text by exit code. `command` is the configured
/// command (CC `hook.command`, the exit-2 blocking error's); `display_text` is
/// CC's `hookCommand`, `getHookDisplayText(hook)` (`:2201`), which the
/// messages carry. The port-side `command`/`duration_ms`/`stdout`/`stderr`
/// fields stay unset, as CC's `HookResult` has none: the consumers read the
/// messages (`query/stopHooks.ts:217-255`). The tool-event executor
/// (`tool.rs`) is the same CC function and calls this too, then sets those
/// fields for its own consumers.
pub(super) fn in_repl_command_hook_result(
    event: HookEvent,
    hook_name: &str,
    tool_use_id: &str,
    command: &str,
    display_text: &str,
    duration_ms: u64,
    exec_result: &CommandExecResult,
) -> HookResult {
    use crate::utils::string_utils::JsTrim;
    let hook_event = event.as_str();
    let mut result = HookResult::default();
    let non_blocking_error = |stderr: String, stdout: String, exit_code: i64| {
        AttachmentMessage::new(Attachment::HookNonBlockingError {
            hook_name: hook_name.to_string(),
            stderr,
            stdout,
            exit_code,
            tool_use_id: tool_use_id.to_string(),
            hook_event: hook_event.to_string(),
            command: Some(display_text.to_string()),
            duration_ms: Some(duration_ms),
        })
    };
    let success = |content: String| {
        AttachmentMessage::new(Attachment::HookSuccess {
            content,
            hook_name: hook_name.to_string(),
            tool_use_id: tool_use_id.to_string(),
            hook_event: hook_event.to_string(),
            stdout: Some(exec_result.stdout.clone()),
            stderr: Some(exec_result.stderr.clone()),
            exit_code: Some(i64::from(exec_result.status)),
            command: Some(display_text.to_string()),
            duration_ms: Some(duration_ms),
        })
    };

    // `:2465-2471`: a hook moved to the background yields its success alone;
    // its response arrives later as an `async_hook_response` attachment.
    if exec_result.backgrounded {
        return result;
    }

    // `:2473-2497`.
    if exec_result.aborted {
        result.outcome = HookOutcome::Cancelled;
        result.message = Some(AttachmentMessage::new(Attachment::HookCancelled {
            hook_name: hook_name.to_string(),
            tool_use_id: tool_use_id.to_string(),
            hook_event: hook_event.to_string(),
            command: Some(display_text.to_string()),
            duration_ms: Some(duration_ms),
        }));
        return result;
    }

    match parse_hook_output(&exec_result.stdout) {
        // `:2504-2530`.
        ParsedHookOutput::ValidationError { error, .. } => {
            result.outcome = HookOutcome::NonBlockingError;
            result.message = Some(non_blocking_error(
                format!("JSON validation failed: {error}"),
                exec_result.stdout.clone(),
                1,
            ));
            result
        }
        ParsedHookOutput::Json(json) => {
            // `:2534-2541`: an async response was backgrounded already.
            if json.is_async == Some(true) {
                return result;
            }
            // The branch's catch turns the throw into a non-blocking error
            // (`:2698-2729`).
            if let Some(error) = mismatched_event_error(&json, hook_event, &exec_result.stdout) {
                result.outcome = HookOutcome::NonBlockingError;
                result.message = Some(non_blocking_error(
                    format!("Failed to run: {error}"),
                    String::new(),
                    1,
                ));
                return result;
            }
            // `:2543-2614`: the processed fields and their message; the
            // outcome is `success` whatever the exit code. (`:2557-2597`'s
            // plain-text arm cannot run: `parseHookOutput` returns no plain
            // text with valid JSON.)
            let processed = process_hook_json_output(&json, display_text);
            let message = match &processed.blocking_error {
                // `processHookJSONOutput` `:710-735`.
                Some(blocking_error) => AttachmentMessage::new(Attachment::HookBlockingError {
                    blocking_error: blocking_error.clone(),
                    hook_name: hook_name.to_string(),
                    tool_use_id: tool_use_id.to_string(),
                    hook_event: hook_event.to_string(),
                }),
                None => success(String::new()),
            };
            HookResult {
                message: Some(message),
                outcome: HookOutcome::Success,
                ..processed
            }
        }
        // `:2616-2696`: anything that is not JSON, the empty output included.
        ParsedHookOutput::PlainText(_) | ParsedHookOutput::Empty => {
            match exec_result.status {
                0 => {
                    result.message = Some(success(exec_result.stdout.js_trim().to_string()));
                }
                2 => {
                    result.outcome = HookOutcome::Blocking;
                    result.blocking_error = Some(HookBlockingError {
                        blocking_error: format!(
                            "[{command}]: {}",
                            if exec_result.stderr.is_empty() {
                                "No stderr output"
                            } else {
                                &exec_result.stderr
                            }
                        ),
                        command: command.to_string(),
                    });
                }
                status => {
                    let stderr = exec_result.stderr.js_trim();
                    result.outcome = HookOutcome::NonBlockingError;
                    result.message = Some(non_blocking_error(
                        format!(
                            "Failed with non-blocking status code: {}",
                            if stderr.is_empty() {
                                "No stderr output"
                            } else {
                                stderr
                            }
                        ),
                        exec_result.stdout.clone(),
                        i64::from(status),
                    ));
                }
            }
            result
        }
    }
}

/// One callback hook's result in the in-REPL family.
///
/// Maps to: CC `executeHookCallback` (`hooks.ts:4840-4895`): an async
/// response is a bare success; otherwise `processHookJSONOutput` with
/// `command: 'callback'`, `hookName: `${hookEvent}:Callback`` and no
/// stdout/stderr/exit code. An answer naming another event never gets here:
/// it throws out of the whole batch first ([`execute_event`], and `tool.rs`'s
/// `execute_hooks`, which calls this too).
pub(super) fn in_repl_callback_hook_result(
    event: HookEvent,
    tool_use_id: &str,
    json: &HookJsonOutput,
) -> HookResult {
    if json.is_async == Some(true) {
        return HookResult::default();
    }
    let hook_name = format!("{}:Callback", event.as_str());
    let processed = process_hook_json_output(json, "callback");
    let message = match &processed.blocking_error {
        Some(blocking_error) => AttachmentMessage::new(Attachment::HookBlockingError {
            blocking_error: blocking_error.clone(),
            hook_name,
            tool_use_id: tool_use_id.to_string(),
            hook_event: event.as_str().to_string(),
        }),
        None => AttachmentMessage::new(Attachment::HookSuccess {
            content: String::new(),
            hook_name,
            tool_use_id: tool_use_id.to_string(),
            hook_event: event.as_str().to_string(),
            stdout: None,
            stderr: None,
            exit_code: None,
            command: Some("callback".to_string()),
            duration_ms: None,
        }),
    };
    HookResult {
        message: Some(message),
        outcome: HookOutcome::Success,
        ..processed
    }
}

/// The `command` and `statusMessage` fields of a progress message.
///
/// Maps to: CC `hooks.ts:2103-2108`: `command` is `getHookDisplayText(hook)`
/// ([`hook_display_text`]), the same text the hook's messages carry, which is
/// what `stopHooks.ts:240-251` matches a duration to its hook by.
pub(super) fn hook_progress_text(
    hook: &crate::schemas::hooks::RegisteredHook,
) -> (String, Option<String>) {
    let status_message = match hook {
        crate::schemas::hooks::RegisteredHook::Command(command) => {
            command.status_message().map(str::to_string)
        }
        // `'statusMessage' in hook && hook.statusMessage != null` (`:2106-2109`):
        // a callback hook has none.
        crate::schemas::hooks::RegisteredHook::Callback(_) => None,
        crate::schemas::hooks::RegisteredHook::Function(function) => {
            function.status_message.clone()
        }
    };
    (hook_display_text(hook), status_message)
}

/// `hook.type === 'prompt' && { promptText: hook.prompt }` (`hooks.ts:2104`).
pub(super) fn hook_prompt_text(hook: &crate::schemas::hooks::RegisteredHook) -> Option<String> {
    match hook {
        crate::schemas::hooks::RegisteredHook::Command(
            crate::schemas::hooks::HookCommand::Prompt(prompt),
        ) => Some(prompt.prompt.clone()),
        _ => None,
    }
}

fn attach_hook_execution_metadata(
    result: &mut HookResult,
    command: &str,
    start: Instant,
    exec_result: &super::CommandExecResult,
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
    async fn execute_notification_hooks_sends_official_input_shape() {
        let _trust = SessionTrustGuard::accepted();
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "Notification": [{
                "matcher": "elicitation_response",
                "hooks": [{
                    "type": "command",
                    "command": "cat",
                    "timeout": 5
                }]
            }]
        }))
        .unwrap();
        let config = registered_config(&config);

        execute_notification_hooks(
            &config,
            "Elicitation response for server \"docs\": accept",
            "elicitation_response",
            None,
            Vec::new(),
        )
        .await;

        let results = execute_event(
            &config,
            EventExecution {
                event: HookEvent::Notification,
                match_query: "elicitation_response",
                input: &serde_json::json!({
                    "hook_event_name": "Notification",
                    "message": "Elicitation response for server \"docs\": accept",
                    "title": null,
                    "notification_type": "elicitation_response",
                }),
                base_env: Vec::new(),
                executor: Executor::OutsideRepl,
                abort: None,
                progress: None,
                messages: None,
                tool_use_context: None,
                force_sync_execution: false,
            },
        )
        .await;
        let stdout = results[0].stdout.as_deref().unwrap_or_default();
        assert!(stdout.contains("\"hook_event_name\":\"Notification\""));
        assert!(stdout.contains("\"notification_type\":\"elicitation_response\""));
        assert!(stdout.contains("Elicitation response for server"));
    }

    /// One SessionStart('startup') batch of the given command hooks.
    async fn session_start_batch(hooks: serde_json::Value) -> Vec<AggregatedHookResult> {
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "SessionStart": [{"matcher": "startup", "hooks": hooks}]
        }))
        .unwrap();
        execute_session_start_hooks(
            &registered_config(&config),
            "startup",
            None,
            None,
            None,
            Vec::new(),
            None,
            false,
        )
        .await
        .yielded
    }

    /// What a batch yielded, one line per value.
    fn yielded_shape(results: &[AggregatedHookResult]) -> Vec<String> {
        results
            .iter()
            .map(|result| {
                if let Some(message) = &result.message {
                    return match &message.attachment {
                        Attachment::HookSuccess {
                            content,
                            hook_name,
                            exit_code,
                            command,
                            ..
                        } => format!("success {content:?} {hook_name} {exit_code:?} {command:?}"),
                        Attachment::HookNonBlockingError {
                            stderr,
                            stdout,
                            exit_code,
                            ..
                        } => format!("non_blocking_error {stderr:?} {stdout:?} {exit_code}"),
                        Attachment::HookCancelled { command, .. } => {
                            format!("cancelled {command:?}")
                        }
                        Attachment::HookBlockingError { blocking_error, .. } => {
                            format!("blocking_error_message {:?}", blocking_error.blocking_error)
                        }
                        Attachment::HookSystemMessage {
                            content, hook_name, ..
                        } => format!("system_message {content:?} {hook_name}"),
                        other => format!("message {}", other.wire_type()),
                    };
                }
                if result.prevent_continuation {
                    return format!("prevent_continuation {:?}", result.stop_reason);
                }
                if let Some(blocking_error) = &result.blocking_error {
                    return format!("blocking_error {:?}", blocking_error.blocking_error);
                }
                if let Some(contexts) = &result.additional_contexts {
                    return format!("additional_contexts {contexts:?}");
                }
                if let Some(behavior) = result.permission_behavior {
                    return format!("permission {behavior:?}");
                }
                format!("{result:?}")
            })
            .collect()
    }

    /// CC starts every matched hook at once (`:2143`), so a blocking hook does
    /// not keep the next one from running; the outer loop tests the text
    /// fields for JS truthiness (`:2769-2790`), so an empty `systemMessage`
    /// or `additionalContext` yields nothing and whitespace does.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn every_hook_runs_and_the_outer_loop_tests_truthiness_like_official() {
        let _trust = SessionTrustGuard::accepted();
        // A stopping hook does not stop the batch either (the old loop broke
        // on `prevent_continuation` and on blocking).
        let stopped = session_start_batch(serde_json::json!([
            {"type": "command", "command": "printf '%s' '{\"continue\":false,\"stopReason\":\"halt\"}'", "timeout": 5},
            {"type": "command", "command": "printf after", "timeout": 5}
        ]))
        .await;
        // The hooks yield as they finish (`:2743-2744`), so only the order of
        // one hook's own values is fixed.
        let stopped = yielded_shape(&stopped);
        assert_eq!(stopped.len(), 3, "{stopped:#?}");
        let position = |shape: &Vec<String>, prefix: &str| {
            shape
                .iter()
                .position(|value| value.starts_with(prefix))
                .unwrap_or_else(|| panic!("no {prefix} in {shape:#?}"))
        };
        let halted = position(&stopped, r#"prevent_continuation Some("halt")"#);
        assert!(
            stopped
                .get(halted + 1)
                .is_some_and(|value| value.starts_with(r#"success "" SessionStart:startup"#)),
            "{stopped:#?}"
        );
        position(&stopped, r#"success "after" SessionStart:startup"#);

        let results = session_start_batch(serde_json::json!([
            {"type": "command", "command": "exit 2", "timeout": 5},
            {
                "type": "command",
                "command": "printf '%s' '{\"systemMessage\":\"\",\"hookSpecificOutput\":{\"hookEventName\":\"SessionStart\",\"additionalContext\":\"\"}}'",
                "timeout": 5
            },
            {
                "type": "command",
                "command": "printf '%s' '{\"systemMessage\":\" \",\"hookSpecificOutput\":{\"hookEventName\":\"SessionStart\",\"additionalContext\":\" \"}}'",
                "timeout": 5
            }
        ]))
        .await;
        let shape = yielded_shape(&results);
        assert_eq!(shape.len(), 5, "{shape:#?}");
        position(&shape, r#"blocking_error "[exit 2]: No stderr output""#);
        assert_eq!(
            shape
                .iter()
                .filter(|value| value.starts_with(r#"success "" SessionStart:startup"#))
                .count(),
            2,
            "{shape:#?}"
        );
        // The whitespace hook's three values, in its own order.
        let system_message = position(&shape, r#"system_message " " SessionStart:startup"#);
        assert!(system_message >= 1, "{shape:#?}");
        assert!(
            shape[system_message - 1].starts_with(r#"success "" SessionStart:startup"#),
            "{shape:#?}"
        );
        assert_eq!(
            shape.get(system_message + 1).map(String::as_str),
            Some(r#"additional_contexts [" "]"#)
        );
    }

    #[tokio::test]
    async fn execute_session_start_hooks_sends_official_resume_input_shape() {
        let _trust = SessionTrustGuard::accepted();
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "SessionStart": [{
                "matcher": "resume",
                "hooks": [{"type": "command", "command": "cat", "timeout": 5}]
            }]
        }))
        .unwrap();
        let config = registered_config(&config);

        let results = execute_session_start_hooks(
            &config,
            "resume",
            Some("target-session"),
            Some("reviewer"),
            Some("claude-sonnet"),
            Vec::new(),
            None,
            false,
        )
        .await;

        // The `cat` hook echoes its input; the hook's one message carries it.
        assert_eq!(results.len(), 1);
        let stdout = match results[0]
            .message
            .as_ref()
            .map(|message| &message.attachment)
        {
            Some(Attachment::HookSuccess {
                stdout: Some(stdout),
                ..
            })
            | Some(Attachment::HookNonBlockingError { stdout, .. }) => stdout.clone(),
            other => panic!("unexpected hook message {other:?}"),
        };
        assert!(stdout.contains("\"hook_event_name\":\"SessionStart\""));
        assert!(stdout.contains("\"source\":\"resume\""));
        assert!(stdout.contains("\"session_id\":\"target-session\""));
        assert!(stdout.contains("\"agent_type\":\"reviewer\""));
        assert!(stdout.contains("\"model\":\"claude-sonnet\""));
    }

    #[tokio::test]
    async fn execute_session_end_hooks_sends_official_resume_reason() {
        let _trust = SessionTrustGuard::accepted();
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "SessionEnd": [{
                "matcher": "*",
                "hooks": [{"type": "command", "command": "cat", "timeout": 5}]
            }]
        }))
        .unwrap();
        let config = registered_config(&config);

        let results = execute_session_end_hooks(&config, "resume", Vec::new(), None).await;

        assert_eq!(results.len(), 1);
        let stdout = results[0].stdout.as_deref().unwrap_or_default();
        assert!(stdout.contains("\"hook_event_name\":\"SessionEnd\""));
        assert!(stdout.contains("\"reason\":\"resume\""));
        assert!(stdout.contains("\"session_id\":"));
    }

    /// CC's callers bound the whole SessionEnd run with
    /// `AbortSignal.timeout(getSessionEndHookTimeoutMs())`, combined with
    /// each hook's own timeout (`hooks.ts:3279-3283`): a hook whose own
    /// `timeout` is a minute is cancelled once the run's signal fires.
    #[tokio::test]
    async fn the_runs_signal_cancels_a_session_end_hook_with_a_longer_timeout() {
        let _trust = SessionTrustGuard::accepted();
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "SessionEnd": [{
                "matcher": "*",
                "hooks": [{"type": "command", "command": "sleep 5", "timeout": 60}]
            }]
        }))
        .unwrap();
        let config = registered_config(&config);
        let signal = crate::tool::AbortController::timeout(Duration::from_millis(100));

        let results = execute_session_end_hooks(&config, "clear", Vec::new(), Some(&signal)).await;

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].stderr.as_deref(), Some("Hook cancelled"));
    }

    /// The same signal reaches an SDK callback hook (`hooks.ts:3087-3100`),
    /// whose `sendRequest` rejects on it and answers `{}`
    /// (`structuredIO.ts:661-686`): a callback that has not answered by then
    /// is not waited for.
    #[tokio::test]
    async fn the_runs_signal_stops_waiting_for_a_session_end_callback() {
        let _trust = SessionTrustGuard::accepted();
        let late =
            crate::schemas::hooks::RegisteredHook::Callback(crate::schemas::hooks::HookCallback {
                callback: std::sync::Arc::new(|_input: serde_json::Value, _tool_use_id| {
                    Box::pin(async {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        serde_json::json!({"systemMessage": "late"})
                    })
                }),
                timeout: Some(60),
                internal: false,
            });
        let config: RegisteredHooks = [(
            HookEvent::SessionEnd.as_str().to_string(),
            vec![crate::schemas::hooks::RegisteredHookMatcher {
                matcher: None,
                hooks: vec![late],
                plugin_root: None,
                plugin_name: None,
                plugin_id: None,
            }],
        )]
        .into_iter()
        .collect();
        let signal = crate::tool::AbortController::timeout(Duration::from_millis(100));

        let results = execute_session_end_hooks(&config, "other", Vec::new(), Some(&signal)).await;

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].system_message, None);
    }

    /// `hooks.ts:3087`: `hook.timeout ? hook.timeout * 1000 : timeoutMs` —
    /// a callback's own timeout bounds it, and a zero one is falsy, so the
    /// budget does. The budget here is a minute and there is no signal.
    #[tokio::test]
    async fn a_session_end_callbacks_own_timeout_bounds_it_unless_zero() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _budget = crate::utils::test_env::EnvVarGuard::set(
            "CLAUDE_CODE_SESSIONEND_HOOKS_TIMEOUT_MS",
            "60000",
        );
        let _trust = SessionTrustGuard::accepted();
        let answering = |timeout: u64, after: Duration, message: &'static str| {
            crate::schemas::hooks::RegisteredHook::Callback(crate::schemas::hooks::HookCallback {
                callback: std::sync::Arc::new(move |_input: serde_json::Value, _tool_use_id| {
                    Box::pin(async move {
                        tokio::time::sleep(after).await;
                        serde_json::json!({ "systemMessage": message })
                    })
                }),
                timeout: Some(timeout),
                internal: false,
            })
        };
        let config: RegisteredHooks = [(
            HookEvent::SessionEnd.as_str().to_string(),
            vec![crate::schemas::hooks::RegisteredHookMatcher {
                matcher: None,
                hooks: vec![
                    answering(1, Duration::from_secs(5), "past its own second"),
                    answering(0, Duration::from_millis(100), "within the budget"),
                ],
                plugin_root: None,
                plugin_name: None,
                plugin_id: None,
            }],
        )]
        .into_iter()
        .collect();

        let results = execute_session_end_hooks(&config, "other", Vec::new(), None).await;

        assert_eq!(
            results
                .iter()
                .map(|result| result.system_message.as_deref())
                .collect::<Vec<_>>(),
            [None, Some("within the budget")]
        );
    }

    #[tokio::test]
    async fn execute_stop_failure_hooks_sends_official_input_shape() {
        let _trust = SessionTrustGuard::accepted();
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "StopFailure": [{
                "matcher": "*",
                "hooks": [{
                    "type": "command",
                    "command": "cat",
                    "timeout": 5
                }]
            }]
        }))
        .unwrap();
        let config = registered_config(&config);

        let results = execute_stop_failure_hooks(
            &config,
            "API boom",
            Some("details"),
            Some("partial assistant"),
            None,
            None,
            Vec::new(),
        )
        .await;

        assert_eq!(results.len(), 1);
        let stdout = results[0].stdout.as_deref().unwrap_or_default();
        assert!(stdout.contains("\"hook_event_name\":\"StopFailure\""));
        assert!(stdout.contains("\"error\":\"API boom\""));
        assert!(stdout.contains("\"error_details\":\"details\""));
        assert!(stdout.contains("\"last_assistant_message\":\"partial assistant\""));
    }

    /// What an SDK callback hook was handed: `(hook_event_name, tool_use_id)`.
    type CallbackLog = std::sync::Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>;

    /// `count` SDK callback hooks that record the arguments they receive.
    /// Maps to: CC `HookCallback.callback(hookInput, toolUseID, …)`
    /// (`hooks.ts:4864-4870`, `:3096-3101`).
    fn recording_callbacks(
        log: &CallbackLog,
        count: usize,
    ) -> Vec<crate::schemas::hooks::RegisteredHook> {
        (0..count)
            .map(|_| {
                let log = log.clone();
                crate::schemas::hooks::RegisteredHook::Callback(
                    crate::schemas::hooks::HookCallback {
                        callback: std::sync::Arc::new(
                            move |input: serde_json::Value, tool_use_id| {
                                let log = log.clone();
                                Box::pin(async move {
                                    let event = input
                                        .get("hook_event_name")
                                        .and_then(serde_json::Value::as_str)
                                        .unwrap_or_default()
                                        .to_string();
                                    log.lock()
                                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                                        .push((event, tool_use_id));
                                    serde_json::json!({})
                                })
                            },
                        ),
                        timeout: Some(5),
                        internal: false,
                    },
                )
            })
            .collect()
    }

    fn callback_config(
        events: &[(HookEvent, Option<&str>)],
        log: &CallbackLog,
        count: usize,
    ) -> RegisteredHooks {
        events
            .iter()
            .map(|(event, matcher)| {
                (
                    event.as_str().to_string(),
                    vec![crate::schemas::hooks::RegisteredHookMatcher {
                        matcher: matcher.map(str::to_string),
                        hooks: recording_callbacks(log, count),
                        plugin_root: None,
                        plugin_name: None,
                        plugin_id: None,
                    }],
                )
            })
            .collect()
    }

    fn logged(log: &CallbackLog) -> Vec<(String, Option<String>)> {
        log.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Maps to: CC `executeHookCallback({toolUseID, …})` (hooks.ts:4840-4856),
    /// which types `toolUseID: string` — NON-optional — and is reached only
    /// with a `randomUUID()`: `executeHooks` takes one as a required parameter
    /// (`:1965`) and every lifecycle builder supplies it (`:3690` Stop, `:3886`
    /// SessionStart, `:3916` Setup), while `executeHooksOutsideREPL` mints its
    /// own per callback hook (`:3095`) for Notification, StopFailure and
    /// SessionEnd. No CC path hands a hook `undefined`.
    ///
    /// Old shape: the shared `execute_event` passed `None` to
    /// `exec_callback_hook` (lifecycle.rs:233), and `execute_session_end_hooks`
    /// passed `None` in its own loop, so an SDK callback hook on any of these
    /// SIX events received `null`. A wrong value, not a hang — the callback ran
    /// and read a null id — so this fails on the `Some` assertion below.
    #[tokio::test]
    async fn every_lifecycle_event_hands_its_callback_hook_a_tool_use_id() {
        let _trust = SessionTrustGuard::accepted();
        let log: CallbackLog = Default::default();
        let config = callback_config(
            &[
                (HookEvent::Stop, None),
                (HookEvent::SessionStart, Some("resume")),
                (HookEvent::Setup, Some("init")),
                (HookEvent::StopFailure, Some("*")),
                (HookEvent::Notification, Some("*")),
                (HookEvent::SessionEnd, Some("*")),
            ],
            &log,
            1,
        );

        execute_stop_hooks(
            &config,
            Some("default"),
            false,
            None,
            Vec::new(),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await;
        execute_session_start_hooks(&config, "resume", None, None, None, Vec::new(), None, false)
            .await;
        execute_setup_hooks(&config, "init", Vec::new(), None, false).await;
        execute_stop_failure_hooks(&config, "API boom", None, None, None, None, Vec::new()).await;
        execute_notification_hooks(&config, "hello", "permission", None, Vec::new()).await;
        execute_session_end_hooks(&config, "clear", Vec::new(), None).await;

        let seen = logged(&log);
        assert_eq!(
            seen.iter()
                .map(|(event, _)| event.as_str())
                .collect::<Vec<_>>(),
            vec![
                "Stop",
                "SessionStart",
                "Setup",
                "StopFailure",
                "Notification",
                "SessionEnd",
            ],
            "each builder has to reach its callback hook, or the fixture is wrong"
        );
        for (event, tool_use_id) in seen {
            let tool_use_id = tool_use_id
                .unwrap_or_else(|| panic!("{event} handed its callback hook a null tool_use_id"));
            assert!(
                uuid::Uuid::parse_str(&tool_use_id).is_ok(),
                "{event} must supply CC's randomUUID(), got {tool_use_id:?}"
            );
        }
    }

    /// Maps to: the two executors' differing `toolUseID` SCOPE. `executeHooks`
    /// mints one per BATCH — the builder passes a single `randomUUID()`
    /// (`hooks.ts:3690`) that every hook in the batch and every progress
    /// message shares (`:2110-2111`, `:2154`) — while `executeHooksOutsideREPL`
    /// mints one per callback hook INSIDE its `matchingHooks.map` (`:3095`).
    #[tokio::test]
    async fn the_tool_use_id_is_shared_per_batch_only_in_the_execute_hooks_family() {
        let _trust = SessionTrustGuard::accepted();

        let stop_log: CallbackLog = Default::default();
        let stop_config = callback_config(&[(HookEvent::Stop, None)], &stop_log, 2);
        execute_stop_hooks(
            &stop_config,
            Some("default"),
            false,
            None,
            Vec::new(),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await;
        let stop_ids = logged(&stop_log)
            .into_iter()
            .map(|(_, tool_use_id)| tool_use_id)
            .collect::<Vec<_>>();
        assert_eq!(stop_ids.len(), 2);
        assert_eq!(
            stop_ids[0], stop_ids[1],
            "executeStopHooks passes ONE randomUUID() to executeHooks (hooks.ts:3690)"
        );

        let notification_log: CallbackLog = Default::default();
        let notification_config = callback_config(
            &[(HookEvent::Notification, Some("*"))],
            &notification_log,
            2,
        );
        execute_notification_hooks(
            &notification_config,
            "hello",
            "permission",
            None,
            Vec::new(),
        )
        .await;
        let notification_ids = logged(&notification_log)
            .into_iter()
            .map(|(_, tool_use_id)| tool_use_id)
            .collect::<Vec<_>>();
        assert_eq!(notification_ids.len(), 2);
        assert_ne!(
            notification_ids[0], notification_ids[1],
            "executeHooksOutsideREPL mints a fresh id per callback hook (hooks.ts:3095)"
        );
    }

    /// Maps to: CC `hooks.ts:2015-2017` (`executeHooks`) and `:3051-3053`
    /// (`executeHooksOutsideREPL`) — both bail on an already-aborted signal
    /// after matching, so NO hook runs.
    ///
    /// Old shape: `execute_event` had no abort check at all, so all five events
    /// ran their hooks under an aborted signal. Only the deleted
    /// `query/stop_hooks.rs` copy checked it, and only per iteration. Fails on
    /// the emptiness assertions, no hang.
    ///
    /// The signal reaches the loop only where CC has a parameter for it: Stop
    /// (`:3641`), SessionStart (`:3872`) and Setup (`:3904`). Notification
    /// (`:3570-3577`) and StopFailure (`:3594-3598`) take no signal in CC, so
    /// the second half drives the shared loop directly rather than inventing
    /// one for them.
    #[tokio::test]
    async fn an_aborted_signal_stops_every_lifecycle_family_before_any_hook_runs() {
        let _trust = SessionTrustGuard::accepted();
        let abort = crate::tool::AbortController::default();
        abort.abort();
        let log: CallbackLog = Default::default();
        let config = callback_config(
            &[
                (HookEvent::Stop, None),
                (HookEvent::SessionStart, Some("resume")),
                (HookEvent::Setup, Some("init")),
                (HookEvent::StopFailure, Some("*")),
                (HookEvent::Notification, Some("*")),
            ],
            &log,
            1,
        );

        assert!(
            execute_stop_hooks(
                &config,
                Some("default"),
                false,
                None,
                Vec::new(),
                Some(&abort),
                None,
                None,
                None,
                None,
                None
            )
            .await
            .is_empty()
        );
        assert!(
            execute_session_start_hooks(
                &config,
                "resume",
                None,
                None,
                None,
                Vec::new(),
                Some(&abort),
                false
            )
            .await
            .is_empty()
        );
        assert!(
            execute_setup_hooks(&config, "init", Vec::new(), Some(&abort), false)
                .await
                .is_empty()
        );

        for (event, match_query, input) in [
            (
                HookEvent::StopFailure,
                "boom",
                serde_json::json!({"hook_event_name": "StopFailure", "error": "boom"}),
            ),
            (
                HookEvent::Notification,
                "permission",
                serde_json::json!({
                    "hook_event_name": "Notification",
                    "message": "hello",
                    "notification_type": "permission",
                }),
            ),
        ] {
            assert!(
                execute_event(
                    &config,
                    EventExecution {
                        event,
                        match_query,
                        input: &input,
                        base_env: Vec::new(),
                        executor: Executor::OutsideRepl,
                        abort: Some(&abort),
                        progress: None,
                        messages: None,
                        tool_use_context: None,
                        force_sync_execution: false,
                    },
                )
                .await
                .is_empty()
            );
        }

        assert!(
            logged(&log).is_empty(),
            "an aborted signal must stop the loop before any hook runs"
        );
    }

    /// Maps to: CC `hooks.ts:2143` — every matched hook starts at once. The
    /// first hook waits for a word the second sends, so it hears it only if
    /// the second runs while it waits; run one after another, the first would
    /// sit out its timeout and settle with `{}` first. Once it hears, it
    /// aborts, as a user's Esc mid-Stop does: the executor still yields both,
    /// stopping early being the Stop consumer's (`query/stopHooks.ts:283-294`,
    /// in `query/stop_hooks.rs`).
    ///
    /// Old shape: the executor ran the hooks one after another and stopped at
    /// an abort.
    #[tokio::test]
    async fn the_hooks_of_a_batch_run_at_once_and_an_abort_stops_none_of_them() {
        let _trust = SessionTrustGuard::accepted();
        let abort = crate::tool::AbortController::default();
        let log: CallbackLog = Default::default();
        let mut hooks = recording_callbacks(&log, 2);
        let (sender, receiver) = async_channel::bounded::<()>(1);
        let heard = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let interrupting = abort.clone();
        let interrupting_log = log.clone();
        let heard_by_first = std::sync::Arc::clone(&heard);
        hooks[0] =
            crate::schemas::hooks::RegisteredHook::Callback(crate::schemas::hooks::HookCallback {
                callback: std::sync::Arc::new(move |_input, tool_use_id| {
                    let interrupting = interrupting.clone();
                    let interrupting_log = interrupting_log.clone();
                    let receiver = receiver.clone();
                    let heard = std::sync::Arc::clone(&heard_by_first);
                    Box::pin(async move {
                        interrupting_log
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .push(("Stop".to_string(), tool_use_id));
                        eprintln!("hook batch: the first hook waits for the second's word");
                        if receiver.recv().await.is_ok() {
                            heard.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                        interrupting.abort();
                        serde_json::json!({})
                    })
                }),
                timeout: Some(5),
                internal: false,
            });
        let speaking_log = log.clone();
        hooks[1] =
            crate::schemas::hooks::RegisteredHook::Callback(crate::schemas::hooks::HookCallback {
                callback: std::sync::Arc::new(move |_input, tool_use_id| {
                    let sender = sender.clone();
                    let speaking_log = speaking_log.clone();
                    Box::pin(async move {
                        speaking_log
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .push(("Stop".to_string(), tool_use_id));
                        let _ = sender.send(()).await;
                        serde_json::json!({})
                    })
                }),
                timeout: Some(5),
                internal: false,
            });
        let config: RegisteredHooks = std::collections::HashMap::from([(
            HookEvent::Stop.as_str().to_string(),
            vec![crate::schemas::hooks::RegisteredHookMatcher {
                matcher: None,
                hooks,
                plugin_root: None,
                plugin_name: None,
                plugin_id: None,
            }],
        )]);

        let results = execute_stop_hooks(
            &config,
            Some("default"),
            false,
            None,
            Vec::new(),
            Some(&abort),
            None,
            None,
            None,
            None,
            None,
        )
        .await;

        assert!(
            heard.load(std::sync::atomic::Ordering::SeqCst),
            "the second hook ran while the first waited"
        );
        assert!(abort.is_aborted());
        assert_eq!(results.len(), 2, "both hooks settle and are yielded");
        assert_eq!(logged(&log).len(), 2);
    }

    fn user_message(text: &str) -> crate::types::message::Message {
        crate::types::message::Message::User(crate::utils::messages::create_user_message_with_meta(
            text.to_string(),
            false,
        ))
    }

    fn function_hook(
        timeout_ms: u64,
        status_message: Option<&str>,
        callback: crate::utils::hooks::session_hooks::FunctionHookCallback,
    ) -> crate::utils::hooks::session_hooks::FunctionHook {
        crate::utils::hooks::session_hooks::FunctionHook {
            id: Some("function-hook-test".to_string()),
            timeout: Some(timeout_ms),
            callback,
            error_message: "Call the tool now.".to_string(),
            status_message: status_message.map(str::to_string),
        }
    }

    /// Maps to: CC `executeFunctionHook` (`:4757-4819`): true succeeds, false
    /// blocks, and the hook's own timeout or an abort while it runs cancels it
    /// — each result naming the hook.
    #[tokio::test]
    async fn execute_function_hook_outcomes_follow_the_callback_and_the_signal() {
        use crate::services::hooks::exec::execute_function_hook;
        let messages: std::sync::Arc<[crate::types::message::Message]> =
            vec![user_message("one")].into();
        let hour = 3_600_000;

        let passed = function_hook(
            hour,
            None,
            std::sync::Arc::new(|_| Box::pin(async { true })),
        );
        let result = execute_function_hook(&passed, &messages, hour, None).await;
        assert_eq!(result.outcome, HookOutcome::Success);
        assert!(matches!(
            result.hook,
            Some(crate::schemas::hooks::RegisteredHook::Function(_))
        ));

        let failed = function_hook(
            hour,
            None,
            std::sync::Arc::new(|_| Box::pin(async { false })),
        );
        let result = execute_function_hook(&failed, &messages, hour, None).await;
        assert_eq!(result.outcome, HookOutcome::Blocking);

        let never = function_hook(
            1,
            None,
            std::sync::Arc::new(|_| Box::pin(futures::future::pending::<bool>())),
        );
        let result = execute_function_hook(&never, &messages, hour, None).await;
        assert_eq!(result.outcome, HookOutcome::Cancelled);
        assert!(result.blocking_error.is_none());

        // Aborted once the executor is listening: only the listener can end
        // this run, the timeout being an hour away.
        let abort = crate::tool::AbortController::default();
        let aborting = function_hook(hour, None, {
            let abort = abort.clone();
            std::sync::Arc::new(move |_| {
                let abort = abort.clone();
                Box::pin(async move {
                    tokio::task::yield_now().await;
                    abort.abort();
                    futures::future::pending::<bool>().await
                })
            })
        });
        let result = execute_function_hook(&aborting, &messages, hour, Some(&abort)).await;
        assert_eq!(result.outcome, HookOutcome::Cancelled);

        // `:4763-4770`: an already-aborted signal never calls the hook.
        let called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let watched = function_hook(hour, None, {
            let called = called.clone();
            std::sync::Arc::new(move |_| {
                called.store(true, std::sync::atomic::Ordering::SeqCst);
                Box::pin(async { true })
            })
        });
        let result = execute_function_hook(&watched, &messages, hour, Some(&abort)).await;
        assert_eq!(result.outcome, HookOutcome::Cancelled);
        assert!(!called.load(std::sync::atomic::Ordering::SeqCst));
    }

    /// A callback hook that answers `answer`, after `wait` resolves.
    fn answering_callback<F>(
        timeout: Option<u64>,
        answer: serde_json::Value,
        wait: impl Fn() -> F + Send + Sync + 'static,
    ) -> crate::schemas::hooks::RegisteredHook
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        crate::schemas::hooks::RegisteredHook::Callback(crate::schemas::hooks::HookCallback {
            callback: std::sync::Arc::new(move |_input, _tool_use_id| {
                let wait = wait();
                let answer = answer.clone();
                Box::pin(async move {
                    wait.await;
                    answer
                })
            }),
            timeout,
            internal: false,
        })
    }

    fn event_config(
        event: HookEvent,
        hooks: Vec<crate::schemas::hooks::RegisteredHook>,
    ) -> RegisteredHooks {
        std::collections::HashMap::from([(
            event.as_str().to_string(),
            vec![crate::schemas::hooks::RegisteredHookMatcher {
                matcher: None,
                hooks,
                plugin_root: None,
                plugin_name: None,
                plugin_id: None,
            }],
        )])
    }

    /// Maps to: CC `hooks.ts:2465-2471` — a configured `async` command hook
    /// is backgrounded (`:995-1031`) and the in-REPL executor yields only
    /// `{ outcome: 'success', hook }` for it: no message, so no `hook_success`
    /// and nothing the outer loop (`:2744-2903`) turns into a value, and the
    /// REPL never counts it done. Its response arrives later through the
    /// async hook registry.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_backgrounded_async_hook_yields_no_message_in_the_repl_like_official() {
        use crate::utils::hooks::async_hook_registry::{
            clear_all_async_hooks, finalize_pending_async_hooks, get_pending_async_hooks,
        };
        let _lock = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _trust = SessionTrustGuard::accepted();
        let tmp = std::env::temp_dir().join(format!(
            "cometix-lifecycle-async-hook-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let _tmp = crate::utils::test_env::EnvVarGuard::set("CLAUDE_CODE_TMPDIR", &tmp);
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        clear_all_async_hooks();
        let config: HooksConfig = std::collections::HashMap::from([(
            "Stop".to_string(),
            vec![crate::services::hooks::HookConfigEntry {
                matcher: None,
                hooks: vec![crate::services::hooks::HookCommand::Command(
                    crate::services::hooks::BashCommandHook {
                        command: r#"sleep 1; echo '{"systemMessage":"done"}'"#.to_string(),
                        timeout: Some(5.0),
                        is_async: Some(true),
                        ..Default::default()
                    },
                )],
                plugin_root: None,
                plugin_name: None,
                plugin_id: None,
            }],
        )]);
        let progress = std::sync::Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));
        let sink: Box<HookProgressSink> = {
            let progress = progress.clone();
            Box::new(move |event: HookProgress| {
                progress
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(match event {
                        HookProgress::Started { .. } => "started",
                        HookProgress::Completed { .. } => "completed",
                        HookProgress::Finished { .. } => "finished",
                    });
                Box::pin(async { true }) as futures::future::BoxFuture<'static, bool>
            })
        };

        let batch = execute_stop_hooks(
            &registered_config(&config),
            Some("default"),
            false,
            None,
            Vec::new(),
            None,
            Some(&*sink),
            None,
            None,
            None,
            None,
        )
        .await;

        assert_eq!(batch.thrown, None);
        assert!(batch.is_empty(), "{:#?}", yielded_shape(&batch));
        assert_eq!(
            *progress
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
            ["started", "finished"]
        );
        let pending = get_pending_async_hooks();
        assert_eq!(pending.len(), 1, "the hook went to the background");
        assert_eq!(pending[0].hook_event, "Stop");

        finalize_pending_async_hooks().await;
        assert!(get_pending_async_hooks().is_empty());
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Maps to: CC `hooks.ts:2698-2729` — a command hook whose JSON names
    /// another event fails with the message `processHookJSONOutput` throws
    /// (`:582-590`), its "Full stdout" being the output `parseHookOutput`
    /// produced: `jsonParse` takes `1e400` (Infinity, which
    /// `JSON.stringify` writes `null`) where a strict parser refuses it, so
    /// the output is printed rather than an empty string. The expected text
    /// is Node's.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_command_hooks_full_stdout_is_its_js_parsed_output_like_official() {
        let _trust = SessionTrustGuard::accepted();
        let results = session_start_batch(serde_json::json!([{
            "type": "command",
            "command": r#"printf '%s' '{"hookSpecificOutput":{"hookEventName":"PostToolUse","additionalContext":"x","updatedMCPToolOutput":1e400}}'"#,
            "timeout": 5
        }]))
        .await;

        assert_eq!(results.len(), 1, "{:#?}", yielded_shape(&results));
        let Some(Attachment::HookNonBlockingError {
            stderr,
            stdout,
            exit_code,
            ..
        }) = results[0]
            .message
            .as_ref()
            .map(|message| &message.attachment)
        else {
            panic!("{:#?}", yielded_shape(&results));
        };
        assert_eq!(
            stderr,
            "Failed to run: Hook returned incorrect event name: expected 'SessionStart' but got 'PostToolUse'. Full stdout: {\n  \"hookSpecificOutput\": {\n    \"hookEventName\": \"PostToolUse\",\n    \"additionalContext\": \"x\",\n    \"updatedMCPToolOutput\": null\n  }\n}"
        );
        assert_eq!(stdout, "");
        assert_eq!(*exit_code, 1);
    }

    /// Maps to: CC `executeHookCallback` (`hooks.ts:4871-4890`), whose
    /// `processHookJSONOutput` throws on an answer naming another event
    /// (`:582-590`) with no try around it (`:2147-2161`): the in-REPL batch
    /// throws as that hook settles, what the hooks that settled before it
    /// yielded stands (`utils/generators.ts:56-57`), and the progress ends
    /// once (E2). The second hook answers only once the first has been
    /// counted done. Outside the REPL the answer is not processed that way
    /// (`:3087-3130`), so nothing throws.
    #[tokio::test]
    async fn a_callback_naming_another_event_throws_out_of_the_in_repl_batch_like_official() {
        let _trust = SessionTrustGuard::accepted();
        let (settled_tx, settled_rx) = async_channel::unbounded::<()>();
        let config = event_config(
            HookEvent::Stop,
            vec![
                answering_callback(
                    Some(5),
                    serde_json::json!({"systemMessage": "first"}),
                    || async {},
                ),
                answering_callback(
                    Some(5),
                    serde_json::json!({"hookSpecificOutput": {"hookEventName": "PreToolUse"}}),
                    move || {
                        let settled_rx = settled_rx.clone();
                        async move {
                            let _ = settled_rx.recv().await;
                        }
                    },
                ),
            ],
        );
        let progress = std::sync::Arc::new(std::sync::Mutex::new(Vec::<HookProgress>::new()));
        let sink: Box<HookProgressSink> = {
            let progress = progress.clone();
            Box::new(move |event: HookProgress| {
                if matches!(event, HookProgress::Completed { .. }) {
                    let _ = settled_tx.try_send(());
                }
                progress
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(event);
                Box::pin(async { true }) as futures::future::BoxFuture<'static, bool>
            })
        };

        let batch = execute_stop_hooks(
            &config,
            Some("default"),
            false,
            None,
            Vec::new(),
            None,
            Some(&*sink),
            None,
            None,
            None,
            None,
        )
        .await;

        assert_eq!(
            batch.thrown.as_deref(),
            Some(
                "Hook returned incorrect event name: expected 'Stop' but got 'PreToolUse'. Full stdout: {\n  \"hookSpecificOutput\": {\n    \"hookEventName\": \"PreToolUse\"\n  }\n}"
            )
        );
        assert_eq!(
            yielded_shape(&batch),
            [
                r#"success "" Stop:Callback None Some("callback")"#,
                r#"system_message "first" Stop"#,
            ]
        );
        let progress = progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let kinds = progress
            .iter()
            .map(|event| match event {
                HookProgress::Started { .. } => "started",
                HookProgress::Completed { .. } => "completed",
                HookProgress::Finished { .. } => "finished",
            })
            .collect::<Vec<_>>();
        assert_eq!(kinds, ["started", "started", "completed", "finished"]);

        let config = event_config(
            HookEvent::Notification,
            vec![answering_callback(
                Some(5),
                serde_json::json!({"hookSpecificOutput": {"hookEventName": "PreToolUse"}}),
                || async {},
            )],
        );
        let batch = execute_event(
            &config,
            EventExecution {
                event: HookEvent::Notification,
                match_query: "permission",
                input: &serde_json::json!({
                    "hook_event_name": "Notification",
                    "message": "hello",
                    "notification_type": "permission",
                }),
                base_env: Vec::new(),
                executor: Executor::OutsideRepl,
                abort: None,
                progress: None,
                messages: None,
                tool_use_context: None,
                force_sync_execution: false,
            },
        )
        .await;
        assert_eq!(batch.thrown, None);
        assert_eq!(batch.len(), 1);
    }

    /// Maps to: CC `hooks.ts:2147-2161` with `structuredIO.ts:661-686`: a
    /// callback hook runs under the batch's signal combined with its own
    /// timeout (or the executor's), and the SDK callback answers `{}` once
    /// that fires. Aborted while the hooks run, the batch ends as each hook
    /// settles — the command hook cancelled, the callback with `{}` — not
    /// when either would have answered (each would say `late`); not
    /// aborted, a callback's `timeout: 1` settles it with `{}`.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn an_unanswered_callback_settles_empty_on_abort_or_its_own_timeout_like_official() {
        let _trust = SessionTrustGuard::accepted();
        let late = || async {
            tokio::time::sleep(Duration::from_secs(30)).await;
        };
        let (called_tx, called_rx) = async_channel::unbounded::<()>();
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "Stop": [{
                "matcher": "*",
                "hooks": [{"type": "command", "command": "sleep 30; printf late", "timeout": 60}]
            }]
        }))
        .unwrap();
        let mut config = registered_config(&config);
        config.get_mut("Stop").unwrap()[0]
            .hooks
            .push(answering_callback(
                Some(60),
                serde_json::json!({"systemMessage": "late"}),
                move || {
                    let called_tx = called_tx.clone();
                    async move {
                        let _ = called_tx.try_send(());
                        tokio::time::sleep(Duration::from_secs(30)).await;
                    }
                },
            ));
        let abort = crate::tool::AbortController::default();

        let run = execute_stop_hooks(
            &config,
            Some("default"),
            false,
            None,
            Vec::new(),
            Some(&abort),
            None,
            None,
            None,
            None,
            None,
        );
        // The user interrupts once the hooks are running.
        let interrupt = async {
            called_rx.recv().await.expect("the callback was called");
            abort.abort();
        };
        let (batch, ()) = tokio::join!(run, interrupt);

        assert_eq!(batch.thrown, None);
        let mut shape = yielded_shape(&batch);
        shape.sort();
        assert_eq!(
            shape,
            [
                r#"cancelled Some("sleep 30; printf late")"#,
                r#"success "" Stop:Callback None Some("callback")"#,
            ]
        );

        let config = event_config(
            HookEvent::Stop,
            vec![answering_callback(
                Some(1),
                serde_json::json!({"systemMessage": "late"}),
                late,
            )],
        );
        let batch = execute_stop_hooks(
            &config,
            Some("default"),
            false,
            None,
            Vec::new(),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await;
        assert_eq!(
            yielded_shape(&batch),
            [r#"success "" Stop:Callback None Some("callback")"#]
        );
    }
}
