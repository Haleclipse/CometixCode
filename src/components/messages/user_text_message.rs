//! Maps to: CC `components/messages/UserTextMessage.tsx`.
//! Important: official Claude Code keeps user text blocks as raw text and lets
//! this component dispatch only on explicit XML markers. Do not reinterpret
//! arbitrary prompts that merely start with `/` or `$`; those are still normal
//! user prompts unless they were recorded with command/bash tags.

use super::user_agent_notification_message::UserAgentNotificationMessage;
use super::user_bash_input_message::UserBashInputMessage;
use super::user_bash_output_message::UserBashOutputMessage;
use super::user_channel_message::UserChannelMessage;
use super::user_command_message::UserCommandMessage;
use super::user_local_command_output_message::UserLocalCommandOutputMessage;
use super::user_memory_input_message::UserMemoryInputMessage;
use super::user_plan_message::UserPlanMessage;
use super::user_prompt_message::UserPromptMessage;
use super::user_resource_update_message::UserResourceUpdateMessage;
use super::user_teammate_message::UserTeammateMessage;
use crate::components::interrupted_by_user::InterruptedByUser;
use crate::components::message_response::MessageResponse;
// Maps to: CC UserTextMessage.tsx — tags come from constants/xml. (CC spells
// bash-stdout / bash-stderr / local-command-stdout / local-command-stderr /
// bash-input as literals there; all live in constants/xml.ts, so they are
// imported alongside.)
use crate::constants::xml::{
    BASH_INPUT_TAG, BASH_STDERR_TAG, BASH_STDOUT_TAG, COMMAND_ARGS_TAG, COMMAND_MESSAGE_TAG,
    FORK_BOILERPLATE_TAG, FORK_DIRECTIVE_PREFIX, LOCAL_COMMAND_CAVEAT_TAG,
    LOCAL_COMMAND_STDERR_TAG, LOCAL_COMMAND_STDOUT_TAG, TASK_NOTIFICATION_TAG,
    TEAMMATE_MESSAGE_TAG, TICK_TAG,
};
use crate::utils::messages::{INTERRUPT_MESSAGE, INTERRUPT_MESSAGE_FOR_TOOL_USE, extract_tag};
use iocraft::prelude::*;

const NO_CONTENT_MESSAGE: &str = "(no content)";

#[derive(Default, Props)]
pub struct UserTextMessageProps {
    pub content: String,
    /// CC `UserTextMessage.tsx:35` `planContent?: string` — the envelope's
    /// `UserMessage.planContent`, rendered before any tag dispatch.
    pub plan_content: Option<String>,
    pub add_margin: bool,
    pub verbose: bool,
    pub is_transcript_mode: bool,
    /// CC `UserTextMessage.tsx:37` `timestamp?: string`: the message's ISO
    /// timestamp, which the plain prompt branch hands on (`:194`).
    pub timestamp: Option<String>,
}

#[component]
pub fn UserTextMessage(props: &UserTextMessageProps) -> impl Into<AnyElement<'static>> {
    let text = props.content.as_str();

    if text.trim() == NO_CONTENT_MESSAGE {
        return element! { View }.into_any();
    }

    // CC UserTextMessage.tsx:53-54: planContent renders before the tag
    // dispatch (but after the NO_CONTENT early-out above).
    if let Some(plan_content) = props.plan_content.as_ref().filter(|plan| !plan.is_empty()) {
        return element! {
            UserPlanMessage(content: plan_content.clone(), add_margin: props.add_margin)
        }
        .into_any();
    }

    if extract_tag(text, TICK_TAG).is_some()
        || text.contains(&format!("<{LOCAL_COMMAND_CAVEAT_TAG}>"))
    {
        return element! { View }.into_any();
    }

    // CC `UserTextMessage.tsx:67-72`.
    if starts_with_tag(text, BASH_STDOUT_TAG) || starts_with_tag(text, BASH_STDERR_TAG) {
        return element! {
            UserBashOutputMessage(content: text.to_string(), verbose: props.verbose)
        }
        .into_any();
    }

    if starts_with_tag(text, LOCAL_COMMAND_STDOUT_TAG)
        || starts_with_tag(text, LOCAL_COMMAND_STDERR_TAG)
    {
        let stdout = extract_tag(text, LOCAL_COMMAND_STDOUT_TAG).unwrap_or_default();
        let stderr = extract_tag(text, LOCAL_COMMAND_STDERR_TAG).unwrap_or_default();
        let mut parts = Vec::new();
        if !stdout.trim().is_empty() {
            parts.push(stdout.trim().to_string());
        }
        if !stderr.trim().is_empty() {
            parts.push(stderr.trim().to_string());
        }
        return element! {
            UserLocalCommandOutputMessage(
                output: parts.join("\n"),
                is_error: !stderr.trim().is_empty(),
                add_margin: props.add_margin,
            )
        }
        .into_any();
    }

    // CC `UserTextMessage.tsx:82-92`.
    if text == INTERRUPT_MESSAGE || text == INTERRUPT_MESSAGE_FOR_TOOL_USE {
        return element! {
            MessageResponse(height: Some(1)) {
                InterruptedByUser
            }
        }
        .into_any();
    }

    // CC `UserTextMessage.tsx:111-113`: dispatched on a case-sensitive
    // `includes`; `UserBashInputMessage` returns null when `extractTag`
    // finds nothing (`UserBashInputMessage.tsx:15-18`).
    if text.contains(&format!("<{BASH_INPUT_TAG}>")) {
        let Some(input) = extract_tag(text, BASH_INPUT_TAG) else {
            return element! { View }.into_any();
        };
        return element! {
            UserBashInputMessage(command: input, add_margin: props.add_margin)
        }
        .into_any();
    }

    // CC `:116-118`, and `UserCommandMessage.tsx:17-23`'s null.
    if text.contains(&format!("<{COMMAND_MESSAGE_TAG}>")) {
        let Some(command) = extract_tag(text, COMMAND_MESSAGE_TAG) else {
            return element! { View }.into_any();
        };
        let args = extract_tag(text, COMMAND_ARGS_TAG).unwrap_or_default();
        return element! {
            UserCommandMessage(command: command, args: args, add_margin: props.add_margin)
        }
        .into_any();
    }

    if text.contains("<user-memory-input>") {
        return element! {
            UserMemoryInputMessage(text: text.to_string(), add_margin: props.add_margin)
        }
        .into_any();
    }

    // No closing `>`: the tag may carry attributes, matching CC's
    // `includes(`<${TASK_NOTIFICATION_TAG}`)`.
    if text.contains(&format!("<{TASK_NOTIFICATION_TAG}")) {
        // CC hands the whole param to `UserAgentNotificationMessage`, which
        // extracts summary/status itself and returns null without a summary —
        // no invented fallback copy here.
        return element! {
            UserAgentNotificationMessage(text: text.to_string(), add_margin: props.add_margin)
        }
        .into_any();
    }

    if text.contains("<mcp-resource-update") || text.contains("<mcp-polling-update") {
        return element! {
            UserResourceUpdateMessage(content: text.to_string(), add_margin: props.add_margin)
        }
        .into_any();
    }

    // Maps to: CC `UserTextMessage.tsx:151-162`. The gate is the RAW build
    // feature (`feature('FORK_SUBAGENT')`), not `isForkSubagentEnabled()` —
    // CC's own comment there says the tag literal is inlined "so the import
    // doesn't ship in external builds where feature('FORK_SUBAGENT') is
    // false", i.e. it is a build-time dead-code gate. A transcript can be
    // replayed in a session whose runtime vetoes (coordinator /
    // non-interactive) differ from the one that produced it, so the renderer
    // must not consult them.
    if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::ForkSubagent,
    ) && text.contains(&format!("<{FORK_BOILERPLATE_TAG}>"))
    {
        return element! {
            UserPromptMessage(
                content: collapse_fork_boilerplate(text),
                add_margin: props.add_margin,
                is_transcript_mode: props.is_transcript_mode,
            )
        }
        .into_any();
    }

    if text.contains(&format!("<{TEAMMATE_MESSAGE_TAG}")) {
        return element! {
            UserTeammateMessage(
                sender: "teammate".to_string(),
                content: text.to_string(),
                add_margin: props.add_margin,
                is_transcript_mode: props.is_transcript_mode,
            )
        }
        .into_any();
    }

    if text.contains("<channel ") {
        let source = extract_attr(text, "source").unwrap_or_else(|| "channel".to_string());
        let content = extract_tag(text, "channel").unwrap_or_default();
        return element! {
            UserChannelMessage(source: source, content: content.trim().to_string(), add_margin: props.add_margin)
        }
        .into_any();
    }

    element! {
        UserPromptMessage(
            content: props.content.clone(),
            add_margin: props.add_margin,
            is_transcript_mode: props.is_transcript_mode,
            timestamp: props.timestamp.clone(),
        )
    }
    .into_any()
}

/// Stands in for CC `components/messages/UserForkBoilerplateMessage.tsx`.
///
/// APPROXIMATION, deliberate. That component has NO source in `../rebuild` —
/// `UserTextMessage.tsx:157-158` `require()`s it, and the file is absent, so
/// there is no body to port and none is invented here. What IS in CC source is
/// its observable contract, stated twice:
///
/// - `constants/xml.ts:60-62`: the tag "wraps the rules/format boilerplate in a
///   fork child's first message. Lets the transcript renderer collapse the
///   boilerplate and show only the directive."
/// - `constants/xml.ts:64-66`: `FORK_DIRECTIVE_PREFIX` is the "prefix before
///   the directive text, stripped by the renderer. Keep in sync across
///   buildChildMessage (generates) and UserForkBoilerplateMessage (parses)."
/// - `UserTextMessage.tsx:151-152`: "collapse the rules/format boilerplate,
///   show only the directive."
///
/// So the two text transforms are CC-specified: drop the `<fork-boilerplate>`
/// element, strip `FORK_DIRECTIVE_PREFIX`. Only the PRESENTATION of the
/// remainder is unknown, and this port invents nothing there either — the
/// residual directive goes to [`UserPromptMessage`], the very component the
/// same text reaches when the branch is not taken. A future scout with the real
/// component may find extra chrome (a collapsed-lines hint, a distinct label);
/// that is the open half of this seam. What is NOT open: rendering the 30-line
/// rules block verbatim, which is the one thing CC's source rules out.
///
/// Input shape is `forkSubagent.ts#buildChildMessage` exactly (the fork child's
/// first user text block). A message carrying the opening tag without a closing
/// one is not a shape CC produces; it is returned untouched rather than
/// swallowed.
fn collapse_fork_boilerplate(text: &str) -> String {
    let close = format!("</{FORK_BOILERPLATE_TAG}>");
    let Some(close_at) = text.find(&close) else {
        return text.to_string();
    };
    let directive = text[close_at + close.len()..].trim_start();
    directive
        .strip_prefix(FORK_DIRECTIVE_PREFIX)
        .unwrap_or(directive)
        .to_string()
}

/// CC `param.text.startsWith('<tag')` (`UserTextMessage.tsx:68-69`,
/// `:76-77`) — no trim.
fn starts_with_tag(text: &str, tag: &str) -> bool {
    text.starts_with(&format!("<{tag}"))
}

fn extract_attr(text: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=\"");
    let start = text.find(&needle)? + needle.len();
    let end = text[start..].find('"')? + start;
    Some(text[start..end].to_string())
}
