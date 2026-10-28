// J3 expected values for `string_utils::{js_replace, js_replace_all,
// js_regex_replace, js_regex_replace_all}`: String.prototype.replace /
// replaceAll with a string replaceValue, run on mulberry32 streams (seed
// 0x13e9) over alphabets dense in `$` patterns, code points above U+FFFF and
// regex-relevant characters. Usage:
//   node j3_replace_oracle.mjs <out.jsonl>
//   bun  j3_replace_oracle.mjs <out.jsonl>
// The two files must be identical. Each line is
// {"op": "replace"|"replaceAll"|"regex", "s", "search"|"pattern"+"global", "r", "out"}.
// The regex patterns are written for regress (no `u` flag, as CC's are).
import { writeFileSync } from 'node:fs'

const out = process.argv[2]
if (!out) throw new Error('usage: j3_replace_oracle.mjs <out.jsonl>')

function mulberry32(seed) {
  let a = seed >>> 0
  return () => {
    a = (a + 0x6d2b79f5) >>> 0
    let t = a
    t = Math.imul(t ^ (t >>> 15), t | 1)
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61)
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
}
const random = mulberry32(0x13e9)
const pick = list => list[Math.floor(random() * list.length)]
const word = (alphabet, max) => {
  let text = ''
  const length = Math.floor(random() * (max + 1))
  for (let i = 0; i < length; i++) text += pick(alphabet)
  return text
}

const STRING_ALPHABET = ['a', 'b', 'x', 'xy', '$', '&', '`', "'", '<', '>', '1', '0', ' ', '😀', 'é']
const TEMPLATE_ALPHABET = ['$', '$', '$', '&', '`', "'", '<', '>', 'x', '1', '0', '2', '9', 'a', 'n', '😀']
const SEARCH_ALPHABET = ['a', 'b', 'x', 'xy', '$', '😀', 'é']
const PATTERNS = [
  ['x', ''],
  ['(a)(b)?', ''],
  ['(?<n>a)|(b)', ''],
  ['(?<n>x)(?<m>y)?', ''],
  ['a*?', ''],
  ['b*', ''],
  ['^', ''],
  ['$', ''],
  ['(\\$)(&)?', ''],
  ['(a)(a)(a)(a)(a)(a)(a)(a)(a)(a)(a)', ''],
  ['[\\s\\S]', ''],
  ['<([^>]*)>', ''],
]

// A result with a lone surrogate (a non-`u` regex such as `[\s\S]` matches
// one code unit of 😀) has no Rust `String`; such cases are skipped.
const wellFormed = text => !/[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/.test(text)
const lines = []
let skipped = 0
const record = value => {
  if (wellFormed(value.out)) lines.push(JSON.stringify(value))
  else skipped++
}
for (let i = 0; i < 4000; i++) {
  const s = word(STRING_ALPHABET, 12)
  const search =
    random() < 0.3 && s.length > 0
      ? Array.from(s).slice(0, 1 + Math.floor(random() * 2)).join('')
      : word(SEARCH_ALPHABET, 2) || 'x'
  const r = word(TEMPLATE_ALPHABET, 8)
  record({ op: 'replace', s, search, r, out: s.replace(search, r) })
  record({ op: 'replaceAll', s, search, r, out: s.replaceAll(search, r) })
}
for (let i = 0; i < 4000; i++) {
  const s = word(STRING_ALPHABET, 12)
  const [pattern] = pick(PATTERNS)
  const global = random() < 0.5
  const r = word(TEMPLATE_ALPHABET, 8)
  const regex = new RegExp(pattern, global ? 'g' : '')
  record({ op: 'regex', s, pattern, global, r, out: s.replace(regex, r) })
}
writeFileSync(out, lines.join('\n') + '\n')
console.log(`${lines.length} cases, ${skipped} skipped (lone surrogate in the result)`)
