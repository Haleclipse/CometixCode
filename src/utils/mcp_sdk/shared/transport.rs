//! Maps to: `@modelcontextprotocol/sdk` 1.27.1 `dist/esm/shared/transport.js`:
//! the `FetchLike` every transport and OAuth function takes, and
//! `createFetchWithInit`. The fetch itself — Node's global `fetch` — is
//! [`GlobalFetch`], over [`send_with`].

use futures::future::BoxFuture;
use std::sync::Arc;

/// A request a fetch sends.
#[derive(Clone, Debug)]
pub(crate) struct FetchRequest {
    pub(crate) method: reqwest::Method,
    pub(crate) url: url::Url,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Option<String>,
}

/// A fetch's response, its body read.
#[derive(Clone, Debug)]
pub(crate) struct FetchResponse {
    pub(crate) status: u16,
    pub(crate) headers: reqwest::header::HeaderMap,
    pub(crate) body: String,
}

impl FetchResponse {
    /// `response.ok`.
    pub(crate) fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// How a fetch rejects.
#[derive(Debug)]
pub(crate) enum FetchError {
    /// Node's `fetch` throws a `TypeError` for a request that could not go
    /// out — the error `fetchWithCorsRetry` retries.
    TypeError(String),
    /// Anything else (a timeout's `TimeoutError`, a body that could not be
    /// read).
    Other(anyhow::Error),
}

impl FetchError {
    pub(crate) fn into_error(self) -> anyhow::Error {
        match self {
            Self::TypeError(message) => anyhow::anyhow!(message),
            Self::Other(error) => error,
        }
    }
}

/// Maps to: `FetchLike` (`shared/transport.d.ts`).
pub(crate) trait FetchLike: Send + Sync {
    fn fetch(&self, request: FetchRequest) -> BoxFuture<'_, Result<FetchResponse, FetchError>>;
}

/// Sends `request` with `client`, as Node's `fetch` would: a request that
/// does not go out is a `TypeError` (`fetch failed`), unless it timed out,
/// which is `on_timeout`'s error.
pub(crate) async fn send_with(
    client: &reqwest::Client,
    request: FetchRequest,
    on_timeout: impl FnOnce() -> anyhow::Error,
) -> Result<FetchResponse, FetchError> {
    let mut builder = client.request(request.method, request.url);
    for (name, value) in request.headers {
        builder = builder.header(name, value);
    }
    if let Some(body) = request.body {
        builder = builder.body(body);
    }
    let response = match builder.send().await {
        Ok(response) => response,
        Err(error) if error.is_timeout() => return Err(FetchError::Other(on_timeout())),
        Err(error) => return Err(FetchError::TypeError(format!("fetch failed: {error}"))),
    };
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    // `text()` / `json()` decode as UTF-8 whatever the charset says, a
    // leading BOM dropped and bad bytes replaced.
    let body = match response.bytes().await {
        Ok(bytes) => {
            let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
            String::from_utf8_lossy(bytes).into_owned()
        }
        Err(error) if error.is_timeout() => return Err(FetchError::Other(on_timeout())),
        Err(error) => return Err(FetchError::Other(error.into())),
    };
    Ok(FetchResponse {
        status,
        headers,
        body,
    })
}

/// The global `fetch`, which the SDK falls back to when no `fetchFn` is
/// given: the proxy and TLS options CC configures for it
/// (`configureGlobalAgents`), no timeout.
pub(crate) struct GlobalFetch;

impl FetchLike for GlobalFetch {
    fn fetch(&self, request: FetchRequest) -> BoxFuture<'_, Result<FetchResponse, FetchError>> {
        Box::pin(async move {
            let client = crate::utils::proxy::get_proxy_fetch_options(false)
                .and_then(|builder| Ok(builder.build()?))
                .map_err(FetchError::Other)?;
            send_with(&client, request, || {
                anyhow::anyhow!("The operation timed out")
            })
            .await
        })
    }
}

/// Maps to: `:24-37` `createFetchWithInit`: `base` with the base init's
/// headers under each request's own; without a base init, `base` itself.
///
/// The init's other options CC passes (`getProxyFetchOptions()`) are what
/// the base fetch's client already carries. Representation deviation:
/// header names merge case-insensitively, where the object spread keeps two
/// spellings of a name apart and `fetch` then joins their values.
pub(crate) fn create_fetch_with_init(
    base: Arc<dyn FetchLike>,
    base_headers: Option<Vec<(String, String)>>,
) -> Arc<dyn FetchLike> {
    match base_headers {
        Some(base_headers) => Arc::new(FetchWithInit { base, base_headers }),
        None => base,
    }
}

struct FetchWithInit {
    base: Arc<dyn FetchLike>,
    base_headers: Vec<(String, String)>,
}

impl FetchLike for FetchWithInit {
    fn fetch(&self, mut request: FetchRequest) -> BoxFuture<'_, Result<FetchResponse, FetchError>> {
        // Headers need special handling - merge instead of replace
        let own = std::mem::take(&mut request.headers);
        let mut headers = self
            .base_headers
            .iter()
            .filter(|(name, _)| !own.iter().any(|(own, _)| own.eq_ignore_ascii_case(name)))
            .cloned()
            .collect::<Vec<_>>();
        headers.extend(own);
        request.headers = headers;
        self.base.fetch(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Recorder(Mutex<Vec<Vec<(String, String)>>>);

    impl FetchLike for Recorder {
        fn fetch(&self, request: FetchRequest) -> BoxFuture<'_, Result<FetchResponse, FetchError>> {
            self.0.lock().unwrap().push(request.headers);
            Box::pin(async {
                Ok(FetchResponse {
                    status: 200,
                    headers: reqwest::header::HeaderMap::new(),
                    body: String::new(),
                })
            })
        }
    }

    #[tokio::test]
    async fn the_base_init_headers_go_under_the_request_headers() {
        let recorder = Arc::new(Recorder(Mutex::new(Vec::new())));
        let fetch = create_fetch_with_init(
            recorder.clone(),
            Some(vec![
                ("User-Agent".to_string(), "ua".to_string()),
                ("Authorization".to_string(), "Bearer static".to_string()),
            ]),
        );
        fetch
            .fetch(FetchRequest {
                method: reqwest::Method::POST,
                url: url::Url::parse("https://as.example/token").unwrap(),
                headers: vec![("authorization".to_string(), "Basic client".to_string())],
                body: None,
            })
            .await
            .unwrap();
        assert_eq!(
            recorder.0.lock().unwrap().as_slice(),
            [vec![
                ("User-Agent".to_string(), "ua".to_string()),
                ("authorization".to_string(), "Basic client".to_string()),
            ]]
        );
    }
}
