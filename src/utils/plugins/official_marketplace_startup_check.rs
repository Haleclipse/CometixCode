//! Maps to: CC `utils/plugins/officialMarketplaceStartupCheck.ts`: installs
//! the official Anthropic marketplace on startup for new users, after the
//! enterprise policy, git availability and previous-attempt checks, with an
//! exponential retry backoff recorded in the global config.

use super::official_marketplace::{OFFICIAL_MARKETPLACE_NAME, OFFICIAL_MARKETPLACE_SOURCE};
use crate::utils::config::GlobalConfig;
use crate::utils::debug::{DebugLogLevel, log_for_debugging, log_for_debugging_with_level};

/// Maps to: CC `isOfficialMarketplaceAutoInstallDisabled()`.
pub fn is_official_marketplace_auto_install_disabled() -> bool {
    crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL")
            .as_deref(),
    )
}

/// Maps to: CC `RETRY_CONFIG`.
const MAX_ATTEMPTS: u32 = 10;
const INITIAL_DELAY_MS: u64 = 60 * 60 * 1000;
const BACKOFF_MULTIPLIER: f64 = 2.0;
const MAX_DELAY_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// Maps to: CC `calculateNextRetryDelay(retryCount)`.
fn calculate_next_retry_delay(retry_count: u32) -> u64 {
    let delay = INITIAL_DELAY_MS as f64 * BACKOFF_MULTIPLIER.powf(f64::from(retry_count));
    delay.min(MAX_DELAY_MS as f64) as u64
}

/// CC `Date.now()`.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// Maps to: CC `shouldRetryInstallation(config)`.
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
    let now = now_ms();

    if retry_count >= MAX_ATTEMPTS {
        return false;
    }
    // Permanent failures - don't retry.
    if fail_reason == Some("policy_blocked") {
        return false;
    }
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

/// Maps to: CC `OfficialMarketplaceCheckResult`. `reason` is CC's
/// `OfficialMarketplaceSkipReason` string (`already_attempted`,
/// `already_installed`, `policy_blocked`, `git_unavailable`,
/// `gcs_unavailable`, `unknown`), or a stored fail reason as read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OfficialMarketplaceCheckResult {
    pub installed: bool,
    pub skipped: bool,
    pub reason: Option<String>,
    pub config_save_failed: bool,
}

fn skipped(reason: &str) -> OfficialMarketplaceCheckResult {
    OfficialMarketplaceCheckResult {
        installed: false,
        skipped: true,
        reason: Some(reason.to_string()),
        config_save_failed: false,
    }
}

/// The retry metadata CC writes for a failed attempt.
fn record_failure(config: &mut GlobalConfig, reason: &str, retry_count: u32, now: u64) {
    config.official_marketplace_auto_install_attempted = Some(true);
    config.official_marketplace_auto_installed = Some(false);
    config.official_marketplace_auto_install_fail_reason = Some(reason.to_string());
    config.official_marketplace_auto_install_retry_count = Some(retry_count);
    config.official_marketplace_auto_install_last_attempt_time = Some(now);
    config.official_marketplace_auto_install_next_retry_time =
        Some(now + calculate_next_retry_delay(retry_count));
}

/// The success state CC writes, retry metadata cleared.
fn record_success(config: &mut GlobalConfig) {
    config.official_marketplace_auto_install_attempted = Some(true);
    config.official_marketplace_auto_installed = Some(true);
    config.official_marketplace_auto_install_fail_reason = None;
    config.official_marketplace_auto_install_retry_count = None;
    config.official_marketplace_auto_install_last_attempt_time = None;
    config.official_marketplace_auto_install_next_retry_time = None;
}

/// Maps to: CC `checkAndInstallOfficialMarketplace()`: a fire-and-forget
/// startup step that checks the previous attempt, the env switch, whether
/// the marketplace is already known, enterprise policy, then tries the GCS
/// mirror, then (if the kill switch allows) git, and records the outcome in
/// the global config.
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

    let previous_retry_count = config
        .official_marketplace_auto_install_retry_count
        .unwrap_or(0);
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
            return Ok(skipped("policy_blocked"));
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
            return Ok(skipped("already_installed"));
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
            return Ok(skipped("policy_blocked"));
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

            crate::utils::config::save_global_config(record_success)?;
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
            let retry_count = previous_retry_count + 1;
            let now = now_ms();
            crate::utils::config::save_global_config(|current| {
                record_failure(current, "gcs_unavailable", retry_count, now)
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
            return Ok(skipped("gcs_unavailable"));
        }

        // Check git availability.
        if !super::git_availability::check_git_available().await {
            log_for_debugging("Git not available, skipping official marketplace auto-install");
            let retry_count = previous_retry_count + 1;
            let now = now_ms();
            let mut config_save_failed = false;
            if let Err(save_error) = crate::utils::config::save_global_config(|current| {
                record_failure(current, "git_unavailable", retry_count, now)
            }) {
                config_save_failed = true;
                crate::utils::log::log_error(crate::utils::log::LogError::new(
                    save_error.to_string(),
                ));
                log_for_debugging_with_level(
                    &format!(
                        "Failed to save marketplace auto-install git_unavailable state: {save_error}"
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
                config_save_failed,
                ..skipped("git_unavailable")
            });
        }

        // Attempt installation.
        log_for_debugging("Attempting to auto-install official marketplace");
        super::marketplace_manager::add_marketplace_source(&OFFICIAL_MARKETPLACE_SOURCE, None)
            .await?;

        log_for_debugging("Successfully auto-installed official marketplace");
        crate::utils::config::save_global_config(record_success)?;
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
        return skipped("git_unavailable");
    }

    log_for_debugging_with_level(
        &format!("Failed to auto-install official marketplace: {error_message}"),
        DebugLogLevel::Error,
    );
    crate::utils::log::log_error(crate::utils::log::LogError::new(error_message));

    let retry_count = previous_retry_count + 1;
    let now = now_ms();
    let mut config_save_failed = false;
    if let Err(save_error) = crate::utils::config::save_global_config(|current| {
        record_failure(current, "unknown", retry_count, now)
    }) {
        config_save_failed = true;
        crate::utils::log::log_error(crate::utils::log::LogError::new(save_error.to_string()));
        log_for_debugging_with_level(
            &format!("Failed to save marketplace auto-install failure state: {save_error}"),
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
        config_save_failed,
        ..skipped("unknown")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(edit: impl FnOnce(&mut GlobalConfig)) -> GlobalConfig {
        let mut config = GlobalConfig::default();
        edit(&mut config);
        config
    }

    #[test]
    fn retry_backoff_doubles_from_an_hour_and_stops_at_a_week() {
        assert_eq!(calculate_next_retry_delay(0), 3_600_000);
        assert_eq!(calculate_next_retry_delay(1), 7_200_000);
        // 2^7 hours is 128 hours, still under the week; 2^8 is past it.
        assert_eq!(calculate_next_retry_delay(7), 128 * 3_600_000);
        assert_eq!(calculate_next_retry_delay(8), MAX_DELAY_MS);
        assert_eq!(calculate_next_retry_delay(1_000), MAX_DELAY_MS);
    }

    #[test]
    fn retries_only_temporary_failures_that_are_due() {
        assert!(should_retry_installation(&GlobalConfig::default()));
        let attempted = |edit: fn(&mut GlobalConfig)| {
            config(|config| {
                config.official_marketplace_auto_install_attempted = Some(true);
                edit(config);
            })
        };
        assert!(!should_retry_installation(&attempted(|config| {
            config.official_marketplace_auto_installed = Some(true)
        })));
        // Legacy state: attempted, no fail reason.
        assert!(should_retry_installation(&attempted(|_| {})));
        assert!(!should_retry_installation(&attempted(|config| {
            config.official_marketplace_auto_install_fail_reason = Some("policy_blocked".into())
        })));
        assert!(!should_retry_installation(&attempted(|config| {
            config.official_marketplace_auto_install_fail_reason = Some("unknown".into());
            config.official_marketplace_auto_install_retry_count = Some(MAX_ATTEMPTS);
        })));
        assert!(!should_retry_installation(&attempted(|config| {
            config.official_marketplace_auto_install_fail_reason = Some("git_unavailable".into());
            config.official_marketplace_auto_install_next_retry_time = Some(u64::MAX);
        })));
        assert!(should_retry_installation(&attempted(|config| {
            config.official_marketplace_auto_install_fail_reason = Some("gcs_unavailable".into());
            config.official_marketplace_auto_install_next_retry_time = Some(1);
        })));
        assert!(!should_retry_installation(&attempted(|config| {
            config.official_marketplace_auto_install_fail_reason = Some("other".into())
        })));
    }
}
