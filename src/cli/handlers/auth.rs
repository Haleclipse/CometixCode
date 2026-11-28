//! Maps to: CC `cli/handlers/auth.ts`: `installOAuthTokens`, the login
//! success path shared by `ConsoleOAuthFlow`, `claude auth login` and print's
//! `claude_authenticate`, and the `claude auth` subcommands' handlers
//! `authLogin`, `authStatus` and `authLogout`.
//!
//! CC's handlers end the process themselves (`process.exit`); these return
//! the exit code, as [`crate::cli::print::run`] does, for the dispatch to
//! exit with (`cli/dispatch.rs`, `entrypoints/cli.rs`), which runs the
//! cleanup registry where `process.exit` does not. The subcommand's argv is
//! not parsed yet (`cli/parse.rs`), so nothing calls them yet.

use crate::services::oauth::client::StoreOAuthAccountInfo;
use crate::services::oauth::get_oauth_profile::OAuthProfileResponse;
use crate::utils::auth::{ClaudeAiOAuthTokensSnapshot, TokenAccount};
use crate::utils::process_env::JsTruthy as _;

/// Maps to: CC `cli/handlers/auth.ts:46-110` `installOAuthTokens`: the shared
/// logic after the tokens are obtained.
/// 1. The old state is cleared (`performLogout`, onboarding kept).
/// 2. The account is stored from the profile the tokens carry, else one
///    fetched, else from the token response's account.
/// 3. The tokens are saved, the token caches cleared, a storage warning
///    logged.
/// 4. The roles are fetched and stored; a failure is only logged, as limited
///    tokens (inference-only, from setup-token) may not have them.
/// 5. A Claude.ai subscriber's first token date is fetched the same way; a
///    Console user's API key is created, which must succeed.
/// 6. The auth-related caches are cleared.
///
/// With the L2 OAuth gate closed, or Claude Code's stores read-only, the
/// logout refuses before anything changes and that refusal is returned; so,
/// until SL-4 opens the gate, nothing past the logout runs in tests (the
/// account mapping is `account_info`, tested on its own).
///
/// CC's promise runs to its end whoever awaits it; dropped after the logout,
/// this future would leave the user logged out with nothing saved. Callers
/// drive it to completion on the process runtime, in their stores
/// (PORTING.md A3/A5).
pub async fn install_oauth_tokens(tokens: &ClaudeAiOAuthTokensSnapshot) -> anyhow::Result<()> {
    // Clear old state before saving new credentials
    crate::commands::logout::logout::perform_logout(false).await?;

    // Reuse pre-fetched profile if available, otherwise fetch fresh
    let profile = match tokens.profile.clone() {
        Some(profile) => Some(profile),
        None => {
            crate::services::oauth::get_oauth_profile::get_oauth_profile_from_oauth_token(
                &tokens.access_token,
            )
            .await
        }
    };
    if let Some(info) = account_info(profile, tokens.token_account.as_ref())? {
        crate::services::oauth::client::store_oauth_account_info(&info)?;
    }

    let storage_result = crate::utils::auth::save_oauth_tokens_if_needed(tokens)?;
    crate::utils::auth::clear_oauth_token_cache();

    if let Some(warning) = storage_result.warning {
        crate::services::analytics::log_event(
            "tengu_oauth_storage_warning",
            serde_json::json!({ "warning": warning }),
        );
    }

    // Roles and first-token-date may fail for limited-scope tokens (e.g.
    // inference-only from setup-token). They're not required for core auth.
    if let Err(error) =
        crate::services::oauth::client::fetch_and_store_user_roles(&tokens.access_token).await
    {
        log_error_for_debugging(&error);
    }

    if crate::services::oauth::client::should_use_claude_ai_auth(Some(&tokens.scopes)) {
        if let Err(error) =
            crate::services::api::first_token_date::fetch_and_store_claude_code_first_token_date()
                .await
        {
            log_error_for_debugging(&error);
        }
    } else {
        // API key creation is critical for Console users — let it throw.
        let api_key =
            crate::services::oauth::client::create_and_store_api_key(&tokens.access_token).await?;
        if api_key.as_deref().is_none_or(str::is_empty) {
            anyhow::bail!(
                "Unable to create API key. The server accepted the request but did not return a key."
            );
        }
    }

    crate::commands::logout::logout::clear_auth_related_caches().await;
    Ok(())
}

/// `.catch(err => logForDebugging(String(err), { level: 'error' }))`. CC's
/// `String(err)` prefixes the error's name (`Error: …`, `AxiosError: …`);
/// the port logs the message, as its errors carry no JS name.
fn log_error_for_debugging(error: &anyhow::Error) {
    crate::utils::debug::log_for_debugging_with_level(
        &error.to_string(),
        crate::utils::debug::DebugLogLevel::Error,
    );
}

/// The account `installOAuthTokens` stores (`:55-77`): the profile's eight
/// fields — the display name only when truthy, the extra-usage flag, billing
/// type and subscription date only when present — else the token response's
/// three, else none. A profile without its `account` or `organization` makes
/// CC throw reading `.uuid` through it, before the tokens are saved; the
/// same error here, with Node's message, which CC's npm package runs on (Bun
/// says "undefined is not an object (evaluating 'profile.account.uuid')");
/// JSON `null` and absent are one here, so the message is the `undefined`
/// one.
fn account_info(
    profile: Option<OAuthProfileResponse>,
    token_account: Option<&TokenAccount>,
) -> anyhow::Result<Option<StoreOAuthAccountInfo>> {
    if let Some(profile) = profile {
        let (Some(account), Some(organization)) = (profile.account, profile.organization) else {
            anyhow::bail!("Cannot read properties of undefined (reading 'uuid')");
        };
        return Ok(Some(StoreOAuthAccountInfo {
            account_uuid: account.uuid,
            email_address: account.email,
            organization_uuid: organization.uuid,
            display_name: account.display_name.filter(|name| !name.is_empty()),
            has_extra_usage_enabled: organization.has_extra_usage_enabled,
            billing_type: organization.billing_type,
            subscription_created_at: organization.subscription_created_at,
            account_created_at: account.created_at,
        }));
    }
    // Fallback to token exchange account data when profile endpoint fails
    Ok(token_account.map(|token_account| StoreOAuthAccountInfo {
        account_uuid: token_account.uuid.clone(),
        email_address: token_account.email_address.clone(),
        organization_uuid: token_account.organization_uuid.clone(),
        ..Default::default()
    }))
}

/// The options CC `authLogin` destructures (`:112-122`): `--email`, `--sso`,
/// `--console`, `--claudeai`.
#[derive(Clone, Debug, Default)]
pub struct AuthLoginOptions {
    pub email: Option<String>,
    pub sso: bool,
    pub console: bool,
    pub claudeai: bool,
}

/// Maps to: CC `cli/handlers/auth.ts:112-230` `authLogin`:
/// - `--console` with `--claudeai` is an error;
/// - the settings' `forceLoginMethod` (`getInitialSettings()`, every source
///   merged) decides the account kind over the flags, as `ConsoleOAuthFlow`
///   does, and their `forceLoginOrgUUID` goes into the authorize URL;
/// - with `CLAUDE_CODE_OAUTH_REFRESH_TOKEN` (and its required
///   `CLAUDE_CODE_OAUTH_SCOPES`) the browser is skipped: the token is
///   exchanged directly, the tokens installed, the organization checked and
///   onboarding marked complete;
/// - otherwise the browser flow prints the URL, then installs the tokens and
///   checks the organization.
///
/// The flag conflict, the missing scopes and an organization the check
/// rejects print their own message; any other failure is logged and printed
/// as `Login failed: …` with the SSL hint when there is one.
///
/// For its caller: the browser flow needs a runtime for detached work
/// (`runtime_handle_for_detached_work`) — without one its callback server
/// does not start and the login fails — and, as `install_oauth_tokens`,
/// must run to completion in the caller's stores (PORTING.md A3/A5).
pub async fn auth_login(options: AuthLoginOptions) -> i32 {
    let AuthLoginOptions {
        email,
        sso,
        console: use_console,
        claudeai,
    } = options;
    if use_console && claudeai {
        write_stderr("Error: --console and --claudeai cannot be used together.\n");
        return 1;
    }

    let settings = crate::utils::settings::get_initial_settings();
    // forceLoginMethod is a hard constraint (enterprise setting) — matches ConsoleOAuthFlow behavior.
    // Without it, --console selects Console; --claudeai (or no flag) selects claude.ai.
    let login_with_claude_ai = match settings.force_login_method.as_deref().truthy() {
        Some(method) => method == "claudeai",
        None => !use_console,
    };
    let org_uuid = settings.force_login_org_uuid.clone();

    // Fast path: if a refresh token is provided via env var, skip the browser
    // OAuth flow and exchange it directly for tokens.
    if let Some(env_refresh_token) =
        crate::utils::process_env::var("CLAUDE_CODE_OAUTH_REFRESH_TOKEN").truthy()
    {
        let Some(env_scopes) = crate::utils::process_env::var("CLAUDE_CODE_OAUTH_SCOPES").truthy()
        else {
            write_stderr(concat!(
                "CLAUDE_CODE_OAUTH_SCOPES is required when using CLAUDE_CODE_OAUTH_REFRESH_TOKEN.\n",
                "Set it to the space-separated scopes the refresh token was issued with\n",
                "(e.g. \"user:inference\" or \"user:profile user:inference user:sessions:claude_code user:mcp_servers\").\n",
            ));
            return 1;
        };

        // `envScopes.split(/\s+/).filter(Boolean)`.
        let scopes = env_scopes
            .split(crate::utils::string_utils::is_js_whitespace)
            .filter(|scope| !scope.is_empty())
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>();

        let result: anyhow::Result<i32> = async {
            crate::services::analytics::log_event(
                "tengu_login_from_refresh_token",
                serde_json::json!({}),
            );

            let tokens =
                crate::services::oauth::client::refresh_oauth_token(&env_refresh_token, Some(&scopes))
                    .await?;
            install_oauth_tokens(&tokens).await?;

            if let crate::utils::auth::OrgValidationResult::Invalid { message } =
                crate::utils::auth::validate_force_login_org().await?
            {
                write_stderr(&format!("{message}\n"));
                return Ok(1);
            }

            // Mark onboarding complete — interactive paths handle this via
            // the Onboarding component, but the env var path skips it.
            // As CC's saveGlobalConfig, the save fails (a failed login) only
            // when its write does, a held lock taking the unlocked fallback.
            crate::utils::config::save_global_config(|current| {
                current.has_completed_onboarding = Some(true);
            })?;

            crate::services::analytics::log_event(
                "tengu_oauth_success",
                serde_json::json!({
                    "loginWithClaudeAi":
                        crate::services::oauth::client::should_use_claude_ai_auth(Some(&tokens.scopes)),
                }),
            );
            write_stdout("Login successful.\n");
            Ok(0)
        }
        .await;
        return result.unwrap_or_else(|error| login_failed(&error));
    }

    let resolved_login_method = sso.then(|| "sso".to_string());

    let oauth_service = crate::services::oauth::OAuthService::new();

    let result: anyhow::Result<i32> = async {
        crate::services::analytics::log_event(
            "tengu_oauth_flow_start",
            serde_json::json!({ "loginWithClaudeAi": login_with_claude_ai }),
        );

        let result = oauth_service
            .start_oauth_flow(
                |url, _| async move {
                    write_stdout("Opening browser to sign in…\n");
                    write_stdout(&format!("If the browser didn't open, visit: {url}\n"));
                },
                crate::services::oauth::StartOAuthFlowOptions {
                    login_with_claude_ai,
                    login_hint: email,
                    login_method: resolved_login_method,
                    org_uuid,
                    ..Default::default()
                },
            )
            .await?;

        install_oauth_tokens(&result).await?;

        if let crate::utils::auth::OrgValidationResult::Invalid { message } =
            crate::utils::auth::validate_force_login_org().await?
        {
            write_stderr(&format!("{message}\n"));
            return Ok(1);
        }

        crate::services::analytics::log_event(
            "tengu_oauth_success",
            serde_json::json!({ "loginWithClaudeAi": login_with_claude_ai }),
        );

        write_stdout("Login successful.\n");
        Ok(0)
    }
    .await;
    let code = result.unwrap_or_else(|error| login_failed(&error));
    // CC's `finally`.
    oauth_service.cleanup();
    code
}

/// `authLogin`'s catch (`:178-185`, `:220-226`).
fn login_failed(error: &anyhow::Error) -> i32 {
    crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
    let ssl_hint = crate::services::api::error_utils::get_ssl_error_hint(
        &crate::services::api::errors::ApiErrorInfo::from_error(error),
    );
    write_stderr(&format!(
        "Login failed: {error}\n{}",
        ssl_hint.map(|hint| format!("{hint}\n")).unwrap_or_default()
    ));
    1
}

/// The options of CC `authStatus` (`:232-235`): `--json` (the default) and
/// `--text`.
#[derive(Clone, Copy, Debug, Default)]
pub struct AuthStatusOptions {
    pub json: bool,
    pub text: bool,
}

/// Maps to: CC `cli/handlers/auth.ts:232-319` `authStatus`: whether a token,
/// an API key (its source or the environment variable) or a third-party
/// provider logs the session in, by which method, printed as the account and
/// provider properties (`--text`) or as JSON; exit code 0 when logged in,
/// else 1. CC's function is `async` but awaits nothing.
pub fn auth_status(options: AuthStatusOptions) -> i32 {
    use crate::utils::auth::{ApiKeySource, AuthTokenSource};

    let crate::utils::auth::AuthTokenSourceStatus {
        source: auth_token_source,
        has_token,
    } = crate::utils::auth::get_auth_token_source();
    let api_key_source = crate::utils::auth::get_anthropic_api_key_with_source(
        crate::utils::auth::GetAnthropicApiKeyOptions::default(),
    )
    .source;
    let has_api_key_env_var = crate::utils::process_env::var("ANTHROPIC_API_KEY")
        .truthy()
        .is_some()
        && !crate::utils::env_utils::is_running_on_homespace();
    let oauth_account = crate::utils::auth::get_oauth_account_info();
    let subscription_type = crate::utils::auth::get_subscription_type();
    let using_3p = crate::utils::auth::is_using_3p_services();
    let logged_in =
        has_token || api_key_source != ApiKeySource::None || has_api_key_env_var || using_3p;

    // Determine auth method
    let auth_method = if using_3p {
        "third_party"
    } else if auth_token_source == AuthTokenSource::ClaudeAi {
        "claude.ai"
    } else if auth_token_source == AuthTokenSource::ApiKeyHelper {
        "api_key_helper"
    } else if auth_token_source != AuthTokenSource::None {
        "oauth_token"
    } else if api_key_source == ApiKeySource::AnthropicApiKey || has_api_key_env_var {
        "api_key"
    } else if api_key_source == ApiKeySource::LoginManagedKey {
        "claude.ai"
    } else {
        "none"
    };

    if options.text {
        let properties = crate::utils::status::build_account_properties()
            .into_iter()
            .chain(crate::utils::status::build_api_provider_properties());
        let mut has_auth_property = false;
        for property in properties {
            if property.value == "none" {
                continue;
            }
            has_auth_property = true;
            match property.label.filter(|label| !label.is_empty()) {
                Some(label) => write_stdout(&format!("{label}: {}\n", property.value)),
                None => write_stdout(&format!("{}\n", property.value)),
            }
        }
        if !has_auth_property && has_api_key_env_var {
            write_stdout("API key: ANTHROPIC_API_KEY\n");
        }
        if !logged_in {
            write_stdout("Not logged in. Run claude auth login to authenticate.\n");
        }
    } else {
        let resolved_api_key_source = api_key_source
            .status_label()
            .or(has_api_key_env_var.then_some("ANTHROPIC_API_KEY"));
        let mut output = serde_json::Map::new();
        output.insert("loggedIn".to_string(), logged_in.into());
        output.insert("authMethod".to_string(), auth_method.into());
        output.insert(
            "apiProvider".to_string(),
            crate::utils::model::providers::get_api_provider()
                .as_str()
                .into(),
        );
        if let Some(source) = resolved_api_key_source {
            output.insert("apiKeySource".to_string(), source.into());
        }
        if auth_method == "claude.ai" {
            let account = oauth_account.unwrap_or_default();
            output.insert("email".to_string(), account.email_address.into());
            output.insert("orgId".to_string(), account.organization_uuid.into());
            output.insert("orgName".to_string(), account.organization_name.into());
            output.insert("subscriptionType".to_string(), subscription_type.into());
        }

        write_stdout(&format!(
            "{}\n",
            crate::utils::slow_operations::json_stringify(&serde_json::Value::Object(output), 2)
        ));
    }
    if logged_in { 0 } else { 1 }
}

/// Maps to: CC `cli/handlers/auth.ts:321-330` `authLogout`: the logout
/// keeping onboarding; a failure is reported without its cause.
pub async fn auth_logout() -> i32 {
    if crate::commands::logout::logout::perform_logout(false)
        .await
        .is_err()
    {
        write_stderr("Failed to log out.\n");
        return 1;
    }
    write_stdout("Successfully logged out from your Anthropic account.\n");
    0
}

/// `process.stdout.write`.
fn write_stdout(text: &str) {
    #[cfg(test)]
    if send_output_for_test("stdout", text) {
        return;
    }
    use std::io::Write as _;
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

/// `process.stderr.write`.
fn write_stderr(text: &str) {
    #[cfg(test)]
    if send_output_for_test("stderr", text) {
        return;
    }
    use std::io::Write as _;
    let _ = std::io::stderr().lock().write_all(text.as_bytes());
}

/// Where the handlers' writes go once a test has asked for them
/// ([`capture_output_for_test`]): the stream's name and the text, as they come
/// — the browser flow prints its URL while the handler still waits.
/// Process-wide, which only nextest's process per test makes safe.
#[cfg(test)]
static OUTPUT_FOR_TEST: std::sync::Mutex<Option<async_channel::Sender<(&'static str, String)>>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
fn send_output_for_test(stream: &'static str, text: &str) -> bool {
    OUTPUT_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|sender| sender.try_send((stream, text.to_string())).is_ok())
}

#[cfg(test)]
fn capture_output_for_test() -> async_channel::Receiver<(&'static str, String)> {
    let (sender, receiver) = async_channel::unbounded();
    *OUTPUT_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(sender);
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::oauth::get_oauth_profile::{
        OAuthProfileAccount, OAuthProfileOrganization,
    };
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    /// The profile's eight fields, the display name only when truthy; else
    /// the token account's three; else none (`auth.ts:55-77`).
    #[test]
    fn the_stored_account_matches_official() {
        let profile = |display_name: &str| OAuthProfileResponse {
            account: Some(OAuthProfileAccount {
                uuid: Some("account".to_string()),
                email: Some("me@example.com".to_string()),
                display_name: Some(display_name.to_string()),
                created_at: Some("2024-01-01".to_string()),
                ..Default::default()
            }),
            organization: Some(OAuthProfileOrganization {
                uuid: Some("org".to_string()),
                has_extra_usage_enabled: Some(false),
                billing_type: Some("stripe".to_string()),
                subscription_created_at: Some("2024-02-01".to_string()),
                ..Default::default()
            }),
        };
        let token_account = TokenAccount {
            uuid: Some("token-account".to_string()),
            email_address: Some("token@example.com".to_string()),
            organization_uuid: Some("token-org".to_string()),
        };

        let info = account_info(Some(profile("Me")), Some(&token_account))
            .unwrap()
            .unwrap();
        assert_eq!(info.account_uuid.as_deref(), Some("account"));
        assert_eq!(info.email_address.as_deref(), Some("me@example.com"));
        assert_eq!(info.organization_uuid.as_deref(), Some("org"));
        assert_eq!(info.display_name.as_deref(), Some("Me"));
        assert_eq!(info.has_extra_usage_enabled, Some(false));
        assert_eq!(info.billing_type.as_deref(), Some("stripe"));
        assert_eq!(info.subscription_created_at.as_deref(), Some("2024-02-01"));
        assert_eq!(info.account_created_at.as_deref(), Some("2024-01-01"));

        let info = account_info(Some(profile("")), None).unwrap().unwrap();
        assert_eq!(info.display_name, None, "an empty display name is dropped");

        let info = account_info(None, Some(&token_account)).unwrap().unwrap();
        assert_eq!(info.account_uuid.as_deref(), Some("token-account"));
        assert_eq!(info.email_address.as_deref(), Some("token@example.com"));
        assert_eq!(info.organization_uuid.as_deref(), Some("token-org"));
        assert_eq!(info.display_name, None);
        assert_eq!(info.billing_type, None);
        assert_eq!(info.account_created_at, None);

        assert!(account_info(None, None).unwrap().is_none());

        // A profile without its account or organization throws as CC's
        // `profile.account.uuid` / `profile.organization.uuid` does, even with
        // a token account to fall back on.
        for (account, organization) in [(false, true), (true, false), (false, false)] {
            let mut partial = profile("Me");
            if !account {
                partial.account = None;
            }
            if !organization {
                partial.organization = None;
            }
            let error = account_info(Some(partial), Some(&token_account)).unwrap_err();
            assert_eq!(
                error.to_string(),
                "Cannot read properties of undefined (reading 'uuid')"
            );
        }
    }

    /// What the handlers wrote so far, in order.
    fn written(
        output: &async_channel::Receiver<(&'static str, String)>,
    ) -> Vec<(&'static str, String)> {
        std::iter::from_fn(|| output.try_recv().ok()).collect()
    }

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    fn events(prefix: &str) -> Vec<(String, serde_json::Value)> {
        crate::services::analytics::queued_events_for_test()
            .into_iter()
            .filter(|(name, _)| name.starts_with(prefix))
            .collect()
    }

    const REFUSED: &str =
        crate::constants::oauth::OAUTH_CREDENTIAL_SIDE_EFFECTS_UNAVAILABLE_MESSAGE;

    /// CC `auth.ts:123-128`.
    #[test]
    fn login_refuses_console_with_claudeai() {
        let output = capture_output_for_test();
        let code = block_on(auth_login(AuthLoginOptions {
            console: true,
            claudeai: true,
            ..Default::default()
        }));
        assert_eq!(code, 1);
        assert_eq!(
            written(&output),
            [(
                "stderr",
                "Error: --console and --claudeai cannot be used together.\n".to_string()
            )]
        );
    }

    /// CC `auth.ts:138-186`: a refresh token in the environment needs its
    /// scopes; with them — split on JS whitespace (U+FEFF is, U+0085 is not)
    /// — the refresh is made, here refused by the closed gate, and reported as
    /// a failed login.
    #[test]
    fn login_from_a_refresh_token_needs_its_scopes_then_refreshes() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let _token = EnvVarGuard::set("CLAUDE_CODE_OAUTH_REFRESH_TOKEN", "env-refresh");
        let output = capture_output_for_test();
        {
            let _scopes = EnvVarGuard::unset("CLAUDE_CODE_OAUTH_SCOPES");
            assert_eq!(block_on(auth_login(AuthLoginOptions::default())), 1);
        }
        assert_eq!(
            written(&output),
            [(
                "stderr",
                concat!(
                    "CLAUDE_CODE_OAUTH_SCOPES is required when using CLAUDE_CODE_OAUTH_REFRESH_TOKEN.\n",
                    "Set it to the space-separated scopes the refresh token was issued with\n",
                    "(e.g. \"user:inference\" or \"user:profile user:inference user:sessions:claude_code user:mcp_servers\").\n",
                )
                .to_string()
            )]
        );
        assert!(events("tengu_login").is_empty());

        let _scopes = EnvVarGuard::set(
            "CLAUDE_CODE_OAUTH_SCOPES",
            " user:inference\u{feff}user:profile\u{85}x \n",
        );
        assert_eq!(block_on(auth_login(AuthLoginOptions::default())), 1);
        assert_eq!(
            written(&output),
            [("stderr", format!("Login failed: {REFUSED}\n"))]
        );
        let (_, body) = crate::services::oauth::client::LAST_PREPARED_REFRESH_REQUEST
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(body["refresh_token"], "env-refresh");
        assert_eq!(body["scope"], "user:inference user:profile\u{85}x");
        assert_eq!(
            events("tengu_login"),
            [(
                "tengu_login_from_refresh_token".to_string(),
                serde_json::json!({})
            )]
        );
    }

    /// CC `auth.ts:138-186`, the gate open against the loopback stand-in:
    /// the refresh token is exchanged, the tokens installed — the account
    /// from the refreshed profile, the roles and the first token date fetched
    /// and stored — onboarding marked complete, and the login reported
    /// successful.
    #[test]
    fn login_from_a_refresh_token_installs_the_tokens_and_succeeds() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let _token = EnvVarGuard::set("CLAUDE_CODE_OAUTH_REFRESH_TOKEN", "env-refresh");
        let _scopes = EnvVarGuard::set("CLAUDE_CODE_OAUTH_SCOPES", "user:inference user:profile");
        crate::utils::config::clear_global_config_cache_for_testing();
        crate::utils::auth::clear_oauth_token_cache();
        let output = capture_output_for_test();
        let from = crate::services::analytics::queued_events_for_test().len();

        let code = block_on(auth_login(AuthLoginOptions::default()));
        let printed = written(&output);
        assert_eq!(code, 0, "{printed:?}");
        assert_eq!(printed, [("stdout", "Login successful.\n".to_string())]);

        assert_eq!(
            routes(&server),
            [
                "POST /v1/oauth/token",
                "GET /api/oauth/profile",
                "GET /api/oauth/claude_cli/roles",
                "GET /api/organization/claude_code_first_token_date",
            ]
        );
        // The refreshed tokens keep the subscription the profile gave
        // (CC `client.ts:187-199`, the re-login through performLogout).
        let stored = &stored_credentials(&server)["claudeAiOauth"];
        assert_eq!(
            stored["accessToken"],
            crate::utils::test_env::FakeOAuthServer::ACCESS_TOKEN
        );
        assert_eq!(stored["subscriptionType"], "max");
        assert_eq!(stored["rateLimitTier"], "default_claude_max_20x");
        crate::utils::config::clear_global_config_cache_for_testing();
        let config = crate::utils::config::load_global_config();
        let account = config.oauth_account.expect("the stored account");
        assert_profile_account(&account);
        assert_eq!(account.organization_role.as_deref(), Some("admin"));
        assert_eq!(account.organization_name.as_deref(), Some("Fake Org"));
        assert_eq!(config.has_completed_onboarding, Some(true));
        assert!(config.claude_code_first_token_date.is_some());
        let events = crate::services::analytics::queued_events_for_test()
            .into_iter()
            .skip(from)
            .filter(|(name, _)| {
                name == "tengu_login_from_refresh_token" || name == "tengu_oauth_success"
            })
            .collect::<Vec<_>>();
        assert_eq!(
            events,
            [
                (
                    "tengu_login_from_refresh_token".to_string(),
                    serde_json::json!({})
                ),
                (
                    "tengu_oauth_success".to_string(),
                    serde_json::json!({"loginWithClaudeAi": true})
                ),
            ]
        );
    }

    /// CC `auth.ts:50-110` for a Console login (no `user:inference` scope),
    /// the gate open against the loopback stand-in: the tokens are not
    /// stored (utils/auth.ts `saveOAuthTokensIfNeeded`), the profile fetched
    /// with the new token stores the account, the roles join it, and an API
    /// key is created with the token and saved — approved in the config, and
    /// in `primaryApiKey` where no keychain took it (a macOS test build's
    /// keychain write is compiled out and reports success).
    #[test]
    fn installing_a_console_login_creates_and_saves_an_api_key() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        crate::utils::config::clear_global_config_cache_for_testing();
        let tokens = ClaudeAiOAuthTokensSnapshot {
            access_token: "console-access".to_string(),
            refresh_token: Some("console-refresh".to_string()),
            expires_at: Some(4_102_444_800_000),
            scopes: vec!["org:create_api_key".to_string(), "user:profile".to_string()],
            subscription_type: None,
            rate_limit_tier: None,
            profile: None,
            token_account: None,
        };

        block_on(install_oauth_tokens(&tokens)).unwrap();

        let requests = server.requests();
        let routes = requests
            .iter()
            .map(|request| format!("{} {}", request.method, request.path))
            .collect::<Vec<_>>();
        assert!(
            !routes
                .iter()
                .any(|route| route.contains("claude_code_first_token_date")),
            "a Console login fetches no first token date: {routes:?}"
        );
        let created = requests
            .iter()
            .find(|request| request.path == "/api/oauth/claude_cli/create_api_key")
            .expect("the API key's creation");
        assert_eq!(
            created.header("authorization"),
            Some("Bearer console-access")
        );
        assert!(
            !server
                .config_home()
                .join(crate::utils::secure_storage::plain_text_storage::get_storage_file_name())
                .exists()
        );
        assert_eq!(
            events("tengu_oauth_tokens_not_claude_ai"),
            [(
                "tengu_oauth_tokens_not_claude_ai".to_string(),
                serde_json::json!({})
            )]
        );
        crate::utils::config::clear_global_config_cache_for_testing();
        let config = crate::utils::config::load_global_config();
        let account = config.oauth_account.clone().expect("the stored account");
        assert_profile_account(&account);
        assert_eq!(account.organization_role.as_deref(), Some("admin"));
        let key = crate::utils::test_env::FakeOAuthServer::API_KEY;
        let normalized = crate::utils::auth_portable::normalize_api_key_for_config(key);
        assert_eq!(
            config
                .custom_api_key_responses
                .as_ref()
                .and_then(|responses| responses.approved.clone()),
            Some(vec![normalized])
        );
        assert_eq!(
            config.primary_api_key.as_deref(),
            (!cfg!(target_os = "macos")).then_some(key)
        );
    }

    /// CC `auth.ts:321-330`, the gate open: the logout clears the stored
    /// tokens, the config's API key (utils/auth.ts `removeApiKey`) and the
    /// account, keeping onboarding, and says so.
    #[test]
    fn logout_clears_the_login_and_says_so() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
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
                "oauthAccount": {"accountUuid": "stored", "emailAddress": "stored@example.com"},
            })
            .to_string(),
        )
        .unwrap();
        crate::utils::config::clear_global_config_cache_for_testing();
        crate::utils::auth::clear_oauth_token_cache();
        let output = capture_output_for_test();

        assert_eq!(block_on(auth_logout()), 0, "{:?}", written(&output));
        assert_eq!(
            written(&output),
            [(
                "stdout",
                "Successfully logged out from your Anthropic account.\n".to_string()
            )]
        );
        assert!(!credentials.exists());
        crate::utils::config::clear_global_config_cache_for_testing();
        let config = crate::utils::config::load_global_config();
        assert!(config.oauth_account.is_none());
        assert!(config.primary_api_key.is_none());
        assert_eq!(config.has_completed_onboarding, Some(true));
    }

    /// CC `auth.ts:130-136`, `:188-230`: the settings' `forceLoginMethod`
    /// outranks `--claudeai` and their `forceLoginOrgUUID`, `--email` and
    /// `--sso` go into the authorize URL the handler prints; the browser's
    /// callback reaches the exchange, which the closed gate refuses, so the
    /// browser is sent to the error page and the login fails.
    #[test]
    fn login_through_the_browser_prints_the_url_and_reports_the_refused_exchange() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let _local = EnvVarGuard::unset("USE_LOCAL_OAUTH");
        let _staging = EnvVarGuard::unset("USE_STAGING_OAUTH");
        let _custom = EnvVarGuard::unset("CLAUDE_CODE_CUSTOM_OAUTH_URL");
        let _refresh = EnvVarGuard::unset("CLAUDE_CODE_OAUTH_REFRESH_TOKEN");
        let managed = crate::utils::node_os::tmpdir()
            .join(format!("cometix-auth-login-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::write(
            managed.join("managed-settings.json"),
            r#"{"forceLoginMethod":"console","forceLoginOrgUUID":"org-1"}"#,
        )
        .unwrap();
        let _managed = EnvVarGuard::set("CLAUDE_CODE_MANAGED_SETTINGS_PATH", &managed);
        crate::utils::settings::settings_cache::reset_settings_cache();
        crate::utils::process_runtime::initialize_test_process_runtime();
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        crate::services::oauth::queue_listener_socket_for_test(socket);
        let output = capture_output_for_test();

        // A login failing before its URL writes to stderr first: fail here
        // rather than wait for a second line that never comes.
        let browser = async {
            let (stream, opening) = output.recv().await.unwrap();
            assert_eq!(stream, "stdout", "{opening}");
            let (stream, visit) = output.recv().await.unwrap();
            assert_eq!(stream, "stdout", "{visit}");
            let url = url::Url::parse(
                visit
                    .strip_prefix("If the browser didn't open, visit: ")
                    .unwrap()
                    .trim_end(),
            )
            .unwrap();
            let state = url
                .query_pairs()
                .find(|(name, _)| name == "state")
                .unwrap()
                .1
                .into_owned();
            let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            let request = format!(
                "GET /callback?code=the-code&state={state} HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n"
            );
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).await.unwrap();
            (opening, url, response)
        };
        let (code, (opening, url, response)) = block_on(async {
            tokio::join!(
                auth_login(AuthLoginOptions {
                    email: Some("me@example.com".to_string()),
                    sso: true,
                    console: false,
                    claudeai: true,
                }),
                browser
            )
        });
        crate::utils::settings::settings_cache::reset_settings_cache();
        let _ = std::fs::remove_dir_all(&managed);

        assert_eq!(code, 1);
        assert_eq!(opening, "Opening browser to sign in…\n");
        assert!(
            url.as_str()
                .starts_with("https://platform.claude.com/oauth/authorize?"),
            "{url}"
        );
        let param = |name: &str| {
            url.query_pairs()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
        };
        assert_eq!(param("orgUUID").as_deref(), Some("org-1"));
        assert_eq!(param("login_hint").as_deref(), Some("me@example.com"));
        assert_eq!(param("login_method").as_deref(), Some("sso"));
        assert!(response.starts_with("HTTP/1.1 302"), "{response}");
        assert_eq!(
            written(&output),
            [("stderr", format!("Login failed: {REFUSED}\n"))]
        );
        let body = crate::services::oauth::client::LAST_EXCHANGE_BODY
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        assert_eq!(body["code"], "the-code");
        assert_eq!(
            body["redirect_uri"],
            format!("http://localhost:{port}/callback")
        );
        let events = events("tengu_oauth");
        assert_eq!(
            events[..2],
            [
                (
                    "tengu_oauth_flow_start".to_string(),
                    serde_json::json!({"loginWithClaudeAi": false})
                ),
                (
                    "tengu_oauth_auth_code_received".to_string(),
                    serde_json::json!({"automatic": true})
                ),
            ]
        );
        assert!(
            !events.iter().any(|(name, _)| name == "tengu_oauth_success"),
            "{events:?}"
        );
    }

    /// Plays the browser for an open-gate `auth_login`: once the handler has
    /// printed its two lines and the flow has opened the browser (recorded;
    /// test builds start none), sends the browser's callback with `code` and
    /// the flow's state to the redirect URI the automatic flow URL carries.
    /// Returns the login's exit code, the callback's raw response, the
    /// printed (manual) URL and the automatic one.
    fn login_through_the_browser(
        output: &async_channel::Receiver<(&'static str, String)>,
        options: AuthLoginOptions,
        code: &'static str,
    ) -> (i32, String, url::Url, url::Url) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let param = |url: &url::Url, name: &str| {
            url.query_pairs()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
                .unwrap()
        };
        let browser = async {
            let (stream, opening) = output.recv().await.unwrap();
            assert_eq!(stream, "stdout", "{opening}");
            assert_eq!(opening, "Opening browser to sign in…\n");
            let (stream, visit) = output.recv().await.unwrap();
            assert_eq!(stream, "stdout", "{visit}");
            let manual = url::Url::parse(
                visit
                    .strip_prefix("If the browser didn't open, visit: ")
                    .unwrap()
                    .trim_end(),
            )
            .unwrap();
            // The browser opens once the handler's promise settles (CC
            // `services/oauth/index.ts:80-83`).
            let launched = crate::utils::browser::first_launch_for_test().await;
            let automatic = url::Url::parse(&launched.last().unwrap().to_string_lossy()).unwrap();
            let redirect = url::Url::parse(&param(&automatic, "redirect_uri")).unwrap();
            let state = param(&automatic, "state");
            let port = redirect.port().unwrap();
            let mut stream = tokio::net::TcpStream::connect(("localhost", port))
                .await
                .unwrap();
            let request = format!(
                "GET {}?code={code}&state={state} HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n",
                redirect.path()
            );
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).await.unwrap();
            (response, manual, automatic)
        };
        let (exit, (response, manual, automatic)) =
            block_on(async { tokio::join!(auth_login(options), browser) });
        (exit, response, manual, automatic)
    }

    /// What the plaintext store in `server`'s config home holds.
    fn stored_credentials(server: &crate::utils::test_env::FakeOAuthServer) -> serde_json::Value {
        let store = server
            .config_home()
            .join(crate::utils::secure_storage::plain_text_storage::get_storage_file_name());
        serde_json::from_str(&std::fs::read_to_string(store).unwrap()).unwrap()
    }

    /// The account `installOAuthTokens` stores from the stand-in's profile
    /// (CC `auth.ts:54-70`), down to the fields only the profile carries:
    /// the token response's account has the same email and organization, so
    /// an install that fell back to it fails here.
    fn assert_profile_account(account: &crate::utils::config::AccountInfo) {
        assert_eq!(account.account_uuid.as_deref(), Some("fake-account"));
        assert_eq!(account.email_address.as_deref(), Some("fake@example.com"));
        assert_eq!(account.organization_uuid.as_deref(), Some("fake-org"));
        assert_eq!(account.display_name.as_deref(), Some("Fake User"));
        assert_eq!(account.has_extra_usage_enabled, Some(false));
        assert_eq!(account.billing_type.as_deref(), Some("stripe_subscription"));
        assert_eq!(
            account.subscription_created_at.as_deref(),
            Some("2025-01-01T00:00:00Z")
        );
        assert_eq!(
            account.account_created_at.as_deref(),
            Some("2025-01-01T00:00:00Z")
        );
    }

    /// The method and path of each request the stand-in answered, in order.
    fn routes(server: &crate::utils::test_env::FakeOAuthServer) -> Vec<String> {
        server
            .requests()
            .iter()
            .map(|request| format!("{} {}", request.method, request.path))
            .collect()
    }

    /// CC `auth.ts:186-218`, the gate open against the loopback stand-in:
    /// the browser's callback on the automatic flow's redirect URI is
    /// exchanged, the browser is sent on to the claude.ai success page (by
    /// the success redirect: the error redirect goes to the same page, CC
    /// `auth-code-listener.ts:111-123`, so its event tells them apart), the
    /// tokens are installed, and with no organization required the login
    /// succeeds.
    #[test]
    fn login_through_the_browser_installs_the_tokens_and_succeeds() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _refresh = EnvVarGuard::unset("CLAUDE_CODE_OAUTH_REFRESH_TOKEN");
        crate::utils::process_runtime::initialize_test_process_runtime();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        crate::utils::config::clear_global_config_cache_for_testing();
        crate::utils::auth::clear_oauth_token_cache();
        let config = crate::constants::oauth::get_oauth_config().unwrap();
        let output = capture_output_for_test();

        let (code, response, manual, automatic) =
            login_through_the_browser(&output, AuthLoginOptions::default(), "browser-code");

        assert_eq!(code, 0, "{:?}", written(&output));
        assert_eq!(
            written(&output),
            [("stdout", "Login successful.\n".to_string())]
        );
        for url in [&manual, &automatic] {
            assert!(
                url.as_str()
                    .starts_with(&format!("{}?", config.claude_ai_authorize_url)),
                "{url}"
            );
        }
        assert!(
            response.starts_with("HTTP/1.1 302")
                && response.contains(&format!("Location: {}\r\n", config.claude_ai_success_url)),
            "{response}"
        );
        assert_eq!(
            routes(&server),
            [
                "POST /v1/oauth/token",
                "GET /api/oauth/profile",
                "GET /api/oauth/claude_cli/roles",
                "GET /api/organization/claude_code_first_token_date",
            ]
        );
        let body: serde_json::Value = serde_json::from_str(&server.requests()[0].body).unwrap();
        assert_eq!(body["grant_type"], "authorization_code");
        assert_eq!(body["code"], "browser-code");
        let redirect = automatic
            .query_pairs()
            .find(|(key, _)| key == "redirect_uri")
            .unwrap()
            .1
            .into_owned();
        assert_eq!(body["redirect_uri"], redirect);
        assert_eq!(
            stored_credentials(&server)["claudeAiOauth"]["accessToken"],
            crate::utils::test_env::FakeOAuthServer::ACCESS_TOKEN
        );
        crate::utils::config::clear_global_config_cache_for_testing();
        let account = crate::utils::config::load_global_config()
            .oauth_account
            .expect("the installed account");
        assert_profile_account(&account);
        let events = events("tengu_oauth");
        assert_eq!(
            events.first(),
            Some(&(
                "tengu_oauth_flow_start".to_string(),
                serde_json::json!({"loginWithClaudeAi": true})
            ))
        );
        for event in [
            (
                "tengu_oauth_auth_code_received",
                serde_json::json!({"automatic": true}),
            ),
            ("tengu_oauth_automatic_redirect", serde_json::json!({})),
        ] {
            assert!(
                events.contains(&(event.0.to_string(), event.1)),
                "{events:?}"
            );
        }
        assert!(
            !events
                .iter()
                .any(|(name, _)| name == "tengu_oauth_automatic_redirect_error"),
            "{events:?}"
        );
        assert_eq!(
            events.last(),
            Some(&(
                "tengu_oauth_success".to_string(),
                serde_json::json!({"loginWithClaudeAi": true})
            ))
        );
    }

    /// CC `auth.ts:130-136`, `:186-218` with `--console`, the gate open
    /// against the loopback stand-in: the Console's authorization page, a
    /// callback granting the Console's scopes, the browser sent on to the
    /// Console's success page, the API key created in place of stored
    /// tokens, and the login reported successful.
    #[test]
    fn login_through_the_browser_with_console_creates_an_api_key() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _refresh = EnvVarGuard::unset("CLAUDE_CODE_OAUTH_REFRESH_TOKEN");
        crate::utils::process_runtime::initialize_test_process_runtime();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        server.respond(
            "POST /v1/oauth/token",
            200,
            serde_json::json!({
                "access_token": "console-access",
                "refresh_token": "console-refresh",
                "expires_in": 3600,
                "scope": "org:create_api_key user:profile",
            })
            .to_string(),
        );
        crate::utils::config::clear_global_config_cache_for_testing();
        crate::utils::auth::clear_oauth_token_cache();
        let config = crate::constants::oauth::get_oauth_config().unwrap();
        let output = capture_output_for_test();

        let (code, response, manual, _) = login_through_the_browser(
            &output,
            AuthLoginOptions {
                console: true,
                ..Default::default()
            },
            "console-code",
        );

        assert_eq!(code, 0, "{:?}", written(&output));
        assert_eq!(
            written(&output),
            [("stdout", "Login successful.\n".to_string())]
        );
        assert!(
            manual
                .as_str()
                .starts_with(&format!("{}?", config.console_authorize_url)),
            "{manual}"
        );
        assert!(
            response.starts_with("HTTP/1.1 302")
                && response.contains(&format!("Location: {}\r\n", config.console_success_url)),
            "{response}"
        );
        assert_eq!(
            routes(&server),
            [
                "POST /v1/oauth/token",
                "GET /api/oauth/profile",
                "GET /api/oauth/claude_cli/roles",
                "POST /api/oauth/claude_cli/create_api_key",
            ]
        );
        assert_eq!(
            server.requests()[3].header("authorization"),
            Some("Bearer console-access")
        );
        assert!(
            !server
                .config_home()
                .join(crate::utils::secure_storage::plain_text_storage::get_storage_file_name())
                .exists()
        );
        let events = events("tengu_oauth");
        assert_eq!(
            events.first(),
            Some(&(
                "tengu_oauth_flow_start".to_string(),
                serde_json::json!({"loginWithClaudeAi": false})
            ))
        );
        assert_eq!(
            events.last(),
            Some(&(
                "tengu_oauth_success".to_string(),
                serde_json::json!({"loginWithClaudeAi": false})
            ))
        );
    }

    /// CC `auth.ts:205-209` and utils/auth.ts `:1923-1999`, the gate open: a
    /// login into an organization other than the managed settings'
    /// `forceLoginOrgUUID` is installed, then the check fetches the profile
    /// once more and the login fails with CC's message, without a success;
    /// the installed tokens stay (CC does not roll them back).
    #[test]
    fn login_through_the_browser_into_another_organization_fails_the_check() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _refresh = EnvVarGuard::unset("CLAUDE_CODE_OAUTH_REFRESH_TOKEN");
        crate::utils::process_runtime::initialize_test_process_runtime();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let managed = server.config_home().join("managed");
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::write(
            managed.join("managed-settings.json"),
            r#"{"forceLoginOrgUUID":"required-org"}"#,
        )
        .unwrap();
        let _managed = EnvVarGuard::set("CLAUDE_CODE_MANAGED_SETTINGS_PATH", &managed);
        crate::utils::settings::settings_cache::reset_settings_cache();
        crate::utils::config::clear_global_config_cache_for_testing();
        crate::utils::auth::clear_oauth_token_cache();
        let output = capture_output_for_test();

        let (code, response, manual, _) =
            login_through_the_browser(&output, AuthLoginOptions::default(), "browser-code");
        crate::utils::settings::settings_cache::reset_settings_cache();

        assert_eq!(code, 1);
        assert_eq!(
            manual
                .query_pairs()
                .find(|(key, _)| key == "orgUUID")
                .map(|(_, value)| value.into_owned())
                .as_deref(),
            Some("required-org")
        );
        assert!(response.starts_with("HTTP/1.1 302"), "{response}");
        assert_eq!(
            written(&output),
            [(
                "stderr",
                "Your authentication token belongs to organization fake-org,\n\
                 but this machine requires organization required-org.\n\n\
                 Please log in with the correct organization: claude auth login\n"
                    .to_string()
            )]
        );
        assert_eq!(
            routes(&server),
            [
                "POST /v1/oauth/token",
                "GET /api/oauth/profile",
                "GET /api/oauth/claude_cli/roles",
                "GET /api/organization/claude_code_first_token_date",
                "GET /api/oauth/profile",
            ]
        );
        assert_eq!(
            server.requests()[4].header("authorization"),
            Some("Bearer fake-oauth-access")
        );
        assert_eq!(
            stored_credentials(&server)["claudeAiOauth"]["accessToken"],
            crate::utils::test_env::FakeOAuthServer::ACCESS_TOKEN
        );
        let events = events("tengu_oauth");
        assert!(
            !events.iter().any(|(name, _)| name == "tengu_oauth_success"),
            "{events:?}"
        );
    }

    /// The environment `auth_status` reads, cleared; a config of the test's
    /// own; and a config home of its own, without the harness' logged-in
    /// identity (justfile `_prep`), where `write_credentials` stores one and
    /// the managed settings file is looked for (`write_managed_settings`).
    ///
    /// The proxy and certificate variables go too: the provider properties
    /// list them (`--text`), and `auth_status` makes no request the harness'
    /// unusable proxy would have to stop.
    struct StatusEnvironment {
        config_home: std::path::PathBuf,
        _guards: Vec<EnvVarGuard>,
    }

    impl StatusEnvironment {
        fn new(config: crate::utils::config::GlobalConfig) -> Self {
            let config_home = crate::utils::node_os::tmpdir()
                .join(format!("cometix-auth-status-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&config_home).unwrap();
            let mut guards: Vec<EnvVarGuard> = [
                "CI",
                "NODE_ENV",
                "IS_DEMO",
                "CLAUDE_CODE_SIMPLE",
                "ANTHROPIC_UNIX_SOCKET",
                "ANTHROPIC_API_KEY",
                "ANTHROPIC_AUTH_TOKEN",
                "CLAUDE_CODE_OAUTH_TOKEN",
                "CLAUDE_CODE_API_KEY_FILE_DESCRIPTOR",
                "CLAUDE_CODE_USE_BEDROCK",
                "CLAUDE_CODE_USE_VERTEX",
                "CLAUDE_CODE_USE_FOUNDRY",
                "ANTHROPIC_BASE_URL",
                "https_proxy",
                "HTTPS_PROXY",
                "http_proxy",
                "HTTP_PROXY",
                "NODE_EXTRA_CA_CERTS",
                "CLAUDE_CODE_CLIENT_CERT",
                "CLAUDE_CODE_CLIENT_KEY",
            ]
            .into_iter()
            .map(EnvVarGuard::unset)
            .collect();
            guards.push(EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home));
            guards.push(EnvVarGuard::set(
                "CLAUDE_CODE_MANAGED_SETTINGS_PATH",
                &config_home,
            ));
            crate::utils::config::set_test_global_config(Some(config));
            Self::clear_caches();
            Self {
                config_home,
                _guards: guards,
            }
        }

        fn clear_caches() {
            crate::utils::auth::clear_oauth_token_cache();
            crate::utils::mtls::clear_mtls_cache();
            crate::utils::settings::settings_cache::reset_settings_cache();
        }

        fn write_managed_settings(&self, settings: serde_json::Value) {
            std::fs::write(
                self.config_home.join("managed-settings.json"),
                settings.to_string(),
            )
            .unwrap();
            Self::clear_caches();
        }

        /// Stored Claude.ai tokens with `subscription_type`.
        fn write_credentials(&self, subscription_type: &str) {
            std::fs::write(
                self.config_home.join(
                    crate::utils::secure_storage::plain_text_storage::get_storage_file_name(),
                ),
                serde_json::json!({
                    "claudeAiOauth": {
                        "accessToken": "sk-ant-oat01-test",
                        "refreshToken": "sk-ant-ort01-test",
                        "expiresAt": 99_999_999_999_999u64,
                        "scopes": ["user:inference", "user:profile"],
                        "subscriptionType": subscription_type,
                    }
                })
                .to_string(),
            )
            .unwrap();
            crate::utils::auth::clear_oauth_token_cache();
        }
    }

    impl Drop for StatusEnvironment {
        fn drop(&mut self) {
            crate::utils::config::set_test_global_config(None);
            let _ = std::fs::remove_dir_all(&self.config_home);
            Self::clear_caches();
        }
    }

    /// CC `auth.ts:232-319` (JSON): whether the session is logged in, by
    /// which method, the key's source, and for a claude.ai login the stored
    /// account; exit code 0 when logged in.
    #[test]
    fn status_prints_the_login_as_json() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let output = capture_output_for_test();
        let status = |env: &[(&'static str, &'static str)],
                      config,
                      subscription: Option<&str>,
                      managed_settings: Option<serde_json::Value>| {
            let environment = StatusEnvironment::new(config);
            if let Some(subscription) = subscription {
                environment.write_credentials(subscription);
            }
            if let Some(settings) = managed_settings {
                environment.write_managed_settings(settings);
            }
            let _set = env
                .iter()
                .map(|(key, value)| EnvVarGuard::set(key, value))
                .collect::<Vec<_>>();
            let code = auth_status(AuthStatusOptions::default());
            let written = written(&output);
            assert!(written.iter().all(|(stream, _)| *stream == "stdout"));
            let text = written
                .into_iter()
                .map(|(_, text)| text)
                .collect::<String>();
            (code, text)
        };
        let none = crate::utils::config::GlobalConfig::default;
        let with_account = |name: Option<&str>| {
            let mut config = none();
            config.oauth_account = Some(crate::utils::config::AccountInfo {
                email_address: Some("user@example.com".to_string()),
                organization_uuid: Some("org-uuid".to_string()),
                organization_name: name.map(ToOwned::to_owned),
                ..Default::default()
            });
            config
        };

        assert_eq!(
            status(&[], none(), None, None),
            (
                1,
                "{\n  \"loggedIn\": false,\n  \"authMethod\": \"none\",\n  \"apiProvider\": \"firstParty\"\n}\n"
                    .to_string()
            )
        );
        assert_eq!(
            status(&[], with_account(Some("Org")), Some("max"), None),
            (
                0,
                "{\n  \"loggedIn\": true,\n  \"authMethod\": \"claude.ai\",\n  \"apiProvider\": \"firstParty\",\n  \"email\": \"user@example.com\",\n  \"orgId\": \"org-uuid\",\n  \"orgName\": \"Org\",\n  \"subscriptionType\": \"max\"\n}\n"
                    .to_string()
            )
        );
        assert_eq!(
            status(&[("CLAUDE_CODE_OAUTH_TOKEN", "env-token")], none(), None, None),
            (
                0,
                "{\n  \"loggedIn\": true,\n  \"authMethod\": \"oauth_token\",\n  \"apiProvider\": \"firstParty\"\n}\n"
                    .to_string()
            )
        );
        // An unapproved key in the environment: no key source, the variable.
        assert_eq!(
            status(&[("ANTHROPIC_API_KEY", "sk-env")], none(), None, None),
            (
                0,
                "{\n  \"loggedIn\": true,\n  \"authMethod\": \"api_key\",\n  \"apiProvider\": \"firstParty\",\n  \"apiKeySource\": \"ANTHROPIC_API_KEY\"\n}\n"
                    .to_string()
            )
        );
        assert_eq!(
            status(&[("CLAUDE_CODE_USE_BEDROCK", "1")], none(), None, None),
            (
                0,
                "{\n  \"loggedIn\": true,\n  \"authMethod\": \"third_party\",\n  \"apiProvider\": \"bedrock\"\n}\n"
                    .to_string()
            )
        );
        // A `/login managed key` with no token: claude.ai by the key, the
        // absent name and subscription as null.
        let mut managed = with_account(None);
        managed.primary_api_key = Some("sk-managed".to_string());
        assert_eq!(
            status(&[], managed, None, None),
            (
                0,
                "{\n  \"loggedIn\": true,\n  \"authMethod\": \"claude.ai\",\n  \"apiProvider\": \"firstParty\",\n  \"apiKeySource\": \"/login managed key\",\n  \"email\": \"user@example.com\",\n  \"orgId\": \"org-uuid\",\n  \"orgName\": null,\n  \"subscriptionType\": null\n}\n"
                    .to_string()
            )
        );
        // A helper from the managed settings: the helper's method and its
        // source, whatever its cache holds (the command is not run).
        assert_eq!(
            status(
                &[],
                none(),
                None,
                Some(serde_json::json!({"apiKeyHelper": "printf helper-key"}))
            ),
            (
                0,
                "{\n  \"loggedIn\": true,\n  \"authMethod\": \"api_key_helper\",\n  \"apiProvider\": \"firstParty\",\n  \"apiKeySource\": \"apiKeyHelper\"\n}\n"
                    .to_string()
            )
        );
        // A third-party provider outranks a stored claude.ai login.
        assert_eq!(
            status(
                &[("CLAUDE_CODE_USE_BEDROCK", "1")],
                with_account(Some("Org")),
                Some("max"),
                None
            ),
            (
                0,
                "{\n  \"loggedIn\": true,\n  \"authMethod\": \"third_party\",\n  \"apiProvider\": \"bedrock\"\n}\n"
                    .to_string()
            )
        );
    }

    /// CC `auth.ts:262-293` (`--text`): the account and provider properties,
    /// `none` skipped; an environment key nothing else names; the not-logged-in
    /// hint.
    #[test]
    fn status_prints_the_properties_as_text() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let output = capture_output_for_test();
        let status = |env: &[(&'static str, &'static str)], subscription: Option<&str>| {
            let mut config = crate::utils::config::GlobalConfig::default();
            config.oauth_account = Some(crate::utils::config::AccountInfo {
                email_address: Some("user@example.com".to_string()),
                organization_name: Some("Org".to_string()),
                ..Default::default()
            });
            let environment = StatusEnvironment::new(config);
            if let Some(subscription) = subscription {
                environment.write_credentials(subscription);
            }
            let _set = env
                .iter()
                .map(|(key, value)| EnvVarGuard::set(key, value))
                .collect::<Vec<_>>();
            let code = auth_status(AuthStatusOptions {
                text: true,
                ..Default::default()
            });
            let written = written(&output);
            assert!(written.iter().all(|(stream, _)| *stream == "stdout"));
            let text = written
                .into_iter()
                .map(|(_, text)| text)
                .collect::<String>();
            (code, text)
        };

        assert_eq!(
            status(&[], Some("max")),
            (
                0,
                "Login method: Claude Max Account\nOrganization: Org\nEmail: user@example.com\n"
                    .to_string()
            )
        );
        assert_eq!(
            status(&[("CLAUDE_CODE_OAUTH_TOKEN", "env-token")], None),
            (0, "Auth token: CLAUDE_CODE_OAUTH_TOKEN\n".to_string())
        );
        // The token source is `none`, skipped; the key is unapproved.
        assert_eq!(
            status(&[("ANTHROPIC_API_KEY", "sk-env")], None),
            (0, "API key: ANTHROPIC_API_KEY\n".to_string())
        );
        // With another property written, the environment key adds nothing.
        assert_eq!(
            status(
                &[
                    ("ANTHROPIC_API_KEY", "sk-env"),
                    ("CLAUDE_CODE_OAUTH_TOKEN", "env-token")
                ],
                None
            ),
            (0, "Auth token: CLAUDE_CODE_OAUTH_TOKEN\n".to_string())
        );
        assert_eq!(
            status(&[], None),
            (
                1,
                "Not logged in. Run claude auth login to authenticate.\n".to_string()
            )
        );
    }

    /// CC `auth.ts:321-330`: the closed gate refuses the logout, reported
    /// without its cause. In a config home of its own: opened, the gate lets
    /// the logout delete the stored credentials, and the harness' identity is
    /// every test's of the run.
    #[test]
    fn logout_reports_a_refused_logout() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _settings = crate::utils::test_env::IsolatedProjectSettings::pin();
        let config_home = crate::utils::node_os::tmpdir()
            .join(format!("cometix-auth-logout-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&config_home).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home);
        let output = capture_output_for_test();
        assert_eq!(block_on(auth_logout()), 1);
        let _ = std::fs::remove_dir_all(&config_home);
        assert_eq!(
            written(&output),
            [("stderr", "Failed to log out.\n".to_string())]
        );
    }

    /// With the OAuth gate closed the logout refuses first: the refusal is
    /// returned and the config is untouched.
    #[test]
    fn installing_is_refused_before_anything_changes() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root =
            std::env::temp_dir().join(format!("cometix-install-tokens-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        crate::utils::config::save_global_config(|config| {
            config.has_completed_onboarding = Some(true);
        })
        .unwrap();
        let path = crate::utils::env::get_global_claude_file();
        let before = std::fs::read(&path).unwrap();

        let tokens = ClaudeAiOAuthTokensSnapshot {
            access_token: "new-access".to_string(),
            refresh_token: Some("new-refresh".to_string()),
            expires_at: Some(1_900_000_000_000),
            scopes: vec!["user:inference".to_string()],
            subscription_type: None,
            rate_limit_tier: None,
            profile: Some(OAuthProfileResponse::default()),
            token_account: None,
        };
        let error = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(install_oauth_tokens(&tokens))
            .unwrap_err();
        assert!(error.is::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(&root);
    }
}
