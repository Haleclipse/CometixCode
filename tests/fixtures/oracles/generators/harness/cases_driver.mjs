// Targeted oracle: CC 2.1.88 hasPermissionsToUseTool(BashTool, {command}) per case.
// Usage: <runtime> cases_driver.mjs <in.jsonl> <out.jsonl>
// Input line: {"c": command, "r": [[behavior, content], ...]}
// Output line: {"c", "r", "m": {mode: label}} for bypassPermissions, default, acceptEdits.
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

const [, , inPath, outPath] = process.argv
const lines = readFileSync(inPath, 'utf8').split('\n').filter(l => l.length > 0)
const out = []
for (const line of lines) {
  const { c, r } = JSON.parse(line)
  const m = {}
  for (const mode of MODES) {
    try {
      const result = await hasPermissionsToUseTool(BashTool, { command: c }, makeContext(mode, r), undefined, 'toolu_x')
      m[mode] = label(result)
    } catch (e) {
      m[mode] = 'THROW:' + (e?.constructor?.name ?? typeof e)
    }
  }
  out.push(JSON.stringify({ c, r, m }))
}
writeFileSync(outPath, out.join('\n') + (out.length ? '\n' : ''))
