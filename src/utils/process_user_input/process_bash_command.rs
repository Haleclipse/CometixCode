//! Bash-mode (`!`) submission normalization.
//!
//! Maps to: CC `utils/processUserInput/processBashCommand.tsx` — the third
//! member of the `processUserInput` family, alongside `processTextPrompt` and
//! `processSlashCommand`.
//!
//! Split of responsibility versus CC: upstream's function is `async` and
//! awaits the shell tool's `call` between showing its progress and building
//! the messages. The iocraft submit handler cannot block, so CC's function is
//! cut at the await: [`execute_bash_command`] is the `call` with its
//! `try`/`catch` (the REPL runs it on its own thread and renders the
//! progress it reports), and [`process_bash_command`] builds the messages
//! from the [`BashCommandOutcome`] it returns, `shouldQuery: false` on all
//! of them.

use super::ProcessUserInputBaseResult;
use crate::constants::query_source::QuerySource;
use crate::types::message::{RenderableMessage, RenderableMessageKind, UserMessage};
use crate::utils::xml::escape_xml;

/// One `onProgress` render of CC's `!` command (`processBashCommand.tsx:
/// 79-93`): the `BashModeProgress` progress, and the UI the tool last set
/// through the `bashModeContext` setter, drawn beneath it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BashModeProgressUpdate {
    pub progress: crate::components::bash_mode_progress::BashModeShellProgress,
    /// The setter's `jsx`: the only UI the Bash tool sets is its background
    /// hint (`BashTool.tsx:1450-1455`), until it clears it.
    pub background_hint: bool,
}

/// Maps to: CC `processBashCommand.tsx:43-44`, the local `usePowerShell`
/// (not a hook): the tool-list gate, then `defaultShell`.
pub fn use_powershell() -> bool {
    crate::utils::shell::shell_tool_utils::is_powershell_tool_enabled()
        && crate::utils::shell::resolve_default_shell::resolve_default_shell() == "powershell"
}

/// Maps to: CC `processBashCommand.tsx:68-203` up to the messages: the shell
/// tool's `call` under `bashModeContext`, and what it returned or threw as
/// an outcome. Runs on the calling thread.
///
/// `context` is the turn's, controller included, with a setter of the
/// command's own (`:70-76`), which keeps what the tool sets for the next
/// progress render; having one is also what lets the shell tool register the
/// command as a foreground task past its threshold (`BashTool.tsx:1427-1445`),
/// whose cleanup kills it at exit.
pub fn execute_bash_command(
    input: &str,
    mut context: crate::tool::ToolUseContext,
    mut on_progress: impl FnMut(BashModeProgressUpdate),
) -> BashCommandOutcome {
    use std::sync::atomic::Ordering;
    let background_hint = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    context.set_local_ui = crate::tool::SetLocalUi::new({
        let background_hint = std::sync::Arc::clone(&background_hint);
        move |args| {
            background_hint.store(
                matches!(
                    args,
                    Some(crate::tool::LocalUiArgs {
                        element: crate::tool::LocalUiElement::BackgroundHint,
                        ..
                    })
                ),
                Ordering::Release,
            );
        }
    });
    // User-initiated `!` commands run outside the sandbox (`:95-98`).
    let args = serde_json::json!({
        "command": input,
        "dangerouslyDisableSandbox": true,
    });
    if use_powershell() {
        let mut progress = |data: crate::tools::powershell_tool::PowerShellProgressData| {
            on_progress(BashModeProgressUpdate {
                progress: crate::components::bash_mode_progress::BashModeShellProgress {
                    output: data.output,
                    full_output: data.full_output,
                    elapsed_time_seconds: Some(data.elapsed_time_seconds),
                    total_lines: Some(data.total_lines),
                    total_bytes: Some(data.total_bytes),
                    timeout_ms: data.timeout_ms,
                },
                background_hint: background_hint.load(Ordering::Acquire),
            });
        };
        let outcome = crate::tools::powershell_tool::powershell_output(
            &args,
            &context,
            None,
            Some(&mut progress),
        );
        return match outcome {
            Ok(output) => {
                let stdout = output.stdout.clone();
                let stderr = output.stderr.clone();
                let data = crate::tool::ToolOutput::PowerShell(
                    crate::tools::powershell_tool::PowerShellOutput {
                        stderr: String::new(),
                        ..output
                    },
                );
                completed(
                    &crate::tools::powershell_tool::PowerShellTool,
                    &data,
                    &stdout,
                    stderr,
                )
            }
            // `catch (e)` (`:166-202`).
            Err(error) => match error.shell_error() {
                Some(shell_error) if shell_error.interrupted => BashCommandOutcome::Interrupted,
                Some(shell_error) => BashCommandOutcome::ShellError {
                    stdout: shell_error.stdout.clone(),
                    stderr: shell_error.stderr.clone(),
                },
                None => BashCommandOutcome::Failed {
                    message: error.message().unwrap_or_default().to_string(),
                },
            },
        };
    }
    let mut progress = |data: crate::tools::bash_tool::BashProgressData| {
        on_progress(BashModeProgressUpdate {
            progress: crate::components::bash_mode_progress::BashModeShellProgress {
                output: data.output,
                full_output: data.full_output,
                elapsed_time_seconds: Some(data.elapsed_time_seconds),
                total_lines: Some(data.total_lines),
                total_bytes: data.total_bytes,
                timeout_ms: data.timeout_ms,
            },
            background_hint: background_hint.load(Ordering::Acquire),
        });
    };
    match crate::tools::bash_tool::bash_output(&args, &context, None, Some(&mut progress)) {
        // A run `call` throws for comes back with its `ShellError`.
        Ok(output) => match output.shell_error {
            Some(error) if error.interrupted => BashCommandOutcome::Interrupted,
            Some(error) => BashCommandOutcome::ShellError {
                stdout: error.stdout,
                stderr: error.stderr,
            },
            None => {
                let stdout = output.stdout.clone();
                let stderr = output.stderr.clone();
                let data = crate::tool::ToolOutput::Bash(crate::tools::bash_tool::BashOutput {
                    stderr: String::new(),
                    ..output
                });
                completed(&crate::tools::bash_tool::BashTool, &data, &stdout, stderr)
            }
        },
        Err(message) => BashCommandOutcome::Failed { message },
    }
}

/// CC `processBashCommand.tsx:139-155`: the stdout row is the content of
/// `processToolResultBlock(shellTool, { ...data, stderr: '' }, randomUUID())`
/// when it is a string, else the escaped raw stdout; the stderr row is the
/// tool's own.
fn completed(
    tool: &dyn crate::tool::ToolCall,
    data: &crate::tool::ToolOutput,
    raw_stdout: &str,
    stderr: String,
) -> BashCommandOutcome {
    use crate::utils::tool_result_storage::{
        ProcessedToolResultContent, process_tool_result_block,
    };
    let stdout = match process_tool_result_block(tool, data, &uuid::Uuid::new_v4().to_string()) {
        ProcessedToolResultContent::Text(content) => content,
        ProcessedToolResultContent::Blocks => escape_xml(raw_stdout),
    };
    BashCommandOutcome::Completed { stdout, stderr }
}

/// What the shell did, mapped onto CC's four `processBashCommand` exits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BashCommandOutcome {
    /// CC's `try` path: the tool returned data.
    Completed { stdout: String, stderr: String },
    /// CC `catch (e) { if (e instanceof ShellError) { if (e.interrupted)`
    /// (`processBashCommand.tsx:168`) — Ctrl-C or a timeout killed it.
    Interrupted,
    /// CC's non-interrupted `ShellError` (`:179-189`): its own halves, both
    /// escaped.
    ShellError { stdout: String, stderr: String },
    /// CC's final `catch` (`:190-202`), which renders `Command failed: …`.
    Failed { message: String },
}

fn user_row(content: String) -> RenderableMessage {
    RenderableMessage::user(uuid::Uuid::new_v4().to_string(), content)
}

fn row_of(message: UserMessage) -> RenderableMessage {
    RenderableMessage {
        uuid: message.uuid.clone(),
        kind: RenderableMessageKind::User { message },
    }
}

/// Maps to: CC `processBashCommand(...)` (`processBashCommand.tsx:27-205`).
///
/// Every exit is `[caveat, userMessage, …]` with `shouldQuery: false`: a `!`
/// command is something the user ran on the side, so it never starts a turn,
/// and the caveat tells the model not to answer the output as if it had been
/// addressed to it (see `create_synthetic_user_caveat_message`).
pub fn process_bash_command(
    command: &str,
    outcome: BashCommandOutcome,
    attachment_messages: Vec<RenderableMessage>,
) -> ProcessUserInputBaseResult {
    use crate::constants::xml::{BASH_INPUT_TAG, BASH_STDERR_TAG, BASH_STDOUT_TAG};

    let mut messages = vec![
        row_of(crate::utils::messages::create_synthetic_user_caveat_message()),
        // CC `createUserMessage({ content: prepareUserContent({ inputString:
        // `<bash-input>${inputString}</bash-input>`, precedingInputBlocks }) })`
        // (:46-51). `precedingInputBlocks` — pasted blocks that preceded the
        // command — has no Rust caller yet; it would prepend blocks here.
        user_row(format!("<{BASH_INPUT_TAG}>{command}</{BASH_INPUT_TAG}>")),
    ];

    match outcome {
        // CC :168-178. Note the ordering: the interruption marker comes BEFORE
        // the attachments here, where the other exits put attachments first.
        // And there is no bash-stdout/bash-stderr row at all — an interrupted
        // command reports the interrupt, not partial output.
        BashCommandOutcome::Interrupted => {
            messages.push(row_of(
                crate::utils::messages::create_user_interruption_message(false),
            ));
            messages.extend(attachment_messages);
        }
        BashCommandOutcome::Completed { stdout, stderr } => {
            messages.extend(attachment_messages);
            // Both tags ride ONE message (:155-160). `stdout` is NOT escaped:
            // CC passes the `processToolResultBlock` output through verbatim
            // because it may contain a trusted `<persisted-output>` wrapper,
            // and escaping would turn that structural tag into text the model
            // can no longer parse (:145-151). `stderr` is escaped.
            messages.push(user_row(format!(
                "<{BASH_STDOUT_TAG}>{stdout}</{BASH_STDOUT_TAG}><{BASH_STDERR_TAG}>{}</{BASH_STDERR_TAG}>",
                escape_xml(&stderr)
            )));
        }
        // CC :179-189 — both halves escaped, the thrown error's own.
        BashCommandOutcome::ShellError { stdout, stderr } => {
            messages.extend(attachment_messages);
            messages.push(user_row(format!(
                "<{BASH_STDOUT_TAG}>{}</{BASH_STDOUT_TAG}><{BASH_STDERR_TAG}>{}</{BASH_STDERR_TAG}>",
                escape_xml(&stdout),
                escape_xml(&stderr)
            )));
        }
        // CC :190-202 — stderr only, prefixed with `Command failed: `.
        BashCommandOutcome::Failed { message } => {
            messages.extend(attachment_messages);
            messages.push(user_row(format!(
                "<{BASH_STDERR_TAG}>Command failed: {}</{BASH_STDERR_TAG}>",
                escape_xml(&message)
            )));
        }
    }

    ProcessUserInputBaseResult {
        messages,
        should_query: false,
        allowed_tools: None,
        local_action: None,
        query_source: QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}

#[cfg(test)]
mod phase_tp_d_tests {
    use super::*;
    use crate::utils::test_env::{PinnedProjectDir, TEST_ENV_LOCK};

    fn texts(result: &ProcessUserInputBaseResult) -> Vec<String> {
        result
            .messages
            .iter()
            .filter_map(|message| match &message.kind {
                RenderableMessageKind::User { message } => Some(
                    message
                        .content
                        .iter()
                        .filter_map(|block| match block {
                            crate::types::message::UserContent::Text(text)
                            | crate::types::message::UserContent::MetaText(text) => {
                                Some(text.text.clone())
                            }
                            _ => None,
                        })
                        .collect::<String>(),
                ),
                _ => None,
            })
            .collect()
    }

    /// CC `processBashCommand.tsx:179-189`: a command the Bash tool throws a
    /// non-interrupted `ShellError` for shows the error's own halves, both
    /// escaped — its stdout is empty and its stderr is the run's output
    /// (`BashTool.tsx:967-977`). The REPL hands the error's halves over as
    /// they are; this runs the command and builds the rows the same way.
    #[test]
    fn a_failing_bang_command_shows_its_escaped_error_output_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = std::env::temp_dir().join(format!(
            "cometix-phase-bang-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let project = PinnedProjectDir::at(&root);
        let command = "printf 'a < b & c > d'; exit 1";
        let output = crate::tools::bash_tool::bash_output(
            &serde_json::json!({"command": command, "dangerouslyDisableSandbox": true}),
            &crate::tool::ToolUseContext::default(),
            None,
            None,
        )
        .expect("the command ran");
        drop(project);
        let _ = std::fs::remove_dir_all(&root);

        let error = output.shell_error.expect("a failing run throws");
        assert!(!error.interrupted);
        let result = process_bash_command(
            command,
            BashCommandOutcome::ShellError {
                stdout: error.stdout,
                stderr: error.stderr,
            },
            Vec::new(),
        );
        assert!(!result.should_query);
        assert_eq!(
            texts(&result).last().map(String::as_str),
            Some("<bash-stdout></bash-stdout><bash-stderr>a &lt; b &amp; c &gt; d</bash-stderr>")
        );
    }

    /// CC `processBashCommand.tsx:166-178`: an interrupted `ShellError` (a
    /// timeout's kill) answers with the interruption message and no
    /// bash-stdout/bash-stderr row.
    #[test]
    fn an_interrupted_bang_command_answers_with_the_interruption_like_official() {
        let result = process_bash_command("sleep 100", BashCommandOutcome::Interrupted, Vec::new());
        let texts = texts(&result);
        assert!(!result.should_query);
        assert_eq!(
            texts.last().map(String::as_str),
            Some(crate::utils::messages::INTERRUPT_MESSAGE)
        );
        assert!(
            !texts
                .iter()
                .any(|text| text.contains("<bash-stdout>") || text.contains("<bash-stderr>")),
            "{texts:?}"
        );
        assert_eq!(texts[1], "<bash-input>sleep 100</bash-input>");
    }

    /// Runs `command` as a `!` command in a fresh project directory.
    fn run_bang(
        command: &str,
        context: crate::tool::ToolUseContext,
    ) -> (BashCommandOutcome, Vec<BashModeProgressUpdate>) {
        let root =
            std::env::temp_dir().join(format!("cometix-bang-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let project = PinnedProjectDir::at(&root);
        let mut updates = Vec::new();
        let outcome = execute_bash_command(command, context, |update| updates.push(update));
        drop(project);
        let _ = std::fs::remove_dir_all(&root);
        (outcome, updates)
    }

    /// CC `processBashCommand.tsx:139-155`: the stdout row is the Bash tool's
    /// processed result — its end trimmed (by the tool's accumulator,
    /// `BashTool.tsx:925`, and again by the mapping, `:798-803`) — and empty
    /// content is `maybePersistLargeToolResult`'s marker
    /// (`toolResultStorage.ts:287-295`).
    #[test]
    fn a_bang_commands_stdout_row_is_the_tools_processed_result_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (outcome, _) = run_bang("printf 'hello  '", crate::tool::ToolUseContext::default());
        assert_eq!(
            outcome,
            BashCommandOutcome::Completed {
                stdout: "hello".to_string(),
                stderr: String::new(),
            }
        );
        let (outcome, _) = run_bang("true", crate::tool::ToolUseContext::default());
        assert_eq!(
            outcome,
            BashCommandOutcome::Completed {
                stdout: "(Bash completed with no output)".to_string(),
                stderr: String::new(),
            }
        );
    }

    /// CC `processBashCommand.tsx:70-93`: past the threshold each progress
    /// tick re-renders the view with the tool's progress, and the background
    /// hint the tool set through the `bashModeContext` setter rides along
    /// (`BashTool.tsx:1427-1456`).
    #[test]
    fn a_long_bang_command_reports_progress_and_the_tools_hint_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _writes = crate::utils::test_env::EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _background =
            crate::utils::test_env::EnvVarGuard::unset("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS");
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let context = crate::tool::ToolUseContext::default().with_app_store(store);
        // Progress starts past the 2 s threshold and ticks each second
        // (`BashTool.tsx:115`, `:1352`), so the command outlasts a few ticks.
        let (outcome, updates) = run_bang("echo first; sleep 5; echo second", context);
        assert_eq!(
            outcome,
            BashCommandOutcome::Completed {
                stdout: "first\nsecond".to_string(),
                stderr: String::new(),
            }
        );
        let last = updates
            .last()
            .expect("a run past the threshold reports progress");
        assert!(last.progress.full_output.contains("first"), "{last:?}");
        assert!(
            last.progress
                .elapsed_time_seconds
                .is_some_and(|seconds| seconds >= 2),
            "{last:?}"
        );
        assert!(
            updates.iter().all(|update| update.background_hint),
            "{updates:?}"
        );
    }
}
