// Review fix #15: the request heads both #15 generators send — to a real
// `http.createServer` server (`r15_node_http_head_oracle.mjs`) and straight
// into Node's llhttp binding (`r15_llhttp_parser_oracle.mjs`).
//
// Each case: `{name, parts, chunked?}`. `parts` are latin1 strings (one char
// per byte); a case with several parts is read as that many chunks. `chunked`
// marks a case whose outcome depends on where the chunks fall: an open span
// past the head limit at a chunk's end is counted then, while in one chunk a
// bad byte further on errs first — in a URL or a header name, whose errors do
// not end their span (a bad byte in a value ends the value's span before it
// errs, so the count refuses it either way). Over TCP those cases are not
// deterministic (macOS loopback's MTU is 16 KiB), so only the parser oracle
// pins them.

export const cases = []
const add = (name, payload, extra = {}) => cases.push({ name, parts: [payload], ...extra })
const addParts = (name, parts) => cases.push({ name, parts, chunked: true })
const byte = (b) => String.fromCharCode(b)
const hex = (b) => b.toString(16).padStart(2, '0')

const HOST = 'Host: localhost\r\n'
const canonical = 'GET /callback?code=c&state=s HTTP/1.1\r\nHost: localhost:8080\r\n\r\n'

// A. The connection ends before the head does: every prefix.
for (let n = 0; n <= canonical.length; n++) add(`prefix-${n}`, canonical.slice(0, n))

// B. What may come before the request line.
add('lead-crlf', '\r\n' + canonical)
add('lead-lf', '\n' + canonical)
add('lead-crlf-twice', '\r\n\r\n' + canonical)
add('lead-cr', '\r' + canonical)
add('lead-crlf-only', '\r\n\r\n')
add('lead-space', ' ' + canonical)

// C. Methods: llhttp's whole table, under each protocol, and as HTTP/0.9.
const METHODS = [
  'DELETE', 'GET', 'HEAD', 'POST', 'PUT', 'CONNECT', 'OPTIONS', 'TRACE', 'COPY',
  'LOCK', 'MKCOL', 'MOVE', 'PROPFIND', 'PROPPATCH', 'SEARCH', 'UNLOCK', 'BIND',
  'REBIND', 'UNBIND', 'ACL', 'REPORT', 'MKACTIVITY', 'CHECKOUT', 'MERGE',
  'M-SEARCH', 'NOTIFY', 'SUBSCRIBE', 'UNSUBSCRIBE', 'PATCH', 'PURGE',
  'MKCALENDAR', 'LINK', 'UNLINK', 'SOURCE', 'PRI', 'DESCRIBE', 'ANNOUNCE',
  'SETUP', 'PLAY', 'PAUSE', 'TEARDOWN', 'GET_PARAMETER', 'SET_PARAMETER',
  'REDIRECT', 'RECORD', 'FLUSH', 'QUERY',
]
for (const method of METHODS) {
  add(`method-${method}-http`, `${method} /x HTTP/1.1\r\n${HOST}\r\n`)
  add(`method-${method}-rtsp`, `${method} /x RTSP/1.0\r\n${HOST}\r\n`)
  add(`method-${method}-ice`, `${method} /x ICE/1.0\r\n${HOST}\r\n`)
  add(`method-${method}-http09`, `${method} /x\r\n${HOST}\r\n`)
}
for (const method of ['get', 'Get', 'FOO', 'GETX', 'GE', 'G-ET', 'M-SEARCHX', 'PUTS']) {
  add(`method-other-${method}`, `${method} /x HTTP/1.1\r\n${HOST}\r\n`)
}
add('method-empty', ` /x HTTP/1.1\r\n${HOST}\r\n`)
add('method-pri-preface', 'PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n')
add('method-pri-preface-short', 'PRI * HTTP/2.0\r\n\r\n')
add('method-pri-http11', `PRI * HTTP/1.1\r\n${HOST}\r\n`)

// D. The request line's separators.
add('line-two-spaces-before-url', `GET  /x HTTP/1.1\r\n${HOST}\r\n`)
add('line-two-spaces-before-version', `GET /x  HTTP/1.1\r\n${HOST}\r\n`)
add('line-tab-before-url', `GET\t/x HTTP/1.1\r\n${HOST}\r\n`)
add('line-tab-before-version', `GET /x\tHTTP/1.1\r\n${HOST}\r\n`)
add('line-trailing-space', `GET /x HTTP/1.1 \r\n${HOST}\r\n`)
add('line-no-space', `GET/x HTTP/1.1\r\n${HOST}\r\n`)
add('line-bare-lf', `GET /x HTTP/1.1\n${HOST}\r\n`)
add('line-cr-no-lf', `GET /x HTTP/1.1\rX${HOST}\r\n`)
add('line-url-then-crlf', 'GET /x\r\n\r\n')
add('line-url-then-lf', `GET /x\n${HOST}\r\n`)
add('line-url-then-cr', 'GET /x\rX\r\n\r\n')
// `to_http` / `to_http_09` are URL nodes: a tab or form feed right after the
// separator is a URL error; one more space in between is not.
add('line-tab-after-url-space', `GET /x \tHTTP/1.1\r\n${HOST}\r\n`)
add('line-ff-after-url-space', `GET /x \fHTTP/1.1\r\n${HOST}\r\n`)
add('line-tab-after-two-spaces', `GET /x  \tHTTP/1.1\r\n${HOST}\r\n`)
add('line-tab-after-url-crlf', 'GET /x\r\n\tHost: a\r\n\r\n')
add('line-ff-after-url-lf', 'GET /x\n\fHost: a\r\n\r\n')
add('line-tab-after-server', `GET http://h \tHTTP/1.1\r\n${HOST}\r\n`)

// E. Targets.
const targets = [
  '/', '*', '/a?b', '/a?b?c', '/a#f', '/a?b#f#g', '/a#f?g', 'http://h/x', 'http://h',
  'http://h?q', 'HTTP://h/x', 'h:80', 'http:/x', 'http//x', 'http://u@h/x',
  'http://u@@h/x', 'http://[::1]:8/x', 'http://h:x/y', '?q', '#f', '//h/x',
  'a', 'a1:/x', 'http://', 'http://h#f', 'http://h x', '/a b',
]
for (const target of targets) add(`target-${target}`, `GET ${target} HTTP/1.1\r\n${HOST}\r\n`)
for (const target of ['h:443', '[::1]:443', '/x', 'http://h/x', 'u@h:443', 'h:443/x', 'h:443?q']) {
  add(`connect-${target}`, `CONNECT ${target} HTTP/1.1\r\n${HOST}\r\n`)
}
for (let b = 0; b < 256; b++) {
  add(`path-byte-${hex(b)}`, `GET /a${byte(b)}b HTTP/1.1\r\n${HOST}\r\n`)
  add(`query-byte-${hex(b)}`, `GET /a?${byte(b)}b HTTP/1.1\r\n${HOST}\r\n`)
  add(`fragment-byte-${hex(b)}`, `GET /a#${byte(b)}b HTTP/1.1\r\n${HOST}\r\n`)
  add(`server-byte-${hex(b)}`, `GET http://h${byte(b)}/x HTTP/1.1\r\n${HOST}\r\n`)
  add(`schema-byte-${hex(b)}`, `GET ht${byte(b)}p://h/x HTTP/1.1\r\n${HOST}\r\n`)
  add(`start-byte-${hex(b)}`, `GET ${byte(b)}x HTTP/1.1\r\n${HOST}\r\n`)
}

// F. Versions.
const versions = [
  'HTTP/0.9', 'HTTP/1.0', 'HTTP/1.1', 'HTTP/2.0', 'HTTP/1.2', 'HTTP/3.0', 'HTTP/0.0',
  'HTTP/9.9', 'HTTP/1', 'HTTP/1.', 'HTTP/11.1', 'HTTP/1.11', 'HTTP/1.1x', 'HTTP 1.1',
  'http/1.1', 'HTTPS/1.1', 'HTTP/a.1', 'HTTP/', 'HTTP', 'HTT', 'ICE/1.0', 'RTSP/1.0',
]
for (const version of versions) add(`version-${version}`, `GET /x ${version}\r\n${HOST}\r\n`)
add('version-2-no-host', 'GET /x HTTP/2.0\r\n\r\n')
add('version-10-no-host', 'GET /x HTTP/1.0\r\n\r\n')
add('version-09-no-host', 'GET /x HTTP/0.9\r\n\r\n')
add('version-implicit-09-no-host', 'GET /x\r\n\r\n')

// G. Header names.
for (let b = 0; b < 256; b++) add(`name-byte-${hex(b)}`, `GET /x HTTP/1.1\r\n${HOST}X${byte(b)}Y: v\r\n\r\n`)
add('name-empty', `GET /x HTTP/1.1\r\n${HOST}: v\r\n\r\n`)
add('name-space-before-colon', `GET /x HTTP/1.1\r\n${HOST}X : v\r\n\r\n`)
add('name-tab-before-colon', `GET /x HTTP/1.1\r\n${HOST}X\t: v\r\n\r\n`)
add('name-no-colon', `GET /x HTTP/1.1\r\n${HOST}X\r\n\r\n`)
add('name-leading-space', `GET /x HTTP/1.1\r\n ${HOST}\r\n`)
add('name-special-longer', `GET /x HTTP/1.1\r\n${HOST}Content-Lengthx: 5\r\n\r\n`)
add('name-special-case', `GET /x HTTP/1.1\r\n${HOST}cOnTeNt-LeNgTh: 0\r\n\r\n`)
add('name-special-space-before-colon', `GET /x HTTP/1.1\r\n${HOST}Content-Length : 0\r\n\r\n`)
add('headers-bare-lf-end', `GET /x HTTP/1.1\r\n${HOST}\n`)
add('headers-cr-no-lf-end', `GET /x HTTP/1.1\r\n${HOST}\rX`)
add('headers-many', `GET /x HTTP/1.1\r\n${HOST}${'A: b\r\n'.repeat(50)}\r\n`)

// H. Header values.
for (let b = 0; b < 256; b++) add(`value-byte-${hex(b)}`, `GET /x HTTP/1.1\r\n${HOST}X: a${byte(b)}b\r\n\r\n`)
for (let b = 0; b < 256; b++) add(`value-lead-byte-${hex(b)}`, `GET /x HTTP/1.1\r\n${HOST}X: ${byte(b)}b\r\n\r\n`)
add('value-empty', `GET /x HTTP/1.1\r\n${HOST}X:\r\n\r\n`)
add('value-spaces-only', `GET /x HTTP/1.1\r\n${HOST}X:   \r\n\r\n`)
add('value-tabs-around', `GET /x HTTP/1.1\r\n${HOST}X:\t v \t\r\n\r\n`)
add('value-fold-space', `GET /x HTTP/1.1\r\n${HOST}X: a\r\n b\r\n\r\n`)
add('value-fold-tab', `GET /x HTTP/1.1\r\n${HOST}X: a\r\n\tb\r\n\r\n`)
add('value-fold-after-empty', `GET /x HTTP/1.1\r\n${HOST}X:\r\n b\r\n\r\n`)
add('value-bare-lf', `GET /x HTTP/1.1\r\n${HOST}X: a\n\r\n`)
add('value-empty-bare-lf', `GET /x HTTP/1.1\r\n${HOST}X:\n\r\n`)
add('value-cr-no-lf', `GET /x HTTP/1.1\r\n${HOST}X: a\rb\r\n\r\n`)
add('value-empty-cr-no-lf', `GET /x HTTP/1.1\r\n${HOST}X:\rb\r\n\r\n`)

// I. Content-Length.
const lengths = [
  '0', '5', ' 5', '5 ', '5  ', '5\t', '+5', '-1', '1e3', '', '  ', '0x5', '5,5', '5, 5',
  '18446744073709551615', '18446744073709551616', '99999999999999999999', '007',
]
for (const length of lengths) {
  add(`content-length-${JSON.stringify(length)}`, `POST /x HTTP/1.1\r\n${HOST}Content-Length:${length === '' ? '' : ' '}${length}\r\n\r\n`)
}
add('content-length-dup-same', `POST /x HTTP/1.1\r\n${HOST}Content-Length: 0\r\nContent-Length: 0\r\n\r\n`)
add('content-length-dup-diff', `POST /x HTTP/1.1\r\n${HOST}Content-Length: 0\r\nContent-Length: 1\r\n\r\n`)
add('content-length-then-te', `POST /x HTTP/1.1\r\n${HOST}Content-Length: 0\r\nTransfer-Encoding: chunked\r\n\r\n`)
add('te-then-content-length', `POST /x HTTP/1.1\r\n${HOST}Transfer-Encoding: chunked\r\nContent-Length: 0\r\n\r\n`)
add('content-length-on-get', `GET /x HTTP/1.1\r\n${HOST}Content-Length: 3\r\n\r\nabc`)

// J. Transfer-Encoding.
const encodings = [
  'chunked', 'CHUNKED', 'gzip', 'gzip, chunked', 'chunked, gzip', 'chunked ', 'chunkedx',
  'x,chunked', 'gzip,chunked', 'chunked,', '', ' chunked', 'chunked\t', 'identity',
]
for (const encoding of encodings) {
  add(`te-${JSON.stringify(encoding)}`, `POST /x HTTP/1.1\r\n${HOST}Transfer-Encoding: ${encoding}\r\n\r\n`)
}
add('te-dup-chunked', `POST /x HTTP/1.1\r\n${HOST}Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n\r\n`)
add('te-gzip-then-chunked', `POST /x HTTP/1.1\r\n${HOST}Transfer-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n\r\n`)

// K. Host. Node keeps the first 2000 entries of the flat name/value list —
// 1000 header lines (`_http_common.js` MAX_HEADER_PAIRS).
add('host-missing-11', 'GET /x HTTP/1.1\r\n\r\n')
add('host-missing-11-close', 'GET /x HTTP/1.1\r\nConnection: close\r\n\r\n')
add('host-empty', 'GET /x HTTP/1.1\r\nHost:\r\n\r\n')
add('host-spaces', 'GET /x HTTP/1.1\r\nHost:  a b  \t\r\n\r\n')
add('host-dup', 'GET /x HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n')
add('host-case', 'GET /x HTTP/1.1\r\nhOsT: a\r\n\r\n')
add('host-latin1', 'GET /x HTTP/1.1\r\nHost: \xc3\xa9\xff\r\n\r\n')
add('host-port', 'GET /x HTTP/1.1\r\nHost: localhost:1234\r\n\r\n')
for (const n of [31, 32, 33, 998, 999, 1000, 1001]) {
  add(`host-after-${n}`, `GET /x HTTP/1.1\r\n${'a:\r\n'.repeat(n)}Host: late\r\n\r\n`)
}
add('host-dup-after-limit', `GET /x HTTP/1.1\r\n${'a:\r\n'.repeat(999)}Host: first\r\nHost: second\r\n\r\n`)
// What Node's ServerResponse writes for the missing Host: a HEAD response
// has no body (`_hasBody = false`).
add('host-missing-head', 'HEAD /x HTTP/1.1\r\n\r\n')
add('host-missing-post-body', 'POST /x HTTP/1.1\r\nContent-Length: 2\r\n\r\nab')
add('host-missing-te-header', 'GET /x HTTP/1.1\r\nTE: chunked\r\n\r\n')

// L. Expect.
const expectations = ['100-continue', '100-CONTINUE', 'foo', 'x, 100-continue', '100-continuex', '', ' ', 'a100-continue']
for (const expectation of expectations) {
  add(`expect-${JSON.stringify(expectation)}`, `GET /x HTTP/1.1\r\n${HOST}Expect: ${expectation}\r\n\r\n`)
}
add('expect-10', 'GET /x HTTP/1.0\r\nExpect: foo\r\n\r\n')
add('expect-close', `GET /x HTTP/1.1\r\n${HOST}Connection: close\r\nExpect: foo\r\n\r\n`)
add('expect-close-list', `GET /x HTTP/1.1\r\n${HOST}Connection: x, close\r\nExpect: foo\r\n\r\n`)
add('expect-closex', `GET /x HTTP/1.1\r\n${HOST}Connection: closex\r\nExpect: foo\r\n\r\n`)
add('expect-close-proxy', `GET /x HTTP/1.1\r\n${HOST}Proxy-Connection: close\r\nExpect: foo\r\n\r\n`)
add('expect-dup', `GET /x HTTP/1.1\r\n${HOST}Expect: foo\r\nExpect: 100-continue\r\n\r\n`)
add('expect-no-host', 'GET /x HTTP/1.1\r\nExpect: foo\r\n\r\n')
add('expect-keep-alive-10', 'GET /x HTTP/1.0\r\nConnection: keep-alive\r\nExpect: foo\r\n\r\n')
add('expect-head', `HEAD /x HTTP/1.1\r\n${HOST}Expect: foo\r\n\r\n`)
add('expect-head-continue', `HEAD /x HTTP/1.1\r\n${HOST}Expect: 100-continue\r\n\r\n`)
add('expect-te-not-chunked', `POST /x HTTP/1.1\r\n${HOST}Transfer-Encoding: gzip\r\nExpect: foo\r\n\r\n`)

// M. Upgrade.
add('upgrade-websocket', `GET /x HTTP/1.1\r\n${HOST}Connection: Upgrade\r\nUpgrade: websocket\r\n\r\n`)
add('upgrade-without-connection', `GET /x HTTP/1.1\r\n${HOST}Upgrade: websocket\r\n\r\n`)
add('connection-list', `GET /x HTTP/1.1\r\n${HOST}Connection: keep-alive, Upgrade\r\nUpgrade: h2c\r\n\r\n`)

// N. The head limit: Node counts the URL, each header name and each header
// value (`TrackHeader`), and refuses once the count reaches 16384. With
// `Host: localhost` and url `/x`, the fixed part counts 2 + 4 + 9 = 15.
const fill = (n) => 'a'.repeat(n)
for (const n of [16368, 16369, 16370]) add(`limit-url-${n}`, `GET /${fill(n)} HTTP/1.1\r\n${HOST}\r\n`)
for (const n of [16367, 16368]) add(`limit-value-${n}`, `GET /x HTTP/1.1\r\n${HOST}X: ${fill(n)}\r\n\r\n`)
for (const n of [16367, 16368]) add(`limit-name-${n}`, `GET /x HTTP/1.1\r\n${HOST}${fill(n)}:\r\n\r\n`)
// Trailing whitespace is in the value's span; leading whitespace is not.
add('limit-value-trailing-ws', `GET /x HTTP/1.1\r\n${HOST}X: ${fill(16367)} \r\n\r\n`)
add('limit-value-leading-ws', `GET /x HTTP/1.1\r\n${HOST}X:  ${fill(16367)}\r\n\r\n`)
for (const n of [148, 149]) add(`limit-many-headers-${n}`, `GET /x HTTP/1.1\r\n${HOST}${`${fill(10)}: ${fill(100)}\r\n`.repeat(n)}\r\n`)
add('limit-over-then-eof', `GET /x HTTP/1.1\r\n${HOST}X: ${fill(17000)}\r\n`)
add('limit-over-then-bad-version', `GET /${fill(17000)} HTTP/9.9\r\n${HOST}\r\n`)
add('limit-over-then-bad-header', `GET /x HTTP/1.1\r\n${HOST}X: ${fill(17000)}\r\nBad Header\r\n\r\n`)
// A special header's name met by a space ends its span before the error
// (`header_field_colon`), so the name is counted and can pass the limit; an
// ordinary name's bad byte errs at once. The URL brings the count to 16375.
add('limit-special-name-space', `GET /${fill(16360)} HTTP/1.1\r\n${HOST}Content-Length : 0\r\n\r\n`)
add('limit-plain-name-space', `GET /${fill(16360)} HTTP/1.1\r\n${HOST}X-Content-Length : 0\r\n\r\n`)
add('limit-method-not-counted',`M-SEARCH /x HTTP/1.1\r\n${HOST}X: ${fill(16367)}\r\n\r\n`)
// A value's bad byte ends its span first: refused by the count either way.
add('limit-one-chunk-bad-value-byte', `GET /x HTTP/1.1\r\n${HOST}X: ${fill(17000)}\x01\r\n\r\n`)
addParts('limit-split-before-bad-value-byte', [`GET /x HTTP/1.1\r\n${HOST}X: ${fill(17000)}`, '\x01\r\n\r\n'])
// A URL's or a name's does not: in one chunk the byte errs, cut before it
// the count refuses first.
add('limit-one-chunk-bad-url-byte', `GET /${fill(17000)}\x01 HTTP/1.1\r\n${HOST}\r\n`, { chunked: true })
addParts('limit-split-before-bad-url-byte', [`GET /${fill(17000)}`, `\x01 HTTP/1.1\r\n${HOST}\r\n`])
add('limit-one-chunk-bad-name-byte', `GET /x HTTP/1.1\r\n${HOST}${fill(17000)}\x01: v\r\n\r\n`, { chunked: true })
addParts('limit-split-before-bad-name-byte', [`GET /x HTTP/1.1\r\n${HOST}${fill(17000)}`, '\x01: v\r\n\r\n'])
addParts('limit-split-under', [`GET /x HTTP/1.1\r\n${HOST}X: ${fill(8000)}`, `${fill(8000)}\r\n\r\n`])
addParts('limit-split-url-over', [`GET /${fill(16380)}`, ` HTTP/1.1\r\n${HOST}\r\n`])
addParts('split-head-complete', ['GET /callback?code=c', '&state=s HTTP/1.1\r\nHost: localhost\r\n\r\n'])
addParts('split-every-few-bytes', canonical.match(/.{1,3}/gs))
addParts('split-then-bad', ['GET /x HTTP/1.1\r\n', 'Bad Header\r\n\r\n'])
addParts('split-then-eof', ['GET /x HTTP/1.1\r\n', 'Host: a'])

// O. Not HTTP.
add('garbage-tls', '\x16\x03\x01\x02\x00\x01\x00\x01\xfc\x03\x03')
add('garbage-nul', '\x00')
add('garbage-text', 'hello\r\n\r\n')
add('garbage-json', '{"a":1}\r\n\r\n')

// P. Mutants: seeded byte edits of whole requests, so combinations no
// hand-written case thought of still meet Node's parser. A third are cut
// into random chunks (parser oracle only). xorshift32, fixed seed.
let seed = 0x15c0ffee
const random = (n) => {
  seed ^= seed << 13
  seed ^= seed >>> 17
  seed ^= seed << 5
  seed >>>= 0
  return seed % n
}
const SEEDS = [
  canonical,
  `POST /cb?x=1#f HTTP/1.1\r\n${HOST}Content-Length: 12\r\nConnection: keep-alive, close\r\n\r\n`,
  `GET http://u@h:80/p?q HTTP/1.0\r\nTransfer-Encoding: gzip, chunked\r\nX-A:\tv \r\n\r\n`,
  `M-SEARCH * HTTP/1.1\r\n${HOST}Upgrade: x\r\nConnection: upgrade\r\nExpect: 100-continue\r\n\r\n`,
  `CONNECT h:443 HTTP/1.1\r\n${HOST}Proxy-Connection: close\r\n\r\n`,
  'GET /x\r\nHost: a\r\nContent-Length: 0\r\n\r\n',
  `OPTIONS /a HTTP/1.1\r\n${HOST}Transfer-Encoding: chunked\r\nTransfer-Encoding: x\r\n\r\n`,
]
const ALPHABET = '\r\n \t:,;/?#@*-_.0123456789aAzZ\x00\x01\x7f\x80\xff%"[]'
for (let i = 0; i < 2400; i++) {
  let text = SEEDS[random(SEEDS.length)]
  const edits = 1 + random(3)
  for (let e = 0; e < edits; e++) {
    const at = random(text.length + 1)
    const c = ALPHABET[random(ALPHABET.length)]
    switch (random(3)) {
      case 0: text = text.slice(0, at) + c + text.slice(at + 1); break
      case 1: text = text.slice(0, at) + c + text.slice(at); break
      default: text = text.slice(0, at) + text.slice(at + 1)
    }
  }
  if (i % 3 === 2 && text.length > 1) {
    const parts = []
    let rest = text
    while (rest.length > 0) {
      const n = 1 + random(Math.min(rest.length, 24))
      parts.push(rest.slice(0, n))
      rest = rest.slice(n)
    }
    addParts(`mutant-${i}`, parts)
  } else {
    add(`mutant-${i}`, text)
  }
}
