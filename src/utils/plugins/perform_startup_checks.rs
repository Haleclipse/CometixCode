//! Maps to: CC `utils/plugins/performStartupChecks.tsx`: once the folder is
//! trusted, registers seed marketplaces and starts the background
//! installation of marketplaces declared in trusted settings.
//!
//! SECURITY (CC's note): only called from the REPL after the trust dialog,
//! so a repository cannot install plugins without the user's consent.

use crate::state::store::{AppStore, UpdateDecision};
use crate::utils::debug::log_for_debugging;
use std::sync::Arc;

/// Maps to: CC `performStartupChecks.tsx:28-77` `performStartupChecks(setAppState)`.
pub async fn perform_startup_checks(store: &AppStore) {
    log_for_debugging("performStartupChecks called");

    // Check if the current directory has been trusted.
    if !crate::utils::config::check_has_trust_dialog_accepted() {
        log_for_debugging(
            "Trust not accepted for current directory - skipping plugin installations",
        );
        return;
    }

    let attempt = async {
        log_for_debugging("Starting background plugin installations");

        // Register seed marketplaces (CLAUDE_CODE_PLUGIN_SEED_DIR) before
        // diffing, or the background install would see them as missing and
        // clone them. If registration changed state, clear the caches so
        // earlier plugin-load passes don't keep stale "marketplace not
        // found" results, and set needsRefresh so the user is told to run
        // /reload-plugins.
        let seed_changed = super::marketplace_manager::register_seed_marketplaces().await?;
        if seed_changed {
            super::marketplace_manager::clear_marketplaces_cache();
            super::plugin_loader::clear_plugin_cache(Some(
                "performStartupChecks: seed marketplaces changed",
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

        // Updates AppState as the installations progress.
        crate::services::plugins::plugin_installation_manager::perform_background_plugin_installations(
            store,
        )
        .await;
        anyhow::Ok(())
    };
    if let Err(error) = attempt.await {
        // Even if something fails here, don't block startup.
        log_for_debugging(&format!(
            "Error initiating background plugin installations: {}",
            crate::utils::errors::js_error_string(&error)
        ));
    }
}
