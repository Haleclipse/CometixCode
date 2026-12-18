//! Bash-mode (`!`) submission normalization.
//!
//! Maps to: CC `utils/processUserInput/processBashCommand.tsx` — the third
//! member of the `processUserInput` family, alongside `processTextPrompt` and
//! `processSlashCommand`.
//!
//! Split of responsibility versus CC: upstream's function is `async` and owns
//! shell execution itself (`BashTool.call(...)`), because `processUserInput`
//! can await. The iocraft submit handler cannot, so the REPL keeps running the
//! command on its own thread and hands the finished [`BashCommandOutcome`]
//! here. What lives in this file is the part CC's file actually defines: the
//! message shapes each outcome produces, and `shouldQuery: false` on all of
//! them.

use super::ProcessUserInputBaseResult;
use crate::constants::query_source::QuerySource;
use crate::types::message::{RenderableMessage, RenderableMessageKind, UserMessage};
use crate::utils::xml::escape_xml;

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
}
