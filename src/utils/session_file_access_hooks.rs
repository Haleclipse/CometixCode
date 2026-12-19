//! Session file access analytics hooks.
//! Tracks access to session memory and transcript files via Read, Grep, Glob tools.
//! Also tracks memdir file access via Read, Grep, Glob, Edit, and Write tools.
//!
//! Maps to: CC `utils/sessionFileAccessHooks.ts`.

use std::path::Path;

use serde_json::{Value, json};

use crate::schemas::hooks::{HookCallback, RegisteredHook, RegisteredHookMatcher};
use crate::tools::file_edit_tool::constants::FILE_EDIT_TOOL_NAME;
use crate::tools::file_read_tool::prompt::FILE_READ_TOOL_NAME;
use crate::tools::file_write_tool::prompt::FILE_WRITE_TOOL_NAME;
use crate::tools::glob_tool::prompt::GLOB_TOOL_NAME;
use crate::tools::grep_tool::prompt::GREP_TOOL_NAME;
use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
use crate::utils::memory_file_detection::{
    SessionFileType, detect_session_file_type, detect_session_pattern_type, is_auto_mem_file,
};

/// A string field of a tool input that passed the tool's input schema.
fn parsed_string_field(
    schema: &crate::utils::zod::Schema,
    tool_input: &Value,
    field: &str,
) -> Option<Option<String>> {
    let parsed = crate::utils::zod::safe_parse(schema, tool_input).ok()?;
    Some(
        parsed
            .get(field)
            .and_then(Value::as_str)
            .map(str::to_string),
    )
}

/// Maps to: CC `sessionFileAccessHooks.ts:47-67` `getFilePathFromInput`.
/// Extract the file path from a tool input for memdir detection.
/// Covers Read (file_path), Edit (file_path), and Write (file_path).
fn get_file_path_from_input(tool_name: &str, tool_input: &Value) -> Option<String> {
    let schema = match tool_name {
        FILE_READ_TOOL_NAME => crate::tools::file_read_tool::input_schema(),
        FILE_EDIT_TOOL_NAME => crate::tools::file_edit_tool::input_schema(),
        FILE_WRITE_TOOL_NAME => crate::tools::file_write_tool::input_schema(),
        _ => return None,
    };
    parsed_string_field(schema, tool_input, "file_path").flatten()
}

/// Maps to: CC `sessionFileAccessHooks.ts:73-114` `getSessionFileTypeFromInput`.
/// Extract file type from tool input.
/// Returns the detected session file type or null.
fn get_session_file_type_from_input(
    tool_name: &str,
    tool_input: &Value,
) -> Option<SessionFileType> {
    match tool_name {
        FILE_READ_TOOL_NAME => {
            let file_path = parsed_string_field(
                crate::tools::file_read_tool::input_schema(),
                tool_input,
                "file_path",
            )??;
            detect_session_file_type(&file_path)
        }
        GREP_TOOL_NAME => {
            let parsed =
                crate::utils::zod::safe_parse(crate::tools::grep_tool::input_schema(), tool_input)
                    .ok()?;
            // Check path if provided
            if let Some(path) = truthy_str(&parsed, "path")
                && let Some(path_type) = detect_session_file_type(path)
            {
                return Some(path_type);
            }
            // Check glob pattern
            if let Some(glob) = truthy_str(&parsed, "glob")
                && let Some(glob_type) = detect_session_pattern_type(glob)
            {
                return Some(glob_type);
            }
            None
        }
        GLOB_TOOL_NAME => {
            let parsed =
                crate::utils::zod::safe_parse(crate::tools::glob_tool::input_schema(), tool_input)
                    .ok()?;
            // Check path if provided
            if let Some(path) = truthy_str(&parsed, "path")
                && let Some(path_type) = detect_session_file_type(path)
            {
                return Some(path_type);
            }
            // Check pattern
            let pattern = parsed.get("pattern").and_then(Value::as_str)?;
            detect_session_pattern_type(pattern)
        }
        _ => None,
    }
}

/// `if (parsed.data.<field>)`: a present, non-empty string.
fn truthy_str<'a>(parsed: &'a Value, field: &str) -> Option<&'a str> {
    parsed
        .get(field)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// Maps to: CC `sessionFileAccessHooks.ts:116-141` `isMemoryFileAccess`.
/// Check if a tool use constitutes a memory file access.
/// Detects session memory (via Read/Grep/Glob) and memdir access (via Read/Edit/Write).
/// Uses the same conditions as the PostToolUse session file access hooks.
pub fn is_memory_file_access(tool_name: &str, tool_input: &Value) -> bool {
    if get_session_file_type_from_input(tool_name, tool_input)
        == Some(SessionFileType::SessionMemory)
    {
        return true;
    }

    let file_path = get_file_path_from_input(tool_name, tool_input);
    if let Some(file_path) = file_path.as_deref().filter(|path| !path.is_empty()) {
        let file_path = Path::new(file_path);
        if is_auto_mem_file(file_path)
            || (feature_enabled(FeatureFlag::TeamMem)
                && crate::memdir::team_mem_paths::is_team_mem_file(file_path))
        {
            return true;
        }
    }

    false
}

/// Maps to: CC `sessionFileAccessHooks.ts:143-228` `handleSessionFileAccess`.
/// PostToolUse callback to log session file access events.
fn handle_session_file_access(input: &Value) -> Value {
    if input.get("hook_event_name").and_then(Value::as_str) != Some("PostToolUse") {
        return json!({});
    }
    let tool_name = input
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let tool_input = input.get("tool_input").unwrap_or(&Value::Null);

    let file_type = get_session_file_type_from_input(tool_name, tool_input);

    let subagent_name = crate::utils::agent_context::get_subagent_log_name();
    let subagent_props = |mut props: Value| {
        if let Some(subagent_name) = subagent_name.as_deref() {
            props["subagent_name"] = json!(subagent_name);
        }
        props
    };

    match file_type {
        Some(SessionFileType::SessionMemory) => crate::services::analytics::log_event(
            "tengu_session_memory_accessed",
            subagent_props(json!({})),
        ),
        Some(SessionFileType::SessionTranscript) => crate::services::analytics::log_event(
            "tengu_transcript_accessed",
            subagent_props(json!({})),
        ),
        None => {}
    }

    // Memdir access tracking
    let file_path = get_file_path_from_input(tool_name, tool_input).filter(|path| !path.is_empty());
    if let Some(file_path) = file_path.as_deref()
        && is_auto_mem_file(Path::new(file_path))
    {
        crate::services::analytics::log_event(
            "tengu_memdir_accessed",
            subagent_props(json!({ "tool": tool_name })),
        );

        match tool_name {
            FILE_READ_TOOL_NAME => crate::services::analytics::log_event(
                "tengu_memdir_file_read",
                subagent_props(json!({})),
            ),
            FILE_EDIT_TOOL_NAME => crate::services::analytics::log_event(
                "tengu_memdir_file_edit",
                subagent_props(json!({})),
            ),
            FILE_WRITE_TOOL_NAME => crate::services::analytics::log_event(
                "tengu_memdir_file_write",
                subagent_props(json!({})),
            ),
            _ => {}
        }
    }

    // Team memory access tracking
    if feature_enabled(FeatureFlag::TeamMem)
        && let Some(file_path) = file_path.as_deref()
        && crate::memdir::team_mem_paths::is_team_mem_file(Path::new(file_path))
    {
        crate::services::analytics::log_event(
            "tengu_team_mem_accessed",
            subagent_props(json!({ "tool": tool_name })),
        );

        match tool_name {
            FILE_READ_TOOL_NAME => crate::services::analytics::log_event(
                "tengu_team_mem_file_read",
                subagent_props(json!({})),
            ),
            FILE_EDIT_TOOL_NAME => {
                crate::services::analytics::log_event(
                    "tengu_team_mem_file_edit",
                    subagent_props(json!({})),
                );
                // CC: teamMemWatcher?.notifyTeamMemoryWrite() — joins with the
                // teamMemorySync watcher, which starts only once team memory
                // is enabled (GrowthBook, frozen off); until then CC's call
                // returns on its missing sync state.
            }
            FILE_WRITE_TOOL_NAME => {
                crate::services::analytics::log_event(
                    "tengu_team_mem_file_write",
                    subagent_props(json!({})),
                );
                // CC: teamMemWatcher?.notifyTeamMemoryWrite() — as above.
            }
            _ => {}
        }
    }

    // CC `:212-225`: memoryShapeTelemetry.logMemoryWriteShape(...) behind
    // feature('MEMORY_SHAPE_TELEMETRY'), a dev-only build feature
    // (`scripts/build.ts:128`), off in the official build.

    json!({})
}

/// Maps to: CC `sessionFileAccessHooks.ts:230-250`
/// `registerSessionFileAccessHooks`.
/// Register session file access tracking hooks.
/// Called during CLI initialization.
pub fn register_session_file_access_hooks() {
    let hook = RegisteredHook::Callback(HookCallback {
        callback: std::sync::Arc::new(|input, _tool_use_id| {
            Box::pin(async move { handle_session_file_access(&input) })
        }),
        timeout: Some(1), // Very short timeout - just logging
        internal: true,
    });

    let matchers = [
        FILE_READ_TOOL_NAME,
        GREP_TOOL_NAME,
        GLOB_TOOL_NAME,
        FILE_EDIT_TOOL_NAME,
        FILE_WRITE_TOOL_NAME,
    ]
    .into_iter()
    .map(|matcher| RegisteredHookMatcher {
        matcher: Some(matcher.to_string()),
        hooks: vec![hook.clone()],
        plugin_root: None,
        plugin_name: None,
        plugin_id: None,
    })
    .collect();
    crate::bootstrap::state::register_hook_callbacks(std::collections::HashMap::from([(
        "PostToolUse".to_string(),
        matchers,
    )]));
}
