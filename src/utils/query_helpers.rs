//! Resume-state helpers matching official `utils/queryHelpers.ts` extraction.
//! Read/Write entries come from transcript payloads; successful Edit entries
//! refresh current disk content and mtime exactly once during cold restore.

use crate::tools::bash_tool::tool_name::BASH_TOOL_NAME;
use crate::utils::file_state_cache::{DEFAULT_MAX_CACHE_SIZE_BYTES, FileStateCache};
use chrono::DateTime;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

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
                    if has_non_null_key(input, "offset") || has_non_null_key(input, "limit") {
                        continue;
                    }
                    file_read_tool_use_ids
                        .insert(tool_use_id.to_string(), expand_path(file_path, cwd));
                }
                FILE_WRITE_TOOL_NAME => {
                    let Some(file_path) = non_empty_input_string(input, "file_path") else {
                        continue;
                    };
                    let Some(content) = non_empty_input_string(input, "content") else {
                        continue;
                    };
                    file_write_tool_use_ids.insert(
                        tool_use_id.to_string(),
                        (expand_path(file_path, cwd), content.to_string()),
                    );
                }
                FILE_EDIT_TOOL_NAME => {
                    let Some(file_path) = non_empty_input_string(input, "file_path") else {
                        continue;
                    };
                    file_edit_tool_use_ids
                        .insert(tool_use_id.to_string(), expand_path(file_path, cwd));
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
                                .trim()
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

fn has_non_null_key(input: &Value, key: &str) -> bool {
    input.get(key).is_some_and(|value| !value.is_null())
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

fn strip_line_number_prefix(line: &str) -> &str {
    let trimmed = line.trim_start();
    let digit_end = trimmed
        .char_indices()
        .take_while(|(_, ch)| ch.is_ascii_digit())
        .map(|(idx, ch)| idx + ch.len_utf8())
        .last()
        .unwrap_or(0);
    if digit_end == 0 {
        return line;
    }
    let after_digits = &trimmed[digit_end..];
    let Some(separator) = after_digits.chars().next() else {
        return line;
    };
    if separator == '\t' || separator == '\u{2192}' {
        &after_digits[separator.len_utf8()..]
    } else {
        line
    }
}

fn extract_cli_name(command: Option<&str>) -> Option<String> {
    let tokens = command?.trim().split_whitespace();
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

fn expand_path(path: &str, cwd: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return normalize_path_string(PathBuf::from(cwd));
    }
    if trimmed == "~" {
        return crate::utils::node_os::homedir()
            .to_string_lossy()
            .into_owned();
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return normalize_path_string(crate::utils::node_os::homedir().join(rest));
    }

    let candidate = Path::new(trimmed);
    if candidate.is_absolute() {
        normalize_path_string(candidate.to_path_buf())
    } else {
        normalize_path_string(Path::new(cwd).join(candidate))
    }
}

fn normalize_path_string(path: PathBuf) -> String {
    path.components().collect::<PathBuf>().display().to_string()
}

/// Maps to: CC `utils/queryHelpers.ts:101-221` `normalizeMessage`, the SDK
/// messages one message becomes. An assistant or user message is split one
/// block per message (`normalizeMessages([message])`: a message of several
/// blocks derives each block's uuid, `messages.ts:741-777`), and an
/// assistant split that `isNotEmptyMessage` rejects is left out. Progress is
/// QE-4e's; anything else yields nothing.
pub(crate) fn normalize_message(message: &crate::types::message::Message) -> Vec<Value> {
    use crate::types::message::{Message, RenderableMessageKind};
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
        AssistantContent::Text(text) => Some(serde_json::json!({"type":"text","text":text})),
        AssistantContent::Thinking { text, signature } => Some(serde_json::json!({
            "type":"thinking", "thinking":text, "signature":signature
        })),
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
        AssistantContent::MessageIdentity(_) => None,
    }
}

/// A user content block as the API shapes it.
pub(crate) fn user_content_value(content: &crate::types::message::UserContent) -> Value {
    use crate::types::message::UserContent;
    match content {
        UserContent::Text(text) | UserContent::MetaText(text) => {
            serde_json::json!({"type":"text","text":text})
        }
        UserContent::RawImage { block, .. } => block.clone(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
                AssistantContent::Text("Alpha.".to_string()),
                AssistantContent::Text("Beta.".to_string()),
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
            vec![AssistantContent::Text("Alone.".to_string())],
        ));
        assert_eq!(single.len(), 1);
        assert_eq!(single[0]["uuid"], uuid);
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
                    vec![AssistantContent::Text(text.to_string())]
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
                    vec![AssistantContent::Text("   ".to_string()), identity(error)]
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
                AssistantContent::Text("Alpha.".to_string()),
                AssistantContent::Text("Beta.".to_string()),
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
                UserContent::Text("Use tabs.".to_string()),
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
                UserContent::Text("one".to_string()),
                UserContent::Text("two".to_string()),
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
    fn extract_read_files_skips_ranged_reads_and_unchanged_stub() {
        let messages = vec![
            json!({
                "type": "assistant",
                "message": {"content": [
                    {"type": "tool_use", "id": "range", "name": "Read", "input": {"file_path": "a.rs", "offset": 1}},
                    {"type": "tool_use", "id": "stub", "name": "Read", "input": {"file_path": "b.rs"}}
                ]}
            }),
            json!({
                "type": "user",
                "timestamp": "2026-06-13T13:40:30.000Z",
                "message": {"content": [
                    {"type": "tool_result", "tool_use_id": "range", "content": "1→ignored"},
                    {"type": "tool_result", "tool_use_id": "stub", "content": FILE_UNCHANGED_STUB}
                ]}
            }),
        ];

        assert!(
            extract_read_files_from_messages(
                &messages,
                "/repo",
                crate::utils::file_state_cache::READ_FILE_STATE_CACHE_SIZE,
            )
            .is_empty()
        );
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

    #[test]
    fn extract_bash_tools_skips_env_assignments_and_sudo_like_official() {
        let messages = vec![json!({
            "type": "assistant",
            "message": {"content": [
                {"type": "tool_use", "id": "bash-1", "name": "Bash", "input": {"command": "FOO=bar sudo git status"}},
                {"type": "tool_use", "id": "bash-2", "name": "Bash", "input": {"command": "AWS_PROFILE=dev aws s3 ls"}},
                {"type": "tool_use", "id": "bash-3", "name": "Bash", "input": {"command": "git diff"}}
            ]}
        })];

        assert_eq!(
            extract_bash_tools_from_messages(&messages),
            vec!["git".to_string(), "aws".to_string()]
        );
    }
}
