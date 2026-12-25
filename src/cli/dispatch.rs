//! Dispatch parsed [`CliConfig`] — Live continues; Unimplemented exits 1.

use super::config::CliConfig;
use super::parse::{print_skips_subcommands, program_commands, root_command};
use crate::constants::product::VERSION;
use crate::utils::commander::{Command, Resolution};
use std::io::IsTerminal as _;

/// Apply Live side effects that must run before interactive launch (bare env).
pub fn apply_live_env_side_effects(config: &CliConfig) {
    if config.bare {
        crate::utils::process_env::set("CLAUDE_CODE_SIMPLE", "1");
    }
}

/// Short-circuit Unimplemented reasons to stderr; returns exit code `1`.
pub fn exit_unimplemented(reasons: &[String]) -> i32 {
    if reasons.is_empty() {
        eprintln!("Unimplemented: unknown");
    } else if reasons.len() == 1 {
        eprintln!("Unimplemented: {}", reasons[0]);
    } else {
        eprintln!("Unimplemented: {}", reasons.join(", "));
    }
    1
}

/// Maps to CC's commander options declared with `.choices(...)`:
/// `--output-format <format>` (`main.tsx:1380-1384`), `--input-format
/// <format>` (`:1403-1407`) and `--thinking <mode>` (`:1424-1430`).
/// Commander 12 checks each occurrence as it parses, in argv order: a value
/// outside the exact, case-sensitive choices is `error: option '<flags>'
/// argument '<value>' is invalid. Allowed choices are …` (`option.js:179-186`,
/// `command.js:693`); one with argv ending before its value is `error:
/// option '<flags>' argument missing` (`command.js:1678`, `:1920-1922`).
fn choice_option_error(config: &CliConfig) -> Option<String> {
    config.choice_options.iter().find_map(|(flags, value)| {
        let choices: &[&str] = match *flags {
            "--output-format <format>" => &["text", "json", "stream-json"],
            "--input-format <format>" => &["text", "stream-json"],
            _ => &["enabled", "adaptive", "disabled"],
        };
        match value {
            None => Some(format!("error: option '{flags}' argument missing")),
            Some(value) if !choices.contains(&value.as_str()) => Some(format!(
                "error: option '{flags}' argument '{value}' is invalid. Allowed choices are {}.",
                choices.join(", ")
            )),
            Some(_) => None,
        }
    })
}

/// Maps to: CC `main.tsx:2695-2741`, the action's option checks before it
/// chooses a mode, in both: the formats' pairings, then the print-only
/// options. `console.error` ends its line; `writeToStderr` does not.
fn mode_option_error(config: &CliConfig, is_non_interactive: bool) -> Option<String> {
    let output_format = crate::cli::print::effective_output_format(config);
    let input_format = config.input_format.as_deref().unwrap_or_default();
    if input_format == "stream-json" && output_format != "stream-json" {
        return Some(
            "Error: --input-format=stream-json requires output-format=stream-json.\n".to_string(),
        );
    }
    if config.replay_user_messages
        && (input_format != "stream-json" || output_format != "stream-json")
    {
        return Some(
            "Error: --replay-user-messages requires both --input-format=stream-json and --output-format=stream-json.\n"
                .to_string(),
        );
    }
    if config.include_partial_messages && (!is_non_interactive || output_format != "stream-json") {
        return Some(
            "Error: --include-partial-messages requires --print and --output-format=stream-json."
                .to_string(),
        );
    }
    if config.session_persistence == Some(false) && !is_non_interactive {
        return Some(
            "Error: --no-session-persistence can only be used with --print mode.".to_string(),
        );
    }
    None
}

/// The command commander dispatched to: its own errors first, then the
/// `preAction` hook, then the action, which ends the process. `None` without a
/// command and for a word the command tree does not have.
fn run_subcommand(config: &CliConfig) -> Option<i32> {
    let name = config.subcommand.as_deref()?;
    let program = program_commands();
    let resolution =
        program.dispatch(name, &config.subcommand_operands, &config.subcommand_args)?;
    Some(match resolution {
        Resolution::Run {
            action, invocation, ..
        } => {
            let rt = crate::main::run_pre_action(config);
            // CC's plugin handlers open with `if (options.cowork)
            // setUseCoworkPlugins(true)` (`plugins.ts:105`); only the plugin
            // commands declare the option.
            if invocation.flag("--cowork") {
                crate::bootstrap::state::set_use_cowork_plugins(true);
            }
            let code = action(&invocation, &rt);
            // Exits with the runtime alive, as `process.exit` does: dropping it
            // waits for work CC abandons.
            crate::utils::cleanup_registry::exit_process(code)
        }
        Resolution::Error(message) => {
            eprintln!("{message}");
            1
        }
        Resolution::Help { path, error } => print_help(&program, &path, error),
        Resolution::Unimplemented(path) => exit_unimplemented(&[path]),
    })
}

/// Commander's `help`: the command's help on stdout, or on stderr with exit
/// code 1 when nothing asked for it. Wrapped to that stream's columns, 80 when
/// it is not a terminal.
fn print_help(program: &Command, path: &str, error: bool) -> i32 {
    let terminal = if error {
        std::io::stderr().is_terminal()
    } else {
        std::io::stdout().is_terminal()
    };
    let width = terminal
        .then(crossterm::terminal::size)
        .and_then(Result::ok)
        .map(|(columns, _)| usize::from(columns))
        .filter(|columns| *columns > 0)
        .unwrap_or(80);
    let help = program.help_of(path, width).unwrap_or_default();
    if error {
        eprint!("{help}");
        1
    } else {
        print!("{help}");
        0
    }
}

/// Maps to: CC `entrypoints/cli.tsx` + `main.tsx` early dispatch after parse.
///
/// Returns `Some(exit_code)` when the process should exit without interactive
/// [`crate::main::run`]. Returns `None` to continue into interactive launch.
pub fn dispatch(config: &CliConfig) -> Option<i32> {
    // Commander rejects the value while parsing, before any action runs, and
    // exits 1 with its error on stderr (`command.js:1900-1917`).
    if let Some(error) = choice_option_error(config) {
        eprintln!("{error}");
        return Some(1);
    }

    apply_live_env_side_effects(config);

    if config.show_version {
        println!("{VERSION} (Claude Code)");
        return Some(0);
    }

    if config.show_help {
        let program = if print_skips_subcommands(&config.argv) {
            root_command()
        } else {
            program_commands()
        };
        return Some(print_help(&program, "", false));
    }

    // A command runs its own action and not the default one, whichever mode the
    // session is in.
    if let Some(code) = run_subcommand(config) {
        return Some(code);
    }

    // CC `main.tsx:1107-1111`, set before the parser by
    // `main::initialize_is_interactive`: `-p`/`--print`, `--init-only`,
    // `--sdk-url`, or a stdout that is not a TTY. It alone chooses the print
    // path (`:3651-3652`); the options' own values do not.
    let is_non_interactive = crate::bootstrap::state::get_is_non_interactive_session();

    if let Some(error) = mode_option_error(config, is_non_interactive) {
        eprint!("{error}");
        return Some(1);
    }

    // Preserve historical ant-only / feature-gated messaging where useful,
    // but unify on `Unimplemented:` for incomplete commander surface.
    let reasons = config.unimplemented_reasons(is_non_interactive);
    if !reasons.is_empty() {
        return Some(exit_unimplemented(&reasons));
    }

    // Maps to CC `cli/print.ts`: print/SDK mode owns the query lifetime and
    // structured stdout protocol instead of entering the retained TUI.
    if is_non_interactive {
        return Some(crate::cli::print::run(config));
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::parse::parse_cli_config;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    fn argv(args: &[&str]) -> Vec<String> {
        std::iter::once("cometix".to_string())
            .chain(args.iter().map(|a| (*a).to_string()))
            .collect()
    }

    #[test]
    fn dispatch_bare_sets_env_and_continues() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _simple = EnvVarGuard::unset("CLAUDE_CODE_SIMPLE");
        let c = parse_cli_config(&argv(&["--bare"]));
        assert_eq!(dispatch(&c), None);
        assert!(crate::utils::env_utils::is_env_truthy(
            crate::utils::process_env::var("CLAUDE_CODE_SIMPLE").as_deref()
        ));
    }

    /// CC `main.tsx:1429` `.choices(...)`: the three values pass, anything
    /// else (case included) is commander's invalid-argument error and exit 1.
    /// Expected text is commander run under Bun.
    #[test]
    fn thinking_choices_match_official_commander_validation() {
        let check = |value: &str| {
            let c = parse_cli_config(&argv(&["--thinking", value]));
            (choice_option_error(&c), dispatch(&c))
        };
        let invalid = |value: &str| {
            (
                Some(format!(
                    "error: option '--thinking <mode>' argument '{value}' is invalid. Allowed choices are enabled, adaptive, disabled."
                )),
                Some(1),
            )
        };
        assert_eq!(
            ["enabled", "adaptive", "disabled", "Enabled", "foo", "off"].map(check),
            [
                (None, None),
                (None, None),
                (None, None),
                invalid("Enabled"),
                invalid("foo"),
                invalid("off"),
            ]
        );
    }
}
