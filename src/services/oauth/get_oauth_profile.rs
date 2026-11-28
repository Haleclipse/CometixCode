//! Maps to: CC `services/oauth/getOauthProfile.ts` — the account and
//! organization profile, fetched with an API key or an OAuth access token.
//!
//! CC's `OAuthProfileResponse` lives in `services/oauth/types.ts`, which the
//! 2.1.88 tree does not carry; the fields here are the ones its 2.1.88 users
//! read (`client.ts` `fetchProfileInfo`, `getOrganizationUUID`,
//! `populateOAuthAccountInfoIfNeeded`; `cli/handlers/auth.ts`
//! `installOAuthTokens`; `hooks/notifs/useCanSwitchToExistingSubscription.tsx:53-66`;
//! `commands/upgrade/upgrade.tsx:28-31`; `utils/auth.ts:1958-1972`), each
//! optional — `account` and `organization` too, which CC reads with `?.` —
//! unknown ones ignored. A 2xx body that is not JSON fails here, where axios
//! hands it back as a string.

use crate::constants::oauth::{OAUTH_BETA_HEADER, OauthConfig, get_oauth_config};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// The profile response's `account`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct OAuthProfileAccount {
    pub uuid: Option<String>,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub created_at: Option<String>,
    pub has_claude_max: Option<bool>,
    pub has_claude_pro: Option<bool>,
}

/// The profile response's `organization`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct OAuthProfileOrganization {
    pub uuid: Option<String>,
    pub organization_type: Option<String>,
    pub rate_limit_tier: Option<String>,
    pub has_extra_usage_enabled: Option<bool>,
    pub billing_type: Option<String>,
    pub subscription_created_at: Option<String>,
}

/// CC `OAuthProfileResponse`, by its 2.1.88 uses.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct OAuthProfileResponse {
    pub account: Option<OAuthProfileAccount>,
    pub organization: Option<OAuthProfileOrganization>,
}

/// The `GET` of `getOauthProfileFromApiKey` (`:19-30`): the CLI profile of
/// `account_uuid`, with the API key and the OAuth beta header, 10 s.
fn profile_from_api_key_request(
    client: &reqwest::Client,
    config: &OauthConfig,
    api_key: &str,
    account_uuid: &str,
) -> anyhow::Result<reqwest::Request> {
    // Axios's `params`; an account UUID has no character its encoder and
    // `URLSearchParams` treat differently.
    let mut url = url::Url::parse(&format!("{}/api/claude_cli_profile", config.base_api_url))?;
    url.query_pairs_mut()
        .append_pair("account_uuid", account_uuid);
    Ok(client
        .get(url)
        .header("x-api-key", api_key)
        .header("anthropic-beta", OAUTH_BETA_HEADER)
        .timeout(Duration::from_millis(10_000))
        .build()?)
}

/// The `GET` of `getOauthProfileFromOauthToken` (`:40-48`): the OAuth profile,
/// with the bearer token, 10 s.
fn profile_from_oauth_token_request(
    client: &reqwest::Client,
    config: &OauthConfig,
    access_token: &str,
) -> anyhow::Result<reqwest::Request> {
    Ok(client
        .get(format!("{}/api/oauth/profile", config.base_api_url))
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {access_token}"),
        )
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .timeout(Duration::from_millis(10_000))
        .build()?)
}

/// Sends a prepared profile request as CC's `axios.get` does: a response
/// outside 2xx is axios's error. The send is a closed outlet of the
/// user-authorized L2 OAuth gate.
async fn fetch_profile(
    client: &reqwest::Client,
    request: reqwest::Request,
) -> anyhow::Result<OAuthProfileResponse> {
    if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
        return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
    }
    let response = client.execute(request).await.map_err(|error| {
        if error.is_timeout() {
            anyhow::anyhow!("timeout of 10000ms exceeded")
        } else {
            anyhow::Error::new(error)
        }
    })?;
    if !response.status().is_success() {
        anyhow::bail!(
            "Request failed with status code {}",
            response.status().as_u16()
        );
    }
    Ok(response.json::<OAuthProfileResponse>().await?)
}

/// Maps to: CC `getOauthProfile.ts:7-35` `getOauthProfileFromApiKey`: needs
/// both the stored account UUID and an API key, the key read first as at the
/// source (`:13`); a failure is logged and yields none.
pub async fn get_oauth_profile_from_api_key() -> Option<OAuthProfileResponse> {
    let config = crate::utils::config::load_global_config();
    let account_uuid = config
        .oauth_account
        .and_then(|account| account.account_uuid);
    let api_key = crate::utils::auth::get_anthropic_api_key();
    let account_uuid = account_uuid.filter(|uuid| !uuid.is_empty())?;
    let api_key = api_key.filter(|key| !key.is_empty())?;
    let result = async {
        let oauth_config = get_oauth_config()?;
        let client = crate::utils::proxy::create_axios_instance()?.build()?;
        let request =
            profile_from_api_key_request(&client, &oauth_config, &api_key, &account_uuid)?;
        fetch_profile(&client, request).await
    }
    .await;
    log_failure(result)
}

/// Maps to: CC `getOauthProfile.ts:37-53` `getOauthProfileFromOauthToken`: a
/// failure is logged and yields none.
pub async fn get_oauth_profile_from_oauth_token(
    access_token: &str,
) -> Option<OAuthProfileResponse> {
    let result = async {
        let oauth_config = get_oauth_config()?;
        let client = crate::utils::proxy::create_axios_instance()?.build()?;
        let request = profile_from_oauth_token_request(&client, &oauth_config, access_token)?;
        fetch_profile(&client, request).await
    }
    .await;
    log_failure(result)
}

/// CC's `catch (error) { logError(error) }`, returning `undefined`.
fn log_failure(result: anyhow::Result<OAuthProfileResponse>) -> Option<OAuthProfileResponse> {
    match result {
        Ok(profile) => Some(profile),
        Err(error) => {
            crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header<'a>(request: &'a reqwest::Request, name: &str) -> Option<&'a str> {
        request
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
    }

    /// CC `:19-30`: the CLI profile endpoint with the account UUID, the API
    /// key and the OAuth beta header, 10 s.
    #[test]
    fn the_api_key_profile_request_matches_official() {
        let config = get_oauth_config().unwrap();
        let client = crate::utils::proxy::create_axios_instance()
            .unwrap()
            .build()
            .unwrap();
        let request = profile_from_api_key_request(&client, &config, "sk-test", "acct-1").unwrap();
        assert_eq!(request.method(), reqwest::Method::GET);
        assert_eq!(
            request.url().as_str(),
            "https://api.anthropic.com/api/claude_cli_profile?account_uuid=acct-1"
        );
        assert_eq!(header(&request, "x-api-key"), Some("sk-test"));
        assert_eq!(header(&request, "anthropic-beta"), Some(OAUTH_BETA_HEADER));
        assert_eq!(request.timeout(), Some(&Duration::from_millis(10_000)));
    }

    /// CC `:40-48`: the OAuth profile endpoint with the bearer token, 10 s.
    #[test]
    fn the_oauth_token_profile_request_matches_official() {
        let config = get_oauth_config().unwrap();
        let client = crate::utils::proxy::create_axios_instance()
            .unwrap()
            .build()
            .unwrap();
        let request = profile_from_oauth_token_request(&client, &config, "at-1").unwrap();
        assert_eq!(
            request.url().as_str(),
            "https://api.anthropic.com/api/oauth/profile"
        );
        assert_eq!(header(&request, "authorization"), Some("Bearer at-1"));
        assert_eq!(header(&request, "content-type"), Some("application/json"));
        assert_eq!(request.timeout(), Some(&Duration::from_millis(10_000)));
    }

    /// The fields CC reads, from a response carrying others too; a null
    /// `organization` or `account` is none, as CC's `?.` reads it.
    #[test]
    fn a_profile_response_parses_the_fields_official_reads() {
        let profile: OAuthProfileResponse = serde_json::from_value(serde_json::json!({
            "account": {"uuid": "a", "email": "e@x", "display_name": "D",
                        "created_at": "2025-01-01", "has_claude_max": true,
                        "has_claude_pro": false, "extra": 1},
            "organization": {"uuid": "o", "organization_type": "claude_max",
                             "rate_limit_tier": "t", "has_extra_usage_enabled": true,
                             "billing_type": "stripe", "subscription_created_at": "2025-02-02"}
        }))
        .unwrap();
        let account = profile.account.unwrap();
        assert_eq!(account.uuid.as_deref(), Some("a"));
        assert_eq!(account.email.as_deref(), Some("e@x"));
        assert_eq!(account.has_claude_max, Some(true));
        assert_eq!(account.has_claude_pro, Some(false));
        let organization = profile.organization.unwrap();
        assert_eq!(
            organization.organization_type.as_deref(),
            Some("claude_max")
        );
        assert_eq!(organization.has_extra_usage_enabled, Some(true));
        let nulls: OAuthProfileResponse =
            serde_json::from_value(serde_json::json!({"account": null, "organization": null}))
                .unwrap();
        assert_eq!(nulls, OAuthProfileResponse::default());
        let empty: OAuthProfileResponse = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(empty, OAuthProfileResponse::default());
    }

    /// The send is a closed outlet of the OAuth gate (asserted directly: the
    /// test network fence would also yield none without it), and the public
    /// function logs the failure and yields none, as CC's catch does.
    #[tokio::test]
    async fn the_send_is_closed_by_the_oauth_gate() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let config = get_oauth_config().unwrap();
        let client = crate::utils::proxy::create_axios_instance()
            .unwrap()
            .build()
            .unwrap();
        let request = profile_from_oauth_token_request(&client, &config, "at-1").unwrap();
        let error = fetch_profile(&client, request).await.unwrap_err();
        assert!(error.is::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>());
        assert_eq!(get_oauth_profile_from_oauth_token("at-1").await, None);
    }
}
