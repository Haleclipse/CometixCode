//! Maps to: CC `components/Spinner/TeammateSpinnerTree.tsx`.

use crate::components::spinner::teammate_select_hint::TEAMMATE_SELECT_HINT;
use crate::components::spinner::teammate_spinner_line::TeammateSpinnerLine;
use crate::constants::figures::figures;
use crate::utils::format::format_number;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct TeammateSpinnerTreeProps {
    /// `-1` is the leader row, the teammate count is the hide row.
    pub selected_index: Option<i32>,
    pub is_in_selection_mode: bool,
    pub all_idle: bool,
    /// Leader's active verb (when leader is actively processing).
    pub leader_verb: Option<String>,
    /// Leader's token count (when leader is actively processing).
    pub leader_token_count: Option<usize>,
    /// Leader's idle status text (when leader is idle).
    pub leader_idle_text: Option<String>,
}

/// Maps to: CC `TeammateSpinnerTree` (`:22-113`): reads the running teammates,
/// the viewed task and the preview toggle from AppState, and renders the
/// leader row, one `TeammateSpinnerLine` per teammate, and the hide row while
/// selecting.
#[component]
pub fn TeammateSpinnerTree(
    props: &TeammateSpinnerTreeProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let tasks = crate::state::app_state::use_app_state(&mut hooks, |state| state.tasks.clone());
    let viewing_agent_task_id = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state.viewing_agent_task_id.clone()
    });
    let show_teammate_message_preview =
        crate::state::app_state::use_app_state(&mut hooks, |state| {
            state.show_teammate_message_preview
        });
    let theme = *hooks.use_context::<Theme>();

    let teammate_tasks =
        crate::tasks::in_process_teammate_task::get_running_teammates_sorted(&tasks)
            .into_iter()
            .filter_map(|teammate| tasks.get(&teammate.task_id).cloned())
            .collect::<Vec<_>>();

    // Don't render if no running teammates.
    if teammate_tasks.is_empty() {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    }

    // Leader highlighting follows the teammates': foregrounded or selected.
    let is_in_selection_mode = props.is_in_selection_mode;
    let is_leader_foregrounded = viewing_agent_task_id.is_none();
    let is_leader_selected = is_in_selection_mode && props.selected_index == Some(-1);
    let is_leader_highlighted = is_leader_foregrounded || is_leader_selected;
    let leader_weight = if is_leader_highlighted {
        Weight::Bold
    } else {
        Weight::Normal
    };
    let is_hide_selected =
        is_in_selection_mode && props.selected_index == Some(teammate_tasks.len() as i32);
    // CC `leaderVerb &&` / `leaderIdleText &&`: an empty string is no text.
    let leader_verb = props.leader_verb.clone().filter(|verb| !verb.is_empty());
    let leader_idle_text = props
        .leader_idle_text
        .clone()
        .filter(|text| !text.is_empty());
    let leader_status = if is_leader_foregrounded {
        None
    } else if let Some(verb) = leader_verb {
        Some(format!(": {verb}…"))
    } else {
        leader_idle_text.map(|text| format!(": {text}"))
    };
    let leader_tokens = props.leader_token_count.filter(|count| *count > 0);
    let teammate_count = teammate_tasks.len();

    element! {
        View(flex_direction: FlexDirection::Column, margin_top: 1u32) {
            // Leader row — always visible, `┌─` encloses the tree. CC gives it
            // no width gating: past the terminal's width (backgrounded and
            // selected, about 73 columns plus the verb) Yoga wraps its texts,
            // where this row is clipped.
            View(flex_direction: FlexDirection::Row, padding_left: 3u32, height: 1u32, overflow: Overflow::Hidden) {
                Text(content: if is_leader_selected { figures().pointer } else { " " }, color: is_leader_selected.then_some(theme.suggestion), weight: leader_weight, wrap: TextWrap::NoWrap)
                Text(content: if is_leader_highlighted { "╒═ " } else { "┌─ " }, color: (!is_leader_highlighted).then_some(theme.inactive), weight: leader_weight, wrap: TextWrap::NoWrap)
                Text(content: "team-lead", color: if is_leader_selected { theme.suggestion } else { theme.agent_cyan }, weight: leader_weight, wrap: TextWrap::NoWrap)
                #(leader_status.map(|status| element! {
                    Text(content: status, color: theme.inactive, wrap: TextWrap::NoWrap)
                }))
                #(leader_tokens.map(|tokens| element! {
                    Text(content: format!(" · {} tokens", format_number(tokens as u64)), color: (!is_leader_highlighted).then_some(theme.inactive), wrap: TextWrap::NoWrap)
                }))
                #(is_leader_highlighted.then(|| element! {
                    Text(content: format!(" · {TEAMMATE_SELECT_HINT}"), color: theme.inactive, wrap: TextWrap::NoWrap)
                }))
                #((is_leader_selected && !is_leader_foregrounded).then(|| element! {
                    Text(content: " · enter to view", color: theme.inactive, wrap: TextWrap::NoWrap)
                }))
            }
            #(teammate_tasks.into_iter().enumerate().map(|(index, teammate)| {
                let is_foregrounded = viewing_agent_task_id.as_deref() == Some(teammate.id());
                element! {
                    TeammateSpinnerLine(
                        key: teammate.id().to_string(),
                        teammate: Some(teammate.clone()),
                        is_last: !is_in_selection_mode && index + 1 == teammate_count,
                        is_selected: is_in_selection_mode && props.selected_index == Some(index as i32),
                        is_foregrounded: is_foregrounded,
                        all_idle: props.all_idle,
                        show_preview: show_teammate_message_preview,
                    )
                }
            }))
            // Hide row — only while selecting.
            #(is_in_selection_mode.then(|| element! { HideRow(is_selected: is_hide_selected) }))
        }
    }
    .into_any()
}

#[derive(Default, Props)]
struct HideRowProps {
    is_selected: bool,
}

/// Maps to: CC `HideRow` (`:115-130`).
#[component]
fn HideRow(props: &HideRowProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    let is_selected = props.is_selected;
    let weight = if is_selected {
        Weight::Bold
    } else {
        Weight::Normal
    };
    element! {
        View(flex_direction: FlexDirection::Row, padding_left: 3u32, height: 1u32, overflow: Overflow::Hidden) {
            Text(content: if is_selected { figures().pointer } else { " " }, color: is_selected.then_some(theme.suggestion), weight: weight, wrap: TextWrap::NoWrap)
            Text(content: if is_selected { "╘═ " } else { "└─ " }, color: (!is_selected).then_some(theme.inactive), weight: weight, wrap: TextWrap::NoWrap)
            Text(content: "hide", color: (!is_selected).then_some(theme.inactive), weight: weight, wrap: TextWrap::NoWrap)
            #(is_selected.then(|| element! {
                Text(content: " · enter to collapse", color: theme.inactive, wrap: TextWrap::NoWrap)
            }))
        }
    }
}
