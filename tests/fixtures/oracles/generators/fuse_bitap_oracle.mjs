// Expected values for `utils/fuse.rs`: fuse.js 7.0.0, the copy CC resolves
// (`../SrcRef/node_modules/fuse.js/dist/fuse.mjs`), driven the way CC's three
// call sites drive it — a string query, `includeScore`, no `includeMatches`
// and no `minMatchCharLength` (commandSuggestions.ts:53-76,
// unifiedSuggestions.ts:174-184, LogSelector.tsx:301-306).
//
// Two kinds of line:
//   {"k":"bitap","p":…,"t":…,"o":N,"s":score|null}
//     `BitapSearch.searchIn` alone: a one-string list searched with
//     `ignoreFieldNorm: true`, so the result score is the searchIn score
//     itself (`computeScore` raises it to `(weight || 1) * 1` and a keyless
//     match has no weight to turn a 0 into EPSILON). `o` indexes OPTIONS.
//   {"k":"keys","p":…,"d":doc,"s":score|null}
//     The whole object search for one document over KEYS, default field norm:
//     what `BitapSearch::compute_score` reproduces when handed the keys in
//     the order Fuse matches them (key order; an array key's elements last to
//     first, as `FuseIndex._addObject` pops them off a stack).
//
// Usage (from this directory):
//   node fuse_bitap_oracle.mjs > ../fuse-7.0.0/cases.jsonl
//   bun  fuse_bitap_oracle.mjs | diff - ../fuse-7.0.0/cases.jsonl
// Node 24.12 and Bun 1.4.2 print the same "bitap" lines byte for byte (no
// Math.pow on that path). A few "keys" lines differ in the last bits of the
// score: V8 and JavaScriptCore round `Math.pow` differently, and the field
// norm is an exponent. The Rust test compares those within 1e-12.
import Fuse from '../../../../../SrcRef/node_modules/fuse.js/dist/fuse.mjs'

export const OPTIONS = [
  // commandSuggestions.ts:53-58
  { threshold: 0.3, location: 0, distance: 100 },
  // unifiedSuggestions.ts:174-177 (Fuse defaults otherwise)
  { threshold: 0.6 },
  // LogSelector.tsx:301-306 (FUSE_THRESHOLD = 0.3)
  { threshold: 0.3, ignoreLocation: true },
  // Branches no site takes but the port must keep: no distance, a location.
  { threshold: 0.6, distance: 0 },
  { threshold: 0.4, location: 5, distance: 10 },
]

const KEYS = [
  { name: 'name', weight: 3 },
  { name: 'parts', weight: 2 },
  { name: 'title', weight: 1 },
  { name: 'words', weight: 0.5 },
]

// mulberry32: a fixed sequence on every engine.
let seed = 0x1220c0de
function rand() {
  seed = (seed + 0x6d2b79f5) | 0
  let t = Math.imul(seed ^ (seed >>> 15), 1 | seed)
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296
}
const pick = list => list[Math.floor(rand() * list.length)]

const WORDS = [
  'model', 'mode', 'modes', 'memory', 'mobile', 'config', 'compact', 'clear',
  'resume', 'review', 'status', 'statusline', 'permissions', 'plan', 'vim',
  'effort', 'agents', 'add-dir', 'update-config', 'help', 'hooks', 'init',
  'export', 'doctor', 'theme', 'login', 'logout', 'cost', 'context', 'skills',
  'toggle', 'between', 'normal', 'editing', 'session', 'current', 'manage',
  'allow', 'deny', 'tool', 'rules', 'working', 'directory', 'pull', 'request',
  'données', 'straße', 'naïve', '日本語', 'テキスト', '中文输入', 'emoji😀x',
  'a-l-p-h-a', 'alpha', 'alphabet', 'mcp__server__tool', 'plugin:name',
  // Lowercasing that changes the UTF-16 length (İ → i + U+0307) and the
  // Greek final sigma (Σ → ς at a word's end, σ elsewhere).
  'İstanbul', 'ΟΔΟΣ', 'ΣΟΦΟΣ', 'οδός',
]

// Shapes the random draw rarely reaches, searched as they stand: a surrogate
// pair across the 32-unit chunk boundary (units 31–32), length-changing and
// final-sigma lowercasing, and long patterns whose missed chunk keeps a
// rejected hit's score in the average.
const HANDPICKED = [
  ['abcdefghijklmnopqrstuvwxyzabcde😀fg', 'xx abcdefghijklmnopqrstuvwxyzabcde😀fg yy', 0],
  ['abcdefghijklmnopqrstuvwxyzabcde😀fg', 'xx abcdefghijklmnopqrstuvwxyzabcde🙂fg yy', 1],
  ['abcdefghijklmnopqrstuvwxyzabcde😀fg', 'abcdefghijklmnopqrstuvwxyzabcde', 2],
  ['memory between permissions directory session request permissions permissions permissions session between', 'config status config permissions permissions between compact toggle', 1],
  ['session between toggle request config config permissions', 'directory between status directory between permissions request', 1],
  ['İstanbul', 'istanbul', 1],
  ['İstanbul', 'visit İstanbul now', 0],
  ['istanbul', 'İSTANBUL', 2],
  ['ΟΔΟΣ', 'οδοσ', 1],
  ['ΟΔΟΣ', 'ΟΔΟΣ ΚΑΙ', 0],
  ['οδοσ', 'ΟΔΟΣ', 1],
]

function mutate(word) {
  const chars = [...word]
  if (chars.length < 2) return word
  const i = Math.floor(rand() * chars.length)
  switch (Math.floor(rand() * 6)) {
    case 0: chars.splice(i, 1); break // deletion
    case 1: chars.splice(i, 0, pick([...'abcdeilmnorstxz'])); break // insertion
    case 2: chars[i] = pick([...'abcdeilmnorstxz']); break // substitution
    case 3: if (i + 1 < chars.length) [chars[i], chars[i + 1]] = [chars[i + 1], chars[i]]; break
    case 4: return chars.slice(0, 1 + Math.floor(rand() * chars.length)).join('') // prefix
    default: return word.toUpperCase()
  }
  return chars.join('')
}

function sentence(n) {
  const out = []
  for (let i = 0; i < n; i++) out.push(pick(WORDS))
  return out.join(' ')
}

function patternFor(text) {
  const r = rand()
  if (r < 0.25) return mutate(pick(text.split(' ')))
  if (r < 0.4) return pick(WORDS)
  if (r < 0.55) return mutate(mutate(pick(WORDS)))
  // Slices go by code point: a query never holds half a surrogate pair (a
  // Rust string cannot), though Fuse's 32-unit chunks still split pairs.
  const points = [...text]
  if (r < 0.7) {
    // A run of the text itself, sometimes past MAX_BITS (32 units).
    const len = 3 + Math.floor(rand() * 60)
    const at = Math.floor(rand() * Math.max(1, points.length - len))
    return points.slice(at, at + len).join('')
  }
  if (r < 0.8) return mutate(points.slice(0, 33 + Math.floor(rand() * 40)).join(''))
  if (r < 0.9) return sentence(1 + Math.floor(rand() * 8))
  return text
}

const lines = []

function bitapLine(pattern, text, o) {
  const fuse = new Fuse([text], { includeScore: true, ignoreFieldNorm: true, ...OPTIONS[o] })
  const [hit] = fuse.search(pattern)
  return { k: 'bitap', p: pattern, t: text, o, s: hit ? hit.score : null }
}

for (const [pattern, text, o] of HANDPICKED) lines.push(bitapLine(pattern, text, o))

// Long patterns against texts sharing some of their words: some chunks hit,
// some miss, and a missed chunk's score need not be 1.
for (let n = 0; n < 120; n++) {
  lines.push(bitapLine(sentence(6 + Math.floor(rand() * 10)), sentence(5 + Math.floor(rand() * 8)), 1))
}

// An emoji drawn onto the chunk boundary: units 31–32 of the pattern.
for (let n = 0; n < 40; n++) {
  const head = Array.from({ length: 31 }, () => pick([...'abcdefghijklmnopqrstuvwxyz'])).join('')
  const pattern = head + pick(['😀', '🙂', '𝒜']) + pick(WORDS)
  const text = rand() < 0.5 ? `xx ${pattern} yy` : `xx ${head}${pick(['😀', '🙂'])}zz`
  lines.push(bitapLine(rand() < 0.3 ? mutate(pattern) : pattern, text, Math.floor(rand() * OPTIONS.length)))
}

for (let n = 0; n < 1500; n++) {
  const text = rand() < 0.4 ? pick(WORDS) : sentence(1 + Math.floor(rand() * 40))
  const pattern = patternFor(text)
  if (!pattern.trim()) continue
  lines.push(bitapLine(pattern, text, Math.floor(rand() * OPTIONS.length)))
}

// A blank value is not indexed (`isBlank`), whatever key holds it.
const blankOr = value => (rand() < 0.15 ? pick(['', '   ', '  \t']) : value)

for (let n = 0; n < 300; n++) {
  const doc = {
    name: blankOr(pick(WORDS)),
    parts: Array.from({ length: Math.floor(rand() * 4) }, () => blankOr(pick(WORDS))),
    title: blankOr(sentence(1 + Math.floor(rand() * 6))),
    words: sentence(1 + Math.floor(rand() * 12)).split(' ').map(blankOr),
  }
  const pattern = rand() < 0.5 ? mutate(pick(WORDS)) : pick(WORDS)
  const o = Math.floor(rand() * 3)
  const fuse = new Fuse([doc], { includeScore: true, keys: KEYS, ...OPTIONS[o] })
  const [hit] = fuse.search(pattern)
  lines.push({ k: 'keys', p: pattern, d: doc, o, s: hit ? hit.score : null })
}

process.stdout.write(lines.map(line => JSON.stringify(line)).join('\n') + '\n')
