// BS-2 expected values: CC 2.1.88's update-config bundled skill
// (`skills/bundled/updateConfig.ts`), registered through
// `registerBundledSkill` and read back from `getBundledSkills()`: the
// command's fields, then its `getPromptForCommand` text for a set of
// arguments.
//
// The full path embeds `jsonStringify(toJSONSchema(SettingsSchema(),
// { io: 'input' }), null, 2)` (`:10-13`). Each prompt holding it has that text
// asserted to occur exactly once and replaced by `<<SETTINGS_JSON_SCHEMA>>`:
// the schema text is the Z-2 oracle's (`../settings-json-schema-2.1.88/
// <audience>-input.json`, same call), and the rest of the prompt depends on
// neither the audience nor the build features.
//
// Usage, from the SrcRef tree with CC_REBUILD_ROOT pointing at it:
//   bun --feature=… (every `true` entry of scripts/build.ts) <abs>/bs2_update_config_prompt_oracle.mjs
// Node cannot load the module graph with KAIROS_BRIEF on (see
// bs1_bundled_skill_prompts_oracle.mjs); without it, Node and Bun print the
// same bytes, and those are the bytes Bun prints with it:
//   CC_FEATURES=AGENT_TRIGGERS,VOICE_MODE node --import <abs>/harness/register.mjs --experimental-transform-types <abs>/bs2_update_config_prompt_oracle.mjs
// The lines are `../update-config-prompt-2.1.88/cases.jsonl`: `{"command": …}`,
// then `{"args", "text"}` per case.
import { pathToFileURL } from 'node:url'
import { rebuildRoot } from './harness/patches.mjs'

const root = rebuildRoot()
const load = (path) => import(pathToFileURL(root + path).href)
const { getBundledSkills } = await load('/src/skills/bundledSkills.ts')
const { registerUpdateConfigSkill } = await load('/src/skills/bundled/updateConfig.ts')
const { SettingsSchema } = await load('/src/utils/settings/types.ts')
const { jsonStringify } = await load('/src/utils/slowOperations.ts')
const { toJSONSchema } = await load('/node_modules/zod/v4/index.js')

registerUpdateConfigSkill()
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

const schema = jsonStringify(toJSONSchema(SettingsSchema(), { io: 'input' }), null, 2)
const MARKER = '<<SETTINGS_JSON_SCHEMA>>'
const cases = [
  '',
  'allow npm commands',
  '  spaced request  ',
  // `startsWith('[hooks-only]')`, then the rest trimmed (`:453-459`).
  '[hooks-only]',
  '[hooks-only]   ',
  '[hooks-only] run prettier after edits',
  '[hooks-only]x',
  '[hooks-only]\t task\t',
  ' [hooks-only] x',
  '[HOOKS-ONLY] x',
]
for (const args of cases) {
  const blocks = await command.getPromptForCommand(args, {})
  if (blocks.length !== 1 || blocks[0].type !== 'text') {
    throw new Error(`unexpected blocks for ${JSON.stringify(args)}`)
  }
  const parts = blocks[0].text.split(schema)
  const expected = args.startsWith('[hooks-only]') ? 1 : 2
  if (parts.length !== expected) {
    throw new Error(`schema occurs ${parts.length - 1} times for ${JSON.stringify(args)}`)
  }
  out({ args, text: parts.join(MARKER) })
}
