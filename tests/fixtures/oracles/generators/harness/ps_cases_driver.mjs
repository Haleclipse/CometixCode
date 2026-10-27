// Oracle: CC 2.1.88 tools/PowerShellTool/powershellPermissions.ts
// powershellToolHasPermission per case, over pwsh output recorded by
// ps_raw_record.mjs. Run with CC_PWSH_REPLAY=1 (patches.mjs), from the
// directory the cases' paths are relative to: CC's getCwd() is that
// directory, and it is written `<cwd>` in the output.
// Usage: CC_PWSH_REPLAY=1 <runtime> ps_cases_driver.mjs <cases.jsonl> <raw.jsonl> <out.jsonl>
// Case line: {"c": command, "r": [[behavior, content], ...], "m": mode}
// (rules are session rules; mode defaults to "default"). Output line: the
// case with "result": [behavior, reason, message, suggestions, blockedPath,
// updatedInput] where reason is null, ["rule", behavior, content, source],
// ["other", reason], ["safetyCheck", reason, classifierApprovable] or
// [type], and suggestions are ["addRules", behavior, destination,
// [content, ...]] or [type]. A throw is ["THROW", name].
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
const { powershellToolHasPermission } = await import(
  SRC + '/tools/PowerShellTool/powershellPermissions.ts'
)

const [, , casesPath, rawPath, outPath] = process.argv
const readLines = path =>
  readFileSync(path, 'utf8')
    .split('\n')
    .filter(l => l.length > 0)
    .map(l => JSON.parse(l))
globalThis.__ccPwshReplay = new Map(readLines(rawPath).map(r => [r.s, r]))

const cwd = process.cwd()
const norm = s => (typeof s === 'string' ? s.split(cwd).join('<cwd>') : (s ?? null))

function makeContext(mode, rules) {
  const bySource = behavior => ({
    session: rules.filter(([b]) => b === behavior).map(([, c]) => `PowerShell(${c})`),
  })
  const toolPermissionContext = {
    mode,
    additionalWorkingDirectories: new Map(),
    alwaysAllowRules: bySource('allow'),
    alwaysDenyRules: bySource('deny'),
    alwaysAskRules: bySource('ask'),
    isBypassPermissionsModeAvailable: true,
  }
  return { getAppState: () => ({ toolPermissionContext }) }
}

function summary(result) {
  const r = result.decisionReason
  let reason = null
  if (r) {
    if (r.type === 'rule') {
      reason = ['rule', r.rule.ruleBehavior, r.rule.ruleValue.ruleContent ?? null, r.rule.source]
    } else if (r.type === 'other') {
      reason = ['other', norm(r.reason)]
    } else if (r.type === 'safetyCheck') {
      reason = ['safetyCheck', norm(r.reason), r.classifierApprovable]
    } else {
      reason = [r.type]
    }
  }
  const suggestions = (result.suggestions ?? []).map(u =>
    u.type === 'addRules'
      ? ['addRules', u.behavior, u.destination, u.rules.map(x => x.ruleContent ?? null)]
      : [u.type],
  )
  return [
    result.behavior,
    reason,
    norm(result.message),
    suggestions,
    norm(result.blockedPath),
    result.behavior === 'allow' ? (result.updatedInput ?? null) : null,
  ]
}

const out = []
for (const kase of readLines(casesPath)) {
  const { c, r = [], m = 'default' } = kase
  let result
  try {
    result = summary(await powershellToolHasPermission({ command: c }, makeContext(m, r)))
  } catch (e) {
    result = ['THROW', String(e?.constructor?.name ?? typeof e), String(e?.message ?? e)]
  }
  out.push(JSON.stringify({ ...kase, result }))
}
writeFileSync(outPath, out.join('\n') + (out.length ? '\n' : ''))
