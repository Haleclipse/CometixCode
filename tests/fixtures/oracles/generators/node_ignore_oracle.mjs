// Expected values for the npm `ignore` 7.0.5 port (`src/utils/ignore.rs`).
// CC calls `ignore()` with default options (`ignorecase: true`, strict path
// check) in utils/permissions/filesystem.ts:989, skills/loadSkillsDir.ts:1012,
// utils/claudemd.ts:1395 and hooks/fileSuggestions.ts:217.
//
// Usage (from this directory; resolves `ignore` from the CC rebuild tree):
//   node node_ignore_oracle.mjs <out.json>
//   bun  node_ignore_oracle.mjs <out.json>
// The committed fixture `../node-ignore-7.0.5/cases.json` is written under
// Node 24. Output:
//   {"patterns":[{"pattern","rule":null|{"negative","source","invalid"}}],
//    "paths":[…],
//    "single":[[pattern index, [indices of paths `test()` reports ignored]
//               | null when the rule's regex throws]],
//    "sets":[{"patterns","path","ignored","unignored","rule"}],
//    "errors":[{"path","error"}],
//    "fuzzPaths":[…],
//    "fuzz":[[pattern, null | {"negative","source","invalid","hits"}]]}
// (`hits` are indices into `fuzzPaths`, null when the regex throws).
// `source` is the string node-ignore hands to `new RegExp(source, 'i')`,
// captured by wrapping the global constructor (`RegExp.prototype.source`
// would re-escape `/`). `rule` is null when `checkPattern` drops the line.
import { createRequire } from 'node:module'
import { writeFileSync } from 'node:fs'

const require = createRequire(new URL('../../../../../rebuild/package.json', import.meta.url))
const ignore = require('ignore')
const make = ignore.default || ignore

const OriginalRegExp = RegExp
let lastSource = null
globalThis.RegExp = new Proxy(OriginalRegExp, {
  construct(target, args) {
    lastSource = args[0]
    return new target(...args)
  },
})

const BOM = String.fromCharCode(0xfeff)
// Spelled by code point: both look like ASCII / Latin-1 letters.
const KELVIN = String.fromCharCode(0x212a)
const ANGSTROM = String.fromCharCode(0x212b)
const patterns = [
  'foo', 'foo/', '/foo', '/foo/', 'foo/bar', 'foo/bar/', '/foo/bar', 'a/b/c',
  '*', '**', '***', '*.js', '*.js/', 'a*', 'a*b', 'a*b*c', '*a', '*/', '/*', '/*.c',
  'abc/*', 'abc.*', 'abc.*/', '*~', '.*', '.git', '.env',
  '**/foo', '**/foo/bar', 'foo/**', 'foo/**/', 'a/**/b', 'a/**/b/**', '/**/a', '**/a/**',
  '**/', 'a/**', 'a/*/b', 'a/**/*.js', '**/*.pem',
  '?', 'a?c', '??', 'a\\?b', '\\?', 'secr?t',
  '[abc]', '[a-z]x', '[A-z]x', '[0-z]x', '[Z-a]x', '[a-~]x', '[a-Z]x', '[a-Zx]y',
  '[!a]x', '[^a]x', '[', '[abc', 'a]b', '[\\]]', '[a\\]b]', '[a\\\\]b]', '\\[a]',
  '[ab\\\\]', '[ab\\]', '[é]x', '[à-ç]x', '[éa]x', '[é-a]x',
  '\\#foo', '#comment', '\\!foo', '!foo', '!/foo', '\\\\!foo',
  'foo\\ ', 'foo  ', 'foo\\  ', 'foo \\ ', 'a b', 'a\\ b', 'a\\\\ b', 'a\tb',
  'a\\*b', '\\*', 'a\\\\b', 'a\\\\*', '\\', 'a\\', 'a\\\\', 'a\\\\\\',
  'a(b)c', 'a{b}c', 'a+b', 'a|b', 'a$b', 'a^b', 'a.b', '^a', '$',
  BOM + 'bom', 'é', 'données/**', 'секрет', 'k', 's', 'S', 'ß', '𐐨',
  'i', 'I', 'ı', 'İ', 'ſ', KELVIN, 'å', 'Å', ANGSTROM, 'σ', 'ς', 'ẞ', '[ſ]', '[ı]x',
  '\\dx', 'a//b', 'a/**/**/b', 'a/b/**/', '  ', '\t', '', ' leading',
]
const paths = [
  'foo', 'foo/', 'foo/bar', 'foo/bar/', 'foo/bar/baz', 'a/foo', 'a/foo/bar', 'x/foo/bar',
  'abc', 'abc/', 'abc/x', 'abc/x/y', 'abc.js', 'abc.d', 'abc.d/', 'abc.d/x',
  'x.js', 'a/x.js', 'a/b/x.js', '.js', 'x.js/', 'a', 'a/', 'ab', 'acb', 'abbc', 'axbxc',
  'a/b', 'a/x/b', 'a/x/y/b', 'a/b/c', 'a/b/c/d', 'b', 'x/a', 'x/a/y',
  'x~', '.git', '.git/config', '.env', 'k.pem', 'keys/k.pem',
  'secret', 'secrét', 'SECRET', 'x', '_x', 'Bx', 'bx', 'ax', 'Ax', 'xy', 'by', '!x', '^x',
  'éx', 'Éx', 'èx', 'ãx', 'Áx', 'é', 'É', 'e',
  '#foo', '!foo', 'foo ', 'foo  ', 'a b', 'a\tb', 'a*b', 'a\\b', '*', '?', 'a?b', '[a]',
  'a(b)c', 'a{b}c', 'a+b', 'a|b', 'a$b', 'a^b', 'a.b', 'aXb',
  'bom', 'données/x', 'DONNÉES/x', 'СЕКРЕТ', 'K', 'ſ', 'SS', 'ẞ', '𐐀', '5x', 'dx',
  's', 'S', 'i', 'I', 'ı', 'İ', 'k', KELVIN, 'ß', 'Å', 'å', ANGSTROM, 'σ', 'ς', 'Σ',
  'a//b', ' leading', 'leading',
]
const sets = [
  [['secrets', '!secrets/public'], 'secrets/public/key'],
  [['*', '!*.txt'], 'd/x.txt'],
  [['*', '!*.txt'], 'x.txt'],
  [['*.txt', '!x.txt'], 'x.txt'],
  [['*.txt', '!x.txt', 'x*'], 'x.txt'],
  [['a', '!a', 'A'], 'a'],
  [['*.pem', 'keys'], 'keys/x.pem'],
  [['a/b', 'a'], 'a/b/c'],
  [['Foo', 'foo'], 'foo/x'],
  [['foo', 'Foo'], 'FOO'],
  [['secret.txt '], 'secret.txt'],
  [['!foo'], 'foo'],
  [['foo/', '!foo/bar'], 'foo/bar'],
  [['/a/**', '!/a/b'], 'a/b'],
  [['a/**', '!a/b/**'], 'a/b/c'],
]
const errorPaths = ['', '/abs', './a', '../a', '.', '..', 'a/../b', '.a']

const patternRows = patterns.map(pattern => {
  const ig = make().add([pattern])
  const rule = ig._rules._rules[0]
  if (!rule) return { pattern, rule: null }
  lastSource = null
  let invalid = false
  try {
    void rule.regex
  } catch {
    // `new RegExp` throws on the first test (e.g. a descending range
    // `sanitizeRange` does not see); the Rust port never matches instead.
    invalid = true
  }
  return { pattern, rule: { negative: rule.negative, source: lastSource, invalid } }
})
const single = []
patterns.forEach((pattern, index) => {
  if (patternRows[index].rule?.invalid) {
    single.push([index, null])
    return
  }
  const ig = make().add([pattern])
  const hits = []
  paths.forEach((path, pathIndex) => {
    if (ig.test(path).ignored) hits.push(pathIndex)
  })
  single.push([index, hits])
})
const setRows = sets.map(([setPatterns, path]) => {
  const result = make().add(setPatterns).test(path)
  return {
    patterns: setPatterns,
    path,
    ignored: result.ignored,
    unignored: result.unignored,
    rule: result.rule ? result.rule.pattern : null,
  }
})
const errors = errorPaths.map(path => {
  try {
    make().add(['x']).test(path)
    return { path, error: null }
  } catch (error) {
    return { path, error: `${error.name}: ${error.message}` }
  }
})

// Random patterns over the characters the REPLACERS treat specially, from a
// fixed seed (mulberry32), each with its regex source and its hits among
// `fuzzPaths`.
let seed = 0x4e6f6465
const random = () => {
  seed |= 0
  seed = (seed + 0x6d2b79f5) | 0
  let t = Math.imul(seed ^ (seed >>> 15), 1 | seed)
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296
}
const alphabet = [
  'a', 'b', 'A', 'z', '0', '/', '\\', '*', '?', '[', ']', '!', '#', '^', '$',
  '.', '{', '}', '(', ')', '+', '|', '-', ' ', '\t', 'é', 'ſ', 'ı',
]
const fuzzPaths = [
  'a', 'b', 'A', 'ab', 'a/b', 'a/b/c', 'b/a', 'a.b', 'a b', 'a*', '*', '?', '!a',
  '#a', 'a]', '[a]', 'a/', 'a/b/', 'é', 'É', 's', 'S', 'i', 'I', 'z', '0', 'a\\b',
  'a$', 'a^b', 'a-b', '-',
]
const fuzz = []
for (let i = 0; i < 3000; i++) {
  const length = 1 + Math.floor(random() * 8)
  let pattern = ''
  for (let j = 0; j < length; j++) pattern += alphabet[Math.floor(random() * alphabet.length)]
  const ig = make().add([pattern])
  const rule = ig._rules._rules[0]
  if (!rule) {
    fuzz.push([pattern, null])
    continue
  }
  lastSource = null
  let invalid = false
  try {
    void rule.regex
  } catch {
    invalid = true
  }
  const hits = invalid
    ? null
    : fuzzPaths.flatMap((path, index) => (ig.test(path).ignored ? [index] : []))
  fuzz.push([pattern, { negative: rule.negative, source: lastSource, invalid, hits }])
}

const out = process.argv[2]
if (!out) throw new Error('usage: node_ignore_oracle.mjs <out.json>')
writeFileSync(
  out,
  JSON.stringify(
    { patterns: patternRows, paths, single, sets: setRows, errors, fuzzPaths, fuzz },
    null,
    1,
  ) + '\n',
)
