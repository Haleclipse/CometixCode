//! Maps to: CC `hooks/useBackgroundTaskNavigation.ts`.
//!
//! Shift+Up/Down steps a selection through the leader, the running
//! in-process teammates and the teammate tree's "hide" row; Enter or `f`
//! opens the selected teammate's transcript, `k` kills it, and Escape leaves
//! the selection, or — in a transcript — stops the teammate's turn or returns
//! to the leader. With no teammates, Shift+Up/Down opens the background tasks
//! dialog instead.
//!
//! CC listens through `useInput` from the REPL, after PromptInput's text input
//! has seen the key, and its `preventDefault` lands on an event of its own, so
//! the key still reaches everyone else. The REPL's hooks are polled after its
//! children's, so this sees a key after PromptInput does; it consumes nothing.
//!
//! CC's listeners run in the order they mounted, so a dialog mounted after the
//! REPL (a permission request, the background tasks dialog) hears a key after
//! this hook; here every child, whenever it mounted, hears it first, and a key
//! one of them consumes does not arrive. Escape while a teammate is viewed
//! and a permission request is up thus only answers the request.

use crate::state::app_state_store::{ExpandedView, ViewSelectionMode};
use crate::state::store::{AppStore, UpdateDecision};
use crate::state::teammate_view_helpers::{enter_teammate_view, exit_teammate_view};
use crate::tasks::in_process_teammate_task::{
    get_running_teammates_sorted, is_in_process_teammate_task, kill_in_process_teammate,
};
use crate::tasks::types::{TaskState, is_background_task};
use iocraft::prelude::*;
use std::sync::Arc;

/// Maps to: CC `:24-59 stepTeammateSelection`: steps the selection by `delta`,
/// wrapping across the leader (-1), the teammates (0..n-1) and the hide row
/// (n). The first step from a collapsed tree expands it and parks on the
/// leader.
fn step_teammate_selection(delta: i32, store: &AppStore) {
    store.set_state(|prev| {
        let current_count = get_running_teammates_sorted(&prev.tasks).len() as i32;
        if current_count == 0 {
            return UpdateDecision::Same(());
        }
        let mut next = (**prev).clone();
        if prev.expanded_view != ExpandedView::Teammates {
            next.expanded_view = ExpandedView::Teammates;
            next.view_selection_mode = ViewSelectionMode::SelectingAgent;
            next.selected_ip_agent_index = -1;
        } else {
            let max_idx = current_count;
            let cur = prev.selected_ip_agent_index;
            next.selected_ip_agent_index = if delta == 1 {
                if cur >= max_idx { -1 } else { cur + 1 }
            } else if cur <= -1 {
                max_idx
            } else {
                cur - 1
            };
            next.view_selection_mode = ViewSelectionMode::SelectingAgent;
        }
        UpdateDecision::Replace {
            next: Arc::new(next),
            result: (),
        }
    });
}

/// Maps to: CC `:67-251 useBackgroundTaskNavigation({ onOpenBackgroundTasks })`.
///
/// CC subscribes to the whole task map; the hook reads only the running
/// teammates in display order and whether any other background task exists,
/// so it subscribes to those, and reads the viewed task from the store when
/// Escape needs it.
pub fn use_background_task_navigation(
    hooks: &mut Hooks,
    mut on_open_background_tasks: Option<impl FnMut() + Send + 'static>,
) {
    let store = crate::state::app_state::use_set_app_state(hooks);
    // CC `:76-78` — running teammates, sorted as `TeammateSpinnerTree` shows
    // them.
    let teammate_task_ids = crate::state::app_state::use_app_state(hooks, |state| {
        get_running_teammates_sorted(&state.tasks)
            .into_iter()
            .map(|task| task.task_id.clone())
            .collect::<Vec<_>>()
    });
    // CC `:81-83`.
    let has_non_teammate_background_tasks =
        crate::state::app_state::use_app_state(hooks, |state| {
            state.tasks.values().any(|task| {
                is_background_task(task)
                    && !matches!(task.as_ref(), TaskState::InProcessTeammate(_))
            })
        });
    let view_selection_mode =
        crate::state::app_state::use_app_state(hooks, |state| state.view_selection_mode);
    let viewing_agent_task_id =
        crate::state::app_state::use_app_state(hooks, |state| state.viewing_agent_task_id.clone());
    let selected_ip_agent_index =
        crate::state::app_state::use_app_state(hooks, |state| state.selected_ip_agent_index);
    let teammate_count = teammate_task_ids.len();

    // CC `:85-132`: the selection is reset when the last teammate leaves —
    // keeping the viewing mode, so Escape can still leave a transcript — and
    // clamped when teammates are removed.
    let mut prev_teammate_count = hooks.use_ref(|| teammate_count);
    hooks.use_effect(
        {
            let store = store.clone();
            move || {
                let prev_count = prev_teammate_count.get();
                prev_teammate_count.set(teammate_count);
                store.set_state(|prev| {
                    let current_count = get_running_teammates_sorted(&prev.tasks).len() as i32;
                    if current_count == 0 && prev_count > 0 && prev.selected_ip_agent_index != -1 {
                        let mut next = (**prev).clone();
                        next.selected_ip_agent_index = -1;
                        if prev.view_selection_mode != ViewSelectionMode::ViewingAgent {
                            next.view_selection_mode = ViewSelectionMode::None;
                        }
                        return UpdateDecision::Replace {
                            next: Arc::new(next),
                            result: (),
                        };
                    }
                    // The hide row is selectable only under the teammate tree.
                    let max_index = if prev.expanded_view == ExpandedView::Teammates {
                        current_count
                    } else {
                        current_count - 1
                    };
                    if current_count > 0 && prev.selected_ip_agent_index > max_index {
                        let mut next = (**prev).clone();
                        next.selected_ip_agent_index = max_index;
                        return UpdateDecision::Replace {
                            next: Arc::new(next),
                            result: (),
                        };
                    }
                    UpdateDecision::Same(())
                });
            }
        },
        teammate_count,
    );

    // CC `:135-145 getSelectedTeammate`.
    let selected_teammate = usize::try_from(selected_ip_agent_index)
        .ok()
        .and_then(|index| teammate_task_ids.get(index).cloned());
    let selecting = view_selection_mode == ViewSelectionMode::SelectingAgent;

    // CC `:147-240 handleKeyDown`, subscribed as `:246-248` does.
    hooks.use_propagated_terminal_events(move |event| {
        let TerminalEvent::Key(key) = event.event() else {
            return;
        };
        if key.kind == KeyEventKind::Release {
            return;
        }
        match key.code {
            // CC `:151-165`: a running teammate only has its current turn
            // stopped (`currentWorkAbortController`, not the controller that
            // kills it); otherwise the view returns to the leader.
            KeyCode::Esc if view_selection_mode == ViewSelectionMode::ViewingAgent => {
                if let Some(task_id) = viewing_agent_task_id.as_deref() {
                    let state = store.get();
                    if let Some(task) = state
                        .tasks
                        .get(task_id)
                        .and_then(|task| is_in_process_teammate_task(task))
                        .filter(|task| task.status == "running")
                    {
                        if let Some(controller) = &task.current_work_abort_controller {
                            controller.abort();
                        }
                        return;
                    }
                }
                exit_teammate_view(&store);
            }
            // CC `:168-176`: leaves the selection without stopping the leader.
            KeyCode::Esc if selecting => {
                store.replace_with(|state| {
                    state.view_selection_mode = ViewSelectionMode::None;
                    state.selected_ip_agent_index = -1;
                });
            }
            // CC `:181-189`.
            KeyCode::Up | KeyCode::Down if key.modifiers.contains(KeyModifiers::SHIFT) => {
                if teammate_count > 0 {
                    step_teammate_selection(if key.code == KeyCode::Down { 1 } else { -1 }, &store);
                } else if has_non_teammate_background_tasks {
                    if let Some(open) = on_open_background_tasks.as_mut() {
                        open();
                    }
                }
            }
            // CC `:192-203`. CC's `e.key` is the bare letter under Ctrl or
            // Alt too, and `F` under Shift.
            KeyCode::Char('f') if selecting && teammate_count > 0 => {
                if let Some(task_id) = selected_teammate.as_deref() {
                    enter_teammate_view(task_id, &store);
                }
            }
            // CC `:206-225`: the leader row returns to the leader, the hide
            // row folds the tree away, a teammate row opens its transcript.
            KeyCode::Enter if selecting => {
                if selected_ip_agent_index == -1 {
                    exit_teammate_view(&store);
                } else if selected_ip_agent_index >= teammate_count as i32 {
                    store.replace_with(|state| {
                        state.expanded_view = ExpandedView::None;
                        state.view_selection_mode = ViewSelectionMode::None;
                        state.selected_ip_agent_index = -1;
                    });
                } else if let Some(task_id) = selected_teammate.as_deref() {
                    enter_teammate_view(task_id, &store);
                }
            }
            // CC `:228-239`. Every listed teammate is running (CC's
            // `status === 'running'` check); the kill checks again.
            KeyCode::Char('k') if selecting && selected_ip_agent_index >= 0 => {
                if let Some(task_id) = selected_teammate.as_deref() {
                    kill_in_process_teammate(task_id, &store);
                }
            }
            _ => {}
        }
    });
}
