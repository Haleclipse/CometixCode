// Z-1/Z-2 expected values: CC 2.1.88's `SettingsSchema()`
// (`utils/settings/types.ts`) projected by zod v4's `toJSONSchema` and written
// as `jsonStringify(…, null, 2)` writes it — the text `skills/bundled/
// updateConfig.ts:10-13` embeds in its prompt (with `{ io: 'input' }`).
//
// `toJSONSchema` is imported from the ESM entry CC's own modules load
// (`node_modules/zod/v4/index.js`); the CJS entry is a second zod instance
// whose `.describe()` registry is empty, so every description would vanish.
//
// The schema reads the production build's features and, at first call,
// `USER_TYPE` and `CLAUDE_CODE_ENABLE_XAA` (unset here), so each audience is
// its own process. Features are scripts/build.ts's `true` entries:
//   F=BRIDGE_MODE,BUILTIN_EXPLORE_PLAN_AGENTS,EXTRACT_MEMORIES,BUILDING_CLAUDE_APPS,TRANSCRIPT_CLASSIFIER,AGENT_TRIGGERS,AGENT_TRIGGERS_REMOTE,TEAMMEM,ULTRATHINK,NEW_INIT,CHICAGO_MCP,VOICE_MODE,KAIROS_BRIEF,KAIROS_CHANNELS,LODESTONE,NATIVE_CLIPBOARD_IMAGE,NATIVE_CLIENT_ATTESTATION,CCR_REMOTE_SETUP,ENHANCED_TELEMETRY_BETA,TREE_SITTER_BASH_SHADOW
// Run from the SrcRef tree with CC_REBUILD_ROOT pointing at it:
//   env -u USER_TYPE -u CLAUDE_CODE_ENABLE_XAA CC_FEATURES=$F node --import <abs>/harness/register.mjs --experimental-transform-types <abs>/z_settings_json_schema_oracle.mjs output > external-output.json
//   env -u CLAUDE_CODE_ENABLE_XAA USER_TYPE=ant CC_FEATURES=$F node … output > ant-output.json
//   bun $(printf -- '--feature=%s ' ${F//,/ }) <abs>/z_settings_json_schema_oracle.mjs output   (same env)
// `input` instead of `output` passes `{ io: 'input' }` (updateConfig.ts);
// `any` passes `{ unrepresentable: 'any' }` (schemaOutput.ts), whose output
// is the same bytes as `output`'s — the schema holds nothing unrepresentable.
// Node 24.12 and Bun 1.4.2 print the same bytes; the files are
// `../settings-json-schema-2.1.88/<audience>-<mode>.json`.
import { pathToFileURL } from 'node:url'
import { rebuildRoot } from './harness/patches.mjs'

const params = { output: undefined, input: { io: 'input' }, any: { unrepresentable: 'any' } }
const mode = process.argv[2]
if (!(mode in params)) {
  throw new Error('usage: z_settings_json_schema_oracle.mjs output|input|any')
}
const root = rebuildRoot()
const { SettingsSchema } = await import(pathToFileURL(root + '/src/utils/settings/types.ts').href)
const { jsonStringify } = await import(pathToFileURL(root + '/src/utils/slowOperations.ts').href)
const { toJSONSchema } = await import(pathToFileURL(root + '/node_modules/zod/v4/index.js').href)

const schema = toJSONSchema(SettingsSchema(), params[mode])
process.stdout.write(jsonStringify(schema, null, 2) + '\n')
