// Rebuilds the T10a-3 permission corpus (42,530 commands) from its three
// seeded generators: the shell-quote parse corpus (mulberry32 seed 0x7104a3,
// 10,000 random strings after the 294 hand-written inputs), the commands.ts
// structured corpus (0xc0de5, 30,000 commands) and the sed corpus (0x5ed,
// 10,000 commands), in that order of insertion, without duplicates.
// See README.md.
// Usage: node t10a3_permission_corpus.js <out.jsonl>
// Output: one {"s": command} object per line.
const fs = require('fs');
const outPath = process.argv[2];
if (!outPath) {
  console.error('usage: node t10a3_permission_corpus.js <out.jsonl>');
  process.exit(2);
}
function mulberry32(a) {
  return function () {
    a |= 0; a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
// U+00A0, U+FEFF, U+2028 and U+00E9, kept out of the source text.
const NBSP = String.fromCharCode(0xa0);
const BOM = String.fromCharCode(0xfeff);
const LS = String.fromCharCode(0x2028);
const E_ACUTE = String.fromCharCode(0xe9);
const prand = mulberry32(0x7104a3);
const ppick = (xs) => xs[Math.floor(prand() * xs.length)];
const REQUIRED = ['$', '{', '}', '"', "'", '\\', ' ', '\t', '\n', '\r', '\v', '\f',
  NBSP, '\u0085', BOM, LS,
  '#', ';', '|', '&', '(', ')', '<', '>', '*', '?', 'a', '1', '_', '-', '\u{1F600}'];
const EXTRA = [':', '=', '/', '.', '!', '@', '[', ']', '^', '`', ',', 'C', 'x', 'b', '%', '~', '+'];
const FRAGMENTS = ['$?', '${', '\\\\', 'toString', '<<<', '\\$', '\\"', "\\'", '$$', '${a}', '"a"', "'a'", 'echo ', ' && ', '\\\n', 'C:'];
const UNITS = [...REQUIRED, ...REQUIRED, ...EXTRA, ...FRAGMENTS];
function randomString(maxUnits) {
  const n = Math.floor(prand() * (maxUnits + 1));
  let s = '';
  for (let i = 0; i < n; i++) s += ppick(UNITS);
  return s;
}
const hand = require('./handwritten.js').parse;
const parseRandom = [];
for (let i = 0; i < 10000; i++) parseRandom.push(randomString(prand() < 0.8 ? 12 : 30));

const crand = mulberry32(0xc0de5);
const cpick = (xs) => xs[Math.floor(crand() * xs.length)];
const COMMANDS = ['echo', 'ls', 'git', 'rm', 'cat', 'sed', 'cd', 'grep', 'xargs', 'FOO=1', "'rm'", 'r\\m', 'timeout', 'npm', 'find'];
const ARGS = ['a', '-n', '--help', '"a b"', "'a b'", '$HOME', '${HOME}', '$?', '$$', '*.txt', 'a\\ b', '\\;', '#c', '"#"',
  '~/x', '.claude/settings.json', '/dev/null', '"$(date)"', '$(date)', '`date`', '{a,b}', '\\\\', '"a\\"b"', "'a\\'b'",
  'x\\\ny', '\\(', '\\)', '(', ')', 'a\tb', E_ACUTE, '\u{1F600}', '"', "'", '\\', '$', '${', '&1', '2', '1', '0', '-', '"x" y',
  'a' + NBSP + 'b', 'a\u0085b', 'a' + BOM + 'b', '!x', '=x', '[a]', '%x', 'a,b', 'a..b'];
const REDIRS = ['>', '>>', '2>&1', '> /dev/null', '>&2', '2>', '&>', '>|', '<', '<<<', '< <(x)', '1>', '2> &1', '> &1', '>&', '<&', '<(', '>('];
const OPS = [' && ', ' || ', '; ', ' | ', '\n', ' & ', ';;', ' |& ', ' '];
const HEREDOCS = ["<<EOF\nx\nEOF", "<<'EOF'\n${}\nEOF", '<<-EOF\n\tx\n\tEOF', "<<EOF > out\nx\nEOF"];
function structured() {
  const segments = 1 + Math.floor(crand() * 3);
  let s = '';
  for (let i = 0; i < segments; i++) {
    if (i > 0) s += cpick(OPS);
    s += cpick(COMMANDS);
    const n = Math.floor(crand() * 4);
    for (let j = 0; j < n; j++) {
      const r = crand();
      if (r < 0.15) s += ' ' + cpick(REDIRS) + (crand() < 0.7 ? ' ' : '') + cpick(ARGS);
      else if (r < 0.18) s += ' ' + cpick(HEREDOCS);
      else s += (crand() < 0.9 ? ' ' : '') + cpick(ARGS);
    }
  }
  return s;
}
const structuredInputs = [];
for (let i = 0; i < 30000; i++) structuredInputs.push(structured());

const srand = mulberry32(0x5ed);
const spick = (xs) => xs[Math.floor(srand() * xs.length)];
const FLAGS = ['-n', '-E', '-r', '-z', '-i', '-i.bak', "-i ''", '-i .bak', '--in-place', '-e', '--expression', '--expression=p', '-e=p',
  '-ne', '-nE', '-in', '--quiet', '--silent', '--posix', '-s', '-u', '--regexp-extended', '--zero-terminated', '--', '-w', '-ew', '-ni'];
const EXPRS = ["'1p'", "'s/a/b/'", "'s/a/b/g'", 'p', '1,5p', "'1p;2p'", "'s/a/b/w x'", "'e'", "'w out'", '"s/a/b/"', "'s/a/b/;e'",
  "'y/a/b/'", "'d'", "'$p'", "'1~2p'", 's/a/b/I', "'s|a|b|'", "'s/a\\/b/c/'", 's/x/y/', "'s/a/b/gp'", "'s/(a)/\\1/'", '"1p"', 's/$x/y/',
  "'s/a/b/' ", "'1p' ", 's/a/b/;s/c/d/'];
const FILES = ['file', 'a.txt', '*.log', '"a b"', "'x'", '$FILE', '${FILE}', '~/x', '-', 'f?', 'f[1]', '.claude/settings.json', '"*.txt"', 'a\\ b', E_ACUTE];
const OTHER = ['>', '|', '&&', ';', '#c', '# c', '2>&1', '$(x)', '`x`', '"', "'", '\\', '\u0085', NBSP, '\t', '$?', '${', '>out', '<in', '&'];
const PREFIX = ['sed ', 'sed ', 'sed ', ' sed ', '\tsed ', 'sed\t', 'sed  ', '\u0085sed ', 'sed\u0085', 'sed' + NBSP, BOM + 'sed ', 'sed\n', 'sedx ', 'sed'];
function sedOne() {
  let s = spick(PREFIX);
  const n = Math.floor(srand() * 6);
  const parts = [];
  for (let i = 0; i < n; i++) {
    const r = srand();
    parts.push(r < 0.35 ? spick(FLAGS) : r < 0.65 ? spick(EXPRS) : r < 0.9 ? spick(FILES) : spick(OTHER));
  }
  return s + parts.join(srand() < 0.9 ? ' ' : '');
}
const sedInputs = [];
for (let i = 0; i < 10000; i++) sedInputs.push(sedOne());

const seen = new Set();
const out = [];
const add = (s) => { if (!seen.has(s)) { seen.add(s); out.push(s); } };
for (const s of hand) add(s);
for (const s of structuredInputs) add(s);
for (const s of sedInputs) add(s);
for (const s of parseRandom) add(s);
fs.writeFileSync(outPath, out.map((s) => JSON.stringify({ s }) + '\n').join(''));
console.log(JSON.stringify({ count: out.length }));
