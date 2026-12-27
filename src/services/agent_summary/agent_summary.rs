//! Maps to: CC `services/AgentSummary/agentSummary.ts`, the whole file:
//! periodic background summarization for coordinator mode sub-agents.
//!
//! Forks the sub-agent's conversation every ~30s using runForkedAgent()
//! to generate a 1-2 sentence progress summary. The summary is stored
//! on AgentProgress for UI display.
//!
//! Cache sharing: uses the same CacheSafeParams as the parent agent
//! to share the prompt cache. Tools are kept in the request for cache
//! key matching but denied via canUseTool callback.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::state::store::AppStore;
use crate::tool::AbortController;
use crate::types::message::{AssistantContent, Message};
use crate::utils::debug::log_for_debugging;
use crate::utils::forked_agent::CacheSafeParams;
use crate::utils::string_utils::JsTrim as _;

/// Maps to: CC `agentSummary.ts:26`.
const SUMMARY_INTERVAL_MS: u64 = 30_000;

/// Maps to: CC `agentSummary.ts:28-44` `buildSummaryPrompt`.
fn build_summary_prompt(previous_summary: Option<&str>) -> String {
    let prev_line = previous_summary
        .filter(|previous| !previous.is_empty())
        .map(|previous| format!("\nPrevious: \"{previous}\" — say something NEW.\n"))
        .unwrap_or_default();

    format!(
        "Describe your most recent action in 3-5 words using present tense (-ing). Name the file or function, not the branch. Do not use tools.
{prev_line}
Good: \"Reading runAgent.ts\"
Good: \"Fixing null check in validate.ts\"
Good: \"Running auth module tests\"
Good: \"Adding retry logic to fetchUser\"

Bad (past tense): \"Analyzed the branch diff\"
Bad (too vague): \"Investigating the issue\"
Bad (too long): \"Reviewing full branch diff and AgentTool.tsx integration\"
Bad (branch name): \"Analyzed adam/background-summary branch diff\""
    )
}

/// Maps to: CC `agentSummary.ts:56-58`, the locals `startAgentSummarization`'s
/// closure keeps (`taskId` from `:47`): `stopped`, the running summary's
/// abort controller, and the timer `stop` clears.
struct SummarizationState {
    task_id: String,
    stopped: AtomicBool,
    /// Held while `stopped` is set and while a summary is checked and
    /// written: `stop` runs on the caller's thread, the loop on the process
    /// runtime, and CC's single thread lets no `stop()` fall between the
    /// check (`:121`) and the write (`:140`).
    stop_gate: Mutex<()>,
    summary_abort_controller: Mutex<Option<AbortController>>,
    /// `clearTimeout(timeoutId)`: wakes the pending timer so it ends.
    timer: tokio::sync::Notify,
}

/// CC `{ stop }`, what `startAgentSummarization` returns. Dropping it is
/// `stop()`, as dropping a `KeybindingChangeSubscription` unsubscribes: a
/// caller stops it where CC calls `stop`, and a run whose future is dropped
/// mid-way stops its summaries with it, where CC's `finally` runs.
pub struct AgentSummarization {
    state: Arc<SummarizationState>,
}

impl AgentSummarization {
    /// CC `stop()`.
    pub fn stop(self) {
        drop(self);
    }
}

impl Drop for AgentSummarization {
    /// Maps to: CC `agentSummary.ts:162-173` `stop`.
    fn drop(&mut self) {
        log_for_debugging(&format!(
            "[AgentSummary] Stopping summarization for {}",
            self.state.task_id
        ));
        {
            let _gate = self
                .state
                .stop_gate
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            self.state.stopped.store(true, Ordering::SeqCst);
        }
        self.state.timer.notify_one();
        if let Some(abort_controller) = self
            .state
            .summary_abort_controller
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            abort_controller.abort();
        }
    }
}

/// Maps to: CC `agentSummary.ts:46-179` `startAgentSummarization`: a summary
/// every 30 seconds, the timer reset on completion (not initiation) so two
/// never overlap, until `stop`. The loop runs to its end on the process
/// runtime, in the caller's stores (PORTING A5), as CC's timers do.
pub fn start_agent_summarization(
    task_id: &str,
    agent_id: &str,
    cache_safe_params: CacheSafeParams,
    store: AppStore,
) -> AgentSummarization {
    // Drop forkContextMessages from the closure — runSummary rebuilds it each
    // tick from getAgentTranscript(). Without this, the original fork messages
    // (passed from AgentTool.tsx) are pinned for the lifetime of the timer.
    let base_params = CacheSafeParams {
        fork_context_messages: Arc::new(Vec::new()),
        ..cache_safe_params
    };
    let state = Arc::new(SummarizationState {
        task_id: task_id.to_string(),
        stopped: AtomicBool::new(false),
        stop_gate: Mutex::new(()),
        summary_abort_controller: Mutex::new(None),
        timer: tokio::sync::Notify::new(),
    });
    let runner = Arc::clone(&state);
    let agent_id = agent_id.to_string();
    drop(crate::utils::process_runtime::run_to_end(async move {
        let mut previous_summary: Option<String> = None;
        // Start the first timer
        loop {
            // `scheduleNext`: `setTimeout(runSummary, SUMMARY_INTERVAL_MS)`.
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_millis(SUMMARY_INTERVAL_MS)) => {}
                _ = runner.timer.notified() => {}
            }
            if runner.stopped.load(Ordering::SeqCst) {
                return;
            }
            run_summary(
                &runner,
                &agent_id,
                &base_params,
                &store,
                &mut previous_summary,
            )
            .await;
            // Reset timer on completion (not initiation) to prevent overlapping summaries
            if runner.stopped.load(Ordering::SeqCst) {
                return;
            }
        }
    }));
    AgentSummarization { state }
}

/// Maps to: CC `agentSummary.ts:61-155` `runSummary`.
async fn run_summary(
    state: &SummarizationState,
    agent_id: &str,
    base_params: &CacheSafeParams,
    store: &AppStore,
    previous_summary: &mut Option<String>,
) {
    let task_id = state.task_id.as_str();
    log_for_debugging(&format!("[AgentSummary] Timer fired for agent {agent_id}"));

    let summarized: anyhow::Result<()> = async {
        // Read current messages from transcript
        let transcript_path = crate::utils::session_storage::get_agent_transcript_path(agent_id);
        let read_agent_id = agent_id.to_string();
        let read_async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
        let transcript = tokio::task::spawn_blocking(move || {
            read_async_context.sync_scope(|| {
                crate::utils::session_storage::get_agent_transcript_from_path(
                    &transcript_path,
                    &read_agent_id,
                )
            })
        })
        .await?;
        let message_count = transcript
            .as_ref()
            .map_or(0, |transcript| transcript.messages.len());
        let Some(transcript) = transcript.filter(|_| message_count >= 3) else {
            // Not enough context yet — finally block will schedule next attempt
            log_for_debugging(&format!(
                "[AgentSummary] Skipping summary for {task_id}: not enough messages ({message_count})"
            ));
            return Ok(());
        };

        // Filter to clean message state
        let clean_messages =
            crate::tools::agent_tool::run_agent::filter_incomplete_tool_calls(&transcript.messages);

        // Build fork params with current messages
        log_for_debugging(&format!(
            "[AgentSummary] Forking for summary, {} messages in context",
            clean_messages.len()
        ));
        let fork_params = CacheSafeParams {
            fork_context_messages: Arc::new(clean_messages),
            ..base_params.clone()
        };

        // Create abort controller for this summary
        let summary_abort_controller = AbortController::default();
        *state
            .summary_abort_controller
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(summary_abort_controller.clone());

        // Deny tools via callback, NOT by passing tools:[] - that busts cache
        let can_use_tool = crate::tool::CanUseToolCallback::new(|_, _, _, _, _, _| {
            crate::types::permissions::PermissionDecision::Deny {
                message: "No tools needed for summary".to_string(),
                decision_reason: crate::types::permissions::PermissionDecisionReason::Other {
                    reason: "summary only".to_string(),
                },
                tool_use_id: None,
            }
        });

        // DO NOT set maxOutputTokens here. The fork piggybacks on the main
        // thread's prompt cache by sending identical cache-key params (system,
        // tools, model, messages prefix, thinking config). Setting maxOutputTokens
        // would clamp budget_tokens, creating a thinking config mismatch that
        // invalidates the cache.
        //
        // ContentReplacementState is cloned by default in createSubagentContext
        // from forkParams.toolUseContext (the subagent's LIVE state captured at
        // onCacheSafeParams time). No explicit override needed.
        let result = crate::utils::forked_agent::run_forked_agent(
            crate::utils::forked_agent::ForkedAgentParams {
                prompt_messages: vec![Message::User(crate::utils::messages::create_user_message(
                    build_summary_prompt(previous_summary.as_deref()),
                ))],
                cache_safe_params: fork_params,
                can_use_tool,
                query_source: crate::constants::query_source::QuerySource::AgentSummary,
                fork_label: "agent_summary".to_string(),
                overrides: Some(crate::utils::forked_agent::SubagentContextOverrides {
                    abort_controller: Some(summary_abort_controller),
                    ..Default::default()
                }),
                max_output_tokens: None,
                max_turns: None,
                on_message: None,
                on_progress: None,
                skip_cache_write: false,
                skip_transcript: true,
            },
        )
        .await?;

        // From the check to the write, as CC's one synchronous stretch.
        let _gate = state
            .stop_gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if state.stopped.load(Ordering::SeqCst) {
            return Ok(());
        }

        // Extract summary text from result
        for message in &result.messages {
            let Message::Assistant(message) = message else {
                continue;
            };
            // Skip API error messages
            if message
                .identity()
                .is_some_and(|identity| identity.is_api_error_message)
            {
                log_for_debugging(&format!(
                    "[AgentSummary] Skipping API error message for {task_id}"
                ));
                continue;
            }
            let text_block = message.content.iter().find_map(|block| match block {
                AssistantContent::Text(block) => Some(block.text.as_str()),
                _ => None,
            });
            if let Some(summary_text) = text_block
                .map(|text| text.js_trim())
                .filter(|text| !text.is_empty())
            {
                log_for_debugging(&format!(
                    "[AgentSummary] Summary result for {task_id}: {summary_text}"
                ));
                *previous_summary = Some(summary_text.to_string());
                crate::tasks::local_agent_task::update_agent_summary(task_id, summary_text, store);
                break;
            }
        }
        Ok(())
    }
    .await;

    if let Err(error) = summarized {
        if !state.stopped.load(Ordering::SeqCst) {
            let (name, message) = crate::utils::errors::js_error_name_and_message(&error);
            crate::utils::log::log_error(crate::utils::log::LogError::named(name, message));
        }
    }
    *state
        .summary_abort_controller
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;
}
