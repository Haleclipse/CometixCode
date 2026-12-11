// Review fix #6a expected values: CC 2.1.88's permission-prefix extraction
// for the PowerShell dialog's "Yes, and don't ask again for: ___".
//
//   {"kind": "build", "command", "args", "spec", "prefix"}
//       `shell/specPrefix.ts` `buildPrefix(command, args, getCommandSpec(
//       command.toLowerCase()))`; `spec` is whether a spec was found (only
//       CC's own seven: `@withfig/autocomplete` is not installed)
//   {"kind": "synthetic", "spec", "command", "args", "prefix"}
//       `buildPrefix(command, args, spec)` over one of `SYNTHETIC_SPECS`
//   {"kind": "static", "command", "single", "compound", "pwsh"}
//       `powershell/staticPrefix.ts` `getCommandPrefixStatic(command)` and
//       `getCompoundCommandPrefixesStatic(command, element =>
//       isAllowlistedCommand(element, element.text))`, the filter
//       `PowerShellPermissionRequest.tsx:93-95` passes; `pwsh` is the
//       recording the parse replayed
//
// The cases are `r6a_static_prefix_cases.mjs`'s. From the SrcRef tree with
// CC_REBUILD_ROOT pointing at it (the recorder reads its PARSE_SCRIPT_BODY
// there too), pwsh is replayed from `harness/ps_raw_record.mjs`'s
// recordings (CC_PWSH_REPLAY=1):
//   cd SrcRef && export CC_REBUILD_ROOT=$PWD
//   node <abs>/r6a_static_prefix_cases.mjs > commands.jsonl
//   node <abs>/harness/ps_raw_record.mjs commands.jsonl <raw-dir>
//   CC_PWSH_REPLAY=1 bun --preload <abs>/harness/bun_preload.ts <abs>/r6a_static_prefix_oracle.mjs <raw-dir>/raw-0000.jsonl
//   CC_PWSH_REPLAY=1 node --import <abs>/harness/register.mjs --experimental-transform-types <abs>/r6a_static_prefix_oracle.mjs <raw-dir>/raw-0000.jsonl
// `../static-prefix-2.1.88/cases.jsonl` is Bun's output with the production
// features; Bun's and Node's with AGENT_TRIGGERS,VOICE_MODE, and Node's with
// none, are the same bytes.
import { readFileSync } from 'node:fs'
import { pathToFileURL } from 'node:url'
import { rebuildRoot } from './harness/patches.mjs'
import { BUILD, POWERSHELL, SYNTHETIC, SYNTHETIC_SPECS } from './r6a_static_prefix_cases.mjs'

globalThis.MACRO = {
  VERSION: '2.1.88',
  BUILD_TIME: 'dev',
  PACKAGE_URL: 'https://www.npmjs.com/package/@anthropic-ai/claude-code/v/2.1.88',
  NATIVE_PACKAGE_URL: '',
  VERSION_CHANGELOG: '',
  FEEDBACK_CHANNEL: 'https://github.com/anthropics/claude-code/issues',
  ISSUES_EXPLAINER: 'https://github.com/anthropics/claude-code/issues',
}
if (process.env.CC_PWSH_REPLAY !== '1') throw new Error('run with CC_PWSH_REPLAY=1')
const recordings = new Map(
  readFileSync(process.argv[2], 'utf8')
    .split('\n')
    .filter((line) => line.length > 0)
    .map((line) => JSON.parse(line))
    .map((record) => [record.s, record]),
)
globalThis.__ccPwshReplay = recordings

const root = rebuildRoot()
const load = (path) => import(pathToFileURL(root + path).href)
const { buildPrefix } = await load('/src/utils/shell/specPrefix.ts')
const { getCommandSpec } = await load('/src/utils/bash/registry.ts')
const { getCommandPrefixStatic, getCompoundCommandPrefixesStatic } = await load(
  '/src/utils/powershell/staticPrefix.ts',
)
const { isAllowlistedCommand } = await load('/src/tools/PowerShellTool/readOnlyValidation.ts')

const out = (record) => process.stdout.write(JSON.stringify(record) + '\n')

for (const [command, args] of BUILD) {
  const spec = await getCommandSpec(command.toLowerCase())
  out({ kind: 'build', command, args, spec: !!spec, prefix: await buildPrefix(command, args, spec) })
}

for (const [key, command, args] of SYNTHETIC) {
  const spec = SYNTHETIC_SPECS[key]
  out({ kind: 'synthetic', spec, command, args, prefix: await buildPrefix(command, args, spec) })
}

for (const command of POWERSHELL) {
  const single = await getCommandPrefixStatic(command)
  const compound = await getCompoundCommandPrefixesStatic(command, (element) =>
    isAllowlistedCommand(element, element.text),
  )
  out({ kind: 'static', command, single, compound, pwsh: recordings.get(command) ?? null })
}
process.exit(0)
