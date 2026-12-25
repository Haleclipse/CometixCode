//! Executes embedded shell commands in skill/command markdown prompts.
//!
//! Maps to: CC `utils/promptShellExecution.ts`.
//!
//! The official runtime expands two markdown syntaxes before injecting a
//! prompt into the conversation:
//! - fenced blocks: <code>```!\ncommand\n```</code>
//! - inline commands: <code>!`command`</code>
//!
//! This Rust port preserves the same responsibility boundary: prompt expansion
//! lives in `utils/`, while concrete shell execution remains in Bash/PowerShell
//! tool modules and permission decisions remain in `utils/permissions`.

use crate::utils::frontmatter_parser::FrontmatterShell;
use crate::utils::string_utils::JsTrim as _;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MalformedCommandError {
    pub message: String,
}

impl MalformedCommandError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for MalformedCommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for MalformedCommandError {}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PromptShellMatch {
    /// `match[0]`.
    pattern: String,
    /// `match[1]?.trim()`.
    command: String,
}

/// Maps to: CC `utils/promptShellExecution.ts:69-74`
/// `executeShellCommandsInPrompt(text, context, slashCommandName, shell)`.
///
/// The `allowed-tools` widening is NOT applied here. CC's callers hand in a
/// context whose `getAppState` is already overridden — see
/// `loadSkillsDir.ts:375-395` (skills) and `loadPluginCommands.ts:378` — and
/// they do not agree on the composition rule, so the choice belongs to the
/// caller, not to this function.
///
/// CC `:92-140` runs every match at once (`Promise.all`), the block matches
/// and then the inline ones, an inline match inside a block included; each
/// replaces the first occurrence of its `match[0]` in the result
/// (`result.replace(match[0], () => output)`), as written. Here each match
/// runs on its own thread, and the replacements and the error follow the
/// match order: one of the orders CC's completion order can take, where CC
/// rejects with the first failure to settle and leaves the other commands
/// running; this returns once every command has finished. Each thread holds
/// a clone of the context (its stores shared, its message list copied, where
/// CC passes the one object), and a classifier side query there starts a
/// runtime of its own, the thread having none.
pub fn execute_shell_commands_in_prompt(
    text: &str,
    context: &crate::tool::ToolUseContext,
    slash_command_name: &str,
    shell: Option<FrontmatterShell>,
) -> Result<String, MalformedCommandError> {
    let matches = collect_prompt_shell_matches(text);
    if matches.is_empty() {
        return Ok(text.to_string());
    }

    // The caller's async context goes with each command (PORTING A5).
    let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
    let outputs = std::thread::scope(|scope| {
        let runs = matches
            .iter()
            .map(|prompt_match| {
                let context = context.clone();
                let async_context = async_context.clone();
                // The 8 MiB the REPL's heavy worker threads get; the command's
                // permission check (the bash parser, a classifier side query
                // on a runtime of its own) ran on the caller's thread before.
                std::thread::Builder::new()
                    .stack_size(8 * 1024 * 1024)
                    .spawn_scoped(scope, move || {
                        async_context.sync_scope(|| {
                            execute_prompt_shell_command(
                                &prompt_match.command,
                                &prompt_match.pattern,
                                &context,
                                slash_command_name,
                                shell,
                            )
                        })
                    })
            })
            .collect::<Vec<_>>();
        runs.into_iter()
            .map(|run| match run {
                Ok(run) => run
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                // A thread that could not start fails its command as any
                // other error would (`formatBashError`'s last branch).
                Err(error) => Err(MalformedCommandError::new(format!("[Error]\n{error}"))),
            })
            .collect::<Vec<_>>()
    });

    let mut result = text.to_string();
    for (prompt_match, output) in matches.iter().zip(outputs) {
        result = result.replacen(&prompt_match.pattern, &output?, 1);
    }
    Ok(result)
}

fn execute_prompt_shell_command(
    command: &str,
    pattern: &str,
    context: &crate::tool::ToolUseContext,
    slash_command_name: &str,
    shell: Option<FrontmatterShell>,
) -> Result<String, MalformedCommandError> {
    let use_powershell = matches!(shell, Some(FrontmatterShell::PowerShell))
        && crate::utils::shell::shell_tool_utils::is_powershell_tool_enabled();
    let tool_name = if use_powershell { "PowerShell" } else { "Bash" };
    let input = serde_json::json!({ "command": command });
    let effective_context = context;

    let permission =
        crate::utils::permissions::permissions::has_permissions_to_use_tool_with_context(
            crate::utils::permissions::permissions::HasPermissionsToUseToolParams {
                tool_use_id: "",
                tool_name,
                mcp_info: None,
                input_summary: command,
                input: &input,
                context: &effective_context.get_app_state().tool_permission_context,
                // Maps to CC classifyYoloAction(context.messages, ...).
                messages: &effective_context.messages,
                // CC `promptShellExecution.ts:98-104` passes the whole
                // `context`, its denial counter included.
                app_store: Some(&effective_context.app_store),
                local_denial_tracking: effective_context.local_denial_tracking.clone(),
                // Maps to: CC `context.abortController.signal` → classifyYoloAction / sideQuery.
                abort_signal: Some(effective_context.abort_controller.signal()),
            },
            Some(&effective_context),
        );

    if !matches!(
        permission,
        crate::utils::permissions::permissions::HasPermissionsToUseToolResult::Allow { .. }
    ) {
        let message = match permission {
            crate::utils::permissions::permissions::HasPermissionsToUseToolResult::Aborted(
                error,
            ) => {
                return Err(MalformedCommandError::new(format!("[Error]\n{error}")));
            }
            crate::utils::permissions::permissions::HasPermissionsToUseToolResult::Deny(
                request,
            )
            | crate::utils::permissions::permissions::HasPermissionsToUseToolResult::Ask(request) => {
                request.message
            }
            crate::utils::permissions::permissions::HasPermissionsToUseToolResult::Allow {
                ..
            } => {
                unreachable!()
            }
        };
        // CC `promptShellExecution.ts:106-113`: the debug line names the
        // command; the error names the pattern and the decision's message,
        // `'Permission denied'` when it is empty.
        crate::utils::debug::log_for_debugging(&format!(
            "Shell command permission check failed for command in {slash_command_name}: {command}. Error: {message}"
        ));
        let message = if message.is_empty() {
            "Permission denied"
        } else {
            message.as_str()
        };
        return Err(MalformedCommandError::new(format!(
            "Shell command permission check failed for pattern \"{pattern}\": {message}"
        )));
    }

    if use_powershell {
        return execute_powershell_prompt_command(&input, &effective_context, pattern);
    }
    execute_bash_prompt_command(&input, &effective_context, pattern)
}

fn execute_bash_prompt_command(
    input: &serde_json::Value,
    context: &crate::tool::ToolUseContext,
    pattern: &str,
) -> Result<String, MalformedCommandError> {
    match crate::tools::bash_tool::bash_output(input, context, None, None) {
        // CC's `call` throws the `ShellError` (`BashTool.tsx:967-977`), and
        // the expansion fails on it (`promptShellExecution.ts:130-135`).
        Ok(output) if output.shell_error.is_some() => Err(format_bash_error(
            "",
            output.shell_error.as_ref(),
            pattern,
            false,
        )),
        Ok(output) => {
            let (stdout, stderr) = (output.stdout.clone(), output.stderr.clone());
            Ok(processed_output(
                &crate::tools::bash_tool::BashTool,
                &crate::tool::ToolOutput::Bash(output),
                &stdout,
                &stderr,
            ))
        }
        Err(message) => Err(format_bash_error(&message, None, pattern, false)),
    }
}

fn execute_powershell_prompt_command(
    input: &serde_json::Value,
    context: &crate::tool::ToolUseContext,
    pattern: &str,
) -> Result<String, MalformedCommandError> {
    // CC `promptShellExecution.ts:115` `shellTool.call({ command }, context)`.
    match crate::tools::powershell_tool::powershell_output(input, context, None, None) {
        Ok(output) => {
            let (stdout, stderr) = (output.stdout.clone(), output.stderr.clone());
            Ok(processed_output(
                &crate::tools::powershell_tool::PowerShellTool,
                &crate::tool::ToolOutput::PowerShell(output),
                &stdout,
                &stderr,
            ))
        }
        Err(error) => Err(format_bash_error(
            error.content(),
            error.shell_error(),
            pattern,
            false,
        )),
    }
}

/// CC `promptShellExecution.ts:116-126`: the shell tool's
/// `processToolResultBlock(shellTool, data, randomUUID())` — mapping, empty
/// marker, persistence past the tool's threshold — and its content when it
/// is a string, else `formatBashOutput(data.stdout, data.stderr)` (an image
/// block).
fn processed_output(
    tool: &dyn crate::tool::ToolCall,
    data: &crate::tool::ToolOutput,
    stdout: &str,
    stderr: &str,
) -> String {
    use crate::utils::tool_result_storage::{
        ProcessedToolResultContent, process_tool_result_block,
    };
    match process_tool_result_block(tool, data, &uuid::Uuid::new_v4().to_string()) {
        ProcessedToolResultContent::Text(content) => content,
        ProcessedToolResultContent::Blocks => format_bash_output(stdout, stderr, false),
    }
}

/// Maps to: CC `promptShellExecution.ts:145-165` `formatBashOutput`.
fn format_bash_output(stdout: &str, stderr: &str, inline: bool) -> String {
    let mut parts = Vec::new();
    if !stdout.js_trim().is_empty() {
        parts.push(stdout.js_trim().to_string());
    }
    if !stderr.js_trim().is_empty() {
        if inline {
            parts.push(format!("[stderr: {}]", stderr.js_trim()));
        } else {
            parts.push(format!("[stderr]\n{}", stderr.js_trim()));
        }
    }
    parts.join(if inline { " " } else { "\n" })
}

/// Maps to: CC `promptShellExecution.ts:167-183` `formatBashError(e,
/// pattern, inline)`. `shell_error` is the `e instanceof ShellError` branch;
/// any other error contributes `errorMessage(e)`, which is `message`.
fn format_bash_error(
    message: &str,
    shell_error: Option<&crate::utils::errors::ShellError>,
    pattern: &str,
    inline: bool,
) -> MalformedCommandError {
    if let Some(error) = shell_error {
        if error.interrupted {
            return MalformedCommandError::new(format!(
                "Shell command interrupted for pattern \"{pattern}\": [Command interrupted]"
            ));
        }
        let output = format_bash_output(&error.stdout, &error.stderr, inline);
        return MalformedCommandError::new(format!(
            "Shell command failed for pattern \"{pattern}\": {output}"
        ));
    }
    MalformedCommandError::new(if inline {
        format!("[Error: {message}]")
    } else {
        format!("[Error]\n{message}")
    })
}

/// CC `[...blockMatches, ...inlineMatches]` (`promptShellExecution.ts:89-93`),
/// the inline scan gated on `text.includes('!`')`, each kept when its command
/// is non-empty (`:94-95`).
fn collect_prompt_shell_matches(text: &str) -> Vec<PromptShellMatch> {
    let mut matches = collect_block_matches(text);
    if text.contains("!`") {
        matches.extend(collect_inline_matches(text));
    }
    matches
}

/// Maps to CC `BLOCK_PATTERN` (`promptShellExecution.ts:49`), an ECMAScript
/// regex: `\s` is JS whitespace.
static BLOCK_PATTERN: std::sync::LazyLock<regress::Regex> = std::sync::LazyLock::new(|| {
    regress::Regex::new(r"```!\s*\n?([\s\S]*?)\n?```").expect("valid promptShellExecution.ts regex")
});

/// Maps to CC `INLINE_PATTERN` (`promptShellExecution.ts:56`), an ECMAScript
/// regex with its lookbehind: `!` at the start of a line or after JS
/// whitespace.
static INLINE_PATTERN: std::sync::LazyLock<regress::Regex> = std::sync::LazyLock::new(|| {
    regress::Regex::with_flags(r"(?<=^|\s)!`([^`]+)`", "m")
        .expect("valid promptShellExecution.ts regex")
});

/// Each match of `pattern` with its command, `match[1]?.trim()` (ECMAScript
/// whitespace), kept when non-empty (`promptShellExecution.ts:94-95`).
fn collect_pattern_matches(pattern: &regress::Regex, text: &str) -> Vec<PromptShellMatch> {
    pattern
        .find_iter(text)
        .filter_map(|found| {
            let command = text[found.group(1)?].js_trim().to_string();
            (!command.is_empty()).then(|| PromptShellMatch {
                pattern: text[found.start()..found.end()].to_string(),
                command,
            })
        })
        .collect()
}

fn collect_block_matches(text: &str) -> Vec<PromptShellMatch> {
    collect_pattern_matches(&BLOCK_PATTERN, text)
}

fn collect_inline_matches(text: &str) -> Vec<PromptShellMatch> {
    collect_pattern_matches(&INLINE_PATTERN, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_shell_matcher_finds_official_block_and_inline_forms() {
        let matches = collect_prompt_shell_matches(
            "a !`echo inline` b foo!`skip`\n```!\necho block\n```\n`code`!`skip2`",
        );
        let commands = matches
            .iter()
            .map(|entry| entry.command.as_str())
            .collect::<Vec<_>>();
        // `[...blockMatches, ...inlineMatches]`: the block first.
        assert_eq!(commands, vec!["echo block", "echo inline"]);
    }

    /// CC `promptShellExecution.ts:89-93`: an inline match inside a block is
    /// a match too.
    #[test]
    fn an_inline_command_inside_a_block_is_matched_like_official() {
        let matches = collect_prompt_shell_matches("```!\necho a !`echo b`\n```");
        let commands = matches
            .iter()
            .map(|entry| entry.command.as_str())
            .collect::<Vec<_>>();
        assert_eq!(commands, vec!["echo a !`echo b`", "echo b"]);
    }

    /// CC `promptShellExecution.ts:92-140`: each match replaces the first
    /// occurrence of its text, so a refused `foo!`…`` ahead of the matched
    /// one is the one replaced; and every command runs, so one failing does
    /// not keep the others from running.
    #[test]
    fn every_command_runs_and_its_text_is_replaced_at_its_first_occurrence_like_official() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = std::env::temp_dir().join(format!(
            "cometix-prompt-shell-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let project = crate::utils::test_env::PinnedProjectDir::at(&root);
        let context = context_allowing(&["Bash(printf *)", "Bash(touch *)"]);

        let expanded = execute_shell_commands_in_prompt(
            "foo!`printf x` and !`printf x`",
            &context,
            "/skill",
            None,
        )
        .expect("allowed shell commands expand");
        assert_eq!(expanded, "foox and !`printf x`");

        // A write inside the working directory passes the path check only in
        // acceptEdits (`pathValidation.ts:199-211`), which runs before the
        // allow rules (`bashPermissions.ts:1106-1122`).
        context.tool_permission_context_mut().mode =
            crate::types::permissions::PermissionMode::AcceptEdits;
        let error = execute_shell_commands_in_prompt(
            "!`printf a; false` !`touch ran-anyway`",
            &context,
            "/skill",
            None,
        )
        .expect_err("a failing command fails the expansion");
        let ran = root.join("ran-anyway").exists();
        drop(project);
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            error
                .message
                .starts_with("Shell command failed for pattern \"!`printf a; false`\""),
            "{}",
            error.message
        );
        assert!(ran, "the other command still ran");
    }

    /// CC `INLINE_PATTERN` is a regex scan: a `!` its lookbehind refuses
    /// does not swallow the text up to the next backtick, so a later `!`
    /// still matches; the lookbehind's `\s` is ECMAScript whitespace (U+0085
    /// is not), and the command's `trim()` is too (U+FEFF goes).
    #[test]
    fn the_inline_pattern_scans_like_the_official_regex() {
        let matches = collect_prompt_shell_matches(
            "a!`x !`echo later` y\u{85}!`echo nel` z !`\u{feff}echo bom`",
        );
        let commands = matches
            .iter()
            .map(|entry| entry.command.as_str())
            .collect::<Vec<_>>();
        assert_eq!(commands, vec!["echo later", "echo bom"]);
    }

    /// CC's callers own the widening, so the test does what
    /// `loadSkillsDir.ts:377-392` does: put the `allowed-tools` rules on the
    /// `command` source of the context handed in.
    fn context_allowing(specs: &[&str]) -> crate::tool::ToolUseContext {
        use crate::types::permissions::PermissionRuleSource;
        use crate::utils::permissions::permission_rule_parser::permission_rule_value_from_string;

        let context = crate::tool::ToolUseContext::default();
        context
            .tool_permission_context_mut()
            .always_allow_rules
            .insert(
                PermissionRuleSource::Command,
                specs
                    .iter()
                    .map(|spec| permission_rule_value_from_string(spec))
                    .collect(),
            );
        context
    }

    #[test]
    fn execute_shell_commands_in_prompt_runs_allowed_bash_commands() {
        let context = context_allowing(&["Bash(printf *)"]);
        let expanded = execute_shell_commands_in_prompt(
            "Inline !`printf inline-output`\n```!\nprintf block-output\n```",
            &context,
            "/skill",
            None,
        )
        .expect("allowed shell commands expand");

        assert!(expanded.contains("Inline inline-output"));
        assert!(expanded.contains("block-output"));
        assert!(!expanded.contains("!`"));
        assert!(!expanded.contains("```!"));
    }

    /// CC `promptShellExecution.ts:116-126`: the replacement is the Bash
    /// tool's `processToolResultBlock` content — its end trimmed by
    /// ECMAScript whitespace (U+0085 stays), and
    /// `maybePersistLargeToolResult`'s marker for empty output. `true` is
    /// read-only and needs no rule.
    #[test]
    fn a_prompt_command_expands_to_the_tools_processed_result_like_official() {
        let context = context_allowing(&["Bash(printf *)"]);
        let expanded = execute_shell_commands_in_prompt(
            "A !`printf 'kept\\302\\205 '` B !`true` C",
            &context,
            "/skill",
            None,
        )
        .expect("allowed shell commands expand");

        assert_eq!(expanded, "A kept\u{85} B (Bash completed with no output) C");
    }

    /// CC's prompt shell expansion runs PowerShell through
    /// `PowerShellTool.call` → `exec`, which spawns at `pwd()`
    /// (`utils/Shell.ts:218`) — after a main-thread `cd sub`
    /// (`Shell.ts:447-464` `setCwd`), the cwd state. The process cwd is not
    /// that directory here. A host without PowerShell never spawns the command,
    /// so the test returns early, as the parser tests branch on the same probe.
    #[test]
    fn powershell_prompt_commands_spawn_at_the_cwd_state_like_official_pwd() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        crate::utils::shell::powershell_detection::reset_powershell_cache();
        if crate::utils::shell::powershell_detection::get_cached_powershell_path().is_none() {
            return;
        }
        let root = std::env::temp_dir().join(format!(
            "cometix-prompt-powershell-cwd-state-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(root.join("sub")).unwrap();
        // Node-semantics realpath, as PowerShell reports the location; std
        // `canonicalize` would add `\\?\` on Windows.
        let root = crate::utils::fs_operations::get_fs_implementation()
            .realpath_sync(&root)
            .unwrap();
        let sub = root.join("sub");
        let _project = crate::utils::test_env::PinnedProjectDir::at(&root);
        crate::bootstrap::state::set_cwd_state(&sub);

        let content = execute_powershell_prompt_command(
            &serde_json::json!({"command": "(Get-Location).Path"}),
            &crate::tool::ToolUseContext::default(),
            "!`(Get-Location).Path`",
        )
        .expect("the command runs");
        assert_eq!(content.trim(), sub.display().to_string());
        let _ = std::fs::remove_dir_all(root);
    }

    /// CC `formatBashOutput` (`promptShellExecution.ts:145-165`) trims with
    /// ECMAScript `trim()`: a BOM goes (a BOM-only stderr is no part at
    /// all), a NEL stays.
    #[test]
    fn format_bash_output_matches_official_trim() {
        assert_eq!(
            [
                format_bash_output("\u{feff}out\u{85}", "\u{feff}", false),
                format_bash_output("", " \u{85} ", true),
            ],
            ["out\u{85}".to_string(), "[stderr: \u{85}]".to_string()]
        );
    }

    #[test]
    fn execute_shell_commands_in_prompt_denies_unallowed_bash_commands() {
        let context = crate::tool::ToolUseContext::default();
        let error = execute_shell_commands_in_prompt(
            "Denied !`printf denied-output`",
            &context,
            "/skill",
            None,
        )
        .expect_err("default permissions ask, so prompt shell expansion fails safely");

        // CC `promptShellExecution.ts:110-112`: the pattern and the ask's own
        // message, not the debug line's `for command in …`.
        let prefix =
            "Shell command permission check failed for pattern \"!`printf denied-output`\": ";
        assert!(error.message.starts_with(prefix), "{}", error.message);
        assert!(error.message.len() > prefix.len(), "{}", error.message);
    }
}

#[cfg(test)]
mod phase_tp_d_tests {
    use super::*;
    use crate::utils::test_env::TEST_ENV_LOCK;

    /// CC `promptShellExecution.ts:130-135`, `:167-183`: a command the Bash
    /// tool throws a `ShellError` for fails the expansion with
    /// `Shell command failed for pattern "<pattern>": ` and the error's
    /// output, its stderr under `[stderr]`.
    #[test]
    fn a_failing_prompt_command_fails_the_expansion_like_official() {
        use crate::types::permissions::PermissionRuleSource;
        use crate::utils::permissions::permission_rule_parser::permission_rule_value_from_string;

        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Relative, so the path stays inside the working directory and the
        // permission check passes it; outside it, `ls` is asked about.
        let missing = std::path::PathBuf::from(format!(
            "cometix-phase-prompt-shell-missing-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let context = crate::tool::ToolUseContext::default();
        context
            .tool_permission_context_mut()
            .always_allow_rules
            .insert(
                PermissionRuleSource::Command,
                vec![permission_rule_value_from_string("Bash(ls *)")],
            );
        let pattern = format!("!`ls {}`", missing.display());

        let error = execute_shell_commands_in_prompt(
            &format!("Listing: {pattern}"),
            &context,
            "/phase-skill",
            None,
        )
        .expect_err("a failing command fails the expansion");

        let prefix = format!("Shell command failed for pattern \"{pattern}\": [stderr]\n");
        assert!(error.message.starts_with(&prefix), "{}", error.message);
        assert!(
            error.message.contains("No such file or directory"),
            "{}",
            error.message
        );
    }
}
