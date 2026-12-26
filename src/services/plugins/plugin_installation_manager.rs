//! Maps to: CC `services/plugins/PluginInstallationManager.ts`: installs the
//! marketplaces declared in trusted settings in the background, without
//! blocking startup, reporting progress through AppState.

use crate::state::store::{AppStore, UpdateDecision};
use crate::utils::debug::{DebugLogLevel, log_for_debugging, log_for_debugging_with_level};
use crate::utils::plugins::reconciler::{
    ReconcileOptions, ReconcileProgressEvent, diff_marketplaces, reconcile_marketplaces,
};
use std::sync::Arc;

/// Maps to: CC `PluginInstallationManager.ts:30-48`
/// `updateMarketplaceStatus(setAppState, name, status, error)`.
fn update_marketplace_status(store: &AppStore, name: &str, status: &str, error: Option<String>) {
    store.set_state(|previous| {
        let mut next = (**previous).clone();
        let plugins = Arc::make_mut(&mut next.plugins);
        for marketplace in &mut plugins.installation_status.marketplaces {
            if marketplace.name == name {
                marketplace.status = status.to_string();
                marketplace.error = error.clone();
            }
        }
        UpdateDecision::Replace {
            next: Arc::new(next),
            result: (),
        }
    });
}

/// Maps to: CC `:60-184` `performBackgroundPluginInstallations(setAppState)`: a thin
/// wrapper around `reconcileMarketplaces` that maps its progress onto
/// AppState. After reconciling, new installs auto-refresh the plugins;
/// updates alone set `needsRefresh` for `/reload-plugins`.
pub async fn perform_background_plugin_installations(store: &AppStore) {
    log_for_debugging("performBackgroundPluginInstallations called");

    let attempt = async {
        // The diff up front gives the initial UI status (pending spinners).
        let declared = crate::utils::plugins::marketplace_manager::get_declared_marketplaces();
        let materialized =
            crate::utils::plugins::marketplace_manager::load_known_marketplaces_config()
                .await
                .unwrap_or_default();
        let diff = diff_marketplaces(&declared, &materialized, None);
        let pending_names = diff
            .missing
            .iter()
            .cloned()
            .chain(diff.source_changed.iter().map(|change| change.name.clone()))
            .collect::<Vec<_>>();

        // No per-plugin pending status: plugin load is fast; the marketplace
        // clone is the slow part worth showing progress for.
        store.set_state(|previous| {
            let mut next = (**previous).clone();
            Arc::make_mut(&mut next.plugins).installation_status =
                crate::state::app_state_store::PluginInstallationStatus {
                    marketplaces: pending_names
                        .iter()
                        .map(
                            |name| crate::state::app_state_store::MarketplaceInstallationStatus {
                                name: name.clone(),
                                status: "pending".to_string(),
                                error: None,
                            },
                        )
                        .collect(),
                    plugins: Vec::new(),
                };
            UpdateDecision::Replace {
                next: Arc::new(next),
                result: (),
            }
        });

        if pending_names.is_empty() {
            return anyhow::Ok(());
        }

        log_for_debugging(&format!(
            "Installing {} marketplace(s) in background",
            pending_names.len()
        ));

        let on_progress = |event: ReconcileProgressEvent| match event {
            ReconcileProgressEvent::Installing { name, .. } => {
                update_marketplace_status(store, &name, "installing", None)
            }
            ReconcileProgressEvent::Installed { name, .. } => {
                update_marketplace_status(store, &name, "installed", None)
            }
            ReconcileProgressEvent::Failed { name, error } => {
                update_marketplace_status(store, &name, "failed", Some(error))
            }
        };
        let result = reconcile_marketplaces(ReconcileOptions {
            skip: None,
            on_progress: Some(&on_progress),
        })
        .await;

        // CC also sends these metrics to logForDiagnosticsNoPII
        // (utils/diagLogs.ts), which has no port.
        crate::services::analytics::log_event(
            "tengu_marketplace_background_install",
            serde_json::json!({
                "installed_count": result.installed.len(),
                "updated_count": result.updated.len(),
                "failed_count": result.failed.len(),
                "up_to_date_count": result.up_to_date.len(),
            }),
        );

        if !result.installed.is_empty() {
            // New marketplaces: auto-refresh plugins, fixing "Plugin not
            // found in marketplace" from the initial cache-only load.
            // refreshActivePlugins clears all caches, reloads plugins and
            // bumps pluginReconnectKey so MCP connections are re-established.
            crate::utils::plugins::marketplace_manager::clear_marketplaces_cache();
            log_for_debugging(&format!(
                "Auto-refreshing plugins after {} new marketplace(s) installed",
                result.installed.len()
            ));
            if let Err(refresh_error) =
                crate::utils::plugins::refresh::refresh_active_plugins(store).await
            {
                // Fall back to the needsRefresh notification so the user can
                // run /reload-plugins to recover.
                crate::utils::log::log_error(crate::utils::log::LogError::new(
                    refresh_error.to_string(),
                ));
                log_for_debugging_with_level(
                    &format!(
                        "Auto-refresh failed, falling back to needsRefresh: {}",
                        crate::utils::errors::js_error_string(&refresh_error)
                    ),
                    DebugLogLevel::Warn,
                );
                crate::utils::plugins::plugin_loader::clear_plugin_cache(Some(
                    "performBackgroundPluginInstallations: auto-refresh failed",
                ));
                store.set_state(|previous| {
                    if previous.plugins.needs_refresh {
                        return UpdateDecision::Same(());
                    }
                    let mut next = (**previous).clone();
                    Arc::make_mut(&mut next.plugins).needs_refresh = true;
                    UpdateDecision::Replace {
                        next: Arc::new(next),
                        result: (),
                    }
                });
            }
        } else if !result.updated.is_empty() {
            // Existing marketplaces updated: the user chooses when to apply
            // them with /reload-plugins.
            crate::utils::plugins::marketplace_manager::clear_marketplaces_cache();
            crate::utils::plugins::plugin_loader::clear_plugin_cache(Some(
                "performBackgroundPluginInstallations: marketplaces reconciled",
            ));
            store.set_state(|previous| {
                if previous.plugins.needs_refresh {
                    return UpdateDecision::Same(());
                }
                let mut next = (**previous).clone();
                Arc::make_mut(&mut next.plugins).needs_refresh = true;
                UpdateDecision::Replace {
                    next: Arc::new(next),
                    result: (),
                }
            });
        }
        Ok(())
    };
    if let Err(error) = attempt.await {
        crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
    }
}
