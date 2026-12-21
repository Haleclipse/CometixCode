//! Maps to: CC `components/SkillImprovementSurvey.tsx`.

use crate::constants::figures::{BLACK_CIRCLE, BULLET_OPERATOR};
use crate::utils::string_utils::normalize_full_width_digits;
use iocraft::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillUpdate {
    pub change: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillImprovementSurveyResponse {
    Good,
    Dismissed,
}

impl SkillImprovementSurveyResponse {
    pub fn as_official_str(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Dismissed => "dismissed",
        }
    }
}

#[derive(Default, Props)]
pub struct SkillImprovementSurveyProps {
    pub is_open: bool,
    pub skill_name: String,
    pub updates: Vec<SkillUpdate>,
    pub input_value: String,
}

/// Maps to: CC `FeedbackSurveyView.tsx#isValidResponseInput`.
pub fn is_valid_feedback_response_input(input: &str) -> bool {
    matches!(input, "0" | "1" | "2" | "3")
}

/// Maps to: CC `SkillImprovementSurvey.tsx#isValidInput`.
pub fn is_valid_skill_improvement_input(input: &str) -> bool {
    matches!(input, "0" | "1")
}

/// Maps to: CC `SkillImprovementSurvey.tsx` outer visibility guards.
pub fn skill_improvement_survey_should_render(is_open: bool, input_value: &str) -> bool {
    is_open && (input_value.is_empty() || is_valid_feedback_response_input(input_value))
}

/// Maps to: CC `SkillImprovementSurveyView` input effect: 1 => good/apply,
/// 0 => dismissed.
pub fn skill_improvement_survey_response_from_input(
    initial_input_value: &str,
    input_value: &str,
) -> Option<(String, SkillImprovementSurveyResponse)> {
    if input_value == initial_input_value || input_value.is_empty() {
        return None;
    }
    let last_char = input_value.chars().last()?.to_string();
    let normalized = normalize_full_width_digits(&last_char);
    if !is_valid_skill_improvement_input(&normalized) {
        return None;
    }
    let mut next_input = input_value.to_string();
    next_input.pop();
    let response = if normalized == "1" {
        SkillImprovementSurveyResponse::Good
    } else {
        SkillImprovementSurveyResponse::Dismissed
    };
    Some((next_input, response))
}

/// Maps to: CC `components/SkillImprovementSurvey.tsx#SkillImprovementSurvey`.
#[component]
pub fn SkillImprovementSurvey(
    props: &SkillImprovementSurveyProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    if !skill_improvement_survey_should_render(props.is_open, &props.input_value) {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    }

    // CC `:92` `<Text dimColor>` is ThemedText: the `inactive` foreground,
    // not SGR dim.
    let inactive = hooks
        .try_use_context::<crate::utils::theme::Theme>()
        .map(|theme| theme.inactive)
        .unwrap_or_else(|| crate::utils::theme::current().inactive);
    let updates = props.updates.clone();
    // CC `:98-109`: each choice is one `<Text>` flow with the cyan key
    // nested inside it.
    let choice = |key: &str, label: &str| {
        let mut key = StyledSegment::new(key);
        key.styles.color = Some(Color::Cyan);
        vec![key, StyledSegment::new(label)]
    };

    // CC `:83-88`: two default-`wrap` Texts in a row. Only the title shrinks
    // (PORTING `Ink row box holding wrapping text`); the circle keeps its
    // width.
    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
            View(flex_direction: FlexDirection::Row) {
                View(flex_shrink: 0.0f32) {
                    Text(content: format!("{BLACK_CIRCLE} "), color: Color::Cyan)
                }
                Text(content: format!("Skill improvement suggested for \"{}\"", props.skill_name), weight: Weight::Bold, wrap: TextWrap::Wrap)
            }
            View(flex_direction: FlexDirection::Column, margin_left: 2u32) {
                #(updates.into_iter().map(|update| element! {
                    Text(content: format!("{BULLET_OPERATOR} {}", update.change), color: inactive, wrap: TextWrap::Wrap)
                }).collect::<Vec<_>>())
            }
            View(flex_direction: FlexDirection::Row, margin_left: 2u32, margin_top: 1u32) {
                View(width: 12u32, flex_direction: FlexDirection::Row) {
                    Text(segments: Some(choice("1", ": Apply")), wrap: TextWrap::Wrap)
                }
                View(width: 14u32, flex_direction: FlexDirection::Row) {
                    Text(segments: Some(choice("0", ": Dismiss")), wrap: TextWrap::Wrap)
                }
            }
        }
    }
    .into_any()
}
