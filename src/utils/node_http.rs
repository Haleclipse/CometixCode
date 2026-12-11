//! Maps to: Node's `http` built-in, the server side CC's three loopback
//! callback servers stand on (`http.createServer`):
//! `services/oauth/auth-code-listener.ts`, the MCP OAuth callback server in
//! `services/mcp/auth.ts`, and `services/mcp/xaaIdpLogin.ts`'s. What a
//! request handler is handed, and what the server answers before any handler
//! runs, as Node 24.12 does it:
//! - its llhttp 9.3.0 reads the head (`src/llhttp/http.ts`, `url.ts`,
//!   `constants.ts`, `src/native/http.c`, strict: no lenient flags);
//! - its binding counts the URL, every header name and every header value as
//!   llhttp hands them over, and refuses the head once the count reaches
//!   `--max-http-header-size`, 16 KiB (`node_http_parser.cc` `TrackHeader`);
//! - `lib/_http_server.js` answers a head that fails with 400, or 431 for the
//!   count (`socketOnError`), destroys a CONNECT, and for HTTP/1.1 answers a
//!   missing Host with 400 and an `Expect` with 100 Continue or 417
//!   (`parserOnIncoming`); `_http_common.js` and `_http_incoming.js` build
//!   `req.headers` from the first 1000 header lines.
//!
//! Expected values come from Node itself: its llhttp binding fed every case
//! with the chunks exact, and a real server
//! (`tests/fixtures/oracles/generators/r15_*.mjs`). Bun has its own parser
//! and differs in about a quarter of the hand-written cases
//! (`docs/research/r15-node-http-head-census-2026-12-11.md`); CC's npm
//! package runs on Node.
//!
//! What this leaves out (census §6): the connection after the first request
//! — Node keeps it alive and reads the next one, also after its own 400 or
//! 417, while here the connection ends with the first request (the
//! handlers answer with `Connection: close`); the body, whose llhttp errors
//! come after the handler has run; and `headersTimeout` (60 s, checked
//! every 30 s: a head that stalls gets 408).

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// `--max-http-header-size`'s default (`TrackHeader` refuses at this count).
const MAX_HTTP_HEADER_SIZE: usize = 16 * 1024;

/// `_http_common.js` `MAX_HEADER_PAIRS`: entries of the flat name/value list
/// `req.headers` is built from, so 1000 header lines.
const MAX_HEADER_PAIRS: usize = 2000;

/// What libuv reads at a time (`uv_read_start` hands Node 64 KiB buffers);
/// each read is one `parser.execute` chunk.
const READ_SIZE: usize = 64 * 1024;

/// llhttp's `METHODS`, in its enum order (`constants.ts:83-143`).
const METHODS: [&str; 47] = [
    "DELETE",
    "GET",
    "HEAD",
    "POST",
    "PUT",
    "CONNECT",
    "OPTIONS",
    "TRACE",
    "COPY",
    "LOCK",
    "MKCOL",
    "MOVE",
    "PROPFIND",
    "PROPPATCH",
    "SEARCH",
    "UNLOCK",
    "BIND",
    "REBIND",
    "UNBIND",
    "ACL",
    "REPORT",
    "MKACTIVITY",
    "CHECKOUT",
    "MERGE",
    "M-SEARCH",
    "NOTIFY",
    "SUBSCRIBE",
    "UNSUBSCRIBE",
    "PATCH",
    "PURGE",
    "MKCALENDAR",
    "LINK",
    "UNLINK",
    "SOURCE",
    "PRI",
    "DESCRIBE",
    "ANNOUNCE",
    "SETUP",
    "PLAY",
    "PAUSE",
    "TEARDOWN",
    "GET_PARAMETER",
    "SET_PARAMETER",
    "REDIRECT",
    "RECORD",
    "FLUSH",
    "QUERY",
];

/// `METHODS_HTTP` (`constants.ts:266-305`): the methods an `HTTP/x.x` line
/// may carry.
const METHODS_HTTP: [&str; 36] = [
    "DELETE",
    "GET",
    "HEAD",
    "POST",
    "PUT",
    "CONNECT",
    "OPTIONS",
    "TRACE",
    "COPY",
    "LOCK",
    "MKCOL",
    "MOVE",
    "PROPFIND",
    "PROPPATCH",
    "SEARCH",
    "UNLOCK",
    "BIND",
    "REBIND",
    "UNBIND",
    "ACL",
    "REPORT",
    "MKACTIVITY",
    "CHECKOUT",
    "MERGE",
    "M-SEARCH",
    "NOTIFY",
    "SUBSCRIBE",
    "UNSUBSCRIBE",
    "PATCH",
    "PURGE",
    "MKCALENDAR",
    "LINK",
    "UNLINK",
    "PRI",
    "SOURCE",
    "QUERY",
];

/// `METHODS_RTSP` (`constants.ts:311-328`).
const METHODS_RTSP: [&str; 14] = [
    "OPTIONS",
    "DESCRIBE",
    "ANNOUNCE",
    "SETUP",
    "PLAY",
    "PAUSE",
    "TEARDOWN",
    "GET_PARAMETER",
    "SET_PARAMETER",
    "REDIRECT",
    "RECORD",
    "FLUSH",
    "GET",
    "POST",
];

/// `METHODS_ICE` (`constants.ts:307-309`).
const METHODS_ICE: [&str; 1] = ["SOURCE"];

/// `req_pri_upgrade`'s match (`http.ts:533-537`): the rest of the HTTP/2
/// connection preface.
const PRI_PREFACE: &[u8] = b"\r\n\r\nSM\r\n\r\n";

/// `SPECIAL_HEADERS` (`constants.ts:537-543`), matched lower-cased.
const SPECIAL_HEADERS: [(&str, HeaderState); 5] = [
    ("connection", HeaderState::Connection),
    ("content-length", HeaderState::ContentLength),
    ("proxy-connection", HeaderState::Connection),
    ("transfer-encoding", HeaderState::TransferEncoding),
    ("upgrade", HeaderState::Upgrade),
];

/// The `Connection` tokens `header_value_connection` matches
/// (`http.ts:786-806`), lower-cased.
const CONNECTION_TOKENS: [(&[u8], HeaderState); 3] = [
    (b"close", HeaderState::ConnectionClose),
    (b"upgrade", HeaderState::ConnectionUpgrade),
    (b"keep-alive", HeaderState::ConnectionKeepAlive),
];

// llhttp's `FLAGS` (`constants.ts`) that a request head sets.
const F_CONNECTION_KEEP_ALIVE: u16 = 1 << 0;
const F_CONNECTION_CLOSE: u16 = 1 << 1;
const F_CONNECTION_UPGRADE: u16 = 1 << 2;
const F_CHUNKED: u16 = 1 << 3;
const F_UPGRADE: u16 = 1 << 4;
const F_CONTENT_LENGTH: u16 = 1 << 5;
const F_TRANSFER_ENCODING: u16 = 1 << 9;

fn is_alpha(byte: u8) -> bool {
    byte.is_ascii_alphabetic()
}

/// `URL_CHAR` (`constants.ts:475-482`).
fn is_url_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!\"$%&'()*+,-./:;<=>@[\\]^_`{|}~".contains(&byte)
}

/// `USERINFO_CHARS` (`constants.ts:470-472`): `ALPHANUM`, `MARK`, `%;:&=+$,`.
fn is_userinfo_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"-_.!~*'()%;:&=+$,".contains(&byte)
}

/// `TOKEN` (`constants.ts:494-499`).
fn is_token(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

/// `HEADER_CHARS` (`constants.ts:505-510`): tab, and 0x20-0xFF but DEL.
fn is_header_char(byte: u8) -> bool {
    byte == b'\t' || (byte >= 0x20 && byte != 0x7f)
}

/// `CONNECTION_TOKEN_CHARS` (`constants.ts:513-514`).
fn is_connection_token_char(byte: u8) -> bool {
    is_header_char(byte) && byte != b','
}

/// Node reads the head's bytes as latin1 (`OneByteString`).
fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| char::from(byte)).collect()
}

/// llhttp's error codes (`constants.ts` `ERROR`) a request head can end in,
/// and the binding's `HPE_HEADER_OVERFLOW`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParseError {
    InvalidEofState,
    InvalidMethod,
    InvalidConstant,
    InvalidVersion,
    PausedH2Upgrade,
    InvalidUrl,
    Strict,
    InvalidHeaderToken,
    UnexpectedSpace,
    CrExpected,
    LfExpected,
    InvalidContentLength,
    UnexpectedContentLength,
    InvalidTransferEncoding,
    HeaderOverflow,
}

impl ParseError {
    #[cfg(test)]
    fn code(self) -> &'static str {
        match self {
            Self::InvalidEofState => "HPE_INVALID_EOF_STATE",
            Self::InvalidMethod => "HPE_INVALID_METHOD",
            Self::InvalidConstant => "HPE_INVALID_CONSTANT",
            Self::InvalidVersion => "HPE_INVALID_VERSION",
            Self::PausedH2Upgrade => "HPE_PAUSED_H2_UPGRADE",
            Self::InvalidUrl => "HPE_INVALID_URL",
            Self::Strict => "HPE_STRICT",
            Self::InvalidHeaderToken => "HPE_INVALID_HEADER_TOKEN",
            Self::UnexpectedSpace => "HPE_UNEXPECTED_SPACE",
            Self::CrExpected => "HPE_CR_EXPECTED",
            Self::LfExpected => "HPE_LF_EXPECTED",
            Self::InvalidContentLength => "HPE_INVALID_CONTENT_LENGTH",
            Self::UnexpectedContentLength => "HPE_UNEXPECTED_CONTENT_LENGTH",
            Self::InvalidTransferEncoding => "HPE_INVALID_TRANSFER_ENCODING",
            Self::HeaderOverflow => "HPE_HEADER_OVERFLOW",
        }
    }
}

/// `HEADER_STATE` (`constants.ts:253-263`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HeaderState {
    General,
    Connection,
    ContentLength,
    TransferEncoding,
    Upgrade,
    ConnectionKeepAlive,
    ConnectionClose,
    ConnectionUpgrade,
    TransferEncodingChunked,
}

/// The span llparse has open (`http.ts` `span.*`): its bytes go to the
/// binding's callback when it ends, or at the end of each `execute`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Span {
    None,
    Url,
    Field,
    Value,
}

/// llhttp's nodes a request head passes through, named after them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Start,
    Method,
    FirstSpaceBeforeUrl,
    SpacesBeforeUrl,
    UrlStart,
    UrlSchema,
    UrlSchemaDelim {
        slashes: u8,
    },
    UrlServer {
        after_at: bool,
    },
    UrlPath,
    UrlQuery,
    UrlFragment,
    UrlSkipLfToHttp09,
    UrlToHttp,
    UrlToHttp09,
    HttpStart,
    Protocol,
    AfterProtocol,
    HttpMajor,
    HttpDot,
    HttpMinor,
    PriUpgrade {
        matched: usize,
    },
    HttpComplete,
    HttpCompleteCrlf,
    HeadersStart,
    FieldStart,
    Field,
    ValueDiscardWs,
    ValueDiscardWsAlmostDone,
    ValueDiscardLws,
    ValueStart,
    TeChunked {
        matched: usize,
    },
    TeChunkedLast,
    TeToken,
    TeTokenOws,
    ContentLength,
    ContentLengthWs,
    Connection {
        token: Option<usize>,
        matched: usize,
    },
    ConnectionWs,
    ConnectionToken,
    Value,
    ValueOtherwise,
    ValueAlmostDone,
    ValueLws,
    HeadersAlmostDone,
}

/// Whether a step took its byte (`match`/`select`) or left it for the next
/// node (`peek`, `otherwise`).
enum Step {
    Consumed,
    Again,
    HeadersComplete,
}

/// What `kOnHeadersComplete` hands Node (`_http_common.js:75-122`): the
/// request line, the header lines as the binding delivers them (names as
/// sent, values with trailing spaces and tabs cut, latin1), llhttp's
/// `upgrade` (`http.c:11-26`) and `llhttp_should_keep_alive`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RequestHead {
    pub(crate) method: &'static str,
    pub(crate) url: String,
    pub(crate) major: u8,
    pub(crate) minor: u8,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) upgrade: bool,
    pub(crate) keep_alive: bool,
}

/// What one `parser.execute` call ends in.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Execute {
    /// The head is not over; more bytes may come.
    Open,
    Complete(RequestHead),
    Error(ParseError),
}

/// llhttp reading one request head, and the binding's count.
pub(crate) struct HeadParser {
    state: State,
    /// `finish` is `UNSAFE` once a message began (`http.ts:266-280`).
    begun: bool,
    error: Option<ParseError>,
    method: Vec<u8>,
    method_name: &'static str,
    url: Vec<u8>,
    protocol: Vec<u8>,
    major: u8,
    minor: u8,
    field: Vec<u8>,
    value: Vec<u8>,
    header_state: HeaderState,
    flags: u16,
    content_length: u64,
    headers: Vec<(String, String)>,
    span: Span,
    /// The open span's bytes not yet handed to the callback.
    span_pending: usize,
    /// `TrackHeader`'s `header_nread_`.
    header_nread: usize,
}

impl HeadParser {
    pub(crate) fn new() -> Self {
        Self {
            state: State::Start,
            begun: false,
            error: None,
            method: Vec::new(),
            method_name: "",
            url: Vec::new(),
            protocol: Vec::new(),
            major: 0,
            minor: 0,
            field: Vec::new(),
            value: Vec::new(),
            header_state: HeaderState::General,
            flags: 0,
            content_length: 0,
            headers: Vec::new(),
            span: Span::None,
            span_pending: 0,
            header_nread: 0,
        }
    }

    /// `parser.execute(chunk)`: the bytes up to the end of the head, then,
    /// if the head is still open, the open span's bytes counted (llparse
    /// hands a span over at the end of every `execute`).
    pub(crate) fn execute(&mut self, data: &[u8]) -> Execute {
        if let Some(error) = self.error {
            return Execute::Error(error);
        }
        let mut position = 0;
        while position < data.len() {
            match self.step(data[position]) {
                Ok(Step::Consumed) => position += 1,
                Ok(Step::Again) => {}
                Ok(Step::HeadersComplete) => return Execute::Complete(self.head()),
                Err(error) => {
                    self.error = Some(error);
                    return Execute::Error(error);
                }
            }
        }
        if self.span != Span::None
            && let Err(error) = self.track_pending()
        {
            self.error = Some(error);
            return Execute::Error(error);
        }
        Execute::Open
    }

    /// `parser.finish()` at the socket's end (`llhttp_finish`): an error
    /// once a message began, unless one was already given.
    pub(crate) fn finish(&mut self) -> Result<(), ParseError> {
        if self.error.is_none() && self.begun {
            return Err(ParseError::InvalidEofState);
        }
        Ok(())
    }

    /// `TrackHeader(len)` for the open span's bytes.
    fn track_pending(&mut self) -> Result<(), ParseError> {
        self.header_nread += std::mem::take(&mut self.span_pending);
        if self.header_nread >= MAX_HTTP_HEADER_SIZE {
            return Err(ParseError::HeaderOverflow);
        }
        Ok(())
    }

    /// A span's end: its callback, then where llhttp goes next.
    fn end_span(&mut self) -> Result<(), ParseError> {
        self.span = Span::None;
        self.track_pending()
    }

    /// `span.X.end(p.error(…))`: the callback runs first, so the count can
    /// refuse before the error does.
    fn end_span_then(&mut self, error: ParseError) -> ParseError {
        match self.end_span() {
            Err(overflow) => overflow,
            Ok(()) => error,
        }
    }

    fn push_url(&mut self, byte: u8) {
        self.url.push(byte);
        self.span_pending += 1;
    }

    fn push_value(&mut self, byte: u8) {
        self.value.push(byte);
        self.span_pending += 1;
    }

    /// `setHeaderFlags` (`http.ts:1233-1247`).
    fn set_header_flags(&mut self) {
        let flag = match self.header_state {
            HeaderState::ConnectionKeepAlive => F_CONNECTION_KEEP_ALIVE,
            HeaderState::ConnectionClose => F_CONNECTION_CLOSE,
            HeaderState::ConnectionUpgrade => F_CONNECTION_UPGRADE,
            HeaderState::TransferEncodingChunked => {
                self.flags |= F_CHUNKED;
                return;
            }
            _ => return,
        };
        self.flags |= flag;
        self.header_state = HeaderState::Connection;
    }

    /// A header line's value is in: the binding keeps the pair, the value's
    /// trailing spaces and tabs cut (`ToTrimmedString`).
    fn complete_header(&mut self) {
        let mut value = std::mem::take(&mut self.value);
        while matches!(value.last(), Some(b' ' | b'\t')) {
            value.pop();
        }
        let field = std::mem::take(&mut self.field);
        self.headers.push((latin1(&field), latin1(&value)));
    }

    /// `before_headers_complete` and `llhttp_should_keep_alive`
    /// (`http.c:11-26`, `:129-170`): a request never needs EOF for its body.
    fn head(&mut self) -> RequestHead {
        let upgrade = (self.flags & F_UPGRADE != 0 && self.flags & F_CONNECTION_UPGRADE != 0)
            || self.method_name == "CONNECT";
        let keep_alive = if self.major > 0 && self.minor > 0 {
            self.flags & F_CONNECTION_CLOSE == 0
        } else {
            self.flags & F_CONNECTION_KEEP_ALIVE != 0
        };
        RequestHead {
            method: self.method_name,
            url: latin1(&self.url),
            major: self.major,
            minor: self.minor,
            headers: std::mem::take(&mut self.headers),
            upgrade,
            keep_alive,
        }
    }

    /// The URL is over (`url.ts:153-176` `endTo`): its span ends, then
    /// llhttp takes the separator — a space to `to_http`, a CRLF or a bare
    /// LF to `to_http_09`.
    fn end_url(&mut self, byte: u8) -> Result<Step, ParseError> {
        self.end_span()?;
        self.state = match byte {
            b' ' => State::UrlToHttp,
            b'\r' => State::UrlSkipLfToHttp09,
            _ => State::UrlToHttp09,
        };
        Ok(Step::Consumed)
    }

    fn step(&mut self, byte: u8) -> Result<Step, ParseError> {
        use ParseError as E;
        match self.state {
            // `start` (`http.ts:266-273`).
            State::Start => {
                if matches!(byte, b'\r' | b'\n') {
                    return Ok(Step::Consumed);
                }
                self.begun = true;
                self.state = State::Method;
                Ok(Step::Again)
            }
            // `after_start_req`'s `select(METHOD_MAP)` (`http.ts:425-429`):
            // the longest method the bytes spell, or an error at the first
            // byte no method continues with.
            State::Method => {
                self.method.push(byte);
                if METHODS
                    .iter()
                    .any(|method| method.as_bytes().starts_with(&self.method))
                {
                    return Ok(Step::Consumed);
                }
                self.method.pop();
                match METHODS
                    .iter()
                    .find(|method| method.as_bytes() == self.method.as_slice())
                {
                    Some(method) => {
                        self.method_name = method;
                        self.state = State::FirstSpaceBeforeUrl;
                        Ok(Step::Again)
                    }
                    None => Err(E::InvalidMethod),
                }
            }
            State::FirstSpaceBeforeUrl => {
                if byte != b' ' {
                    return Err(E::InvalidMethod);
                }
                self.state = State::SpacesBeforeUrl;
                Ok(Step::Consumed)
            }
            // `req_spaces_before_url` (`http.ts:435-440`): a CONNECT's URL
            // is an authority, read from `server`.
            State::SpacesBeforeUrl => {
                if byte == b' ' {
                    return Ok(Step::Consumed);
                }
                self.span = Span::Url;
                self.state = if self.method_name == "CONNECT" {
                    State::UrlServer { after_at: false }
                } else {
                    State::UrlStart
                };
                Ok(Step::Again)
            }
            // `start` (`url.ts:79-82`).
            State::UrlStart => {
                if matches!(byte, b'/' | b'*') {
                    self.push_url(byte);
                    self.state = State::UrlPath;
                    return Ok(Step::Consumed);
                }
                if is_alpha(byte) {
                    self.push_url(byte);
                    self.state = State::UrlSchema;
                    return Ok(Step::Consumed);
                }
                Err(E::InvalidUrl)
            }
            State::UrlSchema => {
                if is_alpha(byte) || byte == b':' {
                    self.push_url(byte);
                    if byte == b':' {
                        self.state = State::UrlSchemaDelim { slashes: 0 };
                    }
                    return Ok(Step::Consumed);
                }
                Err(E::InvalidUrl)
            }
            State::UrlSchemaDelim { slashes } => {
                if byte != b'/' {
                    return Err(E::InvalidUrl);
                }
                self.push_url(byte);
                self.state = if slashes == 0 {
                    State::UrlSchemaDelim { slashes: 1 }
                } else {
                    State::UrlServer { after_at: false }
                };
                Ok(Step::Consumed)
            }
            // `server` and `server_with_at` (`url.ts:93-107`).
            State::UrlServer { after_at } => match byte {
                b' ' | b'\r' | b'\n' => self.end_url(byte),
                b'/' => {
                    self.push_url(byte);
                    self.state = State::UrlPath;
                    Ok(Step::Consumed)
                }
                b'?' => {
                    self.push_url(byte);
                    self.state = State::UrlQuery;
                    Ok(Step::Consumed)
                }
                b'@' if after_at => Err(E::InvalidUrl),
                b'@' => {
                    self.push_url(byte);
                    self.state = State::UrlServer { after_at: true };
                    Ok(Step::Consumed)
                }
                _ if is_userinfo_char(byte) || matches!(byte, b'[' | b']') => {
                    self.push_url(byte);
                    self.state = State::UrlServer { after_at: false };
                    Ok(Step::Consumed)
                }
                _ => Err(E::InvalidUrl),
            },
            // `path`, then `query_or_fragment` (`url.ts:109-118`).
            State::UrlPath => {
                if is_url_char(byte) {
                    self.push_url(byte);
                    return Ok(Step::Consumed);
                }
                match byte {
                    b'?' => {
                        self.push_url(byte);
                        self.state = State::UrlQuery;
                        Ok(Step::Consumed)
                    }
                    b'#' => {
                        self.push_url(byte);
                        self.state = State::UrlFragment;
                        Ok(Step::Consumed)
                    }
                    b' ' | b'\r' | b'\n' => self.end_url(byte),
                    _ => Err(E::InvalidUrl),
                }
            }
            State::UrlQuery => {
                if is_url_char(byte) || byte == b'?' {
                    self.push_url(byte);
                    return Ok(Step::Consumed);
                }
                match byte {
                    b'#' => {
                        self.push_url(byte);
                        self.state = State::UrlFragment;
                        Ok(Step::Consumed)
                    }
                    b' ' | b'\r' | b'\n' => self.end_url(byte),
                    _ => Err(E::InvalidUrl),
                }
            }
            State::UrlFragment => {
                if is_url_char(byte) || matches!(byte, b'?' | b'#') {
                    self.push_url(byte);
                    return Ok(Step::Consumed);
                }
                match byte {
                    b' ' | b'\r' | b'\n' => self.end_url(byte),
                    _ => Err(E::InvalidUrl),
                }
            }
            // `skip_lf_to_http09`'s `match('\r\n')` (`url.ts:149-151`).
            State::UrlSkipLfToHttp09 => {
                if byte != b'\n' {
                    return Err(E::InvalidUrl);
                }
                self.state = State::UrlToHttp09;
                Ok(Step::Consumed)
            }
            // `to_http` and `to_http_09` are URL nodes too (`url.ts:140-141`),
            // and every URL node refuses a tab or a form feed
            // (`url.ts:213-219`): the byte after the separator is checked
            // before the line goes on. HTTP/0.9 then has no version to read
            // (`http.ts:449-456`).
            State::UrlToHttp | State::UrlToHttp09 => {
                if matches!(byte, b'\t' | 0x0c) {
                    return Err(E::InvalidUrl);
                }
                if self.state == State::UrlToHttp {
                    self.state = State::HttpStart;
                } else {
                    self.major = 0;
                    self.minor = 9;
                    self.state = State::HeadersStart;
                }
                Ok(Step::Again)
            }
            // `req_http_start` and `req_after_http_start` (`http.ts:473-484`).
            State::HttpStart => {
                if byte == b' ' {
                    return Ok(Step::Consumed);
                }
                self.state = State::Protocol;
                Ok(Step::Again)
            }
            State::Protocol => {
                self.protocol.push(byte);
                let protocols: [(&[u8], &[&str]); 3] = [
                    (b"HTTP", &METHODS_HTTP),
                    (b"RTSP", &METHODS_RTSP),
                    (b"ICE", &METHODS_ICE),
                ];
                if let Some((_, methods)) = protocols
                    .iter()
                    .find(|(name, _)| *name == self.protocol.as_slice())
                {
                    // `checkMethod` (`http.ts:459-471`).
                    if !methods.contains(&self.method_name) {
                        return Err(E::InvalidConstant);
                    }
                    self.state = State::AfterProtocol;
                    return Ok(Step::Consumed);
                }
                if protocols
                    .iter()
                    .any(|(name, _)| name.starts_with(&self.protocol))
                {
                    return Ok(Step::Consumed);
                }
                Err(E::InvalidConstant)
            }
            State::AfterProtocol => {
                if byte != b'/' {
                    return Err(E::InvalidConstant);
                }
                self.state = State::HttpMajor;
                Ok(Step::Consumed)
            }
            State::HttpMajor => {
                if !byte.is_ascii_digit() {
                    return Err(E::InvalidVersion);
                }
                self.major = byte - b'0';
                self.state = State::HttpDot;
                Ok(Step::Consumed)
            }
            State::HttpDot => {
                if byte != b'.' {
                    return Err(E::InvalidVersion);
                }
                self.state = State::HttpMinor;
                Ok(Step::Consumed)
            }
            // `checkVersion` (`http.ts:296-317`): 0.9, 1.0, 1.1 and 2.0.
            State::HttpMinor => {
                if !byte.is_ascii_digit() {
                    return Err(E::InvalidVersion);
                }
                self.minor = byte - b'0';
                if !matches!((self.major, self.minor), (0, 9) | (1, 0) | (1, 1) | (2, 0)) {
                    return Err(E::InvalidVersion);
                }
                self.state = if self.method_name == "PRI" {
                    State::PriUpgrade { matched: 0 }
                } else {
                    State::HttpComplete
                };
                Ok(Step::Consumed)
            }
            // A full preface pauses for an HTTP/2 upgrade, which Node's
            // server takes as an error (`http.ts:533-537`).
            State::PriUpgrade { matched } => {
                if byte != PRI_PREFACE[matched] {
                    return Err(E::InvalidVersion);
                }
                if matched + 1 == PRI_PREFACE.len() {
                    return Err(E::PausedH2Upgrade);
                }
                self.state = State::PriUpgrade {
                    matched: matched + 1,
                };
                Ok(Step::Consumed)
            }
            State::HttpComplete => {
                if byte != b'\r' {
                    return Err(E::InvalidVersion);
                }
                self.state = State::HttpCompleteCrlf;
                Ok(Step::Consumed)
            }
            State::HttpCompleteCrlf => {
                if byte != b'\n' {
                    return Err(E::Strict);
                }
                self.state = State::HeadersStart;
                Ok(Step::Consumed)
            }
            // `headers_start` and `header_field_start` (`http.ts:553-570`).
            State::HeadersStart => {
                if byte == b' ' {
                    return Err(E::UnexpectedSpace);
                }
                self.state = State::FieldStart;
                Ok(Step::Again)
            }
            State::FieldStart => match byte {
                b'\r' => {
                    self.state = State::HeadersAlmostDone;
                    Ok(Step::Consumed)
                }
                b'\n' | b':' => Err(E::InvalidHeaderToken),
                _ => {
                    self.span = Span::Field;
                    self.state = State::Field;
                    Ok(Step::Again)
                }
            },
            // `header_field`, `header_field_colon` and
            // `header_field_general` (`http.ts:574-648`): token bytes up to
            // the colon. A special header's name met by a space ends its
            // span before the error; any other bad byte errs at once.
            State::Field => {
                if is_token(byte) {
                    self.field.push(byte);
                    self.span_pending += 1;
                    return Ok(Step::Consumed);
                }
                let special = SPECIAL_HEADERS
                    .iter()
                    .find(|(name, _)| self.field.eq_ignore_ascii_case(name.as_bytes()))
                    .map(|(_, state)| *state);
                if byte == b':' {
                    self.end_span()?;
                    self.header_state = special.unwrap_or(HeaderState::General);
                    // `checkInvalidTransferEncoding` / `checkInvalidContentLength`.
                    match self.header_state {
                        HeaderState::TransferEncoding if self.flags & F_CONTENT_LENGTH != 0 => {
                            return Err(E::InvalidTransferEncoding);
                        }
                        HeaderState::ContentLength if self.flags & F_TRANSFER_ENCODING != 0 => {
                            return Err(E::InvalidContentLength);
                        }
                        _ => {}
                    }
                    self.state = State::ValueDiscardWs;
                    return Ok(Step::Consumed);
                }
                if byte == b' ' && special.is_some() {
                    return Err(self.end_span_then(E::InvalidHeaderToken));
                }
                Err(E::InvalidHeaderToken)
            }
            // `header_value_discard_ws` and its neighbours
            // (`http.ts:658-689`).
            State::ValueDiscardWs => match byte {
                b' ' | b'\t' => Ok(Step::Consumed),
                b'\r' => {
                    self.state = State::ValueDiscardWsAlmostDone;
                    Ok(Step::Consumed)
                }
                b'\n' => Err(E::InvalidHeaderToken),
                _ => {
                    self.span = Span::Value;
                    self.state = State::ValueStart;
                    Ok(Step::Again)
                }
            },
            State::ValueDiscardWsAlmostDone => {
                if byte != b'\n' {
                    return Err(E::Strict);
                }
                self.state = State::ValueDiscardLws;
                Ok(Step::Consumed)
            }
            // An empty value: `checkContentLengthEmptiness`, then the empty
            // span's callback.
            State::ValueDiscardLws => {
                if matches!(byte, b' ' | b'\t') {
                    return Err(E::InvalidHeaderToken);
                }
                if self.header_state == HeaderState::ContentLength {
                    return Err(E::InvalidContentLength);
                }
                self.set_header_flags();
                self.track_pending()?;
                self.complete_header();
                self.state = State::FieldStart;
                Ok(Step::Again)
            }
            // `header_value_start` (`http.ts:711-722`).
            State::ValueStart => {
                self.state = match self.header_state {
                    HeaderState::Upgrade => {
                        self.flags |= F_UPGRADE;
                        State::Value
                    }
                    HeaderState::TransferEncoding => {
                        // `forbidAfterChunkedInRequest`.
                        if self.flags & F_CHUNKED != 0 {
                            return Err(self.end_span_then(E::InvalidTransferEncoding));
                        }
                        self.flags |= F_TRANSFER_ENCODING;
                        self.flags &= !F_CHUNKED;
                        State::TeChunked { matched: 0 }
                    }
                    HeaderState::ContentLength => {
                        if self.flags & F_CONTENT_LENGTH != 0 {
                            return Err(E::UnexpectedContentLength);
                        }
                        State::ContentLength
                    }
                    HeaderState::Connection => State::Connection {
                        token: None,
                        matched: 0,
                    },
                    _ => State::Value,
                };
                Ok(Step::Again)
            }
            // `header_value_te_chunked` and after (`http.ts:728-750`).
            State::TeChunked { matched } => {
                if (byte | 0x20) == b"chunked"[matched] {
                    self.push_value(byte);
                    self.state = if matched + 1 == b"chunked".len() {
                        State::TeChunkedLast
                    } else {
                        State::TeChunked {
                            matched: matched + 1,
                        }
                    };
                    return Ok(Step::Consumed);
                }
                self.state = State::TeToken;
                Ok(Step::Again)
            }
            State::TeChunkedLast => match byte {
                b' ' => {
                    self.push_value(byte);
                    Ok(Step::Consumed)
                }
                b'\r' | b'\n' => {
                    self.header_state = HeaderState::TransferEncodingChunked;
                    self.state = State::ValueOtherwise;
                    Ok(Step::Again)
                }
                b',' => Err(self.end_span_then(E::InvalidTransferEncoding)),
                _ => {
                    self.state = State::TeToken;
                    Ok(Step::Again)
                }
            },
            State::TeToken => {
                if byte == b',' {
                    self.push_value(byte);
                    self.state = State::TeTokenOws;
                    return Ok(Step::Consumed);
                }
                if is_connection_token_char(byte) {
                    self.push_value(byte);
                    return Ok(Step::Consumed);
                }
                self.header_state = HeaderState::General;
                self.state = State::Value;
                Ok(Step::Again)
            }
            State::TeTokenOws => {
                if matches!(byte, b' ' | b'\t') {
                    self.push_value(byte);
                    return Ok(Step::Consumed);
                }
                self.state = State::TeChunked { matched: 0 };
                Ok(Step::Again)
            }
            // `header_value_content_length` (`http.ts:764-780`): an
            // unsigned 64-bit count.
            State::ContentLength => {
                if byte.is_ascii_digit() {
                    let Some(length) = self
                        .content_length
                        .checked_mul(10)
                        .and_then(|length| length.checked_add(u64::from(byte - b'0')))
                    else {
                        return Err(self.end_span_then(E::InvalidContentLength));
                    };
                    self.content_length = length;
                    self.push_value(byte);
                    return Ok(Step::Consumed);
                }
                self.state = State::ContentLengthWs;
                Ok(Step::Again)
            }
            State::ContentLengthWs => match byte {
                b' ' => {
                    self.push_value(byte);
                    Ok(Step::Consumed)
                }
                b'\r' | b'\n' => {
                    self.flags |= F_CONTENT_LENGTH;
                    self.state = State::ValueOtherwise;
                    Ok(Step::Again)
                }
                _ => Err(self.end_span_then(E::InvalidContentLength)),
            },
            // `header_value_connection` (`http.ts:786-818`): spaces and
            // tabs before a token, then `close`, `upgrade` or `keep-alive`,
            // lower-cased; a token that strays from them is any token.
            State::Connection { token, matched } => {
                let lower = byte.to_ascii_lowercase();
                match token {
                    None if matches!(byte, b' ' | b'\t') => {
                        self.push_value(byte);
                        Ok(Step::Consumed)
                    }
                    None => match CONNECTION_TOKENS
                        .iter()
                        .position(|(word, _)| word[0] == lower)
                    {
                        Some(index) => {
                            self.push_value(byte);
                            self.state = self.connection_after(index, 1);
                            Ok(Step::Consumed)
                        }
                        None => {
                            self.state = State::ConnectionToken;
                            Ok(Step::Again)
                        }
                    },
                    Some(index) if CONNECTION_TOKENS[index].0[matched] == lower => {
                        self.push_value(byte);
                        self.state = self.connection_after(index, matched + 1);
                        Ok(Step::Consumed)
                    }
                    Some(_) => {
                        self.state = State::ConnectionToken;
                        Ok(Step::Again)
                    }
                }
            }
            State::ConnectionWs => match byte {
                b',' => {
                    self.push_value(byte);
                    self.set_header_flags();
                    self.state = State::Connection {
                        token: None,
                        matched: 0,
                    };
                    Ok(Step::Consumed)
                }
                b' ' => {
                    self.push_value(byte);
                    Ok(Step::Consumed)
                }
                b'\r' | b'\n' => {
                    self.state = State::ValueOtherwise;
                    Ok(Step::Again)
                }
                _ => {
                    self.header_state = HeaderState::General;
                    self.state = State::ConnectionToken;
                    Ok(Step::Again)
                }
            },
            State::ConnectionToken => {
                if byte == b',' {
                    self.push_value(byte);
                    self.state = State::Connection {
                        token: None,
                        matched: 0,
                    };
                    return Ok(Step::Consumed);
                }
                if is_connection_token_char(byte) {
                    self.push_value(byte);
                    return Ok(Step::Consumed);
                }
                self.state = State::ValueOtherwise;
                Ok(Step::Again)
            }
            // `header_value` (`http.ts:821-823`).
            State::Value => {
                if is_header_char(byte) {
                    self.push_value(byte);
                    return Ok(Step::Consumed);
                }
                self.state = State::ValueOtherwise;
                Ok(Step::Again)
            }
            // `header_value_otherwise` (`http.ts:833-845`): the span ends
            // whatever comes.
            State::ValueOtherwise => match byte {
                b'\r' => {
                    self.end_span()?;
                    self.state = State::ValueAlmostDone;
                    Ok(Step::Consumed)
                }
                b'\n' => Err(self.end_span_then(E::CrExpected)),
                _ => Err(self.end_span_then(E::InvalidHeaderToken)),
            },
            State::ValueAlmostDone => {
                if byte != b'\n' {
                    return Err(E::LfExpected);
                }
                self.state = State::ValueLws;
                Ok(Step::Consumed)
            }
            // `header_value_lws` (`http.ts:856-865`): no folded lines.
            State::ValueLws => {
                if matches!(byte, b' ' | b'\t') {
                    return Err(E::InvalidHeaderToken);
                }
                self.set_header_flags();
                self.complete_header();
                self.state = State::FieldStart;
                Ok(Step::Again)
            }
            State::HeadersAlmostDone => {
                if byte != b'\n' {
                    return Err(E::Strict);
                }
                Ok(Step::HeadersComplete)
            }
        }
    }

    /// After `matched` bytes of `CONNECTION_TOKENS[index]`: the next byte
    /// of it, or, the token whole, `header_value_connection_ws` with the
    /// header state it stands for.
    fn connection_after(&mut self, index: usize, matched: usize) -> State {
        let (word, state) = CONNECTION_TOKENS[index];
        if matched == word.len() {
            self.header_state = state;
            State::ConnectionWs
        } else {
            State::Connection {
                token: Some(index),
                matched,
            }
        }
    }
}

/// What a `request` handler is given (`IncomingMessage`): `req.url`, and
/// `req.headers` built from the first [`MAX_HEADER_PAIRS`] entries of the
/// header list (`_http_common.js:106-112`, `_http_incoming.js` `_addHeaderLine`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IncomingMessage {
    head: RequestHead,
}

impl IncomingMessage {
    fn new(mut head: RequestHead) -> Self {
        head.headers.truncate(MAX_HEADER_PAIRS / 2);
        Self { head }
    }

    /// `req.url`: the request target as sent.
    pub(crate) fn url(&self) -> &str {
        &self.head.url
    }

    /// `req.headers.host`: the first Host line (Node drops the others).
    pub(crate) fn host(&self) -> Option<&str> {
        self.head
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("host"))
            .map(|(_, value)| value.as_str())
    }

    /// `req.headers.expect`: every Expect line, joined with `, `.
    fn expect(&self) -> Option<String> {
        let values = self
            .head
            .headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("expect"))
            .map(|(_, value)| value.as_str())
            .collect::<Vec<_>>();
        (!values.is_empty()).then(|| values.join(", "))
    }

    #[cfg(test)]
    fn method(&self) -> &'static str {
        self.head.method
    }

    /// `req.httpVersion` (`_http_common.js:96-98`).
    #[cfg(test)]
    fn http_version(&self) -> String {
        format!("{}.{}", self.head.major, self.head.minor)
    }
}

/// `socketOnError`'s answers (`_http_server.js:899-915`).
const BAD_REQUEST_RESPONSE: &[u8] = b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n";
const REQUEST_HEADER_FIELDS_TOO_LARGE_RESPONSE: &[u8] =
    b"HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n\r\n";

/// `res.writeContinue()`.
const CONTINUE_RESPONSE: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";

/// `continueExpression` (`_http_common.js`): `/(?:^|\W)100-continue(?:$|\W)/i`.
/// Without the `u` flag, `\W` is any non-ASCII-word character and `i` folds
/// ASCII only.
fn is_continue_expectation(expect: &str) -> bool {
    let chars = expect.chars().collect::<Vec<_>>();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let target = "100-continue".chars().collect::<Vec<_>>();
    (0..chars.len()).any(|start| {
        chars.len() >= start + target.len()
            && chars[start..start + target.len()]
                .iter()
                .zip(&target)
                .all(|(c, t)| c.eq_ignore_ascii_case(t))
            && (start == 0 || !word(chars[start - 1]))
            && chars
                .get(start + target.len())
                .is_none_or(|&next| !word(next))
    })
}

/// `new Date().toUTCString()`, the `Date` header `ServerResponse` sends.
fn utc_date() -> String {
    chrono::Utc::now()
        .format("%a, %d %b %Y %H:%M:%S GMT")
        .to_string()
}

/// `res.writeHead(status, headers); res.end()` as Node writes it for an
/// HTTP/1.1 request: the status line, the headers given, `Date`, the
/// connection, and an empty chunked body — none for a HEAD request
/// (`_http_outgoing.js` `_storeHeader`).
fn server_response(
    status: &str,
    connection_given: bool,
    keep_alive: bool,
    head_request: bool,
) -> Vec<u8> {
    let mut response = format!("HTTP/1.1 {status}\r\n");
    if connection_given {
        response.push_str("Connection: close\r\n");
    }
    response.push_str(&format!("Date: {}\r\n", utc_date()));
    if !connection_given {
        response.push_str(if keep_alive {
            "Connection: keep-alive\r\nKeep-Alive: timeout=5\r\n"
        } else {
            "Connection: close\r\n"
        });
    }
    if head_request {
        response.push_str("\r\n");
    } else {
        response.push_str("Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n");
    }
    response.into_bytes()
}

/// What Node's server does with a complete head before a handler runs
/// (`_http_server.js:1084-1213` `parserOnIncoming`).
enum Incoming {
    /// A CONNECT with no `connect` listener: the socket is destroyed.
    Destroy,
    /// Node answers on its own and no handler runs.
    Respond(Vec<u8>),
    /// The handler runs, after `first` is written.
    Request {
        first: Option<&'static [u8]>,
        message: IncomingMessage,
    },
}

fn parser_on_incoming(head: RequestHead) -> Incoming {
    if head.upgrade && head.method == "CONNECT" {
        return Incoming::Destroy;
    }
    let message = IncomingMessage::new(head);
    let head = &message.head;
    if head.major == 1 && head.minor == 1 {
        let head_request = head.method == "HEAD";
        // RFC 7230 5.4.
        if message.host().is_none() {
            return Incoming::Respond(server_response(
                "400 Bad Request",
                true,
                false,
                head_request,
            ));
        }
        if let Some(expect) = message.expect() {
            if is_continue_expectation(&expect) {
                return Incoming::Request {
                    first: Some(CONTINUE_RESPONSE),
                    message,
                };
            }
            return Incoming::Respond(server_response(
                "417 Expectation Failed",
                false,
                head.keep_alive,
                head_request,
            ));
        }
    }
    Incoming::Request {
        first: None,
        message,
    }
}

/// Reads one request's head from a connection as Node's `http` server does
/// before it emits `request`. `None` when no handler would run — the
/// connection ended with nothing sent, or failed; the head could not be
/// read (400, or 431 past the size limit); a CONNECT; or Node answered it
/// itself (an HTTP/1.1 request without Host, or with an `Expect` it does not
/// meet). Whatever Node would have written then is written, and the
/// connection shut.
pub(crate) async fn read_request<S>(stream: &mut S) -> Option<IncomingMessage>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut parser = HeadParser::new();
    let mut buffer = vec![0_u8; READ_SIZE];
    let head = loop {
        let outcome = match stream.read(&mut buffer).await {
            // `socketOnEnd`: `parser.finish()`.
            Ok(0) => match parser.finish() {
                Ok(()) => return None,
                Err(error) => Execute::Error(error),
            },
            Ok(read) => parser.execute(&buffer[..read]),
            Err(_) => return None,
        };
        match outcome {
            Execute::Open => {}
            Execute::Complete(head) => break head,
            Execute::Error(error) => {
                let response = if error == ParseError::HeaderOverflow {
                    REQUEST_HEADER_FIELDS_TOO_LARGE_RESPONSE
                } else {
                    BAD_REQUEST_RESPONSE
                };
                let _ = stream.write_all(response).await;
                let _ = stream.shutdown().await;
                return None;
            }
        }
    };
    match parser_on_incoming(head) {
        Incoming::Destroy => None,
        Incoming::Respond(response) => {
            let _ = stream.write_all(&response).await;
            let _ = stream.shutdown().await;
            None
        }
        Incoming::Request { first, message } => {
            if let Some(first) = first {
                let _ = stream.write_all(first).await;
            }
            Some(message)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn records(file: &str) -> Vec<Value> {
        file.lines()
            .map(|line| serde_json::from_str(line).expect("oracle record"))
            .collect()
    }

    fn parser_records() -> Vec<Value> {
        records(include_str!(
            "../../tests/fixtures/oracles/node-http-24.12/parser.jsonl"
        ))
    }

    /// A latin1 string, one char per byte, as the generators write them.
    fn bytes(text: &str) -> Vec<u8> {
        text.chars()
            .map(|c| u8::try_from(u32::from(c)).expect("a latin1 char"))
            .collect()
    }

    fn parts(record: &Value) -> Vec<Vec<u8>> {
        record["parts"]
            .as_array()
            .expect("parts")
            .iter()
            .map(|part| bytes(part.as_str().expect("a part")))
            .collect()
    }

    /// One `execute` per part, then `finish()` when the head is still
    /// open, as the parser oracle drives Node's binding.
    fn parse(parts: &[Vec<u8>]) -> Value {
        let mut parser = HeadParser::new();
        for part in parts {
            match parser.execute(part) {
                Execute::Open => {}
                Execute::Error(error) => return serde_json::json!({ "error": error.code() }),
                Execute::Complete(head) => {
                    let headers = head
                        .headers
                        .iter()
                        .flat_map(|(name, value)| [name.clone(), value.clone()])
                        .collect::<Vec<_>>();
                    return serde_json::json!({ "complete": {
                        "method": head.method,
                        "url": head.url,
                        "headers": headers,
                        "major": head.major,
                        "minor": head.minor,
                        "upgrade": head.upgrade,
                        "keep_alive": head.keep_alive,
                    }});
                }
            }
        }
        match parser.finish() {
            Ok(()) => serde_json::json!({ "open": true }),
            Err(error) => serde_json::json!({ "error": error.code() }),
        }
    }

    /// Node's own llhttp binding, fed every case with the chunks exact
    /// (`r15_llhttp_parser_oracle.mjs`): the same error code, or the same
    /// head — method, URL, header list, version, upgrade and keep-alive.
    #[test]
    fn a_head_reads_as_nodes_llhttp_reads_it() {
        let records = parser_records();
        assert!(records.len() > 2700, "{}", records.len());
        let mut missed = Vec::new();
        for record in &records {
            let got = parse(&parts(record));
            if got != record["result"] {
                missed.push(format!(
                    "{}\n  got:  {}\n  want: {}",
                    record["name"],
                    truncate(&got),
                    truncate(&record["result"])
                ));
            }
        }
        assert!(
            missed.is_empty(),
            "{} of {} differ:\n{}",
            missed.len(),
            records.len(),
            missed.join("\n")
        );
    }

    fn truncate(value: &Value) -> String {
        let text = value.to_string();
        if text.chars().count() > 300 {
            format!("{}…", text.chars().take(300).collect::<String>())
        } else {
            text
        }
    }

    /// The `Date` value replaced, as the server oracle records responses.
    fn without_date(response: &[u8]) -> String {
        latin1(response)
            .split("\r\n")
            .map(|line| {
                if line.starts_with("Date: ") {
                    "Date: <date>"
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\r\n")
    }

    /// A real Node server, each case on a fresh connection
    /// (`r15_node_http_head_oracle.mjs`): the bytes written before any
    /// handler, and what the handler is given. The cases whose outcome
    /// depends on where TCP cuts the chunks are the parser test's.
    #[test]
    fn a_connection_is_answered_as_nodes_server_answers_it() {
        let payloads = parser_records()
            .into_iter()
            .map(|record| {
                (
                    record["name"].as_str().unwrap().to_string(),
                    parts(&record).concat(),
                )
            })
            .collect::<std::collections::HashMap<_, _>>();
        let server = records(include_str!(
            "../../tests/fixtures/oracles/node-http-24.12/server.jsonl"
        ));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mut missed = Vec::new();
        let mut checked = 0;
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            for record in server
                .iter()
                .filter(|record| record.get("chunked").is_none())
            {
                let name = record["name"].as_str().unwrap();
                let payload = &payloads[name];
                let serve = async {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let message = read_request(&mut stream).await;
                    // The oracle's handler ends the socket without writing.
                    let _ = stream.shutdown().await;
                    message
                };
                let client = async {
                    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
                    let _ = stream.write_all(payload).await;
                    let _ = stream.shutdown().await;
                    let mut response = Vec::new();
                    let _ = stream.read_to_end(&mut response).await;
                    response
                };
                let (message, response) = tokio::join!(serve, client);
                let handled = message.map(|message| {
                    serde_json::json!({
                        "method": message.method(),
                        "url": message.url(),
                        "host": message.host(),
                        "version": message.http_version(),
                    })
                });
                let got = serde_json::json!({
                    "response": without_date(&response),
                    "handled": handled,
                });
                let want = serde_json::json!({
                    "response": record["response"],
                    "handled": record["handled"],
                });
                checked += 1;
                if got != want {
                    missed.push(format!(
                        "{name}\n  got:  {}\n  want: {}",
                        truncate(&got),
                        truncate(&want)
                    ));
                }
            }
        });
        assert!(checked > 2700, "{checked}");
        assert!(
            missed.is_empty(),
            "{} of {checked} differ:\n{}",
            missed.len(),
            missed.join("\n")
        );
    }

    /// `continueExpression` against the cases the corpus does not reach.
    #[test]
    fn the_continue_expectation_is_nodes_expression() {
        for (expect, meets) in [
            ("100-continue", true),
            ("100-Continue", true),
            ("x,100-continue;y", true),
            ("100-continue_", false),
            ("_100-continue", false),
            ("é100-continue", true),
            ("100-continueé", true),
            ("100-continu", false),
            ("", false),
        ] {
            assert_eq!(is_continue_expectation(expect), meets, "{expect:?}");
        }
    }
}
