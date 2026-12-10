// Review fix #8's side check: does CC's Read deny rule `secrets/**` (project
// settings, rootless) match a `secrets` directory nested under the cwd, or
// only `<cwd>/secrets/`? `matchingRuleForInput` (utils/permissions/
// filesystem.ts:955-1022) strips a trailing `/**` before node-ignore
// (:980-983), so `secrets/**` becomes `secrets`, which has no slash and
// matches at any depth.
//
// From the SrcRef tree with CC_REBUILD_ROOT pointing at it:
//   node --import <abs>/harness/register.mjs --experimental-transform-types <abs>/r8_read_deny_nested_probe.mjs
//   bun <abs>/r8_read_deny_nested_probe.mjs
// Node 24.12 and Bun print the same (docs/CLEANUP_BACKLOG.md, the GR
// batch's correction of 2026-12-11):
//   secrets/a.txt denied, sub/secrets/a.txt denied,
//   sub/deeper/secrets/a.txt denied, secretsx/a.txt not denied.
globalThis.MACRO = {
  VERSION: '2.1.88',
  BUILD_TIME: 'dev',
  PACKAGE_URL: '',
  NATIVE_PACKAGE_URL: '',
  VERSION_CHANGELOG: '',
  FEEDBACK_CHANNEL: '',
  ISSUES_EXPLAINER: '',
}
import { pathToFileURL } from 'node:url'
import { mkdtempSync, realpathSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { rebuildRoot } from './harness/patches.mjs'

const base = realpathSync(mkdtempSync(join(tmpdir(), 'r8-secrets-')))
process.chdir(base)
const root = rebuildRoot()
const load = (path) => import(pathToFileURL(root + path).href)
const { matchingRuleForInput } = await load('/src/utils/permissions/filesystem.ts')
const { getEmptyToolPermissionContext } = await load('/src/Tool.ts')
const { setOriginalCwd, setCwdState } = await load('/src/bootstrap/state.ts')
setOriginalCwd(base)
setCwdState(base)
const context = {
  ...getEmptyToolPermissionContext(),
  alwaysDenyRules: { projectSettings: ['Read(secrets/**)'] },
}
for (const rel of ['secrets/a.txt', 'sub/secrets/a.txt', 'sub/deeper/secrets/a.txt', 'secretsx/a.txt']) {
  const rule = matchingRuleForInput(join(base, rel), context, 'read', 'deny')
  console.log(JSON.stringify({ rel, denied: rule !== null, rule: rule?.ruleValue?.ruleContent ?? null }))
}
rmSync(base, { recursive: true, force: true })
