//! Low-level shell command execution for hooks.
//! Maps to: CC `utils/hooks.ts:747-1340#execCommandHook`.
//!
//! User-authorized structural decomposition: CC keeps this executor in its
//! ~5k-line hook monolith; Rust keeps the same setup/execution owner here.
//!
//! Partial slice: this owner currently covers the existing command/plugin/env
//! setup, POSIX-compatible spawn, timeout, cancellation, and captured result.
//! CC's shell selection, Windows Git Bash/PowerShell paths, skill context,
//! async/prompt protocol, safe-cwd fallback, and diagnostics remain deferred.

use super::CommandExecResult;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Default timeout for hook commands (seconds).
/// Maps to: CC's per-hook timeout or 30s default.
pub const DEFAULT_HOOK_TIMEOUT_SECS: u64 = 30;

/// Timeout for status line commands (much shorter).
/// Maps to: CC STATUS_LINE_TIMEOUT_MS = 5000.
pub const STATUSLINE_TIMEOUT_MS: u64 = 5_000;

/// Maps to: CC `SESSION_END_HOOK_TIMEOUT_MS_DEFAULT` (`utils/hooks.ts:175`).
const SESSION_END_HOOK_TIMEOUT_MS_DEFAULT: u64 = 1_500;

/// Maps to: CC `getSessionEndHookTimeoutMs()` (`utils/hooks.ts:176-182`):
/// `CLAUDE_CODE_SESSIONEND_HOOKS_TIMEOUT_MS` when it parses (`parseInt`, base
/// 10) to a positive finite number, else the 1.5s default. Each of CC's
/// SessionEnd runs takes it as each hook's default timeout and as the budget
/// for the whole run (`gracefulShutdown.ts:412`, `REPL.tsx:2397`,
/// `clear/conversation.ts:68`), the latter as `AbortSignal.timeout`
/// ([`crate::tool::AbortController::timeout`]).
pub fn get_session_end_hook_timeout_ms() -> u64 {
    use crate::utils::process_env::JsTruthy;
    let parsed = crate::utils::process_env::var("CLAUDE_CODE_SESSIONEND_HOOKS_TIMEOUT_MS")
        .truthy()
        .map_or(f64::NAN, |raw| {
            crate::utils::string_utils::js_parse_int(&raw, Some(10))
        });
    if parsed.is_finite() && parsed > 0.0 {
        parsed as u64
    } else {
        SESSION_END_HOOK_TIMEOUT_MS_DEFAULT
    }
}

/// Execute a shell command with JSON stdin and capture output.
/// Maps to: CC `utils/hooks.ts:747-1340#execCommandHook`.
///
/// - `command`: shell command string
/// - `json_input`: JSON payload piped to stdin
/// - `timeout`: maximum execution time
/// - `env_vars`: additional environment variables for the subprocess
/// - `plugin_root` / `plugin_id`: configured-hook substitution and environment context
/// - `abort_controller`: Rust carrier for CC's required `AbortSignal`; `None`
///   is retained only for callers that do not yet carry hook cancellation
///
/// Returns captured stdout/stderr and exit status. Dropping the pending process
/// future on timeout or cancellation drops a `kill_on_drop(true)` child.
/// Maps to: CC `executeHookCallback` (hooks.ts:4840-4890) — invoke an
/// SDK-registered callback hook and project its HookJSONOutput. The value was
/// already validated against `hook_json_output_schema` on the print leg
/// (`createHookCallback`'s sendRequest), and callback errors were mapped to
/// `{}` there, so a projection miss degrades to the empty output.
pub async fn exec_callback_hook(
    callback: &crate::schemas::hooks::HookCallback,
    json_input: &str,
    tool_use_id: Option<String>,
) -> crate::services::hooks::parsing::HookJsonOutput {
    let input: serde_json::Value =
        serde_json::from_str(json_input).unwrap_or(serde_json::Value::Null);
    let value = (callback.callback)(input, tool_use_id).await;
    serde_json::from_value(value).unwrap_or_default()
}

/// Resolves once CC's `createCombinedAbortSignal(abort, { timeoutMs })`
/// would abort: `abort` aborts, or `timeout` passes, whichever is first.
/// The timer and the listener are set by this call, as CC sets them before
/// it runs the hook (`hooks.ts:4758`, `:3088-3091`).
///
/// It stands in for awaiting that signal; `createCombinedAbortSignal` itself
/// (`utils/combinedAbortSignal.ts`) is not ported (`docs/MODULE_MAP.tsv`).
pub(super) fn combined_signal_fires(
    abort: Option<&crate::tool::AbortController>,
    timeout: Duration,
) -> impl std::future::Future<Output = ()> + Send + 'static {
    let timed_out = futures_timer::Delay::new(timeout);
    let aborted: futures::future::BoxFuture<'static, ()> = match abort {
        None => Box::pin(std::future::pending()),
        Some(abort) => {
            let (abort_tx, abort_rx) = futures::channel::oneshot::channel::<()>();
            let abort_tx = std::sync::Mutex::new(Some(abort_tx));
            // Dropped once the race is over: CC's `cleanup()` removing the
            // listener. A signal that aborted before the listener went in
            // drops the sender, which resolves the receiver all the same.
            let listener = abort.add_abort_listener(move |_| {
                if let Some(abort_tx) = abort_tx
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                {
                    let _ = abort_tx.send(());
                }
            });
            Box::pin(async move {
                let _listener = listener;
                let _ = abort_rx.await;
            })
        }
    };
    async move {
        futures::future::select(aborted, timed_out).await;
    }
}

/// Maps to: CC `executeFunctionHook` (`utils/hooks.ts:4740-4838`).
///
/// The hook's timeout and the caller's signal are raced here, as
/// `exec_command_hook` races them, instead of through
/// `createCombinedAbortSignal` (not ported). A Rust callback returns `bool`
/// and cannot reject, so CC's `catch` arm for a throwing callback
/// (`:4806-4837`, past the cancellation check) has nothing to catch.
///
/// Drop point (PORTING.md A6): when the timeout or the signal wins, the
/// callback's future is dropped, so a callback still waiting is cancelled at
/// its next await. CC only rejects the outer promise there (`:4774-4787`) and
/// the callback's own promise runs on. The two agree only for callbacks that
/// finish on their first poll, which every registrant's does
/// (`hook_helpers.rs`, `utils/swarm/teammate_init.rs`) — their bodies hold no
/// await. A callback that does await must be safe to cancel, or move its work
/// onto a detached task first.
pub async fn execute_function_hook(
    hook: &crate::utils::hooks::session_hooks::FunctionHook,
    messages: &std::sync::Arc<[crate::types::message::Message]>,
    timeout_ms: u64,
    abort: Option<&crate::tool::AbortController>,
) -> super::HookResult {
    use super::{HookBlockingError, HookOutcome, HookResult};
    use crate::schemas::hooks::RegisteredHook;

    let registered = || Some(RegisteredHook::Function(hook.clone()));
    let cancelled = || HookResult {
        outcome: HookOutcome::Cancelled,
        hook: registered(),
        ..Default::default()
    };

    // `:4757`.
    let callback_timeout_ms = hook.timeout.unwrap_or(timeout_ms);

    // `:4763-4770`: "Check if already aborted".
    if abort.is_some_and(crate::tool::AbortController::is_aborted) {
        return cancelled();
    }

    let stopped = combined_signal_fires(abort, Duration::from_millis(callback_timeout_ms));

    // `:4772-4787`: the callback against the combined signal; a timeout or
    // abort rejects with "Function hook cancelled", which `:4810-4819` turns
    // into `cancelled`.
    let callback = (hook.callback)(std::sync::Arc::clone(messages));
    match futures::future::select(callback, std::pin::pin!(stopped)).await {
        // `:4792-4797`.
        futures::future::Either::Left((true, _)) => HookResult {
            outcome: HookOutcome::Success,
            hook: registered(),
            ..Default::default()
        },
        // `:4798-4805`.
        futures::future::Either::Left((false, _)) => HookResult {
            blocking_error: Some(HookBlockingError {
                blocking_error: hook.error_message.clone(),
                command: "function".to_string(),
            }),
            outcome: HookOutcome::Blocking,
            hook: registered(),
            ..Default::default()
        },
        futures::future::Either::Right(_) => cancelled(),
    }
}

/// Maps to: CC `utils/hooks.ts:2165-2179` — a function hook reached
/// `executeHooks` without the `messages` it needs.
pub fn function_hook_without_messages(
    hook: &crate::utils::hooks::session_hooks::FunctionHook,
    hook_name: &str,
    tool_use_id: &str,
    hook_event: super::HookEvent,
) -> super::HookResult {
    super::HookResult {
        hook: Some(crate::schemas::hooks::RegisteredHook::Function(
            hook.clone(),
        )),
        message: Some(crate::types::message::AttachmentMessage::new(
            crate::utils::attachments::Attachment::HookErrorDuringExecution {
                content: "Messages not provided for function hook".to_string(),
                hook_name: hook_name.to_string(),
                tool_use_id: tool_use_id.to_string(),
                hook_event: hook_event.as_str().to_string(),
                command: None,
                duration_ms: None,
            },
        )),
        outcome: super::HookOutcome::NonBlockingError,
        ..Default::default()
    }
}

/// Maps to: CC `utils/hooks.ts:3172-3186` — the `output` of the result
/// `executeHooksOutsideREPL` reports for a function hook, with
/// `command: 'function'` and `succeeded: false`.
pub const FUNCTION_HOOK_OUTSIDE_REPL_OUTPUT: &str =
    "Internal error: function hook executed outside REPL context";

/// Maps to: CC `utils/hooks.ts:3174-3178` — the `logError` that goes with
/// [`FUNCTION_HOOK_OUTSIDE_REPL_OUTPUT`].
pub fn log_function_hook_outside_repl(hook_event: super::HookEvent) {
    crate::utils::log::log_error(crate::utils::log::LogError::new(format!(
        "Function hook reached executeHooksOutsideREPL for {}. Function hooks should only be used in REPL context (Stop hooks).",
        hook_event.as_str()
    )));
}

pub async fn exec_command_hook(
    command: &str,
    json_input: &str,
    timeout: Duration,
    mut env_vars: Vec<(String, String)>,
    plugin_root: Option<&str>,
    plugin_id: Option<&str>,
    abort_controller: Option<&crate::tool::AbortController>,
) -> CommandExecResult {
    if abort_controller.is_some_and(crate::tool::AbortController::is_aborted) {
        return CommandExecResult {
            stdout: String::new(),
            stderr: "Hook cancelled".to_string(),
            status: -1,
            aborted: true,
        };
    }

    let execution = async move {
        // CC `hooks.ts:813-816`: `CLAUDE_PROJECT_DIR` is the stable project
        // root, not the worktree path — entering a worktree never moves it —
        // read before the plugin setup.
        let project_dir = crate::bootstrap::state::get_project_root();

        // Maps to CC `execCommandHook` plugin setup (`utils/hooks.ts:801-904`).
        // Plugin variables are substituted before user-config values so values
        // containing `${CLAUDE_PLUGIN_ROOT}` remain opaque. Plugin env entries are
        // appended after caller env and therefore win on duplicate keys, matching
        // CC's object-spread override order.
        //
        // Partial: orphaned-root preflight, Windows path conversion, and
        // `getPluginDataDir`'s mkdir side effect remain outside this read-only
        // plugin slice.
        let mut command = command.to_string();
        if let Some(plugin_root) = plugin_root {
            command = command.replace("${CLAUDE_PLUGIN_ROOT}", plugin_root);
            env_vars.push(("CLAUDE_PLUGIN_ROOT".to_string(), plugin_root.to_string()));

            if let Some(plugin_id) = plugin_id {
                let data_path =
                    crate::utils::plugins::plugin_directories::plugin_data_dir_path(plugin_id)
                        .display()
                        .to_string();
                command = command.replace("${CLAUDE_PLUGIN_DATA}", &data_path);
                env_vars.push(("CLAUDE_PLUGIN_DATA".to_string(), data_path));

                let options =
                    crate::utils::plugins::plugin_options_storage::load_plugin_options(plugin_id);
                command = match crate::utils::plugins::plugin_options_storage::substitute_user_config_variables(
                    &command,
                    &options,
                ) {
                    Ok(command) => command,
                    Err(error) => {
                        return CommandExecResult {
                            stdout: String::new(),
                            stderr: format!("Failed to run: {error}"),
                            status: 1,
                            aborted: false,
                        };
                    }
                };
                for key in options.keys() {
                    let reference = format!("${{user_config.{key}}}");
                    let rendered = crate::utils::plugins::plugin_options_storage::substitute_user_config_variables(
                        &reference,
                        &options,
                    )
                    .expect("a loaded plugin-option key resolves itself");
                    let env_key = key
                        .chars()
                        .map(|character| {
                            if character.is_ascii_alphanumeric() || character == '_' {
                                character.to_ascii_uppercase()
                            } else {
                                '_'
                            }
                        })
                        .collect::<String>();
                    env_vars.push((format!("CLAUDE_PLUGIN_OPTION_{env_key}"), rendered));
                }
            }
        }

        // Keep the platform shell carrier inside the sole source-named
        // executor; no compatibility wrapper or second execution function owns
        // any part of `execCommandHook` setup.
        #[cfg(windows)]
        let mut shell = {
            let mut shell = tokio::process::Command::new("cmd");
            shell.kill_on_drop(true).args(["/C", command.as_str()]);
            shell
        };
        // CC spawns with `shell: true`, which is `/bin/sh` off Windows
        // (`hooks.ts:975-977`).
        #[cfg(not(windows))]
        let mut shell = {
            let mut shell = tokio::process::Command::new("/bin/sh");
            shell.kill_on_drop(true).args(["-c", command.as_str()]);
            shell
        };
        // CC hooks.ts:882-885: `{ ...subprocessEnv(), CLAUDE_PROJECT_DIR:
        // toHookPath(projectDir) }`, set here for every caller; the caller's and
        // the plugin variables in `env_vars` go over it.
        crate::utils::subprocess_env::apply_subprocess_env(&mut shell);
        // Not converted: `toHookPath`'s Windows POSIX conversion is not ported.
        shell.env("CLAUDE_PROJECT_DIR", project_dir);
        let mut child = match shell
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .envs(env_vars)
            .spawn()
        {
            Ok(child) => child,
            Err(e) => {
                return CommandExecResult {
                    stdout: String::new(),
                    stderr: format!("Failed to spawn hook command: {e}"),
                    status: -1,
                    aborted: false,
                };
            }
        };

        // CC `child.stdin.write(jsonInput + '\n', 'utf8')` (`hooks.ts:1210`),
        // then close stdin before draining output and waiting. The newline is
        // load-bearing (`:1001-1005`): without it a hook's `read -r line`
        // returns 1 at EOF, so `if read -r line; then …` skips its branch.
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(json_input.as_bytes()).await;
            let _ = stdin.write_all(b"\n").await;
            drop(stdin);
        }

        let mut stdout = child.stdout.take();
        let mut stderr = child.stderr.take();
        let run = async move {
            let read_stdout = async move {
                let mut bytes = Vec::new();
                if let Some(stdout) = stdout.as_mut() {
                    let _ = stdout.read_to_end(&mut bytes).await;
                }
                bytes
            };
            let read_stderr = async move {
                let mut bytes = Vec::new();
                if let Some(stderr) = stderr.as_mut() {
                    let _ = stderr.read_to_end(&mut bytes).await;
                }
                bytes
            };
            let (stdout_buf, stderr_buf, status) =
                tokio::join!(read_stdout, read_stderr, child.wait());
            (stdout_buf, stderr_buf, status, child)
        };

        let timeout_fut = async {
            futures_timer::Delay::new(timeout).await;
        };

        let pinned_run = std::pin::pin!(run);
        let pinned_timeout = std::pin::pin!(timeout_fut);

        match futures::future::select(pinned_run, pinned_timeout).await {
            futures::future::Either::Left(((stdout_buf, stderr_buf, status, _child), _)) => {
                CommandExecResult {
                    stdout: String::from_utf8_lossy(&stdout_buf).to_string(),
                    stderr: String::from_utf8_lossy(&stderr_buf).to_string(),
                    status: status.map(|s| s.code().unwrap_or(-1)).unwrap_or(-1),
                    aborted: false,
                }
            }
            futures::future::Either::Right((_, run_fut)) => {
                // Timeout: the child is inside the still-pending run future.
                // Dropping run_fut drops the child, which sends SIGKILL on Unix.
                drop(run_fut);
                CommandExecResult {
                    stdout: String::new(),
                    stderr: "Hook command timed out".to_string(),
                    status: -1,
                    aborted: true,
                }
            }
        }
    };

    let Some(abort_controller) = abort_controller else {
        return execution.await;
    };
    let wait_for_abort = async {
        while !abort_controller.is_aborted() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let execution = std::pin::pin!(execution);
    let wait_for_abort = std::pin::pin!(wait_for_abort);
    match futures::future::select(execution, wait_for_abort).await {
        futures::future::Either::Left((result, _)) => result,
        futures::future::Either::Right(((), execution)) => {
            // The pending execution owns the child. Dropping it preserves the
            // existing kill-on-drop cancellation behavior.
            drop(execution);
            CommandExecResult {
                stdout: String::new(),
                stderr: "Hook cancelled".to_string(),
                status: -1,
                aborted: true,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK};

    /// CC `getSessionEndHookTimeoutMs()` (`utils/hooks.ts:176-182`):
    /// `parseInt(raw, 10)` of a truthy value, kept when finite and positive.
    #[test]
    fn session_end_hook_timeout_reads_the_env_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (raw, expected) in [
            (None, 1_500),
            (Some(""), 1_500),
            (Some("3000"), 3_000),
            (Some(" 2500ms"), 2_500),
            (Some("0"), 1_500),
            (Some("-5"), 1_500),
            (Some("0x10"), 1_500),
            (Some("soon"), 1_500),
        ] {
            let _env = match raw {
                Some(raw) => EnvVarGuard::set("CLAUDE_CODE_SESSIONEND_HOOKS_TIMEOUT_MS", raw),
                None => EnvVarGuard::unset("CLAUDE_CODE_SESSIONEND_HOOKS_TIMEOUT_MS"),
            };
            assert_eq!(get_session_end_hook_timeout_ms(), expected, "{raw:?}");
        }
    }

    #[tokio::test]
    async fn echo_command_captures_stdout() {
        let result = exec_command_hook(
            "echo hello",
            "{}",
            Duration::from_secs(5),
            vec![],
            None,
            None,
            None,
        )
        .await;
        assert_eq!(result.status, 0);
        assert_eq!(result.stdout.trim(), "hello");
        assert!(!result.aborted);
    }

    /// CC writes the input with a trailing newline (`hooks.ts:1210`), so a
    /// hook's `read -r line` succeeds (`:1001-1005`); without it `read`
    /// returns 1 at EOF and the branch below would exit 7.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn the_input_ends_with_a_newline_so_read_succeeds() {
        let result = exec_command_hook(
            r#"if read -r line; then printf '%s' "$line"; else exit 7; fi"#,
            r#"{"hook_event_name":"Stop"}"#,
            Duration::from_secs(5),
            vec![],
            None,
            None,
            None,
        )
        .await;
        assert_eq!(result.status, 0, "{result:?}");
        assert_eq!(result.stdout, r#"{"hook_event_name":"Stop"}"#);
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn drains_large_stdout_and_stderr_concurrently() {
        // The loop takes seconds under load, so the hook's timeout is set past
        // any run: a deadlock in the draining leaves the test to the harness
        // timeout instead of racing a product timer.
        eprintln!("hook drain: waiting for the hook's 40000 lines");
        let result = exec_command_hook(
            "i=0; while [ $i -lt 20000 ]; do echo stdout; echo stderr >&2; i=$((i+1)); done",
            "{}",
            Duration::from_secs(24 * 60 * 60),
            vec![],
            None,
            None,
            None,
        )
        .await;
        assert_eq!(result.status, 0);
        assert!(result.stdout.len() > 100_000);
        assert!(result.stderr.len() > 100_000);
    }

    #[tokio::test]
    async fn timeout_kills_process() {
        let result = exec_command_hook(
            "sleep 60",
            "{}",
            Duration::from_millis(100),
            vec![],
            None,
            None,
            None,
        )
        .await;
        assert!(result.aborted);
        assert_eq!(result.status, -1);
    }

    #[tokio::test]
    async fn pre_aborted_signal_does_not_spawn_hook_process() {
        let controller = crate::tool::AbortController::default();
        controller.abort();
        let marker = std::env::temp_dir().join(format!(
            "cometix-pre-aborted-hook-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let result = exec_command_hook(
            &format!("touch '{}'", marker.display()),
            "{}",
            Duration::from_secs(5),
            vec![],
            None,
            None,
            Some(&controller),
        )
        .await;

        assert!(result.aborted);
        assert_eq!(result.stderr, "Hook cancelled");
        assert!(!marker.exists());
    }

    // The command is POSIX shell; Windows hooks run under `cmd`.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn abort_signal_cancels_hook_process() {
        let controller = crate::tool::AbortController::default();
        let abort = controller.clone();
        let marker = std::env::temp_dir().join(format!(
            "cometix-running-hook-{}",
            uuid::Uuid::new_v4().simple()
        ));
        // Aborted once the hook's process is running: the marker is what that
        // process leaves, with nothing to wait on, so it is polled for.
        let started = marker.clone();
        tokio::spawn(async move {
            eprintln!("hook abort: waiting for the hook's process to start");
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            abort.abort();
            eprintln!("hook abort: aborted; waiting for the hook to return");
        });
        // Only the abort can end the command within the harness timeout; one
        // left by a regression ends on its own. `exec` makes the sleep the
        // process the abort kills.
        let result = exec_command_hook(
            &format!("touch '{}'; exec sleep 600", marker.display()),
            "{}",
            Duration::from_secs(24 * 60 * 60),
            vec![],
            None,
            None,
            Some(&controller),
        )
        .await;
        let _ = std::fs::remove_file(&marker);
        assert!(result.aborted);
        assert_eq!(result.stderr, "Hook cancelled");
    }

    /// The exact bytes CC writes: the JSON and one newline (`hooks.ts:1210`).
    #[tokio::test]
    async fn json_input_piped_to_stdin_as_exact_bytes() {
        let json_input = r#"{"key":"value"}"#;
        let result = exec_command_hook(
            "cat",
            json_input,
            Duration::from_secs(5),
            vec![],
            None,
            None,
            None,
        )
        .await;
        assert_eq!(result.status, 0);
        assert_eq!(result.stdout, format!("{json_input}\n"));
    }

    #[tokio::test]
    async fn env_vars_passed_to_subprocess() {
        let result = exec_command_hook(
            "echo $HOOK_TEST_VAR",
            "{}",
            Duration::from_secs(5),
            vec![("HOOK_TEST_VAR".to_string(), "works".to_string())],
            None,
            None,
            None,
        )
        .await;
        assert_eq!(result.status, 0);
        assert_eq!(result.stdout.trim(), "works");
    }

    /// Maps to: CC `hooks.ts:813-816,882-885` — `CLAUDE_PROJECT_DIR` is
    /// `getProjectRoot()`, which entering a worktree (the original cwd) and
    /// a `cd` inside it (the cwd) leave alone.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn claude_project_dir_is_the_project_root_inside_a_worktree() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _project = PinnedProjectDir::at("/workspace/project");
        crate::bootstrap::state::set_original_cwd("/workspace/project/.claude/worktrees/feature");
        crate::bootstrap::state::set_cwd_state("/workspace/project/.claude/worktrees/feature/src");

        let result = exec_command_hook(
            r#"printf '%s' "$CLAUDE_PROJECT_DIR""#,
            "{}",
            Duration::from_secs(5),
            vec![],
            None,
            None,
            None,
        )
        .await;

        assert_eq!(result.status, 0, "{}", result.stderr);
        assert_eq!(result.stdout, "/workspace/project");
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn plugin_substitution_and_environment_match_official_exec_setup() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let plugin_root = std::env::temp_dir().join(format!(
            "cometix-hook-plugin-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&plugin_root).unwrap();
        let plugin_root = plugin_root.display().to_string();
        let plugin_id = format!("demo-{}@marketplace", uuid::Uuid::new_v4().simple());
        let plugin_data =
            crate::utils::plugins::plugin_directories::plugin_data_dir_path(&plugin_id)
                .display()
                .to_string();
        let result = exec_command_hook(
            r#"printf '%s\n%s\n%s\n%s\n' '${CLAUDE_PLUGIN_ROOT}' "$CLAUDE_PLUGIN_ROOT" '${CLAUDE_PLUGIN_DATA}' "$CLAUDE_PLUGIN_DATA""#,
            "{}",
            Duration::from_secs(5),
            vec![
                ("CLAUDE_PLUGIN_ROOT".to_string(), "stale-root".to_string()),
                ("CLAUDE_PLUGIN_DATA".to_string(), "stale-data".to_string()),
            ],
            Some(&plugin_root),
            Some(&plugin_id),
            None,
        )
        .await;

        assert_eq!(result.status, 0, "{}", result.stderr);
        assert_eq!(
            result.stdout.lines().collect::<Vec<_>>(),
            vec![
                plugin_root.as_str(),
                plugin_root.as_str(),
                plugin_data.as_str(),
                plugin_data.as_str(),
            ]
        );
        let _ = std::fs::remove_dir_all(plugin_root);
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn plugin_options_are_substituted_after_plugin_paths_and_override_base_env() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let config_root = std::env::temp_dir().join(format!(
            "cometix-hook-config-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config_root).unwrap();
        let plugin_id = format!("options-{}@marketplace", uuid::Uuid::new_v4().simple());
        let settings = serde_json::json!({
            "pluginConfigs": {
                (plugin_id.clone()): {
                    "options": {
                        "opaque": "${CLAUDE_PLUGIN_ROOT}",
                        "count": 42
                    }
                }
            }
        });
        std::fs::write(
            config_root.join("settings.json"),
            serde_json::to_vec(&settings).unwrap(),
        )
        .unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_root);

        let plugin_root = std::env::temp_dir().display().to_string();
        let result = exec_command_hook(
            r#"printf '%s\n%s\n%s\n' '${user_config.opaque}' "$CLAUDE_PLUGIN_OPTION_OPAQUE" "$CLAUDE_PLUGIN_OPTION_COUNT""#,
            "{}",
            Duration::from_secs(5),
            vec![(
                "CLAUDE_PLUGIN_OPTION_OPAQUE".to_string(),
                "stale".to_string(),
            )],
            Some(&plugin_root),
            Some(&plugin_id),
            None,
        )
        .await;

        let _ = std::fs::remove_dir_all(config_root);
        assert_eq!(result.status, 0, "{}", result.stderr);
        assert_eq!(
            result.stdout.lines().collect::<Vec<_>>(),
            vec!["${CLAUDE_PLUGIN_ROOT}", "${CLAUDE_PLUGIN_ROOT}", "42"]
        );
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn abort_argument_uses_the_same_plugin_setup_path() {
        let plugin_root = std::env::temp_dir().display().to_string();
        let controller = crate::tool::AbortController::default();
        let result = exec_command_hook(
            r#"printf '%s\n%s\n' '${CLAUDE_PLUGIN_ROOT}' "$CLAUDE_PLUGIN_ROOT""#,
            "{}",
            Duration::from_secs(5),
            vec![],
            Some(&plugin_root),
            None,
            Some(&controller),
        )
        .await;

        assert_eq!(result.status, 0, "{}", result.stderr);
        assert_eq!(
            result.stdout.lines().collect::<Vec<_>>(),
            vec![plugin_root.as_str(), plugin_root.as_str()]
        );
    }
}
