//! The `claude mcp` handlers.
//! Maps to: CC `cli/handlers/mcp.tsx`.

use crate::cli::exit::{cli_error, cli_ok};
use crate::components::mcp_server_desktop_import_dialog::MCPServerDesktopImportDialog;
use crate::keybindings::keybinding_provider_setup::KeybindingSetup;
use crate::services::mcp::client::{connect_to_server, get_mcp_server_connection_batch_size};
use crate::services::mcp::config::{
    add_mcp_config, get_all_mcp_configs, get_mcp_config_by_name_readonly, get_mcp_configs_by_scope,
    has_server, remove_mcp_config,
};
use crate::services::mcp::types::{
    ConfigScope, McpServerConnectionType, ScopedMcpServerConfig, Transport,
};
use crate::services::mcp::utils::{
    describe_mcp_config_file_path, ensure_config_scope, get_scope_label,
};
use crate::state::app_state::{AppStateProvider, ProviderChildren};
use crate::utils::process_env::JsTruthy;
use futures::StreamExt as _;
use indexmap::IndexMap;
use iocraft::prelude::*;
use serde_json::Value;
use std::io::{IsTerminal as _, Write as _};
use std::sync::{Arc, Mutex, PoisonError};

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
            if let Some(headers) = &server.headers {
                println!("  Headers:");
                for (key, value) in headers {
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
            if let Some(env) = &server.env {
                println!("  Environment:");
                for (key, value) in env {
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

/// Maps to: CC `mcpRemoveHandler` (`mcp.tsx:105-186`).
pub fn mcp_remove_handler(name: &str, scope: Option<String>) -> i32 {
    match remove(name, scope) {
        Ok(code) => code,
        Err(error) => cli_error(Some(&error.to_string())),
    }
}

fn remove(name: &str, scope: Option<String>) -> anyhow::Result<i32> {
    // Look up config before removing so we can clean up secure storage
    let server_before_removal = get_mcp_config_by_name_readonly(name);
    let cleanup_secure_storage = || -> anyhow::Result<()> {
        if let Some(server) = &server_before_removal
            && matches!(server.transport, Transport::Sse | Transport::Http)
        {
            crate::services::mcp::auth::clear_server_tokens_from_local_storage(name, server)?;
            crate::services::mcp::auth::clear_mcp_client_config(name, server)?;
        }
        Ok(())
    };
    let remove_from = |scope: ConfigScope| -> anyhow::Result<()> {
        crate::services::analytics::log_event(
            "tengu_mcp_delete",
            serde_json::json!({ "name": name, "scope": scope.as_str() }),
        );
        remove_mcp_config(name, scope)?;
        cleanup_secure_storage()
    };
    let file_modified = |scope: ConfigScope| {
        cli_ok(Some(&format!(
            "File modified: {}",
            describe_mcp_config_file_path(scope)
        )))
    };

    if let Some(scope) = scope.truthy() {
        let scope = ensure_config_scope(Some(&scope))?;
        remove_from(scope)?;
        println!("Removed MCP server {name} from {} config", scope.as_str());
        return Ok(file_modified(scope));
    }

    // If no scope specified, check where the server exists
    let project_config = crate::utils::config::get_current_project_config();
    let global_config = crate::utils::config::load_global_config();
    let in_mcp_json = get_mcp_configs_by_scope(ConfigScope::Project)
        .servers
        .contains_key(name);
    let mut scopes = Vec::new();
    if has_server(project_config.mcp_servers.as_ref(), name) {
        scopes.push(ConfigScope::Local);
    }
    if in_mcp_json {
        scopes.push(ConfigScope::Project);
    }
    if has_server(global_config.mcp_servers.as_ref(), name) {
        scopes.push(ConfigScope::User);
    }

    match scopes.as_slice() {
        [] => Ok(cli_error(Some(&format!(
            "No MCP server found with name: \"{name}\""
        )))),
        &[scope] => {
            remove_from(scope)?;
            println!(
                "Removed MCP server \"{name}\" from {} config",
                scope.as_str()
            );
            Ok(file_modified(scope))
        }
        several => {
            eprintln!("MCP server \"{name}\" exists in multiple scopes:");
            for &scope in several {
                eprintln!(
                    "  - {} ({})",
                    get_scope_label(scope),
                    describe_mcp_config_file_path(scope)
                );
            }
            eprintln!("\nTo remove from a specific scope, use:");
            for scope in several {
                eprintln!("  claude mcp remove \"{name}\" -s {}", scope.as_str());
            }
            Ok(cli_error(None))
        }
    }
}

/// Maps to: CC `mcpAddJsonHandler` (`mcp.tsx:334-393`).
pub fn mcp_add_json_handler(
    name: &str,
    json: &str,
    scope: Option<String>,
    client_secret: bool,
) -> i32 {
    match add_json(name, json, scope, client_secret) {
        Ok(code) => code,
        Err(error) => cli_error(Some(&error.to_string())),
    }
}

fn add_json(
    name: &str,
    json: &str,
    scope: Option<String>,
    client_secret: bool,
) -> anyhow::Result<i32> {
    let scope = ensure_config_scope(scope.as_deref())?;
    let parsed = crate::utils::json::safe_parse_json(Some(json), true);
    let kind = parsed.get("type").and_then(Value::as_str);
    let url = parsed.get("url").and_then(Value::as_str);
    let is_remote = matches!(kind, Some("sse" | "http")) && url.is_some();

    // Read secret before writing config so cancellation doesn't leave partial state
    let needs_secret = client_secret
        && is_remote
        && parsed
            .get("oauth")
            .is_some_and(|oauth| oauth.get("clientId").is_some());
    let secret = if needs_secret {
        Some(crate::services::mcp::auth::read_client_secret()?)
    } else {
        None
    };

    add_mcp_config(name, &parsed, scope)?;

    let transport_type = kind.filter(|kind| !kind.is_empty()).unwrap_or("stdio");

    if let (Some(secret), Some(kind), Some(url)) = (secret.truthy(), kind, url)
        && is_remote
    {
        let server = crate::utils::config::McpServerConfig {
            server_type: Some(kind.to_string()),
            url: Some(url.to_string()),
            ..Default::default()
        };
        crate::services::mcp::auth::save_mcp_client_secret(
            name,
            &ScopedMcpServerConfig::from_config(scope, &server),
            &secret,
        )?;
    }

    crate::services::analytics::log_event(
        "tengu_mcp_add",
        serde_json::json!({
            "scope": scope.as_str(),
            "source": "json",
            "type": transport_type,
        }),
    );

    Ok(cli_ok(Some(&format!(
        "Added {transport_type} MCP server {name} to {} config",
        scope.as_str()
    ))))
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

#[derive(Default, Props)]
struct DesktopImportMountProps {
    servers: IndexMap<String, Value>,
    scope: Option<ConfigScope>,
    written: Arc<Mutex<String>>,
}

/// CC's `onDone={() => unmount()}` (`mcp.tsx:429-431`), which here takes the
/// app handle a component holds.
#[component]
fn DesktopImportMount(
    props: &DesktopImportMountProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let mut app = hooks.use_app();
    let written = props.written.clone();
    // Ink's raw mode flags (`App.tsx:304-310`), as the interactive root's.
    hooks
        .use_context_mut::<SystemContext>()
        .set_keyboard_enhancement_flags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES);
    // `exitOnCtrlC: true` (`mcp.tsx:435`): Ink exits on the first Ctrl+C,
    // before any component sees it.
    hooks.use_terminal_events(move |event| {
        if let TerminalEvent::Key(KeyEvent {
            code: KeyCode::Char('c'),
            modifiers,
            kind,
            ..
        }) = event
            && kind != KeyEventKind::Release
            && modifiers.contains(KeyModifiers::CONTROL)
        {
            app.exit();
        }
    });
    element! {
        MCPServerDesktopImportDialog(
            servers: props.servers.clone(),
            scope: props.scope.unwrap_or(ConfigScope::Local),
            on_done: move |text: String| {
                *written.lock().unwrap_or_else(PoisonError::into_inner) = text;
                app.exit();
            },
        )
    }
}

/// Maps to: CC `mcpAddFromDesktopHandler` (`mcp.tsx:396-440`).
pub fn mcp_add_from_desktop_handler(scope: Option<&str>, rt: &tokio::runtime::Runtime) -> i32 {
    let scope = match ensure_config_scope(scope) {
        Ok(scope) => scope,
        Err(error) => return cli_error(Some(&error.to_string())),
    };
    crate::services::analytics::log_event(
        "tengu_mcp_add",
        serde_json::json!({
            "scope": scope.as_str(),
            "platform": crate::utils::platform::get_platform().as_str(),
            "source": "desktop",
        }),
    );
    let servers = match crate::utils::claude_desktop::read_claude_desktop_mcp_servers() {
        Ok(servers) => servers,
        Err(error) => return cli_error(Some(&error.to_string())),
    };
    if servers.is_empty() {
        return cli_ok(Some(
            "No MCP servers found in Claude Desktop configuration or configuration file does not exist.",
        ));
    }
    // CC renders on `process.stdin`: with no terminal there, Ink shows its raw
    // mode error and the process ends with 0.
    if !std::io::stdin().is_terminal() {
        eprintln!("Raw mode is not supported on the current process.stdin");
        return 0;
    }

    let written = Arc::new(Mutex::new(String::new()));
    let children = {
        let written = written.clone();
        ProviderChildren::new(move || {
            element! {
                KeybindingSetup {
                    DesktopImportMount(
                        servers: servers.clone(),
                        scope: Some(scope),
                        written: written.clone(),
                    )
                }
            }
            .into_any()
        })
    };
    let mut app = element! {
        ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
            AppStateProvider(children: children)
        }
    };
    // `exitOnCtrlC: true` (`:435`). Ink's App ends the early capture as it
    // mounts (`App.tsx:292-295`).
    crate::utils::early_input::stop_capturing_early_input();
    let rendered = rt.block_on(async {
        app.render_loop()
            .stdout(crate::utils::asciicast::RecordingStdout(std::io::stdout()))
            .await
    });
    if let Err(error) = rendered {
        return cli_error(Some(&error.to_string()));
    }
    let written = written.lock().unwrap_or_else(PoisonError::into_inner);
    print!("{written}");
    let _ = std::io::stdout().flush();
    0
}

/// Maps to: CC `mcpServeHandler` (`mcp.tsx:75-101`), with the steps of
/// `setup()` (`setup.ts`) this run reaches written out.
pub fn mcp_serve_handler(debug: bool, verbose: bool, rt: &tokio::runtime::Runtime) -> i32 {
    crate::services::analytics::log_event("tengu_mcp_start", serde_json::json!({}));
    let provided_cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(error) => return cli_error(Some(&error.to_string())),
    };
    if let Err(error) = std::fs::metadata(&provided_cwd) {
        if crate::utils::errors::is_fs_inaccessible(&error) {
            return cli_error(Some(&format!(
                "Error: Directory {} does not exist",
                provided_cwd.display()
            )));
        }
        return cli_error(Some(&error.to_string()));
    }

    let is_bare = crate::utils::env_utils::is_bare_mode();
    if !is_bare && crate::utils::agent_swarms_enabled::is_agent_swarms_enabled() {
        crate::utils::swarm::backends::teammate_mode_snapshot::capture_teammate_mode_snapshot();
    }
    crate::setup::restore_interrupted_terminal_backup(rt);
    let _ = crate::utils::hooks::hooks_config_snapshot::load_hooks_config_from_settings_sources();
    let cwd = provided_cwd.to_string_lossy();
    crate::utils::hooks::file_changed_watcher::initialize_file_changed_watcher(&cwd);
    // `setup.ts:315-329`.
    let sync_plugin_install = crate::bootstrap::state::get_is_non_interactive_session()
        && crate::utils::env_utils::is_env_truthy(
            crate::utils::process_env::var("CLAUDE_CODE_SYNC_PLUGIN_INSTALL").as_deref(),
        );
    if !is_bare {
        if !sync_plugin_install {
            if let Err(error) = crate::utils::plugins::load_plugin_hooks::load_plugin_hooks() {
                crate::utils::debug::log_for_debugging(&format!(
                    "Warning: Failed to load plugin hooks: {error}"
                ));
            }
            crate::utils::plugins::load_plugin_hooks::setup_plugin_hook_hot_reload();
        }
        crate::utils::session_file_access_hooks::register_session_file_access_hooks();
    }

    match rt.block_on(crate::entrypoints::mcp::start_mcp_server(
        &cwd, debug, verbose,
    )) {
        Ok(()) => 0,
        Err(error) => cli_error(Some(&format!("Error: Failed to start MCP server: {error}"))),
    }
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
