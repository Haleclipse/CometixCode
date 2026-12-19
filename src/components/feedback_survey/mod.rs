//! Maps to: CC `components/FeedbackSurvey/FeedbackSurvey.tsx`,
//! `FeedbackSurveyView.tsx`, and `TranscriptSharePrompt.tsx`.
//!
//! Telemetry, GrowthBook, OTel, and transcript upload/network code are
//! intentionally not implemented in this UI boundary. State transitions and
//! submission side effects are represented by pure helpers and caller callbacks.

pub mod feedback_survey;
pub mod feedback_survey_view;
pub mod transcript_share_prompt;
pub mod use_debounced_digit_input;
pub mod utils;

use crate::constants::figures::BLACK_CIRCLE;
use iocraft::prelude::*;
pub use utils::{FeedbackSurveyResponse, FeedbackSurveyType, TranscriptShareResponse};

pub const DEFAULT_MESSAGE: &str = "How is Claude doing this session? (optional)";
pub const TRANSCRIPT_LEARN_MORE_URL: &str =
    "https://code.claude.com/docs/en/data-usage#session-quality-surveys";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackSurveyState {
    Closed,
    Open,
    Thanks,
    TranscriptPrompt,
    Submitting,
    Submitted,
}

impl Default for FeedbackSurveyState {
    fn default() -> Self {
        Self::Closed
    }
}

/// Maps to: CC `FeedbackSurveyView.tsx#isValidResponseInput`.
pub fn is_valid_response_input(input: &str) -> bool {
    matches!(input, "0" | "1" | "2" | "3")
}

/// Maps to: CC `TranscriptSharePrompt.tsx#isValidResponseInput`.
pub fn is_valid_transcript_response_input(input: &str) -> bool {
    matches!(input, "1" | "2" | "3")
}

/// Maps to: CC `FeedbackSurveyView.tsx#inputToResponse`.
pub fn feedback_response_from_input(input: &str) -> Option<FeedbackSurveyResponse> {
    match input {
        "0" => Some(FeedbackSurveyResponse::Dismissed),
        "1" => Some(FeedbackSurveyResponse::Bad),
        "2" => Some(FeedbackSurveyResponse::Fine),
        "3" => Some(FeedbackSurveyResponse::Good),
        _ => None,
    }
}

/// Maps to: CC `TranscriptSharePrompt.tsx#inputToResponse`.
pub fn transcript_response_from_input(input: &str) -> Option<TranscriptShareResponse> {
    match input {
        "1" => Some(TranscriptShareResponse::Yes),
        "2" => Some(TranscriptShareResponse::No),
        "3" => Some(TranscriptShareResponse::DontAskAgain),
        _ => None,
    }
}

/// Maps to: CC `FeedbackSurvey.tsx` open-state visibility guard.
pub fn feedback_survey_should_render_open(input_value: &str) -> bool {
    input_value.is_empty() || is_valid_response_input(input_value)
}

/// Maps to: CC `FeedbackSurvey.tsx` transcript-prompt visibility guard.
pub fn feedback_survey_should_render_transcript_prompt(input_value: &str) -> bool {
    input_value.is_empty() || is_valid_transcript_response_input(input_value)
}

#[derive(Default, Props)]
pub struct FeedbackSurveyViewProps<'a> {
    pub input_value: String,
    pub message: Option<String>,
    pub on_select: HandlerMut<'a, FeedbackSurveyResponse>,
}

/// The option label both prompts repeat (`FeedbackSurveyView.tsx:50-67`,
/// `TranscriptSharePrompt.tsx:57-69`): one wrapping `<Text>` holding the key
/// in `ansi:cyan` (SGR 36) and the label after it.
fn digit_option(key: &str, label: &str) -> Vec<StyledSegment> {
    let mut digit = StyledSegment::new(key);
    digit.styles.color = Some(Color::DarkCyan);
    vec![digit, StyledSegment::new(label)]
}

/// Maps to: CC `FeedbackSurveyView.tsx#FeedbackSurveyView`.
#[component]
pub fn FeedbackSurveyView<'a>(
    props: &mut FeedbackSurveyViewProps<'a>,
) -> impl Into<AnyElement<'static>> {
    let _ = &props.on_select;
    let message = props
        .message
        .clone()
        .unwrap_or_else(|| DEFAULT_MESSAGE.to_string());

    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
            View(flex_direction: FlexDirection::Row) {
                Text(content: "● ".to_string(), color: Color::DarkCyan, wrap: TextWrap::NoWrap)
                Text(content: message, weight: Weight::Bold, wrap: TextWrap::Wrap)
            }
            View(flex_direction: FlexDirection::Row, margin_left: 2u32) {
                View(width: 10u32) { Text(segments: Some(digit_option("1", ": Bad"))) }
                View(width: 10u32) { Text(segments: Some(digit_option("2", ": Fine"))) }
                View(width: 10u32) { Text(segments: Some(digit_option("3", ": Good"))) }
                View { Text(segments: Some(digit_option("0", ": Dismiss"))) }
            }
        }
    }
}

#[derive(Default, Props)]
pub struct TranscriptSharePromptProps<'a> {
    pub input_value: String,
    pub on_select: HandlerMut<'a, TranscriptShareResponse>,
}

/// Maps to: CC `TranscriptSharePrompt.tsx#TranscriptSharePrompt`.
#[component]
pub fn TranscriptSharePrompt<'a>(
    props: &mut TranscriptSharePromptProps<'a>,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let _ = &props.on_select;
    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
            View(flex_direction: FlexDirection::Row) {
                Text(content: format!("{BLACK_CIRCLE} "), color: Color::DarkCyan, wrap: TextWrap::NoWrap)
                Text(
                    content: "Can Anthropic look at your session transcript to help us improve Claude Code?".to_string(),
                    weight: Weight::Bold,
                    wrap: TextWrap::Wrap,
                )
            }
            View(margin_left: 2u32) {
                // CC `:49-52`: a `<Text dimColor>` whose two JSX lines join
                // with one space; it wraps.
                Text(
                    content: format!("Learn more: {TRANSCRIPT_LEARN_MORE_URL}"),
                    color: theme.inactive,
                )
            }
            View(flex_direction: FlexDirection::Row, margin_left: 2u32) {
                View(width: 10u32) { Text(segments: Some(digit_option("1", ": Yes"))) }
                View(width: 10u32) { Text(segments: Some(digit_option("2", ": No"))) }
                View { Text(segments: Some(digit_option("3", ": Don't ask again"))) }
            }
        }
    }
}

#[derive(Default, Props)]
pub struct FeedbackSurveyProps<'a> {
    pub state: FeedbackSurveyState,
    pub last_response: Option<FeedbackSurveyResponse>,
    pub input_value: String,
    pub message: Option<String>,
    pub has_transcript_select_handler: bool,
    pub on_request_feedback_available: bool,
    pub on_select: HandlerMut<'a, FeedbackSurveyResponse>,
    pub on_transcript_select: HandlerMut<'a, TranscriptShareResponse>,
}

/// Maps to: CC `FeedbackSurvey.tsx#FeedbackSurvey`.
#[component]
pub fn FeedbackSurvey<'a>(
    props: &mut FeedbackSurveyProps<'a>,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    match props.state {
        FeedbackSurveyState::Closed => element! { View(width: 0u32, height: 0u32) }.into_any(),
        FeedbackSurveyState::Thanks => element! {
            FeedbackSurveyThanks(
                last_response: props.last_response,
                on_request_feedback_available: props.on_request_feedback_available,
            )
        }
        .into_any(),
        FeedbackSurveyState::Submitted => element! {
            View(margin_top: 1u32) {
                // CC `:61-62` `<Text color="success">{'✓'} …`.
                Text(content: "✓ Thanks for sharing your transcript!", color: theme.success)
            }
        }
        .into_any(),
        FeedbackSurveyState::Submitting => element! {
            View(margin_top: 1u32) {
                // CC `:71` `<Text dimColor>`.
                Text(content: "Sharing transcript…", color: theme.inactive)
            }
        }
        .into_any(),
        FeedbackSurveyState::TranscriptPrompt => {
            if !props.has_transcript_select_handler
                || !feedback_survey_should_render_transcript_prompt(&props.input_value)
            {
                element! { View(width: 0u32, height: 0u32) }.into_any()
            } else {
                element! {
                    TranscriptSharePrompt(input_value: props.input_value.clone())
                }
                .into_any()
            }
        }
        FeedbackSurveyState::Open => {
            if !feedback_survey_should_render_open(&props.input_value) {
                element! { View(width: 0u32, height: 0u32) }.into_any()
            } else {
                element! {
                    FeedbackSurveyView(
                        input_value: props.input_value.clone(),
                        message: props.message.clone(),
                    )
                }
                .into_any()
            }
        }
    }
}

#[derive(Default, Props)]
pub struct FeedbackSurveyThanksProps {
    pub last_response: Option<FeedbackSurveyResponse>,
    pub on_request_feedback_available: bool,
}

/// Maps to: CC `FeedbackSurvey.tsx#FeedbackSurveyThanks`.
#[component]
pub fn FeedbackSurveyThanks(
    props: &FeedbackSurveyThanksProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let show_follow_up = props.on_request_feedback_available
        && props.last_response == Some(FeedbackSurveyResponse::Good);
    let feedback_command = "/feedback";
    // CC `:152-163`: each line is a `<Text dimColor>` (ThemedText's inactive
    // foreground) that wraps; the follow-up holds `<Text color="ansi:cyan">`,
    // ANSI cyan (SGR 36).
    let detail = if show_follow_up {
        let mut key = StyledSegment::new("1");
        key.styles.color = Some(Color::DarkCyan);
        element! {
            Text(segments: Some(vec![
                StyledSegment::new("(Optional) Press ["),
                key,
                // The JSX line `went well ` keeps its trailing space and
                // `{' · '}` brings its own, so CC prints two.
                StyledSegment::new(format!("] to tell us what went well  · {feedback_command}")),
            ]), color: theme.inactive)
        }
        .into_any()
    } else if props.last_response == Some(FeedbackSurveyResponse::Bad) {
        element! { Text(content: "Use /issue to report model behavior issues.", color: theme.inactive) }
            .into_any()
    } else {
        element! { Text(content: format!("Use {feedback_command} to share detailed feedback anytime."), color: theme.inactive) }
            .into_any()
    };

    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
            Text(content: "Thanks for the feedback!", color: theme.success)
            #(vec![detail])
        }
    }
}
