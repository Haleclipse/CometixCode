//! The `claude plugin` and `claude plugin marketplace` handlers.
//! Maps to: CC `cli/handlers/plugins.ts`.

use crate::cli::exit::{cli_error, cli_ok};
use crate::constants::figures::figures;
use crate::types::plugin::{LoadedPlugin, PluginError, get_plugin_error_message};
use crate::utils::plugins::validate_plugin::{
    ValidationFileType, ValidationResult, validate_manifest, validate_plugin_contents,
};
use crate::utils::process_env::{JsTruthy, ecmascript_object_entries};
use crate::utils::slow_operations::json_stringify;
use crate::utils::string_utils::plural;
use serde_json::{Map, Value};
use std::path::Path;

/// Maps to: CC `handleMarketplaceError` (`plugins.ts:68-71`).
fn handle_marketplace_error(error: &anyhow::Error, action: &str) -> i32 {
    crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
    cli_error(Some(&format!(
        "{} Failed to {action}: {error}",
        figures().cross
    )))
}

/// Maps to: CC `printValidationResult` (`plugins.ts:73-98`).
fn print_validation_result(result: &ValidationResult) {
    let figures = figures();
    if !result.errors.is_empty() {
        println!(
            "{} Found {} {}:\n",
            figures.cross,
            result.errors.len(),
            plural(result.errors.len(), "error", None)
        );
        for error in &result.errors {
            println!("  {} {}: {}", figures.pointer, error.path, error.message);
        }
        println!();
    }
    if !result.warnings.is_empty() {
        println!(
            "{} Found {} {}:\n",
            figures.warning,
            result.warnings.len(),
            plural(result.warnings.len(), "warning", None)
        );
        for warning in &result.warnings {
            println!(
                "  {} {}: {}",
                figures.pointer, warning.path, warning.message
            );
        }
        println!();
    }
}

/// The body of `pluginValidateHandler`'s `try`.
async fn validate(manifest_path: &str) -> anyhow::Result<i32> {
    let result = validate_manifest(manifest_path).await?;

    println!(
        "Validating {} manifest: {}\n",
        result.file_type.as_str(),
        result.file_path
    );
    print_validation_result(&result);

    // A plugin manifest inside a .claude-plugin directory has its content
    // files validated too.
    let mut content_results = Vec::new();
    if result.file_type == ValidationFileType::Plugin {
        let manifest_dir = Path::new(&result.file_path).parent();
        if let Some(manifest_dir) = manifest_dir
            && manifest_dir
                .file_name()
                .is_some_and(|name| name == ".claude-plugin")
            && let Some(plugin_dir) = manifest_dir.parent()
        {
            content_results = validate_plugin_contents(&plugin_dir.to_string_lossy()).await?;
            for content in &content_results {
                println!(
                    "Validating {}: {}\n",
                    content.file_type.as_str(),
                    content.file_path
                );
                print_validation_result(content);
            }
        }
    }

    let all_success = result.success && content_results.iter().all(|content| content.success);
    let has_warnings = !result.warnings.is_empty()
        || content_results
            .iter()
            .any(|content| !content.warnings.is_empty());

    let figures = figures();
    Ok(if all_success {
        let message = if has_warnings {
            format!("{} Validation passed with warnings", figures.tick)
        } else {
            format!("{} Validation passed", figures.tick)
        };
        cli_ok(Some(&message))
    } else {
        println!("{} Validation failed", figures.cross);
        1
    })
}

/// Maps to: CC `pluginValidateHandler` (`plugins.ts:101-154`).
pub async fn plugin_validate_handler(manifest_path: &str) -> i32 {
    match validate(manifest_path).await {
        Ok(code) => code,
        Err(error) => {
            crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            eprintln!(
                "{} Unexpected error during validation: {error}",
                figures().cross
            );
            2
        }
    }
}

/// `plugin.mcpServers || await loadPluginMcpServers(plugin)`, `None` when
/// there is no server.
async fn mcp_servers_of(plugin: &LoadedPlugin) -> Option<Value> {
    let servers = match plugin
        .mcp_servers
        .snapshot()
        .filter(crate::utils::zod::js_to_boolean)
    {
        Some(servers) => Some(servers),
        None => {
            let errors = std::sync::Mutex::new(Vec::new());
            crate::utils::plugins::mcp_plugin_integration::load_plugin_mcp_servers(plugin, &errors)
                .await
                .and_then(|servers| serde_json::to_value(servers).ok())
        }
    };
    servers.filter(|servers| servers.as_object().is_some_and(|map| !map.is_empty()))
}

/// The messages of the load errors from `source` or naming plugin `name`.
fn error_messages(errors: &[PluginError], source: &str, name: &str) -> Vec<String> {
    errors
        .iter()
        .filter(|error| error.source() == source || error.plugin() == Some(name))
        .map(get_plugin_error_message)
        .collect()
}

/// Maps to: CC `pluginListHandler` (`plugins.ts:157-444`).
pub async fn plugin_list_handler(json: bool, available: bool) -> i32 {
    crate::services::analytics::log_event("tengu_plugin_list_command", serde_json::json!({}));

    let installed = crate::utils::plugins::installed_plugins_manager::load_installed_plugins_v2();
    let installed = installed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let enabled_plugins = crate::utils::plugins::plugin_startup_check::get_plugin_editable_scopes();

    let installations_of = |id: &str| installed["plugins"][id].as_array();
    let mut plugin_ids: Vec<&String> = installed["plugins"]
        .as_object()
        .map(|plugins| plugins.keys().collect())
        .unwrap_or_default();

    let loaded = match crate::utils::plugins::plugin_loader::load_all_plugins().await {
        Ok(loaded) => loaded,
        Err(error) => return cli_error(Some(&error.to_string())),
    };
    let load_errors = loaded.errors.snapshot();
    let all_loaded: Vec<&LoadedPlugin> = loaded.enabled.iter().chain(&loaded.disabled).collect();
    let inline_plugins: Vec<&LoadedPlugin> = all_loaded
        .iter()
        .copied()
        .filter(|plugin| plugin.source.ends_with("@inline"))
        .collect();
    // Path-level inline failures use source `inline[N]`; errors after the
    // manifest is read use `name@inline`.
    let inline_load_errors: Vec<PluginError> = load_errors
        .iter()
        .filter(|error| {
            error.source().ends_with("@inline") || error.source().starts_with("inline[")
        })
        .cloned()
        .collect();

    let is_empty = plugin_ids.is_empty();
    plugin_ids.sort();

    if json {
        let loaded_by_source: std::collections::HashMap<&str, &LoadedPlugin> = all_loaded
            .iter()
            .map(|plugin| (plugin.source.as_str(), *plugin))
            .collect();
        let mut plugins: Vec<Value> = Vec::new();

        for plugin_id in &plugin_ids {
            let Some(installations) = installations_of(plugin_id) else {
                continue;
            };
            let plugin_name =
                crate::utils::plugins::plugin_identifier::parse_plugin_identifier(plugin_id).name;
            let errors = error_messages(&load_errors, plugin_id, &plugin_name);
            for installation in installations {
                let servers = match loaded_by_source.get(plugin_id.as_str()) {
                    Some(plugin) => mcp_servers_of(plugin).await,
                    None => None,
                };
                let mut entry = Map::new();
                entry.insert("id".into(), Value::from(plugin_id.as_str()));
                let version = installation["version"].as_str().map(str::to_string);
                entry.insert(
                    "version".into(),
                    Value::from(version.truthy().unwrap_or_else(|| "unknown".to_string())),
                );
                if let Some(scope) = installation.get("scope") {
                    entry.insert("scope".into(), scope.clone());
                }
                entry.insert(
                    "enabled".into(),
                    Value::from(enabled_plugins.contains_key(plugin_id.as_str())),
                );
                for key in ["installPath", "installedAt", "lastUpdated", "projectPath"] {
                    if let Some(value) = installation.get(key) {
                        entry.insert(key.into(), value.clone());
                    }
                }
                if let Some(servers) = servers {
                    entry.insert("mcpServers".into(), servers);
                }
                if !errors.is_empty() {
                    entry.insert("errors".into(), Value::from(errors.clone()));
                }
                plugins.push(Value::Object(entry));
            }
        }

        // Session-only plugins have no install metadata.
        for plugin in &inline_plugins {
            let servers = mcp_servers_of(plugin).await;
            let errors = error_messages(&inline_load_errors, &plugin.source, &plugin.name);
            let mut entry = Map::new();
            entry.insert("id".into(), Value::from(plugin.source.as_str()));
            entry.insert(
                "version".into(),
                Value::from(plugin.manifest.version.as_deref().unwrap_or("unknown")),
            );
            entry.insert("scope".into(), Value::from("session"));
            entry.insert("enabled".into(), Value::from(plugin.enabled));
            entry.insert(
                "installPath".into(),
                Value::from(plugin.path.display().to_string()),
            );
            if let Some(servers) = servers {
                entry.insert("mcpServers".into(), servers);
            }
            if !errors.is_empty() {
                entry.insert("errors".into(), Value::from(errors));
            }
            plugins.push(Value::Object(entry));
        }
        for error in inline_load_errors
            .iter()
            .filter(|error| error.source().starts_with("inline["))
        {
            let path = match error {
                PluginError::PathNotFound { path, .. }
                | PluginError::ComponentLoadFailed { path, .. } => path.as_str(),
                _ => "",
            };
            plugins.push(serde_json::json!({
                "id": error.source(),
                "version": "unknown",
                "scope": "session",
                "enabled": false,
                "installPath": path,
                "errors": [get_plugin_error_message(error)],
            }));
        }

        let output = if available {
            serde_json::json!({
                "installed": plugins,
                "available": available_plugins().await,
            })
        } else {
            Value::Array(plugins)
        };
        return cli_ok(Some(&json_stringify(&output, 2)));
    }

    if is_empty && inline_plugins.is_empty() && inline_load_errors.is_empty() {
        return cli_ok(Some(
            "No plugins installed. Use `claude plugin install` to install a plugin.",
        ));
    }

    let figures = figures();
    if !is_empty {
        println!("Installed plugins:\n");
    }

    for plugin_id in &plugin_ids {
        let Some(installations) = installations_of(plugin_id) else {
            continue;
        };
        let plugin_name =
            crate::utils::plugins::plugin_identifier::parse_plugin_identifier(plugin_id).name;
        let errors = error_messages(&load_errors, plugin_id, &plugin_name);
        for installation in installations {
            let status = if !errors.is_empty() {
                format!("{} failed to load", figures.cross)
            } else if enabled_plugins.contains_key(plugin_id.as_str()) {
                format!("{} enabled", figures.tick)
            } else {
                format!("{} disabled", figures.cross)
            };
            let version = installation["version"]
                .as_str()
                .filter(|version| !version.is_empty())
                .unwrap_or("unknown");

            println!("  {} {plugin_id}", figures.pointer);
            println!("    Version: {version}");
            println!(
                "    Scope: {}",
                installation["scope"].as_str().unwrap_or("undefined")
            );
            println!("    Status: {status}");
            for error in &errors {
                println!("    Error: {error}");
            }
            println!();
        }
    }

    if !inline_plugins.is_empty() || !inline_load_errors.is_empty() {
        println!("Session-only plugins (--plugin-dir):\n");
        for plugin in &inline_plugins {
            let errors = error_messages(&inline_load_errors, &plugin.source, &plugin.name);
            let status = if errors.is_empty() {
                format!("{} loaded", figures.tick)
            } else {
                format!("{} loaded with errors", figures.cross)
            };
            println!("  {} {}", figures.pointer, plugin.source);
            println!(
                "    Version: {}",
                plugin.manifest.version.as_deref().unwrap_or("unknown")
            );
            println!("    Path: {}", plugin.path.display());
            println!("    Status: {status}");
            for error in &errors {
                println!("    Error: {error}");
            }
            println!();
        }
        // Path-level failures have no loaded plugin.
        for error in inline_load_errors
            .iter()
            .filter(|error| error.source().starts_with("inline["))
        {
            println!(
                "  {} {}: {} {}\n",
                figures.pointer,
                error.source(),
                figures.cross,
                get_plugin_error_message(error)
            );
        }
    }

    0
}

/// The `--available` entries (`plugins.ts:298-341`): every marketplace plugin
/// not installed. A marketplace load failure leaves them out.
async fn available_plugins() -> Vec<Value> {
    use crate::utils::plugins::marketplace_helpers::{
        create_plugin_id, load_marketplaces_with_graceful_degradation,
    };
    let (config, install_counts) = futures::join!(
        crate::utils::plugins::marketplace_manager::load_known_marketplaces_config(),
        crate::utils::plugins::install_counts::get_install_counts()
    );
    let Ok(config) = config else {
        return Vec::new();
    };
    let loaded = load_marketplaces_with_graceful_degradation(&config).await;

    let mut available = Vec::new();
    for marketplace in loaded.marketplaces {
        let Some(data) = marketplace.data else {
            continue;
        };
        for plugin in data["plugins"].as_array().into_iter().flatten() {
            let Some(name) = plugin["name"].as_str() else {
                continue;
            };
            let plugin_id = create_plugin_id(name, &marketplace.name);
            // Only include plugins that are not already installed
            if crate::utils::plugins::installed_plugins_manager::is_plugin_installed(&plugin_id) {
                continue;
            }
            let mut entry = Map::new();
            let install_count = install_counts
                .as_ref()
                .and_then(|counts| counts.get(&plugin_id))
                .map(|count| count.to_json());
            entry.insert("pluginId".into(), Value::from(plugin_id));
            entry.insert("name".into(), Value::from(name));
            if let Some(description) = plugin.get("description") {
                entry.insert("description".into(), description.clone());
            }
            entry.insert(
                "marketplaceName".into(),
                Value::from(marketplace.name.as_str()),
            );
            for key in ["version", "source"] {
                if let Some(value) = plugin.get(key) {
                    entry.insert(key.into(), value.clone());
                }
            }
            if let Some(install_count) = install_count {
                entry.insert("installCount".into(), install_count);
            }
            available.push(Value::Object(entry));
        }
    }
    available
}

/// The field a marketplace source of this kind is described by.
fn source_field(kind: &str) -> Option<(&'static str, &'static str)> {
    match kind {
        "github" => Some(("repo", "GitHub")),
        "git" => Some(("url", "Git")),
        "url" => Some(("url", "URL")),
        "directory" => Some(("path", "Directory")),
        "file" => Some(("path", "File")),
        _ => None,
    }
}

/// Maps to: CC `marketplaceListHandler` (`plugins.ts:527-592`).
pub async fn marketplace_list_handler(json: bool) -> i32 {
    let config =
        match crate::utils::plugins::marketplace_manager::load_known_marketplaces_config().await {
            Ok(config) => config,
            Err(error) => return handle_marketplace_error(&error, "list marketplaces"),
        };

    if json {
        let mut names: Vec<&String> = config.keys().collect();
        names.sort();
        let marketplaces: Vec<Value> = names
            .into_iter()
            .map(|name| {
                let marketplace = &config[name.as_str()];
                let source = &marketplace["source"];
                let mut entry = Map::new();
                entry.insert("name".into(), Value::from(name.as_str()));
                if let Some(kind) = source["source"].as_str() {
                    entry.insert("source".into(), Value::from(kind));
                    if let Some((field, _)) = source_field(kind)
                        && let Some(value) = source.get(field)
                    {
                        entry.insert(field.into(), value.clone());
                    }
                }
                if let Some(location) = marketplace.get("installLocation") {
                    entry.insert("installLocation".into(), location.clone());
                }
                Value::Object(entry)
            })
            .collect();
        return cli_ok(Some(&json_stringify(&Value::Array(marketplaces), 2)));
    }

    if config.is_empty() {
        return cli_ok(Some("No marketplaces configured"));
    }

    println!("Configured marketplaces:\n");
    for (name, marketplace) in ecmascript_object_entries(config.iter()) {
        println!("  {} {name}", figures().pointer);
        let source = &marketplace["source"];
        if let Some((field, label)) = source["source"].as_str().and_then(source_field) {
            println!(
                "    Source: {label} ({})",
                source[field].as_str().unwrap_or("undefined")
            );
        }
        println!();
    }

    0
}
