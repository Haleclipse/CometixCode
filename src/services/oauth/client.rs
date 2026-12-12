//! Claude OAuth client transport.
//! Maps to: CC `services/oauth/client.ts`.
//!
//! The authorize URL, the code exchange, the token refresh with its profile
//! enrichment, the profile, the roles, the stored account and API-key
//! creation are ported, each send behind the L2 OAuth gate.

use crate::constants::oauth::{
    ALL_OAUTH_SCOPES, CLAUDE_AI_INFERENCE_SCOPE, CLAUDE_AI_OAUTH_SCOPES, get_oauth_config,
};
use crate::utils::auth::OAuthTokens;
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
pub(crate) static LAST_PREPARED_REFRESH_REQUEST: std::sync::Mutex<Option<(String, Value)>> =
    std::sync::Mutex::new(None);

/// Maps to: CC `services/oauth/client.ts:146-274` `refreshOAuthToken`: the
/// refresh-token grant for the requested scopes (all Claude.ai scopes when
/// none are), then, unless the stored account and tokens already have it,
/// the profile, whose fields present are stored on the account; the tokens
/// take the profile's subscription and rate-limit tier, else the stored ones.
/// A failure inside CC's `try` — everything after the body is built — is
/// logged with the response body axios carries, and returned.
pub async fn refresh_oauth_token(
    refresh_token: &str,
    requested_scopes: Option<&[String]>,
) -> anyhow::Result<OAuthTokens> {
    let config = get_oauth_config()?;
    let scope = requested_scopes
        .filter(|scopes| !scopes.is_empty())
        .map(|scopes| scopes.join(" "))
        .unwrap_or_else(|| CLAUDE_AI_OAUTH_SCOPES.join(" "));
    let body = serde_json::json!({
        "grant_type": "refresh_token",
        "refresh_token": refresh_token,
        "client_id": config.client_id,
        "scope": scope,
    });
    #[cfg(test)]
    {
        *LAST_PREPARED_REFRESH_REQUEST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((config.token_url.clone(), body.clone()));
    }

    let result = refresh(&config, &body, refresh_token).await;
    if let Err(error) = &result {
        crate::services::analytics::log_event(
            "tengu_oauth_token_refresh_failure",
            refresh_failure_metadata(error),
        );
    }
    result
}

/// The failure event's metadata (`:258-272`): the message, and the response
/// body when axios rejected the response.
fn refresh_failure_metadata(error: &anyhow::Error) -> Value {
    let response_body = error
        .downcast_ref::<AxiosStatusError>()
        .and_then(|status| status.response_body.clone());
    serde_json::json!({ "error": error.to_string(), "responseBody": response_body })
}

/// The `try` of `refreshOAuthToken` (`:165-258`).
async fn refresh(
    config: &crate::constants::oauth::OauthConfig,
    body: &Value,
    refresh_token: &str,
) -> anyhow::Result<OAuthTokens> {
    // CC `axios.post` (`client.ts:166-169`), through the global interceptor;
    // `create_axios_instance` resolves the same proxy, NO_PROXY, mTLS and CA.
    let client = crate::utils::proxy::create_axios_instance()?.build()?;
    let request = refresh_request(&client, config, body)?;
    // Deviation (user-authorized): refreshing rotates the refresh token on the
    // server, so with Claude Code's stores read-only it would spend Claude
    // Code's token without being able to save the new one.
    crate::constants::oauth::refuse_write_to_claude_code_credential_stores(
        crate::constants::oauth::USE_CLAUDE_CODE_CREDENTIAL_STORES,
    )?;
    // Deviation (L2, user-authorized OAuth safety gate): CC
    // `services/oauth/client.ts:169-174` sends the prepared refresh request;
    // Cometix fails closed at the final HTTP outlet with no runtime bypass.
    if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
        return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
    }
    let response = client
        .execute(request)
        .await
        .map_err(|error| axios_send_error(error, 15_000))?;
    let status = response.status();
    if !status.is_success() {
        // Axios hands the rejected response's body on the error.
        let error_body = response.text().await.unwrap_or_default();
        return Err(
            refresh_status_error(status, &error_body).unwrap_or_else(|| {
                AxiosStatusError {
                    status: status.as_u16(),
                    response_body: None,
                }
                .into()
            }),
        );
    }
    if let Some(error) = refresh_status_error(status, "") {
        return Err(error);
    }

    let data = response.json::<Value>().await?;
    let refreshed = refreshed_tokens(&data, refresh_token, now_ms());
    crate::services::analytics::log_event(
        "tengu_oauth_token_refresh_success",
        serde_json::json!({}),
    );

    // Skip the extra /api/oauth/profile round-trip when we already have both
    // the global-config profile fields AND the secure-storage subscription data.
    let global_config = crate::utils::config::load_global_config();
    let existing = crate::utils::auth::get_claude_ai_oauth_tokens();
    let profile_info =
        if have_profile_already(global_config.oauth_account.as_ref(), existing.as_ref()) {
            None
        } else {
            Some(fetch_profile_info(&refreshed.access_token).await)
        };

    // Update the stored properties if they have changed
    if let Some(info) = profile_info.as_ref()
        && global_config.oauth_account.is_some()
        && has_profile_updates(info)
    {
        crate::utils::config::save_global_config(|current| {
            if let Some(account) = current.oauth_account.as_mut() {
                apply_profile_updates(account, info);
            }
        })?;
    }

    Ok(refreshed_with_profile(refreshed, profile_info, existing))
}

/// The status rejection of a refresh response (`:166-174`): axios's for one
/// outside 2xx, carrying the body; CC's own for another 2xx.
fn refresh_status_error(status: reqwest::StatusCode, error_body: &str) -> Option<anyhow::Error> {
    if !status.is_success() {
        return Some(
            AxiosStatusError {
                status: status.as_u16(),
                response_body: axios_response_body(error_body),
            }
            .into(),
        );
    }
    (status != reqwest::StatusCode::OK)
        .then(|| anyhow::anyhow!("Token refresh failed: {}", status_text(status)))
}

/// The returned tokens (`:241-257`): the profile's subscription type and
/// rate-limit tier, else the stored tokens' — which keeps a paying user's
/// subscription when the profile fetch fails — and the raw profile.
fn refreshed_with_profile(
    refreshed: OAuthTokens,
    profile_info: Option<ProfileInfo>,
    existing: Option<OAuthTokens>,
) -> OAuthTokens {
    let (stored_subscription_type, stored_rate_limit_tier) = existing
        .map(|tokens| (tokens.subscription_type, tokens.rate_limit_tier))
        .unwrap_or_default();
    OAuthTokens {
        subscription_type: profile_info
            .as_ref()
            .and_then(|info| info.subscription_type.clone())
            .or(stored_subscription_type),
        rate_limit_tier: profile_info
            .as_ref()
            .and_then(|info| info.rate_limit_tier.clone())
            .or(stored_rate_limit_tier),
        profile: profile_info.and_then(|info| info.raw_profile),
        ..refreshed
    }
}

/// The JSON `POST` of `refreshOAuthToken` (`:166-169`), 15 s.
fn refresh_request(
    client: &reqwest::Client,
    config: &crate::constants::oauth::OauthConfig,
    body: &Value,
) -> anyhow::Result<reqwest::Request> {
    Ok(client
        .post(&config.token_url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(body)
        .timeout(Duration::from_millis(15_000))
        .build()?)
}

/// Axios's rejection of a status outside 2xx, carrying the response's data
/// as `JSON.stringify` gives it when the data is truthy (`:260-263`).
#[derive(Debug)]
struct AxiosStatusError {
    status: u16,
    response_body: Option<String>,
}

impl std::fmt::Display for AxiosStatusError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Request failed with status code {}", self.status)
    }
}

impl std::error::Error for AxiosStatusError {}

/// `JSON.stringify(error.response.data)` when the data is truthy: axios
/// parses a JSON body and hands back any other as the string it is. Parsing
/// and stringifying go through the JS-faithful `slow_operations` pair, so
/// numbers and key order come out as `JSON.stringify` writes them.
fn axios_response_body(body: &str) -> Option<String> {
    match crate::utils::slow_operations::json_parse(body) {
        Ok(data) => crate::utils::zod::js_to_boolean(&data.to_json())
            .then(|| crate::utils::slow_operations::json_stringify(&data, 0)),
        Err(_) => (!body.is_empty()).then(|| {
            crate::utils::slow_operations::json_stringify(&Value::String(body.to_string()), 0)
        }),
    }
}

/// `Date.now()`.
pub(super) fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_millis() as f64)
}

/// The tokens a refresh response gives (`:175-182`, `:241-257`) before the
/// profile is consulted.
/// - An access token that is missing or not a string is the empty string,
///   which the token read treats as none, as it does CC's `undefined`.
/// - `refresh_token` keeps the old one only when the response has none (a
///   destructuring default applies to `undefined`, not `null`).
/// - `expires_in` goes through JS number coercion (`null` is 0, `"3600"` is
///   3600); a missing or unreadable one gives no expiry, CC's `NaN`, so the
///   tokens are not saved (`!tokens.expiresAt`). A negative expiry, which CC
///   saves as already expired, has no unsigned form here and is not saved
///   either.
/// - A missing `scope` gives none.
fn refreshed_tokens(data: &Value, refresh_token: &str, now: f64) -> OAuthTokens {
    let access_token = data
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let refresh_token = match data.get("refresh_token") {
        None => Some(refresh_token.to_string()),
        Some(token) => token.as_str().map(str::to_string),
    };
    let expires_at = data
        .get("expires_in")
        .map(crate::utils::zod::js_to_number)
        .map(|expires_in| now + expires_in * 1000.0)
        .filter(|expires_at| expires_at.is_finite() && *expires_at >= 0.0)
        .map(|expires_at| expires_at as u64);
    let token_account = data
        .get("account")
        .filter(|account| crate::utils::zod::js_to_boolean(account))
        .map(|account| {
            let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_string);
            crate::utils::auth::TokenAccount {
                uuid: text(account.get("uuid")),
                email_address: text(account.get("email_address")),
                organization_uuid: text(data.get("organization").and_then(|org| org.get("uuid"))),
            }
        });
    OAuthTokens {
        access_token,
        refresh_token,
        expires_at,
        scopes: parse_scopes(data.get("scope").and_then(Value::as_str)),
        subscription_type: None,
        rate_limit_tier: None,
        profile: None,
        token_account,
    }
}

/// `haveProfileAlready` (`:202-207`): the stored account's billing type and
/// both dates, and the stored tokens' subscription and rate-limit tier.
fn have_profile_already(
    account: Option<&crate::utils::config::AccountInfo>,
    existing: Option<&OAuthTokens>,
) -> bool {
    account.is_some_and(|account| {
        account.billing_type.is_some()
            && account.account_created_at.is_some()
            && account.subscription_created_at.is_some()
    }) && existing.is_some_and(|tokens| {
        tokens.subscription_type.is_some() && tokens.rate_limit_tier.is_some()
    })
}

/// Whether the profile has a field `refreshOAuthToken` stores (`:214-231`).
fn has_profile_updates(info: &ProfileInfo) -> bool {
    info.display_name.is_some()
        || info.has_extra_usage_enabled.is_some()
        || info.billing_type.is_some()
        || info.account_created_at.is_some()
        || info.subscription_created_at.is_some()
}

/// The profile's fields merged into the stored account (`:214-238`).
fn apply_profile_updates(account: &mut crate::utils::config::AccountInfo, info: &ProfileInfo) {
    if let Some(display_name) = &info.display_name {
        account.display_name = Some(display_name.clone());
    }
    if let Some(has_extra_usage_enabled) = info.has_extra_usage_enabled {
        account.has_extra_usage_enabled = Some(has_extra_usage_enabled);
    }
    if let Some(billing_type) = &info.billing_type {
        account.billing_type = Some(billing_type.clone());
    }
    if let Some(account_created_at) = &info.account_created_at {
        account.account_created_at = Some(account_created_at.clone());
    }
    if let Some(subscription_created_at) = &info.subscription_created_at {
        account.subscription_created_at = Some(subscription_created_at.clone());
    }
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
/// `formatTokens`, `refreshOAuthToken`); every field may be absent or null.
/// `expires_in` is kept as JSON, `null` apart from absent, for the JS number
/// coercion `formatTokens` applies (`null` is 0, absent is NaN).
#[derive(Clone, Debug, Default, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct OAuthTokenExchangeResponse {
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    #[serde(deserialize_with = "present")]
    pub expires_in: Option<Value>,
    pub scope: Option<String>,
    pub account: Option<OAuthTokenAccount>,
    pub organization: Option<OAuthTokenOrganization>,
}

/// A field present in the JSON, `null` included, as `Some`; an absent one
/// takes the `default`, `None`.
fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    <Value as serde::Deserialize>::deserialize(deserializer).map(Some)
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
pub(crate) fn axios_send_error(error: reqwest::Error, timeout_ms: u64) -> anyhow::Error {
    if error.is_timeout() {
        anyhow::anyhow!("timeout of {timeout_ms}ms exceeded")
    } else {
        anyhow::Error::new(error)
    }
}

pub(crate) fn axios_status_error(status: reqwest::StatusCode) -> Option<anyhow::Error> {
    (!status.is_success())
        .then(|| anyhow::anyhow!("Request failed with status code {}", status.as_u16()))
}

/// The status text axios reports: the reason phrase, which reqwest does not
/// keep, so the canonical one.
fn status_text(status: reqwest::StatusCode) -> &'static str {
    status.canonical_reason().unwrap_or("")
}

/// The body of the last code exchange prepared, for tests of its callers: the
/// send itself is behind the closed OAuth gate. Process-wide, which only
/// nextest's process per test makes safe.
#[cfg(test)]
pub(crate) static LAST_EXCHANGE_BODY: std::sync::Mutex<Option<Value>> = std::sync::Mutex::new(None);

/// Maps to: CC `services/oauth/client.ts:107-144` `exchangeCodeForTokens`.
/// Axios rejects a status outside 2xx before CC's own check, which therefore
/// only sees another 2xx; the send is an outlet of the L2 OAuth gate.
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
    #[cfg(test)]
    {
        *LAST_EXCHANGE_BODY
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = request
            .body()
            .and_then(reqwest::Body::as_bytes)
            .and_then(|body| serde_json::from_slice(body).ok());
    }
    if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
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
    if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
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
/// Every failure, the save's included, is logged and returned. The send is
/// an outlet of the L2 OAuth gate.
pub async fn create_and_store_api_key(access_token: &str) -> anyhow::Result<Option<String>> {
    let result: anyhow::Result<Option<String>> = async {
        let config = get_oauth_config()?;
        let client = crate::utils::proxy::create_axios_instance()?.build()?;
        let request = api_key_request(&client, &config, access_token)?;
        if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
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
            current.oauth_account = Some(account_info.clone());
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
            .block_on(refresh_oauth_token("old-refresh", None))
            .expect_err("unapproved endpoint must fail before transport");
        assert_eq!(
            error.to_string(),
            "CLAUDE_CODE_CUSTOM_OAUTH_URL is not an approved endpoint."
        );
        // CC reads the config while building the body, before its `try`, so
        // this failure is not logged as a refresh failure.
        assert!(
            !crate::services::analytics::queued_events_for_test()
                .iter()
                .any(
                    |(event, metadata)| event == "tengu_oauth_token_refresh_failure"
                        && metadata["error"] == error.to_string()
                )
        );
    }

    /// The refresh request (`:166-169`): a JSON `POST` of the body to the
    /// token URL, 15 s.
    #[test]
    fn the_refresh_request_matches_official() {
        let config = get_oauth_config().unwrap();
        let client = crate::utils::proxy::create_axios_instance()
            .unwrap()
            .build()
            .unwrap();
        let body = serde_json::json!({"grant_type": "refresh_token"});
        let request = refresh_request(&client, &config, &body).unwrap();
        assert_eq!(request.method(), reqwest::Method::POST);
        assert_eq!(request.url().as_str(), config.token_url);
        assert_eq!(
            request.headers().get("content-type").unwrap(),
            "application/json"
        );
        assert_eq!(request.timeout(), Some(&Duration::from_millis(15_000)));
        let sent = request.body().and_then(reqwest::Body::as_bytes).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(sent).unwrap(), body);
    }

    /// The tokens a response gives (`:175-182`, `:241-257`).
    #[test]
    fn refreshed_tokens_follow_the_official_destructuring() {
        let full = serde_json::json!({
            "access_token": "a",
            "refresh_token": "r2",
            "expires_in": 3600,
            "scope": "user:inference user:profile",
            "account": {"uuid": "u", "email_address": "e@x"},
            "organization": {"uuid": "o"},
        });
        let tokens = refreshed_tokens(&full, "r1", 1_000.0);
        assert_eq!(tokens.access_token, "a");
        assert_eq!(tokens.refresh_token.as_deref(), Some("r2"));
        assert_eq!(tokens.expires_at, Some(3_601_000));
        assert_eq!(tokens.scopes, ["user:inference", "user:profile"]);
        assert_eq!(
            tokens.token_account,
            Some(crate::utils::auth::TokenAccount {
                uuid: Some("u".to_string()),
                email_address: Some("e@x".to_string()),
                organization_uuid: Some("o".to_string()),
            })
        );

        // A destructuring default applies to a missing value, not to null.
        let bare = serde_json::json!({"access_token": "a"});
        let tokens = refreshed_tokens(&bare, "r1", 1_000.0);
        assert_eq!(tokens.refresh_token.as_deref(), Some("r1"));
        assert_eq!(tokens.expires_at, None);
        assert!(tokens.scopes.is_empty());
        assert_eq!(tokens.token_account, None);
        let null = serde_json::json!({"access_token": "a", "refresh_token": null, "account": null});
        let tokens = refreshed_tokens(&null, "r1", 1_000.0);
        assert_eq!(tokens.refresh_token, None);
        assert_eq!(tokens.token_account, None);

        // A truthy account that is not an object still gives one, empty.
        let odd = serde_json::json!({"access_token": "a", "account": "x"});
        assert_eq!(
            refreshed_tokens(&odd, "r1", 0.0).token_account,
            Some(crate::utils::auth::TokenAccount::default())
        );

        // No access token, or one that is not a string, gives the empty one,
        // which the token read treats as none.
        for missing in [
            serde_json::json!({}),
            serde_json::json!({"access_token": null}),
            serde_json::json!({"access_token": 7}),
        ] {
            assert_eq!(refreshed_tokens(&missing, "r1", 0.0).access_token, "");
        }

        // `Date.now() + expiresIn * 1000` with JS coercion, against Node and
        // Bun with `now` 1000.
        for (expires_in, expected) in [
            (serde_json::json!(null), Some(1_000)),
            (serde_json::json!("3600"), Some(3_601_000)),
            (serde_json::json!(true), Some(2_000)),
            (serde_json::json!([5]), Some(6_000)),
            (serde_json::json!("x"), None),
            (serde_json::json!({}), None),
            (serde_json::json!(-1), Some(0)),
        ] {
            let data = serde_json::json!({"access_token": "a", "expires_in": expires_in});
            assert_eq!(
                refreshed_tokens(&data, "r1", 1_000.0).expires_at,
                expected,
                "{expires_in}"
            );
        }
    }

    fn profile_account() -> crate::utils::config::AccountInfo {
        crate::utils::config::AccountInfo {
            billing_type: Some("stripe".to_string()),
            account_created_at: Some("2024".to_string()),
            subscription_created_at: Some("2025".to_string()),
            ..Default::default()
        }
    }

    fn stored_tokens() -> OAuthTokens {
        OAuthTokens {
            access_token: "a".to_string(),
            refresh_token: None,
            expires_at: None,
            scopes: Vec::new(),
            subscription_type: Some("pro".to_string()),
            rate_limit_tier: Some("tier".to_string()),
            profile: None,
            token_account: None,
        }
    }

    /// `haveProfileAlready` (`:202-207`) needs all five fields.
    #[test]
    fn the_profile_is_skipped_only_with_all_five_fields() {
        let account = profile_account();
        let tokens = stored_tokens();
        assert!(have_profile_already(Some(&account), Some(&tokens)));
        assert!(!have_profile_already(None, Some(&tokens)));
        assert!(!have_profile_already(Some(&account), None));
        let without = |change: fn(&mut crate::utils::config::AccountInfo)| {
            let mut account = profile_account();
            change(&mut account);
            have_profile_already(Some(&account), Some(&stored_tokens()))
        };
        assert!(!without(|account| account.billing_type = None));
        assert!(!without(|account| account.account_created_at = None));
        assert!(!without(|account| account.subscription_created_at = None));
        let without_token = |change: fn(&mut OAuthTokens)| {
            let mut tokens = stored_tokens();
            change(&mut tokens);
            have_profile_already(Some(&profile_account()), Some(&tokens))
        };
        assert!(!without_token(|tokens| tokens.subscription_type = None));
        assert!(!without_token(|tokens| tokens.rate_limit_tier = None));
        // `!= null`: an empty stored value is still a value.
        assert!(without_token(|tokens| {
            tokens.subscription_type = Some(String::new());
            tokens.rate_limit_tier = Some(String::new());
        }));
    }

    /// The profile's fields stored on the account (`:213-239`): each one
    /// present replaces the stored one, an absent one leaves it.
    #[test]
    fn the_profile_updates_the_stored_account_field_by_field() {
        assert!(!has_profile_updates(&ProfileInfo::default()));
        let info = ProfileInfo {
            display_name: Some("Ann".to_string()),
            has_extra_usage_enabled: Some(false),
            billing_type: Some("apple".to_string()),
            account_created_at: Some("2023".to_string()),
            subscription_created_at: Some("2026".to_string()),
            ..ProfileInfo::default()
        };
        assert!(has_profile_updates(&info));
        let mut account = profile_account();
        account.display_name = Some("old".to_string());
        apply_profile_updates(&mut account, &info);
        assert_eq!(account.display_name.as_deref(), Some("Ann"));
        assert_eq!(account.has_extra_usage_enabled, Some(false));
        assert_eq!(account.billing_type.as_deref(), Some("apple"));
        assert_eq!(account.account_created_at.as_deref(), Some("2023"));
        assert_eq!(account.subscription_created_at.as_deref(), Some("2026"));

        for single in [
            ProfileInfo {
                display_name: Some("x".into()),
                ..ProfileInfo::default()
            },
            ProfileInfo {
                has_extra_usage_enabled: Some(true),
                ..ProfileInfo::default()
            },
            ProfileInfo {
                billing_type: Some("x".into()),
                ..ProfileInfo::default()
            },
            ProfileInfo {
                account_created_at: Some("x".into()),
                ..ProfileInfo::default()
            },
            ProfileInfo {
                subscription_created_at: Some("x".into()),
                ..ProfileInfo::default()
            },
        ] {
            assert!(has_profile_updates(&single));
        }
        let mut untouched = profile_account();
        untouched.display_name = Some("kept".to_string());
        untouched.has_extra_usage_enabled = Some(true);
        apply_profile_updates(&mut untouched, &ProfileInfo::default());
        assert_eq!(untouched.display_name.as_deref(), Some("kept"));
        assert_eq!(untouched.has_extra_usage_enabled, Some(true));
        assert_eq!(untouched.billing_type.as_deref(), Some("stripe"));
        assert_eq!(untouched.account_created_at.as_deref(), Some("2024"));
        assert_eq!(untouched.subscription_created_at.as_deref(), Some("2025"));
    }

    /// `JSON.stringify(error.response.data)` when the data is truthy, axios
    /// handing back a body that is not JSON as a string.
    #[test]
    fn the_failure_carries_the_response_body_like_axios() {
        assert_eq!(
            axios_response_body(r#"{"error":"invalid_grant"}"#).as_deref(),
            Some(r#"{"error":"invalid_grant"}"#)
        );
        assert_eq!(axios_response_body("[]").as_deref(), Some("[]"));
        assert_eq!(axios_response_body("oops").as_deref(), Some(r#""oops""#));
        for falsy in ["", "null", "0", "false", r#""""#] {
            assert_eq!(axios_response_body(falsy), None, "{falsy}");
        }
        // As `JSON.stringify(JSON.parse(…))` writes it under Node and Bun:
        // integer keys first, `1.0` as `1`, `1e2` as `100`.
        assert_eq!(
            axios_response_body(r#"{"error":"x","retry":1.0,"n":1e2,"2":0}"#).as_deref(),
            Some(r#"{"2":0,"error":"x","retry":1,"n":100}"#)
        );
        let error = AxiosStatusError {
            status: 400,
            response_body: None,
        };
        assert_eq!(error.to_string(), "Request failed with status code 400");
    }

    /// A status outside 2xx is axios's rejection, with the body, before CC's
    /// own check of another 2xx (`:166-174`); the failure event carries the
    /// body only for axios's (`:258-272`).
    #[test]
    fn a_refresh_status_is_rejected_as_axios_then_cc_do() {
        let rejected = refresh_status_error(
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"error":"invalid_grant"}"#,
        )
        .unwrap();
        assert_eq!(rejected.to_string(), "Request failed with status code 400");
        assert_eq!(
            refresh_failure_metadata(&rejected),
            serde_json::json!({
                "error": "Request failed with status code 400",
                "responseBody": r#"{"error":"invalid_grant"}"#,
            })
        );

        let created = refresh_status_error(reqwest::StatusCode::CREATED, "").unwrap();
        assert_eq!(created.to_string(), "Token refresh failed: Created");
        assert_eq!(
            refresh_failure_metadata(&created),
            serde_json::json!({ "error": "Token refresh failed: Created", "responseBody": null })
        );
        assert!(refresh_status_error(reqwest::StatusCode::OK, "").is_none());
    }

    /// The returned tokens (`:241-257`): the profile's subscription and tier
    /// first, the stored ones when the profile has none or was not fetched,
    /// and the raw profile.
    #[test]
    fn the_returned_tokens_prefer_the_profile_then_the_stored_ones() {
        let refreshed = refreshed_tokens(&serde_json::json!({"access_token": "a"}), "r", 0.0);
        let profile = crate::services::oauth::get_oauth_profile::OAuthProfileResponse::default();
        let fetched = ProfileInfo {
            subscription_type: Some("max".to_string()),
            rate_limit_tier: Some("max_tier".to_string()),
            raw_profile: Some(profile.clone()),
            ..ProfileInfo::default()
        };
        let tokens =
            refreshed_with_profile(refreshed.clone(), Some(fetched), Some(stored_tokens()));
        assert_eq!(tokens.subscription_type.as_deref(), Some("max"));
        assert_eq!(tokens.rate_limit_tier.as_deref(), Some("max_tier"));
        assert_eq!(tokens.profile, Some(profile));
        assert_eq!(tokens.access_token, "a");

        let empty = refreshed_with_profile(
            refreshed.clone(),
            Some(ProfileInfo::default()),
            Some(stored_tokens()),
        );
        assert_eq!(empty.subscription_type.as_deref(), Some("pro"));
        assert_eq!(empty.rate_limit_tier.as_deref(), Some("tier"));
        assert_eq!(empty.profile, None);

        let skipped = refreshed_with_profile(refreshed.clone(), None, Some(stored_tokens()));
        assert_eq!(skipped.subscription_type.as_deref(), Some("pro"));
        let nothing = refreshed_with_profile(refreshed, None, None);
        assert_eq!(nothing.subscription_type, None);
        assert_eq!(nothing.rate_limit_tier, None);
    }

    #[test]
    fn refresh_oauth_preparation_and_gate_closed_behavior_match_contract() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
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
            .block_on(refresh_oauth_token("old-refresh", None))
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
        // Inside CC's `try`, the gate's refusal is logged as a failure.
        assert!(
            crate::services::analytics::queued_events_for_test()
                .iter()
                .any(
                    |(event, metadata)| event == "tengu_oauth_token_refresh_failure"
                        && *metadata == serde_json::json!({ "error": error.to_string() })
                )
        );

        // Requested scopes replace the default; an empty list does not.
        let scopes = ["user:inference".to_string(), "user:profile".to_string()];
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for (requested, expected) in [
            (Some(&scopes[..]), "user:inference user:profile".to_string()),
            (Some(&[][..]), CLAUDE_AI_OAUTH_SCOPES.join(" ")),
        ] {
            let _ = runtime.block_on(refresh_oauth_token("r", requested));
            let (_, body) = LAST_PREPARED_REFRESH_REQUEST
                .lock()
                .unwrap()
                .clone()
                .unwrap();
            assert_eq!(body["scope"], expected);
        }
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
    /// (not fetched here: only the scope is checked).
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
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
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
    /// OAuth gate, pinned: open, the refresh and the profile fetch would go
    /// to the real endpoints) does not stop populate, which goes on to the
    /// profile fetch for a subscriber with the profile scope and settles
    /// false when it yields none — no error, as CC's refresh absorbs its
    /// errors.
    #[test]
    fn a_failed_refresh_does_not_fail_populate() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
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
