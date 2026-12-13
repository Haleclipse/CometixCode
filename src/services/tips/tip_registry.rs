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
