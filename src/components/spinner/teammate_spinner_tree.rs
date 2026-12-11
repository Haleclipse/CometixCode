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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::spinner::teammate_spinner_line::test_support::ExitOnceSized;
    use crate::tasks::in_process_teammate_task::InProcessTeammateTaskState;
    use crate::tasks::types::TaskState;
    use futures::StreamExt;
    use std::sync::Arc;

    fn teammate(name: &str, activity: &str) -> InProcessTeammateTaskState {
        let mut task =
            crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                name, name, "team",
            );
        task.progress = Some(crate::tasks::local_agent_task::AgentProgress {
            tool_use_count: 2,
            token_count: 4_200,
            last_activity: Some(crate::tasks::local_agent_task::ToolActivity {
                tool_name: "Read".to_string(),
                input: serde_json::Value::Null,
                activity_description: Some(activity.to_string()),
                is_search: false,
                is_read: false,
            }),
            recent_activities: Vec::new(),
            summary: None,
        });
        task
    }

    struct Seed {
        teammates: Vec<InProcessTeammateTaskState>,
        viewing: Option<&'static str>,
        show_preview: bool,
    }

    /// The tree as laid out in a 120-column terminal.
    fn render_tree(seed: Seed, props: TeammateSpinnerTreeProps) -> String {
        let mut initial = crate::state::app_state_store::AppState::default();
        for task in seed.teammates {
            Arc::make_mut(&mut initial.tasks).insert(
                task.task_id.clone(),
                Arc::new(TaskState::InProcessTeammate(task)),
            );
        }
        initial.viewing_agent_task_id = seed.viewing.map(str::to_string);
        initial.show_teammate_message_preview = seed.show_preview;
        let store = crate::state::store::AppStore::new(initial, None);
        futures::executor::block_on(async move {
            element! {
                ContextProvider(value: Context::owned(store)) {
                    ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                        ExitOnceSized(width: 120u16) {
                            TeammateSpinnerTree(
                                selected_index: props.selected_index,
                                is_in_selection_mode: props.is_in_selection_mode,
                                all_idle: props.all_idle,
                                leader_verb: props.leader_verb,
                                leader_token_count: props.leader_token_count,
                                leader_idle_text: props.leader_idle_text,
                            )
                        }
                    }
                }
            }
            .mock_terminal_render_loop(MockTerminalConfig::default().with_size(120, 12))
            .map(|canvas| canvas.to_string())
            .collect::<Vec<_>>()
            .await
            .pop()
            .expect("a frame")
        })
    }

    #[test]
    fn the_tree_renders_the_leader_teammate_and_hide_rows() {
        let text = render_tree(
            Seed {
                teammates: vec![
                    teammate("runner", "Running tests"),
                    teammate("reviewer", "Reviewing diff"),
                ],
                viewing: Some("reviewer"),
                show_preview: false,
            },
            TeammateSpinnerTreeProps {
                selected_index: Some(-1),
                is_in_selection_mode: true,
                leader_verb: Some("Thinking".to_string()),
                leader_token_count: Some(1_200),
                ..Default::default()
            },
        );

        assert!(text.contains("❯╒═ team-lead: Thinking…"), "canvas=\n{text}");
        assert!(text.contains(" · 1.2k tokens"), "canvas=\n{text}");
        assert!(text.contains(TEAMMATE_SELECT_HINT), "canvas=\n{text}");
        assert!(text.contains(" · enter to view"), "canvas=\n{text}");
        // CC `getRunningTeammatesSorted`: by name, so reviewer comes first.
        let reviewer = text.find("╞═ @reviewer").expect("reviewer row");
        let runner = text.find("├─ @runner: Running tests…").expect("runner row");
        assert!(reviewer < runner, "canvas=\n{text}");
        assert!(text.contains("└─ hide"), "canvas=\n{text}");
    }

    /// CC `:74-81`: the backgrounded leader's verb always gets an ellipsis
    /// appended, and without a verb the idle text shows; a foregrounded leader
    /// shows neither.
    #[test]
    fn the_leader_row_shows_its_verb_or_idle_text_only_when_backgrounded() {
        let seed = || Seed {
            teammates: vec![teammate("runner", "Running tests")],
            viewing: Some("runner"),
            show_preview: false,
        };
        let text = render_tree(
            seed(),
            TeammateSpinnerTreeProps {
                leader_verb: Some("Compacting conversation…".to_string()),
                ..Default::default()
            },
        );
        assert!(
            text.contains("┌─ team-lead: Compacting conversation……"),
            "canvas=\n{text}"
        );

        let text = render_tree(
            seed(),
            TeammateSpinnerTreeProps {
                leader_idle_text: Some("Idle".to_string()),
                ..Default::default()
            },
        );
        assert!(text.contains("┌─ team-lead: Idle"), "canvas=\n{text}");

        let text = render_tree(
            Seed {
                viewing: None,
                ..seed()
            },
            TeammateSpinnerTreeProps {
                leader_verb: Some("Thinking".to_string()),
                ..Default::default()
            },
        );
        assert!(text.contains("╒═ team-lead · "), "canvas=\n{text}");
        assert!(!text.contains("Thinking"), "canvas=\n{text}");
        // Out of selection mode the last teammate closes the tree.
        assert!(
            text.contains("└─ @runner: Running tests…"),
            "canvas=\n{text}"
        );
        assert!(!text.contains("hide"), "canvas=\n{text}");
    }

    #[test]
    fn the_tree_reads_the_preview_toggle_and_running_teammates_from_app_state() {
        let mut previewed = teammate("previewed", "Writing");
        previewed.messages = vec![crate::types::message::Message::Assistant(
            crate::types::message::AssistantMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::AssistantContent::Text(
                    "checked permissions".to_string().into(),
                )],
                model: None,
                stop_reason: None,
                usage: None,
            },
        )];
        let mut finished = teammate("finished", "Done");
        finished.status = "completed".to_string();
        let text = render_tree(
            Seed {
                teammates: vec![previewed, finished],
                viewing: None,
                show_preview: true,
            },
            TeammateSpinnerTreeProps::default(),
        );
        assert!(text.contains("checked permissions"), "canvas=\n{text}");
        assert!(!text.contains("@finished"), "canvas=\n{text}");

        let text = render_tree(
            Seed {
                teammates: vec![],
                viewing: None,
                show_preview: false,
            },
            TeammateSpinnerTreeProps::default(),
        );
        assert!(!text.contains("team-lead"), "canvas=\n{text}");
    }

    #[test]
    fn token_stats_use_compact_numbers() {
        let mut large = teammate("large", "Indexing repository");
        large.progress.as_mut().expect("progress").token_count = 999_999;
        let text = render_tree(
            Seed {
                teammates: vec![large],
                viewing: None,
                show_preview: false,
            },
            TeammateSpinnerTreeProps {
                leader_token_count: Some(999_999),
                ..Default::default()
            },
        );
        assert!(text.contains("team-lead · 1.0m tokens"), "canvas=\n{text}");
        assert!(
            text.contains("@large: Indexing repository… · 2 tool uses · 1.0m tokens"),
            "canvas=\n{text}"
        );
        assert!(!text.contains("999,999 tokens"), "canvas=\n{text}");
    }

    /// CC `:83-88`: a zero leader token count shows no stats; CC `:115-130`:
    /// the selected hide row.
    #[test]
    fn no_leader_tokens_at_zero_and_the_selected_hide_row() {
        let text = render_tree(
            Seed {
                teammates: vec![teammate("runner", "Running tests")],
                viewing: None,
                show_preview: false,
            },
            TeammateSpinnerTreeProps {
                selected_index: Some(1),
                is_in_selection_mode: true,
                leader_token_count: Some(0),
                ..Default::default()
            },
        );
        assert!(
            text.contains("╒═ team-lead · shift + ↑/↓ to select"),
            "canvas=\n{text}"
        );
        assert!(!text.contains("tokens ·"), "canvas=\n{text}");
        assert!(
            text.contains("❯╘═ hide · enter to collapse"),
            "canvas=\n{text}"
        );
    }
}
