//! `claude mcp add`.
//! Maps to: CC `commands/mcp/addCommand.ts`.

use crate::cli::exit::{cli_error, cli_ok};
use crate::services::mcp::config::add_mcp_config;
use crate::services::mcp::types::{ConfigScope, ScopedMcpServerConfig, Transport};
use crate::utils::commander::{Command, Invocation};
use crate::utils::process_env::JsTruthy;
use serde_json::{Map, Value};

/// Maps to: CC `registerMcpAddCommand` (`addCommand.ts:33-280`). The scope's
/// default `local` is [`crate::services::mcp::utils::ensure_config_scope`]'s.
pub fn register_mcp_add_command(mcp: Command) -> Command {
    let add_command = Command::new("add")
        .description(concat!(
            "Add an MCP server to Claude Code.\n\n",
            "Examples:\n",
            "  # Add HTTP server:\n",
            "  claude mcp add --transport http sentry https://mcp.sentry.dev/mcp\n\n",
            "  # Add HTTP server with headers:\n",
            "  claude mcp add --transport http corridor https://app.corridor.dev/api/mcp --header \"Authorization: Bearer ...\"\n\n",
            "  # Add stdio server with environment variables:\n",
            "  claude mcp add -e API_KEY=xxx my-server -- npx my-mcp-server\n\n",
            "  # Add stdio server with subprocess flags:\n",
            "  claude mcp add my-server -- my-command --some-flag arg1",
        ))
        .argument("<name>", "")
        .argument("<commandOrUrl>", "")
        .argument("[args...]", "")
        .option(
            "-s, --scope <scope>",
            "Configuration scope (local, user, or project)",
        )
        .default_value("\"local\"")
        .option(
            "-t, --transport <transport>",
            "Transport type (stdio, sse, http). Defaults to stdio if not specified.",
        )
        .option(
            "-e, --env <env...>",
            "Set environment variables (e.g. -e KEY=value)",
        )
        .option(
            "-H, --header <header...>",
            "Set WebSocket headers (e.g. -H \"X-Api-Key: abc123\" -H \"X-Custom: value\")",
        )
        .option("--client-id <clientId>", "OAuth client ID for HTTP/SSE servers")
        .option(
            "--client-secret",
            "Prompt for OAuth client secret (or set MCP_CLIENT_SECRET env var)",
        )
        .option(
            "--callback-port <port>",
            "Fixed port for OAuth callback (for servers requiring pre-registered redirect URIs)",
        )
        .action(|invocation, _| match add(invocation) {
            Ok(code) => code,
            Err(error) => cli_error(Some(&error.to_string())),
        });
    // `--xaa` is taken either way and hidden while XAA is off.
    let add_command = if crate::services::mcp::xaa_idp_login::is_xaa_enabled() {
        add_command.option(
            "--xaa",
            "Enable XAA (SEP-990) for this server. Requires 'claude mcp xaa setup' first. Also requires --client-id and --client-secret (for the MCP server's AS).",
        )
    } else {
        add_command.hidden_option("--xaa")
    };
    mcp.command(add_command)
}

/// The command's action (`addCommand.ts:81-279`).
fn add(options: &Invocation) -> anyhow::Result<i32> {
    let name = options.args.first().map(String::as_str).unwrap_or_default();
    let command_or_url = options.args.get(1).map(String::as_str).unwrap_or_default();
    let args = options.args.get(2..).unwrap_or_default();

    if name.is_empty() {
        return Ok(cli_error(Some(
            "Error: Server name is required.\nUsage: claude mcp add <name> <command> [args...]",
        )));
    }
    if command_or_url.is_empty() {
        return Ok(cli_error(Some(
            "Error: Command is required when server name is provided.\nUsage: claude mcp add <name> <command> [args...]",
        )));
    }

    let scope =
        crate::services::mcp::utils::ensure_config_scope(options.value("--scope").as_deref())?;
    let transport_option = options.value("--transport");
    let transport = crate::services::mcp::utils::ensure_transport(transport_option.as_deref())?;

    // XAA fail-fast: validate at add-time, not auth-time.
    let xaa = options.flag("--xaa");
    if xaa && !crate::services::mcp::xaa_idp_login::is_xaa_enabled() {
        return Ok(cli_error(Some(
            "Error: --xaa requires CLAUDE_CODE_ENABLE_XAA=1 in your environment",
        )));
    }
    let client_id = options.value("--client-id").truthy();
    let client_secret_flag = options.flag("--client-secret");
    if xaa {
        let mut missing = Vec::new();
        if client_id.is_none() {
            missing.push("--client-id");
        }
        if !client_secret_flag {
            missing.push("--client-secret");
        }
        if crate::services::mcp::xaa_idp_login::get_xaa_idp_settings().is_none() {
            missing.push("'claude mcp xaa setup' (settings.xaaIdp not configured)");
        }
        if !missing.is_empty() {
            return Ok(cli_error(Some(&format!(
                "Error: --xaa requires: {}",
                missing.join(", ")
            ))));
        }
    }

    let transport_explicit = transport_option.is_some();
    // A command that looks like a URL is likely a mistake.
    let looks_like_url = command_or_url.starts_with("http://")
        || command_or_url.starts_with("https://")
        || command_or_url.starts_with("localhost")
        || command_or_url.ends_with("/sse")
        || command_or_url.ends_with("/mcp");

    crate::services::analytics::log_event(
        "tengu_mcp_add",
        serde_json::json!({
            "type": transport.as_str(),
            "scope": scope.as_str(),
            "source": "command",
            "transport": transport.as_str(),
            "transportExplicit": transport_explicit,
            "looksLikeUrl": looks_like_url,
        }),
    );

    if matches!(transport, Transport::Sse | Transport::Http) {
        add_remote(
            options,
            name,
            command_or_url,
            scope,
            transport,
            client_id,
            xaa,
        )?;
    } else {
        if client_id.is_some()
            || client_secret_flag
            || options.value("--callback-port").truthy().is_some()
            || xaa
        {
            eprintln!(
                "Warning: --client-id, --client-secret, --callback-port, and --xaa are only supported for HTTP/SSE transports and will be ignored for stdio."
            );
        }
        if !transport_explicit && looks_like_url {
            eprintln!(
                "\nWarning: The command \"{command_or_url}\" looks like a URL, but is being interpreted as a stdio server as --transport was not specified."
            );
            eprintln!(
                "If this is an HTTP server, use: claude mcp add --transport http {name} {command_or_url}"
            );
            eprintln!(
                "If this is an SSE server, use: claude mcp add --transport sse {name} {command_or_url}"
            );
        }

        let env = crate::utils::env_utils::parse_env_vars(&options.values("--env"))?;
        add_mcp_config(
            name,
            &serde_json::json!({
                "type": "stdio",
                "command": command_or_url,
                "args": args,
                "env": env,
            }),
            scope,
        )?;
        println!(
            "Added stdio MCP server {name} with command: {command_or_url} {} to {} config",
            args.join(" "),
            scope.as_str()
        );
    }
    Ok(cli_ok(Some(&format!(
        "File modified: {}",
        crate::services::mcp::utils::describe_mcp_config_file_path(scope)
    ))))
}

/// The SSE and HTTP branches (`addCommand.ts:147-238`).
fn add_remote(
    options: &Invocation,
    name: &str,
    url: &str,
    scope: ConfigScope,
    transport: Transport,
    client_id: Option<String>,
    xaa: bool,
) -> anyhow::Result<()> {
    let header_words = options.values("--header");
    let headers = if header_words.is_empty() {
        None
    } else {
        Some(crate::services::mcp::utils::parse_headers(&header_words)?)
    };

    // `parseInt`, dropped when it is `NaN` or 0.
    let callback_port = options
        .value("--callback-port")
        .truthy()
        .map(|port| crate::utils::string_utils::js_parse_int(&port, Some(10)))
        .filter(|port| port.is_finite() && *port != 0.0);
    let oauth = (client_id.is_some() || callback_port.is_some() || xaa).then(|| {
        let mut oauth = Map::new();
        if let Some(client_id) = &client_id {
            oauth.insert("clientId".into(), Value::from(client_id.as_str()));
        }
        if let Some(port) = callback_port {
            oauth.insert(
                "callbackPort".into(),
                crate::utils::zod::js_number_to_json(port),
            );
        }
        if xaa {
            oauth.insert("xaa".into(), Value::Bool(true));
        }
        Value::Object(oauth)
    });

    let client_secret = if options.flag("--client-secret") && client_id.is_some() {
        Some(crate::services::mcp::auth::read_client_secret()?)
    } else {
        None
    };

    let mut config = Map::new();
    config.insert("type".into(), Value::from(transport.as_str()));
    config.insert("url".into(), Value::from(url));
    if let Some(headers) = &headers {
        config.insert("headers".into(), serde_json::json!(headers));
    }
    if let Some(oauth) = oauth {
        config.insert("oauth".into(), oauth);
    }
    let config = Value::Object(config);
    add_mcp_config(name, &config, scope)?;

    if let Some(secret) = client_secret.truthy() {
        let typed: crate::utils::config::McpServerConfig = serde_json::from_value(config)?;
        crate::services::mcp::auth::save_mcp_client_secret(
            name,
            &ScopedMcpServerConfig::from_config(scope, &typed),
            &secret,
        )?;
    }

    let label = if transport == Transport::Sse {
        "SSE"
    } else {
        "HTTP"
    };
    println!(
        "Added {label} MCP server {name} with URL: {url} to {} config",
        scope.as_str()
    );
    if let Some(headers) = &headers {
        println!(
            "Headers: {}",
            crate::utils::slow_operations::json_stringify(&serde_json::json!(headers), 2)
        );
    }
    Ok(())
}
