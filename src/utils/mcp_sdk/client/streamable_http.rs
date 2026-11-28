//! Maps to: `@modelcontextprotocol/sdk` 1.27.1
//! `dist/esm/client/streamableHttp.js`, the transport's authorization:
//! `_commonHeaders`' token from the auth provider (`:58-77`), `send`'s
//! handling of a 401 — `auth()`, then the message once more, a 401 right
//! after an authorization failing — and of a 403 `insufficient_scope` —
//! `auth()` with the challenge's scope, once per challenge — (`:288-370`),
//! and `_startOrAuthSse`'s 401 (`:78-113`, `_authThenStart` `:36-57`).
//!
//! rmcp's Streamable HTTP transport carries the rest of
//! `StreamableHTTPClientTransport`; this is the client it sends with, around
//! rmcp's own reqwest client, which reports a 401 as `AuthRequired` and a 403
//! with a challenge as `InsufficientScope`.

use super::super::shared::transport::{FetchLike, create_fetch_with_init};
use super::auth::{
    AuthOptions, AuthResult, OAuthClientProvider, UnauthorizedError, auth,
    extract_www_authenticate_params,
};
use futures::stream::BoxStream;
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::model::ClientJsonRpcMessage;
use rmcp::transport::streamable_http_client::{
    SseError, StreamableHttpClient, StreamableHttpError, StreamableHttpPostResponse,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// How the authorized client fails, besides rmcp's own errors.
#[derive(Debug)]
pub(crate) enum AuthorizedHttpError {
    /// The underlying request's.
    Http(reqwest::Error),
    /// `UnauthorizedError`: the authorization needs the user (a redirect).
    Unauthorized(UnauthorizedError),
    /// `auth()` failing.
    Auth(anyhow::Error),
    /// The SDK's `StreamableHTTPError` with a status: a 401 right after an
    /// authorization, a 403 after its upscoping, a 403 that is not one.
    Status { status: u16, message: String },
}

impl std::fmt::Display for AuthorizedHttpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(error) => write!(formatter, "{error}"),
            Self::Unauthorized(error) => write!(formatter, "{error}"),
            Self::Auth(error) => write!(formatter, "{error}"),
            // `StreamableHTTPError` (`:12-16`): the status is its `code`.
            Self::Status { message, .. } => write!(formatter, "Streamable HTTP error: {message}"),
        }
    }
}

impl std::error::Error for AuthorizedHttpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Http(error) => Some(error),
            Self::Unauthorized(error) => Some(error),
            Self::Auth(error) => Some(error.as_ref()),
            Self::Status { .. } => None,
        }
    }
}

/// The transport's authorization state (`_hasCompletedAuthFlow`,
/// `_lastUpscopingHeader`, `_resourceMetadataUrl`, `_scope`).
#[derive(Default)]
struct AuthorizationState {
    has_completed_auth_flow: bool,
    last_upscoping_header: Option<String>,
    resource_metadata_url: Option<url::Url>,
    scope: Option<String>,
}

/// A Streamable HTTP client that authorizes through an
/// [`OAuthClientProvider`], as `StreamableHTTPClientTransport` with an
/// `authProvider`.
#[derive(Clone)]
pub(crate) struct AuthorizedHttpClient {
    inner: reqwest::Client,
    provider: Arc<dyn OAuthClientProvider>,
    server_url: url::Url,
    /// `_fetchWithInit`: the fetch a 401's `auth()` runs with.
    fetch_with_init: Arc<dyn FetchLike>,
    /// `_fetch`: the fetch an upscoping `auth()` runs with.
    fetch: Arc<dyn FetchLike>,
    /// What the transport's fetch makes of a 403 challenge before the SDK
    /// sees it, for the requests the inner client sends (CC wraps its fetch
    /// with `wrapFetchWithStepUpDetection`).
    on_forbidden: Arc<dyn Fn(&str) + Send + Sync>,
    state: Arc<Mutex<AuthorizationState>>,
}

impl AuthorizedHttpClient {
    /// Maps to: the constructor's `opts.fetch` and `opts.requestInit`
    /// (`:24-35`): `_fetch` is `fetch`, `_fetchWithInit` it with the init's
    /// headers — the custom headers the inner client sends too.
    pub(crate) fn new(
        inner: reqwest::Client,
        provider: Arc<dyn OAuthClientProvider>,
        server_url: url::Url,
        fetch: Arc<dyn FetchLike>,
        request_init_headers: Option<Vec<(String, String)>>,
        on_forbidden: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Self {
        Self {
            inner,
            provider,
            server_url,
            fetch_with_init: create_fetch_with_init(Arc::clone(&fetch), request_init_headers),
            fetch,
            on_forbidden,
            state: Arc::new(Mutex::new(AuthorizationState::default())),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, AuthorizationState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `_commonHeaders`' `Authorization`: the provider's access token —
    /// asked for on every request — unless the request's own headers carry
    /// one (`requestInit`'s headers are spread after it).
    async fn authorization(
        &self,
        custom_headers: &HashMap<HeaderName, HeaderValue>,
    ) -> Result<Option<String>, AuthorizedHttpError> {
        let tokens = self
            .provider
            .tokens()
            .await
            .map_err(AuthorizedHttpError::Auth)?;
        if custom_headers
            .keys()
            .any(|name| name.as_str().eq_ignore_ascii_case("authorization"))
        {
            return Ok(None);
        }
        Ok(tokens.map(|tokens| tokens.access_token))
    }

    /// `auth()` against the server with the transport's discovery hints;
    /// anything but `AUTHORIZED` is an `UnauthorizedError`.
    async fn authorize(&self, fetch: &dyn FetchLike) -> Result<(), AuthorizedHttpError> {
        let (resource_metadata_url, scope) = {
            let state = self.state();
            (state.resource_metadata_url.clone(), state.scope.clone())
        };
        let result = auth(
            self.provider.as_ref(),
            AuthOptions {
                server_url: self.server_url.clone(),
                authorization_code: None,
                scope,
                resource_metadata_url,
                fetch,
            },
        )
        .await
        .map_err(AuthorizedHttpError::Auth)?;
        if result != AuthResult::Authorized {
            return Err(AuthorizedHttpError::Unauthorized(UnauthorizedError(
                String::new(),
            )));
        }
        Ok(())
    }

    /// `send`'s 401 (`:314-335`): record the challenge's hints and
    /// authorize, unless an authorization just completed.
    async fn authorize_after_unauthorized(
        &self,
        www_authenticate: Option<&str>,
    ) -> Result<(), AuthorizedHttpError> {
        // Prevent infinite recursion when server returns 401 after successful auth
        if self.state().has_completed_auth_flow {
            return Err(AuthorizedHttpError::Status {
                status: 401,
                message: "Server returned 401 after successful authentication".to_string(),
            });
        }
        let params = extract_www_authenticate_params(www_authenticate);
        {
            let mut state = self.state();
            state.resource_metadata_url = params.resource_metadata_url;
            state.scope = params.scope;
        }
        self.authorize(self.fetch_with_init.as_ref()).await?;
        // Mark that we completed auth flow
        self.state().has_completed_auth_flow = true;
        Ok(())
    }

    /// `send`'s 403 (`:336-362`): an `insufficient_scope` challenge
    /// authorizes with its scope, once per challenge; any other 403 fails.
    async fn authorize_after_forbidden(
        &self,
        www_authenticate: &str,
    ) -> Result<(), AuthorizedHttpError> {
        (self.on_forbidden)(www_authenticate);
        let params = extract_www_authenticate_params(Some(www_authenticate));
        if params.error.as_deref() != Some("insufficient_scope") {
            // `Error POSTing to endpoint: ${text}`; rmcp's error does not
            // carry the body, so the text is empty.
            return Err(AuthorizedHttpError::Status {
                status: 403,
                message: "Error POSTing to endpoint: ".to_string(),
            });
        }
        {
            let mut state = self.state();
            // Check if we've already tried upscoping with this header to prevent infinite loops.
            if state.last_upscoping_header.as_deref() == Some(www_authenticate) {
                return Err(AuthorizedHttpError::Status {
                    status: 403,
                    message: "Server returned 403 after trying upscoping".to_string(),
                });
            }
            if let Some(scope) = params.scope {
                state.scope = Some(scope);
            }
            if let Some(resource_metadata_url) = params.resource_metadata_url {
                state.resource_metadata_url = Some(resource_metadata_url);
            }
            // Mark that upscoping was tried.
            state.last_upscoping_header = Some(www_authenticate.to_string());
        }
        self.authorize(self.fetch.as_ref()).await
    }

    /// A GET's or DELETE's error, which the SDK does not authorize; its 403
    /// challenge still passed through the transport's fetch first, as both
    /// requests go through `_fetch` (`:89`, `:443`).
    fn lift_detecting_step_up(
        &self,
        error: StreamableHttpError<reqwest::Error>,
    ) -> StreamableHttpError<AuthorizedHttpError> {
        if let StreamableHttpError::InsufficientScope(forbidden) = &error {
            (self.on_forbidden)(&forbidden.www_authenticate_header);
        }
        lift(error)
    }
}

/// rmcp's error for the inner client, as the authorized client's.
fn lift(error: StreamableHttpError<reqwest::Error>) -> StreamableHttpError<AuthorizedHttpError> {
    match error {
        StreamableHttpError::Client(error) => {
            StreamableHttpError::Client(AuthorizedHttpError::Http(error))
        }
        StreamableHttpError::Sse(error) => StreamableHttpError::Sse(error),
        StreamableHttpError::Io(error) => StreamableHttpError::Io(error),
        StreamableHttpError::UnexpectedEndOfStream => StreamableHttpError::UnexpectedEndOfStream,
        StreamableHttpError::UnexpectedServerResponse(message) => {
            StreamableHttpError::UnexpectedServerResponse(message)
        }
        StreamableHttpError::UnexpectedContentType(content_type) => {
            StreamableHttpError::UnexpectedContentType(content_type)
        }
        StreamableHttpError::ServerDoesNotSupportSse => {
            StreamableHttpError::ServerDoesNotSupportSse
        }
        StreamableHttpError::ServerDoesNotSupportDeleteSession => {
            StreamableHttpError::ServerDoesNotSupportDeleteSession
        }
        StreamableHttpError::TokioJoinError(error) => StreamableHttpError::TokioJoinError(error),
        StreamableHttpError::Deserialize(error) => StreamableHttpError::Deserialize(error),
        StreamableHttpError::TransportChannelClosed => StreamableHttpError::TransportChannelClosed,
        StreamableHttpError::MissingSessionIdInResponse => {
            StreamableHttpError::MissingSessionIdInResponse
        }
        StreamableHttpError::AuthRequired(error) => StreamableHttpError::AuthRequired(error),
        StreamableHttpError::InsufficientScope(error) => {
            StreamableHttpError::InsufficientScope(error)
        }
        StreamableHttpError::ReservedHeaderConflict(name) => {
            StreamableHttpError::ReservedHeaderConflict(name)
        }
        StreamableHttpError::SessionExpired => StreamableHttpError::SessionExpired,
        StreamableHttpError::SessionRecoveryTimeout => StreamableHttpError::SessionRecoveryTimeout,
        StreamableHttpError::ControlRequestTimeout => StreamableHttpError::ControlRequestTimeout,
        other => StreamableHttpError::UnexpectedServerResponse(other.to_string().into()),
    }
}

/// A 401 the inner client reported — any 401, as the SDK's `send` and
/// `_startOrAuthSse` take it, a challenge or not: rmcp's `AuthRequired`
/// (a `WWW-Authenticate` came with it); a GET's bare 401 status; a POST's
/// bare 401, which rmcp 3.5.1 reports only as the text
/// `HTTP 401 Unauthorized: <body>`. Deviation: a POST's bare 401 whose body
/// is a JSON-RPC error rmcp hands back as that message, a success to this
/// client, so it is not authorized.
fn unauthorized_challenge(error: &StreamableHttpError<reqwest::Error>) -> Option<Option<String>> {
    match error {
        StreamableHttpError::AuthRequired(error) => {
            Some(Some(error.www_authenticate_header.clone()))
        }
        StreamableHttpError::Client(error)
            if error.status() == Some(reqwest::StatusCode::UNAUTHORIZED) =>
        {
            Some(None)
        }
        StreamableHttpError::UnexpectedServerResponse(message)
            if message.starts_with("HTTP 401 ") =>
        {
            Some(None)
        }
        _ => None,
    }
}

fn client_error(error: AuthorizedHttpError) -> StreamableHttpError<AuthorizedHttpError> {
    StreamableHttpError::Client(error)
}

impl StreamableHttpClient for AuthorizedHttpClient {
    type Error = AuthorizedHttpError;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        self.post_message_with_max_sse_event_size(
            uri,
            message,
            session_id,
            auth_header,
            custom_headers,
            usize::MAX,
        )
        .await
    }

    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        loop {
            let authorization = self
                .authorization(&custom_headers)
                .await
                .map_err(client_error)?;
            let result = self
                .inner
                .post_message_with_max_sse_event_size(
                    uri.clone(),
                    message.clone(),
                    session_id.clone(),
                    authorization,
                    custom_headers.clone(),
                    max_sse_event_size,
                )
                .await;
            match result {
                Ok(response) => {
                    // Reset auth loop flag on successful response
                    let mut state = self.state();
                    state.has_completed_auth_flow = false;
                    state.last_upscoping_header = None;
                    return Ok(response);
                }
                Err(error) => {
                    if let Some(challenge) = unauthorized_challenge(&error) {
                        self.authorize_after_unauthorized(challenge.as_deref())
                            .await
                            .map_err(client_error)?;
                        continue;
                    }
                    if let StreamableHttpError::InsufficientScope(forbidden) = &error {
                        let header = forbidden.www_authenticate_header.clone();
                        self.authorize_after_forbidden(&header)
                            .await
                            .map_err(client_error)?;
                        continue;
                    }
                    return Err(lift(error));
                }
            }
        }
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session_id: Arc<str>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), StreamableHttpError<Self::Error>> {
        let authorization = self
            .authorization(&custom_headers)
            .await
            .map_err(client_error)?;
        self.inner
            .delete_session(uri, session_id, authorization, custom_headers)
            .await
            .map_err(|error| self.lift_detecting_step_up(error))
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<
        BoxStream<'static, Result<sse_stream::Sse, SseError>>,
        StreamableHttpError<Self::Error>,
    > {
        self.get_stream_with_max_sse_event_size(
            uri,
            session_id,
            last_event_id,
            auth_header,
            custom_headers,
            usize::MAX,
        )
        .await
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> Result<
        BoxStream<'static, Result<sse_stream::Sse, SseError>>,
        StreamableHttpError<Self::Error>,
    > {
        let mut authorized = false;
        loop {
            let authorization = self
                .authorization(&custom_headers)
                .await
                .map_err(client_error)?;
            let result = self
                .inner
                .get_stream_with_max_sse_event_size(
                    uri.clone(),
                    session_id.clone(),
                    last_event_id.clone(),
                    authorization,
                    custom_headers.clone(),
                    max_sse_event_size,
                )
                .await;
            match result {
                // Need to authenticate (`_authThenStart`). Deviation: once —
                // the SDK reopens after every authorization that succeeds,
                // without end against a server that keeps answering 401.
                Err(error) if !authorized && unauthorized_challenge(&error).is_some() => {
                    self.authorize(self.fetch_with_init.as_ref())
                        .await
                        .map_err(client_error)?;
                    authorized = true;
                }
                result => return result.map_err(|error| self.lift_detecting_step_up(error)),
            }
        }
    }
}
