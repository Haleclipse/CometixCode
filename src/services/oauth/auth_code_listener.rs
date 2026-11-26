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
//! Deviations, each where it happens: a request target that does not parse is
//! dropped without a response (CC's `new URL` throws in the request handler);
//! a later valid callback replaces the pending connection, closing the earlier
//! one (CC leaves it open); dropping the listener stops the server without the
//! error redirect `close` sends.

use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

/// The authorization's settlement, CC's `promiseResolver` / `promiseRejecter`.
type Settle = tokio::sync::oneshot::Sender<anyhow::Result<String>>;

#[derive(Default)]
struct ListenerState {
    /// CC `expectedState`, for CSRF protection.
    expected_state: Option<String>,
    settle: Option<Settle>,
    /// CC `pendingResponse`: the valid callback's connection, answered by the
    /// success or error redirect.
    pending_response: Option<TcpStream>,
}

/// Maps to: CC `auth-code-listener.ts:18-211` `AuthCodeListener`.
pub struct AuthCodeListener {
    callback_path: String,
    port: u16,
    /// Bound by `start`; the server task registers it with the process
    /// runtime, so it does not depend on the runtime `start` ran on.
    listener: Option<std::net::TcpListener>,
    state: Arc<Mutex<ListenerState>>,
    server: Option<tokio::task::JoinHandle<()>>,
}

impl AuthCodeListener {
    /// Maps to: CC `:27-30` `constructor(callbackPath = '/callback')`.
    pub fn new(callback_path: Option<&str>) -> Self {
        Self {
            callback_path: callback_path.unwrap_or("/callback").to_string(),
            port: 0,
            listener: None,
            state: Arc::default(),
            server: None,
        }
    }

    /// Maps to: CC `:37-52` `start`: listens on `localhost` at `port`, or at
    /// one the OS assigns, and returns it. The bind is a closed outlet of the
    /// user-authorized L2 OAuth gate.
    pub fn start(&mut self, port: Option<u16>) -> anyhow::Result<u16> {
        if !crate::constants::oauth::OAUTH_CREDENTIAL_SIDE_EFFECTS_ENABLED {
            return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
        }
        let listener = std::net::TcpListener::bind(("localhost", port.unwrap_or(0)))
            .map_err(|error| anyhow::anyhow!("Failed to start OAuth callback server: {error}"))?;
        self.listen_on(listener).map_err(Into::into)
    }

    fn listen_on(&mut self, listener: std::net::TcpListener) -> std::io::Result<u16> {
        listener.set_nonblocking(true)?;
        self.port = listener.local_addr()?.port();
        self.listener = Some(listener);
        Ok(self.port)
    }

    /// Maps to: CC `:54-56` `getPort`.
    pub fn get_port(&self) -> u16 {
        self.port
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
    /// `on_ready` is not given the caller's async context (PORTING A5): CC's
    /// callers (`ConsoleOAuthFlow`, `auth login`, `claude_authenticate`) are
    /// not on an agent chain.
    pub fn wait_for_authorization<F>(
        &mut self,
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
            if let Some(listener) = self.listener.take() {
                let callback_path = self.callback_path.clone();
                let shared = Arc::clone(&self.state);
                self.server = Some(runtime.spawn(serve(listener, callback_path, shared)));
            }
            runtime.spawn(on_ready);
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

    /// Maps to: CC `:199-210` `close`: a pending response gets the error
    /// redirect, then the server stops (awaited, so its port is closed when
    /// this returns) and the authorization is left unsettled.
    pub async fn close(&mut self) {
        handle_error_redirect(&self.state).await;
        self.lock().settle = None;
        if let Some(server) = self.server.take() {
            server.abort();
            let _ = server.await;
        }
        self.listener = None;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ListenerState> {
        lock(&self.state)
    }

    /// A listener on a socket the test bound itself: the product bind
    /// (`start`) is behind the closed OAuth gate.
    #[cfg(test)]
    pub(crate) fn listening_for_test(listener: std::net::TcpListener) -> Self {
        let mut auth_code_listener = Self::new(None);
        auth_code_listener.listen_on(listener).unwrap();
        auth_code_listener
    }
}

impl Drop for AuthCodeListener {
    /// The server stops with its owner; `close` is the path that also answers
    /// a pending connection.
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            server.abort();
        }
    }
}

/// Maps to: CC `:111-123` `handleErrorRedirect`: sends the browser to the
/// Claude.ai success page (CC's TODO: no error page yet).
async fn handle_error_redirect(state: &Mutex<ListenerState>) {
    let Ok(config) = crate::constants::oauth::get_oauth_config() else {
        return;
    };
    let Some(response) = lock(state).pending_response.take() else {
        return;
    };
    redirect(response, &config.claude_ai_success_url).await;
    crate::services::analytics::log_event(
        "tengu_oauth_automatic_redirect_error",
        serde_json::json!({}),
    );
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

/// Maps to: CC `:177-181` `handleError`: logged, the listener closed (a
/// pending response gets the error redirect, the server stops — the caller
/// returns), the authorization rejected.
async fn handle_error(state: &Mutex<ListenerState>, error: std::io::Error) {
    crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
    handle_error_redirect(state).await;
    settle(state, Err(error.into()));
}

/// Maps to: CC `:134-150` `handleRedirect`: `new URL(req.url, 'http://' +
/// host)`; a path other than the callback path is a 404, otherwise the code
/// and state (`searchParams.get`) go to `validateAndRespond`.
async fn handle_redirect(mut stream: TcpStream, callback_path: &str, state: &Mutex<ListenerState>) {
    let Some((target, host)) = read_request_head(&mut stream).await else {
        return;
    };
    let base = format!("http://{}", host.as_deref().unwrap_or("localhost"));
    let Some(parsed_url) = url::Url::parse(&base)
        .ok()
        .and_then(|base| base.join(&target).ok())
    else {
        return;
    };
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
async fn validate_and_respond(
    auth_code: Option<String>,
    request_state: Option<String>,
    mut stream: TcpStream,
    state: &Mutex<ListenerState>,
) {
    let Some(auth_code) = auth_code.filter(|code| !code.is_empty()) else {
        let body = "Authorization code not found";
        let _ = respond(&mut stream, "400 Bad Request", body).await;
        let error = anyhow::anyhow!("No authorization code received");
        settle(state, Err(error));
        return;
    };
    let expected = lock(state).expected_state.clone();
    if request_state != expected {
        let _ = respond(&mut stream, "400 Bad Request", "Invalid state parameter").await;
        settle(state, Err(anyhow::anyhow!("Invalid state parameter")));
        return;
    }
    // Stored for the later redirect (`:171-172`).
    lock(state).pending_response = Some(stream);
    settle(state, Ok(auth_code));
}

/// CC `resolve` / `reject` (`:183-197`): only the first settlement counts.
fn settle(state: &Mutex<ListenerState>, result: anyhow::Result<String>) {
    let settle = lock(state).settle.take();
    if let Some(settle) = settle {
        let _ = settle.send(result);
    }
}

fn lock(state: &Mutex<ListenerState>) -> std::sync::MutexGuard<'_, ListenerState> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The request line's target and the `Host` header of one HTTP request head.
async fn read_request_head(stream: &mut TcpStream) -> Option<(String, Option<String>)> {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    while !buffer.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 || buffer.len() > 64 * 1024 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let head = String::from_utf8_lossy(&buffer);
    let mut lines = head.split("\r\n");
    let target = lines.next()?.split_whitespace().nth(1)?.to_string();
    let host = lines
        .take_while(|line| !line.is_empty())
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("host")
                .then(|| value.trim().to_string())
        })
        .filter(|host| !host.is_empty());
    Some((target, host))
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

    /// CC `start` binds a callback listener: a closed outlet of the OAuth gate.
    #[test]
    fn starting_is_closed_by_the_oauth_gate() {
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
            let mut listener = bound();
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
            let mut listener = bound();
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
            let mut listener = bound();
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
            let mut listener = bound();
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
            let mut listener = bound();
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
            let mut listener = bound();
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
            let mut listener = bound();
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
}
