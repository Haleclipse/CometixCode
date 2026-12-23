# CometixCode task runner.
#
# Tests run under `cargo nextest`, which gives each test its own process.
# Measured on one commit, no test-code changes:
#
#   cargo test --lib                        530 failed   15s
#   cargo test --lib + the env pinning      522 failed   15s
#   cargo nextest run --lib                  23 failed  132s
#   just test                                19 failed  129s
#
# Nearly all of it is nextest: inside one process 164 files call `set_var` and
# 200 share `TEST_ENV_LOCK`, where one panic while holding it poisons the lock
# for every later test that unwraps it. Pinning the environment cannot fix
# tests stepping on each other; separate processes can. The cost is ~8x wall
# clock, which is worth it for a result you can act on.
#
# The env pinning below is worth the remaining handful, in both directions:
#   CLAUDE_CONFIG_DIR  redirects the settings root AND ~/.claude.json
#                      (utils/config.rs:119-120), so tests stop asserting
#                      against the developer's own config.
#   privacy vars       gate analytics, which decides whether growthbook
#                      features are read at all (services/analytics/config.rs:6).
#                      A dev shell exporting CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC
#                      turned those tests into no-ops that passed for the wrong
#                      reason.
#   CLAUDE_BASH_MAINTAIN_PROJECT_WORKING_DIR
#                      short-circuits `reset_cwd_if_outside_project`
#                      (bash_tool/utils.rs:184) to always report the project
#                      root, whatever the shell actually did. A dev shell
#                      exporting it made `foreground_shell_reports_persistent_
#                      physical_cwd` fail against correct product behaviour —
#                      it read as a cwd bug for as long as it was in the
#                      known-failures list.
# It is recipe-scoped, so `cargo run` still uses the real config.
#
# What the pinning does NOT cover: `projectSettings`. Settings merge from five
# sources (utils/settings/mod.rs:1-8) and CLAUDE_CONFIG_DIR only moves the USER
# one. `projectSettings` is `${cwd}/.claude/settings.json`, rooted at
# `get_original_cwd()` — process state, not an env var, so no recipe can pin it.
# A test that reads settings therefore reads THIS repository's
# `.claude/settings.json`, which configures hooks; that is how a
# `UserPromptSubmit` assertion in process_user_input silently picked up the
# repo's own Trellis hook and failed. Tests that care must pin it themselves
# with `bootstrap::state::set_original_cwd(...)` plus a Drop guard that restores
# it — point it at the run's copy of the hook-free fixture (below).
# `IsolatedProjectSettings` is the reference guard.
#
# The project is a per-run copy of the tracked `tests/fixtures/isolated-project`
# under the system temp directory, never the tracked directory itself.
# Memory discovery walks every ancestor of the project for `CLAUDE.md`,
# `.claude/CLAUDE.md` and `.claude/rules/` (as CC does), and the tracked
# fixture sits inside this repository inside the home directory: tests read
# ~/.claude/CLAUDE.md, ../CLAUDE.md, ./CLAUDE.md and ./.claude/rules/*.md as
# project memory. The temp directory has no such ancestors. It is
# canonicalized because macOS's /var is a symlink to /private/var, and the
# trust key `_prep` writes must be the path the pin resolves to (Windows'
# `\\?\` prefix is dropped for the same reason). An empty `TMPDIR` falls back
# to `/tmp`, as an unset one does, instead of resolving to this repository.
# `set lazy` keeps a `TMPDIR` that cannot be resolved from failing the recipes
# that never use the project (`check`, `fmt`, `clippy`, and any imported
# recipes, which the setting covers too); it needs just 1.48.0 or later
# (added in 1.47.0, stable from 1.48.0).
#
# Mutable harness state lives under `target/test-home`, so a clean checkout has
# every immutable input and `cargo clean` reliably resets generated state. Each
# `just` invocation gets its own directory there (`uuid()` is evaluated once
# per invocation and handed to `_prep`): with one shared directory, `_prep` in
# a second concurrent `just t` deleted the config home the first run was
# still reading. CC
# puts BOTH the settings root and the global config file under CLAUDE_CONFIG_DIR when it is set
# (utils/env.ts:25
# `join(process.env.CLAUDE_CONFIG_DIR || homedir(), '.claude.json')`), even
# though ~/.claude.json is a sibling of ~/.claude/ by default — so one variable
# really does cover both.

set lazy

# Optional extra recipes. The import is optional: where the file is absent
# those recipes simply do not exist. A recipe that needs only what this tree
# holds belongs here instead.
import? 'scripts/source-only.just'

home    := justfile_directory() / "target/test-home" / uuid()
tmpdir  := if env("TMPDIR", "") == "" { "/tmp" } else { env("TMPDIR") }
project := trim_start_match(canonicalize(tmpdir), '\\?\') / "cometix-test-project-" + uuid()
# The run's own temp root: on Unix tests get it as `TMPDIR`
# (`std::env::temp_dir()`, Node's `os.tmpdir()`) and as `CLAUDE_CODE_TMPDIR`
# (the `claude-<uid>` project temp dirs, `/tmp` by default), so what they leave
# behind — tens of entries a run — goes with it when `_prep` clears roots a day
# old. On Windows both temp dir readers take TEMP/TMP instead and only the
# `claude` subtree moves. It sits under the host temp directory as given, not canonicalized: on macOS that is
# the `/var` symlink into `/private/var`, the shape the path tests resolve.
# The project copy stays beside it rather than in it: memory discovery walks
# every ancestor of the project, and the root fills with the tests' fixtures.
# `_prep` touches only its own prefixes, so entries earlier runs left directly
# in the host temp directory are not cleared.
# The name is short because Unix socket paths are capped near 104 bytes on
# macOS and tests bind sockets in it (`utils/proxy.rs`): with the host temp
# directory there, a socket directly in the root has about 28 bytes for its
# name. Eight hex digits of a uuid tell the few concurrent runs apart, and
# `_prep`'s mkdir fails on a clash.
scratch := trim_end_match(tmpdir, "/") / "cometix-test-run-" + replace_regex(uuid(), "-.*", "")

# A fixed mock identity in the scratch home. Credentials are a FILE
# (`.cometix-credentials.json` under get_config_home, i.e. under
# CLAUDE_CONFIG_DIR — the build's own plaintext store; CC's `.credentials.json`
# only with USE_CLAUDE_CODE_CREDENTIAL_STORES, see `constants/oauth.rs`), and
# on macOS the keychain backend is `#[cfg(all(target_os = "macos", not(test)))]`
# — it does not even compile into the test binary, so `fallback_storage` always
# lands on the plain-text file. One mock file therefore gives every test a
# deterministic logged-in identity on every platform, instead of reading
# whatever the developer happens to be logged into.
#
# Tests that need the LOGGED-OUT case must clear it themselves; that is their
# state to establish, not the harness's default.
#
# The identity is a checked-in synthetic fixture rather than a heredoc, so it
# is visible and reviewable. COMETIX_TEST_PROJECT_DIR closes the projectSettings
# hole described above: `${cwd}/.claude/settings.json` resolves inside the
# run's copy of the hook-free fixture instead of this repository.
#
# Git reads a global config of the run's own and no system config, instead of
# the host's identity, default branch, hooks path, templates and filters; the
# tests that commit set their identity in their own repositories. `_prep`
# writes it to name empty global ignore and attributes files too, since git
# would otherwise fall back to the host's `$XDG_CONFIG_HOME/git/ignore`. The
# file is shared by the whole run: a test that needs global settings sets
# `GIT_CONFIG_GLOBAL` itself. ripgrep does not read `GIT_CONFIG_GLOBAL` — it
# takes the global ignore file from `$HOME/.gitconfig` — so with HOME not
# pinned its global ignore still follows the host.
#
# TERM is the host terminal's otherwise (`xterm-kitty` from a kitty shell),
# and several readers branch on it: `figures` picks its Unicode or fallback
# set (on Windows only a known TERM or WT_SESSION gives Unicode), iocraft's
# hyperlink and kitty-capability probes, terminal detection in
# `utils/env.rs`, and every child process a test spawns. Pinning it to
# `xterm-256color` makes those the same on every host; it changes no
# terminfo, only the variable the test processes see.
iso  := 'CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC= DISABLE_TELEMETRY= NODE_ENV= CLAUDE_BASH_MAINTAIN_PROJECT_WORKING_DIR= COMETIX_TEST_PROJECT_DIR=' + quote(project) + ' TMPDIR=' + quote(scratch) + ' CLAUDE_CODE_TMPDIR=' + quote(scratch) + ' GIT_CONFIG_GLOBAL=' + quote(home / "gitconfig") + ' GIT_CONFIG_NOSYSTEM=1 TERM=xterm-256color'
# Third pinning layer: model/endpoint/auth variables a HOST Claude Code
# session can inject via its --settings env block (a host profile may set
# ANTHROPIC_BASE_URL / ANTHROPIC_AUTH_TOKEN /
# ANTHROPIC_DEFAULT_{OPUS,SONNET,HAIKU}_MODEL / CLAUDE_CLASSIFIER_MODEL, which
# `_like_official` model/auth assertions would then read instead of the
# built-in defaults). These need `env -u`, NOT the `VAR=` empty-string
# form the privacy vars use: the model resolvers take `env::var(..)` without
# an is-empty filter (utils/model/model.rs:24-26), so an empty string would be
# adopted as a model NAME. Tests that need one of these set establish it
# themselves with EnvVarGuard.
#
# The proxy variables are the network fence: they point at a closed loopback
# port (`_prep` checks that it refuses), so a request to a non-loopback host
# from any client that reads them — `utils/proxy.rs`, which sends every scheme
# through the one CC proxy URL, reqwest, git, curl — fails at once instead of
# reaching the host's proxy or the internet. Setting them also keeps reqwest
# from falling back to the host's system proxy. Clients that ignore them are
# not fenced: ones built with `.no_proxy()` (the AWS metadata lookups), DNS
# lookups, ssh, Node's fetch. A test whose subject is a failing API request
# starts its own `test_env::FailingApi`. `NO_PROXY` keeps loopback direct, so
# the local servers tests start are reached as before; CC's axios-style match
# cannot exempt `[::1]` on every port, so a test server listens on 127.0.0.1
# or localhost. Tests that need proxy variables set them. Both audiences have
# run behind a recording proxy with no failure.
#
# cargo runs under the same variables and would fetch a missing crate through
# the fence; the empty `CARGO_HTTP_PROXY` (its `http.proxy`, read before them;
# an empty proxy tells curl to use none) keeps it going direct as before. It
# does not reach a git dependency fetched with `net.git-fetch-with-cli`, whose
# git reads the variables itself — and the run's git config, without the
# host's credential helpers or `url.*.insteadOf`; the lock has no git source.
#
# `CLAUDE_CODE_DISABLE_PRECOMPACT_SKIP` makes the transcript loader read every
# file whole (`sessionStorage.ts:3568-3571`); the large-file reader tests need
# it unset, and the one that wants it sets it.
#
# A remote host sets the two print-session switches:
# `CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS` adds a `session_state_changed` event
# to every print session's stream (`sessionState.ts:127-133`), and
# `CLAUDE_CODE_EXIT_AFTER_STOP_DELAY` shuts a print session down once it has
# been idle that long (`idleTimeout.ts`). `CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION`
# decides prompt suggestions before any setting does (`promptSuggestion.ts:48`).
# `CLAUDE_CODE_RESUME_INTERRUPTED_TURN` makes every print resume of a session
# interrupted on its prompt ask that prompt again (`print.ts:1169-1192`), and
# the resume fixtures' transcripts end on one. `CLAUDE_CODE_DISABLE_CRON`
# turns off the cron tools and every session's scheduler
# (`isKairosCronEnabled`).
# The tests that want any of them set it.
#
# `CLAUDE_CODE_ENTRYPOINT` is what a host Claude Code session exports to its
# children (`cli`), so tests run from inside one saw it and tests run from a
# plain terminal did not — built-in agents, the user agent, the internal CLI
# beta header and the transcript's `entrypoint` all read it. Startup writes
# it (`main.rs#initialize_entrypoint`); a test that needs a value sets it.
#
# `CLAUDE_CODE_EMIT_TOOL_USE_SUMMARIES` turns on a side request after every
# tool batch (`query/config.rs`); a test that wants summaries sets it and
# serves the request from its own fake API.
#
# The provider switches (`CLAUDE_CODE_USE_BEDROCK`/`_VERTEX`/`_FOUNDRY`) move
# every request off the first-party API, and Bedrock's default credential
# chain reaches the instance metadata host directly, past the proxy fence.
# `CLAUDE_CODE_REMOTE` makes `withRetry` retry a 401 or 403 ten times
# (`withRetry.ts:712-717`). `CLAUDE_CODE_OAUTH_TOKEN` would replace the mock
# identity, as would `CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR`;
# `CLAUDE_CODE_OAUTH_REFRESH_TOKEN` turns `claude auth login` into a refresh;
# `ANTHROPIC_UNIX_SOCKET` (a `claude ssh` remote's) passes every
# organization check; `BROWSER` changes the launch an opened OAuth flow
# records. A host Claude Code session also exports switches the port reads
# or will read — `CLAUDE_CODE_SESSION_ID`, `CLAUDE_CODE_SSE_PORT` (a live
# IDE's loopback port, which the fence lets through),
# `CLAUDE_CODE_MESSAGING_SOCKET`, `CLAUDE_CODE_ATTRIBUTION_HEADER`,
# `DISABLE_INSTALLATION_CHECKS`, `ENABLE_CLAUDEAI_MCP_SERVERS` — and
# `RIPGREP_CONFIG_PATH` would feed a host ripgrep config to every search.
# Tests that need any of them set it.
#
# The MCP OAuth tests run the SDK's `auth()` against a loopback stand-in:
# `MCP_OAUTH_CALLBACK_PORT` would fix their callback port (`oauthPort.ts`),
# and an `MCP_OAUTH_CLIENT_METADATA_URL` (`auth.ts:1443-1450`) that is not an
# HTTPS URL with a path fails every registration with
# `invalid_client_metadata` (the SDK's `client/auth.js:222-225`).
#
# Git hooks export the repository they run for: a pre-commit hook gets
# `GIT_INDEX_FILE`, the outer repository's index lock as an absolute path, so
# a `git add` in a test's temp repository would write into that commit; a
# linked worktree's hooks also get `GIT_DIR`. `git -c` hands its settings on
# as `GIT_CONFIG_PARAMETERS`/`GIT_CONFIG_COUNT`, and a commit's hooks carry
# `GIT_AUTHOR_*`/`GIT_COMMITTER_*`. These go, with the other locating
# variables; so do the legacy `GIT_CONFIG` (it would take a test's
# `git config user.email` into the host's file), `GIT_TEMPLATE_DIR` (templates
# and hooks in every `git init`) and the repository format defaults.
#
# nextest's own `NEXTEST_RETRIES` would let a gate pass a test that failed
# and passed on retry, `NEXTEST_PROFILE` would swap the profile in
# `.config/nextest.toml`, and `NEXTEST_NO_TESTS=pass` would let a mistyped
# filter run nothing and exit 0; the recipes run the default profile, once.
#
# `TERM_PROGRAM` names the terminal the recipe runs in. Under Apple Terminal
# a test's Enter would ask macOS whether Shift is held on the real keyboard
# (`utils/modifiers.rs`). A test that needs a terminal sets its own. Under a
# JetBrains IDE's (`TERMINAL_EMULATOR`, `__CFBundleIdentifier`) a mounted REPL
# would look for the plugin in the host's own directories.
#
# The keychain fence: no test may reach the host's macOS keychain, reads
# included (it may hold real Claude credentials). The port's
# `security` calls are compiled out of test builds; `tests/fixtures/fence-bin`
# goes first on PATH as well, so anything else that runs `security` under a
# recipe gets the fence's stand-in, which fails as a missing item does.
unhost := 'env -u COMETIX_TEST_DEFAULT_AUDIENCE -u TERM_PROGRAM -u TERMINAL_EMULATOR -u __CFBundleIdentifier -u CLAUDE_CODE_ENTRYPOINT -u CLAUDE_CODE_EMIT_TOOL_USE_SUMMARIES -u CLAUDE_CODE_USE_BEDROCK -u CLAUDE_CODE_USE_VERTEX -u CLAUDE_CODE_USE_FOUNDRY -u CLAUDE_CODE_REMOTE -u CLAUDE_CODE_OAUTH_TOKEN -u CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR -u CLAUDE_CODE_OAUTH_REFRESH_TOKEN -u ANTHROPIC_UNIX_SOCKET -u BROWSER -u CLAUDE_CODE_SESSION_ID -u CLAUDE_CODE_SSE_PORT -u CLAUDE_CODE_MESSAGING_SOCKET -u CLAUDE_CODE_ATTRIBUTION_HEADER -u DISABLE_INSTALLATION_CHECKS -u DISABLE_AUTOUPDATER -u ENABLE_CLAUDEAI_MCP_SERVERS -u RIPGREP_CONFIG_PATH -u GIT_DIR -u GIT_WORK_TREE -u GIT_INDEX_FILE -u GIT_OBJECT_DIRECTORY -u GIT_ALTERNATE_OBJECT_DIRECTORIES -u GIT_COMMON_DIR -u GIT_PREFIX -u GIT_CONFIG_PARAMETERS -u GIT_CONFIG_COUNT -u GIT_AUTHOR_NAME -u GIT_AUTHOR_EMAIL -u GIT_AUTHOR_DATE -u GIT_COMMITTER_NAME -u GIT_COMMITTER_EMAIL -u GIT_COMMITTER_DATE -u GIT_CONFIG -u GIT_TEMPLATE_DIR -u GIT_DEFAULT_HASH -u GIT_DEFAULT_REF_FORMAT -u NEXTEST_RETRIES -u NEXTEST_PROFILE -u NEXTEST_NO_TESTS -u CLAUDE_CODE_DISABLE_PRECOMPACT_SKIP -u CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS -u CLAUDE_CODE_EXIT_AFTER_STOP_DELAY -u CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION -u CLAUDE_CODE_RESUME_INTERRUPTED_TURN -u CLAUDE_CODE_DISABLE_CRON -u ANTHROPIC_MODEL -u ANTHROPIC_SMALL_FAST_MODEL -u ANTHROPIC_DEFAULT_OPUS_MODEL -u ANTHROPIC_DEFAULT_SONNET_MODEL -u ANTHROPIC_DEFAULT_HAIKU_MODEL -u CLAUDE_CODE_MODEL -u CLAUDE_CODE_SMALL_FAST_MODEL -u CLAUDE_CODE_SUBAGENT_MODEL -u CLAUDE_CODE_DEFAULT_OPUS_MODEL -u CLAUDE_CODE_DEFAULT_SONNET_MODEL -u CLAUDE_CODE_DEFAULT_HAIKU_MODEL -u CLAUDE_CLASSIFIER_MODEL -u COMETIX_MODEL -u ANTHROPIC_CUSTOM_MODEL_OPTION -u ANTHROPIC_CUSTOM_MODEL_OPTION_NAME -u ANTHROPIC_CUSTOM_MODEL_OPTION_DESCRIPTION -u ANTHROPIC_BASE_URL -u ANTHROPIC_AUTH_TOKEN -u ANTHROPIC_API_KEY -u MCP_OAUTH_CALLBACK_PORT -u MCP_OAUTH_CLIENT_METADATA_URL -u no_proxy NO_PROXY=127.0.0.1,localhost,::1,[::1] CARGO_HTTP_PROXY= https_proxy=http://127.0.0.1:9 HTTPS_PROXY=http://127.0.0.1:9 http_proxy=http://127.0.0.1:9 HTTP_PROXY=http://127.0.0.1:9 all_proxy=http://127.0.0.1:9 ALL_PROXY=http://127.0.0.1:9' + ' PATH=' + quote(fence) + ':"$PATH"'
fence := justfile_directory() / "tests/fixtures/fence-bin"
nt := 'cargo nextest run --lib --no-fail-fast'

# Every build and test recipe below runs its command through this wrapper,
# which appends the run's timing to ~/.cache/cometix-timing/runs.jsonl and
# returns the command's exit status unchanged; `just timing` summarises it.
# The leading `env` in the test recipes takes over the variable assignments
# that used to prefix the command, so the pinned environment is the same.
# The public mirror carries this justfile but not scripts/; there, or on a host
# without /usr/bin/perl, the label lands in `$0` of a plain
# `sh -c 'exec "$@"'` and the command runs untimed.
timed := if path_exists(justfile_directory() / "scripts/timed.pl") + path_exists("/usr/bin/perl") == "truetrue" { quote(justfile_directory() / "scripts/timed.pl") } else { "sh -c 'exec \"$@\"'" }

# Rebuild generated state and serialize the one trusted project through a JSON
# encoder; path text is never interpolated into JSON syntax.
[private]
_prep $home $project $scratch:
    #!/usr/bin/env python3
    import json, os, pathlib, shutil, socket, stat, sys, time, unicodedata
    # The network fence (`unhost`) needs 127.0.0.1:9 to refuse connections: a
    # listener there (a discard service) would take every fenced request and
    # never answer it, and a dropped connect would leave each one to time out.
    probe = socket.socket()
    probe.settimeout(5)
    try:
        probe.connect(("127.0.0.1", 9))
    except ConnectionRefusedError:
        pass
    except OSError as error:
        raise SystemExit(f"the test network fence needs 127.0.0.1:9 to refuse connections; connecting gave: {error}")
    else:
        raise SystemExit("the test network fence needs 127.0.0.1:9 to refuse connections, and something listens there")
    finally:
        probe.close()
    # The keychain fence (`unhost`'s PATH) is only as good as its stand-in: a
    # checkout that lost the executable bit would let PATH fall through to
    # the real `security`.
    fence = pathlib.Path.cwd() / "tests/fixtures/fence-bin/security"
    if not os.access(fence, os.X_OK):
        raise SystemExit(f"the test keychain fence needs {fence} to be executable")
    root = pathlib.Path.cwd()
    home = pathlib.Path(os.environ["home"])
    project = pathlib.Path(os.environ["project"])
    scratch = pathlib.Path(os.environ["scratch"])
    now = time.time()
    # Entries left by earlier runs: a run's entry is never removed by another
    # run while it may still be in use, only once it is old (a day for the
    # homes, whose `.claude.json` is rewritten in place, and for the temp
    # roots, whose entries come and go all run long; a week for the projects,
    # whose root nothing touches during a run). A concurrent `_prep`
    # may be clearing the same entries, so every entry may vanish at any
    # point: one `lstat` reads type and age together (no window between two
    # checks), a missing entry is skipped, and both removals tolerate one
    # already gone. `lstat` also keeps a symlink from leading the cleanup
    # outside its directory.
    # A test that panics between `chmod 000` (or a read-only mode) and
    # restoring it leaves a directory a plain removal cannot enter or empty,
    # which kept the whole entry. Give the owner the mode back — on the path
    # and on its parent, never above the entry — and remove that branch once
    # more; a path that still fails is left.
    # `onexc` replaced `onerror` in Python 3.12; the handler below takes the
    # three arguments either passes, and the system python3 may be older.
    def on_error(handler):
        return {"onexc": handler} if sys.version_info >= (3, 12) else {"onerror": handler}
    def remove_tree(entry):
        root = os.fspath(entry)
        tried = set()
        def inside(path):
            return path == root or path.startswith(root + os.sep)
        def retry(_func, path, _error):
            if path in tried:
                return
            tried.add(path)
            try:
                is_dir = stat.S_ISDIR(os.lstat(path).st_mode)
                # Only a directory's own mode can block its removal; a file's
                # chmod would also reach a hard link's names outside the entry.
                if is_dir:
                    os.chmod(path, stat.S_IRWXU)
                if inside(os.path.dirname(path)):
                    os.chmod(os.path.dirname(path), stat.S_IRWXU)
            except OSError:
                return
            if is_dir:
                shutil.rmtree(path, **on_error(retry))
            else:
                try:
                    os.unlink(path)
                except OSError:
                    pass
        shutil.rmtree(root, **on_error(retry))
    def clear_stale(parent, pattern, max_age, stray_files):
        for entry in parent.glob(pattern):
            try:
                meta = entry.lstat()
            except FileNotFoundError:
                continue
            if stat.S_ISDIR(meta.st_mode):
                if meta.st_mtime < now - max_age:
                    remove_tree(entry)
            elif stray_files:
                entry.unlink(missing_ok=True)
    # Plain files under target/test-home are the pre-per-run layout. The temp
    # directory is shared with everything else on the machine: only this
    # harness's prefixed directories are touched there.
    clear_stale(home.parent, "*", 86400, stray_files=True)
    clear_stale(project.parent, "cometix-test-project-*", 7 * 86400, stray_files=False)
    clear_stale(scratch.parent, "cometix-test-run-*", 86400, stray_files=False)
    # Made first, so a name clash stops the run before anything else exists;
    # private, as the root lands in the shared `/tmp` when TMPDIR is unset.
    scratch.mkdir(mode=0o700)
    home.mkdir(parents=True)
    # Empty global ignore and attributes files of the run's own: with no
    # `core.excludesFile`, git falls back to the host's
    # `$XDG_CONFIG_HOME/git/ignore`.
    (home / "gitignore").touch()
    (home / "gitattributes").touch()
    def git_quoted(path):
        return '"' + str(path).replace("\\", "\\\\").replace('"', '\\"') + '"'
    (home / "gitconfig").write_text(
        "[core]\n"
        f"\texcludesFile = {git_quoted(home / 'gitignore')}\n"
        f"\tattributesFile = {git_quoted(home / 'gitattributes')}\n"
    )
    # The fixture is this one tracked file. It is copied by name, not as a
    # tree: a tree copy would carry along whatever a run outside the recipes
    # left in the tracked directory, and `copytree` dates the copy's root with
    # the fixture's own mtime, so the next run's cleanup would take a fresh
    # copy for an old one.
    project.mkdir()
    (project / ".claude").mkdir()
    shutil.copyfile(
        root / "tests/fixtures/isolated-project/.claude/settings.json",
        project / ".claude/settings.json",
    )
    shutil.copyfile(root / "tests/fixtures/credentials.mock.json", home / ".cometix-credentials.json")
    # The pin reaches the original cwd NFC-normalized (`bootstrap::state`), and
    # config keys use forward slashes on every platform (CC
    # `normalizePathForConfigKey`, `utils/path.ts:149-155`).
    key = unicodedata.normalize("NFC", str(project)).replace("\\", "/")
    payload = {"projects": {key: {"hasTrustDialogAccepted": True}}}
    (home / ".claude.json").write_text(json.dumps(payload, sort_keys=True, separators=(",", ":")) + "\n")

# A bare `just` lists the recipes. Without the attribute just takes the first
# recipe in the file, which is `_prep`, and refuses it for its arguments.
[default]
default:
    @just --list

# Type/borrow check, tests included. The edit-loop companion to `just test`:
# it links nothing, so it is the fast way to close a refactor, but it proves
# only that the code compiles — it is NOT a gate.
#
# No env pinning: nothing here executes a test body, so the host state the
# test recipes pin cannot be read.
check *args:
    {{timed}} check cargo check --lib --tests {{args}}

# Same, for the binary and its release profile.
check-release *args:
    {{timed}} check-release cargo check --release {{args}}

# Release build of the binary — what a manual terminal smoke test runs as
# target/release/cometix. No env pinning: nothing executes here.
build-release *args:
    {{timed}} build-release cargo build --release {{args}}

# Release build with symbols (the `profiling` profile: not stripped, debug
# info) as target/profiling/cometix — for symbolized panic backtraces from a
# smoke run.
build-profiling *args:
    {{timed}} build-profiling cargo build --profile profiling {{args}}

# rustfmt over the crate, per rustfmt.toml. `just fmt --check` only reports.
fmt *args:
    cargo fmt {{args}}

# Full clippy over the library, binaries and tests, both audiences. Warnings
# report and do not gate: the lint debt is worked through by area.
# Deny-by-default lints still fail the run. The one
# lint enforced at deny level by this repo is `env-clippy` below.
clippy *args:
    {{timed}} clippy cargo clippy --lib --bins --tests {{args}}
    {{timed}} clippy-ant cargo clippy --lib --bins --tests --features anthropic_internal {{args}}

# Default-audience full suite. Trustworthy under per-test processes, so a run
# is never scoped to the directly-touched modules. When it runs at all is set
# by docs/PORTING_METHODOLOGY.md §2.6-2.7 (phase validation), not per batch.
[doc("Default-audience full suite (nextest, host state pinned)")]
test *args:
    @just _prep {{quote(home)}} {{quote(project)}} {{quote(scratch)}}
    {{timed}} test env CLAUDE_CONFIG_DIR={{quote(home)}} {{iso}} {{unhost}} {{nt}} {{args}}

# Quick substring filter: `just t state::store`
# Extra args pass through to nextest, e.g. `just t state::store --no-capture`.
t pattern *args:
    @just _prep {{quote(home)}} {{quote(project)}} {{quote(scratch)}}
    {{timed}} t env CLAUDE_CONFIG_DIR={{quote(home)}} {{iso}} {{unhost}} {{nt}} -E {{quote("test(/" + pattern + "/)")}} {{args}}

# Full nextest filterset: `just test-one 'binary(cometix-code) and test(foo)'`
# Extra args pass through to nextest. Diagnostics that need a passing test's
# stderr use `just test-one 'test(foo)' --no-capture` — never run the test
# binary directly: hand-picked binaries have been stale or the wrong suite,
# producing "passes when run directly" conclusions the gate contradicts.
test-one filter *args:
    @just _prep {{quote(home)}} {{quote(project)}} {{quote(scratch)}}
    {{timed}} test-one env CLAUDE_CONFIG_DIR={{quote(home)}} {{iso}} {{unhost}} {{nt}} -E {{quote(filter)}} {{args}}

# nextest does not run doctests. Pinned and fenced like the nextest recipes,
# so a doctest that ever runs sees the same host state.
test-doc:
    @just _prep {{quote(home)}} {{quote(project)}} {{quote(scratch)}}
    {{timed}} test-doc env CLAUDE_CONFIG_DIR={{quote(home)}} {{iso}} {{unhost}} cargo test --doc

# --- Anthropic-internal build profile ---------------------------------------
#
# CC gates ~480 sites on `USER_TYPE === 'ant'`, which its build folds to a
# constant (SrcRef scripts/build.ts:149-153 defines it as 'external'). Cometix
# models it as a Cargo feature (utils/build_profile.rs). The audience is a
# THIRD axis of the test environment, next to host state and process
# isolation.
#
# Every check goes through `build_audience()` / `has_internal_capability()`,
# so both audiences' branches compile in every build, and in tests
# `test_env::AudienceOverrideGuard` stands in for the other audience: the
# default `just test` build runs the internal-audience tests too (tests that
# assert one audience hold its guard; tests computing expectations from the
# audience run once per audience through `audience_tests!`). The feature itself
# only flips the constant production reads, plus the few internal-only values
# defined under `cfg(any(test, feature = "anthropic_internal"))` that an
# external release build leaves out.
#
# Most tests read the audience only through code they drive (settings, OAuth
# config, the built-in agents), without a guard. `test-ant` / `t-ant` run the
# same default test binary once more with COMETIX_TEST_DEFAULT_AUDIENCE=ant,
# which makes every unguarded read the internal audience — the coverage the
# old `--features anthropic_internal` test build gave, without building a
# second binary. `test-all-audiences` is `test` then `test-ant`. `check-ant`
# still type-checks the internal production build itself.
[doc("Type/borrow check under the anthropic_internal build")]
check-ant *args:
    {{timed}} check-ant cargo check --lib --tests --features anthropic_internal {{args}}

[doc("Full suite again for the internal audience, on the default test build")]
test-ant *args:
    @just _prep {{quote(home)}} {{quote(project)}} {{quote(scratch)}}
    {{timed}} test-ant env CLAUDE_CONFIG_DIR={{quote(home)}} {{iso}} {{unhost}} COMETIX_TEST_DEFAULT_AUDIENCE=ant {{nt}} {{args}}

# Substring filter for the internal audience: `just t-ant sandbox_permission`.
# `test-ant *args` word-splits, so a filterset containing `(` needs this form.
t-ant pattern:
    @just _prep {{quote(home)}} {{quote(project)}} {{quote(scratch)}}
    {{timed}} t-ant env CLAUDE_CONFIG_DIR={{quote(home)}} {{iso}} {{unhost}} COMETIX_TEST_DEFAULT_AUDIENCE=ant {{nt}} -E {{quote("test(/" + pattern + "/)")}}

# Both audiences — complete acceptance in phase validation. Runs BOTH even
# when the first fails — a bare `just test; just test-ant` aborts on the first
# non-zero exit, which would silently skip the audience this recipe exists to
# cover. The outer run is timed as a whole; the two inner runs are recorded
# under it.
[doc("Both audiences' full suites; runs the second even if the first fails")]
test-all-audiences:
    {{timed}} test-all-audiences just _test-all-audiences

_test-all-audiences:
    #!/usr/bin/env bash
    set -uo pipefail
    rc=0
    just test || rc=1
    just test-ant || rc=1
    exit $rc

# EMPTY. `just test` is expected to be fully green; a red test is a red test.
#
# The list held five. NONE was a product defect — every one was a broken fixture
# or a leaked host variable, and each had been sitting behind a note telling the
# next person not to look at it:
#
#   validation_error_is_reported_as_non_blocking_failure
#     Fed syntactically invalid JSON and asserted on the schema-validation path.
#     CC separates the two: `parseHookOutput` catches a `jsonParse` throw and
#     returns bare `{ plainText }` (utils/hooks.ts:447-450), so malformed JSON
#     is ordinary output; only valid JSON failing the schema returns
#     `validationError` (:446). Rust already matched CC — the payload was wrong.
#   cwd_changed_updates_dynamic_paths_restarts_and_notifies
#   file_event_updates_dynamic_paths_and_reports_failed_output
#     No workspace-trust fixture, so both measured the hook executor's untrusted
#     early return (env.rs:165-175). "Expected 2 results, got 0" read as a
#     product bug for as long as the note stood.
#   foreground_shell_reports_persistent_physical_cwd
#     CLAUDE_BASH_MAINTAIN_PROJECT_WORKING_DIR leaked from the developer's
#     shell and short-circuits reset_cwd_if_outside_project. Now cleared in
#     `iso`.
#   status_notice_context_uses_official_api_key_approval_for_conflict_source
#     `api_key_source` resolves through `load_global_config()` and the process
#     environment (auth.rs:534), not the arguments the test passed. The sibling
#     test in the same file documented this and injected both fixtures; this one
#     did neither.
#
# So: a failure that survives a rerun is a defect somewhere — in the product, the
# fixture, or the harness. Find which. Do not re-open this list to park it.
#
# Load-sensitive flakes are a separate matter: they pass on an idle machine and
# fail under contention, so compare same-filter runs on a quiet machine before
# calling one a regression. They are not listed here.
known-failures := ''

test-known-failures:
    @echo 'known-failures is empty — `just test` should be green. See the justfile note.'

# clippy.toml's `disallowed-methods` (raw `std::env` reads and writes, imports
# and aliases included) over production code, both audiences. It is the only
# lint this checks; the allowed sites carry `#[allow(clippy::disallowed_methods)]`.
# Test code keeps `std::env::temp_dir()` for scratch directories, so it is
# left to a separate check.
# This recipe checks this host's target only (`cfg(windows)` and Linux-only
# code go unchecked) and the default and internal feature sets; `-A warnings`
# would also hide a clippy.toml path clippy failed to resolve.
env-clippy:
    {{timed}} env-clippy cargo clippy --lib --bins -- -A warnings -D clippy::disallowed_methods
    {{timed}} env-clippy-ant cargo clippy --lib --bins --features anthropic_internal -- -A warnings -D clippy::disallowed_methods
