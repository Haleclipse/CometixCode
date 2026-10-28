// J3b expected values for `sed_edit_parser::apply_sed_substitution`: CC
// 2.1.88 `tools/BashTool/sedEditParser.ts` `applySedSubstitution` and its
// placeholders (`:9-21`, `:244-322`), copied verbatim below, run on
// hand-written cases and on mulberry32 streams of sed infos and file contents
// dense in regex syntax, `&`, `\`, `$` patterns, line terminators, case-fold
// look-alikes and characters above U+FFFF. Usage:
//   node j3b_sed_oracle.mjs <out.jsonl> [count] [seed]
//   bun  j3b_sed_oracle.mjs <out.jsonl> [count] [seed]
// Defaults: count 12000, seed 0x5ed3b (the committed fixture
// `../sed-substitution-2.1.88/cases.jsonl`). Node 24 and Bun must write the
// same file; Node 22 differs on four hand-written cases, repeated group names
// and modifier groups, ES2025 features it rejects. A non-`u` regex can match one code unit of a
// surrogate pair; such a result is recorded after `toWellFormed()` (each lone
// surrogate becomes U+FFFD), as a Rust `String` holds it. Each line is
// {"pattern", "replacement", "flags", "extendedRegex", "content", "out"}.
import { randomBytes } from 'node:crypto'
import { writeFileSync } from 'node:fs'

// --- CC sedEditParser.ts:9-21 ---
// BRE→ERE conversion placeholders (null-byte sentinels, never appear in user input)
const BACKSLASH_PLACEHOLDER = '\x00BACKSLASH\x00'
const PLUS_PLACEHOLDER = '\x00PLUS\x00'
const QUESTION_PLACEHOLDER = '\x00QUESTION\x00'
const PIPE_PLACEHOLDER = '\x00PIPE\x00'
const LPAREN_PLACEHOLDER = '\x00LPAREN\x00'
const RPAREN_PLACEHOLDER = '\x00RPAREN\x00'
const BACKSLASH_PLACEHOLDER_RE = new RegExp(BACKSLASH_PLACEHOLDER, 'g')
const PLUS_PLACEHOLDER_RE = new RegExp(PLUS_PLACEHOLDER, 'g')
const QUESTION_PLACEHOLDER_RE = new RegExp(QUESTION_PLACEHOLDER, 'g')
const PIPE_PLACEHOLDER_RE = new RegExp(PIPE_PLACEHOLDER, 'g')
const LPAREN_PLACEHOLDER_RE = new RegExp(LPAREN_PLACEHOLDER, 'g')
const RPAREN_PLACEHOLDER_RE = new RegExp(RPAREN_PLACEHOLDER, 'g')

// --- CC sedEditParser.ts:244-322 ---
function applySedSubstitution(content, sedInfo) {
  // Convert sed pattern to JavaScript regex
  let regexFlags = ''

  // Handle global flag
  if (sedInfo.flags.includes('g')) {
    regexFlags += 'g'
  }

  // Handle case-insensitive flag (i or I in sed)
  if (sedInfo.flags.includes('i') || sedInfo.flags.includes('I')) {
    regexFlags += 'i'
  }

  // Handle multiline flag (m or M in sed)
  if (sedInfo.flags.includes('m') || sedInfo.flags.includes('M')) {
    regexFlags += 'm'
  }

  // Convert sed pattern to JavaScript regex pattern
  let jsPattern = sedInfo.pattern
    // Unescape \/ to /
    .replace(/\\\//g, '/')

  // In BRE mode (no -E flag), metacharacters have opposite escaping:
  // BRE: \+ means "one or more", + is literal
  // ERE/JS: + means "one or more", \+ is literal
  // We need to convert BRE escaping to ERE for JavaScript regex
  if (!sedInfo.extendedRegex) {
    jsPattern = jsPattern
      // Step 1: Protect literal backslashes (\\) first - in both BRE and ERE, \\ is literal backslash
      .replace(/\\\\/g, BACKSLASH_PLACEHOLDER)
      // Step 2: Replace escaped metacharacters with placeholders (these should become unescaped in JS)
      .replace(/\\\+/g, PLUS_PLACEHOLDER)
      .replace(/\\\?/g, QUESTION_PLACEHOLDER)
      .replace(/\\\|/g, PIPE_PLACEHOLDER)
      .replace(/\\\(/g, LPAREN_PLACEHOLDER)
      .replace(/\\\)/g, RPAREN_PLACEHOLDER)
      // Step 3: Escape unescaped metacharacters (these are literal in BRE)
      .replace(/\+/g, '\\+')
      .replace(/\?/g, '\\?')
      .replace(/\|/g, '\\|')
      .replace(/\(/g, '\\(')
      .replace(/\)/g, '\\)')
      // Step 4: Replace placeholders with their JS equivalents
      .replace(BACKSLASH_PLACEHOLDER_RE, '\\\\')
      .replace(PLUS_PLACEHOLDER_RE, '+')
      .replace(QUESTION_PLACEHOLDER_RE, '?')
      .replace(PIPE_PLACEHOLDER_RE, '|')
      .replace(LPAREN_PLACEHOLDER_RE, '(')
      .replace(RPAREN_PLACEHOLDER_RE, ')')
  }

  // Unescape sed-specific escapes in replacement
  // Convert \n to newline, & to $& (match), etc.
  // Use a unique placeholder with random salt to prevent injection attacks
  const salt = randomBytes(8).toString('hex')
  const ESCAPED_AMP_PLACEHOLDER = `___ESCAPED_AMPERSAND_${salt}___`
  const jsReplacement = sedInfo.replacement
    // Unescape \/ to /
    .replace(/\\\//g, '/')
    // First escape \& to a placeholder
    .replace(/\\&/g, ESCAPED_AMP_PLACEHOLDER)
    // Convert & to $& (full match) - use $$& to get literal $& in output
    .replace(/&/g, '$$&')
    // Convert placeholder back to literal &
    .replace(new RegExp(ESCAPED_AMP_PLACEHOLDER, 'g'), '&')

  try {
    const regex = new RegExp(jsPattern, regexFlags)
    return content.replace(regex, jsReplacement)
  } catch {
    // If regex is invalid, return original content
    return content
  }
}
// --- end of CC ---

const out = process.argv[2]
if (!out) throw new Error('usage: j3b_sed_oracle.mjs <out.jsonl> [count] [seed]')
const count = Number(process.argv[3] ?? 12000)
const seed = Number(process.argv[4] ?? 0x5ed3b)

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
const word = (alphabet, max) => {
  let text = ''
  const length = Math.floor(random() * (max + 1))
  for (let i = 0; i < length; i++) text += pick(alphabet)
  return text
}

// Characters outside ASCII are built from code points, so a look-alike (the
// Kelvin sign U+212A against `K`) cannot slip in as ASCII.
const c = String.fromCodePoint
const LS = c(0x2028) // LINE SEPARATOR
const PS = c(0x2029) // PARAGRAPH SEPARATOR
const GRIN = c(0x1f600) // a character above U+FFFF
const E_ACUTE = c(0xe9)
const CAP_E_ACUTE = c(0xc9)
const ARABIC_THREE = c(0x663)
const LONG_S = c(0x17f) // uppercases to ASCII S
const DOTLESS_I = c(0x131) // uppercases to ASCII I
const KELVIN = c(0x212a) // folds to k in Unicode case folding
const ANGSTROM = c(0x212b) // folds to å
const A_RING = c(0xe5)
const OHM = c(0x2126) // folds to ω
const ALPHA_YPOGEGRAMMENI = c(0x1f80) // uppercases to two characters

const PATTERN_ALPHABET = [
  'a', 'b', 'o', 'f', 'x', 'A', 'i', 's', 'k', '1', E_ACUTE, GRIN, ' ', '\n', '\r', LS,
  '.', '*', '+', '?', '|', '(', ')', '[', ']', '{', '}', '^', '$', '\\', '/', '-',
  '\\d', '\\w', '\\W', '\\s', '\\b', '\\B', '\\D', '\\1', '\\2', '\\(', '\\)', '\\+', '\\?', '\\|',
  '\\.', '\\/', '\\\\', '\\n', '\\t', '\\x41', '\\uD83D\\uDE00', '\\u00e9', '\\u{41}', '\\u{2}',
  '(?:', '(?=', '(?!', '(?<=', '(?<!', '(?<n>', '\\k<n>', '[a-z]', '[^a]', '[\\d]', '[\\W]', '[^\\W]',
  `[${GRIN}]`, '{2}', '{1,3}', '{,2}', '*?', '+?', 'fo', 'foo', '(fo)', '\\(fo\\)',
]
const REPLACEMENT_ALPHABET = [
  'X', 'y', '&', '\\&', '\\/', '/', '$', '$$', '$&', '$1', '$2', '$01', '$10', '$<n>', '$`', "$'",
  '\\1', '\\n', '\\', GRIN, E_ACUTE, ' ', '\\\\&', '&&',
]
const CONTENT_ALPHABET = [
  'foo', 'fo', 'a', 'b', 'o', 'f', 'x', 'A', 'B', 'O', 'i', 'I', '1', '22', ARABIC_THREE, 's', 'S',
  'k', 'K', LONG_S, DOTLESS_I, KELVIN, ANGSTROM, A_RING, OHM, ' ', '\n', '\r', '\r\n', LS, PS,
  GRIN, E_ACUTE, CAP_E_ACUTE, '$', '&', '\\', '/', '(', ')', '.', '-',
]
const FLAG_ALPHABET = ['g', 'i', 'I', 'm', 'M', 'p', 'w', '1']

const HANDWRITTEN = [
  // J3 review B: the replacement as a JS template.
  ['foo', '$$5', '', false, 'foo'],
  ['foo', 'x$&y', '', false, 'foo'],
  ['(fo)o', '$1x', '', true, 'foo'],
  ['foo', '\\\\&', '', false, 'foo'],
  ['foo', '[&] \\&', '', false, 'foo'],
  // The Rust regex crate has no backreferences or look-around.
  ['\\(a\\)\\1', 'X', 'g', false, 'aa ab'],
  ['foo(?=1)', 'X', '', true, 'foo1 foo'],
  ['(?<=a)b', 'X', 'g', true, 'ab cb'],
  ['(?<n>o)\\k<n>', '[$<n>]', 'g', true, 'foo oo'],
  // A repeated group name (ES2025): `$<n>` is the group that took part.
  ['(?<n>a)|(?<n>b)', '[$<n>]', 'g', true, 'ab'],
  ['(?:(?<n>a)|(?<n>b))\\k<n>', 'X', 'g', true, 'bb aa'],
  // Line terminators, ASCII classes, case folding, capture reset.
  ['a.b', 'X', '', true, `a${LS}b`],
  ['x$', 'X', 'm', true, 'x\ry'],
  ['\\d', 'X', 'g', true, `1${ARABIC_THREE}`],
  ['s', 'X', 'gi', true, `${LONG_S}sS`],
  ['i', 'X', 'gi', true, `${DOTLESS_I}Ii`],
  ['k', 'X', 'gI', true, `${KELVIN}kK`],
  ['[k]', 'X', 'gI', true, `${KELVIN}kK`],
  [`[${A_RING}]`, 'X', 'gi', true, `${ANGSTROM}${A_RING}${c(0xc5)}`],
  [ALPHA_YPOGEGRAMMENI, 'X', 'gi', true, `${ALPHA_YPOGEGRAMMENI}${c(0x1f88)}`],
  ['[\\W]', '_', 'gI', true, 'Kask -'],
  ['(?:(a)|b)+', '[$1]', '', true, 'ab'],
  ['\\bfoo\\b', 'X', 'g', true, `foo ${E_ACUTE}foo foo1`],
  // Changes in regress 0.12.0: `\x` without two hex digits, a backreference
  // inside a modifier group.
  ['\\xfoo', 'X', '', true, 'xfoo xo'],
  ['(a)(?i:\\1)', 'X', 'g', true, 'aA aa'],
  ['(a)(?-i:\\1)', 'X', 'gi', true, 'aA aa'],
  // Characters above U+FFFF, written and escaped; `\u{…}` without `u`; a
  // group name above U+FFFF.
  [GRIN, 'X', 'g', true, `a${GRIN}b${GRIN}`],
  ['\\uD83D\\uDE00', 'X', 'g', true, `a${GRIN}b`],
  [`[${GRIN}]`, 'X', 'g', true, `a${GRIN}b`],
  ['\\u{2}', 'X', '', true, 'uu'],
  ['\\u{41}', 'X', '', true, 'A'],
  ['.', '[$&]', '', true, GRIN],
  [`(?<${c(0x1d44e)}>x)`, `[$<${c(0x1d44e)}>]`, '', true, 'x'],
  // BRE and ERE metacharacters.
  ['fo\\+', 'BAR', '', false, 'foooo foo'],
  ['fo+', 'BAR', '', false, 'fo+ foo'],
  ['a\\|b', 'X', 'g', false, 'a|b ab'],
  ['a|b', 'X', 'g', false, 'a|b ab'],
  ['\\(a\\)\\(b\\)', '$2$1', 'g', false, 'ab'],
  ['(a)', 'X', 'g', false, '(a) a'],
  ['a\\{2\\}', 'X', 'g', false, 'aa a{2}'],
  // Invalid patterns leave the content as it is.
  ['(', 'X', '', true, '(('],
  ['a{2', 'X', '', true, 'a{2 aa'],
  ['[', 'X', '', true, '[x'],
  ['\\', 'X', '', true, '\\x'],
  ['*a', 'X', '', true, '*a'],
  ['\\b*', 'X', '', true, 'ab'],
  // Empty matches, anchors, global.
  ['', '-', 'g', true, 'abc'],
  ['x*', '-', 'g', true, 'axxb'],
  ['^', '>', 'gm', true, 'a\nb\r\nc'],
  ['$', '<', 'gm', true, `a\nb${LS}c`],
]

const lines = []
let lossy = 0
const record = (pattern, replacement, flags, extendedRegex, content) => {
  const result = applySedSubstitution(content, { filePath: 'f', pattern, replacement, flags, extendedRegex })
  if (!result.isWellFormed()) lossy++
  lines.push(
    JSON.stringify({ pattern, replacement, flags, extendedRegex, content, out: result.toWellFormed() }),
  )
}
for (const [pattern, replacement, flags, extendedRegex, content] of HANDWRITTEN) {
  record(pattern, replacement, flags, extendedRegex, content)
}
for (let i = 0; i < count; i++) {
  record(
    word(PATTERN_ALPHABET, 6),
    word(REPLACEMENT_ALPHABET, 5),
    word(FLAG_ALPHABET, 3),
    random() < 0.5,
    word(CONTENT_ALPHABET, 14),
  )
}
writeFileSync(out, lines.join('\n') + '\n')
console.log(`${lines.length} cases (${HANDWRITTEN.length} hand-written), ${lossy} with a lone surrogate made U+FFFD`)
