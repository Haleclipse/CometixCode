//! Maps to CC `commands/ide/ide.tsx`.

use crate::commands::Command;
use crate::components::design_system::dialog::Dialog;
use crate::services::mcp::types::McpServerConnection;
use crate::tool::ToolUseContext;
use crate::utils::process_user_input::ProcessUserInputBaseResult;
use crate::utils::process_user_input::process_slash_command::{
    LocalCommandUi, SlashCommandAction, SlashCommandInvocation,
};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// Source-shaped local JSX dispatch. Detection and the status/open flow are
/// rendered by the REPL-owned panel using the live MCP client snapshot.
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
            command: LocalCommandUi::Ide {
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
pub struct IdeCommandProps<'a> {
    pub args: String,
    pub on_done: HandlerMut<'a, crate::types::command::LocalCommandUiDone>,
}

fn is_open(args: &str) -> bool {
    use crate::utils::string_utils::JsTrim;
    args.js_trim() == "open"
}

/// The cancel each CC path answers with: `/ide open`'s selection is wrapped
/// in `onDone('Exited without opening IDE', …)` (`ide.tsx:381-383`), the
/// IDE screen's in `onDone('IDE selection cancelled', …)` (`:576`); both
/// system.
fn cancelled_done(args: &str) -> crate::types::command::LocalCommandUiDone {
    crate::types::command::LocalCommandUiDone {
        result: Some(
            if is_open(args) {
                "Exited without opening IDE"
            } else {
                "IDE selection cancelled"
            }
            .to_string(),
        ),
        display: Some(crate::types::command::CommandResultDisplay::System),
        ..Default::default()
    }
}

fn connected_ide_labels(clients: &[McpServerConnection]) -> Vec<String> {
    clients
        .iter()
        .filter(|server| crate::hooks::use_ide_selection::is_ide_mcp_server_name(server.name()))
        .map(|server| {
            let name = server
                .config()
                .ide_name
                .clone()
                .unwrap_or_else(|| "IDE".to_string());
            format!("{name} ({})", server.connection_type().as_str())
        })
        .collect()
}

/// The panel's Enter result. Only `/ide open` with no IDE is a CC onDone
/// (`ide.tsx:338-340`, the default display); the rest is this build's status
/// surface (Cometix-specific deviation: detection, selection and the open flow
/// are not ported), kept out of the model's context as system rows.
fn status_done(
    args: &str,
    clients: &[McpServerConnection],
) -> crate::types::command::LocalCommandUiDone {
    let system = Some(crate::types::command::CommandResultDisplay::System);
    let clients = connected_ide_labels(clients);
    let has_open = is_open(args);
    let (result, display) = if clients.is_empty() {
        if has_open {
            (
                "No IDEs with Claude Code extension detected.".to_string(),
                None,
            )
        } else {
            (
                "No connected IDE detected. Start an IDE with the Claude Code extension and run /ide again."
                    .to_string(),
                system,
            )
        }
    } else if has_open {
        (
            format!(
                "Connected IDE: {}\nOpening the project is not available in this build.",
                clients.join(", ")
            ),
            system,
        )
    } else {
        (format!("Connected IDEs:\n{}", clients.join("\n")), system)
    };
    crate::types::command::LocalCommandUiDone {
        result: Some(result),
        display,
        ..Default::default()
    }
}

/// Maps to CC `commands/ide/ide.tsx` status surface. The live MCP manager is
/// the Rust source of truth for an already connected IDE; process/lockfile
/// discovery and extension installation remain explicit utility seams.
#[component]
pub fn IdeCommand<'a>(
    props: &mut IdeCommandProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let mut pending = hooks.use_state(|| None::<crate::types::command::LocalCommandUiDone>);
    // CC's IDE flow subscribes to the IDE client in the app state
    // (`ide.tsx:474` `useAppState(s => s.mcp.clients.find(c => c.name ===
    // 'ide'))`, inside `IDECommandFlow`, to watch a connection attempt). This
    // build's status surface reads the same client the same way.
    let done_for_enter = crate::state::app_state::use_app_state(&mut hooks, {
        let args = props.args.clone();
        move |state| status_done(&args, &state.mcp.clients)
    });
    let summary = done_for_enter.result.clone().unwrap_or_default();
    let cancelled = cancelled_done(&props.args);
    let cancelled_for_dialog = cancelled.clone();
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
                KeyCode::Enter => pending.set(Some(done_for_enter.clone())),
                KeyCode::Esc => pending.set(Some(cancelled.clone())),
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
            title: "IDE integrations".to_string(),
            color: Some(theme.ide),
            on_cancel: move |_| pending.set(Some(cancelled_for_dialog.clone())),
        ) {
            Text(content: summary, wrap: TextWrap::Wrap)
            Text(
                content: "Press Enter to continue · Esc to cancel".to_string(),
                dim: true,
                wrap: TextWrap::NoWrap,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_done_matches_no_connection_source_branches() {
        use crate::types::command::{CommandResultDisplay, LocalCommandUiDone};
        let state: Vec<McpServerConnection> = Vec::new();
        // The status surface is this build's own: a system row.
        assert_eq!(
            status_done("", &state),
            LocalCommandUiDone {
                result: Some(
                    "No connected IDE detected. Start an IDE with the Claude Code extension and run /ide again."
                        .to_string()
                ),
                display: Some(CommandResultDisplay::System),
                ..Default::default()
            }
        );
        // CC `ide.tsx:338-340`: the default display.
        assert_eq!(
            status_done(" open ", &state),
            LocalCommandUiDone {
                result: Some("No IDEs with Claude Code extension detected.".to_string()),
                ..Default::default()
            }
        );
    }

    #[test]
    fn cancel_matches_the_official_wrapper_of_each_path() {
        use crate::types::command::{CommandResultDisplay, LocalCommandUiDone};
        let system = |text: &str| LocalCommandUiDone {
            result: Some(text.to_string()),
            display: Some(CommandResultDisplay::System),
            ..Default::default()
        };
        // CC `ide.tsx:381-383` and `:576`.
        assert_eq!(cancelled_done("open"), system("Exited without opening IDE"));
        assert_eq!(cancelled_done(""), system("IDE selection cancelled"));
    }

    #[test]
    fn ide_labels_take_the_configured_ide_name_or_fall_back_to_ide() {
        use crate::services::mcp::types::ScopedMcpServerConfig;
        let unnamed = vec![McpServerConnection::pending(
            "ide",
            ScopedMcpServerConfig::stdio_for_test("ide"),
        )];
        assert_eq!(connected_ide_labels(&unnamed), ["IDE (pending)"]);

        let mut config = ScopedMcpServerConfig::stdio_for_test("ide");
        config.ide_name = Some("Cursor".to_string());
        let named = vec![McpServerConnection::connected_for_test("ide", config)];
        assert_eq!(connected_ide_labels(&named), ["Cursor (connected)"]);
    }
}
