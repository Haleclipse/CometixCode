//! Lifecycle hook execution: Stop, Notification, SessionStart, SessionEnd, Setup.
//! Maps to: CC utils/hooks.ts:3570-3922.
//!
//! CC splits these five builders across its TWO executors, and the split is
//! what [`Executor`] records: Stop (`:3688`), SessionStart (`:3884`) and Setup
//! (`:3914`) end in `yield* executeHooks({…})`, while Notification (`:3587`),
//! StopFailure (`:3621`) and SessionEnd (`:4119`) `await
//! executeHooksOutsideREPL({…})`. Both mint the `toolUseID` a callback hook
//! receives; neither can hand it `undefined`.

use super::exec::{exec_command_hook, get_session_end_hook_timeout_ms};
use super::matching::get_matching_hooks;
use super::parsing::{
    HookJsonOutput, ParsedHookOutput, parse_hook_output, process_hook_json_output,
};
use super::{
    AggregatedHookResult, CommandExecResult, HookBlockingError, HookContext, HookEvent,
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
/// PULLS an `AsyncGenerator`; this executor returns `Vec<HookResult>`, so the
/// same notifications are PUSHED through a sink the caller supplies.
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
enum Executor<'a> {
    /// CC `executeHooks` (hooks.ts:1955-2116): ONE `toolUseID: randomUUID()`
    /// per batch, minted by the builder — Stop (`:3690`), SessionStart
    /// (`:3886`), Setup (`:3916`) — and shared by every hook in the batch, by
    /// its progress messages (`:2110-2111`) and by the messages it yields.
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
struct EventExecution<'a> {
    event: HookEvent,
    match_query: &'a str,
    input: &'a serde_json::Value,
    base_env: Vec<(String, String)>,
    executor: Executor<'a>,
    /// CC `signal?: AbortSignal`. Only the three builders CC gives one can
    /// supply it: Stop (`:3641`), SessionStart (`:3872`), Setup (`:3904`).
    /// `executeNotificationHooks` (`:3570-3577`) and `executeStopFailureHooks`
    /// (`:3594-3598`) have no signal parameter at all, so they pass `None` —
    /// CC's `undefined`.
    abort: Option<&'a crate::tool::AbortController>,
    /// `None` for every builder whose port-side caller collects results instead
    /// of streaming rows. CC yields progress for the whole `executeHooks`
    /// family, so SessionStart/Setup passing `None` is a consumer-side seam,
    /// not a claim that CC is silent there; Stop is the one lifecycle event
    /// with a live consumer (the REPL spinner).
    progress: Option<&'a HookProgressSink>,
    /// CC `messages?: Message[]`, which only `executeStopHooks` passes
    /// (`:3694`); a function hook needs it (`:2165-2179`).
    messages: Option<&'a std::sync::Arc<[crate::types::message::Message]>>,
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
) -> Vec<AggregatedHookResult> {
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
) -> Vec<AggregatedHookResult> {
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
) -> Vec<AggregatedHookResult> {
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
        },
    )
    .await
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
                let run = super::exec::exec_callback_hook(
                    callback,
                    input_str,
                    Some(uuid::Uuid::new_v4().to_string()),
                );
                // `:3087-3100`: the callback runs under the run's signal
                // combined with its own timeout, or the budget. The SDK's
                // callback answers `{}` once that fires (`structuredIO.ts:
                // 661-686`, after `sendRequest`'s rejection, `:483-506`).
                // Deviation: CC also tells the host with a
                // `control_cancel_request`; the port's callback takes no
                // signal, so its request is dropped unanswered.
                // `hook.timeout ? hook.timeout * 1000 : timeoutMs`: a zero
                // timeout is falsy, the budget then.
                let timeout = callback
                    .timeout
                    .filter(|&seconds| seconds > 0)
                    .map_or(get_session_end_hook_timeout_ms(), |seconds| {
                        seconds.saturating_mul(1000)
                    });
                let stopped =
                    super::exec::combined_signal_fires(signal, Duration::from_millis(timeout));
                let json =
                    match futures::future::select(std::pin::pin!(run), std::pin::pin!(stopped))
                        .await
                    {
                        futures::future::Either::Left((json, _)) => json,
                        futures::future::Either::Right(_) => Default::default(),
                    };
                (process_hook_json_output(&json, "callback"), None)
            }
            crate::schemas::hooks::RegisteredHook::Command(command) => {
                // Every CC caller passes `timeoutMs: getSessionEndHookTimeoutMs()`,
                // and the run's `signal` over it (`createCombinedAbortSignal`,
                // `hooks.ts:3279-3283`): whichever ends first cancels the hook.
                let timeout = command.timeout_ms(get_session_end_hook_timeout_ms());
                let start = Instant::now();
                let exec_result = exec_command_hook(
                    &command.command,
                    input_str,
                    Duration::from_millis(timeout),
                    base_env.clone(),
                    hook.plugin_root.as_deref(),
                    hook.plugin_id.as_deref(),
                    signal,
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
async fn execute_event(config: &RegisteredHooks, execution: EventExecution<'_>) -> Vec<HookResult> {
    let EventExecution {
        event,
        match_query,
        input,
        base_env,
        executor,
        abort,
        progress,
        messages,
    } = execution;

    // Maps to: CC `hooks.ts:1978-1999` / `:3016-3036`. SessionStart, Setup,
    // Stop, StopFailure and Notification all reach `execCommandHook` through
    // this one loop, and none of them was gated before — an enterprise
    // `disableAllHooks` still ran every one of them.
    if crate::services::hooks::should_skip_hook_execution(event, match_query) {
        return Vec::new();
    }
    let matched = get_matching_hooks(config, event, match_query, None);
    if matched.is_empty() {
        return Vec::new();
    }

    // Maps to: CC `hooks.ts:2015-2017` and `:3051-3053` — both executors bail
    // AFTER matching when the signal is already aborted.
    if abort.is_some_and(crate::tool::AbortController::is_aborted) {
        return Vec::new();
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
                status_message,
                total,
            })
            .await;
            if !delivered {
                return Vec::new();
            }
        }
    }

    let input_str = input.to_string();
    let mut results = Vec::new();
    for hook in &matched {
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
                        stderr: Some(super::exec::FUNCTION_HOOK_OUTSIDE_REPL_OUTPUT.to_string()),
                        ..Default::default()
                    }
                }
            },
            crate::schemas::hooks::RegisteredHook::Callback(callback) => match executor {
                Executor::InRepl { tool_use_id, .. } => {
                    let json = super::exec::exec_callback_hook(
                        callback,
                        &input_str,
                        Some(tool_use_id.to_string()),
                    )
                    .await;
                    in_repl_callback_hook_result(event, tool_use_id, &json)
                }
                Executor::OutsideRepl => {
                    let json = super::exec::exec_callback_hook(
                        callback,
                        &input_str,
                        Some(uuid::Uuid::new_v4().to_string()),
                    )
                    .await;
                    process_hook_json_output(&json, "callback")
                }
            },
            crate::schemas::hooks::RegisteredHook::Command(command) => {
                let timeout = command.timeout_ms(TOOL_HOOK_EXECUTION_TIMEOUT_MS);
                let start = Instant::now();
                // CC combines `signal` with the per-hook timeout and passes it
                // to `execCommandHook` (`:2196`, `:2453`), so an abort kills a
                // running hook, which reports as `cancelled` (`:2473-2497`).
                let exec_result = exec_command_hook(
                    &command.command,
                    &input_str,
                    Duration::from_millis(timeout),
                    base_env.clone(),
                    hook.plugin_root.as_deref(),
                    hook.plugin_id.as_deref(),
                    abort,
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
        };

        // The outer loop's `matchingHooks.find(m => m.hook === result.hook)
        // ?.hookSource` (`:2865`).
        result.hook_source = hook.hook_source.clone();
        // No early stop on a blocking or stopping result: CC starts every
        // matched hook at once (`:2143`) and yields every result.
        //
        // The REPL counts a hook done when its attachment arrives
        // (`REPL.tsx:5517-5528`). A function hook yields one only when it
        // could not run (`:2165-2179`): its success, block and cancellation
        // carry none (`:4792-4819`).
        let counted_done = !matches!(
            hook.hook,
            crate::schemas::hooks::RegisteredHook::Function(_)
        ) || result.message.is_some();
        results.push(result);

        if let Some(progress) = progress.filter(|_| counted_done) {
            let delivered = progress(HookProgress::Completed {
                tool_use_id: batch_tool_use_id.clone(),
                hook_event: event.as_str().to_string(),
            })
            .await;
            if !delivered {
                return results;
            }
        }

        // CC's consumer checks the signal at the end of every iteration of its
        // `for await (const result of generator)` loop (`stopHooks.ts:283`).
        // CC's own hooks are already in flight by then (`:2143` maps them all
        // at once) and get killed through their combined signal; this loop is
        // sequential, so the same interrupt lands as "run no further hooks".
        if abort.is_some_and(crate::tool::AbortController::is_aborted) {
            break;
        }
    }

    if let Some(progress) = progress {
        progress(HookProgress::Finished {
            tool_use_id: batch_tool_use_id,
        })
        .await;
    }

    results
}

/// Maps to: CC `executeHooks` (`hooks.ts:1952-2930`) for the in-REPL family:
/// [`execute_event`] runs the batch, and this is the loop that turns each
/// settled hook into the values the generator yields (`:2744-2903`), in its
/// order. The session hooks' `onHookSuccess` callback (`:2905-2927`) needs the
/// app state of a `toolUseContext`, which the SessionStart and Setup builders
/// do not pass (`:3884-3891`, `:3914-3921`), so it never runs for them. Stop
/// and SubagentStop do pass one (`:3688-3696`), so CC runs it there — that is
/// what removes a skill's `once: true` hook after its first success
/// (`registerSkillHooks.ts:35-51`). Seam: not ported, so such a Stop hook runs
/// every turn (hook executor series).
async fn execute_hooks(
    config: &RegisteredHooks,
    execution: EventExecution<'_>,
) -> Vec<AggregatedHookResult> {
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
    for result in execute_event(config, execution).await {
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
    yielded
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
/// a truthy `statusMessage`, else the command; `'callback'` for a callback,
/// `'function'` for a function hook.
fn hook_display_text(hook: &crate::schemas::hooks::RegisteredHook) -> String {
    match hook {
        crate::schemas::hooks::RegisteredHook::Command(command) => command
            .status
            .clone()
            .filter(|status| !status.is_empty())
            .unwrap_or_else(|| command.command.clone()),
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
fn is_truthy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => false,
        serde_json::Value::Bool(value) => *value,
        serde_json::Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        serde_json::Value::String(text) => !text.is_empty(),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => true,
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
/// messages (`query/stopHooks.ts:217-255`).
fn in_repl_command_hook_result(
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
            // `processHookJSONOutput` throws on a mismatched event name
            // (`:582-590`), which the branch's catch turns into a
            // non-blocking error (`:2698-2729`).
            if let Some(got) = json.hook_specific_output.as_ref().and_then(|specific| {
                let got = specific.hook_event_name.as_deref().unwrap_or("undefined");
                (got != hook_event).then(|| got.to_string())
            }) {
                let full_stdout =
                    serde_json::from_str::<serde_json::Value>(exec_result.stdout.js_trim())
                        .ok()
                        .and_then(|value| {
                            crate::utils::zod::safe_parse(
                                crate::types::hooks::hook_json_output_schema(),
                                &value,
                            )
                            .ok()
                        })
                        .map(|validated| {
                            crate::utils::slow_operations::json_stringify(&validated, 2)
                        })
                        .unwrap_or_default();
                result.outcome = HookOutcome::NonBlockingError;
                result.message = Some(non_blocking_error(
                    format!(
                        "Failed to run: Hook returned incorrect event name: expected '{hook_event}' but got '{got}'. Full stdout: {full_stdout}"
                    ),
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
/// stdout/stderr/exit code. Seam: CC lets a mismatched event name throw out of
/// the whole batch; the port applies the fields as before.
fn in_repl_callback_hook_result(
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
fn hook_progress_text(hook: &crate::schemas::hooks::RegisteredHook) -> (String, Option<String>) {
    let status_message = match hook {
        crate::schemas::hooks::RegisteredHook::Command(command) => command.status.clone(),
        // `'statusMessage' in hook && hook.statusMessage != null` (`:2106-2109`):
        // a callback hook has none.
        crate::schemas::hooks::RegisteredHook::Callback(_) => None,
        crate::schemas::hooks::RegisteredHook::Function(function) => {
            function.status_message.clone()
        }
    };
    (hook_display_text(hook), status_message)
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
    async fn subagent_stop_matches_official_event_selection() {
        // CC hooks.ts:3653-3696 selects SubagentStop and matches agentType.
        let _trust = SessionTrustGuard::accepted();
        let log: CallbackLog = Default::default();
        let config = callback_config(
            &[
                (HookEvent::Stop, None),
                (HookEvent::SubagentStop, Some("verifier")),
            ],
            &log,
            1,
        );
        execute_stop_hooks(
            &config,
            None,
            false,
            None,
            Vec::new(),
            None,
            None,
            Some("hook-agent-test"),
            None,
            Some("verifier"),
        )
        .await;
        let seen = logged(&log);
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, "SubagentStop");
    }

    #[tokio::test]
    async fn execute_notification_hooks_sends_official_input_shape() {
        let _trust = SessionTrustGuard::accepted();
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "Notification": [{
                "matcher": "elicitation_response",
                "hooks": [{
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
        )
        .await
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

    /// Maps to: CC `executeHooks`' command branch (`hooks.ts:2446-2729`),
    /// one hook at a time: plain text by exit code, the empty output, an
    /// async response, the display text a status message replaces, and
    /// valid JSON (its `hook_success` with empty content and the outer
    /// loop's `hook_system_message` named `SessionStart:startup`).
    #[cfg(not(windows))]
    #[tokio::test]
    async fn command_hook_results_match_official_execute_hooks() {
        let _trust = SessionTrustGuard::accepted();
        let cases: Vec<(serde_json::Value, Vec<&str>)> = vec![
            (
                serde_json::json!({"command": "printf '  plain \\n'", "timeout": 5}),
                vec![
                    r#"success "plain" SessionStart:startup Some(0) Some("printf '  plain \\n'")"#,
                ],
            ),
            (
                serde_json::json!({"command": "true", "timeout": 5}),
                vec![r#"success "" SessionStart:startup Some(0) Some("true")"#],
            ),
            (
                serde_json::json!({"command": "printf 'nope\\n' >&2; exit 2", "timeout": 5}),
                vec![r#"blocking_error "[printf 'nope\\n' >&2; exit 2]: nope\n""#],
            ),
            (
                serde_json::json!({"command": "exit 2", "timeout": 5}),
                vec![r#"blocking_error "[exit 2]: No stderr output""#],
            ),
            (
                serde_json::json!({"command": "printf out; printf ' bad \\n' >&2; exit 1", "timeout": 5}),
                vec![r#"non_blocking_error "Failed with non-blocking status code: bad" "out" 1"#],
            ),
            (
                serde_json::json!({"command": "exit 3", "timeout": 5}),
                vec![
                    r#"non_blocking_error "Failed with non-blocking status code: No stderr output" "" 3"#,
                ],
            ),
            (
                serde_json::json!({"command": "printf '%s' '{\"async\":true}'", "timeout": 5}),
                vec![],
            ),
            // JSON output is a success whatever the exit code, 2 included
            // (`:2543-2614`): only plain text follows the exit-code rules.
            (
                serde_json::json!({"command": "printf '{}'; exit 1", "timeout": 5}),
                vec![r#"success "" SessionStart:startup Some(1) Some("printf '{}'; exit 1")"#],
            ),
            (
                serde_json::json!({"command": "printf '{}'; exit 2", "timeout": 5}),
                vec![r#"success "" SessionStart:startup Some(2) Some("printf '{}'; exit 2")"#],
            ),
            (
                serde_json::json!({"command": "true", "statusMessage": "Checking", "timeout": 5}),
                vec![r#"success "" SessionStart:startup Some(0) Some("Checking")"#],
            ),
            (
                serde_json::json!({
                    "command": "printf '%s' '{\"systemMessage\":\"note\"}'",
                    "statusMessage": "Noting",
                    "timeout": 5
                }),
                vec![
                    r#"success "" SessionStart:startup Some(0) Some("Noting")"#,
                    r#"system_message "note" SessionStart:startup"#,
                ],
            ),
            (
                serde_json::json!({
                    "command": "printf '%s' '{\"decision\":\"block\",\"reason\":\"stop here\"}'",
                    "statusMessage": "Guard",
                    "timeout": 5
                }),
                vec![
                    r#"blocking_error "stop here""#,
                    r#"blocking_error_message "stop here""#,
                    "permission Deny",
                ],
            ),
        ];
        for (hook, expected) in cases {
            let results = session_start_batch(serde_json::json!([hook.clone()])).await;
            assert_eq!(yielded_shape(&results), expected, "hook {hook}");
        }
    }

    /// The two JSON failures CC reports as `hook_non_blocking_error` with
    /// exit code 1: output that fails the schema (`:2504-2530`), and output
    /// for another event, which `processHookJSONOutput` throws on (`:582-590`)
    /// before applying any field, caught at `:2698-2729`.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn json_failures_are_non_blocking_errors_like_official() {
        let _trust = SessionTrustGuard::accepted();
        let invalid = session_start_batch(serde_json::json!([{
            "command": "printf '%s' '{\"continue\":\"no\"}'",
            "timeout": 5
        }]))
        .await;
        assert!(
            matches!(
                invalid.as_slice(),
                [AggregatedHookResult { message: Some(message), .. }] if matches!(
                    &message.attachment,
                    Attachment::HookNonBlockingError { stderr, stdout, exit_code: 1, .. }
                        if stderr.starts_with("JSON validation failed: Hook JSON output validation failed:")
                            && stdout == r#"{"continue":"no"}"#
                )
            ),
            "{invalid:?}"
        );

        // Keys out of schema order plus one the schema does not know: CC
        // prints the zod-validated object, in schema order and stripped
        // (Node and Bun agree), not the hook's own text.
        let mismatched = session_start_batch(serde_json::json!([{
            "command": "printf '%s' '{\"hookSpecificOutput\":{\"additionalContext\":\"leaked\",\"hookEventName\":\"UserPromptSubmit\",\"extra\":1},\"systemMessage\":\"s\",\"continue\":true}'",
            "timeout": 5
        }]))
        .await;
        assert!(
            matches!(
                mismatched.as_slice(),
                [AggregatedHookResult { message: Some(message), .. }] if matches!(
                    &message.attachment,
                    Attachment::HookNonBlockingError { stderr, stdout, exit_code: 1, .. }
                        if stderr == "Failed to run: Hook returned incorrect event name: expected 'SessionStart' but got 'UserPromptSubmit'. Full stdout: {\n  \"continue\": true,\n  \"systemMessage\": \"s\",\n  \"hookSpecificOutput\": {\n    \"hookEventName\": \"UserPromptSubmit\",\n    \"additionalContext\": \"leaked\"\n  }\n}"
                            && stdout.is_empty()
                )
            ),
            "{mismatched:?}"
        );
    }

    /// `:2473-2497`: a hook its timeout kills is `hook_cancelled`.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_timed_out_hook_is_cancelled_like_official() {
        let _trust = SessionTrustGuard::accepted();
        let results = session_start_batch(serde_json::json!([{
            "command": "sleep 30",
            "statusMessage": "Waiting",
            "timeout": 0.1
        }]))
        .await;
        assert_eq!(yielded_shape(&results), [r#"cancelled Some("Waiting")"#]);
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
            {"command": "printf '%s' '{\"continue\":false,\"stopReason\":\"halt\"}'", "timeout": 5},
            {"command": "printf after", "timeout": 5}
        ]))
        .await;
        let stopped = yielded_shape(&stopped);
        assert_eq!(stopped.len(), 3, "{stopped:#?}");
        assert_eq!(stopped[0], r#"prevent_continuation Some("halt")"#);
        assert!(
            stopped[1].starts_with(r#"success "" SessionStart:startup"#),
            "{stopped:#?}"
        );
        assert!(
            stopped[2].starts_with(r#"success "after" SessionStart:startup"#),
            "{stopped:#?}"
        );

        let results = session_start_batch(serde_json::json!([
            {"command": "exit 2", "timeout": 5},
            {
                "command": "printf '%s' '{\"systemMessage\":\"\",\"hookSpecificOutput\":{\"hookEventName\":\"SessionStart\",\"additionalContext\":\"\"}}'",
                "timeout": 5
            },
            {
                "command": "printf '%s' '{\"systemMessage\":\" \",\"hookSpecificOutput\":{\"hookEventName\":\"SessionStart\",\"additionalContext\":\" \"}}'",
                "timeout": 5
            }
        ]))
        .await;
        let shape = yielded_shape(&results);
        assert_eq!(shape.len(), 5, "{shape:#?}");
        assert_eq!(shape[0], r#"blocking_error "[exit 2]: No stderr output""#);
        assert!(
            shape[1].starts_with(r#"success "" SessionStart:startup"#),
            "{shape:#?}"
        );
        assert!(
            shape[2].starts_with(r#"success "" SessionStart:startup"#),
            "{shape:#?}"
        );
        assert_eq!(shape[3], r#"system_message " " SessionStart:startup"#);
        assert_eq!(shape[4], r#"additional_contexts [" "]"#);
    }

    /// `executeHookCallback` (`:4840-4895`) names a callback's message
    /// `${hookEvent}:Callback` with command `callback`, and the outer loop
    /// accumulates permission behavior across the batch, deny over allow
    /// (`:2820-2866`).
    #[tokio::test]
    async fn callback_results_and_permission_precedence_match_official() {
        let _trust = SessionTrustGuard::accepted();
        let callback = |output: serde_json::Value| {
            crate::schemas::hooks::RegisteredHook::Callback(crate::schemas::hooks::HookCallback {
                callback: std::sync::Arc::new(move |_input: serde_json::Value, _tool_use_id| {
                    let output = output.clone();
                    Box::pin(async move { output })
                }),
                timeout: Some(5),
            })
        };
        let config: RegisteredHooks = [(
            HookEvent::SessionStart.as_str().to_string(),
            vec![crate::schemas::hooks::RegisteredHookMatcher {
                matcher: Some("startup".to_string()),
                hooks: vec![
                    callback(serde_json::json!({"decision": "approve"})),
                    callback(serde_json::json!({"decision": "block", "reason": "no"})),
                    callback(serde_json::json!({"decision": "approve"})),
                ],
                plugin_root: None,
                plugin_name: None,
                plugin_id: None,
            }],
        )]
        .into_iter()
        .collect();

        let results =
            execute_session_start_hooks(&config, "startup", None, None, None, Vec::new(), None)
                .await;

        assert_eq!(
            yielded_shape(&results),
            [
                r#"success "" SessionStart:Callback None Some("callback")"#,
                "permission Allow",
                r#"blocking_error "no""#,
                r#"blocking_error_message "no""#,
                "permission Deny",
                r#"success "" SessionStart:Callback None Some("callback")"#,
                "permission Deny",
            ]
        );
    }

    #[tokio::test]
    async fn execute_session_start_hooks_sends_official_resume_input_shape() {
        let _trust = SessionTrustGuard::accepted();
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "SessionStart": [{
                "matcher": "resume",
                "hooks": [{"command": "cat", "timeout": 5}]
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
                "hooks": [{"command": "cat", "timeout": 5}]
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
                "hooks": [{"command": "sleep 5", "timeout": 60}]
            }]
        }))
        .unwrap();
        let config = registered_config(&config);
        let signal = crate::tool::AbortController::timeout(Duration::from_millis(100));

        let results = execute_session_end_hooks(&config, "clear", Vec::new(), Some(&signal)).await;

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].stderr.as_deref(), Some("Hook cancelled"));
    }

    /// `hooks.ts:3051-3053`: a run whose signal aborted before it started
    /// runs no hook and reports none.
    #[tokio::test]
    async fn a_session_end_run_whose_signal_already_aborted_runs_nothing() {
        let _trust = SessionTrustGuard::accepted();
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "SessionEnd": [{"matcher": "*", "hooks": [{"command": "cat", "timeout": 5}]}]
        }))
        .unwrap();
        let config = registered_config(&config);
        let signal = crate::tool::AbortController::default();
        signal.abort();

        let results = execute_session_end_hooks(&config, "clear", Vec::new(), Some(&signal)).await;

        assert!(results.is_empty(), "{results:?}");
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
        )
        .await;
        execute_session_start_hooks(&config, "resume", None, None, None, Vec::new(), None).await;
        execute_setup_hooks(&config, "init", Vec::new(), None).await;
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
                Some(&abort)
            )
            .await
            .is_empty()
        );
        assert!(
            execute_setup_hooks(&config, "init", Vec::new(), Some(&abort))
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

    /// Maps to: CC `query/stopHooks.ts:283` — the consumer re-checks the signal
    /// at the END of every iteration over the generator. CC's own hooks are all
    /// in flight by then (`hooks.ts:2143` maps them at once, each with a
    /// combined abort signal); this loop is sequential, so the same interrupt
    /// lands as "start no further hooks".
    ///
    /// Old shape: this check existed ONLY in the deleted `query/stop_hooks.rs`
    /// copy, so the four events that shared `lifecycle::execute_event` kept
    /// running hooks after an interrupt. Fails on the count (2, not 1).
    #[tokio::test]
    async fn an_abort_raised_mid_batch_stops_the_remaining_lifecycle_hooks() {
        let _trust = SessionTrustGuard::accepted();
        let abort = crate::tool::AbortController::default();
        let log: CallbackLog = Default::default();
        let mut hooks = recording_callbacks(&log, 2);
        // The first hook aborts while the batch is running, exactly as a user's
        // ctrl-c does mid-Stop.
        let interrupting = abort.clone();
        let interrupting_log = log.clone();
        hooks[0] =
            crate::schemas::hooks::RegisteredHook::Callback(crate::schemas::hooks::HookCallback {
                callback: std::sync::Arc::new(move |_input, tool_use_id| {
                    let interrupting = interrupting.clone();
                    let interrupting_log = interrupting_log.clone();
                    Box::pin(async move {
                        interrupting_log
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .push(("Stop".to_string(), tool_use_id));
                        interrupting.abort();
                        serde_json::json!({})
                    })
                }),
                timeout: Some(5),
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
        )
        .await;

        assert_eq!(results.len(), 1, "the second hook must not run");
        assert_eq!(logged(&log).len(), 1);
    }

    /// Maps to: CC `hooks.ts:2094-2116` — "Yield progress messages for each
    /// hook before execution", a loop over ALL matched hooks that runs before
    /// the batch starts, so a consumer knows the size up front.
    ///
    /// Old shape: progress lived only in the `query/stop_hooks.rs` copy, so
    /// this executor emitted nothing at all — the assertions below would see an
    /// empty log.
    #[tokio::test]
    async fn progress_announces_every_matched_hook_before_the_first_one_runs() {
        let _trust = SessionTrustGuard::accepted();
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "Stop": [{
                "matcher": "*",
                "hooks": [
                    {"command": "printf first", "timeout": 5, "status": "Cleaning up"},
                    {"command": "printf second", "timeout": 5}
                ]
            }]
        }))
        .unwrap();
        let config = registered_config(&config);
        let progress: std::sync::Arc<std::sync::Mutex<Vec<HookProgress>>> = Default::default();
        let sink = {
            let progress = progress.clone();
            move |event: HookProgress| {
                let progress = progress.clone();
                Box::pin(async move {
                    progress
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .push(event);
                    true
                }) as futures::future::BoxFuture<'static, bool>
            }
        };

        let results = execute_stop_hooks(
            &config,
            Some("default"),
            false,
            None,
            Vec::new(),
            None,
            Some(&sink),
            None,
            None,
            None,
        )
        .await;

        assert_eq!(results.len(), 2);
        let progress = progress
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        // Both `Started`s precede either `Completed`: CC announces the batch,
        // then runs it.
        assert!(matches!(
            progress.as_slice(),
            [
                HookProgress::Started { total: 2, status_message: Some(status), .. },
                HookProgress::Started { total: 2, .. },
                HookProgress::Completed { .. },
                HookProgress::Completed { .. },
                HookProgress::Finished { .. },
            ] if status == "Cleaning up"
        ));
        let ids = progress
            .iter()
            .map(|event| match event {
                HookProgress::Started { tool_use_id, .. }
                | HookProgress::Completed { tool_use_id, .. }
                | HookProgress::Finished { tool_use_id } => tool_use_id.clone(),
            })
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            ids.len(),
            1,
            "CC's progress messages all carry the batch's one toolUseID (hooks.ts:2110-2111)"
        );
    }

    /// CC `executeSessionEndHooks` writes `SessionEnd hook [cmd] failed:
    /// <output>` for each result with `!succeeded && output`
    /// (`hooks.ts:4127-4134`), the output being `executeHooksOutsideREPL`'s.
    #[test]
    fn session_end_failure_lines_follow_the_outside_repl_results() {
        let exec = |status: i32, stderr: &str, aborted: bool| CommandExecResult {
            stdout: String::new(),
            stderr: stderr.to_string(),
            status,
            aborted,
        };
        assert_eq!(
            session_end_failure("a", &exec(1, "boom", true), &ParsedHookOutput::Empty).as_deref(),
            Some("SessionEnd hook [a] failed: Hook cancelled\n")
        );
        assert_eq!(
            session_end_failure(
                "b",
                &exec(0, "", false),
                &ParsedHookOutput::ValidationError {
                    plain_text: String::new(),
                    error: "invalid".to_string(),
                },
            )
            .as_deref(),
            Some("SessionEnd hook [b] failed: invalid\n")
        );
        assert_eq!(
            session_end_failure(
                "c",
                &exec(2, "no such file", false),
                &ParsedHookOutput::Empty
            )
            .as_deref(),
            Some("SessionEnd hook [c] failed: no such file\n")
        );
        // Succeeded, or failed with nothing to say: no line.
        assert_eq!(
            session_end_failure("d", &exec(0, "warning", false), &ParsedHookOutput::Empty),
            None
        );
        assert_eq!(
            session_end_failure("e", &exec(1, "", false), &ParsedHookOutput::Empty),
            None
        );
    }

    fn function_hook_config(
        event: HookEvent,
        timeout_ms: u64,
        callback: crate::utils::hooks::session_hooks::FunctionHookCallback,
    ) -> RegisteredHooks {
        RegisteredHooks::from([(
            event.as_str().to_string(),
            vec![crate::schemas::hooks::RegisteredHookMatcher {
                matcher: Some(String::new()),
                hooks: vec![crate::schemas::hooks::RegisteredHook::Function(
                    crate::utils::hooks::session_hooks::FunctionHook {
                        id: Some("function-hook-test".to_string()),
                        timeout: Some(timeout_ms),
                        callback,
                        error_message: "Call the tool now.".to_string(),
                        status_message: None,
                    },
                )],
                ..Default::default()
            }],
        )])
    }

    fn user_message(text: &str) -> crate::types::message::Message {
        crate::types::message::Message::User(crate::utils::messages::create_user_message_with_meta(
            text.to_string(),
            false,
        ))
    }

    /// Maps to: CC `hooks.ts:2165-2191` and `executeFunctionHook`
    /// (`:4740-4793`): the Stop builder hands the hook its messages, a passing
    /// hook yields nothing, and its progress names it `'function'`
    /// (`hooksSettings.ts:87-88`).
    #[tokio::test]
    async fn stop_function_hook_gets_the_messages_and_a_pass_yields_nothing() {
        let _trust = SessionTrustGuard::accepted();
        let seen: std::sync::Arc<
            std::sync::Mutex<Option<std::sync::Arc<[crate::types::message::Message]>>>,
        > = Default::default();
        let config = function_hook_config(HookEvent::Stop, 10_000, {
            let seen = seen.clone();
            std::sync::Arc::new(move |messages| {
                *seen.lock().unwrap() = Some(messages);
                Box::pin(async { true })
            })
        });
        let progress: std::sync::Arc<std::sync::Mutex<Vec<HookProgress>>> = Default::default();
        let sink = {
            let progress = progress.clone();
            move |event: HookProgress| {
                let progress = progress.clone();
                Box::pin(async move {
                    progress.lock().unwrap().push(event);
                    true
                }) as futures::future::BoxFuture<'static, bool>
            }
        };
        let messages: std::sync::Arc<[crate::types::message::Message]> =
            vec![user_message("one"), user_message("two")].into();

        let results = execute_stop_hooks(
            &config,
            Some("default"),
            false,
            None,
            Vec::new(),
            None,
            Some(&sink),
            None,
            Some(&messages),
            None,
        )
        .await;

        assert!(results.is_empty(), "a passing function hook yields nothing");
        let seen = seen.lock().unwrap().clone().expect("the hook ran");
        assert!(
            std::sync::Arc::ptr_eq(&seen, &messages),
            "every function hook gets the one shared array"
        );
        // Announced as `'function'`, and not counted done: the REPL counts an
        // attachment, which a passing function hook does not yield
        // (`REPL.tsx:5517-5528`).
        assert!(matches!(
            progress.lock().unwrap().as_slice(),
            [
                HookProgress::Started { command, status_message: None, .. },
                HookProgress::Finished { .. },
            ] if command == "function"
        ));
    }

    /// Maps to: CC `executeFunctionHook` (`:4798-4805`): a hook that returns
    /// false blocks with its error message, attributed to `'function'`.
    #[tokio::test]
    async fn stop_function_hook_returning_false_blocks_with_its_error_message() {
        let _trust = SessionTrustGuard::accepted();
        let config = function_hook_config(
            HookEvent::Stop,
            10_000,
            std::sync::Arc::new(|_| Box::pin(async { false })),
        );
        let messages: std::sync::Arc<[crate::types::message::Message]> =
            vec![user_message("one")].into();

        let results = execute_stop_hooks(
            &config,
            Some("default"),
            false,
            None,
            Vec::new(),
            None,
            None,
            None,
            Some(&messages),
            None,
        )
        .await;

        let blocking = results
            .iter()
            .filter_map(|result| result.blocking_error.as_ref())
            .collect::<Vec<_>>();
        assert_eq!(
            blocking,
            vec![&HookBlockingError {
                blocking_error: "Call the tool now.".to_string(),
                command: "function".to_string(),
            }]
        );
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

    /// Maps to: CC `hooks.ts:1797` ("Function hooks don't need deduplication")
    /// and `:2103-2109` with `hooksSettings.ts:72-74`: two identical function
    /// hooks both run, and a status message names the hook in its progress.
    #[tokio::test]
    async fn stop_function_hooks_are_not_deduplicated_and_announce_their_status() {
        let _trust = SessionTrustGuard::accepted();
        let runs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let callback: crate::utils::hooks::session_hooks::FunctionHookCallback = {
            let runs = runs.clone();
            std::sync::Arc::new(move |_| {
                runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Box::pin(async { true })
            })
        };
        let hook = function_hook(10_000, Some("Notifying the lead"), callback);
        let config = RegisteredHooks::from([(
            HookEvent::Stop.as_str().to_string(),
            vec![crate::schemas::hooks::RegisteredHookMatcher {
                matcher: Some(String::new()),
                hooks: vec![
                    crate::schemas::hooks::RegisteredHook::Function(hook.clone()),
                    crate::schemas::hooks::RegisteredHook::Function(hook),
                ],
                ..Default::default()
            }],
        )]);
        let progress: std::sync::Arc<std::sync::Mutex<Vec<HookProgress>>> = Default::default();
        let sink = {
            let progress = progress.clone();
            move |event: HookProgress| {
                let progress = progress.clone();
                Box::pin(async move {
                    progress.lock().unwrap().push(event);
                    true
                }) as futures::future::BoxFuture<'static, bool>
            }
        };
        let messages: std::sync::Arc<[crate::types::message::Message]> =
            vec![user_message("one")].into();

        execute_stop_hooks(
            &config,
            Some("default"),
            false,
            None,
            Vec::new(),
            None,
            Some(&sink),
            None,
            Some(&messages),
            None,
        )
        .await;

        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 2);
        let started = progress
            .lock()
            .unwrap()
            .iter()
            .filter_map(|event| match event {
                HookProgress::Started {
                    command,
                    status_message,
                    total,
                    ..
                } => Some((command.clone(), status_message.clone(), *total)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let announced = (
            "Notifying the lead".to_string(),
            Some("Notifying the lead".to_string()),
            2,
        );
        assert_eq!(started, vec![announced.clone(), announced]);
    }

    /// Maps to: CC `hooks.ts:2165-2179`: only `executeStopHooks` passes
    /// `messages`, so a function hook on any other in-REPL event reports a
    /// non-blocking error instead of running.
    #[tokio::test]
    async fn function_hook_without_messages_reports_instead_of_running() {
        let _trust = SessionTrustGuard::accepted();
        let called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let config = function_hook_config(HookEvent::SessionStart, 10_000, {
            let called = called.clone();
            std::sync::Arc::new(move |_| {
                called.store(true, std::sync::atomic::Ordering::SeqCst);
                Box::pin(async { true })
            })
        });

        let results =
            execute_session_start_hooks(&config, "startup", None, None, None, Vec::new(), None)
                .await;

        assert!(!called.load(std::sync::atomic::Ordering::SeqCst));
        assert!(matches!(
            results.as_slice(),
            [AggregatedHookResult {
                message: Some(message),
                ..
            }] if matches!(
                &message.attachment,
                Attachment::HookErrorDuringExecution { content, hook_name, hook_event, .. }
                    if content == "Messages not provided for function hook"
                        && hook_name == "SessionStart:startup"
                        && hook_event == "SessionStart"
            )
        ));
    }
}
