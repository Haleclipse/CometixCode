//! Maps to: CC
//! `components/permissions/AskUserQuestionPermissionRequest/QuestionNavigationBar.tsx`.

use super::use_multiple_choice_state::{AnswerValue, Question};
use crate::constants::figures::figures;
use crate::utils::theme::Theme;
use crate::utils::truncate::truncate_to_width;
use iocraft::prelude::*;
use iocraft::string_width;
use std::collections::BTreeMap;

#[derive(Default, Props)]
pub struct QuestionNavigationBarProps {
    pub questions: Vec<Question>,
    pub current_question_index: usize,
    pub answers: BTreeMap<String, AnswerValue>,
    pub hide_submit_tab: bool,
}

/// Maps to: CC `tabDisplayTexts` calculation.
pub fn tab_display_texts(
    questions: &[Question],
    current_question_index: usize,
    columns: usize,
    hide_submit_tab: bool,
) -> Vec<String> {
    let left_arrow = "← ";
    let right_arrow = " →";
    let submit_text = if hide_submit_tab {
        "".to_string()
    } else {
        format!(" {} Submit ", figures().tick)
    };
    let checkbox_width = 2usize;
    let padding_per_tab = 2usize;
    let fixed_width =
        string_width(left_arrow) + string_width(right_arrow) + string_width(submit_text.as_str());
    let available_for_tabs = columns.saturating_sub(fixed_width);

    let headers = questions
        .iter()
        .enumerate()
        .map(|(index, question)| {
            if question.header.is_empty() {
                format!("Q{}", index + 1)
            } else {
                question.header.clone()
            }
        })
        .collect::<Vec<_>>();

    // Terminal too narrow, fallback to minimal display (`:39-45`); the empty
    // texts give way to the headers where they are shown (`:108-109`).
    if available_for_tabs == 0 {
        return headers
            .iter()
            .enumerate()
            .map(|(index, header)| {
                if index == current_question_index {
                    header[..crate::utils::cursor::utf16_offset_to_byte(header, 3)].to_string()
                } else {
                    String::new()
                }
            })
            .collect();
    }

    let ideal_widths = headers
        .iter()
        .map(|header| checkbox_width + padding_per_tab + string_width(header.as_str()))
        .collect::<Vec<_>>();
    let total_ideal_width = ideal_widths.iter().sum::<usize>();
    if total_ideal_width <= available_for_tabs {
        return headers;
    }

    let current_header = headers
        .get(current_question_index)
        .cloned()
        .unwrap_or_default();
    let current_ideal_width =
        checkbox_width + padding_per_tab + string_width(current_header.as_str());
    let current_tab_width = current_ideal_width.min(available_for_tabs / 2);
    // CC halves without rounding (`availableForTabs / 2`), so an odd width
    // leaves the other tabs the half column less: rounded up here.
    let remaining_width =
        available_for_tabs - current_ideal_width.min(available_for_tabs.div_ceil(2));
    let other_tab_count = questions.len().saturating_sub(1);
    let min_width_per_tab = checkbox_width + padding_per_tab + 2;
    let width_per_other_tab = min_width_per_tab.max(remaining_width / other_tab_count.max(1));

    headers
        .iter()
        .enumerate()
        .map(|(index, header)| {
            let width = if index == current_question_index {
                current_tab_width
            } else {
                width_per_other_tab
            };
            let max_text_width = width.saturating_sub(checkbox_width + padding_per_tab);
            truncate_to_width(header, max_text_width)
        })
        .collect()
}

/// Maps to: CC `QuestionNavigationBar`.
#[component]
pub fn QuestionNavigationBar(
    props: &QuestionNavigationBarProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let (columns, _) = hooks.use_terminal_size();
    let tab_texts = tab_display_texts(
        &props.questions,
        props.current_question_index,
        columns as usize,
        props.hide_submit_tab,
    );
    let hide_arrows = props.questions.len() == 1 && props.hide_submit_tab;

    element! {
        View(flex_direction: FlexDirection::Row, margin_bottom: 1u32) {
            #(if hide_arrows { None } else { Some(element! {
                Text(content: "← ".to_string(), color: if props.current_question_index == 0 { Some(theme.inactive) } else { None }, wrap: TextWrap::NoWrap)
            })})
            #(props.questions.iter().enumerate().map(|(index, question)| {
                let is_selected = index == props.current_question_index;
                // CC :106 `!!answers[q.question]`.
                let is_answered = super::use_multiple_choice_state::answer_for(&props.answers, &question.question).is_some();
                let checkbox = if is_answered { figures().checkbox_on } else { figures().checkbox_off };
                let display = tab_texts.get(index).filter(|text| !text.is_empty()).cloned().unwrap_or_else(|| if question.header.is_empty() { format!("Q{}", index + 1) } else { question.header.clone() });
                element! {
                    Text(
                        content: format!(" {checkbox} {display} "),
                        background_color: if is_selected { Some(theme.permission) } else { None },
                        color: if is_selected { Some(theme.inverse_text) } else { None },
                        wrap: TextWrap::NoWrap,
                    )
                }
            }))
            #(if props.hide_submit_tab { None } else { Some(element! {
                Text(
                    content: format!(" {} Submit ", figures().tick),
                    background_color: if props.current_question_index == props.questions.len() { Some(theme.permission) } else { None },
                    color: if props.current_question_index == props.questions.len() { Some(theme.inverse_text) } else { None },
                    wrap: TextWrap::NoWrap,
                )
            })})
            #(if hide_arrows { None } else { Some(element! {
                Text(content: " →".to_string(), color: if props.current_question_index == props.questions.len() { Some(theme.inactive) } else { None }, wrap: TextWrap::NoWrap)
            })})
        }
    }
}
