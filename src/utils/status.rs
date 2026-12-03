//! Maps to: CC `utils/status.tsx`.

use crate::utils::claudemd::discover_claude_md_files;
use crate::utils::doctor_diagnostic::get_doctor_diagnostic;
use crate::utils::file::get_display_path;
use crate::utils::format::format_number;
use crate::utils::process_env::JsTruthy;
use crate::utils::settings::all_errors::get_settings_with_all_errors;
use crate::utils::settings::constants::get_setting_source_display_name_capitalized;
use crate::utils::settings::{
    SettingSource, SettingsJson, get_enabled_setting_sources, get_managed_file_settings_presence,
    get_settings_for_source,
};
use crate::utils::status_notice_definitions::MAX_MEMORY_CHARACTER_COUNT;

/// Maps to: CC `utils/status.tsx:184-198` `buildMemoryDiagnostics`.
///
/// `getLargeMemoryFiles` (`claudemd.ts:1132-1134`) keeps the files whose
/// `content.length` is over the limit; that length counts UTF-16 code units,
/// and it is also the number shown.
pub fn build_memory_diagnostics() -> Vec<String> {
    let files = discover_claude_md_files();
    files
        .iter()
        .filter_map(|file| {
            let length = file.content.encode_utf16().count();
            (length > MAX_MEMORY_CHARACTER_COUNT).then(|| {
                format!(
                    "Large {} will impact performance ({} chars > {})",
                    get_display_path(&file.path.to_string_lossy()),
                    format_number(length as u64),
                    format_number(MAX_MEMORY_CHARACTER_COUNT as u64),
                )
            })
        })
        .collect()
}

/// Returns the value projection of CC's `Property[]`; the owning iocraft
/// `Status` component supplies the "Setting sources" label.
///
/// Maps to: CC `utils/status.tsx#buildSettingSourcesProperties`.
pub fn build_setting_sources_properties() -> Vec<String> {
    get_enabled_setting_sources()
        .into_iter()
        .filter_map(|source| {
            let settings = get_settings_for_source(source)?;
            if settings == SettingsJson::default() {
                return None;
            }
            if source == SettingSource::Policy {
                let presence = get_managed_file_settings_presence();
                return Some(
                    if presence.has_base && presence.has_drop_ins {
                        "Enterprise managed settings (file + drop-ins)"
                    } else if presence.has_drop_ins {
                        "Enterprise managed settings (drop-ins)"
                    } else {
                        "Enterprise managed settings (file)"
                    }
                    .to_string(),
                );
            }
            Some(get_setting_source_display_name_capitalized(source).to_string())
        })
        .collect()
}

/// Maps to: CC `utils/status.tsx:251-254` `buildInstallationDiagnostics`, the
/// messages of `checkInstall()` (`nativeInstaller/installer.ts:800-940`).
///
/// The native installer is not ported (`docs/MODULE_MAP.tsv` row
/// `utils/nativeInstaller/installer.ts`, missing), so there is no
/// `checkInstall` to ask and no installation message to show.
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

/// Rust text projection of CC `utils/status.tsx:36-39` `Property`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Property {
    pub label: Option<&'static str>,
    pub value: String,
}

fn property(label: &'static str, value: impl Into<String>) -> Property {
    Property {
        label: Some(label),
        value: value.into(),
    }
}

fn unlabeled_property(value: impl Into<String>) -> Property {
    Property {
        label: None,
        value: value.into(),
    }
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

    /// CC `buildInstallationHealthDiagnostics` (`status.tsx:256-284`): the
    /// files of `getSettingsWithAllErrors()` once each in first-seen order —
    /// settings errors, then the user, project and local MCP errors, the
    /// user-scope one carrying no file and so an empty entry — then the
    /// doctor's warnings. The managed-settings warning comes once, from the
    /// doctor.
    #[test]
    fn build_installation_health_diagnostics_lists_invalid_files_then_doctor_warnings() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = scratch_home("health");
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", home.join("config"));
        let _managed = EnvVarGuard::set("CLAUDE_CODE_MANAGED_SETTINGS_PATH", home.join("managed"));
        let _missing = EnvVarGuard::unset("COMETIX_STATUS_MISSING_VAR");
        std::fs::write(
            home.join("managed").join("managed-settings.json"),
            r#"{"strictPluginOnlyCustomization":["mcp","futureSurface"]}"#,
        )
        .unwrap();
        let mut config = crate::utils::config::GlobalConfig::default();
        config.mcp_servers = Some(serde_json::json!({
            "user-server": {"command": "echo", "env": {"TOKEN": "${COMETIX_STATUS_MISSING_VAR}"}}
        }));
        let previous = crate::utils::config::replace_test_global_config(Some(config));
        let project = TempProjectDir::with_files(&[
            (
                ".claude/settings.json",
                r#"{"cleanupPeriodDays": "x", "model": 5}"#,
            ),
            (
                ".mcp.json",
                r#"{"mcpServers": {"fs": {"command": "echo", "env": {"TOKEN": "${COMETIX_STATUS_MISSING_VAR}"}}}}"#,
            ),
        ]);
        crate::utils::settings::settings_cache::reset_settings_cache();

        let settings_file = project.path().join(".claude").join("settings.json");
        let mcp_file = project.path().join(".mcp.json");
        assert_eq!(
            build_installation_health_diagnostics(),
            vec![
                format!(
                    "Found invalid settings files: {}, , {}. They will be ignored.",
                    settings_file.display(),
                    mcp_file.display()
                ),
                "managed-settings.json: strictPluginOnlyCustomization has 1 value(s) this client doesn't recognize: futureSurface"
                    .to_string(),
            ]
        );

        crate::utils::config::replace_test_global_config(previous);
        crate::utils::settings::settings_cache::reset_settings_cache();
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn build_api_provider_properties_matches_official_process_rows() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cert = std::env::temp_dir().join(format!(
            "cometix-status-cert-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&cert, "certificate").unwrap();
        let guards = vec![
            EnvVarGuard::set("CLAUDE_CODE_USE_BEDROCK", "1"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_VERTEX"),
            EnvVarGuard::unset("CLAUDE_CODE_USE_FOUNDRY"),
            EnvVarGuard::set("BEDROCK_BASE_URL", "https://bedrock.example"),
            EnvVarGuard::set("AWS_DEFAULT_REGION", "us-west-2"),
            EnvVarGuard::set("CLAUDE_CODE_SKIP_BEDROCK_AUTH", "true"),
            EnvVarGuard::set("https_proxy", "http://lowercase-proxy"),
            EnvVarGuard::unset("HTTPS_PROXY"),
            EnvVarGuard::unset("http_proxy"),
            EnvVarGuard::unset("HTTP_PROXY"),
            EnvVarGuard::set("NODE_EXTRA_CA_CERTS", "/tmp/ca.pem"),
            EnvVarGuard::set("CLAUDE_CODE_CLIENT_CERT", &cert),
            EnvVarGuard::unset("CLAUDE_CODE_CLIENT_KEY"),
        ];
        // `getMTLSConfig` is memoized.
        crate::utils::mtls::clear_mtls_cache();

        assert_eq!(
            build_api_provider_properties(),
            vec![
                property("API provider", "AWS Bedrock"),
                property("Bedrock base URL", "https://bedrock.example"),
                property("AWS region", "us-west-2"),
                unlabeled_property("AWS auth skipped"),
                property("Proxy", "http://lowercase-proxy"),
                property("Additional CA cert(s)", "/tmp/ca.pem"),
                property("mTLS client cert", cert.to_string_lossy()),
            ]
        );

        drop(guards);
        crate::utils::mtls::clear_mtls_cache();
        let _ = std::fs::remove_file(cert);
    }

    #[test]
    fn build_account_properties_matches_official_sources_without_secret_values() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!(
            "cometix-status-account-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let _config_home = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &dir);
        let _oauth = EnvVarGuard::unset("CLAUDE_CODE_OAUTH_TOKEN");
        let _api_key = EnvVarGuard::unset("ANTHROPIC_API_KEY");
        let _bedrock = EnvVarGuard::unset("CLAUDE_CODE_USE_BEDROCK");
        let _vertex = EnvVarGuard::unset("CLAUDE_CODE_USE_VERTEX");
        let _foundry = EnvVarGuard::unset("CLAUDE_CODE_USE_FOUNDRY");

        let mut config = crate::utils::config::GlobalConfig::default();
        config.primary_api_key = Some("sk-ant-secret".to_string());
        config.oauth_account = Some(crate::utils::config::AccountInfo {
            email_address: Some("user@example.com".to_string()),
            organization_name: Some("Example Org".to_string()),
            ..crate::utils::config::AccountInfo::default()
        });
        let previous = crate::utils::config::replace_test_global_config(Some(config));

        let rows = build_account_properties();
        assert_eq!(
            rows,
            vec![
                property("Auth token", "none"),
                property("API key", "/login managed key"),
                property("Organization", "Example Org"),
                property("Email", "user@example.com"),
            ]
        );
        assert!(rows.iter().all(|row| !row.value.contains("sk-ant-secret")));

        crate::utils::config::replace_test_global_config(previous);
        let _ = std::fs::remove_dir_all(dir);
    }
}
