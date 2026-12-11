//! Maps to: CC `services/oauth/auth-code-listener.ts` — the temporary
//! localhost HTTP server that captures the OAuth authorization-code redirect
//! (`http://localhost:[port]/callback?code=…&state=…`). It is not an OAuth
//! server, only a redirect capture.
//!
//! Node's `http` server is an event emitter living until `close()`; here the
//! server is a task on the process runtime (PORTING A3) accepting connections
//! and answering each in a task of its own, as Node serves connections
//! concurrently: a connection that never sends its request does not hold up
//! the callback. The valid callback's connection is kept open as CC's
//! `pendingResponse` for the final redirect.
//!
//! CC's `OAuthService` holds the listener while its flow awaits and closes it
//! from manual code input and cleanup meanwhile, so every method takes
//! `&self`, the state behind locks.
//!
//! Deviations, each where it happens: a request target that does not parse is
//! dropped without a response (CC's `new URL` throws in the request handler);
//! a later valid callback replaces the pending connection, closing the earlier
//! one (CC leaves it open); dropping the listener stops the server without the
//! error redirect `close` sends.

use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWriteExt as _;
use tokio::net::{TcpListener, TcpStream};

/// The authorization's settlement, CC's `promiseResolver` / `promiseRejecter`.
type Settle = tokio::sync::oneshot::Sender<anyhow::Result<String>>;

#[derive(Default)]
struct ListenerState {
    /// CC `expectedState`, for CSRF protection.
    expected_state: Option<String>,
    settle: Option<Settle>,
    /// Whether the authorization was settled (taken or rejected).
    settled: bool,
    /// Whether `close` ran: CC's `removeAllListeners`, after which no request
    /// is handled. A connection task already past its request when the server
    /// is aborted checks it before keeping or settling anything.
    closed: bool,
    /// CC `pendingResponse`: the valid callback's connection, answered by the
    /// success or error redirect.
    pending_response: Option<TcpStream>,
}

/// Maps to: CC `auth-code-listener.ts:18-211` `AuthCodeListener`.
pub struct AuthCodeListener {
    callback_path: String,
    port: AtomicU16,
    /// Bound by `start`; the server task registers it with the process
    /// runtime, so it does not depend on the runtime `start` ran on.
    listener: Mutex<Option<std::net::TcpListener>>,
    state: Arc<Mutex<ListenerState>>,
    server: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl AuthCodeListener {
    /// Maps to: CC `:27-30` `constructor(callbackPath = '/callback')`.
    pub fn new(callback_path: Option<&str>) -> Self {
        Self {
            callback_path: callback_path.unwrap_or("/callback").to_string(),
            port: AtomicU16::new(0),
            listener: Mutex::new(None),
            state: Arc::default(),
            server: Mutex::new(None),
        }
    }

    /// Maps to: CC `:37-52` `start`: listens on `localhost` at `port`, or at
    /// one the OS assigns, and returns it. The bind is an outlet of the
    /// user-authorized L2 OAuth gate.
    pub fn start(&self, port: Option<u16>) -> anyhow::Result<u16> {
        if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
            return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
        }
        let listener = std::net::TcpListener::bind(("localhost", port.unwrap_or(0)))
            .map_err(|error| anyhow::anyhow!("Failed to start OAuth callback server: {error}"))?;
        self.listen_on(listener).map_err(Into::into)
    }

    fn listen_on(&self, listener: std::net::TcpListener) -> std::io::Result<u16> {
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        self.port.store(port, Ordering::SeqCst);
        *lock(&self.listener) = Some(listener);
        Ok(port)
    }

    /// Maps to: CC `:54-56` `getPort`.
    pub fn get_port(&self) -> u16 {
        self.port.load(Ordering::SeqCst)
    }

    /// Maps to: CC `:58-60` `hasPendingResponse`.
    pub fn has_pending_response(&self) -> bool {
        self.lock().pending_response.is_some()
    }

    /// Maps to: CC `:62-72` `waitForAuthorization` with `startLocalListener`
    /// (`:125-132`): starts the server, `void`s `on_ready`, and returns the
    /// authorization — taken once a request to the callback path carries a
    /// code and the expected state, rejected on one without a code or with
    /// another state. As CC's promise, the returned future does not hold the
    /// listener, so it can be closed meanwhile; closed before settling, it
    /// never settles, as CC's promise does not.
    ///
    /// The server and `on_ready` run in the caller's stores (PORTING.md A5),
    /// as Node's request handlers and `void onReady()` inherit them.
    pub fn wait_for_authorization<F>(
        &self,
        state: &str,
        on_ready: F,
    ) -> impl std::future::Future<Output = anyhow::Result<String>> + Send + 'static
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let (settle, settled) = tokio::sync::oneshot::channel();
        {
            let mut listener_state = self.lock();
            listener_state.settle = Some(settle);
            listener_state.expected_state = Some(state.to_string());
        }
        let runtime = crate::utils::process_runtime::runtime_handle_for_detached_work();
        if let Some(runtime) = runtime.as_ref() {
            let context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
            if let Some(listener) = lock(&self.listener).take() {
                let callback_path = self.callback_path.clone();
                let shared = Arc::clone(&self.state);
                let server = context
                    .clone()
                    .scope(serve(listener, callback_path, shared));
                *lock(&self.server) = Some(runtime.spawn(server));
            }
            runtime.spawn(context.scope(on_ready));
        }
        async move {
            if runtime.is_none() {
                anyhow::bail!("no runtime for the OAuth callback server");
            }
            match settled.await {
                Ok(result) => result,
                Err(_) => std::future::pending().await,
            }
        }
    }

    /// Maps to: CC `:80-105` `handleSuccessRedirect`: sends the browser to the
    /// Claude.ai or the Console success page by the granted scopes. CC's
    /// optional `customHandler` has no caller in 2.1.88 and is not ported.
    pub async fn handle_success_redirect(&self, scopes: &[String]) {
        let Ok(config) = crate::constants::oauth::get_oauth_config() else {
            return;
        };
        let Some(response) = self.lock().pending_response.take() else {
            return;
        };
        let success_url = if super::client::should_use_claude_ai_auth(Some(scopes)) {
            config.claude_ai_success_url
        } else {
            config.console_success_url
        };
        redirect(response, &success_url).await;
        crate::services::analytics::log_event(
            "tengu_oauth_automatic_redirect",
            serde_json::json!({}),
        );
    }

    /// Maps to: CC `:111-123` `handleErrorRedirect`.
    pub async fn handle_error_redirect(&self) {
        handle_error_redirect(&self.state).await;
    }

    /// Maps to: CC `:199-210` `close`, which is synchronous: when called, a
    /// pending response is taken for the error redirect, the authorization is
    /// left unsettled, no further request is handled and the server is
    /// stopped. The returned future writes the redirect and waits for the
    /// server to end, so its port is closed once it resolves; a caller that
    /// cannot wait, as CC's synchronous ones, detaches it (`super::detach`).
    pub fn close(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let pending = close_state(&mut self.lock());
        self.finish_close(pending)
    }

    /// The listener's side of CC `handleManualAuthCodeInput` (`index.ts:
    /// 157-167`), Rust-only. In CC the listener's settlement forgets the
    /// service's manual resolver in the microtask after it, before a paste (a
    /// later macrotask) can run, so a paste after the settlement does nothing.
    /// Here the paste and the settlement are serialized on this listener's
    /// lock: unless the authorization is settled, the listener is closed as
    /// [`Self::close`] does and the rest returned; once it is, nothing is
    /// done.
    pub fn close_unless_settled(
        &self,
    ) -> Option<impl std::future::Future<Output = ()> + Send + 'static> {
        let pending = {
            let mut state = self.lock();
            if state.settled {
                return None;
            }
            close_state(&mut state)
        };
        Some(self.finish_close(pending))
    }

    /// `close` past the state: the error redirect's event, the server
    /// aborted and the socket dropped; the redirect's write and the server's
    /// end returned.
    fn finish_close(
        &self,
        pending: Option<(TcpStream, String)>,
    ) -> impl std::future::Future<Output = ()> + Send + 'static {
        let error_redirect = pending.map(error_redirect);
        let server = lock(&self.server).take();
        if let Some(server) = server.as_ref() {
            server.abort();
        }
        *lock(&self.listener) = None;
        async move {
            if let Some(error_redirect) = error_redirect {
                error_redirect.await;
            }
            if let Some(server) = server {
                let _ = server.await;
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ListenerState> {
        lock(&self.state)
    }

    /// A listener on a socket the test bound itself: the product bind
    /// (`start`) is behind the closed OAuth gate.
    #[cfg(test)]
    pub(crate) fn listening_for_test(listener: std::net::TcpListener) -> Self {
        let auth_code_listener = Self::new(None);
        auth_code_listener.listen_on_for_test(listener);
        auth_code_listener
    }

    /// Listens on a socket the test bound itself, in place of `start`.
    #[cfg(test)]
    pub(crate) fn listen_on_for_test(&self, listener: std::net::TcpListener) -> u16 {
        self.listen_on(listener).unwrap()
    }

    /// Whether `close` has run: no socket, no server, nothing to settle.
    #[cfg(test)]
    pub(crate) fn is_closed_for_test(&self) -> bool {
        let closed = {
            let state = self.lock();
            state.closed && state.settle.is_none()
        };
        closed && lock(&self.listener).is_none() && lock(&self.server).is_none()
    }
}

impl Drop for AuthCodeListener {
    /// The server stops with its owner; `close` is the path that also answers
    /// a pending connection.
    fn drop(&mut self) {
        if let Some(server) = lock(&self.server).take() {
            server.abort();
        }
    }
}

/// Maps to: CC `:111-123` `handleErrorRedirect`: sends the browser to the
/// Claude.ai success page (CC's TODO: no error page yet).
async fn handle_error_redirect(state: &Mutex<ListenerState>) {
    let pending = take_error_redirect(&mut lock(state));
    if let Some(pending) = pending {
        error_redirect(pending).await;
    }
}

/// The pending response with the page `handleErrorRedirect` sends it to.
fn take_error_redirect(state: &mut ListenerState) -> Option<(TcpStream, String)> {
    let config = crate::constants::oauth::get_oauth_config().ok()?;
    let response = state.pending_response.take()?;
    Some((response, config.claude_ai_success_url))
}

/// `handleErrorRedirect` from the taken response: the event logged now, as CC
/// does it synchronously, and the write returned.
fn error_redirect(
    (response, error_url): (TcpStream, String),
) -> impl std::future::Future<Output = ()> + Send + 'static {
    crate::services::analytics::log_event(
        "tengu_oauth_automatic_redirect_error",
        serde_json::json!({}),
    );
    async move { redirect(response, &error_url).await }
}

/// `close`'s part under the state lock: no further request is handled, the
/// authorization is left unsettled, and the pending response is taken for
/// the error redirect.
fn close_state(state: &mut ListenerState) -> Option<(TcpStream, String)> {
    state.closed = true;
    state.settle = None;
    take_error_redirect(state)
}

/// CC `resolve` / `reject` (`:183-197`), taken: only the first settlement
/// counts, and once one is taken a paste is refused
/// (`AuthCodeListener::close_unless_settled`).
fn take_settle(state: &mut ListenerState) -> Option<Settle> {
    let settle = state.settle.take();
    if settle.is_some() {
        state.settled = true;
    }
    settle
}

/// The server, CC's `request` and `error` handlers (`:127-128`). Each
/// connection is answered in a task of the set, which goes with the server.
/// An aborted or reset connection is skipped, as libuv skips it; any other
/// accept failure is the server's `error`.
async fn serve(
    listener: std::net::TcpListener,
    callback_path: String,
    state: Arc<Mutex<ListenerState>>,
) {
    let listener = match TcpListener::from_std(listener) {
        Ok(listener) => listener,
        Err(error) => return handle_error(&state, error).await,
    };
    let mut connections = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let (callback_path, state) = (callback_path.clone(), Arc::clone(&state));
                    connections.spawn(async move {
                        handle_redirect(stream, &callback_path, &state).await;
                    });
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::ConnectionAborted
                            | std::io::ErrorKind::ConnectionReset
                    ) => {}
                Err(error) => return handle_error(&state, error).await,
            },
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

/// Maps to: CC `:177-181` `handleError`: logged, the listener closed (no
/// further request handled, a pending response gets the error redirect, the
/// server stops — the caller returns), the authorization rejected. CC's
/// `close` leaves the rejecter in place, so the rejection is taken first.
async fn handle_error(state: &Mutex<ListenerState>, error: std::io::Error) {
    crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
    let (settle, pending) = {
        let mut listener_state = lock(state);
        let settle = take_settle(&mut listener_state);
        (settle, close_state(&mut listener_state))
    };
    if let Some(pending) = pending {
        error_redirect(pending).await;
    }
    if let Some(settle) = settle {
        let _ = settle.send(Err(error.into()));
    }
}

/// Maps to: CC `:134-150` `handleRedirect`: `new URL(req.url, 'http://' +
/// (req.headers.host || 'localhost'))`; a path other than the callback path
/// is a 404, otherwise the code and state (`searchParams.get`) go to
/// `validateAndRespond`. The request is read as Node's server reads it
/// before the handler runs (`utils/node_http.rs`), which answers a head it
/// cannot read by itself.
async fn handle_redirect(mut stream: TcpStream, callback_path: &str, state: &Mutex<ListenerState>) {
    let Some(request) = crate::utils::node_http::read_request(&mut stream).await else {
        return;
    };
    let host = request.host().filter(|host| !host.is_empty());
    let base = format!("http://{}", host.unwrap_or("localhost"));
    let Some(parsed_url) = url::Url::parse(&base)
        .ok()
        .and_then(|base| base.join(request.url()).ok())
    else {
        return;
    };
    if lock(state).closed {
        // `close` removed CC's request handler.
        return;
    }
    if parsed_url.path() != callback_path {
        let _ = respond(&mut stream, "404 Not Found", "").await;
        return;
    }
    let search_param = |key: &str| {
        parsed_url
            .query_pairs()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.into_owned())
    };
    validate_and_respond(search_param("code"), search_param("state"), stream, state).await;
}

/// Maps to: CC `:152-175` `validateAndRespond`. An empty code is missing, as
/// CC's `!authCode` reads it.
///
/// CC handles the request in one synchronous call, so it is decided — the
/// connection kept or the 400 chosen, the settlement taken — in one critical
/// section, which a paste or `close` cannot split; a request `close`
/// overtook is not handled. The 400 is written, then the rejection sent, in
/// CC's order.
async fn validate_and_respond(
    auth_code: Option<String>,
    request_state: Option<String>,
    stream: TcpStream,
    state: &Mutex<ListenerState>,
) {
    let mut stream = Some(stream);
    let (settle, outcome) = {
        let mut listener_state = lock(state);
        if listener_state.closed {
            return;
        }
        let outcome = match auth_code.filter(|code| !code.is_empty()) {
            None => Err((
                "Authorization code not found",
                "No authorization code received",
            )),
            Some(_) if request_state != listener_state.expected_state => {
                Err(("Invalid state parameter", "Invalid state parameter"))
            }
            Some(auth_code) => {
                // Stored for the later redirect (`:171-172`).
                listener_state.pending_response = stream.take();
                Ok(auth_code)
            }
        };
        (take_settle(&mut listener_state), outcome)
    };
    let result = match outcome {
        Ok(auth_code) => Ok(auth_code),
        Err((body, message)) => {
            if let Some(mut stream) = stream {
                let _ = respond(&mut stream, "400 Bad Request", body).await;
            }
            Err(anyhow::anyhow!(message))
        }
    };
    if let Some(settle) = settle {
        let _ = settle.send(result);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

async fn respond(stream: &mut TcpStream, status: &str, body: &str) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

/// CC `res.writeHead(302, { Location })` then `res.end()`.
async fn redirect(mut stream: TcpStream, location: &str) {
    let response = format!(
        "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt as _;

    fn bound() -> AuthCodeListener {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        AuthCodeListener::listening_for_test(listener)
    }

    /// Runs `test` on a runtime of its own, the server on the process runtime.
    fn run(test: impl std::future::Future<Output = ()>) {
        crate::utils::process_runtime::initialize_test_process_runtime();
        tokio::runtime::Runtime::new().unwrap().block_on(test);
    }

    /// Sends `GET <target>` and keeps the connection.
    async fn send(port: u16, target: &str) -> TcpStream {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let request = format!("GET {target} HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        stream
    }

    async fn read_all(mut stream: TcpStream) -> String {
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }

    fn location(url: &str) -> String {
        format!("Location: {url}\r\n")
    }

    /// Node's server reads a request before `handleRedirect` sees it
    /// (`utils/node_http.rs`): a callback whose head is cut short gets
    /// Node's 400 and settles nothing, nor does one whose head passes the
    /// size limit (431); the next whole callback takes the code.
    #[test]
    fn a_callback_cut_short_is_refused_before_the_handler() {
        run(async {
            let listener = bound();
            let port = listener.get_port();
            let (sent, received) = tokio::sync::oneshot::channel();
            let code = listener
                .wait_for_authorization("st", async move {
                    let raw = |request: String| async move {
                        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                        stream.write_all(request.as_bytes()).await.unwrap();
                        stream.shutdown().await.unwrap();
                        read_all(stream).await
                    };
                    let cut = raw(format!(
                        "GET /callback?code=cut&state=st HTTP/1.1\r\nHost: localhost:{port}\r\n"
                    ))
                    .await;
                    let long = raw(format!(
                        "GET /callback?code=long&state=st HTTP/1.1\r\nHost: localhost:{port}\r\nX: {}\r\n\r\n",
                        "a".repeat(16 * 1024)
                    ))
                    .await;
                    let callback = send(port, "/callback?code=whole&state=st").await;
                    let _ = sent.send((cut, long, callback));
                })
                .await
                .unwrap();
            assert_eq!(code, "whole");
            let (cut, long, _callback) = received.await.unwrap();
            assert_eq!(cut, "HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n");
            assert_eq!(
                long,
                "HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n\r\n"
            );
            listener.close().await;
        });
    }

    /// CC `start` binds a callback listener: an outlet of the OAuth gate.
    #[test]
    fn starting_is_closed_by_the_oauth_gate() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let error = AuthCodeListener::new(None).start(None).unwrap_err();
        assert!(error.is::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>());
    }

    /// A request elsewhere is a 404 and settles nothing; the callback with the
    /// code and the expected state takes the authorization and keeps the
    /// connection, which the success redirect answers with the Claude.ai page
    /// for Claude.ai scopes.
    #[test]
    fn a_valid_callback_takes_the_code_and_waits_for_the_success_redirect() {
        run(async {
            let listener = bound();
            let port = listener.get_port();
            let (sent, received) = tokio::sync::oneshot::channel();
            let code = listener
                .wait_for_authorization("st+x", async move {
                    let not_found = read_all(send(port, "/favicon.ico").await).await;
                    let callback = send(port, "/callback?code=the%20code&state=st%2Bx").await;
                    let _ = sent.send((not_found, callback));
                })
                .await
                .unwrap();
            assert_eq!(code, "the code");
            let (not_found, callback) = received.await.unwrap();
            assert!(not_found.starts_with("HTTP/1.1 404"), "{not_found}");
            assert!(listener.has_pending_response());

            listener
                .handle_success_redirect(&["user:inference".to_string()])
                .await;
            let response = read_all(callback).await;
            let config = crate::constants::oauth::get_oauth_config().unwrap();
            assert!(response.starts_with("HTTP/1.1 302"), "{response}");
            assert!(
                response.contains(&location(&config.claude_ai_success_url)),
                "{response}"
            );
            assert!(!listener.has_pending_response());
            listener.close().await;
        });
    }

    /// Console scopes get the Console success page.
    #[test]
    fn console_scopes_get_the_console_success_page() {
        run(async {
            let listener = bound();
            let port = listener.get_port();
            let (sent, received) = tokio::sync::oneshot::channel();
            listener
                .wait_for_authorization("s", async move {
                    let _ = sent.send(send(port, "/callback?code=c&state=s").await);
                })
                .await
                .unwrap();
            let callback = received.await.unwrap();
            listener
                .handle_success_redirect(&["org:create_api_key".to_string()])
                .await;
            let config = crate::constants::oauth::get_oauth_config().unwrap();
            let response = read_all(callback).await;
            assert!(
                response.contains(&location(&config.console_success_url)),
                "{response}"
            );
            listener.close().await;
        });
    }

    /// No code — or an empty one — is a 400 with CC's body, rejecting the
    /// authorization.
    #[test]
    fn a_callback_without_a_code_rejects() {
        run(async {
            let listener = bound();
            let port = listener.get_port();
            let (sent, received) = tokio::sync::oneshot::channel();
            let error = listener
                .wait_for_authorization("s", async move {
                    let _ = sent.send(read_all(send(port, "/callback?code=&state=s").await).await);
                })
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "No authorization code received");
            let response = received.await.unwrap();
            assert!(response.starts_with("HTTP/1.1 400"), "{response}");
            assert!(
                response.ends_with("Authorization code not found"),
                "{response}"
            );
            assert!(!listener.has_pending_response());
            listener.close().await;
        });
    }

    /// Another state is a 400 with CC's body, rejecting the authorization.
    #[test]
    fn a_callback_with_another_state_rejects() {
        run(async {
            let listener = bound();
            let port = listener.get_port();
            let (sent, received) = tokio::sync::oneshot::channel();
            let error = listener
                .wait_for_authorization("expected", async move {
                    let target = "/callback?code=c&state=forged";
                    let _ = sent.send(read_all(send(port, target).await).await);
                })
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), "Invalid state parameter");
            let response = received.await.unwrap();
            assert!(response.ends_with("Invalid state parameter"), "{response}");
            listener.close().await;
        });
    }

    /// Only the first settlement counts: a request without a code after the
    /// authorization is taken is answered with a 400 and leaves the pending
    /// connection, which the redirect still answers.
    #[test]
    fn only_the_first_settlement_counts() {
        run(async {
            let listener = bound();
            let port = listener.get_port();
            let (sent, received) = tokio::sync::oneshot::channel();
            let code = listener
                .wait_for_authorization("s", async move {
                    let _ = sent.send(send(port, "/callback?code=first&state=s").await);
                })
                .await
                .unwrap();
            assert_eq!(code, "first");
            let callback = received.await.unwrap();
            let late = read_all(send(port, "/callback?state=s").await).await;
            assert!(late.starts_with("HTTP/1.1 400"), "{late}");
            assert!(listener.has_pending_response());
            listener
                .handle_success_redirect(&["user:inference".to_string()])
                .await;
            assert!(read_all(callback).await.starts_with("HTTP/1.1 302"));
            listener.close().await;
        });
    }

    /// A connection that never sends its request does not hold up the
    /// callback: each connection is answered on its own, as Node's server
    /// does.
    #[test]
    fn an_idle_connection_does_not_hold_up_the_callback() {
        run(async {
            let listener = bound();
            let port = listener.get_port();
            let (sent, received) = tokio::sync::oneshot::channel();
            let code = listener
                .wait_for_authorization("s", async move {
                    let idle = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                    let callback = send(port, "/callback?code=c&state=s").await;
                    let _ = sent.send((idle, callback));
                })
                .await
                .unwrap();
            assert_eq!(code, "c");
            drop(received.await.unwrap());
            listener.close().await;
        });
    }

    /// Closing with a pending response sends the error redirect (CC's
    /// Claude.ai success page) first, then the server stops: the port no
    /// longer takes connections.
    #[test]
    fn closing_sends_the_error_redirect_and_stops_the_server() {
        run(async {
            let listener = bound();
            let port = listener.get_port();
            let (sent, received) = tokio::sync::oneshot::channel();
            listener
                .wait_for_authorization("s", async move {
                    let _ = sent.send(send(port, "/callback?code=c&state=s").await);
                })
                .await
                .unwrap();
            let callback = received.await.unwrap();
            listener.close().await;
            let config = crate::constants::oauth::get_oauth_config().unwrap();
            let response = read_all(callback).await;
            assert!(
                response.contains(&location(&config.claude_ai_success_url)),
                "{response}"
            );
            let refused = TcpStream::connect(("127.0.0.1", port)).await.unwrap_err();
            assert_eq!(refused.kind(), std::io::ErrorKind::ConnectionRefused);
        });
    }

    /// A valid callback that `close` overtook — its connection task past the
    /// request when the server was aborted — is not handled, as no handler
    /// runs after CC's `removeAllListeners`: nothing is kept for a redirect.
    #[test]
    fn a_request_close_overtook_is_not_handled() {
        run(async {
            let listener = bound();
            let authorization = listener.wait_for_authorization("s", async {});
            let other = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let browser = TcpStream::connect(other.local_addr().unwrap())
                .await
                .unwrap();
            let (stream, _) = other.accept().await.unwrap();
            listener.close().await;
            validate_and_respond(
                Some("c".to_string()),
                Some("s".to_string()),
                stream,
                &listener.state,
            )
            .await;
            assert!(!listener.has_pending_response());
            drop((browser, authorization));
        });
    }
}
