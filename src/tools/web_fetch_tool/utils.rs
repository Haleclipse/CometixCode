//! WebFetch network helpers.
//!
//! Maps to: CC `tools/WebFetchTool/utils.ts`.
//!
//! This module owns URL validation, preflight domain checks, redirect handling,
//! content fetching/caching, native HTML-to-markdown conversion, and the
//! secondary-model prompt application used by `WebFetchTool.call`. UI and
//! permission decisions stay in their official Rust counterparts.

use crate::tool::AbortController;
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Maps to CC `MAX_URL_LENGTH`.
const MAX_URL_LENGTH: usize = 2_000;
/// Maps to CC `MAX_HTTP_CONTENT_LENGTH`.
pub const MAX_HTTP_CONTENT_LENGTH: usize = 10 * 1024 * 1024;
/// Maps to CC `FETCH_TIMEOUT_MS`.
const FETCH_TIMEOUT_MS: u64 = 60_000;
/// Maps to CC `DOMAIN_CHECK_TIMEOUT_MS`.
const DOMAIN_CHECK_TIMEOUT_MS: u64 = 10_000;
/// Maps to CC `MAX_REDIRECTS`.
const MAX_REDIRECTS: usize = 10;
/// Maps to CC `CACHE_TTL_MS`.
const CACHE_TTL: Duration = Duration::from_secs(15 * 60);
/// Maps to CC `MAX_CACHE_SIZE_BYTES`.
const MAX_CACHE_SIZE_BYTES: usize = 50 * 1024 * 1024;
/// Maps to CC `MAX_MARKDOWN_LENGTH`.
pub const MAX_MARKDOWN_LENGTH: usize = 100_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RedirectInfo {
    pub(crate) original_url: String,
    pub(crate) redirect_url: String,
    pub(crate) status_code: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FetchedContent {
    pub(crate) content: String,
    pub(crate) bytes: usize,
    pub(crate) code: u16,
    pub(crate) code_text: String,
    pub(crate) content_type: String,
    /// Maps to CC `persistedPath` from `utils/mcpOutputStorage.ts`.
    pub(crate) persisted_path: Option<String>,
    /// Maps to CC `persistedSize` from `utils/mcpOutputStorage.ts`.
    pub(crate) persisted_size: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UrlMarkdownContent {
    Fetched(FetchedContent),
    Redirect(RedirectInfo),
}

#[derive(Clone, Debug)]
struct CacheEntry {
    inserted_at: Instant,
    last_access_order: u64,
    bytes: usize,
    code: u16,
    code_text: String,
    content: String,
    content_type: String,
    persisted_path: Option<String>,
    persisted_size: Option<usize>,
    cache_size: usize,
}

#[derive(Default)]
// Maps to CC `URL_CACHE = new LRUCache(...)`. Rust mirrors the official TTL,
// aggregate size cap, and least-recently-used eviction semantics without adding
// a tool-specific cache dependency: `insert`/successful `get` advance a
// monotonic access order, while `inserted_at` remains the TTL anchor.
struct WebFetchCache {
    entries: HashMap<String, CacheEntry>,
    next_access_order: u64,
}

impl WebFetchCache {
    fn mark_access(&mut self) -> u64 {
        self.next_access_order = self.next_access_order.wrapping_add(1);
        self.next_access_order
    }

    fn get(&mut self, url: &str) -> Option<FetchedContent> {
        let now = Instant::now();
        self.entries
            .retain(|_, entry| now.duration_since(entry.inserted_at) <= CACHE_TTL);
        let access_order = if self.entries.contains_key(url) {
            self.mark_access()
        } else {
            return None;
        };
        self.entries.get_mut(url).map(|entry| {
            entry.last_access_order = access_order;
            FetchedContent {
                content: entry.content.clone(),
                bytes: entry.bytes,
                code: entry.code,
                code_text: entry.code_text.clone(),
                content_type: entry.content_type.clone(),
                persisted_path: entry.persisted_path.clone(),
                persisted_size: entry.persisted_size,
            }
        })
    }

    fn insert(&mut self, url: String, mut entry: CacheEntry) {
        entry.last_access_order = self.mark_access();
        self.entries.insert(url, entry);
        self.prune_to_size();
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.next_access_order = 0;
    }

    fn prune_to_size(&mut self) {
        let mut total = self.total_size();
        if total <= MAX_CACHE_SIZE_BYTES {
            return;
        }
        let mut oldest: Vec<(String, u64)> = self
            .entries
            .iter()
            .map(|(url, entry)| (url.clone(), entry.last_access_order))
            .collect();
        oldest.sort_by_key(|(_, access_order)| *access_order);
        for (url, _) in oldest {
            if total <= MAX_CACHE_SIZE_BYTES {
                break;
            }
            if let Some(entry) = self.entries.remove(&url) {
                total = total.saturating_sub(entry.cache_size.max(1));
            }
        }
    }

    fn total_size(&self) -> usize {
        self.entries
            .values()
            .map(|entry| entry.cache_size.max(1))
            .sum()
    }
}

fn url_cache() -> &'static Mutex<WebFetchCache> {
    static URL_CACHE: OnceLock<Mutex<WebFetchCache>> = OnceLock::new();
    URL_CACHE.get_or_init(|| Mutex::new(WebFetchCache::default()))
}

#[allow(dead_code)]
fn domain_check_cache() -> &'static Mutex<HashMap<String, Instant>> {
    static DOMAIN_CHECK_CACHE: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    DOMAIN_CHECK_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Maps to CC `clearWebFetchCache()` (called from `commands/clear/caches`).
pub fn clear_web_fetch_cache() {
    if let Ok(mut cache) = url_cache().lock() {
        cache.clear();
    }
    if let Ok(mut cache) = domain_check_cache().lock() {
        cache.clear();
    }
}

/// Maps to CC `isPreapprovedUrl(...)` (`utils.ts:130-137`): `new URL(url)`'s
/// `hostname` and `pathname`, false when it throws.
pub(crate) fn is_preapproved_url(url: &str) -> bool {
    ada_url::Url::parse(url, None).is_ok_and(|parsed_url| {
        crate::tools::web_fetch_tool::preapproved::is_preapproved_host(
            parsed_url.hostname(),
            parsed_url.pathname(),
        )
    })
}

/// Maps to CC `validateURL(...)` (`utils.ts:139-167`). `url.length` counts
/// UTF-16 code units; `hostname.split('.')` must give at least two parts, so
/// `example.` passes and an IPv6 host does not.
pub(crate) fn validate_url(url: &str) -> bool {
    if url.encode_utf16().count() > MAX_URL_LENGTH {
        return false;
    }
    let Ok(parsed) = ada_url::Url::parse(url, None) else {
        return false;
    };
    if !parsed.username().is_empty() || !parsed.password().is_empty() {
        return false;
    }
    parsed.hostname().split('.').count() >= 2
}

/// Maps to CC `WebFetchTool.validateInput`'s bare `new URL(url)` parse probe
/// (`WebFetchTool.ts:193-195`), which is looser than `validateURL`.
pub(crate) fn is_parseable_url(url: &str) -> bool {
    ada_url::Url::can_parse(url, None)
}

/// Maps to CC `isPermittedRedirect(...)` (`utils.ts:212-245`); a URL that does
/// not parse is not permitted.
pub(crate) fn is_permitted_redirect(original_url: &str, redirect_url: &str) -> bool {
    let (Ok(parsed_original), Ok(parsed_redirect)) = (
        ada_url::Url::parse(original_url, None),
        ada_url::Url::parse(redirect_url, None),
    ) else {
        return false;
    };
    if parsed_redirect.protocol() != parsed_original.protocol() {
        return false;
    }
    if parsed_redirect.port() != parsed_original.port() {
        return false;
    }
    if !parsed_redirect.username().is_empty() || !parsed_redirect.password().is_empty() {
        return false;
    }
    // `hostname.replace(/^www\./, '')`
    fn strip_www(hostname: &str) -> &str {
        hostname.strip_prefix("www.").unwrap_or(hostname)
    }
    strip_www(parsed_original.hostname()) == strip_www(parsed_redirect.hostname())
}

/// An abort while fetching: axios's `CanceledError`, whose message is
/// `canceled` (`axios/lib/cancel/CanceledError.js:16`). CC's domain check
/// passes no signal and is never cut short; here it is (registered).
const CANCELED: &str = "canceled";

fn ensure_not_aborted(abort_controller: &AbortController) -> anyhow::Result<()> {
    if abort_controller.is_aborted() {
        anyhow::bail!(CANCELED);
    }
    Ok(())
}

async fn wait_or_abort<F, T>(future: F, abort_controller: &AbortController) -> anyhow::Result<T>
where
    F: Future<Output = T>,
{
    ensure_not_aborted(abort_controller)?;
    let mut signal = abort_controller.signal();
    tokio::select! {
        output = future => Ok(output),
        _ = signal.aborted() => anyhow::bail!(CANCELED),
    }
}

fn redirect_status_text(status_code: u16) -> &'static str {
    // Maps to CC `WebFetchTool.call` redirect status copy.
    match status_code {
        301 => "Moved Permanently",
        308 => "Permanent Redirect",
        307 => "Temporary Redirect",
        _ => "Found",
    }
}

pub(crate) fn redirect_message(response: &RedirectInfo, prompt: &str) -> String {
    // Maps to CC `WebFetchTool.call` redirect response body.
    format!(
        "REDIRECT DETECTED: The URL redirects to a different host.\n\nOriginal URL: {}\nRedirect URL: {}\nStatus: {} {}\n\nTo complete your request, I need to fetch content from the redirected URL. Please use WebFetch again with these parameters:\n- url: \"{}\"\n- prompt: \"{}\"",
        response.original_url,
        response.redirect_url,
        response.status_code,
        redirect_status_text(response.status_code),
        response.redirect_url,
        prompt
    )
}

pub(crate) fn redirect_code_text(status_code: u16) -> String {
    redirect_status_text(status_code).to_string()
}

/// Maps to CC `getURLMarkdownContent(...)`.
pub(crate) async fn get_url_markdown_content(
    url: &str,
    abort_controller: &AbortController,
) -> anyhow::Result<UrlMarkdownContent> {
    if !validate_url(url) {
        anyhow::bail!("Invalid URL");
    }

    if let Ok(mut cache) = url_cache().lock() {
        if let Some(entry) = cache.get(url) {
            return Ok(UrlMarkdownContent::Fetched(entry));
        }
    }

    // `:369-379`: the URL is re-serialized only when it is upgraded; otherwise
    // the request (and a redirect's `originalUrl`) keeps the string as given.
    let mut parsed_url =
        ada_url::Url::parse(url, None).map_err(|_| anyhow::anyhow!("Invalid URL"))?;
    let mut upgraded_url = url.to_string();
    if parsed_url.protocol() == "http:" {
        // `parsedUrl.protocol = 'https:'`; http to https always takes.
        let _ = parsed_url.set_protocol("https:");
        upgraded_url = parsed_url.href().to_string();
    }
    let hostname = parsed_url.hostname().to_string();
    let settings = crate::utils::settings::get_initial_settings();
    if settings.skip_web_fetch_preflight != Some(true) {
        match check_domain_blocklist(&hostname, abort_controller).await? {
            DomainCheckResult::Allowed => {}
            DomainCheckResult::Blocked => {
                anyhow::bail!("Claude Code is unable to fetch from {hostname}");
            }
            DomainCheckResult::CheckFailed(_) => {
                anyhow::bail!(
                    "Unable to verify if domain {hostname} is safe to fetch. This may be due to network restrictions or enterprise security policies blocking claude.ai."
                );
            }
        }
    }

    // CC's `axios.get` (`utils.ts:272-282`) goes through the global axios
    // interceptor; `create_axios_instance` resolves the same transport.
    let client = crate::utils::proxy::create_axios_instance()?
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(FETCH_TIMEOUT_MS))
        .build()?;
    let response =
        get_with_permitted_redirects(&client, &upgraded_url, abort_controller, 0).await?;
    let fetched = match response {
        HttpFetchResult::Redirect(info) => return Ok(UrlMarkdownContent::Redirect(info)),
        HttpFetchResult::Response(response) => response,
    };

    let content_type = fetched.content_type;
    let status_text = fetched.status_text;
    let bytes = fetched.body.len();

    // Maps to CC `getURLMarkdownContent(...)` binary persistence branch.
    let (persisted_path, persisted_size) =
        if crate::utils::mcp_output_storage::is_binary_content_type(&content_type) {
            let persist_id = format!(
                "webfetch-{}-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis(),
                uuid::Uuid::new_v4()
                    .simple()
                    .to_string()
                    .chars()
                    .take(6)
                    .collect::<String>()
            );
            match crate::utils::mcp_output_storage::persist_binary_content(
                &fetched.body,
                Some(&content_type),
                &persist_id,
            ) {
                crate::utils::mcp_output_storage::PersistBinaryResult::Saved(saved) => (
                    Some(saved.filepath.to_string_lossy().to_string()),
                    Some(saved.size),
                ),
                crate::utils::mcp_output_storage::PersistBinaryResult::Error { .. } => (None, None),
            }
        } else {
            (None, None)
        };

    let decoded = String::from_utf8_lossy(&fetched.body).to_string();
    let markdown_content = if content_type.to_ascii_lowercase().contains("text/html") {
        html_to_markdown(&decoded)
    } else {
        decoded
    };
    let cache_size = markdown_content.len().max(1);
    let entry = CacheEntry {
        inserted_at: Instant::now(),
        last_access_order: 0,
        bytes,
        code: fetched.status_code,
        code_text: status_text.clone(),
        content: markdown_content.clone(),
        content_type: content_type.clone(),
        persisted_path: persisted_path.clone(),
        persisted_size,
        cache_size,
    };
    if let Ok(mut cache) = url_cache().lock() {
        cache.insert(url.to_string(), entry);
    }

    Ok(UrlMarkdownContent::Fetched(FetchedContent {
        content: markdown_content,
        bytes,
        code: fetched.status_code,
        code_text: status_text,
        content_type,
        persisted_path,
        persisted_size,
    }))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum DomainCheckResult {
    Allowed,
    Blocked,
    CheckFailed(String),
}

/// Maps to CC `checkDomainBlocklist(...)`.
async fn check_domain_blocklist(
    domain: &str,
    abort_controller: &AbortController,
) -> anyhow::Result<DomainCheckResult> {
    let now = Instant::now();
    if let Ok(mut cache) = domain_check_cache().lock() {
        cache.retain(|_, inserted| now.duration_since(*inserted) <= Duration::from_secs(5 * 60));
        if cache.contains_key(domain) {
            return Ok(DomainCheckResult::Allowed);
        }
    }

    // CC `axios.get` (`utils.ts:183-186`), through the global interceptor.
    let client = crate::utils::proxy::create_axios_instance()?
        .timeout(Duration::from_millis(DOMAIN_CHECK_TIMEOUT_MS))
        .build()?;
    let url = format!(
        "https://api.anthropic.com/api/web/domain_info?domain={}",
        crate::utils::string_utils::encode_uri_component(domain)
    );
    let response = match wait_or_abort(client.get(url).send(), abort_controller).await? {
        Ok(response) => response,
        Err(error) => return Ok(DomainCheckResult::CheckFailed(error.to_string())),
    };
    if response.status() != reqwest::StatusCode::OK {
        return Ok(DomainCheckResult::CheckFailed(format!(
            "Domain check returned status {}",
            response.status().as_u16()
        )));
    }
    let body = match wait_or_abort(response.json::<serde_json::Value>(), abort_controller).await? {
        Ok(body) => body,
        Err(error) => return Ok(DomainCheckResult::CheckFailed(error.to_string())),
    };
    if body.get("can_fetch").and_then(|value| value.as_bool()) == Some(true) {
        if let Ok(mut cache) = domain_check_cache().lock() {
            cache.insert(domain.to_string(), Instant::now());
        }
        return Ok(DomainCheckResult::Allowed);
    }
    Ok(DomainCheckResult::Blocked)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HttpResponseBody {
    status_code: u16,
    status_text: String,
    content_type: String,
    body: Vec<u8>,
}

enum HttpFetchResult {
    Response(HttpResponseBody),
    Redirect(RedirectInfo),
}

/// Maps to CC `getWithPermittedRedirects(...)`.
async fn get_with_permitted_redirects(
    client: &reqwest::Client,
    url: &str,
    abort_controller: &AbortController,
    depth: usize,
) -> anyhow::Result<HttpFetchResult> {
    if depth > MAX_REDIRECTS {
        anyhow::bail!("Too many redirects (exceeded {MAX_REDIRECTS})");
    }
    // axios checks the signal before it parses the URL
    // (`core/dispatchRequest.js#throwIfCancellationRequested`).
    ensure_not_aborted(abort_controller)?;

    // DEVIATION(SECURITY): CC's axios parses `url` with the same WHATWG parser
    // the permission check used; reqwest parses it again with the `url` crate.
    // Send ada's `href`, and refuse when the two disagree on the host, so the
    // host that was checked is the host that is contacted.
    let request_url = ada_url::Url::parse(url, None)
        .map_err(|_| anyhow::anyhow!("Invalid URL"))
        .and_then(|parsed_url| {
            let request_url = reqwest::Url::parse(parsed_url.href())?;
            if request_url.host_str().unwrap_or_default() != parsed_url.hostname() {
                anyhow::bail!(
                    "Refusing to fetch {url}: the request URL resolves to a different host than the one checked"
                );
            }
            Ok(request_url)
        })?;
    let response = wait_or_abort(
        client
            .get(request_url)
            .header(reqwest::header::ACCEPT, "text/markdown, text/html, */*")
            .header(
                reqwest::header::USER_AGENT,
                crate::utils::http::get_web_fetch_user_agent(),
            )
            .send(),
        abort_controller,
    )
    .await?
    .map_err(|error| crate::services::oauth::client::axios_send_error(error, FETCH_TIMEOUT_MS))?;
    // axios reads the whole body before it settles any status, so an abort
    // after the headers still cancels the redirect and error paths.
    ensure_not_aborted(abort_controller)?;

    let status = response.status();
    if matches!(status.as_u16(), 301 | 302 | 307 | 308) {
        // Node hands header values over as latin1 strings; `!redirectLocation`
        // also rejects an empty one.
        let redirect_location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .map(|value| {
                value
                    .as_bytes()
                    .iter()
                    .map(|&byte| char::from(byte))
                    .collect::<String>()
            })
            .filter(|location| !location.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Redirect missing Location header"))?;
        // `new URL(redirectLocation, url).toString()`
        let redirect_url = ada_url::Url::parse(redirect_location.as_str(), Some(url))
            .map_err(|_| anyhow::anyhow!("Invalid URL"))?
            .href()
            .to_string();
        if is_permitted_redirect(url, &redirect_url) {
            return Box::pin(get_with_permitted_redirects(
                client,
                &redirect_url,
                abort_controller,
                depth + 1,
            ))
            .await;
        }
        return Ok(HttpFetchResult::Redirect(RedirectInfo {
            original_url: url.to_string(),
            redirect_url,
            status_code: status.as_u16(),
        }));
    }

    if status == reqwest::StatusCode::FORBIDDEN
        && response
            .headers()
            .get("x-proxy-error")
            .and_then(|value| value.to_str().ok())
            == Some("blocked-by-allowlist")
    {
        let hostname = ada_url::Url::parse(url, None)
            .map_err(|_| anyhow::anyhow!("Invalid URL"))?
            .hostname()
            .to_string();
        anyhow::bail!(
            "{}",
            serde_json::json!({
                "error_type": "EGRESS_BLOCKED",
                "domain": hostname,
                "message": format!("Access to {hostname} is blocked by the network egress proxy."),
            })
        );
    }

    // axios's own wording for both (`core/settle.js:21`,
    // `adapters/http.js:437`, `:801`).
    if let Some(error) = crate::services::oauth::client::axios_status_error(status) {
        return Err(error);
    }

    if response
        .content_length()
        .is_some_and(|length| length as usize > MAX_HTTP_CONTENT_LENGTH)
    {
        anyhow::bail!("maxContentLength size of {MAX_HTTP_CONTENT_LENGTH} exceeded");
    }

    let status_code = status.as_u16();
    let status_text = status.canonical_reason().unwrap_or_default().to_string();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let body = wait_or_abort(response.bytes(), abort_controller)
        .await?
        .map_err(|error| crate::services::oauth::client::axios_send_error(error, FETCH_TIMEOUT_MS))?
        .to_vec();
    if body.len() > MAX_HTTP_CONTENT_LENGTH {
        anyhow::bail!("maxContentLength size of {MAX_HTTP_CONTENT_LENGTH} exceeded");
    }

    Ok(HttpFetchResult::Response(HttpResponseBody {
        status_code,
        status_text,
        content_type,
        body,
    }))
}

fn html_to_markdown(html: &str) -> String {
    // Maps to CC `tools/WebFetchTool/utils.ts#getURLMarkdownContent` Turndown
    // conversion branch. Intentional Rust implementation choice: use the
    // native `supermarkdown` crate rather than embedding JS `turndown@7.2.2`.
    // Compatibility knobs below mirror Turndown defaults where supermarkdown
    // exposes an equivalent (Setext h1/h2, `*` bullets, inline links). Known
    // output divergences: code blocks remain fenced, tables remain GFM tables,
    // strikethrough is preserved, and whitespace is supermarkdown-normalized.
    let options = supermarkdown::Options::new()
        .heading_style(supermarkdown::HeadingStyle::Setext)
        .bullet_marker('*')
        .link_style(supermarkdown::LinkStyle::Inline);
    supermarkdown::convert_with_options(html, &options)
}

/// Maps to CC `applyPromptToMarkdown(...)`.
pub(crate) async fn apply_prompt_to_markdown(
    prompt: &str,
    markdown_content: &str,
    abort_controller: &AbortController,
    is_non_interactive_session: bool,
    is_preapproved_domain: bool,
) -> anyhow::Result<String> {
    // No abort check here: CC goes straight to `queryHaiku`, whose aborted
    // request ends in `Request was aborted.` (`claude.ts:741-746`).
    // CC `:492-496` measures and slices in UTF-16 code units (a string's
    // `length`); the UTF-8 length bounds that count, so it settles short
    // strings. Deviation: where `slice` splits a surrogate pair, CC keeps the
    // lone high surrogate, which the SDK's `JSON.stringify` sends as a
    // `\ud83d` escape; a Rust string cannot hold one, so the cut falls before
    // that character, one code unit short of CC's.
    let truncated_content = if markdown_content.len() > MAX_MARKDOWN_LENGTH
        && markdown_content.encode_utf16().count() > MAX_MARKDOWN_LENGTH
    {
        let mut units = 0usize;
        let end = markdown_content
            .char_indices()
            .find_map(|(index, character)| {
                units += character.len_utf16();
                (units > MAX_MARKDOWN_LENGTH).then_some(index)
            })
            .unwrap_or(markdown_content.len());
        format!(
            "{}\n\n[Content truncated due to length...]",
            &markdown_content[..end]
        )
    } else {
        markdown_content.to_string()
    };
    let model_prompt = crate::tools::web_fetch_tool::prompt::make_secondary_model_prompt(
        &truncated_content,
        prompt,
        is_preapproved_domain,
    );
    let mut options = crate::services::api::claude::Options::new(
        crate::utils::model::model::get_small_fast_model(),
        "web_fetch_apply".to_string(),
    );
    options.is_non_interactive_session = is_non_interactive_session;
    options.has_append_system_prompt = false;
    options.mcp_tools = Vec::new();
    options.abort_signal = Some(abort_controller.signal());
    // CC `queryHaiku` hands back an API error as its reply, the `API Error:`
    // text then being what the fetch returns.
    let assistant =
        match crate::services::api::claude::query_haiku(&Vec::new(), &model_prompt, None, &options)
            .await
        {
            Ok(assistant) => assistant,
            Err(error) => {
                match error.downcast::<crate::services::api::claude::QueryModelApiErrorMessage>() {
                    Ok(api_error) => api_error.0.to_assistant_message(),
                    Err(error) => return Err(error),
                }
            }
        };
    // CC `:518-520` throws `new AbortError()`, which the catch renders as the
    // interrupt notice (`toolErrors.ts:6-8`).
    if abort_controller.is_aborted() {
        anyhow::bail!(crate::utils::messages::INTERRUPT_MESSAGE_FOR_TOOL_USE);
    }
    // CC `:522-529`: the first block, if it has text.
    if let Some(crate::types::message::AssistantContent::Text(text)) =
        assistant.first_content_block()
    {
        return Ok(text.text.clone());
    }
    Ok("No response from model".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CC 2.1.88's `new URL(url)` fields, zod v4's `z.string().url()` value,
    /// `isPreapprovedUrl`, `validateURL`, the http→https upgrade and the
    /// redirect join plus `isPermittedRedirect`, as Node 24 runs them
    /// (`tests/fixtures/oracles/generators/j5_url_oracle.mjs`). The Rust side
    /// is `ada-url` (Node 24's own parser, same release) and the helpers above.
    fn url_corpus_mismatches(fixture: &str) -> (usize, Vec<String>) {
        let url_schema = crate::utils::zod::string().url();
        let mut mismatches = Vec::new();
        let mut count = 0;
        for line in fixture.lines() {
            count += 1;
            let expected: serde_json::Value = serde_json::from_str(line).unwrap();
            let actual = match expected["k"].as_str().unwrap() {
                "u" => {
                    let u = expected["u"].as_str().unwrap();
                    let parsed = ada_url::Url::parse(u, None).ok();
                    let parts = parsed.as_ref().map(|p| {
                        serde_json::json!({
                            "href": p.href(),
                            "protocol": p.protocol(),
                            "username": p.username(),
                            "password": p.password(),
                            "hostname": p.hostname(),
                            "port": p.port(),
                            "pathname": p.pathname(),
                        })
                    });
                    // The request-side guard of `get_with_permitted_redirects`:
                    // for http(s), the `url` crate reads ada's `href` to the
                    // same host, so no valid URL is refused.
                    let request_host_matches = parsed.as_ref().is_none_or(|p| {
                        !matches!(p.protocol(), "http:" | "https:")
                            || reqwest::Url::parse(p.href()).is_ok_and(|request_url| {
                                request_url.host_str().unwrap_or_default() == p.hostname()
                            })
                    });
                    if !request_host_matches {
                        mismatches.push(format!("{u:?}: request host differs from ada"));
                    }
                    let upgraded = parsed.map(|mut p| {
                        if p.protocol() == "http:" {
                            p.set_protocol("https:").unwrap();
                            p.href().to_string()
                        } else {
                            u.to_string()
                        }
                    });
                    // Derived from the record, through production code: the
                    // validateInput parse probe; the rule content, which reads
                    // the zod value's `hostname`; and the preapproved check on
                    // the zod value, which re-parses to the same host and path.
                    let probe_matches = is_parseable_url(u) == expected["p"].is_object();
                    let rule_content =
                        super::super::web_fetch_tool_input_to_permission_rule_content(
                            &serde_json::json!({"url": u, "prompt": "p"}),
                        );
                    let expected_rule = match (&expected["z"], &expected["p"]) {
                        (serde_json::Value::String(_), parts) => {
                            format!("domain:{}", parts["hostname"].as_str().unwrap())
                        }
                        _ => "input:[object Object]".to_string(),
                    };
                    let zod_value_matches = expected["z"]
                        .as_str()
                        .is_none_or(|z| is_preapproved_url(z) == expected["pre"]);
                    if !probe_matches || rule_content != expected_rule || !zod_value_matches {
                        mismatches.push(format!(
                            "{u:?}: probe {probe_matches}, rule {rule_content} (expected {expected_rule}), zod value preapproved {zod_value_matches}"
                        ));
                    }
                    serde_json::json!({
                        "k": "u",
                        "u": u,
                        "p": parts,
                        "z": crate::utils::zod::safe_parse(&url_schema, &serde_json::json!(u)).ok(),
                        "pre": is_preapproved_url(u),
                        "v": validate_url(u),
                        "up": upgraded,
                    })
                }
                _ => {
                    let base = expected["base"].as_str().unwrap();
                    let loc = expected["loc"].as_str().unwrap();
                    let joined = ada_url::Url::parse(loc, Some(base))
                        .ok()
                        .map(|joined| joined.href().to_string());
                    let permitted = joined
                        .as_deref()
                        .map(|joined| is_permitted_redirect(base, joined));
                    serde_json::json!({
                        "k": "r",
                        "base": base,
                        "loc": loc,
                        "joined": joined,
                        "permitted": permitted,
                    })
                }
            };
            if actual != expected {
                mismatches.push(format!("expected {expected}\n  actual {actual}"));
            }
        }
        (count, mismatches)
    }

    #[test]
    fn url_handling_matches_cc_whatwg_corpus() {
        let (count, mismatches) = url_corpus_mismatches(include_str!(
            "../../../tests/fixtures/oracles/web-fetch-url-2.1.88/cases.jsonl"
        ));
        assert!(
            mismatches.is_empty(),
            "{} of {count} cases differ:\n{}",
            mismatches.len(),
            mismatches.join("\n")
        );
    }

    #[test]
    fn validate_url_matches_official_security_filters() {
        assert!(validate_url("https://example.com/docs"));
        assert!(validate_url("http://example.com/docs"));
        assert!(!validate_url("https://example"));
        assert!(!validate_url("not a url"));
        assert!(!validate_url("https://user:pass@example.com/docs"));
        assert!(!validate_url(&format!(
            "https://example.com/{}",
            "a".repeat(2_001)
        )));
    }

    #[test]
    fn redirect_policy_allows_only_same_host_or_www_variants() {
        assert!(is_permitted_redirect(
            "https://example.com/docs",
            "https://www.example.com/guide"
        ));
        assert!(is_permitted_redirect(
            "https://www.example.com/docs",
            "https://example.com/guide"
        ));
        assert!(is_permitted_redirect(
            "https://example.com/docs",
            "https://example.com/other?q=1"
        ));
        assert!(!is_permitted_redirect(
            "https://example.com/docs",
            "http://example.com/guide"
        ));
        assert!(!is_permitted_redirect(
            "https://example.com/docs",
            "https://evil.example/guide"
        ));
        assert!(!is_permitted_redirect(
            "https://example.com/docs",
            "https://user:pass@example.com/guide"
        ));
    }

    fn cache_entry(label: &str, cache_size: usize) -> CacheEntry {
        CacheEntry {
            inserted_at: Instant::now(),
            last_access_order: 0,
            bytes: label.len(),
            code: 200,
            code_text: "OK".to_string(),
            content: label.to_string(),
            content_type: "text/markdown".to_string(),
            persisted_path: None,
            persisted_size: None,
            cache_size,
        }
    }

    #[test]
    fn web_fetch_cache_evicts_least_recently_used_like_official_lru_cache() {
        let mut cache = WebFetchCache::default();
        let chunk = MAX_CACHE_SIZE_BYTES / 2;
        cache.insert("https://example.com/a".to_string(), cache_entry("a", chunk));
        cache.insert("https://example.com/b".to_string(), cache_entry("b", chunk));

        assert_eq!(
            cache
                .get("https://example.com/a")
                .expect("a should be cached")
                .content,
            "a"
        );
        cache.insert("https://example.com/c".to_string(), cache_entry("c", chunk));

        assert!(cache.get("https://example.com/b").is_none());
        assert_eq!(
            cache
                .get("https://example.com/a")
                .expect("recently accessed a should survive")
                .content,
            "a"
        );
        assert_eq!(
            cache
                .get("https://example.com/c")
                .expect("new c should be cached")
                .content,
            "c"
        );
    }

    #[test]
    fn web_fetch_cache_expires_entries_by_insert_age_without_extending_ttl_on_get() {
        let mut cache = WebFetchCache::default();
        let mut expired = cache_entry("expired", 1);
        expired.inserted_at = Instant::now() - CACHE_TTL - Duration::from_secs(1);
        cache.insert("https://example.com/expired".to_string(), expired);
        assert!(cache.get("https://example.com/expired").is_none());
    }

    #[test]
    fn html_conversion_uses_supermarkdown_with_turndown_compat_knobs() {
        let markdown = html_to_markdown(
            "<html><body><h1>Title &amp; Docs</h1><h2>Subhead</h2><ul><li>One</li></ul><p>Hello<br>world</p></body></html>",
        );
        assert!(markdown.contains("Title & Docs\n====="));
        assert!(markdown.contains("Subhead\n---"));
        assert!(markdown.contains("* One"));
        assert!(markdown.contains("Hello"));
        assert!(markdown.contains("world"));
        assert!(!markdown.contains("<h1>"));
    }
}

#[cfg(test)]
mod phase_tp_e_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A loopback server that answers its first connection with `response`
    /// and tells `accepted` once the request is in. With `response` `None`
    /// it holds the connection open without answering.
    async fn serve_once(response: Option<Vec<u8>>) -> (String, tokio::sync::oneshot::Receiver<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (accepted, on_accept) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buffer = vec![0u8; 8192];
            let _ = socket.read(&mut buffer).await;
            let _ = accepted.send(());
            match response {
                Some(response) => {
                    let _ = socket.write_all(&response).await;
                    let _ = socket.shutdown().await;
                }
                None => {
                    // Held until the client gives up and closes.
                    let _ = socket.read(&mut buffer).await;
                }
            }
        });
        (format!("http://{address}/page"), on_accept)
    }

    fn client() -> reqwest::Client {
        // A client built straight from reqwest needs the provider the
        // launcher installs.
        crate::utils::tls_provider::install_crypto_provider();
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    async fn fetch_error(client: &reqwest::Client, url: &str, abort: &AbortController) -> String {
        match get_with_permitted_redirects(client, url, abort, 0).await {
            Ok(_) => panic!("expected the fetch to fail"),
            Err(error) => error.to_string(),
        }
    }

    /// axios `core/settle.js:21`: a status outside 2xx rejects with
    /// `Request failed with status code <n>`.
    #[tokio::test]
    async fn a_404_fails_with_axios_status_text_like_official() {
        let (url, _accepted) = serve_once(Some(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        ))
        .await;

        assert_eq!(
            fetch_error(&client(), &url, &AbortController::default()).await,
            "Request failed with status code 404"
        );
    }

    /// CC `WebFetchTool/utils.ts:38-47` `EgressBlockedError`: a 403 the egress
    /// proxy marks `blocked-by-allowlist` throws its JSON message, keys in
    /// CC's order, which the tool's error row carries as it is.
    #[tokio::test]
    async fn an_egress_proxy_block_throws_its_json_message_like_official() {
        let (url, _accepted) = serve_once(Some(
            b"HTTP/1.1 403 Forbidden\r\nx-proxy-error: blocked-by-allowlist\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .to_vec(),
        ))
        .await;

        assert_eq!(
            fetch_error(&client(), &url, &AbortController::default()).await,
            r#"{"error_type":"EGRESS_BLOCKED","domain":"127.0.0.1","message":"Access to 127.0.0.1 is blocked by the network egress proxy."}"#
        );
    }

    /// axios `adapters/http.js:437` (a `Content-Length` over the limit) and
    /// `:801` (a body that grows past it): `maxContentLength size of
    /// 10485760 exceeded`.
    #[tokio::test]
    async fn a_body_over_the_limit_fails_with_axios_text_like_official() {
        let expected = format!("maxContentLength size of {MAX_HTTP_CONTENT_LENGTH} exceeded");

        let (url, _accepted) = serve_once(Some(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                MAX_HTTP_CONTENT_LENGTH * 2
            )
            .into_bytes(),
        ))
        .await;
        assert_eq!(
            fetch_error(&client(), &url, &AbortController::default()).await,
            expected
        );

        let mut response =
            b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n".to_vec();
        response.extend(std::iter::repeat_n(b'x', MAX_HTTP_CONTENT_LENGTH + 1));
        let (url, _accepted) = serve_once(Some(response)).await;
        assert_eq!(
            fetch_error(&client(), &url, &AbortController::default()).await,
            expected
        );
    }

    /// axios `adapters/http.js` timeout: `timeout of 60000ms exceeded`,
    /// whatever cut the request short (the client here gives up sooner).
    #[tokio::test]
    async fn a_request_that_times_out_fails_with_axios_text_like_official() {
        let (url, _accepted) = serve_once(None).await;
        crate::utils::tls_provider::install_crypto_provider();
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(300))
            .build()
            .unwrap();

        assert_eq!(
            fetch_error(&client, &url, &AbortController::default()).await,
            "timeout of 60000ms exceeded"
        );
    }

    /// axios `cancel/CanceledError.js:16`: an abort while the request is
    /// out, or before it starts, rejects with `canceled`.
    #[tokio::test]
    async fn an_abort_fails_with_canceled_like_official() {
        let (url, accepted) = serve_once(None).await;
        let abort = AbortController::default();
        let aborter = abort.clone();
        tokio::spawn(async move {
            if accepted.await.is_ok() {
                aborter.abort();
            }
        });
        assert_eq!(fetch_error(&client(), &url, &abort).await, "canceled");

        let aborted = AbortController::default();
        aborted.abort();
        assert_eq!(
            fetch_error(&client(), "http://127.0.0.1:9/page", &aborted).await,
            "canceled"
        );
    }

    /// CC `WebFetchTool/utils.ts:262-282`: the redirect depth is checked
    /// before axios looks at the signal, so a request already aborted past
    /// the limit reports `Too many redirects`.
    #[tokio::test]
    async fn past_the_redirect_limit_too_many_redirects_comes_first_like_official() {
        let aborted = AbortController::default();
        aborted.abort();

        let error = match get_with_permitted_redirects(
            &client(),
            "https://example.com/",
            &aborted,
            MAX_REDIRECTS + 1,
        )
        .await
        {
            Ok(_) => panic!("expected the redirect limit"),
            Err(error) => error.to_string(),
        };

        assert_eq!(
            error,
            format!("Too many redirects (exceeded {MAX_REDIRECTS})")
        );
    }

    /// CC `WebFetchTool/utils.ts:347-367`: the cache is read before any
    /// request, so an aborted call still answers from it.
    #[tokio::test]
    async fn a_cached_url_is_returned_even_when_aborted_like_official() {
        let url = "https://example.com/phase-tp-e-cached";
        url_cache().lock().unwrap().insert(
            url.to_string(),
            CacheEntry {
                inserted_at: Instant::now(),
                last_access_order: 0,
                bytes: 6,
                code: 200,
                code_text: "OK".to_string(),
                content: "cached".to_string(),
                content_type: "text/markdown".to_string(),
                persisted_path: None,
                persisted_size: None,
                cache_size: 6,
            },
        );
        let aborted = AbortController::default();
        aborted.abort();

        let result = get_url_markdown_content(url, &aborted).await;
        url_cache().lock().unwrap().clear();

        assert!(
            matches!(result, Ok(UrlMarkdownContent::Fetched(_))),
            "an aborted call answers from the cache"
        );
    }
}
