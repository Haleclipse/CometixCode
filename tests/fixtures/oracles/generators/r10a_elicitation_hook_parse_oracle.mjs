// Review fix #10a expected values: what CC makes of one elicitation hook's
// result, `parseElicitationHookOutput(result, expectedEventName)`
// (`utils/hooks.ts:4388-4468`), the step `executeElicitationHooks` and
// `executeElicitationResultHooks` run over each `HookOutsideReplResult`
// `executeHooksOutsideREPL` gives back (`:4509-4522`, `:4561-4574`).
//
// The function is private to utils/hooks.ts; the harness exports it when
// CC_EXPORT_ELICITATION_PARSE=1 (harness/patches.mjs).
//
// Records, one JSON object per line:
//   {"name", "expected", "result", "outcome"}
// `result` is the HookOutsideReplResult ({command, succeeded, output,
// blocked}); `outcome` is the function's return, `{response?,
// blockingError?}` as JSON.stringify writes it.
//
// From the SrcRef tree with CC_REBUILD_ROOT pointing at it:
//   CC_EXPORT_ELICITATION_PARSE=1 bun --preload <abs>/harness/bun_preload.ts <abs>/r10a_elicitation_hook_parse_oracle.mjs
//   CC_EXPORT_ELICITATION_PARSE=1 node --import <abs>/harness/register.mjs --experimental-transform-types <abs>/r10a_elicitation_hook_parse_oracle.mjs
// `../elicitation-hook-parse-2.1.88/cases.jsonl` is Bun's output with the
// production features; Bun's and Node's with AGENT_TRIGGERS,VOICE_MODE, and
// Node's with none, are the same bytes.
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
if (process.env.CC_EXPORT_ELICITATION_PARSE !== '1') {
  throw new Error('run with CC_EXPORT_ELICITATION_PARSE=1')
}

const root = rebuildRoot()
const load = (path) => import(pathToFileURL(root + path).href)
const { __ccParseElicitationHookOutput: parse } = await load('/src/utils/hooks.ts')
if (typeof parse !== 'function') throw new Error('the export patch did not apply')

const out = (record) => process.stdout.write(JSON.stringify(record) + '\n')
const ok = (output) => ({ command: 'hook.sh', succeeded: true, output, blocked: false })
const json = (value) => JSON.stringify(value)
const specific = (hookEventName, rest = {}) => json({ hookSpecificOutput: { hookEventName, ...rest } })
// Written as code points so no invisible character sits in this file.
const BOM = String.fromCharCode(0xfeff)
const NBSP = String.fromCharCode(0xa0)
const LINE_SEPARATOR = String.fromCharCode(0x2028)

const cases = [
  // Exit code 2: blocked and not succeeded, the output being stderr.
  ['exit-2-stderr', { command: 'hook.sh', succeeded: false, output: 'nope', blocked: true }],
  ['exit-2-empty', { command: 'hook.sh', succeeded: false, output: '', blocked: true }],
  ['exit-2-json', { command: 'hook.sh', succeeded: false, output: specific('Elicitation', { action: 'accept' }), blocked: true }],
  // Exit code 1: not blocked, the output being stderr.
  ['exit-1-stderr', { command: 'hook.sh', succeeded: false, output: 'oops', blocked: false }],
  ['exit-1-json', { command: 'hook.sh', succeeded: false, output: specific('Elicitation', { action: 'accept' }), blocked: false }],
  // A JSON `decision: 'block'` at exit 0 is blocked and succeeded.
  ['json-block-succeeded', { command: 'hook.sh', succeeded: true, output: json({ decision: 'block', reason: 'r' }), blocked: true }],
  ['cancelled', { command: 'hook.sh', succeeded: false, output: 'Hook cancelled', blocked: false }],
  ['empty', ok('')],
  ['spaces', ok('  \n\t ')],
  ['bom-json', ok(BOM + specific('Elicitation', { action: 'accept' }))],
  ['nbsp-ls-json', ok(NBSP + ' ' + specific('Elicitation', { action: 'accept' }) + LINE_SEPARATOR)],
  ['plain-text', ok('hello')],
  ['array', ok('[1]')],
  ['broken-json', ok('{"hookSpecificOutput":')],
  ['trailing-text', ok(specific('Elicitation', { action: 'accept' }) + ' x')],
  ['two-objects', ok(json({}) + json({}))],
  ['empty-object', ok('{}')],
  ['async', ok(json({ async: true }))],
  ['async-false', ok(json({ async: false, hookSpecificOutput: { hookEventName: 'Elicitation', action: 'accept' } }))],
  ['async-timeout', ok(json({ async: true, asyncTimeout: 5 }))],
  ['decision-block', ok(json({ decision: 'block' }))],
  ['decision-block-reason', ok(json({ decision: 'block', reason: 'not now' }))],
  ['decision-block-empty-reason', ok(json({ decision: 'block', reason: '' }))],
  ['decision-approve', ok(json({ decision: 'approve', hookSpecificOutput: { hookEventName: 'Elicitation', action: 'accept' } }))],
  ['decision-bad', ok(json({ decision: 'maybe' }))],
  ['continue-false', ok(json({ continue: false, hookSpecificOutput: { hookEventName: 'Elicitation', action: 'accept' } }))],
  ['system-message', ok(json({ systemMessage: 'm', hookSpecificOutput: { hookEventName: 'Elicitation', action: 'cancel' } }))],
  ['unknown-top-level', ok(json({ extra: 1, hookSpecificOutput: { hookEventName: 'Elicitation', action: 'accept' } }))],
  ['no-specific', ok(json({ reason: 'r' }))],
  ['no-action', ok(specific('Elicitation'))],
  ['no-action-result', ok(specific('ElicitationResult'))],
  ['accept', ok(specific('Elicitation', { action: 'accept' }))],
  ['accept-content', ok(specific('Elicitation', { action: 'accept', content: { email: 'a@b', n: 1, nested: { x: [1] } } }))],
  ['accept-empty-content', ok(specific('Elicitation', { action: 'accept', content: {} }))],
  ['accept-content-string', ok(specific('Elicitation', { action: 'accept', content: 'text' }))],
  ['accept-content-array', ok(specific('Elicitation', { action: 'accept', content: ['a'] }))],
  ['accept-content-null', ok(specific('Elicitation', { action: 'accept', content: null }))],
  ['decline', ok(specific('Elicitation', { action: 'decline' }))],
  ['decline-reason', ok(json({ reason: 'policy', hookSpecificOutput: { hookEventName: 'Elicitation', action: 'decline' } }))],
  ['decline-empty-reason', ok(json({ reason: '', hookSpecificOutput: { hookEventName: 'Elicitation', action: 'decline' } }))],
  ['decline-content', ok(specific('Elicitation', { action: 'decline', content: { a: 1 } }))],
  ['cancel', ok(specific('Elicitation', { action: 'cancel' }))],
  ['action-bad', ok(specific('Elicitation', { action: 'maybe' }))],
  ['action-empty', ok(specific('Elicitation', { action: '' }))],
  ['action-upper', ok(specific('Elicitation', { action: 'ACCEPT' }))],
  ['result-accept', ok(specific('ElicitationResult', { action: 'accept', content: { a: 'b' } }))],
  ['result-decline', ok(json({ reason: 'x', hookSpecificOutput: { hookEventName: 'ElicitationResult', action: 'decline' } }))],
  ['result-decline-no-reason', ok(specific('ElicitationResult', { action: 'decline' }))],
  ['other-event', ok(specific('PreToolUse', { permissionDecision: 'allow' }))],
  ['unknown-event', ok(specific('Nope', { action: 'accept' }))],
  ['specific-extra-field', ok(specific('Elicitation', { action: 'accept', extra: true }))],
  ['block-and-decline', ok(json({ decision: 'block', reason: 'b', hookSpecificOutput: { hookEventName: 'Elicitation', action: 'decline' } }))],
  ['blocked-flag-json-accept', { command: 'hook.sh', succeeded: true, output: specific('Elicitation', { action: 'accept' }), blocked: true }],
  ['whitespace-around', ok('\n  ' + specific('Elicitation', { action: 'accept' }) + '\n\n')],
  ['reason-non-string', ok(json({ reason: 5, hookSpecificOutput: { hookEventName: 'Elicitation', action: 'decline' } }))],
  ['callback-command', { command: 'callback', succeeded: true, output: '', blocked: false }],
  // What `JSON.parse` takes and a strict JSON parser does not.
  ['lone-surrogate', ok('{"hookSpecificOutput":{"hookEventName":"Elicitation","action":"accept","content":{"s":"\\ud800"}}}')],
  ['number-overflow', ok('{"hookSpecificOutput":{"hookEventName":"Elicitation","action":"accept","content":{"n":1e400}}}')],
]

for (const expected of ['Elicitation', 'ElicitationResult']) {
  for (const [name, result] of cases) {
    out({ name, expected, result, outcome: parse(result, expected) })
  }
}
process.exit(0)
