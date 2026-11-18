//! Maps to: CC `components/teams/TeamsDialog.tsx:1-818`.
//!
//! The footer's teams pill opens this for a pane-backed team (in-process
//! teammates are navigated with Shift+Up/Down instead): the teammates come
//! from the team file every second, and each action is CC's — killing the
//! pane, leaving the team file, giving back the teammate's tasks, a shutdown
//! request or a mode change through the mailbox, or focusing the pane.

use crate::components::design_system::dialog::Dialog;
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::use_keybinding;
use crate::state::store::{AppStore, UpdateDecision};
use crate::types::permissions::PermissionMode;
use crate::utils::permissions::permission_mode::{
    get_mode_color, permission_mode_from_string, permission_mode_internal_name,
    permission_mode_symbol,
};
use crate::utils::swarm::backends::types::PaneBackendType;
use crate::utils::team_discovery::{
    TeamSummary, TeammateRunStatus, TeammateStatus, get_teammate_statuses,
};
use crate::utils::theme::{Theme, mode_color};
use crate::utils::truncate::truncate_to_width;
use iocraft::prelude::*;
use std::sync::Arc;
use std::time::Duration;

/// CC `TeamsDialog.tsx:74-76` `DialogLevel`.
#[derive(Clone, Debug, PartialEq, Eq)]
enum DialogLevel {
    TeammateList {
        team_name: String,
    },
    TeammateDetail {
        team_name: String,
        member_name: String,
    },
}

impl DialogLevel {
    fn team_name(&self) -> &str {
        match self {
            Self::TeammateList { team_name } | Self::TeammateDetail { team_name, .. } => team_name,
        }
    }
}

/// A key or binding the dialog acts on in its next render, with that render's
/// teammates in hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Left,
    Up,
    Down,
    Return,
    Kill,
    Shutdown,
    HideShow,
    HideShowAll,
    Prune,
    CycleMode,
    /// `goBackToList` — the detail view's `Dialog.onCancel`.
    BackToList,
    /// The list view's `Dialog.onCancel`.
    Done,
}

/// CC `getCachedBackend()?.supportsHideShow ?? false` (`:257`, `:281`, `:380`,
/// `:581`).
fn cached_backend_supports_hide_show() -> bool {
    use crate::utils::swarm::backends::{iterm_backend::ITermBackend, tmux_backend::TmuxBackend};
    match crate::utils::swarm::backends::registry::get_cached_backend() {
        Some(PaneBackendType::Tmux) => TmuxBackend::new().supports_hide_show(),
        Some(PaneBackendType::ITerm2) => ITermBackend::new().supports_hide_show(),
        None => false,
    }
}

/// CC `teammate.mode ? permissionModeFromString(teammate.mode) : 'default'`.
fn teammate_mode(teammate: &TeammateStatus) -> PermissionMode {
    teammate
        .mode
        .as_deref()
        .map(permission_mode_from_string)
        .unwrap_or(PermissionMode::Default)
}

#[derive(Default, Props)]
pub struct TeamsDialogProps<'a> {
    /// CC `initialTeams`, derived from `teamContext` by PromptInput.
    pub initial_teams: Vec<TeamSummary>,
    pub on_done: HandlerMut<'a, ()>,
}

/// Maps to: CC `TeamsDialog.tsx:81-363` `TeamsDialog`.
#[component]
pub fn TeamsDialog<'a>(
    props: &mut TeamsDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // CC `:83` — registered as an overlay so the cancel handler leaves Escape
    // to the dialog.
    let overlay_store = hooks
        .try_use_context::<AppStore>()
        .map(|store| store.clone());
    let _overlay = hooks.use_state(move || {
        overlay_store.map(|store| {
            crate::context::overlay_context::OverlayRegistration::register(store, "teams-dialog")
        })
    });
    // CC `:86` `useSetAppState()`.
    let set_app_state = crate::state::app_state::use_set_app_state(&mut hooks);
    // CC `:89-95`.
    let first_team_name = props
        .initial_teams
        .first()
        .map(|team| team.name.clone())
        .unwrap_or_default();
    let mut dialog_level = hooks.use_state(move || DialogLevel::TeammateList {
        team_name: first_team_name,
    });
    let mut selected_index = hooks.use_state(|| 0usize);
    let mut refresh_key = hooks.use_state(|| 0u64);
    let level = { dialog_level.read().clone() };
    let team_name = level.team_name().to_string();
    // CC `:100-104`.
    let teammate_statuses = hooks.use_memo(
        {
            let team_name = team_name.clone();
            move || Arc::new(get_teammate_statuses(&team_name))
        },
        (team_name.clone(), refresh_key.get()),
    );
    // CC `:107-109` — refreshed every second to pick up mode changes.
    hooks.use_interval(
        move || refresh_key.set(refresh_key.get().wrapping_add(1)),
        Some(Duration::from_secs(1)),
    );
    // CC `:111-114`.
    let current_teammate = match &level {
        DialogLevel::TeammateDetail { member_name, .. } => teammate_statuses
            .iter()
            .find(|teammate| &teammate.name == member_name)
            .cloned(),
        DialogLevel::TeammateList { .. } => None,
    };
    // CC `:117-119`.
    let is_bypass_available = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state
            .tool_permission_context
            .is_bypass_permissions_mode_available
    });

    // CC `:211-217`, `:314-326`: a kill, then — from the list — a refresh and
    // the selection pulled back in. The kill runs detached, as CC's `void`
    // promise outlives the dialog.
    let kill_teammates = hooks.use_async_handler({
        let set_app_state = set_app_state.clone();
        let mut refresh_key = refresh_key;
        let mut selected_index = selected_index;
        move |(teammates, team_name, then_clamp_to): (
            Vec<TeammateStatus>,
            String,
            Option<usize>,
        )| {
            let set_app_state = set_app_state.clone();
            async move {
                match crate::utils::process_runtime::runtime_handle_for_detached_work() {
                    Some(runtime) => {
                        let _ = runtime
                            .spawn(async move {
                                for teammate in teammates {
                                    kill_teammate(teammate, &team_name, &set_app_state).await;
                                }
                            })
                            .await;
                    }
                    None => crate::utils::log::log_error(crate::utils::log::LogError::new(
                        "Process runtime unavailable for killing a teammate",
                    )),
                }
                if let Some(last_index) = then_clamp_to {
                    refresh_key.set(refresh_key.get().wrapping_add(1));
                    selected_index.set(selected_index.get().min(last_index));
                }
            }
        }
    });

    // The keys of one read, in order: CC runs every one's handler.
    let mut pending = hooks.use_state(Vec::<Action>::new);
    let actions = if pending.read().is_empty() {
        Vec::new()
    } else {
        std::mem::take(&mut *pending.write())
    };
    // CC's handlers read the render's `dialogLevel`, `selectedIndex` and
    // `teammateStatuses`; only the arrows' updates are functional.
    let selected = selected_index.get();
    let selected_teammate = match &level {
        DialogLevel::TeammateList { .. } => teammate_statuses.get(selected).cloned(),
        DialogLevel::TeammateDetail { .. } => None,
    };
    let mut go_back_to_list = {
        let team_name = team_name.clone();
        move || {
            // CC `:121-124`.
            dialog_level.set(DialogLevel::TeammateList {
                team_name: team_name.clone(),
            });
            selected_index.set(0);
        }
    };
    let in_detail = matches!(level, DialogLevel::TeammateDetail { .. });
    for action in actions {
        match action {
            // CC `:158-163`.
            Action::Left => {
                if in_detail {
                    go_back_to_list();
                }
            }
            // CC `:166-174`, `getMaxIndex` `:333-338`.
            Action::Up => selected_index.set(selected_index.get().saturating_sub(1)),
            Action::Down => {
                let max_index = if in_detail {
                    0
                } else {
                    teammate_statuses.len().saturating_sub(1)
                };
                selected_index.set((selected_index.get() + 1).min(max_index));
            }
            // CC `:177-196`.
            Action::Return => match (&level, &selected_teammate, &current_teammate) {
                (DialogLevel::TeammateList { team_name }, Some(teammate), _) => {
                    dialog_level.set(DialogLevel::TeammateDetail {
                        team_name: team_name.clone(),
                        member_name: teammate.name.clone(),
                    });
                }
                (DialogLevel::TeammateDetail { .. }, _, Some(teammate)) => {
                    view_teammate_output(teammate.tmux_pane_id.clone(), teammate.backend_type);
                    (props.on_done)(());
                }
                _ => {}
            },
            // CC `:199-230`.
            Action::Kill => {
                if let Some(teammate) = &selected_teammate {
                    kill_teammates((
                        vec![teammate.clone()],
                        team_name.clone(),
                        Some(teammate_statuses.len().saturating_sub(2)),
                    ));
                } else if let Some(teammate) = &current_teammate {
                    kill_teammates((vec![teammate.clone()], team_name.clone(), None));
                    go_back_to_list();
                }
            }
            // CC `:233-253`.
            Action::Shutdown => {
                if let Some(teammate) = selected_teammate.as_ref().or(current_teammate.as_ref()) {
                    if let Err(error) =
                        crate::utils::teammate_mailbox::send_shutdown_request_to_mailbox(
                            &teammate.name,
                            Some(&team_name),
                            Some("Graceful shutdown requested by team lead"),
                        )
                    {
                        log_mailbox_write_failure(&teammate.name, &error);
                    }
                    if in_detail {
                        go_back_to_list();
                    }
                }
            }
            // CC `:256-277`. Hiding and showing a pane are empty in this build
            // (`:698-712`), so only the refresh and the way back happen.
            Action::HideShow => {
                let teammate = selected_teammate.as_ref().or(current_teammate.as_ref());
                if teammate.is_some() && cached_backend_supports_hide_show() {
                    refresh_key.set(refresh_key.get().wrapping_add(1));
                    if in_detail {
                        go_back_to_list();
                    }
                }
            }
            // CC `:280-297`.
            Action::HideShowAll => {
                if !in_detail
                    && cached_backend_supports_hide_show()
                    && !teammate_statuses.is_empty()
                {
                    refresh_key.set(refresh_key.get().wrapping_add(1));
                }
            }
            // CC `:300-328`.
            Action::Prune => {
                if !in_detail {
                    let idle_teammates = teammate_statuses
                        .iter()
                        .filter(|teammate| teammate.status == TeammateRunStatus::Idle)
                        .cloned()
                        .collect::<Vec<_>>();
                    if !idle_teammates.is_empty() {
                        let last_index =
                            (teammate_statuses.len() - idle_teammates.len()).saturating_sub(1);
                        kill_teammates((idle_teammates, team_name.clone(), Some(last_index)));
                    }
                }
            }
            // CC `:127-148` `handleCycleMode`.
            Action::CycleMode => {
                if let Some(teammate) = &current_teammate {
                    cycle_teammate_mode(teammate, &team_name, is_bypass_available);
                    refresh_key.set(refresh_key.get().wrapping_add(1));
                } else if !in_detail && !teammate_statuses.is_empty() {
                    cycle_all_teammate_modes(&teammate_statuses, &team_name, is_bypass_available);
                    refresh_key.set(refresh_key.get().wrapping_add(1));
                }
            }
            Action::BackToList => go_back_to_list(),
            Action::Done => (props.on_done)(()),
        }
    }

    // CC `:151-154`.
    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    use_keybinding(
        &mut hooks,
        runtime,
        "confirm:cycleMode",
        ContextName::Confirmation,
        || true,
        move || {
            pending.write().push(Action::CycleMode);
            true
        },
    );
    // CC `:156-331` — a raw `useInput`. Its `input` is the letter under Ctrl
    // or Alt as well, and the capital under Shift; its keys stop nothing else
    // from hearing them.
    hooks.use_propagated_terminal_events(move |event| {
        let TerminalEvent::Key(key) = event.event() else {
            return;
        };
        if key.kind == KeyEventKind::Release {
            return;
        }
        let action = match key.code {
            KeyCode::Left => Action::Left,
            KeyCode::Up => Action::Up,
            KeyCode::Down => Action::Down,
            KeyCode::Enter => Action::Return,
            KeyCode::Char('k') => Action::Kill,
            KeyCode::Char('s') => Action::Shutdown,
            KeyCode::Char('h') => Action::HideShow,
            KeyCode::Char('H') => Action::HideShowAll,
            KeyCode::Char('p') => Action::Prune,
            _ => return,
        };
        pending.write().push(action);
    });

    // CC `:340-362`.
    match level {
        DialogLevel::TeammateList { team_name } => element! {
            TeamDetailView(
                team_name: team_name,
                teammates: (*teammate_statuses).clone(),
                selected_index: selected,
                on_cancel: move |_| pending.write().push(Action::Done),
            )
        }
        .into_any(),
        DialogLevel::TeammateDetail { team_name, .. } => match current_teammate {
            Some(teammate) => element! {
                TeammateDetailView(
                    key: teammate.agent_id.clone(),
                    teammate: Some(teammate.clone()),
                    team_name: team_name,
                    on_cancel: move |_| pending.write().push(Action::BackToList),
                )
            }
            .into_any(),
            None => element! { Fragment }.into_any(),
        },
    }
}

#[derive(Default, Props)]
struct TeamDetailViewProps<'a> {
    team_name: String,
    teammates: Vec<TeammateStatus>,
    selected_index: usize,
    on_cancel: HandlerMut<'a, ()>,
}

/// Maps to: CC `TeamsDialog.tsx:372-422` `TeamDetailView`.
#[component]
fn TeamDetailView<'a>(
    props: &mut TeamDetailViewProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // `Dialog`'s cancel reaches this view's own `onCancel` on the next render.
    let mut cancel_requested = hooks.use_state(|| false);
    if cancel_requested.get() {
        cancel_requested.set(false);
        (props.on_cancel)(());
    }
    // CC `:382-386`.
    let cycle_mode_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "confirm:cycleMode",
        ContextName::Confirmation,
        "shift+tab",
    );
    let theme = *hooks.use_context::<Theme>();
    let count = props.teammates.len();
    let subtitle = format!(
        "{count} {}",
        if count == 1 { "teammate" } else { "teammates" }
    );
    let rows: Vec<AnyElement<'static>> = if props.teammates.is_empty() {
        vec![
            element! { Text(content: "No teammates".to_string(), color: theme.inactive) }
                .into_any(),
        ]
    } else {
        props
            .teammates
            .iter()
            .enumerate()
            .map(|(index, teammate)| {
                teammate_list_item(teammate, index == props.selected_index, &theme)
            })
            .collect()
    };
    let figures = crate::constants::figures::get();
    let footer = format!(
        "{}/{} select · Enter view · k kill · s shutdown · p prune idle{} · {cycle_mode_shortcut} sync cycle modes for all · Esc close",
        figures.arrow_up,
        figures.arrow_down,
        if cached_backend_supports_hide_show() {
            " · h hide/show · H hide/show all"
        } else {
            ""
        }
    );
    element! { View(flex_direction: FlexDirection::Column) {
        Dialog(
            title: format!("Team {}", props.team_name),
            subtitle: Some(subtitle),
            color: Some(theme.background),
            hide_input_guide: true,
            on_cancel: move |_| cancel_requested.set(true),
        ) {
            View(flex_direction: FlexDirection::Column) { #(rows) }
        }
        View(margin_left: 1u32) { Text(content: footer, color: theme.inactive) }
    }}
}

/// Maps to: CC `TeamsDialog.tsx:429-454` `TeammateListItem`: the row's text
/// in `suggestion` while selected and `inactive` while idle; the `dimColor`
/// parts are `inactive` of their own (`ThemedText`), the mode symbol its
/// mode's color.
fn teammate_list_item(
    teammate: &TeammateStatus,
    is_selected: bool,
    theme: &Theme,
) -> AnyElement<'static> {
    let is_idle = teammate.status == TeammateRunStatus::Idle;
    // CC `:435` — selection takes precedence over dimming.
    let should_dim = is_idle && !is_selected;
    let mode = teammate_mode(teammate);
    let mode_symbol = permission_mode_symbol(mode);
    let inactive = |text: String| {
        let mut segment = StyledSegment::new(text);
        segment.styles.color = Some(theme.inactive);
        segment
    };
    let pointer = if is_selected {
        format!("{} ", crate::constants::figures::get().pointer)
    } else {
        "  ".to_string()
    };
    let mut segments = vec![StyledSegment::new(pointer)];
    if teammate.is_hidden {
        segments.push(inactive("[hidden] ".to_string()));
    }
    if is_idle {
        segments.push(inactive("[idle] ".to_string()));
    }
    if !mode_symbol.is_empty() {
        let mut symbol = StyledSegment::new(format!("{mode_symbol} "));
        symbol.styles.color = Some(mode_color(theme, get_mode_color(mode)));
        segments.push(symbol);
    }
    segments.push(StyledSegment::new(format!("@{}", teammate.name)));
    // CC `:451` — `teammate.model &&`: an empty model shows nothing.
    if let Some(model) = teammate.model.as_ref().filter(|model| !model.is_empty()) {
        segments.push(inactive(format!(" ({model})")));
    }
    let color = if is_selected {
        Some(theme.suggestion)
    } else if should_dim {
        Some(theme.inactive)
    } else {
        None
    };
    element! { Text(segments: Some(segments), color: color) }.into_any()
}

#[derive(Default, Props)]
struct TeammateDetailViewProps<'a> {
    teammate: Option<TeammateStatus>,
    team_name: String,
    on_cancel: HandlerMut<'a, ()>,
}

/// Maps to: CC `TeamsDialog.tsx:462-588` `TeammateDetailView`.
#[component]
fn TeammateDetailView<'a>(
    props: &mut TeammateDetailViewProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // `Dialog`'s cancel reaches this view's own `onCancel` on the next render.
    let mut cancel_requested = hooks.use_state(|| false);
    if cancel_requested.get() {
        cancel_requested.set(false);
        (props.on_cancel)(());
    }
    let mut prompt_expanded = hooks.use_state(|| false);
    // CC `:469-473`.
    let cycle_mode_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "confirm:cycleMode",
        ContextName::Confirmation,
        "shift+tab",
    );
    // CC `:481-497`: the tasks owned by this teammate, by id or by name,
    // loaded once per teammate.
    let (agent_id, name) = props
        .teammate
        .as_ref()
        .map(|teammate| (teammate.agent_id.clone(), teammate.name.clone()))
        .unwrap_or_default();
    let teammate_tasks = hooks.use_memo(
        {
            let team_name = props.team_name.clone();
            let agent_id = agent_id.clone();
            let name = name.clone();
            move || {
                crate::utils::tasks::list_tasks(&team_name)
                    .into_iter()
                    .filter(|task| {
                        task.owner.as_deref() == Some(agent_id.as_str())
                            || task.owner.as_deref() == Some(name.as_str())
                    })
                    .collect::<Vec<_>>()
            }
        },
        (props.team_name.clone(), agent_id, name),
    );
    // CC `:499-504`.
    hooks.use_propagated_terminal_events(move |event| {
        if let TerminalEvent::Key(key) = event.event() {
            if key.kind != KeyEventKind::Release && key.code == KeyCode::Char('p') {
                prompt_expanded.set(!prompt_expanded.get());
            }
        }
    });
    let Some(teammate) = props.teammate.clone() else {
        return element! { Fragment }.into_any();
    };
    let theme = *hooks.use_context::<Theme>();
    // CC `:474-478`.
    let theme_color = teammate
        .color
        .as_deref()
        .and_then(crate::tools::agent_tool::agent_color_manager::parse_agent_color_name)
        .map(|color| theme.color(color.theme_key()));
    // CC `:507-517`.
    let working_path = teammate
        .worktree_path
        .clone()
        .filter(|path| !path.is_empty())
        .or_else(|| Some(teammate.cwd.clone()).filter(|cwd| !cwd.is_empty()));
    let mut subtitle_parts = Vec::new();
    if let Some(model) = teammate.model.clone().filter(|model| !model.is_empty()) {
        subtitle_parts.push(model);
    }
    if let Some(path) = working_path {
        subtitle_parts.push(
            if teammate
                .worktree_path
                .as_deref()
                .is_some_and(|path| !path.is_empty())
            {
                format!("worktree: {path}")
            } else {
                path
            },
        );
    }
    let subtitle = (!subtitle_parts.is_empty()).then(|| subtitle_parts.join(" · "));
    // CC `:520-536`, bold and `background` from `Dialog`'s title text
    // (`design-system/Dialog.tsx:78-80`).
    let mode = teammate_mode(&teammate);
    let mode_symbol = permission_mode_symbol(mode);
    let mut title = Vec::new();
    if !mode_symbol.is_empty() {
        let mut symbol = StyledSegment::new(format!("{mode_symbol} "));
        symbol.styles.color = Some(mode_color(&theme, get_mode_color(mode)));
        title.push(symbol);
    }
    let mut name_segment = StyledSegment::new(format!("@{}", teammate.name));
    name_segment.styles.color = theme_color;
    title.push(name_segment);
    let figures = crate::constants::figures::get();
    // CC `:548-561`.
    let tasks_section = (!teammate_tasks.is_empty()).then(|| {
        let rows = teammate_tasks
            .iter()
            .map(|task| {
                let completed = task.status == "completed";
                element! { Text(
                    content: format!(
                        "{} {}",
                        if completed { figures.tick } else { "◼" },
                        task.subject
                    ),
                    color: completed.then_some(theme.success),
                ) }
                .into_any()
            })
            .collect::<Vec<_>>();
        element! { View(flex_direction: FlexDirection::Column) {
            Text(content: "Tasks".to_string(), weight: Weight::Bold)
            #(rows)
        }}
        .into_any()
    });
    // CC `:564-576`.
    let prompt_section = teammate
        .prompt
        .clone()
        .filter(|prompt| !prompt.is_empty())
        .map(|prompt| {
            let long = unicode_width::UnicodeWidthStr::width(prompt.as_str()) > 80;
            let mut segments = vec![StyledSegment::new(if prompt_expanded.get() {
                prompt.clone()
            } else {
                truncate_to_width(&prompt, 80)
            })];
            if long && !prompt_expanded.get() {
                let mut hint = StyledSegment::new(" (p to expand)");
                hint.styles.color = Some(theme.inactive);
                segments.push(hint);
            }
            element! { View(flex_direction: FlexDirection::Column) {
                Text(content: "Prompt".to_string(), weight: Weight::Bold)
                Text(segments: Some(segments))
            }}
            .into_any()
        });
    let footer = format!(
        "{} back · Esc close · k kill · s shutdown{} · {cycle_mode_shortcut} cycle mode",
        figures.arrow_left,
        if cached_backend_supports_hide_show() {
            " · h hide/show"
        } else {
            ""
        }
    );
    element! { View(flex_direction: FlexDirection::Column) {
        Dialog(
            title_children: vec![element! { Text(
                segments: Some(title),
                color: theme.background,
                weight: Weight::Bold,
            ) }
            .into_any()],
            subtitle: subtitle,
            color: Some(theme.background),
            hide_input_guide: true,
            on_cancel: move |_| cancel_requested.set(true),
        ) {
            #(tasks_section)
            #(prompt_section)
        }
        View(margin_left: 1u32) { Text(content: footer, color: theme.inactive) }
    }}
    .into_any()
}

/// Maps to: CC `TeamsDialog.tsx:590-660` `killTeammate`.
async fn kill_teammate(teammate: TeammateStatus, team_name: &str, set_app_state: &AppStore) {
    let pane_id = teammate.tmux_pane_id.as_str();
    // CC `:601-618` — the pane by the backend that made it.
    match teammate.backend_type {
        Some(backend_type) => {
            use crate::utils::swarm::backends::{
                iterm_backend::ITermBackend, tmux_backend::TmuxBackend,
            };
            let use_external_session =
                !crate::utils::swarm::backends::detection::is_inside_tmux_sync();
            match backend_type {
                PaneBackendType::Tmux => {
                    TmuxBackend::new()
                        .kill_pane(pane_id, use_external_session)
                        .await
                }
                PaneBackendType::ITerm2 => {
                    ITermBackend::new()
                        .kill_pane(pane_id, use_external_session)
                        .await
                }
            };
        }
        None => crate::utils::debug::log_for_debugging(&format!(
            "[TeamsDialog] Skipping pane kill for {pane_id}: no backendType recorded"
        )),
    }
    // CC `:620`.
    crate::utils::swarm::team_helpers::remove_member_from_team(team_name, pane_id);
    // CC `:623-628`.
    let notification_message = crate::utils::tasks::unassign_teammate_tasks(
        team_name,
        &teammate.agent_id,
        &teammate.name,
        crate::utils::tasks::TeammateExitReason::Terminated,
    )
    .notification_message;
    // CC `:631-658`.
    set_app_state.set_state(|prev| {
        let Some(team_context) = prev.team_context.as_ref() else {
            return UpdateDecision::Same(());
        };
        if !team_context.teammates.contains_key(&teammate.agent_id) {
            return UpdateDecision::Same(());
        }
        let mut next = (**prev).clone();
        if let Some(team_context) = next.team_context.as_mut() {
            Arc::make_mut(team_context)
                .teammates
                .remove(&teammate.agent_id);
        }
        Arc::make_mut(&mut next.inbox).messages.push(
            crate::hooks::use_inbox_poller::InboxQueuedMessage {
                id: uuid::Uuid::new_v4().to_string(),
                from: "system".to_string(),
                text: serde_json::json!({
                    "type": "teammate_terminated",
                    "message": notification_message,
                })
                .to_string(),
                timestamp: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                status: crate::hooks::use_inbox_poller::InboxMessageStatus::Pending,
                color: None,
                summary: None,
            },
        );
        UpdateDecision::Replace {
            next: Arc::new(next),
            result: (),
        }
    });
    crate::utils::debug::log_for_debugging(&format!(
        "[TeamsDialog] Removed {} from teamContext",
        teammate.agent_id
    ));
}

/// Maps to: CC `TeamsDialog.tsx:662-678` `viewTeammateOutput`: focus the
/// teammate's pane — with `-L` for the swarm socket when this session is not
/// inside tmux. Detached, as CC's `void` call outlives the dialog it closes.
fn view_teammate_output(pane_id: String, backend_type: Option<PaneBackendType>) {
    let focus = move || {
        let timeout = Duration::from_secs(600);
        if backend_type == Some(PaneBackendType::ITerm2) {
            crate::utils::exec_file_no_throw::exec_file_no_throw(
                crate::utils::swarm::backends::detection::IT2_COMMAND,
                &["session", "focus", "-s", &pane_id],
                timeout,
            );
        } else {
            let socket_name = crate::utils::swarm::constants::get_swarm_socket_name();
            let args = if crate::utils::swarm::backends::detection::is_inside_tmux_sync() {
                vec!["select-pane", "-t", pane_id.as_str()]
            } else {
                vec![
                    "-L",
                    socket_name.as_str(),
                    "select-pane",
                    "-t",
                    pane_id.as_str(),
                ]
            };
            crate::utils::exec_file_no_throw::exec_file_no_throw(
                crate::utils::swarm::constants::TMUX_COMMAND,
                &args,
                timeout,
            );
        }
    };
    match crate::utils::process_runtime::runtime_handle_for_detached_work() {
        Some(runtime) => {
            runtime.spawn_blocking(focus);
        }
        None => crate::utils::log::log_error(crate::utils::log::LogError::new(
            "Process runtime unavailable for focusing a teammate pane",
        )),
    }
}

/// Maps to: CC `TeamsDialog.tsx:718-743` `sendModeChangeToTeammate`: the team
/// file first, so the dialog shows the change at once, then the teammate's
/// mailbox.
fn send_mode_change_to_teammate(teammate_name: &str, team_name: &str, target_mode: PermissionMode) {
    let mode = permission_mode_internal_name(target_mode);
    crate::utils::swarm::team_helpers::set_member_mode(team_name, teammate_name, mode);
    write_mode_set_request(teammate_name, team_name, mode);
    crate::utils::debug::log_for_debugging(&format!(
        "[TeamsDialog] Sent mode change to {teammate_name}: {mode}"
    ));
}

/// CC `writeToMailbox(name, { from: 'team-lead', text: jsonStringify(
/// createModeSetRequestMessage({ mode, from: 'team-lead' })), timestamp },
/// teamName)` (`:727-739`, `:801-813`).
fn write_mode_set_request(teammate_name: &str, team_name: &str, mode: &str) {
    let lead = crate::utils::swarm::constants::TEAM_LEAD_NAME;
    if let Err(error) = crate::utils::teammate_mailbox::write_to_mailbox(
        teammate_name,
        crate::utils::teammate_mailbox::TeammateMessageInput {
            from: lead.to_string(),
            text: crate::utils::teammate_mailbox::create_mode_set_request_message(mode, lead)
                .to_string(),
            timestamp: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            color: None,
            summary: None,
        },
        Some(team_name),
    ) {
        log_mailbox_write_failure(teammate_name, &error);
    }
}

/// What CC `writeToMailbox` does with a write that fails
/// (`teammateMailbox.ts:184-186`); the Rust write returns the error instead.
fn log_mailbox_write_failure(recipient_name: &str, error: &str) {
    crate::utils::debug::log_for_debugging(&format!(
        "Failed to write to inbox for {recipient_name}: {error}"
    ));
    crate::utils::log::log_error(crate::utils::log::LogError::new(error));
}

/// CC `{ ...getEmptyToolPermissionContext(), mode, isBypassPermissionsModeAvailable }`
/// handed to `getNextPermissionMode`.
fn next_permission_mode(mode: PermissionMode, is_bypass_available: bool) -> PermissionMode {
    crate::utils::permissions::get_next_permission_mode::get_next_permission_mode(
        &crate::tool::ToolPermissionContext {
            mode,
            is_bypass_permissions_mode_available: is_bypass_available,
            ..Default::default()
        },
    )
}

/// Maps to: CC `TeamsDialog.tsx:748-763` `cycleTeammateMode`.
fn cycle_teammate_mode(teammate: &TeammateStatus, team_name: &str, is_bypass_available: bool) {
    let next_mode = next_permission_mode(teammate_mode(teammate), is_bypass_available);
    send_mode_change_to_teammate(&teammate.name, team_name, next_mode);
}

/// Maps to: CC `TeamsDialog.tsx:771-818` `cycleAllTeammateModes`: every
/// teammate to the next mode when they agree, all back to default when they
/// do not — the team file in one write, then each mailbox.
fn cycle_all_teammate_modes(
    teammates: &[TeammateStatus],
    team_name: &str,
    is_bypass_available: bool,
) {
    if teammates.is_empty() {
        return;
    }
    let modes = teammates.iter().map(teammate_mode).collect::<Vec<_>>();
    let all_same = modes.iter().all(|mode| *mode == modes[0]);
    let target_mode = if all_same {
        next_permission_mode(modes[0], is_bypass_available)
    } else {
        PermissionMode::Default
    };
    let target = permission_mode_internal_name(target_mode);
    let mode_updates = teammates
        .iter()
        .map(|teammate| (teammate.name.as_str(), target))
        .collect::<Vec<_>>();
    crate::utils::swarm::team_helpers::set_multiple_member_modes(team_name, &mode_updates);
    for teammate in teammates {
        write_mode_set_request(&teammate.name, team_name, target);
    }
    crate::utils::debug::log_for_debugging(&format!(
        "[TeamsDialog] Sent mode change to all {} teammates: {target}",
        teammates.len()
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const LONG_PROMPT: &str = "Review every change in the diff against the style guide and report anything off, then stop. END-OF-PROMPT";

    /// The test's locks, scratch config root and on-disk team `alpha`: an idle
    /// reviewer in plan mode with a hidden pane and a task of its own, and a
    /// running writer in default mode — neither with a pane backend, so a kill
    /// skips the pane.
    struct TeamFixture {
        root: std::path::PathBuf,
        store: AppStore,
        _guards: Vec<EnvVarGuard>,
    }

    fn team_fixture() -> TeamFixture {
        crate::utils::process_runtime::initialize_test_process_runtime();
        let root = std::env::temp_dir().join(format!(
            "cometix-teams-dialog-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let guards = vec![
            EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root),
            EnvVarGuard::set("COMETIX_TEST_TEAM_FILE_IO", "1"),
            EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1"),
        ];
        crate::utils::swarm::team_helpers::clear_team_tool_state_for_test();
        crate::utils::teammate_mailbox::clear_mailboxes_for_test();
        let mut team = crate::utils::swarm::team_helpers::create_team_record(
            "alpha".to_string(),
            None,
            Some(crate::utils::swarm::constants::TEAM_LEAD_NAME.to_string()),
            None,
            "/repo".to_string(),
        );
        for (name, pane, is_active, mode, prompt) in [
            ("reviewer", "%7", Some(false), "plan", LONG_PROMPT),
            ("writer", "%8", None, "default", "Write the docs."),
        ] {
            team.members
                .push(crate::utils::swarm::team_helpers::TeamMemberRecord {
                    agent_id: format!("{name}@alpha"),
                    name: name.to_string(),
                    agent_type: None,
                    model: Some("opus".to_string()),
                    prompt: Some(prompt.to_string()),
                    color: Some("blue".to_string()),
                    plan_mode_required: None,
                    joined_at_ms: 1,
                    tmux_pane_id: pane.to_string(),
                    cwd: "/repo".to_string(),
                    worktree_path: None,
                    session_id: None,
                    subscriptions: Vec::new(),
                    backend_type: None,
                    is_active,
                    mode: Some(mode.to_string()),
                });
        }
        team.hidden_pane_ids = Some(vec!["%7".to_string()]);
        crate::utils::swarm::team_helpers::write_team_record_result(team).unwrap();
        let _ = crate::utils::tasks::reset_task_list("alpha");
        crate::utils::tasks::create_task(
            "alpha",
            crate::utils::tasks::NewTaskData {
                subject: "Review the diff".to_string(),
                description: String::new(),
                active_form: None,
                status: "in_progress".to_string(),
                owner: Some("reviewer".to_string()),
                blocks: Vec::new(),
                blocked_by: Vec::new(),
                metadata: None,
            },
        )
        .unwrap();
        let mut team_context = crate::hooks::use_inbox_poller::InboxPollerTeamContext {
            team_name: "alpha".to_string(),
            ..Default::default()
        };
        for name in ["reviewer", "writer"] {
            team_context.teammates.insert(
                format!("{name}@alpha"),
                crate::hooks::use_inbox_poller::InboxPollerTeammateInfo {
                    name: name.to_string(),
                    ..Default::default()
                },
            );
        }
        // Bypass available, so the mode after default is a ⏵⏵ mode in either
        // audience (`getNextPermissionMode`).
        let store = AppStore::new(
            crate::state::app_state_store::AppState {
                team_context: Some(Arc::new(team_context)),
                tool_permission_context: Arc::new(crate::tool::ToolPermissionContext {
                    is_bypass_permissions_mode_available: true,
                    ..Default::default()
                }),
                ..Default::default()
            },
            None,
        );
        TeamFixture {
            root,
            store,
            _guards: guards,
        }
    }

    impl Drop for TeamFixture {
        fn drop(&mut self) {
            crate::utils::swarm::team_helpers::clear_team_tool_state_for_test();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[derive(Default, Props)]
    struct ProbeProps {
        dones: Arc<AtomicUsize>,
    }

    #[component]
    fn Probe(props: &ProbeProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut open = hooks.use_state(|| true);
        // F9 is the probe's own key: a frame showing its count has seen every
        // key sent before it.
        let mut barrier = hooks.use_state(|| 0usize);
        hooks.use_propagated_terminal_events(move |event| {
            if let TerminalEvent::Key(key) = event.event() {
                if key.code == KeyCode::F(9) {
                    barrier.set(barrier.get() + 1);
                }
            }
        });
        let dones = props.dones.clone();
        element! { View(flex_direction: FlexDirection::Column) {
            Text(content: format!(
                "{} barrier={}",
                if open.get() { "probe-open" } else { "probe-closed" },
                barrier.get()
            ))
            #(open.get().then(|| element! { TeamsDialog(
                initial_teams: vec![TeamSummary {
                    name: "alpha".to_string(),
                    member_count: 2,
                    running_count: 0,
                    idle_count: 0,
                }],
                on_done: move |_| {
                    dones.fetch_add(1, Ordering::SeqCst);
                    open.set(false);
                },
            ) }))
        }}
    }

    fn app(store: &AppStore, dones: Arc<AtomicUsize>) -> AnyElement<'static> {
        element! { ContextProvider(value: Context::owned(store.clone())) {
            ContextProvider(value: Context::owned(KeybindingRuntime::with_default_bindings())) {
                ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                    Probe(dones: dones)
                }
            }
        }}
        .into_any()
    }

    async fn wait_frame<S>(frames: &mut S, needle: &str) -> String
    where
        S: futures::Stream<Item = Canvas> + Unpin,
    {
        wait_frame_with(frames, |frame| frame.contains(needle)).await
    }

    /// The first frame `matches` accepts; the deadline only bounds a failure.
    async fn wait_frame_with<S>(frames: &mut S, matches: impl Fn(&str) -> bool) -> String
    where
        S: futures::Stream<Item = Canvas> + Unpin,
    {
        use futures::StreamExt;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut last = String::new();
        while std::time::Instant::now() < deadline {
            let next = crate::utils::race(frames.next(), async {
                futures_timer::Delay::new(Duration::from_millis(250)).await;
                None
            })
            .await;
            if let Some(canvas) = next {
                last = canvas.to_string();
                if matches(&last) {
                    return last;
                }
            }
        }
        panic!("no matching frame; final frame: {last}");
    }

    fn press(tx: &async_channel::Sender<TerminalEvent>, code: KeyCode, modifiers: KeyModifiers) {
        let mut key = KeyEvent::new(KeyEventKind::Press, code);
        key.modifiers = modifiers;
        tx.try_send(TerminalEvent::Key(key)).unwrap();
    }

    fn locks() -> Vec<Box<dyn std::any::Any>> {
        vec![
            Box::new(
                crate::utils::swarm::team_helpers::TEST_TEAM_HELPERS_LOCK
                    .lock()
                    .unwrap(),
            ),
            Box::new(crate::utils::tasks::TASK_TOOL_TEST_LOCK.lock().unwrap()),
            Box::new(
                crate::utils::teammate_mailbox::TEST_TEAMMATE_MAILBOX_LOCK
                    .lock()
                    .unwrap(),
            ),
            Box::new(TEST_ENV_LOCK.lock().unwrap()),
        ]
    }

    /// CC `TeamsDialog.tsx:372-588`: the team's teammates from the team file —
    /// hidden, idle, mode and model on the row, the lead left out — and a
    /// teammate's details with its own tasks and its prompt cut at 80 columns
    /// until `p`; ← returns to the list and Escape closes it.
    #[test]
    fn team_list_and_teammate_details_like_official() {
        let _locks = locks();
        let fixture = team_fixture();
        futures::executor::block_on(async {
            let dones = Arc::new(AtomicUsize::new(0));
            let mut app = app(&fixture.store, dones.clone());
            let (tx, rx) = async_channel::unbounded();
            let mut frames =
                Box::pin(app.mock_terminal_render_loop(
                    MockTerminalConfig::with_events(rx).with_size(120, 30),
                ));
            let pointer = crate::constants::figures::get().pointer;
            let list = wait_frame(&mut frames, "Team alpha").await;
            assert!(list.contains("2 teammates"), "{list}");
            assert!(
                list.contains(&format!("{pointer} [hidden] [idle] ⏸ @reviewer (opus)")),
                "{list}"
            );
            // Default mode has no symbol (`PermissionMode.ts:48`).
            assert!(list.contains("  @writer (opus)"), "{list}");
            assert!(
                list.contains("↑/↓ select · Enter view · k kill · s shutdown · p prune idle · shift+tab sync cycle modes for all · Esc close"),
                "{list}"
            );
            assert!(fixture.store.get().active_overlays.contains("teams-dialog"));

            // CC `:100-109` reads the file every second, where other processes
            // write: the writer going idle on disk alone reaches the list.
            crate::utils::swarm::team_helpers::clear_team_tool_state_for_test();
            let path = crate::utils::swarm::team_helpers::get_team_file_path("alpha");
            let mut file: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            for member in file["members"].as_array_mut().unwrap() {
                if member["name"] == "writer" {
                    member["isActive"] = serde_json::Value::Bool(false);
                }
            }
            std::fs::write(&path, file.to_string()).unwrap();
            wait_frame(&mut frames, "[idle] @writer").await;

            press(&tx, KeyCode::Enter, KeyModifiers::NONE);
            let detail = wait_frame(&mut frames, "Prompt").await;
            assert!(detail.contains("⏸ @reviewer"), "{detail}");
            assert!(detail.contains("opus · /repo"), "{detail}");
            assert!(detail.contains("◼ Review the diff"), "{detail}");
            assert!(detail.contains("(p to expand)"), "{detail}");
            assert!(!detail.contains("END-OF-PROMPT"), "{detail}");
            assert!(
                detail.contains("← back · Esc close · k kill · s shutdown · shift+tab cycle mode"),
                "{detail}"
            );
            press(&tx, KeyCode::Char('p'), KeyModifiers::NONE);
            let expanded = wait_frame(&mut frames, "END-OF-PROMPT").await;
            assert!(!expanded.contains("(p to expand)"), "{expanded}");
            press(&tx, KeyCode::Left, KeyModifiers::NONE);
            wait_frame(&mut frames, "Team alpha").await;
            press(&tx, KeyCode::Esc, KeyModifiers::NONE);
            wait_frame(&mut frames, "probe-closed").await;
            assert_eq!(dones.load(Ordering::SeqCst), 1);
        });
    }

    /// CC `TeamsDialog.tsx:127-148,199-328,590-818`: `s` sends the selected
    /// teammate a shutdown request; Shift+Tab sets every teammate to default
    /// when their modes differ, then all to the next mode, in the team file
    /// and their mailboxes; `p` kills the idle teammates — off the team file
    /// and the team context, their tasks given back, the lead told — and `k`
    /// in a teammate's details kills it and returns to the list.
    #[test]
    fn teammate_actions_reach_the_team_file_and_mailboxes_like_official() {
        let _locks = locks();
        let fixture = team_fixture();
        futures::executor::block_on(async {
            let mut app = app(&fixture.store, Default::default());
            let (tx, rx) = async_channel::unbounded();
            let mut frames =
                Box::pin(app.mock_terminal_render_loop(
                    MockTerminalConfig::with_events(rx).with_size(120, 30),
                ));
            let pointer = crate::constants::figures::get().pointer;
            wait_frame(&mut frames, "Team alpha").await;
            press(&tx, KeyCode::Down, KeyModifiers::NONE);
            wait_frame(&mut frames, &format!("{pointer} @writer")).await;
            press(&tx, KeyCode::Char('s'), KeyModifiers::NONE);
            press(&tx, KeyCode::F(9), KeyModifiers::NONE);
            wait_frame(&mut frames, "barrier=1").await;
            let requests = crate::utils::teammate_mailbox::read_mailbox("writer", Some("alpha"));
            let request: serde_json::Value = serde_json::from_str(&requests[0].text).unwrap();
            assert_eq!(request["type"], "shutdown_request");
            assert_eq!(
                request["reason"],
                "Graceful shutdown requested by team lead"
            );

            let modes = || {
                crate::utils::swarm::team_helpers::read_team_file("alpha")
                    .unwrap()
                    .members
                    .into_iter()
                    .filter(|member| member.name != crate::utils::swarm::constants::TEAM_LEAD_NAME)
                    .map(|member| member.mode.unwrap_or_default())
                    .collect::<Vec<_>>()
            };
            press(&tx, KeyCode::BackTab, KeyModifiers::SHIFT);
            wait_frame(&mut frames, "[idle] @reviewer").await;
            assert_eq!(modes(), vec!["default", "default"]);
            // The mode after default, as this audience's cycle has it.
            let next = next_permission_mode(PermissionMode::Default, true);
            let next_name = permission_mode_internal_name(next);
            let next_symbol = permission_mode_symbol(next);
            press(&tx, KeyCode::BackTab, KeyModifiers::SHIFT);
            wait_frame(&mut frames, &format!("[idle] {next_symbol} @reviewer")).await;
            assert_eq!(modes(), vec![next_name, next_name]);
            let mode_requests =
                crate::utils::teammate_mailbox::read_mailbox("reviewer", Some("alpha"))
                    .into_iter()
                    .map(|message| {
                        serde_json::from_str::<serde_json::Value>(&message.text).unwrap()
                    })
                    .collect::<Vec<_>>();
            assert_eq!(
                mode_requests,
                vec![
                    serde_json::json!({"type": "mode_set_request", "mode": "default", "from": "team-lead"}),
                    serde_json::json!({"type": "mode_set_request", "mode": next_name, "from": "team-lead"}),
                ]
            );

            press(&tx, KeyCode::Char('p'), KeyModifiers::NONE);
            // Only the render after the kill pulls the selection back onto the
            // writer: a refresh in between shows one teammate and no pointer.
            let selected_writer = format!("{pointer} {next_symbol} @writer");
            let pruned = wait_frame_with(&mut frames, |frame| {
                frame.contains("1 teammate") && frame.contains(&selected_writer)
            })
            .await;
            assert!(!pruned.contains("@reviewer"), "{pruned}");
            let state = fixture.store.get();
            let team_context = state.team_context.as_ref().unwrap();
            assert!(!team_context.teammates.contains_key("reviewer@alpha"));
            let notice: serde_json::Value =
                serde_json::from_str(&state.inbox.messages.last().unwrap().text).unwrap();
            assert_eq!(
                notice,
                serde_json::json!({
                    "type": "teammate_terminated",
                    "message": "reviewer was terminated. 1 task(s) were unassigned: #1 \"Review the diff\". Use TaskList to check availability and TaskUpdate with owner to reassign them to idle teammates.",
                })
            );
            let task = crate::utils::tasks::get_task("alpha", "1").unwrap();
            assert_eq!((task.status.as_str(), task.owner), ("pending", None));

            press(&tx, KeyCode::Enter, KeyModifiers::NONE);
            wait_frame(&mut frames, "Write the docs.").await;
            // A kill from the details schedules no refresh (CC `:218-228`):
            // the list empties on the next second's read of the team file,
            // which the kill writes before it updates the store — so the
            // store is awaited on its own changes.
            let (changed_tx, changed_rx) = async_channel::unbounded::<()>();
            let _unsubscribe = fixture.store.subscribe(Arc::new(move || {
                let _ = changed_tx.try_send(());
            }));
            press(&tx, KeyCode::Char('k'), KeyModifiers::NONE);
            wait_frame(&mut frames, "No teammates").await;
            let writer_listed = || {
                fixture
                    .store
                    .get()
                    .team_context
                    .as_ref()
                    .unwrap()
                    .teammates
                    .contains_key("writer@alpha")
            };
            while writer_listed() {
                let changed = crate::utils::race(async { changed_rx.recv().await.ok() }, async {
                    futures_timer::Delay::new(Duration::from_secs(5)).await;
                    None
                })
                .await;
                assert!(changed.is_some(), "the kill never left the team context");
            }
        });
    }
}
