//! Maps to: CC `hooks/useSessionBackgrounding.ts` — backgrounding the
//! session (Ctrl+B): the current query is handed to a background task
//! (`onBackgroundQuery`), a foregrounded task is sent back, and a
//! foregrounded task's messages and loading state are synced into the main
//! view.
//!
//! CC 2.1.88 reaches `handleBackgroundSession` only through a
//! `SessionBackgroundHint` branch its build turns off, and nothing sets
//! `foregroundedTaskId` (`foregroundMainSessionTask` has no caller), so the
//! sync effect returns at its first check; the port keeps both as CC has
//! them.

use crate::state::app_state_store::AppState;
use crate::state::store::{AppStore, UpdateDecision};
use crate::tasks::types::TaskState;
use crate::tool::AbortController;
use crate::types::message::Message;
use crate::utils::process_env::JsTruthy as _;
use iocraft::prelude::*;
use std::sync::Arc;

/// Maps to: CC `useSessionBackgrounding.ts:14-20` `UseSessionBackgroundingProps`.
pub struct UseSessionBackgroundingProps {
    pub set_messages: Arc<dyn Fn(Vec<Message>) + Send + Sync>,
    pub set_is_loading: Arc<dyn Fn(bool) + Send + Sync>,
    pub reset_loading_state: Arc<dyn Fn() + Send + Sync>,
    pub set_abort_controller: Arc<dyn Fn(Option<AbortController>) + Send + Sync>,
    pub on_background_query: Arc<dyn Fn() + Send + Sync>,
}

/// CC `{...task, isBackgrounded: true}`. The flag lives on the task kinds
/// that have it. On the others CC's spread adds the property, and its readers
/// (`isBackgroundTask`, `tasks/types.ts:42`; `/clear`,
/// `conversation.ts:95-96`) treat `true` as they treat an absent one, so
/// leaving those unchanged comes to the same.
fn backgrounded(task: &TaskState) -> TaskState {
    let mut task = task.clone();
    match &mut task {
        TaskState::LocalAgent(task) => task.is_backgrounded = true,
        TaskState::LocalShell(task) => task.is_backgrounded = true,
        TaskState::Other(task) => task.is_backgrounded = Some(true),
        TaskState::InProcessTeammate(_) | TaskState::Dream(_) => {}
    }
    task
}

/// CC's `setAppState(prev => …)` that clears `foregroundedTaskId` and puts
/// the task it named back in the background (`:44-59`, `:104-116`,
/// `:130-140`): nothing when none is foregrounded, only the clear when the
/// task is gone.
fn restore_foregrounded_task_to_background(store: &AppStore) {
    store.set_state(|prev| {
        // CC `if (!taskId) return prev`: an empty id is falsy too.
        let Some(task_id) = prev.foregrounded_task_id.clone().truthy() else {
            return UpdateDecision::Same(());
        };
        let mut next: AppState = (**prev).clone();
        next.foregrounded_task_id = None;
        if let Some(task) = prev.tasks.get(&task_id) {
            Arc::make_mut(&mut next.tasks).insert(task_id, Arc::new(backgrounded(task)));
        }
        UpdateDecision::Replace {
            next: Arc::new(next),
            result: (),
        }
    });
}

/// Maps to: CC `useSessionBackgrounding.ts:27-158` `useSessionBackgrounding`.
/// Returns `handleBackgroundSession`, what Ctrl+B calls.
pub fn use_session_backgrounding(
    hooks: &mut Hooks,
    props: UseSessionBackgroundingProps,
) -> Arc<dyn Fn() + Send + Sync> {
    // CC `:34-38`. CC tests the id for truthiness throughout (`:36`, `:42`,
    // `:78`).
    let foregrounded_task_id =
        crate::state::app_state::use_app_state(hooks, |state| state.foregrounded_task_id.clone());
    let foregrounded_task = crate::state::app_state::use_app_state(hooks, |state| {
        state
            .foregrounded_task_id
            .as_deref()
            .truthy()
            .and_then(|task_id| state.tasks.get(task_id).cloned())
    });
    let foregrounded = foregrounded_task_id.as_deref().truthy().is_some();
    let store = crate::state::app_state::use_set_app_state(hooks);
    // CC `:39`.
    let last_synced_messages_length_ref = hooks.use_ref(|| 0usize);

    // CC `:41-74`.
    let handle_background_session: Arc<dyn Fn() + Send + Sync> = {
        let store = store.clone();
        let set_messages = Arc::clone(&props.set_messages);
        let reset_loading_state = Arc::clone(&props.reset_loading_state);
        let set_abort_controller = Arc::clone(&props.set_abort_controller);
        let on_background_query = Arc::clone(&props.on_background_query);
        Arc::new(move || {
            if foregrounded {
                // Re-background the foregrounded task.
                restore_foregrounded_task_to_background(&store);
                set_messages(Vec::new());
                reset_loading_state();
                set_abort_controller(None);
                return;
            }
            on_background_query();
        })
    };

    // CC `:76-153`: the foregrounded task's messages and loading state in
    // the main view. The effect follows the id and the task by identity, as
    // CC's dependencies do. CC also lists the setters; the port's capture
    // only stable handles and are left out, so a theme change — which gives
    // CC's `resetLoadingState` a new identity and re-runs its effect — does
    // not re-run this one.
    let task_identity = foregrounded_task
        .as_ref()
        .map(|task| Arc::as_ptr(task) as usize);
    hooks.use_effect(
        {
            let store = store.clone();
            let UseSessionBackgroundingProps {
                set_messages,
                set_is_loading,
                reset_loading_state,
                set_abort_controller,
                ..
            } = props;
            let mut last_synced_messages_length_ref = last_synced_messages_length_ref;
            move || {
                if !foregrounded {
                    // Reset when no foregrounded task.
                    last_synced_messages_length_ref.set(0);
                    return;
                }

                let Some(TaskState::LocalAgent(task)) = foregrounded_task.as_deref() else {
                    // CC `:84-89`: the task is gone or not a local agent.
                    store.set_state(|prev| {
                        let mut next: AppState = (**prev).clone();
                        next.foregrounded_task_id = None;
                        UpdateDecision::Replace {
                            next: Arc::new(next),
                            result: (),
                        }
                    });
                    reset_loading_state();
                    last_synced_messages_length_ref.set(0);
                    return;
                };

                // CC `:91-97`: only when the messages changed.
                if task.messages.len() != last_synced_messages_length_ref.get() {
                    last_synced_messages_length_ref.set(task.messages.len());
                    set_messages(task.messages.clone());
                }

                if task.status == "running" {
                    // CC `:100-121`: aborted (Escape) — back to the
                    // background at once.
                    if task.abort_controller.is_aborted() {
                        restore_foregrounded_task_to_background(&store);
                        reset_loading_state();
                        set_abort_controller(None);
                        last_synced_messages_length_ref.set(0);
                        return;
                    }
                    set_is_loading(true);
                    // CC `:124-127`: Escape aborts the foregrounded task.
                    set_abort_controller(Some(task.abort_controller.clone()));
                } else {
                    // CC `:128-144`: the task finished.
                    restore_foregrounded_task_to_background(&store);
                    reset_loading_state();
                    set_abort_controller(None);
                    last_synced_messages_length_ref.set(0);
                }
            }
        },
        (foregrounded_task_id.clone(), task_identity),
    );

    handle_background_session
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::local_agent_task::{LocalAgentTaskState, local_agent_task_state_for_test};
    use crate::utils::test_render::{KeyBatch, play_keys};

    /// The hook, with what it handed the main view (and how many times) and
    /// the store's state on screen. Keys: `b` calls `handleBackgroundSession`;
    /// `m` gives the `main` task a message; `c` completes it; `x` aborts it and
    /// gives it a message, so the effect runs again.
    #[component]
    fn BackgroundingProbe(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let messages = hooks.use_state(|| Option::<usize>::None);
        let message_calls = hooks.use_state(|| 0usize);
        let loading = hooks.use_state(|| false);
        let resets = hooks.use_state(|| 0usize);
        let abort = hooks.use_state(|| "-");
        let queries = hooks.use_state(|| 0usize);
        let store = crate::state::app_state::use_set_app_state(&mut hooks);
        let handle_background_session = use_session_backgrounding(
            &mut hooks,
            UseSessionBackgroundingProps {
                set_messages: Arc::new(move |next: Vec<Message>| {
                    let (mut messages, mut message_calls) = (messages, message_calls);
                    messages.set(Some(next.len()));
                    message_calls.set(message_calls.get() + 1);
                }),
                set_is_loading: Arc::new(move |next| {
                    let mut loading = loading;
                    loading.set(next);
                }),
                reset_loading_state: Arc::new(move || {
                    let (mut resets, mut loading) = (resets, loading);
                    resets.set(resets.get() + 1);
                    loading.set(false);
                }),
                set_abort_controller: Arc::new(move |controller: Option<AbortController>| {
                    let mut abort = abort;
                    abort.set(if controller.is_some() { "set" } else { "none" });
                }),
                on_background_query: Arc::new(move || {
                    let mut queries = queries;
                    queries.set(queries.get() + 1);
                }),
            },
        );
        hooks.use_terminal_events(move |event| {
            let TerminalEvent::Key(key) = event else {
                return;
            };
            if key.kind != KeyEventKind::Press {
                return;
            }
            match key.code {
                KeyCode::Char('b') => handle_background_session(),
                KeyCode::Char('m') => update_main(&store, |task| task.messages.push(user("more"))),
                KeyCode::Char('c') => {
                    update_main(&store, |task| task.status = "completed".to_string())
                }
                KeyCode::Char('x') => update_main(&store, |task| {
                    task.abort_controller.abort();
                    task.messages.push(user("more"));
                }),
                _ => {}
            }
        });
        let store_state = crate::state::app_state::use_app_state(&mut hooks, |state| {
            let backgrounded = state
                .tasks
                .get("main")
                .and_then(|task| match task.as_ref() {
                    TaskState::LocalAgent(task) => Some(task.is_backgrounded),
                    _ => None,
                });
            format!("fg={:?} bg={backgrounded:?}", state.foregrounded_task_id)
        });
        element!(
            Text(
                content: format!(
                    "{store_state} msgs={:?} calls={} loading={} resets={} abort={} queries={}",
                    messages.get(),
                    message_calls.get(),
                    loading.get(),
                    resets.get(),
                    abort.get(),
                    queries.get()
                ),
            )
        )
    }

    fn user(text: &str) -> Message {
        Message::User(crate::utils::messages::create_user_message(
            text.to_string(),
        ))
    }

    /// A store whose `main` task is a local agent with `status`, two
    /// messages and, with `foreground`, `foregroundedTaskId` naming it.
    fn store_with(status: &str, foreground: Option<&str>) -> AppStore {
        let mut state = AppState::default();
        let task = LocalAgentTaskState {
            messages: vec![user("one"), user("two")],
            is_backgrounded: false,
            ..local_agent_task_state_for_test("main", status)
        };
        Arc::make_mut(&mut state.tasks)
            .insert("main".to_string(), Arc::new(TaskState::LocalAgent(task)));
        state.foregrounded_task_id = foreground.map(str::to_string);
        AppStore::new(state, None)
    }

    fn update_main(store: &AppStore, update: impl FnOnce(&mut LocalAgentTaskState)) {
        store.replace_with(|state| {
            if let Some(task) = Arc::make_mut(&mut state.tasks).get_mut("main") {
                if let TaskState::LocalAgent(task) = Arc::make_mut(task) {
                    update(task);
                }
            }
        });
    }

    fn probe(store: &AppStore) -> AnyElement<'static> {
        element! {
            crate::state::app_state::AppStateProvider(
                prebuilt_store: Some(store.clone()),
                children: crate::state::app_state::ProviderChildren::new(|| {
                    element!(BackgroundingProbe).into_any()
                }),
            )
        }
        .into_any()
    }

    fn press(code: char) -> Vec<TerminalEvent> {
        vec![TerminalEvent::Key(KeyEvent::new(
            KeyEventKind::Press,
            KeyCode::Char(code),
        ))]
    }

    /// Plays `batches` on the probe over `store`, then a key nothing binds
    /// once a frame shows `settled` — so whatever the last effect set has
    /// been drawn — and returns the last frame.
    fn last_frame(store: &AppStore, batches: Vec<KeyBatch>, settled: &'static str) -> String {
        let mut batches = batches;
        batches.push(KeyBatch::after(settled, press('z')));
        play_keys(probe(store), (160, 6), batches)
            .frames
            .last()
            .unwrap()
            .to_string()
    }

    /// CC `:91-127`, `:128-144`: a running foregrounded task's messages and
    /// loading state reach the main view, with its abort controller for
    /// Escape; again when a message arrives, and only then (`:94`); once it
    /// finishes it goes back to the background and the view's loading state
    /// resets, once.
    #[test]
    fn a_foregrounded_task_is_synced_until_it_finishes_like_official() {
        let store = store_with("running", Some("main"));
        let last = last_frame(
            &store,
            vec![
                KeyBatch::after("msgs=Some(2) calls=1 loading=true", press('m')),
                KeyBatch::after("msgs=Some(3) calls=2 loading=true", press('c')),
            ],
            "fg=None",
        );
        assert!(
            last.contains(
                "fg=None bg=Some(true) msgs=Some(3) calls=2 loading=false resets=1 abort=none"
            ),
            "{last}"
        );
    }

    /// CC `:100-121`: a foregrounded task aborted with Escape goes back to the
    /// background the next time the effect runs.
    #[test]
    fn an_aborted_foregrounded_task_goes_back_to_the_background_like_official() {
        let store = store_with("running", Some("main"));
        let last = last_frame(
            &store,
            vec![KeyBatch::after(
                "loading=true resets=0 abort=set",
                press('x'),
            )],
            "fg=None",
        );
        assert!(
            last.contains(
                "fg=None bg=Some(true) msgs=Some(3) calls=2 loading=false resets=1 abort=none"
            ),
            "{last}"
        );
    }

    /// CC `:84-89`: a `foregroundedTaskId` naming no task is cleared, once.
    #[test]
    fn a_foregrounded_id_with_no_task_is_cleared_like_official() {
        let store = store_with("running", Some("gone"));
        let last = last_frame(&store, Vec::new(), "fg=None");
        assert!(
            last.contains(
                "fg=None bg=Some(false) msgs=None calls=0 loading=false resets=1 abort=-"
            ),
            "{last}"
        );
    }

    /// CC `:42`, `:78`: an empty id is falsy — nothing is foregrounded, so the
    /// effect leaves it and Ctrl+B backgrounds the query.
    #[test]
    fn an_empty_foregrounded_id_counts_as_none_like_official() {
        let store = store_with("running", Some(""));
        let last = last_frame(&store, vec![KeyBatch::new(press('b'))], "queries=1");
        assert!(
            last.contains("fg=Some(\"\") bg=Some(false) msgs=None calls=0 loading=false resets=0"),
            "{last}"
        );
    }

    /// CC `:41-74`: with nothing foregrounded the current query goes to the
    /// background (`onBackgroundQuery`); with a task foregrounded, that task
    /// goes back and the view clears.
    #[test]
    fn handle_background_session_backgrounds_the_query_or_the_foregrounded_task_like_official() {
        let idle = store_with("running", None);
        let last = last_frame(&idle, vec![KeyBatch::new(press('b'))], "queries=1");
        assert!(
            last.contains("fg=None bg=Some(false) msgs=None calls=0 loading=false resets=0"),
            "{last}"
        );
        assert!(last.contains("queries=1"), "{last}");

        let foregrounded = store_with("running", Some("main"));
        let last = last_frame(
            &foregrounded,
            vec![KeyBatch::after("abort=set", press('b'))],
            "fg=None",
        );
        assert!(
            last.contains("fg=None bg=Some(true) msgs=Some(0) calls=2 loading=false resets=1"),
            "{last}"
        );
        assert!(last.contains("abort=none queries=0"), "{last}");
    }
}
