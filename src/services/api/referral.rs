//! Maps to: CC `services/api/referral.ts` cached referral helpers.
//!
//! The readers are CC's zero-argument functions over `getGlobalConfig()`'s
//! `passesEligibilityCache`. Fetching that cache
//! (`fetchAndStorePassesEligibility`, `fetchReferralEligibility`,
//! `fetchReferralRedemptions`) is not ported, so Cometix never fills it
//! itself; a `~/.claude.json` shared with CC carries CC's entries.

use crate::utils::auth::{get_oauth_account_info, get_subscription_type, is_claude_ai_subscriber};
use crate::utils::config::load_global_config;
use serde::Deserialize;

/// Maps to: CC `referral.ts` `CACHE_EXPIRATION_MS`.
pub const CACHE_EXPIRATION_MS: i64 = 24 * 60 * 60 * 1000;

/// CC `ReferrerRewardInfo` (`services/oauth/types.ts`, a generated stub in
/// SrcRef); the fields are the ones `formatCreditAmount` reads
/// (`referral.ts:139-144`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ReferrerRewardInfo {
    pub currency: String,
    pub amount_minor_units: i64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ReferralEligibilityCacheEntry {
    pub eligible: bool,
    pub timestamp: i64,
    pub referrer_reward: Option<ReferrerRewardInfo>,
    pub remaining_passes: Option<u32>,
}

/// Maps to: CC `checkCachedPassesEligibility`'s result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CachedPassesEligibility {
    pub eligible: bool,
    pub needs_refresh: bool,
    pub has_cache: bool,
}

/// Maps to: CC `referral.ts:71-77` `shouldCheckForPasses`.
fn should_check_for_passes() -> bool {
    organization_uuid().is_some()
        && is_claude_ai_subscriber()
        && get_subscription_type().as_deref() == Some("max")
}

/// `getOauthAccountInfo()?.organizationUuid`, as a JS truthiness test reads
/// it: an empty id counts as none.
fn organization_uuid() -> Option<String> {
    get_oauth_account_info()
        .and_then(|account| account.organization_uuid)
        .filter(|org_id| !org_id.is_empty())
}

/// `getGlobalConfig().passesEligibilityCache?.[orgId]`: the one entry, so a
/// malformed entry of another organization does not hide this one's.
fn cached_passes_entry(org_id: &str) -> Option<ReferralEligibilityCacheEntry> {
    let cache = load_global_config().passes_eligibility_cache?;
    serde_json::from_value(cache.get(org_id)?.clone()).ok()
}

/// Maps to: CC `referral.ts:83-127` `checkCachedPassesEligibility`.
pub fn check_cached_passes_eligibility() -> CachedPassesEligibility {
    if !should_check_for_passes() {
        return CachedPassesEligibility::default();
    }

    let Some(org_id) = organization_uuid() else {
        return CachedPassesEligibility::default();
    };

    let Some(entry) = cached_passes_entry(&org_id) else {
        // No cached entry, needs fetch
        return CachedPassesEligibility {
            eligible: false,
            needs_refresh: true,
            has_cache: false,
        };
    };

    let now = chrono::Utc::now().timestamp_millis();
    CachedPassesEligibility {
        eligible: entry.eligible,
        // JS subtraction cannot overflow; a timestamp far out of range only
        // saturates here.
        needs_refresh: now.saturating_sub(entry.timestamp) > CACHE_EXPIRATION_MS,
        has_cache: true,
    }
}

/// Maps to: CC `referral.ts:139-144` `formatCreditAmount`.
pub fn format_credit_amount(reward: &ReferrerRewardInfo) -> String {
    let symbol = match reward.currency.as_str() {
        "USD" => "$",
        "EUR" => "€",
        "GBP" => "£",
        "BRL" => "R$",
        "CAD" => "CA$",
        "AUD" => "A$",
        "NZD" => "NZ$",
        "SGD" => "S$",
        currency => {
            return format!(
                "{} {}",
                currency,
                formatted_minor_units(reward.amount_minor_units)
            );
        }
    };
    format!(
        "{symbol}{}",
        formatted_minor_units(reward.amount_minor_units)
    )
}

/// Maps to: CC `referral.ts:150-156` `getCachedReferrerReward`.
pub fn get_cached_referrer_reward() -> Option<ReferrerRewardInfo> {
    let org_id = organization_uuid()?;
    cached_passes_entry(&org_id)?.referrer_reward
}

/// Maps to: CC `referral.ts:162-168` `getCachedRemainingPasses`.
pub fn get_cached_remaining_passes() -> Option<u32> {
    let org_id = organization_uuid()?;
    cached_passes_entry(&org_id)?.remaining_passes
}

fn formatted_minor_units(amount_minor_units: i64) -> String {
    let amount = amount_minor_units as f64 / 100.0;
    if amount.fract() == 0.0 {
        format!("{}", amount as i64)
    } else {
        format!("{amount:.2}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::config::{AccountInfo, GlobalConfig};
    use crate::utils::secure_storage::plain_text_storage::get_storage_file_name;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    fn config_with_cache(entry: serde_json::Value) -> GlobalConfig {
        GlobalConfig {
            oauth_account: Some(AccountInfo {
                organization_uuid: Some("org-1".to_string()),
                ..Default::default()
            }),
            passes_eligibility_cache: Some(serde_json::json!({ "org-1": entry })),
            ..Default::default()
        }
    }

    #[test]
    fn format_credit_amount_matches_official_currency_table() {
        assert_eq!(
            format_credit_amount(&ReferrerRewardInfo {
                currency: "USD".to_string(),
                amount_minor_units: 500,
            }),
            "$5"
        );
        assert_eq!(
            format_credit_amount(&ReferrerRewardInfo {
                currency: "EUR".to_string(),
                amount_minor_units: 125,
            }),
            "€1.25"
        );
        // `amount.toFixed(2)`: two places when there is a fraction at all.
        assert_eq!(
            format_credit_amount(&ReferrerRewardInfo {
                currency: "EUR".to_string(),
                amount_minor_units: 1250,
            }),
            "€12.50"
        );
        assert_eq!(
            format_credit_amount(&ReferrerRewardInfo {
                currency: "JPY".to_string(),
                amount_minor_units: 300,
            }),
            "JPY 3"
        );
    }

    /// CC `:83-94`: no Max subscription, no eligibility — whatever the cache
    /// holds. The reward and remaining passes are read without that check
    /// (`:150-168`).
    #[test]
    fn cached_passes_eligibility_requires_official_precheck_and_reports_cache_state() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        // Asserting the NO-subscription outcome means owning that premise: the
        // subscription lookup falls back to the plaintext credentials file under
        // `get_claude_config_home_dir()`; this one is an empty directory.
        let dir = std::env::temp_dir().join(format!(
            "cometix-referral-nosub-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &dir);
        // A host managed `apiKeyHelper` would turn Anthropic auth off.
        let _managed = EnvVarGuard::set("CLAUDE_CODE_MANAGED_SETTINGS_PATH", dir.join("managed"));
        crate::utils::settings::settings_cache::reset_settings_cache();
        let previous = crate::utils::config::replace_test_global_config(Some(config_with_cache(
            serde_json::json!({
                "eligible": true,
                "timestamp": chrono::Utc::now().timestamp_millis(),
                "remaining_passes": 2,
                "referrer_reward": { "currency": "USD", "amount_minor_units": 500 }
            }),
        )));

        let without_subscription = check_cached_passes_eligibility();
        let reward = get_cached_referrer_reward();
        let remaining = get_cached_remaining_passes();

        crate::utils::config::replace_test_global_config(previous);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(without_subscription, CachedPassesEligibility::default());
        assert_eq!(
            reward,
            Some(ReferrerRewardInfo {
                currency: "USD".to_string(),
                amount_minor_units: 500,
            })
        );
        assert_eq!(remaining, Some(2));
    }

    /// CC `:105-127`: a Max subscriber's cache entry, fresh within a day, or
    /// due a refresh past it.
    #[test]
    fn cached_passes_eligibility_reads_fresh_max_subscriber_cache() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let dir =
            std::env::temp_dir().join(format!("cometix-referral-cache-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(get_storage_file_name()),
            serde_json::json!({
                "claudeAiOauth": {
                    "accessToken": "token",
                    "scopes": ["user:inference"],
                    "subscriptionType": "max"
                }
            })
            .to_string(),
        )
        .unwrap();
        // The credentials file only counts if the process actually looks there.
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &dir);
        // A host managed `apiKeyHelper` would turn Anthropic auth off.
        let _managed = EnvVarGuard::set("CLAUDE_CODE_MANAGED_SETTINGS_PATH", dir.join("managed"));
        crate::utils::settings::settings_cache::reset_settings_cache();
        let now = chrono::Utc::now().timestamp_millis();
        let entry = |timestamp: i64| {
            config_with_cache(serde_json::json!({
                "eligible": true,
                "timestamp": timestamp,
                "remaining_passes": 2,
            }))
        };

        let previous = crate::utils::config::replace_test_global_config(Some(entry(now)));
        let fresh = check_cached_passes_eligibility();
        crate::utils::config::replace_test_global_config(Some(entry(
            now - CACHE_EXPIRATION_MS - 60_000,
        )));
        let stale = check_cached_passes_eligibility();
        crate::utils::config::replace_test_global_config(Some(GlobalConfig {
            passes_eligibility_cache: None,
            ..entry(now)
        }));
        let missing = check_cached_passes_eligibility();
        // `passesEligibilityCache?.[orgId]` reads the one entry: another
        // organization's malformed one does not hide it.
        crate::utils::config::replace_test_global_config(Some(GlobalConfig {
            passes_eligibility_cache: Some(serde_json::json!({
                "org-1": { "eligible": true, "timestamp": now },
                "org-2": { "remaining_passes": -1 },
            })),
            ..entry(now)
        }));
        let beside_a_malformed_entry = check_cached_passes_eligibility();

        crate::utils::config::replace_test_global_config(previous);
        let _ = std::fs::remove_dir_all(dir);
        assert_eq!(
            fresh,
            CachedPassesEligibility {
                eligible: true,
                needs_refresh: false,
                has_cache: true,
            }
        );
        assert!(stale.needs_refresh && stale.has_cache);
        assert_eq!(
            missing,
            CachedPassesEligibility {
                eligible: false,
                needs_refresh: true,
                has_cache: false,
            }
        );
        assert_eq!(beside_a_malformed_entry, fresh);
    }
}
