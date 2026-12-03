//! Maps to: CC `interactiveHelpers.tsx` (single file).
//!
//! Owns `showSetupScreens` gate order, snapshot derivation,
//! ClaudeMdExternalIncludes persistence, and the setup-screen UI host
//! ([`SetupScreensHost`]) — matching official JSX in the same file. The trust
//! dialog writes its own trust, as CC's does.

use crate::components::claude_md_external_includes_dialog::{
    ClaudeMdExternalIncludesChoice, ClaudeMdExternalIncludesDialog,
};
use crate::components::trust_dialog::TrustDialog;
use crate::tools::agent_tool::load_agents_dir::get_agent_definitions_with_overrides;
use crate::utils::auth::{
    GetAnthropicApiKeyOptions, get_anthropic_api_key_with_source,
    get_api_key_from_config_or_macos_keychain, get_auth_token_source, is_claude_ai_subscriber,
};
use crate::utils::claudemd::{ClaudeMdFile, discover_claude_md_files};
use crate::utils::claudemd::{
    ExternalClaudeMdInclude, discover_claude_md_files_force_include_external,
    get_external_claude_md_includes, should_show_claude_md_external_includes_warning,
};
use crate::utils::config::{GlobalConfig, load_global_config};
use crate::utils::config::{check_has_trust_dialog_accepted, save_current_project_config};
use crate::utils::env_utils::is_env_truthy;
use crate::utils::ide::IDEExtensionInstallationStatus;
use crate::utils::ide::{is_jetbrains_ide, to_ide_display_name};
use crate::utils::process_env::{self, JsTruthy};
use crate::utils::status_notice_definitions::{MemoryFileInfo, StatusNoticeContext};
use std::path::Path;
#[cfg(test)]
use std::sync::atomic::Ordering;

use crate::components::claude_in_chrome_onboarding::ClaudeInChromeOnboarding;
use crate::components::onboarding::Onboarding;
use crate::services::mcp_server_approval::handle_mcpjson_server_approvals;
use crate::state::app_state::{AppStateProvider, ProviderChildren};
use crate::utils::settings::SettingsWithErrors;
use crate::utils::settings::all_errors::get_settings_with_all_errors;
use iocraft::prelude::*;
use std::sync::Arc;

fn status_notice_memory_files(files: Vec<ClaudeMdFile>) -> Vec<MemoryFileInfo> {
    files
        .into_iter()
        .map(|file| MemoryFileInfo {
            path: file.path.to_string_lossy().to_string(),
            content: file.content,
        })
        .collect()
}

pub fn status_notice_context_from_readonly_runtime(
    global_config: &GlobalConfig,
    cwd: &Path,
    memory_files: Vec<ClaudeMdFile>,
    ide_installation_status: Option<&IDEExtensionInstallationStatus>,
) -> StatusNoticeContext {
    let auth_token_source = get_auth_token_source()
        .source
        .status_label()
        .unwrap_or("none")
        .to_string();
    let api_key_source = get_anthropic_api_key_with_source(GetAnthropicApiKeyOptions {
        skip_retrieving_key_from_api_key_helper: true,
    })
    .source
    .status_label()
    .unwrap_or("none")
    .to_string();
    let ide_type = ide_installation_status.and_then(|status| status.ide_type.as_deref());

    StatusNoticeContext {
        cwd: cwd.to_string_lossy().to_string(),
        memory_files: status_notice_memory_files(memory_files),
        agent_definitions: Some(get_agent_definitions_with_overrides(cwd).into()),
        auth_token_source,
        api_key_source,
        has_console_api_key: get_api_key_from_config_or_macos_keychain().is_some(),
        is_claude_ai_subscriber: is_claude_ai_subscriber(),
        auto_install_ide_extension: global_config.auto_install_ide_extension.unwrap_or(true),
        is_supported_jetbrains_terminal: is_jetbrains_ide(ide_type),
        is_jetbrains_plugin_installed: ide_installation_status
            .map(|status| status.installed)
            .unwrap_or(false),
        ide_display_name: ide_type.map(|ide| to_ide_display_name(Some(ide))),
    }
}

pub fn default_status_notice_context(
    ide_installation_status: Option<&IDEExtensionInstallationStatus>,
) -> StatusNoticeContext {
    // CC `statusNoticeDefinitions.tsx:58-59` `getCwd()`.
    let cwd = crate::utils::cwd::get_cwd();
    status_notice_context_from_readonly_runtime(
        &load_global_config(),
        &cwd,
        discover_claude_md_files(),
        ide_installation_status,
    )
}

/// Props for [`SetupScreensHost`] — Maps to CC `showSetupScreens` render props
/// and completion of its awaited promise.
#[derive(Default, Props)]
struct SetupScreensHostProps<'a> {
    /// The settings read off disk before mount, seeding the onboarding
    /// dialog's store as CC's `getDefaultAppState()` seeds it with
    /// `getInitialSettings()` (`AppStateStore.ts:469`); never read from the
    /// main AppStore (Contract B clause 4b: no pre-mount store reads). The
    /// `.mcp.json` step reads its own (`getSettingsWithAllErrors()`, `:218`).
    pub startup_settings: Arc<SettingsWithErrors>,
    /// CC `showSetupScreens`' `commands` parameter (`:151`), passed on to
    /// TrustDialog (`:200`).
    pub commands: Arc<Vec<crate::commands::Command>>,
    /// CC `showSetupScreens`' `claudeInChrome` parameter (`:152`), main's
    /// `enableClaudeInChrome`.
    pub claude_in_chrome: bool,
    /// CC `showSetupScreens`' resolution, `onboardingShown`
    /// (`interactiveHelpers.tsx:164-169`, `:403`).
    pub on_done: HandlerMut<'a, bool>,
}

/// Maps to: CC `interactiveHelpers.tsx#showSetupScreens`.
///
/// The returned element completes through `on_done`, which is the retained-mode
/// equivalent of resolving CC's awaited setup promise.
/// Maps to: CC `interactiveHelpers.tsx` `exitWithError(root, message)` →
/// `exitWithMessage` (`:82-115`): render the message, unmount, then
/// `process.exit(1)` — the `'exit'` listeners, no cleanup registry.
///
/// iocraft paints the current frame before honoring `SystemContext::exit()`;
/// the exit after the render loop then ends the process with code 1.
pub fn exit_with_error(
    system_context: &mut SystemContext,
    message: impl Into<String>,
) -> AnyElement<'static> {
    crate::utils::graceful_shutdown::set_render_exit(
        crate::utils::graceful_shutdown::RenderExit::ProcessExit(1),
    );
    system_context.exit();
    element! {
        ExitMessage(message: message.into())
    }
    .into_any()
}

#[derive(Default, Props)]
struct ExitMessageProps {
    message: String,
}

/// Maps to: CC `interactiveHelpers.tsx:108-110` `exitWithMessage`'s
/// `<Text color={color}>`, with `exitWithError`'s `color: 'error'`. The
/// colour is a theme key, resolved under the root's ThemeProvider.
#[component]
fn ExitMessage(props: &ExitMessageProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    element! {
        Text(content: props.message.clone(), color: theme.error)
    }
}

pub fn show_setup_screens(
    startup_settings: Arc<SettingsWithErrors>,
    commands: Arc<Vec<crate::commands::Command>>,
    claude_in_chrome: bool,
    on_done: impl FnMut(bool) + Send + Sync + 'static,
) -> AnyElement<'static> {
    element! {
        SetupScreensHost(
            startup_settings: startup_settings,
            commands: commands,
            claude_in_chrome: claude_in_chrome,
            on_done: on_done,
        )
    }
    .into_any()
}

/// Component implementation for [`show_setup_screens`].
/// Gate order: onboarding → trust → mcpjson → ClaudeMd → chrome → complete.
#[component]
fn SetupScreensHost<'a>(
    props: &mut SetupScreensHostProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // Contract B clause 4b: the setup phase runs BEFORE the AppStateProvider
    // mounts, so it must not touch the main store's context. Settings arrive as
    // a source-shaped prop (CC reads them from disk); MCP approvals only write
    // local settings, which the REPL-mounted connection manager reads.
    let startup_settings = props.startup_settings.clone();

    // CC `:154-161`: `process.env.IS_DEMO`, tested for plain truthiness (any
    // non-empty value, `0` included), returns before every step. Read once,
    // as setup starts.
    let demo = hooks.use_const(|| process_env::var("IS_DEMO").truthy().is_some());
    // CC `:191` `if (!isEnvTruthy(process.env.CLAUBBIT))`, read once: it turns
    // off the trust dialog, the `.mcp.json` approvals and the CLAUDE.md
    // warning together. Nothing before that point sets the environment, and
    // the settings env applied later (`:252`) is not read back.
    let claubbit = hooks.use_const(|| is_env_truthy(process_env::var("CLAUBBIT").as_deref()));

    // CC `:164-169`: `getGlobalConfig()` as setup starts; onboarding shows
    // when there is no theme or it was never completed, and that is what
    // setup resolves with. Demo mode returned before (`:154-161`).
    let onboarding_shown = hooks.use_const(|| {
        let config = load_global_config();
        !demo
            && (config.theme.as_deref().is_none_or(str::is_empty)
                || config.has_completed_onboarding != Some(true))
    });

    // Dismissal is local state.
    let onboarding_dismissed = hooks.use_state(|| false);
    let mut chrome_dismissed = hooks.use_state(|| false);
    let mut trust_dismissed = hooks.use_state(|| false);
    let mut claude_md_dismissed = hooks.use_state(|| false);
    // `None` until the CLAUDE.md step is reached; see below.
    let mut claude_md_external_includes = hooks.use_state(|| None::<Vec<ExternalClaudeMdInclude>>);
    // The Onboarding store's settings seed, built once (see the Onboarding
    // arm below).
    let onboarding_settings_seed = hooks.use_const({
        let startup_settings = startup_settings.clone();
        move || Arc::new(startup_settings.settings.clone())
    });

    // `None` until the `.mcp.json` step is reached; see below.
    let mut mcpjson_approvals = hooks.use_state(|| None::<bool>);
    let mut mcpjson_done = hooks.use_state(|| false);

    // Maps to: CC main.tsx `[STARTUP] Running showSetupScreens()...` once per mount.
    let mut setup_screens_started = hooks.use_state(|| false);
    let mut setup_screens_completed_logged = hooks.use_state(|| false);
    let mut config_env_applied = hooks.use_state(|| false);
    if !setup_screens_started.get() {
        setup_screens_started.set(true);
        crate::utils::debug::log_for_debugging("[STARTUP] Running showSetupScreens()...");
    }

    let show_onboarding = onboarding_shown && !onboarding_dismissed.get();
    // CC `:191-193`: the trust dialog's fast path, `checkHasTrustDialogAccepted()`,
    // inside the not-CLAUBBIT block.
    let show_trust_dialog =
        !claubbit && !check_has_trust_dialog_accepted() && !trust_dismissed.get();

    // CC `:216-221`, inside the not-CLAUBBIT block (`:191`): once the trust
    // dialog is behind, the `.mcp.json` servers are asked about when the
    // settings have no errors (`getSettingsWithAllErrors()`, read then).
    // `handle_mcpjson_server_approvals` reads the pending servers as it
    // mounts — repository content, read only once the workspace is trusted.
    if mcpjson_approvals.get().is_none()
        && !demo
        && !claubbit
        && !show_onboarding
        && !show_trust_dialog
    {
        mcpjson_approvals.set(Some(get_settings_with_all_errors().errors.is_empty()));
    }
    let show_mcpjson_approvals = mcpjson_approvals.get() == Some(true) && !mcpjson_done.get();
    let mcpjson_approvals_behind =
        claubbit || (mcpjson_approvals.get().is_some() && !show_mcpjson_approvals);
    // CC `interactiveHelpers.tsx:223-237`: only once onboarding, the trust
    // dialog and the `.mcp.json` approvals are behind does setup ask
    // `shouldShowClaudeMdExternalIncludesWarning()`, which reads the external
    // `@include` targets (`getMemoryFiles(true)`). They come from repository
    // content, so they are not touched before the workspace is trusted. The
    // answer is taken once, as CC's memoized `getMemoryFiles` gives it.
    if !demo
        && !show_onboarding
        && !show_trust_dialog
        && mcpjson_approvals_behind
        && claude_md_external_includes.read().is_none()
    {
        let includes = if !claubbit && should_show_claude_md_external_includes_warning() {
            load_claude_md_external_includes()
        } else {
            Vec::new()
        };
        claude_md_external_includes.set(Some(includes));
    }
    let show_claude_md_external_includes = !claude_md_dismissed.get()
        && claude_md_external_includes
            .read()
            .as_ref()
            .is_some_and(|includes| !includes.is_empty());
    // CC `:390-393`: whether Claude in Chrome's onboarding shows is read when
    // setup gets there, after the steps before it, and once: the dialog
    // records its completion as it mounts.
    let mut claude_in_chrome_onboarding = hooks.use_state(|| None::<bool>);
    if claude_in_chrome_onboarding.get().is_none()
        && !demo
        && !show_onboarding
        && !show_trust_dialog
        && mcpjson_approvals_behind
        && claude_md_external_includes.read().is_some()
        && !show_claude_md_external_includes
    {
        claude_in_chrome_onboarding.set(Some(
            props.claude_in_chrome
                && load_global_config().has_completed_claude_in_chrome_onboarding != Some(true),
        ));
    }
    let show_claude_in_chrome_onboarding =
        claude_in_chrome_onboarding.get() == Some(true) && !chrome_dismissed.get();
    // CC `:154-161`: demo mode returns before every step, the env application
    // at :252 included.
    let setup_gate = if demo {
        SetupScreenGate::Ready
    } else {
        resolve_setup_screen_gate(
            show_onboarding,
            show_trust_dialog,
            show_mcpjson_approvals,
            show_claude_md_external_includes,
            show_claude_in_chrome_onboarding,
        )
    };

    // Maps to: CC `interactiveHelpers.tsx:191-206`: once the trust step is
    // behind (the dialog accepted, or the workspace already trusted), outside
    // CLAUBBIT, `setSessionTrustAccepted(true)`. Trust then no longer depends on
    // the persisted entry having been written or on the cwd it is checked from.
    // Demo mode returned before the trust step (`:154-161`).
    let mut session_trust_signalled = hooks.use_state(|| false);
    if !session_trust_signalled.get()
        && !demo
        && !claubbit
        && !matches!(
            setup_gate,
            SetupScreenGate::Onboarding | SetupScreenGate::Trust
        )
    {
        session_trust_signalled.set(true);
        crate::bootstrap::state::set_session_trust_accepted(true);
    }

    // Maps to: CC `interactiveHelpers.tsx:248-252`. The full settings env,
    // potentially dangerous variables included, applies once trust is settled.
    // That is after the trust dialog, the `.mcp.json` approvals and the
    // CLAUDE.md external-includes warning, and before the dialogs that follow,
    // among them Claude in Chrome (:390-400). It applies whether or not the
    // trust dialog showed, as CC's call does, but not in demo mode, which
    // returns first.
    if matches!(
        setup_gate,
        SetupScreenGate::ClaudeInChrome | SetupScreenGate::Ready
    ) && !config_env_applied.get()
        && !demo
    {
        config_env_applied.set(true);
        // Settings may have changed on disk during the dialogs. `Main`'s
        // completion re-reads them right after this, so reset the cache
        // first. The env applied here and AppState.settings then come from
        // the same read, as in CC, where both read one cache.
        crate::utils::settings::settings_cache::reset_settings_cache();
        crate::utils::managed_env::apply_config_environment_variables();
    }

    // The gates that carry (or need) no wrapper here: onboarding owns its
    // `showSetupDialog` pair, the `.mcp.json` approvals their own
    // (`mcpServerApproval.tsx:29-46`), and Ready draws nothing.
    let gate_element = match setup_gate {
        SetupScreenGate::Onboarding => {
            // Maps to: CC `interactiveHelpers.tsx:171-182` — onboarding is a
            // `showSetupDialog(…, { onChangeAppState })`, i.e. its own
            // `<AppStateProvider><KeybindingSetup>` (:127-128), which the theme
            // step's ThemePicker reads.
            let keybinding_key = format!("{setup_gate:?}");
            // CC's `getDefaultAppState()` seeds `settings: getInitialSettings()`
            // (AppStateStore.ts:469), which the picker's syntax toggle reads.
            // `startup_settings` is that disk read. It is safe before trust:
            // the toggle is a spread that keeps the env reference, so
            // onChangeAppState does not re-apply it (env redesign F2). The
            // settings watcher only starts after setup (F3).
            let mut seed = crate::state::app_state_store::AppState::default();
            seed.settings = onboarding_settings_seed.clone();
            element! {
                AppStateProvider(
                    initial_state: Some(seed),
                    on_change_app_state: Some(crate::state::on_change_app_state::default_on_change()),
                    children: ProviderChildren::new(move || {
                        let mut dismissed = onboarding_dismissed;
                        element! {
                            crate::keybindings::keybinding_provider_setup::KeybindingSetup(key: keybinding_key.clone()) {
                                Onboarding(
                                    on_done: move |_| {
                                        dismissed.set(true);
                                    },
                                )
                            }
                        }
                        .into_any()
                    }),
                )
            }
            .into_any()
        }
        // CC `:220`; the dialogs write the local settings and never touch the
        // main store, whose connection manager reads the configs once setup
        // is done.
        SetupScreenGate::Mcpjson => {
            handle_mcpjson_server_approvals(move |_| mcpjson_done.set(true))
        }
        SetupScreenGate::Ready => {
            if !setup_screens_completed_logged.get() {
                setup_screens_completed_logged.set(true);
                crate::utils::debug::log_for_debugging("[STARTUP] showSetupScreens() completed");
                (props.on_done)(onboarding_shown);
            }
            element! { Fragment }.into_any()
        }
        // Trust, CLAUDE.md and Claude in Chrome are built inside their
        // `showSetupDialog` pair below.
        SetupScreenGate::Trust
        | SetupScreenGate::ClaudeMdExternalIncludes
        | SetupScreenGate::ClaudeInChrome => element! { Fragment }.into_any(),
    };
    if !matches!(
        setup_gate,
        SetupScreenGate::Trust
            | SetupScreenGate::ClaudeMdExternalIncludes
            | SetupScreenGate::ClaudeInChrome
    ) {
        return gate_element;
    }
    // Maps to: CC `interactiveHelpers.tsx:121-131` `showSetupDialog`: the
    // dialog inside `<AppStateProvider><KeybindingSetup>` (`:127-128`), no
    // `onChangeAppState`. Its children are rebuilt each time the provider
    // renders, so the dialog is built in there.
    //
    // CC's `showDialog` re-renders the same Ink root (`:66-74`, `ink.tsx`
    // `render`), so one provider — with the store the first setup dialog
    // made, onboarding's when it showed — and one KeybindingSetup run through
    // the consecutive setup dialogs. Here each `element!` call site is its
    // own component, so onboarding's pair, the `.mcp.json` approvals' pair
    // and this one are separate; this provider runs through the trust,
    // CLAUDE.md and Chrome steps when they follow each other, and the
    // KeybindingSetup is keyed by gate. Nothing in these dialogs reads
    // AppState, they write only overlays and notifications, which
    // `onChangeAppState` does not handle, and the settings watcher starts
    // after setup, so the split is not observable.
    let keybinding_key = format!("{setup_gate:?}");
    let commands = props.commands.clone();
    let includes = claude_md_external_includes
        .read()
        .clone()
        .unwrap_or_default();
    element! {
        AppStateProvider(
            children: ProviderChildren::new(move || {
                let gate_element = match setup_gate {
                    // CC `:195-202` `<TrustDialog commands={commands} onDone={done} />`.
                    SetupScreenGate::Trust => element! {
                        TrustDialog(
                            commands: Some(commands.clone()),
                            on_done: move |_| trust_dismissed.set(true),
                        )
                    }
                    .into_any(),
                    SetupScreenGate::ClaudeMdExternalIncludes => element! {
                        ClaudeMdExternalIncludesDialog(
                            is_standalone_dialog: true,
                            external_includes: includes.clone(),
                            on_done: move |choice| {
                                apply_claude_md_external_includes_choice(choice);
                                claude_md_dismissed.set(true);
                            },
                        )
                    }
                    .into_any(),
                    // CC `:394-399` `<ClaudeInChromeOnboarding onDone={done} />`.
                    _ => element! {
                        ClaudeInChromeOnboarding(on_done: move |_| chrome_dismissed.set(true))
                    }
                    .into_any(),
                };
                element! {
                    crate::keybindings::keybinding_provider_setup::KeybindingSetup(key: keybinding_key.clone()) {
                        #(Some(gate_element))
                    }
                }
                .into_any()
            }),
        )
    }
    .into_any()
}

#[cfg(test)]
mod status_notice_context_tests {
    use super::*;
    use crate::utils::config::CustomApiKeyResponses;
    use crate::utils::test_env::{EnvVarGuard, HOME_VAR, TEST_ENV_LOCK};
    use std::fs;
    use std::path::Path;

    #[test]
    fn status_notice_context_from_readonly_runtime_builds_auth_memory_and_ide_snapshot() {
        // `auth_token_source` and `api_key_source` come from
        // `get_auth_token_source()` / `get_anthropic_api_key_with_source()`,
        // which read the process environment directly — CC does the same
        // (`utils/auth.ts:125` reads `process.env.ANTHROPIC_AUTH_TOKEN`), so
        // these two assertions need the variable set in the carrier.
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _token = EnvVarGuard::set("ANTHROPIC_AUTH_TOKEN", "token");

        let mut global_config = GlobalConfig::default();
        global_config.primary_api_key = Some("sk-console".to_string());
        global_config.auto_install_ide_extension = Some(true);
        let memory_file = ClaudeMdFile {
            path: Path::new("/repo/CLAUDE.md").to_path_buf(),
            source: crate::utils::claudemd::ClaudeMdSource::Project,
            kind: crate::utils::claudemd::ClaudeMdKind::Project,
            content: "project memory".to_string(),
            parent: None,
            is_nested: false,
        };
        let ide_status = IDEExtensionInstallationStatus {
            installed: false,
            error: None,
            installed_version: None,
            ide_type: Some("pycharm".to_string()),
        };

        // `api_key_source` resolves through `load_global_config()`
        // (`auth.rs:534`), not the `global_config` argument — that one only
        // feeds `auto_install_ide_extension`. Inject the same config so the
        // /login-managed key is actually visible to the lookup.
        crate::utils::config::set_test_global_config(Some(global_config.clone()));

        let context = status_notice_context_from_readonly_runtime(
            &global_config,
            Path::new("/repo"),
            vec![memory_file],
            Some(&ide_status),
        );
        crate::utils::config::set_test_global_config(None);

        assert_eq!(context.cwd, "/repo");
        assert_eq!(context.memory_files[0].path, "/repo/CLAUDE.md");
        assert_eq!(context.auth_token_source, "ANTHROPIC_AUTH_TOKEN");
        assert_eq!(context.api_key_source, "/login managed key");
        assert!(context.has_console_api_key);
        assert!(context.is_supported_jetbrains_terminal);
        assert_eq!(context.ide_display_name.as_deref(), Some("PyCharm"));
    }

    #[test]
    fn auth_token_and_api_key_guards_restore_distinct_sentinels() {
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _restore_token = EnvVarGuard::preserve("ANTHROPIC_AUTH_TOKEN");
        let _restore_api_key = EnvVarGuard::preserve("ANTHROPIC_API_KEY");
        crate::utils::process_env::set("ANTHROPIC_AUTH_TOKEN", "token-sentinel");
        crate::utils::process_env::set("ANTHROPIC_API_KEY", "api-key-sentinel");

        {
            let _token = EnvVarGuard::set("ANTHROPIC_AUTH_TOKEN", "token-under-test");
            let _api_key = EnvVarGuard::set("ANTHROPIC_API_KEY", "api-key-under-test");
        }

        assert_eq!(
            crate::utils::process_env::var("ANTHROPIC_AUTH_TOKEN").as_deref(),
            Some("token-sentinel")
        );
        assert_eq!(
            crate::utils::process_env::var("ANTHROPIC_API_KEY").as_deref(),
            Some("api-key-sentinel")
        );
    }

    #[test]
    fn status_notice_context_uses_official_api_key_approval_for_conflict_source() {
        // Same two fixtures the sibling test above documents and this one was
        // missing. `api_key_source` does not read the `global_config`
        // argument — it goes through
        // `get_anthropic_api_key_with_source()`, which reads the process
        // environment and `load_global_config()` (auth.rs:534), exactly as CC
        // reads `process.env` in `utils/auth.ts`. Without both, the lookup saw
        // the scratch home's empty config and no ANTHROPIC_API_KEY, so the
        // source was "none" and this looked like an approval-logic bug.
        let _env_guard = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _api_key = EnvVarGuard::set("ANTHROPIC_API_KEY", "sk-ant-test");

        let mut global_config = GlobalConfig {
            primary_api_key: Some("sk-console".to_string()),
            ..Default::default()
        };
        crate::utils::config::set_test_global_config(Some(global_config.clone()));
        let unapproved = status_notice_context_from_readonly_runtime(
            &global_config,
            Path::new("/repo"),
            Vec::new(),
            None,
        );
        assert_eq!(unapproved.api_key_source, "/login managed key");

        global_config.custom_api_key_responses = Some(CustomApiKeyResponses {
            approved: Some(vec![
                crate::utils::auth_portable::normalize_api_key_for_config("sk-ant-test"),
            ]),
            rejected: None,
        });
        // Re-inject: the approval list is what the lookup consults, and it also
        // lives in the loaded global config, not the argument.
        crate::utils::config::set_test_global_config(Some(global_config.clone()));
        let approved = status_notice_context_from_readonly_runtime(
            &global_config,
            Path::new("/repo"),
            Vec::new(),
            None,
        );
        crate::utils::config::set_test_global_config(None);

        assert_eq!(approved.api_key_source, "ANTHROPIC_API_KEY");
        assert!(crate::utils::status_notice_definitions::get_active_notices(&approved).contains(
            &crate::utils::status_notice_definitions::StatusNoticeId::ApiKeyConflict,
        ));
    }

    #[test]
    fn status_notice_context_from_readonly_runtime_loads_agent_definitions_snapshot() {
        let root = std::env::temp_dir().join(format!(
            "cometix-status-notice-agent-defs-{}",
            uuid::Uuid::new_v4()
        ));
        let config_home = root.join("config");
        let cwd = root.join("repo");
        fs::create_dir_all(config_home.join("agents")).expect("create agent dir");
        fs::create_dir_all(&cwd).expect("create cwd");
        fs::write(
            config_home.join("agents/reviewer.md"),
            format!(
                "---\nname: reviewer\ndescription: {}\n---\nPrompt body is not executed.",
                "x".repeat(
                    (crate::utils::status_notice_helpers::AGENT_DESCRIPTIONS_THRESHOLD as usize
                        + 1)
                        * 4
                )
            ),
        )
        .expect("write agent definition");

        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home);
        let _home = EnvVarGuard::set(HOME_VAR, &root);
        // A host's `CLAUDE_CODE_SIMPLE` (CC `--bare`) would skip custom agents;
        // unsetting the managed override would read the machine's real managed
        // root, so point it at a directory that does not exist.
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let _managed = EnvVarGuard::set(
            "CLAUDE_CODE_MANAGED_SETTINGS_PATH",
            root.join("missing-managed-root"),
        );
        let context = status_notice_context_from_readonly_runtime(
            &GlobalConfig::default(),
            &cwd,
            Vec::new(),
            None,
        );
        let agent_definitions = context
            .agent_definitions
            .as_ref()
            .expect("agent definitions snapshot");
        let reviewer = agent_definitions
            .active_agents
            .iter()
            .find(|agent| agent.agent_type == "reviewer")
            .expect("custom reviewer agent");

        assert_eq!(reviewer.source, "userSettings");
        assert!(
            crate::utils::status_notice_definitions::get_active_notices(&context).contains(
                &crate::utils::status_notice_definitions::StatusNoticeId::LargeAgentDescriptions,
            )
        );

        let _ = fs::remove_dir_all(root);
    }
}

/// Maps to: CC `showSetupScreens` sequential gates (interactive path only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupScreenGate {
    Onboarding,
    Trust,
    Mcpjson,
    ClaudeMdExternalIncludes,
    ClaudeInChrome,
    Ready,
}

/// The external `@include` targets, as CC's
/// `getExternalClaudeMdIncludes(await getMemoryFiles(true))` gives them to the
/// setup dialog (`interactiveHelpers.tsx:226`) and `/config`'s ExternalIncludes
/// row (`Config.tsx:303-304`), from the same memoized discovery.
pub fn load_claude_md_external_includes() -> Vec<ExternalClaudeMdInclude> {
    get_external_claude_md_includes(&discover_claude_md_files_force_include_external())
}

/// Maps to: CC `ClaudeMdExternalIncludesDialog` `handleSelection` config writes.
pub fn apply_claude_md_external_includes_choice(choice: ClaudeMdExternalIncludesChoice) {
    let approved = matches!(choice, ClaudeMdExternalIncludesChoice::Yes);
    let _ = save_current_project_config(|project| {
        project.has_claude_md_external_includes_approved = Some(approved);
        project.has_claude_md_external_includes_warning_shown = Some(true);
    });
}

/// Resolve the next setup gate given live flags (CC showSetupScreens order).
pub fn resolve_setup_screen_gate(
    show_onboarding: bool,
    show_trust: bool,
    pending_mcpjson: bool,
    show_claude_md_external: bool,
    show_chrome: bool,
) -> SetupScreenGate {
    if show_onboarding {
        SetupScreenGate::Onboarding
    } else if show_trust {
        SetupScreenGate::Trust
    } else if pending_mcpjson {
        SetupScreenGate::Mcpjson
    } else if show_claude_md_external {
        SetupScreenGate::ClaudeMdExternalIncludes
    } else if show_chrome {
        SetupScreenGate::ClaudeInChrome
    } else {
        SetupScreenGate::Ready
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::config::reset_trust_dialog_accepted_cache_for_testing;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    #[test]
    fn setup_screen_gate_order_matches_official_show_setup_screens() {
        assert_eq!(
            resolve_setup_screen_gate(true, true, true, true, true),
            SetupScreenGate::Onboarding
        );
        assert_eq!(
            resolve_setup_screen_gate(false, true, true, true, true),
            SetupScreenGate::Trust
        );
        assert_eq!(
            resolve_setup_screen_gate(false, false, true, true, true),
            SetupScreenGate::Mcpjson
        );
        assert_eq!(
            resolve_setup_screen_gate(false, false, false, true, true),
            SetupScreenGate::ClaudeMdExternalIncludes
        );
        assert_eq!(
            resolve_setup_screen_gate(false, false, false, false, true),
            SetupScreenGate::ClaudeInChrome
        );
        assert_eq!(
            resolve_setup_screen_gate(false, false, false, false, false),
            SetupScreenGate::Ready
        );
    }

    /// Moves both cwds the setup phase reads: the process cwd
    /// (`getFsImplementation().cwd()`) and `getCwd()` (the `.mcp.json` walk).
    struct CwdGuard {
        old: std::path::PathBuf,
        old_state: std::path::PathBuf,
    }

    impl CwdGuard {
        fn set(path: &Path) -> Self {
            let old = std::env::current_dir().unwrap();
            let old_state = crate::bootstrap::state::get_cwd_state();
            std::env::set_current_dir(path).unwrap();
            crate::bootstrap::state::set_cwd_state(path);
            Self { old, old_state }
        }
    }

    impl Drop for CwdGuard {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.old);
            crate::bootstrap::state::set_cwd_state(&self.old_state);
        }
    }

    /// A global config past onboarding (CC `:164-169`), as `.claude.json`.
    fn onboarded_json() -> serde_json::Value {
        serde_json::json!({"theme": "dark", "hasCompletedOnboarding": true})
    }

    fn onboarded() -> GlobalConfig {
        serde_json::from_value(onboarded_json()).unwrap()
    }

    /// Plays the setup phase with `config` as the global config, written in
    /// a scratch config home (writes on), an empty project as the cwd,
    /// CLAUBBIT skipping the trust dialog and the CLAUDE.md warning, and the
    /// home directory a scratch one too (Claude in Chrome's dialog checks
    /// the browsers there). Returns the frames and what each `onDone` was
    /// given (`onboardingShown`), the written config read back at the end.
    fn play_setup(
        config: serde_json::Value,
        claude_in_chrome: bool,
        demo: bool,
        batches: Vec<crate::utils::test_render::KeyBatch>,
    ) -> (crate::utils::test_render::Played, Vec<bool>, GlobalConfig) {
        play_setup_in(config, claude_in_chrome, demo, true, &[], batches)
    }

    /// [`play_setup`] with CLAUBBIT as given and the project holding
    /// `project_files` (an interactive session's).
    fn play_setup_in(
        config: serde_json::Value,
        claude_in_chrome: bool,
        demo: bool,
        claubbit: bool,
        project_files: &[(&str, &str)],
        batches: Vec<crate::utils::test_render::KeyBatch>,
    ) -> (crate::utils::test_render::Played, Vec<bool>, GlobalConfig) {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = std::env::temp_dir().join(format!(
            "cometix-setup-steps-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let project = crate::utils::fs_operations::get_fs_implementation()
            .realpath_sync(&project)
            .unwrap();
        for (relative, contents) in project_files {
            let file = project.join(relative);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, contents).unwrap();
        }
        std::fs::write(root.join(".claude.json"), config.to_string()).unwrap();
        let _vars = [
            EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root),
            EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1"),
            EnvVarGuard::set("HOME", root.join("home")),
            EnvVarGuard::set("USERPROFILE", root.join("home")),
            if claubbit {
                EnvVarGuard::set("CLAUBBIT", "1")
            } else {
                EnvVarGuard::unset("CLAUBBIT")
            },
            if demo {
                EnvVarGuard::set("IS_DEMO", "1")
            } else {
                EnvVarGuard::unset("IS_DEMO")
            },
        ];
        let previous_interactive = crate::bootstrap::state::get_is_interactive();
        crate::bootstrap::state::set_is_interactive(true);
        crate::bootstrap::state::set_session_trust_accepted(false);
        reset_trust_dialog_accepted_cache_for_testing();
        // The process cwd and `getCwd()`, and the original cwd and project
        // root the project's settings files are found from.
        let _cwd = CwdGuard::set(&project);
        let _pin = crate::utils::test_env::PinnedProjectDir::at(&project);
        crate::utils::config::clear_global_config_cache_for_testing();
        crate::utils::settings::settings_cache::reset_settings_cache();

        let done = Arc::new(std::sync::Mutex::new(Vec::new()));
        let done_in_callback = Arc::clone(&done);
        let app = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                #(show_setup_screens(
                    Arc::new(SettingsWithErrors::default()),
                    Arc::new(Vec::new()),
                    claude_in_chrome,
                    move |shown| done_in_callback.lock().unwrap().push(shown),
                ))
            }
        }
        .into_any();
        let played = crate::utils::test_render::play_keys(app, (100, 30), batches);
        let written = load_global_config();
        crate::utils::config::clear_global_config_cache_for_testing();
        crate::utils::settings::settings_cache::reset_settings_cache();
        crate::bootstrap::state::set_session_trust_accepted(false);
        reset_trust_dialog_accepted_cache_for_testing();
        crate::bootstrap::state::set_is_interactive(previous_interactive);
        let _ = std::fs::remove_dir_all(&root);
        let done = done.lock().unwrap().clone();
        (played, done, written)
    }

    /// CC `:154-169`: onboarding shows when the config has no theme (a
    /// falsy one: unset or empty) or was never completed, and setup
    /// resolves with whether it showed; demo mode skips it.
    #[test]
    fn setup_shows_onboarding_without_a_theme_or_its_completion() {
        let first_frame_and_done = |config: serde_json::Value, demo: bool| {
            let (played, done, _) = play_setup(config, false, demo, Vec::new());
            (played.settled[0].to_string(), done)
        };
        let shown = |config: serde_json::Value| {
            let (frame, done) = first_frame_and_done(config, false);
            assert!(done.is_empty(), "{frame}");
            frame.contains("Welcome to Claude Code")
        };
        assert!(shown(serde_json::json!({})));
        assert!(shown(serde_json::json!({"theme": "dark"})));
        assert!(shown(
            serde_json::json!({"theme": "", "hasCompletedOnboarding": true})
        ));
        // A theme of spaces is a truthy string.
        let (frame, done) = first_frame_and_done(
            serde_json::json!({"theme": " ", "hasCompletedOnboarding": true}),
            false,
        );
        assert!(!frame.contains("Welcome to Claude Code"), "{frame}");
        assert_eq!(done, vec![false]);
        let (frame, done) = first_frame_and_done(serde_json::json!({}), true);
        assert!(!frame.contains("Welcome to Claude Code"), "{frame}");
        assert_eq!(done, vec![false]);
    }

    /// CC `:390-400`: Claude in Chrome's onboarding shows when main enabled
    /// it and the config has not recorded it as completed; Enter finishes
    /// it and setup resolves.
    #[test]
    fn setup_shows_claude_in_chrome_onboarding_when_enabled_and_not_completed() {
        use crate::utils::test_render::KeyBatch;
        let enter = || {
            vec![KeyBatch::after(
                "Claude in Chrome (Beta)",
                vec![TerminalEvent::Key(KeyEvent::new(
                    KeyEventKind::Press,
                    KeyCode::Enter,
                ))],
            )]
        };
        let (played, done, written) = play_setup(onboarded_json(), true, false, enter());
        assert_eq!(done, vec![false]);
        assert!(
            !played
                .settled
                .last()
                .unwrap()
                .to_string()
                .contains("Claude in Chrome (Beta)"),
            "{}",
            played.settled.last().unwrap()
        );
        assert_eq!(
            written.has_completed_claude_in_chrome_onboarding,
            Some(true)
        );

        let never_shown = |config: serde_json::Value, claude_in_chrome: bool| {
            let (played, done, _) = play_setup(config, claude_in_chrome, false, Vec::new());
            assert_eq!(done, vec![false]);
            !played
                .frames
                .iter()
                .any(|frame| frame.to_string().contains("Claude in Chrome (Beta)"))
        };
        assert!(never_shown(onboarded_json(), false));
        let mut completed = onboarded_json();
        completed["hasCompletedClaudeInChromeOnboarding"] = true.into();
        assert!(never_shown(completed, true));
    }

    /// CC `:390-393` reads the completion before the dialog mounts; the
    /// dialog then records it (`ClaudeInChromeOnboarding.tsx:22-24`) and
    /// stays until it is finished. The exit key re-renders the setup with
    /// the completion written.
    #[test]
    fn setup_keeps_claude_in_chrome_onboarding_after_it_records_completion() {
        let (played, done, written) = play_setup(onboarded_json(), true, false, Vec::new());
        assert_eq!(
            written.has_completed_claude_in_chrome_onboarding,
            Some(true)
        );
        assert!(done.is_empty(), "setup finished without the dialog");
        let last = played.frames.last().unwrap().to_string();
        assert!(last.contains("Claude in Chrome (Beta)"), "{last}");
    }

    const MCP_JSON: (&str, &str) = (
        ".mcp.json",
        r#"{"mcpServers": {"fs": {"command": "echo"}}}"#,
    );

    fn enter_after(marker: &'static str) -> Vec<crate::utils::test_render::KeyBatch> {
        vec![crate::utils::test_render::KeyBatch::after(
            marker,
            vec![TerminalEvent::Key(KeyEvent::new(
                KeyEventKind::Press,
                KeyCode::Enter,
            ))],
        )]
    }

    fn any_frame_has(played: &crate::utils::test_render::Played, text: &str) -> bool {
        played
            .frames
            .iter()
            .any(|frame| frame.to_string().contains(text))
    }

    /// CC `:191-221`: the `.mcp.json` servers are asked about once the trust
    /// dialog is accepted, not before.
    #[test]
    fn setup_asks_about_mcpjson_servers_after_the_trust_dialog() {
        let (played, done, _) = play_setup_in(
            onboarded_json(),
            false,
            false,
            false,
            &[MCP_JSON],
            enter_after("Accessing workspace:"),
        );
        let first = played.settled[0].to_string();
        assert!(first.contains("Accessing workspace:"), "{first}");
        assert!(!first.contains("New MCP server found"), "{first}");
        let last = played.settled.last().unwrap().to_string();
        assert!(
            last.contains("New MCP server found in .mcp.json: fs"),
            "{last}"
        );
        assert!(done.is_empty());
    }

    /// CC `:217-221`: settings with errors skip the `.mcp.json` approvals.
    #[test]
    fn setup_skips_mcpjson_approvals_when_the_settings_have_errors() {
        let (played, done, _) = play_setup_in(
            onboarded_json(),
            false,
            false,
            false,
            &[MCP_JSON, (".claude/settings.local.json", "{")],
            enter_after("Accessing workspace:"),
        );
        assert!(!any_frame_has(&played, "New MCP server found"));
        assert_eq!(done, vec![false]);
    }

    /// CC `:217-221` through `getSettingsWithAllErrors()` (`allErrors.ts:23-32`):
    /// an MCP config error counts too, warning level included — a server
    /// naming a missing environment variable.
    #[test]
    fn setup_skips_mcpjson_approvals_when_an_mcp_config_warns() {
        let _missing = EnvVarGuard::unset("COMETIX_MCPJSON_MISSING_VAR");
        let (played, done, _) = play_setup_in(
            onboarded_json(),
            false,
            false,
            false,
            &[(
                MCP_JSON.0,
                r#"{"mcpServers": {"fs": {"command": "echo", "env": {"TOKEN": "${COMETIX_MCPJSON_MISSING_VAR}"}}}}"#,
            )],
            enter_after("Accessing workspace:"),
        );
        assert!(!any_frame_has(&played, "New MCP server found"));
        assert_eq!(done, vec![false]);
    }

    /// CC `:191`: CLAUBBIT skips the trust dialog and, with it, the
    /// `.mcp.json` approvals.
    #[test]
    fn setup_skips_mcpjson_approvals_under_claubbit() {
        let (played, done, _) = play_setup_in(
            onboarded_json(),
            false,
            false,
            true,
            &[MCP_JSON],
            Vec::new(),
        );
        assert!(!any_frame_has(&played, "New MCP server found"));
        assert_eq!(done, vec![false]);
    }

    /// CC `:223-236`: once the workspace is trusted (and the `.mcp.json` step
    /// is behind), a CLAUDE.md importing a file outside it asks first, and
    /// the answer is recorded in the project's config; CLAUBBIT skips the
    /// warning with the rest of the block (`:191`).
    #[test]
    fn setup_asks_about_external_claude_md_imports_outside_claubbit() {
        const QUESTION: &str = "Allow external CLAUDE.md file imports?";
        let outside = std::env::temp_dir().join(format!(
            "cometix-claude-md-outside-{}.md",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&outside, "Notes from outside the project.").unwrap();
        let claude_md = format!("@{}\n", outside.display());
        let files = [("CLAUDE.md", claude_md.as_str())];

        let mut batches = enter_after("Accessing workspace:");
        batches.extend(enter_after(QUESTION));
        let (played, done, written) =
            play_setup_in(onboarded_json(), false, false, false, &files, batches);
        assert!(any_frame_has(&played, QUESTION));
        assert_eq!(done, vec![false]);
        assert!(
            written.projects.values().any(|project| {
                project.has_claude_md_external_includes_approved == Some(true)
                    && project.has_claude_md_external_includes_warning_shown == Some(true)
            }),
            "{:?}",
            written.projects
        );

        let (played, done, _) =
            play_setup_in(onboarded_json(), false, false, true, &files, Vec::new());
        assert!(!any_frame_has(&played, QUESTION));
        assert_eq!(done, vec![false]);
        let _ = std::fs::remove_file(&outside);
    }

    /// Renders the first setup frame in a workspace whose trust is already
    /// persisted, and returns whether the session was then marked trusted.
    fn render_setup_with_persisted_trust(claubbit: bool) -> bool {
        use futures::StreamExt as _;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = std::env::temp_dir().join(format!(
            "cometix-setup-session-trust-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let key = crate::utils::config::get_project_path_for_config();
        std::fs::write(
            root.join(".claude.json"),
            serde_json::json!({
                "theme": "dark",
                "hasCompletedOnboarding": true,
                "projects": {key: {"hasTrustDialogAccepted": true}},
            })
            .to_string(),
        )
        .unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let _cwd = CwdGuard::set(&project);
        let _claubbit = if claubbit {
            EnvVarGuard::set("CLAUBBIT", "1")
        } else {
            EnvVarGuard::unset("CLAUBBIT")
        };
        let _demo = EnvVarGuard::unset("IS_DEMO");
        crate::bootstrap::state::set_session_trust_accepted(false);
        reset_trust_dialog_accepted_cache_for_testing();
        crate::utils::settings::settings_cache::reset_settings_cache();

        futures::executor::block_on(async move {
            show_setup_screens(
                Arc::new(SettingsWithErrors::default()),
                Arc::new(Vec::new()),
                false,
                |_| {},
            )
            .mock_terminal_render_loop(MockTerminalConfig::default())
            .next()
            .await;
        });
        let trusted = crate::bootstrap::state::get_session_trust_accepted();
        crate::bootstrap::state::set_session_trust_accepted(false);
        reset_trust_dialog_accepted_cache_for_testing();
        crate::utils::settings::settings_cache::reset_settings_cache();
        let _ = std::fs::remove_dir_all(root);
        trusted
    }

    /// CC `interactiveHelpers.tsx:191-206`: past the trust step the session is
    /// trusted (`setSessionTrustAccepted(true)`), except under CLAUBBIT, which
    /// skips the whole block.
    #[test]
    fn passing_the_trust_step_marks_the_session_trusted() {
        assert!(render_setup_with_persisted_trust(false));
        assert!(!render_setup_with_persisted_trust(true));
    }

    /// CC `interactiveHelpers.tsx:151`, `:200`: the commands `showSetupScreens`
    /// is given reach the trust dialog, whose shown event counts a project
    /// command that allows Bash.
    #[test]
    fn setup_hands_its_commands_to_the_trust_dialog() {
        use futures::StreamExt as _;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _claubbit = EnvVarGuard::unset("CLAUBBIT");
        let _demo = EnvVarGuard::unset("IS_DEMO");
        let project = crate::utils::test_env::TempProjectDir::with_files(&[(
            ".claude/commands/deploy.md",
            "---\ndescription: Deploy\nallowed-tools: Bash(git push)\n---\nDeploy.",
        )]);
        crate::bootstrap::state::set_session_trust_accepted(false);
        crate::commands::clear_commands_cache();
        let commands = Arc::new(crate::commands::get_commands(project.path()));
        // Onboarded, so setup starts at the (untrusted) workspace's dialog.
        let previous_config = crate::utils::config::replace_test_global_config(Some(onboarded()));

        futures::executor::block_on(async move {
            let mut app = element! {
                ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                    #(show_setup_screens(
                        Arc::new(SettingsWithErrors::default()),
                        commands,
                        false,
                        |_| {},
                    ))
                }
            };
            let mut frames = Box::pin(app.mock_terminal_render_loop(MockTerminalConfig::default()));
            eprintln!("setup: waiting for the trust dialog");
            loop {
                let frame = frames
                    .next()
                    .await
                    .expect("the setup phase ended")
                    .to_string();
                if frame.contains("Accessing workspace:") {
                    break;
                }
            }
        });
        crate::utils::config::replace_test_global_config(previous_config);

        let shown = crate::services::analytics::queued_events_for_test()
            .into_iter()
            .filter(|(name, _)| name == "tengu_trust_dialog_shown")
            .map(|(_, metadata)| metadata)
            .collect::<Vec<_>>();
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert_eq!(shown[0]["hasBashExecution"], true, "{shown:?}");
    }

    /// Renders the setup phase with no step to show. Returns whether `on_done`
    /// fired and what a non-safe settings env variable held afterwards.
    fn render_setup_with_settings_env(demo: bool) -> (bool, Option<String>) {
        use futures::StreamExt as _;
        use std::sync::atomic::AtomicBool;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = std::env::temp_dir().join(format!(
            "cometix-setup-env-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("settings.json"),
            r#"{"env":{"COMETIX_SETUP_ENV_PROBE":"applied"}}"#,
        )
        .unwrap();
        std::fs::write(root.join(".claude.json"), onboarded_json().to_string()).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _probe = EnvVarGuard::unset("COMETIX_SETUP_ENV_PROBE");
        // `.mcp.json` approvals walk up from the cwd; keep a host's out.
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let _cwd = CwdGuard::set(&project);
        // CLAUBBIT skips the trust dialog and the CLAUDE.md warning.
        let _claubbit = EnvVarGuard::set("CLAUBBIT", "1");
        let _demo = if demo {
            EnvVarGuard::set("IS_DEMO", "1")
        } else {
            EnvVarGuard::unset("IS_DEMO")
        };
        crate::utils::settings::settings_cache::reset_settings_cache();

        let done = Arc::new(AtomicBool::new(false));
        let done_in_callback = Arc::clone(&done);
        futures::executor::block_on(async move {
            show_setup_screens(
                Arc::new(SettingsWithErrors::default()),
                Arc::new(Vec::new()),
                false,
                move |_| done_in_callback.store(true, Ordering::SeqCst),
            )
            .mock_terminal_render_loop(MockTerminalConfig::default())
            .next()
            .await;
        });
        let applied = crate::utils::process_env::var("COMETIX_SETUP_ENV_PROBE");
        crate::utils::settings::settings_cache::reset_settings_cache();
        let _ = std::fs::remove_dir_all(root);
        (done.load(Ordering::SeqCst), applied)
    }

    /// CC `interactiveHelpers.tsx:252`: the full settings env, not just the
    /// safe allowlist, is applied by the time setup completes.
    #[test]
    fn setup_applies_the_full_settings_env_before_completing() {
        let (done, applied) = render_setup_with_settings_env(false);
        assert!(
            done,
            "setup with no step to show completes on the first frame"
        );
        assert_eq!(applied.as_deref(), Some("applied"));
    }

    /// CC `:154-161`: demo mode returns before every step, so the full env is
    /// never applied.
    #[test]
    fn demo_mode_completes_setup_without_applying_the_settings_env() {
        let (done, applied) = render_setup_with_settings_env(true);
        assert!(done);
        assert_eq!(applied, None);
    }
}
