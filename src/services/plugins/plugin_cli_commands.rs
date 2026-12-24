//! Maps to: CC `services/plugins/pluginCliCommands.ts`: what the `claude plugin`
//! commands print, log and exit with around `pluginOperations`. Each function
//! returns the code CC passes to `process.exit`.

use crate::constants::figures::figures;
use crate::services::analytics::log_event;
use crate::services::plugins::plugin_operations::{
    InstallableScope, PluginOperationResult, disable_all_plugins_op, disable_plugin_op,
    enable_plugin_op, install_plugin_op, scope_name, uninstall_plugin_op, update_plugin_op,
};
use crate::utils::plugins::managed_plugins::get_managed_plugin_names;
use crate::utils::plugins::plugin_identifier::parse_plugin_identifier;
use crate::utils::plugins::schemas::PluginScope;
use crate::utils::process_env::JsTruthy;
use crate::utils::telemetry::plugin_telemetry::{
    build_plugin_telemetry_fields, classify_plugin_command_error,
};
use serde_json::{Value, json};

/// `extra` with the fields that name the plugin (`:68-85`, `:124-138`).
fn event_fields(plugin: &str, extra: Value) -> Value {
    let id = parse_plugin_identifier(plugin);
    let mut fields = build_plugin_telemetry_fields(
        &id.name,
        id.marketplace.as_deref(),
        get_managed_plugin_names().as_ref(),
    );
    fields["_PROTO_plugin_name"] = json!(id.name);
    if let Some(marketplace) = id.marketplace.as_deref().truthy() {
        fields["_PROTO_marketplace_name"] = json!(marketplace);
    }
    if let Value::Object(extra) = extra {
        for (key, value) in extra {
            fields[key] = value;
        }
    }
    fields
}

/// Maps to: CC `handlePluginCommandError` (`:53-96`).
fn handle_plugin_command_error(error: &anyhow::Error, command: &str, plugin: Option<&str>) -> i32 {
    crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
    let plugin = plugin.truthy();
    let operation = match plugin {
        Some(plugin) => format!("{command} plugin \"{plugin}\""),
        None if command == "disable-all" => "disable all plugins".to_string(),
        None => format!("{command} plugins"),
    };
    eprintln!("{} Failed to {operation}: {error}", figures().cross);
    let extra = json!({
        "command": command,
        "error_category": classify_plugin_command_error(&error.to_string()),
    });
    log_event(
        "tengu_plugin_command_failed",
        match plugin {
            Some(plugin) => event_fields(plugin, extra),
            None => extra,
        },
    );
    1
}

/// `if (!result.success) throw new Error(result.message)`.
fn succeeded(
    result: anyhow::Result<PluginOperationResult>,
) -> anyhow::Result<PluginOperationResult> {
    let result = result?;
    anyhow::ensure!(result.success, "{}", result.message);
    Ok(result)
}

/// `result.pluginId || plugin`.
fn plugin_id<'a>(result: &'a Option<String>, plugin: &'a str) -> &'a str {
    result.as_deref().truthy().unwrap_or(plugin)
}

/// Maps to: CC `installPlugin` (`:103-146`).
pub async fn install_plugin(plugin: &str, scope: InstallableScope) -> i32 {
    println!("Installing plugin \"{plugin}\"...");
    match succeeded(install_plugin_op(plugin, scope).await) {
        Ok(result) => {
            println!("{} {}", figures().tick, result.message);
            log_event(
                "tengu_plugin_installed_cli",
                event_fields(
                    plugin_id(&result.plugin_id, plugin),
                    json!({
                        "scope": scope_name(result.scope.unwrap_or(scope)),
                        "install_source": "cli-explicit",
                    }),
                ),
            );
            0
        }
        Err(error) => handle_plugin_command_error(&error, "install", Some(plugin)),
    }
}

/// Maps to: CC `uninstallPlugin` (`:153-188`).
pub async fn uninstall_plugin(plugin: &str, scope: InstallableScope, keep_data: bool) -> i32 {
    match succeeded(uninstall_plugin_op(plugin, scope, !keep_data).await) {
        Ok(result) => {
            println!("{} {}", figures().tick, result.message);
            log_event(
                "tengu_plugin_uninstalled_cli",
                event_fields(
                    plugin_id(&result.plugin_id, plugin),
                    json!({"scope": scope_name(result.scope.unwrap_or(scope))}),
                ),
            );
            0
        }
        Err(error) => handle_plugin_command_error(&error, "uninstall", Some(plugin)),
    }
}

/// Maps to: CC `enablePlugin` (`:195-229`).
pub async fn enable_plugin(plugin: &str, scope: Option<InstallableScope>) -> i32 {
    match succeeded(enable_plugin_op(plugin, scope).await) {
        Ok(result) => {
            println!("{} {}", figures().tick, result.message);
            log_event(
                "tengu_plugin_enabled_cli",
                event_fields(
                    plugin_id(&result.plugin_id, plugin),
                    json!({"scope": result.scope.map(scope_name)}),
                ),
            );
            0
        }
        Err(error) => handle_plugin_command_error(&error, "enable", Some(plugin)),
    }
}

/// Maps to: CC `disablePlugin` (`:236-270`).
pub async fn disable_plugin(plugin: &str, scope: Option<InstallableScope>) -> i32 {
    match succeeded(disable_plugin_op(plugin, scope).await) {
        Ok(result) => {
            println!("{} {}", figures().tick, result.message);
            log_event(
                "tengu_plugin_disabled_cli",
                event_fields(
                    plugin_id(&result.plugin_id, plugin),
                    json!({"scope": result.scope.map(scope_name)}),
                ),
            );
            0
        }
        Err(error) => handle_plugin_command_error(&error, "disable", Some(plugin)),
    }
}

/// Maps to: CC `disableAllPlugins` (`:275-293`).
pub async fn disable_all_plugins() -> i32 {
    match succeeded(disable_all_plugins_op().await) {
        Ok(result) => {
            println!("{} {}", figures().tick, result.message);
            log_event("tengu_plugin_disabled_all_cli", json!({}));
            0
        }
        Err(error) => handle_plugin_command_error(&error, "disable-all", None),
    }
}

/// Maps to: CC `updatePluginCli` (`:300-344`).
pub async fn update_plugin_cli(plugin: &str, scope: PluginScope) -> i32 {
    println!(
        "Checking for updates for plugin \"{plugin}\" at {} scope…",
        scope_name(scope)
    );
    let result = update_plugin_op(plugin, scope).await.and_then(|result| {
        anyhow::ensure!(result.success, "{}", result.message);
        Ok(result)
    });
    match result {
        Ok(result) => {
            println!("{} {}", figures().tick, result.message);
            if result.already_up_to_date != Some(true) {
                log_event(
                    "tengu_plugin_updated_cli",
                    event_fields(
                        plugin_id(&result.plugin_id, plugin),
                        json!({
                            "old_version": result.old_version.as_deref().truthy().unwrap_or("unknown"),
                            "new_version": result.new_version.as_deref().truthy().unwrap_or("unknown"),
                        }),
                    ),
                );
            }
            0
        }
        Err(error) => handle_plugin_command_error(&error, "update", Some(plugin)),
    }
}
