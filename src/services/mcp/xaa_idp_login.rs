//! Maps to: CC `services/mcp/xaaIdpLogin.ts`: the XAA IdP login — an OIDC
//! id_token from the enterprise IdP through the authorization code + PKCE
//! flow (the MCP SDK carrier's `startAuthorization` and
//! `exchangeAuthorization`), cached in secure storage by issuer. The token
//! exchange chain lives in `xaa.rs` (≙ `xaa.ts`).

use serde_json::Value;
use std::sync::Arc;

const CLAUDE_CODE_ENABLE_XAA: &str = "CLAUDE_CODE_ENABLE_XAA";
const IDP_LOGIN_TIMEOUT_MS: u64 = 5 * 60 * 1000;
const IDP_REQUEST_TIMEOUT_MS: u64 = 30000;
const ID_TOKEN_EXPIRY_BUFFER_S: f64 = 60.0;

/// Maps to: CC `services/mcp/xaaIdpLogin.ts:36-40` `XaaIdpSettings`.
pub type XaaIdpSettings = crate::utils::settings::types::XaaIdpSettings;

/// `IdpLoginOptions.onAuthorizationUrl`.
pub type XaaAuthorizationUrlCallback = Arc<dyn Fn(String) + Send + Sync>;

/// Maps to: CC `services/mcp/xaaIdpLogin.ts:55-76` `IdpLoginOptions`.
#[derive(Clone, Default)]
pub struct IdpLoginOptions {
    pub idp_issuer: String,
    pub idp_client_id: String,
    /// Optional IdP client secret for confidential clients. Omit for public
    /// clients (PKCE only).
    pub idp_client_secret: Option<String>,
    /// Fixed callback port. If omitted, a random port is chosen.
    pub callback_port: Option<u16>,
    /// Called with the authorization URL before (or instead of) opening the browser
    pub on_authorization_url: Option<XaaAuthorizationUrlCallback>,
    /// If true, don't auto-open the browser — just call onAuthorizationUrl
    pub skip_browser_open: bool,
    pub abort_signal: Option<crate::services::mcp::auth::McpOAuthAbortSignal>,
}

impl std::fmt::Debug for IdpLoginOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IdpLoginOptions")
            .field("idp_issuer", &self.idp_issuer)
            .field("idp_client_id", &self.idp_client_id)
            .field(
                "idp_client_secret",
                &self.idp_client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("callback_port", &self.callback_port)
            .field(
                "on_authorization_url",
                &self.on_authorization_url.as_ref().map(|_| "[callback]"),
            )
            .field("skip_browser_open", &self.skip_browser_open)
            .field("abort_signal", &self.abort_signal)
            .finish()
    }
}

/// Maps to: CC `services/mcp/xaaIdpLogin.ts:32-34` `isXaaEnabled`.
pub fn is_xaa_enabled() -> bool {
    crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var(CLAUDE_CODE_ENABLE_XAA).as_deref(),
    )
}

/// Maps to: CC `services/mcp/xaaIdpLogin.ts:47-49` `getXaaIdpSettings`.
pub fn get_xaa_idp_settings() -> Option<XaaIdpSettings> {
    crate::utils::settings::get_initial_settings().xaa_idp
}

/// Maps to: CC `services/mcp/xaaIdpLogin.ts:84-93` `issuerKey`.
pub fn issuer_key(issuer: &str) -> String {
    // `new URL(issuer)`; `u.pathname = u.pathname.replace(/\/+$/, '')`;
    // `u.host = u.host.toLowerCase()`. WHATWG setters ignore what they reject.
    if let Ok(mut url) = ada_url::Url::parse(issuer, None) {
        let pathname = url.pathname().trim_end_matches('/').to_owned();
        let _ = url.set_pathname(Some(&pathname));
        let host = url.host().to_lowercase();
        let _ = url.set_host(Some(&host));
        return url.href().to_owned();
    }
    issuer.trim_end_matches('/').to_string()
}

/// `Date.now()`.
fn now_ms() -> f64 {
    chrono::Utc::now().timestamp_millis() as f64
}

/// `storage.read() || {}`, the root an object to spread.
fn read_storage_object() -> serde_json::Map<String, Value> {
    match crate::utils::secure_storage::get_secure_storage().read() {
        Some(Value::Object(object)) => object,
        _ => serde_json::Map::new(),
    }
}

/// `{...existing, [slot]: {...existing[slot], [key]: value}}`, updated; the
/// update's result as `storage.update` gives it (L2 refusals as `Err`). One
/// store section, from the read to the write.
fn update_slot(
    slot: &str,
    key: String,
    value: Value,
) -> anyhow::Result<crate::utils::secure_storage::SecureStorageUpdate> {
    let _section = crate::utils::secure_storage::enter_store_section();
    let mut existing = read_storage_object();
    let mut entries = match existing.get(slot) {
        Some(Value::Object(entries)) => entries.clone(),
        _ => serde_json::Map::new(),
    };
    // An existing key keeps its place, as in the spread.
    entries.insert(key, value);
    existing.insert(slot.to_string(), Value::Object(entries));
    crate::utils::secure_storage::get_secure_storage().update(&Value::Object(existing))
}

/// `if (!existing?.[slot]?.[key]) return; delete …; storage.update(existing)`,
/// one store section.
fn clear_slot_entry(slot: &str, key: &str) -> anyhow::Result<()> {
    let _section = crate::utils::secure_storage::enter_store_section();
    let storage = crate::utils::secure_storage::get_secure_storage();
    let Some(mut existing) = storage.read() else {
        return Ok(());
    };
    let Some(entries) = existing
        .get_mut(slot)
        .and_then(Value::as_object_mut)
        .filter(|entries| {
            entries
                .get(key)
                .is_some_and(crate::utils::zod::js_to_boolean)
        })
    else {
        return Ok(());
    };
    // `delete` keeps the other keys in order.
    entries.shift_remove(key);
    storage.update(&existing)?;
    Ok(())
}

/// Maps to: CC `services/mcp/xaaIdpLogin.ts:99-107` `getCachedIdpIdToken`:
/// the cached id_token, unless the entry is missing or within 60 s of
/// expiring. As JS reads it: `entry.expiresAt - Date.now()` is NaN for an
/// entry without a number there, which is not `<=` anything, so the token
/// is returned.
pub fn get_cached_idp_id_token(idp_issuer: &str) -> Option<String> {
    let data = crate::utils::secure_storage::get_secure_storage().read()?;
    let entry = data
        .get("mcpXaaIdp")?
        .get(issuer_key(idp_issuer))
        .filter(|entry| crate::utils::zod::js_to_boolean(entry))?;
    let expires_at = entry
        .get("expiresAt")
        .map_or(f64::NAN, crate::utils::zod::js_to_number);
    let remaining_ms = expires_at - now_ms();
    if remaining_ms <= ID_TOKEN_EXPIRY_BUFFER_S * 1000.0 {
        return None;
    }
    entry
        .get("idToken")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

/// Maps to: CC `services/mcp/xaaIdpLogin.ts:109-123` `saveIdpIdToken` (the
/// update's result unread).
fn save_idp_id_token(idp_issuer: &str, id_token: &str, expires_at: f64) -> anyhow::Result<()> {
    update_slot(
        "mcpXaaIdp",
        issuer_key(idp_issuer),
        serde_json::json!({
            "idToken": id_token,
            "expiresAt": crate::utils::zod::js_number_to_json(expires_at),
        }),
    )?;
    Ok(())
}

/// Maps to: CC `services/mcp/xaaIdpLogin.ts:133-141` `saveIdpIdTokenFromJwt`:
/// the cache TTL from the JWT's `exp` claim, else an hour; the `expiresAt`
/// computed.
pub fn save_idp_id_token_from_jwt(idp_issuer: &str, id_token: &str) -> anyhow::Result<f64> {
    let expires_at = jwt_exp(id_token)
        .filter(|exp| *exp != 0.0 && !exp.is_nan())
        .map_or_else(|| now_ms() + 3600.0 * 1000.0, |exp| exp * 1000.0);
    save_idp_id_token(idp_issuer, id_token, expires_at)?;
    Ok(expires_at)
}

/// Maps to: CC `services/mcp/xaaIdpLogin.ts:143-150` `clearIdpIdToken`.
pub fn clear_idp_id_token(idp_issuer: &str) -> anyhow::Result<()> {
    clear_slot_entry("mcpXaaIdp", &issuer_key(idp_issuer))
}

/// Maps to: CC `services/mcp/xaaIdpLogin.ts:159-172` `saveIdpClientSecret`:
/// the storage update's result, so callers can surface a keychain failure.
pub(crate) fn save_idp_client_secret(
    idp_issuer: &str,
    client_secret: &str,
) -> anyhow::Result<crate::utils::secure_storage::SecureStorageUpdate> {
    update_slot(
        "mcpXaaIdpConfig",
        issuer_key(idp_issuer),
        serde_json::json!({ "clientSecret": client_secret }),
    )
}

/// Maps to: CC `services/mcp/xaaIdpLogin.ts:177-181` `getIdpClientSecret`.
pub fn get_idp_client_secret(idp_issuer: &str) -> Option<String> {
    crate::utils::secure_storage::get_secure_storage()
        .read()?
        .get("mcpXaaIdpConfig")?
        .get(issuer_key(idp_issuer))?
        .get("clientSecret")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

/// Maps to: CC `services/mcp/xaaIdpLogin.ts:187-194` `clearIdpClientSecret`.
pub fn clear_idp_client_secret(idp_issuer: &str) -> anyhow::Result<()> {
    clear_slot_entry("mcpXaaIdpConfig", &issuer_key(idp_issuer))
}

/// Maps to: CC `services/mcp/xaaIdpLogin.ts:252-263` `jwtExp`: the `exp`
/// claim of a three-part JWT, unverified (only a cache TTL comes of it),
/// when it is a number.
///
/// Deviation: an `exp` past the double range (`1e400`) is `Infinity` to
/// JS, a number, so CC caches the token with a `null` `expiresAt` and then
/// fails the login on `toISOString`; the `Value` projection here makes it
/// `null`, so it is no `exp` and the token is cached for `expires_in`.
fn jwt_exp(jwt: &str) -> Option<f64> {
    let parts = jwt.split('.').collect::<Vec<_>>();
    if parts.len() != 3 {
        return None;
    }
    let payload = String::from_utf8_lossy(&crate::utils::node_buffer::decode_base64url(parts[1]))
        .into_owned();
    crate::utils::json::parse_json_value(&payload)
        .ok()?
        .get("exp")?
        .as_f64()
}

mod runtime {
    use super::*;
    use crate::utils::mcp_sdk::client::auth as sdk;
    use crate::utils::mcp_sdk::shared::auth::{
        AuthorizationServerMetadata as OpenIdProviderDiscoveryMetadata, OAuthClientInformation,
    };
    use crate::utils::mcp_sdk::shared::transport::{
        FetchError, FetchLike, FetchRequest, FetchResponse, send_with,
    };
    use futures::future::BoxFuture;
    use tokio::io::AsyncWriteExt;

    /// The global `fetch` under `AbortSignal.timeout(IDP_REQUEST_TIMEOUT_MS)`
    /// (`xaaIdpLogin.ts:208-211`, `:459-464`).
    struct IdpRequestFetch;

    impl FetchLike for IdpRequestFetch {
        fn fetch(&self, request: FetchRequest) -> BoxFuture<'_, Result<FetchResponse, FetchError>> {
            Box::pin(async move {
                // `AbortSignal.timeout` stays live after the headers, so the
                // client's total timeout bounds the caller's body read too.
                let client = crate::utils::proxy::get_proxy_fetch_options(false)
                    .and_then(|builder| {
                        Ok(builder
                            .timeout(std::time::Duration::from_millis(IDP_REQUEST_TIMEOUT_MS))
                            .build()?)
                    })
                    .map_err(FetchError::Other)?;
                send_with(&client, request, || {
                    anyhow::anyhow!("The operation was aborted due to timeout")
                })
                .await
            })
        }
    }

    /// Maps to: CC `services/mcp/xaaIdpLogin.ts:196-237` `discoverOidc`:
    /// `{issuer}/.well-known/openid-configuration` (appended to the issuer's
    /// path, not replacing it), the SDK's OIDC metadata schema, and the
    /// token endpoint required to be HTTPS.
    ///
    /// Deviation: a body the schema refuses is reported with the carrier's
    /// reason, not zod's issue list (`parsed.error.message`).
    pub(crate) async fn discover_oidc(
        idp_issuer: &str,
    ) -> anyhow::Result<OpenIdProviderDiscoveryMetadata> {
        let base = if idp_issuer.ends_with('/') {
            idp_issuer.to_string()
        } else {
            format!("{idp_issuer}/")
        };
        // `new URL('.well-known/openid-configuration', base)`; a throw is
        // Node's `TypeError: Invalid URL`. `${url}` is the href.
        let url = ada_url::Url::parse(".well-known/openid-configuration", Some(&base))
            .map_err(|_| anyhow::anyhow!("Invalid URL"))?;
        let url = url.href().to_owned();
        let request = FetchRequest {
            method: reqwest::Method::GET,
            url: reqwest::Url::parse(&url)?,
            headers: vec![("Accept".to_string(), "application/json".to_string())],
            body: None,
        };
        // Deviation (L2, user-authorized OAuth safety gate): the OIDC
        // discovery request is an outlet of its own.
        if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
            return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
        }
        let response = IdpRequestFetch
            .fetch(request)
            .await
            .map_err(FetchError::into_error)?;
        if !response.ok() {
            anyhow::bail!(
                "XAA IdP: OIDC discovery failed: HTTP {} at {url}",
                response.status
            );
        }
        // Captive portals and proxy auth pages return 200 with HTML.
        // `res.json()` is `JSON.parse` of the body, in a try: a body that
        // cannot be read is caught as one that is not JSON.
        let Some(body) = response
            .text()
            .await
            .ok()
            .and_then(|text| crate::utils::json::parse_json_value(&text).ok())
        else {
            anyhow::bail!(
                "XAA IdP: OIDC discovery returned non-JSON at {url} (captive portal or proxy?)"
            );
        };
        let metadata = OpenIdProviderDiscoveryMetadata::parse_openid(&body)
            .map_err(|reason| anyhow::anyhow!("XAA IdP: invalid OIDC metadata: {reason}"))?;
        let token_url = ada_url::Url::parse(&metadata.token_endpoint, None)
            .map_err(|_| anyhow::anyhow!("Invalid URL"))?;
        if token_url.protocol() != "https:" {
            anyhow::bail!(
                "XAA IdP: refusing non-HTTPS token endpoint: {}",
                metadata.token_endpoint
            );
        }
        Ok(metadata)
    }

    /// `res.writeHead(status, headers)` and `res.end(body)`: a socket that
    /// has gone away throws nothing there, so a failed write is dropped.
    async fn write_response(
        stream: &mut tokio::net::TcpStream,
        status: &str,
        content_type: Option<&str>,
        body: &str,
    ) {
        let content_type = content_type
            .map(|value| format!("Content-Type: {value}\r\n"))
            .unwrap_or_default();
        let _ = stream
            .write_all(
                format!(
                    "HTTP/1.1 {status}\r\n{content_type}Connection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await;
        let _ = stream.shutdown().await;
    }

    /// CC's `xss(...)` for the error page. Deviation: js-xss keeps its
    /// whitelisted tags (`<b>no</b>` as it is, attributes filtered) and
    /// strips comments (`<!--c-->d` is `d`); here every `<` and `>` is
    /// escaped, as it escapes the rest, and a comment is kept, escaped.
    fn sanitize_html(value: &str) -> String {
        value.replace('<', "&lt;").replace('>', "&gt;")
    }

    /// Maps to: CC `services/mcp/xaaIdpLogin.ts:321-361`, one request to the
    /// callback server: not `/callback` is a 404; an `error` the failure
    /// page and the flow's failure; a state that is not the flow's, or no
    /// code, a 400 and the flow's failure; a code the success page and the
    /// flow's code (`Ok(Some)`). The request is read as Node's server reads
    /// it before the handler runs (`utils/node_http.rs`), which answers a
    /// head it cannot read by itself (`Ok(None)`). The target is read as the
    /// legacy `url.parse(req.url, true)` reads it, approximated
    /// (`docs/JS_BUILTINS_CONSOLIDATION.md` J6b); a repeated key is an
    /// array, seen as its values joined with commas.
    async fn handle_idp_callback_stream(
        mut stream: tokio::net::TcpStream,
        expected_state: &str,
    ) -> anyhow::Result<Option<String>> {
        let Some(request) = crate::utils::node_http::read_request(&mut stream).await else {
            return Ok(None);
        };
        let target = request.url();
        let parsed = reqwest::Url::parse(&format!("http://localhost{target}")).ok();
        let Some(parsed) = parsed.filter(|parsed| parsed.path() == "/callback") else {
            write_response(&mut stream, "404 Not Found", None, "").await;
            return Ok(None);
        };
        let get = |key: &str| {
            let values = parsed
                .query_pairs()
                .filter(|(name, _)| name == key)
                .map(|(_, value)| value.into_owned())
                .collect::<Vec<_>>();
            (!values.is_empty()).then(|| values.join(","))
        };

        if let Some(error) = get("error").filter(|error| !error.is_empty()) {
            let description = get("error_description").filter(|value| !value.is_empty());
            write_response(
                &mut stream,
                "400 Bad Request",
                Some("text/html"),
                &format!(
                    "<html><body><h3>IdP login failed</h3><p>{}</p><p>{}</p></body></html>",
                    sanitize_html(&error),
                    description
                        .as_deref()
                        .map(sanitize_html)
                        .unwrap_or_default()
                ),
            )
            .await;
            let mut message = format!("XAA IdP: {error}");
            if let Some(description) = description {
                message.push_str(&format!(" — {description}"));
            }
            anyhow::bail!(message);
        }

        if get("state").as_deref() != Some(expected_state) {
            write_response(
                &mut stream,
                "400 Bad Request",
                Some("text/html"),
                "<html><body><h3>State mismatch</h3></body></html>",
            )
            .await;
            anyhow::bail!("XAA IdP: state mismatch (possible CSRF)");
        }

        let Some(code) = get("code").filter(|code| !code.is_empty()) else {
            write_response(
                &mut stream,
                "400 Bad Request",
                Some("text/html"),
                "<html><body><h3>Missing code</h3></body></html>",
            )
            .await;
            anyhow::bail!("XAA IdP: callback missing code");
        };

        write_response(
            &mut stream,
            "200 OK",
            Some("text/html"),
            "<html><body><h3>IdP login complete — you can close this window.</h3></body></html>",
        )
        .await;
        Ok(Some(code))
    }

    /// Maps to: CC `services/mcp/xaaIdpLogin.ts:265-395` `waitForCallback`:
    /// the code once `/callback` is hit with the flow's state. An aborted
    /// signal fails it before the server is made; `on_listening` runs once
    /// the socket is bound (so a port in use surfaces before a browser tab
    /// opens), unless the signal was aborted meanwhile, and its failure is
    /// the wait's; the wait ends after five minutes or on abort.
    /// Connections are handled side by side, as Node's are.
    async fn wait_for_callback(
        port: u16,
        expected_state: &str,
        abort_signal: Option<&crate::services::mcp::auth::McpOAuthAbortSignal>,
        on_listening: impl FnOnce() -> anyhow::Result<()>,
    ) -> anyhow::Result<String> {
        if abort_signal.is_some_and(crate::services::mcp::auth::McpOAuthAbortSignal::is_aborted) {
            anyhow::bail!("XAA IdP: login cancelled");
        }
        // Deviation (L2, user-authorized OAuth safety gate): the callback
        // listener is an outlet of its own.
        if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
            return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
        }
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::AddrInUse {
                    let find_cmd = if cfg!(target_os = "windows") {
                        format!("netstat -ano | findstr :{port}")
                    } else {
                        format!("lsof -ti:{port} -sTCP:LISTEN")
                    };
                    anyhow::anyhow!(
                        "XAA IdP: callback port {port} is already in use. Run `{find_cmd}` to find the holder."
                    )
                } else {
                    anyhow::anyhow!("XAA IdP: callback server failed: {error}")
                }
            })?;
        // An abort while the socket was being bound has already rejected
        // the wait, and its cleanup took the `listening` callback with it.
        if abort_signal.is_some_and(crate::services::mcp::auth::McpOAuthAbortSignal::is_aborted) {
            anyhow::bail!("XAA IdP: login cancelled");
        }
        on_listening()?;

        let waiting = async {
            use futures::StreamExt as _;
            let mut connections = futures::stream::FuturesUnordered::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => match accepted {
                        Ok((stream, _)) => {
                            connections.push(handle_idp_callback_stream(stream, expected_state));
                        }
                        // libuv skips a connection aborted before it was
                        // accepted; any other accept failure is the server's
                        // `error` event (`:364-378`).
                        Err(error) if error.kind() == std::io::ErrorKind::ConnectionAborted => {}
                        Err(error) => anyhow::bail!("XAA IdP: callback server failed: {error}"),
                    },
                    Some(handled) = connections.next(), if !connections.is_empty() => {
                        if let Some(code) = handled? {
                            return Ok(code);
                        }
                    }
                }
            }
        };
        let timed = tokio::time::timeout(
            std::time::Duration::from_millis(IDP_LOGIN_TIMEOUT_MS),
            waiting,
        );
        let timed_out = || anyhow::anyhow!("XAA IdP: login timed out");
        match abort_signal {
            Some(signal) => tokio::select! {
                biased;
                () = signal.cancelled() => Err(anyhow::anyhow!("XAA IdP: login cancelled")),
                code = timed => code.unwrap_or_else(|_| Err(timed_out())),
            },
            None => timed.await.unwrap_or_else(|_| Err(timed_out())),
        }
    }

    /// Maps to: CC `services/mcp/xaaIdpLogin.ts:397-487` `acquireIdpIdToken`:
    /// the cached id_token if valid, otherwise the OIDC authorization code +
    /// PKCE flow (one browser pop) through the carrier's
    /// `startAuthorization` and `exchangeAuthorization`, the id_token then
    /// cached until its own `exp` (else the response's `expires_in`, else an
    /// hour).
    pub(crate) async fn acquire_idp_id_token(opts: IdpLoginOptions) -> anyhow::Result<String> {
        let idp_issuer = &opts.idp_issuer;

        if let Some(cached) = get_cached_idp_id_token(idp_issuer).filter(|token| !token.is_empty())
        {
            crate::utils::log::log_mcp_debug(
                "xaa",
                &format!("Using cached id_token for {idp_issuer}"),
            );
            return Ok(cached);
        }

        crate::utils::log::log_mcp_debug(
            "xaa",
            &format!("No cached id_token for {idp_issuer}; starting OIDC login"),
        );

        let metadata = discover_oidc(idp_issuer).await?;
        let port = match opts.callback_port {
            Some(port) => port,
            None => crate::services::mcp::oauth_port::find_available_port().await?,
        };
        let redirect_uri = crate::services::mcp::oauth_port::build_redirect_uri(Some(port));
        let state = {
            use base64::Engine as _;
            let mut bytes = [0_u8; 32];
            getrandom::fill(&mut bytes).map_err(|error| anyhow::anyhow!("{error}"))?;
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
        };
        let client_information = OAuthClientInformation {
            client_id: opts.idp_client_id.clone(),
            client_secret: opts
                .idp_client_secret
                .clone()
                .filter(|secret| !secret.is_empty()),
        };

        let (authorization_url, code_verifier) = sdk::start_authorization(
            idp_issuer,
            Some(&metadata),
            &client_information,
            &redirect_uri,
            Some("openid"),
            Some(&state),
            None,
        )?;

        // Open the browser only after the socket is actually bound, so a
        // port in use surfaces before a spurious tab has popped.
        let authorization_code =
            wait_for_callback(port, &state, opts.abort_signal.as_ref(), || {
                if let Some(on_authorization_url) = &opts.on_authorization_url {
                    on_authorization_url(authorization_url.to_string());
                }
                if !opts.skip_browser_open {
                    crate::utils::log::log_mcp_debug(
                        "xaa",
                        "Opening browser to IdP authorization endpoint",
                    );
                    // `void openBrowser(...)`: its body runs to the spawn
                    // within `onListening`, nothing awaited before it, and
                    // its result is unread. One poll of `open_browser` does
                    // the same: its gate check and the spawn come before its
                    // first await (the child's exit, left to tokio when the
                    // future is dropped; the open-gate test pins the
                    // launch). Its one `Err`, the L2 refusal, comes before
                    // the spawn and is the listener's failure
                    // (`rejectOnce(toError(e))`), not swallowed.
                    let url = authorization_url.to_string();
                    let opened = crate::utils::browser::open_browser(&url);
                    if let Some(Err(error)) = futures::FutureExt::now_or_never(opened) {
                        return Err(error);
                    }
                }
                Ok(())
            })
            .await?;

        let tokens = sdk::exchange_authorization(
            idp_issuer,
            Some(&metadata),
            &client_information,
            &authorization_code,
            &code_verifier,
            &redirect_uri,
            None,
            &IdpRequestFetch,
        )
        .await?;
        let Some(id_token) = tokens.id_token.filter(|token| !token.is_empty()) else {
            anyhow::bail!("XAA IdP: token response missing id_token (check scope=openid)");
        };

        // Prefer the id_token's own exp claim; fall back to expires_in.
        // expires_in is for the access_token and may differ from the id_token
        // lifetime. If neither is present, default to 1h.
        let expires_at = match jwt_exp(&id_token).filter(|exp| *exp != 0.0 && !exp.is_nan()) {
            Some(exp) => exp * 1000.0,
            None => now_ms() + tokens.expires_in.unwrap_or(3600.0) * 1000.0,
        };

        save_idp_id_token(idp_issuer, &id_token, expires_at)?;
        crate::utils::log::log_mcp_debug(
            "xaa",
            &format!(
                "Cached id_token for {idp_issuer} (expires {})",
                crate::utils::js_date::date_to_iso_string(expires_at)?
            ),
        );

        Ok(id_token)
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
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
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
                handle_idp_callback_stream(stream, "st").await
            };
            let (response, handled) = tokio::join!(client, server);
            assert_eq!(
                response,
                "HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n"
            );
            assert!(matches!(handled, Ok(None)), "{handled:?}");
        }

        #[tokio::test]
        async fn oidc_discovery_url_is_joined_like_official() {
            crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
            // `new URL('.well-known/openid-configuration', base)` throws
            // `Invalid URL` for an unparseable issuer; a parseable one reaches
            // the default-closed request.
            assert_eq!(
                discover_oidc("not a url").await.unwrap_err().to_string(),
                "Invalid URL"
            );
            let error = discover_oidc("https://login.example.com/tenant/v2.0")
                .await
                .expect_err("the request outlet is closed");
            assert!(
                error
                    .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>(
                    )
                    .is_some()
            );
        }

        /// The gate closed, the listener is refused before it binds: the
        /// port is held by another socket, so a bind would be `already in
        /// use` instead.
        #[tokio::test]
        async fn the_callback_listener_uses_the_default_closed_gate() {
            crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
            let holder = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = holder.local_addr().unwrap().port();
            let error = wait_for_callback(port, "expected-state", None, || Ok(()))
                .await
                .expect_err("OAuth callback listener must be default-closed");
            assert!(
                error
                    .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>(
                    )
                    .is_some(),
                "{error}"
            );
        }

        /// CC `xaaIdpLogin.ts:311-318`: an aborted signal fails the wait
        /// before the server is made — before the gate as well — and
        /// `on_listening` never runs. The port is held by another socket,
        /// so a bind would be `already in use` instead.
        #[test]
        fn an_aborted_signal_fails_the_wait_before_the_server_is_made() {
            let _lock = crate::utils::test_env::TEST_ENV_LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let handle = crate::services::mcp::auth::McpOAuthAbortHandle::new();
            handle.abort();
            let holder = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = holder.local_addr().unwrap().port();
            let wait = || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(wait_for_callback(
                        port,
                        "state",
                        Some(&handle.signal()),
                        || panic!("on_listening ran"),
                    ))
                    .unwrap_err()
                    .to_string()
            };

            crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
            assert_eq!(wait(), "XAA IdP: login cancelled");
            let _server = crate::utils::test_env::FakeOAuthServer::start();
            assert_eq!(wait(), "XAA IdP: login cancelled");
        }

        /// CC `xaaIdpLogin.ts:388-393`: the wait is given five minutes — on a
        /// paused clock, which runs ahead while nothing arrives — and then
        /// fails as `XAA IdP: login timed out`.
        #[test]
        fn the_wait_times_out_after_five_minutes() {
            let _lock = crate::utils::test_env::TEST_ENV_LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let _server = crate::utils::test_env::FakeOAuthServer::start();

            let (error, waited) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .start_paused(true)
                .build()
                .unwrap()
                .block_on(async {
                    let started = tokio::time::Instant::now();
                    let error = wait_for_callback(0, "state", None, || Ok(()))
                        .await
                        .unwrap_err();
                    (error, started.elapsed())
                });

            assert_eq!(error.to_string(), "XAA IdP: login timed out");
            let five_minutes = std::time::Duration::from_secs(5 * 60);
            assert!(
                waited >= five_minutes && waited < five_minutes + std::time::Duration::from_secs(1),
                "{waited:?}"
            );
        }
    }
}

pub(crate) use runtime::{acquire_idp_id_token, discover_oidc};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::secure_storage::plain_text_storage::get_storage_file_name;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn with_temp_config_home(test: impl FnOnce(&std::path::Path)) {
        let dir = std::env::temp_dir().join(format!(
            "cometix-xaa-idp-login-test-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _config_home = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &dir);
        test(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn fake_jwt_with_exp(exp: i64) -> String {
        fn b64url(input: &[u8]) -> String {
            const TABLE: &[u8; 64] =
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
            let mut out = String::new();
            for chunk in input.chunks(3) {
                let b0 = chunk[0];
                let b1 = *chunk.get(1).unwrap_or(&0);
                let b2 = *chunk.get(2).unwrap_or(&0);
                out.push(TABLE[(b0 >> 2) as usize] as char);
                out.push(TABLE[(((b0 & 0b0000_0011) << 4) | (b1 >> 4)) as usize] as char);
                if chunk.len() > 1 {
                    out.push(TABLE[(((b1 & 0b0000_1111) << 2) | (b2 >> 6)) as usize] as char);
                }
                if chunk.len() > 2 {
                    out.push(TABLE[(b2 & 0b0011_1111) as usize] as char);
                }
            }
            out
        }
        format!(
            "{}.{}.sig",
            b64url(br#"{"alg":"none"}"#),
            b64url(format!(r#"{{"exp":{exp}}}"#).as_bytes())
        )
    }

    #[test]
    fn issuer_key_jwt_parsing_and_default_closed_cache_write_match_contract() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        with_temp_config_home(|home| {
            let future_exp = chrono::Utc::now().timestamp() + 3600;
            let jwt = fake_jwt_with_exp(future_exp);
            let credentials_path = home.join(get_storage_file_name());
            let original = br#"{"other":"preserved"}"#;
            std::fs::write(&credentials_path, original).unwrap();
            let error = save_idp_id_token_from_jwt("https://IDP.example.com/tenant/", &jwt)
                .expect_err("IdP token cache write must be default-closed");
            assert!(
                error
                    .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>(
                    )
                    .is_some()
            );
            assert_eq!(std::fs::read(&credentials_path).unwrap(), original);
            // The other writes too, with entries there to clear.
            let key = issuer_key("https://idp.example.com/tenant");
            let entries = serde_json::json!({
                "mcpXaaIdp": {key.clone(): {"idToken": "t", "expiresAt": 1}},
                "mcpXaaIdpConfig": {key: {"clientSecret": "s"}},
            })
            .to_string();
            std::fs::write(&credentials_path, &entries).unwrap();
            for error in [
                clear_idp_id_token("https://idp.example.com/tenant").unwrap_err(),
                clear_idp_client_secret("https://idp.example.com/tenant").unwrap_err(),
                save_idp_client_secret("https://idp.example.com/tenant", "new").unwrap_err(),
            ] {
                assert!(
                    error
                        .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>()
                        .is_some(),
                    "{error}"
                );
            }
            assert_eq!(std::fs::read_to_string(&credentials_path).unwrap(), entries);
            assert_eq!(jwt_exp(&jwt), Some(future_exp as f64));
            assert_eq!(
                issuer_key("https://IDP.example.com/tenant/"),
                "https://idp.example.com/tenant".to_string()
            );
            // Node 24 values: `tests/fixtures/oracles/generators/j6b_url_sites_oracle.mjs`.
            for line in
                include_str!("../../../tests/fixtures/oracles/j6b-url-sites-2.1.88/cases.jsonl")
                    .lines()
            {
                let case: Value = serde_json::from_str(line).unwrap();
                assert_eq!(
                    issuer_key(case["u"].as_str().unwrap()),
                    case["ik"].as_str().unwrap(),
                    "{line}"
                );
            }

            std::fs::write(
                &credentials_path,
                serde_json::json!({
                    "mcpXaaIdp": {
                        issuer_key("https://idp.example.com/tenant"): {
                            "idToken": jwt,
                            "expiresAt": future_exp * 1000
                        }
                    }
                })
                .to_string(),
            )
            .unwrap();
            assert_eq!(
                get_cached_idp_id_token("https://idp.example.com/tenant"),
                Some(jwt)
            );
        });
    }

    /// CC `xaaIdpLogin.ts:252-263`: the payload as Node's lenient base64url
    /// decodes it, and `typeof payload.exp === 'number'`.
    #[test]
    fn the_exp_claim_is_read_as_jwt_exp_reads_it() {
        // A fraction is a number too.
        assert_eq!(jwt_exp("a.eyJleHAiOjEuNX0.c"), Some(1.5));
        // Padded, as a strict unpadded decoder would refuse.
        assert_eq!(jwt_exp("a.eyJleHAiOjF9==.c"), Some(1.0));
        assert_eq!(jwt_exp("a.eyJleHAiOiIxIn0.c"), None);
        assert_eq!(jwt_exp("a.b"), None);
    }

    /// Both slot writes are one store section from the read (PORTING.md
    /// A7): started while another write of the store is under way, each
    /// waits for it and keeps it.
    #[test]
    fn the_slot_writes_wait_for_another_write_of_the_store() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _server = FakeOAuthServer::start();
        let issuer = "https://idp.example.com/tenant";
        let key = issuer_key(issuer);

        let saved = crate::utils::secure_storage::write_while_store_section_held(1, move || {
            save_idp_client_secret(issuer, "secret").unwrap();
        });
        assert_eq!(saved.sections, 1);
        let saved = saved.store.unwrap();
        assert_eq!(saved["held"], true);
        assert_eq!(saved["mcpXaaIdpConfig"][&key]["clientSecret"], "secret");

        {
            let _section = crate::utils::secure_storage::enter_store_section();
            crate::utils::secure_storage::get_secure_storage()
                .update(
                    &serde_json::json!({"mcpXaaIdpConfig": {key.clone(): {"clientSecret": "s"}}}),
                )
                .unwrap();
        }
        let cleared = crate::utils::secure_storage::write_while_store_section_held(1, move || {
            clear_idp_client_secret(issuer).unwrap();
        });
        assert_eq!(cleared.sections, 1);
        let cleared = cleared.store.unwrap();
        assert_eq!(cleared["held"], true);
        assert_eq!(cleared["mcpXaaIdpConfig"].get(&key), None);
    }

    use crate::utils::test_env::FakeOAuthServer;

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    fn idp_issuer(server: &FakeOAuthServer) -> String {
        format!("{}/idp", server.base_url())
    }

    fn idp_metadata(issuer: &str) -> Value {
        serde_json::json!({
            "issuer": issuer,
            "authorization_endpoint": format!("{issuer}/authorize"),
            "token_endpoint": format!("{issuer}/token"),
            "jwks_uri": format!("{issuer}/jwks"),
            "response_types_supported": ["code"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["RS256"],
            "code_challenge_methods_supported": ["S256"],
        })
    }

    /// The TLS stand-in as the IdP at `{base}/idp`: its OIDC discovery and a
    /// token endpoint issuing an id_token whose `exp` is `exp`.
    fn serve_idp(server: &FakeOAuthServer, exp: i64) {
        let issuer = idp_issuer(server);
        server.respond(
            "GET /idp/.well-known/openid-configuration",
            200,
            idp_metadata(&issuer).to_string(),
        );
        server.respond(
            "POST /idp/token",
            200,
            serde_json::json!({
                "access_token": "idp-at",
                "token_type": "Bearer",
                "id_token": fake_jwt_with_exp(exp),
                "expires_in": 3600,
            })
            .to_string(),
        );
    }

    fn query_param(url: &url::Url, key: &str) -> Option<String> {
        url.query_pairs()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.into_owned())
    }

    struct Login {
        result: anyhow::Result<String>,
        authorization_url: Option<url::Url>,
        /// The callback server's whole answers, in order.
        pages: Vec<String>,
    }

    /// One `acquireIdpIdToken` of a confidential client, the browser played
    /// by `browser`: given the authorization URL, the request targets it
    /// sends to the callback server, one after another, each on a
    /// connection of its own.
    fn login(
        server: &FakeOAuthServer,
        callback_port: Option<u16>,
        browser: impl Fn(&url::Url) -> Vec<String> + Send + Sync + 'static,
    ) -> Login {
        login_with(
            server,
            IdpLoginOptions {
                idp_client_secret: Some("idp-secret".to_string()),
                callback_port,
                skip_browser_open: true,
                ..IdpLoginOptions::default()
            },
            browser,
        )
    }

    /// [`login`] with the given options (the issuer, the client id and the
    /// URL callback are the stand-in's).
    fn login_with(
        server: &FakeOAuthServer,
        options: IdpLoginOptions,
        browser: impl Fn(&url::Url) -> Vec<String> + Send + Sync + 'static,
    ) -> Login {
        let seen = Arc::new(std::sync::Mutex::new(None::<url::Url>));
        let visit = Arc::new(std::sync::Mutex::new(
            None::<std::thread::JoinHandle<Vec<String>>>,
        ));
        let on_authorization_url: XaaAuthorizationUrlCallback = {
            let seen = Arc::clone(&seen);
            let visit = Arc::clone(&visit);
            Arc::new(move |url: String| {
                let url = url::Url::parse(&url).unwrap();
                *seen.lock().unwrap() = Some(url.clone());
                let targets = browser(&url);
                let port = url::Url::parse(&query_param(&url, "redirect_uri").unwrap())
                    .unwrap()
                    .port()
                    .unwrap();
                *visit.lock().unwrap() = Some(std::thread::spawn(move || {
                    use std::io::{Read as _, Write as _};
                    targets
                        .into_iter()
                        .map(|target| {
                            let mut stream =
                                std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                            stream
                                .write_all(
                                    format!(
                                        "GET {target} HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n"
                                    )
                                    .as_bytes(),
                                )
                                .unwrap();
                            let mut page = String::new();
                            let _ = stream.read_to_string(&mut page);
                            page
                        })
                        .collect()
                }));
            })
        };
        let result = block_on(acquire_idp_id_token(IdpLoginOptions {
            idp_issuer: idp_issuer(server),
            idp_client_id: "idp client".to_string(),
            on_authorization_url: Some(on_authorization_url),
            ..options
        }));
        let pages = visit
            .lock()
            .unwrap()
            .take()
            .map(|thread| thread.join().unwrap())
            .unwrap_or_default();
        Login {
            result,
            authorization_url: seen.lock().unwrap().clone(),
            pages,
        }
    }

    fn redirect(code: &'static str) -> impl Fn(&url::Url) -> Vec<String> {
        move |url| {
            vec![format!(
                "/callback?code={code}&state={}",
                query_param(url, "state").unwrap()
            )]
        }
    }

    /// The MCP debug lines logged from now on.
    fn capture_mcp_debug() -> Arc<std::sync::Mutex<Vec<String>>> {
        let lines = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = Arc::clone(&lines);
        crate::utils::log::attach_error_log_sink(crate::utils::log::ErrorLogSink {
            log_error: Arc::new(|_| Ok(())),
            log_mcp_error: Arc::new(|_, _| Ok(())),
            log_mcp_debug: Arc::new(move |_, message| {
                recorded.lock().unwrap().push(message.to_string());
                Ok(())
            }),
            get_errors_path: Arc::new(|| Err(std::io::ErrorKind::Unsupported.into())),
            get_mcp_logs_path: Arc::new(|_| Err(std::io::ErrorKind::Unsupported.into())),
        })
        .unwrap();
        lines
    }

    fn stored(server: &FakeOAuthServer) -> Value {
        serde_json::from_str(
            &std::fs::read_to_string(server.config_home().join(get_storage_file_name()))
                .unwrap_or_else(|_| "{}".to_string()),
        )
        .unwrap()
    }

    /// CC `xaaIdpLogin.ts:397-487`, the gate open against the TLS stand-in:
    /// the OIDC discovery, the SDK's authorization URL (PKCE, the state,
    /// `scope=openid`, no resource), the redirect answered with the success
    /// page, the code exchanged with the verifier (the secret in the body:
    /// no methods advertised), the id_token cached until its `exp`; the next
    /// call takes it from the cache.
    #[test]
    fn an_idp_login_caches_the_id_token_until_its_exp() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let debug = capture_mcp_debug();
        let server = FakeOAuthServer::start_tls();
        let exp = chrono::Utc::now().timestamp() + 7200;
        serve_idp(&server, exp);
        let issuer = idp_issuer(&server);

        let first = login(&server, None, redirect("code-1"));

        let id_token = first.result.unwrap();
        assert_eq!(id_token, fake_jwt_with_exp(exp));
        let url = first.authorization_url.unwrap();
        assert_eq!(
            url.as_str().split('?').next(),
            Some(&*format!("{issuer}/authorize"))
        );
        assert_eq!(query_param(&url, "response_type").as_deref(), Some("code"));
        assert_eq!(
            query_param(&url, "client_id").as_deref(),
            Some("idp client")
        );
        assert_eq!(
            query_param(&url, "code_challenge_method").as_deref(),
            Some("S256")
        );
        assert_eq!(query_param(&url, "scope").as_deref(), Some("openid"));
        assert_eq!(query_param(&url, "resource"), None);
        // `randomBytes(32).toString('base64url')`: 43 characters, unpadded.
        let state = query_param(&url, "state").unwrap();
        assert_eq!(state.len(), 43, "{state}");
        assert!(
            state
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
            "{state}"
        );
        let redirect_uri = query_param(&url, "redirect_uri").unwrap();
        assert!(
            first.pages[0].starts_with("HTTP/1.1 200 OK\r\n"),
            "{:?}",
            first.pages
        );
        assert!(first.pages[0].contains("Content-Type: text/html\r\n"));
        assert!(first.pages[0].ends_with(
            "<html><body><h3>IdP login complete — you can close this window.</h3></body></html>"
        ));

        let requests = server.requests();
        assert_eq!(
            requests
                .iter()
                .map(|request| format!("{} {}", request.method, request.path))
                .collect::<Vec<_>>(),
            [
                "GET /idp/.well-known/openid-configuration",
                "POST /idp/token"
            ]
        );
        assert_eq!(requests[0].header("accept"), Some("application/json"));
        assert_eq!(requests[1].header("accept"), Some("application/json"));
        let form = url::form_urlencoded::parse(requests[1].body.as_bytes())
            .into_owned()
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(form["grant_type"], "authorization_code");
        assert_eq!(form["code"], "code-1");
        assert_eq!(form["redirect_uri"], redirect_uri);
        assert_eq!(form["client_id"], "idp client");
        assert_eq!(form["client_secret"], "idp-secret");
        assert_eq!(
            query_param(&url, "code_challenge").unwrap(),
            crate::utils::mcp_sdk::client::auth::pkce_code_challenge(&form["code_verifier"])
        );
        assert_eq!(
            stored(&server)["mcpXaaIdp"][issuer_key(&issuer)],
            serde_json::json!({"idToken": id_token, "expiresAt": exp * 1000})
        );

        let second = login(&server, None, |_| panic!("no browser for a cached token"));
        assert_eq!(second.result.unwrap(), id_token);
        assert_eq!(server.requests().len(), 2);
        let debug = debug.lock().unwrap().clone();
        for line in [
            format!("No cached id_token for {issuer}; starting OIDC login"),
            format!(
                "Cached id_token for {issuer} (expires {})",
                crate::utils::js_date::date_to_iso_string(exp as f64 * 1000.0).unwrap()
            ),
            format!("Using cached id_token for {issuer}"),
        ] {
            assert!(debug.contains(&line), "{line} in {debug:#?}");
        }
    }

    /// CC `xaaIdpLogin.ts:321-361`: an `error` redirect (no state asked of
    /// it), another state (a repeated one included: an array is never the
    /// flow's string) and a missing code each get their 400 page and fail
    /// the login; nothing is exchanged or cached. The error page's
    /// `&lt;b&gt;` is the escaping deviation's (`sanitize_html`); js-xss
    /// keeps `<b>`.
    #[test]
    fn a_wrong_redirect_fails_the_idp_login_with_its_page() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        serve_idp(&server, chrono::Utc::now().timestamp() + 7200);
        type Visit = Box<dyn Fn(&url::Url) -> Vec<String> + Send + Sync>;
        let cases: Vec<(Visit, &str, &str)> = vec![
            (
                Box::new(|_| {
                    vec![
                        "/callback?error=access_denied&error_description=%3Cb%3Eno%3C%2Fb%3E"
                            .to_string(),
                    ]
                }),
                "XAA IdP: access_denied — <b>no</b>",
                "<html><body><h3>IdP login failed</h3><p>access_denied</p><p>&lt;b&gt;no&lt;/b&gt;</p></body></html>",
            ),
            (
                Box::new(|_| vec!["/callback?code=c&state=forged".to_string()]),
                "XAA IdP: state mismatch (possible CSRF)",
                "<html><body><h3>State mismatch</h3></body></html>",
            ),
            (
                Box::new(|url| {
                    let state = query_param(url, "state").unwrap();
                    vec![format!("/callback?code=c&state={state}&state={state}")]
                }),
                "XAA IdP: state mismatch (possible CSRF)",
                "<html><body><h3>State mismatch</h3></body></html>",
            ),
            (
                Box::new(|url| {
                    vec![format!(
                        "/callback?state={}",
                        query_param(url, "state").unwrap()
                    )]
                }),
                "XAA IdP: callback missing code",
                "<html><body><h3>Missing code</h3></body></html>",
            ),
        ];
        for (visit, message, page) in cases {
            let login = login(&server, None, visit);

            assert_eq!(login.result.unwrap_err().to_string(), message);
            assert!(login.pages[0].starts_with("HTTP/1.1 400 Bad Request\r\n"));
            assert!(login.pages[0].ends_with(page), "{}", login.pages[0]);
        }
        assert!(
            !server
                .requests()
                .iter()
                .any(|request| request.path == "/idp/token")
        );
        assert_eq!(stored(&server).get("mcpXaaIdp"), None);
    }

    /// CC `xaaIdpLogin.ts:322-326`: a request that is not `/callback` gets an
    /// empty 404 and the login goes on waiting for the redirect.
    #[test]
    fn a_request_that_is_not_the_callback_is_a_404() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        serve_idp(&server, chrono::Utc::now().timestamp() + 7200);

        let login = login(&server, None, |url| {
            vec![
                "/favicon.ico".to_string(),
                format!(
                    "/callback?code=code-1&state={}",
                    query_param(url, "state").unwrap()
                ),
            ]
        });

        login.result.unwrap();
        assert!(login.pages[0].starts_with("HTTP/1.1 404 Not Found\r\n"));
        assert!(
            !login.pages[0].contains("Content-Type"),
            "{}",
            login.pages[0]
        );
        assert!(login.pages[0].ends_with("Content-Length: 0\r\n\r\n"));
        assert!(login.pages[1].starts_with("HTTP/1.1 200 OK\r\n"));
    }

    /// CC `xaaIdpLogin.ts:364-378`: a configured callback port another
    /// process holds fails the login with the hint — before the URL is
    /// handed over or the browser opened.
    #[test]
    fn a_callback_port_in_use_fails_before_the_url_is_handed_over() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        serve_idp(&server, chrono::Utc::now().timestamp() + 7200);
        let holder = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = holder.local_addr().unwrap().port();

        let login = login_with(
            &server,
            IdpLoginOptions {
                callback_port: Some(port),
                ..IdpLoginOptions::default()
            },
            |_| panic!("the URL was handed over"),
        );

        let find_cmd = if cfg!(target_os = "windows") {
            format!("netstat -ano | findstr :{port}")
        } else {
            format!("lsof -ti:{port} -sTCP:LISTEN")
        };
        assert_eq!(
            login.result.unwrap_err().to_string(),
            format!(
                "XAA IdP: callback port {port} is already in use. Run `{find_cmd}` to find the holder."
            )
        );
        assert!(login.authorization_url.is_none());
        assert!(crate::utils::browser::launched_for_test().is_empty());
    }

    /// CC `xaaIdpLogin.ts:442-449`: once the socket is bound the URL is
    /// handed over, then `Opening browser to IdP authorization endpoint` is
    /// logged and the browser launched at the same URL (test builds record
    /// the launch), not waited on; the login goes on to the redirect.
    #[test]
    fn the_browser_is_opened_at_the_authorization_url_once_the_socket_is_bound() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let debug = capture_mcp_debug();
        let server = FakeOAuthServer::start_tls();
        serve_idp(&server, chrono::Utc::now().timestamp() + 7200);

        let login = login_with(&server, IdpLoginOptions::default(), redirect("code-1"));

        login.result.unwrap();
        let launched = crate::utils::browser::launched_for_test();
        assert_eq!(launched.len(), 1, "{launched:?}");
        assert_eq!(
            launched[0].last().unwrap().to_string_lossy(),
            login.authorization_url.unwrap().as_str()
        );
        assert!(
            debug
                .lock()
                .unwrap()
                .contains(&"Opening browser to IdP authorization endpoint".to_string())
        );
    }

    /// CC `xaaIdpLogin.ts:418-421` and the SDK's `selectClientAuthMethod`: a
    /// public client (no secret) sends its id in the body and no secret; a
    /// confidential one sends HTTP Basic when the IdP advertises only
    /// `client_secret_basic`.
    #[test]
    fn the_code_is_exchanged_as_the_client_authenticates() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        serve_idp(&server, chrono::Utc::now().timestamp() + 7200);
        let issuer = idp_issuer(&server);
        let token_request = |server: &FakeOAuthServer| {
            server
                .requests()
                .into_iter()
                .rfind(|request| request.path == "/idp/token")
                .unwrap()
        };

        login_with(
            &server,
            IdpLoginOptions {
                skip_browser_open: true,
                ..IdpLoginOptions::default()
            },
            redirect("code-1"),
        )
        .result
        .unwrap();
        let request = token_request(&server);
        let form = url::form_urlencoded::parse(request.body.as_bytes())
            .into_owned()
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(form["client_id"], "idp client");
        assert!(!form.contains_key("client_secret"), "{form:?}");
        assert_eq!(request.header("authorization"), None);

        clear_idp_id_token(&issuer).unwrap();
        let mut metadata = idp_metadata(&issuer);
        metadata["token_endpoint_auth_methods_supported"] =
            serde_json::json!(["client_secret_basic"]);
        server.respond(
            "GET /idp/.well-known/openid-configuration",
            200,
            metadata.to_string(),
        );
        login(&server, None, redirect("code-2")).result.unwrap();
        let request = token_request(&server);
        let form = url::form_urlencoded::parse(request.body.as_bytes())
            .into_owned()
            .collect::<std::collections::BTreeMap<_, _>>();
        assert!(!form.contains_key("client_id"), "{form:?}");
        assert!(!form.contains_key("client_secret"), "{form:?}");
        use base64::Engine as _;
        assert_eq!(
            request.header("authorization"),
            Some(&*format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode("idp client:idp-secret")
            ))
        );
    }

    /// The SDK's `OAuthTokensSchema.parse` failing a 200 response fails the
    /// login with zod's issue (named here), never the response's tokens.
    #[test]
    fn a_token_response_the_schema_refuses_keeps_its_tokens_out_of_the_error() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        serve_idp(&server, chrono::Utc::now().timestamp() + 7200);
        server.respond(
            "POST /idp/token",
            200,
            r#"{"access_token":"SECRET-AT","id_token":"SECRET-IDT","expires_in":3600}"#,
        );

        let error = login(&server, None, redirect("code-1"))
            .result
            .unwrap_err()
            .to_string();

        assert!(error.contains("token_type"), "{error}");
        assert!(!error.contains("SECRET"), "{error}");
    }

    /// CC `xaaIdpLogin.ts:217-226`: discovery reads the body with
    /// `res.json()` in a try, so a body that cannot be read — the connection
    /// closing short of its length — is reported as non-JSON.
    #[test]
    fn an_oidc_discovery_body_that_cannot_be_read_is_not_json_like_official() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(true);
        crate::utils::tls_provider::install_crypto_provider();
        let error = block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let issuer = format!("http://{}/idp", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0_u8; 4096];
                let _ = socket.read(&mut request).await.unwrap();
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{\"iss")
                    .await
                    .unwrap();
            });
            let error = discover_oidc(&issuer).await.unwrap_err();
            server.await.unwrap();
            (issuer, error.to_string())
        });
        assert_eq!(
            error.1,
            format!(
                "XAA IdP: OIDC discovery returned non-JSON at {}/.well-known/openid-configuration (captive portal or proxy?)",
                error.0
            )
        );
    }

    /// CC `xaaIdpLogin.ts:196-237`: the discovery URL is appended to the
    /// issuer's path; a failing status, a body that is not JSON, one the
    /// OIDC schema refuses and a non-HTTPS token endpoint each fail it.
    #[test]
    fn oidc_discovery_refuses_what_cc_refuses() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        let issuer = idp_issuer(&server);
        let url = format!("{issuer}/.well-known/openid-configuration");
        let discover = || block_on(discover_oidc(&issuer)).map_err(|error| error.to_string());

        server.respond("GET /idp/.well-known/openid-configuration", 404, "");
        assert_eq!(
            discover().unwrap_err(),
            format!("XAA IdP: OIDC discovery failed: HTTP 404 at {url}")
        );
        server.respond(
            "GET /idp/.well-known/openid-configuration",
            200,
            "<html>portal</html>",
        );
        assert_eq!(
            discover().unwrap_err(),
            format!(
                "XAA IdP: OIDC discovery returned non-JSON at {url} (captive portal or proxy?)"
            )
        );
        let mut metadata = idp_metadata(&issuer);
        metadata.as_object_mut().unwrap().remove("jwks_uri");
        server.respond(
            "GET /idp/.well-known/openid-configuration",
            200,
            metadata.to_string(),
        );
        assert!(
            discover()
                .unwrap_err()
                .starts_with("XAA IdP: invalid OIDC metadata: "),
        );
        let mut metadata = idp_metadata(&issuer);
        metadata["token_endpoint"] = "http://127.0.0.1:9/token".into();
        server.respond(
            "GET /idp/.well-known/openid-configuration",
            200,
            metadata.to_string(),
        );
        assert_eq!(
            discover().unwrap_err(),
            "XAA IdP: refusing non-HTTPS token endpoint: http://127.0.0.1:9/token"
        );
        // `parsed.data.token_endpoint` is zod's output: `z.url()` writes the
        // value back as its href.
        metadata["token_endpoint"] = "HTTP://LocalHost:80/a/../token".into();
        server.respond(
            "GET /idp/.well-known/openid-configuration",
            200,
            metadata.to_string(),
        );
        assert_eq!(
            discover().unwrap_err(),
            "XAA IdP: refusing non-HTTPS token endpoint: http://localhost/token"
        );
        // `res.json()` is `JSON.parse`, which takes a lone surrogate escape
        // (in a key the schema strips) that serde refuses.
        let body = idp_metadata(&issuer).to_string();
        server.respond(
            "GET /idp/.well-known/openid-configuration",
            200,
            format!(r#"{{"note":"\ud800",{}"#, &body[1..]),
        );
        let metadata = discover().unwrap();
        assert_eq!(metadata.token_endpoint, format!("{issuer}/token"));
        assert_eq!(metadata.raw.get("note"), None);
    }

    /// CC `xaaIdpLogin.ts:208-211`, `:459-464`: an IdP request is given 30 s
    /// — on a paused clock, which runs ahead while the stand-in's answer is
    /// on its way, so the discovery runs out — and fails with the timeout's
    /// `TimeoutError`.
    #[test]
    fn an_idp_request_past_thirty_seconds_times_out() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        serve_idp(&server, chrono::Utc::now().timestamp() + 7200);
        let issuer = idp_issuer(&server);

        let (error, waited) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(async {
                let started = tokio::time::Instant::now();
                let error = discover_oidc(&issuer).await.unwrap_err();
                (error, started.elapsed())
            });

        assert_eq!(
            error.to_string(),
            "The operation was aborted due to timeout"
        );
        let thirty_seconds = std::time::Duration::from_secs(30);
        assert!(
            waited >= thirty_seconds && waited < thirty_seconds + std::time::Duration::from_secs(1),
            "{waited:?}"
        );
    }

    /// CC `xaaIdpLogin.ts:466-480`: a token response without an id_token
    /// fails the login, and one whose id_token has no `exp` is cached for the
    /// response's `expires_in`.
    #[test]
    fn the_id_token_comes_from_the_token_response_and_its_lifetime_from_exp_or_expires_in() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start_tls();
        serve_idp(&server, 0);
        let issuer = idp_issuer(&server);

        server.respond(
            "POST /idp/token",
            200,
            r#"{"access_token":"idp-at","token_type":"Bearer"}"#,
        );
        assert_eq!(
            login(&server, None, redirect("code-1"))
                .result
                .unwrap_err()
                .to_string(),
            "XAA IdP: token response missing id_token (check scope=openid)"
        );
        assert_eq!(stored(&server).get("mcpXaaIdp"), None);

        // `{"alg":"none"}` / `{"sub":"u"}`: no `exp`.
        server.respond(
            "POST /idp/token",
            200,
            serde_json::json!({
                "access_token": "idp-at",
                "token_type": "Bearer",
                "id_token": "eyJhbGciOiJub25lIn0.eyJzdWIiOiJ1In0.sig",
                "expires_in": 120,
            })
            .to_string(),
        );
        let before = chrono::Utc::now().timestamp_millis();
        login(&server, None, redirect("code-2")).result.unwrap();
        let expires_at = stored(&server)["mcpXaaIdp"][issuer_key(&issuer)]["expiresAt"]
            .as_i64()
            .unwrap();
        assert!(
            expires_at >= before + 120_000
                && expires_at <= chrono::Utc::now().timestamp_millis() + 120_000,
            "{expires_at}"
        );

        // `expFromJwt ? …`: an `exp` of 0 is falsy, so `expires_in` again.
        clear_idp_id_token(&issuer).unwrap();
        server.respond(
            "POST /idp/token",
            200,
            serde_json::json!({
                "access_token": "idp-at",
                "token_type": "Bearer",
                "id_token": fake_jwt_with_exp(0),
                "expires_in": 120,
            })
            .to_string(),
        );
        let before = chrono::Utc::now().timestamp_millis();
        login(&server, None, redirect("code-3")).result.unwrap();
        let expires_at = stored(&server)["mcpXaaIdp"][issuer_key(&issuer)]["expiresAt"]
            .as_i64()
            .unwrap();
        assert!(expires_at >= before + 120_000, "{expires_at}");
    }

    /// CC `xaaIdpLogin.ts:99-194`, the gate open: an entry without a numeric
    /// `expiresAt` is NaN to JS and so not expiring; a save keeps the other
    /// keys where they were, and a clear keeps the order of the rest.
    #[test]
    fn the_cache_helpers_read_and_write_as_the_spread_does() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = FakeOAuthServer::start();
        let store = server.config_home().join(get_storage_file_name());
        let key = issuer_key("https://idp.example");
        std::fs::write(
            &store,
            serde_json::json!({
                "mcpXaaIdp": {
                    "a": {"idToken": "x", "expiresAt": 0},
                    key.clone(): {"idToken": "t"},
                    "m": {"idToken": "w", "expiresAt": 0},
                    "z": {"idToken": "y", "expiresAt": 0},
                },
                "other": 1,
            })
            .to_string(),
        )
        .unwrap();

        assert_eq!(
            get_cached_idp_id_token("https://idp.example").as_deref(),
            Some("t")
        );

        save_idp_id_token_from_jwt("https://idp.example", &fake_jwt_with_exp(4_000_000_000))
            .unwrap();
        let text = std::fs::read_to_string(&store).unwrap();
        let positions = [
            "\"a\"",
            &format!("\"{key}\""),
            "\"m\"",
            "\"z\"",
            "\"other\"",
        ]
        .map(|needle| text.find(needle).unwrap());
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{text}");

        // A swap-remove would move `z` into the cleared key's place.
        clear_idp_id_token("https://idp.example").unwrap();
        let text = std::fs::read_to_string(&store).unwrap();
        assert!(!text.contains(&key), "{text}");
        let positions = ["\"a\"", "\"m\"", "\"z\""].map(|needle| text.find(needle).unwrap());
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{text}");
    }

    #[test]
    fn xaa_gate_uses_official_env_truthy_value_semantics() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _enabled = EnvVarGuard::set(CLAUDE_CODE_ENABLE_XAA, "yes");
        assert!(is_xaa_enabled());
        drop(_enabled);
        let _disabled = EnvVarGuard::set(CLAUDE_CODE_ENABLE_XAA, "0");
        assert!(!is_xaa_enabled());
    }
}
