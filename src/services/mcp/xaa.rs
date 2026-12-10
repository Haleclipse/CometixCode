//! Maps to: CC `services/mcp/xaa.ts`: Cross-App Access (XAA, SEP-990) — an
//! MCP access token without a browser consent screen, by chaining RFC 8693
//! token exchange at the IdP (id_token → ID-JAG) and the RFC 7523 JWT bearer
//! grant at the authorization server (ID-JAG → access token). The four
//! layer-2 operations and the orchestrator, over the MCP SDK carrier's
//! discovery (`utils/mcp_sdk/`). IdP login and its cache live in
//! `xaa_idp_login.rs` (≙ `xaaIdpLogin.ts`).

use serde_json::Value;

const TOKEN_EXCHANGE_GRANT: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const JWT_BEARER_GRANT: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";
const ID_JAG_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:id-jag";
const ID_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:id_token";

/// Maps to: CC `services/mcp/xaa.ts:77-84` `XaaTokenExchangeError`: the IdP
/// token-exchange leg failed; `should_clear_id_token` tells whether the cached
/// id_token is bad (a 4xx, a structurally invalid body) or may still be good
/// (a 5xx, a non-JSON body).
#[derive(Debug)]
pub struct XaaTokenExchangeError {
    message: String,
    pub should_clear_id_token: bool,
}

impl XaaTokenExchangeError {
    pub fn new(message: impl Into<String>, should_clear_id_token: bool) -> Self {
        Self {
            message: message.into(),
            should_clear_id_token,
        }
    }
}

impl std::fmt::Display for XaaTokenExchangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for XaaTokenExchangeError {}

/// Maps to: CC `services/mcp/xaa.ts:126-129` `ProtectedResourceMetadata`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectedResourceMetadata {
    pub resource: String,
    pub authorization_servers: Vec<String>,
}

/// Maps to: CC `services/mcp/xaa.ts:167-172` `AuthorizationServerMetadata`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizationServerMetadata {
    pub issuer: String,
    pub token_endpoint: String,
    pub grant_types_supported: Option<Vec<String>>,
    pub token_endpoint_auth_methods_supported: Option<Vec<String>>,
}

/// Maps to: CC `services/mcp/xaa.ts:214-219` `JwtAuthGrantResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct JwtAuthGrantResult {
    /// The ID-JAG (Identity Assertion Authorization Grant)
    pub jwt_auth_grant: String,
    pub expires_in: Option<f64>,
    pub scope: Option<String>,
}

/// Maps to: CC `services/mcp/xaa.ts:312-318` `XaaTokenResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct XaaTokenResult {
    pub access_token: String,
    pub token_type: String,
    pub expires_in: Option<f64>,
    pub scope: Option<String>,
    pub refresh_token: Option<String>,
}

/// Maps to: CC `services/mcp/xaa.ts:320-328` `XaaResult`: the tokens and the
/// AS issuer URL discovered via PRM, which callers persist as
/// `discoveryState.authorizationServerUrl` so refresh and revocation find
/// the AS (the MCP URL is not the AS URL in typical XAA setups).
#[derive(Debug, Clone, PartialEq)]
pub struct XaaResult {
    pub access_token: String,
    pub token_type: String,
    pub expires_in: Option<f64>,
    pub scope: Option<String>,
    pub refresh_token: Option<String>,
    pub authorization_server_url: String,
}

/// Maps to: CC `services/mcp/xaa.ts:398-415` `XaaConfig`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XaaConfig {
    /// Client ID registered at the MCP server's authorization server
    pub client_id: String,
    /// Client secret for the MCP server's authorization server
    pub client_secret: String,
    /// Client ID registered at the IdP (for the token-exchange request)
    pub idp_client_id: String,
    /// Optional IdP client secret (client_secret_post) — some IdPs require it
    pub idp_client_secret: Option<String>,
    /// The user's OIDC id_token from the IdP login
    pub idp_id_token: String,
    /// IdP token endpoint (where to send the RFC 8693 token-exchange)
    pub idp_token_endpoint: String,
}

mod runtime {
    use super::*;
    use crate::services::mcp::auth::McpOAuthAbortSignal;
    use crate::utils::mcp_sdk::client::auth as sdk;
    use crate::utils::mcp_sdk::shared::transport::{
        BodyAbort, FetchError, FetchLike, FetchRequest, FetchResponse, send_with,
    };
    use futures::future::BoxFuture;
    use std::sync::Arc;

    const XAA_REQUEST_TIMEOUT_MS: u64 = 30000;

    /// The caller's `AbortError` once its signal aborts.
    fn aborted_error() -> anyhow::Error {
        anyhow::anyhow!("This operation was aborted")
    }

    /// Maps to: CC `services/mcp/xaa.ts:42-54` `makeXaaFetch`: the global
    /// `fetch` under `AbortSignal.any([AbortSignal.timeout(30 s),
    /// abortSignal])` — the timeout's `TimeoutError` or the caller's
    /// `AbortError`, whichever comes first, ends the request, the reading of
    /// its body included. An aborted signal ends it before it starts.
    pub(crate) struct XaaFetch {
        abort_signal: Option<McpOAuthAbortSignal>,
    }

    impl XaaFetch {
        pub(crate) fn new(abort_signal: Option<McpOAuthAbortSignal>) -> Self {
            Self { abort_signal }
        }
    }

    impl FetchLike for XaaFetch {
        fn fetch(&self, request: FetchRequest) -> BoxFuture<'_, Result<FetchResponse, FetchError>> {
            Box::pin(async move {
                let aborted = async {
                    match &self.abort_signal {
                        Some(signal) => signal.cancelled().await,
                        None => std::future::pending().await,
                    }
                };
                // `AbortSignal.timeout` stays live after the headers, so the
                // client's total timeout bounds the caller's body read too;
                // the abort signal goes along with the body.
                let client = crate::utils::proxy::get_proxy_fetch_options(false)
                    .and_then(|builder| {
                        Ok(builder
                            .timeout(std::time::Duration::from_millis(XAA_REQUEST_TIMEOUT_MS))
                            .build()?)
                    })
                    .map_err(FetchError::Other)?;
                let sent = send_with(&client, request, || {
                    anyhow::anyhow!("The operation was aborted due to timeout")
                });
                let response = tokio::select! {
                    biased;
                    () = aborted => return Err(FetchError::Other(aborted_error())),
                    sent = sent => sent?,
                };
                Ok(match &self.abort_signal {
                    Some(signal) => {
                        let signal = signal.clone();
                        response.with_body_abort(BodyAbort {
                            aborted: Arc::new(move || {
                                let signal = signal.clone();
                                Box::pin(async move { signal.cancelled().await })
                            }),
                            error: aborted_error,
                        })
                    }
                    None => response,
                })
            })
        }
    }

    /// Maps to: CC `services/mcp/xaa.ts:61-67` `normalizeUrl`:
    /// `new URL(url).href`, or the input where that throws, with one trailing
    /// `/` removed (`replace(/\/$/, '')`).
    fn normalize_url(value: &str) -> String {
        let href = ada_url::Url::parse(value, None).map(|url| url.href().to_owned());
        let href = href.as_deref().unwrap_or(value);
        href.strip_suffix('/').unwrap_or(href).to_owned()
    }

    /// Maps to: CC `services/mcp/xaa.ts:87-97` `redactTokens` of a string:
    /// every quoted value of a token-bearing key, at any depth and in raw
    /// text alike, replaced, the rest left as it is.
    pub(super) fn redact_tokens(raw: &str) -> String {
        static SENSITIVE_TOKEN_RE: std::sync::LazyLock<regress::Regex> = std::sync::LazyLock::new(
            || {
                regress::Regex::new(
                    r#""(access_token|refresh_token|id_token|assertion|subject_token|client_secret)"\s*:\s*"[^"]*""#,
                )
                .expect("constant xaa.ts SENSITIVE_TOKEN_RE")
            },
        );
        let mut redacted = String::new();
        let mut end = 0;
        for matched in SENSITIVE_TOKEN_RE.find_iter(raw) {
            let key = matched
                .group(1)
                .map(|range| &raw[range])
                .unwrap_or_default();
            redacted.push_str(&raw[end..matched.range.start]);
            redacted.push_str(&format!("\"{key}\":\"[REDACTED]\""));
            end = matched.range.end;
        }
        redacted.push_str(&raw[end..]);
        redacted
    }

    /// `redactTokens` of a non-string: `jsonStringify` first.
    fn redact_value(raw: &Value) -> String {
        match raw {
            Value::String(text) => redact_tokens(text),
            other => redact_tokens(&crate::utils::slow_operations::json_stringify(other, 0)),
        }
    }

    /// `.slice(0, 200)` of a JS string: its first 200 UTF-16 units.
    /// Representation deviation: a surrogate pair cut in half leaves U+FFFD
    /// where JS keeps the lone half, which a Rust string cannot hold.
    fn slice_utf16(value: &str, end: usize) -> String {
        String::from_utf16_lossy(&value.encode_utf16().take(end).collect::<Vec<_>>())
    }

    /// `z.coerce.number()` (zod v4): `Number(value)`, refused when NaN or
    /// infinite.
    fn coerce_number(value: &Value) -> Option<f64> {
        let number = crate::utils::zod::js_to_number(value);
        number.is_finite().then_some(number)
    }

    /// An optional `z.string()`: absent is `None`, a string is itself, any
    /// other value (`null` included) fails the parse (`Err`).
    fn optional_string(
        object: &serde_json::Map<String, Value>,
        key: &str,
    ) -> Result<Option<String>, ()> {
        match object.get(key) {
            None => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.clone())),
            Some(_) => Err(()),
        }
    }

    /// An optional `z.coerce.number()`.
    fn optional_number(
        object: &serde_json::Map<String, Value>,
        key: &str,
    ) -> Result<Option<f64>, ()> {
        object
            .get(key)
            .map(coerce_number)
            .map_or(Ok(None), |number| number.map(Some).ok_or(()))
    }

    /// Maps to: CC `services/mcp/xaa.ts:101-110` `TokenExchangeResponseSchema`:
    /// the four optional fields, and the parsed object as zod gives it (its
    /// keys in the schema's order, the rest stripped) for the error texts.
    fn parse_token_exchange_response(raw: &Value) -> Option<(JwtAuthGrantFields, Value)> {
        let object = raw.as_object()?;
        let fields = JwtAuthGrantFields {
            access_token: optional_string(object, "access_token").ok()?,
            issued_token_type: optional_string(object, "issued_token_type").ok()?,
            expires_in: optional_number(object, "expires_in").ok()?,
            scope: optional_string(object, "scope").ok()?,
        };
        let mut parsed = serde_json::Map::new();
        if let Some(value) = &fields.access_token {
            parsed.insert("access_token".to_string(), value.clone().into());
        }
        if let Some(value) = &fields.issued_token_type {
            parsed.insert("issued_token_type".to_string(), value.clone().into());
        }
        if let Some(value) = fields.expires_in {
            parsed.insert(
                "expires_in".to_string(),
                crate::utils::zod::js_number_to_json(value),
            );
        }
        if let Some(value) = &fields.scope {
            parsed.insert("scope".to_string(), value.clone().into());
        }
        Some((fields, Value::Object(parsed)))
    }

    struct JwtAuthGrantFields {
        access_token: Option<String>,
        issued_token_type: Option<String>,
        expires_in: Option<f64>,
        scope: Option<String>,
    }

    /// Maps to: CC `services/mcp/xaa.ts:112-122` `JwtBearerResponseSchema`: a
    /// non-empty `access_token`, `token_type` defaulting to `Bearer`, and the
    /// optional rest.
    fn parse_jwt_bearer_response(raw: &Value) -> Option<XaaTokenResult> {
        let object = raw.as_object()?;
        let access_token = optional_string(object, "access_token")
            .ok()?
            .filter(|token| !token.is_empty())?;
        Some(XaaTokenResult {
            access_token,
            token_type: optional_string(object, "token_type")
                .ok()?
                .unwrap_or_else(|| "Bearer".to_string()),
            expires_in: optional_number(object, "expires_in").ok()?,
            scope: optional_string(object, "scope").ok()?,
            refresh_token: optional_string(object, "refresh_token").ok()?,
        })
    }

    /// The fetch a layer-2 operation runs on: the one it is given, else
    /// `defaultFetch` (`makeXaaFetch()`, no abort signal).
    fn fetch_or_default<'a>(
        fetch: Option<&'a dyn FetchLike>,
        default: &'a XaaFetch,
    ) -> &'a dyn FetchLike {
        fetch.unwrap_or(default)
    }

    /// Maps to: CC `services/mcp/xaa.ts:131-165` `discoverProtectedResource`:
    /// the SDK's RFC 9728 discovery, any failure as `XAA: PRM discovery
    /// failed: …` (a credential refusal, L2, as it is), then the resource
    /// checked against the server URL (RFC 9728 §3.3 mix-up protection).
    pub(crate) async fn discover_protected_resource(
        server_url: &str,
        fetch: Option<&dyn FetchLike>,
    ) -> anyhow::Result<ProtectedResourceMetadata> {
        let default = XaaFetch::new(None);
        let fetch = fetch_or_default(fetch, &default);
        let prm = async {
            let server = url::Url::parse(server_url).map_err(|_| anyhow::anyhow!("Invalid URL"))?;
            sdk::discover_oauth_protected_resource_metadata(&server, None, fetch).await
        }
        .await
        .map_err(|error| {
            if crate::utils::auth::is_credential_store_refusal(&error) {
                error
            } else {
                anyhow::anyhow!("XAA: PRM discovery failed: {error}")
            }
        })?;
        let first_server = prm
            .authorization_servers
            .as_ref()
            .and_then(|servers| servers.first());
        let (false, Some(first_server)) = (prm.resource.is_empty(), first_server) else {
            anyhow::bail!(
                "XAA: PRM discovery failed: PRM missing resource or authorization_servers"
            );
        };
        if first_server.is_empty() {
            anyhow::bail!(
                "XAA: PRM discovery failed: PRM missing resource or authorization_servers"
            );
        }
        if normalize_url(&prm.resource) != normalize_url(server_url) {
            anyhow::bail!(
                "XAA: PRM discovery failed: PRM resource mismatch: expected {server_url}, got {}",
                prm.resource
            );
        }
        Ok(ProtectedResourceMetadata {
            resource: prm.resource,
            authorization_servers: prm.authorization_servers.unwrap_or_default(),
        })
    }

    /// Maps to: CC `services/mcp/xaa.ts:174-211` `discoverAuthorizationServer`:
    /// the SDK's RFC 8414 + OIDC discovery, then the issuer checked against
    /// the AS URL (RFC 8414 §3.3) and the token endpoint required to be
    /// HTTPS.
    pub(crate) async fn discover_authorization_server(
        as_url: &str,
        fetch: Option<&dyn FetchLike>,
    ) -> anyhow::Result<AuthorizationServerMetadata> {
        let default = XaaFetch::new(None);
        let meta =
            sdk::discover_authorization_server_metadata(as_url, fetch_or_default(fetch, &default))
                .await?;
        let Some(meta) =
            meta.filter(|meta| !meta.issuer.is_empty() && !meta.token_endpoint.is_empty())
        else {
            anyhow::bail!("XAA: AS metadata discovery failed: no valid metadata at {as_url}");
        };
        if normalize_url(&meta.issuer) != normalize_url(as_url) {
            anyhow::bail!(
                "XAA: AS metadata discovery failed: issuer mismatch: expected {as_url}, got {}",
                meta.issuer
            );
        }
        // RFC 8414 §3.3 / RFC 9728 §3 require HTTPS. A PRM-advertised http:// AS
        // that self-consistently reports an http:// issuer would pass the mismatch
        // check above, then we'd POST id_token + client_secret over plaintext.
        // `new URL(...)` throwing is Node's `TypeError: Invalid URL`.
        let token_url = ada_url::Url::parse(&meta.token_endpoint, None)
            .map_err(|_| anyhow::anyhow!("Invalid URL"))?;
        if token_url.protocol() != "https:" {
            anyhow::bail!(
                "XAA: refusing non-HTTPS token endpoint: {}",
                meta.token_endpoint
            );
        }
        let grant_types_supported = meta
            .raw
            .get("grant_types_supported")
            .and_then(Value::as_array)
            .map(|grants| {
                grants
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            });
        Ok(AuthorizationServerMetadata {
            issuer: meta.issuer,
            token_endpoint: meta.token_endpoint,
            grant_types_supported,
            token_endpoint_auth_methods_supported: meta.token_endpoint_auth_methods_supported,
        })
    }

    /// A form `POST` to `endpoint` with the `URLSearchParams` body
    /// (`fetch` keeps the given Content-Type).
    fn form_post(
        endpoint: &str,
        params: &[(&str, &str)],
        authorization: Option<String>,
    ) -> anyhow::Result<FetchRequest> {
        let mut headers = vec![(
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        )];
        if let Some(authorization) = authorization {
            headers.push(("Authorization".to_string(), authorization));
        }
        Ok(FetchRequest {
            method: reqwest::Method::POST,
            url: reqwest::Url::parse(endpoint)?,
            headers,
            body: Some(
                url::form_urlencoded::Serializer::new(String::new())
                    .extend_pairs(params)
                    .finish(),
            ),
        })
    }

    /// Maps to: CC `services/mcp/xaa.ts:221-310` `requestJwtAuthorizationGrant`:
    /// RFC 8693 token exchange at the IdP, id_token → ID-JAG, the client
    /// secret (when there is one) in the body; the response must name an
    /// ID-JAG.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn request_jwt_authorization_grant(
        token_endpoint: &str,
        audience: &str,
        resource: &str,
        id_token: &str,
        client_id: &str,
        client_secret: Option<&str>,
        scope: Option<&str>,
        fetch: Option<&dyn FetchLike>,
    ) -> anyhow::Result<JwtAuthGrantResult> {
        let default = XaaFetch::new(None);
        let fetch = fetch_or_default(fetch, &default);
        let mut params = vec![
            ("grant_type", TOKEN_EXCHANGE_GRANT),
            ("requested_token_type", ID_JAG_TOKEN_TYPE),
            ("audience", audience),
            ("resource", resource),
            ("subject_token", id_token),
            ("subject_token_type", ID_TOKEN_TYPE),
            ("client_id", client_id),
        ];
        if let Some(client_secret) = client_secret.filter(|secret| !secret.is_empty()) {
            params.push(("client_secret", client_secret));
        }
        if let Some(scope) = scope.filter(|scope| !scope.is_empty()) {
            params.push(("scope", scope));
        }

        let request = form_post(token_endpoint, &params, None)?;
        // Deviation (L2, user-authorized OAuth safety gate): CC
        // `services/mcp/xaa.ts:221-310` sends the fully prepared ID-token
        // exchange. Cometix rejects at the final credential HTTP outlet.
        if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
            return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
        }
        let response = fetch.fetch(request).await.map_err(FetchError::into_error)?;
        if !response.ok() {
            let status = response.status;
            let text = response.text().await.map_err(FetchError::into_error)?;
            let body = slice_utf16(&redact_tokens(&text), 200);
            // 4xx → id_token rejected (invalid_grant etc.), clear cache.
            // 5xx → IdP outage, id_token may still be valid, preserve it.
            let should_clear = status < 500;
            return Err(XaaTokenExchangeError::new(
                format!("XAA: token exchange failed: HTTP {status}: {body}"),
                should_clear,
            )
            .into());
        }
        // `await res.json()` in a try: a body that cannot be read is caught
        // as one that is not JSON.
        let Some(raw_exchange) = response
            .text()
            .await
            .ok()
            .and_then(|body| serde_json::from_str::<Value>(&body).ok())
        else {
            // Transient network condition (captive portal, proxy) — don't clear id_token.
            return Err(XaaTokenExchangeError::new(
                format!(
                    "XAA: token exchange returned non-JSON (captive portal?) at {token_endpoint}"
                ),
                false,
            )
            .into());
        };
        let Some((result, parsed)) = parse_token_exchange_response(&raw_exchange) else {
            return Err(XaaTokenExchangeError::new(
                format!(
                    "XAA: token exchange response did not match expected shape: {}",
                    redact_value(&raw_exchange)
                ),
                true,
            )
            .into());
        };
        let Some(access_token) = result.access_token.filter(|token| !token.is_empty()) else {
            return Err(XaaTokenExchangeError::new(
                format!(
                    "XAA: token exchange response missing access_token: {}",
                    redact_value(&parsed)
                ),
                true,
            )
            .into());
        };
        if result.issued_token_type.as_deref() != Some(ID_JAG_TOKEN_TYPE) {
            return Err(XaaTokenExchangeError::new(
                format!(
                    "XAA: token exchange returned unexpected issued_token_type: {}",
                    result.issued_token_type.as_deref().unwrap_or("undefined")
                ),
                true,
            )
            .into());
        }
        Ok(JwtAuthGrantResult {
            jwt_auth_grant: access_token,
            expires_in: result.expires_in,
            scope: result.scope,
        })
    }

    /// Maps to: CC `services/mcp/xaa.ts:330-394` `exchangeJwtAuthGrant`:
    /// RFC 7523 JWT bearer grant at the AS, ID-JAG → access token, the client
    /// in HTTP Basic of its URI-encoded pair (the default, which SEP-990
    /// conformance requires) or in the body.
    pub(crate) async fn exchange_jwt_auth_grant(
        token_endpoint: &str,
        assertion: &str,
        client_id: &str,
        client_secret: &str,
        auth_method: Option<&str>,
        scope: Option<&str>,
        fetch: Option<&dyn FetchLike>,
    ) -> anyhow::Result<XaaTokenResult> {
        let default = XaaFetch::new(None);
        let fetch = fetch_or_default(fetch, &default);
        let auth_method = auth_method.unwrap_or("client_secret_basic");

        let mut params = vec![("grant_type", JWT_BEARER_GRANT), ("assertion", assertion)];
        if let Some(scope) = scope.filter(|scope| !scope.is_empty()) {
            params.push(("scope", scope));
        }
        let mut authorization = None;
        if auth_method == "client_secret_basic" {
            use base64::Engine as _;
            let basic_auth = base64::engine::general_purpose::STANDARD.encode(format!(
                "{}:{}",
                crate::utils::string_utils::encode_uri_component(client_id),
                crate::utils::string_utils::encode_uri_component(client_secret)
            ));
            authorization = Some(format!("Basic {basic_auth}"));
        } else {
            params.push(("client_id", client_id));
            params.push(("client_secret", client_secret));
        }

        let request = form_post(token_endpoint, &params, authorization)?;
        // Deviation (L2, user-authorized OAuth safety gate): CC
        // `services/mcp/xaa.ts:330-394` sends the prepared ID-JAG bearer
        // grant. Cometix rejects at the final credential HTTP outlet.
        if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
            return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
        }
        let response = fetch.fetch(request).await.map_err(FetchError::into_error)?;
        if !response.ok() {
            let status = response.status;
            let text = response.text().await.map_err(FetchError::into_error)?;
            let body = slice_utf16(&redact_tokens(&text), 200);
            anyhow::bail!("XAA: jwt-bearer grant failed: HTTP {status}: {body}");
        }
        // `await res.json()` in a try: a body that cannot be read is caught
        // as one that is not JSON.
        let Some(raw_tokens) = response
            .text()
            .await
            .ok()
            .and_then(|body| serde_json::from_str::<Value>(&body).ok())
        else {
            anyhow::bail!(
                "XAA: jwt-bearer grant returned non-JSON (captive portal?) at {token_endpoint}"
            );
        };
        parse_jwt_bearer_response(&raw_tokens).ok_or_else(|| {
            anyhow::anyhow!(
                "XAA: jwt-bearer response did not match expected shape: {}",
                redact_value(&raw_tokens)
            )
        })
    }

    /// Maps to: CC `services/mcp/xaa.ts:417-511` `performCrossAppAccess`: PRM
    /// → AS metadata (each advertised AS in turn, one that explicitly leaves
    /// out jwt-bearer skipped) → token exchange → JWT bearer grant, every
    /// request on one `makeXaaFetch(abortSignal)`.
    pub(crate) async fn perform_cross_app_access(
        server_url: &str,
        config: XaaConfig,
        server_name: &str,
        abort_signal: Option<&McpOAuthAbortSignal>,
    ) -> anyhow::Result<XaaResult> {
        let fetch = XaaFetch::new(abort_signal.cloned());
        let aborted = || abort_signal.is_some_and(McpOAuthAbortSignal::is_aborted);

        crate::utils::log::log_mcp_debug(
            server_name,
            &format!("XAA: discovering PRM for {server_url}"),
        );
        let prm = discover_protected_resource(server_url, Some(&fetch)).await?;
        crate::utils::log::log_mcp_debug(
            server_name,
            &format!(
                "XAA: discovered resource={} ASes=[{}]",
                prm.resource,
                prm.authorization_servers.join(", ")
            ),
        );

        // Try each advertised AS in order. grant_types_supported is OPTIONAL per
        // RFC 8414 §2 — only skip if the AS explicitly advertises a list that omits
        // jwt-bearer. If absent, let the token endpoint decide.
        let mut as_meta = None;
        let mut as_errors = Vec::new();
        for as_url in &prm.authorization_servers {
            let candidate = match discover_authorization_server(as_url, Some(&fetch)).await {
                Ok(candidate) => candidate,
                // Deviation (L2): a credential refusal is not one AS's failure.
                Err(error) if crate::utils::auth::is_credential_store_refusal(&error) => {
                    return Err(error);
                }
                Err(error) => {
                    if aborted() {
                        return Err(error);
                    }
                    as_errors.push(format!("{as_url}: {error}"));
                    continue;
                }
            };
            if let Some(grants) = candidate
                .grant_types_supported
                .as_ref()
                .filter(|grants| !grants.iter().any(|grant| grant == JWT_BEARER_GRANT))
            {
                as_errors.push(format!(
                    "{as_url}: does not advertise jwt-bearer grant (supported: {})",
                    grants.join(", ")
                ));
                continue;
            }
            as_meta = Some(candidate);
            break;
        }
        let Some(as_meta) = as_meta else {
            anyhow::bail!(
                "XAA: no authorization server supports jwt-bearer. Tried: {}",
                as_errors.join("; ")
            );
        };
        // Pick auth method from what the AS advertises. We handle
        // client_secret_basic and client_secret_post; if the AS only supports post,
        // honor that, else default to basic (SEP-990 conformance expectation).
        let auth_method = if as_meta
            .token_endpoint_auth_methods_supported
            .as_ref()
            .is_some_and(|methods| {
                !methods.iter().any(|method| method == "client_secret_basic")
                    && methods.iter().any(|method| method == "client_secret_post")
            }) {
            "client_secret_post"
        } else {
            "client_secret_basic"
        };
        crate::utils::log::log_mcp_debug(
            server_name,
            &format!(
                "XAA: AS issuer={} token_endpoint={} auth_method={auth_method}",
                as_meta.issuer, as_meta.token_endpoint
            ),
        );

        crate::utils::log::log_mcp_debug(server_name, "XAA: exchanging id_token for ID-JAG at IdP");
        let jag = request_jwt_authorization_grant(
            &config.idp_token_endpoint,
            &as_meta.issuer,
            &prm.resource,
            &config.idp_id_token,
            &config.idp_client_id,
            config.idp_client_secret.as_deref(),
            None,
            Some(&fetch),
        )
        .await?;
        crate::utils::log::log_mcp_debug(server_name, "XAA: ID-JAG obtained");

        crate::utils::log::log_mcp_debug(
            server_name,
            "XAA: exchanging ID-JAG for access_token at AS",
        );
        let tokens = exchange_jwt_auth_grant(
            &as_meta.token_endpoint,
            &jag.jwt_auth_grant,
            &config.client_id,
            &config.client_secret,
            Some(auth_method),
            None,
            Some(&fetch),
        )
        .await?;
        crate::utils::log::log_mcp_debug(server_name, "XAA: access_token obtained");

        Ok(XaaResult {
            access_token: tokens.access_token,
            token_type: tokens.token_type,
            expires_in: tokens.expires_in,
            scope: tokens.scope,
            refresh_token: tokens.refresh_token,
            authorization_server_url: as_meta.issuer,
        })
    }

    #[cfg(test)]
    mod runtime_tests {
        use super::*;

        #[test]
        fn normalize_url_follows_cc_on_the_j6b_corpus() {
            // CC `xaa.ts:61-67`: one trailing `/` comes off, after `href` or
            // from the raw input where `new URL` throws.
            assert_eq!(normalize_url("https://as.example//"), "https://as.example/");
            assert_eq!(normalize_url("not a url//"), "not a url/");
            // Node 24 values: `tests/fixtures/oracles/generators/j6b_url_sites_oracle.mjs`.
            for line in
                include_str!("../../../tests/fixtures/oracles/j6b-url-sites-2.1.88/cases.jsonl")
                    .lines()
            {
                let case: Value = serde_json::from_str(line).unwrap();
                assert_eq!(
                    normalize_url(case["u"].as_str().unwrap()),
                    case["nx"].as_str().unwrap(),
                    "{line}"
                );
            }
        }

        /// CC `xaa.ts:87-97`: the quoted values of the six keys are replaced
        /// where they stand — nested, in raw text, with whitespace around the
        /// colon — and nothing else changes (a non-string value is kept).
        #[test]
        fn redact_tokens_replaces_quoted_values_where_they_stand() {
            assert_eq!(
                redact_tokens(
                    r#"{"error":"invalid_grant","subject_token" : "eyJ.a.b","nested":{"client_secret":"s"},"access_token":5}"#
                ),
                r#"{"error":"invalid_grant","subject_token":"[REDACTED]","nested":{"client_secret":"[REDACTED]"},"access_token":5}"#
            );
            assert_eq!(
                redact_tokens(r#"oops "id_token":"x" tail"#),
                r#"oops "id_token":"[REDACTED]" tail"#
            );
            assert_eq!(
                redact_value(&serde_json::json!({"assertion": "jag", "n": 1.5})),
                r#"{"assertion":"[REDACTED]","n":1.5}"#
            );
        }

        /// CC `xaa.ts:101-122`, zod v4: the optional strings refuse any other
        /// type, `null` included; `z.coerce.number()` takes what `Number()`
        /// makes finite; the jwt-bearer `token_type` defaults to `Bearer`.
        #[test]
        fn the_response_schemas_follow_zod() {
            let exchange =
                |value: Value| parse_token_exchange_response(&value).map(|(_, parsed)| parsed);
            assert_eq!(
                exchange(
                    serde_json::json!({"expires_in": "300", "extra": 1, "access_token": "jag"})
                ),
                Some(serde_json::json!({"access_token": "jag", "expires_in": 300}))
            );
            assert_eq!(
                exchange(serde_json::json!({"expires_in": null})),
                Some(serde_json::json!({"expires_in": 0}))
            );
            for refused in [
                serde_json::json!([]),
                serde_json::json!(null),
                serde_json::json!({"access_token": null}),
                serde_json::json!({"access_token": 5}),
                serde_json::json!({"expires_in": "soon"}),
                serde_json::json!({"expires_in": "Infinity"}),
                serde_json::json!({"scope": ["a"]}),
            ] {
                assert_eq!(exchange(refused.clone()), None, "{refused}");
            }

            let bearer = |value: Value| parse_jwt_bearer_response(&value);
            assert_eq!(
                bearer(serde_json::json!({"access_token": "at", "expires_in": "3600"})),
                Some(XaaTokenResult {
                    access_token: "at".to_string(),
                    token_type: "Bearer".to_string(),
                    expires_in: Some(3600.0),
                    scope: None,
                    refresh_token: None,
                })
            );
            for refused in [
                serde_json::json!({}),
                serde_json::json!({"access_token": ""}),
                serde_json::json!({"access_token": "at", "token_type": null}),
                serde_json::json!({"access_token": "at", "refresh_token": 1}),
            ] {
                assert_eq!(bearer(refused.clone()), None, "{refused}");
            }
        }
    }
}

pub(crate) use runtime::perform_cross_app_access;

#[cfg(test)]
pub(crate) mod tests {
    use super::runtime::{exchange_jwt_auth_grant, request_jwt_authorization_grant};
    use super::*;

    fn unaccepted_endpoint() -> (std::net::TcpListener, String) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/token", listener.local_addr().unwrap());
        (listener, endpoint)
    }

    fn assert_no_connection(listener: &std::net::TcpListener) {
        assert!(matches!(
            listener.accept(),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
        ));
    }

    #[tokio::test]
    async fn xaa_token_exchange_outlets_use_canonical_default_closed_gate() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        crate::utils::tls_provider::install_crypto_provider();
        let (listener, endpoint) = unaccepted_endpoint();
        let error = request_jwt_authorization_grant(
            &endpoint,
            "audience",
            "resource",
            "id-token",
            "idp-client",
            Some("idp-secret"),
            Some("openid"),
            None,
        )
        .await
        .expect_err("ID-token exchange must be default-closed");
        assert!(
            error
                .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>()
                .is_some()
        );
        assert_no_connection(&listener);

        let (listener, endpoint) = unaccepted_endpoint();
        let error = exchange_jwt_auth_grant(
            &endpoint,
            "id-jag",
            "as-client",
            "as-secret",
            Some("client_secret_post"),
            Some("read write"),
            None,
        )
        .await
        .expect_err("JWT bearer exchange must be default-closed");
        assert!(
            error
                .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>()
                .is_some()
        );
        assert_no_connection(&listener);
    }

    /// An endpoint that answers the first request with `head` and then
    /// whatever `rest` does with the socket.
    async fn one_answer(
        head: &'static [u8],
        rest: impl FnOnce(tokio::net::TcpStream) -> futures::future::BoxFuture<'static, ()>
        + Send
        + 'static,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/token", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 4096];
            let _ = socket.read(&mut request).await.unwrap();
            socket.write_all(head).await.unwrap();
            rest(socket).await;
        });
        (endpoint, server)
    }

    /// CC `xaa.ts:275-285`: the token exchange's 2xx body goes through
    /// `res.json()` in a try, so one that cannot be read — the connection
    /// closing short of its length — is reported as non-JSON, keeping the
    /// id_token.
    #[tokio::test]
    async fn a_token_exchange_body_that_cannot_be_read_is_not_json_like_official() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(true);
        crate::utils::tls_provider::install_crypto_provider();
        let (endpoint, server) = one_answer(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{\"acc",
            |socket| Box::pin(async move { drop(socket) }),
        )
        .await;
        let error = request_jwt_authorization_grant(
            &endpoint,
            "audience",
            "resource",
            "id-token",
            "idp-client",
            Some("idp-secret"),
            None,
            None,
        )
        .await
        .expect_err("a body that cannot be read");
        let exchange = error
            .downcast_ref::<XaaTokenExchangeError>()
            .expect("the token exchange's error");
        assert_eq!(
            exchange.to_string(),
            format!("XAA: token exchange returned non-JSON (captive portal?) at {endpoint}")
        );
        assert!(!exchange.should_clear_id_token);
        server.await.unwrap();
    }

    /// CC `xaa.ts:42-54`: the request's signal — the caller's abort among
    /// it — stays live while the body is read, so aborting then ends the
    /// read with the caller's `AbortError`.
    #[tokio::test]
    async fn the_caller_s_abort_ends_a_body_being_read() {
        use crate::utils::mcp_sdk::shared::transport::{FetchLike, FetchRequest};
        let (endpoint, server) = one_answer(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{\"\r\n",
            |socket| {
                Box::pin(async move {
                    // The rest of the body never comes.
                    std::future::pending::<()>().await;
                    drop(socket);
                })
            },
        )
        .await;
        let handle = crate::services::mcp::auth::McpOAuthAbortHandle::new();
        let fetch = super::runtime::XaaFetch::new(Some(handle.signal()));
        let response = fetch
            .fetch(FetchRequest {
                method: reqwest::Method::POST,
                url: url::Url::parse(&endpoint).unwrap(),
                headers: Vec::new(),
                body: Some(String::new()),
            })
            .await
            .expect("the headers");
        assert_eq!(response.status, 200);
        handle.abort();
        let error = tokio::time::timeout(std::time::Duration::from_secs(10), response.text())
            .await
            .expect("the abort ends the read")
            .expect_err("aborted");
        assert_eq!(error.into_error().to_string(), "This operation was aborted");
        server.abort();
    }

    use crate::utils::test_env::{FakeOAuthServer, TEST_ENV_LOCK};

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    /// The TLS stand-in as all three parties: the MCP server's RFC 9728
    /// metadata at `/mcp` naming the stand-in as its authorization server,
    /// that AS's RFC 8414 metadata (`as_extra` merged in) with a jwt-bearer
    /// token endpoint at `/as/token`, and the IdP's token endpoint at
    /// `/idp/token`.
    pub(crate) fn serve_xaa(server: &FakeOAuthServer, as_extra: Value) {
        let base = server.base_url();
        server.respond(
            "GET /.well-known/oauth-protected-resource/mcp",
            200,
            serde_json::json!({
                "resource": format!("{base}/mcp"),
                "authorization_servers": [base],
            })
            .to_string(),
        );
        let mut metadata = serde_json::json!({
            "issuer": base,
            "authorization_endpoint": format!("{base}/as/authorize"),
            "token_endpoint": format!("{base}/as/token"),
            "response_types_supported": ["code"],
            "grant_types_supported": [JWT_BEARER_GRANT],
        });
        metadata
            .as_object_mut()
            .unwrap()
            .extend(as_extra.as_object().unwrap().clone());
        server.respond(
            "GET /.well-known/oauth-authorization-server",
            200,
            metadata.to_string(),
        );
        server.respond(
            "POST /idp/token",
            200,
            serde_json::json!({
                "access_token": "id-jag-1",
                "issued_token_type": ID_JAG_TOKEN_TYPE,
                "expires_in": "300",
            })
            .to_string(),
        );
        server.respond(
            "POST /as/token",
            200,
            serde_json::json!({
                "access_token": "mcp-xaa",
                "expires_in": 3600,
                "scope": "mcp:read",
            })
            .to_string(),
        );
    }

    fn xaa_config(server: &FakeOAuthServer) -> XaaConfig {
        XaaConfig {
            client_id: "as client".to_string(),
            client_secret: "s3cr:t/~*".to_string(),
            idp_client_id: "idp-client".to_string(),
            idp_client_secret: Some("idp-secret".to_string()),
            idp_id_token: "id-token~1*".to_string(),
            idp_token_endpoint: format!("{}/idp/token", server.base_url()),
        }
    }

    fn routes(server: &FakeOAuthServer) -> Vec<String> {
        server
            .requests()
            .iter()
            .map(|request| format!("{} {}", request.method, request.path))
            .collect()
    }

    fn form(request: &crate::utils::test_env::FakeOAuthRequest) -> Vec<(String, String)> {
        url::form_urlencoded::parse(request.body.as_bytes())
            .into_owned()
            .collect()
    }

    fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    /// The MCP debug lines logged from now on.
    fn capture_mcp_debug() -> std::sync::Arc<std::sync::Mutex<Vec<String>>> {
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = std::sync::Arc::clone(&lines);
        crate::utils::log::attach_error_log_sink(crate::utils::log::ErrorLogSink {
            log_error: std::sync::Arc::new(|_| Ok(())),
            log_mcp_error: std::sync::Arc::new(|_, _| Ok(())),
            log_mcp_debug: std::sync::Arc::new(move |_, message| {
                recorded.lock().unwrap().push(message.to_string());
                Ok(())
            }),
            get_errors_path: std::sync::Arc::new(|| Err(std::io::ErrorKind::Unsupported.into())),
            get_mcp_logs_path: std::sync::Arc::new(|_| Err(std::io::ErrorKind::Unsupported.into())),
        })
        .unwrap();
        lines
    }

    fn cross_app_access(
        server: &FakeOAuthServer,
        abort_signal: Option<&crate::services::mcp::auth::McpOAuthAbortSignal>,
    ) -> anyhow::Result<XaaResult> {
        block_on(perform_cross_app_access(
            &format!("{}/mcp", server.base_url()),
            xaa_config(server),
            "docs",
            abort_signal,
        ))
    }

    /// CC `xaa.ts:417-511`, the gate open against the TLS stand-in: PRM, then
    /// AS metadata, then RFC 8693 at the IdP (every field, the IdP secret in
    /// the body), then RFC 7523 at the AS with HTTP Basic of the URI-encoded
    /// pair; the result carries the AS issuer. `expires_in` is coerced, as
    /// `z.coerce.number()` coerces it, and the seven debug lines are logged.
    #[test]
    fn cross_app_access_exchanges_the_id_token_for_an_access_token() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let debug = capture_mcp_debug();
        let server = FakeOAuthServer::start_tls();
        serve_xaa(&server, serde_json::json!({}));
        let base = server.base_url();

        let result = cross_app_access(&server, None).unwrap();

        assert_eq!(
            result,
            XaaResult {
                access_token: "mcp-xaa".to_string(),
                token_type: "Bearer".to_string(),
                expires_in: Some(3600.0),
                scope: Some("mcp:read".to_string()),
                refresh_token: None,
                authorization_server_url: base.clone(),
            }
        );
        assert_eq!(
            routes(&server),
            [
                "GET /.well-known/oauth-protected-resource/mcp",
                "GET /.well-known/oauth-authorization-server",
                "POST /idp/token",
                "POST /as/token",
            ]
        );
        let requests = server.requests();
        assert_eq!(
            requests[2].header("content-type"),
            Some("application/x-www-form-urlencoded")
        );
        assert_eq!(
            form(&requests[2]),
            pairs(&[
                ("grant_type", TOKEN_EXCHANGE_GRANT),
                ("requested_token_type", ID_JAG_TOKEN_TYPE),
                ("audience", &base),
                ("resource", &format!("{base}/mcp")),
                ("subject_token", "id-token~1*"),
                ("subject_token_type", ID_TOKEN_TYPE),
                ("client_id", "idp-client"),
                ("client_secret", "idp-secret"),
            ])
        );
        // `URLSearchParams` encodes `~` and leaves `*`.
        assert!(
            requests[2].body.contains("&subject_token=id-token%7E1*&"),
            "{}",
            requests[2].body
        );
        assert_eq!(requests[2].header("authorization"), None);
        use base64::Engine as _;
        assert_eq!(
            requests[3].header("authorization"),
            Some(
                format!(
                    "Basic {}",
                    base64::engine::general_purpose::STANDARD.encode("as%20client:s3cr%3At%2F~*")
                )
                .as_str()
            )
        );
        assert_eq!(
            form(&requests[3]),
            pairs(&[("grant_type", JWT_BEARER_GRANT), ("assertion", "id-jag-1")])
        );
        assert_eq!(
            *debug.lock().unwrap(),
            [
                format!("XAA: discovering PRM for {base}/mcp"),
                format!("XAA: discovered resource={base}/mcp ASes=[{base}]"),
                format!(
                    "XAA: AS issuer={base} token_endpoint={base}/as/token auth_method=client_secret_basic"
                ),
                "XAA: exchanging id_token for ID-JAG at IdP".to_string(),
                "XAA: ID-JAG obtained".to_string(),
                "XAA: exchanging ID-JAG for access_token at AS".to_string(),
                "XAA: access_token obtained".to_string(),
            ]
        );
    }

    /// CC `xaa.ts:474-481`, `:357-367`: an AS that advertises only
    /// `client_secret_post` gets the client in the body.
    #[test]
    fn an_as_advertising_only_post_gets_the_client_in_the_body() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        serve_xaa(
            &server,
            serde_json::json!({"token_endpoint_auth_methods_supported": ["client_secret_post"]}),
        );

        cross_app_access(&server, None).unwrap();

        let requests = server.requests();
        assert_eq!(requests[3].header("authorization"), None);
        assert_eq!(
            form(&requests[3]),
            pairs(&[
                ("grant_type", JWT_BEARER_GRANT),
                ("assertion", "id-jag-1"),
                ("client_id", "as client"),
                ("client_secret", "s3cr:t/~*"),
            ])
        );
    }

    /// CC `xaa.ts:265-274`: a refused token exchange is an
    /// `XaaTokenExchangeError` whose body is redacted and cut to 200 UTF-16
    /// units; a 4xx clears the cached id_token, a 5xx keeps it. The AS is
    /// never asked.
    #[test]
    fn a_refused_token_exchange_says_whether_to_clear_the_id_token() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        serve_xaa(&server, serde_json::json!({}));
        for (status, should_clear) in [(400, true), (503, false)] {
            server.respond(
                "POST /idp/token",
                status,
                format!(
                    r#"{{"error":"invalid_grant","subject_token":"leak","pad":"{}"}}"#,
                    "x".repeat(300)
                ),
            );

            let error = cross_app_access(&server, None).unwrap_err();

            let exchange = error.downcast_ref::<XaaTokenExchangeError>().unwrap();
            assert_eq!(exchange.should_clear_id_token, should_clear);
            let redacted = format!(
                r#"{{"error":"invalid_grant","subject_token":"[REDACTED]","pad":"{}"}}"#,
                "x".repeat(300)
            );
            assert_eq!(
                error.to_string(),
                format!(
                    "XAA: token exchange failed: HTTP {status}: {}",
                    &redacted[..200]
                )
            );
        }
        assert!(!routes(&server).contains(&"POST /as/token".to_string()));
    }

    /// CC `xaa.ts:284-304`: a body of the wrong shape, one without a token
    /// (printed as zod parsed it) and one naming another token type are each
    /// an `XaaTokenExchangeError` that clears the id_token.
    #[test]
    fn a_token_exchange_response_of_the_wrong_kind_clears_the_id_token() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        serve_xaa(&server, serde_json::json!({}));
        for (body, message) in [
            (
                r#"{"access_token":5,"id_token":"leak"}"#,
                r#"XAA: token exchange response did not match expected shape: {"access_token":5,"id_token":"[REDACTED]"}"#.to_string(),
            ),
            (
                r#"{"extra":"dropped","expires_in":"60","issued_token_type":"x"}"#,
                r#"XAA: token exchange response missing access_token: {"issued_token_type":"x","expires_in":60}"#.to_string(),
            ),
            (
                r#"{"access_token":"jag"}"#,
                "XAA: token exchange returned unexpected issued_token_type: undefined".to_string(),
            ),
        ] {
            server.respond("POST /idp/token", 200, body);

            let error = cross_app_access(&server, None).unwrap_err();

            assert!(
                error
                    .downcast_ref::<XaaTokenExchangeError>()
                    .unwrap()
                    .should_clear_id_token
            );
            assert_eq!(error.to_string(), message);
        }
    }

    /// CC `xaa.ts:375-393`: a refused jwt-bearer grant and a response of the
    /// wrong shape are plain errors naming the grant.
    #[test]
    fn a_refused_jwt_bearer_grant_names_the_grant() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        serve_xaa(&server, serde_json::json!({}));

        server.respond("POST /as/token", 401, r#"{"error":"invalid_client"}"#);
        let error = cross_app_access(&server, None).unwrap_err();
        assert!(error.downcast_ref::<XaaTokenExchangeError>().is_none());
        assert_eq!(
            error.to_string(),
            r#"XAA: jwt-bearer grant failed: HTTP 401: {"error":"invalid_client"}"#
        );

        server.respond(
            "POST /as/token",
            200,
            r#"{"access_token":"at","token_type":5,"refresh_token":"leak"}"#,
        );
        assert_eq!(
            cross_app_access(&server, None).unwrap_err().to_string(),
            r#"XAA: jwt-bearer response did not match expected shape: {"access_token":"[REDACTED]","token_type":5,"refresh_token":"[REDACTED]"}"#
        );
    }

    /// CC `xaa.ts:131-165`, `:441-471`: the protected resource must be the
    /// server itself, and an AS that advertises a grant list without
    /// jwt-bearer, or a non-HTTPS token endpoint, is skipped with its reason.
    #[test]
    fn discovery_refuses_a_mismatched_resource_and_unfit_authorization_servers() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        let base = server.base_url();
        serve_xaa(
            &server,
            serde_json::json!({"grant_types_supported": ["authorization_code"]}),
        );
        assert_eq!(
            cross_app_access(&server, None).unwrap_err().to_string(),
            format!(
                "XAA: no authorization server supports jwt-bearer. Tried: {base}: does not advertise jwt-bearer grant (supported: authorization_code)"
            )
        );

        serve_xaa(
            &server,
            serde_json::json!({"token_endpoint": "http://127.0.0.1:9/as/token"}),
        );
        assert_eq!(
            cross_app_access(&server, None).unwrap_err().to_string(),
            format!(
                "XAA: no authorization server supports jwt-bearer. Tried: {base}: XAA: refusing non-HTTPS token endpoint: http://127.0.0.1:9/as/token"
            )
        );

        server.respond(
            "GET /.well-known/oauth-protected-resource/mcp",
            200,
            serde_json::json!({
                "resource": "https://elsewhere.example/mcp",
                "authorization_servers": [base],
            })
            .to_string(),
        );
        assert_eq!(
            cross_app_access(&server, None).unwrap_err().to_string(),
            format!(
                "XAA: PRM discovery failed: PRM resource mismatch: expected {base}/mcp, got https://elsewhere.example/mcp"
            )
        );
        assert!(
            !routes(&server)
                .iter()
                .any(|route| route.starts_with("POST"))
        );
    }

    /// The gate closed: the PRM discovery's request refuses, and the refusal
    /// comes out of `performCrossAppAccess` as it is — not wrapped as `XAA:
    /// PRM discovery failed: …` (`xaa.ts:146-150` wraps everything else) —
    /// with nothing sent.
    #[test]
    fn a_closed_gate_refuses_the_prm_discovery_as_it_is() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        crate::utils::tls_provider::install_crypto_provider();
        let (listener, endpoint) = unaccepted_endpoint();
        let server_url = endpoint.replace("/token", "/mcp");
        let config = XaaConfig {
            client_id: "as-client".to_string(),
            client_secret: "as-secret".to_string(),
            idp_client_id: "idp-client".to_string(),
            idp_client_secret: None,
            idp_id_token: "id-token".to_string(),
            idp_token_endpoint: endpoint,
        };

        let error =
            block_on(perform_cross_app_access(&server_url, config, "docs", None)).unwrap_err();

        assert!(
            error
                .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>()
                .is_some(),
            "{error}"
        );
        assert_no_connection(&listener);
    }

    /// The gate closing once the PRM is found: the AS discovery's refusal is
    /// not one AS's failure (`xaa.ts:449-454` collects those) but the flow's,
    /// as it is.
    #[test]
    fn a_refused_as_discovery_is_not_one_authorization_servers_failure() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        serve_xaa(&server, serde_json::json!({}));
        let base = server.base_url();
        server.respond_with("GET /.well-known/oauth-protected-resource/mcp", move |_| {
            crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
            crate::utils::test_env::FakeOAuthReply {
                status: 200,
                headers: Vec::new(),
                body: serde_json::json!({
                    "resource": format!("{base}/mcp"),
                    "authorization_servers": [base],
                })
                .to_string(),
            }
        });

        let error = cross_app_access(&server, None).unwrap_err();

        assert!(
            error
                .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>()
                .is_some(),
            "{error}"
        );
        assert_eq!(
            routes(&server),
            ["GET /.well-known/oauth-protected-resource/mcp"]
        );
    }

    /// CC `xaa.ts:449-452`: an abort while an AS is discovered ends the flow
    /// with that discovery's `AbortError`, not as one AS's failure. (The
    /// stand-in aborts before it answers, and an aborted signal wins over
    /// a response, so the discovery's request is the one ended.)
    #[test]
    fn an_abort_during_the_as_discovery_ends_the_flow() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        serve_xaa(&server, serde_json::json!({}));
        let base = server.base_url();
        let handle = crate::services::mcp::auth::McpOAuthAbortHandle::new();
        let aborter = handle.clone();
        server.respond_with("GET /.well-known/oauth-authorization-server", move |_| {
            aborter.abort();
            crate::utils::test_env::FakeOAuthReply {
                status: 200,
                headers: Vec::new(),
                body: serde_json::json!({
                    "issuer": base,
                    "authorization_endpoint": format!("{base}/as/authorize"),
                    "token_endpoint": format!("{base}/as/token"),
                    "response_types_supported": ["code"],
                })
                .to_string(),
            }
        });

        let error = cross_app_access(&server, Some(&handle.signal())).unwrap_err();

        assert_eq!(error.to_string(), "This operation was aborted");
        assert!(
            !routes(&server)
                .iter()
                .any(|route| route.starts_with("POST"))
        );
    }

    /// CC `xaa.ts:266`: a refused exchange's body is cut at 200 UTF-16
    /// units, so a character outside the BMP straddling the cut is halved
    /// (U+FFFD here, `slice_utf16`).
    #[test]
    fn a_refused_exchange_body_is_cut_at_two_hundred_utf16_units() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        serve_xaa(&server, serde_json::json!({}));
        server.respond("POST /idp/token", 400, format!("{}😀tail", "x".repeat(199)));

        let error = cross_app_access(&server, None).unwrap_err();

        assert_eq!(
            error.to_string(),
            format!(
                "XAA: token exchange failed: HTTP 400: {}\u{FFFD}",
                "x".repeat(199)
            )
        );
    }

    /// CC `xaa.ts:112-122`: a jwt-bearer response's own `token_type` and
    /// `refresh_token` are kept, and a string `expires_in` coerced.
    #[test]
    fn a_jwt_bearer_response_keeps_its_token_type_and_refresh_token() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        serve_xaa(&server, serde_json::json!({}));
        server.respond(
            "POST /as/token",
            200,
            r#"{"access_token":"at","token_type":"DPoP","refresh_token":"rt","expires_in":"60"}"#,
        );

        let result = cross_app_access(&server, None).unwrap();

        assert_eq!(result.token_type, "DPoP");
        assert_eq!(result.refresh_token.as_deref(), Some("rt"));
        assert_eq!(result.expires_in, Some(60.0));
    }

    /// CC `xaa.ts:455-462`, `:475-481`: an empty grant list is a list that
    /// leaves out jwt-bearer, and `client_secret_post` must be advertised
    /// exactly to be chosen.
    #[test]
    fn advertised_lists_are_taken_as_they_are() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        let base = server.base_url();
        serve_xaa(&server, serde_json::json!({"grant_types_supported": []}));
        assert_eq!(
            cross_app_access(&server, None).unwrap_err().to_string(),
            format!(
                "XAA: no authorization server supports jwt-bearer. Tried: {base}: does not advertise jwt-bearer grant (supported: )"
            )
        );

        serve_xaa(
            &server,
            serde_json::json!({"token_endpoint_auth_methods_supported": ["client_secret_post "]}),
        );
        cross_app_access(&server, None).unwrap();
        let requests = server.requests();
        let as_token = requests
            .iter()
            .rfind(|request| request.path == "/as/token")
            .unwrap();
        assert!(
            as_token
                .header("authorization")
                .is_some_and(|value| value.starts_with("Basic ")),
            "{as_token:?}"
        );
    }

    /// CC `xaa.ts:42-54`, `:137-146`: an aborted signal ends the first
    /// request before it goes out, and its `AbortError` is the PRM
    /// discovery's failure.
    #[test]
    fn an_aborted_signal_ends_the_discovery() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        serve_xaa(&server, serde_json::json!({}));
        let handle = crate::services::mcp::auth::McpOAuthAbortHandle::new();
        handle.abort();

        let error = cross_app_access(&server, Some(&handle.signal())).unwrap_err();

        assert_eq!(
            error.to_string(),
            "XAA: PRM discovery failed: This operation was aborted"
        );
        assert!(server.requests().is_empty(), "{:#?}", server.requests());
    }

    /// CC `xaa.ts:29`, `:42-54`: a request is given 30 s — on a paused clock,
    /// which runs ahead whenever the flow waits, so the first request, the
    /// PRM discovery's, is the one that runs out — and the timeout's
    /// `TimeoutError` is that discovery's failure. (That each request gets a
    /// clock of its own is not observable here: the paused clock runs out
    /// the first.)
    #[test]
    fn a_request_past_thirty_seconds_times_out() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        serve_xaa(&server, serde_json::json!({}));

        let (error, waited) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(async {
                let started = tokio::time::Instant::now();
                let error = perform_cross_app_access(
                    &format!("{}/mcp", server.base_url()),
                    xaa_config(&server),
                    "docs",
                    None,
                )
                .await
                .unwrap_err();
                (error, started.elapsed())
            });

        assert_eq!(
            error.to_string(),
            "XAA: PRM discovery failed: The operation was aborted due to timeout"
        );
        assert!(waited >= std::time::Duration::from_secs(30), "{waited:?}");
    }
}
