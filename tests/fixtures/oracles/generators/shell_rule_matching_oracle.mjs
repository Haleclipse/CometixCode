// Expected values for `utils::permissions::shell_rule_matching`: CC 2.1.88
// `utils/permissions/shellRuleMatching.ts` `permissionRuleExtractPrefix`,
// `hasWildcards`, `matchWildcardPattern` and `parsePermissionRule` with the
// placeholders (`:12-20`, `:43-181`), copied below with types and most
// comments removed, statements unchanged,
// run on hand-written cases and on a mulberry32 stream of patterns and
// commands dense in the characters the escaping treats specially, `*` and
// `\`, case-fold look-alikes, the whitespace JS `trim` and Rust `trim` disagree
// on, line terminators and characters above U+FFFF. Usage:
//   node shell_rule_matching_oracle.mjs <out.jsonl> [count] [seed]
//   bun  shell_rule_matching_oracle.mjs <out.jsonl> [count] [seed]
// Defaults: count 20000, seed 0x5e11 (the committed fixture
// `../shell-rule-matching-2.1.88/cases.jsonl`). Node 24 and Bun must write the
// same file. Each line is either
//   {"rule", "parsed": {"type", "value"}}            parsePermissionRule
//   {"pattern", "command", "caseInsensitive", "matches"}  matchWildcardPattern
import { writeFileSync } from 'node:fs'

// --- CC shellRuleMatching.ts:12-20 ---
const ESCAPED_STAR_PLACEHOLDER = '\x00ESCAPED_STAR\x00'
const ESCAPED_BACKSLASH_PLACEHOLDER = '\x00ESCAPED_BACKSLASH\x00'
const ESCAPED_STAR_PLACEHOLDER_RE = new RegExp(ESCAPED_STAR_PLACEHOLDER, 'g')
const ESCAPED_BACKSLASH_PLACEHOLDER_RE = new RegExp(
  ESCAPED_BACKSLASH_PLACEHOLDER,
  'g',
)

// --- CC shellRuleMatching.ts:43-48 ---
function permissionRuleExtractPrefix(permissionRule) {
  const match = permissionRule.match(/^(.+):\*$/)
  return match?.[1] ?? null
}

// --- CC shellRuleMatching.ts:54-79 ---
function hasWildcards(pattern) {
  // If it ends with :*, it's legacy prefix syntax, not wildcard
  if (pattern.endsWith(':*')) {
    return false
  }
  for (let i = 0; i < pattern.length; i++) {
    if (pattern[i] === '*') {
      let backslashCount = 0
      let j = i - 1
      while (j >= 0 && pattern[j] === '\\') {
        backslashCount++
        j--
      }
      if (backslashCount % 2 === 0) {
        return true
      }
    }
  }
  return false
}

// --- CC shellRuleMatching.ts:90-155 ---
function matchWildcardPattern(pattern, command, caseInsensitive = false) {
  const trimmedPattern = pattern.trim()
  let processed = ''
  let i = 0
  while (i < trimmedPattern.length) {
    const char = trimmedPattern[i]
    if (char === '\\' && i + 1 < trimmedPattern.length) {
      const nextChar = trimmedPattern[i + 1]
      if (nextChar === '*') {
        processed += ESCAPED_STAR_PLACEHOLDER
        i += 2
        continue
      } else if (nextChar === '\\') {
        processed += ESCAPED_BACKSLASH_PLACEHOLDER
        i += 2
        continue
      }
    }
    processed += char
    i++
  }
  const escaped = processed.replace(/[.+?^${}()|[\]\\'"]/g, '\\$&')
  const withWildcards = escaped.replace(/\*/g, '.*')
  let regexPattern = withWildcards
    .replace(ESCAPED_STAR_PLACEHOLDER_RE, '\\*')
    .replace(ESCAPED_BACKSLASH_PLACEHOLDER_RE, '\\\\')
  const unescapedStarCount = (processed.match(/\*/g) || []).length
  if (regexPattern.endsWith(' .*') && unescapedStarCount === 1) {
    regexPattern = regexPattern.slice(0, -3) + '( .*)?'
  }
  const flags = 's' + (caseInsensitive ? 'i' : '')
  const regex = new RegExp(`^${regexPattern}$`, flags)
  return regex.test(command)
}

// --- CC shellRuleMatching.ts:160-181 ---
function parsePermissionRule(permissionRule) {
  const prefix = permissionRuleExtractPrefix(permissionRule)
  if (prefix !== null) {
    return { type: 'prefix', prefix }
  }
  if (hasWildcards(permissionRule)) {
    return { type: 'wildcard', pattern: permissionRule }
  }
  return { type: 'exact', command: permissionRule }
}

const c = String.fromCodePoint
const KELVIN = c(0x212a)
const LONG_S = c(0x17f)
const DOTLESS_I = c(0x131)
const DOTTED_I = c(0x130)
const NEL = c(0x85)
const BOM = c(0xfeff)
const NBSP = c(0xa0)
const LS = c(0x2028)
const PS = c(0x2029)
const IDEOGRAPHIC_SPACE = c(0x3000)
const NUL = c(0)
const GRIN = c(0x1f600)

const out = process.argv[2]
if (!out) throw new Error('usage: shell_rule_matching_oracle.mjs <out.jsonl> [count] [seed]')
const count = Number(process.argv[3] ?? 20000)
const seed = Number(process.argv[4] ?? 0x5e11)

const lines = []
// Every string must be one a Rust `&str` holds.
const wellFormed = (...strings) => {
  for (const s of strings) if (!s.isWellFormed()) throw new Error(`lone surrogate in ${JSON.stringify(s)}`)
}
const rule = r => {
  wellFormed(r)
  const parsed = parsePermissionRule(r)
  const value = parsed.type === 'prefix' ? parsed.prefix : parsed.type === 'wildcard' ? parsed.pattern : parsed.command
  lines.push(JSON.stringify({ rule: r, parsed: { type: parsed.type, value } }))
}
const wildcard = (pattern, command, caseInsensitive) => {
  wellFormed(pattern, command)
  lines.push(JSON.stringify({ pattern, command, caseInsensitive, matches: matchWildcardPattern(pattern, command, caseInsensitive) }))
}

// Hand-written rules.
for (const r of [
  'npm:*', ':*', 'a:*', 'git push:*', 'x:*:*', 'a\nb:*', 'a\rb:*', `a${LS}b:*`, `a${PS}b:*`, `a${NEL}b:*`,
  '*', '\\*', '\\\\*', 'a*b', 'a\\*b', 'a\\\\*b', 'a\\\\\\*b', 'git *', '', ' ', 'a:', ':', `${GRIN}:*`,
]) {
  rule(r)
}

// Hand-written wildcard matches.
const hand = [
  ['git *', 'git', false], ['git *', 'git status', false], ['git *', 'gitx', false],
  ['echo \\* *', 'echo * literal', false], ['echo \\* *', 'echo anything literal', false],
  ['* run *', 'npm run', false], ['* run *', 'npm run x', false],
  ['a.b*', 'aXb', false], ['a.b*', 'a.bc', false], ['a+b?', 'a+b?', false], ['(x)|[y]', '(x)|[y]', false],
  ["say 'hi' \"*\"", "say 'hi' \"there\"", false], ['^$*', '^$x', false], ['{a}*', '{a}b', false],
  ['echo *', 'echo a\nb', false], ['echo *', `echo a${LS}b`, false],
  ['a\\', 'a\\', false], ['a\\b', 'a\\b', false], ['a\\\\b', 'a\\b', false], ['a\\\\*', 'a\\x', false],
  ['\\*', '*', false], ['\\*', 'x', false], ['**', '', false], ['* *', 'a b', false], ['* *', 'a', false],
  [`a${NUL}ESCAPED_STAR${NUL}b`, 'a*b', false], [`a${NUL}ESCAPED_STAR${NUL}b`, `a${NUL}ESCAPED_STAR${NUL}b`, false],
  [`a${NUL}ESCAPED_BACKSLASH${NUL}b`, 'a\\b', false],
  ['Get-Content ./work/*', `Get-Content ./wor${KELVIN}/x`, true], ['Get-Content ./work/*', 'GET-CONTENT ./WORK/x', true],
  ['Get-Content ./secrets/*', `Get-Content ./${LONG_S}ecrets/x`, true], ['remove-item *', `REMOVE-${DOTLESS_I}TEM x`, true],
  ['remove-item *', `REMOVE-${DOTTED_I}TEM x`, true], ['strasse *', 'STRASSE x', true], [`stra${c(0xdf)}e *`, 'STRASSE x', true],
  [`${c(0x3c3)} *`, `${c(0x3a3)} x`, true], [`${c(0x3c2)} *`, `${c(0x3a3)} x`, true], [`${c(0xb5)} *`, `${c(0x39c)} x`, true],
  ['git *', 'GIT status', false], ['git *', 'GIT status', true],
  // Backslash runs before `*` and at the end.
  [String.raw`a\\\*`, String.raw`a\*`, false], [String.raw`a\\\*`, String.raw`a\x`, false],
  [String.raw`a\\\*b *`, String.raw`a\*b`, false], [String.raw`\\\\*`, String.raw`\\x`, false],
  ['x \\ *', 'x \\', false], [String.raw`echo \\\\\* *`, String.raw`echo \\*`, false],
  // A placeholder's text overlapping a real placeholder.
  [`a${NUL}ESCAPED_STAR\\*b`, `a*ESCAPED_STAR${NUL}b`, false],
  // Case pairs: astral (no fold on code units), titlecase, signs, iota subscript.
  [`${c(0x10428)} *`, `${c(0x10400)} x`, true], [`${c(0x1c6)} *`, `${c(0x1c5)} x`, true],
  [`${c(0x3c9)} *`, `${c(0x2126)} x`, true], [`${c(0x1f80)} *`, `${c(0x1f88)} x`, true],
]
for (const ws of [NEL, BOM, NBSP, LS, PS, IDEOGRAPHIC_SPACE, '\t', '\n', '\r', '\v', '\f', c(0x1680), c(0x180e), c(0x200b)]) {
  hand.push([`${ws}git *`, 'git status', false], [`git *${ws}`, 'git status', false], [`git *${ws}`, `git status${ws}`, false])
}
for (const [pattern, command, caseInsensitive] of hand) {
  wildcard(pattern, command, caseInsensitive)
}

// mulberry32 stream.
function mulberry32(value) {
  let a = value >>> 0
  return () => {
    a = (a + 0x6d2b79f5) >>> 0
    let t = a
    t = Math.imul(t ^ (t >>> 15), t | 1)
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61)
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
}
const random = mulberry32(seed)
const pick = list => list[Math.floor(random() * list.length)]
const PATTERN_ALPHABET = [
  'a', 'b', 'k', 's', 'i', 'K', 'S', 'I', 'g', 't', ' ', ' ', '*', '*', '*', '\\', '\\', '.', '+', '?', '^', '$',
  '{', '}', '(', ')', '|', '[', ']', "'", '"', ':', '-', '/',
  KELVIN, LONG_S, DOTLESS_I, DOTTED_I, c(0xe9), c(0xc9), c(0x3c3), c(0x3c2), c(0x3a3), c(0xdf), c(0x1e9e), c(0xb5),
  '\t', '\n', '\r', NEL, BOM, NBSP, LS, PS, IDEOGRAPHIC_SPACE, NUL, GRIN,
  c(0x10428), c(0x10400), c(0x1c4), c(0x1c5), c(0x1c6), c(0x2126), c(0x3c9), c(0x1f80), c(0x1f88),
]
const FILL = ['', 'x', 'k', 'K', 's', 'S', ' ', ' a', 'a b', '*', '\\', '\n', KELVIN, LONG_S, DOTLESS_I, GRIN, '()']
const LOOKALIKE = new Map([
  ['k', [KELVIN, 'K']], ['K', [KELVIN, 'k']], ['s', [LONG_S, 'S']], ['S', [LONG_S, 's']], ['i', [DOTLESS_I, DOTTED_I, 'I']],
  ['I', [DOTLESS_I, DOTTED_I, 'i']], [c(0xe9), [c(0xc9)]], [c(0x3c3), [c(0x3a3), c(0x3c2)]], [c(0xdf), [c(0x1e9e), 'SS']],
  [c(0x10428), [c(0x10400)]], [c(0x1c6), [c(0x1c5), c(0x1c4)]], [c(0x3c9), [c(0x2126), c(0x3a9)]], [c(0x1f80), [c(0x1f88)]],
])
const randomPattern = () => {
  const length = 1 + Math.floor(random() * 10)
  let pattern = ''
  for (let i = 0; i < length; i++) {
    // A run of backslashes before `*`, `\`, a letter or nothing.
    if (random() < 0.08) pattern += '\\'.repeat(1 + Math.floor(random() * 4)) + pick(['*', '\\', 'a', ''])
    else pattern += pick(PATTERN_ALPHABET)
  }
  // The optional trailing ` *`.
  if (random() < 0.15) pattern += ' *'
  if (random() < 0.15) pattern = pick([NEL, BOM, NBSP, ' ', '\t', IDEOGRAPHIC_SPACE]) + pattern
  if (random() < 0.15) pattern += pick([NEL, BOM, NBSP, ' ', '\t', IDEOGRAPHIC_SPACE])
  if (random() < 0.1) pattern += ':*'
  return pattern
}
// A command built from the pattern, so that matches are frequent: stars filled,
// escapes taken literally, letters sometimes swapped for a look-alike. It walks
// code points, so no surrogate pair is split: a Rust `&str` command holds none.
const commandFor = pattern => {
  const points = Array.from(pattern)
  let command = ''
  for (let i = 0; i < points.length; i++) {
    const ch = points[i]
    if (ch === '\\' && (points[i + 1] === '*' || points[i + 1] === '\\') && random() < 0.8) {
      command += points[i + 1]
      i++
    } else if (ch === '*') {
      command += pick(FILL)
    } else if (LOOKALIKE.has(ch) && random() < 0.3) {
      command += pick(LOOKALIKE.get(ch))
    } else if (random() < 0.05) {
      command += pick(PATTERN_ALPHABET)
    } else {
      command += ch
    }
  }
  return random() < 0.5 ? command.trim() : command
}
for (let n = 0; n < count; n++) {
  const pattern = randomPattern()
  if (n % 4 === 0) rule(pattern)
  wildcard(pattern, commandFor(pattern), random() < 0.5)
}

writeFileSync(out, lines.join('\n') + '\n')
console.log(`${lines.length} lines`)
