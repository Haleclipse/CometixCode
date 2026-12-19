//! Maps to: CC `tools/BashTool/BashToolResultMessage.tsx`.
//!
//! The [`BashToolResultMessage`] component and its render-state helpers. The
//! helpers also feed `ui.rs`'s line form, which the text consumers read.

use crate::components::message_response::MessageResponse;
use crate::components::shell::ShellTimeDisplay;
use crate::components::shell::output_line::OutputLine;
use crate::utils::string_utils::JsTrim;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BashToolResultContent {
    pub stdout: String,
    pub stderr: String,
    pub is_image: bool,
    pub return_code_interpretation: Option<String>,
    pub no_output_expected: bool,
    pub background_task_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BashToolResultMessageParts {
    pub stdout: String,
    pub stderr: String,
    pub cwd_reset_warning: Option<String>,
    pub empty_state_text: Option<String>,
    pub is_image: bool,
}

/// Maps to CC `extractSandboxViolations(stderr)` (`:22-40`): stderr is left
/// as is unless it holds a closed `<sandbox_violations>…</sandbox_violations>`
/// section; then every closed section goes (`removeSandboxViolationTags`,
/// `utils/sandbox/sandbox-ui-utils.ts:10-12`, a global lazy replace) and the
/// rest is JS-trimmed.
pub fn extract_sandbox_violations(stderr: &str) -> String {
    const START: &str = "<sandbox_violations>";
    const END: &str = "</sandbox_violations>";
    // A later opening tag has no closing tag after it when the first has
    // none, so the first one decides whether the `match` succeeds.
    let has_closed_section = stderr
        .find(START)
        .is_some_and(|start| stderr[start + START.len()..].contains(END));
    if !has_closed_section {
        return stderr.to_string();
    }
    let mut output = String::new();
    let mut rest = stderr;
    while let Some(start) = rest.find(START) {
        let after_start = &rest[start + START.len()..];
        let Some(end) = after_start.find(END) else {
            break;
        };
        output.push_str(&rest[..start]);
        rest = &after_start[end + END.len()..];
    }
    output.push_str(rest);
    output.js_trim().to_string()
}

/// Maps to CC `extractCwdResetWarning(stderr)` (`:46-60`) with
/// `SHELL_CWD_RESET_PATTERN = /(?:^|\n)(Shell cwd was reset to .+)$/`
/// (`:17`): the text after the last `\n` (the whole string without one),
/// running to the very end — `$` has no `m` flag — with no line terminator
/// inside `.+`. A match is replaced away and the rest JS-trimmed; otherwise
/// stderr is left as is.
pub fn extract_cwd_reset_warning(stderr: &str) -> (String, Option<String>) {
    const PREFIX: &str = "Shell cwd was reset to ";
    let (before_last_line, last_line) = match stderr.rfind('\n') {
        Some(newline) => (&stderr[..newline], &stderr[newline + 1..]),
        None => ("", stderr),
    };
    let is_warning = last_line
        .strip_prefix(PREFIX)
        .is_some_and(|path| !path.is_empty() && !path.contains(['\r', '\u{2028}', '\u{2029}']));
    if !is_warning {
        return (stderr.to_string(), None);
    }
    (
        before_last_line.js_trim().to_string(),
        Some(last_line.to_string()),
    )
}

/// Maps to CC `BashToolResultMessage(...)` render branching, represented as
/// deterministic text parts for the Rust renderer.
pub fn bash_tool_result_message_parts(
    content: &BashToolResultContent,
) -> BashToolResultMessageParts {
    if content.is_image {
        return BashToolResultMessageParts {
            empty_state_text: Some("[Image data detected and sent to Claude]".to_string()),
            is_image: true,
            ..BashToolResultMessageParts::default()
        };
    }

    // CC `:79-86`: only stderr is cleaned. stdout reaches `OutputLine`
    // untouched — its leading spaces and blank lines are output (`git status
    // -s`). A success's stdout never carries sandbox tags here either: the
    // executor annotates only the failure's `ShellError` (`mod.rs`).
    let stderr_without_violations = extract_sandbox_violations(&content.stderr);
    let (stderr, cwd_reset_warning) = extract_cwd_reset_warning(&stderr_without_violations);
    let empty_state_text = if content.stdout.is_empty()
        && stderr.js_trim().is_empty()
        && cwd_reset_warning.is_none()
    {
        Some(empty_result_text(content))
    } else {
        None
    };

    BashToolResultMessageParts {
        stdout: content.stdout.clone(),
        stderr,
        cwd_reset_warning,
        empty_state_text,
        is_image: false,
    }
}

/// Maps to CC empty-output branch inside `BashToolResultMessage`.
pub fn empty_result_text(content: &BashToolResultContent) -> String {
    // CC `backgroundTaskId ? … :` (`:112`): an empty id is falsy.
    if content
        .background_task_id
        .as_deref()
        .is_some_and(|task_id| !task_id.is_empty())
    {
        "Running in the background (↓ to manage)".to_string()
    } else if let Some(text) = content
        .return_code_interpretation
        .as_deref()
        .filter(|text| !text.is_empty())
    {
        text.to_string()
    } else if content.no_output_expected {
        "Done".to_string()
    } else {
        "(No output)".to_string()
    }
}

#[derive(Default, Props)]
pub struct BashToolResultMessageProps {
    /// CC `content: Omit<BashOut, 'interrupted'>` (`:11`).
    pub content: BashToolResultContent,
    pub verbose: bool,
    pub timeout_ms: Option<u64>,
}

/// Maps to: CC `BashToolResultMessage.tsx:64-129` `BashToolResultMessage`:
/// each part is its own `MessageResponse` row — stdout and stderr through
/// `OutputLine`, the cwd-reset warning, the empty-state line clamped to one
/// row, and the timeout — so each draws its own `⎿`. The image result is a
/// single clamped row (`:88-94`).
#[component]
pub fn BashToolResultMessage(
    props: &BashToolResultMessageProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let parts = bash_tool_result_message_parts(&props.content);
    if parts.is_image {
        return element! {
            MessageResponse(height: Some(1u32)) {
                Text(content: parts.empty_state_text.unwrap_or_default(), color: theme.inactive)
            }
        }
        .into_any();
    }
    let verbose = props.verbose;
    // CC `:96-128`; `{timeoutMs && (…)}` renders only a present, non-zero
    // timeout.
    element! {
        View(flex_direction: FlexDirection::Column) {
            #((!parts.stdout.is_empty()).then(|| element! {
                OutputLine(content: parts.stdout.clone(), verbose: verbose)
            }))
            #((!parts.stderr.js_trim().is_empty()).then(|| element! {
                OutputLine(content: parts.stderr.clone(), verbose: verbose, is_error: true)
            }))
            #(parts.cwd_reset_warning.clone().map(|warning| element! {
                MessageResponse {
                    Text(content: warning, color: theme.inactive)
                }
            }))
            #(parts.empty_state_text.clone().map(|text| element! {
                MessageResponse(height: Some(1u32)) {
                    Text(content: text, color: theme.inactive)
                }
            }))
            #(props.timeout_ms.filter(|timeout_ms| *timeout_ms > 0).map(|timeout_ms| element! {
                MessageResponse {
                    ShellTimeDisplay(timeout_ms: Some(timeout_ms))
                }
            }))
        }
    }
    .into_any()
}
