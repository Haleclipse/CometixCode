//! Low-level shell command execution for hooks.
//! Maps to: CC `utils/hooks.ts:747-1340#execCommandHook`.
//!
//! User-authorized structural decomposition: CC keeps this executor in its
//! ~5k-line hook monolith; Rust keeps the same setup/execution owner here.
//!
//! Partial slice: this owner covers the command/plugin/env setup, the safe
//! cwd, the POSIX-compatible spawn, timeout, cancellation, the async protocol
//! (config `async`/`asyncRewake` and a first line of `{"async":true}`) and the
//! captured result. CC's shell selection, Windows Git Bash/PowerShell paths,
//! skill context, the prompt-request protocol and diagnostics remain deferred,
//! as do the hook events of a synchronous hook (`emitHookStarted` at the
//! callers, `startHookProgressInterval` at `hooks.ts:1172-1177`; no executor
//! here emits them, and only tests register a hook event handler). A kill is
//! CC's tree kill (`ShellCommand.ts:337-343`), see
//! `AsyncHookProcessHandle::kill_with_code`.

use super::CommandExecResult;
use crate::utils::hooks::async_hook_registry::{AsyncHookJsonOutput, AsyncHookProcessHandle};
use std::time::Duration;

/// Maps to: CC `ShellCommand.ts:50` `SIGTERM`, the code a timed-out command
/// settles with (`#handleTimeout` → `#doKill(SIGTERM)`).
const SIGTERM_EXIT: i32 = 143;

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

/// Maps to: CC `executeHookCallback` (hooks.ts:4840-4890) — invoke an
/// SDK-registered callback hook and project its HookJSONOutput. The value was
/// already validated against `hook_json_output_schema` on the print leg
/// (`createHookCallback`'s sendRequest), and callback errors were mapped to
/// `{}` there, so a projection miss degrades to the empty output.
///
/// Under the signal both CC executors build for a callback:
/// `createCombinedAbortSignal(signal, { timeoutMs: hook.timeout ?
/// hook.timeout * 1000 : timeoutMs })` (`:2147-2152`, `:3087-3091`; a zero
/// timeout is falsy), `timeout_ms` being the executor's `timeoutMs`. Once it
/// fires the SDK's callback answers `{}` (`structuredIO.ts:661-686`, after
/// `sendRequest` rejects, `:483-506`); its request leaves the pending map as
/// CC's `finally` takes it out (`cli/structured_io.rs`). Deviation: CC also
/// tells the host with a `control_cancel_request`; the port's callback takes
/// no signal, so the host is not told.
///
/// CC only awaits the callback (`:4864-4870`) and it is the SDK callback that
/// heeds the signal; here the race cuts the SDK callback
/// (`structured_io.rs` `create_hook_callback`) off. The internal callbacks
/// ignore the signal (`sessionFileAccessHooks.ts:145-148` takes `_signal`),
/// so they are awaited to the end, an aborted signal or not, as CC's await
/// runs them.
///
/// Returns the projection the executors read, and the answer as given, which
/// CC checks for the event it names and prints when it rejects it
/// (`parsing::rejected_callback_output`).
pub async fn exec_callback_hook(
    callback: &crate::schemas::hooks::HookCallback,
    json_input: &str,
    tool_use_id: Option<String>,
    signal: Option<&crate::tool::AbortController>,
    timeout_ms: u64,
) -> (
    crate::services::hooks::parsing::HookJsonOutput,
    serde_json::Value,
) {
    let empty = || (Default::default(), serde_json::json!({}));
    if callback.internal {
        let input: serde_json::Value =
            serde_json::from_str(json_input).unwrap_or(serde_json::Value::Null);
        let value = (callback.callback)(input, tool_use_id).await;
        return (
            serde_json::from_value(value.clone()).unwrap_or_default(),
            value,
        );
    }
    // CC `sendRequest` throws `Request aborted` before it writes anything
    // (`structuredIO.ts:483-485`), and the callback answers `{}`: a signal
    // that already aborted sends the host nothing.
    if signal.is_some_and(crate::tool::AbortController::is_aborted) {
        return empty();
    }
    let input: serde_json::Value =
        serde_json::from_str(json_input).unwrap_or(serde_json::Value::Null);
    // Past `setTimeout`'s 2^31-1 ms Node fires after 1 ms; per ENV_REDESIGN
    // D9 such a value takes the default, as `hook_timeout_ms` does.
    let timeout = callback
        .timeout
        .filter(|&seconds| seconds > 0)
        .map(|seconds| seconds.saturating_mul(1000))
        .filter(|&ms| ms <= i32::MAX as u64)
        .unwrap_or(timeout_ms);
    let stopped = combined_signal_fires(signal, Duration::from_millis(timeout));
    let run = (callback.callback)(input, tool_use_id);
    match futures::future::select(run, std::pin::pin!(stopped)).await {
        futures::future::Either::Left((value, _)) => (
            serde_json::from_value(value.clone()).unwrap_or_default(),
            value,
        ),
        futures::future::Either::Right(_) => empty(),
    }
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

/// A prompt, agent or http hook this build does not run yet. The load leaves
/// them out, so nothing gets here until it lets them through.
pub fn log_unwired_hook(hook: &crate::schemas::hooks::HookCommand, event: super::HookEvent) {
    crate::utils::debug::log_for_debugging(&format!(
        "Skipping {} hook for {}: this build does not run it",
        hook.hook_type(),
        event.as_str()
    ));
}

/// Maps to: CC `utils/hooks.ts:3174-3178` — the `logError` that goes with
/// [`FUNCTION_HOOK_OUTSIDE_REPL_OUTPUT`].
pub fn log_function_hook_outside_repl(hook_event: super::HookEvent) {
    crate::utils::log::log_error(crate::utils::log::LogError::new(format!(
        "Function hook reached executeHooksOutsideREPL for {}. Function hooks should only be used in REPL context (Stop hooks).",
        hook_event.as_str()
    )));
}

/// Execute a hook's shell command with JSON stdin and capture its output.
/// Maps to: CC `utils/hooks.ts:747-1340#execCommandHook`.
///
/// - `hook`: the command hook (CC's `hook`): its command, its own timeout and
///   its `async`/`asyncRewake` flags
/// - `hook_event` / `hook_name`: what a backgrounded hook is registered under
/// - `json_input`: JSON payload piped to stdin
/// - `timeout`: the caller's budget, which CC combines with the caller's
///   signal (`createCombinedAbortSignal`) before it calls this
/// - `env_vars`: additional environment variables for the subprocess
/// - `plugin_root` / `plugin_id`: configured-hook substitution and environment context
/// - `abort_controller`: Rust carrier for CC's required `AbortSignal`; `None`
///   is retained only for callers that do not yet carry hook cancellation
/// - `force_sync_execution`: CC's `forceSyncExecution` — an async hook is
///   waited for instead of backgrounded. CC's only caller passing `true` is
///   `--init-only` (`main.tsx:3645-3646`), through the SessionStart and Setup
///   batches; every other caller passes `false`.
///
/// The child is driven from threads of its own (see `spawn_hook_process`), so
/// a hook moved to the background outlives the query runtime that started it,
/// as CC's process outlives the generator. A timeout, an abort, or this future
/// being dropped kills the child and returns at once; a grandchild still
/// holding the pipes is not waited for.
#[allow(clippy::too_many_arguments)]
pub async fn exec_command_hook(
    hook: &crate::schemas::hooks::BashCommandHook,
    hook_event: &str,
    hook_name: &str,
    json_input: &str,
    timeout: Duration,
    mut env_vars: Vec<(String, String)>,
    plugin_root: Option<&str>,
    plugin_id: Option<&str>,
    abort_controller: Option<&crate::tool::AbortController>,
    force_sync_execution: bool,
) -> CommandExecResult {
    if abort_controller.is_some_and(crate::tool::AbortController::is_aborted) {
        return CommandExecResult {
            stdout: String::new(),
            stderr: "Hook cancelled".to_string(),
            status: 1,
            aborted: true,
            backgrounded: false,
        };
    }

    {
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
        let mut command = hook.command.clone();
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
                            backgrounded: false,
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
            let mut shell = std::process::Command::new("cmd");
            shell.args(["/C", command.as_str()]);
            shell
        };
        // CC spawns with `shell: true`, which is `/bin/sh` off Windows
        // (`hooks.ts:975-977`).
        #[cfg(not(windows))]
        let mut shell = {
            let mut shell = std::process::Command::new("/bin/sh");
            shell.args(["-c", command.as_str()]);
            shell
        };
        // CC hooks.ts:882-885: `{ ...subprocessEnv(), CLAUDE_PROJECT_DIR:
        // toHookPath(projectDir) }`, set here for every caller; the caller's and
        // the plugin variables in `env_vars` go over it.
        crate::utils::subprocess_env::apply_subprocess_env_std(&mut shell);
        // Not converted: `toHookPath`'s Windows POSIX conversion is not ported.
        shell.env("CLAUDE_PROJECT_DIR", project_dir);

        // CC `:927-936`: the hook runs in `getCwd()`, or in the original cwd
        // when that directory is gone (a removed agent worktree).
        let hook_cwd = crate::utils::cwd::get_cwd();
        let safe_cwd = if hook_cwd.exists() {
            hook_cwd
        } else {
            crate::utils::debug::log_for_debugging_with_level(
                &format!(
                    "Hooks: cwd {} not found, falling back to original cwd",
                    hook_cwd.display()
                ),
                crate::utils::debug::DebugLogLevel::Warn,
            );
            crate::bootstrap::state::get_original_cwd()
        };
        shell
            .current_dir(safe_cwd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .envs(env_vars);

        // CC `:877-879`: the hook's own timeout, the one its `ShellCommand`
        // holds (`:989`), apart from the caller's budget.
        let hook_timeout_ms = hook.timeout_ms(super::env::TOOL_HOOK_EXECUTION_TIMEOUT_MS);
        // CC's caller makes the id (`:2199`); the executors here emit no hook
        // events of their own, so it is made where the registry needs it.
        let hook_id = uuid::Uuid::new_v4().to_string();

        // CC `child.stdin.write(jsonInput + '\n', 'utf8')` then `end()`
        // (`hooks.ts:1006-1007`, `:1210-1213`). The newline is load-bearing
        // (`:1001-1005`): without it a hook's `read -r line` returns 1 at EOF,
        // so `if read -r line; then …` skips its branch.
        let mut stdin = json_input.as_bytes().to_vec();
        stdin.push(b'\n');
        let process = AsyncHookProcessHandle::running();
        let pid = match spawn_hook_process(shell, stdin, &process) {
            Ok(pid) => pid,
            // CC `:1286-1310`: the child's `error` event rejects the race and
            // the catch reports it.
            Err(error) => {
                return CommandExecResult {
                    stdout: String::new(),
                    stderr: format!("Error occurred while executing hook command: {error}"),
                    status: 1,
                    aborted: false,
                    backgrounded: false,
                };
            }
        };
        let process_id = format!("async_hook_{pid}");
        // Until the hook is backgrounded, leaving this function — on a
        // timeout, an abort, or this future being dropped (PORTING.md A6) —
        // kills the child, as dropping the old `kill_on_drop` child did.
        let mut foreground = ForegroundProcess(Some(process.clone()));

        // CC `:995-1031`: a config-async hook goes to the background as soon
        // as its input is written. CC backgrounds it in the tick that spawned
        // it, where `background()` cannot find it finished; the threads here
        // may already have collected a fast exit, so this path does not ask.
        let async_rewake = hook.async_rewake == Some(true);
        if (hook.is_async == Some(true) || async_rewake) && !force_sync_execution {
            crate::utils::debug::log_for_debugging(&format!(
                "Hooks: Config-based async hook, backgrounding process {process_id}"
            ));
            execute_in_background(BackgroundHook {
                process_id: process_id.clone(),
                hook_id: hook_id.clone(),
                process: process.clone(),
                async_response: AsyncHookJsonOutput {
                    async_timeout: Some(hook_timeout_ms),
                },
                hook_event,
                hook_name,
                command: &hook.command,
                async_rewake,
                plugin_id,
                hook_timeout_ms,
                from_config: true,
            });
            foreground.0 = None;
            return CommandExecResult {
                backgrounded: true,
                ..Default::default()
            };
        }

        // CC races the output against the caller's signal combined with its
        // budget (`:2196`, `:1262-1283`); that signal kills the child through
        // `ShellCommand`'s abort listener (`ShellCommand.ts:186-193`).
        let mut stopped = std::pin::pin!(combined_signal_fires(abort_controller, timeout));
        let mut initial_response_checked = false;
        loop {
            let changed = process.changed();
            // CC `:1115-1162`: only the first line is parsed, once it holds a
            // `}`, so a hook that writes more before this sees its output is
            // still backgrounded. The reader records the output as it stood at
            // the chunk that completed that line, which CC's `data` handler
            // checks synchronously; later chunks are not part of what it
            // resolves with.
            if !initial_response_checked {
                use crate::utils::string_utils::JsTrim;
                if let Some((response_stdout, first_line)) = process.first_response() {
                    let first_line = first_line.js_trim();
                    initial_response_checked = true;
                    crate::utils::debug::log_for_debugging(&format!(
                        "Hooks: Checking first line for async: {first_line}"
                    ));
                    match crate::utils::json::parse_json_value(first_line) {
                        // CC `isAsyncHookJSONOutput`: `json.async === true`.
                        Ok(parsed)
                            if parsed.get("async") == Some(&serde_json::Value::Bool(true)) =>
                        {
                            if force_sync_execution {
                                crate::utils::debug::log_for_debugging(
                                    "Hooks: Detected async hook but forceSyncExecution is true, waiting for completion",
                                );
                            } else {
                                crate::utils::debug::log_for_debugging(&format!(
                                    "Hooks: Detected async hook, backgrounding process {process_id}"
                                ));
                                // `asyncTimeout || 15000` (`AsyncHookRegistry.ts:
                                // 51`): a zero falls back to the default.
                                let async_timeout = parsed
                                    .get("asyncTimeout")
                                    .and_then(serde_json::Value::as_f64)
                                    .filter(|timeout| *timeout != 0.0)
                                    .map(|timeout| timeout as u64);
                                if execute_in_background(BackgroundHook {
                                    process_id: process_id.clone(),
                                    hook_id: hook_id.clone(),
                                    process: process.clone(),
                                    async_response: AsyncHookJsonOutput { async_timeout },
                                    hook_event,
                                    hook_name,
                                    command: &hook.command,
                                    async_rewake: false,
                                    plugin_id,
                                    hook_timeout_ms,
                                    from_config: false,
                                }) {
                                    foreground.0 = None;
                                    // CC `asyncResolve({stdout, stderr, output,
                                    // status: 0})`: the output so far, which
                                    // the caller reads as the async response.
                                    return CommandExecResult {
                                        stdout: response_stdout,
                                        stderr: process.raw_stderr(),
                                        status: 0,
                                        aborted: false,
                                        backgrounded: false,
                                    };
                                }
                            }
                        }
                        Ok(_) => crate::utils::debug::log_for_debugging(
                            "Hooks: Initial response is not async, continuing normal processing",
                        ),
                        Err(error) => crate::utils::debug::log_for_debugging(&format!(
                            "Hooks: Failed to parse initial response as JSON: {error}"
                        )),
                    }
                }
            }
            if process.closed() {
                break;
            }
            // On a timeout or an abort, `foreground` kills the child as this
            // returns. Deviation: the output so far is not returned — CC's
            // kill settles through `close` with it (`:1231-1258`); here a
            // descendant that left the tree before the kill may hold the pipes
            // open, so there may be no `close` to wait for. CC's outside-REPL
            // callers report the fixed text this returns (`:3300-3307`).
            if let futures::future::Either::Right(_) =
                futures::future::select(changed, stopped.as_mut()).await
            {
                return CommandExecResult {
                    stdout: String::new(),
                    stderr: "Hook cancelled".to_string(),
                    status: 1,
                    aborted: true,
                    backgrounded: false,
                };
            }
        }

        // CC `:1226-1260`: `close`, after the exit and the end of both
        // streams, settles with `code ?? 1`.
        CommandExecResult {
            stdout: process.raw_stdout(),
            stderr: process.raw_stderr(),
            status: process.close_code().unwrap_or(1),
            aborted: false,
            backgrounded: false,
        }
    }
}

/// How often the exit of a hook's child is looked for, as
/// `utils/shell_command.rs` polls its commands.
const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Spawns `shell` and drives the child on threads of its own: one writes
/// `stdin` and closes it, one reads each pipe into `process`, and one collects
/// the exit. Returns the child's pid.
///
/// The threads belong to no runtime, as CC's child belongs to the process: a
/// hook moved to the background outlives the query runtime that started it,
/// and a hook run while a runtime is being torn down (the SessionEnd hooks of
/// print's shutdown) is not dropped with it.
fn spawn_hook_process(
    mut shell: std::process::Command,
    stdin: Vec<u8>,
    process: &AsyncHookProcessHandle,
) -> std::io::Result<u32> {
    let mut child = shell.spawn()?;
    let pid = child.id();
    process.record_spawn(pid);

    // Written beside the reads, so a hook that writes before it reads is never
    // blocked on a full pipe. A write error is dropped: CC's write promise
    // resolves before the stream can reject it (`hooks.ts:1201-1215`).
    if let Some(mut child_stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            use std::io::Write as _;
            let _ = child_stdin.write_all(&stdin);
        });
    }

    let open_streams = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(2));
    spawn_pipe_reader(child.stdout.take(), process, false, &open_streams);
    spawn_pipe_reader(child.stderr.take(), process, true, &open_streams);

    let process = process.clone();
    std::thread::spawn(move || {
        loop {
            if let Some(status) = process.try_reap(&mut child) {
                let (code, close_code) = exit_codes(&status);
                process.record_exit(code, close_code);
                break;
            }
            std::thread::sleep(EXIT_POLL_INTERVAL);
        }
    });
    Ok(pid)
}

/// Reads `pipe` into `process` until its end, or until the output is released;
/// the last of the two streams to end records it.
fn spawn_pipe_reader(
    pipe: Option<impl std::io::Read + Send + 'static>,
    process: &AsyncHookProcessHandle,
    is_stderr: bool,
    open_streams: &std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    let process = process.clone();
    let open_streams = std::sync::Arc::clone(open_streams);
    let end_stream = move |process: &AsyncHookProcessHandle| {
        if open_streams.fetch_sub(1, std::sync::atomic::Ordering::AcqRel) == 1 {
            process.record_streams_ended();
        }
    };
    let Some(mut pipe) = pipe else {
        end_stream(&process);
        return;
    };
    std::thread::spawn(move || {
        // libuv reads a pipe up to 64 KiB at a time, so this is the largest
        // chunk a CC `data` event carries. The size is observable: the task
        // output keeps lines per chunk (`TaskOutput.ts:207-254`).
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            match pipe.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let chunk = &buffer[..read];
                    let wanted = if is_stderr {
                        process.append_stderr(chunk)
                    } else {
                        process.append_stdout(chunk)
                    };
                    if !wanted {
                        break;
                    }
                }
            }
        }
        // Dropping the pipe here closes it for a writer still holding it.
        drop(pipe);
        process.end_stream(is_stderr);
        end_stream(&process);
    });
}

/// Kills a hook's child when the caller stops waiting on it without having
/// backgrounded it, and releases its output.
struct ForegroundProcess(Option<AsyncHookProcessHandle>);

impl Drop for ForegroundProcess {
    fn drop(&mut self) {
        if let Some(process) = self.0.take() {
            process.abandon();
        }
    }
}

/// CC's two readings of an exit: `ShellCommand`'s `#exitHandler`
/// (`code ?? (signal === 'SIGTERM' ? 144 : 1)`, `ShellCommand.ts:195-203`; `1`
/// on an `error`) and the executor's `close` handler (`code ?? 1`,
/// `hooks.ts:1232`).
fn exit_codes(status: &std::io::Result<std::process::ExitStatus>) -> (i32, i32) {
    let Ok(status) = status else {
        return (1, 1);
    };
    if let Some(code) = status.code() {
        return (code, code);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if status.signal() == Some(libc::SIGTERM) {
            return (144, 1);
        }
    }
    (1, 1)
}

/// CC `executeInBackground`'s parameters (`hooks.ts:184-204`).
struct BackgroundHook<'a> {
    process_id: String,
    hook_id: String,
    process: AsyncHookProcessHandle,
    async_response: AsyncHookJsonOutput,
    hook_event: &'a str,
    hook_name: &'a str,
    command: &'a str,
    async_rewake: bool,
    plugin_id: Option<&'a str>,
    /// The hook's own timeout (`hooks.ts:877-879`), which an `asyncRewake`
    /// hook keeps.
    hook_timeout_ms: u64,
    /// Backgrounded for its configuration rather than for its first line;
    /// see the registry branch below.
    from_config: bool,
}

/// Maps to: CC `executeInBackground` (`utils/hooks.ts:184-260`).
fn execute_in_background(background: BackgroundHook<'_>) -> bool {
    use crate::utils::hooks::async_hook_registry::{
        RegisterPendingAsyncHookParams, register_pending_async_hook,
    };
    let BackgroundHook {
        process_id,
        hook_id,
        process,
        async_response,
        hook_event,
        hook_name,
        command,
        async_rewake,
        plugin_id,
        hook_timeout_ms,
        from_config,
    } = background;

    if async_rewake {
        // CC `:205-243`: an `asyncRewake` hook bypasses the registry. It is
        // not backgrounded, so its `ShellCommand` keeps its own timeout
        // (`ShellCommand.ts:274-278`; only `background()` clears it). The
        // caller's combined signal is detached once this returns (`cleanup()`
        // at `hooks.ts:2462`, `:3299`), so an abort no longer reaches it —
        // CC's comment says Escape kills it, its code does not. On exit code
        // 2 the hook wakes the model through a task notification. Watched
        // from a thread of its own, like the child, so no runtime's teardown
        // drops the notification.
        let hook_name = hook_name.to_string();
        let hook_event = hook_event.to_string();
        std::thread::spawn(move || {
            let timeout = Duration::from_millis(hook_timeout_ms);
            let started = std::time::Instant::now();
            let code = loop {
                if let Some(code) = process.exit_code() {
                    break code;
                }
                if started.elapsed() >= timeout {
                    process.kill_with_code(SIGTERM_EXIT);
                    continue;
                }
                std::thread::sleep(EXIT_POLL_INTERVAL);
            };
            // CC `:216-219`: the result settles on the exit while output may
            // still be pending, so it yields to I/O once before reading. Here
            // the streams get up to 200 ms to end, as `utils/shell_command.rs`
            // drains after an exit.
            let drain_deadline = std::time::Instant::now() + Duration::from_millis(200);
            while !process.closed() && std::time::Instant::now() < drain_deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            let stdout = process.stdout();
            let stderr = process.stderr();
            process.cleanup();
            crate::utils::hooks::hook_events::emit_hook_response(
                crate::utils::hooks::hook_events::HookResponseEvent {
                    hook_id,
                    hook_name: hook_name.clone(),
                    hook_event,
                    output: format!("{stdout}{stderr}"),
                    stdout: stdout.clone(),
                    stderr: stderr.clone(),
                    exit_code: Some(code),
                    outcome: if code == 0 {
                        crate::utils::hooks::hook_events::HookResponseOutcome::Success
                    } else {
                        crate::utils::hooks::hook_events::HookResponseOutcome::Error
                    },
                },
            );
            if code == 2 {
                // CC `${stderr || stdout}`.
                let detail = if stderr.is_empty() { &stdout } else { &stderr };
                let mut notification = crate::utils::message_queue_manager::QueuedCommand::new(
                    crate::utils::messages::wrap_in_system_reminder(&format!(
                        "Stop hook blocking error from command \"{hook_name}\": {detail}"
                    )),
                    "task-notification",
                );
                // `enqueuePendingNotification`'s `priority ?? 'later'`.
                notification.priority = crate::utils::message_queue_manager::QueuePriority::Later;
                crate::utils::message_queue_manager::enqueue_pending_notification(notification);
            }
        });
        return true;
    }

    // CC `:246-249`: `shellCommand.background(processId)` fails unless the
    // command is still running. Backgrounding also drops its timeout and its
    // abort listener (`ShellCommand.ts:349-353`) — nothing watches this one
    // any more but the registry — and sends its output to disk. A
    // config-async hook reaches this in the tick that spawned it in CC, where
    // it is always running; one the threads here already saw exit is
    // registered all the same, its output sent to disk as CC's would be.
    if !process.background() {
        if !from_config {
            return false;
        }
        process.spill_output();
    }
    register_pending_async_hook(RegisterPendingAsyncHookParams {
        process_id,
        hook_id,
        async_response,
        hook_name: hook_name.to_string(),
        hook_event: hook_event.to_string(),
        command: command.to_string(),
        shell_command: Some(process),
        tool_name: None,
        plugin_id: plugin_id.map(str::to_string),
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK};

    fn hook(command: &str) -> crate::schemas::hooks::BashCommandHook {
        crate::schemas::hooks::BashCommandHook {
            command: command.to_string(),
            ..Default::default()
        }
    }

    /// A shell step that waits for `gate` to exist (at most 30 s), so the
    /// test decides when the hook goes on rather than racing a sleep.
    #[cfg(not(windows))]
    fn wait_for_gate(gate: &std::path::Path) -> String {
        format!(
            "i=0; while [ ! -e '{}' ] && [ $i -lt 600 ]; do sleep 0.05; i=$((i+1)); done",
            gate.display()
        )
    }

    /// A path under the temp directory for a gate or a pid file.
    fn temp_path(label: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "cometix-hook-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ))
    }

    /// The pid a hook wrote to `path` (`echo $$` / `echo $!`), polled for
    /// until the write lands; a hook that never writes it leaves the test to
    /// the harness timeout.
    #[cfg(not(windows))]
    async fn read_pid(path: &std::path::Path) -> i32 {
        loop {
            if let Some(pid) = std::fs::read_to_string(path)
                .ok()
                .and_then(|text| text.trim().parse().ok())
            {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Resolves once `pid` is gone: `kill(pid, 0)` fails with `ESRCH` once
    /// the process exited and was reaped. The processes these tests wait on
    /// would otherwise outlive the harness's three-minute limit, so one left
    /// running fails the test there.
    #[cfg(not(windows))]
    async fn wait_for_exit(pid: i32) {
        loop {
            // SAFETY: signal 0 only checks that the process exists.
            if unsafe { libc::kill(pid, 0) } == -1
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The registry's responses, polled for until a backgrounded hook has
    /// finished and is delivered.
    #[cfg(not(windows))]
    async fn delivered_async_hook_responses()
    -> Vec<crate::utils::hooks::async_hook_registry::AsyncHookResponse> {
        loop {
            let responses =
                crate::utils::hooks::async_hook_registry::check_for_async_hook_responses().await;
            if !responses.is_empty() {
                return responses;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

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

    #[cfg(not(windows))]
    #[tokio::test]
    async fn drains_large_stdout_and_stderr_concurrently() {
        // The loop takes seconds under load, so the hook's timeout is set past
        // any run: a deadlock in the draining leaves the test to the harness
        // timeout instead of racing a product timer.
        eprintln!("hook drain: waiting for the hook's 40000 lines");
        let result = exec_command_hook(
            &hook("i=0; while [ $i -lt 20000 ]; do echo stdout; echo stderr >&2; i=$((i+1)); done"),
            "Stop",
            "Stop",
            "{}",
            Duration::from_secs(24 * 60 * 60),
            vec![],
            None,
            None,
            None,
            false,
        )
        .await;
        assert_eq!(result.status, 0);
        assert!(result.stdout.len() > 100_000);
        assert!(result.stderr.len() > 100_000);
    }

    #[tokio::test]
    async fn timeout_kills_process() {
        let result = exec_command_hook(
            &hook("sleep 60"),
            "Stop",
            "Stop",
            "{}",
            Duration::from_millis(100),
            vec![],
            None,
            None,
            None,
            false,
        )
        .await;
        assert!(result.aborted);
        assert_eq!(result.status, 1);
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
            &hook(&format!("touch '{}'; exec sleep 600", marker.display())),
            "Stop",
            "Stop",
            "{}",
            Duration::from_secs(24 * 60 * 60),
            vec![],
            None,
            None,
            Some(&controller),
            false,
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
            &hook("cat"),
            "Stop",
            "Stop",
            json_input,
            Duration::from_secs(5),
            vec![],
            None,
            None,
            None,
            false,
        )
        .await;
        assert_eq!(result.status, 0);
        assert_eq!(result.stdout, format!("{json_input}\n"));
    }

    #[tokio::test]
    async fn env_vars_passed_to_subprocess() {
        let result = exec_command_hook(
            &hook("echo $HOOK_TEST_VAR"),
            "Stop",
            "Stop",
            "{}",
            Duration::from_secs(5),
            vec![("HOOK_TEST_VAR".to_string(), "works".to_string())],
            None,
            None,
            None,
            false,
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
        // The hook runs in the cwd (`:927-936`), so the worktree and the
        // directory inside it exist; the project root need not.
        let worktree = std::env::temp_dir().join(format!(
            "cometix-hook-worktree-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(worktree.join("src")).unwrap();
        crate::bootstrap::state::set_original_cwd(&worktree);
        crate::bootstrap::state::set_cwd_state(worktree.join("src"));

        let result = exec_command_hook(
            &hook(r#"printf '%s' "$CLAUDE_PROJECT_DIR""#),
            "Stop",
            "Stop",
            "{}",
            Duration::from_secs(5),
            vec![],
            None,
            None,
            None,
            false,
        )
        .await;

        let _ = std::fs::remove_dir_all(&worktree);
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
            &hook(
                r#"printf '%s\n%s\n%s\n%s\n' '${CLAUDE_PLUGIN_ROOT}' "$CLAUDE_PLUGIN_ROOT" '${CLAUDE_PLUGIN_DATA}' "$CLAUDE_PLUGIN_DATA""#,
            ),
            "Stop",
            "Stop",
            "{}",
            Duration::from_secs(5),
            vec![
                ("CLAUDE_PLUGIN_ROOT".to_string(), "stale-root".to_string()),
                ("CLAUDE_PLUGIN_DATA".to_string(), "stale-data".to_string()),
            ],
            Some(&plugin_root),
            Some(&plugin_id),
            None,
            false,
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
            &hook(
                r#"printf '%s\n%s\n%s\n' '${user_config.opaque}' "$CLAUDE_PLUGIN_OPTION_OPAQUE" "$CLAUDE_PLUGIN_OPTION_COUNT""#,
            ),
            "Stop",
            "Stop",
            "{}",
            Duration::from_secs(5),
            vec![(
                "CLAUDE_PLUGIN_OPTION_OPAQUE".to_string(),
                "stale".to_string(),
            )],
            Some(&plugin_root),
            Some(&plugin_id),
            None,
            false,
        )
        .await;

        let _ = std::fs::remove_dir_all(config_root);
        assert_eq!(result.status, 0, "{}", result.stderr);
        assert_eq!(
            result.stdout.lines().collect::<Vec<_>>(),
            vec!["${CLAUDE_PLUGIN_ROOT}", "${CLAUDE_PLUGIN_ROOT}", "42"]
        );
    }

    /// CC `hooks.ts:1115-1162`: a first line of `{"async":true}` backgrounds
    /// the hook, which resolves with `status: 0` and the output as it stood
    /// at the chunk that completed that line; the registry takes it with the
    /// default timeout (`AsyncHookRegistry.ts:51`, `asyncTimeout || 15000`).
    /// The `{"async":true}` before the chunk's first newline is not a recent
    /// line (`TaskOutput.ts:207-254`), so the delivered stdout starts with the
    /// line after it.
    ///
    /// The two lines must reach the pipe in one write for "same chunk" to be
    /// part of that chunk: `/bin/sh`'s `printf` flushes per line on a pipe, so
    /// a reader can wake between its writes (CC would then resolve with the
    /// first line alone too). `cat` copies the here-document in one write.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_first_line_of_async_true_backgrounds_with_the_output_so_far_like_official() {
        use crate::utils::hooks::async_hook_registry::{
            DEFAULT_ASYNC_HOOK_TIMEOUT_MS, clear_all_async_hooks, get_pending_async_hooks,
        };
        clear_all_async_hooks();
        let gate = temp_path("first-line-gate");
        let result = exec_command_hook(
            &hook(&format!(
                "cat <<'EOF'\n{{\"async\":true}}\nsame chunk\nEOF\n{}; echo later",
                wait_for_gate(&gate)
            )),
            "PostToolUse",
            "PostToolUse:Bash",
            "{}",
            Duration::from_secs(600),
            vec![],
            None,
            None,
            None,
            false,
        )
        .await;
        assert!(!result.backgrounded);
        assert!(!result.aborted);
        assert_eq!(result.status, 0);
        assert_eq!(result.stdout, "{\"async\":true}\nsame chunk\n");
        assert_eq!(result.stderr, "");
        let pending = get_pending_async_hooks();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].process_id.starts_with("async_hook_"));
        assert_eq!(pending[0].hook_event, "PostToolUse");
        assert_eq!(pending[0].timeout, DEFAULT_ASYNC_HOOK_TIMEOUT_MS);

        std::fs::write(&gate, "").unwrap();
        let responses = delivered_async_hook_responses().await;
        let _ = std::fs::remove_file(&gate);
        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0].exit_code, Some(0));
        assert!(
            responses[0]
                .stdout
                .starts_with("same chunk\nOutput truncated (0KB total"),
            "{}",
            responses[0].stdout
        );
    }

    /// CC `TaskOutput.ts:207-254`, `:282-295`: once a hook is backgrounded
    /// its stdout is the recent lines and the truncation notice, and a chunk
    /// keeps only lines a newline opens. A config-`async` hook whose one chunk
    /// is `{"systemMessage":"x"}\n` therefore delivers `{}` (CC loses it the
    /// same way); one whose chunk is `x\n{"systemMessage":"x"}` delivers the
    /// message.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_background_hook_delivers_only_lines_a_newline_opened_like_official() {
        use crate::utils::hooks::async_hook_registry::{
            clear_all_async_hooks, get_pending_async_hooks,
        };
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let project = crate::utils::test_env::TempProjectDir::with_files(&[]);
        // The notice names the output file only when it is written.
        let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _history = EnvVarGuard::unset("CLAUDE_CODE_SKIP_PROMPT_HISTORY");
        let _tmp = EnvVarGuard::set("CLAUDE_CODE_TMPDIR", project.path());
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        clear_all_async_hooks();

        for (printed, expected_response, expected_tail) in [
            (r#"{"systemMessage":"x"}\n"#, serde_json::json!({}), ""),
            (
                r#"x\n{"systemMessage":"x"}"#,
                serde_json::json!({"systemMessage": "x"}),
                "{\"systemMessage\":\"x\"}\n",
            ),
        ] {
            let gate = project
                .path()
                .join(format!("gate-{}", uuid::Uuid::new_v4().simple()));
            // `cat` copies the file in one write, which the reader takes as
            // one chunk; `printf` writes a pipe line by line.
            let output = gate.with_extension("output");
            std::fs::write(&output, printed.replace("\\n", "\n")).unwrap();
            let async_hook = crate::schemas::hooks::BashCommandHook {
                command: format!("cat '{}'; {}", output.display(), wait_for_gate(&gate)),
                is_async: Some(true),
                ..Default::default()
            };
            let result = exec_command_hook(
                &async_hook,
                "PostToolUse",
                "PostToolUse:Bash",
                "{}",
                Duration::from_secs(600),
                vec![],
                None,
                None,
                None,
                false,
            )
            .await;
            assert!(result.backgrounded, "{printed}");
            let pending = get_pending_async_hooks();
            assert_eq!(pending.len(), 1, "{printed}");
            let pid = pending[0]
                .process_id
                .strip_prefix("async_hook_")
                .expect("an async hook's process id")
                .to_string();
            let path =
                crate::utils::task::disk_output::get_task_output_path(&format!("hook_{pid}"));
            // The chunk reaches the output file after the task output took
            // its lines, so the hook is let go only once it is there: its
            // exit cannot be collected before its output was read.
            let written = printed.replace("\\n", "\n");
            while std::fs::read_to_string(&path).ok().as_deref() != Some(written.as_str()) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            std::fs::write(&gate, "").unwrap();

            let responses = delivered_async_hook_responses().await;
            assert_eq!(responses.len(), 1, "{printed}");
            assert_eq!(responses[0].response, expected_response, "{printed}");
            assert_eq!(
                responses[0].stdout,
                format!(
                    "{expected_tail}Output truncated (0KB total). Full output saved to: {}",
                    path.display()
                ),
                "{printed}"
            );
            assert_eq!(responses[0].stderr, "", "{printed}");
        }
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
    }

    /// CC `hooks.ts:205-243`: an `asyncRewake` hook bypasses the registry,
    /// and on exit code 2 enqueues a `task-notification` (priority `later`,
    /// `enqueuePendingNotification`'s default) carrying
    /// `Stop hook blocking error from command "<hookName>": ${stderr || stdout}`
    /// in a system reminder.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn an_async_rewake_hook_exiting_two_enqueues_a_task_notification_like_official() {
        use crate::utils::message_queue_manager::{
            QueuePriority, TEST_QUEUE_LOCK, clear_command_queue, get_command_queue,
            subscribe_to_command_queue,
        };
        let _queue_lock = TEST_QUEUE_LOCK.lock().unwrap();
        clear_command_queue();
        crate::utils::hooks::async_hook_registry::clear_all_async_hooks();
        let queue_changed = subscribe_to_command_queue();

        let rewake = crate::schemas::hooks::BashCommandHook {
            command: "echo bad >&2; exit 2".to_string(),
            async_rewake: Some(true),
            ..Default::default()
        };
        let result = exec_command_hook(
            &rewake,
            "Stop",
            "Stop",
            "{}",
            Duration::from_secs(600),
            vec![],
            None,
            None,
            None,
            false,
        )
        .await;
        assert!(result.backgrounded);
        assert!(crate::utils::hooks::async_hook_registry::get_pending_async_hooks().is_empty());

        queue_changed
            .recv()
            .await
            .expect("the queue subscription stays open");
        let queue = get_command_queue();
        assert_eq!(queue.len(), 1);
        assert_eq!(
            queue[0].value,
            "<system-reminder>\nStop hook blocking error from command \"Stop\": bad\n\n</system-reminder>"
        );
        assert_eq!(queue[0].mode, "task-notification");
        assert_eq!(queue[0].priority, QueuePriority::Later);
        clear_command_queue();
    }

    /// CC `hooks.ts:205-243`, `ShellCommand.ts:274-278`: an `asyncRewake`
    /// hook is not backgrounded, so it keeps its own timeout; timed out it
    /// settles with `SIGTERM` (143), which is not 2, so nothing is enqueued.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn an_async_rewake_hook_past_its_timeout_settles_with_143_and_enqueues_nothing() {
        use crate::utils::hooks::hook_events::{
            HookExecutionEvent, HookResponseOutcome, clear_hook_event_state,
            register_hook_event_handler, set_all_hook_events_enabled,
        };
        use crate::utils::message_queue_manager::{
            TEST_QUEUE_LOCK, clear_command_queue, get_command_queue_length,
        };
        let _queue_lock = TEST_QUEUE_LOCK.lock().unwrap();
        clear_command_queue();
        clear_hook_event_state();
        set_all_hook_events_enabled(true);
        let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
        let handler: crate::utils::hooks::hook_events::HookEventHandler =
            std::sync::Arc::new(move |event: HookExecutionEvent| {
                let _ = events.send(event);
            });
        register_hook_event_handler(Some(handler));

        // `sleep 5` outlasts the one-second timeout; a hook that is not
        // killed exits 0 and fails the code check below.
        let rewake = crate::schemas::hooks::BashCommandHook {
            command: "sleep 5".to_string(),
            timeout: Some(1.0),
            async_rewake: Some(true),
            ..Default::default()
        };
        let result = exec_command_hook(
            &rewake,
            "Stop",
            "Stop",
            "{}",
            Duration::from_secs(600),
            vec![],
            None,
            None,
            None,
            false,
        )
        .await;
        assert!(result.backgrounded);

        let response = loop {
            match received.recv().await.expect("the handler stays registered") {
                HookExecutionEvent::Response(response) => break response,
                _ => continue,
            }
        };
        clear_hook_event_state();
        assert_eq!(response.hook_event, "Stop");
        assert_eq!(response.exit_code, Some(143));
        assert_eq!(response.outcome, HookResponseOutcome::Error);
        // The notification would be enqueued right after this event.
        assert_eq!(get_command_queue_length(), 0);
    }

    /// CC `hooks.ts:205-243`: the caller's signal is detached once an
    /// `asyncRewake` hook is handed off (`cleanup()` at `:2462`), so aborting
    /// the turn does not kill it — it still finishes and wakes the model.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn an_async_rewake_hook_survives_the_turn_being_aborted_like_official() {
        use crate::utils::message_queue_manager::{
            TEST_QUEUE_LOCK, clear_command_queue, get_command_queue, subscribe_to_command_queue,
        };
        let _queue_lock = TEST_QUEUE_LOCK.lock().unwrap();
        clear_command_queue();
        let queue_changed = subscribe_to_command_queue();
        let controller = crate::tool::AbortController::default();
        let gate = temp_path("rewake-gate");

        let rewake = crate::schemas::hooks::BashCommandHook {
            command: format!("{}; echo late >&2; exit 2", wait_for_gate(&gate)),
            async_rewake: Some(true),
            ..Default::default()
        };
        let result = exec_command_hook(
            &rewake,
            "Stop",
            "Stop",
            "{}",
            Duration::from_secs(600),
            vec![],
            None,
            None,
            Some(&controller),
            false,
        )
        .await;
        assert!(result.backgrounded);
        controller.abort();
        std::fs::write(&gate, "").unwrap();

        queue_changed
            .recv()
            .await
            .expect("the queue subscription stays open");
        let _ = std::fs::remove_file(&gate);
        let queue = get_command_queue();
        assert_eq!(queue.len(), 1);
        assert!(
            queue[0]
                .value
                .contains("Stop hook blocking error from command \"Stop\": late\n"),
            "{}",
            queue[0].value
        );
        clear_command_queue();
    }

    /// CC `hooks.ts:927-936`: the hook runs in `getCwd()`, or in the original
    /// cwd when that directory is gone (a removed agent worktree).
    #[cfg(not(windows))]
    #[tokio::test]
    async fn the_hook_runs_in_the_cwd_or_the_original_cwd_once_it_is_gone_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let project = crate::utils::test_env::TempProjectDir::with_files(&[
            ("sub/keep", ""),
            ("gone/keep", ""),
        ]);
        // `-P`: the physical directory, as the pinned project path is.
        let pwd_hook = hook("pwd -P");
        let pwd = || {
            exec_command_hook(
                &pwd_hook,
                "Stop",
                "Stop",
                "{}",
                Duration::from_secs(30),
                vec![],
                None,
                None,
                None,
                false,
            )
        };

        let sub = project.path().join("sub");
        crate::bootstrap::state::set_cwd_state(sub.clone());
        let result = pwd().await;
        assert_eq!(result.status, 0, "{}", result.stderr);
        assert_eq!(result.stdout, format!("{}\n", sub.display()));

        let gone = project.path().join("gone");
        crate::bootstrap::state::set_cwd_state(gone.clone());
        std::fs::remove_dir_all(&gone).unwrap();
        let result = pwd().await;
        assert_eq!(result.status, 0, "{}", result.stderr);
        assert_eq!(result.stdout, format!("{}\n", project.path().display()));
    }

    /// CC `hooks.ts:1226-1260`: `close` settles with `code ?? 1`, so a shell
    /// a signal ends closes with 1 — SIGTERM included, which `ShellCommand`
    /// alone reads as 144.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_hook_ended_by_a_signal_closes_with_status_one_like_official() {
        for command in ["kill -9 $$", "kill -TERM $$"] {
            let result = exec_command_hook(
                &hook(command),
                "Stop",
                "Stop",
                "{}",
                Duration::from_secs(30),
                vec![],
                None,
                None,
                None,
                false,
            )
            .await;
            assert_eq!(result.status, 1, "{command}");
            assert!(!result.aborted, "{command}");
        }
    }

    /// CC `hooks.ts:1286-1310`: a child that cannot start rejects the race
    /// and the catch reports `Error occurred while executing hook command:
    /// <message>` with status 1. The spawn fails here because neither the cwd
    /// nor the original cwd it falls back to exists.
    #[tokio::test]
    async fn a_hook_that_cannot_start_reports_the_error_with_status_one_like_official() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _missing = PinnedProjectDir::at(temp_path("missing-cwd"));
        let result = exec_command_hook(
            &hook("true"),
            "Stop",
            "Stop",
            "{}",
            Duration::from_secs(30),
            vec![],
            None,
            None,
            None,
            false,
        )
        .await;
        assert!(
            result
                .stderr
                .starts_with("Error occurred while executing hook command: "),
            "{}",
            result.stderr
        );
        assert_eq!(result.status, 1);
        assert_eq!(result.stdout, "");
        assert!(!result.aborted);
        assert!(!result.backgrounded);
    }

    /// CC `ShellCommand.ts:337-343` (`#doKill`): a timeout, an abort, and
    /// the caller dropping the hook's future each kill the shell. `exec`
    /// makes the shell the `sleep`, which would outlive the harness's limit.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn timeout_abort_and_a_dropped_caller_each_kill_the_hook_shell() {
        let command = |pid_file: &std::path::Path| {
            hook(&format!(
                "echo $$ > '{}'; exec sleep 300",
                pid_file.display()
            ))
        };

        // Timeout.
        let pid_file = temp_path("timeout-pid");
        let timed_out = command(&pid_file);
        let result = exec_command_hook(
            &timed_out,
            "Stop",
            "Stop",
            "{}",
            Duration::from_secs(5),
            vec![],
            None,
            None,
            None,
            false,
        )
        .await;
        assert!(result.aborted);
        let pid = read_pid(&pid_file).await;
        let _ = std::fs::remove_file(&pid_file);
        wait_for_exit(pid).await;

        // Abort, once the shell is running.
        let pid_file = temp_path("abort-pid");
        let aborted = command(&pid_file);
        let controller = crate::tool::AbortController::default();
        let abort = controller.clone();
        let (result, pid) = futures::future::join(
            exec_command_hook(
                &aborted,
                "Stop",
                "Stop",
                "{}",
                Duration::from_secs(600),
                vec![],
                None,
                None,
                Some(&controller),
                false,
            ),
            async {
                let pid = read_pid(&pid_file).await;
                abort.abort();
                pid
            },
        )
        .await;
        let _ = std::fs::remove_file(&pid_file);
        assert!(result.aborted);
        wait_for_exit(pid).await;

        // The caller drops the future once the shell is running.
        let pid_file = temp_path("dropped-pid");
        let dropped = command(&pid_file);
        let pid = {
            let running = std::pin::pin!(exec_command_hook(
                &dropped,
                "Stop",
                "Stop",
                "{}",
                Duration::from_secs(600),
                vec![],
                None,
                None,
                None,
                false,
            ));
            let started = std::pin::pin!(read_pid(&pid_file));
            match futures::future::select(running, started).await {
                futures::future::Either::Left(_) => {
                    panic!("the hook returned before the caller dropped it")
                }
                futures::future::Either::Right((pid, _running)) => pid,
            }
        };
        let _ = std::fs::remove_file(&pid_file);
        wait_for_exit(pid).await;
    }

    /// The readers close a killed hook's pipes, so a writer that left the
    /// tree before the kill — the subshell that started it exited first, and
    /// the pid file is moved into place only after that — meets `EPIPE` at
    /// its next write. Its loop would otherwise run past the harness's limit.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_killed_hooks_grandchild_exits_at_its_next_write() {
        let grandchild_file = temp_path("grandchild-pid");
        let staging_file = temp_path("grandchild-pid-staging");
        let writer = hook(&format!(
            "( ( i=0; while [ $i -lt 3000 ]; do echo y || exit 0; sleep 0.1; i=$((i+1)); done ) & echo $! > '{staging}' ); mv '{staging}' '{pid}'; exec sleep 300",
            staging = staging_file.display(),
            pid = grandchild_file.display()
        ));
        let controller = crate::tool::AbortController::default();
        let abort = controller.clone();
        let (result, grandchild) = futures::future::join(
            exec_command_hook(
                &writer,
                "Stop",
                "Stop",
                "{}",
                Duration::from_secs(600),
                vec![],
                None,
                None,
                Some(&controller),
                false,
            ),
            async {
                let pid = read_pid(&grandchild_file).await;
                abort.abort();
                pid
            },
        )
        .await;
        let _ = std::fs::remove_file(&grandchild_file);
        assert!(result.aborted);
        wait_for_exit(grandchild).await;
    }

    /// CC `ShellCommand.ts:337-343` `treeKill(pid, 'SIGKILL')`: an aborted
    /// hook's shell goes with every descendant it has, one that writes
    /// nothing included — `cat …; sleep 60` left its `sleep` running when
    /// only the shell was signalled.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn an_aborted_hook_takes_its_silent_descendants_with_it_like_official() {
        let child_file = temp_path("silent-child-pid");
        let grandchild_file = temp_path("silent-grandchild-pid");
        let quiet = hook(&format!(
            "sleep 300 & echo $! > '{}'; (sleep 300 & echo $! > '{}'; wait) & wait",
            child_file.display(),
            grandchild_file.display()
        ));
        let controller = crate::tool::AbortController::default();
        let abort = controller.clone();
        let (result, (child, grandchild)) = futures::future::join(
            exec_command_hook(
                &quiet,
                "Stop",
                "Stop",
                "{}",
                Duration::from_secs(600),
                vec![],
                None,
                None,
                Some(&controller),
                false,
            ),
            async {
                let child = read_pid(&child_file).await;
                let grandchild = read_pid(&grandchild_file).await;
                abort.abort();
                (child, grandchild)
            },
        )
        .await;
        let _ = std::fs::remove_file(&child_file);
        let _ = std::fs::remove_file(&grandchild_file);
        assert!(result.aborted);
        wait_for_exit(child).await;
        wait_for_exit(grandchild).await;
    }

    /// CC `ShellCommand.ts:367-381`: the `cleanup()` a delivered background
    /// hook gets drops the output, not the pipes, so a grandchild still
    /// writing to them keeps running.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn cleanup_of_a_delivered_background_hook_leaves_its_grandchild_running() {
        crate::utils::hooks::async_hook_registry::clear_all_async_hooks();
        let grandchild_file = temp_path("background-grandchild-pid");
        let count_file = temp_path("background-grandchild-count");
        let background = crate::schemas::hooks::BashCommandHook {
            command: format!(
                "( i=0; while [ $i -lt 3000 ]; do echo y || exit 0; echo $i >> '{count}'; sleep 0.1; i=$((i+1)); done ) & echo $! > '{pid}'",
                count = count_file.display(),
                pid = grandchild_file.display()
            ),
            is_async: Some(true),
            ..Default::default()
        };
        let result = exec_command_hook(
            &background,
            "PostToolUse",
            "PostToolUse:Bash",
            "{}",
            Duration::from_secs(600),
            vec![],
            None,
            None,
            None,
            false,
        )
        .await;
        assert!(result.backgrounded);
        let grandchild = read_pid(&grandchild_file).await;

        // The shell exits at once; its delivery runs `cleanup()`.
        let responses = delivered_async_hook_responses().await;
        assert_eq!(responses.len(), 1);

        // The grandchild writes to the pipe before each count, so counts
        // going on past the delivery mean the pipe stayed open.
        let last_count = || -> i64 {
            std::fs::read_to_string(&count_file)
                .ok()
                .and_then(|text| text.lines().last().and_then(|line| line.parse().ok()))
                .unwrap_or(-1)
        };
        let delivered_at = last_count();
        while last_count() < delivered_at + 5 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // SAFETY: the grandchild's pid, read from the file it wrote.
        unsafe {
            libc::kill(grandchild, libc::SIGKILL);
        }
        wait_for_exit(grandchild).await;
        let _ = std::fs::remove_file(&grandchild_file);
        let _ = std::fs::remove_file(&count_file);
    }
}
