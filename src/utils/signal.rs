//! Maps to: CC `utils/signal.ts` `createSignal`.
//!
//! A listener set for pure event signals: no stored state, no snapshot.
//! `subscribe` returns the unsubscribe function, as CC's does.

use std::sync::{Arc, Mutex};

type Listener<A> = Arc<dyn Fn(&A) + Send + Sync>;

struct Listeners<A> {
    next_id: u64,
    entries: Vec<(u64, Listener<A>)>,
}

/// Maps to: CC `Signal<Args>`.
pub struct Signal<A = ()> {
    listeners: Arc<Mutex<Listeners<A>>>,
}

impl<A: 'static> Default for Signal<A> {
    fn default() -> Self {
        create_signal()
    }
}

/// Maps to: CC `createSignal()`.
pub fn create_signal<A: 'static>() -> Signal<A> {
    Signal {
        listeners: Arc::new(Mutex::new(Listeners {
            next_id: 0,
            entries: Vec::new(),
        })),
    }
}

impl<A: 'static> Signal<A> {
    /// Subscribe a listener. Returns an unsubscribe function.
    pub fn subscribe(
        &self,
        listener: impl Fn(&A) + Send + Sync + 'static,
    ) -> impl FnOnce() + Send + Sync + 'static {
        let id = {
            let mut listeners = self.listeners.lock().unwrap();
            let id = listeners.next_id;
            listeners.next_id += 1;
            listeners.entries.push((id, Arc::new(listener)));
            id
        };
        let listeners = Arc::downgrade(&self.listeners);
        move || {
            if let Some(listeners) = listeners.upgrade() {
                listeners
                    .lock()
                    .unwrap()
                    .entries
                    .retain(|(entry, _)| *entry != id);
            }
        }
    }

    /// Call all subscribed listeners with the given arguments. Walks the live
    /// list the way CC's `for … of` walks its `Set`: a listener removed during
    /// the emit before its turn is skipped, and one added during it is called.
    /// The lock is not held while a listener runs. Unlike a `Set`, the same
    /// closure subscribed twice is called twice — Rust closures have no
    /// identity to deduplicate by.
    pub fn emit(&self, args: &A) {
        // Ids grow in subscription order, so the next listener is the first
        // one after the last id called.
        let mut last_called: Option<u64> = None;
        loop {
            let next = {
                let listeners = self.listeners.lock().unwrap();
                listeners
                    .entries
                    .iter()
                    .find(|(id, _)| last_called.is_none_or(|last| *id > last))
                    .map(|(id, listener)| (*id, Arc::clone(listener)))
            };
            let Some((id, listener)) = next else {
                break;
            };
            last_called = Some(id);
            listener(args);
        }
    }

    /// Remove all listeners.
    pub fn clear(&self) {
        self.listeners.lock().unwrap().entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn signal_subscribe_emit_and_unsubscribe_match_official() {
        let signal = create_signal::<u32>();
        let total = Arc::new(AtomicUsize::new(0));
        let unsubscribe = {
            let total = Arc::clone(&total);
            signal.subscribe(move |value| {
                total.fetch_add(*value as usize, Ordering::SeqCst);
            })
        };
        signal.emit(&2);
        signal.emit(&3);
        assert_eq!(total.load(Ordering::SeqCst), 5);
        unsubscribe();
        signal.emit(&7);
        assert_eq!(total.load(Ordering::SeqCst), 5);

        let calls = Arc::new(AtomicUsize::new(0));
        let _keep = {
            let calls = Arc::clone(&calls);
            signal.subscribe(move |_| {
                calls.fetch_add(1, Ordering::SeqCst);
            })
        };
        signal.clear();
        signal.emit(&1);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    /// CC's `for (const listener of listeners)` over a live `Set`: `a`
    /// deletes `b` and adds `c` mid-emit, and Node and Bun both call
    /// `["a","c"]`.
    #[test]
    fn signal_emit_walks_the_live_set_like_official() {
        type Unsubscribe = Box<dyn FnOnce() + Send + Sync>;
        let signal = Arc::new(create_signal::<()>());
        let calls = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let unsubscribe_b = Arc::new(Mutex::new(None::<Unsubscribe>));
        let added_c = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _keep_a = {
            let calls = Arc::clone(&calls);
            let unsubscribe_b = Arc::clone(&unsubscribe_b);
            let signal_for_a = Arc::downgrade(&signal);
            signal.subscribe(move |()| {
                calls.lock().unwrap().push("a");
                if let Some(unsubscribe) = unsubscribe_b.lock().unwrap().take() {
                    unsubscribe();
                }
                if !added_c.swap(true, Ordering::SeqCst) {
                    if let Some(signal) = signal_for_a.upgrade() {
                        let calls = Arc::clone(&calls);
                        let _keep_c = signal.subscribe(move |()| {
                            calls.lock().unwrap().push("c");
                        });
                    }
                }
            })
        };
        let unsubscribe = {
            let calls = Arc::clone(&calls);
            signal.subscribe(move |()| {
                calls.lock().unwrap().push("b");
            })
        };
        *unsubscribe_b.lock().unwrap() = Some(Box::new(unsubscribe));
        signal.emit(&());
        assert_eq!(*calls.lock().unwrap(), ["a", "c"]);
    }
}
