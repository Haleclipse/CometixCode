// Records pwsh's raw parse output for PowerShell commands, the way CC 2.1.88
// utils/powershell/parser.ts parsePowerShellCommandImpl spawns it (:1162-1200):
// `pwsh -NoProfile -NonInteractive -NoLogo -EncodedCommand <UTF-16LE base64 of
// "$EncodedCommand = '<UTF-8 base64 of the command>'\n" + PARSE_SCRIPT_BODY>`.
// PARSE_SCRIPT_BODY is read from CC's parser.ts (the template literal,
// evaluated); the Rust constant is the same text.
//
// Usage: node ps_raw_record.mjs <in.jsonl> <out-dir> [jobs] [pwsh]
// Input line: a JSON string. Output: <out-dir>/raw-NNNN.jsonl, one per chunk of
// CHUNK input lines; a chunk file is written whole once all its commands are
// done, so an interrupted run resumes at the first missing chunk. Output line:
// {"s", "stdout", "stderr", "exitCode", "timedOut"}, or {"s", "skip": true} for
// a command over CC's 4,500-byte Unix limit (CC returns before spawning).
// The spawn timeout is 60 s, and a timeout or a non-zero exit is retried up to
// ATTEMPTS times: the parse script catches its own errors and always exits 0,
// so a non-zero exit is pwsh failing to start (seen under load: "Call to
// 'procargs' failed with errno 5"). A command that fails every time is
// recorded as it last failed and reported.
// Each worker has its own XDG_CACHE_HOME under <out-dir>/xdg: pwsh writes its
// multicore-JIT profile (StartupProfileData-NonInteractive) there, and ten
// processes writing the shared ~/.cache/powershell copy corrupted it, after
// which every pwsh start died with "Stack overflow.". The cache does not
// affect the parse output.
import { spawn } from 'node:child_process'
import { existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs'
import { rebuildRoot } from './patches.mjs'

const CHUNK = 500
const TIMEOUT_MS = 60_000
const ATTEMPTS = 5
const UNIX_MAX_COMMAND_LENGTH = 4_500

const parserSource = readFileSync(rebuildRoot() + '/src/utils/powershell/parser.ts', 'utf8')
const marker = 'export const PARSE_SCRIPT_BODY = '
const start = parserSource.indexOf(marker) + marker.length
let end = start + 1
for (; ; end++) {
  if (parserSource[end] === '\\') {
    end++
    continue
  }
  if (parserSource[end] === '`') break
}
const PARSE_SCRIPT_BODY = (0, eval)(parserSource.slice(start, end + 1))

const [, , inPath, outDir, jobsArg, pwshArg] = process.argv
const jobs = Number(jobsArg || 8)
const pwsh = pwshArg || 'pwsh'
mkdirSync(outDir, { recursive: true })
const commands = readFileSync(inPath, 'utf8')
  .split('\n')
  .filter(l => l.length > 0)
  .map(l => JSON.parse(l))

function run(command, worker) {
  const encoded = Buffer.from(command, 'utf8').toString('base64')
  const script = `$EncodedCommand = '${encoded}'\n${PARSE_SCRIPT_BODY}`
  const args = ['-NoProfile', '-NonInteractive', '-NoLogo', '-EncodedCommand', Buffer.from(script, 'utf16le').toString('base64')]
  const cacheHome = `${outDir}/xdg/${worker}`
  mkdirSync(cacheHome, { recursive: true })
  return new Promise(resolve => {
    const child = spawn(pwsh, args, {
      stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...process.env, XDG_CACHE_HOME: cacheHome },
    })
    const out = []
    const err = []
    let timedOut = false
    const timer = setTimeout(() => {
      timedOut = true
      child.kill('SIGKILL')
    }, TIMEOUT_MS)
    child.stdout.on('data', d => out.push(d))
    child.stderr.on('data', d => err.push(d))
    child.on('close', code => {
      clearTimeout(timer)
      resolve({
        stdout: Buffer.concat(out).toString('utf8'),
        stderr: Buffer.concat(err).toString('utf8'),
        exitCode: code,
        timedOut,
      })
    })
  })
}

async function record(command, worker) {
  if (Buffer.byteLength(command, 'utf8') > UNIX_MAX_COMMAND_LENGTH) return { s: command, skip: true }
  let result
  for (let attempt = 0; attempt < ATTEMPTS; attempt++) {
    result = await run(command, worker)
    if (!result.timedOut && result.exitCode === 0) break
  }
  if (result.timedOut || result.exitCode !== 0) {
    console.error('failed:', JSON.stringify(command), result.exitCode, result.stderr.slice(0, 200))
  }
  return { s: command, ...result }
}

const chunks = Math.ceil(commands.length / CHUNK)
for (let c = 0; c < chunks; c++) {
  const file = `${outDir}/raw-${String(c).padStart(4, '0')}.jsonl`
  if (existsSync(file)) continue
  const slice = commands.slice(c * CHUNK, (c + 1) * CHUNK)
  const results = new Array(slice.length)
  let next = 0
  await Promise.all(
    Array.from({ length: jobs }, async (_, worker) => {
      while (next < slice.length) {
        const i = next++
        results[i] = await record(slice[i], worker)
      }
    }),
  )
  writeFileSync(file + '.part', results.map(r => JSON.stringify(r)).join('\n') + '\n')
  renameSync(file + '.part', file)
  console.log(`chunk ${c + 1}/${chunks}`)
}
