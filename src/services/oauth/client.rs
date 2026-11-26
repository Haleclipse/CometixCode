//! Claude OAuth client transport.
//! Maps to: CC `services/oauth/client.ts`.
//!
//! The authorize URL, the code exchange, the profile, the roles, the stored
//! account and API-key creation are ported, each send behind the L2 OAuth
//! gate; the token refresh serves the MCP proxy. The refresh's profile
//! enrichment remains an explicit partial seam.

use crate::constants::oauth::{
    ALL_OAUTH_SCOPES, CLAUDE_AI_INFERENCE_SCOPE, CLAUDE_AI_OAUTH_SCOPES, get_oauth_config,
};
use crate::utils::auth::ClaudeAiOAuthTokensSnapshot;
use serde_json::Value;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The options of CC `buildAuthUrl` (`services/oauth/client.ts:46-67`).
#[derive(Clone, Debug, Default)]
pub struct BuildAuthUrlOptions<'a> {
    pub code_challenge: &'a str,
    pub state: &'a str,
    pub port: u16,
    pub is_manual: bool,
    pub login_with_claude_ai: bool,
    pub inference_only: bool,
    pub org_uuid: Option<&'a str>,
    pub login_hint: Option<&'a str>,
    pub login_method: Option<&'a str>,
}

/// Maps to: CC `services/oauth/client.ts:46-105` `buildAuthUrl`: the
/// authorize URL with its query appended as `URLSearchParams.append` writes
/// it (`application/x-www-form-urlencoded`, which `url`'s `append_pair`
/// shares). `orgUUID`, `login_hint` and `login_method` are appended only
/// when truthy, so an empty string adds nothing.
pub fn build_auth_url(options: &BuildAuthUrlOptions<'_>) -> anyhow::Result<String> {
    let config = get_oauth_config()?;
    let auth_url_base = if options.login_with_claude_ai {
        &config.claude_ai_authorize_url
    } else {
        &config.console_authorize_url
    };
    let mut auth_url = url::Url::parse(auth_url_base)?;
    let redirect_uri = if options.is_manual {
        config.manual_redirect_url.clone()
    } else {
        format!("http://localhost:{}/callback", options.port)
    };
    let scope = if options.inference_only {
        CLAUDE_AI_INFERENCE_SCOPE.to_string()
    } else {
        ALL_OAUTH_SCOPES.join(" ")
    };
    {
        let mut query = append_search_params(&mut auth_url);
        // This tells the login page to show Claude Max upsell (`:72`).
        query.append_pair("code", "true");
        query.append_pair("client_id", &config.client_id);
        query.append_pair("response_type", "code");
        query.append_pair("redirect_uri", &redirect_uri);
        query.append_pair("scope", &scope);
        query.append_pair("code_challenge", options.code_challenge);
        query.append_pair("code_challenge_method", "S256");
        query.append_pair("state", options.state);
        let optional = [
            ("orgUUID", options.org_uuid),
            ("login_hint", options.login_hint),
            ("login_method", options.login_method),
        ];
        for (name, value) in optional {
            if let Some(value) = value.filter(|value| !value.is_empty()) {
                query.append_pair(name, value);
            }
        }
    }
    Ok(auth_url.to_string())
}

/// The query of `url` as `URLSearchParams.append` leaves it: a query the URL
/// already has is parsed and re-serialized (`?k` becomes `?k=`, `%20` becomes
/// `+`), where `url`'s `query_pairs_mut` keeps it as it was. Appending goes
/// through the returned serializer.
fn append_search_params(
    url: &mut url::Url,
) -> url::form_urlencoded::Serializer<'_, url::UrlQuery<'_>> {
    let existing = url.query_pairs().into_owned().collect::<Vec<_>>();
    url.set_query(None);
    let mut query = url.query_pairs_mut();
    query.extend_pairs(existing);
    query
}

/// Maps to: CC `services/oauth/client.ts:38-40` `shouldUseClaudeAIAuth`.
pub fn should_use_claude_ai_auth(scopes: Option<&[String]>) -> bool {
    scopes.is_some_and(|scopes| {
        scopes
            .iter()
            .any(|scope| scope == CLAUDE_AI_INFERENCE_SCOPE)
    })
}

/// Maps to: CC `services/oauth/client.ts:42-44` `parseScopes`.
pub fn parse_scopes(scope_string: Option<&str>) -> Vec<String> {
    scope_string
        .map(|scope_string| {
            scope_string
                .split(' ')
                .filter(|scope| !scope.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Maps to: CC `services/oauth/client.ts:344-352` `isOAuthTokenExpired`.
pub fn is_oauth_token_expired(expires_at: Option<u64>) -> bool {
    let Some(expires_at) = expires_at else {
        return false;
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default();
    now.saturating_add(5 * 60 * 1000) >= expires_at
}

#[cfg(test)]
static LAST_PREPARED_REFRESH_REQUEST: std::sync::Mutex<Option<(String, Value)>> =
    std::sync::Mutex::new(None);

/// Maps to: CC `services/oauth/client.ts:146-274` `refreshOAuthToken`.
///
/// The existing Rust token snapshot is the typed transport used by the live MCP
/// proxy caller. Requested scopes model the source `options.scopes`; an absent
/// or empty list delegates to canonical `CLAUDE_AI_OAUTH_SCOPES`.
///
/// Partial seam: the source profile request, global-account update, raw profile,
/// and token-account projection are not available in the current Rust auth
/// lifecycle. Existing subscription/rate-limit values are therefore carried
/// through unchanged. The current transport also preserves its prior scope and
/// one-hour expiry fallbacks for incomplete refresh responses.
pub async fn refresh_oauth_token(
    tokens: &ClaudeAiOAuthTokensSnapshot,
    requested_scopes: Option<&[String]>,
) -> anyhow::Result<ClaudeAiOAuthTokensSnapshot> {
    let refresh_token = tokens
        .refresh_token
        .as_deref()
        .filter(|refresh_token| !refresh_token.is_empty())
        .ok_or_else(|| anyhow::anyhow!("OAuth refresh token is unavailable"))?;
    let config = get_oauth_config()?;
    let requested_scopes = requested_scopes
        .filter(|scopes| !scopes.is_empty())
        .map(|scopes| scopes.to_vec())
        .unwrap_or_else(|| {
            CLAUDE_AI_OAUTH_SCOPES
                .iter()
                .map(|scope| (*scope).to_string())
                .collect()
        });
    let body = serde_json::json!({
        "grant_type": "refresh_token",
        "refresh_token": refresh_token,
        "client_id": config.client_id,
        "scope": requested_scopes.join(" "),
    });
    #[cfg(test)]
    {
        *LAST_PREPARED_REFRESH_REQUEST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((config.token_url.clone(), body.clone()));
    }

    // CC `axios.post` (`client.ts:166-169`), through the global interceptor;
    // `create_axios_instance` resolves the same proxy, NO_PROXY, mTLS and CA.
    let client = crate::utils::proxy::create_axios_instance()?
        .timeout(Duration::from_millis(15_000))
        .build()?;
    let request = client
        .post(&config.token_url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&body);
    // Deviation (user-authorized): refreshing rotates the refresh token on the
    // server, so with Claude Code's stores read-only it would spend Claude
    // Code's token without being able to save the new one.
    crate::constants::oauth::refuse_write_to_claude_code_credential_stores(
        crate::constants::oauth::USE_CLAUDE_CODE_CREDENTIAL_STORES,
    )?;
    // Deviation (L2, user-authorized OAuth safety gate): CC
    // `services/oauth/client.ts:169-174` sends the prepared refresh request;
    // Cometix fails closed at the final HTTP outlet with no runtime bypass.
    if !crate::constants::oauth::OAUTH_CREDENTIAL_SIDE_EFFECTS_ENABLED {
        return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
    }
    let response = request.send().await?;
    if response.status() != reqwest::StatusCode::OK {
        anyhow::bail!("Token refresh failed: {}", response.status());
    }

    let data = response.json::<Value>().await?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default();

    // CC: success/failure logEvent calls join with the intentionally omitted
    // analytics subsystem; this source owner keeps the live transport result.
    let access_token = data
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| anyhow::anyhow!("Token refresh did not return access_token"))?
        .to_string();
    let refresh_token = data
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| tokens.refresh_token.clone());
    let expires_in_secs = data
        .get("expires_in")
        .and_then(Value::as_u64)
        .unwrap_or(3600);
    let parsed_scopes = parse_scopes(data.get("scope").and_then(Value::as_str));
    let scopes = if parsed_scopes.is_empty() {
        tokens.scopes.clone()
    } else {
        parsed_scopes
    };
    Ok(ClaudeAiOAuthTokensSnapshot {
        access_token,
        refresh_token,
        expires_at: Some(now.saturating_add(expires_in_secs.saturating_mul(1000))),
        scopes,
        subscription_type: tokens.subscription_type.clone(),
        rate_limit_tier: tokens.rate_limit_tier.clone(),
    })
}

/// The token response's `account` (CC `OAuthTokenExchangeResponse`, whose
/// `types.ts` the 2.1.88 tree does not carry; fields by their uses).
#[derive(Clone, Debug, Default, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct OAuthTokenAccount {
    pub uuid: Option<String>,
    pub email_address: Option<String>,
}

/// The token response's `organization`.
#[derive(Clone, Debug, Default, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct OAuthTokenOrganization {
    pub uuid: Option<String>,
}

/// CC `OAuthTokenExchangeResponse`, by its 2.1.88 uses (`index.ts`
/// `formatTokens`, `refreshOAuthToken`); every field may be absent or null,
/// and `expires_in` is a JS number.
#[derive(Clone, Debug, Default, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct OAuthTokenExchangeResponse {
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    pub expires_in: Option<f64>,
    pub scope: Option<String>,
    pub account: Option<OAuthTokenAccount>,
    pub organization: Option<OAuthTokenOrganization>,
}

/// The JSON `POST` of `exchangeCodeForTokens` (`:115-133`), 15 s.
#[allow(clippy::too_many_arguments)]
fn exchange_code_request(
    client: &reqwest::Client,
    config: &crate::constants::oauth::OauthConfig,
    authorization_code: &str,
    state: &str,
    code_verifier: &str,
    port: u16,
    use_manual_redirect: bool,
    expires_in: Option<u64>,
) -> anyhow::Result<reqwest::Request> {
    let redirect_uri = if use_manual_redirect {
        config.manual_redirect_url.clone()
    } else {
        format!("http://localhost:{port}/callback")
    };
    let mut body = serde_json::json!({
        "grant_type": "authorization_code",
        "code": authorization_code,
        "redirect_uri": redirect_uri,
        "client_id": config.client_id,
        "code_verifier": code_verifier,
        "state": state,
    });
    if let Some(expires_in) = expires_in {
        body["expires_in"] = expires_in.into();
    }
    Ok(client
        .post(&config.token_url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&body)
        .timeout(Duration::from_millis(15_000))
        .build()?)
}

/// Axios's error for a response outside 2xx (its default `validateStatus`),
/// and for a timeout.
fn axios_send_error(error: reqwest::Error, timeout_ms: u64) -> anyhow::Error {
    if error.is_timeout() {
        anyhow::anyhow!("timeout of {timeout_ms}ms exceeded")
    } else {
        anyhow::Error::new(error)
    }
}

fn axios_status_error(status: reqwest::StatusCode) -> Option<anyhow::Error> {
    (!status.is_success())
        .then(|| anyhow::anyhow!("Request failed with status code {}", status.as_u16()))
}

/// The status text axios reports: the reason phrase, which reqwest does not
/// keep, so the canonical one.
fn status_text(status: reqwest::StatusCode) -> &'static str {
    status.canonical_reason().unwrap_or("")
}

/// Maps to: CC `services/oauth/client.ts:107-144` `exchangeCodeForTokens`.
/// Axios rejects a status outside 2xx before CC's own check, which therefore
/// only sees another 2xx; the send is a closed outlet of the L2 OAuth gate.
pub async fn exchange_code_for_tokens(
    authorization_code: &str,
    state: &str,
    code_verifier: &str,
    port: u16,
    use_manual_redirect: bool,
    expires_in: Option<u64>,
) -> anyhow::Result<OAuthTokenExchangeResponse> {
    let config = get_oauth_config()?;
    let client = crate::utils::proxy::create_axios_instance()?.build()?;
    let request = exchange_code_request(
        &client,
        &config,
        authorization_code,
        state,
        code_verifier,
        port,
        use_manual_redirect,
        expires_in,
    )?;
    if !crate::constants::oauth::OAUTH_CREDENTIAL_SIDE_EFFECTS_ENABLED {
        return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
    }
    let response = client
        .execute(request)
        .await
        .map_err(|error| axios_send_error(error, 15_000))?;
    let status = response.status();
    if let Some(error) = axios_status_error(status) {
        return Err(error);
    }
    if status != reqwest::StatusCode::OK {
        anyhow::bail!(exchange_status_error(status));
    }
    crate::services::analytics::log_event(
        "tengu_oauth_token_exchange_success",
        serde_json::json!({}),
    );
    Ok(response.json::<OAuthTokenExchangeResponse>().await?)
}

/// CC `:135-141`: the message for a status other than 200.
fn exchange_status_error(status: reqwest::StatusCode) -> String {
    if status == reqwest::StatusCode::UNAUTHORIZED {
        "Authentication failed: Invalid authorization code".to_string()
    } else {
        format!(
            "Token exchange failed ({}): {}",
            status.as_u16(),
            status_text(status)
        )
    }
}

/// CC `UserRolesResponse`, by its 2.1.88 uses (`fetchAndStoreUserRoles`).
#[derive(Clone, Debug, Default, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct UserRolesResponse {
    pub organization_role: Option<String>,
    pub workspace_role: Option<String>,
    pub organization_name: Option<String>,
}

/// Maps to: CC `services/oauth/client.ts:276-309` `fetchAndStoreUserRoles`:
/// the roles from `ROLES_URL`, merged into the stored account, which must
/// exist.
pub async fn fetch_and_store_user_roles(access_token: &str) -> anyhow::Result<()> {
    let config = get_oauth_config()?;
    let client = crate::utils::proxy::create_axios_instance()?.build()?;
    let request = roles_request(&client, &config, access_token)?;
    if !crate::constants::oauth::OAUTH_CREDENTIAL_SIDE_EFFECTS_ENABLED {
        return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
    }
    let response = client.execute(request).await?;
    let status = response.status();
    if let Some(error) = axios_status_error(status) {
        return Err(error);
    }
    if status != reqwest::StatusCode::OK {
        anyhow::bail!("Failed to fetch user roles: {}", status_text(status));
    }
    let data = response.json::<UserRolesResponse>().await?;
    store_user_roles(&data)
}

/// The `GET` of `fetchAndStoreUserRoles` (`:279-281`): `ROLES_URL` with the
/// bearer token, no timeout.
fn roles_request(
    client: &reqwest::Client,
    config: &crate::constants::oauth::OauthConfig,
    access_token: &str,
) -> anyhow::Result<reqwest::Request> {
    Ok(client
        .get(&config.roles_url)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {access_token}"),
        )
        .build()?)
}

/// CC `:287-308`: no stored account is an error; otherwise its roles become
/// the response's, absent ones removed as the spread of `undefined` does.
fn store_user_roles(data: &UserRolesResponse) -> anyhow::Result<()> {
    if crate::utils::config::load_global_config()
        .oauth_account
        .is_none()
    {
        anyhow::bail!("OAuth account information not found in config");
    }
    crate::utils::config::save_global_config(|current| {
        if let Some(account) = current.oauth_account.as_mut() {
            account.organization_role = data.organization_role.clone();
            account.workspace_role = data.workspace_role.clone();
            account.organization_name = data.organization_name.clone();
        }
    })?;
    crate::services::analytics::log_event(
        "tengu_oauth_roles_stored",
        serde_json::json!({ "org_role": data.organization_role }),
    );
    Ok(())
}

/// Maps to: CC `services/oauth/client.ts:311-342` `createAndStoreApiKey`: an
/// API key minted with the access token and saved with
/// [`crate::utils::auth::save_api_key`]; a response without one is `None`.
/// Every failure, the save's included, is logged and returned. The send is a
/// closed outlet of the L2 OAuth gate.
pub async fn create_and_store_api_key(access_token: &str) -> anyhow::Result<Option<String>> {
    let result: anyhow::Result<Option<String>> = async {
        let config = get_oauth_config()?;
        let client = crate::utils::proxy::create_axios_instance()?.build()?;
        let request = api_key_request(&client, &config, access_token)?;
        if !crate::constants::oauth::OAUTH_CREDENTIAL_SIDE_EFFECTS_ENABLED {
            return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
        }
        let response = client.execute(request).await?;
        let status = response.status();
        if let Some(error) = axios_status_error(status) {
            return Err(error);
        }
        let Some(api_key) = raw_key(&response.text().await?)? else {
            return Ok(None);
        };
        crate::utils::auth::save_api_key(&api_key).await?;
        crate::services::analytics::log_event(
            "tengu_oauth_api_key",
            serde_json::json!({ "status": "success", "statusCode": status.as_u16() }),
        );
        Ok(Some(api_key))
    }
    .await;
    if let Err(error) = &result {
        crate::services::analytics::log_event(
            "tengu_oauth_api_key",
            serde_json::json!({ "status": "failure", "error": error.to_string() }),
        );
    }
    result
}

/// The `POST` of `createAndStoreApiKey` (`:315-317`): `API_KEY_URL` with the
/// bearer token, no body, no timeout. Axios gives a POST without a
/// `Content-Type` the form one even when its data is `null`
/// (`lib/core/dispatchRequest.js:42-44` in 1.13.6), and Node's `req.end()`
/// with no body sends `Content-Length: 0`; both are sent here.
fn api_key_request(
    client: &reqwest::Client,
    config: &crate::constants::oauth::OauthConfig,
    access_token: &str,
) -> anyhow::Result<reqwest::Request> {
    Ok(client
        .post(&config.api_key_url)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {access_token}"),
        )
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .header(reqwest::header::CONTENT_LENGTH, "0")
        .build()?)
}

/// CC `response.data?.raw_key` taken when truthy (`:319-320`). Axios hands
/// back a body that is not JSON as a string, which has no `raw_key`.
///
/// Deviation: a truthy `raw_key` that is not a string (CC's type is one)
/// fails as an invalid key here, before any effect. CC hands it to
/// `saveApiKey`, where the pattern tests its string form (Node and Bun
/// alike): an object, an empty array or one of several items fails it; a
/// number or `true` passes it and fails at `slice`, after the keychain steps;
/// a one-item array of key characters passes everything and is stored as an
/// array.
fn raw_key(body: &str) -> anyhow::Result<Option<String>> {
    let Some(raw_key) = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|data| data.get("raw_key").cloned())
    else {
        return Ok(None);
    };
    match raw_key {
        Value::String(key) => Ok((!key.is_empty()).then_some(key)),
        Value::Null | Value::Bool(false) => Ok(None),
        Value::Number(number) if number.as_f64() == Some(0.0) => Ok(None),
        _ => anyhow::bail!(crate::utils::auth::INVALID_API_KEY_FORMAT_MESSAGE),
    }
}

/// What CC `fetchProfileInfo` returns (`:355-364`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProfileInfo {
    pub subscription_type: Option<String>,
    pub display_name: Option<String>,
    pub rate_limit_tier: Option<String>,
    pub has_extra_usage_enabled: Option<bool>,
    pub billing_type: Option<String>,
    pub account_created_at: Option<String>,
    pub subscription_created_at: Option<String>,
    pub raw_profile: Option<super::get_oauth_profile::OAuthProfileResponse>,
}

/// Maps to: CC `services/oauth/client.ts:355-420` `fetchProfileInfo`.
pub async fn fetch_profile_info(access_token: &str) -> ProfileInfo {
    let profile = super::get_oauth_profile::get_oauth_profile_from_oauth_token(access_token).await;
    let info = profile_info(profile);
    crate::services::analytics::log_event(
        "tengu_oauth_profile_fetch_success",
        serde_json::json!({}),
    );
    info
}

/// CC `:365-418`: the organization type as a subscription type (others
/// none), the tier, extra usage and billing type or none, and the display
/// name and dates when truthy.
fn profile_info(profile: Option<super::get_oauth_profile::OAuthProfileResponse>) -> ProfileInfo {
    let organization = profile
        .as_ref()
        .and_then(|profile| profile.organization.as_ref());
    let account = profile
        .as_ref()
        .and_then(|profile| profile.account.as_ref());
    let subscription_type = match organization.and_then(|org| org.organization_type.as_deref()) {
        Some("claude_max") => Some("max"),
        Some("claude_pro") => Some("pro"),
        Some("claude_enterprise") => Some("enterprise"),
        Some("claude_team") => Some("team"),
        _ => None,
    };
    let truthy = |value: Option<&String>| value.filter(|value| !value.is_empty()).cloned();
    ProfileInfo {
        subscription_type: subscription_type.map(str::to_string),
        display_name: truthy(account.and_then(|account| account.display_name.as_ref())),
        rate_limit_tier: organization.and_then(|org| org.rate_limit_tier.clone()),
        has_extra_usage_enabled: organization.and_then(|org| org.has_extra_usage_enabled),
        billing_type: organization.and_then(|org| org.billing_type.clone()),
        account_created_at: truthy(account.and_then(|account| account.created_at.as_ref())),
        subscription_created_at: truthy(
            organization.and_then(|org| org.subscription_created_at.as_ref()),
        ),
        raw_profile: profile,
    }
}

/// Maps to: CC `services/oauth/client.ts:426-445` `getOrganizationUUID`: the
/// stored organization first, else the profile's, which needs an access
/// token with the profile scope.
pub async fn get_organization_uuid() -> Option<String> {
    let stored = crate::utils::config::load_global_config()
        .oauth_account
        .and_then(|account| account.organization_uuid)
        .filter(|uuid| !uuid.is_empty());
    if stored.is_some() {
        return stored;
    }
    let access_token = crate::utils::auth::get_claude_ai_oauth_tokens()?.access_token;
    if !crate::utils::auth::has_profile_scope() {
        return None;
    }
    super::get_oauth_profile::get_oauth_profile_from_oauth_token(&access_token)
        .await?
        .organization?
        .uuid
        .filter(|uuid| !uuid.is_empty())
}

/// The fields of CC `storeOAuthAccountInfo` (`:517-535`). The UUID and the
/// email are typed `string` there but may be `undefined` at run time (a
/// profile without them), which leaves the key out, as none does here.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StoreOAuthAccountInfo {
    pub account_uuid: Option<String>,
    pub email_address: Option<String>,
    pub organization_uuid: Option<String>,
    pub display_name: Option<String>,
    pub has_extra_usage_enabled: Option<bool>,
    pub billing_type: Option<String>,
    pub account_created_at: Option<String>,
    pub subscription_created_at: Option<String>,
}

/// Maps to: CC `services/oauth/client.ts:517-566` `storeOAuthAccountInfo`:
/// the account replaces the stored one unless its eight fields are the same
/// (the display name kept only when truthy), so stored roles go with a
/// replacement as at the source.
pub fn store_oauth_account_info(info: &StoreOAuthAccountInfo) -> anyhow::Result<()> {
    let account_info = crate::utils::config::AccountInfo {
        account_uuid: info.account_uuid.clone(),
        email_address: info.email_address.clone(),
        organization_uuid: info.organization_uuid.clone(),
        has_extra_usage_enabled: info.has_extra_usage_enabled,
        billing_type: info.billing_type.clone(),
        account_created_at: info.account_created_at.clone(),
        subscription_created_at: info.subscription_created_at.clone(),
        display_name: info
            .display_name
            .clone()
            .filter(|display_name| !display_name.is_empty()),
        ..Default::default()
    };
    crate::utils::config::save_global_config(|current| {
        let same = current.oauth_account.as_ref().is_some_and(|stored| {
            stored.account_uuid == account_info.account_uuid
                && stored.email_address == account_info.email_address
                && stored.organization_uuid == account_info.organization_uuid
                && stored.display_name == account_info.display_name
                && stored.has_extra_usage_enabled == account_info.has_extra_usage_enabled
                && stored.billing_type == account_info.billing_type
                && stored.account_created_at == account_info.account_created_at
                && stored.subscription_created_at == account_info.subscription_created_at
        });
        if !same {
            current.oauth_account = Some(account_info);
        }
    })
}

/// Maps to: CC `services/oauth/client.ts:451-515`
/// `populateOAuthAccountInfoIfNeeded`: an SDK-provided account from the
/// environment when none is stored, then — after any in-flight refresh — the
/// profile's account when the stored one lacks the billing type or a date,
/// for a Claude.ai subscriber with the profile scope. Returns whether it
/// stored the profile's.
pub async fn populate_oauth_account_info_if_needed() -> anyhow::Result<bool> {
    use crate::utils::process_env::JsTruthy as _;
    let env_account_uuid = crate::utils::process_env::var("CLAUDE_CODE_ACCOUNT_UUID").truthy();
    let env_user_email = crate::utils::process_env::var("CLAUDE_CODE_USER_EMAIL").truthy();
    let env_organization_uuid =
        crate::utils::process_env::var("CLAUDE_CODE_ORGANIZATION_UUID").truthy();
    let has_env_vars =
        env_account_uuid.is_some() && env_user_email.is_some() && env_organization_uuid.is_some();
    if let (Some(account_uuid), Some(email_address), Some(organization_uuid)) =
        (env_account_uuid, env_user_email, env_organization_uuid)
    {
        if crate::utils::config::load_global_config()
            .oauth_account
            .is_none()
        {
            store_oauth_account_info(&StoreOAuthAccountInfo {
                account_uuid: Some(account_uuid),
                email_address: Some(email_address),
                organization_uuid: Some(organization_uuid),
                ..Default::default()
            })?;
        }
    }

    // CC's `checkAndRefreshOAuthTokenIfNeeded` absorbs refresh errors
    // (`utils/auth.ts:1543-1556`: logged, `false`), so a failed refresh does
    // not stop the profile fetch. The port's helper still surfaces them, the
    // closed OAuth gate's included; this caller logs and goes on, as the API
    // client does (`services/api/client.rs`).
    if let Err(error) = crate::utils::auth::check_and_refresh_oauth_token_if_needed(false).await {
        crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
    }

    let stored = crate::utils::config::load_global_config().oauth_account;
    let complete = stored.as_ref().is_some_and(|account| {
        account.billing_type.is_some()
            && account.account_created_at.is_some()
            && account.subscription_created_at.is_some()
    });
    if complete
        || !crate::utils::auth::is_claude_ai_subscriber()
        || !crate::utils::auth::has_profile_scope()
    {
        return Ok(false);
    }

    let Some(access_token) = crate::utils::auth::get_claude_ai_oauth_tokens()
        .map(|tokens| tokens.access_token)
        .filter(|token| !token.is_empty())
    else {
        return Ok(false);
    };
    let Some(profile) =
        super::get_oauth_profile::get_oauth_profile_from_oauth_token(&access_token).await
    else {
        return Ok(false);
    };
    if has_env_vars {
        crate::utils::debug::log_for_debugging_with_level(
            "OAuth profile fetch succeeded, overriding env var account info",
            crate::utils::debug::DebugLogLevel::Info,
        );
    }
    store_oauth_account_info(&account_info_from_profile(&profile))?;
    Ok(true)
}

/// CC `:499-510`: the account to store from a profile. CC reads
/// `profile.account.uuid` without `?.`, so a profile without an `account`
/// throws there; here its fields are none.
fn account_info_from_profile(
    profile: &super::get_oauth_profile::OAuthProfileResponse,
) -> StoreOAuthAccountInfo {
    let account = profile.account.clone().unwrap_or_default();
    let organization = profile.organization.clone().unwrap_or_default();
    StoreOAuthAccountInfo {
        account_uuid: account.uuid,
        email_address: account.email,
        organization_uuid: organization.uuid,
        display_name: account
            .display_name
            .filter(|display_name| !display_name.is_empty()),
        has_extra_usage_enabled: Some(organization.has_extra_usage_enabled.unwrap_or(false)),
        billing_type: organization.billing_type,
        account_created_at: account.created_at,
        subscription_created_at: organization.subscription_created_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    fn tokens() -> ClaudeAiOAuthTokensSnapshot {
        ClaudeAiOAuthTokensSnapshot {
            access_token: "old-access".to_string(),
            refresh_token: Some("old-refresh".to_string()),
            expires_at: Some(1),
            scopes: vec![CLAUDE_AI_INFERENCE_SCOPE.to_string()],
            subscription_type: Some("pro".to_string()),
            rate_limit_tier: Some("default_claude_pro".to_string()),
        }
    }

    #[test]
    fn should_use_claude_ai_auth_matches_official_scope_check() {
        assert!(!should_use_claude_ai_auth(None));
        assert!(!should_use_claude_ai_auth(Some(&[
            "user:profile".to_string()
        ])));
        assert!(should_use_claude_ai_auth(Some(&[
            "user:profile".to_string(),
            "user:inference".to_string(),
        ])));
    }

    #[test]
    fn parse_scopes_matches_official_space_split() {
        assert_eq!(
            parse_scopes(Some("user:profile  user:inference")),
            vec!["user:profile", "user:inference"]
        );
        assert!(parse_scopes(None).is_empty());
    }

    #[test]
    fn is_oauth_token_expired_matches_official_five_minute_buffer() {
        assert!(!is_oauth_token_expired(None));
        assert!(is_oauth_token_expired(Some(0)));
        assert!(!is_oauth_token_expired(Some(u64::MAX)));
    }

    #[test]
    fn refresh_oauth_token_preserves_canonical_custom_endpoint_validation() {
        let _env_lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _custom = EnvVarGuard::set("CLAUDE_CODE_CUSTOM_OAUTH_URL", "https://evil.example");
        let error = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(refresh_oauth_token(&tokens(), None))
            .expect_err("unapproved endpoint must fail before transport");
        assert_eq!(
            error.to_string(),
            "CLAUDE_CODE_CUSTOM_OAUTH_URL is not an approved endpoint."
        );
    }

    #[test]
    fn refresh_oauth_preparation_and_gate_closed_behavior_match_contract() {
        let _env_lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _local = EnvVarGuard::unset("USE_LOCAL_OAUTH");
        let _api_base = EnvVarGuard::unset("CLAUDE_LOCAL_OAUTH_API_BASE");
        let _staging = EnvVarGuard::unset("USE_STAGING_OAUTH");
        let _custom = EnvVarGuard::unset("CLAUDE_CODE_CUSTOM_OAUTH_URL");
        let _client_override = EnvVarGuard::unset("CLAUDE_CODE_OAUTH_CLIENT_ID");

        let error = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(refresh_oauth_token(&tokens(), None))
            .expect_err("credential HTTP send must be default-closed");
        assert!(
            error
                .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>()
                .is_some()
        );
        let (token_url, body) = LAST_PREPARED_REFRESH_REQUEST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .expect("refresh preparation must complete before the product gate");
        assert_eq!(token_url, "https://platform.claude.com/v1/oauth/token");
        assert_eq!(body["grant_type"], "refresh_token");
        assert_eq!(body["refresh_token"], "old-refresh");
        assert_eq!(body["client_id"], "9d1c250a-e61b-44d9-88ed-5944d1962f5e");
        assert_eq!(body["scope"], CLAUDE_AI_OAUTH_SCOPES.join(" "));
    }

    /// CC `buildAuthUrl` (`client.ts:46-105`) on the Node and Bun values of
    /// `tests/fixtures/oracles/generators/sl1_oauth_oracle.mjs`: the base by
    /// `loginWithClaudeAi`, the localhost or manual redirect, all scopes or the
    /// inference one, the form encoding (`~` as `%7E`, space as `+`), and the
    /// optional parameters only when truthy.
    #[test]
    fn build_auth_url_matches_node_and_bun() {
        let cases = include_str!("../../../tests/fixtures/oracles/sl1-oauth-2.1.88/cases.jsonl")
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|case| case.get("url").is_some())
            .collect::<Vec<_>>();
        assert_eq!(cases.len(), 4);
        for case in cases {
            let input = &case["input"];
            let text = |key: &str| input[key].as_str();
            let flag = |key: &str| input[key].as_bool().unwrap_or(false);
            let options = BuildAuthUrlOptions {
                code_challenge: text("codeChallenge").unwrap(),
                state: text("state").unwrap(),
                port: input["port"].as_u64().unwrap() as u16,
                is_manual: flag("isManual"),
                login_with_claude_ai: flag("loginWithClaudeAi"),
                inference_only: flag("inferenceOnly"),
                org_uuid: text("orgUUID"),
                login_hint: text("loginHint"),
                login_method: text("loginMethod"),
            };
            assert_eq!(build_auth_url(&options).unwrap(), case["url"], "{input}");
        }
    }

    /// `URLSearchParams.append` re-serializes a query the base already has,
    /// as an ant local config base may (Node and Bun values).
    #[test]
    fn appending_reserializes_an_existing_query_like_node_and_bun() {
        let cases = include_str!("../../../tests/fixtures/oracles/sl1-oauth-2.1.88/cases.jsonl")
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|case| case.get("appended").is_some())
            .collect::<Vec<_>>();
        assert_eq!(cases.len(), 4);
        for case in cases {
            let mut url = url::Url::parse(case["base"].as_str().unwrap()).unwrap();
            append_search_params(&mut url).append_pair("code", "true");
            assert_eq!(url.as_str(), case["appended"], "{case}");
        }
    }

    fn json_body(request: &reqwest::Request) -> Value {
        serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap()
    }

    /// CC `exchangeCodeForTokens` (`:115-133`): the token URL, the JSON body
    /// with the localhost or manual redirect, `expires_in` only when given,
    /// 15 s.
    #[test]
    fn the_code_exchange_request_matches_official() {
        let config = get_oauth_config().unwrap();
        let client = crate::utils::proxy::create_axios_instance()
            .unwrap()
            .build()
            .unwrap();
        let request =
            exchange_code_request(&client, &config, "code", "st", "ver", 54321, false, None)
                .unwrap();
        assert_eq!(request.method(), reqwest::Method::POST);
        assert_eq!(request.url().as_str(), config.token_url);
        assert_eq!(request.timeout(), Some(&Duration::from_millis(15_000)));
        assert_eq!(
            request.headers().get("content-type").unwrap(),
            "application/json"
        );
        assert_eq!(
            json_body(&request),
            serde_json::json!({
                "grant_type": "authorization_code",
                "code": "code",
                "redirect_uri": "http://localhost:54321/callback",
                "client_id": config.client_id,
                "code_verifier": "ver",
                "state": "st",
            })
        );
        let manual =
            exchange_code_request(&client, &config, "c", "s", "v", 1, true, Some(3600)).unwrap();
        let body = json_body(&manual);
        assert_eq!(body["redirect_uri"], config.manual_redirect_url.as_str());
        assert_eq!(body["expires_in"], 3600);
    }

    /// Axios rejects a status outside 2xx with its own message; CC's check
    /// then sees only another 2xx (`:135-141`).
    #[test]
    fn exchange_status_errors_follow_axios_then_official() {
        assert_eq!(
            axios_status_error(reqwest::StatusCode::UNAUTHORIZED)
                .unwrap()
                .to_string(),
            "Request failed with status code 401"
        );
        assert!(axios_status_error(reqwest::StatusCode::CREATED).is_none());
        assert_eq!(
            exchange_status_error(reqwest::StatusCode::CREATED),
            "Token exchange failed (201): Created"
        );
        assert_eq!(
            exchange_status_error(reqwest::StatusCode::UNAUTHORIZED),
            "Authentication failed: Invalid authorization code"
        );
    }

    /// CC `fetchProfileInfo` (`:365-418`): the organization type as a
    /// subscription type, others none; tier, extra usage and billing type or
    /// none; the display name and dates only when truthy; no profile, none.
    #[test]
    fn profile_info_maps_the_profile_like_official() {
        use super::super::get_oauth_profile::{
            OAuthProfileAccount, OAuthProfileOrganization, OAuthProfileResponse,
        };
        let profile = |organization_type: &str| OAuthProfileResponse {
            account: Some(OAuthProfileAccount {
                display_name: Some(String::new()),
                created_at: Some("2025-01-01".to_string()),
                ..Default::default()
            }),
            organization: Some(OAuthProfileOrganization {
                organization_type: Some(organization_type.to_string()),
                rate_limit_tier: Some("tier".to_string()),
                has_extra_usage_enabled: Some(false),
                subscription_created_at: Some(String::new()),
                ..Default::default()
            }),
        };
        for (organization_type, subscription_type) in [
            ("claude_max", Some("max")),
            ("claude_pro", Some("pro")),
            ("claude_enterprise", Some("enterprise")),
            ("claude_team", Some("team")),
            ("api", None),
        ] {
            let info = profile_info(Some(profile(organization_type)));
            assert_eq!(info.subscription_type.as_deref(), subscription_type);
            assert_eq!(info.rate_limit_tier.as_deref(), Some("tier"));
            assert_eq!(info.has_extra_usage_enabled, Some(false));
            assert_eq!(info.display_name, None);
            assert_eq!(info.account_created_at.as_deref(), Some("2025-01-01"));
            assert_eq!(info.subscription_created_at, None);
            assert!(info.raw_profile.is_some());
        }
        assert_eq!(profile_info(None), ProfileInfo::default());
        let no_parts = profile_info(Some(Default::default()));
        assert_eq!(no_parts.subscription_type, None);
        assert!(no_parts.raw_profile.is_some());
    }

    /// Removes the temporary config home, a failed assertion included.
    struct RemoveOnDrop(std::path::PathBuf);

    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// An isolated, writable config home.
    fn with_isolated_config(test: impl FnOnce(&std::path::Path)) {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root =
            std::env::temp_dir().join(format!("cometix-oauth-config-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let _remove = RemoveOnDrop(root.clone());
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        test(&root);
    }

    /// Stored Claude.ai OAuth tokens in the isolated home's plaintext store.
    fn store_tokens(root: &std::path::Path, expires_at: u64, scopes: &[&str]) {
        let file = crate::utils::secure_storage::plain_text_storage::get_storage_file_name();
        std::fs::write(
            root.join(file),
            serde_json::json!({
                "claudeAiOauth": {
                    "accessToken": "stored-access",
                    "refreshToken": "stored-refresh",
                    "expiresAt": expires_at,
                    "scopes": scopes,
                }
            })
            .to_string(),
        )
        .unwrap();
    }

    fn account(uuid: &str) -> StoreOAuthAccountInfo {
        StoreOAuthAccountInfo {
            account_uuid: Some(uuid.to_string()),
            email_address: Some("e@x".to_string()),
            ..Default::default()
        }
    }

    fn stored_account() -> Option<crate::utils::config::AccountInfo> {
        crate::utils::config::load_global_config().oauth_account
    }

    /// CC `storeOAuthAccountInfo` (`:517-566`): stored when absent; the same
    /// eight fields leave the stored account (and its roles) alone; a
    /// difference replaces it, the roles with it; an empty display name is
    /// not kept.
    #[test]
    fn store_oauth_account_info_replaces_only_on_a_difference() {
        with_isolated_config(|_| {
            let info = StoreOAuthAccountInfo {
                organization_uuid: Some("o".to_string()),
                display_name: Some(String::new()),
                ..account("a")
            };
            store_oauth_account_info(&info).unwrap();
            let stored = stored_account().unwrap();
            assert_eq!(stored.account_uuid.as_deref(), Some("a"));
            assert_eq!(stored.display_name, None);

            crate::utils::config::save_global_config(|config| {
                config.oauth_account.as_mut().unwrap().organization_role = Some("admin".into());
            })
            .unwrap();
            store_oauth_account_info(&info).unwrap();
            assert_eq!(
                stored_account().unwrap().organization_role.as_deref(),
                Some("admin")
            );

            // Each of the eight fields counts.
            let differences = [
                StoreOAuthAccountInfo {
                    billing_type: Some("stripe".to_string()),
                    ..info.clone()
                },
                StoreOAuthAccountInfo {
                    display_name: Some("D".to_string()),
                    ..info.clone()
                },
                StoreOAuthAccountInfo {
                    has_extra_usage_enabled: Some(true),
                    ..info.clone()
                },
                StoreOAuthAccountInfo {
                    organization_uuid: None,
                    ..info.clone()
                },
            ];
            for changed in differences {
                crate::utils::config::save_global_config(|config| {
                    config.oauth_account.as_mut().unwrap().organization_role = Some("admin".into());
                })
                .unwrap();
                store_oauth_account_info(&changed).unwrap();
                let stored = stored_account().unwrap();
                assert_eq!(stored.organization_role, None, "{changed:?}");
            }
            // A profile without a UUID leaves the key out rather than writing "".
            store_oauth_account_info(&StoreOAuthAccountInfo::default()).unwrap();
            assert_eq!(stored_account().unwrap().account_uuid, None);
        });
    }

    /// CC `:287-308`: no stored account is an error; otherwise the roles are
    /// the response's, an absent one removed.
    #[test]
    fn stored_roles_need_an_account_and_follow_the_response() {
        with_isolated_config(|_| {
            let roles = UserRolesResponse {
                organization_role: Some("admin".to_string()),
                workspace_role: None,
                organization_name: Some("Org".to_string()),
            };
            assert_eq!(
                store_user_roles(&roles).unwrap_err().to_string(),
                "OAuth account information not found in config"
            );
            store_oauth_account_info(&account("a")).unwrap();
            crate::utils::config::save_global_config(|config| {
                config.oauth_account.as_mut().unwrap().workspace_role = Some("old".into());
            })
            .unwrap();
            store_user_roles(&roles).unwrap();
            let stored = stored_account().unwrap();
            assert_eq!(stored.organization_role.as_deref(), Some("admin"));
            assert_eq!(stored.workspace_role, None);
            assert_eq!(stored.organization_name.as_deref(), Some("Org"));
        });
    }

    /// CC `getOrganizationUUID` (`:426-433`): the stored organization, with
    /// no request.
    #[test]
    fn the_stored_organization_uuid_is_used_first() {
        with_isolated_config(|_| {
            store_oauth_account_info(&StoreOAuthAccountInfo {
                organization_uuid: Some("org-1".to_string()),
                ..account("a")
            })
            .unwrap();
            let uuid = futures::executor::block_on(get_organization_uuid());
            assert_eq!(uuid.as_deref(), Some("org-1"));
        });
    }

    /// CC `getOrganizationUUID` (`:435-438`): without a stored organization,
    /// none unless the token has the profile scope; with it, the profile's
    /// (none here, the fetch being closed by the OAuth gate).
    #[test]
    fn without_a_stored_organization_the_profile_scope_is_needed() {
        with_isolated_config(|root| {
            store_tokens(root, u64::MAX, &["user:inference"]);
            assert!(!crate::utils::auth::has_profile_scope());
            assert_eq!(futures::executor::block_on(get_organization_uuid()), None);
            store_tokens(root, u64::MAX, &["user:inference", "user:profile"]);
            assert!(crate::utils::auth::has_profile_scope());
        });
    }

    /// The `GET` of `fetchAndStoreUserRoles` (`:279-281`).
    #[test]
    fn the_roles_request_matches_official() {
        let config = get_oauth_config().unwrap();
        let client = crate::utils::proxy::create_axios_instance()
            .unwrap()
            .build()
            .unwrap();
        let request = roles_request(&client, &config, "at-1").unwrap();
        assert_eq!(request.method(), reqwest::Method::GET);
        assert_eq!(request.url().as_str(), config.roles_url);
        assert_eq!(
            request.headers().get("authorization").unwrap(),
            "Bearer at-1"
        );
    }

    /// The `POST` of `createAndStoreApiKey` (`:315-317`): no body, no
    /// timeout, and the headers axios and Node add to a POST of `null`.
    #[test]
    fn the_api_key_request_matches_official() {
        let config = get_oauth_config().unwrap();
        let client = crate::utils::proxy::create_axios_instance()
            .unwrap()
            .build()
            .unwrap();
        let request = api_key_request(&client, &config, "at-1").unwrap();
        assert_eq!(request.method(), reqwest::Method::POST);
        assert_eq!(request.url().as_str(), config.api_key_url);
        let headers = request
            .headers()
            .iter()
            .map(|(name, value)| (name.as_str(), value.to_str().unwrap()))
            .collect::<Vec<_>>();
        assert_eq!(
            headers,
            [
                ("authorization", "Bearer at-1"),
                ("content-type", "application/x-www-form-urlencoded"),
                ("content-length", "0"),
            ]
        );
        assert!(request.body().is_none());
        assert_eq!(request.timeout(), None);
    }

    /// CC `response.data?.raw_key` when truthy (`:319-320`).
    #[test]
    fn the_raw_key_is_taken_when_truthy() {
        assert_eq!(
            raw_key(r#"{"raw_key":"sk-ant-new"}"#).unwrap().as_deref(),
            Some("sk-ant-new")
        );
        for body in [
            r#"{"raw_key":""}"#,
            r#"{"raw_key":null}"#,
            r#"{"raw_key":false}"#,
            r#"{"raw_key":0}"#,
            r#"{}"#,
            "null",
            "raw_key",
        ] {
            assert_eq!(raw_key(body).unwrap(), None, "{body}");
        }
        for body in [
            r#"{"raw_key":7}"#,
            r#"{"raw_key":true}"#,
            r#"{"raw_key":{}}"#,
            r#"{"raw_key":[]}"#,
            r#"{"raw_key":["abc"]}"#,
        ] {
            assert_eq!(
                raw_key(body).unwrap_err().to_string(),
                crate::utils::auth::INVALID_API_KEY_FORMAT_MESSAGE,
                "{body}"
            );
        }
    }

    /// With the OAuth gate closed the request is not sent, and the failure is
    /// logged as CC's catch logs it (`:330-340`).
    #[test]
    fn create_and_store_api_key_is_closed_by_the_oauth_gate() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let error = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(create_and_store_api_key("at-1"))
            .unwrap_err();
        assert!(error.is::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>());
        assert!(
            crate::services::analytics::queued_events_for_test()
                .iter()
                .any(|(event, metadata)| event == "tengu_oauth_api_key"
                    && *metadata
                        == serde_json::json!({ "status": "failure", "error": error.to_string() }))
        );
    }

    /// CC `populateOAuthAccountInfoIfNeeded` (`:451-472`): an SDK-provided
    /// account from the three variables is stored when none is; with no
    /// Claude.ai login there is nothing more to fetch.
    #[test]
    fn the_sdk_account_from_the_environment_is_stored_when_none_is() {
        with_isolated_config(|_| {
            let _account = EnvVarGuard::set("CLAUDE_CODE_ACCOUNT_UUID", "env-a");
            let _email = EnvVarGuard::set("CLAUDE_CODE_USER_EMAIL", "env@x");
            let _organization = EnvVarGuard::set("CLAUDE_CODE_ORGANIZATION_UUID", "env-o");
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let populated = runtime
                .block_on(populate_oauth_account_info_if_needed())
                .unwrap();
            assert!(!populated);
            let stored = stored_account().unwrap();
            assert_eq!(stored.account_uuid.as_deref(), Some("env-a"));
            assert_eq!(stored.email_address.as_deref(), Some("env@x"));
            assert_eq!(stored.organization_uuid.as_deref(), Some("env-o"));
        });
    }

    /// CC `:465`: a stored account is not replaced by the environment's.
    #[test]
    fn the_sdk_account_does_not_replace_a_stored_one() {
        with_isolated_config(|_| {
            store_oauth_account_info(&account("stored")).unwrap();
            let _account = EnvVarGuard::set("CLAUDE_CODE_ACCOUNT_UUID", "env-a");
            let _email = EnvVarGuard::set("CLAUDE_CODE_USER_EMAIL", "env@x");
            let _organization = EnvVarGuard::set("CLAUDE_CODE_ORGANIZATION_UUID", "env-o");
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime
                .block_on(populate_oauth_account_info_if_needed())
                .unwrap();
            assert_eq!(
                stored_account().unwrap().account_uuid.as_deref(),
                Some("stored")
            );
        });
    }

    /// CC `:477-488`: an expired token whose refresh fails (here the closed
    /// OAuth gate) does not stop populate, which goes on to the profile
    /// fetch for a subscriber with the profile scope and settles false when it
    /// yields none — no error, as CC's refresh absorbs its errors.
    #[test]
    fn a_failed_refresh_does_not_fail_populate() {
        with_isolated_config(|root| {
            store_tokens(root, 0, &["user:inference", "user:profile"]);
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let populated = runtime
                .block_on(populate_oauth_account_info_if_needed())
                .unwrap();
            assert!(!populated);
        });
    }

    /// CC `:479-488`: a stored account with the billing type and both dates is
    /// complete, as is a session without a Claude.ai login or the profile
    /// scope: nothing to fetch.
    #[test]
    fn populate_returns_false_when_there_is_nothing_to_fetch() {
        with_isolated_config(|root| {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let populate = || {
                runtime
                    .block_on(populate_oauth_account_info_if_needed())
                    .unwrap()
            };
            assert!(!populate());
            store_tokens(root, u64::MAX, &["user:inference"]);
            assert!(!populate());
            store_tokens(root, u64::MAX, &["user:inference", "user:profile"]);
            store_oauth_account_info(&StoreOAuthAccountInfo {
                billing_type: Some("stripe".to_string()),
                account_created_at: Some("2025".to_string()),
                subscription_created_at: Some("2025".to_string()),
                ..account("a")
            })
            .unwrap();
            assert!(!populate());
        });
    }

    /// CC `accountInfo` from a profile (`:499-510`): extra usage defaults to
    /// false, an empty display name is dropped.
    #[test]
    fn the_account_from_a_profile_matches_official() {
        use super::super::get_oauth_profile::{
            OAuthProfileAccount, OAuthProfileOrganization, OAuthProfileResponse,
        };
        let info = account_info_from_profile(&OAuthProfileResponse {
            account: Some(OAuthProfileAccount {
                uuid: Some("a".to_string()),
                email: Some("e@x".to_string()),
                display_name: Some(String::new()),
                created_at: Some("2025".to_string()),
                ..Default::default()
            }),
            organization: Some(OAuthProfileOrganization {
                uuid: Some("o".to_string()),
                ..Default::default()
            }),
        });
        assert_eq!(info.account_uuid.as_deref(), Some("a"));
        assert_eq!(info.has_extra_usage_enabled, Some(false));
        assert_eq!(info.display_name, None);
        assert_eq!(info.account_created_at.as_deref(), Some("2025"));
    }
}
