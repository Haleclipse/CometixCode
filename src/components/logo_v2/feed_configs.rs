//! Maps to: CC `components/LogoV2/feedConfigs.tsx`.
//!
//! These pure helpers mirror the official feed-shaping functions. Runtime
//! producers such as release-note fetch, referral credit lookup, and project
//! onboarding state persistence remain outside this module, matching the CC
//! separation between `feedConfigs.tsx` and `LogoV2.tsx`.

use super::feed::{FeedConfig, FeedCustomContent, FeedCustomLineTone, FeedLine};
use crate::types::logs::LogOption;
use crate::utils::process_env::JsTruthy;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectOnboardingStep {
    pub text: String,
    pub is_enabled: bool,
    pub is_complete: bool,
}

/// Maps to: CC `components/LogoV2/feedConfigs.tsx:15-33`
/// `createRecentActivityFeed`.
pub fn create_recent_activity_feed(activities: &[LogOption]) -> FeedConfig {
    let lines = activities
        .iter()
        .map(|log| {
            let time = crate::utils::format::format_relative_time_ago(log.modified);
            let description = log
                .summary
                .as_deref()
                .truthy()
                .filter(|summary| *summary != "No prompt")
                .unwrap_or(&log.first_prompt)
                .to_string();
            FeedLine {
                text: description,
                timestamp: Some(time),
            }
        })
        .collect::<Vec<_>>();

    FeedConfig {
        title: "Recent activity".to_string(),
        footer: (!lines.is_empty()).then(|| "/resume for more".to_string()),
        empty_message: Some("No recent activity".to_string()),
        lines,
        custom_content: None,
    }
}

pub fn create_whats_new_feed(release_notes: &[String]) -> FeedConfig {
    let lines = release_notes
        .iter()
        .map(|note| FeedLine::text(note.clone()))
        .collect::<Vec<_>>();

    FeedConfig {
        title: "What's new".to_string(),
        footer: (!lines.is_empty()).then(|| "/release-notes for more".to_string()),
        empty_message: Some("Check the Claude Code changelog for updates".to_string()),
        lines,
        custom_content: None,
    }
}

pub fn create_project_onboarding_feed(steps: &[ProjectOnboardingStep]) -> FeedConfig {
    let mut enabled_steps = steps
        .iter()
        .filter(|step| step.is_enabled)
        .cloned()
        .collect::<Vec<_>>();
    enabled_steps.sort_by_key(|step| step.is_complete);

    let mut lines = enabled_steps
        .into_iter()
        .map(|step| {
            let checkmark = if step.is_complete {
                format!("{} ", crate::constants::figures::MAIN_SYMBOLS.tick)
            } else {
                String::new()
            };
            FeedLine::text(format!("{checkmark}{}", step.text))
        })
        .collect::<Vec<_>>();

    if launched_from_home_directory() {
        lines.push(FeedLine::text(
            "Note: You have launched claude in your home directory. For the best experience, launch it in a project directory instead.",
        ));
    }

    FeedConfig {
        title: "Tips for getting started".to_string(),
        lines,
        footer: None,
        empty_message: None,
        custom_content: None,
    }
}

/// Maps to: CC `feedConfigs.tsx:96-117` `createGuestPassesFeed`.
pub fn create_guest_passes_feed() -> FeedConfig {
    let reward = crate::services::api::referral::get_cached_referrer_reward();
    let subtitle = reward
        .map(|reward| {
            format!(
                "Share Claude Code and earn {} of extra usage",
                crate::services::api::referral::format_credit_amount(&reward)
            )
        })
        .unwrap_or_else(|| "Share Claude Code with friends".to_string());

    FeedConfig {
        title: "3 guest passes".to_string(),
        lines: Vec::new(),
        footer: Some("/passes".to_string()),
        empty_message: None,
        custom_content: Some(FeedCustomContent {
            lines: vec![FeedLine::text("[✻] [✻] [✻]"), FeedLine::text(subtitle)],
            width: 48,
            line_tones: vec![FeedCustomLineTone::Claude, FeedCustomLineTone::Dim],
            margin_y_first_line: true,
        }),
    }
}

fn launched_from_home_directory() -> bool {
    // CC `feedConfigs.tsx:80` `getCwd() === homedir()`: string equality, so a
    // trailing separator on either side makes them differ.
    crate::utils::cwd::get_cwd().as_os_str() == crate::utils::node_os::homedir().as_os_str()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_activity_feed_matches_official_summary_first_prompt_and_footer() {
        let an_hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        let feed = create_recent_activity_feed(&[
            LogOption {
                summary: Some("Fix parser".to_string()),
                first_prompt: "ignored".to_string(),
                modified: an_hour_ago,
                ..LogOption::default()
            },
            LogOption {
                summary: Some("No prompt".to_string()),
                first_prompt: "Initial request".to_string(),
                modified: an_hour_ago,
                ..LogOption::default()
            },
            LogOption {
                summary: Some(String::new()),
                first_prompt: "Empty summary".to_string(),
                modified: an_hour_ago,
                ..LogOption::default()
            },
        ]);

        assert_eq!(feed.title, "Recent activity");
        assert_eq!(feed.lines[0].text, "Fix parser");
        assert_eq!(feed.lines[0].timestamp.as_deref(), Some("1h ago"));
        assert_eq!(feed.lines[1].text, "Initial request");
        assert_eq!(feed.lines[2].text, "Empty summary");
        assert_eq!(feed.footer.as_deref(), Some("/resume for more"));
        assert_eq!(feed.empty_message.as_deref(), Some("No recent activity"));
    }
}
