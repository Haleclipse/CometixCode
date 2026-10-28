// J5 expected values for WebFetch's URL handling: the WHATWG `URL` parse CC
// 2.1.88 does with `new URL(url)`, zod v4's `z.string().url()` (which rewrites
// the value to `url.href`), and the WebFetch helpers that read the result.
// `isPreapprovedHost` is imported from the CC tree; `isPreapprovedUrl`,
// `validateURL`, `isPermittedRedirect` (`tools/WebFetchTool/utils.ts:130-245`)
// are copied verbatim below. The http→https upgrade (`:369-379`) and redirect
// join (`:295`) are lifted out of `getURLMarkdownContent` /
// `getWithPermittedRedirects` with the same statements; where CC's code logs
// a parse failure and carries on, `upgrade` records null (validateURL has
// already rejected such a URL on CC's path). zod v4 and `preapproved.ts` come
// from CC_REBUILD_ROOT, or `rebuild` next to this checkout. Usage:
//   node j5_url_oracle.mjs <out.jsonl> [count] [seed]
//   bun  j5_url_oracle.mjs <out.jsonl> [count] [seed]
// Defaults: count 6000, seed 0x1a5e5 (the committed fixture
// `../web-fetch-url-2.1.88/cases.jsonl`, written under Node 24). Bun writes a
// few lines differently where WebKit's URL parser departs from the URL
// Standard; the expected values follow Node (ada 3.3.0). Lines:
//   {"k":"u","u":url,"p":parts|null,"z":zodValue|null,"pre":bool,"v":bool,"up":upgraded|null}
//   {"k":"r","base":url,"loc":location,"joined":href|null,"permitted":bool|null}
// `parts` is {href, protocol, username, password, hostname, port, pathname}.
// Every generated string is well-formed UTF-16, as a Rust `String` holds it.
import { createRequire } from 'node:module'
import { writeFileSync } from 'node:fs'
import { fileURLToPath, pathToFileURL } from 'node:url'

const root =
  process.env.CC_REBUILD_ROOT || fileURLToPath(new URL('../../../../../rebuild', import.meta.url))
const { z } = createRequire(`${root}/package.json`)('zod/v4')
const { isPreapprovedHost } = await import(
  pathToFileURL(`${root}/src/tools/WebFetchTool/preapproved.ts`).href
)

// --- CC tools/WebFetchTool/utils.ts:106, :130-167 ---
const MAX_URL_LENGTH = 2000

function isPreapprovedUrl(url) {
  try {
    const parsedUrl = new URL(url)
    return isPreapprovedHost(parsedUrl.hostname, parsedUrl.pathname)
  } catch {
    return false
  }
}

function validateURL(url) {
  if (url.length > MAX_URL_LENGTH) {
    return false
  }

  let parsed
  try {
    parsed = new URL(url)
  } catch {
    return false
  }

  // We don't need to check protocol here, as we'll upgrade http to https when making the request

  // As long as we aren't supporting aiming to cookies or internal domains,
  // we should block URLs with usernames/passwords too, even though these
  // seem exceedingly unlikely.
  if (parsed.username || parsed.password) {
    return false
  }

  // Initial filter that this isn't a privileged, company-internal URL
  // by checking that the hostname is publicly resolvable
  const hostname = parsed.hostname
  const parts = hostname.split('.')
  if (parts.length < 2) {
    return false
  }

  return true
}

// --- CC tools/WebFetchTool/utils.ts:212-245 ---
function isPermittedRedirect(originalUrl, redirectUrl) {
  try {
    const parsedOriginal = new URL(originalUrl)
    const parsedRedirect = new URL(redirectUrl)

    if (parsedRedirect.protocol !== parsedOriginal.protocol) {
      return false
    }

    if (parsedRedirect.port !== parsedOriginal.port) {
      return false
    }

    if (parsedRedirect.username || parsedRedirect.password) {
      return false
    }

    // Now check hostname conditions
    // 1. Adding www. is allowed: example.com -> www.example.com
    // 2. Removing www. is allowed: www.example.com -> example.com
    // 3. Same host (with or without www.) is allowed: paths can change
    const stripWww = hostname => hostname.replace(/^www\./, '')
    const originalHostWithoutWww = stripWww(parsedOriginal.hostname)
    const redirectHostWithoutWww = stripWww(parsedRedirect.hostname)
    return originalHostWithoutWww === redirectHostWithoutWww
  } catch (_error) {
    return false
  }
}

// --- CC tools/WebFetchTool/utils.ts:369-378 (getURLMarkdownContent) ---
function upgrade(url) {
  let parsedUrl
  let upgradedUrl = url
  try {
    parsedUrl = new URL(url)

    // Upgrade http to https if needed
    if (parsedUrl.protocol === 'http:') {
      parsedUrl.protocol = 'https:'
      upgradedUrl = parsedUrl.toString()
    }
  } catch {
    return null
  }
  return upgradedUrl
}

// --- CC tools/WebFetchTool/utils.ts:295 (getWithPermittedRedirects) ---
function join(redirectLocation, url) {
  try {
    return new URL(redirectLocation, url).toString()
  } catch {
    return null
  }
}

// --- CC tools/WebFetchTool/WebFetchTool.ts:24-29 (inputSchema `url`) ---
const urlSchema = z.string().url()

function parts(url) {
  try {
    const p = new URL(url)
    return {
      href: p.href,
      protocol: p.protocol,
      username: p.username,
      password: p.password,
      hostname: p.hostname,
      port: p.port,
      pathname: p.pathname,
    }
  } catch {
    return null
  }
}

function mulberry32(seed) {
  let a = seed >>> 0
  return () => {
    a = (a + 0x6d2b79f5) >>> 0
    let t = a
    t = Math.imul(t ^ (t >>> 15), t | 1)
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61)
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
}

const cp = (...codes) => String.fromCodePoint(...codes)
const TAB = cp(0x09)
const LF = cp(0x0a)
const CR = cp(0x0d)
const NUL = cp(0x00)
const NBSP = cp(0xa0)
const BOM = cp(0xfeff)
const ZWSP = cp(0x200b)
const IDEO_STOP = cp(0x3002)
const FULLWIDTH_STOP = cp(0xff0e)
const FULLWIDTH_SLASH = cp(0xff0f)
const BS = cp(0x5c)
const E_ACUTE_UPPER = cp(0xc9)
const SHARP_S = cp(0xdf)
const SNOWMAN = cp(0x2603)
const KELVIN = cp(0x212a)
const FW_G = cp(0xff47)
const FW_A = cp(0xff21)
const GRINNING = cp(0x1f600)
const CJK_EXAMPLE = cp(0x4f8b, 0x5b50)
const CJK_TEST = cp(0x6d4b, 0x8bd5)

const HANDWRITTEN = [
  `https://evil.com${BS}@docs.python.org/`,
  `https://docs.python.org${BS}@evil.com/`,
  `https://evil.com${BS}.docs.python.org/`,
  `https://evil.com${BS}docs.python.org/`,
  `https:${BS}${BS}docs.python.org${BS}library`,
  `https:/${BS}docs.python.org/`,
  `https:${BS}/docs.python.org/`,
  `https://evil.com%5C@docs.python.org/`,
  `https://evil.com%5c@docs.python.org/`,
  'https://evil.com#@docs.python.org/',
  'https://evil.com?@docs.python.org/',
  'https://evil.com/@docs.python.org/',
  'https://docs.python.org@evil.com/',
  'https://docs.python.org:pass@evil.com/',
  'https://docs.python.org%2F@evil.com/',
  'https://docs.python.org%40evil.com/',
  'https://user:pass@docs.python.org/',
  'https://user@docs.python.org/',
  'https://@docs.python.org/',
  'https://:@docs.python.org/',
  'HTTPS://Example.COM/',
  'HTTPS://DOCS.PYTHON.ORG/3/',
  'hTtPs://docs.python.org/',
  'HTTP://docs.python.org/',
  `https://${E_ACUTE_UPPER}XAMPLE.com/`,
  'http://0x7f.1/',
  'https://127.1/',
  'https://2130706433/',
  'https://0177.0.0.1/',
  'https://1.2.3.4/',
  'https://1.2.3.4.5/',
  'https://256.1.1.1/',
  'https://0x100.1.1.1/',
  'https://[::1]/',
  'https://[::ffff:127.0.0.1]/',
  'https://[0:0:0:0:0:0:0:1]/',
  'https://[fe80::1%25eth0]/',
  'https://[::1/',
  'https://example.com./x',
  'https://docs.python.org./3/',
  'https://github.com./anthropics/claude-code',
  'https://docs.python.org../',
  'https://.docs.python.org/',
  'https://docs..python.org/',
  'ftp://docs.python.org/',
  'ws://docs.python.org/',
  'wss://docs.python.org/',
  'file:///etc/passwd',
  'file://docs.python.org/x',
  'mailto:dev@docs.python.org',
  'javascript:alert(1)',
  'data:text/plain,hi',
  'https:docs.python.org',
  'https:/docs.python.org',
  'https:///docs.python.org',
  'https:////docs.python.org',
  'https://',
  'https:',
  '//docs.python.org/',
  'docs.python.org',
  'docs.python.org/3/',
  '  https://docs.python.org/  ',
  `${NBSP}https://docs.python.org/`,
  `https://docs.python.org/${NBSP}`,
  `${BOM}https://docs.python.org/`,
  `${TAB}https://docs.python.org/`,
  `https://docs.python.org${TAB}/`,
  `https://docs.py${LF}thon.org/`,
  `https://docs.python.org/${CR}${LF}3/`,
  `https://docs${NUL}.python.org/`,
  `https://docs${ZWSP}.python.org/`,
  `https://docs.python${IDEO_STOP}org/`,
  `https://docs.python${FULLWIDTH_STOP}org/`,
  `https://docs.python.org${FULLWIDTH_SLASH}3/`,
  `https://${FW_G}ithub.com/anthropics`,
  `https://git${KELVIN}ub.com/anthropics`,
  `https://${FW_A}.com/`,
  'https://docs.python.org:443/',
  'https://docs.python.org:80/',
  'http://docs.python.org:80/',
  'http://docs.python.org:443/',
  'https://docs.python.org:/',
  'https://docs.python.org:0/',
  'https://docs.python.org:00443/',
  'https://docs.python.org:65535/',
  'https://docs.python.org:65536/',
  'https://docs.python.org:0x50/',
  'https://docs.python.org: 80/',
  'https://github.com/anthropics',
  'https://github.com/anthropics/',
  'https://github.com/anthropics/claude-code',
  'https://github.com/anthropics-evil/claude-code',
  'https://github.com/anthropics/../evil',
  'https://github.com/anthropics/%2e%2e/evil',
  'https://github.com/anthropics/%2E%2E/evil',
  'https://github.com/anthropics/.%2e/evil',
  'https://github.com/anthropics%2F..%2Fevil',
  'https://github.com/anthropics%2fx',
  'https://github.com/Anthropics/x',
  'https://GitHub.com/anthropics/x',
  'https://github.com//anthropics',
  'https://github.com/./anthropics/x',
  `https://github.com${BS}anthropics${BS}x`,
  'https://github.com/anthropics?x=/../',
  'https://github.com/anthropics#/../evil',
  'https://github.com?/anthropics',
  'https://github.com#/anthropics',
  'https://vercel.com/docs',
  'https://vercel.com/docs/functions',
  'https://vercel.com/docsx',
  'https://vercel.com/blog',
  'https://vercel.com/DOCS',
  'https://exa mple.com/',
  'https://exa%20mple.com/',
  'https://exa%41mple.com/',
  'https://docs.python.org/a b',
  'https://docs.python.org/%',
  'https://docs.python.org/%zz',
  `https://docs.python.org/${E_ACUTE_UPPER}`,
  `https://docs.python.org/${GRINNING}`,
  `https://${CJK_EXAMPLE}.${CJK_TEST}/`,
  `https://fa${SHARP_S}.de/`,
  'https://xn--fa-hia.de/',
  `https://${SNOWMAN}.net/`,
  'https://xn--n3h.net/',
  'https://xn--/',
  'https://xn--a.com/',
  'https://a.b-.com/',
  'https://-a.com/',
  'https://a_b.com/',
  'https://.com/',
  'https://com/',
  'https://localhost/',
  'https://localhost.localdomain/',
  'https://example.com/?q=1#frag',
  'https://example.com?q',
  'https://example.com#f',
  'https://example.com',
  'https://example.com/',
  'https://example.com/a/',
  'https://example.com/a/../',
  `https://example.com/${'a'.repeat(1972)}`,
  `https://example.com/${'a'.repeat(1981)}`,
  `https://example.com/${'a'.repeat(1982)}`,
  `https://example.com/${E_ACUTE_UPPER.repeat(1981)}`,
  `https://example.com/${GRINNING.repeat(990)}`,
  `https://example.com/${GRINNING.repeat(991)}`,
]

const PREAPPROVED_SAMPLE = [
  'docs.python.org',
  'github.com',
  'vercel.com',
  'platform.claude.com',
  'code.claude.com',
  'modelcontextprotocol.io',
  'developer.mozilla.org',
  'doc.rust-lang.org',
]
const OTHER_HOSTS = [
  'evil.com',
  'example.com',
  'www.example.com',
  'evil.docs.python.org',
  'docs.python.org.evil.com',
  'docs-python.org',
  'githubusercontent.com',
  'raw.githubusercontent.com',
  'localhost',
  '127.0.0.1',
  '0x7f.1',
  '[::1]',
  'xn--fa-hia.de',
  `fa${SHARP_S}.de`,
  `${CJK_EXAMPLE}.${CJK_TEST}`,
  `${SNOWMAN}.net`,
]
const SCHEMES = ['https', 'http', 'HTTPS', 'Http', 'ftp', 'wss', 'file', 'mailto', 'javascript', '', 'h ttps']
const SEPS = ['://', '://', '://', ':/', ':', `:${BS}${BS}`, `:/${BS}`, `:${BS}/`, `://${BS}`, ':///', `://${TAB}`, ': //']
const USERINFO = ['', '', '', '', 'user@', 'user:pass@', '@', ':@', `evil.com${BS}@`, 'evil.com%40', 'a@b@', 'docs.python.org@', 'u%3Ap@', 'evil.com#@', 'evil.com?@']
const PORTS = ['', '', '', '', ':443', ':80', ':', ':8080', ':65535', ':65536', ':0x50', ':00443']
const PATHS = [
  '',
  '/',
  '/anthropics',
  '/anthropics/',
  '/anthropics/x',
  '/anthropics/../evil',
  '/anthropics/%2e%2e/evil',
  '/anthropics%2Fx',
  '/anthropicsx',
  '/Anthropics',
  '/docs',
  '/docs/functions',
  '/docsx',
  '/3/library/',
  '/x/%2e%2e/y',
  `${BS}anthropics`,
  '/./anthropics',
  '//anthropics',
  '/a b',
  `/${E_ACUTE_UPPER}`,
  `/${GRINNING}`,
  '/%',
]
const SUFFIXES = ['', '', '', '?q=1', '#frag', '?@evil.com', '#@evil.com', `${BS}@evil.com`, '@evil.com', '?/../x', '#/../x']
const NOISE = [BS, '@', '%', TAB, LF, ' ', NUL, NBSP, '.', ':', '/', '#', '?', IDEO_STOP, FULLWIDTH_STOP, ZWSP, FW_A, KELVIN, '[', ']', '%2e', '%5C', '%40']

function randomUrl(rand) {
  const pick = list => list[Math.floor(rand() * list.length)]
  const caseFold = s => (rand() < 0.15 ? [...s].map(c => (rand() < 0.5 ? c.toUpperCase() : c)).join('') : s)
  let host = rand() < 0.55 ? pick(PREAPPROVED_SAMPLE) : pick(OTHER_HOSTS)
  host = caseFold(host)
  if (rand() < 0.1) host += '.'
  if (rand() < 0.05) host = host.replace('.', pick([IDEO_STOP, FULLWIDTH_STOP, '%2e', '..']))
  let url = pick(SCHEMES) + pick(SEPS) + pick(USERINFO) + host + pick(PORTS) + pick(PATHS) + pick(SUFFIXES)
  const noise = rand() < 0.4 ? 1 + Math.floor(rand() * 3) : 0
  for (let i = 0; i < noise; i++) {
    const chars = [...url]
    const at = Math.floor(rand() * (chars.length + 1))
    chars.splice(at, 0, pick(NOISE))
    url = chars.join('')
  }
  if (rand() < 0.05) url = pick([' ', TAB, NBSP, BOM, LF]) + url
  if (rand() < 0.05) url += pick([' ', TAB, NBSP, LF])
  return url
}

const LOCATIONS = [
  '/x',
  '/anthropics/x',
  '//evil.com/',
  `${BS}${BS}evil.com${BS}`,
  `/${BS}evil.com`,
  'https://www.HOST/',
  'https://HOST/',
  'http://HOST/',
  'HTTPS://HOST/x',
  'https://HOST./',
  'https://www.HOST./',
  'https://wwwHOST/',
  'https://www.www.HOST/',
  'https://HOST:443/',
  'https://HOST:8443/',
  'https://user@HOST/',
  'https://:p@HOST/',
  'HOST',
  '?q',
  '#f',
  '../a',
  `https://evil.com${BS}@HOST/`,
  'https://evil.com/',
  'javascript:alert(1)',
  '',
]

function main() {
  const out = process.argv[2]
  if (!out) throw new Error('usage: j5_url_oracle.mjs <out.jsonl> [count] [seed]')
  const count = Number(process.argv[3] ?? 6000)
  const seed = Number(process.argv[4] ?? 0x1a5e5)
  const rand = mulberry32(seed)
  const seen = new Set()
  const urls = []
  for (const u of HANDWRITTEN) {
    if (!seen.has(u)) {
      seen.add(u)
      urls.push(u)
    }
  }
  while (urls.length < HANDWRITTEN.length + count) {
    const u = randomUrl(rand)
    if (!seen.has(u)) {
      seen.add(u)
      urls.push(u)
    }
  }
  const lines = []
  for (const u of urls) {
    const zod = urlSchema.safeParse(u)
    lines.push(
      JSON.stringify({
        k: 'u',
        u,
        p: parts(u),
        z: zod.success ? zod.data : null,
        pre: isPreapprovedUrl(u),
        v: validateURL(u),
        up: upgrade(u),
      }),
    )
  }
  // Redirects: every handwritten URL and every fourth random one, against the
  // location its index picks, with HOST taken from the base's hostname. The
  // choice depends on the index only, so a runtime that parses one URL
  // differently still lines up on every other record.
  for (let i = 0; i < urls.length; i++) {
    if (i >= HANDWRITTEN.length && i % 4 !== 0) continue
    const base = urls[i]
    const host = parts(base)?.hostname || 'example.com'
    const loc = LOCATIONS[(i * 7) % LOCATIONS.length].replaceAll('HOST', host)
    const joined = join(loc, base)
    lines.push(
      JSON.stringify({
        k: 'r',
        base,
        loc,
        joined,
        permitted: joined === null ? null : isPermittedRedirect(base, joined),
      }),
    )
  }
  writeFileSync(out, lines.join('\n') + '\n')
}

main()
