//! Maps to: CC `services/preventSleep.ts`: keeps macOS from idle sleep while
//! the agent works, through `caffeinate`.
//!
//! `caffeinate` runs with a timeout and is restarted before it expires, so one
//! left behind by a killed process exits on its own. A no-op elsewhere.

use std::process::{Child, Command, Stdio};
use std::sync::{Condvar, LazyLock, Mutex};
use std::time::Duration;

/// Maps to: CC `CAFFEINATE_TIMEOUT_SECONDS`.
const CAFFEINATE_TIMEOUT_SECONDS: u64 = 300;

/// Maps to: CC `RESTART_INTERVAL_MS`: well before the timeout.
const RESTART_INTERVAL: Duration = Duration::from_secs(4 * 60);

#[derive(Default)]
struct State {
    caffeinate: Option<Child>,
    ref_count: u32,
    /// The restart thread's generation; a stopped interval bumps it.
    restart_generation: Option<u64>,
    next_generation: u64,
    cleanup_registered: bool,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);
static RESTART_WAKE: Condvar = Condvar::new();

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Maps to: CC `startPreventSleep()`.
pub fn start_prevent_sleep() {
    let mut state = state();
    state.ref_count += 1;
    if state.ref_count == 1 {
        spawn_caffeinate(&mut state);
        start_restart_interval(&mut state);
    }
}

/// Maps to: CC `stopPreventSleep()`.
pub fn stop_prevent_sleep() {
    let mut state = state();
    state.ref_count = state.ref_count.saturating_sub(1);
    if state.ref_count == 0 {
        stop_restart_interval(&mut state);
        kill_caffeinate(&mut state);
    }
}

/// Maps to: CC `forceStopPreventSleep()`: on exit, whatever the count.
pub fn force_stop_prevent_sleep() {
    let mut state = state();
    state.ref_count = 0;
    stop_restart_interval(&mut state);
    kill_caffeinate(&mut state);
}

/// Maps to: CC `startRestartInterval()`. The thread is CC's unref'd interval:
/// it keeps no process alive.
fn start_restart_interval(state: &mut State) {
    if !cfg!(target_os = "macos") || state.restart_generation.is_some() {
        return;
    }
    let generation = state.next_generation;
    state.next_generation += 1;
    state.restart_generation = Some(generation);
    let spawned = std::thread::Builder::new()
        .name("cometix-prevent-sleep".to_string())
        .spawn(move || {
            let mut state = self::state();
            loop {
                state = RESTART_WAKE
                    .wait_timeout(state, RESTART_INTERVAL)
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .0;
                if state.restart_generation != Some(generation) {
                    return;
                }
                if state.ref_count > 0 {
                    crate::utils::debug::log_for_debugging(
                        "Restarting caffeinate to maintain sleep prevention",
                    );
                    kill_caffeinate(&mut state);
                    spawn_caffeinate(&mut state);
                }
            }
        });
    if spawned.is_err() {
        state.restart_generation = None;
    }
}

/// Maps to: CC `stopRestartInterval()`.
fn stop_restart_interval(state: &mut State) {
    if state.restart_generation.take().is_some() {
        RESTART_WAKE.notify_all();
    }
}

/// Maps to: CC `spawnCaffeinate()`.
fn spawn_caffeinate(state: &mut State) {
    // A test run must not hold the host awake.
    if !cfg!(target_os = "macos") || cfg!(test) {
        return;
    }
    // Already running; one that exited is CC's `exit` handler clearing it.
    if let Some(child) = state.caffeinate.as_mut() {
        if matches!(child.try_wait(), Ok(None)) {
            return;
        }
        state.caffeinate = None;
    }
    if !state.cleanup_registered {
        state.cleanup_registered = true;
        let _ = crate::utils::cleanup_registry::register_cleanup(|| async {
            force_stop_prevent_sleep();
        });
    }
    // `-i`: prevent idle sleep only (the display may still sleep); `-t`: exit
    // after the timeout, should this process be killed.
    match Command::new("caffeinate")
        .args(["-i", "-t", &CAFFEINATE_TIMEOUT_SECONDS.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => {
            state.caffeinate = Some(child);
            crate::utils::debug::log_for_debugging("Started caffeinate to prevent sleep");
        }
        Err(error) => {
            crate::utils::debug::log_for_debugging(&format!("caffeinate spawn error: {error}"));
        }
    }
}

/// Maps to: CC `killCaffeinate()`: SIGKILL, for an immediate stop.
fn kill_caffeinate(state: &mut State) {
    if let Some(mut child) = state.caffeinate.take() {
        if child.kill().is_ok() {
            crate::utils::debug::log_for_debugging("Stopped caffeinate, allowing sleep");
        }
        let _ = child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hold_lasts_until_the_last_holder_stops() {
        force_stop_prevent_sleep();
        start_prevent_sleep();
        start_prevent_sleep();
        stop_prevent_sleep();
        assert_eq!(state().ref_count, 1);
        assert_eq!(
            state().restart_generation.is_some(),
            cfg!(target_os = "macos")
        );
        stop_prevent_sleep();
        stop_prevent_sleep();
        assert_eq!(state().ref_count, 0);
        assert!(state().restart_generation.is_none());
        start_prevent_sleep();
        force_stop_prevent_sleep();
        assert_eq!(state().ref_count, 0);
    }
}
