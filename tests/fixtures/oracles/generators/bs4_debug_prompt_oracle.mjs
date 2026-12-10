// BS-4 expected values: CC 2.1.88's debug bundled skill
// (`skills/bundled/debug.ts`), registered through `registerBundledSkill` and
// read back from `getBundledSkills()`: the command's fields, then its
// `getPromptForCommand` text for a sequence of calls, each with the debug
// log path (`CLAUDE_CODE_DEBUG_LOGS_DIR`, `utils/debug.ts:230-236`) pointing
// at something this script builds.
//
// The calls run in order in one process: the first is the one that turns
// debug logging on (`enableDebugLogging`, `utils/debug.ts:64-69`), so only
// its prompt can hold the "just enabled" section, and only for the external
// audience. Run once per audience:
//   external — USER_TYPE unset;
//   ant      — USER_TYPE=ant (the script sets it from its argument).
//
// Records, one JSON object per line:
//   {"command": …}
//   {"case", "logs", "setup", "args", "cowork", "text"}
// `logs` is the variable's value: null when unset, "" when empty, else a
// path relative to the run's temp directory. `setup` says what is there:
//   null                      nothing;
//   {"dir": true}             a directory;
//   {"file": recipe}          a file (`"mode": 0` makes it mode 000);
//   {"under_file": recipe}    `logs` names `<a file>/x`, the file being
//                             `logs` without its last component.
// A recipe is {"lines", "fill", "width", "eol", "trailing"}: line i (from
// 1) is `${i} ` followed by `fill` repeated `width` times; the lines are
// joined by `eol`, and `trailing` adds one more `eol`. `cowork` sets
// CLAUDE_CODE_USE_COWORK_PLUGINS=1 for the call.
// In `text`, the run's values are placeholders: <CONFIG> the config home
// (CLAUDE_CONFIG_DIR), <TMP> the temp directory, <CWD> the original cwd,
// <SESSION> the session id.
//
// From the SrcRef tree with CC_REBUILD_ROOT pointing at it:
//   bun --feature=… (every `true` entry of scripts/build.ts) <abs>/bs4_debug_prompt_oracle.mjs external|ant
//   CC_FEATURES=AGENT_TRIGGERS,VOICE_MODE node --import <abs>/harness/register.mjs --experimental-transform-types <abs>/bs4_debug_prompt_oracle.mjs external|ant
// debug.ts reads no build feature. `../debug-prompt-2.1.88/<audience>.jsonl`
// is Bun's output with the production features, and
// `external-launched-with-debug.jsonl` Bun's for `external
// launched-with-debug`; Bun's and Node's with AGENT_TRIGGERS,VOICE_MODE, and
// Node's with none, are the same bytes.
//
// The tail's 64KB window is pinned by `tail-splits-a-character`, the one case
// whose last 20 lines reach past it; `past-64kb` pins the size reported for a
// file larger than the window.
import { pathToFileURL } from 'node:url'
import { chmodSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { rebuildRoot } from './harness/patches.mjs'

const [audience, launch] = process.argv.slice(2)
if ((audience !== 'external' && audience !== 'ant') || (launch && launch !== 'launched-with-debug')) {
  throw new Error('usage: bs4_debug_prompt_oracle.mjs external|ant [launched-with-debug]')
}
if (audience === 'ant') process.env.USER_TYPE = 'ant'
else delete process.env.USER_TYPE
for (const name of ['DEBUG', 'DEBUG_SDK', 'CLAUDE_CODE_DEBUG_LOGS_DIR', 'CLAUDE_CODE_USE_COWORK_PLUGINS']) {
  delete process.env[name]
}
// `launched-with-debug`: the session started with `DEBUG=1`
// (`isDebugMode`, utils/debug.ts:44-57), so the first call finds logging on
// already. Only that call is made.
if (launch) process.env.DEBUG = '1'
const base = realpathSync(mkdtempSync(join(tmpdir(), 'bs4-debug-oracle-')))
const config = join(base, 'config')
process.env.CLAUDE_CONFIG_DIR = config

const root = rebuildRoot()
const load = (path) => import(pathToFileURL(root + path).href)
const { getBundledSkills } = await load('/src/skills/bundledSkills.ts')
const { registerDebugSkill } = await load('/src/skills/bundled/debug.ts')
const { getOriginalCwd, getSessionId } = await load('/src/bootstrap/state.ts')

registerDebugSkill()
const [command] = getBundledSkills()
const out = (record) => process.stdout.write(JSON.stringify(record) + '\n')
out({
  command: {
    name: command.name,
    description: command.description,
    aliases: command.aliases ?? null,
    whenToUse: command.whenToUse ?? null,
    argumentHint: command.argumentHint ?? null,
    allowedTools: command.allowedTools,
    disableModelInvocation: command.disableModelInvocation,
    userInvocable: command.userInvocable,
    isHidden: command.isHidden,
    hasIsEnabled: typeof command.isEnabled === 'function',
  },
})

const content = ({ lines, fill, width, eol, trailing }) => {
  const all = Array.from({ length: lines }, (_, i) => `${i + 1} ${fill.repeat(width)}`)
  return all.join(eol) + (trailing ? eol : '')
}
const lines = (n, extra = {}) => ({ lines: n, fill: 'x', width: 8, eol: '\n', trailing: false, ...extra })

// The 64KB tail of a file of three-byte characters starts inside one when
// the start offset is not a multiple of three past the line's text: widen
// the lines until it does, so the decoder meets a stray continuation byte.
function splitRecipe() {
  for (let width = 6000; ; width++) {
    const recipe = lines(5, { fill: '€', width })
    const bytes = Buffer.from(content(recipe))
    const start = bytes.length - 64 * 1024
    if (start > 0 && (bytes[start] & 0xc0) === 0x80) return recipe
  }
}

const CASES = [
  // The default path (`<config>/debug/<session>.txt`); the first call.
  { case: 'default', logs: null, setup: null, args: '' },
  { case: 'missing', logs: 'logs/missing.txt', setup: null, args: 'the spinner froze' },
  { case: 'empty', logs: 'logs/empty.txt', setup: { file: lines(0) }, args: '' },
  { case: 'few-lines', logs: 'logs/few.txt', setup: { file: lines(5, { trailing: true }) }, args: '' },
  { case: 'many-lines', logs: 'logs/many.txt', setup: { file: lines(30) }, args: '' },
  { case: 'many-lines-trailing', logs: 'logs/many-trailing.txt', setup: { file: lines(30, { trailing: true }) }, args: '' },
  { case: 'crlf', logs: 'logs/crlf.txt', setup: { file: lines(25, { eol: '\r\n', trailing: true }) }, args: '' },
  { case: 'tail-splits-a-character', logs: 'logs/utf8.txt', setup: { file: splitRecipe() }, args: '' },
  { case: 'past-64kb', logs: 'logs/big.txt', setup: { file: lines(3000, { width: 30, trailing: true }) }, args: '' },
  { case: 'directory', logs: 'logs/a-directory', setup: { dir: true }, args: '' },
  { case: 'unreadable', logs: 'logs/unreadable.txt', setup: { file: { ...lines(3), mode: 0 } }, args: '' },
  { case: 'under-a-file', logs: 'logs/plain.txt/x', setup: { under_file: lines(3) }, args: '' },
  { case: 'empty-variable', logs: '', setup: null, args: '' },
  { case: 'white-space-args', logs: 'logs/missing.txt', setup: null, args: '   ' },
  { case: 'cowork', logs: 'logs/missing.txt', setup: null, args: '', cowork: true },
]

mkdirSync(join(base, 'logs'))
const session = getSessionId()
const originalCwd = getOriginalCwd()
const placeholders = (text) =>
  text
    .split(config).join('<CONFIG>')
    .split(base).join('<TMP>')
    .split(originalCwd).join('<CWD>')
    .split(session).join('<SESSION>')

for (const c of launch ? CASES.slice(0, 1) : CASES) {
  const path = c.logs === null || c.logs === '' ? null : join(base, c.logs)
  if (c.setup?.dir) mkdirSync(path)
  if (c.setup?.file) {
    writeFileSync(path, content(c.setup.file))
    if (c.setup.file.mode === 0) chmodSync(path, 0o000)
  }
  if (c.setup?.under_file) writeFileSync(dirname(path), content(c.setup.under_file))
  if (c.logs === null) delete process.env.CLAUDE_CODE_DEBUG_LOGS_DIR
  else process.env.CLAUDE_CODE_DEBUG_LOGS_DIR = path ?? ''
  if (c.cowork) process.env.CLAUDE_CODE_USE_COWORK_PLUGINS = '1'
  const blocks = await command.getPromptForCommand(c.args, {})
  delete process.env.CLAUDE_CODE_USE_COWORK_PLUGINS
  if (c.setup?.file?.mode === 0) chmodSync(path, 0o600)
  if (blocks.length !== 1 || blocks[0].type !== 'text') throw new Error(`unexpected blocks for ${c.case}`)
  const text = blocks[0].text
  if (c.case === 'tail-splits-a-character' && !text.includes('�')) {
    throw new Error('the tail does not start inside a character')
  }
  out({ case: c.case, logs: c.logs, setup: c.setup, args: c.args, cowork: !!c.cowork, text: placeholders(text) })
}

rmSync(base, { recursive: true, force: true })
