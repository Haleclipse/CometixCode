//! MCP OAuth/authentication service boundary.
//! Maps to: CC `services/mcp/auth.ts`.
//!
//! This module owns MCP OAuth discovery and credential-key helpers. Runtime
//! transport code consumes its results; slash commands and UI components must
//! not implement OAuth protocol details themselves.

use super::oauth_port::{build_redirect_uri, find_available_port};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

/// Maps to: CC `services/mcp/auth.ts#getServerKey`.
pub fn get_server_key(
    server_name: &str,
    server_type: &str,
    url: &str,
    headers: &BTreeMap<String, String>,
) -> String {
    let config_json = serde_json::json!({
        "type": server_type,
        "url": url,
        "headers": headers,
    })
    .to_string();
    let digest = Sha256::digest(config_json.as_bytes());
    let hash = digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("{server_name}|{hash}")
}

/// `serverConfig.oauth?.xaa`.
fn is_xaa_server(config: &super::types::ScopedMcpServerConfig) -> bool {
    config
        .oauth
        .as_ref()
        .and_then(|oauth| oauth.get("xaa"))
        .is_some_and(crate::utils::zod::js_to_boolean)
}

/// Maps to: CC `services/mcp/auth.ts:349-379` `hasMcpDiscoveryButNoToken`.
pub fn has_mcp_discovery_but_no_token(
    server_name: &str,
    config: &super::types::ScopedMcpServerConfig,
) -> bool {
    if crate::services::mcp::xaa_idp_login::is_xaa_enabled() && is_xaa_server(config) {
        return false;
    }
    let transport_type = match config.transport {
        super::types::Transport::Sse => "sse",
        super::types::Transport::Http => "http",
        _ => return false,
    };
    // `getServerKey` hashes the URL as configured.
    let Some(server_url) = config.url.as_deref().filter(|url| !url.trim().is_empty()) else {
        return false;
    };
    let server_key = get_server_key(server_name, transport_type, server_url, &config.headers);
    let Some(entry) = crate::utils::secure_storage::get_secure_storage()
        .read()
        .and_then(|credentials| credentials.get("mcpOAuth")?.get(&server_key).cloned())
    else {
        return false;
    };
    let has_access_token = entry
        .get("accessToken")
        .and_then(Value::as_str)
        .is_some_and(|token| !token.trim().is_empty());
    let has_refresh_token = entry
        .get("refreshToken")
        .and_then(Value::as_str)
        .is_some_and(|token| !token.trim().is_empty());
    !has_access_token && !has_refresh_token
}

/// Maps to: CC `services/mcp/auth.ts:2445-2465` `getScopeFromMetadata`: the
/// metadata's nonstandard `scope`, else its `default_scope`, when a string,
/// else its `scopes_supported` joined — each as it is, an empty one too.
fn get_scope_from_metadata(
    metadata: Option<&crate::utils::mcp_sdk::shared::auth::AuthorizationServerMetadata>,
) -> Option<String> {
    let metadata = metadata?;
    // Try 'scope' first (non-standard but used by some providers)
    if let Some(scope) = metadata.raw.get("scope").and_then(Value::as_str) {
        return Some(scope.to_string());
    }
    // Try 'default_scope' (non-standard but used by some providers)
    if let Some(default_scope) = metadata.raw.get("default_scope").and_then(Value::as_str) {
        return Some(default_scope.to_string());
    }
    // Fall back to scopes_supported (standard OAuth 2.0 field)
    metadata
        .scopes_supported
        .as_ref()
        .map(|scopes| scopes.join(" "))
}

/// Callback invoked as soon as the authorization URL is available.
/// Maps to: CC `performMCPOAuthFlow(..., onAuthorizationUrl, ...)`.
pub type McpAuthorizationUrlCallback = std::sync::Arc<dyn Fn(String) + Send + Sync>;

/// Manual callback URL submitter exposed to UI while OAuth waits for the
/// loopback callback.
/// Maps to: CC `performMCPOAuthFlow(..., { onWaitingForCallback })` submit fn.
#[derive(Clone, Debug)]
pub struct McpManualCallbackSubmit {
    sender: tokio::sync::mpsc::UnboundedSender<String>,
}

impl McpManualCallbackSubmit {
    /// Maps to the callback URL string passed to CC's manual submit function.
    pub fn submit(&self, callback_url: impl Into<String>) {
        let _ = self.sender.send(callback_url.into());
    }
}

/// Callback invoked once the OAuth callback server is waiting and a manual URL
/// can be pasted from browser-based remote environments.
/// Maps to: CC `onWaitingForCallback`.
pub type McpWaitingForCallbackCallback =
    std::sync::Arc<dyn Fn(McpManualCallbackSubmit) + Send + Sync>;

/// Maps to: CC `services/mcp/auth.ts:313-318` `AuthenticationCancelledError`.
#[derive(Debug)]
pub struct AuthenticationCancelledError;

impl std::fmt::Display for AuthenticationCancelledError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Authentication was cancelled")
    }
}

impl std::error::Error for AuthenticationCancelledError {}

struct McpOAuthAbortState {
    aborted: std::sync::atomic::AtomicBool,
    notify: tokio::sync::Notify,
}

/// Abort controller for MCP OAuth flows.
/// Maps to: CC `AbortController` passed into `performMCPOAuthFlow(...)`.
#[derive(Clone)]
pub struct McpOAuthAbortHandle {
    inner: std::sync::Arc<McpOAuthAbortState>,
}

/// Abort signal for MCP OAuth flows.
/// Maps to: CC `AbortSignal` consumed by `performMCPOAuthFlow(...)`.
#[derive(Clone)]
pub struct McpOAuthAbortSignal {
    inner: std::sync::Arc<McpOAuthAbortState>,
}

impl std::fmt::Debug for McpOAuthAbortHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpOAuthAbortHandle")
            .field("aborted", &self.is_aborted())
            .finish()
    }
}

impl std::fmt::Debug for McpOAuthAbortSignal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpOAuthAbortSignal")
            .field("aborted", &self.is_aborted())
            .finish()
    }
}

impl Default for McpOAuthAbortHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl McpOAuthAbortHandle {
    pub fn new() -> Self {
        Self {
            inner: std::sync::Arc::new(McpOAuthAbortState {
                aborted: std::sync::atomic::AtomicBool::new(false),
                notify: tokio::sync::Notify::new(),
            }),
        }
    }

    pub fn signal(&self) -> McpOAuthAbortSignal {
        McpOAuthAbortSignal {
            inner: std::sync::Arc::clone(&self.inner),
        }
    }

    pub fn abort(&self) {
        if !self
            .inner
            .aborted
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            self.inner.notify.notify_waiters();
        }
    }

    pub fn is_aborted(&self) -> bool {
        self.signal().is_aborted()
    }
}

impl McpOAuthAbortSignal {
    pub fn is_aborted(&self) -> bool {
        self.inner.aborted.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Resolves once the signal is aborted. The waiter is registered before
    /// the flag is read, so an abort between the two is not missed.
    pub async fn cancelled(&self) {
        loop {
            let notified = self.inner.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_aborted() {
                return;
            }
            notified.await;
        }
    }
}

/// Maps to: CC `error instanceof AuthenticationCancelledError`.
pub fn is_authentication_cancelled_error(error: &anyhow::Error) -> bool {
    error.is::<AuthenticationCancelledError>()
}

/// Maps to: CC `services/mcp/auth.ts#performMCPOAuthFlow` options relevant to
/// service-side execution.
#[derive(Clone, Default)]
pub struct McpOAuthFlowOptions {
    pub skip_browser_open: bool,
    pub on_authorization_url: Option<McpAuthorizationUrlCallback>,
    pub on_waiting_for_callback: Option<McpWaitingForCallbackCallback>,
    pub abort_signal: Option<McpOAuthAbortSignal>,
}

impl std::fmt::Debug for McpOAuthFlowOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpOAuthFlowOptions")
            .field("skip_browser_open", &self.skip_browser_open)
            .field(
                "on_authorization_url",
                &self.on_authorization_url.as_ref().map(|_| "[callback]"),
            )
            .field(
                "on_waiting_for_callback",
                &self.on_waiting_for_callback.as_ref().map(|_| "[callback]"),
            )
            .field("abort_signal", &self.abort_signal)
            .finish()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

/// Read projection of the MCP SDK `OAuthTokens` value returned by
/// `ClaudeAuthProvider.tokens()`.
#[derive(Clone, Debug, PartialEq)]
pub struct McpOAuthTokens {
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    pub expires_in: Option<f64>,
    pub scope: Option<String>,
    /// `'Bearer'` for stored tokens; a refresh's, the server's.
    pub token_type: String,
}

/// Maps to: CC `services/mcp/auth.ts:1376-1405` `ClaudeAuthProvider`, the
/// SDK's `OAuthClientProvider` for an SSE or HTTP server.
///
/// One per connection, shared through `Arc` as CC's object is between the
/// transport and its callers. `_authorizationUrl` and its getter are not
/// here: CC has no reader of them.
pub struct ClaudeAuthProvider {
    /// The `Arc` this provider is in: a refresh it starts runs on the process
    /// runtime holding it, as CC's promise holds the object.
    this: std::sync::Weak<Self>,
    server_name: String,
    server_config: super::types::ScopedMcpServerConfig,
    redirect_uri: String,
    handle_redirection: bool,
    code_verifier: std::sync::Mutex<Option<String>>,
    state: std::sync::Mutex<Option<String>>,
    scopes: std::sync::Mutex<Option<String>>,
    metadata:
        std::sync::Mutex<Option<crate::utils::mcp_sdk::shared::auth::AuthorizationServerMetadata>>,
    refresh_in_progress:
        std::sync::Mutex<Option<crate::utils::auth::PendingRefresh<Option<McpOAuthTokens>>>>,
    pending_step_up_scope: std::sync::Mutex<Option<String>>,
    on_authorization_url_callback: Option<McpAuthorizationUrlCallback>,
    skip_browser_open: bool,
}

impl ClaudeAuthProvider {
    /// Maps to: CC `services/mcp/auth.ts:1393-1405`
    /// `ClaudeAuthProvider.constructor` with default redirect options — a
    /// transport's provider.
    pub fn new(
        server_name: &str,
        server_config: &super::types::ScopedMcpServerConfig,
    ) -> std::sync::Arc<Self> {
        Self::new_with_redirect(
            server_name,
            server_config,
            super::oauth_port::build_redirect_uri(None),
            false,
            None,
            false,
        )
    }

    /// Maps to: CC `services/mcp/auth.ts:1393-1405`
    /// `ClaudeAuthProvider.constructor` with all its parameters — the
    /// authorization flow's provider, which handles the redirect.
    pub fn new_with_redirect(
        server_name: &str,
        server_config: &super::types::ScopedMcpServerConfig,
        redirect_uri: String,
        handle_redirection: bool,
        on_authorization_url: Option<McpAuthorizationUrlCallback>,
        skip_browser_open: bool,
    ) -> std::sync::Arc<Self> {
        std::sync::Arc::new_cyclic(|this| Self {
            this: this.clone(),
            server_name: server_name.to_string(),
            server_config: server_config.clone(),
            redirect_uri,
            handle_redirection,
            code_verifier: std::sync::Mutex::new(None),
            state: std::sync::Mutex::new(None),
            scopes: std::sync::Mutex::new(None),
            metadata: std::sync::Mutex::new(None),
            refresh_in_progress: std::sync::Mutex::new(None),
            pending_step_up_scope: std::sync::Mutex::new(None),
            on_authorization_url_callback: on_authorization_url,
            skip_browser_open,
        })
    }

    /// Maps to: CC `services/mcp/auth.ts:1454-1458` `setMetadata`.
    pub(crate) fn set_metadata(
        &self,
        metadata: crate::utils::mcp_sdk::shared::auth::AuthorizationServerMetadata,
    ) {
        *self
            .metadata
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(metadata);
    }

    /// Maps to: CC `services/mcp/auth.ts:1468-1471` `markStepUpPending`:
    /// a 403 `insufficient_scope` makes [`Self::tokens`] hold back the
    /// refresh token, so the SDK skips a refresh that cannot raise the scope
    /// (RFC 6749 §6) and authorizes again. [`detect_step_up`] calls it.
    pub fn mark_step_up_pending(&self, scope: &str) {
        *self
            .pending_step_up_scope
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(scope.to_string());
        crate::utils::log::log_mcp_debug(
            &self.server_name,
            &format!("Marked step-up pending: {scope}"),
        );
    }

    /// The transport type and URL `getServerKey` reads: SSE and HTTP servers
    /// only, as CC types `serverConfig`.
    fn transport_and_url(&self) -> Option<(&'static str, &str)> {
        let transport_type = match self.server_config.transport {
            super::types::Transport::Sse => "sse",
            super::types::Transport::Http => "http",
            _ => return None,
        };
        // As configured: `getServerKey` hashes it so.
        let server_url = self
            .server_config
            .url
            .as_deref()
            .filter(|url| !url.trim().is_empty())?;
        Some((transport_type, server_url))
    }

    fn server_key(&self) -> Option<String> {
        let (transport_type, server_url) = self.transport_and_url()?;
        Some(get_server_key(
            &self.server_name,
            transport_type,
            server_url,
            &self.server_config.headers,
        ))
    }

    /// Maps to: CC `services/mcp/auth.ts:1540-1702` `ClaudeAuthProvider.tokens`.
    ///
    /// A token expiring within five minutes is refreshed first, one refresh
    /// at a time per provider; a refresh that fails leaves the current
    /// tokens to return. Deviation, as for every outlet: the two credential
    /// refusals (the L2 gate, Claude Code's read-only stores) are returned,
    /// so a closed refresh never passes for one that ran.
    pub async fn tokens(&self) -> anyhow::Result<Option<McpOAuthTokens>> {
        let Some(server_key) = self.server_key() else {
            return Ok(None);
        };
        let token_data = crate::utils::secure_storage::get_secure_storage()
            .read_async()
            .await
            .and_then(|data| data.get("mcpOAuth")?.get(&server_key).cloned())
            .filter(Value::is_object);
        let truthy = |entry: &Value, key: &str| {
            entry
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(|value| !value.is_empty())
        };
        let expires_in = |entry: &Value| {
            entry
                .get("expiresAt")
                .and_then(Value::as_f64)
                .map(|expires_at| (expires_at - now_ms() as f64) / 1000.0)
        };

        // XAA (`:1554-1615`): a cached id_token plays the refresh token's
        // part — the silent exchange gets a fresh access token without a
        // browser. Only without a refresh token (the normal refresh is one
        // request, the XAA chain four), for a server never authed, one left
        // with an empty access token, or one expiring within five minutes.
        // `tokenData?.refreshToken` and `expiresAt - Date.now()` as JS reads
        // them.
        let entry_field = |key: &str| token_data.as_ref().and_then(|entry| entry.get(key));
        if crate::services::mcp::xaa_idp_login::is_xaa_enabled()
            && is_xaa_server(&self.server_config)
            && !entry_field("refreshToken").is_some_and(crate::utils::zod::js_to_boolean)
            && (!entry_field("accessToken").is_some_and(crate::utils::zod::js_to_boolean)
                || (entry_field("expiresAt").map_or(f64::NAN, crate::utils::zod::js_to_number)
                    - now_ms() as f64)
                    / 1000.0
                    <= 300.0)
        {
            let silent_exchange = self.shared_refresh(
                if token_data.is_some() {
                    "XAA: access_token expiring, attempting silent exchange"
                } else {
                    "XAA: no access_token yet, attempting silent exchange"
                },
                None,
                |provider| {
                    use futures::FutureExt;
                    async move { provider.xaa_refresh().await }.boxed()
                },
            );
            match silent_exchange.await {
                Ok(Some(refreshed)) => return Ok(Some(refreshed)),
                Ok(None) => {}
                Err(error) if crate::utils::auth::is_credential_store_refusal(&error) => {
                    return Err(error);
                }
                Err(error) => crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    &format!("XAA silent exchange failed: {error}"),
                ),
            }
            // Fall through: no cached id_token, or the exchange failed. The
            // normal path below gives no tokens for a server never authed,
            // and the expired ones otherwise.
        }

        let Some(token_data) = token_data else {
            crate::utils::log::log_mcp_debug(&self.server_name, "No token data found");
            return Ok(None);
        };

        // Check if token is expired
        let expires_in = expires_in(&token_data);
        let refresh_token = token_data
            .get("refreshToken")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let scope = token_data
            .get("scope")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        // Step-up check (`:1625-1637`).
        let pending_step_up_scope = self
            .pending_step_up_scope
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let current_scopes = scope
            .as_deref()
            .map(|scope| scope.split(' ').collect::<Vec<_>>())
            .unwrap_or_default();
        let needs_step_up = pending_step_up_scope.as_deref().is_some_and(|pending| {
            pending
                .split(' ')
                .any(|scope| !current_scopes.contains(&scope))
        });
        if let Some(pending) = pending_step_up_scope.as_deref().filter(|_| needs_step_up) {
            crate::utils::log::log_mcp_debug(
                &self.server_name,
                &format!("Step-up pending ({pending}), omitting refresh_token"),
            );
        }

        // If token is expired and we don't have a refresh token, return undefined
        let has_refresh_token = truthy(&token_data, "refreshToken");
        if expires_in.is_some_and(|expires_in| expires_in <= 0.0) && !has_refresh_token {
            crate::utils::log::log_mcp_debug(
                &self.server_name,
                "Token expired without refresh token",
            );
            return Ok(None);
        }

        // Refresh proactively within five minutes of expiry, unless a step-up
        // is pending: refreshing cannot raise the scope (`:1645-1684`).
        if expires_in.is_some_and(|expires_in| expires_in <= 300.0)
            && has_refresh_token
            && !needs_step_up
        {
            let refresh_token = refresh_token.clone().unwrap_or_default();
            let start_log = format!(
                "Token expires in {}s, attempting proactive refresh",
                expires_in.unwrap_or(f64::NAN).floor()
            );
            let refresh = self.shared_refresh(
                &start_log,
                Some("Token refresh already in progress, reusing existing promise"),
                move |provider| {
                    use futures::FutureExt;
                    async move { provider.refresh_authorization(refresh_token).await }.boxed()
                },
            );
            match refresh.await {
                Ok(Some(refreshed)) => {
                    crate::utils::log::log_mcp_debug(
                        &self.server_name,
                        "Token refreshed successfully",
                    );
                    return Ok(Some(refreshed));
                }
                Ok(None) => crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    "Token refresh failed, returning current tokens",
                ),
                Err(error) if crate::utils::auth::is_credential_store_refusal(&error) => {
                    return Err(error);
                }
                Err(error) => crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    &format!("Token refresh error: {error}"),
                ),
            }
        }

        // Return current tokens (may be expired if refresh failed or not needed yet)
        let tokens = McpOAuthTokens {
            access_token: token_data
                .get("accessToken")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            refresh_token: refresh_token.filter(|_| !needs_step_up),
            expires_in,
            scope,
            token_type: "Bearer".to_string(),
        };
        crate::utils::log::log_mcp_debug(&self.server_name, "Returning tokens");
        crate::utils::log::log_mcp_debug(
            &self.server_name,
            &format!(
                "Token length: {}",
                tokens.access_token.as_deref().map_or_else(
                    || "undefined".to_string(),
                    |token| token.encode_utf16().count().to_string()
                )
            ),
        );
        crate::utils::log::log_mcp_debug(
            &self.server_name,
            &format!(
                "Has refresh token: {}",
                tokens
                    .refresh_token
                    .as_deref()
                    .is_some_and(|token| !token.is_empty())
            ),
        );
        // `Math.floor(expiresIn)`: NaN without an expiry.
        crate::utils::log::log_mcp_debug(
            &self.server_name,
            &format!(
                "Expires in: {}s",
                crate::utils::zod::javascript_number_to_string(
                    expires_in.map_or(f64::NAN, f64::floor)
                )
            ),
        );
        Ok(Some(tokens))
    }

    /// CC's `this._refreshInProgress` (`:1599-1601`, `:1651-1667`), which the
    /// XAA silent exchange and the token refresh share: a refresh already in
    /// progress is joined (`join_log` logged, when there is one), else
    /// `start_log` is logged and `start`'s work started — self-driven on the
    /// process runtime in the caller's stores, as a CC promise runs whoever
    /// awaits it — which forgets itself when it ends.
    async fn shared_refresh(
        &self,
        start_log: &str,
        join_log: Option<&str>,
        start: impl FnOnce(
            std::sync::Arc<Self>,
        ) -> futures::future::BoxFuture<
            'static,
            anyhow::Result<Option<McpOAuthTokens>>,
        >,
    ) -> anyhow::Result<Option<McpOAuthTokens>> {
        use futures::FutureExt;
        let Some(this) = self.this.upgrade() else {
            // Only a provider being dropped has no `Arc`, and it is not asked.
            return Ok(None);
        };
        let (refresh, spawn) = {
            let mut slot = self
                .refresh_in_progress
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match slot
                .as_ref()
                .and_then(crate::utils::auth::PendingRefresh::join)
            {
                Some(refresh) => {
                    if let Some(join_log) = join_log {
                        crate::utils::log::log_mcp_debug(&self.server_name, join_log);
                    }
                    (refresh, None)
                }
                None => {
                    crate::utils::log::log_mcp_debug(&self.server_name, start_log);
                    let started = start(std::sync::Arc::clone(&this));
                    let work = async move {
                        started
                            .await
                            .map_err(|error| crate::utils::auth::RefreshFailure::from_error(&error))
                    }
                    .boxed();
                    let forget = std::sync::Arc::downgrade(&this);
                    let (refresh, entry, spawn) =
                        crate::utils::auth::start_shared(work, move |id| {
                            let Some(provider) = forget.upgrade() else {
                                return;
                            };
                            let mut slot = provider
                                .refresh_in_progress
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            if slot.as_ref().is_some_and(|entry| entry.id == id) {
                                *slot = None;
                            }
                        });
                    *slot = Some(entry);
                    (refresh, spawn)
                }
            }
        };
        // Spawned after the slot's lock is released: a shut-down runtime drops
        // the work inside `spawn`, and its `finally` takes that lock.
        if let Some(spawn) = spawn {
            spawn.spawn();
        }
        refresh
            .await
            .map_err(crate::utils::auth::RefreshFailure::into_error)
    }
}

/// Maps to: CC `services/mcp/auth.ts:1344-1374` `wrapFetchWithStepUpDetection`:
/// a 403 `insufficient_scope` marks the step-up pending on the provider
/// before the SDK's 403 handler calls `auth()`, so `tokens()` omits the
/// refresh token and the SDK falls through to the PKCE flow — a refresh
/// cannot raise the scope (RFC 6749 §6), and its retry would end in "Server
/// returned 403 after trying upscoping" (CC #28258).
pub(crate) fn wrap_fetch_with_step_up_detection(
    base_fetch: std::sync::Arc<dyn crate::utils::mcp_sdk::shared::transport::FetchLike>,
    provider: std::sync::Arc<ClaudeAuthProvider>,
) -> std::sync::Arc<dyn crate::utils::mcp_sdk::shared::transport::FetchLike> {
    std::sync::Arc::new(StepUpDetectionFetch {
        base_fetch,
        provider,
    })
}

struct StepUpDetectionFetch {
    base_fetch: std::sync::Arc<dyn crate::utils::mcp_sdk::shared::transport::FetchLike>,
    provider: std::sync::Arc<ClaudeAuthProvider>,
}

impl crate::utils::mcp_sdk::shared::transport::FetchLike for StepUpDetectionFetch {
    fn fetch(
        &self,
        request: crate::utils::mcp_sdk::shared::transport::FetchRequest,
    ) -> futures::future::BoxFuture<
        '_,
        Result<
            crate::utils::mcp_sdk::shared::transport::FetchResponse,
            crate::utils::mcp_sdk::shared::transport::FetchError,
        >,
    > {
        Box::pin(async move {
            let response = self.base_fetch.fetch(request).await?;
            if response.status == 403 {
                detect_step_up(
                    &self.provider,
                    response
                        .headers
                        .get(reqwest::header::WWW_AUTHENTICATE)
                        .and_then(|value| value.to_str().ok()),
                );
            }
            Ok(response)
        })
    }
}

/// What [`wrap_fetch_with_step_up_detection`] makes of a 403's
/// `WWW-Authenticate` — for the transport's own requests too, which the SDK
/// sends through that fetch.
pub(crate) fn detect_step_up(provider: &ClaudeAuthProvider, www_authenticate: Option<&str>) {
    if let Some(www_auth) =
        www_authenticate.filter(|www_auth| www_auth.contains("insufficient_scope"))
        // Match both quoted and unquoted values (RFC 6750 §3 allows either).
        // Same pattern as the SDK's extractFieldFromWwwAuth.
        && let Some(scope) =
            crate::utils::mcp_sdk::client::auth::extract_field_from_www_auth(www_auth, "scope")
    {
        provider.mark_step_up_pending(&scope);
    }
}

mod runtime {
    use super::super::types::{ScopedMcpServerConfig, Transport};
    use super::*;
    use crate::utils::mcp_sdk::client::auth::{self as sdk, OAuthClientProvider as _};
    use crate::utils::mcp_sdk::shared::auth::{
        AuthorizationServerMetadata as SdkAuthorizationServerMetadata, OAuthClientInformation,
        OAuthClientInformationFull, OAuthClientMetadata, OAuthProtectedResourceMetadata,
        OAuthTokens, oauth_error_response,
    };
    use crate::utils::mcp_sdk::shared::transport;
    use crate::utils::process_env::JsTruthy;
    use futures::future::BoxFuture;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener as TokioTcpListener;

    const AUTH_REQUEST_TIMEOUT_MS: u64 = 30_000;
    const AUTH_CALLBACK_TIMEOUT_SECS: u64 = 5 * 60;

    /// `serverConfig.oauth?.<key>` where CC tests it for truth: a non-empty
    /// string, as configured.
    fn oauth_config_string<'a>(config: &'a ScopedMcpServerConfig, key: &str) -> Option<&'a str> {
        config
            .oauth
            .as_ref()?
            .get(key)?
            .as_str()
            .filter(|value| !value.is_empty())
    }

    fn oauth_configured_metadata_url(config: &ScopedMcpServerConfig) -> Option<&str> {
        oauth_config_string(config, "authServerMetadataUrl")
    }

    fn oauth_configured_client_id(config: &ScopedMcpServerConfig) -> Option<&str> {
        oauth_config_string(config, "clientId")
    }

    fn oauth_configured_callback_port(config: &ScopedMcpServerConfig) -> Option<u16> {
        let raw = config.oauth.as_ref()?.get("callbackPort")?.as_u64()?;
        u16::try_from(raw).ok().filter(|port| *port > 0)
    }

    fn oauth_transport_type(config: &ScopedMcpServerConfig) -> anyhow::Result<&'static str> {
        match config.transport {
            Transport::Http => Ok("http"),
            Transport::Sse => Ok("sse"),
            _ => anyhow::bail!(
                "Server uses {} transport which does not support MCP OAuth",
                config.transport.as_str()
            ),
        }
    }

    fn read_credentials_json_for_update() -> Value {
        crate::utils::secure_storage::get_secure_storage()
            .read()
            .unwrap_or_else(|| serde_json::json!({}))
    }

    fn persist_mcp_xaa_tokens(
        server_name: &str,
        server_key: &str,
        server_url: &str,
        client_id: &str,
        client_secret: &str,
        tokens: &crate::services::mcp::xaa::XaaResult,
    ) -> anyhow::Result<()> {
        // Maps to: CC `services/mcp/auth.ts:796-823` (`performMCPXaaAuth`)
        // and `:1809-1832` (`xaaRefresh`), the same write: `{...existing,
        // mcpOAuth: {...existing.mcpOAuth, [serverKey]: {...prev, …}}}`. A
        // key `prev` has keeps its place; `refreshToken: r ?? prev?.refreshToken`
        // is absent when both are; `scope: tokens.scope` is `undefined` when
        // the response has none, which `JSON.stringify` drops, so the old
        // scope goes. The update's result is unread. One store section.
        let _section = crate::utils::secure_storage::enter_store_section();
        let mut credentials = read_credentials_json_for_update();
        if !credentials.is_object() {
            credentials = serde_json::json!({});
        }
        let root = credentials.as_object_mut().expect("object checked above");
        let mut mcp_oauth = match root.get("mcpOAuth") {
            Some(Value::Object(entries)) => entries.clone(),
            _ => serde_json::Map::new(),
        };
        let mut entry = match mcp_oauth.get(server_key) {
            Some(Value::Object(prev)) => prev.clone(),
            _ => serde_json::Map::new(),
        };
        entry.insert("serverName".to_string(), server_name.into());
        entry.insert("serverUrl".to_string(), server_url.into());
        entry.insert(
            "accessToken".to_string(),
            tokens.access_token.clone().into(),
        );
        if let Some(refresh_token) = &tokens.refresh_token {
            entry.insert("refreshToken".to_string(), refresh_token.clone().into());
        }
        // `(tokens.expires_in || 3600)`: zero and NaN count as absent.
        let expires_in = tokens
            .expires_in
            .filter(|seconds| *seconds != 0.0 && !seconds.is_nan())
            .unwrap_or(3600.0);
        entry.insert(
            "expiresAt".to_string(),
            crate::utils::zod::js_number_to_json(now_ms() as f64 + expires_in * 1000.0),
        );
        match &tokens.scope {
            Some(scope) => {
                entry.insert("scope".to_string(), scope.clone().into());
            }
            None => {
                entry.shift_remove("scope");
            }
        }
        entry.insert("clientId".to_string(), client_id.into());
        entry.insert("clientSecret".to_string(), client_secret.into());
        entry.insert(
            "discoveryState".to_string(),
            serde_json::json!({
                "authorizationServerUrl": tokens.authorization_server_url,
            }),
        );
        mcp_oauth.insert(server_key.to_string(), Value::Object(entry));
        root.insert("mcpOAuth".to_string(), Value::Object(mcp_oauth));
        crate::utils::secure_storage::get_secure_storage().update(&credentials)?;
        Ok(())
    }

    fn mcp_oauth_entry_by_key(server_key: &str) -> Option<Value> {
        read_credentials_json_for_update()
            .get("mcpOAuth")?
            .get(server_key)
            .cloned()
            .filter(Value::is_object)
    }

    /// `data?.mcpOAuthClientConfig?.[serverKey]?.clientSecret` as it is
    /// stored; callers test it for truth.
    fn mcp_oauth_client_secret_by_key(server_key: &str) -> Option<String> {
        read_credentials_json_for_update()
            .get("mcpOAuthClientConfig")?
            .get(server_key)?
            .get("clientSecret")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
    }

    /// Maps to: CC `services/mcp/auth.ts:2399-2414` `saveMcpClientSecret`:
    /// `{...existing, mcpOAuthClientConfig: {...existing.mcpOAuthClientConfig,
    /// [serverKey]: {clientSecret}}}`, the update's result unread.
    pub fn save_mcp_client_secret(
        server_name: &str,
        config: &ScopedMcpServerConfig,
        client_secret: &str,
    ) -> anyhow::Result<()> {
        let transport_type = oauth_transport_type(config)?;
        let server_url = config
            .url
            .as_deref()
            .filter(|url| !url.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("MCP OAuth server is missing URL"))?;
        let server_key = get_server_key(server_name, transport_type, server_url, &config.headers);
        let _section = crate::utils::secure_storage::enter_store_section();
        let mut credentials = read_credentials_json_for_update();
        if !credentials.is_object() {
            credentials = serde_json::json!({});
        }
        let root = credentials.as_object_mut().expect("object checked above");
        let client_config = root
            .entry("mcpOAuthClientConfig".to_string())
            .or_insert_with(|| serde_json::json!({}));
        if !client_config.is_object() {
            *client_config = serde_json::json!({});
        }
        client_config
            .as_object_mut()
            .expect("mcpOAuthClientConfig object")
            .insert(
                server_key,
                serde_json::json!({ "clientSecret": client_secret }),
            );
        crate::utils::secure_storage::get_secure_storage().update(&credentials)?;
        Ok(())
    }

    /// Maps to: CC `services/mcp/auth.ts:2430-2437` `getMcpClientConfig`, read
    /// for its one field: the stored `clientSecret` as it is (callers test it
    /// for truth). The error is a transport without OAuth, which CC's types
    /// rule out.
    pub fn get_mcp_client_config(
        server_name: &str,
        config: &ScopedMcpServerConfig,
    ) -> anyhow::Result<Option<String>> {
        let transport_type = oauth_transport_type(config)?;
        let server_url = config
            .url
            .as_deref()
            .filter(|url| !url.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("MCP OAuth server is missing URL"))?;
        let server_key = get_server_key(server_name, transport_type, server_url, &config.headers);
        Ok(mcp_oauth_client_secret_by_key(&server_key))
    }

    /// Maps to: CC `services/mcp/auth.ts:2416-2428` `clearMcpClientConfig`:
    /// nothing without a client config map; the server's entry, when there
    /// is one (truthy), deleted with the other entries left in order, and
    /// only then the store updated.
    pub fn clear_mcp_client_config(
        server_name: &str,
        config: &ScopedMcpServerConfig,
    ) -> anyhow::Result<()> {
        let transport_type = oauth_transport_type(config)?;
        let server_url = config
            .url
            .as_deref()
            .filter(|url| !url.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("MCP OAuth server is missing URL"))?;
        let server_key = get_server_key(server_name, transport_type, server_url, &config.headers);
        let _section = crate::utils::secure_storage::enter_store_section();
        let storage = crate::utils::secure_storage::get_secure_storage();
        let Some(mut existing) = storage.read() else {
            return Ok(());
        };
        let Some(client_config) = existing
            .get_mut("mcpOAuthClientConfig")
            .and_then(Value::as_object_mut)
        else {
            return Ok(());
        };
        if client_config
            .get(&server_key)
            .is_some_and(crate::utils::zod::js_to_boolean)
        {
            client_config.shift_remove(&server_key);
            storage.update(&existing)?;
        }
        Ok(())
    }

    /// Whether `candidate` is on the server's own origin — scheme, host and
    /// port, as the URL standard compares them (an opaque origin, such as a
    /// `file:` URL's, is never the same).
    pub(super) fn is_same_origin(server_url: &str, candidate: &url::Url) -> bool {
        url::Url::parse(server_url).is_ok_and(|server| server.origin() == candidate.origin())
    }

    /// CC `NONSTANDARD_INVALID_GRANT_ALIASES` (`services/mcp/auth.ts:147-151`).
    const NONSTANDARD_INVALID_GRANT_ALIASES: [&str; 3] = [
        "invalid_refresh_token",
        "expired_refresh_token",
        "token_expired",
    ];

    /// Maps to: CC `services/mcp/auth.ts:157-190` `normalizeOAuthErrorBody`:
    /// a success that is an OAuth error, not tokens, is made a 400, a
    /// non-standard `invalid_grant` code renamed; anything else is left.
    pub(super) async fn normalize_oauth_error_body(
        response: transport::FetchResponse,
    ) -> Result<transport::FetchResponse, transport::FetchError> {
        if !response.ok() {
            return Ok(response);
        }
        let (status, headers) = (response.status, response.headers.clone());
        let text = response.text().await?;
        // `new Response(text, response)`.
        let unchanged =
            |text: String| transport::FetchResponse::from_text(status, headers.clone(), text);
        let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
            return Ok(unchanged(text));
        };
        if OAuthTokens::parse(&parsed).is_ok() {
            return Ok(unchanged(text));
        }
        let Some((error, description)) = oauth_error_response(&parsed) else {
            return Ok(unchanged(text));
        };
        let normalized = if NONSTANDARD_INVALID_GRANT_ALIASES.contains(&error.as_str()) {
            serde_json::json!({
                "error": "invalid_grant",
                "error_description": description
                    .unwrap_or_else(|| format!("Server returned non-standard error code: {error}")),
            })
        } else {
            // `result.data`, which `jsonStringify` writes without the absent
            // fields.
            let mut data = serde_json::json!({ "error": error });
            if let Some(description) = description {
                data["error_description"] = Value::String(description);
            }
            if let Some(error_uri) = parsed.get("error_uri").cloned() {
                data["error_uri"] = error_uri;
            }
            data
        };
        Ok(transport::FetchResponse::from_text(
            400,
            headers,
            normalized.to_string(),
        ))
    }

    /// Maps to: CC `services/mcp/auth.ts:198-237` `createAuthFetch`: the
    /// global fetch with a fresh 30 s timeout per request, a POST's response
    /// passed through `normalizeOAuthErrorBody`.
    pub(super) struct AuthFetch;

    impl transport::FetchLike for AuthFetch {
        fn fetch(
            &self,
            request: transport::FetchRequest,
        ) -> futures::future::BoxFuture<'_, Result<transport::FetchResponse, transport::FetchError>>
        {
            Box::pin(async move {
                let client = crate::utils::proxy::get_proxy_fetch_options(false)
                    .and_then(|builder| {
                        Ok(builder
                            .timeout(Duration::from_millis(AUTH_REQUEST_TIMEOUT_MS))
                            .build()?)
                    })
                    .map_err(transport::FetchError::Other)?;
                let is_post = request.method == reqwest::Method::POST;
                let response = transport::send_with(&client, request, || {
                    anyhow::anyhow!("The operation was aborted due to timeout")
                })
                .await?;
                if is_post {
                    normalize_oauth_error_body(response).await
                } else {
                    Ok(response)
                }
            })
        }
    }

    /// Maps to: CC `services/mcp/auth.ts:256-311` `fetchAuthServerMetadata`:
    /// the configured metadata URL's metadata (HTTPS only, through `fetch` or
    /// `createAuthFetch`); else discovery from the MCP server (its failure
    /// logged and passed over); else, for a URL with a path, the path-aware
    /// authorization server discovery at the server's own URL — the SDK's,
    /// through `fetch` or the global fetch. `resource_metadata_url` is the
    /// discovery's starting point when the flow has one cached.
    pub(super) async fn fetch_auth_server_metadata(
        server_name: &str,
        server_url: &str,
        configured_metadata_url: Option<&str>,
        fetch: Option<&dyn transport::FetchLike>,
        resource_metadata_url: Option<&url::Url>,
    ) -> anyhow::Result<Option<SdkAuthorizationServerMetadata>> {
        if let Some(configured_metadata_url) = configured_metadata_url.filter(|url| !url.is_empty())
        {
            if !configured_metadata_url.starts_with("https://") {
                anyhow::bail!(
                    "authServerMetadataUrl must use https:// (got: {configured_metadata_url})"
                );
            }
            let request = transport::FetchRequest {
                method: reqwest::Method::GET,
                url: reqwest::Url::parse(configured_metadata_url)?,
                headers: vec![("Accept".to_string(), "application/json".to_string())],
                body: None,
            };
            if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
                return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
            }
            let response = fetch
                .unwrap_or(&AuthFetch)
                .fetch(request)
                .await
                .map_err(transport::FetchError::into_error)?;
            if response.ok() {
                let body = response
                    .text()
                    .await
                    .map_err(transport::FetchError::into_error)?;
                return SdkAuthorizationServerMetadata::parse_oauth(&serde_json::from_str(&body)?)
                    .map(Some)
                    .map_err(anyhow::Error::msg);
            }
            anyhow::bail!(
                "HTTP {} fetching configured auth server metadata from {configured_metadata_url}",
                response.status
            );
        }

        let fetch = fetch.unwrap_or(&transport::GlobalFetch);
        let server = reqwest::Url::parse(server_url)?;
        match sdk::discover_oauth_server_info(&server, resource_metadata_url, fetch).await {
            Ok(sdk::OAuthServerInfo {
                authorization_server_metadata: Some(metadata),
                ..
            }) => return Ok(Some(metadata)),
            Ok(_) => {}
            Err(error) if crate::utils::auth::is_credential_store_refusal(&error) => {
                return Err(error);
            }
            // Any error from the RFC 9728 → RFC 8414 chain — fall through to
            // the legacy path-aware retry.
            Err(error) => crate::utils::log::log_mcp_debug(
                server_name,
                &format!("RFC 9728 discovery failed, falling back: {error}"),
            ),
        }
        // Fallback only when the URL has a path component; for root URLs the
        // SDK's own fallback already probed the same endpoints.
        if server.path() == "/" {
            return Ok(None);
        }
        sdk::discover_authorization_server_metadata(server_url, fetch).await
    }

    /// The SDK's tokens as the provider's [`super::McpOAuthTokens`].
    fn mcp_oauth_tokens(tokens: &OAuthTokens) -> McpOAuthTokens {
        McpOAuthTokens {
            access_token: Some(tokens.access_token.clone()),
            refresh_token: tokens.refresh_token.clone(),
            expires_in: tokens.expires_in,
            scope: tokens.scope.clone(),
            token_type: tokens.token_type.clone(),
        }
    }

    /// CC `refreshAuthorization`'s lock file name (`:2095-2096`):
    /// `serverKey.replace(/[^a-zA-Z0-9]/g, '_')`, the regex replacing each
    /// UTF-16 unit, so a character outside the BMP becomes two `_`.
    pub(super) fn sanitized_server_key(server_key: &str) -> String {
        server_key
            .chars()
            .flat_map(|character| {
                let replaced = if character.is_ascii_alphanumeric() {
                    None
                } else {
                    Some(character.len_utf16())
                };
                std::iter::repeat_n('_', replaced.unwrap_or(0))
                    .chain(replaced.is_none().then_some(character))
            })
            .collect()
    }

    /// CC `MAX_LOCK_RETRIES` (`services/mcp/auth.ts:94`).
    const MAX_LOCK_RETRIES: usize = 5;

    /// An attempt of `_doRefresh`, as its `catch` tells failures apart.
    enum RefreshAttemptError {
        /// A credential refusal, which leaves the refresh as it is.
        Refusal(anyhow::Error),
        InvalidGrant(String),
        Failed {
            message: String,
            retryable: bool,
        },
    }

    impl RefreshAttemptError {
        /// CC's `catch` for an error other than the token endpoint's: only a
        /// timeout message makes it retryable.
        fn from_error(error: anyhow::Error) -> Self {
            if crate::utils::auth::is_credential_store_refusal(&error) {
                return Self::Refusal(error);
            }
            let message = error.to_string();
            Self::Failed {
                retryable: is_timeout_message(&message),
                message,
            }
        }

        /// CC's `catch` for `sdkRefreshAuthorization`: an `InvalidGrantError`
        /// is its own case, and a `ServerError`, `TemporarilyUnavailableError`
        /// or `TooManyRequestsError` is retried as a timeout is.
        fn from_refresh_error(error: anyhow::Error) -> Self {
            let Some(oauth_error) = error.downcast_ref::<sdk::OAuthError>() else {
                return Self::from_error(error);
            };
            if oauth_error.code == "invalid_grant" {
                return Self::InvalidGrant(oauth_error.message.clone());
            }
            Self::Failed {
                retryable: is_timeout_message(&oauth_error.message)
                    || matches!(
                        oauth_error.code.as_str(),
                        "server_error" | "temporarily_unavailable" | "too_many_requests"
                    ),
                message: oauth_error.message.clone(),
            }
        }
    }

    /// CC `_doRefresh`'s `/timeout|timed out|etimedout|econnreset/i`.
    fn is_timeout_message(message: &str) -> bool {
        let message = message.to_ascii_lowercase();
        ["timeout", "timed out", "etimedout", "econnreset"]
            .iter()
            .any(|needle| message.contains(needle))
    }

    impl super::ClaudeAuthProvider {
        /// Maps to: CC `services/mcp/auth.ts:1733-1850` `xaaRefresh`: the XAA
        /// silent refresh — cached id_token → the RFC 8693 + RFC 7523
        /// exchange → a new access token, no browser. Nothing (`undefined`)
        /// when the IdP connection or the cached id_token is gone, the
        /// server's client is incomplete, or the IdP's discovery fails, so the
        /// caller falls through to needs-authentication; the tokens written
        /// as `performMCPXaaAuth` writes them. An exchange the IdP refused
        /// clears the cached id_token.
        ///
        /// Deviation (L2): a credential refusal is returned — from the
        /// discovery, rather than logged as a failed discovery; from the
        /// tokens' write; from the cached id_token's clear, in place of the
        /// exchange's error.
        pub(super) async fn xaa_refresh(&self) -> anyhow::Result<Option<McpOAuthTokens>> {
            let Some(idp) = crate::services::mcp::xaa_idp_login::get_xaa_idp_settings() else {
                return Ok(None); // config was removed mid-session
            };

            let Some(id_token) =
                crate::services::mcp::xaa_idp_login::get_cached_idp_id_token(&idp.issuer)
                    .filter(|id_token| !id_token.is_empty())
            else {
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    "XAA: id_token not cached, needs interactive re-auth",
                );
                return Ok(None);
            };

            let client_id = oauth_configured_client_id(&self.server_config).map(ToOwned::to_owned);
            let server_key = self.server_key();
            let client_secret = get_mcp_client_config(&self.server_name, &self.server_config)
                .ok()
                .flatten()
                .filter(|secret| !secret.is_empty());
            let (Some(client_id), Some(client_secret), Some(server_key)) =
                (client_id, client_secret, server_key)
            else {
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    "XAA: missing clientId or clientSecret in config — skipping silent refresh",
                );
                return Ok(None); // shouldn't happen if `mcp add` was correct
            };

            let idp_client_secret =
                crate::services::mcp::xaa_idp_login::get_idp_client_secret(&idp.issuer);

            // The silent tokens() path soft-fails to undefined, so the
            // caller falls through to needs-authentication instead of
            // throwing mid-connect.
            let oidc = match crate::services::mcp::xaa_idp_login::discover_oidc(&idp.issuer).await {
                Ok(oidc) => oidc,
                Err(error) if crate::utils::auth::is_credential_store_refusal(&error) => {
                    return Err(error);
                }
                Err(error) => {
                    crate::utils::log::log_mcp_debug(
                        &self.server_name,
                        &format!("XAA: OIDC discovery failed in silent refresh: {error}"),
                    );
                    return Ok(None);
                }
            };

            let server_url = self.server_config.url.clone().unwrap_or_default();
            let exchanged: anyhow::Result<Option<McpOAuthTokens>> = async {
                let tokens = crate::services::mcp::xaa::perform_cross_app_access(
                    &server_url,
                    crate::services::mcp::xaa::XaaConfig {
                        client_id: client_id.clone(),
                        client_secret: client_secret.clone(),
                        idp_client_id: idp.client_id.clone(),
                        idp_client_secret,
                        idp_id_token: id_token,
                        idp_token_endpoint: oidc.token_endpoint,
                    },
                    &self.server_name,
                    None,
                )
                .await?;
                // Written directly, so clientId + clientSecret land even when
                // this is the first write for the server: a later revocation
                // reads them.
                persist_mcp_xaa_tokens(
                    &self.server_name,
                    &server_key,
                    &server_url,
                    &client_id,
                    &client_secret,
                    &tokens,
                )?;
                Ok(Some(McpOAuthTokens {
                    access_token: Some(tokens.access_token),
                    refresh_token: tokens.refresh_token,
                    expires_in: tokens.expires_in,
                    scope: tokens.scope,
                    token_type: "Bearer".to_string(),
                }))
            }
            .await;
            if let Err(error) = &exchanged
                && error
                    .downcast_ref::<crate::services::mcp::xaa::XaaTokenExchangeError>()
                    .is_some_and(|error| error.should_clear_id_token)
            {
                crate::services::mcp::xaa_idp_login::clear_idp_id_token(&idp.issuer)?;
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    "XAA: cleared id_token after exchange failure",
                );
            }
            exchanged
        }

        /// Maps to: CC `services/mcp/auth.ts:2090-2175`
        /// `ClaudeAuthProvider.refreshAuthorization`: under a lock in the
        /// config home that other Claude Code processes take too, the stored
        /// tokens are read again — another process may have refreshed them —
        /// and refreshed with the freshest refresh token. A lock that cannot
        /// be had is gone without.
        pub(super) async fn refresh_authorization(
            &self,
            mut refresh_token: String,
        ) -> anyhow::Result<Option<McpOAuthTokens>> {
            let Some(server_key) = self.server_key() else {
                return Ok(None);
            };
            // Deviation (user-decided): reading Claude Code's stores, this
            // port refuses the refresh itself (the SDK's
            // `refreshAuthorization`, before its request); the refusal comes
            // here instead, before Claude Code's own lock file is taken. CC's
            // order is lock → re-read → refresh. The cost: tokens Claude Code
            // has just refreshed, which the re-read under the lock would have
            // returned, are not picked up until a later `tokens()` reads past
            // the keychain cache (up to 30 s).
            crate::constants::oauth::refuse_write_to_claude_code_credential_stores(
                crate::constants::oauth::USE_CLAUDE_CODE_CREDENTIAL_STORES,
            )?;
            let claude_dir = crate::utils::env_utils::get_claude_config_home_dir();
            tokio::fs::create_dir_all(&claude_dir).await?;
            let lockfile_path = claude_dir.join(format!(
                "mcp-refresh-{}.lock",
                sanitized_server_key(&server_key)
            ));

            let mut release = None;
            for retry in 0..MAX_LOCK_RETRIES {
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    &format!("Acquiring refresh lock (attempt {})", retry + 1),
                );
                let server_name = self.server_name.clone();
                let options = crate::utils::lockfile::LockOptions {
                    realpath: Some(false),
                    on_compromised: Some(Arc::new(move |_| {
                        crate::utils::log::log_mcp_debug(
                            &server_name,
                            "Refresh lock was compromised",
                        );
                    })),
                    ..Default::default()
                };
                match crate::utils::lockfile::lock(&lockfile_path, options).await {
                    Ok(lock) => {
                        crate::utils::log::log_mcp_debug(
                            &self.server_name,
                            "Acquired refresh lock",
                        );
                        release = Some(lock);
                        break;
                    }
                    Err(error) if error.code() == Some("ELOCKED") => {
                        crate::utils::log::log_mcp_debug(
                            &self.server_name,
                            &format!(
                                "Refresh lock held by another process, waiting (attempt {}/{MAX_LOCK_RETRIES})",
                                retry + 1
                            ),
                        );
                        tokio::time::sleep(Duration::from_secs_f64(
                            1.0 + crate::utils::auth::math_random(),
                        ))
                        .await;
                    }
                    Err(error) => {
                        crate::utils::log::log_mcp_debug(
                            &self.server_name,
                            &format!(
                                "Failed to acquire refresh lock: {}, proceeding without lock",
                                error.code().unwrap_or("undefined")
                            ),
                        );
                        break;
                    }
                }
            }
            if release.is_none() {
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    &format!(
                        "Could not acquire refresh lock after {MAX_LOCK_RETRIES} retries, proceeding without lock"
                    ),
                );
            }

            let result = async {
                // Re-read tokens after acquiring lock — another process may have refreshed
                crate::utils::secure_storage::mac_os_keychain_helpers::clear_keychain_cache();
                if let Some(token_data) = mcp_oauth_entry_by_key(&server_key) {
                    if let Some(stored) = self.stored_tokens_fresh_for_five_minutes(&token_data) {
                        crate::utils::log::log_mcp_debug(
                            &self.server_name,
                            &format!(
                                "Another process already refreshed tokens (expires in {}s)",
                                stored.expires_in.unwrap_or(f64::NAN).floor()
                            ),
                        );
                        return Ok(Some(stored));
                    }
                    // Use the freshest refresh token from storage
                    if let Some(stored_refresh_token) = token_data
                        .get("refreshToken")
                        .and_then(Value::as_str)
                        .filter(|token| !token.is_empty())
                    {
                        refresh_token = stored_refresh_token.to_string();
                    }
                }
                self.do_refresh(&server_key, refresh_token).await
            }
            .await;

            if let Some(release) = release {
                match release.release().await {
                    Ok(()) => {
                        crate::utils::log::log_mcp_debug(&self.server_name, "Released refresh lock")
                    }
                    Err(_) => crate::utils::log::log_mcp_debug(
                        &self.server_name,
                        "Failed to release refresh lock",
                    ),
                }
            }
            result
        }

        /// The stored tokens as `refreshAuthorization` and `_doRefresh` return
        /// another process's refresh, when they expire in more than five
        /// minutes (`:2144-2158`, `:2292-2307`).
        fn stored_tokens_fresh_for_five_minutes(
            &self,
            token_data: &Value,
        ) -> Option<McpOAuthTokens> {
            let expires_in = token_data
                .get("expiresAt")
                .and_then(Value::as_f64)
                .map(|expires_at| (expires_at - now_ms() as f64) / 1000.0)
                .filter(|expires_in| *expires_in > 300.0)?;
            let string = |key: &str| {
                token_data
                    .get(key)
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            };
            Some(McpOAuthTokens {
                access_token: string("accessToken"),
                refresh_token: string("refreshToken"),
                expires_in: Some(expires_in),
                scope: string("scope"),
                token_type: "Bearer".to_string(),
            })
        }

        /// Maps to: CC `services/mcp/auth.ts:2177-2356`
        /// `ClaudeAuthProvider._doRefresh`: up to three attempts, each
        /// finding the authorization server's metadata (this provider's, the
        /// persisted discovery state's, else discovery) and the client, then
        /// refreshing; `tengu_mcp_oauth_refresh_success` or `_failure` with its
        /// reason; an `invalid_grant` reads the store once more before it
        /// clears the tokens; a timeout or a transient server error waits 1 s,
        /// then 2 s; any other failure gives no tokens.
        async fn do_refresh(
            &self,
            server_key: &str,
            refresh_token: String,
        ) -> anyhow::Result<Option<McpOAuthTokens>> {
            const MAX_ATTEMPTS: u32 = 3;
            let transport_type = match self.server_config.transport {
                Transport::Sse => "sse",
                _ => "http",
            };
            let mcp_server_base_url =
                crate::services::mcp::utils::get_logging_safe_mcp_base_url(&self.server_config);
            let emit_refresh_event = |success: bool, reason: Option<&str>| {
                let mut metadata = serde_json::Map::new();
                metadata.insert("transportType".to_string(), transport_type.into());
                if let Some(base_url) = &mcp_server_base_url {
                    metadata.insert("mcpServerBaseUrl".to_string(), base_url.clone().into());
                }
                if let Some(reason) = reason {
                    metadata.insert("reason".to_string(), reason.into());
                }
                crate::services::analytics::log_event(
                    if success {
                        "tengu_mcp_oauth_refresh_success"
                    } else {
                        "tengu_mcp_oauth_refresh_failure"
                    },
                    Value::Object(metadata),
                );
            };

            for attempt in 1..=MAX_ATTEMPTS {
                let outcome = self
                    .refresh_attempt(&refresh_token, &emit_refresh_event)
                    .await;
                let (message, retryable) = match outcome {
                    Ok(tokens) => return Ok(tokens),
                    Err(RefreshAttemptError::Refusal(error)) => return Err(error),
                    Err(RefreshAttemptError::InvalidGrant(message)) => {
                        // Invalid grant means the refresh token itself is
                        // invalid/revoked/expired. But another process may have
                        // already refreshed successfully — check first.
                        crate::utils::log::log_mcp_debug(
                            &self.server_name,
                            &format!("Token refresh failed with invalid_grant: {message}"),
                        );
                        crate::utils::secure_storage::mac_os_keychain_helpers::clear_keychain_cache(
                        );
                        if let Some(stored) =
                            mcp_oauth_entry_by_key(server_key).and_then(|token_data| {
                                self.stored_tokens_fresh_for_five_minutes(&token_data)
                            })
                        {
                            crate::utils::log::log_mcp_debug(
                                &self.server_name,
                                "Another process refreshed tokens, using those",
                            );
                            // Not emitted as success: the winning process
                            // emitted its own.
                            return Ok(Some(stored));
                        }
                        crate::utils::log::log_mcp_debug(
                            &self.server_name,
                            "No valid tokens in storage, clearing stored tokens",
                        );
                        self.invalidate_credentials(sdk::InvalidationScope::Tokens)
                            .await?;
                        emit_refresh_event(false, Some("invalid_grant"));
                        return Ok(None);
                    }
                    Err(RefreshAttemptError::Failed { message, retryable }) => (message, retryable),
                };
                if !retryable || attempt >= MAX_ATTEMPTS {
                    crate::utils::log::log_mcp_debug(
                        &self.server_name,
                        &format!("Token refresh failed: {message}"),
                    );
                    emit_refresh_event(
                        false,
                        Some(if retryable {
                            "transient_retries_exhausted"
                        } else {
                            "request_failed"
                        }),
                    );
                    return Ok(None);
                }
                let delay_ms = 1000_u64 << (attempt - 1); // 1s, 2s, 4s
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    &format!(
                        "Token refresh failed, retrying in {delay_ms}ms (attempt {attempt}/{MAX_ATTEMPTS})"
                    ),
                );
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            Ok(None)
        }

        /// The `try` block of one `_doRefresh` attempt (`:2209-2276`).
        async fn refresh_attempt(
            &self,
            refresh_token: &str,
            emit_refresh_event: &(dyn Fn(bool, Option<&str>) + Sync),
        ) -> Result<Option<McpOAuthTokens>, RefreshAttemptError> {
            crate::utils::log::log_mcp_debug(&self.server_name, "Starting token refresh");
            let Some((_, server_url)) = self.transport_and_url() else {
                return Ok(None);
            };

            // Reuse cached metadata: this provider's, the persisted discovery
            // state's, then RFC 9728 → RFC 8414 discovery.
            let mut metadata = self
                .metadata
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if metadata.is_none() {
                let cached = self
                    .discovery_state()
                    .await
                    .map_err(RefreshAttemptError::from_error)?;
                if let Some(cached) = cached {
                    if let Some(cached_metadata) = cached.authorization_server_metadata {
                        crate::utils::log::log_mcp_debug(
                            &self.server_name,
                            "Using persisted auth server metadata for refresh",
                        );
                        metadata = Some(cached_metadata);
                    } else if !cached.authorization_server_url.is_empty() {
                        crate::utils::log::log_mcp_debug(
                            &self.server_name,
                            &format!(
                                "Re-discovering metadata from persisted auth server URL: {}",
                                cached.authorization_server_url
                            ),
                        );
                        metadata = sdk::discover_authorization_server_metadata(
                            &cached.authorization_server_url,
                            &AuthFetch,
                        )
                        .await
                        .map_err(RefreshAttemptError::from_error)?;
                    }
                }
            }
            if metadata.is_none() {
                metadata = fetch_auth_server_metadata(
                    &self.server_name,
                    server_url,
                    oauth_configured_metadata_url(&self.server_config),
                    Some(&AuthFetch),
                    None,
                )
                .await
                .map_err(RefreshAttemptError::from_error)?;
            }
            let Some(metadata) = metadata else {
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    "Failed to discover OAuth metadata",
                );
                emit_refresh_event(false, Some("metadata_discovery_failed"));
                return Ok(None);
            };
            // Cache for future refreshes
            *self
                .metadata
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(metadata.clone());

            let client = self
                .client_information()
                .await
                .map_err(RefreshAttemptError::from_error)?;
            let Some(client) = client else {
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    "No client information available",
                );
                emit_refresh_event(false, Some("no_client_info"));
                return Ok(None);
            };

            // `resource: new URL(this.serverConfig.url)`.
            let resource = reqwest::Url::parse(server_url)
                .map_err(|error| RefreshAttemptError::from_error(error.into()))?;
            match sdk::refresh_authorization(
                server_url,
                Some(&metadata),
                &client,
                refresh_token,
                Some(&resource),
                &AuthFetch,
            )
            .await
            {
                Ok(new_tokens) => {
                    crate::utils::log::log_mcp_debug(&self.server_name, "Token refresh successful");
                    let refreshed = mcp_oauth_tokens(&new_tokens);
                    self.save_tokens(new_tokens)
                        .await
                        .map_err(RefreshAttemptError::from_error)?;
                    emit_refresh_event(true, None);
                    Ok(Some(refreshed))
                }
                Err(error) => Err(RefreshAttemptError::from_refresh_error(error)),
            }
        }
    }

    /// The server's `mcpOAuth` entry in `data`, an object, with the objects
    /// above it — what CC's spreads of `existingData.mcpOAuth?.[serverKey]`
    /// start the entry they write from.
    fn mcp_oauth_entry_mut<'a>(
        data: &'a mut Value,
        server_key: &str,
    ) -> &'a mut serde_json::Map<String, Value> {
        if !data.is_object() {
            *data = serde_json::json!({});
        }
        let mcp_oauth = data
            .as_object_mut()
            .expect("object checked above")
            .entry("mcpOAuth".to_string())
            .or_insert_with(|| serde_json::json!({}));
        if !mcp_oauth.is_object() {
            *mcp_oauth = serde_json::json!({});
        }
        let entry = mcp_oauth
            .as_object_mut()
            .expect("object checked above")
            .entry(server_key.to_string())
            .or_insert_with(|| serde_json::json!({}));
        if !entry.is_object() {
            *entry = serde_json::json!({});
        }
        entry.as_object_mut().expect("object checked above")
    }

    /// `existingData.mcpOAuth?.[serverKey]?.<key> || fallback`.
    fn truthy_or(entry: &serde_json::Map<String, Value>, key: &str, fallback: Value) -> Value {
        entry
            .get(key)
            .filter(|value| crate::utils::zod::js_to_boolean(value))
            .cloned()
            .unwrap_or(fallback)
    }

    /// Maps to: CC `services/mcp/auth.ts:1408-2088`, the methods of
    /// `ClaudeAuthProvider` the SDK's `auth()` and transports call.
    impl sdk::OAuthClientProvider for super::ClaudeAuthProvider {
        /// Maps to: CC `:1408-1410` `get redirectUrl`.
        fn redirect_url(&self) -> Option<String> {
            Some(self.redirect_uri.clone())
        }

        /// Maps to: CC `:1416-1434` `get clientMetadata`: a public client for
        /// the authorization code and refresh grants, with the scope of the
        /// metadata this provider holds.
        fn client_metadata(&self) -> OAuthClientMetadata {
            let mut metadata = OAuthClientMetadata {
                client_name: format!("Claude Code ({})", self.server_name),
                redirect_uris: vec![self.redirect_uri.clone()],
                grant_types: vec![
                    "authorization_code".to_string(),
                    "refresh_token".to_string(),
                ],
                response_types: vec!["code".to_string()],
                token_endpoint_auth_method: "none".to_string(), // Public client
                scope: None,
            };
            // Include scope from metadata if available
            let metadata_scope = get_scope_from_metadata(
                self.metadata
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_ref(),
            );
            if let Some(scope) = metadata_scope.filter(|scope| !scope.is_empty()) {
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    &format!("Using scope from metadata: {scope}"),
                );
                metadata.scope = Some(scope);
            }
            metadata
        }

        /// Maps to: CC `:1443-1452` `get clientMetadataUrl`: the CIMD URL
        /// (SEP-991), which `MCP_OAUTH_CLIENT_METADATA_URL` overrides.
        fn client_metadata_url(&self) -> Option<String> {
            if let Some(override_url) =
                crate::utils::process_env::var("MCP_OAUTH_CLIENT_METADATA_URL").truthy()
            {
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    &format!("Using CIMD URL from env: {override_url}"),
                );
                return Some(override_url);
            }
            Some(crate::constants::oauth::MCP_CLIENT_METADATA_URL.to_string())
        }

        /// Maps to: CC `:1473-1480` `state`: 32 random bytes in base64url,
        /// made once per provider.
        fn state(&self) -> BoxFuture<'_, anyhow::Result<String>> {
            Box::pin(async move {
                let mut state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if state.is_none() {
                    use base64::Engine as _;
                    let mut bytes = [0_u8; 32];
                    getrandom::fill(&mut bytes).map_err(|error| anyhow::anyhow!("{error}"))?;
                    *state = Some(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes));
                    crate::utils::log::log_mcp_debug(
                        &self.server_name,
                        "Generated new OAuth state",
                    );
                }
                Ok(state.clone().unwrap_or_default())
            })
        }

        /// Maps to: CC `:1482-1509` `clientInformation`: the client a
        /// registration or an earlier authorization stored, else the
        /// configured client ID with its configured secret.
        fn client_information(
            &self,
        ) -> BoxFuture<'_, anyhow::Result<Option<OAuthClientInformation>>> {
            Box::pin(async move {
                let Some(server_key) = self.server_key() else {
                    return Ok(None);
                };
                let data = read_credentials_json_for_update();
                // Check session credentials first (from DCR or previous auth)
                let stored = data
                    .get("mcpOAuth")
                    .and_then(|entries| entries.get(&server_key));
                if let Some(client_id) = stored
                    .and_then(|stored| stored.get("clientId"))
                    .and_then(Value::as_str)
                    .filter(|client_id| !client_id.is_empty())
                {
                    crate::utils::log::log_mcp_debug(&self.server_name, "Found client info");
                    return Ok(Some(OAuthClientInformation {
                        client_id: client_id.to_string(),
                        client_secret: stored
                            .and_then(|stored| stored.get("clientSecret"))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                    }));
                }
                // Fallback: pre-configured client ID from server config
                if let Some(client_id) =
                    oauth_configured_client_id(&self.server_config).filter(|id| !id.is_empty())
                {
                    crate::utils::log::log_mcp_debug(
                        &self.server_name,
                        "Using pre-configured client ID",
                    );
                    return Ok(Some(OAuthClientInformation {
                        client_id: client_id.to_string(),
                        client_secret: data
                            .get("mcpOAuthClientConfig")
                            .and_then(|configs| configs.get(&server_key))
                            .and_then(|config| config.get("clientSecret"))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                    }));
                }
                // If we don't have stored client info, return undefined to trigger registration
                crate::utils::log::log_mcp_debug(&self.server_name, "No client info found");
                Ok(None)
            })
        }

        /// Maps to: CC `:1511-1538` `saveClientInformation`: the client goes
        /// into the server's entry, which keeps or starts an empty access
        /// token and a zero expiry.
        fn save_client_information(
            &self,
            information: OAuthClientInformationFull,
        ) -> BoxFuture<'_, anyhow::Result<()>> {
            Box::pin(async move {
                let Some(server_key) = self.server_key() else {
                    return Ok(());
                };
                let _section = crate::utils::secure_storage::enter_store_section();
                let mut existing_data = read_credentials_json_for_update();
                let entry = mcp_oauth_entry_mut(&mut existing_data, &server_key);
                entry.insert("serverName".to_string(), self.server_name.clone().into());
                match self.server_config.url.clone() {
                    Some(url) => entry.insert("serverUrl".to_string(), url.into()),
                    None => entry.remove("serverUrl"),
                };
                entry.insert("clientId".to_string(), information.client.client_id.into());
                match information.client.client_secret {
                    Some(secret) => entry.insert("clientSecret".to_string(), secret.into()),
                    None => entry.remove("clientSecret"),
                };
                // Provide default values for required fields if not present
                let access_token = truthy_or(entry, "accessToken", Value::String(String::new()));
                entry.insert("accessToken".to_string(), access_token);
                let expires_at = truthy_or(entry, "expiresAt", Value::from(0));
                entry.insert("expiresAt".to_string(), expires_at);
                crate::utils::secure_storage::get_secure_storage().update(&existing_data)?;
                Ok(())
            })
        }

        fn tokens(&self) -> BoxFuture<'_, anyhow::Result<Option<OAuthTokens>>> {
            // The inherent `tokens`, CC's method; its object is the SDK's
            // tokens. Representation deviation: a stored entry without an
            // access token, which CC hands on as `undefined`, is an empty one.
            Box::pin(async move {
                Ok(super::ClaudeAuthProvider::tokens(self)
                    .await?
                    .map(|tokens| OAuthTokens {
                        access_token: tokens.access_token.unwrap_or_default(),
                        id_token: None,
                        token_type: tokens.token_type,
                        expires_in: tokens.expires_in,
                        scope: tokens.scope,
                        refresh_token: tokens.refresh_token,
                    }))
            })
        }

        /// Maps to: CC `:2037-2088` `discoveryState`: the persisted state
        /// when it names the authorization server, else the configured
        /// metadata URL's metadata.
        fn discovery_state(
            &self,
        ) -> BoxFuture<'_, anyhow::Result<Option<sdk::OAuthDiscoveryState>>> {
            Box::pin(async move {
                let Some((server_key, (_, server_url))) =
                    self.server_key().zip(self.transport_and_url())
                else {
                    return Ok(None);
                };
                let cached = mcp_oauth_entry_by_key(&server_key)
                    .and_then(|entry| entry.get("discoveryState").cloned());
                if let Some(cached) = cached.as_ref()
                    && let Some(authorization_server_url) = cached
                        .get("authorizationServerUrl")
                        .and_then(Value::as_str)
                        .filter(|url| !url.is_empty())
                {
                    crate::utils::log::log_mcp_debug(
                        &self.server_name,
                        &format!(
                            "Returning cached discovery state (authServer: {authorization_server_url})"
                        ),
                    );
                    // Older builds persisted the metadata blobs too; CC casts them
                    // back as they are.
                    return Ok(Some(sdk::OAuthDiscoveryState {
                        authorization_server_url: authorization_server_url.to_string(),
                        resource_metadata_url: cached
                            .get("resourceMetadataUrl")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        resource_metadata: cached
                            .get("resourceMetadata")
                            .and_then(|value| OAuthProtectedResourceMetadata::parse(value).ok()),
                        authorization_server_metadata: cached
                            .get("authorizationServerMetadata")
                            .and_then(SdkAuthorizationServerMetadata::from_cached),
                    }));
                }

                // Check config hint for direct metadata URL
                if let Some(metadata_url) = oauth_configured_metadata_url(&self.server_config) {
                    crate::utils::log::log_mcp_debug(
                        &self.server_name,
                        &format!("Fetching metadata from configured URL: {metadata_url}"),
                    );
                    match fetch_auth_server_metadata(
                        &self.server_name,
                        server_url,
                        Some(metadata_url),
                        None,
                        None,
                    )
                    .await
                    {
                        Ok(Some(metadata)) => {
                            return Ok(Some(sdk::OAuthDiscoveryState {
                                authorization_server_url: metadata.issuer.clone(),
                                resource_metadata_url: None,
                                resource_metadata: None,
                                authorization_server_metadata: Some(metadata),
                            }));
                        }
                        Ok(None) => {}
                        Err(error) if crate::utils::auth::is_credential_store_refusal(&error) => {
                            return Err(error);
                        }
                        Err(error) => crate::utils::log::log_mcp_debug(
                            &self.server_name,
                            &format!("Failed to fetch from configured metadata URL: {error}"),
                        ),
                    }
                }
                Ok(None)
            })
        }

        /// Maps to: CC `:1997-2035` `saveDiscoveryState`: the URLs alone —
        /// the metadata blobs would overflow the macOS keychain's line limit
        /// (CC #30337), and the SDK fetches them again.
        fn save_discovery_state(
            &self,
            state: sdk::OAuthDiscoveryState,
        ) -> BoxFuture<'_, anyhow::Result<()>> {
            Box::pin(async move {
                let Some(server_key) = self.server_key() else {
                    return Ok(());
                };
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    &format!(
                        "Saving discovery state (authServer: {})",
                        state.authorization_server_url
                    ),
                );
                let _section = crate::utils::secure_storage::enter_store_section();
                let mut existing_data = read_credentials_json_for_update();
                let entry = mcp_oauth_entry_mut(&mut existing_data, &server_key);
                entry.insert("serverName".to_string(), self.server_name.clone().into());
                match self.server_config.url.clone() {
                    Some(url) => entry.insert("serverUrl".to_string(), url.into()),
                    None => entry.remove("serverUrl"),
                };
                let access_token = truthy_or(entry, "accessToken", Value::String(String::new()));
                entry.insert("accessToken".to_string(), access_token);
                let expires_at = truthy_or(entry, "expiresAt", Value::from(0));
                entry.insert("expiresAt".to_string(), expires_at);
                let mut discovery_state = serde_json::json!({
                    "authorizationServerUrl": state.authorization_server_url,
                });
                if let Some(resource_metadata_url) = state.resource_metadata_url {
                    discovery_state["resourceMetadataUrl"] = resource_metadata_url.into();
                }
                entry.insert("discoveryState".to_string(), discovery_state);
                crate::utils::secure_storage::get_secure_storage().update(&existing_data)?;
                Ok(())
            })
        }

        /// Maps to: CC `:1852-1944` `redirectToAuthorization`: the scopes of
        /// the authorization URL, else of the metadata, kept; a transport's
        /// provider persists them as the server's step-up scope for the next
        /// authorization and goes no further; a flow's opens the browser.
        fn redirect_to_authorization(
            &self,
            authorization_url: url::Url,
        ) -> BoxFuture<'_, anyhow::Result<()>> {
            Box::pin(async move {
                // Extract and store scopes from the authorization URL for later use in token exchange
                let scopes = authorization_url
                    .query_pairs()
                    .find(|(key, _)| key == "scope")
                    .map(|(_, value)| value.into_owned());
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    &format!(
                        "Authorization URL: {}",
                        redact_sensitive_url_params(authorization_url.as_str())
                    ),
                );
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    &format!(
                        "Scopes in URL: {}",
                        scopes
                            .as_deref()
                            .filter(|scopes| !scopes.is_empty())
                            .unwrap_or("NOT FOUND")
                    ),
                );
                {
                    let mut kept = self
                        .scopes
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(scopes) = scopes.filter(|scopes| !scopes.is_empty()) {
                        crate::utils::log::log_mcp_debug(
                            &self.server_name,
                            &format!("Captured scopes from authorization URL: {scopes}"),
                        );
                        *kept = Some(scopes);
                    } else {
                        // If no scope in URL, try to get it from metadata
                        let metadata_scope = get_scope_from_metadata(
                            self.metadata
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .as_ref(),
                        )
                        .filter(|scope| !scope.is_empty());
                        if let Some(metadata_scope) = metadata_scope {
                            crate::utils::log::log_mcp_debug(
                                &self.server_name,
                                &format!("Using scopes from metadata: {metadata_scope}"),
                            );
                            *kept = Some(metadata_scope);
                        } else {
                            crate::utils::log::log_mcp_debug(
                                &self.server_name,
                                "No scopes available from URL or metadata",
                            );
                        }
                    }
                }

                // Persist scope for step-up auth: only when the transport-attached provider
                // (handleRedirection=false) receives a step-up 401. The SDK calls auth()
                // which calls redirectToAuthorization with the new scope. We persist it
                // so the next performMCPOAuthFlow can use it without an extra probe request.
                let kept = self
                    .scopes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
                    .filter(|scopes| !scopes.is_empty());
                if let Some(scopes) = kept.filter(|_| !self.handle_redirection)
                    && let Some(server_key) = self.server_key()
                {
                    let _section = crate::utils::secure_storage::enter_store_section();
                    let mut existing_data = read_credentials_json_for_update();
                    if let Some(existing) = existing_data
                        .get_mut("mcpOAuth")
                        .and_then(|entries| entries.get_mut(&server_key))
                        .and_then(Value::as_object_mut)
                    {
                        existing.insert("stepUpScope".to_string(), scopes.clone().into());
                        crate::utils::secure_storage::get_secure_storage()
                            .update(&existing_data)?;
                        crate::utils::log::log_mcp_debug(
                            &self.server_name,
                            &format!("Persisted step-up scope: {scopes}"),
                        );
                    }
                }

                if !self.handle_redirection {
                    crate::utils::log::log_mcp_debug(
                        &self.server_name,
                        "Redirection handling is disabled, skipping redirect",
                    );
                    return Ok(());
                }

                // Validate URL scheme for security
                let url_string = authorization_url.to_string();
                if !url_string.starts_with("http://") && !url_string.starts_with("https://") {
                    anyhow::bail!("Invalid authorization URL: must use http:// or https:// scheme");
                }
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    "Redirecting to authorization URL",
                );
                let redacted_url = redact_sensitive_url_params(&url_string);
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    &format!("Authorization URL: {redacted_url}"),
                );
                // Notify the UI about the authorization URL BEFORE opening the browser,
                // so users can see the URL as a fallback if the browser fails to open
                if let Some(callback) = &self.on_authorization_url_callback {
                    callback(url_string.clone());
                }
                if !self.skip_browser_open {
                    crate::utils::log::log_mcp_debug(
                        &self.server_name,
                        &format!("Opening authorization URL: {redacted_url}"),
                    );
                    let success = crate::utils::browser::open_browser(&url_string).await?;
                    if !success {
                        crate::utils::log::log_mcp_debug(
                            &self.server_name,
                            "Browser didn't open automatically. URL is shown in UI.",
                        );
                    }
                } else {
                    crate::utils::log::log_mcp_debug(
                        &self.server_name,
                        &format!(
                            "Skipping browser open (skipBrowserOpen=true). URL: {redacted_url}"
                        ),
                    );
                }
                Ok(())
            })
        }

        /// Maps to: CC `:1946-1949` `saveCodeVerifier`.
        fn save_code_verifier(&self, code_verifier: String) -> BoxFuture<'_, anyhow::Result<()>> {
            Box::pin(async move {
                crate::utils::log::log_mcp_debug(&self.server_name, "Saving code verifier");
                *self
                    .code_verifier
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(code_verifier);
                Ok(())
            })
        }

        /// Maps to: CC `:1951-1958` `codeVerifier`.
        fn code_verifier(&self) -> BoxFuture<'_, anyhow::Result<String>> {
            Box::pin(async move {
                let code_verifier = self
                    .code_verifier
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
                    .filter(|code_verifier| !code_verifier.is_empty());
                let Some(code_verifier) = code_verifier else {
                    crate::utils::log::log_mcp_debug(&self.server_name, "No code verifier saved");
                    anyhow::bail!("No code verifier saved");
                };
                crate::utils::log::log_mcp_debug(&self.server_name, "Returning code verifier");
                Ok(code_verifier)
            })
        }

        /// Maps to: CC `:1960-1995` `invalidateCredentials`: for a server with
        /// a stored entry, the entry or its tokens — the two scopes it is
        /// called with (its `client`, `verifier` and `discovery` cases come
        /// with a caller).
        fn invalidate_credentials(
            &self,
            scope: sdk::InvalidationScope,
        ) -> BoxFuture<'_, anyhow::Result<()>> {
            Box::pin(async move {
                let _section = crate::utils::secure_storage::enter_store_section();
                let Some(mut existing_data) =
                    crate::utils::secure_storage::get_secure_storage().read()
                else {
                    return Ok(());
                };
                if !existing_data
                    .get("mcpOAuth")
                    .is_some_and(crate::utils::zod::js_to_boolean)
                {
                    return Ok(());
                }
                let Some(server_key) = self.server_key() else {
                    return Ok(());
                };
                let Some(mcp_oauth) = existing_data
                    .get_mut("mcpOAuth")
                    .and_then(Value::as_object_mut)
                else {
                    return Ok(());
                };
                let Some(token_data) = mcp_oauth
                    .get_mut(&server_key)
                    .filter(|token_data| crate::utils::zod::js_to_boolean(token_data))
                    .and_then(Value::as_object_mut)
                else {
                    return Ok(());
                };
                let label = match scope {
                    sdk::InvalidationScope::All => {
                        mcp_oauth.remove(&server_key);
                        "all"
                    }
                    sdk::InvalidationScope::Tokens => {
                        token_data.insert("accessToken".to_string(), Value::String(String::new()));
                        token_data.remove("refreshToken");
                        token_data.insert("expiresAt".to_string(), Value::from(0));
                        "tokens"
                    }
                };
                crate::utils::secure_storage::get_secure_storage().update(&existing_data)?;
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    &format!("Invalidated credentials (scope: {label})"),
                );
                Ok(())
            })
        }

        /// Maps to: CC `:1704-1730` `saveTokens`: the step-up is settled, and
        /// the server's entry takes the tokens — a missing refresh token or
        /// scope leaving none, as `JSON.stringify` drops `undefined`, and a
        /// missing or zero lifetime counting as an hour. As CC, a store that
        /// reports the update unsuccessful is not an error; the credential
        /// refusals are.
        fn save_tokens(&self, tokens: OAuthTokens) -> BoxFuture<'_, anyhow::Result<()>> {
            Box::pin(async move {
                let Some(server_key) = self.server_key() else {
                    return Ok(());
                };
                *self
                    .pending_step_up_scope
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                crate::utils::log::log_mcp_debug(&self.server_name, "Saving tokens");
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    &format!(
                        "Token expires in: {}",
                        tokens.expires_in.map_or_else(
                            || "undefined".to_string(),
                            crate::utils::zod::javascript_number_to_string
                        )
                    ),
                );
                crate::utils::log::log_mcp_debug(
                    &self.server_name,
                    &format!(
                        "Has refresh token: {}",
                        tokens
                            .refresh_token
                            .as_deref()
                            .is_some_and(|token| !token.is_empty())
                    ),
                );
                let _section = crate::utils::secure_storage::enter_store_section();
                let mut existing_data = read_credentials_json_for_update();
                let entry = mcp_oauth_entry_mut(&mut existing_data, &server_key);
                entry.insert("serverName".to_string(), self.server_name.clone().into());
                match self.server_config.url.clone() {
                    Some(url) => entry.insert("serverUrl".to_string(), url.into()),
                    None => entry.remove("serverUrl"),
                };
                entry.insert("accessToken".to_string(), tokens.access_token.into());
                match tokens.refresh_token {
                    Some(refresh_token) => {
                        entry.insert("refreshToken".to_string(), refresh_token.into())
                    }
                    None => entry.remove("refreshToken"),
                };
                // `(tokens.expires_in || 3600)`: zero and NaN count as absent.
                let expires_in = tokens
                    .expires_in
                    .filter(|seconds| *seconds != 0.0 && !seconds.is_nan())
                    .unwrap_or(3600.0);
                entry.insert(
                    "expiresAt".to_string(),
                    crate::utils::zod::js_number_to_json(now_ms() as f64 + expires_in * 1000.0),
                );
                match tokens.scope {
                    Some(scope) => entry.insert("scope".to_string(), scope.into()),
                    None => entry.remove("scope"),
                };
                crate::utils::secure_storage::get_secure_storage().update(&existing_data)?;
                Ok(())
            })
        }
    }

    /// Maps to: CC `services/mcp/auth.ts:100-125` `redactSensitiveUrlParams`:
    /// the OAuth parameters that could enable CSRF or session fixation
    /// redacted for logs; a URL that cannot be parsed as it is.
    fn redact_sensitive_url_params(url: &str) -> String {
        const SENSITIVE_OAUTH_PARAMS: [&str; 5] =
            ["state", "nonce", "code_challenge", "code_verifier", "code"];
        let Ok(mut parsed_url) = url::Url::parse(url) else {
            return url.to_string();
        };
        for param in SENSITIVE_OAUTH_PARAMS {
            if parsed_url.query_pairs().any(|(key, _)| key == param) {
                sdk::search_params_set(&mut parsed_url, param, "[REDACTED]");
            }
        }
        parsed_url.to_string()
    }

    /// Maps to: CC `services/mcp/auth.ts:641-645` `XaaFailureStage`.
    #[derive(Clone, Copy)]
    enum XaaFailureStage {
        IdpLogin,
        Discovery,
        TokenExchange,
        JwtBearer,
    }

    impl XaaFailureStage {
        fn as_str(self) -> &'static str {
            match self {
                Self::IdpLogin => "idp_login",
                Self::Discovery => "discovery",
                Self::TokenExchange => "token_exchange",
                Self::JwtBearer => "jwt_bearer",
            }
        }
    }

    /// Maps to: CC `services/mcp/auth.ts:647-845` `performMCPXaaAuth`: the
    /// IdP's id_token (cached, or one OIDC browser pop), the RFC 8693 + RFC
    /// 7523 exchange, the tokens saved in the server's slot; an abort is
    /// `AuthenticationCancelledError`, any other failure the flow's failure
    /// event with the stage it failed at.
    ///
    /// Deviation (L2): a credential refusal is the flow's failure as it is —
    /// not made a cancellation when the signal is aborted too; from the
    /// cached id_token's clear, in place of the exchange's error (CC's clear
    /// does not throw); from the tokens' write, with the failure event where
    /// CC logs its success.
    async fn perform_mcp_xaa_auth(
        server_name: &str,
        config: &ScopedMcpServerConfig,
        server_key: &str,
        server_url: &str,
        on_authorization_url: Option<McpAuthorizationUrlCallback>,
        abort_signal: Option<&McpOAuthAbortSignal>,
        skip_browser_open: bool,
    ) -> anyhow::Result<()> {
        if !is_xaa_server(config) {
            anyhow::bail!("XAA: oauth.xaa must be set"); // guarded by caller
        }

        // IdP config comes from user-level settings, not per-server.
        let Some(idp) = crate::services::mcp::xaa_idp_login::get_xaa_idp_settings() else {
            anyhow::bail!(
                "XAA: no IdP connection configured. Run 'claude mcp xaa setup --issuer <url> --client-id <id> --client-secret' to configure."
            );
        };

        let Some(client_id) = oauth_configured_client_id(config).map(ToOwned::to_owned) else {
            anyhow::bail!(
                "XAA: server '{server_name}' needs an AS client_id. Re-add with --client-id."
            );
        };

        let Some(client_secret) =
            get_mcp_client_config(server_name, config)?.filter(|secret| !secret.is_empty())
        else {
            // Diagnostic context for serverKey mismatch debugging. Only
            // computed on the error path.
            let have_keys = read_credentials_json_for_update()
                .get("mcpOAuthClientConfig")
                .and_then(Value::as_object)
                .map(|configs| configs.keys().cloned().collect::<Vec<_>>())
                .unwrap_or_default();
            let headers_for_logging = Value::Object(
                config
                    .headers
                    .iter()
                    .map(|(name, value)| {
                        let value = if name.to_lowercase() == "authorization" {
                            "[REDACTED]".to_string()
                        } else {
                            value.clone()
                        };
                        (name.clone(), Value::String(value))
                    })
                    .collect(),
            );
            crate::utils::log::log_mcp_debug(
                server_name,
                &format!(
                    "XAA: secret lookup miss. wanted={server_key} have=[{}] configHeaders={}",
                    have_keys.join(", "),
                    crate::utils::slow_operations::json_stringify(&headers_for_logging, 0)
                ),
            );
            anyhow::bail!(
                "XAA: AS client secret not found for '{server_name}'. Re-add with --client-secret."
            );
        };

        crate::utils::log::log_mcp_debug(server_name, "XAA: starting cross-app access flow");

        // IdP client secret lives in a separate keychain slot (keyed by IdP
        // issuer), NOT the AS secret — different trust domain. Optional: if
        // absent, PKCE-only.
        let idp_client_secret =
            crate::services::mcp::xaa_idp_login::get_idp_client_secret(&idp.issuer);

        // Peek the cache first so idTokenCacheHit is reported before
        // acquireIdpIdToken potentially writes a fresh one.
        let id_token_cache_hit =
            crate::services::mcp::xaa_idp_login::get_cached_idp_id_token(&idp.issuer).is_some();

        // `if (abortSignal?.aborted) throw new AuthenticationCancelledError()`
        // — except over a credential refusal, which is returned as it is.
        let cancelled = |error: &anyhow::Error| {
            abort_signal.is_some_and(McpOAuthAbortSignal::is_aborted)
                && !crate::utils::auth::is_credential_store_refusal(error)
        };
        let mut failure_stage = XaaFailureStage::IdpLogin;
        let attempt: anyhow::Result<()> = async {
            let id_token = match crate::services::mcp::xaa_idp_login::acquire_idp_id_token(
                crate::services::mcp::xaa_idp_login::IdpLoginOptions {
                    idp_issuer: idp.issuer.clone(),
                    idp_client_id: idp.client_id.clone(),
                    idp_client_secret: idp_client_secret.clone(),
                    callback_port: idp.callback_port,
                    on_authorization_url,
                    skip_browser_open,
                    abort_signal: abort_signal.cloned(),
                },
            )
            .await
            {
                Ok(id_token) => id_token,
                Err(error) if cancelled(&error) => {
                    return Err(AuthenticationCancelledError.into());
                }
                Err(error) => return Err(error),
            };

            // Discover the IdP's token endpoint for the RFC 8693 exchange.
            failure_stage = XaaFailureStage::Discovery;
            let oidc = crate::services::mcp::xaa_idp_login::discover_oidc(&idp.issuer).await?;

            // performCrossAppAccess throws XaaTokenExchangeError for the IdP
            // leg and "jwt-bearer grant failed" for the AS leg.
            failure_stage = XaaFailureStage::TokenExchange;
            let tokens = match crate::services::mcp::xaa::perform_cross_app_access(
                server_url,
                crate::services::mcp::xaa::XaaConfig {
                    client_id: client_id.clone(),
                    client_secret: client_secret.clone(),
                    idp_client_id: idp.client_id.clone(),
                    idp_client_secret: idp_client_secret.clone(),
                    idp_id_token: id_token,
                    idp_token_endpoint: oidc.token_endpoint,
                },
                server_name,
                abort_signal,
            )
            .await
            {
                Ok(tokens) => tokens,
                Err(error) if cancelled(&error) => {
                    return Err(AuthenticationCancelledError.into());
                }
                Err(error) => {
                    let message = error.to_string();
                    // If the IdP says the id_token is bad, drop it from the
                    // cache so the next attempt does a fresh IdP login.
                    if let Some(exchange) =
                        error.downcast_ref::<crate::services::mcp::xaa::XaaTokenExchangeError>()
                    {
                        if exchange.should_clear_id_token {
                            crate::services::mcp::xaa_idp_login::clear_idp_id_token(&idp.issuer)?;
                            crate::utils::log::log_mcp_debug(
                                server_name,
                                "XAA: cleared cached id_token after token-exchange failure",
                            );
                        }
                    } else if message.contains("PRM discovery failed")
                        || message.contains("AS metadata discovery failed")
                        || message.contains("no authorization server supports jwt-bearer")
                    {
                        // PRM + AS discovery run before the actual exchange.
                        failure_stage = XaaFailureStage::Discovery;
                    } else if message.contains("jwt-bearer") {
                        failure_stage = XaaFailureStage::JwtBearer;
                    }
                    return Err(error);
                }
            };

            persist_mcp_xaa_tokens(
                server_name,
                server_key,
                server_url,
                &client_id,
                &client_secret,
                &tokens,
            )?;

            crate::utils::log::log_mcp_debug(server_name, "XAA: tokens saved");
            crate::services::analytics::log_event(
                "tengu_mcp_oauth_flow_success",
                serde_json::json!({
                    "authMethod": "xaa",
                    "idTokenCacheHit": id_token_cache_hit,
                }),
            );
            Ok(())
        }
        .await;
        match attempt {
            // User-initiated cancel (Esc during IdP browser pop) isn't a failure.
            Err(error) if error.is::<AuthenticationCancelledError>() => Err(error),
            Err(error) => {
                crate::services::analytics::log_event(
                    "tengu_mcp_oauth_flow_failure",
                    serde_json::json!({
                        "authMethod": "xaa",
                        "xaaFailureStage": failure_stage.as_str(),
                        "idTokenCacheHit": id_token_cache_hit,
                    }),
                );
                Err(error)
            }
            Ok(()) => Ok(()),
        }
    }

    /// Maps to: CC `services/mcp/auth.ts:381-459` `revokeToken`: an RFC 7009
    /// revocation, the client authenticated as the server advertises (HTTP
    /// Basic of the URI-encoded pair, or in the body), a client ID alone in
    /// the body; on a 401 with an access token, once more with Bearer auth
    /// and no client in the body.
    pub(super) async fn revoke_token(
        server_name: &str,
        endpoint: &str,
        token: &str,
        token_type_hint: &str,
        client_id: Option<&str>,
        client_secret: Option<&str>,
        access_token: Option<&str>,
        auth_method: &str,
    ) -> anyhow::Result<()> {
        let mut params = vec![("token", token), ("token_type_hint", token_type_hint)];
        let mut authorization = None;
        // RFC 7009 §2.1 requires client auth per RFC 6749 §2.3.
        match (client_id, client_secret) {
            (Some(client_id), Some(client_secret)) => {
                if auth_method == "client_secret_post" {
                    params.push(("client_id", client_id));
                    params.push(("client_secret", client_secret));
                } else {
                    use base64::Engine as _;
                    let basic = base64::engine::general_purpose::STANDARD.encode(format!(
                        "{}:{}",
                        crate::utils::string_utils::encode_uri_component(client_id),
                        crate::utils::string_utils::encode_uri_component(client_secret)
                    ));
                    authorization = Some(format!("Basic {basic}"));
                }
            }
            (Some(client_id), None) => params.push(("client_id", client_id)),
            (None, _) => crate::utils::log::log_mcp_debug(
                server_name,
                &format!(
                    "No client_id available for {token_type_hint} revocation - server may reject"
                ),
            ),
        }

        // `axios.post` through the global interceptor: no timeout, and a
        // status outside 2xx rejects.
        let client = crate::utils::proxy::create_axios_instance()?.build()?;
        let post = |params: &[(&str, &str)], authorization: Option<&str>| {
            let mut request = client
                .post(endpoint)
                .header(
                    reqwest::header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                )
                // `URLSearchParams#toString`.
                .body(
                    url::form_urlencoded::Serializer::new(String::new())
                        .extend_pairs(params)
                        .finish(),
                );
            if let Some(authorization) = authorization {
                request = request.header(reqwest::header::AUTHORIZATION, authorization);
            }
            request
        };
        let request = post(&params, authorization.as_deref());
        // Deviation (L2, user-authorized OAuth safety gate): CC
        // `services/mcp/auth.ts:381-459` sends the prepared RFC 7009 request.
        // Cometix rejects at the final credential HTTP outlet.
        if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
            return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
        }
        let status = request.send().await?.status();
        if status.is_success() {
            crate::utils::log::log_mcp_debug(
                server_name,
                &format!("Successfully revoked {token_type_hint}"),
            );
            return Ok(());
        }
        // Fallback for non-RFC-7009-compliant servers that require Bearer auth
        let Some(access_token) =
            access_token.filter(|_| status == reqwest::StatusCode::UNAUTHORIZED)
        else {
            // Not a success, so axios's rejection.
            return Err(anyhow::anyhow!(
                "Request failed with status code {}",
                status.as_u16()
            ));
        };
        crate::utils::log::log_mcp_debug(
            server_name,
            &format!("Got 401, retrying {token_type_hint} revocation with Bearer auth"),
        );
        // RFC 6749 §2.3.1: must not send more than one auth method. The retry
        // switches to Bearer — clear any client creds from the body.
        params.retain(|(key, _)| *key != "client_id" && *key != "client_secret");
        let request = post(&params, Some(&format!("Bearer {access_token}")));
        // Deviation (L2, same OAuth safety gate): the source's
        // non-compliant Bearer retry is independently guarded so no
        // alternate revocation send bypasses the product switch.
        if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
            return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
        }
        let status = request.send().await?.status();
        if let Some(error) = crate::services::oauth::client::axios_status_error(status) {
            return Err(error);
        }
        crate::utils::log::log_mcp_debug(
            server_name,
            &format!("Successfully revoked {token_type_hint} with Bearer auth"),
        );
        Ok(())
    }

    /// Maps to: CC `services/mcp/auth.ts:467-618` `revokeServerTokens`:
    /// nothing when no MCP OAuth is stored; else a best-effort revocation of
    /// the server's tokens, the server's entry cleared whatever came of it,
    /// and with `preserve_step_up_state`, the step-up scope and the two
    /// discovery URLs written back for the next `performMCPOAuthFlow`.
    ///
    /// Deviation, as in the outlets it reaches: the two credential refusals
    /// (the L2 OAuth gate, Claude Code's read-only stores) are returned, not
    /// logged as a failed revocation, and come before anything changes.
    pub async fn revoke_server_tokens(
        server_name: &str,
        config: &ScopedMcpServerConfig,
        preserve_step_up_state: bool,
    ) -> anyhow::Result<()> {
        let transport_type = oauth_transport_type(config)?;
        let server_url = config
            .url
            .as_deref()
            .filter(|url| !url.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("MCP OAuth server is missing URL"))?;
        let truthy = crate::utils::zod::js_to_boolean;
        let storage = crate::utils::secure_storage::get_secure_storage();
        let Some(mcp_oauth) = storage
            .read()
            .and_then(|data| data.get("mcpOAuth").filter(|value| truthy(value)).cloned())
        else {
            return Ok(());
        };
        let server_key = get_server_key(server_name, transport_type, server_url, &config.headers);
        let token_data = mcp_oauth.get(&server_key).filter(|value| truthy(value));
        // Deviation (user-authorized): revoking spends the tokens on the
        // server, so with Claude Code's stores read-only it would invalidate
        // Claude Code's tokens without being able to clear them — refused
        // before anything is sent, as a refresh is.
        crate::constants::oauth::refuse_write_to_claude_code_credential_stores(
            crate::constants::oauth::USE_CLAUDE_CODE_CREDENTIAL_STORES,
        )?;

        // Attempt server-side revocation if there are tokens to revoke (best-effort)
        let has_token = |key: &str| {
            token_data
                .and_then(|data| data.get(key))
                .is_some_and(truthy)
        };
        if let Some(token_data) =
            token_data.filter(|_| has_token("accessToken") || has_token("refreshToken"))
        {
            fn string_value(value: Option<&Value>) -> Option<&str> {
                value.and_then(Value::as_str)
            }
            fn truthy_string(value: Option<&str>) -> Option<&str> {
                value.filter(|value| !value.is_empty())
            }
            // CC's `try` (`:481-570`); a refusal (L2) leaves it as it is.
            let revoked = async {
                // For XAA (and any PRM-discovered auth), the AS is at a different host
                // than the MCP URL — use the persisted discoveryState if we have it.
                let as_url = string_value(
                    token_data
                        .get("discoveryState")
                        .and_then(|state| state.get("authorizationServerUrl")),
                )
                .unwrap_or(server_url);
                let metadata = fetch_auth_server_metadata(
                    server_name,
                    as_url,
                    oauth_configured_metadata_url(config),
                    None,
                    None,
                )
                .await?;
                let Some(metadata) = metadata else {
                    crate::utils::log::log_mcp_debug(server_name, "No OAuth metadata found");
                    return Ok(());
                };
                let Some(revocation_endpoint) = metadata
                    .revocation_endpoint
                    .as_deref()
                    .filter(|endpoint| !endpoint.is_empty())
                else {
                    crate::utils::log::log_mcp_debug(
                        server_name,
                        "Server does not support token revocation",
                    );
                    return Ok(());
                };
                // RFC 7009 defines revocation_endpoint_auth_methods_supported
                // separately from the token endpoint's list; prefer it if present.
                let methods = |key: &str| {
                    metadata
                        .raw
                        .get(key)
                        .and_then(Value::as_array)
                        .map(|methods| methods.iter().filter_map(Value::as_str).collect::<Vec<_>>())
                };
                let auth_methods = methods("revocation_endpoint_auth_methods_supported")
                    .or_else(|| methods("token_endpoint_auth_methods_supported"));
                let auth_method = if auth_methods.is_some_and(|methods| {
                    !methods.contains(&"client_secret_basic")
                        && methods.contains(&"client_secret_post")
                }) {
                    "client_secret_post"
                } else {
                    "client_secret_basic"
                };
                crate::utils::log::log_mcp_debug(
                    server_name,
                    &format!("Revoking tokens via {revocation_endpoint} ({auth_method})"),
                );

                let client_id = truthy_string(string_value(token_data.get("clientId")));
                let client_secret = truthy_string(string_value(token_data.get("clientSecret")));
                let access_token = truthy_string(string_value(token_data.get("accessToken")));
                // Revoke refresh token first (more important - prevents future access
                // token generation), then the access token (may already be
                // invalidated by refresh token revocation).
                for (token, token_type_hint) in [
                    (
                        truthy_string(string_value(token_data.get("refreshToken"))),
                        "refresh_token",
                    ),
                    (access_token, "access_token"),
                ] {
                    let Some(token) = token else {
                        continue;
                    };
                    match revoke_token(
                        server_name,
                        revocation_endpoint,
                        token,
                        token_type_hint,
                        client_id,
                        client_secret,
                        access_token,
                        auth_method,
                    )
                    .await
                    {
                        Ok(()) => {}
                        Err(error) if crate::utils::auth::is_credential_store_refusal(&error) => {
                            return Err(error);
                        }
                        // Log but continue
                        Err(error) => crate::utils::log::log_mcp_debug(
                            server_name,
                            &format!(
                                "Failed to revoke {}: {error}",
                                token_type_hint.replace('_', " ")
                            ),
                        ),
                    }
                }
                Ok::<(), anyhow::Error>(())
            }
            .await;
            match revoked {
                Ok(()) => {}
                Err(error) if crate::utils::auth::is_credential_store_refusal(&error) => {
                    return Err(error);
                }
                // Log error but don't throw - revocation is best-effort
                Err(error) => crate::utils::log::log_mcp_debug(
                    server_name,
                    &format!("Failed to revoke tokens: {error}"),
                ),
            }
        } else {
            crate::utils::log::log_mcp_debug(server_name, "No tokens to revoke");
        }

        // The clear and the step-up write below run in one synchronous
        // stretch in CC, so one store section: another write landing between
        // them would have its discovery state replaced by the one revoked.
        let _section = crate::utils::secure_storage::enter_store_section();
        // Always clear local tokens, regardless of server-side revocation result.
        clear_server_tokens_from_local_storage(server_name, &server_key)?;

        // When re-authenticating, preserve step-up auth state (scope + discovery)
        // so the next performMCPOAuthFlow can use cached scope instead of
        // re-probing. For "Clear Auth" (default), wipe everything.
        let Some(token_data) = token_data.filter(|data| {
            preserve_step_up_state
                && (data.get("stepUpScope").is_some_and(truthy)
                    || data.get("discoveryState").is_some_and(truthy))
        }) else {
            return Ok(());
        };
        let mut fresh_data = storage
            .read()
            .filter(Value::is_object)
            .unwrap_or_else(|| serde_json::json!({}));
        let root = fresh_data
            .as_object_mut()
            .expect("an object, checked above");
        let mcp_oauth = root
            .entry("mcpOAuth")
            .or_insert_with(|| serde_json::json!({}));
        if !mcp_oauth.is_object() {
            *mcp_oauth = serde_json::json!({});
        }
        let entries = mcp_oauth.as_object_mut().expect("an object, checked above");
        // `{...freshData.mcpOAuth?.[serverKey], serverName, serverUrl, …}`
        let mut entry = entries
            .get(&server_key)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        entry.insert("serverName".to_string(), server_name.into());
        entry.insert("serverUrl".to_string(), server_url.into());
        // `?? ''` and `?? 0`: only an absent or null value is replaced.
        let access_token = entry
            .get("accessToken")
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or_else(|| "".into());
        entry.insert("accessToken".to_string(), access_token);
        let expires_at = entry
            .get("expiresAt")
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or_else(|| 0.into());
        entry.insert("expiresAt".to_string(), expires_at);
        if let Some(step_up_scope) = token_data.get("stepUpScope").filter(|value| truthy(value)) {
            entry.insert("stepUpScope".to_string(), step_up_scope.clone());
        }
        if let Some(discovery_state) = token_data
            .get("discoveryState")
            .filter(|value| truthy(value))
        {
            // Strip legacy bulky metadata fields here too so users with
            // existing overflowed blobs recover on next re-auth (#30337).
            // An undefined URL is left out, as `JSON.stringify` leaves it.
            let slim = ["authorizationServerUrl", "resourceMetadataUrl"]
                .into_iter()
                .filter_map(|key| Some((key.to_string(), discovery_state.get(key)?.clone())))
                .collect::<serde_json::Map<_, _>>();
            entry.insert("discoveryState".to_string(), Value::Object(slim));
        }
        entries.insert(server_key, Value::Object(entry));
        storage.update(&fresh_data)?;
        crate::utils::log::log_mcp_debug(
            server_name,
            "Preserved step-up auth state across revocation",
        );
        Ok(())
    }

    #[derive(Debug)]
    pub(super) struct OAuthCallback {
        pub(super) code: String,
        pub(super) issuer: Option<String>,
    }

    fn html_response(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    /// `res.writeHead(...)` and `res.end(...)`: a socket that has gone away
    /// throws nothing there, so a failed write is dropped.
    async fn write_html_response(stream: &mut tokio::net::TcpStream, status: &str, body: &str) {
        let _ = stream
            .write_all(html_response(status, body).as_bytes())
            .await;
        let _ = stream.shutdown().await;
    }

    /// CC's `xss(String(value))` for the error page. Deviation: js-xss keeps
    /// its whitelisted tags (with their attributes filtered); here every `<`
    /// and `>` is escaped, as it escapes the rest.
    fn sanitize_html(value: &str) -> String {
        value.replace('<', "&lt;").replace('>', "&gt;")
    }

    /// Maps to: CC `services/mcp/auth.ts:1099-1150`, one request to the
    /// loopback callback server: `/callback` with a state that is not the
    /// flow's (and no `error`) gets the invalid-state page and fails the
    /// flow; an `error` gets the error page and fails it; a `code` gets the
    /// success page and is the flow's. Any other request CC never answers;
    /// it is closed here (`Ok(None)`). The request is read as Node's server
    /// reads it before the handler runs (`utils/node_http.rs`), which
    /// answers a head it cannot read by itself (`Ok(None)` too). The target
    /// is read as CC's legacy `url.parse(req.url, true)` reads it,
    /// approximated (`docs/JS_BUILTINS_CONSOLIDATION.md` J6b). `iss` is read
    /// for the issuer check (`DEVIATION(SECURITY)` at the exchange).
    async fn handle_oauth_callback_stream(
        mut stream: tokio::net::TcpStream,
        expected_state: &str,
    ) -> anyhow::Result<Option<OAuthCallback>> {
        let Some(request) = crate::utils::node_http::read_request(&mut stream).await else {
            return Ok(None);
        };
        let target = request.url();
        let Ok(parsed) = reqwest::Url::parse(&format!("http://localhost{target}")) else {
            return Ok(None);
        };
        if parsed.path() != "/callback" {
            return Ok(None);
        }
        // `parsedUrl.query[key]`: a key given more than once is an array,
        // which its truthiness, `String()`, the state comparison (a state has
        // no comma) and the SDK's `URLSearchParams` see as its values joined
        // with commas.
        let get = |key: &str| {
            let values = parsed
                .query_pairs()
                .filter(|(name, _)| name == key)
                .map(|(_, value)| value.into_owned())
                .collect::<Vec<_>>();
            (!values.is_empty()).then(|| values.join(","))
        };
        let error = get("error").filter(|error| !error.is_empty());
        let code = get("code");
        let state = get("state");

        // Validate OAuth state to prevent CSRF attacks
        if error.is_none() && state.as_deref() != Some(expected_state) {
            write_html_response(
                &mut stream,
                "400 Bad Request",
                "<h1>Authentication Error</h1><p>Invalid state parameter. Please try again.</p><p>You can close this window.</p>",
            )
            .await;
            anyhow::bail!("OAuth state mismatch - possible CSRF attack");
        }

        if let Some(error) = error {
            let error_description = get("error_description").filter(|value| !value.is_empty());
            let error_uri = get("error_uri").filter(|value| !value.is_empty());
            // Sanitize error messages to prevent XSS
            write_html_response(
                &mut stream,
                "200 OK",
                &format!(
                    "<h1>Authentication Error</h1><p>{}: {}</p><p>You can close this window.</p>",
                    sanitize_html(&error),
                    error_description
                        .as_deref()
                        .map(sanitize_html)
                        .unwrap_or_default()
                ),
            )
            .await;
            let mut message = format!("OAuth error: {error}");
            if let Some(error_description) = error_description {
                message.push_str(&format!(" - {error_description}"));
            }
            if let Some(error_uri) = error_uri {
                message.push_str(&format!(" (See: {error_uri})"));
            }
            anyhow::bail!(message);
        }

        let Some(code) = code.filter(|code| !code.is_empty()) else {
            return Ok(None);
        };
        write_html_response(
            &mut stream,
            "200 OK",
            "<h1>Authentication Successful</h1><p>You can close this window. Return to Claude Code.</p>",
        )
        .await;
        Ok(Some(OAuthCallback {
            code,
            issuer: get("iss").filter(|value| !value.trim().is_empty()),
        }))
    }

    /// Maps to CC `auth.ts:1057-1094`, the `onWaitingForCallback` submit
    /// callback. `Ok(None)` is CC's silent return: an invalid URL or no code,
    /// so the user can try again. `iss` is read for rmcp's RFC 9207 check
    /// (the `DEVIATION(SECURITY)` at the token exchange).
    pub(super) fn validate_manual_oauth_callback(
        callback_url: &str,
        expected_state: &str,
    ) -> anyhow::Result<Option<OAuthCallback>> {
        // `new URL(callbackUrl)`, then `parsed.searchParams.get(...)`.
        let Ok(parsed) = ada_url::Url::parse(callback_url, None) else {
            return Ok(None);
        };
        let search = parsed.search();
        let params =
            url::form_urlencoded::parse(search.strip_prefix('?').unwrap_or(search).as_bytes())
                .collect::<Vec<_>>();
        let get = |key: &str| {
            params
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.clone().into_owned())
        };
        if let Some(error) = get("error").filter(|error| !error.is_empty()) {
            let description = get("error_description").unwrap_or_default();
            anyhow::bail!("OAuth error: {error} - {description}")
        }
        let Some(code) = get("code").filter(|code| !code.is_empty()) else {
            return Ok(None);
        };
        // `state !== oauthState`: a missing state is a mismatch too.
        if get("state").as_deref() != Some(expected_state) {
            anyhow::bail!("OAuth state mismatch - possible CSRF attack")
        }
        Ok(Some(OAuthCallback {
            code,
            issuer: get("iss").filter(|value| !value.trim().is_empty()),
        }))
    }

    /// The callback the loopback server or a pasted URL brings: the first
    /// request or paste that is the flow's, or one that fails it. The
    /// server's connections are handled side by side, as Node's are, so one
    /// that never sends its request holds up no other.
    async fn wait_for_oauth_callback(
        server_name: &str,
        listener: &TokioTcpListener,
        expected_state: &str,
        mut manual_callback_rx: Option<tokio::sync::mpsc::UnboundedReceiver<String>>,
    ) -> anyhow::Result<OAuthCallback> {
        use futures::StreamExt as _;
        let mut connections = futures::stream::FuturesUnordered::new();
        loop {
            let pasted = async {
                match manual_callback_rx.as_mut() {
                    Some(receiver) => receiver.recv().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        connections.push(handle_oauth_callback_stream(stream, expected_state));
                    }
                    // libuv skips a connection aborted before it was
                    // accepted; any other accept failure is the server's
                    // `error` event (`:1153-1169`).
                    Err(error) if error.kind() == std::io::ErrorKind::ConnectionAborted => {}
                    Err(error) => anyhow::bail!("OAuth callback server failed: {error}"),
                },
                Some(handled) = connections.next(), if !connections.is_empty() => {
                    if let Some(callback) = handled? {
                        return Ok(callback);
                    }
                }
                pasted = pasted => {
                    let Some(callback_url) = pasted else {
                        manual_callback_rx = None;
                        continue;
                    };
                    if let Some(callback) = validate_manual_oauth_callback(&callback_url, expected_state)? {
                        crate::utils::log::log_mcp_debug(
                            server_name,
                            "Received auth code via manual callback URL",
                        );
                        return Ok(callback);
                    }
                }
            }
        }
    }

    /// Maps to: CC `services/mcp/auth.ts:620-634`
    /// `clearServerTokensFromLocalStorage`: the server's entry deleted, the
    /// store updated (its result unread, as CC's).
    fn clear_server_tokens_from_local_storage(
        server_name: &str,
        server_key: &str,
    ) -> anyhow::Result<()> {
        let _section = crate::utils::secure_storage::enter_store_section();
        let Some(mut existing_data) = crate::utils::secure_storage::get_secure_storage().read()
        else {
            return Ok(());
        };
        if !existing_data
            .get("mcpOAuth")
            .is_some_and(crate::utils::zod::js_to_boolean)
        {
            return Ok(());
        }
        let Some(mcp_oauth) = existing_data
            .get_mut("mcpOAuth")
            .and_then(Value::as_object_mut)
        else {
            return Ok(());
        };
        if mcp_oauth
            .get(server_key)
            .is_some_and(crate::utils::zod::js_to_boolean)
        {
            mcp_oauth.remove(server_key);
            crate::utils::secure_storage::get_secure_storage().update(&existing_data)?;
            crate::utils::log::log_mcp_debug(server_name, "Cleared stored tokens");
        }
        Ok(())
    }

    /// DEVIATION(SECURITY), by user decision (PORTING Honest seams): the
    /// callback's `iss` checked as rmcp's `validate_authorization_response_issuer`
    /// checks it (RFC 9207), against the metadata the flow fetched (CC
    /// `setMetadata`): an `iss` with no issuer recorded, one that differs,
    /// and none when the server advertises
    /// `authorization_response_iss_parameter_supported` are refused. CC hands
    /// the SDK the code alone, and the SDK does not read `iss`.
    pub(super) fn check_authorization_response_issuer(
        metadata: Option<&SdkAuthorizationServerMetadata>,
        received_issuer: Option<&str>,
    ) -> anyhow::Result<()> {
        let expected_issuer = metadata.map(|metadata| metadata.issuer.as_str());
        let require_issuer = metadata
            .and_then(|metadata| {
                metadata
                    .raw
                    .get("authorization_response_iss_parameter_supported")
            })
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let Some(expected_issuer) = expected_issuer else {
            if received_issuer.is_some() || require_issuer {
                anyhow::bail!(
                    "Authorization callback issuer cannot be validated because expected issuer was not recorded"
                );
            }
            return Ok(());
        };
        let Some(received_issuer) = received_issuer else {
            if require_issuer {
                anyhow::bail!(
                    "Authorization server response missing required issuer: expected {expected_issuer}"
                );
            }
            return Ok(());
        };
        if received_issuer != expected_issuer {
            anyhow::bail!(
                "Authorization server issuer mismatch: expected {expected_issuer}, received {received_issuer}"
            );
        }
        Ok(())
    }

    /// Maps to: CC `services/mcp/auth.ts:847-1351` `performMCPOAuthFlow`: the
    /// XAA path when the server has `oauth.xaa`; otherwise the server's
    /// stored credentials cleared (its cached step-up scope and resource
    /// metadata URL kept for the flow), a provider that handles the
    /// redirect, the loopback callback server, the SDK's `auth()` to
    /// redirect, and once the callback brings a code, `auth()` with it —
    /// with CC's three flow events and their failure reasons.
    pub async fn perform_mcp_oauth_flow(
        server_name: &str,
        config: &ScopedMcpServerConfig,
        options: McpOAuthFlowOptions,
    ) -> anyhow::Result<()> {
        let transport_type = oauth_transport_type(config)?;
        let server_url = config
            .url
            .as_deref()
            .filter(|url| !url.trim().is_empty())
            .ok_or_else(|| anyhow::anyhow!("MCP OAuth server is missing URL"))?;
        let server_key = get_server_key(server_name, transport_type, server_url, &config.headers);
        let flow_event = |name: &str, mut metadata: serde_json::Map<String, Value>| {
            metadata.insert("transportType".to_string(), transport_type.into());
            if let Some(url) = crate::services::mcp::utils::get_logging_safe_mcp_base_url(config) {
                metadata.insert("mcpServerBaseUrl".to_string(), url.into());
            }
            crate::services::analytics::log_event(name, Value::Object(metadata));
        };
        // XAA (SEP-990): no silent fallback — if `oauth.xaa` is set, XAA is
        // the only path (`:857-901`).
        if is_xaa_server(config) {
            if !crate::services::mcp::xaa_idp_login::is_xaa_enabled() {
                anyhow::bail!(
                    "XAA is not enabled (set CLAUDE_CODE_ENABLE_XAA=1). Remove 'oauth.xaa' from server '{server_name}' to use the standard consent flow."
                );
            }
            flow_event(
                "tengu_mcp_oauth_flow_start",
                serde_json::Map::from_iter([
                    ("isOAuthFlow".to_string(), true.into()),
                    ("authMethod".to_string(), "xaa".into()),
                ]),
            );
            // performMCPXaaAuth logs its own success/failure events (with
            // idTokenCacheHit + xaaFailureStage).
            perform_mcp_xaa_auth(
                server_name,
                config,
                &server_key,
                server_url,
                options.on_authorization_url.clone(),
                options.abort_signal.as_ref(),
                options.skip_browser_open,
            )
            .await?;
            return Ok(());
        }

        // Check for cached step-up scope and resource metadata URL before
        // clearing tokens.
        let cached_entry = crate::utils::secure_storage::get_secure_storage()
            .read()
            .and_then(|data| data.get("mcpOAuth")?.get(&server_key).cloned());
        let cached_string =
            |value: Option<&Value>| value.and_then(Value::as_str).map(ToOwned::to_owned);
        let cached_step_up_scope = cached_string(
            cached_entry
                .as_ref()
                .and_then(|entry| entry.get("stepUpScope")),
        );
        let cached_resource_metadata_url = cached_string(
            cached_entry
                .as_ref()
                .and_then(|entry| entry.get("discoveryState")?.get("resourceMetadataUrl")),
        );
        // Clear any existing stored credentials to ensure fresh client registration.
        clear_server_tokens_from_local_storage(server_name, &server_key)?;
        let mut resource_metadata_url = None;
        if let Some(cached) = cached_resource_metadata_url.filter(|url| !url.is_empty()) {
            // `new URL(cachedResourceMetadataUrl)`; the carrier takes the
            // `url` crate's reading of its `href`.
            let invalid = || {
                crate::utils::log::log_mcp_debug(
                    server_name,
                    &format!("Invalid cached resourceMetadataUrl: {cached}"),
                )
            };
            match ada_url::Url::parse(&cached, None) {
                Ok(parsed) => match url::Url::parse(parsed.href()) {
                    // DEVIATION(SECURITY), by user decision (PORTING Honest
                    // seams): CC hands any cached URL to the SDK, which has
                    // no origin check; it is used only from the server's own
                    // origin.
                    Ok(url) if is_same_origin(server_url, &url) => {
                        resource_metadata_url = Some(url)
                    }
                    Ok(_) => crate::utils::log::log_mcp_debug(
                        server_name,
                        &format!("Ignoring cached resourceMetadataUrl on another origin: {cached}"),
                    ),
                    // Deviation: a URL only ada reads (an IDNA table
                    // difference) cannot be handed to the carrier, and is
                    // left out as invalid.
                    Err(_) => invalid(),
                },
                Err(_) => invalid(),
            }
        }
        // The SDK's `new URL(serverUrl)` throws inside `auth()`.
        let server = url::Url::parse(server_url).map_err(|_| anyhow::anyhow!("Invalid URL"));

        let flow_attempt_id = uuid::Uuid::new_v4().to_string();
        let attempt = || -> serde_json::Map<String, Value> {
            serde_json::Map::from_iter([(
                "flowAttemptId".to_string(),
                flow_attempt_id.clone().into(),
            )])
        };
        let mut start = attempt();
        start.insert("isOAuthFlow".to_string(), true.into());
        flow_event("tengu_mcp_oauth_flow_start", start);

        // Track whether we reached the token-exchange phase so the failure
        // reason is attributed correctly.
        let mut authorization_code_obtained = false;
        let outcome = async {
            // Use configured callback port for pre-configured OAuth, otherwise find an available port
            let configured_callback_port = oauth_configured_callback_port(config);
            let port = match configured_callback_port {
                Some(port) => port,
                None => find_available_port().await?,
            };
            let redirect_uri = build_redirect_uri(Some(port));
            crate::utils::log::log_mcp_debug(
                server_name,
                &format!(
                    "Using redirect port: {port}{}",
                    if configured_callback_port.is_some() {
                        " (from config)"
                    } else {
                        ""
                    }
                ),
            );
            let provider = super::ClaudeAuthProvider::new_with_redirect(
                server_name,
                config,
                redirect_uri,
                true,
                options.on_authorization_url.clone(),
                options.skip_browser_open,
            );

            // Fetch and store OAuth metadata for scope information
            match fetch_auth_server_metadata(
                server_name,
                server_url,
                oauth_configured_metadata_url(config),
                None,
                resource_metadata_url.as_ref(),
            )
            .await
            {
                Ok(Some(metadata)) => {
                    let scope = get_scope_from_metadata(Some(&metadata));
                    provider.set_metadata(metadata);
                    crate::utils::log::log_mcp_debug(
                        server_name,
                        &format!(
                            "Fetched OAuth metadata with scope: {}",
                            scope
                                .filter(|scope| !scope.is_empty())
                                .as_deref()
                                .unwrap_or("NONE")
                        ),
                    );
                }
                Ok(None) => {}
                Err(error) if crate::utils::auth::is_credential_store_refusal(&error) => {
                    return Err(error);
                }
                Err(error) => crate::utils::log::log_mcp_debug(
                    server_name,
                    &format!("Failed to fetch OAuth metadata: {error}"),
                ),
            }

            // Get the OAuth state from the provider for validation
            let oauth_state = provider.state().await?;

            let waiting = async {
                if options
                    .abort_signal
                    .as_ref()
                    .is_some_and(McpOAuthAbortSignal::is_aborted)
                {
                    return Err(AuthenticationCancelledError.into());
                }
                // Allow manual callback URL paste for remote/browser-based environments
                // where localhost is not reachable from the user's browser.
                let manual_callback_rx = options.on_waiting_for_callback.as_ref().map(|on_waiting| {
                    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
                    on_waiting(McpManualCallbackSubmit { sender });
                    receiver
                });
                // Deviation (L2, user-authorized OAuth safety gate): the
                // callback listener is an outlet of its own.
                if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
                    return Err(
                        crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into(),
                    );
                }
                let listener = TokioTcpListener::bind(("127.0.0.1", port))
                    .await
                    .map_err(|error| {
                        if error.kind() == std::io::ErrorKind::AddrInUse {
                            let find_command = if cfg!(windows) {
                                format!("netstat -ano | findstr :{port}")
                            } else {
                                format!("lsof -ti:{port} -sTCP:LISTEN")
                            };
                            anyhow::anyhow!(
                                "OAuth callback port {port} is already in use — another process may be holding it. Run `{find_command}` to find it."
                            )
                        } else {
                            anyhow::anyhow!("OAuth callback server failed: {error}")
                        }
                    })?;

                crate::utils::log::log_mcp_debug(server_name, "Starting SDK auth");
                crate::utils::log::log_mcp_debug(server_name, &format!("Server URL: {server_url}"));
                // First call to start the auth flow - should redirect
                let initial = match &server {
                    Ok(server) => {
                        sdk::auth(
                            provider.as_ref(),
                            sdk::AuthOptions {
                                server_url: server.clone(),
                                authorization_code: None,
                                scope: cached_step_up_scope.clone(),
                                resource_metadata_url: resource_metadata_url.clone(),
                                fetch: &transport::GlobalFetch,
                            },
                        )
                        .await
                    }
                    Err(error) => Err(anyhow::anyhow!("{error}")),
                };
                match initial {
                    Ok(result) => {
                        crate::utils::log::log_mcp_debug(
                            server_name,
                            &format!("Initial auth result: {result}"),
                        );
                        if result != sdk::AuthResult::Redirect {
                            crate::utils::log::log_mcp_debug(
                                server_name,
                                &format!("Unexpected auth result, expected REDIRECT: {result}"),
                            );
                        }
                    }
                    // Deviation (L2): the credential refusals are returned as
                    // they are, not as an `SDK auth failed` message.
                    Err(error) if crate::utils::auth::is_credential_store_refusal(&error) => {
                        return Err(error);
                    }
                    Err(error) => {
                        crate::utils::log::log_mcp_debug(
                            server_name,
                            &format!("SDK auth error: {error}"),
                        );
                        anyhow::bail!("SDK auth failed: {error}");
                    }
                }
                // The callback server closes with `listener` when this returns.
                wait_for_oauth_callback(server_name, &listener, &oauth_state, manual_callback_rx)
                    .await
            };
            let timed = tokio::time::timeout(Duration::from_secs(AUTH_CALLBACK_TIMEOUT_SECS), waiting);
            let callback = match options.abort_signal.as_ref() {
                Some(signal) => tokio::select! {
                    biased;
                    _ = signal.cancelled() => Err(AuthenticationCancelledError.into()),
                    callback = timed => callback.unwrap_or_else(|_| Err(anyhow::anyhow!("Authentication timeout"))),
                },
                None => timed
                    .await
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("Authentication timeout"))),
            };
            // CC's `cleanup()` runs however the wait settles.
            crate::utils::log::log_mcp_debug(server_name, "MCP OAuth server cleaned up");
            let callback = callback?;

            authorization_code_obtained = true;

            check_authorization_response_issuer(
                provider
                    .metadata
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_ref(),
                callback.issuer.as_deref(),
            )?;

            // Now complete the auth flow with the received code
            crate::utils::log::log_mcp_debug(
                server_name,
                "Completing auth flow with authorization code",
            );
            let result = sdk::auth(
                provider.as_ref(),
                sdk::AuthOptions {
                    // The first call parsed it.
                    server_url: server
                        .as_ref()
                        .map_err(|error| anyhow::anyhow!("{error}"))?
                        .clone(),
                    authorization_code: Some(callback.code),
                    scope: None,
                    resource_metadata_url: resource_metadata_url.clone(),
                    fetch: &transport::GlobalFetch,
                },
            )
            .await?;
            crate::utils::log::log_mcp_debug(server_name, &format!("Auth result: {result}"));
            if result != sdk::AuthResult::Authorized {
                anyhow::bail!("Unexpected auth result: {result}");
            }
            // Debug: Check if tokens were properly saved
            let saved_tokens = provider.tokens().await?;
            crate::utils::log::log_mcp_debug(
                server_name,
                &format!(
                    "Tokens after auth: {}",
                    if saved_tokens.is_some() {
                        "Present"
                    } else {
                        "Missing"
                    }
                ),
            );
            if let Some(saved_tokens) = saved_tokens {
                crate::utils::log::log_mcp_debug(
                    server_name,
                    &format!(
                        "Token access_token length: {}",
                        saved_tokens.access_token.as_deref().map_or_else(
                            || "undefined".to_string(),
                            |token| token.encode_utf16().count().to_string()
                        )
                    ),
                );
                crate::utils::log::log_mcp_debug(
                    server_name,
                    &format!(
                        "Token expires_in: {}",
                        saved_tokens.expires_in.map_or_else(
                            || "undefined".to_string(),
                            crate::utils::zod::javascript_number_to_string
                        )
                    ),
                );
            }
            flow_event("tengu_mcp_oauth_flow_success", attempt());
            Ok(())
        }
        .await;

        let Err(error) = &outcome else {
            return outcome;
        };
        crate::utils::log::log_mcp_debug(
            server_name,
            &format!("Error during auth completion: {error}"),
        );
        // Determine failure reason for attribution telemetry.
        let message = error.to_string();
        let reason = if is_authentication_cancelled_error(error) {
            "cancelled"
        } else if authorization_code_obtained {
            "token_exchange_failed"
        } else if message.contains("Authentication timeout") {
            "timeout"
        } else if message.contains("OAuth state mismatch") {
            "state_mismatch"
        } else if message.contains("OAuth error:") {
            "provider_denied"
        } else if message.contains("already in use")
            || message.contains("EADDRINUSE")
            || message.contains("callback server failed")
            || message.contains("No available port")
        {
            "port_unavailable"
        } else if message.contains("SDK auth failed") {
            "sdk_auth_failed"
        } else {
            "unknown"
        };
        let mut failure = attempt();
        failure.insert("reason".to_string(), reason.into());
        // CC's `storage.update` throws nothing; a refusal (L2) is returned
        // after the event, in place of the flow's error.
        let mut refusal = None;
        // The SDK's `OAuthError` classes carry their code; a `ServerError`
        // for an unparseable body names the status as "HTTP {status}:".
        if let Some(oauth_error) = error.downcast_ref::<sdk::OAuthError>() {
            failure.insert("error_code".to_string(), oauth_error.code.clone().into());
            if let Some(status) = oauth_error
                .message
                .strip_prefix("HTTP ")
                .and_then(|rest| rest.get(..4))
                .filter(|status| {
                    status.ends_with(':') && status[..3].bytes().all(|byte| byte.is_ascii_digit())
                })
            {
                failure.insert("http_status".to_string(), status[..3].to_string().into());
            }
            // If client not found, clear the stored client ID and suggest retry
            if oauth_error.code == "invalid_client"
                && oauth_error.message.contains("Client not found")
            {
                let _section = crate::utils::secure_storage::enter_store_section();
                if let Some(mut existing_data) =
                    crate::utils::secure_storage::get_secure_storage().read()
                    && let Some(entry) = existing_data
                        .get_mut("mcpOAuth")
                        .and_then(|entries| entries.get_mut(&server_key))
                        .and_then(Value::as_object_mut)
                {
                    entry.remove("clientId");
                    entry.remove("clientSecret");
                    refusal = crate::utils::secure_storage::get_secure_storage()
                        .update(&existing_data)
                        .err();
                }
            }
        }
        flow_event("tengu_mcp_oauth_flow_error", failure);
        match refusal {
            Some(refusal) => Err(refusal),
            None => outcome,
        }
    }

    #[cfg(test)]
    mod runtime_tests {
        use super::*;
        use tokio::io::AsyncReadExt as _;

        /// The callback is read as Node's server reads it
        /// (`utils/node_http.rs`): one whose head is cut short gets Node's
        /// 400, not a page of the handler's, and is not the flow's.
        #[tokio::test]
        async fn a_callback_cut_short_is_answered_before_the_handler() {
            let listener = TokioTcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let client = async {
                let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .unwrap();
                stream
                    .write_all(b"GET /callback?code=c&state=st HTTP/1.1\r\nHost: localhost\r\n")
                    .await
                    .unwrap();
                stream.shutdown().await.unwrap();
                let mut response = String::new();
                stream.read_to_string(&mut response).await.unwrap();
                response
            };
            let server = async {
                let (stream, _) = listener.accept().await.unwrap();
                handle_oauth_callback_stream(stream, "st").await
            };
            let (response, handled) = tokio::join!(client, server);
            assert_eq!(
                response,
                "HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n"
            );
            assert!(matches!(handled, Ok(None)), "{handled:?}");
        }
    }
}

pub use runtime::{
    clear_mcp_client_config, get_mcp_client_config, perform_mcp_oauth_flow, revoke_server_tokens,
    save_mcp_client_secret,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::secure_storage::plain_text_storage::get_storage_file_name;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    #[test]
    fn get_server_key_matches_official_hash_input_shape() {
        let headers = BTreeMap::from([("X-Test".to_string(), "value".to_string())]);
        assert_eq!(
            get_server_key("docs", "http", "https://example.com/mcp", &headers),
            "docs|9a364a44ea6c0ebc"
        );
    }

    #[test]
    fn mcp_token_presence_and_discovery_only_state_use_the_auth_owner() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        with_temp_config_home(|dir| {
            let config = crate::services::mcp::types::ScopedMcpServerConfig {
                name: None,
                scope: crate::services::mcp::types::ConfigScope::User,
                transport: crate::services::mcp::types::Transport::Http,
                command: None,
                args: Vec::new(),
                env: BTreeMap::new(),
                url: Some("https://example.test/mcp".to_string()),
                headers: BTreeMap::new(),
                headers_helper: None,
                oauth: None,
                ide_running_in_windows: None,
                ide_name: None,
                auth_token: None,
                id: None,
                plugin_source: None,
            };
            let key = get_server_key("docs", "http", "https://example.test/mcp", &BTreeMap::new());
            let credentials_path = dir.join(get_storage_file_name());
            let write_oauth_entry = |entry: serde_json::Value| {
                let mut entries = serde_json::Map::new();
                entries.insert(key.clone(), entry);
                std::fs::write(
                    &credentials_path,
                    serde_json::json!({ "mcpOAuth": serde_json::Value::Object(entries) })
                        .to_string(),
                )
                .unwrap();
            };

            write_oauth_entry(serde_json::json!({
                "accessToken": "access",
                "expiresAt": now_ms() + 60_000,
            }));
            assert!(
                block_on(ClaudeAuthProvider::new("docs", &config).tokens())
                    .unwrap()
                    .is_some()
            );
            assert!(!has_mcp_discovery_but_no_token("docs", &config));

            write_oauth_entry(serde_json::json!({
                "accessToken": "expired",
                "expiresAt": now_ms().saturating_sub(1_000),
            }));
            assert!(
                block_on(ClaudeAuthProvider::new("docs", &config).tokens())
                    .unwrap()
                    .is_none()
            );

            write_oauth_entry(serde_json::json!({
                "accessToken": "expired",
                "refreshToken": "refresh",
                "expiresAt": 0,
            }));
            let error = block_on(ClaudeAuthProvider::new("docs", &config).tokens())
                .expect_err("proactive refresh must hit the closed credential outlet");
            assert!(
                error
                    .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>(
                    )
                    .is_some()
            );

            write_oauth_entry(serde_json::json!({
                "discoveryState": {"authorizationServerMetadata": {}}
            }));
            assert!(has_mcp_discovery_but_no_token("docs", &config));
        });
    }

    #[test]
    fn manual_callback_url_submit_parses_and_validates_like_official() {
        let callback = super::runtime::validate_manual_oauth_callback(
            "http://127.0.0.1:3118/callback?code=abc&state=state-1&iss=https%3A%2F%2Fissuer.example",
            "state-1",
        )
        .unwrap()
        .expect("callback");
        assert_eq!(callback.code, "abc");
        assert_eq!(callback.issuer.as_deref(), Some("https://issuer.example"));

        assert!(
            super::runtime::validate_manual_oauth_callback("not a url", "state-1")
                .unwrap()
                .is_none()
        );
        assert!(
            super::runtime::validate_manual_oauth_callback(
                "http://127.0.0.1:3118/callback?state=state-1",
                "state-1",
            )
            .unwrap()
            .is_none()
        );
        assert!(
            super::runtime::validate_manual_oauth_callback(
                "http://127.0.0.1:3118/callback?code=abc&state=wrong",
                "state-1",
            )
            .unwrap_err()
            .to_string()
            .contains("OAuth state mismatch")
        );
        assert!(
            super::runtime::validate_manual_oauth_callback(
                "http://127.0.0.1:3118/callback?error=access_denied&error_description=nope",
                "state-1",
            )
            .unwrap_err()
            .to_string()
            .contains("OAuth error: access_denied - nope")
        );
        // CC `auth.ts:1057-1094`: `if (error)` and `if (!code)` are truthiness
        // checks, `state !== oauthState` rejects a missing state, and
        // `searchParams` decodes `+` and ignores the fragment.
        let callback = super::runtime::validate_manual_oauth_callback(
            "http://127.0.0.1:3118/callback?error=&code=a+b%20c&state=state-1",
            "state-1",
        )
        .unwrap()
        .expect("an empty error is not an error");
        assert_eq!(callback.code, "a b c");
        assert!(
            super::runtime::validate_manual_oauth_callback(
                "http://127.0.0.1:3118/callback?code=abc",
                "state-1",
            )
            .unwrap_err()
            .to_string()
            .contains("OAuth state mismatch")
        );
        assert!(
            super::runtime::validate_manual_oauth_callback(
                "http://127.0.0.1:3118/callback?code=&state=state-1#code=abc",
                "state-1",
            )
            .unwrap()
            .is_none()
        );
        assert_eq!(
            super::runtime::validate_manual_oauth_callback(
                "http://127.0.0.1:3118/callback?code=%20&state=state-1",
                "state-1",
            )
            .unwrap()
            .expect("a space is a truthy code")
            .code,
            " "
        );
        // Node 24 values: `tests/fixtures/oracles/generators/j6b_url_sites_oracle.mjs`.
        for line in
            include_str!("../../../tests/fixtures/oracles/j6b-url-sites-2.1.88/cases.jsonl").lines()
        {
            let case: Value = serde_json::from_str(line).unwrap();
            let actual = match super::runtime::validate_manual_oauth_callback(
                case["u"].as_str().unwrap(),
                "state-1",
            ) {
                Ok(Some(callback)) => serde_json::json!({"resolve": callback.code}),
                Ok(None) => Value::Null,
                Err(error) => serde_json::json!({"reject": error.to_string()}),
            };
            assert_eq!(actual, case["mc"], "{line}");
        }
    }

    #[test]
    fn manual_callback_submit_forwards_url_like_official_submit_function() {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let submit = McpManualCallbackSubmit { sender };
        submit.submit("http://localhost:3118/callback?code=abc&state=s");
        assert_eq!(
            receiver.try_recv().unwrap(),
            "http://localhost:3118/callback?code=abc&state=s"
        );
    }

    #[tokio::test]
    async fn oauth_abort_handle_notifies_signal_like_abort_controller() {
        let handle = McpOAuthAbortHandle::new();
        let signal = handle.signal();
        assert!(!signal.is_aborted());
        let waiter = tokio::spawn({
            let signal = signal.clone();
            async move { signal.cancelled().await }
        });
        handle.abort();
        waiter.await.unwrap();
        assert!(signal.is_aborted());
        // `instanceof`: the class, not its message.
        let cancelled = anyhow::Error::from(AuthenticationCancelledError);
        assert_eq!(cancelled.to_string(), "Authentication was cancelled");
        assert!(is_authentication_cancelled_error(&cancelled));
        assert!(!is_authentication_cancelled_error(&anyhow::anyhow!(
            "Authentication was cancelled"
        )));
    }

    #[test]
    fn get_scope_from_metadata_matches_official_precedence() {
        let scope = |fields: serde_json::Value| {
            let mut value = serde_json::json!({
                "issuer": "https://as.example",
                "authorization_endpoint": "https://as.example/authorize",
                "token_endpoint": "https://as.example/token",
                "response_types_supported": ["code"],
            });
            value
                .as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            let metadata =
                crate::utils::mcp_sdk::shared::auth::AuthorizationServerMetadata::parse_oauth(
                    &value,
                )
                .unwrap();
            get_scope_from_metadata(Some(&metadata))
        };
        assert_eq!(
            scope(serde_json::json!({
                "scope": "direct:scope",
                "default_scope": "default:scope",
                "scopes_supported": ["read", "write"],
            }))
            .as_deref(),
            Some("direct:scope")
        );
        assert_eq!(
            scope(serde_json::json!({
                "scope": 7,
                "default_scope": "default:scope",
                "scopes_supported": ["read", "write"],
            }))
            .as_deref(),
            Some("default:scope")
        );
        // As they are: no trimming, an empty entry kept, an empty string a scope.
        assert_eq!(
            scope(serde_json::json!({ "scopes_supported": ["read", " write ", ""] })).as_deref(),
            Some("read  write  ")
        );
        assert_eq!(
            scope(serde_json::json!({ "scope": "" })).as_deref(),
            Some("")
        );
        assert_eq!(scope(serde_json::json!({})), None);
        assert_eq!(get_scope_from_metadata(None), None);
    }

    #[tokio::test]
    async fn configured_metadata_url_requires_https_like_official() {
        let error = runtime::fetch_auth_server_metadata(
            "docs",
            "https://example.com/mcp",
            Some("http://auth.example.com/.well-known/oauth-authorization-server"),
            None,
            None,
        )
        .await
        .expect_err("non-https configured metadata URL must fail");
        assert!(
            error
                .to_string()
                .contains("authServerMetadataUrl must use https://"),
            "error={error}"
        );
    }

    #[tokio::test]
    async fn mcp_revocation_send_uses_canonical_default_closed_gate() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        crate::utils::tls_provider::install_crypto_provider();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/revoke", listener.local_addr().unwrap());
        let error = runtime::revoke_token(
            "docs",
            &endpoint,
            "refresh-token",
            "refresh_token",
            Some("client"),
            Some("secret"),
            Some("access-token"),
            "client_secret_post",
        )
        .await
        .expect_err("OAuth revocation send must be default-closed");
        assert!(
            error
                .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>()
                .is_some()
        );
        assert!(matches!(
            listener.accept(),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
        ));
    }

    fn test_http_config() -> crate::services::mcp::types::ScopedMcpServerConfig {
        crate::services::mcp::types::ScopedMcpServerConfig {
            name: None,
            scope: crate::services::mcp::types::ConfigScope::User,
            transport: crate::services::mcp::types::Transport::Http,
            command: None,
            args: Vec::new(),
            env: BTreeMap::new(),
            url: Some("https://example.com/mcp".to_string()),
            headers: BTreeMap::new(),
            headers_helper: None,
            oauth: Some(serde_json::json!({"clientId":"configured-client"})),
            ide_running_in_windows: None,
            ide_name: None,
            auth_token: None,
            id: None,
            plugin_source: None,
        }
    }

    fn test_http_xaa_config() -> crate::services::mcp::types::ScopedMcpServerConfig {
        let mut config = test_http_config();
        config.oauth = Some(serde_json::json!({"clientId":"configured-client", "xaa": true}));
        config
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    fn with_temp_config_home<T>(body: impl FnOnce(std::path::PathBuf) -> T) -> T {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let temp_dir =
            std::env::temp_dir().join(format!("cometix-mcp-oauth-auth-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &temp_dir);
        let result = body(temp_dir.clone());
        let _ = std::fs::remove_dir_all(temp_dir);
        result
    }

    #[test]
    fn mcp_client_secret_helpers_are_default_closed_without_changing_bytes() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        with_temp_config_home(|home| {
            let credentials_path = home.join(get_storage_file_name());
            let original = br#"{"mcpOAuthClientConfig":{},"other":"preserved"}"#;
            std::fs::write(&credentials_path, original).unwrap();
            let error = save_mcp_client_secret("docs", &test_http_config(), "secret-value")
                .expect_err("MCP OAuth client-secret write must be default-closed");
            assert!(
                error
                    .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>(
                    )
                    .is_some()
            );
            assert_eq!(std::fs::read(&credentials_path).unwrap(), original);

            // CC `:2416-2428`: no entry for the server, nothing written.
            clear_mcp_client_config("docs", &test_http_config()).unwrap();
            assert_eq!(std::fs::read(&credentials_path).unwrap(), original);

            let key = get_server_key("docs", "http", "https://example.com/mcp", &BTreeMap::new());
            let with_entry = serde_json::json!({
                "mcpOAuthClientConfig": {key: {"clientSecret": "s"}},
                "other": "preserved",
            })
            .to_string();
            std::fs::write(&credentials_path, &with_entry).unwrap();
            let error = clear_mcp_client_config("docs", &test_http_config())
                .expect_err("MCP OAuth client-secret delete must be default-closed");
            assert!(
                error
                    .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>(
                    )
                    .is_some()
            );
            assert_eq!(
                std::fs::read_to_string(&credentials_path).unwrap(),
                with_entry
            );
        });
    }

    /// CC `:2399-2428`, the gate open: a saved secret keeps the other
    /// servers' entries where they were, and a clear deletes the server's
    /// entry as `delete` does, the rest in order.
    #[test]
    fn mcp_client_secret_helpers_keep_the_other_entries_in_order() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let key = get_server_key("docs", "http", "https://example.com/mcp", &BTreeMap::new());
        write_flow_store(
            &server,
            serde_json::json!({"mcpOAuthClientConfig": {
                "a": {"clientSecret": "1"},
                key.clone(): {"clientSecret": "old"},
                "m": {"clientSecret": "2"},
                "z": {"clientSecret": "3"},
            }}),
        );
        let keys = || {
            stored_flow_store(&server)["mcpOAuthClientConfig"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>()
        };

        save_mcp_client_secret("docs", &test_http_config(), "new").unwrap();
        assert_eq!(keys(), ["a", key.as_str(), "m", "z"]);
        assert_eq!(
            stored_flow_store(&server)["mcpOAuthClientConfig"][&key]["clientSecret"],
            "new"
        );

        clear_mcp_client_config("docs", &test_http_config()).unwrap();
        assert_eq!(keys(), ["a", "m", "z"]);
    }

    /// Runs `write`, one of the store's writers here, while another write of
    /// the store holds the store section at `write`'s section — its only
    /// one — over a store with the server's entry (no tokens, so a revocation
    /// sends nothing; a step-up scope to keep) and its client config. A
    /// section that starts before its read (PORTING.md A7) keeps the other
    /// write's `held`, which this checks; returns the store and the server's
    /// key.
    fn mcp_store_write_with_section_held(write: impl FnOnce() + Send + 'static) -> (Value, String) {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let key = get_server_key("docs", "http", "https://example.com/mcp", &BTreeMap::new());
        write_flow_store(
            &server,
            serde_json::json!({
                "mcpOAuth": {key.clone(): {
                    "serverName": "docs",
                    "serverUrl": "https://example.com/mcp",
                    "accessToken": "",
                    "expiresAt": 1,
                    "stepUpScope": "admin",
                    "clientId": "stored-client",
                }},
                "mcpOAuthClientConfig": {key.clone(): {"clientSecret": "old"}},
            }),
        );
        let held = crate::utils::secure_storage::write_while_store_section_held(1, write);
        assert_eq!(held.sections, 1);
        let stored = held.store.unwrap();
        assert_eq!(stored["held"], true);
        (stored, key)
    }

    fn transport_provider() -> std::sync::Arc<ClaudeAuthProvider> {
        ClaudeAuthProvider::new("docs", &test_http_config())
    }

    #[test]
    fn saving_a_client_secret_waits_for_another_write_of_the_store() {
        let (stored, key) = mcp_store_write_with_section_held(|| {
            save_mcp_client_secret("docs", &test_http_config(), "new").unwrap();
        });
        assert_eq!(stored["mcpOAuthClientConfig"][&key]["clientSecret"], "new");
    }

    #[test]
    fn clearing_a_client_config_waits_for_another_write_of_the_store() {
        let (stored, key) = mcp_store_write_with_section_held(|| {
            clear_mcp_client_config("docs", &test_http_config()).unwrap();
        });
        assert_eq!(stored["mcpOAuthClientConfig"].get(&key), None);
    }

    #[test]
    fn saving_client_information_waits_for_another_write_of_the_store() {
        use crate::utils::mcp_sdk::client::auth::OAuthClientProvider as _;
        use crate::utils::mcp_sdk::shared::auth as shared;
        let (stored, key) = mcp_store_write_with_section_held(|| {
            let client = shared::OAuthClientInformationFull {
                raw: serde_json::json!({}),
                client: shared::OAuthClientInformation {
                    client_id: "dcr-client".to_string(),
                    client_secret: None,
                },
            };
            block_on(transport_provider().save_client_information(client)).unwrap();
        });
        assert_eq!(stored["mcpOAuth"][&key]["clientId"], "dcr-client");
    }

    #[test]
    fn saving_a_discovery_state_waits_for_another_write_of_the_store() {
        use crate::utils::mcp_sdk::client::auth::{self as sdk, OAuthClientProvider as _};
        let (stored, key) = mcp_store_write_with_section_held(|| {
            let state = sdk::OAuthDiscoveryState {
                authorization_server_url: "https://as.example.com".to_string(),
                ..Default::default()
            };
            block_on(transport_provider().save_discovery_state(state)).unwrap();
        });
        assert_eq!(
            stored["mcpOAuth"][&key]["discoveryState"]["authorizationServerUrl"],
            "https://as.example.com"
        );
    }

    #[test]
    fn persisting_a_step_up_scope_waits_for_another_write_of_the_store() {
        use crate::utils::mcp_sdk::client::auth::OAuthClientProvider as _;
        let (stored, key) = mcp_store_write_with_section_held(|| {
            let url = url::Url::parse("https://as.example.com/authorize?scope=admin+write");
            block_on(transport_provider().redirect_to_authorization(url.unwrap())).unwrap();
        });
        assert_eq!(stored["mcpOAuth"][&key]["stepUpScope"], "admin write");
    }

    #[test]
    fn invalidating_credentials_waits_for_another_write_of_the_store() {
        use crate::utils::mcp_sdk::client::auth::{self as sdk, OAuthClientProvider as _};
        let (stored, key) = mcp_store_write_with_section_held(|| {
            block_on(transport_provider().invalidate_credentials(sdk::InvalidationScope::All))
                .unwrap();
        });
        assert_eq!(stored["mcpOAuth"].get(&key), None);
    }

    #[test]
    fn saving_tokens_waits_for_another_write_of_the_store() {
        use crate::utils::mcp_sdk::client::auth::OAuthClientProvider as _;
        use crate::utils::mcp_sdk::shared::auth as shared;
        let (stored, key) = mcp_store_write_with_section_held(|| {
            let tokens = shared::OAuthTokens {
                access_token: "mcp-new".to_string(),
                id_token: None,
                token_type: "Bearer".to_string(),
                expires_in: Some(3600.0),
                scope: None,
                refresh_token: Some("mcp-refresh-2".to_string()),
            };
            block_on(transport_provider().save_tokens(tokens)).unwrap();
        });
        assert_eq!(stored["mcpOAuth"][&key]["refreshToken"], "mcp-refresh-2");
    }

    /// A revocation's clear and its step-up write are one section, CC's
    /// synchronous stretch.
    #[test]
    fn a_revocations_writes_wait_for_another_write_of_the_store() {
        let (stored, key) = mcp_store_write_with_section_held(|| {
            block_on(revoke_server_tokens("docs", &test_http_config(), true)).unwrap();
        });
        assert_eq!(
            stored["mcpOAuth"][&key],
            serde_json::json!({
                "serverName": "docs",
                "serverUrl": "https://example.com/mcp",
                "accessToken": "",
                "expiresAt": 0,
                "stepUpScope": "admin",
            })
        );
    }

    #[test]
    fn perform_mcp_oauth_flow_xaa_disabled_fails_without_standard_oauth_fallback() {
        with_temp_config_home(|_| {
            let _xaa = EnvVarGuard::unset("CLAUDE_CODE_ENABLE_XAA");
            let error = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(perform_mcp_oauth_flow(
                    "docs",
                    &test_http_xaa_config(),
                    McpOAuthFlowOptions::default(),
                ))
                .expect_err("XAA config must not fall back to normal OAuth when gate is off");
            assert!(
                error.to_string().contains("XAA is not enabled"),
                "error={error}"
            );
        });
    }

    #[test]
    fn claude_auth_provider_tokens_uses_active_cached_token_without_refresh_probe() {
        let token = with_temp_config_home(|home| {
            let server_key =
                get_server_key("docs", "http", "https://example.com/mcp", &BTreeMap::new());
            std::fs::write(
                home.join(get_storage_file_name()),
                serde_json::json!({
                    "mcpOAuth": {
                        server_key: {
                            "serverName": "docs",
                            "serverUrl": "https://example.com/mcp",
                            "accessToken": "active-token",
                            "expiresAt": now_ms() + 10 * 60 * 1000,
                            "clientId": "stored-client"
                        }
                    }
                })
                .to_string(),
            )
            .unwrap();
            block_on(ClaudeAuthProvider::new("docs", &test_http_config()).tokens())
                .map(|tokens| tokens.and_then(|tokens| tokens.access_token))
        })
        .unwrap();

        assert_eq!(token.as_deref(), Some("active-token"));
    }

    #[test]
    fn claude_auth_provider_tokens_returns_none_for_expired_token_without_refresh() {
        let token = with_temp_config_home(|home| {
            let server_key =
                get_server_key("docs", "http", "https://example.com/mcp", &BTreeMap::new());
            std::fs::write(
                home.join(get_storage_file_name()),
                serde_json::json!({
                    "mcpOAuth": {
                        server_key: {
                            "serverName": "docs",
                            "serverUrl": "https://example.com/mcp",
                            "accessToken": "expired-token",
                            "expiresAt": now_ms().saturating_sub(1000),
                            "clientId": "stored-client"
                        }
                    }
                })
                .to_string(),
            )
            .unwrap();
            block_on(ClaudeAuthProvider::new("docs", &test_http_config()).tokens())
                .map(|tokens| tokens.and_then(|tokens| tokens.access_token))
        })
        .unwrap();

        assert_eq!(token, None);
    }

    #[test]
    fn blocked_mcp_token_delete_preserves_step_up_entry_bytes() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        with_temp_config_home(|home| {
            let server_key =
                get_server_key("docs", "http", "https://example.com/mcp", &BTreeMap::new());
            let credentials_path = home.join(get_storage_file_name());
            let original = serde_json::json!({
                "mcpOAuth": {
                    server_key.clone(): {
                        "serverName": "docs",
                        "serverUrl": "https://example.com/mcp",
                        "accessToken": "",
                        "expiresAt": 0,
                        "stepUpScope": "admin write",
                        "discoveryState": {
                            "authorizationServerUrl": "https://auth.example.com",
                            "resourceMetadataUrl": "https://example.com/.well-known/oauth-protected-resource/mcp",
                            "authorizationServerMetadata": {"large": "legacy blob stripped"}
                        }
                    }
                }
            })
            .to_string();
            std::fs::write(&credentials_path, &original).unwrap();
            let error = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(revoke_server_tokens("docs", &test_http_config(), true))
                .expect_err("MCP OAuth token deletion must be default-closed");
            assert!(
                error
                    .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>(
                    )
                    .is_some()
            );
            assert_eq!(
                std::fs::read_to_string(&credentials_path).unwrap(),
                original
            );
        });
    }

    /// CC `refreshAuthorization`'s lock name (`:2095-2096`): every UTF-16
    /// unit that is not an ASCII letter or digit becomes `_`.
    #[test]
    fn the_refresh_lock_name_replaces_each_utf16_unit() {
        assert_eq!(runtime::sanitized_server_key("docs|0a1b"), "docs_0a1b");
        assert_eq!(runtime::sanitized_server_key("café"), "caf_");
        assert_eq!(runtime::sanitized_server_key("a😀b"), "a__b");
    }

    /// The token endpoint the stand-in serves for an MCP server's
    /// authorization server.
    const MCP_TOKEN_ROUTE: &str = "POST /token";

    /// A stored OAuth entry for `test_http_config()`'s server that expires
    /// in `expires_in_ms`, with the stand-in as its authorization server in
    /// the persisted discovery state, so a refresh asks only its token
    /// endpoint. Returns the server key.
    fn write_mcp_entry(
        server: &crate::utils::test_env::FakeOAuthServer,
        expires_in_ms: u64,
    ) -> String {
        write_mcp_entry_with(server, expires_in_ms, |_, _| {})
    }

    /// The metadata the stand-in publishes as an MCP server's authorization
    /// server.
    fn mcp_as_metadata(base: &str) -> serde_json::Value {
        serde_json::json!({
            "issuer": base,
            "authorization_endpoint": format!("{base}/authorize"),
            "token_endpoint": format!("{base}/token"),
            "response_types_supported": ["code"],
        })
    }

    /// [`write_mcp_entry`]'s store, which `edit` may change first — the
    /// whole store, and the key of the entry.
    fn write_mcp_entry_with(
        server: &crate::utils::test_env::FakeOAuthServer,
        expires_in_ms: u64,
        edit: impl FnOnce(&mut serde_json::Value, &str),
    ) -> String {
        let base = server.base_url();
        let key = get_server_key("docs", "http", "https://example.com/mcp", &BTreeMap::new());
        let mut store = serde_json::json!({
            "mcpOAuth": {
                key.clone(): {
                    "serverName": "docs",
                    "serverUrl": "https://example.com/mcp",
                    "accessToken": "mcp-old",
                    "refreshToken": "mcp-refresh-1",
                    "expiresAt": now_ms() + expires_in_ms,
                    "scope": "read",
                    "clientId": "stored-client",
                    "discoveryState": {
                        "authorizationServerUrl": base,
                        "authorizationServerMetadata": mcp_as_metadata(&base),
                    },
                }
            }
        });
        edit(&mut store, &key);
        std::fs::write(
            server.config_home().join(get_storage_file_name()),
            store.to_string(),
        )
        .unwrap();
        key
    }

    fn stored_mcp_entry(
        server: &crate::utils::test_env::FakeOAuthServer,
        key: &str,
    ) -> serde_json::Value {
        let stored: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(server.config_home().join(get_storage_file_name())).unwrap(),
        )
        .unwrap();
        stored["mcpOAuth"][key].clone()
    }

    fn mcp_refresh_events() -> Vec<(String, serde_json::Value)> {
        crate::services::analytics::queued_events_for_test()
            .into_iter()
            .filter(|(name, _)| name.starts_with("tengu_mcp_oauth_refresh"))
            .collect()
    }

    fn token_form(request: &crate::utils::test_env::FakeOAuthRequest) -> BTreeMap<String, String> {
        url::form_urlencoded::parse(request.body.as_bytes())
            .into_owned()
            .collect()
    }

    /// CC `:1645-1684`, `:2090-2175`, `:2177-2276`, `:1704-1730`, the gate
    /// open against the loopback stand-in: a token expiring within five
    /// minutes is refreshed — under the config home's lock, with the stored
    /// refresh token and client, the metadata from the persisted discovery
    /// state — and the new tokens replace the old in the entry, which keeps
    /// the rest; the success is logged and the lock let go.
    #[test]
    fn an_expiring_mcp_token_is_refreshed_under_the_lock_and_saved() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        server.respond(
            MCP_TOKEN_ROUTE,
            200,
            serde_json::json!({
                "access_token": "mcp-new",
                "refresh_token": "mcp-refresh-2",
                "expires_in": 3600,
                "token_type": "Bearer",
                "scope": "read",
            })
            .to_string(),
        );
        let key = write_mcp_entry(&server, 60_000);

        let tokens = block_on(ClaudeAuthProvider::new("docs", &test_http_config()).tokens())
            .unwrap()
            .expect("the refreshed tokens");

        assert_eq!(tokens.access_token.as_deref(), Some("mcp-new"));
        assert_eq!(tokens.refresh_token.as_deref(), Some("mcp-refresh-2"));
        let requests = server.requests();
        assert_eq!(
            requests
                .iter()
                .map(|request| format!("{} {}", request.method, request.path))
                .collect::<Vec<_>>(),
            [MCP_TOKEN_ROUTE]
        );
        let form = token_form(&requests[0]);
        assert_eq!(form["grant_type"], "refresh_token");
        assert_eq!(form["refresh_token"], "mcp-refresh-1");
        assert_eq!(form["client_id"], "stored-client");
        assert_eq!(form["resource"], "https://example.com/mcp");
        let entry = stored_mcp_entry(&server, &key);
        assert_eq!(entry["accessToken"], "mcp-new");
        assert_eq!(entry["refreshToken"], "mcp-refresh-2");
        assert_eq!(entry["scope"], "read");
        assert_eq!(entry["clientId"], "stored-client");
        assert!(entry["discoveryState"]["authorizationServerMetadata"].is_object());
        let expires_at = entry["expiresAt"].as_u64().unwrap();
        assert!(
            expires_at > now_ms() + 3_500_000 && expires_at <= now_ms() + 3_600_000,
            "{expires_at}"
        );
        assert_eq!(
            mcp_refresh_events(),
            [(
                "tengu_mcp_oauth_refresh_success".to_string(),
                serde_json::json!({
                    "transportType": "http",
                    "mcpServerBaseUrl": crate::services::mcp::utils::get_logging_safe_mcp_base_url(
                        &test_http_config()
                    ),
                })
            )]
        );
        let lock = server.config_home().join(format!(
            "mcp-refresh-{}.lock.lock",
            runtime::sanitized_server_key(&key)
        ));
        assert!(!lock.exists(), "the refresh lock was let go");
    }

    /// CC `:1704-1730` and the SDK's `refreshAuthorization`, the gate open: a
    /// refresh response without a refresh token keeps the one sent, one
    /// without a scope leaves none in the entry, and one without a lifetime
    /// counts as an hour.
    #[test]
    fn a_refresh_without_a_new_refresh_token_or_scope_keeps_the_token_and_drops_the_scope() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        server.respond(
            MCP_TOKEN_ROUTE,
            200,
            r#"{"access_token":"mcp-new","token_type":"Bearer"}"#,
        );
        let key = write_mcp_entry(&server, 60_000);

        let tokens = block_on(ClaudeAuthProvider::new("docs", &test_http_config()).tokens())
            .unwrap()
            .unwrap();

        assert_eq!(tokens.access_token.as_deref(), Some("mcp-new"));
        let entry = stored_mcp_entry(&server, &key);
        assert_eq!(entry["refreshToken"], "mcp-refresh-1");
        assert!(entry.get("scope").is_none(), "{entry}");
        let expires_at = entry["expiresAt"].as_u64().unwrap();
        assert!(expires_at > now_ms() + 3_500_000, "{expires_at}");
    }

    /// CC `:2140-2158`, the gate open: under the lock the store is read
    /// again, and tokens another process refreshed meanwhile are taken as
    /// they are, with no request and no event.
    #[test]
    fn a_refresh_takes_the_tokens_another_process_stored_meanwhile() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = crate::utils::test_env::FakeOAuthServer::start();
        write_mcp_entry(&server, 10 * 60_000);

        let tokens = block_on(
            ClaudeAuthProvider::new("docs", &test_http_config())
                .refresh_authorization("mcp-refresh-0".to_string()),
        )
        .unwrap()
        .expect("the stored tokens");

        assert_eq!(tokens.access_token.as_deref(), Some("mcp-old"));
        assert_eq!(tokens.refresh_token.as_deref(), Some("mcp-refresh-1"));
        assert!(tokens.expires_in.is_some_and(|seconds| seconds > 300.0));
        assert!(server.requests().is_empty(), "{:#?}", server.requests());
        assert!(mcp_refresh_events().is_empty());
    }

    /// CC `:2283-2316`, the gate open: an `invalid_grant` with nothing fresher
    /// in the store clears the entry's tokens and logs the reason; the
    /// provider then returns the tokens it read (`:1686-1693`).
    #[test]
    fn an_invalid_grant_clears_the_stored_tokens() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        server.respond(
            MCP_TOKEN_ROUTE,
            400,
            r#"{"error":"invalid_grant","error_description":"revoked"}"#,
        );
        let key = write_mcp_entry(&server, 60_000);

        let tokens = block_on(ClaudeAuthProvider::new("docs", &test_http_config()).tokens())
            .unwrap()
            .unwrap();

        assert_eq!(tokens.access_token.as_deref(), Some("mcp-old"));
        assert_eq!(server.requests().len(), 1);
        let entry = stored_mcp_entry(&server, &key);
        assert_eq!(entry["accessToken"], "");
        assert!(entry.get("refreshToken").is_none(), "{entry}");
        assert_eq!(entry["expiresAt"], 0);
        assert_eq!(
            mcp_refresh_events()
                .into_iter()
                .map(|(name, metadata)| (name, metadata["reason"].clone()))
                .collect::<Vec<_>>(),
            [(
                "tengu_mcp_oauth_refresh_failure".to_string(),
                serde_json::json!("invalid_grant")
            )]
        );
    }

    /// CC `:2318-2346`, the gate open: a refusal that is neither an
    /// `invalid_grant` nor transient is tried once and logged as
    /// `request_failed`; the store is left as it was and the current tokens
    /// are returned.
    #[test]
    fn a_failed_refresh_returns_the_current_tokens() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        server.respond(MCP_TOKEN_ROUTE, 400, r#"{"error":"invalid_request"}"#);
        let key = write_mcp_entry(&server, 60_000);
        let before = stored_mcp_entry(&server, &key);

        let tokens = block_on(ClaudeAuthProvider::new("docs", &test_http_config()).tokens())
            .unwrap()
            .unwrap();

        assert_eq!(tokens.access_token.as_deref(), Some("mcp-old"));
        assert_eq!(tokens.refresh_token.as_deref(), Some("mcp-refresh-1"));
        assert_eq!(server.requests().len(), 1);
        assert_eq!(stored_mcp_entry(&server, &key), before);
        assert_eq!(
            mcp_refresh_events()
                .into_iter()
                .map(|(_, metadata)| metadata["reason"].clone())
                .collect::<Vec<_>>(),
            [serde_json::json!("request_failed")]
        );
    }

    /// CC `_refreshInProgress` (`:1651-1667`), the gate open: two `tokens()`
    /// on one provider while its token expires share one refresh — the
    /// second joins it, so the lock is taken once (without the sharing the
    /// lock and the re-read under it would still keep the request single).
    /// The token endpoint answers once the join is logged: otherwise the
    /// refresh, run on the process runtime, can end before the second call
    /// gets there, and the second starts one of its own.
    #[test]
    fn concurrent_tokens_on_one_provider_share_one_refresh() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        const JOINED: &str = "Token refresh already in progress, reusing existing promise";
        let logged = std::sync::Arc::new((
            std::sync::Mutex::new(Vec::<String>::new()),
            std::sync::Condvar::new(),
        ));
        let recorded = std::sync::Arc::clone(&logged);
        crate::utils::log::attach_error_log_sink(crate::utils::log::ErrorLogSink {
            log_error: std::sync::Arc::new(|_| Ok(())),
            log_mcp_error: std::sync::Arc::new(|_, _| Ok(())),
            log_mcp_debug: std::sync::Arc::new(move |_, message| {
                recorded.0.lock().unwrap().push(message.to_string());
                recorded.1.notify_all();
                Ok(())
            }),
            get_errors_path: std::sync::Arc::new(|| Err(std::io::ErrorKind::Unsupported.into())),
            get_mcp_logs_path: std::sync::Arc::new(|_| Err(std::io::ErrorKind::Unsupported.into())),
        })
        .unwrap();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let joined = std::sync::Arc::clone(&logged);
        server.respond_with(MCP_TOKEN_ROUTE, move |_| {
            let (lines, logged) = &*joined;
            drop(
                logged
                    .wait_while(lines.lock().unwrap(), |lines| {
                        !lines.iter().any(|line| line == JOINED)
                    })
                    .unwrap(),
            );
            crate::utils::test_env::FakeOAuthReply {
                status: 200,
                headers: Vec::new(),
                body: r#"{"access_token":"mcp-new","refresh_token":"mcp-refresh-2","expires_in":3600,"token_type":"Bearer"}"#.to_string(),
            }
        });
        write_mcp_entry(&server, 60_000);
        let provider = ClaudeAuthProvider::new("docs", &test_http_config());

        let (first, second) = block_on(futures::future::join(provider.tokens(), provider.tokens()));

        for tokens in [first, second] {
            assert_eq!(
                tokens
                    .unwrap()
                    .and_then(|tokens| tokens.access_token)
                    .as_deref(),
                Some("mcp-new")
            );
        }
        assert_eq!(server.requests().len(), 1, "{:#?}", server.requests());
        assert_eq!(mcp_refresh_events().len(), 1);
        let debug = logged.0.lock().unwrap().clone();
        let count = |message: &str| debug.iter().filter(|line| *line == message).count();
        assert_eq!(count(JOINED), 1, "{debug:#?}");
        assert_eq!(count("Acquiring refresh lock (attempt 1)"), 1, "{debug:#?}");
    }

    /// CC `:1625-1650`, `:1686-1693`: with a step-up pending for a scope the
    /// token lacks, an expiring token is not refreshed — refreshing cannot
    /// raise the scope — and is returned without its refresh token.
    #[test]
    fn a_pending_step_up_holds_back_the_refresh_and_the_refresh_token() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = crate::utils::test_env::FakeOAuthServer::start();
        write_mcp_entry(&server, 60_000);
        let provider = ClaudeAuthProvider::new("docs", &test_http_config());
        provider.mark_step_up_pending("read write");

        let tokens = block_on(provider.tokens()).unwrap().unwrap();

        assert_eq!(tokens.access_token.as_deref(), Some("mcp-old"));
        assert_eq!(tokens.refresh_token, None);
        assert!(server.requests().is_empty(), "{:#?}", server.requests());
    }

    /// The token endpoint's metadata, persisted as the URL alone (as
    /// `saveDiscoveryState` keeps it, CC `:1997-2035`), is found again by
    /// the SDK's `discoverAuthorizationServerMetadata` (`:2229-2240`) at the
    /// authorization server's own well-known URL, then the refresh goes out.
    #[test]
    fn a_refresh_rediscovers_the_metadata_from_the_persisted_server_url() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let base = server.base_url();
        server.respond(
            "GET /.well-known/oauth-authorization-server",
            200,
            mcp_as_metadata(&base).to_string(),
        );
        server.respond(
            MCP_TOKEN_ROUTE,
            200,
            r#"{"access_token":"mcp-new","token_type":"Bearer","expires_in":3600}"#,
        );
        write_mcp_entry_with(&server, 60_000, |store, key| {
            store["mcpOAuth"][key]["discoveryState"] =
                serde_json::json!({ "authorizationServerUrl": base });
        });

        let tokens = block_on(ClaudeAuthProvider::new("docs", &test_http_config()).tokens())
            .unwrap()
            .unwrap();

        assert_eq!(tokens.access_token.as_deref(), Some("mcp-new"));
        let requests = server.requests();
        assert_eq!(
            requests
                .iter()
                .map(|request| format!("{} {}", request.method, request.path))
                .collect::<Vec<_>>(),
            [
                "GET /.well-known/oauth-authorization-server",
                MCP_TOKEN_ROUTE
            ]
        );
        assert_eq!(
            requests[0].header("mcp-protocol-version"),
            Some("2025-11-25")
        );
    }

    /// CC `:2245-2253`: when neither the persisted authorization server nor
    /// discovery from the MCP server finds metadata, nothing is sent to a
    /// token endpoint and `metadata_discovery_failed` is logged.
    #[test]
    fn a_refresh_without_any_metadata_sends_nothing() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let base = server.base_url();
        let config = crate::services::mcp::types::ScopedMcpServerConfig {
            url: Some(format!("{base}/mcp")),
            ..test_http_config()
        };
        let key = get_server_key("docs", "http", &format!("{base}/mcp"), &BTreeMap::new());
        std::fs::write(
            server.config_home().join(get_storage_file_name()),
            serde_json::json!({"mcpOAuth": {key: {
                "accessToken": "mcp-old",
                "refreshToken": "mcp-refresh-1",
                "expiresAt": now_ms() + 60_000,
                "clientId": "stored-client",
                "discoveryState": {"authorizationServerUrl": format!("{base}/as")},
            }}})
            .to_string(),
        )
        .unwrap();

        let tokens = block_on(ClaudeAuthProvider::new("docs", &config).tokens())
            .unwrap()
            .unwrap();

        assert_eq!(tokens.access_token.as_deref(), Some("mcp-old"));
        let requests = server.requests();
        assert!(
            requests.iter().all(|request| request.method == "GET"),
            "{requests:#?}"
        );
        assert_eq!(
            requests
                .iter()
                .take(3)
                .map(|request| request.path.as_str())
                .collect::<Vec<_>>(),
            [
                "/.well-known/oauth-authorization-server/as",
                "/.well-known/openid-configuration/as",
                "/as/.well-known/openid-configuration",
            ]
        );
        assert_eq!(
            mcp_refresh_events()
                .into_iter()
                .map(|(_, metadata)| metadata["reason"].clone())
                .collect::<Vec<_>>(),
            [serde_json::json!("metadata_discovery_failed")]
        );
    }

    /// CC `:2326-2346`: a token endpoint answer that is not an OAuth error —
    /// the SDK's `ServerError` — is transient: three attempts, then
    /// `transient_retries_exhausted`.
    #[test]
    fn a_server_error_is_retried_three_times() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        server.respond(MCP_TOKEN_ROUTE, 502, "<html>bad gateway</html>");
        write_mcp_entry(&server, 60_000);

        let tokens = block_on(ClaudeAuthProvider::new("docs", &test_http_config()).tokens())
            .unwrap()
            .unwrap();

        assert_eq!(tokens.access_token.as_deref(), Some("mcp-old"));
        assert_eq!(server.requests().len(), 3, "{:#?}", server.requests());
        assert_eq!(
            mcp_refresh_events()
                .into_iter()
                .map(|(_, metadata)| metadata["reason"].clone())
                .collect::<Vec<_>>(),
            [serde_json::json!("transient_retries_exhausted")]
        );
    }

    /// CC `normalizeOAuthErrorBody` (`:157-190`): a success carrying a
    /// non-standard `invalid_grant` code is an `invalid_grant`, which clears
    /// the stored tokens.
    #[test]
    fn a_success_with_a_nonstandard_invalid_grant_clears_the_tokens() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        server.respond(MCP_TOKEN_ROUTE, 200, r#"{"error":"invalid_refresh_token"}"#);
        let key = write_mcp_entry(&server, 60_000);

        block_on(ClaudeAuthProvider::new("docs", &test_http_config()).tokens()).unwrap();

        let entry = stored_mcp_entry(&server, &key);
        assert_eq!(entry["accessToken"], "");
        assert!(entry.get("refreshToken").is_none(), "{entry}");
        assert_eq!(
            mcp_refresh_events()
                .into_iter()
                .map(|(_, metadata)| metadata["reason"].clone())
                .collect::<Vec<_>>(),
            [serde_json::json!("invalid_grant")]
        );
    }

    /// CC `clientInformation` (`:1480-1509`) and the SDK's
    /// `selectClientAuthMethod` (`client/auth.js:24-54`): with no stored
    /// client, the configured client ID and its configured secret; with no
    /// methods advertised, `client_secret_post`.
    #[test]
    fn a_configured_client_refreshes_with_its_secret_in_the_body() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        server.respond(
            MCP_TOKEN_ROUTE,
            200,
            r#"{"access_token":"mcp-new","token_type":"Bearer"}"#,
        );
        write_mcp_entry_with(&server, 60_000, |store, key| {
            store["mcpOAuth"][key]
                .as_object_mut()
                .unwrap()
                .remove("clientId");
            store["mcpOAuthClientConfig"] = serde_json::json!({ key: {"clientSecret": "s3cret"} });
        });

        block_on(ClaudeAuthProvider::new("docs", &test_http_config()).tokens()).unwrap();

        let requests = server.requests();
        let form = token_form(&requests[0]);
        assert_eq!(form["client_id"], "configured-client");
        assert_eq!(form["client_secret"], "s3cret");
        assert_eq!(requests[0].header("authorization"), None);
    }

    /// The SDK's `selectClientAuthMethod` with `client_secret_basic`
    /// advertised and a secret: HTTP Basic, the body without the client.
    #[test]
    fn an_advertised_basic_method_authenticates_in_the_header() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        server.respond(
            MCP_TOKEN_ROUTE,
            200,
            r#"{"access_token":"mcp-new","token_type":"Bearer"}"#,
        );
        write_mcp_entry_with(&server, 60_000, |store, key| {
            let entry = &mut store["mcpOAuth"][key];
            entry["clientSecret"] = "s3cret".into();
            entry["discoveryState"]["authorizationServerMetadata"]["token_endpoint_auth_methods_supported"] =
                serde_json::json!(["client_secret_basic"]);
        });

        block_on(ClaudeAuthProvider::new("docs", &test_http_config()).tokens()).unwrap();

        let requests = server.requests();
        use base64::Engine as _;
        assert_eq!(
            requests[0].header("authorization"),
            Some(
                format!(
                    "Basic {}",
                    base64::engine::general_purpose::STANDARD.encode("stored-client:s3cret")
                )
                .as_str()
            )
        );
        assert!(!token_form(&requests[0]).contains_key("client_id"));
    }

    /// CC `:2257-2262`: no client to refresh as logs `no_client_info` and
    /// sends nothing.
    #[test]
    fn a_refresh_without_a_client_sends_nothing() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = crate::utils::test_env::FakeOAuthServer::start();
        write_mcp_entry_with(&server, 60_000, |store, key| {
            store["mcpOAuth"][key]
                .as_object_mut()
                .unwrap()
                .remove("clientId");
        });
        let config = crate::services::mcp::types::ScopedMcpServerConfig {
            oauth: None,
            ..test_http_config()
        };

        block_on(ClaudeAuthProvider::new("docs", &config).tokens()).unwrap();

        assert!(server.requests().is_empty(), "{:#?}", server.requests());
        assert_eq!(
            mcp_refresh_events()
                .into_iter()
                .map(|(_, metadata)| metadata["reason"].clone())
                .collect::<Vec<_>>(),
            [serde_json::json!("no_client_info")]
        );
    }

    /// The gate closed: with the metadata persisted the refresh reaches its
    /// token request, which refuses — the refusal is `tokens()`'s, the
    /// stored bytes stay, and the lock is let go.
    #[test]
    fn a_closed_gate_refuses_the_refresh_request_and_lets_the_lock_go() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        with_temp_config_home(|home| {
            let base = "http://127.0.0.1:9";
            let key = get_server_key("docs", "http", "https://example.com/mcp", &BTreeMap::new());
            let store = home.join(get_storage_file_name());
            std::fs::write(
                &store,
                serde_json::json!({"mcpOAuth": {key.clone(): {
                    "accessToken": "mcp-old",
                    "refreshToken": "mcp-refresh-1",
                    "expiresAt": now_ms() + 60_000,
                    "clientId": "stored-client",
                    "discoveryState": {
                        "authorizationServerUrl": base,
                        "authorizationServerMetadata": mcp_as_metadata(base),
                    },
                }}})
                .to_string(),
            )
            .unwrap();
            let before = std::fs::read(&store).unwrap();

            let error = block_on(ClaudeAuthProvider::new("docs", &test_http_config()).tokens())
                .expect_err("the closed gate refuses the refresh");

            assert!(
                error
                    .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>(
                    )
                    .is_some(),
                "{error}"
            );
            assert_eq!(std::fs::read(&store).unwrap(), before);
            let lock = home.join(format!(
                "mcp-refresh-{}.lock.lock",
                runtime::sanitized_server_key(&key)
            ));
            assert!(!lock.exists());
        });
    }

    /// The flow's server: `{base}/mcp`, whose RFC 9728 metadata names the
    /// stand-in as its authorization server, with the RFC 8414 metadata, a
    /// registration endpoint issuing `dcr-client` and a token endpoint
    /// issuing `mcp-new`.
    fn serve_flow_authorization_server(server: &crate::utils::test_env::FakeOAuthServer) {
        let base = server.base_url();
        server.respond(
            "GET /.well-known/oauth-protected-resource/mcp",
            200,
            flow_resource_metadata(server).to_string(),
        );
        server.respond(
            "GET /.well-known/oauth-authorization-server",
            200,
            serde_json::json!({
                "issuer": base,
                "authorization_endpoint": format!("{base}/authorize"),
                "token_endpoint": format!("{base}/token"),
                "registration_endpoint": format!("{base}/register"),
                "response_types_supported": ["code"],
                "code_challenge_methods_supported": ["S256"],
            })
            .to_string(),
        );
        server.respond(
            "POST /register",
            201,
            serde_json::json!({
                "client_id": "dcr-client",
                "redirect_uris": ["http://localhost:3118/callback"],
            })
            .to_string(),
        );
        server.respond(MCP_TOKEN_ROUTE, 200, flow_tokens().to_string());
    }

    fn flow_tokens() -> Value {
        serde_json::json!({
            "access_token": "mcp-new",
            "token_type": "Bearer",
            "expires_in": 3600,
            "refresh_token": "mcp-refresh-2",
            "scope": "mcp:read",
        })
    }

    fn flow_resource_metadata(server: &crate::utils::test_env::FakeOAuthServer) -> Value {
        let base = server.base_url();
        serde_json::json!({
            "resource": format!("{base}/mcp"),
            "authorization_servers": [base],
            "scopes_supported": ["mcp:read"],
        })
    }

    fn flow_config(
        server: &crate::utils::test_env::FakeOAuthServer,
    ) -> crate::services::mcp::types::ScopedMcpServerConfig {
        crate::services::mcp::types::ScopedMcpServerConfig {
            url: Some(format!("{}/mcp", server.base_url())),
            oauth: None,
            ..test_http_config()
        }
    }

    fn flow_server_key(config: &crate::services::mcp::types::ScopedMcpServerConfig) -> String {
        get_server_key(
            "docs",
            "http",
            config.url.as_deref().unwrap(),
            &config.headers,
        )
    }

    fn write_flow_store(server: &crate::utils::test_env::FakeOAuthServer, store: Value) {
        std::fs::write(
            server.config_home().join(get_storage_file_name()),
            store.to_string(),
        )
        .unwrap();
    }

    fn flow_routes(server: &crate::utils::test_env::FakeOAuthServer) -> Vec<String> {
        server
            .requests()
            .iter()
            .map(|request| format!("{} {}", request.method, request.path))
            .collect()
    }

    fn query_param(url: &url::Url, key: &str) -> Option<String> {
        url.query_pairs()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.into_owned())
    }

    fn form_encode(value: &str) -> String {
        url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
    }

    fn mcp_flow_events() -> Vec<(String, Value)> {
        crate::services::analytics::queued_events_for_test()
            .into_iter()
            .filter(|(name, _)| name.starts_with("tengu_mcp_oauth_flow"))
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

    /// One run of the flow, with the browser opened by nobody and played by
    /// `browser`: given the authorization URL it returns the query of the
    /// redirect it sends to the loopback callback server, or `None` to send
    /// none.
    struct FlowRun {
        result: anyhow::Result<()>,
        authorization_url: Option<url::Url>,
        /// The callback server's whole answer to the redirect.
        page: Option<String>,
    }

    fn run_flow(
        config: &crate::services::mcp::types::ScopedMcpServerConfig,
        options: McpOAuthFlowOptions,
        browser: impl Fn(&url::Url) -> Option<String> + Send + Sync + 'static,
    ) -> FlowRun {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(None::<url::Url>));
        let redirect = std::sync::Arc::new(std::sync::Mutex::new(
            None::<std::thread::JoinHandle<String>>,
        ));
        let on_authorization_url: McpAuthorizationUrlCallback = {
            let seen = std::sync::Arc::clone(&seen);
            let redirect = std::sync::Arc::clone(&redirect);
            std::sync::Arc::new(move |url: String| {
                let url = url::Url::parse(&url).unwrap();
                *seen.lock().unwrap() = Some(url.clone());
                let Some(query) = browser(&url) else {
                    return;
                };
                let port = url::Url::parse(&query_param(&url, "redirect_uri").unwrap())
                    .unwrap()
                    .port()
                    .unwrap();
                // The listener is bound before the URL is handed over, so
                // the connection waits in its backlog.
                *redirect.lock().unwrap() = Some(std::thread::spawn(move || {
                    use std::io::{Read as _, Write as _};
                    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                    stream
                        .write_all(
                            format!(
                                "GET /callback?{query} HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n"
                            )
                            .as_bytes(),
                        )
                        .unwrap();
                    let mut page = String::new();
                    let _ = stream.read_to_string(&mut page);
                    page
                }));
            })
        };
        let result = block_on(perform_mcp_oauth_flow(
            "docs",
            config,
            McpOAuthFlowOptions {
                skip_browser_open: true,
                on_authorization_url: Some(on_authorization_url),
                ..options
            },
        ));
        let page = redirect
            .lock()
            .unwrap()
            .take()
            .map(|thread| thread.join().unwrap());
        FlowRun {
            result,
            authorization_url: seen.lock().unwrap().clone(),
            page,
        }
    }

    /// The query of a redirect bringing `code` with the flow's state.
    fn redirect_with_code(code: &'static str) -> impl Fn(&url::Url) -> Option<String> {
        move |url| {
            Some(format!(
                "code={code}&state={}",
                form_encode(&query_param(url, "state").unwrap())
            ))
        }
    }

    /// CC `:847-1351`, the gate open against the loopback stand-in: the
    /// server's stored entry is cleared, a client registered (RFC 7591), the
    /// authorization URL handed over with PKCE, the provider's state and the
    /// scope the protected resource advertises; the redirect is answered with
    /// the success page and its code exchanged — with the verifier and the
    /// redirect URI — for the tokens the entry then keeps. The start and
    /// success events share one attempt ID.
    #[test]
    fn the_oauth_flow_registers_redirects_and_exchanges_the_code() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_flow_authorization_server(&server);
        // Only a code is exchanged: a refresh would mean the stale entry
        // was not cleared, and is refused so the flow goes on to redirect.
        server.respond_with(MCP_TOKEN_ROUTE, |request| {
            if token_form(request)["grant_type"] == "authorization_code" {
                crate::utils::test_env::FakeOAuthReply {
                    status: 200,
                    headers: Vec::new(),
                    body: flow_tokens().to_string(),
                }
            } else {
                crate::utils::test_env::FakeOAuthReply {
                    status: 400,
                    headers: Vec::new(),
                    body: r#"{"error":"invalid_grant"}"#.to_string(),
                }
            }
        });
        let config = flow_config(&server);
        let key = flow_server_key(&config);
        let base = server.base_url();
        write_flow_store(
            &server,
            serde_json::json!({"mcpOAuth": {key.clone(): {
                "accessToken": "stale",
                "refreshToken": "stale-refresh",
                "expiresAt": 0,
                "clientId": "old-client",
            }}}),
        );

        let issuer = base.clone();
        let run = run_flow(&config, McpOAuthFlowOptions::default(), move |url| {
            Some(format!(
                "code=code-1&state={}&iss={}",
                form_encode(&query_param(url, "state").unwrap()),
                form_encode(&issuer)
            ))
        });

        run.result.unwrap();
        let url = run.authorization_url.unwrap();
        assert_eq!(
            url.as_str().split('?').next(),
            Some(&*format!("{base}/authorize"))
        );
        assert_eq!(query_param(&url, "response_type").as_deref(), Some("code"));
        assert_eq!(
            query_param(&url, "client_id").as_deref(),
            Some("dcr-client")
        );
        assert_eq!(
            query_param(&url, "code_challenge_method").as_deref(),
            Some("S256")
        );
        assert_eq!(query_param(&url, "scope").as_deref(), Some("mcp:read"));
        assert_eq!(query_param(&url, "resource"), Some(format!("{base}/mcp")));
        let redirect_uri = query_param(&url, "redirect_uri").unwrap();
        assert!(
            redirect_uri.starts_with("http://localhost:") && redirect_uri.ends_with("/callback"),
            "{redirect_uri}"
        );
        let page = run.page.unwrap();
        assert!(page.starts_with("HTTP/1.1 200 OK\r\n"), "{page}");
        assert!(page.contains("Content-Type: text/html\r\n"), "{page}");
        assert!(
            page.ends_with(
                "<h1>Authentication Successful</h1><p>You can close this window. Return to Claude Code.</p>"
            ),
            "{page}"
        );

        // The metadata for the scope, then the SDK's `auth()` twice: full
        // discovery and the registration; the discovery the stored URLs
        // leave to do, and the exchange.
        assert_eq!(
            flow_routes(&server),
            [
                "GET /.well-known/oauth-protected-resource/mcp",
                "GET /.well-known/oauth-authorization-server",
                "GET /.well-known/oauth-protected-resource/mcp",
                "GET /.well-known/oauth-authorization-server",
                "POST /register",
                "GET /.well-known/oauth-authorization-server",
                "GET /.well-known/oauth-protected-resource/mcp",
                MCP_TOKEN_ROUTE,
            ]
        );
        let requests = server.requests();
        let form = token_form(requests.last().unwrap());
        assert_eq!(form["grant_type"], "authorization_code");
        assert_eq!(form["code"], "code-1");
        assert_eq!(form["redirect_uri"], redirect_uri);
        assert_eq!(form["client_id"], "dcr-client");
        assert_eq!(form["resource"], format!("{base}/mcp"));
        assert_eq!(
            query_param(&url, "code_challenge").unwrap(),
            crate::utils::mcp_sdk::client::auth::pkce_code_challenge(&form["code_verifier"])
        );

        let entry = stored_mcp_entry(&server, &key);
        assert_eq!(entry["accessToken"], "mcp-new");
        assert_eq!(entry["refreshToken"], "mcp-refresh-2");
        assert_eq!(entry["scope"], "mcp:read");
        assert_eq!(entry["clientId"], "dcr-client");
        assert_eq!(entry.get("stepUpScope"), None);

        let events = mcp_flow_events();
        let attempt = events[0].1["flowAttemptId"].clone();
        assert!(attempt.is_string(), "{events:?}");
        let base_url = crate::services::mcp::utils::get_logging_safe_mcp_base_url(&config);
        assert_eq!(
            events,
            [
                (
                    "tengu_mcp_oauth_flow_start".to_string(),
                    serde_json::json!({
                        "flowAttemptId": attempt,
                        "isOAuthFlow": true,
                        "transportType": "http",
                        "mcpServerBaseUrl": base_url,
                    })
                ),
                (
                    "tengu_mcp_oauth_flow_success".to_string(),
                    serde_json::json!({
                        "flowAttemptId": attempt,
                        "transportType": "http",
                        "mcpServerBaseUrl": base_url,
                    })
                ),
            ]
        );
    }

    fn flow_error_reason(events: &[(String, Value)]) -> Value {
        let (name, metadata) = events.last().unwrap();
        assert_eq!(name, "tengu_mcp_oauth_flow_error", "{events:?}");
        assert_eq!(metadata["flowAttemptId"], events[0].1["flowAttemptId"]);
        metadata["reason"].clone()
    }

    /// CC `:1108-1117`: a redirect whose state is not the flow's gets the
    /// invalid-state page and fails the flow before any token request —
    /// `state_mismatch`.
    #[test]
    fn a_redirect_with_another_state_fails_the_flow() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_flow_authorization_server(&server);

        let run = run_flow(
            &flow_config(&server),
            McpOAuthFlowOptions::default(),
            |_| Some("code=code-1&state=forged".to_string()),
        );

        assert_eq!(
            run.result.unwrap_err().to_string(),
            "OAuth state mismatch - possible CSRF attack"
        );
        let page = run.page.unwrap();
        assert!(page.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{page}");
        assert!(
            page.ends_with(
                "<h1>Authentication Error</h1><p>Invalid state parameter. Please try again.</p><p>You can close this window.</p>"
            ),
            "{page}"
        );
        assert!(!flow_routes(&server).contains(&MCP_TOKEN_ROUTE.to_string()));
        let events = mcp_flow_events();
        assert_eq!(flow_error_reason(&events), "state_mismatch");
        assert_eq!(events[1].1.get("error_code"), None);
    }

    /// CC `:1101-1117` reads `parsedUrl.query.state`, an array when the key
    /// is repeated, so the flow's own state given twice is not the flow's.
    #[test]
    fn a_repeated_state_is_not_the_flows() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_flow_authorization_server(&server);

        let run = run_flow(
            &flow_config(&server),
            McpOAuthFlowOptions::default(),
            |url| {
                let state = form_encode(&query_param(url, "state").unwrap());
                Some(format!("code=code-1&state={state}&state={state}"))
            },
        );

        assert_eq!(
            run.result.unwrap_err().to_string(),
            "OAuth state mismatch - possible CSRF attack"
        );
        assert!(
            run.page
                .unwrap()
                .starts_with("HTTP/1.1 400 Bad Request\r\n")
        );
        assert_eq!(flow_error_reason(&mcp_flow_events()), "state_mismatch");
    }

    /// CC `:1119-1140`: an `error` redirect — no state asked of it — gets the
    /// error page with the values escaped, and fails the flow with the error,
    /// its description and its URI: `provider_denied`.
    #[test]
    fn an_error_redirect_fails_the_flow_with_the_providers_error() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_flow_authorization_server(&server);

        let run = run_flow(
            &flow_config(&server),
            McpOAuthFlowOptions::default(),
            |_| {
                Some(format!(
                    "error=access_denied&error_description={}&error_uri={}",
                    form_encode("<b>no</b>"),
                    form_encode("https://docs.example/err")
                ))
            },
        );

        assert_eq!(
            run.result.unwrap_err().to_string(),
            "OAuth error: access_denied - <b>no</b> (See: https://docs.example/err)"
        );
        let page = run.page.unwrap();
        assert!(page.starts_with("HTTP/1.1 200 OK\r\n"), "{page}");
        assert!(
            page.ends_with(
                "<h1>Authentication Error</h1><p>access_denied: &lt;b&gt;no&lt;/b&gt;</p><p>You can close this window.</p>"
            ),
            "{page}"
        );
        assert!(!flow_routes(&server).contains(&MCP_TOKEN_ROUTE.to_string()));
        assert_eq!(flow_error_reason(&mcp_flow_events()), "provider_denied");
    }

    /// DEVIATION(SECURITY) (PORTING Honest seams): a redirect whose `iss` is
    /// not the issuer of the metadata the flow fetched is refused before the
    /// code is exchanged; the code was obtained, so `token_exchange_failed`.
    #[test]
    fn a_redirect_from_another_issuer_is_refused_before_the_exchange() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_flow_authorization_server(&server);

        let run = run_flow(
            &flow_config(&server),
            McpOAuthFlowOptions::default(),
            |url| {
                Some(format!(
                    "code=code-1&state={}&iss={}",
                    form_encode(&query_param(url, "state").unwrap()),
                    form_encode("https://evil.example")
                ))
            },
        );

        assert_eq!(
            run.result.unwrap_err().to_string(),
            format!(
                "Authorization server issuer mismatch: expected {}, received https://evil.example",
                server.base_url()
            )
        );
        assert!(run.page.unwrap().starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(!flow_routes(&server).contains(&MCP_TOKEN_ROUTE.to_string()));
        assert_eq!(
            flow_error_reason(&mcp_flow_events()),
            "token_exchange_failed"
        );
    }

    /// CC `:899-939`: the step-up scope and the resource metadata URL a
    /// transport's provider cached are read before the entry is cleared, and
    /// the flow asks for that scope, discovering at that URL.
    #[test]
    fn the_flow_asks_for_the_cached_step_up_scope_at_the_cached_metadata() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_flow_authorization_server(&server);
        server.respond(
            "GET /.well-known/oauth-protected-resource/custom",
            200,
            flow_resource_metadata(&server).to_string(),
        );
        let config = flow_config(&server);
        let key = flow_server_key(&config);
        let base = server.base_url();
        write_flow_store(
            &server,
            serde_json::json!({"mcpOAuth": {key.clone(): {
                "accessToken": "",
                "expiresAt": 0,
                "stepUpScope": "mcp:admin",
                "discoveryState": {
                    "authorizationServerUrl": base,
                    "resourceMetadataUrl": format!("{base}/.well-known/oauth-protected-resource/custom"),
                },
            }}}),
        );

        let run = run_flow(
            &config,
            McpOAuthFlowOptions::default(),
            redirect_with_code("code-1"),
        );

        run.result.unwrap();
        assert_eq!(
            query_param(run.authorization_url.as_ref().unwrap(), "scope").as_deref(),
            Some("mcp:admin")
        );
        let routes = flow_routes(&server);
        assert_eq!(
            routes[0],
            "GET /.well-known/oauth-protected-resource/custom"
        );
        assert!(
            !routes.contains(&"GET /.well-known/oauth-protected-resource/mcp".to_string()),
            "{routes:?}"
        );
        let entry = stored_mcp_entry(&server, &key);
        assert_eq!(entry["accessToken"], "mcp-new");
        assert_eq!(entry.get("stepUpScope"), None);
    }

    /// DEVIATION(SECURITY) (PORTING Honest seams): a cached resource metadata
    /// URL on another origin than the server's is logged and ignored —
    /// discovery starts from the server's own well-known URL — while the
    /// cached scope is still asked for.
    #[test]
    fn a_cached_metadata_url_on_another_origin_is_ignored() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let debug = capture_mcp_debug();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_flow_authorization_server(&server);
        server.respond(
            "GET /.well-known/oauth-protected-resource/custom",
            200,
            flow_resource_metadata(&server).to_string(),
        );
        let config = flow_config(&server);
        let key = flow_server_key(&config);
        // The stand-in again, by another host name.
        let elsewhere = format!(
            "{}/.well-known/oauth-protected-resource/custom",
            server.base_url().replace("127.0.0.1", "localhost")
        );
        write_flow_store(
            &server,
            serde_json::json!({"mcpOAuth": {key: {
                "accessToken": "",
                "expiresAt": 0,
                "stepUpScope": "mcp:admin",
                "discoveryState": {"resourceMetadataUrl": elsewhere},
            }}}),
        );

        let run = run_flow(
            &config,
            McpOAuthFlowOptions::default(),
            redirect_with_code("code-1"),
        );

        run.result.unwrap();
        assert_eq!(
            query_param(run.authorization_url.as_ref().unwrap(), "scope").as_deref(),
            Some("mcp:admin")
        );
        let routes = flow_routes(&server);
        assert_eq!(routes[0], "GET /.well-known/oauth-protected-resource/mcp");
        assert!(
            !routes.contains(&"GET /.well-known/oauth-protected-resource/custom".to_string()),
            "{routes:?}"
        );
        assert!(
            debug.lock().unwrap().contains(&format!(
                "Ignoring cached resourceMetadataUrl on another origin: {elsewhere}"
            )),
            "{:#?}",
            debug.lock().unwrap()
        );
    }

    /// CC `:1042-1052`: aborting once the flow is under way — here as the
    /// first `auth()` hands over the authorization URL — settles it as an
    /// `AuthenticationCancelledError` (`cancelled`), with no token request.
    #[test]
    fn aborting_the_wait_cancels_the_flow() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_flow_authorization_server(&server);
        let handle = McpOAuthAbortHandle::new();
        let aborter = handle.clone();

        let run = run_flow(
            &flow_config(&server),
            McpOAuthFlowOptions {
                abort_signal: Some(handle.signal()),
                ..Default::default()
            },
            move |_| {
                aborter.abort();
                None
            },
        );

        let error = run.result.unwrap_err();
        assert!(is_authentication_cancelled_error(&error), "{error}");
        assert!(!flow_routes(&server).contains(&MCP_TOKEN_ROUTE.to_string()));
        assert_eq!(flow_error_reason(&mcp_flow_events()), "cancelled");
    }

    /// CC `:1053-1094`: with `onWaitingForCallback`, a pasted callback URL
    /// carrying the flow's state completes the flow as the redirect would.
    #[test]
    fn a_pasted_callback_url_completes_the_flow() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let debug = capture_mcp_debug();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_flow_authorization_server(&server);
        let config = flow_config(&server);
        let submit = std::sync::Arc::new(std::sync::Mutex::new(None::<McpManualCallbackSubmit>));
        let on_waiting_for_callback: McpWaitingForCallbackCallback = {
            let submit = std::sync::Arc::clone(&submit);
            std::sync::Arc::new(move |submitter| *submit.lock().unwrap() = Some(submitter))
        };

        let run = run_flow(
            &config,
            McpOAuthFlowOptions {
                on_waiting_for_callback: Some(on_waiting_for_callback),
                ..Default::default()
            },
            move |url| {
                submit.lock().unwrap().take().unwrap().submit(format!(
                    "http://localhost:1/callback?code=pasted&state={}",
                    form_encode(&query_param(url, "state").unwrap())
                ));
                None
            },
        );

        run.result.unwrap();
        assert!(run.page.is_none());
        let requests = server.requests();
        assert_eq!(token_form(requests.last().unwrap())["code"], "pasted");
        assert!(
            debug
                .lock()
                .unwrap()
                .contains(&"Received auth code via manual callback URL".to_string())
        );
    }

    /// CC `:1296-1320` and the SDK's `auth()` (`client/auth.js:142-159`): an
    /// exchange refused as `invalid_client` is retried once after the
    /// credentials are invalidated, and the second refusal is the flow's —
    /// `token_exchange_failed` with the OAuth error code.
    #[test]
    fn a_refused_exchange_reports_the_oauth_error_code() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_flow_authorization_server(&server);
        server.respond(
            MCP_TOKEN_ROUTE,
            401,
            r#"{"error":"invalid_client","error_description":"Client not found"}"#,
        );
        let config = crate::services::mcp::types::ScopedMcpServerConfig {
            oauth: Some(serde_json::json!({"clientId": "configured-client"})),
            ..flow_config(&server)
        };

        let run = run_flow(
            &config,
            McpOAuthFlowOptions::default(),
            redirect_with_code("code-1"),
        );

        assert_eq!(run.result.unwrap_err().to_string(), "Client not found");
        let routes = flow_routes(&server);
        assert!(
            !routes.contains(&"POST /register".to_string()),
            "{routes:?}"
        );
        assert_eq!(
            routes
                .iter()
                .filter(|route| *route == MCP_TOKEN_ROUTE)
                .count(),
            2
        );
        let events = mcp_flow_events();
        assert_eq!(flow_error_reason(&events), "token_exchange_failed");
        assert_eq!(events[1].1["error_code"], "invalid_client");
        assert_eq!(events[1].1.get("http_status"), None);
    }

    /// The flow's last write of the store, the stored client dropped after a
    /// "Client not found" refusal, is a store section from its read
    /// (PORTING.md A7). The held section is the flow's last, so a section
    /// added before it fails here rather than moving the check off it. Only
    /// a configured client gets there (the SDK's retry with no client
    /// fails before the exchange), and none is stored, so the write leaves
    /// the entry as it was: `held` is what shows it read after the other.
    #[test]
    fn a_not_found_clients_removal_waits_for_another_write_of_the_store() {
        const LAST_SECTION: usize = 6;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_flow_authorization_server(&server);
        server.respond(
            MCP_TOKEN_ROUTE,
            401,
            r#"{"error":"invalid_client","error_description":"Client not found"}"#,
        );
        let config = crate::services::mcp::types::ScopedMcpServerConfig {
            oauth: Some(serde_json::json!({"clientId": "configured-client"})),
            ..flow_config(&server)
        };
        let key = flow_server_key(&config);
        write_flow_store(&server, serde_json::json!({}));

        let held =
            crate::utils::secure_storage::write_while_store_section_held(LAST_SECTION, move || {
                let run = run_flow(
                    &config,
                    McpOAuthFlowOptions::default(),
                    redirect_with_code("code-1"),
                );
                assert_eq!(run.result.unwrap_err().to_string(), "Client not found");
            });
        assert_eq!(held.sections, LAST_SECTION);
        let stored = held.store.unwrap();
        assert_eq!(stored["held"], true);
        assert_eq!(stored["mcpOAuth"][&key]["serverName"], "docs");
    }

    /// CC `:1296-1305`: a refusal whose body is no OAuth error is the SDK's
    /// `ServerError` naming the status, which the error event reports.
    #[test]
    fn an_unparseable_exchange_failure_reports_the_http_status() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_flow_authorization_server(&server);
        server.respond(MCP_TOKEN_ROUTE, 502, "<html>bad gateway</html>");

        let run = run_flow(
            &flow_config(&server),
            McpOAuthFlowOptions::default(),
            redirect_with_code("code-1"),
        );

        assert!(
            run.result
                .unwrap_err()
                .to_string()
                .starts_with("HTTP 502: ")
        );
        let events = mcp_flow_events();
        assert_eq!(flow_error_reason(&events), "token_exchange_failed");
        assert_eq!(events[1].1["error_code"], "server_error");
        assert_eq!(events[1].1["http_status"], "502");
    }

    /// The gate closed: the flow's first outlet is the deletion of the
    /// server's stored entry, which refuses before any event, listener or
    /// request, and the store keeps its bytes.
    #[test]
    fn a_closed_gate_refuses_the_flow_at_its_first_outlet() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        with_temp_config_home(|home| {
            let config = test_http_config();
            let key = flow_server_key(&config);
            let store = home.join(get_storage_file_name());
            std::fs::write(
                &store,
                serde_json::json!({"mcpOAuth": {key: {"accessToken": "kept", "expiresAt": 0}}})
                    .to_string(),
            )
            .unwrap();
            let before = std::fs::read(&store).unwrap();

            let error = block_on(perform_mcp_oauth_flow(
                "docs",
                &config,
                McpOAuthFlowOptions::default(),
            ))
            .expect_err("the closed gate refuses the flow");

            assert!(
                error
                    .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>(
                    )
                    .is_some(),
                "{error}"
            );
            assert_eq!(std::fs::read(&store).unwrap(), before);
            assert!(mcp_flow_events().is_empty());
        });
    }

    /// CC `:1099`, Node's server: a connection that has sent only part of its
    /// request head is waited on — not read as a request — and holds up no
    /// other, so the redirect behind it completes the flow.
    #[test]
    fn a_connection_with_half_a_request_holds_up_no_other() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_flow_authorization_server(&server);
        let stalled = std::sync::Arc::new(std::sync::Mutex::new(None::<std::net::TcpStream>));
        let held = std::sync::Arc::clone(&stalled);

        let run = run_flow(&flow_config(&server), McpOAuthFlowOptions::default(), {
            let redirect = redirect_with_code("code-1");
            move |url| {
                let port = url::Url::parse(&query_param(url, "redirect_uri").unwrap())
                    .unwrap()
                    .port()
                    .unwrap();
                // Accepted first: the backlog is served in order.
                let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                std::io::Write::write_all(&mut stream, b"GET /callback?code=early").unwrap();
                *held.lock().unwrap() = Some(stream);
                redirect(url)
            }
        });

        run.result.unwrap();
        assert!(run.page.unwrap().starts_with("HTTP/1.1 200 OK\r\n"));
        let requests = server.requests();
        assert_eq!(token_form(requests.last().unwrap())["code"], "code-1");
        drop(stalled);
    }

    /// The SDK's `auth()` parses the server URL (`new URL(serverUrl)`), so a
    /// server URL that does not parse fails the first `auth()` once the flow
    /// has started: `SDK auth failed: Invalid URL`, `sdk_auth_failed`.
    #[test]
    fn an_unparseable_server_url_fails_the_first_auth() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _server = crate::utils::test_env::FakeOAuthServer::start();
        let config = crate::services::mcp::types::ScopedMcpServerConfig {
            url: Some("not a url".to_string()),
            oauth: None,
            ..test_http_config()
        };

        let run = run_flow(&config, McpOAuthFlowOptions::default(), |_| None);

        assert_eq!(
            run.result.unwrap_err().to_string(),
            "SDK auth failed: Invalid URL"
        );
        let events = mcp_flow_events();
        assert_eq!(events[0].0, "tengu_mcp_oauth_flow_start");
        assert_eq!(events[0].1.get("mcpServerBaseUrl"), None);
        assert_eq!(flow_error_reason(&events), "sdk_auth_failed");
    }

    /// The gate closed and nothing stored: the flow starts — the start event
    /// — and its first outlet, the callback port probe, refuses; the refusal
    /// is returned as it is, after the error event (`unknown`).
    #[test]
    fn a_closed_gate_refuses_the_callback_port_probe() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        with_temp_config_home(|_| {
            let error = block_on(perform_mcp_oauth_flow(
                "docs",
                &test_http_config(),
                McpOAuthFlowOptions::default(),
            ))
            .expect_err("the closed gate refuses the flow");

            assert!(
                error
                    .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>(
                    )
                    .is_some(),
                "{error}"
            );
            let events = mcp_flow_events();
            assert_eq!(events[0].0, "tengu_mcp_oauth_flow_start");
            assert_eq!(flow_error_reason(&events), "unknown");
        });
    }

    /// CC `:921-930`: a cached resource metadata URL that does not parse
    /// (`new URL`) is logged and left out, and discovery starts from the
    /// server's own well-known URL.
    #[test]
    fn an_unparseable_cached_metadata_url_is_logged_and_left_out() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let debug = capture_mcp_debug();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_flow_authorization_server(&server);
        let config = flow_config(&server);
        write_flow_store(
            &server,
            serde_json::json!({"mcpOAuth": {flow_server_key(&config): {
                "accessToken": "",
                "expiresAt": 0,
                "discoveryState": {"resourceMetadataUrl": "not a url"},
            }}}),
        );

        let run = run_flow(
            &config,
            McpOAuthFlowOptions::default(),
            redirect_with_code("code-1"),
        );

        run.result.unwrap();
        assert_eq!(
            flow_routes(&server)[0],
            "GET /.well-known/oauth-protected-resource/mcp"
        );
        assert!(
            debug
                .lock()
                .unwrap()
                .contains(&"Invalid cached resourceMetadataUrl: not a url".to_string()),
            "{:#?}",
            debug.lock().unwrap()
        );
    }

    /// CC `:1153-1169`: a configured callback port another process holds
    /// fails the flow with the hint to find that process —
    /// `port_unavailable` — before the first `auth()`.
    #[test]
    fn a_callback_port_in_use_fails_the_flow_with_the_hint() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_flow_authorization_server(&server);
        let holder = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = holder.local_addr().unwrap().port();
        let config = crate::services::mcp::types::ScopedMcpServerConfig {
            oauth: Some(serde_json::json!({ "callbackPort": port })),
            ..flow_config(&server)
        };

        let run = run_flow(&config, McpOAuthFlowOptions::default(), |_| None);

        let find_command = if cfg!(windows) {
            format!("netstat -ano | findstr :{port}")
        } else {
            format!("lsof -ti:{port} -sTCP:LISTEN")
        };
        assert_eq!(
            run.result.unwrap_err().to_string(),
            format!(
                "OAuth callback port {port} is already in use — another process may be holding it. Run `{find_command}` to find it."
            )
        );
        assert!(run.authorization_url.is_none());
        assert!(
            !flow_routes(&server).contains(&"POST /register".to_string()),
            "{:?}",
            flow_routes(&server)
        );
        assert_eq!(flow_error_reason(&mcp_flow_events()), "port_unavailable");
    }

    /// CC `:1190-1196`: a first `auth()` that fails — here the registration
    /// is refused — is wrapped as `SDK auth failed: …`, which is no longer an
    /// `OAuthError`: `sdk_auth_failed`, with no `error_code`.
    #[test]
    fn a_failed_first_auth_is_wrapped_as_sdk_auth_failed() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_flow_authorization_server(&server);
        server.respond(
            "POST /register",
            400,
            r#"{"error":"invalid_client_metadata","error_description":"bad redirect"}"#,
        );

        let run = run_flow(
            &flow_config(&server),
            McpOAuthFlowOptions::default(),
            |_| None,
        );

        assert_eq!(
            run.result.unwrap_err().to_string(),
            "SDK auth failed: bad redirect"
        );
        let events = mcp_flow_events();
        assert_eq!(flow_error_reason(&events), "sdk_auth_failed");
        assert_eq!(events[1].1.get("error_code"), None);
    }

    /// CC `:1203-1211`: the wait for the redirect is given five minutes —
    /// on a paused clock, which runs ahead whenever the flow is idle — and
    /// then fails the flow as `Authentication timeout`: `timeout`.
    #[test]
    fn the_wait_for_the_redirect_times_out_after_five_minutes() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_flow_authorization_server(&server);
        let config = flow_config(&server);

        let (result, waited) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(async {
                let started = tokio::time::Instant::now();
                let result = perform_mcp_oauth_flow(
                    "docs",
                    &config,
                    McpOAuthFlowOptions {
                        skip_browser_open: true,
                        ..Default::default()
                    },
                )
                .await;
                (result, started.elapsed())
            });

        assert_eq!(result.unwrap_err().to_string(), "Authentication timeout");
        assert!(
            waited >= std::time::Duration::from_secs(5 * 60),
            "{waited:?}"
        );
        assert_eq!(flow_error_reason(&mcp_flow_events()), "timeout");
    }

    /// DEVIATION(SECURITY) (PORTING Honest seams): rmcp's RFC 9207 rules for
    /// the redirect's `iss`.
    #[test]
    fn the_redirects_issuer_is_checked_as_rmcp_checks_it() {
        use crate::utils::mcp_sdk::shared::auth::AuthorizationServerMetadata;
        let metadata = |extra: Value| {
            let mut value = serde_json::json!({
                "issuer": "https://as.example",
                "authorization_endpoint": "https://as.example/authorize",
                "token_endpoint": "https://as.example/token",
                "response_types_supported": ["code"],
            });
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            AuthorizationServerMetadata::parse_oauth(&value).unwrap()
        };
        let check = |metadata: Option<&AuthorizationServerMetadata>, issuer: Option<&str>| {
            runtime::check_authorization_response_issuer(metadata, issuer)
                .map_err(|error| error.to_string())
        };
        let optional = metadata(serde_json::json!({}));
        let required =
            metadata(serde_json::json!({"authorization_response_iss_parameter_supported": true}));

        assert_eq!(check(None, None), Ok(()));
        assert_eq!(check(Some(&optional), None), Ok(()));
        assert_eq!(check(Some(&optional), Some("https://as.example")), Ok(()));
        assert_eq!(check(Some(&required), Some("https://as.example")), Ok(()));
        assert_eq!(
            check(None, Some("https://as.example")),
            Err("Authorization callback issuer cannot be validated because expected issuer was not recorded".to_string())
        );
        assert_eq!(
            check(Some(&required), None),
            Err("Authorization server response missing required issuer: expected https://as.example".to_string())
        );
        assert_eq!(
            check(Some(&optional), Some("https://as.example/")),
            Err("Authorization server issuer mismatch: expected https://as.example, received https://as.example/".to_string())
        );
    }

    /// The same-origin rule for a cached resource metadata URL: the URL
    /// standard's origin — scheme, host, port with its default.
    #[test]
    fn a_cached_metadata_url_is_same_origin_by_scheme_host_and_port() {
        let same = |candidate: &str| {
            runtime::is_same_origin(
                "https://mcp.example.com/mcp",
                &url::Url::parse(candidate).unwrap(),
            )
        };
        assert!(same(
            "https://mcp.example.com/.well-known/oauth-protected-resource"
        ));
        assert!(same("HTTPS://MCP.Example.com:443/other"));
        assert!(!same(
            "http://mcp.example.com/.well-known/oauth-protected-resource"
        ));
        assert!(!same(
            "https://mcp.example.com:8443/.well-known/oauth-protected-resource"
        ));
        assert!(!same(
            "https://evil.example/.well-known/oauth-protected-resource"
        ));
        assert!(!same("file:///etc/passwd"));
    }

    /// The stand-in's RFC 8414 metadata with a revocation endpoint at
    /// `/revoke`, which answers 200, and `extra` merged in.
    fn serve_revocation(server: &crate::utils::test_env::FakeOAuthServer, extra: Value) {
        serve_revocation_at(server, "GET /.well-known/oauth-authorization-server", extra);
    }

    /// [`serve_revocation`] with the metadata at `route` alone.
    fn serve_revocation_at(
        server: &crate::utils::test_env::FakeOAuthServer,
        route: &str,
        extra: Value,
    ) {
        let base = server.base_url();
        let mut metadata = serde_json::json!({
            "issuer": base,
            "authorization_endpoint": format!("{base}/authorize"),
            "token_endpoint": format!("{base}/token"),
            "response_types_supported": ["code"],
            "revocation_endpoint": format!("{base}/revoke"),
        });
        metadata
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        server.respond(route, 200, metadata.to_string());
        server.respond("POST /revoke", 200, "");
    }

    fn revocation_requests(
        server: &crate::utils::test_env::FakeOAuthServer,
    ) -> Vec<crate::utils::test_env::FakeOAuthRequest> {
        server
            .requests()
            .into_iter()
            .filter(|request| request.path == "/revoke")
            .collect()
    }

    fn stored_flow_store(server: &crate::utils::test_env::FakeOAuthServer) -> Value {
        serde_json::from_str(
            &std::fs::read_to_string(server.config_home().join(get_storage_file_name())).unwrap(),
        )
        .unwrap()
    }

    /// CC `:467-618` and `:381-459`, the gate open: the tokens are revoked at
    /// the revocation endpoint of the authorization server the discovery
    /// state names — the refresh token first, then the access token — with
    /// HTTP Basic of the URI-encoded client pair and the token in a
    /// `URLSearchParams` body; the entry is then cleared and the rest of the
    /// store kept. An empty revocation list is used as it is (`??`), so the
    /// token endpoint's `client_secret_post` does not count.
    #[test]
    fn stored_tokens_are_revoked_with_basic_client_auth_then_cleared() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let debug = capture_mcp_debug();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        // Only at the authorization server's own path-aware URL, so the
        // server's URL would not find it.
        serve_revocation_at(
            &server,
            "GET /.well-known/oauth-authorization-server/as",
            serde_json::json!({
                "revocation_endpoint_auth_methods_supported": [],
                "token_endpoint_auth_methods_supported": ["client_secret_post"],
            }),
        );
        let config = flow_config(&server);
        let key = flow_server_key(&config);
        let base = server.base_url();
        write_flow_store(
            &server,
            serde_json::json!({
                "mcpOAuth": {key.clone(): {
                    "accessToken": "at-1",
                    "refreshToken": "rt~1*",
                    "expiresAt": now_ms() + 3_600_000,
                    "clientId": "client id",
                    "clientSecret": "s3cr:t/~*",
                    "discoveryState": {"authorizationServerUrl": format!("{base}/as")},
                }},
                "other": "kept",
            }),
        );

        block_on(revoke_server_tokens("docs", &config, false)).unwrap();

        assert!(
            flow_routes(&server)
                .contains(&"GET /.well-known/oauth-authorization-server/as".to_string()),
            "{:?}",
            flow_routes(&server)
        );
        use base64::Engine as _;
        let basic = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode("client%20id:s3cr%3At%2F~*")
        );
        let revocations = revocation_requests(&server);
        assert_eq!(
            revocations
                .iter()
                .map(|request| (
                    request.header("authorization"),
                    request.header("content-type"),
                    request.body.as_str()
                ))
                .collect::<Vec<_>>(),
            [
                (
                    Some(basic.as_str()),
                    Some("application/x-www-form-urlencoded"),
                    "token=rt%7E1*&token_type_hint=refresh_token"
                ),
                (
                    Some(basic.as_str()),
                    Some("application/x-www-form-urlencoded"),
                    "token=at-1&token_type_hint=access_token"
                ),
            ]
        );
        let store = stored_flow_store(&server);
        assert_eq!(store["mcpOAuth"].get(&key), None);
        assert_eq!(store["other"], "kept");
        let debug = debug.lock().unwrap().clone();
        for line in [
            format!("Revoking tokens via {base}/revoke (client_secret_basic)"),
            "Successfully revoked refresh_token".to_string(),
            "Successfully revoked access_token".to_string(),
            "Cleared stored tokens".to_string(),
        ] {
            assert!(debug.contains(&line), "{line} in {debug:#?}");
        }
    }

    /// CC `:411-458`: with only `client_secret_post` advertised for the
    /// revocation endpoint, the client goes in the body; a 401 is retried
    /// once with the access token as Bearer and no client in the body.
    #[test]
    fn a_refused_revocation_is_retried_with_bearer_auth() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let debug = capture_mcp_debug();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_revocation(
            &server,
            serde_json::json!({
                "revocation_endpoint_auth_methods_supported": ["client_secret_post"],
                "token_endpoint_auth_methods_supported": ["client_secret_basic"],
            }),
        );
        server.respond_with("POST /revoke", |request| {
            crate::utils::test_env::FakeOAuthReply {
                status: if request.header("authorization").is_some() {
                    200
                } else {
                    401
                },
                headers: Vec::new(),
                body: String::new(),
            }
        });
        let config = flow_config(&server);
        let base = server.base_url();
        write_flow_store(
            &server,
            serde_json::json!({"mcpOAuth": {flow_server_key(&config): {
                "accessToken": "at-1",
                "refreshToken": "rt-1",
                "expiresAt": 0,
                "clientId": "cid",
                "clientSecret": "sec",
                "discoveryState": {"authorizationServerUrl": base},
            }}}),
        );

        block_on(revoke_server_tokens("docs", &config, false)).unwrap();

        assert_eq!(
            revocation_requests(&server)
                .iter()
                .map(|request| (request.header("authorization"), request.body.as_str()))
                .collect::<Vec<_>>(),
            [
                (
                    None,
                    "token=rt-1&token_type_hint=refresh_token&client_id=cid&client_secret=sec"
                ),
                (
                    Some("Bearer at-1"),
                    "token=rt-1&token_type_hint=refresh_token"
                ),
                (
                    None,
                    "token=at-1&token_type_hint=access_token&client_id=cid&client_secret=sec"
                ),
                (
                    Some("Bearer at-1"),
                    "token=at-1&token_type_hint=access_token"
                ),
            ]
        );
        let debug = debug.lock().unwrap().clone();
        for line in [
            format!("Revoking tokens via {base}/revoke (client_secret_post)"),
            "Got 401, retrying refresh_token revocation with Bearer auth".to_string(),
            "Successfully revoked refresh_token with Bearer auth".to_string(),
            "Successfully revoked access_token with Bearer auth".to_string(),
        ] {
            assert!(debug.contains(&line), "{line} in {debug:#?}");
        }
    }

    /// CC `:421-458`, `:524-565`: a refused revocation — axios's
    /// `Request failed with status code N` — is logged and the next token
    /// still tried; with no client stored, only the token is sent. The
    /// entry is cleared either way.
    #[test]
    fn a_failed_revocation_is_logged_and_the_entry_still_cleared() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let debug = capture_mcp_debug();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_revocation(&server, serde_json::json!({}));
        server.respond("POST /revoke", 400, r#"{"error":"invalid_request"}"#);
        let config = flow_config(&server);
        let key = flow_server_key(&config);
        write_flow_store(
            &server,
            serde_json::json!({"mcpOAuth": {key.clone(): {
                "accessToken": "at-1",
                "refreshToken": "rt-1",
                "expiresAt": 0,
                "discoveryState": {"authorizationServerUrl": server.base_url()},
            }}}),
        );

        block_on(revoke_server_tokens("docs", &config, false)).unwrap();

        assert_eq!(
            revocation_requests(&server)
                .iter()
                .map(|request| request.body.as_str())
                .collect::<Vec<_>>(),
            [
                "token=rt-1&token_type_hint=refresh_token",
                "token=at-1&token_type_hint=access_token"
            ]
        );
        assert_eq!(stored_flow_store(&server)["mcpOAuth"].get(&key), None);
        let debug = debug.lock().unwrap().clone();
        for line in [
            "No client_id available for refresh_token revocation - server may reject",
            "Failed to revoke refresh token: Request failed with status code 400",
            "Failed to revoke access token: Request failed with status code 400",
        ] {
            assert!(debug.contains(&line.to_string()), "{line} in {debug:#?}");
        }
    }

    /// CC `:583-617`: re-authenticating keeps the step-up scope and the two
    /// discovery URLs — the bulky legacy metadata stripped — in an entry
    /// with no tokens; with no tokens stored, nothing is sent.
    #[test]
    fn revoking_for_reauthentication_preserves_the_step_up_state() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let debug = capture_mcp_debug();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let config = flow_config(&server);
        let key = flow_server_key(&config);
        let base = server.base_url();
        write_flow_store(
            &server,
            serde_json::json!({"mcpOAuth": {key.clone(): {
                "serverName": "docs",
                "accessToken": "",
                "expiresAt": 0,
                "clientId": "dcr-client",
                "stepUpScope": "mcp:admin",
                "discoveryState": {
                    "authorizationServerUrl": base,
                    "resourceMetadataUrl": format!("{base}/.well-known/oauth-protected-resource/mcp"),
                    "authorizationServerMetadata": {"large": "legacy blob"},
                },
            }}}),
        );

        block_on(revoke_server_tokens("docs", &config, true)).unwrap();

        assert!(server.requests().is_empty(), "{:#?}", server.requests());
        // Compared as text: the keys come in the spread's order.
        assert_eq!(
            stored_flow_store(&server)["mcpOAuth"][&key].to_string(),
            serde_json::json!({
                "serverName": "docs",
                "serverUrl": format!("{base}/mcp"),
                "accessToken": "",
                "expiresAt": 0,
                "stepUpScope": "mcp:admin",
                "discoveryState": {
                    "authorizationServerUrl": base,
                    "resourceMetadataUrl": format!("{base}/.well-known/oauth-protected-resource/mcp"),
                },
            })
            .to_string()
        );
        let debug = debug.lock().unwrap().clone();
        for line in [
            "No tokens to revoke",
            "Preserved step-up auth state across revocation",
        ] {
            assert!(debug.contains(&line.to_string()), "{line} in {debug:#?}");
        }
    }

    /// CC `:583-617` tests the discovery state for truth: an empty object is
    /// one, so it is written back (as `{}`) even with no step-up scope.
    #[test]
    fn an_empty_discovery_state_is_still_preserved() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let config = flow_config(&server);
        let key = flow_server_key(&config);
        write_flow_store(
            &server,
            serde_json::json!({"mcpOAuth": {key.clone(): {
                "accessToken": "",
                "expiresAt": 0,
                "discoveryState": {},
            }}}),
        );

        block_on(revoke_server_tokens("docs", &config, true)).unwrap();

        assert_eq!(
            stored_flow_store(&server)["mcpOAuth"][&key]["discoveryState"],
            serde_json::json!({})
        );
    }

    /// CC `:472-474`: with no MCP OAuth stored at all, nothing is done — not
    /// even the "No tokens to revoke" line.
    #[test]
    fn revoking_with_no_mcp_oauth_stored_does_nothing() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let debug = capture_mcp_debug();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        write_flow_store(&server, serde_json::json!({"other": "kept"}));
        let before = std::fs::read(server.config_home().join(get_storage_file_name())).unwrap();

        block_on(revoke_server_tokens("docs", &flow_config(&server), true)).unwrap();

        assert_eq!(
            std::fs::read(server.config_home().join(get_storage_file_name())).unwrap(),
            before
        );
        assert!(
            debug.lock().unwrap().is_empty(),
            "{:#?}",
            debug.lock().unwrap()
        );
    }

    /// The gate closed with tokens stored: the metadata discovery — the
    /// revocation's first outlet — refuses, the refusal is returned instead
    /// of being logged as a failed revocation, and the store keeps its bytes.
    #[test]
    fn a_closed_gate_refuses_the_revocation_discovery() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let debug = capture_mcp_debug();
        with_temp_config_home(|home| {
            let config = test_http_config();
            let store = home.join(get_storage_file_name());
            std::fs::write(
                &store,
                serde_json::json!({"mcpOAuth": {flow_server_key(&config): {
                    "accessToken": "at-1",
                    "refreshToken": "rt-1",
                    "expiresAt": 0,
                    "discoveryState": {"authorizationServerUrl": "http://127.0.0.1:9"},
                }}})
                .to_string(),
            )
            .unwrap();
            let before = std::fs::read(&store).unwrap();

            let error = block_on(revoke_server_tokens("docs", &config, false))
                .expect_err("the closed gate refuses the revocation");

            assert!(
                error
                    .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>(
                    )
                    .is_some(),
                "{error}"
            );
            assert_eq!(std::fs::read(&store).unwrap(), before);
        });
        // Neither logged as a failed revocation nor past the revocation to
        // "No tokens to revoke": nothing at all.
        assert!(
            debug.lock().unwrap().is_empty(),
            "{:#?}",
            debug.lock().unwrap()
        );
    }

    /// CC `:567-570`: an error inside the best-effort `try` — here the
    /// configured metadata URL is not HTTPS, which `fetchAuthServerMetadata`
    /// refuses before discovery — is logged, nothing is sent, and the entry
    /// is still cleared.
    #[test]
    fn a_failed_revocation_attempt_is_logged_and_the_entry_still_cleared() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let debug = capture_mcp_debug();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let base = server.base_url();
        let config = crate::services::mcp::types::ScopedMcpServerConfig {
            oauth: Some(serde_json::json!({ "authServerMetadataUrl": format!("{base}/m") })),
            ..flow_config(&server)
        };
        let key = flow_server_key(&config);
        write_flow_store(
            &server,
            serde_json::json!({"mcpOAuth": {key.clone(): {"accessToken": "at-1", "expiresAt": 0}}}),
        );

        block_on(revoke_server_tokens("docs", &config, false)).unwrap();

        assert!(server.requests().is_empty(), "{:#?}", server.requests());
        assert_eq!(stored_flow_store(&server)["mcpOAuth"].get(&key), None);
        assert!(
            debug.lock().unwrap().contains(&format!(
                "Failed to revoke tokens: authServerMetadataUrl must use https:// (got: {base}/m)"
            )),
            "{:#?}",
            debug.lock().unwrap()
        );
    }

    /// CC `:492-500`: no metadata found, then metadata with no revocation
    /// endpoint — each logged, nothing revoked, the entry cleared.
    #[test]
    fn without_a_revocation_endpoint_nothing_is_revoked() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let debug = capture_mcp_debug();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        let config = flow_config(&server);
        let key = flow_server_key(&config);
        let base = server.base_url();
        let entry = serde_json::json!({"mcpOAuth": {key.clone(): {
            "accessToken": "at-1",
            "expiresAt": 0,
            "discoveryState": {"authorizationServerUrl": base},
        }}});

        write_flow_store(&server, entry.clone());
        block_on(revoke_server_tokens("docs", &config, false)).unwrap();
        assert!(
            debug
                .lock()
                .unwrap()
                .contains(&"No OAuth metadata found".to_string()),
            "{:#?}",
            debug.lock().unwrap()
        );
        assert_eq!(stored_flow_store(&server)["mcpOAuth"].get(&key), None);

        server.respond(
            "GET /.well-known/oauth-authorization-server",
            200,
            mcp_as_metadata(&base).to_string(),
        );
        write_flow_store(&server, entry);
        block_on(revoke_server_tokens("docs", &config, false)).unwrap();
        assert!(
            debug
                .lock()
                .unwrap()
                .contains(&"Server does not support token revocation".to_string()),
            "{:#?}",
            debug.lock().unwrap()
        );
        assert!(revocation_requests(&server).is_empty());
        assert_eq!(stored_flow_store(&server)["mcpOAuth"].get(&key), None);
    }

    /// CC `:421-422`: a client ID with no secret goes in the body alone.
    #[test]
    fn a_client_id_without_a_secret_goes_in_the_body() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_revocation(&server, serde_json::json!({}));
        let config = flow_config(&server);
        write_flow_store(
            &server,
            serde_json::json!({"mcpOAuth": {flow_server_key(&config): {
                "accessToken": "at-1",
                "expiresAt": 0,
                "clientId": "cid",
                "discoveryState": {"authorizationServerUrl": server.base_url()},
            }}}),
        );

        block_on(revoke_server_tokens("docs", &config, false)).unwrap();

        assert_eq!(
            revocation_requests(&server)
                .iter()
                .map(|request| (request.header("authorization"), request.body.as_str()))
                .collect::<Vec<_>>(),
            [(
                None,
                "token=at-1&token_type_hint=access_token&client_id=cid"
            )]
        );
    }

    /// CC `:435-458`: a 401 is retried with Bearer auth only when there is
    /// an access token, and a retry that is refused too is the token's
    /// failure.
    #[test]
    fn a_401_is_retried_only_with_an_access_token_and_a_refused_retry_fails() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let debug = capture_mcp_debug();
        let server = crate::utils::test_env::FakeOAuthServer::start();
        serve_revocation(&server, serde_json::json!({}));
        server.respond("POST /revoke", 401, "");
        let config = flow_config(&server);
        let key = flow_server_key(&config);
        let base = server.base_url();

        write_flow_store(
            &server,
            serde_json::json!({"mcpOAuth": {key.clone(): {
                "refreshToken": "rt-1",
                "expiresAt": 0,
                "discoveryState": {"authorizationServerUrl": base},
            }}}),
        );
        block_on(revoke_server_tokens("docs", &config, false)).unwrap();
        assert_eq!(revocation_requests(&server).len(), 1);
        assert!(
            debug.lock().unwrap().contains(
                &"Failed to revoke refresh token: Request failed with status code 401".to_string()
            ),
            "{:#?}",
            debug.lock().unwrap()
        );

        debug.lock().unwrap().clear();
        write_flow_store(
            &server,
            serde_json::json!({"mcpOAuth": {key: {
                "accessToken": "at-1",
                "expiresAt": 0,
                "discoveryState": {"authorizationServerUrl": base},
            }}}),
        );
        block_on(revoke_server_tokens("docs", &config, false)).unwrap();
        let revocations = revocation_requests(&server);
        assert_eq!(
            revocations[1..]
                .iter()
                .map(|request| request.header("authorization"))
                .collect::<Vec<_>>(),
            [None, Some("Bearer at-1")]
        );
        let debug = debug.lock().unwrap().clone();
        for line in [
            "Got 401, retrying access_token revocation with Bearer auth",
            "Failed to revoke access token: Request failed with status code 401",
        ] {
            assert!(debug.contains(&line.to_string()), "{line} in {debug:#?}");
        }
    }

    /// An XAA server against the TLS stand-in: the stand-in is the MCP
    /// server, its AS and the IdP (`xaa.rs`'s `serve_xaa`, with the IdP's
    /// OIDC discovery under `/idp`), `settings.xaaIdp` names it, and the
    /// store has the server's AS secret and, when asked, a cached id_token.
    struct XaaSetup {
        server: crate::utils::test_env::FakeOAuthServer,
        config: crate::services::mcp::types::ScopedMcpServerConfig,
        key: String,
        issuer: String,
        _enabled: EnvVarGuard,
    }

    impl XaaSetup {
        fn start(cached_id_token: bool) -> Self {
            let server = crate::utils::test_env::FakeOAuthServer::start_tls();
            let enabled = EnvVarGuard::set("CLAUDE_CODE_ENABLE_XAA", "1");
            let base = server.base_url();
            let issuer = format!("{base}/idp");
            std::fs::write(
                server.config_home().join("settings.json"),
                serde_json::json!({"xaaIdp": {"issuer": issuer, "clientId": "idp-client"}})
                    .to_string(),
            )
            .unwrap();
            crate::utils::settings::settings_cache::reset_settings_cache();
            let mut config = test_http_config();
            config.url = Some(format!("{base}/mcp"));
            config.oauth = Some(serde_json::json!({"clientId": "as client", "xaa": true}));
            let key = get_server_key("docs", "http", &format!("{base}/mcp"), &config.headers);
            let setup = Self {
                server,
                config,
                key,
                issuer,
                _enabled: enabled,
            };
            setup.serve();
            let mut store = serde_json::json!({
                "mcpOAuthClientConfig": {setup.key.clone(): {"clientSecret": "as-secret"}},
            });
            if cached_id_token {
                store["mcpXaaIdp"] = setup.cached_id_token();
            }
            write_flow_store(&setup.server, store);
            setup
        }

        /// Every party answering as it should.
        fn serve(&self) {
            crate::services::mcp::xaa::tests::serve_xaa(&self.server, serde_json::json!({}));
            self.server.respond(
                "GET /idp/.well-known/openid-configuration",
                200,
                serde_json::json!({
                    "issuer": self.issuer,
                    "authorization_endpoint": format!("{}/authorize", self.issuer),
                    "token_endpoint": format!("{}/token", self.issuer),
                    "jwks_uri": format!("{}/jwks", self.issuer),
                    "response_types_supported": ["code"],
                    "subject_types_supported": ["public"],
                    "id_token_signing_alg_values_supported": ["RS256"],
                })
                .to_string(),
            );
        }

        fn cached_id_token(&self) -> Value {
            serde_json::json!({
                crate::services::mcp::xaa_idp_login::issuer_key(&self.issuer): {
                    "idToken": "cached-id-token",
                    "expiresAt": now_ms() + 3_600_000,
                },
            })
        }

        fn store(&self) -> Value {
            stored_flow_store(&self.server)
        }

        fn edit_store(&self, edit: impl FnOnce(&mut Value)) {
            let mut store = self.store();
            edit(&mut store);
            write_flow_store(&self.server, store);
        }

        fn flow(&self, options: McpOAuthFlowOptions) -> anyhow::Result<()> {
            block_on(perform_mcp_oauth_flow("docs", &self.config, options))
        }

        fn id_token_cached(&self) -> bool {
            crate::services::mcp::xaa_idp_login::get_cached_idp_id_token(&self.issuer).is_some()
        }
    }

    /// The tokens an XAA login exchanged are written in one store section
    /// from the read (PORTING.md A7), the login's only one with an id_token
    /// cached: started while another write of the store is under way, the
    /// write waits for it and keeps it.
    #[test]
    fn an_xaa_logins_token_write_waits_for_another_write_of_the_store() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let setup = XaaSetup::start(true);
        let config = setup.config.clone();
        let held = crate::utils::secure_storage::write_while_store_section_held(1, move || {
            block_on(perform_mcp_oauth_flow(
                "docs",
                &config,
                McpOAuthFlowOptions::default(),
            ))
            .unwrap();
        });
        assert_eq!(held.sections, 1);
        let stored = held.store.unwrap();
        assert_eq!(stored["held"], true);
        assert_eq!(stored["mcpOAuth"][&setup.key]["accessToken"], "mcp-xaa");
    }

    /// CC `:647-845`, the gate open with an id_token cached: no IdP login,
    /// the IdP's discovery, the exchange, and the tokens written as the
    /// spread writes them — an earlier entry's keys where they were, its
    /// refresh token kept (the AS sends none), its discovery state replaced
    /// whole, its scope replaced or, when the AS sends none, gone with the
    /// other keys left in order — then `tengu_mcp_oauth_flow_success` with
    /// the cache hit, and CC's debug lines under the server's name.
    #[test]
    fn an_xaa_login_saves_the_exchanged_tokens_as_the_spread_writes_them() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let debug = capture_mcp_debug_by_server();
        let setup = XaaSetup::start(true);
        let base = setup.server.base_url();
        setup.edit_store(|store| {
            store["mcpOAuth"] = serde_json::json!({setup.key.clone(): {
                "refreshToken": "kept-refresh",
                "scope": "old",
                "accessToken": "old-at",
                "custom": 1,
                "discoveryState": {
                    "authorizationServerUrl": "https://old.example",
                    "resourceMetadataUrl": "https://old.example/prm",
                },
            }});
        });

        let before = now_ms();
        setup.flow(McpOAuthFlowOptions::default()).unwrap();

        assert_eq!(
            flow_routes(&setup.server),
            [
                "GET /idp/.well-known/openid-configuration",
                "GET /.well-known/oauth-protected-resource/mcp",
                "GET /.well-known/oauth-authorization-server",
                "POST /idp/token",
                "POST /as/token",
            ]
        );
        let exchange = &setup.server.requests()[3];
        assert!(
            url::form_urlencoded::parse(exchange.body.as_bytes())
                .any(|(key, value)| key == "subject_token" && value == "cached-id-token"),
            "{}",
            exchange.body
        );
        let store = setup.store();
        let entry = &store["mcpOAuth"][&setup.key];
        assert_eq!(
            entry.as_object().unwrap().keys().collect::<Vec<_>>(),
            [
                "refreshToken",
                "scope",
                "accessToken",
                "custom",
                "discoveryState",
                "serverName",
                "serverUrl",
                "expiresAt",
                "clientId",
                "clientSecret",
            ]
        );
        assert_eq!(entry["refreshToken"], "kept-refresh");
        assert_eq!(entry["scope"], "mcp:read");
        assert_eq!(entry["accessToken"], "mcp-xaa");
        assert_eq!(entry["custom"], 1);
        assert_eq!(entry["serverName"], "docs");
        assert_eq!(entry["serverUrl"], format!("{base}/mcp"));
        assert_eq!(entry["clientId"], "as client");
        assert_eq!(entry["clientSecret"], "as-secret");
        assert_eq!(
            entry["discoveryState"],
            serde_json::json!({"authorizationServerUrl": base})
        );
        let expires_at = entry["expiresAt"].as_u64().unwrap();
        assert!(
            expires_at >= before + 3_600_000 && expires_at <= now_ms() + 3_600_000,
            "{expires_at}"
        );
        let events = mcp_flow_events();
        assert_eq!(events.len(), 2, "{events:#?}");
        assert_eq!(events[0].0, "tengu_mcp_oauth_flow_start");
        assert_eq!(
            events[1],
            (
                "tengu_mcp_oauth_flow_success".to_string(),
                serde_json::json!({"authMethod": "xaa", "idTokenCacheHit": true})
            )
        );
        let lines = debug.lock().unwrap().clone();
        for line in ["XAA: starting cross-app access flow", "XAA: tokens saved"] {
            let line = ("docs".to_string(), line.to_string());
            assert!(lines.contains(&line), "{line:?} in {lines:#?}");
        }

        // `scope: tokens.scope` with no scope in the response: the key goes,
        // and the others keep their order (a swap-remove would not).
        setup.server.respond(
            "POST /as/token",
            200,
            serde_json::json!({"access_token": "mcp-xaa-2", "expires_in": 60}).to_string(),
        );
        setup.flow(McpOAuthFlowOptions::default()).unwrap();
        let store = setup.store();
        let entry = &store["mcpOAuth"][&setup.key];
        assert_eq!(entry["accessToken"], "mcp-xaa-2");
        assert_eq!(entry["refreshToken"], "kept-refresh");
        assert_eq!(
            entry.as_object().unwrap().keys().collect::<Vec<_>>(),
            [
                "refreshToken",
                "accessToken",
                "custom",
                "discoveryState",
                "serverName",
                "serverUrl",
                "expiresAt",
                "clientId",
                "clientSecret",
            ]
        );
    }

    /// The MCP debug lines logged from now on, with the server each is
    /// logged under.
    fn capture_mcp_debug_by_server() -> std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>> {
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = std::sync::Arc::clone(&lines);
        crate::utils::log::attach_error_log_sink(crate::utils::log::ErrorLogSink {
            log_error: std::sync::Arc::new(|_| Ok(())),
            log_mcp_error: std::sync::Arc::new(|_, _| Ok(())),
            log_mcp_debug: std::sync::Arc::new(move |server, message| {
                recorded
                    .lock()
                    .unwrap()
                    .push((server.to_string(), message.to_string()));
                Ok(())
            }),
            get_errors_path: std::sync::Arc::new(|| Err(std::io::ErrorKind::Unsupported.into())),
            get_mcp_logs_path: std::sync::Arc::new(|_| Err(std::io::ErrorKind::Unsupported.into())),
        })
        .unwrap();
        lines
    }

    /// CC `:647-845` with no id_token cached: the IdP login runs (the browser
    /// played by the URL callback, none launched with `skipBrowserOpen`),
    /// its fresh id_token is exchanged and cached, and the success event
    /// reports no cache hit.
    #[test]
    fn an_xaa_login_without_a_cached_id_token_logs_in_at_the_idp_first() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let setup = XaaSetup::start(false);
        // The IdP's token endpoint answers both its code grant and the
        // RFC 8693 exchange.
        setup.server.respond_with("POST /idp/token", |request| {
            let grant = url::form_urlencoded::parse(request.body.as_bytes())
                .find(|(key, _)| key == "grant_type")
                .map(|(_, value)| value.into_owned());
            let body = if grant.as_deref() == Some("authorization_code") {
                serde_json::json!({
                    "access_token": "idp-at",
                    "token_type": "Bearer",
                    "id_token": "fresh-id-token",
                    "expires_in": 3600,
                })
            } else {
                serde_json::json!({
                    "access_token": "id-jag-1",
                    "issued_token_type": "urn:ietf:params:oauth:token-type:id-jag",
                    "expires_in": "300",
                })
            };
            crate::utils::test_env::FakeOAuthReply {
                status: 200,
                headers: Vec::new(),
                body: body.to_string(),
            }
        });
        let visit = std::sync::Arc::new(std::sync::Mutex::new(None));
        let on_authorization_url: McpAuthorizationUrlCallback = {
            let visit = std::sync::Arc::clone(&visit);
            std::sync::Arc::new(move |url: String| {
                let url = url::Url::parse(&url).unwrap();
                let state = query_param(&url, "state").unwrap();
                let port = url::Url::parse(&query_param(&url, "redirect_uri").unwrap())
                    .unwrap()
                    .port()
                    .unwrap();
                *visit.lock().unwrap() = Some(std::thread::spawn(move || {
                    use std::io::{Read as _, Write as _};
                    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                    stream
                        .write_all(
                            format!(
                                "GET /callback?code=c-1&state={state} HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n"
                            )
                            .as_bytes(),
                        )
                        .unwrap();
                    let mut page = String::new();
                    let _ = stream.read_to_string(&mut page);
                    page
                }));
            })
        };

        setup
            .flow(McpOAuthFlowOptions {
                on_authorization_url: Some(on_authorization_url),
                skip_browser_open: true,
                ..McpOAuthFlowOptions::default()
            })
            .unwrap();

        let page = visit.lock().unwrap().take().unwrap().join().unwrap();
        assert!(page.starts_with("HTTP/1.1 200 OK\r\n"), "{page}");
        assert!(crate::utils::browser::launched_for_test().is_empty());
        let exchange = setup
            .server
            .requests()
            .into_iter()
            .filter(|request| request.path == "/idp/token")
            .nth(1)
            .unwrap();
        assert!(
            url::form_urlencoded::parse(exchange.body.as_bytes())
                .any(|(key, value)| key == "subject_token" && value == "fresh-id-token"),
            "{}",
            exchange.body
        );
        assert_eq!(
            crate::services::mcp::xaa_idp_login::get_cached_idp_id_token(&setup.issuer).as_deref(),
            Some("fresh-id-token")
        );
        assert_eq!(
            mcp_flow_events().last().unwrap(),
            &(
                "tengu_mcp_oauth_flow_success".to_string(),
                serde_json::json!({"authMethod": "xaa", "idTokenCacheHit": false})
            )
        );
    }

    /// The gate closed: the XAA login is refused at its first outlet — the
    /// IdP's discovery after a cached id_token (`discovery`), the IdP
    /// login's own without one (`idp_login`) — the refusal itself, not a
    /// cancellation even with the signal aborted, with the failure event,
    /// and the store left as it was.
    #[test]
    fn a_closed_gate_xaa_login_is_refused_with_its_stage() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let setup = XaaSetup::start(true);
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        let store_path = setup.server.config_home().join(get_storage_file_name());
        let refusal = |error: anyhow::Error| {
            assert!(
                error
                    .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>(
                    )
                    .is_some(),
                "{error}"
            );
            mcp_flow_events().last().unwrap().1["xaaFailureStage"]
                .as_str()
                .unwrap()
                .to_string()
        };

        let bytes = std::fs::read(&store_path).unwrap();
        assert_eq!(
            refusal(setup.flow(McpOAuthFlowOptions::default()).unwrap_err()),
            "discovery"
        );
        assert_eq!(std::fs::read(&store_path).unwrap(), bytes);

        let mut store = setup.store();
        store.as_object_mut().unwrap().shift_remove("mcpXaaIdp");
        write_flow_store(&setup.server, store);
        let bytes = std::fs::read(&store_path).unwrap();
        let handle = McpOAuthAbortHandle::new();
        handle.abort();
        let error = setup
            .flow(McpOAuthFlowOptions {
                abort_signal: Some(handle.signal()),
                skip_browser_open: true,
                ..McpOAuthFlowOptions::default()
            })
            .unwrap_err();
        assert_eq!(refusal(error), "idp_login");
        assert_eq!(std::fs::read(&store_path).unwrap(), bytes);
        assert!(setup.server.requests().is_empty());
    }

    /// CC `:724-844`: the stage a failed XAA login failed at goes into
    /// `tengu_mcp_oauth_flow_failure` with the cache hit — the IdP's
    /// discovery and PRM or AS discovery are `discovery`, the AS's grant
    /// `jwt_bearer`, the IdP's exchange `token_exchange` (a 4xx clears the
    /// cached id_token, a 5xx keeps it), and a failing IdP login, the cache
    /// empty, `idp_login`.
    #[test]
    fn xaa_failures_are_reported_with_the_stage_they_failed_at() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let debug = capture_mcp_debug();
        let setup = XaaSetup::start(true);
        let failure = |cache_hit: bool| {
            let error = setup
                .flow(McpOAuthFlowOptions::default())
                .unwrap_err()
                .to_string();
            let (name, metadata) = mcp_flow_events().last().unwrap().clone();
            assert_eq!(name, "tengu_mcp_oauth_flow_failure", "{error}");
            assert_eq!(metadata["authMethod"], "xaa");
            assert_eq!(metadata["idTokenCacheHit"], cache_hit, "{error}");
            assert_eq!(
                metadata.as_object().unwrap().keys().collect::<Vec<_>>(),
                ["authMethod", "xaaFailureStage", "idTokenCacheHit"]
            );
            setup.serve();
            (
                error,
                metadata["xaaFailureStage"].as_str().unwrap().to_string(),
            )
        };

        setup
            .server
            .respond("GET /idp/.well-known/openid-configuration", 503, "");
        let (error, stage) = failure(true);
        assert!(
            error.starts_with("XAA IdP: OIDC discovery failed: HTTP 503"),
            "{error}"
        );
        assert_eq!(stage, "discovery");

        setup
            .server
            .respond("GET /.well-known/oauth-protected-resource/mcp", 404, "");
        let (error, stage) = failure(true);
        assert!(error.starts_with("XAA: PRM discovery failed"), "{error}");
        assert_eq!(stage, "discovery");

        crate::services::mcp::xaa::tests::serve_xaa(
            &setup.server,
            serde_json::json!({"grant_types_supported": ["authorization_code"]}),
        );
        let (error, stage) = failure(true);
        assert!(
            error.starts_with("XAA: no authorization server supports jwt-bearer"),
            "{error}"
        );
        assert_eq!(stage, "discovery");

        setup
            .server
            .respond("POST /as/token", 400, r#"{"error":"invalid_client"}"#);
        let (error, stage) = failure(true);
        assert!(
            error.starts_with("XAA: jwt-bearer grant failed: HTTP 400"),
            "{error}"
        );
        assert_eq!(stage, "jwt_bearer");

        setup.server.respond("POST /idp/token", 503, "down");
        let (error, stage) = failure(true);
        assert!(
            error.starts_with("XAA: token exchange failed: HTTP 503"),
            "{error}"
        );
        assert_eq!(stage, "token_exchange");
        assert!(setup.id_token_cached(), "a 5xx keeps the id_token");

        setup
            .server
            .respond("POST /idp/token", 400, r#"{"error":"invalid_grant"}"#);
        let (error, stage) = failure(true);
        assert!(
            error.starts_with("XAA: token exchange failed: HTTP 400"),
            "{error}"
        );
        assert_eq!(stage, "token_exchange");
        assert!(!setup.id_token_cached(), "a 4xx clears the id_token");
        assert!(
            debug
                .lock()
                .unwrap()
                .contains(&"XAA: cleared cached id_token after token-exchange failure".to_string())
        );

        // The cache empty, the IdP login runs, and its discovery fails.
        setup
            .server
            .respond("GET /idp/.well-known/openid-configuration", 503, "");
        let (error, stage) = failure(false);
        assert!(
            error.starts_with("XAA IdP: OIDC discovery failed: HTTP 503"),
            "{error}"
        );
        assert_eq!(stage, "idp_login");
    }

    /// CC `:735-738`, `:764-765`, `:832-835`: an abort during the IdP login
    /// or during the exchange is `AuthenticationCancelledError`, and no
    /// failure event.
    #[test]
    fn an_aborted_xaa_login_is_cancelled_without_a_failure_event() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let setup = XaaSetup::start(false);
        let handle = McpOAuthAbortHandle::new();
        handle.abort();
        // The signal reaches the IdP login: its wait fails before the
        // listener is up, so the URL is never handed over.
        let aborted = || McpOAuthFlowOptions {
            abort_signal: Some(handle.signal()),
            skip_browser_open: true,
            on_authorization_url: Some(std::sync::Arc::new(|_| {
                panic!("the authorization URL was handed over")
            })),
            ..McpOAuthFlowOptions::default()
        };

        // No id_token cached: the IdP login is cancelled.
        let error = setup.flow(aborted()).unwrap_err();
        assert!(error.is::<AuthenticationCancelledError>(), "{error}");
        // An id_token cached: the exchange's first request is aborted.
        setup.edit_store(|store| store["mcpXaaIdp"] = setup.cached_id_token());
        let error = setup.flow(aborted()).unwrap_err();
        assert!(error.is::<AuthenticationCancelledError>(), "{error}");

        assert!(
            mcp_flow_events()
                .iter()
                .all(|(name, _)| name == "tengu_mcp_oauth_flow_start"),
            "{:#?}",
            mcp_flow_events()
        );
        assert!(
            !flow_routes(&setup.server)
                .iter()
                .any(|route| route.starts_with("POST")),
            "{:#?}",
            flow_routes(&setup.server)
        );
    }

    /// CC `:690-711`: an AS secret not found under the server's key is
    /// logged with the key wanted, the keys there are and the config's
    /// headers, `Authorization` redacted in any case — and fails before the
    /// flow's attempt, so with no failure event. The headers come in the
    /// config map's sorted order; CC's are in the config's own (the
    /// `BTreeMap` deviation registered in the census).
    #[test]
    fn a_missing_as_secret_logs_the_lookup_with_the_authorization_header_redacted() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let debug = capture_mcp_debug();
        let setup = XaaSetup::start(true);
        let mut config = setup.config.clone();
        config.headers = BTreeMap::from([
            ("AUTHORIZATION".to_string(), "Bearer t".to_string()),
            ("X-Team".to_string(), "a".to_string()),
        ]);
        let wanted = get_server_key(
            "docs",
            "http",
            config.url.as_deref().unwrap(),
            &config.headers,
        );

        let error = block_on(perform_mcp_oauth_flow(
            "docs",
            &config,
            McpOAuthFlowOptions::default(),
        ))
        .unwrap_err();

        assert_eq!(
            error.to_string(),
            "XAA: AS client secret not found for 'docs'. Re-add with --client-secret."
        );
        let line = format!(
            r#"XAA: secret lookup miss. wanted={wanted} have=[{}] configHeaders={{"AUTHORIZATION":"[REDACTED]","X-Team":"a"}}"#,
            setup.key
        );
        assert!(
            debug.lock().unwrap().contains(&line),
            "{line} in {:#?}",
            debug.lock().unwrap()
        );
        assert!(
            mcp_flow_events()
                .iter()
                .all(|(name, _)| name == "tengu_mcp_oauth_flow_start")
        );
        assert!(setup.server.requests().is_empty());
    }

    /// CC `:1554-1615`, `:1751-1850`, the gate open: with no refresh token,
    /// a server never authed gets the silent exchange's tokens (written with
    /// the client), valid tokens are returned as stored, expiring ones are
    /// exchanged again; with a refresh token the normal path runs.
    #[test]
    fn tokens_run_the_xaa_silent_exchange_without_a_refresh_token() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let debug = capture_mcp_debug();
        let setup = XaaSetup::start(true);
        let provider = ClaudeAuthProvider::new("docs", &setup.config);
        // The IdP leg is the exchange's own; the AS leg a refresh shares.
        let exchanges = || {
            flow_routes(&setup.server)
                .iter()
                .filter(|route| *route == "POST /idp/token")
                .count()
        };

        let tokens = block_on(provider.tokens()).unwrap().unwrap();
        assert_eq!(tokens.access_token.as_deref(), Some("mcp-xaa"));
        assert_eq!(tokens.token_type, "Bearer");
        assert_eq!(tokens.scope.as_deref(), Some("mcp:read"));
        assert_eq!(tokens.expires_in, Some(3600.0));
        let entry = setup.store()["mcpOAuth"][&setup.key].clone();
        assert_eq!(entry["clientId"], "as client");
        assert_eq!(entry["clientSecret"], "as-secret");
        assert_eq!(
            entry["discoveryState"],
            serde_json::json!({"authorizationServerUrl": setup.server.base_url()})
        );
        assert!(
            debug
                .lock()
                .unwrap()
                .contains(&"XAA: no access_token yet, attempting silent exchange".to_string())
        );
        assert_eq!(exchanges(), 1);

        // Valid for an hour: returned as stored.
        assert_eq!(
            block_on(provider.tokens())
                .unwrap()
                .unwrap()
                .access_token
                .as_deref(),
            Some("mcp-xaa")
        );
        assert_eq!(exchanges(), 1);

        // Expiring within five minutes: exchanged again.
        setup.edit_store(|store| {
            store["mcpOAuth"][&setup.key]["expiresAt"] = (now_ms() + 100_000).into();
        });
        block_on(provider.tokens()).unwrap().unwrap();
        assert_eq!(exchanges(), 2);
        assert!(
            debug
                .lock()
                .unwrap()
                .contains(&"XAA: access_token expiring, attempting silent exchange".to_string())
        );

        // A refresh token, expiring too: the normal path's refresh (one
        // request) rather than the four-request exchange.
        setup.edit_store(|store| {
            store["mcpOAuth"][&setup.key]["refreshToken"] = "rt".into();
            store["mcpOAuth"][&setup.key]["expiresAt"] = (now_ms() + 100_000).into();
        });
        setup.server.respond(
            "POST /as/token",
            200,
            serde_json::json!({
                "access_token": "refreshed-at",
                "token_type": "Bearer",
                "expires_in": 3600,
                "refresh_token": "rt-2",
            })
            .to_string(),
        );
        block_on(provider.tokens()).unwrap().unwrap();
        assert_eq!(exchanges(), 2);
        let refresh = setup
            .server
            .requests()
            .into_iter()
            .rfind(|request| request.path == "/as/token")
            .unwrap();
        assert!(
            url::form_urlencoded::parse(refresh.body.as_bytes())
                .any(|(key, value)| key == "grant_type" && value == "refresh_token"),
            "{}",
            refresh.body
        );
    }

    /// CC `:1751-1850`: the silent exchange gives nothing — and `tokens()`
    /// goes on to its normal path — with no cached id_token, an incomplete
    /// client, or a failing IdP discovery, each logged; an exchange the IdP
    /// refuses clears the cached id_token and is logged as failed.
    #[test]
    fn the_xaa_silent_exchange_falls_through_when_it_cannot_run() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let debug = capture_mcp_debug();
        let setup = XaaSetup::start(false);
        let provider = ClaudeAuthProvider::new("docs", &setup.config);
        let logged = |line: &str| debug.lock().unwrap().iter().any(|logged| logged == line);

        assert_eq!(block_on(provider.tokens()).unwrap(), None);
        assert!(logged(
            "XAA: id_token not cached, needs interactive re-auth"
        ));
        assert!(logged("No token data found"));
        assert!(setup.server.requests().is_empty());

        setup.edit_store(|store| store["mcpXaaIdp"] = setup.cached_id_token());
        setup
            .server
            .respond("GET /idp/.well-known/openid-configuration", 503, "");
        assert_eq!(block_on(provider.tokens()).unwrap(), None);
        assert!(
            debug.lock().unwrap().iter().any(|line| line.starts_with(
                "XAA: OIDC discovery failed in silent refresh: XAA IdP: OIDC discovery failed: HTTP 503"
            )),
            "{:#?}",
            debug.lock().unwrap()
        );

        setup.serve();
        setup
            .server
            .respond("POST /idp/token", 400, r#"{"error":"invalid_grant"}"#);
        assert_eq!(block_on(provider.tokens()).unwrap(), None);
        assert!(logged("XAA: cleared id_token after exchange failure"));
        assert!(
            debug.lock().unwrap().iter().any(|line| line
                .starts_with("XAA silent exchange failed: XAA: token exchange failed: HTTP 400")),
            "{:#?}",
            debug.lock().unwrap()
        );
        assert!(!setup.id_token_cached());

        // An incomplete client is found before the IdP is asked anything
        // (`:1764-1772`): no request at all.
        setup.serve();
        setup.edit_store(|store| {
            store["mcpXaaIdp"] = setup.cached_id_token();
            store["mcpOAuthClientConfig"] = serde_json::json!({});
        });
        let requests = setup.server.requests().len();
        assert_eq!(block_on(provider.tokens()).unwrap(), None);
        assert!(logged(
            "XAA: missing clientId or clientSecret in config — skipping silent refresh"
        ));
        assert_eq!(setup.server.requests().len(), requests);

        debug.lock().unwrap().clear();
        setup.edit_store(|store| {
            store["mcpOAuthClientConfig"] =
                serde_json::json!({setup.key.clone(): {"clientSecret": "as-secret"}});
        });
        let mut without_client_id = setup.config.clone();
        without_client_id.oauth = Some(serde_json::json!({"xaa": true}));
        let provider = ClaudeAuthProvider::new("docs", &without_client_id);
        assert_eq!(block_on(provider.tokens()).unwrap(), None);
        assert!(logged(
            "XAA: missing clientId or clientSecret in config — skipping silent refresh"
        ));
        assert_eq!(setup.server.requests().len(), requests);
    }

    /// CC `:1585-1591`, the entry read as JS reads it: an empty access token
    /// (the SDK's partial write) or an empty refresh token is falsy, so the
    /// exchange runs — its start log the "expiring" one, the entry being
    /// there; an access token with no `expiresAt` is NaN seconds from
    /// expiring, never `<= 300`, so it does not.
    #[test]
    fn the_silent_exchange_condition_reads_the_entry_as_js_does() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let debug = capture_mcp_debug();
        let setup = XaaSetup::start(true);
        let provider = ClaudeAuthProvider::new("docs", &setup.config);
        let exchanges = || {
            flow_routes(&setup.server)
                .iter()
                .filter(|route| *route == "POST /idp/token")
                .count()
        };
        let entry = |entry: Value| {
            setup.edit_store(|store| {
                store["mcpOAuth"] = serde_json::json!({setup.key.clone(): entry})
            });
        };

        // Valid for an hour: only the empty access token's falsiness fires it.
        entry(serde_json::json!({"accessToken": "", "expiresAt": now_ms() + 3_600_000}));
        block_on(provider.tokens()).unwrap().unwrap();
        assert_eq!(exchanges(), 1);
        let lines = debug.lock().unwrap().clone();
        assert!(
            lines.contains(&"XAA: access_token expiring, attempting silent exchange".to_string()),
            "{lines:#?}"
        );
        assert!(
            !lines.contains(&"XAA: no access_token yet, attempting silent exchange".to_string())
        );

        entry(serde_json::json!({
            "accessToken": "at",
            "refreshToken": "",
            "expiresAt": now_ms() + 100_000,
        }));
        block_on(provider.tokens()).unwrap().unwrap();
        assert_eq!(exchanges(), 2);

        entry(serde_json::json!({"accessToken": "at"}));
        let tokens = block_on(provider.tokens()).unwrap().unwrap();
        assert_eq!(tokens.access_token.as_deref(), Some("at"));
        assert_eq!(exchanges(), 2);
    }

    /// CC's shared `_refreshInProgress`: two `tokens()` calls at once make
    /// one exchange and both get its tokens; the second joins without a log
    /// of its own (the XAA branch has no "already in progress" line).
    #[test]
    fn concurrent_tokens_calls_share_one_xaa_exchange() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let debug = capture_mcp_debug();
        let setup = XaaSetup::start(true);
        let provider = ClaudeAuthProvider::new("docs", &setup.config);

        let (first, second) =
            block_on(async { futures::join!(provider.tokens(), provider.tokens()) });

        assert_eq!(
            first.unwrap().unwrap().access_token.as_deref(),
            Some("mcp-xaa")
        );
        assert_eq!(
            second.unwrap().unwrap().access_token.as_deref(),
            Some("mcp-xaa")
        );
        assert_eq!(
            flow_routes(&setup.server)
                .iter()
                .filter(|route| *route == "POST /as/token")
                .count(),
            1
        );
        let lines = debug.lock().unwrap().clone();
        let count = |line: &str| lines.iter().filter(|logged| *logged == line).count();
        assert_eq!(
            count("XAA: no access_token yet, attempting silent exchange"),
            1,
            "{lines:#?}"
        );
        assert_eq!(
            count("Token refresh already in progress, reusing existing promise"),
            0
        );
    }

    /// The gate closed, an id_token cached: the silent exchange's first
    /// outlet (the IdP's discovery) refuses, and `tokens()` returns the
    /// refusal rather than logging a failed discovery.
    #[test]
    fn the_xaa_silent_exchange_returns_a_closed_gate_refusal() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        with_temp_config_home(|home| {
            let _enabled = EnvVarGuard::set("CLAUDE_CODE_ENABLE_XAA", "1");
            let issuer = "https://idp.example/tenant";
            std::fs::write(
                home.join("settings.json"),
                serde_json::json!({"xaaIdp": {"issuer": issuer, "clientId": "idp-client"}})
                    .to_string(),
            )
            .unwrap();
            crate::utils::settings::settings_cache::reset_settings_cache();
            let config = test_http_xaa_config();
            let key = get_server_key("docs", "http", "https://example.com/mcp", &config.headers);
            std::fs::write(
                home.join(get_storage_file_name()),
                serde_json::json!({
                    "mcpOAuthClientConfig": {key: {"clientSecret": "as-secret"}},
                    "mcpXaaIdp": {crate::services::mcp::xaa_idp_login::issuer_key(issuer): {
                        "idToken": "cached-id-token",
                        "expiresAt": now_ms() + 3_600_000,
                    }},
                })
                .to_string(),
            )
            .unwrap();
            let provider = ClaudeAuthProvider::new("docs", &config);
            let bytes = std::fs::read(home.join(get_storage_file_name())).unwrap();

            let error = block_on(provider.tokens()).unwrap_err();

            assert!(
                error
                    .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>(
                    )
                    .is_some(),
                "{error}"
            );
            assert_eq!(
                std::fs::read(home.join(get_storage_file_name())).unwrap(),
                bytes
            );
        });
    }
}
