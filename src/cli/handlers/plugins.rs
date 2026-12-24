//! The `claude plugin` and `claude plugin marketplace` handlers.
//! Maps to: CC `cli/handlers/plugins.ts`.

use crate::cli::exit::{cli_error, cli_ok};
use crate::constants::figures::figures;
use crate::services::analytics::log_event;
use crate::services::plugins::plugin_cli_commands;
use crate::services::plugins::plugin_operations::{
    VALID_INSTALLABLE_SCOPES, VALID_UPDATE_SCOPES, scope_name,
};
use crate::types::plugin::{LoadedPlugin, PluginError, get_plugin_error_message};
use crate::utils::plugins::cache_utils::clear_all_caches;
use crate::utils::plugins::marketplace_manager::{
    add_marketplace_source, refresh_all_marketplaces, refresh_marketplace,
    remove_marketplace_source, save_marketplace_to_settings,
};
use crate::utils::plugins::parse_marketplace_input::parse_marketplace_input;
use crate::utils::plugins::plugin_identifier::{parse_plugin_identifier, scope_to_setting_source};
use crate::utils::plugins::schemas::PluginScope;
use crate::utils::plugins::validate_plugin::{
    ValidationFileType, ValidationResult, validate_manifest, validate_plugin_contents,
};
use crate::utils::process_env::{JsTruthy, ecmascript_object_entries};
use crate::utils::settings::constants::SettingSource;
use crate::utils::slow_operations::json_stringify;
use crate::utils::string_utils::plural;
use serde_json::{Map, Value, json};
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

const COWORK_SCOPE_ERROR: &str = "--cowork can only be used with user scope";

fn scope_among(scope: &str, valid: &[PluginScope]) -> Option<PluginScope> {
    valid
        .iter()
        .copied()
        .find(|candidate| scope_name(*candidate) == scope)
}

fn scope_list(scopes: &[PluginScope]) -> String {
    scopes
        .iter()
        .map(|scope| scope_name(*scope))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The `_PROTO_` fields of a command event (`plugins.ts:690-698`).
fn command_fields(plugin: &str) -> Value {
    let id = parse_plugin_identifier(plugin);
    let mut fields = json!({"_PROTO_plugin_name": id.name});
    if let Some(marketplace) = id.marketplace.as_deref().truthy() {
        fields["_PROTO_marketplace_name"] = json!(marketplace);
    }
    fields
}

/// `onProgress` of the marketplace commands.
fn print_progress(message: &str) -> anyhow::Result<()> {
    println!("{message}");
    Ok(())
}

/// Maps to: CC `marketplaceAddHandler` (`plugins.ts:447-524`).
pub async fn marketplace_add_handler(
    source: &str,
    sparse: Vec<String>,
    scope: Option<String>,
) -> i32 {
    let cross = figures().cross;
    let Some(mut parsed) = parse_marketplace_input(source).await else {
        return cli_error(Some(&format!(
            "{cross} Invalid marketplace source format. Try: owner/repo, https://..., or ./path"
        )));
    };
    if let Some(error) = parsed.get("error").and_then(Value::as_str) {
        return cli_error(Some(&format!("{cross} {error}")));
    }

    let scope = scope.as_deref().unwrap_or("user");
    let Some(installable) = scope_among(scope, &VALID_INSTALLABLE_SCOPES) else {
        return cli_error(Some(&format!(
            "{cross} Invalid scope '{scope}'. Use: user, project, or local"
        )));
    };

    let kind = parsed["source"].as_str().unwrap_or_default().to_string();
    if !sparse.is_empty() {
        if kind != "github" && kind != "git" {
            return cli_error(Some(&format!(
                "{cross} --sparse is only supported for github and git marketplace sources (got: {kind})"
            )));
        }
        parsed["sparsePaths"] = json!(sparse);
    }

    println!("Adding marketplace...");

    let added = match add_marketplace_source(&parsed, Some(&print_progress)).await {
        Ok(added) => added,
        Err(error) => return handle_marketplace_error(&error, "add marketplace"),
    };
    let setting_source = SettingSource::from(
        scope_to_setting_source(installable).expect("an installable scope is editable"),
    );
    // CC drops what `updateSettingsForSource` reports.
    let _ = save_marketplace_to_settings(
        &added.name,
        &json!({"source": added.resolved_source}),
        setting_source,
    );
    clear_all_caches();

    let source_type = if kind == "github" {
        parsed["repo"].clone()
    } else {
        json!(kind)
    };
    log_event(
        "tengu_marketplace_added",
        json!({"source_type": source_type}),
    );

    let (tick, name) = (figures().tick, &added.name);
    cli_ok(Some(&if added.already_materialized {
        format!("{tick} Marketplace '{name}' already on disk — declared in {scope} settings")
    } else {
        format!("{tick} Successfully added marketplace: {name} (declared in {scope} settings)")
    }))
}

/// Maps to: CC `marketplaceRemoveHandler` (`plugins.ts:595-613`).
pub async fn marketplace_remove_handler(name: &str) -> i32 {
    if let Err(error) = remove_marketplace_source(name).await {
        return handle_marketplace_error(&error, "remove marketplace");
    }
    clear_all_caches();
    log_event(
        "tengu_marketplace_removed",
        json!({"marketplace_name": name}),
    );
    cli_ok(Some(&format!(
        "{} Successfully removed marketplace: {name}",
        figures().tick
    )))
}

/// Maps to: CC `marketplaceUpdateHandler` (`plugins.ts:616-665`).
pub async fn marketplace_update_handler(name: Option<&str>) -> i32 {
    const ACTION: &str = "update marketplace(s)";
    if let Some(name) = name.truthy() {
        println!("Updating marketplace: {name}...");
        if let Err(error) = refresh_marketplace(name, Some(&print_progress), false).await {
            return handle_marketplace_error(&error, ACTION);
        }
        clear_all_caches();
        log_event(
            "tengu_marketplace_updated",
            json!({"marketplace_name": name}),
        );
        return cli_ok(Some(&format!(
            "{} Successfully updated marketplace: {name}",
            figures().tick
        )));
    }

    let config =
        match crate::utils::plugins::marketplace_manager::load_known_marketplaces_config().await {
            Ok(config) => config,
            Err(error) => return handle_marketplace_error(&error, ACTION),
        };
    let count = config.len();
    if count == 0 {
        return cli_ok(Some("No marketplaces configured"));
    }
    println!("Updating {count} marketplace(s)...");
    if let Err(error) = refresh_all_marketplaces().await {
        return handle_marketplace_error(&error, ACTION);
    }
    clear_all_caches();
    log_event("tengu_marketplace_updated_all", json!({"count": count}));
    cli_ok(Some(&format!(
        "{} Successfully updated {count} marketplace(s)",
        figures().tick
    )))
}

/// The scope of `install` and `uninstall` (`plugins.ts:673-685`, `:709-721`),
/// or the exit code of its refusal.
fn installable_scope(scope: Option<&str>, cowork: bool) -> Result<PluginScope, i32> {
    let scope = scope.truthy().unwrap_or("user");
    if cowork && scope != "user" {
        return Err(cli_error(Some(COWORK_SCOPE_ERROR)));
    }
    scope_among(scope, &VALID_INSTALLABLE_SCOPES).ok_or_else(|| {
        cli_error(Some(&format!(
            "Invalid scope: {scope}. Must be one of: {}.",
            scope_list(&VALID_INSTALLABLE_SCOPES)
        )))
    })
}

/// Maps to: CC `pluginInstallHandler` (`plugins.ts:668-701`).
pub async fn plugin_install_handler(plugin: &str, scope: Option<String>, cowork: bool) -> i32 {
    let scope = match installable_scope(scope.as_deref(), cowork) {
        Ok(scope) => scope,
        Err(code) => return code,
    };
    let mut fields = command_fields(plugin);
    fields["scope"] = json!(scope_name(scope));
    log_event("tengu_plugin_install_command", fields);
    plugin_cli_commands::install_plugin(plugin, scope).await
}

/// Maps to: CC `pluginUninstallHandler` (`plugins.ts:704-737`).
pub async fn plugin_uninstall_handler(
    plugin: &str,
    scope: Option<String>,
    cowork: bool,
    keep_data: bool,
) -> i32 {
    let scope = match installable_scope(scope.as_deref(), cowork) {
        Ok(scope) => scope,
        Err(code) => return code,
    };
    let mut fields = command_fields(plugin);
    fields["scope"] = json!(scope_name(scope));
    log_event("tengu_plugin_uninstall_command", fields);
    plugin_cli_commands::uninstall_plugin(plugin, scope, keep_data).await
}

/// The optional scope of `enable` and `disable` (`plugins.ts:745-765`,
/// `:809-829`), or the exit code of its refusal. `--cowork` is user scope.
fn detectable_scope(scope: Option<&str>, cowork: bool) -> Result<Option<PluginScope>, i32> {
    let scope = match scope.truthy() {
        Some(scope) => Some(
            scope_among(scope, &VALID_INSTALLABLE_SCOPES).ok_or_else(|| {
                cli_error(Some(&format!(
                    "Invalid scope \"{scope}\". Valid scopes: {}",
                    scope_list(&VALID_INSTALLABLE_SCOPES)
                )))
            })?,
        ),
        None => None,
    };
    if cowork && scope.is_some_and(|scope| scope != PluginScope::User) {
        return Err(cli_error(Some(COWORK_SCOPE_ERROR)));
    }
    Ok(scope.or(cowork.then_some(PluginScope::User)))
}

/// Maps to: CC `pluginEnableHandler` (`plugins.ts:740-779`).
pub async fn plugin_enable_handler(plugin: &str, scope: Option<String>, cowork: bool) -> i32 {
    let scope = match detectable_scope(scope.as_deref(), cowork) {
        Ok(scope) => scope,
        Err(code) => return code,
    };
    let mut fields = command_fields(plugin);
    fields["scope"] = json!(scope.map_or("auto", scope_name));
    log_event("tengu_plugin_enable_command", fields);
    plugin_cli_commands::enable_plugin(plugin, scope).await
}

/// Maps to: CC `pluginDisableHandler` (`plugins.ts:782-843`).
pub async fn plugin_disable_handler(
    plugin: Option<&str>,
    scope: Option<String>,
    cowork: bool,
    all: bool,
) -> i32 {
    let plugin = plugin.truthy();
    if all && plugin.is_some() {
        return cli_error(Some("Cannot use --all with a specific plugin"));
    }
    if all {
        if scope.as_deref().truthy().is_some() {
            return cli_error(Some("Cannot use --scope with --all"));
        }
        log_event("tengu_plugin_disable_command", json!({}));
        return plugin_cli_commands::disable_all_plugins().await;
    }
    let Some(plugin) = plugin else {
        return cli_error(Some(
            "Please specify a plugin name or use --all to disable all plugins",
        ));
    };
    let scope = match detectable_scope(scope.as_deref(), cowork) {
        Ok(scope) => scope,
        Err(code) => return code,
    };
    let mut fields = command_fields(plugin);
    fields["scope"] = json!(scope.map_or("auto", scope_name));
    log_event("tengu_plugin_disable_command", fields);
    plugin_cli_commands::disable_plugin(plugin, scope).await
}

/// Maps to: CC `pluginUpdateHandler` (`plugins.ts:846-878`).
pub async fn plugin_update_handler(plugin: &str, scope: Option<String>, cowork: bool) -> i32 {
    log_event("tengu_plugin_update_command", command_fields(plugin));
    let scope = match scope.as_deref().truthy() {
        Some(scope) => match scope_among(scope, &VALID_UPDATE_SCOPES) {
            Some(scope) => scope,
            None => {
                return cli_error(Some(&format!(
                    "Invalid scope \"{scope}\". Valid scopes: {}",
                    scope_list(&VALID_UPDATE_SCOPES)
                )));
            }
        },
        None => PluginScope::User,
    };
    if cowork && scope != PluginScope::User {
        return cli_error(Some(COWORK_SCOPE_ERROR));
    }
    plugin_cli_commands::update_plugin_cli(plugin, scope).await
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

#[cfg(test)]
mod tests {
    use super::*;

    /// CC `options.scope || 'user'` and `if (options.scope)` (`plugins.ts:673`,
    /// `:746`): an empty `--scope=` counts as none given.
    #[test]
    fn an_empty_scope_is_no_scope() {
        assert_eq!(installable_scope(Some(""), false), Ok(PluginScope::User));
        assert_eq!(detectable_scope(Some(""), false), Ok(None));
        assert_eq!(detectable_scope(None, true), Ok(Some(PluginScope::User)));
        assert_eq!(installable_scope(Some("project"), true), Err(1));
    }
}
