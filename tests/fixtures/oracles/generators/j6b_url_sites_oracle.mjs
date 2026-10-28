// J6b expected values for the CC 2.1.88 `new URL` sites that moved from the
// `url` crate to ada. Each function below is copied verbatim from the CC tree;
// where CC reads `process.env` the value is a parameter instead, and the
// manual OAuth callback (`services/mcp/auth.ts:1057-1094`) is lifted out of
// its closure with `cleanup()` / `rejectOnce` / `resolveOnce` turned into
// return values. The corpus is every fourth URL of the J5 fixture
// (`../web-fetch-url-2.1.88/cases.jsonl`, adversarial and random WHATWG
// inputs) plus the handwritten inputs below, which aim at each function.
// Usage:
//   node j6b_url_sites_oracle.mjs <out.jsonl>
//   bun  j6b_url_sites_oracle.mjs <out.jsonl>
// The committed fixture `../j6b-url-sites-2.1.88/cases.jsonl` is written
// under Node 24 (ada 3.3.0). One line per input:
//   {"u":input,"bp":[bool per NO_PROXY_PATTERNS],"br":bool,"th":host,
//    "hg":host|null,"hu":host|null,"rc":string,"fp":[external,ant],
//    "gu":bool,"nr":string|null,"ls":string|null,"nx":string,"ik":string,
//    "mc":{"resolve":code}|{"reject":message}|null,
//    "pm":source|null (only for inputs parseMarketplaceInput sends down the
//    SSH or http(s) branch)}
import { readFileSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

// --- CC utils/proxy.ts:88-129 (`noProxy` passed in) ---
function shouldBypassProxy(urlString, noProxy) {
  if (!noProxy) return false

  // Handle wildcard
  if (noProxy === '*') return true

  try {
    const url = new URL(urlString)
    const hostname = url.hostname.toLowerCase()
    const port = url.port || (url.protocol === 'https:' ? '443' : '80')
    const hostWithPort = `${hostname}:${port}`

    // Split by comma or space and trim each entry
    const noProxyList = noProxy.split(/[,\s]+/).filter(Boolean)

    return noProxyList.some(pattern => {
      pattern = pattern.toLowerCase().trim()

      // Check for port-specific match
      if (pattern.includes(':')) {
        return hostWithPort === pattern
      }

      // Check for domain suffix match (with or without leading dot)
      if (pattern.startsWith('.')) {
        // Pattern ".example.com" should match "sub.example.com" and "example.com"
        // but NOT "notexample.com"
        const suffix = pattern
        return hostname === pattern.substring(1) || hostname.endsWith(suffix)
      }

      // Check for exact hostname match or IP address
      return hostname === pattern
    })
  } catch {
    // If URL parsing fails, don't bypass proxy
    return false
  }
}

// --- CC utils/browser.ts:3-18 ---
function validateUrl(url) {
  let parsedUrl

  try {
    parsedUrl = new URL(url)
  } catch (_error) {
    throw new Error(`Invalid URL format: ${url}`)
  }

  // Validate URL protocol for security
  if (parsedUrl.protocol !== 'http:' && parsedUrl.protocol !== 'https:') {
    throw new Error(
      `Invalid URL protocol: must use http:// or https://, got ${parsedUrl.protocol}`,
    )
  }
}

// --- CC utils/plugins/fetchTelemetry.ts:35-68 ---
const KNOWN_PUBLIC_HOSTS = new Set([
  'github.com',
  'raw.githubusercontent.com',
  'objects.githubusercontent.com',
  'gist.githubusercontent.com',
  'gitlab.com',
  'bitbucket.org',
  'codeberg.org',
  'dev.azure.com',
  'ssh.dev.azure.com',
  'storage.googleapis.com',
])

function extractHost(urlOrSpec) {
  let host
  const scpMatch = /^[^@/]+@([^:/]+):/.exec(urlOrSpec)
  if (scpMatch) {
    host = scpMatch[1]
  } else {
    try {
      host = new URL(urlOrSpec).hostname
    } catch {
      return 'unknown'
    }
  }
  const normalized = host.toLowerCase()
  return KNOWN_PUBLIC_HOSTS.has(normalized) ? normalized : 'other'
}

// --- CC utils/plugins/marketplaceHelpers.ts:235-268 ---
function extractHostFromSource(source) {
  switch (source.source) {
    case 'github':
      // GitHub shorthand always means github.com
      return 'github.com'

    case 'git': {
      // SSH format: user@HOST:path (e.g., git@github.com:owner/repo.git)
      const sshMatch = source.url.match(/^[^@]+@([^:]+):/)
      if (sshMatch?.[1]) {
        return sshMatch[1]
      }
      // HTTPS format: extract hostname from URL
      try {
        return new URL(source.url).hostname
      } catch {
        return null
      }
    }

    case 'url':
      try {
        return new URL(source.url).hostname
      } catch {
        return null
      }

    // npm, file, directory, hostPattern, pathPattern sources are not supported for hostPattern matching
    default:
      return null
  }
}

// --- CC utils/plugins/marketplaceManager.ts:1213-1226 ---
function redactUrlCredentials(urlString) {
  try {
    const parsed = new URL(urlString)
    const isHttp = parsed.protocol === 'http:' || parsed.protocol === 'https:'
    if (isHttp && (parsed.username || parsed.password)) {
      if (parsed.username) parsed.username = '***'
      if (parsed.password) parsed.password = '***'
      return parsed.toString()
    }
  } catch {
    // Not a valid URL — safe as-is
  }
  return urlString
}

// --- CC utils/model/providers.ts:25-40 (`ANTHROPIC_BASE_URL` and
// `USER_TYPE === 'ant'` passed in) ---
function isFirstPartyAnthropicBaseUrl(baseUrl, ant) {
  if (!baseUrl) {
    return true
  }
  try {
    const host = new URL(baseUrl).host
    const allowedHosts = ['api.anthropic.com']
    if (ant) {
      allowedHosts.push('api-staging.anthropic.com')
    }
    return allowedHosts.includes(host)
  } catch {
    return false
  }
}

// --- CC utils/plugins/pluginLoader.ts:470-487 ---
function validateGitUrl(url) {
  try {
    const parsed = new URL(url)
    if (!['https:', 'http:', 'file:'].includes(parsed.protocol)) {
      if (!/^git@[a-zA-Z0-9.-]+:/.test(url)) {
        throw new Error(
          `Invalid git URL protocol: ${parsed.protocol}. Only HTTPS, HTTP, file:// and SSH (git@) URLs are supported.`,
        )
      }
    }
    return url
  } catch {
    if (/^git@[a-zA-Z0-9.-]+:/.test(url)) {
      return url
    }
    throw new Error(`Invalid git URL: ${url}`)
  }
}

// --- CC services/mcp/officialRegistry.ts:19-27 ---
function normalizeRegistryUrl(url) {
  try {
    const u = new URL(url)
    u.search = ''
    return u.toString().replace(/\/$/, '')
  } catch {
    return undefined
  }
}

// --- CC services/mcp/utils.ts:561-575 ---
function getLoggingSafeMcpBaseUrl(config) {
  if (!('url' in config) || typeof config.url !== 'string') {
    return undefined
  }

  try {
    const url = new URL(config.url)
    url.search = ''
    return url.toString().replace(/\/$/, '')
  } catch {
    return undefined
  }
}

// --- CC services/mcp/xaa.ts:61-67 ---
function normalizeXaaUrl(url) {
  try {
    return new URL(url).href.replace(/\/$/, '')
  } catch {
    return url.replace(/\/$/, '')
  }
}

// --- CC services/mcp/xaaIdpLogin.ts:84-93 ---
function issuerKey(issuer) {
  try {
    const u = new URL(issuer)
    u.pathname = u.pathname.replace(/\/+$/, '')
    u.host = u.host.toLowerCase()
    return u.toString()
  } catch {
    return issuer.replace(/\/+$/, '')
  }
}

// --- CC services/mcp/auth.ts:1057-1094 (the submit callback) ---
function manualCallback(callbackUrl, oauthState) {
  try {
    const parsed = new URL(callbackUrl)
    const code = parsed.searchParams.get('code')
    const state = parsed.searchParams.get('state')
    const error = parsed.searchParams.get('error')

    if (error) {
      const errorDescription =
        parsed.searchParams.get('error_description') || ''
      return { reject: `OAuth error: ${error} - ${errorDescription}` }
    }

    if (!code) {
      // Not a valid callback URL, ignore so the user can try again
      return null
    }

    if (state !== oauthState) {
      return { reject: 'OAuth state mismatch - possible CSRF attack' }
    }

    return { resolve: code }
  } catch {
    // Invalid URL, ignore so the user can try again
    return null
  }
}

// --- CC utils/plugins/parseMarketplaceInput.ts:26-88 (the SSH and http(s)
// branches; `undefined` where CC goes on to the path branches) ---
function parseMarketplaceUrlInput(input) {
  const trimmed = input.trim()

  // Handle git SSH URLs with any valid username (not just 'git')
  // Supports: user@host:path, user@host:path.git, and with #ref suffix
  // Username can contain: alphanumeric, dots, underscores, hyphens
  const sshMatch = trimmed.match(
    /^([a-zA-Z0-9._-]+@[^:]+:.+?(?:\.git)?)(#(.+))?$/,
  )
  if (sshMatch?.[1]) {
    const url = sshMatch[1]
    const ref = sshMatch[3]
    return ref ? { source: 'git', url, ref } : { source: 'git', url }
  }

  // Handle URLs
  if (trimmed.startsWith('http://') || trimmed.startsWith('https://')) {
    // Extract fragment (ref) from URL if present
    const fragmentMatch = trimmed.match(/^([^#]+)(#(.+))?$/)
    const urlWithoutFragment = fragmentMatch?.[1] || trimmed
    const ref = fragmentMatch?.[3]

    if (
      urlWithoutFragment.endsWith('.git') ||
      urlWithoutFragment.includes('/_git/')
    ) {
      return ref
        ? { source: 'git', url: urlWithoutFragment, ref }
        : { source: 'git', url: urlWithoutFragment }
    }
    // Parse URL to check hostname
    let url
    try {
      url = new URL(urlWithoutFragment)
    } catch (_err) {
      // Not a valid URL for parsing, treat as generic URL
      // new URL() throws TypeError for invalid URLs
      return { source: 'url', url: urlWithoutFragment }
    }

    if (url.hostname === 'github.com' || url.hostname === 'www.github.com') {
      const match = url.pathname.match(/^\/([^/]+\/[^/]+?)(\/|\.git|$)/)
      if (match?.[1]) {
        // User explicitly provided HTTPS URL - keep it as HTTPS via 'git' type
        // Add .git suffix if not present for proper git clone
        const gitUrl = urlWithoutFragment.endsWith('.git')
          ? urlWithoutFragment
          : `${urlWithoutFragment}.git`
        return ref
          ? { source: 'git', url: gitUrl, ref }
          : { source: 'git', url: gitUrl }
      }
    }
    return { source: 'url', url: urlWithoutFragment }
  }
  return undefined
}

const NO_PROXY_PATTERNS = [
  'example.com',
  '.example.com',
  'example.com:443',
  'example.com:80',
  'example.com.',
  '[::1]',
  '[::1]:80',
  '127.0.0.1',
  'xn--bcher-kva.example',
  'EXAMPLE.COM:8080',
  'a.test, example.com',
  '*',
]

const CALLBACK = 'http://127.0.0.1:3118/callback'
const HANDWRITTEN = [
  // NO_PROXY and hosts
  'https://example.com',
  'https://EXAMPLE.com:443/',
  'http://example.com:80',
  'https://example.com:8443/a',
  'https://example.com:8080/a',
  'https://sub.example.com/',
  'https://notexample.com',
  'https://example.com./',
  'wss://example.com',
  'ws://example.com:443',
  'ftp://example.com',
  'http://[::1]/',
  'http://[::1]:80/',
  'http://[0:0::1]/',
  'http://127.0.0.1:8080/',
  'http://0x7f.1/',
  'https://xn--bcher-kva.example/',
  'https://bücher.example/',
  'https://exa\tmple.com/',
  'custom://Example.COM/x',
  // first-party base URL
  'https://api.anthropic.com',
  'https://api.anthropic.com/v1',
  'HTTPS://API.Anthropic.COM/v1',
  'https://api.anthropic.com:443',
  'https://api.anthropic.com:8443',
  'https://api.anthropic.com.',
  'https://user:pw@api.anthropic.com/',
  'https://api.anthropic.com\\@evil.com/',
  'https://evil.com\\@api.anthropic.com/',
  'https://ａｐｉ.anthropic.com/',
  'https://api.anthropic.com%2e/',
  'https://api-staging.anthropic.com',
  'https://api-staging.anthropic.com:443/x',
  'api.anthropic.com',
  ' https://api.anthropic.com ',
  'not a url',
  '',
  // git and marketplace specs
  'git@github.com:owner/repo.git',
  'git@GitHub.COM:anthropics/claude-plugins-official.git',
  'git@github.com:owner/repo#main',
  'user@host:path',
  'deploy.bot@git.corp:team/repo.git#v2',
  'git+ssh://git@github.com/repo',
  'ssh://git@github.com/owner/repo.git',
  'file:///tmp/local',
  'file://host/share',
  'mailto:user@github.com',
  'C:\\local',
  '/tmp/local',
  'https://github.com./a',
  'https://github.com/owner/repo',
  'https://www.github.com/owner/repo/',
  'https://GITHUB.com/owner/repo#main',
  'https://github.com/owner/repo.git#v1',
  'https://dev.azure.com/org/proj/_git/repo',
  'https://dev.azure.com/org/proj/_git/repo#branch',
  'https://github.com/owner',
  'https://github.com:443/owner/repo',
  'https://github.com/owner/repo/tree/main',
  'https://github.com/owner/repo?tab=readme',
  'https://user:token@github.com/owner/repo.git',
  'https://user@github.com/o/r',
  'https://:pw@github.com/o/r',
  'http://u:p@host/x',
  'ftp://u:p@host/x',
  'https://u%40x:p%3A@host/',
  'https://ü:ß@host/',
  'http://github.com/a/b#',
  'https://#frag',
  'https://github.com\\owner\\repo',
  // JS `.` does not match `\r`, U+2028 or U+2029. The two lines after this
  // one and the `git@h:a?b` line after that hold a raw U+2028, U+2029 and
  // U+2028 between their letters.
  'https://a/b#x\ry',
  'https://a/b#x y',
  'https://a/b#x y',
  'https://a/b#x\ny',
  'https://github.com/o/r#x\ry',
  'https://github.com/o/r\r/x',
  'git@h:a\rb',
  'git@h:a b',
  'git@h:a\nb',
  'git@h:repo.git#v\r1',
  // registry, logging and XAA normalization
  'https://example.com/mcp/?token=secret',
  'https://example.com/mcp//',
  'https://example.com/mcp///?x=1#frag',
  'https://example.com/?',
  'https://EXAMPLE.com:443/mcp/',
  'https://example.com/a/../b/',
  'sse://x/',
  'a:',
  'a:/',
  'a://',
  'a:///',
  'https://idp.example.com/',
  'https://IDP.example.com/tenant/',
  'https://IDP.example.com/tenant///',
  'https://idp.example.com/tenant/v2.0',
  'https://idp.example.com:443/',
  'https://IDP.example.com:8443/x/',
  'custom://IDP.Example/x/',
  'custom://IDP.Example:99/x//',
  'idp.example.com/',
  'idp.example.com//',
  'mailto:IDP@x/',
  'https://login.microsoftonline.com/tenant/v2.0',
  'https://idp.example.com/?q=1',
  'https://idp.example.com/#f',
  'https://idp.example.com/a?q=1/',
  'file:///a/b/',
  // manual OAuth callback
  `${CALLBACK}?code=abc&state=state-1`,
  `${CALLBACK}?code=abc&state=state-1&iss=https%3A%2F%2Fissuer.example`,
  `${CALLBACK}?code=abc`,
  `${CALLBACK}?state=state-1`,
  `${CALLBACK}?code=abc&state=wrong`,
  `${CALLBACK}?error=access_denied&error_description=nope`,
  `${CALLBACK}?error=access_denied`,
  `${CALLBACK}?error=&code=a+b%20c&state=state-1`,
  `${CALLBACK}?code=&state=state-1#code=abc`,
  `${CALLBACK}?code=%20&state=state-1`,
  `${CALLBACK}?code=x&code=y&state=state-1`,
  `${CALLBACK}?state=state-1&state=other&code=x`,
  `${CALLBACK}?code=x&state=state-1&error=e`,
  `${CALLBACK}?Code=x&state=state-1`,
  `${CALLBACK}?code=%FF&state=state-1`,
  `${CALLBACK}?c%6fde=x&state=state-1`,
  `${CALLBACK}?code=x&state=state%2D1`,
  `${CALLBACK}?code=x;state=state-1`,
  `${CALLBACK}?code=x&state=state-1&error_description=only`,
  `${CALLBACK}#code=x&state=state-1`,
  `  ${CALLBACK}?code=x&state=state-1  `,
  `${CALLBACK}?code=x&state=state-1\n`,
  `${CALLBACK}?code=%E4%B8%AD&state=state-1`,
  `${CALLBACK}?code=x&&state=state-1&=`,
  'not a url?code=x&state=state-1',
  'myapp:/callback?code=x&state=state-1',
]

const out = process.argv[2]
if (!out) {
  console.error('usage: j6b_url_sites_oracle.mjs <out.jsonl>')
  process.exit(2)
}

const j5 = fileURLToPath(
  new URL('../web-fetch-url-2.1.88/cases.jsonl', import.meta.url),
)
const fromJ5 = readFileSync(j5, 'utf8')
  .split('\n')
  .filter(Boolean)
  .map(line => JSON.parse(line))
  .filter(row => row.k === 'u')
  .map(row => row.u)
  .filter((_, index) => index % 4 === 0)

const seen = new Set()
const inputs = []
for (const input of [...HANDWRITTEN, ...fromJ5]) {
  if (!seen.has(input)) {
    seen.add(input)
    inputs.push(input)
  }
}

const lines = inputs.map(u => {
  const row = {
    u,
    bp: NO_PROXY_PATTERNS.map(pattern => shouldBypassProxy(u, pattern)),
    br: (() => {
      try {
        validateUrl(u)
        return true
      } catch {
        return false
      }
    })(),
    th: extractHost(u),
    hg: extractHostFromSource({ source: 'git', url: u }),
    hu: extractHostFromSource({ source: 'url', url: u }),
    rc: redactUrlCredentials(u),
    fp: [isFirstPartyAnthropicBaseUrl(u, false), isFirstPartyAnthropicBaseUrl(u, true)],
    gu: (() => {
      try {
        return validateGitUrl(u) === u
      } catch (error) {
        if (error.message !== `Invalid git URL: ${u}`) throw error
        return false
      }
    })(),
    nr: normalizeRegistryUrl(u) ?? null,
    ls: getLoggingSafeMcpBaseUrl({ type: 'http', url: u }) ?? null,
    nx: normalizeXaaUrl(u),
    ik: issuerKey(u),
    mc: manualCallback(u, 'state-1'),
  }
  const pm = parseMarketplaceUrlInput(u)
  if (pm !== undefined) row.pm = pm
  return JSON.stringify(row)
})

writeFileSync(out, lines.join('\n') + '\n')
console.error(`wrote ${lines.length} lines to ${out}`)
