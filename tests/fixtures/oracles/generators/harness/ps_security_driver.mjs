// Oracle: CC 2.1.88 utils/powershell/parser.ts parsePowerShellCommand and
// tools/PowerShellTool/powershellSecurity.ts powershellCommandIsSafe per
// command, over pwsh output recorded by ps_raw_record.mjs. Run with
// CC_PWSH_REPLAY=1 (patches.mjs): CC's whole parse path runs (byte limit,
// execa result handling, trim, jsonParse, transformRawOutput) with the spawn
// answered from the recording.
// Usage: CC_PWSH_REPLAY=1 <runtime> ps_security_driver.mjs <raw.jsonl> <out.jsonl>
// Input line: a ps_raw_record.mjs record. Output line: [parsed, safety], where
// parsed is CC's ParsedPowerShellCommand as JSON (undefined fields absent) and
// safety is [behavior, message]; a throw is ["THROW", name].
import { readFileSync, writeFileSync } from 'node:fs'

const { rebuildRoot } = await import('./patches.mjs')
const SRC = rebuildRoot() + '/src'
const { parsePowerShellCommand } = await import(SRC + '/utils/powershell/parser.ts')
const { powershellCommandIsSafe } = await import(SRC + '/tools/PowerShellTool/powershellSecurity.ts')

const [, , inPath, outPath] = process.argv
const records = readFileSync(inPath, 'utf8')
  .split('\n')
  .filter(l => l.length > 0)
  .map(l => JSON.parse(l))
globalThis.__ccPwshReplay = new Map(records.map(r => [r.s, r]))

const thrown = e => ['THROW', String(e?.constructor?.name ?? typeof e)]
const out = []
for (const { s } of records) {
  let parsed, safety
  try {
    parsed = await parsePowerShellCommand(s)
  } catch (e) {
    out.push(JSON.stringify([thrown(e), thrown(e)]))
    continue
  }
  try {
    const r = powershellCommandIsSafe(s, parsed)
    safety = [r.behavior, r.message ?? null]
  } catch (e) {
    safety = thrown(e)
  }
  out.push(JSON.stringify([parsed, safety]))
}
writeFileSync(outPath, out.join('\n') + (out.length ? '\n' : ''))
