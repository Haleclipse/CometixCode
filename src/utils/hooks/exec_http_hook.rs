//! HTTP hook execution.
//! Maps to: CC `utils/hooks/execHttpHook.ts`.
//!
//! This module owns HTTP hook policy checks, header interpolation, where the
//! SSRF guard applies, timeout handling, and response shaping. It deliberately
//! stays out of hook matching/orchestration; callers decide when an HTTP hook
//! should run.

use super::ssrf_guard::{SsrfGuardError, ssrf_guarded_lookup};
use crate::schemas::hooks::HttpHook;
use crate::utils::debug::DebugLogLevel;
use crate::utils::settings::SettingsJson;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use std::collections::HashSet;
use std::time::Duration;

/// Maps to: CC `DEFAULT_HTTP_HOOK_TIMEOUT_MS`.
pub const DEFAULT_HTTP_HOOK_TIMEOUT_MS: u64 = 10 * 60 * 1_000;

/// Maps to: CC `getHttpHookPolicy()` return shape.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HttpHookPolicy {
    pub allowed_urls: Option<Vec<String>>,
    pub allowed_env_vars: Option<Vec<String>>,
}

/// Maps to: CC `execHttpHook(...)` return value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecHttpHookResult {
    pub ok: bool,
    pub status_code: Option<u16>,
    pub body: String,
    pub error: Option<String>,
    pub aborted: bool,
}

/// Maps to: CC `getHttpHookPolicy()`.
pub fn get_http_hook_policy_from_settings(settings: &SettingsJson) -> HttpHookPolicy {
    HttpHookPolicy {
        allowed_urls: settings.allowed_http_hook_urls.clone(),
        allowed_env_vars: settings.http_hook_allowed_env_vars.clone(),
    }
}

/// Maps to: CC `urlMatchesPattern(url, pattern)`.
pub fn url_matches_pattern(url: &str, pattern: &str) -> bool {
    let regex = format!("^{}$", regex::escape(pattern).replace("\\*", ".*"));
    regex::Regex::new(&regex)
        .map(|regex| regex.is_match(url))
        .unwrap_or(false)
}

/// Maps to: CC `sanitizeHeaderValue(value)`.
pub fn sanitize_header_value(value: &str) -> String {
    value
        .chars()
        .filter(|ch| !matches!(ch, '\r' | '\n' | '\0'))
        .collect()
}

fn is_env_var_start(ch: u8) -> bool {
    ch == b'_' || ch.is_ascii_uppercase()
}

fn is_env_var_continue(ch: u8) -> bool {
    ch == b'_' || ch.is_ascii_uppercase() || ch.is_ascii_digit()
}

fn push_env_var(
    output: &mut String,
    name: &str,
    allowed_env_vars: &HashSet<String>,
    get_env: &impl Fn(&str) -> Option<String>,
) {
    if allowed_env_vars.contains(name) {
        output.push_str(&get_env(name).unwrap_or_default());
        return;
    }
    crate::utils::debug::log_for_debugging_with_level(
        &format!("Hooks: env var ${name} not in allowedEnvVars, skipping interpolation"),
        DebugLogLevel::Warn,
    );
}

/// Testable form of CC `interpolateEnvVars(...)`.
pub fn interpolate_env_vars_with(
    value: &str,
    allowed_env_vars: &HashSet<String>,
    get_env: impl Fn(&str) -> Option<String>,
) -> String {
    let bytes = value.as_bytes();
    let mut output = String::new();
    let mut index = 0;

    while index < bytes.len() {
        if bytes[index] != b'$' {
            // `$` is ASCII, so the run up to it ends on a char boundary.
            let end = value[index..]
                .find('$')
                .map_or(bytes.len(), |offset| index + offset);
            output.push_str(&value[index..end]);
            index = end;
            continue;
        }

        if index + 1 < bytes.len() && bytes[index + 1] == b'{' {
            let name_start = index + 2;
            if name_start < bytes.len() && is_env_var_start(bytes[name_start]) {
                let mut name_end = name_start + 1;
                while name_end < bytes.len() && is_env_var_continue(bytes[name_end]) {
                    name_end += 1;
                }
                if name_end < bytes.len() && bytes[name_end] == b'}' {
                    let name = &value[name_start..name_end];
                    push_env_var(&mut output, name, allowed_env_vars, &get_env);
                    index = name_end + 1;
                    continue;
                }
            }
        } else if index + 1 < bytes.len() && is_env_var_start(bytes[index + 1]) {
            let name_start = index + 1;
            let mut name_end = name_start + 1;
            while name_end < bytes.len() && is_env_var_continue(bytes[name_end]) {
                name_end += 1;
            }
            let name = &value[name_start..name_end];
            push_env_var(&mut output, name, allowed_env_vars, &get_env);
            index = name_end;
            continue;
        }

        output.push('$');
        index += 1;
    }

    sanitize_header_value(&output)
}

/// Maps to: CC `interpolateEnvVars(...)`.
pub fn interpolate_env_vars(value: &str, allowed_env_vars: &HashSet<String>) -> String {
    interpolate_env_vars_with(value, allowed_env_vars, |name| {
        crate::utils::process_env::var(name)
    })
}

fn effective_allowed_env_vars(hook: &HttpHook, policy: &HttpHookPolicy) -> HashSet<String> {
    let hook_vars = hook.allowed_env_vars.clone().unwrap_or_default();
    match &policy.allowed_env_vars {
        Some(policy_vars) => {
            let policy_set = policy_vars.iter().cloned().collect::<HashSet<_>>();
            hook_vars
                .into_iter()
                .filter(|name| policy_set.contains(name))
                .collect()
        }
        None => hook_vars.into_iter().collect(),
    }
}

fn build_headers_with(
    hook: &HttpHook,
    policy: &HttpHookPolicy,
    get_env: impl Fn(&str) -> Option<String>,
) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    // axios's defaults; a hook header of the same name replaces one. Its
    // `Accept-Encoding` is left out: this client decompresses nothing.
    headers.insert(
        ACCEPT,
        HeaderValue::from_static("application/json, text/plain, */*"),
    );
    headers.insert(USER_AGENT, HeaderValue::from_static("axios/1.13.6"));

    let Some(hook_headers) = &hook.headers else {
        return Ok(headers);
    };

    let allowed_env_vars = effective_allowed_env_vars(hook, policy);
    for (name, value) in hook_headers {
        let header_name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| format!("Header name must be a valid HTTP token [\"{name}\"]"))?;
        let value = interpolate_env_vars_with(value, &allowed_env_vars, &get_env);
        headers.insert(header_name, latin1_header_value(name, &value)?);
    }

    Ok(headers)
}

/// Node writes a header value as latin-1 and refuses anything else
/// (`ERR_INVALID_CHAR`).
fn latin1_header_value(name: &str, value: &str) -> Result<HeaderValue, String> {
    let invalid = || format!("Invalid character in header content [\"{name}\"]");
    let bytes = value
        .chars()
        .map(|character| u8::try_from(character).map_err(|_| invalid()))
        .collect::<Result<Vec<_>, _>>()?;
    HeaderValue::from_bytes(&bytes).map_err(|_| invalid())
}

fn validate_url_policy(hook: &HttpHook, policy: &HttpHookPolicy) -> Option<String> {
    let allowed_urls = policy.allowed_urls.as_ref()?;
    if allowed_urls
        .iter()
        .any(|pattern| url_matches_pattern(&hook.url, pattern))
    {
        return None;
    }
    Some(format!(
        "HTTP hook blocked: {} does not match any pattern in allowedHttpHookUrls",
        hook.url
    ))
}

/// A URL's host without the brackets it puts around an IPv6 literal.
fn bare_host(url: &reqwest::Url) -> &str {
    url.host_str().unwrap_or_default().trim_matches(['[', ']'])
}

/// The guard for a host that is already an address, which never reaches the
/// resolver.
/// @cometix offset: CC's `lookup` states this check (`ssrfGuard.ts:230-243`),
/// but Node and Bun connect to a literal without calling `lookup`, so there
/// `http://169.254.169.254/` goes through. It is refused here.
fn validate_ssrf_literal(url: &reqwest::Url) -> Result<(), String> {
    let host = bare_host(url);
    if host.parse::<std::net::IpAddr>().is_err() {
        return Ok(());
    }
    ssrf_guarded_lookup(host)
        .map(|_| ())
        .map_err(|error| error.message)
}

/// Node's code for a socket that never connected.
fn node_connect_code(kind: std::io::ErrorKind) -> Option<&'static str> {
    use std::io::ErrorKind;
    match kind {
        ErrorKind::ConnectionRefused => Some("ECONNREFUSED"),
        ErrorKind::TimedOut => Some("ETIMEDOUT"),
        ErrorKind::HostUnreachable => Some("EHOSTUNREACH"),
        ErrorKind::NetworkUnreachable => Some("ENETUNREACH"),
        _ => None,
    }
}

/// What axios puts in `error.message`. reqwest's own text stops at "error
/// sending request", so the cause comes from its source chain.
fn request_error_message(error: &reqwest::Error, url: &reqwest::Url) -> String {
    let mut source = std::error::Error::source(error);
    let mut root = None;
    while let Some(cause) = source {
        if let Some(refused) = cause.downcast_ref::<SsrfGuardError>() {
            return refused.message.clone();
        }
        if let Some(code) = cause
            .downcast_ref::<std::io::Error>()
            .and_then(|io| node_connect_code(io.kind()))
        {
            let port = url.port_or_known_default().unwrap_or_default();
            return format!("connect {code} {}:{port}", bare_host(url));
        }
        root = Some(cause);
        source = cause.source();
    }
    root.map_or_else(|| error.to_string(), ToString::to_string)
}

/// The request failed for a reason of its own, not the abort signal (`:238-240`).
fn request_failed(error: String) -> ExecHttpHookResult {
    crate::utils::debug::log_for_debugging_with_level(
        &format!("Hooks: HTTP hook error: {error}"),
        DebugLogLevel::Error,
    );
    ExecHttpHookResult {
        ok: false,
        error: Some(error),
        ..Default::default()
    }
}

/// The sandbox network proxy an HTTP hook goes through, CC's
/// `{ host, port, protocol }`.
struct SandboxProxyConfig {
    host: &'static str,
    port: u16,
    protocol: &'static str,
}

/// Maps to: CC `execHttpHook.ts:21-41` `getSandboxProxyConfig`: with
/// sandboxing on, wait for the network proxy, then its HTTP port on
/// 127.0.0.1.
fn get_sandbox_proxy_config() -> Option<SandboxProxyConfig> {
    use crate::utils::sandbox::sandbox_adapter;
    if !sandbox_adapter::is_sandboxing_enabled() {
        return None;
    }
    sandbox_adapter::wait_for_network_initialization();
    let port = sandbox_adapter::get_proxy_port()?;
    Some(SandboxProxyConfig {
        host: "127.0.0.1",
        port,
        protocol: "http",
    })
}

/// Execute an HTTP hook with an explicit policy snapshot.
/// Maps to: CC `execHttpHook(...)` with `getHttpHookPolicy()` injected for
/// deterministic tests and service callers that already loaded settings.
pub async fn exec_http_hook_with_policy(
    hook: &HttpHook,
    json_input: &str,
    policy: &HttpHookPolicy,
    signal: Option<&crate::tool::AbortController>,
) -> ExecHttpHookResult {
    if let Some(error) = validate_url_policy(hook, policy) {
        crate::utils::debug::log_for_debugging_with_level(&error, DebugLogLevel::Warn);
        return ExecHttpHookResult {
            ok: false,
            body: String::new(),
            error: Some(error),
            ..Default::default()
        };
    }

    let url = match reqwest::Url::parse(&hook.url) {
        Ok(url) => url,
        Err(error) => {
            return ExecHttpHookResult {
                ok: false,
                body: String::new(),
                error: Some(error.to_string()),
                ..Default::default()
            };
        }
    };

    // Maps to: CC `execHttpHook.ts:173-199`. With sandboxing on, the hook goes
    // through the sandbox network proxy, which enforces the domain allowlist
    // (403 for a blocked domain) and chains to the parent proxy itself.
    // Otherwise the env-var proxy (HTTP_PROXY / HTTPS_PROXY, respecting
    // NO_PROXY) resolves the target.
    // Cometix-specific deviation: CC tests `getProxyUrl() !== undefined`, so a
    // proxy variable set to "" drops the SSRF guard while `configureGlobalAgents`
    // (`if (proxyUrl)`) installs no proxy: an unguarded direct request. Here an
    // empty value is no proxy, and the guard stays.
    let sandbox_proxy = get_sandbox_proxy_config();
    let env = crate::utils::process_env::snapshot();
    let env_proxy_active = sandbox_proxy.is_none()
        && crate::utils::proxy::get_proxy_url(&env).is_some()
        && !crate::utils::proxy::should_bypass_proxy(
            &hook.url,
            crate::utils::proxy::get_no_proxy(&env).as_deref(),
        );
    if let Some(sandbox_proxy) = &sandbox_proxy {
        crate::utils::debug::log_for_debugging(&format!(
            "Hooks: HTTP hook POST to {} (via sandbox proxy :{})",
            hook.url, sandbox_proxy.port
        ));
    } else if env_proxy_active {
        crate::utils::debug::log_for_debugging(&format!(
            "Hooks: HTTP hook POST to {} (via env-var proxy)",
            hook.url
        ));
    } else {
        crate::utils::debug::log_for_debugging(&format!("Hooks: HTTP hook POST to {}", hook.url));
    }

    // SSRF guard (`:211-216`): skipped when a proxy is in use. The proxy
    // resolves the target, and a corporate proxy on a private IP must not be
    // blocked. A hostname is guarded by the client's resolver below.
    let direct = sandbox_proxy.is_none() && !env_proxy_active;
    if direct && let Err(error) = validate_ssrf_literal(&url) {
        return request_failed(error);
    }

    let headers =
        match build_headers_with(hook, policy, |name| crate::utils::process_env::var(name)) {
            Ok(headers) => headers,
            Err(error) => return request_failed(error),
        };

    let timeout_ms =
        crate::schemas::hooks::hook_timeout_ms(hook.timeout, DEFAULT_HTTP_HOOK_TIMEOUT_MS);
    // CC posts through the global axios instance, whose interceptor
    // `configureGlobalAgents` installs; `create_axios_instance` resolves the
    // same proxy, NO_PROXY, mTLS and CA options. `proxy: sandboxProxy ?? false`
    // (`:207-210`): the sandbox's proxy replaces that one, and with neither
    // there is none, the system proxy included. `maxRedirects: 0`.
    let client = match crate::utils::proxy::create_axios_instance().and_then(|builder| {
        let builder = match &sandbox_proxy {
            Some(sandbox_proxy) => builder.no_proxy().proxy(reqwest::Proxy::all(format!(
                "{}://{}:{}",
                sandbox_proxy.protocol, sandbox_proxy.host, sandbox_proxy.port
            ))?),
            None if direct => builder
                .no_proxy()
                .dns_resolver(super::ssrf_guard::SsrfGuardedResolver),
            None => builder,
        };
        builder
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(anyhow::Error::from)
    }) {
        Ok(client) => client,
        Err(error) => return request_failed(error.to_string()),
    };

    // CC posts under `createCombinedAbortSignal(signal, { timeoutMs })`
    // (`:165-168`): the caller's abort or the timeout cancels the request.
    let stopped = crate::services::hooks::exec::combined_signal_fires(
        signal,
        Duration::from_millis(timeout_ms),
    );
    let answered = async {
        let response = match client
            .post(url.clone())
            .headers(headers)
            .body(json_input.to_string())
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) => return request_failed(request_error_message(&error, &url)),
        };
        let status = response.status();
        // A body cut short fails the request (`:231-240`); it is no empty
        // reply. The text is axios's.
        let Ok(body) = response.text().await else {
            return request_failed("stream has been aborted".to_string());
        };
        crate::utils::debug::log_for_debugging(&format!(
            "Hooks: HTTP hook response status {}, body length {}",
            status.as_u16(),
            body.encode_utf16().count()
        ));
        ExecHttpHookResult {
            ok: status.is_success(),
            status_code: Some(status.as_u16()),
            body,
            error: None,
            aborted: false,
        }
    };
    match futures::future::select(std::pin::pin!(answered), std::pin::pin!(stopped)).await {
        futures::future::Either::Left((result, _)) => result,
        futures::future::Either::Right(_) => ExecHttpHookResult {
            aborted: true,
            ..Default::default()
        },
    }
}

/// Maps to: CC `execHttpHook(...)` loading merged settings internally.
pub async fn exec_http_hook(
    hook: &HttpHook,
    json_input: &str,
    signal: Option<&crate::tool::AbortController>,
) -> ExecHttpHookResult {
    let settings = crate::utils::settings::get_initial_settings();
    let policy = get_http_hook_policy_from_settings(&settings);
    exec_http_hook_with_policy(hook, json_input, &policy, signal).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
    use std::collections::HashMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn http_hook(url: String) -> HttpHook {
        HttpHook {
            url,
            timeout: Some(5.0),
            headers: None,
            allowed_env_vars: None,
            status_message: None,
            condition: None,
            once: None,
        }
    }

    #[test]
    fn url_patterns_match_official_wildcard_semantics() {
        assert!(url_matches_pattern(
            "https://hooks.example.com/a/b",
            "https://hooks.example.com/*"
        ));
        assert!(url_matches_pattern(
            "https://hooks.example.com/a?x=1",
            "https://hooks.example.com/a?x=*"
        ));
        assert!(!url_matches_pattern(
            "https://evil.example.com/a",
            "https://hooks.example.com/*"
        ));
    }

    #[test]
    fn header_interpolation_allowlists_and_sanitizes_env_values() {
        let allowed = ["TOKEN".to_string()].into_iter().collect::<HashSet<_>>();
        let value =
            interpolate_env_vars_with("Bearer $TOKEN ${MISSING} $DENIED", &allowed, |name| {
                (name == "TOKEN").then(|| "abc\r\nX-Bad: 1".to_string())
            });
        assert_eq!(value, "Bearer abcX-Bad: 1  ");
    }

    #[test]
    fn policy_env_allowlist_intersects_hook_allowlist() {
        let mut headers = HashMap::new();
        headers.insert(
            "Authorization".to_string(),
            "Bearer $TOKEN $OTHER".to_string(),
        );
        let hook = HttpHook {
            headers: Some(headers),
            allowed_env_vars: Some(vec!["TOKEN".to_string(), "OTHER".to_string()]),
            ..http_hook("http://127.0.0.1".to_string())
        };
        let policy = HttpHookPolicy {
            allowed_env_vars: Some(vec!["TOKEN".to_string()]),
            ..Default::default()
        };
        let headers = build_headers_with(&hook, &policy, |name| match name {
            "TOKEN" => Some("secret".to_string()),
            "OTHER" => Some("leak".to_string()),
            _ => None,
        })
        .expect("headers");
        assert_eq!(
            headers.get("Authorization").unwrap().to_str().unwrap(),
            "Bearer secret "
        );
    }

    #[tokio::test]
    async fn blocked_allowlist_returns_official_error_before_io() {
        let hook = http_hook("https://hooks.example.com/a".to_string());
        let result = exec_http_hook_with_policy(
            &hook,
            "{}",
            &HttpHookPolicy {
                allowed_urls: Some(vec!["https://other.example.com/*".to_string()]),
                ..Default::default()
            },
            None,
        )
        .await;
        assert!(!result.ok);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("does not match any pattern in allowedHttpHookUrls")
        );
    }

    /// No env-var proxy, so a hook goes direct.
    fn without_env_proxy() -> Vec<EnvVarGuard> {
        let mut guards: Vec<_> = ["https_proxy", "HTTPS_PROXY", "http_proxy", "HTTP_PROXY"]
            .into_iter()
            .map(EnvVarGuard::unset)
            .collect();
        guards.push(EnvVarGuard::unset("no_proxy"));
        guards.push(EnvVarGuard::set("NO_PROXY", "127.0.0.1"));
        guards
    }

    #[tokio::test]
    async fn posts_json_to_loopback_and_returns_text_response() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _env = without_env_proxy();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut temp = [0_u8; 1024];
            loop {
                let read = socket.read(&mut temp).await.unwrap();
                if read == 0 {
                    break;
                }
                buffer.extend_from_slice(&temp[..read]);
                if String::from_utf8_lossy(&buffer).contains("\r\n\r\n")
                    && String::from_utf8_lossy(&buffer).contains(r#"{"hello":"world"}"#)
                {
                    break;
                }
            }
            let request = String::from_utf8_lossy(&buffer).to_string();
            assert!(request.starts_with("POST /hook HTTP/1.1"), "{request}");
            assert!(
                request.contains("content-type: application/json"),
                "{request}"
            );
            assert!(request.contains(r#"{"hello":"world"}"#), "{request}");
            socket
                .write_all(
                    b"HTTP/1.1 201 Created\r\nContent-Length: 16\r\nContent-Type: text/plain\r\n\r\ncreated-response",
                )
                .await
                .unwrap();
        });

        let hook = http_hook(format!("http://{addr}/hook"));
        let result =
            exec_http_hook_with_policy(&hook, r#"{"hello":"world"}"#, &Default::default(), None)
                .await;
        server.await.unwrap();

        assert!(result.ok, "{result:?}");
        assert_eq!(result.status_code, Some(201));
        assert_eq!(result.body, "created-response");
    }

    #[tokio::test]
    async fn ssrf_guard_blocks_metadata_ip_before_request() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _env = without_env_proxy();
        let hook = http_hook("http://169.254.169.254/latest/meta-data".to_string());
        let result = exec_http_hook_with_policy(&hook, "{}", &Default::default(), None).await;
        assert!(!result.ok);
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("private/link-local address")
        );
    }

    /// CC `execHttpHook.ts:184-215`: through an env-var proxy the target is
    /// the proxy's to resolve, so there is no SSRF check; NO_PROXY brings the
    /// check back.
    #[tokio::test]
    async fn env_proxy_carries_the_hook_and_skips_the_ssrf_guard() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _env = without_env_proxy();
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_address = proxy.local_addr().unwrap();
        let _proxy_url = EnvVarGuard::set("HTTP_PROXY", format!("http://{proxy_address}"));
        let _no_proxy = EnvVarGuard::set("NO_PROXY", "169.254.169.254");
        let server = tokio::spawn(async move {
            let (mut socket, _) = proxy.accept().await.unwrap();
            let mut buffer = Vec::new();
            let mut temp = [0_u8; 1024];
            while !String::from_utf8_lossy(&buffer).contains("{}") {
                let read = socket.read(&mut temp).await.unwrap();
                if read == 0 {
                    break;
                }
                buffer.extend_from_slice(&temp[..read]);
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .await
                .unwrap();
            String::from_utf8_lossy(&buffer).into_owned()
        });

        // A host only the proxy could resolve.
        let hook = http_hook("http://hooks.invalid/hook".to_string());
        let result = exec_http_hook_with_policy(&hook, "{}", &Default::default(), None).await;
        assert!(result.ok, "{result:?}");
        let request = server.await.unwrap();
        assert!(
            request.starts_with("POST http://hooks.invalid/hook HTTP/1.1"),
            "{request}"
        );

        // Bypassed by NO_PROXY: direct, and the guard applies again.
        let hook = http_hook("http://169.254.169.254/latest/meta-data".to_string());
        let result = exec_http_hook_with_policy(&hook, "{}", &Default::default(), None).await;
        assert!(
            result
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("private/link-local address"),
            "{result:?}"
        );
    }
}
