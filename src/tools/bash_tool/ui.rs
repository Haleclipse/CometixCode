//! UI-only port of official `tools/BashTool/UI.tsx` and
//! `tools/BashTool/BashToolResultMessage.tsx`.

/// Maps to: CC `tools/BashTool/BashTool.tsx:720-730` `getToolUseSummary` —
/// `null` without a command, else the `description` when present, else the
/// truncated command. Both guards are JS-truthy.
pub fn get_tool_use_summary(input: Option<&serde_json::Value>) -> Option<String> {
    let input = input?;
    let command = input
        .get("command")
        .and_then(serde_json::Value::as_str)
        .filter(|command| !command.is_empty())?;
    if let Some(description) = input
        .get("description")
        .and_then(serde_json::Value::as_str)
        .filter(|description| !description.is_empty())
    {
        return Some(description.to_string());
    }
    Some(crate::utils::truncate::truncate_to_width(
        command,
        crate::constants::tool_limits::TOOL_SUMMARY_MAX_LENGTH,
    ))
}

use crate::components::ctrl_o_to_expand::ctrl_o_to_expand;
use crate::components::messages::user_tool_result_message::utils::{
    ToolRenderLine, ToolRenderOptions, ToolRenderTone,
};
use crate::tools::bash_tool::sed_edit_parser::parse_sed_edit_command;
use crate::utils::file::get_display_path;
use crate::utils::string_utils::JsTrim;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const MAX_COMMAND_DISPLAY_LINES: usize = 2;
const MAX_COMMAND_DISPLAY_CHARS: usize = 160;
/// Maps to CC Bash `OutputLine` success-path fold limit.
const MAX_OUTPUT_LINES: usize = 3;
const OUTPUT_WRAP_PADDING: usize = 10;
const MAX_JSON_FORMAT_LENGTH: usize = 10_000;
const JS_MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Default, iocraft::Props)]
pub struct BackgroundHintProps {
    /// CC `onBackground?: () => void` — "used for non-bash tasks like
    /// agents", called after `backgroundAll`. Every CC mount passes none.
    pub on_background: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
}

/// Maps to: CC `tools/BashTool/UI.tsx:30-73` `BackgroundHint` — mounted by
/// the shell and agent tools through `setToolJSX` once a run passes two
/// seconds. Ctrl+B (`task:background`, Task context) backgrounds every
/// foreground task; the hint is hidden, after its hooks, when background
/// tasks are disabled.
#[iocraft::component]
pub fn BackgroundHint(
    props: &BackgroundHintProps,
    mut hooks: iocraft::Hooks,
) -> impl Into<iocraft::AnyElement<'static>> {
    use crate::keybindings::types::ContextName;
    use iocraft::prelude::*;

    let store = crate::state::app_state::use_app_state_store(&mut hooks);
    let runtime = hooks
        .try_use_context::<crate::keybindings::keybinding_context::KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    let on_background = props.on_background.clone();
    // Known order difference: Ink dispatches input in mount order, so in CC
    // the prompt's text input (ctrl+b moves the cursor, not consumed) and
    // SessionBackgroundHint (backgrounds, records `hasUsedBackgroundTask`,
    // stops) see Ctrl+B before this later-mounted hint; iocraft dispatches in
    // tree order, where this slot comes first. The tasks background either
    // way; the cursor move and the write-only config flag do not happen
    // (docs/BACKGROUND_HINT_CENSUS.md §3.3).
    crate::keybindings::use_keybinding::use_keybinding(
        &mut hooks,
        runtime,
        "task:background",
        ContextName::Task,
        || true,
        move || {
            // Background ALL foreground bash tasks (and agents).
            crate::tasks::local_shell_task::background_all(&store);
            if let Some(on_background) = &on_background {
                on_background();
            }
            true
        },
    );

    let base_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "task:background",
        ContextName::Task,
        "ctrl+b",
    );
    // In tmux, ctrl+b is the prefix key, so it has to be pressed twice.
    let shortcut = if crate::utils::env::get().terminal.as_deref() == Some("tmux")
        && base_shortcut == "ctrl+b"
    {
        "ctrl+b ctrl+b (twice)".to_string()
    } else {
        base_shortcut
    };

    if crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS").as_deref(),
    ) {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    }

    element! {
        View(padding_left: 5u32) {
            crate::components::design_system::keyboard_shortcut_hint::KeyboardShortcutHint(
                shortcut: shortcut,
                action: "run in background".to_string(),
                parens: true,
                dim: true,
            )
        }
    }
    .into_any()
}

pub fn render_tool_use_message(command: &str, options: ToolRenderOptions) -> String {
    if let Some(sed_info) = parse_sed_edit_command(command) {
        return if options.show_full() {
            sed_info.file_path
        } else {
            get_display_path(&sed_info.file_path)
        };
    }

    if options.show_full() {
        return command.to_string();
    }

    let lines = command.lines().collect::<Vec<_>>();
    let needs_line_truncation = lines.len() > MAX_COMMAND_DISPLAY_LINES;
    let needs_char_truncation = command.chars().count() > MAX_COMMAND_DISPLAY_CHARS;
    if !needs_line_truncation && !needs_char_truncation {
        return command.to_string();
    }

    let mut truncated = if needs_line_truncation {
        lines
            .into_iter()
            .take(MAX_COMMAND_DISPLAY_LINES)
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        command.to_string()
    };
    if truncated.chars().count() > MAX_COMMAND_DISPLAY_CHARS {
        truncated = truncated.chars().take(MAX_COMMAND_DISPLAY_CHARS).collect();
    }
    format!("{}…", truncated.trim())
}

pub(crate) fn push_output_lines(
    lines: &mut Vec<ToolRenderLine>,
    output: &str,
    tone: ToolRenderTone,
    options: &ToolRenderOptions,
) {
    let output = output.trim_end();
    if output.is_empty() {
        return;
    }
    let output = strip_underline_ansi(&try_json_format_content(output));

    if options.show_full() {
        lines.push(ToolRenderLine::new(output, tone));
        return;
    }

    // CC `OutputLine.tsx:89-95`: the folded block, dimmed fold line included,
    // is one `<Ansi>` inside the error/warning-coloured `<Text>`.
    let truncated =
        render_truncated_content(&output, options.terminal_width, options.in_virtual_list);
    if !truncated.is_empty() {
        lines.push(ToolRenderLine::new(truncated, tone));
    }
}

pub(crate) fn try_json_format_content(content: &str) -> String {
    if content.len() > MAX_JSON_FORMAT_LENGTH {
        return content.to_string();
    }
    content
        .split('\n')
        .map(try_format_json_line)
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn try_format_json_line(line: &str) -> String {
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(line) else {
        return line.to_string();
    };
    if json_value_has_js_unsafe_number(&parsed) {
        return line.to_string();
    }
    let Ok(compact) = serde_json::to_string(&parsed) else {
        return line.to_string();
    };
    if normalize_json_for_round_trip(line) != normalize_json_for_round_trip(&compact) {
        return line.to_string();
    }
    serde_json::to_string_pretty(&parsed).unwrap_or_else(|_| line.to_string())
}

fn normalize_json_for_round_trip(value: &str) -> String {
    value
        .replace("\\/", "/")
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect()
}

fn json_value_has_js_unsafe_number(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Number(number) => {
            if let Some(unsigned) = number.as_u64() {
                return unsigned > JS_MAX_SAFE_INTEGER;
            }
            if let Some(signed) = number.as_i64() {
                return signed.unsigned_abs() > JS_MAX_SAFE_INTEGER;
            }
            number
                .as_f64()
                .is_some_and(|float| float.abs() > JS_MAX_SAFE_INTEGER as f64)
        }
        serde_json::Value::Array(items) => items.iter().any(json_value_has_js_unsafe_number),
        serde_json::Value::Object(map) => map.values().any(json_value_has_js_unsafe_number),
        _ => false,
    }
}

/// Maps to: CC `utils/terminal.ts:71-113` `renderTruncatedContent` — the
/// folded content, then `chalk.dim(\`… +N lines ${ctrlOToExpand()}\`)` as its
/// own line. `suppress_expand_hint` is the caller's `inVirtualList`
/// (`OutputLine.tsx:83`): it drops the hint and keeps the count.
///
/// Lengths are JS `.length` (UTF-16 code units). Where `.slice(0, maxChars)`
/// would end between the halves of a surrogate pair, JS keeps the lone high
/// half; a Rust string cannot hold it, so the cut drops the whole character.
pub(crate) fn render_truncated_content(
    content: &str,
    terminal_width: usize,
    suppress_expand_hint: bool,
) -> String {
    let trimmed = content.js_trim_end();
    if trimmed.is_empty() {
        return String::new();
    }

    let wrap_width = terminal_width.saturating_sub(OUTPUT_WRAP_PADDING).max(10);
    let max_chars = MAX_OUTPUT_LINES * wrap_width * 4;
    let length = trimmed.encode_utf16().count();
    let pre_truncated = length > max_chars;
    let content_for_wrapping = if pre_truncated {
        let mut taken = 0usize;
        trimmed
            .chars()
            .take_while(|ch| {
                taken += ch.len_utf16();
                taken <= max_chars
            })
            .collect::<String>()
    } else {
        trimmed.to_string()
    };

    // CC `wrapText` (`:19-61`): exactly one line past the fold is shown
    // directly, with nothing remaining, instead of "… +1 lines".
    let wrapped_lines = wrap_text(&content_for_wrapping, wrap_width);
    let remaining_lines = wrapped_lines.len().saturating_sub(MAX_OUTPUT_LINES);
    let (shown_lines, remaining_lines) = if remaining_lines == 1 {
        (MAX_OUTPUT_LINES + 1, 0)
    } else {
        (MAX_OUTPUT_LINES, remaining_lines)
    };
    let above_the_fold = wrapped_lines
        .iter()
        .take(shown_lines)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n")
        .js_trim_end()
        .to_string();

    // CC `:96-101`: the estimate applies after the fold, so a pre-truncated
    // input still counts its unwrapped tail even when the fold showed one
    // extra line.
    let estimated_remaining = if pre_truncated {
        remaining_lines.max(length.div_ceil(wrap_width).saturating_sub(MAX_OUTPUT_LINES))
    } else {
        remaining_lines
    };

    let fold_line = if estimated_remaining > 0 {
        let hint = if suppress_expand_hint {
            String::new()
        } else {
            format!(" {}", ctrl_o_to_expand())
        };
        chalk::Chalk::new()
            .dim()
            .apply(&format!("… +{estimated_remaining} lines{hint}"))
    } else {
        String::new()
    };
    [above_the_fold, fold_line]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn wrap_text(text: &str, wrap_width: usize) -> Vec<String> {
    let mut wrapped = Vec::new();
    for line in text.split('\n') {
        if display_width_ansi(line) <= wrap_width {
            wrapped.push(line.js_trim_end().to_string());
        } else {
            wrap_long_line(line, wrap_width, &mut wrapped);
        }
    }
    wrapped
}

fn wrap_long_line(line: &str, wrap_width: usize, wrapped: &mut Vec<String>) {
    let mut current = String::new();
    let mut current_width = 0usize;
    let mut active_sgr = String::new();
    let mut idx = 0usize;

    while idx < line.len() {
        if let Some(end) = ansi_escape_end(line, idx) {
            let sequence = &line[idx..end];
            current.push_str(sequence);
            update_active_sgr_from_text(&mut active_sgr, sequence);
            idx = end;
            continue;
        }

        let Some(ch) = line[idx..].chars().next() else {
            break;
        };
        let ch_width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if current_width > 0 && ch_width > 0 && current_width + ch_width > wrap_width {
            push_wrapped_output_line(wrapped, &mut current, &mut current_width, &active_sgr);
        }
        current.push(ch);
        current_width += ch_width;
        idx += ch.len_utf8();
    }

    if !current.is_empty() {
        let mut line = current.js_trim_end().to_string();
        if !active_sgr.is_empty() {
            line.push_str("\x1b[0m");
        }
        wrapped.push(line);
    }
}

fn push_wrapped_output_line(
    wrapped: &mut Vec<String>,
    current: &mut String,
    current_width: &mut usize,
    active_sgr: &str,
) {
    let mut line = std::mem::take(current).js_trim_end().to_string();
    if !active_sgr.is_empty() {
        line.push_str("\x1b[0m");
    }
    wrapped.push(line);
    *current_width = 0;
    if !active_sgr.is_empty() {
        current.push_str(active_sgr);
    }
}

fn update_active_sgr_from_text(active_sgr: &mut String, text: &str) {
    let mut idx = 0usize;
    while idx < text.len() {
        let Some((end, params)) = csi_sgr_params(text, idx) else {
            idx += text[idx..].chars().next().map(char::len_utf8).unwrap_or(1);
            continue;
        };
        let sequence = &text[idx..end];
        if sgr_params_reset_style(params) {
            active_sgr.clear();
        } else if sgr_params_start_style(params) {
            active_sgr.push_str(sequence);
        }
        idx = end;
    }
}

fn csi_sgr_params(input: &str, start: usize) -> Option<(usize, &str)> {
    if input.as_bytes().get(start) != Some(&0x1b) || !input[start..].starts_with("\x1b[") {
        return None;
    }
    let rest = &input[start + 2..];
    let final_rel = rest.find(|ch: char| ('@'..='~').contains(&ch))?;
    let final_idx = start + 2 + final_rel;
    let final_char = input[final_idx..].chars().next()?;
    if final_char != 'm' {
        return None;
    }
    Some((
        final_idx + final_char.len_utf8(),
        &input[start + 2..final_idx],
    ))
}

fn sgr_params_reset_style(params: &str) -> bool {
    params.is_empty()
        || params
            .split(';')
            .filter(|part| !part.is_empty())
            .any(|part| matches!(part, "0" | "22" | "23" | "24" | "39" | "49"))
}

fn sgr_params_start_style(params: &str) -> bool {
    params
        .split(';')
        .filter_map(|part| part.parse::<u16>().ok())
        .any(|value| matches!(value, 1 | 2 | 3 | 4 | 30..=37 | 38 | 40..=47 | 48 | 90..=97 | 100..=107))
}

fn display_width_ansi(input: &str) -> usize {
    UnicodeWidthStr::width(strip_ansi_for_width(input).as_str())
}

pub(crate) fn strip_underline_ansi(input: &str) -> String {
    let mut out = String::new();
    let mut idx = 0usize;
    while idx < input.len() {
        if let Some((end, is_underline)) = csi_sgr_escape(input, idx) {
            if !is_underline {
                out.push_str(&input[idx..end]);
            }
            idx = end;
            continue;
        }
        let Some(ch) = input[idx..].chars().next() else {
            break;
        };
        out.push(ch);
        idx += ch.len_utf8();
    }
    out
}

fn csi_sgr_escape(input: &str, start: usize) -> Option<(usize, bool)> {
    if input.as_bytes().get(start) != Some(&0x1b) || !input[start..].starts_with("\x1b[") {
        return None;
    }
    let rest = &input[start + 2..];
    let final_rel = rest.find(|ch: char| ('@'..='~').contains(&ch))?;
    let final_idx = start + 2 + final_rel;
    let final_char = input[final_idx..].chars().next()?;
    if final_char != 'm' {
        return Some((final_idx + final_char.len_utf8(), false));
    }
    let params = &input[start + 2..final_idx];
    let has_underline = params
        .split(';')
        .filter(|part| !part.is_empty())
        .any(|part| part == "4");
    Some((final_idx + final_char.len_utf8(), has_underline))
}

fn strip_ansi_for_width(input: &str) -> String {
    let mut out = String::new();
    let mut idx = 0;
    while idx < input.len() {
        if let Some(end) = ansi_escape_end(input, idx) {
            idx = end;
            continue;
        }
        let Some(ch) = input[idx..].chars().next() else {
            break;
        };
        out.push(ch);
        idx += ch.len_utf8();
    }
    out
}

fn ansi_escape_end(input: &str, start: usize) -> Option<usize> {
    if input.as_bytes().get(start) != Some(&0x1b) {
        return None;
    }

    let rest = &input[start..];
    if rest.starts_with("\x1b[") {
        let final_rel = rest[2..].find(|ch: char| ('@'..='~').contains(&ch))?;
        let final_idx = start + 2 + final_rel;
        let final_char = input[final_idx..].chars().next()?;
        return Some(final_idx + final_char.len_utf8());
    }

    if rest.starts_with("\x1b]") {
        let body_start = start + 2;
        let bel_end = input[body_start..]
            .find('\x07')
            .map(|rel| body_start + rel + 1);
        let st_end = input[body_start..]
            .find("\x1b\\")
            .map(|rel| body_start + rel + 2);
        return match (bel_end, st_end) {
            (Some(bel), Some(st)) => Some(bel.min(st)),
            (Some(bel), None) => Some(bel),
            (None, Some(st)) => Some(st),
            (None, None) => None,
        };
    }

    let mut end = start + 1;
    if let Some(next) = input[end..].chars().next() {
        end += next.len_utf8();
    }
    Some(end)
}

// ─── Recorded tool-result display parsing ────────────────────────────────
// Maps to: CC `tools/BashTool/UI.tsx` `renderToolResultMessage` (:174).
// BashToolResultMessage-specific state shaping lives in the sibling
// `bash_tool_result_message` module, matching the official file boundary.

// ─── Raw `toolUseResult` wire channel ────────────────────────────────────

/// Maps to: CC `BashTool/UI.tsx:174-198` `renderToolResultMessage` →
/// `BashToolResultMessage.tsx:64-129`. The caller resolves `timeoutMs` from
/// the last progress message (`UI.tsx:189-190`); rejection/cancel/error rows
/// never reach here (CC routes them to their own leaves;
/// `renderToolUseErrorMessage` is `FallbackToolUseErrorMessage`, `UI.tsx:200`).
///
/// The state shaping (sandbox-violation strip, cwd-reset extraction, the
/// empty-output branch) lives in `bash_tool_result_message`, matching the
/// official file boundary. CC strips `<sandbox_violations>` from stderr only;
/// the Rust executor runs bash in single-fd file mode and annotates the
/// merged stdout instead (`mod.rs` `bash_output`), so the parts helper cleans
/// both channels — a deviation that follows the executor seam, not the UI.
pub(crate) fn render_tool_result_message(
    output: &super::BashOutput,
    timeout_ms: Option<u64>,
    options: ToolRenderOptions,
) -> Vec<ToolRenderLine> {
    let parts = super::bash_tool_result_message::bash_tool_result_message_parts(
        &super::bash_tool_result_message::BashToolResultContent {
            stdout: output.stdout.clone(),
            stderr: output.stderr.clone(),
            is_image: output.is_image,
            return_code_interpretation: output.return_code_interpretation.clone(),
            no_output_expected: output.no_output_expected,
            background_task_id: output.background_task_id.clone(),
        },
    );
    // Image results return before the timeout row (BashToolResultMessage.tsx:88-94).
    if parts.is_image {
        return vec![ToolRenderLine::new(
            parts.empty_state_text.unwrap_or_default(),
            ToolRenderTone::Inactive,
        )];
    }

    let mut lines = Vec::new();
    push_output_lines(&mut lines, &parts.stdout, ToolRenderTone::Normal, &options);
    push_output_lines(&mut lines, &parts.stderr, ToolRenderTone::Error, &options);
    if let Some(warning) = parts
        .cwd_reset_warning
        .as_deref()
        .filter(|warning| !warning.trim().is_empty())
    {
        lines.push(ToolRenderLine::new(
            strip_underline_ansi(warning.trim()),
            ToolRenderTone::Inactive,
        ));
    }
    if let Some(text) = parts.empty_state_text {
        lines.push(ToolRenderLine::new(text, ToolRenderTone::Inactive));
    }
    // `{timeoutMs && (...)}` — only a present, non-zero timeout renders
    // (BashToolResultMessage.tsx:122-126).
    if let Some(timeout) = timeout_ms.filter(|timeout| *timeout > 0) {
        if let Some(text) = crate::components::shell::shell_time_display::shell_time_display_text(
            None,
            Some(timeout),
        ) {
            lines.push(ToolRenderLine::new(text, ToolRenderTone::Inactive));
        }
    }
    lines
}

/// The Rust stand-in for CC's `outputSchema.safeParse(toolUseResult)`
/// (`UserToolSuccessMessage.tsx:80`): `stdout`/`stderr`/`interrupted` are
/// required, the other ten optional (`BashTool.tsx:439-502`).
pub(crate) fn parse_output(value: &serde_json::Value) -> Option<super::BashOutput> {
    let map = value.as_object()?;
    let optional_string = |key: &str| -> Option<Option<String>> {
        match map.get(key) {
            None => Some(None),
            Some(serde_json::Value::String(value)) => Some(Some(value.clone())),
            Some(_) => None,
        }
    };
    let optional_bool = |key: &str| -> Option<Option<bool>> {
        match map.get(key) {
            None => Some(None),
            Some(serde_json::Value::Bool(value)) => Some(Some(*value)),
            Some(_) => None,
        }
    };
    let structured_content = match map.get("structuredContent") {
        None => None,
        Some(serde_json::Value::Array(items)) => Some(items.clone()),
        Some(_) => return None,
    };
    Some(super::BashOutput {
        stdout: map.get("stdout")?.as_str()?.to_string(),
        stderr: map.get("stderr")?.as_str()?.to_string(),
        interrupted: map.get("interrupted")?.as_bool()?,
        is_image: optional_bool("isImage")?.unwrap_or(false),
        structured_content,
        raw_output_path: optional_string("rawOutputPath")?,
        background_task_id: optional_string("backgroundTaskId")?,
        backgrounded_by_user: optional_bool("backgroundedByUser")?.unwrap_or(false),
        assistant_auto_backgrounded: optional_bool("assistantAutoBackgrounded")?.unwrap_or(false),
        dangerously_disable_sandbox: optional_bool("dangerouslyDisableSandbox")?,
        no_output_expected: optional_bool("noOutputExpected")?.unwrap_or(false),
        persisted_output_path: optional_string("persistedOutputPath")?,
        persisted_output_size: match map.get("persistedOutputSize") {
            None => None,
            Some(serde_json::Value::Number(size)) => Some(size.as_u64()?),
            Some(_) => return None,
        },
        exit_code: None,
        return_code_interpretation: optional_string("returnCodeInterpretation")?,
        command: String::new(),
    })
}

/// Serializes [`super::BashOutput`] to CC's exact `toolUseResult` wire
/// shape — the main `call()` construction order (`BashTool.tsx:1073-1088`),
/// optionals omitted. `noOutputExpected` is always written (CC computes it
/// unconditionally via `isSilentBashCommand`); the carrier's plain-bool
/// fields omit when false, matching the common undefined path. The Rust
/// seam fields (command/duration/exit_code) never ride the wire.
pub(crate) fn output_to_value(output: &super::BashOutput) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    map.insert("stdout".to_string(), serde_json::json!(output.stdout));
    map.insert("stderr".to_string(), serde_json::json!(output.stderr));
    map.insert(
        "interrupted".to_string(),
        serde_json::json!(output.interrupted),
    );
    if output.is_image {
        map.insert("isImage".to_string(), serde_json::json!(true));
    }
    if let Some(interpretation) = output.return_code_interpretation.as_deref() {
        map.insert(
            "returnCodeInterpretation".to_string(),
            serde_json::json!(interpretation),
        );
    }
    map.insert(
        "noOutputExpected".to_string(),
        serde_json::json!(output.no_output_expected),
    );
    if let Some(task_id) = output.background_task_id.as_deref() {
        map.insert("backgroundTaskId".to_string(), serde_json::json!(task_id));
    }
    if output.backgrounded_by_user {
        map.insert("backgroundedByUser".to_string(), serde_json::json!(true));
    }
    if output.assistant_auto_backgrounded {
        map.insert(
            "assistantAutoBackgrounded".to_string(),
            serde_json::json!(true),
        );
    }
    if let Some(disabled) = output.dangerously_disable_sandbox {
        map.insert(
            "dangerouslyDisableSandbox".to_string(),
            serde_json::json!(disabled),
        );
    }
    if let Some(path) = output.raw_output_path.as_deref() {
        map.insert("rawOutputPath".to_string(), serde_json::json!(path));
    }
    if let Some(structured) = output.structured_content.as_ref() {
        map.insert(
            "structuredContent".to_string(),
            serde_json::Value::Array(structured.clone()),
        );
    }
    if let Some(path) = output.persisted_output_path.as_deref() {
        map.insert("persistedOutputPath".to_string(), serde_json::json!(path));
    }
    if let Some(size) = output.persisted_output_size {
        map.insert("persistedOutputSize".to_string(), serde_json::json!(size));
    }
    serde_json::Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_background_hint(
        runtime: Option<crate::keybindings::keybinding_context::KeybindingRuntime>,
    ) -> iocraft::Canvas {
        use iocraft::prelude::*;
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let hint = element! {
            ContextProvider(value: Context::owned(store)) {
                BackgroundHint
            }
        }
        .into_any();
        let hint = match runtime {
            Some(runtime) => element! {
                ContextProvider(value: Context::owned(runtime)) { #(Some(hint)) }
            }
            .into_any(),
            None => hint,
        };
        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                #(Some(hint))
            }
        }
        .render(Some(80))
    }

    /// CC `BashTool/UI.tsx:64-72`: `<Box paddingLeft={5}><Text dimColor>`
    /// around the parenthesised hint, the shortcut from `useShortcutDisplay`
    /// (a remapped `task:background` shows its keys).
    #[test]
    fn background_hint_renders_the_configured_shortcut_like_official() {
        use crate::keybindings::keybinding_context::KeybindingRuntime;
        use crate::keybindings::parser::parse_chord;
        use crate::keybindings::types::{ContextName, ParsedBinding};
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let _enabled =
            crate::utils::test_env::EnvVarGuard::unset("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS");

        let canvas = render_background_hint(Some(KeybindingRuntime::new(vec![ParsedBinding {
            chord: parse_chord("ctrl+t"),
            action: Some("task:background".to_string()),
            context: ContextName::Task,
        }])));
        let text = canvas.to_string();
        let row = text
            .lines()
            .find(|row| row.contains("to run in background"))
            .unwrap_or_else(|| panic!("canvas=\n{text}"));
        assert_eq!(row.trim_end(), "     (ctrl+t to run in background)");
        assert!(
            canvas
                .resolved_text_style(6, 0)
                .expect("hint style")
                .is_dim(),
            "canvas=\n{text}"
        );
    }

    /// CC `BashTool/UI.tsx:38-48`: Ctrl+B (`task:background`, Task context)
    /// backgrounds every foreground task through `backgroundAll`.
    #[test]
    fn background_hint_ctrl_b_backgrounds_foreground_tasks_like_official() {
        use crate::tasks::local_agent_task as agents;
        use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
        use futures::StreamExt;
        use iocraft::prelude::*;

        #[component]
        fn ForegroundProbe(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
            let foreground = crate::state::app_state::use_app_state(
                &mut hooks,
                crate::tasks::local_shell_task::has_foreground_tasks,
            );
            element! { Text(content: format!("foreground={foreground}")) }
        }

        struct TestAgent(String, crate::state::store::AppStore);
        impl Drop for TestAgent {
            fn drop(&mut self) {
                agents::unregister_agent_foreground(&self.0, &self.1);
                agents::remove_local_agent_task_entry(&self.0);
            }
        }

        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _agent_lock = agents::TEST_LOCAL_AGENT_TASK_LOCK.lock().unwrap();
        let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _enabled = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS");
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let _agent = TestAgent(
            agents::register_agent_foreground(
                agents::RegisterAgentForegroundParams {
                    agent_id: format!("background-hint-{}", uuid::Uuid::new_v4()),
                    description: "background hint".into(),
                    prompt: "ctrl+b probe".into(),
                    selected_agent: crate::tools::agent_tool::load_agents_dir::AgentDefinition::new(
                        "general-purpose",
                        "ctrl+b probe",
                        crate::tools::agent_tool::load_agents_dir::AgentDefinitionSource::BuiltIn,
                    ),
                    auto_background_ms: None,
                    tool_use_id: None,
                },
                &store,
            )
            .task_id,
            store.clone(),
        );

        let mut app = element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
            )) {
                ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store),
                        children: crate::state::app_state::ProviderChildren::new(|| element! {
                            View(flex_direction: FlexDirection::Column) {
                                BackgroundHint
                                ForegroundProbe
                            }
                        }.into_any()),
                    )
                }
            }
        };
        let (keys, events) = async_channel::unbounded();
        futures::executor::block_on(async move {
            let mut frames =
                Box::pin(app.mock_terminal_render_loop(MockTerminalConfig::with_events(events)));
            loop {
                let text = frames.next().await.expect("the app ended").to_string();
                if text.contains("to run in background") && text.contains("foreground=true") {
                    break;
                }
            }
            let mut ctrl_b = KeyEvent::new(KeyEventKind::Press, KeyCode::Char('b'));
            ctrl_b.modifiers = KeyModifiers::CONTROL;
            keys.try_send(TerminalEvent::Key(ctrl_b)).unwrap();
            loop {
                let text = frames.next().await.expect("the app ended").to_string();
                if text.contains("foreground=false") {
                    break;
                }
            }
        });
    }

    /// CC `BashTool/UI.tsx:58-61`: hidden, after its hooks, when background
    /// tasks are disabled.
    #[test]
    fn background_hint_is_hidden_when_background_tasks_are_disabled_like_official() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let _disabled =
            crate::utils::test_env::EnvVarGuard::set("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1");
        assert_eq!(render_background_hint(None).to_string().trim(), "");
    }

    #[test]
    fn bash_tool_use_renders_sed_in_place_edit_as_file_path() {
        let collapsed = render_tool_use_message(
            "sed -i 's/foo/bar/g' src/lib.rs",
            ToolRenderOptions::default(),
        );
        assert_eq!(collapsed, "src/lib.rs");

        let macos = render_tool_use_message(
            "sed -i '' -e 's/foo/bar/' src/main.rs",
            ToolRenderOptions::default(),
        );
        assert_eq!(macos, "src/main.rs");

        let not_simple_sed = render_tool_use_message(
            "sed -n 's/foo/bar/' src/lib.rs",
            ToolRenderOptions::default(),
        );
        assert_eq!(not_simple_sed, "sed -n 's/foo/bar/' src/lib.rs");

        let glob_target = render_tool_use_message(
            "sed -i 's/foo/bar/g' src/*.rs",
            ToolRenderOptions::default(),
        );
        assert_eq!(glob_target, "sed -i 's/foo/bar/g' src/*.rs");
    }

    fn shell_output(stdout: &str, stderr: &str) -> super::super::BashOutput {
        super::super::BashOutput {
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
            interrupted: false,
            is_image: false,
            structured_content: None,
            raw_output_path: None,
            background_task_id: None,
            backgrounded_by_user: false,
            assistant_auto_backgrounded: false,
            dangerously_disable_sandbox: None,
            no_output_expected: false,
            persisted_output_path: None,
            persisted_output_size: None,
            exit_code: None,
            return_code_interpretation: None,
            command: String::new(),
        }
    }

    #[test]
    fn bash_output_collapses_by_default_and_expands_for_transcript() {
        // Above the official 3-line fold (+ remaining==1 shows one extra).
        let stdout = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine";
        let collapsed = render_tool_result_message(
            &shell_output(stdout, ""),
            None,
            ToolRenderOptions::default(),
        );
        assert!(
            collapsed
                .iter()
                .any(|line| line.text.contains("ctrl+o to expand"))
        );
        assert!(
            !collapsed
                .iter()
                .any(|line| line.text.contains("eight\nnine"))
        );

        let expanded = render_tool_result_message(
            &shell_output(stdout, ""),
            None,
            ToolRenderOptions {
                verbose: false,
                is_transcript_mode: true,
                ..ToolRenderOptions::default()
            },
        );
        assert!(
            expanded
                .iter()
                .any(|line| line.text.contains("eight\nnine"))
        );
        assert!(
            !expanded
                .iter()
                .any(|line| line.text.contains("ctrl+o to expand"))
        );
    }

    #[test]
    fn bash_output_truncation_counts_wrapped_visual_lines() {
        // wrap_width = 30 - 10 = 20 → 180 chars ≈ 9 visual lines → fold at 3.
        let long_line = "a".repeat(180);
        let collapsed = render_tool_result_message(
            &shell_output(&long_line, ""),
            None,
            ToolRenderOptions {
                terminal_width: 30,
                ..ToolRenderOptions::default()
            },
        );

        // Three folded rows, then the fold line in the same block.
        let rows = collapsed[0].text.lines().collect::<Vec<_>>();
        assert_eq!(rows.len(), 4);
        assert!(rows[3].contains("+6 lines"));
    }

    /// CC `utils/terminal.ts:103-112`: `chalk.dim` around the count and
    /// `ctrlOToExpand()` (itself dim — chalk reopens after the inner close),
    /// on its own line below the fold; `suppressExpandHint` keeps the count.
    /// Expected values from chalk 5.6.2 at level 3, identical under Node and
    /// Bun.
    #[test]
    fn truncated_content_dims_the_fold_line_like_official() {
        let previous_level = chalk::stdout_level();
        chalk::set_stdout_level(3);
        let content = "1\n2\n3\n4\n5";
        let shown = render_truncated_content(content, 80, false);
        let suppressed = render_truncated_content(content, 80, true);
        chalk::set_stdout_level(previous_level);
        assert_eq!(
            shown,
            "1\n2\n3\n\u{1b}[2m… +2 lines \u{1b}[2m(ctrl+o to expand)\u{1b}[22m\u{1b}[2m\u{1b}[22m"
        );
        assert_eq!(suppressed, "1\n2\n3\n\u{1b}[2m… +2 lines\u{1b}[22m");
    }

    /// CC `utils/terminal.ts:96-101`: the estimate runs after the fold.
    /// Escape codes count toward `maxChars` but take no columns, so a
    /// pre-truncated input can fold to exactly one extra row and still report
    /// its unwrapped tail.
    #[test]
    fn pre_truncated_estimate_applies_after_the_one_extra_row_fold() {
        // Width 80 → wrap width 70 → maxChars 840. Four rows of 62 bold
        // toggles and one visible character: 4 × 249 + 3 = 999 units, of
        // which the first 840 wrap to exactly four rows.
        let row = format!("{}x", "\x1b[1m".repeat(62));
        let content = [row.as_str(); 4].join("\n");
        let length = content.encode_utf16().count();
        assert_eq!(length, 999);
        let rendered = render_truncated_content(&content, 80, true);
        let expected = length.div_ceil(70) - MAX_OUTPUT_LINES;
        assert!(
            rendered.contains(&format!("… +{expected} lines")),
            "{rendered:?}"
        );
    }

    /// CC `OutputLine.tsx:87-95`: the fold line rides the same `<Ansi>` as
    /// the output, inside the error-coloured `<Text>` for stderr.
    #[test]
    fn stderr_fold_line_keeps_the_error_colour_like_official() {
        let lines = render_tool_result_message(
            &shell_output("", "e1\ne2\ne3\ne4\ne5"),
            None,
            ToolRenderOptions::default(),
        );
        assert_eq!(lines[0].tone, ToolRenderTone::Error);
        assert!(lines[0].text.contains("+2 lines"), "{lines:?}");
        assert!(lines[0].text.contains("ctrl+o to expand"), "{lines:?}");
    }

    #[test]
    fn bash_output_wrap_preserves_ansi_styles_like_slice_ansi() {
        let lines = render_tool_result_message(
            &shell_output("\x1b[31mabcdefghijkl\x1b[0m", ""),
            None,
            ToolRenderOptions {
                terminal_width: 20,
                ..ToolRenderOptions::default()
            },
        );

        let wrapped = lines[0].text.lines().collect::<Vec<_>>();
        assert_eq!(
            wrapped
                .iter()
                .map(|line| strip_ansi_for_width(line))
                .collect::<Vec<_>>(),
            vec!["abcdefghij".to_string(), "kl".to_string()]
        );
        assert!(wrapped[0].starts_with("\x1b[31m"));
        assert!(wrapped[0].ends_with("\x1b[0m"));
        assert!(wrapped[1].starts_with("\x1b[31m"));
        assert!(wrapped[1].ends_with("\x1b[0m"));
    }

    #[test]
    fn bash_output_wrap_keeps_trailing_zero_width_marks_with_base_cell() {
        let lines = render_tool_result_message(
            &shell_output("\x1b[31mabcdefghie\u{301}Z\x1b[0m", ""),
            None,
            ToolRenderOptions {
                terminal_width: 20,
                ..ToolRenderOptions::default()
            },
        );

        let wrapped = lines[0].text.lines().collect::<Vec<_>>();
        assert_eq!(strip_ansi_for_width(wrapped[0]), "abcdefghie\u{301}");
        assert_eq!(strip_ansi_for_width(wrapped[1]), "Z");
        assert!(wrapped[0].starts_with("\x1b[31m"));
        assert!(wrapped[1].starts_with("\x1b[31m"));
    }

    #[test]
    fn bash_no_output_is_dim_like_official_message_response() {
        // The empty-state ladder lives in the renderer now
        // (BashToolResultMessage.tsx:107-121).
        let lines =
            render_tool_result_message(&shell_output("", ""), None, ToolRenderOptions::default());

        assert_eq!(lines[0].text, "(No output)");
        assert_eq!(lines[0].tone, ToolRenderTone::Inactive);
    }

    #[test]
    fn bash_output_renders_timeout_row_from_progress_channel() {
        // `{timeoutMs && <ShellTimeDisplay timeoutMs/>}`
        // (BashToolResultMessage.tsx:122-126).
        let lines = render_tool_result_message(
            &shell_output("ok", ""),
            Some(5000),
            ToolRenderOptions::default(),
        );
        assert_eq!(lines[0].text, "ok");
        assert_eq!(lines[1].text, "(timeout 5s)");
        assert_eq!(lines[1].tone, ToolRenderTone::Inactive);

        // Image results return before the timeout row (:88-94).
        let mut image = shell_output("data:image/png;base64,abc", "");
        image.is_image = true;
        let image_lines =
            render_tool_result_message(&image, Some(5000), ToolRenderOptions::default());
        assert_eq!(image_lines.len(), 1);
        assert_eq!(
            image_lines[0].text,
            "[Image data detected and sent to Claude]"
        );
    }

    #[test]
    fn bash_output_formats_json_like_official_output_line() {
        let lines = render_tool_result_message(
            &shell_output(r#"{"ok":true,"items":[1,2]}"#, ""),
            None,
            ToolRenderOptions {
                verbose: true,
                ..ToolRenderOptions::default()
            },
        );

        assert_eq!(
            lines[0].text,
            "{\n  \"ok\": true,\n  \"items\": [\n    1,\n    2\n  ]\n}"
        );
        assert_eq!(lines[0].tone, ToolRenderTone::Normal);
    }

    #[test]
    fn bash_output_keeps_js_unsafe_integer_json_unformatted() {
        let json = r#"{"id":9007199254740993}"#;
        let lines = render_tool_result_message(
            &shell_output(json, ""),
            None,
            ToolRenderOptions {
                verbose: true,
                ..ToolRenderOptions::default()
            },
        );

        assert_eq!(lines[0].text, json);
    }

    #[test]
    fn bash_output_strips_underline_ansi_and_renders_cwd_reset_as_warning() {
        // The cwd-reset warning is extracted from stderr by the renderer
        // (BashToolResultMessage.tsx:47-62), not passed pre-split.
        let lines = render_tool_result_message(
            &shell_output(
                "\x1b[4munderlined\x1b[0m",
                "error\nShell cwd was reset to /tmp/project",
            ),
            None,
            ToolRenderOptions::default(),
        );

        assert_eq!(lines[0].text, "underlined\x1b[0m");
        assert_eq!(lines[1].tone, ToolRenderTone::Error);
        assert_eq!(lines[2].text, "Shell cwd was reset to /tmp/project");
        assert_eq!(lines[2].tone, ToolRenderTone::Inactive);
    }
}
