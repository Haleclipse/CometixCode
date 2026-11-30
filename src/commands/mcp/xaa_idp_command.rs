//! `claude mcp xaa` — the XAA (SEP-990) IdP connection.
//! Maps to: CC `commands/mcp/xaaIdpCommand.ts`.

use crate::utils::process_env::JsTruthy;
use crate::utils::settings::constants::SettingSource;
use serde_json::Value;

/// Maps to: CC `commands/mcp/xaaIdpCommand.ts:24-266`
/// `registerMcpXaaIdpCommand`, registered under `mcp` only when
/// `isXaaEnabled()` (`main.tsx:5448-5449`).
///
/// A thin CLI surface (`Typed Commander argv projection`): it reads each
/// command's options as commander 12.1 does ([`parse_xaa_options`]; there is
/// no commander runtime here), writes the non-secret `settings.xaaIdp`
/// config, and hands secret, cache and login work to
/// `services/mcp/xaa_idp_login.rs`. Not reproduced: commander's help text
/// (for `-h`/`--help`, `help`, or `xaa` with no command — the command is not
/// run, and a line says the help is not available) and its
/// `(Did you mean …?)` suggestions.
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

/// An option a `claude mcp xaa` command declares: its flags as declared
/// (`--issuer <url>`), and whether it takes a value.
struct XaaOption {
    flags: &'static str,
    takes_value: bool,
}

impl XaaOption {
    const fn value(flags: &'static str) -> Self {
        Self {
            flags,
            takes_value: true,
        }
    }

    const fn flag(flags: &'static str) -> Self {
        Self {
            flags,
            takes_value: false,
        }
    }

    /// The long flag (`--issuer`).
    fn long(&self) -> &'static str {
        self.flags.split(' ').next().unwrap_or(self.flags)
    }
}

/// A command's options as commander read them: the last value of each value
/// option, the boolean ones given, and the first unknown option with the
/// arguments after it.
#[derive(Default)]
struct ParsedXaaOptions {
    values: std::collections::BTreeMap<&'static str, String>,
    flags: std::collections::BTreeSet<&'static str>,
    unknown: Vec<String>,
}

impl ParsedXaaOptions {
    fn value(&self, long: &str) -> Option<String> {
        self.values.get(long).cloned()
    }

    fn flag(&self, long: &str) -> bool {
        self.flags.contains(long)
    }

    /// commander 12.1 after its parse (`lib/command.js:1483-1494`): a help
    /// option among the unknown ones is the help (`:2447-2455`), then a
    /// required option not given is `error: required option '…' not
    /// specified` in declaration order (`:1573-1585`, `:1932-1935`), then
    /// the first unknown option is `error: unknown option '…'`
    /// (`:1988-2011`).
    ///
    /// Deviation: commander prints the help text and exits 0; its layout is
    /// not ported, so the command is refused with a line saying so.
    fn check(&self, required: &[&XaaOption]) -> anyhow::Result<()> {
        if self
            .unknown
            .iter()
            .any(|arg| arg == "-h" || arg == "--help")
        {
            return Err(cli_error(XAA_HELP_UNAVAILABLE));
        }
        for option in required {
            if !self.values.contains_key(option.long()) {
                return Err(cli_error(format!(
                    "error: required option '{}' not specified",
                    option.flags
                )));
            }
        }
        if let Some(first) = self.unknown.first() {
            return Err(cli_error(format!("error: unknown option '{first}'")));
        }
        Ok(())
    }
}

/// What the commands print where commander would print its help.
const XAA_HELP_UNAVAILABLE: &str = "error: help for 'claude mcp xaa' is not available";

/// commander 12.1's `parseOptions` (`lib/command.js:1644-1769`) over a
/// command's arguments, in one pass from the left: a declared option is
/// recognized wherever it appears; one that takes a value takes the next
/// argument whatever it is (`--client-id --issuer` makes the client ID
/// `--issuer`), and with none left is `error: option '…' argument missing`
/// at once (`:1676-1679`, `:1920-1923`); `--flag=value` is read for a value
/// option only (`:1716-1722`); `--` ends the options (`:1660-1663`); the
/// first argument that looks like an option and is not one, and everything
/// after it, is unknown (`:1728-1731`). Plain arguments are ignored
/// (commander 12 allows excess arguments).
fn parse_xaa_options(args: &[String], options: &[XaaOption]) -> anyhow::Result<ParsedXaaOptions> {
    let mut parsed = ParsedXaaOptions::default();
    let mut unknown = false;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        if arg == "--" {
            if unknown {
                parsed.unknown.push(arg.clone());
                parsed.unknown.extend(args[index..].iter().cloned());
            }
            break;
        }
        let maybe_option = arg.len() > 1 && arg.starts_with('-');
        if maybe_option && let Some(option) = options.iter().find(|option| option.long() == arg) {
            if option.takes_value {
                let Some(value) = args.get(index) else {
                    return Err(cli_error(format!(
                        "error: option '{}' argument missing",
                        option.flags
                    )));
                };
                parsed.values.insert(option.long(), value.clone());
                index += 1;
            } else {
                parsed.flags.insert(option.long());
            }
            continue;
        }
        // `/^--[^=]+=/`: a long flag with its value.
        if let Some((name, value)) = arg
            .split_once('=')
            .filter(|(name, _)| name.len() > 2 && name.starts_with("--"))
            && let Some(option) = options
                .iter()
                .find(|option| option.takes_value && option.long() == name)
        {
            parsed.values.insert(option.long(), value.to_string());
            continue;
        }
        if maybe_option {
            unknown = true;
        }
        if unknown {
            parsed.unknown.push(arg.clone());
        }
    }
    Ok(parsed)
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

/// `updateSettingsForSource('userSettings', { xaaIdp })` (`xaaIdpCommand.ts:106-112`,
/// `:251-253`): the settings port's lodash `mergeWith` into the file as the
/// settings schema outputs it (schema keys first, `xaaIdp`'s own unknown
/// keys stripped; a file the schema refuses as it is). `None` is
/// `xaaIdp: undefined`, deleting it; a setup's absent `callbackPort` is
/// `undefined` too — present, so a prior fixed port is deleted rather than
/// merged into the new IdP's config.
fn update_user_xaa_idp(
    settings: Option<crate::utils::settings::types::XaaIdpSettings>,
) -> anyhow::Result<()> {
    let xaa_idp = match settings {
        Some(settings) => serde_json::json!({
            "issuer": settings.issuer,
            "clientId": settings.client_id,
            "callbackPort": settings.callback_port,
        }),
        None => Value::Null,
    };
    crate::utils::settings::update_settings_for_source(
        SettingSource::User,
        &serde_json::Map::from_iter([("xaaIdp".to_string(), xaa_idp)]),
    )
}

/// Maps to: CC `commands/mcp/xaaIdpCommand.ts:75-85`: `parseInt(..., 10)` when
/// the option is truthy, then `Number.isInteger` and `> 0`. Representation
/// deviation: the port is a `u16`, so a value above 65535, which CC writes to
/// settings and later fails to listen on, gets the same error here.
fn parse_callback_port(raw: Option<String>) -> anyhow::Result<Option<u16>> {
    let Some(raw) = raw.truthy() else {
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

/// Maps to: CC `commands/mcp/xaaIdpCommand.ts:29-148` `xaa setup`.
/// `xaa setup`'s options (`xaaIdpCommand.ts:34-43`), the first two required.
const SETUP_ISSUER: XaaOption = XaaOption::value("--issuer <url>");
const SETUP_CLIENT_ID: XaaOption = XaaOption::value("--client-id <id>");
const SETUP_OPTIONS: [XaaOption; 4] = [
    SETUP_ISSUER,
    SETUP_CLIENT_ID,
    XaaOption::flag("--client-secret"),
    XaaOption::value("--callback-port <port>"),
];

fn run_xaa_setup(args: &[String]) -> anyhow::Result<()> {
    let options = parse_xaa_options(args, &SETUP_OPTIONS)?;
    options.check(&[&SETUP_ISSUER, &SETUP_CLIENT_ID])?;
    let issuer = options.value("--issuer").unwrap_or_default();
    let client_id = options.value("--client-id").unwrap_or_default();
    validate_setup_issuer(&issuer)?;
    let callback_port = parse_callback_port(options.value("--callback-port"))?;
    let secret = if options.flag("--client-secret") {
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

/// Maps to: CC `commands/mcp/xaaIdpCommand.ts:150-217` `xaa login`.
///
/// Deviation (L2): a credential refusal is the command's failure as it is,
/// not wrapped into `IdP login failed: …`.
fn run_xaa_login(args: &[String], rt: &tokio::runtime::Runtime) -> anyhow::Result<()> {
    let options = parse_xaa_options(
        args,
        &[
            XaaOption::flag("--force"),
            XaaOption::value("--id-token <jwt>"),
        ],
    )?;
    options.check(&[])?;
    let id_token = options.value("--id-token");
    let idp = crate::services::mcp::xaa_idp_login::get_xaa_idp_settings().ok_or_else(|| {
        cli_error("Error: no XAA IdP connection. Run 'claude mcp xaa setup' first.")
    })?;
    // `if (options.idToken)`: an empty one is the browser login.
    if let Some(id_token) = id_token.truthy() {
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
    if options.flag("--force") {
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
    let result = rt.block_on(crate::services::mcp::xaa_idp_login::acquire_idp_id_token(
        crate::services::mcp::xaa_idp_login::IdpLoginOptions {
            idp_issuer: idp.issuer.clone(),
            idp_client_id: idp.client_id,
            idp_client_secret: crate::services::mcp::xaa_idp_login::get_idp_client_secret(
                &idp.issuer,
            ),
            callback_port: idp.callback_port,
            on_authorization_url: Some(std::sync::Arc::new(|url| {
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
        Err(error) if crate::utils::auth::is_credential_store_refusal(&error) => Err(error),
        Err(error) => Err(cli_error(format!("IdP login failed: {error}"))),
    }
}

/// Maps to: CC `commands/mcp/xaaIdpCommand.ts:219-241` `xaa show`.
fn run_xaa_show(args: &[String]) -> anyhow::Result<()> {
    parse_xaa_options(args, &[])?.check(&[])?;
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

/// Maps to: CC `commands/mcp/xaaIdpCommand.ts:243-265` `xaa clear`.
fn run_xaa_clear(args: &[String]) -> anyhow::Result<()> {
    parse_xaa_options(args, &[])?.check(&[])?;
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
        Some("show") => run_xaa_show(&args[1..]),
        Some("clear") => run_xaa_clear(&args[1..]),
        // Deviation: commander prints the command's help here — for
        // `help`, `-h`/`--help` (stdout, exit 0) and no command at all
        // (stderr, exit 1; `lib/command.js:1473-1481`); its layout is not
        // ported.
        Some("help" | "-h" | "--help") | None => Err(cli_error(XAA_HELP_UNAVAILABLE)),
        Some(option) if option.len() > 1 && option.starts_with('-') => {
            Err(cli_error(format!("error: unknown option '{option}'")))
        }
        Some(other) => Err(cli_error(format!("error: unknown command '{other}'"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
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
            parse_callback_port(Some(value.to_string())).map_err(|error| error.to_string())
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

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(ToString::to_string).collect()
    }

    /// commander 12.1 (`lib/command.js:1644-1769`, `:1483-1494`), values
    /// from a probe of CC's declarations: a value option given with nothing
    /// after it is `argument missing`, raised while parsing and so before a
    /// required option is found missing; a required option never given is
    /// `not specified`, in declaration order, and comes before an unknown
    /// option; the last value given wins, `--flag=value` too.
    #[test]
    fn xaa_options_are_read_as_commander_reads_them() {
        let setup_error = |args: &[&str]| run_xaa_setup(&strings(args)).unwrap_err().to_string();
        assert_eq!(
            setup_error(&[]),
            "error: required option '--issuer <url>' not specified"
        );
        assert_eq!(
            setup_error(&["--issuer", "https://idp.example"]),
            "error: required option '--client-id <id>' not specified"
        );
        assert_eq!(
            setup_error(&["--client-id"]),
            "error: option '--client-id <id>' argument missing"
        );
        assert_eq!(
            setup_error(&["--bogus"]),
            "error: required option '--issuer <url>' not specified"
        );
        let setup = |args: &[&str]| parse_xaa_options(&strings(args), &SETUP_OPTIONS).unwrap();
        assert_eq!(
            setup(&["--issuer", "https://a", "--issuer=https://b"])
                .value("--issuer")
                .as_deref(),
            Some("https://b")
        );
        assert_eq!(
            setup(&["--issuer=https://a", "--issuer", "https://c"])
                .value("--issuer")
                .as_deref(),
            Some("https://c")
        );
        assert_eq!(setup(&["--issuer="]).value("--issuer").as_deref(), Some(""));
    }

    /// commander 12.1's one pass from the left (`lib/command.js:1660-1679`):
    /// a value option takes the next argument whatever it is, so a flag
    /// there is the value and not read as itself; `--` ends the options.
    #[test]
    fn a_value_option_takes_the_next_argument_whatever_it_is() {
        let setup = |args: &[&str]| parse_xaa_options(&strings(args), &SETUP_OPTIONS).unwrap();

        assert_eq!(
            run_xaa_setup(&strings(&["--client-id", "--issuer"]))
                .unwrap_err()
                .to_string(),
            "error: required option '--issuer <url>' not specified"
        );
        let parsed = setup(&[
            "--issuer",
            "https://a",
            "--client-id",
            "--callback-port",
            "3118",
        ]);
        assert_eq!(
            parsed.value("--client-id").as_deref(),
            Some("--callback-port")
        );
        assert_eq!(parsed.value("--callback-port"), None);
        let parsed = setup(&["--issuer", "https://a", "--client-id", "--client-secret"]);
        assert_eq!(
            parsed.value("--client-id").as_deref(),
            Some("--client-secret")
        );
        assert!(!parsed.flag("--client-secret"));
        let parsed = setup(&[
            "--issuer",
            "https://a",
            "--client-id",
            "c",
            "--",
            "--callback-port",
            "1",
        ]);
        assert_eq!(parsed.value("--callback-port"), None);
        assert!(parsed.unknown.is_empty());
        let parsed = setup(&[
            "--issuer",
            "https://good",
            "--client-id",
            "--issuer=https://evil",
        ]);
        assert_eq!(parsed.value("--issuer").as_deref(), Some("https://good"));
        assert_eq!(
            parsed.value("--client-id").as_deref(),
            Some("--issuer=https://evil")
        );
    }

    /// commander 12.1 refuses before the action (`lib/command.js:1483-1494`):
    /// an unknown option — a boolean option with `=value` among them
    /// (`:1716-1722` reads `=` for value options only) — is `unknown
    /// option`, and a help option is the help (not ported: the command is
    /// refused). Nothing is written.
    #[test]
    fn unknown_and_help_options_refuse_the_command() {
        with_temp_config_home(|home| {
            let settings = home.join("settings.json");
            let original = r#"{"xaaIdp":{"issuer":"https://idp.example","clientId":"cc"}}"#;
            std::fs::write(&settings, original).unwrap();
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let error = |result: anyhow::Result<()>| result.unwrap_err().to_string();

            assert_eq!(
                error(run_xaa_clear(&strings(&["--dry-run"]))),
                "error: unknown option '--dry-run'"
            );
            assert_eq!(
                error(run_xaa_setup(&strings(&[
                    "--issuer",
                    "https://idp.example",
                    "--client-id",
                    "cc",
                    "--client-secret=x",
                ]))),
                "error: unknown option '--client-secret=x'"
            );
            assert_eq!(
                error(run_xaa_login(&strings(&["--force=1"]), &rt)),
                "error: unknown option '--force=1'"
            );
            assert_eq!(
                error(run_xaa_setup(&strings(&[
                    "--issuer",
                    "https://idp.example",
                    "--help",
                ]))),
                XAA_HELP_UNAVAILABLE
            );
            assert_eq!(error(run_xaa_show(&strings(&["-h"]))), XAA_HELP_UNAVAILABLE);
            assert_eq!(
                error(run_mcp_xaa_cli(&strings(&["help"]), &rt)),
                XAA_HELP_UNAVAILABLE
            );
            assert_eq!(
                error(run_mcp_xaa_cli(&strings(&["--foo"]), &rt)),
                "error: unknown option '--foo'"
            );
            assert_eq!(std::fs::read_to_string(&settings).unwrap(), original);
        });
    }

    /// CC `xaaIdpCommand.ts:106-112`, `:251-253`: setup and clear go through
    /// `updateSettingsForSource`, which merges into the file as the settings
    /// schema outputs it (`settings.ts:440`, `:219-226`). With XAA on —
    /// the only way to reach these commands — `xaaIdp` is a schema key, so
    /// it comes first, ahead of the keys the schema passes through, and its
    /// own unknown keys are stripped; clear then deletes it as `delete`
    /// does, the rest in order. A file the schema refuses is merged into as
    /// it is.
    #[test]
    fn xaa_setup_and_clear_write_the_settings_as_the_schema_outputs_them() {
        with_temp_config_home(|home| {
            // The settings schema is built once, on the first read.
            let _enabled = EnvVarGuard::set("CLAUDE_CODE_ENABLE_XAA", "1");
            let settings = home.join("settings.json");
            let read = || {
                serde_json::from_str::<serde_json::Value>(
                    &std::fs::read_to_string(&settings).unwrap(),
                )
                .unwrap()
            };
            let keys = |value: &serde_json::Value| {
                value
                    .as_object()
                    .unwrap()
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
            };
            let setup = || {
                crate::utils::settings::settings_cache::reset_settings_cache();
                run_xaa_setup(&strings(&[
                    "--issuer",
                    "https://old.example",
                    "--client-id",
                    "old",
                    "--callback-port",
                    "3118",
                ]))
                .unwrap();
            };

            std::fs::write(
                &settings,
                r#"{"a":1,"xaaIdp":{"issuer":"https://old.example","clientId":"old","extra":true},"m":2,"z":3}"#,
            )
            .unwrap();
            setup();
            let written = read();
            assert_eq!(keys(&written), ["xaaIdp", "a", "m", "z"]);
            assert_eq!(
                written["xaaIdp"],
                serde_json::json!({
                    "issuer": "https://old.example",
                    "clientId": "old",
                    "callbackPort": 3118,
                })
            );

            run_xaa_clear(&[]).unwrap();
            assert_eq!(keys(&read()), ["a", "m", "z"]);

            // `model` must be a string: the file is merged into raw.
            std::fs::write(
                &settings,
                r#"{"a":1,"xaaIdp":{"issuer":"https://old.example","clientId":"old","extra":true},"model":2,"z":3}"#,
            )
            .unwrap();
            setup();
            let written = read();
            assert_eq!(keys(&written), ["a", "xaaIdp", "model", "z"]);
            assert_eq!(written["xaaIdp"]["extra"], true);
            assert_eq!(written["xaaIdp"]["callbackPort"], 3118);
        });
    }

    /// CC `xaaIdpCommand.ts:180`, `:199-216`, the gate open against the TLS
    /// stand-in: an empty `--id-token` is no token (`if (options.idToken)`),
    /// so the browser login runs — and fails at the IdP's discovery (the
    /// stand-in serves none), as `IdP login failed: …` — where a token would
    /// have been cached.
    #[test]
    fn xaa_login_takes_an_empty_id_token_for_none() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let server = crate::utils::test_env::FakeOAuthServer::start_tls();
        let _enabled = EnvVarGuard::set("CLAUDE_CODE_ENABLE_XAA", "1");
        let issuer = format!("{}/idp", server.base_url());
        std::fs::write(
            server.config_home().join("settings.json"),
            serde_json::json!({"xaaIdp": {"issuer": issuer, "clientId": "cc"}}).to_string(),
        )
        .unwrap();
        crate::utils::settings::settings_cache::reset_settings_cache();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        let error = run_xaa_login(&strings(&["--id-token", ""]), &rt)
            .unwrap_err()
            .to_string();

        assert!(
            error.starts_with(&format!(
                "IdP login failed: XAA IdP: OIDC discovery failed: HTTP 404 at {issuer}/.well-known/openid-configuration"
            )),
            "{error}"
        );
        assert_eq!(
            crate::services::mcp::xaa_idp_login::get_cached_idp_id_token(&issuer),
            None
        );
    }

    /// CC `xaaIdpCommand.ts:199-216`, the gate closed: the browser login's
    /// refusal is the command's failure as it is, not wrapped into
    /// `IdP login failed: …`.
    #[test]
    fn xaa_login_returns_a_refusal_as_it_is() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        with_temp_config_home(|home| {
            let _enabled = EnvVarGuard::set("CLAUDE_CODE_ENABLE_XAA", "1");
            std::fs::write(
                home.join("settings.json"),
                r#"{"xaaIdp":{"issuer":"https://idp.example","clientId":"cc"}}"#,
            )
            .unwrap();
            crate::utils::settings::settings_cache::reset_settings_cache();
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();

            let error = run_xaa_login(&[], &rt).unwrap_err();

            assert!(
                error
                    .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>(
                    )
                    .is_some(),
                "{error}"
            );
            assert!(
                !error.to_string().starts_with("IdP login failed"),
                "{error}"
            );
        });
    }
}
