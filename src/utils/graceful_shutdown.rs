//! Shutdown on SIGTERM, SIGHUP and SIGINT, after the interactive UI, and at
//! print's `runHeadless` exits and `--init-only`'s end.
//!
//! Maps to: CC `utils/gracefulShutdown.ts`: the terminal-mode resets
//! (`cleanupTerminalModes`, :59-136), the resume hint (`printResumeHint`,
//! :144-184), `forceExit` (:193-232), the signal half of
//! `setupGracefulShutdown` (:237-297) and `gracefulShutdown` (:391-523), which
//! the signals, the end of the interactive UI ([`exit_after_render_loop`])
//! and print's `gracefulShutdownSync` calls reach.
//!
//! Every Rust exit point defers to a shutdown in progress
//! ([`wait_if_shutting_down`]), as CC's do: they all reach `gracefulShutdown`,
//! which returns while one is running (:401-404), so its `forceExit` alone
//! sets the exit code.
//!
//! Not ported (QE census, W2 registrations):
//! - the orphaned-TTY poll (:278-296). It reads Node's stream state
//!   (`process.stdout.writable` turning false once a write to a revoked TTY
//!   failed), which has no Rust counterpart. In Rust a revoked TTY may end
//!   the render loop with a write error, which panics after running the
//!   cleanup registry — no SessionEnd hooks and no 129;
//! - the `uncaughtException` / `unhandledRejection` logging (:299-333),
//!   `logForDiagnosticsNoPII`, the startup profile report, the
//!   `tengu_cache_eviction_hint` event (no `lastMainRequestId` here) and the
//!   analytics flush (analytics is out of scope);
//! - `gracefulShutdownSync` as a function of its own (its callers that are
//!   ported, `/logout`, the trust dialog, `--init-only` and print's
//!   `runHeadless` exits among them, call [`graceful_shutdown`], whose start
//!   is already synchronous; `process.exitCode` has no counterpart to
//!   observe), and the remaining callers that are neither signal handlers
//!   nor the interactive UI's exit: they still leave through
//!   `cleanup_registry::exit_process`, which runs the cleanup registry and
//!   the `'exit'` listeners without the rest of this sequence;
//! - the Ink instance steps of `cleanupTerminalModes` other than its render
//!   cancel and raw-mode restore: unmounting an alt-screen instance (Cometix
//!   renders inline) and draining stdin. The render cancel is
//!   [`is_terminal_detached`], which the interactive render target honours.

use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

// CC `ink/termio/dec.ts`, `csi.ts`, `osc.ts`. Their framework owner is
// iocraft (MODULE_MAP), which keeps its own copies private; the shutdown
// writes them itself, as CC's does.
const DISABLE_MOUSE_TRACKING: &str = "\x1b[?1006l\x1b[?1003l\x1b[?1002l\x1b[?1000l";
const DISABLE_MODIFY_OTHER_KEYS: &str = "\x1b[>4m";
const DISABLE_KITTY_KEYBOARD: &str = "\x1b[<u";
const DFE: &str = "\x1b[?1004l";
const DBP: &str = "\x1b[?2004l";
pub(crate) const SHOW_CURSOR: &str = "\x1b[?25h";
const CLEAR_ITERM2_PROGRESS: &str = "\x1b]9;4;0;\x07";
#[cfg(not(windows))]
const CLEAR_TERMINAL_TITLE: &str = "\x1b]0;\x07";

/// `writeSync(1, sequence)`: written and flushed before anything else runs.
fn write_sync(sequence: &str) -> std::io::Result<()> {
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(sequence.as_bytes())?;
    stdout.flush()
}

static TERMINAL_DETACHED: AtomicBool = AtomicBool::new(false);

/// Whether the shutdown has detached the terminal from the renderer: Ink's
/// `detachForShutdown()` marks the instance unmounted and cancels any
/// pending render (`ink/ink.tsx:1100-1104`), so no frame lands after the
/// resets and the resume hint. The interactive render target
/// (`asciicast::RecordingStdout`) drops its writes once this is set.
pub fn is_terminal_detached() -> bool {
    TERMINAL_DETACHED.load(Ordering::SeqCst)
}

/// The terminal-mode resets both of CC's exit paths send: Ink's `unmount`
/// writes them when `process.exit()` fires its signal-exit hook
/// (`ink/ink.tsx:302`, `:1724-1750`), and `cleanupTerminalModes` writes the
/// same ones before the title. Both first stop the renderer (the instance is
/// unmounted) and leave raw mode — `unmount` through the App's
/// `setRawMode(false)`, `cleanupTerminalModes` through
/// `inst.detachForShutdown()` (`:1100-1118`). iocraft entered raw mode
/// through crossterm, which restores the mode it saved then (a no-op when it
/// never entered); `std::process::exit` runs no iocraft destructor, so
/// nothing else would. Callers check that stdout is a TTY.
pub(crate) fn reset_terminal_modes() -> std::io::Result<()> {
    TERMINAL_DETACHED.store(true, Ordering::SeqCst);
    write_sync(DISABLE_MOUSE_TRACKING)?;
    let _ = crossterm::terminal::disable_raw_mode();
    write_sync(DISABLE_MODIFY_OTHER_KEYS)?;
    write_sync(DISABLE_KITTY_KEYBOARD)?;
    write_sync(DFE)?;
    write_sync(DBP)?;
    write_sync(SHOW_CURSOR)?;
    write_sync(CLEAR_ITERM2_PROGRESS)?;
    // `supportsTabStatus()` is `USER_TYPE === 'ant'` (`osc.ts:467-469`).
    if crate::utils::build_profile::build_audience().is_internal() {
        use crate::utils::process_env::JsTruthy;
        use crate::utils::terminal_notification as osc;
        let snapshot = osc::terminal_escape_environment_snapshot_from_env(
            crate::utils::env::get().terminal.clone(),
            |key| crate::utils::process_env::var(key).truthy(),
        );
        let env = snapshot.as_environment();
        let clear_tab_status = format!(
            "\x1b]21337;indicator=;status=;status-color={}",
            osc::osc_terminator(&env)
        );
        write_sync(&osc::wrap_for_multiplexer(&clear_tab_status, &env))?;
    }
    Ok(())
}

/// Maps to: CC `cleanupTerminalModes()` (`gracefulShutdown.ts:59-136`).
fn cleanup_terminal_modes() {
    if !std::io::stdout().is_terminal() {
        return;
    }
    // Terminal may already be gone (e.g., SIGHUP after terminal close):
    // write errors are ignored since we're exiting anyway.
    let _ = (|| -> std::io::Result<()> {
        reset_terminal_modes()?;
        if !crate::utils::env_utils::is_env_truthy(
            crate::utils::process_env::var("CLAUDE_CODE_DISABLE_TERMINAL_TITLE").as_deref(),
        ) {
            // `process.title = ''` on win32: the console title.
            #[cfg(windows)]
            crossterm::execute!(std::io::stdout(), crossterm::terminal::SetTitle(""))?;
            #[cfg(not(windows))]
            write_sync(CLEAR_TERMINAL_TITLE)?;
        }
        Ok(())
    })();
}

static RESUME_HINT_PRINTED: AtomicBool = AtomicBool::new(false);

/// Maps to: CC `printResumeHint()` (`gracefulShutdown.ts:144-184`): once, for
/// an interactive session on a TTY whose transcript exists. Only one caller
/// writes at a time (the failsafe can overlap the shutdown); a failed write
/// leaves the hint for a later call, as CC's does.
fn print_resume_hint() {
    if RESUME_HINT_PRINTED.swap(true, Ordering::SeqCst) {
        return;
    }
    if !write_resume_hint() {
        RESUME_HINT_PRINTED.store(false, Ordering::SeqCst);
    }
}

/// The body of [`print_resume_hint`]; `true` once the hint is written.
fn write_resume_hint() -> bool {
    if !(std::io::stdout().is_terminal()
        && crate::bootstrap::state::get_is_interactive()
        && !crate::bootstrap::state::is_session_persistence_disabled())
    {
        return false;
    }
    let session_id = crate::bootstrap::state::get_session_id();
    // No hint when no session file exists (e.g., subcommands).
    if !crate::utils::session_storage::session_id_exists(&session_id) {
        return false;
    }
    let resume_arg = match crate::utils::session_storage::get_current_session_title(&session_id) {
        // Double quotes, backslashes escaped first, then quotes.
        Some(title) if !title.is_empty() => {
            format!("\"{}\"", title.replace('\\', "\\\\").replace('"', "\\\""))
        }
        _ => session_id,
    };
    let hint = chalk::Chalk::new().dim().apply(&format!(
        "\nResume this session with:\nclaude --resume {resume_arg}\n"
    ));
    write_sync(&hint).is_ok()
}

static EXITING: AtomicBool = AtomicBool::new(false);

/// Maps to: CC `forceExit(exitCode)` (`gracefulShutdown.ts:193-232`), and the
/// `process.exit(code)` it ends in: the `'exit'` listeners, then the exit.
/// Node restores the TTY's mode at every exit (its `ResetStdio`), here the
/// raw mode iocraft entered. The failsafe, the shutdown and an interactive
/// SIGINT can all reach it; the second caller waits for the first's exit
/// instead of racing it (CC clears the failsafe timer).
pub(crate) fn force_exit(exit_code: i32) -> ! {
    if EXITING.swap(true, Ordering::SeqCst) {
        loop {
            std::thread::park();
        }
    }
    crate::utils::process_signals::emit_exit();
    let _ = crossterm::terminal::disable_raw_mode();
    std::process::exit(exit_code)
}

/// What a Rust exit point does while a shutdown is in progress: wait for
/// that shutdown's [`force_exit`]. In CC every exit goes through
/// `gracefulShutdown`, which returns at once while one runs (:401-404), and
/// Node stays up until that shutdown exits; a Rust thread that went on would
/// end the process with its own code, run the cleanup registry a second
/// time, and cut the SessionEnd hooks short.
pub fn wait_if_shutting_down() {
    if is_shutting_down() {
        loop {
            std::thread::park();
        }
    }
}

/// Maps to: CC `setupGracefulShutdown()` (`gracefulShutdown.ts:237-297`),
/// memoized: SIGINT (outside print mode), SIGTERM and SIGHUP start a graceful
/// shutdown. Called where CC's `init()` calls it (`entrypoints/init.ts:87`).
pub fn setup_graceful_shutdown() {
    static SETUP: std::sync::Once = std::sync::Once::new();
    SETUP.call_once(|| {
        use crate::utils::process_signals::{Signal, on};
        on(Signal::Int, || {
            // In print mode, print registers its own SIGINT handler that
            // aborts the in-flight query and shuts down
            // (`cli/print.rs` ≙ `print.ts:1022-1034`); skip here. In an
            // interactive session `main.tsx:887-895`'s handler, registered
            // first, exits before this one runs.
            if std::env::args().any(|arg| arg == "-p" || arg == "--print") {
                return;
            }
            graceful_shutdown(0, "other");
        });
        // Exit code 143 (128 + 15) for SIGTERM.
        on(Signal::Term, || graceful_shutdown(143, "other"));
        // Exit code 129 (128 + 1) for SIGHUP; CC registers it off win32 only,
        // where the carrier has no signals at all.
        on(Signal::Hup, || graceful_shutdown(129, "other"));
    });
}

/// How the process ends once the interactive UI has exited.
///
/// CC ends it where the UI exits. The REPL's `handleExit` — `/exit`, `/quit`,
/// the prompt's double Ctrl+C / Ctrl+D, `ExitFlow` — calls
/// `gracefulShutdown(0, 'prompt_input_exit')` with Ink still mounted
/// (`commands/exit/exit.tsx:41-42`), Ink being detached first by
/// `cleanupTerminalModes`; the resume picker and `exitWithMessage` call
/// `process.exit(code)` (`ResumeConversation.tsx:213-216`, `:431-432`,
/// `:452-453`, `interactiveHelpers.tsx:111-114`); any other unmount reaches
/// `renderAndRun`'s `gracefulShutdown(0)` (`interactiveHelpers.tsx:143-144`).
/// An iocraft render loop cannot be detached from outside, so the exit ends
/// the loop first and leaves this for [`exit_after_render_loop`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderExit {
    /// CC `gracefulShutdown(0, reason)`.
    GracefulShutdown(&'static str),
    /// CC `process.exit(code)`: the `'exit'` listeners, then the exit.
    ProcessExit(i32),
}

static RENDER_EXIT: std::sync::Mutex<Option<RenderExit>> = std::sync::Mutex::new(None);

/// Records how the process ends once the render loop is over.
pub fn set_render_exit(exit: RenderExit) {
    *RENDER_EXIT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(exit);
}

/// The recorded exit, or `renderAndRun`'s `gracefulShutdown(0)` with the
/// default reason `'other'`.
pub fn take_render_exit() -> RenderExit {
    RENDER_EXIT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
        .unwrap_or(RenderExit::GracefulShutdown("other"))
}

/// Maps to: what follows CC's interactive UI — `renderAndRun`'s
/// `await gracefulShutdown(0)` after the unmount (`interactiveHelpers.tsx:
/// 143-144`), or the shutdown or exit the UI's own exit asked for (see
/// [`RenderExit`]). A shutdown already under way (a signal's) decides a
/// graceful exit instead, as `gracefulShutdown` returns while one runs
/// (`gracefulShutdown.ts:401-404`); `process.exit` does not wait for it.
pub fn exit_after_render_loop() -> ! {
    match take_render_exit() {
        RenderExit::ProcessExit(code) => force_exit(code),
        RenderExit::GracefulShutdown(reason) => {
            graceful_shutdown(0, reason);
            loop {
                std::thread::park();
            }
        }
    }
}

static SHUTDOWN_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

/// Shutdowns recorded instead of run, for a test that reaches a
/// `graceful_shutdown` call and must not end its own process.
#[cfg(test)]
static INTERCEPTED_SHUTDOWNS: std::sync::Mutex<Option<Vec<(i32, String)>>> =
    std::sync::Mutex::new(None);

/// Makes [`graceful_shutdown`] record `(exit_code, reason)` instead of
/// shutting this test process down.
#[cfg(test)]
pub(crate) fn intercept_graceful_shutdown_for_test() {
    *INTERCEPTED_SHUTDOWNS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Vec::new());
}

/// The shutdowns recorded since [`intercept_graceful_shutdown_for_test`].
#[cfg(test)]
pub(crate) fn intercepted_graceful_shutdowns_for_test() -> Vec<(i32, String)> {
    INTERCEPTED_SHUTDOWNS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .unwrap_or_default()
}

/// Notified at each shutdown recorded.
#[cfg(test)]
static SHUTDOWN_INTERCEPTED: std::sync::Condvar = std::sync::Condvar::new();

/// Blocks until a shutdown has been recorded since
/// [`intercept_graceful_shutdown_for_test`], then returns those recorded.
#[cfg(test)]
pub(crate) fn wait_for_intercepted_graceful_shutdowns_for_test() -> Vec<(i32, String)> {
    let mut requests = INTERCEPTED_SHUTDOWNS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    while requests.as_ref().is_none_or(Vec::is_empty) {
        requests = SHUTDOWN_INTERCEPTED
            .wait(requests)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
    requests.clone().unwrap_or_default()
}

/// Maps to: CC `isShuttingDown()` (`gracefulShutdown.ts:366-368`).
pub fn is_shutting_down() -> bool {
    SHUTDOWN_IN_PROGRESS.load(Ordering::SeqCst)
}

/// Maps to: CC `void gracefulShutdown(exitCode, reason)` (`gracefulShutdown.ts:
/// 391-523`), the way the signal listeners call it: the shutdown is marked
/// in progress before this returns (CC sets `shutdownInProgress` ahead of its
/// first `await`), and the rest runs on its own thread, so the caller — a
/// signal listener — returns and later signals are still handled (an
/// interactive SIGINT during a SIGTERM shutdown still exits at once,
/// `main.tsx:887-895`); [`exit_after_render_loop`] parks after calling it.
/// Does nothing when a shutdown is already in progress.
pub fn graceful_shutdown(exit_code: i32, reason: &str) {
    #[cfg(test)]
    if let Some(requests) = INTERCEPTED_SHUTDOWNS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
    {
        requests.push((exit_code, reason.to_string()));
        SHUTDOWN_INTERCEPTED.notify_all();
        return;
    }
    if SHUTDOWN_IN_PROGRESS.swap(true, Ordering::SeqCst) {
        return;
    }
    let reason = reason.to_string();
    let run = move || shutdown(exit_code, &reason);
    if let Err(error) = std::thread::Builder::new()
        .name("cometix-shutdown".into())
        .spawn(run.clone())
    {
        crate::utils::debug::log_for_debugging(&format!(
            "Failed to start the shutdown thread: {error}"
        ));
        run();
    }
}

/// The body of [`graceful_shutdown`] after its in-progress check: terminal
/// resets and the resume hint first, then the cleanup registry (session
/// persistence first of all, capped at 2s), the SessionEnd hooks, and the
/// exit. A failsafe exits anyway once the budget runs out.
fn shutdown(exit_code: i32, reason: &str) -> ! {
    // Resolved before arming the failsafe so the failsafe scales with a
    // configured hook budget: max(5s, hook budget + 3.5s headroom).
    let session_end_timeout_ms = crate::services::hooks::exec::get_session_end_hook_timeout_ms();
    let failsafe = Duration::from_millis(session_end_timeout_ms.saturating_add(3_500).max(5_000));
    let _ = std::thread::Builder::new()
        .name("cometix-shutdown-failsafe".into())
        .spawn(move || {
            std::thread::sleep(failsafe);
            // The terminal writes need the stdout lock, which a writer
            // blocked on the terminal (flow control, a dead TTY) can hold
            // indefinitely; the failsafe exits whether they finish or not.
            let (written, done) = std::sync::mpsc::channel();
            let _ = std::thread::Builder::new()
                .name("cometix-shutdown-failsafe-terminal".into())
                .spawn(move || {
                    cleanup_terminal_modes();
                    print_resume_hint();
                    let _ = written.send(());
                });
            let _ = done.recv_timeout(Duration::from_millis(500));
            force_exit(exit_code);
        });

    // Before anything asynchronous, so the hint is visible even if the
    // process is killed during cleanup.
    cleanup_terminal_modes();
    print_resume_hint();

    // Session data first: the most critical cleanup, bounded to 2s so a dead
    // TTY or network does not eat the failsafe budget. Errors and the
    // timeout are both ignored.
    let (cleaned, cleanup_done) = std::sync::mpsc::channel();
    match std::thread::Builder::new()
        .name("cometix-shutdown-cleanup".into())
        .spawn(move || {
            crate::utils::cleanup_registry::run_cleanup_functions_sync();
            let _ = cleaned.send(());
        }) {
        Ok(_) => {
            let _ = cleanup_done.recv_timeout(Duration::from_millis(2_000));
        }
        Err(_) => crate::utils::cleanup_registry::run_cleanup_functions_sync(),
    }

    // SessionEnd hooks, one budget for each hook's default timeout and for
    // the whole run (`signal: AbortSignal.timeout(sessionEndTimeoutMs)`,
    // `gracefulShutdown.ts:473-477`). No caller of CC's `gracefulShutdown`
    // passes `getAppState` (signals, `/exit`, `renderAndRun`), so only the
    // settings and registered hooks run (`executeHooksOutsideREPL`).
    // Exceptions, the timeout included, are ignored.
    let hooks = crate::services::hooks::load_hooks_config().config;
    let reason = reason.to_string();
    crate::services::hooks::block_on_hook_future(async move {
        let signal =
            crate::tool::AbortController::timeout(Duration::from_millis(session_end_timeout_ms));
        crate::services::hooks::lifecycle::execute_session_end_hooks(
            &hooks,
            &reason,
            Vec::new(),
            Some(&signal),
        )
        .await;
    });

    force_exit(exit_code);
}

#[cfg(all(test, unix))]
mod tests {
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    const CHILD: &str = "COMETIX_GRACEFUL_SHUTDOWN_CHILD";
    const READY: &str = "graceful-shutdown-child-ready";

    /// Kills and reaps the child if the test fails before waiting for it.
    struct ChildGuard(Option<std::process::Child>);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    /// CC `setupGracefulShutdown` turns SIGTERM into `gracefulShutdown(143)`
    /// (`gracefulShutdown.ts:268-271`), which runs the cleanup registry — the
    /// transcript flush and the metadata re-append `getProject()` registered,
    /// `sessionStorage.ts:443-467` — and the SessionEnd hooks with reason
    /// `other`, and exits 143. Another exit reached meanwhile defers to it
    /// (`:401-404`), so 143 stands even though the child's main thread calls
    /// `exit_process(7)` once the shutdown is under way. Runs in a child
    /// process, signalled once it reports ready.
    #[test]
    fn sigterm_runs_the_exit_cleanup_and_session_end_and_exits_143_like_official() {
        if let Some(root) = crate::utils::process_env::var(CHILD) {
            child_until_signalled(std::path::Path::new(&root));
        }
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = std::env::temp_dir().join(format!("cometix-sigterm-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let mut child = ChildGuard(Some(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "utils::graceful_shutdown::tests::sigterm_runs_the_exit_cleanup_and_session_end_and_exits_143_like_official",
                    "--nocapture",
                ])
                .env(CHILD, &root)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap(),
        ));
        let process = child.0.as_mut().unwrap();
        let mut stdout = std::io::BufReader::new(process.stdout.take().unwrap());
        let mut line = String::new();
        loop {
            line.clear();
            let read = std::io::BufRead::read_line(&mut stdout, &mut line).unwrap();
            assert_ne!(read, 0, "the child ended before it was ready");
            // libtest may print its `test … ... ` prefix on the same line.
            if line.contains(READY) {
                break;
            }
        }
        // SAFETY: signals the child this test spawned.
        assert_eq!(
            unsafe { libc::kill(process.id() as libc::pid_t, libc::SIGTERM) },
            0
        );
        let output = child.0.take().unwrap().wait_with_output().unwrap();
        let transcript = std::fs::read_to_string(root.join("session.jsonl")).unwrap_or_default();
        let hook_inputs =
            std::fs::read_to_string(root.join("session-end.jsonl")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(
            output.status.code(),
            Some(143),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rows = transcript
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        let message = rows
            .iter()
            .position(|row| row["uuid"] == "queued-before-the-signal")
            .unwrap_or_else(|| panic!("the queued message is drained: {transcript}"));
        // Only the exit cleanup re-appends the metadata after it.
        assert!(
            rows.iter()
                .rposition(|row| row["type"] == "custom-title")
                .is_some_and(|title| title > message),
            "{transcript}"
        );
        let hook_input: serde_json::Value =
            serde_json::from_str(hook_inputs.lines().next().unwrap_or("null")).unwrap();
        assert_eq!(
            (&hook_input["hook_event_name"], &hook_input["reason"]),
            (
                &serde_json::json!("SessionEnd"),
                &serde_json::json!("other")
            )
        );
    }

    /// `renderAndRun`'s `gracefulShutdown(0)` with the default `'other'`
    /// unless the UI's exit asked otherwise, once.
    #[test]
    fn the_render_exit_defaults_to_a_graceful_other_and_is_taken_once() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = super::take_render_exit();
        assert_eq!(
            super::take_render_exit(),
            super::RenderExit::GracefulShutdown("other")
        );
        super::set_render_exit(super::RenderExit::ProcessExit(1));
        assert_eq!(super::take_render_exit(), super::RenderExit::ProcessExit(1));
        assert_eq!(
            super::take_render_exit(),
            super::RenderExit::GracefulShutdown("other")
        );
    }

    const RENDER_EXIT_CHILD: &str = "COMETIX_RENDER_EXIT_CHILD";

    /// Runs `test` alone in a child process with the session of
    /// [`prepare_child_session`] under a fresh root, and returns its output,
    /// its transcript and the SessionEnd hook inputs it recorded.
    fn render_exit_child_output(test: &str) -> (std::process::Output, String, String) {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root =
            std::env::temp_dir().join(format!("cometix-render-exit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let mut child = ChildGuard(Some(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture"])
                .env(RENDER_EXIT_CHILD, &root)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap(),
        ));
        let output = child.0.take().unwrap().wait_with_output().unwrap();
        let transcript = std::fs::read_to_string(root.join("session.jsonl")).unwrap_or_default();
        let hook_inputs =
            std::fs::read_to_string(root.join("session-end.jsonl")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&root);
        (output, transcript, hook_inputs)
    }

    /// The REPL's `handleExit` → `gracefulShutdown(0, 'prompt_input_exit')`
    /// (`exit.tsx:41-42`), reached after the render loop: the cleanup
    /// registry runs (the queued message is drained, the metadata re-appended
    /// after it), the SessionEnd hooks get the reason, and the code is 0.
    #[test]
    fn a_graceful_render_exit_runs_the_cleanup_and_session_end_with_its_reason() {
        if let Some(root) = crate::utils::process_env::var(RENDER_EXIT_CHILD) {
            prepare_child_session(std::path::Path::new(&root));
            super::set_render_exit(super::RenderExit::GracefulShutdown("prompt_input_exit"));
            super::exit_after_render_loop();
        }
        let (output, transcript, hook_inputs) = render_exit_child_output(
            "utils::graceful_shutdown::tests::a_graceful_render_exit_runs_the_cleanup_and_session_end_with_its_reason",
        );

        assert_eq!(
            output.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rows = transcript
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        let message = rows
            .iter()
            .position(|row| row["uuid"] == "queued-before-the-signal")
            .unwrap_or_else(|| panic!("the queued message is drained: {transcript}"));
        assert!(
            rows.iter()
                .rposition(|row| row["type"] == "custom-title")
                .is_some_and(|title| title > message),
            "{transcript}"
        );
        let hook_input: serde_json::Value =
            serde_json::from_str(hook_inputs.lines().next().unwrap_or("null")).unwrap();
        assert_eq!(
            (&hook_input["hook_event_name"], &hook_input["reason"]),
            (
                &serde_json::json!("SessionEnd"),
                &serde_json::json!("prompt_input_exit")
            )
        );
    }

    /// The resume picker's and `exitWithMessage`'s `process.exit(code)`: the
    /// code, and no shutdown — no SessionEnd hooks.
    #[test]
    fn a_process_exit_render_exit_ends_with_its_code_and_no_shutdown() {
        if let Some(root) = crate::utils::process_env::var(RENDER_EXIT_CHILD) {
            prepare_child_session(std::path::Path::new(&root));
            super::set_render_exit(super::RenderExit::ProcessExit(1));
            super::exit_after_render_loop();
        }
        let (output, _, hook_inputs) = render_exit_child_output(
            "utils::graceful_shutdown::tests::a_process_exit_render_exit_ends_with_its_code_and_no_shutdown",
        );

        assert_eq!(
            output.status.code(),
            Some(1),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(hook_inputs, "");
    }

    /// The child: a recorded message, a SessionEnd hook that records its
    /// input, the signal handlers; once the signal's shutdown is under way,
    /// an exit of its own.
    fn child_until_signalled(root: &std::path::Path) -> ! {
        prepare_child_session(root);
        super::setup_graceful_shutdown();
        println!("{READY}");
        while !super::is_shutting_down() {
            std::thread::yield_now();
        }
        crate::utils::cleanup_registry::exit_process(7)
    }

    /// A session under `root` with one queued message and a custom title, a
    /// SessionEnd hook that appends its input to `root/session-end.jsonl`,
    /// and trust accepted. Process-wide: only for a child process.
    fn prepare_child_session(root: &std::path::Path) {
        // The guards stay in force until the child exits.
        std::mem::forget(EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1"));
        std::mem::forget(EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY"));
        // `CLAUDE_CODE_SIMPLE` turns hooks off; a loaded host must not cut
        // the hook short either.
        std::mem::forget(EnvVarGuard::unset("CLAUDE_CODE_SIMPLE"));
        std::mem::forget(EnvVarGuard::set(
            "CLAUDE_CODE_SESSIONEND_HOOKS_TIMEOUT_MS",
            "30000",
        ));
        std::mem::forget(crate::services::hooks::test_support::SessionTrustGuard::accepted());
        crate::bootstrap::state::set_session_persistence_disabled(false);
        crate::bootstrap::state::switch_session("session".to_string(), Some(root.to_path_buf()));
        crate::utils::session_storage::reset_session_file_pointer();
        crate::utils::session_storage::restore_session_metadata(
            &crate::utils::session_storage::SessionMetadataCache {
                session_id: "session".to_string(),
                custom_title: Some("Kept title".to_string()),
                ..Default::default()
            },
        );
        let marker = root.join("session-end.jsonl").display().to_string();
        crate::utils::hooks::hooks_config_snapshot::capture_hooks_config_snapshot(
            &crate::utils::settings::SettingsJson {
                hooks: Some(serde_json::json!({
                    "SessionEnd": [{"hooks": [{"type": "command",
                        "command": format!("cat >> '{marker}'; printf '\\n' >> '{marker}'")}]}]
                })),
                ..Default::default()
            },
            None,
            false,
        );
        crate::utils::session_storage::record_typed_messages_with_team(
            &[crate::types::message::Message::User(
                crate::types::message::UserMessage {
                    uuid: "queued-before-the-signal".to_string(),
                    ..crate::utils::messages::create_user_message("hello".into())
                },
            )],
            None,
            None,
        )
        .unwrap();
    }
}
