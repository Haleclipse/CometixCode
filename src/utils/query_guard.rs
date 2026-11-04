//! Maps to: CC `utils/QueryGuard.ts`.
//!
//! Synchronous state machine for the query lifecycle. Three states:
//!   idle        → no query, safe to dequeue and process
//!   dispatching → an item was dequeued, async chain hasn't reached onQuery yet
//!   running     → onQuery called try_start(), query is executing
//!
//! Transitions:
//!   idle → dispatching  (reserve)
//!   dispatching → running  (try_start)
//!   idle → running  (try_start, for direct user submissions)
//!   running → idle  (end / force_end)
//!   dispatching → idle  (cancel_reservation, when processQueueIfReady fails)
//!
//! `is_active` is true for both dispatching and running, preventing re-entry
//! from the queue processor during the async gap. CC subscribes React to it
//! with `useSyncExternalStore(subscribe, getSnapshot)`; iocraft components
//! subscribe through [`QueryGuard::subscribe`] and re-render on the signal.

use crate::utils::signal::{Signal, create_signal};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Idle,
    Dispatching,
    Running,
}

struct State {
    status: Status,
    generation: u64,
}

/// Maps to: CC `class QueryGuard`.
pub struct QueryGuard {
    state: Mutex<State>,
    changed: Signal,
}

impl Default for QueryGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl QueryGuard {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(State {
                status: Status::Idle,
                generation: 0,
            }),
            changed: create_signal(),
        }
    }

    /// Reserve the guard for queue processing. Transitions idle →
    /// dispatching. Returns false if not idle (another query or dispatch in
    /// progress).
    pub fn reserve(&self) -> bool {
        {
            let mut state = self.state.lock().unwrap();
            if state.status != Status::Idle {
                return false;
            }
            state.status = Status::Dispatching;
        }
        self.notify();
        true
    }

    /// Cancel a reservation when processQueueIfReady had nothing to process.
    /// Transitions dispatching → idle.
    pub fn cancel_reservation(&self) {
        {
            let mut state = self.state.lock().unwrap();
            if state.status != Status::Dispatching {
                return;
            }
            state.status = Status::Idle;
        }
        self.notify();
    }

    /// Start a query. Returns the generation number on success, or `None` if
    /// a query is already running (concurrent guard). Accepts transitions
    /// from both idle (direct user submit) and dispatching (queue processor
    /// path).
    pub fn try_start(&self) -> Option<u64> {
        let generation = {
            let mut state = self.state.lock().unwrap();
            if state.status == Status::Running {
                return None;
            }
            state.status = Status::Running;
            state.generation += 1;
            state.generation
        };
        self.notify();
        Some(generation)
    }

    /// End a query. Returns true if this generation is still current
    /// (meaning the caller should perform cleanup). Returns false if a newer
    /// query has started (stale finally block from a cancelled query).
    pub fn end(&self, generation: u64) -> bool {
        {
            let mut state = self.state.lock().unwrap();
            if state.generation != generation {
                return false;
            }
            if state.status != Status::Running {
                return false;
            }
            state.status = Status::Idle;
        }
        self.notify();
        true
    }

    /// Force-end the current query regardless of generation. Used by
    /// onCancel where any running query should be terminated. Increments
    /// generation so stale finally blocks from the cancelled query see a
    /// mismatch and skip cleanup.
    pub fn force_end(&self) {
        {
            let mut state = self.state.lock().unwrap();
            if state.status == Status::Idle {
                return;
            }
            state.status = Status::Idle;
            state.generation += 1;
        }
        self.notify();
    }

    /// Is the guard active (dispatching or running)? Always synchronous.
    pub fn is_active(&self) -> bool {
        self.state.lock().unwrap().status != Status::Idle
    }

    pub fn generation(&self) -> u64 {
        self.state.lock().unwrap().generation
    }

    /// Subscribe to state changes. Returns the unsubscribe function.
    pub fn subscribe(
        &self,
        listener: impl Fn() + Send + Sync + 'static,
    ) -> impl FnOnce() + Send + Sync + 'static {
        self.changed.subscribe(move |()| listener())
    }

    /// Snapshot for the subscription: `is_active`.
    pub fn get_snapshot(&self) -> bool {
        self.is_active()
    }

    fn notify(&self) {
        self.changed.emit(&());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn query_guard_transitions_match_official() {
        let guard = QueryGuard::new();
        let notified = Arc::new(AtomicUsize::new(0));
        let _unsubscribe = {
            let notified = Arc::clone(&notified);
            guard.subscribe(move || {
                notified.fetch_add(1, Ordering::SeqCst);
            })
        };

        // idle → dispatching → idle.
        assert!(guard.reserve());
        assert!(guard.is_active());
        assert!(!guard.reserve());
        guard.cancel_reservation();
        assert!(!guard.is_active());
        assert_eq!(notified.load(Ordering::SeqCst), 2);

        // dispatching → running; a second start is refused.
        assert!(guard.reserve());
        // end only acts on running, even with the current generation.
        assert!(!guard.end(0));
        assert!(guard.is_active());
        assert_eq!(guard.try_start(), Some(1));
        assert_eq!(guard.try_start(), None);
        // cancel_reservation only acts on dispatching.
        guard.cancel_reservation();
        assert!(guard.is_active());
        assert!(guard.end(1));
        assert!(!guard.is_active());
        // reserve, try_start, end: refused calls do not notify.
        assert_eq!(notified.load(Ordering::SeqCst), 5);

        // idle → running directly; a stale end after force_end is skipped.
        assert_eq!(guard.try_start(), Some(2));
        guard.force_end();
        assert_eq!(guard.generation(), 3);
        assert!(!guard.end(2));
        assert_eq!(guard.try_start(), Some(4));
        assert!(!guard.end(2));
        assert!(guard.end(4));
        // try_start, force_end, try_start, end.
        assert_eq!(notified.load(Ordering::SeqCst), 9);
        // force_end when idle does nothing.
        guard.force_end();
        assert_eq!(guard.generation(), 4);
        assert_eq!(notified.load(Ordering::SeqCst), 9);
    }
}
