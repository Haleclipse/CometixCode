//! Maps to: CC `utils/plugins/zipCacheAdapters.ts`: I/O for the plugin zip
//! cache's metadata — its `known_marketplaces.json` and the marketplace JSON
//! files kept on the mounted volume, so ephemeral containers reach their
//! marketplaces without cloning again.

use super::marketplace_manager::KnownMarketplacesConfig;
use crate::utils::debug::{DebugLogLevel, log_for_debugging, log_for_debugging_with_level};
use serde_json::Value;
use std::path::Path;

/// Maps to: CC `zipCacheAdapters.ts:38-53` `readZipCacheKnownMarketplaces()`:
/// empty when the file is missing, unparseable or fails the schema (the
/// volume is shared; other containers write it).
pub async fn read_zip_cache_known_marketplaces() -> KnownMarketplacesConfig {
    let Ok(path) = super::zip_cache::get_zip_cache_known_marketplaces_path() else {
        return KnownMarketplacesConfig::new();
    };
    let Ok(content) = tokio::fs::read(&path).await else {
        return KnownMarketplacesConfig::new();
    };
    let Ok(parsed) = crate::utils::slow_operations::json_parse(&String::from_utf8_lossy(&content))
    else {
        return KnownMarketplacesConfig::new();
    };
    match crate::utils::zod::safe_parse(
        super::schemas::known_marketplaces_file_schema(),
        &parsed.to_json(),
    ) {
        Ok(Value::Object(data)) => data,
        Ok(_) => KnownMarketplacesConfig::new(),
        Err(error) => {
            log_for_debugging_with_level(
                &format!(
                    "Invalid known_marketplaces.json in zip cache: {}",
                    error.message()
                ),
                DebugLogLevel::Error,
            );
            KnownMarketplacesConfig::new()
        }
    }
}

/// Maps to: CC `zipCacheAdapters.ts:58-65` `writeZipCacheKnownMarketplaces(data)`.
pub async fn write_zip_cache_known_marketplaces(
    data: KnownMarketplacesConfig,
) -> anyhow::Result<()> {
    super::zip_cache::atomic_write_to_zip_cache(
        &super::zip_cache::get_zip_cache_known_marketplaces_path()?,
        crate::utils::slow_operations::json_stringify(&Value::Object(data), 2).as_bytes(),
    )
    .await
}

/// Maps to: CC `zipCacheAdapters.ts:72-95` `readMarketplaceJson(marketplaceName)`:
/// a marketplace JSON from the zip cache, or `None`. CC has no caller of it.
pub async fn read_marketplace_json(marketplace_name: &str) -> Option<Value> {
    let zip_cache_path = super::zip_cache::get_plugin_zip_cache_path()?;
    let full_path = zip_cache_path.join(super::zip_cache::get_marketplace_json_relative_path(
        marketplace_name,
    ));
    let content = tokio::fs::read(&full_path).await.ok()?;
    let parsed = crate::utils::slow_operations::json_parse(&String::from_utf8_lossy(&content))
        .ok()?
        .to_json();
    match crate::utils::zod::safe_parse(super::schemas::plugin_marketplace_schema(), &parsed) {
        Ok(data) => Some(data),
        Err(error) => {
            log_for_debugging(&format!(
                "Invalid marketplace JSON for {marketplace_name}: {}",
                error.message()
            ));
            None
        }
    }
}

/// Maps to: CC `zipCacheAdapters.ts:100-113`
/// `saveMarketplaceJsonToZipCache(marketplaceName, installLocation)`.
pub async fn save_marketplace_json_to_zip_cache(
    marketplace_name: &str,
    install_location: &str,
) -> anyhow::Result<()> {
    let Some(zip_cache_path) = super::zip_cache::get_plugin_zip_cache_path() else {
        return Ok(());
    };
    if let Some(content) = read_marketplace_json_content(Path::new(install_location)).await {
        let rel_path = super::zip_cache::get_marketplace_json_relative_path(marketplace_name);
        super::zip_cache::atomic_write_to_zip_cache(
            &zip_cache_path.join(rel_path),
            content.as_bytes(),
        )
        .await?;
    }
    Ok(())
}

/// Maps to: CC `zipCacheAdapters.ts:120-134` `readMarketplaceJsonContent(dir)`:
/// `.claude-plugin/marketplace.json`, then `marketplace.json`, then the
/// location itself (a URL source's install location is the JSON file). Read
/// as UTF-8 text, as `readFile(…, 'utf-8')` is.
async fn read_marketplace_json_content(dir: &Path) -> Option<String> {
    let candidates = [
        dir.join(".claude-plugin").join("marketplace.json"),
        dir.join("marketplace.json"),
        dir.to_path_buf(),
    ];
    for candidate in candidates {
        // ENOENT (doesn't exist) or EISDIR (directory) — try next.
        if let Ok(content) = tokio::fs::read(&candidate).await {
            return Some(String::from_utf8_lossy(&content).into_owned());
        }
    }
    None
}

/// Maps to: CC `zipCacheAdapters.ts:141-164` `syncMarketplacesToZipCache()`:
/// saves each known marketplace's JSON to the zip cache, then merges the
/// known marketplaces into the zip cache's copy (ephemeral containers lose
/// the global config).
pub async fn sync_marketplaces_to_zip_cache() -> anyhow::Result<()> {
    // Read-only iteration — the Safe variant, so a corrupted config doesn't
    // throw on this startup path.
    let known_marketplaces =
        super::marketplace_manager::load_known_marketplaces_config_safe().await;

    for (name, entry) in crate::utils::process_env::ecmascript_object_entries(&known_marketplaces) {
        let Some(install_location) = entry["installLocation"]
            .as_str()
            .filter(|location| !location.is_empty())
        else {
            continue;
        };
        if let Err(error) = save_marketplace_json_to_zip_cache(name, install_location).await {
            log_for_debugging(&format!(
                "Failed to save marketplace JSON for {name}: {}",
                crate::utils::errors::js_error_string(&error)
            ));
        }
    }

    // Merge with previously cached data: `{...zipCache, ...known}`.
    let mut merged_known_marketplaces = read_zip_cache_known_marketplaces().await;
    for (name, entry) in known_marketplaces {
        merged_known_marketplaces.insert(name, entry);
    }
    write_zip_cache_known_marketplaces(merged_known_marketplaces).await
}
