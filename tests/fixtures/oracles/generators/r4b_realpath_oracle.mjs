// R4b expected values for Node's JavaScript `fs.realpathSync` (lib/fs.js, not
// `realpathSync.native`). CC reaches it through
// `getFsImplementation().realpathSync` (utils/fsOperations.ts:523-525, which
// adds NFC) and directly in bootstrap/state.ts:271 and utils/git.ts:165-168.
// The walk `lstat`s each component and replaces only symlinks, so the
// spelling of every other component is kept as given.
//
// Usage:
//   node r4b_realpath_oracle.mjs <out.json>
//   bun  r4b_realpath_oracle.mjs <out.json>
// The committed fixture `../realpath-sync-node-24/cases.json` is written under
// Node 24 on macOS (APFS, case-insensitive). Bun does not run Node's JS walk:
// it returns the on-disk spelling for the case-variant inputs, resolves `..`
// in a link target physically (`absup`), and reports every error as `lstat`
// of the full input; Node is the reference. Output shape:
//   {"tree":[{"path","kind":"dir"|"file"|"symlink"|"mode","target"?,"mode"?}],
//    "cases":[{"input","absolute"?,"caseInsensitiveOnly"?,"skipAsRoot"?,
//              "result"?|"error":{"code","syscall","path"}}]}
// Paths are relative to a fresh realpath'd temp root, written as <ROOT>; an
// input is `${root}/${input}` unless `absolute`. `mode` entries are applied
// after the whole tree exists. `skipAsRoot` cases need permission checks that
// root bypasses. Node's FIFO/socket early exit is not part of this fixture:
// Rust deviates there on purpose (see `realpath_sync`).
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'

const tree = [
  { path: 'Real', kind: 'dir' },
  { path: 'Real/Inside', kind: 'dir' },
  { path: 'Real/file.txt', kind: 'file' },
  { path: 'link', kind: 'symlink', target: 'Real' },
  { path: 'abs', kind: 'symlink', target: '<ROOT>/Real/Inside' },
  { path: 'chain', kind: 'symlink', target: 'link/Inside' },
  { path: 'Real/up', kind: 'symlink', target: '..' },
  { path: 'Real/Inside/rel', kind: 'symlink', target: '../file.txt' },
  { path: 'dangling', kind: 'symlink', target: 'missing' },
  { path: 'loopA', kind: 'symlink', target: 'loopB' },
  { path: 'loopB', kind: 'symlink', target: 'loopA' },
  { path: 'Real/self', kind: 'symlink', target: '.' },
  { path: 'absup', kind: 'symlink', target: 'abs/../file.txt' },
  { path: 'fslash', kind: 'symlink', target: 'Real/file.txt/' },
  { path: 'dirslash', kind: 'symlink', target: 'Real/' },
  { path: 'absslash', kind: 'symlink', target: '<ROOT>/Real/' },
  { path: 'missup', kind: 'symlink', target: 'missing/../Real' },
  { path: 'locked', kind: 'dir' },
  { path: 'locked/in', kind: 'file' },
  { path: 'lockedlink', kind: 'symlink', target: 'locked/in' },
  { path: 'locked', kind: 'mode', mode: 0o000 },
]

const cases = [
  { input: 'Real' },
  { input: 'Real/Inside' },
  { input: 'Real/./Inside/' },
  { input: 'link' },
  { input: 'link/Inside' },
  { input: 'link/file.txt' },
  { input: 'link/..' },
  { input: 'abs' },
  { input: 'abs/..' },
  { input: 'chain' },
  { input: 'Real/up/link' },
  { input: 'Real/Inside/rel' },
  { input: 'real/inside', caseInsensitiveOnly: true },
  { input: 'LINK/inside', caseInsensitiveOnly: true },
  { input: 'Real/INSIDE/rel', caseInsensitiveOnly: true },
  { input: 'dangling' },
  { input: 'loopA' },
  { input: 'missing/x' },
  { input: 'Real/missing' },
  { input: 'Real/file.txt/x' },
  { input: 'Real/self/self/file.txt' },
  { input: 'absup' },
  { input: 'fslash' },
  { input: 'dirslash' },
  { input: 'absslash' },
  { input: 'missup' },
  { input: 'link/../link/./Inside//' },
  { input: 'locked/in', skipAsRoot: true },
  { input: 'lockedlink', skipAsRoot: true },
  { input: 'a'.repeat(256) },
  { input: '/', absolute: true },
  { input: '//', absolute: true },
]

const out = process.argv[2]
if (!out) throw new Error('usage: r4b_realpath_oracle.mjs <out.json>')

const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'r4b-realpath-')))
const placeholder = value => value.split(root).join('<ROOT>')
try {
  for (const entry of tree) {
    const full = path.join(root, entry.path)
    if (entry.kind === 'dir') fs.mkdirSync(full)
    else if (entry.kind === 'file') fs.writeFileSync(full, 'x')
    else if (entry.kind === 'symlink') fs.symlinkSync(entry.target.replace('<ROOT>', root), full)
  }
  for (const entry of tree) {
    if (entry.kind === 'mode') fs.chmodSync(path.join(root, entry.path), entry.mode)
  }
  const results = cases.map(testCase => {
    const input = testCase.absolute ? testCase.input : `${root}/${testCase.input}`
    try {
      return { ...testCase, result: placeholder(fs.realpathSync(input)) }
    } catch (error) {
      return {
        ...testCase,
        error: { code: error.code, syscall: error.syscall, path: placeholder(error.path) },
      }
    }
  })
  fs.writeFileSync(out, JSON.stringify({ tree, cases: results }, null, 2) + '\n')
} finally {
  for (const entry of tree) {
    if (entry.kind === 'mode') fs.chmodSync(path.join(root, entry.path), 0o755)
  }
  fs.rmSync(root, { recursive: true, force: true })
}
