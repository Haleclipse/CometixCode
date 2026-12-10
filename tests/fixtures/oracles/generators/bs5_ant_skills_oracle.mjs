// BS-5 expected values: CC 2.1.88's internal-audience bundled skills —
// verify, lorem-ipsum, skillify, remember, stuck (`skills/bundled/*.ts`) —
// registered in `initBundledSkills` order (`index.ts:27`, `:29-31`, `:34`)
// and read back from `getBundledSkills()`.
//
// Run per audience: `external` (USER_TYPE unset: each register function
// returns early, so the only record is `{"commands": []}`) and `ant`
// (USER_TYPE=ant). Records for `ant`, one JSON object per line:
//   {"commands": [...]}                         each command's fields
//   {"skill", "args", "text"}                   a deterministic prompt
//   {"skill": "lorem-ipsum", "args", "words", "prefix"}
//                                               a random one: its word count
//                                               and the text ahead of the
//                                               filler (null when none)
//   {"lorem_words": [...]}                      every word the 500,000-token
//                                               run used, sorted: the list
//                                               itself is not exported
//   {"verify_files": {path: content}}           what verify extracted
//   {"skill": "skillify", "case", "memory", "messages", "args",
//    "text" | "rejects"}
// skillify's `memory` is the session memory file's content (null: no file;
// {"dir": true}: a directory in its place; {"under_file": true}: a file in
// place of its directory; {"unreadable": s}: the file, mode 000), `messages`
// the conversation, each one of {"user": s}, {"user_meta": s},
// {"user_blocks": [s…]}, {"user_image": true}, {"user_tool_result": s},
// {"assistant": s}, {"compact_boundary": true}, built with CC's own
// constructors. verify's text holds `<VERIFY_DIR>` for its extraction
// directory (`getBundledSkillExtractDir('verify')`).
//
// From the SrcRef tree with CC_REBUILD_ROOT pointing at it:
//   bun --feature=… (every `true` entry of scripts/build.ts) <abs>/bs5_ant_skills_oracle.mjs external|ant
//   CC_FEATURES=AGENT_TRIGGERS,VOICE_MODE node --import <abs>/harness/register.mjs --experimental-transform-types <abs>/bs5_ant_skills_oracle.mjs external|ant
// None of these modules reads a build feature. `../ant-skills-2.1.88/
// <audience>.jsonl` is Bun's output with the production features; Bun's and
// Node's with AGENT_TRIGGERS,VOICE_MODE, and Node's with none, are the same
// bytes.
import { pathToFileURL } from 'node:url'
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { rebuildRoot } from './harness/patches.mjs'

// Bun's bunfig.toml `[define]` values, for Node (as harness/cases_driver.mjs):
// verify's extraction directory reads MACRO.VERSION.
globalThis.MACRO = {
  VERSION: '2.1.88',
  BUILD_TIME: 'dev',
  PACKAGE_URL: 'https://www.npmjs.com/package/@anthropic-ai/claude-code/v/2.1.88',
  NATIVE_PACKAGE_URL: '',
  VERSION_CHANGELOG: '',
  FEEDBACK_CHANNEL: 'https://github.com/anthropics/claude-code/issues',
  ISSUES_EXPLAINER: 'https://github.com/anthropics/claude-code/issues',
}

const audience = process.argv[2]
if (audience !== 'external' && audience !== 'ant') {
  throw new Error('usage: bs5_ant_skills_oracle.mjs external|ant')
}
if (audience === 'ant') process.env.USER_TYPE = 'ant'
else delete process.env.USER_TYPE
const base = realpathSync(mkdtempSync(join(tmpdir(), 'bs5-ant-skills-oracle-')))
process.env.CLAUDE_CONFIG_DIR = join(base, 'config')
const project = join(base, 'project')
mkdirSync(project)

const root = rebuildRoot()
const load = (path) => import(pathToFileURL(root + path).href)
const { getBundledSkills, getBundledSkillExtractDir } = await load('/src/skills/bundledSkills.ts')
const { registerVerifySkill } = await load('/src/skills/bundled/verify.ts')
const { registerLoremIpsumSkill } = await load('/src/skills/bundled/loremIpsum.ts')
const { registerSkillifySkill } = await load('/src/skills/bundled/skillify.ts')
const { registerRememberSkill } = await load('/src/skills/bundled/remember.ts')
const { registerStuckSkill } = await load('/src/skills/bundled/stuck.ts')
const { runWithCwdOverride } = await load('/src/utils/cwd.ts')
const { getSessionMemoryPath, getBundledSkillsRoot } = await load('/src/utils/permissions/filesystem.ts')
const { createUserMessage, createAssistantMessage, createCompactBoundaryMessage } = await load('/src/utils/messages.ts')

// `initBundledSkills` order, the other skills between them left out.
registerVerifySkill()
registerLoremIpsumSkill()
registerSkillifySkill()
registerRememberSkill()
registerStuckSkill()

const out = (record) => process.stdout.write(JSON.stringify(record) + '\n')
const commands = getBundledSkills()
out({
  commands: commands.map((command) => ({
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
  })),
})
if (audience === 'external') {
  rmSync(base, { recursive: true, force: true })
  process.exit(0)
}

const byName = new Map(commands.map((command) => [command.name, command]))
const text = async (name, args, context = {}) => {
  const blocks = await runWithCwdOverride(project, () => byName.get(name).getPromptForCommand(args, context))
  if (blocks.length !== 1 || blocks[0].type !== 'text') throw new Error(`unexpected blocks for ${name}`)
  return blocks[0].text
}

const verifyDir = getBundledSkillExtractDir('verify')
for (const args of ['', 'check the login flow end to end']) {
  out({ skill: 'verify', args, text: (await text('verify', args)).split(verifyDir).join('<VERIFY_DIR>') })
}
out({
  verify_files: Object.fromEntries(
    ['examples/cli.md', 'examples/server.md'].map((path) => [path, readFileSync(join(verifyDir, path), 'utf-8')]),
  ),
})
for (const args of ['', 'only the team memory parts']) {
  out({ skill: 'remember', args, text: await text('remember', args) })
}
for (const args of ['', 'PID 4242 pegged at 100%']) {
  out({ skill: 'stuck', args, text: await text('stuck', args) })
}

// lorem-ipsum: `parseInt(args)` refusals, its default, prefixes and cap.
const LOREM = [
  'abc', '0', '-5', '   ', 'Infinity', '-0',
  '', '10k', '0x10', '1e3', '  7  ', '+12', '25.9',
  '500000', '600000', '99999999999999999999', '1000000000000000000000', '9'.repeat(400),
]
let words = null
for (const args of LOREM) {
  const result = await text('lorem-ipsum', args)
  if (result.startsWith('Invalid token count.')) {
    out({ skill: 'lorem-ipsum', args, text: result })
    continue
  }
  const split = result.indexOf('\n\n')
  const prefix = result.startsWith('Requested ') ? result.slice(0, split) : null
  const filler = prefix === null ? result : result.slice(split + 2)
  const used = filler.split(/\s+/).map((word) => word.replace(/\.$/, ''))
  if (prefix !== null && words === null) words = [...new Set(used)].sort()
  out({ skill: 'lorem-ipsum', args, words: used.length, prefix })
}
out({ lorem_words: words })

// skillify.
const toMessages = (specs) =>
  specs.map((spec) => {
    if ('user' in spec) return createUserMessage({ content: spec.user })
    if ('user_meta' in spec) return createUserMessage({ content: spec.user_meta, isMeta: true })
    if ('user_blocks' in spec) {
      return createUserMessage({ content: spec.user_blocks.map((t) => ({ type: 'text', text: t })) })
    }
    if ('user_image' in spec) {
      return createUserMessage({
        content: [{ type: 'image', source: { type: 'base64', media_type: 'image/png', data: 'iVBORw0KGgo=' } }],
      })
    }
    if ('user_tool_result' in spec) {
      return createUserMessage({
        content: [{ type: 'tool_result', tool_use_id: 'toolu_1', content: spec.user_tool_result }],
      })
    }
    if ('assistant' in spec) return createAssistantMessage({ content: spec.assistant })
    if ('compact_boundary' in spec) return createCompactBoundaryMessage('manual', 0)
    throw new Error(`unknown message ${JSON.stringify(spec)}`)
  })
const conversation = [
  { user: 'before the first boundary' },
  { compact_boundary: true },
  { user: 'between the boundaries' },
  { compact_boundary: true },
  { user: 'first ask' },
  { assistant: 'on it' },
  { user_blocks: ['second', 'ask'] },
  { user_image: true },
  { user_tool_result: 'tool output text' },
  { user: '   ' },
  // BOM and NBSP: white space to JS `trim`.
  { user: String.fromCharCode(0xfeff, 0xa0) },
  { user_meta: 'meta note' },
  { user: 'price is $5 and $& here' },
]
const SKILLIFY = [
  { case: 'nothing', memory: null, messages: [], args: '' },
  {
    case: 'memory-and-messages',
    memory: "Deployed via $& and $' and $$ and $` then {{userMessages}} kept.\n",
    messages: conversation,
    args: 'ship "$&" flows',
  },
  { case: 'args-with-a-pattern', memory: 'plain', messages: [{ user: 'one' }], args: "$'" },
  { case: 'empty-memory-file', memory: '', messages: [{ user: 'one' }], args: '' },
  { case: 'memory-is-a-directory', memory: { dir: true }, messages: [], args: '' },
  // ENOTDIR and EACCES are inaccessible (`isFsInaccessible`): no memory.
  { case: 'memory-under-a-file', memory: { under_file: true }, messages: [], args: '' },
  { case: 'memory-unreadable', memory: { unreadable: 'secret' }, messages: [], args: '' },
]
const memoryPath = await runWithCwdOverride(project, () => getSessionMemoryPath())
for (const c of SKILLIFY) {
  rmSync(dirname(memoryPath), { recursive: true, force: true })
  if (typeof c.memory === 'string') {
    mkdirSync(dirname(memoryPath), { recursive: true })
    writeFileSync(memoryPath, c.memory)
  } else if (c.memory?.dir) {
    mkdirSync(memoryPath, { recursive: true })
  } else if (c.memory?.under_file) {
    mkdirSync(dirname(dirname(memoryPath)), { recursive: true })
    writeFileSync(dirname(memoryPath), '')
  } else if (c.memory?.unreadable !== undefined) {
    mkdirSync(dirname(memoryPath), { recursive: true })
    writeFileSync(memoryPath, c.memory.unreadable)
    chmodSync(memoryPath, 0o000)
  }
  const record = { skill: 'skillify', case: c.case, memory: c.memory, messages: c.messages, args: c.args }
  try {
    record.text = await text('skillify', c.args, { messages: toMessages(c.messages) })
  } catch {
    record.rejects = true
  }
  if (c.memory?.unreadable !== undefined) chmodSync(memoryPath, 0o600)
  out(record)
}

rmSync(base, { recursive: true, force: true })
rmSync(getBundledSkillsRoot(), { recursive: true, force: true })
