//! Maps to: CC `interactiveHelpers.tsx` (single file).
//!
//! Owns `showSetupScreens` gate order, snapshot derivation, Trust /
//! ClaudeMdExternalIncludes persistence, and the setup-screen UI host
//! ([`SetupScreensHost`]) — matching official JSX in the same file.

use crate::commands::terminal_setup::terminal_setup::should_offer_terminal_setup_for;
use crate::components::claude_md_external_includes_dialog::{
    ClaudeMdExternalIncludesChoice, ClaudeMdExternalIncludesDialog,
};
use crate::components::trust_dialog::utils::{
    get_api_key_helper_sources_from_settings, get_aws_commands_sources_from_settings,
    get_bash_permission_sources_from_settings, get_dangerous_env_vars_sources_from_settings,
    get_gcp_commands_sources_from_settings, get_hooks_sources_from_settings,
    get_otel_headers_helper_sources_from_settings,
};
use crate::components::trust_dialog::{
    TrustDialog, TrustDialogAcceptResult, TrustDialogRiskSnapshot, has_any_bash_execution,
};
use crate::services::mcp::config::get_mcp_configs_by_scope_readonly;
use crate::services::mcp::types::ConfigScope;
use crate::tools::agent_tool::load_agents_dir::get_agent_definitions_with_overrides;
use crate::utils::auth::{
    GetAnthropicApiKeyOptions, get_anthropic_api_key_with_source,
    get_api_key_from_config_or_macos_keychain, get_auth_token_source, is_anthropic_auth_enabled,
    is_claude_ai_subscriber,
};
use crate::utils::auth_portable::normalize_api_key_for_config;
use crate::utils::claude_in_chrome::setup::should_enable_claude_in_chrome_from_readonly_runtime;
use crate::utils::claudemd::{ClaudeMdFile, discover_claude_md_files};
use crate::utils::claudemd::{
    ExternalClaudeMdInclude, discover_claude_md_files_force_include_external,
    get_external_claude_md_includes, should_show_claude_md_external_includes_warning,
};
use crate::utils::config::{
    CustomApiKeyStatus, GlobalConfig, get_custom_api_key_status, load_global_config,
};
use crate::utils::config::{
    check_has_trust_dialog_accepted, get_current_project_config,
    reset_trust_dialog_accepted_cache_for_testing, save_current_project_config,
};
use crate::utils::env as runtime_env;
use crate::utils::env_utils::is_running_on_homespace;
use crate::utils::ide::IDEExtensionInstallationStatus;
use crate::utils::ide::{is_jetbrains_ide, to_ide_display_name};
use crate::utils::process_env::JsTruthy;
use crate::utils::settings::SettingSource;
use crate::utils::settings::get_settings_for_source;
use crate::utils::status_notice_definitions::{MemoryFileInfo, StatusNoticeContext};
use std::path::Path;
#[cfg(test)]
use std::sync::atomic::Ordering;

use crate::components::claude_in_chrome_onboarding::ClaudeInChromeOnboarding;
use crate::components::mcp_server_approval_dialog::{
    MCPServerApprovalChoice, MCPServerApprovalDialog,
};
use crate::components::mcp_server_multiselect_dialog::{
    MCPServerMultiselectDialog, MCPServerMultiselectResult,
};
use crate::components::onboarding::Onboarding;
use crate::utils::settings::SettingsWithErrors;
use iocraft::prelude::*;
use std::sync::Arc;

/// Maps to CC `interactiveHelpers.tsx` `showSetupScreens` onboarding branch props.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetupScreensSnapshot {
    pub show_onboarding: bool,
    pub oauth_enabled: bool,
    pub api_key_needing_approval: Option<String>,
    pub offer_terminal_setup: bool,
    pub terminal_name: Option<String>,
    pub show_claude_in_chrome_onboarding: bool,
    pub claude_in_chrome_extension_installed: bool,
}

fn api_key_needing_onboarding_approval(
    global_config: &GlobalConfig,
    get_env: &impl Fn(&str) -> Option<String>,
) -> Option<String> {
    if is_running_on_homespace() {
        return None;
    }
    // CC Onboarding.tsx:132-138: only an empty value is absent, and the
    // suffix is taken from the value as set; auth matches the same
    // untrimmed bytes, so a trimmed suffix would never be found approved.
    let api_key = get_env("ANTHROPIC_API_KEY").truthy()?;
    let truncated = normalize_api_key_for_config(&api_key);
    (get_custom_api_key_status(global_config, &truncated) == CustomApiKeyStatus::New)
        .then_some(truncated)
}

pub fn setup_screens_snapshot_from_readonly_runtime(
    global_config: &GlobalConfig,
    get_env: &impl Fn(&str) -> Option<String>,
    args: impl IntoIterator<Item = String>,
    terminal_name: Option<String>,
    platform: runtime_env::Platform,
) -> SetupScreensSnapshot {
    // CC `:157` tests `process.env.IS_DEMO` for plain truthiness: any
    // non-empty value, `0` included.
    if get_env("IS_DEMO").truthy().is_some() {
        return SetupScreensSnapshot::default();
    }

    let configured_theme = global_config
        .theme
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let show_onboarding =
        configured_theme.is_none() || global_config.has_completed_onboarding != Some(true);
    let enable_claude_in_chrome =
        should_enable_claude_in_chrome_from_readonly_runtime(global_config, args, get_env);

    SetupScreensSnapshot {
        show_onboarding,
        oauth_enabled: is_anthropic_auth_enabled(),
        api_key_needing_approval: api_key_needing_onboarding_approval(global_config, get_env),
        offer_terminal_setup: should_offer_terminal_setup_for(terminal_name.as_deref(), platform),
        terminal_name,
        show_claude_in_chrome_onboarding: enable_claude_in_chrome
            && global_config.has_completed_claude_in_chrome_onboarding != Some(true),
        claude_in_chrome_extension_installed: false,
    }
}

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

#[cfg(test)]
thread_local! {
    static DEFAULT_SETUP_SNAPSHOT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_default_setup_snapshot_call_count() {
    DEFAULT_SETUP_SNAPSHOT_CALLS.with(|calls| calls.set(0));
}

#[cfg(test)]
pub(crate) fn default_setup_snapshot_call_count() -> usize {
    DEFAULT_SETUP_SNAPSHOT_CALLS.with(std::cell::Cell::get)
}

/// Startup-only runtime probe. Callers must materialize this before mounting
/// the retained TUI and pass the resulting snapshot as a launch input.
pub fn default_setup_screens_snapshot() -> SetupScreensSnapshot {
    #[cfg(test)]
    DEFAULT_SETUP_SNAPSHOT_CALLS.with(|calls| calls.set(calls.get() + 1));

    let detected = runtime_env::get();
    setup_screens_snapshot_from_readonly_runtime(
        &load_global_config(),
        &|key| crate::utils::process_env::var(key),
        std::env::args(),
        detected.terminal.clone(),
        detected.platform,
    )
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
    pub snapshot: SetupScreensSnapshot,
    /// Maps to: CC `interactiveHelpers.tsx:218` `getSettingsWithAllErrors()` /
    /// `mcpServerApproval.tsx:16-19` — the setup phase reads settings from the
    /// source (disk snapshot resolved before mount), never from the main
    /// AppStore. Contract B clause 4b: no pre-mount store reads.
    pub startup_settings: Arc<SettingsWithErrors>,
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
    snapshot: SetupScreensSnapshot,
    startup_settings: Arc<SettingsWithErrors>,
    on_done: impl FnMut(bool) + Send + Sync + 'static,
) -> AnyElement<'static> {
    element! {
        SetupScreensHost(
            snapshot: snapshot,
            startup_settings: startup_settings,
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
    let setup_screens_snapshot = props.snapshot.clone();
    let startup_settings = props.startup_settings.clone();

    // Gate visibility from props each render; dismissal is local state.
    // (Do not seed use_state from props — iocraft may first-mount with Default props.)
    let onboarding_dismissed = hooks.use_state(|| false);
    let mut chrome_dismissed = hooks.use_state(|| false);
    let mut trust_dismissed = hooks.use_state(|| false);
    let mut claude_md_dismissed = hooks.use_state(|| false);
    let trust_risk_snapshot = hooks.use_const(build_trust_dialog_risk_snapshot);
    // `None` until the CLAUDE.md step is reached; see below.
    let mut claude_md_external_includes = hooks.use_state(|| None::<Vec<ExternalClaudeMdInclude>>);
    // The Onboarding store's settings seed, built once (see the Onboarding
    // arm below).
    let onboarding_settings_seed = hooks.use_const({
        let startup_settings = startup_settings.clone();
        move || Arc::new(startup_settings.settings.clone())
    });

    // Maps to: CC `interactiveHelpers.tsx:218` + `mcpServerApproval.tsx:16-19`
    // — both derive the pending list from the settings snapshot read off disk.
    let pending_mcpjson_servers_state = hooks.use_state({
        let startup_settings = startup_settings.clone();
        move || crate::main::pending_mcpjson_approval_servers(&startup_settings.settings)
    });

    // Maps to: CC main.tsx `[STARTUP] Running showSetupScreens()...` once per mount.
    let mut setup_screens_started = hooks.use_state(|| false);
    let mut setup_screens_completed_logged = hooks.use_state(|| false);
    let mut config_env_applied = hooks.use_state(|| false);
    if !setup_screens_started.get() {
        setup_screens_started.set(true);
        crate::utils::debug::log_for_debugging("[STARTUP] Running showSetupScreens()...");
    }

    let show_onboarding = setup_screens_snapshot.show_onboarding && !onboarding_dismissed.get();
    let show_claude_in_chrome_onboarding =
        setup_screens_snapshot.show_claude_in_chrome_onboarding && !chrome_dismissed.get();
    let show_trust_dialog = should_show_trust_dialog() && !trust_dismissed.get();

    let pending_mcpjson_servers = { pending_mcpjson_servers_state.read().clone() };
    // CC `interactiveHelpers.tsx:223-237`: only once onboarding, the trust
    // dialog and the `.mcp.json` approvals are behind does setup ask
    // `shouldShowClaudeMdExternalIncludesWarning()`, which reads the external
    // `@include` targets (`getMemoryFiles(true)`). They come from repository
    // content, so they are not touched before the workspace is trusted. The
    // answer is taken once, as CC's memoized `getMemoryFiles` gives it.
    if !is_demo_mode()
        && !show_onboarding
        && !show_trust_dialog
        && pending_mcpjson_servers.is_empty()
        && claude_md_external_includes.read().is_none()
    {
        let includes = if should_show_claude_md_external_includes_gate() {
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
    // CC `:154-161`: demo mode returns before every step, the env application
    // at :252 included.
    let setup_gate = if is_demo_mode() {
        SetupScreenGate::Ready
    } else {
        resolve_setup_screen_gate(
            show_onboarding,
            show_trust_dialog,
            !pending_mcpjson_servers.is_empty(),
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
        && !is_demo_mode()
        && !should_skip_trust_dialog_for_env()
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
        && !is_demo_mode()
    {
        config_env_applied.set(true);
        // Settings may have changed on disk during the dialogs. `Main`'s
        // completion re-reads them right after this, so reset the cache
        // first. The env applied here and AppState.settings then come from
        // the same read, as in CC, where both read one cache.
        crate::utils::settings::settings_cache::reset_settings_cache();
        crate::utils::managed_env::apply_config_environment_variables();
    }

    let gate_element = match setup_gate {
        SetupScreenGate::Onboarding => {
            // Maps to: CC `interactiveHelpers.tsx:171-182` — onboarding is a
            // `showSetupDialog(…, { onChangeAppState })`, i.e. its own
            // `<AppStateProvider><KeybindingSetup>` (:127-128), which the theme
            // step's ThemePicker reads. The other setup dialogs read no
            // AppState yet and keep only the KeybindingSetup below (seam).
            let snapshot = setup_screens_snapshot.clone();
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
                crate::state::app_state::AppStateProvider(
                    initial_state: Some(seed),
                    on_change_app_state: Some(crate::state::on_change_app_state::default_on_change()),
                    children: crate::state::app_state::ProviderChildren::new(move || {
                        let snapshot = snapshot.clone();
                        let mut dismissed = onboarding_dismissed;
                        element! {
                            crate::keybindings::keybinding_provider_setup::KeybindingSetup(key: keybinding_key.clone()) {
                                Onboarding(
                                    on_done: move |_| {
                                        dismissed.set(true);
                                    },
                                    oauth_enabled: snapshot.oauth_enabled,
                                    api_key_needing_approval: snapshot.api_key_needing_approval.clone(),
                                    offer_terminal_setup: snapshot.offer_terminal_setup,
                                    terminal_name: snapshot.terminal_name.clone(),
                                )
                            }
                        }
                        .into_any()
                    }),
                )
            }
            .into_any()
        }
        SetupScreenGate::Trust => {
            let snapshot = trust_risk_snapshot.clone();
            element! {
                TrustDialog(
                    snapshot: snapshot,
                    on_done: move |result| {
                        apply_trust_dialog_accept(&result);
                        trust_dismissed.set(true);
                    },
                    on_reject: move |_| {
                        reject_trust_dialog_and_exit();
                    },
                )
            }
            .into_any()
        }
        SetupScreenGate::Mcpjson => {
            if pending_mcpjson_servers.len() == 1 {
                let server_name = pending_mcpjson_servers[0].clone();
                let mut pending_state = pending_mcpjson_servers_state;
                element! {
                    MCPServerApprovalDialog(
                        server_name: server_name.clone(),
                        on_choice: move |choice: MCPServerApprovalChoice| {
                            let service_choice = match choice {
                                MCPServerApprovalChoice::YesAll => crate::services::mcp_server_approval::McpjsonServerApprovalChoice::YesAll,
                                MCPServerApprovalChoice::Yes => crate::services::mcp_server_approval::McpjsonServerApprovalChoice::Yes,
                                MCPServerApprovalChoice::No => crate::services::mcp_server_approval::McpjsonServerApprovalChoice::No,
                            };
                            match crate::services::mcp_server_approval::apply_single_mcpjson_server_approval_choice_to_local_settings(&server_name, service_choice) {
                                Ok(_) => {
                                    // CC's approval dialogs mount their OWN
                                    // `<AppStateProvider>` (`mcpServerApproval.tsx:30/38`)
                                    // and `onDone` merely resolves the promise —
                                    // they never touch the main store. The
                                    // approved set reaches the session because
                                    // the REPL-mounted `useManageMCPConnections`
                                    // reads the configs after setup completes.
                                    // Cometix now does the same: the write above
                                    // lands in local settings, and
                                    // `use_manage_mcp_connections` picks it up at
                                    // mount (P5 G10). Writing the main store here
                                    // was the last pre-mount store write that
                                    // Contract B clause 4 requires to be silent.
                                    pending_state.set(Vec::new());
                                }
                                Err(error) => tracing::warn!(server = %server_name, error = %error, "failed to write MCP .mcp.json approval choice"),
                            }
                        },
                    )
                }
                .into_any()
            } else {
                let server_names = pending_mcpjson_servers.clone();
                let mut pending_state = pending_mcpjson_servers_state;
                element! {
                    MCPServerMultiselectDialog(
                        server_names: server_names.clone(),
                        on_submit: move |result: MCPServerMultiselectResult| {
                            match crate::services::mcp_server_approval::apply_multi_mcpjson_server_approval_result_to_local_settings(&result.approved_servers, &result.rejected_servers) {
                                Ok(_) => {
                                    // CC's approval dialogs mount their OWN
                                    // `<AppStateProvider>` (`mcpServerApproval.tsx:30/38`)
                                    // and `onDone` merely resolves the promise —
                                    // they never touch the main store. The
                                    // approved set reaches the session because
                                    // the REPL-mounted `useManageMCPConnections`
                                    // reads the configs after setup completes.
                                    // Cometix now does the same: the write above
                                    // lands in local settings, and
                                    // `use_manage_mcp_connections` picks it up at
                                    // mount (P5 G10). Writing the main store here
                                    // was the last pre-mount store write that
                                    // Contract B clause 4 requires to be silent.
                                    pending_state.set(Vec::new());
                                }
                                Err(error) => tracing::warn!(servers = ?server_names, error = %error, "failed to write MCP .mcp.json approval result"),
                            }
                        },
                    )
                }
                .into_any()
            }
        }
        SetupScreenGate::ClaudeMdExternalIncludes => {
            let includes = claude_md_external_includes
                .read()
                .clone()
                .unwrap_or_default();
            element! {
                ClaudeMdExternalIncludesDialog(
                    is_standalone_dialog: true,
                    external_includes: includes,
                    on_done: move |choice| {
                        apply_claude_md_external_includes_choice(choice);
                        claude_md_dismissed.set(true);
                    },
                )
            }
            .into_any()
        }
        SetupScreenGate::ClaudeInChrome => {
            let snapshot = setup_screens_snapshot.clone();
            element! {
                ClaudeInChromeOnboarding(
                    is_extension_installed: snapshot.claude_in_chrome_extension_installed,
                    on_done: move |_| {
                        chrome_dismissed.set(true);
                    },
                )
            }
            .into_any()
        }
        SetupScreenGate::Ready => {
            if !setup_screens_completed_logged.get() {
                setup_screens_completed_logged.set(true);
                crate::utils::debug::log_for_debugging("[STARTUP] showSetupScreens() completed");
                (props.on_done)(setup_screens_snapshot.show_onboarding);
            }
            element! { Fragment }.into_any()
        }
    };
    // Onboarding already carries its showSetupDialog wrappers.
    if matches!(
        setup_gate,
        SetupScreenGate::Ready | SetupScreenGate::Onboarding
    ) {
        return gate_element;
    }
    // Maps to: CC `interactiveHelpers.tsx:121-131` `showSetupDialog` — every
    // setup dialog renders inside its own `<KeybindingSetup>`. Keyed by gate,
    // so each dialog gets a fresh one, as each CC `showDialog` render does.
    element! {
        crate::keybindings::keybinding_provider_setup::KeybindingSetup(key: format!("{setup_gate:?}")) {
            #(Some(gate_element))
        }
    }
    .into_any()
}

#[cfg(test)]
mod setup_screens_snapshot_tests {
    use super::*;
    use crate::utils::config::CustomApiKeyResponses;
    use crate::utils::test_env::{EnvVarGuard, HOME_VAR, TEST_ENV_LOCK};
    use std::fs;
    use std::path::Path;

    #[test]
    fn api_key_needing_approval_keeps_the_key_as_set() {
        // CC Onboarding.tsx:132-138: `normalizeApiKeyForConfig` of the raw
        // value, as auth later matches it; only an empty value is absent.
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _homespace = EnvVarGuard::unset("COO_RUNNING_ON_HOMESPACE");
        let config = GlobalConfig::default();
        let with_key = |value: &'static str| {
            move |key: &str| (key == "ANTHROPIC_API_KEY").then(|| value.to_string())
        };
        assert_eq!(
            api_key_needing_onboarding_approval(&config, &with_key("sk-ant-test-key\r")),
            Some(normalize_api_key_for_config("sk-ant-test-key\r"))
        );
        assert_eq!(
            api_key_needing_onboarding_approval(&config, &with_key("")),
            None
        );
    }

    #[test]
    fn setup_screens_snapshot_matches_official_onboarding_gate_and_api_key_step() {
        let mut config = GlobalConfig::default();
        let snapshot = setup_screens_snapshot_from_readonly_runtime(
            &config,
            &|_| None,
            Vec::<String>::new(),
            Some("vscode".to_string()),
            runtime_env::Platform::MacOS,
        );
        assert!(snapshot.show_onboarding);
        assert!(snapshot.oauth_enabled);
        assert!(snapshot.offer_terminal_setup);

        config.theme = Some("dark".to_string());
        config.has_completed_onboarding = Some(true);
        let completed = setup_screens_snapshot_from_readonly_runtime(
            &config,
            &|_| None,
            Vec::<String>::new(),
            Some("kitty".to_string()),
            runtime_env::Platform::MacOS,
        );
        assert!(!completed.show_onboarding);
        assert!(!completed.offer_terminal_setup);

        let with_new_key = setup_screens_snapshot_from_readonly_runtime(
            &config,
            &|key| {
                (key == "ANTHROPIC_API_KEY")
                    .then(|| "sk-ant-abcdefghijklmnopqrstuvwxyz".to_string())
            },
            Vec::<String>::new(),
            None,
            runtime_env::Platform::Linux,
        );
        assert_eq!(
            with_new_key.api_key_needing_approval.as_deref(),
            Some("ghijklmnopqrstuvwxyz")
        );

        config.custom_api_key_responses = Some(CustomApiKeyResponses {
            approved: Some(vec!["ghijklmnopqrstuvwxyz".to_string()]),
            rejected: None,
        });
        let approved_key = setup_screens_snapshot_from_readonly_runtime(
            &config,
            &|key| {
                (key == "ANTHROPIC_API_KEY")
                    .then(|| "sk-ant-abcdefghijklmnopqrstuvwxyz".to_string())
            },
            Vec::<String>::new(),
            None,
            runtime_env::Platform::Linux,
        );
        assert!(approved_key.api_key_needing_approval.is_none());

        let demo = setup_screens_snapshot_from_readonly_runtime(
            &GlobalConfig::default(),
            &|key| (key == "IS_DEMO").then(|| "1".to_string()),
            Vec::<String>::new(),
            None,
            runtime_env::Platform::Linux,
        );
        assert!(!demo.show_onboarding);
    }

    #[test]
    fn setup_screens_snapshot_matches_official_claude_in_chrome_gate() {
        let mut config = GlobalConfig::default();
        config.theme = Some("dark".to_string());
        config.has_completed_onboarding = Some(true);

        let by_flag = setup_screens_snapshot_from_readonly_runtime(
            &config,
            &|_| None,
            vec!["cometix".to_string(), "--chrome".to_string()],
            None,
            runtime_env::Platform::Linux,
        );
        assert!(by_flag.show_claude_in_chrome_onboarding);

        let by_no_flag = setup_screens_snapshot_from_readonly_runtime(
            &config,
            &|_| None,
            vec!["cometix".to_string(), "--no-chrome".to_string()],
            None,
            runtime_env::Platform::Linux,
        );
        assert!(!by_no_flag.show_claude_in_chrome_onboarding);

        let by_env = setup_screens_snapshot_from_readonly_runtime(
            &config,
            &|key| (key == "CLAUDE_CODE_ENABLE_CFC").then(|| "true".to_string()),
            Vec::<String>::new(),
            None,
            runtime_env::Platform::Linux,
        );
        assert!(by_env.show_claude_in_chrome_onboarding);

        config.claude_in_chrome_default_enabled = Some(true);
        let env_falsy_wins = setup_screens_snapshot_from_readonly_runtime(
            &config,
            &|key| (key == "CLAUDE_CODE_ENABLE_CFC").then(|| "false".to_string()),
            Vec::<String>::new(),
            None,
            runtime_env::Platform::Linux,
        );
        assert!(!env_falsy_wins.show_claude_in_chrome_onboarding);

        let by_config = setup_screens_snapshot_from_readonly_runtime(
            &config,
            &|_| None,
            Vec::<String>::new(),
            None,
            runtime_env::Platform::Linux,
        );
        assert!(by_config.show_claude_in_chrome_onboarding);

        config.has_completed_claude_in_chrome_onboarding = Some(true);
        let completed = setup_screens_snapshot_from_readonly_runtime(
            &config,
            &|_| None,
            vec!["cometix".to_string(), "--chrome".to_string()],
            None,
            runtime_env::Platform::Linux,
        );
        assert!(!completed.show_claude_in_chrome_onboarding);
    }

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
            approved: Some(vec![normalize_api_key_for_config("sk-ant-test")]),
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

/// Maps to: CC `interactiveHelpers.tsx:154-161`, the demo-mode return of
/// `showSetupScreens`. `process.env.IS_DEMO` is tested for plain
/// truthiness, not `isEnvTruthy`: any non-empty value counts.
pub fn is_demo_mode() -> bool {
    crate::utils::process_env::var("IS_DEMO").truthy().is_some()
}

/// Maps to: CC `interactiveHelpers.tsx:191` `if (!isEnvTruthy(process.env.CLAUBBIT))`.
/// Demo mode returned earlier (`:155-160`, [`is_demo_mode`]), so it is not
/// tested here.
pub fn should_skip_trust_dialog_for_env() -> bool {
    crate::utils::env_utils::is_env_truthy(crate::utils::process_env::var("CLAUBBIT").as_deref())
}

/// Whether TrustDialog must still be shown (CC fast-path when already accepted).
pub fn should_show_trust_dialog() -> bool {
    if should_skip_trust_dialog_for_env() {
        return false;
    }
    !check_has_trust_dialog_accepted()
}

/// Maps to: CC showSetupScreens ClaudeMdExternalIncludes gate predicate.
/// Skipped under CLAUBBIT, inside the same trust block as official.
pub fn should_show_claude_md_external_includes_gate() -> bool {
    if should_skip_trust_dialog_for_env() {
        return false;
    }
    should_show_claude_md_external_includes_warning()
}

/// The external `@include` targets, as CC's
/// `getExternalClaudeMdIncludes(await getMemoryFiles(true))` gives them to the
/// setup dialog (`interactiveHelpers.tsx:226`) and `/config`'s ExternalIncludes
/// row (`Config.tsx:303-304`), from the same memoized discovery.
pub fn load_claude_md_external_includes() -> Vec<ExternalClaudeMdInclude> {
    get_external_claude_md_includes(&discover_claude_md_files_force_include_external())
}

/// Build the risk snapshot TrustDialog renders (settings + project MCP).
pub fn build_trust_dialog_risk_snapshot() -> TrustDialogRiskSnapshot {
    // CC `TrustDialog.tsx:193` shows `getFsImplementation().cwd()`.
    let cwd = std::env::current_dir().unwrap_or_else(|_| Path::new(".").to_path_buf());
    let cwd_display = cwd.display().to_string();
    // CC `:98`/`:127`: `homedir() === getCwd()`, string equality.
    // DEVIATION(SECURITY): home-dir trust stays in memory only, while any
    // other accept is saved and then covers every directory below it through
    // the trust parent walk. With a symlinked home or `HOME=/home/u/`, CC's
    // string test misses the home directory and saves trust for all of it.
    // Both sides are compared as on-disk realpaths instead (`fs/promises`
    // `realpath`: links resolved and the volume's own spelling, so a case
    // variant, a short name or a mapped drive meets its long form; no Windows
    // `\\?\`, no trailing separator), which can only find the home directory
    // where CC does not. Listed under PORTING Honest seams.
    let resolve = |path: std::path::PathBuf| {
        crate::utils::fs_operations::native::realpath(&path).unwrap_or(path)
    };
    let is_home_dir =
        resolve(crate::utils::node_os::homedir()) == resolve(crate::utils::cwd::get_cwd());

    let project_settings = get_settings_for_source(SettingSource::Project);
    let local_settings = get_settings_for_source(SettingSource::Local);

    let hooks = get_hooks_sources_from_settings(project_settings.as_ref(), local_settings.as_ref());
    let bash = get_bash_permission_sources_from_settings(
        project_settings.as_ref(),
        local_settings.as_ref(),
    );
    let api_key = get_api_key_helper_sources_from_settings(
        project_settings.as_ref(),
        local_settings.as_ref(),
    );
    let aws =
        get_aws_commands_sources_from_settings(project_settings.as_ref(), local_settings.as_ref());
    let gcp =
        get_gcp_commands_sources_from_settings(project_settings.as_ref(), local_settings.as_ref());
    let otel = get_otel_headers_helper_sources_from_settings(
        project_settings.as_ref(),
        local_settings.as_ref(),
    );
    let dangerous = get_dangerous_env_vars_sources_from_settings(
        project_settings.as_ref(),
        local_settings.as_ref(),
    );

    let global_config = load_global_config();
    let project_config = get_current_project_config();
    let project_servers =
        get_mcp_configs_by_scope_readonly(ConfigScope::Project, &global_config, &project_config);
    let has_mcp_servers = !project_servers.servers.is_empty();

    let has_bash = has_any_bash_execution(&bash, &[]);

    TrustDialogRiskSnapshot {
        cwd: cwd_display,
        is_home_dir,
        has_trust_dialog_accepted: check_has_trust_dialog_accepted(),
        has_mcp_servers,
        has_hooks: !hooks.is_empty(),
        has_bash_execution: has_bash,
        has_slash_command_bash: false,
        has_skills_bash: false,
        has_api_key_helper: !api_key.is_empty(),
        has_aws_commands: !aws.is_empty(),
        has_gcp_commands: !gcp.is_empty(),
        has_otel_headers_helper: !otel.is_empty(),
        has_dangerous_env_vars: !dangerous.is_empty(),
    }
}

/// Apply TrustDialog accept — maps to CC `onChange('enable_all')` side effects.
pub fn apply_trust_dialog_accept(result: &TrustDialogAcceptResult) {
    if result.would_set_session_trust_accepted {
        crate::bootstrap::state::set_session_trust_accepted(true);
    }
    if result.would_persist_project_trust {
        let _ = save_current_project_config(|project| {
            project.has_trust_dialog_accepted = Some(true);
        });
    }
    // Allow check_has_trust_dialog_accepted to re-latch after mid-session accept.
    reset_trust_dialog_accepted_cache_for_testing();
    let _ = check_has_trust_dialog_accepted();
}

/// Maps to: CC `ClaudeMdExternalIncludesDialog` `handleSelection` config writes.
pub fn apply_claude_md_external_includes_choice(choice: ClaudeMdExternalIncludesChoice) {
    let approved = matches!(choice, ClaudeMdExternalIncludesChoice::Yes);
    let _ = save_current_project_config(|project| {
        project.has_claude_md_external_includes_approved = Some(approved);
        project.has_claude_md_external_includes_warning_shown = Some(true);
    });
}

/// Maps to: CC `gracefulShutdownSync(1)` on TrustDialog reject.
pub fn reject_trust_dialog_and_exit() -> ! {
    crate::utils::cleanup_registry::exit_process(1)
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

    #[test]
    fn apply_trust_dialog_accept_sets_session_trust_for_home_dir() {
        crate::bootstrap::state::set_session_trust_accepted(false);
        reset_trust_dialog_accepted_cache_for_testing();
        apply_trust_dialog_accept(&TrustDialogAcceptResult {
            is_home_dir: true,
            would_set_session_trust_accepted: true,
            would_persist_project_trust: false,
            risk_snapshot: TrustDialogRiskSnapshot::default(),
        });
        assert!(crate::bootstrap::state::get_session_trust_accepted());
        assert!(check_has_trust_dialog_accepted());
        crate::bootstrap::state::set_session_trust_accepted(false);
        reset_trust_dialog_accepted_cache_for_testing();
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
            serde_json::json!({"projects": {key: {"hasTrustDialogAccepted": true}}}).to_string(),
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
                SetupScreensSnapshot::default(),
                Arc::new(SettingsWithErrors::default()),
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

    /// DEVIATION(SECURITY) on CC `TrustDialog.tsx:98/127`
    /// (`homedir() === getCwd()`): a home directory spelled through a link or
    /// with a trailing slash is still the home directory, so its trust stays
    /// in memory instead of being saved for everything below it.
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
            assert!(build_trust_dialog_risk_snapshot().is_home_dir, "{home}");
        }
        let _home = EnvVarGuard::set("HOME", root.join("elsewhere"));
        assert!(!build_trust_dialog_risk_snapshot().is_home_dir);
        let _ = std::fs::remove_dir_all(&root);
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
                SetupScreensSnapshot::default(),
                Arc::new(SettingsWithErrors::default()),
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
