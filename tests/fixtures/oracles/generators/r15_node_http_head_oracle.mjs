// Review fix #15 expected values, the server layer: what Node's `http` server
// writes on its own before CC's handler runs, and what the handler is given.
//
// CC's three loopback callback servers (`services/oauth/auth-code-listener.ts`,
// `services/mcp/auth.ts`, `services/mcp/xaaIdpLogin.ts`) are
// `http.createServer` servers. Before a `request` handler sees anything,
// Node's llhttp (9.3.0 in Node 24.12) parses the head, and Node's server
// (`lib/_http_server.js`) answers on its own: a head it cannot parse
// (`socketOnError`: 400, or 431 past `--max-http-header-size`), a CONNECT
// (destroyed), an HTTP/1.1 request without Host (400), an `Expect`
// (100 Continue, or 417).
//
// Each case of `r15_node_http_cases.mjs` is sent on a fresh connection to a
// real server whose handler records the request and ends the socket without
// writing, so what the client receives is what Node wrote before the handler.
// Ending the socket also keeps Node from writing after it: a parse error the
// body brings once the handler ran (a Transfer-Encoding that is not chunked,
// a body cut short) finds the socket no longer writable, where a handler that
// holds its response — as CC's account login does — would see Node write 400
// and destroy the connection (`socketOnError`). That is outside what the
// carrier ports (docs/research/r15-node-http-head-census-2026-12-11.md §6).
// A case's parts are written apart (a timer between them); the client then
// half-closes.
//
// Records, one JSON object per line, in the cases' order, but for the cases
// in more than two parts (the payload is the parser oracle's `parts` under
// the same name):
//   {"name", "chunked"?, "response", "handled"}
// `response` is every byte the client received, latin1, with the value of a
// `Date:` line replaced by `<date>`; `handled` is null, or the handler's
// `{method, url, host, version}` (`host` null when `req.headers.host` is
// undefined; Node reads header bytes as latin1).
//
//   node <abs>/r15_node_http_head_oracle.mjs > server.jsonl
//   bun <abs>/r15_node_http_head_oracle.mjs > server-bun.jsonl
// `../node-http-24.12/server.jsonl` is Node's output; Bun's differences are
// counted in docs/research/r15-node-http-head-census-2026-12-11.md.
import { createServer } from 'node:http'
import { connect } from 'node:net'
import { cases } from './r15_node_http_cases.mjs'

const watchdog = setTimeout(() => {
  process.stderr.write('watchdog: gave up\n')
  process.exit(2)
}, 300_000)
watchdog.unref()

let handled = null
const server = createServer((req, res) => {
  handled = {
    method: req.method,
    url: req.url,
    host: req.headers.host ?? null,
    version: req.httpVersion,
  }
  req.socket.end()
})
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
const port = server.address().port

const latin1 = (text) => Buffer.from(text, 'latin1')
function send(parts) {
  return new Promise((resolve) => {
    handled = null
    const chunks = []
    const socket = connect(port, '127.0.0.1', async () => {
      for (let i = 0; i < parts.length; i++) {
        if (i > 0) await new Promise((r) => setTimeout(r, 60))
        if (!socket.writable) break
        socket.write(latin1(parts[i]))
      }
      if (socket.writable) socket.end()
    })
    socket.on('data', (chunk) => chunks.push(chunk))
    socket.on('error', () => {})
    socket.on('close', () => {
      const response = Buffer.concat(chunks)
        .toString('latin1')
        .replace(/^Date: [^\r\n]*/gm, 'Date: <date>')
      resolve({ response, handled })
    })
  })
}

const runtime = process.versions.bun ? `bun ${process.versions.bun}` : `node ${process.version}`
process.stderr.write(`${runtime}: ${cases.length} cases\n`)
for (const { name, parts, chunked } of cases) {
  // The cut mutants take a timer per part; the parser oracle pins them.
  if (parts.length > 2) continue
  const { response, handled: seen } = await send(parts)
  const record = { name }
  if (chunked) record.chunked = true
  record.response = response
  record.handled = seen
  process.stdout.write(JSON.stringify(record) + '\n')
}
server.close()
process.exit(0)
