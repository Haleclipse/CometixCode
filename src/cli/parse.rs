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

/// Maps to: CC `main.tsx:1318-1671` and `:5192-5213`, `:5270-5327`, the
/// program's own declarations, which only its help reads: its argv is parsed
/// by [`parse_cli_config`]. Hidden options are not listed here. The usage line
/// names this binary.
pub(super) fn root_command() -> Command {
    use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
    let permission_modes: &[&str] = if feature_enabled(FeatureFlag::TranscriptClassifier) {
        &[
            "acceptEdits",
            "bypassPermissions",
            "default",
            "dontAsk",
            "plan",
            "auto",
        ]
    } else {
        &[
            "acceptEdits",
            "bypassPermissions",
            "default",
            "dontAsk",
            "plan",
        ]
    };
    let mut program = Command::new("cometix")
        .description("Claude Code - starts an interactive session by default, use -p/--print for non-interactive output")
        .argument("[prompt]", "Your prompt")
        // The default action, so there is no `help` command beside the others.
        .action(|_, _| 0)
        .option("-d, --debug [filter]", "Enable debug mode with optional category filtering (e.g., \"api,hooks\" or \"!1p,!file\")")
        .option("--debug-file <path>", "Write debug logs to a specific file path (implicitly enables debug mode)")
        .option("--verbose", "Override verbose mode setting from config")
        .option("-p, --print", "Print response and exit (useful for pipes). Note: The workspace trust dialog is skipped when Claude is run with the -p mode. Only use this flag in directories you trust.")
        .option("--bare", "Minimal mode: skip hooks, LSP, plugin sync, attribution, auto-memory, background prefetches, keychain reads, and CLAUDE.md auto-discovery. Sets CLAUDE_CODE_SIMPLE=1. Anthropic auth is strictly ANTHROPIC_API_KEY or apiKeyHelper via --settings (OAuth and keychain are never read). 3P providers (Bedrock/Vertex/Foundry) use their own credentials. Skills still resolve via /skill-name. Explicitly provide context via: --system-prompt[-file], --append-system-prompt[-file], --add-dir (CLAUDE.md dirs), --mcp-config, --settings, --agents, --plugin-dir.")
        .option("--output-format <format>", "Output format (only works with --print): \"text\" (default), \"json\" (single result), or \"stream-json\" (realtime streaming)")
        .choices(&["text", "json", "stream-json"])
        .option("--json-schema <schema>", "JSON Schema for structured output validation. Example: {\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\"}},\"required\":[\"name\"]}")
        .option("--include-hook-events", "Include all hook lifecycle events in the output stream (only works with --output-format=stream-json)")
        .option("--include-partial-messages", "Include partial message chunks as they arrive (only works with --print and --output-format=stream-json)")
        .option("--input-format <format>", "Input format (only works with --print): \"text\" (default), or \"stream-json\" (realtime streaming input)")
        .choices(&["text", "stream-json"])
        .option("--mcp-debug", "[DEPRECATED. Use --debug instead] Enable MCP debug mode (shows MCP server errors)")
        .option("--dangerously-skip-permissions", "Bypass all permission checks. Recommended only for sandboxes with no internet access.")
        .option("--allow-dangerously-skip-permissions", "Enable bypassing all permission checks as an option, without it being enabled by default. Recommended only for sandboxes with no internet access.")
        .option("--max-budget-usd <amount>", "Maximum dollar amount to spend on API calls (only works with --print)")
        .option("--replay-user-messages", "Re-emit user messages from stdin back on stdout for acknowledgment (only works with --input-format=stream-json and --output-format=stream-json)")
        .option("--allowedTools, --allowed-tools <tools...>", "Comma or space-separated list of tool names to allow (e.g. \"Bash(git:*) Edit\")")
        .option("--tools <tools...>", "Specify the list of available tools from the built-in set. Use \"\" to disable all tools, \"default\" to use all tools, or specify tool names (e.g. \"Bash,Edit,Read\").")
        .option("--disallowedTools, --disallowed-tools <tools...>", "Comma or space-separated list of tool names to deny (e.g. \"Bash(git:*) Edit\")")
        .option("--mcp-config <configs...>", "Load MCP servers from JSON files or strings (space-separated)")
        .option("--system-prompt <prompt>", "System prompt to use for the session")
        .option("--append-system-prompt <prompt>", "Append a system prompt to the default system prompt")
        .option("--permission-mode <mode>", "Permission mode to use for the session")
        .choices(permission_modes)
        .option("-c, --continue", "Continue the most recent conversation in the current directory")
        .option("-r, --resume [value]", "Resume a conversation by session ID, or open interactive picker with optional search term")
        .option("--fork-session", "When resuming, create a new session ID instead of reusing the original (use with --resume or --continue)")
        .option("--from-pr [value]", "Resume a session linked to a PR by PR number/URL, or open interactive picker with optional search term")
        .option("--no-session-persistence", "Disable session persistence - sessions will not be saved to disk and cannot be resumed (only works with --print)")
        .option("--model <model>", "Model for the current session. Provide an alias for the latest model (e.g. 'sonnet' or 'opus') or a model's full name (e.g. 'claude-sonnet-4-6').")
        .option("--effort <level>", "Effort level for the current session (low, medium, high, max)")
        .option("--agent <agent>", "Agent for the current session. Overrides the 'agent' setting.")
        .option("--betas <betas...>", "Beta headers to include in API requests (API key users only)")
        .option("--fallback-model <model>", "Enable automatic fallback to specified model when default model is overloaded (only works with --print)")
        .option("--settings <file-or-json>", "Path to a settings JSON file or a JSON string to load additional settings from")
        .option("--add-dir <directories...>", "Additional directories to allow tool access to")
        .option("--ide", "Automatically connect to IDE on startup if exactly one valid IDE is available")
        .option("--strict-mcp-config", "Only use MCP servers from --mcp-config, ignoring all other MCP configurations")
        .option("--session-id <uuid>", "Use a specific session ID for the conversation (must be a valid UUID)")
        .option("-n, --name <name>", "Set a display name for this session (shown in /resume and terminal title)")
        .option("--agents <json>", "JSON object defining custom agents (e.g. '{\"reviewer\": {\"description\": \"Reviews code\", \"prompt\": \"You are a code reviewer\"}}')")
        .option("--setting-sources <sources>", "Comma-separated list of setting sources to load (user, project, local).")
        .option("--plugin-dir <path>", "Load plugins from a directory for this session only (repeatable: --plugin-dir A --plugin-dir B)")
        .default_value("[]")
        .option("--disable-slash-commands", "Disable all skills")
        .option("--chrome", "Enable Claude in Chrome integration")
        .option("--no-chrome", "Disable Claude in Chrome integration")
        .option("--file <specs...>", "File resources to download at startup. Format: file_id:relative_path (e.g., --file file_abc:doc.txt file_def:img.png)")
        .option("-v, --version", "Output the version number")
        .option("-w, --worktree [name]", "Create a new git worktree for this session (optionally specify a name)")
        .option("--tmux", "Create a tmux session for the worktree (requires --worktree). Uses iTerm2 native panes when available; use --tmux=classic for traditional tmux.");
    if feature_enabled(FeatureFlag::Proactive) || feature_enabled(FeatureFlag::Kairos) {
        program = program.option("--proactive", "Start in proactive autonomous mode");
    }
    if feature_enabled(FeatureFlag::UdsInbox) {
        program = program.option(
            "--messaging-socket-path <path>",
            "Unix domain socket path for the UDS messaging server (defaults to a tmp path)",
        );
    }
    if feature_enabled(FeatureFlag::Kairos) || feature_enabled(FeatureFlag::KairosBrief) {
        program = program.option(
            "--brief",
            "Enable SendUserMessage tool for agent-to-user communication",
        );
    }
    program
}

/// Maps to: CC `main.tsx:5421-6219`, the commands commander registers for the
/// program. One with no action is not ported yet. Not registered here: the
/// commands behind `DIRECT_CONNECT`, `SSH_REMOTE` and `KAIROS`, and the
/// ant-only ones.
pub fn program_commands() -> Command {
    use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
    // CC `main.tsx:5429-5443`.
    let serve = Command::new("serve")
        .description("Start the Claude Code MCP server")
        .option("-d, --debug", "Enable debug mode")
        .option("--verbose", "Override verbose mode setting from config")
        .action(|invocation, rt| {
            crate::cli::handlers::mcp::mcp_serve_handler(
                invocation.flag("--debug"),
                invocation.flag("--verbose"),
                rt,
            )
        });
    let mut mcp = crate::commands::mcp::add_command::register_mcp_add_command(
        Command::new("mcp")
            .description("Configure and manage MCP servers")
            .command(serve),
    );
    if crate::services::mcp::xaa_idp_login::is_xaa_enabled() {
        mcp = crate::commands::mcp::xaa_idp_command::register_mcp_xaa_idp_command(mcp);
    }
    // CC `main.tsx:5452-5528`.
    let mcp = mcp
        .command(
            Command::new("remove")
                .description("Remove an MCP server")
                .argument("<name>", "")
                .option(
                    "-s, --scope <scope>",
                    "Configuration scope (local, user, or project) - if not specified, removes from whichever scope it exists in",
                )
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
                .description("List configured MCP servers. Note: The workspace trust dialog is skipped and stdio servers from .mcp.json are spawned for health checks. Only use this command in directories you trust.")
                .action(|_, rt| rt.block_on(crate::cli::handlers::mcp::mcp_list_handler())),
        )
        .command(
            Command::new("get")
                .description("Get details about an MCP server. Note: The workspace trust dialog is skipped and stdio servers from .mcp.json are spawned for health checks. Only use this command in directories you trust.")
                .argument("<name>", "")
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
                .description("Add an MCP server (stdio or SSE) with a JSON string")
                .argument("<name>", "")
                .argument("<json>", "")
                .option(
                    "-s, --scope <scope>",
                    "Configuration scope (local, user, or project)",
                )
                .default_value("\"local\"")
                .option(
                    "--client-secret",
                    "Prompt for OAuth client secret (or set MCP_CLIENT_SECRET env var)",
                )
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
                .description("Import MCP servers from Claude Desktop (Mac and WSL only)")
                .option(
                    "-s, --scope <scope>",
                    "Configuration scope (local, user, or project)",
                )
                .default_value("\"local\"")
                .action(|invocation, rt| {
                    crate::cli::handlers::mcp::mcp_add_from_desktop_handler(
                        invocation.value("--scope").as_deref(),
                        rt,
                    )
                }),
        )
        .command(
            Command::new("reset-project-choices")
                .description("Reset all approved and rejected project-scoped (.mcp.json) servers within this project")
                .action(|_, _| crate::cli::handlers::mcp::mcp_reset_choices_handler()),
        );
    // CC `main.tsx:5741-5789`.
    let auth = Command::new("auth")
        .description("Manage authentication")
        .command(
            Command::new("login")
                .description("Sign in to your Anthropic account")
                .option(
                    "--email <email>",
                    "Pre-populate email address on the login page",
                )
                .option("--sso", "Force SSO login flow")
                .option(
                    "--console",
                    "Use Anthropic Console (API usage billing) instead of Claude subscription",
                )
                .option("--claudeai", "Use Claude subscription (default)")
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
                .description("Show authentication status")
                .option("--json", "Output as JSON (default)")
                .option("--text", "Output as human-readable text")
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
                .description("Log out from your Anthropic account")
                .action(|_, rt| rt.block_on(crate::cli::handlers::auth::auth_logout())),
        );
    // CC `main.tsx:5797-6015`; `--cowork` is `hideHelp()`.
    let marketplace = Command::new("marketplace")
        .description("Manage Claude Code marketplaces")
        .command(
            Command::new("add")
                .description("Add a marketplace from a URL, path, or GitHub repo")
                .argument("<source>", "")
                .hidden_option("--cowork")
                .option(
                    "--sparse <paths...>",
                    "Limit checkout to specific directories via git sparse-checkout (for monorepos). Example: --sparse .claude-plugin plugins",
                )
                .option(
                    "--scope <scope>",
                    "Where to declare the marketplace: user (default), project, or local",
                )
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
                .description("List all configured marketplaces")
                .option("--json", "Output as JSON")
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
                .description("Remove a configured marketplace")
                .argument("<name>", "")
                .hidden_option("--cowork")
                .action(|invocation, rt| {
                    rt.block_on(crate::cli::handlers::plugins::marketplace_remove_handler(
                        first_argument(invocation),
                    ))
                }),
        )
        .command(
            Command::new("update")
                .description("Update marketplace(s) from their source - updates all if no name specified")
                .argument("[name]", "")
                .hidden_option("--cowork")
                .action(|invocation, rt| {
                    rt.block_on(crate::cli::handlers::plugins::marketplace_update_handler(
                        invocation.args.first().map(String::as_str),
                    ))
                }),
        );
    let plugin = Command::new("plugin")
        .alias("plugins")
        .description("Manage Claude Code plugins")
        .command(
            Command::new("validate")
                .description("Validate a plugin or marketplace manifest")
                .argument("<path>", "")
                .hidden_option("--cowork")
                .action(|invocation, rt| {
                    rt.block_on(crate::cli::handlers::plugins::plugin_validate_handler(
                        first_argument(invocation),
                    ))
                }),
        )
        .command(
            Command::new("list")
                .description("List installed plugins")
                .option("--json", "Output as JSON")
                .option(
                    "--available",
                    "Include available plugins from marketplaces (requires --json)",
                )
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
                .description("Install a plugin from available marketplaces (use plugin@marketplace for specific marketplace)")
                .argument("<plugin>", "")
                .option("-s, --scope <scope>", "Installation scope: user, project, or local")
                .default_value("\"user\"")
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
                .description("Uninstall an installed plugin")
                .argument("<plugin>", "")
                .option("-s, --scope <scope>", "Uninstall from scope: user, project, or local")
                .default_value("\"user\"")
                .option(
                    "--keep-data",
                    "Preserve the plugin's persistent data directory (~/.claude/plugins/data/{id}/)",
                )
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
                .description("Enable a disabled plugin")
                .argument("<plugin>", "")
                .option(
                    "-s, --scope <scope>",
                    "Installation scope: user, project, local (default: auto-detect)",
                )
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
                .description("Disable an enabled plugin")
                .argument("[plugin]", "")
                .option("-a, --all", "Disable all enabled plugins")
                .option(
                    "-s, --scope <scope>",
                    "Installation scope: user, project, local (default: auto-detect)",
                )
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
                .description("Update a plugin to the latest version (restart required to apply)")
                .argument("<plugin>", "")
                .option(
                    "-s, --scope <scope>",
                    "Installation scope: user, project, local, managed (default: user)",
                )
                .hidden_option("--cowork")
                .action(|invocation, rt| {
                    rt.block_on(crate::cli::handlers::plugins::plugin_update_handler(
                        first_argument(invocation),
                        invocation.value("--scope"),
                        invocation.flag("--cowork"),
                    ))
                }),
        );

    let mut program = root_command().command(mcp).command(auth).command(plugin);
    program = program
        // CC `main.tsx:6019-6031`.
        .command(
            Command::new("setup-token")
                .description("Set up a long-lived authentication token (requires Claude subscription)")
                .action(|_, rt| crate::cli::handlers::util::setup_token_handler(rt)),
        )
        // CC `main.tsx:6034-6045`; `--setting-sources` is read eagerly from
        // argv by the startup flags.
        .command(
            Command::new("agents")
                .description("List configured agents")
                .option(
                    "--setting-sources <sources>",
                    "Comma-separated list of setting sources to load (user, project, local).",
                )
                .action(|_, _| crate::cli::handlers::agents::agents_handler()),
        );
    // CC also asks `getAutoModeEnabledStateIfCached() !== 'disabled'`
    // (`:6050`), which cannot answer 'disabled' here: configs are not readable
    // yet when the commands are registered.
    if feature_enabled(FeatureFlag::TranscriptClassifier) {
        // CC `main.tsx:6051-6091`.
        program = program.command(
            Command::new("auto-mode")
                .description("Inspect auto mode classifier configuration")
                .command(
                    Command::new("defaults")
                        .description("Print the default auto mode environment, allow, and deny rules as JSON")
                        .action(|_, _| {
                            crate::cli::handlers::auto_mode::auto_mode_defaults_handler()
                        }),
                )
                .command(
                    Command::new("config")
                        .description("Print the effective auto mode config as JSON: your settings where set, defaults otherwise")
                        .action(|_, _| crate::cli::handlers::auto_mode::auto_mode_config_handler()),
                )
                .command(
                    Command::new("critique")
                        .description("Get AI feedback on your custom auto mode rules")
                        .option("--model <model>", "Override which model is used")
                        .action(|invocation, rt| {
                            rt.block_on(
                                crate::cli::handlers::auto_mode::auto_mode_critique_handler(
                                    invocation.value("--model"),
                                ),
                            )
                        }),
                ),
        );
    }
    if feature_enabled(FeatureFlag::BridgeMode) {
        program = program.command(
            Command::new("remote-control")
                .alias("rc")
                .description(
                    "Connect your local environment for remote-control sessions via claude.ai/code",
                )
                .hidden(),
        );
    }
    program
        // CC `main.tsx:6138-6151`.
        .command(
            Command::new("doctor")
                .description("Check the health of your Claude Code auto-updater. Note: The workspace trust dialog is skipped and stdio servers from .mcp.json are spawned for health checks. Only use this command in directories you trust.")
                .action(|_, rt| crate::cli::handlers::util::doctor_handler(rt)),
        )
        .command(
            Command::new("update")
                .alias("upgrade")
                .description("Check for updates and install if available")
                .action(|_, _| crate::cli::update::update()),
        )
        // CC `main.tsx:6206-6223`.
        .command(
            Command::new("install")
                .description("Install Claude Code native build. Use [target] to specify version (stable, latest, or specific version)")
                .argument("[target]", "")
                .option("--force", "Force installation even if already installed")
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

/// CC `main.tsx:5400-5419`: with `-p` or `--print` anywhere in argv and no
/// `cc://` / `cc+unix://` URL, the subcommands are never registered, so
/// commander takes their words as the prompt and help lists none.
pub(super) fn print_skips_subcommands(argv: &[String]) -> bool {
    argv.iter().any(|arg| arg == "-p" || arg == "--print")
        && !argv
            .iter()
            .any(|arg| arg.starts_with("cc://") || arg.starts_with("cc+unix://"))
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

    let print_skips_subcommands = print_skips_subcommands(argv);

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
