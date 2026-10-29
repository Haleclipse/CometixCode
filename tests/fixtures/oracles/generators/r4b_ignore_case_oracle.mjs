// R4b expected values for npm `ignore` 7.0.5's default case-insensitive
// matching, which CC's `matchingRuleForInput` relies on
// (utils/permissions/filesystem.ts:989-1011: `ignore().add(patterns)`, then
// `ig.test(relative)` and `patternMap.get(rule.pattern + '/**') ??
// patternMap.get(rule.pattern)`). node-ignore compiles each pattern into a
// RegExp with the `i` flag and no `u` (index.js:401-403), so case folding is
// ECMAScript `Canonicalize`: one UTF-16 code unit uppercased, never from
// outside ASCII into it; a character class matches when some member folds to
// the same unit as the input.
//
// Usage (from this directory; resolves `ignore` from the CC rebuild tree):
//   node r4b_ignore_case_oracle.mjs
//   bun  r4b_ignore_case_oracle.mjs
// Prints one JSON line per [patterns, path, ignored, rule pattern | null].
// The path goes through NFC first, as `matchingRuleForInput`'s `expandPath`
// does (utils/path.ts:55-84; the Kelvin sign NFC-normalizes to `K`, so it
// matches `k` end to end even though `ignore` alone would not); patterns are
// not normalized. Node 24.12 and Bun give the same lines; the table in the
// `permissions::filesystem` test
// `rule_matching_folds_case_like_official_ignore_package` is this output.
import { createRequire } from 'node:module'

const require = createRequire(new URL('../../../../../rebuild/package.json', import.meta.url))
const ignore = require('ignore')
const make = ignore.default || ignore

const cases = [
  [['données/**'], 'DONNÉES/x'],
  [['секрет'], 'СЕКРЕТ/a'],
  [['straße'], 'STRASSE'],
  [['straße'], 'STRAßE'],
  // U+212A KELVIN SIGN.
  [['k'], 'K'],
  [['s'], 'ſ'],
  [['ǆ'], 'ǅ'],
  [['ǆ'], 'Ǆ'],
  [['ı'], 'I'],
  [['i'], 'İ'],
  [['secrets/**'], 'SECRETS/a.pem'],
  [['[a-c]x'], 'Bx'],
  [['[à-ç]x'], 'Áx'],
  [['[éa]x'], 'Éx'],
  [['é*'], 'É.txt'],
  [['\\É'], 'é'],
  [['𐐨'], '𐐀'],
  [['µ'], 'Μ'],
  [['ÿ'], 'Ÿ'],
  // ASCII ranges fold by member, not by uppercasing the ends.
  [['[A-z]x'], '_x'],
  [['[0-z]x'], '_x'],
  [['[0-a]x'], 'bx'],
  [['[Z-a]x'], 'ax'],
  [['[_-z]x'], 'zx'],
  [['[a-~]x'], '_x'],
  // A descending range is removed by node-ignore's sanitizeRange.
  [['[a-Z]x'], 'ax'],
  [['[a-Zx]y'], 'by'],
  [['[a-Zx]y'], 'xy'],
  // The first positive pattern that matches is the one reported.
  [['Foo', 'foo'], 'foo/x'],
  [['foo', 'Foo'], 'FOO'],
  // Trailing spaces are part of the reported pattern.
  [['secret.txt '], 'secret.txt'],
]
for (const [patterns, path] of cases) {
  const result = make().add(patterns).test(path.normalize('NFC'))
  console.log(JSON.stringify([patterns, path, result.ignored, result.rule ? result.rule.pattern : null]))
}
