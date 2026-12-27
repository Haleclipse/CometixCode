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
    let session = session_storage::load_session_structured_from_path(path, None);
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
    // Seam: CC logs the rejection and rethrows it to its callers
    // (`:593-596`). Only an SDK
    // callback hook throws: the REPL has none, and headless registers them at
    // `initialize`, after the resume loaded. Logged, with no message.
    let hook_result_messages = crate::services::hooks::block_on_hook_future(
        crate::utils::session_start::process_session_start_hooks(
            "resume",
            session_id.as_deref(),
            None,
            None,
            false,
        ),
    )
    .unwrap_or_else(|thrown| {
        crate::utils::log::log_error(crate::utils::log::LogError::new(thrown));
        Vec::new()
    });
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
            verb: entry
                .get("verb")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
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
    use crate::types::message::{RenderableMessageKind, ToolResultStatus};
    use crate::utils::messages::{CANCEL_MESSAGE, REJECT_MESSAGE};
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK};
    use serde_json::json;

    /// The Stop summary as `handleStopHooks` writes it (`stopHooks.ts:299-307`)
    /// goes into the transcript under CC's keys (`toolUseID`,
    /// `hookInfos[].durationMs`), without the keys it leaves out. This port's
    /// reader takes camelCase and snake_case alike, so a round trip would not
    /// catch a wrong key; the written entry is what CC reads.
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
    }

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
