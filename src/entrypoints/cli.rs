//! Maps to: CC `entrypoints/cli.tsx`.
//!
//! Bootstrap entrypoint — truly zero-dep `--version` remains here for the
//! historical fast-path, then the Claude in Chrome processes
//! (`--claude-in-chrome-mcp`, its MCP server, and `--chrome-native-host`,
//! its native messaging host); remaining flags parse through [`crate::cli`]
//! `CliConfig` then dispatch (Unimplemented short-circuit or [`crate::main::run`]).

use crate::cli::{dispatch, parse_cli_config};
use crate::constants::product::VERSION;
use crate::utils::process_env::JsTruthy;

/// Maps to: CC `entrypoints/cli.tsx:1-16` top-level env side effects, and
/// `main.tsx:876-879` at the start of `main()`.
fn apply_cli_bootstrap_env() {
    // `cli.tsx:3-5`: corepack's auto-pinning adds yarnpkg to package.json
    // files; the commands Claude runs inherit this.
    crate::utils::process_env::set("COREPACK_ENABLE_AUTO_PIN", "0");
    // `cli.tsx:7-16`: a larger heap for child Node processes in CCR containers.
    if crate::utils::process_env::var("CLAUDE_CODE_REMOTE").as_deref() == Some("true") {
        // Node reads the value lossily decoded, as `process.env` holds it.
        let existing = crate::utils::process_env::var_os("NODE_OPTIONS")
            .map(|value| value.to_string_lossy().into_owned());
        let node_options = match existing.truthy() {
            Some(existing) => format!("{existing} --max-old-space-size=8192"),
            None => "--max-old-space-size=8192".to_owned(),
        };
        crate::utils::process_env::set("NODE_OPTIONS", node_options);
    }

    // CC sets `process.env.NoDefaultCurrentDirectoryInExePath = "1"` before
    // any command runs: it hardens Windows executable resolution
    // (CreateProcess stops searching the CWD) and is inherited by children on
    // every platform. The real-OS write is what the current Windows process's
    // own spawns honor; Rust documents `set_var` as always sound on Windows.
    // The carrier write covers child inheritance on all platforms.
    #[cfg(windows)]
    #[allow(clippy::disallowed_methods)] // The sanctioned Windows harden write.
    // SAFETY: `std::env::set_var` is documented as safe to call on Windows.
    unsafe {
        std::env::set_var("NoDefaultCurrentDirectoryInExePath", "1");
    }
    crate::utils::process_env::set("NoDefaultCurrentDirectoryInExePath", "1");
}

/// Maps to: CC's module evaluation when `cli.tsx` imports `main.js`. The
/// constants that modules in `main.js`'s static import graph compute at
/// import see the environment as it is after cli.tsx's own writes and before
/// `init()` applies settings env. Two ast-grep queries found them:
/// `process.env` reads outside any function, and module-level calls of a
/// function that reads it (`const X = f()`). Rust has no import time, so
/// each one is a `LazyLock` its module owns, forced here; afterwards none of
/// them reads the environment again.
///
/// It also stands in for the import-time initial state of
/// `bootstrap/state.ts` (`:429` `const STATE = getInitialState()`), so the
/// cwd slots start from the process cwd as it is now, not whenever the first
/// reader happens to run.
///
/// `PowerShellTool.tsx` is not in that graph (`tools.ts:150-155` requires it
/// lazily), so its constant is forced after `init()` instead.
fn evaluate_import_time_constants() {
    // `bootstrap/state.ts:260-298,429`: `originalCwd`, `projectRoot` and `cwd`
    // all take `getInitialState()`'s `resolvedCwd` at module load.
    std::sync::LazyLock::force(&crate::bootstrap::state::RESOLVED_CWD);
    // `bootstrap/state.ts:290`: `startTime: Date.now()`, the wall duration's
    // origin.
    std::sync::LazyLock::force(&crate::bootstrap::state::COST_STATE);
    // `env.ts:316-333`: `isCI`, `platform`, `terminal`.
    crate::utils::env::get();
    // `envDynamic.ts:145`: `terminal`.
    crate::utils::env_dynamic::terminal();
    // `BashTool.tsx:332`, `AgentTool.tsx:145`.
    std::sync::LazyLock::force(&crate::tools::bash_tool::IS_BACKGROUND_TASKS_DISABLED);
    std::sync::LazyLock::force(&crate::tools::agent_tool::IS_BACKGROUND_TASKS_DISABLED);
    // `swarm/backends/detection.ts:10,19`.
    std::sync::LazyLock::force(&crate::utils::swarm::backends::detection::ORIGINAL_USER_TMUX);
    std::sync::LazyLock::force(&crate::utils::swarm::backends::detection::ORIGINAL_TMUX_PANE);
    // `Spinner.tsx:52`, `Spinner/SpinnerGlyph.tsx:11`: `getDefaultCharacters()`.
    std::sync::LazyLock::force(&crate::components::spinner::utils::DEFAULT_CHARACTERS);
    // `cachePaths.ts:6`: `envPaths('claude-cli')`.
    std::sync::LazyLock::force(&crate::utils::cache_paths::CACHE_ROOT);
    // npm `figures`: `shouldUseMain = isUnicodeSupported()`.
    std::sync::LazyLock::force(&crate::constants::figures::SHOULD_USE_MAIN);
    // chalk's import-time level detection and `ink/colorize.ts:61-62`'s
    // xterm.js boost and tmux clamp, which the chalk port applies on first
    // read.
    chalk::stdout_level();
    chalk::stderr_level();
}

/// Zero-dependency version fast-path (CC cli.tsx before importing main).
///
/// Returns `Some(0)` only for a lone `--version`/`-v`/`-V`. All other flags
/// go through [`parse_cli_config`] + [`dispatch`].
pub fn try_version_fast_path(args: &[String]) -> Option<i32> {
    if args.len() == 1 && matches!(args[0].as_str(), "--version" | "-v" | "-V") {
        println!("{VERSION} (Claude Code)");
        return Some(0);
    }
    None
}

/// Maps to: CC `entrypoints/cli.tsx` `void main()`. Every path ends the
/// process: an early exit, or [`crate::main::run`].
pub fn run() -> ! {
    apply_cli_bootstrap_env();

    let mut argv: Vec<String> = std::env::args().collect();
    // CC `cli.tsx:282-288`: redirect common update flag mistakes to the update
    // subcommand.
    if matches!(&argv[1..], [flag] if flag == "--update" || flag == "--upgrade") {
        argv[1] = "update".to_string();
    }
    let args: Vec<String> = argv.iter().skip(1).cloned().collect();

    if let Some(code) = try_version_fast_path(&args) {
        crate::utils::cleanup_registry::exit_process(code);
    }

    // CC `cli.tsx:78-84`: the Claude in Chrome MCP server on stdio, which
    // `setupClaudeInChrome` configures as `<binary> --claude-in-chrome-mcp`.
    // Its runtime is the process's one event loop, published as such; the
    // process exits 0 once stdin ends, or 1 when the configuration cannot be
    // read, as an unhandled rejection does.
    if argv
        .get(1)
        .is_some_and(|arg| arg == "--claude-in-chrome-mcp")
    {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("failed to create tokio runtime");
        crate::utils::process_runtime::set_process_runtime_handle(runtime.handle().clone());
        let result = runtime.block_on(
            crate::utils::claude_in_chrome::mcp_server::run_claude_in_chrome_mcp_server(),
        );
        let code = match result {
            Ok(()) => 0,
            Err(error) => {
                use std::io::Write as _;
                let _ = writeln!(std::io::stderr(), "Error: {error}");
                1
            }
        };
        crate::utils::cleanup_registry::exit_process(code);
    }
    // CC `cli.tsx:85-91`: Chrome starts the native messaging host through
    // the wrapper script, `<binary> --chrome-native-host`. Its runtime is the
    // process's one event loop, published as such. A server that cannot
    // start rejects `main()`, which the runtime reports and exits 1 for.
    if argv.get(1).is_some_and(|arg| arg == "--chrome-native-host") {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("failed to create tokio runtime");
        crate::utils::process_runtime::set_process_runtime_handle(runtime.handle().clone());
        let result = runtime
            .block_on(crate::utils::claude_in_chrome::chrome_native_host::run_chrome_native_host());
        let code = match result {
            Ok(()) => 0,
            Err(error) => {
                use std::io::Write as _;
                let _ = writeln!(std::io::stderr(), "Error: {error}");
                1
            }
        };
        crate::utils::cleanup_registry::exit_process(code);
    }

    evaluate_import_time_constants();

    // CC `cli.tsx:296-298`: with no fast path taken, keep what is typed
    // while the rest starts.
    crate::utils::early_input::start_capturing_early_input(&args);

    // Maps to: CC `main.tsx:1104-1120`, which sits in `main()` between the
    // `claude ssh` argv rewrite and Commander's `.parse()`. `args` is
    // `process.argv.slice(2)`: Rust's `args()` puts the binary at [0] where
    // Node has [node, script], so `skip(1)` is the same slice.
    //
    // Position is load-bearing. CC computes this before `init()` so telemetry's
    // auth calls see it; here `parse_cli_config` + `dispatch` come next, and
    // `dispatch` hands the non-interactive session to `cli/print.rs` without
    // ever entering `main::run`. Computing it any later would leave every
    // headless session on the seed value.
    crate::main::initialize_is_interactive(&args);

    let config = parse_cli_config(&argv);
    if let Some(code) = dispatch(&config) {
        crate::utils::cleanup_registry::exit_process(code);
    }

    crate::main::run(config);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    /// The import-time constants keep the startup window's environment: a
    /// later write, as settings env makes, does not reach them.
    #[test]
    fn import_time_constants_ignore_later_environment_writes() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _startup = [
            EnvVarGuard::unset("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS"),
            EnvVarGuard::unset("TMUX"),
            EnvVarGuard::unset("TMUX_PANE"),
            EnvVarGuard::set("TERM", "xterm-256color"),
        ];
        evaluate_import_time_constants();
        let terminal = crate::utils::env::get().terminal.clone();
        let spinner = crate::components::spinner::utils::spinner_frame(5);

        let _later = [
            EnvVarGuard::set("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1"),
            EnvVarGuard::set("TMUX", "/tmp/tmux-501/default,1,0"),
            EnvVarGuard::set("TMUX_PANE", "%3"),
            EnvVarGuard::set("TERM", "xterm-ghostty"),
            EnvVarGuard::set("TERM_PROGRAM", "WezTerm"),
        ];
        assert!(!*crate::tools::bash_tool::IS_BACKGROUND_TASKS_DISABLED);
        assert!(!*crate::tools::agent_tool::IS_BACKGROUND_TASKS_DISABLED);
        assert!(!crate::utils::swarm::backends::detection::is_inside_tmux_sync());
        assert_eq!(
            crate::utils::swarm::backends::detection::get_leader_pane_id(),
            None
        );
        assert_eq!(crate::utils::env::get().terminal, terminal);
        // Ghostty's set would put `*` here.
        assert_eq!(crate::components::spinner::utils::spinner_frame(5), spinner);
        assert_ne!(spinner, "*");
    }
}
