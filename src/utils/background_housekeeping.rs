//! Maps to: CC `utils/backgroundHousekeeping.ts`: the once-a-session cleanup.
//!
//! CC also starts magic docs, skill improvement, memory extraction, auto
//! dream, plugin autoupdate and deep-link registration from here; none of
//! those is started from this port's copy.

use std::time::Duration;

/// Maps to: CC `DELAY_VERY_SLOW_OPERATIONS_THAT_HAPPEN_EVERY_SESSION`.
const DELAY_VERY_SLOW_OPERATIONS: Duration = Duration::from_secs(10 * 60);

/// Maps to: CC `startBackgroundHousekeeping()`. The thread is CC's unref'd
/// timer: it keeps no process alive.
pub fn start_background_housekeeping() {
    let started = std::thread::Builder::new()
        .name("cometix-housekeeping".to_string())
        .spawn(run_very_slow_ops);
    if let Err(error) = started {
        crate::utils::debug::log_for_debugging(&format!(
            "Background housekeeping did not start: {error}"
        ));
    }
}

/// `getIsInteractive() && getLastInteractionTime() > Date.now() - 1000 * 60`.
fn recently_active() -> bool {
    crate::bootstrap::state::get_is_interactive()
        && crate::bootstrap::state::get_last_interaction_time()
            > crate::utils::task::framework::now_ms().saturating_sub(60_000)
}

/// Maps to: CC `runVerySlowOps`: ten minutes in, and again ten minutes later
/// for as long as the user has been typing in the last minute.
fn run_very_slow_ops() {
    loop {
        std::thread::sleep(DELAY_VERY_SLOW_OPERATIONS);
        if !recently_active() {
            break;
        }
    }
    crate::utils::cleanup::cleanup_old_message_files_in_background();
    // @cometix offset: CC then runs `cleanupOldVersions()`; the installed
    // versions are CC's own, not this build's.
}
