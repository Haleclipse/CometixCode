//! The `claude mcp` handlers.
//! Maps to: CC `cli/handlers/mcp.tsx`.

use crate::cli::exit::{cli_error, cli_ok};
use crate::services::mcp::client::{connect_to_server, get_mcp_server_connection_batch_size};
use crate::services::mcp::config::{get_all_mcp_configs, get_mcp_config_by_name_readonly};
use crate::services::mcp::types::{McpServerConnectionType, ScopedMcpServerConfig, Transport};
use crate::services::mcp::utils::get_scope_label;
use crate::utils::process_env::JsTruthy;
use futures::StreamExt as _;

/// Maps to: CC `checkMcpServerHealth` (`mcp.tsx:56-72`). Connecting here
/// reports a failure instead of throwing one.
async fn check_mcp_server_health(name: &str, server: &ScopedMcpServerConfig) -> &'static str {
    match connect_to_server(name, server).await.connection_type() {
        McpServerConnectionType::Connected => "✓ Connected",
        McpServerConnectionType::NeedsAuth => "! Needs authentication",
        _ => "✗ Failed to connect",
    }
}

/// Maps to: CC `mcpListHandler` (`mcp.tsx:189-234`).
pub async fn mcp_list_handler() -> i32 {
    crate::services::analytics::log_event("tengu_mcp_list", serde_json::json!({}));
    let project_config = crate::utils::config::get_current_project_config();
    let configs = match get_all_mcp_configs(&project_config).await {
        Ok(configs) => configs.servers,
        Err(error) => return cli_error(Some(&error.to_string())),
    };
    if configs.is_empty() {
        println!("No MCP servers configured. Use `claude mcp add` to add a server.");
    } else {
        println!("Checking MCP server health...\n");

        // Check servers concurrently. As `pMap`: a finished check frees its
        // place at once, and the results keep the config's order.
        let mut results: Vec<_> = futures::stream::iter(configs.into_iter().enumerate())
            .map(|(index, (name, server))| async move {
                let status = check_mcp_server_health(&name, &server).await;
                (index, name, server, status)
            })
            .buffer_unordered(get_mcp_server_connection_batch_size())
            .collect()
            .await;
        results.sort_by_key(|(index, ..)| *index);

        for (_, name, server, status) in results {
            let url = server.url.as_deref().unwrap_or("undefined");
            // Intentionally excluding sse-ide servers here since they're internal
            match server.transport {
                Transport::Sse => println!("{name}: {url} (SSE) - {status}"),
                Transport::Http => println!("{name}: {url} (HTTP) - {status}"),
                Transport::ClaudeAiProxy => println!("{name}: {url} - {status}"),
                Transport::Stdio => println!(
                    "{name}: {} {} - {status}",
                    server.command.as_deref().unwrap_or("undefined"),
                    server.args.join(" ")
                ),
                _ => {}
            }
        }
    }
    // Use gracefulShutdown to properly clean up MCP server connections
    crate::utils::graceful_shutdown::graceful_shutdown(0, "other");
    0
}

/// Maps to: CC `mcpGetHandler` (`mcp.tsx:237-331`).
pub async fn mcp_get_handler(name: &str) -> i32 {
    crate::services::analytics::log_event("tengu_mcp_get", serde_json::json!({ "name": name }));
    let Some(server) = get_mcp_config_by_name_readonly(name) else {
        return cli_error(Some(&format!("No MCP server found with name: {name}")));
    };

    println!("{name}:");
    println!("  Scope: {}", get_scope_label(server.scope));

    // Check server health
    let status = check_mcp_server_health(name, &server).await;
    println!("  Status: {status}");

    // Intentionally excluding sse-ide servers here since they're internal
    match server.transport {
        Transport::Sse | Transport::Http => {
            println!("  Type: {}", server.transport.as_str());
            println!("  URL: {}", server.url.as_deref().unwrap_or("undefined"));
            if !server.headers.is_empty() {
                println!("  Headers:");
                for (key, value) in &server.headers {
                    println!("    {key}: {value}");
                }
            }
            print_oauth(name, &server);
        }
        Transport::Stdio => {
            println!("  Type: stdio");
            println!(
                "  Command: {}",
                server.command.as_deref().unwrap_or("undefined")
            );
            println!("  Args: {}", server.args.join(" "));
            if !server.env.is_empty() {
                println!("  Environment:");
                for (key, value) in &server.env {
                    println!("    {key}={value}");
                }
            }
        }
        _ => {}
    }
    println!(
        "\nTo remove this server, run: claude mcp remove \"{name}\" -s {}",
        server.scope.as_str()
    );
    // Use gracefulShutdown to properly clean up MCP server connections
    crate::utils::graceful_shutdown::graceful_shutdown(0, "other");
    0
}

/// The `OAuth:` line of `mcp get` (`mcp.tsx:270-281`, `:295-306`).
fn print_oauth(name: &str, server: &ScopedMcpServerConfig) {
    let Some(oauth) = server.oauth.as_ref() else {
        return;
    };
    let client_id = oauth
        .get("clientId")
        .is_some_and(crate::utils::zod::js_to_boolean);
    let callback_port = oauth
        .get("callbackPort")
        .filter(|port| crate::utils::zod::js_to_boolean(port));
    if !client_id && callback_port.is_none() {
        return;
    }
    let mut parts = Vec::new();
    if client_id {
        parts.push("client_id configured".to_string());
        let secret = crate::services::mcp::auth::get_mcp_client_config(name, server)
            .ok()
            .flatten()
            .truthy();
        if secret.is_some() {
            parts.push("client_secret configured".to_string());
        }
    }
    if let Some(port) = callback_port {
        parts.push(format!("callback_port {port}"));
    }
    println!("  OAuth: {}", parts.join(", "));
}

/// Maps to: CC `mcpResetChoicesHandler` (`mcp.tsx:443-455`).
pub fn mcp_reset_choices_handler() -> i32 {
    crate::services::analytics::log_event("tengu_mcp_reset_mcpjson_choices", serde_json::json!({}));
    let saved = crate::utils::config::save_current_project_config(|current| {
        current.enabled_mcpjson_servers = Some(Vec::new());
        current.disabled_mcpjson_servers = Some(Vec::new());
        current.enable_all_project_mcp_servers = Some(false);
    });
    if let Err(error) = saved {
        return cli_error(Some(&error.to_string()));
    }
    cli_ok(Some(
        "All project-scoped (.mcp.json) server approvals and rejections have been reset.\n\
         You will be prompted for approval next time you start Claude Code.",
    ))
}
