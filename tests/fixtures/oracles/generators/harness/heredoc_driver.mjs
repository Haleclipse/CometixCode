// Oracle: CC 2.1.88 utils/bash/heredoc.ts and its commands.ts consumers.
// Usage: <runtime> heredoc_driver.mjs <in.jsonl> <out.jsonl>
// Input line: a JSON string. Output line:
//   {"s", "x": extractHeredocs(s), "q": extractHeredocs(s, {quotedOnly: true}),
//    "has": containsHeredoc(s), "split", "dep", "unsafe", "redir"}
// An extraction is {"p": processedCommand, "h": [[placeholder, fullText,
// delimiter, operatorStartIndex, operatorEndIndex, contentStartIndex,
// contentEndIndex], ...]} in Map order. The random placeholder salts are
// written as <salt>; indices are UTF-16 code units. split, dep, unsafe and
// redir are the consumers.jsonl fields (splitCommandWithOperators,
// splitCommand_DEPRECATED, isUnsafeCompoundCommand_DEPRECATED,
// extractOutputRedirections).
import { readFileSync, writeFileSync } from 'node:fs'

const { rebuildRoot } = await import('./patches.mjs')
const SRC = rebuildRoot() + '/src'
const { extractHeredocs, containsHeredoc } = await import(SRC + '/utils/bash/heredoc.ts')
const {
  splitCommandWithOperators,
  splitCommand_DEPRECATED,
  isUnsafeCompoundCommand_DEPRECATED,
  extractOutputRedirections,
} = await import(SRC + '/utils/bash/commands.ts')

const SALT =
  /(SINGLE_QUOTE|DOUBLE_QUOTE|NEW_LINE|ESCAPED_OPEN_PAREN|ESCAPED_CLOSE_PAREN|HEREDOC_\d+)_[0-9a-f]{16}__/g
const norm = s => s.replace(SALT, '$1_<salt>__')

function extraction(result) {
  return {
    p: norm(result.processedCommand),
    h: [...result.heredocs].map(([placeholder, info]) => [
      norm(placeholder),
      info.fullText,
      info.delimiter,
      info.operatorStartIndex,
      info.operatorEndIndex,
      info.contentStartIndex,
      info.contentEndIndex,
    ]),
  }
}

const [, , inPath, outPath] = process.argv
const lines = readFileSync(inPath, 'utf8').split('\n').filter(l => l.length > 0)
const out = []
for (const line of lines) {
  const s = JSON.parse(line)
  const redir = extractOutputRedirections(s)
  out.push(
    JSON.stringify({
      s,
      x: extraction(extractHeredocs(s)),
      q: extraction(extractHeredocs(s, { quotedOnly: true })),
      has: containsHeredoc(s),
      split: splitCommandWithOperators(s).map(norm),
      dep: splitCommand_DEPRECATED(s).map(norm),
      unsafe: isUnsafeCompoundCommand_DEPRECATED(s),
      redir: {
        commandWithoutRedirections: norm(redir.commandWithoutRedirections),
        redirections: redir.redirections.map(r => ({ target: norm(r.target), operator: r.operator })),
        hasDangerousRedirection: redir.hasDangerousRedirection,
      },
    }),
  )
}
writeFileSync(outPath, out.join('\n') + (out.length ? '\n' : ''))
