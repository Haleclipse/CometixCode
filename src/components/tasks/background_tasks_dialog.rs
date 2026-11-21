//! Maps to: CC `components/tasks/BackgroundTasksDialog.tsx:1-1012`.
//!
//! The live dialog owns local task dispatch; typed actions remain available for
//! view fixtures and unported task types. Sorting, grouping, selection and the
//! single-item detail lifecycle stay in this original component owner.

use super::task_status_utils::TaskStatus;
use super::{
    AsyncAgentDetailData, AsyncAgentDetailDialog, BackgroundTask, BackgroundTaskData,
    DreamDetailData, DreamDetailDialog, InProcessTeammateDetailDialog, RemoteSessionDetailAction,
    RemoteSessionDetailData, RemoteSessionDetailDialog, ShellDetailData, ShellDetailDialog,
    TeammateDetailData,
};
use crate::components::design_system::dialog::Dialog;
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::use_keybinding;
use crate::types::command::LocalCommandUiDone;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::sync::Arc;

/// Rust status representation adapter for CC `BackgroundTasksDialog.tsx#toListItem`.
fn task_status_from_runtime(value: &str) -> TaskStatus {
    match value {
        "pending" => TaskStatus::Pending,
        "completed" | "succeeded" => TaskStatus::Completed,
        "failed" => TaskStatus::Failed,
        "killed" => TaskStatus::Killed,
        _ => TaskStatus::Running,
    }
}

/// Pre-computed `Tool.getActivityDescription` strings recorded at progress
/// time. CC's detail dialogs re-render `userFacingName(args)` live through
/// `renderToolActivity` (`AsyncAgentDetailDialog.tsx:164`,
/// `InProcessTeammateDetailDialog.tsx:165`); the recorded description is the
/// stable Rust stand-in, with the tool name as CC's own fallback.
fn recent_activity_lines(
    progress: Option<&crate::tasks::local_agent_task::AgentProgress>,
) -> Vec<String> {
    progress
        .map(|progress| {
            progress
                .recent_activities
                .iter()
                .map(|activity| {
                    activity
                        .activity_description
                        .clone()
                        .unwrap_or_else(|| activity.tool_name.clone())
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Maps to CC `BackgroundTasksDialog.tsx:867-926` `toListItem`, with the
/// row (`BackgroundTask.tsx`) and detail-dialog fields each task type renders.
/// Remote agents, workflows and MCP monitors have no Rust runtime: nothing
/// registers them in `AppState.tasks` outside tests (`TaskState::Other`), so
/// they have no row.
fn to_list_item(task: &crate::tasks::types::TaskState) -> Option<BackgroundTasksDialogItem> {
    use crate::tasks::types::TaskState;
    let item = match task {
        TaskState::LocalShell(task) => {
            let status = task_status_from_runtime(&task.status);
            BackgroundTasksDialogItem {
                id: task.id.clone(),
                category: BackgroundTaskCategory::Shell,
                label: if task.kind.as_deref() == Some("monitor") {
                    task.description.clone()
                } else {
                    task.command.clone()
                },
                status,
                start_time: task.start_time_ms.max(0) as u64,
                row: Some(BackgroundTaskData::LocalBash {
                    command: task.command.clone(),
                    monitor_description: (task.kind.as_deref() == Some("monitor"))
                        .then(|| task.description.clone()),
                    status,
                }),
                detail: BackgroundTaskDetailData::Shell(ShellDetailData {
                    id: task.id.clone(),
                    is_monitor: task.kind.as_deref() == Some("monitor"),
                    status,
                    exit_code: task.result.as_ref().map(|result| result.code),
                    runtime: crate::utils::format::format_duration(
                        crate::utils::task::framework::now_ms()
                            .saturating_sub(task.start_time_ms.max(0) as u64),
                    ),
                    command: task.command.clone(),
                    output: None,
                }),
                team_name: None,
            }
        }
        TaskState::LocalAgent(task) => {
            let status = task_status_from_runtime(&task.status);
            // CC `AsyncAgentDetailDialog.tsx:79-82` — result stats win over
            // progress (result is always None on this running-only path).
            let token_count = task
                .result
                .as_ref()
                .map(|result| result.total_tokens)
                .or_else(|| task.progress.as_ref().map(|progress| progress.token_count));
            let tool_use_count = task
                .result
                .as_ref()
                .map(|result| result.total_tool_use_count)
                .or_else(|| {
                    task.progress
                        .as_ref()
                        .map(|progress| progress.tool_use_count)
                });
            // CC `AsyncAgentDetailDialog.tsx:37-42` `useElapsedTime(startTime, …)`
            // (totalPausedMs is not tracked on the Rust task state).
            let elapsed = crate::utils::format::format_duration(
                crate::utils::task::framework::now_ms().saturating_sub(task.start_time_ms),
            );
            BackgroundTasksDialogItem {
                id: task.task_id.clone(),
                category: BackgroundTaskCategory::LocalAgent,
                label: task.description.clone(),
                status,
                start_time: task.start_time_ms,
                row: Some(BackgroundTaskData::LocalAgent {
                    description: task.description.clone(),
                    status,
                    notified: task.notified,
                }),
                detail: BackgroundTaskDetailData::Agent(AsyncAgentDetailData {
                    agent_type: Some(task.agent_type.clone()),
                    description: task.description.clone(),
                    prompt: task.prompt.clone(),
                    status,
                    elapsed,
                    token_count,
                    tool_use_count,
                    recent_activities: recent_activity_lines(task.progress.as_ref()),
                    error: task.error.clone(),
                }),
                team_name: None,
            }
        }
        TaskState::InProcessTeammate(task) => {
            let status = task_status_from_runtime(&task.status);
            let activity = super::task_status_utils::describe_teammate_activity(task);
            BackgroundTasksDialogItem {
                id: task.task_id.clone(),
                category: BackgroundTaskCategory::Teammate,
                label: format!("@{}", task.identity.agent_name),
                status,
                start_time: task.start_time_ms,
                row: Some(BackgroundTaskData::InProcessTeammate {
                    agent_name: task.identity.agent_name.clone(),
                    color: task.identity.color.clone(),
                    activity: activity.clone(),
                }),
                // CC `InProcessTeammateDetailDialog.tsx:35-73`.
                detail: BackgroundTaskDetailData::Teammate(TeammateDetailData {
                    agent_name: task.identity.agent_name.clone(),
                    color: task.identity.color.clone(),
                    activity,
                    prompt: task.prompt.clone(),
                    status,
                    start_time_ms: task.start_time_ms,
                    total_paused_ms: task.total_paused_ms.unwrap_or(0),
                    token_count: task
                        .result
                        .as_ref()
                        .and_then(|result| result.total_tokens)
                        .or_else(|| task.progress.as_ref().map(|progress| progress.token_count)),
                    tool_use_count: task
                        .result
                        .as_ref()
                        .and_then(|result| result.total_tool_use_count)
                        .or_else(|| {
                            task.progress
                                .as_ref()
                                .map(|progress| progress.tool_use_count)
                        }),
                    recent_activities: recent_activity_lines(task.progress.as_ref()),
                    error: task.error.clone(),
                }),
                // CC `TeammateTaskGroups` (`:974`) groups by `identity.teamName`.
                team_name: Some(task.identity.team_name.clone()),
            }
        }
        TaskState::Dream(task) => {
            let status = task_status_from_runtime(&task.status);
            BackgroundTasksDialogItem {
                id: task.id.clone(),
                category: BackgroundTaskCategory::Dream,
                label: task.description.clone(),
                status,
                start_time: task.start_time,
                row: Some(BackgroundTaskData::Dream {
                    description: task.description.clone(),
                    phase: task.phase.as_str().to_string(),
                    files_touched: task.files_touched.len(),
                    sessions_reviewing: task.sessions_reviewing,
                    status,
                    notified: task.notified,
                }),
                // CC `DreamDetailDialog.tsx:29-131`.
                detail: BackgroundTaskDetailData::Dream(DreamDetailData {
                    status,
                    start_time_ms: task.start_time,
                    sessions_reviewing: task.sessions_reviewing,
                    files_touched: task.files_touched.len(),
                    turns: task.turns.clone(),
                }),
                team_name: None,
            }
        }
        TaskState::Other(_) => return None,
    };
    Some(item)
}

/// Maps to CC `BackgroundTasksDialog.tsx:225-237`: the background tasks
/// (`isBackgroundTask`, `tasks/types.ts:37-46`) as list items, running first,
/// then newest first.
pub(crate) fn background_task_items(
    tasks: &std::collections::BTreeMap<String, std::sync::Arc<crate::tasks::types::TaskState>>,
) -> Vec<BackgroundTasksDialogItem> {
    let mut items: Vec<BackgroundTasksDialogItem> = tasks
        .values()
        .filter(|task| crate::tasks::types::is_background_task(task))
        .filter_map(|task| to_list_item(task))
        .collect();
    // The trailing id tiebreak stands in for CC's stable sort over object
    // insertion order, which the id-ordered map does not keep.
    items.sort_by(|a, b| {
        let a_running = a.status == TaskStatus::Running;
        let b_running = b.status == TaskStatus::Running;
        b_running
            .cmp(&a_running)
            .then(b.start_time.cmp(&a.start_time))
            .then_with(|| a.id.cmp(&b.id))
    });
    items
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BackgroundTaskCategory {
    Teammate,
    Shell,
    Monitor,
    Remote,
    LocalAgent,
    Workflow,
    Dream,
    Leader,
}
#[derive(Clone, Debug, PartialEq)]
pub enum BackgroundTaskDetailData {
    Shell(ShellDetailData),
    Agent(AsyncAgentDetailData),
    Remote(RemoteSessionDetailData),
    Teammate(TeammateDetailData),
    Dream(DreamDetailData),
    Unsupported,
}
#[derive(Clone, Debug, PartialEq)]
pub struct BackgroundTasksDialogItem {
    pub id: String,
    pub category: BackgroundTaskCategory,
    pub label: String,
    pub status: TaskStatus,
    pub start_time: u64,
    pub row: Option<BackgroundTaskData>,
    pub detail: BackgroundTaskDetailData,
    pub team_name: Option<String>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum BackgroundTasksDialogAction {
    Stop(String),
    Foreground(String),
    ViewLeader,
    Remote(RemoteSessionDetailAction),
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum ViewState {
    List,
    Detail(String),
}
#[derive(Clone, Copy)]
enum InputAction {
    Previous,
    Next,
    Accept,
    Back,
    Stop,
    Foreground,
}

/// CC `allSelectableItems`' order, which is also the render order
/// (`BackgroundTasksDialog.tsx:271-283`).
const CATEGORY_ORDER: [BackgroundTaskCategory; 8] = [
    BackgroundTaskCategory::Leader,
    BackgroundTaskCategory::Teammate,
    BackgroundTaskCategory::Shell,
    BackgroundTaskCategory::Monitor,
    BackgroundTaskCategory::Remote,
    BackgroundTaskCategory::LocalAgent,
    BackgroundTaskCategory::Workflow,
    BackgroundTaskCategory::Dream,
];

/// The id CC gives the leader entry (`:256`).
const LEADER_ITEM_ID: &str = "__leader__";

/// Maps to CC `BackgroundTasksDialog.tsx:223-285`: the items the list shows
/// and the arrows walk — the foregrounded local agent left out, teammates left
/// to the spinner tree when it is expanded, and the leader first whenever a
/// teammate remains, so the user can foreground back to it.
fn selectable_items(
    items: &[BackgroundTasksDialogItem],
    foregrounded: Option<&str>,
    spinner_tree: bool,
) -> Vec<BackgroundTasksDialogItem> {
    let mut items = items
        .iter()
        .filter(|item| {
            !(item.category == BackgroundTaskCategory::LocalAgent
                && foregrounded == Some(item.id.as_str()))
                && !(spinner_tree && item.category == BackgroundTaskCategory::Teammate)
        })
        .cloned()
        .collect::<Vec<_>>();
    items.sort_by(|a, b| {
        let a_running = a.status == TaskStatus::Running;
        let b_running = b.status == TaskStatus::Running;
        b_running
            .cmp(&a_running)
            .then_with(|| b.start_time.cmp(&a.start_time))
    });
    if items
        .iter()
        .any(|item| item.category == BackgroundTaskCategory::Teammate)
    {
        items.push(BackgroundTasksDialogItem {
            id: LEADER_ITEM_ID.to_string(),
            category: BackgroundTaskCategory::Leader,
            label: format!("@{}", crate::utils::swarm::constants::TEAM_LEAD_NAME),
            status: TaskStatus::Running,
            start_time: 0,
            row: None,
            detail: BackgroundTaskDetailData::Unsupported,
            team_name: None,
        });
    }
    CATEGORY_ORDER
        .into_iter()
        .flat_map(|category| {
            items
                .iter()
                .filter(move |item| item.category == category)
                .cloned()
        })
        .collect()
}

/// Maps to CC `BackgroundTasksDialog.tsx:160-169`
/// `getSelectableBackgroundTasks`: how many tasks the dialog opens on, to skip
/// the list when there is exactly one (`:197-204`). Unlike the list it keeps
/// spinner-tree teammates and has no leader entry.
fn selectable_background_task_count(
    items: &[BackgroundTasksDialogItem],
    foregrounded: Option<&str>,
) -> usize {
    items
        .iter()
        .filter(|item| {
            !(item.category == BackgroundTaskCategory::LocalAgent
                && foregrounded == Some(item.id.as_str()))
        })
        .count()
}

/// `onDone(text, { display: 'system' })`, the shape of every close the
/// dialog itself makes.
fn system_done(text: &str) -> LocalCommandUiDone {
    LocalCommandUiDone {
        result: Some(text.to_string()),
        display: Some(crate::types::command::CommandResultDisplay::System),
        ..Default::default()
    }
}

#[derive(Default, Props)]
pub struct BackgroundTasksDialogProps<'a> {
    /// Maps to CC `Props.toolUseContext`; Some selects the live task store.
    pub tool_use_context: Option<Arc<crate::tool::ToolUseContext>>,
    /// Native footer carrier for the same AppStore, without synthesizing a ToolUseContext.
    pub app_store: Option<crate::state::store::AppStore>,
    /// Pure view fixtures; live callers supply tool_use_context or app_store.
    pub items: Vec<BackgroundTasksDialogItem>,
    pub foregrounded_task_id: Option<String>,
    pub show_spinner_tree: bool,
    pub initial_detail_task_id: Option<String>,
    /// CC `onDone: LocalJSXCommandOnDone`.
    pub on_done: HandlerMut<'a, LocalCommandUiDone>,
    pub on_action: HandlerMut<'a, BackgroundTasksDialogAction>,
}

/// Maps to CC `BackgroundTasksDialog.tsx:298-308,329-413,517-523`: the kill
/// each task type has, and entering or leaving a teammate's view
/// (`state/teammateViewHelpers.ts`). Both live entries act on the store;
/// fixtures, and a live mount with no store, get the action through
/// `on_action`.
fn dispatch_action(
    props: &mut BackgroundTasksDialogProps<'_>,
    action: BackgroundTasksDialogAction,
    store: Option<&crate::state::store::AppStore>,
) {
    use crate::tasks::types::TaskState;
    let live = props.tool_use_context.is_some() || props.app_store.is_some();
    // Remote sessions have no runtime here; their detail actions stay with the
    // caller, as every action does for a fixture.
    if !live || matches!(action, BackgroundTasksDialogAction::Remote(_)) {
        (props.on_action)(action);
        return;
    }
    let Some(store) = store else {
        (props.on_action)(action);
        return;
    };
    match &action {
        BackgroundTasksDialogAction::Stop(id) => {
            let task = store.get().tasks.get(id).cloned();
            match task.as_deref() {
                Some(TaskState::LocalShell(_)) => {
                    crate::tasks::local_shell_task::kill_shell_tasks::kill_task(id, store);
                }
                Some(TaskState::LocalAgent(_)) => {
                    crate::tasks::local_agent_task::kill_async_agent(id, store);
                }
                Some(TaskState::InProcessTeammate(_)) => {
                    crate::tasks::in_process_teammate_task::kill_in_process_teammate(id, store);
                }
                Some(TaskState::Dream(_)) => {
                    crate::tasks::dream_task::kill_dream_task(id, store);
                }
                // Remote agents, workflows and MCP monitors have no runtime
                // here, so no row to stop.
                Some(TaskState::Other(_)) | None => {}
            }
        }
        BackgroundTasksDialogAction::Foreground(id) => {
            crate::state::teammate_view_helpers::enter_teammate_view(id, store);
        }
        BackgroundTasksDialogAction::ViewLeader => {
            crate::state::teammate_view_helpers::exit_teammate_view(store);
        }
        BackgroundTasksDialogAction::Remote(_) => {}
    }
}

#[component]
pub fn BackgroundTasksDialog<'a>(
    props: &mut BackgroundTasksDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // CC `BackgroundTasksDialog.tsx:180-184`.
    let kill_agents_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "chat:killAgents",
        crate::keybindings::types::ContextName::Chat,
        "ctrl+x ctrl+k",
    );
    // CC `Item`'s `useTerminalSize()` (`:935`), read here for every row.
    let terminal_columns = hooks.use_terminal_size().0;
    // CC's useAppState selectors read `AppState.tasks`, as the items below do.
    // No filesystem I/O in this snapshot. The kills write through
    // `useSetAppState()` (`:176-179`) — the provider's store; a mount with no
    // provider (a fixture) uses the store it was handed.
    let live_store = hooks
        .try_use_context::<crate::state::store::AppStore>()
        .map(|store| store.clone())
        .or_else(|| props.app_store.clone());
    let live = props.tool_use_context.is_some() || props.app_store.is_some();
    let subscribed =
        crate::state::app_state::use_app_state_maybe_outside_of_provider(&mut hooks, |state| {
            (
                state.tasks.clone(),
                state.foregrounded_task_id.clone(),
                state.expanded_view,
            )
        });
    let live_state = if live {
        subscribed.or_else(|| {
            live_store.as_ref().map(|store| {
                let state = store.get();
                (
                    state.tasks.clone(),
                    state.foregrounded_task_id.clone(),
                    state.expanded_view,
                )
            })
        })
    } else {
        None
    };
    let (source_items, foregrounded, spinner_tree) =
        if let Some((tasks, foregrounded, view)) = live_state {
            (
                background_task_items(&tasks),
                foregrounded,
                view == crate::state::app_state_store::ExpandedView::Teammates,
            )
        } else {
            (
                props.items.clone(),
                props.foregrounded_task_id.clone(),
                props.show_spinner_tree,
            )
        };
    let items = selectable_items(&source_items, foregrounded.as_deref(), spinner_tree);
    // CC `:192-206`: a caller's task, or the only task there is.
    let initial_id = props.initial_detail_task_id.clone().or_else(|| {
        (selectable_background_task_count(&source_items, foregrounded.as_deref()) == 1)
            .then(|| {
                source_items
                    .iter()
                    .find(|item| {
                        !(item.category == BackgroundTaskCategory::LocalAgent
                            && foregrounded.as_deref() == Some(item.id.as_str()))
                    })
                    .map(|item| item.id.clone())
            })
            .flatten()
    });
    // CC skippedListOnMount is a ref, not a fresh decision after task changes.
    let mut skipped_list_on_mount = hooks.use_state(|| initial_id.is_some());
    let overlay_store = hooks
        .try_use_context::<crate::state::store::AppStore>()
        .map(|store| store.clone());
    // CC BackgroundTasksDialog.tsx:211. The guard covers list, details and
    // removal transitions, and unregisters only when the whole dialog unmounts.
    let _overlay = hooks.use_state(move || {
        overlay_store.map(|store| {
            crate::context::overlay_context::OverlayRegistration::register(
                store,
                "background-tasks-dialog",
            )
        })
    });
    let mut view =
        hooks.use_state(move || initial_id.map(ViewState::Detail).unwrap_or(ViewState::List));
    let mut selected = hooks.use_state(|| 0usize);
    // The keys of one read, and the details' callbacks, in order: CC runs
    // every one's handler.
    let mut pending = hooks.use_state(Vec::<InputAction>::new);
    let mut pending_action = hooks.use_state(Vec::<BackgroundTasksDialogAction>::new);
    let mut pending_done = hooks.use_state(|| None::<LocalCommandUiDone>);
    let owner_actions = if pending_action.read().is_empty() {
        Vec::new()
    } else {
        std::mem::take(&mut *pending_action.write())
    };
    for action in owner_actions {
        dispatch_action(props, action, live_store.as_ref());
    }
    let done = { pending_done.read().clone() };
    if let Some(done) = done {
        pending_done.set(None);
        (props.on_done)(done);
    }
    if selected.get() >= items.len() && !items.is_empty() {
        selected.set(items.len() - 1);
    }
    let actions = if pending.read().is_empty() {
        Vec::new()
    } else {
        std::mem::take(&mut *pending.write())
    };
    // CC's handlers read the render's `selectedIndex`; only the arrows'
    // updates are functional.
    let current = items.get(selected.get());
    for action in actions {
        match action {
            InputAction::Previous => selected.set(selected.get().saturating_sub(1)),
            InputAction::Next => {
                selected.set((selected.get() + 1).min(items.len().saturating_sub(1)))
            }
            InputAction::Accept => {
                if let Some(item) = current {
                    if item.category == BackgroundTaskCategory::Leader {
                        dispatch_action(
                            props,
                            BackgroundTasksDialogAction::ViewLeader,
                            live_store.as_ref(),
                        );
                        (props.on_done)(system_done("Viewing leader"));
                    } else {
                        view.set(ViewState::Detail(item.id.clone()));
                    }
                }
            }
            InputAction::Back => {
                let back_view = { view.read().clone() };
                match back_view {
                    ViewState::List => {
                        (props.on_done)(system_done("Background tasks dialog dismissed"))
                    }
                    ViewState::Detail(_) if skipped_list_on_mount.get() && items.len() <= 1 => {
                        (props.on_done)(system_done("Background tasks dialog dismissed"))
                    }
                    ViewState::Detail(_) => {
                        skipped_list_on_mount.set(false);
                        view.set(ViewState::List);
                    }
                }
            }
            InputAction::Stop => {
                if let Some(item) = current.filter(|item| {
                    item.status == TaskStatus::Running
                        && item.category != BackgroundTaskCategory::Leader
                }) {
                    dispatch_action(
                        props,
                        BackgroundTasksDialogAction::Stop(item.id.clone()),
                        live_store.as_ref(),
                    );
                }
            }
            InputAction::Foreground => {
                if let Some(item) = current {
                    // CC :379-391: only a running teammate is foregrounded.
                    if item.category == BackgroundTaskCategory::Teammate
                        && item.status == TaskStatus::Running
                    {
                        dispatch_action(
                            props,
                            BackgroundTasksDialogAction::Foreground(item.id.clone()),
                            live_store.as_ref(),
                        );
                        (props.on_done)(system_done("Viewing teammate"));
                    } else if item.category == BackgroundTaskCategory::Leader {
                        dispatch_action(
                            props,
                            BackgroundTasksDialogAction::ViewLeader,
                            live_store.as_ref(),
                        );
                        (props.on_done)(system_done("Viewing leader"));
                    }
                }
            }
        }
    }
    let current_view = { view.read().clone() };
    let list_active = current_view == ViewState::List;
    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    for (name, context, action, active) in [
        (
            "confirm:previous",
            ContextName::Confirmation,
            InputAction::Previous,
            list_active,
        ),
        (
            "confirm:next",
            ContextName::Confirmation,
            InputAction::Next,
            list_active,
        ),
        (
            "confirm:yes",
            ContextName::Confirmation,
            InputAction::Accept,
            list_active,
        ),
    ] {
        let mut pending = pending;
        use_keybinding(
            &mut hooks,
            runtime.clone(),
            name,
            context,
            move || active,
            move || {
                pending.write().push(action);
                true
            },
        );
    }
    // CC `:315-393` `handleKeyDown`, the list's raw `onKeyDown` (Escape is
    // `Dialog`'s `onCancel`). CC's `e.key` (`ink/events/keyboard-event.ts:33-52`)
    // is 'left' under any modifier and a letter's own name under Ctrl (and
    // under Alt as CSI-u terminals report it; the legacy ESC-prefixed Alt,
    // which CC leaves as the raw sequence, reads the same here) — so the
    // first Ctrl+X of the `chat:killAgents` chord stops the selected task, as
    // in CC. Its `preventDefault` stops nothing else from hearing the key.
    hooks.use_propagated_terminal_events({
        let mut pending = pending;
        move |event| {
            let TerminalEvent::Key(key) = event.event() else {
                return;
            };
            if !list_active || key.kind == KeyEventKind::Release {
                return;
            }
            let action = match key.code {
                KeyCode::Left => InputAction::Back,
                KeyCode::Char('x') => InputAction::Stop,
                KeyCode::Char('f') => InputAction::Foreground,
                _ => return,
            };
            pending.write().push(action);
        }
    });

    if let ViewState::Detail(id) = current_view {
        // CC `:460-465` reads the task itself, not the list: a teammate the
        // expanded spinner tree keeps out of the list still has its details.
        let Some(item) = source_items.iter().find(|item| item.id == id) else {
            // CC :419-445: vanished/finished details return to the original
            // list unless the caller entered directly into a single detail.
            if skipped_list_on_mount.get() {
                pending_done.set(Some(system_done("Background tasks dialog dismissed")));
            } else {
                view.set(ViewState::List);
            }
            return element! { Fragment }.into_any();
        };
        let mut done = pending_done;
        let mut back = pending;
        let mut stop = pending_action;
        let item_id = item.id.clone();
        // CC :467-583. Shell, agent, remote and teammate details get the
        // command's own onDone (the agent and teammate ones call it bare,
        // `onDone()`, which is the default display with no result); dream's
        // is wrapped in the dismissal.
        return match &item.detail {
            BackgroundTaskDetailData::Shell(data) => element! { ShellDetailDialog(key: format!("shell-{}", item.id), shell: Some(data.clone()), on_done: move |result| done.set(Some(result)), on_back: move |_| back.write().push(InputAction::Back), on_kill_shell: move |_| stop.write().push(BackgroundTasksDialogAction::Stop(item_id.clone()))) }.into_any(),
            BackgroundTaskDetailData::Agent(data) => element! { AsyncAgentDetailDialog(key: format!("agent-{}", item.id), agent: Some(data.clone()), on_done: move |_| done.set(Some(LocalCommandUiDone::default())), on_back: move |_| back.write().push(InputAction::Back), on_kill_agent: move |_| stop.write().push(BackgroundTasksDialogAction::Stop(item_id.clone()))) }.into_any(),
            BackgroundTaskDetailData::Remote(data) => element! { RemoteSessionDetailDialog(key: format!("session-{}", item.id), session: Some(data.clone()), on_done: move |result| done.set(Some(result)), on_back: move |_| back.write().push(InputAction::Back), on_kill: move |_| stop.write().push(BackgroundTasksDialogAction::Stop(item_id.clone())), on_action: move |action| stop.write().push(BackgroundTasksDialogAction::Remote(action))) }.into_any(),
            BackgroundTaskDetailData::Teammate(data) => {
                let kill_id = item_id.clone();
                let foreground_id = item_id.clone();
                // CC :517-523: foregrounding enters the teammate view, then
                // `onDone('Viewing teammate', { display: 'system' })`.
                element! { InProcessTeammateDetailDialog(key: format!("teammate-{}", item.id), teammate: Some(data.clone()), on_done: move |_| done.set(Some(LocalCommandUiDone::default())), on_back: move |_| back.write().push(InputAction::Back), on_kill: move |_| stop.write().push(BackgroundTasksDialogAction::Stop(kill_id.clone())), on_foreground: move |_| { stop.write().push(BackgroundTasksDialogAction::Foreground(foreground_id.clone())); done.set(Some(system_done("Viewing teammate"))); }) }.into_any()
            },
            BackgroundTaskDetailData::Dream(data) => element! { DreamDetailDialog(key: format!("dream-{}", item.id), task: Some(data.clone()), on_done: move |_| done.set(Some(system_done("Background tasks dialog dismissed"))), on_back: move |_| back.write().push(InputAction::Back), on_kill: move |_| stop.write().push(BackgroundTasksDialogAction::Stop(item_id.clone()))) }.into_any(),
            BackgroundTaskDetailData::Unsupported => { view.set(ViewState::List); element! { Fragment }.into_any() }
        };
    }

    let running_shells = items
        .iter()
        .filter(|item| {
            item.category == BackgroundTaskCategory::Shell && item.status == TaskStatus::Running
        })
        .count();
    // CC `:589-593`: remote sessions count while running or pending, local
    // agents only while running.
    let running_agents = items
        .iter()
        .filter(|item| match item.category {
            BackgroundTaskCategory::Remote => {
                matches!(item.status, TaskStatus::Running | TaskStatus::Pending)
            }
            BackgroundTaskCategory::LocalAgent => item.status == TaskStatus::Running,
            _ => false,
        })
        .count();
    // CC `:594` counts `teammateTasks`, whose leader entry is 'running': one
    // running teammate reads "2 agents".
    let running_teammates = items
        .iter()
        .filter(|item| {
            matches!(
                item.category,
                BackgroundTaskCategory::Leader | BackgroundTaskCategory::Teammate
            ) && item.status == TaskStatus::Running
        })
        .count();
    let subtitle = [
        (running_teammates, "agent", "agents"),
        (running_shells, "active shell", "active shells"),
        (running_agents, "active agent", "active agents"),
    ]
    .into_iter()
    .filter(|(count, _, _)| *count > 0)
    .map(|(count, one, many)| format!("{count} {}", if count == 1 { one } else { many }))
    .collect::<Vec<_>>()
    .join(" · ");
    let current = items.get(selected.get());
    // CC `:648-656`: while any local agent runs, the kill-all chord.
    let stop_all_agents = if items.iter().any(|item| {
        item.category == BackgroundTaskCategory::LocalAgent && item.status == TaskStatus::Running
    }) {
        format!(" · {kill_agents_shortcut} to stop all agents")
    } else {
        String::new()
    };
    let guide = format!(
        "↑/↓ to select · Enter to view{}{}{stop_all_agents} · ←/Esc to close",
        if current.is_some_and(|item| item.category == BackgroundTaskCategory::Teammate
            && item.status == TaskStatus::Running)
        {
            " · f to foreground"
        } else {
            ""
        },
        if current.is_some_and(|item| item.category != BackgroundTaskCategory::Leader
            && item.status == TaskStatus::Running)
        {
            " · x to stop"
        } else {
            ""
        }
    );
    let theme = hooks.use_context::<Theme>();
    let in_category = |category: BackgroundTaskCategory| {
        items
            .iter()
            .filter(move |item| item.category == category)
            .collect::<Vec<_>>()
    };
    let teammate_tasks = items
        .iter()
        .filter(|item| {
            matches!(
                item.category,
                BackgroundTaskCategory::Leader | BackgroundTaskCategory::Teammate
            )
        })
        .collect::<Vec<_>>();
    let bash_tasks = in_category(BackgroundTaskCategory::Shell);
    let mcp_monitors = in_category(BackgroundTaskCategory::Monitor);
    let remote_sessions = in_category(BackgroundTaskCategory::Remote);
    let agent_tasks = in_category(BackgroundTaskCategory::LocalAgent);
    let workflow_tasks = in_category(BackgroundTaskCategory::Workflow);
    let dream_tasks = in_category(BackgroundTaskCategory::Dream);
    let row_context = ItemRowContext {
        current_id: current.map(|item| item.id.as_str()),
        // CC `Item` (`:935-939`).
        max_activity_width: (terminal_columns as usize).saturating_sub(26).max(30),
        use_grey_pointer: crate::coordinator::coordinator_mode::is_coordinator_mode(),
        theme: &theme,
    };
    // CC `:688-859`: each group's header (when it has one) and rows, a blank
    // line above it when any group came before.
    let mut groups = Vec::<AnyElement<'static>>::new();
    let mut push_group = |header: Option<AnyElement<'static>>, rows: Vec<AnyElement<'static>>| {
        let margin_top = if groups.is_empty() { 0u32 } else { 1u32 };
        groups.push(
            element! { View(flex_direction: FlexDirection::Column, margin_top: margin_top) {
                #(header)
                View(flex_direction: FlexDirection::Column) { #(rows) }
            }}
            .into_any(),
        );
    };
    if !teammate_tasks.is_empty() {
        let header =
            (!bash_tasks.is_empty() || !remote_sessions.is_empty() || !agent_tasks.is_empty())
                .then(|| {
                    group_header(
                        &theme,
                        "Agents",
                        teammate_tasks
                            .iter()
                            .filter(|item| item.category != BackgroundTaskCategory::Leader)
                            .count(),
                    )
                });
        push_group(header, teammate_task_groups(&teammate_tasks, &row_context));
    }
    if !bash_tasks.is_empty() {
        let header =
            (!teammate_tasks.is_empty() || !remote_sessions.is_empty() || !agent_tasks.is_empty())
                .then(|| group_header(&theme, "Shells", bash_tasks.len()));
        push_group(header, item_rows(&bash_tasks, &row_context));
    }
    for (label, group) in [
        ("Monitors", &mcp_monitors),
        ("Remote agents", &remote_sessions),
        ("Local agents", &agent_tasks),
        ("Workflows", &workflow_tasks),
    ] {
        if !group.is_empty() {
            push_group(
                Some(group_header(&theme, label, group.len())),
                item_rows(group, &row_context),
            );
        }
    }
    if !dream_tasks.is_empty() {
        push_group(None, item_rows(&dream_tasks, &row_context));
    }
    let mut cancel = pending;
    element! { Dialog(title: "Background tasks".to_string(), subtitle: (!subtitle.is_empty()).then_some(subtitle), color: Some(theme.background), input_guide: Some(guide), on_cancel: move |_| cancel.write().push(InputAction::Back)) {
        #(if items.is_empty() {
            vec![element! { Text(content: "No tasks currently running".to_string(), color: theme.inactive) }.into_any()]
        } else {
            vec![element! { View(flex_direction: FlexDirection::Column) { #(groups) } }.into_any()]
        })
    }}.into_any()
}

/// CC `<Text dimColor><Text bold>{'  '}Label</Text> ({count})</Text>`.
/// `dimColor` is `ThemedText`'s `inactive` foreground
/// (`design-system/ThemedText.tsx:108-113`), throughout this dialog.
fn group_header(theme: &Theme, label: &str, count: usize) -> AnyElement<'static> {
    let mut label = StyledSegment::new(format!("  {label}"));
    label.styles.bold = Some(true);
    element! { Text(
        color: theme.inactive,
        segments: Some(vec![label, StyledSegment::new(format!(" ({count})"))]),
    ) }
    .into_any()
}

/// What every row of the list reads besides its own item.
struct ItemRowContext<'a> {
    current_id: Option<&'a str>,
    max_activity_width: usize,
    use_grey_pointer: bool,
    theme: &'a Theme,
}

fn item_rows(
    items: &[&BackgroundTasksDialogItem],
    context: &ItemRowContext<'_>,
) -> Vec<AnyElement<'static>> {
    items.iter().map(|item| item_row(item, context)).collect()
}

/// Maps to CC `BackgroundTasksDialog.tsx:928-958` `Item`: the pointer, dimmed
/// in coordinator mode, then the row in a `<Text>` whose `suggestion` color
/// the row's uncolored text inherits while it is selected — not its
/// `dimColor` parts, which are `inactive` of their own.
fn item_row(item: &BackgroundTasksDialogItem, context: &ItemRowContext<'_>) -> AnyElement<'static> {
    let is_selected = context.current_id == Some(item.id.as_str());
    let pointer = if is_selected {
        format!("{} ", crate::constants::figures::get().pointer)
    } else {
        "  ".to_string()
    };
    let row_color = (is_selected && !context.use_grey_pointer).then_some(context.theme.suggestion);
    let row: AnyElement<'static> = if item.category == BackgroundTaskCategory::Leader {
        element! { Text(content: format!("@{}", crate::utils::swarm::constants::TEAM_LEAD_NAME), color: row_color) }.into_any()
    } else {
        match item.row.as_ref() {
            Some(row) => match super::background_task::background_task_segments(
                row,
                Some(context.max_activity_width),
                context.theme,
            ) {
                Some(segments) => element! { Text(segments: Some(segments), color: row_color) }.into_any(),
                // A remote session's animated progress stays a component, so it
                // takes no inherited color.
                None => element! { BackgroundTask(task: Some(row.clone()), max_activity_width: Some(context.max_activity_width)) }.into_any(),
            },
            None => element! { Text(content: item.label.clone(), color: row_color) }.into_any(),
        }
    };
    element! { View(flex_direction: FlexDirection::Row) {
        Text(content: pointer, color: (context.use_grey_pointer && is_selected).then_some(context.theme.inactive))
        #(vec![row])
    }}
    .into_any()
}

/// Maps to CC `BackgroundTasksDialog.tsx:960-1012` `TeammateTaskGroups`: the
/// teammates by team, in the order each team first appears, every team headed
/// by its member count and listing the leader first.
fn teammate_task_groups(
    teammate_tasks: &[&BackgroundTasksDialogItem],
    context: &ItemRowContext<'_>,
) -> Vec<AnyElement<'static>> {
    let leader_items = teammate_tasks
        .iter()
        .copied()
        .filter(|item| item.category == BackgroundTaskCategory::Leader)
        .collect::<Vec<_>>();
    let mut teams = Vec::<(String, Vec<&BackgroundTasksDialogItem>)>::new();
    for item in teammate_tasks
        .iter()
        .copied()
        .filter(|item| item.category == BackgroundTaskCategory::Teammate)
    {
        let team_name = item.team_name.clone().unwrap_or_default();
        match teams.iter_mut().find(|(name, _)| *name == team_name) {
            Some((_, group)) => group.push(item),
            None => teams.push((team_name, vec![item])),
        }
    }
    teams
        .into_iter()
        .map(|(team_name, members)| {
            let member_count = members.len() + leader_items.len();
            let mut rows = vec![
                element! { Text(content: format!("  Team: {team_name} ({member_count})"), color: context.theme.inactive) }
                    .into_any(),
            ];
            rows.extend(item_rows(&leader_items, context));
            rows.extend(item_rows(&members, context));
            element! { View(flex_direction: FlexDirection::Column) { #(rows) } }.into_any()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(
        id: &str,
        category: BackgroundTaskCategory,
        status: TaskStatus,
        start: u64,
    ) -> BackgroundTasksDialogItem {
        BackgroundTasksDialogItem {
            id: id.to_string(),
            category,
            label: id.to_string(),
            status,
            start_time: start,
            row: None,
            detail: BackgroundTaskDetailData::Unsupported,
            team_name: None,
        }
    }
    #[test]
    fn selectable_items_matches_official_running_before_newer_pending() {
        // CC BackgroundTasksDialog.tsx:229-236: only "running" gets priority;
        // this is the final list used by keyboard navigation and rendering.
        let values = vec![
            item(
                "pending-newest",
                BackgroundTaskCategory::LocalAgent,
                TaskStatus::Pending,
                3000,
            ),
            item(
                "running-oldest",
                BackgroundTaskCategory::LocalAgent,
                TaskStatus::Running,
                1000,
            ),
            item(
                "running-newer",
                BackgroundTaskCategory::LocalAgent,
                TaskStatus::Running,
                2000,
            ),
        ];
        let final_list = selectable_items(&values, None, false);
        assert_eq!(
            final_list
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["running-newer", "running-oldest", "pending-newest"]
        );
    }

    #[test]
    fn filtering_sorting_and_category_order_match_list_contract() {
        let items = vec![
            item(
                "old-shell",
                BackgroundTaskCategory::Shell,
                TaskStatus::Completed,
                1,
            ),
            item(
                "agent",
                BackgroundTaskCategory::LocalAgent,
                TaskStatus::Running,
                2,
            ),
            item(
                "new-shell",
                BackgroundTaskCategory::Shell,
                TaskStatus::Running,
                3,
            ),
        ];
        let result = selectable_items(&items, Some("agent"), false);
        assert_eq!(
            result
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["new-shell", "old-shell"]
        );
    }
    #[test]
    fn list_renders_categories_summary_selection_and_guidance() {
        let items = vec![
            item(
                "shell",
                BackgroundTaskCategory::Shell,
                TaskStatus::Running,
                1,
            ),
            item(
                "remote",
                BackgroundTaskCategory::Remote,
                TaskStatus::Running,
                2,
            ),
        ];
        let text = element! { ContextProvider(value: Context::owned(*crate::utils::theme::current())) { BackgroundTasksDialog(items: items) } }.render(Some(120)).to_string();
        assert!(text.contains("Background tasks"));
        assert!(text.contains("1 active shell · 1 active agent"));
        assert!(text.contains("Shells (1)"));
        assert!(text.contains("Remote agents (1)"));
        assert!(text.contains("x to stop"));
    }

    /// CC `BackgroundTasksDialog.tsx:180-184`, `:648-656`: while a local agent
    /// runs, the guide offers the `chat:killAgents` chord (here its fallback,
    /// with no keybinding context) to stop them all.
    #[test]
    fn guide_offers_stopping_all_agents_while_one_runs_like_official() {
        let render = |items: Vec<BackgroundTasksDialogItem>| {
            element! { ContextProvider(value: Context::owned(*crate::utils::theme::current())) { BackgroundTasksDialog(items: items) } }
                .render(Some(160))
                .to_string()
        };
        let running = render(vec![item(
            "agent",
            BackgroundTaskCategory::LocalAgent,
            TaskStatus::Running,
            1,
        )]);
        assert!(
            running.contains("ctrl+x ctrl+k to stop all agents · ←/Esc to close"),
            "canvas=\n{running}"
        );
        // CC `:648` asks `status === 'running'` only.
        for status in [TaskStatus::Completed, TaskStatus::Pending] {
            let idle = render(vec![item(
                "agent",
                BackgroundTaskCategory::LocalAgent,
                status,
                1,
            )]);
            assert!(!idle.contains("stop all agents"), "canvas=\n{idle}");
        }
    }

    #[derive(Default, Props)]
    struct DialogProbeProps {
        items: Vec<BackgroundTasksDialogItem>,
        cancellations: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        /// Told of each cancel, which draws nothing of its own.
        cancelled: Option<async_channel::Sender<()>>,
        dones: std::sync::Arc<std::sync::Mutex<Vec<LocalCommandUiDone>>>,
    }

    #[component]
    fn DialogProbe(props: &DialogProbeProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let store = hooks.use_context::<crate::state::store::AppStore>().clone();
        let mut open = hooks.use_state(|| true);
        let mut items = hooks.use_state(|| props.items.clone());
        let cancellations = props.cancellations.clone();
        let cancelled = props.cancelled.clone();
        crate::hooks::use_cancel_request::use_cancel_request(
            &mut hooks,
            crate::hooks::use_cancel_request::UseCancelRequestOptions {
                app_store: store,
                can_cancel_running_task: || true,
                on_cancel: move || {
                    cancellations.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if let Some(cancelled) = &cancelled {
                        let _ = cancelled.try_send(());
                    }
                },
                on_agents_killed: std::sync::Arc::new(|| {}),
                is_context_blocked: false,
            },
        );
        hooks.use_propagated_terminal_events(move |event| {
            if let TerminalEvent::Key(key) = event.event() {
                match key.code {
                    KeyCode::F(2) => {
                        let next = items
                            .read()
                            .iter()
                            .filter(|item| item.id != "a")
                            .cloned()
                            .collect();
                        items.set(next);
                    }
                    KeyCode::F(3) => {
                        let mut next = items.read().clone();
                        next.push(shell_item("b"));
                        items.set(next);
                    }
                    KeyCode::F(4) => {
                        let next = items
                            .read()
                            .iter()
                            .filter(|item| item.id != "b")
                            .cloned()
                            .collect();
                        items.set(next);
                    }
                    _ => return,
                }
                event.stop_propagation();
            }
        });
        element! { View(flex_direction: FlexDirection::Column) {
            Text(content: if open.get() { "probe-open" } else { "probe-closed" })
            #(open.get().then(|| {
                let dones = props.dones.clone();
                element! { BackgroundTasksDialog(
                    items: items.read().clone(),
                    on_done: move |done| {
                        dones.lock().unwrap().push(done);
                        open.set(false);
                    },
                ) }
            }))
        }}
    }

    fn shell_item(id: &str) -> BackgroundTasksDialogItem {
        let mut value = item(id, BackgroundTaskCategory::Shell, TaskStatus::Running, 1);
        value.detail = BackgroundTaskDetailData::Shell(ShellDetailData {
            id: id.into(),
            status: TaskStatus::Running,
            command: format!("shell-{id}"),
            output: Some(Default::default()),
            ..Default::default()
        });
        value
    }

    async fn wait_probe_frame<S>(frames: &mut S, needle: &str) -> String
    where
        S: futures::Stream<Item = Canvas> + Unpin,
    {
        use futures::StreamExt;
        // A needle that never shows leaves the test to the harness timeout,
        // naming it on stderr.
        eprintln!("task dialog: waiting for {needle:?}");
        loop {
            let last = frames.next().await.expect("the probe ended").to_string();
            if last.contains(needle) {
                return last;
            }
        }
    }

    #[test]
    fn task_dialog_matches_official_escape_and_removal_lifecycle() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        futures::executor::block_on(async {
            // CC BackgroundTasksDialog.tsx:186-211,419-461 +
            // useCancelRequest.ts:141-154: modal ownership survives task changes.
            for initial_count in [1, 2] {
                let store = crate::state::store::AppStore::new(Default::default(), None);
                let cancellations = Arc::new(AtomicUsize::new(0));
                let dones = Arc::new(std::sync::Mutex::new(Vec::new()));
                let runtime = KeybindingRuntime::with_default_bindings();
                let mut items = vec![shell_item("a")];
                if initial_count == 2 {
                    items.push(shell_item("b"));
                }
                let (tx, rx) = async_channel::unbounded();
                let (cancelled, cancels) = async_channel::unbounded();
                let mut app = element! { ContextProvider(value: Context::owned(store.clone())) {
                    ContextProvider(value: Context::owned(runtime)) {
                        ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                            DialogProbe(items: items, cancellations: cancellations.clone(), cancelled: Some(cancelled), dones: dones.clone())
                        }
                    }
                }};
                let mut frames = Box::pin(app.mock_terminal_render_loop(
                    MockTerminalConfig::with_events(rx).with_size(100, 30),
                ));
                wait_probe_frame(
                    &mut frames,
                    if initial_count == 1 {
                        "Shell details"
                    } else {
                        "Background tasks"
                    },
                )
                .await;
                assert!(
                    store
                        .get()
                        .active_overlays
                        .contains("background-tasks-dialog")
                );
                let send = |code| {
                    tx.try_send(TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code)))
                        .unwrap()
                };
                if initial_count == 2 {
                    send(KeyCode::Enter);
                    wait_probe_frame(&mut frames, "shell-a").await;
                    send(KeyCode::F(2));
                    wait_probe_frame(&mut frames, "Background tasks").await;
                    assert!(
                        store
                            .get()
                            .active_overlays
                            .contains("background-tasks-dialog")
                    );
                    send(KeyCode::Enter);
                    wait_probe_frame(&mut frames, "shell-b").await;
                    send(KeyCode::Left);
                    // Initially a list: shrinking to one item must not turn Back into close.
                    wait_probe_frame(&mut frames, "Background tasks").await;
                }
                send(KeyCode::Esc);
                wait_probe_frame(&mut frames, "probe-closed").await;
                // A single shell opens straight into its details, whose
                // dismissal is the shell dialog's own (ShellDetailDialog.tsx:91);
                // the list's is `handleCancel` (BackgroundTasksDialog.tsx:660-661).
                // Both are system.
                assert_eq!(
                    *dones.lock().unwrap(),
                    vec![system_done(if initial_count == 1 {
                        "Shell details dismissed"
                    } else {
                        "Background tasks dialog dismissed"
                    })]
                );
                assert_eq!(
                    cancellations.load(Ordering::SeqCst),
                    0,
                    "dismissal aborted main query"
                );
                assert!(!crate::context::overlay_context::is_overlay_active(&store));
                send(KeyCode::Esc);
                // The real cancel hook takes Esc once the dialog is gone; the
                // cancel draws nothing, so the run waits on its signal while
                // reading frames, which keeps the loop handling the key.
                eprintln!("task dialog: waiting for the cancel hook to take Esc");
                while cancellations.load(Ordering::SeqCst) == 0 {
                    crate::utils::race(
                        async {
                            futures::StreamExt::next(&mut frames)
                                .await
                                .expect("the probe ended");
                        },
                        async {
                            let _ = cancels.recv().await;
                        },
                    )
                    .await;
                }
                assert_eq!(cancellations.load(Ordering::SeqCst), 1);
            }
        });
    }

    #[test]
    fn agent_detail_completion_is_the_bare_on_done_like_official() {
        // CC AsyncAgentDetailDialog.tsx:48/:61/:130 hand the command's onDone
        // no arguments: the default display with no result, not a dismissal.
        use futures::StreamExt;
        futures::executor::block_on(async {
            let store = crate::state::store::AppStore::new(Default::default(), None);
            let dones = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let mut agent = item(
                "agent-a",
                BackgroundTaskCategory::LocalAgent,
                TaskStatus::Running,
                1,
            );
            agent.detail = BackgroundTaskDetailData::Agent(AsyncAgentDetailData {
                description: "agent-a-task".to_string(),
                status: TaskStatus::Running,
                ..Default::default()
            });
            let (tx, rx) = async_channel::unbounded();
            let mut app = element! { ContextProvider(value: Context::owned(store)) {
                ContextProvider(value: Context::owned(KeybindingRuntime::with_default_bindings())) {
                    ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                        DialogProbe(items: vec![agent], dones: dones.clone())
                    }
                }
            }};
            let mut frames =
                Box::pin(app.mock_terminal_render_loop(
                    MockTerminalConfig::with_events(rx).with_size(100, 30),
                ));
            // A single task opens straight into its details.
            while let Some(canvas) = frames.next().await {
                if canvas.to_string().contains("agent-a-task") {
                    break;
                }
            }
            tx.try_send(TerminalEvent::Key(KeyEvent::new(
                KeyEventKind::Press,
                KeyCode::Esc,
            )))
            .unwrap();
            while let Some(canvas) = frames.next().await {
                if canvas.to_string().contains("probe-closed") {
                    break;
                }
            }
            assert_eq!(*dones.lock().unwrap(), vec![LocalCommandUiDone::default()]);
        });
    }

    #[test]
    fn task_dialog_matches_official_initial_skip_reset_after_back() {
        futures::executor::block_on(async {
            let store = crate::state::store::AppStore::new(Default::default(), None);
            let (tx, rx) = async_channel::unbounded();
            let mut app = element! { ContextProvider(value: Context::owned(store)) {
                ContextProvider(value: Context::owned(KeybindingRuntime::with_default_bindings())) {
                    ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                        DialogProbe(items: vec![shell_item("a")])
                    }
                }
            }};
            let mut frames =
                Box::pin(app.mock_terminal_render_loop(
                    MockTerminalConfig::with_events(rx).with_size(100, 30),
                ));
            let send = |code| {
                tx.try_send(TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code)))
                    .unwrap()
            };
            wait_probe_frame(&mut frames, "Shell details").await;
            send(KeyCode::F(3)); // a second task arrives after initial direct detail
            // A second task arriving leaves the directly-opened detail view
            // unchanged, so there is no new frame to wait for here — waiting
            // used to pass only on the 80→100 divider re-layout frame, not on
            // F3's effect. The list reached via Back proves F3 landed.
            send(KeyCode::Left);
            // Shells alone have no group header (CC `:712-718`); the
            // subtitle counts them.
            let list = wait_probe_frame(&mut frames, "Background tasks").await;
            assert!(
                list.contains("2 active shells"),
                "F3 task missing from list: {list}"
            );
            send(KeyCode::F(4));
            wait_probe_frame(&mut frames, "1 active shell").await;
            send(KeyCode::Enter);
            wait_probe_frame(&mut frames, "Shell details").await;
            send(KeyCode::F(2));
            // CC :419-445,449-461: once Back has shown the list, completing
            // the final task returns to that list instead of dismissing it.
            let last = wait_probe_frame(&mut frames, "Background tasks").await;
            assert!(last.contains("probe-open"));
        });
    }
    #[test]
    fn background_task_items_list_only_backgrounded_running_local_agents() {
        // CC tasks/types.ts:37-46 isBackgroundTask over the local_agent items
        // + BackgroundTasksDialog.tsx:885-892 toListItem shape.
        let _task_lock = crate::tasks::local_agent_task::TEST_LOCAL_AGENT_TASK_LOCK
            .lock()
            .unwrap();
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let agent = crate::tools::agent_tool::load_agents_dir::AgentDefinition::new(
            "general-purpose",
            "Use for general tasks",
            crate::tools::agent_tool::load_agents_dir::AgentDefinitionSource::BuiltIn,
        );

        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let backgrounded = format!("agent-{}", uuid::Uuid::new_v4());
        crate::tasks::local_agent_task::register_async_agent(
            crate::tasks::local_agent_task::RegisterAsyncAgentParams {
                agent_id: backgrounded.clone(),
                description: "review code".to_string(),
                prompt: "look at the diff".to_string(),
                selected_agent: agent.clone(),
                tool_use_id: None,
            },
            &store,
        );
        let foreground = format!("agent-{}", uuid::Uuid::new_v4());
        crate::tasks::local_agent_task::register_agent_foreground(
            crate::tasks::local_agent_task::RegisterAgentForegroundParams {
                agent_id: foreground.clone(),
                description: "foreground".to_string(),
                prompt: "fg".to_string(),
                selected_agent: agent.clone(),
                auto_background_ms: None,
                tool_use_id: None,
            },
            &store,
        );
        let completed = format!("agent-{}", uuid::Uuid::new_v4());
        crate::tasks::local_agent_task::register_async_agent(
            crate::tasks::local_agent_task::RegisterAsyncAgentParams {
                agent_id: completed.clone(),
                description: "done already".to_string(),
                prompt: "done".to_string(),
                selected_agent: agent,
                tool_use_id: None,
            },
            &store,
        );
        crate::tasks::local_agent_task::complete_agent_task(
            &crate::tools::agent_tool::agent_tool_utils::CompletedAgentRun {
                agent_id: completed.clone(),
                agent_type: "general-purpose".to_string(),
                content: vec!["done".to_string()],
                messages: Vec::new(),
                total_tool_use_count: 0,
                total_duration_ms: 1,
                total_tokens: 2,
                usage: None,
            },
            &store,
        );

        let items = crate::components::tasks::background_tasks_dialog::background_task_items(
            &store.get().tasks,
        );
        let entry = items
            .iter()
            .find(|item| item.id == backgrounded)
            .expect("backgrounded running agent is listed");
        assert_eq!(entry.category, BackgroundTaskCategory::LocalAgent);
        assert_eq!(entry.label, "review code");
        assert!(matches!(
            entry.row,
            Some(BackgroundTaskData::LocalAgent {
                notified: false,
                ..
            })
        ));
        match &entry.detail {
            BackgroundTaskDetailData::Agent(detail) => {
                assert_eq!(detail.agent_type.as_deref(), Some("general-purpose"));
                assert_eq!(detail.description, "review code");
                assert_eq!(detail.prompt, "look at the diff");
                assert_eq!(detail.status, TaskStatus::Running);
            }
            other => panic!("expected an Agent detail, got {other:?}"),
        }
        assert!(
            items.iter().all(|item| item.id != foreground),
            "foreground agents (isBackgrounded === false) are excluded (CC types.ts:42-44)"
        );
        assert!(
            items.iter().all(|item| item.id != completed),
            "terminal agents are excluded (CC types.ts:38-40)"
        );

        // The new slash/footer owner dispatch must reach LocalAgentTask.kill,
        // not merely emit a UI event.
        let mut props = BackgroundTasksDialogProps {
            tool_use_context: Some(Arc::new(crate::tool::ToolUseContext::default())),
            ..Default::default()
        };
        dispatch_action(
            &mut props,
            BackgroundTasksDialogAction::Stop(backgrounded.clone()),
            Some(&store),
        );
        assert_eq!(
            crate::tasks::local_agent_task::get_local_agent_task(&backgrounded, &store)
                .unwrap()
                .status,
            "killed"
        );
        assert!(
            background_task_items(&store.get().tasks)
                .iter()
                .all(|item| item.id != backgrounded)
        );

        for id in [&backgrounded, &foreground, &completed] {
            let _ = crate::utils::task::disk_output::cleanup_task_output(id);
        }
    }

    #[test]
    fn background_task_agent_items_sort_running_first_then_start_time_desc() {
        // CC BackgroundTasksDialog.tsx:229-236 — running first, startTime
        // desc; the trailing id-asc tiebreak stands in for CC's insertion
        // order.
        let _task_lock = crate::tasks::local_agent_task::TEST_LOCAL_AGENT_TASK_LOCK
            .lock()
            .unwrap();
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let agent = crate::tools::agent_tool::load_agents_dir::AgentDefinition::new(
            "general-purpose",
            "Use for general tasks",
            crate::tools::agent_tool::load_agents_dir::AgentDefinitionSource::BuiltIn,
        );
        let fixtures = [
            ("agent-b-tie", 2_000u64, "running"),
            ("agent-a-tie", 2_000, "running"),
            ("agent-old", 1_000, "running"),
            ("agent-pending", 3_000, "pending"),
        ];
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        for (id, start, status) in fixtures {
            crate::tasks::local_agent_task::register_async_agent(
                crate::tasks::local_agent_task::RegisterAsyncAgentParams {
                    agent_id: id.to_string(),
                    description: id.to_string(),
                    prompt: id.to_string(),
                    selected_agent: agent.clone(),
                    tool_use_id: None,
                },
                &store,
            );
            crate::tasks::local_agent_task::update_task_state(id, &store, |task| {
                Some(crate::tasks::local_agent_task::LocalAgentTaskState {
                    start_time_ms: start,
                    status: status.to_string(),
                    ..task.clone()
                })
            });
        }
        let agent_ids: Vec<String> =
            crate::components::tasks::background_tasks_dialog::background_task_items(
                &store.get().tasks,
            )
            .into_iter()
            .filter(|item| item.category == BackgroundTaskCategory::LocalAgent)
            .map(|item| item.id)
            .collect();
        assert_eq!(
            agent_ids,
            vec![
                "agent-a-tie".to_string(),
                "agent-b-tie".to_string(),
                "agent-old".to_string(),
                "agent-pending".to_string(),
            ],
            "running first (pending last despite newest startTime), \
             startTime desc, id asc on full ties"
        );
        for (id, _, _) in fixtures {
            let _ = crate::utils::task::disk_output::cleanup_task_output(id);
        }
    }
    fn live_shell(id: &str) -> crate::tasks::types::TaskState {
        crate::tasks::types::TaskState::LocalShell(
            crate::tasks::local_shell_task::guards::LocalShellTaskState {
                id: id.into(),
                task_type: "local_bash".into(),
                status: "running".into(),
                description: "a local shell".into(),
                command: format!("command-{id}"),
                result: None,
                notified: false,
                shell_command: None,
                unregister_cleanup: None,
                last_reported_total_lines: 0,
                is_backgrounded: true,
                agent_id: None,
                tool_use_id: None,
                kind: None,
                start_time_ms: 1,
                end_time_ms: None,
            },
        )
    }

    #[derive(Default, Props)]
    struct LiveDialogProbeProps {
        context: Option<Arc<crate::tool::ToolUseContext>>,
        store: Option<crate::state::store::AppStore>,
        dones: std::sync::Arc<std::sync::Mutex<Vec<LocalCommandUiDone>>>,
    }

    #[component]
    fn LiveDialogProbe(
        props: &LiveDialogProbeProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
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
                if open.get() { "live-open" } else { "live-closed" },
                barrier.get()
            ))
            #(open.get().then(|| element! { BackgroundTasksDialog(
                tool_use_context: props.context.clone(), app_store: props.store.clone(),
                on_done: move |done| {
                    dones.lock().unwrap().push(done);
                    open.set(false);
                },
            ) }))
        }}
    }

    fn teammate(
        task_id: &str,
        name: &str,
        team: &str,
        start: u64,
    ) -> crate::tasks::types::TaskState {
        let mut task =
            crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                task_id, name, team,
            );
        task.start_time_ms = start;
        crate::tasks::types::TaskState::InProcessTeammate(task)
    }

    fn dream(id: &str) -> crate::tasks::types::TaskState {
        crate::tasks::types::TaskState::Dream(crate::tasks::dream_task::DreamTaskState {
            id: id.to_string(),
            task_type: "dream".to_string(),
            status: "running".to_string(),
            description: "dreaming".to_string(),
            notified: false,
            start_time: 1,
            end_time: None,
            phase: crate::tasks::dream_task::DreamPhase::Starting,
            sessions_reviewing: 2,
            files_touched: Vec::new(),
            turns: Vec::new(),
            abort_controller: None,
            prior_mtime: 0,
        })
    }

    /// The footer's live dialog over `store`.
    fn live_dialog(
        store: &crate::state::store::AppStore,
        dones: std::sync::Arc<std::sync::Mutex<Vec<LocalCommandUiDone>>>,
    ) -> AnyElement<'static> {
        element! { ContextProvider(value: Context::owned(store.clone())) {
            ContextProvider(value: Context::owned(KeybindingRuntime::with_default_bindings())) {
                ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                    LiveDialogProbe(store: Some(store.clone()), dones: dones)
                }
            }
        }}
        .into_any()
    }

    fn mock_terminal() -> (async_channel::Sender<TerminalEvent>, MockTerminalConfig) {
        let (tx, rx) = async_channel::unbounded();
        (tx, MockTerminalConfig::with_events(rx).with_size(100, 30))
    }

    fn press(tx: &async_channel::Sender<TerminalEvent>, code: KeyCode) {
        tx.try_send(TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code)))
            .unwrap();
    }

    /// `needles` appear in `frame` in the order given, each found after the
    /// one before it.
    fn assert_in_order(frame: &str, needles: &[&str]) {
        let mut from = 0;
        for needle in needles {
            let at = frame[from..].find(needle).unwrap_or_else(|| {
                panic!("missing {needle:?} after byte {from} of {needles:?} in\n{frame}")
            });
            from += at + needle.len();
        }
    }

    /// CC `BackgroundTasksDialog.tsx:229-262,594,688-705,960-1012`: the leader
    /// first, then the teammates newest first, grouped by team in the order
    /// each team first appears, every team counting and listing the leader —
    /// so a selected leader is marked in each — the "Agents" header only
    /// beside shells, remote or local agents, and the leader counted among the
    /// running agents.
    #[test]
    fn teammates_list_by_team_after_the_leader_like_official() {
        futures::executor::block_on(async {
            for with_shell in [true, false] {
                let store = crate::state::store::AppStore::new(Default::default(), None);
                let register = |task| crate::utils::task::framework::register_task(task, &store);
                // Newest first runs against both the id and the name order.
                register(teammate("t-alpha", "alpha", "smoke", 1));
                register(teammate("t-beta", "beta", "smoke", 2));
                register(teammate("t-gamma", "gamma", "other", 0));
                if with_shell {
                    register(live_shell("live-a"));
                }
                let mut app = live_dialog(&store, Default::default());
                let (_tx, config) = mock_terminal();
                let mut frames = Box::pin(app.mock_terminal_render_loop(config));
                let frame = wait_probe_frame(&mut frames, "Background tasks").await;
                let selected_leader =
                    format!("{} @team-lead", crate::constants::figures::get().pointer);
                assert_in_order(
                    &frame,
                    &[
                        "Team: smoke (3)",
                        &selected_leader,
                        "@beta: working",
                        "@alpha: working",
                        "Team: other (2)",
                        &selected_leader,
                        "@gamma: working",
                    ],
                );
                assert_eq!(frame.matches(&selected_leader).count(), 2, "{frame}");
                if with_shell {
                    assert!(frame.contains("4 agents · 1 active shell"), "{frame}");
                    assert_in_order(
                        &frame,
                        &[
                            "  Agents (3)",
                            "Team: smoke",
                            "  Shells (1)",
                            "command-live-a",
                        ],
                    );
                } else {
                    assert!(frame.contains("4 agents"), "{frame}");
                    assert!(!frame.contains("Agents ("), "{frame}");
                }
            }
        });
    }

    /// CC `:329-346,379-392,298-304`: x stops the selected teammate, f views
    /// it, and Enter or f on the leader's entry leaves the view — each closing
    /// the dialog with CC's system line where it does.
    #[test]
    fn teammate_rows_stop_view_and_return_to_the_leader_like_official() {
        futures::executor::block_on(async {
            let store = crate::state::store::AppStore::new(Default::default(), None);
            let register = |task| crate::utils::task::framework::register_task(task, &store);
            register(teammate("t-alpha", "alpha", "smoke", 2));
            register(teammate("t-beta", "beta", "smoke", 1));
            register(teammate("t-gamma", "gamma", "smoke", 0));
            let dones = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let mut app = live_dialog(&store, dones.clone());
            let (tx, config) = mock_terminal();
            let mut frames = Box::pin(app.mock_terminal_render_loop(config));
            wait_probe_frame(&mut frames, "Team: smoke (4)").await;
            let pointer = crate::constants::figures::get().pointer;
            press(&tx, KeyCode::Down);
            wait_probe_frame(&mut frames, &format!("{pointer} @alpha")).await;
            press(&tx, KeyCode::Char('x'));
            // A killed teammate is no longer a background task; the selection
            // stays on the second row, now beta's.
            let frame = wait_probe_frame(&mut frames, "Team: smoke (3)").await;
            assert!(frame.contains(&format!("{pointer} @beta")), "{frame}");
            let status = |id: &str| {
                store
                    .get()
                    .tasks
                    .get(id)
                    .map(|task| task.status().to_string())
            };
            // Killed, or already evicted once its display time ran out.
            assert!(matches!(
                status("t-alpha").as_deref(),
                Some("killed") | None
            ));
            assert_eq!(status("t-beta").as_deref(), Some("running"));
            press(&tx, KeyCode::Char('f'));
            wait_probe_frame(&mut frames, "live-closed").await;
            assert_eq!(store.get().viewing_agent_task_id.as_deref(), Some("t-beta"));
            assert_eq!(
                *dones.lock().unwrap(),
                vec![system_done("Viewing teammate")]
            );

            for key in [KeyCode::Enter, KeyCode::Char('f')] {
                crate::state::teammate_view_helpers::enter_teammate_view("t-beta", &store);
                dones.lock().unwrap().clear();
                let mut app = live_dialog(&store, dones.clone());
                let (tx, config) = mock_terminal();
                let mut frames = Box::pin(app.mock_terminal_render_loop(config));
                wait_probe_frame(&mut frames, &format!("{pointer} @team-lead")).await;
                press(&tx, key);
                wait_probe_frame(&mut frames, "live-closed").await;
                assert_eq!(store.get().viewing_agent_task_id, None, "{key:?}");
                assert_eq!(
                    *dones.lock().unwrap(),
                    vec![system_done("Viewing leader")],
                    "{key:?}"
                );
            }
        });
    }

    /// CC `InProcessTeammateDetailDialog.tsx:50-64` with the dialog's
    /// `:506-527`: in a teammate's details ← returns to the list, x (Ctrl+X
    /// too) stops it (the details then leave with it, back to the list), f
    /// views it and closes with "Viewing teammate", and a bare space closes
    /// with the bare `onDone()`.
    #[test]
    fn teammate_details_go_back_stop_view_and_close_like_official() {
        futures::executor::block_on(async {
            let store = crate::state::store::AppStore::new(Default::default(), None);
            let register = |task| crate::utils::task::framework::register_task(task, &store);
            register(teammate("t-alpha", "alpha", "smoke", 2));
            register(teammate("t-beta", "beta", "smoke", 1));
            register(teammate("t-gamma", "gamma", "smoke", 0));
            let dones = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let mut app = live_dialog(&store, dones.clone());
            let (tx, config) = mock_terminal();
            let mut frames = Box::pin(app.mock_terminal_render_loop(config));
            wait_probe_frame(&mut frames, "Team: smoke (4)").await;
            press(&tx, KeyCode::Down);
            wait_probe_frame(
                &mut frames,
                &format!("{} @alpha", crate::constants::figures::get().pointer),
            )
            .await;
            press(&tx, KeyCode::Enter);
            wait_probe_frame(&mut frames, "@alpha (working)").await;
            press(&tx, KeyCode::Left);
            wait_probe_frame(&mut frames, "Team: smoke (4)").await;
            press(&tx, KeyCode::Enter);
            wait_probe_frame(&mut frames, "@alpha (working)").await;
            // Ctrl+Space and Shift+Space are CC's 'space', not ' ': they leave
            // the details open.
            for modifiers in [KeyModifiers::CONTROL, KeyModifiers::SHIFT] {
                let mut key = KeyEvent::new(KeyEventKind::Press, KeyCode::Char(' '));
                key.modifiers = modifiers;
                tx.try_send(TerminalEvent::Key(key)).unwrap();
            }
            press(&tx, KeyCode::F(9));
            let frame = wait_probe_frame(&mut frames, "barrier=1").await;
            assert!(frame.contains("@alpha (working)"), "{frame}");
            assert!(dones.lock().unwrap().is_empty());
            // Ctrl+X is CC's 'x'.
            let mut ctrl_x = KeyEvent::new(KeyEventKind::Press, KeyCode::Char('x'));
            ctrl_x.modifiers = KeyModifiers::CONTROL;
            tx.try_send(TerminalEvent::Key(ctrl_x)).unwrap();
            wait_probe_frame(&mut frames, "Team: smoke (3)").await;
            assert_ne!(
                store
                    .get()
                    .tasks
                    .get("t-alpha")
                    .map(|task| task.status().to_string())
                    .as_deref(),
                Some("running")
            );
            press(&tx, KeyCode::Enter);
            wait_probe_frame(&mut frames, "@beta (working)").await;
            press(&tx, KeyCode::Char('f'));
            wait_probe_frame(&mut frames, "live-closed").await;
            assert_eq!(store.get().viewing_agent_task_id.as_deref(), Some("t-beta"));
            assert_eq!(
                *dones.lock().unwrap(),
                vec![system_done("Viewing teammate")]
            );

            dones.lock().unwrap().clear();
            let mut app = live_dialog(&store, dones.clone());
            let (tx, config) = mock_terminal();
            let mut frames = Box::pin(app.mock_terminal_render_loop(config));
            wait_probe_frame(&mut frames, "Team: smoke (3)").await;
            press(&tx, KeyCode::Down);
            wait_probe_frame(
                &mut frames,
                &format!("{} @beta", crate::constants::figures::get().pointer),
            )
            .await;
            press(&tx, KeyCode::Enter);
            wait_probe_frame(&mut frames, "@beta (working)").await;
            press(&tx, KeyCode::Char(' '));
            wait_probe_frame(&mut frames, "live-closed").await;
            assert_eq!(*dones.lock().unwrap(), vec![LocalCommandUiDone::default()]);
        });
    }

    /// Ink hands every key of one read to the details' `onKeyDown` in turn
    /// (`ink/components/App.tsx:614-620`): x then space in one read both stop
    /// the shell (`ShellDetailDialog.tsx:109-112`) and close the details
    /// (`:103-105`).
    #[test]
    fn one_read_of_keys_runs_every_handler_like_official() {
        futures::executor::block_on(async {
            let store = crate::state::store::AppStore::new(Default::default(), None);
            crate::utils::task::framework::register_task(live_shell("live-a"), &store);
            crate::utils::task::framework::register_task(live_shell("live-b"), &store);
            let dones = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let mut app = live_dialog(&store, dones.clone());
            let (tx, config) = mock_terminal();
            let mut frames = Box::pin(app.mock_terminal_render_loop(config));
            wait_probe_frame(&mut frames, "2 active shells").await;
            press(&tx, KeyCode::Enter);
            wait_probe_frame(&mut frames, "Shell details").await;
            press(&tx, KeyCode::Char('x'));
            press(&tx, KeyCode::Char(' '));
            wait_probe_frame(&mut frames, "live-closed").await;
            assert_eq!(
                *dones.lock().unwrap(),
                vec![system_done("Shell details dismissed")]
            );
            assert_eq!(
                store
                    .get()
                    .tasks
                    .get("live-a")
                    .map(|task| task.status().to_string())
                    .as_deref(),
                Some("killed")
            );
        });
    }

    /// CC `:315-377`: in the list ← closes the dialog and x stops the selected
    /// task. CC's `e.key` (`ink/events/keyboard-event.ts:33-52`) is 'x' under
    /// Ctrl too but 'X' under Shift.
    #[test]
    fn list_keys_close_and_stop_by_the_key_name_like_official() {
        futures::executor::block_on(async {
            let store = crate::state::store::AppStore::new(Default::default(), None);
            crate::utils::task::framework::register_task(live_shell("live-a"), &store);
            crate::utils::task::framework::register_task(live_shell("live-b"), &store);
            let dones = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let mut app = live_dialog(&store, dones.clone());
            let (tx, config) = mock_terminal();
            let mut frames = Box::pin(app.mock_terminal_render_loop(config));
            wait_probe_frame(&mut frames, "2 active shells").await;
            let send = |code, modifiers| {
                let mut key = KeyEvent::new(KeyEventKind::Press, code);
                key.modifiers = modifiers;
                tx.try_send(TerminalEvent::Key(key)).unwrap();
            };
            send(KeyCode::Char('X'), KeyModifiers::SHIFT);
            send(KeyCode::Down, KeyModifiers::NONE);
            // The selection moving with both shells still listed shows Shift+X
            // stopped nothing.
            let pointer = crate::constants::figures::get().pointer;
            let frame = wait_probe_frame(&mut frames, &format!("{pointer} command-live-b")).await;
            assert!(frame.contains("2 active shells"), "{frame}");
            send(KeyCode::Char('x'), KeyModifiers::CONTROL);
            wait_probe_frame(&mut frames, "1 active shell").await;
            let status = |id: &str| {
                store
                    .get()
                    .tasks
                    .get(id)
                    .map(|task| task.status().to_string())
            };
            assert_eq!(status("live-a").as_deref(), Some("running"));
            assert_eq!(status("live-b").as_deref(), Some("killed"));
            send(KeyCode::Left, KeyModifiers::NONE);
            wait_probe_frame(&mut frames, "live-closed").await;
            assert_eq!(
                *dones.lock().unwrap(),
                vec![system_done("Background tasks dialog dismissed")]
            );
        });
    }

    /// CC `:160-169,192-206,460-465`: the dialog opens on the only task even
    /// when it is a teammate the expanded spinner tree keeps out of the list.
    #[test]
    fn a_lone_teammate_opens_its_details_even_under_the_spinner_tree_like_official() {
        futures::executor::block_on(async {
            let store = crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState {
                    expanded_view: crate::state::app_state_store::ExpandedView::Teammates,
                    ..Default::default()
                },
                None,
            );
            crate::utils::task::framework::register_task(
                teammate("t-alpha", "alpha", "smoke", 1),
                &store,
            );
            let mut app = live_dialog(&store, Default::default());
            let (_tx, config) = mock_terminal();
            let mut frames = Box::pin(app.mock_terminal_render_loop(config));
            let frame = wait_probe_frame(&mut frames, "@alpha (working)").await;
            assert!(frame.contains("Prompt"), "{frame}");
            assert!(!frame.contains("Background tasks"), "{frame}");
        });
    }

    /// CC `BackgroundTask.tsx:121-143` and `:835-859`: a dream row has no
    /// header, sits a line below the groups before it, and x stops it.
    #[test]
    fn dream_rows_list_headerless_and_stop_like_official() {
        futures::executor::block_on(async {
            let store = crate::state::store::AppStore::new(Default::default(), None);
            crate::utils::task::framework::register_task(live_shell("live-a"), &store);
            crate::utils::task::framework::register_task(dream("d-1"), &store);
            let mut app = live_dialog(&store, Default::default());
            let (tx, config) = mock_terminal();
            let mut frames = Box::pin(app.mock_terminal_render_loop(config));
            let frame = wait_probe_frame(&mut frames, "Background tasks").await;
            assert!(
                frame.contains("dreaming · starting · 2 sessions (running)"),
                "{frame}"
            );
            assert!(!frame.contains("Dream"), "{frame}");
            let lines = frame.lines().collect::<Vec<_>>();
            let shell_row = lines
                .iter()
                .position(|line| line.contains("command-live-a"))
                .unwrap();
            let dream_row = lines
                .iter()
                .position(|line| line.contains("dreaming"))
                .unwrap();
            assert_eq!(dream_row, shell_row + 2, "{frame}");
            press(&tx, KeyCode::Down);
            wait_probe_frame(
                &mut frames,
                &format!("{} dreaming", crate::constants::figures::get().pointer),
            )
            .await;
            press(&tx, KeyCode::Char('x'));
            // The stopped dream leaves the list; the selection falls back to
            // the shell.
            wait_probe_frame(
                &mut frames,
                &format!(
                    "{} command-live-a",
                    crate::constants::figures::get().pointer
                ),
            )
            .await;
            assert_eq!(
                store
                    .get()
                    .tasks
                    .get("d-1")
                    .map(|task| task.status().to_string())
                    .as_deref(),
                Some("killed")
            );
        });
    }

    /// CC `Item` (`:942-956`): the selected row's uncolored text takes
    /// `suggestion` through Ink's text-style inheritance; the status label,
    /// `dimColor` and so `inactive` of its own (`ThemedText.tsx:108-113`),
    /// keeps that on either row; the pointer stays uncolored.
    #[test]
    fn the_selected_row_colors_only_its_uncolored_text_like_official() {
        let theme = *crate::utils::theme::current();
        let shell = |id: &str| {
            let mut value = shell_item(id);
            value.row = Some(BackgroundTaskData::LocalBash {
                command: format!("command-{id}"),
                monitor_description: None,
                status: TaskStatus::Running,
            });
            value
        };
        let canvas = element! { ContextProvider(value: Context::owned(theme)) {
            BackgroundTasksDialog(items: vec![shell("a"), shell("b")])
        } }
        .render(Some(100));
        let text = canvas.to_string();
        let cell = |needle: &str| {
            text.lines()
                .enumerate()
                .find_map(|(row, line)| {
                    line.find(needle)
                        .map(|byte| (unicode_width::UnicodeWidthStr::width(&line[..byte]), row))
                })
                .unwrap_or_else(|| panic!("missing {needle:?} in\n{text}"))
        };
        let style =
            |(column, row): (usize, usize)| canvas.resolved_text_style(column, row).unwrap();
        let (column, row) = cell("command-a");
        assert_eq!(style((column, row)).color, Some(theme.suggestion));
        assert_eq!(style((column - 2, row)).color, None, "the pointer");
        assert_eq!(style(cell("command-b")).color, None);
        for command in ["command-a", "command-b"] {
            let (_, row) = cell(command);
            let line = text.lines().nth(row).unwrap();
            let byte = line.find("(running)").unwrap();
            let status = style((unicode_width::UnicodeWidthStr::width(&line[..byte]), row));
            assert_eq!(status.color, Some(theme.inactive), "{command}");
            assert!(!status.dim, "{command}");
        }
    }

    #[test]
    fn both_live_entries_list_and_stop_shells_through_the_same_store() {
        futures::executor::block_on(async {
            for slash in [false, true] {
                let store = crate::state::store::AppStore::new(Default::default(), None);
                crate::utils::task::framework::register_task(live_shell("live-a"), &store);
                crate::utils::task::framework::register_task(live_shell("live-b"), &store);
                let context = slash.then(|| {
                    Arc::new(crate::tool::ToolUseContext::default().with_app_store(store.clone()))
                });
                let footer_store = (!slash).then(|| store.clone());
                let (tx, rx) = async_channel::unbounded();
                let mut app = element! { ContextProvider(value: Context::owned(store.clone())) {
                    ContextProvider(value: Context::owned(KeybindingRuntime::with_default_bindings())) {
                        ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                            LiveDialogProbe(context: context, store: footer_store)
                        }
                    }
                }};
                let mut frames = Box::pin(app.mock_terminal_render_loop(
                    MockTerminalConfig::with_events(rx).with_size(100, 30),
                ));
                wait_probe_frame(&mut frames, "2 active shells").await;
                tx.try_send(TerminalEvent::Key(KeyEvent::new(
                    KeyEventKind::Press,
                    KeyCode::Char('x'),
                )))
                .unwrap();
                wait_probe_frame(&mut frames, "1 active shell").await;
                let killed = store.get().tasks.values().filter(|task| {
                    matches!(task.as_ref(), crate::tasks::types::TaskState::LocalShell(shell) if shell.status == "killed")
                }).count();
                assert_eq!(killed, 1, "stop must reach the live task actor");
                tx.try_send(TerminalEvent::Key(KeyEvent::new(
                    KeyEventKind::Press,
                    KeyCode::Enter,
                )))
                .unwrap();
                wait_probe_frame(&mut frames, "Shell details").await;
                tx.try_send(TerminalEvent::Key(KeyEvent::new(
                    KeyEventKind::Press,
                    KeyCode::Char('x'),
                )))
                .unwrap();
                wait_probe_frame(&mut frames, "No tasks currently running").await;
                assert!(store.get().tasks.values().all(|task| {
                    matches!(task.as_ref(), crate::tasks::types::TaskState::LocalShell(shell) if shell.status == "killed")
                }));
                tx.try_send(TerminalEvent::Key(KeyEvent::new(
                    KeyEventKind::Press,
                    KeyCode::Esc,
                )))
                .unwrap();
                wait_probe_frame(&mut frames, "live-closed").await;
                assert!(!crate::context::overlay_context::is_overlay_active(&store));
            }
        });
    }
}
