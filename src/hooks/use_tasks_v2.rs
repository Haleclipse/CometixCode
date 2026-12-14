//! Maps to: CC `hooks/useTasksV2.ts`.
//!
//! One store for the TodoV2 task list that every reader (REPL, Spinner)
//! subscribes to: it starts with the first subscriber and stops with the
//! last, re-reads the list 50ms after an in-process update, polls every 5s
//! while a task is unfinished, and hides — then clears — a list whose tasks
//! have all been completed for 5s.
//!
//! Each fetch points the directory watch (`#rewatch`, `fs.watch`, `:90-105`,
//! `utils/fs_watch.rs`) at the current task directory, so a write from
//! another process (a pane teammate) arrives once its burst has been quiet
//! for 50ms. A directory that is not there yet is watched from the next
//! fetch on; until then, with no unfinished task to poll for, another
//! process's first write arrives only with this process's next write, as
//! in CC. The watch's listener runs on its own thread.
//!
//! Not replicated: CC's timers inherit the async context of whoever called
//! `notifyTasksUpdated`, so a fetch an in-process teammate triggered reads
//! `getTaskListId()` under that teammate's context — its unsanitized team
//! name, a different directory only when sanitizing changes the name — and
//! the watch it opens keeps that context. The port's fetch always reads and
//! watches the session's own list.
//!
//! JS runs a timer's callback on its one thread or not at all; here a timer's
//! work runs on the blocking pool, so the port adds what that thread gave for
//! free: a timer whose slot was cleared or reassigned before its work starts
//! does nothing (`clearTimeout`), fetches run one at a time and commit in
//! one critical section, and a stopped store schedules no further fetch.

use crate::utils::tasks::TaskRecord;
use iocraft::prelude::*;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

/// Maps to: CC `useTasksV2.ts:16` `HIDE_DELAY_MS`.
const HIDE_DELAY_MS: u64 = 5000;
/// Maps to: CC `useTasksV2.ts:17` `DEBOUNCE_MS`.
const DEBOUNCE_MS: u64 = 50;
/// Maps to: CC `useTasksV2.ts:18` `FALLBACK_POLL_MS`.
const FALLBACK_POLL_MS: u64 = 5000;

type Unsubscribe = Box<dyn FnOnce() + Send + Sync>;

/// A pending `setTimeout`: its id tells the work whether the slot still holds
/// it when it is due.
struct Timer {
    id: u64,
    handle: tokio::task::JoinHandle<()>,
}

#[derive(Clone, Copy)]
enum TimerSlot {
    Hide,
    Debounce,
    Poll,
}

#[derive(Default)]
struct StoreState {
    /// Replaced only on fetch; `None` until the first fetch.
    tasks: Option<Arc<Vec<TaskRecord>>>,
    /// Set once the hide timer has fired on an all-completed list, or while
    /// the list is empty. Starts false, so a resumed session's completed
    /// tasks show briefly before they hide.
    hidden: bool,
    watcher: Option<crate::utils::fs_watch::FsWatch>,
    watched_dir: Option<std::path::PathBuf>,
    hide_timer: Option<Timer>,
    debounce_timer: Option<Timer>,
    poll_timer: Option<Timer>,
    next_timer_id: u64,
    unsubscribe_tasks_updated: Option<Unsubscribe>,
    subscriber_count: usize,
    started: bool,
}

impl StoreState {
    fn timer(&mut self, slot: TimerSlot) -> &mut Option<Timer> {
        match slot {
            TimerSlot::Hide => &mut self.hide_timer,
            TimerSlot::Debounce => &mut self.debounce_timer,
            TimerSlot::Poll => &mut self.poll_timer,
        }
    }

    /// `clearTimeout`.
    fn clear_timeout(&mut self, slot: TimerSlot) {
        if let Some(timer) = self.timer(slot).take() {
            timer.handle.abort();
        }
    }
}

/// Maps to: CC `useTasksV2.ts:29-199` `TasksV2Store`.
pub struct TasksV2Store {
    state: Mutex<StoreState>,
    fetching: Mutex<()>,
    changed: crate::utils::signal::Signal<()>,
}

/// Maps to: CC `useTasksV2.ts:201-204` `getStore()`.
static STORE: LazyLock<Arc<TasksV2Store>> = LazyLock::new(TasksV2Store::new);

fn store() -> Arc<TasksV2Store> {
    Arc::clone(&STORE)
}

/// Runs `work` on the blocking pool of the process runtime, off the render
/// loop (CC's fetch is async I/O). There is always a runtime once the
/// interactive app starts (`main.rs` publishes it before the first render);
/// without one — a test that never published it — the work is skipped.
fn spawn_after(
    delay_ms: u64,
    work: impl FnOnce() + Send + 'static,
) -> Option<tokio::task::JoinHandle<()>> {
    let handle = crate::utils::process_runtime::runtime_handle_for_detached_work()?;
    Some(handle.spawn(async move {
        if delay_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
        }
        let _ = tokio::task::spawn_blocking(work).await;
    }))
}

impl TasksV2Store {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(StoreState::default()),
            fetching: Mutex::new(()),
            changed: crate::utils::signal::create_signal(),
        })
    }

    /// The store keeps working past a panicked holder, as CC's
    /// `notifyTasksUpdated` keeps a listener's throw from its caller.
    fn lock_state(&self) -> MutexGuard<'_, StoreState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `setTimeout` into `slot`: when it is due, `work` runs only if the slot
    /// still holds this timer, which it then empties.
    fn set_timeout(
        self: &Arc<Self>,
        state: &mut StoreState,
        slot: TimerSlot,
        delay_ms: u64,
        work: impl FnOnce(&Arc<Self>) + Send + 'static,
    ) {
        state.next_timer_id += 1;
        let id = state.next_timer_id;
        let store = Arc::clone(self);
        let Some(handle) = spawn_after(delay_ms, move || {
            let due = {
                let mut state = store.lock_state();
                let timer = state.timer(slot);
                let due = timer.as_ref().is_some_and(|timer| timer.id == id);
                if due {
                    *timer = None;
                }
                due
            };
            if due {
                work(&store);
            }
        }) else {
            return;
        };
        *state.timer(slot) = Some(Timer { id, handle });
    }

    /// Maps to: CC `getSnapshot` (`:53-55`): the same list between updates,
    /// `None` while hidden.
    pub fn get_snapshot(&self) -> Option<Arc<Vec<TaskRecord>>> {
        let state = self.lock_state();
        if state.hidden {
            None
        } else {
            state.tasks.clone()
        }
    }

    /// Maps to: CC `subscribe` (`:57-79`): the first subscriber starts the
    /// store — the in-process update listener and a first fetch. The
    /// returned subscription unsubscribes when dropped, and the last one
    /// stops the store.
    fn subscribe(
        self: &Arc<Self>,
        listener: impl Fn() + Send + Sync + 'static,
    ) -> TasksV2Subscription {
        let unsubscribe = self.changed.subscribe(move |()| listener());
        let mut state = self.lock_state();
        state.subscriber_count += 1;
        if !state.started {
            state.started = true;
            let store = Arc::clone(self);
            state.unsubscribe_tasks_updated =
                Some(Box::new(crate::utils::tasks::on_tasks_updated(move || {
                    store.debounced_fetch()
                })));
            // CC `void this.#fetch()`: fire-and-forget; the fetch notifies.
            let store = Arc::clone(self);
            let _ = spawn_after(0, move || store.fetch());
        }
        drop(state);
        TasksV2Subscription {
            store: Arc::clone(self),
            unsubscribe: Some(Box::new(unsubscribe)),
        }
    }

    /// Maps to: CC `#notify` (`:81-83`).
    fn notify(&self) {
        self.changed.emit(&());
    }

    /// Maps to: CC `#rewatch` (`:90-105`): the watch follows the current task
    /// directory; one that failed (the directory not there yet) is tried
    /// again on the next fetch, and an established one on the same directory
    /// is kept. A stopped store keeps no watch, as it schedules no poll
    /// (see `fetch`); in CC a fetch that outlives `#stop` sets the poll, whose
    /// fetch rewatches. The replaced watch is closed outside the state lock.
    fn rewatch(self: &Arc<Self>, dir: std::path::PathBuf) {
        let previous = {
            let mut state = self.lock_state();
            if !state.started
                || (state.watched_dir.as_ref() == Some(&dir) && state.watcher.is_some())
            {
                return;
            }
            state.watched_dir = Some(dir.clone());
            state.watcher.take()
        };
        drop(previous);
        let store = Arc::downgrade(self);
        // `watch` throws for a directory the writers have not made yet
        // (`ensureTasksDir`); `onTasksUpdated` and the poll cover the gap.
        let Ok(watcher) = crate::utils::fs_watch::watch(&dir, move || {
            if let Some(store) = store.upgrade() {
                store.debounced_fetch();
            }
        }) else {
            return;
        };
        let mut state = self.lock_state();
        let rejected =
            if state.started && state.watched_dir.as_ref() == Some(&dir) && state.watcher.is_none()
            {
                state.watcher = Some(watcher);
                None
            } else {
                Some(watcher)
            };
        drop(state);
        drop(rejected);
    }

    /// Maps to: CC `#debouncedFetch` (`:107-111`). A stopped store has
    /// unsubscribed from the update signal; a call another thread had
    /// already begun is dropped here.
    fn debounced_fetch(self: &Arc<Self>) {
        let mut state = self.lock_state();
        if !state.started {
            return;
        }
        state.clear_timeout(TimerSlot::Debounce);
        self.set_timeout(&mut state, TimerSlot::Debounce, DEBOUNCE_MS, |store| {
            store.fetch()
        });
    }

    /// Maps to: CC `#fetch` (`:113-152`).
    fn fetch(self: &Arc<Self>) {
        let _fetching = self.fetching.lock().unwrap_or_else(PoisonError::into_inner);
        let task_list_id = crate::utils::tasks::get_task_list_id();
        // The task list ID can change mid-session (TeamCreateTool sets
        // `leaderTeamName`): the watch follows it.
        self.rewatch(crate::utils::tasks::get_tasks_dir(&task_list_id));
        let current = crate::utils::tasks::list_tasks(&task_list_id)
            .into_iter()
            // `!t.metadata?._internal` is JS truthiness.
            .filter(|task| {
                !task
                    .metadata
                    .as_ref()
                    .and_then(|metadata| metadata.get("_internal"))
                    .is_some_and(crate::utils::zod::js_to_boolean)
            })
            .collect::<Vec<_>>();
        let has_incomplete = current.iter().any(|task| task.status != "completed");
        {
            let mut state = self.lock_state();
            let is_empty = current.is_empty();
            state.tasks = Some(Arc::new(current));
            if has_incomplete || is_empty {
                // Unresolved tasks, or none: reset the hide state.
                state.hidden = is_empty;
                state.clear_timeout(TimerSlot::Hide);
            } else if state.hide_timer.is_none() && !state.hidden {
                // Every task just became completed: schedule the clear.
                let scheduled_for = task_list_id.clone();
                self.set_timeout(&mut state, TimerSlot::Hide, HIDE_DELAY_MS, move |store| {
                    store.on_hide_timer_fired(&scheduled_for)
                });
            }
            // The fallback poll runs only while a task is unfinished — and,
            // here, only while the store runs.
            state.clear_timeout(TimerSlot::Poll);
            if has_incomplete && state.started {
                self.set_timeout(&mut state, TimerSlot::Poll, FALLBACK_POLL_MS, |store| {
                    store.debounced_fetch()
                });
            }
        }
        self.notify();
    }

    /// Maps to: CC `#onHideTimerFired` (`:154-172`); the timer has already
    /// emptied its slot.
    fn on_hide_timer_fired(self: &Arc<Self>, scheduled_for_task_list_id: &str) {
        // A team created or deleted in the 5s window: not this list.
        let current_id = crate::utils::tasks::get_task_list_id();
        if current_id != scheduled_for_task_list_id {
            return;
        }
        // The check and the reset are not atomic, as in CC: a task created
        // between them is reset with the rest.
        let tasks_to_check = crate::utils::tasks::list_tasks(&current_id);
        let all_still_completed = !tasks_to_check.is_empty()
            && tasks_to_check.iter().all(|task| task.status == "completed");
        if all_still_completed {
            // A failed reset throws past the clear and the notify in CC; the
            // list keeps showing, and the next fetch schedules the hide again.
            if crate::utils::tasks::reset_task_list(&current_id).is_err() {
                return;
            }
            let mut state = self.lock_state();
            state.tasks = Some(Arc::new(Vec::new()));
            state.hidden = true;
        }
        self.notify();
    }

    /// One subscription gone; the last one stops the store — CC `#stop`
    /// (`:186-198`): the watch, the update listener and the timers go, the
    /// cached list stays so a later subscriber renders the last known state
    /// at once.
    fn unsubscribed(&self) {
        let (watcher, unsubscribe_tasks_updated) = {
            let mut state = self.lock_state();
            state.subscriber_count = state.subscriber_count.saturating_sub(1);
            if state.subscriber_count > 0 {
                return;
            }
            state.started = false;
            state.watched_dir = None;
            state.clear_timeout(TimerSlot::Hide);
            state.clear_timeout(TimerSlot::Debounce);
            state.clear_timeout(TimerSlot::Poll);
            (state.watcher.take(), state.unsubscribe_tasks_updated.take())
        };
        if let Some(unsubscribe) = unsubscribe_tasks_updated {
            unsubscribe();
        }
        drop(watcher);
    }
}

/// One `subscribe` call's unsubscribe function, run on drop.
pub struct TasksV2Subscription {
    store: Arc<TasksV2Store>,
    unsubscribe: Option<Unsubscribe>,
}

impl Drop for TasksV2Subscription {
    fn drop(&mut self) {
        if let Some(unsubscribe) = self.unsubscribe.take() {
            unsubscribe();
            self.store.unsubscribed();
        }
    }
}

/// `Object.is` on two snapshots of the store: the same list, or both hidden.
fn same_snapshot(a: &Option<Arc<Vec<TaskRecord>>>, b: &Option<Arc<Vec<TaskRecord>>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

/// Maps to: CC `useTasksV2()` (`:218-229`): the task list for the persistent
/// UI, `None` when TodoV2 is off, when this session is a teammate rather
/// than the team lead, or while the list is hidden.
pub fn use_tasks_v2(hooks: &mut Hooks) -> Option<Arc<Vec<TaskRecord>>> {
    let team_context =
        crate::state::app_state::use_app_state(hooks, |state| state.team_context.clone());
    let enabled = crate::utils::tasks::is_todo_v2_enabled()
        && team_context.as_ref().is_none_or(|team_context| {
            crate::utils::teammate::is_team_lead(Some(&team_context.lead_agent_id))
        });
    // `useSyncExternalStore`: a store change re-renders only when the
    // snapshot differs from the one this component last rendered. That one is
    // held, not its address, so a later list can never reuse the address and
    // pass for it.
    let changes = hooks.use_const(|| Arc::new(async_channel::bounded::<()>(1)));
    let mut revision = hooks.use_state(|| 0u64);
    let mut rendered_snapshot = hooks.use_ref(|| Option::<Arc<Vec<TaskRecord>>>::None);
    hooks.use_future({
        let receiver = changes.1.clone();
        async move {
            while receiver.recv().await.is_ok() {
                if !same_snapshot(&store().get_snapshot(), &rendered_snapshot.read()) {
                    revision += 1;
                }
            }
        }
    });
    let _ = revision.get();
    // Subscribed after the render commits, as React does; a change of
    // `enabled` swaps the subscribe function, and unmounting drops the
    // subscription with the ref that holds it.
    let subscription = hooks.use_ref(|| Option::<TasksV2Subscription>::None);
    hooks.use_effect(
        {
            let sender = changes.0.clone();
            move || {
                let mut subscription = subscription;
                if !enabled {
                    subscription.set(None);
                } else if subscription.read().is_none() {
                    subscription.set(Some(store().subscribe({
                        let sender = sender.clone();
                        move || {
                            let _ = sender.try_send(());
                        }
                    })));
                    // React checks the snapshot again once subscribed: a
                    // change between the render and the subscription lands
                    // now rather than with the next one.
                    let _ = sender.try_send(());
                }
            }
        },
        enabled,
    );
    let snapshot = if enabled {
        store().get_snapshot()
    } else {
        None
    };
    rendered_snapshot.set(snapshot.clone());
    snapshot
}

/// Maps to: CC `useTasksV2WithCollapseEffect()` (`:236-250`): the REPL's one
/// call, which also folds the expanded task view away once the list hides.
pub fn use_tasks_v2_with_collapse_effect(hooks: &mut Hooks) -> Option<Arc<Vec<TaskRecord>>> {
    let tasks = use_tasks_v2(hooks);
    let set_app_state = crate::state::app_state::use_set_app_state(hooks);
    let hidden = tasks.is_none();
    hooks.use_effect(
        move || {
            if !hidden {
                return;
            }
            set_app_state.set_state(|prev| {
                if prev.expanded_view != crate::state::app_state_store::ExpandedView::Tasks {
                    return crate::state::store::UpdateDecision::Same(());
                }
                let mut next = (**prev).clone();
                next.expanded_view = crate::state::app_state_store::ExpandedView::None;
                crate::state::store::UpdateDecision::Replace {
                    next: Arc::new(next),
                    result: (),
                }
            });
        },
        hidden,
    );
    tasks
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC `subscribe` (`:57-79`) and `#stop` (`:186-198`): the first
    /// subscriber starts the store and the last one to leave stops it; a
    /// later subscriber starts it again.
    #[test]
    fn the_store_starts_with_its_first_subscriber_and_stops_with_its_last() {
        let store = TasksV2Store::new();
        let running = |store: &TasksV2Store| {
            let state = store.lock_state();
            (state.started, state.unsubscribe_tasks_updated.is_some())
        };
        let first = store.subscribe(|| {});
        let second = store.subscribe(|| {});
        assert_eq!(running(&store), (true, true));
        drop(first);
        assert_eq!(
            running(&store),
            (true, true),
            "another subscriber still reads it"
        );
        drop(second);
        assert_eq!(running(&store), (false, false));
        let again = store.subscribe(|| {});
        assert_eq!(running(&store), (true, true));
        drop(again);
    }
}
