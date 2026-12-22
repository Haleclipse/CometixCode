//! Maps to: `@modelcontextprotocol/sdk` 1.27.1
//! `dist/esm/client/streamableHttp.js`, the transport's authorization:
//! `_commonHeaders`' token from the auth provider (`:58-77`), `send`'s
//! handling of a 401 — `auth()`, then the message once more, a 401 right
//! after an authorization failing — and of a 403 `insufficient_scope` —
//! `auth()` with the challenge's scope, once per challenge — (`:288-370`),
//! and `_startOrAuthSse`'s 401 (`:78-113`, `_authThenStart` `:36-57`).
//!
//! rmcp's Streamable HTTP transport carries the rest of
//! `StreamableHTTPClientTransport`; this is the client it sends with:
//! [`FetchHttpClient`], `send`'s POST and what it makes of the answer
//! (`:288-416`) over the fetch CC gives the transport,
//! [`AuthorizedHttpClient`] around it, which authorizes, and
//! [`ReportingHttpClient`] around either, which tells `onerror` what becomes
//! of the event streams.

use super::super::shared::transport::{FetchLike, create_fetch_with_init};
use super::auth::{
    AuthResult, OAuthClientProvider, UnauthorizedError, auth_to_its_end,
    extract_www_authenticate_params,
};
use futures::stream::BoxStream;
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::model::ClientJsonRpcMessage;
use rmcp::transport::streamable_http_client::{
    SseError, StreamableHttpClient, StreamableHttpError, StreamableHttpPostResponse,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// The SDK's `StreamableHTTPError` with a status: a POST answered not
    /// `ok` (`Error POSTing to endpoint: ${text}`), a 401 right after an
    /// authorization, a 403 after its upscoping.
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

/// How [`FetchHttpClient`] fails, besides rmcp's own errors — and what a
/// fetch wrapped around it throws of its own ([`FetchHttpError::Thrown`]).
#[derive(Debug)]
pub(crate) enum FetchHttpError {
    /// The fetch's.
    Fetch(reqwest::Error),
    /// `send`'s `StreamableHTTPError` for a POST answered not `ok`
    /// (`:312-365`): the status is its `code`, the body's text is in its
    /// message. An authorizing transport reads the response's
    /// `WWW-Authenticate` too; a transport without one does not.
    Status {
        status: u16,
        text: String,
        www_authenticate: Option<String>,
    },
    /// What a fetch wrapper itself throws before or instead of a response
    /// (CC's claude.ai proxy fetch: no token, a refresh that rejects — in
    /// Rust also a credential store refusal); `send` rethrows it as it is.
    Thrown(anyhow::Error),
}

impl std::fmt::Display for FetchHttpError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fetch(error) => write!(formatter, "{error}"),
            // `StreamableHTTPError` (`:12-16`) of
            // `Error POSTing to endpoint: ${text}` (`:364`).
            Self::Status { text, .. } => write!(
                formatter,
                "Streamable HTTP error: Error POSTing to endpoint: {text}"
            ),
            Self::Thrown(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for FetchHttpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Fetch(error) => Some(error),
            Self::Status { .. } => None,
            Self::Thrown(error) => Some(error.as_ref()),
        }
    }
}

/// The HTTP client rmcp's Streamable HTTP transport sends with: the SDK
/// transport's `send` (`:288-416`) without its auth provider — which
/// [`AuthorizedHttpClient`] adds around it — over the fetch CC gives the
/// transport.
///
/// - A POST's headers are `_commonHeaders`' (`:58-77`) — the token and the
///   session, then the headers rmcp hands over (the server's own, and the
///   protocol version) over them — and `send`'s content type and `accept`
///   over all of those.
/// - A POST answered not `ok` fails with its status and body
///   ([`FetchHttpError::Status`]), whatever the body is. A 202, or any `ok`
///   answer to a message holding no request, is accepted unread; a
///   request's answer is an event stream or JSON, by content type, or an
///   error.
/// - Each POST has `request_timeout` until its response headers, a GET — a
///   long-lived SSE stream — none: CC's `wrapFetchWithTimeout`
///   (`services/mcp/client.ts:492-550`), whose duration `client.rs` gives.
///   Its timer lives here, not with CC's other fetches in `client.rs`: the
///   transport's fetch is rmcp's `StreamableHttpClient`, and a POST's JSON
///   answer is read inside it, so only here can the timer end with the
///   headers.
/// - An SSE stream's events are not bounded in size: the SDK's
///   `eventsource-parser` has no bound.
///
/// A GET, and a DELETE, are rmcp's own reqwest client's
/// (`transport/common/reqwest/streamable_http_client.rs`, rmcp 3.5.1). The
/// SDK sends no DELETE CC reaches: `close()` aborts (`:280-287`), and CC
/// never calls `terminateSession`; rmcp's worker sends one as it exits.
///
/// The SDK opens the GET stream a server pushes on for every server, once it
/// answers `notifications/initialized` with 202 (`:370-377`). rmcp opens it
/// for a server with a session, whatever that answer: a server that gives no
/// session id has [`NO_SESSION_ID`] in rmcp's eyes, which never goes out, and
/// without the 202 a GET that resumes nothing answers that there is no such
/// stream.
#[derive(Clone)]
pub(crate) struct FetchHttpClient {
    inner: reqwest::Client,
    request_timeout: std::time::Duration,
    /// Whether `notifications/initialized` was answered with 202.
    initialized_accepted: Arc<AtomicBool>,
}

impl FetchHttpClient {
    pub(crate) fn new(inner: reqwest::Client, request_timeout: std::time::Duration) -> Self {
        Self {
            inner,
            request_timeout,
            initialized_accepted: Arc::default(),
        }
    }

    /// The fetch's `TimeoutError` (`new DOMException('The operation timed
    /// out.', 'TimeoutError')`).
    fn timed_out() -> StreamableHttpError<FetchHttpError> {
        StreamableHttpError::Io(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "The operation timed out.",
        ))
    }

    /// CC's `wrapFetchWithTimeout` (`services/mcp/client.ts:492-550`) for a
    /// POST: the response once its headers come — its body is read after,
    /// untimed (`cleanup()` once `baseFetch` resolves) — or the timeout
    /// after `request_timeout` without them. Its `accept` is `send`'s, set
    /// already.
    async fn fetch(
        &self,
        request: reqwest::Request,
    ) -> Result<reqwest::Response, StreamableHttpError<FetchHttpError>> {
        tokio::time::timeout(self.request_timeout, self.inner.execute(request))
            .await
            .map_err(|_| Self::timed_out())?
            .map_err(|error| StreamableHttpError::Client(FetchHttpError::Fetch(error)))
    }
}

/// The SDK transport's `accept` on a POST (`:298`).
const STREAMABLE_HTTP_ACCEPT: &str = "application/json, text/event-stream";

/// The session id rmcp is given for a server that sent none: no header's
/// value holds a line break, so no server's id is this one. There is nothing
/// to DELETE under it.
pub(crate) const NO_SESSION_ID: &str = "\n";

/// The session id to send, `None` for a server that gave none.
fn sent_session_id(session_id: Option<Arc<str>>) -> Option<Arc<str>> {
    session_id.filter(|session_id| **session_id != *NO_SESSION_ID)
}

/// A response header as `Headers.get` reads it: each value's bytes as
/// Latin-1, several values joined with `, `.
fn header_text(headers: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
    let values: Vec<String> = headers
        .get_all(name)
        .iter()
        .map(|value| {
            value
                .as_bytes()
                .iter()
                .map(|&byte| char::from(byte))
                .collect()
        })
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

/// rmcp's error for its own reqwest client, as [`FetchHttpClient`]'s.
fn from_reqwest(error: StreamableHttpError<reqwest::Error>) -> StreamableHttpError<FetchHttpError> {
    map_client_error(error, FetchHttpError::Fetch)
}

/// rmcp's `json_rpc_body_preview`: an unusable body, at most 256 bytes.
fn json_rpc_body_preview(body: &[u8]) -> String {
    if body.is_empty() {
        return "<empty>".to_string();
    }
    let lossy = String::from_utf8_lossy(body);
    let mut end = lossy.len().min(256);
    while end > 0 && !lossy.is_char_boundary(end) {
        end -= 1;
    }
    lossy[..end].to_string()
}

impl StreamableHttpClient for FetchHttpClient {
    type Error = FetchHttpError;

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
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        _max_sse_event_size: usize,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        use futures::StreamExt;
        use reqwest::header::{ACCEPT, CONTENT_TYPE};
        use rmcp::model::{ClientNotification, ClientRequest, ServerJsonRpcMessage};
        let fetch_error = |error| StreamableHttpError::Client(FetchHttpError::Fetch(error));
        let mut request = self.inner.post(uri.as_ref());
        if let Some(token) = auth_header {
            request = request.bearer_auth(token);
        }
        if let Some(session_id) = sent_session_id(session_id) {
            request = request.header("mcp-session-id", session_id.as_ref());
        }
        let mut request = request.json(&message).build().map_err(fetch_error)?;
        let headers = request.headers_mut();
        for (name, value) in custom_headers {
            headers.insert(name, value);
        }
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(ACCEPT, HeaderValue::from_static(STREAMABLE_HTTP_ACCEPT));
        let response = self.fetch(request).await?;
        let status = response.status();
        let is_initialize = matches!(
            &message,
            ClientJsonRpcMessage::Request(request)
                if matches!(request.request, ClientRequest::InitializeRequest(_))
        );
        let session_id = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.is_empty())
            .or(is_initialize.then_some(NO_SESSION_ID))
            .map(str::to_string);
        if !status.is_success() {
            let www_authenticate = header_text(response.headers(), "www-authenticate");
            // `await response.text().catch(() => null)`.
            let text = response.text().await.unwrap_or_else(|_| "null".to_string());
            return Err(StreamableHttpError::Client(FetchHttpError::Status {
                status: status.as_u16(),
                text,
                www_authenticate,
            }));
        }
        // If the response is 202 Accepted, there's no body to process
        if status == reqwest::StatusCode::ACCEPTED {
            if let ClientJsonRpcMessage::Notification(message) = &message
                && let ClientNotification::InitializedNotification(_) = &message.notification
            {
                self.initialized_accepted.store(true, Ordering::Release);
            }
            return Ok(StreamableHttpPostResponse::Accepted);
        }
        if !matches!(message, ClientJsonRpcMessage::Request(_)) {
            // No requests in message but got 200 OK - still need to release connection
            return Ok(StreamableHttpPostResponse::Accepted);
        }
        let content_type = header_text(response.headers(), "content-type");
        let includes = |mime: &str| {
            content_type
                .as_deref()
                .is_some_and(|value| value.contains(mime))
        };
        if includes("text/event-stream") {
            let stream = sse_stream::SseStream::from_bytes_stream(response.bytes_stream()).boxed();
            return Ok(StreamableHttpPostResponse::Sse(stream, session_id));
        }
        if includes("application/json") {
            let body = response.bytes().await.map_err(fetch_error)?;
            // An array of messages, which the SDK takes too, fails to parse:
            // rmcp's answer is one message.
            return serde_json::from_slice::<ServerJsonRpcMessage>(&body)
                .map(|parsed| StreamableHttpPostResponse::Json(parsed, session_id))
                .map_err(|error| {
                    StreamableHttpError::UnexpectedServerResponse(
                        format!(
                            "could not parse JSON response as ServerJsonRpcMessage: {error}: {}",
                            json_rpc_body_preview(&body)
                        )
                        .into(),
                    )
                });
        }
        // `Unexpected content type: ${contentType}`.
        Err(StreamableHttpError::UnexpectedContentType(content_type))
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session_id: Arc<str>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), StreamableHttpError<Self::Error>> {
        if *session_id == *NO_SESSION_ID {
            return Ok(());
        }
        self.inner
            .delete_session(uri, session_id, auth_header, custom_headers)
            .await
            .map_err(from_reqwest)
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
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        _max_sse_event_size: usize,
    ) -> Result<
        BoxStream<'static, Result<sse_stream::Sse, SseError>>,
        StreamableHttpError<Self::Error>,
    > {
        if last_event_id.is_none() && !self.initialized_accepted.load(Ordering::Acquire) {
            return Err(StreamableHttpError::ServerDoesNotSupportSse);
        }
        self.inner
            .get_stream_with_max_sse_event_size(
                uri,
                sent_session_id(session_id),
                last_event_id,
                auth_header,
                custom_headers,
                usize::MAX,
            )
            .await
            .map_err(from_reqwest)
    }
}

/// `DEFAULT_STREAMABLE_HTTP_RECONNECTION_OPTIONS.maxRetries` (`:6-11`).
const MAX_RETRIES: u32 = 2;

/// Where the event streams are in `_scheduleReconnection`'s attempts.
#[derive(Default)]
struct EventStreams {
    /// Whether the one a server pushes on has been open.
    push_stream_opened: bool,
    /// Each stream's `attemptCount`: the attempts that have failed since it
    /// was open, by the last event's id, which it keeps meanwhile. rmcp
    /// resumes a POST's answer through a GET too.
    failed_attempts: HashMap<Option<String>, u32>,
}

/// `C`, telling `onerror` what the SDK's transport tells it of its event
/// streams (`:78-157`, `:231-239`): one that breaks, one that cannot be
/// opened, and, the second time it cannot be opened again, that this was the
/// last attempt. rmcp, which opens it again itself, goes on without end:
/// whoever hears that closes the connection, as CC does. A POST's own answer
/// that breaks is not reported.
#[derive(Clone)]
pub(crate) struct ReportingHttpClient<C> {
    inner: C,
    onerror: Arc<dyn Fn(&str) + Send + Sync>,
    event_streams: Arc<Mutex<EventStreams>>,
}

impl<C: StreamableHttpClient> ReportingHttpClient<C> {
    pub(crate) fn new(inner: C, onerror: impl Fn(&str) + Send + Sync + 'static) -> Self {
        Self {
            inner,
            onerror: Arc::new(onerror),
            event_streams: Arc::default(),
        }
    }

    fn event_streams(&self) -> std::sync::MutexGuard<'_, EventStreams> {
        self.event_streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `_startOrAuthSse` failed with `error`: `onerror` hears it, then again
    /// from the caller — as it is from `send`'s (`:376`), which tries once,
    /// and in `_scheduleReconnection`'s words from that (`:151-155`).
    fn event_stream_not_opened(
        &self,
        last_event_id: Option<String>,
        error: &StreamableHttpError<C::Error>,
    ) {
        let status_text = match error {
            StreamableHttpError::Client(error) => {
                response_status(error).map(|status| status.canonical_reason().unwrap_or_default())
            }
            StreamableHttpError::AuthRequired(_) => Some("Unauthorized"),
            StreamableHttpError::InsufficientScope(_) => Some("Forbidden"),
            _ => None,
        };
        let message = match (status_text, error) {
            (Some(status_text), _) => {
                format!("Streamable HTTP error: Failed to open SSE stream: {status_text}")
            }
            (None, StreamableHttpError::Client(error)) => error.to_string(),
            (None, error) => error.to_string(),
        };
        (self.onerror)(&message);
        let failed_attempts = {
            let mut streams = self.event_streams();
            if last_event_id.is_none() && !streams.push_stream_opened {
                None
            } else {
                let failed = streams.failed_attempts.entry(last_event_id).or_default();
                *failed += 1;
                Some(*failed)
            }
        };
        let Some(failed_attempts) = failed_attempts else {
            (self.onerror)(&message);
            return;
        };
        (self.onerror)(&format!("Failed to reconnect SSE stream: {message}"));
        if failed_attempts == MAX_RETRIES {
            (self.onerror)(&format!(
                "Maximum reconnection attempts ({MAX_RETRIES}) exceeded."
            ));
        }
    }
}

/// The status of the response `error` is about, if it is about one.
fn response_status(error: &(dyn std::error::Error + 'static)) -> Option<reqwest::StatusCode> {
    let mut error = Some(error);
    while let Some(current) = error {
        if let Some(error) = current.downcast_ref::<reqwest::Error>() {
            return error.status();
        }
        error = current.source();
    }
    None
}

impl<C: StreamableHttpClient + Sync> StreamableHttpClient for ReportingHttpClient<C> {
    type Error = C::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        self.inner
            .post_message(uri, message, session_id, auth_header, custom_headers)
            .await
    }

    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> Result<StreamableHttpPostResponse, StreamableHttpError<Self::Error>> {
        self.inner
            .post_message_with_max_sse_event_size(
                uri,
                message,
                session_id,
                auth_header,
                custom_headers,
                max_sse_event_size,
            )
            .await
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session_id: Arc<str>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), StreamableHttpError<Self::Error>> {
        self.inner
            .delete_session(uri, session_id, auth_header, custom_headers)
            .await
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
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> Result<
        BoxStream<'static, Result<sse_stream::Sse, SseError>>,
        StreamableHttpError<Self::Error>,
    > {
        use futures::StreamExt;
        let opened = self
            .inner
            .get_stream_with_max_sse_event_size(
                uri,
                session_id,
                last_event_id.clone(),
                auth_header,
                custom_headers,
                max_sse_event_size,
            )
            .await;
        let stream = match opened {
            Ok(stream) => stream,
            // A 405, which "should not trigger an error" (`:100-104`), and an
            // answer of another content type, which the SDK does not look at.
            Err(
                error @ (StreamableHttpError::ServerDoesNotSupportSse
                | StreamableHttpError::UnexpectedContentType(_)),
            ) => return Err(error),
            Err(error) => {
                self.event_stream_not_opened(last_event_id, &error);
                return Err(error);
            }
        };
        {
            let mut streams = self.event_streams();
            streams.failed_attempts.remove(&last_event_id);
            streams.push_stream_opened |= last_event_id.is_none();
        }
        // A stream that breaks ends here: rmcp waits a second before it opens
        // one that ended again, as the SDK does after either (`:217-246`), but
        // not after an error. A line it cannot read, such as a JSON body's,
        // is an error to rmcp too; the SDK skips the line, so `onerror` does
        // not hear of it.
        let onerror = Arc::clone(&self.onerror);
        Ok(stream
            .take_while(move |event| {
                if let Err(SseError::Body(error)) = event {
                    onerror(&format!("SSE stream disconnected: {error}"));
                }
                std::future::ready(event.is_ok())
            })
            .boxed())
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
    inner: FetchHttpClient,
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
        inner: FetchHttpClient,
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
    async fn authorize(&self, fetch: Arc<dyn FetchLike>) -> Result<(), AuthorizedHttpError> {
        let (resource_metadata_url, scope) = {
            let state = self.state();
            (state.resource_metadata_url.clone(), state.scope.clone())
        };
        let result = auth_to_its_end(
            Arc::clone(&self.provider),
            self.server_url.clone(),
            scope,
            resource_metadata_url,
            fetch,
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
        self.authorize(Arc::clone(&self.fetch_with_init)).await?;
        // Mark that we completed auth flow
        self.state().has_completed_auth_flow = true;
        Ok(())
    }

    /// `send`'s 403 (`:336-362`): an `insufficient_scope` challenge
    /// authorizes with its scope, once per challenge; any other 403 fails
    /// with the response's `text`.
    async fn authorize_after_forbidden(
        &self,
        www_authenticate: &str,
        text: &str,
    ) -> Result<(), AuthorizedHttpError> {
        (self.on_forbidden)(www_authenticate);
        let params = extract_www_authenticate_params(Some(www_authenticate));
        if params.error.as_deref() != Some("insufficient_scope") {
            return Err(AuthorizedHttpError::Status {
                status: 403,
                message: format!("Error POSTing to endpoint: {text}"),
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
        self.authorize(Arc::clone(&self.fetch)).await
    }

    /// A GET's or DELETE's error, which the SDK does not authorize; its 403
    /// challenge still passed through the transport's fetch first, as both
    /// requests go through `_fetch` (`:89`, `:443`).
    fn lift_detecting_step_up(
        &self,
        error: StreamableHttpError<FetchHttpError>,
    ) -> StreamableHttpError<AuthorizedHttpError> {
        if let StreamableHttpError::InsufficientScope(forbidden) = &error {
            (self.on_forbidden)(&forbidden.www_authenticate_header);
        }
        lift(error)
    }
}

/// The inner client's error as the authorized client's: a POST's status
/// as the same `StreamableHTTPError`.
fn lift(error: StreamableHttpError<FetchHttpError>) -> StreamableHttpError<AuthorizedHttpError> {
    map_client_error(error, |error| match error {
        FetchHttpError::Fetch(error) => AuthorizedHttpError::Http(error),
        FetchHttpError::Status { status, text, .. } => AuthorizedHttpError::Status {
            status,
            message: format!("Error POSTing to endpoint: {text}"),
        },
        // Unreachable: the authorized client's inner fetch throws nothing
        // of its own; the error keeps its text.
        FetchHttpError::Thrown(error) => AuthorizedHttpError::Auth(error),
    })
}

/// An rmcp error with its client error mapped by `map`; the rest as they
/// are.
fn map_client_error<E, F>(
    error: StreamableHttpError<E>,
    map: impl FnOnce(E) -> F,
) -> StreamableHttpError<F>
where
    E: std::error::Error + Send + Sync + 'static,
    F: std::error::Error + Send + Sync + 'static,
{
    match error {
        StreamableHttpError::Client(error) => StreamableHttpError::Client(map(error)),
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
/// `_startOrAuthSse` take it, a challenge or not, whatever the body: a
/// POST's status; a GET's, which rmcp's own client reports as
/// `AuthRequired` when a `WWW-Authenticate` came with it. CC's claude.ai
/// proxy fetch reads the same status (`response.status !== 401`).
pub(crate) fn unauthorized_challenge(
    error: &StreamableHttpError<FetchHttpError>,
) -> Option<Option<String>> {
    match error {
        StreamableHttpError::Client(FetchHttpError::Status {
            status: 401,
            www_authenticate,
            ..
        }) => Some(www_authenticate.clone()),
        StreamableHttpError::AuthRequired(error) => {
            Some(Some(error.www_authenticate_header.clone()))
        }
        StreamableHttpError::Client(FetchHttpError::Fetch(error))
            if error.status() == Some(reqwest::StatusCode::UNAUTHORIZED) =>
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
                    // A 403 without a challenge has no `insufficient_scope`
                    // error to read: the status error as it is.
                    if let StreamableHttpError::Client(FetchHttpError::Status {
                        status: 403,
                        www_authenticate: Some(header),
                        text,
                    }) = &error
                    {
                        self.authorize_after_forbidden(header, text)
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
        // Before the tokens are asked for: that may refresh them.
        if *session_id == *NO_SESSION_ID {
            return Ok(());
        }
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
                    self.authorize(Arc::clone(&self.fetch_with_init))
                        .await
                        .map_err(client_error)?;
                    authorized = true;
                }
                result => return result.map_err(|error| self.lift_detecting_step_up(error)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::utils::test_env::{FakeOAuthReply, FakeOAuthServer, TEST_ENV_LOCK};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn timed_out(error: &StreamableHttpError<FetchHttpError>) -> bool {
        matches!(
            error,
            StreamableHttpError::Io(error)
                if error.kind() == std::io::ErrorKind::TimedOut
                    && error.to_string() == "The operation timed out."
        )
    }

    fn fetch_client() -> FetchHttpClient {
        crate::utils::tls_provider::install_crypto_provider();
        FetchHttpClient::new(
            reqwest::Client::builder().no_proxy().build().unwrap(),
            Duration::from_secs(60),
        )
    }

    fn message(json: serde_json::Value) -> ClientJsonRpcMessage {
        serde_json::from_value(json).unwrap()
    }

    fn ping() -> ClientJsonRpcMessage {
        message(serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}))
    }

    fn initialized() -> ClientJsonRpcMessage {
        message(serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
    }

    /// A server on the test's runtime that, for each connection, reads the
    /// request's head, then writes `head`, waits `delay` and writes `body`.
    async fn serve_slowly(head: &'static str, delay: Duration, body: &'static str) -> Arc<str> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut chunk = [0_u8; 4096];
                    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                        let read = stream.read(&mut chunk).await.unwrap();
                        if read == 0 {
                            return;
                        }
                        request.extend_from_slice(&chunk[..read]);
                    }
                    stream.write_all(head.as_bytes()).await.unwrap();
                    tokio::time::sleep(delay).await;
                    stream.write_all(body.as_bytes()).await.unwrap();
                    // Held open: the client reads to the length it was told.
                    std::future::pending::<()>().await;
                });
            }
        });
        format!("http://{address}/mcp").into()
    }

    /// CC `wrapFetchWithTimeout` (`services/mcp/client.ts:492-550`): a POST
    /// that gets no response headers within the timeout fails with the
    /// fetch's `TimeoutError`. The clock is the runtime's, paused: it moves to
    /// the next timer once every task waits — here the server holding the
    /// request and the client waiting for its answer.
    #[tokio::test(start_paused = true)]
    async fn a_post_without_response_headers_times_out() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        // Takes each request and never answers it.
        let server = tokio::spawn(async move {
            let mut held = Vec::new();
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                held.push(stream);
            }
        });
        let uri: Arc<str> = format!("http://{address}/mcp").into();

        let started = tokio::time::Instant::now();
        // Bounds a request left untimed, which would otherwise wait forever.
        let posted = tokio::time::timeout(
            Duration::from_secs(600),
            fetch_client().post_message(uri, ping(), None, None, HashMap::new()),
        )
        .await
        .expect("the POST was never timed out");
        assert!(posted.as_ref().is_err_and(timed_out), "{:?}", posted.err());
        assert_eq!(started.elapsed(), Duration::from_secs(60));
        server.abort();
    }

    /// The fetch's timer ends with the response headers (`cleanup()` once
    /// `baseFetch` resolves): a body that comes after the 60 s is read.
    /// While the headers are on their way the clock must not jump to the
    /// timer, which it would whenever the runtime parks before the socket
    /// reports them; a blocking task holds the auto-advance off until they
    /// are in.
    #[tokio::test(start_paused = true)]
    async fn the_fetchs_timer_ends_with_the_response_headers() {
        let body = r#"{"jsonrpc":"2.0","id":1,"result":{}}"#;
        let uri = serve_slowly(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 36\r\n\r\n",
            Duration::from_secs(90),
            body,
        )
        .await;
        assert_eq!(body.len(), 36);
        let client = fetch_client();
        let request = client.inner.post(uri.as_ref()).build().unwrap();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let hold = tokio::task::spawn_blocking(move || held.recv());

        let started = tokio::time::Instant::now();
        let response = client.fetch(request).await.expect("the headers");
        release.send(()).unwrap();
        hold.await.unwrap().unwrap();
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert_eq!(response.bytes().await.unwrap(), body.as_bytes());
        assert_eq!(started.elapsed(), Duration::from_secs(90));
    }

    /// A GET — a long-lived SSE stream — has no timer
    /// (`wrapFetchWithTimeout`'s `method === 'GET'`).
    #[tokio::test(start_paused = true)]
    async fn a_get_waits_for_its_headers_untimed() {
        let uri = serve_slowly(
            "",
            Duration::from_secs(90),
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n",
        )
        .await;

        let client = fetch_client();
        client.initialized_accepted.store(true, Ordering::Release);
        let started = tokio::time::Instant::now();
        let streamed = client
            .get_stream(uri, Some("session".into()), None, None, HashMap::new())
            .await;
        assert!(streamed.is_ok(), "{:?}", streamed.err());
        assert_eq!(started.elapsed(), Duration::from_secs(90));
    }

    /// `send` (`:312-365`): a POST answered not `ok` fails with its status and
    /// body, whatever the body — a JSON-RPC error included, which rmcp's
    /// own client would hand back as the answer.
    #[tokio::test]
    async fn a_post_not_ok_fails_with_its_status_and_body() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start();
        let body = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32600,"message":"Bad"}}"#;
        server.respond("POST /mcp", 400, body);
        let uri: Arc<str> = format!("{}/mcp", server.base_url()).into();

        let posted = fetch_client()
            .post_message(uri, ping(), None, None, HashMap::new())
            .await;
        match posted {
            Err(StreamableHttpError::Client(FetchHttpError::Status {
                status: 400,
                text,
                www_authenticate: None,
            })) => assert_eq!(text, body),
            other => panic!("{:?}", other.err()),
        }
    }

    /// `Headers.get('WWW-Authenticate')` of a 401: the header's bytes as
    /// Latin-1 — a challenge that is not ASCII is still a challenge — and
    /// several headers joined with `, `.
    #[tokio::test]
    async fn a_401s_challenges_are_read_as_headers_get_reads_them() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start();
        server.respond_with("POST /mcp", |_| FakeOAuthReply {
            status: 401,
            headers: vec![
                (
                    "www-authenticate".to_string(),
                    r#"Bearer error_description="expiré""#.to_string(),
                ),
                ("www-authenticate".to_string(), "Basic".to_string()),
            ],
            body: String::new(),
        });
        let uri: Arc<str> = format!("{}/mcp", server.base_url()).into();

        let posted = fetch_client()
            .post_message(uri, ping(), None, None, HashMap::new())
            .await;
        match posted {
            Err(StreamableHttpError::Client(FetchHttpError::Status {
                status: 401,
                www_authenticate,
                ..
            })) => assert_eq!(
                www_authenticate.as_deref(),
                // `é` sent as UTF-8, read byte by byte.
                Some("Bearer error_description=\"expir\u{c3}\u{a9}\", Basic")
            ),
            other => panic!("{:?}", other.err()),
        }
    }

    /// `send`'s answers (`:366-410`): an `ok` answer to a message without a
    /// request is accepted unread, whatever it holds; a request's answer that
    /// is neither an event stream nor JSON is an error.
    #[tokio::test]
    async fn an_ok_answer_is_read_only_for_a_request() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start();
        server.respond_with("POST /mcp", |_| FakeOAuthReply {
            status: 200,
            headers: vec![("content-type".to_string(), "text/plain".to_string())],
            body: "ok".to_string(),
        });
        let uri: Arc<str> = format!("{}/mcp", server.base_url()).into();
        let client = fetch_client();

        let notified = client
            .post_message(uri.clone(), initialized(), None, None, HashMap::new())
            .await;
        assert!(
            matches!(notified, Ok(StreamableHttpPostResponse::Accepted)),
            "{:?}",
            notified.err()
        );
        let requested = client
            .post_message(uri, ping(), None, None, HashMap::new())
            .await;
        assert!(
            matches!(
                &requested,
                Err(StreamableHttpError::UnexpectedContentType(Some(content_type)))
                    if content_type == "text/plain"
            ),
            "{:?}",
            requested.err()
        );
    }

    /// `_commonHeaders` (`:58-77`) spreads the request's own headers over
    /// the token and the session; `send` then sets the content type and
    /// `accept` (`:297-298`) over everything. No header the server's config
    /// names fails the request.
    #[tokio::test]
    async fn a_posts_own_headers_go_over_the_transports_and_accept_over_all() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start();
        server.respond("POST /mcp", 202, "");
        let uri: Arc<str> = format!("{}/mcp", server.base_url()).into();
        let custom_headers = HashMap::from([
            (
                HeaderName::from_static("accept"),
                HeaderValue::from_static("application/json"),
            ),
            (
                HeaderName::from_static("content-type"),
                HeaderValue::from_static("text/plain"),
            ),
            (
                HeaderName::from_static("mcp-session-id"),
                HeaderValue::from_static("configured"),
            ),
            (
                HeaderName::from_static("x-server"),
                HeaderValue::from_static("own"),
            ),
        ]);

        let posted = fetch_client()
            .post_message(
                uri,
                initialized(),
                Some("negotiated".into()),
                Some("token".to_string()),
                custom_headers,
            )
            .await;
        assert!(
            matches!(posted, Ok(StreamableHttpPostResponse::Accepted)),
            "{:?}",
            posted.err()
        );
        let requests = server.requests();
        let values = |name: &str| -> Vec<&str> {
            requests[0]
                .headers
                .iter()
                .filter(|(header, _)| header == name)
                .map(|(_, value)| value.as_str())
                .collect()
        };
        assert_eq!(values("accept"), [STREAMABLE_HTTP_ACCEPT]);
        assert_eq!(values("content-type"), ["application/json"]);
        assert_eq!(values("mcp-session-id"), ["configured"]);
        assert_eq!(values("authorization"), ["Bearer token"]);
        assert_eq!(values("x-server"), ["own"]);
    }
}
