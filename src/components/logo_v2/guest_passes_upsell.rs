//! Maps to: CC `components/LogoV2/GuestPassesUpsell.tsx`.

use iocraft::prelude::*;
use serde_json::json;

use crate::services::analytics::log_event;
use crate::services::api::referral::{
    check_cached_passes_eligibility, format_credit_amount, get_cached_referrer_reward,
    get_cached_remaining_passes,
};
use crate::utils::config::{load_global_config, save_global_config};

/// Maps to: CC `:13-26` `resetIfPassesRefreshed`.
fn reset_if_passes_refreshed() {
    let Some(remaining) = get_cached_remaining_passes().filter(|remaining| *remaining > 0) else {
        return;
    };
    let config = load_global_config();
    let last_seen = config.passes_last_seen_remaining.unwrap_or(0);
    if remaining > last_seen {
        let _ = save_global_config(|prev| {
            prev.passes_upsell_seen_count = Some(0);
            prev.has_visited_passes = Some(false);
            prev.passes_last_seen_remaining = Some(remaining);
        });
    }
}

/// Maps to: CC `:28-41` `shouldShowGuestPassesUpsell`.
fn should_show_guest_passes_upsell() -> bool {
    let eligibility = check_cached_passes_eligibility();
    // Only show if eligible and cache exists (don't block on fetch)
    if !eligibility.eligible || !eligibility.has_cache {
        return false;
    }
    // Reset upsell counters if passes were refreshed (covers both campaign change and pass refresh)
    reset_if_passes_refreshed();

    let config = load_global_config();
    if config.passes_upsell_seen_count.unwrap_or(0) >= 3 {
        return false;
    }
    if config.has_visited_passes.unwrap_or(false) {
        return false;
    }

    true
}

/// Maps to: CC `:42-45` `useShowGuestPassesUpsell`: worked out once, as the
/// component mounts.
pub fn use_show_guest_passes_upsell(hooks: &mut Hooks) -> bool {
    hooks.use_state(should_show_guest_passes_upsell).get()
}

/// Maps to: CC `:47-59` `incrementGuestPassesSeenCount`.
pub fn increment_guest_passes_seen_count() {
    let mut new_count = 0;
    let _ = save_global_config(|prev| {
        new_count = prev.passes_upsell_seen_count.unwrap_or(0) + 1;
        prev.passes_upsell_seen_count = Some(new_count);
    });
    log_event(
        "tengu_guest_passes_upsell_shown",
        json!({ "seen_count": new_count }),
    );
}

/// Maps to: CC `:62-73` `GuestPassesUpsell`, the condensed layout for the
/// mini welcome screen: one dim `<Text>` with three `claude`-coloured marks.
#[component]
pub fn GuestPassesUpsell(hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let reward = get_cached_referrer_reward();
    let mark = || {
        let mut segment = StyledSegment::new("[✻]");
        segment.styles.color = Some(theme.claude);
        segment
    };
    let copy = match reward {
        Some(reward) => format!(
            "Share Claude Code and earn {} of extra usage · /passes",
            format_credit_amount(&reward)
        ),
        None => "3 guest passes at /passes".to_string(),
    };

    element! {
        Text(
            color: theme.inactive,
            segments: Some(vec![
                mark(),
                StyledSegment::new(" "),
                mark(),
                StyledSegment::new(" "),
                mark(),
                StyledSegment::new(format!(" · {copy}")),
            ]),
            wrap: TextWrap::Wrap,
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, IsolatedModelOptions, TEST_ENV_LOCK, TestEnvGuard};
    use crate::utils::theme;

    /// A Max subscriber in an isolated config home whose global config holds
    /// a passes cache entry for the account's organization, with writes on.
    /// Fields drop in order: the isolation is undone before the lock goes.
    pub(crate) struct PassesHome {
        _writes: EnvVarGuard,
        _home: IsolatedModelOptions,
        _lock: TestEnvGuard<'static>,
    }

    impl PassesHome {
        pub(crate) fn with(entry: serde_json::Value, counters: serde_json::Value) -> Self {
            let lock = TEST_ENV_LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let home = IsolatedModelOptions::new(json!({}));
            let config_home = std::path::PathBuf::from(
                crate::utils::process_env::var("CLAUDE_CONFIG_DIR").expect("config home"),
            );
            std::fs::write(
                config_home.join(
                    crate::utils::secure_storage::plain_text_storage::get_storage_file_name(),
                ),
                json!({
                    "claudeAiOauth": {
                        "accessToken": "token",
                        "scopes": ["user:inference"],
                        "subscriptionType": "max"
                    }
                })
                .to_string(),
            )
            .expect("credentials");
            let mut config = json!({
                "oauthAccount": { "organizationUuid": "org-1" },
                "passesEligibilityCache": { "org-1": entry },
            });
            if let (Some(config), Some(counters)) = (config.as_object_mut(), counters.as_object()) {
                config.extend(counters.clone());
            }
            crate::utils::config::set_test_global_config(None);
            std::fs::write(
                crate::utils::env::get_global_claude_file(),
                config.to_string(),
            )
            .expect("global config");
            crate::utils::config::clear_global_config_cache_for_testing();
            Self {
                _writes: EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1"),
                _home: home,
                _lock: lock,
            }
        }

        pub(crate) fn written(&self) -> serde_json::Value {
            crate::utils::config::clear_global_config_cache_for_testing();
            serde_json::from_str(
                &std::fs::read_to_string(crate::utils::env::get_global_claude_file())
                    .expect("global config"),
            )
            .expect("global config JSON")
        }
    }

    pub(crate) fn eligible_entry(remaining_passes: u32) -> serde_json::Value {
        json!({
            "eligible": true,
            "timestamp": chrono::Utc::now().timestamp_millis(),
            "remaining_passes": remaining_passes,
            "referrer_reward": { "currency": "USD", "amount_minor_units": 500 },
        })
    }

    pub(crate) fn shown_events() -> Vec<serde_json::Value> {
        crate::services::analytics::queued_events_for_test()
            .into_iter()
            .filter(|(name, _)| name == "tengu_guest_passes_upsell_shown")
            .map(|(_, metadata)| metadata)
            .collect()
    }

    /// CC `:28-41`: eligible with a cache entry, seen fewer than three times
    /// and never visited.
    #[test]
    fn guest_passes_show_gate_matches_official_cache_and_config_rules() {
        let cases = [
            (eligible_entry(0), json!({}), true),
            (
                eligible_entry(0),
                json!({ "passesUpsellSeenCount": 2 }),
                true,
            ),
            (
                eligible_entry(0),
                json!({ "passesUpsellSeenCount": 3 }),
                false,
            ),
            (
                eligible_entry(0),
                json!({ "hasVisitedPasses": true }),
                false,
            ),
            (
                json!({ "eligible": false, "timestamp": chrono::Utc::now().timestamp_millis() }),
                json!({}),
                false,
            ),
        ];
        for (entry, counters, expected) in cases {
            let _home = PassesHome::with(entry.clone(), counters.clone());
            assert_eq!(
                should_show_guest_passes_upsell(),
                expected,
                "{entry} {counters}"
            );
        }
    }

    /// CC `:13-26`: more passes than last seen resets the count and the
    /// visit and records the new number, so a seen-out upsell shows again;
    /// no more than last seen writes nothing.
    #[test]
    fn guest_passes_refresh_resets_the_seen_count_and_visit() {
        let home = PassesHome::with(
            eligible_entry(5),
            json!({
                "passesLastSeenRemaining": 3,
                "passesUpsellSeenCount": 3,
                "hasVisitedPasses": true,
            }),
        );
        assert!(should_show_guest_passes_upsell());
        let written = home.written();
        assert_eq!(written["passesUpsellSeenCount"], 0);
        assert_eq!(written["hasVisitedPasses"], false);
        assert_eq!(written["passesLastSeenRemaining"], 5);
        drop(home);

        let home = PassesHome::with(
            eligible_entry(3),
            json!({ "passesLastSeenRemaining": 3, "passesUpsellSeenCount": 3 }),
        );
        assert!(!should_show_guest_passes_upsell());
        assert_eq!(home.written()["passesUpsellSeenCount"], 3);
        drop(home);

        // The reset comes after the eligibility check (`:29-33`): not
        // eligible, nothing is written however many passes there are.
        let home = PassesHome::with(
            json!({
                "eligible": false,
                "timestamp": chrono::Utc::now().timestamp_millis(),
                "remaining_passes": 5,
            }),
            json!({ "passesLastSeenRemaining": 3, "passesUpsellSeenCount": 3 }),
        );
        assert!(!should_show_guest_passes_upsell());
        let written = home.written();
        assert_eq!(written["passesUpsellSeenCount"], 3);
        assert_eq!(written["passesLastSeenRemaining"], 3);
    }

    /// CC `:47-59`: one more sighting, written and logged with the new count.
    #[test]
    fn increment_guest_passes_seen_count_writes_and_logs_the_new_count() {
        let home = PassesHome::with(eligible_entry(0), json!({ "passesUpsellSeenCount": 1 }));
        increment_guest_passes_seen_count();
        assert_eq!(home.written()["passesUpsellSeenCount"], 2);
        assert_eq!(shown_events(), vec![json!({ "seen_count": 2 })]);
    }

    /// CC `:62-73`: the cached reward's copy, or the fallback without one.
    #[test]
    fn guest_passes_upsell_renders_official_condensed_copy() {
        let render = || {
            element! {
                ContextProvider(value: Context::owned(*theme::current())) {
                    GuestPassesUpsell
                }
            }
            .render(Some(120))
            .to_string()
        };

        let _home = PassesHome::with(eligible_entry(0), json!({}));
        let text = render();
        assert!(
            text.contains("[✻] [✻] [✻] · Share Claude Code and earn $5 of extra usage · /passes"),
            "canvas=\n{text}"
        );
        drop(_home);

        let _home = PassesHome::with(
            json!({ "eligible": true, "timestamp": chrono::Utc::now().timestamp_millis() }),
            json!({}),
        );
        let fallback = render();
        assert!(
            fallback.contains("[✻] [✻] [✻] · 3 guest passes at /passes"),
            "canvas=\n{fallback}"
        );
    }
}
