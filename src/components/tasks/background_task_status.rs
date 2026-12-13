//! Maps to: CC `components/tasks/BackgroundTaskStatus.tsx`.
//!
//! The footer's tasks pill: while every running background task is an
//! in-process teammate (or one is viewed) and the teammate tree is folded,
//! a pill per agent — `@main` first — with the selected and viewed ones
//! marked; otherwise one summary pill.
//!
//! CC's pills also open the dialog or a teammate on a mouse click and light
//! up under the pointer; the inline footer here takes no mouse input.

use super::task_status_utils::{FooterTaskProjection, should_hide_tasks_footer};
use crate::state::app_state_store::ExpandedView;
use crate::tasks::pill_label::{PillTask, get_pill_label, pill_needs_cta, pill_task};
use crate::utils::theme::{Theme, ThemeColorKey};
use iocraft::prelude::*;
use unicode_width::UnicodeWidthStr;

/// Maps to: CC `:29-35` props, less `onOpenDialog` (a click handler).
#[derive(Default, Props)]
pub struct BackgroundTaskStatusProps {
    pub tasks_selected: bool,
    pub is_viewing_teammate: bool,
    pub teammate_footer_index: usize,
    pub is_leader_idle: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct TeammateEntry {
    name: String,
    color: Option<ThemeColorKey>,
    is_idle: bool,
    task_id: String,
}

/// What the component reads of `AppState.tasks`: CC subscribes to the whole
/// map (`:46`) and derives these with `useMemo`.
#[derive(Clone, Debug, PartialEq)]
struct TaskStatusProjection {
    /// CC `:49-58` `runningTasks`, as pills.
    running_tasks: Vec<PillTask>,
    /// Whether every running task is an in-process teammate (`:63-66`).
    running_all_teammates: bool,
    /// CC `:69-80` — the running teammates, by `agentName.localeCompare`.
    teammate_entries: Vec<TeammateEntry>,
    /// The tasks as `shouldHideTasksFooter` reads them (`:191`).
    footer_tasks: Vec<FooterTaskProjection>,
}

fn task_status_projection(
    tasks: &std::collections::BTreeMap<String, std::sync::Arc<crate::tasks::types::TaskState>>,
) -> TaskStatusProjection {
    let is_internal = crate::utils::build_profile::build_audience().is_internal();
    let running = tasks
        .values()
        .filter(|task| {
            crate::tasks::types::is_background_task(task)
                && !(is_internal && crate::tasks::local_agent_task::is_panel_agent_task(task))
        })
        .collect::<Vec<_>>();
    let mut teammates = running
        .iter()
        .filter_map(|task| {
            crate::tasks::in_process_teammate_task::is_in_process_teammate_task(task)
        })
        .collect::<Vec<_>>();
    teammates.sort_by(|a, b| {
        crate::tools::grep_tool::javascript_locale_compare(
            &a.identity.agent_name,
            &b.identity.agent_name,
        )
    });
    TaskStatusProjection {
        running_tasks: running.iter().filter_map(|task| pill_task(task)).collect(),
        running_all_teammates: !running.is_empty()
            && running.iter().all(|task| {
                crate::tasks::in_process_teammate_task::is_in_process_teammate_task(task).is_some()
            }),
        teammate_entries: teammates
            .into_iter()
            .map(|teammate| TeammateEntry {
                name: teammate.identity.agent_name.clone(),
                // CC `:302-311` `getAgentThemeColor`.
                color: teammate
                    .identity
                    .color
                    .as_deref()
                    .and_then(crate::tools::agent_tool::agent_color_manager::parse_agent_color_name)
                    .map(crate::tools::agent_tool::agent_color_manager::agent_color_to_theme_color),
                is_idle: teammate.is_idle,
                task_id: teammate.task_id.clone(),
            })
            .collect(),
        footer_tasks: tasks
            .values()
            .map(|task| super::task_status_utils::footer_task_projection(task))
            .collect(),
    }
}

/// Maps to: CC `:37-212 BackgroundTaskStatus`.
#[component]
pub fn BackgroundTaskStatus(
    props: &BackgroundTaskStatusProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let (columns, _) = hooks.use_terminal_size();
    let projection = crate::state::app_state::use_app_state(&mut hooks, |state| {
        task_status_projection(&state.tasks)
    });
    let viewing_agent_task_id = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state.viewing_agent_task_id.clone()
    });
    // CC `:61-66`: in the teammate tree the teammates show there, not here.
    let show_spinner_tree = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state.expanded_view == ExpandedView::Teammates
    });
    let all_teammates = !show_spinner_tree && projection.running_all_teammates;

    if all_teammates || (!show_spinner_tree && props.is_viewing_teammate) {
        // CC `:82-117`: `@main` first; idle teammates sorted last, except
        // while selecting so the list does not move under the arrows.
        struct Pill {
            name: String,
            color: Option<ThemeColorKey>,
            is_idle: bool,
            idx: usize,
        }
        let mut teammate_pills = projection.teammate_entries.clone();
        if !props.tasks_selected {
            teammate_pills.sort_by_key(|teammate| teammate.is_idle);
        }
        let all_pills = std::iter::once(Pill {
            name: "main".to_string(),
            color: None,
            is_idle: props.is_leader_idle,
            idx: 0,
        })
        .chain(
            teammate_pills
                .into_iter()
                .enumerate()
                .map(|(i, teammate)| Pill {
                    name: teammate.name,
                    color: teammate.color,
                    is_idle: teammate.is_idle,
                    idx: i + 1,
                }),
        )
        .collect::<Vec<_>>();
        // CC `:119-127`: each pill is `@{name}`, after the first with one
        // separating space.
        let pill_widths = all_pills
            .iter()
            .enumerate()
            .map(|(i, pill)| format!("@{}", pill.name).width() + usize::from(i > 0))
            .collect::<Vec<_>>();

        // CC `:130-135`: the selected pill, and the viewed one in bold — CC's
        // `findIndex(...) + 1`, so a viewed task that is not a listed
        // teammate leaves `main` bold. CC counts the viewed one in name
        // order while the pills' `idx` follow the idle sort above, so after
        // that sort the bold can land on another pill; kept as CC has it.
        let selected_idx = props.tasks_selected.then_some(props.teammate_footer_index);
        let viewed_idx = viewing_agent_task_id.as_deref().map_or(0, |task_id| {
            projection
                .teammate_entries
                .iter()
                .position(|teammate| teammate.task_id == task_id)
                .map_or(0, |index| index + 1)
        });
        // CC `:136-152`: arrows, the hint and a margin come off the width.
        const ARROW_WIDTH: usize = 2;
        const HINT_WIDTH: usize = 20;
        const PADDING: usize = 4;
        let available_width = (columns as usize)
            .saturating_sub(HINT_WIDTH + PADDING)
            .max(20);
        let window = crate::utils::horizontal_scroll::calculate_horizontal_scroll_window(
            &pill_widths,
            available_width,
            ARROW_WIDTH,
            selected_idx.unwrap_or(0),
            true,
        );
        let arrows = crate::constants::figures::get();
        let visible = all_pills[window.start_index..window.end_index]
            .iter()
            .enumerate()
            .map(|(i, pill)| {
                let is_selected = selected_idx == Some(pill.idx);
                let is_viewed = viewed_idx == pill.idx;
                let weight = if is_viewed { Weight::Bold } else { Weight::Normal };
                let label = format!("@{}", pill.name);
                // CC `:220-273 AgentPill`. `dimColor` is the inactive color,
                // as CC's `ThemedText` resolves it; a pill with no color of
                // its own is drawn in the default foreground when viewed.
                let pill = match (is_selected, pill.color) {
                    (true, Some(color)) => element! {
                        Text(content: label, background_color: Some(theme.color(color)), color: theme.inverse_text, weight: weight, wrap: TextWrap::NoWrap)
                    },
                    (true, None) => element! {
                        Text(content: label, color: theme.background, invert: true, weight: weight, wrap: TextWrap::NoWrap)
                    },
                    (false, _) if pill.is_idle => element! {
                        Text(content: label, color: theme.inactive, weight: weight, wrap: TextWrap::NoWrap)
                    },
                    (false, color) if is_viewed => element! {
                        Text(content: label, color: color.map(|color| theme.color(color)), weight: weight, wrap: TextWrap::NoWrap)
                    },
                    (false, color) => element! {
                        Text(
                            content: label,
                            color: color.map_or(theme.inactive, |color| theme.color(color)),
                            wrap: TextWrap::NoWrap,
                        )
                    },
                };
                element! {
                    View(flex_direction: FlexDirection::Row, flex_shrink: 0.0f32) {
                        #((i > 0).then(|| element! { Text(content: " ".to_string(), wrap: TextWrap::NoWrap) }))
                        #(Some(pill))
                    }
                }
            })
            .collect::<Vec<_>>();
        // CC lets this row wrap and the footer grow; the footer here has a
        // fixed height, so the row keeps to one line and is clipped at the
        // edge (UI_DISPLAY_DIFFS UI-051).
        return element! {
            View(flex_direction: FlexDirection::Row) {
                #(window.show_left_arrow.then(|| element! {
                    Text(content: format!("{} ", arrows.arrow_left), color: theme.inactive, wrap: TextWrap::NoWrap)
                }))
                #(visible)
                #(window.show_right_arrow.then(|| element! {
                    Text(content: format!(" {}", arrows.arrow_right), color: theme.inactive, wrap: TextWrap::NoWrap)
                }))
                // CC `:180-185`: ` · <KeyboardShortcutHint shortcut="shift +
                // ↓" action="expand" />`.
                Text(content: " · shift + ↓ to expand".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
            }
        }
        .into_any();
    }

    // CC `:189-197`.
    if should_hide_tasks_footer(&projection.footer_tasks, show_spinner_tree)
        || projection.running_tasks.is_empty()
    {
        return element! { Fragment }.into_any();
    }

    // CC `:199-208`, `:275-300 SummaryPill`.
    element! {
        View(flex_direction: FlexDirection::Row) {
            Text(
                content: get_pill_label(&projection.running_tasks),
                color: theme.background,
                invert: props.tasks_selected,
            )
            #(pill_needs_cta(&projection.running_tasks).then(|| element! {
                Text(
                    content: format!(" · {} to view", crate::constants::figures::get().arrow_down),
                    color: theme.inactive,
                )
            }))
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::types::TaskState;
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::{AudienceOverrideGuard, audience_tests};
    use std::sync::Arc;

    fn render(
        state: crate::state::app_state_store::AppState,
        props: BackgroundTaskStatusProps,
    ) -> String {
        let store = crate::state::store::AppStore::new(state, None);
        let theme = *crate::utils::theme::current();
        let BackgroundTaskStatusProps {
            tasks_selected,
            is_viewing_teammate,
            teammate_footer_index,
            is_leader_idle,
        } = props;
        element! {
            ContextProvider(value: Context::owned(theme)) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store),
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        BackgroundTaskStatus(
                            tasks_selected: tasks_selected,
                            is_viewing_teammate: is_viewing_teammate,
                            teammate_footer_index: teammate_footer_index,
                            is_leader_idle: is_leader_idle,
                        )
                    }.into_any()),
                )
            }
        }
        .render(Some(100))
        .to_string()
    }

    fn state_with(tasks: Vec<TaskState>) -> crate::state::app_state_store::AppState {
        let mut state = crate::state::app_state_store::AppState::default();
        for task in tasks {
            Arc::make_mut(&mut state.tasks).insert(task.id().to_string(), Arc::new(task));
        }
        state
    }

    fn teammate(task_id: &str, name: &str, is_idle: bool) -> TaskState {
        let mut task =
            crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                task_id, name, "team",
            );
        task.is_idle = is_idle;
        TaskState::InProcessTeammate(task)
    }

    /// CC `:128-187`: every running task a teammate → `@main` then the
    /// teammates, active before idle, and the expand hint.
    #[test]
    fn teammates_show_as_pills_after_main_like_official() {
        let text = render(
            state_with(vec![
                teammate("task-a", "alpha", true),
                teammate("task-b", "beta", false),
            ]),
            BackgroundTaskStatusProps::default(),
        );
        assert!(
            text.contains("@main @beta @alpha · shift + ↓ to expand"),
            "{text}"
        );
    }

    audience_tests!(#[test] fn other_tasks_show_one_summary_pill_like_official);

    /// CC `:191-212`: other tasks show as one summary pill with the pill
    /// label; nothing shows while the teammate tree is expanded and only
    /// teammates run, or when nothing runs.
    fn other_tasks_show_one_summary_pill_like_official(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        let agent_of = |task_id: &str, agent_type: &str| {
            let mut task =
                crate::tasks::local_agent_task::local_agent_task_state_for_test(task_id, "running");
            task.agent_type = agent_type.to_string();
            TaskState::LocalAgent(task)
        };
        // A main-session agent counts in every build.
        let text = render(
            state_with(vec![
                agent_of("agent-1", "main-session"),
                teammate("task-a", "alpha", false),
            ]),
            BackgroundTaskStatusProps::default(),
        );
        assert!(text.contains("2 background tasks"), "{text}");
        assert!(!text.contains("@main"), "{text}");

        // CC `:49-58`: ant builds leave panel agents (local agents other than
        // the main session) out of the pill.
        let text = render(
            state_with(vec![
                agent_of("agent-main", "main-session"),
                agent_of("agent-panel", "worker"),
            ]),
            BackgroundTaskStatusProps::default(),
        );
        let expected = if crate::utils::build_profile::build_audience().is_internal() {
            "1 local agent"
        } else {
            "2 local agents"
        };
        assert!(text.contains(expected), "{text}");

        let mut tree = state_with(vec![teammate("task-a", "alpha", false)]);
        tree.expanded_view = ExpandedView::Teammates;
        assert_eq!(
            render(tree, BackgroundTaskStatusProps::default()).trim(),
            ""
        );
        assert_eq!(
            render(state_with(Vec::new()), BackgroundTaskStatusProps::default()).trim(),
            ""
        );
    }

    /// CC `:129-185`: past the width the pills scroll to keep the selected
    /// one in view, with an arrow on the side that has more.
    #[tokio::test(flavor = "current_thread")]
    async fn the_selected_pill_stays_in_view_like_official() {
        use futures::StreamExt;
        let store = crate::state::store::AppStore::new(
            state_with(vec![
                teammate("task-a", "alpha-one", false),
                teammate("task-b", "beta-two", false),
                teammate("task-c", "gamma-three", false),
            ]),
            None,
        );
        let theme = *crate::utils::theme::current();
        let mut app = element! {
            ContextProvider(value: Context::owned(theme)) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        BackgroundTaskStatus(tasks_selected: true, teammate_footer_index: 3usize)
                    }.into_any()),
                )
            }
        };
        // At 40 columns the pills get 20: `@main @alpha-one` fits; the third
        // teammate, selected, shows alone after a left arrow.
        let mut frames =
            Box::pin(app.mock_terminal_render_loop(MockTerminalConfig::default().with_size(40, 3)));
        loop {
            let frame = frames.next().await.expect("the pills ended").to_string();
            if frame.contains("← @gamma-three · shift + ↓ to expand") {
                assert!(!frame.contains("@main"), "{frame}");
                break;
            }
        }
    }
}
