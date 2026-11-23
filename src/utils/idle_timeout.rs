//! Exits a headless session that stays idle for a configured time.
//!
//! Maps to: CC `utils/idleTimeout.ts`.

use std::sync::{Arc, Mutex, PoisonError};

/// Maps to: CC `createIdleTimeoutManager`'s returned `{start, stop}`
/// (`idleTimeout.ts:11-53`).
pub struct IdleTimeoutManager {
    /// `CLAUDE_CODE_EXIT_AFTER_STOP_DELAY`, when it is a positive number
    /// (`:15-18`).
    delay_ms: Option<u64>,
    is_idle: Arc<dyn Fn() -> bool + Send + Sync>,
    timer: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

/// Maps to: CC `createIdleTimeoutManager(isIdle)` (`:11-53`).
pub fn create_idle_timeout_manager(
    is_idle: impl Fn() -> bool + Send + Sync + 'static,
) -> IdleTimeoutManager {
    // `parseInt(value, 10)` of a set, non-empty value; valid when a number
    // above zero (`delayMs && !isNaN(delayMs) && delayMs > 0`).
    let delay_ms = crate::utils::process_env::var("CLAUDE_CODE_EXIT_AFTER_STOP_DELAY")
        .filter(|value| !value.is_empty())
        .map(|value| crate::utils::string_utils::js_parse_int(&value, Some(10)))
        .filter(|delay| delay.is_finite() && *delay > 0.0)
        .map(|delay| delay as u64);
    IdleTimeoutManager {
        delay_ms,
        is_idle: Arc::new(is_idle),
        timer: Mutex::new(None),
    }
}

impl IdleTimeoutManager {
    /// Maps to: CC `start()` (`:24-44`): the timer restarts, and when it
    /// fires with the session still idle for the whole delay, the process
    /// shuts down with 0. The timer is CC's `setTimeout` on the event loop:
    /// a task on the runtime the caller runs on; the idle time is read on
    /// that runtime's clock.
    pub fn start(&self) {
        self.stop();
        let Some(delay_ms) = self.delay_ms else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let last_idle_time = tokio::time::Instant::now();
        let is_idle = self.is_idle.clone();
        let timer = runtime.spawn(async move {
            let delay = std::time::Duration::from_millis(delay_ms);
            tokio::time::sleep(delay).await;
            if is_idle() && last_idle_time.elapsed() >= delay {
                crate::utils::debug::log_for_debugging(&format!(
                    "Exiting after {delay_ms}ms of idle time"
                ));
                crate::utils::graceful_shutdown::graceful_shutdown(0, "other");
            }
        });
        *self.timer.lock().unwrap_or_else(PoisonError::into_inner) = Some(timer);
    }

    /// Maps to: CC `stop()` (`:46-51`).
    pub fn stop(&self) {
        if let Some(timer) = self
            .timer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            timer.abort();
        }
    }

    /// Whether a timer is set and has not fired.
    #[cfg(test)]
    pub fn is_armed_for_test(&self) -> bool {
        self.timer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|timer| !timer.is_finished())
    }

    /// Whether the session counts as idle now.
    #[cfg(test)]
    pub fn is_idle_for_test(&self) -> bool {
        (self.is_idle)()
    }
}

impl Drop for IdleTimeoutManager {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager(
        delay: Option<&str>,
        idle: bool,
    ) -> (IdleTimeoutManager, crate::utils::test_env::EnvVarGuard) {
        let guard = match delay {
            Some(delay) => {
                crate::utils::test_env::EnvVarGuard::set("CLAUDE_CODE_EXIT_AFTER_STOP_DELAY", delay)
            }
            None => crate::utils::test_env::EnvVarGuard::unset("CLAUDE_CODE_EXIT_AFTER_STOP_DELAY"),
        };
        (create_idle_timeout_manager(move || idle), guard)
    }

    /// CC `:15-18`: only a positive number is a delay.
    #[test]
    fn the_delay_is_a_positive_number_only() {
        let _env = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for (value, expected) in [
            (None, None),
            (Some(""), None),
            (Some("0"), None),
            (Some("-5"), None),
            (Some("soon"), None),
            (Some("250ms"), Some(250)),
            (Some("1500"), Some(1500)),
        ] {
            let (manager, _guard) = manager(value, true);
            assert_eq!(manager.delay_ms, expected, "{value:?}");
        }
    }

    /// CC `:31-41`: the timer fires after the delay and shuts down only
    /// when the session is still idle; `stop` cancels it.
    #[test]
    fn the_timer_shuts_down_an_idle_session_and_stop_cancels_it() {
        let _env = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        crate::utils::graceful_shutdown::intercept_graceful_shutdown_for_test();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        let _entered = runtime.enter();

        let (busy, _busy_guard) = manager(Some("50"), false);
        busy.start();
        let (stopped, _stopped_guard) = manager(Some("50"), true);
        stopped.start();
        stopped.stop();
        runtime.block_on(tokio::time::sleep(std::time::Duration::from_millis(100)));
        assert!(
            crate::utils::graceful_shutdown::intercepted_graceful_shutdowns_for_test().is_empty()
        );

        let (idle, _idle_guard) = manager(Some("50"), true);
        idle.start();
        runtime.block_on(tokio::time::sleep(std::time::Duration::from_millis(100)));
        assert_eq!(
            crate::utils::graceful_shutdown::intercepted_graceful_shutdowns_for_test(),
            [(0, "other".to_string())]
        );
    }
}
