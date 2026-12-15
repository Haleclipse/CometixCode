//! Maps to: CC `services/api/overageCreditGrant.ts` cached grant helpers.
//!
//! Official code can fetch `/overage_credit_grant` and update
//! `GlobalConfig.overageCreditGrantCache`. Cometix keeps this slice read-only:
//! it only consumes existing cache entries and never performs OAuth/network
//! calls, invalidation writes, or analytics.

use crate::components::logo_v2::overage_credit_upsell::OverageCreditGrantInfo as UiGrantInfo;

pub const CACHE_TTL_MS: i64 = 60 * 60 * 1000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverageCreditGrantInfo {
    pub available: bool,
    pub eligible: bool,
    pub granted: bool,
    pub amount_minor_units: Option<i64>,
    pub currency: Option<String>,
}

/// Maps to: CC `services/api/overageCreditGrant.ts` `getCachedOverageCreditGrant`
/// (`:47-54`).
///
/// CC reads the current org's entry alone, unchecked:
/// `overageCreditGrantCache?.[orgId]`, falsy is none, and
/// `Date.now() - cached.timestamp > CACHE_TTL_MS` with `timestamp` as JS
/// arithmetic reads it, so a missing one is NaN and the entry never goes
/// stale. Another org's entry, however malformed, plays no part. The info is
/// read field by field: the flags by JS truthiness, as its readers test them.
/// The amount and currency are narrower than CC: an amount that is not a
/// whole number (CC divides whatever it is, `"1000"` showing `$10`) and a
/// currency that is not a string (CC's `.toUpperCase()` throws in the
/// upsell's initializer) read as absent, so nothing shows. A non-object info
/// shows nothing either, as none of its fields is set.
pub fn get_cached_overage_credit_grant() -> Option<OverageCreditGrantInfo> {
    // CC `:48` `getOauthAccountInfo()?.organizationUuid`; `if (!orgId)`.
    let org_id = crate::utils::auth::get_oauth_account_info()?
        .organization_uuid
        .filter(|org_id| !org_id.is_empty())?;
    let config = crate::utils::config::load_global_config();
    let cached = config
        .overage_credit_grant_cache
        .as_ref()?
        .get(org_id.as_str())?;
    if !crate::utils::zod::js_to_boolean(cached) {
        return None;
    }
    let timestamp = cached
        .get("timestamp")
        .map_or(f64::NAN, crate::utils::zod::js_to_number);
    let now_ms = chrono::Utc::now().timestamp_millis() as f64;
    if now_ms - timestamp > CACHE_TTL_MS as f64 {
        return None;
    }
    let info = cached.get("info")?.as_object()?;
    let flag = |key: &str| info.get(key).is_some_and(crate::utils::zod::js_to_boolean);
    Some(OverageCreditGrantInfo {
        available: flag("available"),
        eligible: flag("eligible"),
        granted: flag("granted"),
        amount_minor_units: info.get("amount_minor_units").and_then(|amount| {
            amount.as_i64().or_else(|| {
                amount
                    .as_f64()
                    .filter(|amount| amount.fract() == 0.0)
                    .map(|amount| amount as i64)
            })
        }),
        currency: info
            .get("currency")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
    })
}

/// Maps to: CC `services/api/overageCreditGrant.ts` `formatGrantAmount`.
pub fn format_grant_amount(info: &OverageCreditGrantInfo) -> Option<String> {
    let amount_minor_units = info.amount_minor_units?;
    let currency = info.currency.as_deref()?;
    if !currency.eq_ignore_ascii_case("USD") {
        return None;
    }
    let dollars = amount_minor_units as f64 / 100.0;
    if dollars.fract() == 0.0 {
        Some(format!("${}", dollars as i64))
    } else {
        Some(format!("${dollars:.2}"))
    }
}

pub fn ui_grant_info_from_cached() -> Option<UiGrantInfo> {
    let info = get_cached_overage_credit_grant()?;
    let amount = format_grant_amount(&info);
    Some(UiGrantInfo {
        available: info.available,
        granted: info.granted,
        amount,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_grant_amount_matches_official_usd_only_shape() {
        assert_eq!(
            format_grant_amount(&OverageCreditGrantInfo {
                amount_minor_units: Some(1_000),
                currency: Some("USD".to_string()),
                ..Default::default()
            })
            .as_deref(),
            Some("$10")
        );
        assert_eq!(
            format_grant_amount(&OverageCreditGrantInfo {
                amount_minor_units: Some(1_025),
                currency: Some("usd".to_string()),
                ..Default::default()
            })
            .as_deref(),
            Some("$10.25")
        );
        assert!(
            format_grant_amount(&OverageCreditGrantInfo {
                amount_minor_units: Some(1_000),
                currency: Some("EUR".to_string()),
                ..Default::default()
            })
            .is_none()
        );
    }
}
