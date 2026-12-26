//! Maps to: CC `utils/plugins/officialMarketplaceStartupCheck.ts`: installs
//! the official Anthropic marketplace on startup for new users, after the
//! enterprise policy, git availability and previous-attempt checks, with an
//! exponential retry backoff recorded in the global config.

use super::official_marketplace::{OFFICIAL_MARKETPLACE_NAME, OFFICIAL_MARKETPLACE_SOURCE};
use crate::utils::config::GlobalConfig;
use crate::utils::debug::{DebugLogLevel, log_for_debugging, log_for_debugging_with_level};

/// Maps to: CC `officialMarketplaceStartupCheck.ts:47-51`
/// `isOfficialMarketplaceAutoInstallDisabled()`.
pub fn is_official_marketplace_auto_install_disabled() -> bool {
    crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL")
            .as_deref(),
    )
}

// Maps to: CC `:56-61` `RETRY_CONFIG`.
const MAX_ATTEMPTS: u32 = 10;
const INITIAL_DELAY_MS: u64 = 60 * 60 * 1000; // 1 hour
const BACKOFF_MULTIPLIER: f64 = 2.0;
const MAX_DELAY_MS: u64 = 7 * 24 * 60 * 60 * 1000; // 1 week

/// Maps to: CC `:66-71` `calculateNextRetryDelay(retryCount)`.
fn calculate_next_retry_delay(retry_count: u32) -> u64 {
    let delay = INITIAL_DELAY_MS as f64 * BACKOFF_MULTIPLIER.powf(f64::from(retry_count));
    delay.min(MAX_DELAY_MS as f64) as u64
}

/// Maps to: CC `:76-117` `shouldRetryInstallation(config)`.
fn should_retry_installation(config: &GlobalConfig) -> bool {
    // If never attempted, should try.
    if config.official_marketplace_auto_install_attempted != Some(true) {
        return true;
    }
    // If already installed successfully, don't retry.
    if config.official_marketplace_auto_installed == Some(true) {
        return false;
    }
    let fail_reason = config
        .official_marketplace_auto_install_fail_reason
        .as_deref();
    let retry_count = config
        .official_marketplace_auto_install_retry_count
        .unwrap_or(0);
    let next_retry_time = config.official_marketplace_auto_install_next_retry_time;
    let now = chrono::Utc::now().timestamp_millis() as u64;

    // Check if we've exceeded max attempts.
    if retry_count >= MAX_ATTEMPTS {
        return false;
    }
    // Permanent failures - don't retry.
    if fail_reason == Some("policy_blocked") {
        return false;
    }
    // Check if enough time has passed for next retry.
    if let Some(next_retry_time) = next_retry_time.filter(|time| *time != 0)
        && now < next_retry_time
    {
        return false;
    }
    // Retry for temporary failures (unknown), semi-permanent
    // (git_unavailable), and legacy state (no failReason, from before retry
    // logic existed).
    matches!(
        fail_reason,
        Some("unknown" | "git_unavailable" | "gcs_unavailable") | None
    )
}

/// Maps to: CC `:122-131` `OfficialMarketplaceCheckResult`. `reason` is CC's
/// `OfficialMarketplaceSkipReason` (`:36-42`: `already_attempted`,
/// `already_installed`, `policy_blocked`, `git_unavailable`,
/// `gcs_unavailable`, `unknown`), or a stored fail reason as read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OfficialMarketplaceCheckResult {
    pub installed: bool,
    pub skipped: bool,
    pub reason: Option<String>,
    pub config_save_failed: bool,
}

/// Maps to: CC `:147-439` `checkAndInstallOfficialMarketplace()`: a
/// fire-and-forget startup step that checks the previous attempt, the env
/// switch, whether the marketplace is already known, enterprise policy, then
/// tries the GCS mirror, then (if the kill switch allows) git, and records
/// the outcome in the global config.
pub async fn check_and_install_official_marketplace() -> OfficialMarketplaceCheckResult {
    let config = crate::utils::config::load_global_config();

    // Check if we should retry installation.
    if !should_retry_installation(&config) {
        let reason = config
            .official_marketplace_auto_install_fail_reason
            .clone()
            .unwrap_or_else(|| "already_attempted".to_string());
        log_for_debugging(&format!(
            "Official marketplace auto-install skipped: {reason}"
        ));
        return OfficialMarketplaceCheckResult {
            installed: false,
            skipped: true,
            reason: Some(reason),
            config_save_failed: false,
        };
    }

    let attempt = async {
        // Check if auto-install is disabled via env var.
        if is_official_marketplace_auto_install_disabled() {
            log_for_debugging("Official marketplace auto-install disabled via env var, skipping");
            crate::utils::config::save_global_config(|current| {
                current.official_marketplace_auto_install_attempted = Some(true);
                current.official_marketplace_auto_installed = Some(false);
                current.official_marketplace_auto_install_fail_reason =
                    Some("policy_blocked".to_string());
            })?;
            crate::services::analytics::log_event(
                "tengu_official_marketplace_auto_install",
                serde_json::json!({"installed": false, "skipped": true, "policy_blocked": true}),
            );
            return Ok(OfficialMarketplaceCheckResult {
                installed: false,
                skipped: true,
                reason: Some("policy_blocked".to_string()),
                config_save_failed: false,
            });
        }

        // Check if marketplace is already installed.
        let known_marketplaces =
            super::marketplace_manager::load_known_marketplaces_config().await?;
        if known_marketplaces
            .get(OFFICIAL_MARKETPLACE_NAME)
            .is_some_and(crate::utils::zod::js_to_boolean)
        {
            log_for_debugging(&format!(
                "Official marketplace '{OFFICIAL_MARKETPLACE_NAME}' already installed, skipping"
            ));
            // Mark as attempted so we don't check again.
            crate::utils::config::save_global_config(|current| {
                current.official_marketplace_auto_install_attempted = Some(true);
                current.official_marketplace_auto_installed = Some(true);
            })?;
            return Ok(OfficialMarketplaceCheckResult {
                installed: false,
                skipped: true,
                reason: Some("already_installed".to_string()),
                config_save_failed: false,
            });
        }

        // Check enterprise policy restrictions.
        if !super::marketplace_helpers::is_source_allowed_by_policy(&OFFICIAL_MARKETPLACE_SOURCE) {
            log_for_debugging("Official marketplace blocked by enterprise policy, skipping");
            crate::utils::config::save_global_config(|current| {
                current.official_marketplace_auto_install_attempted = Some(true);
                current.official_marketplace_auto_installed = Some(false);
                current.official_marketplace_auto_install_fail_reason =
                    Some("policy_blocked".to_string());
            })?;
            crate::services::analytics::log_event(
                "tengu_official_marketplace_auto_install",
                serde_json::json!({"installed": false, "skipped": true, "policy_blocked": true}),
            );
            return Ok(OfficialMarketplaceCheckResult {
                installed: false,
                skipped: true,
                reason: Some("policy_blocked".to_string()),
                config_save_failed: false,
            });
        }

        // Try the GCS mirror first: it needs no git and does not hit GitHub.
        // On success the marketplace is registered with its github source
        // (GCS is a mirror) and git is skipped entirely.
        let cache_dir = super::marketplace_manager::get_marketplaces_cache_dir();
        let install_location =
            super::plugin_loader::node_path_join(&cache_dir, OFFICIAL_MARKETPLACE_NAME);
        let gcs_sha = super::official_marketplace_gcs::fetch_official_marketplace_from_gcs(
            &install_location,
            &cache_dir,
        )
        .await;
        if gcs_sha.is_some() {
            let mut known = super::marketplace_manager::load_known_marketplaces_config().await?;
            known.insert(
                OFFICIAL_MARKETPLACE_NAME.to_string(),
                serde_json::json!({
                    "source": *OFFICIAL_MARKETPLACE_SOURCE,
                    "installLocation": install_location.to_string_lossy(),
                    "lastUpdated": chrono::Utc::now()
                        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                }),
            );
            super::marketplace_manager::save_known_marketplaces_config(known).await?;

            crate::utils::config::save_global_config(|current| {
                current.official_marketplace_auto_install_attempted = Some(true);
                current.official_marketplace_auto_installed = Some(true);
                current.official_marketplace_auto_install_fail_reason = None;
                current.official_marketplace_auto_install_retry_count = None;
                current.official_marketplace_auto_install_last_attempt_time = None;
                current.official_marketplace_auto_install_next_retry_time = None;
            })?;
            crate::services::analytics::log_event(
                "tengu_official_marketplace_auto_install",
                serde_json::json!({"installed": true, "skipped": false, "via_gcs": true}),
            );
            return Ok(OfficialMarketplaceCheckResult {
                installed: true,
                skipped: false,
                reason: None,
                config_save_failed: false,
            });
        }
        // GCS failed (404 until the backend writes it, or network). Fall
        // through to git only if the kill switch allows, the same gate as
        // refreshMarketplace's.
        if !crate::services::analytics::growthbook::get_feature_value_cached_may_be_stale(
            "tengu_plugin_official_mkt_git_fallback",
            true,
        ) {
            log_for_debugging(
                "Official marketplace GCS failed; git fallback disabled by flag — skipping install",
            );
            // Transient GCS failures retry with exponential backoff.
            let retry_count = config
                .official_marketplace_auto_install_retry_count
                .unwrap_or(0)
                + 1;
            let now = chrono::Utc::now().timestamp_millis() as u64;
            let next_retry_time = now + calculate_next_retry_delay(retry_count);
            crate::utils::config::save_global_config(|current| {
                current.official_marketplace_auto_install_attempted = Some(true);
                current.official_marketplace_auto_installed = Some(false);
                current.official_marketplace_auto_install_fail_reason =
                    Some("gcs_unavailable".to_string());
                current.official_marketplace_auto_install_retry_count = Some(retry_count);
                current.official_marketplace_auto_install_last_attempt_time = Some(now);
                current.official_marketplace_auto_install_next_retry_time = Some(next_retry_time);
            })?;
            crate::services::analytics::log_event(
                "tengu_official_marketplace_auto_install",
                serde_json::json!({
                    "installed": false,
                    "skipped": true,
                    "gcs_unavailable": true,
                    "retry_count": retry_count,
                }),
            );
            return Ok(OfficialMarketplaceCheckResult {
                installed: false,
                skipped: true,
                reason: Some("gcs_unavailable".to_string()),
                config_save_failed: false,
            });
        }

        // Check git availability.
        if !super::git_availability::check_git_available().await {
            log_for_debugging("Git not available, skipping official marketplace auto-install");
            let retry_count = config
                .official_marketplace_auto_install_retry_count
                .unwrap_or(0)
                + 1;
            let now = chrono::Utc::now().timestamp_millis() as u64;
            let next_retry_time = now + calculate_next_retry_delay(retry_count);

            let mut config_save_failed = false;
            if let Err(save_error) = crate::utils::config::save_global_config(|current| {
                current.official_marketplace_auto_install_attempted = Some(true);
                current.official_marketplace_auto_installed = Some(false);
                current.official_marketplace_auto_install_fail_reason =
                    Some("git_unavailable".to_string());
                current.official_marketplace_auto_install_retry_count = Some(retry_count);
                current.official_marketplace_auto_install_last_attempt_time = Some(now);
                current.official_marketplace_auto_install_next_retry_time = Some(next_retry_time);
            }) {
                config_save_failed = true;
                crate::utils::log::log_error(crate::utils::log::LogError::new(
                    save_error.to_string(),
                ));
                log_for_debugging_with_level(
                    &format!(
                        "Failed to save marketplace auto-install git_unavailable state: {}",
                        crate::utils::errors::js_error_string(&save_error)
                    ),
                    DebugLogLevel::Error,
                );
            }
            crate::services::analytics::log_event(
                "tengu_official_marketplace_auto_install",
                serde_json::json!({
                    "installed": false,
                    "skipped": true,
                    "git_unavailable": true,
                    "retry_count": retry_count,
                }),
            );
            return Ok(OfficialMarketplaceCheckResult {
                installed: false,
                skipped: true,
                reason: Some("git_unavailable".to_string()),
                config_save_failed,
            });
        }

        // Attempt installation.
        log_for_debugging("Attempting to auto-install official marketplace");
        super::marketplace_manager::add_marketplace_source(&OFFICIAL_MARKETPLACE_SOURCE, None)
            .await?;

        // Success.
        log_for_debugging("Successfully auto-installed official marketplace");
        let previous_retry_count = config
            .official_marketplace_auto_install_retry_count
            .unwrap_or(0);
        crate::utils::config::save_global_config(|current| {
            current.official_marketplace_auto_install_attempted = Some(true);
            current.official_marketplace_auto_installed = Some(true);
            // Clear retry metadata on success.
            current.official_marketplace_auto_install_fail_reason = None;
            current.official_marketplace_auto_install_retry_count = None;
            current.official_marketplace_auto_install_last_attempt_time = None;
            current.official_marketplace_auto_install_next_retry_time = None;
        })?;
        crate::services::analytics::log_event(
            "tengu_official_marketplace_auto_install",
            serde_json::json!({
                "installed": true,
                "skipped": false,
                "retry_count": previous_retry_count,
            }),
        );
        anyhow::Ok(OfficialMarketplaceCheckResult {
            installed: true,
            skipped: false,
            reason: None,
            config_save_failed: false,
        })
    };

    let error = match attempt.await {
        Ok(result) => return result,
        Err(error) => error,
    };
    // Handle installation failure.
    let error_message = error.to_string();

    // On macOS, /usr/bin/git is an xcrun shim that always exists on PATH, so
    // checkGitAvailable() (only `which git`) passes even without the Xcode
    // CLT; the shim then fails at clone time. Poison the memoized
    // availability check so other git callers this session skip cleanly,
    // and record no attempt state: the next startup tries fresh.
    if error_message.contains("xcrun: error:") {
        super::git_availability::mark_git_unavailable();
        log_for_debugging(
            "Official marketplace auto-install: git is a non-functional macOS xcrun shim, treating as git_unavailable",
        );
        crate::services::analytics::log_event(
            "tengu_official_marketplace_auto_install",
            serde_json::json!({
                "installed": false,
                "skipped": true,
                "git_unavailable": true,
                "macos_xcrun_shim": true,
            }),
        );
        return OfficialMarketplaceCheckResult {
            installed: false,
            skipped: true,
            reason: Some("git_unavailable".to_string()),
            config_save_failed: false,
        };
    }

    log_for_debugging_with_level(
        &format!("Failed to auto-install official marketplace: {error_message}"),
        DebugLogLevel::Error,
    );
    crate::utils::log::log_error(crate::utils::log::LogError::new(error_message));

    let retry_count = config
        .official_marketplace_auto_install_retry_count
        .unwrap_or(0)
        + 1;
    let now = chrono::Utc::now().timestamp_millis() as u64;
    let next_retry_time = now + calculate_next_retry_delay(retry_count);

    let mut config_save_failed = false;
    if let Err(save_error) = crate::utils::config::save_global_config(|current| {
        current.official_marketplace_auto_install_attempted = Some(true);
        current.official_marketplace_auto_installed = Some(false);
        current.official_marketplace_auto_install_fail_reason = Some("unknown".to_string());
        current.official_marketplace_auto_install_retry_count = Some(retry_count);
        current.official_marketplace_auto_install_last_attempt_time = Some(now);
        current.official_marketplace_auto_install_next_retry_time = Some(next_retry_time);
    }) {
        config_save_failed = true;
        crate::utils::log::log_error(crate::utils::log::LogError::new(save_error.to_string()));
        log_for_debugging_with_level(
            &format!(
                "Failed to save marketplace auto-install failure state: {}",
                crate::utils::errors::js_error_string(&save_error)
            ),
            DebugLogLevel::Error,
        );
        // Still return the failure result even if the config save failed.
    }
    crate::services::analytics::log_event(
        "tengu_official_marketplace_auto_install",
        serde_json::json!({
            "installed": false,
            "skipped": true,
            "failed": true,
            "retry_count": retry_count,
        }),
    );
    OfficialMarketplaceCheckResult {
        installed: false,
        skipped: true,
        reason: Some("unknown".to_string()),
        config_save_failed,
    }
}
