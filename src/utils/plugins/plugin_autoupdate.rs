//! Maps to: CC `utils/plugins/pluginAutoupdate.ts`: at startup, refreshes
//! the marketplaces with autoUpdate enabled, then updates the installed
//! plugins from them (on disk only; a restart applies them) and tells the
//! REPL. The user-initiated `/plugin marketplace update` shares
//! `update_plugins_for_marketplaces`. `getAutoUpdatedPluginNames` has no
//! caller in CC and is not ported.
use super::installed_plugins_manager::{
    is_installation_relevant_to_current_project, load_installed_plugins_from_disk,
};
use super::plugin_identifier::parse_plugin_identifier;
use super::schemas::PluginScope;
use crate::utils::debug::{DebugLogLevel, log_for_debugging, log_for_debugging_with_level};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

/// Maps to: CC `PluginAutoUpdateCallback`.
pub type PluginAutoUpdateCallback = Arc<dyn Fn(Vec<String>) + Send + Sync>;

/// Maps to: CC `pluginUpdateCallback`.
static PLUGIN_UPDATE_CALLBACK: Mutex<Option<PluginAutoUpdateCallback>> = Mutex::new(None);

/// Maps to: CC `pendingNotification`: updates that finished before the REPL
/// registered its callback.
static PENDING_NOTIFICATION: Mutex<Option<Vec<String>>> = Mutex::new(None);

/// Maps to: CC `onPluginsAutoUpdated(callback)`: registers the REPL's
/// callback, delivering at once any updates that finished before it, and
/// returns the unsubscribe function (which clears whatever callback is
/// registered, as CC's does).
pub fn on_plugins_auto_updated(callback: PluginAutoUpdateCallback) -> impl FnOnce() + Send {
    *PLUGIN_UPDATE_CALLBACK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(callback.clone());

    let pending = PENDING_NOTIFICATION
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take_if(|pending| !pending.is_empty());
    if let Some(pending) = pending {
        callback(pending);
    }

    || {
        *PLUGIN_UPDATE_CALLBACK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

/// Maps to: CC `getAutoUpdateEnabledMarketplaces()`: lowercase names of the
/// known marketplaces with autoUpdate on, a settings declaration taking
/// precedence over the JSON state.
async fn get_auto_update_enabled_marketplaces() -> anyhow::Result<HashSet<String>> {
    let config = super::marketplace_manager::load_known_marketplaces_config().await?;
    let declared = super::marketplace_manager::get_declared_marketplaces();
    let mut enabled = HashSet::new();
    for (name, entry) in &config {
        let auto_update = match declared
            .get(name)
            .and_then(|intent| intent.get("autoUpdate"))
        {
            Some(declared_auto_update) => crate::utils::zod::js_to_boolean(declared_auto_update),
            None => super::schemas::is_marketplace_auto_update(name, entry),
        };
        if auto_update {
            enabled.insert(name.to_lowercase());
        }
    }
    Ok(enabled)
}

/// Maps to: CC `utils/plugins/pluginAutoupdate.ts:108-138#updatePlugin`.
async fn update_plugin(plugin_id: &str, installations: &[Value]) -> Option<String> {
    let mut was_updated = false;
    for installation in installations {
        let result = async {
            let scope: PluginScope = serde_json::from_value(installation["scope"].clone())?;
            #[cfg(test)]
            if let Ok(fixture) = AUTOUPDATE_TEST_IMPORTS.try_with(Clone::clone) {
                fixture
                    .calls
                    .lock()
                    .unwrap()
                    .push((plugin_id.to_owned(), scope));
                tokio::task::yield_now().await;
                if plugin_id.starts_with("error@") {
                    anyhow::bail!("fixture");
                }
                return Ok(
                    crate::services::plugins::plugin_operations::PluginUpdateResult {
                        success: true,
                        message: String::new(),
                        plugin_id: Some(plugin_id.into()),
                        old_version: Some("1".into()),
                        new_version: Some("2".into()),
                        already_up_to_date: Some(plugin_id.starts_with("already@")),
                        scope: Some(scope),
                    },
                );
            }
            crate::services::plugins::plugin_operations::update_plugin_op(plugin_id, scope).await
        }
        .await;
        match result {
            Ok(result) if result.success && result.already_up_to_date != Some(true) => {
                was_updated = true;
                log_for_debugging(&format!(
                    "Plugin autoupdate: updated {plugin_id} from {} to {}",
                    result.old_version.as_deref().unwrap_or("undefined"),
                    result.new_version.as_deref().unwrap_or("undefined")
                ));
            }
            Ok(result) if result.already_up_to_date != Some(true) => log_for_debugging_with_level(
                &format!(
                    "Plugin autoupdate: failed to update {plugin_id}: {}",
                    result.message
                ),
                DebugLogLevel::Warn,
            ),
            Ok(_) => {}
            Err(error) => log_for_debugging_with_level(
                &format!("Plugin autoupdate: error updating {plugin_id}: {error}"),
                DebugLogLevel::Warn,
            ),
        }
    }
    was_updated.then(|| plugin_id.to_owned())
}

/// Maps to: CC `utils/plugins/pluginAutoupdate.ts:161-200#updatePluginsForMarketplaces`.
/// A1/A3: poll all plugin futures concurrently, collect settled values in source
/// Object.keys order. Native errors are caught by updatePlugin per installation.
pub async fn update_plugins_for_marketplaces(marketplace_names: &HashSet<String>) -> Vec<String> {
    #[cfg(not(test))]
    let installed_plugins = load_installed_plugins_from_disk();
    #[cfg(test)]
    let installed_plugins = AUTOUPDATE_TEST_IMPORTS
        .try_with(|fixture| fixture.installed.clone())
        .unwrap_or_else(|_| load_installed_plugins_from_disk());
    let Some(plugins) = installed_plugins["plugins"].as_object() else {
        return Vec::new();
    };
    futures::future::join_all(
        crate::utils::process_env::ecmascript_object_entries(plugins)
            .into_iter()
            .map(|(plugin_id, all_installations)| async move {
                let parsed = parse_plugin_identifier(plugin_id);
                let marketplace = parsed.marketplace.filter(|name| !name.is_empty())?;
                if !marketplace_names.contains(&marketplace.to_lowercase()) {
                    return None;
                }
                let all_installations = all_installations.as_array()?;
                if all_installations.is_empty() {
                    return None;
                }
                let relevant: Vec<_> = all_installations
                    .iter()
                    .filter(|value| is_installation_relevant_to_current_project(value))
                    .cloned()
                    .collect();
                if relevant.is_empty() {
                    return None;
                }
                update_plugin(plugin_id, &relevant).await
            }),
    )
    .await
    .into_iter()
    .flatten()
    .collect()
}

/// Maps to: CC `updatePlugins(autoUpdateEnabledMarketplaces)`.
async fn update_plugins(auto_update_enabled_marketplaces: &HashSet<String>) -> Vec<String> {
    update_plugins_for_marketplaces(auto_update_enabled_marketplaces).await
}

/// Maps to: CC `autoUpdateMarketplacesAndPluginsInBackground()`: refreshes
/// the autoUpdate marketplaces (git pull or re-download) concurrently, then
/// updates the installed plugins from them and hands the updated ids to the
/// registered callback, or keeps them for it. Started detached on the
/// process runtime, as CC's `void (async () => …)()`.
pub fn auto_update_marketplaces_and_plugins_in_background() {
    let Some(runtime) = crate::utils::process_runtime::runtime_handle_for_detached_work() else {
        crate::utils::log::log_error(crate::utils::log::LogError::new(
            "Process runtime unavailable for plugin autoupdate".to_string(),
        ));
        return;
    };
    runtime.spawn(async {
        if crate::utils::config::should_skip_plugin_autoupdate() {
            log_for_debugging("Plugin autoupdate: skipped (auto-updater disabled)");
            return;
        }

        let attempt = async {
            let auto_update_enabled_marketplaces = get_auto_update_enabled_marketplaces().await?;
            if auto_update_enabled_marketplaces.is_empty() {
                return anyhow::Ok(());
            }

            // Refresh only the marketplaces with autoUpdate enabled. Each
            // failure is caught and logged here, so CC's count of rejected
            // refreshes that follows is always zero and is not ported.
            futures::future::join_all(auto_update_enabled_marketplaces.iter().map(
                |name| async move {
                    if let Err(error) =
                        super::marketplace_manager::refresh_marketplace(name, None, true).await
                    {
                        log_for_debugging_with_level(
                            &format!(
                                "Plugin autoupdate: failed to refresh marketplace {name}: {error}"
                            ),
                            DebugLogLevel::Warn,
                        );
                    }
                },
            ))
            .await;

            log_for_debugging("Plugin autoupdate: checking installed plugins");
            let updated_plugins = update_plugins(&auto_update_enabled_marketplaces).await;

            if !updated_plugins.is_empty() {
                let callback = PLUGIN_UPDATE_CALLBACK
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                match callback {
                    // The callback is registered: invoke it now.
                    Some(callback) => callback(updated_plugins),
                    // Not yet registered (REPL not mounted): keep for later.
                    None => {
                        *PENDING_NOTIFICATION
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Some(updated_plugins)
                    }
                }
            }
            Ok(())
        };
        if let Err(error) = attempt.await {
            crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
        }
    });
}

// Imported I/O boundary only; tests retain the source filtering, concurrent
// polling, scope iteration, update result handling and final source-order fold.
#[cfg(test)]
#[derive(Clone)]
struct AutoUpdateTestImports {
    installed: Value,
    calls: std::sync::Arc<std::sync::Mutex<Vec<(String, PluginScope)>>>,
}
#[cfg(test)]
tokio::task_local! {static AUTOUPDATE_TEST_IMPORTS:AutoUpdateTestImports;}
