//! Stop hook query seam.
//! Maps to official `query/stopHooks.ts`.
//!
//! The upstream function performs several side-effecting actions at turn end:
//! stop hooks, task/teammate hooks, prompt suggestions, memory extraction,
//! auto-dream, and cache-safe parameter writes. Cometix executes the official
//! Stop hook seam when configured, saves the cache-safe parameters and starts
//! the prompt suggestion, while keeping the other side-effecting background
//! systems as explicit TODO seams.

use crate::constants::query_source::QuerySource;
use crate::services::hooks::lifecycle::HookProgress;
use crate::services::hooks::{AggregatedHookResult, RegisteredHooks};
use crate::tool::ToolUseContext;
use crate::types::message::{AssistantContent, AssistantMessage, Message};
use crate::types::message::{
    Attachment, AttachmentMessage, StopHookInfo, SystemBase, SystemMessage, SystemMessageLevel,
};
use crate::utils::forked_agent::{
    CacheSafeParams, CacheSafeParamsContext, create_cache_safe_params, save_cache_safe_params_arc,
};

/// What one test-seam Stop run's `executeStopHooks` yields: the batch's
/// announcements, then its results.
#[cfg(test)]
type TestStopHookYields = (Vec<HookProgress>, Vec<AggregatedHookResult>);

#[cfg(test)]
static TEST_STOP_HOOK_RESULTS: std::sync::LazyLock<
    std::sync::Mutex<
        std::collections::HashMap<String, std::collections::VecDeque<TestStopHookYields>>,
    >,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// Queue one test-seam Stop run's yields, per test id. Without an
/// announcement (`HookProgress::Started`) there is no summary, as in CC.
#[cfg(test)]
pub(crate) fn push_test_stop_hook_results(
    test_id: impl Into<String>,
    announced: Vec<HookProgress>,
    results: Vec<AggregatedHookResult>,
) {
    TEST_STOP_HOOK_RESULTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .entry(test_id.into())
        .or_default()
        .push_back((announced, results));
}

#[cfg(test)]
pub(crate) fn clear_test_stop_hook_results(test_id: &str) {
    TEST_STOP_HOOK_RESULTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(test_id);
}

/// The `stop_hook_active` each test-seam Stop run was handed, per test id.
#[cfg(test)]
static TEST_STOP_HOOK_ACTIVE_SEEN: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, Vec<Option<bool>>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

#[cfg(test)]
pub(crate) fn take_test_stop_hook_active_seen(test_id: &str) -> Vec<Option<bool>> {
    TEST_STOP_HOOK_ACTIVE_SEEN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(test_id)
        .unwrap_or_default()
}

/// CC `StopHookResult` (`query/stopHooks.ts:60-63`): what `handleStopHooks`
/// returns. What it yields along the way goes out through
/// [`StopHookParams::event_tx`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StopHookResult {
    /// CC `blockingErrors` (query/stopHooks.ts:257-263).
    ///
    /// CC builds ONE message per blocking hook: an `isMeta` user message that
    /// it both yields to the transcript and collects here, so the model sees
    /// the feedback while the UI hides it ("shown in summary message instead"
    /// — the raw text rides `hookErrors` into the summary).
    pub blocking_errors: Vec<Message>,
    pub prevent_continuation: bool,
}

#[derive(Debug, Clone)]
pub struct StopHookParams {
    pub messages_for_query: Vec<Message>,
    pub assistant_messages: Vec<AssistantMessage>,
    pub system_prompt: Vec<String>,
    pub user_context: std::collections::BTreeMap<String, String>,
    pub system_context: std::collections::BTreeMap<String, String>,
    pub tool_use_context: ToolUseContext,
    pub query_source: QuerySource,
    pub stop_hook_active: Option<bool>,
    /// Where `handleStopHooks` yields: the progress the REPL spinner reads
    /// (`StopHookProgress`) and every message (`Message`), in CC's order.
    /// `None` drops the yields, which only tests do.
    pub event_tx: Option<super::QueryEventSender>,
}

/// Maps to: CC `query/stopHooks.ts` `handleStopHooks(...)`.
///
/// Production loads the merged hooks settings and executes configured Stop
/// hooks through `services::hooks::lifecycle::execute_stop_hooks(...)`, and
/// starts the prompt suggestion
/// ([`execute_prompt_suggestion_in_background`]). The remaining upstream side
/// effects (extract memories, auto-dream, and teammate/task hooks)
/// intentionally stay TODO seams here rather than being folded into
/// `query.rs`.
/// Maps to: CC `handleStopHooks` saving `CacheSafeParams` for `/btw` and
/// side_question SDK control requests. Only main-session sources overwrite.
fn maybe_save_cache_safe_params(
    params: &StopHookParams,
) -> Option<std::sync::Arc<CacheSafeParams>> {
    if !matches!(params.query_source, QuerySource::Prompt | QuerySource::Sdk) {
        return None;
    }
    let mut messages = params.messages_for_query.clone();
    messages.extend(
        params
            .assistant_messages
            .iter()
            .cloned()
            .map(Message::Assistant),
    );
    let cache = std::sync::Arc::new(create_cache_safe_params(CacheSafeParamsContext {
        messages,
        system_prompt: params.system_prompt.clone(),
        user_context: params.user_context.clone(),
        system_context: params.system_context.clone(),
        tool_use_context: params.tool_use_context.clone(),
    }));
    save_cache_safe_params_arc(Some(cache.clone()));
    Some(cache)
}

/// The hook table `executeStopHooks` runs against.
///
/// Maps to: CC `utils/hooks.ts:2001-2010` — `executeHooks` resolves
/// `const sessionId = toolUseContext?.agentId ?? getSessionId()` and hands it to
/// `getMatchingHooks` → `getHooksConfig`, which merges that session's own hooks
/// (`:1541-1563`). `query/stopHooks.ts:180-189` is what supplies the context:
/// it passes `toolUseContext.agentId` as the subagent id AND `toolUseContext`
/// itself, so a subagent's Stop pass sees the hooks that agent registered while
/// the main thread's sees its own.
///
/// Old shape: `load_hooks_config()` alone, which owns only the settings and
/// registered/plugin channels — so every hook a run registered at runtime
/// through `register_agent_frontmatter_hooks_for_run` or `register_skill_hooks`
/// was silently absent from Stop. Not a hang: the table just came back without
/// them and `get_matching_hooks` matched nothing.
fn stop_hooks_config(tool_use_context: &ToolUseContext) -> RegisteredHooks {
    let session_id = tool_use_context
        .agent_id
        .clone()
        .unwrap_or_else(crate::bootstrap::state::get_session_id);
    crate::services::hooks::load_hooks_config_with_session_hooks(&session_id)
}

/// Maps to: CC `stopHooks.ts:139` `void executePromptSuggestion(stopHookContext)`
/// — a process-wide background promise that outlives the turn, with the
/// caller's `AsyncLocalStorage`. The query actor runs on a runtime of its own
/// that the turn's end shuts down, cancelling its tasks, so the work goes to
/// the process runtime with the async context captured (PORTING A3, A5).
/// `execute` is `execute_prompt_suggestion` in production.
fn execute_prompt_suggestion_in_background<F, Fut>(cache_safe_params: CacheSafeParams, execute: F)
where
    F: FnOnce(CacheSafeParams) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    // Only an embedding that never published a process runtime gets `None`;
    // the interactive entry publishes it before the REPL starts, and print
    // and the SDK never run a `Prompt`-sourced turn.
    let Some(handle) = crate::utils::process_runtime::runtime_handle_for_detached_work() else {
        crate::utils::debug::log_for_debugging(
            "Prompt suggestion: no process runtime to run the generation on",
        );
        return;
    };
    let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
    handle.spawn(async_context.scope(execute(cache_safe_params)));
}

/// `Err(())` when a yield finds the consumer gone (CC: the generator was
/// returned at that `yield`), the convention of query.rs's own yields.
#[cfg(not(test))]
pub async fn handle_stop_hooks(params: StopHookParams) -> Result<StopHookResult, ()> {
    let cache_safe_params = maybe_save_cache_safe_params(&params);
    let prompt_suggestion_env_disabled = crate::utils::env_utils::is_env_defined_falsy(
        crate::utils::process_env::var("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION").as_deref(),
    );
    if matches!(params.query_source, QuerySource::Prompt)
        && !prompt_suggestion_env_disabled
        && !crate::utils::env_utils::is_bare_mode()
    {
        if let Some(cache_safe_params) = cache_safe_params {
            execute_prompt_suggestion_in_background(
                std::sync::Arc::unwrap_or_clone(cache_safe_params),
                crate::services::prompt_suggestion::prompt_suggestion::execute_prompt_suggestion,
            );
        }
    }
    // No early return on `stop_hook_active`: CC only hands it to the hooks
    // (`stopHooks.ts:184`, `hooks.ts:3674/3683`), and the hook decides.

    let config = stop_hooks_config(&params.tool_use_context);
    // The emptiness guard has to read the MERGED table: CC has no early return
    // at all here (`getMatchingHooks` simply yields nothing), so a check against
    // the unmerged one would skip a session-only hook before it could run.
    if config.is_empty() {
        return Ok(StopHookResult::default());
    }

    handle_stop_hooks_with_config(params, &config, Vec::new()).await
}

/// Tests keep `handle_stop_hooks(...)` side-effect free so unit tests never run
/// user-configured shell hooks from a developer's real settings. Direct hook
/// execution parity is covered by `handle_stop_hooks_with_config(...)` tests;
/// this seam feeds queued results through the same consumer.
#[cfg(test)]
pub async fn handle_stop_hooks(params: StopHookParams) -> Result<StopHookResult, ()> {
    let _ = maybe_save_cache_safe_params(&params);
    if let Some(test_id) = params.system_context.get("__test_stop_hook_id") {
        TEST_STOP_HOOK_ACTIVE_SEEN
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(test_id.clone())
            .or_default()
            .push(params.stop_hook_active);
    }
    let results = params
        .system_context
        .get("__test_stop_hook_id")
        .and_then(|test_id| {
            TEST_STOP_HOOK_RESULTS
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get_mut(test_id)
                .and_then(|queue| queue.pop_front())
        });
    match results {
        Some((announced, results)) => {
            yield_stop_hook_results(
                &announced,
                results,
                &params.tool_use_context,
                params.event_tx.as_ref(),
            )
            .await
        }
        None => Ok(StopHookResult::default()),
    }
}

/// Execute Stop hooks with an already-resolved hooks config.
/// Maps to the `executeStopHooks(...)` consumption inside CC
/// `query/stopHooks.ts:172-330`.
pub async fn handle_stop_hooks_with_config(
    params: StopHookParams,
    config: &RegisteredHooks,
    base_env: Vec<(String, String)>,
) -> Result<StopHookResult, ()> {
    // Cache-safe params are saved by the public `handle_stop_hooks` owner.
    // This extracted executor must not duplicate the full-history snapshot.
    let last_assistant_message =
        last_assistant_message_text(&params.messages_for_query, &params.assistant_messages);
    let abort_controller = params.tool_use_context.abort_controller.clone();
    let event_tx = params.event_tx.clone();
    // CC `executeStopHooks(permissionMode, …, stopHookActive ?? false, …)`
    // (`query/stopHooks.ts:178-184`): the mode comes off the app state's
    // `toolPermissionContext` (`:177` `toolUseContext.getAppState()`).
    let permission_mode = crate::utils::permissions::permission_mode::to_external_permission_mode(
        params
            .tool_use_context
            .get_app_state()
            .tool_permission_context
            .mode,
    )
    .to_string();
    let stop_hook_active = params.stop_hook_active.unwrap_or(false);
    // Maps to: CC `query/stopHooks.ts:200-216` — the consumer of the ONE
    // `executeStopHooks` generator forwards the progress messages
    // `executeHooks` yields (`utils/hooks.ts:2094-2116`) and reads each one's
    // `toolUseID` and `command` for the summary. The sink does both: it hands
    // the progress to the REPL spinner and keeps the announcements.
    // Old shape: a second, progress-emitting copy of the executor loop lived
    // here, which is how it drifted from `lifecycle::execute_event` in three
    // places — a null `tool_use_id` there, no abort check there, no progress
    // here — while CC has exactly one Stop executor.
    let announced = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let progress_sink: Box<crate::services::hooks::lifecycle::HookProgressSink> = {
        let announced = announced.clone();
        let event_tx = event_tx.clone();
        Box::new(move |progress: HookProgress| {
            if matches!(progress, HookProgress::Started { .. }) {
                announced
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(progress.clone());
            }
            let event_tx = event_tx.clone();
            Box::pin(async move {
                match event_tx {
                    Some(event_tx) => event_tx
                        .send(super::QueryEvent::StopHookProgress(
                            stop_hook_progress_event(progress),
                        ))
                        .await
                        .is_ok(),
                    None => true,
                }
            }) as futures::future::BoxFuture<'static, bool>
        })
    };
    // `[...messagesForQuery, ...assistantMessages]` (`stopHooks.ts:187`), the
    // one array every function hook receives. Moved out of `params`, which
    // needs only its context from here on, so the history is not copied.
    let mut messages = params.messages_for_query;
    messages.extend(
        params
            .assistant_messages
            .into_iter()
            .map(Message::Assistant),
    );
    let messages: std::sync::Arc<[Message]> = messages.into();
    let results = crate::services::hooks::lifecycle::execute_stop_hooks(
        config,
        Some(permission_mode.as_str()),
        stop_hook_active,
        last_assistant_message.as_deref(),
        base_env,
        // CC `executeStopHooks(permissionMode, toolUseContext.abortController
        // .signal, …)` (`query/stopHooks.ts:180-189`).
        Some(&abort_controller),
        Some(&*progress_sink),
        params.tool_use_context.agent_id.as_deref(),
        Some(&messages),
        params.tool_use_context.agent_type.as_deref(),
    )
    .await;
    let announced = std::mem::take(
        &mut *announced
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    );
    yield_stop_hook_results(
        &announced,
        results,
        &params.tool_use_context,
        event_tx.as_ref(),
    )
    .await
}

/// CC's `yield`: one message out to the query's consumer.
async fn yield_message(
    event_tx: Option<&super::QueryEventSender>,
    message: Message,
) -> Result<(), ()> {
    match event_tx {
        Some(event_tx) => event_tx
            .send(super::QueryEvent::Message(message))
            .await
            .map_err(|_| ()),
        None => Ok(()),
    }
}

/// The `for await (const result of generator)` loop of `handleStopHooks` and
/// what follows it, up to the teammate branch.
///
/// Maps to: CC `query/stopHooks.ts:191-330`. `announced` is the batch's
/// progress (`Started`, one per hook, yielded before any hook runs);
/// `results` is what `executeHooks` yields once each hook settles.
///
/// Seam: the port's executor hands the batch over once it has settled, so
/// CC's abort check after every yield (`:283-294`) can only run once, after
/// the last one — and only if a hook yielded one, as in CC. An abort while a hook
/// runs still drops the blocking errors, yields the interruption and skips
/// the summary; the hooks that settled before it are all delivered, as in
/// CC, and so is everything the aborted hook yielded (CC stops after its
/// first value).
///
/// Seam: the teammate branch (`:331-450`, TaskCompleted and TeammateIdle
/// hooks after a passing Stop) is not ported; its executors still run their
/// own loops (docs/SESSION_START_HOOKS_CENSUS.md §2, hook executor series).
/// The `catch` (`:451-471`) has nothing to catch: the executor returns
/// results rather than throwing.
async fn yield_stop_hook_results(
    announced: &[HookProgress],
    results: Vec<AggregatedHookResult>,
    tool_use_context: &ToolUseContext,
    event_tx: Option<&super::QueryEventSender>,
) -> Result<StopHookResult, ()> {
    use crate::utils::string_utils::JsTrim;

    let mut blocking_errors = Vec::new();
    let mut stop_hook_tool_use_id = String::new();
    let mut hook_count = 0usize;
    let mut prevented_continuation = false;
    let mut stop_reason = String::new();
    let mut has_output = false;
    let mut hook_errors = Vec::new();
    let mut hook_infos: Vec<StopHookInfo> = Vec::new();
    // CC's abort checks after the progress messages run before any hook has
    // started, a window the executor closes itself: it returns before
    // announcing when the signal is already aborted (`hooks.ts:2015-2017`).
    // So only a value a settled hook yielded can carry the check that sees an
    // abort during the run. A cancelled function hook yields none
    // (`:4810-4819`), and CC goes on to the summary.
    let yielded_after_run = !results.is_empty();

    // `:204-216`: track toolUseID from progress messages and count hooks.
    for progress in announced {
        if let HookProgress::Started {
            tool_use_id,
            command,
            ..
        } = progress
        {
            if tool_use_id.is_empty() {
                continue;
            }
            stop_hook_tool_use_id = tool_use_id.clone();
            hook_count += 1;
            // `promptText` is a prompt hook's; the lifecycle executor runs
            // command, callback and function hooks.
            if !command.is_empty() {
                hook_infos.push(StopHookInfo {
                    command: Some(command.clone()),
                    prompt_text: None,
                    duration_ms: None,
                    output: None,
                    error: None,
                    prevented_continuation: false,
                });
            }
        }
    }

    let stop_event = |hook_event: &str| hook_event == "Stop" || hook_event == "SubagentStop";
    for result in results {
        if let Some(message) = result.message {
            // `:217-255`: errors and output from the Stop/SubagentStop
            // attachments.
            match &message.attachment {
                Attachment::HookNonBlockingError {
                    hook_event,
                    stderr,
                    exit_code,
                    ..
                } if stop_event(hook_event) => {
                    hook_errors.push(if stderr.is_empty() {
                        format!("Exit code {exit_code}")
                    } else {
                        stderr.clone()
                    });
                    // Non-blocking errors always have output.
                    has_output = true;
                }
                Attachment::HookErrorDuringExecution {
                    hook_event,
                    content,
                    ..
                } if stop_event(hook_event) => {
                    hook_errors.push(content.clone());
                    has_output = true;
                }
                Attachment::HookSuccess {
                    hook_event,
                    stdout,
                    stderr,
                    ..
                } if stop_event(hook_event) => {
                    if stdout
                        .as_deref()
                        .is_some_and(|stdout| !stdout.js_trim().is_empty())
                        || stderr
                            .as_deref()
                            .is_some_and(|stderr| !stderr.js_trim().is_empty())
                    {
                        has_output = true;
                    }
                }
                _ => {}
            }
            // Per-hook duration: hooks run in parallel, so match by command
            // and the first entry without one (`:240-254`).
            if let Attachment::HookSuccess {
                hook_event,
                command: Some(command),
                duration_ms,
                ..
            }
            | Attachment::HookNonBlockingError {
                hook_event,
                command: Some(command),
                duration_ms,
                ..
            }
            | Attachment::HookErrorDuringExecution {
                hook_event,
                command: Some(command),
                duration_ms,
                ..
            }
            | Attachment::HookCancelled {
                hook_event,
                command: Some(command),
                duration_ms,
                ..
            } = &message.attachment
                && stop_event(hook_event)
                && let Some(info) = hook_infos.iter_mut().find(|info| {
                    info.command.as_deref() == Some(command.as_str()) && info.duration_ms.is_none()
                })
            {
                info.duration_ms = *duration_ms;
            }
            yield_message(event_tx, Message::Attachment(message)).await?;
        }
        if let Some(blocking_error) = result.blocking_error {
            // `isMeta`: hidden from the UI, shown in the summary instead.
            let user_message =
                Message::User(crate::utils::messages::create_user_message_with_meta(
                    crate::services::hooks::get_stop_hook_message(&blocking_error),
                    true,
                ));
            blocking_errors.push(user_message.clone());
            yield_message(event_tx, user_message).await?;
            has_output = true;
            // Add to hookErrors so it appears in the summary.
            hook_errors.push(blocking_error.blocking_error);
        }
        // `:268-281`: the hook wants to prevent continuation.
        if result.prevent_continuation {
            prevented_continuation = true;
            stop_reason = result
                .stop_reason
                .filter(|stop_reason| !stop_reason.is_empty())
                .unwrap_or_else(|| "Stop hook prevented continuation".to_string());
            yield_message(
                event_tx,
                Message::Attachment(AttachmentMessage::new(
                    Attachment::HookStoppedContinuation {
                        message: stop_reason.clone(),
                        hook_name: "Stop".to_string(),
                        tool_use_id: stop_hook_tool_use_id.clone(),
                        hook_event: "Stop".to_string(),
                    },
                )),
            )
            .await?;
        }
    }

    // `:283-294`: aborted during hook execution. No `reason !== 'interrupt'`
    // guard here, unlike query.ts's two sites. Dropping the blocking errors is
    // the point: feeding them back would continue exactly the turn the user
    // just interrupted; `preventContinuation` makes query return
    // `stop_hook_prevented` instead.
    if yielded_after_run && tool_use_context.abort_controller.is_aborted() {
        yield_message(
            event_tx,
            Message::User(crate::utils::messages::create_user_interruption_message(
                false,
            )),
        )
        .await?;
        return Ok(StopHookResult {
            blocking_errors: Vec::new(),
            prevent_continuation: true,
        });
    }

    // `:297-322`: the summary if hooks ran, and the error notification.
    if hook_count > 0 {
        let has_errors = !hook_errors.is_empty();
        yield_message(
            event_tx,
            Message::System(SystemMessage::StopHookSummary {
                base: SystemBase::new(),
                hook_count,
                hook_infos,
                hook_errors,
                prevented_continuation,
                stop_reason: Some(stop_reason),
                has_output,
                level: SystemMessageLevel::Suggestion,
                tool_use_id: Some(stop_hook_tool_use_id),
                hook_label: None,
                total_duration_ms: None,
            }),
        )
        .await?;

        // Shown in verbose/transcript mode via ctrl+o.
        if has_errors && let Some(add_notification) = &tool_use_context.add_notification.0 {
            let expand_shortcut = crate::keybindings::shortcut_format::get_shortcut_display(
                "app:toggleTranscript",
                &crate::keybindings::types::ContextName::Global,
                "ctrl+o",
            );
            add_notification(crate::context::notifications::Notification::text(
                "stop-hook-error",
                format!("Stop hook error occurred \u{00b7} {expand_shortcut} to see"),
                crate::context::notifications::NotificationPriority::Immediate,
            ));
        }
    }

    if prevented_continuation {
        return Ok(StopHookResult {
            blocking_errors: Vec::new(),
            prevent_continuation: true,
        });
    }
    Ok(StopHookResult {
        blocking_errors,
        prevent_continuation: false,
    })
}

/// Project the executor's progress onto the REPL spinner's event.
///
/// Maps to: CC `query/stopHooks.ts:204-215` — the consumer reads `toolUseID`
/// and the `HookProgress` payload (`types/hooks.ts:234-241`) off the yielded
/// progress message. `Completed`/`Finished` are the port's counted stand-ins
/// for what CC derives from the resolved attachments and generator exhaustion.
fn stop_hook_progress_event(
    progress: crate::services::hooks::lifecycle::HookProgress,
) -> super::StopHookProgressEvent {
    use crate::services::hooks::lifecycle::HookProgress;
    match progress {
        HookProgress::Started {
            tool_use_id,
            hook_event,
            command,
            status_message,
            total,
        } => super::StopHookProgressEvent::Started {
            tool_use_id,
            hook_event,
            command,
            status_message,
            total,
        },
        HookProgress::Completed {
            tool_use_id,
            hook_event,
        } => super::StopHookProgressEvent::Completed {
            tool_use_id,
            hook_event,
        },
        HookProgress::Finished { tool_use_id } => {
            super::StopHookProgressEvent::Finished { tool_use_id }
        }
    }
}

/// The Stop input's `last_assistant_message`.
///
/// Maps to: CC `executeStopHooks` (`utils/hooks.ts:3659-3667`) over the
/// `[...messagesForQuery, ...assistantMessages]` this consumer passes it
/// (`query/stopHooks.ts:187`): `getLastAssistantMessage` (`findLast`, so the
/// last per-block assistant message), then `extractTextContent(content, '\n')
/// .trim() || undefined` — its text blocks only. CC computes it inside the
/// executor; the port's executor takes the text, so it is computed here over
/// the two halves without building the concatenation.
///
/// Old shape: it walked back past an assistant message with no text to an
/// earlier one, counted thinking and advisor text, and did not trim.
fn last_assistant_message_text(
    messages_for_query: &[Message],
    assistant_messages: &[AssistantMessage],
) -> Option<String> {
    use crate::utils::string_utils::JsTrim;
    let last = assistant_messages.last().or_else(|| {
        messages_for_query
            .iter()
            .rev()
            .find_map(|message| match message {
                Message::Assistant(assistant) => Some(assistant),
                _ => None,
            })
    })?;
    let text = last
        .content
        .iter()
        .filter_map(|content| match content {
            AssistantContent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let text = text.js_trim();
    (!text.is_empty()).then(|| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::QueryEvent;
    use crate::services::hooks::{HooksConfig, test_support::registered_config};
    use crate::utils::test_env::TEST_ENV_LOCK;

    fn drain(event_rx: &async_channel::Receiver<QueryEvent>) -> Vec<QueryEvent> {
        let mut events = Vec::new();
        while let Ok(event) = event_rx.try_recv() {
            events.push(event);
        }
        events
    }

    /// The messages `handleStopHooks` yielded, in order.
    fn yielded(events: &[QueryEvent]) -> Vec<&Message> {
        events
            .iter()
            .filter_map(|event| match event {
                QueryEvent::Message(message) => Some(message),
                _ => None,
            })
            .collect()
    }

    /// The summary's fields, when one was yielded.
    struct Summary {
        hook_count: usize,
        hook_infos: Vec<StopHookInfo>,
        hook_errors: Vec<String>,
        prevented_continuation: bool,
        stop_reason: Option<String>,
        has_output: bool,
        level: SystemMessageLevel,
        tool_use_id: Option<String>,
        hook_label: Option<String>,
        total_duration_ms: Option<u64>,
    }

    fn summary(messages: &[&Message]) -> Option<Summary> {
        messages.iter().find_map(|message| match message {
            Message::System(SystemMessage::StopHookSummary {
                hook_count,
                hook_infos,
                hook_errors,
                prevented_continuation,
                stop_reason,
                has_output,
                level,
                tool_use_id,
                hook_label,
                total_duration_ms,
                ..
            }) => Some(Summary {
                hook_count: *hook_count,
                hook_infos: hook_infos.clone(),
                hook_errors: hook_errors.clone(),
                prevented_continuation: *prevented_continuation,
                stop_reason: stop_reason.clone(),
                has_output: *has_output,
                level: *level,
                tool_use_id: tool_use_id.clone(),
                hook_label: hook_label.clone(),
                total_duration_ms: *total_duration_ms,
            }),
            _ => None,
        })
    }

    fn stop_config(hooks: serde_json::Value) -> RegisteredHooks {
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "Stop": [{ "matcher": "*", "hooks": hooks }]
        }))
        .unwrap();
        registered_config(&config)
    }

    fn meta_text(message: &Message) -> Option<&str> {
        match message {
            Message::User(user) => user.content.iter().find_map(|content| match content {
                crate::types::message::UserContent::MetaText(text) => Some(text.as_str()),
                _ => None,
            }),
            _ => None,
        }
    }

    /// CC yields ONE message per blocking hook (stopHooks.ts:257-263): an
    /// `isMeta` user message it also returns in `blockingErrors`, which the
    /// model reads and the UI hides, because the text is already shown by the
    /// summary's `hookErrors`.
    #[tokio::test]
    async fn a_blocking_error_is_yielded_once_and_returned_like_official() {
        let (event_tx, event_rx) = async_channel::unbounded();
        let event_tx = super::super::QueryEventSender::from(event_tx);

        let result = yield_stop_hook_results(
            &[],
            vec![AggregatedHookResult {
                blocking_error: Some(crate::services::hooks::HookBlockingError {
                    blocking_error: "Stop hook blocked continuation".to_string(),
                    command: "echo block".to_string(),
                }),
                ..Default::default()
            }],
            &ToolUseContext::default(),
            Some(&event_tx),
        )
        .await
        .unwrap();

        assert!(!result.prevent_continuation);
        assert_eq!(result.blocking_errors.len(), 1);
        assert_eq!(
            meta_text(&result.blocking_errors[0]),
            Some("Stop hook feedback:\nStop hook blocked continuation")
        );
        let events = drain(&event_rx);
        assert_eq!(
            yielded(&events),
            vec![&result.blocking_errors[0]],
            "the returned message is the one yielded, and no summary without progress"
        );

        let rows = crate::utils::messages::normalize_messages(&result.blocking_errors);
        assert_eq!(rows.len(), 1, "the message still enters the transcript");
        let visible = crate::components::messages_list::filter_non_rendering_messages(rows, false);
        assert!(
            visible.is_empty(),
            "shouldShowUserMessage drops the isMeta blocking feedback"
        );
    }

    /// CC `stopHooks.ts:204-255, 297-307`: the count, the commands and the
    /// toolUseID come from the progress, the durations and output from the
    /// attachments, and the summary is `'suggestion'` with no hookLabel and no
    /// total duration — so it renders unlabeled, and only on errors.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn the_summary_comes_from_the_progress_and_the_attachments_like_official() {
        let config = stop_config(serde_json::json!([
            { "command": "printf first", "timeout": 5, "statusMessage": "Cleaning up" },
            { "command": "printf second", "timeout": 5 }
        ]));
        let (event_tx, event_rx) = async_channel::unbounded();
        let mut params = stop_hook_params_for_tests();
        params.event_tx = Some(event_tx.into());

        let result = handle_stop_hooks_with_config(params, &config, Vec::new())
            .await
            .unwrap();
        assert_eq!(result, StopHookResult::default());

        let events = drain(&event_rx);
        let started_id = events
            .iter()
            .find_map(|event| match event {
                QueryEvent::StopHookProgress(super::super::StopHookProgressEvent::Started {
                    tool_use_id,
                    ..
                }) => Some(tool_use_id.clone()),
                _ => None,
            })
            .expect("progress");
        let messages = yielded(&events);
        assert_eq!(messages.len(), 3, "two attachments, then the summary");
        for message in &messages[..2] {
            assert!(matches!(
                message,
                Message::Attachment(attachment) if matches!(
                    &attachment.attachment,
                    Attachment::HookSuccess { hook_event, tool_use_id, .. }
                        if hook_event == "Stop" && *tool_use_id == started_id
                )
            ));
        }
        assert!(matches!(
            messages[2],
            Message::System(SystemMessage::StopHookSummary { .. })
        ));

        let summary = summary(&messages).unwrap();
        assert_eq!(summary.hook_count, 2);
        let commands = summary
            .hook_infos
            .iter()
            .map(|info| info.command.as_deref())
            .collect::<Vec<_>>();
        // `getHookDisplayText`: the status message when there is one.
        assert_eq!(commands, [Some("Cleaning up"), Some("printf second")]);
        assert!(
            summary
                .hook_infos
                .iter()
                .all(|info| info.duration_ms.is_some())
        );
        assert!(summary.hook_errors.is_empty());
        assert!(!summary.prevented_continuation);
        assert_eq!(summary.stop_reason.as_deref(), Some(""));
        assert!(summary.has_output, "a hook printed to stdout");
        assert_eq!(summary.level, SystemMessageLevel::Suggestion);
        assert_eq!(summary.tool_use_id.as_deref(), Some(started_id.as_str()));
        assert_eq!(summary.hook_label, None);
        assert_eq!(summary.total_duration_ms, None);
    }

    /// CC `stopHooks.ts:187`: a function hook gets `[...messagesForQuery,
    /// ...assistantMessages]`, in that order. One that returns false is fed
    /// back as meta feedback (`:257-263`), and the summary counts it under
    /// `'function'` with its error message (`:204-216`, `:297-307`).
    #[tokio::test]
    async fn a_function_hook_gets_the_turn_and_its_block_is_fed_back() {
        let seen: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<[Message]>>>> =
            Default::default();
        let callback: crate::utils::hooks::session_hooks::FunctionHookCallback = {
            let seen = seen.clone();
            std::sync::Arc::new(move |messages| {
                *seen.lock().unwrap() = Some(messages);
                Box::pin(async { false })
            })
        };
        let config = RegisteredHooks::from([(
            "Stop".to_string(),
            vec![crate::schemas::hooks::RegisteredHookMatcher {
                matcher: Some(String::new()),
                hooks: vec![crate::schemas::hooks::RegisteredHook::Function(
                    crate::utils::hooks::session_hooks::FunctionHook {
                        id: Some("function-hook-test".to_string()),
                        timeout: Some(10_000),
                        callback,
                        error_message: "Call the tool now.".to_string(),
                        status_message: None,
                    },
                )],
                ..Default::default()
            }],
        )]);
        let (event_tx, event_rx) = async_channel::unbounded();
        let mut params = stop_hook_params_for_tests();
        params.messages_for_query = vec![Message::User(
            crate::utils::messages::create_user_message_with_meta("earlier".to_string(), false),
        )];
        let expected = params
            .messages_for_query
            .iter()
            .cloned()
            .chain(
                params
                    .assistant_messages
                    .iter()
                    .cloned()
                    .map(Message::Assistant),
            )
            .collect::<Vec<_>>();
        params.event_tx = Some(event_tx.into());

        let result = handle_stop_hooks_with_config(params, &config, Vec::new())
            .await
            .unwrap();

        assert_eq!(seen.lock().unwrap().as_deref(), Some(expected.as_slice()));
        assert!(!result.prevent_continuation);
        assert_eq!(result.blocking_errors.len(), 1);
        assert_eq!(
            meta_text(&result.blocking_errors[0]),
            Some("Stop hook feedback:\nCall the tool now.")
        );
        let events = drain(&event_rx);
        let summary = summary(&yielded(&events)).expect("hooks ran");
        assert_eq!(summary.hook_count, 1);
        assert_eq!(
            summary
                .hook_infos
                .iter()
                .map(|info| info.command.as_deref())
                .collect::<Vec<_>>(),
            [Some("function")]
        );
        assert_eq!(summary.hook_errors, ["Call the tool now."]);
    }

    /// The whole path a pane teammate's turn end takes (`teammateInit.ts:98`,
    /// `stopHooks.ts:180-189`, `hooks.ts:2003`, `:3653-3655`): the idle hook
    /// registered under the session id is found from the main thread's
    /// context — built by `QueryParams` from an id-less seed — and runs as a
    /// Stop hook, marking the teammate idle and telling its lead.
    // Multi-threaded: merging the hook table loads plugins on a
    // process-lifetime runtime (`runtime_handle_for_detached_work`).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pane_teammate_turn_end_runs_its_idle_hook_as_stop() {
        use crate::utils::swarm::team_helpers::{
            TEST_TEAM_HELPERS_LOCK, get_team_file_path, read_team_file,
        };
        use crate::utils::test_env::EnvVarGuard;
        let _lock = TEST_TEAM_HELPERS_LOCK.lock().unwrap();
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let _teammate_lock = crate::utils::teammate::TEST_TEAMMATE_CONTEXT_LOCK
            .lock()
            .unwrap();
        let _trust = crate::services::hooks::test_support::SessionTrustGuard::accepted();
        let root = std::env::temp_dir().join(format!(
            "cometix-stop-hooks-pane-teammate-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _io = EnvVarGuard::set("COMETIX_TEST_TEAM_FILE_IO", "1");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        crate::utils::hooks::session_hooks::clear_all_session_hooks();
        let team = serde_json::json!({
            "name": "alpha",
            "createdAt": 1,
            "leadAgentId": "team-lead@alpha",
            "members": [
                {"agentId": "team-lead@alpha", "name": "team-lead", "joinedAt": 1, "tmuxPaneId": "", "cwd": "/tmp"},
                {"agentId": "reviewer@alpha", "name": "reviewer", "joinedAt": 1, "tmuxPaneId": "%1", "cwd": "/tmp", "isActive": true}
            ]
        });
        let team_path = std::path::PathBuf::from(get_team_file_path("alpha"));
        std::fs::create_dir_all(team_path.parent().unwrap()).unwrap();
        std::fs::write(&team_path, team.to_string()).unwrap();
        crate::utils::teammate::set_dynamic_team_context(Some(
            crate::utils::teammate::DynamicTeamContext {
                agent_id: "reviewer@alpha".to_string(),
                agent_name: "reviewer".to_string(),
                team_name: "alpha".to_string(),
                color: None,
                plan_mode_required: false,
                parent_session_id: None,
            },
        ));
        crate::utils::swarm::teammate_init::initialize_teammate_hooks(
            &crate::state::store::AppStore::new(Default::default(), None),
            &crate::bootstrap::state::get_session_id(),
            "alpha",
            "reviewer@alpha",
            "reviewer",
        );

        let query_params = crate::query::QueryParams {
            turn_id: "t1".into(),
            input: "hi".into(),
            messages: Vec::new(),
            model_messages: Vec::new(),
            system_prompt: Vec::new(),
            user_context: Default::default(),
            system_context: Default::default(),
            query_source: QuerySource::Prompt,
            token_budget: None,
            task_budget: None,
            max_turns: None,
            fallback_model: None,
            max_output_tokens_override: None,
            skip_cache_write: false,
            tool_use_context: ToolUseContext::default(),
        };
        let mut params = stop_hook_params_for_tests();
        // The context the query loop hands its Stop hooks (`query.rs`
        // `handle_stop_hooks` call site).
        params.tool_use_context = super::super::loop_local_tool_use_context(
            &query_params,
            Vec::new(),
            None,
            &crate::tool::AbortController::default(),
        );
        let (event_tx, event_rx) = async_channel::unbounded();
        params.event_tx = Some(event_tx.into());
        let config = stop_hooks_config(&params.tool_use_context);

        let result = handle_stop_hooks_with_config(params, &config, Vec::new())
            .await
            .unwrap();

        assert_eq!(result, StopHookResult::default());
        let started = drain(&event_rx)
            .into_iter()
            .filter_map(|event| match event {
                QueryEvent::StopHookProgress(super::super::StopHookProgressEvent::Started {
                    hook_event,
                    command,
                    ..
                }) => Some((hook_event, command)),
                _ => None,
            })
            .collect::<Vec<_>>();
        // The merged table also carries whatever the settings chain holds, so
        // only the idle hook and the event are pinned.
        assert!(started.contains(&("Stop".to_string(), "function".to_string())));
        assert!(started.iter().all(|(event, _)| event == "Stop"));
        let team = read_team_file("alpha").unwrap();
        assert_eq!(team.members[1].is_active, Some(false));
        let inbox = crate::utils::teammate_mailbox::read_mailbox("team-lead", Some("alpha"));
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0].from, "reviewer");

        crate::utils::teammate::clear_dynamic_team_context();
        crate::utils::hooks::session_hooks::clear_all_session_hooks();
        let _ = std::fs::remove_dir_all(root);
    }

    /// A yield that finds the consumer gone ends the run with `Err`, which
    /// query.rs turns into `aborted_streaming` (CC: the generator is returned
    /// at that `yield`). The executor stops at the first undelivered progress,
    /// so the hook never starts.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_gone_consumer_ends_the_stop_hooks_with_err() {
        let marker =
            std::env::temp_dir().join(format!("cometix-stop-hook-gone-{}", uuid::Uuid::new_v4()));
        let config = stop_config(serde_json::json!([{
            "command": format!("touch '{}'", marker.display()),
            "timeout": 5
        }]));
        let (event_tx, event_rx) = async_channel::unbounded();
        drop(event_rx);
        let mut params = stop_hook_params_for_tests();
        params.event_tx = Some(event_tx.into());

        let result = handle_stop_hooks_with_config(params, &config, Vec::new()).await;

        assert_eq!(result, Err(()));
        assert!(!marker.exists(), "the hook must not have run");
    }

    /// CC `hooks.ts:3659-3667`: the last assistant message (per block), its
    /// text blocks joined by `\n`, JS-trimmed, absent when empty.
    #[test]
    fn last_assistant_message_follows_official_extraction() {
        let assistant = |content: Vec<AssistantContent>| AssistantMessage {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now(),
            content,
            model: None,
            stop_reason: None,
            usage: None,
        };
        let text = |text: &str| AssistantContent::Text(text.to_string().into());
        let thinking = AssistantContent::Thinking(crate::types::message::ThinkingBlockParam::new(
            "pondering",
            "",
        ));

        assert_eq!(
            last_assistant_message_text(&[], &[assistant(vec![text("\n\nDone.\n")])]).as_deref(),
            Some("Done.")
        );
        assert_eq!(
            last_assistant_message_text(
                &[],
                &[assistant(vec![text("a"), thinking.clone(), text("b")])]
            )
            .as_deref(),
            Some("a\nb")
        );
        // The last message decides; an earlier one's text is not used.
        assert_eq!(
            last_assistant_message_text(
                &[],
                &[assistant(vec![text("earlier")]), assistant(vec![thinking])]
            ),
            None
        );
        // No assistant message this iteration: the history's last one.
        assert_eq!(
            last_assistant_message_text(
                &[Message::Assistant(assistant(vec![text("from history")]))],
                &[]
            )
            .as_deref(),
            Some("from history")
        );
        assert_eq!(
            last_assistant_message_text(&[], &[assistant(vec![text("  ")])]),
            None
        );
    }

    /// No matched hook, nothing yielded: `hookCount` stays 0, so no summary.
    #[tokio::test]
    async fn no_matching_stop_hook_yields_nothing() {
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "SessionStart": [{ "matcher": "*", "hooks": [{ "command": "true", "timeout": 5 }] }]
        }))
        .unwrap();
        let config = registered_config(&config);
        let (event_tx, event_rx) = async_channel::unbounded();
        let mut params = stop_hook_params_for_tests();
        params.event_tx = Some(event_tx.into());

        let result = handle_stop_hooks_with_config(params, &config, Vec::new())
            .await
            .unwrap();

        assert_eq!(result, StopHookResult::default());
        assert!(drain(&event_rx).is_empty());
    }

    /// A Stop hook's JSON `systemMessage` is a `hook_system_message` attachment
    /// (`hooks.ts:2769-2780`), rendered "Stop says: …"; it used to be a bare
    /// system row.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_stop_hooks_system_message_is_an_attachment_like_official() {
        let config = stop_config(serde_json::json!([{
            "command": "printf '%s' '{\"systemMessage\":\"Remember the changelog\"}'",
            "timeout": 5
        }]));
        let (event_tx, event_rx) = async_channel::unbounded();
        let mut params = stop_hook_params_for_tests();
        params.event_tx = Some(event_tx.into());

        handle_stop_hooks_with_config(params, &config, Vec::new())
            .await
            .unwrap();

        let events = drain(&event_rx);
        assert!(yielded(&events).iter().any(|message| matches!(
            message,
            Message::Attachment(attachment) if matches!(
                &attachment.attachment,
                Attachment::HookSystemMessage { content, hook_name, hook_event, .. }
                    if content == "Remember the changelog" && hook_name == "Stop" && hook_event == "Stop"
            )
        )));
    }

    /// CC `stopHooks.ts:268-281, 324-326`: a hook that stops continuation
    /// yields `hook_stopped_continuation` (hookName `'Stop'`, the batch's
    /// toolUseID), and the result drops the blocking errors — but another
    /// hook's feedback was already yielded into the conversation, as in CC.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_stopping_hook_drops_the_blocking_errors_but_not_their_messages_like_official() {
        let config = stop_config(serde_json::json!([
            {
                "command": "printf '%s' '{\"continue\":false,\"stopReason\":\"Out of budget\"}'",
                "timeout": 5
            },
            { "command": "printf 'more tests' >&2; exit 2", "timeout": 5 }
        ]));
        let (event_tx, event_rx) = async_channel::unbounded();
        let mut params = stop_hook_params_for_tests();
        params.event_tx = Some(event_tx.into());

        let result = handle_stop_hooks_with_config(params, &config, Vec::new())
            .await
            .unwrap();

        assert!(result.prevent_continuation);
        assert!(result.blocking_errors.is_empty());
        let events = drain(&event_rx);
        let messages = yielded(&events);
        let summary = summary(&messages).unwrap();
        assert!(messages.iter().any(|message| matches!(
            message,
            Message::Attachment(attachment) if matches!(
                &attachment.attachment,
                Attachment::HookStoppedContinuation { message, hook_name, hook_event, tool_use_id }
                    if message == "Out of budget"
                        && hook_name == "Stop"
                        && hook_event == "Stop"
                        && summary.tool_use_id.as_deref() == Some(tool_use_id.as_str())
            )
        )));
        assert!(messages.iter().any(|message| meta_text(message)
            == Some("Stop hook feedback:\n[printf 'more tests' >&2; exit 2]: more tests")));
        assert!(summary.prevented_continuation);
        assert_eq!(summary.stop_reason.as_deref(), Some("Out of budget"));
        assert_eq!(
            summary.hook_errors,
            ["[printf 'more tests' >&2; exit 2]: more tests"]
        );
    }

    /// CC `stopHooks.ts:309-321`: hook errors raise the `stop-hook-error`
    /// notification; a clean run does not.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn hook_errors_raise_the_stop_hook_error_notification_like_official() {
        let notifications = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let context = {
            let notifications = notifications.clone();
            let mut context = ToolUseContext::default();
            context.add_notification = crate::tool::AddNotification(Some(std::sync::Arc::new(
                move |notification: crate::context::notifications::Notification| {
                    notifications.lock().unwrap().push(notification);
                },
            )));
            context
        };

        let mut params = stop_hook_params_for_tests();
        params.tool_use_context = context.clone();
        handle_stop_hooks_with_config(
            params,
            &stop_config(serde_json::json!([{ "command": "true", "timeout": 5 }])),
            Vec::new(),
        )
        .await
        .unwrap();
        assert!(notifications.lock().unwrap().is_empty());

        let mut params = stop_hook_params_for_tests();
        params.tool_use_context = context;
        handle_stop_hooks_with_config(
            params,
            &stop_config(serde_json::json!([{ "command": "exit 1", "timeout": 5 }])),
            Vec::new(),
        )
        .await
        .unwrap();
        let notifications = notifications.lock().unwrap();
        assert_eq!(notifications.len(), 1);
        assert_eq!(notifications[0].key, "stop-hook-error");
        assert_eq!(
            notifications[0].text,
            "Stop hook error occurred \u{00b7} ctrl+o to see"
        );
        assert_eq!(
            notifications[0].priority,
            crate::context::notifications::NotificationPriority::Immediate
        );
    }

    fn stop_hook_params_for_tests() -> StopHookParams {
        StopHookParams {
            messages_for_query: Vec::new(),
            assistant_messages: vec![AssistantMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![AssistantContent::Text("last assistant".to_string().into())],
                model: None,
                stop_reason: None,
                usage: None,
            }],
            system_prompt: Vec::new(),
            user_context: std::collections::BTreeMap::new(),
            system_context: std::collections::BTreeMap::new(),
            tool_use_context: ToolUseContext::default(),
            query_source: QuerySource::Prompt,
            stop_hook_active: None,
            event_tx: None,
        }
    }

    #[tokio::test]
    async fn handle_stop_hooks_with_config_emits_spinner_progress_events() {
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "Stop": [{
                "matcher": "*",
                "hooks": [
                    { "command": "printf first", "timeout": 5, "status": "Cleaning up" },
                    { "command": "printf second", "timeout": 5 }
                ]
            }]
        }))
        .unwrap();
        let config = registered_config(&config);
        let (event_tx, event_rx) = async_channel::unbounded();
        let mut params = stop_hook_params_for_tests();
        params.event_tx = Some(event_tx.into());

        handle_stop_hooks_with_config(params, &config, Vec::new())
            .await
            .unwrap();
        let events = drain(&event_rx);

        assert_eq!(
            summary(&yielded(&events)).map(|summary| summary.hook_count),
            Some(2)
        );
        let events = events
            .into_iter()
            .filter(|event| matches!(event, QueryEvent::StopHookProgress(_)))
            .collect::<Vec<_>>();
        assert!(matches!(
            &events[0],
            crate::query::QueryEvent::StopHookProgress(
                crate::query::StopHookProgressEvent::Started {
                    hook_event,
                    status_message: Some(status_message),
                    total: 2,
                    ..
                }
            ) if hook_event == "Stop" && status_message == "Cleaning up"
        ));
        assert!(
            events
                .iter()
                .filter(|event| matches!(
                    event,
                    crate::query::QueryEvent::StopHookProgress(
                        crate::query::StopHookProgressEvent::Completed { .. }
                    )
                ))
                .count()
                == 2
        );
        assert!(matches!(
            events.last(),
            Some(crate::query::QueryEvent::StopHookProgress(
                crate::query::StopHookProgressEvent::Finished { .. }
            ))
        ));
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn handle_stop_hooks_with_config_runs_the_hooks_when_stop_hook_active() {
        // CC never skips the Stop hooks on `stopHookActive`: it hands the flag
        // to them (`stopHooks.ts:184`, `hooks.ts:3674/3683`). The documented
        // hook ends the turn once it reads `stop_hook_active: true`, and
        // blocks otherwise.
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "Stop": [{
                "matcher": "*",
                "hooks": [{
                    "command": "grep -q '\"stop_hook_active\":true' && exit 0; printf 'once more' >&2; exit 2",
                    "timeout": 5
                }]
            }]
        }))
        .unwrap();
        let config = registered_config(&config);

        let (event_tx, event_rx) = async_channel::unbounded();
        let mut active = stop_hook_params_for_tests();
        active.stop_hook_active = Some(true);
        active.event_tx = Some(event_tx.into());
        let result = handle_stop_hooks_with_config(active, &config, vec![])
            .await
            .unwrap();
        assert!(result.blocking_errors.is_empty());
        assert_eq!(
            summary(&yielded(&drain(&event_rx))).map(|summary| summary.hook_count),
            Some(1),
            "the hook ran"
        );

        let result = handle_stop_hooks_with_config(stop_hook_params_for_tests(), &config, vec![])
            .await
            .unwrap();
        assert_eq!(result.blocking_errors.len(), 1);
    }

    #[tokio::test]
    async fn handle_stop_hooks_with_config_executes_configured_stop_hook_blocking_result() {
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "Stop": [{
                "matcher": "*",
                "hooks": [{
                    "command": "printf '%s' '{\"decision\":\"block\",\"reason\":\"Stop says no\"}'",
                    "timeout": 5
                }]
            }]
        }))
        .unwrap();
        let config = registered_config(&config);

        let (event_tx, event_rx) = async_channel::unbounded();
        let mut params = stop_hook_params_for_tests();
        params.event_tx = Some(event_tx.into());
        let result = handle_stop_hooks_with_config(params, &config, vec![])
            .await
            .unwrap();

        assert_eq!(result.blocking_errors.len(), 1);
        // CC marks it `isMeta` so the render list hides it.
        assert_eq!(
            meta_text(&result.blocking_errors[0]),
            Some("Stop hook feedback:\nStop says no")
        );
        // `processHookJSONOutput`'s message is yielded too (`hooks.ts:710-718`),
        // and reaches the model on the next turn as a blocking-error reminder.
        let events = drain(&event_rx);
        assert!(yielded(&events).iter().any(|message| matches!(
            message,
            Message::Attachment(attachment) if matches!(
                &attachment.attachment,
                Attachment::HookBlockingError { blocking_error, hook_name, .. }
                    if blocking_error.blocking_error == "Stop says no" && hook_name == "Stop"
            )
        )));
    }

    /// The exit-code convention: a Stop hook that exits 2 blocks with its
    /// stderr (`hooks.ts:2648-2667`, `[${command}]: ${stderr}`), which goes
    /// back to the model as Stop hook feedback (`stopHooks.ts:257-266`) — the
    /// "keep working" hook. Exit 2 used to be reported as a non-blocking
    /// error, so the turn simply ended.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn an_exit_two_stop_hook_feeds_its_stderr_back_like_official() {
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "Stop": [{
                "matcher": "*",
                "hooks": [{
                    "command": "printf 'tests still fail' >&2; exit 2",
                    "timeout": 5
                }]
            }]
        }))
        .unwrap();
        let config = registered_config(&config);

        let result = handle_stop_hooks_with_config(stop_hook_params_for_tests(), &config, vec![])
            .await
            .unwrap();

        assert!(!result.prevent_continuation);
        assert_eq!(result.blocking_errors.len(), 1);
        assert_eq!(
            meta_text(&result.blocking_errors[0]),
            Some("Stop hook feedback:\n[printf 'tests still fail' >&2; exit 2]: tests still fail"),
            "{:?}",
            result.blocking_errors
        );
    }

    /// CC `stopHooks.ts:224-229`: a non-blocking error's attachment text joins
    /// the summary's errors and counts as output, whether it came from an
    /// exit code or from JSON the schema rejects.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn non_blocking_stop_hook_errors_reach_the_summary_like_official() {
        let config: HooksConfig = serde_json::from_value(serde_json::json!({
            "Stop": [{
                "matcher": "*",
                "hooks": [
                    {"command": "exit 1", "timeout": 5},
                    {"command": "printf '%s' '{\"continue\":\"no\"}'", "timeout": 5}
                ]
            }]
        }))
        .unwrap();
        let config = registered_config(&config);

        let (event_tx, event_rx) = async_channel::unbounded();
        let mut params = stop_hook_params_for_tests();
        params.event_tx = Some(event_tx.into());
        handle_stop_hooks_with_config(params, &config, vec![])
            .await
            .unwrap();

        let summary = summary(&yielded(&drain(&event_rx))).expect("a summary");
        let hook_errors = summary.hook_errors;
        assert!(summary.has_output);
        assert_eq!(hook_errors.len(), 2, "{hook_errors:?}");
        assert_eq!(
            hook_errors[0],
            "Failed with non-blocking status code: No stderr output"
        );
        assert!(
            hook_errors[1].starts_with("JSON validation failed: "),
            "{hook_errors:?}"
        );
    }

    /// Maps to: CC `query/stopHooks.ts:283-294`. An abort while a hook runs
    /// kills it, and the consumer yields the interruption, skips the summary
    /// and returns `{ blockingErrors: [], preventContinuation: true }` — the
    /// second hook would block, and feeding that back would continue exactly
    /// the turn the user just interrupted. Unlike query.ts's two sites, CC
    /// applies no `reason !== 'interrupt'` guard here.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn abort_during_stop_hooks_drops_blocking_errors_and_marks_the_interrupt() {
        let config = stop_config(serde_json::json!([
            { "command": "sleep 30", "timeout": 60 },
            { "command": "printf 'more' >&2; exit 2", "timeout": 5 }
        ]));
        let (event_tx, event_rx) = async_channel::unbounded();
        let mut params = stop_hook_params_for_tests();
        params.event_tx = Some(event_tx.into());
        // The context carries the actor's controller (query.rs
        // `loop_local_tool_use_context`), which is what the REPL aborts.
        let abort = params.tool_use_context.abort_controller.clone();

        let run = handle_stop_hooks_with_config(params, &config, Vec::new());
        // The user interrupts once the hooks have been announced.
        let interrupt = async {
            let mut seen = Vec::new();
            while let Ok(event) = event_rx.recv().await {
                let started = matches!(
                    event,
                    QueryEvent::StopHookProgress(
                        super::super::StopHookProgressEvent::Started { .. }
                    )
                );
                seen.push(event);
                if started {
                    abort.abort();
                    break;
                }
            }
            seen
        };
        let (result, mut events) = tokio::join!(run, interrupt);
        let result = result.unwrap();
        events.extend(drain(&event_rx));

        assert!(
            result.blocking_errors.is_empty(),
            "CC returns `blockingErrors: []` on abort"
        );
        assert!(result.prevent_continuation);
        let messages = yielded(&events);
        assert!(matches!(
            messages.first(),
            Some(Message::Attachment(attachment))
                if matches!(attachment.attachment, Attachment::HookCancelled { .. })
        ));
        assert!(
            matches!(
                messages.last(),
                Some(Message::User(user)) if user.content.iter().any(|content| matches!(
                    content,
                    crate::types::message::UserContent::Text(text)
                        if text == crate::utils::messages::INTERRUPT_MESSAGE
                ))
            ),
            "the interruption marker must reach the transcript"
        );
        assert!(
            summary(&messages).is_none(),
            "CC returns before the summary"
        );
    }

    /// An abort that lands before the batch starts: `executeHooks` returns
    /// before its first yield (`hooks.ts:2015-2017`), so the consumer's loop
    /// body — the abort check included — never runs.
    #[tokio::test]
    async fn an_abort_before_the_stop_hooks_start_yields_nothing() {
        let config = stop_config(serde_json::json!([{ "command": "true", "timeout": 5 }]));
        let (event_tx, event_rx) = async_channel::unbounded();
        let mut params = stop_hook_params_for_tests();
        params.event_tx = Some(event_tx.into());
        params.tool_use_context.abort_controller.abort();

        let result = handle_stop_hooks_with_config(params, &config, Vec::new())
            .await
            .unwrap();

        assert_eq!(result, StopHookResult::default());
        assert!(drain(&event_rx).is_empty());
    }

    /// Maps to: CC `utils/hooks.ts:2003` — `executeHooks` keys the config on
    /// `toolUseContext?.agentId ?? getSessionId()`, and `query/stopHooks.ts:186`
    /// is what hands it the context. Both arms matter: a subagent Stop pass must
    /// see the hooks that agent registered, and the main thread's must see the
    /// main session's.
    ///
    /// Old shape: `load_hooks_config()` on its own, which owns only the settings
    /// and registered channels — so the table came back WITHOUT either session's
    /// hooks and `get_matching_hooks` matched nothing. A silent skip, not a hang.
    #[test]
    fn stop_hooks_config_merges_the_agents_own_session_hooks_then_the_main_sessions() {
        use crate::services::hooks::{HookCommand, HookEvent};
        use crate::utils::hooks::session_hooks;

        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _managed = crate::services::hooks::test_support::ManagedSettingsGuard::install(None);
        let hook = |command: &str| HookCommand {
            command: command.to_string(),
            shell: None,
            timeout: Some(5.0),
            condition: None,
            status: None,
            once: None,
            is_async: None,
            async_rewake: None,
        };
        let main_session = crate::bootstrap::state::get_session_id();

        session_hooks::clear_all_session_hooks();
        session_hooks::add_session_hook("agent-stop", HookEvent::Stop, "", hook("echo agent stop"));
        session_hooks::add_session_hook(&main_session, HookEvent::Stop, "", hook("echo main stop"));

        let agent_context = ToolUseContext::default().with_agent_id(Some("agent-stop".to_string()));
        let agent_config = stop_hooks_config(&agent_context);
        let main_config = stop_hooks_config(&ToolUseContext::default());
        session_hooks::clear_all_session_hooks();

        let commands = |config: &RegisteredHooks| -> Vec<String> {
            config
                .get("Stop")
                .map(|entries| {
                    entries
                        .iter()
                        .flat_map(|entry| entry.hooks.iter())
                        .filter_map(|hook| match hook {
                            crate::schemas::hooks::RegisteredHook::Command(command) => {
                                Some(command.command.clone())
                            }
                            crate::schemas::hooks::RegisteredHook::Callback(_)
                            | crate::schemas::hooks::RegisteredHook::Function(_) => None,
                        })
                        .collect()
                })
                .unwrap_or_default()
        };

        assert_eq!(commands(&agent_config), vec!["echo agent stop".to_string()]);
        assert_eq!(commands(&main_config), vec!["echo main stop".to_string()]);
    }

    #[tokio::test]
    async fn handle_stop_hooks_is_side_effect_free_noop_under_unit_tests() {
        let result = handle_stop_hooks(stop_hook_params_for_tests()).await;

        assert_eq!(result, Ok(StopHookResult::default()));
    }

    /// CC `stopHooks.ts:139`: `void executePromptSuggestion(...)` outlives the
    /// turn and keeps the caller's async context. Spawned from a runtime like
    /// the query actor's, the work still runs to its end after that runtime
    /// is shut down — as the actor's is when the turn ends — and sees the
    /// workload of the scope it was spawned from. Were it cancelled, its
    /// sender would drop and the receive below would fail at once.
    #[test]
    fn the_prompt_suggestion_outlives_the_query_runtime_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let (release_tx, release_rx) = async_channel::bounded::<()>(1);
        let (done_tx, done_rx) = std::sync::mpsc::channel::<Option<String>>();
        let query_runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        query_runtime.block_on(crate::utils::workload_context::run_with_workload(
            Some("cron".to_string()),
            || async {
                execute_prompt_suggestion_in_background(
                    CacheSafeParams {
                        system_prompt: Vec::new(),
                        user_context: Default::default(),
                        system_context: Default::default(),
                        tool_use_context: ToolUseContext::default(),
                        fork_context_messages: std::sync::Arc::new(Vec::new()),
                    },
                    move |_| async move {
                        let _ = release_rx.recv().await;
                        let _ = done_tx.send(crate::utils::workload_context::get_workload());
                    },
                );
            },
        ));
        // The turn ends: the query's runtime goes, cancelling its tasks.
        query_runtime.shutdown_timeout(std::time::Duration::from_millis(100));
        // A cancelled task has dropped the receiver; the receive below then
        // reports it.
        let _ = release_tx.send_blocking(());

        assert_eq!(done_rx.recv().unwrap(), Some("cron".to_string()));
    }
}
