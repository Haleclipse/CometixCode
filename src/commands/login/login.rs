//! Maps to CC `commands/login/login.tsx`.

use crate::commands::Command;
use crate::components::configurable_shortcut_hint::ConfigurableShortcutHint;
use crate::components::console_oauth_flow::ConsoleOAuthFlow;
use crate::components::design_system::dialog::Dialog;
use crate::hooks::use_exit_on_ctrl_cd_with_keybindings::ExitState;
use crate::tool::ToolUseContext;
use crate::utils::process_user_input::ProcessUserInputBaseResult;
use crate::utils::process_user_input::process_slash_command::{
    LocalCommandUi, SlashCommandAction, SlashCommandInvocation,
};
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::sync::Arc;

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
    /// the login flow and the work after it run in.
    pub async_context: crate::utils::process_runtime::AsyncContextSnapshot,
    /// CC `context.getAppState` / `setAppState`.
    pub app_store: Option<crate::state::store::AppStore>,
    /// CC `context.onChangeAPIKey`.
    pub on_change_api_key: Handler<()>,
    /// CC `context.setMessages(stripSignatureBlocks)`.
    pub strip_signature_blocks: Handler<()>,
    /// CC `onDone`; `login.tsx:77` reports with the default display.
    pub on_done: HandlerMut<'a, crate::types::command::LocalCommandUiDone>,
}

/// Maps to: CC `commands/login/login.tsx:38-75`, `call`'s work after a
/// login: the cost reset, the refreshes and the permission killswitch
/// checks again for the new account's organization, and `authVersion`, which
/// the hooks that fetch auth-dependent data (MCP servers) watch. The checks
/// run detached on the process runtime, as CC leaves their promises running,
/// in `async_context`.
fn refresh_after_login(
    app_store: Option<&crate::state::store::AppStore>,
    async_context: &crate::utils::process_runtime::AsyncContextSnapshot,
) {
    use crate::utils::permissions::bypass_permissions_killswitch as killswitch;
    // Post-login refresh logic. Keep in sync with onboarding in
    // src/interactiveHelpers.tsx
    // Reset cost state when switching accounts
    crate::bootstrap::state::reset_cost_state();
    // CC refreshes the remotely managed settings and the policy limits (both
    // non-blocking), clears the user data cache before GrowthBook's refresh,
    // refreshes GrowthBook, and clears and re-enrolls the trusted device for
    // Remote Control. Not here: services/remoteManagedSettings,
    // utils/user.ts and bridge/trustedDevice.ts are unported; the port's
    // policy limits keep the session cache they loaded, with no refresh to
    // clear it and fetch the new organization's (CC clears the cache and its
    // file and fetches again); the port's GrowthBook has no client to reset
    // and re-initialize (`reset_growth_book` only clears the environment
    // overrides' parse, which a login does not change).
    // Reset killswitch gate checks and re-run with new org
    killswitch::reset_bypass_permissions_check();
    let Some(app_store) = app_store else {
        return;
    };
    let app_state = app_store.get();
    let tool_permission_context = Arc::clone(&app_state.tool_permission_context);
    let runtime = crate::utils::process_runtime::runtime_handle_for_detached_work();
    if let Some(runtime) = &runtime {
        let app_store = app_store.clone();
        let tool_permission_context = Arc::clone(&tool_permission_context);
        runtime.spawn(async_context.clone().scope(async move {
            killswitch::check_and_disable_bypass_permissions_if_needed(
                &tool_permission_context,
                &app_store,
            )
            .await;
        }));
    }
    if crate::utils::permissions::permission_setup::is_transcript_classifier_feature_enabled() {
        killswitch::reset_auto_mode_gate_check();
        if let Some(runtime) = &runtime {
            let app_store = app_store.clone();
            let fast_mode = app_state.fast_mode;
            runtime.spawn(async_context.clone().scope(async move {
                killswitch::check_and_disable_auto_mode_if_needed(
                    &tool_permission_context,
                    &app_store,
                    Some(fast_mode),
                )
                .await;
            }));
        }
    }
    // Increment authVersion to trigger re-fetching of auth-dependent data in
    // hooks (e.g., MCP servers)
    app_store.replace_with(|app| app.auth_version += 1);
}

/// Maps to: CC `commands/login/login.tsx:83-113` `Login`, as `call`
/// (`:27-81`) mounts it, with `call`'s onDone: the API key check again,
/// the signatures stripped, after a login [`refresh_after_login`], then
/// `'Login successful'` or `'Login interrupted'` (`:77`).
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
        (props.on_change_api_key)(());
        // Signature-bearing blocks (thinking, connector_text) are bound to the
        // API key — strip them so the new key doesn't reject stale signatures.
        (props.strip_signature_blocks)(());
        if success {
            refresh_after_login(props.app_store.as_ref(), &props.async_context);
        }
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
    // CC :94-105. Dialog renders the guide inside `<Text dimColor italic>`
    // (`Dialog.tsx:87`), which the plain exit text inherits.
    let inactive = theme.inactive;
    let render_input_guide = move |exit_state: ExitState| {
        if exit_state.pending {
            element! {
                Text(content: format!("Press {} again to exit", exit_state.key_name.unwrap_or("")), color: inactive, italic: true)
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
                host_takes_cancel: true,
                async_context: Some(props.async_context.clone()),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{IsolatedProjectSettings, TEST_ENV_LOCK};

    /// CC `login.tsx:56-62`: the bypass killswitch check, which runs once a
    /// session, is reset and runs again for the new account's organization.
    /// The session's check already ran here; with the gate set, only the
    /// login's check disables bypass mode.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_login_runs_the_bypass_killswitch_check_again() {
        use crate::utils::permissions::bypass_permissions_killswitch as killswitch;
        use crate::utils::test_env::EnvVarGuard;
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _settings = IsolatedProjectSettings::pin();
        let _telemetry = EnvVarGuard::unset("DISABLE_TELEMETRY");
        let _traffic = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC");
        let _node = EnvVarGuard::unset("NODE_ENV");
        let _override = EnvVarGuard::unset("CLAUDE_INTERNAL_FC_OVERRIDES");
        crate::services::analytics::growthbook::reset_growth_book();
        crate::utils::process_runtime::initialize_test_process_runtime();
        let mut config = crate::utils::config::GlobalConfig::default();
        config.cached_statsig_gates = Some(std::collections::HashMap::from([(
            "tengu_disable_bypass_permissions_mode".into(),
            true,
        )]));
        crate::utils::config::set_test_global_config(Some(config.clone()));
        // The test config is thread-local; the detached check runs on the
        // test process runtime's one worker thread, so set it there too.
        let process_runtime = crate::utils::process_runtime::process_runtime_handle().unwrap();
        process_runtime
            .spawn(async move { crate::utils::config::set_test_global_config(Some(config)) })
            .await
            .unwrap();
        let mut state = crate::state::app_state_store::AppState::default();
        state.tool_permission_context = Arc::new(crate::tool::ToolPermissionContext {
            is_bypass_permissions_mode_available: true,
            ..Default::default()
        });
        let app_store = crate::state::store::AppStore::new(state, None);
        killswitch::reset_bypass_permissions_check();
        killswitch::check_and_disable_bypass_permissions_if_needed(
            &crate::tool::ToolPermissionContext::default(),
            &app_store,
        )
        .await;
        let bypass_available = || {
            app_store
                .get()
                .tool_permission_context
                .is_bypass_permissions_mode_available
        };
        assert!(bypass_available());

        refresh_after_login(
            Some(&app_store),
            &crate::utils::process_runtime::AsyncContextSnapshot::default(),
        );
        // The check runs detached on the process runtime and leaves no other
        // trace than the store it writes.
        while bypass_available() {
            tokio::task::yield_now().await;
        }
        assert_eq!(app_store.get().auth_version, 1);
        killswitch::reset_bypass_permissions_check();
        crate::utils::config::set_test_global_config(None);
        process_runtime
            .spawn(async { crate::utils::config::set_test_global_config(None) })
            .await
            .unwrap();
    }
}
