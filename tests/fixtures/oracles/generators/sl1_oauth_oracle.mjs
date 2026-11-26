// SL-1 expected values: CC 2.1.88 `services/oauth/client.ts:46-105`
// `buildAuthUrl` (URL + URLSearchParams.append) with fixed inputs, and
// `services/oauth/crypto.ts` base64URLEncode / generateCodeChallenge on a fixed
// 32-byte buffer. Run under Node and Bun; both printed the same lines, which
// are `../sl1-oauth-2.1.88/cases.jsonl`.
const cfg = {
  CLAUDE_AI_AUTHORIZE_URL: 'https://claude.com/cai/oauth/authorize',
  CONSOLE_AUTHORIZE_URL: 'https://platform.claude.com/oauth/authorize',
  CLIENT_ID: '9d1c250a-e61b-44d9-88ed-5944d1962f5e',
  MANUAL_REDIRECT_URL: 'https://platform.claude.com/oauth/code/callback',
}
const CLAUDE_AI_INFERENCE_SCOPE = 'user:inference'
const ALL = Array.from(new Set(['org:create_api_key', 'user:profile', 'user:profile', 'user:inference', 'user:sessions:claude_code', 'user:mcp_servers', 'user:file_upload']))
function build({ codeChallenge, state, port, isManual, loginWithClaudeAi, inferenceOnly, orgUUID, loginHint, loginMethod }) {
  const u = new URL(loginWithClaudeAi ? cfg.CLAUDE_AI_AUTHORIZE_URL : cfg.CONSOLE_AUTHORIZE_URL)
  u.searchParams.append('code', 'true')
  u.searchParams.append('client_id', cfg.CLIENT_ID)
  u.searchParams.append('response_type', 'code')
  u.searchParams.append('redirect_uri', isManual ? cfg.MANUAL_REDIRECT_URL : `http://localhost:${port}/callback`)
  u.searchParams.append('scope', (inferenceOnly ? [CLAUDE_AI_INFERENCE_SCOPE] : ALL).join(' '))
  u.searchParams.append('code_challenge', codeChallenge)
  u.searchParams.append('code_challenge_method', 'S256')
  u.searchParams.append('state', state)
  if (orgUUID) u.searchParams.append('orgUUID', orgUUID)
  if (loginHint) u.searchParams.append('login_hint', loginHint)
  if (loginMethod) u.searchParams.append('login_method', loginMethod)
  return u.toString()
}
const cases = [
  { codeChallenge: 'Ab-_9', state: 'St~.x', port: 54321, isManual: false, loginWithClaudeAi: true },
  { codeChallenge: 'c', state: 's', port: 1, isManual: true, loginWithClaudeAi: false, inferenceOnly: true },
  { codeChallenge: 'c', state: 's', port: 8080, isManual: false, loginWithClaudeAi: false, orgUUID: 'org-1', loginHint: 'a+b c@x.com/é', loginMethod: 'sso' },
  { codeChallenge: 'c', state: 's', port: 8080, isManual: false, orgUUID: '', loginHint: '', loginMethod: '' },
]
for (const c of cases) console.log(JSON.stringify({ input: c, url: build(c) }))
// URLSearchParams.append re-serializes a query the base already has (an ant
// local config base may carry one).
for (const base of ['http://localhost:4000?x=a%20b~/oauth/authorize', 'http://localhost:4000/a?k', 'http://localhost:4000/a?', 'http://localhost:4000/a?q=1#frag']) {
  const u = new URL(base)
  u.searchParams.append('code', 'true')
  console.log(JSON.stringify({ base, appended: u.toString() }))
}
// crypto.ts base64URLEncode of a fixed 32-byte buffer and its SHA-256 challenge.
import { createHash } from 'crypto'
const b64url = b => b.toString('base64').replace(/\+/g, '-').replace(/\//g, '_').replace(/=/g, '')
const bytes = Buffer.from(Array.from({ length: 32 }, (_, i) => (i * 37 + 251) % 256))
const verifier = b64url(bytes)
console.log(JSON.stringify({ bytes: [...bytes], verifier, challenge: b64url(createHash('sha256').update(verifier).digest()) }))
