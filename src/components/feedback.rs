//! Maps to: CC `components/Feedback.tsx`.
//!
//! @cometix offset: a report goes to this repository's GitHub issues and
//! nowhere else. Nothing is posted to Anthropic (`submitFeedback` stays a
//! closed stub), so no transcript or git metadata is collected, and the
//! consent screen names what the issue carries.

use crate::components::configurable_shortcut_hint::ConfigurableShortcutHint;
use crate::components::design_system::byline::Byline;
use crate::components::design_system::dialog::Dialog;
use crate::components::design_system::keyboard_shortcut_hint::KeyboardShortcutHint;
use crate::components::text_input::TextInput;
use crate::hooks::use_exit_on_ctrl_cd_with_keybindings::ExitState;
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::use_keybinding;
use crate::types::command::{CommandResultDisplay, LocalCommandUiDone};
use crate::types::message::AssistantContent;
use crate::utils::string_utils::encode_uri_component;
use iocraft::prelude::*;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

pub const GITHUB_URL_LIMIT: usize = 7250;
pub const GITHUB_ISSUES_REPO_URL: &str = "https://github.com/Haleclipse/CometixCode/issues";

static QUOTED_ANTHROPIC_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#""(sk-ant[^\s"']{24,})""#).expect("valid anthropic quoted key regex")
});
static ANTHROPIC_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(^|[^A-Za-z0-9"'])(sk-ant-?[A-Za-z0-9_-]{10,})([^A-Za-z0-9"']|$)"#)
        .expect("valid anthropic key regex")
});
static AWS_LABEL_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"AWS key: "(AWS[A-Z0-9]{20,})""#).expect("valid aws label regex")
});
static AWS_AKIA_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(AKIA[A-Z0-9]{16})").expect("valid aws akia regex"));
static GCP_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(^|[^A-Za-z0-9])(AIza[A-Za-z0-9_-]{35})([^A-Za-z0-9]|$)")
        .expect("valid gcp key regex")
});
static GCP_SERVICE_ACCOUNT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(^|[^A-Za-z0-9])([a-z0-9-]+@[a-z0-9-]+\.iam\.gserviceaccount\.com)([^A-Za-z0-9]|$)",
    )
    .expect("valid gcp service account regex")
});
static X_API_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(["']?x-api-key["']?\s*[:=]\s*["']?)[^"',\s\)}\]]+"#)
        .expect("valid x-api-key regex")
});
static AUTHORIZATION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(["']?authorization["']?\s*[:=]\s*["']?(bearer\s+)?)[^"',\s\)}\]]+"#)
        .expect("valid authorization regex")
});
static AWS_ENV_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(AWS[_-][A-Za-z0-9_]+\s*[=:]\s*)["']?[^"',\s\)}\]]+["']?"#)
        .expect("valid aws env regex")
});
static GCP_ENV_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(GOOGLE[_-][A-Za-z0-9_]+\s*[=:]\s*)["']?[^"',\s\)}\]]+["']?"#)
        .expect("valid gcp env regex")
});
static GENERIC_SECRET_ENV_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)((API[-_]?KEY|TOKEN|SECRET|PASSWORD)\s*[=:]\s*)["']?[^"',\s\)}\]]+["']?"#)
        .expect("valid generic secret env regex")
});

/// CC's patterns look around their boundaries without consuming them; these
/// match them, so a key right after a redacted one needs another pass.
fn replace_until_stable(pattern: &Regex, mut text: String, replacement: &str) -> String {
    loop {
        match pattern.replace_all(&text, replacement) {
            std::borrow::Cow::Borrowed(_) => return text,
            std::borrow::Cow::Owned(next) => text = next,
        }
    }
}

/// Maps to: CC `Feedback.tsx#redactSensitiveInfo`.
pub fn redact_sensitive_info(text: &str) -> String {
    let mut redacted = text.to_string();
    redacted = QUOTED_ANTHROPIC_KEY_RE
        .replace_all(&redacted, r#""[REDACTED_API_KEY]""#)
        .into_owned();
    redacted = replace_until_stable(&ANTHROPIC_KEY_RE, redacted, "${1}[REDACTED_API_KEY]${3}");
    redacted = AWS_LABEL_KEY_RE
        .replace_all(&redacted, r#"AWS key: "[REDACTED_AWS_KEY]""#)
        .into_owned();
    redacted = AWS_AKIA_RE
        .replace_all(&redacted, "[REDACTED_AWS_KEY]")
        .into_owned();
    redacted = replace_until_stable(&GCP_KEY_RE, redacted, "${1}[REDACTED_GCP_KEY]${3}");
    redacted = replace_until_stable(
        &GCP_SERVICE_ACCOUNT_RE,
        redacted,
        "${1}[REDACTED_GCP_SERVICE_ACCOUNT]${3}",
    );
    redacted = X_API_KEY_RE
        .replace_all(&redacted, "${1}[REDACTED_API_KEY]")
        .into_owned();
    redacted = AUTHORIZATION_RE
        .replace_all(&redacted, "${1}[REDACTED_TOKEN]")
        .into_owned();
    redacted = AWS_ENV_RE
        .replace_all(&redacted, "${1}[REDACTED_AWS_VALUE]")
        .into_owned();
    redacted = GCP_ENV_RE
        .replace_all(&redacted, "${1}[REDACTED_GCP_VALUE]")
        .into_owned();
    GENERIC_SECRET_ENV_RE
        .replace_all(&redacted, "${1}[REDACTED]")
        .into_owned()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackErrorLog {
    pub error: Option<String>,
    pub timestamp: Option<String>,
}

/// Maps to: CC `Feedback.tsx#getSanitizedErrorLogs` redaction transform.
pub fn sanitize_error_logs(errors: &[FeedbackErrorLog]) -> Vec<FeedbackErrorLog> {
    errors
        .iter()
        .map(|error| FeedbackErrorLog {
            error: error.error.as_deref().map(redact_sensitive_info),
            timestamp: error.timestamp.clone(),
        })
        .collect()
}

fn trim_encoded_percent_sequence(encoded: &mut String) {
    if let Some(last_percent) = encoded.rfind('%') {
        if last_percent >= encoded.len().saturating_sub(2) {
            encoded.truncate(last_percent);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackIssueEnvironment {
    pub platform: String,
    pub terminal: String,
    pub version: Option<String>,
}

impl Default for FeedbackIssueEnvironment {
    /// CC `env.platform` (`process.platform`) and `env.terminal`.
    fn default() -> Self {
        let env = crate::utils::env::get();
        let platform = match env.platform {
            crate::utils::env::Platform::MacOS => "darwin",
            crate::utils::env::Platform::Linux => "linux",
            crate::utils::env::Platform::Windows => "win32",
        };
        Self {
            platform: platform.to_string(),
            terminal: env
                .terminal
                .clone()
                .unwrap_or_else(|| "unknown".to_string()),
            version: option_env!("CARGO_PKG_VERSION").map(ToOwned::to_owned),
        }
    }
}

/// Maps to: CC `Feedback.tsx#createGitHubIssueUrl`.
pub fn create_github_issue_url(
    feedback_id: &str,
    title: &str,
    description: &str,
    errors: &[FeedbackErrorLog],
) -> String {
    create_github_issue_url_with_env(
        feedback_id,
        title,
        description,
        errors,
        &FeedbackIssueEnvironment::default(),
    )
}

/// Maps to: CC `Feedback.tsx#createGitHubIssueUrl`, with env injected for tests.
pub fn create_github_issue_url_with_env(
    feedback_id: &str,
    title: &str,
    description: &str,
    errors: &[FeedbackErrorLog],
    env: &FeedbackIssueEnvironment,
) -> String {
    let sanitized_title = redact_sensitive_info(title);
    let sanitized_description = redact_sensitive_info(description);
    let version = env.version.as_deref().unwrap_or("unknown");
    // No submission, so no ID: the line CC would leave empty is left out.
    let id_line = if feedback_id.is_empty() {
        String::new()
    } else {
        format!("- Feedback ID: {feedback_id}\n")
    };
    let body_prefix = format!(
        "**Bug Description**\n{sanitized_description}\n\n**Environment Info**\n- Platform: {}\n- Terminal: {}\n- Version: {}\n{id_line}\n**Errors**\n```json\n",
        env.platform, env.terminal, version
    );
    let error_suffix = "\n```\n";
    let errors_json = serde_json::to_string(errors).unwrap_or_else(|_| "[]".to_string());
    let base_url = format!(
        "{GITHUB_ISSUES_REPO_URL}/new?title={}&labels=user-reported,bug&body=",
        encode_uri_component(&sanitized_title)
    );
    let truncation_note = "\n**Note:** Content was truncated.\n";

    let encoded_prefix = encode_uri_component(&body_prefix);
    let encoded_suffix = encode_uri_component(error_suffix);
    let encoded_note = encode_uri_component(truncation_note);
    let encoded_errors = encode_uri_component(&errors_json);
    let space_for_errors = GITHUB_URL_LIMIT as isize
        - base_url.len() as isize
        - encoded_prefix.len() as isize
        - encoded_suffix.len() as isize
        - encoded_note.len() as isize;

    if space_for_errors <= 0 {
        let ellipsis = encode_uri_component("…");
        let buffer = 50usize;
        let max_encoded_length = GITHUB_URL_LIMIT
            .saturating_sub(base_url.len())
            .saturating_sub(ellipsis.len())
            .saturating_sub(encoded_note.len())
            .saturating_sub(buffer);
        let full_body = format!("{body_prefix}{errors_json}{error_suffix}");
        let mut encoded_full_body = encode_uri_component(&full_body);
        if encoded_full_body.len() > max_encoded_length {
            encoded_full_body.truncate(max_encoded_length);
            trim_encoded_percent_sequence(&mut encoded_full_body);
        }
        return format!("{base_url}{encoded_full_body}{ellipsis}{encoded_note}");
    }

    if encoded_errors.len() <= space_for_errors as usize {
        return format!("{base_url}{encoded_prefix}{encoded_errors}{encoded_suffix}");
    }

    let ellipsis = encode_uri_component("…");
    let buffer = 50usize;
    let mut truncated_encoded_errors = encoded_errors
        .chars()
        .take(
            (space_for_errors as usize)
                .saturating_sub(ellipsis.len())
                .saturating_sub(buffer),
        )
        .collect::<String>();
    trim_encoded_percent_sequence(&mut truncated_encoded_errors);
    format!(
        "{base_url}{encoded_prefix}{truncated_encoded_errors}{ellipsis}{encoded_suffix}{encoded_note}"
    )
}

/// Maps to: CC `Feedback.tsx#createFallbackTitle`. Lengths and positions are
/// JS string lengths (UTF-16 units).
pub fn create_fallback_title(description: &str) -> String {
    let units = |text: &str| text.encode_utf16().count();
    let first_line = description.split('\n').next().unwrap_or("");
    if units(first_line) <= 60 && units(first_line) > 5 {
        return first_line.to_string();
    }

    let mut used = 0;
    let mut truncated: String = first_line
        .chars()
        .take_while(|character| {
            used += character.len_utf16();
            used <= 60
        })
        .collect();
    if units(first_line) > 60 {
        if let Some(last_space) = truncated.rfind(' ')
            && units(&truncated[..last_space]) > 30
        {
            truncated.truncate(last_space);
        }
        truncated.push_str("...");
    }

    if units(&truncated) < 10 {
        "Bug Report".to_string()
    } else {
        truncated
    }
}

/// Maps to CC `components/Feedback.tsx:66-78` `FeedbackData`, whose keys mix
/// camelCase with one snake_case `message_count`. `transcript`,
/// `subagentTranscripts` and what the submission adds (`terminal`, `errors`,
/// `lastApiRequest`, `:238-254`) are not carried: the submission is not
/// ported.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackData {
    #[serde(rename = "latestAssistantMessageId")]
    pub latest_assistant_message_id: Option<String>,
    pub message_count: usize,
    pub datetime: String,
    pub description: String,
    pub platform: String,
    #[serde(rename = "gitRepo")]
    pub git_repo: bool,
    pub version: Option<String>,
    /// CC `...(rawTranscriptJsonl && { rawTranscriptJsonl })`: an empty one
    /// is left out too.
    #[serde(
        rename = "rawTranscriptJsonl",
        default,
        skip_serializing_if = "is_none_or_empty"
    )]
    pub raw_transcript_jsonl: Option<String>,
}

fn is_none_or_empty(value: &Option<String>) -> bool {
    value.as_deref().is_none_or(str::is_empty)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeedbackSubmitResult {
    pub success: bool,
    pub feedback_id: Option<String>,
    pub is_zdr_org: bool,
    pub disabled_by_policy: bool,
}

/// Maps to: CC `Feedback.tsx#submitFeedback`.
///
/// @cometix offset: reports go to this repository's issues, so this returns
/// `disabled_by_policy=true` and performs no OAuth refresh, auth-header
/// lookup, or network POST.
pub async fn submit_feedback_safe_disabled(
    _data: FeedbackData,
    _signal_cancelled: bool,
) -> FeedbackSubmitResult {
    FeedbackSubmitResult {
        success: false,
        disabled_by_policy: true,
        ..FeedbackSubmitResult::default()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FeedbackStep {
    #[default]
    UserInput,
    Consent,
    Submitting,
    Done,
}

/// Maps to: CC `generateTitle`'s system prompt (`Feedback.tsx:592-605`).
const TITLE_SYSTEM_PROMPT: [&str; 12] = [
    "Generate a concise, technical issue title (max 80 chars) for a public GitHub issue based on this bug report for Claude Code.",
    "Claude Code is an agentic coding CLI based on the Anthropic API.",
    "The title should:",
    "- Include the type of issue [Bug] or [Feature Request] as the first thing in the title",
    "- Be concise, specific and descriptive of the actual problem",
    "- Use technical terminology appropriate for a software issue",
    "- For error messages, extract the key error (e.g., \"Missing Tool Result Block\" rather than the full message)",
    "- Be direct and clear for developers to understand the problem",
    "- If you cannot determine a clear issue, use \"Bug Report: [brief description]\"",
    "- Any LLM API errors are from the Anthropic API, not from any other model provider",
    "Your response will be directly used as the title of the Github issue, and as such should not contain any other commentary or explaination",
    "Examples of good titles include: \"[Bug] Auto-Compact triggers to soon\", \"[Bug] Anthropic API Error: Missing Tool Result Block\", \"[Bug] Error: Invalid Model Name for Opus\"",
];

/// Maps to: CC `generateTitle` (`Feedback.tsx:586-634`).
async fn generate_title(description: &str) -> String {
    let system_prompt: crate::services::api::claude::SystemPrompt = TITLE_SYSTEM_PROMPT
        .iter()
        .map(|line| line.to_string())
        .collect();
    let mut options = crate::services::api::claude::Options::new(
        crate::utils::model::model::get_small_fast_model(),
        "feedback".to_string(),
    );
    options.agents = Vec::new();
    options.mcp_tools = Vec::new();
    options.is_non_interactive_session = false;
    options.has_append_system_prompt = false;

    match crate::services::api::claude::query_haiku(&system_prompt, description, None, &options)
        .await
    {
        Ok(response) => {
            let title = match response.content.first() {
                Some(AssistantContent::Text(text)) => text.as_str().to_string(),
                _ => "Bug Report".to_string(),
            };
            if crate::services::api::errors::starts_with_api_error_prefix(&title) {
                create_fallback_title(description)
            } else {
                title
            }
        }
        Err(error) => {
            crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            create_fallback_title(description)
        }
    }
}

/// Maps to: CC `getSanitizedErrorLogs` (`Feedback.tsx:150-168`).
fn sanitized_error_logs() -> Vec<FeedbackErrorLog> {
    let errors = crate::utils::log::get_in_memory_errors()
        .into_iter()
        .map(|entry| FeedbackErrorLog {
            error: Some(entry.error),
            timestamp: Some(entry.timestamp),
        })
        .collect::<Vec<_>>();
    sanitize_error_logs(&errors)
}

#[derive(Default, Props)]
pub struct FeedbackProps<'a> {
    pub initial_description: String,
    pub on_done: HandlerMut<'a, LocalCommandUiDone>,
}

/// Maps to: CC `components/Feedback.tsx#Feedback` (`:187-491`).
#[component]
pub fn Feedback<'a>(props: &mut FeedbackProps<'a>, mut hooks: Hooks) -> impl Into<AnyElement<'a>> {
    // CC's `<Text dimColor>` is ThemedText's `inactive` foreground.
    let (inactive, success, permission) = hooks
        .try_use_context::<crate::utils::theme::Theme>()
        .map(|theme| (theme.inactive, theme.success, theme.permission))
        .unwrap_or_else(|| {
            let theme = crate::utils::theme::current();
            (theme.inactive, theme.success, theme.permission)
        });
    let initial_description = props.initial_description.clone();
    let description = hooks.use_state(move || initial_description);
    let cursor_offset = hooks.use_state(|| 0usize);
    let mut step = hooks.use_state(FeedbackStep::default);
    let title = hooks.use_state(|| Option::<String>::None);
    // The `onDone` text, delivered by the next render.
    let mut closing = hooks.use_state(|| Option::<&'static str>::None);
    // Set by the key that closes the last screen; later keys do nothing.
    let mut finished = hooks.use_state(|| false);
    let columns = hooks.use_terminal_size().0 as usize;
    let environment = hooks.use_const(FeedbackIssueEnvironment::default);
    // Read once, so the count the consent screen shows is what the issue
    // carries (CC reads again at submit and at the link).
    let errors = hooks.use_const(sanitized_error_logs);

    // `submitReport` (`:218-293`): only the title is asked for.
    let generate = hooks.use_async_handler(move |description: String| {
        let mut title = title;
        let mut step = step;
        let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
        async_context.clone().scope(async move {
            // @cometix offset: `submitFeedback` (`:257`) is not run.
            const SUBMIT_TO_ANTHROPIC: bool = false;
            if SUBMIT_TO_ANTHROPIC {
                let _ = submit_feedback_safe_disabled(FeedbackData::default(), false).await;
            }
            let request = description.clone();
            let generated = match crate::utils::process_runtime::runtime_handle_for_detached_work()
            {
                Some(runtime) => runtime
                    .spawn(async_context.scope(async move { generate_title(&request).await }))
                    .await
                    .ok(),
                None => None,
            };
            title.set(Some(
                generated.unwrap_or_else(|| create_fallback_title(&description)),
            ));
            step.set(FeedbackStep::Done);
        })
    });

    // Typing is the one place `n` must not cancel (`:311-316`).
    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|value| value.clone());
    use_keybinding(
        &mut hooks,
        runtime,
        "confirm:no",
        ContextName::Settings,
        move || step.get() == FeedbackStep::UserInput,
        move || {
            closing.set(Some("Feedback / bug report cancelled"));
            true
        },
    );

    // `useInput` (`:318-353`). The text field stops its own Enter, so the key
    // that leaves it does not also confirm.
    hooks.use_propagated_terminal_events({
        let generate = generate.clone();
        let errors = errors.clone();
        move |event| {
            if event.is_propagation_stopped() || finished.get() {
                return;
            }
            let (enter, space) = match event.event() {
                TerminalEvent::Key(key)
                    if key.kind != KeyEventKind::Release && !crate::main::is_suspend_key(key) =>
                {
                    (key.code == KeyCode::Enter, key.code == KeyCode::Char(' '))
                }
                // A paste is input too: it closes the last screen.
                TerminalEvent::Paste(_) => (false, false),
                _ => return,
            };
            match step.get() {
                FeedbackStep::Consent if enter || space => {
                    step.set(FeedbackStep::Submitting);
                    let text = description.read().clone();
                    generate(text);
                    event.stop_propagation();
                }
                FeedbackStep::Done => {
                    let ready = title.read().clone().filter(|_| enter);
                    let opened = ready.is_some();
                    if let Some(ready) = ready {
                        let text = description.read().clone();
                        let url = create_github_issue_url("", &ready, &text, &errors);
                        if let Some(runtime) =
                            crate::utils::process_runtime::runtime_handle_for_detached_work()
                        {
                            runtime.spawn(async move {
                                let _ = crate::utils::browser::open_browser(&url).await;
                            });
                        }
                    }
                    finished.set(true);
                    closing.set(Some(if opened {
                        "Feedback / bug report opened as a draft GitHub issue"
                    } else {
                        "Feedback / bug report not submitted"
                    }));
                    event.stop_propagation();
                }
                _ => {}
            }
        }
    });

    if let Some(result) = closing.get() {
        closing.set(None);
        (props.on_done)(LocalCommandUiDone {
            result: Some(result.to_string()),
            display: Some(CommandResultDisplay::System),
            ..Default::default()
        });
    }

    // `Dialog.inputGuide` (`:360-384`).
    let render_input_guide = move |exit_state: ExitState| {
        if exit_state.pending {
            element! {
                Text(content: format!("Press {} again to exit", exit_state.key_name.unwrap_or("")), color: inactive, italic: true)
            }
            .into_any()
        } else {
            match step.get() {
                FeedbackStep::UserInput | FeedbackStep::Consent => {
                    element! {
                        Byline {
                            KeyboardShortcutHint(shortcut: "Enter".to_string(), action: "continue".to_string())
                            ConfigurableShortcutHint(action: "confirm:no".to_string(), context: "Confirmation".to_string(),
                                fallback: "Esc".to_string(), description: "cancel".to_string())
                        }
                    }
                    .into_any()
                }
                FeedbackStep::Submitting | FeedbackStep::Done => element! { Fragment }.into_any(),
            }
        }
    };

    let typed = description.read().clone();
    let environment_line = format!(
        "{}, {}, v{}",
        environment.platform,
        environment.terminal,
        environment.version.as_deref().unwrap_or("unknown")
    );
    let dimmed = |label: &str, value: String| {
        let mut value = StyledSegment::new(value);
        value.styles.color = Some(inactive);
        vec![StyledSegment::new(label.to_string()), value]
    };
    let mut enter = StyledSegment::new("Enter ");
    enter.styles.bold = Some(true);

    element! {
        Dialog(
            title: "Submit Feedback / Bug Report".to_string(),
            color: Some(permission),
            is_cancel_active: Some(step.get() != FeedbackStep::UserInput),
            input_guide_renderer: Some(std::sync::Arc::new(render_input_guide) as crate::components::design_system::dialog::DialogInputGuide),
            on_cancel: move |_| {
                // `handleCancel` (`:296-309`).
                closing.set(Some(if step.get() == FeedbackStep::Done {
                    "Feedback / bug report not submitted"
                } else {
                    "Feedback / bug report cancelled"
                }));
            },
        ) {
            #(match step.get() {
                FeedbackStep::UserInput => element! {
                    View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
                        Text(content: "Describe the issue below:")
                        TextInput(
                            value: Some(description),
                            cursor_offset: Some(cursor_offset),
                            focus: true,
                            show_cursor: true,
                            columns: columns.saturating_sub(4),
                            escape_event_passthrough: true,
                            disable_escape_double_press: true,
                            on_submit: move |_: String| step.set(FeedbackStep::Consent),
                            // `onExitMessage` (`:400`): the first press.
                            on_exit_message: move |_| closing.set(Some("Feedback cancelled")),
                        )
                    }
                }.into_any(),
                FeedbackStep::Consent => element! {
                    View(flex_direction: FlexDirection::Column) {
                        Text(content: "This report will include:")
                        View(flex_direction: FlexDirection::Column, margin_left: 2u32) {
                            Text(segments: Some(dimmed("- Your feedback / bug description: ", typed)), wrap: TextWrap::Wrap)
                            Text(segments: Some(dimmed("- Environment info: ", environment_line)), wrap: TextWrap::Wrap)
                            Text(segments: Some(dimmed("- Recent error messages: ", errors.len().to_string())), wrap: TextWrap::Wrap)
                        }
                        View(margin_top: 1u32) {
                            Text(content: "Your description goes to the model to write the title. The issue at github.com/Haleclipse/CometixCode is created only when you submit it in your browser; opening the link sends the description, environment and error messages to github.com in its address.", color: inactive, wrap: TextWrap::Wrap)
                        }
                        View(margin_top: 1u32) {
                            Text(segments: Some({
                                vec![StyledSegment::new("Press "), enter.clone(), StyledSegment::new("to confirm and continue.")]
                            }), wrap: TextWrap::Wrap)
                        }
                    }
                }.into_any(),
                FeedbackStep::Submitting => element! {
                    View(flex_direction: FlexDirection::Row, column_gap: 1u32) {
                        Text(content: "Writing the issue title…")
                    }
                }.into_any(),
                FeedbackStep::Done => element! {
                    View(flex_direction: FlexDirection::Column) {
                        Text(content: "Your report is ready. It is not submitted yet.", color: success, wrap: TextWrap::Wrap)
                        View(margin_top: 1u32) {
                            Text(segments: Some({
                                vec![StyledSegment::new("Press "), enter.clone(), StyledSegment::new("to open your browser and draft a GitHub issue, or any other key to close.")]
                            }), wrap: TextWrap::Wrap)
                        }
                    }
                }.into_any(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feedback_redacts_sensitive_values_like_official() {
        let gcp_key = format!("AIza{}", "A".repeat(35));
        let input = format!(
            "api sk-ant-api03_abcdefghijklmnop x-api-key: secret authorization: Bearer token AWS_SECRET_ACCESS_KEY=abc GOOGLE_TOKEN=def AKIAABCDEFGHIJKLMNOP {gcp_key} service@test.iam.gserviceaccount.com password=hunter2"
        );
        let redacted = redact_sensitive_info(&input);
        assert!(!redacted.contains("sk-ant-api03"), "{redacted}");
        assert!(!redacted.contains("secret"), "{redacted}");
        assert!(!redacted.contains("Bearer token"), "{redacted}");
        assert!(!redacted.contains("AKIAABCDEFGHIJKLMNOP"), "{redacted}");
        assert!(!redacted.contains(&gcp_key), "{redacted}");
        assert!(
            !redacted.contains("service@test.iam.gserviceaccount.com"),
            "{redacted}"
        );
        assert!(!redacted.contains("hunter2"), "{redacted}");
        assert!(redacted.contains("[REDACTED_API_KEY]"), "{redacted}");
        assert!(redacted.contains("[REDACTED_TOKEN]"), "{redacted}");
    }

    #[test]
    fn feedback_github_issue_url_redacts_and_truncates() {
        let env = FeedbackIssueEnvironment {
            platform: "darwin".to_string(),
            terminal: "xterm-kitty".to_string(),
            version: Some("1.2.3".to_string()),
        };
        let errors = vec![FeedbackErrorLog {
            error: Some("authorization: Bearer token".to_string()),
            timestamp: Some("now".to_string()),
        }];
        let url = create_github_issue_url_with_env(
            "fb_123",
            "[Bug] sk-ant-api03_abcdefghijklmnop leaked",
            "description with x-api-key: secret",
            &sanitize_error_logs(&errors),
            &env,
        );
        assert!(url.starts_with("https://github.com/Haleclipse/CometixCode/issues/new?"));
        assert!(url.contains("labels=user-reported,bug"));
        assert!(url.contains("fb_123"));
        assert!(!url.contains("sk-ant"), "{url}");
        assert!(!url.contains("secret"), "{url}");
        assert!(!url.contains("token"), "{url}");

        let long = "x".repeat(10_000);
        let truncated = create_github_issue_url_with_env("fb", "title", &long, &[], &env);
        assert!(
            truncated.len() <= GITHUB_URL_LIMIT + 20,
            "len={}",
            truncated.len()
        );
        assert!(truncated.contains("Content%20was%20truncated"));
    }

    #[test]
    fn feedback_submit_is_explicitly_safe_disabled() {
        let result = futures::executor::block_on(submit_feedback_safe_disabled(
            FeedbackData::default(),
            false,
        ));
        assert!(!result.success);
        assert!(result.disabled_by_policy);
    }
}

#[cfg(test)]
mod phase_tp_c_tests {
    use super::*;
    use serde_json::json;

    /// CC `components/Feedback.tsx:66-78`, `:238-254`: `FeedbackData` mixes
    /// camelCase keys with one snake_case `message_count`, and
    /// `...(rawTranscriptJsonl && { rawTranscriptJsonl })` leaves an empty
    /// transcript out.
    #[test]
    fn feedback_data_carries_the_official_keys_like_official() {
        let data = FeedbackData {
            latest_assistant_message_id: Some("msg_1".to_string()),
            message_count: 3,
            datetime: "2026-12-18T00:00:00.000Z".to_string(),
            description: "d".to_string(),
            platform: "darwin".to_string(),
            git_repo: true,
            version: Some("2.1.88".to_string()),
            raw_transcript_jsonl: Some(String::new()),
        };
        let value = serde_json::to_value(&data).unwrap();
        assert_eq!(
            value,
            json!({
                "latestAssistantMessageId": "msg_1",
                "message_count": 3,
                "datetime": "2026-12-18T00:00:00.000Z",
                "description": "d",
                "platform": "darwin",
                "gitRepo": true,
                "version": "2.1.88"
            })
        );

        let with_transcript = FeedbackData {
            raw_transcript_jsonl: Some("{}\n".to_string()),
            ..data
        };
        let value = serde_json::to_value(&with_transcript).unwrap();
        assert_eq!(value["rawTranscriptJsonl"], "{}\n");
        assert_eq!(
            serde_json::from_value::<FeedbackData>(value).unwrap(),
            with_transcript
        );
    }
}
