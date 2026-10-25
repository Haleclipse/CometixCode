// Oracle: CC 2.1.88 tools/BashTool/bashSecurity.ts per command.
// Usage: <runtime> security_driver.mjs <in.jsonl> <out.jsonl> [start] [end]
// Input line: a JSON string. Output line: [sync, async] where each is
// [behavior, message, isBashSecurityCheckForMisparsing] of
// bashCommandIsSafe_DEPRECATED and bashCommandIsSafeAsync_DEPRECATED. The
// async one takes CC's parser only with TREE_SITTER_BASH (Bun --feature, or
// CC_FEATURES for the Node hooks); without it, it is the sync one.
import { readFileSync, writeFileSync } from 'node:fs'

const { rebuildRoot } = await import('./patches.mjs')
const SRC = rebuildRoot() + '/src'
const { bashCommandIsSafe_DEPRECATED, bashCommandIsSafeAsync_DEPRECATED } = await import(
  SRC + '/tools/BashTool/bashSecurity.ts'
)
const { ensureInitialized } = await import(SRC + '/utils/bash/parser.ts')
await ensureInitialized()

const cell = r => [r.behavior, r.message ?? null, r.isBashSecurityCheckForMisparsing === true]

const [, , inPath, outPath, startArg, endArg] = process.argv
const lines = readFileSync(inPath, 'utf8').split('\n').filter(l => l.length > 0)
const start = startArg ? Number(startArg) : 0
const end = endArg ? Math.min(Number(endArg), lines.length) : lines.length
const out = []
for (let i = start; i < end; i++) {
  const command = JSON.parse(lines[i])
  let sync, asyncResult
  try {
    sync = cell(bashCommandIsSafe_DEPRECATED(command))
  } catch (e) {
    sync = ['THROW', String(e?.constructor?.name ?? typeof e), false]
  }
  try {
    asyncResult = cell(await bashCommandIsSafeAsync_DEPRECATED(command))
  } catch (e) {
    asyncResult = ['THROW', String(e?.constructor?.name ?? typeof e), false]
  }
  out.push(JSON.stringify([sync, asyncResult]))
}
writeFileSync(outPath, out.join('\n') + (out.length ? '\n' : ''))
