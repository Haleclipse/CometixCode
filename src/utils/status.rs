//! Maps to: CC `utils/status.tsx`.

use crate::components::design_system::color::{ColorType, color};
use crate::services::mcp::types::{McpServerConnection, McpServerConnectionType};
use crate::utils::claudemd::{
    MAX_MEMORY_CHARACTER_COUNT, discover_claude_md_files, get_large_memory_files,
};
use crate::utils::doctor_diagnostic::get_doctor_diagnostic;
use crate::utils::file::get_display_path;
use crate::utils::format::format_number;
use crate::utils::ide::{
    IDEExtensionInstallationStatus, get_ide_client_name, is_jetbrains_ide, to_ide_display_name,
};
use crate::utils::process_env::JsTruthy;
use crate::utils::settings::all_errors::get_settings_with_all_errors;
use crate::utils::settings::constants::get_setting_source_display_name_capitalized;
use crate::utils::settings::{
    PolicySettingsOrigin, SettingSource, SettingsJson, get_enabled_setting_sources,
    get_managed_file_settings_presence, get_policy_settings_origin, get_settings_for_source,
};
use crate::utils::theme::Theme;
use iocraft::prelude::{Color, StyledSegment};

/// Maps to: CC `utils/status.tsx:184-198` `buildMemoryDiagnostics`. The
/// number shown is `content.length`, UTF-16 code units, as
/// `getLargeMemoryFiles` measures.
pub fn build_memory_diagnostics() -> Vec<String> {
    let files = discover_claude_md_files();
    get_large_memory_files(&files)
        .iter()
        .map(|file| {
            format!(
                "Large {} will impact performance ({} chars > {})",
                get_display_path(&file.path.to_string_lossy()),
                format_number(file.content.encode_utf16().count() as u64),
                format_number(MAX_MEMORY_CHARACTER_COUNT as u64),
            )
        })
        .collect()
}

/// Maps to: CC `utils/status.tsx:200-249` `buildSettingSourcesProperties`.
/// Always one property, even with no source loaded (CC `:243-248`).
pub fn build_setting_sources_properties() -> Vec<Property> {
    let source_names = get_enabled_setting_sources()
        .into_iter()
        .filter_map(|source| {
            let settings = get_settings_for_source(source)?;
            if settings == SettingsJson::default() {
                return None;
            }
            // CC `:213-237`: no origin skips the policy source.
            if source == SettingSource::Policy {
                let name = match get_policy_settings_origin()? {
                    PolicySettingsOrigin::Remote => "Enterprise managed settings (remote)",
                    PolicySettingsOrigin::Plist => "Enterprise managed settings (plist)",
                    PolicySettingsOrigin::Hklm => "Enterprise managed settings (HKLM)",
                    PolicySettingsOrigin::File => {
                        let presence = get_managed_file_settings_presence();
                        if presence.has_base && presence.has_drop_ins {
                            "Enterprise managed settings (file + drop-ins)"
                        } else if presence.has_drop_ins {
                            "Enterprise managed settings (drop-ins)"
                        } else {
                            "Enterprise managed settings (file)"
                        }
                    }
                    PolicySettingsOrigin::Hkcu => "Enterprise managed settings (HKCU)",
                };
                return Some(name.to_string());
            }
            Some(get_setting_source_display_name_capitalized(source).to_string())
        })
        .collect();
    vec![Property {
        label: Some("Setting sources"),
        value: PropertyValue::Array(source_names),
    }]
}

/// Maps to: CC `utils/status.tsx:251-254` `buildInstallationDiagnostics`, the
/// messages of `checkInstall()` (`nativeInstaller/installer.ts:800-940`).
///
/// `checkInstall` returns none for a development build (`:811-815`), which
/// every build of this port is
/// ([`crate::utils::config::INSTALLATION_IS_DEVELOPMENT_BUILD`]); its checks
/// for other builds are not ported (`docs/MODULE_MAP.tsv` row
/// `utils/nativeInstaller/installer.ts`, missing).
pub fn build_installation_diagnostics() -> Vec<String> {
    Vec::new()
}

/// Maps to: CC `utils/status.tsx:256-284` `buildInstallationHealthDiagnostics`.
pub fn build_installation_health_diagnostics() -> Vec<String> {
    let diagnostic = get_doctor_diagnostic();
    let mut items = Vec::new();

    let validation_errors = get_settings_with_all_errors().errors;
    if !validation_errors.is_empty() {
        // `Array.from(new Set(validationErrors.map(error => error.file)))`:
        // first-seen order. An error without a file is `undefined` there, a
        // member of its own that `join` writes as an empty string.
        let mut invalid_files: Vec<Option<String>> = Vec::new();
        for error in validation_errors {
            if !invalid_files.contains(&error.file) {
                invalid_files.push(error.file);
            }
        }
        let file_list = invalid_files
            .into_iter()
            .map(Option::unwrap_or_default)
            .collect::<Vec<_>>()
            .join(", ");

        items.push(format!(
            "Found invalid settings files: {file_list}. They will be ignored."
        ));
    }

    // Add warnings from doctor diagnostic (includes leftover installations, config mismatches, etc.)
    items.extend(diagnostic.warnings.into_iter().map(|warning| warning.issue));

    if diagnostic.has_update_permissions == Some(false) {
        items.push("No write permissions for auto-updates (requires sudo)".to_string());
    }

    items
}

/// Maps to: CC `utils/status.tsx:47-50` `Property`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Property {
    pub label: Option<&'static str>,
    pub value: PropertyValue,
}

/// CC `Property['value']`, `React.ReactNode | Array<string>`, by the three
/// shapes CC's `PropertyValue` (`Settings/Status.tsx:82-107`) and
/// `auth status` (`cli/handlers/auth.ts:269-274`) tell apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PropertyValue {
    /// A string. It may carry Chalk SGR (`color(...)`, `chalk.bold`), which
    /// CC's `<Text>{value}</Text>` writes verbatim.
    String(String),
    /// `Array<string>`.
    Array(Vec<String>),
    /// A non-string node: one `<Text>` flow.
    Node(Vec<StyledSegment>),
}

fn property(label: &'static str, value: impl Into<String>) -> Property {
    Property {
        label: Some(label),
        value: PropertyValue::String(value.into()),
    }
}

fn unlabeled_property(value: impl Into<String>) -> Property {
    Property {
        label: None,
        value: PropertyValue::String(value.into()),
    }
}

/// Maps to: CC `utils/status.tsx:54-67` `buildSandboxProperties`.
pub fn build_sandbox_properties() -> Vec<Property> {
    // CC `"external" !== 'ant'`: the build audience.
    if !crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Ui,
    ) {
        return Vec::new();
    }
    let is_sandboxed = crate::utils::sandbox::sandbox_adapter::is_sandboxing_enabled();
    vec![property(
        "Bash Sandbox",
        if is_sandboxed { "Enabled" } else { "Disabled" },
    )]
}

/// Maps to: CC `utils/status.tsx:69-146` `buildIDEProperties`. CC takes the
/// theme name and resolves `color('error', theme)`; this takes the resolved
/// theme.
pub fn build_ide_properties(
    mcp_clients: &[McpServerConnection],
    ide_installation_status: Option<&IDEExtensionInstallationStatus>,
    theme: &Theme,
) -> Vec<Property> {
    let ide_client = mcp_clients.iter().find(|client| client.name() == "ide");
    let cross = crate::constants::figures::get().cross;

    if let Some(status) = ide_installation_status {
        let ide_name = to_ide_display_name(status.ide_type.as_deref());
        let plugin_or_extension = if is_jetbrains_ide(status.ide_type.as_deref()) {
            "plugin"
        } else {
            "extension"
        };

        // CC `:82` `if (ideInstallationStatus.error)` — JS truthiness; the
        // text is shown as is.
        if let Some(error) = status.error.as_deref().filter(|error| !error.is_empty()) {
            let mut icon = StyledSegment::new(cross);
            icon.styles.color = Some(theme.error);
            return vec![Property {
                label: Some("IDE"),
                value: PropertyValue::Node(vec![
                    icon,
                    StyledSegment::new(format!(
                        " Error installing {ide_name} {plugin_or_extension}: {error}\nPlease restart your IDE and try again."
                    )),
                ]),
            }];
        }

        if status.installed {
            // JS template literals print `null` / `undefined` for the missing
            // versions, and `!==` never equates them.
            let installed_version = status.installed_version.as_deref();
            if let Some(client) = ide_client.and_then(McpServerConnection::as_connected) {
                let server_version = client
                    .server_info
                    .as_ref()
                    .map(|info| info.version.as_str());
                let installed_text = installed_version.unwrap_or("null");
                if !matches!((installed_version, server_version), (Some(a), Some(b)) if a == b) {
                    return vec![property(
                        "IDE",
                        format!(
                            "Connected to {ide_name} {plugin_or_extension} version {installed_text} (server version: {})",
                            server_version.unwrap_or("undefined")
                        ),
                    )];
                }
                return vec![property(
                    "IDE",
                    format!(
                        "Connected to {ide_name} {plugin_or_extension} version {installed_text}"
                    ),
                )];
            }
            return vec![property(
                "IDE",
                format!("Installed {ide_name} {plugin_or_extension}"),
            )];
        }
    } else if let Some(client) = ide_client {
        let ide_name = get_ide_client_name(Some(client)).unwrap_or_else(|| "IDE".to_string());
        if client.connection_type() == McpServerConnectionType::Connected {
            return vec![property(
                "IDE",
                format!("Connected to {ide_name} extension"),
            )];
        }
        return vec![property(
            "IDE",
            format!(
                "{} Not connected to {ide_name}",
                color(Some(theme.error), ColorType::Foreground)(cross)
            ),
        )];
    }

    Vec::new()
}

/// Maps to: CC `utils/status.tsx:148-182` `buildMcpProperties` (theme as in
/// [`build_ide_properties`]).
pub fn build_mcp_properties(mcp_clients: &[McpServerConnection], theme: &Theme) -> Vec<Property> {
    let servers = mcp_clients
        .iter()
        .filter(|client| client.name() != "ide")
        .collect::<Vec<_>>();
    if servers.is_empty() {
        return Vec::new();
    }

    let mut connected = 0usize;
    let mut pending = 0usize;
    let mut needs_auth = 0usize;
    let mut failed = 0usize;
    for server in servers {
        match server.connection_type() {
            McpServerConnectionType::Connected => connected += 1,
            McpServerConnectionType::Pending => pending += 1,
            McpServerConnectionType::NeedsAuth => needs_auth += 1,
            McpServerConnectionType::Failed | McpServerConnectionType::Disabled => failed += 1,
        }
    }

    let tint = |key: Color, text: String| color(Some(key), ColorType::Foreground)(text.as_str());
    let mut parts = Vec::new();
    if connected > 0 {
        parts.push(tint(theme.success, format!("{connected} connected")));
    }
    if needs_auth > 0 {
        parts.push(tint(theme.warning, format!("{needs_auth} need auth")));
    }
    if pending > 0 {
        parts.push(tint(theme.inactive, format!("{pending} pending")));
    }
    if failed > 0 {
        parts.push(tint(theme.error, format!("{failed} failed")));
    }

    vec![property(
        "MCP servers",
        format!(
            "{} {}",
            parts.join(", "),
            tint(theme.inactive, "· /mcp".to_string())
        ),
    )]
}

/// Maps to: CC `utils/status.tsx:286-330` `buildAccountProperties`.
pub fn build_account_properties() -> Vec<Property> {
    let Some(account_info) = crate::utils::auth::get_account_information() else {
        return Vec::new();
    };
    let mut properties = Vec::new();
    if let Some(subscription) = account_info.subscription {
        properties.push(property("Login method", format!("{subscription} Account")));
    }
    if let Some(token_source) = account_info.token_source {
        properties.push(property("Auth token", token_source));
    }
    if let Some(api_key_source) = account_info
        .api_key_source
        .and_then(|source| source.status_label())
    {
        properties.push(property("API key", api_key_source));
    }
    if crate::utils::process_env::var_os("IS_DEMO")
        .as_deref()
        .truthy()
        .is_none()
    {
        if let Some(organization) = account_info.organization {
            properties.push(property("Organization", organization));
        }
        if let Some(email) = account_info.email {
            properties.push(property("Email", email));
        }
    }
    properties
}

fn push_env_property(properties: &mut Vec<Property>, label: &'static str, key: &str) {
    if let Some(value) = crate::utils::process_env::var(key).truthy() {
        properties.push(property(label, value));
    }
}

/// Maps to: CC `utils/status.tsx:332-460` `buildAPIProviderProperties`.
pub fn build_api_provider_properties() -> Vec<Property> {
    use crate::utils::model::providers::ApiProvider;

    let provider = crate::utils::model::providers::get_api_provider();
    let mut properties = Vec::new();
    match provider {
        ApiProvider::FirstParty => {
            push_env_property(&mut properties, "Anthropic base URL", "ANTHROPIC_BASE_URL");
        }
        ApiProvider::Bedrock => {
            properties.push(property("API provider", "AWS Bedrock"));
            push_env_property(&mut properties, "Bedrock base URL", "BEDROCK_BASE_URL");
            properties.push(property(
                "AWS region",
                crate::utils::env_utils::get_aws_region(),
            ));
            if crate::utils::env_utils::is_env_truthy(
                crate::utils::process_env::var("CLAUDE_CODE_SKIP_BEDROCK_AUTH").as_deref(),
            ) {
                properties.push(unlabeled_property("AWS auth skipped"));
            }
        }
        ApiProvider::Vertex => {
            properties.push(property("API provider", "Google Vertex AI"));
            push_env_property(&mut properties, "Vertex base URL", "VERTEX_BASE_URL");
            push_env_property(
                &mut properties,
                "GCP project",
                "ANTHROPIC_VERTEX_PROJECT_ID",
            );
            properties.push(property(
                "Default region",
                crate::utils::env_utils::get_default_vertex_region(),
            ));
            if crate::utils::env_utils::is_env_truthy(
                crate::utils::process_env::var("CLAUDE_CODE_SKIP_VERTEX_AUTH").as_deref(),
            ) {
                properties.push(unlabeled_property("GCP auth skipped"));
            }
        }
        ApiProvider::Foundry => {
            properties.push(property("API provider", "Microsoft Foundry"));
            push_env_property(
                &mut properties,
                "Microsoft Foundry base URL",
                "ANTHROPIC_FOUNDRY_BASE_URL",
            );
            push_env_property(
                &mut properties,
                "Microsoft Foundry resource",
                "ANTHROPIC_FOUNDRY_RESOURCE",
            );
            if crate::utils::env_utils::is_env_truthy(
                crate::utils::process_env::var("CLAUDE_CODE_SKIP_FOUNDRY_AUTH").as_deref(),
            ) {
                properties.push(unlabeled_property("Microsoft Foundry auth skipped"));
            }
        }
    }

    // Maps to CC `status.tsx:428-457`.
    let env = crate::utils::process_env::snapshot();
    if let Some(proxy_url) = crate::utils::proxy::get_proxy_url(&env) {
        properties.push(property("Proxy", proxy_url));
    }

    let mtls_config = crate::utils::mtls::get_mtls_config();
    let truthy = |key: &str| env.var(key).truthy().map(str::to_owned);
    if let Some(extra_certs) = truthy("NODE_EXTRA_CA_CERTS") {
        properties.push(property("Additional CA cert(s)", extra_certs));
    }
    if let Some(mtls_config) = mtls_config {
        // `mtlsConfig.cert && ...`: an empty file's contents are falsy.
        let loaded = |contents: &Option<String>| contents.as_deref().is_some_and(|c| !c.is_empty());
        if let Some(cert_path) =
            truthy("CLAUDE_CODE_CLIENT_CERT").filter(|_| loaded(&mtls_config.cert))
        {
            properties.push(property("mTLS client cert", cert_path));
        }
        if let Some(key_path) =
            truthy("CLAUDE_CODE_CLIENT_KEY").filter(|_| loaded(&mtls_config.key))
        {
            properties.push(property("mTLS client key", key_path));
        }
    }
    properties
}

/// Maps to: CC `utils/status.tsx:462-472` `getModelDisplayLabel`.
pub fn get_model_display_label(main_loop_model: Option<&str>) -> String {
    let mut model_label = crate::utils::model::model::model_display_string(main_loop_model);

    if main_loop_model.is_none() && crate::utils::auth::is_claude_ai_subscriber() {
        let description =
            crate::utils::model::model::get_claude_ai_user_default_model_description(false);
        model_label = format!("{} {description}", chalk::bold("Default"));
    }

    model_label
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK, TempProjectDir};

    /// A scratch home for the config and managed settings, so nothing of the
    /// host's own is read.
    fn scratch_home(name: &str) -> std::path::PathBuf {
        let dir = crate::utils::node_os::tmpdir().join(format!(
            "cometix-status-{name}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::create_dir_all(dir.join("managed")).unwrap();
        dir
    }

    /// CC `buildMemoryDiagnostics` (`status.tsx:184-198`): a memory file whose
    /// `content.length` is over `MAX_MEMORY_CHARACTER_COUNT` is reported with
    /// its display path. The length counts UTF-16 code units, so 20,001
    /// emoji are 40,002 of them; a file at the limit is not reported.
    #[test]
    fn build_memory_diagnostics_reports_files_over_the_limit_in_utf16_units() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = scratch_home("memory");
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", home.join("config"));
        let _managed = EnvVarGuard::set("CLAUDE_CODE_MANAGED_SETTINGS_PATH", home.join("managed"));
        let previous = crate::utils::config::replace_test_global_config(Some(
            crate::utils::config::GlobalConfig::default(),
        ));
        let over = "😀".repeat(20_001);
        let at_limit = "x".repeat(MAX_MEMORY_CHARACTER_COUNT);
        let _project =
            TempProjectDir::with_files(&[("CLAUDE.md", &over), (".claude/CLAUDE.md", &at_limit)]);

        assert_eq!(
            build_memory_diagnostics(),
            vec!["Large CLAUDE.md will impact performance (40.0k chars > 40.0k)".to_string()]
        );

        crate::utils::config::replace_test_global_config(previous);
        let _ = std::fs::remove_dir_all(home);
    }
}
