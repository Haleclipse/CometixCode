//! Maps to: CC `services/mcp/config.ts` read-side config helpers.
//!
//! Scoped configuration parsing and asynchronous source aggregation. Synchronous
//! legacy UI consumers bridge to the same canonical asynchronous aggregate.

use super::types::{ConfigScope, ScopedMcpServerConfig, Transport};
use crate::utils::config::{McpServerConfig, ProjectConfig};
use crate::utils::settings::constants::SettingSource;
use crate::utils::settings::types::SettingsJson;
use crate::utils::zod::js_to_boolean;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const CCR_PROXY_PATH_MARKERS: &[&str] = &["/v2/session_ingress/shttp/mcp/", "/v2/ccr-sessions/"];

/// Maps to: CC `ValidationError.mcpErrorMetadata.severity` for MCP configs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpConfigErrorSeverity {
    Fatal,
    Warning,
}

impl McpConfigErrorSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fatal => "fatal",
            Self::Warning => "warning",
        }
    }
}

/// Maps to: CC `ValidationError.mcpErrorMetadata`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpConfigErrorMetadata {
    pub scope: ConfigScope,
    pub server_name: Option<String>,
    pub severity: McpConfigErrorSeverity,
}

/// Maps to: CC `utils/settings/validation.ts#ValidationError` as produced by
/// `services/mcp/config.ts#parseMcpConfig(...)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpConfigValidationError {
    pub file: Option<String>,
    pub path: String,
    pub message: String,
    pub suggestion: Option<String>,
    pub mcp_error_metadata: McpConfigErrorMetadata,
}

impl McpConfigValidationError {
    pub fn is_missing_file(&self) -> bool {
        self.message.starts_with("MCP config file not found")
    }
}

/// Maps to: CC `getMcpConfigsByScope(scope)` return shape.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpConfigsByScope {
    pub servers: indexmap::IndexMap<String, ScopedMcpServerConfig>,
    pub errors: Vec<McpConfigValidationError>,
}

/// Maps to the anonymous result of CC getClaudeCodeMcpConfigs/getAllMcpConfigs.
/// Plugin loading errors are distinct from per-file settings validation errors.
#[derive(Clone, Debug, Default)]
pub struct McpConfigs {
    pub servers: indexmap::IndexMap<String, ScopedMcpServerConfig>,
    pub errors: Vec<crate::types::plugin::PluginError>,
}

fn mcp_config_error(
    scope: ConfigScope,
    file: Option<&Path>,
    path: impl Into<String>,
    message: impl Into<String>,
    severity: McpConfigErrorSeverity,
    server_name: Option<&str>,
    suggestion: Option<String>,
) -> McpConfigValidationError {
    McpConfigValidationError {
        file: file.map(|path| path.display().to_string()),
        path: path.into(),
        message: message.into(),
        suggestion,
        mcp_error_metadata: McpConfigErrorMetadata {
            scope,
            server_name: server_name.map(str::to_string),
            severity,
        },
    }
}

/// Maps to: CC `services/mcp/config.ts:181-193#unwrapCcrProxyUrl`:
/// `new URL(url).searchParams.get('mcp_url')`, and `original || url`, so a
/// URL that does not parse, a missing key and an empty value all keep `url`.
/// The query is read as `URLSearchParams` reads it (WHATWG
/// `application/x-www-form-urlencoded`): keys and values are `+`- and
/// percent-decoded, bytes that are not UTF-8 become U+FFFD, the first
/// `mcp_url` wins, the fragment is not part of it. `form_urlencoded` decodes
/// lossily as the standard does; ada's `UrlSearchParams::get` hands the
/// decoded bytes back unchecked, which a `%FF` turns into an invalid `str`.
pub fn unwrap_ccr_proxy_url(url: &str) -> String {
    if !CCR_PROXY_PATH_MARKERS
        .iter()
        .any(|marker| url.contains(marker))
    {
        return url.to_string();
    }
    let Ok(parsed) = ada_url::Url::parse(url, None) else {
        return url.to_string();
    };
    let query = parsed.search();
    let query = query.strip_prefix('?').unwrap_or(query);
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(key, _)| key == "mcp_url")
        .map(|(_, original)| original.into_owned())
        .filter(|original| !original.is_empty())
        .unwrap_or_else(|| url.to_string())
}

fn scoped_server_command_array(config: &ScopedMcpServerConfig) -> Option<Vec<String>> {
    if config.transport != Transport::Stdio {
        return None;
    }
    let command = config.command.as_ref()?;
    Some(
        std::iter::once(command.clone())
            .chain(config.args.iter().cloned())
            .collect(),
    )
}

/// Maps to: CC `services/mcp/config.ts#getMcpServerSignature`.
pub fn get_mcp_server_signature(config: &ScopedMcpServerConfig) -> Option<String> {
    if let Some(command) = scoped_server_command_array(config) {
        let encoded = serde_json::to_string(&command).unwrap_or_else(|_| "[]".to_string());
        return Some(format!("stdio:{encoded}"));
    }
    config
        .url
        .as_deref()
        .map(|url| format!("url:{}", unwrap_ccr_proxy_url(url)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerDedupSuppression {
    pub name: String,
    pub duplicate_of: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpServerDedupResult {
    pub servers: indexmap::IndexMap<String, ScopedMcpServerConfig>,
    pub suppressed: Vec<McpServerDedupSuppression>,
}

/// Maps to: CC `services/mcp/config.ts#dedupPluginMcpServers`.
pub fn dedup_plugin_mcp_servers_readonly(
    plugin_servers: &indexmap::IndexMap<String, ScopedMcpServerConfig>,
    manual_servers: &indexmap::IndexMap<String, ScopedMcpServerConfig>,
) -> McpServerDedupResult {
    let mut manual_signatures = BTreeMap::<String, String>::new();
    for (name, config) in crate::utils::process_env::ecmascript_object_entries(manual_servers) {
        if let Some(signature) = get_mcp_server_signature(config) {
            manual_signatures
                .entry(signature)
                .or_insert_with(|| name.to_owned());
        }
    }

    let mut servers = indexmap::IndexMap::new();
    let mut suppressed = Vec::new();
    let mut seen_plugin_signatures = BTreeMap::<String, String>::new();
    for (name, config) in crate::utils::process_env::ecmascript_object_entries(plugin_servers) {
        let Some(signature) = get_mcp_server_signature(config) else {
            servers.insert(name.to_owned(), config.clone());
            continue;
        };
        if let Some(duplicate_of) = manual_signatures.get(&signature) {
            crate::utils::debug::log_for_debugging(&format!(
                "Suppressing plugin MCP server \"{name}\": duplicates \"{duplicate_of}\""
            ));
            suppressed.push(McpServerDedupSuppression {
                name: name.to_owned(),
                duplicate_of: duplicate_of.clone(),
            });
            continue;
        }
        if let Some(duplicate_of) = seen_plugin_signatures.get(&signature) {
            crate::utils::debug::log_for_debugging(&format!(
                "Suppressing plugin MCP server \"{name}\": duplicates \"{duplicate_of}\""
            ));
            suppressed.push(McpServerDedupSuppression {
                name: name.to_owned(),
                duplicate_of: duplicate_of.clone(),
            });
            continue;
        }
        seen_plugin_signatures.insert(signature, name.to_owned());
        servers.insert(name.to_owned(), config.clone());
    }

    McpServerDedupResult {
        servers,
        suppressed,
    }
}

/// Maps to: CC `services/mcp/config.ts#dedupClaudeAiMcpServers`.
pub fn dedup_claude_ai_mcp_servers_readonly(
    claude_ai_servers: &indexmap::IndexMap<String, ScopedMcpServerConfig>,
    manual_servers: &indexmap::IndexMap<String, ScopedMcpServerConfig>,
    project_config: &ProjectConfig,
) -> McpServerDedupResult {
    let mut manual_signatures = BTreeMap::<String, String>::new();
    for (name, config) in crate::utils::process_env::ecmascript_object_entries(manual_servers) {
        if is_mcp_server_disabled_in_project_config(name, project_config) {
            continue;
        }
        if let Some(signature) = get_mcp_server_signature(config) {
            manual_signatures
                .entry(signature)
                .or_insert_with(|| name.to_owned());
        }
    }

    let mut servers = indexmap::IndexMap::new();
    let mut suppressed = Vec::new();
    for (name, config) in crate::utils::process_env::ecmascript_object_entries(claude_ai_servers) {
        let Some(signature) = get_mcp_server_signature(config) else {
            servers.insert(name.to_owned(), config.clone());
            continue;
        };
        if let Some(duplicate_of) = manual_signatures.get(&signature) {
            crate::utils::debug::log_for_debugging(&format!(
                "Suppressing claude.ai connector \"{name}\": duplicates \"{duplicate_of}\""
            ));
            suppressed.push(McpServerDedupSuppression {
                name: name.to_owned(),
                duplicate_of: duplicate_of.clone(),
            });
            continue;
        }
        servers.insert(name.to_owned(), config.clone());
    }

    McpServerDedupResult {
        servers,
        suppressed,
    }
}

fn scoped_server_url(config: &ScopedMcpServerConfig) -> Option<&str> {
    config.url.as_deref()
}

/// Maps to: CC `services/mcp/config.ts#urlPatternToRegex`.
pub fn url_pattern_to_regex(pattern: &str) -> regex::Regex {
    let mut regex_pattern = String::from("^");
    for ch in pattern.chars() {
        if ch == '*' {
            regex_pattern.push_str(".*");
        } else {
            regex_pattern.push_str(&regex::escape(&ch.to_string()));
        }
    }
    regex_pattern.push('$');
    regex::Regex::new(&regex_pattern).expect("escaped MCP URL pattern must compile")
}

/// Maps to: CC `services/mcp/config.ts#urlMatchesPattern`.
pub fn url_matches_pattern(url: &str, pattern: &str) -> bool {
    url_pattern_to_regex(pattern).is_match(url)
}

fn command_arrays_match(a: &[String], b: &[String]) -> bool {
    a == b
}

/// Maps to: CC `services/mcp/config.ts#shouldAllowManagedMcpServersOnly`.
pub fn should_allow_managed_mcp_servers_only_from_policy(
    policy_settings: Option<&SettingsJson>,
) -> bool {
    policy_settings.and_then(|settings| settings.allow_managed_mcp_servers_only) == Some(true)
}

/// Maps to: CC `services/mcp/config.ts#shouldAllowManagedMcpServersOnly`.
pub fn should_allow_managed_mcp_servers_only() -> bool {
    should_allow_managed_mcp_servers_only_from_policy(
        crate::utils::settings::get_settings_for_source(SettingSource::Policy).as_ref(),
    )
}

fn is_mcp_server_denied_with_settings(
    server_name: &str,
    config: Option<&ScopedMcpServerConfig>,
    settings: &SettingsJson,
) -> bool {
    let Some(denied) = settings.denied_mcp_servers.as_ref() else {
        return false;
    };

    if denied
        .iter()
        .any(|entry| entry.server_name.as_deref() == Some(server_name))
    {
        return true;
    }

    if let Some(config) = config {
        if let Some(server_command) = scoped_server_command_array(config) {
            if denied.iter().any(|entry| {
                entry
                    .server_command
                    .as_ref()
                    .is_some_and(|command| command_arrays_match(command, &server_command))
            }) {
                return true;
            }
        }

        if let Some(server_url) = scoped_server_url(config) {
            if denied.iter().any(|entry| {
                entry
                    .server_url
                    .as_ref()
                    .is_some_and(|pattern| url_matches_pattern(server_url, pattern))
            }) {
                return true;
            }
        }
    }

    false
}

fn is_mcp_server_allowed_by_policy_with_settings(
    server_name: &str,
    config: Option<&ScopedMcpServerConfig>,
    allowlist_settings: &SettingsJson,
    denylist_settings: &SettingsJson,
) -> bool {
    if is_mcp_server_denied_with_settings(server_name, config, denylist_settings) {
        return false;
    }

    let Some(allowed) = allowlist_settings.allowed_mcp_servers.as_ref() else {
        return true;
    };
    if allowed.is_empty() {
        return false;
    }

    let name_allowed = || {
        allowed
            .iter()
            .any(|entry| entry.server_name.as_deref() == Some(server_name))
    };

    let Some(config) = config else {
        return name_allowed();
    };

    let has_command_entries = allowed.iter().any(|entry| entry.server_command.is_some());
    let has_url_entries = allowed.iter().any(|entry| entry.server_url.is_some());

    if let Some(server_command) = scoped_server_command_array(config) {
        if has_command_entries {
            return allowed.iter().any(|entry| {
                entry
                    .server_command
                    .as_ref()
                    .is_some_and(|command| command_arrays_match(command, &server_command))
            });
        }
        return name_allowed();
    }

    if let Some(server_url) = scoped_server_url(config) {
        if has_url_entries {
            return allowed.iter().any(|entry| {
                entry
                    .server_url
                    .as_ref()
                    .is_some_and(|pattern| url_matches_pattern(server_url, pattern))
            });
        }
        return name_allowed();
    }

    name_allowed()
}

/// Maps to: CC `services/mcp/config.ts#isMcpServerAllowedByPolicy`.
pub fn is_mcp_server_allowed_by_policy_readonly(
    server_name: &str,
    config: Option<&ScopedMcpServerConfig>,
) -> bool {
    let policy_settings = crate::utils::settings::get_settings_for_source(SettingSource::Policy);
    let allowlist_settings =
        if should_allow_managed_mcp_servers_only_from_policy(policy_settings.as_ref()) {
            policy_settings.unwrap_or_default()
        } else {
            crate::utils::settings::get_initial_settings()
        };
    let denylist_settings = crate::utils::settings::get_initial_settings();
    is_mcp_server_allowed_by_policy_with_settings(
        server_name,
        config,
        &allowlist_settings,
        &denylist_settings,
    )
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpPolicyFilterResult {
    pub allowed: indexmap::IndexMap<String, ScopedMcpServerConfig>,
    pub blocked: Vec<String>,
}

/// Maps to: CC `services/mcp/config.ts#filterMcpServersByPolicy`.
pub fn filter_mcp_servers_by_policy_with_settings(
    configs: indexmap::IndexMap<String, ScopedMcpServerConfig>,
    allowlist_settings: &SettingsJson,
    denylist_settings: &SettingsJson,
) -> McpPolicyFilterResult {
    let mut allowed = indexmap::IndexMap::new();
    let mut blocked = Vec::new();
    for (name, config) in crate::utils::process_env::ecmascript_object_entries(&configs)
        .into_iter()
        .map(|(name, config)| (name.to_owned(), config.clone()))
    {
        if config.transport == Transport::Sdk
            || is_mcp_server_allowed_by_policy_with_settings(
                &name,
                Some(&config),
                allowlist_settings,
                denylist_settings,
            )
        {
            allowed.insert(name, config);
        } else {
            blocked.push(name);
        }
    }
    McpPolicyFilterResult { allowed, blocked }
}

/// Maps to: CC `services/mcp/config.ts#filterMcpServersByPolicy`.
pub fn filter_mcp_servers_by_policy_readonly(
    configs: indexmap::IndexMap<String, ScopedMcpServerConfig>,
) -> McpPolicyFilterResult {
    let policy_settings = crate::utils::settings::get_settings_for_source(SettingSource::Policy);
    let allowlist_settings =
        if should_allow_managed_mcp_servers_only_from_policy(policy_settings.as_ref()) {
            policy_settings.unwrap_or_default()
        } else {
            crate::utils::settings::get_initial_settings()
        };
    let denylist_settings = crate::utils::settings::get_initial_settings();
    filter_mcp_servers_by_policy_with_settings(configs, &allowlist_settings, &denylist_settings)
}

fn config_uses_windows_npx_without_cmd(
    config: &McpServerConfig,
    platform: crate::utils::env::Platform,
) -> bool {
    if platform != crate::utils::env::Platform::Windows {
        return false;
    }
    if super::types::transport_from_config(config) != Transport::Stdio {
        return false;
    }
    let Some(command) = config.command.as_deref() else {
        return false;
    };
    command == "npx" || command.ends_with("\\npx") || command.ends_with("/npx")
}

fn expand_config_env_vars(mut config: McpServerConfig) -> (McpServerConfig, Vec<String>) {
    let mut missing = Vec::<String>::new();
    let mut expand = |value: String| {
        let (expanded, vars) =
            crate::services::mcp::env_expansion::expand_env_vars_in_string(&value);
        missing.extend(vars);
        expanded
    };

    match super::types::transport_from_config(&config) {
        Transport::Stdio => {
            config.command = config.command.map(&mut expand);
            config.args = config
                .args
                .map(|args| args.into_iter().map(&mut expand).collect());
            config.env = config.env.map(|env| {
                env.into_iter()
                    .map(|(key, value)| (key, expand(value)))
                    .collect()
            });
        }
        Transport::Sse | Transport::Http | Transport::Ws => {
            config.url = config.url.map(&mut expand);
            config.headers = config.headers.map(|headers| {
                headers
                    .into_iter()
                    .map(|(key, value)| (key, expand(value)))
                    .collect()
            });
        }
        Transport::SseIde | Transport::WsIde | Transport::Sdk | Transport::ClaudeAiProxy => {}
    }

    let mut seen = BTreeSet::new();
    missing.retain(|var| seen.insert(var.clone()));
    (config, missing)
}

/// Maps to: CC `services/mcp/config.ts#parseMcpConfig`.
pub fn parse_mcp_config_value_readonly(
    config_object: &Value,
    expand_vars: bool,
    scope: ConfigScope,
    file_path: Option<&Path>,
) -> McpConfigsByScope {
    let (configs, errors) = parse_mcp_server_configs(config_object, expand_vars, scope, file_path);
    McpConfigsByScope {
        servers: configs
            .into_iter()
            .map(|(name, config)| (name, ScopedMcpServerConfig::from_config(scope, &config)))
            .collect(),
        errors,
    }
}

/// `parseMcpConfig`'s servers before a scope is added to them, as
/// `.mcp.json` writes them back.
fn parse_mcp_server_configs(
    config_object: &Value,
    expand_vars: bool,
    scope: ConfigScope,
    file_path: Option<&Path>,
) -> (
    indexmap::IndexMap<String, McpServerConfig>,
    Vec<McpConfigValidationError>,
) {
    let mut errors = Vec::new();
    let validated = match crate::utils::zod::safe_parse(
        super::types::mcp_json_config_schema(),
        config_object,
    ) {
        Ok(validated) => validated,
        Err(error) => {
            errors.extend(error.issues.into_iter().map(|issue| {
                let path = issue
                    .path
                    .iter()
                    .map(|part| match part {
                        crate::utils::zod::PathSegment::Key(key) => key.clone(),
                        crate::utils::zod::PathSegment::Index(index) => index.to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(".");
                mcp_config_error(
                    scope,
                    file_path,
                    path,
                    "Does not adhere to MCP server configuration schema",
                    McpConfigErrorSeverity::Fatal,
                    None,
                    None,
                )
            }));
            return (indexmap::IndexMap::new(), errors);
        }
    };
    let mut raw_servers = indexmap::IndexMap::<String, McpServerConfig>::new();
    for (name, value) in crate::utils::process_env::ecmascript_object_entries(
        validated["mcpServers"]
            .as_object()
            .expect("canonical MCP config object"),
    ) {
        let config: McpServerConfig = serde_json::from_value(value.clone())
            .expect("canonical MCP schema output fits the typed carrier");
        raw_servers.insert(name.to_owned(), config);
    }

    let mut servers = indexmap::IndexMap::new();
    for (name, config) in raw_servers {
        let (config, missing_vars) = if expand_vars {
            expand_config_env_vars(config)
        } else {
            (config, Vec::new())
        };
        if !missing_vars.is_empty() {
            errors.push(mcp_config_error(
                scope,
                file_path,
                format!("mcpServers.{name}"),
                format!("Missing environment variables: {}", missing_vars.join(", ")),
                McpConfigErrorSeverity::Warning,
                Some(&name),
                Some(format!(
                    "Set the following environment variables: {}",
                    missing_vars.join(", ")
                )),
            ));
        }
        if config_uses_windows_npx_without_cmd(&config, crate::utils::env::get().platform) {
            errors.push(mcp_config_error(
                scope,
                file_path,
                format!("mcpServers.{name}"),
                "Windows requires 'cmd /c' wrapper to execute npx",
                McpConfigErrorSeverity::Warning,
                Some(&name),
                Some("Change command to \"cmd\" with args [\"/c\", \"npx\", ...]. See: https://code.claude.com/docs/en/mcp#configure-mcp-servers".to_string()),
            ));
        }
        servers.insert(name, config);
    }

    (servers, errors)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DynamicMcpConfigResult {
    pub servers: indexmap::IndexMap<String, ScopedMcpServerConfig>,
    pub errors: Vec<McpConfigValidationError>,
    pub blocked: Vec<String>,
}

/// Maps to CC `main.tsx` variadic `--mcp-config <configs...>` parsing. Each
/// item is first interpreted as inline JSON, then as a file path; later valid
/// items override earlier server names.
pub fn parse_dynamic_mcp_configs_readonly(items: &[String]) -> DynamicMcpConfigResult {
    let mut servers = indexmap::IndexMap::new();
    let mut errors = Vec::new();

    for item in items
        .iter()
        .map(|item| item.trim())
        .filter(|item| !item.is_empty())
    {
        let parsed = match serde_json::from_str::<Value>(item) {
            Ok(value) if js_to_boolean(&value) => parse_mcp_config_value_readonly(
                &value,
                true,
                ConfigScope::Dynamic,
                Some(Path::new("command line")),
            ),
            Ok(_) | Err(_) => {
                let path = PathBuf::from(item);
                let path = if path.is_absolute() {
                    path
                } else {
                    std::env::current_dir().unwrap_or_default().join(path)
                };
                parse_mcp_config_from_file_path_readonly(&path, true, ConfigScope::Dynamic)
            }
        };
        if parsed.errors.is_empty() {
            servers.extend(parsed.servers);
        } else {
            errors.extend(parsed.errors);
        }
    }

    if !errors.is_empty() {
        return DynamicMcpConfigResult {
            servers: indexmap::IndexMap::new(),
            errors,
            blocked: Vec::new(),
        };
    }

    let filtered = filter_mcp_servers_by_policy_readonly(servers);
    DynamicMcpConfigResult {
        servers: filtered.allowed,
        errors,
        blocked: filtered.blocked,
    }
}

pub fn format_dynamic_mcp_config_errors(errors: &[McpConfigValidationError]) -> String {
    errors
        .iter()
        .map(|error| {
            if error.path.is_empty() {
                error.message.clone()
            } else {
                format!("{}: {}", error.path, error.message)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Maps to: CC `services/mcp/config.ts#parseMcpConfigFromFilePath`.
pub fn parse_mcp_config_from_file_path_readonly(
    file_path: &Path,
    expand_vars: bool,
    scope: ConfigScope,
) -> McpConfigsByScope {
    match read_mcp_config_file(file_path, scope) {
        Ok(parsed) => parse_mcp_config_value_readonly(&parsed, expand_vars, scope, Some(file_path)),
        Err(error) => McpConfigsByScope {
            servers: indexmap::IndexMap::new(),
            errors: vec![error],
        },
    }
}

/// `parseMcpConfigFromFilePath` up to the parsed JSON (`config.ts:1384-1440`).
fn read_mcp_config_file(
    file_path: &Path,
    scope: ConfigScope,
) -> Result<Value, McpConfigValidationError> {
    let content = match crate::utils::fs_operations::get_fs_implementation()
        .read_file_sync(file_path, crate::utils::fs_operations::BufferEncoding::Utf8)
        .map(|text| text.to_string_lossy())
    {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(mcp_config_error(
                scope,
                Some(file_path),
                "",
                format!("MCP config file not found: {}", file_path.display()),
                McpConfigErrorSeverity::Fatal,
                None,
                Some("Check that the file path is correct".to_string()),
            ));
        }
        Err(error) => {
            crate::utils::debug::log_for_debugging(&format!(
                "MCP config read error for {}: {error}",
                file_path.display()
            ));
            return Err(mcp_config_error(
                scope,
                Some(file_path),
                "",
                format!("Failed to read file: {error}"),
                McpConfigErrorSeverity::Fatal,
                None,
                Some("Check file permissions and ensure the file exists".to_string()),
            ));
        }
    };

    // CC `safeParseJSON` (a BOM stripped) and `if (!parsedJson)` (`:1438-1441`).
    let parsed = crate::utils::json::safe_parse_json(Some(&content), false);
    if js_to_boolean(&parsed) {
        return Ok((*parsed).clone());
    }
    crate::utils::debug::log_for_debugging(&format!(
        "MCP config for {} is not valid JSON",
        file_path.display()
    ));
    Err(mcp_config_error(
        scope,
        Some(file_path),
        "",
        "MCP config is not a valid JSON",
        McpConfigErrorSeverity::Fatal,
        None,
        Some("Fix the JSON syntax errors in the file".to_string()),
    ))
}

/// Maps to: CC `getProjectMcpConfigsFromCwd` (`config.ts:843-882`), the
/// servers of the current directory's `.mcp.json` alone, env expanded, as
/// `addMcpConfig` and `removeMcpConfig` write them back.
///
/// `@cometix offset:` CC answers with no servers when the file cannot be read
/// or validated, or when project settings are off, and `addMcpConfig` then
/// writes over it. Here a file with nothing to lose (missing, blank or `{}`)
/// is an empty table; any other file that is not read in full is an error and
/// nothing is written.
fn project_mcp_servers_from_cwd() -> anyhow::Result<indexmap::IndexMap<String, McpServerConfig>> {
    let file_path = crate::utils::cwd::get_cwd().join(".mcp.json");
    let refuse = |reason: &str| {
        anyhow::anyhow!(
            "Refusing to modify {}: {reason}. The file was left unchanged.",
            file_path.display()
        )
    };
    let blank = || {
        use crate::utils::string_utils::JsTrim as _;
        crate::utils::fs_operations::get_fs_implementation()
            .read_file_sync(
                &file_path,
                crate::utils::fs_operations::BufferEncoding::Utf8,
            )
            .is_ok_and(|text| text.to_string_lossy().js_trim().is_empty())
    };
    match read_mcp_config_file(&file_path, ConfigScope::Project) {
        Err(error) if error.is_missing_file() => Ok(indexmap::IndexMap::new()),
        Err(_) if blank() => Ok(indexmap::IndexMap::new()),
        // `{}`, or a `mcpServers` with nothing in it.
        Ok(parsed)
            if parsed.as_object().is_some_and(|object| {
                object.iter().all(|(key, value)| {
                    key == "mcpServers" && value.as_object().is_some_and(serde_json::Map::is_empty)
                })
            }) =>
        {
            Ok(indexmap::IndexMap::new())
        }
        _ if !crate::utils::settings::is_setting_source_enabled(SettingSource::Project) => Err(
            refuse("the project setting source is disabled, so its servers are not read"),
        ),
        Err(error) => Err(refuse(&error.message)),
        Ok(parsed) => {
            let (servers, errors) =
                parse_mcp_server_configs(&parsed, true, ConfigScope::Project, Some(&file_path));
            match errors
                .iter()
                .find(|error| error.mcp_error_metadata.severity == McpConfigErrorSeverity::Fatal)
            {
                Some(error) => Err(refuse(&format_dynamic_mcp_config_errors(
                    std::slice::from_ref(error),
                ))),
                None => Ok(servers),
            }
        }
    }
}

/// Maps to: CC `writeMcpjsonFile` (`config.ts:88-131`): a temporary file
/// beside `.mcp.json`, synced, with the old file's mode, renamed over it (a
/// symlink is replaced, not followed).
fn write_mcpjson_file(servers: indexmap::IndexMap<String, McpServerConfig>) -> anyhow::Result<()> {
    let path = crate::utils::cwd::get_cwd().join(".mcp.json");
    let mut entries = serde_json::Map::new();
    for (name, config) in servers {
        entries.insert(name, serde_json::to_value(config)?);
    }
    let content = crate::utils::slow_operations::json_stringify(
        &serde_json::json!({ "mcpServers": entries }),
        2,
    );

    let existing = match std::fs::metadata(&path) {
        Ok(metadata) => Some(metadata.permissions()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    // SECURITY DEVIATION, as `utils/file.rs` has it: CC's pid/timestamp name
    // is replaced by an unguessable one opened with `create_new`.
    let temporary = PathBuf::from(format!(
        "{}.tmp.{}.{}",
        path.display(),
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    // No direct-write fallback: a failure leaves `.mcp.json` as it was.
    let written = (|| -> std::io::Result<()> {
        use std::io::Write as _;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
            options.mode(
                existing
                    .as_ref()
                    .map_or(0o644, |permissions| permissions.mode() & 0o777),
            );
        }
        let mut file = options.open(&temporary)?;
        file.write_all(content.as_bytes())?;
        file.sync_data()?;
        drop(file);
        if let Some(permissions) = existing.clone() {
            std::fs::set_permissions(&temporary, permissions)?;
        }
        std::fs::rename(&temporary, &path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    Ok(written?)
}

/// Maps to: CC `addMcpConfig` (`config.ts:625-761`).
pub fn add_mcp_config(name: &str, config: &Value, scope: ConfigScope) -> anyhow::Result<()> {
    if name
        .chars()
        .any(|ch| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'))
    {
        anyhow::bail!(
            "Invalid name {name}. Names can only contain letters, numbers, hyphens, and underscores."
        );
    }
    // Block reserved server names
    if crate::utils::claude_in_chrome::common::is_claude_in_chrome_mcp_server(name)
        || (crate::utils::feature_flags::feature_enabled(
            crate::utils::feature_flags::FeatureFlag::ChicagoMcp,
        ) && crate::utils::computer_use::common::is_computer_use_mcp_server(name))
    {
        anyhow::bail!("Cannot add MCP server \"{name}\": this name is reserved.");
    }
    // An enterprise MCP config has exclusive control.
    if does_enterprise_mcp_config_exist_readonly() {
        anyhow::bail!(
            "Cannot add MCP server: enterprise MCP configuration is active and has exclusive control over MCP servers"
        );
    }

    // Validate config first (needed for command-based policy checks)
    let validated = crate::utils::zod::safe_parse(super::types::mcp_server_config_schema(), config)
        .map_err(|error| {
            let issues = error
                .issues
                .iter()
                .map(|issue| {
                    let path = issue
                        .path
                        .iter()
                        .map(|part| match part {
                            crate::utils::zod::PathSegment::Key(key) => key.clone(),
                            crate::utils::zod::PathSegment::Index(index) => index.to_string(),
                        })
                        .collect::<Vec<_>>()
                        .join(".");
                    format!("{path}: {}", issue.message)
                })
                .collect::<Vec<_>>()
                .join(", ");
            anyhow::anyhow!("Invalid configuration: {issues}")
        })?;
    let typed: McpServerConfig = serde_json::from_value(validated.clone())?;

    let checked = ScopedMcpServerConfig::from_config(scope, &typed);
    if is_mcp_server_denied_with_settings(
        name,
        Some(&checked),
        &crate::utils::settings::get_initial_settings(),
    ) {
        anyhow::bail!(
            "Cannot add MCP server \"{name}\": server is explicitly blocked by enterprise policy"
        );
    }
    if !is_mcp_server_allowed_by_policy_readonly(name, Some(&checked)) {
        anyhow::bail!("Cannot add MCP server \"{name}\": not allowed by enterprise policy");
    }

    match scope {
        ConfigScope::Project => {
            let mut servers = project_mcp_servers_from_cwd()?;
            if servers.contains_key(name) {
                anyhow::bail!("MCP server {name} already exists in .mcp.json");
            }
            servers.insert(name.to_string(), typed);
            write_mcpjson_file(servers)
                .map_err(|error| anyhow::anyhow!("Failed to write to .mcp.json: Error: {error}"))
        }
        ConfigScope::User => {
            if has_server(
                crate::utils::config::load_global_config()
                    .mcp_servers
                    .as_ref(),
                name,
            ) {
                anyhow::bail!("MCP server {name} already exists in user config");
            }
            crate::utils::config::save_global_config(|current| {
                set_server(&mut current.mcp_servers, name, validated.clone());
            })
        }
        ConfigScope::Local => {
            let project_config = crate::utils::config::get_current_project_config();
            if has_server(project_config.mcp_servers.as_ref(), name) {
                anyhow::bail!("MCP server {name} already exists in local config");
            }
            crate::utils::config::save_current_project_config(|current| {
                set_server(&mut current.mcp_servers, name, validated.clone());
            })
        }
        other => anyhow::bail!("Cannot add MCP server to scope: {}", other.as_str()),
    }
}

/// Maps to: CC `removeMcpConfig` (`config.ts:769-834`).
pub fn remove_mcp_config(name: &str, scope: ConfigScope) -> anyhow::Result<()> {
    match scope {
        ConfigScope::Project => {
            let mut servers = project_mcp_servers_from_cwd()?;
            if servers.shift_remove(name).is_none() {
                anyhow::bail!("No MCP server found with name: {name} in .mcp.json");
            }
            write_mcpjson_file(servers)
                .map_err(|error| anyhow::anyhow!("Failed to remove from .mcp.json: Error: {error}"))
        }
        ConfigScope::User => {
            if !has_server(
                crate::utils::config::load_global_config()
                    .mcp_servers
                    .as_ref(),
                name,
            ) {
                anyhow::bail!("No user-scoped MCP server found with name: {name}");
            }
            crate::utils::config::save_global_config(|current| {
                delete_server(&mut current.mcp_servers, name);
            })
        }
        ConfigScope::Local => {
            let project_config = crate::utils::config::get_current_project_config();
            if !has_server(project_config.mcp_servers.as_ref(), name) {
                anyhow::bail!("No project-local MCP server found with name: {name}");
            }
            crate::utils::config::save_current_project_config(|current| {
                delete_server(&mut current.mcp_servers, name);
            })
        }
        other => anyhow::bail!("Cannot remove MCP server from scope: {}", other.as_str()),
    }
}

/// `config.mcpServers?.[name]`.
pub(crate) fn has_server(mcp_servers: Option<&Value>, name: &str) -> bool {
    mcp_servers
        .and_then(|servers| servers.get(name))
        .is_some_and(js_to_boolean)
}

/// `{ ...current.mcpServers, [name]: config }`.
fn set_server(mcp_servers: &mut Option<Value>, name: &str, config: Value) {
    let mut servers = mcp_servers
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    servers.insert(name.to_string(), config);
    *mcp_servers = Some(Value::Object(servers));
}

/// `const { [name]: _, ...rest } = current.mcpServers ?? {}`.
fn delete_server(mcp_servers: &mut Option<Value>, name: &str) {
    let mut servers = mcp_servers
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    servers.shift_remove(name);
    *mcp_servers = Some(Value::Object(servers));
}

fn current_project_mcp_dirs() -> Vec<PathBuf> {
    // CC `config.ts:915` `let currentDir = getCwd()`.
    let mut current = crate::utils::cwd::get_cwd();
    let mut dirs = Vec::new();
    loop {
        if current.parent().is_none() {
            break;
        }
        dirs.push(current.clone());
        let Some(parent) = current.parent() else {
            break;
        };
        let parent = parent.to_path_buf();
        if parent == current {
            break;
        }
        current = parent;
    }
    dirs.reverse();
    dirs
}

/// The `logForDebugging(..., { level: 'error' })` CC writes for a config
/// file's errors other than its being missing (`config.ts:937-943`,
/// `:1010-1016`).
fn log_mcp_config_file_errors(
    label: &str,
    path: &std::path::Path,
    errors: &[McpConfigValidationError],
) {
    if errors.is_empty() {
        return;
    }
    let messages = Value::Array(
        errors
            .iter()
            .map(|error| Value::String(error.message.clone()))
            .collect(),
    );
    crate::utils::debug::log_for_debugging_with_level(
        &format!(
            "{label} errors for {}: {}",
            path.display(),
            crate::utils::slow_operations::json_stringify(&messages, 0)
        ),
        crate::utils::debug::DebugLogLevel::Error,
    );
}

/// Maps to: CC `services/mcp/config.ts:888-1026` `getMcpConfigsByScope(scope)`:
/// the user and local scopes read `getGlobalConfig()` and
/// `getCurrentProjectConfig()` themselves.
pub fn get_mcp_configs_by_scope(scope: ConfigScope) -> McpConfigsByScope {
    // CC `config.ts:894-906`: a setting source turned off (`--setting-sources`)
    // contributes no servers and no errors for its scope.
    let source = match scope {
        ConfigScope::Project => Some(SettingSource::Project),
        ConfigScope::User => Some(SettingSource::User),
        ConfigScope::Local => Some(SettingSource::Local),
        _ => None,
    };
    if source.is_some_and(|source| !crate::utils::settings::is_setting_source_enabled(source)) {
        return McpConfigsByScope::default();
    }
    match scope {
        // `:962-978`: an absent or falsy slot is empty before parsing;
        // otherwise the object is parsed as it is.
        ConfigScope::User => {
            let Some(mcp_servers) = crate::utils::config::load_global_config()
                .mcp_servers
                .filter(js_to_boolean)
            else {
                return McpConfigsByScope::default();
            };
            parse_mcp_config_value_readonly(
                &serde_json::json!({ "mcpServers": mcp_servers }),
                true,
                scope,
                None,
            )
        }
        // `:979-995`.
        ConfigScope::Local => {
            let Some(mcp_servers) = crate::utils::config::get_current_project_config()
                .mcp_servers
                .filter(js_to_boolean)
            else {
                return McpConfigsByScope::default();
            };
            parse_mcp_config_value_readonly(
                &serde_json::json!({ "mcpServers": mcp_servers }),
                true,
                scope,
                None,
            )
        }
        ConfigScope::Project => {
            let mut result = McpConfigsByScope::default();
            for dir in current_project_mcp_dirs() {
                let file_path = dir.join(".mcp.json");
                let parsed = parse_mcp_config_from_file_path_readonly(&file_path, true, scope);
                let non_missing_errors = parsed
                    .errors
                    .into_iter()
                    .filter(|error| !error.is_missing_file())
                    .collect::<Vec<_>>();
                if parsed.servers.is_empty() {
                    log_mcp_config_file_errors("MCP config", &file_path, &non_missing_errors);
                }
                result.errors.extend(non_missing_errors);
                result.servers.extend(parsed.servers);
            }
            result
        }
        ConfigScope::Enterprise => {
            let path = super::utils::get_enterprise_mcp_file_path_readonly();
            let parsed = parse_mcp_config_from_file_path_readonly(&path, true, scope);
            let errors = parsed
                .errors
                .into_iter()
                .filter(|error| !error.is_missing_file())
                .collect::<Vec<_>>();
            if parsed.servers.is_empty() {
                log_mcp_config_file_errors("Enterprise MCP config", &path, &errors);
            }
            McpConfigsByScope {
                servers: parsed.servers,
                errors,
            }
        }
        ConfigScope::Dynamic | ConfigScope::ClaudeAi | ConfigScope::Managed => {
            McpConfigsByScope::default()
        }
    }
}

/// Maps to: CC `services/mcp/config.ts:1146-1163#getClaudeCodeMcpConfigs`.
/// The source Promise.all remains parallel and uses each plugin's unresolved
/// getPluginMcpServers cache. Legacy synchronous callers bridge once outside.
async fn plugin_mcp_servers() -> anyhow::Result<McpConfigs> {
    let plugin_result = crate::utils::plugins::plugin_loader::load_all_plugins_cache_only().await?;
    // config.ts:1117-1143: report loader errors before activating servers.
    // Availability failures are debug-only; MCP loading failures are errors.
    for error in &plugin_result.errors.snapshot() {
        let encoded = serde_json::to_value(error).expect("plugin error serializes");
        let kind = encoded["type"]
            .as_str()
            .expect("plugin error discriminator");
        if matches!(
            kind,
            "mcp-config-invalid"
                | "mcpb-download-failed"
                | "mcpb-extract-failed"
                | "mcpb-invalid-manifest"
        ) {
            crate::utils::log::log_error(crate::utils::log::LogError::new(format!(
                "Plugin MCP loading error - {kind}: {}",
                crate::types::plugin::get_plugin_error_message(error)
            )));
        } else {
            crate::utils::debug::log_for_debugging(&format!(
                "Plugin not available for MCP: {} - error type: {kind}",
                error.source()
            ));
        }
    }
    let errors = std::sync::Mutex::new(Vec::new());
    let results = futures::future::join_all(plugin_result.enabled.iter().map(|plugin| {
        crate::utils::plugins::mcp_plugin_integration::get_plugin_mcp_servers(plugin, &errors)
    }))
    .await;
    let mut servers = indexmap::IndexMap::new();
    for result in results.into_iter().flatten() {
        servers.extend(result);
    }
    let errors = errors.into_inner().unwrap();
    for error in &errors {
        let encoded = serde_json::to_value(&error).expect("plugin error serializes");
        crate::utils::log::log_error(crate::utils::log::LogError::new(format!(
            "Plugin MCP server error - {}: {}",
            encoded["type"]
                .as_str()
                .expect("plugin error discriminator"),
            crate::types::plugin::get_plugin_error_message(&error)
        )));
    }
    Ok(McpConfigs { servers, errors })
}

/// Maps to: CC `services/mcp/config.ts#getClaudeCodeMcpConfigs` split of
/// `enabledPluginServers` and `disabledPluginServers` before
/// `dedupPluginMcpServers(...)`. Disabled/policy-blocked plugin servers still
/// appear in `/mcp`, but they must not win the first-plugin-wins race against
/// enabled duplicates.
fn dedup_plugin_mcp_servers_for_get_claude_code_configs_readonly(
    plugin_servers: &indexmap::IndexMap<String, ScopedMcpServerConfig>,
    enabled_manual_servers: &indexmap::IndexMap<String, ScopedMcpServerConfig>,
    project_config: &ProjectConfig,
) -> McpServerDedupResult {
    let mut enabled_plugin_servers = indexmap::IndexMap::new();
    let mut disabled_plugin_servers = indexmap::IndexMap::new();
    for (name, config) in plugin_servers {
        if is_mcp_server_disabled_in_project_config(name, project_config)
            || !is_mcp_server_allowed_by_policy_readonly(name, Some(config))
        {
            disabled_plugin_servers.insert(name.clone(), config.clone());
        } else {
            enabled_plugin_servers.insert(name.clone(), config.clone());
        }
    }

    let mut result =
        dedup_plugin_mcp_servers_readonly(&enabled_plugin_servers, enabled_manual_servers);
    result.servers.extend(disabled_plugin_servers);
    result
}

/// Maps to: CC `services/mcp/config.ts#doesEnterpriseMcpConfigExist`.
pub fn does_enterprise_mcp_config_exist_readonly() -> bool {
    super::utils::get_enterprise_mcp_file_path_readonly().is_file()
}

/// Maps to: CC `services/mcp/config.ts:1494-1504`
/// `areMcpConfigsAllowedWithEnterpriseMcpConfig`: dynamic configs are allowed
/// beside an enterprise MCP config only when every one is the VS Code
/// extension's SDK server.
pub fn are_mcp_configs_allowed_with_enterprise_mcp_config(
    configs: &indexmap::IndexMap<String, ScopedMcpServerConfig>,
) -> bool {
    // NOTE: While all SDK MCP servers should be safe from a security perspective, we are still discussing
    // what the best way to do this is. In the meantime, we are limiting this to claude-vscode for now to
    // unbreak the VSCode extension for certain enterprise customers who have enterprise MCP config enabled.
    configs.values().all(|config| {
        config.transport == crate::services::mcp::types::Transport::Sdk
            && config.name.as_deref() == Some("claude-vscode")
    })
}

/// Shared/eager JS Promise carrier at the source's fetch call sites. This
/// carries the already-existing claude.ai fetch, without another fetch/cache.
pub(super) type McpConfigPromise = futures::future::Shared<
    futures::future::BoxFuture<'static, indexmap::IndexMap<String, ScopedMcpServerConfig>>,
>;

pub(super) fn start_mcp_config_promise(
    future: impl std::future::Future<Output = indexmap::IndexMap<String, ScopedMcpServerConfig>>
    + Send
    + 'static,
) -> McpConfigPromise {
    use futures::FutureExt;
    let promise = future.boxed().shared();
    let worker = promise.clone();
    crate::utils::process_runtime::runtime_handle_for_detached_work()
        .expect("MCP discovery requires the published process runtime")
        .spawn(async move {
            let _ = worker.await;
        });
    promise
}

/// Existing synchronous caller bridge; the aggregation algorithm remains in
/// the source-owned asynchronous getClaudeCodeMcpConfigs below.
pub fn get_claude_code_mcp_configs_readonly(
    project_config: &ProjectConfig,
    dynamic_servers: &indexmap::IndexMap<String, ScopedMcpServerConfig>,
    extra_dedup_targets: &indexmap::IndexMap<String, ScopedMcpServerConfig>,
) -> McpConfigs {
    let (project, dynamic, extra) = (
        project_config.clone(),
        dynamic_servers.clone(),
        extra_dedup_targets.clone(),
    );
    match crate::utils::process_runtime::block_on_from_sync(async move {
        get_claude_code_mcp_configs(&project, &dynamic, futures::future::ready(extra)).await
    }) {
        Some(Ok(result)) => result,
        result => McpConfigs {
            servers: Default::default(),
            errors: vec![crate::types::plugin::PluginError::GenericError {
                source: "plugins".into(),
                plugin: None,
                error: match result {
                    Some(Err(error)) => error.to_string(),
                    _ => "Unable to initialize plugin loading runtime".into(),
                },
            }],
        },
    }
}

/// Maps to: CC `services/mcp/config.ts:1070#getClaudeCodeMcpConfigs`.
pub async fn get_claude_code_mcp_configs(
    project_config: &ProjectConfig,
    dynamic_servers: &indexmap::IndexMap<String, ScopedMcpServerConfig>,
    extra_dedup_targets: impl std::future::Future<
        Output = indexmap::IndexMap<String, ScopedMcpServerConfig>,
    >,
) -> anyhow::Result<McpConfigs> {
    let enterprise_servers = get_mcp_configs_by_scope(ConfigScope::Enterprise).servers;
    if does_enterprise_mcp_config_exist_readonly() {
        return Ok(McpConfigs {
            servers: enterprise_servers
                .into_iter()
                .filter(|(name, config)| {
                    is_mcp_server_allowed_by_policy_readonly(name, Some(config))
                })
                .collect(),
            errors: Vec::new(),
        });
    }

    let mcp_locked =
        crate::utils::settings::plugin_only_policy::is_restricted_to_plugin_only("mcp");
    let user_servers = if mcp_locked {
        indexmap::IndexMap::new()
    } else {
        get_mcp_configs_by_scope(ConfigScope::User).servers
    };
    let project_servers = if mcp_locked {
        indexmap::IndexMap::new()
    } else {
        get_mcp_configs_by_scope(ConfigScope::Project).servers
    };
    let local_servers = if mcp_locked {
        indexmap::IndexMap::new()
    } else {
        get_mcp_configs_by_scope(ConfigScope::Local).servers
    };

    let plugin_result = plugin_mcp_servers().await?;
    let mut mcp_errors = plugin_result.errors;
    let plugin_servers = plugin_result.servers;
    let approved_project_servers = project_servers
        .into_iter()
        .filter(|(name, _)| {
            super::utils::get_project_mcp_server_status(name)
                == super::utils::ProjectMcpServerStatus::Approved
        })
        .collect::<indexmap::IndexMap<_, _>>();

    let extra_dedup_targets = extra_dedup_targets.await;
    // config.ts:1180-1195: merge precedence applies before filtering. A
    // blocked overriding value must not expose the older value as a dedup target.
    let manual_servers: indexmap::IndexMap<_, _> = user_servers
        .iter()
        .chain(approved_project_servers.iter())
        .chain(local_servers.iter())
        .chain(dynamic_servers.iter())
        .chain(extra_dedup_targets.iter())
        .map(|(name, config)| (name.clone(), config.clone()))
        .collect();
    let enabled_manual_servers =
        crate::utils::process_env::ecmascript_object_entries(&manual_servers)
            .into_iter()
            .filter(|(name, config)| {
                !is_mcp_server_disabled_in_project_config(name, project_config)
                    && is_mcp_server_allowed_by_policy_readonly(name, Some(config))
            })
            .map(|(name, config)| (name.to_owned(), config.clone()))
            .collect();
    let deduped = dedup_plugin_mcp_servers_for_get_claude_code_configs_readonly(
        &plugin_servers,
        &enabled_manual_servers,
        project_config,
    );
    for suppression in deduped.suppressed {
        let parts: Vec<_> = suppression.name.split(':').collect();
        if parts.first() != Some(&"plugin") || parts.len() < 3 {
            continue;
        }
        mcp_errors.push(
            crate::types::plugin::PluginError::McpServerSuppressedDuplicate {
                source: suppression.name.clone(),
                plugin: parts[1].to_owned(),
                server_name: parts[2..].join(":"),
                duplicate_of: suppression.duplicate_of,
            },
        );
    }
    let mut servers = deduped.servers;
    // Maps to CC merge precedence: plugin < user < approved project < local.
    servers.extend(user_servers);
    servers.extend(approved_project_servers);
    servers.extend(local_servers);

    Ok(McpConfigs {
        // This source loop deliberately has no SDK exemption (unlike the
        // distinct filterMcpServersByPolicy helper used by other callers).
        servers: crate::utils::process_env::ecmascript_object_entries(&servers)
            .into_iter()
            .filter(|(name, config)| is_mcp_server_allowed_by_policy_readonly(name, Some(config)))
            .map(|(name, config)| (name.to_owned(), config.clone()))
            .collect(),
        errors: mcp_errors,
    })
}

/// Maps to: CC `services/mcp/config.ts#getAllMcpConfigs`.
pub async fn get_all_mcp_configs(project_config: &ProjectConfig) -> anyhow::Result<McpConfigs> {
    if does_enterprise_mcp_config_exist_readonly() {
        return get_claude_code_mcp_configs(
            project_config,
            &Default::default(),
            futures::future::ready(Default::default()),
        )
        .await;
    }
    // User-authorized L2 (2026-09-15): keep claudeai.rs ported but disconnected
    // from application discovery. Do not read OAuth/login state or fetch org MCPs.
    // Original wiring retained for future re-enablement:
    // let claudeai_promise =
    //     start_mcp_config_promise(super::claudeai::fetch_claude_ai_mcp_configs_if_eligible());
    let claudeai_promise = start_mcp_config_promise(futures::future::ready(Default::default()));
    let claude_code = get_claude_code_mcp_configs(
        project_config,
        &Default::default(),
        claudeai_promise.clone(),
    )
    .await?;
    let claude_ai_allowed = filter_mcp_servers_by_policy_readonly(claudeai_promise.await).allowed;
    let deduped_claude_ai = dedup_claude_ai_mcp_servers_readonly(
        &claude_ai_allowed,
        &claude_code.servers,
        project_config,
    )
    .servers;
    let mut servers = deduped_claude_ai;
    servers.extend(claude_code.servers);
    Ok(McpConfigs {
        servers,
        errors: claude_code.errors,
    })
}

/// Maps to: CC `services/mcp/config.ts#getMcpConfigByName`.
///
/// This lookup intentionally follows the official direct source precedence
/// rather than `getClaudeCodeMcpConfigs(...)` aggregation: enterprise wins by
/// name, strict plugin-only exposes enterprise only, then local overrides
/// project overrides user. It does not consult plugin/dynamic/claude.ai
/// sources, approval state, disabled state, policy filters, or signature dedup.
pub fn get_mcp_config_by_name_readonly(name: &str) -> Option<ScopedMcpServerConfig> {
    let enterprise_servers = get_mcp_configs_by_scope(ConfigScope::Enterprise).servers;

    if crate::utils::settings::plugin_only_policy::is_restricted_to_plugin_only("mcp") {
        return enterprise_servers.get(name).cloned();
    }

    let user_servers = get_mcp_configs_by_scope(ConfigScope::User).servers;
    let project_servers = get_mcp_configs_by_scope(ConfigScope::Project).servers;
    let local_servers = get_mcp_configs_by_scope(ConfigScope::Local).servers;

    enterprise_servers
        .get(name)
        .or_else(|| local_servers.get(name))
        .or_else(|| project_servers.get(name))
        .or_else(|| user_servers.get(name))
        .cloned()
}

/// Maps to: CC `services/mcp/config.ts:1512-1522` `isDefaultDisabledBuiltin`:
/// under `feature('CHICAGO_MCP')` (on in the production build) the Computer
/// Use server is a built-in that stays disabled until `enabledMcpServers`
/// lists it. An exact name match, not a normalized one.
fn is_default_disabled_builtin(name: &str) -> bool {
    crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::ChicagoMcp,
    ) && name == crate::utils::computer_use::common::COMPUTER_USE_MCP_SERVER_NAME
}

/// Maps to: CC `services/mcp/config.ts#isMcpServerDisabled`.
pub fn is_mcp_server_disabled_in_project_config(
    name: &str,
    project_config: &ProjectConfig,
) -> bool {
    if is_default_disabled_builtin(name) {
        return project_config
            .enabled_mcp_servers
            .as_ref()
            .is_none_or(|servers| !servers.iter().any(|server| server == name));
    }
    project_config
        .disabled_mcp_servers
        .as_ref()
        .is_some_and(|servers| servers.iter().any(|server| server == name))
}

/// Maps to: CC `services/mcp/config.ts#isMcpServerDisabled`.
pub fn is_mcp_server_disabled(name: &str) -> bool {
    is_mcp_server_disabled_in_project_config(
        name,
        &crate::utils::config::get_current_project_config(),
    )
}

/// Maps to: CC `services/mcp/config.ts#toggleMembership`.
fn toggle_membership(list: &[String], name: &str, should_contain: bool) -> Vec<String> {
    let contains = list.iter().any(|item| item == name);
    if contains == should_contain {
        return list.to_vec();
    }
    if should_contain {
        list.iter()
            .cloned()
            .chain(std::iter::once(name.to_string()))
            .collect()
    } else {
        list.iter().filter(|item| *item != name).cloned().collect()
    }
}

/// Maps to: CC `services/mcp/config.ts#setMcpServerEnabled`.
///
/// This persists the official project-level enabled/disabled lists through the
/// existing Cometix config writer. `save_current_project_config` still honors
/// the repository write gate (`COMETIX_WRITE_ENABLED`), so production-safe dry
/// runs keep the same no-write behavior as other config updates.
pub fn set_mcp_server_enabled(name: &str, enabled: bool) -> anyhow::Result<()> {
    // CC `config.ts:1554-1555`: read before the save.
    let is_builtin_state_change =
        is_default_disabled_builtin(name) && is_mcp_server_disabled(name) == enabled;

    crate::utils::config::save_current_project_config(|current| {
        if is_default_disabled_builtin(name) {
            let prev = current.enabled_mcp_servers.clone().unwrap_or_default();
            let next = toggle_membership(&prev, name, enabled);
            if next != prev {
                current.enabled_mcp_servers = Some(next);
            }
        } else {
            let prev = current.disabled_mcp_servers.clone().unwrap_or_default();
            let next = toggle_membership(&prev, name, !enabled);
            if next != prev {
                current.disabled_mcp_servers = Some(next);
            }
        }
    })?;

    // CC `config.ts:1571-1577`.
    if is_builtin_state_change {
        crate::services::analytics::log_event(
            "tengu_builtin_mcp_toggle",
            serde_json::json!({ "serverName": name, "enabled": enabled }),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::config::GlobalConfig;
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK};

    /// Installs `global`, with `project` as the current project's entry, as
    /// the global config `getGlobalConfig()` and `getCurrentProjectConfig()`
    /// read, until the guard drops.
    struct ConfigsInUse;

    impl ConfigsInUse {
        fn install(mut global: GlobalConfig, project: ProjectConfig) -> Self {
            global
                .projects
                .insert(crate::utils::config::get_project_path_for_config(), project);
            crate::utils::config::set_test_global_config(Some(global));
            Self
        }
    }

    impl Drop for ConfigsInUse {
        fn drop(&mut self) {
            crate::utils::config::set_test_global_config(None);
        }
    }

    /// CC `config.ts:915-920`: the `.mcp.json` walk starts at `getCwd()` and
    /// lists every directory above the root, nearest last.
    #[test]
    fn current_project_mcp_dirs_walks_up_from_get_cwd() {
        let cwd = std::path::PathBuf::from("/cometix-mcp-walk/a/b");
        let dirs = crate::utils::cwd::CWD_OVERRIDE.sync_scope(cwd, current_project_mcp_dirs);
        assert_eq!(
            dirs,
            vec![
                std::path::PathBuf::from("/cometix-mcp-walk"),
                std::path::PathBuf::from("/cometix-mcp-walk/a"),
                std::path::PathBuf::from("/cometix-mcp-walk/a/b"),
            ]
        );
    }

    /// Moves the project root to a scratch directory for one test.
    ///
    /// `.mcp.json` and `localSettings` resolve from `get_original_cwd()`
    /// (`utils/settings/mod.rs:54-56`), which is initialised lazily from the
    /// process cwd. Moving only the process cwd therefore worked when the test
    /// ran first and read THIS repository's project configuration once anything
    /// else had already touched `original_cwd`.
    struct ProjectRootGuard {
        previous_cwd: std::path::PathBuf,
        _project: PinnedProjectDir,
    }

    impl ProjectRootGuard {
        fn pin(project_dir: &std::path::Path) -> Self {
            let previous_cwd = std::env::current_dir().unwrap();
            std::env::set_current_dir(project_dir).unwrap();
            let guard = Self {
                previous_cwd,
                _project: PinnedProjectDir::at(project_dir),
            };
            crate::utils::settings::settings_cache::reset_settings_cache();
            guard
        }
    }

    impl Drop for ProjectRootGuard {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.previous_cwd);
            crate::utils::settings::settings_cache::reset_settings_cache();
        }
    }

    // `@cometix offset:` CC reads a file it cannot parse as no servers, and
    // the write replaces it.
    #[test]
    fn a_project_file_not_read_in_full_is_left_alone() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("cometix-mcp-keep-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", dir.join("config"));
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _project = ProjectRootGuard::pin(&dir);
        let file = dir.join(".mcp.json");
        let added = serde_json::json!({"command": "x"});

        for content in ["{ not json", r#"{"mcpServers":{"bad":{"type":"nope"}}}"#] {
            std::fs::write(&file, content).unwrap();
            assert!(add_mcp_config("added", &added, ConfigScope::Project).is_err());
            assert!(remove_mcp_config("bad", ConfigScope::Project).is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), content);
        }

        // Nothing to lose: the file is written.
        for content in ["", "{}", r#"{"mcpServers":{}}"#] {
            std::fs::write(&file, content).unwrap();
            add_mcp_config("added", &added, ConfigScope::Project).unwrap();
            assert!(std::fs::read_to_string(&file).unwrap().contains("added"));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    fn test_scoped_config(
        name: &str,
        transport: Transport,
        command: Option<&str>,
        args: &[&str],
        url: Option<&str>,
    ) -> (String, ScopedMcpServerConfig) {
        (
            name.to_string(),
            ScopedMcpServerConfig {
                name: None,
                scope: ConfigScope::User,
                transport,
                command: command.map(str::to_string),
                args: args.iter().map(|arg| arg.to_string()).collect(),
                env: None,
                url: url.map(str::to_string),
                headers: None,
                headers_helper: None,
                oauth: None,
                ide_running_in_windows: None,
                ide_name: None,
                auth_token: None,
                id: None,
                plugin_source: None,
            },
        )
    }

    #[test]
    fn async_local_discovery_waits_at_source_extra_targets_and_has_no_sdk_policy_exemption() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::process_runtime::initialize_test_process_runtime();
        // Production effects are polled on the published Tokio runtime. This
        // fixture must enter it before driving the async filesystem path.
        let runtime = crate::utils::process_runtime::runtime_handle_for_detached_work().unwrap();
        let _runtime_context = runtime.enter();
        let root =
            std::env::temp_dir().join(format!("mcp-discovery-config-{}", uuid::Uuid::new_v4()));
        let managed = root.join("managed");
        let config = root.join("config");
        std::fs::create_dir_all(&managed).unwrap();
        std::fs::create_dir_all(&config).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config);
        let _managed = EnvVarGuard::set("CLAUDE_CODE_MANAGED_SETTINGS_PATH", &managed);
        let _simple = EnvVarGuard::set("CLAUDE_CODE_SIMPLE", "1");
        let _project = ProjectRootGuard::pin(&root);
        std::fs::write(
            managed.join("managed-settings.json"),
            r#"{"deniedMcpServers":[{"serverName":"sdk"}]}"#,
        )
        .unwrap();
        crate::utils::settings::settings_cache::reset_settings_cache();
        crate::utils::plugins::plugin_loader::clear_plugin_cache(None);
        let global = GlobalConfig {
            mcp_servers: Some(
                serde_json::json!({"sdk":{"type":"sdk","name":"fixture"},"manual":{"command":"echo"}}),
            ),
            ..Default::default()
        };
        let project = ProjectConfig::default();
        let _configs = ConfigsInUse::install(global, project.clone());
        let dynamic = indexmap::IndexMap::new();
        assert!(
            get_mcp_configs_by_scope(ConfigScope::User)
                .servers
                .contains_key("sdk"),
            "fixture must reach policy rather than fail schema"
        );
        let (resolve, extra) = futures::channel::oneshot::channel();
        let (reached_sender, reached) = futures::channel::oneshot::channel();
        let load = get_claude_code_mcp_configs(&project, &dynamic, async move {
            reached_sender.send(()).unwrap();
            extra.await.unwrap()
        });
        let mut load = Box::pin(load);
        futures::executor::block_on(async {
            // Drive real plugin/scopes loading until the actual late extra-target
            // await is reached, then ensure discovery cannot finish prematurely.
            // A load that never reaches it leaves the test to the harness
            // timeout.
            eprintln!("MCP configs: waiting for the load to await the extra targets");
            let complete = crate::utils::race(
                async {
                    let result = load.as_mut().await;
                    Some(result)
                },
                async {
                    reached.await.expect("the extra-target future is polled");
                    None
                },
            )
            .await;
            assert!(
                complete.is_none(),
                "local discovery must await provided extra targets"
            );
            resolve.send(indexmap::IndexMap::new()).unwrap();
            let result = load.await.unwrap();
            assert!(result.servers.contains_key("manual"));
            assert!(
                !result.servers.contains_key("sdk"),
                "getClaudeCode's final loop has no SDK exception"
            );
            // Enterprise returns before ever awaiting extra/plugin discovery.
            std::fs::write(
                managed.join("managed-mcp.json"),
                r#"{"mcpServers":{"sdk":{"type":"sdk","name":"fixture"}}}"#,
            )
            .unwrap();
            let result =
                get_claude_code_mcp_configs(&project, &dynamic, futures::future::pending())
                    .await
                    .unwrap();
            assert!(
                result.servers.is_empty(),
                "enterprise policy loop also has no SDK exception"
            );
        });
        crate::utils::settings::settings_cache::reset_settings_cache();
        crate::utils::plugins::plugin_loader::clear_plugin_cache(None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn parse_mcp_config_canonical_gate_rejects_nulls_and_invalid_oauth_like_bun() {
        // Original McpJsonConfigSchema oracle rejects these inputs. The old
        // union smoke fixture accepted explicit nulls and pinned a hand-written
        // validator bug; its positive cases now omit optional properties.
        for bad in [
            serde_json::json!({"command":"node","args":null}),
            serde_json::json!({"command":"node","env":null}),
            serde_json::json!({"type":"http","url":"","oauth":{"callbackPort":-1}}),
            serde_json::json!({"type":"http","url":"","oauth":null}),
            serde_json::json!({"type":null,"command":"node"}),
        ] {
            let parsed = parse_mcp_config_value_readonly(
                &serde_json::json!({"mcpServers":{"good":{"command":"node"},"bad":bad}}),
                false,
                ConfigScope::User,
                None,
            );
            assert!(
                parsed.servers.is_empty(),
                "one schema failure rejects the entire config"
            );
            assert_eq!(parsed.errors.len(), 1);
            assert_eq!(parsed.errors[0].path, "mcpServers.bad");
            assert_eq!(
                parsed.errors[0].message,
                "Does not adhere to MCP server configuration schema"
            );
            assert_eq!(parsed.errors[0].mcp_error_metadata.server_name, None);
            assert_eq!(
                parsed.errors[0].mcp_error_metadata.severity,
                McpConfigErrorSeverity::Fatal
            );
        }
        let parsed = parse_mcp_config_value_readonly(
            &serde_json::json!({"mcpServers":{"":{"command":"node","extra":1},"http":{"type":"http","url":""}}}),
            false,
            ConfigScope::User,
            None,
        );
        assert!(
            parsed.errors.is_empty(),
            "record keys are not trimmed or restricted by the source"
        );
        assert!(parsed.servers[""].args.is_empty());
        assert_eq!(parsed.servers["http"].url.as_deref(), Some(""));
        let root = parse_mcp_config_value_readonly(
            &serde_json::Value::Null,
            false,
            ConfigScope::User,
            None,
        );
        assert_eq!(root.errors[0].path, "");
    }

    #[test]
    fn parse_mcp_config_accepts_official_union_variants_and_omitted_optionals() {
        let parsed = parse_mcp_config_value_readonly(
            &serde_json::json!({
                "mcpServers": {
                    "stdio": { "command": "node" },
                    "sseIde": {
                        "type": "sse-ide",
                        "url": "http://127.0.0.1:1234/sse",
                        "ideName": "VS Code",
                        "ideRunningInWindows": true
                    },
                    "wsIde": {
                        "type": "ws-ide",
                        "url": "ws://127.0.0.1:1234/ws",
                        "ideName": "JetBrains",
                        "authToken": "secret"
                    },
                    "sdk": { "type": "sdk", "name": "sdk-server" },
                    "claude": {
                        "type": "claudeai-proxy",
                        "url": "https://mcp.example.com/proxy",
                        "id": "connector-id"
                    },
                    "remote": {
                        "type": "http",
                        "url": "https://example.com/mcp"
                    }
                }
            }),
            false,
            ConfigScope::User,
            None,
        );

        assert!(parsed.errors.is_empty(), "errors={:?}", parsed.errors);
        assert_eq!(parsed.servers["stdio"].transport, Transport::Stdio);
        assert_eq!(parsed.servers["sseIde"].transport, Transport::SseIde);
        assert_eq!(
            parsed.servers["sseIde"].ide_name.as_deref(),
            Some("VS Code")
        );
        assert_eq!(parsed.servers["wsIde"].transport, Transport::WsIde);
        assert_eq!(
            parsed.servers["wsIde"].auth_token.as_deref(),
            Some("secret")
        );
        assert_eq!(parsed.servers["sdk"].transport, Transport::Sdk);
        assert_eq!(parsed.servers["sdk"].name.as_deref(), Some("sdk-server"));
        assert!(parsed.servers["sdk"].id.is_none());
        assert_eq!(parsed.servers["sseIde"].ide_running_in_windows, Some(true));
        assert_eq!(parsed.servers["wsIde"].ide_running_in_windows, None);
        assert_eq!(parsed.servers["claude"].transport, Transport::ClaudeAiProxy);
        assert_eq!(parsed.servers["claude"].id.as_deref(), Some("connector-id"));
        assert_eq!(parsed.servers["remote"].transport, Transport::Http);
        assert!(parsed.servers["remote"].headers.is_none());
        assert!(parsed.servers["remote"].headers_helper.is_none());
        assert!(parsed.servers["remote"].oauth.is_none());
    }

    #[test]
    fn mcp_server_signature_unwraps_ccr_proxy_urls_and_dedups_plugins() {
        let manual = indexmap::IndexMap::from([test_scoped_config(
            "docs",
            Transport::Http,
            None,
            &[],
            Some("https://vendor.example/mcp"),
        )]);
        let plugin = indexmap::IndexMap::from([
            test_scoped_config(
                "plugin:toolbox:a",
                Transport::Http,
                None,
                &[],
                Some(
                    "https://ccr.example/v2/session_ingress/shttp/mcp/x?mcp_url=https%3A%2F%2Fvendor.example%2Fmcp",
                ),
            ),
            test_scoped_config(
                "plugin:toolbox:b",
                Transport::Stdio,
                Some("node"),
                &["server.js"],
                None,
            ),
            test_scoped_config(
                "plugin:toolbox:c",
                Transport::Stdio,
                Some("node"),
                &["server.js"],
                None,
            ),
            test_scoped_config("plugin:toolbox:sdk", Transport::Sdk, None, &[], None),
        ]);

        assert_eq!(
            unwrap_ccr_proxy_url(
                "https://ccr.example/v2/ccr-sessions/abc?mcp_url=https%3A%2F%2Fvendor.example%2Fmcp"
            ),
            "https://vendor.example/mcp"
        );
        assert_eq!(
            unwrap_ccr_proxy_url(
                "not a url /v2/ccr-sessions/abc?mcp_url=https%3A%2F%2Fvendor.example%2Fmcp"
            ),
            "not a url /v2/ccr-sessions/abc?mcp_url=https%3A%2F%2Fvendor.example%2Fmcp"
        );
        // `searchParams.get('mcp_url') || url`, as Node 24 and Bun read it.
        let base = "https://api.anthropic.com/v2/ccr-sessions/x";
        for (query, expected) in [
            ("?a=1#mcp_url=https://evil", None),
            ("?mcp_url=", None),
            (
                "?mcp%5Furl=https%3A%2F%2Fv.example",
                Some("https://v.example"),
            ),
            ("?mcp_url=a+b%zz", Some("a b%zz")),
            ("?mcp_url=one&mcp_url=two", Some("one")),
            ("?MCP_URL=x", None),
            // Bytes that are not UTF-8 decode lossily, as `URLSearchParams`.
            ("?mcp_url=%FF", Some("\u{FFFD}")),
            ("?mcp_url=%C3%28", Some("\u{FFFD}(")),
            ("?mcp_url=%E2%82", Some("\u{FFFD}")),
            ("?mcp_url=%ED%A0%80", Some("\u{FFFD}\u{FFFD}\u{FFFD}")),
            ("?mcp_url=%2B+x", Some("+ x")),
        ] {
            let url = format!("{base}{query}");
            assert_eq!(
                unwrap_ccr_proxy_url(&url),
                expected.map_or_else(|| url.clone(), str::to_string),
                "{url}"
            );
        }
        assert_eq!(
            get_mcp_server_signature(&manual["docs"]).as_deref(),
            Some("url:https://vendor.example/mcp")
        );

        let result = dedup_plugin_mcp_servers_readonly(&plugin, &manual);
        assert!(!result.servers.contains_key("plugin:toolbox:a"));
        assert!(result.servers.contains_key("plugin:toolbox:b"));
        assert!(!result.servers.contains_key("plugin:toolbox:c"));
        assert!(result.servers.contains_key("plugin:toolbox:sdk"));
        assert_eq!(
            result.suppressed,
            vec![
                McpServerDedupSuppression {
                    name: "plugin:toolbox:a".to_string(),
                    duplicate_of: "docs".to_string(),
                },
                McpServerDedupSuppression {
                    name: "plugin:toolbox:c".to_string(),
                    duplicate_of: "plugin:toolbox:b".to_string(),
                }
            ]
        );
    }

    #[test]
    fn mcp_policy_filter_matches_official_allow_deny_and_sdk_exemption() {
        let configs = indexmap::IndexMap::from([
            test_scoped_config("stdioOk", Transport::Stdio, Some("node"), &["ok.js"], None),
            test_scoped_config(
                "stdioDenied",
                Transport::Stdio,
                Some("node"),
                &["denied.js"],
                None,
            ),
            test_scoped_config(
                "remoteOk",
                Transport::Http,
                None,
                &[],
                Some("https://api.example.com/mcp"),
            ),
            test_scoped_config(
                "remoteDenied",
                Transport::Http,
                None,
                &[],
                Some("https://blocked.example.com/mcp"),
            ),
            test_scoped_config("sdkDeniedByNameButExempt", Transport::Sdk, None, &[], None),
        ]);
        let allow_settings = SettingsJson {
            allowed_mcp_servers: Some(vec![
                crate::utils::settings::types::AllowedMcpServerEntry {
                    server_name: None,
                    server_command: Some(vec!["node".to_string(), "ok.js".to_string()]),
                    server_url: None,
                },
                crate::utils::settings::types::AllowedMcpServerEntry {
                    server_name: None,
                    server_command: None,
                    server_url: Some("https://*.example.com/*".to_string()),
                },
            ]),
            ..SettingsJson::default()
        };
        let deny_settings = SettingsJson {
            denied_mcp_servers: Some(vec![
                crate::utils::settings::types::DeniedMcpServerEntry {
                    server_name: None,
                    server_command: Some(vec!["node".to_string(), "denied.js".to_string()]),
                    server_url: None,
                },
                crate::utils::settings::types::DeniedMcpServerEntry {
                    server_name: None,
                    server_command: None,
                    server_url: Some("https://blocked.example.com/*".to_string()),
                },
                crate::utils::settings::types::DeniedMcpServerEntry {
                    server_name: Some("sdkDeniedByNameButExempt".to_string()),
                    server_command: None,
                    server_url: None,
                },
            ]),
            ..SettingsJson::default()
        };

        assert!(url_matches_pattern(
            "https://api.example.com/mcp",
            "https://*.example.com/*"
        ));
        let result =
            filter_mcp_servers_by_policy_with_settings(configs, &allow_settings, &deny_settings);
        // Actual Bun filterMcpServersByPolicy keeps Object.entries order for
        // both outputs; the old alphabetical expectation came from BTreeMap.
        let oracle: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/oracles/mcp-risk-fixes-0915/policy-order-oracle.json"
        ))
        .unwrap();
        assert_eq!(
            serde_json::json!(
                result
                    .allowed
                    .keys()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
            ),
            oracle["allowed"]
        );
        assert_eq!(serde_json::json!(result.blocked), oracle["blocked"]);
    }

    #[test]
    fn managed_mcp_allowlist_flag_reads_policy_settings_only() {
        assert!(!should_allow_managed_mcp_servers_only_from_policy(None));
        assert!(should_allow_managed_mcp_servers_only_from_policy(Some(
            &SettingsJson {
                allow_managed_mcp_servers_only: Some(true),
                ..SettingsJson::default()
            }
        )));
    }

    #[test]
    fn mcp_snapshot_deserialization_preserves_nulls_sdk_and_source_truthiness() {
        for scope in [ConfigScope::User, ConfigScope::Local] {
            let raw = serde_json::json!({
                "stdio":{"command":"g"},
                "http":{"type":"http","url":"https://manual.example/mcp"},
                "sdk":{"type":"sdk","name":"sdk-host"}
            });
            let global: GlobalConfig =
                serde_json::from_value(serde_json::json!({"mcpServers":raw})).unwrap();
            let project: ProjectConfig =
                serde_json::from_value(serde_json::json!({"mcpServers":raw})).unwrap();
            let configs = ConfigsInUse::install(global, project);
            let result = get_mcp_configs_by_scope(scope);
            drop(configs);
            assert!(result.errors.is_empty(), "{:?}", result.errors);
            assert_eq!(result.servers.len(), 3);
            assert_eq!(result.servers["stdio"].command.as_deref(), Some("g"));
            assert_eq!(
                result.servers["http"].url.as_deref(),
                Some("https://manual.example/mcp")
            );
            assert_eq!(result.servers["http"].scope, scope);
            assert_eq!(result.servers["sdk"].name.as_deref(), Some("sdk-host"));

            for bad in [
                serde_json::json!({"command":"g","type":null}),
                serde_json::json!({"command":"g","args":null}),
                serde_json::json!({"command":"g","env":null}),
                serde_json::json!({"type":"http","url":"u","oauth":null}),
                serde_json::json!({"type":"http","url":"u","oauth":{"clientId":null}}),
                serde_json::json!({"type":"http","url":"u","oauth":{"callbackPort":-1}}),
            ] {
                let raw = serde_json::json!({"mcpServers":{"bad":bad,"good":{"command":"g"}}});
                let global: GlobalConfig = serde_json::from_str(&raw.to_string()).unwrap();
                let project: ProjectConfig = serde_json::from_str(&raw.to_string()).unwrap();
                assert_eq!(global.mcp_servers.as_ref().unwrap()["bad"], bad);
                assert_eq!(project.mcp_servers.as_ref().unwrap()["bad"], bad);
                let configs = ConfigsInUse::install(global, project);
                let result = get_mcp_configs_by_scope(scope);
                drop(configs);
                assert!(
                    result.servers.is_empty(),
                    "canonical gate remains whole-config"
                );
                assert_eq!(result.errors.len(), 1);
                assert_eq!(result.errors[0].path, "mcpServers.bad");
                assert_eq!(
                    result.errors[0].message,
                    "Does not adhere to MCP server configuration schema"
                );
                assert_eq!(result.errors[0].mcp_error_metadata.scope, scope);
                assert_eq!(
                    result.errors[0].mcp_error_metadata.severity,
                    McpConfigErrorSeverity::Fatal
                );
            }
            for raw in [
                Value::Null,
                serde_json::json!(false),
                serde_json::json!(0),
                serde_json::json!(""),
                serde_json::json!([]),
                serde_json::json!("x"),
            ] {
                let global: GlobalConfig =
                    serde_json::from_value(serde_json::json!({"mcpServers":raw})).unwrap();
                let project: ProjectConfig =
                    serde_json::from_value(serde_json::json!({"mcpServers":raw})).unwrap();
                assert_eq!(global.mcp_servers, Some(raw.clone()));
                assert_eq!(project.mcp_servers, Some(raw.clone()));
                let configs = ConfigsInUse::install(global, project);
                let result = get_mcp_configs_by_scope(scope);
                drop(configs);
                assert!(result.servers.is_empty());
                assert_eq!(result.errors.is_empty(), !js_to_boolean(&raw));
            }
            // An absent slot.
            let configs = ConfigsInUse::install(GlobalConfig::default(), ProjectConfig::default());
            let result = get_mcp_configs_by_scope(scope);
            drop(configs);
            assert!(result.servers.is_empty() && result.errors.is_empty());
        }
    }

    #[test]
    fn get_mcp_configs_by_scope_projects_user_local_and_mcpjson_sources() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let temp_dir =
            std::env::temp_dir().join(format!("cometix-mcp-scope-{}", uuid::Uuid::new_v4()));
        let project_dir = temp_dir.join("project").join("child");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(
            temp_dir.join("project").join(".mcp.json"),
            serde_json::json!({
                "mcpServers": {
                    "project": { "type": "http", "url": "https://project.example/mcp" }
                }
            })
            .to_string(),
        )
        .unwrap();
        let _project_root = ProjectRootGuard::pin(&project_dir);

        let global = GlobalConfig {
            mcp_servers: Some(serde_json::json!({"global":{"command":"g"}})),
            ..GlobalConfig::default()
        };
        let project = ProjectConfig {
            mcp_servers: Some(
                serde_json::json!({"local":{"type":"http","url":"https://local.example/mcp"}}),
            ),
            ..ProjectConfig::default()
        };
        let _configs = ConfigsInUse::install(global, project);

        let user = get_mcp_configs_by_scope(ConfigScope::User);
        assert_eq!(user.servers["global"].scope, ConfigScope::User);
        assert_eq!(user.servers["global"].command.as_deref(), Some("g"));

        let project_scope = get_mcp_configs_by_scope(ConfigScope::Project);
        assert_eq!(project_scope.servers["project"].scope, ConfigScope::Project);
        assert_eq!(
            project_scope.servers["project"].url.as_deref(),
            Some("https://project.example/mcp")
        );

        let local = get_mcp_configs_by_scope(ConfigScope::Local);
        assert_eq!(local.servers["local"].scope, ConfigScope::Local);
        assert_eq!(
            local.servers["local"].url.as_deref(),
            Some("https://local.example/mcp")
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn all_configured_mcp_servers_filters_project_mcpjson_by_official_approval_status() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let temp_dir = std::env::temp_dir().join(format!(
            "cometix-mcp-project-approval-{}",
            uuid::Uuid::new_v4()
        ));
        let config_dir = temp_dir.join("config");
        let project_dir = temp_dir.join("project");
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::create_dir_all(project_dir.join(".claude")).unwrap();
        std::fs::write(
            project_dir.join(".mcp.json"),
            serde_json::json!({
                "mcpServers": {
                    "docs": { "type": "http", "url": "https://project.example/mcp" }
                }
            })
            .to_string(),
        )
        .unwrap();

        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_dir);
        let _non_interactive = EnvVarGuard::unset("COMETIX_NON_INTERACTIVE_SESSION");
        let previous_interactive = crate::bootstrap::state::get_is_interactive();
        crate::bootstrap::state::set_is_interactive(true);
        let _project_root = ProjectRootGuard::pin(&project_dir);

        let project = ProjectConfig::default();
        let none = indexmap::IndexMap::new();
        let unapproved = get_claude_code_mcp_configs_readonly(&project, &none, &none);
        assert!(!unapproved.servers.contains_key("docs"));

        std::fs::write(
            project_dir.join(".claude/settings.local.json"),
            serde_json::json!({ "enabledMcpjsonServers": ["docs"] }).to_string(),
        )
        .unwrap();
        // Writing the file directly bypasses `update_settings_for_source`,
        // which is what normally invalidates the merged-settings cache
        // (settings.ts:505-506). The read above already populated it.
        crate::utils::settings::settings_cache::reset_settings_cache();
        let approved = get_claude_code_mcp_configs_readonly(&project, &none, &none);
        assert_eq!(approved.servers["docs"].scope, ConfigScope::Project);

        crate::bootstrap::state::set_is_interactive(previous_interactive);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn set_mcp_server_enabled_persists_disabled_membership_like_official_toggle() {
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let temp_dir =
            std::env::temp_dir().join(format!("cometix-mcp-set-enabled-{}", uuid::Uuid::new_v4()));
        let project_dir = temp_dir.join("project");
        std::fs::create_dir_all(&project_dir).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &temp_dir);
        let _session_write = EnvVarGuard::set("SESSION_WRITE_ENABLED", "1");
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        let _project_root = ProjectRootGuard::pin(&project_dir);

        set_mcp_server_enabled("docs", false).unwrap();
        assert!(is_mcp_server_disabled("docs"));
        set_mcp_server_enabled("docs", true).unwrap();
        assert!(!is_mcp_server_disabled("docs"));

        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(temp_dir.join(".claude.json")).unwrap())
                .unwrap();
        let project_key = crate::utils::config::get_project_path_for_config();
        let disabled = value
            .get("projects")
            .and_then(|projects| projects.get(&project_key))
            .and_then(|project| project.get("disabledMcpServers"))
            .and_then(|servers| servers.as_array())
            .cloned()
            .unwrap_or_default();
        assert!(
            disabled.iter().all(|value| value.as_str() != Some("docs")),
            "docs should be removed after enabling: {disabled:?}"
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
    #[test]
    fn mcp_dedup_first_seen_order_matches_official_bun() {
        // services/mcp/config.ts:224-268: Object.entries + first signature wins.
        // Source oracle also checks numeric own keys and the retained env value.
        let cases: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/oracles/mcp-risk-fixes-0915/order-oracle.json"
        ))
        .unwrap();
        for case in cases.as_array().unwrap() {
            let entries = |values: &Value| -> indexmap::IndexMap<String, ScopedMcpServerConfig> {
                values
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| {
                        let name = v.as_str().unwrap();
                        let (key, mut config) =
                            test_scoped_config(name, Transport::Stdio, Some("echo"), &[], None);
                        config
                            .env
                            .get_or_insert_default()
                            .insert("CHOSEN".into(), name.into());
                        (key, config)
                    })
                    .collect()
            };
            let result = dedup_plugin_mcp_servers_readonly(
                &entries(&case["plugin"]),
                &entries(&case["manual"]),
            );
            assert_eq!(
                serde_json::json!(result.servers.keys().collect::<Vec<_>>()),
                case["keys"],
                "{case}"
            );
            assert_eq!(
                serde_json::json!(
                    result
                        .servers
                        .values()
                        .map(|v| &v.env.as_ref().unwrap()["CHOSEN"])
                        .collect::<Vec<_>>()
                ),
                case["chosen"],
                "{case}"
            );
            assert_eq!(
                serde_json::json!(
                    result
                        .suppressed
                        .iter()
                        .map(|v| serde_json::json!({"name":v.name,"duplicateOf":v.duplicate_of}))
                        .collect::<Vec<_>>()
                ),
                case["suppressed"],
                "{case}"
            );
        }
    }

    #[test]
    fn mcp_scope_parse_preserves_source_own_key_order_for_dedup() {
        // config.ts parseMcpConfig + dedupPluginMcpServers: parsing must not
        // alphabetize names before the source's first-seen dedup loop.
        let input: Value = serde_json::from_str(r#"{"mcpServers":{"z":{"command":"echo","env":{"CHOSEN":"z"}},"a":{"command":"echo","env":{"CHOSEN":"a"}}}}"#).unwrap();
        let parsed = parse_mcp_config_value_readonly(&input, false, ConfigScope::User, None);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        assert_eq!(
            parsed
                .servers
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["z", "a"]
        );
        let result = dedup_plugin_mcp_servers_readonly(&parsed.servers, &indexmap::IndexMap::new());
        assert_eq!(
            result
                .servers
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["z"]
        );
        assert_eq!(result.servers["z"].env.as_ref().unwrap()["CHOSEN"], "z");
    }

    #[test]
    fn dynamic_mcp_override_retains_official_property_position() {
        // main.tsx --mcp-config accumulation uses object spread: overriding
        // an existing key replaces the value without moving its position.
        let result = parse_dynamic_mcp_configs_readonly(&[
            r#"{"mcpServers":{"z":{"command":"echo"},"a":{"command":"echo"}}}"#.into(),
            r#"{"mcpServers":{"z":{"command":"printf"},"b":{"command":"echo"}}}"#.into(),
        ]);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert_eq!(
            result
                .servers
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["z", "a", "b"]
        );
        assert_eq!(result.servers["z"].command.as_deref(), Some("printf"));
    }
    #[test]
    fn merged_mcp_policy_filter_uses_official_numeric_own_key_order() {
        // config.ts#filterMcpServersByPolicy uses Object.entries after scopes
        // have merged, so an integer key appended by a later scope moves first.
        let mut configs = indexmap::IndexMap::from([
            test_scoped_config("9", Transport::Stdio, Some("nine"), &[], None),
            test_scoped_config("z", Transport::Stdio, Some("zed"), &[], None),
        ]);
        configs.extend([test_scoped_config(
            "2",
            Transport::Stdio,
            Some("two"),
            &[],
            None,
        )]);
        let result = filter_mcp_servers_by_policy_with_settings(
            configs,
            &SettingsJson::default(),
            &SettingsJson::default(),
        );
        assert!(result.blocked.is_empty());
        assert_eq!(
            result
                .allowed
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["2", "9", "z"]
        );
    }
}
