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

/// A fetch's response: its status and headers, as `fetch` resolves with
/// them, and its body, read only when [`Self::text`] asks for it — as a
/// `Response`'s is. A caller that does not read it drops it, as the SDK's
/// `response.body?.cancel()` does.
pub(crate) struct FetchResponse {
    pub(crate) status: u16,
    pub(crate) headers: reqwest::header::HeaderMap,
    body: FetchBody,
}

enum FetchBody {
    /// A body already text: a response built from one (`new Response(text,
    /// response)`), or a test's.
    Text(String),
    /// The network's, not yet read, and the error a timeout while reading
    /// it gives.
    Unread(
        reqwest::Response,
        Box<dyn FnOnce() -> anyhow::Error + Send + Sync>,
        Option<BodyAbort>,
    ),
}

/// The fetch's abort signal, still live while the body is read: what
/// resolves once it aborts, and the error the read then fails with.
pub(crate) struct BodyAbort {
    pub(crate) aborted: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>,
    pub(crate) error: fn() -> anyhow::Error,
}

impl std::fmt::Debug for FetchResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FetchResponse")
            .field("status", &self.status)
            .field("headers", &self.headers)
            .finish_non_exhaustive()
    }
}

impl FetchResponse {
    /// A response whose body is `body` (`new Response(body, { status,
    /// headers })`).
    pub(crate) fn from_text(
        status: u16,
        headers: reqwest::header::HeaderMap,
        body: String,
    ) -> Self {
        Self {
            status,
            headers,
            body: FetchBody::Text(body),
        }
    }

    /// `response.ok`.
    pub(crate) fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The response with `abort` bounding its body's read, as the fetch's
    /// signal does once `fetch` has resolved.
    pub(crate) fn with_body_abort(mut self, abort: BodyAbort) -> Self {
        if let FetchBody::Unread(_, _, slot) = &mut self.body {
            *slot = Some(abort);
        }
        self
    }

    /// `response.text()`: the body decoded as UTF-8 whatever the charset
    /// says, a leading BOM dropped and bad bytes replaced.
    pub(crate) async fn text(self) -> Result<String, FetchError> {
        let (response, on_timeout, abort) = match self.body {
            FetchBody::Text(text) => return Ok(text),
            FetchBody::Unread(response, on_timeout, abort) => (response, on_timeout, abort),
        };
        let read = match abort {
            None => response.bytes().await,
            Some(abort) => tokio::select! {
                biased;
                () = (abort.aborted)() => return Err(FetchError::Other((abort.error)())),
                read = response.bytes() => read,
            },
        };
        match read {
            Ok(bytes) => {
                let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
                Ok(String::from_utf8_lossy(bytes).into_owned())
            }
            Err(error) if error.is_timeout() => Err(FetchError::Other(on_timeout())),
            Err(error) => Err(FetchError::Other(error.into())),
        }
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
/// which is `on_timeout`'s error — as is a timeout reading the body later.
/// It resolves with the response headers; the body is the caller's to read.
pub(crate) async fn send_with(
    client: &reqwest::Client,
    request: FetchRequest,
    on_timeout: impl FnOnce() -> anyhow::Error + Send + Sync + 'static,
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
    Ok(FetchResponse {
        status,
        headers,
        body: FetchBody::Unread(response, Box::new(on_timeout), None),
    })
}

/// Maps to: undici's `headersTimeout` and `bodyTimeout` defaults, 300 s each
/// (`undici/lib/dispatcher/client.js:238-239`), which Node's `fetch` runs
/// under: no call's own signal bounds a read past the headers once a
/// wrapper's timer is cleared there (`wrapFetchWithTimeout`'s `cleanup()`).
/// reqwest's per-read timeout is the nearest bound: it waits for the headers
/// and for each read of the body.
const UNDICI_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

/// The global `fetch`, which the SDK falls back to when no `fetchFn` is
/// given: the proxy and TLS options CC configures for it
/// (`configureGlobalAgents`), no timeout of its own — undici's read bounds
/// ([`UNDICI_READ_TIMEOUT`]) only.
pub(crate) struct GlobalFetch;

impl FetchLike for GlobalFetch {
    fn fetch(&self, request: FetchRequest) -> BoxFuture<'_, Result<FetchResponse, FetchError>> {
        Box::pin(async move {
            let client = crate::utils::proxy::get_proxy_fetch_options(false)
                .and_then(|builder| Ok(builder.read_timeout(UNDICI_READ_TIMEOUT).build()?))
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
                Ok(FetchResponse::from_text(
                    200,
                    reqwest::header::HeaderMap::new(),
                    String::new(),
                ))
            })
        }
    }

    /// `fetch` resolves with the response once its headers are in; the body
    /// is read when asked for (`response.text()`), so a body that never ends
    /// holds up only a caller that reads it.
    #[tokio::test]
    async fn a_fetch_resolves_with_the_headers_before_the_body_ends() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = url::Url::parse(&format!(
            "http://{}/messages",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 1024];
            let _ = socket.read(&mut request).await.unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 202 Accepted\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nAcce\r\n",
                )
                .await
                .unwrap();
            // The rest of the body only once the test says so.
            let _ = released.await;
            socket.write_all(b"4\r\npted\r\n0\r\n\r\n").await.unwrap();
        });
        let request = FetchRequest {
            method: reqwest::Method::POST,
            url,
            headers: Vec::new(),
            body: Some("{}".to_string()),
        };
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            GlobalFetch.fetch(request),
        )
        .await
        .expect("resolved with the headers")
        .unwrap();
        assert_eq!(response.status, 202);
        release.send(()).unwrap();
        assert_eq!(response.text().await.unwrap(), "Accepted");
        server.await.unwrap();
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
