//! Maps to: CC `services/tips/tipScheduler.ts`. Its caller,
//! `pickNewSpinnerTip`, is the REPL's (`screens/repl.rs`).

use super::tip_history::{get_sessions_since_last_shown, record_tip_shown};
use super::tip_registry::get_relevant_tips;
use super::types::{Tip, TipContext};
use crate::utils::settings::get_initial_settings;

/// Maps to: CC `selectTipWithLongestTimeSinceShown` (`:10-29`): sorted by
/// sessions since last shown, descending, and the first taken. The sort is
/// stable, so among equals — every never-shown tip is `Infinity` — the one
/// first in the registry wins.
pub fn select_tip_with_longest_time_since_shown(available_tips: &[Tip]) -> Option<&Tip> {
    if available_tips.is_empty() {
        return None;
    }
    if available_tips.len() == 1 {
        return available_tips.first();
    }
    let mut tips_with_sessions = available_tips
        .iter()
        .map(|tip| (tip, get_sessions_since_last_shown(&tip.id)))
        .collect::<Vec<_>>();
    tips_with_sessions.sort_by(|a, b| b.1.cmp(&a.1));
    tips_with_sessions.first().map(|(tip, _)| *tip)
}

/// Maps to: CC `getTipToShowOnSpinner` (`:32-46`). CC's is async because the
/// registry's `isRelevant` checks are; the port's registry has none, so this
/// returns at once.
pub fn get_tip_to_show_on_spinner(context: Option<&TipContext>) -> Option<Tip> {
    // CC `getSettings_DEPRECATED()`, the `getInitialSettings` alias
    // (`settings.ts:820`).
    if get_initial_settings().spinner_tips_enabled == Some(false) {
        return None;
    }
    let tips = get_relevant_tips(context);
    if tips.is_empty() {
        return None;
    }
    select_tip_with_longest_time_since_shown(&tips).cloned()
}

/// Maps to: CC `recordShownTip` (`:48-57`). The `tengu_tip_shown` event is
/// analytics, not ported.
pub fn record_shown_tip(tip: &Tip) {
    record_tip_shown(&tip.id);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ConfigRestore;
    impl Drop for ConfigRestore {
        fn drop(&mut self) {
            crate::utils::config::set_test_global_config(None);
        }
    }

    fn tip(id: &str) -> Tip {
        Tip {
            id: id.to_string(),
            content: id.to_uppercase(),
            cooldown_sessions: 0,
        }
    }

    fn with_history(num_startups: u64, history: &[(&str, u64)]) -> ConfigRestore {
        let mut config = crate::utils::config::GlobalConfig::default();
        config.num_startups = num_startups;
        config.tips_history = Some(
            history
                .iter()
                .map(|(id, shown)| (id.to_string(), *shown))
                .collect(),
        );
        crate::utils::config::set_test_global_config(Some(config));
        ConfigRestore
    }

    #[test]
    fn select_takes_the_first_of_equals_like_official() {
        // Never shown, and shown at 0 (`!lastShown`), are both `Infinity`.
        let _config = with_history(10, &[("b", 0)]);
        let tips = vec![tip("a"), tip("b"), tip("c")];
        assert_eq!(
            select_tip_with_longest_time_since_shown(&tips).map(|tip| tip.id.as_str()),
            Some("a")
        );
    }

    #[test]
    fn select_takes_the_longest_since_shown_like_official() {
        let _config = with_history(10, &[("a", 9), ("b", 2), ("c", 2)]);
        let tips = vec![tip("a"), tip("b"), tip("c")];
        assert_eq!(
            select_tip_with_longest_time_since_shown(&tips).map(|tip| tip.id.as_str()),
            Some("b")
        );
    }

    #[test]
    fn sessions_since_last_shown_follow_official_arithmetic() {
        let _config = with_history(3, &[("zero", 0), ("past", 1), ("ahead", 7)]);
        assert_eq!(get_sessions_since_last_shown("never"), i64::MAX);
        assert_eq!(get_sessions_since_last_shown("zero"), i64::MAX);
        assert_eq!(get_sessions_since_last_shown("past"), 2);
        assert_eq!(get_sessions_since_last_shown("ahead"), -4);
    }
}
