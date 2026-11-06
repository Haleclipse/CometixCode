//! PowerShell tool metadata, execution, and UI helpers.
//!
//! Maps to:
//! - CC `tools/PowerShellTool/PowerShellTool.tsx` for tool metadata/schema
//!   and execution (`call`:595, `runPowerShellCommand`:863)
//! - CC `tools/PowerShellTool/UI.tsx` for recorded transcript rendering

pub mod clm_types;
pub mod command_semantics;
pub mod common_parameters;
pub mod destructive_command_warning;
pub mod git_safety;
pub mod mode_validation;
pub mod path_validation;
pub mod powershell_permissions;
pub mod powershell_security;
pub mod prompt;
pub mod read_only_validation;
pub mod tool_name;
pub mod ui;

pub use crate::utils::shell::shell_tool_utils::{
    is_powershell_tool_enabled, is_powershell_tool_enabled_for_platform,
};

use crate::utils::string_utils::JsTrim as _;

/// Maps to: CC `tools/PowerShellTool/PowerShellTool.tsx:99-104`
/// `PS_SEARCH_COMMANDS`.
const PS_SEARCH_COMMANDS: [&str; 4] = ["select-string", "get-childitem", "findstr", "where.exe"];

/// Maps to: CC `tools/PowerShellTool/PowerShellTool.tsx:110-124`
/// `PS_READ_COMMANDS`.
const PS_READ_COMMANDS: [&str; 11] = [
    "get-content",
    "get-item",
    "test-path",
    "resolve-path",
    "get-process",
    "get-service",
    "get-childitem",
    "get-location",
    "get-filehash",
    "get-acl",
    "format-hex",
];

/// Maps to: CC `tools/PowerShellTool/PowerShellTool.tsx:129-132`
/// `PS_SEMANTIC_NEUTRAL_COMMANDS`.
const PS_SEMANTIC_NEUTRAL_COMMANDS: [&str; 2] = ["write-output", "write-host"];

/// Maps to: CC `PowerShellTool.tsx:193` `ASSISTANT_BLOCKING_BUDGET_MS`.
const ASSISTANT_BLOCKING_BUDGET_MS: u64 = 15_000;

/// Maps to: CC `PowerShellTool.tsx:198-201`
/// `DISALLOWED_AUTO_BACKGROUND_COMMANDS`. `sleep` is a PS built-in alias for
/// `Start-Sleep` but is not in `COMMON_ALIASES`, so both forms are listed.
const DISALLOWED_AUTO_BACKGROUND_COMMANDS: [&str; 2] = ["start-sleep", "sleep"];

/// Maps to: CC `PowerShellTool.tsx:208-213` `isAutobackgroundingAllowed`.
pub fn is_autobackgrounding_allowed(command: &str) -> bool {
    let Some(first_word) = command.split_whitespace().next() else {
        return true;
    };
    let canonical = read_only_validation::resolve_to_canonical(first_word);
    !DISALLOWED_AUTO_BACKGROUND_COMMANDS.contains(&canonical.as_str())
}

/// Maps to: CC `PowerShellTool.tsx:221-248` `detectBlockedSleepPattern`.
///
/// PS-flavoured port of BashTool's detector. Catches `Start-Sleep N`,
/// `Start-Sleep -Seconds N` and `sleep N` (built-in alias) as the FIRST
/// statement. Deliberately does not block `-Milliseconds` (sub-second pacing)
/// or float seconds (legitimate rate limiting).
///
/// CONSUMER SEAM: CC reads this from `validateInput` behind
/// `feature('MONITOR_TOOL')` (:501), an ant build feature that is off in the
/// external build and has no `FeatureFlag` entry in this port — the same
/// treatment `tools/bash_tool/prompt.rs:365` records. The detector itself is
/// ported so the gated-off branch is a wiring decision, not a missing symbol.
pub fn detect_blocked_sleep_pattern(command: &str) -> Option<String> {
    use regex::Regex;
    use std::sync::LazyLock;

    // JS `/^(?:start-sleep|sleep)(?:\s+-s(?:econds)?)?\s+(\d+)\s*$/i`; JS `\d`
    // is ASCII, hence `[0-9]`.
    static SLEEP_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:start-sleep|sleep)(?:\s+-s(?:econds)?)?\s+([0-9]+)\s*$")
            .expect("valid blocked-sleep regex")
    });

    let trimmed = command.trim();
    // First statement only — PS separators `;`, `|`, `&`, and newline. JS
    // `split(...)[0]?.trim() ?? ''`.
    let first = trimmed
        .split([';', '|', '&', '\r', '\n'])
        .next()
        .unwrap_or_default()
        .trim();
    let captures = SLEEP_RE.captures(first)?;
    let secs: u64 = captures.get(1)?.as_str().parse().ok()?;
    if secs < 2 {
        // Sub-2s sleeps are fine (rate limiting, pacing).
        return None;
    }

    // JS `command.trim().slice(first.length)` slices the ORIGINAL trimmed
    // string by the length of the trimmed first statement, so a first statement
    // with inner leading whitespace shifts the cut. Reproduced by taking the
    // same char count off the front.
    let rest: String = trimmed.chars().skip(first.chars().count()).collect();
    let rest = rest.trim_start_matches([' ', '\t', '\n', '\r', '\x0c', '\x0b', ';', '|', '&']);
    Some(if rest.is_empty() {
        format!("standalone Start-Sleep {secs}")
    } else {
        format!("Start-Sleep {secs} followed by: {rest}")
    })
}

/// Maps to: CC `PowerShellTool.tsx:262-263` `WINDOWS_SANDBOX_POLICY_REFUSAL`.
const WINDOWS_SANDBOX_POLICY_REFUSAL: &str = "Enterprise policy requires sandboxing, but sandboxing is not available on native Windows. Shell command execution is blocked on this platform by policy.";

/// Maps to: CC `PowerShellTool.tsx:264-270`
/// `isWindowsSandboxPolicyViolation()`.
///
/// On Windows native, sandbox is unavailable (bwrap/sandbox-exec are
/// POSIX-only). If enterprise policy has `sandbox.enabled` AND forbids
/// unsandboxed commands, PowerShell cannot comply — refuse rather than
/// silently bypass the policy. On Linux/macOS/WSL2 pwsh runs under the sandbox
/// like bash, so the gate does not apply.
fn is_windows_sandbox_policy_violation() -> bool {
    if !cfg!(target_os = "windows") {
        return false;
    }
    let settings = crate::utils::settings::get_initial_settings();
    crate::utils::sandbox::sandbox_adapter::get_sandbox_enabled_setting(&settings)
        && !crate::utils::sandbox::sandbox_adapter::are_unsandboxed_commands_allowed(&settings)
}

/// Maps to: CC `tools/PowerShellTool/PowerShellTool.tsx:136-187`
/// `isSearchOrReadPowerShellCommand`.
pub(crate) fn is_search_or_read_powershell_command(
    command: &str,
) -> crate::tool::SearchOrReadCommand {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return crate::tool::SearchOrReadCommand::default();
    }

    let parts = trimmed
        .split([';', '|'])
        .map(str::trim)
        .filter(|part| !part.is_empty());
    let mut has_search = false;
    let mut has_read = false;
    let mut has_non_neutral_command = false;

    for part in parts {
        let Some(base_command) = part.split_whitespace().next() else {
            continue;
        };
        let canonical = read_only_validation::resolve_to_canonical(base_command);
        if PS_SEMANTIC_NEUTRAL_COMMANDS.contains(&canonical.as_str()) {
            continue;
        }

        has_non_neutral_command = true;
        let is_search = PS_SEARCH_COMMANDS.contains(&canonical.as_str());
        let is_read = PS_READ_COMMANDS.contains(&canonical.as_str());
        if !is_search && !is_read {
            return crate::tool::SearchOrReadCommand::default();
        }
        has_search |= is_search;
        has_read |= is_read;
    }

    if !has_non_neutral_command {
        return crate::tool::SearchOrReadCommand::default();
    }
    crate::tool::SearchOrReadCommand {
        is_search: has_search,
        is_read: has_read,
    }
}

/// Maps to CC `PowerShellTool` metadata and `toolToAPISchema(...)` input schema
/// projection. This lives with the tool instead of `services/api/claude.rs` so
/// the API layer only converts tool definitions it is given.
/// Maps to: CC `PowerShellTool.tsx:277-296` `fullInputSchema`.
fn full_input_fields() -> Vec<crate::utils::zod::ObjectField> {
    use crate::utils::zod;
    vec![
        (
            "command",
            zod::string().describe("The PowerShell command to execute"),
        ),
        (
            "timeout",
            crate::utils::semantic_number::semantic_number(zod::number().optional()).describe(
                format!(
                    "Optional timeout in milliseconds (max {})",
                    prompt::get_max_timeout_ms()
                ),
            ),
        ),
        (
            "description",
            zod::string()
                .optional()
                .describe("Clear, concise description of what this command does in active voice."),
        ),
        (
            "run_in_background",
            crate::utils::semantic_boolean::semantic_boolean(zod::boolean().optional()).describe(
                "Set to true to run this command in the background. Use Read to read the output later.",
            ),
        ),
        (
            "dangerouslyDisableSandbox",
            crate::utils::semantic_boolean::semantic_boolean(zod::boolean().optional()).describe(
                "Set this to true to dangerously override sandbox mode and run commands without sandboxing.",
            ),
        ),
    ]
}

/// Maps to: CC `PowerShellTool.tsx:273-275` module-level
/// `isBackgroundTasksDisabled`. Unlike BashTool, the module is not in
/// `main.js`'s static import graph: `tools.ts:150-155` requires it at the
/// first `getTools()`, after `init()` applied the safe settings env. `main::run`
/// and `cli/print.rs` force it at that point.
pub(crate) static IS_BACKGROUND_TASKS_DISABLED: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| {
        crate::utils::env_utils::is_env_truthy(
            crate::utils::process_env::var("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS").as_deref(),
        )
    });

/// Maps to: CC `PowerShellTool.tsx:299-303` `inputSchema`, gated on
/// [`IS_BACKGROUND_TASKS_DISABLED`].
pub fn input_schema() -> &'static crate::utils::zod::Schema {
    static SCHEMA: std::sync::OnceLock<crate::utils::zod::Schema> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| {
        let background_disabled = *IS_BACKGROUND_TASKS_DISABLED;
        let fields = full_input_fields()
            .into_iter()
            .filter(|(name, _)| !(background_disabled && *name == "run_in_background"))
            .collect();
        crate::utils::zod::strict_object(fields)
    })
}

pub fn powershell_tool_schema() -> crate::types::tools::Tool {
    crate::types::tools::Tool {
        name: tool_name::POWERSHELL_TOOL_NAME.to_string(),
        description: prompt::get_prompt(),
        input_schema: crate::utils::zod_to_json_schema::zod_to_json_schema(input_schema()),
        strict: Some(true),
        ..Default::default()
    }
}

/// CC `tools/PowerShellTool/PowerShellTool.tsx` outputSchema (:310) —
/// ported subset plus display-only command/duration metadata.
pub struct PowerShellOutput {
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) interrupted: bool,
    pub(crate) return_code_interpretation: Option<String>,
    pub(crate) is_image: bool,
    pub(crate) persisted_output_path: Option<String>,
    pub(crate) persisted_output_size: Option<u64>,
    pub(crate) background_task_id: Option<String>,
    pub(crate) backgrounded_by_user: Option<bool>,
    pub(crate) assistant_auto_backgrounded: Option<bool>,
}

pub(crate) struct PowerShellExecutionError {
    content: String,
    status: crate::types::message::ToolResultStatus,
    /// Set when CC `call` throws a `ShellError` (`PowerShellTool.tsx:764-771`)
    /// rather than a plain `Error`; `formatBashError` tells the two apart.
    shell_error: Option<crate::utils::errors::ShellError>,
}

impl PowerShellExecutionError {
    /// A plain `throw new Error(message)` out of `call`, rendered by
    /// `formatError` (`toolErrors.ts:5-22`) as the tool result.
    fn error(message: impl Into<String>) -> Self {
        Self {
            content: crate::utils::tool_errors::format_error(&anyhow::Error::msg(message.into())),
            status: crate::types::message::ToolResultStatus::Error,
            shell_error: None,
        }
    }

    /// `throw new ShellError(...)` (`PowerShellTool.tsx:764-771`):
    /// `formatError` leads with `Exit code N` (`toolErrors.ts:24-31`).
    fn shell(error: crate::utils::errors::ShellError) -> Self {
        Self {
            content: crate::utils::tool_errors::format_error(&anyhow::Error::new(error.clone())),
            status: crate::types::message::ToolResultStatus::Error,
            shell_error: Some(error),
        }
    }

    /// Maps to CC `utils/promptShellExecution.ts` reading a shell-tool failure
    /// message for `formatBashError(...)`: `errorMessage(e)` of a plain error,
    /// which for the messages `call` throws is what `formatError` renders.
    pub(crate) fn content(&self) -> &str {
        &self.content
    }

    /// The `e instanceof ShellError` side of `formatBashError(...)`.
    pub(crate) fn shell_error(&self) -> Option<&crate::utils::errors::ShellError> {
        self.shell_error.as_ref()
    }
}

/// Maps to: CC `PowerShellTool.tsx:863-1265` `runPowerShellCommand` — its
/// timeout, the pre-flight checks and `exec` (`:902-976`), then the settled
/// result and the `finally` cleanup (`:1255-1264`). Not ported: explicit
/// `run_in_background`, the auto-background `onTimeout` handler, the
/// assistant-mode budget, interrupt backgrounding, Ctrl+B, the background
/// hint (`:1217-1240`) and the progress loop (`:977-1254`); the command runs
/// in the foreground until it settles.
///
/// What a user sees from that gap: submitting a new message while a command
/// runs neither backgrounds it nor (with background tasks disabled) kills it
/// (CC `:1178-1194`), so the tool blocks until the command ends;
/// `run_in_background: true` is ignored and the command runs in the
/// foreground (`:1087-1104`); and when the timeout fires, a command CC would
/// move to the background (`:1054-1062`; all but `Start-Sleep`/`sleep`, and
/// only while background tasks are enabled) is killed instead, with
/// `Command timed out after ...`.
fn run_powershell_command(
    args: &serde_json::Value,
    command: &str,
    context: &crate::tool::ToolUseContext,
    prevent_cwd_changes: bool,
) -> crate::utils::shell_command::ExecResult {
    use crate::utils::shell_command::ExecResult;

    // `Math.min(timeout || getDefaultTimeoutMs(), getMaxTimeoutMs())`, then
    // Node's `setTimeout` coercion: a delay outside 1..=2^31-1 is 1ms.
    let timeout_ms = args
        .get("timeout")
        .and_then(serde_json::Value::as_f64)
        .filter(|timeout| *timeout != 0.0)
        .unwrap_or(prompt::get_default_timeout_ms() as f64)
        .min(prompt::get_max_timeout_ms() as f64);
    let timeout_ms = if (1.0..=f64::from(i32::MAX)).contains(&timeout_ms) {
        timeout_ms as u64
    } else {
        1
    };

    let should_auto_background =
        !*IS_BACKGROUND_TASKS_DISABLED && is_autobackgrounding_allowed(command);

    if crate::utils::shell::powershell_detection::get_cached_powershell_path().is_none() {
        // Pre-flight failure: pwsh not installed. Return code 0 so call()
        // surfaces this as a graceful stderr message rather than throwing
        // ShellError — the command never ran, so there is no meaningful
        // non-zero exit to report.
        return ExecResult {
            stderr: "PowerShell is not available on this system.".to_string(),
            ..Default::default()
        };
    }

    let dangerously_disable_sandbox = args
        .get("dangerouslyDisableSandbox")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let shell_command = match crate::utils::shell::exec(
        command,
        &context.abort_controller,
        crate::utils::shell::shell_provider::ShellType::PowerShell,
        crate::utils::shell::ExecOptions {
            timeout: Some(std::time::Duration::from_millis(timeout_ms)),
            prevent_cwd_changes,
            // Sandbox works on Linux/macOS/WSL2, where pwsh is a native binary
            // the sandbox wraps the same as bash. On Windows native, sandbox
            // is unsupported; `shouldUseSandbox()` is already false there, and
            // the explicit platform check is redundant-but-obvious.
            should_use_sandbox: crate::utils::platform::get_platform()
                != crate::utils::platform::Platform::Windows
                && crate::tools::bash_tool::should_use_sandbox::should_use_sandbox(
                    &crate::tools::bash_tool::should_use_sandbox::SandboxInput {
                        command: Some(command.to_string()),
                        dangerously_disable_sandbox,
                    },
                ),
            should_auto_background,
        },
    ) {
        Ok(shell_command) => shell_command,
        Err(error) => {
            crate::utils::log::log_error(crate::utils::log::LogError::new(error.clone()));
            // Pre-flight failure: spawn/exec rejected before the command ran.
            // Use code 0 so call() returns stderr gracefully instead of
            // throwing ShellError.
            return ExecResult {
                stderr: format!("Failed to execute PowerShell command: {error}"),
                ..Default::default()
            };
        }
    };

    let result = shell_command.wait_result();
    shell_command.cleanup();
    result
}

/// Execute a permitted PowerShell tool use.
/// Maps to: CC `tools/PowerShellTool/PowerShellTool.tsx:595-854` `call`. The
/// `Out` it returns, or the error it throws; `run_powershell_command` lists
/// the backgrounding half that is not ported.
pub(crate) fn powershell_output(
    args: &serde_json::Value,
    context: &crate::tool::ToolUseContext,
) -> Result<PowerShellOutput, PowerShellExecutionError> {
    // Load-bearing guard. Maps to: CC `PowerShellTool.tsx:602-608` — direct
    // callers (`promptShellExecution.ts`, `processBashCommand.tsx`) bypass
    // `validateInput`, so this is the check that covers ALL callers.
    if is_windows_sandbox_policy_violation() {
        return Err(PowerShellExecutionError::error(
            WINDOWS_SANDBOX_POLICY_REFUSAL,
        ));
    }

    let command = args
        .get("command")
        .and_then(|value| value.as_str())
        .or_else(|| args.get("value").and_then(|value| value.as_str()))
        .unwrap_or_default();
    if command.is_empty() {
        return Err(PowerShellExecutionError::error(
            "Error running PowerShell command: missing command",
        ));
    }

    let is_main_thread = context.agent_id.is_none();
    let mut result = {
        // CC `PowerShellTool.tsx:851-853`: the `finally` takes the background
        // hint down. Mounting it belongs to the progress loop, which is not
        // ported (see `run_powershell_command`); the rest of `call` after the
        // run is synchronous, so clearing here is clearing at its end.
        let _finally = crate::tool::ClearLocalUiOnExit(context.set_local_ui.clone());
        run_powershell_command(args, command, context, !is_main_thread)
    };
    // Rust-only no-write fallback: without an output file, ShellCommand pipes
    // the child's stderr apart from its stdout. CC's file mode gives the
    // child one fd for both (`Shell.ts:289-313`), so the child's stderr joins
    // stdout, and stderr keeps only ShellCommand's own notice
    // (`ShellCommand.ts:318-327`).
    if let Some(child_stderr) = result.pipe_stderr.take() {
        result.stdout.push_str(&child_stderr);
        result.stderr = result.pipe_notice.take().unwrap_or_default();
    }

    // Feed git/PR usage metrics (same counters as BashTool), before the
    // background early return. The two pre-flight paths return code 0 +
    // empty stdout + stderr, which tracking would read as a success; skip
    // that sentinel (`:653-673`).
    let is_pre_flight_sentinel = result.code == 0
        && result.stdout.is_empty()
        && !result.stderr.is_empty()
        && result.background_task_id.is_none();
    if !is_pre_flight_sentinel {
        crate::tools::shared::git_operation_tracking::track_git_operations(
            command,
            result.code,
            Some(&result.stdout),
        );
    }

    // Distinguish user-driven interrupt (new message submitted) from other
    // interrupted states. Only user-interrupt should suppress ShellError —
    // timeout-kill or process-kill with isError should still throw (`:675-681`).
    let is_interrupt =
        result.interrupted && context.abort_controller.reason().as_deref() == Some("interrupt");

    // Only the main thread tracks/resets cwd; agents have their own cwd
    // isolation. Runs before the background early return: a command may
    // change the cwd before being backgrounded (`:683-698`). `setCwd`'s throw
    // escapes `call` as the tool's error.
    let mut stderr_for_shell_reset = String::new();
    if is_main_thread {
        let app_state = context.get_app_state();
        let tool_permission_context = app_state
            .as_ref()
            .map(|state| state.tool_permission_context.as_ref())
            .unwrap_or(&context.tool_permission_context);
        if crate::tools::bash_tool::utils::reset_cwd_if_outside_project(tool_permission_context)
            .map_err(PowerShellExecutionError::error)?
        {
            stderr_for_shell_reset =
                crate::tools::bash_tool::utils::stderr_append_shell_reset_message("");
        }
    }
    let join_stderr = |stderr: &str| {
        [stderr, stderr_for_shell_reset.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    };

    // If backgrounded, return immediately with task ID. Strip hints first so
    // interrupt-backgrounded output doesn't leak the tag to the model
    // (`:700-720`).
    if let Some(background_task_id) = result.background_task_id.clone() {
        let extracted =
            crate::utils::claude_code_hints::extract_claude_code_hints(&result.stdout, command);
        if is_main_thread {
            for hint in extracted.hints {
                crate::utils::plugins::hint_recommendation::maybe_record_plugin_hint(hint);
            }
        }
        return Ok(PowerShellOutput {
            stdout: extracted.stripped,
            stderr: join_stderr(&result.stderr),
            interrupted: false,
            return_code_interpretation: None,
            is_image: false,
            persisted_output_path: None,
            persisted_output_size: None,
            background_task_id: Some(background_task_id),
            backgrounded_by_user: result.backgrounded_by_user.then_some(true),
            assistant_auto_backgrounded: result.assistant_auto_backgrounded.then_some(true),
        });
    }

    let mut stdout_accumulator = crate::utils::string_utils::EndTruncatingAccumulator::default();
    let processed_stdout = result.stdout.js_trim_end();
    stdout_accumulator.append(&format!("{processed_stdout}\n"));

    // Interpret exit code using semantic rules (`:724-736`). PS-native
    // cmdlets exit 0 on no-match; this primarily handles external exes
    // (grep, rg, findstr, fc, robocopy) where non-zero can mean "no match" /
    // "files copied" rather than failure.
    let interpretation = command_semantics::interpret_command_result(
        command,
        result.code,
        processed_stdout,
        &result.stderr,
    );

    let mut stdout =
        crate::tools::bash_tool::utils::strip_empty_lines(&stdout_accumulator.to_string());

    // Claude Code hints protocol (`:745-755`): scan, record (main thread
    // only), then strip so the model never sees the tag.
    let extracted = crate::utils::claude_code_hints::extract_claude_code_hints(&stdout, command);
    stdout = extracted.stripped;
    if is_main_thread {
        for hint in extracted.hints {
            crate::utils::plugins::hint_recommendation::maybe_record_plugin_hint(hint);
        }
    }

    // preSpawnError means exec() succeeded but the inner shell failed before
    // the command ran (e.g. CWD deleted). createFailedCommand sets code=1,
    // which interpretCommandResult can mistake for a no-match; throw it
    // directly (`:757-763`).
    if let Some(pre_spawn_error) = result.pre_spawn_error {
        return Err(PowerShellExecutionError::error(pre_spawn_error));
    }
    if interpretation.is_error && !is_interrupt {
        return Err(PowerShellExecutionError::shell(
            crate::utils::errors::ShellError::new(
                stdout,
                result.stderr,
                result.code,
                result.interrupted,
            ),
        ));
    }

    // Large output: the file on disk has more than getMaxOutputLength()
    // bytes; copy it to the tool-results dir so the model can read it
    // (`:773-804`). The size comes from the file itself.
    let mut persisted_output_path = None;
    let mut persisted_output_size = None;
    if let (Some(output_file_path), Some(output_task_id)) = (
        result.output_file_path.as_deref(),
        result.output_task_id.as_deref(),
    ) {
        if let Ok(metadata) = std::fs::metadata(output_file_path) {
            persisted_output_size = Some(metadata.len());
            persisted_output_path = crate::tools::bash_tool::persist_output_file(
                output_file_path,
                output_task_id,
                metadata.len(),
            );
        }
    }

    // Cap image dimensions + size if present (`:806-826`); keep isImage in
    // sync with what is actually sent.
    let mut is_image = crate::tools::bash_tool::utils::is_image_output(&stdout);
    let mut compressed_stdout = stdout.clone();
    if is_image {
        match crate::tools::bash_tool::utils::resize_shell_image_output(
            &stdout,
            result.output_file_path.as_deref(),
            persisted_output_size,
        ) {
            Some(resized) => compressed_stdout = resized,
            None => is_image = false,
        }
    }

    Ok(PowerShellOutput {
        stdout: compressed_stdout,
        stderr: join_stderr(&result.stderr),
        interrupted: result.interrupted,
        // CC `:845` records `interpretation.message` unconditionally.
        return_code_interpretation: interpretation.message,
        is_image,
        persisted_output_path,
        persisted_output_size,
        background_task_id: None,
        backgrounded_by_user: None,
        assistant_auto_backgrounded: None,
    })
}

/// CC `stdout.replace(/^(\s*\n)+/, '')` (`PowerShellTool.tsx:553,563`): the
/// leading lines that are all ECMAScript `\s`, through the last such `\n`.
fn strip_leading_blank_lines(mut text: String) -> String {
    loop {
        let Some((first, rest)) = text.split_once('\n') else {
            break;
        };
        if !first.js_trim().is_empty() {
            break;
        }
        text = rest.to_string();
    }
    text
}

/// Behavioral half of CC `PowerShellTool` — dispatched via `crate::tool::ToolCall`.
pub(crate) struct PowerShellTool;

impl crate::tool::ToolCall for PowerShellTool {
    fn name(&self) -> &'static str {
        "PowerShell"
    }

    /// Maps to CC `PowerShellTool.tsx:517-521#checkPermissions`.
    fn check_permissions(
        &self,
        input: &serde_json::Value,
        context: &crate::tool::ToolUseContext,
    ) -> crate::types::permissions::PermissionResult {
        let state = context.get_app_state();
        let permissions = state
            .as_ref()
            .map(|state| state.tool_permission_context.as_ref())
            .unwrap_or(&context.tool_permission_context);
        powershell_permissions::powershell_tool_has_permission(input, permissions)
    }

    /// Maps to: CC `PowerShellTool.tsx:412-414` `async prompt() { return getPrompt() }`.
    fn prompt(
        &self,
        _tool: &crate::types::tools::Tool,
        _options: &crate::tool::ToolPromptOptions<'_>,
    ) -> String {
        prompt::get_prompt()
    }

    /// Maps to: CC `PowerShellTool.tsx:403` `maxResultSizeChars: 30_000`.
    fn max_result_size_chars(&self) -> usize {
        30_000
    }

    /// Maps to: CC `PowerShellTool.tsx:402`
    /// `searchHint: 'execute Windows PowerShell commands'` — the ToolSearch
    /// keyword string. The trait default is `None`, i.e. no keywords at all.
    fn search_hint(&self) -> Option<&'static str> {
        Some("execute Windows PowerShell commands")
    }

    /// Maps to: CC `PowerShellTool.tsx:406-410`
    /// `description({ description }) { return description || 'Run PowerShell command' }`
    /// — the permission-dialog line, read at `useCanUseTool.tsx:138`. JS `||`
    /// means an empty-string description also falls back to the constant.
    fn description(&self, args: &serde_json::Value) -> String {
        args.get("description")
            .and_then(serde_json::Value::as_str)
            .filter(|description| !description.is_empty())
            .unwrap_or("Run PowerShell command")
            .to_string()
    }

    /// Maps to: CC `PowerShellTool.tsx:476-485` `getActivityDescription`.
    /// Note the `??` (not `||`): unlike `description`/`getToolUseSummary`, an
    /// empty-string `description` is kept here rather than falling back to the
    /// truncated command.
    fn get_activity_description(&self, args: &serde_json::Value) -> Option<String> {
        let Some(command) = args
            .get("command")
            .and_then(serde_json::Value::as_str)
            .filter(|command| !command.is_empty())
        else {
            return Some("Running command".to_string());
        };
        let description = match args.get("description") {
            Some(serde_json::Value::String(description)) => description.clone(),
            _ => crate::utils::truncate::truncate_to_width(
                command,
                crate::constants::tool_limits::TOOL_SUMMARY_MAX_LENGTH,
            ),
        };
        Some(format!("Running {description}"))
    }

    /// Maps to: CC `PowerShellTool.tsx:447-449`
    /// `toAutoClassifierInput(input) { return input.command }`. The trait
    /// default is `""`, which the auto classifier reads as "skip this tool".
    fn to_auto_classifier_input(&self, args: &serde_json::Value) -> String {
        args.get("command")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string()
    }

    /// Maps to: CC `PowerShellTool.tsx:855-860` `isResultTruncated(output)` —
    /// gates fullscreen click-to-expand (`Messages.tsx:759`).
    fn is_result_truncated(&self, data: &crate::tool::ToolOutput) -> bool {
        match data {
            crate::tool::ToolOutput::PowerShell(output) => {
                crate::utils::terminal::is_output_line_truncated(&output.stdout)
                    || crate::utils::terminal::is_output_line_truncated(&output.stderr)
            }
            _ => false,
        }
    }

    /// Maps to: CC `PowerShellTool.tsx:463-474` `getToolUseSummary` — same
    /// shape as BashTool's: no command → null, truthy description wins,
    /// otherwise the truncated command.
    fn get_tool_use_summary(&self, args: &serde_json::Value) -> Option<String> {
        let command = args
            .get("command")
            .and_then(serde_json::Value::as_str)
            .filter(|command| !command.is_empty())?;
        if let Some(description) = args
            .get("description")
            .and_then(serde_json::Value::as_str)
            .filter(|description| !description.is_empty())
        {
            return Some(description.to_string());
        }
        Some(crate::utils::truncate::truncate_to_width(
            command,
            crate::constants::tool_limits::TOOL_SUMMARY_MAX_LENGTH,
        ))
    }

    /// Maps to: CC `PowerShellTool.tsx:277-295` Zod semantic preprocessors.
    fn normalize_input(&self, args: &serde_json::Value) -> serde_json::Value {
        let mut parsed = args.clone();
        crate::utils::semantic_number::preprocess_object_field(&mut parsed, "timeout");
        for field in ["run_in_background", "dangerouslyDisableSandbox"] {
            crate::utils::semantic_boolean::preprocess_object_field(&mut parsed, field);
        }
        parsed
    }

    // No `is_concurrency_safe` override. Maps to: CC
    // `PowerShellTool.isConcurrencySafe(input)` (PowerShellTool.tsx:416-418)
    // delegating to `isReadOnly` (:430), which is constantly false — see the
    // `is_read_only` override below. The trait default is that same `false`.
    // (The real PowerShell read-only auto-allow happens async with the AST
    // in `powershellToolHasPermission`, outside `isConcurrencySafe`.)

    /// Maps to: CC `PowerShellTool.tsx:430-446` `isReadOnly(input)`.
    ///
    /// Both halves are CC's, in CC's order: the sync security heuristics run
    /// first (`hasSyncSecurityConcerns`, readOnlyValidation.ts:1112), then the
    /// cmdlet allowlist with NO parsed AST. CC's own comment at :439-444
    /// records the consequence — `isReadOnlyCommand` without the AST cannot
    /// split pipelines/statements and `readOnlyValidation.ts:1174-1177` returns
    /// `false` for every input, so this method is constantly false.
    ///
    /// It is written out rather than left on the trait default because
    /// `has_sync_security_concerns` otherwise has no production consumer on
    /// this side, and because the identity is load-bearing for
    /// `is_concurrency_safe` above.
    fn is_read_only(&self, args: &serde_json::Value) -> bool {
        let command = args
            .get("command")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if read_only_validation::has_sync_security_concerns(command) {
            return false;
        }
        read_only_validation::is_read_only_command(command, None)
    }

    /// Maps to: CC `PowerShellTool.tsx:491-515` `validateInput`.
    ///
    /// Defense-in-depth: the same policy check runs in `call()` (:606-608),
    /// which is the load-bearing one because direct callers
    /// (`promptShellExecution.ts`, `processBashCommand.tsx`) skip
    /// `validateInput`.
    ///
    /// CC's second branch — `detect_blocked_sleep_pattern` with `errorCode: 10`
    /// — sits behind `feature('MONITOR_TOOL')` (:501), an ant build feature
    /// that is off in the external build and has no `FeatureFlag` entry here;
    /// see [`detect_blocked_sleep_pattern`].
    fn validate_input(
        &self,
        _args: &serde_json::Value,
        _context: &crate::tool::ToolUseContext,
    ) -> crate::tool::ValidationResult {
        if is_windows_sandbox_policy_violation() {
            return crate::tool::ValidationResult::error(WINDOWS_SANDBOX_POLICY_REFUSAL, 11);
        }
        crate::tool::ValidationResult::Ok
    }

    /// Maps to: CC `tools/PowerShellTool/PowerShellTool.tsx:420-429`
    /// `PowerShellTool.isSearchOrReadCommand`.
    fn is_search_or_read_command(
        &self,
        args: &serde_json::Value,
    ) -> Option<crate::tool::SearchOrReadCommand> {
        Some(
            args.get("command")
                .and_then(serde_json::Value::as_str)
                .map(is_search_or_read_powershell_command)
                .unwrap_or_default(),
        )
    }

    fn call<'a>(
        &'a self,
        args: &'a serde_json::Value,
        _request: &'a crate::types::permissions::PermissionRequest,
        context: &'a crate::tool::ToolUseContext,
        _can_use_tool: Option<crate::tool::CanUseToolFn<'a>>,
        _parent_message: Option<&'a crate::types::message::AssistantMessage>,
        _on_progress: Option<crate::tool::ToolCallProgressFn<'a>>,
    ) -> futures::future::BoxFuture<'a, crate::tool::ToolResult> {
        Box::pin(async move {
            match powershell_output(args, context) {
                Ok(output) => crate::tool::ToolResult {
                    data: crate::tool::ToolOutput::PowerShell(output),
                    new_messages: Vec::new(),
                },
                Err(error) => crate::tool::ToolResult {
                    data: crate::tool::ToolOutput::Composed {
                        content: error.content,
                        status: error.status,
                    },
                    new_messages: Vec::new(),
                },
            }
        })
    }

    /// Maps to: CC `tools/PowerShellTool/PowerShellTool.tsx`
    /// `mapToolResultToToolResultBlockParam` (:530-588).
    fn map_tool_result_to_tool_result_block_param(
        &self,
        data: &crate::tool::ToolOutput,
        tool_use_id: &str,
    ) -> (String, crate::types::message::ToolResultStatus) {
        use crate::types::message::ToolResultStatus;
        match data {
            crate::tool::ToolOutput::PowerShell(output) => {
                // For image data, format as image content block for Claude
                // (`:544-548`). The block itself rides the model path
                // (`model_content_blocks_from_tool_output`); this is the
                // transcript label, as for Bash.
                if output.is_image
                    && crate::tools::bash_tool::utils::build_image_tool_result(
                        &output.stdout,
                        tool_use_id,
                    )
                    .is_some()
                {
                    return (
                        "[Image data detected and sent to Claude]".to_string(),
                        ToolResultStatus::Success,
                    );
                }

                let mut processed_stdout = output.stdout.clone();
                if let Some(path) = output.persisted_output_path.as_deref() {
                    let trimmed = if processed_stdout.is_empty() {
                        String::new()
                    } else {
                        strip_leading_blank_lines(processed_stdout)
                            .js_trim_end()
                            .to_string()
                    };
                    let (preview, has_more) = crate::utils::tool_result_storage::generate_preview(
                        &trimmed,
                        crate::utils::tool_result_storage::PREVIEW_SIZE_BYTES,
                    );
                    processed_stdout =
                        crate::utils::tool_result_storage::build_large_tool_result_message(
                            &crate::utils::tool_result_storage::PersistedToolResult {
                                filepath: std::path::PathBuf::from(path),
                                original_size: output.persisted_output_size.unwrap_or(0) as usize,
                                is_json: false,
                                preview,
                                has_more,
                            },
                        );
                } else if !processed_stdout.is_empty() {
                    processed_stdout = strip_leading_blank_lines(processed_stdout);
                    processed_stdout = processed_stdout.js_trim_end().to_string();
                }

                let mut error_message = output.stderr.js_trim().to_string();
                if output.interrupted {
                    if !output.stderr.is_empty() {
                        error_message.push('\n');
                    }
                    error_message.push_str("<error>Command was aborted before completion</error>");
                }

                let background_info = output
                    .background_task_id
                    .as_ref()
                    .map(|task_id| {
                        let output_path =
                            crate::utils::task::disk_output::get_task_output_path(task_id);
                        if output.assistant_auto_backgrounded == Some(true) {
                            format!("Command exceeded the assistant-mode blocking budget ({}s) and was moved to the background with ID: {task_id}. It is still running — you will be notified when it completes. Output is being written to: {}. In assistant mode, delegate long-running work to a subagent or use run_in_background to keep this conversation responsive.", ASSISTANT_BLOCKING_BUDGET_MS / 1000, output_path.display())
                        } else if output.backgrounded_by_user == Some(true) {
                            format!("Command was manually backgrounded by user with ID: {task_id}. Output is being written to: {}", output_path.display())
                        } else {
                            format!("Command running in background with ID: {task_id}. Output is being written to: {}", output_path.display())
                        }
                    })
                    .unwrap_or_default();

                let content = [processed_stdout, error_message, background_info]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                let status = if output.interrupted {
                    ToolResultStatus::Error
                } else {
                    ToolResultStatus::Success
                };
                (content, status)
            }
            crate::tool::ToolOutput::Composed {
                content, status, ..
            } => (content.clone(), *status),
            _ => (String::new(), ToolResultStatus::Error),
        }
    }

    /// Maps to: CC recording PowerShellTool's `Out` as the message's
    /// `toolUseResult` (the render layer parses it back with
    /// `ui::parse_output`). Error results record the plain error string,
    /// as CC's error path does.
    fn tool_use_result(&self, data: &crate::tool::ToolOutput) -> Option<serde_json::Value> {
        match data {
            crate::tool::ToolOutput::PowerShell(output) => Some(ui::output_to_value(output)),
            crate::tool::ToolOutput::Composed {
                content,
                status: crate::types::message::ToolResultStatus::Error,
                ..
            } => {
                let message = crate::utils::messages::extract_tag(content, "tool_use_error")
                    .unwrap_or_else(|| content.clone());
                Some(serde_json::Value::String(message))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK};

    fn sample_output(stdout: &str, stderr: &str, interrupted: bool) -> PowerShellOutput {
        PowerShellOutput {
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
            interrupted,
            return_code_interpretation: None,
            is_image: false,
            persisted_output_path: None,
            persisted_output_size: None,
            background_task_id: None,
            backgrounded_by_user: None,
            assistant_auto_backgrounded: None,
        }
    }

    /// A host without PowerShell never spawns the command
    /// (`PowerShellTool.tsx:928-939`), so the spawn tests below have nothing
    /// to observe there and return early, as the parser tests branch on the
    /// same probe.
    fn powershell_is_available() -> bool {
        crate::utils::shell::powershell_detection::reset_powershell_cache();
        crate::utils::shell::powershell_detection::get_cached_powershell_path().is_some()
    }

    /// A physical scratch directory with `sub/` inside, removed on drop. The
    /// Node-semantics realpath (`FsOperations.realpathSync`) is what
    /// PowerShell reports as `(Get-Location).Path`; std `canonicalize` would
    /// add `\\?\` on Windows.
    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "cometix-powershell-{label}-{}",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::create_dir_all(root.join("sub")).unwrap();
            Self(
                crate::utils::fs_operations::get_fs_implementation()
                    .realpath_sync(&root)
                    .unwrap(),
            )
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// `PowerShellTool.call` with `command`; the result's content and status
    /// as the model would receive them. Async, so a caller can run it inside
    /// a scoped future rather than nesting executors.
    async fn call_powershell(
        command: &str,
        context: &crate::tool::ToolUseContext,
    ) -> (String, crate::types::message::ToolResultStatus) {
        let args = serde_json::json!({ "command": command });
        let request = crate::types::permissions::PermissionRequest {
            permission_result: None,
            id: "perm-powershell".to_string(),
            tool_use_id: "toolu_powershell".to_string(),
            tool_name: tool_name::POWERSHELL_TOOL_NAME.to_string(),
            mcp_info: None,
            decision_reason: None,
            description: String::new(),
            message: String::new(),
            input_summary: String::new(),
            input: args.clone(),
            call_input: None,
            rule: crate::types::permissions::PermissionRuleValue::new(
                tool_name::POWERSHELL_TOOL_NAME,
                None,
            ),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_compound_command: false,
            mode: crate::types::permissions::PermissionMode::Default,
        };
        let result = crate::tool::ToolCall::call(
            &PowerShellTool,
            &args,
            &request,
            context,
            None,
            None,
            None,
        )
        .await;
        crate::tool::ToolCall::map_tool_result_to_tool_result_block_param(
            &PowerShellTool,
            &result.data,
            "toolu_powershell",
        )
    }

    /// CC `PowerShellTool.call` runs the command through `exec`, which spawns
    /// at `pwd()` (`utils/Shell.ts:218`) — after a main-thread `cd sub`
    /// (`Shell.ts:447-464` `setCwd`), the cwd state. The process cwd is not
    /// that directory here.
    #[test]
    fn call_spawns_powershell_at_the_cwd_state_like_official_pwd() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        if !powershell_is_available() {
            return;
        }
        let scratch = Scratch::new("spawn-cwd-state");
        let sub = scratch.0.join("sub");
        let _project = PinnedProjectDir::at(&scratch.0);
        crate::bootstrap::state::set_cwd_state(&sub);

        assert_eq!(
            futures::executor::block_on(call_powershell(
                "(Get-Location).Path",
                &crate::tool::ToolUseContext::default()
            )),
            (
                sub.display().to_string(),
                crate::types::message::ToolResultStatus::Success
            )
        );
    }

    /// CC runs an agent's tools inside `runWithCwdOverride`
    /// (`AgentTool.tsx:913-917`), so `exec`'s `pwd()` (`Shell.ts:218`) is the
    /// agent's directory, not the main thread's cwd state or the original cwd.
    #[test]
    fn agent_call_spawns_powershell_at_the_agent_cwd_like_official_run_with_cwd_override() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        if !powershell_is_available() {
            return;
        }
        let scratch = Scratch::new("spawn-agent-cwd");
        let worktree = scratch.0.join("sub");
        let _project = PinnedProjectDir::at(&scratch.0);
        let context = crate::tool::ToolUseContext::default()
            .with_agent_id(Some("agent-powershell".to_string()));

        let result = futures::executor::block_on(crate::utils::cwd::run_with_cwd_override(
            worktree.clone(),
            call_powershell("(Get-Location).Path", &context),
        ));
        assert_eq!(
            result,
            (
                worktree.display().to_string(),
                crate::types::message::ToolResultStatus::Success
            )
        );
    }

    /// CC `Shell.ts:220-237`: a cwd that no longer exists falls back to the
    /// original cwd, which is written to the cwd state; when that is gone too,
    /// the command fails with the pre-spawn error, which `call` throws as is
    /// (`PowerShellTool.tsx:757-763`).
    #[test]
    fn call_recovers_a_deleted_cwd_like_official_exec() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        if !powershell_is_available() {
            return;
        }
        let scratch = Scratch::new("deleted-cwd");
        let gone = scratch.0.join("sub");
        let _project = PinnedProjectDir::at(&scratch.0);
        crate::bootstrap::state::set_cwd_state(&gone);
        std::fs::remove_dir(&gone).unwrap();

        let recovered = futures::executor::block_on(call_powershell(
            "(Get-Location).Path",
            &crate::tool::ToolUseContext::default(),
        ));
        assert_eq!(
            (recovered, crate::bootstrap::state::get_cwd_state()),
            (
                (
                    scratch.0.display().to_string(),
                    crate::types::message::ToolResultStatus::Success
                ),
                scratch.0.clone()
            )
        );

        let _missing = PinnedProjectDir::at(&gone);
        assert_eq!(
            futures::executor::block_on(call_powershell(
                "(Get-Location).Path",
                &crate::tool::ToolUseContext::default()
            )),
            (
                format!(
                    "Working directory \"{}\" no longer exists. Please restart Claude from an existing directory.",
                    gone.display()
                ),
                crate::types::message::ToolResultStatus::Error
            )
        );
    }

    fn run_powershell(
        command: &str,
        context: &crate::tool::ToolUseContext,
    ) -> Result<PowerShellOutput, PowerShellExecutionError> {
        powershell_output(&serde_json::json!({ "command": command }), context)
    }

    fn cwd_events() -> Vec<(String, serde_json::Value)> {
        crate::services::analytics::queued_events_for_test()
            .into_iter()
            .filter(|(name, _)| {
                name == "tengu_shell_set_cwd" || name == "tengu_bash_tool_reset_to_original_dir"
            })
            .collect()
    }

    /// CC `powershellProvider.ts:65` + `Shell.ts:394-411`: on the main thread
    /// (`PowerShellTool.tsx:612,624` `preventCwdChanges: !isMainThread`) the
    /// trailer's `(Get-Location).Path` becomes the global cwd state through
    /// `setCwd`, so the next command — PowerShell or Bash, each under a fresh
    /// context — starts in `sub`.
    #[test]
    fn main_thread_set_location_matches_official_cwd_trailer_for_the_next_commands() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        if !powershell_is_available() {
            return;
        }
        let scratch = Scratch::new("set-location");
        let sub = scratch.0.join("sub");
        let _project = PinnedProjectDir::at(&scratch.0);

        let moved = run_powershell("Set-Location sub", &crate::tool::ToolUseContext::default())
            .map(|output| output.stdout);
        let cwd_state = crate::bootstrap::state::get_cwd_state();
        let next_powershell = run_powershell(
            "(Get-Location).Path",
            &crate::tool::ToolUseContext::default(),
        )
        .map(|output| output.stdout);
        // Git Bash prints the POSIX spelling on Windows.
        let next_bash = crate::tools::bash_tool::bash_output(
            &serde_json::json!({ "command": "pwd -P" }),
            &crate::tool::ToolUseContext::default(),
            None,
            None,
        )
        .map(|output| {
            if cfg!(windows) {
                crate::utils::windows_paths::posix_path_to_windows_path(&output.stdout)
            } else {
                output.stdout
            }
        });

        assert_eq!(
            (moved.ok(), cwd_state, next_powershell.ok(), next_bash.ok()),
            (
                Some(String::new()),
                sub.clone(),
                Some(sub.display().to_string()),
                Some(sub.display().to_string())
            )
        );
    }

    /// CC `PowerShellTool.tsx:612,624`: an agent runs with
    /// `preventCwdChanges`, so `Shell.ts:395` skips the trailer — its
    /// `Set-Location` reaches neither the global cwd state nor its own next
    /// command.
    #[test]
    fn agent_set_location_matches_official_prevent_cwd_changes() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        if !powershell_is_available() {
            return;
        }
        let scratch = Scratch::new("agent-set-location");
        let _project = PinnedProjectDir::at(&scratch.0);
        let context = crate::tool::ToolUseContext::default()
            .with_agent_id(Some("agent-set-location".to_string()));

        let moved = run_powershell("Set-Location sub", &context).map(|output| output.stdout);
        let next = run_powershell("(Get-Location).Path", &context).map(|output| output.stdout);

        assert_eq!(
            (
                moved.ok(),
                crate::bootstrap::state::get_cwd_state(),
                next.ok()
            ),
            (
                Some(String::new()),
                scratch.0.clone(),
                Some(scratch.0.display().to_string())
            )
        );
    }

    /// CC `powershellProvider.ts:55-65`: the trailer exits with
    /// `$LASTEXITCODE` when a native exe ran, else 1 when `$?` is false. The
    /// statements are `;`-joined, so unlike Bash's `&&` the location is
    /// recorded even though the command failed; the failure surfaces as the
    /// `ShellError` `call` throws (`PowerShellTool.tsx:764-771`), which
    /// `formatError` leads with `Exit code N` (`toolErrors.ts:24-31`).
    #[test]
    fn failing_commands_match_official_exit_code_capture() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        if !powershell_is_available() {
            return;
        }
        let scratch = Scratch::new("exit-code");
        let sub = scratch.0.join("sub");
        let _project = PinnedProjectDir::at(&scratch.0);
        let pwsh = crate::utils::shell::powershell_detection::get_cached_powershell_path()
            .expect("PowerShell is available");
        let failed = |command: &str| {
            run_powershell(command, &crate::tool::ToolUseContext::default())
                .err()
                .map(|error| error.content)
        };

        let native = failed(&format!(
            "Set-Location sub; & '{}' -NoProfile -NonInteractive -Command 'exit 3'",
            pwsh.replace('\'', "''")
        ));
        let after_native = crate::bootstrap::state::get_cwd_state();
        let cmdlet = failed(&format!(
            "Get-Item '{}' -ErrorAction SilentlyContinue",
            scratch.0.join("missing").display()
        ));

        assert_eq!(
            (native, after_native, cmdlet),
            (
                Some("Exit code 3".to_string()),
                sub,
                Some("Exit code 1".to_string())
            )
        );
    }

    /// CC `PowerShellTool.tsx:683-698` → `BashTool/utils.ts:167-191`: after a
    /// main-thread command the cwd is checked; outside the allowed working
    /// directories it is reset to the original cwd, logged, and
    /// `stdErrAppendShellResetMessage('')` joins the stderr (`:828-830`).
    #[test]
    fn set_location_outside_project_matches_official_reset_and_notice() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        if !powershell_is_available() {
            return;
        }
        let scratch = Scratch::new("reset-project");
        let outside = Scratch::new("reset-outside");
        let _project = PinnedProjectDir::at(&scratch.0);

        let output = run_powershell(
            &format!(
                "Set-Location '{}'",
                outside.0.display().to_string().replace('\'', "''")
            ),
            &crate::tool::ToolUseContext::default(),
        )
        .map(|output| output.stderr);

        assert_eq!(
            (
                output.ok(),
                crate::bootstrap::state::get_cwd_state(),
                cwd_events()
            ),
            (
                Some(format!("\nShell cwd was reset to {}", scratch.0.display())),
                scratch.0.clone(),
                vec![(
                    "tengu_bash_tool_reset_to_original_dir".to_string(),
                    serde_json::json!({})
                )]
            )
        );
    }

    /// CC `PowerShellTool.tsx:675-681,764-771`: only a user interrupt
    /// (`signal.reason === 'interrupt'`) suppresses the `ShellError`; any
    /// other abort still throws. A signal aborted before `exec` yields
    /// `createAbortedCommand()` (`Shell.ts:240-243`, `ShellCommand.ts:413-427`:
    /// code 145, interrupted).
    #[test]
    fn interrupted_commands_match_official_semantic_failure_rule() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        if !powershell_is_available() {
            return;
        }
        let scratch = Scratch::new("abort-reason");
        let _project = PinnedProjectDir::at(&scratch.0);
        let aborted_with = |reason: &str| {
            let context = crate::tool::ToolUseContext::default();
            context.abort_controller.abort_with_reason(reason);
            futures::executor::block_on(call_powershell("Write-Output never", &context))
        };

        assert_eq!(
            (aborted_with("interrupt"), aborted_with("abort")),
            (
                (
                    "Command aborted before execution\n<error>Command was aborted before completion</error>"
                        .to_string(),
                    crate::types::message::ToolResultStatus::Error
                ),
                (
                    "Exit code 145\n[Request interrupted by user for tool use]\nCommand aborted before execution"
                        .to_string(),
                    crate::types::message::ToolResultStatus::Error
                )
            )
        );
    }

    /// CC `powershellProvider.ts:50-54`: the cwd file sits in `os.tmpdir()`
    /// and its path is a single-quoted PowerShell literal with `'` doubled,
    /// so a temp directory with an apostrophe and a space (a profile such as
    /// `C:\Users\O'Brien`) still receives the location.
    #[test]
    fn quoted_temp_directory_matches_official_cwd_file_escaping() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        if !powershell_is_available() {
            return;
        }
        let scratch = Scratch::new("quoted-tmp");
        let sub = scratch.0.join("sub");
        let tmp = scratch.0.join("it's tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        let _tmp = EnvVarGuard::set(if cfg!(windows) { "TEMP" } else { "TMPDIR" }, &tmp);
        let _project = PinnedProjectDir::at(&scratch.0);

        let moved = run_powershell("Set-Location sub", &crate::tool::ToolUseContext::default())
            .map(|output| output.stdout);

        assert_eq!(
            (moved.ok(), crate::bootstrap::state::get_cwd_state()),
            (Some(String::new()), sub)
        );
    }

    /// CC `powershellProvider.ts:11-13,99-101`: on Windows the trailed
    /// command is one `-Command` argument on a CreateProcess command line,
    /// quoted the way Node's spawn quotes it (`"` escaped, a backslash run
    /// before a quote doubled). pwsh must get it back intact: a literal
    /// ending in a backslash prints as written, and the trailer after it
    /// still records the location.
    #[cfg(windows)]
    #[test]
    fn windows_command_line_matches_official_command_argument_round_trip() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        if !powershell_is_available() {
            return;
        }
        let scratch = Scratch::new("windows-quoting");
        let sub = scratch.0.join("sub");
        let _project = PinnedProjectDir::at(&scratch.0);

        let output = run_powershell(
            r#"Set-Location "sub"; Write-Output "C:\quoted dir\""#,
            &crate::tool::ToolUseContext::default(),
        )
        .map(|output| output.stdout);

        assert_eq!(
            (output.ok(), crate::bootstrap::state::get_cwd_state()),
            (Some(r"C:\quoted dir\".to_string()), sub)
        );
    }

    /// CC `Shell.ts:397-399` reads the cwd file with
    /// `readFileSync(..., 'utf8').trim()`: Node keeps a UTF-8 BOM in the text
    /// and ECMAScript `trim` removes it. Windows PowerShell 5.1's
    /// `Out-File -Encoding utf8` writes that BOM; the command here stands in
    /// for it by shadowing `Out-File` (a function outranks the cmdlet) with
    /// one that writes the same bytes.
    #[test]
    fn bom_prefixed_cwd_file_matches_official_trim() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        if !powershell_is_available() {
            return;
        }
        let scratch = Scratch::new("bom-cwd");
        let sub = scratch.0.join("sub");
        let _project = PinnedProjectDir::at(&scratch.0);

        let moved = run_powershell(
            "function Out-File { param([Parameter(ValueFromPipeline = $true)] $InputObject, $FilePath, $Encoding, [switch] $NoNewline) process { [System.IO.File]::WriteAllText($FilePath, $InputObject, [System.Text.UTF8Encoding]::new($true)) } }; Set-Location sub",
            &crate::tool::ToolUseContext::default(),
        )
        .map(|output| output.stdout);

        assert_eq!(
            (moved.ok(), crate::bootstrap::state::get_cwd_state()),
            (Some(String::new()), sub)
        );
    }

    /// `call` on `command` with session writes on (file mode: one output
    /// file, `Shell.ts:289-313`) and then off (the no-write pipe fallback),
    /// each as the model would receive it. The config root and the task
    /// output directory (`getProjectTempDir()` under `CLAUDE_CODE_TMPDIR`)
    /// are inside `scratch`, so file mode leaves nothing behind.
    fn call_in_both_output_modes(
        scratch: &Scratch,
        command: &str,
    ) -> [(String, crate::types::message::ToolResultStatus); 2] {
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", scratch.0.join("config"));
        let _tmp = EnvVarGuard::set("CLAUDE_CODE_TMPDIR", &scratch.0);
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        let call = |write_enabled: &str| {
            let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", write_enabled);
            futures::executor::block_on(call_powershell(
                command,
                &crate::tool::ToolUseContext::default(),
            ))
        };
        let results = [call("1"), call("0")];
        crate::utils::task::disk_output::reset_task_output_dir_for_test();
        results
    }

    /// CC `Shell.ts:289-313`: stdout and stderr share one output file, so the
    /// child's stderr is part of the command's stdout and `result.stderr`
    /// holds only ShellCommand's own notices. The no-write fallback pipes
    /// them apart; `call` puts them back together.
    #[test]
    fn child_stderr_matches_official_merged_output_in_both_output_modes() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        if !powershell_is_available() {
            return;
        }
        let scratch = Scratch::new("merged-output");
        let _project = PinnedProjectDir::at(&scratch.0);

        let merged = (
            "to-stderr".to_string(),
            crate::types::message::ToolResultStatus::Success,
        );
        assert_eq!(
            call_in_both_output_modes(&scratch, "[Console]::Error.WriteLine('to-stderr')"),
            [merged.clone(), merged]
        );
    }

    /// CC `ShellCommand.ts:323-327`: exit code 143 carries the timeout notice
    /// — `formatDuration` of the default two minutes, `2m 0s` — as the whole
    /// of `result.stderr`, while the child's own stderr rides stdout. `call`
    /// throws the `ShellError` (`PowerShellTool.tsx:764-771`), which
    /// `formatError` lays out as exit code, stderr, stdout
    /// (`toolErrors.ts:24-31`). The pipe fallback reaches the same text.
    #[test]
    fn timeout_notice_matches_official_stderr_in_both_output_modes() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        if !powershell_is_available() {
            return;
        }
        let scratch = Scratch::new("timeout-notice");
        let _project = PinnedProjectDir::at(&scratch.0);
        let _default = EnvVarGuard::unset("BASH_DEFAULT_TIMEOUT_MS");
        let _max = EnvVarGuard::unset("BASH_MAX_TIMEOUT_MS");

        let thrown = (
            "Exit code 143\nCommand timed out after 2m 0s\nto-stderr".to_string(),
            crate::types::message::ToolResultStatus::Error,
        );
        assert_eq!(
            call_in_both_output_modes(
                &scratch,
                "[Console]::Error.WriteLine('to-stderr'); exit 143"
            ),
            [thrown.clone(), thrown]
        );
    }

    /// CC `PowerShellTool.tsx:943-958` + `Shell.ts:247-279`: off Windows the
    /// command is sandboxed when `shouldUseSandbox` says so. The provider
    /// re-invokes pwsh with `-EncodedCommand`, /bin/sh runs that inside the
    /// sandbox, and the cwd file lives in the sandbox temp directory
    /// (`powershellProvider.ts:50-53`), the one place the sandbox lets it
    /// write besides the working directory.
    #[cfg(target_os = "macos")]
    #[test]
    fn sandboxed_command_matches_official_sh_wrapped_encoded_invocation() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        if !powershell_is_available() {
            return;
        }
        let scratch = Scratch::new("sandboxed");
        let outside = Scratch::new("sandboxed-outside");
        let config = scratch.0.join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join("settings.json"),
            serde_json::json!({
                "sandbox": { "enabled": true, "enabledPlatforms": ["macos"] }
            })
            .to_string(),
        )
        .unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config);
        let _managed = EnvVarGuard::set(
            "CLAUDE_CODE_MANAGED_SETTINGS_PATH",
            scratch.0.join("missing-managed-settings.json"),
        );
        let _project = PinnedProjectDir::at(&scratch.0);
        let sandboxed = crate::utils::sandbox::sandbox_adapter::is_sandboxing_enabled();

        let inside = run_powershell(
            "Set-Content -Path inside.txt -Value ok; Set-Location sub",
            &crate::tool::ToolUseContext::default(),
        )
        .map(|output| output.stdout);
        let denied = run_powershell(
            &format!(
                "Set-Content -Path '{}' -Value no",
                outside.0.join("denied.txt").display()
            ),
            &crate::tool::ToolUseContext::default(),
        )
        .is_err();

        assert_eq!(
            (
                sandboxed,
                inside.ok(),
                scratch.0.join("inside.txt").is_file(),
                crate::bootstrap::state::get_cwd_state(),
                denied,
                outside.0.join("denied.txt").exists(),
            ),
            (
                true,
                Some(String::new()),
                true,
                scratch.0.join("sub"),
                true,
                false,
            )
        );
    }

    #[test]
    fn powershell_result_budget_matches_official_max_result_size() {
        assert_eq!(
            crate::tool::ToolCall::max_result_size_chars(&PowerShellTool),
            30_000
        );
    }

    /// The metadata axis every prior tool audit found gaps on. Each assertion
    /// names the CC line that supplies the value; the trait default it replaces
    /// is in the doc comment on the override.
    #[test]
    fn powershell_metadata_matches_official_explicit_values() {
        use crate::tool::ToolCall;

        // CC :402 — the trait default is None (no ToolSearch keywords).
        assert_eq!(
            PowerShellTool.search_hint(),
            Some("execute Windows PowerShell commands")
        );
        // CC :459-461. Equal to the trait default here, pinned so a rename of
        // `name()` cannot silently move the dialog header.
        assert_eq!(PowerShellTool.user_facing_name(None), "PowerShell");

        // CC :406-410 `description || 'Run PowerShell command'` — the trait
        // default was the empty string, so the permission dialog showed nothing.
        assert_eq!(
            PowerShellTool.description(&serde_json::json!({"command": "Get-Date"})),
            "Run PowerShell command"
        );
        assert_eq!(
            PowerShellTool.description(&serde_json::json!({
                "command": "Get-Date", "description": "Print the date"
            })),
            "Print the date"
        );
        // JS `||`: the empty string is falsy and falls back.
        assert_eq!(
            PowerShellTool.description(&serde_json::json!({
                "command": "Get-Date", "description": ""
            })),
            "Run PowerShell command"
        );

        // CC :476-485 — trait default was None (no activity line at all).
        assert_eq!(
            PowerShellTool
                .get_activity_description(&serde_json::json!({"command": "Get-Date"}))
                .as_deref(),
            Some("Running Get-Date")
        );
        assert_eq!(
            PowerShellTool
                .get_activity_description(&serde_json::json!({}))
                .as_deref(),
            Some("Running command")
        );
        // `??` (not `||`) at :483 keeps an empty-string description.
        assert_eq!(
            PowerShellTool
                .get_activity_description(&serde_json::json!({
                    "command": "Get-Date", "description": ""
                }))
                .as_deref(),
            Some("Running ")
        );

        // CC :447-449 — trait default was "", which the auto classifier reads
        // as "skip this tool", so PowerShell was invisible to it.
        assert_eq!(
            PowerShellTool.to_auto_classifier_input(&serde_json::json!({
                "command": "Remove-Item -Recurse ."
            })),
            "Remove-Item -Recurse ."
        );

        // CC declares none of these for PowerShell (ast-grep over
        // tools/PowerShellTool/ finds no shouldDefer / getPath /
        // extractSearchText / isDestructive member), so the trait defaults are
        // the alignment.
        assert!(!PowerShellTool.should_defer());
        assert_eq!(
            PowerShellTool.get_path(&serde_json::json!({"command": "Get-Date"})),
            None
        );
        assert!(!PowerShellTool.is_destructive(&serde_json::json!({
            "command": "Remove-Item -Recurse -Force ."
        })));
        // CC :487-489 `isEnabled() { return true }`; the Windows/env gate is
        // the SEPARATE tools-list rail (`tools.ts:150-154`).
        assert!(PowerShellTool.is_enabled());
        // Re-confirmed, not re-derived: CC :416-418 `isConcurrencySafe` →
        // `isReadOnly` (:430-446) → `isReadOnlyCommand(command)` with no AST,
        // which `readOnlyValidation.ts:1174-1177` answers `false` for
        // unconditionally. `is_concurrency_safe` therefore stays on the trait
        // default; `is_read_only` is written out and must agree with it.
        for command in [
            "Get-Date",
            "Get-Content README.md",
            "Get-ChildItem -Recurse",
            // Sync-security path (readOnlyValidation.ts:1112-1158).
            "$(Get-Date)",
            "Get-Content \\\\server\\share\\f",
            "[Math]::Abs(-1)",
            "",
        ] {
            let args = serde_json::json!({ "command": command });
            assert!(
                !PowerShellTool.is_read_only(&args),
                "isReadOnly is constantly false without the AST; command={command:?}"
            );
            assert!(
                !PowerShellTool.is_concurrency_safe(&args),
                "command={command:?}"
            );
        }
    }

    #[test]
    fn powershell_result_truncation_matches_official_line_budget() {
        use crate::tool::ToolCall;
        // CC :855-860 — either stream over the line budget marks the result
        // truncated. The trait default was a flat `false`, so fullscreen
        // click-to-expand never lit up for PowerShell rows.
        let long = "line\n".repeat(200);
        assert!(
            PowerShellTool.is_result_truncated(&crate::tool::ToolOutput::PowerShell(
                sample_output(&long, "", false)
            ))
        );
        assert!(
            PowerShellTool.is_result_truncated(&crate::tool::ToolOutput::PowerShell(
                sample_output("", &long, false)
            ))
        );
        assert!(
            !PowerShellTool.is_result_truncated(&crate::tool::ToolOutput::PowerShell(
                sample_output("one\ntwo", "three", false)
            ))
        );
    }

    #[test]
    fn blocked_sleep_detection_matches_official_first_statement_rules() {
        // CC :221-248. Only the FIRST statement counts, `-Milliseconds` and
        // sub-2s sleeps are fine, and the trailing text rides the message.
        assert_eq!(
            detect_blocked_sleep_pattern("Start-Sleep 5").as_deref(),
            Some("standalone Start-Sleep 5")
        );
        assert_eq!(
            detect_blocked_sleep_pattern("sleep 30").as_deref(),
            Some("standalone Start-Sleep 30")
        );
        assert_eq!(
            detect_blocked_sleep_pattern("Start-Sleep -Seconds 10; Get-Date").as_deref(),
            Some("Start-Sleep 10 followed by: Get-Date")
        );
        assert_eq!(
            detect_blocked_sleep_pattern("start-sleep -s 4 | Get-Date").as_deref(),
            Some("Start-Sleep 4 followed by: Get-Date")
        );
        assert_eq!(detect_blocked_sleep_pattern("Start-Sleep 1"), None);
        assert_eq!(
            detect_blocked_sleep_pattern("Start-Sleep -Milliseconds 500"),
            None
        );
        assert_eq!(detect_blocked_sleep_pattern("Start-Sleep 1.5"), None);
        // Not the first statement.
        assert_eq!(
            detect_blocked_sleep_pattern("Get-Date; Start-Sleep 30"),
            None
        );
        assert_eq!(detect_blocked_sleep_pattern("Get-ChildItem ."), None);
        // Multi-byte input must not panic in the slice-the-rest step.
        assert_eq!(
            detect_blocked_sleep_pattern("Start-Sleep 5; Write-Output '日本語'").as_deref(),
            Some("Start-Sleep 5 followed by: Write-Output '日本語'")
        );
    }

    #[test]
    fn autobackgrounding_denylist_matches_official_canonical_names() {
        // CC :198-213 — both `start-sleep` and the `sleep` built-in alias.
        assert!(!is_autobackgrounding_allowed("Start-Sleep 60"));
        assert!(!is_autobackgrounding_allowed("sleep 60"));
        assert!(is_autobackgrounding_allowed("npm run build"));
        assert!(is_autobackgrounding_allowed(""));
    }

    #[test]
    fn powershell_input_semantic_preprocessing_matches_official_schema() {
        let parsed = crate::tool::ToolCall::normalize_input(
            &PowerShellTool,
            &serde_json::json!({
                "command": "Write-Output ok",
                "timeout": "2500",
                "run_in_background": "true",
                "dangerouslyDisableSandbox": "false"
            }),
        );
        assert_eq!(parsed["timeout"], serde_json::json!(2500));
        assert_eq!(parsed["run_in_background"], serde_json::json!(true));
        assert_eq!(
            parsed["dangerouslyDisableSandbox"],
            serde_json::json!(false)
        );
    }

    #[test]
    fn powershell_search_read_classification_matches_official_alias_and_pipeline_rules() {
        use crate::tool::{SearchOrReadCommand, ToolCall};

        assert_eq!(
            is_search_or_read_powershell_command("Get-ChildItem ."),
            SearchOrReadCommand {
                is_search: true,
                is_read: true,
            }
        );
        assert_eq!(
            is_search_or_read_powershell_command("gc README.md | Write-Output"),
            SearchOrReadCommand {
                is_search: false,
                is_read: true,
            }
        );
        assert_eq!(
            is_search_or_read_powershell_command("sls needle src\\*.rs"),
            SearchOrReadCommand {
                is_search: true,
                is_read: false,
            }
        );
        assert_eq!(
            is_search_or_read_powershell_command("echo hello"),
            SearchOrReadCommand::default()
        );
        assert_eq!(
            is_search_or_read_powershell_command("Get-Content x; Remove-Item y"),
            SearchOrReadCommand::default()
        );
        // The source strips PATHEXT before its single alias lookup.
        assert_eq!(
            is_search_or_read_powershell_command("where.exe git"),
            SearchOrReadCommand::default()
        );
        assert_eq!(
            PowerShellTool.is_search_or_read_command(&serde_json::json!({
                "command": "Select-String -Path src\\*.rs -Pattern needle"
            })),
            Some(SearchOrReadCommand {
                is_search: true,
                is_read: false,
            })
        );
        assert_eq!(
            PowerShellTool.is_search_or_read_command(&serde_json::json!({})),
            Some(SearchOrReadCommand::default())
        );
    }

    #[test]
    fn powershell_tool_maps_official_output_to_model_content_and_display() {
        let data =
            crate::tool::ToolOutput::PowerShell(sample_output("\n\nhello\n", " warn \n", false));
        let (content, status) = crate::tool::ToolCall::map_tool_result_to_tool_result_block_param(
            &PowerShellTool,
            &data,
            "toolu_ps",
        );
        assert_eq!(content, "hello\nwarn");
        assert_eq!(status, crate::types::message::ToolResultStatus::Success);
        // The raw `toolUseResult` carries the unprocessed streams; the
        // render layer parses it back with `ui::parse_output`.
        let raw = crate::tool::ToolCall::tool_use_result(&PowerShellTool, &data)
            .expect("powershell raw rides");
        assert_eq!(raw["stdout"], serde_json::json!("\n\nhello\n"));
        assert_eq!(raw["stderr"], serde_json::json!(" warn \n"));

        let data = crate::tool::ToolOutput::PowerShell(sample_output("", "timeout", true));
        let (content, status) = crate::tool::ToolCall::map_tool_result_to_tool_result_block_param(
            &PowerShellTool,
            &data,
            "toolu_ps",
        );
        assert_eq!(
            content,
            "timeout\n<error>Command was aborted before completion</error>"
        );
        assert_eq!(status, crate::types::message::ToolResultStatus::Error);
    }

    /// CC `PowerShellTool.tsx:563-567`: `/^(\s*\n)+/`, `trimEnd()` and
    /// `trim()` are ECMAScript's — a BOM-only leading line goes and so does a
    /// BOM around stderr, while a trailing NEL stays.
    #[test]
    fn powershell_mapping_trims_match_official_ecmascript_whitespace() {
        let data = crate::tool::ToolOutput::PowerShell(sample_output(
            "\n\u{feff}\nhello\u{85}\n",
            "\u{feff}warn\u{feff}",
            false,
        ));

        assert_eq!(
            crate::tool::ToolCall::map_tool_result_to_tool_result_block_param(
                &PowerShellTool,
                &data,
                "toolu_ps",
            ),
            (
                "hello\u{85}\nwarn".to_string(),
                crate::types::message::ToolResultStatus::Success
            )
        );
    }

    /// CC `PowerShellTool.tsx:723`: `call` trims the command's stdout with
    /// ECMAScript `trimEnd()`, which keeps a trailing NEL.
    #[test]
    fn call_trims_stdout_like_official_trim_end() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        if !powershell_is_available() {
            return;
        }
        let scratch = Scratch::new("trim-end");
        let _project = PinnedProjectDir::at(&scratch.0);

        assert_eq!(
            run_powershell(
                "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); [Console]::Out.Write(\"x$([char]0x85)`n\")",
                &crate::tool::ToolUseContext::default(),
            )
            .map(|output| output.stdout)
            .ok(),
            Some("x\u{85}".to_string())
        );
    }

    #[test]
    fn powershell_tool_visibility_matches_official_windows_build_gate() {
        use crate::utils::build_profile::BuildAudience;

        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        assert!(!is_powershell_tool_enabled_for_platform(
            "macos",
            BuildAudience::AnthropicInternal,
            Some("1")
        ));
        assert!(is_powershell_tool_enabled_for_platform(
            "windows",
            BuildAudience::AnthropicInternal,
            None
        ));
        assert!(!is_powershell_tool_enabled_for_platform(
            "windows",
            BuildAudience::AnthropicInternal,
            Some("0")
        ));
        assert!(!is_powershell_tool_enabled_for_platform(
            "windows",
            BuildAudience::External,
            None
        ));
        assert!(is_powershell_tool_enabled_for_platform(
            "windows",
            BuildAudience::External,
            Some("true")
        ));

        let _disabled = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS");
        let schema = powershell_tool_schema();
        assert_eq!(schema.name, "PowerShell");
        assert!(schema.description.contains("PowerShell Syntax Notes"));
        assert!(
            schema
                .input_schema
                .get("properties")
                .and_then(|properties| properties.get("command"))
                .is_some()
        );
        assert!(
            schema
                .input_schema
                .pointer("/properties/run_in_background")
                .is_some()
        );
        assert!(
            schema
                .input_schema
                .pointer("/properties/dangerouslyDisableSandbox")
                .is_some()
        );
    }

    /// CC reads `isBackgroundTasksDisabled` once, at module load
    /// (`BashTool.tsx:332-334`, shared by PowerShellTool), so the off state
    /// needs its own test — nextest gives it its own process.
    #[test]
    fn powershell_tool_schema_omits_background_when_gate_is_off() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let _enabled = EnvVarGuard::set("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "true");
        let schema = powershell_tool_schema();
        assert!(
            schema
                .input_schema
                .pointer("/properties/run_in_background")
                .is_none()
        );
        assert!(
            schema
                .input_schema
                .pointer("/properties/dangerouslyDisableSandbox")
                .is_some()
        );
    }
}
