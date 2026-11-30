//! OAuth service owners mirrored from CC `services/oauth/`.
//!
//! This file is CC `index.ts`, the module's root as `policy_limits/mod.rs` is
//! `policyLimits/index.ts`: the `OAuthService` login flow. `client.ts`,
//! `crypto.ts`, `getOauthProfile.ts` and `auth-code-listener.ts` are ported
//! beside it: the authorize URL, the code exchange, the token refresh with
//! its profile enrichment, the profile, roles and stored account, and the
//! API key. The CLI handlers' token installation is
//! `cli/handlers/auth.rs` (`installOAuthTokens`).
//! The final OAuth credential side effects sit behind the single
//! user-authorized L2 constant in `constants/oauth.rs`, checked at their
//! source-owned outlets: open in the builds that ship, and closing every one
//! of them when set to `false`.

pub mod auth_code_listener;
pub mod client;
pub mod crypto;
pub mod get_oauth_profile;

use crate::utils::auth::{ClaudeAiOAuthTokensSnapshot, TokenAccount};
use auth_code_listener::AuthCodeListener;
use std::sync::{Arc, Mutex};

/// The options of CC `startOAuthFlow` (`index.ts:34-48`).
#[derive(Clone, Debug, Default)]
pub struct StartOAuthFlowOptions {
    pub login_with_claude_ai: bool,
    pub inference_only: bool,
    pub expires_in: Option<u64>,
    pub org_uuid: Option<String>,
    pub login_hint: Option<String>,
    pub login_method: Option<String>,
    /// Don't call openBrowser(). Caller takes both URLs via authURLHandler
    /// and decides how/where to open them. Used by the SDK control protocol
    /// (claude_authenticate) where the SDK client owns the user's display,
    /// not this process.
    pub skip_browser_open: bool,
}

#[derive(Default)]
struct OAuthServiceState {
    auth_code_listener: Option<Arc<AuthCodeListener>>,
    port: Option<u16>,
    manual_auth_code_resolver: Option<futures::channel::oneshot::Sender<String>>,
}

/// Maps to: CC `services/oauth/index.ts:21-198` `OAuthService`, the OAuth 2.0
/// authorization code flow with PKCE. The authorization code comes either
/// from the browser's redirect to the localhost listener, or from the user
/// pasting it (non-browser environments).
///
/// Its flow awaits while manual input and cleanup act on the same service, so
/// the methods take `&self`; a caller that spawns the flow holds the service
/// in an `Arc`.
pub struct OAuthService {
    code_verifier: String,
    state: Mutex<OAuthServiceState>,
}

impl Default for OAuthService {
    fn default() -> Self {
        Self::new()
    }
}

impl OAuthService {
    /// Maps to: CC `:28-30` `constructor`: one code verifier for the service,
    /// whichever flows it starts.
    pub fn new() -> Self {
        Self {
            code_verifier: crypto::generate_code_verifier(),
            state: Mutex::default(),
        }
    }

    /// Maps to: CC `:32-132` `startOAuthFlow`:
    /// - a new callback listener, started;
    /// - the PKCE challenge, the state, and the manual and automatic
    ///   authorize URLs;
    /// - the authorization code, manual or automatic, once the listener is
    ///   ready: then `auth_url_handler` gets the manual URL and the browser
    ///   opens the automatic one, or with `skip_browser_open` the handler
    ///   gets both;
    /// - the code exchanged for tokens (the manual redirect unless the
    ///   listener holds the browser's request), the profile fetched, the
    ///   browser sent to the success page, the tokens formatted — or, on a
    ///   failure, the browser sent to the error page;
    /// - the listener closed.
    ///
    /// As in CC, a listener that fails to start, an authorize URL that
    /// cannot be built and an authorization the listener rejects end the
    /// flow before the closing `finally`, the listener left to `cleanup`.
    ///
    /// Differences a caller must know:
    /// - CC's promise runs to its end whoever awaits it; this future, dropped
    ///   midway, skips the error redirect and the close, so a caller that
    ///   drops it calls `cleanup`, as CC's callers do when they unmount or
    ///   start over.
    /// - The closing `finally` waits for the redirect's write and the server's
    ///   end, where CC's synchronous `close()` returns at once; the flow ends
    ///   with the port closed.
    /// - CC's `authURLHandler` may reject, and `openBrowser` then is not
    ///   called; this handler cannot fail. No 2.1.88 handler rejects.
    pub async fn start_oauth_flow<H, F>(
        &self,
        auth_url_handler: H,
        options: StartOAuthFlowOptions,
    ) -> anyhow::Result<ClaudeAiOAuthTokensSnapshot>
    where
        H: FnOnce(String, Option<String>) -> F + Send + 'static,
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        // Create OAuth callback listener and start it
        let listener = Arc::new(AuthCodeListener::new(None));
        self.lock().auth_code_listener = Some(Arc::clone(&listener));
        let port = start_listener(&listener)?;
        self.lock().port = Some(port);

        // Generate PKCE values and state
        let code_challenge = crypto::generate_code_challenge(&self.code_verifier);
        let state = crypto::generate_state();

        // Build auth URLs for both automatic and manual flows
        let opts = |is_manual| client::BuildAuthUrlOptions {
            code_challenge: &code_challenge,
            state: &state,
            port,
            is_manual,
            login_with_claude_ai: options.login_with_claude_ai,
            inference_only: options.inference_only,
            org_uuid: options.org_uuid.as_deref(),
            login_hint: options.login_hint.as_deref(),
            login_method: options.login_method.as_deref(),
        };
        let manual_flow_url = client::build_auth_url(&opts(true))?;
        let automatic_flow_url = client::build_auth_url(&opts(false))?;

        // Wait for either automatic or manual auth code
        let skip_browser_open = options.skip_browser_open;
        let authorization_code = self
            .wait_for_authorization_code(&listener, &state, async move {
                if skip_browser_open {
                    // Hand both URLs to the caller. The automatic one still
                    // works if the caller opens it on the same host (localhost
                    // listener is running); the manual one works from anywhere.
                    auth_url_handler(manual_flow_url, Some(automatic_flow_url)).await;
                } else {
                    auth_url_handler(manual_flow_url, None).await; // Show manual option to user
                    let _ = crate::utils::browser::open_browser(&automatic_flow_url).await; // Try automatic flow
                }
            })
            .await?;

        // Check if the automatic flow is still active (has a pending response)
        let is_automatic_flow = self
            .listener()
            .is_some_and(|listener| listener.has_pending_response());
        crate::services::analytics::log_event(
            "tengu_oauth_auth_code_received",
            serde_json::json!({ "automatic": is_automatic_flow }),
        );

        let result: anyhow::Result<ClaudeAiOAuthTokensSnapshot> = async {
            // Exchange authorization code for tokens
            let port = self.lock().port.unwrap_or_default(); // CC `this.port!`
            let token_response = client::exchange_code_for_tokens(
                &authorization_code,
                &state,
                &self.code_verifier,
                port,
                !is_automatic_flow, // Pass isManual=true if it's NOT automatic flow
                options.expires_in,
            )
            .await?;

            // Fetch profile info (subscription type and rate limit tier) for the
            // returned OAuthTokens. Logout and account storage are handled by the
            // caller (installOAuthTokens in auth.ts).
            let profile_info = client::fetch_profile_info(
                token_response.access_token.as_deref().unwrap_or_default(),
            )
            .await;

            // Handle success redirect for automatic flow
            if is_automatic_flow {
                let scopes = client::parse_scopes(token_response.scope.as_deref());
                if let Some(listener) = self.listener() {
                    listener.handle_success_redirect(&scopes).await;
                }
            }

            Ok(format_tokens(
                &token_response,
                profile_info.subscription_type,
                profile_info.rate_limit_tier,
                profile_info.raw_profile,
                client::now_ms(),
            ))
        }
        .await;

        // If we have a pending response, send an error redirect before closing
        if result.is_err()
            && is_automatic_flow
            && let Some(listener) = self.listener()
        {
            listener.handle_error_redirect().await;
        }
        // Always cleanup
        if let Some(listener) = self.listener() {
            listener.close().await;
        }
        result
    }

    /// Maps to: CC `:134-154` `waitForAuthorizationCode`: the code pasted by
    /// the user or the listener's authorization, whichever comes first. The
    /// listener's settlement forgets the manual resolver; a resolver dropped
    /// unused (by `cleanup`) never settles, as CC's.
    async fn wait_for_authorization_code<F>(
        &self,
        listener: &AuthCodeListener,
        state: &str,
        on_ready: F,
    ) -> anyhow::Result<String>
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let (resolver, manual) = futures::channel::oneshot::channel();
        // Set up manual auth code resolver
        self.lock().manual_auth_code_resolver = Some(resolver);

        // Start automatic flow
        let automatic = listener.wait_for_authorization(state, on_ready);
        let manual = async {
            match manual.await {
                Ok(authorization_code) => authorization_code,
                Err(_) => std::future::pending().await,
            }
        };
        // At most one side settles: a paste closes an unsettled listener,
        // and a settled listener refuses the paste
        // (`AuthCodeListener::close_unless_settled`).
        tokio::select! {
            authorization_code = manual => Ok(authorization_code),
            authorization = automatic => {
                self.lock().manual_auth_code_resolver = None;
                authorization
            }
        }
    }

    /// Maps to: CC `:157-167` `handleManualAuthCodeInput`: the code the user
    /// pasted, when the flow is waiting for one; the listener is closed, as
    /// manual input was used. `state` is not checked, as in CC.
    ///
    /// CC's resolver is already forgotten once the listener has settled (its
    /// `.then` runs in the microtask after), so a paste then does nothing;
    /// here the listener decides that under its own lock, and closes itself
    /// otherwise before the code is handed over, so the flow resumes with no
    /// browser request pending, as in CC.
    pub fn handle_manual_auth_code_input(&self, authorization_code: &str, _state: &str) {
        let (resolver, listener) = {
            let mut state = self.lock();
            let Some(resolver) = state.manual_auth_code_resolver.take() else {
                return;
            };
            (resolver, state.auth_code_listener.clone())
        };
        // Close the auth code listener since manual input was used
        if let Some(listener) = listener {
            let Some(rest) = listener.close_unless_settled() else {
                return;
            };
            detach(rest);
        }
        let _ = resolver.send(authorization_code.to_string());
    }

    /// Maps to: CC `:194-197` `cleanup`: the listener closed (the local
    /// server) and the manual resolver forgotten.
    pub fn cleanup(&self) {
        let listener = {
            let mut state = self.lock();
            state.manual_auth_code_resolver = None;
            state.auth_code_listener.clone()
        };
        if let Some(listener) = listener {
            detach(listener.close());
        }
    }

    fn listener(&self) -> Option<Arc<AuthCodeListener>> {
        self.lock().auth_code_listener.clone()
    }

    /// The flow's listener, for tests of a caller's cleanup.
    #[cfg(test)]
    pub(crate) fn listener_for_test(&self) -> Option<Arc<AuthCodeListener>> {
        self.listener()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, OAuthServiceState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Maps to: CC `:169-191` `formatTokens`: `expiresAt` is `Date.now() +
/// expires_in * 1000`, `expires_in` coerced as JS does (`null` is 0, so the
/// tokens expire now; absent or unreadable is NaN, no expiry here, which
/// `saveOAuthTokensIfNeeded` does not save), the scopes parsed, and the token
/// account when the response names one.
fn format_tokens(
    response: &client::OAuthTokenExchangeResponse,
    subscription_type: Option<String>,
    rate_limit_tier: Option<String>,
    profile: Option<get_oauth_profile::OAuthProfileResponse>,
    now: f64,
) -> ClaudeAiOAuthTokensSnapshot {
    ClaudeAiOAuthTokensSnapshot {
        access_token: response.access_token.clone().unwrap_or_default(),
        refresh_token: response.refresh_token.clone(),
        expires_at: response
            .expires_in
            .as_ref()
            .map(crate::utils::zod::js_to_number)
            .map(|expires_in| now + expires_in * 1000.0)
            .filter(|expires_at| expires_at.is_finite() && *expires_at >= 0.0)
            .map(|expires_at| expires_at as u64),
        scopes: client::parse_scopes(response.scope.as_deref()),
        subscription_type,
        rate_limit_tier,
        profile,
        token_account: response.account.as_ref().map(|account| TokenAccount {
            uuid: account.uuid.clone(),
            email_address: account.email_address.clone(),
            organization_uuid: response
                .organization
                .as_ref()
                .and_then(|organization| organization.uuid.clone()),
        }),
    }
}

/// The rest of a synchronous CC `close()` — the error redirect's write and the
/// server's end, which Node finishes on its loop — on the process runtime, in
/// the caller's stores (PORTING.md A5). Without a process runtime no server
/// ever ran, so there is nothing left to do.
fn detach(rest: impl std::future::Future<Output = ()> + Send + 'static) {
    if let Some(runtime) = crate::utils::process_runtime::runtime_handle_for_detached_work() {
        runtime.spawn(crate::utils::process_runtime::AsyncContextSnapshot::capture().scope(rest));
    }
}

#[cfg(test)]
static TEST_LISTENER_SOCKETS: Mutex<std::collections::VecDeque<std::net::TcpListener>> =
    Mutex::new(std::collections::VecDeque::new());

/// Queues a socket the test bound for the next flow's listener. The queue is
/// process-wide, which only nextest's process per test makes safe.
#[cfg(test)]
pub(crate) fn queue_listener_socket_for_test(socket: std::net::TcpListener) {
    TEST_LISTENER_SOCKETS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push_back(socket);
}

/// `this.authCodeListener.start()` (`:52`). The bind is an outlet of the L2
/// OAuth gate; a test may hand the flow a socket it bound itself.
fn start_listener(listener: &AuthCodeListener) -> anyhow::Result<u16> {
    #[cfg(test)]
    if let Some(socket) = TEST_LISTENER_SOCKETS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .pop_front()
    {
        return Ok(listener.listen_on_for_test(socket));
    }
    listener.start(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    /// Runs `test` on a runtime of its own, the listener on the process
    /// runtime.
    fn run(test: impl std::future::Future<Output = ()>) {
        crate::utils::process_runtime::initialize_test_process_runtime();
        tokio::runtime::Runtime::new().unwrap().block_on(test);
    }

    /// Binds a socket for the next flow's listener and returns its port.
    fn queue_socket() -> u16 {
        let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        queue_listener_socket_for_test(socket);
        port
    }

    fn query(url: &str, key: &str) -> Option<String> {
        url::Url::parse(url)
            .unwrap()
            .query_pairs()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.into_owned())
    }

    fn events_logged() -> usize {
        crate::services::analytics::queued_events_for_test().len()
    }

    /// The OAuth events logged from `from` on.
    fn oauth_events(from: usize) -> Vec<(String, serde_json::Value)> {
        crate::services::analytics::queued_events_for_test()
            .into_iter()
            .skip(from)
            .filter(|(event, _)| event.starts_with("tengu_oauth"))
            .collect()
    }

    fn last_exchange_body() -> serde_json::Value {
        client::LAST_EXCHANGE_BODY
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap()
    }

    /// The exchange carries the code, the URL's state, and the verifier whose
    /// challenge the URL sent.
    fn assert_exchanged(code: &str, url: &str) {
        let body = last_exchange_body();
        assert_eq!(body["code"], code);
        assert_eq!(body["state"].as_str(), query(url, "state").as_deref());
        let verifier = body["code_verifier"].as_str().unwrap();
        assert_eq!(
            Some(crypto::generate_code_challenge(verifier)),
            query(url, "code_challenge")
        );
    }

    fn is_gate(error: &anyhow::Error) -> bool {
        error.is::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>()
    }

    /// Waits until the port no longer takes connections: the listener's
    /// server has ended.
    async fn until_closed(port: u16) {
        while tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            tokio::task::yield_now().await;
        }
    }

    /// The URLs the handler is given, sent to the test.
    type Urls = (String, Option<String>);

    fn start(
        service: &Arc<OAuthService>,
        options: StartOAuthFlowOptions,
    ) -> (
        tokio::task::JoinHandle<anyhow::Result<ClaudeAiOAuthTokensSnapshot>>,
        tokio::sync::oneshot::Receiver<Urls>,
    ) {
        let (sent, received) = tokio::sync::oneshot::channel();
        let service = Arc::clone(service);
        let flow = tokio::spawn(async move {
            service
                .start_oauth_flow(
                    move |manual_url, automatic_url| async move {
                        let _ = sent.send((manual_url, automatic_url));
                    },
                    options,
                )
                .await
        });
        (flow, received)
    }

    /// A pasted code wins: the handler is given the manual URL only, built
    /// from the options, the listener closes, the exchange carries the pasted
    /// code, the manual redirect and `expires_in` (closed by the gate here),
    /// and the flow ends with the listener closed. A second paste finds no
    /// flow waiting.
    #[test]
    fn a_pasted_code_is_exchanged_with_the_manual_redirect() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        run(async {
            let service = Arc::new(OAuthService::new());
            let port = queue_socket();
            let options = StartOAuthFlowOptions {
                login_with_claude_ai: true,
                inference_only: true,
                expires_in: Some(31_536_000),
                org_uuid: Some("org-1".to_string()),
                login_hint: Some("me@example.com".to_string()),
                login_method: Some("sso".to_string()),
                skip_browser_open: false,
            };
            let (flow, urls) = start(&service, options);
            let (manual_url, automatic_url) = urls.await.unwrap();
            let config = crate::constants::oauth::get_oauth_config().unwrap();
            assert_eq!(automatic_url, None);
            assert!(
                manual_url.starts_with(&format!("{}?", config.claude_ai_authorize_url)),
                "{manual_url}"
            );
            for (key, value) in [
                ("redirect_uri", config.manual_redirect_url.as_str()),
                ("scope", "user:inference"),
                ("orgUUID", "org-1"),
                ("login_hint", "me@example.com"),
                ("login_method", "sso"),
            ] {
                assert_eq!(query(&manual_url, key).as_deref(), Some(value), "{key}");
            }

            let from = events_logged();
            service.handle_manual_auth_code_input("pasted", "ignored");
            assert!(is_gate(&flow.await.unwrap().unwrap_err()));
            assert_eq!(
                oauth_events(from),
                [(
                    "tengu_oauth_auth_code_received".to_string(),
                    serde_json::json!({ "automatic": false })
                )]
            );
            assert_exchanged("pasted", &manual_url);
            let body = last_exchange_body();
            assert_eq!(body["redirect_uri"], config.manual_redirect_url);
            assert_eq!(body["expires_in"], 31_536_000);
            until_closed(port).await;
            assert!(service.lock().manual_auth_code_resolver.is_none());
            service.handle_manual_auth_code_input("again", "ignored");
        });
    }

    /// The browser's callback wins: with `skip_browser_open` the handler is
    /// given both URLs (the Console's, without the Claude.ai option), the
    /// exchange carries the browser's code and the localhost redirect, the
    /// manual resolver is forgotten, and the exchange's failure sends the
    /// browser to the error page before the listener closes.
    #[test]
    fn a_browser_callback_that_fails_is_sent_to_the_error_page() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        run(async {
            let service = Arc::new(OAuthService::new());
            let port = queue_socket();
            let options = StartOAuthFlowOptions {
                skip_browser_open: true,
                ..Default::default()
            };
            let (flow, urls) = start(&service, options);
            let (manual_url, automatic_url) = urls.await.unwrap();
            let automatic_url = automatic_url.unwrap();
            let localhost = format!("http://localhost:{port}/callback");
            let console = crate::constants::oauth::get_oauth_config()
                .unwrap()
                .console_authorize_url;
            assert!(
                automatic_url.starts_with(&format!("{console}?")),
                "{automatic_url}"
            );
            assert!(
                manual_url.starts_with(&format!("{console}?")),
                "{manual_url}"
            );
            assert_eq!(
                query(&automatic_url, "redirect_uri"),
                Some(localhost.clone())
            );
            assert_eq!(query(&automatic_url, "orgUUID"), None);
            assert_eq!(query(&automatic_url, "state"), query(&manual_url, "state"));

            let from = events_logged();
            let state = query(&automatic_url, "state").unwrap();
            let mut browser = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            let request = format!(
                "GET /callback?code=c&state={state} HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n"
            );
            browser.write_all(request.as_bytes()).await.unwrap();

            assert!(is_gate(&flow.await.unwrap().unwrap_err()));
            let mut response = String::new();
            browser.read_to_string(&mut response).await.unwrap();
            let config = crate::constants::oauth::get_oauth_config().unwrap();
            assert!(response.starts_with("HTTP/1.1 302"), "{response}");
            assert!(
                response.contains(&format!("Location: {}\r\n", config.claude_ai_success_url)),
                "{response}"
            );
            assert_eq!(
                oauth_events(from),
                [
                    (
                        "tengu_oauth_auth_code_received".to_string(),
                        serde_json::json!({ "automatic": true })
                    ),
                    (
                        "tengu_oauth_automatic_redirect_error".to_string(),
                        serde_json::json!({})
                    ),
                ]
            );
            assert_exchanged("c", &automatic_url);
            let body = last_exchange_body();
            assert_eq!(body["redirect_uri"], localhost);
            assert_eq!(body.get("expires_in"), None);
            assert!(service.lock().manual_auth_code_resolver.is_none());
            assert!(service.listener().unwrap().is_closed_for_test());
            until_closed(port).await;
        });
    }

    /// A paste closes the listener before it hands the code over, so the
    /// flow resumes with no browser request pending.
    #[test]
    fn a_paste_closes_the_listener_at_once() {
        run(async {
            let service = OAuthService::new();
            let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let listener = Arc::new(AuthCodeListener::listening_for_test(socket));
            let automatic = listener.wait_for_authorization("s", async {});
            let (resolver, manual) = futures::channel::oneshot::channel();
            {
                let mut state = service.lock();
                state.auth_code_listener = Some(Arc::clone(&listener));
                state.manual_auth_code_resolver = Some(resolver);
            }
            service.handle_manual_auth_code_input("pasted", "s");
            assert!(listener.is_closed_for_test());
            assert_eq!(manual.await.unwrap(), "pasted");
            drop(automatic);
        });
    }

    /// An authorization the listener rejects ends the flow before its
    /// `finally`, so, as in CC, the listener keeps listening until cleanup.
    #[test]
    fn a_rejected_callback_ends_the_flow_with_the_listener_left_to_cleanup() {
        run(async {
            let service = Arc::new(OAuthService::new());
            let port = queue_socket();
            let (flow, urls) = start(&service, StartOAuthFlowOptions::default());
            urls.await.unwrap();
            let mut browser = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            let request = format!("GET /callback HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n");
            browser.write_all(request.as_bytes()).await.unwrap();
            let error = flow.await.unwrap().unwrap_err();
            assert_eq!(error.to_string(), "No authorization code received");
            assert!(service.lock().manual_auth_code_resolver.is_none());
            assert!(
                tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .is_ok()
            );
            assert!(!service.listener().unwrap().is_closed_for_test());
            service.cleanup();
            until_closed(port).await;
        });
    }

    /// A paste after the listener settled does nothing, as CC's `.then` has
    /// forgotten the resolver by then: the browser's request stays pending
    /// for the flow's redirect, and the paste is not handed over.
    #[test]
    fn a_paste_after_the_browser_callback_is_ignored() {
        run(async {
            let service = OAuthService::new();
            let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let listener = Arc::new(AuthCodeListener::listening_for_test(socket));
            let port = listener.get_port();
            let automatic = listener.wait_for_authorization("s", async {});
            let (resolver, manual) = futures::channel::oneshot::channel();
            {
                let mut state = service.lock();
                state.auth_code_listener = Some(Arc::clone(&listener));
                state.manual_auth_code_resolver = Some(resolver);
            }
            let mut browser = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            let request =
                format!("GET /callback?code=c&state=s HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n");
            browser.write_all(request.as_bytes()).await.unwrap();
            assert_eq!(automatic.await.unwrap(), "c");

            let from = events_logged();
            service.handle_manual_auth_code_input("pasted", "s");
            assert!(manual.await.is_err());
            assert!(listener.has_pending_response());
            assert!(!listener.is_closed_for_test());
            assert!(oauth_events(from).is_empty());
            listener.close().await;
        });
    }

    /// Cleanup while the flow waits closes the listener and forgets the
    /// manual resolver: nothing can settle the flow any more, and a later
    /// paste is ignored. The flow is driven here, so its state is known when
    /// it is polled.
    #[test]
    fn cleanup_leaves_a_waiting_flow_unsettled() {
        run(async {
            let service = Arc::new(OAuthService::new());
            let port = queue_socket();
            let (sent, received) = tokio::sync::oneshot::channel();
            let mut flow = Box::pin(service.start_oauth_flow(
                move |manual_url, automatic_url| async move {
                    let _ = sent.send((manual_url, automatic_url));
                },
                StartOAuthFlowOptions::default(),
            ));
            tokio::select! {
                _ = flow.as_mut() => panic!("the flow ended before its handler ran"),
                urls = received => {
                    urls.unwrap();
                }
            }
            service.cleanup();
            assert!(service.listener().unwrap().is_closed_for_test());
            assert!(service.lock().manual_auth_code_resolver.is_none());
            until_closed(port).await;
            service.handle_manual_auth_code_input("late", "ignored");
            assert!(futures::poll!(flow.as_mut()).is_pending());
        });
    }

    /// The listener is created before it starts, so a bind the OAuth gate
    /// refuses leaves it for cleanup; the handler is never called.
    #[test]
    fn a_listener_that_cannot_start_ends_the_flow() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        run(async {
            let service = Arc::new(OAuthService::new());
            let (flow, urls) = start(&service, StartOAuthFlowOptions::default());
            assert!(is_gate(&flow.await.unwrap().unwrap_err()));
            assert!(urls.await.is_err());
            assert!(service.listener().is_some());
            service.cleanup();
        });
    }

    /// CC `formatTokens`: the expiry from `expires_in`, the scopes parsed, the
    /// profile's subscription and tier, and the token account only when the
    /// response names an account.
    #[test]
    fn tokens_are_formatted_as_official() {
        let response: client::OAuthTokenExchangeResponse =
            serde_json::from_value(serde_json::json!({
                "access_token": "a",
                "refresh_token": "r",
                "expires_in": 3600,
                "scope": "user:inference user:profile",
                "account": {"uuid": "u", "email_address": "e@x"},
                "organization": {"uuid": "o"},
            }))
            .unwrap();
        let tokens = format_tokens(
            &response,
            Some("max".to_string()),
            Some("tier".to_string()),
            None,
            1_000.0,
        );
        assert_eq!(tokens.access_token, "a");
        assert_eq!(tokens.refresh_token.as_deref(), Some("r"));
        assert_eq!(tokens.expires_at, Some(3_601_000));
        assert_eq!(tokens.scopes, ["user:inference", "user:profile"]);
        assert_eq!(tokens.subscription_type.as_deref(), Some("max"));
        assert_eq!(tokens.rate_limit_tier.as_deref(), Some("tier"));
        assert_eq!(
            tokens.token_account,
            Some(TokenAccount {
                uuid: Some("u".to_string()),
                email_address: Some("e@x".to_string()),
                organization_uuid: Some("o".to_string()),
            })
        );

        let bare: client::OAuthTokenExchangeResponse =
            serde_json::from_value(serde_json::json!({"organization": {"uuid": "o"}})).unwrap();
        let tokens = format_tokens(&bare, None, None, None, 1_000.0);
        assert_eq!(tokens.access_token, "");
        assert_eq!(tokens.refresh_token, None);
        assert_eq!(tokens.expires_at, None);
        assert!(tokens.scopes.is_empty());
        assert_eq!(tokens.token_account, None);

        // `Date.now() + expires_in * 1000` under JS coercion: null is 0, a
        // numeric string its number, anything else NaN.
        for (expires_in, expected) in [
            (serde_json::json!(null), Some(1_000)),
            (serde_json::json!("3600"), Some(3_601_000)),
            (serde_json::json!("soon"), None),
            (serde_json::json!({}), None),
        ] {
            let response: client::OAuthTokenExchangeResponse =
                serde_json::from_value(serde_json::json!({ "expires_in": expires_in })).unwrap();
            let tokens = format_tokens(&response, None, None, None, 1_000.0);
            assert_eq!(tokens.expires_at, expected, "{expires_in}");
        }
    }
}
