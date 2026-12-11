// Source patches shared by the Node hooks and the Bun preload plugin.
// Always: the parser deadline off (CC's tests call parse(src, Infinity)).
// CC_PATCH=dev adds the Rust deviations so that the Rust port must agree
// everywhere: D1 (heredoc delimiter by code point), D3 (MAX_PARSE_DEPTH = 32
// over the ten counted parser functions), MAX_TREE_DEPTH (parseCommand's and
// buildParsedCommandFromRoot's catch for trees deeper than the bound).
// Also bootstrap/state.ts's missing isReplBridgeActive export (Bun binds a
// missing import to undefined, Node refuses to link), and the generated stub
// utils/protectedNamespace.ts's checkProtectedNamespace, which only feeds
// auto mode's telemetry (envUtils.ts isInProtectedNamespace, USER_TYPE=ant).
// CC_CLASSIFIER=block makes the auto-mode classifier (yoloClassifier.ts
// classifyYoloAction) block every action without a request, as the Rust
// tests' COMETIX_AUTO_CLASSIFIER_FORCE=block does. CC_PWSH_REPLAY=1 replays
// recorded pwsh output in utils/powershell/parser.ts (see PWSH_REPLAY_EXECA).
// CC_EXPORT_ELICITATION_PARSE=1 exports utils/hooks.ts's private
// parseElicitationHookOutput as __ccParseElicitationHookOutput.

import { fileURLToPath } from 'node:url'

/**
 * The CC 2.1.88 source tree: CC_REBUILD_ROOT, or `rebuild` next to the
 * CometixCode checkout (this file is tests/fixtures/oracles/generators/harness/).
 */
export function rebuildRoot() {
  return (
    process.env.CC_REBUILD_ROOT ||
    fileURLToPath(new URL('../../../../../../rebuild', import.meta.url))
  )
}

const D3_FUNCS = [
  'parseStatements',
  'parseCommand',
  'tryParseRedirect',
  'parseWord',
  'parseDollarLike',
  'parseArithTernary',
  'parseArithBinary',
  'parseArithUnary',
  'parseTestUnary',
  'parseTestNegatablePrimary',
]

function replaceExactly(source, from, to, count, what) {
  const parts = source.split(from)
  if (parts.length - 1 !== count) {
    throw new Error(`patch ${what}: expected ${count} matches of ${JSON.stringify(from)}, got ${parts.length - 1}`)
  }
  return parts.join(to)
}

const TREE_DEPTH_FN = `
function __ccTreeDepth(root) {
  let max = 0
  const stack = [[root, 1]]
  while (stack.length) {
    const [n, d] = stack.pop()
    if (d > max) max = d
    for (const c of n.children) stack.push([c, d + 1])
  }
  return max
}
`

// CC_PWSH_REPLAY=1: parser.ts's execa call returns what ps_raw_record.mjs
// recorded for the command instead of spawning pwsh. The command is decoded
// from the -EncodedCommand argument the way pwsh would; the recording is looked
// up in globalThis.__ccPwshReplay (a Map the driver fills). execa's own
// stripFinalNewline (on by default) is applied to stdout and stderr.
const PWSH_REPLAY_EXECA = `import __ccStripFinalNewline from 'strip-final-newline'
async function execa(_file: string, args: string[], _options: unknown): Promise<any> {
  const script = Buffer.from(args[args.length - 1], 'base64').toString('utf16le')
  const m = /^\\$EncodedCommand = '([^']*)'\\n/.exec(script)
  if (!m) throw new Error('pwsh replay: no $EncodedCommand')
  const command = Buffer.from(m[1], 'base64').toString('utf8')
  const r = (globalThis as any).__ccPwshReplay?.get(command)
  if (!r || r.skip) throw new Error('pwsh replay: no recording for ' + JSON.stringify(command))
  return {
    stdout: __ccStripFinalNewline(r.stdout),
    stderr: __ccStripFinalNewline(r.stderr),
    timedOut: r.timedOut,
    failed: r.timedOut || r.exitCode !== 0,
    exitCode: r.timedOut ? undefined : r.exitCode,
  }
}
`

export function patchSource(path, source) {
  const parts = new Set(
    process.env.CC_PATCH === 'dev' ? (process.env.CC_PATCH_PARTS || 'd1,d3,td').split(',') : [],
  )
  const treeDepth = Number(process.env.CC_TREE_DEPTH || 400)
  if (path.endsWith('/src/utils/bash/bashParser.ts')) {
    source = replaceExactly(source, 'const PARSE_TIMEOUT_MS = 50', 'const PARSE_TIMEOUT_MS = Infinity', 1, 'timeout')
    if (parts.has('d1')) {
      source = replaceExactly(
        source,
        'delim += peek(P.L)',
        'delim += String.fromCodePoint(P.L.src.codePointAt(P.L.i))',
        4,
        'D1 delim',
      )
      source = replaceExactly(
        source,
        'for (let k = 0; k < delimLen; k++) advance(P.L)',
        'while (P.L.i < checkI + delimLen) advance(P.L)',
        1,
        'D1 advance',
      )
    }
    if (parts.has('d3')) {
      let wrappers = '\nlet __ccDepth = 0\n'
      for (const name of D3_FUNCS) {
        source = replaceExactly(source, `function ${name}(`, `function ${name}__o(`, 1, `D3 ${name}`)
        wrappers += `function ${name}(...a: any[]): any { if (++__ccDepth > 32) { __ccDepth--; throw new Error('D3') } try { return (${name}__o as any)(...a) } finally { __ccDepth-- } }\n`
      }
      source += wrappers
    }
  } else if (path.endsWith('/src/utils/bash/parser.ts') && parts.has('td')) {
    source = replaceExactly(
      source,
      '      const rootNode = mod.parse(command)\n      if (!rootNode) return null\n',
      `      const rootNode = mod.parse(command)\n      if (!rootNode) return null\n      if (__ccTreeDepth(rootNode) > ${treeDepth}) throw new Error('tree depth')\n`,
      1,
      'parseCommand depth',
    )
    source += TREE_DEPTH_FN
  } else if (path.endsWith('/src/utils/bash/ParsedCommand.ts') && parts.has('td')) {
    source = replaceExactly(
      source,
      '): IParsedCommand {\n  const pipePositions = extractPipePositions(root)\n',
      `): IParsedCommand {\n  if (__ccTreeDepth(root) > ${treeDepth}) return new RegexParsedCommand_DEPRECATED(command)\n  const pipePositions = extractPipePositions(root)\n`,
      1,
      'build depth',
    )
    source += TREE_DEPTH_FN
  } else if (path.endsWith('/src/utils/permissions/yoloClassifier.ts') && process.env.CC_CLASSIFIER === 'block') {
    source = replaceExactly(
      source,
      'export async function classifyYoloAction(',
      'async function classifyYoloAction__o(',
      1,
      'classifier',
    )
    source +=
      "\nexport async function classifyYoloAction(..._a: any[]): Promise<any> { return { shouldBlock: true, reason: 'forced block', model: 'forced' } }\n"
  } else if (path.endsWith('/src/utils/powershell/parser.ts') && process.env.CC_PWSH_REPLAY === '1') {
    source = replaceExactly(source, "import { execa } from 'execa'\n", PWSH_REPLAY_EXECA, 1, 'pwsh replay execa')
    source = replaceExactly(
      source,
      "import { getCachedPowerShellPath } from '../shell/powershellDetection.js'\n",
      'async function getCachedPowerShellPath(): Promise<string> { return "/replay/pwsh" }\n',
      1,
      'pwsh replay path',
    )
  } else if (path.endsWith('/src/utils/protectedNamespace.ts')) {
    if (source.includes('@generated-stub') && !/export function checkProtectedNamespace\b/.test(source)) {
      source += '\nexport function checkProtectedNamespace(): boolean { return false }\n'
    }
  } else if (path.endsWith('/src/bootstrap/state.ts')) {
    if (!/export function isReplBridgeActive\b/.test(source)) {
      source += '\nexport function isReplBridgeActive(): boolean { return false }\n'
    }
  } else if (path.endsWith('/src/utils/hooks.ts') && process.env.CC_EXPORT_ELICITATION_PARSE === '1') {
    // utils/hooks.ts keeps parseElicitationHookOutput to itself; the #10a
    // oracle calls it as executeElicitationHooks does.
    source += '\nexport { parseElicitationHookOutput as __ccParseElicitationHookOutput }\n'
  }
  return source
}
