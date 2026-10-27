// J2b expected values: the whole-string parses (`parseInt`, `parseFloat`,
// `Number`) the batch moved onto `string_utils`, transcribed from CC 2.1.88
// (`../rebuild/src`, file and lines in each comment). Run under both
// `node j2b_number_oracle.mjs` and `bun j2b_number_oracle.mjs`; the two
// outputs must be identical except the `tasks readdir order` line, which
// records that Bun's readdir does not sort. The elicitation lines load zod v4
// from the CC tree's node_modules (CC_REBUILD_ROOT, or `rebuild` next to the
// checkout).
//
// Where a Rust test asserts the same input it expects this value, projected
// the way the Rust site projects it (integer types saturate or drop the
// fraction). Lines marked `D9` are CC values that Cometix replaces with the
// default (ENV_REDESIGN D9; docs/JS_BUILTINS_CONSOLIDATION.md "J2b 结果").
import { createRequire } from 'node:module'
import { fileURLToPath } from 'node:url'

const out = []
const label = value =>
  JSON.stringify(value).replace(/[\u0085ſK﻿]/g, ch => `\\u${ch.charCodeAt(0).toString(16).padStart(4, '0')}`)
const show = (name, value) =>
  out.push(`${name} => ${typeof value === 'string' ? JSON.stringify(value) : Object.is(value, -0) ? '-0' : String(value)}`)
const SET_TIMEOUT_MAX = 2 ** 31 - 1
const d9 = ms => (ms >= 1 && ms <= SET_TIMEOUT_MAX ? '' : ' (D9: setTimeout fires after 1 ms)')
// A request option `timeout` first passes the SDK's validatePositiveInteger.
const d9Sdk = ms =>
  !Number.isInteger(ms)
    ? ' (D9: SDK "timeout must be an integer")'
    : ms < 0
      ? ' (D9: SDK "timeout must be a positive integer")'
      : d9(ms)

// String.prototype parseFloat (string_utils::js_parse_float)
for (const v of ['', ' ', '1', '  1.5', '﻿\u000b2.5', '\u00852', '+3', '-0', '-0.0', '.5', '-.5', '+.5', '.', '-.', '1.', '1.e2', '1e', '1e+', '1e-3', '1E3x', '1.5e+2.5', 'Infinity', '-Infinity', '+Infinityx', 'infinity', 'Inf', 'NaN', '0x10', '0b1', '1_000', '32k', '12abc', '--1', '+-1', '1e400', '-1e400', '1e-400', '00012.50', '123456789012345678901234567890', '5 5', '　1', '1 ']) {
  show(`parseFloat ${label(v)}`, parseFloat(v))
}

// services/compact/autoCompact.ts:33-49, :72-91, :127-135. Model window
// 200000, summary reserve min(maxOutput, 20000) = 20000, AUTOCOMPACT_BUFFER
// 13000, MANUAL_COMPACT_BUFFER 3000 (claude-sonnet-4-20250514).
function effectiveWindow(env) {
  let contextWindow = 200_000
  const autoCompactWindow = env.CLAUDE_CODE_AUTO_COMPACT_WINDOW
  if (autoCompactWindow) {
    const parsed = parseInt(autoCompactWindow, 10)
    if (!isNaN(parsed) && parsed > 0) contextWindow = Math.min(contextWindow, parsed)
  }
  return contextWindow - 20_000
}
function autoCompactThreshold(env) {
  const effectiveContextWindow = effectiveWindow(env)
  const autocompactThreshold = effectiveContextWindow - 13_000
  const envPercent = env.CLAUDE_AUTOCOMPACT_PCT_OVERRIDE
  if (envPercent) {
    const parsed = parseFloat(envPercent)
    if (!isNaN(parsed) && parsed > 0 && parsed <= 100) {
      return Math.min(Math.floor(effectiveContextWindow * (parsed / 100)), autocompactThreshold)
    }
  }
  return autocompactThreshold
}
function atBlockingLimit(tokenUsage, env) {
  const blockingLimitOverride = env.CLAUDE_CODE_BLOCKING_LIMIT_OVERRIDE
  const parsedOverride = blockingLimitOverride ? parseInt(blockingLimitOverride, 10) : NaN
  const blockingLimit = !isNaN(parsedOverride) && parsedOverride > 0 ? parsedOverride : effectiveWindow(env) - 3_000
  return tokenUsage >= blockingLimit
}
show('autoCompact pct=" 12.5%"', autoCompactThreshold({ CLAUDE_AUTOCOMPACT_PCT_OVERRIDE: ' 12.5%' }))
show('autoCompact window="50000tokens"', effectiveWindow({ CLAUDE_CODE_AUTO_COMPACT_WINDOW: '50000tokens' }))
show('blocking 170000 override="+169000 tokens"', atBlockingLimit(170_000, { CLAUDE_CODE_BLOCKING_LIMIT_OVERRIDE: '+169000 tokens' }))
show('blocking 170000 no override', atBlockingLimit(170_000, {}))

// services/api/claude.ts:807-811 (not remote; the value is the request's
// `timeout` option at :871) and :1877-1878
for (const v of [' 45000ms', '-5', '2147483648', 'abc']) {
  const override = parseInt(v || '', 10)
  const ms = override ? override : 300_000
  show(`nonstreamingFallback ${label(v)}`, `${ms}${d9Sdk(ms)}`)
}
for (const v of ['﻿45000ms', '-5', '0']) {
  const ms = parseInt(v || '', 10) || 90_000
  show(`streamIdle ${label(v)}`, `${ms}${d9(ms)}`)
}

// utils/auth.ts:435-447
for (const v of ['60000', ' 60000ms', '0', '-0', '-1', 'ttl', '\u008560000']) {
  const parsed = parseInt(v, 10)
  show(`apiKeyHelperTTL ${label(v)}`, !Number.isNaN(parsed) && parsed >= 0 ? parsed : 'default (debug error)')
}

// services/api/withRetry.ts:530-540 (header part) and :789-794
for (const v of [' 7.9s', '-3', '2147484']) {
  const seconds = parseInt(v, 10)
  const ms = isNaN(seconds) ? 'backoff' : seconds * 1000
  show(`retryDelay header=${label(v)}`, `${ms}${typeof ms === 'number' && ms > SET_TIMEOUT_MAX ? ' (D9: setTimeout fires after 1 ms)' : ''}`)
}
for (const v of ['3', ' 4 retries', '0', 'abc', '-1']) {
  const max = parseInt(v, 10)
  show(`maxRetries ${label(v)}`, `${max}${isNaN(max) || max < 0 ? ' (D9: no attempt at all)' : ''}`)
}

// services/mcp/client.ts:224-229, :457, :553, :557-560
for (const v of ['﻿42ms', '-42', '2147483648']) {
  const ms = parseInt(v || '', 10) || 100_000_000
  show(`mcpToolTimeout ${label(v)}`, `${ms}${d9(ms)}`)
}
show('mcpBatch " 7 servers"', parseInt(' 7 servers' || '', 10) || 3)
show('mcpRemoteBatch "-2"', `${parseInt('-2' || '', 10) || 20} (D9: p-map rejects a concurrency below 1)`)

// main.tsx:1445 (--max-turns argParser(Number)), :1452-1458, :1467-1472
for (const v of ['0', 'abc']) show(`--max-turns ${label(v)}`, Number(v))
for (const v of ['NaN', '0', '-1', ' 2.5 ', '0x10', 'Infinity', '1e-3']) {
  const amount = Number(v)
  show(`--max-budget-usd ${label(v)}`, isNaN(amount) || amount <= 0 ? 'error' : amount)
}
for (const v of ['1.5', '0', 'Infinity', 'abc', '1e3', ' 500 ', '2.0']) {
  const tokens = Number(v)
  show(`--task-budget ${label(v)}`, isNaN(tokens) || tokens <= 0 || !Number.isInteger(tokens) ? 'error' : tokens)
}

// screens/ResumeConversation.tsx:56-66
function parsePrIdentifier(value) {
  const directNumber = parseInt(value, 10)
  if (!isNaN(directNumber) && directNumber > 0) return directNumber
  const urlMatch = value.match(/github\.com\/[^/]+\/[^/]+\/pull\/(\d+)/)
  if (urlMatch?.[1]) return parseInt(urlMatch[1], 10)
  return null
}
for (const v of [' 77abc', 'github.com/a/b/c/pull/5', 'github.com/a/b/pull/0']) show(`parsePrIdentifier ${label(v)}`, String(parsePrIdentifier(v)))

// components/TaskListV2.tsx:27-34
function byIdAsc(a, b) {
  const aNum = parseInt(a.id, 10)
  const bNum = parseInt(b.id, 10)
  if (!isNaN(aNum) && !isNaN(bNum)) return aNum - bNum
  return a.id.localeCompare(b.id)
}
show('TaskListV2 byIdAsc', [{ id: '3b' }, { id: '12' }, { id: '3a' }].sort(byIdAsc).map(t => t.id).join(','))

// services/compact/apiMicrocompact.ts:104-110, then JSON.stringify
for (const v of ['0x100', 'tokens']) show(`apiMicrocompact ${label(v)}`, JSON.stringify({ value: parseInt(v) }))

// components/ScrollKeybindingHandler.tsx:324-329
for (const v of [' 3x', '']) {
  const n = v ? parseFloat(v) : 1
  show(`scrollSpeed ${label(v)}`, Number.isNaN(n) || n <= 0 ? 1 : Math.min(n, 20))
}

// tools/SkillTool/prompt.ts:32-34
for (const v of ['nan', ' 4000 ', '-5', undefined]) show(`skillCharBudget ${v === undefined ? 'unset' : label(v)}`, Number(v) ? Number(v) : 'computed')

// utils/tokenBudget.ts:3-24
const SHORTHAND_START_RE = /^\s*\+(\d+(?:\.\d+)?)\s*(k|m|b)\b/i
const SHORTHAND_END_RE = /\s\+(\d+(?:\.\d+)?)\s*(k|m|b)\s*[.!?]?\s*$/i
const VERBOSE_RE = /\b(?:use|spend)\s+(\d+(?:\.\d+)?)\s*(k|m|b)\s*tokens?\b/i
const MULTIPLIERS = { k: 1_000, m: 1_000_000, b: 1_000_000_000 }
const parseBudgetMatch = (value, suffix) => parseFloat(value) * MULTIPLIERS[suffix.toLowerCase()]
function parseTokenBudget(text) {
  const startMatch = text.match(SHORTHAND_START_RE)
  if (startMatch) return parseBudgetMatch(startMatch[1], startMatch[2])
  const endMatch = text.match(SHORTHAND_END_RE)
  if (endMatch) return parseBudgetMatch(endMatch[1], endMatch[2])
  const verboseMatch = text.match(VERBOSE_RE)
  if (verboseMatch) return parseBudgetMatch(verboseMatch[1], verboseMatch[2])
  return null
}
for (const v of ['﻿+5k go', '\u0085+5k go', 'go﻿+2m', 'go\u0085+2m', '+5K go', 'uſe 3k tokens', 'use 3k tokenſ', 'USE 1.25K TOKENS', 'é+5k', 'x +5kb', '+5ké', '+1.0005k x']) {
  show(`tokenBudget ${label(v)}`, String(parseTokenBudget(v)))
}

// utils/tasks.ts:115-123 (readHighWaterMark), :255-262, :296 (String(highestId + 1)),
// :399-406; listTasks :443-456 takes `fs/promises.readdir` order.
show('tasks hwm "﻿ 40abc\\n"', (v => (isNaN(v) ? 0 : v))(parseInt('﻿ 40abc\n'.trim(), 10)))
show('tasks fileId "57abc.json"', parseInt('57abc.json'.replace('.json', ''), 10))
show('tasks deleteTask "70x"', parseInt('70x', 10))
// Node's libuv scandir sorts the names; Bun returns directory order, so this
// line is the one place the two runtimes are expected to differ (the Rust port
// follows Node). The directory is created and removed under the OS temp dir.
{
  const { mkdtempSync, writeFileSync, rmSync } = await import('node:fs')
  const { readdir } = await import('node:fs/promises')
  const { tmpdir } = await import('node:os')
  const { join } = await import('node:path')
  const dir = mkdtempSync(join(tmpdir(), 'j2b-readdir-'))
  try {
    for (const name of ['20.json', '10.json', '1.json', '11.json', '2.json', '3.json', '9.json']) {
      writeFileSync(join(dir, name), '{}')
    }
    const runtime = typeof Bun === 'undefined' ? 'node' : 'bun'
    show(`tasks readdir order (${runtime})`, (await readdir(dir)).join(','))
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

// utils/agentId.ts:76-99
function parseRequestId(requestId) {
  const atIndex = requestId.indexOf('@')
  if (atIndex === -1) return null
  const prefix = requestId.slice(0, atIndex)
  const agentId = requestId.slice(atIndex + 1)
  const lastDashIndex = prefix.lastIndexOf('-')
  if (lastDashIndex === -1) return null
  const timestamp = parseInt(prefix.slice(lastDashIndex + 1), 10)
  if (isNaN(timestamp)) return null
  return { requestType: prefix.slice(0, lastDashIndex), timestamp, agentId }
}
show('parseRequestId "plan- 42ms@agent"', JSON.stringify(parseRequestId('plan- 42ms@agent')))

// utils/config.ts:1270-1277
for (const name of ['.claude.json.backup.Infinity', '.claude.json.backup.x', 'a.backup.backup.5']) {
  const mostRecentTimestamp = Number(name.split('.backup.').pop())
  show(`configBackup ${label(name)}`, Number.isNaN(mostRecentTimestamp) || Date.now() - mostRecentTimestamp >= 60_000)
}

// commands/mcp/xaaIdpCommand.ts:76-85
for (const v of [' 8080abc', '+9000', '', '0', '-1', 'abc', '70000']) {
  const callbackPort = v ? parseInt(v, 10) : undefined
  const bad = callbackPort !== undefined && (!Number.isInteger(callbackPort) || callbackPort <= 0)
  show(`--callback-port ${label(v)}`, bad ? 'error' : `${callbackPort}${callbackPort > 65535 ? ' (u16: error)' : ''}`)
}

// utils/sessionStoragePortable.ts:39-46, :82-111 and utils/sessionStorage.ts:4785-4797
function unescapeJsonString(raw) {
  if (!raw.includes('\\')) return raw
  try {
    return JSON.parse(`"${raw}"`)
  } catch {
    return raw
  }
}
function extractLastJsonStringField(text, key) {
  const patterns = [`"${key}":"`, `"${key}": "`]
  let lastValue
  for (const pattern of patterns) {
    let searchFrom = 0
    while (true) {
      const idx = text.indexOf(pattern, searchFrom)
      if (idx < 0) break
      const valueStart = idx + pattern.length
      let i = valueStart
      while (i < text.length) {
        if (text[i] === '\\') {
          i += 2
          continue
        }
        if (text[i] === '"') {
          lastValue = unescapeJsonString(text.slice(valueStart, i))
          break
        }
        i++
      }
      searchFrom = i + 1
    }
  }
  return lastValue
}
function prNumberOf(tail) {
  let prNumber
  const prNumStr = extractLastJsonStringField(tail, 'prNumber')
  if (prNumStr) prNumber = parseInt(prNumStr, 10) || undefined
  if (!prNumber) {
    const prNumMatch = tail.lastIndexOf('"prNumber":')
    if (prNumMatch >= 0) {
      const num = parseInt(tail.slice(prNumMatch + 11, prNumMatch + 25).trim(), 10)
      if (num > 0) prNumber = num
    }
  }
  return prNumber
}
for (const lines of [['{"prNumber":" 77abc"}'], ['{"prNumber":"0"}'], ['{"prNumber":"x"}', '{"prNumber":  42}'], ['{"prNumber":"-5"}', '{"prNumber":42}']]) {
  show(`prNumber ${label(lines.join('\\n'))}`, `${prNumberOf(lines.join('\n') + '\n')}`)
}

// services/mockRateLimits.ts:127-132 (now fixed at 1700000000 s) and :198-203
for (const v of ['0.0001', '']) {
  const hours = Number(v)
  show(`mockReset hours=${label(v)}`, !isNaN(hours) ? String(1_700_000_000 + hours * 3600) : 'unchanged')
}
show('mockRetryAfter reset="abc"', String(Math.max(0, Number('abc') - 1_700_000_000)))

// utils/timeouts.ts:12-38, utils/ripgrep.ts:131-133, utils/plugins/marketplaceManager.ts:517-526
for (const v of ['2147483647', '2147483648']) {
  const parsed = parseInt(v, 10)
  const ms = !isNaN(parsed) && parsed > 0 ? parsed : 120_000
  show(`bashDefaultTimeout ${label(v)}`, `${ms}${d9(ms)}`)
}
for (const v of ['2147483', '2147484']) {
  const parsedSeconds = parseInt(v || '', 10) || 0
  const ms = parsedSeconds > 0 ? parsedSeconds * 1000 : 20_000
  show(`globTimeout ${label(v)}`, `${ms}${d9(ms)}`)
}
for (const v of ['2147483647', '2147483648', '9007199254740993', '9'.repeat(400)]) {
  const parsed = parseInt(v, 10)
  const ms = !isNaN(parsed) && parsed > 0 ? parsed : 120_000
  show(`pluginGitTimeout ${v.length > 20 ? `9…(${v.length} chars)` : label(v)}`, `${ms}${d9(ms)}`)
}

// utils/mcp/elicitationValidation.ts (zod v4 coerce); a failure is every
// issue's message joined with '; ' (:239-242)
{
  const root =
    process.env.CC_REBUILD_ROOT || fileURLToPath(new URL('../../../../../rebuild', import.meta.url))
  const { z } = createRequire(`${root}/package.json`)('zod/v4')
  const num = z.coerce.number({ error: 'Must be a number' })
  const int = z.coerce.number({ error: 'Must be an integer' }).int({ message: 'Must be an integer' })
  const outcome = r => (r.success ? JSON.stringify(r.data) : r.error.issues.map(e => e.message).join('; '))
  for (const v of ['nan', 'Infinity', '1_0', ' 2 ']) show(`elicitation number ${label(v)}`, outcome(num.safeParse(v)))
  for (const v of ['0x10', '9007199254740992', '2.5']) show(`elicitation integer ${label(v)}`, outcome(int.safeParse(v)))
}

console.log(out.join('\n'))
