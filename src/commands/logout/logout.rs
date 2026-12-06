//! Maps to CC `commands/logout/logout.tsx`.

use crate::commands::Command;
use crate::components::design_system::dialog::Dialog;
use crate::tool::ToolUseContext;
use crate::utils::process_user_input::ProcessUserInputBaseResult;
use crate::utils::process_user_input::process_slash_command::{
    LocalCommandUi, SlashCommandAction, SlashCommandInvocation,
};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// Source-shaped local JSX dispatch. The actual cache/credential operation is
/// completed by the REPL-owned panel callback so its transcript and authVersion
/// update stay in one UI turn.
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
            command: LocalCommandUi::Logout {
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

/// Maps to CC `commands/logout/logout.tsx:20-52` `performLogout`:
/// - telemetry flushed before the credentials go, so no organization data
///   leaks (`flushTelemetry`; telemetry is not ported, MODULE_MAP n-a);
/// - the API key removed;
/// - all secure storage wiped, the result not read;
/// - the auth-related caches cleared;
/// - the config's OAuth account dropped, and with `clear_onboarding` the
///   onboarding state reset (completed, the subscription notice count and
///   availability, the approved custom API keys).
///
/// Deviation, as in the outlets it calls: the two credential refusals (the
/// L2 OAuth gate, Claude Code's read-only stores) are returned, so a closed
/// outlet never passes for a logout that ran, and both come before anything
/// changes: the read-only refusal is checked first, as the API key's removal
/// from the config, which that switch does not cover, would otherwise run
/// before the store's delete refuses; the API key's removal then meets the
/// gate before its first write.
pub async fn perform_logout(clear_onboarding: bool) -> anyhow::Result<()> {
    crate::constants::oauth::refuse_write_to_claude_code_credential_stores(
        crate::constants::oauth::USE_CLAUDE_CODE_CREDENTIAL_STORES,
    )?;
    crate::utils::auth::remove_api_key().await?;

    // Wipe all secure storage data on logout
    let deleted = {
        let _section = crate::utils::secure_storage::enter_store_section();
        crate::utils::secure_storage::get_secure_storage().delete()
    };
    if let Err(error) = deleted
        && crate::utils::auth::is_credential_store_refusal(&error)
    {
        return Err(error);
    }

    clear_auth_related_caches().await;
    crate::utils::config::save_global_config(|updated| {
        logged_out_config(updated, clear_onboarding);
    })?;
    Ok(())
}

/// The `saveGlobalConfig` updater of `performLogout` (`:36-51`).
fn logged_out_config(updated: &mut crate::utils::config::GlobalConfig, clear_onboarding: bool) {
    if clear_onboarding {
        updated.has_completed_onboarding = Some(false);
        updated.subscription_notice_count = Some(0);
        updated.has_available_subscription = Some(false);
        if let Some(responses) = updated.custom_api_key_responses.as_mut()
            && responses.approved.is_some()
        {
            responses.approved = Some(Vec::new());
        }
    }
    updated.oauth_account = None;
}

/// Maps to CC `commands/logout/logout.tsx:54-75` `clearAuthRelatedCaches`:
/// anything memoized that must be invalidated when the user, session or auth
/// changes. The port clears what it has:
/// - the betas and the tool-schema caches.
///
/// No counterpart, each with its owner: the `getClaudeAIOAuthTokens` memo
/// (the port reads every time); the trusted-device token cache
/// (`bridge/trustedDevice.ts`, MODULE_MAP n-a, which the bridge series
/// brings into scope); `resetUserCache`
/// (`utils/user.ts`, unported); the GrowthBook refresh (analytics are not
/// implemented); the Grove notice and settings caches (`services/api/grove.ts`,
/// unported); the remote managed settings cache (`services/remoteManagedSettings`,
/// unported); the policy limits cache (`services/policy_limits` reads CC's
/// cache file only, without CC's clear).
pub async fn clear_auth_related_caches() {
    crate::utils::betas::clear_betas_caches();
    crate::utils::tool_schema_cache::clear_tool_schema_cache();
}

#[derive(Default, Props)]
pub struct LogoutCommandProps<'a> {
    /// The stores of the turn that opened this UI, which CC's awaited `call`
    /// runs in (PORTING.md A5).
    pub async_context: crate::utils::process_runtime::AsyncContextSnapshot,
    pub on_done: HandlerMut<'a, crate::types::command::LocalCommandUiDone>,
    /// A `performLogout` throw rejects CC's `call`; the local-jsx `.catch`
    /// logs it and resolves with no rows (`processSlashCommand.tsx:843-855`).
    pub on_error: HandlerMut<'a, ()>,
}

/// The times [`schedule_logout_shutdown`] ran, for tests that a refused
/// logout schedules no exit.
#[cfg(test)]
static SCHEDULED_SHUTDOWNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Maps to: CC `commands/logout/logout.tsx:83-85`:
/// `setTimeout(() => gracefulShutdownSync(0, 'logout'), 200)`, which fires
/// whether or not the UI is still up; in the stores it was set in (A5).
fn schedule_logout_shutdown() {
    #[cfg(test)]
    SCHEDULED_SHUTDOWNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let Some(runtime) = crate::utils::process_runtime::runtime_handle_for_detached_work() else {
        return;
    };
    runtime.spawn(
        crate::utils::process_runtime::AsyncContextSnapshot::capture().scope(async {
            futures_timer::Delay::new(std::time::Duration::from_millis(200)).await;
            crate::utils::graceful_shutdown::graceful_shutdown(0, "logout");
        }),
    );
}

/// Maps to CC `commands/logout/logout.tsx:77-89` `call`, which awaits
/// `performLogout` before it returns its node. CC never calls onDone: it
/// renders the success text and exits the process 200 ms later
/// ([`schedule_logout_shutdown`]); so does the panel. Cometix-specific
/// deviation: a credential refusal (the closed OAuth side-effect gate,
/// Claude Code's read-only stores), where CC's `call` rejects, is reported as
/// a system result, with no exit. The logout runs
/// as CC's async `call` does, off the render, on the process runtime in the
/// opening turn's stores; the dialog never waits for a key. A logout that
/// ends without an outcome (a panic, no process runtime) is CC's rejected
/// `call`: `on_error`.
#[component]
pub fn LogoutCommand<'a>(
    props: &mut LogoutCommandProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let mut result = hooks.use_state(|| Option::<String>::None);
    let mut failed = hooks.use_state(|| false);
    let mut logged_out = hooks.use_state(|| false);
    let async_context = props.async_context.clone();
    let outcome = hooks.use_const(move || {
        let (sender, receiver) = async_channel::bounded(1);
        if let Some(runtime) = crate::utils::process_runtime::runtime_handle_for_detached_work() {
            runtime.spawn(async_context.scope(async move {
                let outcome = perform_logout(true).await.map_err(|error| {
                    (
                        crate::utils::auth::is_credential_store_refusal(&error),
                        error.to_string(),
                    )
                });
                if outcome.is_ok() {
                    schedule_logout_shutdown();
                }
                let _ = sender.send(outcome).await;
            }));
        }
        std::sync::Arc::new(receiver)
    });
    hooks.use_future(async move {
        let Ok(outcome) = outcome.recv().await else {
            failed.set(true);
            return;
        };
        match outcome {
            // CC returns this node and never calls onDone: the command's turn
            // stays open, nothing is recorded, the queue stays held, until the
            // exit 200 ms later.
            Ok(()) => logged_out.set(true),
            Err((true, message)) => result.set(Some(format!("Logout unavailable: {message}"))),
            Err((false, message)) => {
                crate::utils::log::log_error(crate::utils::log::LogError::new(message));
                failed.set(true);
            }
        }
    });
    if failed.get() {
        failed.set(false);
        (props.on_error)(());
    }
    let output = result.read().clone();
    if let Some(output) = output {
        result.set(None);
        (props.on_done)(crate::types::command::LocalCommandUiDone {
            result: Some(output),
            display: Some(crate::types::command::CommandResultDisplay::System),
            ..Default::default()
        });
    }
    if logged_out.get() {
        return element! {
            Text(content: "Successfully logged out from your Anthropic account.".to_string(), wrap: TextWrap::Wrap)
        }
        .into_any();
    }
    element! {
        Dialog(
            title: "Logout".to_string(),
            color: Some(theme.permission),
        ) {
            Text(content: "Signing out from your Anthropic account…".to_string(), wrap: TextWrap::Wrap)
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    /// With the OAuth gate closed the API key's removal refuses first, so
    /// nothing changes: the config keeps its account and onboarding state.
    #[test]
    fn perform_logout_stays_closed_before_any_credential_mutation() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let dir = std::env::temp_dir().join(format!("cometix-logout-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &dir);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        crate::utils::config::save_global_config(|config| {
            config.has_completed_onboarding = Some(true);
            config.oauth_account = Some(crate::utils::config::AccountInfo {
                account_uuid: Some("account".to_string()),
                ..Default::default()
            });
        })
        .unwrap();
        let path = crate::utils::env::get_global_claude_file();
        let before = std::fs::read(&path).unwrap();

        let error = block_on(perform_logout(true)).expect_err("logout gate must be closed");
        assert!(error.is::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The store's delete waits for a write of the store under way
    /// (PORTING.md A7), so that write cannot put back what the logout wiped.
    #[test]
    fn the_logouts_delete_waits_for_another_write_of_the_store() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        crate::utils::process_runtime::initialize_test_process_runtime();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let credentials = server
            .config_home()
            .join(crate::utils::secure_storage::plain_text_storage::get_storage_file_name());
        std::fs::write(
            &credentials,
            serde_json::json!({"claudeAiOauth": {"accessToken": "stored-access"}}).to_string(),
        )
        .unwrap();
        let held = crate::utils::secure_storage::write_while_store_section_held(1, || {
            block_on(perform_logout(false)).unwrap();
        });
        assert_eq!(held.sections, 1);
        assert!(!credentials.exists());
    }

    /// Mounts the panel and runs its render loop until `on_done` or
    /// `on_error` is called; returns the done result, `None` for an error.
    async fn run_panel() -> Option<String> {
        use futures::{FutureExt, StreamExt};
        let (sender, outcomes) = async_channel::unbounded::<Option<String>>();
        let on_error = sender.clone();
        let mut app = element! {
            ContextProvider(value: Context::owned(crate::utils::theme::DARK)) {
                LogoutCommand(
                    on_done: move |done: crate::types::command::LocalCommandUiDone| {
                        let _ = sender.try_send(Some(done.result.unwrap_or_default()));
                    },
                    on_error: move |_| {
                        let _ = on_error.try_send(None);
                    },
                )
            }
        };
        let mut frames = Box::pin(app.mock_terminal_render_loop(
            MockTerminalConfig::with_events(futures::stream::pending()).with_size(80, 10),
        ));
        loop {
            futures::select! {
                outcome = outcomes.recv().fuse() => return outcome.unwrap(),
                frame = frames.next().fuse() => {
                    frame.expect("the panel ended");
                }
            }
        }
    }

    /// The panel runs the logout on the process runtime and reports its
    /// outcome; with the OAuth gate closed, the refusal as a result, with no
    /// exit scheduled. A logout that went through would schedule the exit,
    /// which is intercepted here.
    #[tokio::test]
    async fn the_panel_reports_the_logouts_outcome() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        crate::utils::process_runtime::initialize_test_process_runtime();
        crate::utils::graceful_shutdown::intercept_graceful_shutdown_for_test();
        let result = run_panel()
            .await
            .expect("a refusal is a result, not an error");
        assert!(result.starts_with("Logout unavailable: "), "{result}");
        // The schedule is counted before the outcome is sent.
        assert_eq!(
            SCHEDULED_SHUTDOWNS.load(std::sync::atomic::Ordering::SeqCst),
            0
        );
    }

    /// A logout that ends without an outcome — here, no process runtime to
    /// run it on — is CC's rejected `call`: `on_error`, so the panel is not
    /// left showing "Signing out…".
    #[tokio::test]
    async fn a_logout_without_an_outcome_takes_the_error_path() {
        assert!(
            crate::utils::process_runtime::process_runtime_handle().is_none(),
            "needs a test process without a process runtime"
        );
        assert_eq!(run_panel().await, None);
    }

    /// CC `logout.tsx:20-52`, `:77-89`, the gate open: the panel's logout
    /// wipes the stored tokens, removes the config's API key, drops the
    /// account and resets onboarding without a request to any OAuth
    /// endpoint, shows CC's success text, and the exit follows on its own,
    /// onDone not called by then.
    #[test]
    fn a_logout_clears_the_login_shows_the_success_and_exits() {
        use futures::StreamExt;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        crate::utils::process_runtime::initialize_test_process_runtime();
        crate::utils::graceful_shutdown::intercept_graceful_shutdown_for_test();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let credentials = server
            .config_home()
            .join(crate::utils::secure_storage::plain_text_storage::get_storage_file_name());
        std::fs::write(
            &credentials,
            serde_json::json!({"claudeAiOauth": {
                "accessToken": "stored-access",
                "refreshToken": "stored-refresh",
                "expiresAt": 4_102_444_800_000u64,
                "scopes": ["user:inference"],
            }})
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            crate::utils::env::get_global_claude_file(),
            serde_json::json!({
                "hasCompletedOnboarding": true,
                "primaryApiKey": "sk-ant-stored-key",
                "subscriptionNoticeCount": 2,
                "hasAvailableSubscription": true,
                "customApiKeyResponses": {"approved": ["stored-key"], "rejected": []},
                "oauthAccount": {"accountUuid": "stored", "emailAddress": "stored@example.com"},
            })
            .to_string(),
        )
        .unwrap();
        crate::utils::config::clear_global_config_cache_for_testing();
        crate::utils::auth::clear_oauth_token_cache();
        let (sender, outcomes) = async_channel::unbounded::<()>();
        let on_error = sender.clone();
        block_on(async {
            let mut app = element! {
                ContextProvider(value: Context::owned(crate::utils::theme::DARK)) {
                    LogoutCommand(
                        on_done: move |_| {
                            let _ = sender.try_send(());
                        },
                        on_error: move |_| {
                            let _ = on_error.try_send(());
                        },
                    )
                }
            };
            let mut frames = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(futures::stream::pending()).with_size(80, 10),
            ));
            while let Some(frame) = frames.next().await {
                if frame
                    .to_string()
                    .contains("Successfully logged out from your Anthropic account.")
                {
                    break;
                }
            }
        });
        assert_eq!(
            crate::utils::graceful_shutdown::wait_for_intercepted_graceful_shutdowns_for_test(),
            [(0, "logout".to_string())]
        );
        assert!(outcomes.is_empty(), "CC's call never calls onDone");
        assert!(!credentials.exists());
        crate::utils::config::clear_global_config_cache_for_testing();
        let config = crate::utils::config::load_global_config();
        assert!(config.oauth_account.is_none());
        assert!(config.primary_api_key.is_none());
        assert_eq!(config.has_completed_onboarding, Some(false));
        assert_eq!(config.subscription_notice_count, Some(0));
        assert_eq!(config.has_available_subscription, Some(false));
        assert_eq!(
            config.custom_api_key_responses.unwrap().approved,
            Some(Vec::new())
        );
        assert!(server.requests().is_empty(), "{:#?}", server.requests());
    }

    /// CC `logout.tsx:83-85`: after a logout the process shuts down with
    /// exit code 0 and reason `logout` (200 ms later, on the process
    /// runtime), which `a_logout_clears_the_login_shows_the_success_and_exits`
    /// sees follow the panel's logout; a refused one never gets here
    /// (`the_panel_reports_the_logouts_outcome`).
    #[test]
    fn a_logout_schedules_the_shutdown() {
        crate::utils::process_runtime::initialize_test_process_runtime();
        crate::utils::graceful_shutdown::intercept_graceful_shutdown_for_test();
        schedule_logout_shutdown();
        // The timer leaves no other trace than the shutdown it requests.
        assert_eq!(
            crate::utils::graceful_shutdown::wait_for_intercepted_graceful_shutdowns_for_test(),
            [(0, "logout".to_string())]
        );
    }

    /// CC's `saveGlobalConfig` updater (`logout.tsx:36-51`): the account goes;
    /// with `clearOnboarding` the onboarding state is reset, the approved
    /// keys emptied only when there is a list.
    #[test]
    fn the_logout_config_update_matches_official() {
        let config_with = |approved: Option<Vec<String>>| crate::utils::config::GlobalConfig {
            has_completed_onboarding: Some(true),
            subscription_notice_count: Some(3),
            has_available_subscription: Some(true),
            custom_api_key_responses: Some(crate::utils::config::CustomApiKeyResponses {
                approved,
                rejected: Some(vec!["r".to_string()]),
            }),
            oauth_account: Some(Default::default()),
            ..Default::default()
        };

        let mut config = config_with(Some(vec!["a".to_string()]));
        logged_out_config(&mut config, true);
        assert_eq!(config.has_completed_onboarding, Some(false));
        assert_eq!(config.subscription_notice_count, Some(0));
        assert_eq!(config.has_available_subscription, Some(false));
        let responses = config.custom_api_key_responses.unwrap();
        assert_eq!(responses.approved, Some(Vec::new()));
        assert_eq!(responses.rejected, Some(vec!["r".to_string()]));
        assert!(config.oauth_account.is_none());

        let mut config = config_with(None);
        logged_out_config(&mut config, true);
        assert_eq!(config.custom_api_key_responses.unwrap().approved, None);

        let mut config = config_with(Some(vec!["a".to_string()]));
        logged_out_config(&mut config, false);
        assert_eq!(config.has_completed_onboarding, Some(true));
        assert_eq!(config.subscription_notice_count, Some(3));
        assert_eq!(config.has_available_subscription, Some(true));
        assert_eq!(
            config.custom_api_key_responses.unwrap().approved,
            Some(vec!["a".to_string()])
        );
        assert!(config.oauth_account.is_none());
    }
}
