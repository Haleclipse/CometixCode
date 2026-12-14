//! Maps to: `@modelcontextprotocol/sdk` 1.27.1 `dist/esm/client/sse.js`
//! `SSEClientTransport`: the server's event stream (`eventsource` 3.0.7's
//! `EventSource`, `package.json:358`) for receiving, and a POST to the
//! endpoint it advertises for each message sent — both authorized through an
//! [`OAuthClientProvider`] when the transport has one.
//!
//! The event stream's request goes through an [`EventSourceFetch`] (the
//! SDK's `eventSourceInit.fetch`); the POSTs and the authorization's
//! requests through [`FetchLike`]s (`_fetch`, `_fetchWithInit`).
//! Deviation: `EventSource` reconnects once its stream has opened and then
//! ends (`eventsource/src/EventSource.ts:410-423`), and CC's client closes
//! only after three terminal errors (`services/mcp/client.ts:1216-1370`);
//! here the stream ending ends the transport, and the client's own close
//! handling reconnects. Porting the reconnect needs that error counting too
//! (docs/research/legacy-sse-reconnect-scout-2026-12-15.md).

use super::super::shared::transport::{FetchLike, FetchRequest, create_fetch_with_init};
use super::auth::{
    AuthOptions, AuthResult, OAuthClientProvider, UnauthorizedError, auth,
    extract_www_authenticate_params,
};
use futures::future::BoxFuture;
use futures::stream::{self, BoxStream, StreamExt as _};
use rmcp::RoleClient;
use rmcp::model::{JsonRpcMessage, ServerResult};
use rmcp::service::{RxJsonRpcMessage, TxJsonRpcMessage};
use std::sync::{Arc, Mutex};

/// Maps to: the SDK's `eventSourceInit.fetch(url, init)`: the event stream's
/// request, its response streamed. `headers` are the ones the SDK's own
/// fetch hands it (`_commonHeaders` with `Accept`).
pub(crate) trait EventSourceFetch: Send + Sync {
    fn fetch(
        &self,
        url: url::Url,
        headers: Vec<(String, String)>,
    ) -> BoxFuture<'_, anyhow::Result<reqwest::Response>>;
}

/// Maps to: `:5-11` `SseError`, for the `EventSource` errors before the
/// connection is open: `SSE error: ${message}`, `undefined` when the event
/// carries none. Its `code` (the status) no caller reads.
#[derive(Debug)]
pub(crate) struct SseError {
    pub(crate) message: Option<String>,
}

impl std::fmt::Display for SseError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "SSE error: {}",
            self.message.as_deref().unwrap_or("undefined")
        )
    }
}

impl std::error::Error for SseError {}

/// How a send fails: the SDK's thrown error, as the transport's.
#[derive(Debug)]
pub(crate) struct SseTransportError(pub(crate) anyhow::Error);

impl std::fmt::Display for SseTransportError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl std::error::Error for SseTransportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}

/// The transport's state besides the stream: `_resourceMetadataUrl`,
/// `_scope`, `_protocolVersion`.
#[derive(Default)]
struct State {
    resource_metadata_url: Option<url::Url>,
    scope: Option<String>,
    protocol_version: Option<String>,
}

struct Shared {
    url: url::Url,
    provider: Option<Arc<dyn OAuthClientProvider>>,
    request_init_headers: Vec<(String, String)>,
    /// `_fetch`: the POSTs'.
    fetch: Arc<dyn FetchLike>,
    /// `_fetchWithInit`: the authorization's.
    fetch_with_init: Arc<dyn FetchLike>,
    endpoint: Mutex<Option<url::Url>>,
    state: Mutex<State>,
}

/// Maps to: `SSEClientTransport` (`:17-205`).
pub(crate) struct SseClientTransport {
    shared: Arc<Shared>,
    incoming: BoxStream<'static, RxJsonRpcMessage<RoleClient>>,
}

/// `headers.set(name, value)`: the value replaces any of that name.
fn set_header(headers: &mut Vec<(String, String)>, name: &str, value: &str) {
    headers.retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
    headers.push((name.to_string(), value.to_string()));
}

impl Shared {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Maps to: `:50-66` `_commonHeaders`: the provider's access token, the
    /// negotiated protocol version, then `requestInit`'s headers over them.
    /// Representation deviation: names merge case-insensitively.
    async fn common_headers(&self) -> anyhow::Result<Vec<(String, String)>> {
        let mut headers = Vec::new();
        if let Some(provider) = &self.provider
            && let Some(tokens) = provider.tokens().await?
        {
            headers.push((
                "Authorization".to_string(),
                format!("Bearer {}", tokens.access_token),
            ));
        }
        if let Some(protocol_version) = self.state().protocol_version.clone() {
            headers.push(("mcp-protocol-version".to_string(), protocol_version));
        }
        for (name, value) in &self.request_init_headers {
            set_header(&mut headers, name, value);
        }
        Ok(headers)
    }

    /// `auth()` against the server with the transport's discovery hints;
    /// anything but `AUTHORIZED` is an `UnauthorizedError`.
    async fn authorize(&self, provider: &dyn OAuthClientProvider) -> anyhow::Result<()> {
        let (resource_metadata_url, scope) = {
            let state = self.state();
            (state.resource_metadata_url.clone(), state.scope.clone())
        };
        let result = auth(
            provider,
            AuthOptions {
                server_url: self.url.clone(),
                authorization_code: None,
                scope,
                resource_metadata_url,
                fetch: self.fetch_with_init.as_ref(),
            },
        )
        .await?;
        if result != AuthResult::Authorized {
            return Err(UnauthorizedError(String::new()).into());
        }
        Ok(())
    }

    /// Maps to: `:159-201`, `send`'s request: the message POSTed to the
    /// endpoint; a 401 authorizes and sends again, as often as it comes. A
    /// success's body is not read (`:195` `response.body?.cancel()`): it
    /// resolves with the headers, whatever the body does after them.
    async fn send(&self, message: TxJsonRpcMessage<RoleClient>) -> anyhow::Result<()> {
        let current_endpoint = || {
            self.endpoint
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        };
        let body = serde_json::to_string(&message)?;
        loop {
            // `:160-162`, on the call and on each 401's `return
            // this.send(message)`.
            if current_endpoint().is_none() {
                anyhow::bail!("Not connected");
            }
            let mut headers = self.common_headers().await?;
            set_header(&mut headers, "content-type", "application/json");
            // `:173`: `this._endpoint` as it is once the headers are in, so
            // an `endpoint` event meanwhile moves this POST too.
            let Some(endpoint) = current_endpoint() else {
                anyhow::bail!("Not connected");
            };
            let response = self
                .fetch
                .fetch(FetchRequest {
                    method: reqwest::Method::POST,
                    url: endpoint.clone(),
                    headers,
                    body: Some(body.clone()),
                })
                .await
                .map_err(|error| error.into_error())?;
            if response.ok() {
                // Release connection - POST responses don't have content we need
                drop(response);
                return Ok(());
            }
            let status = response.status;
            let www_authenticate = response
                .headers
                .get(reqwest::header::WWW_AUTHENTICATE)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            // `response.text().catch(() => null)`, read before the 401 branch.
            let text = response.text().await.ok();
            if status == 401
                && let Some(provider) = &self.provider
            {
                let params = extract_www_authenticate_params(www_authenticate.as_deref());
                {
                    let mut state = self.state();
                    state.resource_metadata_url = params.resource_metadata_url;
                    state.scope = params.scope;
                }
                self.authorize(provider.as_ref()).await?;
                // Purposely _not_ awaited, so we don't call onerror twice
                continue;
            }
            anyhow::bail!(
                "Error POSTing to endpoint (HTTP {status}): {}",
                text.as_deref().unwrap_or("null")
            );
        }
    }

    /// Maps to: `:100-113`, the `endpoint` listener, which stays on the
    /// stream for its whole life: every `endpoint` event replaces the POST
    /// target, resolved against the connection URL and held to its origin.
    /// An error is the caller's to report; CC's then closes the transport.
    fn accept_endpoint(&self, data: &str) -> anyhow::Result<()> {
        let endpoint = self.url.join(data)?;
        if endpoint.origin() != self.url.origin() {
            anyhow::bail!(
                "Endpoint origin does not match connection origin: {}",
                endpoint.origin().ascii_serialization()
            );
        }
        *self
            .endpoint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(endpoint);
        Ok(())
    }

    /// `setProtocolVersion`, which the client calls with the initialize
    /// result's version: seen here on the message the stream brings.
    fn note_protocol_version(&self, message: &RxJsonRpcMessage<RoleClient>) {
        if let JsonRpcMessage::Response(response) = message
            && let ServerResult::InitializeResult(result) = &response.result
        {
            self.state().protocol_version = Some(result.protocol_version.to_string());
        }
    }
}

/// The event's type as `EventSource` dispatches it: a missing or empty
/// `event:` is a `message` (eventsource-parser `parse.ts:146`
/// `eventType || undefined`, `EventSource.ts:486` `event.event || 'message'`).
fn event_type(event: &sse_stream::Sse) -> &str {
    event
        .event
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or("message")
}

/// A message event's data as a JSON-RPC message; one that is not is
/// reported (`onerror`) and skipped.
fn parse_message(data: &str) -> Option<RxJsonRpcMessage<RoleClient>> {
    match serde_json::from_str::<RxJsonRpcMessage<RoleClient>>(data) {
        Ok(message) => Some(message),
        Err(error) => {
            tracing::warn!(error = %error, "failed to parse MCP SSE message");
            None
        }
    }
}

impl SseClientTransport {
    /// Maps to: `:130-135` `start` → `:67-129` `_startOrAuth`: the event
    /// stream opened, its `endpoint` event awaited. A 401 with a provider
    /// authorizes and starts again (`_authThenStart`, `:28-49`), as often as
    /// it comes; any other failure before the endpoint is an [`SseError`].
    pub(crate) async fn start(
        url: url::Url,
        provider: Option<Arc<dyn OAuthClientProvider>>,
        request_init_headers: Option<Vec<(String, String)>>,
        fetch: Arc<dyn FetchLike>,
        event_source_fetch: Arc<dyn EventSourceFetch>,
    ) -> anyhow::Result<Self> {
        let shared = Arc::new(Shared {
            url: url.clone(),
            provider,
            request_init_headers: request_init_headers.clone().unwrap_or_default(),
            fetch_with_init: create_fetch_with_init(Arc::clone(&fetch), request_init_headers),
            fetch,
            endpoint: Mutex::new(None),
            state: Mutex::new(State::default()),
        });
        loop {
            let mut headers = shared.common_headers().await?;
            set_header(&mut headers, "Accept", "text/event-stream");
            let response = match event_source_fetch.fetch(url.clone(), headers).await {
                Ok(response) => response,
                // `_onFetchError` → a reconnect's error event, without a code.
                Err(error) => {
                    return Err(SseError {
                        message: Some(error.to_string()),
                    }
                    .into());
                }
            };
            let status = response.status().as_u16();
            if status == 401
                && let Some(www_authenticate) = response
                    .headers()
                    .get(reqwest::header::WWW_AUTHENTICATE)
                    .and_then(|value| value.to_str().ok())
            {
                let params = extract_www_authenticate_params(Some(www_authenticate));
                let mut state = shared.state();
                state.resource_metadata_url = params.resource_metadata_url;
                state.scope = params.scope;
            }
            // `EventSource`'s `#onFetchResponse`.
            let failure = if status == 204 {
                Some("Server sent HTTP 204, not reconnecting".to_string())
            } else if status != 200 {
                Some(format!("Non-200 status code ({status})"))
            } else if !response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .starts_with("text/event-stream")
            {
                Some(r#"Invalid content type, expected "text/event-stream""#.to_string())
            } else {
                None
            };
            if let Some(message) = failure {
                if status == 401
                    && let Some(provider) = &shared.provider
                {
                    shared.authorize(provider.as_ref()).await?;
                    continue;
                }
                return Err(SseError {
                    message: Some(message),
                }
                .into());
            }
            return Self::open(shared, response).await;
        }
    }

    /// The open stream: the messages up to the `endpoint` event kept for the
    /// client, the endpoint resolved against the connection URL and held to
    /// its origin.
    async fn open(shared: Arc<Shared>, response: reqwest::Response) -> anyhow::Result<Self> {
        let mut events = sse_stream::SseStream::from_bytes_stream(response.bytes_stream());
        let mut early = Vec::new();
        loop {
            let event = match events.next().await {
                Some(Ok(event)) => event,
                // The stream ending or failing before the endpoint: a
                // reconnect's error event, its message the failure's if any.
                Some(Err(error)) => {
                    return Err(SseError {
                        message: Some(error.to_string()),
                    }
                    .into());
                }
                None => return Err(SseError { message: None }.into()),
            };
            match event_type(&event) {
                "endpoint" => {
                    // eventsource-parser dispatches no event without a
                    // `data:` line (`parse.ts:141-150`).
                    let Some(data) = event.data.as_deref() else {
                        continue;
                    };
                    shared.accept_endpoint(data)?;
                    break;
                }
                "message" => {
                    if let Some(message) = event.data.as_deref().and_then(parse_message) {
                        shared.note_protocol_version(&message);
                        early.push(message);
                    }
                }
                _ => {}
            }
        }
        // After the handshake the stream still carries both kinds: a later
        // `endpoint` moves the POST target (`:100-113`), and one that fails
        // is reported and ends this stream, which is how rmcp closes the
        // transport here (CC's `close()`).
        let tail = events
            .scan(Arc::clone(&shared), |shared, event| {
                let shared = Arc::clone(shared);
                async move {
                    let event = match event {
                        Ok(event) => event,
                        Err(error) => {
                            tracing::warn!(error = %error, "MCP SSE stream error");
                            return Some(None);
                        }
                    };
                    match event_type(&event) {
                        // An event without a `data:` line is never
                        // dispatched (`parse.ts:141-150`).
                        "endpoint" => match event
                            .data
                            .as_deref()
                            .map(|data| shared.accept_endpoint(data))
                        {
                            None | Some(Ok(())) => Some(None),
                            Some(Err(error)) => {
                                tracing::warn!(error = %error, "MCP SSE endpoint rejected");
                                None
                            }
                        },
                        "message" => {
                            let message = event.data.as_deref().and_then(parse_message);
                            if let Some(message) = &message {
                                shared.note_protocol_version(message);
                            }
                            Some(message)
                        }
                        _ => Some(None),
                    }
                }
            })
            .filter_map(futures::future::ready);
        Ok(Self {
            shared,
            incoming: stream::iter(early).chain(tail).boxed(),
        })
    }
}

impl rmcp::transport::Transport<RoleClient> for SseClientTransport {
    type Error = SseTransportError;

    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        let shared = Arc::clone(&self.shared);
        async move { shared.send(item).await.map_err(SseTransportError) }
    }

    fn receive(&mut self) -> impl Future<Output = Option<RxJsonRpcMessage<RoleClient>>> + Send {
        self.incoming.next()
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}
