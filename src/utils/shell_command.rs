//! Process lifecycle for shell commands.
//!
//! Maps to: CC `utils/ShellCommand.ts:1-464`.

use std::process::{Child, ExitStatus};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::utils::task::task_output::TaskOutput;

const SIGKILL_EXIT: i32 = 137;
const SIGTERM_EXIT: i32 = 143;
const SIZE_WATCHDOG_INTERVAL: Duration = Duration::from_secs(5);

#[cfg(test)]
static TEST_SIZE_WATCHDOG_LIMIT: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
#[cfg(test)]
static TEST_SIZE_WATCHDOG_INTERVAL_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

fn size_watchdog_limit() -> u64 {
    #[cfg(test)]
    {
        let limit = TEST_SIZE_WATCHDOG_LIMIT.load(Ordering::Acquire);
        if limit != 0 {
            return limit;
        }
    }
    crate::utils::task::disk_output::MAX_TASK_OUTPUT_BYTES
}

fn size_watchdog_interval() -> Duration {
    #[cfg(test)]
    {
        let interval_ms = TEST_SIZE_WATCHDOG_INTERVAL_MS.load(Ordering::Acquire);
        if interval_ms != 0 {
            return Duration::from_millis(interval_ms);
        }
    }
    SIZE_WATCHDOG_INTERVAL
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecResult {
    pub stdout: String,
    pub stderr: String,
    /// Child stderr captured in the explicit no-write pipe fallback. Bash file
    /// mode has a single merged fd, so this is `None` there. Keeping the raw
    /// child bytes separate from synthetic timeout/watchdog diagnostics lets
    /// Bash reconstruct model-visible merged output without exposing lifecycle
    /// diagnostics that CC does not include in its merged command output.
    pub(crate) pipe_stderr: Option<String>,
    /// ShellCommand's own notice (`ShellCommand.ts:318-327`: the timeout or
    /// the size watchdog), or empty, captured in the same fallback and set
    /// together with `pipe_stderr`. `stderr` is this notice prepended to the
    /// child's stderr; in file mode the child's stderr is in the output file,
    /// so `stderr` is the notice alone.
    pub(crate) pipe_notice: Option<String>,
    pub code: i32,
    pub interrupted: bool,
    pub background_task_id: Option<String>,
    /// CC `backgroundedByUser?`: only ever `true` (BashTool's Ctrl+B return,
    /// `BashTool.tsx:1414-1421`), so `false` stands for absent.
    pub backgrounded_by_user: bool,
    /// CC `assistantAutoBackgrounded?`: a defined boolean only on BashTool's
    /// `backgroundShellId` returns (`BashTool.tsx:1337-1345`, `:1399-1407`),
    /// `false` unless assistant mode backgrounded the command; absent on
    /// every other result, ShellCommand's own included.
    pub assistant_auto_backgrounded: Option<bool>,
    pub output_file_path: Option<String>,
    pub output_file_size: Option<u64>,
    pub output_task_id: Option<String>,
    pub pre_spawn_error: Option<String>,
}

impl Default for ExecResult {
    fn default() -> Self {
        Self {
            stdout: String::new(),
            stderr: String::new(),
            pipe_stderr: None,
            pipe_notice: None,
            code: 0,
            interrupted: false,
            background_task_id: None,
            backgrounded_by_user: false,
            assistant_auto_backgrounded: None,
            output_file_path: None,
            output_file_size: None,
            output_task_id: None,
            pre_spawn_error: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellCommandStatus {
    Running,
    Backgrounded,
    Completed,
    Killed,
}

struct ResultState {
    value: Option<ExecResult>,
}

struct ShellCommandInner {
    status: Mutex<ShellCommandStatus>,
    background_task_id: Mutex<Option<String>>,
    backgrounded_by_user: AtomicBool,
    kill_requested: AtomicBool,
    forced_exit_code: AtomicI32,
    timeout_callback: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    timeout_callback_fired: AtomicBool,
    /// See [`ShellCommand::claim_task_spawn`].
    task_spawn_claimed: AtomicBool,
    result: Mutex<ResultState>,
    result_ready: Condvar,
    task_output: TaskOutput,
    /// The spawned process, so a kill signals it from whichever thread calls
    /// it, as CC's `#doKill` calls `treeKill` on the spot. `None` for the
    /// static (aborted or failed) commands.
    process: Mutex<Option<SpawnedProcess>>,
    /// CC `#boundAbortHandler`, removed by `#cleanupListeners`.
    abort_listener: Mutex<Option<crate::tool::AbortListener>>,
    /// Signals sent by [`signal_process_tree`].
    #[cfg(test)]
    kill_signals_sent: std::sync::atomic::AtomicUsize,
    /// Rounds the monitor has completed, for a test that must know the
    /// monitor has looked at the command again since some point.
    #[cfg(test)]
    monitor_rounds: Mutex<u64>,
    #[cfg(test)]
    monitor_round_done: Condvar,
}

struct SpawnedProcess {
    pid: u32,
    /// Set once the monitor has collected the exit status: the pid may then
    /// belong to another process, so nothing signals it any more.
    reaped: bool,
}

/// Cloneable equivalent of CC's Promise-backed `ShellCommand` object.
#[derive(Clone)]
pub struct ShellCommand {
    inner: Arc<ShellCommandInner>,
}

impl std::fmt::Debug for ShellCommand {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ShellCommand")
            .field("status", &self.status())
            .field("task_id", &self.task_output().task_id())
            .finish()
    }
}

impl PartialEq for ShellCommand {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl Eq for ShellCommand {}

impl ShellCommand {
    pub fn status(&self) -> ShellCommandStatus {
        self.inner
            .status
            .lock()
            .map(|status| *status)
            .unwrap_or(ShellCommandStatus::Killed)
    }

    pub fn task_output(&self) -> &TaskOutput {
        &self.inner.task_output
    }

    /// Maps to CC `onTimeout(callback)` registration.
    pub fn on_timeout(&self, callback: impl Fn() + Send + Sync + 'static) {
        if let Ok(mut slot) = self.inner.timeout_callback.lock() {
            *slot = Some(Arc::new(callback));
        }
    }

    /// Maps to CC `background(backgroundTaskId)`.
    pub fn background(&self, task_id: &str) -> bool {
        let Ok(mut status) = self.inner.status.lock() else {
            return false;
        };
        if *status != ShellCommandStatus::Running {
            return false;
        }
        if let Ok(mut background_id) = self.inner.background_task_id.lock() {
            *background_id = Some(task_id.to_string());
        }
        *status = ShellCommandStatus::Backgrounded;
        drop(status);
        // CC `#cleanupListeners()` (`ShellCommand.ts:353`): the turn's abort
        // no longer kills a backgrounded command.
        remove_abort_listener(&self.inner);
        if !self.inner.task_output.stdout_to_file() {
            self.inner.task_output.spill_to_disk();
        }
        true
    }

    /// Rust-only: whether this call is the first to spawn a background task
    /// for this command. CC runs the explicit `run_in_background` spawn and
    /// the auto-background spawn on one thread; the explicit one runs
    /// synchronously first and its `background()` clears the timeout
    /// (`ShellCommand.ts:349-353`), so a command is spawned at most once.
    /// Here the timeout callback runs on the monitor thread and can race the
    /// tool thread's spawn, so `spawnShellTask` claims the command first.
    pub fn claim_task_spawn(&self) -> bool {
        !self.inner.task_spawn_claimed.swap(true, Ordering::AcqRel)
    }

    pub fn mark_backgrounded_by_user(&self) {
        self.inner
            .backgrounded_by_user
            .store(true, Ordering::Release);
    }

    pub fn was_backgrounded_by_user(&self) -> bool {
        self.inner.backgrounded_by_user.load(Ordering::Acquire)
    }

    /// Maps to CC `kill()` → `#doKill()` (`ShellCommand.ts:337-347`): marks
    /// the command killed, settles it as SIGKILL, and signals it — before
    /// returning, where CC's tree-kill signals later (see
    /// [`signal_process_tree`]). The monitor thread collects the exit and the
    /// result.
    pub fn kill(&self) {
        if let Ok(mut status) = self.inner.status.lock() {
            *status = ShellCommandStatus::Killed;
        }
        self.inner
            .forced_exit_code
            .store(SIGKILL_EXIT, Ordering::Release);
        self.inner.kill_requested.store(true, Ordering::Release);
        signal_process_tree(&self.inner);
    }

    /// Wait for the official result promise without consuming it.
    pub fn wait_result(&self) -> ExecResult {
        let mut state = self
            .inner
            .result
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while state.value.is_none() {
            state = self
                .inner
                .result_ready
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        state.value.clone().unwrap_or_default()
    }

    pub fn wait_result_timeout(&self, timeout: Duration) -> Option<ExecResult> {
        let state = self
            .inner
            .result
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.value.is_some() {
            return state.value.clone();
        }
        let (state, _) = self
            .inner
            .result_ready
            .wait_timeout(state, timeout)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.value.clone()
    }

    /// Maps to CC `cleanup()`. Reader threads own no callback references after
    /// EOF; TaskOutput clears only in-memory pipe buffers here.
    pub fn cleanup(&self) {
        self.inner.task_output.clear();
        if let Ok(mut callback) = self.inner.timeout_callback.lock() {
            *callback = None;
        }
        remove_abort_listener(&self.inner);
    }
}

/// Maps to CC `wrapSpawn(...)`.
pub type ResultFinalizer = Box<dyn FnOnce(&mut ExecResult) + Send + 'static>;

pub fn wrap_spawn(
    mut child: Child,
    abort_signal: crate::tool::AbortController,
    timeout: Duration,
    task_output: TaskOutput,
    should_auto_background: bool,
    result_finalizer: Option<ResultFinalizer>,
) -> ShellCommand {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let active_readers = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    if let Some(stdout) = stdout {
        active_readers.fetch_add(1, Ordering::Relaxed);
        let output = task_output.clone();
        let readers = Arc::clone(&active_readers);
        std::thread::spawn(move || {
            drain_pipe(stdout, |chunk| output.write_stdout(chunk));
            readers.fetch_sub(1, Ordering::Release);
        });
    }
    if let Some(stderr) = stderr {
        active_readers.fetch_add(1, Ordering::Relaxed);
        let output = task_output.clone();
        let readers = Arc::clone(&active_readers);
        std::thread::spawn(move || {
            drain_pipe(stderr, |chunk| output.write_stderr(chunk));
            readers.fetch_sub(1, Ordering::Release);
        });
    }

    let inner = Arc::new(ShellCommandInner {
        status: Mutex::new(ShellCommandStatus::Running),
        background_task_id: Mutex::new(None),
        backgrounded_by_user: AtomicBool::new(false),
        kill_requested: AtomicBool::new(false),
        forced_exit_code: AtomicI32::new(0),
        timeout_callback: Mutex::new(None),
        timeout_callback_fired: AtomicBool::new(false),
        task_spawn_claimed: AtomicBool::new(false),
        result: Mutex::new(ResultState { value: None }),
        result_ready: Condvar::new(),
        task_output,
        process: Mutex::new(Some(SpawnedProcess {
            pid: child.id(),
            reaped: false,
        })),
        abort_listener: Mutex::new(None),
        #[cfg(test)]
        kill_signals_sent: std::sync::atomic::AtomicUsize::new(0),
        #[cfg(test)]
        monitor_rounds: Mutex::new(0),
        #[cfg(test)]
        monitor_round_done: Condvar::new(),
    });
    let command = ShellCommand {
        inner: Arc::clone(&inner),
    };

    // Maps to: CC `#createResultPromise` registering `#abortHandler` on the
    // abort signal (`ShellCommand.ts:264-267`), and the handler (`:186-193`):
    // an `'interrupt'` abort (a new message submitted) leaves the command
    // for the caller to background; any other abort kills it. The listener
    // runs inside the `abort()` of whichever ancestor controller aborts, so
    // the process group has its signal before that call returns.
    let listener = {
        let weak = Arc::downgrade(&inner);
        abort_signal.add_abort_listener(move |reason| {
            if reason == "interrupt" {
                return;
            }
            if let Some(inner) = weak.upgrade() {
                kill_running(&inner);
            }
        })
    };
    *inner
        .abort_listener
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(listener);
    // Deliberate deviation: CC checks the signal well before this point
    // (`Shell.ts:240-242`) and awaits several times before `wrapSpawn` (`:339`);
    // an abort in between lands on a signal that has already aborted, which
    // never runs the listener, so CC leaves that command running until its
    // timeout. Killing it here instead closes that window (Rust also has
    // other threads to abort in it).
    if abort_signal.is_aborted() && abort_signal.reason().as_deref() != Some("interrupt") {
        kill_running(&inner);
    }

    std::thread::spawn(move || {
        monitor_child(
            &mut child,
            &inner,
            timeout,
            should_auto_background,
            &active_readers,
            result_finalizer,
        );
    });
    command
}

fn drain_pipe(mut pipe: impl std::io::Read, mut on_chunk: impl FnMut(&[u8])) {
    let mut buffer = [0u8; 8192];
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(read) => on_chunk(&buffer[..read]),
        }
    }
}

/// Counts one monitor round (its exit counts as one too) and wakes a test
/// waiting for rounds.
#[cfg(test)]
fn count_monitor_round(inner: &ShellCommandInner) {
    *inner
        .monitor_rounds
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
    inner.monitor_round_done.notify_all();
}

fn monitor_child(
    child: &mut Child,
    inner: &Arc<ShellCommandInner>,
    timeout: Duration,
    should_auto_background: bool,
    active_readers: &std::sync::atomic::AtomicUsize,
    result_finalizer: Option<ResultFinalizer>,
) {
    let started = Instant::now();
    let mut last_size_watch = started;
    let mut killed_for_size = false;
    let status = loop {
        match try_reap(child, inner) {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(_) => break synthetic_exit_status(1),
        }

        let state = inner
            .status
            .lock()
            .map(|status| *status)
            .unwrap_or(ShellCommandStatus::Killed);
        if inner.kill_requested.load(Ordering::Acquire) {
            mark_status_killed(inner);
            terminate_process_tree(child);
            break wait_reaped(child, inner, SIGKILL_EXIT);
        }
        if state == ShellCommandStatus::Backgrounded && inner.task_output.stdout_to_file() {
            if last_size_watch.elapsed() >= size_watchdog_interval() {
                last_size_watch = Instant::now();
                if std::fs::metadata(inner.task_output.path())
                    .is_ok_and(|metadata| metadata.len() > size_watchdog_limit())
                {
                    killed_for_size = true;
                    inner
                        .forced_exit_code
                        .store(SIGKILL_EXIT, Ordering::Release);
                    mark_status_killed(inner);
                    terminate_process_tree(child);
                    break wait_reaped(child, inner, SIGKILL_EXIT);
                }
            }
        } else if state == ShellCommandStatus::Running {
            if started.elapsed() >= timeout {
                if should_auto_background {
                    let callback = inner
                        .timeout_callback
                        .lock()
                        .ok()
                        .and_then(|callback| callback.clone());
                    if let Some(callback) = callback {
                        if !inner.timeout_callback_fired.swap(true, Ordering::AcqRel) {
                            callback();
                        }
                    } else {
                        inner
                            .forced_exit_code
                            .store(SIGTERM_EXIT, Ordering::Release);
                        mark_status_killed(inner);
                        terminate_process_tree(child);
                        break wait_reaped(child, inner, SIGTERM_EXIT);
                    }
                } else {
                    inner
                        .forced_exit_code
                        .store(SIGTERM_EXIT, Ordering::Release);
                    mark_status_killed(inner);
                    terminate_process_tree(child);
                    break wait_reaped(child, inner, SIGTERM_EXIT);
                }
            }
        }
        #[cfg(test)]
        count_monitor_round(inner);
        std::thread::sleep(Duration::from_millis(10));
    };
    // The monitor is done looking: a test waiting for more rounds wakes.
    #[cfg(test)]
    count_monitor_round(inner);

    // Maps to: CC `#handleExit` (`ShellCommand.ts:290-295`), which runs on
    // the exit event before any output is read: `#cleanupListeners()`, then
    // a running or backgrounded command is completed. So an abort after the
    // exit kills nothing, and a `background()` racing the exit fails rather
    // than recording a background id the result would not carry (the cwd
    // finalizer would then still update the cwd for a command the caller
    // treats as backgrounded). `background()` sets the id under the same
    // status lock, so the id read after this is final.
    remove_abort_listener(inner);
    if let Ok(mut status) = inner.status.lock() {
        if matches!(
            *status,
            ShellCommandStatus::Running | ShellCommandStatus::Backgrounded
        ) {
            *status = ShellCommandStatus::Completed;
        }
    }

    // Pipe mode waits briefly for final buffered chunks but never waits for a
    // grandchild that inherited the descriptors, matching CC's `exit` event.
    let drain_deadline = Instant::now() + Duration::from_millis(200);
    while active_readers.load(Ordering::Acquire) > 0 && Instant::now() < drain_deadline {
        std::thread::sleep(Duration::from_millis(5));
    }

    finish_result(inner, status, killed_for_size, timeout, result_finalizer);
}

fn mark_status_killed(inner: &ShellCommandInner) {
    if let Ok(mut status) = inner.status.lock() {
        *status = ShellCommandStatus::Killed;
    }
}

/// `try_wait` under the process lock, so [`signal_process_tree`] never
/// signals a pid this collected.
fn try_reap(child: &mut Child, inner: &ShellCommandInner) -> std::io::Result<Option<ExitStatus>> {
    let mut process = inner
        .process
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let polled = child.try_wait();
    if !matches!(polled, Ok(None)) {
        if let Some(process) = process.as_mut() {
            process.reaped = true;
        }
    }
    polled
}

/// The exit after a kill; `fallback` stands in when it cannot be read.
fn wait_reaped(child: &mut Child, inner: &ShellCommandInner, fallback: i32) -> ExitStatus {
    loop {
        match try_reap(child, inner) {
            Ok(Some(status)) => return status,
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(_) => return synthetic_exit_status(fallback),
        }
    }
}

/// Maps to: CC `#doKill`'s `treeKill(pid, 'SIGKILL')` (`ShellCommand.ts:
/// 337-343`), from the calling thread.
///
/// Deliberate deviation in timing: tree-kill first walks the PPID tree with
/// `pgrep -P` / `ps --ppid` child processes and signals only once they report
/// back, so CC's kill lands some event-loop turns later; this signals before
/// returning, so exit cleanup has signalled every shell when it ends.
///
/// Unix signals the process group the shell leads (`detached` providers) and
/// the shell itself, as [`terminate_process_tree`] does — the group, not
/// tree-kill's PPID tree: a descendant that left the group with `setsid`
/// survives, one reparented but still in it does not, and a non-detached
/// shell (PowerShell) loses only itself. Windows starts `taskkill` without
/// waiting for it, as tree-kill's `exec` does.
fn signal_process_tree(inner: &ShellCommandInner) {
    let process = inner
        .process
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(process) = process.as_ref().filter(|process| !process.reaped) else {
        return;
    };
    #[cfg(unix)]
    unsafe {
        libc::kill(-(process.pid as i32), libc::SIGKILL);
        libc::kill(process.pid as i32, libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        let mut command = std::process::Command::new("taskkill");
        crate::utils::subprocess_env::apply_process_env_std(&mut command);
        let _ = command
            .args(["/PID", &process.pid.to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
    #[cfg(test)]
    inner.kill_signals_sent.fetch_add(1, Ordering::SeqCst);
}

/// The kill of CC's `#abortHandler` (`ShellCommand.ts:186-193`). CC's
/// `background()` and `#handleExit` remove that handler on the spot
/// (`:353`, `:291`), so it only ever kills a running command; here the
/// abort may run on another thread at that very moment, so the check and the
/// switch to killed share the status lock that `background()` and the exit
/// take.
fn kill_running(inner: &ShellCommandInner) {
    {
        let mut status = inner
            .status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *status != ShellCommandStatus::Running {
            return;
        }
        *status = ShellCommandStatus::Killed;
    }
    inner
        .forced_exit_code
        .store(SIGKILL_EXIT, Ordering::Release);
    inner.kill_requested.store(true, Ordering::Release);
    signal_process_tree(inner);
}

/// Maps to: CC `#cleanupListeners()`'s `removeEventListener('abort', …)`.
fn remove_abort_listener(inner: &ShellCommandInner) {
    let listener = inner
        .abort_listener
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    drop(listener);
}

fn finish_result(
    inner: &Arc<ShellCommandInner>,
    exit_status: ExitStatus,
    killed_for_size: bool,
    timeout: Duration,
    result_finalizer: Option<ResultFinalizer>,
) {
    let forced = inner.forced_exit_code.load(Ordering::Acquire);
    let code = if forced != 0 {
        forced
    } else {
        process_exit_code(exit_status)
    };
    let child_stderr = inner.task_output.get_stderr();
    // `ShellCommand.ts:318-327`: the notice `prependStderr` puts ahead of the
    // stderr. The duration is `formatDuration(this.#timeout)`
    // (`utils/format.ts:34-95`).
    let notice = if killed_for_size {
        Some(format!(
            "Background command killed: output file exceeded {}",
            crate::utils::task::disk_output::MAX_TASK_OUTPUT_BYTES_DISPLAY
        ))
    } else if code == SIGTERM_EXIT {
        Some(format!(
            "Command timed out after {}",
            crate::utils::format::format_duration(
                u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                None,
            )
        ))
    } else {
        None
    };
    let stderr = match notice.as_deref() {
        Some(notice) => prepend_stderr(notice, &child_stderr),
        None => child_stderr.clone(),
    };
    let (pipe_stderr, pipe_notice) = if inner.task_output.stdout_to_file() {
        (None, None)
    } else {
        (Some(child_stderr), Some(notice.unwrap_or_default()))
    };
    let background_task_id = inner
        .background_task_id
        .lock()
        .map(|id| id.clone())
        .unwrap_or_default();
    let stdout = inner.task_output.get_stdout();
    let mut result = ExecResult {
        stdout,
        stderr,
        pipe_stderr,
        pipe_notice,
        code,
        interrupted: code == SIGKILL_EXIT,
        // `#handleExit`'s result (`ShellCommand.ts:298-304`) carries neither
        // handoff cause; BashTool's own returns set them.
        background_task_id: background_task_id.clone(),
        ..Default::default()
    };

    if inner.task_output.stdout_to_file() && background_task_id.is_none() {
        if inner.task_output.output_file_redundant() {
            inner.task_output.delete_output_file();
        } else {
            result.output_file_path = Some(inner.task_output.path().display().to_string());
            result.output_file_size = Some(inner.task_output.output_file_size());
            result.output_task_id = Some(inner.task_output.task_id().to_string());
        }
    }
    if let Some(finalize) = result_finalizer {
        finalize(&mut result);
    }

    if let Ok(mut state) = inner.result.lock() {
        state.value = Some(result);
        inner.result_ready.notify_all();
    }
}

#[cfg(unix)]
fn process_exit_code(status: ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt as _;
    status.code().unwrap_or_else(|| {
        (status.signal() == Some(libc::SIGTERM))
            .then_some(144)
            .unwrap_or(1)
    })
}

#[cfg(windows)]
fn process_exit_code(status: ExitStatus) -> i32 {
    status.code().unwrap_or(1)
}

fn prepend_stderr(prefix: &str, stderr: &str) -> String {
    if stderr.is_empty() {
        prefix.to_string()
    } else {
        format!("{prefix} {stderr}")
    }
}

fn terminate_process_tree(child: &mut Child) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        let mut command = std::process::Command::new("taskkill");
        // tree-kill `exec('taskkill ...')` inherits process.env; the carrier is its counterpart.
        crate::utils::subprocess_env::apply_process_env_std(&mut command);
        // Captured by tree-kill's `exec`; `mcp serve` speaks on stdout.
        let _ = command
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    let _ = child.kill();
}

#[cfg(unix)]
fn synthetic_exit_status(code: i32) -> ExitStatus {
    use std::os::unix::process::ExitStatusExt;
    ExitStatus::from_raw(code << 8)
}

#[cfg(windows)]
fn synthetic_exit_status(code: i32) -> ExitStatus {
    use std::os::windows::process::ExitStatusExt;
    ExitStatus::from_raw(code as u32)
}

fn static_command(status: ShellCommandStatus, result: ExecResult) -> ShellCommand {
    let task_output = TaskOutput::new(
        crate::task::generate_task_id(crate::task::TaskType::LocalBash),
        false,
    );
    let inner = Arc::new(ShellCommandInner {
        status: Mutex::new(status),
        background_task_id: Mutex::new(result.background_task_id.clone()),
        backgrounded_by_user: AtomicBool::new(result.backgrounded_by_user),
        kill_requested: AtomicBool::new(false),
        forced_exit_code: AtomicI32::new(result.code),
        timeout_callback: Mutex::new(None),
        timeout_callback_fired: AtomicBool::new(false),
        task_spawn_claimed: AtomicBool::new(false),
        result: Mutex::new(ResultState {
            value: Some(result),
        }),
        result_ready: Condvar::new(),
        task_output,
        process: Mutex::new(None),
        abort_listener: Mutex::new(None),
        #[cfg(test)]
        kill_signals_sent: std::sync::atomic::AtomicUsize::new(0),
        #[cfg(test)]
        monitor_rounds: Mutex::new(0),
        #[cfg(test)]
        monitor_round_done: Condvar::new(),
    });
    ShellCommand { inner }
}

/// Maps to CC `createAbortedCommand(backgroundTaskId, opts)`.
pub fn create_aborted_command(
    background_task_id: Option<String>,
    stderr: Option<String>,
    code: Option<i32>,
) -> ShellCommand {
    static_command(
        ShellCommandStatus::Killed,
        ExecResult {
            code: code.unwrap_or(145),
            stderr: stderr.unwrap_or_else(|| "Command aborted before execution".to_string()),
            interrupted: true,
            background_task_id,
            ..Default::default()
        },
    )
}

/// Maps to CC `createFailedCommand(preSpawnError)`.
pub fn create_failed_command(error: impl Into<String>) -> ShellCommand {
    let error = error.into();
    static_command(
        ShellCommandStatus::Completed,
        ExecResult {
            code: 1,
            stderr: error.clone(),
            pre_spawn_error: Some(error),
            ..Default::default()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::TEST_ENV_LOCK;
    use std::process::{Command, Stdio};

    fn spawned(script: &str, timeout: Duration, auto_background: bool) -> ShellCommand {
        let task_id = crate::task::generate_task_id(crate::task::TaskType::LocalBash);
        let output = TaskOutput::new(&task_id, false);
        let mut command = Command::new("bash");
        command
            .args(["-lc", script])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        wrap_spawn(
            command.spawn().unwrap(),
            crate::tool::AbortController::default(),
            timeout,
            output,
            auto_background,
            None,
        )
    }

    #[test]
    fn pipe_drain_preserves_partial_no_newline_output() {
        let command = spawned(
            "printf partial; printf err >&2",
            Duration::from_secs(2),
            false,
        );
        let result = command.wait_result();
        assert_eq!(result.stdout, "partial");
        assert_eq!(result.stderr, "err");
        assert_eq!(
            (result.pipe_stderr, result.pipe_notice),
            (Some("err".to_string()), Some(String::new()))
        );
        assert_eq!(result.code, 0);
    }

    /// CC `ShellCommand.ts:323-327`: the notice names the timeout through
    /// `formatDuration` (`utils/format.ts:34-95`), which floors anything
    /// under a minute to whole seconds: 50ms is `0s`.
    #[test]
    fn timeout_kills_process_tree_and_reports_official_code() {
        let command = spawned("sleep 30 & wait", Duration::from_millis(50), false);
        let result = command.wait_result();
        assert_eq!(
            (
                result.code,
                command.status(),
                result.stderr,
                result.pipe_notice
            ),
            (
                SIGTERM_EXIT,
                ShellCommandStatus::Killed,
                "Command timed out after 0s".to_string(),
                Some("Command timed out after 0s".to_string())
            )
        );
    }

    /// CC `ShellCommand.ts:323-327` keys the notice on the exit code, not on
    /// the timer: a child that exits 143 itself gets it too, ahead of its own
    /// stderr (`prependStderr`). Two minutes is `2m 0s`. The pipe fallback
    /// also exposes the two parts.
    #[test]
    fn sigterm_exit_code_matches_official_timeout_notice() {
        let result =
            spawned("printf err >&2; exit 143", Duration::from_secs(120), false).wait_result();
        assert_eq!(
            (
                result.code,
                result.stderr,
                result.pipe_stderr,
                result.pipe_notice
            ),
            (
                SIGTERM_EXIT,
                "Command timed out after 2m 0s err".to_string(),
                Some("err".to_string()),
                Some("Command timed out after 2m 0s".to_string())
            )
        );
    }

    /// A FIFO under a fresh directory, held open by the test: read and write,
    /// so the open waits for no peer, and close-on-exec, so the shells do not
    /// inherit it. A command reading it waits for a line the test writes; once
    /// it has the FIFO open, however the test process ends the handle closes
    /// and the read sees end of file (the shells have their own process
    /// groups, which the harness does not kill). A test that ended before the
    /// shell reached its open would leave the open waiting for a writer, so
    /// the commands are wrapped in [`KillOnDrop`] for the panic path.
    #[cfg(unix)]
    fn held_fifo(label: &str) -> (std::path::PathBuf, std::fs::File) {
        use std::os::unix::fs::OpenOptionsExt as _;
        let dir =
            std::env::temp_dir().join(format!("cometix-{label}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("release");
        let fifo = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let holder = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path)
            .unwrap();
        (path, holder)
    }

    /// The command outlives the 20 ms timeout whatever the load: it waits for
    /// a line the test writes only once the monitor has looked at the
    /// backgrounded command twice more, past the expired timeout. A monitor
    /// that still acted on that timeout would have killed it by then (its
    /// exit counts as a round, so the test goes on and sees the kill).
    #[cfg(unix)]
    #[test]
    fn background_disables_foreground_timeout() {
        use std::io::Write as _;
        let (fifo, mut holder) = held_fifo("shell-background");
        let command = KillOnDrop(spawned(
            &format!("read -r _ < '{}'; printf done", fifo.display()),
            Duration::from_millis(20),
            true,
        ));
        let background = command.clone();
        let (backgrounded_at, backgrounded) = std::sync::mpsc::channel();
        command.on_timeout(move || {
            assert!(background.background("task-background"));
            let round = *background.inner.monitor_rounds.lock().unwrap();
            let _ = backgrounded_at.send(round);
        });
        eprintln!("shell command: waiting for the timeout to background the command");
        let round = backgrounded.recv().expect("the timeout callback ran");
        eprintln!("shell command: waiting for two monitor rounds past the backgrounding");
        {
            let mut rounds = command.inner.monitor_rounds.lock().unwrap();
            while *rounds < round + 2 {
                rounds = command.inner.monitor_round_done.wait(rounds).unwrap();
            }
        }
        holder.write_all(b"\n").unwrap();
        eprintln!("shell command: waiting for the backgrounded command to finish");
        let result = command.wait_result();
        let _ = std::fs::remove_dir_all(fifo.parent().unwrap());
        assert_eq!(result.code, 0);
        assert_eq!(
            result.background_task_id.as_deref(),
            Some("task-background")
        );
        assert_eq!(command.status(), ShellCommandStatus::Completed);
    }

    /// The command is still running when the interrupt comes: it waits for the
    /// line the test writes only after the abort. The command has no timeout
    /// of its own, so nothing but the abort could end it early. The abort's
    /// handler runs inside the abort, so right after it nothing may have been
    /// requested or signalled.
    #[cfg(unix)]
    #[test]
    fn interrupt_abort_does_not_kill_foreground_shell() {
        use std::io::Write as _;
        let (fifo, mut holder) = held_fifo("shell-interrupt");
        let abort = crate::tool::AbortController::default();
        let task_id = crate::task::generate_task_id(crate::task::TaskType::LocalBash);
        let output = TaskOutput::new(&task_id, false);
        let mut process = Command::new("bash");
        process
            .args([
                "-lc",
                &format!("read -r _ < '{}'; printf survived", fifo.display()),
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        {
            use std::os::unix::process::CommandExt;
            process.process_group(0);
        }
        let command = KillOnDrop(wrap_spawn(
            process.spawn().unwrap(),
            abort.clone(),
            Duration::MAX,
            output,
            false,
            None,
        ));
        abort.abort_with_reason("interrupt");
        assert!(!command.inner.kill_requested.load(Ordering::Acquire));
        assert_eq!(command.inner.kill_signals_sent.load(Ordering::SeqCst), 0);
        assert_eq!(command.status(), ShellCommandStatus::Running);
        holder.write_all(b"\n").unwrap();
        eprintln!("shell command: waiting for the interrupted command to finish");
        let result = command.wait_result();
        let _ = std::fs::remove_dir_all(fifo.parent().unwrap());
        assert_eq!(result.code, 0);
        assert_eq!(result.stdout, "survived");
    }

    /// A command the test kills if it is still live when the test ends, so a
    /// failing assertion does not leave its shell group running.
    struct KillOnDrop(ShellCommand);

    impl std::ops::Deref for KillOnDrop {
        type Target = ShellCommand;
        fn deref(&self) -> &ShellCommand {
            &self.0
        }
    }

    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            if matches!(
                self.0.status(),
                ShellCommandStatus::Running | ShellCommandStatus::Backgrounded
            ) {
                self.0.kill();
            }
        }
    }

    fn spawned_under(script: &str, abort: crate::tool::AbortController) -> KillOnDrop {
        let task_id = crate::task::generate_task_id(crate::task::TaskType::LocalBash);
        let output = TaskOutput::new(&task_id, false);
        let mut process = Command::new("bash");
        process
            .args(["-lc", script])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            process.process_group(0);
        }
        KillOnDrop(wrap_spawn(
            process.spawn().unwrap(),
            abort,
            Duration::from_secs(60),
            output,
            false,
            None,
        ))
    }

    /// CC `#abortHandler` runs inside the abort that reaches the signal
    /// through `createChildAbortController`, and `#doKill` calls `treeKill`
    /// there: an agent's abort two levels up has signalled the shell when it
    /// returns. Exit cleanup relies on this — the process ends right after
    /// the cleanup functions return.
    #[test]
    fn an_ancestor_abort_has_signalled_the_shell_when_it_returns() {
        let agent = crate::tool::AbortController::default();
        let turn = crate::tool::AbortController::child_of(agent.clone());
        let tool_call = crate::tool::AbortController::child_of(turn);
        let command = spawned_under("sleep 30", tool_call);

        agent.abort();
        assert!(command.inner.kill_signals_sent.load(Ordering::SeqCst) >= 1);
        assert_eq!(command.status(), ShellCommandStatus::Killed);

        let result = command.wait_result();
        assert_eq!(result.code, SIGKILL_EXIT);
        assert!(result.interrupted);
    }

    /// CC `kill()` → `#doKill()` signals before returning; a task's exit
    /// cleanup (`killTask`) is this call.
    #[test]
    fn kill_has_signalled_the_shell_when_it_returns() {
        let command = spawned_under("sleep 30", crate::tool::AbortController::default());

        command.kill();
        assert!(command.inner.kill_signals_sent.load(Ordering::SeqCst) >= 1);

        assert_eq!(command.wait_result().code, SIGKILL_EXIT);
    }

    /// CC `background()` runs `#cleanupListeners()`: the turn's abort no
    /// longer reaches a backgrounded command.
    #[test]
    fn a_backgrounded_command_outlives_the_turn_abort() {
        let abort = crate::tool::AbortController::default();
        let command = spawned_under("sleep 30", abort.clone());

        assert!(command.background("task-1"));
        abort.abort();
        assert_eq!(command.inner.kill_signals_sent.load(Ordering::SeqCst), 0);
        assert_eq!(command.status(), ShellCommandStatus::Backgrounded);

        command.kill();
        assert_eq!(command.wait_result().code, SIGKILL_EXIT);
    }

    /// CC `#handleExit` runs `#cleanupListeners()` first: a later abort of the
    /// turn does nothing to a settled command.
    #[test]
    fn a_settled_command_does_not_hear_a_later_abort() {
        let abort = crate::tool::AbortController::default();
        let command = spawned_under("true", abort.clone());
        assert_eq!(command.wait_result().code, 0);

        abort.abort();
        assert_eq!(command.status(), ShellCommandStatus::Completed);
        assert_eq!(command.inner.kill_signals_sent.load(Ordering::SeqCst), 0);
    }

    /// Once the monitor has collected the exit the pid may name another
    /// process: a later kill must not signal it.
    #[test]
    fn a_kill_after_the_exit_was_collected_signals_nothing() {
        let command = spawned_under("true", crate::tool::AbortController::default());
        assert_eq!(command.wait_result().code, 0);

        command.kill();
        assert_eq!(command.inner.kill_signals_sent.load(Ordering::SeqCst), 0);
    }

    /// An abort that came before the listener existed still kills the
    /// command; an interrupt still does not.
    #[test]
    fn a_signal_aborted_before_the_spawn_settles_as_the_abort_says() {
        let aborted = crate::tool::AbortController::default();
        aborted.abort();
        let killed = spawned_under("sleep 30", aborted);
        assert!(killed.inner.kill_signals_sent.load(Ordering::SeqCst) >= 1);
        assert_eq!(killed.wait_result().code, SIGKILL_EXIT);

        let interrupted = crate::tool::AbortController::default();
        interrupted.abort_with_reason("interrupt");
        let survived = spawned_under("printf survived", interrupted);
        let result = survived.wait_result();
        assert_eq!((result.code, result.stdout.as_str()), (0, "survived"));
        assert_eq!(survived.inner.kill_signals_sent.load(Ordering::SeqCst), 0);
    }

    /// The abort kill only takes a running command: an abort racing
    /// `background()` on another thread loses once the command is
    /// backgrounded, as it would in CC where `background()` has already
    /// removed the listener.
    #[test]
    fn the_abort_kill_leaves_a_backgrounded_command_alone() {
        let command = spawned_under("sleep 30", crate::tool::AbortController::default());
        assert!(command.background("task-1"));

        kill_running(&command.inner);
        assert_eq!(command.status(), ShellCommandStatus::Backgrounded);
        assert_eq!(command.inner.kill_signals_sent.load(Ordering::SeqCst), 0);
    }

    #[cfg(unix)]
    #[test]
    fn low_threshold_background_watchdog_kills_and_retains_output_artifact() {
        struct OverrideGuard(std::path::PathBuf);
        impl Drop for OverrideGuard {
            fn drop(&mut self) {
                TEST_SIZE_WATCHDOG_LIMIT.store(0, Ordering::Release);
                TEST_SIZE_WATCHDOG_INTERVAL_MS.store(0, Ordering::Release);
                crate::utils::task::disk_output::reset_task_output_dir_for_test();
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let _lock = TEST_ENV_LOCK.lock().unwrap();
        // The task output directory (`getProjectTempDir()`) lives under a
        // scratch `CLAUDE_CODE_TMPDIR`, removed afterwards.
        let tmp = std::env::temp_dir().join(format!(
            "cometix-shell-command-watchdog-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let _tmp = crate::utils::test_env::EnvVarGuard::set("CLAUDE_CODE_TMPDIR", &tmp);
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        TEST_SIZE_WATCHDOG_LIMIT.store(1_024, Ordering::Release);
        TEST_SIZE_WATCHDOG_INTERVAL_MS.store(10, Ordering::Release);
        let _override = OverrideGuard(tmp);

        let task_id = crate::task::generate_task_id(crate::task::TaskType::LocalBash);
        let output = TaskOutput::new(&task_id, true);
        let output_path = output.path().to_path_buf();
        crate::utils::task::disk_output::init_task_output(&task_id).unwrap();
        let output_file = std::fs::OpenOptions::new()
            .append(true)
            .open(&output_path)
            .unwrap();
        // After its output the command waits on a FIFO the test never writes:
        // only the watchdog's kill ends it, and a missing kill leaves the test
        // to the harness timeout.
        let (fifo, _holder) = held_fifo("shell-watchdog");
        let mut process = Command::new("bash");
        process
            .args([
                "-lc",
                &format!("head -c 8192 /dev/zero; read -r _ < '{}'", fifo.display()),
            ])
            .stdout(Stdio::from(output_file.try_clone().unwrap()))
            .stderr(Stdio::from(output_file));
        {
            use std::os::unix::process::CommandExt;
            process.process_group(0);
        }
        let command = KillOnDrop(wrap_spawn(
            process.spawn().unwrap(),
            crate::tool::AbortController::default(),
            Duration::from_secs(5),
            output,
            false,
            None,
        ));
        assert!(command.background("watchdog-task"));
        eprintln!("shell command: waiting for the size watchdog's kill");
        let result = command.wait_result();
        let _ = std::fs::remove_dir_all(fifo.parent().unwrap());
        assert_eq!(result.code, SIGKILL_EXIT);
        assert!(
            result
                .stderr
                .contains("Background command killed: output file exceeded 5GB")
        );
        assert!(std::fs::metadata(&output_path).is_ok_and(|metadata| metadata.len() >= 8_192));
        let _ = std::fs::remove_file(output_path);
    }

    #[test]
    fn pipe_mode_does_not_wait_for_grandchild_inherited_descriptors() {
        // The grandchild keeps the inherited stdout open while it blocks
        // reading a pipe whose write end only this test holds, and the test
        // closes it only after the result is in hand. An implementation that
        // waited on the grandchild would never resolve, and the harness
        // timeout fails the test; `Duration::MAX` keeps the command's own
        // timeout out of the verdict. If the test dies first, the write end
        // closes with it and the grandchild reads EOF and exits.
        //
        // A non-interactive shell points a background job's stdin at
        // /dev/null, so the pipe is handed over on fd 3 first.
        let task_id = crate::task::generate_task_id(crate::task::TaskType::LocalBash);
        let output = TaskOutput::new(&task_id, false);
        let mut command = Command::new("bash");
        command
            .args([
                "-lc",
                "exec 3<&0; (read -r _ <&3; printf late) & printf early",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command.spawn().unwrap();
        let release = child.stdin.take().unwrap();
        let command = wrap_spawn(
            child,
            crate::tool::AbortController::default(),
            Duration::MAX,
            output,
            false,
            None,
        );
        let result = command.wait_result();
        drop(release);
        assert_eq!(result.code, 0);
        assert_eq!(result.stdout, "early");
    }
}
