// BS-3 expected values: CC 2.1.88's claude-api bundled skill
// (`skills/bundled/claudeApi.ts`), registered through `registerBundledSkill`
// and read back from `getBundledSkills()`: the command's fields, then its
// `getPromptForCommand` text with the cwd (`runWithCwdOverride`) set to
// directories holding given entries.
//
// The no-language prompt inlines every doc (about 240KB), and every prompt
// opens and closes with the same SKILL.md text, so what the prompts share is
// written once: each `<doc path="P">` body becomes `<<DOC P>>`, the opening
// `<<HEAD>>` and the closing `<<TAIL>>`. Every prompt is asserted to hold
// the same block for each, and putting the blocks back must give the prompt
// again. A test expands the placeholders from the `blocks` record and
// compares the whole text.
//
// Records, one JSON object per line:
//   {"command": …}                          the command's fields
//   {"blocks": {key: text}}                 HEAD, TAIL and each `DOC P`
//   {"lang", "args", "entries", "text"}     a prompt, its blocks as placeholders
//   {"kind", "entries", "lang"}             a cwd whose prompt (no args) is
//                                           byte for byte the `lang` prompt's
//   {"probe", "processed"}                  `processContent(probe).trim()`
// `kind` is `dir` (a directory holding `entries`; a name ending in `/` is a
// subdirectory), `missing` (no such cwd), `file` (the cwd is a file) or
// `unreadable` (a directory holding `entries`, mode 000). `lang` null is the
// no-language prompt. The probes are documents added to CC's `SKILL_FILES`
// object after the other records are written, read back from the python
// prompt's `<doc>` tags, and removed: the shipped docs hold no HTML comment,
// unknown placeholder or non-ASCII key, so without them `processContent`'s
// stripping loop and its `\w` would go unexercised.
//
// claudeApi.ts reads no build feature. Node refuses the require cycles that
// several production features bring into the graph (KAIROS_BRIEF, as in
// bs1_bundled_skill_prompts_oracle.mjs; AGENT_TRIGGERS_REMOTE and
// CCR_REMOTE_SETUP through services/policyLimits), so the runtimes are
// compared on BS-2's set. From the SrcRef tree (its bunfig.toml loads .md as
// text), with CC_REBUILD_ROOT pointing at it:
//   bun --feature=… (every `true` entry of scripts/build.ts) <abs>/bs3_claude_api_prompt_oracle.mjs
//   bun --feature=AGENT_TRIGGERS --feature=VOICE_MODE <abs>/bs3_claude_api_prompt_oracle.mjs
//   CC_FEATURES=AGENT_TRIGGERS,VOICE_MODE node --import <abs>/harness/register.mjs --experimental-transform-types <abs>/bs3_claude_api_prompt_oracle.mjs
// `../claude-api-prompt-2.1.88/cases.jsonl` is the first's output; the
// others, and Node's with no feature, print the same bytes.
import { pathToFileURL } from 'node:url'
import { chmodSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { rebuildRoot } from './harness/patches.mjs'

const root = rebuildRoot()
const load = (path) => import(pathToFileURL(root + path).href)
const { getBundledSkills } = await load('/src/skills/bundledSkills.ts')
const { registerClaudeApiSkill } = await load('/src/skills/bundled/claudeApi.ts')
const { runWithCwdOverride } = await load('/src/utils/cwd.ts')
const content = await load('/src/skills/bundled/claudeApiContent.ts')

registerClaudeApiSkill()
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

const base = realpathSync(mkdtempSync(join(tmpdir(), 'bs3-claude-api-oracle-')))
let made = 0
function cwdFor(kind, entries) {
  const cwd = join(base, `case-${made++}`)
  if (kind === 'missing') return cwd
  if (kind === 'file') {
    writeFileSync(cwd, '')
    return cwd
  }
  mkdirSync(cwd)
  for (const entry of entries) {
    if (entry.endsWith('/')) mkdirSync(join(cwd, entry))
    else writeFileSync(join(cwd, entry), '')
  }
  if (kind === 'unreadable') chmodSync(cwd, 0o000)
  return cwd
}

async function promptIn(kind, entries, args) {
  const cwd = cwdFor(kind, entries)
  const blocks = await runWithCwdOverride(cwd, () => command.getPromptForCommand(args, {}))
  if (kind === 'unreadable') chmodSync(cwd, 0o700)
  if (blocks.length !== 1 || blocks[0].type !== 'text') {
    throw new Error(`unexpected blocks in ${JSON.stringify(entries)}`)
  }
  return blocks[0].text
}

const DOC = /<doc path="([^"]+)">\n([\s\S]*?)\n<\/doc>/g
function bodies(text) {
  return [...text.matchAll(DOC)].map(([, path, body]) => [path, body])
}

// The prompts in full: one per language, with its first indicator's file,
// and the no-language prompt; then with arguments.
const PROMPTS = [
  ['python', '', ['main.py']],
  ['typescript', '', ['index.ts']],
  ['java', '', ['Main.java']],
  ['go', '', ['main.go']],
  ['ruby', '', ['app.rb']],
  ['csharp', '', ['Program.cs']],
  ['php', '', ['index.php']],
  [null, '', []],
  ['python', 'build a chatbot with streaming', ['main.py']],
  [null, '  spaced request  ', []],
  // `if (args)`: white space alone is still a request.
  [null, '   ', []],
]
const full = []
for (const [lang, args, entries] of PROMPTS) {
  full.push({ lang, args, entries, text: await promptIn('dir', entries, args) })
}

// The blocks every prompt shares. HEAD is SKILL.md's text before its
// Reading Guide, TAIL its text from "When to Use WebFetch" on (`:138-143`,
// `:168-171`), both read off the first prompt (no arguments) — TAIL from the
// heading's last occurrence, shared/live-sources.md having one too; each
// `DOC P` a doc's body.
const first = full[0].text
const blocks = {
  HEAD: first.slice(0, first.indexOf('\n\n## Reference Documentation')),
  TAIL: first.slice(first.lastIndexOf('## When to Use WebFetch')),
}
for (const { text } of full) {
  for (const [path, body] of bodies(text)) {
    const key = `DOC ${path}`
    if (key in blocks && blocks[key] !== body) throw new Error(`${path} differs between prompts`)
    blocks[key] = body
  }
}
const shipped = Object.keys(content.SKILL_FILES).sort()
const inlined = Object.keys(blocks).filter((key) => key.startsWith('DOC ')).map((key) => key.slice(4))
if (inlined.sort().join() !== shipped.join()) throw new Error('the prompts do not inline every doc')

const PLACEHOLDER = /<<(HEAD|TAIL|DOC [^>]+)>>/g
const expand = (text) => text.replace(PLACEHOLDER, (_, key) => blocks[key])
const prompts = full.map(({ lang, args, entries, text }) => {
  const once = (block) => {
    if (text.split(block).length !== 2) throw new Error(`a block is not once in ${lang} ${JSON.stringify(args)}`)
  }
  once(blocks.HEAD)
  once(blocks.TAIL)
  if (!text.startsWith(blocks.HEAD)) throw new Error(`${lang} ${JSON.stringify(args)} does not start with HEAD`)
  const compressed = text
    .replace(DOC, (_, path) => `<doc path="${path}">\n<<DOC ${path}>>\n</doc>`)
    .replace(blocks.TAIL, () => '<<TAIL>>')
    .replace(blocks.HEAD, () => '<<HEAD>>')
  if (expand(compressed) !== text) throw new Error(`${lang} ${JSON.stringify(args)} does not round-trip`)
  return { lang, args, entries, text: compressed, full: text }
})
const sortedKeys = ['HEAD', 'TAIL', ...Object.keys(blocks).filter((key) => key.startsWith('DOC ')).sort()]
out({ blocks: Object.fromEntries(sortedKeys.map((key) => [key, blocks[key]])) })
for (const { lang, args, entries, text } of prompts) out({ lang, args, entries, text })

// Which prompt each cwd gets: `detectLanguage`'s order — each language
// against the next, both listed — its two kinds of match (a suffix is not
// a substring, a whole name not a suffix), and its failures.
const DETECTIONS = [
  ['dir', ['requirements.txt']],
  ['dir', ['pyproject.toml']],
  ['dir', ['setup.py']],
  ['dir', ['Pipfile']],
  ['dir', ['.py']],
  ['dir', ['src.py/']],
  ['dir', ['package.json', 'app.py']],
  ['dir', ['package.json']],
  ['dir', ['tsconfig.json']],
  ['dir', ['App.tsx']],
  ['dir', ['main.ts', 'main.go']],
  ['dir', ['pom.xml']],
  ['dir', ['build.gradle']],
  ['dir', ['go.mod']],
  ['dir', ['Gemfile', 'go.mod']],
  ['dir', ['Gemfile']],
  ['dir', ['App.csproj']],
  ['dir', ['composer.json']],
  ['dir', ['py', 'README.md', 'Makefile']],
  ['dir', ['requirements.txt.bak', 'package.json.orig']],
  ['dir', ['main.PY', 'Main.TS']],
  ['dir', ['examples.curl', 'curl']],
  ['dir', ['package.json', 'pom.xml']],
  ['dir', ['pom.xml', 'go.mod']],
  ['dir', ['Gemfile', 'App.csproj']],
  ['dir', ['Program.cs', 'composer.json']],
  ['dir', ['styles.css']],
  ['dir', ['tsconfig.tsbuildinfo']],
  ['dir', ['old-Gemfile']],
  ['dir', ['my-package.json']],
  ['missing', []],
  ['file', []],
  ['unreadable', ['main.py']],
]
for (const [kind, entries] of DETECTIONS) {
  const text = await promptIn(kind, entries, '')
  const same = prompts.filter((p) => p.args === '' && p.full === text)
  if (same.length !== 1) throw new Error(`${kind} ${JSON.stringify(entries)} matches ${same.length} prompts`)
  out({ kind, entries, lang: same[0].lang })
}

// `processContent`, through documents added to the content module's
// `SKILL_FILES` — the object the skill reads, its module instance being
// this one.
const PROBES = [
  'a<!-- c -->\nb',
  'a<!-- c -->b',
  'a<!--\nmulti\nline\n-->\n\nb',
  '<!<!-- c -->-- d -->\nx',
  '<!-- x <!-- y --> z -->',
  '<!-- a --><!-- b -->\n\nc',
  '-->\nkept\n<!--',
  '<!-- only -->\n',
  '{{OPUS_ID}} {{UNKNOWN}} {{ OPUS_ID }} {{Ö}} {{{OPUS_ID}}} {{OPUS_ID}}{{HAIKU_NAME}} {{opus_id}} {{}}',
  '{{PREV_SONNET_ID}}-20250929 {{SONNET_ID}} {{SONNET_NAME}} {{HAIKU_ID}} {{OPUS_NAME}}',
  '<!-- {{OPUS_ID}} -->{{OPUS_ID}}',
  '{{OPUS<!-- x -->_ID}}',
  '  \n padded \t\n',
  // NBSP, BOM, x, LINE SEPARATOR: JS trim strips Unicode white space.
  String.fromCharCode(0xa0, 0xfeff) + "x" + String.fromCharCode(0x2028),
]
const probePaths = PROBES.map((_, i) => `shared/zz-probe-${String(i).padStart(2, '0')}.md`)
PROBES.forEach((probe, i) => {
  content.SKILL_FILES[probePaths[i]] = probe
})
const probed = new Map(bodies(await promptIn('dir', ['main.py'], '')))
for (const path of probePaths) delete content.SKILL_FILES[path]
PROBES.forEach((probe, i) => {
  if (!probed.has(probePaths[i])) throw new Error(`probe ${i} did not reach the prompt`)
  out({ probe, processed: probed.get(probePaths[i]) })
})

rmSync(base, { recursive: true, force: true })
