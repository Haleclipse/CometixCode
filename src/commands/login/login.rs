//! Maps to CC `commands/login/login.tsx`.

use crate::commands::Command;
use crate::components::console_oauth_flow::{ConsoleOAuthFlow, ConsoleOAuthMode, OAuthStatus};
use crate::components::design_system::dialog::Dialog;
use crate::tool::ToolUseContext;
use crate::utils::process_user_input::ProcessUserInputBaseResult;
use crate::utils::process_user_input::process_slash_command::{
    LocalCommandUi, SlashCommandAction, SlashCommandInvocation,
};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// Source-shaped local JSX dispatch. `ConsoleOAuthFlow` remains the render
/// owner; REPL owns mounting and completion exactly like other local-jsx UIs.
pub fn dispatch(
    command: &Command,
    args: &str,
    _uuid: Option<String>,
    _context: &ToolUseContext,
    _preceding_input_blocks: &[crate::types::message::UserContent],
) -> ProcessUserInputBaseResult {
    ProcessUserInputBaseResult {
        messages: Vec::new(),
        should_query: false,
        allowed_tools: None,
        local_action: Some(SlashCommandAction::OpenLocalCommandUi {
            command: LocalCommandUi::Login {
                args: args.to_string(),
            },
            invocation: SlashCommandInvocation::new(command.name.as_ref(), args),
        }),
        query_source: crate::constants::query_source::QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}

#[derive(Default, Props)]
pub struct LoginCommandProps<'a> {
    /// CC `onDone`; `login.tsx:77` reports with the default display.
    pub on_done: HandlerMut<'a, crate::types::command::LocalCommandUiDone>,
}

/// Render-only login flow backed by the existing ConsoleOAuthFlow. The final
/// OAuth browser/token side effects remain behind the explicit product gate.
#[component]
pub fn LoginCommand<'a>(
    props: &mut LoginCommandProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let interrupted = || crate::types::command::LocalCommandUiDone {
        result: Some("Login interrupted".to_string()),
        ..Default::default()
    };
    let mut pending = hooks.use_state(|| None::<crate::types::command::LocalCommandUiDone>);
    hooks.use_terminal_events({
        let mut pending = pending;
        move |event| {
            let TerminalEvent::Key(KeyEvent { code, kind, .. }) = event else {
                return;
            };
            if kind == KeyEventKind::Release {
                return;
            }
            match code {
                // Cometix-specific deviation: the OAuth flow is gated off.
                // CC never says this, so it stays a system row, out of the
                // model's context (as /logout's refusal).
                KeyCode::Enter => pending.set(Some(crate::types::command::LocalCommandUiDone {
                    result: Some(
                        "OAuth login is unavailable in this build (credential side effects are disabled)."
                            .to_string(),
                    ),
                    display: Some(crate::types::command::CommandResultDisplay::System),
                    ..Default::default()
                })),
                KeyCode::Esc => pending.set(Some(interrupted())),
                _ => {}
            }
        }
    });
    let output = pending.read().clone();
    if let Some(output) = output {
        pending.set(None);
        (props.on_done)(output);
    }
    element! {
        Dialog(
            title: "Login".to_string(),
            color: Some(theme.permission),
            on_cancel: move |_| pending.set(Some(interrupted())),
        ) {
            ConsoleOAuthFlow(
                oauth_status: OAuthStatus::Idle,
                mode: ConsoleOAuthMode::Login,
            )
            Text(
                content: "OAuth browser and credential writes are disabled in this build.".to_string(),
                color: theme.inactive,
                wrap: TextWrap::Wrap,
            )
        }
    }
}
