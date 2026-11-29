//! `/mcp` command seam.
//! Maps to official `src/commands/mcp/mcp.tsx`.
//!
//! Item-2 state delegates UI to `components/mcp/MCPSettings.tsx` and
//! `MCPReconnect.tsx` equivalents. Toggle/reconnect dispatch stays at the
//! command/component seam and forwards runtime work to `services/mcp/*`, matching
//! official `useMcpToggleEnabled()` / `useMcpReconnect()` boundaries.

use crate::components::mcp::MCPSettings;
use crate::components::mcp::mcp_reconnect::MCPReconnect;
use crate::services::mcp::types::{McpServerConnection, McpServerConnectionType};
use crate::utils::process_env::JsTruthy;
use crate::utils::settings::constants::SettingSource;
use crate::utils::settings::get_settings_file_path_for_source;
use iocraft::prelude::*;
use serde_json::Value;

#[cfg(test)]
pub const NO_MCP_SERVERS_CONFIGURED: &str =
    crate::components::mcp::mcp_settings::NO_MCP_SERVERS_CONFIGURED;

/// Maps to: CC `commands/mcp/xaaIdpCommand.ts#registerMcpXaaIdpCommand`.
///
/// This is intentionally a thin CLI surface: it parses flags, writes the
/// non-secret `settings.xaaIdp` config, and dispatches secret/cache/login work
/// to `services/mcp/xaa.rs`.
pub fn maybe_run_mcp_xaa_cli(argv: &[String], rt: &tokio::runtime::Runtime) -> Option<i32> {
    let mcp_index = argv.iter().position(|arg| arg == "mcp")?;
    if argv.get(mcp_index + 1).map(String::as_str) != Some("xaa") {
        return None;
    }
    if !crate::services::mcp::xaa_idp_login::is_xaa_enabled() {
        eprintln!("error: unknown command 'xaa'");
        return Some(1);
    }
    let args = &argv[mcp_index + 2..];
    Some(match run_mcp_xaa_cli(args, rt) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{error}");
            1
        }
    })
}

fn cli_error(message: impl Into<String>) -> anyhow::Error {
    anyhow::anyhow!(message.into())
}

fn option_value(args: &[String], flag: &str) -> Option<String> {
    let prefix = format!("{flag}=");
    for (index, arg) in args.iter().enumerate() {
        if let Some(value) = arg.strip_prefix(&prefix) {
            return Some(value.to_string());
        }
        if arg == flag {
            return args.get(index + 1).cloned();
        }
    }
    None
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|arg| arg == flag)
}

/// Maps to: CC `xaaIdpCommand.ts:51-73`: `new URL(options.issuer)` must parse
/// (a value it rejects would poison the whole userSettings source on the next
/// launch, where settings' `.url()` rejects it too), and the protocol must be
/// `https:`, or `http:` with a loopback `hostname` (`localhost`,
/// `127.0.0.1`, `[::1]`, as WHATWG writes them: `http://LOCALHOST/` and
/// `http://0x7f.1/` pass).
fn validate_setup_issuer(issuer: &str) -> anyhow::Result<()> {
    let Ok(issuer_url) = ada_url::Url::parse(issuer, None) else {
        return Err(cli_error(format!(
            "Error: --issuer must be a valid URL (got \"{issuer}\")"
        )));
    };
    let protocol = issuer_url.protocol();
    let loopback_http =
        protocol == "http:" && matches!(issuer_url.hostname(), "localhost" | "127.0.0.1" | "[::1]");
    if protocol != "https:" && !loopback_http {
        return Err(cli_error(format!(
            "Error: --issuer must use https:// (got \"{protocol}//{}\")",
            issuer_url.host()
        )));
    }
    Ok(())
}

fn user_settings_path() -> anyhow::Result<std::path::PathBuf> {
    get_settings_file_path_for_source(SettingSource::User)
        .ok_or_else(|| anyhow::anyhow!("user settings path is unavailable"))
}

fn read_user_settings_value() -> anyhow::Result<Value> {
    let path = user_settings_path()?;
    match std::fs::read_to_string(&path) {
        Ok(content) => Ok(serde_json::from_str::<Value>(&content)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(serde_json::json!({})),
        Err(error) => Err(error.into()),
    }
}

fn write_user_settings_value(value: &Value) -> anyhow::Result<()> {
    let path = user_settings_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(value)?)?;
    Ok(())
}

fn update_user_xaa_idp(
    settings: Option<crate::utils::settings::types::XaaIdpSettings>,
) -> anyhow::Result<()> {
    // Maps to: CC `updateSettingsForSource('userSettings', { xaaIdp: ... })`.
    let mut value = read_user_settings_value()?;
    if !value.is_object() {
        value = serde_json::json!({});
    }
    let object = value.as_object_mut().expect("object checked above");
    if let Some(settings) = settings {
        let mut xaa = serde_json::Map::new();
        xaa.insert("issuer".to_string(), Value::String(settings.issuer));
        xaa.insert("clientId".to_string(), Value::String(settings.client_id));
        if let Some(port) = settings.callback_port {
            xaa.insert(
                "callbackPort".to_string(),
                Value::Number(serde_json::Number::from(port)),
            );
        }
        object.insert("xaaIdp".to_string(), Value::Object(xaa));
    } else {
        object.remove("xaaIdp");
    }
    write_user_settings_value(&value)
}

/// Maps to: CC `commands/mcp/xaaIdpCommand.ts:76-85`: `parseInt(..., 10)` when
/// the option is truthy, then `Number.isInteger` and `> 0`. Representation
/// deviation: the port is a `u16`, so a value above 65535, which CC writes to
/// settings and later fails to listen on, gets the same error here.
fn parse_callback_port(args: &[String]) -> anyhow::Result<Option<u16>> {
    let Some(raw) = option_value(args, "--callback-port").truthy() else {
        return Ok(None);
    };
    let port = crate::utils::string_utils::js_parse_int(&raw, Some(10));
    if !port.is_finite() || port <= 0.0 || port > f64::from(u16::MAX) {
        return Err(cli_error(
            "Error: --callback-port must be a positive integer",
        ));
    }
    Ok(Some(port as u16))
}

fn run_xaa_setup(args: &[String]) -> anyhow::Result<()> {
    let issuer = option_value(args, "--issuer")
        .ok_or_else(|| cli_error("Error: missing required option '--issuer <url>'"))?;
    let client_id = option_value(args, "--client-id")
        .ok_or_else(|| cli_error("Error: missing required option '--client-id <id>'"))?;
    validate_setup_issuer(&issuer)?;
    let callback_port = parse_callback_port(args)?;
    let secret = if has_flag(args, "--client-secret") {
        Some(
            crate::utils::process_env::var("MCP_XAA_IDP_CLIENT_SECRET")
                .truthy()
                .ok_or_else(|| {
                    cli_error("Error: --client-secret requires MCP_XAA_IDP_CLIENT_SECRET env var")
                })?,
        )
    } else {
        None
    };

    let old = crate::services::mcp::xaa_idp_login::get_xaa_idp_settings();
    let old_issuer = old.as_ref().map(|value| value.issuer.clone());
    let old_client_id = old.as_ref().map(|value| value.client_id.clone());

    update_user_xaa_idp(Some(crate::utils::settings::types::XaaIdpSettings {
        issuer: issuer.clone(),
        client_id: client_id.clone(),
        callback_port,
    }))
    .map_err(|error| cli_error(format!("Error writing settings: {error}")))?;

    if let Some(old_issuer) = old_issuer {
        if crate::services::mcp::xaa_idp_login::issuer_key(&old_issuer)
            != crate::services::mcp::xaa_idp_login::issuer_key(&issuer)
        {
            crate::services::mcp::xaa_idp_login::clear_idp_id_token(&old_issuer)?;
            crate::services::mcp::xaa_idp_login::clear_idp_client_secret(&old_issuer)?;
        } else if old_client_id.as_deref() != Some(client_id.as_str()) {
            crate::services::mcp::xaa_idp_login::clear_idp_id_token(&old_issuer)?;
            crate::services::mcp::xaa_idp_login::clear_idp_client_secret(&old_issuer)?;
        }
    }

    if let Some(secret) = secret {
        // `xaaIdpCommand.ts:137-145`: the update's `{ success, warning }`.
        let update = crate::services::mcp::xaa_idp_login::save_idp_client_secret(&issuer, &secret)?;
        if !update.success {
            return Err(cli_error(format!(
                "Error: settings written but keychain save failed{}. Re-run with --client-secret once keychain is available.",
                update
                    .warning
                    .filter(|warning| !warning.is_empty())
                    .map(|warning| format!(" — {warning}"))
                    .unwrap_or_default()
            )));
        }
    }
    println!("XAA IdP connection configured for {issuer}");
    Ok(())
}

fn run_xaa_login(args: &[String], rt: &tokio::runtime::Runtime) -> anyhow::Result<()> {
    let idp = crate::services::mcp::xaa_idp_login::get_xaa_idp_settings().ok_or_else(|| {
        cli_error("Error: no XAA IdP connection. Run 'claude mcp xaa setup' first.")
    })?;
    if let Some(id_token) = option_value(args, "--id-token") {
        let expires_at = crate::services::mcp::xaa_idp_login::save_idp_id_token_from_jwt(
            &idp.issuer,
            &id_token,
        )?;
        println!(
            "id_token cached for {} (expires {})",
            idp.issuer,
            crate::utils::js_date::date_to_iso_string(expires_at)?
        );
        return Ok(());
    }
    if has_flag(args, "--force") {
        crate::services::mcp::xaa_idp_login::clear_idp_id_token(&idp.issuer)?;
    }
    if crate::services::mcp::xaa_idp_login::get_cached_idp_id_token(&idp.issuer).is_some() {
        println!(
            "Already logged in to {} (cached id_token still valid). Use --force to re-login.",
            idp.issuer
        );
        return Ok(());
    }
    println!("Opening browser for IdP login at {}…", idp.issuer);
    let issuer_for_callback = idp.issuer.clone();
    let result = rt.block_on(crate::services::mcp::xaa_idp_login::acquire_idp_id_token(
        crate::services::mcp::xaa_idp_login::IdpLoginOptions {
            idp_issuer: idp.issuer.clone(),
            idp_client_id: idp.client_id,
            idp_client_secret: crate::services::mcp::xaa_idp_login::get_idp_client_secret(
                &idp.issuer,
            ),
            callback_port: idp.callback_port,
            on_authorization_url: Some(std::sync::Arc::new(move |url| {
                let _ = &issuer_for_callback;
                println!("If the browser did not open, visit:\n  {url}");
            })),
            skip_browser_open: false,
            abort_signal: None,
        },
    ));
    match result {
        Ok(_) => {
            println!("Logged in. MCP servers with --xaa will now authenticate silently.");
            Ok(())
        }
        Err(error) => Err(cli_error(format!("IdP login failed: {error}"))),
    }
}

fn run_xaa_show() -> anyhow::Result<()> {
    let Some(idp) = crate::services::mcp::xaa_idp_login::get_xaa_idp_settings() else {
        println!("No XAA IdP connection configured.");
        return Ok(());
    };
    let has_secret =
        crate::services::mcp::xaa_idp_login::get_idp_client_secret(&idp.issuer).is_some();
    let has_id_token =
        crate::services::mcp::xaa_idp_login::get_cached_idp_id_token(&idp.issuer).is_some();
    println!("Issuer:        {}", idp.issuer);
    println!("Client ID:     {}", idp.client_id);
    if let Some(port) = idp.callback_port {
        println!("Callback port: {port}");
    }
    println!(
        "Client secret: {}",
        if has_secret {
            "(stored in keychain)"
        } else {
            "(not set — PKCE-only)"
        }
    );
    println!(
        "Logged in:     {}",
        if has_id_token {
            "yes (id_token cached)"
        } else {
            "no — run 'claude mcp xaa login'"
        }
    );
    Ok(())
}

fn run_xaa_clear() -> anyhow::Result<()> {
    let idp = crate::services::mcp::xaa_idp_login::get_xaa_idp_settings();
    update_user_xaa_idp(None)
        .map_err(|error| cli_error(format!("Error writing settings: {error}")))?;
    if let Some(idp) = idp {
        crate::services::mcp::xaa_idp_login::clear_idp_id_token(&idp.issuer)?;
        crate::services::mcp::xaa_idp_login::clear_idp_client_secret(&idp.issuer)?;
    }
    println!("XAA IdP connection cleared");
    Ok(())
}

fn run_mcp_xaa_cli(args: &[String], rt: &tokio::runtime::Runtime) -> anyhow::Result<()> {
    match args.first().map(String::as_str) {
        Some("setup") => run_xaa_setup(&args[1..]),
        Some("login") => run_xaa_login(&args[1..], rt),
        Some("show") => run_xaa_show(),
        Some("clear") => run_xaa_clear(),
        Some(other) => Err(cli_error(format!("error: unknown command '{other}'"))),
        None => Err(cli_error(
            "error: missing XAA command (expected setup, login, show, or clear)",
        )),
    }
}

/// Maps to: CC `mcp.tsx:66` `args.trim().split(/\s+/)`, JS whitespace. Blank
/// `args` split to CC's `[""]`, which no branch matches; the empty list here
/// reaches the same external-build `MCPSettings` (CC's internal-audience
/// redirect to `PluginSettings`, `:93-102`, is not ported).
fn parts(args: &str) -> Vec<&str> {
    use crate::utils::string_utils::{JsTrim, is_js_whitespace};
    args.js_trim()
        .split(is_js_whitespace)
        .filter(|part| !part.is_empty())
        .collect()
}

/// Returns the official `onComplete(...)` output for the current no-client MCP
/// state. This mirrors the visible strings from `MCPSettings`, `MCPToggle`, and
/// `MCPReconnect` without instantiating MCP clients or touching settings.
#[cfg(test)]
fn local_output_for_args(args: &str) -> String {
    let parts = parts(args);
    match parts.as_slice() {
        [] | ["no-redirect"] => NO_MCP_SERVERS_CONFIGURED.to_string(),
        ["reconnect", rest @ ..] if !rest.is_empty() => {
            format!("MCP server \"{}\" not found", rest.join(" "))
        }
        ["enable"] => "All MCP servers are already enabled".to_string(),
        ["disable"] => "All MCP servers are already disabled".to_string(),
        ["enable", rest @ ..] | ["disable", rest @ ..] if !rest.is_empty() => {
            let target = rest.join(" ");
            if target == "all" {
                if parts[0] == "enable" {
                    "All MCP servers are already enabled".to_string()
                } else {
                    "All MCP servers are already disabled".to_string()
                }
            } else {
                format!("MCP server \"{target}\" not found")
            }
        }
        _ => NO_MCP_SERVERS_CONFIGURED.to_string(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct McpTogglePlan {
    names: Vec<String>,
    result: String,
}

/// Maps to: CC `commands/mcp/mcp.tsx#MCPToggle` target selection and
/// `onComplete(...)` string generation.
fn mcp_toggle_plan_for_clients(
    action: &str,
    target: &str,
    clients: &[McpServerConnection],
) -> McpTogglePlan {
    let is_enabling = action == "enable";
    let clients = clients
        .iter()
        .filter(|client| client.name() != "ide")
        .collect::<Vec<_>>();
    let names = if target == "all" {
        clients
            .iter()
            .filter(|client| {
                if is_enabling {
                    client.connection_type() == McpServerConnectionType::Disabled
                } else {
                    client.connection_type() != McpServerConnectionType::Disabled
                }
            })
            .map(|client| client.name().to_owned())
            .collect::<Vec<_>>()
    } else {
        clients
            .iter()
            .filter(|client| client.name() == target)
            .map(|client| client.name().to_owned())
            .collect::<Vec<_>>()
    };

    let result = if names.is_empty() {
        if target == "all" {
            format!(
                "All MCP servers are already {}",
                if is_enabling { "enabled" } else { "disabled" }
            )
        } else {
            format!("MCP server \"{target}\" not found")
        }
    } else if target == "all" {
        format!(
            "{} {} MCP server(s)",
            if is_enabling { "Enabled" } else { "Disabled" },
            names.len()
        )
    } else {
        format!(
            "MCP server \"{target}\" {}",
            if is_enabling { "enabled" } else { "disabled" }
        )
    };

    McpTogglePlan { names, result }
}

fn dispatch_mcp_toggle_plan(
    plan: &McpTogglePlan,
    toggle_mcp_server: crate::services::mcp::mcp_connection_manager::ToggleMcpServer,
) {
    if plan.names.is_empty() {
        return;
    }

    for name in plan.names.clone() {
        // Maps to: CC `commands/mcp/mcp.tsx:21,` — dispatch through
        // `useMcpToggleEnabled()`. The manager owns config lookup (cached
        // getGlobalConfig-equivalent), pending update, persisted enable
        // mutation, and reconnect/disable lifecycle.
        let toggle_mcp_server = toggle_mcp_server.clone();
        tokio::spawn(async move {
            let _ = toggle_mcp_server.call(&name).await;
        });
    }
}

#[derive(Default, Props)]
pub struct McpCommandProps<'a> {
    pub args: String,
    /// CC `onDone`, which `call` hands to every panel as `onComplete`.
    pub on_done: HandlerMut<'a, crate::types::command::LocalCommandUiDone>,
}

/// Maps to: CC `commands/mcp/mcp.tsx:60-105` `call`, with `MCPToggle`'s
/// state (`:11-58`) for `enable`/`disable`.
#[component]
pub fn McpCommand<'a>(
    props: &mut McpCommandProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // Maps to: CC `commands/mcp/mcp.tsx:20-21` — `useAppState(s => s.mcp.clients)`
    // for the read and `useMcpToggleEnabled()` for the write. There is no
    // `useMcp` at the source.
    let mcp_clients =
        crate::state::app_state::use_app_state(&mut hooks, |state| state.mcp.clients.clone());
    let toggle_mcp_server =
        crate::services::mcp::mcp_connection_manager::use_mcp_toggle_enabled(&mut hooks);
    let mut pending_result =
        hooks.use_state(|| Option::<crate::types::command::LocalCommandUiDone>::None);
    let mut did_run_effect = hooks.use_state(|| false);

    let pending_result_value = { pending_result.read().clone() };
    if let Some(result) = pending_result_value {
        pending_result.set(None);
        (props.on_done)(result);
    }

    let arg_parts = parts(&props.args);

    if arg_parts.is_empty() || arg_parts.first() == Some(&"no-redirect") {
        let complete_state = pending_result;
        return element! {
            MCPSettings(on_complete: move |done| {
                let mut complete_state = complete_state;
                complete_state.set(Some(done));
            })
        }
        .into_any();
    }

    if let ["reconnect", rest @ ..] = arg_parts.as_slice() {
        if !rest.is_empty() {
            let complete_state = pending_result;
            return element! {
                MCPReconnect(
                    server_name: rest.join(" "),
                    on_complete: move |done| {
                        let mut complete_state = complete_state;
                        complete_state.set(Some(done));
                    },
                )
            }
            .into_any();
        }
    }

    if matches!(arg_parts.first().copied(), Some("enable" | "disable")) {
        let action = arg_parts[0];
        let target = if arg_parts.len() > 1 {
            arg_parts[1..].join(" ")
        } else {
            "all".to_string()
        };
        let plan = mcp_toggle_plan_for_clients(action, &target, &mcp_clients);
        if !did_run_effect.get() {
            did_run_effect.set(true);
            dispatch_mcp_toggle_plan(&plan, toggle_mcp_server);
            // CC mcp.tsx:38-54: both results are the default display.
            (props.on_done)(crate::types::command::LocalCommandUiDone {
                result: Some(plan.result.clone()),
                ..Default::default()
            });
        }
        return element! { View {} }.into_any();
    }

    let complete_state = pending_result;
    element! {
        MCPSettings(on_complete: move |done| {
            let mut complete_state = complete_state;
            complete_state.set(Some(done));
        })
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::command::LocalCommandUiDone;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
    use crate::utils::theme;
    use futures::StreamExt;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn with_temp_config_home(test: impl FnOnce(&std::path::Path)) {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "cometix-mcp-xaa-command-test-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _config_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &dir);
        test(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn app_state_with_mcp_clients(
        clients: Vec<McpServerConnection>,
    ) -> crate::state::app_state_store::AppState {
        crate::state::app_state_store::AppState {
            mcp: Arc::new(crate::state::app_state_store::McpState {
                clients,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn xaa_setup_validation_matches_official_https_and_loopback_rules() {
        assert!(validate_setup_issuer("https://idp.example.com/tenant").is_ok());
        assert!(validate_setup_issuer("http://localhost:8080/issuer").is_ok());
        assert!(validate_setup_issuer("http://127.0.0.1:8080/issuer").is_ok());
        assert!(validate_setup_issuer("http://[::1]:8080/issuer").is_ok());
        let error = validate_setup_issuer("http://idp.example.com/issuer")
            .expect_err("remote plaintext issuer must be rejected");
        assert!(
            error.to_string().contains("must use https://"),
            "error={error}"
        );
        // CC's `new URL` decides, as Node 24 and Bun print it.
        for (issuer, expected) in [
            ("HTTPS://idp.example.com", Ok(())),
            ("https:idp.example.com", Ok(())),
            ("http://0x7f.1/", Ok(())),
            ("http://LOCALHOST/", Ok(())),
            (
                "https://a^b.com",
                Err("Error: --issuer must be a valid URL (got \"https://a^b.com\")"),
            ),
            (
                "https://1.2.3.4.5",
                Err("Error: --issuer must be a valid URL (got \"https://1.2.3.4.5\")"),
            ),
            (
                "http://idp.example.com:8080/issuer",
                Err("Error: --issuer must use https:// (got \"http://idp.example.com:8080\")"),
            ),
            (
                "ftp://idp.example.com/",
                Err("Error: --issuer must use https:// (got \"ftp://idp.example.com\")"),
            ),
        ] {
            assert_eq!(
                validate_setup_issuer(issuer).map_err(|error| error.to_string()),
                expected.map_err(str::to_string),
                "{issuer}"
            );
        }
    }

    #[test]
    fn callback_port_is_official_parse_int() {
        let parse = |value: &str| {
            parse_callback_port(&["--callback-port".to_string(), value.to_string()])
                .map_err(|error| error.to_string())
        };
        assert_eq!(parse(" 8080abc"), Ok(Some(8080)));
        assert_eq!(parse("+9000"), Ok(Some(9000)));
        assert_eq!(parse(""), Ok(None));
        for rejected in ["0", "-1", "abc", "70000"] {
            assert!(
                parse(rejected)
                    .unwrap_err()
                    .contains("must be a positive integer"),
                "{rejected}"
            );
        }
    }

    #[test]
    fn xaa_setup_writes_user_settings_and_removes_stale_callback_port() {
        with_temp_config_home(|home| {
            std::fs::write(
                home.join("settings.json"),
                r#"{"model":"sonnet","xaaIdp":{"issuer":"https://old.example.com/","clientId":"old","callbackPort":3118}}"#,
            )
            .unwrap();

            run_xaa_setup(&[
                "--issuer".to_string(),
                "https://IDP.example.com/tenant/".to_string(),
                "--client-id".to_string(),
                "cc-id".to_string(),
            ])
            .unwrap();

            let value: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(home.join("settings.json")).unwrap())
                    .unwrap();
            assert_eq!(
                value.get("model").and_then(serde_json::Value::as_str),
                Some("sonnet")
            );
            let xaa = value.get("xaaIdp").expect("xaaIdp written");
            assert_eq!(
                xaa.get("issuer").and_then(serde_json::Value::as_str),
                Some("https://IDP.example.com/tenant/")
            );
            assert_eq!(
                xaa.get("clientId").and_then(serde_json::Value::as_str),
                Some("cc-id")
            );
            assert!(
                xaa.get("callbackPort").is_none(),
                "callbackPort must not leak from old setup: {xaa}"
            );
        });
    }

    #[test]
    fn mcp_outputs_match_official_no_client_on_complete_paths() {
        assert_eq!(local_output_for_args(""), NO_MCP_SERVERS_CONFIGURED);
        assert_eq!(
            local_output_for_args("no-redirect"),
            NO_MCP_SERVERS_CONFIGURED
        );
        assert_eq!(
            local_output_for_args("enable"),
            "All MCP servers are already enabled"
        );
        assert_eq!(
            local_output_for_args("disable"),
            "All MCP servers are already disabled"
        );
        assert_eq!(
            local_output_for_args("enable docs server"),
            "MCP server \"docs server\" not found"
        );
        assert_eq!(
            local_output_for_args("reconnect docs"),
            "MCP server \"docs\" not found"
        );
    }

    /// CC `mcp.tsx:66` `args.trim().split(/\s+/)`: JS trim takes U+FEFF and
    /// `\s` does not match U+0085 (Node 24 and Bun 1.4 both give
    /// `["enable\u0085x","y"]`).
    #[test]
    fn mcp_args_split_matches_official_js_whitespace() {
        assert_eq!(
            parts("\u{feff}enable\u{85}x y "),
            vec!["enable\u{85}x", "y"]
        );
    }

    #[test]
    fn mcp_toggle_plan_matches_official_mcp_toggle_selection_and_copy() {
        use crate::services::mcp::types::{ScopedMcpServerConfig, Transport};

        let ide_config = ScopedMcpServerConfig {
            transport: Transport::SseIde,
            command: None,
            url: Some("http://127.0.0.1:1234/sse".to_string()),
            ide_name: Some("IDE".to_string()),
            ..ScopedMcpServerConfig::stdio_for_test("unused")
        };
        let clients = vec![
            McpServerConnection::connected_for_test(
                "enabled",
                ScopedMcpServerConfig::stdio_for_test("enabled-mcp"),
            ),
            McpServerConnection::disabled(
                "disabled",
                ScopedMcpServerConfig::stdio_for_test("disabled-mcp"),
            ),
            McpServerConnection::connected_for_test("ide", ide_config),
        ];

        assert_eq!(
            mcp_toggle_plan_for_clients("enable", "all", &clients),
            McpTogglePlan {
                names: vec!["disabled".to_string()],
                result: "Enabled 1 MCP server(s)".to_string(),
            }
        );
        assert_eq!(
            mcp_toggle_plan_for_clients("disable", "all", &clients),
            McpTogglePlan {
                names: vec!["enabled".to_string()],
                result: "Disabled 1 MCP server(s)".to_string(),
            }
        );
        assert_eq!(
            mcp_toggle_plan_for_clients("enable", "enabled", &clients),
            McpTogglePlan {
                names: vec!["enabled".to_string()],
                result: "MCP server \"enabled\" enabled".to_string(),
            }
        );
        assert_eq!(
            mcp_toggle_plan_for_clients("disable", "missing", &clients).result,
            "MCP server \"missing\" not found"
        );
    }

    /// Drives `app` until its panel calls onDone, sending Esc once a frame
    /// shows `esc_after` (when given). Returns the onDone and every frame
    /// rendered before it; the onDone ends the wait because it need not
    /// change the frame (iocraft skips identical ones).
    fn drive_to_on_done(
        app: impl FnOnce(async_channel::Sender<LocalCommandUiDone>) -> AnyElement<'static>,
        esc_after: Option<&str>,
    ) -> (Option<LocalCommandUiDone>, Vec<String>) {
        use futures::future::{Either, select};
        let (done_tx, done_rx) = async_channel::unbounded();
        let (keys, events) = async_channel::unbounded();
        let mut app = app(done_tx);
        futures::executor::block_on(async move {
            let mut render_loop = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(120, 24),
            ));
            let mut frames = Vec::new();
            let mut esc_after = esc_after;
            loop {
                match select(render_loop.next(), Box::pin(done_rx.recv())).await {
                    Either::Right((done, _)) => break (done.ok(), frames),
                    Either::Left((None, _)) => break (None, frames),
                    Either::Left((Some(canvas), _)) => {
                        let text = canvas.to_string();
                        if esc_after.is_some_and(|needle| text.contains(needle)) {
                            esc_after = None;
                            keys.try_send(TerminalEvent::Key(KeyEvent::new(
                                KeyEventKind::Press,
                                KeyCode::Esc,
                            )))
                            .expect("event channel open");
                        }
                        frames.push(text);
                    }
                }
            }
        })
    }

    /// Renders `/mcp <args>` over the default AppState, which has no MCP
    /// clients, and returns what it completed with and the frames before.
    fn render_panel_without_clients(args: &str) -> (Option<LocalCommandUiDone>, Vec<String>) {
        let args = args.to_string();
        drive_to_on_done(
            move |done_tx| {
                let current_theme = *theme::current();
                element! {
                    ContextProvider(value: Context::owned(current_theme)) {
                        crate::state::app_state::AppStateProvider(
                            children: crate::state::app_state::ProviderChildren::new(move || {
                                let done_tx = done_tx.clone();
                                element! {
                                    crate::services::mcp::mcp_connection_manager::McpConnectionManager() {
                                        McpCommand(
                                            args: args.clone(),
                                            on_done: move |done| done_tx.try_send(done).expect("done channel open"),
                                        )
                                    }
                                }.into_any()
                            }),
                        )
                    }
                }
                .into_any()
            },
            None,
        )
    }

    #[test]
    fn mcp_panel_no_servers_completes_with_official_message_without_ui_only_panel() {
        // A server configured but not in `mcp.clients` is not listed: the
        // settings view reads AppState only, as CC's does.
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let mut global_config = crate::utils::config::GlobalConfig::default();
        global_config.mcp_servers = Some(serde_json::json!({"docs":{"command":"docs-mcp"}}));
        crate::utils::config::set_test_global_config(Some(global_config));

        let (done, frames) = render_panel_without_clients("");
        crate::utils::config::set_test_global_config(None);

        // CC MCPSettings.tsx:140: the default display.
        assert_eq!(
            done,
            Some(LocalCommandUiDone {
                result: Some(NO_MCP_SERVERS_CONFIGURED.to_string()),
                ..Default::default()
            })
        );
        for frame in &frames {
            assert!(!frame.contains("UI-only build"), "canvas=\n{frame}");
            assert!(!frame.contains("Manage MCP servers"), "canvas=\n{frame}");
        }
    }

    /// CC `commands/mcp/mcp.tsx:20`: `/mcp enable|disable` reads
    /// `s.mcp.clients` and nothing else; its result is the default display
    /// (`:38-54`).
    #[test]
    fn mcp_toggle_without_clients_reports_the_server_not_found() {
        let (done, _) = render_panel_without_clients("disable docs");
        assert_eq!(
            done,
            Some(LocalCommandUiDone {
                result: Some("MCP server \"docs\" not found".to_string()),
                ..Default::default()
            })
        );
    }

    #[test]
    fn mcp_panel_unknown_args_falls_back_to_live_settings_state_like_official_call() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let temp_dir =
            std::env::temp_dir().join(format!("cometix-mcp-panel-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp_dir).unwrap();

        // MCPSettings reads agent definitions from the cwd; a scratch cwd keeps
        // the repository's own `.claude/agents` out of the server list.
        struct CwdGuard(std::path::PathBuf);
        impl Drop for CwdGuard {
            fn drop(&mut self) {
                let _ = std::env::set_current_dir(&self.0);
            }
        }

        let _cwd = CwdGuard(std::env::current_dir().unwrap());
        std::env::set_current_dir(&temp_dir).unwrap();
        // The `.mcp.json` walk starts at `getCwd()` (`config.ts:915`).
        let _project = crate::utils::test_env::PinnedProjectDir::at(&temp_dir);

        let current_theme = *theme::current();
        let initial_state = app_state_with_mcp_clients(vec![McpServerConnection::pending(
            "docs",
            crate::services::mcp::types::ScopedMcpServerConfig::stdio_for_test("docs-mcp"),
        )]);

        let mut app = element! {
            ContextProvider(value: Context::owned(current_theme)) {
                // AppStateProvider is OUTSIDE the manager, matching
                // production nesting (Provider -> REPL -> manager). The
                // configured server is already a `pending` record in
                // `mcp.clients`, as `initializeServersAsPending` leaves it
                // before the settings view can render.
                crate::state::app_state::AppStateProvider(
                    initial_state: Some(initial_state),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        crate::services::mcp::mcp_connection_manager::McpConnectionManager() {
                            McpCommand(args: "unexpected".to_string())
                        }
                    }.into_any()),
                )
            }
        };
        // CC lists the servers once `prepareServers` settles
        // (`MCPSettings.tsx:46-131`), a frame after the first.
        let text = futures::executor::block_on(async {
            let mut render_loop = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(futures::stream::pending()).with_size(120, 40),
            ));
            loop {
                let text = render_loop
                    .next()
                    .await
                    .expect("the panel ended")
                    .to_string();
                if text.contains("1 server") {
                    break text;
                }
            }
        });

        assert!(text.contains("Manage MCP servers"), "canvas=\n{text}");
        assert!(text.contains("1 server"), "canvas=\n{text}");
        assert!(text.contains("docs"), "canvas=\n{text}");
        assert!(!text.contains("0 servers"), "canvas=\n{text}");
        assert_eq!(
            text.matches("↑↓ to navigate").count(),
            1,
            "the command wrapper must not duplicate MCPListPanel's footer: canvas=\n{text}"
        );

        let _ = std::fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn mcp_panel_esc_completes_through_mcp_settings_without_outer_footer_or_cancel_owner() {
        let initial_state = app_state_with_mcp_clients(vec![McpServerConnection::pending(
            "docs",
            crate::services::mcp::types::ScopedMcpServerConfig::stdio_for_test("docs-mcp"),
        )]);
        let (done, _) = drive_to_on_done(
            move |done_tx| {
                let current_theme = *theme::current();
                element! {
                    ContextProvider(value: Context::owned(
                        crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
                    )) {
                        ContextProvider(value: Context::owned(current_theme)) {
                            // The pending client this test drives Esc against
                            // is a `mcp.clients` record, which is all the
                            // settings view reads (CC `MCPSettings.tsx:32-34`).
                            crate::state::app_state::AppStateProvider(
                                initial_state: Some(initial_state),
                                children: crate::state::app_state::ProviderChildren::new(move || {
                                    let done_tx = done_tx.clone();
                                    element! {
                                        crate::services::mcp::mcp_connection_manager::McpConnectionManager() {
                                            McpCommand(
                                                args: String::new(),
                                                on_done: move |done| done_tx.try_send(done).expect("done channel open"),
                                            )
                                        }
                                    }.into_any()
                                }),
                            )
                        }
                    }
                }
                .into_any()
            },
            Some("Manage MCP servers"),
        );

        // CC MCPListPanel.tsx:134-138: the list's cancel is system.
        assert_eq!(
            done,
            Some(LocalCommandUiDone {
                result: Some("MCP dialog dismissed".to_string()),
                display: Some(crate::types::command::CommandResultDisplay::System),
                ..Default::default()
            })
        );
    }
}
