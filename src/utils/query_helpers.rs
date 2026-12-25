//! Resume-state helpers matching official `utils/queryHelpers.ts` extraction.
//! Read/Write entries come from transcript payloads; successful Edit entries
//! refresh current disk content and mtime exactly once during cold restore.

use crate::tools::bash_tool::tool_name::BASH_TOOL_NAME;
use crate::utils::file_state_cache::{DEFAULT_MAX_CACHE_SIZE_BYTES, FileStateCache};
use crate::utils::string_utils::JsTrim as _;
use chrono::DateTime;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const ASK_READ_FILE_STATE_CACHE_SIZE: usize = 10;

/// Maps to: CC `isResultSuccessful(message, stopReason)`
/// (`utils/queryHelpers.ts:56-94`): an assistant ending in text or thinking,
/// a user message made only of tool results, or — the carve-out for an API
/// turn that ended with no content — any message once the turn stopped with
/// `end_turn`.
pub fn is_result_successful(
    message: Option<&crate::types::message::Message>,
    stop_reason: Option<&str>,
) -> bool {
    use crate::types::message::{AssistantContent, Message, UserContent};
    let Some(message) = message else {
        return false;
    };
    if let Message::Assistant(assistant) = message {
        return matches!(
            assistant.last_content_block(),
            Some(
                AssistantContent::Text(_)
                    | AssistantContent::Thinking { .. }
                    | AssistantContent::RedactedThinking { .. }
            )
        );
    }
    if let Message::User(user) = message {
        if !user.content.is_empty()
            && user
                .content
                .iter()
                .all(|block| matches!(block, UserContent::ToolResult(_)))
        {
            return true;
        }
    }
    stop_reason == Some("end_turn")
}

const FILE_READ_TOOL_NAME: &str = "Read";
const FILE_WRITE_TOOL_NAME: &str = "Write";
const FILE_EDIT_TOOL_NAME: &str = "Edit";
const FILE_UNCHANGED_STUB: &str = "File unchanged since last read. The content from the earlier Read tool_result in this conversation is still current — refer to that instead of re-reading.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadFileStateSource {
    Read,
    Write,
    EditRefresh,
    NestedMemory,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadFileStateEntry {
    pub path: String,
    pub content: Option<String>,
    pub timestamp_ms: Option<i64>,
    /// Raw JavaScript Read range values. `None` is `undefined`; other JSON
    /// values survive authoritative post-hook replacement without coercion.
    pub offset: Option<serde_json::Value>,
    pub limit: Option<serde_json::Value>,
    /// Maps to CC `FileState.isPartialView`; Edit/Write must require a direct
    /// Read before trusting auto-injected content that differs from disk.
    pub is_partial_view: bool,
    pub source: ReadFileStateSource,
}

impl ReadFileStateEntry {
    fn new(
        path: String,
        content: Option<String>,
        timestamp_ms: Option<i64>,
        source: ReadFileStateSource,
    ) -> Self {
        Self {
            path,
            content,
            timestamp_ms,
            offset: None,
            limit: None,
            is_partial_view: false,
            source,
        }
    }
}

/// Maps to: CC `utils/queryHelpers.ts#extractReadFilesFromMessages`.
pub fn extract_read_files_from_messages(
    messages: &[Value],
    cwd: &str,
    max_size: usize,
) -> Vec<ReadFileStateEntry> {
    let mut file_read_tool_use_ids: HashMap<String, String> = HashMap::new();
    let mut file_write_tool_use_ids: HashMap<String, (String, String)> = HashMap::new();
    let mut file_edit_tool_use_ids: HashMap<String, String> = HashMap::new();

    for message in messages {
        if message.get("type").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        for content in message_content_blocks(message) {
            if content.get("type").and_then(Value::as_str) != Some("tool_use") {
                continue;
            }
            let Some(tool_use_id) = content.get("id").and_then(Value::as_str) else {
                continue;
            };
            let Some(name) = content.get("name").and_then(Value::as_str) else {
                continue;
            };
            let input = content.get("input").unwrap_or(&Value::Null);
            match name {
                FILE_READ_TOOL_NAME => {
                    let Some(file_path) = non_empty_input_string(input, "file_path") else {
                        continue;
                    };
                    // CC `:374-377` `offset === undefined`: a key the JSON has,
                    // `null` included, is defined, so the read counts as ranged.
                    if input.get("offset").is_some() || input.get("limit").is_some() {
                        continue;
                    }
                    let Some(path) = expand_path(file_path, cwd) else {
                        continue;
                    };
                    file_read_tool_use_ids.insert(tool_use_id.to_string(), path);
                }
                FILE_WRITE_TOOL_NAME => {
                    let Some(file_path) = non_empty_input_string(input, "file_path") else {
                        continue;
                    };
                    let Some(content) = non_empty_input_string(input, "content") else {
                        continue;
                    };
                    let Some(path) = expand_path(file_path, cwd) else {
                        continue;
                    };
                    file_write_tool_use_ids
                        .insert(tool_use_id.to_string(), (path, content.to_string()));
                }
                FILE_EDIT_TOOL_NAME => {
                    let Some(file_path) = non_empty_input_string(input, "file_path") else {
                        continue;
                    };
                    let Some(path) = expand_path(file_path, cwd) else {
                        continue;
                    };
                    file_edit_tool_use_ids.insert(tool_use_id.to_string(), path);
                }
                _ => {}
            }
        }
    }

    let mut cache = FileStateCache::with_size_limit(max_size, DEFAULT_MAX_CACHE_SIZE_BYTES);
    for message in messages {
        if message.get("type").and_then(Value::as_str) != Some("user") {
            continue;
        }
        for content in message_content_blocks(message) {
            if content.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            let Some(tool_use_id) = content.get("tool_use_id").and_then(Value::as_str) else {
                continue;
            };

            if let Some(read_file_path) = file_read_tool_use_ids.get(tool_use_id) {
                if let Some(result_content) = content.get("content").and_then(Value::as_str) {
                    if !result_content.starts_with(FILE_UNCHANGED_STUB) {
                        if let Some(timestamp_ms) = timestamp_ms(message) {
                            let processed = strip_system_reminders(result_content);
                            let file_content = processed
                                .split('\n')
                                .map(strip_line_number_prefix)
                                .collect::<Vec<_>>()
                                .join("\n")
                                .js_trim()
                                .to_string();
                            let entry = ReadFileStateEntry::new(
                                read_file_path.clone(),
                                Some(file_content),
                                Some(timestamp_ms),
                                ReadFileStateSource::Read,
                            );
                            cache.set(Path::new(read_file_path), entry);
                        }
                    }
                }
            }

            if let Some((write_file_path, write_content)) = file_write_tool_use_ids.get(tool_use_id)
            {
                if let Some(timestamp_ms) = timestamp_ms(message) {
                    let entry = ReadFileStateEntry::new(
                        write_file_path.clone(),
                        Some(write_content.clone()),
                        Some(timestamp_ms),
                        ReadFileStateSource::Write,
                    );
                    cache.set(Path::new(write_file_path), entry);
                }
            }

            if let Some(edit_file_path) = file_edit_tool_use_ids.get(tool_use_id) {
                if content.get("is_error").and_then(Value::as_bool) != Some(true) {
                    let path = Path::new(edit_file_path);
                    match (
                        crate::utils::file_read::read_file_sync_with_metadata(path),
                        crate::utils::file::get_file_modification_time_result(path),
                    ) {
                        (Ok(metadata), Ok(timestamp_ms)) => {
                            let entry = ReadFileStateEntry::new(
                                edit_file_path.clone(),
                                Some(metadata.content),
                                Some(timestamp_ms),
                                ReadFileStateSource::EditRefresh,
                            );
                            cache.set(Path::new(edit_file_path), entry);
                        }
                        (Err(error), _) | (_, Err(error)) => {
                            // CC skips files deleted/inaccessible since Edit.
                            // The Vec-returning Rust compatibility API cannot
                            // throw unexpected I/O errors, so log those while
                            // retaining the same safe skip behavior.
                            if !matches!(
                                error.kind(),
                                std::io::ErrorKind::NotFound
                                    | std::io::ErrorKind::PermissionDenied
                                    | std::io::ErrorKind::NotADirectory
                            ) {
                                crate::utils::debug::log_for_debugging(&format!(
                                    "Unable to restore Edit read-file state for {edit_file_path}: {error}"
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    cache.entries_lru_to_mru()
}

/// Maps to: CC `utils/queryHelpers.ts#extractBashToolsFromMessages`.
pub fn extract_bash_tools_from_messages(messages: &[Value]) -> Vec<String> {
    let mut tools = Vec::new();
    let mut seen = HashSet::new();

    for message in messages {
        if message.get("type").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        for content in message_content_blocks(message) {
            if content.get("type").and_then(Value::as_str) != Some("tool_use")
                || content.get("name").and_then(Value::as_str) != Some(BASH_TOOL_NAME)
            {
                continue;
            }
            let command = content
                .get("input")
                .and_then(|input| input.get("command"))
                .and_then(Value::as_str);
            if let Some(tool) = extract_cli_name(command) {
                if seen.insert(tool.clone()) {
                    tools.push(tool);
                }
            }
        }
    }

    tools
}

fn message_content_blocks(message: &Value) -> &[Value] {
    message
        .get("message")
        .and_then(|message| message.get("content"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn non_empty_input_string<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

fn timestamp_ms(message: &Value) -> Option<i64> {
    let timestamp = message.get("timestamp").and_then(Value::as_str)?;
    DateTime::parse_from_rfc3339(timestamp)
        .ok()
        .map(|value| value.timestamp_millis())
}

fn strip_system_reminders(content: &str) -> String {
    let mut output = String::new();
    let mut rest = content;
    loop {
        let Some(start) = rest.find("<system-reminder>") else {
            output.push_str(rest);
            break;
        };
        output.push_str(&rest[..start]);
        let after_start = &rest[start + "<system-reminder>".len()..];
        let Some(end) = after_start.find("</system-reminder>") else {
            output.push_str(&rest[start..]);
            break;
        };
        rest = &after_start[end + "</system-reminder>".len()..];
    }
    output
}

/// CC `utils/file.ts:325-328` `stripLineNumberPrefix`:
/// `/^\s*\d+[→\t](.*)$/`, with JS's `\s`, and a `.` that stops at a
/// line terminator, so a line holding one keeps its prefix.
fn strip_line_number_prefix(line: &str) -> &str {
    let trimmed = line.trim_start_matches(crate::utils::string_utils::is_js_whitespace);
    let digit_end = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digit_end == 0 {
        return line;
    }
    let after_digits = &trimmed[digit_end..];
    let Some(separator) = after_digits.chars().next() else {
        return line;
    };
    if separator != '\t' && separator != '\u{2192}' {
        return line;
    }
    let rest = &after_digits[separator.len_utf8()..];
    if rest.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return line;
    }
    rest
}

/// CC `queryHelpers.ts:543-555` `extractCliName`: `command.trim()
/// .split(/\s+/)`, JS whitespace both times.
fn extract_cli_name(command: Option<&str>) -> Option<String> {
    let tokens = command?
        .js_trim()
        .split(crate::utils::string_utils::is_js_whitespace)
        .filter(|token| !token.is_empty());
    for token in tokens {
        if is_env_assignment(token) || token == "sudo" {
            continue;
        }
        return Some(token.to_string());
    }
    None
}

fn is_env_assignment(token: &str) -> bool {
    let mut chars = token.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    for ch in chars {
        if ch == '=' {
            return true;
        }
        if !(ch.is_ascii_alphanumeric() || ch == '_') {
            return false;
        }
    }
    false
}

/// CC's `expandPath(filePath, cwd)` (`utils/path.ts:32-85`), the cache key.
/// DEVIATION(SAFETY): CC throws on a NUL byte, out of the whole extraction:
/// headless startup (`print.ts:1151`) rejects, the REPL's resume logs and
/// rethrows, speculation's catch gives up on the speculation. Here that one
/// tool use is left out of the cache instead, as a `file_path` that is not a
/// string already is (CC's `expandPath` throws a `TypeError` on one).
fn expand_path(path: &str, cwd: &str) -> Option<String> {
    crate::utils::path::expand_path(path, Some(Path::new(cwd)))
        .ok()
        .map(|path| path.display().to_string())
}

/// Maps to: CC `utils/queryHelpers.ts:101-221` `normalizeMessage`, the SDK
/// messages one message becomes. An assistant or user message is split one
/// block per message (`normalizeMessages([message])`: a message of several
/// blocks derives each block's uuid, `messages.ts:741-777`), and an
/// assistant split that `isNotEmptyMessage` rejects is left out. Progress goes
/// through [`normalize_progress_message`]; anything else yields nothing.
pub(crate) fn normalize_message(message: &crate::types::message::Message) -> Vec<Value> {
    use crate::types::message::{Message, RenderableMessageKind};
    if let Message::Progress(progress) = message {
        return normalize_progress_message(progress);
    }
    if !matches!(message, Message::Assistant(_) | Message::User(_)) {
        return Vec::new();
    }
    crate::utils::messages::normalize_messages(std::slice::from_ref(message))
        .into_iter()
        .filter_map(|split| match split.kind {
            RenderableMessageKind::Assistant { message } => {
                let message = Message::Assistant(message);
                crate::utils::messages::is_not_empty_message(&message).then(|| {
                    let Message::Assistant(assistant) = &message else {
                        unreachable!()
                    };
                    sdk_assistant_message(assistant, None)
                })
            }
            RenderableMessageKind::User { message: split } => {
                let Message::User(envelope) = message else {
                    unreachable!("a user message splits into user messages")
                };
                Some(sdk_user_message(&split, envelope, None))
            }
            _ => None,
        })
        .collect()
}

/// Maps to: CC `queryHelpers.ts:97-99`: the last time a `tool_progress` went
/// out per parent tool call, at most 100 entries, the earliest inserted
/// dropped first (`Map` order; `set` on a present key keeps its place).
const MAX_TOOL_PROGRESS_TRACKING_ENTRIES: usize = 100;
const TOOL_PROGRESS_THROTTLE_MS: u128 = 30_000;
static TOOL_PROGRESS_LAST_SENT_TIME: std::sync::LazyLock<
    std::sync::Mutex<indexmap::IndexMap<String, u128>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(indexmap::IndexMap::new()));

/// CC `normalizeMessage`'s progress case (`queryHelpers.ts:118-200`).
///
/// Agent and skill progress go out as the subagent's own messages under the
/// Agent call (`parent_tool_use_id`). `data.message` is already one block, so
/// `normalizeMessages([data.message])` leaves it as it is. Bash progress goes
/// out as `tool_progress`, only for Claude Code Remote or a container, and
/// at most once per 30 seconds per Bash call. Other progress yields nothing.
/// PowerShell has no progress producer in the port.
fn normalize_progress_message(progress: &crate::types::message::ProgressMessage) -> Vec<Value> {
    use crate::types::message::{Message, RenderableMessageKind, ToolUseProgressMessage};
    use crate::utils::process_env::JsTruthy;
    let parent_tool_use_id = Some(progress.parent_tool_use_id.as_str());
    match &progress.data {
        ToolUseProgressMessage::AgentProgress { message, .. }
        | ToolUseProgressMessage::SkillProgress { message, .. } => match &message.kind {
            RenderableMessageKind::Assistant { message: assistant } => {
                crate::utils::messages::is_not_empty_message(&Message::Assistant(assistant.clone()))
                    .then(|| sdk_assistant_message(assistant, parent_tool_use_id))
                    .into_iter()
                    .collect()
            }
            RenderableMessageKind::User { message: user } => {
                vec![sdk_user_message(user, user, parent_tool_use_id)]
            }
            _ => Vec::new(),
        },
        ToolUseProgressMessage::BashProgress {
            elapsed_time_seconds,
            task_id,
            ..
        }
        | ToolUseProgressMessage::PowerShellProgress {
            elapsed_time_seconds,
            task_id,
            ..
        } => {
            // CC `:191-192`.
            let tool_name = match &progress.data {
                ToolUseProgressMessage::PowerShellProgress { .. } => {
                    crate::tools::powershell_tool::tool_name::POWERSHELL_TOOL_NAME
                }
                _ => BASH_TOOL_NAME,
            };
            if !crate::utils::env_utils::is_env_truthy(
                crate::utils::process_env::var("CLAUDE_CODE_REMOTE").as_deref(),
            ) && crate::utils::process_env::var("CLAUDE_CODE_CONTAINER_ID")
                .truthy()
                .is_none()
            {
                return Vec::new();
            }
            // Keyed by the parent call: `toolUseID` changes on every tick.
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_millis());
            {
                let mut last_sent_time = TOOL_PROGRESS_LAST_SENT_TIME
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let last_sent = last_sent_time
                    .get(&progress.parent_tool_use_id)
                    .copied()
                    .unwrap_or(0);
                if now.saturating_sub(last_sent) < TOOL_PROGRESS_THROTTLE_MS {
                    return Vec::new();
                }
                if last_sent_time.len() >= MAX_TOOL_PROGRESS_TRACKING_ENTRIES {
                    last_sent_time.shift_remove_index(0);
                }
                last_sent_time.insert(progress.parent_tool_use_id.clone(), now);
            }
            let mut value = serde_json::Map::new();
            value.insert("type".into(), "tool_progress".into());
            value.insert("tool_use_id".into(), progress.tool_use_id.clone().into());
            value.insert("tool_name".into(), tool_name.into());
            value.insert(
                "parent_tool_use_id".into(),
                progress.parent_tool_use_id.clone().into(),
            );
            value.insert(
                "elapsed_time_seconds".into(),
                (*elapsed_time_seconds).into(),
            );
            if let Some(task_id) = task_id {
                value.insert("task_id".into(), task_id.clone().into());
            }
            value.insert(
                "session_id".into(),
                crate::bootstrap::state::get_session_id().into(),
            );
            value.insert("uuid".into(), progress.uuid.clone().into());
            vec![Value::Object(value)]
        }
        _ => Vec::new(),
    }
}

/// CC `normalizeMessage`'s assistant yield (`queryHelpers.ts:109-116`):
/// `{type, message, parent_tool_use_id, session_id, uuid, error}`, `error`
/// dropped when undefined. `message` is the API message with this one block
/// and `context_management: … ?? null` (`messages.ts:766-770`); a synthetic
/// one has `createAssistantMessage`'s shape (`messages.ts:386-401`).
pub(crate) fn sdk_assistant_message(
    assistant: &crate::types::message::AssistantMessage,
    parent_tool_use_id: Option<&str>,
) -> Value {
    let content = assistant
        .content
        .iter()
        .filter_map(assistant_content_value)
        .collect::<Vec<_>>();
    let id = assistant.api_message_id().unwrap_or(&assistant.uuid);
    let message = if assistant.model.as_deref() == Some(crate::utils::messages::SYNTHETIC_MODEL) {
        serde_json::json!({
            "id": id,
            "container": null,
            "model": crate::utils::messages::SYNTHETIC_MODEL,
            "role": "assistant",
            "stop_reason": "stop_sequence",
            "stop_sequence": "",
            "type": "message",
            "usage": {
                "input_tokens": 0,
                "output_tokens": 0,
                "cache_creation_input_tokens": 0,
                "cache_read_input_tokens": 0,
                "server_tool_use": { "web_search_requests": 0, "web_fetch_requests": 0 },
                "service_tier": null,
                "cache_creation": {
                    "ephemeral_1h_input_tokens": 0,
                    "ephemeral_5m_input_tokens": 0,
                },
                "inference_geo": null,
                "iterations": null,
                "speed": null,
            },
            "content": content,
            "context_management": null,
        })
    } else {
        serde_json::json!({
            "id": id,
            "type": "message",
            "role": "assistant",
            "model": assistant.model,
            "content": content,
            "stop_reason": assistant.stop_reason,
            "stop_sequence": null,
            "usage": assistant.usage,
            "context_management": null,
        })
    };
    let mut value = serde_json::json!({
        "type": "assistant",
        "message": message,
        "parent_tool_use_id": parent_tool_use_id,
        "session_id": crate::bootstrap::state::get_session_id(),
        "uuid": assistant.uuid,
    });
    if let Some(error) = assistant
        .identity()
        .and_then(|identity| identity.error.clone())
    {
        value["error"] = error;
    }
    value
}

/// CC `normalizeMessage`'s user yield (`queryHelpers.ts:203-218`):
/// `{type, message, parent_tool_use_id, session_id, uuid, timestamp,
/// isSynthetic: isMeta || isVisibleInTranscriptOnly, tool_use_result}`, the
/// last two dropped when undefined; `tool_use_result` is wrapped as
/// `{content, ...mcpMeta}` when the envelope carries mcpMeta (`content`
/// dropped when there is no result). `split` is one block of `envelope`:
/// CC copies the envelope's `toolUseResult`, `mcpMeta`, `isMeta` and
/// `isVisibleInTranscriptOnly` onto every split (`messages.ts:806-815`); the
/// port carries the result on the tool_result block and meta-ness on the
/// blocks, so they are read off the whole message.
pub(crate) fn sdk_user_message(
    split: &crate::types::message::UserMessage,
    envelope: &crate::types::message::UserMessage,
    parent_tool_use_id: Option<&str>,
) -> Value {
    use crate::types::message::UserContent;
    let user = split;
    let is_meta = matches!(
        envelope.first_content_block(),
        Some(
            UserContent::MetaText(_)
                | UserContent::MetaImage { .. }
                | UserContent::RawImage { is_meta: true, .. }
                | UserContent::MetaDocument { .. }
                | UserContent::RawBlock { is_meta: true, .. }
        )
    );
    let raw = envelope.content.iter().find_map(|block| match block {
        UserContent::ToolResult(result) => result.tool_use_result.clone(),
        _ => None,
    });
    let tool_use_result = match (&envelope.mcp_meta, raw) {
        (Some(mcp_meta), raw) => {
            let mut object = serde_json::Map::new();
            if let Some(raw) = raw {
                object.insert("content".to_string(), raw);
            }
            if let Some(map) = mcp_meta.as_object() {
                for (key, value) in map {
                    object.insert(key.clone(), value.clone());
                }
            }
            Some(Value::Object(object))
        }
        (None, raw) => raw,
    };
    let mut value = serde_json::json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": user.content.iter().map(user_content_value).collect::<Vec<_>>(),
        },
        "parent_tool_use_id": parent_tool_use_id,
        "session_id": crate::bootstrap::state::get_session_id(),
        "uuid": user.uuid,
        "timestamp": user.timestamp,
    });
    let object = value
        .as_object_mut()
        .expect("the user message is an object");
    if is_meta || envelope.is_visible_in_transcript_only {
        object.insert("isSynthetic".to_string(), Value::Bool(true));
    }
    if let Some(tool_use_result) = tool_use_result {
        object.insert("tool_use_result".to_string(), tool_use_result);
    }
    value
}

/// An assistant content block as the API shapes it; the port's
/// `MessageIdentity` sibling is not a block.
pub(crate) fn assistant_content_value(
    content: &crate::types::message::AssistantContent,
) -> Option<Value> {
    use crate::types::message::AssistantContent;
    match content {
        // CC's SDK output is `message: _.message` (`queryHelpers.ts:101-117`).
        AssistantContent::Text(text) => Some(text.to_block()),
        AssistantContent::Thinking(thinking) => Some(thinking.to_block()),
        AssistantContent::RedactedThinking { data } => {
            Some(serde_json::json!({"type":"redacted_thinking","data":data}))
        }
        AssistantContent::ToolUse(tool) => Some(serde_json::json!({
            "type":"tool_use", "id":tool.id.0, "name":tool.name, "input":tool.input
        })),
        AssistantContent::ServerToolUse(tool) => Some(serde_json::json!({
            "type":"server_tool_use", "id":tool.id.0, "name":tool.name, "input":tool.input
        })),
        AssistantContent::WebSearchToolResult {
            tool_use_id,
            content,
        } => Some(
            serde_json::json!({"type":"web_search_tool_result","tool_use_id":tool_use_id.0,"content":content}),
        ),
        AssistantContent::Advisor {
            tool_use_id,
            content,
        } => Some(serde_json::json!({
            "type":"advisor_tool_result",
            "tool_use_id":tool_use_id.0,
            "content":content
        })),
        AssistantContent::Raw(block) => Some(block.clone()),
        AssistantContent::MessageIdentity(_) => None,
    }
}

/// A user content block as the API shapes it.
pub(crate) fn user_content_value(content: &crate::types::message::UserContent) -> Value {
    use crate::types::message::UserContent;
    match content {
        // CC outputs the message as held (`queryHelpers.ts:203-218`).
        UserContent::Text(text) | UserContent::MetaText(text) => text.to_block(),
        UserContent::RawImage { block, .. } | UserContent::RawBlock { block, .. } => block.clone(),
        UserContent::Image { media_type, data } | UserContent::MetaImage { media_type, data } => {
            serde_json::json!({
                "type":"image", "source":{"type":"base64","media_type":media_type,"data":data}
            })
        }
        UserContent::Document { media_type, data }
        | UserContent::MetaDocument { media_type, data } => serde_json::json!({
            "type":"document", "source":{"type":"base64","media_type":media_type,"data":data}
        }),
        UserContent::ToolResult(result) => {
            let content = if result.content_blocks.is_empty() {
                Value::String(result.content.clone())
            } else {
                serde_json::to_value(&result.content_blocks)
                    .unwrap_or_else(|_| Value::String(result.content.clone()))
            };
            serde_json::json!({
                "type":"tool_result",
                "tool_use_id":result.tool_use_id.0,
                "content":content,
                "is_error":result.is_error
            })
        }
    }
}

/// `{...message, session_id: getSessionId(), parent_tool_use_id: null}`, the
/// SDK message `handleOrphanedPermission` yields for each message it adds
/// (`queryHelpers.ts:314-318`, `:334-338`).
fn orphaned_permission_sdk_message(mut message: Value) -> Value {
    if let Some(object) = message.as_object_mut() {
        object.insert(
            "session_id".to_string(),
            Value::String(crate::bootstrap::state::get_session_id()),
        );
        object.insert("parent_tool_use_id".to_string(), Value::Null);
    }
    message
}

/// What the orphaned permission's `canUseTool` answers
/// (`queryHelpers.ts:279-285`): `{...permissionResult, decisionReason:
/// {type: 'mode', mode: 'default'}}`. The answer is the host's payload as
/// sent; an allow or an ask keeps its fields, anything else is a refusal
/// with the payload's message, as `runToolUse` takes any `behavior` but
/// `allow` (`toolExecution.ts:995`).
fn orphaned_permission_decision(
    permission_result: &Value,
) -> crate::types::permissions::PermissionDecision {
    use crate::types::permissions::{PermissionDecision, PermissionDecisionReason, PermissionMode};
    let reason = PermissionDecisionReason::Mode {
        mode: PermissionMode::Default,
    };
    let string = |key: &str| {
        permission_result
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let content_blocks = permission_result
        .get("contentBlocks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    match permission_result.get("behavior").and_then(Value::as_str) {
        Some("allow") => PermissionDecision::Allow {
            updated_input: permission_result.get("updatedInput").cloned(),
            user_modified: permission_result
                .get("userModified")
                .and_then(Value::as_bool),
            decision_reason: Some(reason),
            tool_use_id: string("toolUseID"),
            accept_feedback: string("acceptFeedback"),
            content_blocks,
        },
        Some("ask") => PermissionDecision::Ask {
            message: string("message").unwrap_or_default(),
            updated_input: permission_result.get("updatedInput").cloned(),
            decision_reason: Some(reason),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_bash_security_check_for_misparsing: false,
            pending_classifier_check: None,
            content_blocks,
        },
        _ => PermissionDecision::Deny {
            message: string("message").unwrap_or_default(),
            decision_reason: reason,
            tool_use_id: string("toolUseID"),
        },
    }
}

/// CC `runTools([finalToolUseBlock], [assistantMessage], canUseTool,
/// processUserInputContext)` (`queryHelpers.ts:321-326`) for one tool use, in
/// the port's steps: the permission gate (`tool_orchestration::run_tools`),
/// the PreToolUse hooks, the context's `canUseTool` — here the fixed answer —
/// and the call. What it returns is the messages `runTools` yields, in order:
/// the hooks' attachments (and, in an internal build, their timing rows'
/// system messages), the tool result, the PostToolUse attachments, the
/// tool's new messages and a `continue: false` attachment — an MCP tool's
/// PostToolUse attachments after that last one. Progress is not
/// among them (registered). A gate that panics fails the ask, as a throw out
/// of `runTools` rejects CC's.
async fn run_orphaned_tool_use(
    tool_use: crate::types::message::ToolUseBlock,
    assistant: crate::types::message::AssistantMessage,
    context: crate::tool::ToolUseContext,
) -> Result<Vec<crate::types::message::Message>, String> {
    use crate::services::tools::tool_execution;
    use crate::types::message::Message;
    let gate_context = context.clone();
    let gate_assistant = assistant.clone();
    let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
    let updates = tokio::task::spawn_blocking(move || {
        async_context.sync_scope(|| {
            crate::services::tools::tool_orchestration::run_tools(
                &[tool_use],
                &[gate_assistant],
                &gate_context,
                &mut Vec::new(),
            )
        })
    })
    .await
    .map_err(|error| error.to_string())?;
    let mut messages = Vec::new();
    for update in updates {
        messages.extend(update.tool_result.map(Message::User));
        messages.extend(update.model_message);
        messages.extend(update.new_message);
        let Some(request) = update.permission_request else {
            continue;
        };
        let prepared = tool_execution::enter_missing_cwd_override(
            &context,
            &request.tool_name,
            Box::pin(tool_execution::prepare_permission_request_before_prompt(
                &request, &context,
            )),
        )
        .await;
        // CC `toolExecution.ts:848-860`: a PreToolUse stop answers the tool
        // use before any permission check, after the hooks' messages; any
        // other end carries them with the call (`PreparedPreToolUseHooks`).
        if prepared.stop_execution {
            messages.extend(prepared.hook_model_messages);
            let (_, tool_result) = tool_execution::pre_tool_use_stop_result(
                &prepared.request.tool_use_id,
                &prepared.request.tool_name,
                prepared.stop_reason.as_deref(),
                Some(&assistant),
            );
            messages.extend(tool_result.map(Message::User));
            continue;
        }
        let hook_choice = tool_execution::merge_forced_permission_choices(
            prepared.forced_choice,
            update.forced_choice,
        );
        let tool_use_id = prepared.request.tool_use_id.clone();
        let tool_name = prepared.request.tool_name.clone();
        let required = tool_execution::enter_missing_cwd_override(
            &context,
            &tool_name,
            Box::pin(tool_execution::apply_required_can_use_tool_after_hooks(
                prepared.request,
                &context,
                Some(&assistant),
                hook_choice,
                prepared.hook_supplied_updated_input,
            )),
        )
        .await;
        let required = match required {
            Ok(required) => required,
            Err(error) => {
                let failed = tool_execution::permission_check_error_result(
                    &tool_use_id,
                    &tool_name,
                    Some(&assistant),
                    &error,
                );
                messages.extend(failed.tool_result.map(Message::User));
                continue;
            }
        };
        let result = tool_execution::enter_missing_cwd_override(
            &context,
            &required.request.tool_name,
            Box::pin(
                tool_execution::streamed_check_permissions_and_call_tool_after_pre_tool_hooks_with_response(
                    &required.request,
                    &required.response,
                    tool_execution::PreparedPreToolUseHooks {
                        messages: prepared.hook_messages,
                        model_messages: prepared.hook_model_messages,
                        prevent_continuation: prepared.prevent_continuation,
                        stop_reason: prepared.stop_reason.as_deref(),
                    },
                    &context,
                    Some(&assistant),
                ),
            ),
        )
        .await;
        messages.extend(result.pre_tool_model_messages);
        messages.extend(result.tool_result.map(Message::User));
        messages.extend(result.post_tool_model_messages);
        messages.extend(result.new_messages);
        messages.extend(result.continuation_messages);
    }
    Ok(messages)
}

/// Maps to: CC `utils/queryHelpers.ts:224-342` `handleOrphanedPermission`:
/// the tool use an SDK host answered after this process stopped waiting —
/// one the transcript still holds unresolved — is run with that answer.
/// Nothing happens when the answer names no tool use, the assistant message
/// holds none with its id, or no such tool is loaded. An allow's
/// `updatedInput` is the input (the original one, with a warning, when the
/// answer has none); the assistant message joins the history first unless
/// it already holds that tool use (a resumed session may have it), and goes
/// to the transcript; each message the tool yields joins the history and the
/// transcript in turn. Every message added is yielded through `yield_message`
/// as `{...message, session_id, parent_tool_use_id: null}`. A transcript
/// write that fails ends it with the error — the port's convention for a
/// record CC awaits (CC's write queue does not reject).
pub(crate) async fn handle_orphaned_permission(
    orphaned_permission: crate::utils::message_queue_manager::OrphanedPermission,
    context: &crate::tool::ToolUseContext,
    mutable_messages: &mut Vec<crate::types::message::Message>,
    mut yield_message: impl FnMut(Value),
) -> Result<(), String> {
    use crate::types::message::{AssistantContent, Message};
    let persist_session = !crate::bootstrap::state::is_session_persistence_disabled();
    let record = |messages: &[Message]| {
        crate::utils::session_storage::record_typed_messages_with_team(messages, None, None)
            .map(|_| ())
            .map_err(|error| error.to_string())
    };
    let crate::utils::message_queue_manager::OrphanedPermission {
        permission_result,
        assistant_message,
    } = orphaned_permission;
    let Some(tool_use_id) = permission_result
        .get("toolUseID")
        .and_then(Value::as_str)
        .filter(|tool_use_id| !tool_use_id.is_empty())
        .map(str::to_string)
    else {
        return Ok(());
    };
    // `:237-252`.
    let Some(tool_use_block) = assistant_message
        .pointer("/message/content")
        .and_then(Value::as_array)
        .and_then(|blocks| {
            blocks.iter().find(|block| {
                block.get("type").and_then(Value::as_str) == Some("tool_use")
                    && block.get("id").and_then(Value::as_str) == Some(tool_use_id.as_str())
            })
        })
    else {
        return Ok(());
    };
    let tool_name = tool_use_block
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    // `:254-257`.
    if crate::types::tools::find_tool_by_name(&context.tools, &tool_name).is_none() {
        return Ok(());
    }
    // `:259-270`: `updatedInput !== undefined` — a `null` is an input too.
    let mut final_input = tool_use_block.get("input").cloned().unwrap_or(Value::Null);
    if permission_result.get("behavior").and_then(Value::as_str) == Some("allow") {
        match permission_result.get("updatedInput") {
            Some(updated_input) => final_input = updated_input.clone(),
            None => crate::utils::debug::log_for_debugging(&format!(
                "[WARN] Orphaned permission for {tool_name}: updatedInput is undefined, falling back to original tool input"
            )),
        }
    }
    // The port runs the tool on its typed message; CC on the object itself.
    let typed = match crate::utils::conversation::into_typed_messages(vec![
        assistant_message.clone(),
    ])
    .pop()
    {
        Some(Message::Assistant(assistant)) => assistant
            .content
            .iter()
            .find_map(|block| match block {
                AssistantContent::ToolUse(block) if block.id.0 == tool_use_id => {
                    Some(block.clone())
                }
                _ => None,
            })
            .map(|block| (assistant, block)),
        _ => None,
    };
    let Some((assistant, mut final_tool_use_block)) = typed else {
        crate::utils::debug::log_for_debugging(&format!(
            "[WARN] Orphaned permission for {tool_name}: the transcript's assistant message does not read as one holding tool use {tool_use_id}"
        ));
        return Ok(());
    };
    final_tool_use_block.input = final_input;
    let decision = orphaned_permission_decision(&permission_result);

    // `:286-312`: by the tool use's id, not the message's.
    let already_present = mutable_messages.iter().any(|message| {
        matches!(message, Message::Assistant(existing) if existing.content.iter().any(
            |block| matches!(block, AssistantContent::ToolUse(block) if block.id.0 == tool_use_id)
        ))
    });
    if !already_present {
        mutable_messages.push(Message::Assistant(assistant.clone()));
        if persist_session {
            record(mutable_messages)?;
        }
    }
    yield_message(orphaned_permission_sdk_message(assistant_message));

    // `:321-341`.
    let mut tool_context = context.clone();
    tool_context.messages = mutable_messages.clone();
    tool_context.can_use_tool =
        crate::tool::CanUseToolCallback::new(move |_, _, _, _, _, _| decision.clone());
    for message in run_orphaned_tool_use(final_tool_use_block, assistant, tool_context).await? {
        let entry = crate::utils::session_storage::message_entry_json(&message);
        mutable_messages.push(message);
        if persist_session {
            record(mutable_messages)?;
        }
        if let Some(entry) = entry {
            yield_message(orphaned_permission_sdk_message(entry));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// CC's SDK output is the message as it is (`queryHelpers.ts:101-117`):
    /// an assistant text block keeps the keys it came with.
    #[test]
    fn an_sdk_text_block_has_the_keys_it_came_with() {
        let block = json!({"type": "text", "text": "cited", "citations": [], "new_key": true});
        let content = crate::types::message::AssistantContent::Text(
            crate::types::message::TextBlockParam::with_block_keys(
                "cited".to_string(),
                block.as_object().unwrap(),
            ),
        );
        assert_eq!(assistant_content_value(&content), Some(block));
    }

    /// A block kept as it came is output as it is, key order included.
    #[test]
    fn an_sdk_kept_block_is_output_as_it_came() {
        let kept = r#"{"type":"mcp_tool_use","z":null,"id":"mcptoolu_1","a":[1]}"#;
        let content =
            crate::types::message::AssistantContent::Raw(serde_json::from_str(kept).unwrap());
        assert_eq!(
            serde_json::to_string(&assistant_content_value(&content).unwrap()).unwrap(),
            kept
        );
    }

    /// A thinking block is output as it is held (`queryHelpers.ts:101-117`):
    /// its `signature` `null` too, and its other keys, in order.
    #[test]
    fn an_sdk_thinking_block_has_the_keys_it_came_with() {
        let raw = r#"{"type":"thinking","thinking":"t","signature":null,"k":1}"#;
        let value: serde_json::Value = serde_json::from_str(raw).unwrap();
        let content = crate::types::message::AssistantContent::Thinking(
            crate::types::message::ThinkingBlockParam::with_block_keys(
                "t".to_string(),
                value.as_object().unwrap(),
            ),
        );
        assert_eq!(
            serde_json::to_string(&assistant_content_value(&content).unwrap()).unwrap(),
            raw
        );
    }

    /// A user text block, meta or not, is output as it is held
    /// (`queryHelpers.ts:203-218`): its other keys with it, in order.
    #[test]
    fn an_sdk_user_text_block_has_the_keys_it_came_with() {
        let block = r#"{"type":"text","text":"hi","cache_control":{"type":"ephemeral"},"z":null}"#;
        let object: serde_json::Value = serde_json::from_str(block).unwrap();
        let carrier = crate::types::message::TextBlockParam::with_block_keys(
            "hi".to_string(),
            object.as_object().unwrap(),
        );
        for content in [
            crate::types::message::UserContent::Text(carrier.clone()),
            crate::types::message::UserContent::MetaText(carrier),
        ] {
            assert_eq!(
                serde_json::to_string(&user_content_value(&content)).unwrap(),
                block
            );
        }
    }

    /// CC `queryHelpers.ts:286-312`: a history that already holds the tool
    /// use (a resumed session) does not get the assistant message again —
    /// the tool still runs, its result joins the history, and both are
    /// yielded.
    #[tokio::test(flavor = "current_thread")]
    async fn an_orphaned_permission_does_not_add_an_assistant_the_history_holds_like_official() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = std::env::temp_dir().join(format!("orphan-read-{}.txt", uuid::Uuid::new_v4()));
        std::fs::write(&file, "held content\n").unwrap();
        let raw = json!({"type": "assistant", "uuid": "a-held",
            "timestamp": "2026-10-29T01:00:01Z",
            "message": {"id": "msg_held", "role": "assistant", "model": "claude",
                "content": [{"type": "tool_use", "id": "toolu_held", "name": "Read",
                    "input": {"file_path": file.display().to_string()}}]}});
        let held = crate::utils::conversation::into_typed_messages(vec![raw.clone()])
            .pop()
            .unwrap();
        let mut history = vec![held];
        let context = crate::tool::ToolUseContext {
            tools: crate::tools::get_all_base_tools(),
            ..Default::default()
        };
        let mut yielded = Vec::new();
        handle_orphaned_permission(
            crate::utils::message_queue_manager::OrphanedPermission {
                permission_result: json!({"behavior": "allow", "toolUseID": "toolu_held"}),
                assistant_message: raw,
            },
            &context,
            &mut history,
            |value| yielded.push(value),
        )
        .await
        .unwrap();
        let _ = std::fs::remove_file(&file);

        assert_eq!(
            history
                .iter()
                .filter(|message| matches!(message, crate::types::message::Message::Assistant(_)))
                .count(),
            1,
            "{history:#?}"
        );
        assert!(
            matches!(
                history.last(),
                Some(crate::types::message::Message::User(user))
                    if format!("{:?}", user.content).contains("held content")
            ),
            "{history:#?}"
        );
        assert_eq!(yielded[0]["uuid"], "a-held");
        assert_eq!(yielded[0]["parent_tool_use_id"], Value::Null);
        assert!(yielded.len() >= 2, "{yielded:#?}");
    }

    fn assistant(
        uuid: &str,
        content: Vec<crate::types::message::AssistantContent>,
    ) -> crate::types::message::Message {
        crate::types::message::Message::Assistant(crate::types::message::AssistantMessage {
            uuid: uuid.to_string(),
            timestamp: chrono::Utc::now(),
            content,
            model: Some("claude-test".to_string()),
            stop_reason: None,
            usage: None,
        })
    }

    /// CC `normalizeMessage` over `normalizeMessages([message])`
    /// (`messages.ts:741-777`): a message of several blocks yields one SDK
    /// message per block, every block's uuid derived — index 0 included —
    /// and the API message id kept (CC's oracle: a fallback answer of two
    /// blocks arrives as `…000000000000` and `…000000000001`). A single
    /// block keeps the message's uuid.
    #[test]
    fn a_message_of_several_blocks_splits_with_derived_uuids_like_official() {
        use crate::types::message::AssistantContent;
        let uuid = "916c9c1f-a0ad-4f4b-8ff2-1234567890ab";
        let values = normalize_message(&assistant(
            uuid,
            vec![
                AssistantContent::Text("Alpha.".to_string().into()),
                AssistantContent::Text("Beta.".to_string().into()),
            ],
        ));
        assert_eq!(
            values
                .iter()
                .map(|value| value["uuid"].clone())
                .collect::<Vec<_>>(),
            [
                json!("916c9c1f-a0ad-4f4b-8ff2-000000000000"),
                json!("916c9c1f-a0ad-4f4b-8ff2-000000000001")
            ]
        );
        assert_eq!(
            values[1]["message"]["content"],
            json!([{"type":"text","text":"Beta."}])
        );

        let single = normalize_message(&assistant(
            uuid,
            vec![AssistantContent::Text("Alone.".to_string().into())],
        ));
        assert_eq!(single.len(), 1);
        assert_eq!(single[0]["uuid"], uuid);
    }

    fn agent_progress(parent: &str, message: crate::types::message::Message) -> Vec<Value> {
        let progress = crate::services::tools::tool_execution::tool_progress_message(
            crate::types::tools::ToolProgress::AgentProgress {
                parent_tool_use_id: crate::types::ids::ToolUseId(parent.to_string()),
                message: Box::new(message),
                prompt: String::new(),
                agent_id: "agent-1".to_string(),
            },
        )
        .expect("a one-block message projects");
        normalize_message(&crate::types::message::Message::Progress(progress))
    }

    /// CC `queryHelpers.ts:118-157`: agent progress goes out as the
    /// subagent's own message under the Agent call — its uuid, its block,
    /// `parent_tool_use_id` set — and an empty assistant goes nowhere.
    #[test]
    fn agent_progress_yields_the_subagents_message_under_its_call_like_official() {
        use crate::types::message::AssistantContent;
        let values = agent_progress(
            "toolu_agent_1",
            assistant(
                "6f0e1a2b-0000-4000-8000-000000000001",
                vec![AssistantContent::Text("Looking.".to_string().into())],
            ),
        );
        assert_eq!(values.len(), 1);
        assert_eq!(values[0]["type"], "assistant");
        assert_eq!(values[0]["parent_tool_use_id"], "toolu_agent_1");
        assert_eq!(values[0]["uuid"], "6f0e1a2b-0000-4000-8000-000000000001");
        assert_eq!(
            values[0]["message"]["content"],
            json!([{"type": "text", "text": "Looking."}])
        );

        let result = crate::types::message::RenderableMessage::user_tool_result(
            "6f0e1a2b-0000-4000-8000-000000000002",
            "toolu_nested",
            "Found 1 file",
            false,
        );
        let crate::types::message::RenderableMessageKind::User { message: user } = result.kind
        else {
            unreachable!("user_tool_result builds a user row");
        };
        let values = agent_progress("toolu_agent_1", crate::types::message::Message::User(user));
        assert_eq!(values.len(), 1);
        assert_eq!(values[0]["type"], "user");
        assert_eq!(values[0]["parent_tool_use_id"], "toolu_agent_1");
        assert_eq!(
            values[0]["message"]["content"][0]["tool_use_id"],
            "toolu_nested"
        );

        let empty = agent_progress(
            "toolu_agent_1",
            assistant(
                "6f0e1a2b-0000-4000-8000-000000000003",
                vec![AssistantContent::Text("   ".to_string().into())],
            ),
        );
        assert!(empty.is_empty(), "{empty:?}");
    }

    fn bash_progress(parent: &str, tick: usize, task_id: Option<&str>) -> Vec<Value> {
        let progress = crate::services::tools::tool_execution::tool_progress_message(
            crate::types::tools::ToolProgress::BashProgress {
                parent_tool_use_id: crate::types::ids::ToolUseId(parent.to_string()),
                tool_use_id: format!("bash-progress-{tick}"),
                output: "out".to_string(),
                full_output: "out".to_string(),
                elapsed_time_seconds: 3,
                total_lines: 1,
                total_bytes: None,
                task_id: task_id.map(str::to_string),
                timeout_ms: None,
            },
        )
        .unwrap();
        let uuid = progress.uuid.clone();
        let values = normalize_message(&crate::types::message::Message::Progress(progress));
        if let Some(value) = values.first() {
            assert_eq!(value["uuid"], uuid, "the progress message's own uuid");
        }
        values
    }

    /// CC `queryHelpers.ts:158-200`: Bash progress reaches the SDK only for
    /// Claude Code Remote or a container, as `tool_progress` keyed by the
    /// progress message's own `toolUseID` under its Bash call, at most once
    /// per 30 seconds per call (an undefined `task_id` drops out); the
    /// tracking map holds 100 calls and lets the earliest go first.
    #[test]
    fn bash_progress_reaches_remote_sessions_throttled_per_call_like_official() {
        use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _remote = EnvVarGuard::unset("CLAUDE_CODE_REMOTE");
        let _container = EnvVarGuard::set("CLAUDE_CODE_CONTAINER_ID", "");
        TOOL_PROGRESS_LAST_SENT_TIME.lock().unwrap().clear();
        assert!(bash_progress("toolu_bash_local", 0, None).is_empty());

        let _remote = EnvVarGuard::set("CLAUDE_CODE_REMOTE", "1");
        let first = bash_progress("toolu_bash_1", 0, None);
        assert_eq!(first.len(), 1);
        assert_eq!(
            first[0]
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            [
                "type",
                "tool_use_id",
                "tool_name",
                "parent_tool_use_id",
                "elapsed_time_seconds",
                "session_id",
                "uuid",
            ]
        );
        assert_eq!(first[0]["type"], "tool_progress");
        assert_eq!(first[0]["tool_use_id"], "bash-progress-0");
        assert_eq!(first[0]["tool_name"], "Bash");
        assert_eq!(first[0]["parent_tool_use_id"], "toolu_bash_1");
        assert_eq!(first[0]["elapsed_time_seconds"], 3);
        // The next tick of the same call is inside the 30 seconds.
        assert!(bash_progress("toolu_bash_1", 1, None).is_empty());
        let with_task = bash_progress("toolu_bash_2", 0, Some("task-7"));
        assert_eq!(with_task[0]["task_id"], "task-7");

        // A full map lets its earliest call go to make room.
        for call in 3..=100 {
            assert_eq!(
                bash_progress(&format!("toolu_bash_{call}"), 0, None).len(),
                1
            );
        }
        assert_eq!(TOOL_PROGRESS_LAST_SENT_TIME.lock().unwrap().len(), 100);
        assert_eq!(bash_progress("toolu_bash_101", 0, None).len(), 1);
        assert_eq!(bash_progress("toolu_bash_1", 2, None).len(), 1);
        assert!(bash_progress("toolu_bash_101", 1, None).is_empty());
    }

    /// CC `normalizeMessage` skips what `isNotEmptyMessage` rejects
    /// (`queryHelpers.ts:105-108`, `messages.ts:689-718`): a lone blank text
    /// block, `(no content)` and the tool-use interrupt marker yield nothing
    /// (CC's oracle: a whitespace-only reply has no assistant line).
    #[test]
    fn an_empty_assistant_yields_nothing_like_official() {
        use crate::types::message::AssistantContent;
        for text in [
            "   ",
            crate::utils::messages::NO_CONTENT_MESSAGE,
            crate::utils::messages::INTERRUPT_MESSAGE_FOR_TOOL_USE,
        ] {
            assert!(
                normalize_message(&assistant(
                    "a",
                    vec![AssistantContent::Text(text.to_string().into())]
                ))
                .is_empty(),
                "{text:?}"
            );
        }
        assert!(normalize_message(&assistant("a", Vec::new())).is_empty());
        // A non-text lone block, or several blocks, always count.
        assert_eq!(
            normalize_message(&assistant(
                "a",
                vec![AssistantContent::RedactedThinking {
                    data: "x".to_string()
                }]
            ))
            .len(),
            1
        );
    }

    fn identity(error: Option<&str>) -> crate::types::message::AssistantContent {
        crate::types::message::AssistantContent::MessageIdentity(
            crate::types::message::AssistantMessageIdentity {
                api_message_id: Some("msg_identity".to_string()),
                is_api_error_message: error.is_some(),
                error: error.map(|error| json!(error)),
                ..Default::default()
            },
        )
    }

    /// Production assistants carry their identity sibling, which is not an
    /// API block: a blank text block with it is still a lone blank block and
    /// yields nothing (`messages.ts:689-718`), API error or not.
    #[test]
    fn an_empty_assistant_with_its_identity_yields_nothing_like_official() {
        use crate::types::message::AssistantContent;
        for error in [None, Some("unknown")] {
            assert!(
                normalize_message(&assistant(
                    "a",
                    vec![
                        AssistantContent::Text("   ".to_string().into()),
                        identity(error)
                    ]
                ))
                .is_empty(),
                "{error:?}"
            );
        }
    }

    /// Every split of an assistant keeps the envelope (`messages.ts:757-772`):
    /// the API message id and the error category ride each SDK message.
    #[test]
    fn every_split_keeps_the_message_id_and_error_like_official() {
        use crate::types::message::AssistantContent;
        let values = normalize_message(&assistant(
            "916c9c1f-a0ad-4f4b-8ff2-1234567890ab",
            vec![
                AssistantContent::Text("Alpha.".to_string().into()),
                AssistantContent::Text("Beta.".to_string().into()),
                identity(Some("unknown")),
            ],
        ));
        assert_eq!(values.len(), 2);
        for value in &values {
            assert_eq!(value["message"]["id"], "msg_identity");
            assert_eq!(value["error"], "unknown");
            assert_eq!(value["message"]["content"].as_array().unwrap().len(), 1);
        }
    }

    /// CC copies the envelope's `toolUseResult` onto every split of a user
    /// message (`messages.ts:806-815`): a tool result with accepted feedback
    /// after it yields both SDK messages with the result.
    #[test]
    fn every_user_split_carries_the_tool_use_result_like_official() {
        use crate::types::message::UserContent;
        let raw = json!({"type": "text", "file": {"filePath": "README.md"}});
        let message = crate::types::message::Message::User(crate::types::message::UserMessage {
            uuid: "user-0000-0000-0000-0000-000000000000".to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![
                UserContent::ToolResult(crate::types::message::ToolResult {
                    tool_use_id: crate::types::ids::ToolUseId("toolu-1".to_string()),
                    content: "ok".to_string(),
                    is_error: false,
                    content_blocks: Vec::new(),
                    tool_use_result: Some(raw.clone()),
                }),
                UserContent::Text("Use tabs.".to_string().into()),
            ],
            is_compact_summary: false,
            plan_content: None,
            image_paste_ids: None,
            is_visible_in_transcript_only: false,
            mcp_meta: None,
            source_tool_assistant_uuid: None,
            permission_mode: None,
            origin: None,
            summarize_metadata: None,
        });
        let values = normalize_message(&message);
        assert_eq!(values.len(), 2);
        assert!(
            values.iter().all(|value| value["tool_use_result"] == raw),
            "{values:?}"
        );
    }

    /// CC's user split (`queryHelpers.ts:203-218`): one SDK message per
    /// block, derived uuids, the envelope's timestamp on each.
    #[test]
    fn a_user_message_of_several_blocks_splits_like_official() {
        use crate::types::message::UserContent;
        let message = crate::types::message::Message::User(crate::types::message::UserMessage {
            uuid: "user-0000-0000-0000-0000-000000000000".to_string(),
            timestamp: chrono::Utc::now(),
            content: vec![
                UserContent::Text("one".to_string().into()),
                UserContent::Text("two".to_string().into()),
            ],
            is_compact_summary: false,
            plan_content: None,
            image_paste_ids: None,
            is_visible_in_transcript_only: false,
            mcp_meta: None,
            source_tool_assistant_uuid: None,
            permission_mode: None,
            origin: None,
            summarize_metadata: None,
        });
        let values = normalize_message(&message);
        assert_eq!(values.len(), 2);
        assert_eq!(values[0]["uuid"], "user-0000-0000-0000-0000000000000000");
        assert_eq!(
            values[1]["message"]["content"],
            json!([{"type":"text","text":"two"}])
        );
        assert!(
            values
                .iter()
                .all(|value| value.get("isSynthetic").is_none())
        );
    }

    #[test]
    fn extract_read_files_caches_whole_read_results_like_official() {
        let messages = vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "read-1", "name": "Read", "input": {"file_path": "src/lib.rs"}}]}
            }),
            json!({
                "type": "user",
                "timestamp": "2026-06-13T13:40:30.000Z",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "read-1", "content": "     1→fn main() {}\n<system-reminder>ignore</system-reminder>     2\tprintln!();"}]}
            }),
        ];

        let files = extract_read_files_from_messages(
            &messages,
            "/repo",
            crate::utils::file_state_cache::READ_FILE_STATE_CACHE_SIZE,
        );
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "/repo/src/lib.rs");
        assert_eq!(
            files[0].content.as_deref(),
            Some("fn main() {}\nprintln!();")
        );
        assert_eq!(files[0].timestamp_ms, Some(1_781_358_030_000));
        assert_eq!(files[0].source, ReadFileStateSource::Read);
    }

    #[test]
    fn extract_read_files_records_write_content_and_refreshes_edit_from_disk() {
        let root = std::env::temp_dir().join(format!(
            "cometix-resume-edit-state-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("b.rs"), "post edit\n").unwrap();
        let messages = vec![
            json!({
                "type": "assistant",
                "message": {"content": [
                    {"type": "tool_use", "id": "write-1", "name": "Write", "input": {"file_path": "a.rs", "content": "new content"}},
                    {"type": "tool_use", "id": "edit-1", "name": "Edit", "input": {"file_path": "b.rs"}},
                    {"type": "tool_use", "id": "edit-err", "name": "Edit", "input": {"file_path": "c.rs"}}
                ]}
            }),
            json!({
                "type": "user",
                "timestamp": "2026-06-13T13:40:30.000Z",
                "message": {"content": [
                    {"type": "tool_result", "tool_use_id": "write-1", "content": "ok"},
                    {"type": "tool_result", "tool_use_id": "edit-1", "content": "ok", "is_error": false},
                    {"type": "tool_result", "tool_use_id": "edit-err", "content": "bad", "is_error": true}
                ]}
            }),
        ];

        let files = extract_read_files_from_messages(
            &messages,
            &root.display().to_string(),
            crate::utils::file_state_cache::READ_FILE_STATE_CACHE_SIZE,
        );
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path, root.join("a.rs").display().to_string());
        assert_eq!(files[0].content.as_deref(), Some("new content"));
        assert_eq!(files[0].source, ReadFileStateSource::Write);
        assert_eq!(files[1].path, root.join("b.rs").display().to_string());
        assert_eq!(files[1].content.as_deref(), Some("post edit\n"));
        assert_eq!(
            files[1].timestamp_ms,
            crate::utils::file::get_file_modification_time(&root.join("b.rs"))
        );
        assert_eq!(files[1].source, ReadFileStateSource::EditRefresh);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn extract_read_files_uses_canonical_lru_last_write_matches_official() {
        let messages = vec![
            json!({
                "type": "assistant",
                "message": {"content": [
                    {"type": "tool_use", "id": "write-1", "name": "Write", "input": {"file_path": "a.rs", "content": "one"}},
                    {"type": "tool_use", "id": "write-2", "name": "Write", "input": {"file_path": "b.rs", "content": "two"}},
                    {"type": "tool_use", "id": "write-3", "name": "Write", "input": {"file_path": "a.rs", "content": "three"}}
                ]}
            }),
            json!({
                "type": "user",
                "timestamp": "2026-06-13T13:40:30.000Z",
                "message": {"content": [
                    {"type": "tool_result", "tool_use_id": "write-1", "content": "ok"},
                    {"type": "tool_result", "tool_use_id": "write-2", "content": "ok"},
                    {"type": "tool_result", "tool_use_id": "write-3", "content": "ok"}
                ]}
            }),
        ];

        let files = extract_read_files_from_messages(&messages, "/repo", 1);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "/repo/a.rs");
        assert_eq!(files[0].content.as_deref(), Some("three"));
    }
}

#[cfg(test)]
mod phase_tp_f_tests {
    use super::*;
    use serde_json::json;

    fn read_of(input: Value, result: &str) -> Vec<Value> {
        vec![
            json!({
                "type": "assistant",
                "message": {"content": [{"type": "tool_use", "id": "read-1", "name": "Read", "input": input}]}
            }),
            json!({
                "type": "user",
                "timestamp": "2026-06-13T13:40:30.000Z",
                "message": {"content": [{"type": "tool_result", "tool_use_id": "read-1", "content": result}]}
            }),
        ]
    }

    /// CC `queryHelpers.ts:374-377`: `offset === undefined && limit ===
    /// undefined`. A JSON `null` is defined, so the read is ranged and is not
    /// cached — its result (a validation error, say) must not stand for the
    /// whole file.
    #[test]
    fn a_read_with_a_null_offset_or_limit_is_not_cached_like_official() {
        let cached = |input: Value| {
            extract_read_files_from_messages(
                &read_of(input, "     1\thello"),
                "/repo",
                crate::utils::file_state_cache::READ_FILE_STATE_CACHE_SIZE,
            )
        };
        assert!(cached(json!({"file_path": "a.txt", "offset": null})).is_empty());
        assert!(cached(json!({"file_path": "a.txt", "limit": null})).is_empty());
        let whole = cached(json!({"file_path": "a.txt"}));
        assert_eq!(whole.len(), 1);
        assert_eq!(whole[0].content.as_deref(), Some("hello"));
    }

    /// CC keys the cache by `expandPath(file_path)` (`path.ts:79-84`,
    /// `.normalize('NFC')`): a Read given in NFD is found by the NFC path an
    /// Edit of the same file looks up.
    #[test]
    fn a_read_given_in_nfd_is_found_by_its_nfc_path_like_official() {
        let nfd = "cafe\u{301}.txt";
        let nfc = "caf\u{e9}.txt";
        let files = extract_read_files_from_messages(
            &read_of(json!({"file_path": nfd}), "     1\tbody"),
            "/repo",
            crate::utils::file_state_cache::READ_FILE_STATE_CACHE_SIZE,
        );
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, format!("/repo/{nfc}"));
        let context = crate::tool::ToolUseContext::default();
        context.read_file_state.replace(files);
        let edit_lookup = crate::utils::path::expand_path(nfd, Some(Path::new("/repo"))).unwrap();
        assert_eq!(
            context
                .read_file_state
                .get(&edit_lookup)
                .and_then(|entry| entry.content),
            Some("body".to_string())
        );
    }

    /// CC `file.ts:325-328` `/^\s*\d+[→\t](.*)$/`: `\s` is JS whitespace (a
    /// BOM included) and `.` stops at a line terminator, so a line holding a
    /// `\r` or U+2028 keeps its prefix.
    #[test]
    fn line_number_prefixes_strip_as_the_js_regex_does_like_official() {
        assert_eq!(strip_line_number_prefix("    12\tabc"), "abc");
        assert_eq!(strip_line_number_prefix("\u{feff}3\tx"), "x");
        assert_eq!(strip_line_number_prefix("7\u{2192}y"), "y");
        assert_eq!(strip_line_number_prefix("4\ta\rb"), "4\ta\rb");
        assert_eq!(strip_line_number_prefix("5\ta\u{2028}b"), "5\ta\u{2028}b");
        assert_eq!(strip_line_number_prefix("5\ta\u{2029}b"), "5\ta\u{2029}b");
        assert_eq!(strip_line_number_prefix("6 x"), "6 x");
        assert_eq!(strip_line_number_prefix("\u{85}8\tz"), "\u{85}8\tz");
    }
}
