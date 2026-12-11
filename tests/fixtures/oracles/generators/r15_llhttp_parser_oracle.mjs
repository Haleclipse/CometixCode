// Review fix #15 expected values, the parser layer: Node's own llhttp binding
// (`HTTPParser` from `_http_common`, llhttp 9.3.0 in Node 24.12), set up as
// `lib/_http_server.js` sets it up for a request (`initialize(REQUEST, …,
// maxHeaderSize 0 = the 16 KiB default, kLenientNone)`), fed each case of
// `r15_node_http_cases.mjs` one part per `execute` — so where the chunks fall
// is exact, which TCP cannot promise — and `finish()`ed when the head is
// still open after the last part (the socket's end).
//
// Records, one JSON object per line: `{"name", "parts", "chunked"?,
// "result"}` — `parts` are latin1 strings, one char per byte — the result
// being the first of:
//   {"error": code}            `execute`/`finish` returned an error (`code`
//                              is llhttp's, e.g. HPE_INVALID_METHOD,
//                              HPE_HEADER_OVERFLOW) before any head completed
//   {"complete": {method, url, headers, major, minor, upgrade, keep_alive}}
//                              the first head completed; `headers` is the flat
//                              name/value list as `kOnHeaders` and
//                              `kOnHeadersComplete` deliver it (latin1,
//                              values trimmed by the binding), `method` is
//                              `allMethods[method]`
//   {"open": true}             neither, and `finish()` found nothing wrong
// Anything after the first completed head (a body, a second request) is not
// recorded: no #15 handler reads past the head.
//
// Node only — Bun has its own parser, not llhttp:
//   node <abs>/r15_llhttp_parser_oracle.mjs > parser.jsonl
// `../node-http-24.12/parser.jsonl` is that output.
import { createRequire } from 'node:module'
import { cases } from './r15_node_http_cases.mjs'

if (process.versions.bun) throw new Error('Node only: Bun has no llhttp binding')
const require = createRequire(import.meta.url)
const { HTTPParser } = require('_http_common')
const { METHODS } = require('node:http')
// `_http_common`'s `allMethods` is not exported; the binding's method
// numbers are llhttp's enum order (`constants.ts` METHODS).
const ALL_METHODS = [
  'DELETE', 'GET', 'HEAD', 'POST', 'PUT', 'CONNECT', 'OPTIONS', 'TRACE', 'COPY',
  'LOCK', 'MKCOL', 'MOVE', 'PROPFIND', 'PROPPATCH', 'SEARCH', 'UNLOCK', 'BIND',
  'REBIND', 'UNBIND', 'ACL', 'REPORT', 'MKACTIVITY', 'CHECKOUT', 'MERGE',
  'M-SEARCH', 'NOTIFY', 'SUBSCRIBE', 'UNSUBSCRIBE', 'PATCH', 'PURGE',
  'MKCALENDAR', 'LINK', 'UNLINK', 'SOURCE', 'PRI', 'DESCRIBE', 'ANNOUNCE',
  'SETUP', 'PLAY', 'PAUSE', 'TEARDOWN', 'GET_PARAMETER', 'SET_PARAMETER',
  'REDIRECT', 'RECORD', 'FLUSH', 'QUERY',
]
for (const name of METHODS) {
  if (!ALL_METHODS.includes(name)) throw new Error(`method table is missing ${name}`)
}

function parse(parts) {
  const parser = new HTTPParser()
  parser.initialize(HTTPParser.REQUEST, {}, 0, HTTPParser.kLenientNone)
  let pendingHeaders = []
  let pendingUrl = ''
  let complete = null
  parser[HTTPParser.kOnHeaders] = (headers, url) => {
    pendingHeaders.push(...headers)
    pendingUrl += url
  }
  parser[HTTPParser.kOnHeadersComplete] = (major, minor, headers, method, url, _status, _message, upgrade, keepAlive) => {
    if (complete === null) {
      complete = {
        method: ALL_METHODS[method],
        url: url === undefined ? pendingUrl : url,
        headers: headers === undefined ? pendingHeaders : headers,
        major,
        minor,
        upgrade: !!upgrade,
        keep_alive: !!keepAlive,
      }
    }
    pendingHeaders = []
    pendingUrl = ''
    return 0
  }
  parser[HTTPParser.kOnBody] = () => {}
  parser[HTTPParser.kOnMessageComplete] = () => {}
  parser[HTTPParser.kOnExecute] = () => {}
  for (const part of parts) {
    const ret = parser.execute(Buffer.from(part, 'latin1'))
    if (complete !== null) return { complete }
    if (ret instanceof Error) return { error: ret.code }
  }
  const finished = parser.finish()
  if (complete !== null) return { complete }
  if (finished instanceof Error) return { error: finished.code }
  return { open: true }
}

for (const { name, parts, chunked } of cases) {
  const record = { name, parts }
  if (chunked) record.chunked = true
  record.result = parse(parts)
  process.stdout.write(JSON.stringify(record) + '\n')
}
