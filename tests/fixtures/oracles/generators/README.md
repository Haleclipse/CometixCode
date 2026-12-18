# Bash permission oracle: corpus generators and CC harness

Generators for the corpora the T10a batches compare against CC 2.1.88
(`docs/BASH_LEGACY_GATE_T10.md`, `docs/BASH_PARSER_DIVERGENCE.md`), and the
harness that runs CC's own `hasPermissionsToUseTool(BashTool, { command })` on
them. Only the generators are kept here; the corpora are rebuilt on demand.

## Prerequisites

- `../rebuild` next to this checkout: the CC 2.1.88 source tree (`src/`) with
  its `node_modules` (TypeScript 5.9.3 for the `.tsx` transpile, shell-quote
  1.8.3). Another location can be given with `CC_REBUILD_ROOT`.
- Node 24.12 and Bun 1.4.2. Expected values are taken under both; they have
  agreed on every cell so far (see the documents above for the known
  exceptions on deep nesting, where Node's stack runs out first).
- Python 3.

## Corpora

| File | Command | Count | Check |
|---|---|---|---|
| T10a-3 permission corpus | `node t10a3_permission_corpus.js <out.jsonl>` | 42,530 | SHA-256 `39c4229d92c63a83841db974291c3b2b0c329d530a238403a11fc269bf3d60f2` |
| (a) hand-written | `python3 -I t10a6_corpus.py <dir>` writes `a.jsonl` | 491 | SHA-256 `1ea29f34bfc7a39cb2c04031b1d9f181e02079e2e5eab4187774c8e22da2eb02` |
| (c) abort shapes | same run, `c.jsonl` | 957 | SHA-256 `ddc2e9d0dde3c17eb3fc4330af442cb9c3cc23860278548c54e99d57a9d9ec49` |
| 40,000 (seed 0x844) | same run, `k40.jsonl` | 40,000 | SHA-256 `86e1d823ba9d7e15ed7327a440b9b50d1cddd2e5db507c37db4babee3c6c857a` |
| (b) 1,000,000 (seed 0xB4516A) | add `--with-b`, `b.jsonl` | 1,000,000 | 6a fixture rows (below) |
| T10a-7 many-`#` corpus | `python3 -I t10a7_hash_corpus.py <out.jsonl>` | 201,000 | SHA-256 `01ddb4cb52f84c440610a22e952fd1ac298af43a1e98f513b3165639765eaa3f` |
| T10b-1 heredoc corpus | `python3 -I t10b1_heredoc_corpus.py <out.jsonl>` | 200,000 | SHA-256 `4a7ffe79dcdd7dccc08eb5f914bd6a7c96ee1fb5189a6820f1d5aeede01c91e9` |
| T10b-2 security corpus | `python3 -I t10b2_security_corpus.py <out.jsonl>` | 333,724 | SHA-256 `fb5744f8b7ba845ec87b6e7cc7e10e33811143554171b1454e5bd3269bdf1421` |
| PS-1 PowerShell security corpus | `python3 -I ps1_security_corpus.py <out.jsonl>` | 36,342 | SHA-256 `dbe663b5bbfe2320b034110bb127a58eac81e0f1896bed984cad12243de4a811` |
| PS-1 witness class | same, with `--witnesses` | 12 | SHA-256 `7a1cb9d62858a07c385da09970acbd6d76819787e4a2ed7f90234ba896b78dd2` |
| PS-1 synthetic pwsh records | `python3 -I ps1_synthetic_records.py <out.jsonl>` | 22 | SHA-256 `6991a68cfe4fa5757fd66fba2c011148453f312bede6bcd785f7d52847a83c57` |

- `t10a3_permission_corpus.js` is the T10a-3 generator: the 294 hand-written
  inputs of `handwritten.js`, then mulberry32 streams seeded 0xc0de5 (30,000
  `commands.ts`-shaped commands), 0x5ed (10,000 sed commands) and 0x7104a3
  (10,000 random strings), deduplicated in that order. Output lines are
  `{"s": command}`.
- `t10a6_corpus.py` executes the three python blocks of
  `docs/BASH_PARSER_DIVERGENCE.md` (`gen_c40k`, `gen_b`, `SHAPES`) as written
  there. (a) is the first 485 rows of
  `../bash-parser-2.1.88/trees.jsonl` with the six D1 inputs inserted at
  indices 454, 455, 456, 458, 459 and 460. Output lines are JSON strings.
- Cross-checks against the fixtures: the 40,000 set holds 255 of the 2,590
  rows of `../bash-ast-2.1.88/parse-for-security.jsonl` (its every-200th
  sample plus covering rows), (a) all 491; per `BASH_PARSER_DIVERGENCE.md`
  §10.4, (b) and (c) hold 2,622 of the 2,625 rows of
  `../bash-parser-2.1.88/trees.jsonl` after (a). The T10a-3/T10a-4 sample
  commands quoted in `docs/BASH_LEGACY_GATE_T10.md` (for example
  `'rm' & r\m |& cd [a] <<< 2`, `sed;;find "a\"b" ' & 'rm'`,
  `xargs;;ls \(`) are in the 42,530.
- The T10a-7 run used the union of the 42,530, (a) and the 40,000 set:
  82,675 commands (331 shared), in that order.
- `t10a7_hash_corpus.py` is the corpus of the linear comment chain (T10a-7):
  eight classes, each from its own mulberry32 stream (seeds 0x7a7c1 to
  0x7a7c8, listed in its docstring), drawn until the class has its count of
  commands not seen before. Every class is dense in `#`: random tokens
  (quotes, `$`, parentheses, operators, newlines, backslashes, backticks,
  heredoc pieces), commands with `#` mid-word, at a word start, quoted and
  after `$`, heredoc bodies with `#` comment lines, `#` in quotes, `$'…'`,
  newlines mixed with `#`, the `[a] a#b ||` class, and 400 commands over
  `MAX_COMMAND_LENGTH` (no tree). Output lines are JSON strings
  (`ensure_ascii=False`). The comparison ran on the 82,675 above followed by
  this corpus, deduplicated in that order: 283,384 commands (291 shared).
- `t10b1_heredoc_corpus.py` is the corpus of the `heredoc.ts` port (T10b-1):
  three classes from `random.Random` seeds 0xb1001 to 0xb1003 (structured
  heredoc commands, token soup, large bodies), listed in its docstring.
  Output lines are JSON strings (`ensure_ascii=False`; NEL is written raw, so
  split such files on `\n` only, not with `str.splitlines`). The heredoc
  oracle ran on every `<<` command of the 42,530, (a), the 40,000, (c), (b)
  and the T10a-7 corpus (236,820), followed by this corpus, deduplicated in
  that order: 436,394 commands. The permission comparison ran on the 82,675
  followed by those: 512,672 commands.
- `t10b2_security_corpus.py` is the corpus of the `bashSecurity.ts` port
  (T10b-2): one class per validator family, seeds 0xb2000 plus the class's
  index, listed in its docstring; classes that run out of new commands stop
  short of their count (333,724 in all). The validator oracle ran on the
  82,675 followed by this corpus, (c), the T10a-7 corpus, the T10b-1 corpus
  and (b), deduplicated in that order: 1,814,615 commands. The permission
  comparison ran on the 82,675 followed by this corpus: 416,146 commands.
- `ps1_security_corpus.py` is the corpus of the `powershellSecurity.ts` port
  (PS-1, `docs/POWERSHELL_PERMISSIONS_PS.md`): the hand-written seeds of 25
  classes (one per check, plus benign commands), 13 commands around the
  4,500-byte parse limit, then per class `random.Random(0x951000 + index)`
  draws of a seed under one to three transforms (case, dash variants, `/`,
  backticks, colon binding, aliases, module qualifiers, wrappers, quoted
  names, whitespace, parameter abbreviation, path prefixes), and 6,000
  commands joining two to four of them (seed 0x951FFF). `--witnesses` writes
  the hand-written commands for the mutations nothing above tells apart.
  The oracle ran on the corpus, then the witness class, then the synthetic
  records: 36,376 commands.
- `ps1_synthetic_records.py` writes `ps_raw_record.mjs` records pwsh never
  produced (non-zero exits, a signal, a double timeout, empty or whitespace
  output, invalid JSON, a valid parse wrapped in BOM, NEL, U+2028 or NBSP),
  for what CC does with an execa result.
- `ps1_fixture_pick.py` picks `../powershell-security-2.1.88/security.jsonl`
  from a run; `ps1_mutation_witnesses.jsonl` lists the corpus commands it adds
  for mutations its sample missed (`{"m", "s"}`, from the PS-1 mutation runs).
- `ps2_permission_cases.py` writes the 78 hand-written cases of the
  `powershellToolHasPermission` port (PS-2), a few per decision, with session
  rules and a mode; `ps2_fixture_build.py` joins `ps_cases_driver.mjs` output
  with the recordings of the cases' trimmed commands into
  `../powershell-permissions-2.1.88/cases.jsonl`. The PowerShell tool is off
  by default in CC 2.1.88, so its batches take this lighter bar (no corpus or
  mutation runs); Bash does not.
- `j2a_number_oracle.mjs` prints the expected values for the J2a batch
  (`docs/JS_BUILTINS_CONSOLIDATION.md`): the `parseInt` / `Number` call sites
  moved onto `string_utils`, each transcribed from its CC function. It needs
  no harness; run it under Node and Bun and compare the two outputs.
- `j2b_number_oracle.mjs` does the same for J2b (the whole-string `parseInt`
  / `parseFloat` / `Number` sites, including the `parseFloat` corpus behind
  `js_parse_float`). Lines marked `D9` are CC values Cometix replaces with the
  default. The elicitation lines load zod v4 from `../rebuild/node_modules`
  (or `CC_REBUILD_ROOT`). The two outputs differ in one line only, `tasks
  readdir order`: Node's readdir sorts the names (libuv scandir), Bun's
  returns directory order; the Rust port follows Node.
- `j3_replace_oracle.mjs <out.jsonl>` writes the J3 corpus,
  `../js-replace/cases.jsonl`: String.prototype `replace` / `replaceAll` with a
  string replaceValue, string and regex search, from a mulberry32 stream
  (seed 0x13e9). 11,884 cases (116 whose result holds a lone surrogate are
  skipped), SHA-256
  `f10135c8d156cdbe7e5d10139aed46e309b849777428f1cdcc5998048e5e4648`, identical
  under Node and Bun.
- `j3b_sed_oracle.mjs <out.jsonl> [count] [seed]` runs CC's
  `applySedSubstitution` (copied verbatim) on 50 hand-written and random sed
  infos and contents; a result with a lone surrogate is recorded after
  `toWellFormed()`. The defaults (12,000, seed 0x5ed3b) write
  `../sed-substitution-2.1.88/cases.jsonl`: 12,050 cases, SHA-256
  `59ae7e09f47d0949d6edcc1ec470c1f3a4bf12f1e53a82a498f5680fa18aaac4`, identical
  under Node 24 and Bun (Node 22 differs on four hand-written ES2025 cases:
  repeated group names and modifier groups). J3b also ran 1,000,050 cases
  (count 1000000, seed 0xb16b5ed) through a temporary local test; the regress
  compliance batch reran them on the regress fork and all of them matched.
- `j5_url_oracle.mjs <out.jsonl> [count] [seed]` records, for hand-written and
  random URLs, CC's `new URL` fields, zod v4's `z.string().url()` value, and
  the WebFetch helpers on them (`isPreapprovedHost` imported from
  `../rebuild/src`; `isPreapprovedUrl`, `validateURL`, `isPermittedRedirect`,
  the http→https upgrade and the redirect join copied verbatim); then a
  redirect record for every hand-written URL and every fourth random one. The
  defaults (6,000, seed 0x1a5e5) write `../web-fetch-url-2.1.88/cases.jsonl`:
  7,794 lines (6,147 URLs, 1,647 redirects), SHA-256
  `bcd87d3f83519d5fec175c0f5aa0bdefb3246654e021f6da7a27f79523a8ea8d`, under
  Node 24. Bun differs on 9 lines, all one WebKit departure from the URL
  Standard: a `/` path added to a non-special URL with a host and an empty
  path (two of them are redirects whose base has such a path). The expected
  values follow Node, whose parser is ada 3.3.0, the release `ada-url` pins.
  J5 also ran 1,250,294 lines (count 1000000, seed 0xb16a5e5) through a
  temporary local test; there Bun differs on 1,446 lines, adding two more
  classes (`[::1:]` accepted; an empty location against a base with an empty
  query).
- `j6b_url_sites_oracle.mjs <out.jsonl>` records, for every fourth URL of the
  J5 fixture plus hand-written inputs aimed at each function, the CC `new URL`
  sites J6b moved to ada (13 functions copied verbatim; `process.env` reads
  become parameters, and the manual OAuth callback is lifted out of its
  closure). It writes `../j6b-url-sites-2.1.88/cases.jsonl`: 1,670 lines,
  SHA-256 `f22b7db8267e033fbe990bbe6d6c2612a5d833d32f86e0b0f3f7c6617780aa69`,
  under Node 24. Bun differs on 38 lines: 36 where `issuerKey`'s
  `u.host = ''` gives a hostless non-special URL (`a:/`) an empty host
  (`a:///`) and Node leaves it, and 2 of the J5 class (a `/` path added to a
  non-special URL with a host and an empty path). The expected values follow
  Node.
- `shell_rule_matching_oracle.mjs <out.jsonl> [count] [seed]` runs CC's
  `permissionRuleExtractPrefix`, `hasWildcards`, `matchWildcardPattern` and
  `parsePermissionRule` (`utils/permissions/shellRuleMatching.ts`, statements
  copied unchanged) on hand-written rules and matches and on a mulberry32
  stream of patterns (backslash runs, the optional trailing ` *`, astral and
  titlecase case pairs), with commands built from each pattern so that about
  half of them match; both case modes. The defaults (20,000, seed 0x5e11)
  write `../shell-rule-matching-2.1.88/cases.jsonl`: 25,116 lines (5,023 rule
  parses, 20,093 matches of which 9,568 hit; in 1,176 patterns three or more
  backslashes precede a `*`, in 529 exactly two, and 1,994 take the optional
  tail by CC's own test), SHA-256
  `aaff8c77b10fbf3020f2ddc6fd31c382ed422c52a9732e162307983c8c9cb98b`,
  identical under Node 24 and Bun. Every string is checked to be well-formed
  UTF-16, so the Rust `&str` holds it unchanged. Characters whose case
  mapping Unicode 16 or 17 added are left out: Node 24 (16.0) and Bun (15.1)
  disagree on them, and regress's tables are 17.0.
- `hook_input_key_order_oracle.mjs` prints the key order of the SubagentStop,
  SubagentStart, SessionStart and Stop hook inputs (literals copied from
  `utils/hooks.ts`) with and without a main-thread agent type: the agent keys
  a literal assigns after the `createBaseHookInput` spread keep the base's
  slots. Identical under Node 24 and Bun; the expected orders are written out
  in `services::hooks` tests (`hook_inputs_keep_the_official_agent_key_slots`).

## Harness

`harness/` loads `../rebuild/src` under Node with module hooks and under Bun
with a preload plugin, as `docs/BASH_PARSER_DIVERGENCE.md` §9.4 and §10.4
describe: `src/…` resolved from the root, `.js` imports to `.ts`/`.tsx`,
`bun:bundle`'s `feature()` from `CC_FEATURES` (Node; Bun takes `--feature`),
`.tsx` through TypeScript's `transpileModule`, the parser's 50 ms deadline set
to `Infinity`, and a lazy `isReplBridgeActive` export for `bootstrap/state.ts`.
`CC_PATCH=dev` applies the Rust port's deviations (D1, D3, `MAX_TREE_DEPTH`) for
the parser and walk oracles.

The Node hooks are synchronous (`module.registerHooks`) and give each CC
module that calls `require` one from `createRequire`, so the feature-gated
`feature('X') ? require('./x.js') : null` loads work under Node too; Node
refuses `require` of an ES module inside an import cycle, which Bun's bundle
allows, and such a `require` gets the module on first use. The Bun plugin's
load callback is synchronous for the same `require`. With the auto mode's
feature on, `CC_CLASSIFIER=block` makes `classifyYoloAction` block every
action without a request, and the generated stub `utils/protectedNamespace.ts`
gets a `checkProtectedNamespace` returning `false` (only auto mode's
telemetry reads it, under `USER_TYPE=ant`).

- `run_perm.sh <node|bun> <ext|int> <in.jsonl> <out.jsonl> [jobs]`: the full
  flow, 15 cells per command: rule sets none, deny `rm:*`, ask `git push:*`,
  allow `echo:*`, and the seven T10a-3 corpus rules, each in
  bypassPermissions, default and acceptEdits mode. Input lines are JSON
  strings; for the 42,530 file, `python3 -I -c 'import json,sys;[print(json.dumps(json.loads(l)["s"])) for l in sys.stdin]'`
  converts its `{"s": …}` lines. `int` turns on
  `TREE_SITTER_BASH` and sets `USER_TYPE=ant` after import; `SANDBOX=1`
  enables sandboxing with `autoAllowBashIfSandboxed` (it uses the system
  `rg` through `USE_BUILTIN_RIPGREP=0`). The working and home directories
  are temporary and removed at exit.
- `cases_driver.mjs <in.jsonl> <out.jsonl>`: one case per line,
  `{"c": command, "r": [[behavior, rule content], ...], "h": headless}`
  (`h` optional: `shouldAvoidPermissionPrompts`), in the modes `CC_MODES`
  lists (default bypassPermissions, default, acceptEdits). Run it as
  `perm_driver.mjs` is run in `run_perm.sh`, from a project directory with a
  `.claude/settings.json`. For auto mode turn on `TRANSCRIPT_CLASSIFIER`
  (`CC_FEATURES` for Node, `--feature` for Bun) and set `CC_CLASSIFIER=block`,
  as the Rust tests force the classifier with
  `COMETIX_AUTO_CLASSIFIER_FORCE=block`.
- `heredoc_driver.mjs <in.jsonl> <out.jsonl>`: per command (JSON string
  lines), `extractHeredocs` in both modes, `containsHeredoc`, and the
  `consumers.jsonl` fields of its `commands.ts` callers, salts written as
  `<salt>`. Run it as `node --import ./register.mjs
  --experimental-transform-types heredoc_driver.mjs …` or `bun --preload
  ./bun_preload.ts heredoc_driver.mjs …`; it needs no project directory.
  `../heredoc-2.1.88/extract.jsonl` is a pick of its rows.
- `collapse_driver.mjs <in.jsonl> <out.jsonl>`: per command (JSON string
  lines), `BashTool.tsx`'s `isSearchOrReadBashCommand` (`sr`, as
  `[isSearch, isRead, isList]`), `isSilentBashCommand` (`silent`) and
  `isAutobackgroundingAllowed` (`auto`). The module imports the whole tool
  UI, so the driver takes the functions and their command sets verbatim from
  the file, transpiles them with the tree's `typescript`, and runs them on the
  real `commands.ts` splitters. Run it as `heredoc_driver.mjs` is run;
  `../bash-collapse-2.1.88/cases.jsonl` is its output for the commands of
  `in.jsonl` there followed by the `s` of
  `../bash-commands-2.1.88/consumers.jsonl`, each command once (798 rows;
  Node 24.12 and Bun 1.4.2 agree).
- `security_driver.mjs <in.jsonl> <out.jsonl> [start] [end]`: per command,
  `[sync, async]` of `bashCommandIsSafe_DEPRECATED` and
  `bashCommandIsSafeAsync_DEPRECATED`, each `[behavior, message,
  isBashSecurityCheckForMisparsing]`. The async one takes CC's parser only
  with `TREE_SITTER_BASH` (`CC_FEATURES` for Node, `--feature` for Bun);
  `CC_PATCH=dev` applies the Rust parser deviations, as the internal build's
  expected values need. `../bash-security-2.1.88/security.jsonl` is a pick of
  its rows.
- `ps_raw_record.mjs <in.jsonl> <out-dir> [jobs] [pwsh]` records pwsh's raw
  parse output per command, spawning it as CC's `parsePowerShellCommandImpl`
  does (`-NoProfile -NonInteractive -NoLogo -EncodedCommand`, the script built
  from `PARSE_SCRIPT_BODY` read out of CC's `parser.ts`), in resumable chunks
  of 500. Each worker gets its own `XDG_CACHE_HOME`: concurrent pwsh processes
  writing the shared multicore-JIT profile in `~/.cache/powershell` corrupted
  it once, after which every pwsh start died with "Stack overflow.". Non-zero
  exits are retried (the script always exits 0, so they are pwsh failing to
  start). Records are `{"s", "stdout", "stderr", "exitCode", "timedOut"}`, or
  `{"s", "skip": true}` over CC's 4,500-byte limit.
- `ps_security_driver.mjs <raw.jsonl> <out.jsonl>`, run with
  `CC_PWSH_REPLAY=1`: per record, `[parsed, safety]` of CC's
  `parsePowerShellCommand` (as JSON) and `powershellCommandIsSafe`
  (`[behavior, message]`). `CC_PWSH_REPLAY=1` replaces `parser.ts`'s `execa`
  and `getCachedPowerShellPath` (patches.mjs): the command is decoded from
  the `-EncodedCommand` argument and answered from the recording with execa's
  `stripFinalNewline`, so the rest of CC's parse path runs as is. Run it like
  `heredoc_driver.mjs`. The Rust side replays the same recordings through
  `utils/powershell/parser.rs` `pwsh_replay` (test builds only).
- `ps_cases_driver.mjs <cases.jsonl> <raw.jsonl> <out.jsonl>`, run with
  `CC_PWSH_REPLAY=1` from the directory the cases' paths are relative to:
  per case (`{"c", "r": [[behavior, content], ...], "m": mode}`, session
  rules), CC's `powershellToolHasPermission` summarized as `[behavior, reason,
  message, suggestions, blockedPath, updatedInput]`, the cwd written
  `<cwd>`. Give `--import` and `--preload` absolute paths, since the working
  directory is the cases'.
- Labels are `behavior:decisionReason.type`, with `:mode` for mode reasons and
  `:approvable=<classifierApprovable>` for safety checks; the Rust probes
  print the same labels.

## Bash execution audit

`audit_bash_exec.py <in.jsonl> <out.jsonl> [--bash PATH] [--jobs N] [--timeout S]`
runs each command (JSON string lines) in bash against logging stubs, to see
which commands bash would actually start. macOS only: every run is wrapped in
`sandbox-exec` with a profile that refuses file writes outside the run
directory and refuses to exec anything but bash and the stubs.

- PATH holds only stubs, one per external command name the corpora use; each
  appends its argv to a log in one write and exits with the run's status.
  Builtins run as usual, inside a new directory per run (cwd, HOME, TMPDIR),
  removed afterwards.
- Every command runs twice: stubs and unknown commands
  (`command_not_found_handle`, through `BASH_ENV`) succeed in the first run
  and fail in the second, so both branches of `&&` and `||` are seen. A
  wall-clock limit kills loops (`while true`); this is an audit tool, not a
  test. `bash -n` is also recorded.
- `rm` and `git_push` in the output say whether a logged call resolves to
  that command, after the wrappers timeout, nohup, nice, stdbuf, env, sudo
  and xargs. Background jobs that close or redirect their output can still
  be running when the log is read, so a second run of the same input can
  see a few more calls.
- Requires bash at `/usr/local/bin/bash` (bash 5.3.20 for T10a-7) unless
  `--bash` says otherwise. T10a-7 ran it over the 23,147 commands its
  segment rules made stricter; the results are in
  `docs/BASH_LEGACY_GATE_T10.md` ("已在 T10a-7 修复").
