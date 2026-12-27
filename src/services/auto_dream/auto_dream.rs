//! Maps to: CC `services/autoDream/autoDream.ts`: background memory
//! consolidation. Fires the /dream prompt as a forked subagent when
//! time-gate passes AND enough sessions have accumulated.
//!
//! Gate order (cheapest first):
//!   1. Time: hours since lastConsolidatedAt >= minHours (one stat)
//!   2. Sessions: transcript count with mtime > lastConsolidatedAt >= minSessions
//!   3. Lock: no other process mid-consolidation
//!
//! CC keeps the runner's state in initAutoDream()'s closure, so each call
//! starts afresh; here the runner holds it and initAutoDream() replaces the
//! runner.

use std::sync::{Arc, Mutex, PoisonError};

use crate::tool::AppendSystemMessage;
use crate::types::message::{AssistantContent, Message, SystemMessage};
use crate::utils::debug::log_for_debugging;
use crate::utils::hooks::post_sampling_hooks::REPLHookContext;
use crate::utils::zod::javascript_number_to_string;

use super::config::is_auto_dream_enabled;
use super::consolidation_lock::{
    list_sessions_touched_since, read_last_consolidated_at, rollback_consolidation_lock,
    try_acquire_consolidation_lock,
};
use super::consolidation_prompt::build_consolidation_prompt;

/// Maps to: CC `autoDream.ts:56` — scan throttle: when time-gate passes but
/// session-gate doesn't, the lock mtime doesn't advance, so the time-gate
/// keeps passing every turn.
const SESSION_SCAN_INTERVAL_MS: f64 = 10.0 * 60.0 * 1000.0;

/// Maps to: CC `autoDream.ts:58-61` `AutoDreamConfig`.
struct AutoDreamConfig {
    min_hours: f64,
    min_sessions: f64,
}

/// Maps to: CC `autoDream.ts:63-66` `DEFAULTS`.
const DEFAULTS: AutoDreamConfig = AutoDreamConfig {
    min_hours: 24.0,
    min_sessions: 5.0,
};

/// `Date.now()`.
fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |since| since.as_millis() as f64)
}

/// JS `Math.round`: the nearest integer, halves toward +∞.
fn math_round(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

/// Maps to: CC `autoDream.ts:73-93` `getConfig`: thresholds from
/// tengu_onyx_plover. The enabled gate lives in config.ts
/// (isAutoDreamEnabled); this returns only the scheduling knobs. Defensive
/// per-field validation since GB cache can return stale wrong-type values.
///
/// GrowthBook is not attached here: `tengu_onyx_plover` is frozen at CC's
/// fallback, null, as its `enabled` is (`FeatureFlag::AutoDream`), so the
/// thresholds are the defaults.
fn get_config() -> AutoDreamConfig {
    let raw: Option<serde_json::Value> = None;
    let field = |key: &str, default: f64| {
        raw.as_ref()
            .and_then(|raw| raw.get(key))
            .and_then(serde_json::Value::as_f64)
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or(default)
    };
    AutoDreamConfig {
        min_hours: field("minHours", DEFAULTS.min_hours),
        min_sessions: field("minSessions", DEFAULTS.min_sessions),
    }
}

/// Maps to: CC `autoDream.ts:95-100` `isGateOpen`.
fn is_gate_open() -> bool {
    if crate::bootstrap::state::get_kairos_active() {
        return false; // KAIROS mode uses disk-skill dream
    }
    if crate::bootstrap::state::get_is_remote_mode() {
        return false;
    }
    if !crate::memdir::paths::is_auto_memory_enabled() {
        return false;
    }
    is_auto_dream_enabled()
}

/// Maps to: CC `autoDream.ts:105-107` `isForced`: an ant-build-only test
/// override. Bypasses enabled/time/session gates but NOT the lock (so
/// repeated turns don't pile up dreams) or the memory-dir precondition.
/// Still scans sessions so the prompt's session-hint is populated.
fn is_forced() -> bool {
    false
}

/// CC `initAutoDream`'s closure: the runner and the scan time it keeps.
struct AutoDreamRunner {
    last_session_scan_at: Mutex<f64>,
}

/// Maps to: CC `autoDream.ts:111-116` `runner`, null until `initAutoDream`.
static RUNNER: Mutex<Option<Arc<AutoDreamRunner>>> = Mutex::new(None);

/// Maps to: CC `autoDream.ts:122-273` `initAutoDream`: call once at startup
/// (from backgroundHousekeeping alongside initExtractMemories), or per-test
/// for a fresh closure.
pub fn init_auto_dream() {
    *RUNNER.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(AutoDreamRunner {
        last_session_scan_at: Mutex::new(0.0),
    }));
}

impl AutoDreamRunner {
    /// Maps to: CC `autoDream.ts:125-272` `runAutoDream`.
    async fn run(&self, context: REPLHookContext, append_system_message: AppendSystemMessage) {
        let cfg = get_config();
        let force = is_forced();
        if !force && !is_gate_open() {
            return;
        }

        // --- Time gate ---
        // `readLastConsolidatedAt` turns a failed stat into 0, so the catch
        // around it never runs.
        let last_at = read_last_consolidated_at().await;
        let hours_since = (now_ms() - last_at) / 3_600_000.0;
        if !force && hours_since < cfg.min_hours {
            return;
        }

        // --- Scan throttle ---
        {
            let mut last_session_scan_at = self
                .last_session_scan_at
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let since_scan_ms = now_ms() - *last_session_scan_at;
            if !force && since_scan_ms < SESSION_SCAN_INTERVAL_MS {
                log_for_debugging(&format!(
                    "[autoDream] scan throttle — time-gate passed but last scan was {}s ago",
                    javascript_number_to_string(math_round(since_scan_ms / 1000.0))
                ));
                return;
            }
            *last_session_scan_at = now_ms();
        }

        // --- Session gate ---
        // `listSessionsTouchedSince` lists none for a directory it cannot
        // read, so the catch around it never runs either.
        let session_ids = list_sessions_touched_since(last_at).await;
        // Exclude the current session (its mtime is always recent).
        let current_session = crate::bootstrap::state::get_session_id();
        let session_ids: Vec<String> = session_ids
            .into_iter()
            .filter(|id| *id != current_session)
            .collect();
        if !force && (session_ids.len() as f64) < cfg.min_sessions {
            log_for_debugging(&format!(
                "[autoDream] skip — {} sessions since last consolidation, need {}",
                session_ids.len(),
                javascript_number_to_string(cfg.min_sessions)
            ));
            return;
        }

        // --- Lock ---
        // Under force, skip acquire entirely — use the existing mtime so
        // kill's rollback is a no-op (rewinds to where it already is).
        // The lock file stays untouched; next non-force turn sees it as-is.
        let prior_mtime = if force {
            last_at
        } else {
            match try_acquire_consolidation_lock().await {
                Ok(Some(prior_mtime)) => prior_mtime,
                Ok(None) => return,
                Err(error) => {
                    log_for_debugging(&format!("[autoDream] lock acquire failed: {error}"));
                    return;
                }
            }
        };

        log_for_debugging(&format!(
            "[autoDream] firing — {}h since last, {} sessions to review",
            ryu_js::Buffer::new().format_to_fixed(hours_since, 1),
            session_ids.len()
        ));
        crate::services::analytics::log_event(
            "tengu_auto_dream_fired",
            serde_json::json!({
                "hours_since": math_round(hours_since),
                "sessions_since": session_ids.len(),
            }),
        );

        let store = context.tool_use_context.app_store.store_for_tasks();
        let abort_controller = crate::tool::AbortController::default();
        let task_id = crate::tasks::dream_task::register_dream_task(
            &store,
            session_ids.len(),
            prior_mtime,
            abort_controller.clone(),
        );

        let memory_root =
            crate::memdir::memdir::display_memory_dir(&crate::memdir::paths::get_auto_mem_path());
        let transcript_dir = crate::utils::session_storage::get_project_dir(
            &crate::bootstrap::state::get_original_cwd().to_string_lossy(),
        )
        .display()
        .to_string();
        // Tool constraints note goes in `extra`, not the shared prompt body —
        // manual /dream runs in the main loop with normal permissions and this
        // would be misleading there.
        let extra = format!(
            "\n\n**Tool constraints for this run:** Bash is restricted to read-only commands (`ls`, `find`, `grep`, `cat`, `stat`, `wc`, `head`, `tail`, and similar). Anything that writes, redirects to a file, or modifies state will be denied. Plan your exploration with this in mind — no need to probe.\n\nSessions since last consolidation ({}):\n{}",
            session_ids.len(),
            session_ids
                .iter()
                .map(|id| format!("- {id}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let prompt = build_consolidation_prompt(&memory_root, &transcript_dir, &extra);

        let result = crate::utils::forked_agent::run_forked_agent(
            crate::utils::forked_agent::ForkedAgentParams {
                prompt_messages: vec![Message::User(crate::utils::messages::create_user_message(
                    prompt,
                ))],
                cache_safe_params: crate::utils::forked_agent::create_cache_safe_params(
                    crate::utils::forked_agent::CacheSafeParamsContext {
                        messages: context.messages.clone(),
                        system_prompt: context.system_prompt.clone(),
                        user_context: context.user_context.clone(),
                        system_context: context.system_context.clone(),
                        tool_use_context: context.tool_use_context.clone(),
                    },
                ),
                can_use_tool:
                    crate::services::extract_memories::extract_memories::create_auto_mem_can_use_tool(
                        &memory_root,
                    ),
                query_source: crate::constants::query_source::QuerySource::AutoDream,
                fork_label: "auto_dream".to_string(),
                overrides: Some(crate::utils::forked_agent::SubagentContextOverrides {
                    abort_controller: Some(abort_controller.clone()),
                    ..Default::default()
                }),
                max_output_tokens: None,
                max_turns: None,
                on_message: Some(make_dream_progress_watcher(task_id.clone(), store.clone())),
                on_progress: None,
                skip_cache_write: false,
                skip_transcript: true,
            },
        )
        .await;

        match result {
            Ok(result) => {
                crate::tasks::dream_task::complete_dream_task(&task_id, &store);
                // Inline completion summary in the main transcript (same surface as
                // extractMemories's "Saved N memories" message).
                let app_state = context.tool_use_context.get_app_state();
                let files_touched = app_state
                    .tasks
                    .get(&task_id)
                    .and_then(|task| crate::tasks::dream_task::is_dream_task(task))
                    .map(|task| task.files_touched.clone())
                    .unwrap_or_default();
                if append_system_message.is_set() && !files_touched.is_empty() {
                    let mut message =
                        crate::utils::messages::create_memory_saved_message(files_touched);
                    if let SystemMessage::MemorySaved { verb, .. } = &mut message {
                        *verb = Some("Improved".to_string());
                    }
                    append_system_message.call(message);
                }
                log_for_debugging(&format!(
                    "[autoDream] completed — cache: read={} created={}",
                    result.total_usage.cache_read_input_tokens,
                    result.total_usage.cache_creation_input_tokens
                ));
                crate::services::analytics::log_event(
                    "tengu_auto_dream_completed",
                    serde_json::json!({
                        "cache_read": result.total_usage.cache_read_input_tokens,
                        "cache_created": result.total_usage.cache_creation_input_tokens,
                        "output": result.total_usage.output_tokens,
                        "sessions_reviewed": session_ids.len(),
                    }),
                );
            }
            Err(error) => {
                // If the user killed from the bg-tasks dialog, DreamTask.kill already
                // aborted, rolled back the lock, and set status=killed. Don't overwrite
                // or double-rollback.
                if abort_controller.is_aborted() {
                    log_for_debugging("[autoDream] aborted by user");
                    return;
                }
                log_for_debugging(&format!(
                    "[autoDream] fork failed: {}",
                    crate::utils::errors::js_error_name_and_message(&error).1
                ));
                crate::services::analytics::log_event(
                    "tengu_auto_dream_failed",
                    serde_json::json!({}),
                );
                crate::tasks::dream_task::fail_dream_task(&task_id, &store);
                // Rewind mtime so time-gate passes again. Scan throttle is the backoff.
                rollback_consolidation_lock(prior_mtime).await;
            }
        }
    }
}

/// Maps to: CC `autoDream.ts:281-313` `makeDreamProgressWatcher`: watch the
/// forked agent's messages. For each assistant turn, extracts any text
/// blocks (the agent's reasoning/summary — what the user wants to see) and
/// collapses tool_use blocks to a count. Edit/Write file_paths are collected
/// for phase-flip + the inline completion message.
fn make_dream_progress_watcher(
    task_id: String,
    store: crate::state::store::AppStore,
) -> Arc<dyn Fn(&Message) + Send + Sync> {
    use crate::tools::file_edit_tool::constants::FILE_EDIT_TOOL_NAME;
    use crate::tools::file_write_tool::prompt::FILE_WRITE_TOOL_NAME;
    use crate::utils::string_utils::JsTrim as _;

    Arc::new(move |message| {
        let Message::Assistant(message) = message else {
            return;
        };
        let mut text = String::new();
        let mut tool_use_count = 0;
        let mut touched_paths = Vec::new();
        for block in &message.content {
            match block {
                AssistantContent::Text(block) => text.push_str(&block.text),
                AssistantContent::ToolUse(block) => {
                    tool_use_count += 1;
                    if block.name == FILE_EDIT_TOOL_NAME || block.name == FILE_WRITE_TOOL_NAME {
                        if let Some(file_path) = block
                            .input
                            .get("file_path")
                            .and_then(serde_json::Value::as_str)
                        {
                            touched_paths.push(file_path.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        crate::tasks::dream_task::add_dream_turn(
            &task_id,
            crate::tasks::dream_task::DreamTurn {
                text: text.js_trim().to_string(),
                tool_use_count,
            },
            &touched_paths,
            &store,
        );
    })
}

/// Maps to: CC `autoDream.ts:319-324` `executeAutoDream`: entry point from
/// stopHooks. No-op until initAutoDream() has been called.
/// Per-turn cost when enabled: one GB cache read + one stat.
pub async fn execute_auto_dream(
    context: REPLHookContext,
    append_system_message: AppendSystemMessage,
) {
    let runner = RUNNER
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if let Some(runner) = runner {
        runner.run(context, append_system_message).await;
    }
}
