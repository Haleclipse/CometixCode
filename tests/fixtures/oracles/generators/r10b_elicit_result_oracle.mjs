// Review fix #10b expected values: what an elicitation's answer becomes.
//
// Two layers check it in CC 2.1.88:
// - the SDK Client's `elicitation/create` wrapper (`@modelcontextprotocol/sdk`
//   1.27.1 `client/index.js:191-240`) validates whatever the handler returned
//   against `ElicitResultSchema` (`types.js:1797-1812`) before it is sent,
//   and refuses a URL-mode request outright (the client declares an empty
//   `elicitation: {}`, form mode only);
// - `structuredIO.handleElicitation` (`cli/structuredIO.ts:694-721`) parses
//   the SDK host's answer with `SDKControlElicitationResponseSchema`
//   (`entrypoints/sdk/controlSchemas.ts:538-545`), and its catch turns a
//   failure into `{action: 'cancel'}`.
//
// Records, one JSON object per line:
//   {"sdk", "params", "result", "answer"}   a server's `elicitation/create`
//       with `params`, the handler returning `result` (absent: undefined);
//       `answer` is the JSON-RPC message the client sent back, without its
//       `jsonrpc` and `id`
//   {"control", "response", "result"}       the SDK host answering a form
//       elicitation with `response` (absent: no `response` field);
//       `result` is what `handleElicitation` resolved with
//
// Both run the real code: an SDK `Client` over an `InMemoryTransport` pair
// whose server half is driven by hand, and a `StructuredIO` whose input is
// fed the control response once its request is on `outbound`.
//
// From the SrcRef tree with CC_REBUILD_ROOT pointing at it:
//   bun <abs>/r10b_elicit_result_oracle.mjs
//   node --import <abs>/harness/register.mjs --experimental-transform-types <abs>/r10b_elicit_result_oracle.mjs
// Neither module reads a build feature. `../elicit-result-2.1.88/cases.jsonl`
// is Bun's output with the production features; Bun's and Node's with
// AGENT_TRIGGERS,VOICE_MODE, and Node's with none, are the same bytes.
import { pathToFileURL } from 'node:url'
import { rebuildRoot } from './harness/patches.mjs'

globalThis.MACRO = {
  VERSION: '2.1.88',
  BUILD_TIME: 'dev',
  PACKAGE_URL: 'https://www.npmjs.com/package/@anthropic-ai/claude-code/v/2.1.88',
  NATIVE_PACKAGE_URL: '',
  VERSION_CHANGELOG: '',
  FEEDBACK_CHANNEL: 'https://github.com/anthropics/claude-code/issues',
  ISSUES_EXPLAINER: 'https://github.com/anthropics/claude-code/issues',
}

const root = rebuildRoot()
const load = (path) => import(pathToFileURL(root + path).href)
const sdk = '/node_modules/@modelcontextprotocol/sdk/dist/esm'
const { Client } = await load(`${sdk}/client/index.js`)
const { InMemoryTransport } = await load(`${sdk}/inMemory.js`)
const { ElicitRequestSchema, LATEST_PROTOCOL_VERSION } = await load(`${sdk}/types.js`)
const { StructuredIO } = await load('/src/cli/structuredIO.ts')

const out = (record) => process.stdout.write(JSON.stringify(record) + '\n')

// --- The SDK Client's wrapper ------------------------------------------------

const form = {
  message: 'Fill in',
  requestedSchema: { type: 'object', properties: { choice: { type: 'string' } } },
}
const url = {
  mode: 'url',
  message: 'Open',
  url: 'https://example.com/auth',
  elicitationId: 'url-1',
}

async function answer(params, result) {
  // CC `client.ts:985-1002`: the client declares `roots: {}` and an empty
  // `elicitation: {}`.
  const client = new Client(
    { name: 'claude-code', version: '2.1.88' },
    { capabilities: { roots: {}, elicitation: {} } },
  )
  client.setRequestHandler(ElicitRequestSchema, async () => result)
  const [clientSide, serverSide] = InMemoryTransport.createLinkedPair()
  let answered
  const reply = new Promise((resolve) => (answered = resolve))
  serverSide.onmessage = (message) => {
    if (message.method === 'initialize') {
      void serverSide.send({
        jsonrpc: '2.0',
        id: message.id,
        result: {
          protocolVersion: LATEST_PROTOCOL_VERSION,
          capabilities: {},
          serverInfo: { name: 'r10b', version: '1.0.0' },
        },
      })
    } else if (message.id === 'srv-1' && message.method === undefined) {
      answered(message)
    }
  }
  await serverSide.start()
  await client.connect(clientSide)
  await serverSide.send({ jsonrpc: '2.0', id: 'srv-1', method: 'elicitation/create', params })
  const { jsonrpc: _jsonrpc, id: _id, ...rest } = await reply
  await client.close()
  return rest
}

const sdkCases = [
  [form, { action: 'accept', content: { choice: 'a', n: 1.5, i: 3, b: false, tags: ['x', 'y'] } }],
  [form, { action: 'accept' }],
  [form, { action: 'accept', content: {} }],
  [form, { action: 'decline' }],
  [form, { action: 'cancel' }],
  [form, { action: 'decline', content: { choice: 'a' } }],
  [form, { action: 'accept', content: null }],
  [form, { action: 'accept', content: 'text' }],
  [form, { action: 'accept', content: ['a'] }],
  [form, { action: 'accept', content: { nested: { a: 1 } } }],
  [form, { action: 'accept', content: { tags: [1] } }],
  [form, { action: 'accept', content: { empty: null } }],
  [form, { action: 'accept', content: { choice: 'a', bad: {}, worse: [true] } }],
  [form, { action: 'cancel', content: { bad: {} } }],
  [form, { action: 'accept', content: 7 }],
  [url, { action: 'accept' }],
]
for (const [params, result] of sdkCases) {
  out({ sdk: true, params, result, answer: await answer(params, result) })
}

// --- structuredIO.handleElicitation -----------------------------------------

async function handle(response) {
  const lines = []
  let wake
  const input = (async function* () {
    for (;;) {
      while (lines.length) yield lines.shift()
      await new Promise((resolve) => (wake = resolve))
    }
  })()
  const io = new StructuredIO(input)
  void (async () => {
    for await (const _ of io.structuredInput) {
      // Drained so the control response reaches its pending request.
    }
  })()
  const pending = io.handleElicitation(
    'docs-server',
    'Fill in',
    { type: 'object', properties: { choice: { type: 'string' } } },
    undefined,
    'form',
  )
  const { value: request } = await io.outbound.next()
  const inner = { subtype: 'success', request_id: request.request_id }
  if (response !== undefined) inner.response = response
  lines.push(JSON.stringify({ type: 'control_response', response: inner }) + '\n')
  wake?.()
  return await pending
}

const controlCases = [
  { action: 'accept', content: { choice: 'a', nested: { b: [1, null] } } },
  { action: 'accept' },
  { action: 'decline', content: { choice: 'a' } },
  { action: 'cancel' },
  { action: 'accept', content: {}, extra: 1 },
  { action: 'accept', content: 'text' },
  { action: 'accept', content: ['a'] },
  { action: 'accept', content: null },
  { action: 'accept', content: 7 },
  { action: 'maybe' },
  { content: { choice: 'a' } },
  undefined,
]
for (const response of controlCases) {
  const record = { control: true }
  if (response !== undefined) record.response = response
  record.result = await handle(response)
  out(record)
}
process.exit(0)
