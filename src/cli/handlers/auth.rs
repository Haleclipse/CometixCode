//! Maps to: CC `cli/handlers/auth.ts`. `installOAuthTokens` is ported: the
//! login success path shared by `ConsoleOAuthFlow`, `claude auth login` and
//! print's `claude_authenticate`. `authLogin`, `authStatus` and `authLogout`
//! wait for the subcommand dispatch (SL-3d).

use crate::services::oauth::client::StoreOAuthAccountInfo;
use crate::services::oauth::get_oauth_profile::OAuthProfileResponse;
use crate::utils::auth::{ClaudeAiOAuthTokensSnapshot, TokenAccount};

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

    /// With the OAuth gate closed the logout refuses first: the refusal is
    /// returned and the config is untouched.
    #[test]
    fn installing_is_refused_before_anything_changes() {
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
