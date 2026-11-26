//! Maps to: CC `services/tips/tipRegistry.ts` — spinner tip pool.
//!
//! Ports the always-safe static subset plus `spinnerTipsOverride` custom tips.
//! Tips that need IDE detection / GrowthBook / referral caches stay gated off
//! until those seams land (CC `isRelevant` returns false equivalent). The
//! subset keeps CC's relative order (`externalTips`, `:95-634`): the scheduler
//! breaks ties by it. Most of its copy and `isRelevant` conditions are not
//! CC's yet (`docs/research/w4-census-2026-11-23.md` §13.4).

use super::tip_history::get_sessions_since_last_shown;
use super::types::{Tip, TipContext};
use crate::utils::settings::get_initial_settings;

fn builtin_tips() -> Vec<Tip> {
    let mut tips = vec![
        Tip {
            id: "memory-command".to_string(),
            content: "Use /memory to view and manage Claude memory".to_string(),
            cooldown_sessions: 15,
        },
        Tip {
            id: "theme-command".to_string(),
            content: "Use /theme to change the color theme".to_string(),
            cooldown_sessions: 20,
        },
        Tip {
            id: "status-line".to_string(),
            content: "Customize your status line with /statusline".to_string(),
            cooldown_sessions: 25,
        },
        Tip {
            id: "prompt-queue".to_string(),
            content: "Hit Enter to queue another message while Claude is working".to_string(),
            cooldown_sessions: 5,
        },
        Tip {
            id: "todo-list".to_string(),
            content: "Ask Claude to use a todo list for complex tasks".to_string(),
            cooldown_sessions: 20,
        },
        Tip {
            id: "permissions".to_string(),
            content: "Manage tool permissions with /permissions".to_string(),
            cooldown_sessions: 10,
        },
        Tip {
            id: "double-esc".to_string(),
            content: "Press Esc twice to jump into previous messages".to_string(),
            cooldown_sessions: 10,
        },
        Tip {
            id: "continue".to_string(),
            content: "Use /resume to continue a previous conversation".to_string(),
            cooldown_sessions: 10,
        },
        Tip {
            id: "custom-commands".to_string(),
            content: "Create project commands in .claude/commands/".to_string(),
            cooldown_sessions: 15,
        },
        Tip {
            id: "shift-tab".to_string(),
            content: "Press Shift+Tab to cycle permission modes".to_string(),
            cooldown_sessions: 10,
        },
        Tip {
            id: "feedback-command".to_string(),
            content: "Use /feedback to help us improve!".to_string(),
            cooldown_sessions: 15,
        },
    ];
    // Maps to: CC feedback tip `isRelevant` (`:626-631`): never in the
    // internal build (`USER_TYPE === 'ant'`), else `numStartups > 5`.
    let feedback_relevant = !crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Ui,
    ) && crate::utils::config::load_global_config().num_startups > 5;
    if !feedback_relevant {
        tips.retain(|tip| tip.id != "feedback-command");
    }
    tips
}

fn custom_tips() -> Vec<Tip> {
    let settings = get_initial_settings();
    let Some(override_settings) = settings.spinner_tips_override.as_ref() else {
        return Vec::new();
    };
    if override_settings.tips.is_empty() {
        return Vec::new();
    }
    override_settings
        .tips
        .iter()
        .enumerate()
        .map(|(index, content)| Tip {
            id: format!("custom-tip-{index}"),
            content: content.clone(),
            cooldown_sessions: 0,
        })
        .collect()
}

/// Maps to: CC `getRelevantTips` (`:668-686`). With `excludeDefault` and any
/// custom tip, the custom tips alone; otherwise the built-in tips that are
/// relevant and out of their cooldown, then every custom tip, unfiltered. No
/// ported tip reads the context yet: CC's readers are the two marketplace
/// plugin tips (`:69-93`), not ported.
pub fn get_relevant_tips(_context: Option<&TipContext>) -> Vec<Tip> {
    let settings = get_initial_settings();
    let custom = custom_tips();
    let exclude_default = settings
        .spinner_tips_override
        .as_ref()
        .and_then(|override_settings| override_settings.exclude_default)
        .unwrap_or(false);
    if exclude_default && !custom.is_empty() {
        return custom;
    }

    builtin_tips()
        .into_iter()
        .filter(|tip| get_sessions_since_last_shown(&tip.id) >= tip.cooldown_sessions as i64)
        .chain(custom)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::settings::types::SpinnerTipsOverride;

    struct ConfigRestore;
    impl Drop for ConfigRestore {
        fn drop(&mut self) {
            crate::utils::config::set_test_global_config(None);
        }
    }

    /// The startup count and tip history in the global config, and the
    /// settings' `spinnerTipsOverride`. The env lock's guard resets the
    /// settings cache on release.
    fn with_state(
        num_startups: u64,
        history: &[(&str, u64)],
        spinner_tips_override: Option<SpinnerTipsOverride>,
    ) -> ConfigRestore {
        crate::utils::settings::settings_cache::set_session_settings_cache(
            crate::utils::settings::validation::SettingsWithErrors {
                settings: crate::utils::settings::SettingsJson {
                    spinner_tips_override,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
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

    fn ids(tips: &[Tip]) -> Vec<&str> {
        tips.iter().map(|tip| tip.id.as_str()).collect()
    }

    fn custom(exclude_default: Option<bool>) -> Option<SpinnerTipsOverride> {
        Some(SpinnerTipsOverride {
            exclude_default,
            tips: vec!["first custom".to_string(), "second custom".to_string()],
        })
    }

    /// CC `externalTips` (`:95-634`) holds these in this order — `double-esc`
    /// (`:363`) before `continue` (`:377`), `custom-commands` (`:392`)
    /// before `shift-tab` (`:402`) — and the scheduler breaks ties by it.
    #[test]
    fn built_in_tips_keep_the_official_relative_order() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let _state = with_state(3, &[], None);
        assert_eq!(
            ids(&get_relevant_tips(None)),
            vec![
                "memory-command",
                "theme-command",
                "status-line",
                "prompt-queue",
                "todo-list",
                "permissions",
                "double-esc",
                "continue",
                "custom-commands",
                "shift-tab",
            ]
        );
    }

    /// CC `:668-686`: the built-in tips out of their cooldown, then every
    /// custom tip unfiltered — one recorded ahead of the startup count (a
    /// negative session count) included; with `excludeDefault`, the custom
    /// tips alone.
    #[test]
    fn custom_tips_follow_unfiltered_like_official() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        let history = [("memory-command", 3), ("custom-tip-0", 7)];
        {
            let _state = with_state(3, &history, custom(None));
            let tips = get_relevant_tips(None);
            assert!(!ids(&tips).contains(&"memory-command"), "{:?}", ids(&tips));
            assert_eq!(
                ids(&tips)[ids(&tips).len() - 2..],
                ["custom-tip-0", "custom-tip-1"]
            );
            assert_eq!(tips.last().unwrap().content, "second custom");
        }
        let _state = with_state(3, &history, custom(Some(true)));
        assert_eq!(
            ids(&get_relevant_tips(None)),
            vec!["custom-tip-0", "custom-tip-1"]
        );
    }

    /// CC `:623-632`: the feedback tip needs more than five startups, and is
    /// never relevant in the internal build (`USER_TYPE === 'ant'`).
    #[test]
    fn feedback_tip_needs_six_startups_outside_the_internal_build() {
        let _lock = crate::utils::test_env::TEST_ENV_LOCK.lock().unwrap();
        {
            let _state = with_state(5, &[], None);
            assert!(!ids(&get_relevant_tips(None)).contains(&"feedback-command"));
        }
        let _state = with_state(6, &[], None);
        assert_eq!(
            ids(&get_relevant_tips(None)).contains(&"feedback-command"),
            !crate::utils::build_profile::has_internal_capability(
                crate::utils::build_profile::InternalCapability::Ui,
            )
        );
    }
}
