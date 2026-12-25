//! Argv → [`CliConfig`] representation adapter.
//!
//! Maps to CC `main.tsx` Commander option declarations. Rust has no Commander
//! runtime, so this module projects argv into typed startup intent without
//! owning settings or other option semantics.

use super::config::CliConfig;
use crate::utils::commander::{Command, Invocation};
use std::path::PathBuf;

/// The required argument commander has already checked for.
fn first_argument(invocation: &Invocation) -> &str {
    invocation
        .args
        .first()
        .map(String::as_str)
        .unwrap_or_default()
}

/// Maps to: CC `main.tsx:5421-6219`, the commands commander registers for the
/// program. One with no action is not ported yet. Not registered here: the
/// commands behind `DIRECT_CONNECT`, `SSH_REMOTE` and `KAIROS`, and the
/// ant-only ones.
pub fn program_commands() -> Command {
    use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
    // CC `main.tsx:5429-5443`.
    let serve = Command::new("serve")
        .option("-d, --debug")
        .option("--verbose")
        .action(|invocation, rt| {
            crate::cli::handlers::mcp::mcp_serve_handler(
                invocation.flag("--debug"),
                invocation.flag("--verbose"),
                rt,
            )
        });
    let mut mcp = crate::commands::mcp::add_command::register_mcp_add_command(
        Command::new("mcp").command(serve),
    );
    if crate::services::mcp::xaa_idp_login::is_xaa_enabled() {
        mcp = crate::commands::mcp::xaa_idp_command::register_mcp_xaa_idp_command(mcp);
    }
    // CC `main.tsx:5452-5528`.
    let mcp = mcp
        .command(
            Command::new("remove")
                .argument("<name>")
                .option("-s, --scope <scope>")
                .action(|invocation, _| {
                    let name = invocation
                        .args
                        .first()
                        .map(String::as_str)
                        .unwrap_or_default();
                    crate::cli::handlers::mcp::mcp_remove_handler(name, invocation.value("--scope"))
                }),
        )
        .command(
            Command::new("list")
                .action(|_, rt| rt.block_on(crate::cli::handlers::mcp::mcp_list_handler())),
        )
        .command(
            Command::new("get")
                .argument("<name>")
                .action(|invocation, rt| {
                    let name = invocation
                        .args
                        .first()
                        .map(String::as_str)
                        .unwrap_or_default();
                    rt.block_on(crate::cli::handlers::mcp::mcp_get_handler(name))
                }),
        )
        .command(
            Command::new("add-json")
                .argument("<name>")
                .argument("<json>")
                .option("-s, --scope <scope>")
                .option("--client-secret")
                .action(|invocation, _| {
                    let argument = |index: usize| {
                        invocation
                            .args
                            .get(index)
                            .map(String::as_str)
                            .unwrap_or_default()
                    };
                    crate::cli::handlers::mcp::mcp_add_json_handler(
                        argument(0),
                        argument(1),
                        invocation.value("--scope"),
                        invocation.flag("--client-secret"),
                    )
                }),
        )
        .command(
            Command::new("add-from-claude-desktop")
                .option("-s, --scope <scope>")
                .action(|invocation, rt| {
                    crate::cli::handlers::mcp::mcp_add_from_desktop_handler(
                        invocation.value("--scope").as_deref(),
                        rt,
                    )
                }),
        )
        .command(
            Command::new("reset-project-choices")
                .action(|_, _| crate::cli::handlers::mcp::mcp_reset_choices_handler()),
        );
    // CC `main.tsx:5741-5789`.
    let auth = Command::new("auth")
        .command(
            Command::new("login")
                .option("--email <email>")
                .option("--sso")
                .option("--console")
                .option("--claudeai")
                .action(|invocation, rt| {
                    use crate::cli::handlers::auth::{AuthLoginOptions, auth_login};
                    rt.block_on(auth_login(AuthLoginOptions {
                        email: invocation.value("--email"),
                        sso: invocation.flag("--sso"),
                        console: invocation.flag("--console"),
                        claudeai: invocation.flag("--claudeai"),
                    }))
                }),
        )
        .command(
            Command::new("status")
                .option("--json")
                .option("--text")
                .action(|invocation, _| {
                    use crate::cli::handlers::auth::{AuthStatusOptions, auth_status};
                    auth_status(AuthStatusOptions {
                        json: invocation.flag("--json"),
                        text: invocation.flag("--text"),
                    })
                }),
        )
        .command(
            Command::new("logout")
                .action(|_, rt| rt.block_on(crate::cli::handlers::auth::auth_logout())),
        );
    // CC `main.tsx:5797-6015`; `--cowork` is `hideHelp()`.
    let marketplace = Command::new("marketplace")
        .command(
            Command::new("add")
                .argument("<source>")
                .hidden_option("--cowork")
                .option("--sparse <paths...>")
                .option("--scope <scope>")
                .action(|invocation, rt| {
                    rt.block_on(crate::cli::handlers::plugins::marketplace_add_handler(
                        first_argument(invocation),
                        invocation.values("--sparse"),
                        invocation.value("--scope"),
                    ))
                }),
        )
        .command(
            Command::new("list")
                .option("--json")
                .hidden_option("--cowork")
                .action(|invocation, rt| {
                    rt.block_on(crate::cli::handlers::plugins::marketplace_list_handler(
                        invocation.flag("--json"),
                    ))
                }),
        )
        .command(
            Command::new("remove")
                .alias("rm")
                .argument("<name>")
                .hidden_option("--cowork")
                .action(|invocation, rt| {
                    rt.block_on(crate::cli::handlers::plugins::marketplace_remove_handler(
                        first_argument(invocation),
                    ))
                }),
        )
        .command(
            Command::new("update")
                .argument("[name]")
                .hidden_option("--cowork")
                .action(|invocation, rt| {
                    rt.block_on(crate::cli::handlers::plugins::marketplace_update_handler(
                        invocation.args.first().map(String::as_str),
                    ))
                }),
        );
    let plugin = Command::new("plugin")
        .alias("plugins")
        .command(
            Command::new("validate")
                .argument("<path>")
                .hidden_option("--cowork")
                .action(|invocation, rt| {
                    rt.block_on(crate::cli::handlers::plugins::plugin_validate_handler(
                        first_argument(invocation),
                    ))
                }),
        )
        .command(
            Command::new("list")
                .option("--json")
                .option("--available")
                .hidden_option("--cowork")
                .action(|invocation, rt| {
                    rt.block_on(crate::cli::handlers::plugins::plugin_list_handler(
                        invocation.flag("--json"),
                        invocation.flag("--available"),
                    ))
                }),
        )
        .command(marketplace)
        .command(
            Command::new("install")
                .alias("i")
                .argument("<plugin>")
                .option("-s, --scope <scope>")
                .hidden_option("--cowork")
                .action(|invocation, rt| {
                    rt.block_on(crate::cli::handlers::plugins::plugin_install_handler(
                        first_argument(invocation),
                        invocation.value("--scope"),
                        invocation.flag("--cowork"),
                    ))
                }),
        )
        .command(
            Command::new("uninstall")
                .alias("remove")
                .alias("rm")
                .argument("<plugin>")
                .option("-s, --scope <scope>")
                .option("--keep-data")
                .hidden_option("--cowork")
                .action(|invocation, rt| {
                    rt.block_on(crate::cli::handlers::plugins::plugin_uninstall_handler(
                        first_argument(invocation),
                        invocation.value("--scope"),
                        invocation.flag("--cowork"),
                        invocation.flag("--keep-data"),
                    ))
                }),
        )
        .command(
            Command::new("enable")
                .argument("<plugin>")
                .option("-s, --scope <scope>")
                .hidden_option("--cowork")
                .action(|invocation, rt| {
                    rt.block_on(crate::cli::handlers::plugins::plugin_enable_handler(
                        first_argument(invocation),
                        invocation.value("--scope"),
                        invocation.flag("--cowork"),
                    ))
                }),
        )
        .command(
            Command::new("disable")
                .argument("[plugin]")
                .option("-a, --all")
                .option("-s, --scope <scope>")
                .hidden_option("--cowork")
                .action(|invocation, rt| {
                    rt.block_on(crate::cli::handlers::plugins::plugin_disable_handler(
                        invocation.args.first().map(String::as_str),
                        invocation.value("--scope"),
                        invocation.flag("--cowork"),
                        invocation.flag("--all"),
                    ))
                }),
        )
        .command(
            Command::new("update")
                .argument("<plugin>")
                .option("-s, --scope <scope>")
                .hidden_option("--cowork")
                .action(|invocation, rt| {
                    rt.block_on(crate::cli::handlers::plugins::plugin_update_handler(
                        first_argument(invocation),
                        invocation.value("--scope"),
                        invocation.flag("--cowork"),
                    ))
                }),
        );

    let mut program = Command::new("claude")
        .command(mcp)
        .command(auth)
        .command(plugin);
    program = program
        // CC `main.tsx:6019-6031`.
        .command(
            Command::new("setup-token")
                .action(|_, rt| crate::cli::handlers::util::setup_token_handler(rt)),
        )
        // CC `main.tsx:6034-6045`; `--setting-sources` is read eagerly from
        // argv by the startup flags.
        .command(
            Command::new("agents")
                .option("--setting-sources <sources>")
                .action(|_, _| crate::cli::handlers::agents::agents_handler()),
        );
    // CC also asks `getAutoModeEnabledStateIfCached() !== 'disabled'`
    // (`:6050`), which cannot answer 'disabled' here: configs are not readable
    // yet when the commands are registered.
    if feature_enabled(FeatureFlag::TranscriptClassifier) {
        // CC `main.tsx:6051-6091`.
        program = program.command(
            Command::new("auto-mode")
                .command(
                    Command::new("defaults").action(|_, _| {
                        crate::cli::handlers::auto_mode::auto_mode_defaults_handler()
                    }),
                )
                .command(
                    Command::new("config")
                        .action(|_, _| crate::cli::handlers::auto_mode::auto_mode_config_handler()),
                )
                .command(Command::new("critique").option("--model <model>").action(
                    |invocation, rt| {
                        rt.block_on(crate::cli::handlers::auto_mode::auto_mode_critique_handler(
                            invocation.value("--model"),
                        ))
                    },
                )),
        );
    }
    if feature_enabled(FeatureFlag::BridgeMode) {
        program = program.command(Command::new("remote-control").alias("rc").hidden());
    }
    program
        // CC `main.tsx:6138-6151`.
        .command(
            Command::new("doctor")
                .action(|_, rt| crate::cli::handlers::util::doctor_handler(rt)),
        )
        .command(
            Command::new("update")
                .alias("upgrade")
                .action(|_, _| crate::cli::update::update()),
        )
        // CC `main.tsx:6206-6223`.
        .command(
            Command::new("install")
                .argument("[target]")
                .option("--force")
                .action(|_, _| crate::cli::handlers::util::install_handler()),
        )
}

/// Maps to CC `entrypoints/cli.tsx:171-252`: the words a build feature's fast
/// path takes, and only as the first argument. Without the feature CC never
/// sees them, and the word is the prompt: all are off in SrcRef's build
/// (`scripts/build.ts:43-44`, `:100-102`).
fn fast_path_word(first: &str) -> Option<&'static str> {
    use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
    let (word, flag) = match first {
        // `:171`.
        "daemon" => ("daemon", FeatureFlag::Daemon),
        // `:185-191`.
        "ps" => ("ps", FeatureFlag::BgSessions),
        "logs" => ("logs", FeatureFlag::BgSessions),
        "attach" => ("attach", FeatureFlag::BgSessions),
        "kill" => ("kill", FeatureFlag::BgSessions),
        // `:218-221`.
        "new" => ("new", FeatureFlag::Templates),
        "list" => ("list", FeatureFlag::Templates),
        "reply" => ("reply", FeatureFlag::Templates),
        // `:233`.
        "environment-runner" => ("environment-runner", FeatureFlag::ByocEnvironmentRunner),
        // `:245`.
        "self-hosted-runner" => ("self-hosted-runner", FeatureFlag::SelfHostedRunner),
        _ => return None,
    };
    feature_enabled(flag).then_some(word)
}

fn take_value(args: &[String], index: &mut usize) -> Option<String> {
    if *index + 1 < args.len() {
        *index += 1;
        Some(args[*index].clone())
    } else {
        None
    }
}

fn take_optional_value(args: &[String], index: &mut usize) -> Option<String> {
    let next = args.get(*index + 1)?;
    if next.starts_with('-') {
        return None;
    }
    *index += 1;
    Some(next.clone())
}

fn take_values_until_flag(args: &[String], index: &mut usize) -> Vec<String> {
    let mut values = Vec::new();
    while *index + 1 < args.len() {
        let next = &args[*index + 1];
        if next.starts_with('-') {
            break;
        }
        *index += 1;
        values.push(args[*index].clone());
    }
    values
}

fn strip_eq(flag: &str, arg: &str) -> Option<String> {
    let prefix = format!("{flag}=");
    arg.strip_prefix(&prefix).map(str::to_string)
}

/// Parse full argv (including binary name at index 0) into [`CliConfig`].
///
/// Maps to CC `main.tsx` Commander option declarations and parse result.
pub fn parse_cli_config(argv: &[String]) -> CliConfig {
    let mut config = CliConfig {
        argv: argv.to_vec(),
        ..CliConfig::default()
    };

    let args: Vec<String> = if argv.first().map(|a| !a.starts_with('-')).unwrap_or(false) {
        argv.iter().skip(1).cloned().collect()
    } else {
        argv.to_vec()
    };

    // CC `main.tsx:5400-5419`: with `-p` or `--print` anywhere in argv and no
    // `cc://` / `cc+unix://` URL, the subcommands are never registered, so
    // commander takes their words as the prompt.
    let print_skips_subcommands = argv.iter().any(|arg| arg == "-p" || arg == "--print")
        && !argv
            .iter()
            .any(|arg| arg.starts_with("cc://") || arg.starts_with("cc+unix://"));

    let program = program_commands();
    let mut index = 0;
    let mut positional: Vec<String> = Vec::new();

    while index < args.len() {
        let arg = args[index].clone();

        if let Some(sub) = (index == 0).then(|| fast_path_word(&arg)).flatten() {
            config.subcommand = Some(sub.to_string());
            if sub == "daemon" {
                config.daemon = true;
            }
            if matches!(sub, "ps" | "logs" | "attach" | "kill") {
                config.background = true;
            }
            // The fast path's own arguments are left unparsed for now.
            break;
        }

        // CC `entrypoints/cli.tsx:119-126`: under `feature('BRIDGE_MODE')` the
        // bridge words are a fast path as the first argument, taken before
        // main.tsx sees argv, so `-p` does not turn them into the prompt there.
        let bridge_fast_path = index == 0
            && matches!(
                arg.as_str(),
                "remote-control" | "rc" | "remote" | "sync" | "bridge"
            )
            && crate::utils::feature_flags::feature_enabled(
                crate::utils::feature_flags::FeatureFlag::BridgeMode,
            );
        if bridge_fast_path {
            config.subcommand = Some(arg);
            config.remote = true;
            // The fast path's own arguments are left unparsed for now.
            break;
        }

        // commander's `parseOptions` (`lib/command.js:1733-1748`): the first
        // operand names a command when no unknown option came before it. `--`
        // makes the rest operands, and the first of them still dispatches
        // (`:1456-1457`).
        let dispatches = |name: &str, positional: &[String], config: &CliConfig| {
            !print_skips_subcommands
                && positional.is_empty()
                && config.unknown_flags.is_empty()
                && program.find(name).is_some()
        };
        if arg == "--" {
            let rest = &args[index + 1..];
            match rest.split_first() {
                Some((name, operands)) if dispatches(name, &positional, &config) => {
                    config.subcommand = Some(name.clone());
                    config.subcommand_operands = operands.to_vec();
                }
                _ => positional.extend_from_slice(rest),
            }
            break;
        }
        if dispatches(&arg, &positional, &config) {
            config.subcommand = Some(arg);
            config.subcommand_args = args[index + 1..].to_vec();
            break;
        }

        match arg.as_str() {
            "-v" | "-V" | "--version" => config.show_version = true,
            "-h" | "--help" => config.show_help = true,
            "-d2e" | "--debug-to-stderr" => {
                config.debug = true;
                config.debug_to_stderr = true;
            }
            "-d" | "--debug" => {
                config.debug = true;
                // Commander `-d [filter]`: optional next non-flag token is filter.
                if index + 1 < args.len() && !args[index + 1].starts_with('-') {
                    index += 1;
                    config.debug_filter = Some(args[index].clone());
                }
            }
            "--verbose" => config.verbose = true,
            // CC `main.tsx:5278-5285`: Commander knows `--brief` only under
            // `feature('KAIROS') || feature('KAIROS_BRIEF')`.
            "--brief"
                if crate::utils::feature_flags::feature_enabled(
                    crate::utils::feature_flags::FeatureFlag::Kairos,
                ) || crate::utils::feature_flags::feature_enabled(
                    crate::utils::feature_flags::FeatureFlag::KairosBrief,
                ) =>
            {
                config.brief = true
            }
            "--bare" => config.bare = true,
            "-p" | "--print" => config.print = true,
            // Cometix's alias of `--output-format=stream-json`.
            "--stream-json" => config.stream_json = true,
            "--include-partial-messages" => config.include_partial_messages = true,
            "--replay-user-messages" => config.replay_user_messages = true,
            "--enable-auth-status" => config.enable_auth_status = true,
            "--continue" | "-c" => config.continue_session = true,
            "-r" => {
                // Maps to: CC `-r, --resume [value]` — optional value.
                config.resume =
                    take_optional_value(&args, &mut index).or_else(|| Some(String::new()));
            }
            other if other.starts_with("-r") && other.len() > 2 => {
                // Commander accepts an optional short-option value without a
                // separating space (`-rabc`, and `-r=abc` as `=abc`).
                config.resume = Some(other[2..].to_string());
            }
            "--fork-session" => config.fork_session = true,
            "--no-session-persistence" => config.session_persistence = Some(false),
            "--dangerously-skip-permissions" => config.dangerously_skip_permissions = true,
            "--allow-dangerously-skip-permissions" => {
                config.allow_dangerously_skip_permissions = true;
            }
            "--disable-slash-commands" => config.disable_slash_commands = true,
            "--plan-mode-required" => config.plan_mode_required = true,
            "--mcp-debug" => config.mcp_debug = true,
            "--ide" => config.ide = true,
            "--strict-mcp-config" => config.strict_mcp_config = true,
            "--chrome" => config.chrome = Some(true),
            "--no-chrome" => config.chrome = Some(false),
            // CC `main.tsx:5201-5204`, `:5368-5373`: both take an optional
            // value, so the next word is theirs and names no command.
            "--worktree" => {
                take_optional_value(&args, &mut index);
                config.worktree = true;
            }
            "--tmux" => config.tmux = true,
            "--remote" => {
                take_optional_value(&args, &mut index);
                config.remote = true;
            }
            // CC `cli.tsx:185-192`: BG_SESSIONS's fast path takes these
            // anywhere in argv; without it they are unknown options.
            "--bg" | "--background"
                if crate::utils::feature_flags::feature_enabled(
                    crate::utils::feature_flags::FeatureFlag::BgSessions,
                ) =>
            {
                config.background = true
            }
            "--init" => config.init = true,
            "--init-only" => config.init_only = true,
            "--maintenance" => config.maintenance = true,
            // CC `cli.tsx:109`: DAEMON's fast path takes it as the first
            // argument only; otherwise it is an unknown option.
            "--daemon-worker"
                if index == 0
                    && crate::utils::feature_flags::feature_enabled(
                        crate::utils::feature_flags::FeatureFlag::Daemon,
                    ) =>
            {
                config.daemon = true
            }

            // It turns the debug log on (`utils/debug.ts:54-55`), not `debug`:
            // CC's `options.debug` stays false, and with it the footer's
            // `Debug mode`.
            other if other.starts_with("--debug-file") => {
                if let Some(v) = strip_eq("--debug-file", other) {
                    config.debug_file = Some(PathBuf::from(v));
                } else if let Some(v) = take_value(&args, &mut index) {
                    config.debug_file = Some(PathBuf::from(v));
                }
            }
            other if other.starts_with("--debug=") => {
                config.debug = true;
                if let Some(v) = strip_eq("--debug", other) {
                    if !v.is_empty() {
                        config.debug_filter = Some(v);
                    }
                }
            }
            // CC: the formats and the schema do not choose print mode; only
            // the early `isNonInteractive` (`main.tsx:1107-1111`) does.
            other if other.starts_with("--output-format") => {
                config.output_format =
                    strip_eq("--output-format", other).or_else(|| take_value(&args, &mut index));
                config
                    .choice_options
                    .push(("--output-format <format>", config.output_format.clone()));
            }
            other if other.starts_with("--input-format") => {
                config.input_format =
                    strip_eq("--input-format", other).or_else(|| take_value(&args, &mut index));
                config
                    .choice_options
                    .push(("--input-format <format>", config.input_format.clone()));
            }
            other if other.starts_with("--json-schema") => {
                config.json_schema =
                    strip_eq("--json-schema", other).or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--model") => {
                config.model = strip_eq("--model", other).or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--thinking") => {
                config.thinking =
                    strip_eq("--thinking", other).or_else(|| take_value(&args, &mut index));
                config
                    .choice_options
                    .push(("--thinking <mode>", config.thinking.clone()));
            }
            other if other.starts_with("--effort") => {
                config.effort =
                    strip_eq("--effort", other).or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--max-thinking-tokens") => {
                config.max_thinking_tokens = strip_eq("--max-thinking-tokens", other)
                    .or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--max-turns") => {
                config.max_turns =
                    strip_eq("--max-turns", other).or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--max-budget-usd") => {
                config.max_budget_usd =
                    strip_eq("--max-budget-usd", other).or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--task-budget") => {
                config.task_budget =
                    strip_eq("--task-budget", other).or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--fallback-model") => {
                config.fallback_model =
                    strip_eq("--fallback-model", other).or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--workload") => {
                config.workload =
                    strip_eq("--workload", other).or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--permission-mode") => {
                config.permission_mode =
                    strip_eq("--permission-mode", other).or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--permission-prompt-tool") => {
                config.permission_prompt_tool = strip_eq("--permission-prompt-tool", other)
                    .or_else(|| take_value(&args, &mut index));
            }
            other if other == "--tools" || other.starts_with("--tools=") => {
                let values = match strip_eq("--tools", other) {
                    Some(value) => vec![value],
                    None => take_values_until_flag(&args, &mut index),
                };
                config.tools = Some(values);
            }
            other
                if other.starts_with("--allowedTools") || other.starts_with("--allowed-tools") =>
            {
                let flag = if other.starts_with("--allowedTools") {
                    "--allowedTools"
                } else {
                    "--allowed-tools"
                };
                if let Some(v) = strip_eq(flag, other) {
                    config.allowed_tools.push(v);
                } else {
                    config
                        .allowed_tools
                        .extend(take_values_until_flag(&args, &mut index));
                }
            }
            other
                if other.starts_with("--disallowedTools")
                    || other.starts_with("--disallowed-tools") =>
            {
                let flag = if other.starts_with("--disallowedTools") {
                    "--disallowedTools"
                } else {
                    "--disallowed-tools"
                };
                if let Some(v) = strip_eq(flag, other) {
                    config.disallowed_tools.push(v);
                } else {
                    config
                        .disallowed_tools
                        .extend(take_values_until_flag(&args, &mut index));
                }
            }
            other if other == "--resume" || other.starts_with("--resume=") => {
                config.resume = match strip_eq("--resume", other) {
                    Some(value) => Some(value),
                    None => take_optional_value(&args, &mut index).or_else(|| Some(String::new())),
                };
            }
            other if other == "--from-pr" || other.starts_with("--from-pr=") => {
                // CC's arg parser maps a missing/empty optional value to `true`;
                // Rust represents that branch as an empty string.
                config.from_pr = match strip_eq("--from-pr", other) {
                    Some(value) => Some(value),
                    None => take_optional_value(&args, &mut index).or_else(|| Some(String::new())),
                };
            }
            other if other.starts_with("--session-id") => {
                config.session_id =
                    strip_eq("--session-id", other).or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--system-prompt-file") => {
                if let Some(v) = strip_eq("--system-prompt-file", other)
                    .or_else(|| take_value(&args, &mut index))
                {
                    config.system_prompt_file = Some(PathBuf::from(v));
                }
            }
            other if other.starts_with("--append-system-prompt-file") => {
                if let Some(v) = strip_eq("--append-system-prompt-file", other)
                    .or_else(|| take_value(&args, &mut index))
                {
                    config.append_system_prompt_file = Some(PathBuf::from(v));
                }
            }
            other if other.starts_with("--system-prompt") => {
                config.system_prompt =
                    strip_eq("--system-prompt", other).or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--append-system-prompt") => {
                config.append_system_prompt = strip_eq("--append-system-prompt", other)
                    .or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--mcp-config") => {
                if let Some(value) = strip_eq("--mcp-config", other) {
                    config.mcp_config.push(value);
                } else {
                    config
                        .mcp_config
                        .extend(take_values_until_flag(&args, &mut index));
                }
            }
            other if other.starts_with("--setting-sources") => {
                config.setting_sources =
                    strip_eq("--setting-sources", other).or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--settings") => {
                if let Some(v) =
                    strip_eq("--settings", other).or_else(|| take_value(&args, &mut index))
                {
                    config.settings = Some(PathBuf::from(v));
                }
            }
            other if other.starts_with("--add-dir") => {
                if let Some(v) = strip_eq("--add-dir", other) {
                    config.add_dirs.push(PathBuf::from(v));
                } else {
                    for v in take_values_until_flag(&args, &mut index) {
                        config.add_dirs.push(PathBuf::from(v));
                    }
                }
            }
            other if other.starts_with("--agents") => {
                config.agents_json =
                    strip_eq("--agents", other).or_else(|| take_value(&args, &mut index));
            }
            // Maps to the Commander declaration in `main.tsx:1689-1696`:
            // `--plugin-dir <path>` consumes exactly one path. Repeat the
            // option for multiple session-only plugins; do not swallow the
            // following positional prompt or subcommand as another path.
            "--plugin-dir" => {
                if let Some(v) = take_optional_value(&args, &mut index) {
                    config.plugin_dirs.push(PathBuf::from(v));
                }
            }
            other if other.starts_with("--plugin-dir=") => {
                if let Some(v) = strip_eq("--plugin-dir", other) {
                    config.plugin_dirs.push(PathBuf::from(v));
                }
            }
            other if other.starts_with("--agent-id") => {
                config.agent_id =
                    strip_eq("--agent-id", other).or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--agent-name") => {
                config.agent_name =
                    strip_eq("--agent-name", other).or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--team-name") => {
                config.team_name =
                    strip_eq("--team-name", other).or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--agent-color") => {
                config.agent_color =
                    strip_eq("--agent-color", other).or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--parent-session-id") => {
                config.parent_session_id = strip_eq("--parent-session-id", other)
                    .or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--teammate-mode") => {
                config.teammate_mode =
                    strip_eq("--teammate-mode", other).or_else(|| take_value(&args, &mut index));
            }
            other if other.starts_with("--agent-type") => {
                config.agent_type =
                    strip_eq("--agent-type", other).or_else(|| take_value(&args, &mut index));
            }
            // Must follow `--agent-*` / `--agents` arms so those are not swallowed.
            other if other == "--agent" || other.starts_with("--agent=") => {
                config.agent = strip_eq("--agent", other).or_else(|| take_value(&args, &mut index));
            }
            other
                if other.starts_with("--claude-in-chrome-mcp")
                    || other.starts_with("--chrome-native-host")
                    || other.starts_with("--computer-use-mcp")
                    || other.starts_with("--dump-system-prompt")
                    || other == "--update"
                    || other == "--upgrade" =>
            {
                config.unknown_flags.push(other.to_string());
            }
            other if other.starts_with('-') => {
                config.unknown_flags.push(other.to_string());
            }
            _ => positional.push(arg),
        }

        index += 1;
    }

    if let Some(prompt) = positional.into_iter().next() {
        config.prompt = Some(prompt);
    }

    // CC `main.tsx:1971-1974` `effectiveIncludePartialMessages`: the flag, or
    // the sandbox gateway's env switch, read once at the action's start (no
    // settings env applies it: it is not a safe variable).
    config.include_partial_messages |= crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_INCLUDE_PARTIAL_MESSAGES").as_deref(),
    );

    config
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(args: &[&str]) -> Vec<String> {
        std::iter::once("cometix".to_string())
            .chain(args.iter().map(|a| (*a).to_string()))
            .collect()
    }

    #[test]
    fn parse_setting_sources_accepts_separate_and_equals_forms() {
        let separate = parse_cli_config(&argv(&["--setting-sources", "user,project"]));
        assert_eq!(separate.setting_sources.as_deref(), Some("user,project"));
        let equals = parse_cli_config(&argv(&["--setting-sources=local"]));
        assert_eq!(equals.setting_sources.as_deref(), Some("local"));
    }

    #[test]
    fn parse_plugin_dir_consumes_one_path_per_occurrence() {
        let repeated = parse_cli_config(&argv(&[
            "--plugin-dir",
            "/tmp/one",
            "--plugin-dir=/tmp/two",
            "prompt",
        ]));
        assert_eq!(
            repeated.plugin_dirs,
            vec![PathBuf::from("/tmp/one"), PathBuf::from("/tmp/two")]
        );
        assert_eq!(repeated.prompt.as_deref(), Some("prompt"));
    }

    #[test]
    fn plugin_dir_prefixes_are_not_accepted_as_other_flags() {
        let config = parse_cli_config(&argv(&["--plugin-directory", "/tmp/one"]));
        assert_eq!(config.plugin_dirs, Vec::<PathBuf>::new());
        assert_eq!(config.unknown_flags, vec!["--plugin-directory"]);
        assert_eq!(config.prompt.as_deref(), Some("/tmp/one"));
    }

    #[test]
    fn parse_agent_does_not_collide_with_teammate_flags() {
        let c = parse_cli_config(&argv(&[
            "--agent",
            "reviewer",
            "--agent-id",
            "r@team",
            "--agents",
            "{}",
        ]));
        assert_eq!(c.agent.as_deref(), Some("reviewer"));
        assert_eq!(c.agent_id.as_deref(), Some("r@team"));
        assert_eq!(c.agents_json.as_deref(), Some("{}"));
    }

    #[test]
    fn parse_from_pr_matches_commander_optional_value() {
        let bare = parse_cli_config(&argv(&["--from-pr", "--verbose"]));
        assert_eq!(bare.from_pr.as_deref(), Some(""));
        assert!(bare.verbose);

        let number = parse_cli_config(&argv(&["--from-pr", "123"]));
        assert_eq!(number.from_pr.as_deref(), Some("123"));
        assert!(number.unimplemented_reasons(false).is_empty());

        let url = parse_cli_config(&argv(&["--from-pr=https://github.com/acme/repo/pull/9"]));
        assert_eq!(
            url.from_pr.as_deref(),
            Some("https://github.com/acme/repo/pull/9")
        );
    }

    #[test]
    fn parse_bare_resume_does_not_consume_the_next_option_like_commander() {
        let short = parse_cli_config(&argv(&["-r", "--verbose"]));
        assert_eq!(short.resume.as_deref(), Some(""));
        assert!(short.verbose);

        let long = parse_cli_config(&argv(&["--resume", "--verbose"]));
        assert_eq!(long.resume.as_deref(), Some(""));
        assert!(long.verbose);

        let attached = parse_cli_config(&argv(&["-rfind-me"]));
        assert_eq!(attached.resume.as_deref(), Some("find-me"));

        let equals_empty = parse_cli_config(&argv(&["--resume=", "prompt"]));
        assert_eq!(equals_empty.resume.as_deref(), Some(""));
        assert_eq!(equals_empty.prompt.as_deref(), Some("prompt"));

        let unknown = parse_cli_config(&argv(&["--resume-later"]));
        assert_eq!(unknown.resume, None);
        assert_eq!(unknown.unknown_flags, vec!["--resume-later"]);
    }

    #[test]
    fn parse_debug_filter_and_debug_file() {
        let c = parse_cli_config(&argv(&["--debug=api,hooks"]));
        assert!(c.debug);
        assert_eq!(c.debug_filter.as_deref(), Some("api,hooks"));
        assert!(!c.debug_to_stderr);

        let c = parse_cli_config(&argv(&["-d", "mcp", "--debug-file", "/tmp/x.log"]));
        assert!(c.debug);
        assert_eq!(c.debug_filter.as_deref(), Some("mcp"));
        assert_eq!(
            c.debug_file.as_deref(),
            Some(std::path::Path::new("/tmp/x.log"))
        );

        let c = parse_cli_config(&argv(&["-d2e"]));
        assert!(c.debug);
        assert!(c.debug_to_stderr);
    }

    #[test]
    fn parse_variadic_mcp_configs_and_strict_flag_like_commander() {
        let config = parse_cli_config(&argv(&[
            "--mcp-config",
            "one.json",
            "{\"mcpServers\":{}}",
            "--strict-mcp-config",
        ]));
        assert_eq!(config.mcp_config, vec!["one.json", "{\"mcpServers\":{}}"]);
        assert!(config.strict_mcp_config);
        assert!(config.unimplemented_reasons(false).is_empty());
    }

    /// CC `main.tsx:5400-5419`: with an exact `-p`/`--print` anywhere in argv
    /// and no `cc://` URL, the subcommands are never registered, so commander
    /// takes the word as the prompt (commander 12.1.0, Node and Bun). A
    /// `cc://` argument registers them; a bridge word as the first argument
    /// is `entrypoints/cli.tsx:119-126`'s fast path, ahead of `-p`.
    #[test]
    fn print_mode_takes_subcommand_words_as_the_prompt_like_official() {
        let parsed = |args: &[&str]| {
            let config = parse_cli_config(&argv(args));
            (config.subcommand, config.prompt)
        };
        let prompt = |word: &str| (None, Some(word.to_string()));
        assert_eq!(parsed(&["-p", "doctor"]), prompt("doctor"));
        assert_eq!(parsed(&["doctor", "-p"]), prompt("doctor"));
        assert_eq!(parsed(&["--model", "x", "doctor", "-p"]), prompt("doctor"));
        assert_eq!(parsed(&["-p", "doctor", "extra"]), prompt("doctor"));
        assert_eq!(parsed(&["--print", "mcp"]), prompt("mcp"));
        assert_eq!(parsed(&["-p", "rc"]), prompt("rc"));
        // The commands are registered then, and only the first operand names one.
        assert_eq!(parsed(&["-p", "cc://host", "doctor"]), prompt("cc://host"));
        assert_eq!(parsed(&["hello", "doctor"]), prompt("hello"));
        assert_eq!(parsed(&["rc", "-p"]).0.as_deref(), Some("rc"));
        assert_eq!(
            parsed(&["--verbose", "doctor"]).0.as_deref(),
            Some("doctor")
        );
    }

    /// CC `main.tsx:3641-3648`: `--init-only` wins over `--init` and
    /// `--maintenance`, which before it only gate the interactive
    /// SessionStart hooks (`:3486-3490`).
    #[test]
    fn init_only_is_live_and_takes_init_and_maintenance_along() {
        for args in [
            &["--init-only"][..],
            &["--init-only", "--init"],
            &["--init-only", "--maintenance"],
        ] {
            let config = parse_cli_config(&argv(args));
            assert!(config.unimplemented_reasons(true).is_empty(), "{args:?}");
        }
        let init = parse_cli_config(&argv(&["--init"]));
        assert_eq!(init.unimplemented_reasons(true), vec!["--init".to_string()]);
    }
}
