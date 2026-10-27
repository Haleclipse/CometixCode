// J2a expected values: the `parseInt` / `Number` call sites the batch moved
// onto `string_utils::{js_parse_int, js_string_to_number}`, transcribed from
// CC 2.1.88 (`../rebuild/src`, file and lines in each comment). Run under
// both `node j2a_number_oracle.mjs` and `bun j2a_number_oracle.mjs`; the two
// outputs must be identical. Where a Rust test asserts the same input it
// expects this value, projected the way the Rust site projects it (e.g.
// `|| 0` then `> 0`, or saturation to the integer type); the grep-count line
// has no Rust assertion (see docs/JS_BUILTINS_CONSOLIDATION.md "J2a 结果").
const out = []
const label = value =>
  JSON.stringify(value).replace(/[\u0085﻿]/g, ch => `\\u${ch.charCodeAt(0).toString(16).padStart(4, '0')}`)
const show = (name, value) =>
  out.push(`${name} => ${typeof value === 'string' ? JSON.stringify(value) : Object.is(value, -0) ? '-0' : String(value)}`)

// utils/envValidation.ts:9-38
function validateBoundedIntEnvVar(name, value, defaultValue, upperLimit) {
  if (!value) return { effective: defaultValue, status: 'valid' }
  const parsed = parseInt(value, 10)
  if (isNaN(parsed) || parsed <= 0) {
    return { effective: defaultValue, status: 'invalid', message: `Invalid value "${value}" (using default: ${defaultValue})` }
  }
  if (parsed > upperLimit) {
    return { effective: upperLimit, status: 'capped', message: `Capped from ${parsed} to ${upperLimit}` }
  }
  return { effective: parsed, status: 'valid' }
}
for (const v of ['﻿\u000b9', '\u00859', '100000000000000000000000']) {
  show(`envValidation ${label(v)}`, JSON.stringify(validateBoundedIntEnvVar('X', v, 30000, 150000)))
}

// utils/thinking.ts:146-149 and main.tsx:3515-3541 (no --thinking)
function thinkingLaunch(envValue, cliValue) {
  let enabled = envValue ? parseInt(envValue, 10) > 0 : true
  let config = enabled !== false ? { type: 'adaptive' } : { type: 'disabled' }
  const max = envValue ? parseInt(envValue, 10) : cliValue === undefined ? undefined : Number(cliValue)
  if (max !== undefined) {
    if (max > 0) {
      enabled = true
      config = { type: 'enabled', budgetTokens: max }
    } else if (max === 0) {
      enabled = false
      config = { type: 'disabled' }
    }
  }
  return JSON.stringify({ enabled, config })
}
for (const v of ['0x10', '﻿64k', '\u008564', '100000000000000000000']) {
  show(`thinking env=${label(v)} cli=8000`, thinkingLaunch(v, '8000'))
}

// commands/copy/copy.tsx:274-279
function copyArg(args) {
  const arg = args?.trim()
  if (arg) {
    const n = Number(arg)
    if (!Number.isInteger(n) || n < 1) return `usage ${label(arg)}`
    return `n=${n}`
  }
  return 'latest'
}
for (const v of ['0x+2', '+2.', '﻿2', '1e0', '0x2', '1.5']) show(`copy ${label(v)}`, copyArg(v))

// utils/claudeCodeHints.ts:86-90
for (const v of ['0x+1', '0x1', '1.0', undefined]) show(`hint v=${v}`, new Set([1]).has(Number(v)))

// services/mcp/oauthPort.ts:27-30
for (const v of [' 4567trailing', '﻿+4568', '\u00854569']) {
  const port = parseInt(v || '', 10)
  show(`oauthPort ${label(v)}`, port > 0 ? port : 'undefined')
}

// utils/ripgrep.ts:131-133 (only a value above 0 is used)
for (const v of ['﻿\u000b9', '\u00859', '-3']) show(`rgTimeout ${label(v)}`, parseInt(v || '', 10) || 0)

// utils/effort.ts:12-17 (EFFORT_LEVELS), :70-86, :198-200
const EFFORT_LEVELS = ['low', 'medium', 'high', 'max']
function isValidNumericEffort(value) {
  return Number.isInteger(value)
}
function parseEffortValue(value) {
  if (value === undefined || value === null || value === '') {
    return undefined
  }
  if (typeof value === 'number' && isValidNumericEffort(value)) {
    return value
  }
  const str = String(value).toLowerCase()
  if (EFFORT_LEVELS.includes(str)) {
    return str
  }
  const numericValue = parseInt(str, 10)
  if (!isNaN(numericValue) && isValidNumericEffort(numericValue)) {
    return numericValue
  }
  return undefined
}
for (const v of ['﻿7', '\u00857', '100000000000000000000', '0x10', ' low ', `1${'0'.repeat(309)}`, `-1${'0'.repeat(309)}`, `1${'0'.repeat(308)}`]) {
  show(`effort ${v.length > 40 ? `${v.slice(0, 3)}…(${v.length} chars)` : label(v)}`, String(parseEffortValue(v)))
}

// utils/frontmatterParser.ts:275-289
function parsePositiveIntFromFrontmatter(value) {
  if (value === undefined || value === null) return undefined
  const parsed = typeof value === 'number' ? value : parseInt(String(value), 10)
  return Number.isInteger(parsed) && parsed > 0 ? parsed : undefined
}
for (const v of ['﻿3', '\u00853', 2.5, '99999999999', [5]]) {
  show(`positiveInt ${label(v)}`, String(parsePositiveIntFromFrontmatter(v)))
}

// utils/notebook.ts:217-224
function parseCellId(cellId) {
  const match = cellId.match(/^cell-(\d+)$/)
  if (match && match[1]) {
    const index = parseInt(match[1], 10)
    return isNaN(index) ? undefined : index
  }
  return undefined
}
for (const v of ['cell-9007199254740993', 'cell-4\n', 'cell- 4', 'cell-0']) {
  show(`parseCellId ${label(v)}`, String(parseCellId(v)))
}

// utils/systemTheme.ts:97-119
for (const v of ['ffff', 'f', '0000000000001']) show(`hexComponent ${v}`, parseInt(v, 16) / (16 ** v.length - 1))
for (const v of ['0', ' 7 ', '0x8', '1e1', '-0', '8.0', 'Infinity', '﻿9　', '0x+7']) {
  const n = Number(v)
  show(`colorfgbg bg=${label(v)}`, !Number.isInteger(n) || n < 0 || n > 15 ? 'undefined' : n <= 6 || n === 8 ? 'dark' : 'light')
}

// tools/GrepTool/GrepTool.ts:500-511
{
  let totalMatches = 0
  let fileCount = 0
  for (const line of [':5', 'a:3', 'b:x', 'c:+2']) {
    const colonIndex = line.lastIndexOf(':')
    if (colonIndex > 0) {
      const count = parseInt(line.substring(colonIndex + 1), 10)
      if (!isNaN(count)) {
        totalMatches += count
        fileCount += 1
      }
    }
  }
  show('grep count [":5","a:3","b:x","c:+2"]', `${totalMatches}/${fileCount}`)
}

console.log(out.join('\n'))
