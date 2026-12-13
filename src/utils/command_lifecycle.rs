//! When a queued command starts and finishes, for whoever listens.
//!
//! Maps to: CC `utils/commandLifecycle.ts`. Only remote IO sets the listener
//! (`cli/remoteIO.ts:159`), which the port does not run, so print's calls
//! reach no one today.

use std::sync::{Arc, LazyLock, Mutex, PoisonError};

/// CC `CommandLifecycleState` (`:1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandLifecycleState {
    Started,
    Completed,
}

/// CC `CommandLifecycleListener` (`:3-6`).
pub type CommandLifecycleListener = Arc<dyn Fn(&str, CommandLifecycleState) + Send + Sync>;

static LISTENER: LazyLock<Mutex<Option<CommandLifecycleListener>>> =
    LazyLock::new(|| Mutex::new(None));

/// Maps to: CC `setCommandLifecycleListener` (`:10-14`).
pub fn set_command_lifecycle_listener(listener: Option<CommandLifecycleListener>) {
    *LISTENER.lock().unwrap_or_else(PoisonError::into_inner) = listener;
}

/// Maps to: CC `notifyCommandLifecycle` (`:16-21`).
pub fn notify_command_lifecycle(uuid: &str, state: CommandLifecycleState) {
    let listener = LISTENER
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if let Some(listener) = listener {
        listener(uuid, state);
    }
}
