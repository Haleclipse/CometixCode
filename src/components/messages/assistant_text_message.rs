//! Maps to: CC `components/messages/AssistantTextMessage.tsx`.

use crate::components::ctrl_o_to_expand::CtrlOToExpand;
use crate::components::interrupted_by_user::InterruptedByUser;
use crate::components::markdown::{Markdown, StreamingMarkdown};
use crate::components::message_response::MessageResponse;
use crate::components::messages::rate_limit_message::RateLimitMessage;
use crate::utils::messages::{NO_RESPONSE_REQUESTED, is_empty_message_text};
use crate::utils::process_env::JsTruthy;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

const BLACK_CIRCLE: &str = if cfg!(target_os = "macos") {
    "⏺"
} else {
    "●"
};
const MAX_API_ERROR_CHARS: usize = 1000;
const API_ERROR_MESSAGE_PREFIX: &str = "API Error";
const PROMPT_TOO_LONG_ERROR_MESSAGE: &str = "Prompt is too long";
const CREDIT_BALANCE_TOO_LOW_ERROR_MESSAGE: &str = "Credit balance is too low";
const INVALID_API_KEY_ERROR_MESSAGE: &str = "Not logged in · Please run /login";
const INVALID_API_KEY_ERROR_MESSAGE_EXTERNAL: &str = "Invalid API key · Fix external API key";
const ORG_DISABLED_ERROR_MESSAGE_ENV_KEY_WITH_OAUTH: &str = "Your ANTHROPIC_API_KEY belongs to a disabled organization · Unset the environment variable to use your subscription instead";
const ORG_DISABLED_ERROR_MESSAGE_ENV_KEY: &str = "Your ANTHROPIC_API_KEY belongs to a disabled organization · Update or unset the environment variable";
const TOKEN_REVOKED_ERROR_MESSAGE: &str = "OAuth token revoked · Please run /login";
const CUSTOM_OFF_SWITCH_MESSAGE: &str =
    "Opus is experiencing high load, please use /model to switch to Sonnet";
const API_TIMEOUT_ERROR_MESSAGE: &str = "Request timed out";
const ERROR_MESSAGE_USER_ABORT: &str = "API Error: Request was aborted.";

#[derive(Default, Props)]
pub struct AssistantTextMessageProps {
    pub content: String,
    pub add_margin: bool,
    pub should_show_dot: bool,
    pub verbose: bool,
}

#[component]
pub fn AssistantTextMessage(
    props: &AssistantTextMessageProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let text = props.content.as_str();

    if is_empty_message_text(text) || text == NO_RESPONSE_REQUESTED {
        return element! { View }.into_any();
    }

    if is_rate_limit_error_message(text) {
        return element! {
            RateLimitMessage(text: text.to_string(), hint: String::new(), add_margin: props.add_margin)
        }
        .into_any();
    }

    if text == ERROR_MESSAGE_USER_ABORT {
        return element! {
            MessageResponse(height: Some(1)) {
                InterruptedByUser
            }
        }
        .into_any();
    }

    if let Some((content, truncated)) = assistant_text_special_response(text, props.verbose) {
        if !truncated {
            return element! {
                MessageResponse(content: content, color: Some(theme.error))
            }
            .into_any();
        }
        // CC `:183-193`: the cut text, then `<CtrlOToExpand />` on its own
        // line in the same column.
        return element! {
            MessageResponse {
                View(flex_direction: FlexDirection::Column) {
                    Text(content: content, color: theme.error)
                    CtrlOToExpand
                }
            }
        }
        .into_any();
    }

    element! {
        View(
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::FLEX_START,
            margin_top: if props.add_margin { 1u32 } else { 0u32 },
            width: 100pct,
        ) {
            #(if props.should_show_dot {
                Some(element! {
                    View(min_width: 2u32, flex_shrink: 0.0f32) {
                        Text(content: BLACK_CIRCLE, color: theme.text, wrap: TextWrap::NoWrap)
                    }
                })
            } else {
                None
            })
            View(flex_direction: FlexDirection::Column, flex_grow: 1.0f32) {
                Markdown(content: props.content.clone())
            }
        }
    }
    .into_any()
}

#[derive(Default, Props)]
pub struct StreamingAssistantTextMessageProps {
    pub content: String,
    pub add_margin: bool,
}

/// Maps to: CC `components/Messages.tsx` streamingText sibling
/// (`StreamingMarkdown` under the assistant dot). This is a transient preview,
/// not a formal transcript row.
#[component]
pub fn StreamingAssistantTextMessage(
    props: &StreamingAssistantTextMessageProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    if props.content.is_empty() {
        return element! { View }.into_any();
    }

    element! {
        View(
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::FLEX_START,
            margin_top: if props.add_margin { 1u32 } else { 0u32 },
            width: 100pct,
        ) {
            View(min_width: 2u32, flex_shrink: 0.0f32) {
                Text(content: BLACK_CIRCLE, color: theme.text, wrap: TextWrap::NoWrap)
            }
            View(flex_direction: FlexDirection::Column, flex_grow: 1.0f32) {
                StreamingMarkdown(content: props.content.clone())
            }
        }
    }
    .into_any()
}

fn starts_with_api_error_prefix(text: &str) -> bool {
    text.starts_with(API_ERROR_MESSAGE_PREFIX) || text.starts_with("Please run /login · API Error")
}

fn is_rate_limit_error_message(text: &str) -> bool {
    [
        "You've hit your",
        "You've used",
        "You're now using extra usage",
        "You're close to",
        "You're out of extra usage",
    ]
    .into_iter()
    .any(|prefix| text.starts_with(prefix))
}

/// CC `AssistantTextMessage.tsx:181-191`: over `MAX_API_ERROR_CHARS` the text
/// is cut and ends in `…`; the second value says whether it was, which mounts
/// `<CtrlOToExpand />` below it (`:193`). Lengths are JS `.length` (UTF-16
/// code units); a cut between the halves of a surrogate pair drops the whole
/// character, where JS keeps the lone high half.
fn truncate_api_error(text: &str) -> (String, bool) {
    if text.encode_utf16().count() <= MAX_API_ERROR_CHARS {
        return (text.to_string(), false);
    }
    let mut taken = 0usize;
    let kept = text
        .chars()
        .take_while(|ch| {
            taken += ch.len_utf16();
            taken <= MAX_API_ERROR_CHARS
        })
        .collect::<String>();
    (format!("{kept}…"), true)
}

/// The error-coloured response text, and whether `<CtrlOToExpand />` follows
/// it (only a truncated API error).
fn assistant_text_special_response(text: &str, verbose: bool) -> Option<(String, bool)> {
    let response = match text {
        // CC `AssistantTextMessage.tsx:94-104`: the 1M upgrade, when there is
        // one, follows the advice.
        PROMPT_TOO_LONG_ERROR_MESSAGE => Some(format!(
            "Context limit reached · /compact or /clear to continue{}",
            crate::utils::model::context_window_upgrade_check::get_upgrade_message("warning")
                .map(|hint| format!(" · {hint}"))
                .unwrap_or_default()
        )),
        CREDIT_BALANCE_TOO_LOW_ERROR_MESSAGE => Some(
            "Credit balance too low · Add funds: https://platform.claude.com/settings/billing"
                .to_string(),
        ),
        INVALID_API_KEY_ERROR_MESSAGE
        | INVALID_API_KEY_ERROR_MESSAGE_EXTERNAL
        | ORG_DISABLED_ERROR_MESSAGE_ENV_KEY
        | ORG_DISABLED_ERROR_MESSAGE_ENV_KEY_WITH_OAUTH
        | TOKEN_REVOKED_ERROR_MESSAGE => Some(text.to_string()),
        API_TIMEOUT_ERROR_MESSAGE => Some(
            match crate::utils::process_env::var("API_TIMEOUT_MS").truthy() {
                Some(ms) => {
                    format!(
                        "{API_TIMEOUT_ERROR_MESSAGE} (API_TIMEOUT_MS={ms}ms, try increasing it)"
                    )
                }
                None => API_TIMEOUT_ERROR_MESSAGE.to_string(),
            },
        ),
        // CC `AssistantTextMessage.tsx:160-169`: names the default Sonnet
        // (`renderModelName(getDefaultSonnetModel())`).
        CUSTOM_OFF_SWITCH_MESSAGE => Some(format!(
            "We are experiencing high demand for Opus 4.\nTo continue immediately, use /model to switch to {} and continue coding.",
            crate::utils::model::model::render_model_name(
                &crate::utils::model::model::get_default_sonnet_model()
            )
        )),
        // CC `AssistantTextMessage.tsx:181` keys off the text alone; the
        // envelope's `isApiErrorMessage` plays no part in rendering, so an
        // API error whose copy lacks the prefix renders as ordinary text.
        _ if starts_with_api_error_prefix(text) => {
            return Some(if text == API_ERROR_MESSAGE_PREFIX {
                (
                    "API Error: Please wait a moment and try again.".to_string(),
                    false,
                )
            } else if verbose {
                (text.to_string(), false)
            } else {
                truncate_api_error(text)
            });
        }
        _ => None,
    };
    response.map(|text| (text, false))
}
