//! Maps to: `@modelcontextprotocol/sdk` 1.27.1 `dist/esm/client/auth.js`, the
//! OAuth client: `auth()` and the discovery, registration, authorization and
//! token requests it is built from.
//!
//! Every request goes through a [`FetchLike`] — the SDK's `fetchFn`, which CC
//! passes as its own (`createAuthFetch` for a refresh, the transport's fetch
//! for a transport's 401) or leaves to the global `fetch`
//! ([`GlobalFetch`](super::super::shared::transport::GlobalFetch)).
//! Deviation (L2, user-authorized OAuth safety gate): each function that
//! sends checks the gate immediately before its request.

use super::super::shared::auth::{
    AuthorizationServerMetadata, OAuthClientInformation, OAuthClientInformationFull,
    OAuthClientMetadata, OAuthProtectedResourceMetadata, OAuthTokens, oauth_error_response,
};
use super::super::shared::auth_utils::{check_resource_allowed, resource_url_from_server_url};
use super::super::shared::transport::{FetchError, FetchLike, FetchRequest, FetchResponse};
use futures::future::BoxFuture;
use serde_json::Value;
use std::sync::Arc;

/// Maps to: `:7-11` `UnauthorizedError`.
#[derive(Debug)]
pub(crate) struct UnauthorizedError(pub(crate) String);

impl std::fmt::Display for UnauthorizedError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(if self.0.is_empty() {
            "Unauthorized"
        } else {
            &self.0
        })
    }
}

impl std::error::Error for UnauthorizedError {}

/// The error codes `OAUTH_ERRORS` gives a class (`server/auth/errors.js:161-179`);
/// any other is a `ServerError`.
const OAUTH_ERROR_CODES: [&str; 17] = [
    "invalid_request",
    "invalid_client",
    "invalid_grant",
    "unauthorized_client",
    "unsupported_grant_type",
    "invalid_scope",
    "access_denied",
    "server_error",
    "temporarily_unavailable",
    "unsupported_response_type",
    "unsupported_token_type",
    "invalid_token",
    "method_not_allowed",
    "too_many_requests",
    "invalid_client_metadata",
    "insufficient_scope",
    "invalid_target",
];

/// The SDK's `OAuthError` classes (`server/auth/errors.js`), each known by
/// its code; the message is the error's description.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OAuthError {
    pub(crate) code: String,
    pub(crate) message: String,
}

impl OAuthError {
    pub(crate) fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for OAuthError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for OAuthError {}

/// `error instanceof OAuthError` with the given class.
pub(crate) fn is_oauth_error(error: &anyhow::Error, code: &str) -> bool {
    error
        .downcast_ref::<OAuthError>()
        .is_some_and(|error| error.code == code)
}

/// Maps to: `:121-135` `parseErrorResponse`: an OAuth error body's class by
/// its code (an unknown code a `ServerError`), else a `ServerError` naming
/// the status and the raw body.
pub(crate) fn parse_error_response(status: u16, body: &str) -> OAuthError {
    match serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| oauth_error_response(&value))
    {
        Some((error, description)) => OAuthError::new(
            if OAUTH_ERROR_CODES.contains(&error.as_str()) {
                &error
            } else {
                "server_error"
            },
            description.unwrap_or_default(),
        ),
        None => OAuthError::new(
            "server_error",
            format!(
                "HTTP {status}: Invalid OAuth error response: not an OAuth error response. Raw body: {body}"
            ),
        ),
    }
}

/// Maps to: `:29-54` `selectClientAuthMethod` for a client
/// `clientInformation()` gives, which carries no registered method.
pub(crate) fn select_client_auth_method(
    client: &OAuthClientInformation,
    supported_methods: &[String],
) -> &'static str {
    let has_client_secret = client.client_secret.is_some();
    let supports = |method: &str| {
        supported_methods
            .iter()
            .any(|supported| supported == method)
    };
    // If server doesn't specify supported methods, use RFC 6749 defaults
    if supported_methods.is_empty() {
        return if has_client_secret {
            "client_secret_post"
        } else {
            "none"
        };
    }
    // Try methods in priority order (most secure first)
    if has_client_secret && supports("client_secret_basic") {
        return "client_secret_basic";
    }
    if has_client_secret && supports("client_secret_post") {
        return "client_secret_post";
    }
    if supports("none") {
        return "none";
    }
    // Fallback: use what we have
    if has_client_secret {
        "client_secret_post"
    } else {
        "none"
    }
}

/// Maps to: `:69-109` `applyClientAuthentication` and its three methods.
fn apply_client_authentication(
    method: &str,
    client: &OAuthClientInformation,
    headers: &mut Vec<(String, String)>,
    params: &mut Vec<(String, String)>,
) -> anyhow::Result<()> {
    let set = |params: &mut Vec<(String, String)>, key: &str, value: &str| {
        params.retain(|(existing, _)| existing != key);
        params.push((key.to_string(), value.to_string()));
    };
    match method {
        "client_secret_basic" => {
            let Some(client_secret) = client
                .client_secret
                .as_deref()
                .filter(|secret| !secret.is_empty())
            else {
                anyhow::bail!("client_secret_basic authentication requires a client_secret");
            };
            // `btoa` takes Latin-1 only.
            let credentials = format!("{}:{client_secret}", client.client_id);
            let latin1 = credentials
                .chars()
                .map(|character| u8::try_from(u32::from(character)).ok())
                .collect::<Option<Vec<u8>>>()
                .ok_or_else(|| anyhow::anyhow!("Invalid character"))?;
            use base64::Engine as _;
            headers.retain(|(name, _)| !name.eq_ignore_ascii_case("authorization"));
            headers.push((
                "Authorization".to_string(),
                format!(
                    "Basic {}",
                    base64::engine::general_purpose::STANDARD.encode(latin1)
                ),
            ));
        }
        "client_secret_post" => {
            set(params, "client_id", &client.client_id);
            if let Some(client_secret) = client
                .client_secret
                .as_deref()
                .filter(|secret| !secret.is_empty())
            {
                set(params, "client_secret", client_secret);
            }
        }
        "none" => set(params, "client_id", &client.client_id),
        other => anyhow::bail!("Unsupported client authentication method: {other}"),
    }
    Ok(())
}

/// The options `auth()` takes.
pub(crate) struct AuthOptions<'a> {
    pub(crate) server_url: url::Url,
    pub(crate) authorization_code: Option<String>,
    pub(crate) scope: Option<String>,
    pub(crate) resource_metadata_url: Option<url::Url>,
    pub(crate) fetch: &'a dyn FetchLike,
}

/// What `auth()` resolves to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AuthResult {
    Authorized,
    Redirect,
}

impl std::fmt::Display for AuthResult {
    /// The SDK's result strings, `'AUTHORIZED'` and `'REDIRECT'`.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Authorized => "AUTHORIZED",
            Self::Redirect => "REDIRECT",
        })
    }
}

/// The scopes `invalidateCredentials` is called with — by `auth()` and by
/// CC's `_doRefresh`. The type's other three (`client`, `verifier`,
/// `discovery`) have no caller in the SDK or in CC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InvalidationScope {
    All,
    Tokens,
}

/// Maps to: the SDK's `OAuthDiscoveryState`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct OAuthDiscoveryState {
    pub(crate) authorization_server_url: String,
    pub(crate) resource_metadata_url: Option<String>,
    pub(crate) resource_metadata: Option<OAuthProtectedResourceMetadata>,
    pub(crate) authorization_server_metadata: Option<AuthorizationServerMetadata>,
}

/// Maps to: the SDK's `OAuthClientProvider`, the methods CC's
/// `ClaudeAuthProvider` implements (it implements no `validateResourceURL`,
/// `addClientAuthentication` or `prepareTokenRequest`, so `auth()` takes
/// the defaults for those).
pub(crate) trait OAuthClientProvider: Send + Sync {
    fn redirect_url(&self) -> Option<String>;
    fn client_metadata(&self) -> OAuthClientMetadata;
    fn client_metadata_url(&self) -> Option<String>;
    fn state(&self) -> BoxFuture<'_, anyhow::Result<String>>;
    fn client_information(&self) -> BoxFuture<'_, anyhow::Result<Option<OAuthClientInformation>>>;
    fn save_client_information(
        &self,
        information: OAuthClientInformationFull,
    ) -> BoxFuture<'_, anyhow::Result<()>>;
    fn tokens(&self) -> BoxFuture<'_, anyhow::Result<Option<OAuthTokens>>>;
    fn save_tokens(&self, tokens: OAuthTokens) -> BoxFuture<'_, anyhow::Result<()>>;
    fn redirect_to_authorization(
        &self,
        authorization_url: url::Url,
    ) -> BoxFuture<'_, anyhow::Result<()>>;
    fn save_code_verifier(&self, code_verifier: String) -> BoxFuture<'_, anyhow::Result<()>>;
    fn code_verifier(&self) -> BoxFuture<'_, anyhow::Result<String>>;
    fn invalidate_credentials(&self, scope: InvalidationScope)
    -> BoxFuture<'_, anyhow::Result<()>>;
    fn save_discovery_state(&self, state: OAuthDiscoveryState)
    -> BoxFuture<'_, anyhow::Result<()>>;
    fn discovery_state(&self) -> BoxFuture<'_, anyhow::Result<Option<OAuthDiscoveryState>>>;
}

/// [`auth`] as a transport calls it on a 401 or a 403. Like a JS promise it
/// runs to its end whether or not the request that asked for it still waits:
/// rmcp drops the POST of a cancelled request, and any send of a closed
/// connection, and a refresh dropped before `saveTokens` would lose the
/// refresh token the server has just rotated.
pub(crate) async fn auth_to_its_end(
    provider: Arc<dyn OAuthClientProvider>,
    server_url: url::Url,
    scope: Option<String>,
    resource_metadata_url: Option<url::Url>,
    fetch: Arc<dyn FetchLike>,
) -> anyhow::Result<AuthResult> {
    let authorization = async move {
        auth(
            provider.as_ref(),
            AuthOptions {
                server_url,
                authorization_code: None,
                scope,
                resource_metadata_url,
                fetch: fetch.as_ref(),
            },
        )
        .await
    };
    match crate::utils::process_runtime::runtime_handle_for_detached_work() {
        Some(runtime) => {
            let stores = crate::utils::process_runtime::AsyncContextSnapshot::capture();
            runtime.spawn(stores.scope(authorization)).await?
        }
        None => authorization.await,
    }
}

/// Maps to: `:142-159` `auth`: the flow, once more after clearing all
/// credentials on an `invalid_client` or `unauthorized_client`, or the
/// tokens on an `invalid_grant`.
pub(crate) async fn auth(
    provider: &dyn OAuthClientProvider,
    options: AuthOptions<'_>,
) -> anyhow::Result<AuthResult> {
    match auth_internal(provider, &options).await {
        Ok(result) => Ok(result),
        Err(error)
            if is_oauth_error(&error, "invalid_client")
                || is_oauth_error(&error, "unauthorized_client") =>
        {
            provider
                .invalidate_credentials(InvalidationScope::All)
                .await?;
            auth_internal(provider, &options).await
        }
        Err(error) if is_oauth_error(&error, "invalid_grant") => {
            provider
                .invalidate_credentials(InvalidationScope::Tokens)
                .await?;
            auth_internal(provider, &options).await
        }
        Err(error) => Err(error),
    }
}

/// Maps to: `:160-301` `authInternal`.
async fn auth_internal(
    provider: &dyn OAuthClientProvider,
    options: &AuthOptions<'_>,
) -> anyhow::Result<AuthResult> {
    let fetch = options.fetch;
    // Check if the provider has cached discovery state to skip discovery
    let cached_state = provider.discovery_state().await?;
    // If resourceMetadataUrl is not provided, try to load it from cached state
    let effective_resource_metadata_url = match &options.resource_metadata_url {
        Some(url) => Some(url.clone()),
        None => match cached_state
            .as_ref()
            .and_then(|state| state.resource_metadata_url.as_deref())
            .filter(|url| !url.is_empty())
        {
            Some(url) => Some(url::Url::parse(url)?),
            None => None,
        },
    };
    let (authorization_server_url, metadata, resource_metadata) = match cached_state
        .as_ref()
        .filter(|state| !state.authorization_server_url.is_empty())
    {
        Some(cached) => {
            // Restore discovery state from cache
            let authorization_server_url = cached.authorization_server_url.clone();
            let mut resource_metadata = cached.resource_metadata.clone();
            let metadata = match cached.authorization_server_metadata.clone() {
                Some(metadata) => Some(metadata),
                None => {
                    discover_authorization_server_metadata(&authorization_server_url, fetch).await?
                }
            };
            // If resource metadata wasn't cached, try to fetch it for selectResourceURL
            if resource_metadata.is_none() {
                match discover_oauth_protected_resource_metadata(
                    &options.server_url,
                    effective_resource_metadata_url.as_ref(),
                    fetch,
                )
                .await
                {
                    Ok(discovered) => resource_metadata = Some(discovered),
                    // Deviation (L2): the credential refusals are not
                    // caught with the rest.
                    Err(error) if crate::utils::auth::is_credential_store_refusal(&error) => {
                        return Err(error);
                    }
                    // RFC 9728 not available — selectResourceURL will handle undefined
                    Err(_) => {}
                }
            }
            // Re-save if we enriched the cached state with missing metadata
            if metadata != cached.authorization_server_metadata
                || resource_metadata != cached.resource_metadata
            {
                provider
                    .save_discovery_state(OAuthDiscoveryState {
                        authorization_server_url: authorization_server_url.clone(),
                        resource_metadata_url: effective_resource_metadata_url
                            .as_ref()
                            .map(ToString::to_string),
                        resource_metadata: resource_metadata.clone(),
                        authorization_server_metadata: metadata.clone(),
                    })
                    .await?;
            }
            (authorization_server_url, metadata, resource_metadata)
        }
        None => {
            // Full discovery via RFC 9728
            let server_info = discover_oauth_server_info(
                &options.server_url,
                effective_resource_metadata_url.as_ref(),
                fetch,
            )
            .await?;
            // Persist discovery state for future use
            provider
                .save_discovery_state(OAuthDiscoveryState {
                    authorization_server_url: server_info.authorization_server_url.clone(),
                    resource_metadata_url: effective_resource_metadata_url
                        .as_ref()
                        .map(ToString::to_string),
                    resource_metadata: server_info.resource_metadata.clone(),
                    authorization_server_metadata: server_info
                        .authorization_server_metadata
                        .clone(),
                })
                .await?;
            (
                server_info.authorization_server_url,
                server_info.authorization_server_metadata,
                server_info.resource_metadata,
            )
        }
    };
    let resource = select_resource_url(&options.server_url, resource_metadata.as_ref())?;

    // Handle client registration if needed
    let client_information = match provider.client_information().await? {
        Some(client) => client,
        None => {
            if options.authorization_code.is_some() {
                anyhow::bail!(
                    "Existing OAuth client information is required when exchanging an authorization code"
                );
            }
            let supports_url_based_client_id = metadata
                .as_ref()
                .and_then(|metadata| metadata.client_id_metadata_document_supported)
                == Some(true);
            let client_metadata_url = provider.client_metadata_url();
            if let Some(url) = client_metadata_url.as_deref()
                && !is_https_url(Some(url))
            {
                return Err(OAuthError::new(
                    "invalid_client_metadata",
                    format!(
                        "clientMetadataUrl must be a valid HTTPS URL with a non-root pathname, got: {url}"
                    ),
                )
                .into());
            }
            match client_metadata_url.filter(|_| supports_url_based_client_id) {
                Some(client_id) => {
                    // SEP-991: URL-based Client IDs
                    let client = OAuthClientInformation {
                        client_id: client_id.clone(),
                        client_secret: None,
                    };
                    provider
                        .save_client_information(OAuthClientInformationFull {
                            raw: serde_json::json!({ "client_id": client_id }),
                            client: client.clone(),
                        })
                        .await?;
                    client
                }
                None => {
                    // Fallback to dynamic registration
                    let full_information = register_client(
                        &authorization_server_url,
                        metadata.as_ref(),
                        &provider.client_metadata(),
                        fetch,
                    )
                    .await?;
                    let client = full_information.client.clone();
                    provider.save_client_information(full_information).await?;
                    client
                }
            }
        }
    };

    // Non-interactive flows (e.g., client_credentials, jwt-bearer) don't need a redirect URL
    let non_interactive_flow = provider.redirect_url().is_none();
    // Exchange authorization code for tokens, or fetch tokens directly for non-interactive flows
    if options.authorization_code.is_some() || non_interactive_flow {
        let tokens = fetch_token(
            provider,
            &authorization_server_url,
            metadata.as_ref(),
            resource.as_ref(),
            options.authorization_code.as_deref(),
            fetch,
        )
        .await?;
        provider.save_tokens(tokens).await?;
        return Ok(AuthResult::Authorized);
    }

    let tokens = provider.tokens().await?;
    // Handle token refresh or new authorization
    if let Some(refresh_token) = tokens
        .as_ref()
        .and_then(|tokens| tokens.refresh_token.as_deref())
        .filter(|token| !token.is_empty())
    {
        match refresh_authorization(
            &authorization_server_url,
            metadata.as_ref(),
            &client_information,
            refresh_token,
            resource.as_ref(),
            fetch,
        )
        .await
        {
            Ok(new_tokens) => {
                provider.save_tokens(new_tokens).await?;
                return Ok(AuthResult::Authorized);
            }
            // If this is a ServerError, or an unknown type, log it out and
            // try to continue. Otherwise, escalate so we can fix things and
            // retry.
            Err(error)
                if error
                    .downcast_ref::<OAuthError>()
                    .is_none_or(|error| error.code == "server_error")
                    && !crate::utils::auth::is_credential_store_refusal(&error) => {}
            Err(error) => return Err(error),
        }
    }

    let state = provider.state().await?;
    // Start new authorization flow; `||` asks the provider's client metadata
    // only when neither of the first two gives a scope.
    let scope = options
        .scope
        .clone()
        .filter(|scope| !scope.is_empty())
        .or_else(|| {
            resource_metadata
                .as_ref()
                .and_then(|metadata| metadata.scopes_supported.as_ref())
                .map(|scopes| scopes.join(" "))
                .filter(|scope| !scope.is_empty())
        })
        .or_else(|| {
            provider
                .client_metadata()
                .scope
                .filter(|scope| !scope.is_empty())
        });
    let (authorization_url, code_verifier) = start_authorization(
        &authorization_server_url,
        metadata.as_ref(),
        &client_information,
        &provider.redirect_url().unwrap_or_default(),
        scope.as_deref(),
        Some(&state)
            .filter(|state| !state.is_empty())
            .map(String::as_str),
        resource.as_ref(),
    )?;
    provider.save_code_verifier(code_verifier).await?;
    provider
        .redirect_to_authorization(authorization_url)
        .await?;
    Ok(AuthResult::Redirect)
}

/// Maps to: `:306-316` `isHttpsUrl`: an HTTPS URL with a path.
pub(crate) fn is_https_url(value: Option<&str>) -> bool {
    value
        .and_then(|value| url::Url::parse(value).ok())
        .is_some_and(|url| url.scheme() == "https" && url.path() != "/")
}

/// Maps to: `:317-333` `selectResourceURL` without a provider's
/// `validateResourceURL`: a resource only with protected resource metadata,
/// which must allow the server's own.
pub(crate) fn select_resource_url(
    server_url: &url::Url,
    resource_metadata: Option<&OAuthProtectedResourceMetadata>,
) -> anyhow::Result<Option<url::Url>> {
    let default_resource = resource_url_from_server_url(server_url);
    // Only include resource parameter when Protected Resource Metadata is present
    let Some(resource_metadata) = resource_metadata else {
        return Ok(None);
    };
    let configured = url::Url::parse(&resource_metadata.resource)?;
    // Validate that the metadata's resource is compatible with our request
    if !check_resource_allowed(&default_resource, &configured) {
        anyhow::bail!(
            "Protected resource {} does not match expected {} (or origin)",
            resource_metadata.resource,
            default_resource
        );
    }
    // Prefer the resource from metadata since it's what the server is telling us to request
    Ok(Some(configured))
}

/// What `extractWWWAuthenticateParams` finds.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct WwwAuthenticateParams {
    pub(crate) resource_metadata_url: Option<url::Url>,
    pub(crate) scope: Option<String>,
    pub(crate) error: Option<String>,
}

/// Maps to: `:337-363` `extractWWWAuthenticateParams`, of a `Bearer`
/// challenge only.
pub(crate) fn extract_www_authenticate_params(header: Option<&str>) -> WwwAuthenticateParams {
    let Some(header) = header else {
        return WwwAuthenticateParams::default();
    };
    // `authenticateHeader.split(' ')`'s first two parts.
    let mut parts = header.split(' ');
    let scheme_type = parts.next().unwrap_or_default();
    let scheme = parts.next().unwrap_or_default();
    if !scheme_type.eq_ignore_ascii_case("bearer") || scheme.is_empty() {
        return WwwAuthenticateParams::default();
    }
    WwwAuthenticateParams {
        resource_metadata_url: extract_field_from_www_auth(header, "resource_metadata")
            .and_then(|value| url::Url::parse(&value).ok()),
        scope: extract_field_from_www_auth(header, "scope"),
        error: extract_field_from_www_auth(header, "error"),
    }
}

/// Maps to: `:371-383` `extractFieldFromWwwAuth`:
/// `/${fieldName}=(?:"([^"]+)"|([^\s,]+))/`, the first match anywhere.
pub(crate) fn extract_field_from_www_auth(header: &str, field_name: &str) -> Option<String> {
    let needle = format!("{field_name}=");
    let mut search_from = 0;
    while let Some(found) = header[search_from..].find(&needle) {
        let start = search_from + found + needle.len();
        let rest = &header[start..];
        if let Some(quoted) = rest.strip_prefix('"')
            && let Some(end) = quoted.find('"').filter(|end| *end > 0)
        {
            return Some(quoted[..end].to_string());
        }
        // The unquoted alternative, which a quote that does not close takes.
        let end = rest
            .find(|character: char| character.is_whitespace() || character == ',')
            .unwrap_or(rest.len());
        if end > 0 {
            return Some(rest[..end].to_string());
        }
        search_from = search_from + found + 1;
    }
    None
}

/// Maps to: `:415-429` `discoverOAuthProtectedResourceMetadata` (RFC 9728).
pub(crate) async fn discover_oauth_protected_resource_metadata(
    server_url: &url::Url,
    resource_metadata_url: Option<&url::Url>,
    fetch: &dyn FetchLike,
) -> anyhow::Result<OAuthProtectedResourceMetadata> {
    let response = discover_metadata_with_fallback(
        server_url,
        "oauth-protected-resource",
        fetch,
        resource_metadata_url,
    )
    .await?;
    let Some(response) = response.filter(|response| response.status != 404) else {
        anyhow::bail!("Resource server does not implement OAuth 2.0 Protected Resource Metadata.");
    };
    if !response.ok() {
        anyhow::bail!(
            "HTTP {} trying to load well-known OAuth protected resource metadata.",
            response.status
        );
    }
    let body = response.text().await.map_err(FetchError::into_error)?;
    OAuthProtectedResourceMetadata::parse(&serde_json::from_str(&body)?).map_err(anyhow::Error::msg)
}

/// Maps to: `:433-450` `fetchWithCorsRetry`: a request that cannot go out is
/// tried once more without its headers, then given up (`None`).
async fn fetch_with_cors_retry(
    url: &url::Url,
    headers: Option<Vec<(String, String)>>,
    fetch: &dyn FetchLike,
) -> anyhow::Result<Option<FetchResponse>> {
    let retry_without_headers = headers.is_some();
    let request = FetchRequest {
        method: reqwest::Method::GET,
        url: url.clone(),
        headers: headers.unwrap_or_default(),
        body: None,
    };
    if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
        return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
    }
    match fetch.fetch(request).await {
        Ok(response) => Ok(Some(response)),
        // CORS errors come back as TypeError, retry without headers
        Err(FetchError::TypeError(_)) if retry_without_headers => {
            Box::pin(fetch_with_cors_retry(url, None, fetch)).await
        }
        // We're getting CORS errors on retry too, return undefined
        Err(FetchError::TypeError(_)) => Ok(None),
        Err(FetchError::Other(error)) => Err(error),
    }
}

/// Maps to: `:454-460` `buildWellKnownPath` without `prependPathname`.
fn build_well_known_path(well_known_prefix: &str, pathname: &str) -> String {
    // Strip trailing slash from pathname to avoid double slashes
    let pathname = pathname.strip_suffix('/').unwrap_or(pathname);
    format!("/.well-known/{well_known_prefix}{pathname}")
}

/// Maps to: `:464-469` `tryMetadataDiscovery`.
async fn try_metadata_discovery(
    url: &url::Url,
    fetch: &dyn FetchLike,
) -> anyhow::Result<Option<FetchResponse>> {
    let headers = vec![(
        "MCP-Protocol-Version".to_string(),
        super::super::types::LATEST_PROTOCOL_VERSION.to_string(),
    )];
    fetch_with_cors_retry(url, Some(headers), fetch).await
}

/// Maps to: `:473-475` `shouldAttemptFallback`.
fn should_attempt_fallback(response: Option<&FetchResponse>, pathname: &str) -> bool {
    response.is_none_or(|response| (400..500).contains(&response.status) && pathname != "/")
}

/// Maps to: `:479-499` `discoverMetadataWithFallback`: the given metadata
/// URL, else the path-aware well-known URL (the server's query kept), then
/// on a 4xx below the root the root's.
async fn discover_metadata_with_fallback(
    server_url: &url::Url,
    well_known_type: &str,
    fetch: &dyn FetchLike,
    metadata_url: Option<&url::Url>,
) -> anyhow::Result<Option<FetchResponse>> {
    let issuer = server_url;
    let url = match metadata_url {
        Some(url) => url.clone(),
        None => {
            // Try path-aware discovery first
            let mut url = issuer.join(&build_well_known_path(well_known_type, issuer.path()))?;
            // `url.search = issuer.search`: an empty search is no `?`.
            url.set_query(issuer.query().filter(|query| !query.is_empty()));
            url
        }
    };
    let mut response = try_metadata_discovery(&url, fetch).await?;
    // If path-aware discovery fails with 404 and we're not already at root,
    // try fallback to root discovery
    if metadata_url.is_none() && should_attempt_fallback(response.as_ref(), issuer.path()) {
        let root_url = issuer.join(&format!("/.well-known/{well_known_type}"))?;
        response = try_metadata_discovery(&root_url, fetch).await?;
    }
    Ok(response)
}

/// Maps to: `:539-579` `buildDiscoveryUrls`: for a root URL the OAuth then
/// the OIDC well-known URL; for one with a path, the OAuth one with the path
/// appended, then OIDC both ways.
pub(crate) fn build_discovery_urls(
    authorization_server_url: &str,
) -> anyhow::Result<Vec<(url::Url, &'static str)>> {
    let url = url::Url::parse(authorization_server_url)?;
    // `new URL(path, url.origin)`: no userinfo, query or fragment.
    let origin = url::Url::parse(&url.origin().ascii_serialization())?;
    if url.path() == "/" {
        return Ok(vec![
            (
                origin.join("/.well-known/oauth-authorization-server")?,
                "oauth",
            ),
            (origin.join("/.well-known/openid-configuration")?, "oidc"),
        ]);
    }
    // Strip trailing slash from pathname to avoid double slashes
    let pathname = url.path().strip_suffix('/').unwrap_or(url.path());
    Ok(vec![
        (
            origin.join(&format!(
                "/.well-known/oauth-authorization-server{pathname}"
            ))?,
            "oauth",
        ),
        (
            origin.join(&format!("/.well-known/openid-configuration{pathname}"))?,
            "oidc",
        ),
        (
            origin.join(&format!("{pathname}/.well-known/openid-configuration"))?,
            "oidc",
        ),
    ])
}

/// Maps to: `:596-630` `discoverAuthorizationServerMetadata`: each discovery
/// URL in turn — one that cannot be fetched skipped, a 4xx moving on,
/// another failing status throwing — until one gives the metadata; `None`
/// when none does.
pub(crate) async fn discover_authorization_server_metadata(
    authorization_server_url: &str,
    fetch: &dyn FetchLike,
) -> anyhow::Result<Option<AuthorizationServerMetadata>> {
    let headers = vec![
        (
            "MCP-Protocol-Version".to_string(),
            super::super::types::LATEST_PROTOCOL_VERSION.to_string(),
        ),
        ("Accept".to_string(), "application/json".to_string()),
    ];
    for (endpoint_url, kind) in build_discovery_urls(authorization_server_url)? {
        let Some(response) =
            fetch_with_cors_retry(&endpoint_url, Some(headers.clone()), fetch).await?
        else {
            // CORS error occurred - don't throw as the endpoint may not allow
            // CORS, continue trying other possible endpoints
            continue;
        };
        if !response.ok() {
            // Continue looking for any 4xx response code.
            if (400..500).contains(&response.status) {
                continue;
            }
            anyhow::bail!(
                "HTTP {} trying to load {} metadata from {endpoint_url}",
                response.status,
                if kind == "oauth" {
                    "OAuth"
                } else {
                    "OpenID provider"
                }
            );
        }
        let body = response.text().await.map_err(FetchError::into_error)?;
        let value: Value = serde_json::from_str(&body)?;
        let metadata = if kind == "oauth" {
            AuthorizationServerMetadata::parse_oauth(&value)
        } else {
            AuthorizationServerMetadata::parse_openid(&value)
        };
        return metadata.map(Some).map_err(anyhow::Error::msg);
    }
    Ok(None)
}

/// What `discoverOAuthServerInfo` finds.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OAuthServerInfo {
    pub(crate) authorization_server_url: String,
    pub(crate) authorization_server_metadata: Option<AuthorizationServerMetadata>,
    pub(crate) resource_metadata: Option<OAuthProtectedResourceMetadata>,
}

/// Maps to: `:651-674` `discoverOAuthServerInfo`: the authorization server
/// the protected resource metadata names, else (RFC 9728 not supported) the
/// MCP server's root, and its metadata.
pub(crate) async fn discover_oauth_server_info(
    server_url: &url::Url,
    resource_metadata_url: Option<&url::Url>,
    fetch: &dyn FetchLike,
) -> anyhow::Result<OAuthServerInfo> {
    let resource_metadata =
        match discover_oauth_protected_resource_metadata(server_url, resource_metadata_url, fetch)
            .await
        {
            Ok(metadata) => Some(metadata),
            Err(error) if crate::utils::auth::is_credential_store_refusal(&error) => {
                return Err(error);
            }
            // RFC 9728 not supported -- fall back to treating the server URL
            // as the authorization server
            Err(_) => None,
        };
    let authorization_server_url = resource_metadata
        .as_ref()
        .and_then(|metadata| metadata.authorization_servers.as_ref())
        .and_then(|servers| servers.first().cloned())
        // Fall back to the legacy MCP spec behavior: MCP server base URL acts
        // as the authorization server
        .unwrap_or_else(|| server_url.join("/").map(String::from).unwrap_or_default());
    let authorization_server_metadata =
        discover_authorization_server_metadata(&authorization_server_url, fetch).await?;
    Ok(OAuthServerInfo {
        authorization_server_url,
        authorization_server_metadata,
        resource_metadata,
    })
}

/// Maps to: `pkce-challenge` 5's `pkceChallenge()` (43 characters, the
/// default length): each random byte modulo the 66-character mask, the
/// challenge the verifier's SHA-256 in unpadded base64url.
pub(crate) fn pkce_challenge() -> (String, String) {
    const MASK: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._~";
    let mut bytes = [0_u8; 43];
    getrandom::fill(&mut bytes).expect("the OS random generator");
    let verifier = bytes
        .iter()
        .map(|byte| char::from(MASK[usize::from(*byte) % MASK.len()]))
        .collect::<String>();
    (verifier.clone(), pkce_code_challenge(&verifier))
}

/// Maps to: `pkce-challenge`'s `generateChallenge`.
pub(crate) fn pkce_code_challenge(code_verifier: &str) -> String {
    use base64::Engine as _;
    use sha2::Digest as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(code_verifier))
}

/// `URLSearchParams.set`: the key's first pair takes the value in place and
/// the others go, else the pair is appended — `searchParams` re-serializing
/// the whole query.
pub(crate) fn search_params_set(url: &mut url::Url, key: &str, value: &str) {
    let mut found = false;
    let mut pairs = Vec::new();
    for (existing, existing_value) in url.query_pairs().into_owned() {
        if existing != key {
            pairs.push((existing, existing_value));
        } else if !found {
            found = true;
            pairs.push((existing, value.to_string()));
        }
    }
    if !found {
        pairs.push((key.to_string(), value.to_string()));
    }
    url.query_pairs_mut().clear().extend_pairs(pairs);
}

/// Maps to: `:678-718` `startAuthorization`: the authorization URL with a
/// PKCE S256 challenge, and the verifier.
pub(crate) fn start_authorization(
    authorization_server_url: &str,
    metadata: Option<&AuthorizationServerMetadata>,
    client: &OAuthClientInformation,
    redirect_url: &str,
    scope: Option<&str>,
    state: Option<&str>,
    resource: Option<&url::Url>,
) -> anyhow::Result<(url::Url, String)> {
    let mut authorization_url = match metadata {
        Some(metadata) => {
            let url = url::Url::parse(&metadata.authorization_endpoint)?;
            if !metadata
                .response_types_supported
                .iter()
                .any(|response_type| response_type == "code")
            {
                anyhow::bail!("Incompatible auth server: does not support response type code");
            }
            if metadata
                .code_challenge_methods_supported
                .as_ref()
                .is_some_and(|methods| !methods.iter().any(|method| method == "S256"))
            {
                anyhow::bail!(
                    "Incompatible auth server: does not support code challenge method S256"
                );
            }
            url
        }
        None => url::Url::parse(authorization_server_url)?.join("/authorize")?,
    };
    // Generate PKCE challenge
    let (code_verifier, code_challenge) = pkce_challenge();
    search_params_set(&mut authorization_url, "response_type", "code");
    search_params_set(&mut authorization_url, "client_id", &client.client_id);
    search_params_set(&mut authorization_url, "code_challenge", &code_challenge);
    search_params_set(&mut authorization_url, "code_challenge_method", "S256");
    search_params_set(&mut authorization_url, "redirect_uri", redirect_url);
    if let Some(state) = state {
        search_params_set(&mut authorization_url, "state", state);
    }
    if let Some(scope) = scope.filter(|scope| !scope.is_empty()) {
        search_params_set(&mut authorization_url, "scope", scope);
        if scope.contains("offline_access") {
            // the OIDC-only "offline_access" scope needs the consent prompt
            authorization_url
                .query_pairs_mut()
                .append_pair("prompt", "consent");
        }
    }
    if let Some(resource) = resource {
        search_params_set(&mut authorization_url, "resource", resource.as_str());
    }
    Ok((authorization_url, code_verifier))
}

/// Maps to: `:730-737` `prepareAuthorizationCodeRequest`.
pub(crate) fn prepare_authorization_code_request(
    authorization_code: &str,
    code_verifier: &str,
    redirect_uri: &str,
) -> Vec<(String, String)> {
    vec![
        ("grant_type".to_string(), "authorization_code".to_string()),
        ("code".to_string(), authorization_code.to_string()),
        ("code_verifier".to_string(), code_verifier.to_string()),
        ("redirect_uri".to_string(), redirect_uri.to_string()),
    ]
}

/// Maps to: `:742-768` `executeTokenRequest`: the grant's parameters, the
/// resource and the client's authentication POSTed to the token endpoint
/// (`{AS}/token` without metadata); a failing status is
/// `parseErrorResponse`'s error, a success parsed as tokens.
async fn execute_token_request(
    authorization_server_url: &str,
    metadata: Option<&AuthorizationServerMetadata>,
    mut token_request_params: Vec<(String, String)>,
    client: Option<&OAuthClientInformation>,
    resource: Option<&url::Url>,
    fetch: &dyn FetchLike,
) -> anyhow::Result<OAuthTokens> {
    let token_url = match metadata {
        Some(metadata) => url::Url::parse(&metadata.token_endpoint)?,
        None => url::Url::parse(authorization_server_url)?.join("/token")?,
    };
    let mut headers = vec![
        (
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ),
        ("Accept".to_string(), "application/json".to_string()),
    ];
    if let Some(resource) = resource {
        token_request_params.retain(|(key, _)| key != "resource");
        token_request_params.push(("resource".to_string(), resource.as_str().to_string()));
    }
    if let Some(client) = client {
        let supported_methods = metadata
            .and_then(|metadata| metadata.token_endpoint_auth_methods_supported.clone())
            .unwrap_or_default();
        let method = select_client_auth_method(client, &supported_methods);
        apply_client_authentication(method, client, &mut headers, &mut token_request_params)?;
    }
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(
            token_request_params
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str())),
        )
        .finish();
    let request = FetchRequest {
        method: reqwest::Method::POST,
        url: token_url,
        headers,
        body: Some(body),
    };
    if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
        return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
    }
    let response = fetch.fetch(request).await.map_err(FetchError::into_error)?;
    let (status, ok) = (response.status, response.ok());
    let body = response.text().await.map_err(FetchError::into_error)?;
    if !ok {
        return Err(parse_error_response(status, &body).into());
    }
    let value: Value = serde_json::from_str(&body)?;
    OAuthTokens::parse(&value).map_err(|reason| anyhow::anyhow!("{reason}"))
}

/// Maps to: `:781-791` `exchangeAuthorization`: the authorization code grant
/// with the given client, verifier and redirect URI.
pub(crate) async fn exchange_authorization(
    authorization_server_url: &str,
    metadata: Option<&AuthorizationServerMetadata>,
    client: &OAuthClientInformation,
    authorization_code: &str,
    code_verifier: &str,
    redirect_uri: &str,
    resource: Option<&url::Url>,
    fetch: &dyn FetchLike,
) -> anyhow::Result<OAuthTokens> {
    let token_request_params =
        prepare_authorization_code_request(authorization_code, code_verifier, redirect_uri);
    execute_token_request(
        authorization_server_url,
        metadata,
        token_request_params,
        Some(client),
        resource,
        fetch,
    )
    .await
}

/// Maps to: `:804-819` `refreshAuthorization`: the refresh grant, the tokens
/// keeping the refresh token sent when the server returns none.
pub(crate) async fn refresh_authorization(
    authorization_server_url: &str,
    metadata: Option<&AuthorizationServerMetadata>,
    client: &OAuthClientInformation,
    refresh_token: &str,
    resource: Option<&url::Url>,
    fetch: &dyn FetchLike,
) -> anyhow::Result<OAuthTokens> {
    // Deviation (user-authorized): refreshing rotates the refresh token on
    // the server, so with Claude Code's stores read-only it would spend
    // Claude Code's token without being able to save the new one.
    crate::constants::oauth::refuse_write_to_claude_code_credential_stores(
        crate::constants::oauth::USE_CLAUDE_CODE_CREDENTIAL_STORES,
    )?;
    let mut tokens = execute_token_request(
        authorization_server_url,
        metadata,
        vec![
            ("grant_type".to_string(), "refresh_token".to_string()),
            ("refresh_token".to_string(), refresh_token.to_string()),
        ],
        Some(client),
        resource,
        fetch,
    )
    .await?;
    // Preserve original refresh token if server didn't return a new one
    tokens
        .refresh_token
        .get_or_insert_with(|| refresh_token.to_string());
    Ok(tokens)
}

/// Maps to: `:846-873` `fetchToken` without a provider's
/// `prepareTokenRequest`: the authorization code grant.
pub(crate) async fn fetch_token(
    provider: &dyn OAuthClientProvider,
    authorization_server_url: &str,
    metadata: Option<&AuthorizationServerMetadata>,
    resource: Option<&url::Url>,
    authorization_code: Option<&str>,
    fetch: &dyn FetchLike,
) -> anyhow::Result<OAuthTokens> {
    let Some(authorization_code) = authorization_code else {
        anyhow::bail!("Either provider.prepareTokenRequest() or authorizationCode is required");
    };
    let Some(redirect_url) = provider.redirect_url() else {
        anyhow::bail!("redirectUrl is required for authorization_code flow");
    };
    let code_verifier = provider.code_verifier().await?;
    let token_request_params =
        prepare_authorization_code_request(authorization_code, &code_verifier, &redirect_url);
    let client = provider.client_information().await?;
    execute_token_request(
        authorization_server_url,
        metadata,
        token_request_params,
        client.as_ref(),
        resource,
        fetch,
    )
    .await
}

/// Maps to: `:877-899` `registerClient` (RFC 7591): the client metadata
/// POSTed to the registration endpoint (`{AS}/register` without metadata).
pub(crate) async fn register_client(
    authorization_server_url: &str,
    metadata: Option<&AuthorizationServerMetadata>,
    client_metadata: &OAuthClientMetadata,
    fetch: &dyn FetchLike,
) -> anyhow::Result<OAuthClientInformationFull> {
    let registration_url = match metadata {
        Some(metadata) => match &metadata.registration_endpoint {
            Some(endpoint) => url::Url::parse(endpoint)?,
            None => anyhow::bail!(
                "Incompatible auth server: does not support dynamic client registration"
            ),
        },
        None => url::Url::parse(authorization_server_url)?.join("/register")?,
    };
    let request = FetchRequest {
        method: reqwest::Method::POST,
        url: registration_url,
        headers: vec![("Content-Type".to_string(), "application/json".to_string())],
        body: Some(client_metadata.to_json().to_string()),
    };
    if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
        return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
    }
    let response = fetch.fetch(request).await.map_err(FetchError::into_error)?;
    let (status, ok) = (response.status, response.ok());
    let body = response.text().await.map_err(FetchError::into_error)?;
    if !ok {
        return Err(parse_error_response(status, &body).into());
    }
    OAuthClientInformationFull::parse(&serde_json::from_str(&body)?).map_err(anyhow::Error::msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn www_authenticate_fields_match_quoted_or_bare_bearer_values() {
        let params = extract_www_authenticate_params(Some(
            r#"Bearer error="insufficient_scope", scope="read write", resource_metadata="https://mcp.example/.well-known/oauth-protected-resource""#,
        ));
        assert_eq!(params.error.as_deref(), Some("insufficient_scope"));
        assert_eq!(params.scope.as_deref(), Some("read write"));
        assert_eq!(
            params.resource_metadata_url.map(String::from).as_deref(),
            Some("https://mcp.example/.well-known/oauth-protected-resource")
        );
        assert_eq!(
            extract_www_authenticate_params(Some("Bearer scope=read,error=x"))
                .scope
                .as_deref(),
            Some("read")
        );
        // A quote that does not close, or closes on nothing, is the bare value.
        assert_eq!(
            extract_field_from_www_auth(r#"Bearer scope="", x"#, "scope").as_deref(),
            Some(r#""""#)
        );
        assert_eq!(
            extract_field_from_www_auth(r#"Bearer scope="read write"#, "scope").as_deref(),
            Some(r#""read"#)
        );
        assert_eq!(
            extract_www_authenticate_params(Some(r#"Basic realm="x""#)),
            WwwAuthenticateParams::default()
        );
        assert_eq!(
            extract_www_authenticate_params(Some("Bearer")),
            WwwAuthenticateParams::default()
        );
    }

    #[test]
    fn pkce_challenges_are_43_mask_characters_and_their_s256() {
        let (verifier, challenge) = pkce_challenge();
        assert_eq!(verifier.len(), 43);
        assert!(
            verifier
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte))
        );
        assert_eq!(challenge, pkce_code_challenge(&verifier));
        // RFC 7636 appendix B.
        assert_eq!(
            pkce_code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn https_urls_need_a_path() {
        assert!(is_https_url(Some("https://a.example/client.json")));
        assert!(!is_https_url(Some("https://a.example/")));
        assert!(!is_https_url(Some("http://a.example/client.json")));
        assert!(!is_https_url(None));
    }

    #[test]
    fn the_authorization_url_carries_the_pkce_challenge_and_consent_for_offline_access() {
        let metadata = AuthorizationServerMetadata::parse_oauth(&serde_json::json!({
            "issuer": "https://as.example",
            "authorization_endpoint": "https://as.example/authorize?tenant=a",
            "token_endpoint": "https://as.example/token",
            "response_types_supported": ["code"],
        }))
        .unwrap();
        let client = OAuthClientInformation {
            client_id: "client".to_string(),
            client_secret: None,
        };
        let (url, verifier) = start_authorization(
            "https://as.example",
            Some(&metadata),
            &client,
            "http://localhost:1234/callback",
            Some("read offline_access"),
            Some("the-state"),
            Some(&url::Url::parse("https://mcp.example/mcp").unwrap()),
        )
        .unwrap();
        let pairs = url.query_pairs().into_owned().collect::<Vec<_>>();
        let keys = pairs
            .iter()
            .map(|(key, _)| key.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            keys,
            [
                "tenant",
                "response_type",
                "client_id",
                "code_challenge",
                "code_challenge_method",
                "redirect_uri",
                "state",
                "scope",
                "prompt",
                "resource"
            ]
        );
        let value = |key: &str| {
            pairs
                .iter()
                .find(|(existing, _)| existing == key)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(
            value("code_challenge"),
            Some(pkce_code_challenge(&verifier))
        );
        assert_eq!(value("prompt").as_deref(), Some("consent"));
        let mut without_code = metadata;
        without_code.response_types_supported = vec!["token".to_string()];
        assert!(
            start_authorization(
                "https://as.example",
                Some(&without_code),
                &client,
                "http://localhost/cb",
                None,
                None,
                None
            )
            .is_err()
        );
    }

    #[test]
    fn a_resource_is_selected_only_from_matching_protected_resource_metadata() {
        let server = url::Url::parse("https://mcp.example/mcp#x").unwrap();
        assert_eq!(select_resource_url(&server, None).unwrap(), None);
        let metadata = OAuthProtectedResourceMetadata::parse(&serde_json::json!({
            "resource": "https://mcp.example/",
        }))
        .unwrap();
        assert_eq!(
            select_resource_url(&server, Some(&metadata))
                .unwrap()
                .map(String::from)
                .as_deref(),
            Some("https://mcp.example/")
        );
        let other = OAuthProtectedResourceMetadata::parse(&serde_json::json!({
            "resource": "https://other.example/",
        }))
        .unwrap();
        assert!(select_resource_url(&server, Some(&other)).is_err());
    }

    #[test]
    fn client_authentication_follows_the_advertised_methods() {
        let with_secret = OAuthClientInformation {
            client_id: "id".to_string(),
            client_secret: Some("secret".to_string()),
        };
        let public = OAuthClientInformation {
            client_id: "id".to_string(),
            client_secret: None,
        };
        let methods = |items: &[&str]| {
            items
                .iter()
                .map(|item| item.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            select_client_auth_method(&with_secret, &[]),
            "client_secret_post"
        );
        assert_eq!(select_client_auth_method(&public, &[]), "none");
        assert_eq!(
            select_client_auth_method(
                &with_secret,
                &methods(&["client_secret_post", "client_secret_basic"])
            ),
            "client_secret_basic"
        );
        assert_eq!(
            select_client_auth_method(&public, &methods(&["client_secret_basic", "none"])),
            "none"
        );
        assert_eq!(
            select_client_auth_method(&public, &methods(&["private_key_jwt"])),
            "none"
        );
    }

    #[test]
    fn error_responses_are_classed_by_their_code() {
        assert_eq!(
            parse_error_response(400, r#"{"error":"invalid_grant"}"#),
            OAuthError::new("invalid_grant", "")
        );
        assert_eq!(
            parse_error_response(400, r#"{"error":"weird","error_description":"why"}"#),
            OAuthError::new("server_error", "why")
        );
        let error = parse_error_response(502, "<html>");
        assert_eq!(error.code, "server_error");
        assert!(
            error
                .message
                .starts_with("HTTP 502: Invalid OAuth error response")
        );
    }

    #[test]
    fn discovery_urls_follow_the_sdk_for_root_and_path_urls() {
        let urls = |url: &str| {
            build_discovery_urls(url)
                .unwrap()
                .into_iter()
                .map(|(url, kind)| (url.to_string(), kind))
                .collect::<Vec<_>>()
        };
        // On the origin: no userinfo, query or fragment.
        assert_eq!(
            urls("https://user:secret@as.example/tenant?x=1#f")[0].0,
            "https://as.example/.well-known/oauth-authorization-server/tenant"
        );
        assert_eq!(
            urls("https://as.example"),
            [
                (
                    "https://as.example/.well-known/oauth-authorization-server".to_string(),
                    "oauth"
                ),
                (
                    "https://as.example/.well-known/openid-configuration".to_string(),
                    "oidc"
                ),
            ]
        );
        assert_eq!(
            urls("https://as.example/tenant/"),
            [
                (
                    "https://as.example/.well-known/oauth-authorization-server/tenant".to_string(),
                    "oauth"
                ),
                (
                    "https://as.example/.well-known/openid-configuration/tenant".to_string(),
                    "oidc"
                ),
                (
                    "https://as.example/tenant/.well-known/openid-configuration".to_string(),
                    "oidc"
                ),
            ]
        );
    }
}
