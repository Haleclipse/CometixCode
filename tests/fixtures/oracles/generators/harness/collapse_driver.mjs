// Oracle: CC 2.1.88 tools/BashTool/BashTool.tsx isSearchOrReadBashCommand,
// isSilentBashCommand and isAutobackgroundingAllowed. The module itself
// pulls in the whole tool UI, so their source (with the command sets they
// read) is taken verbatim from the file, transpiled, and run against the real
// splitCommandWithOperators / splitCommand_DEPRECATED of utils/bash/commands.ts.
// Usage: <runtime> collapse_driver.mjs <in.jsonl> <out.jsonl>
// Input line: a JSON string. Output line:
//   {"s", "sr": [isSearch, isRead, isList], "silent", "auto"}
import { readFileSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'

const { rebuildRoot } = await import('./patches.mjs')
const ROOT = rebuildRoot()
const SRC = ROOT + '/src'
const { splitCommandWithOperators, splitCommand_DEPRECATED } = await import(
  SRC + '/utils/bash/commands.ts'
)
const ts = createRequire(ROOT + '/package.json')('typescript')

const text = readFileSync(SRC + '/tools/BashTool/BashTool.tsx', 'utf8')
function between(start, end) {
  const from = text.indexOf(start)
  const to = from < 0 ? -1 : text.indexOf(end, from)
  if (from < 0 || to < 0) throw new Error(`BashTool.tsx no longer has ${start}`)
  return text.slice(from, to)
}
const source =
  between('const BASH_SEARCH_COMMANDS', '// Check if background tasks are disabled') +
  between('function isAutobackgroundingAllowed', '\n}\n') +
  '\n}\n'
const js = ts.transpileModule(source.replace(/^export /gm, ''), {
  compilerOptions: { target: ts.ScriptTarget.ES2022 },
}).outputText
const { isSearchOrReadBashCommand, isSilentBashCommand, isAutobackgroundingAllowed } =
  new Function(
    'splitCommandWithOperators',
    'splitCommand_DEPRECATED',
    js + '\nreturn { isSearchOrReadBashCommand, isSilentBashCommand, isAutobackgroundingAllowed }',
  )(splitCommandWithOperators, splitCommand_DEPRECATED)

const [, , inPath, outPath] = process.argv
const lines = readFileSync(inPath, 'utf8').split('\n').filter(l => l.length > 0)
const out = []
for (const line of lines) {
  const s = JSON.parse(line)
  const sr = isSearchOrReadBashCommand(s)
  out.push(
    JSON.stringify({
      s,
      sr: [sr.isSearch, sr.isRead, sr.isList],
      silent: isSilentBashCommand(s),
      auto: isAutobackgroundingAllowed(s),
    }),
  )
}
writeFileSync(outPath, out.join('\n') + (out.length ? '\n' : ''))
