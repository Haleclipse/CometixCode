//! Local Bash task lifecycle.
//!
//! Maps to: CC `tasks/LocalShellTask/LocalShellTask.tsx:1-651`.

pub mod guards;
pub mod kill_shell_tasks;

use crate::state::store::{AppStore, UpdateDecision};
use crate::tasks::types::TaskState;
use crate::utils::shell_command::ShellCommand;
use guards::{BashTaskKind, LocalShellTaskResult, LocalShellTaskState};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

pub const BACKGROUND_BASH_SUMMARY_PREFIX: &str = "Background command ";
const STALL_CHECK_INTERVAL: Duration = Duration::from_secs(5);
const STALL_THRESHOLD: Duration = Duration::from_secs(45);
const STALL_TAIL_BYTES: u64 = 1024;

#[derive(Clone, Debug)]
pub struct LocalShellSpawnInput {
    pub command: String,
    pub description: String,
    pub shell_command: ShellCommand,
    pub tool_use_id: Option<String>,
    pub agent_id: Option<String>,
    pub kind: Option<String>,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn task_state(task_id: &str, store: &AppStore) -> Option<LocalShellTaskState> {
    let state = store.get();
    match state.tasks.get(task_id)?.as_ref() {
        TaskState::LocalShell(task) => Some(task.clone()),
        _ => None,
    }
}

/// CC `updateTaskState<LocalShellTaskState>(taskId, setAppState, updater)`
/// (`utils/task/framework.ts:48-75`): `None` is the updater returning `task`
/// itself, which leaves `prev` alone and notifies nobody.
fn update_task(
    task_id: &str,
    store: &AppStore,
    updater: impl FnOnce(&LocalShellTaskState) -> Option<LocalShellTaskState>,
) {
    crate::utils::task::framework::update_task_state(task_id, store, |task| match task.as_ref() {
        TaskState::LocalShell(shell) => updater(shell).map_or_else(
            || Arc::clone(task),
            |next| Arc::new(TaskState::LocalShell(next)),
        ),
        _ => Arc::clone(task),
    });
}

/// CC `registerCleanup(async () => { killTask(taskId, setAppState) })`
/// (`LocalShellTask.tsx:246-248`, `:337-339`): the registration holds the
/// store the task was registered in until it is unregistered.
fn register_kill_cleanup(
    task_id: &str,
    store: &AppStore,
) -> Arc<crate::utils::cleanup_registry::CleanupRegistration> {
    let task_id = task_id.to_string();
    let store = store.clone();
    Arc::new(crate::utils::cleanup_registry::register_cleanup(
        move || {
            let task_id = task_id.clone();
            let store = store.clone();
            async move {
                kill_shell_tasks::kill_task(&task_id, &store);
            }
        },
    ))
}

/// Maps to CC `looksLikePrompt(tail)`.
pub fn looks_like_prompt(tail: &str) -> bool {
    static PROMPT_PATTERNS: LazyLock<Vec<regex::Regex>> = LazyLock::new(|| {
        [
            r"(?i)\(y/n\)",
            r"(?i)\[y/n\]",
            r"(?i)\(yes/no\)",
            r"(?i)\b(?:Do you|Would you|Shall I|Are you sure|Ready to)\b.*\? *$",
            r"(?i)Press (?:any key|Enter)",
            r"(?i)Continue\?",
            r"(?i)Overwrite\?",
        ]
        .into_iter()
        .map(|pattern| regex::Regex::new(pattern).expect("valid prompt regex"))
        .collect()
    });
    let last = tail.trim_end().lines().last().unwrap_or_default();
    PROMPT_PATTERNS.iter().any(|pattern| pattern.is_match(last))
}

/// Maps to CC `startStallWatchdog(taskId, description, kind, toolUseId,
/// agentId)` (`LocalShellTask.tsx:73-144`). It watches the output file only;
/// the returned flag is CC's cancel function, which every result handler
/// calls first.
fn start_stall_watchdog(
    task_id: &str,
    description: &str,
    kind: Option<&str>,
    tool_use_id: Option<&str>,
    agent_id: Option<&str>,
) -> Arc<AtomicBool> {
    let skip = kind == Some("monitor");
    let cancelled = Arc::new(AtomicBool::new(skip));
    if skip {
        return cancelled;
    }
    let worker_cancelled = Arc::clone(&cancelled);
    let task_id = task_id.to_string();
    let description = description.to_string();
    let tool_use_id = tool_use_id.map(str::to_string);
    let agent_id = agent_id.map(str::to_string);
    std::thread::spawn(move || {
        let mut last_size = 0;
        let mut last_growth = std::time::Instant::now();
        while !worker_cancelled.load(Ordering::Acquire) {
            std::thread::sleep(STALL_CHECK_INTERVAL);
            if worker_cancelled.load(Ordering::Acquire) {
                break;
            }
            let size = crate::utils::task::disk_output::get_task_output_size(&task_id);
            if size > last_size {
                last_size = size;
                last_growth = std::time::Instant::now();
                continue;
            }
            if last_growth.elapsed() < STALL_THRESHOLD {
                continue;
            }
            let tail = crate::utils::task::disk_output::get_task_output(&task_id, STALL_TAIL_BYTES);
            // CC `:97` `if (cancelled) return` once the tail is read.
            if worker_cancelled.load(Ordering::Acquire) {
                break;
            }
            if !looks_like_prompt(&tail) {
                last_growth = std::time::Instant::now();
                continue;
            }
            worker_cancelled.store(true, Ordering::Release);
            let tool_use_id = tool_use_id
                .as_deref()
                .map(|id| format!("\n<tool-use-id>{id}</tool-use-id>"))
                .unwrap_or_default();
            let summary = format!(
                "{BACKGROUND_BASH_SUMMARY_PREFIX}\"{description}\" appears to be waiting for interactive input"
            );
            let output_path = crate::utils::task::disk_output::get_task_output_path(&task_id);
            let message = format!(
                "<task-notification>\n<task-id>{task_id}</task-id>{tool_use_id}\n<output-file>{}</output-file>\n<summary>{}</summary>\n</task-notification>\nLast output:\n{}\n\nThe command is likely blocked on an interactive prompt. Kill this task and re-run with piped input (e.g., `echo y | command`) or a non-interactive flag if one exists.",
                output_path.display(),
                crate::utils::xml::escape_xml(&summary),
                tail.trim_end(),
            );
            // CC `LocalShellTask.tsx:125-130`: `{ value, mode, priority,
            // agentId }` — neither meta nor skipping slash commands.
            crate::utils::message_queue_manager::enqueue_pending_notification(
                crate::utils::message_queue_manager::QueuedCommand {
                    value: message,
                    value_blocks: None,
                    pre_expansion_value: None,
                    pasted_contents: Default::default(),
                    mode: "task-notification".to_string(),
                    priority: crate::utils::message_queue_manager::QueuePriority::Next,
                    agent_id: agent_id.clone(),
                    is_meta: false,
                    origin: None,
                    uuid: None,
                    skip_slash_commands: false,
                    workload: None,
                    orphaned_permission: None,
                },
            );
        }
    });
    cancelled
}

/// Maps to CC `enqueueShellNotification(taskId, description, status,
/// exitCode, setAppState, toolUseId, kind, agentId)` (`LocalShellTask.tsx:
/// 146-226`). `kind` only selects the `MONITOR_TOOL` summaries, a feature off
/// in this build, so it is not taken.
fn enqueue_shell_notification(
    task_id: &str,
    description: &str,
    status: &str,
    exit_code: Option<i32>,
    store: &AppStore,
    tool_use_id: Option<&str>,
    agent_id: Option<&str>,
) {
    // CC `:157-165`: check and set `notified` in one updater, so a task
    // TaskStop already marked notified is not announced again.
    let mut should_enqueue = false;
    update_task(task_id, store, |task| {
        if task.notified {
            return None;
        }
        should_enqueue = true;
        Some(LocalShellTaskState {
            notified: true,
            ..task.clone()
        })
    });
    if !should_enqueue {
        return;
    }
    crate::services::prompt_suggestion::speculation::abort_speculation_for_store(store);

    let summary = match status {
        "completed" => format!(
            "{BACKGROUND_BASH_SUMMARY_PREFIX}\"{description}\" completed{}",
            exit_code.map_or_else(String::new, |code| format!(" (exit code {code})"))
        ),
        "failed" => format!(
            "{BACKGROUND_BASH_SUMMARY_PREFIX}\"{description}\" failed{}",
            exit_code.map_or_else(String::new, |code| format!(" with exit code {code}"))
        ),
        _ => format!("{BACKGROUND_BASH_SUMMARY_PREFIX}\"{description}\" was stopped"),
    };
    let tool_use_id = tool_use_id
        .map(|id| format!("\n<tool-use-id>{id}</tool-use-id>"))
        .unwrap_or_default();
    let path = crate::utils::task::disk_output::get_task_output_path(task_id);
    let message = format!(
        "<task-notification>\n<task-id>{task_id}</task-id>{tool_use_id}\n<output-file>{}</output-file>\n<status>{status}</status>\n<summary>{}</summary>\n</task-notification>",
        path.display(),
        crate::utils::xml::escape_xml(&summary),
    );
    crate::utils::message_queue_manager::enqueue_pending_notification(
        crate::utils::message_queue_manager::QueuedCommand {
            value: message,
            value_blocks: None,
            pre_expansion_value: None,
            pasted_contents: Default::default(),
            mode: "task-notification".to_string(),
            // CC `feature('MONITOR_TOOL') ? 'next' : 'later'`
            // (LocalShellTask.tsx:222) — MONITOR_TOOL is off in the external
            // build, so 'later' is the reachable value.
            priority: crate::utils::message_queue_manager::QueuePriority::Later,
            agent_id: agent_id.map(str::to_string),
            // `:219-224`: neither meta nor skipping slash commands.
            is_meta: false,
            origin: None,
            uuid: None,
            skip_slash_commands: false,
            workload: None,
            orphaned_permission: None,
        },
    );
}

/// What a task's result handler needs: the values CC's three `.then`
/// closures capture, gathered into one Rust carrier.
struct ResultHandler {
    task_id: String,
    description: String,
    tool_use_id: Option<String>,
    kind: Option<BashTaskKind>,
    agent_id: Option<String>,
    /// The `backgroundTask` and `backgroundExistingForegroundTask` handlers
    /// call the task's `unregisterCleanup` (`:417`/`:430`, `:568`/`:579`);
    /// the `spawnShellTask` handler only clears it (`:294`).
    calls_unregister_cleanup: bool,
}

/// The stall watchdog and `shellCommand.result.then(...)` handler of
/// `spawnShellTask` (`:270-311`), `backgroundTask` (`:395-458`) and
/// `backgroundExistingForegroundTask` (`:548-598`).
fn attach_result_handler(
    handler: ResultHandler,
    shell_command: ShellCommand,
    store: AppStore,
) -> std::thread::JoinHandle<()> {
    let cancel_stall_watchdog = start_stall_watchdog(
        &handler.task_id,
        &handler.description,
        handler.kind.as_deref(),
        handler.tool_use_id.as_deref(),
        handler.agent_id.as_deref(),
    );
    std::thread::spawn(move || {
        let result = shell_command.wait_result();
        cancel_stall_watchdog.store(true, Ordering::Release);
        // Maps to CC `flushAndCleanup(shellCommand)` before the AppState
        // terminal transition and notification. This also gives the foreground
        // Bash result owner a chance to mark a raced background task notified.
        let _ = futures::executor::block_on(shell_command.task_output().flush());
        shell_command.cleanup();
        // A task killed meanwhile is left as `killTask` wrote it.
        let mut was_killed = false;
        let mut cleanup = None;
        update_task(&handler.task_id, &store, |task| {
            if task.status == "killed" {
                was_killed = true;
                return None;
            }
            if handler.calls_unregister_cleanup {
                cleanup = task.unregister_cleanup.clone();
            }
            Some(LocalShellTaskState {
                status: if result.code == 0 {
                    "completed"
                } else {
                    "failed"
                }
                .to_string(),
                result: Some(LocalShellTaskResult {
                    code: result.code,
                    interrupted: result.interrupted,
                }),
                shell_command: None,
                unregister_cleanup: None,
                end_time_ms: Some(now_ms()),
                ..task.clone()
            })
        });
        // Called outside the updater, as CC does.
        if let Some(cleanup) = cleanup {
            cleanup.unregister();
        }
        let status = if was_killed {
            "killed"
        } else if result.code == 0 {
            "completed"
        } else {
            "failed"
        };
        enqueue_shell_notification(
            &handler.task_id,
            &handler.description,
            status,
            Some(result.code),
            &store,
            handler.tool_use_id.as_deref(),
            handler.agent_id.as_deref(),
        );
        // CC `:310`/`:457`/`:597` `void evictTaskOutput(taskId)` not
        // performed: the Rust `evict_task_output` is a no-op stub
        // (`utils/task/disk_output.rs`). Revisit when it gains a body.
    })
}

fn state_from_input(
    input: &LocalShellSpawnInput,
    backgrounded: bool,
    unregister_cleanup: Arc<crate::utils::cleanup_registry::CleanupRegistration>,
) -> LocalShellTaskState {
    LocalShellTaskState {
        id: input.shell_command.task_output().task_id().to_string(),
        task_type: crate::task::TaskType::LocalBash.as_str().to_string(),
        status: "running".to_string(),
        description: input.description.clone(),
        command: input.command.clone(),
        result: None,
        notified: false,
        shell_command: Some(input.shell_command.clone()),
        unregister_cleanup: Some(unregister_cleanup),
        last_reported_total_lines: 0,
        is_backgrounded: backgrounded,
        agent_id: input.agent_id.clone(),
        tool_use_id: input.tool_use_id.clone(),
        kind: input.kind.clone(),
        start_time_ms: now_ms(),
        end_time_ms: None,
    }
}

/// Maps to CC `spawnShellTask(input, context)` (`LocalShellTask.tsx:235-319`).
pub fn spawn_shell_task(input: LocalShellSpawnInput, store: &AppStore) -> Result<String, String> {
    if !crate::utils::session_storage::is_session_write_enabled() {
        return Err(
            crate::tools::shared::write_gate::BACKGROUND_COMMAND_DISABLED_ERROR.to_string(),
        );
    }
    let task_id = input.shell_command.task_output().task_id().to_string();
    // A second spawn of the same command (the timeout callback racing the
    // tool thread) gets the task the first one registered.
    if !input.shell_command.claim_task_spawn() {
        return Ok(task_id);
    }
    let unregister_cleanup = register_kill_cleanup(&task_id, store);
    crate::utils::task::framework::register_task(
        TaskState::LocalShell(state_from_input(&input, true, unregister_cleanup)),
        store,
    );
    // CC deliberately ignores the boolean here: a command may settle in the
    // narrow window after task registration. Its result handler still owns the
    // terminal transition and notification.
    let _ = input.shell_command.background(&task_id);
    attach_result_handler(
        ResultHandler {
            task_id: task_id.clone(),
            description: input.description,
            tool_use_id: input.tool_use_id,
            kind: input.kind,
            agent_id: input.agent_id,
            calls_unregister_cleanup: false,
        },
        input.shell_command,
        store.clone(),
    );
    Ok(task_id)
}

/// Maps to CC `registerForeground(input, setAppState, toolUseId)`
/// (`LocalShellTask.tsx:326-354`).
pub fn register_foreground(input: LocalShellSpawnInput, store: &AppStore) -> String {
    let task_id = input.shell_command.task_output().task_id().to_string();
    let unregister_cleanup = register_kill_cleanup(&task_id, store);
    crate::utils::task::framework::register_task(
        TaskState::LocalShell(state_from_input(&input, false, unregister_cleanup)),
        store,
    );
    task_id
}

/// Maps to CC private `backgroundTask(taskId, getAppState, setAppState)`
/// (`LocalShellTask.tsx:360-461`).
fn background_task(task_id: &str, store: &AppStore) -> bool {
    if !crate::utils::session_storage::is_session_write_enabled() {
        return false;
    }
    let Some(task) = task_state(task_id, store) else {
        return false;
    };
    if task.is_backgrounded {
        return false;
    }
    let Some(shell_command) = task.shell_command else {
        return false;
    };
    if !shell_command.background(task_id) {
        return false;
    }
    // Ctrl+B: the one caller is `backgroundAll`.
    shell_command.mark_backgrounded_by_user();
    update_task(task_id, store, |task| {
        if task.is_backgrounded {
            return None;
        }
        Some(LocalShellTaskState {
            is_backgrounded: true,
            ..task.clone()
        })
    });
    attach_result_handler(
        ResultHandler {
            task_id: task_id.to_string(),
            description: task.description,
            tool_use_id: task.tool_use_id,
            kind: task.kind,
            agent_id: task.agent_id,
            calls_unregister_cleanup: true,
        },
        shell_command,
        store.clone(),
    );
    true
}

/// Maps to CC `backgroundExistingForegroundTask(taskId, shellCommand,
/// description, setAppState, toolUseId)` (`LocalShellTask.tsx:521-601`): an
/// auto-background (the timeout, or the assistant-mode budget) that fires
/// after `registerForeground` flips that registration in place instead of
/// spawning a second task. Ctrl+B goes through [`background_all`].
pub fn background_existing_foreground_task(
    task_id: &str,
    shell_command: &ShellCommand,
    description: &str,
    store: &AppStore,
    tool_use_id: Option<&str>,
    by_user: bool,
) -> bool {
    if !crate::utils::session_storage::is_session_write_enabled() {
        return false;
    }
    if !shell_command.background(task_id) {
        return false;
    }
    if by_user {
        shell_command.mark_backgrounded_by_user();
    }
    let mut agent_id = None;
    update_task(task_id, store, |task| {
        if task.is_backgrounded {
            return None;
        }
        agent_id = task.agent_id.clone();
        Some(LocalShellTaskState {
            is_backgrounded: true,
            ..task.clone()
        })
    });
    attach_result_handler(
        ResultHandler {
            task_id: task_id.to_string(),
            description: description.to_string(),
            tool_use_id: tool_use_id.map(str::to_string),
            // CC `:550`, `:591`: `undefined`.
            kind: None,
            agent_id,
            calls_unregister_cleanup: true,
        },
        shell_command.clone(),
        store.clone(),
    );
    true
}

/// Maps to CC `LocalShellTask.tsx:471-486#hasForegroundTasks`.
pub fn has_foreground_tasks(state: &crate::state::app_state_store::AppState) -> bool {
    state.tasks.values().any(|task| match task.as_ref() {
        TaskState::LocalShell(shell) => !shell.is_backgrounded && shell.shell_command.is_some(),
        // CC `:476-482` — main-session tasks show in the main view instead.
        TaskState::LocalAgent(agent) => {
            !agent.is_backgrounded
                && !crate::tasks::local_main_session_task::is_main_session_task(agent)
        }
        _ => false,
    })
}

/// Maps to CC `LocalShellTask.tsx:488-511#backgroundAll`.
/// Both task families are selected from the same AppState snapshot before
/// mutation, matching the source's getAppState followed by shell/agent loops.
pub fn background_all(store: &AppStore) -> bool {
    let state = store.get();
    let shell_ids = state
        .tasks
        .values()
        .filter_map(|task| match task.as_ref() {
            TaskState::LocalShell(shell)
                if !shell.is_backgrounded && shell.shell_command.is_some() =>
            {
                Some(shell.id.clone())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let agent_ids = state
        .tasks
        .values()
        .filter_map(|task| match task.as_ref() {
            TaskState::LocalAgent(agent) if !agent.is_backgrounded => Some(agent.task_id.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    let mut changed = shell_ids
        .into_iter()
        .fold(false, |changed, id| background_task(&id, store) || changed);
    for id in agent_ids {
        changed |= crate::tasks::local_agent_task::background_agent_task(&id, store);
    }
    changed
}

/// Maps to CC `markTaskNotified(taskId, setAppState)` (`LocalShellTask.tsx:
/// 608-615`).
pub fn mark_task_notified(task_id: &str, store: &AppStore) {
    update_task(task_id, store, |task| {
        if task.notified {
            return None;
        }
        Some(LocalShellTaskState {
            notified: true,
            ..task.clone()
        })
    });
}

/// Maps to CC `unregisterForeground(taskId, setAppState)`
/// (`LocalShellTask.tsx:620-642`).
pub fn unregister_foreground(task_id: &str, store: &AppStore) {
    let cleanup = store.set_state(|prev| {
        // Only a foreground shell task is removed.
        let cleanup = match prev.tasks.get(task_id).map(|task| task.as_ref()) {
            Some(TaskState::LocalShell(shell)) if !shell.is_backgrounded => {
                shell.unregister_cleanup.clone()
            }
            _ => return UpdateDecision::Same(None),
        };
        let mut next = (**prev).clone();
        Arc::make_mut(&mut next.tasks).remove(task_id);
        UpdateDecision::Replace {
            next: Arc::new(next),
            result: cleanup,
        }
    });
    // Called outside the updater, as CC does.
    if let Some(cleanup) = cleanup {
        cleanup.unregister();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    struct EnvGuard {
        _env: EnvVarGuard,
    }

    impl EnvGuard {
        fn writes(value: &str) -> Self {
            Self {
                _env: EnvVarGuard::set("COMETIX_WRITE_ENABLED", value),
            }
        }
    }

    #[test]
    fn prompt_detection_matches_official_patterns() {
        assert!(looks_like_prompt("Install package? (Y/n)"));
        assert!(looks_like_prompt("Press Enter"));
        assert!(!looks_like_prompt("notdo you want this?"));
        assert!(!looks_like_prompt("building package 42%"));
    }

    /// The command waits for a line on a FIFO the test holds open (read and
    /// write, so the open waits for no peer; close-on-exec, so the shell does
    /// not inherit it), written only after the backgrounding is checked, so
    /// the command cannot end before Ctrl-B comes. One premise remains: the
    /// 30 s timeout passed to `wrap_spawn` (no `on_timeout`, so it kills a
    /// command still in the foreground) must not fire before
    /// `background_all`, which runs a few lines after the spawn; once
    /// backgrounded the timeout no longer applies. Once the shell has the
    /// FIFO open, however the test ends the handle closes and the read sees
    /// end of file; before that, the guard kills it on the panic path (the
    /// shell has its own process group, which the harness does not kill).
    /// The output check also rests on the shell command's 200 ms pipe drain
    /// after exit, registered with C2-6d.
    #[cfg(unix)]
    #[test]
    fn ctrl_b_backgrounds_registered_foreground_task_in_place() {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        use std::process::{Command, Stdio};

        struct KillIfLive(ShellCommand);
        impl Drop for KillIfLive {
            fn drop(&mut self) {
                if matches!(
                    self.0.status(),
                    crate::utils::shell_command::ShellCommandStatus::Running
                        | crate::utils::shell_command::ShellCommandStatus::Backgrounded
                ) {
                    self.0.kill();
                }
            }
        }

        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _writes = EnvGuard::writes("1");
        let dir =
            std::env::temp_dir().join(format!("cometix-ctrl-b-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let release = dir.join("release");
        let fifo = std::ffi::CString::new(release.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let mut holder = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&release)
            .unwrap();
        let command = format!("read -r _ < '{}'; printf ctrl-b-done", release.display());
        let task_id = crate::task::generate_task_id(crate::task::TaskType::LocalBash);
        let output = crate::utils::task::task_output::TaskOutput::new(&task_id, false);
        let mut process = Command::new("bash");
        process
            .args(["-lc", &command])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        {
            use std::os::unix::process::CommandExt as _;
            process.process_group(0);
        }
        let shell = crate::utils::shell_command::wrap_spawn(
            process.spawn().unwrap(),
            crate::tool::AbortController::default(),
            Duration::from_secs(30),
            output,
            true,
            None,
        );
        let _guard = KillIfLive(shell.clone());
        let store = AppStore::new(crate::state::app_state_store::AppState::default(), None);
        let id = register_foreground(
            LocalShellSpawnInput {
                command: command.clone(),
                description: "Ctrl-B task".to_string(),
                shell_command: shell.clone(),
                tool_use_id: Some("toolu_ctrl_b".to_string()),
                agent_id: None,
                kind: None,
            },
            &store,
        );
        assert!(has_foreground_tasks(&store.get()));
        assert!(background_all(&store));
        assert!(!has_foreground_tasks(&store.get()));
        assert_eq!(
            shell.status(),
            crate::utils::shell_command::ShellCommandStatus::Backgrounded
        );
        assert!(shell.was_backgrounded_by_user());

        // Subscribed before the release, so the completion's write is seen; a
        // task that never completes and notifies leaves the test to the
        // harness timeout.
        let (changed, changes) = std::sync::mpsc::channel::<()>();
        let _listener = store.subscribe(std::sync::Arc::new(move || {
            let _ = changed.send(());
        }));
        let queue_changes = crate::utils::message_queue_manager::subscribe_to_command_queue();
        holder.write_all(b"\n").unwrap();
        eprintln!("ctrl-b: waiting for the backgrounded task to complete and notify");
        while task_state(&id, &store).is_some_and(|task| task.status == "running" || !task.notified)
        {
            changes.recv().expect("the store subscription ended");
        }
        drop(holder);
        let _ = std::fs::remove_dir_all(&dir);
        let task = task_state(&id, &store).expect("task retained");
        assert_eq!(task.status, "completed");
        assert!(task.notified);
        assert!(
            crate::utils::task::disk_output::get_task_output(&id, 1024).contains("ctrl-b-done")
        );

        let _ = std::fs::remove_file(crate::utils::task::disk_output::get_task_output_path(&id));
        // CC `LocalShellTask.tsx:219-224`: the notification is queued after
        // `notified` is set, `later`, neither meta nor skipping slash
        // commands.
        while !crate::utils::message_queue_manager::get_command_queue()
            .iter()
            .any(|queued| queued.value.contains(&id))
        {
            queue_changes
                .recv_blocking()
                .expect("the queue subscription ended");
        }
        let notifications = crate::utils::message_queue_manager::dequeue_all_matching(|queued| {
            queued.value.contains(&id)
        });
        assert_eq!(notifications.len(), 1);
        assert_eq!(notifications[0].mode, "task-notification");
        assert_eq!(
            notifications[0].priority,
            crate::utils::message_queue_manager::QueuePriority::Later
        );
        assert!(!notifications[0].is_meta && !notifications[0].skip_slash_commands);
    }

    #[test]
    fn no_write_mode_refuses_explicit_and_in_place_backgrounding() {
        use std::process::{Command, Stdio};

        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _writes = EnvGuard::writes("0");
        let task_id = crate::task::generate_task_id(crate::task::TaskType::LocalBash);
        let output = crate::utils::task::task_output::TaskOutput::new(&task_id, false);
        let mut process = Command::new("bash");
        process
            // Still running when it is checked: thirty seconds is far past
            // what the checks take under any load the suite sees. The 30 s
            // timeout passed to `wrap_spawn` below is the same length, so
            // the premise is whichever of the two ends the command first.
            .args(["-lc", "sleep 30"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            process.process_group(0);
        }
        let shell = crate::utils::shell_command::wrap_spawn(
            process.spawn().unwrap(),
            crate::tool::AbortController::default(),
            Duration::from_secs(30),
            output,
            true,
            None,
        );
        let store = AppStore::new(crate::state::app_state_store::AppState::default(), None);
        let input = LocalShellSpawnInput {
            command: "sleep 30".to_string(),
            description: "sleep".to_string(),
            shell_command: shell.clone(),
            tool_use_id: None,
            agent_id: None,
            kind: None,
        };

        let error = spawn_shell_task(input.clone(), &store).unwrap_err();
        assert_eq!(
            error,
            crate::tools::shared::write_gate::BACKGROUND_COMMAND_DISABLED_ERROR
        );
        let id = register_foreground(input, &store);
        assert!(!background_existing_foreground_task(
            &id, &shell, "sleep", &store, None, true
        ));
        assert_eq!(
            shell.status(),
            crate::utils::shell_command::ShellCommandStatus::Running
        );

        shell.kill();
        let _ = shell.wait_result();
        shell.cleanup();
        unregister_foreground(&id, &store);
        assert!(!shell.task_output().path().exists());
    }

    fn sleeping_shell(seconds: &str) -> ShellCommand {
        use std::process::{Command, Stdio};

        let task_id = crate::task::generate_task_id(crate::task::TaskType::LocalBash);
        let output = crate::utils::task::task_output::TaskOutput::new(&task_id, false);
        let mut process = Command::new("bash");
        process
            .args(["-lc", &format!("sleep {seconds}")])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            process.process_group(0);
        }
        crate::utils::shell_command::wrap_spawn(
            process.spawn().unwrap(),
            crate::tool::AbortController::default(),
            Duration::from_secs(30),
            output,
            true,
            None,
        )
    }

    /// Kills what is still running in the store if an assertion fails first.
    struct KillOnDrop(AppStore);

    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            kill_shell_tasks::kill_running_shell_tasks_for_test(&self.0);
        }
    }

    fn input(shell: &ShellCommand) -> LocalShellSpawnInput {
        LocalShellSpawnInput {
            command: "sleep 30".to_string(),
            description: "sleep".to_string(),
            shell_command: shell.clone(),
            tool_use_id: None,
            agent_id: None,
            kind: None,
        }
    }

    /// CC `LocalShellTask.tsx:283-287`: the result handler leaves a task
    /// `killTask` already wrote as it is — no `result`, no second `endTime`,
    /// no second write.
    #[test]
    fn a_killed_task_is_left_as_kill_task_wrote_it() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _writes = EnvGuard::writes("1");
        let store = AppStore::new(crate::state::app_state_store::AppState::default(), None);
        let shell = sleeping_shell("30");
        let id = register_foreground(input(&shell), &store);
        assert!(kill_shell_tasks::kill_task(&id, &store));
        let killed = task_state(&id, &store).expect("killed task stays registered");
        assert_eq!(killed.status, "killed");
        assert!(killed.notified && killed.result.is_none());

        let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&writes);
        let _unsubscribe = store.subscribe(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        attach_result_handler(
            ResultHandler {
                task_id: id.clone(),
                description: "sleep".to_string(),
                tool_use_id: None,
                kind: None,
                agent_id: None,
                calls_unregister_cleanup: true,
            },
            shell.clone(),
            store.clone(),
        )
        .join()
        .unwrap();
        assert_eq!(task_state(&id, &store), Some(killed));
        assert_eq!(writes.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_file(shell.task_output().path());
    }

    /// CC `markTaskNotified` (`:608-615`) returns `t` once notified, which
    /// `updateTaskState` turns into "leave `prev`, notify nobody".
    #[test]
    fn marking_a_notified_task_again_writes_nothing() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _writes = EnvGuard::writes("1");
        let store = AppStore::new(crate::state::app_state_store::AppState::default(), None);
        let shell = sleeping_shell("30");
        let id = register_foreground(input(&shell), &store);
        let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&writes);
        let _unsubscribe = store.subscribe(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        mark_task_notified(&id, &store);
        mark_task_notified(&id, &store);
        assert_eq!(writes.load(Ordering::SeqCst), 1);
        kill_shell_tasks::kill_task(&id, &store);
        let _ = shell.wait_result();
        let _ = std::fs::remove_file(shell.task_output().path());
    }

    /// CC registers `killTask` as a cleanup when the task is created and
    /// unregisters it when the task is killed (`killShellTasks.ts:31`) or
    /// leaves the foreground (`:620-642`).
    #[test]
    fn kill_and_unregister_drop_the_kill_cleanup() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _writes = EnvGuard::writes("1");
        let store = AppStore::new(crate::state::app_state_store::AppState::default(), None);
        let _kill = KillOnDrop(store.clone());

        // A registration nobody has dropped yet unregisters once.
        let kept_shell = sleeping_shell("30");
        let kept = register_foreground(input(&kept_shell), &store);
        let registration = task_state(&kept, &store)
            .and_then(|task| task.unregister_cleanup)
            .expect("registered with a kill cleanup");
        assert!(registration.unregister());
        kill_shell_tasks::kill_task(&kept, &store);
        let _ = kept_shell.wait_result();

        let killed_shell = sleeping_shell("30");
        let killed = register_foreground(input(&killed_shell), &store);
        let registration = task_state(&killed, &store)
            .and_then(|task| task.unregister_cleanup)
            .expect("registered with a kill cleanup");
        kill_shell_tasks::kill_task(&killed, &store);
        assert!(!registration.unregister(), "kill_task unregistered it");
        let _ = killed_shell.wait_result();

        let finished_shell = sleeping_shell("30");
        let finished = register_foreground(input(&finished_shell), &store);
        let registration = task_state(&finished, &store)
            .and_then(|task| task.unregister_cleanup)
            .expect("registered with a kill cleanup");
        unregister_foreground(&finished, &store);
        assert!(task_state(&finished, &store).is_none());
        assert!(
            !registration.unregister(),
            "unregister_foreground unregistered it"
        );
        finished_shell.kill();
        let _ = finished_shell.wait_result();

        for shell in [kept_shell, killed_shell, finished_shell] {
            let _ = std::fs::remove_file(shell.task_output().path());
        }
    }

    /// CC's per-task `registerCleanup(() => killTask(...))` is what kills a
    /// running shell task when the process shuts down.
    #[test]
    fn shutdown_cleanups_kill_running_tasks() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _writes = EnvGuard::writes("1");
        let store = AppStore::new(crate::state::app_state_store::AppState::default(), None);
        let _kill = KillOnDrop(store.clone());
        let shell = sleeping_shell("30");
        let id = register_foreground(input(&shell), &store);
        crate::utils::cleanup_registry::run_cleanup_functions_sync();
        assert_eq!(
            task_state(&id, &store).map(|task| task.status),
            Some("killed".to_string())
        );
        let _ = shell.wait_result();
        let _ = std::fs::remove_file(shell.task_output().path());
    }

    /// The `backgroundTask`/`backgroundExistingForegroundTask` result handlers
    /// call `unregisterCleanup` (`:430`, `:579`); the `spawnShellTask` one
    /// only clears the field (`:294`).
    #[test]
    fn only_the_backgrounding_result_handlers_unregister_the_kill_cleanup() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _writes = EnvGuard::writes("1");
        let store = AppStore::new(crate::state::app_state_store::AppState::default(), None);
        let _kill = KillOnDrop(store.clone());
        for calls_unregister_cleanup in [true, false] {
            let shell = sleeping_shell("0");
            let id = register_foreground(input(&shell), &store);
            let registration = task_state(&id, &store)
                .and_then(|task| task.unregister_cleanup)
                .expect("registered with a kill cleanup");
            attach_result_handler(
                ResultHandler {
                    task_id: id.clone(),
                    description: "sleep".to_string(),
                    tool_use_id: None,
                    kind: None,
                    agent_id: None,
                    calls_unregister_cleanup,
                },
                shell.clone(),
                store.clone(),
            )
            .join()
            .unwrap();
            let task = task_state(&id, &store).expect("completed task stays registered");
            assert_eq!(task.status, "completed");
            assert!(task.unregister_cleanup.is_none());
            // Still registered unless the handler unregistered it.
            assert_eq!(registration.unregister(), !calls_unregister_cleanup);
            let _ = std::fs::remove_file(shell.task_output().path());
            crate::utils::message_queue_manager::dequeue_all_matching(|queued| {
                queued.value.contains(&id)
            });
        }
    }

    /// Rust-only: a second spawn of the same command (the timeout callback
    /// racing the tool thread) gets the first spawn's task.
    #[test]
    fn a_second_spawn_of_one_command_reuses_the_first_task() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _writes = EnvGuard::writes("1");
        let store = AppStore::new(crate::state::app_state_store::AppState::default(), None);
        let _kill = KillOnDrop(store.clone());
        let shell = sleeping_shell("30");
        let id = spawn_shell_task(input(&shell), &store).expect("first spawn");
        let first = task_state(&id, &store).expect("spawned task");
        assert_eq!(spawn_shell_task(input(&shell), &store), Ok(id.clone()));
        assert_eq!(task_state(&id, &store), Some(first));
        kill_shell_tasks::kill_task(&id, &store);
        let _ = shell.wait_result();
        let _ = std::fs::remove_file(shell.task_output().path());
        crate::utils::message_queue_manager::dequeue_all_matching(|queued| {
            queued.value.contains(&id)
        });
    }
}
