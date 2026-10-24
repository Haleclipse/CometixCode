// Full permission flow oracle: CC 2.1.88 hasPermissionsToUseTool(BashTool, {command}).
// Usage: <runtime> perm_driver.mjs <in.jsonl> <out.jsonl> [start] [end]
// Output per input line: JSON array of 15 cells, rule sets x modes:
//   [none, denyRm, askPush, allowEcho, corpus] x [bypassPermissions, default, acceptEdits]
import { readFileSync, writeFileSync } from 'node:fs'

globalThis.MACRO = {
  VERSION: '2.1.88',
  BUILD_TIME: 'dev',
  PACKAGE_URL: 'https://www.npmjs.com/package/@anthropic-ai/claude-code/v/2.1.88',
  NATIVE_PACKAGE_URL: '',
  VERSION_CHANGELOG: '',
  FEEDBACK_CHANNEL: 'https://github.com/anthropics/claude-code/issues',
  ISSUES_EXPLAINER: 'https://github.com/anthropics/claude-code/issues',
}

const { rebuildRoot } = await import('./patches.mjs')
const SRC = rebuildRoot() + '/src'
const { hasPermissionsToUseTool } = await import(SRC + '/utils/permissions/permissions.ts')
const { BashTool } = await import(SRC + '/tools/BashTool/BashTool.tsx')
if (process.env.CC_ANT === '1') process.env.USER_TYPE = 'ant'

const RULESETS = [
  [],
  [['deny', 'rm:*']],
  [['ask', 'git push:*']],
  [['allow', 'echo:*']],
  [
    ['deny', 'rm:*'],
    ['allow', 'echo:*'],
    ['allow', 'ls:*'],
    ['allow', 'git status'],
    ['ask', 'git push:*'],
    ['allow', 'sed:*'],
    ['allow', 'cat:*'],
  ],
]
const MODES = ['bypassPermissions', 'default', 'acceptEdits']

function makeContext(mode, rules) {
  const bySource = behavior => ({
    session: rules.filter(([b]) => b === behavior).map(([, c]) => `Bash(${c})`),
  })
  let appState = {
    toolPermissionContext: {
      mode,
      additionalWorkingDirectories: new Map(),
      alwaysAllowRules: bySource('allow'),
      alwaysDenyRules: bySource('deny'),
      alwaysAskRules: bySource('ask'),
      isBypassPermissionsModeAvailable: true,
    },
  }
  return {
    getAppState: () => appState,
    setAppState: f => {
      appState = f(appState)
    },
    abortController: new AbortController(),
    options: { tools: [BashTool] },
    messages: [],
  }
}

function label(result) {
  const r = result?.decisionReason
  let s = `${result?.behavior}:${r?.type ?? 'None'}`
  if (r?.type === 'mode') s += ':' + r.mode
  if (r?.type === 'safetyCheck') s += ':approvable=' + r.classifierApprovable
  return s
}

const [, , inPath, outPath, startArg, endArg] = process.argv
const lines = readFileSync(inPath, 'utf8').split('\n').filter(l => l.length > 0)
const start = startArg ? Number(startArg) : 0
const end = endArg ? Math.min(Number(endArg), lines.length) : lines.length
const out = []
for (let i = start; i < end; i++) {
  const command = JSON.parse(lines[i])
  const cells = []
  for (const rules of RULESETS) {
    for (const mode of MODES) {
      try {
        const result = await hasPermissionsToUseTool(BashTool, { command }, makeContext(mode, rules), undefined, 'toolu_x')
        cells.push(label(result))
      } catch (e) {
        cells.push('THROW:' + (e?.constructor?.name ?? typeof e))
      }
    }
  }
  out.push(JSON.stringify(cells))
}
writeFileSync(outPath, out.join('\n') + (out.length ? '\n' : ''))
