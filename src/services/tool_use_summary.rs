//! Tool-use summary generator.
//! Maps to official `services/toolUseSummary/toolUseSummaryGenerator.ts`.
//!
//! The summary is an SDK/mobile progress message generated after a tool batch
//! completes. It is deliberately non-critical: failures are swallowed and the
//! main Query Agent Turn continues unchanged, matching Claude Code.

use crate::services::api::claude::{self, Options, SystemPrompt};
use crate::utils::string_utils::JsTrim;
use serde_json::Value;

const TOOL_USE_SUMMARY_SYSTEM_PROMPT: &str = "Write a short summary label describing what these tool calls accomplished. It appears as a single-line row in a mobile app and truncates around 30 characters, so think git-commit-subject, not sentence.\n\nKeep the verb in past tense and the most distinctive noun. Drop articles, connectors, and long location context first.\n\nExamples:\n- Searched in auth/\n- Fixed NPE in UserService\n- Created signup endpoint\n- Read config.json\n- Ran failing tests";

#[derive(Debug, Clone, PartialEq)]
pub struct ToolInfo {
    pub name: String,
    pub input: Value,
    pub output: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct GenerateToolUseSummaryParams {
    pub tools: Vec<ToolInfo>,
    /// CC `signal`: the turn's abort signal, handed to `queryHaiku` so an
    /// abort cancels the request.
    pub signal: anthropic_sdk::AbortSignal,
    pub is_non_interactive_session: bool,
    pub last_assistant_text: Option<String>,
}

/// Maps to: CC `services/toolUseSummary/toolUseSummaryGenerator.ts`
/// `generateToolUseSummary(...)`.
///
/// Returns `None` on any failure. Tool-use summaries must never fail the main
/// query turn; official Claude Code catches, logs, and returns `null`.
pub async fn generate_tool_use_summary(params: GenerateToolUseSummaryParams) -> Option<String> {
    if params.tools.is_empty() {
        return None;
    }

    let user_prompt =
        build_tool_use_summary_user_prompt(&params.tools, params.last_assistant_text.as_deref());
    let system_prompt: SystemPrompt = vec![TOOL_USE_SUMMARY_SYSTEM_PROMPT.to_string()];
    let mut options = Options::new(
        crate::utils::model::model::get_small_fast_model(),
        "tool_use_summary_generation".to_string(),
    );
    options.query_source = "tool_use_summary_generation".to_string();
    options.enable_prompt_caching = Some(true);
    options.agents = Vec::new();
    options.is_non_interactive_session = params.is_non_interactive_session;
    options.has_append_system_prompt = false;
    options.mcp_tools = Vec::new();
    options.abort_signal = Some(params.signal);

    let response = match claude::query_haiku(&system_prompt, &user_prompt, None, &options).await {
        Ok(response) => response,
        Err(error) => {
            // Log but don't fail - summaries are non-critical
            // (`toolUseSummaryGenerator.ts:93-98`).
            crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            return None;
        }
    };
    let summary = response
        .content
        .into_iter()
        .filter_map(|content| match content {
            crate::types::message::AssistantContent::Text(text) => Some(text.text),
            _ => None,
        })
        .collect::<String>()
        .js_trim()
        .to_string();

    if summary.is_empty() {
        None
    } else {
        Some(summary)
    }
}

fn build_tool_use_summary_user_prompt(
    tools: &[ToolInfo],
    last_assistant_text: Option<&str>,
) -> String {
    // Maps to CC `generateToolUseSummary(...)` prompt assembly: compact JSON
    // input/output snippets, optional last assistant text as user intent, then
    // a trailing `Label:` completion cue.
    let tool_summaries = tools
        .iter()
        .map(|tool| {
            let input = truncate_json(&tool.input, 300);
            let output = tool
                .output
                .as_ref()
                .map(|value| truncate_json(value, 300))
                .unwrap_or_else(|| "null".to_string());
            format!("Tool: {}\nInput: {}\nOutput: {}", tool.name, input, output)
        })
        .collect::<Vec<_>>()
        .join("\n\n");

    let context_prefix = last_assistant_text
        .filter(|text| !text.is_empty())
        .map(|text| {
            // `lastAssistantText.slice(0, 200)`: UTF-16 code units.
            let truncated = utf16_prefix(text, 200);
            format!("User's intent (from assistant's last message): {truncated}\n\n")
        })
        .unwrap_or_default();

    format!("{context_prefix}Tools completed:\n\n{tool_summaries}\n\nLabel:")
}

/// JS `str.slice(0, length)`: the first `length` UTF-16 code units.
fn utf16_prefix(text: &str, length: usize) -> String {
    String::from_utf16_lossy(&text.encode_utf16().take(length).collect::<Vec<_>>())
}

fn truncate_json(value: &Value, max_length: usize) -> String {
    // Maps to CC local `truncateJson(...)` (`toolUseSummaryGenerator.ts:105-115`):
    // `jsonStringify(value)`, measured and cut in UTF-16 code units.
    let serialized = crate::utils::slow_operations::json_stringify(value, 0);
    if serialized.encode_utf16().count() <= max_length {
        return serialized;
    }
    format!(
        "{}...",
        utf16_prefix(&serialized, max_length.saturating_sub(3))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_tool_use_summary_prompt_matches_official_shape() {
        let prompt = build_tool_use_summary_user_prompt(
            &[ToolInfo {
                name: "Read".to_string(),
                input: serde_json::json!({ "file_path": "Cargo.toml" }),
                output: Some(serde_json::json!("contents")),
            }],
            Some("I will inspect the manifest before answering."),
        );

        assert!(prompt.starts_with(
            "User's intent (from assistant's last message): I will inspect the manifest"
        ));
        assert!(prompt.contains("Tools completed:\n\nTool: Read"));
        assert!(prompt.contains("Input: {\"file_path\":\"Cargo.toml\"}"));
        assert!(prompt.contains("Output: \"contents\""));
        assert!(prompt.ends_with("\n\nLabel:"));
    }

    #[test]
    fn truncate_json_keeps_official_ellipsis_budget() {
        let value = serde_json::json!("abcdefghijklmnopqrstuvwxyz");
        assert_eq!(truncate_json(&value, 10), "\"abcdef...");
    }

    /// JS `length` and `slice` count UTF-16 code units: an astral character
    /// is two, so `"😀😀😀😀"` is 10 units with its quotes, and a budget of 8
    /// keeps 5 of them.
    #[test]
    fn truncation_counts_utf16_code_units_like_official() {
        let value = serde_json::json!("😀😀😀😀");
        assert_eq!(truncate_json(&value, 10), "\"😀😀😀😀\"");
        assert_eq!(truncate_json(&value, 8), "\"😀😀...");
        let prompt = build_tool_use_summary_user_prompt(
            &[ToolInfo {
                name: "Read".to_string(),
                input: serde_json::json!({}),
                output: None,
            }],
            Some(&"😀".repeat(150)),
        );
        assert!(prompt.starts_with(&format!(
            "User's intent (from assistant's last message): {}\n\n",
            "😀".repeat(100)
        )));
    }
}
