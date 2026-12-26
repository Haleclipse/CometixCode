//! Maps to: CC `utils/plugins/headlessPluginInstall.ts`: the headless
//! counterpart of `performBackgroundPluginInstallations`, without AppState —
//! seed marketplaces, the declared marketplaces reconciled, the zip cache
//! kept in sync, delisted plugins uninstalled.

use super::reconciler::{ReconcileOptions, ReconcileProgressEvent, reconcile_marketplaces};
use crate::utils::debug::log_for_debugging;

/// Maps to: CC `headlessPluginInstall.ts:43-174` `installPluginsForHeadless()`:
/// whether plugins changed (the caller then refreshes plugin state and MCP).
/// The seed registration and the zip cache directories come before CC's
/// try, so their failures are this function's `Err` and send no metrics;
/// everything after is logged and answers `false`, and the metrics event is
/// sent either way, as CC's finally.
pub async fn install_plugins_for_headless() -> anyhow::Result<bool> {
    let zip_cache_mode = super::zip_cache::is_plugin_zip_cache_enabled();
    log_for_debugging(&format!(
        "installPluginsForHeadless: starting{}",
        if zip_cache_mode {
            " (zip cache mode)"
        } else {
            ""
        }
    ));

    // Register seed marketplaces (CLAUDE_CODE_PLUGIN_SEED_DIR) before
    // diffing, or the missing-marketplace diff would clone them. If that
    // changed state, clear caches so the early plugin-load pass doesn't keep
    // stale "marketplace not found" results.
    let seed_changed = super::marketplace_manager::register_seed_marketplaces().await?;
    if seed_changed {
        super::marketplace_manager::clear_marketplaces_cache();
        super::plugin_loader::clear_plugin_cache(Some(
            "headlessPluginInstall: seed marketplaces registered",
        ));
    }

    // Ensure the zip cache directory structure exists.
    if zip_cache_mode {
        let fs = crate::utils::fs_operations::get_fs_implementation();
        fs.mkdir(&super::zip_cache::get_zip_cache_marketplaces_dir()?, None)
            .await?;
        fs.mkdir(&super::zip_cache::get_zip_cache_plugins_dir()?, None)
            .await?;
    }

    // Declared includes the implicit claude-plugins-official entry when an
    // enabled plugin references it, so the official marketplace goes through
    // the same reconciler path (and composes with the seed directory).
    let declared_count = super::marketplace_manager::get_declared_marketplaces().len();

    let mut marketplaces_installed = 0usize;
    let mut delisted_count = 0usize;

    // From seedChanged, so the caller refreshes plugin state when the seed
    // registration added marketplaces.
    let mut plugins_changed = seed_changed;

    let attempt = async {
        if declared_count == 0 {
            log_for_debugging("installPluginsForHeadless: no marketplaces declared");
        } else {
            // Reconcile declared marketplaces with the materialized state.
            // Zip cache: skip unsupported source types. CC times this with
            // withDiagnosticsTiming (utils/diagLogs.ts), which has no port.
            let skip = |_name: &str, source: &serde_json::Value| {
                !super::zip_cache::is_marketplace_source_supported_by_zip_cache(source)
            };
            let on_progress = |event: ReconcileProgressEvent| match event {
                ReconcileProgressEvent::Installed { name, .. } => log_for_debugging(&format!(
                    "installPluginsForHeadless: installed marketplace {name}"
                )),
                ReconcileProgressEvent::Failed { name, error } => log_for_debugging(&format!(
                    "installPluginsForHeadless: failed to install marketplace {name}: {error}"
                )),
                ReconcileProgressEvent::Installing { .. } => {}
            };
            let reconcile_result = reconcile_marketplaces(ReconcileOptions {
                skip: if zip_cache_mode { Some(&skip) } else { None },
                on_progress: Some(&on_progress),
            })
            .await;

            if !reconcile_result.skipped.is_empty() {
                log_for_debugging(&format!(
                    "installPluginsForHeadless: skipped {} marketplace(s) unsupported by zip cache: {}",
                    reconcile_result.skipped.len(),
                    reconcile_result.skipped.join(", ")
                ));
            }

            let marketplaces_changed =
                reconcile_result.installed.len() + reconcile_result.updated.len();

            // Clear caches so newly installed marketplace plugins are
            // discoverable; the caller's refresh caches any missing plugin.
            if marketplaces_changed > 0 {
                super::marketplace_manager::clear_marketplaces_cache();
                super::plugin_loader::clear_plugin_cache(Some(
                    "headlessPluginInstall: marketplaces reconciled",
                ));
                plugins_changed = true;
            }

            marketplaces_installed = marketplaces_changed;
        }

        // Zip cache: save marketplace JSONs for offline access, even in a
        // steady state, for data cloned in a previous run.
        if zip_cache_mode {
            super::zip_cache_adapters::sync_marketplaces_to_zip_cache().await?;
        }

        // Delisting enforcement.
        let newly_delisted = super::plugin_blocklist::detect_and_uninstall_delisted_plugins().await;
        delisted_count = newly_delisted.len();
        if !newly_delisted.is_empty() {
            plugins_changed = true;
        }

        if plugins_changed {
            super::plugin_loader::clear_plugin_cache(Some(
                "headlessPluginInstall: plugins changed",
            ));
        }

        // Zip cache: register session cleanup for extracted plugin temp dirs.
        if zip_cache_mode {
            let _ = crate::utils::cleanup_registry::register_cleanup(|| async {
                super::zip_cache::cleanup_session_plugin_cache().await
            });
        }

        anyhow::Ok(plugins_changed)
    };
    let result = match attempt.await {
        Ok(changed) => changed,
        Err(error) => {
            crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            false
        }
    };
    // CC's finally.
    crate::services::analytics::log_event(
        "tengu_headless_plugin_install",
        serde_json::json!({
            "marketplaces_installed": marketplaces_installed,
            "delisted_count": delisted_count,
        }),
    );
    Ok(result)
}
