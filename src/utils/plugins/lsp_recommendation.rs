//! Maps to: CC `utils/plugins/lspRecommendation.ts`: LSP plugins from the
//! installed marketplaces, recommended for a file's extension once their
//! language server is on `PATH`.
//!
//! Only servers declared inline in a marketplace entry are seen; a plugin
//! that keeps them in a `.lsp.json` shows them only once installed.

use crate::utils::debug::log_for_debugging;
use serde_json::Value;
use std::path::Path;

/// Maps to: CC `lspRecommendation.ts:30-38` `LspPluginRecommendation`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspPluginRecommendation {
    pub plugin_id: String,
    pub plugin_name: String,
    pub marketplace_name: String,
    pub description: Option<String>,
    pub is_official: bool,
    pub extensions: Vec<String>,
    pub command: String,
}

/// Maps to: CC `lspRecommendation.ts:41` `MAX_IGNORED_COUNT`: recommendations
/// stop after five ignored.
const MAX_IGNORED_COUNT: u32 = 5;

/// Maps to: CC `lspRecommendation.ts:46-48` `isOfficialMarketplace(name)`.
fn is_official_marketplace(name: &str) -> bool {
    super::schemas::ALLOWED_OFFICIAL_MARKETPLACE_NAMES.contains(&name.to_lowercase().as_str())
}

/// Maps to: CC `LspInfo`. The extensions keep `Set` insertion order.
#[derive(Debug, PartialEq, Eq)]
struct LspInfo {
    extensions: Vec<String>,
    command: String,
}

/// Maps to: CC `lspRecommendation.ts:67-100` `extractLspInfoFromManifest(lspServers)`: a path string
/// cannot be read from the marketplace; an array is searched for its first
/// inline record that yields one.
fn extract_lsp_info_from_manifest(lsp_servers: &Value) -> Option<LspInfo> {
    match lsp_servers {
        // `if (!lspServers) return null`.
        Value::Null | Value::Bool(false) => None,
        Value::String(path) if path.is_empty() => None,
        Value::String(_) => {
            log_for_debugging(
                "[lspRecommendation] Skipping string path lspServers (not readable from marketplace)",
            );
            None
        }
        Value::Array(items) => items
            .iter()
            .filter(|item| !item.is_string())
            .find_map(extract_from_server_config_record),
        other => extract_from_server_config_record(other),
    }
}

/// Maps to: CC `lspRecommendation.ts:112-142`
/// `extractFromServerConfigRecord(serverConfigs)`: the first server's
/// non-empty command and every server's extensions, lowercased, walked in
/// `Object.entries`/`Object.keys` order (integer-like keys first).
fn extract_from_server_config_record(server_configs: &Value) -> Option<LspInfo> {
    let configs = server_configs.as_object()?;
    let mut extensions = Vec::<String>::new();
    let mut command = None::<String>;
    for (_server_name, config) in crate::utils::process_env::ecmascript_object_entries(configs) {
        let Some(config) = config.as_object() else {
            continue;
        };
        // `!command && typeof config.command === 'string'`: an empty command
        // does not stick.
        if command.as_deref().is_none_or(str::is_empty)
            && let Some(server_command) = config.get("command").and_then(Value::as_str)
        {
            command = Some(server_command.to_string());
        }
        if let Some(mapping) = config.get("extensionToLanguage").and_then(Value::as_object) {
            for (extension, _) in crate::utils::process_env::ecmascript_object_entries(mapping) {
                let extension = extension.to_lowercase();
                if !extensions.contains(&extension) {
                    extensions.push(extension);
                }
            }
        }
    }
    let command = command.filter(|command| !command.is_empty())?;
    if extensions.is_empty() {
        return None;
    }
    Some(LspInfo {
        extensions,
        command,
    })
}

/// Maps to: CC `LspPluginInfo`.
struct LspPluginInfo {
    plugin_id: String,
    entry: Value,
    marketplace_name: String,
    info: LspInfo,
    is_official: bool,
}

/// Maps to: CC `lspRecommendation.ts:160-206`
/// `getLspPluginsFromMarketplaces()`: the marketplaces in `Object.keys`
/// order, the result in `Map` insertion order.
async fn get_lsp_plugins_from_marketplaces() -> Vec<LspPluginInfo> {
    let mut result = Vec::<LspPluginInfo>::new();
    let config = match super::marketplace_manager::load_known_marketplaces_config().await {
        Ok(config) => config,
        Err(error) => {
            log_for_debugging(&format!(
                "[lspRecommendation] Failed to load marketplaces config: {error}"
            ));
            return result;
        }
    };
    for (marketplace_name, _) in crate::utils::process_env::ecmascript_object_entries(&config) {
        let marketplace = match super::marketplace_manager::get_marketplace(marketplace_name).await
        {
            Ok(marketplace) => marketplace,
            Err(error) => {
                log_for_debugging(&format!(
                    "[lspRecommendation] Failed to load marketplace {marketplace_name}: {error}"
                ));
                continue;
            }
        };
        let is_official = is_official_marketplace(marketplace_name);
        for entry in marketplace["plugins"].as_array().into_iter().flatten() {
            let Some(lsp_servers) = entry.get("lspServers").filter(|value| !value.is_null()) else {
                continue;
            };
            let Some(info) = extract_lsp_info_from_manifest(lsp_servers) else {
                continue;
            };
            let plugin_id = format!(
                "{}@{marketplace_name}",
                entry["name"].as_str().unwrap_or_default()
            );
            let plugin = LspPluginInfo {
                plugin_id: plugin_id.clone(),
                entry: entry.clone(),
                marketplace_name: marketplace_name.to_string(),
                info,
                is_official,
            };
            // `Map.set`: a later entry of the same id takes the first's place.
            match result.iter_mut().find(|known| known.plugin_id == plugin_id) {
                Some(known) => *known = plugin,
                None => result.push(plugin),
            }
        }
    }
    result
}

/// Maps to: CC `lspRecommendation.ts:222-309` `getMatchingLspPlugins(filePath)`: the plugins for the file's
/// extension whose server is installed, that are neither installed nor on the
/// never list; official marketplaces first.
pub async fn get_matching_lsp_plugins(file_path: &str) -> Vec<LspPluginRecommendation> {
    if is_lsp_recommendations_disabled() {
        log_for_debugging("[lspRecommendation] Recommendations are disabled");
        return Vec::new();
    }
    let extension = crate::utils::fs_operations::native::extname(Path::new(file_path))
        .to_string_lossy()
        .to_lowercase();
    if extension.is_empty() {
        log_for_debugging("[lspRecommendation] No file extension found");
        return Vec::new();
    }
    log_for_debugging(&format!(
        "[lspRecommendation] Looking for LSP plugins for {extension}"
    ));

    let all_lsp_plugins = get_lsp_plugins_from_marketplaces().await;
    let never_plugins = crate::utils::config::load_global_config()
        .lsp_recommendation_never_plugins
        .unwrap_or_default();

    let mut matching = Vec::new();
    for plugin in all_lsp_plugins {
        if !plugin.info.extensions.contains(&extension) {
            continue;
        }
        if never_plugins.contains(&plugin.plugin_id) {
            log_for_debugging(&format!(
                "[lspRecommendation] Skipping {} (in never suggest list)",
                plugin.plugin_id
            ));
            continue;
        }
        if super::installed_plugins_manager::is_plugin_installed(&plugin.plugin_id) {
            log_for_debugging(&format!(
                "[lspRecommendation] Skipping {} (already installed)",
                plugin.plugin_id
            ));
            continue;
        }
        matching.push(plugin);
    }

    let mut with_binary = Vec::new();
    for plugin in matching {
        if crate::utils::binary_check::is_binary_installed(&plugin.info.command).await {
            log_for_debugging(&format!(
                "[lspRecommendation] Binary '{}' found for {}",
                plugin.info.command, plugin.plugin_id
            ));
            with_binary.push(plugin);
        } else {
            log_for_debugging(&format!(
                "[lspRecommendation] Skipping {} (binary '{}' not found)",
                plugin.plugin_id, plugin.info.command
            ));
        }
    }
    // A stable sort, official first.
    with_binary.sort_by_key(|plugin| !plugin.is_official);

    with_binary
        .into_iter()
        .map(|plugin| LspPluginRecommendation {
            plugin_name: plugin.entry["name"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            description: plugin.entry["description"].as_str().map(str::to_string),
            plugin_id: plugin.plugin_id,
            marketplace_name: plugin.marketplace_name,
            is_official: plugin.is_official,
            extensions: plugin.info.extensions,
            command: plugin.info.command,
        })
        .collect()
}

/// Maps to: CC `lspRecommendation.ts:316-328` `addToNeverSuggest(pluginId)`.
pub fn add_to_never_suggest(plugin_id: &str) {
    let _ = crate::utils::config::save_global_config(|config| {
        let current = config
            .lsp_recommendation_never_plugins
            .get_or_insert_with(Vec::new);
        if !current.iter().any(|id| id == plugin_id) {
            current.push(plugin_id.to_string());
        }
    });
    log_for_debugging(&format!(
        "[lspRecommendation] Added {plugin_id} to never suggest"
    ));
}

/// Maps to: CC `lspRecommendation.ts:334-343` `incrementIgnoredCount()`.
pub fn increment_ignored_count() {
    let _ = crate::utils::config::save_global_config(|config| {
        config.lsp_recommendation_ignored_count =
            Some(config.lsp_recommendation_ignored_count.unwrap_or(0) + 1);
    });
    log_for_debugging("[lspRecommendation] Incremented ignored count");
}

/// Maps to: CC `lspRecommendation.ts:351-357` `isLspRecommendationsDisabled()`:
/// turned off, or ignored five times. `resetIgnoredCount` (`:362-374`) has no
/// caller in CC and is not ported.
pub fn is_lsp_recommendations_disabled() -> bool {
    let config = crate::utils::config::load_global_config();
    config.lsp_recommendation_disabled == Some(true)
        || config.lsp_recommendation_ignored_count.unwrap_or(0) >= MAX_IGNORED_COUNT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_servers_give_the_first_command_and_every_extension() {
        let record = serde_json::json!({
            "ts": {"command": "typescript-language-server", "extensionToLanguage": {".TS": "typescript", ".tsx": "tsx"}},
            "js": {"command": "other", "extensionToLanguage": {".js": "javascript", ".ts": "typescript"}},
        });
        assert_eq!(
            extract_lsp_info_from_manifest(&record),
            Some(LspInfo {
                extensions: vec![".ts".into(), ".tsx".into(), ".js".into()],
                command: "typescript-language-server".into(),
            })
        );
        assert_eq!(
            extract_lsp_info_from_manifest(&serde_json::json!("./.lsp.json")),
            None
        );
        let array = serde_json::json!([
            "./.lsp.json",
            {"go": {"extensionToLanguage": {".go": "go"}}},
            {"go": {"command": "gopls", "extensionToLanguage": {".go": "go"}}},
        ]);
        assert_eq!(
            extract_lsp_info_from_manifest(&array).map(|info| info.command),
            Some("gopls".into())
        );
        let no_extensions = serde_json::json!({"x": {"command": "x"}});
        assert_eq!(extract_lsp_info_from_manifest(&no_extensions), None);
    }
}
