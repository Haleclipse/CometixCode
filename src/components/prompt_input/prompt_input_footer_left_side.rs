//! Maps to: CC `components/PromptInput/PromptInputFooterLeftSide.tsx`.
//!
//! This is the retained owner of the prompt footer's left side.  Keep the
//! early-return ordering and placement here rather than folding these rows into
//! `PromptInputFooter`: exit/paste notices, history search, Vim INSERT status,
//! prompt mode, permission mode, task/team pills, and idle/loading hints.
//!
//! External-build exclusions from the source component remain intentional:
//! ANT coordinator/Tungsten, proactive/Kairos, PR polling, remote-session links,
//! fullscreen selection hints, and production voice state are not synthesized.

use super::history_search_input::HistorySearchInput;
use super::input_modes::PromptInputMode;
use crate::types::permissions::PermissionMode;
use crate::utils::permissions::permission_mode::{
    is_default_mode, permission_mode_display_label, permission_mode_symbol,
};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct PromptInputFooterLeftSideProps {
    pub exit_hint: Option<String>,
    pub is_pasting: bool,
    pub vim_mode: Option<String>,
    pub mode: PromptInputMode,
    pub suppress_hint: bool,
    pub is_searching: bool,
    /// Maps to: CC `historyQuery` + `setHistoryQuery`: the search query
    /// State, written by `HistorySearchInput`'s TextInput.
    pub history_query: Option<State<String>>,
    pub history_failed_match: bool,
    pub is_loading: bool,
    pub permission_mode: PermissionMode,
    pub teammate_count: usize,
    /// Maps to: CC `PromptInputFooterLeftSide.tsx:79-82` `tasksSelected` /
    /// `teamsSelected` / `teammateFooterIndex`, forwarded to `ModeIndicator`
    /// (`:183-185`).
    pub tasks_selected: bool,
    pub teams_selected: bool,
    pub teammate_footer_index: usize,
}

#[component]
pub fn PromptInputFooterLeftSide(
    props: &PromptInputFooterLeftSideProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // Source ordering is significant: exit and active paste replace every
    // other left-side item rather than being appended to the status row.
    if let Some(ref hint) = props.exit_hint {
        return element! {
            Text(content: hint.clone(), color: theme.inactive, wrap: TextWrap::NoWrap)
        }
        .into_any();
    }
    if props.is_pasting {
        return element! {
            Text(content: "Pasting text…".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
        }
        .into_any();
    }

    let show_vim = props.vim_mode.as_deref() == Some("INSERT") && !props.is_searching;
    let show_hint = !props.suppress_hint && !show_vim;

    element! {
        View(
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::FLEX_START,
            column_gap: 1u32,
            flex_shrink: 1.0f32,
            overflow: Overflow::Hidden,
        ) {
            // Maps to: CC PromptInputFooterLeftSide.tsx:165-171
            // `{isSearching && <HistorySearchInput value={historyQuery}
            // onChange={setHistoryQuery} historyFailedMatch />}`.
            #(props.is_searching.then(|| element! {
                HistorySearchInput(
                    value: props.history_query,
                    history_failed_match: props.history_failed_match,
                )
            }))
            #(if show_vim {
                Some(element! {
                    Text(content: "-- INSERT --".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
                })
            } else {
                None
            })
            ModeIndicator(
                mode: props.mode,
                show_hint: show_hint,
                is_loading: props.is_loading,
                permission_mode: props.permission_mode,
                teammate_count: props.teammate_count,
                tasks_selected: props.tasks_selected,
                teams_selected: props.teams_selected,
                teammate_footer_index: props.teammate_footer_index,
            )
        }
    }
    .into_any()
}

/// What `ModeIndicator` reads of `AppState` for its tasks part (CC
/// `PromptInputFooterLeftSide.tsx:224-231`, `:259-268`, `:317-319`,
/// `:336-372`, `:436-441`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TasksFooterState {
    /// CC `:259-268` `runningTaskCount`: the background tasks, less ant
    /// builds' panel agents.
    pub running_task_count: usize,
    /// CC `:337-339`.
    pub is_viewing_teammate: bool,
    /// CC `:340-341`.
    pub is_viewing_completed_teammate: bool,
    /// CC `:230`.
    pub expanded_view: crate::state::app_state_store::ExpandedView,
    /// CC `:367-370` — an in-process teammate among the tasks, of any status.
    pub has_in_process_teammate: bool,
    /// CC `:436-438` `hasAnyInProcessTeammates` — a running one.
    pub has_running_teammates: bool,
    /// CC `:439-441`.
    pub has_running_agent_tasks: bool,
    /// CC `:317-319`.
    pub is_kill_agents_confirm_showing: bool,
    /// CC `:513` `shouldHideTasksFooter(tasks, showSpinnerTree)`.
    pub hide_tasks_footer: bool,
    /// CC `:502-504` `hasCoordinatorTasks`: on ant builds, the coordinator
    /// panel has rows.
    pub has_coordinator_tasks: bool,
}

impl TasksFooterState {
    /// CC `:231`.
    pub fn show_spinner_tree(&self) -> bool {
        self.expanded_view == crate::state::app_state_store::ExpandedView::Teammates
    }

    /// CC `:342`.
    pub fn has_background_tasks(&self) -> bool {
        self.running_task_count > 0 || self.is_viewing_teammate
    }

    /// CC `:367-372`: the teammate pills, in place of the tasks pill.
    pub fn has_teammate_pills(&self) -> bool {
        let has_in_process_teammates = !self.show_spinner_tree()
            && self.has_background_tasks()
            && self.has_in_process_teammate;
        has_in_process_teammates || (!self.show_spinner_tree() && self.is_viewing_teammate)
    }

    /// CC `:510-513` `tasksPart`.
    pub fn shows_tasks_pill(&self) -> bool {
        self.has_background_tasks() && !self.has_teammate_pills() && !self.hide_tasks_footer
    }
}

/// One of CC's spinner hints (`:638-700 getSpinnerHintParts`).
enum SpinnerHint {
    StopAgents,
    Toggle(&'static str),
}

/// Maps to: CC `:638-700 getSpinnerHintParts`, less its "esc to interrupt"
/// while loading (Cometix-specific deviation — product requirement, skip in
/// parity audits: that tip is not cloned).
fn spinner_hint_parts(
    state: &TasksFooterState,
    is_loading: bool,
    has_task_items: bool,
) -> Vec<SpinnerHint> {
    use crate::state::app_state_store::ExpandedView;
    // Cycling none → tasks → teammates → none while teammates run.
    let toggle_action = if state.has_running_teammates {
        match state.expanded_view {
            ExpandedView::None => "show tasks",
            ExpandedView::Tasks => "show teammates",
            ExpandedView::Teammates => "hide",
        }
    } else if state.expanded_view == ExpandedView::Tasks {
        "hide tasks"
    } else {
        "show tasks"
    };
    let mut hints = Vec::new();
    if !is_loading && state.has_running_agent_tasks && !state.is_kill_agents_confirm_showing {
        hints.push(SpinnerHint::StopAgents);
    }
    if has_task_items || state.has_running_teammates {
        hints.push(SpinnerHint::Toggle(toggle_action));
    }
    hints
}

pub fn tasks_footer_state(state: &crate::state::app_state_store::AppState) -> TasksFooterState {
    let is_internal = crate::utils::build_profile::build_audience().is_internal();
    let viewed_teammate = (state.view_selection_mode
        == crate::state::app_state_store::ViewSelectionMode::ViewingAgent)
        .then(|| {
            state
                .viewing_agent_task_id
                .as_ref()
                .and_then(|task_id| state.tasks.get(task_id))
                .and_then(|task| {
                    crate::tasks::in_process_teammate_task::is_in_process_teammate_task(task)
                })
        })
        .flatten();
    let footer_tasks = state
        .tasks
        .values()
        .map(|task| crate::components::tasks::task_status_utils::footer_task_projection(task))
        .collect::<Vec<_>>();
    let show_spinner_tree =
        state.expanded_view == crate::state::app_state_store::ExpandedView::Teammates;
    TasksFooterState {
        running_task_count: state
            .tasks
            .values()
            .filter(|task| {
                crate::tasks::types::is_background_task(task)
                    && !(is_internal && crate::tasks::local_agent_task::is_panel_agent_task(task))
            })
            .count(),
        is_viewing_teammate: viewed_teammate.is_some(),
        is_viewing_completed_teammate: viewed_teammate
            .is_some_and(|teammate| teammate.status != "running"),
        expanded_view: state.expanded_view,
        has_in_process_teammate: footer_tasks.iter().any(|task| task.is_in_process_teammate),
        has_running_teammates: state.tasks.values().any(|task| {
            crate::tasks::in_process_teammate_task::is_in_process_teammate_task(task)
                .is_some_and(|teammate| teammate.status == "running")
        }),
        has_running_agent_tasks: state.tasks.values().any(|task| {
            crate::tasks::local_agent_task::is_local_agent_task(task)
                .is_some_and(|agent| agent.status == "running")
        }),
        is_kill_agents_confirm_showing: state
            .notifications
            .current
            .as_ref()
            .is_some_and(|notification| notification.key == "kill-agents-confirm"),
        hide_tasks_footer: crate::components::tasks::task_status_utils::should_hide_tasks_footer(
            &footer_tasks,
            show_spinner_tree,
        ),
        has_coordinator_tasks: is_internal
            && !crate::components::coordinator_agent_status::get_visible_agent_tasks(&state.tasks)
                .is_empty(),
    }
}

/// CC `:378` `modePart`: a permission mode other than the default, outside
/// remote mode.
fn has_mode_part(permission_mode: PermissionMode) -> bool {
    !is_default_mode(permission_mode) && !crate::bootstrap::state::get_is_remote_mode()
}

/// The rows the left side takes, for the footer's fixed height. The exit and
/// paste notices (CC `:147-160`) and bash mode (`:330-332`) take one; the
/// teammate pills take a row of their own above the mode and the other
/// parts (`:474-498`); everything else is one row.
///
/// `show_hint` is the side's own: no suppressed hint and no vim INSERT
/// indicator (`:162-163`).
#[allow(clippy::too_many_arguments)]
pub fn left_side_row_count(
    state: &TasksFooterState,
    exit_hint_visible: bool,
    is_pasting: bool,
    mode: PromptInputMode,
    permission_mode: PermissionMode,
    teammate_count: usize,
    show_hint: bool,
    is_loading: bool,
    has_task_items: bool,
) -> usize {
    if exit_hint_visible
        || is_pasting
        || mode == PromptInputMode::Bash
        || !state.has_teammate_pills()
    {
        return 1;
    }
    let has_hints = show_hint
        && !state.is_viewing_completed_teammate
        && !spinner_hint_parts(state, is_loading, has_task_items).is_empty();
    let other_parts = has_mode_part(permission_mode)
        || teammate_count > 0
        || state.is_viewing_completed_teammate
        || has_hints;
    1 + usize::from(other_parts)
}

#[derive(Default, Props)]
struct ModeIndicatorProps {
    mode: PromptInputMode,
    show_hint: bool,
    is_loading: bool,
    permission_mode: PermissionMode,
    teammate_count: usize,
    tasks_selected: bool,
    teams_selected: bool,
    teammate_footer_index: usize,
}

#[component]
fn ModeIndicator(props: &ModeIndicatorProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    // CC `PromptInputFooterLeftSide.tsx:217-221`, `:271-285`;
    // `voice:pushToTalk` (`:286-289`) is behind `VOICE_MODE`.
    let mode_cycle_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "chat:cycleMode",
        crate::keybindings::types::ContextName::Chat,
        "shift+tab",
    );
    let esc_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "chat:cancel",
        crate::keybindings::types::ContextName::Chat,
        "esc",
    )
    .to_lowercase();
    let todos_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "app:toggleTodos",
        crate::keybindings::types::ContextName::Global,
        "ctrl+t",
    );
    let kill_agents_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "chat:killAgents",
        crate::keybindings::types::ContextName::Chat,
        "ctrl+x ctrl+k",
    );
    let tasks_state = crate::state::app_state::use_app_state(&mut hooks, tasks_footer_state);
    // CC `:269-270`.
    let has_task_items =
        crate::hooks::use_tasks_v2::use_tasks_v2(&mut hooks).is_some_and(|tasks| !tasks.is_empty());
    let theme = hooks.use_context::<Theme>();

    // Matches the source's first ModeIndicator return. Bash mode replaces the
    // permission/task/hint composition.
    if props.mode == PromptInputMode::Bash {
        return element! {
            Text(content: "! for bash mode".to_string(), color: theme.bash_border, wrap: TextWrap::NoWrap)
        }
        .into_any();
    }

    // CC `:334-363`.
    let has_active_mode = !is_default_mode(props.permission_mode);
    let has_background_tasks = tasks_state.has_background_tasks();
    let has_teams = props.teammate_count > 0;
    let primary_item_count =
        usize::from(has_active_mode) + usize::from(has_background_tasks) + usize::from(has_teams);
    let show_mode_hint = primary_item_count < 2;
    let has_teammate_pills = tasks_state.has_teammate_pills();

    let mode_part = has_mode_part(props.permission_mode).then(|| {
        element! {
            PermissionModePart(
                mode: props.permission_mode,
                show_hint: show_mode_hint,
                cycle_shortcut: mode_cycle_shortcut.clone(),
            )
        }
        .into_any()
    });

    // CC `:444-456` `hintParts`.
    let hint_parts = || {
        if !props.show_hint {
            return Vec::new();
        }
        spinner_hint_parts(&tasks_state, props.is_loading, has_task_items)
            .into_iter()
            .map(|hint| {
                let content = match hint {
                    SpinnerHint::StopAgents => format!("{kill_agents_shortcut} to stop agents"),
                    SpinnerHint::Toggle(action) => format!("{todos_shortcut} to {action}"),
                };
                element! {
                    Text(content: content, color: theme.inactive, wrap: TextWrap::NoWrap)
                }
                .into_any()
            })
            .collect::<Vec<_>>()
    };

    // CC `:398-433` `parts`: the teams pill (`TeamStatus.tsx:14-50`, its hint
    // only with no tasks).
    let mut parts = Vec::<AnyElement<'static>>::new();
    if has_teams {
        let show_teams_hint = props.show_hint && !has_background_tasks && props.teams_selected;
        parts.push(
            element! {
                View(flex_direction: FlexDirection::Row) {
                    Text(
                        content: format!("{} teammate{}", props.teammate_count, if props.teammate_count == 1 { "" } else { "s" }),
                        color: theme.background,
                        invert: props.teams_selected,
                        wrap: TextWrap::NoWrap,
                    )
                    #(show_teams_hint.then(|| element! {
                        Text(content: " · Enter to view".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
                    }))
                }
            }
            .into_any(),
        );
    }
    // CC `:458-471`: a finished teammate's transcript is left with Escape;
    // otherwise the hints join the parts, unless the teammate pills carry
    // them on their own row.
    if tasks_state.is_viewing_completed_teammate {
        parts.push(
            element! {
                Text(content: format!("{esc_shortcut} to return to team lead"), color: theme.inactive, wrap: TextWrap::NoWrap)
            }
            .into_any(),
        );
    } else if !has_teammate_pills {
        parts.extend(hint_parts());
    }

    let (tasks_selected, teammate_footer_index, is_leader_idle) = (
        props.tasks_selected,
        props.teammate_footer_index,
        !props.is_loading,
    );
    let status = move || {
        element! {
            crate::components::tasks::BackgroundTaskStatus(
                tasks_selected: tasks_selected,
                is_viewing_teammate: tasks_state.is_viewing_teammate,
                teammate_footer_index: teammate_footer_index,
                is_leader_idle: is_leader_idle,
            )
        }
    };

    // CC `:474-498`: the teammate pills take a row of their own, the mode, the
    // other parts and the hints the row below.
    if has_teammate_pills {
        let hints = if tasks_state.is_viewing_completed_teammate {
            Vec::new()
        } else {
            hint_parts()
        };
        let other_parts = mode_part
            .into_iter()
            .chain(parts)
            .chain(hints)
            .collect::<Vec<_>>();
        return element! {
            View(flex_direction: FlexDirection::Column, overflow: Overflow::Hidden) {
                View(flex_direction: FlexDirection::Row) {
                    #(Some(status()))
                }
                #((!other_parts.is_empty()).then(|| element! {
                    View(flex_direction: FlexDirection::Row) {
                        crate::components::design_system::byline::Byline(children: other_parts)
                    }
                }))
            }
        }
        .into_any();
    }

    let tasks_part = tasks_state.shows_tasks_pill();
    // CC `:523-529`. While loading CC's hints hold "esc to interrupt", which
    // Cometix does not render (see `spinner_hint_parts`); the fallback stays
    // away then as it does in CC.
    if parts.is_empty()
        && !tasks_part
        && mode_part.is_none()
        && props.show_hint
        && !props.is_loading
    {
        parts.push(
            element! {
                Text(content: "? for shortcuts".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
            }
            .into_any(),
        );
    }
    // CC `:589-599`: also when only the coordinator panel has rows, which
    // shows no pill — the hint is then the panel's only way in. The row is
    // already budgeted: the hint needs `show_hint`, so no hint is suppressed.
    if (tasks_part || tasks_state.has_coordinator_tasks) && props.show_hint && !has_teams {
        parts.push(
            element! {
                Text(
                    content: if props.tasks_selected { "Enter to view tasks".to_string() } else { "↓ to manage".to_string() },
                    color: theme.inactive,
                    wrap: TextWrap::NoWrap,
                )
            }
            .into_any(),
        );
    }

    // CC `:614-634`: mode and pill at their natural width, each followed by a
    // separator when something comes after it. CC truncates the parts as one
    // string with an ellipsis (`<Text wrap="truncate">`); separate texts here
    // are clipped at the edge instead (UI_DISPLAY_DIFFS UI-051).
    let separator = || element! { Text(content: " · ".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap) };
    let has_parts = !parts.is_empty();
    element! {
        View(flex_direction: FlexDirection::Row, overflow: Overflow::Hidden) {
            #(mode_part.map(|mode_part| element! {
                View(flex_direction: FlexDirection::Row, flex_shrink: 0.0f32) {
                    #(Some(mode_part))
                    #((tasks_part || has_parts).then(separator))
                }
            }))
            #(tasks_part.then(|| element! {
                View(flex_direction: FlexDirection::Row, flex_shrink: 0.0f32) {
                    #(Some(status()))
                    #(has_parts.then(separator))
                }
            }))
            #(has_parts.then(|| element! {
                crate::components::design_system::byline::Byline(children: parts)
            }))
        }
    }
    .into_any()
}

#[derive(Default, Props)]
struct PermissionModePartProps {
    mode: PermissionMode,
    show_hint: bool,
    cycle_shortcut: String,
}

#[component]
fn PermissionModePart(
    props: &PermissionModePartProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let color = match props.mode {
        // CC has no `bubble` entry in PERMISSION_MODE_CONFIG, so getModeConfig
        // serves the default config's `text` color.
        PermissionMode::Default | PermissionMode::Bubble => theme.text,
        PermissionMode::AcceptEdits => theme.auto_accept,
        PermissionMode::Plan => theme.plan_mode,
        // CC: auto mode uses warning/amber, not autoAccept violet.
        PermissionMode::Auto => theme.warning,
        PermissionMode::DontAsk | PermissionMode::BypassPermissions => theme.error,
    };
    let symbol = permission_mode_symbol(props.mode);
    let label = permission_mode_display_label(props.mode);
    let prefix = if symbol.is_empty() {
        String::new()
    } else {
        format!("{symbol} ")
    };

    element! {
        View(flex_direction: FlexDirection::Row, flex_shrink: 0.0f32) {
            // Cometix-specific deviation (product requirement — skip in parity
            // audits): CC's modePart appends " on" after the lowercased mode
            // title (`{permissionModeTitle(mode).toLowerCase()} on`); Cometix
            // renders the bare label without the " on" suffix.
            Text(content: format!("{prefix}{label}"), color: color, wrap: TextWrap::NoWrap)
            // CC `:383-391` `<KeyboardShortcutHint shortcut={modeCycleShortcut}
            // action="cycle" parens />`.
            #(props.show_hint.then(|| element! {
                Text(content: format!(" ({} to cycle)", props.cycle_shortcut), color: theme.inactive, wrap: TextWrap::NoWrap)
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::theme;
    use futures::StreamExt;

    fn render(props: PromptInputFooterLeftSideProps) -> String {
        render_with(crate::state::app_state_store::AppState::default(), props)
    }

    /// The tasks part reads `state`; pill selection and the rest come from
    /// props.
    fn render_with(
        state: crate::state::app_state_store::AppState,
        props: PromptInputFooterLeftSideProps,
    ) -> String {
        let store = crate::state::store::AppStore::new(state, None);
        let mut app = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store),
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        PromptInputFooterLeftSide(
                            exit_hint: props.exit_hint.clone(),
                            is_pasting: props.is_pasting,
                            vim_mode: props.vim_mode.clone(),
                            mode: props.mode,
                            suppress_hint: props.suppress_hint,
                            is_searching: props.is_searching,
                            history_query: props.history_query,
                            history_failed_match: props.history_failed_match,
                            is_loading: props.is_loading,
                            permission_mode: props.permission_mode,
                            teammate_count: props.teammate_count,
                            tasks_selected: props.tasks_selected,
                            teams_selected: props.teams_selected,
                            teammate_footer_index: props.teammate_footer_index,
                        )
                    }.into_any()),
                )
            }
        };
        let canvas = futures::executor::block_on(async {
            let mut render_loop = Box::pin(
                app.mock_terminal_render_loop(MockTerminalConfig::default().with_size(100, 8)),
            );
            render_loop.next().await.expect("footer should render")
        });
        (0..canvas.height())
            .map(|y| {
                (0..canvas.width())
                    .filter_map(|x| canvas.cell(x, y).and_then(|cell| cell.text()))
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A state with `count` running background main-session agents, which
    /// the pill counts in every build (ant builds leave other local agents
    /// to the coordinator panel).
    fn with_agents(count: usize) -> crate::state::app_state_store::AppState {
        let mut state = crate::state::app_state_store::AppState::default();
        for index in 0..count {
            let id = format!("agent-{index}");
            let mut agent =
                crate::tasks::local_agent_task::local_agent_task_state_for_test(&id, "running");
            agent.agent_type = "main-session".to_string();
            std::sync::Arc::make_mut(&mut state.tasks).insert(
                id.clone(),
                std::sync::Arc::new(crate::tasks::types::TaskState::LocalAgent(agent)),
            );
        }
        state
    }

    #[test]
    fn exit_and_paste_notices_replace_all_other_parts() {
        let exit = render_with(
            with_agents(2),
            PromptInputFooterLeftSideProps {
                exit_hint: Some("Press ctrl+c again to exit".to_string()),
                mode: PromptInputMode::Bash,
                ..Default::default()
            },
        );
        assert!(exit.contains("Press ctrl+c again to exit"));
        assert!(!exit.contains("bash mode"));
        assert!(!exit.contains("2 local agents"));

        let paste = render(PromptInputFooterLeftSideProps {
            is_pasting: true,
            mode: PromptInputMode::Bash,
            ..Default::default()
        });
        assert!(paste.contains("Pasting text…"));
        assert!(!paste.contains("bash mode"));
    }

    #[test]
    fn vim_indicator_is_insert_only_and_hidden_during_search() {
        let insert = render(PromptInputFooterLeftSideProps {
            vim_mode: Some("INSERT".to_string()),
            ..Default::default()
        });
        assert!(insert.contains("-- INSERT --"));
        assert!(!insert.contains("? for shortcuts"));

        let normal = render(PromptInputFooterLeftSideProps {
            vim_mode: Some("NORMAL".to_string()),
            ..Default::default()
        });
        assert!(!normal.contains("-- NORMAL --"));

        let search = render_searching("abc");
        assert!(search.contains("search prompts: abc"), "canvas=\n{search}");
        assert!(!search.contains("-- INSERT --"));
    }

    #[derive(Default, Props)]
    struct SearchingLeftSideProps {
        query: String,
    }

    // The query is a State owned above the footer (useHistorySearch's
    // `historyQuery`), so the search case needs a component to hold it.
    #[component]
    fn SearchingLeftSide(
        props: &SearchingLeftSideProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let initial = props.query.clone();
        let query = hooks.use_state(move || initial);
        element! {
            PromptInputFooterLeftSide(
                vim_mode: Some("INSERT".to_string()),
                is_searching: true,
                history_query: Some(query),
            )
        }
    }

    fn render_searching(query: &str) -> String {
        let query = query.to_string();
        let mut app = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        SearchingLeftSide(query: query.clone())
                    }.into_any()),
                )
            }
        };
        let canvas = futures::executor::block_on(async {
            let mut render_loop = Box::pin(
                app.mock_terminal_render_loop(MockTerminalConfig::default().with_size(100, 8)),
            );
            render_loop.next().await.expect("footer should render")
        });
        // `to_string`, not per-cell text: the label and the input are
        // separated by the row's `gap={1}`, an empty cell.
        canvas.to_string()
    }

    /// CC `PromptInputFooterLeftSide.tsx:217-221`, `:383-391`: the mode hint
    /// shows the configured `chat:cycleMode` binding.
    #[test]
    fn permission_cycle_hint_shows_the_configured_shortcut_like_official() {
        let runtime = crate::keybindings::keybinding_context::KeybindingRuntime::new(vec![
            crate::keybindings::types::ParsedBinding {
                chord: crate::keybindings::parser::parse_chord("ctrl+y"),
                action: Some("chat:cycleMode".to_string()),
                context: crate::keybindings::types::ContextName::Chat,
            },
        ]);
        let text = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                ContextProvider(value: Context::owned(runtime)) {
                    crate::state::app_state::AppStateProvider(
                        children: crate::state::app_state::ProviderChildren::new(|| element! {
                            ModeIndicator(
                                mode: PromptInputMode::Prompt,
                                show_hint: true,
                                permission_mode: PermissionMode::Plan,
                            )
                        }.into_any()),
                    )
                }
            }
        }
        .render(Some(80))
        .to_string();
        assert!(text.contains("(ctrl+y to cycle)"), "canvas=\n{text}");
    }

    #[test]
    fn permission_cycle_hint_hides_when_two_primary_items_compete() {
        let mode_only = render(PromptInputFooterLeftSideProps {
            permission_mode: PermissionMode::Plan,
            ..Default::default()
        });
        assert!(mode_only.contains("shift+tab to cycle"));

        let with_tasks = render_with(
            with_agents(1),
            PromptInputFooterLeftSideProps {
                permission_mode: PermissionMode::Plan,
                ..Default::default()
            },
        );
        assert!(!with_tasks.contains("shift+tab to cycle"));
    }

    #[test]
    fn bash_mode_owns_the_mode_indicator_position() {
        let text = render_with(
            with_agents(2),
            PromptInputFooterLeftSideProps {
                mode: PromptInputMode::Bash,
                permission_mode: PermissionMode::Plan,
                ..Default::default()
            },
        );
        assert!(text.contains("! for bash mode"));
        assert!(!text.contains("plan mode"));
        assert!(!text.contains("2 local agents"));
    }

    /// CC `BackgroundTaskStatus.tsx:199-208` and `:614-634`: the pill shows
    /// `getPillLabel(runningTasks)` — "1 local agent", not "N tasks" — and
    /// middots separate it from the hints after it: a running agent can be
    /// stopped (`:679-688`), the pill managed (`:589-599`).
    #[test]
    fn tasks_pill_renders_the_pill_label_and_its_hints_like_official() {
        let text = render_with(with_agents(1), PromptInputFooterLeftSideProps::default());
        assert!(
            text.contains("1 local agent · ctrl+x ctrl+k to stop agents · ↓ to manage"),
            "canvas=\n{text}"
        );
        assert!(!text.contains("1 task"), "canvas=\n{text}");

        // CC `:680`: not while loading.
        let loading = render_with(
            with_agents(1),
            PromptInputFooterLeftSideProps {
                is_loading: true,
                ..Default::default()
            },
        );
        assert!(!loading.contains("stop agents"), "canvas=\n{loading}");
    }

    /// CC `:474-498`: teammate pills take a row of their own, the mode and
    /// the hints the row below — with teammates running, the task view
    /// toggle (`:648-698`); a finished teammate's transcript adds the way
    /// back instead (`:458-466`).
    #[test]
    fn teammate_pills_sit_above_the_mode_like_official() {
        let mut state = crate::state::app_state_store::AppState::default();
        let mut alpha =
            crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                "task-a", "alpha", "team",
            );
        std::sync::Arc::make_mut(&mut state.tasks).insert(
            "task-a".to_string(),
            std::sync::Arc::new(crate::tasks::types::TaskState::InProcessTeammate(
                alpha.clone(),
            )),
        );
        let text = render_with(
            state.clone(),
            PromptInputFooterLeftSideProps {
                permission_mode: PermissionMode::Plan,
                ..Default::default()
            },
        );
        // `render` joins the written cells; the space between pills is not
        // one.
        let lines = text.lines().collect::<Vec<_>>();
        let pills = lines
            .iter()
            .position(|line| {
                line.contains("@main") && line.contains("@alpha · shift + ↓ to expand")
            })
            .unwrap_or_else(|| panic!("canvas=\n{text}"));
        assert!(lines[pills + 1].contains("plan mode"), "canvas=\n{text}");
        assert!(
            lines[pills + 1].contains("ctrl+t to show tasks"),
            "canvas=\n{text}"
        );
        let tasks_state = tasks_footer_state(&state);
        // (exit notice, prompt mode, permission mode, hints shown) → rows.
        let (prompt, plan, default) = (
            PromptInputMode::Prompt,
            PermissionMode::Plan,
            PermissionMode::Default,
        );
        for (exit_hint_visible, mode, permission_mode, show_hint, expected) in [
            (false, prompt, plan, true, 2),
            // The toggle hint alone fills the second row.
            (false, prompt, default, true, 2),
            (false, prompt, default, false, 1),
            // CC `:147-160`, `:330-332`: the exit notice and bash mode take
            // the side alone.
            (true, prompt, plan, true, 1),
            (false, PromptInputMode::Bash, plan, true, 1),
        ] {
            let rows = left_side_row_count(
                &tasks_state,
                exit_hint_visible,
                false,
                mode,
                permission_mode,
                0,
                show_hint,
                false,
                false,
            );
            assert_eq!(
                rows, expected,
                "{exit_hint_visible} {mode:?} {permission_mode:?} {show_hint}"
            );
        }

        alpha.status = "completed".to_string();
        std::sync::Arc::make_mut(&mut state.tasks).insert(
            "task-a".to_string(),
            std::sync::Arc::new(crate::tasks::types::TaskState::InProcessTeammate(alpha)),
        );
        state.viewing_agent_task_id = Some("task-a".to_string());
        state.view_selection_mode = crate::state::app_state_store::ViewSelectionMode::ViewingAgent;
        let text = render_with(state, PromptInputFooterLeftSideProps::default());
        assert!(text.contains("@main"), "canvas=\n{text}");
        assert!(
            text.contains("esc to return to team lead"),
            "canvas=\n{text}"
        );
    }
}
