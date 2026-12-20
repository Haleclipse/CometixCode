//! Maps to: CC `tools/MCPTool/UI.tsx` (complete file).
//!
//! `feature('MCP_RICH_OUTPUT')` is off in the production build (SrcRef
//! `scripts/build.ts:60`): there an input value is never shortened (`:58`)
//! and a result goes through a plain `OutputLine` (`:167-171`, `:189-193`).
//! The rich path (`MCPTextOutput`, `:217-256`) runs only under the feature.

use crate::components::messages::user_tool_result_message::utils::{
    ToolRenderLine, ToolRenderOptions, ToolRenderSegment, ToolRenderTone,
};
use crate::components::shell::output_line::linkify_urls_in_text;
use crate::constants::figures::figures;
use crate::utils::hyperlink::create_hyperlink;
use crate::utils::zod::{js_string, js_to_boolean};
use regex::Regex;
use serde_json::Value;
use std::sync::OnceLock;
use unicode_width::UnicodeWidthStr;

const MCP_OUTPUT_WARNING_THRESHOLD_TOKENS: usize = 10_000;
const MAX_INPUT_VALUE_CHARS: usize = 80;
const MAX_FLAT_JSON_KEYS: usize = 12;
const MAX_FLAT_JSON_CHARS: usize = 5_000;
const MAX_JSON_PARSE_CHARS: usize = 200_000;
const UNWRAP_MIN_STRING_LEN: usize = 200;

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

/// `feature('MCP_RICH_OUTPUT')`.
fn is_mcp_rich_output() -> bool {
    crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::McpRichOutput,
    )
}

/// CC `:167-171`, `:189-193`: `MCPTextOutput` under the feature, else a plain
/// `OutputLine` (no URL linkifying).
fn content_lines(content: &str, options: &ToolRenderOptions) -> Vec<ToolRenderLine> {
    if is_mcp_rich_output() {
        mcp_text_output(content, options)
    } else {
        output_line(content, options, false)
    }
}

/// Maps to: the property order `Object.entries` yields (ES `OrdinaryOwnPropertyKeys`)
/// at CC `UI.tsx:54` and `:279` — integer-index keys first in ascending numeric
/// order, then the remaining string keys in insertion order. `serde_json`'s
/// `preserve_order` map keeps pure insertion order, so `{"b":1,"2":2,"1":3}`
/// would otherwise render its rows in a different order than CC.
fn js_object_entries(object: &serde_json::Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut indices: Vec<(u32, &String, &Value)> = Vec::new();
    let mut names: Vec<(&String, &Value)> = Vec::new();
    for (key, value) in object {
        match array_index_key(key) {
            Some(index) => indices.push((index, key, value)),
            None => names.push((key, value)),
        }
    }
    indices.sort_by_key(|(index, _, _)| *index);
    indices
        .into_iter()
        .map(|(_, key, value)| (key, value))
        .chain(names)
        .collect()
}

/// An ES "array index": a canonical numeric string below `2^32 - 1`. `"01"`,
/// `"1.5"`, `"-1"` and `"4294967295"` stay ordinary string keys.
fn array_index_key(key: &str) -> Option<u32> {
    if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if key.len() > 1 && key.starts_with('0') {
        return None;
    }
    key.parse::<u32>().ok().filter(|index| *index != u32::MAX)
}

fn take_utf16(value: &str, max_units: usize) -> String {
    let mut units = 0usize;
    value
        .chars()
        .take_while(|character| {
            let width = character.len_utf16();
            if units + width > max_units {
                return false;
            }
            units += width;
            true
        })
        .collect()
}

/// Maps to: CC `tools/MCPTool/UI.tsx:47-67` `renderToolUseMessage`.
pub fn render_tool_use_message(input: &Value, verbose: bool) -> Option<String> {
    let input = input.as_object()?;
    if input.is_empty() {
        return Some(String::new());
    }
    Some(
        js_object_entries(input)
            .into_iter()
            .map(|(key, value)| {
                // CC `:56` `jsonStringify(value)`: JS number and key order.
                let mut rendered = crate::utils::slow_operations::json_stringify(value, 0);
                if is_mcp_rich_output() && !verbose && utf16_len(&rendered) > MAX_INPUT_VALUE_CHARS
                {
                    rendered = format!(
                        "{}…",
                        take_utf16(&rendered, MAX_INPUT_VALUE_CHARS).trim_end()
                    );
                }
                format!("{key}: {rendered}")
            })
            .collect::<Vec<_>>()
            .join(", "),
    )
}

/// Maps to: CC `tools/MCPTool/UI.tsx:115-207` `renderToolResultMessage`, the
/// element form the transcript row mounts: the Slack compact row, then the
/// large-response warning and the content, each its own `MessageResponse` —
/// an array's blocks one per block. [`render_tool_result_message`] is the
/// line form for the text consumers. The `dimColor` and `warning` rows read
/// the palette from context, which `theme` stands in for.
pub(crate) fn render_tool_result_message_element(
    output: &Value,
    input: Option<&Value>,
    verbose: bool,
    theme: &crate::utils::theme::Theme,
) -> iocraft::AnyElement<'static> {
    use crate::components::message_response::MessageResponse;
    use iocraft::prelude::*;
    // CC `:122-134`.
    if !verbose && let Some((channel, url)) = try_slack_send_compact(output, input) {
        return element! {
            MessageResponse(height: Some(1u32)) {
                Ansi(content: format!("Sent a message to {}", create_hyperlink(&url, Some(&channel))))
            }
        }
        .into_any();
    }

    // CC `:136-140`.
    let estimated_tokens = crate::utils::mcp_validation::get_content_size_estimate(output);
    let warning_message = (estimated_tokens > MCP_OUTPUT_WARNING_THRESHOLD_TOKENS).then(|| {
        format!(
            "{} Large MCP response (~{} tokens), this can fill up context quickly",
            figures().warning,
            crate::utils::format::format_number(estimated_tokens as u64)
        )
    });

    // CC `:142-194`.
    let content_element = match output {
        Value::Array(items) => {
            let blocks = items
                .iter()
                .map(|item| {
                    if item.get("type").and_then(Value::as_str) == Some("image") {
                        return element! {
                            View(justify_content: JustifyContent::SPACE_BETWEEN, overflow_x: Overflow::Hidden, width: 100pct) {
                                MessageResponse(height: Some(1u32)) {
                                    Text(content: "[Image]")
                                }
                            }
                        }
                        .into_any();
                    }
                    // CC `:160-166`: `String(item.text)` once the `!== null`
                    // and `!== undefined` guards pass, otherwise `''`.
                    let text = if item.get("type").and_then(Value::as_str) == Some("text") {
                        item.get("text")
                            .filter(|text| !text.is_null())
                            .map(js_string)
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    text_output_element(text, verbose)
                })
                .collect::<Vec<_>>();
            element! {
                View(flex_direction: FlexDirection::Column, width: 100pct) {
                    #(blocks)
                }
            }
            .into_any()
        }
        // CC `:180` `else if (!mcpOutput)`: JS truthiness.
        value if !js_to_boolean(value) => element! {
            View(justify_content: JustifyContent::SPACE_BETWEEN, overflow_x: Overflow::Hidden, width: 100pct) {
                MessageResponse(height: Some(1u32)) {
                    Text(content: "(No content)", color: theme.inactive)
                }
            }
        }
        .into_any(),
        Value::String(content) => text_output_element(content.clone(), verbose),
        other => text_output_element(js_string(other), verbose),
    };

    // CC `:196-206`.
    match warning_message {
        Some(warning) => element! {
            View(flex_direction: FlexDirection::Column) {
                MessageResponse(height: Some(1u32)) {
                    Text(content: warning, color: theme.warning)
                }
                #(Some(content_element))
            }
        }
        .into_any(),
        None => content_element,
    }
}

/// CC `:167-171`, `:189-193`: `MCPTextOutput` under the feature, else a plain
/// `OutputLine` (no URL linkifying).
fn text_output_element(content: String, verbose: bool) -> iocraft::AnyElement<'static> {
    use crate::components::shell::output_line::OutputLine;
    use iocraft::prelude::*;
    if is_mcp_rich_output() {
        element! { MCPTextOutput(content: content, verbose: verbose) }.into_any()
    } else {
        element! { OutputLine(content: content, verbose: verbose) }.into_any()
    }
}

#[derive(Default, iocraft::Props)]
pub(crate) struct MCPTextOutputProps {
    pub content: String,
    pub verbose: bool,
}

/// Maps to: CC `tools/MCPTool/UI.tsx:209-256` `MCPTextOutput`: an unwrapped
/// text payload under its extras line, a flat object as aligned `key: value`
/// rows (the key `dimColor`, the value through `<Ansi>`), each inside one
/// `MessageResponse`; anything else through a linkifying `OutputLine`.
#[iocraft::component]
pub(crate) fn MCPTextOutput(
    props: &MCPTextOutputProps,
    hooks: iocraft::Hooks,
) -> impl Into<iocraft::AnyElement<'static>> {
    use crate::components::design_system::color::{ColorType, color};
    use crate::components::message_response::MessageResponse;
    use crate::components::shell::output_line::OutputLine;
    use iocraft::prelude::*;
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let verbose = props.verbose;
    // CC `:224-237`.
    if let Some(unwrapped) = try_unwrap_text_payload(&props.content) {
        let extras = (!unwrapped.extras.is_empty()).then(|| {
            unwrapped
                .extras
                .iter()
                .map(|(key, value)| format!("{key}: {value}"))
                .collect::<Vec<_>>()
                .join(" · ")
        });
        return element! {
            MessageResponse {
                View(flex_direction: FlexDirection::Column) {
                    // CC's `<Text dimColor>` parses SGR in the values;
                    // iocraft's `Text` strips it, so escaped extras mount
                    // `Ansi`.
                    #(extras.map(|extras| {
                        if crate::components::messages::user_tool_result_message::contains_ansi_escape(&extras) {
                            element! { Ansi(content: extras, color: Some(theme.inactive)) }.into_any()
                        } else {
                            element! { Text(content: extras, color: theme.inactive) }.into_any()
                        }
                    }))
                    OutputLine(content: unwrapped.body, verbose: verbose, linkify_urls: true)
                }
            }
        }
        .into_any();
    }
    // CC `:238-254`. `:241` takes the max with `stringWidth(k)` (display
    // columns) but `:247` pads with `key.padEnd(maxKeyWidth)` (UTF-16 code
    // units); replicated as CC ships it.
    if let Some(flat) = try_flatten_json(&props.content) {
        let max_key_width = flat
            .iter()
            .map(|(key, _)| UnicodeWidthStr::width(key.as_str()))
            .max()
            .unwrap_or(0);
        let dim = color(Some(theme.inactive), ColorType::Foreground);
        let rows = flat
            .into_iter()
            .map(|(key, value)| {
                let padding = max_key_width.saturating_sub(utf16_len(&key));
                let padded_key = format!("{}{}", key, " ".repeat(padding));
                let row = format!(
                    "{}{}",
                    dim(&format!("{padded_key}: ")),
                    linkify_urls_in_text(&value)
                );
                element! { Ansi(content: row) }
            })
            .collect::<Vec<_>>();
        return element! {
            MessageResponse {
                View(flex_direction: FlexDirection::Column) {
                    #(rows)
                }
            }
        }
        .into_any();
    }
    // CC `:255`.
    element! { OutputLine(content: props.content.clone(), verbose: verbose, linkify_urls: true) }
        .into_any()
}

/// Maps to: CC `tools/MCPTool/UI.tsx:115-207` `renderToolResultMessage`, as
/// lines for the text consumers.
/// L1 (`React/Ink -> iocraft`): React nodes are projected to ordered render
/// lines while preserving output variants, warning order, and compact branches.
pub fn render_tool_result_message(
    output: &Value,
    input: Option<&Value>,
    options: ToolRenderOptions,
) -> Vec<ToolRenderLine> {
    if !options.verbose {
        if let Some((channel, url)) = try_slack_send_compact(output, input) {
            return vec![ToolRenderLine::new(
                format!(
                    "Sent a message to {}",
                    create_hyperlink(&url, Some(&channel))
                ),
                ToolRenderTone::Normal,
            )];
        }
    }

    let estimated_tokens = crate::utils::mcp_validation::get_content_size_estimate(output);
    let mut lines = Vec::new();
    if estimated_tokens > MCP_OUTPUT_WARNING_THRESHOLD_TOKENS {
        lines.push(ToolRenderLine::new(
            format!(
                "{} Large MCP response (~{} tokens), this can fill up context quickly",
                figures().warning,
                crate::utils::format::format_number(estimated_tokens as u64)
            ),
            ToolRenderTone::Warning,
        ));
    }

    match output {
        Value::Array(items) => {
            for item in items {
                if item.get("type").and_then(Value::as_str) == Some("image") {
                    lines.push(ToolRenderLine::new("[Image]", ToolRenderTone::Normal));
                    continue;
                }
                // CC `:160-166`: `String(item.text)` once the `!== null` and
                // `!== undefined` guards pass, otherwise `''`.
                let text = if item.get("type").and_then(Value::as_str) == Some("text") {
                    item.get("text")
                        .filter(|text| !text.is_null())
                        .map(js_string)
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                lines.extend(content_lines(&text, &options));
            }
        }
        // CC `:180 else if (!mcpOutput)` is JS truthiness, not a null/empty
        // pair: `0`, `false` and `NaN` reach "(No content)" too. They sit
        // outside the declared `string | MCPToolResult` domain, but the Rust
        // carrier is `Value`, so the branch is ported as CC wrote it rather
        // than narrowed to the two members the type admits.
        value if !js_to_boolean(value) => lines.push(ToolRenderLine::new(
            "(No content)",
            ToolRenderTone::Inactive,
        )),
        Value::String(content) => lines.extend(content_lines(content, &options)),
        other => lines.extend(content_lines(&js_string(other), &options)),
    }

    lines
}

/// Maps to: CC `tools/MCPTool/UI.tsx:217-256` `MCPTextOutput`.
fn mcp_text_output(content: &str, options: &ToolRenderOptions) -> Vec<ToolRenderLine> {
    if let Some(unwrapped) = try_unwrap_text_payload(content) {
        let mut lines = Vec::new();
        if !unwrapped.extras.is_empty() {
            lines.push(ToolRenderLine::new(
                unwrapped
                    .extras
                    .iter()
                    .map(|(key, value)| format!("{key}: {value}"))
                    .collect::<Vec<_>>()
                    .join(" · "),
                ToolRenderTone::Inactive,
            ));
        }
        lines.extend(output_line(&unwrapped.body, options, true));
        return lines;
    }

    if let Some(flat) = try_flatten_json(content) {
        // CC `:241` takes the max with `stringWidth(k)` (display columns) but
        // `:247` pads with `key.padEnd(maxKeyWidth)` (UTF-16 code units). The
        // two metrics only agree for narrow-BMP keys; a CJK key over-pads by
        // its width surplus. Replicated, not corrected: this is what CC ships,
        // and MCP servers key their JSON in ASCII in practice.
        let max_key_width = flat
            .iter()
            .map(|(key, _)| UnicodeWidthStr::width(key.as_str()))
            .max()
            .unwrap_or(0);
        return flat
            .into_iter()
            .map(|(key, value)| {
                let padding = max_key_width.saturating_sub(utf16_len(&key));
                let padded_key = format!("{}{}", key, " ".repeat(padding));
                let value = linkify_urls_in_text(&value);
                ToolRenderLine::new(format!("{padded_key}: {value}"), ToolRenderTone::Normal)
                    .with_segments(vec![
                        ToolRenderSegment::new(format!("{padded_key}: ")).with_dim_color(true),
                        ToolRenderSegment::new(value),
                    ])
            })
            .collect();
    }

    output_line(content, options, true)
}

/// L1 (`React/Ink -> iocraft`) line projection of the shared
/// `components/shell/OutputLine.tsx#OutputLine` child used by MCP UI.
/// `MCPTextOutput` passes `linkifyUrls` (CC `:234`, `:255`); the plain
/// `OutputLine` of the production build (`:170`, `:192`) does not.
///
/// CC `OutputLine.tsx:74-85` order: format → linkify → truncate →
/// `stripUnderlineAnsi`, with the strip on BOTH branches (`:80`, `:82-84`).
/// It is the leak defense documented at `:98-104`, and MCP servers are exactly
/// the untrusted ANSI source it hardens against.
fn output_line(
    content: &str,
    options: &ToolRenderOptions,
    linkify_urls: bool,
) -> Vec<ToolRenderLine> {
    let formatted = crate::components::shell::output_line::try_json_format_content_public(content);
    let formatted = if linkify_urls {
        linkify_urls_in_text(&formatted)
    } else {
        formatted
    };
    if options.verbose {
        return vec![ToolRenderLine::new(
            crate::tools::bash_tool::ui::strip_underline_ansi(&formatted),
            ToolRenderTone::Normal,
        )];
    }

    let truncated = crate::tools::bash_tool::ui::render_truncated_content(
        &formatted,
        options.terminal_width,
        options.in_virtual_list,
    );
    // CC's `OutputLine` always renders its `MessageResponse`, even when the
    // formatted content is empty (`:89-95`) — whitespace-only MCP content
    // still costs one blank row. The dimmed fold line rides in the same
    // `<Ansi>` block.
    vec![ToolRenderLine::new(
        crate::tools::bash_tool::ui::strip_underline_ansi(&truncated),
        ToolRenderTone::Normal,
    )]
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnwrappedTextPayload {
    pub body: String,
    pub extras: Vec<(String, String)>,
}

/// Maps to: CC `tools/MCPTool/UI.tsx:262-283` `parseJsonEntries`.
fn parse_json_entries(
    content: &str,
    max_chars: usize,
    max_keys: usize,
) -> Option<Vec<(String, Value)>> {
    let trimmed = content.trim();
    if trimmed.is_empty() || utf16_len(trimmed) > max_chars || !trimmed.starts_with('{') {
        return None;
    }
    let parsed: Value = serde_json::from_str(trimmed).ok()?;
    let object = parsed.as_object()?;
    if object.is_empty() || object.len() > max_keys {
        return None;
    }
    Some(
        js_object_entries(object)
            .into_iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    )
}

/// Maps to: CC `tools/MCPTool/UI.tsx:291-315` `tryFlattenJson`.
pub fn try_flatten_json(content: &str) -> Option<Vec<(String, String)>> {
    let entries = parse_json_entries(content, MAX_FLAT_JSON_CHARS, MAX_FLAT_JSON_KEYS)?;
    let mut result = Vec::new();
    for (key, value) in entries {
        let rendered = match value {
            Value::String(text) => text,
            // CC `:301-306`: `String(value)` for null/number/boolean — the
            // number path is `Number::toString`, so `1` not serde's `1.0`.
            Value::Null | Value::Bool(_) | Value::Number(_) => js_string(&value),
            Value::Object(_) | Value::Array(_) => {
                // CC `:308` `jsonStringify(value)`.
                let compact = crate::utils::slow_operations::json_stringify(&value, 0);
                if utf16_len(&compact) > 120 {
                    return None;
                }
                compact
            }
        };
        result.push((key, rendered));
    }
    Some(result)
}

/// Maps to: CC `tools/MCPTool/UI.tsx:324-359` `tryUnwrapTextPayload`.
pub fn try_unwrap_text_payload(content: &str) -> Option<UnwrappedTextPayload> {
    let entries = parse_json_entries(content, MAX_JSON_PARSE_CHARS, 4)?;
    let mut body = None;
    let mut extras = Vec::new();

    for (key, value) in entries {
        match value {
            Value::String(text) => {
                let trimmed = text.trim_end().to_string();
                let length = utf16_len(&trimmed);
                let is_dominant =
                    length > UNWRAP_MIN_STRING_LEN || (trimmed.contains('\n') && length > 50);
                if is_dominant {
                    if body.is_some() {
                        return None;
                    }
                    body = Some(trimmed);
                    continue;
                }
                if length > 150 {
                    return None;
                }
                extras.push((key, collapse_whitespace(&trimmed)));
            }
            // CC `:348-353`: `String(value)` for null/number/boolean.
            Value::Null | Value::Bool(_) | Value::Number(_) => {
                extras.push((key, js_string(&value)))
            }
            Value::Object(_) | Value::Array(_) => return None,
        }
    }

    Some(UnwrappedTextPayload {
        body: body?,
        extras,
    })
}

fn collapse_whitespace(value: &str) -> String {
    static WHITESPACE: OnceLock<Regex> = OnceLock::new();
    WHITESPACE
        .get_or_init(|| Regex::new(r"\s+").expect("whitespace regex is valid"))
        .replace_all(value, " ")
        .to_string()
}

const SLACK_ARCHIVES_RE: &str = r"^https://[a-z0-9-]+\.slack\.com/archives/([A-Z0-9]+)/p[0-9]+$";

/// Maps to: CC `tools/MCPTool/UI.tsx:372-395` `trySlackSendCompact`.
pub fn try_slack_send_compact(output: &Value, input: Option<&Value>) -> Option<(String, String)> {
    let text = match output {
        Value::Array(blocks) => blocks
            .iter()
            .find(|block| block.get("type").and_then(Value::as_str) == Some("text"))
            .and_then(|block| block.get("text")),
        value => Some(value),
    }?;
    let text = text.as_str()?;
    if !text.contains("\"message_link\"") {
        return None;
    }

    let entries = parse_json_entries(text, 2_000, 6)?;
    let url = entries
        .iter()
        .find_map(|(key, value)| (key == "message_link").then_some(value))?
        .as_str()?;
    let regex = slack_archives_regex();
    let fallback_channel = regex.captures(url)?.get(1)?.as_str();
    let raw_label = input.and_then(|input| {
        input
            .get("channel_id")
            .filter(|value| !value.is_null())
            .or_else(|| input.get("channel").filter(|value| !value.is_null()))
    });
    let raw_label = match raw_label {
        Some(Value::String(label)) if !label.is_empty() => label.as_str(),
        Some(_) => "slack",
        None => fallback_channel,
    };
    let label = if raw_label.starts_with('#') {
        raw_label.to_string()
    } else {
        format!("#{raw_label}")
    };
    Some((label, url.to_string()))
}

fn slack_archives_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| Regex::new(SLACK_ARCHIVES_RE).expect("Slack URL regex is valid"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn options(verbose: bool) -> ToolRenderOptions {
        ToolRenderOptions {
            verbose,
            terminal_width: 200,
            ..ToolRenderOptions::default()
        }
    }

    /// `:57-62` under the feature only: the production build shows an input
    /// value whole, stringified as JS does (`jsonStringify`, `:56`).
    #[test]
    fn the_production_build_shows_mcp_input_values_whole() {
        let value = "x".repeat(100);
        let input = json!({ "query": value });
        assert_eq!(
            render_tool_use_message(&input, false).as_deref(),
            Some(format!("query: \"{value}\"").as_str())
        );
        assert_eq!(
            render_tool_use_message(&json!({ "page": {"b": 1.0, "2": 2} }), false).as_deref(),
            Some(r#"page: {"2":2,"b":1}"#)
        );
    }

    #[test]
    fn mcp_text_block_stringifies_like_official_string_call() {
        // CC `:165` `String(item.text)` — objects are `[object Object]`,
        // arrays comma-join, and numbers go through `Number::toString`.
        let lines = render_tool_result_message(
            &json!([
                {"type": "text", "text": {"a": 1}},
                {"type": "text", "text": [1, 2]},
                {"type": "text", "text": 1.0},
                {"type": "text", "text": true},
            ]),
            None,
            options(true),
        );
        assert_eq!(lines[0].text, "[object Object]");
        assert_eq!(lines[1].text, "1,2");
        assert_eq!(lines[2].text, "1");
        assert_eq!(lines[3].text, "true");
    }

    #[test]
    fn mcp_output_strips_underline_ansi_on_both_branches() {
        // CC `OutputLine.tsx:79-85` strips on the full AND the truncated
        // branch; `:98-104` documents why. MCP servers are external, so this
        // is the leak path the defense exists for.
        let leaky =
            Value::String("\u{1b}[4munderlined\u{1b}[24m \u{1b}[31mred\u{1b}[39m".to_string());
        for verbose in [true, false] {
            let lines = render_tool_result_message(&leaky, None, options(verbose));
            assert!(
                !lines[0].text.contains("\u{1b}[4m"),
                "verbose={verbose} text={:?}",
                lines[0].text
            );
            // Colors are deliberately kept (`OutputLine.tsx:101-103`).
            assert!(
                lines[0].text.contains("\u{1b}[31m"),
                "verbose={verbose} text={:?}",
                lines[0].text
            );
            assert!(lines[0].text.contains("underlined"));
        }
    }

    #[test]
    fn mcp_falsy_output_renders_no_content_like_js_truthiness() {
        // CC `:180 !mcpOutput`.
        for falsy in [json!(""), json!(null), json!(0), json!(false)] {
            let lines = render_tool_result_message(&falsy, None, options(false));
            assert_eq!(lines.len(), 1, "value={falsy}");
            assert_eq!(lines[0].text, "(No content)", "value={falsy}");
            assert_eq!(lines[0].tone, ToolRenderTone::Inactive, "value={falsy}");
        }
        // Truthy scalars fall through to the text renderer.
        let truthy = render_tool_result_message(&json!(true), None, options(false));
        assert_eq!(truthy[0].text, "true");
    }
}
