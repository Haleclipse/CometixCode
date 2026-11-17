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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::app_state_store::AppState;
    use futures::StreamExt;

    fn teammate(task_id: &str, name: &str) -> Arc<TaskState> {
        let mut task =
            crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                task_id, name, "team",
            );
        task.current_work_abort_controller = Some(crate::tool::AbortController::default());
        Arc::new(TaskState::InProcessTeammate(task))
    }

    fn store_with(tasks: Vec<(&str, Arc<TaskState>)>) -> AppStore {
        let mut state = AppState::default();
        let map = Arc::make_mut(&mut state.tasks);
        for (id, task) in tasks {
            map.insert(id.to_string(), task);
        }
        AppStore::new(state, None)
    }

    #[derive(Default, Props)]
    struct NavigationProbeProps {
        with_opener: bool,
    }

    /// The hook under test, with the state it drives on screen so that every
    /// step it takes renders a frame.
    #[component]
    fn NavigationProbe(
        props: &NavigationProbeProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let mut opened = hooks.use_state(|| 0u32);
        use_background_task_navigation(
            &mut hooks,
            props
                .with_opener
                .then_some(move || opened.set(opened.get() + 1)),
        );
        let shown = crate::state::app_state::use_app_state(&mut hooks, |state| {
            format!(
                "mode={:?} index={} viewing={:?} view={:?} running={:?}",
                state.view_selection_mode,
                state.selected_ip_agent_index,
                state.viewing_agent_task_id,
                state.expanded_view,
                get_running_teammates_sorted(&state.tasks)
                    .iter()
                    .map(|task| task.task_id.as_str())
                    .collect::<Vec<_>>(),
            )
        });
        element!(Text(content: format!("{shown} opened={}", opened.get())))
    }

    fn harness(store: &AppStore, with_opener: bool) -> AnyElement<'static> {
        element! {
            crate::state::app_state::AppStateProvider(
                prebuilt_store: Some(store.clone()),
                children: crate::state::app_state::ProviderChildren::new(move || {
                    element!(NavigationProbe(with_opener)).into_any()
                }),
            )
        }
        .into_any()
    }

    fn press(code: KeyCode, modifiers: KeyModifiers) -> TerminalEvent {
        let mut key = KeyEvent::new(KeyEventKind::Press, code);
        key.modifiers = modifiers;
        TerminalEvent::Key(key)
    }

    /// Sends `key` and waits for the frame showing `expected`.
    async fn step(
        frames: &mut std::pin::Pin<Box<impl futures::Stream<Item = Canvas>>>,
        keys: &async_channel::Sender<TerminalEvent>,
        key: TerminalEvent,
        expected: &str,
    ) {
        keys.try_send(key).unwrap();
        loop {
            let frame = frames.next().await.expect("the probe ended").to_string();
            if frame.contains(expected) {
                return;
            }
        }
    }

    /// CC `:24-59`, `:181-189`, `:206-225`: Shift+Down first expands the
    /// teammate tree on the leader, then walks the teammates in name order to
    /// the hide row and wraps; Shift+Up wraps back; Enter on the hide row
    /// folds the tree away and ends the selection.
    #[tokio::test(flavor = "current_thread")]
    async fn shift_arrows_walk_the_leader_teammates_and_hide_row_like_official() {
        let store = store_with(vec![
            ("task-b", teammate("task-b", "beta")),
            ("task-a", teammate("task-a", "alpha")),
        ]);
        let (keys, events) = async_channel::unbounded();
        let mut app = harness(&store, false);
        let mut frames =
            Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(160, 4),
            ));
        frames.next().await.expect("the probe ended");
        let shift = KeyModifiers::SHIFT;
        for (code, expected) in [
            (
                KeyCode::Down,
                "mode=SelectingAgent index=-1 viewing=None view=Teammates",
            ),
            (KeyCode::Down, "index=0 "),
            (KeyCode::Down, "index=1 "),
            (KeyCode::Down, "index=2 "),
            (KeyCode::Down, "index=-1 "),
            (KeyCode::Up, "index=2 "),
        ] {
            step(&mut frames, &keys, press(code, shift), expected).await;
        }
        step(
            &mut frames,
            &keys,
            press(KeyCode::Enter, KeyModifiers::NONE),
            "mode=None index=-1 viewing=None view=None",
        )
        .await;
    }

    /// CC `:192-203`, `:228-239`, `:151-165`: `k` kills the selected
    /// teammate, `f` opens the one now selected, and Escape in its transcript
    /// stops only its current turn while it runs.
    #[tokio::test(flavor = "current_thread")]
    async fn k_kills_f_opens_and_escape_stops_the_turn_like_official() {
        let store = store_with(vec![
            ("task-a", teammate("task-a", "alpha")),
            ("task-b", teammate("task-b", "beta")),
        ]);
        let (keys, events) = async_channel::unbounded();
        let mut app = harness(&store, false);
        let mut frames =
            Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(160, 4),
            ));
        frames.next().await.expect("the probe ended");
        let none = KeyModifiers::NONE;
        step(
            &mut frames,
            &keys,
            press(KeyCode::Down, KeyModifiers::SHIFT),
            "index=-1",
        )
        .await;
        step(
            &mut frames,
            &keys,
            press(KeyCode::Down, KeyModifiers::SHIFT),
            "index=0",
        )
        .await;
        step(
            &mut frames,
            &keys,
            press(KeyCode::Char('k'), none),
            "running=[\"task-b\"]",
        )
        .await;
        let killed = store.get();
        assert!(matches!(
            killed.tasks.get("task-a").map(|task| task.as_ref()),
            Some(TaskState::InProcessTeammate(task)) if task.status == "killed"
        ));
        step(
            &mut frames,
            &keys,
            press(KeyCode::Char('f'), none),
            "mode=ViewingAgent index=0 viewing=Some(\"task-b\")",
        )
        .await;
        // Escape changes nothing on screen; the step after it shows that it
        // has been handled.
        keys.try_send(press(KeyCode::Esc, none)).unwrap();
        step(
            &mut frames,
            &keys,
            press(KeyCode::Down, KeyModifiers::SHIFT),
            "mode=SelectingAgent index=1 viewing=Some(\"task-b\")",
        )
        .await;
        let viewed = store.get();
        let Some(TaskState::InProcessTeammate(beta)) =
            viewed.tasks.get("task-b").map(|task| task.as_ref())
        else {
            panic!("the teammate stays");
        };
        assert_eq!(beta.status, "running", "only its turn stops");
        assert!(
            beta.current_work_abort_controller
                .as_ref()
                .is_some_and(|controller| controller.is_aborted())
        );
        // CC `:168-176`: Escape leaves the selection.
        step(
            &mut frames,
            &keys,
            press(KeyCode::Esc, none),
            "mode=None index=-1",
        )
        .await;
    }

    /// CC `:162-164`: Escape in the transcript of a teammate that is no
    /// longer running returns to the leader.
    #[tokio::test(flavor = "current_thread")]
    async fn escape_leaves_a_finished_teammates_transcript_like_official() {
        let mut finished =
            crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
                "task-a", "alpha", "team",
            );
        finished.status = "completed".to_string();
        let store = store_with(vec![(
            "task-a",
            Arc::new(TaskState::InProcessTeammate(finished)),
        )]);
        enter_teammate_view("task-a", &store);
        let (keys, events) = async_channel::unbounded();
        let mut app = harness(&store, false);
        let mut frames =
            Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(160, 4),
            ));
        frames.next().await.expect("the probe ended");
        step(
            &mut frames,
            &keys,
            press(KeyCode::Esc, KeyModifiers::NONE),
            "mode=None index=-1 viewing=None",
        )
        .await;
    }

    /// CC `:183-188`: with no teammates, Shift+Down opens the background tasks
    /// dialog when another background task runs.
    #[tokio::test(flavor = "current_thread")]
    async fn shift_down_opens_the_background_tasks_without_teammates_like_official() {
        let store = store_with(vec![(
            "agent-1",
            Arc::new(TaskState::LocalAgent(
                crate::tasks::local_agent_task::local_agent_task_state_for_test(
                    "agent-1", "running",
                ),
            )),
        )]);
        let (keys, events) = async_channel::unbounded();
        let mut app = harness(&store, true);
        let mut frames =
            Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(160, 4),
            ));
        frames.next().await.expect("the probe ended");
        step(
            &mut frames,
            &keys,
            press(KeyCode::Down, KeyModifiers::SHIFT),
            "opened=1",
        )
        .await;
        assert_eq!(store.get().view_selection_mode, ViewSelectionMode::None);
    }

    /// CC `:88-132`: when the last teammate leaves, the selection resets but a
    /// transcript in view keeps its mode; a shrinking team clamps the index.
    #[tokio::test(flavor = "current_thread")]
    async fn the_selection_follows_the_team_shrinking_like_official() {
        let store = store_with(vec![
            ("task-a", teammate("task-a", "alpha")),
            ("task-b", teammate("task-b", "beta")),
        ]);
        let (keys, events) = async_channel::unbounded();
        let mut app = harness(&store, false);
        let mut frames =
            Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(160, 4),
            ));
        frames.next().await.expect("the probe ended");
        let shift = KeyModifiers::SHIFT;
        step(&mut frames, &keys, press(KeyCode::Down, shift), "index=-1").await;
        step(&mut frames, &keys, press(KeyCode::Down, shift), "index=0").await;
        step(&mut frames, &keys, press(KeyCode::Down, shift), "index=1").await;
        step(&mut frames, &keys, press(KeyCode::Down, shift), "index=2").await;
        kill_in_process_teammate("task-b", &store);
        loop {
            let frame = frames.next().await.expect("the probe ended").to_string();
            if frame.contains("index=1 ") && frame.contains("running=[\"task-a\"]") {
                break;
            }
        }
        enter_teammate_view("task-a", &store);
        kill_in_process_teammate("task-a", &store);
        loop {
            let frame = frames.next().await.expect("the probe ended").to_string();
            if frame.contains("mode=ViewingAgent index=-1") && frame.contains("running=[]") {
                break;
            }
        }
    }
}
