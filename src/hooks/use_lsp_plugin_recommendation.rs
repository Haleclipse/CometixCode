//! Maps to: CC `hooks/useLspPluginRecommendation.tsx`: recommends an LSP
//! plugin when a file is edited whose extension one serves, its language
//! server binary is already installed, the plugin is not, and
//! recommendations are not turned off. Once per session.
//!
//! `trackedFiles` is a `BTreeSet` here (`FileHistoryState`), so several files
//! new in one update are checked in path order rather than CC's `Set`
//! insertion order.

use crate::components::lsp_recommendation::LspRecommendationResponse;
use crate::hooks::use_plugin_recommendation_base::{
    install_plugin_and_notify, use_plugin_recommendation_base,
};
use crate::utils::debug::log_for_debugging;
use iocraft::prelude::*;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Maps to: CC `useLspPluginRecommendation.tsx:39-41` `TIMEOUT_THRESHOLD_MS`:
/// the menu auto-dismisses at 30s, so a `no` past 28s is taken for a timeout
/// rather than a choice.
const TIMEOUT_THRESHOLD: Duration = Duration::from_millis(28_000);

/// Maps to: CC `:43-49` `LspRecommendationState` (its non-null branch).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspRecommendationState {
    pub plugin_id: String,
    pub plugin_name: String,
    pub plugin_description: Option<String>,
    pub file_extension: String,
    /// CC `shownAt: Date.now()`, for timeout detection.
    pub shown_at: Instant,
}

/// Maps to: CC `:51-54` `UseLspPluginRecommendationResult`.
pub struct UseLspPluginRecommendationResult {
    pub recommendation: Option<LspRecommendationState>,
    pub handle_response: Arc<dyn Fn(LspRecommendationResponse) + Send + Sync>,
}

/// Maps to: CC `:56-179` `useLspPluginRecommendation()`. The selector takes
/// the whole `fileHistory` (CC subscribes to `trackedFiles` alone), so the
/// REPL also re-renders on snapshots; the effect still runs only when the
/// tracked files change.
pub fn use_lsp_plugin_recommendation(hooks: &mut Hooks) -> UseLspPluginRecommendationResult {
    let file_history =
        crate::state::app_state::use_app_state(hooks, |state| Arc::clone(&state.file_history));
    let notifications = crate::context::notifications::use_notifications(hooks);
    let checked_files = hooks.use_ref(HashSet::<String>::new);
    let base = use_plugin_recommendation_base::<LspRecommendationState>(hooks);
    let recommendation = base.recommendation.read().clone();

    // CC `:63-98` `useEffect(..., [trackedFiles, tryResolve])`; `tryResolve`'s
    // identity follows `recommendation`.
    let deps = (&file_history.tracked_files, recommendation.is_some());
    hooks.use_effect(
        {
            let mut base = base.clone();
            let file_history = Arc::clone(&file_history);
            let mut checked_files = checked_files;
            move || {
                base.try_resolve(move || {
                    let new_files =
                        (!crate::bootstrap::state::has_shown_lsp_recommendation_this_session())
                            .then(|| {
                                let mut checked = checked_files.write();
                                file_history
                                    .tracked_files
                                    .iter()
                                    .filter(|file| checked.insert((*file).clone()))
                                    .cloned()
                                    .collect::<Vec<_>>()
                            });
                    async move {
                        for file_path in new_files? {
                            // CC's per-file `try/catch(logError)`: this port's
                            // lookup logs its own failures and returns empty.
                            let matches =
                                crate::utils::plugins::lsp_recommendation::get_matching_lsp_plugins(
                                    &file_path,
                                )
                                .await;
                            // Official plugins come first.
                            if let Some(found) = matches.into_iter().next() {
                                log_for_debugging(&format!(
                                    "[useLspPluginRecommendation] Found match: {} for {file_path}",
                                    found.plugin_name
                                ));
                                crate::bootstrap::state::set_lsp_recommendation_shown_this_session(
                                    true,
                                );
                                return Some(LspRecommendationState {
                                    plugin_id: found.plugin_id,
                                    plugin_name: found.plugin_name,
                                    plugin_description: found.description,
                                    file_extension: crate::utils::fs_operations::native::extname(
                                        std::path::Path::new(&file_path),
                                    )
                                    .to_string_lossy()
                                    .into_owned(),
                                    shown_at: Instant::now(),
                                });
                            }
                        }
                        None
                    }
                });
            }
        },
        deps,
    );

    // CC `:100-176` `handleResponse`.
    let handle_response: Arc<dyn Fn(LspRecommendationResponse) + Send + Sync> = Arc::new({
        let recommendation = recommendation.clone();
        let base = base.clone();
        move |response| {
            let Some(recommendation) = recommendation.as_ref() else {
                return;
            };
            log_for_debugging(&format!(
                "[useLspPluginRecommendation] User response: {} for {}",
                response.value(),
                recommendation.plugin_name
            ));
            match response {
                LspRecommendationResponse::Yes => {
                    install_lsp_plugin(
                        recommendation.plugin_id.clone(),
                        recommendation.plugin_name.clone(),
                        notifications.clone(),
                    );
                }
                LspRecommendationResponse::No => {
                    let elapsed = recommendation.shown_at.elapsed();
                    if elapsed >= TIMEOUT_THRESHOLD {
                        log_for_debugging(&format!(
                            "[useLspPluginRecommendation] Timeout detected ({}ms), incrementing ignored count",
                            elapsed.as_millis()
                        ));
                        crate::utils::plugins::lsp_recommendation::increment_ignored_count();
                    }
                }
                LspRecommendationResponse::Never => {
                    crate::utils::plugins::lsp_recommendation::add_to_never_suggest(
                        &recommendation.plugin_id,
                    );
                }
                LspRecommendationResponse::Disable => {
                    // `saveGlobalConfig` returns `current` unchanged when it is
                    // already disabled; an unchanged config is not written.
                    let _ = crate::utils::config::save_global_config(|current| {
                        current.lsp_recommendation_disabled = Some(true);
                    });
                }
            }
            base.clone().clear_recommendation();
        }
    });

    UseLspPluginRecommendationResult {
        recommendation,
        handle_response,
    }
}

/// Maps to: CC `useLspPluginRecommendation.tsx:111-148` `case 'yes'`: the
/// `installPluginAndNotify(pluginId, pluginName, 'lsp-plugin', ...)` call
/// and its install callback.
fn install_lsp_plugin(
    plugin_id: String,
    plugin_name: String,
    mut notifications: crate::context::notifications::NotificationsWriter,
) {
    let spawn_result = install_plugin_and_notify(
        plugin_id.clone(),
        plugin_name.clone(),
        "lsp-plugin",
        notifications.clone(),
        move |plugin_data| async move {
            log_for_debugging(&format!(
                "[useLspPluginRecommendation] Installing plugin: {plugin_id}"
            ));
            let local_source_path = match plugin_data.entry["source"].as_str() {
                Some(source) => {
                    // Node `path.join` rejects a non-string segment.
                    let location = plugin_data
                        .marketplace_install_location
                        .as_ref()
                        .and_then(serde_json::Value::as_str)
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "The \"path\" argument must be of type string. Received undefined"
                            )
                        })?;
                    Some(crate::utils::plugins::plugin_loader::node_path_join(
                        std::path::Path::new(location),
                        source,
                    ))
                }
                None => None,
            };
            crate::utils::plugins::plugin_installation_helpers::cache_and_register_plugin(
                &plugin_id,
                &plugin_data.entry,
                crate::utils::plugins::schemas::PluginScope::User,
                // projectPath - not needed for user scope
                None,
                local_source_path.as_deref(),
            )
            .await?;
            // Enable in user settings so it loads on restart.
            let mut enabled_plugins = crate::utils::settings::get_settings_for_source(
                crate::utils::settings::SettingSource::User,
            )
            .and_then(|settings| settings.enabled_plugins)
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default();
            enabled_plugins.insert(plugin_id.clone(), serde_json::Value::Bool(true));
            // CC ignores `updateSettingsForSource`'s `{ error }` result.
            let _ = crate::utils::settings::update_settings_for_source(
                crate::utils::settings::SettingSource::User,
                &serde_json::Map::from_iter([(
                    "enabledPlugins".to_string(),
                    serde_json::Value::Object(enabled_plugins),
                )]),
            );
            log_for_debugging(&format!(
                "[useLspPluginRecommendation] Plugin installed: {plugin_id}"
            ));
            Ok(())
        },
    );
    // Rust-only: the worker thread could not start, so the helper's own
    // failure notification never runs.
    if let Err(error) = spawn_result {
        log_for_debugging(&format!(
            "LSP plugin installer thread could not start: {error}"
        ));
        notifications.add_notification(
            crate::context::notifications::Notification::text(
                "lsp-plugin-install-failed",
                format!("Failed to install {plugin_name}"),
                crate::context::notifications::NotificationPriority::Immediate,
            )
            .with_color(crate::context::notifications::NotificationColor::Error)
            .with_timeout_ms(5_000),
        );
    }
}
