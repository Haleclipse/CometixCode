//! Rust carrier for Node's `process.on('SIGINT' | 'SIGTERM' | 'SIGHUP' |
//! 'exit', listener)`.
//!
//! Rust-only by construction, like `process_env`: CC asks its runtime for
//! these events. `'exit'` listeners run on the exiting thread when the
//! process exits through one of the Rust exit points that stand for
//! `process.exit()` ([`emit_exit`]'s callers). For the signals, what the
//! carrier keeps of Node's semantics:
//! - a listener for a signal replaces the signal's default action
//!   (termination);
//! - every signal's listeners run in registration order, one after another,
//!   so a listener that ends the process (CC `main.tsx:887-895`
//!   `process.exit(0)`) keeps the ones registered after it from running, as
//!   Node's synchronous `emit` does;
//! - listeners run in normal thread context: the OS-level handler only writes
//!   to a self-pipe (signal-hook, as iocraft's SIGCONT listener does) and a
//!   dispatch thread calls the listeners.
//!
//! Node calls the listeners on its one main thread, between other work; the
//! dispatch thread here runs them alongside the rest of the process.
//!
//! Windows has no carrier yet: Node emulates SIGINT and SIGHUP there from
//! console events, and `on` registers nothing (docs/WINDOWS_TEST_CHECKLIST.md).

use std::sync::{Arc, Mutex};

/// The signals CC listens for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Int,
    Term,
    Hup,
}

type Listener = Arc<dyn Fn() + Send + Sync>;

static LISTENERS: Mutex<Vec<(Signal, Listener)>> = Mutex::new(Vec::new());

/// Node `process.on(signal, listener)`.
pub fn on(signal: Signal, listener: impl Fn() + Send + Sync + 'static) {
    LISTENERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((signal, Arc::new(listener)));
    #[cfg(unix)]
    if let Some(handle) = dispatch_handle() {
        // Registering an already-watched signal is a no-op.
        if let Err(error) = handle.add_signal(signal.number()) {
            crate::utils::debug::log_for_debugging(&format!(
                "Failed to listen for {signal:?}: {error}"
            ));
        }
    }
}

/// Node's synchronous `emit`: the listeners registered for `signal`, in
/// registration order. A listener registered while they run is not called
/// for this delivery. A listener that panics is logged and skipped, so the
/// dispatch thread survives it (Node reports a throwing listener as an
/// uncaught exception and keeps its loop).
#[cfg_attr(not(unix), allow(dead_code))]
fn emit(signal: Signal) {
    let listeners = LISTENERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter(|(registered, _)| *registered == signal)
        .map(|(_, listener)| listener.clone())
        .collect::<Vec<_>>();
    for listener in listeners {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener())).is_err() {
            crate::utils::debug::log_for_debugging(&format!("{signal:?} listener panicked"));
        }
    }
}

static EXIT_LISTENERS: Mutex<Vec<Listener>> = Mutex::new(Vec::new());

/// Node `process.on('exit', listener)`.
pub fn on_exit(listener: impl Fn() + Send + Sync + 'static) {
    EXIT_LISTENERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(Arc::new(listener));
}

/// Node's `'exit'` emit inside `process.exit()`: every listener, in
/// registration order, synchronously; each runs once even when two exit
/// points race.
pub fn emit_exit() {
    let listeners = std::mem::take(
        &mut *EXIT_LISTENERS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    for listener in listeners {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener()));
    }
}

#[cfg(unix)]
impl Signal {
    fn number(self) -> libc::c_int {
        match self {
            Self::Int => signal_hook::consts::SIGINT,
            Self::Term => signal_hook::consts::SIGTERM,
            Self::Hup => signal_hook::consts::SIGHUP,
        }
    }

    fn from_number(number: libc::c_int) -> Option<Self> {
        [Self::Int, Self::Term, Self::Hup]
            .into_iter()
            .find(|signal| signal.number() == number)
    }
}

/// The dispatch thread, started with the first listener. `None` when the
/// self-pipe or the thread could not be created; listeners then stay
/// registered but are never called, and the signal keeps its default action.
#[cfg(unix)]
fn dispatch_handle() -> Option<&'static signal_hook::iterator::Handle> {
    static DISPATCH: std::sync::OnceLock<Option<signal_hook::iterator::Handle>> =
        std::sync::OnceLock::new();
    DISPATCH
        .get_or_init(|| {
            let mut signals = signal_hook::iterator::Signals::new(Vec::<libc::c_int>::new())
                .map_err(|error| {
                    crate::utils::debug::log_for_debugging(&format!(
                        "Failed to create the signal pipe: {error}"
                    ))
                })
                .ok()?;
            let handle = signals.handle();
            std::thread::Builder::new()
                .name("cometix-signals".into())
                .spawn(move || {
                    for number in signals.forever() {
                        if let Some(signal) = Signal::from_number(number) {
                            emit(signal);
                        }
                    }
                })
                .map_err(|error| {
                    crate::utils::debug::log_for_debugging(&format!(
                        "Failed to start the signal thread: {error}"
                    ))
                })
                .ok()?;
            Some(handle)
        })
        .as_ref()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Node calls a signal's listeners in registration order, and only that
    /// signal's; a delivered signal no longer terminates the process.
    #[test]
    fn listeners_run_in_registration_order_like_node_emit() {
        let (sender, receiver) = std::sync::mpsc::channel();
        on(Signal::Hup, || panic!("a throwing listener"));
        for name in ["first", "second"] {
            let sender = sender.clone();
            on(Signal::Hup, move || sender.send(name).unwrap());
        }
        let other = sender.clone();
        on(Signal::Term, move || other.send("term").unwrap());
        // A delivery that never comes leaves the test to the harness timeout.
        let next = || {
            eprintln!("process signals: waiting for the next listener");
            receiver.recv().unwrap()
        };

        // SAFETY: `raise` only sends a signal to this process; the listeners
        // registered above replaced the default actions.
        assert_eq!(unsafe { libc::raise(libc::SIGHUP) }, 0);
        assert_eq!((next(), next()), ("first", "second"));
        // SIGHUP's delivery is over once SIGTERM's listener reports, and the
        // dispatch thread outlived the panicking listener to deliver it.
        assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0);
        assert_eq!(next(), "term");
    }

    /// Node runs every `'exit'` listener once, in registration order.
    #[test]
    fn exit_listeners_run_once_in_registration_order() {
        let (sender, receiver) = std::sync::mpsc::channel();
        for name in ["first", "second"] {
            let sender = sender.clone();
            on_exit(move || sender.send(name).unwrap());
        }
        emit_exit();
        emit_exit();
        drop(sender);
        assert_eq!(receiver.iter().collect::<Vec<_>>(), ["first", "second"]);
    }
}
