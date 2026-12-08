// BS-1 expected values: CC 2.1.88's simplify, batch, loop and
// keybindings-help bundled skills (`skills/bundled/*.ts`), registered through
// `registerBundledSkill` (`skills/bundledSkills.ts`) and read back from
// `getBundledSkills()`: each command's fields, then its
// `getPromptForCommand` text for a set of arguments.
//
// The production build's values for the gates these modules read are
// AGENT_TRIGGERS, VOICE_MODE and KAIROS_BRIEF on (scripts/build.ts:81, :105,
// :108); KAIROS, QUICK_SEARCH, TERMINAL_PANEL and MESSAGE_ACTIONS are off.
// `../bundled-skill-prompts-2.1.88/cases.jsonl` is Bun's output with those,
// git mode then non-git mode, with CC_REBUILD_ROOT the SrcRef tree:
//   export CC_REBUILD_ROOT=<SrcRef>
//   bun --feature=AGENT_TRIGGERS --feature=VOICE_MODE --feature=KAIROS_BRIEF <abs>/bs1_bundled_skill_prompts_oracle.mjs git
// Node cannot load this graph with KAIROS_BRIEF on: commands.ts requires
// commands/brief.ts while it evaluates, and brief.ts's static import of
// BriefTool.ts, still loading further up the graph, is refused
// (ERR_REQUIRE_CYCLE_MODULE); Bun bundles the cycle. So the runtimes are
// compared without it:
//   CC_FEATURES=AGENT_TRIGGERS,VOICE_MODE node --import <abs>/harness/register.mjs --experimental-transform-types <abs>/bs1_bundled_skill_prompts_oracle.mjs git
//   bun --feature=AGENT_TRIGGERS --feature=VOICE_MODE <abs>/bs1_bundled_skill_prompts_oracle.mjs git
// Node 24.12 and Bun 1.4.2 print the same bytes there, in both modes, and
// Bun's run with KAIROS_BRIEF differs from its run without only in
// keybindings-help's `app:toggleBrief` row (`(none)` → `ctrl+shift+b`,
// defaultBindings.ts:45-47).
//
// `git` is run from inside a git checkout and prints every record; `non-git`
// is run from a directory outside any repository and prints only /batch,
// whose answer depends on `getIsGit()` (memoized for the process, so one
// mode per process) once there is an instruction. Each line is one JSON
// object: `{"command": …}` with the fields a port must match, or
// `{"skill", "args", "cwd", "text"}` with the prompt.
import { pathToFileURL } from 'node:url'
import { rebuildRoot } from './harness/patches.mjs'

const mode = process.argv[2]
if (mode !== 'git' && mode !== 'non-git') {
  throw new Error('usage: bs1_bundled_skill_prompts_oracle.mjs git|non-git')
}

const src = rebuildRoot() + '/src/skills/'
const load = (path) => import(pathToFileURL(src + path).href)
const { getBundledSkills } = await load('bundledSkills.ts')
const { registerSimplifySkill } = await load('bundled/simplify.ts')
const { registerBatchSkill } = await load('bundled/batch.ts')
const { registerLoopSkill } = await load('bundled/loop.ts')
const { registerKeybindingsSkill } = await load('bundled/keybindings.ts')

// `initBundledSkills` order (`index.ts:26`, `:32-33`, `:47-55`).
registerKeybindingsSkill()
registerSimplifySkill()
registerBatchSkill()
registerLoopSkill()

const commands = new Map(getBundledSkills().map((c) => [c.name, c]))
const out = (record) => process.stdout.write(JSON.stringify(record) + '\n')

if (mode === 'git') {
  for (const c of commands.values()) {
    out({
      command: {
        name: c.name,
        description: c.description,
        aliases: c.aliases ?? null,
        whenToUse: c.whenToUse ?? null,
        argumentHint: c.argumentHint ?? null,
        allowedTools: c.allowedTools,
        disableModelInvocation: c.disableModelInvocation,
        userInvocable: c.userInvocable,
        isHidden: c.isHidden,
        hasIsEnabled: typeof c.isEnabled === 'function',
      },
    })
  }
}

const cases = mode === 'git'
  ? [
      ['simplify', ''],
      ['simplify', 'focus on the parser'],
      ['simplify', '  spaced  '],
      ['batch', ''],
      ['batch', '   '],
      ['batch', 'migrate from react to vue'],
      ['batch', '  replace lodash  '],
      ['loop', ''],
      ['loop', ' \t '],
      ['loop', '5m /babysit-prs'],
      ['loop', '  check the deploy every 20m  '],
      ['keybindings-help', ''],
      ['keybindings-help', 'rebind ctrl+s'],
    ]
  : [
      // `batch.ts:111-119`: the usage comes before the git check.
      ['batch', ''],
      ['batch', '   '],
      ['batch', 'migrate from react to vue'],
    ]

for (const [skill, args] of cases) {
  const blocks = await commands.get(skill).getPromptForCommand(args, {})
  if (blocks.length !== 1 || blocks[0].type !== 'text') {
    throw new Error(`${skill}: unexpected blocks ${JSON.stringify(blocks)}`)
  }
  out({ skill, args, cwd: mode, text: blocks[0].text })
}
