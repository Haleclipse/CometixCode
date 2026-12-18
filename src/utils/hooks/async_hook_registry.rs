//! Pending async hook registry.
//! Maps to: CC `utils/hooks/AsyncHookRegistry.ts`.
//!
//! CC stores backgrounded `ShellCommand` objects and polls them for completed
//! sync JSON responses. A hook's `ShellCommand` here is
//! [`AsyncHookProcessHandle`]: the hook executor (`services/hooks/exec.rs`)
//! spawns every command hook with one and drives the child through it on
//! threads of its own, so a hook it backgrounds is registered with the handle
//! it already has. The port's `utils/shell_command.rs` is not used: it
//! settles on the shell's exit and owns the pipes, where a synchronous hook
//! waits for its pipes to close and the executor reads the first line as it
//! arrives (`hooks.ts:1055-1162`).

use super::hook_events::{
    HookProgressInterval, HookProgressIntervalParams, HookProgressOutput, HookResponseEvent,
    HookResponseOutcome, emit_hook_response, start_hook_progress_interval,
};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Maps to: CC async hook default timeout in `registerPendingAsyncHook`.
pub const DEFAULT_ASYNC_HOOK_TIMEOUT_MS: u64 = 15_000;

/// Maps to: CC `ShellCommand.status` (`ShellCommand.ts:36`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsyncHookProcessStatus {
    Running,
    Backgrounded,
    Completed,
    Killed,
}

/// Maps to: CC `ShellCommand.ts:49` `SIGKILL`, the code `kill()` settles with.
pub(crate) const SIGKILL_EXIT: i32 = 137;

#[derive(Clone, Debug)]
struct AsyncHookProcessState {
    status: AsyncHookProcessStatus,
    /// The executor's own `stdout` / `stderr` (`hooks.ts:1032-1033`), bytes
    /// as read; decoded when read out, so a character split across two reads
    /// decodes whole (CC sets `utf8` encoding on the streams).
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    /// CC `shellCommand.taskOutput` (`hooks.ts:988`), fed the same chunks;
    /// what the registry and an `asyncRewake` hook read (see
    /// [`AsyncHookProcessHandle::stdout`]). Made once the pid is known, as CC
    /// names it `hook_${child.pid}`.
    task_output: Option<crate::utils::task::task_output::TaskOutput>,
    /// The bytes of a character a chunk ended inside, held back from
    /// `task_output` until the next chunk completes it (CC's streams decode
    /// with a `StringDecoder`, `ShellCommand.ts:79`).
    stdout_partial: Vec<u8>,
    stderr_partial: Vec<u8>,
    /// CC `ShellCommand.result.code`: the first of the exit and a kill wins
    /// (`#resolveExitCode`).
    exit_code: Option<i32>,
    /// The code the executor's own `close` handler reads: `code ?? 1`
    /// (`hooks.ts:1232`), where `ShellCommand` reads a SIGTERM as 144.
    close_code: Option<i32>,
    /// Both pipes reached end of file. With the exit, this is CC's `close`.
    streams_ended: bool,
    /// The child's pid while it can be signalled: cleared when its exit is
    /// collected, under the same lock, so a kill never reaches a reused pid.
    pid: Option<u32>,
    /// The stdout length when its first line first held a `}`: where CC's
    /// `data` handler, which runs per chunk, looks for `{"async":true}`
    /// (`hooks.ts:1115-1121`) and what it resolves with if it backgrounds.
    first_response_len: Option<usize>,
    /// The output is no longer kept (CC `cleanup()` drops the stream
    /// listeners and clears the buffers, `ShellCommand.ts:367-371`): the
    /// readers go on draining the pipes, so a grandchild still writing to them
    /// keeps running, as in CC.
    discarding: bool,
    /// The command was killed. The readers stop at their next chunk and close
    /// the pipes, so a descendant that left the tree before the kill (one a
    /// double fork reparented) and still writes to them gets `EPIPE`; the
    /// tree kill takes the rest.
    released: bool,
    cleanup_called: bool,
}

impl Default for AsyncHookProcessState {
    fn default() -> Self {
        Self {
            status: AsyncHookProcessStatus::Running,
            stdout: Vec::new(),
            stderr: Vec::new(),
            task_output: None,
            stdout_partial: Vec::new(),
            stderr_partial: Vec::new(),
            exit_code: None,
            close_code: None,
            streams_ended: false,
            pid: None,
            first_response_len: None,
            discarding: false,
            released: false,
            cleanup_called: false,
        }
    }
}

impl AsyncHookProcessState {
    /// CC `StreamWrapper#dataHandler` (`ShellCommand.ts:83-91`): the chunk,
    /// decoded as its stream's `StringDecoder` would, into the task output.
    fn feed_task_output(&mut self, chunk: &[u8], is_stderr: bool) {
        let Some(task_output) = self.task_output.clone() else {
            return;
        };
        let partial = if is_stderr {
            &mut self.stderr_partial
        } else {
            &mut self.stdout_partial
        };
        partial.extend_from_slice(chunk);
        let complete = complete_utf8_len(partial);
        let rest = partial.split_off(complete);
        let text = std::mem::replace(partial, rest);
        if text.is_empty() {
            return;
        }
        if is_stderr {
            task_output.write_stderr(&text);
        } else {
            task_output.write_stdout(&text);
        }
    }
}

/// The length of `bytes` up to a character the end cuts off; invalid
/// sequences before it stay in (decoded as replacement characters).
fn complete_utf8_len(bytes: &[u8]) -> usize {
    let mut start = 0;
    loop {
        match std::str::from_utf8(&bytes[start..]) {
            Ok(_) => return bytes.len(),
            Err(error) => match error.error_len() {
                Some(invalid) => start += error.valid_up_to() + invalid,
                None => return start + error.valid_up_to(),
            },
        }
    }
}

/// Rust equivalent of the subset of CC `ShellCommand` and its `TaskOutput`
/// that a hook uses (`hooks.ts:988-989`, `ShellCommand.ts`).
///
/// The hook executor's threads are the only writers of output, exit and end
/// of streams; [`Self::kill`] signals the child from the calling thread, as
/// CC's `#doKill` does.
#[derive(Clone, Debug, Default)]
pub struct AsyncHookProcessHandle {
    state: Arc<Mutex<AsyncHookProcessState>>,
    /// Woken on every output chunk, on the exit and on the end of the streams.
    changed: Arc<tokio::sync::Notify>,
}

impl AsyncHookProcessHandle {
    pub fn running() -> Self {
        Self::default()
    }

    pub fn completed(stdout: impl Into<String>, stderr: impl Into<String>, exit_code: i32) -> Self {
        let handle = Self::default();
        handle.complete(stdout, stderr, exit_code);
        handle
    }

    pub fn complete(&self, stdout: impl Into<String>, stderr: impl Into<String>, exit_code: i32) {
        {
            let mut state = self.lock();
            state.status = AsyncHookProcessStatus::Completed;
            state.stdout = stdout.into().into_bytes();
            state.stderr = stderr.into().into_bytes();
            state.exit_code = Some(exit_code);
            state.close_code = Some(exit_code);
            state.streams_ended = true;
        }
        self.changed.notify_waiters();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, AsyncHookProcessState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Appends to stdout; `false` once the output is released, which tells a
    /// reader to stop.
    pub fn append_stdout(&self, value: impl AsRef<[u8]>) -> bool {
        {
            let mut state = self.lock();
            if state.released {
                return false;
            }
            if state.discarding {
                return true;
            }
            state.stdout.extend_from_slice(value.as_ref());
            state.feed_task_output(value.as_ref(), false);
            if state.first_response_len.is_none() {
                let first_line_end = state
                    .stdout
                    .iter()
                    .position(|&byte| byte == b'\n')
                    .unwrap_or(state.stdout.len());
                if state.stdout[..first_line_end].contains(&b'}') {
                    state.first_response_len = Some(state.stdout.len());
                }
            }
        }
        self.changed.notify_waiters();
        true
    }

    /// Appends to stderr; see [`Self::append_stdout`].
    pub fn append_stderr(&self, value: impl AsRef<[u8]>) -> bool {
        {
            let mut state = self.lock();
            if state.released {
                return false;
            }
            if state.discarding {
                return true;
            }
            state.stderr.extend_from_slice(value.as_ref());
            state.feed_task_output(value.as_ref(), true);
        }
        self.changed.notify_waiters();
        true
    }

    /// A stream ended: a character left incomplete in it goes to the task
    /// output as decoded (`StringDecoder.end()`, a replacement character).
    pub(crate) fn end_stream(&self, is_stderr: bool) {
        let mut state = self.lock();
        let partial = std::mem::take(if is_stderr {
            &mut state.stderr_partial
        } else {
            &mut state.stdout_partial
        });
        if partial.is_empty() || state.discarding || state.released {
            return;
        }
        if let Some(task_output) = &state.task_output {
            if is_stderr {
                task_output.write_stderr(&partial);
            } else {
                task_output.write_stdout(&partial);
            }
        }
    }

    /// The stdout as it was when its first line first held a `}`, and that
    /// first line: CC's `stdout` and `firstLineOf(stdout)` in the `data`
    /// handler that checks it (`hooks.ts:1115-1121`). `None` until then.
    pub(crate) fn first_response(&self) -> Option<(String, String)> {
        let state = self.lock();
        let len = state.first_response_len?;
        let stdout = &state.stdout[..len];
        let first_line_end = stdout
            .iter()
            .position(|&byte| byte == b'\n')
            .unwrap_or(stdout.len());
        Some((
            String::from_utf8_lossy(stdout).into_owned(),
            String::from_utf8_lossy(&stdout[..first_line_end]).into_owned(),
        ))
    }

    pub fn status(&self) -> AsyncHookProcessStatus {
        self.lock().status
    }

    /// CC `shellCommand.taskOutput.getStdout()` (`TaskOutput.ts:282-295`):
    /// once backgrounded, the five most recent lines and where the full
    /// output went. A handle made without a spawn reads its own buffer.
    pub fn stdout(&self) -> String {
        let state = self.lock();
        match &state.task_output {
            Some(task_output) => task_output.get_stdout(),
            None => String::from_utf8_lossy(&state.stdout).into_owned(),
        }
    }

    /// CC `shellCommand.taskOutput.getStderr()` (`TaskOutput.ts:329-334`):
    /// empty once backgrounded.
    pub fn stderr(&self) -> String {
        let state = self.lock();
        match &state.task_output {
            Some(task_output) => task_output.get_stderr(),
            None => String::from_utf8_lossy(&state.stderr).into_owned(),
        }
    }

    /// The executor's own `stdout` (`hooks.ts:1032`), all of it.
    pub(crate) fn raw_stdout(&self) -> String {
        String::from_utf8_lossy(&self.lock().stdout).into_owned()
    }

    /// The executor's own `stderr` (`hooks.ts:1033`), all of it.
    pub(crate) fn raw_stderr(&self) -> String {
        String::from_utf8_lossy(&self.lock().stderr).into_owned()
    }

    pub fn exit_code(&self) -> Option<i32> {
        self.lock().exit_code
    }

    /// See the `close_code` field.
    pub(crate) fn close_code(&self) -> Option<i32> {
        self.lock().close_code
    }

    /// Whether the child exited and both pipes ended: CC's `close`
    /// (`hooks.ts:1226-1260`).
    pub(crate) fn closed(&self) -> bool {
        let state = self.lock();
        state.close_code.is_some() && state.streams_ended
    }

    /// Maps to CC `kill()` → `#doKill()` (`ShellCommand.ts:337-347`).
    pub fn kill(&self) {
        self.kill_with_code(SIGKILL_EXIT);
    }

    /// Maps to CC `#doKill(code)` (`ShellCommand.ts:337-347`): the command is
    /// killed and settles with `code` unless it already settled, and the
    /// child is signalled before this returns.
    ///
    /// A tree kill, as CC's `treeKill(pid, 'SIGKILL')`
    /// ([`crate::utils::tree_kill`]): the shell and every descendant it has
    /// at that moment. A hook is not spawned detached (`hooks.ts:975-981`),
    /// so it leads no process group to signal. The tree is listed before the
    /// lock is taken, so a lister never runs under it, and signalled under
    /// the lock only while the shell is still unreaped. The pipes are
    /// released too (see `released`), so a descendant that left the tree
    /// before the kill still meets EPIPE at its next write.
    pub(crate) fn kill_with_code(&self, code: i32) {
        #[cfg(unix)]
        let tree = self
            .lock()
            .pid
            .map(crate::utils::tree_kill::build_process_tree);
        {
            let mut state = self.lock();
            state.status = AsyncHookProcessStatus::Killed;
            state.exit_code.get_or_insert(code);
            state.released = true;
            if let Some(pid) = state.pid {
                #[cfg(unix)]
                {
                    let tree = tree
                        .filter(|tree| tree.root() == pid)
                        .unwrap_or_else(|| crate::utils::tree_kill::build_process_tree(pid));
                    crate::utils::tree_kill::kill_all(&tree, libc::SIGKILL);
                }
                // SIGKILL's number; `taskkill /F` takes no signal.
                #[cfg(windows)]
                crate::utils::tree_kill::tree_kill(pid, 9);
            }
        }
        self.changed.notify_waiters();
    }

    /// The child was spawned with `pid`; its task output is
    /// `new TaskOutput(`hook_${child.pid}`, null)` (`hooks.ts:988`).
    pub(crate) fn record_spawn(&self, pid: u32) {
        let mut state = self.lock();
        state.pid = Some(pid);
        state.task_output = Some(crate::utils::task::task_output::TaskOutput::new(
            format!("hook_{pid}"),
            false,
        ));
    }

    /// Maps to CC `background(taskId)` (`ShellCommand.ts:349-366`): a
    /// running command becomes backgrounded and its output goes to disk
    /// (`taskOutput.spillToDisk()`); anything else refuses.
    pub(crate) fn background(&self) -> bool {
        let mut state = self.lock();
        if state.status != AsyncHookProcessStatus::Running {
            return false;
        }
        state.status = AsyncHookProcessStatus::Backgrounded;
        if let Some(task_output) = &state.task_output {
            task_output.spill_to_disk();
        }
        true
    }

    /// The disk half of [`Self::background`] for a command that already
    /// finished. See `services/hooks/exec.rs` `execute_in_background`.
    pub(crate) fn spill_output(&self) {
        if let Some(task_output) = &self.lock().task_output {
            task_output.spill_to_disk();
        }
    }

    /// `try_wait` under the lock [`Self::kill_with_code`] signals under, so
    /// the pid is never signalled once its exit is collected. `Some` once the
    /// child exited (or cannot be waited on).
    pub(crate) fn try_reap(
        &self,
        child: &mut std::process::Child,
    ) -> Option<std::io::Result<std::process::ExitStatus>> {
        let mut state = self.lock();
        match child.try_wait() {
            Ok(None) => None,
            Ok(Some(status)) => {
                state.pid = None;
                Some(Ok(status))
            }
            Err(error) => {
                state.pid = None;
                Some(Err(error))
            }
        }
    }

    /// Maps to CC `#handleExit` (`ShellCommand.ts:290-295`) and
    /// `#resolveExitCode`: a running command completes, a killed one stays
    /// killed, and the first code settled stays. `close_code` is the
    /// executor's reading of the same exit.
    pub(crate) fn record_exit(&self, code: i32, close_code: i32) {
        {
            let mut state = self.lock();
            state.exit_code.get_or_insert(code);
            state.close_code = Some(close_code);
            if matches!(
                state.status,
                AsyncHookProcessStatus::Running | AsyncHookProcessStatus::Backgrounded
            ) {
                state.status = AsyncHookProcessStatus::Completed;
            }
        }
        self.changed.notify_waiters();
    }

    pub(crate) fn record_streams_ended(&self) {
        self.lock().streams_ended = true;
        self.changed.notify_waiters();
    }

    /// The caller stopped waiting on a command it did not background: a
    /// running child is killed. One that already closed is left alone.
    pub(crate) fn abandon(&self) {
        if self.status() == AsyncHookProcessStatus::Running {
            self.kill();
        }
    }

    /// Resolves at the next change of output, exit or end of streams. The
    /// returned future is registered before it is returned, so a change
    /// between this call and its first poll still wakes it.
    pub(crate) fn changed(&self) -> impl std::future::Future<Output = ()> + Send + Unpin + 'static {
        let mut notified = Box::pin(Arc::clone(&self.changed).notified_owned());
        notified.as_mut().enable();
        notified
    }

    /// Maps to CC `cleanup()` (`ShellCommand.ts:367-381`): the output is
    /// cleared and no longer kept; the pipes stay open (see `discarding`).
    pub fn cleanup(&self) {
        let mut state = self.lock();
        state.cleanup_called = true;
        state.discarding = true;
        state.stdout = Vec::new();
        state.stderr = Vec::new();
        if let Some(task_output) = &state.task_output {
            task_output.clear();
        }
    }

    #[cfg(test)]
    fn cleanup_called(&self) -> bool {
        self.state
            .lock()
            .expect("async hook process poisoned")
            .cleanup_called
    }
}

/// Maps to: CC `AsyncHookJSONOutput` fields used by the registry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AsyncHookJsonOutput {
    pub async_timeout: Option<u64>,
}

/// Maps to: CC `PendingAsyncHook` public fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingAsyncHook {
    pub process_id: String,
    pub hook_id: String,
    pub hook_name: String,
    pub hook_event: String,
    pub tool_name: Option<String>,
    pub plugin_id: Option<String>,
    pub start_time: u128,
    pub timeout: u64,
    pub command: String,
    pub response_attachment_sent: bool,
}

struct PendingAsyncHookEntry {
    snapshot: PendingAsyncHook,
    shell_command: Option<AsyncHookProcessHandle>,
    stop_progress_interval: Option<HookProgressInterval>,
}

/// Maps to: CC `registerPendingAsyncHook(...)` params.
pub struct RegisterPendingAsyncHookParams {
    pub process_id: String,
    pub hook_id: String,
    pub async_response: AsyncHookJsonOutput,
    pub hook_name: String,
    pub hook_event: String,
    pub command: String,
    pub shell_command: Option<AsyncHookProcessHandle>,
    pub tool_name: Option<String>,
    pub plugin_id: Option<String>,
}

/// Maps to: CC `checkForAsyncHookResponses()` response item.
#[derive(Clone, Debug, PartialEq)]
pub struct AsyncHookResponse {
    pub process_id: String,
    pub response: Value,
    pub hook_name: String,
    pub hook_event: String,
    pub tool_name: Option<String>,
    pub plugin_id: Option<String>,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
}

static PENDING_HOOKS: LazyLock<Mutex<HashMap<String, PendingAsyncHookEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

fn stop_interval(entry: &mut PendingAsyncHookEntry) {
    if let Some(interval) = entry.stop_progress_interval.take() {
        interval.stop();
    }
}

fn finalize_hook(
    entry: &mut PendingAsyncHookEntry,
    exit_code: i32,
    outcome: HookResponseOutcome,
) -> (String, String) {
    stop_interval(entry);
    let stdout = entry
        .shell_command
        .as_ref()
        .map(|process| process.stdout())
        .unwrap_or_default();
    let stderr = entry
        .shell_command
        .as_ref()
        .map(|process| process.stderr())
        .unwrap_or_default();
    if let Some(process) = &entry.shell_command {
        process.cleanup();
    }
    emit_hook_response(HookResponseEvent {
        hook_id: entry.snapshot.hook_id.clone(),
        hook_name: entry.snapshot.hook_name.clone(),
        hook_event: entry.snapshot.hook_event.clone(),
        output: format!("{stdout}{stderr}"),
        stdout: stdout.clone(),
        stderr: stderr.clone(),
        exit_code: Some(exit_code),
        outcome,
    });
    (stdout, stderr)
}

fn parse_sync_response_from_stdout(stdout: &str) -> Value {
    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
            if parsed.get("async").is_none() {
                return parsed;
            }
        }
    }
    Value::Object(Default::default())
}

/// Maps to: CC `registerPendingAsyncHook(...)`.
pub fn register_pending_async_hook(params: RegisterPendingAsyncHookParams) {
    let timeout = params
        .async_response
        .async_timeout
        .unwrap_or(DEFAULT_ASYNC_HOOK_TIMEOUT_MS);

    let shell_for_progress = params.shell_command.clone();
    let stop_progress_interval = Some(start_hook_progress_interval(HookProgressIntervalParams {
        hook_id: params.hook_id.clone(),
        hook_name: params.hook_name.clone(),
        hook_event: params.hook_event.clone(),
        get_output: Arc::new(move || {
            let Some(process) = &shell_for_progress else {
                return HookProgressOutput::default();
            };
            let stdout = process.stdout();
            let stderr = process.stderr();
            HookProgressOutput {
                output: format!("{stdout}{stderr}"),
                stdout,
                stderr,
            }
        }),
        interval_ms: None,
    }));

    let process_id = params.process_id.clone();
    let entry = PendingAsyncHookEntry {
        snapshot: PendingAsyncHook {
            process_id: params.process_id,
            hook_id: params.hook_id,
            hook_name: params.hook_name,
            hook_event: params.hook_event,
            tool_name: params.tool_name,
            plugin_id: params.plugin_id,
            start_time: now_millis(),
            timeout,
            command: params.command,
            response_attachment_sent: false,
        },
        shell_command: params.shell_command,
        stop_progress_interval,
    };

    PENDING_HOOKS
        .lock()
        .expect("async hook registry poisoned")
        .insert(process_id, entry);
}

/// Maps to: CC `getPendingAsyncHooks()`.
pub fn get_pending_async_hooks() -> Vec<PendingAsyncHook> {
    PENDING_HOOKS
        .lock()
        .expect("async hook registry poisoned")
        .values()
        .filter(|entry| !entry.snapshot.response_attachment_sent)
        .map(|entry| entry.snapshot.clone())
        .collect()
}

/// Maps to: CC `checkForAsyncHookResponses()`.
pub async fn check_for_async_hook_responses() -> Vec<AsyncHookResponse> {
    let mut responses = Vec::new();
    let mut registry = PENDING_HOOKS.lock().expect("async hook registry poisoned");
    let process_ids = registry.keys().cloned().collect::<Vec<_>>();
    let mut remove_ids = Vec::new();
    let mut session_start_completed = false;

    for process_id in process_ids {
        let Some(entry) = registry.get_mut(&process_id) else {
            continue;
        };

        let Some(process) = entry.shell_command.clone() else {
            stop_interval(entry);
            remove_ids.push(process_id);
            continue;
        };

        match process.status() {
            AsyncHookProcessStatus::Killed => {
                stop_interval(entry);
                process.cleanup();
                remove_ids.push(process_id);
                continue;
            }
            // CC `:171-173`: anything not completed waits.
            AsyncHookProcessStatus::Running | AsyncHookProcessStatus::Backgrounded => continue,
            AsyncHookProcessStatus::Completed => {}
        }

        // A backgrounded hook's stdout is its task output's: the recent lines
        // and the truncation notice (`TaskOutput.ts:287-293`), never empty.
        let stdout = process.stdout();
        if entry.snapshot.response_attachment_sent
            || crate::utils::string_utils::JsTrim::js_trim(stdout.as_str()).is_empty()
        {
            stop_interval(entry);
            remove_ids.push(process_id);
            continue;
        }

        let exit_code = process.exit_code().unwrap_or(1);
        let response = parse_sync_response_from_stdout(&stdout);
        entry.snapshot.response_attachment_sent = true;
        let (stdout, stderr) = finalize_hook(
            entry,
            exit_code,
            if exit_code == 0 {
                HookResponseOutcome::Success
            } else {
                HookResponseOutcome::Error
            },
        );
        responses.push(AsyncHookResponse {
            process_id: process_id.clone(),
            response,
            hook_name: entry.snapshot.hook_name.clone(),
            hook_event: entry.snapshot.hook_event.clone(),
            tool_name: entry.snapshot.tool_name.clone(),
            plugin_id: entry.snapshot.plugin_id.clone(),
            stdout,
            stderr,
            exit_code: Some(exit_code),
        });
        session_start_completed |= entry.snapshot.hook_event == "SessionStart";
        remove_ids.push(process_id);
    }

    for process_id in remove_ids {
        registry.remove(&process_id);
    }

    // CC `AsyncHookRegistry.ts:257-262`: a SessionStart hook that delivered
    // may have written the session's env file.
    if session_start_completed {
        crate::utils::session_environment::invalidate_session_env_cache();
    }
    responses
}

/// Maps to: CC `removeDeliveredAsyncHooks(processIds)`.
pub fn remove_delivered_async_hooks(process_ids: &[String]) {
    let mut registry = PENDING_HOOKS.lock().expect("async hook registry poisoned");
    for process_id in process_ids {
        if registry
            .get(process_id)
            .is_some_and(|entry| entry.snapshot.response_attachment_sent)
        {
            if let Some(mut entry) = registry.remove(process_id) {
                stop_interval(&mut entry);
            }
        }
    }
}

/// Maps to: CC `finalizePendingAsyncHooks()`.
pub async fn finalize_pending_async_hooks() {
    let mut registry = PENDING_HOOKS.lock().expect("async hook registry poisoned");
    for entry in registry.values_mut() {
        let exit_code = match entry.shell_command.clone() {
            Some(process) if process.status() == AsyncHookProcessStatus::Completed => {
                process.exit_code().unwrap_or(1)
            }
            Some(process) => {
                if process.status() != AsyncHookProcessStatus::Killed {
                    process.kill();
                }
                1
            }
            None => 1,
        };
        let outcome = match entry.shell_command.as_ref().map(|process| process.status()) {
            Some(AsyncHookProcessStatus::Completed) if exit_code == 0 => {
                HookResponseOutcome::Success
            }
            Some(AsyncHookProcessStatus::Completed) => HookResponseOutcome::Error,
            _ => HookResponseOutcome::Cancelled,
        };
        finalize_hook(entry, exit_code, outcome);
    }
    registry.clear();
}

/// Maps to: CC `clearAllAsyncHooks()`.
pub fn clear_all_async_hooks() {
    let mut registry = PENDING_HOOKS.lock().expect("async hook registry poisoned");
    for entry in registry.values_mut() {
        stop_interval(entry);
    }
    registry.clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::hooks::hook_events::{
        HookEventHandler, HookExecutionEvent, clear_hook_event_state, register_hook_event_handler,
        set_all_hook_events_enabled,
    };
    use crate::utils::test_env::TestStateLock;

    static TEST_LOCK: LazyLock<TestStateLock> = LazyLock::new(TestStateLock::new);

    fn collect_handler(into: Arc<Mutex<Vec<HookExecutionEvent>>>) -> HookEventHandler {
        Arc::new(move |event| into.lock().expect("events mutex").push(event))
    }

    fn register(process_id: &str, process: Option<AsyncHookProcessHandle>, event: &str) {
        register_pending_async_hook(RegisterPendingAsyncHookParams {
            process_id: process_id.to_string(),
            hook_id: format!("hook-{process_id}"),
            async_response: AsyncHookJsonOutput {
                async_timeout: Some(42),
            },
            hook_name: "Async hook".to_string(),
            hook_event: event.to_string(),
            command: "echo async".to_string(),
            shell_command: process,
            tool_name: Some("Bash".to_string()),
            plugin_id: Some("plugin".to_string()),
        });
    }

    #[tokio::test]
    async fn completed_hook_returns_first_non_async_json_response_and_emits_event() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_all_async_hooks();
        clear_hook_event_state();
        set_all_hook_events_enabled(true);
        let events = Arc::new(Mutex::new(Vec::new()));
        register_hook_event_handler(Some(collect_handler(Arc::clone(&events))));
        let process = AsyncHookProcessHandle::completed(
            "{\"async\":true}\n{\"systemMessage\":\"done\"}\nplain",
            "warn",
            0,
        );
        register("p1", Some(process.clone()), "PreToolUse");

        let pending = get_pending_async_hooks();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].timeout, 42);

        let responses = check_for_async_hook_responses().await;
        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0].process_id, "p1");
        assert_eq!(responses[0].response["systemMessage"], "done");
        assert_eq!(
            responses[0].stdout,
            "{\"async\":true}\n{\"systemMessage\":\"done\"}\nplain"
        );
        assert_eq!(responses[0].stderr, "warn");
        assert!(get_pending_async_hooks().is_empty());
        assert!(process.cleanup_called());

        let events = events.lock().expect("events mutex");
        assert!(events.iter().any(|event| matches!(
            event,
            HookExecutionEvent::Response(HookResponseEvent { outcome: HookResponseOutcome::Success, hook_event, .. }) if hook_event == "PreToolUse"
        )));
        clear_hook_event_state();
    }

    #[tokio::test]
    async fn running_no_process_and_killed_hooks_follow_official_registry_branches() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_all_async_hooks();
        clear_hook_event_state();
        let running = AsyncHookProcessHandle::running();
        let killed = AsyncHookProcessHandle::running();
        killed.kill();
        register("running", Some(running), "SessionStart");
        register("missing", None, "SessionStart");
        register("killed", Some(killed.clone()), "SessionStart");

        let responses = check_for_async_hook_responses().await;
        assert!(responses.is_empty());
        let pending = get_pending_async_hooks();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].process_id, "running");
        assert!(killed.cleanup_called());
        clear_all_async_hooks();
    }

    #[tokio::test]
    async fn finalize_pending_hooks_cancels_running_and_clears_registry() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_all_async_hooks();
        clear_hook_event_state();
        set_all_hook_events_enabled(true);
        let events = Arc::new(Mutex::new(Vec::new()));
        register_hook_event_handler(Some(collect_handler(Arc::clone(&events))));
        let running = AsyncHookProcessHandle::running();
        running.append_stdout("partial");
        register("running", Some(running.clone()), "PreToolUse");

        finalize_pending_async_hooks().await;

        assert!(get_pending_async_hooks().is_empty());
        assert_eq!(running.status(), AsyncHookProcessStatus::Killed);
        assert!(running.cleanup_called());
        let events = events.lock().expect("events mutex");
        assert!(events.iter().any(|event| matches!(
            event,
            HookExecutionEvent::Response(HookResponseEvent { outcome: HookResponseOutcome::Cancelled, hook_event, .. }) if hook_event == "PreToolUse"
        )));
        clear_hook_event_state();
    }
}
