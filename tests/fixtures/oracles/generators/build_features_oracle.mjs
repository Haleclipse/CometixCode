// Build-feature expected values: the production value of every key in CC
// 2.1.88's `scripts/build.ts` `FEATURE_FLAGS`, as `bun run scripts/build.ts`
// (no `--dev`) resolves them before any `FEATURE_*` environment override.
//
// The object literal is cut out of build.ts and evaluated with `isDev` false;
// build.ts itself is never run (it bundles and writes dist/). A value that
// depends on `process.platform` (`IS_LIBC_GLIBC`) is written as null: it is
// evaluated under linux and darwin and the two results differ.
//
// From any directory, with CC_REBUILD_ROOT pointing at the SrcRef tree:
//   node <abs>/build_features_oracle.mjs > ../build-features-2.1.88/production.json
//   bun  <abs>/build_features_oracle.mjs > (same bytes)
// Output: {"source", "features": [{"name", "production", "line"}, ...]} in
// build.ts order; `line` is the key's 1-based line in build.ts.
import { readFileSync } from 'node:fs'
import { join } from 'node:path'

const root = process.env.CC_REBUILD_ROOT
if (!root) {
  console.error('CC_REBUILD_ROOT must point at the CC 2.1.88 source tree')
  process.exit(2)
}
const source = readFileSync(join(root, 'scripts', 'build.ts'), 'utf8')

const marker = 'const FEATURE_FLAGS: Record<string, boolean> = {'
const start = source.indexOf(marker)
if (start < 0) {
  console.error(`build.ts has no \`${marker}\``)
  process.exit(1)
}
const open = start + marker.length - 1
let depth = 0
let close = -1
for (let i = open; i < source.length; i++) {
  if (source[i] === '{') depth++
  else if (source[i] === '}' && --depth === 0) {
    close = i
    break
  }
}
const literal = source.slice(open, close + 1)
// The brace count above ignores comments and strings; the table holds no
// braces today, so stop rather than cut it wrongly if it ever does.
if (close < 0 || /[{}]/.test(literal.slice(1, -1))) {
  console.error('FEATURE_FLAGS is no longer a brace-free object literal; update this generator')
  process.exit(1)
}
const evaluate = platform =>
  new Function('isDev', 'process', `return (${literal})`)(false, { platform })
const linux = evaluate('linux')
const darwin = evaluate('darwin')

const features = Object.keys(linux).map(name => {
  const at = source.indexOf(`\n  ${name}:`, open)
  if (at < 0 || at > close) {
    console.error(`cannot find the line of ${name} in FEATURE_FLAGS`)
    process.exit(1)
  }
  const line = source.slice(0, at + 1).split('\n').length
  const production = linux[name] === darwin[name] ? linux[name] : null
  return { name, production, line }
})
process.stdout.write(
  JSON.stringify({ source: 'SrcRef scripts/build.ts FEATURE_FLAGS, isDev false', features }, null, 2) + '\n',
)
