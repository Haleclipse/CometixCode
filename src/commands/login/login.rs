//! Maps to CC `commands/login/login.tsx`.

use crate::commands::Command;
use crate::components::configurable_shortcut_hint::ConfigurableShortcutHint;
use crate::components::console_oauth_flow::ConsoleOAuthFlow;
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
    /// The stores the slash command opened this UI in (PORTING.md A5), which
    /// the login flow runs in.
    pub async_context: crate::utils::process_runtime::AsyncContextSnapshot,
    /// CC `onDone`; `login.tsx:77` reports with the default display.
    pub on_done: HandlerMut<'a, crate::types::command::LocalCommandUiDone>,
}

/// Maps to: CC `commands/login/login.tsx:83-113` `Login`, as `call`
/// (`:27-81`) mounts it. `call`'s work after a login (`:34-76`: the API key
/// change, signature stripping, the cost reset, the refreshes, the
/// permission killswitch checks, `authVersion`) is not wired yet; onDone
/// reports `'Login successful'` or `'Login interrupted'` (`:77`).
#[component]
pub fn LoginCommand<'a>(
    props: &mut LoginCommandProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // CC calls onDone as each outcome comes; the first stands until it is
    // handled.
    let outcome = hooks.use_state(|| None::<bool>);
    if let Some(success) = outcome.get() {
        let mut outcome = outcome;
        outcome.set(None);
        (props.on_done)(crate::types::command::LocalCommandUiDone {
            result: Some(
                if success {
                    "Login successful"
                } else {
                    "Login interrupted"
                }
                .to_string(),
            ),
            ..Default::default()
        });
    }
    let decide = move |success: bool| {
        let mut outcome = outcome;
        if outcome.get().is_none() {
            outcome.set(Some(success));
        }
    };
    // CC :94-105.
    let render_input_guide = |exit_state: crate::hooks::use_exit::ExitKeyState| {
        if exit_state.pending {
            element! {
                Text(content: format!("Press {} again to exit", exit_state.key_name.unwrap_or("")))
            }
            .into_any()
        } else {
            element! {
                ConfigurableShortcutHint(
                    action: "confirm:no".to_string(),
                    context: "Confirmation".to_string(),
                    fallback: "Esc".to_string(),
                    description: "cancel".to_string(),
                )
            }
            .into_any()
        }
    };
    element! {
        Dialog(
            title: "Login".to_string(),
            color: Some(theme.permission),
            input_guide_renderer: Some(std::sync::Arc::new(render_input_guide) as crate::components::design_system::dialog::DialogInputGuide),
            on_cancel: move |_| decide(false),
        ) {
            ConsoleOAuthFlow(
                on_done: move |()| decide(true),
                async_context: Some(props.async_context.clone()),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{IsolatedProjectSettings, TEST_ENV_LOCK};
    use crate::utils::test_render::{KeyBatch, play_keys};
    use std::sync::{Arc, Mutex};

    type Results = Arc<Mutex<Vec<(Option<String>, bool)>>>;

    #[derive(Default, Props)]
    struct LoginHarnessProps {
        results: Option<Results>,
    }

    #[component]
    fn LoginHarness(props: &LoginHarnessProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let runtime = crate::keybindings::keybinding_provider_setup::use_keybinding_setup(
            &mut hooks,
            crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
        );
        // F3 sends the flow's success, which the closed OAuth gate keeps the
        // flow itself from reaching.
        hooks.use_terminal_events(|event| {
            if matches!(event, TerminalEvent::Key(key) if key.code == KeyCode::F(3) && key.kind == KeyEventKind::Press) {
                crate::components::console_oauth_flow::send_flow_status_for_test(
                    crate::components::console_oauth_flow::OAuthStatus::Success { token: None },
                );
            }
        });
        let results = props.results.clone().unwrap_or_default();
        element! {
            ContextProvider(value: Context::owned(runtime)) {
                LoginCommand(on_done: move |done: crate::types::command::LocalCommandUiDone| {
                    results.lock().unwrap().push((done.result, done.display.is_none()));
                })
            }
        }
    }

    fn play(results: &Results, batches: Vec<KeyBatch>) -> crate::utils::test_render::Played {
        play_keys(
            element! {
                ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                    ContextProvider(value: Context::owned(crate::state::store::AppStore::new(Default::default(), None))) {
                        LoginHarness(results: Some(Arc::clone(results)))
                    }
                }
            }
            .into_any(),
            (120, 40),
            batches,
        )
    }

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    /// CC `login.tsx:107-110`, `:77`: the flow's onDone is `onDone(true)`,
    /// which `call` reports as `'Login successful'`.
    #[test]
    fn a_successful_flow_reports_the_login_successful() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        crate::utils::process_runtime::initialize_test_process_runtime();
        let results = Results::default();
        play(
            &results,
            vec![
                KeyBatch::after("Select login method:", vec![key(KeyCode::F(3))]),
                KeyBatch::after("Login successful. Press", vec![key(KeyCode::Enter)]),
            ],
        );
        assert_eq!(
            *results.lock().unwrap(),
            [(Some("Login successful".to_string()), true)]
        );
    }

    /// CC `login.tsx:89-111`: the Login dialog around the flow, its guide
    /// CC's cancel hint; Esc is the Dialog's cancel, `onDone(false)`, which
    /// `call` reports as `'Login interrupted'` with the default display.
    #[test]
    fn esc_reports_the_login_interrupted() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        crate::utils::process_runtime::initialize_test_process_runtime();
        let results = Results::default();
        let played = play(
            &results,
            vec![KeyBatch::after(
                "Select login method:",
                vec![key(KeyCode::Esc)],
            )],
        );
        let dialog = played.settled[0].to_string();
        assert!(dialog.contains("Login"), "{dialog}");
        assert!(dialog.contains("Esc to cancel"), "{dialog}");
        assert_eq!(
            *results.lock().unwrap(),
            [(Some("Login interrupted".to_string()), true)]
        );
    }
}
