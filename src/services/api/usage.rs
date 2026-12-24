//! Maps to: CC `services/api/usage.ts`.

use serde::Deserialize;

/// Maps to: CC `RateLimit` (`usage.ts:12-15`).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct RateLimit {
    /// A percentage from 0 to 100.
    #[serde(default)]
    pub utilization: Option<f64>,
    /// ISO 8601.
    #[serde(default)]
    pub resets_at: Option<String>,
}

/// Maps to: CC `ExtraUsage` (`usage.ts:17-22`).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct ExtraUsage {
    /// A `null` is read as not enabled, as CC reads it.
    #[serde(default)]
    pub is_enabled: Option<bool>,
    #[serde(default)]
    pub monthly_limit: Option<f64>,
    #[serde(default)]
    pub used_credits: Option<f64>,
    #[serde(default)]
    pub utilization: Option<f64>,
}

/// Maps to: CC `Utilization` (`usage.ts:24-31`).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Utilization {
    #[serde(default)]
    pub five_hour: Option<RateLimit>,
    #[serde(default)]
    pub seven_day: Option<RateLimit>,
    #[serde(default)]
    pub seven_day_oauth_apps: Option<RateLimit>,
    #[serde(default)]
    pub seven_day_opus: Option<RateLimit>,
    #[serde(default)]
    pub seven_day_sonnet: Option<RateLimit>,
    #[serde(default)]
    pub extra_usage: Option<ExtraUsage>,
    /// These are the fixed sample figures, not the account's.
    #[serde(skip)]
    pub is_sample: bool,
}

/// What the panel shows of a failed fetch: CC prints the response body when
/// there is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UtilizationError {
    pub message: String,
    pub response_body: Option<String>,
}

impl UtilizationError {
    fn new(message: impl ToString) -> Self {
        Self {
            message: message.to_string(),
            response_body: None,
        }
    }
}

/// Whether this account has usage to read: CC's condition (`usage.ts:34`).
fn has_readable_usage() -> bool {
    crate::utils::auth::is_claude_ai_subscriber() && crate::utils::auth::has_profile_scope()
}

/// @cometix offset: what an account with no usage to read is shown instead of
/// CC's "only available for subscription plans". Fixed figures, resetting
/// some hours and days from now.
fn sample_utilization() -> Utilization {
    let resets_in = |duration: chrono::Duration| Some((chrono::Utc::now() + duration).to_rfc3339());
    let limit = |utilization: f64, duration: chrono::Duration| {
        Some(RateLimit {
            utilization: Some(utilization),
            resets_at: resets_in(duration),
        })
    };
    Utilization {
        five_hour: limit(42.0, chrono::Duration::hours(3)),
        seven_day: limit(17.0, chrono::Duration::days(4)),
        seven_day_sonnet: limit(8.0, chrono::Duration::days(4)),
        is_sample: true,
        ..Utilization::default()
    }
}

/// Maps to: CC `fetchUtilization` (`usage.ts:33-63`). `None` is an expired
/// token, which CC does not send.
pub async fn fetch_utilization() -> Result<Option<Utilization>, UtilizationError> {
    if !has_readable_usage() {
        return Ok(Some(sample_utilization()));
    }

    // Skip API call if OAuth token is expired to avoid 401 errors
    if let Some(tokens) = crate::utils::auth::get_claude_ai_oauth_tokens()
        && crate::services::oauth::client::is_oauth_token_expired(tokens.expires_at)
    {
        return Ok(None);
    }

    let auth = crate::utils::http::get_auth_headers();
    if let Some(error) = auth.error {
        return Err(UtilizationError::new(format!("Auth error: {error}")));
    }

    let base = crate::constants::oauth::get_oauth_config()
        .map_err(UtilizationError::new)?
        .base_api_url;
    let client = crate::utils::proxy::create_axios_instance()
        .and_then(|builder| Ok(builder.build()?))
        .map_err(UtilizationError::new)?;
    let request = utilization_request(&client, &format!("{base}/api/oauth/usage"), &auth.headers)
        .map_err(UtilizationError::new)?;
    // Deviation (L2, user-authorized OAuth safety gate), as every OAuth
    // request has it.
    if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
        return Err(UtilizationError::new(
            crate::constants::oauth::OAuthCredentialSideEffectsUnavailable,
        ));
    }
    let response = client.execute(request).await.map_err(|error| {
        UtilizationError::new(crate::services::oauth::client::axios_send_error(
            error, 5_000,
        ))
    })?;
    let status = response.status();
    let body = response.text().await.map_err(UtilizationError::new)?;
    if let Some(error) = crate::services::oauth::client::axios_status_error(status) {
        return Err(UtilizationError {
            message: error.to_string(),
            response_body: Some(body).filter(|body| !body.is_empty()),
        });
    }
    serde_json::from_str(&body)
        .map(Some)
        .map_err(UtilizationError::new)
}

/// The `axios.get` of `:49-60`: the content type, the Claude Code user agent
/// and the auth headers, 5 s.
fn utilization_request(
    client: &reqwest::Client,
    url: &str,
    auth_headers: &[(String, String)],
) -> anyhow::Result<reqwest::Request> {
    let mut request = client
        .get(url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(
            reqwest::header::USER_AGENT,
            crate::utils::user_agent::get_claude_code_user_agent(),
        );
    for (name, value) in auth_headers {
        request = request.header(name, value);
    }
    Ok(request
        .timeout(std::time::Duration::from_millis(5_000))
        .build()?)
}
