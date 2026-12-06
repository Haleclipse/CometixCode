//! Resume-load orchestration for the cold session transcript.
//! Maps to: CC `utils/conversationRecovery.ts` — `loadConversationForResume`
//! (:456), `restoreSkillStateFromMessages` (:382), and the render-facing
//! composition over `deserializeMessages` (:154).
//!
//! Batch D3 (item 6): the dual-parser split died. There is ONE cold parser —
//! `conversation.rs::into_typed_messages` (this module's
//! [`messages_from_entries`] is a thin wrapper) — and every visibility
//! decision happens at render, exactly like CC: `should_show_user_message` +
//! `filter_non_rendering_messages` (Messages.tsx:588-597), component-level
//! null renders (AssistantTextMessage.tsx:73-92, AttachmentMessage.tsx:162),
//! and the nonvisual tool_use / suppressed tool_result gates in
//! `components/messages_list.rs`. Per-tool result/use display parsing lives
//! in each `tools/<tool>/ui.rs`, and result/use routing in
//! `components/messages/user_tool_result_message` and
//! `components/messages/assistant_tool_use_message`, matching the CC Message
//! component ownership. The deserialize-stage filters/sentinels
//! (conversationRecovery.ts:164-245) live in `utils/conversation.rs` and run
//! once per load: in `load_conversation_for_resume` (the interactive launch
//! and print) and in the in-session `screens/repl.rs` `resume`.
//! This module also owns the official resumed
//! `SessionStart` hook boundary; file adoption/writes occur afterward in
//! `session_restore`/`session_storage`, never in the render projection.

use crate::components::messages::user_tool_result_message::utils::first_string;
use crate::types::message::{RenderableMessage, StopHookInfo, SystemMessageLevel};
use std::sync::Arc;

/// Maps to: CC `utils/conversationRecovery.ts:416-440`
/// `loadMessagesFromJsonlPath`: the newest non-sidechain leaf of the file (a
/// `timestamp` after the epoch; ties keep file order), its chain with
/// `removeExtraFields`, and that leaf's `sessionId`. A missing or unreadable
/// file reads as empty, as `loadTranscriptFile` does.
pub fn load_messages_from_jsonl_path(
    path: &std::path::Path,
) -> (Vec<serde_json::Value>, Option<String>) {
    use crate::utils::session_storage;
    let session = session_storage::load_session_structured_from_path(path);
    let mut tip: Option<(&String, &serde_json::Value)> = None;
    let mut tip_ts = 0i64;
    for uuid in &session.message_order {
        let Some(message) = session.messages.get(uuid) else {
            continue;
        };
        // `m.isSidechain` is a JS truthiness test.
        if message
            .get("isSidechain")
            .is_some_and(crate::utils::zod::js_to_boolean)
            || !session.leaf_uuids.contains(uuid)
        {
            continue;
        }
        // `new Date(m.timestamp).getTime()`: an unparsable one is NaN and
        // never compares greater.
        let ts = message
            .get("timestamp")
            .and_then(serde_json::Value::as_str)
            .and_then(|timestamp| chrono::DateTime::parse_from_rfc3339(timestamp).ok())
            .map(|timestamp| timestamp.timestamp_millis());
        if let Some(ts) = ts
            && ts > tip_ts
        {
            tip_ts = ts;
            tip = Some((uuid, message));
        }
    }
    let Some((leaf, message)) = tip else {
        return (Vec::new(), None);
    };
    let chain = session_storage::build_conversation_chain(&session, leaf);
    let session_id = message
        .get("sessionId")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    (session_storage::remove_extra_fields(chain), session_id)
}

/// Rust discriminant carrier for the `source: string | LogOption` parameter of
/// CC `loadConversationForResume`; `undefined` is `None`.
#[derive(Clone, Debug)]
pub enum ResumeSource {
    /// A session ID, loaded through `getLastSessionLog`.
    SessionId(String),
    /// A log already in hand, loaded in full when it is lite.
    Log(crate::types::logs::LogOption),
}

/// Maps to: CC `utils/conversationRecovery.ts:456-597`
/// `loadConversationForResume`: the newest log of `loadMessageLogs()` for
/// `--continue` (`None`), a `.jsonl` file, the last chain of a session ID or
/// the given log. A log is loaded in full when lite, takes its session ID
/// from `getSessionIdFromLog` when none was asked for, and has its plan
/// copied; then, for every source, the skill state is restored, the messages
/// are deserialized and `SessionStart('resume')` is appended. `None` when no
/// log and no messages were found.
///
/// Not ported: the live `--bg` session skip (`BG_SESSIONS`, `:490-506`),
/// `copyFileHistoryForResume` (`:550`, no caller yet) and
/// `checkResumeConsistency` (`:553`, an analytics event only).
pub fn load_conversation_for_resume(
    source: Option<ResumeSource>,
    source_jsonl_file: Option<&std::path::Path>,
) -> Option<crate::utils::session_restore::ResumeLoadResult> {
    use crate::utils::process_env::JsTruthy;
    use crate::utils::session_storage;
    let mut log = None;
    let mut messages = None;
    let mut session_id = None;
    match (source, source_jsonl_file) {
        (None, _) => log = session_storage::load_message_logs(None).into_iter().next(),
        (Some(_), Some(path)) => {
            let (loaded, leaf_session_id) = load_messages_from_jsonl_path(path);
            messages = Some(loaded);
            session_id = leaf_session_id;
        }
        (Some(ResumeSource::SessionId(id)), None) => {
            log = session_storage::get_last_session_log(&id);
            session_id = Some(id);
        }
        (Some(ResumeSource::Log(given)), None) => log = Some(given),
    }
    if log.is_none() && messages.is_none() {
        return None;
    }
    if let Some(given) = log.take() {
        let mut full = if session_storage::is_lite_log(&given) {
            session_storage::load_full_log(&given)
        } else {
            given
        };
        session_id = session_id
            .truthy()
            .or_else(|| session_storage::get_session_id_from_log(&full));
        // The plan slug goes with the session being resumed, not the
        // temporary one (`:540-546`).
        if let Some(id) = session_id.as_deref().filter(|id| !id.is_empty()) {
            let _ = crate::utils::process_runtime::block_on_from_sync(
                crate::utils::plans::copy_plan_for_resume(&full.messages, Some(id)),
            );
        }
        // Only the log's metadata is read below.
        messages = Some(std::mem::take(&mut full.messages));
        log = Some(full);
    }
    let messages = messages.unwrap_or_default();
    // `:556-558`: before the deserialization, so the skills survive another
    // compaction after the resume.
    restore_skill_state_from_messages(&messages);
    let deserialized =
        crate::utils::conversation::deserialize_messages_with_interrupt_detection(messages);
    let hook_result_messages = crate::services::hooks::block_on_hook_future(
        crate::utils::session_start::process_session_start_hooks(
            "resume",
            session_id.as_deref(),
            None,
            None,
        ),
    );
    // CC `:565-568`: the hook messages are attachment messages appended to
    // the one array, so both projections read them like any other.
    let mut typed = messages_from_entries(&deserialized.messages);
    let mut entries = deserialized.messages;
    entries.extend(hook_result_messages.iter().map(|message| {
        serde_json::json!({
            "type": "attachment",
            "uuid": message.uuid,
            "timestamp": message.timestamp.to_rfc3339(),
            "attachment": message.payload_for_transcript(),
        })
    }));
    typed.extend(
        hook_result_messages
            .into_iter()
            .map(crate::types::message::Message::Attachment),
    );
    let renderable_messages = crate::utils::messages::normalize_messages(&typed);
    let log = log.unwrap_or_default();
    Some(crate::utils::session_restore::ResumeLoadResult {
        messages: Arc::new(typed),
        renderable_messages: Arc::new(renderable_messages),
        entries,
        turn_interruption_state: deserialized.turn_interruption_state,
        file_history_snapshots: log.file_history_snapshots.unwrap_or_default(),
        attribution_snapshots: log.attribution_snapshots.unwrap_or_default(),
        content_replacements: log.content_replacements.unwrap_or_default(),
        context_collapse_commits: log.context_collapse_commits.unwrap_or_default(),
        context_collapse_snapshot: log.context_collapse_snapshot,
        session_id,
        project_path: log.project_path,
        entrypoint: None,
        agent_name: log.agent_name,
        agent_color: log.agent_color,
        agent_setting: log.agent_setting,
        custom_title: log.custom_title,
        tag: log.tag,
        mode: log.mode,
        worktree_session: log.worktree_session,
        pr_number: log.pr_number,
        pr_url: log.pr_url,
        pr_repository: log.pr_repository,
        full_path: log.full_path.map(|path| path.display().to_string()),
        read_file_state: Vec::new(),
        bash_tools: Vec::new(),
        todos: Vec::new(),
    })
}

/// Maps to: CC `utils/conversationRecovery.ts:382-403`
/// `restoreSkillStateFromMessages`: every `invoked_skills` attachment's skill
/// with a name, path and content goes back into the invoked skills (main
/// session, no agent ID); a `skill_listing` attachment sets the fire-once
/// `suppressNextSkillListing` latch. A malformed attachment (no `attachment`,
/// `skills` not iterable) is skipped where CC throws, and only string fields
/// count where CC takes any truthy value.
pub fn restore_skill_state_from_messages(messages: &[serde_json::Value]) {
    for message in messages {
        if message.get("type").and_then(serde_json::Value::as_str) != Some("attachment") {
            continue;
        }
        let Some(attachment) = message.get("attachment") else {
            continue;
        };
        match attachment.get("type").and_then(serde_json::Value::as_str) {
            Some("invoked_skills") => {
                let skills = attachment
                    .get("skills")
                    .and_then(serde_json::Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                for skill in skills {
                    let field = |key: &str| {
                        skill
                            .get(key)
                            .and_then(serde_json::Value::as_str)
                            .filter(|value| !value.is_empty())
                    };
                    let (Some(name), Some(path), Some(content)) =
                        (field("name"), field("path"), field("content"))
                    else {
                        continue;
                    };
                    crate::bootstrap::state::add_invoked_skill(name, path, content, None);
                }
            }
            Some("skill_listing") => crate::utils::attachments::suppress_next_skill_listing(),
            _ => {}
        }
    }
}

/// Maps to: CC resume rendering — `deserializeMessages(...)` recovers whole
/// `Message` values (`conversationRecovery.ts:154`) and `normalizeMessages`
/// splits them one content block per row at the render pipeline
/// (`utils/messages.ts:741-820`). This wrapper is that composition for the
/// cold path (session preview + the `ResumeLoadResult` render projection).
///
/// Batch D3 (item 6): the render-approximation parser died — the rows are the
/// normalize projection of the ONE typed parse. Every pre-drop it used to
/// make lives at CC's render-side home instead:
/// - envelope-isMeta user entries: `should_show_user_message`
///   (`Messages.tsx:597`, utils/messages.ts:4658-4677) in
///   `filter_non_rendering_messages`;
/// - hidden assistant text (empty / NO_RESPONSE_REQUESTED):
///   `AssistantTextMessage` null-render (CC AssistantTextMessage.tsx:73-75,
///   :91-92);
/// - nonvisual tool_use rows: `assistant_row_is_nonvisual_tool_use` in the
///   render-list filter (CC AssistantToolUseMessage returns null);
/// - null-rendering / initial attachments: `null_rendering_attachments` +
///   the `AttachmentMessage` component switch (CC AttachmentMessage.tsx:162,
///   nullRenderingAttachments.ts:15-49);
/// - image data / thinking signatures: kept whole — CC keeps restored
///   messages verbatim and the renderers never read those payloads.
pub fn renderable_messages_from_entries(entries: &[serde_json::Value]) -> Vec<RenderableMessage> {
    crate::utils::messages::normalize_messages(&messages_from_entries(entries))
}

/// The ONE cold parser (batch D3 item 6). Maps to: CC
/// `utils/conversationRecovery.ts:154` `deserializeMessages` — recovery
/// yields whole `Message` values, one per JSONL entry, with the entry's real
/// envelope uuid/timestamp and every content payload intact. The value is the
/// typed owner's parse (`conversation.rs::into_typed_messages`); render-side
/// hiding happens at the components/filter (see
/// [`renderable_messages_from_entries`]).
///
/// The deserialize-stage filters (`filterUnresolvedToolUses`, orphan
/// thinking, whitespace assistants, sentinel insertion —
/// conversationRecovery.ts:187-245) are NOT applied here: they run once in
/// `conversation::deserialize_messages_with_interrupt_detection`, whose output
/// the resume loaders hand here, exactly like CC's single-application
/// pipeline.
///
/// Rows carry only CC's wire fields; every tool renders at render time from
/// the raw `toolUseResult` via its own `parse_output`
/// (CC `Tool.renderToolResultMessage` + `outputSchema.safeParse`).
/// `content` stays the raw wire text and the API projection builds tool_result
/// params from tool_use_id/content/is_error only (services/api/claude.rs).
pub fn messages_from_entries(entries: &[serde_json::Value]) -> Vec<crate::types::message::Message> {
    let messages = crate::utils::conversation::into_typed_messages(entries.to_vec());
    messages
}

/// Model projection of a system entry — the wire→union adapter shared by the
/// cold-session parsers (`session_storage`, `conversation`, and this module).
///
/// Maps to: CC's structural cast — `parseJSONL<Entry>(buf)`
/// (`utils/sessionStorage.ts:3614`) does no subtype validation, so the entry's
/// fields flow straight into the typed union. Unknown subtypes (including the
/// retired Cometix-only `rate_limit`/`shutdown`/`snip_*`/`agent_notification`
/// wire tags) fall back to `Informational`, which is render-equivalent to CC:
/// an unrecognized subtype reaches `SystemTextMessage.tsx:158-174` and is
/// rendered from `content`/`level` alone.
pub(crate) fn system_message_from_entry(
    entry: &serde_json::Value,
    id: String,
    timestamp: chrono::DateTime<chrono::Utc>,
) -> crate::types::message::SystemMessage {
    use crate::types::message::{SystemBase, SystemMessage};

    let subtype = entry
        .get("subtype")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let base = SystemBase {
        uuid: id,
        timestamp,
        is_meta: entry
            .get("isMeta")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
    };
    let text = system_text(entry);
    match subtype {
        "compact_boundary" => SystemMessage::CompactBoundary {
            base,
            logical_parent_uuid: entry
                .get("logicalParentUuid")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            compact_metadata: entry
                .get("compactMetadata")
                .cloned()
                .and_then(|metadata| serde_json::from_value(metadata).ok()),
        },
        "microcompact_boundary" => SystemMessage::MicrocompactBoundary {
            base,
            microcompact_metadata: entry
                .get("microcompactMetadata")
                .cloned()
                .and_then(|metadata| serde_json::from_value(metadata).ok()),
        },
        // CC runtime shape: `createSystemAPIErrorMessage`
        // (utils/messages.ts:4585-4603) writes `error`/`retryInMs`/
        // `retryAttempt`/`maxRetries`. `retryInSeconds` is the pre-D1 Cometix
        // wire spelling, kept readable.
        "api_error" => SystemMessage::ApiError {
            base,
            error: if text.is_empty() {
                "API error".to_string()
            } else {
                text
            },
            // CC writes the jittered delay as a JS number, usually fractional
            // (`withRetry.ts:546-547`); the port keeps whole milliseconds, as
            // its own retry delays do.
            retry_in_ms: entry
                .get("retryInMs")
                .and_then(|value| {
                    value.as_u64().or_else(|| {
                        value
                            .as_f64()
                            .filter(|ms| ms.is_finite() && *ms >= 0.0)
                            .map(|ms| ms as u64)
                    })
                })
                .or_else(|| {
                    entry
                        .get("retryInSeconds")
                        .and_then(|value| value.as_u64())
                        .map(|seconds| seconds * 1000)
                })
                .unwrap_or(0),
            retry_attempt: entry
                .get("retryAttempt")
                .and_then(|value| value.as_u64())
                .unwrap_or(0) as u32,
            max_retries: entry
                .get("maxRetries")
                .and_then(|value| value.as_u64())
                .unwrap_or(0) as u32,
        },
        "local_command" => SystemMessage::LocalCommand {
            base,
            content: text,
        },
        "permission_retry" => SystemMessage::PermissionRetry {
            base,
            content: text,
            commands: string_array_field(entry, &["commands"]),
        },
        "bridge_status" => SystemMessage::BridgeStatus {
            base,
            content: text,
            url: first_string(entry, &["url"]).unwrap_or_default(),
            upgrade_nudge: first_string(entry, &["upgradeNudge", "upgrade_nudge"]),
        },
        "scheduled_task_fire" => SystemMessage::ScheduledTaskFire {
            base,
            content: text,
        },
        "turn_duration" => SystemMessage::TurnDuration {
            base,
            duration_ms: entry
                .get("durationMs")
                .or_else(|| entry.get("duration_ms"))
                .and_then(|value| value.as_u64())
                .unwrap_or(0),
            budget_tokens: entry
                .get("budgetTokens")
                .or_else(|| entry.get("budget_tokens"))
                .and_then(|value| value.as_u64()),
            budget_limit: entry
                .get("budgetLimit")
                .or_else(|| entry.get("budget_limit"))
                .and_then(|value| value.as_u64()),
            budget_nudges: entry
                .get("budgetNudges")
                .or_else(|| entry.get("budget_nudges"))
                .and_then(|value| value.as_u64()),
            message_count: entry
                .get("messageCount")
                .or_else(|| entry.get("message_count"))
                .and_then(|value| value.as_u64())
                .map(|count| count as usize),
        },
        "away_summary" => SystemMessage::AwaySummary {
            base,
            content: text,
        },
        "memory_saved" => SystemMessage::MemorySaved {
            base,
            written_paths: string_array_field(entry, &["writtenPaths", "written_paths"]),
        },
        "agents_killed" => SystemMessage::AgentsKilled { base },
        "api_metrics" => SystemMessage::ApiMetrics {
            base,
            ttft_ms: entry
                .get("ttftMs")
                .and_then(|value| value.as_number())
                .cloned(),
            otps: entry
                .get("otps")
                .and_then(|value| value.as_number())
                .cloned(),
            is_p50: entry.get("isP50").and_then(|value| value.as_bool()),
            hook_duration_ms: entry.get("hookDurationMs").and_then(|value| value.as_u64()),
            turn_duration_ms: entry.get("turnDurationMs").and_then(|value| value.as_u64()),
            tool_duration_ms: entry.get("toolDurationMs").and_then(|value| value.as_u64()),
            classifier_duration_ms: entry
                .get("classifierDurationMs")
                .and_then(|value| value.as_u64()),
            tool_count: entry.get("toolCount").and_then(|value| value.as_u64()),
            hook_count: entry.get("hookCount").and_then(|value| value.as_u64()),
            classifier_count: entry
                .get("classifierCount")
                .and_then(|value| value.as_u64()),
            config_write_count: entry
                .get("configWriteCount")
                .and_then(|value| value.as_u64()),
        },
        "file_snapshot" => SystemMessage::FileSnapshot { base },
        "thinking" => SystemMessage::Thinking {
            base,
            content: text,
        },
        "stop_hook_summary" => SystemMessage::StopHookSummary {
            base,
            hook_count: entry
                .get("hookCount")
                .or_else(|| entry.get("hook_count"))
                .and_then(|value| value.as_u64())
                .unwrap_or(0) as usize,
            hook_infos: stop_hook_infos_field(entry, &["hookInfos", "hook_infos"]),
            hook_errors: string_array_field(entry, &["hookErrors", "hook_errors"]),
            prevented_continuation: entry
                .get("preventedContinuation")
                .or_else(|| entry.get("prevented_continuation"))
                .and_then(|value| value.as_bool())
                .unwrap_or(false),
            stop_reason: first_string(entry, &["stopReason", "stop_reason"]),
            has_output: entry
                .get("hasOutput")
                .or_else(|| entry.get("has_output"))
                .and_then(|value| value.as_bool())
                .unwrap_or(false),
            level: system_level(entry, subtype),
            tool_use_id: first_string(entry, &["toolUseID", "tool_use_id"]),
            hook_label: first_string(entry, &["hookLabel", "hook_label"]),
            total_duration_ms: entry
                .get("totalDurationMs")
                .or_else(|| entry.get("total_duration_ms"))
                .and_then(|value| value.as_u64()),
        },
        // "informational", the legacy Cometix "text" tag, and every unknown
        // subtype (see doc comment).
        _ => SystemMessage::Informational {
            base,
            content: text,
            level: system_level(entry, subtype),
            tool_use_id: first_string(entry, &["toolUseID", "tool_use_id"]),
            prevent_continuation: entry
                .get("preventContinuation")
                .and_then(|value| value.as_bool())
                .filter(|flag| *flag),
        },
    }
}

// `format_duration_ms` / `format_stop_hook_summary_text` died with the
// render-product fields (batch D1): the model union carries `duration_ms` and
// the CC field set; display strings derive at render like
// `SystemTextMessage.tsx:222,258,362`.

fn stop_hook_infos_field(entry: &serde_json::Value, keys: &[&str]) -> Vec<StopHookInfo> {
    keys.iter()
        .find_map(|key| entry.get(*key).and_then(|value| value.as_array()))
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let command = first_string(item, &["command", "hookName", "hook_name"]);
                    let prompt_text = first_string(item, &["promptText", "prompt_text"]);
                    let output = first_string(item, &["output"]);
                    let error = first_string(item, &["error"]);
                    let duration_ms = item
                        .get("durationMs")
                        .or_else(|| item.get("duration_ms"))
                        .and_then(|value| value.as_u64());
                    let prevented_continuation = item
                        .get("preventedContinuation")
                        .or_else(|| item.get("prevented_continuation"))
                        .and_then(|value| value.as_bool())
                        .unwrap_or(false);
                    (command.is_some()
                        || prompt_text.is_some()
                        || output.is_some()
                        || error.is_some()
                        || duration_ms.is_some()
                        || prevented_continuation)
                        .then_some(StopHookInfo {
                            command,
                            prompt_text,
                            duration_ms,
                            output,
                            error,
                            prevented_continuation,
                        })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

fn string_array_field(entry: &serde_json::Value, keys: &[&str]) -> Vec<String> {
    keys.iter()
        .find_map(|key| entry.get(*key).and_then(|value| value.as_array()))
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(String::from))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

fn system_text(entry: &serde_json::Value) -> String {
    entry
        .get("message")
        .and_then(|message| message.get("content"))
        .map(crate::components::messages::user_tool_result_message::utils::value_to_text)
        .filter(|text| !text.is_empty())
        .or_else(|| first_string(entry, &["content", "text", "message"]))
        .unwrap_or_default()
}

fn system_level(entry: &serde_json::Value, subtype: &str) -> SystemMessageLevel {
    match entry
        .get("level")
        .and_then(|value| value.as_str())
        .unwrap_or(subtype)
    {
        "error" | "api_error" => SystemMessageLevel::Error,
        "warning" | "warn" | "rate_limit" => SystemMessageLevel::Warning,
        "suggestion" => SystemMessageLevel::Suggestion,
        _ => SystemMessageLevel::Info,
    }
}

// The render-approximation machinery is gone (batch D3 item 6):
// `migrate_legacy_attachment_value` (CC's migration runs once in
// `conversation::deserialize_messages_with_interrupt_detection`, matching
// conversationRecovery.ts:168-171), `attachment_renderable_messages` and the
// string-tag null list (the typed attachment row passes through normalize and
// `components/messages/attachment_message.rs` + `null_rendering_attachments`
// decide at render, CC AttachmentMessage.tsx:162 / nullRenderingAttachments.ts),
// and `parse_relevant_memories`/`attachment_summary` (batch D2).

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::messages::user_tool_result_message::utils::ToolRenderOptions;
    use crate::types::message::{
        Attachment, RenderableMessageKind, ToolResultStatus, ToolUseStatus,
    };
    use crate::utils::messages::{
        CANCEL_MESSAGE, NO_RESPONSE_REQUESTED, PLAN_REJECTION_PREFIX, REJECT_MESSAGE,
        REJECT_MESSAGE_WITH_REASON_PREFIX,
    };
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK};
    use serde_json::json;

    /// CC writes `retryInMs` as the jittered JS number (`withRetry.ts:546-547`),
    /// usually fractional; a resumed api_error keeps its delay instead of 0.
    #[test]
    fn api_error_reads_a_fractional_retry_delay_written_by_official() {
        let entry = json!({
            "type": "system",
            "subtype": "api_error",
            "level": "error",
            "error": "Overloaded",
            "retryInMs": 4321.7,
            "retryAttempt": 5,
            "maxRetries": 10,
        });
        match system_message_from_entry(&entry, "u".to_string(), chrono::Utc::now()) {
            crate::types::message::SystemMessage::ApiError {
                retry_in_ms,
                retry_attempt,
                max_retries,
                ..
            } => assert_eq!((retry_in_ms, retry_attempt, max_retries), (4321, 5, 10)),
            other => panic!("expected an api_error, got {other:?}"),
        }
    }

    /// A2.3 extractor: rows carry the real message; the old assertions on the
    /// baked `(tool_name, description)` pair now derive both the way the
    /// renderer does — display name + render-time summary from the block.
    fn recovered_tool_rows(messages: &[RenderableMessage]) -> Vec<(String, String)> {
        messages
            .iter()
            .filter_map(|row| {
                let RenderableMessageKind::Assistant { message } = &row.kind else {
                    return None;
                };
                let Some(crate::types::message::AssistantContent::ToolUse(tool_use)) =
                    message.first_content_block()
                else {
                    return None;
                };
                // Mirror the renderer's own projection: the mount site hands
                // the component the canonical name and the component derives
                // the user-facing name (message.rs mount-site note).
                let name = if tool_use.name.eq_ignore_ascii_case("Read") {
                    tool_use.name.clone()
                } else {
                    crate::components::messages::assistant_tool_use_message::tool_use_display_name(
                        &tool_use.name,
                        Some(&tool_use.input),
                    )
                };
                let description =
                    crate::components::messages::assistant_tool_use_message::render_tool_use_message(
                        &tool_use.name,
                        &tool_use.input,
                        ToolRenderOptions::default(),
                    )
                    .unwrap_or_default();
                Some((name, description))
            })
            .collect()
    }

    fn owned_pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        expected
            .iter()
            .map(|(a, b)| ((*a).to_string(), (*b).to_string()))
            .collect()
    }

    /// User rows carry the real `UserMessage`; read the row's tool-result
    /// block the way the renderer does (CC `Message.tsx:284` tool_result
    /// branch).
    fn tool_result_of(message: &RenderableMessage) -> Option<&crate::types::message::ToolResult> {
        match &message.kind {
            RenderableMessageKind::User { message } => match message.first_content_block() {
                Some(crate::types::message::UserContent::ToolResult(result)) => Some(result),
                _ => None,
            },
            _ => None,
        }
    }

    /// Owning twin of [`tool_result_of`] for `.into_iter().find_map(...)`
    /// chains that consume the recovered messages.
    fn into_tool_result(message: RenderableMessage) -> Option<crate::types::message::ToolResult> {
        match message.kind {
            RenderableMessageKind::User { message } => match message.content.into_iter().next() {
                Some(crate::types::message::UserContent::ToolResult(result)) => Some(result),
                _ => None,
            },
            _ => None,
        }
    }

    /// Render-side view of a tool_result row (batch D3 item 6): the visible
    /// text derives at render — `message.rs` resolves the tool through the
    /// lookups (CC `UserToolResultMessage.tsx:43`) and
    /// `render_tool_result_lines` derives the line(s) from the RAW content
    /// plus the raw `toolUseResult`. The old parser-side content bake is gone
    /// (CC keeps restored messages whole, conversationRecovery.ts:154), so
    /// the assertions that used to read baked `content` read this instead.
    fn rendered_tool_result_text(
        messages: &[RenderableMessage],
        result: &crate::types::message::ToolResult,
    ) -> String {
        let lookups = crate::components::messages_list::build_message_lookups(messages, messages);
        let tool_use_row = lookups
            .tool_use_by_tool_use_id
            .get(result.tool_use_id.0.as_str());
        let tool_name = tool_use_row
            .and_then(|row| crate::components::message_row::assistant_tool_use_name(row))
            .unwrap_or_default();
        let tool_input = tool_use_row
            .and_then(|row| crate::components::message_row::assistant_tool_use_input(row));
        crate::components::messages::user_tool_result_message::render_tool_result_lines_for_result(
            &tool_name,
            result.derived_status(),
            &result.content,
            result.tool_use_result.as_ref(),
            tool_input.as_ref(),
            &[],
            crate::components::messages::user_tool_result_message::utils::ToolRenderOptions::default(),
        )
        .into_iter()
        .map(|line| line.text)
        .collect::<Vec<_>>()
        .join("\n")
    }

    #[test]
    fn recovered_glob_tool_uses_reflect_success_failure_cancel_and_mixed_unresolved_status() {
        let entries = vec![
            json!({
                "type": "assistant",
                "uuid": "assistant-glob-status",
                "message": {
                    "id": "msg-glob-status",
                    "content": [
                        {"type":"tool_use","id":"toolu-success","name":"Glob","input":{"pattern":"*.rs"}},
                        {"type":"tool_use","id":"toolu-error","name":"Glob","input":{"pattern":"*.rs"}},
                        {"type":"tool_use","id":"toolu-cancel","name":"Glob","input":{"pattern":"*.rs"}},
                        {"type":"tool_use","id":"toolu-unresolved","name":"Glob","input":{"pattern":"*.rs"}}
                    ]
                }
            }),
            json!({
                "type": "user",
                "uuid": "user-glob-status",
                "message": {
                    "role": "user",
                    "content": [
                        {"type":"tool_result","tool_use_id":"toolu-success","content":"src/lib.rs"},
                        {"type":"tool_result","tool_use_id":"toolu-error","content":"ripgrep failed","is_error":true},
                        {"type":"tool_result","tool_use_id":"toolu-cancel","content":CANCEL_MESSAGE,"is_error":true}
                    ]
                }
            }),
        ];
        // The same facts, asserted through CC's authority. Recovery no longer
        // bakes a status onto the ToolUse row (CC `conversationRecovery.ts` has
        // no status concept); it restores the tool_result rows and
        // `buildMessageLookups` derives resolution from them, exactly as during
        // a live turn. Reading the sets here is what proves the old per-row map
        // was redundant rather than load-bearing.
        let messages = renderable_messages_from_entries(&entries);
        let lookups = crate::components::messages_list::build_message_lookups(&messages, &messages);
        let derive = |tool_use_id: &str| {
            crate::components::messages::derive_tool_use_status(
                Some(tool_use_id),
                &std::collections::HashSet::new(),
                Some(&lookups),
            )
        };

        assert_eq!(derive("toolu-success"), ToolUseStatus::Succeeded);
        assert_eq!(derive("toolu-error"), ToolUseStatus::Failed);
        // CC's cancel block carries `is_error: true` on the wire
        // (createToolResultStopMessage, utils/messages.ts:627-628), and the
        // lookups mark errored from `is_error` alone (:1243-1245) — the
        // fixture mirrors that wire shape.
        assert_eq!(derive("toolu-cancel"), ToolUseStatus::Failed);
        // CC keeps a mixed assistant message intact when at least one tool use
        // has a result, so its unmatched sibling stays unresolved. On resume the
        // in-progress set is empty, so unresolved reads as queued.
        assert_eq!(derive("toolu-unresolved"), ToolUseStatus::Queued);
    }

    #[test]
    fn recovered_glob_assistant_message_is_filtered_when_all_tool_uses_are_unresolved() {
        let entries = vec![json!({
            "type": "assistant",
            "uuid": "assistant-unresolved-glob",
            "message": {
                "id": "msg-unresolved-glob",
                "content": [
                    {"type":"text","text":"partial text is removed with the message"},
                    {"type":"tool_use","id":"toolu-unresolved-a","name":"Glob","input":{"pattern":"*.rs"}},
                    {"type":"tool_use","id":"toolu-unresolved-b","name":"Glob","input":{"pattern":"*.md"}},
                    {"type":"tool_use","id":7,"name":"Glob","input":{"pattern":"*.txt"}},
                    {"type":"tool_use","id":null,"name":"Glob","input":{"pattern":"*.json"}},
                    {"type":"tool_use","name":"Glob","input":{"pattern":"*.toml"}},
                    {"type":"tool_use","id":{"legacy":true},"name":"Glob","input":{"pattern":"*.yaml"}}
                ]
            }
        })];

        // `filterUnresolvedToolUses` runs once at the deserialize stage
        // (CC conversationRecovery.ts:187-189), which produces the entries the
        // parser receives from the resume loaders. The parser itself no
        // longer re-filters (batch D3 item 6).
        let deserialized = crate::utils::conversation::deserialize_messages(entries);
        assert!(renderable_messages_from_entries(&deserialized).is_empty());
    }

    #[test]
    fn messages_from_entries_yields_whole_messages_with_entry_envelope() {
        let entries = vec![
            json!({
                "type": "assistant",
                "uuid": "abcdefgh-1234-5678-9abc-def012345678",
                "timestamp": "2026-07-12T00:00:00.000Z",
                "message": {"id": "msg_1", "content": [
                    {"type": "text", "text": "one"},
                    {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "echo hi"}}
                ]}
            }),
            json!({
                "type": "user",
                "uuid": "11111111-2222-3333-4444-555555555555",
                "timestamp": "2026-07-12T00:00:01.000Z",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "hi"}]}
            }),
        ];

        // One whole Message per JSONL entry: real envelope uuid + timestamp,
        // whole content vec, ONE MessageIdentity sibling per assistant message
        // (not per row) carrying the api message id.
        let messages = messages_from_entries(&entries);
        assert_eq!(messages.len(), 2);
        let crate::types::message::Message::Assistant(assistant) = &messages[0] else {
            panic!("expected assistant message, got {:?}", messages[0]);
        };
        assert_eq!(assistant.uuid, "abcdefgh-1234-5678-9abc-def012345678");
        assert_eq!(
            assistant.timestamp.to_rfc3339(),
            "2026-07-12T00:00:00+00:00"
        );
        assert_eq!(assistant.content.len(), 3);
        assert_eq!(
            assistant
                .content
                .iter()
                .filter(|block| matches!(
                    block,
                    crate::types::message::AssistantContent::MessageIdentity(_)
                ))
                .count(),
            1
        );
        assert_eq!(assistant.api_message_id(), Some("msg_1"));
        let crate::types::message::Message::User(user) = &messages[1] else {
            panic!("expected user message, got {:?}", messages[1]);
        };
        assert_eq!(user.uuid, "11111111-2222-3333-4444-555555555555");
        assert_eq!(user.content.len(), 1);
    }

    #[test]
    fn recovered_split_rows_use_official_derive_uuid_shape() {
        // CC utils/messages.ts:725-728 — parent[..24] + 12-hex index; the
        // invented `{id}-user-{idx}` / `{id}-assistant-{idx}` recovery ids
        // died with the normalize wrapper.
        let entries = vec![
            json!({
                "type": "assistant",
                "uuid": "abcdefgh-1234-5678-9abc-def012345678",
                "message": {"id": "msg_1", "content": [
                    {"type": "text", "text": "one"},
                    {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "echo hi"}}
                ]}
            }),
            json!({
                "type": "user",
                "uuid": "11111111-2222-3333-4444-555555555555",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "hi"}]}
            }),
        ];

        let messages = renderable_messages_from_entries(&entries);
        let uuids = messages
            .iter()
            .map(|message| message.uuid.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            uuids,
            vec![
                "abcdefgh-1234-5678-9abc-000000000000",
                "abcdefgh-1234-5678-9abc-000000000001",
                // isNewChain stays flipped: every later row derives too
                // (utils/messages.ts:742-748).
                "11111111-2222-3333-4444-000000000000",
            ]
        );
        // The envelope identity rides every split assistant row — it is the
        // grouping key for same-message tool uses.
        for message in &messages[..2] {
            let RenderableMessageKind::Assistant { message, .. } = &message.kind else {
                panic!("expected assistant rows, got {message:?}");
            };
            assert_eq!(message.api_message_id(), Some("msg_1"));
        }
    }

    fn append_hook_marker_command(path: &std::path::Path, marker: &str) -> String {
        #[cfg(windows)]
        {
            format!("echo {marker}>>\"{}\"", path.display())
        }
        #[cfg(not(windows))]
        {
            let path = path.display().to_string().replace('\'', "'\\''");
            format!(
                "printf '%s\\n' '{marker}' >> '{path}'; printf '%s' '{{\"systemMessage\":\"{marker} hook message\"}}'"
            )
        }
    }

    #[test]
    fn load_conversation_for_resume_runs_only_session_start_resume_hooks() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let marker_path = std::env::temp_dir().join(format!(
            "cometix-startup-resume-hooks-{}",
            uuid::Uuid::new_v4()
        ));
        let settings = crate::utils::settings::SettingsJson {
            hooks: Some(json!({
                "SessionEnd": [{
                    "matcher": "*",
                    "hooks": [{
                        "type": "command",
                        "command": append_hook_marker_command(&marker_path, "end"),
                        "timeout": 5
                    }]
                }],
                "SessionStart": [{
                    "matcher": "resume",
                    "hooks": [{
                        "type": "command",
                        "command": append_hook_marker_command(&marker_path, "start"),
                        "timeout": 5
                    }]
                }]
            })),
            ..crate::utils::settings::SettingsJson::default()
        };
        crate::utils::hooks::hooks_config_snapshot::reset_hooks_config_snapshot();
        crate::utils::hooks::hooks_config_snapshot::capture_hooks_config_snapshot(
            &settings, None, false,
        );
        let log = crate::types::logs::LogOption {
            session_id: Some("startup-resume-session".to_string()),
            messages: vec![json!({
                "type": "user",
                "timestamp": "2026-07-12T00:00:00.000Z",
                "message": {"role": "user", "content": "resume hooks"}
            })],
            ..crate::types::logs::LogOption::default()
        };

        let loaded = load_conversation_for_resume(Some(ResumeSource::Log(log)), None)
            .expect("conversation should load");
        assert_eq!(
            std::fs::read_to_string(&marker_path)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            vec!["start"]
        );
        assert_eq!(loaded.session_id.as_deref(), Some("startup-resume-session"));
        #[cfg(not(windows))]
        {
            // CC `:565-568`: an attachment message appended to the one
            // array, which both projections and the entries read.
            let is_hook_message = |attachment: &crate::types::message::Attachment| {
                matches!(
                    attachment,
                    crate::types::message::Attachment::HookSystemMessage { content, .. }
                        if content == "start hook message"
                )
            };
            assert!(matches!(
                loaded.messages.last(),
                Some(crate::types::message::Message::Attachment(hook))
                    if is_hook_message(&hook.attachment)
            ));
            assert!(matches!(
                loaded.renderable_messages.last().map(|message| &message.kind),
                Some(RenderableMessageKind::Attachment(attachment)) if is_hook_message(attachment)
            ));
            let entry = loaded.entries.last().unwrap();
            assert_eq!(entry["type"], "attachment");
            assert_eq!(entry["attachment"]["type"], "hook_system_message");
            assert_eq!(entry["uuid"], loaded.messages.last().unwrap().uuid());
        }

        crate::utils::hooks::hooks_config_snapshot::reset_hooks_config_snapshot();
        let _ = std::fs::remove_file(marker_path);
    }

    /// CC `restoreSkillStateFromMessages` (`conversationRecovery.ts:382-403`):
    /// a skill needs a name, path and content to be invoked again; a skill
    /// listing sets the process-wide `suppressNextSkillListing` latch.
    #[test]
    fn restore_skill_state_invokes_complete_skills_and_latches_the_listing() {
        crate::bootstrap::state::clear_invoked_skills(None);
        assert!(!crate::utils::attachments::is_skill_listing_suppressed_for_test());
        restore_skill_state_from_messages(&[
            json!({
                "type": "attachment",
                "uuid": "skills-1",
                "attachment": {
                    "type": "invoked_skills",
                    "skills": [
                        {"name": "review", "path": "/skills/review", "content": "Use review rules."},
                        {"name": "missing-content", "path": "/skills/bad", "content": ""}
                    ]
                }
            }),
            json!({
                "type": "attachment",
                "uuid": "listing-1",
                "attachment": {"type": "skill_listing", "content": "review"}
            }),
        ]);

        assert!(crate::utils::attachments::is_skill_listing_suppressed_for_test());
        let invoked = crate::bootstrap::state::get_invoked_skills_for_agent(None);
        assert_eq!(
            invoked
                .iter()
                .map(|skill| (
                    skill.skill_name.as_str(),
                    skill.skill_path.as_str(),
                    skill.content.as_str()
                ))
                .collect::<Vec<_>>(),
            vec![("review", "/skills/review", "Use review rules.")]
        );
    }

    /// CC `loadConversationForResume` (`conversationRecovery.ts:456-597`): a
    /// session ID without a transcript is `null`; a lite log whose file holds
    /// only metadata comes back from `loadFullLog` as it is, so the resume
    /// has no messages and only the listed fields (a `/color` without a
    /// message restores no color); a `.jsonl` source takes the leaf's
    /// session ID and has no log metadata.
    #[test]
    fn load_conversation_for_resume_follows_cc_for_each_source() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        // No SessionStart hook from any settings layer joins the messages.
        crate::services::hooks::test_support::capture_no_settings_hooks();
        let root =
            std::env::temp_dir().join(format!("cometix-load-for-resume-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let colored_id = uuid::Uuid::new_v4().to_string();
        let colored = root.join(format!("{colored_id}.jsonl"));
        std::fs::write(
            &colored,
            format!(
                "{}\n",
                json!({"type": "agent-color", "sessionId": colored_id, "agentColor": "red"})
            ),
        )
        .unwrap();
        let jsonl = root.join("elsewhere.jsonl");
        std::fs::write(
            &jsonl,
            [
                json!({"type": "user", "uuid": "u", "parentUuid": null, "sessionId": "leaf-session",
                    "timestamp": "2026-09-12T01:00:00.000Z", "message": {"role": "user", "content": "q"}}),
                json!({"type": "assistant", "uuid": "a", "parentUuid": "u", "sessionId": "leaf-session",
                    "timestamp": "2026-09-12T01:00:01.000Z",
                    "message": {"role": "assistant", "content": [{"type": "text", "text": "r"}]}}),
            ]
            .map(|entry| entry.to_string())
            .join("\n")
                + "\n",
        )
        .unwrap();
        let lite = crate::types::logs::LogOption {
            session_id: Some(colored_id.clone()),
            full_path: Some(colored.clone()),
            is_lite: Some(true),
            custom_title: Some("Listed".to_string()),
            ..crate::types::logs::LogOption::default()
        };

        let missing = load_conversation_for_resume(
            Some(ResumeSource::SessionId(uuid::Uuid::new_v4().to_string())),
            None,
        );
        let empty_chain = load_conversation_for_resume(Some(ResumeSource::Log(lite)), None)
            .expect("an empty chain resumes");
        let from_file = load_conversation_for_resume(
            Some(ResumeSource::SessionId("ignored".to_string())),
            Some(&jsonl),
        )
        .expect("the file has a chain");
        std::fs::remove_dir_all(&root).ok();

        assert!(missing.is_none());
        assert!(empty_chain.messages.is_empty() && empty_chain.entries.is_empty());
        assert_eq!(empty_chain.session_id.as_deref(), Some(colored_id.as_str()));
        assert_eq!(empty_chain.agent_color, None);
        assert_eq!(empty_chain.custom_title.as_deref(), Some("Listed"));
        assert_eq!(
            empty_chain.full_path.as_deref(),
            Some(colored.display().to_string().as_str())
        );
        assert_eq!(from_file.session_id.as_deref(), Some("leaf-session"));
        assert_eq!(
            from_file
                .entries
                .iter()
                .map(|entry| entry["uuid"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["u", "a"]
        );
        assert_eq!(from_file.custom_title, None);
        assert_eq!(from_file.full_path, None);
    }

    /// The lite log the listing hands the picker for `path`.
    fn listed(path: &std::path::Path, session_id: &str) -> crate::types::logs::LogOption {
        crate::types::logs::LogOption {
            session_id: Some(session_id.to_string()),
            full_path: Some(path.to_path_buf()),
            is_lite: Some(false),
            ..crate::types::logs::LogOption::default()
        }
    }

    fn write_rows(rows: &[serde_json::Value]) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("cometix-full-log-{}.jsonl", uuid::Uuid::new_v4()));
        let lines = rows
            .iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, format!("{lines}\n")).unwrap();
        path
    }

    #[test]
    fn resume_entries_recover_orphaned_parallel_tool_results() {
        crate::services::hooks::test_support::capture_no_settings_hooks();
        let path = std::env::temp_dir().join(format!(
            "cometix-resume-parallel-tools-{}.jsonl",
            uuid::Uuid::new_v4()
        ));
        let entries = vec![
            json!({
                "type": "assistant",
                "uuid": "a1",
                "parentUuid": null,
                "isSidechain": false,
                "message": {
                    "id": "msg_parallel",
                    "content": [{"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "first"}}]
                }
            }),
            json!({
                "type": "assistant",
                "uuid": "a2",
                "parentUuid": "a1",
                "isSidechain": false,
                "message": {
                    "id": "msg_parallel",
                    "content": [{"type": "tool_use", "id": "toolu_2", "name": "Bash", "input": {"command": "second"}}]
                }
            }),
            json!({
                "type": "user",
                "uuid": "r1",
                "parentUuid": "a1",
                "isSidechain": false,
                "timestamp": "2026-06-13T13:40:32.798Z",
                "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "first output", "is_error": false}]},
                "toolUseResult": {"stdout": "first output", "stderr": "", "interrupted": false, "isImage": false, "noOutputExpected": false}
            }),
            json!({
                "type": "user",
                "uuid": "r2",
                "parentUuid": "a2",
                "isSidechain": false,
                "timestamp": "2026-06-13T13:40:34.410Z",
                "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_2", "content": "second output", "is_error": false}]},
                "toolUseResult": {"stdout": "second output", "stderr": "", "interrupted": false, "isImage": false, "noOutputExpected": false}
            }),
        ];
        let contents = entries
            .iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, format!("{contents}\n")).unwrap();

        let loaded =
            load_conversation_for_resume(Some(ResumeSource::Log(listed(&path, "session"))), None)
                .unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(matches!(
            loaded.turn_interruption_state,
            crate::utils::conversation::TurnInterruptionState::InterruptedPrompt { .. }
        ));
        let uuids = loaded
            .entries
            .iter()
            .filter_map(|entry| entry.get("uuid").and_then(|value| value.as_str()))
            .collect::<Vec<_>>();

        assert_eq!(&uuids[..4], &["a1", "a2", "r1", "r2"]);
        assert!(loaded.entries.iter().any(|entry| {
            entry.get("isMeta").and_then(|value| value.as_bool()) == Some(true)
                && entry
                    .get("message")
                    .and_then(|message| message.get("content"))
                    .and_then(|content| content.as_array())
                    .and_then(|blocks| blocks.first())
                    .and_then(|block| block.get("text"))
                    .and_then(|text| text.as_str())
                    == Some(crate::utils::conversation::CONTINUATION_MESSAGE)
        }));
        assert!(loaded.entries.iter().any(|entry| {
            entry
                .get("message")
                .and_then(|message| message.get("content"))
                .and_then(|content| content.as_array())
                .is_some_and(|blocks| {
                    blocks.iter().any(|block| {
                        block.get("type").and_then(|value| value.as_str()) == Some("text")
                            && block.get("text").and_then(|value| value.as_str())
                                == Some(crate::utils::conversation::NO_RESPONSE_REQUESTED)
                    })
                })
        }));
    }

    #[test]
    fn resume_load_preserves_official_restore_metadata_payloads() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        crate::services::hooks::test_support::capture_no_settings_hooks();
        struct RestoreProject(String, Option<std::path::PathBuf>, std::path::PathBuf);
        impl Drop for RestoreProject {
            fn drop(&mut self) {
                crate::bootstrap::state::switch_session(self.0.clone(), self.1.clone());
                let _ = std::fs::remove_dir_all(&self.2);
            }
        }
        let fixture_dir =
            std::env::temp_dir().join(format!("resume-metadata-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&fixture_dir).unwrap();
        let _restore = RestoreProject(
            crate::bootstrap::state::get_session_id(),
            crate::bootstrap::state::get_session_project_dir(),
            fixture_dir.clone(),
        );
        crate::bootstrap::state::switch_session(
            uuid::Uuid::new_v4().to_string(),
            Some(fixture_dir.clone()),
        );
        let session_id = "session-meta";
        let path = fixture_dir.join(format!("{session_id}.jsonl"));
        let entries = vec![
            json!({
                "type": "user",
                "uuid": "u1",
                "parentUuid": null,
                "sessionId": session_id,
                "cwd": "/transcript-project",
                "agentName": "TranscriptAgent",
                "timestamp": "2026-06-13T13:40:30.000Z",
                "message": {"role": "user", "content": "hello"}
            }),
            json!({
                "type": "attachment",
                "uuid": "skill-state-1",
                "parentUuid": "u1",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:40:30.250Z",
                "attachment": {
                    "type": "invoked_skills",
                    "skills": [{"name": "review", "path": "/skills/review", "content": "Use review rules."}]
                }
            }),
            json!({
                "type": "attachment",
                "uuid": "skill-listing-1",
                "parentUuid": "skill-state-1",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:40:30.500Z",
                "attachment": {"type": "skill_listing", "content": "review"}
            }),
            json!({
                "type": "assistant",
                "uuid": "a1",
                "parentUuid": "skill-listing-1",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:40:31.000Z",
                "message": {"id": "msg-1", "role": "assistant", "content": [{"type": "text", "text": "hi"}]}
            }),
            json!({
                "type": "assistant",
                "uuid": "a2",
                "parentUuid": "a1",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:40:32.000Z",
                "message": {"id": "msg-tools", "role": "assistant", "content": [
                    {"type": "tool_use", "id": "toolu_read", "name": "Read", "input": {"file_path": "src/lib.rs"}},
                    {"type": "tool_use", "id": "toolu_write", "name": "Write", "input": {"file_path": "README.md", "content": "updated readme"}},
                    {"type": "tool_use", "id": "toolu_bash", "name": "Bash", "input": {"command": "FOO=bar sudo git status"}},
                    {"type": "tool_use", "id": "toolu_todo", "name": "TodoWrite", "input": {"todos": [{"content": "restore task", "status": "pending", "activeForm": "Restoring task"}]}}
                ]}
            }),
            json!({
                "type": "user",
                "uuid": "u-tools",
                "parentUuid": "a2",
                "sessionId": session_id,
                "timestamp": "2026-06-13T13:40:33.000Z",
                "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_read", "content": "     1→fn main() {}\n<system-reminder>ignore</system-reminder>     2\tprintln!();", "is_error": false},
                    {"type": "tool_result", "tool_use_id": "toolu_write", "content": "ok", "is_error": false},
                    {"type": "tool_result", "tool_use_id": "toolu_bash", "content": "git status", "is_error": false},
                    {"type": "tool_result", "tool_use_id": "toolu_todo", "content": "ok", "is_error": false}
                ]}
            }),
            json!({
                "type": "file-history-snapshot",
                "messageId": "u1",
                "snapshot": {"messageId": "file-state", "paths": ["old.rs"]}
            }),
            json!({
                "type": "file-history-snapshot",
                "messageId": "a1",
                "isSnapshotUpdate": true,
                "snapshot": {"messageId": "file-state", "paths": ["new.rs"]}
            }),
            json!({
                "type": "attribution-snapshot",
                "messageId": "attr-1",
                "snapshot": {"entries": [{"path": "src/lib.rs", "author": "dev"}]}
            }),
            json!({
                "type": "attribution-snapshot",
                "messageId": "attr-1",
                "snapshot": {"entries": [{"path": "src/lib.rs", "author": "dev-latest"}]}
            }),
            json!({
                "type": "content-replacement",
                "sessionId": session_id,
                "replacements": [{"toolUseId": "toolu_1", "path": "big.txt"}]
            }),
            json!({
                "type": "marble-origami-commit",
                "sessionId": "other-session",
                "commit": "ignored"
            }),
            json!({
                "type": "marble-origami-commit",
                "sessionId": session_id,
                "commit": "kept"
            }),
            json!({
                "type": "marble-origami-snapshot",
                "sessionId": session_id,
                "snapshot": {"state": "current"}
            }),
            json!({"type": "custom-title", "sessionId": session_id, "customTitle": "Saved title"}),
            json!({"type": "tag", "sessionId": session_id, "tag": "work"}),
            json!({"type": "agent-name", "sessionId": session_id, "agentName": "ReviewBot"}),
            json!({"type": "agent-color", "sessionId": session_id, "agentColor": "blue"}),
            json!({"type": "agent-setting", "sessionId": session_id, "agentSetting": "reviewer"}),
            json!({"type": "mode", "sessionId": session_id, "mode": "normal"}),
            json!({"type": "worktree-state", "sessionId": session_id, "worktreeSession": {"worktreePath": "/repo-wt", "originalCwd": "/repo"}}),
            json!({"type": "pr-link", "sessionId": session_id, "prNumber": 42, "prUrl": "https://example.test/pr/42", "prRepository": "repo"}),
        ];
        let contents = entries
            .iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, format!("{contents}\n")).unwrap();

        let loaded =
            load_conversation_for_resume(Some(ResumeSource::Log(listed(&path, session_id))), None)
                .unwrap();
        // getLastSessionLog -> convertToLogOption deliberately omits the
        // richer loadFullLog fields; preserve its first-message fields too.
        let direct = load_conversation_for_resume(
            Some(ResumeSource::SessionId(session_id.to_string())),
            None,
        )
        .unwrap();
        assert_eq!(direct.project_path.as_deref(), Some("/transcript-project"));
        assert_eq!(direct.agent_name.as_deref(), Some("TranscriptAgent"));
        assert_eq!(direct.agent_color, None);
        assert_eq!(direct.mode, None);
        assert_eq!(direct.pr_number, None);
        assert_eq!(direct.pr_url, None);
        assert_eq!(direct.pr_repository, None);
        assert_eq!(direct.agent_setting.as_deref(), Some("reviewer"));
        assert_eq!(direct.custom_title.as_deref(), Some("Saved title"));
        assert_eq!(direct.tag.as_deref(), Some("work"));
        assert_eq!(direct.worktree_session, loaded.worktree_session);
        // Absence remains absent even when the index and standalone metadata
        // contain values; it is not a request for fallback to those values.
        let mut without_first_fields = entries.clone();
        without_first_fields[0]
            .as_object_mut()
            .unwrap()
            .remove("cwd");
        without_first_fields[0]
            .as_object_mut()
            .unwrap()
            .remove("agentName");
        without_first_fields.extend([
            json!({"type":"agent-setting","sessionId":"requested-id","agentSetting":"requested-agent"}),
            json!({"type":"content-replacement","sessionId":"requested-id","replacements":[{"toolUseId":"requested-tool","path":"requested.txt"}]}),
            json!({"type":"worktree-state","sessionId":"requested-id","worktreeSession":{"worktreePath":"/requested-wt"}}),
            json!({"type":"marble-origami-commit","sessionId":"requested-id","commit":"requested-commit"}),
            json!({"type":"marble-origami-snapshot","sessionId":"requested-id","snapshot":{"state":"requested"}}),
        ]);
        std::fs::write(
            &path,
            without_first_fields
                .iter()
                .map(serde_json::Value::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        std::fs::copy(&path, fixture_dir.join("requested-id.jsonl")).unwrap();
        let absent = load_conversation_for_resume(
            Some(ResumeSource::SessionId("requested-id".to_string())),
            None,
        )
        .unwrap();
        assert_eq!(absent.project_path, None);
        assert_eq!(absent.agent_name, None);
        assert_eq!(absent.session_id.as_deref(), Some("requested-id"));
        assert_eq!(absent.agent_setting.as_deref(), Some("requested-agent"));
        assert_eq!(
            absent.content_replacements[0]["toolUseId"],
            "requested-tool"
        );
        assert_eq!(
            absent.worktree_session.as_ref().unwrap()["worktreePath"],
            "/requested-wt"
        );
        assert_eq!(absent.context_collapse_commits.len(), 1);
        assert_eq!(
            absent.context_collapse_commits[0]["commit"],
            "requested-commit"
        );
        assert_eq!(
            absent.context_collapse_snapshot.as_ref().unwrap()["sessionId"],
            "requested-id"
        );
        assert_eq!(absent.custom_title.as_deref(), Some("Saved title"));
        assert_eq!(absent.tag.as_deref(), Some("work"));
        let _ = std::fs::remove_file(&path);
        let metadata = loaded;

        assert_eq!(metadata.session_id.as_deref(), Some(session_id));
        assert_eq!(metadata.file_history_snapshots.len(), 1);
        assert_eq!(
            metadata.file_history_snapshots[0]
                .get("paths")
                .and_then(|value| value.as_array())
                .and_then(|paths| paths.first())
                .and_then(|value| value.as_str()),
            Some("new.rs")
        );
        assert_eq!(metadata.attribution_snapshots.len(), 1);
        assert_eq!(
            metadata.attribution_snapshots[0]
                .get("messageId")
                .and_then(|value| value.as_str()),
            Some("attr-1")
        );
        assert_eq!(
            metadata.attribution_snapshots[0]
                .pointer("/snapshot/entries/0/author")
                .and_then(|value| value.as_str()),
            Some("dev-latest")
        );
        assert_eq!(metadata.content_replacements.len(), 1);
        assert_eq!(
            metadata.content_replacements[0]
                .get("toolUseId")
                .and_then(|value| value.as_str()),
            Some("toolu_1")
        );
        assert_eq!(metadata.context_collapse_commits.len(), 1);
        assert_eq!(
            metadata.context_collapse_commits[0]
                .get("commit")
                .and_then(|value| value.as_str()),
            Some("kept")
        );
        assert!(metadata.context_collapse_snapshot.is_some());
        // `restoreSkillStateFromMessages` ran during the load.
        assert!(crate::utils::attachments::is_skill_listing_suppressed_for_test());
        assert!(
            crate::bootstrap::state::get_invoked_skills_for_agent(None)
                .iter()
                .any(|skill| skill.skill_name == "review" && skill.skill_path == "/skills/review")
        );
        // The read-file state and the bash tools are restored when the REPL
        // mounts, the todos by `restoreSessionStateFromLog`; not by the loader.
        assert!(metadata.read_file_state.is_empty());
        assert!(metadata.bash_tools.is_empty());
        assert!(metadata.todos.is_empty());
        assert_eq!(metadata.custom_title.as_deref(), Some("Saved title"));
        assert_eq!(metadata.tag.as_deref(), Some("work"));
        assert_eq!(metadata.agent_name.as_deref(), Some("ReviewBot"));
        assert_eq!(metadata.agent_color.as_deref(), Some("blue"));
        assert_eq!(metadata.agent_setting.as_deref(), Some("reviewer"));
        assert_eq!(metadata.mode.as_deref(), Some("normal"));
        assert!(metadata.worktree_session.is_some());
        assert_eq!(metadata.pr_number, Some(42));
        assert_eq!(
            metadata.pr_url.as_deref(),
            Some("https://example.test/pr/42")
        );
        assert_eq!(metadata.pr_repository.as_deref(), Some("repo"));
        assert_eq!(
            metadata.full_path.as_deref(),
            Some(path.to_string_lossy().as_ref())
        );
    }

    /// CC `--continue` (`conversationRecovery.ts:487-512` → `loadMessageLogs`,
    /// `sessionStorage.ts:2560-2561`) lists only the original cwd's project
    /// directory: a newer session from another worktree of the same repository
    /// is not continued. Interactive and print `-c` both load through here.
    #[test]
    fn continue_reads_only_the_original_cwd_project_dir_like_official() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        crate::services::hooks::test_support::capture_no_settings_hooks();
        let root = std::env::temp_dir().join(format!("resume-continue-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let main = root.join("main");
        let worktree = root.join("wt");
        std::fs::create_dir_all(&main).unwrap();
        // Keep the host's git configuration, hooks and repository variables out.
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args([
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=/dev/null",
                ])
                .args(args)
                .current_dir(&main)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "--quiet"]);
        git(&["commit", "--quiet", "--allow-empty", "-m", "init"]);
        git(&[
            "worktree",
            "add",
            "--quiet",
            worktree.to_str().unwrap(),
            "-b",
            "wt",
        ]);
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", root.join("config"));
        let _project = PinnedProjectDir::at(&main);

        let write = |project: &std::path::Path, id: &str, seconds: u64| {
            let path =
                crate::utils::session_storage::get_session_file_path(project.to_str().unwrap(), id);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let row = json!({"type":"user","uuid":format!("{id}-user"),"parentUuid":null,
                "sessionId":id,"cwd":project,"timestamp":"2026-10-29T01:00:00Z",
                "message":{"role":"user","content":"continue me"}});
            std::fs::write(&path, format!("{row}\n")).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(
                    std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds),
                )
                .unwrap();
        };
        let own = uuid::Uuid::new_v4().to_string();
        let other = uuid::Uuid::new_v4().to_string();
        write(&main, &own, 1_700_000_000);
        write(&worktree, &other, 1_800_000_000);

        let main_path = main.to_str().unwrap();
        // The same-repo listing the picker uses (`loadSameRepoMessageLogs`)
        // does see the other worktree's newer session.
        let same_repo = crate::utils::session_storage::load_same_repo_message_logs(
            &crate::utils::get_worktree_paths::get_worktree_paths(main_path),
        )
        .first()
        .and_then(|log| log.session_id.clone());
        let continued = load_conversation_for_resume(None, None).and_then(|r| r.session_id);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(same_repo.as_deref(), Some(other.as_str()));
        assert_eq!(continued, Some(own));
    }

    /// `conversationRecovery.ts:540-562`: the plan is recovered from
    /// `log.messages` before `deserializeMessages` filters the unresolved
    /// ExitPlanMode tool_use out of the resumed conversation.
    #[test]
    fn resume_preserves_original_plan_messages_before_deserialization_matches_official() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        crate::services::hooks::test_support::capture_no_settings_hooks();
        let root = std::env::temp_dir().join(format!("resume-plan-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _project = PinnedProjectDir::at(&root);
        let _remote = EnvVarGuard::set("CLAUDE_CODE_ENVIRONMENT_KIND", "byoc");
        let _simple = EnvVarGuard::set("CLAUDE_CODE_SIMPLE", "1");
        struct Restore(String, Option<std::path::PathBuf>, std::path::PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                crate::bootstrap::state::switch_session(self.0.clone(), self.1.clone());
                crate::utils::plans::clear_plans_directory_cache();
                let _ = std::fs::remove_dir_all(&self.2);
            }
        }
        let _restore = Restore(
            crate::bootstrap::state::get_session_id(),
            crate::bootstrap::state::get_session_project_dir(),
            root.clone(),
        );
        crate::bootstrap::state::switch_session(uuid::Uuid::new_v4().to_string(), None);
        crate::utils::plans::clear_plans_directory_cache();
        let id = uuid::Uuid::new_v4().to_string();
        let path =
            crate::utils::session_storage::get_session_file_path(root.to_str().unwrap(), &id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let entries = [
            json!({"type":"user","uuid":"u","sessionId":id,"slug":"interrupted-plan",
                "cwd":root,"parentUuid":null,"timestamp":"2026-09-12T01:00:00Z",
                "message":{"role":"user","content":"plan"}}),
            json!({"type":"assistant","uuid":"a","sessionId":id,"slug":"interrupted-plan",
                "cwd":root,"parentUuid":"u","timestamp":"2026-09-12T01:00:01Z",
                "message":{"role":"assistant","content":[{"type":"tool_use","id":"pending",
                    "name":"ExitPlanMode","input":{"plan":"must survive interrupted permission"}}]}}),
        ];
        std::fs::write(
            path,
            entries
                .iter()
                .map(|row| format!("{row}\n"))
                .collect::<String>(),
        )
        .unwrap();
        let plan_path = root.join("plans/interrupted-plan.md");
        assert!(!plan_path.exists());
        let loaded =
            load_conversation_for_resume(Some(ResumeSource::SessionId(id.clone())), None).unwrap();
        assert!(!loaded.entries.iter().any(|row| row["uuid"] == "a"));
        assert_eq!(
            std::fs::read_to_string(plan_path).unwrap(),
            "must survive interrupted permission"
        );
        assert_eq!(
            crate::utils::plans::get_plan_slug(Some(&id)),
            "interrupted-plan"
        );
        crate::utils::plans::clear_plan_slug(Some(&id));
    }

    /// CC `loadFullLog` (`sessionStorage.ts:2982-2996`): with no
    /// user/assistant leaf the listed lite log comes back as it is, so a
    /// session holding only metadata (`/color red`, then exit) resumes with
    /// the listing's title and no agent color, mode or worktree.
    #[test]
    fn load_full_log_without_a_leaf_keeps_only_the_listed_fields() {
        crate::services::hooks::test_support::capture_no_settings_hooks();
        let id = "listed-session";
        let path = write_rows(&[
            json!({"type": "custom-title", "sessionId": id, "customTitle": "File title"}),
            json!({"type": "agent-color", "sessionId": id, "agentColor": "red"}),
            json!({"type": "mode", "sessionId": id, "mode": "coordinator"}),
            json!({"type": "worktree-state", "sessionId": id,
                "worktreeSession": {"worktreePath": "/wt", "originalCwd": "/repo"}}),
            json!({"type": "content-replacement", "sessionId": id,
                "replacements": [{"toolUseId": "t", "path": "p"}]}),
            json!({"type": "system", "uuid": "s1", "parentUuid": null, "sessionId": id,
                "subtype": "informational", "content": "note",
                "timestamp": "2026-11-02T00:00:00.000Z"}),
        ]);
        let mut log = listed(&path, id);
        log.custom_title = Some("Listed title".to_string());
        log.tag = Some("listed-tag".to_string());

        let load = |log: crate::types::logs::LogOption| {
            load_conversation_for_resume(Some(ResumeSource::Log(log)), None).unwrap()
        };
        let loaded = load(log.clone());
        let pathless = load(crate::types::logs::LogOption {
            full_path: None,
            ..log.clone()
        });
        std::fs::remove_file(&path).ok();

        for loaded in [&loaded, &pathless] {
            assert!(loaded.entries.is_empty());
            assert_eq!(loaded.session_id.as_deref(), Some(id));
            assert_eq!(loaded.custom_title.as_deref(), Some("Listed title"));
            assert_eq!(loaded.tag.as_deref(), Some("listed-tag"));
            assert_eq!(loaded.agent_color, None);
            assert_eq!(loaded.mode, None);
            assert_eq!(loaded.worktree_session, None);
            assert!(loaded.content_replacements.is_empty());
        }
        assert_eq!(loaded.full_path, Some(path.display().to_string()));
        assert_eq!(pathless.full_path, None);
    }

    /// CC `loadFullLog` (`sessionStorage.ts:3002-3050`): the session-scoped
    /// maps are read by the leaf's session ID; a leaf without one keeps the
    /// listed fields and drops the collapse state. The resumed ID is the
    /// listed log's own (`getSessionIdFromLog`).
    #[test]
    fn load_full_log_reads_metadata_by_the_leaf_session_id() {
        crate::services::hooks::test_support::capture_no_settings_hooks();
        let rows = |leaf_session: Option<&str>| {
            let mut user = json!({"type": "user", "uuid": "u1", "parentUuid": null,
                "timestamp": "2026-11-02T00:00:00.000Z",
                "message": {"role": "user", "content": "hello"}});
            if let Some(session) = leaf_session {
                user["sessionId"] = json!(session);
            }
            vec![
                user,
                json!({"type": "custom-title", "sessionId": "leaf", "customTitle": "Leaf title"}),
                json!({"type": "agent-color", "sessionId": "leaf", "agentColor": "blue"}),
                json!({"type": "marble-origami-commit", "sessionId": "leaf", "commit": "c"}),
            ]
        };
        let load = |log: &crate::types::logs::LogOption| {
            load_conversation_for_resume(Some(ResumeSource::Log(log.clone())), None).unwrap()
        };
        let mut log = listed(&write_rows(&rows(Some("leaf"))), "listed");
        log.custom_title = Some("Listed title".to_string());
        let by_leaf = load(&log);
        std::fs::remove_file(log.full_path.as_ref().unwrap()).ok();
        log.full_path = Some(write_rows(&rows(None)));
        let no_leaf_session = load(&log);
        std::fs::remove_file(log.full_path.as_ref().unwrap()).ok();

        assert!(!by_leaf.entries.is_empty());
        assert_eq!(by_leaf.session_id.as_deref(), Some("listed"));
        assert_eq!(by_leaf.custom_title.as_deref(), Some("Leaf title"));
        assert_eq!(by_leaf.agent_color.as_deref(), Some("blue"));
        assert_eq!(by_leaf.context_collapse_commits.len(), 1);

        assert!(!no_leaf_session.entries.is_empty());
        assert_eq!(
            no_leaf_session.custom_title.as_deref(),
            Some("Listed title")
        );
        assert_eq!(no_leaf_session.agent_color, None);
        assert!(no_leaf_session.context_collapse_commits.is_empty());
    }

    #[test]
    fn tool_result_uses_originating_tool_name_lookup() {
        let entries = vec![
            json!({
                "type": "assistant",
                "uuid": "a",
                "message": {
                    "content": [{
                        "type": "tool_use",
                        "id": "toolu_1",
                        "name": "Bash",
                        "input": {"command": "echo hi"}
                    }]
                }
            }),
            json!({
                "type": "user",
                "uuid": "u",
                "message": {
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": "toolu_1",
                        "content": "hi\n"
                    }]
                }
            }),
        ];

        let messages = renderable_messages_from_entries(&entries);
        let tool_result = messages
            .iter()
            .find_map(tool_result_of)
            .expect("expected tool result");

        // The row no longer stores a tool_name or a display shape.
        // This entry has no `toolUseResult`; visibility is a render-time
        // decision (`transcript_tool_result_should_emit_ui`) — CC's success
        // leaf returns null when the raw is missing
        // (`UserToolSuccessMessage.tsx:72`).
        assert_eq!(tool_result.tool_use_id.0, "toolu_1");
        assert_eq!(tool_result.derived_status(), ToolResultStatus::Success);
        assert_eq!(tool_result.content, "hi\n");
    }

    #[test]
    fn assistant_tool_use_uses_official_facing_name_and_summary() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Edit", "input": {"file_path": "a.txt", "old_string": "old", "new_string": "new"}}]}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_2", "name": "Grep", "input": {"pattern": "needle", "path": "/tmp/project"}}]}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_3", "name": "TaskOutput", "input": {"task_id": "task-abc", "block": false}}]}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_4", "name": "Agent", "input": {"description": "Review auth", "prompt": "Inspect auth", "subagent_type": "reviewer"}}]}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_5", "name": "Task", "input": {"description": "Run tests", "prompt": "Run the suite", "subagent_type": "worker", "name": "runner"}}]}
            }),
            json!({
                "type": "assistant",
                // `prompt` is required on every real Agent tool_use; CC hides
                // the row entirely when it (or `description`) is missing
                // (AgentTool/UI.tsx:472-483).
                "message": {"content": [{"type": "tool_use", "id": "toolu_6", "name": "Agent", "input": {"description": "Review storage", "prompt": "Inspect storage", "subagent_type": "reviewer", "model": "opus"}}]}
            }),
            // Cold recovery filters all-unresolved assistant messages. Pair the
            // uses so this fixture tests facing names rather than active state.
            json!({
                "type": "user",
                "message": {"content": [
                    {"type":"tool_result","tool_use_id":"toolu_1","content":"ok"},
                    {"type":"tool_result","tool_use_id":"toolu_2","content":"ok"},
                    {"type":"tool_result","tool_use_id":"toolu_3","content":"ok"},
                    {"type":"tool_result","tool_use_id":"toolu_4","content":"ok"},
                    {"type":"tool_result","tool_use_id":"toolu_5","content":"ok"},
                    {"type":"tool_result","tool_use_id":"toolu_6","content":"ok"}
                ]}
            }),
        ];

        let tool_uses = renderable_messages_from_entries(&entries)
            .into_iter()
            .collect::<Vec<_>>();
        let tool_uses_pairs = recovered_tool_rows(&tool_uses);
        let tool_uses = tool_uses_pairs;

        assert_eq!(
            tool_uses,
            vec![
                ("Update".to_string(), "a.txt".to_string()),
                (
                    "Search".to_string(),
                    "pattern: \"needle\", path: \"/tmp/project\"".to_string()
                ),
                // Same rule as the `model` note below, applied to TaskOutput:
                // `task_id` is a separate `renderToolUseTag`
                // (`TaskOutputTool.tsx:377-382`) and `renderToolUseMessage`
                // reads only `block` (`:369-375`). The summary never carries
                // the id, so this row is `non-blocking` alone.
                ("Task Output".to_string(), "non-blocking".to_string()),
                // CC `AgentTool/UI.tsx:989-1011#userFacingName` is the row's
                // bold name and `:472-483#renderToolUseMessage` is the
                // parenthesised text — the type never appears inside the
                // parens, and `@name` never appears in an UNGROUPED row at all
                // (only `renderGroupedAgentToolUse` prefixes it, `:862`).
                ("reviewer".to_string(), "Review auth".to_string()),
                // `subagent_type: "worker"` displays as "Agent" (`:1004-1007`).
                ("Agent".to_string(), "Run tests".to_string()),
                // `model` is a separate `renderToolUseTag` (`:485-512`), not a
                // suffix on the summary.
                ("reviewer".to_string(), "Review storage".to_string()),
            ]
        );
    }

    #[test]
    fn skill_tool_use_and_result_match_official_ui_shape() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Skill", "input": {"skill": "review-pr"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "Launching skill: review-pr", "is_error": false}]},
                "toolUseResult": {"success": true, "commandName": "review-pr", "allowedTools": ["Read", "Grep"], "model": "opus", "status": "inline"}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_2", "name": "Skill", "input": {"skill": "legacy", "loadedFrom": "commands_DEPRECATED"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_2", "content": "Skill completed", "is_error": false}]},
                "toolUseResult": {"success": true, "commandName": "legacy", "status": "forked", "agentId": "agent-1", "result": "done"}
            }),
        ];

        let messages = renderable_messages_from_entries(&entries);
        let tool_uses = messages.iter().cloned().collect::<Vec<_>>();
        let tool_uses = recovered_tool_rows(&tool_uses);
        assert_eq!(
            tool_uses,
            owned_pairs(&[("Skill", "review-pr"), ("Skill", "/legacy")])
        );

        // No Skill display shape — the raw `toolUseResult` rides each
        // row and the by-tool-name renderer consumes it.
        let results = messages
            .iter()
            .filter_map(tool_result_of)
            .collect::<Vec<_>>();
        assert_eq!(
            rendered_tool_result_text(&messages, results[0]),
            "Successfully loaded skill · 2 tools allowed · opus"
        );
        assert_eq!(rendered_tool_result_text(&messages, results[1]), "Done");
    }

    #[test]
    fn agent_tool_result_maps_official_completed_and_launch_rows() {
        let completed_entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_agent", "name": "Agent", "input": {"description": "Review auth", "prompt": "Inspect auth"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_agent", "content": "raw", "is_error": false}]},
                "toolUseResult": {
                    "status": "completed",
                    "agentId": "agent-1",
                    "prompt": "Inspect auth",
                    "content": [{"type": "text", "text": "All good"}],
                    "totalToolUseCount": 3,
                    "totalDurationMs": 4200,
                    "totalTokens": 12500,
                    // The agentToolResultSchema usage object requires all
                    // seven keys (five nullable).
                    "usage": {
                        "input_tokens": 1,
                        "output_tokens": 2,
                        "cache_creation_input_tokens": null,
                        "cache_read_input_tokens": null,
                        "server_tool_use": null,
                        "service_tier": null,
                        "cache_creation": null
                    }
                }
            }),
        ];
        let completed_rows = renderable_messages_from_entries(&completed_entries);
        let completed = completed_rows
            .iter()
            .find_map(tool_result_of)
            .expect("expected completed agent result");
        // The parser keeps CC's raw wire content; the visible line derives at
        // render from the raw `toolUseResult` (batch D3 item 6).
        assert_eq!(completed.content, "raw");
        assert!(
            rendered_tool_result_text(&completed_rows, completed)
                .starts_with("Done (3 tool uses · 12.5k tokens · 4s)")
        );

        let async_entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_async", "name": "Task", "input": {"description": "Run tests", "prompt": "cargo test"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_async", "content": "raw", "is_error": false}]},
                "toolUseResult": {"status": "async_launched", "agentId": "agent-2", "description": "Run tests", "prompt": "cargo test", "outputFile": "/tmp/agent.out"}
            }),
        ];
        let async_rows = renderable_messages_from_entries(&async_entries);
        let async_result = async_rows
            .iter()
            .find_map(tool_result_of)
            .expect("expected async agent result");
        assert_eq!(async_result.content, "raw");
        assert!(
            rendered_tool_result_text(&async_rows, async_result).starts_with("Backgrounded agent")
        );
    }

    #[test]
    fn worktree_tool_use_and_result_match_official_visible_ui_shape() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "EnterWorktree", "input": {"name": "feature"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "Created worktree", "is_error": false}]},
                "toolUseResult": {"worktreePath": "/tmp/project-feature", "worktreeBranch": "feature", "message": "Created worktree"}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_2", "name": "ExitWorktree", "input": {"action": "keep"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_2", "content": "Kept worktree", "is_error": false}]},
                "toolUseResult": {"action": "keep", "originalCwd": "/tmp/project", "worktreePath": "/tmp/project-feature", "worktreeBranch": "feature", "message": "Kept worktree"}
            }),
        ];

        let messages = renderable_messages_from_entries(&entries);
        let tool_uses = messages.iter().cloned().collect::<Vec<_>>();
        let tool_uses = recovered_tool_rows(&tool_uses);
        assert_eq!(
            tool_uses,
            owned_pairs(&[
                ("Creating worktree", "Creating worktree…"),
                ("Exiting worktree", "Exiting worktree…"),
            ])
        );

        // No worktree display shapes — the raw rides the rows and the
        // by-tool-name renderers derive the bodies from it.
        let results = messages
            .iter()
            .filter_map(tool_result_of)
            .collect::<Vec<_>>();
        let rendered = crate::tools::enter_worktree_tool::ui::render_tool_result_message(
            results[0].tool_use_result.as_ref(),
        );
        assert_eq!(rendered[0].text, "Switched to worktree on branch feature");
        assert_eq!(rendered[1].text, "/tmp/project-feature");
        let rendered = crate::tools::exit_worktree_tool::ui::render_tool_result_message(
            results[1].tool_use_result.as_ref(),
        );
        assert_eq!(rendered[0].text, "Kept worktree (branch feature)");
        assert_eq!(rendered[1].text, "Returned to /tmp/project");
    }

    #[test]
    fn config_tool_use_and_result_match_official_ui_shape() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Config", "input": {"setting": "theme"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "theme = \"dark\"", "is_error": false}]},
                "toolUseResult": {"success": true, "operation": "get", "setting": "theme", "value": "dark"}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_2", "name": "Config", "input": {"setting": "theme", "value": "light"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_2", "content": "Set theme to \"light\"", "is_error": false}]},
                "toolUseResult": {"success": true, "operation": "set", "setting": "theme", "previousValue": "dark", "newValue": "light"}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_3", "name": "Config", "input": {}}]}
            }),
        ];

        // The unresolved toolu_3 use is dropped by the deserialize-stage
        // filter (CC conversationRecovery.ts:187-189), which runs before the
        // parser in the real resume pipeline.
        let messages = renderable_messages_from_entries(
            &crate::utils::conversation::deserialize_messages(entries),
        );
        let tool_uses = messages.iter().cloned().collect::<Vec<_>>();
        let tool_uses = recovered_tool_rows(&tool_uses);
        assert_eq!(
            tool_uses,
            owned_pairs(&[
                ("Config", "Getting theme"),
                ("Config", "Setting theme to \"light\""),
            ])
        );

        // No display shape — the raw `toolUseResult` rides each row and
        // the by-tool-name renderer consumes it.
        let results = messages
            .iter()
            .filter_map(tool_result_of)
            .collect::<Vec<_>>();
        assert_eq!(
            rendered_tool_result_text(&messages, results[0]),
            "theme = \"dark\""
        );
        assert_eq!(
            rendered_tool_result_text(&messages, results[1]),
            "Set theme to \"light\""
        );
    }

    #[test]
    fn lsp_tool_use_and_result_match_official_ui_shape() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "LSP", "input": {"operation": "findReferences", "filePath": "/tmp/project/src/main.rs", "line": 7, "character": 12}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "Found 2 references", "is_error": false}]},
                "toolUseResult": {"operation": "findReferences", "result": "src/main.rs:7:12\nsrc/lib.rs:3:4", "filePath": "/tmp/project/src/main.rs", "resultCount": 2, "fileCount": 2}
            }),
        ];

        let messages = renderable_messages_from_entries(&entries);
        let tool_use = messages
            .iter()
            .find_map(|message| {
                recovered_tool_rows(std::slice::from_ref(message))
                    .into_iter()
                    .next()
            })
            .expect("expected LSP tool use");
        assert_eq!(tool_use.0, "LSP");
        assert_eq!(
            tool_use.1,
            "operation: \"findReferences\", file: \"/tmp/project/src/main.rs\", position: 7:12"
        );

        // No display shape — the raw `toolUseResult` rides the row and
        // the by-tool-name renderer consumes it (LSPResultSummary collapsed).
        let result = messages
            .iter()
            .find_map(tool_result_of)
            .expect("expected LSP tool result");
        assert_eq!(
            rendered_tool_result_text(&messages, result),
            "Found 2 references across 2 files (ctrl+o to expand)"
        );
    }

    #[test]
    fn remote_trigger_tool_use_and_result_match_official_ui_shape() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "RemoteTrigger", "input": {"action": "run", "trigger_id": "nightly"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "HTTP 202\n{\"ok\":true}", "is_error": false}]},
                "toolUseResult": {"status": 202, "json": "{\n  \"ok\": true\n}"}
            }),
        ];

        let messages = renderable_messages_from_entries(&entries);
        let tool_use = messages
            .iter()
            .find_map(|message| {
                recovered_tool_rows(std::slice::from_ref(message))
                    .into_iter()
                    .next()
            })
            .expect("expected RemoteTrigger tool use");
        assert_eq!(
            tool_use,
            ("RemoteTrigger".to_string(), "run nightly".to_string())
        );

        let result = messages
            .iter()
            .find_map(tool_result_of)
            .expect("expected RemoteTrigger tool result");
        // Raw wire content stays (D3 item 6); the pretty JSON derives at
        // render from the raw `toolUseResult`.
        assert_eq!(result.content, "HTTP 202\n{\"ok\":true}");
        // CC RemoteTriggerTool/UI.tsx:11-19 renders the line count, never the
        // JSON body — `HTTP {status} ({lines} lines)`.
        assert_eq!(
            rendered_tool_result_text(&messages, result),
            "HTTP 202 (3 lines)"
        );
        // No display shape — the raw `toolUseResult` rides the row.
        assert_eq!(
            result.tool_use_result,
            Some(json!({"status": 202, "json": "{\n  \"ok\": true\n}"}))
        );
    }

    #[test]
    fn task_stop_tool_matches_official_use_and_result_ui_shape() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "TaskStop", "input": {"task_id": "task_1"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "{\"task_id\":\"task_1\"}", "is_error": false}]},
                "toolUseResult": {"message": "Successfully stopped task", "task_id": "task_1", "task_type": "local_bash", "command": "cargo test"}
            }),
        ];

        let messages = renderable_messages_from_entries(&entries);
        let tool_use = messages
            .iter()
            .find_map(|message| {
                recovered_tool_rows(std::slice::from_ref(message))
                    .into_iter()
                    .next()
            })
            .expect("expected TaskStop tool use");
        assert_eq!(tool_use, ("Stop Task".to_string(), String::new()));

        let result = messages
            .iter()
            .find_map(tool_result_of)
            .expect("expected TaskStop tool result");
        // No display shape — the raw `toolUseResult` rides the row and
        // the by-tool-name renderer consumes it.
        assert_eq!(
            rendered_tool_result_text(&messages, result),
            "cargo test · stopped"
        );
    }

    #[test]
    fn schedule_cron_tools_match_official_use_and_result_ui_shape() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "CronCreate", "input": {"cron": "7 * * * *", "prompt": "check the deployment status and report a concise summary"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "Scheduled recurring job cron_1", "is_error": false}]},
                "toolUseResult": {"id": "cron_1", "humanSchedule": "hourly at :07", "recurring": true}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_2", "name": "CronDelete", "input": {"id": "cron_1"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_2", "content": "Cancelled job cron_1.", "is_error": false}]},
                "toolUseResult": {"id": "cron_1"}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_3", "name": "CronList", "input": {}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_3", "content": "cron_2 — daily", "is_error": false}]},
                "toolUseResult": {"jobs": [{"id": "cron_2", "humanSchedule": "daily at 09:00", "prompt": "standup", "cron": "0 9 * * *"}]}
            }),
        ];

        let messages = renderable_messages_from_entries(&entries);
        let tool_uses = messages.iter().cloned().collect::<Vec<_>>();
        let tool_uses = recovered_tool_rows(&tool_uses);
        assert_eq!(
            tool_uses,
            owned_pairs(&[
                (
                    "CronCreate",
                    "7 * * * *: check the deployment status and report a concise summary",
                ),
                ("CronDelete", "cron_1"),
                ("CronList", ""),
            ])
        );

        // No cron display shapes — the raw rides the rows and the
        // by-tool-name renderers derive the summaries from it.
        let results = messages
            .iter()
            .filter_map(tool_result_of)
            .collect::<Vec<_>>();
        let rendered = crate::tools::schedule_cron_tool::ui::render_create_result_message(
            results[0].tool_use_result.as_ref(),
        );
        assert_eq!(rendered[0].text, "Scheduled cron_1 (hourly at :07)");
        let rendered = crate::tools::schedule_cron_tool::ui::render_delete_result_message(
            results[1].tool_use_result.as_ref(),
        );
        assert_eq!(rendered[0].text, "Cancelled cron_1");
        let rendered = crate::tools::schedule_cron_tool::ui::render_list_result_message(
            results[2].tool_use_result.as_ref(),
        );
        assert_eq!(rendered[0].text, "cron_2 daily at 09:00");
    }

    #[test]
    fn generic_mcp_tool_matches_official_input_and_result_ui_shape() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "mcp__slack__send_message", "input": {"channel": "ops", "text": "hello"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "sent", "is_error": false}]},
                "toolUseResult": "sent"
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_2", "name": "mcp__media__describe", "input": {}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_2", "content": "", "is_error": false}]},
                "toolUseResult": [{"type": "text", "text": "caption"}, {"type": "image", "source": {"type": "base64"}}]
            }),
        ];

        let messages = renderable_messages_from_entries(&entries);
        let tool_uses = messages.iter().cloned().collect::<Vec<_>>();
        let tool_uses = recovered_tool_rows(&tool_uses);
        assert_eq!(
            tool_uses,
            owned_pairs(&[
                (
                    "mcp__slack__send_message",
                    "channel: \"ops\", text: \"hello\"",
                ),
                ("mcp__media__describe", ""),
            ])
        );

        let results = messages
            .iter()
            .filter_map(tool_result_of)
            .collect::<Vec<_>>();
        // No Mcp display shape — the raw `toolUseResult` rides each row
        // and the by-tool-name dispatch renders it with the lookup input.
        assert_eq!(results[0].content, "sent");
        // Raw wire content stays empty (D3 item 6); the caption derives at
        // render from the row's raw content blocks.
        assert_eq!(results[1].content, "");
        let rendered = rendered_tool_result_text(
            &messages,
            messages.iter().filter_map(tool_result_of).nth(1).unwrap(),
        );
        assert!(rendered.contains("caption"));
        assert!(rendered.contains("[Image]"));
    }

    #[test]
    fn mcp_resource_tools_match_official_use_and_result_ui_shape() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "ListMcpResourcesTool", "input": {"server": "memory"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "[]", "is_error": false}]},
                "toolUseResult": []
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_2", "name": "ReadMcpResourceTool", "input": {"server": "memory", "uri": "mem://note"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_2", "content": "{}", "is_error": false}]},
                "toolUseResult": {"contents": [{"uri": "mem://note", "mimeType": "text/plain", "text": "hello"}]}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_3", "name": "ReadMcpResourceTool", "input": {"server": "memory"}}]}
            }),
        ];

        // The unresolved toolu_3 use drops at the deserialize stage
        // (CC conversationRecovery.ts:187-189), before the parser.
        let messages = renderable_messages_from_entries(
            &crate::utils::conversation::deserialize_messages(entries),
        );
        let tool_uses = messages.iter().cloned().collect::<Vec<_>>();
        let tool_uses = recovered_tool_rows(&tool_uses);
        assert_eq!(
            tool_uses,
            owned_pairs(&[
                (
                    "listMcpResources",
                    "List MCP resources from server \"memory\"",
                ),
                (
                    "readMcpResource",
                    "Read resource \"mem://note\" from server \"memory\"",
                ),
            ])
        );

        // No MCP-resource display shapes — the raw rides the rows and
        // the by-tool-name renderers derive the bodies from it.
        let results = messages
            .iter()
            .filter_map(tool_result_of)
            .collect::<Vec<_>>();
        let rendered = crate::tools::list_mcp_resources_tool::ui::render_tool_result_message(
            results[0].tool_use_result.as_ref(),
        );
        assert_eq!(rendered[0].text, "(No resources found)");
        let rendered = crate::tools::read_mcp_resource_tool::ui::render_tool_result_message(
            results[1].tool_use_result.as_ref(),
        );
        assert!(rendered[0].text.contains("mem://note"));
    }

    #[test]
    fn config_tool_reject_and_error_paths_use_official_visible_copy() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Config", "input": {"setting": "theme", "value": "dark"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": REJECT_MESSAGE}]}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_2", "name": "Config", "input": {"setting": "theme", "value": "invalid"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_2", "content": "Error: Invalid value", "is_error": true}]},
                "toolUseResult": {"success": false, "operation": "set", "setting": "theme", "error": "Invalid value"}
            }),
        ];

        let results = renderable_messages_from_entries(&entries)
            .into_iter()
            .filter_map(into_tool_result)
            .map(|result| (result.derived_status(), result.content))
            .collect::<Vec<_>>();

        assert_eq!(results[0].0, ToolResultStatus::Rejected);
        // Reject rows keep the sentinel verbatim; the renderer derives
        // the "Config change rejected" copy at render time.
        assert_eq!(results[0].1, REJECT_MESSAGE);
        // An error row carries no display shape; the error leaf renders
        // from the wire content (`Error: {error}`, is_error: true).
        assert_eq!(results[1].0, ToolResultStatus::Error);
        assert_eq!(results[1].1, "Error: Invalid value");
    }

    #[test]
    fn synthetic_empty_assistant_messages_are_suppressed_like_official_renderer() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "text", "text": NO_RESPONSE_REQUESTED}]}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "text", "text": "(no content)"}]}
            }),
        ];

        // CC keeps the rows (Messages.tsx has no empty-text filter) and
        // `AssistantTextMessage` null-renders them (AssistantTextMessage.tsx
        // :73-75 isEmptyMessageText, :91-92 NO_RESPONSE_REQUESTED). The
        // converged parser keeps them too; suppression is the component's.
        let messages = renderable_messages_from_entries(&entries);
        assert_eq!(messages.len(), 2);
        use iocraft::prelude::ElementExt as _;
        for row in &messages {
            let RenderableMessageKind::Assistant { message } = &row.kind else {
                panic!("expected assistant text rows, got {row:?}");
            };
            let Some(crate::types::message::AssistantContent::Text(text)) =
                message.first_content_block()
            else {
                panic!("expected text block");
            };
            let canvas = iocraft::prelude::element! {
                iocraft::prelude::ContextProvider(
                    value: iocraft::prelude::Context::owned(*crate::utils::theme::current()),
                ) {
                    crate::components::messages::assistant_text_message::AssistantTextMessage(
                        content: text.clone(),
                    )
                }
            }
            .render(None)
            .to_string();
            assert_eq!(canvas.trim(), "");
        }
    }

    #[test]
    fn hidden_tool_use_and_success_result_are_suppressed_when_official_renderer_is_null() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "TodoWrite", "input": {"todos": []}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "Todos have been modified successfully.", "is_error": false}]},
                "toolUseResult": {"oldTodos": [], "newTodos": []}
            }),
        ];

        // The parser keeps both rows whole (CC keeps restored messages whole);
        // the nonvisual tool_use row and the nonvisual success result are both
        // hidden by the render-list filter.
        let messages = renderable_messages_from_entries(&entries);
        assert_eq!(messages.len(), 2);
        assert!(
            crate::components::messages_list::filter_non_rendering_messages(messages, false)
                .is_empty()
        );
    }

    #[test]
    fn hidden_task_v2_tool_uses_and_success_results_follow_official_null_renderers() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_create", "name": "TaskCreate", "input": {"subject": "Review auth", "description": "Inspect auth"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_create", "content": "Task #1 created successfully: Review auth", "is_error": false}]},
                "toolUseResult": {"task": {"id": "1", "subject": "Review auth"}}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_get", "name": "TaskGet", "input": {"taskId": "1"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_get", "content": "Task #1: Review auth", "is_error": false}]},
                "toolUseResult": {"task": {"id": "1", "subject": "Review auth", "description": "Inspect auth", "status": "pending", "blocks": [], "blockedBy": []}}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_list", "name": "TaskList", "input": {}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_list", "content": "#1 [pending] Review auth", "is_error": false}]},
                "toolUseResult": {"tasks": [{"id": "1", "subject": "Review auth", "status": "pending", "blockedBy": []}]}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_update", "name": "TaskUpdate", "input": {"taskId": "1", "status": "completed"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_update", "content": "Updated task #1 status", "is_error": false}]},
                "toolUseResult": {"success": true, "taskId": "1", "updatedFields": ["status"]}
            }),
        ];

        // All eight rows survive the parse whole; the four nonvisual tool uses
        // and the four nonvisual success results are all hidden by the
        // render-list filter.
        let messages = renderable_messages_from_entries(&entries);
        assert_eq!(messages.len(), 8);
        let results = messages
            .iter()
            .filter_map(tool_result_of)
            .collect::<Vec<_>>();
        assert_eq!(results.len(), 4);
        assert!(
            crate::components::messages_list::filter_non_rendering_messages(messages, false)
                .is_empty()
        );
    }

    #[test]
    fn hidden_team_tool_use_and_success_results_are_suppressed_like_official_empty_name_tools() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "TeamCreate", "input": {"team_name": "reviewers"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": {"team_name": "reviewers"}, "is_error": false}]},
                "toolUseResult": {"team_name": "reviewers", "team_file_path": "/tmp/team.json", "lead_agent_id": "team-lead@reviewers"}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_2", "name": "TeamDelete", "input": {}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_2", "content": {"success": true}, "is_error": false}]},
                "toolUseResult": {"success": true, "team_name": "reviewers", "message": "deleted"}
            }),
        ];

        // All four rows survive the parse whole; the two nonvisual tool uses
        // and the two nonvisual success results are all hidden by the
        // render-list filter.
        let messages = renderable_messages_from_entries(&entries);
        assert_eq!(messages.len(), 4);
        let results = messages
            .iter()
            .filter_map(tool_result_of)
            .collect::<Vec<_>>();
        assert_eq!(results.len(), 2);
        assert!(
            crate::components::messages_list::filter_non_rendering_messages(messages, false)
                .is_empty()
        );
    }

    #[test]
    fn brief_tool_use_is_hidden_but_result_uses_official_message_payload() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "SendUserMessage", "input": {"message": "ignored input"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "Message delivered to user.", "is_error": false}]},
                "toolUseResult": {
                    "message": "Hello **there**",
                    "attachments": [{"path": "/tmp/report.txt", "size": 2048, "isImage": false}]
                }
            }),
        ];

        // The nonvisual SendUserMessage tool_use row hides at the render-list
        // filter (D3 item 6).
        let messages = crate::components::messages_list::filter_non_rendering_messages(
            renderable_messages_from_entries(&entries),
            false,
        );
        assert_eq!(messages.len(), 1);
        let result = tool_result_of(&messages[0]).expect("expected SendUserMessage result");
        assert_eq!(result.content, "Message delivered to user.");
        // No Brief display shape — the raw `toolUseResult` rides the
        // row and the success leaf renders the component from it.
        let output = crate::tools::brief_tool::ui::parse_output(
            result
                .tool_use_result
                .as_ref()
                .expect("raw should ride the row"),
        )
        .expect("raw should parse with the Brief output schema");
        assert_eq!(output.message, "Hello **there**");
        assert_eq!(output.attachments.as_deref().map(<[_]>::len), Some(1));
    }

    #[test]
    fn structured_output_tool_use_and_result_match_official_minimal_ui() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "StructuredOutput", "input": {"ok": true, "count": 2}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "Structured output provided successfully", "is_error": false}]},
                // CC's `toolUseResult` for this tool is the bare Output string
                // (`call()` data, SyntheticOutputTool.ts:59-65).
                "toolUseResult": "Structured output provided successfully"
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_2", "name": "StructuredOutput", "input": {}}]}
            }),
        ];

        // The unresolved toolu_2 use drops at the deserialize stage
        // (CC conversationRecovery.ts:187-189), before the parser. That leaves
        // a trailing tool_result whose tool is not one of the three terminal
        // ones (conversationRecovery.ts:364-368), so the stage reads it as
        // `interrupted_turn` and appends the continuation user message
        // (:213-225) plus the NO_RESPONSE_REQUESTED sentinel after it
        // (:231-245) — four rows. The sentinel null-renders at the component
        // (AssistantTextMessage.tsx:91-92).
        let messages = renderable_messages_from_entries(
            &crate::utils::conversation::deserialize_messages(entries),
        );
        assert_eq!(messages.len(), 4);
        let (_, description) = recovered_tool_rows(std::slice::from_ref(&messages[0]))
            .into_iter()
            .next()
            .expect("expected StructuredOutput tool use");
        assert_eq!(description, "ok: true, count: 2");

        let result = tool_result_of(&messages[1]).expect("expected StructuredOutput result");
        assert_eq!(result.content, "Structured output provided successfully");
        // No display shape — the raw string rides the row and renders
        // verbatim (`renderToolResultMessage(output) => output`).
        assert_eq!(
            rendered_tool_result_text(&messages, result),
            "Structured output provided successfully"
        );
    }

    #[test]
    fn send_message_tool_use_and_result_follow_official_visibility_rules() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "SendMessage", "input": {"to": "alice", "message": {"type": "plan_approval_response", "approve": true}}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "Response sent", "is_error": false}]},
                "toolUseResult": {"success": true, "message": "Response sent"}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_2", "name": "SendMessage", "input": {"to": "bob", "message": "hello"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_2", "content": "Message sent", "is_error": false}]},
                "toolUseResult": {"success": true, "message": "Message sent", "routing": {"target": "@bob"}}
            }),
        ];

        // All four rows survive the parse; the nonvisual plain "hello"
        // tool_use row and its nonvisual result both hide at the render-list
        // filter, while the visible plan-approval pair is unchanged.
        let messages = renderable_messages_from_entries(&entries);
        assert_eq!(messages.len(), 4);
        let (tool_name, description) = recovered_tool_rows(std::slice::from_ref(&messages[0]))
            .into_iter()
            .next()
            .expect("expected SendMessage tool use");
        assert_eq!(tool_name, "SendMessage");
        assert_eq!(description, "approve plan from: alice");
        assert_eq!(
            crate::components::messages_list::filter_non_rendering_messages(
                messages.clone(),
                false
            )
            .len(),
            2
        );

        let result = tool_result_of(&messages[1]).expect("expected SendMessage result");
        assert_eq!(result.content, "Response sent");
        // No SendMessage display shape — the raw rides the row and the
        // by-tool-name renderer consumes it.
        assert_eq!(
            rendered_tool_result_text(&messages, result),
            "Response sent"
        );
    }

    #[test]
    fn webfetch_success_uses_official_received_summary() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "WebFetch", "input": {"url": "https://example.com"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "long fetched markdown", "is_error": false}]},
                "toolUseResult": {"bytes": 25540, "code": 200, "codeText": "OK", "result": "long fetched markdown", "durationMs": 12, "url": "https://example.com"}
            }),
        ];

        let messages = renderable_messages_from_entries(&entries);
        let tool_result = tool_result_of(&messages[1]).expect("expected WebFetch result");

        // No WebFetch display shape — the raw rides the row and the
        // by-tool-name renderer derives the received summary from it.
        assert_eq!(tool_result.content, "long fetched markdown");
        assert_eq!(
            rendered_tool_result_text(&messages, tool_result),
            "Received 25 KB (200 OK)"
        );
    }

    #[test]
    fn websearch_success_counts_official_result_objects_only() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "WebSearch", "input": {"query": "rust"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "done", "is_error": false}]},
                "toolUseResult": {
                    "query": "rust",
                    "durationSeconds": 1.6,
                    "results": [
                        {"tool_use_id": "srvtoolu_1", "content": [{"title": "a", "url": "https://a"}]},
                        "diagnostic",
                        {"tool_use_id": "srvtoolu_2", "content": []}
                    ]
                }
            }),
        ];

        let messages = renderable_messages_from_entries(&entries);
        let result = tool_result_of(&messages[1]).expect("expected WebSearch result");

        // No WebSearch display shape — the raw rides the row; string
        // entries in results[] never count as searches (UI.tsx:13-30).
        assert_eq!(result.content, "done");
        assert_eq!(
            rendered_tool_result_text(&messages, result),
            "Did 2 searches in 2s"
        );
    }

    #[test]
    fn ask_user_question_success_uses_answers_summary() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "AskUserQuestion", "input": {"questions": []}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "Your questions have been answered", "is_error": false}]},
                // CC's call() echoes questions alongside answers
                // (AskUserQuestionTool.tsx:296-300); the output schema
                // requires both.
                "toolUseResult": {"questions": [], "answers": {"Proceed?": "Yes"}}
            }),
        ];

        // The nonvisual AskUserQuestion tool_use row is hidden by the
        // render-list filter (CC AssistantToolUseMessage returns null), not
        // pre-dropped by the parser (batch D3 item 6). Lookups stay built
        // from the unfiltered rows, like the real pipeline.
        let all_rows = renderable_messages_from_entries(&entries);
        let messages = crate::components::messages_list::filter_non_rendering_messages(
            all_rows.clone(),
            false,
        );
        assert_eq!(messages.len(), 1);
        let result = tool_result_of(&messages[0]).expect("expected ask-user-question result");
        // Raw wire content stays; the answers copy derives at render from the
        // raw `toolUseResult`.
        assert_eq!(result.content, "Your questions have been answered");
        assert_eq!(
            rendered_tool_result_text(&all_rows, result),
            "⏺ User answered Claude's questions:\n· Proceed? → Yes"
        );
    }

    #[test]
    fn ask_user_question_rejected_uses_official_declined_copy() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "AskUserQuestion", "input": {"questions": []}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": REJECT_MESSAGE}]}
            }),
        ];

        // Nonvisual tool_use row hidden at the render-list filter (D3 item 6).
        let messages = crate::components::messages_list::filter_non_rendering_messages(
            renderable_messages_from_entries(&entries),
            false,
        );
        assert_eq!(messages.len(), 1);
        let result =
            tool_result_of(&messages[0]).expect("expected ask-user-question rejection result");
        assert_eq!(result.derived_status(), ToolResultStatus::Rejected);
        // The reject sentinel stays in `content` verbatim; the declined
        // copy is derived from the display at render time.
        assert_eq!(result.content, REJECT_MESSAGE);
        // The rejected leaf renders from the tool name.
    }

    #[test]
    fn enter_exit_plan_mode_tools_use_official_hidden_tool_use_and_result_display_shape() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "EnterPlanMode", "input": {}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "Entered plan mode", "is_error": false}]},
                "toolUseResult": {"message": "Entered plan mode"}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_2", "name": "ExitPlanMode", "input": {}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_2", "content": "User has approved your plan", "is_error": false}]},
                "toolUseResult": {"plan": "## Plan\nShip it", "filePath": "/tmp/project/.claude/plans/plan.md", "isAgent": false}
            }),
        ];

        // Hidden EnterPlanMode/ExitPlanMode tool_use rows drop at the
        // render-list filter (D3 item 6), and the visible copy derives at
        // render from the raw `toolUseResult` — raw wire content stays.
        let all_rows = renderable_messages_from_entries(&entries);
        let messages = crate::components::messages_list::filter_non_rendering_messages(
            all_rows.clone(),
            false,
        );
        assert_eq!(messages.len(), 2);
        let results = messages
            .iter()
            .filter_map(tool_result_of)
            .collect::<Vec<_>>();

        // Rows carry no tool_name — the EnterPlanMode/ExitPlanMode
        // display variants themselves prove which tool the lookup resolved.
        assert_eq!(results[0].content, "Entered plan mode");
        assert_eq!(
            rendered_tool_result_text(&all_rows, results[0]),
            "⏺ Entered plan mode\nClaude is now exploring and designing an implementation approach."
        );
        assert_eq!(results[1].content, "User has approved your plan");
        // CC ExitPlanModeTool/UI.tsx:58-64 leads with the mode-colored
        // BLACK_CIRCLE, exactly like the EnterPlanMode line above.
        assert!(
            rendered_tool_result_text(&all_rows, results[1])
                .starts_with("⏺ User approved Claude's plan")
        );
        assert!(rendered_tool_result_text(&all_rows, results[1]).contains("Plan saved to:"));
    }

    #[test]
    fn enter_exit_plan_mode_rejected_paths_use_official_visible_copy() {
        let rejected_plan = format!("{PLAN_REJECTION_PREFIX}## Plan\nRevise it");
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "EnterPlanMode", "input": {}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": REJECT_MESSAGE}]}
            }),
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_2", "name": "ExitPlanMode", "input": {}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_2", "content": rejected_plan, "is_error": true}]}
            }),
        ];

        // Hidden plan-mode tool_use rows drop at the render-list filter (D3
        // item 6).
        let messages = crate::components::messages_list::filter_non_rendering_messages(
            renderable_messages_from_entries(&entries),
            false,
        );
        assert_eq!(messages.len(), 2);
        let results = messages
            .iter()
            .filter_map(tool_result_of)
            .map(|result| (result.derived_status(), &result.content))
            .collect::<Vec<_>>();

        assert_eq!(results[0].0, ToolResultStatus::Rejected);
        // The reject sentinel stays in `content` verbatim; the declined
        // copy derives at render time from the tool name
        // (`UserToolRejectMessage`).
        assert_eq!(results[0].1, REJECT_MESSAGE);
        assert_eq!(results[1].0, ToolResultStatus::Error);
        assert!(results[1].1.starts_with(PLAN_REJECTION_PREFIX));
        let rejected_lines =
            crate::components::messages::user_tool_result_message::render_tool_result_lines_for_result(
                "ExitPlanMode",
                ToolResultStatus::Error,
                results[1].1,
                None,
                None,
                &[],
                Default::default(),
            );
        assert_eq!(rejected_lines[0].text, "User rejected Claude's plan:");
        assert_eq!(rejected_lines[1].text, "## Plan");
        assert_eq!(rejected_lines[2].text, "Revise it");
    }

    #[test]
    fn task_output_local_bash_uses_task_output_text() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "TaskOutput", "input": {"task_id": "abc", "block": true}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "<output>ignored xml</output>", "is_error": false}]},
                "toolUseResult": {"retrieval_status": "success", "task": {"task_id": "abc", "task_type": "local_bash", "status": "completed", "description": "build", "output": "build ok", "exitCode": 0}}
            }),
        ];

        let rows = renderable_messages_from_entries(&entries);
        let result = rows.iter().find_map(tool_result_of).unwrap();
        // Raw wire content stays (D3 item 6); the task output text derives at
        // render from the raw `toolUseResult`.
        assert_eq!(result.content, "<output>ignored xml</output>");
        assert_eq!(rendered_tool_result_text(&rows, result), "build ok");
        // No TaskOutput display shape — the raw `toolUseResult` rides the row.
    }

    #[test]
    fn orphan_tool_result_is_suppressed_like_official_lookup_miss() {
        let entries = vec![json!({
            "type": "user",
            "message": {"content": [{"type": "tool_result", "tool_use_id": "missing", "content": "orphan"}]}
        })];

        // CC keeps the message whole (conversationRecovery.ts:154); the null
        // happens at render — `UserToolResultMessage.tsx:43-46` returns null
        // when the tool_use lookup misses. The row therefore exists and
        // renders nothing (empty tool_name = lookup miss).
        let messages = renderable_messages_from_entries(&entries);
        assert_eq!(messages.len(), 1);
        let result = tool_result_of(&messages[0]).expect("orphan tool_result row");
        use iocraft::prelude::ElementExt as _;
        let canvas = iocraft::prelude::element! {
            iocraft::prelude::ContextProvider(
                value: iocraft::prelude::Context::owned(*crate::utils::theme::current()),
            ) {
                crate::components::messages::user_tool_result_message::UserToolResultMessage(
                    tool_name: String::new(),
                    content: result.content.clone(),
                    is_error: result.is_error,
                    verbose: false,
                    is_transcript_mode: false,
                )
            }
        }
        .render(None)
        .to_string();
        assert_eq!(canvas.trim(), "");
    }

    #[test]
    fn task_status_attachment_maps_for_teammate_shutdown_collapse() {
        let entries = vec![json!({
            "type": "attachment",
            "attachment": {
                "type": "task_status",
                "taskId": "task-1",
                "taskType": "in_process_teammate",
                "status": "completed",
                "description": "reviewer"
            }
        })];

        let messages = renderable_messages_from_entries(&entries);
        assert_eq!(messages.len(), 1);
        assert!(matches!(
            &messages[0].kind,
            RenderableMessageKind::Attachment(Attachment::TaskStatus {
                task_id,
                task_type,
                status,
                description,
                ..
            }) if task_id == "task-1" && task_type == "in_process_teammate" && status == "completed" && description == "reviewer"
        ));
    }

    #[test]
    fn relevant_memories_attachment_maps_official_memory_array() {
        let entries = vec![json!({
            "type": "attachment",
            "attachment": {
                "type": "relevant_memories",
                "memories": [
                    {"path": "/tmp/alpha.md", "content": "alpha", "mtimeMs": 10},
                    {"path": "/tmp/beta.md", "content": "beta", "mtimeMs": 20}
                ]
            }
        })];

        let messages = renderable_messages_from_entries(&entries);
        assert_eq!(messages.len(), 1);
        assert!(matches!(
            &messages[0].kind,
            RenderableMessageKind::Attachment(Attachment::RelevantMemories { memories })
                if memories.len() == 2
                    && memories[0].path == "/tmp/alpha.md"
                    && memories[0].content == "alpha"
                    && memories[0].mtime_ms == Some(10)
        ));
    }

    #[test]
    fn dynamic_skill_attachment_recovers_local_transcript_display_fields() {
        let entries = vec![json!({
            "type": "attachment",
            "attachment": {
                "type": "dynamic_skill",
                "skillDir": "/tmp/project/.claude/skills",
                "skillNames": ["alpha", "beta"],
                "displayPath": ".claude/skills"
            }
        })];

        let messages = renderable_messages_from_entries(&entries);
        assert_eq!(messages.len(), 1);
        assert!(matches!(
            &messages[0].kind,
            RenderableMessageKind::Attachment(Attachment::DynamicSkill {
                skill_dir,
                skill_names,
                display_path,
            }) if skill_dir == "/tmp/project/.claude/skills"
                && skill_names == &["alpha".to_string(), "beta".to_string()]
                && display_path == ".claude/skills"
        ));
    }

    #[test]
    fn stop_hook_summary_maps_official_fields_for_pipeline_collapse() {
        let entries = vec![json!({
            "type": "system",
            "subtype": "stop_hook_summary",
            "hookCount": 2,
            "hookLabel": "PreToolUse",
            "hookInfos": [{"command": "cargo check", "durationMs": 1500}],
            "hookErrors": ["warning"],
            "preventedContinuation": true,
            "hasOutput": true,
            "totalDurationMs": 1500
        })];

        let messages = renderable_messages_from_entries(&entries);
        assert_eq!(messages.len(), 1);
        assert!(matches!(
            &messages[0].kind,
            RenderableMessageKind::System(crate::types::message::SystemMessage::StopHookSummary {
                hook_label: Some(label),
                hook_count: 2,
                hook_infos,
                hook_errors,
                prevented_continuation: true,
                has_output: true,
                total_duration_ms: Some(1500),
                ..
            }) if label == "PreToolUse" && hook_infos.len() == 1 && hook_errors == &vec!["warning".to_string()]
        ));
    }

    /// The Stop summary as `handleStopHooks` writes it (`stopHooks.ts:299-307`):
    /// level `'suggestion'`, `stopReason: ''` when nothing stopped, no
    /// hookLabel or totalDurationMs. It survives the transcript round trip.
    #[test]
    fn a_stop_hook_summary_round_trips_through_the_transcript_like_official() {
        let summary = crate::types::message::SystemMessage::StopHookSummary {
            base: crate::types::message::SystemBase::new(),
            hook_count: 1,
            hook_infos: vec![crate::types::message::StopHookInfo {
                command: Some("./check.sh".to_string()),
                prompt_text: None,
                duration_ms: Some(12),
                output: None,
                error: None,
                prevented_continuation: false,
            }],
            hook_errors: vec!["boom".to_string()],
            prevented_continuation: false,
            stop_reason: Some(String::new()),
            has_output: true,
            level: SystemMessageLevel::Suggestion,
            tool_use_id: Some("toolu-stop".to_string()),
            hook_label: None,
            total_duration_ms: None,
        };
        let entry = crate::utils::session_storage::system_entry_json(&summary, "u-stop");
        assert_eq!(entry["level"], "suggestion");
        assert_eq!(entry["stopReason"], "");
        assert_eq!(entry["toolUseID"], "toolu-stop");
        assert_eq!(
            entry["hookInfos"],
            json!([{"command": "./check.sh", "durationMs": 12}])
        );
        assert!(entry.get("hookLabel").is_none());
        assert!(entry.get("totalDurationMs").is_none());

        let messages = renderable_messages_from_entries(&[entry]);
        assert!(matches!(
            &messages[0].kind,
            RenderableMessageKind::System(crate::types::message::SystemMessage::StopHookSummary {
                level: SystemMessageLevel::Suggestion,
                hook_label: None,
                total_duration_ms: None,
                ..
            })
        ));
    }

    #[test]
    fn fetch_cc_command_metadata_matches_official_visibility() {
        let entries = vec![
            json!({
                "type": "system",
                "subtype": "turn_duration",
                "durationMs": 1234,
                "isMeta": false
            }),
            json!({
                "type": "user",
                "message": {"content": "<command-message>fetch-cc</command-message>\n<command-name>/fetch-cc</command-name>"}
            }),
            json!({
                "type": "user",
                "isMeta": true,
                "message": {"content": [{"type": "text", "text": "hidden model-facing command expansion"}]}
            }),
            // Wire shapes are the official ones (attachments.ts:686-690 and
            // :531-536) — a payload missing required fields would ride
            // `Attachment::Unknown` and get dropped for the wrong reason.
            json!({
                "type": "attachment",
                "attachment": {
                    "type": "deferred_tools_delta",
                    "addedNames": ["ToolSearch"],
                    "addedLines": ["- ToolSearch: search deferred tools"],
                    "removedNames": []
                }
            }),
            json!({
                "type": "attachment",
                "attachment": {
                    "type": "skill_listing",
                    "content": "- kitty-tui-test: terminal UI smoke",
                    "skillCount": 1,
                    "isInitial": false
                }
            }),
            json!({
                "type": "attachment",
                "attachment": {
                    "type": "skill_listing",
                    "content": "- a\n- b",
                    "skillCount": 2,
                    "isInitial": true
                }
            }),
        ];

        // D3 item 6: the parser keeps all six rows; visibility is decided at
        // render — the isMeta expansion drops at `should_show_user_message`
        // (Messages.tsx:597) and `deferred_tools_delta` at the null-rendering
        // list (nullRenderingAttachments.ts), both in the render-list filter.
        // The isInitial skill listing keeps its row and null-renders at the
        // component (CC AttachmentMessage.tsx:281-283).
        let messages = crate::components::messages_list::filter_non_rendering_messages(
            renderable_messages_from_entries(&entries),
            false,
        );
        assert_eq!(messages.len(), 4);
        assert!(matches!(
            &messages[0].kind,
            RenderableMessageKind::System(crate::types::message::SystemMessage::TurnDuration {
                duration_ms: 1234,
                ..
            })
        ));
        assert!(matches!(
            &messages[1].kind,
            // The command breadcrumb recovers as a plain Text block; the
            // renderer's xml-tag dispatch (not the type layer) classifies it.
            RenderableMessageKind::User { message } if matches!(
                message.first_content_block(),
                Some(crate::types::message::UserContent::Text(text))
                    if text.contains("<command-message>fetch-cc</command-message>")
            )
        ));
        assert!(matches!(
            &messages[2].kind,
            RenderableMessageKind::Attachment(Attachment::SkillListing {
                skill_count: 1,
                is_initial: false,
                ..
            })
        ));
        assert!(matches!(
            &messages[3].kind,
            RenderableMessageKind::Attachment(Attachment::SkillListing {
                skill_count: 2,
                is_initial: true,
                ..
            })
        ));
    }

    #[test]
    fn conversation_recovery_tool_result_display_keeps_bash_command_and_streams() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "cargo test"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "fallback", "is_error": false}]},
                // CC wire shape: stdout/stderr/interrupted are required.
                "toolUseResult": {"stdout": "ok", "stderr": "", "interrupted": false, "noOutputExpected": false}
            }),
        ];

        // The row carries no display shape; the raw `toolUseResult`
        // feeds the by-tool-name renderer.
        let rows = renderable_messages_from_entries(&entries);
        let result = rows
            .iter()
            .find_map(tool_result_of)
            .expect("expected tool result");
        assert_eq!(rendered_tool_result_text(&rows, result), "ok");
    }

    #[test]
    fn bash_display_splits_cwd_reset_warning_and_sandbox_violations_like_official() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "pwd"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "fallback", "is_error": false}]},
                "toolUseResult": {"stdout": "", "stderr": "first error\n<sandbox_violations>hidden</sandbox_violations>\nShell cwd was reset to /tmp/project", "interrupted": false, "noOutputExpected": false}
            }),
        ];

        // The sandbox-violation strip and cwd-reset split happen inside
        // the by-tool-name renderer (BashToolResultMessage), fed by the raw.
        let rows = renderable_messages_from_entries(&entries);
        let result = rows
            .iter()
            .find_map(tool_result_of)
            .expect("expected tool result");
        assert_eq!(
            rendered_tool_result_text(&rows, result),
            "first error\nShell cwd was reset to /tmp/project"
        );
    }

    #[test]
    fn bash_image_and_background_results_match_official_empty_rows() {
        let image_entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_image", "name": "Bash", "input": {"command": "cat image.png"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_image", "content": "", "is_error": false}]},
                "toolUseResult": {"stdout": "raw image bytes", "stderr": "", "interrupted": false, "isImage": true}
            }),
        ];

        let image_rows = renderable_messages_from_entries(&image_entries);
        let image_result = image_rows
            .iter()
            .find_map(tool_result_of)
            .expect("expected image tool result");
        // Raw wire content stays empty (D3 item 6); the image sentinel is a
        // render-side branch fed by the raw (BashToolResultMessage.tsx:88-94).
        assert_eq!(image_result.content, "");
        assert!(
            rendered_tool_result_text(&image_rows, image_result)
                .starts_with("[Image data detected and sent to Claude]")
        );

        let background_entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_bg", "name": "Bash", "input": {"command": "npm run dev"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_bg", "content": "", "is_error": false}]},
                "toolUseResult": {"stdout": "", "stderr": "", "interrupted": false, "backgroundTaskId": "task-1"}
            }),
        ];

        // Raw wire content stays empty (D3 item 6); the background line is a
        // render-side branch (CC BashToolResultMessage.tsx:107-115, shown only
        // when stdout/stderr are both empty).
        let background_rows = renderable_messages_from_entries(&background_entries);
        let background_result = background_rows
            .iter()
            .find_map(tool_result_of)
            .expect("expected background tool result");
        assert_eq!(background_result.content, "");
        assert_eq!(
            rendered_tool_result_text(&background_rows, background_result),
            "Running in the background (↓ to manage)"
        );

        let done_entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_done", "name": "Bash", "input": {"command": "mkdir -p /tmp/mock"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_done", "content": "", "is_error": false}]},
                "toolUseResult": {"stdout": "", "stderr": "", "interrupted": false, "noOutputExpected": true}
            }),
        ];
        let done_rows = renderable_messages_from_entries(&done_entries);
        let done_result = done_rows
            .iter()
            .find_map(tool_result_of)
            .expect("expected no-output tool result");
        assert_eq!(done_result.content, "");
        assert!(rendered_tool_result_text(&done_rows, done_result).starts_with("Done"));

        let interpreted_entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_interp", "name": "Bash", "input": {"command": "grep missing file"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_interp", "content": "", "is_error": false}]},
                "toolUseResult": {"stdout": "", "stderr": "", "interrupted": false, "returnCodeInterpretation": "No matches found"}
            }),
        ];
        let interpreted_rows = renderable_messages_from_entries(&interpreted_entries);
        let interpreted_result = interpreted_rows
            .iter()
            .find_map(tool_result_of)
            .expect("expected interpreted tool result");
        assert_eq!(interpreted_result.content, "");
        assert!(
            rendered_tool_result_text(&interpreted_rows, interpreted_result)
                .starts_with("No matches found")
        );
    }

    #[test]
    fn notebook_edit_tool_use_and_result_match_official_ui_subset() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_nb", "name": "NotebookEdit", "input": {
                    "notebook_path": "/repo/notebooks/demo.ipynb",
                    "cell_id": "cell-1",
                    "new_source": "print('hello')",
                    "cell_type": "code"
                }}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_nb", "content": "Updated cell cell-1 with print('hello')", "is_error": false}]},
                "toolUseResult": {
                    "new_source": "print('hello')",
                    "cell_id": "cell-1",
                    "cell_type": "code",
                    "language": "python",
                    "edit_mode": "replace",
                    "error": "",
                    "notebook_path": "/repo/notebooks/demo.ipynb",
                    "original_file": "{\"source\":\"old\"}",
                    "updated_file": "{\"source\":\"print('hello')\"}"
                }
            }),
        ];

        let messages = renderable_messages_from_entries(&entries);
        assert_eq!(messages.len(), 2);
        assert_eq!(
            recovered_tool_rows(std::slice::from_ref(&messages[0]))
                .into_iter()
                .next(),
            Some((
                "Edit Notebook".to_string(),
                "/repo/notebooks/demo.ipynb@cell-1".to_string()
            ))
        );
        let result = tool_result_of(&messages[1]).expect("expected NotebookEdit result");
        // No NotebookEdit display shape — the raw rides the row and the
        // by-tool-name renderer draws the updated-cell body from it.
        let raw = result.tool_use_result.as_ref().expect("raw rides the row");
        assert_eq!(raw["cell_id"], json!("cell-1"));
        assert_eq!(raw["new_source"], json!("print('hello')"));
        let rendered = crate::tools::notebook_edit_tool::ui::render_tool_result_lines(
            Some(raw),
            crate::types::message::ToolResultStatus::Success,
            "",
            &crate::components::messages::user_tool_result_message::utils::ToolRenderOptions::default(),
        );
        assert_eq!(rendered[0].text, "Updated cell cell-1:");
    }

    #[test]
    fn notebook_edit_rejected_result_matches_official_ui_subset() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_nb_reject", "name": "NotebookEdit", "input": {
                    "notebook_path": "/repo/notebooks/demo.ipynb",
                    "cell_id": "cell-2",
                    "new_source": "print('nope')",
                    "cell_type": "code",
                    "edit_mode": "replace"
                }}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_nb_reject", "content": crate::utils::messages::REJECT_MESSAGE, "is_error": true}]}
            }),
        ];

        let messages = renderable_messages_from_entries(&entries);
        assert_eq!(messages.len(), 2);
        let result = tool_result_of(&messages[1]).expect("expected NotebookEdit rejection result");
        assert_eq!(result.derived_status(), ToolResultStatus::Rejected);
        // The reject sentinel stays in `content` verbatim; the
        // "User rejected replace cell in …" copy is render-derived.
        assert_eq!(result.content, crate::utils::messages::REJECT_MESSAGE);
        // The rejected leaf renders from the tool INPUT.
    }

    #[test]
    fn mcp_auth_pseudo_tool_retains_registry_identity_and_hides_success_result() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_auth", "name": "mcp__linear__authenticate", "input": {}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_auth", "content": "Ask the user to open this URL", "is_error": false}]},
                "toolUseResult": {"status": "auth_url", "message": "Ask the user to open this URL"}
            }),
        ];

        // The auth-url success result is retained as a nonvisual row the
        // render-list filter hides; the tool_use row is unchanged.
        let messages = renderable_messages_from_entries(&entries);
        assert_eq!(messages.len(), 2);
        // Keep the generated registry identity in the recovered carrier. The
        // retained AssistantToolUseMessage resolves the live pseudo-tool from
        // AppStore and invokes its source-owned presentation closures.
        assert_eq!(
            recovered_tool_rows(std::slice::from_ref(&messages[0]))
                .into_iter()
                .next(),
            Some(("mcp__linear__authenticate".to_string(), String::new()))
        );
        let rendered =
            crate::components::messages_list::filter_non_rendering_messages(messages, false);
        assert_eq!(rendered.len(), 1);
        assert_eq!(recovered_tool_rows(&rendered).len(), 1);
    }

    #[test]
    fn powershell_tool_use_and_result_match_official_ui_subset() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_ps", "name": "PowerShell", "input": {"command": "one\ntwo\nthree"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_ps", "content": "", "is_error": false}]},
                "toolUseResult": {"stdout": "", "stderr": "", "interrupted": false, "isImage": false, "returnCodeInterpretation": "No matches found"}
            }),
        ];

        let messages = renderable_messages_from_entries(&entries);
        let tool_use_description = recovered_tool_rows(&messages)
            .into_iter()
            .find_map(|(tool_name, description)| (tool_name == "PowerShell").then_some(description))
            .expect("expected PowerShell tool use");
        assert_eq!(tool_use_description, "one\ntwo…");

        let result = messages
            .iter()
            .find_map(tool_result_of)
            .expect("expected PowerShell tool result");
        // Raw wire content stays empty (D3 item 6); the interpretation line
        // derives at render from the raw's returnCodeInterpretation.
        assert_eq!(result.content, "");
        assert!(rendered_tool_result_text(&messages, result).starts_with("No matches found"));
    }

    #[test]
    fn bash_success_prefers_structured_tool_use_result() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "echo hi"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "fallback", "is_error": false}]},
                "toolUseResult": {"stdout": "hi", "stderr": "", "interrupted": false, "isImage": false, "noOutputExpected": false}
            }),
        ];

        let rows = renderable_messages_from_entries(&entries);
        let result = rows
            .iter()
            .find_map(tool_result_of)
            .expect("expected tool result");

        // Raw wire content stays (D3 item 6); the structured stdout renders
        // from the raw `toolUseResult` and wins over the fallback text.
        assert_eq!(result.content, "fallback");
        assert!(rendered_tool_result_text(&rows, result).starts_with("hi"));
    }

    #[test]
    fn read_success_uses_official_summary_from_structured_result() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"file_path": "a.txt"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "full file content", "is_error": false}]},
                "toolUseResult": {"type": "text", "file": {"filePath": "a.txt", "content": "full file content", "numLines": 2, "startLine": 1, "totalLines": 2}}
            }),
        ];

        let messages = renderable_messages_from_entries(&entries);
        let result = messages
            .iter()
            .find_map(tool_result_of)
            .expect("expected tool result");

        // Raw wire content stays (D3 item 6); the read summary derives at
        // render from the raw `toolUseResult`.
        assert_eq!(result.content, "full file content");
        assert_eq!(rendered_tool_result_text(&messages, result), "Read 2 lines");
        // No Read display shape — the raw rides the row and the summary
        // above renders from it by tool name.
        assert!(result.tool_use_result.is_some());
    }

    #[test]
    fn read_tool_use_pages_summary_matches_official_renderer_contract() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{
                    "type": "tool_use",
                    "id": "toolu_pages",
                    "name": "Read",
                    "input": {"file_path": "manual.pdf", "pages": "2-4"}
                }]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{
                    "type":"tool_result","tool_use_id":"toolu_pages","content":"ok"
                }]}
            }),
        ];

        let description = recovered_tool_rows(&renderable_messages_from_entries(&entries))
            .into_iter()
            .map(|(_, description)| description)
            .next()
            .expect("expected Read tool-use");
        assert_eq!(description, "manual.pdf · pages 2-4");
    }

    #[test]
    fn read_agent_output_recovery_keeps_canonical_identity_for_read_ui() {
        let task_output = crate::utils::task::disk_output::get_task_output_dir()
            .join("task-abc.output")
            .display()
            .to_string();
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{
                    "type": "tool_use",
                    "id": "toolu_agent_output",
                    "name": "Read",
                    "input": {"file_path": task_output}
                }]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{
                    "type":"tool_result","tool_use_id":"toolu_agent_output","content":"ok"
                }]}
            }),
        ];

        let (tool_name, description) =
            recovered_tool_rows(&renderable_messages_from_entries(&entries))
                .into_iter()
                .next()
                .expect("expected Read tool-use");
        assert_eq!(tool_name, "Read");
        assert!(description.is_empty());
    }

    #[test]
    fn malformed_read_data_is_retained_but_has_no_cold_render_projection() {
        let malformed_tool_use_result = json!({
            "type": "text",
            "file": {"filePath": "src/main.rs", "content": "raw"}
        });
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{
                    "type": "tool_use",
                    "id": "toolu_bad_read",
                    "name": "Read",
                    "input": {"path": "src/main.rs"}
                }]}
            }),
            json!({
                "type": "user",
                "toolUseResult": malformed_tool_use_result.clone(),
                "message": {"content": [{
                    "type": "tool_result",
                    "tool_use_id": "toolu_bad_read",
                    "content": "raw model content",
                    "is_error": false
                }]}
            }),
        ];

        let recovered = renderable_messages_from_entries(&entries);
        // A2.3: the block is retained like CC retains restored messages; the
        // "no cold render projection" is now expressed by the renderer — the
        // malformed input yields no summary rather than deleting the row.
        let rows = recovered_tool_rows(&recovered);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, "Read");
        assert!(rows[0].1.is_empty());
        // The malformed raw survives on the row and the render-time
        // gate hides it; rendering from the raw yields nothing, exactly as
        // CC's safeParse-failure branch.
        let result = recovered
            .iter()
            .find_map(tool_result_of)
            .expect("malformed Read result row is retained");
        assert_eq!(result.content, "raw model content");
        assert_eq!(
            result.tool_use_result.as_ref(),
            Some(&malformed_tool_use_result)
        );
        assert!(
            crate::components::messages::user_tool_result_message::render_tool_result_lines_for_result(
                "Read",
                ToolResultStatus::Success,
                &result.content,
                result.tool_use_result.as_ref(),
                None,
                &[],
                crate::components::messages::user_tool_result_message::utils::ToolRenderOptions::default(),
            )
            .is_empty()
        );
    }

    #[test]
    fn read_non_text_results_preserve_official_display_fields() {
        let image_entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_image", "name": "Read", "input": {"file_path": "diagram.png"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_image", "content": "image", "is_error": false}]},
                "toolUseResult": {"type": "image", "file": {"originalSize": 2048, "base64": "", "type": "image/png"}}
            }),
        ];
        let image_rows = renderable_messages_from_entries(&image_entries);
        let image_result = image_rows
            .iter()
            .find_map(tool_result_of)
            .expect("expected image read result");
        // Raw wire content stays (D3 item 6); the read summary derives at
        // render from the raw `toolUseResult`.
        assert_eq!(image_result.content, "image");
        assert_eq!(
            rendered_tool_result_text(&image_rows, image_result),
            "Read image (2KB)"
        );

        let parts_entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_parts", "name": "Read", "input": {"file_path": "paper.pdf"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_parts", "content": "pages", "is_error": false}]},
                "toolUseResult": {"type": "parts", "file": {"filePath": "paper.pdf", "originalSize": 4096, "count": 3, "outputDir": "/tmp/pages"}}
            }),
        ];
        let parts_rows = renderable_messages_from_entries(&parts_entries);
        let parts_result = parts_rows
            .iter()
            .find_map(tool_result_of)
            .expect("expected parts read result");
        assert_eq!(parts_result.content, "pages");
        assert_eq!(
            rendered_tool_result_text(&parts_rows, parts_result),
            "Read 3 pages (4KB)"
        );
    }

    #[test]
    fn grep_success_uses_result_summary() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Grep", "input": {"pattern": "needle"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "a.txt\nb.txt", "is_error": false}]},
                "toolUseResult": {"mode": "files_with_matches", "numFiles": 2, "filenames": ["a.txt", "b.txt"]}
            }),
        ];

        let rows = renderable_messages_from_entries(&entries);
        let result = rows
            .iter()
            .find_map(tool_result_of)
            .expect("expected tool result");

        // Raw wire content stays (D3 item 6); the search summary derives at
        // render from the raw `toolUseResult`.
        assert_eq!(result.content, "a.txt\nb.txt");
        // CC GrepTool/UI.tsx:65-71 appends `CtrlOToExpand` whenever count > 0.
        assert_eq!(
            rendered_tool_result_text(&rows, result),
            "Found 2 files (ctrl+o to expand)"
        );
    }

    #[test]
    fn grep_display_preserves_official_output_mode_counts_and_detail() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Grep", "input": {"pattern": "needle", "output_mode": "count"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "a.txt:2", "is_error": false}]},
                "toolUseResult": {"mode": "count", "numMatches": 3, "numFiles": 1, "filenames": ["a.txt"], "content": "a.txt:2"}
            }),
        ];

        let result = renderable_messages_from_entries(&entries)
            .into_iter()
            .find_map(into_tool_result)
            .expect("expected tool result");

        // No Grep display shape — the raw rides the row and the
        // by-tool-name renderer derives the count summary from it.
        let raw = result
            .tool_use_result
            .expect("raw toolUseResult rides the row");
        assert_eq!(raw["mode"], serde_json::json!("count"));
        assert_eq!(raw["numMatches"], serde_json::json!(3));
        assert_eq!(raw["numFiles"], serde_json::json!(1));
        let rendered = crate::tools::grep_tool::ui::render_tool_result_message(
            Some(&raw),
            crate::types::message::ToolResultStatus::Success,
            "",
            &crate::components::messages::user_tool_result_message::utils::ToolRenderOptions::default(),
        );
        assert!(
            rendered[0]
                .text
                .starts_with("Found 3 matches across 1 file")
        );
    }

    #[test]
    fn edit_success_uses_diff_summary() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Edit", "input": {"file_path": "a.txt"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "updated", "is_error": false}]},
                // CC wire shape: hunkSchema requires all five keys.
                "toolUseResult": {
                    "filePath": "a.txt",
                    "oldString": "old",
                    "newString": "new",
                    "originalFile": "prefix\nold\n",
                    "userModified": true,
                    "replaceAll": false,
                    "structuredPatch": [{
                        "oldStart": 10, "oldLines": 2, "newStart": 10, "newLines": 2,
                        "lines": ["-old", "+new", " context"]
                    }],
                    "gitDiff": {
                        "filename": "a.txt",
                        "status": "modified",
                        "additions": 1,
                        "deletions": 1,
                        "changes": 2,
                        "patch": "@@ -1 +1 @@\n-old\n+new\n"
                    }
                }
            }),
        ];

        let rows = renderable_messages_from_entries(&entries);
        let result = rows
            .iter()
            .find_map(tool_result_of)
            .expect("expected tool result");

        // Raw wire content stays (D3 item 6); the diff summary derives at
        // render from the raw `toolUseResult`.
        assert_eq!(result.content, "updated");
        let rendered = rendered_tool_result_text(&rows, result);
        assert!(rendered.starts_with("Added 1 line, removed 1 line"));
        assert!(rendered.contains(" 10 -old"));
        assert!(rendered.contains(" 10 +new"));
        assert!(rendered.contains(" 11  context"));
    }

    #[test]
    fn write_update_preserves_structured_diff_lines_with_hunk_separator() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Write", "input": {"file_path": "a.txt"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "updated", "is_error": false}]},
                // CC wire shape: type/filePath/content/structuredPatch/
                // originalFile are all required; hunks carry all five keys.
                "toolUseResult": {
                    "type": "update",
                    "filePath": "a.txt",
                    "content": "two\nthree",
                    "structuredPatch": [
                        {"oldStart": 10, "oldLines": 2, "newStart": 10, "newLines": 2,
                         "lines": [" old", "-one", "+two"]},
                        {"oldStart": 20, "oldLines": 1, "newStart": 20, "newLines": 2,
                         "lines": [" context", "+three"]}
                    ],
                    "originalFile": "old\none\ncontext"
                }
            }),
        ];

        let rows = renderable_messages_from_entries(&entries);
        let result = rows
            .iter()
            .find_map(tool_result_of)
            .expect("expected tool result");

        // Raw wire content stays (D3 item 6); the diff summary derives at
        // render from the raw `toolUseResult`.
        assert_eq!(result.content, "updated");
        let rendered = rendered_tool_result_text(&rows, result);
        assert!(rendered.starts_with("Added 2 lines, removed 1 line"));
        assert!(rendered.contains(" 11 -one"));
        assert!(rendered.contains(" 21 +three"));
    }

    #[test]
    fn write_create_success_uses_created_summary() {
        // CC FileWriteTool/UI.tsx:59 resolves the relative wire filePath using
        // process cwd, then displays it relative to session cwd. Pin both for
        // this fixture's intentionally bare filename expectation.
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let project = crate::utils::test_env::TempProjectDir::with_files(&[]);
        let _process_cwd = crate::utils::test_env::ProcessCwd::set(project.path());
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Write", "input": {"file_path": "a.txt"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "created", "is_error": false}]},
                // CC wire shape: structuredPatch/originalFile are required
                // (empty array / null for a create).
                "toolUseResult": {"type": "create", "filePath": "a.txt", "content": "one\ntwo\n", "structuredPatch": [], "originalFile": null}
            }),
        ];

        let rows = renderable_messages_from_entries(&entries);
        let result = rows
            .iter()
            .find_map(tool_result_of)
            .expect("expected tool result");

        // Raw wire content stays (D3 item 6); the created summary derives at
        // render from the raw `toolUseResult`.
        assert_eq!(result.content, "created");
        assert!(rendered_tool_result_text(&rows, result).starts_with("Wrote 2 lines to a.txt"));
    }

    #[test]
    fn reject_with_reason_remains_error_content_for_error_renderer() {
        let content = format!("{REJECT_MESSAGE_WITH_REASON_PREFIX}use a safer command");
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": content, "is_error": true}]}
            }),
        ];

        let (status, rendered_content) = renderable_messages_from_entries(&entries)
            .into_iter()
            .find_map(into_tool_result)
            .map(|result| (result.derived_status(), result.content))
            .expect("expected tool result");

        assert_eq!(status, ToolResultStatus::Error);
        assert!(rendered_content.starts_with(REJECT_MESSAGE_WITH_REASON_PREFIX));
    }

    #[test]
    fn edit_reject_uses_originating_input_for_tool_specific_summary() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Edit", "input": {"file_path": "a.txt", "old_string": "old", "new_string": "new"}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": REJECT_MESSAGE}]}
            }),
        ];

        let (status, content) = renderable_messages_from_entries(&entries)
            .into_iter()
            .find_map(into_tool_result)
            .map(|result| (result.derived_status(), result.content))
            .expect("expected tool result");

        assert_eq!(status, ToolResultStatus::Rejected);
        // The reject sentinel stays in `content` verbatim; the
        // tool-specific "Rejected update to a.txt" copy is render-derived
        // from the originating input via the lookups.
        assert_eq!(content, REJECT_MESSAGE);
    }

    #[test]
    fn tool_result_status_detects_canceled_and_rejected_control_messages() {
        let entries = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Edit", "input": {}}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": CANCEL_MESSAGE}]}
            }),
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": REJECT_MESSAGE}]}
            }),
        ];

        let statuses = renderable_messages_from_entries(&entries)
            .into_iter()
            .filter_map(into_tool_result)
            .map(|result| (result.derived_status(), result.content))
            .collect::<Vec<_>>();

        // Cancel/reject sentinels survive in `content` verbatim — the
        // render-time discrimination (CC UserToolResultMessage.tsx:43-90)
        // needs them; `derived_status()` grades them the same way.
        assert_eq!(
            statuses,
            vec![
                (ToolResultStatus::Canceled, CANCEL_MESSAGE.to_string()),
                (ToolResultStatus::Rejected, REJECT_MESSAGE.to_string()),
            ]
        );
    }
}
