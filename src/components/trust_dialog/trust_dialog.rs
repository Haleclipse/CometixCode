//! Maps to: CC `components/TrustDialog/TrustDialog.tsx`.
//!
//! The workspace trust dialog reads what it warns about itself on each
//! render (the project's MCP servers, the settings that run commands, the
//! commands it is handed), and on its choice writes trust — session trust
//! for the home directory, the project's `hasTrustDialogAccepted` otherwise
//! — or shuts the process down, as CC's does.

use super::utils::{
    get_api_key_helper_sources, get_aws_commands_sources, get_bash_permission_sources,
    get_dangerous_env_vars_sources, get_gcp_commands_sources, get_hooks_sources,
    get_otel_headers_helper_sources,
};
use crate::commands::{Command, CommandKind, CommandSource};
use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectOptionData, UseSelectInputOptions, UseSelectStateProps,
    use_select_input, use_select_state,
};
use crate::components::permissions::permission_dialog::PermissionDialog;
use crate::hooks::use_exit_on_ctrl_cd_with_keybindings::use_exit_on_ctrl_cd_with_keybindings;
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::use_keybinding;
use crate::services::mcp::config::get_mcp_configs_by_scope;
use crate::services::mcp::types::ConfigScope;
use crate::skills::load_skills_dir::SkillLoadedFrom;
use crate::tools::bash_tool::tool_name::BASH_TOOL_NAME;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::sync::Arc;

/// `command.allowedTools?.some(tool => tool === BASH_TOOL_NAME ||
/// tool.startsWith(BASH_TOOL_NAME + '('))`.
fn command_allows_bash(command: &Command) -> bool {
    command
        .allowed_tools
        .iter()
        .any(|tool| tool == BASH_TOOL_NAME || tool.starts_with(&format!("{BASH_TOOL_NAME}(")))
}

/// Maps to: CC `TrustDialog.tsx:65-76` `hasSlashCommandBash`. CC also takes
/// a `localSettings` source; no CC command loader produces one, and
/// `CommandSource` has no such variant.
pub fn has_slash_command_bash(commands: &[Command]) -> bool {
    commands.iter().any(|command| {
        command.kind == CommandKind::Prompt
            && command.loaded_from == Some(SkillLoadedFrom::CommandsDeprecated)
            && command.source == CommandSource::ProjectSettings
            && command_allows_bash(command)
    })
}

/// Maps to: CC `TrustDialog.tsx:78-90` `hasSkillsBash` (its `localSettings`
/// source as in [`has_slash_command_bash`]).
pub fn has_skills_bash(commands: &[Command]) -> bool {
    commands.iter().any(|command| {
        command.kind == CommandKind::Prompt
            && matches!(
                command.loaded_from,
                Some(SkillLoadedFrom::Skills | SkillLoadedFrom::Plugin)
            )
            && matches!(
                command.source,
                CommandSource::ProjectSettings | CommandSource::Plugin
            )
            && command_allows_bash(command)
    })
}

/// CC `homedir() === getCwd()` (`:98`, `:127`).
///
/// DEVIATION(SECURITY): home-dir trust stays in memory only, while any other
/// accept is saved and then covers every directory below it through the
/// trust parent walk. With a symlinked home or `HOME=/home/u/`, CC's string
/// test misses the home directory and saves trust for all of it. Both sides
/// are compared as on-disk realpaths instead (`fs/promises` `realpath`: links
/// resolved and the volume's own spelling, so a case variant, a short name or
/// a mapped drive meets its long form; no Windows `\\?\`, no trailing
/// separator), which can only find the home directory where CC does not.
/// Listed under PORTING Honest seams.
fn is_home_dir() -> bool {
    let resolve = |path: std::path::PathBuf| {
        crate::utils::fs_operations::native::realpath(&path).unwrap_or(path)
    };
    resolve(crate::utils::node_os::homedir()) == resolve(crate::utils::cwd::get_cwd())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrustDialogChoice {
    EnableAll,
    Exit,
}

impl TrustDialogChoice {
    fn value(self) -> &'static str {
        match self {
            Self::EnableAll => "enable_all",
            Self::Exit => "exit",
        }
    }
}

fn choice_from_value(value: &str) -> TrustDialogChoice {
    match value {
        "enable_all" => TrustDialogChoice::EnableAll,
        _ => TrustDialogChoice::Exit,
    }
}

/// Maps to: CC `TrustDialog.tsx:212-215` `<Select options>`.
pub fn trust_dialog_options() -> Vec<SelectOptionData> {
    vec![
        SelectOptionData {
            label: "Yes, I trust this folder".to_string(),
            value: TrustDialogChoice::EnableAll.value().to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "No, exit".to_string(),
            value: TrustDialogChoice::Exit.value().to_string(),
            ..SelectOptionData::default()
        },
    ]
}

/// Maps to: CC `TrustDialog.tsx:30-33` `Props`.
#[derive(Default, Props)]
pub struct TrustDialogProps<'a> {
    pub on_done: HandlerMut<'a, ()>,
    pub commands: Option<Arc<Vec<Command>>>,
}

/// Maps to: CC `TrustDialog.tsx:35-230` `TrustDialog`.
#[component]
pub fn TrustDialog<'a>(
    props: &mut TrustDialogProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();

    // `:36-93`: what the dialog warns about.
    let has_mcp_servers = !get_mcp_configs_by_scope(ConfigScope::Project)
        .servers
        .is_empty();
    let has_hooks = !get_hooks_sources().is_empty();
    let bash_setting_sources = get_bash_permission_sources();
    let has_api_key_helper = !get_api_key_helper_sources().is_empty();
    let has_aws_commands = !get_aws_commands_sources().is_empty();
    let has_gcp_commands = !get_gcp_commands_sources().is_empty();
    let has_otel_headers_helper = !get_otel_headers_helper_sources().is_empty();
    let has_dangerous_env_vars = !get_dangerous_env_vars_sources().is_empty();
    // `commands?.some(...) ?? false`.
    let commands = props.commands.as_deref().map_or(&[][..], Vec::as_slice);
    let has_any_bash_execution = !bash_setting_sources.is_empty()
        || has_slash_command_bash(commands)
        || has_skills_bash(commands);

    // `:95`.
    let has_trust_dialog_accepted = crate::utils::config::check_has_trust_dialog_accepted();

    // `:97-119`.
    hooks.use_effect(
        move || {
            crate::services::analytics::log_event(
                "tengu_trust_dialog_shown",
                serde_json::json!({
                    "isHomeDir": is_home_dir(),
                    "hasMcpServers": has_mcp_servers,
                    "hasHooks": has_hooks,
                    "hasBashExecution": has_any_bash_execution,
                    "hasApiKeyHelper": has_api_key_helper,
                    "hasAwsCommands": has_aws_commands,
                    "hasGcpCommands": has_gcp_commands,
                    "hasOtelHeadersHelper": has_otel_headers_helper,
                    "hasDangerousEnvVars": has_dangerous_env_vars,
                }),
            );
        },
        (
            has_mcp_servers,
            has_hooks,
            has_any_bash_execution,
            has_api_key_helper,
            has_aws_commands,
            has_gcp_commands,
            has_otel_headers_helper,
            has_dangerous_env_vars,
        ),
    );

    // `:211-218`: the Select's keys. Its listeners are registered ahead of
    // the dialog's own below, as CC's child Select registers its listeners
    // before the parent's (React runs child effects first), so Escape is
    // the Select's cancel (`onChange('exit')`, exit code 1) before it can be
    // `confirm:no` (exit code 0); `n` is bound only in Confirmation. The
    // Select goes when the accepted dialog renders nothing (`:180-184`), a
    // one-way change, so its keys are off once trust is accepted.
    let options = trust_dialog_options();
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(5),
            values: options.iter().map(|option| option.value.clone()).collect(),
            default_value: None,
            focus_value: None,
        },
    );
    let events = use_select_input(
        &mut hooks,
        state,
        UseSelectInputOptions {
            is_disabled: has_trust_dialog_accepted,
            has_on_cancel: !has_trust_dialog_accepted,
            option_metas: options
                .iter()
                .map(|option| SelectInputOptionMeta {
                    value: option.value.clone(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );

    // `:167-169`.
    let exit_state = use_exit_on_ctrl_cd_with_keybindings(
        &mut hooks,
        Some(Arc::new(|| {
            crate::utils::graceful_shutdown::graceful_shutdown(1, "other")
        })),
        true,
    );

    // `:171-178`.
    let keybinding_runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    use_keybinding(
        &mut hooks,
        keybinding_runtime,
        "confirm:no",
        ContextName::Confirmation,
        || true,
        || {
            crate::utils::graceful_shutdown::graceful_shutdown(0, "other");
            true
        },
    );

    // `:121-159` `onChange`; the Select's `onCancel` is `onChange('exit')`
    // (`:217`).
    let mut on_change = |choice: TrustDialogChoice| match choice {
        TrustDialogChoice::Exit => {
            crate::utils::graceful_shutdown::graceful_shutdown(1, "other");
        }
        TrustDialogChoice::EnableAll => {
            let is_home_dir = is_home_dir();
            crate::services::analytics::log_event(
                "tengu_trust_dialog_accept",
                serde_json::json!({
                    "isHomeDir": is_home_dir,
                    "hasMcpServers": has_mcp_servers,
                    "hasHooks": has_hooks,
                    "hasBashExecution": has_any_bash_execution,
                    "hasApiKeyHelper": has_api_key_helper,
                    "hasAwsCommands": has_aws_commands,
                    "hasGcpCommands": has_gcp_commands,
                    "hasOtelHeadersHelper": has_otel_headers_helper,
                    "hasDangerousEnvVars": has_dangerous_env_vars,
                }),
            );
            if is_home_dir {
                crate::bootstrap::state::set_session_trust_accepted(true);
            } else {
                let _ = crate::utils::config::save_current_project_config(|current| {
                    current.has_trust_dialog_accepted = Some(true);
                });
            }
            (props.on_done)(());
        }
    };
    if let Some(value) = events.take_accepted() {
        on_change(choice_from_value(&value));
    }
    if events.take_cancelled() {
        on_change(TrustDialogChoice::Exit);
    }

    // `:180-184`: an accepted workspace resolves at once and draws nothing.
    if has_trust_dialog_accepted {
        (props.on_done)(());
        return element! { Fragment }.into_any();
    }

    let navigation = state.navigation.snapshot();
    let mut security_guide = link_segment(
        "https://code.claude.com/docs/en/security".to_string(),
        Some("Security guide".to_string()),
        None,
        None,
    );
    // `<Text dimColor>` (`:205`): ThemedText's dim colour, the theme's
    // `inactive` (PORTING: dimColor is not ANSI dim).
    security_guide.styles.color = Some(theme.inactive);
    let cwd = crate::utils::fs_operations::get_fs_implementation()
        .cwd()
        .map(|cwd| cwd.display().to_string())
        .unwrap_or_default();

    // `:186-229`.
    element! {
        PermissionDialog(
            color: Some(theme.warning),
            title_color: Some(theme.warning),
            title: "Accessing workspace:".to_string(),
        ) {
            View(flex_direction: FlexDirection::Column, row_gap: 1u32, padding_top: 1u32) {
                Text(content: cwd, weight: Weight::Bold, wrap: TextWrap::Wrap)
                Text(
                    content: "Quick safety check: Is this a project you created or one you trust? (Like your own code, a well-known open source project, or work from your team). If not, take a moment to review what's in this folder first.".to_string(),
                    wrap: TextWrap::Wrap,
                )
                Text(
                    content: "Claude Code'll be able to read, edit, and execute files here.".to_string(),
                    wrap: TextWrap::Wrap,
                )
                Text(segments: Some(vec![security_guide]), wrap: TextWrap::Wrap)
                Select(
                    options: options,
                    focused_index: navigation.focused_index().unwrap_or(0),
                    selected_value: state.committed_value(),
                    visible_option_count: navigation.visible_option_count,
                    visible_from_index: navigation.visible_from_index,
                )
                Text(
                    content: exit_state.hint().unwrap_or("Enter to confirm · Esc to cancel").to_string(),
                    color: theme.inactive,
                    wrap: TextWrap::Wrap,
                )
            }
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK, TempProjectDir};
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;
    use std::sync::Mutex;

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn ctrl(character: char) -> TerminalEvent {
        let mut event = KeyEvent::new(KeyEventKind::Press, KeyCode::Char(character));
        event.modifiers = KeyModifiers::CONTROL;
        TerminalEvent::Key(event)
    }

    /// A project whose `.claude` holds `files`, pinned as the project, and
    /// the commands `getCommands` loads from it, as main hands them over.
    fn project_with(files: &[(&str, &str)]) -> (TempProjectDir, Vec<Command>) {
        let project = TempProjectDir::with_files(files);
        crate::commands::clear_commands_cache();
        let commands = crate::commands::get_commands(project.path());
        (project, commands)
    }

    const DEPLOY_COMMAND: (&str, &str) = (
        ".claude/commands/deploy.md",
        "---\ndescription: Deploy\nallowed-tools: Bash(git push)\n---\nDeploy.",
    );
    const BUILD_SKILL: (&str, &str) = (
        ".claude/skills/build/SKILL.md",
        "---\ndescription: Build\nallowed-tools: Bash\n---\nBuild.",
    );
    const READ_ONLY_COMMAND: (&str, &str) = (
        ".claude/commands/look.md",
        "---\ndescription: Look\nallowed-tools: Read\n---\nLook.",
    );

    /// CC `:65-90`: a project's legacy command or skill that allows Bash
    /// counts; one that allows other tools does not.
    #[test]
    fn trust_dialog_counts_project_commands_that_allow_bash() {
        let (_project, commands) = project_with(&[DEPLOY_COMMAND]);
        assert!(has_slash_command_bash(&commands));
        assert!(!has_skills_bash(&commands));

        let (_project, commands) = project_with(&[BUILD_SKILL]);
        assert!(has_skills_bash(&commands));
        assert!(!has_slash_command_bash(&commands));

        let (_project, commands) = project_with(&[READ_ONLY_COMMAND]);
        assert!(!has_slash_command_bash(&commands) && !has_skills_bash(&commands));
    }

    /// Draws the registered overlays.
    #[component]
    fn OverlayProbe(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let overlays = crate::state::app_state::use_app_state(&mut hooks, |state| {
            state
                .active_overlays
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(",")
        });
        element! { Text(content: format!("overlays=[{overlays}]")) }
    }

    /// Plays `batches` on the dialog, given `commands`, under a keybinding
    /// runtime and a store of its own, as CC's `showSetupDialog` mounts each
    /// setup dialog (`interactiveHelpers.tsx:120-130`; the Rust setup host
    /// gives the trust step only the keybindings, registered for S6b-2), and
    /// above an [`OverlayProbe`]; returns the settled frames and how many
    /// times it called `onDone`.
    fn drive(commands: Vec<Command>, batches: Vec<KeyBatch>) -> (Vec<String>, usize) {
        let dones = Arc::new(Mutex::new(0usize));
        let dones_for_handler = Arc::clone(&dones);
        let commands = Arc::new(commands);
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let app = element! {
            ContextProvider(value: Context::owned(KeybindingRuntime::with_default_bindings())) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store),
                        children: crate::state::app_state::ProviderChildren::new(move || {
                            let dones = Arc::clone(&dones_for_handler);
                            element! {
                                View(flex_direction: FlexDirection::Column, width: 100pct) {
                                    View(width: 100pct) {
                                        TrustDialog(
                                            commands: Some(Arc::clone(&commands)),
                                            on_done: move |_| *dones.lock().unwrap() += 1,
                                        )
                                    }
                                    OverlayProbe
                                }
                            }
                            .into_any()
                        }),
                    )
                }
            }
        }
        .into_any();
        let played = play_keys(app, (120, 40), batches);
        let settled = played.settled.iter().map(ToString::to_string).collect();
        let dones = *dones.lock().unwrap();
        (settled, dones)
    }

    fn events_named(name: &str) -> Vec<serde_json::Value> {
        crate::services::analytics::queued_events_for_test()
            .into_iter()
            .filter(|(event, _)| event == name)
            .map(|(_, metadata)| metadata)
            .collect()
    }

    /// CC `:97-119`: the shown event says whether the commands handed in
    /// allow Bash.
    #[test]
    fn trust_dialog_shown_event_counts_the_commands_it_is_given() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (_project, commands) = project_with(&[DEPLOY_COMMAND]);
        drive(commands, Vec::new());
        assert_eq!(
            events_named("tengu_trust_dialog_shown"),
            vec![serde_json::json!({
                "isHomeDir": false,
                "hasMcpServers": false,
                "hasHooks": false,
                "hasBashExecution": true,
                "hasApiKeyHelper": false,
                "hasAwsCommands": false,
                "hasGcpCommands": false,
                "hasOtelHeadersHelper": false,
                "hasDangerousEnvVars": false,
            })]
        );
    }

    /// CC `:121-158`: the choice itself calls `onDone`, once. Writes are off
    /// here, so the trust is not saved and the accepted branch (`:180-184`)
    /// does not call it again.
    #[test]
    fn trust_dialog_accept_calls_on_done_once_from_the_choice() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _writes = EnvVarGuard::unset("COMETIX_WRITE_ENABLED");
        let _project = TempProjectDir::with_files(&[]);
        crate::bootstrap::state::set_session_trust_accepted(false);

        let (_, dones) = drive(
            Vec::new(),
            vec![KeyBatch::after(
                "overlays=[select]",
                vec![key(KeyCode::Enter)],
            )],
        );

        assert_eq!(dones, 1);
        assert_eq!(events_named("tengu_trust_dialog_accept").len(), 1);
    }

    /// CC `:121-125`, `:167-178`, `:217`: Escape is the Select's cancel and
    /// "No, exit" its choice, both `gracefulShutdownSync(1)`; `n` is
    /// `confirm:no`, `gracefulShutdownSync(0)`; Ctrl+C twice is the exit
    /// hook's `gracefulShutdownSync(1)`. None of them calls `onDone`.
    #[test]
    fn trust_dialog_declines_with_the_official_exit_codes() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _project = TempProjectDir::with_files(&[]);
        let shutdowns = |batches: Vec<KeyBatch>| {
            crate::utils::graceful_shutdown::intercept_graceful_shutdown_for_test();
            let (_, dones) = drive(Vec::new(), batches);
            assert_eq!(dones, 0);
            crate::utils::graceful_shutdown::intercepted_graceful_shutdowns_for_test()
        };
        let ready = |keys: Vec<TerminalEvent>| vec![KeyBatch::after("overlays=[select]", keys)];
        let other = |code: i32| vec![(code, "other".to_string())];
        assert_eq!(shutdowns(ready(vec![key(KeyCode::Esc)])), other(1));
        // The Enter waits for the arrow's frame: read with it, it would take
        // the option focused before it, as CC's does.
        assert_eq!(
            shutdowns(vec![
                KeyBatch::after("overlays=[select]", vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Enter)]),
            ]),
            other(1)
        );
        assert_eq!(shutdowns(ready(vec![key(KeyCode::Char('n'))])), other(0));
        assert_eq!(shutdowns(ready(vec![ctrl('c'), ctrl('c')])), other(1));
    }

    /// CC `:126-158`: accepting outside the home directory saves the
    /// project's trust, logs the accept and calls `onDone`.
    #[test]
    fn trust_dialog_accept_saves_project_trust() {
        let (_home, _lock) = crate::utils::test_env::IsolatedModelOptions::locked();
        crate::utils::config::set_test_global_config(None);
        crate::utils::config::clear_global_config_cache_for_testing();
        let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _project = TempProjectDir::with_files(&[]);
        crate::bootstrap::state::set_session_trust_accepted(false);

        let (_, dones) = drive(
            Vec::new(),
            vec![KeyBatch::after(
                "overlays=[select]",
                vec![key(KeyCode::Enter)],
            )],
        );

        assert!(dones >= 1, "onDone was not called");
        crate::utils::config::clear_global_config_cache_for_testing();
        assert_eq!(
            crate::utils::config::get_current_project_config().has_trust_dialog_accepted,
            Some(true)
        );
        assert!(!crate::bootstrap::state::get_session_trust_accepted());
        let accepted = events_named("tengu_trust_dialog_accept");
        assert_eq!(accepted.len(), 1, "{accepted:?}");
        assert_eq!(accepted[0]["isHomeDir"], false, "{accepted:?}");
    }

    /// CC `:141-146`: in the home directory the trust is the session's only.
    #[test]
    fn trust_dialog_accept_in_the_home_directory_trusts_the_session_only() {
        let (_home, _lock) = crate::utils::test_env::IsolatedModelOptions::locked();
        crate::utils::config::set_test_global_config(None);
        crate::utils::config::clear_global_config_cache_for_testing();
        let _writes = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let project = TempProjectDir::with_files(&[]);
        let _home_dir = EnvVarGuard::set("HOME", project.path());
        crate::bootstrap::state::set_session_trust_accepted(false);

        let (_, dones) = drive(
            Vec::new(),
            vec![KeyBatch::after(
                "overlays=[select]",
                vec![key(KeyCode::Enter)],
            )],
        );

        assert!(dones >= 1, "onDone was not called");
        assert!(crate::bootstrap::state::get_session_trust_accepted());
        crate::utils::config::clear_global_config_cache_for_testing();
        assert_ne!(
            crate::utils::config::get_current_project_config().has_trust_dialog_accepted,
            Some(true)
        );
        crate::bootstrap::state::set_session_trust_accepted(false);
    }

    /// CC `:180-184`: an already trusted workspace calls `onDone` and draws
    /// nothing, and the Select is not the `select` overlay.
    #[test]
    fn trust_dialog_resolves_at_once_when_already_trusted() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _project = TempProjectDir::with_files(&[]);
        crate::bootstrap::state::set_session_trust_accepted(true);
        // Enter would be the Select's accept, were the Select there.
        let (settled, dones) = drive(Vec::new(), KeyBatch::each(vec![key(KeyCode::Enter)]));
        crate::bootstrap::state::set_session_trust_accepted(false);

        assert!(dones >= 1, "onDone was not called");
        let frame = settled.last().expect("a frame");
        assert!(!frame.contains("Accessing workspace:"), "{frame}");
        assert!(frame.contains("overlays=[]"), "{frame}");
        assert!(events_named("tengu_trust_dialog_accept").is_empty());
    }

    /// CC `:186-229`, with the Select's defaults (`select.tsx:204-215`).
    #[test]
    fn trust_dialog_renders_official_workspace_copy_options_and_footer() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempProjectDir::with_files(&[]);
        let _cwd = crate::utils::test_env::ProcessCwd::set(project.path());
        // Wide enough for the temporary project's path on one line.
        let text = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                TrustDialog
            }
        }
        .render(Some(240))
        .to_string();

        assert!(text.contains("Accessing workspace:"), "canvas=\n{text}");
        assert!(
            text.contains(&project.path().display().to_string()),
            "canvas=\n{text}"
        );
        assert!(
            text.contains(
                "Quick safety check: Is this a project you created or one you trust? (Like"
            ),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("Claude Code'll be able to read, edit, and execute files here."),
            "canvas=\n{text}"
        );
        assert!(text.contains("Security guide"), "canvas=\n{text}");
        assert!(
            text.contains("1. Yes, I trust this folder"),
            "canvas=\n{text}"
        );
        assert!(text.contains("2. No, exit"), "canvas=\n{text}");
        assert!(
            text.contains("Enter to confirm · Esc to cancel"),
            "canvas=\n{text}"
        );
    }

    /// DEVIATION(SECURITY) on CC `:98`/`:127` (`homedir() === getCwd()`): a
    /// home directory spelled through a link or with a trailing slash is
    /// still the home directory, so its trust stays in memory instead of
    /// being saved for everything below it.
    #[cfg(unix)]
    #[test]
    fn trust_dialog_recognizes_the_home_directory_through_a_link() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = std::env::temp_dir().join(format!(
            "cometix-trust-home-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let real_home = root.join("real-home");
        std::fs::create_dir_all(&real_home).unwrap();
        std::os::unix::fs::symlink(&real_home, root.join("home-link")).unwrap();
        let real_home = real_home.canonicalize().unwrap();
        let _cwd = crate::utils::test_env::PinnedProjectDir::at(&real_home);

        let mut homes = vec![
            root.join("home-link").to_string_lossy().into_owned(),
            format!("{}/", real_home.display()),
            real_home.display().to_string(),
        ];
        // A case variant on a case-insensitive volume is the same directory;
        // the spelling-keeping `realpath_sync` would not see that.
        let case_variant = real_home.with_file_name("REAL-HOME");
        if case_variant.exists() {
            homes.push(case_variant.display().to_string());
        }
        for home in homes {
            let _home = EnvVarGuard::set("HOME", &home);
            assert!(is_home_dir(), "{home}");
        }
        let _home = EnvVarGuard::set("HOME", root.join("elsewhere"));
        assert!(!is_home_dir());
        let _ = std::fs::remove_dir_all(&root);
    }
}
