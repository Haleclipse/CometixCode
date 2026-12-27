//! Maps to: CC `components/LogoV2/LogoV2.tsx` — main-screen welcome logo.
//!
//! Official LogoV2 has three main render shapes used from `Messages.tsx`:
//! - `CondensedLogo` when there is no release-note/onboarding content.
//! - Compact full logo for narrow terminals.
//! - Horizontal full logo for wide terminals.
//!
//! Cometix keeps the old comet artwork archived below, but the rendered main
//! screen now follows the official Claude Code LogoV2 shapes, with the
//! Cometix mark (`cometix_logo.rs`) where they mount Clawd.

use crate::components::design_system::color::{ColorType, color};
use crate::components::logo_v2::channels_notice::ChannelsNotice;
use crate::components::logo_v2::clawd::Clawd;
use crate::components::logo_v2::cometix_logo::{COMETIX_MARK_REPLACES_CLAWD, CometixLogo};
use crate::components::logo_v2::condensed_logo::CondensedLogo;
use crate::components::logo_v2::emergency_tip::{EmergencyTip, TipOfFeed};
use crate::components::logo_v2::feed_column::FeedColumn;
use crate::components::logo_v2::feed_configs::{
    ProjectOnboardingStep, create_guest_passes_feed, create_project_onboarding_feed,
    create_recent_activity_feed, create_whats_new_feed,
};
use crate::components::logo_v2::guest_passes_upsell::{
    increment_guest_passes_seen_count, use_show_guest_passes_upsell,
};
use crate::components::logo_v2::opus_1m_merge_notice::{
    Opus1mMergeNotice, should_show_opus_1m_merge_notice,
};
use crate::components::logo_v2::overage_credit_upsell::{
    create_overage_credit_feed, should_show_overage_credit_upsell,
};
use crate::components::logo_v2::voice_mode_notice::VoiceModeNotice;
use crate::components::offscreen_freeze::OffscreenFreeze;
use crate::constants::product;
use crate::project_onboarding_state;
use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
use crate::utils::file::get_display_path;
use crate::utils::logo_v2_utils;
use crate::utils::process_env::JsTruthy;
use crate::utils::release_notes as release_notes_utils;
use crate::utils::theme::ThemeName;
use crate::utils::truncate::{truncate_to_width, truncate_to_width_no_ellipsis};
use iocraft::prelude::*;
use iocraft::string_width;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

pub(crate) const LOGO_DISPLAY_NAME: &str = "Cometix Code";
const LEFT_PANEL_MAX_WIDTH: usize = 50;
const MAX_USERNAME_LENGTH: usize = 20;
const BORDER_PADDING: usize = 4;
const DIVIDER_WIDTH: usize = 1;
const CONTENT_PADDING: usize = 2;

#[allow(dead_code)]
mod archived_cometix_logo {
    //! Archived Cometix-only logo art. Keep this sealed off from the rendered
    //! main-screen path while the UI tracks official Claude Code LogoV2.

    pub(super) const NAME: &str = "CometixCode";

    pub(super) const COMET_ART: [&str; 13] = [
        "⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⢀⣠⣾⣿",
        "⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⢀⣴⣿⣿⠀⠀⠀⢀⣴⣿⣿⡿⠁",
        "⠀⠀⠀⠀⠀⠀⠀⠀⢀⣴⣿⣿⣿⠇⠀⣠⣶⣿⣿⣿⡟⠁⠀",
        "⠀⠀⠀⠀⠀⠀⢀⣴⣿⣿⣿⣿⣟⣴⣾⣿⣿⣿⣿⠏⠀⠀⠀",
        "⠀⠀⠀⠀⢀⣴⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⠃⣀⣤⣴⡄",
        "⠀⠀⢀⣴⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⡟⠁",
        "⠀⣴⣿⣿⣿⣿⠿⠟⠛⠛⠿⣿⣿⣿⣿⣿⣿⣿⣿⣿⠏⠀⠀",
        "⢰⣿⣿⣿⡿⠁⠀⠀⠀⠀⠀⠈⢿⣿⣿⣿⣿⣿⣿⠃⠀⠀⠀",
        "⣿⣿⣿⣿⡇⠀⠀⠀⠀⠀⠀⠀⢸⣿⣿⣿⣿⡿⠁⠀⠀⠀⠀",
        "⢻⣿⣿⣿⣷⡀⠀⠀⠀⠀⠀⢀⣼⣿⣿⣿⠟⠀⠀⠀⠀⠀⠀",
        "⠈⢿⣿⣿⣿⣿⣶⣤⣤⣤⣶⣿⣿⣿⣿⠏⠀⠀⠀⠀⠀⠀⠀",
        "⠀⠀⠻⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⡿⠋⠀⠀⠀⠀⠀⠀⠀⠀",
        "⠀⠀⠀⠀⠉⠛⠻⠿⠿⠿⠛⠋⠁⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀",
    ];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LogoLayoutMode {
    #[default]
    Condensed,
    Compact,
    Horizontal,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogoDisplayData {
    pub(crate) version: String,
    pub(crate) cwd: String,
    pub(crate) billing_type: String,
    pub(crate) model_display_name: String,
    pub(crate) agent_name: Option<String>,
    pub(crate) username: Option<String>,
    pub(crate) organization_name: Option<String>,
    pub(crate) show_project_onboarding: bool,
    pub(crate) project_onboarding_steps: Vec<ProjectOnboardingStep>,
    pub(crate) recent_activity: Vec<crate::types::logs::LogOption>,
    pub(crate) has_release_notes: bool,
    pub(crate) release_notes: Vec<String>,
    pub(crate) show_overage_credit_upsell: bool,
    pub(crate) overage_credit_amount: Option<String>,
    pub(crate) emergency_tip: TipOfFeed,
    pub(crate) last_shown_emergency_tip: Option<String>,
    pub(crate) opus_1m_merge_enabled: bool,
    pub(crate) opus_1m_merge_seen_count: u32,
    pub(crate) voice_feature_enabled: bool,
    pub(crate) voice_mode_enabled: bool,
    pub(crate) settings_voice_enabled: bool,
    pub(crate) voice_notice_seen_count: u32,
    pub(crate) company_announcement: Option<String>,
    pub(crate) show_sandbox_status: bool,
    pub(crate) tmux_session: Option<String>,
    pub(crate) tmux_prefix: Option<String>,
    pub(crate) tmux_prefix_conflicts: bool,
}

#[cfg(test)]
thread_local! {
    static LOGO_DISPLAY_DATA_CURRENT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_logo_display_data_current_call_count() {
    LOGO_DISPLAY_DATA_CURRENT_CALLS.with(|calls| calls.set(0));
}

#[cfg(test)]
pub(crate) fn logo_display_data_current_call_count() -> usize {
    LOGO_DISPLAY_DATA_CURRENT_CALLS.with(std::cell::Cell::get)
}

impl LogoDisplayData {
    fn should_show_full_logo(&self, force_full: bool) -> bool {
        force_full || self.show_project_onboarding || self.has_release_notes
    }

    fn current(
        main_loop_model: &str,
        effort_value: Option<&crate::utils::effort::EffortValue>,
        app_state_agent: Option<String>,
    ) -> Self {
        #[cfg(test)]
        LOGO_DISPLAY_DATA_CURRENT_CALLS.with(|calls| calls.set(calls.get() + 1));

        // CC `logoV2Utils.ts:252` `getDisplayPath(getCwd())`.
        let cwd = get_display_path(&crate::utils::cwd::get_cwd().to_string_lossy());
        let global_config = crate::utils::config::load_global_config();
        let account = global_config.oauth_account.as_ref();
        let project_onboarding_steps = project_onboarding_state::get_steps();
        let project_config = crate::utils::config::get_current_project_config();
        let settings = crate::utils::settings::get_initial_settings();
        let session_id = crate::bootstrap::state::get_session_id();
        let is_demo = crate::utils::process_env::var("IS_DEMO").truthy().is_some();
        let show_project_onboarding =
            project_onboarding_state::should_show_project_onboarding_for_config_and_steps(
                &project_config,
                &project_onboarding_steps,
                is_demo,
            );
        // Maps to CC `LogoV2.tsx` release-note render data:
        // `checkForReleaseNotesSync(config.lastReleaseNotesSeen)` gates full
        // logo mode, while `getRecentReleaseNotesSync(3)` populates the
        // "What's new" feed. Safe Cometix reads only the existing changelog
        // cache file; it does not fetch GitHub, write cache/config, or mark
        // `lastReleaseNotesSeen` as the current version.
        let changelog_content = release_notes_utils::read_cached_changelog_readonly();
        let release_status = release_notes_utils::check_for_release_notes_sync_readonly(
            product::VERSION,
            global_config.last_release_notes_seen.as_deref(),
            &changelog_content,
        );
        let release_notes = release_notes_utils::get_recent_release_notes_for_logo_from_changelog(
            &changelog_content,
            3,
        );
        // Maps to CC `utils/logoV2Utils.ts` `getRecentActivitySync()`: what
        // setup preloaded (`setup.ts:383-393`), empty otherwise.
        let recent_activity = logo_v2_utils::get_recent_activity_sync();
        // Maps to CC `components/LogoV2/LogoV2.tsx` company announcement
        // useState initializer. Cometix reads the already-merged settings only;
        // it does not mutate startup counters or emit analytics. `Math.random()`
        // is represented by stable per-session entropy to avoid flicker across
        // retained renders while preserving the official first-startup rule.
        let company_announcement = select_company_announcement_readonly(
            settings.company_announcements.as_deref(),
            global_config.num_startups,
            stable_entropy(&session_id),
        );
        // Maps to CC `components/LogoV2/OverageCreditUpsell.tsx`
        // `useShowOverageCreditUpsell()`. Cache refresh and impression writes
        // remain deferred; this reads only fresh cached grant data.
        let overage_grant_info =
            crate::services::api::overage_credit_grant::ui_grant_info_from_cached();
        let overage_credit_amount = overage_grant_info
            .as_ref()
            .and_then(|info| info.amount.clone());
        let show_overage_credit_upsell = should_show_overage_credit_upsell(
            overage_grant_info.as_ref(),
            global_config.has_visited_extra_usage.unwrap_or(false),
            global_config.overage_credit_upsell_seen_count.unwrap_or(0),
        );
        // Maps to CC `components/LogoV2/EmergencyTip.tsx` `getTipOfFeed()`.
        // The `tengu-top-of-feed-tip` payload comes from the source-controlled
        // switch table; no GrowthBook service, exposure logging, refresh, or
        // config write runs.
        let emergency_tip = crate::components::logo_v2::emergency_tip::get_tip_of_feed();
        // Maps to CC `components/LogoV2/Opus1mMergeNotice.tsx`
        // `shouldShowOpus1mMergeNotice()`: the notice component remains pure,
        // and the official seen-count increment remains deferred.
        let opus_1m_merge_enabled = crate::utils::model::model::is_opus_1m_merge_enabled();
        // Maps to CC `voice/voiceModeEnabled.ts` `isVoiceModeEnabled()` and
        // `components/LogoV2/VoiceModeNotice.tsx` cached mount predicate. Voice
        // runtime/streaming and config writes are intentionally not invoked.
        let voice_feature_enabled = cfg!(feature = "voice_mode");
        let voice_mode_enabled = crate::voice::voice_mode_enabled::is_voice_mode_enabled();
        // Maps to CC `components/LogoV2/LogoV2.tsx:89` `showSandboxStatus =
        // SandboxManager.isSandboxingEnabled()`.
        let show_sandbox_status = crate::utils::sandbox::sandbox_adapter::is_sandboxing_enabled();

        // Maps to CC `utils/logoV2Utils.ts` `getLogoDisplayData()`:
        // `billingType = isClaudeAISubscriber() ? getSubscriptionName() : 'API Usage Billing'`.
        // Never surface oauthAccount.billingType (`stripe_subscription`, etc.).
        let billing_type = logo_billing_type_label(
            crate::utils::auth::is_claude_ai_subscriber(),
            crate::utils::auth::get_subscription_type().as_deref(),
        );
        // Maps to CC `LogoV2.tsx:162-177` / `CondensedLogo.tsx:35-36`,
        // `:67-70`: `renderModelSetting(useMainLoopModel())` plus
        // `getEffortSuffix(model, effortValue)`, untruncated — LogoV2 cuts it
        // to `LEFT_PANEL_MAX_WIDTH - 20`, CondensedLogo leaves it to
        // `formatModelAndBilling`. The model is the caller's
        // `useMainLoopModel()`, AppState's, which a resumed agent's model
        // override does not reach.
        let model_display_name = crate::utils::model::model::render_model_setting(main_loop_model)
            + &crate::utils::effort::get_effort_suffix(main_loop_model, effort_value);

        Self {
            version: product::VERSION.to_string(),
            cwd,
            billing_type,
            model_display_name,
            // CC `LogoV2.tsx:170-171` / `CondensedLogo.tsx:39-40`: AppState's
            // agent (the `--agent` flag) over the settings one, taken as is
            // (`logoV2Utils.ts:259`); an empty name shows no agent, as the
            // `agentName ? …` checks at its uses do.
            agent_name: app_state_agent
                .or_else(|| settings.agent.clone())
                .filter(|value| !value.is_empty()),
            username: account.and_then(|account| account.display_name.clone()),
            // CC tests `config.oauthAccount?.organizationName` for truth at
            // each use (`LogoV2.tsx:325-327`, `:461`): an empty name is none.
            organization_name: (!is_demo)
                .then(|| account.and_then(|account| account.organization_name.clone()))
                .flatten()
                .filter(|organization| !organization.is_empty()),
            show_project_onboarding,
            project_onboarding_steps: project_onboarding_state::feed_steps(
                &project_onboarding_steps,
            ),
            recent_activity,
            has_release_notes: release_status.has_release_notes,
            release_notes,
            show_overage_credit_upsell,
            overage_credit_amount,
            emergency_tip,
            last_shown_emergency_tip: global_config.last_shown_emergency_tip.clone(),
            opus_1m_merge_enabled,
            opus_1m_merge_seen_count: global_config.opus_1m_merge_notice_seen_count.unwrap_or(0),
            voice_feature_enabled,
            voice_mode_enabled,
            settings_voice_enabled: settings.voice_enabled.unwrap_or(false),
            voice_notice_seen_count: global_config.voice_notice_seen_count.unwrap_or(0),
            company_announcement,
            show_sandbox_status,
            tmux_session: crate::utils::process_env::var("CLAUDE_CODE_TMUX_SESSION").truthy(),
            // CC interpolates the raw value with no truthiness guard
            // (LogoV2.tsx:207-208), so an empty prefix is kept as-is.
            tmux_prefix: crate::utils::process_env::var("CLAUDE_CODE_TMUX_PREFIX"),
            tmux_prefix_conflicts: crate::utils::process_env::var(
                "CLAUDE_CODE_TMUX_PREFIX_CONFLICTS",
            )
            .truthy()
            .is_some(),
        }
    }
}

#[derive(Default, Props)]
struct LogoShapeProps {
    columns: usize,
    data: LogoDisplayData,
    /// CC `LogoV2.tsx:252` `userTheme`.
    user_theme: ThemeName,
    /// LogoV2's `useShowGuestPassesUpsell()` (`LogoV2.tsx:90`), for the
    /// feed choice (`:414-417`).
    show_guest_passes_upsell: bool,
}

#[derive(Default, Props)]
struct LogoRuntimeNoticesProps {
    mode: LogoLayoutMode,
    data: LogoDisplayData,
}

#[component]
pub fn Logo(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let (columns, rows) = hooks.use_terminal_size();
    let columns = columns.max(1) as usize;
    // CC `LogoV2.tsx:90`.
    let show_guest_passes_upsell = use_show_guest_passes_upsell(&mut hooks);
    // CC `LogoV2.tsx:162` / `CondensedLogo.tsx:35` `useMainLoopModel()`.
    let (main_loop_model, main_loop_model_for_session) =
        crate::state::app_state::use_app_state(&mut hooks, |state| {
            (
                state.main_loop_model.clone(),
                state.main_loop_model_for_session.clone(),
            )
        });
    let main_loop_model = crate::hooks::use_main_loop_model::use_main_loop_model(
        main_loop_model.as_deref(),
        main_loop_model_for_session.as_deref(),
    );
    // CC `LogoV2.tsx:92-93` / `CondensedLogo.tsx:33-34`.
    let (effort_value, app_state_agent) =
        crate::state::app_state::use_app_state(&mut hooks, |state| {
            (state.effort_value.clone(), state.agent.clone())
        });
    // CC calls `getLogoDisplayData()` on every LogoV2 render, and React
    // renders LogoV2 for the subscriptions above. iocraft also re-runs this
    // body whenever anything beneath it updates — CondensedLogo's own hooks,
    // the animated Cometix mark on every frame — so the data is kept across
    // those runs and recomputed when one of LogoV2's own inputs changes.
    // CC renders LogoV2 for two more reasons, neither of which reaches this
    // body today: LogoHeader re-rendering on new agent definitions
    // (`Messages.tsx:78-96`; LogoHeader's `logo` Memo is keyed on the theme
    // alone) and the GrowthBook refresh `useMainLoopModel` forces
    // (`useMainLoopModel.ts:24-25`, not ported). Either joins the deps once it
    // does. CC `LogoV2.tsx:252` `userTheme`, read from the saved config on the
    // same renders, is kept with it: the border titles are coloured with the
    // saved theme, not the provider's.
    let (data, user_theme) = hooks.use_memo(
        || {
            (
                LogoDisplayData::current(
                    &main_loop_model,
                    effort_value.as_ref(),
                    app_state_agent.clone(),
                ),
                crate::components::design_system::theme_provider::initial_theme_name(),
            )
        },
        (
            columns,
            rows,
            show_guest_passes_upsell,
            &main_loop_model,
            &effort_value,
            &app_state_agent,
        ),
    );
    let show_full_logo = data.should_show_full_logo(crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_FORCE_FULL_LOGO").as_deref(),
    ));
    let mode = select_logo_layout_mode(columns, show_full_logo);

    // CC `LogoV2.tsx:132-144`: in condensed mode CondensedLogo counts the
    // sighting itself, so it is not counted here as well.
    let show_onboarding = data.show_project_onboarding;
    let is_condensed_mode = !show_full_logo;
    hooks.use_effect(
        move || {
            if show_guest_passes_upsell && !show_onboarding && !is_condensed_mode {
                increment_guest_passes_seen_count();
            }
        },
        (show_guest_passes_upsell, show_onboarding, is_condensed_mode),
    );

    let logo = official_logo_variant(mode, columns, data, user_theme, show_guest_passes_upsell);
    element! {
        Fragment {
            #(logo)
        }
    }
}

fn official_logo_variant(
    mode: LogoLayoutMode,
    columns: usize,
    data: LogoDisplayData,
    user_theme: ThemeName,
    show_guest_passes_upsell: bool,
) -> AnyElement<'static> {
    let logo = match mode {
        LogoLayoutMode::Condensed => element! {
            CondensedLogo(
                columns: columns,
                data: data.clone(),
                show_overage_credit_upsell: data.show_overage_credit_upsell,
                overage_credit_amount: data.overage_credit_amount.clone(),
            )
        }
        .into_any(),
        LogoLayoutMode::Compact => element! {
            CompactLogo(columns: columns, data: data.clone(), user_theme: user_theme)
        }
        .into_any(),
        LogoLayoutMode::Horizontal => element! {
            HorizontalLogo(columns: columns, data: data.clone(), user_theme: user_theme, show_guest_passes_upsell: show_guest_passes_upsell)
        }
        .into_any(),
    };

    // CC `LogoV2.tsx:186`, `:279`, `:353`: each variant returns a Fragment,
    // so the box and every notice are direct children of LogoHeader's
    // `gap={1}` column (`Messages.tsx:86-93`) — one blank row between each.
    element! {
        Fragment {
            #(logo)
            LogoRuntimeNotices(mode: mode, data: data)
        }
    }
    .into_any()
}

#[component]
fn LogoRuntimeNotices(
    props: &LogoRuntimeNoticesProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let data = &props.data;
    let show_extended_notices = matches!(
        props.mode,
        LogoLayoutMode::Condensed | LogoLayoutMode::Horizontal
    );
    let opus_notice_should_show =
        should_show_opus_1m_merge_notice(data.opus_1m_merge_enabled, data.opus_1m_merge_seen_count);
    let tmux_rows = show_extended_notices.then(|| ()).and_then(|_| {
        data.tmux_session.as_ref().map(|session| {
            let prefix = data
                .tmux_prefix
                .clone()
                .unwrap_or_else(|| "C-b".to_string());
            let detach = if data.tmux_prefix_conflicts {
                format!("Detach: {prefix} {prefix} d (press prefix twice - Claude uses {prefix})")
            } else {
                format!("Detach: {prefix} d")
            };
            (session.clone(), detach)
        })
    });
    let emergency_tip = show_extended_notices.then(|| {
        element! {
            EmergencyTip(
                tip: data.emergency_tip.clone(),
                last_shown_tip: data.last_shown_emergency_tip.clone(),
            )
        }
    });
    let announcement = show_extended_notices
        .then(|| data.company_announcement.clone())
        .flatten()
        .map(|announcement| {
            let organization = data.organization_name.clone();
            element! {
                View(padding_left: 2u32, flex_direction: FlexDirection::Column) {
                    #(organization.map(|organization| element! {
                        Text(content: format!("Message from {organization}:"), color: theme.inactive)
                    }))
                    Text(content: announcement)
                }
            }
        });
    // CC compact `LogoV2.tsx:310-316` (`marginTop={1}`, no indent) and
    // horizontal `:469-475` (`paddingLeft={2}`).
    let sandbox_notice = data
        .show_sandbox_status
        .then(|| matches!(props.mode, LogoLayoutMode::Compact | LogoLayoutMode::Horizontal))
        .filter(|show| *show)
        .map(|_| {
            let compact = props.mode == LogoLayoutMode::Compact;
            element! {
                View(
                    margin_top: if compact { 1u32 } else { 0u32 },
                    padding_left: if compact { 0u32 } else { 2u32 },
                    flex_direction: FlexDirection::Column,
                ) {
                    Text(content: "Your bash commands will be sandboxed. Disable with /sandbox.", color: theme.warning)
                }
            }
        });
    // Maps to: CC LogoV2.tsx debug-mode banner (`Debug mode enabled` +
    // Logging to), in the condensed (`:191-198`) and horizontal (`:438-445`)
    // layouts only — the compact one has none. The path is
    // `getDebugLogPath()` as is, not a display path.
    let debug_notice = (show_extended_notices && crate::utils::debug::is_debug_mode()).then(|| {
        let sink = if crate::utils::debug::is_debug_to_stderr() {
            "stderr".to_string()
        } else {
            crate::utils::debug::get_debug_log_path()
                .to_string_lossy()
                .into_owned()
        };
        element! {
            View(padding_left: 2u32, flex_direction: FlexDirection::Column) {
                Text(content: "Debug mode enabled", color: theme.warning)
                Text(content: format!("Logging to: {sink}"), color: theme.inactive)
            }
        }
    });

    // A Fragment, as CC writes these inline in LogoV2's Fragment: each shown
    // notice is its own child of LogoHeader's gap column, and a hidden one
    // (an empty Fragment) takes no gap.
    element! {
        Fragment {
            VoiceModeNotice(
                feature_enabled: data.voice_feature_enabled,
                voice_mode_enabled: data.voice_mode_enabled,
                settings_voice_enabled: data.settings_voice_enabled,
                voice_notice_seen_count: data.voice_notice_seen_count,
                opus_1m_merge_notice_should_show: opus_notice_should_show,
            )
            Opus1mMergeNotice(
                opus_1m_merge_enabled: data.opus_1m_merge_enabled,
                seen_count: data.opus_1m_merge_seen_count,
            )
            // CC `LogoV2.tsx:54-63`, `:190`/`:309`/`:437`.
            #((feature_enabled(FeatureFlag::Kairos) || feature_enabled(FeatureFlag::KairosChannels))
                .then(|| element! { ChannelsNotice }))
            #(debug_notice)
            #(emergency_tip)
            #(tmux_rows.map(|(session, detach)| element! {
                 View(padding_left: 2u32, flex_direction: FlexDirection::Column) {
                     Text(content: format!("tmux session: {session}"), color: theme.inactive)
                     Text(content: detach, color: theme.inactive)
                 }
             }))
            #(announcement)
            #(sandbox_notice)
        }
    }
}

#[component]
fn CompactLogo(props: &LogoShapeProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    // CC `LogoV2.tsx:254`.
    let user_theme = crate::utils::theme::get_theme(props.user_theme);
    let compact_border_title =
        color(Some(user_theme.claude), ColorType::Foreground)(&format!(" {LOGO_DISPLAY_NAME} "));
    let columns = props.columns.max(1);
    let layout_width = 4usize;
    let mut welcome_message = format_welcome_message(props.data.username.as_deref());
    if string_width(&welcome_message) > columns.saturating_sub(layout_width) {
        welcome_message = format_welcome_message(None);
    }

    let cwd_width = cwd_available_width(&props.data, columns.saturating_sub(layout_width));
    let truncated_cwd = truncate_path(&props.data.cwd, cwd_width.max(10));
    let cwd_line = if let Some(agent) = props.data.agent_name.as_deref() {
        format!("@{agent} · {truncated_cwd}")
    } else {
        truncated_cwd
    };

    element! {
        OffscreenFreeze {
            View(
                flex_direction: FlexDirection::Column,
                border_style: BorderStyle::Round,
                border_color: theme.claude,
                border_text: Some(BorderText {
                    content: compact_border_title,
                    position: BorderTextPosition::Top,
                    align: BorderTextAlign::Start,
                    offset: 1,
                }),
                padding_x: 1u32,
                padding_y: 1u32,
                align_items: AlignItems::CENTER,
                width: columns as u32,
            ) {
                Text(content: welcome_message, bold: true)
                View(margin_y: 1u32) {
                    #(if COMETIX_MARK_REPLACES_CLAWD {
                        element! { CometixLogo }.into_any()
                    } else {
                        element! { Clawd }.into_any()
                    })
                }
                Text(content: left_panel_model_display_name(&props.data), color: theme.inactive)
                Text(content: props.data.billing_type.clone(), color: theme.inactive)
                Text(content: cwd_line, color: theme.inactive)
            }
        }
    }
}

/// Maps to: CC `LogoV2.tsx:172-177` `modelDisplayName` — the model and its
/// effort suffix cut to `LEFT_PANEL_MAX_WIDTH - 20`, the 20 being "the max
/// length of subscription name ` · Claude Enterprise`".
fn left_panel_model_display_name(data: &LogoDisplayData) -> String {
    truncate_to_width(&data.model_display_name, LEFT_PANEL_MAX_WIDTH - 20)
}

#[component]
fn HorizontalLogo(props: &LogoShapeProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    // CC `LogoV2.tsx:253`.
    let user_theme = crate::utils::theme::get_theme(props.user_theme);
    let border_title = format!(
        " {} {} ",
        color(Some(user_theme.claude), ColorType::Foreground)(LOGO_DISPLAY_NAME),
        color(Some(user_theme.inactive), ColorType::Foreground)(&format!(
            "v{}",
            props.data.version
        )),
    );
    let columns = props.columns.max(1);
    let welcome_message = format_welcome_message(props.data.username.as_deref());
    let model_display_name = left_panel_model_display_name(&props.data);
    let model_line = if let Some(organization) = props.data.organization_name.as_deref() {
        format!(
            "{} · {} · {}",
            model_display_name, props.data.billing_type, organization
        )
    } else {
        format!("{} · {}", model_display_name, props.data.billing_type)
    };
    let cwd_line = format_cwd_line(&props.data, LEFT_PANEL_MAX_WIDTH);
    let optimal_left_width = calculate_optimal_left_width(&welcome_message, &cwd_line, &model_line);
    let LayoutDimensions {
        left_width,
        right_width,
        ..
    } = calculate_layout_dimensions(columns, LogoLayoutMode::Horizontal, optimal_left_width);
    let feeds = if props.data.show_project_onboarding {
        vec![
            create_project_onboarding_feed(&props.data.project_onboarding_steps),
            create_recent_activity_feed(&props.data.recent_activity),
        ]
    } else if props.show_guest_passes_upsell {
        vec![
            create_recent_activity_feed(&props.data.recent_activity),
            create_guest_passes_feed(),
        ]
    } else if props.data.show_overage_credit_upsell {
        vec![
            create_recent_activity_feed(&props.data.recent_activity),
            create_overage_credit_feed(props.data.overage_credit_amount.as_deref()),
        ]
    } else {
        vec![
            create_recent_activity_feed(&props.data.recent_activity),
            create_whats_new_feed(&props.data.release_notes),
        ]
    };

    element! {
        OffscreenFreeze {
            View(
                flex_direction: FlexDirection::Column,
                border_style: BorderStyle::Round,
                border_color: theme.claude,
                border_text: Some(BorderText {
                    content: border_title,
                    position: BorderTextPosition::Top,
                    align: BorderTextAlign::Start,
                    offset: 3,
                }),
            ) {
                View(flex_direction: FlexDirection::Row, padding_x: 1u32, column_gap: 1u32) {
                    View(
                        flex_direction: FlexDirection::Column,
                        width: left_width as u32,
                        justify_content: JustifyContent::SPACE_BETWEEN,
                        align_items: AlignItems::CENTER,
                        min_height: 9u32,
                    ) {
                        View(margin_top: 1u32) {
                            Text(content: welcome_message, bold: true)
                        }
                        #(if COMETIX_MARK_REPLACES_CLAWD {
                            element! { CometixLogo }.into_any()
                        } else {
                            element! { Clawd }.into_any()
                        })
                        View(flex_direction: FlexDirection::Column, align_items: AlignItems::CENTER) {
                            Text(content: model_line, color: theme.inactive)
                            Text(content: cwd_line, color: theme.inactive)
                        }
                    }
                    // CC `LogoV2.tsx:393-400` `height="100%"`: the divider runs
                    // down the tallest column — a feed title that wraps
                    // included. The row's height comes from its content, so
                    // Yoga finds no base for the percentage and stretches the
                    // auto box instead (`native-ts/yoga-layout/index.ts:
                    // 1355-1360`, `:1683-1700`). Taffy would leave the
                    // percentage unresolved and the box empty; left auto, the
                    // row's default stretch gives the same full height.
                    View(
                        border_style: BorderStyle::Single,
                        border_color: theme.claude,
                        border_dim_color: true,
                        border_top: false,
                        border_bottom: false,
                        border_left: false,
                    )
                    FeedColumn(
                        feeds: feeds,
                        max_width: right_width,
                    )
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LayoutDimensions {
    left_width: usize,
    right_width: usize,
    total_width: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModelBillingDisplay {
    pub(crate) should_split: bool,
    pub(crate) truncated_model: String,
    pub(crate) truncated_billing: String,
}

fn select_logo_layout_mode(columns: usize, force_full: bool) -> LogoLayoutMode {
    if !force_full {
        LogoLayoutMode::Condensed
    } else if columns >= 70 {
        LogoLayoutMode::Horizontal
    } else {
        LogoLayoutMode::Compact
    }
}

/// Maps to: CC `components/LogoV2/LogoV2.tsx` company announcement selection.
fn select_company_announcement_readonly(
    announcements: Option<&[String]>,
    num_startups: u64,
    entropy: u64,
) -> Option<String> {
    let announcements = announcements?
        .iter()
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    if announcements.is_empty() {
        return None;
    }
    if num_startups == 1 {
        return Some(announcements[0].to_string());
    }
    let index = (entropy as usize) % announcements.len();
    Some(announcements[index].to_string())
}

fn stable_entropy(value: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn calculate_layout_dimensions(
    columns: usize,
    layout_mode: LogoLayoutMode,
    optimal_left_width: usize,
) -> LayoutDimensions {
    if layout_mode == LogoLayoutMode::Horizontal {
        let left_width = optimal_left_width;
        let used_space = BORDER_PADDING + CONTENT_PADDING + DIVIDER_WIDTH + left_width;
        let available_for_right = columns.saturating_sub(used_space);
        let mut right_width = available_for_right.max(30);
        let uncapped_total = left_width + right_width + DIVIDER_WIDTH + CONTENT_PADDING;
        let total_width = uncapped_total.min(columns.saturating_sub(BORDER_PADDING));

        if total_width < uncapped_total {
            right_width = total_width.saturating_sub(left_width + DIVIDER_WIDTH + CONTENT_PADDING);
        }

        return LayoutDimensions {
            left_width,
            right_width,
            total_width,
        };
    }

    let total_width = columns
        .saturating_sub(BORDER_PADDING)
        .min(LEFT_PANEL_MAX_WIDTH + 20);
    LayoutDimensions {
        left_width: total_width,
        right_width: total_width,
        total_width,
    }
}

fn calculate_optimal_left_width(welcome_message: &str, cwd_line: &str, model_line: &str) -> usize {
    let content_width = string_width(welcome_message)
        .max(string_width(cwd_line))
        .max(string_width(model_line))
        .max(20);
    (content_width + 4).min(LEFT_PANEL_MAX_WIDTH)
}

fn format_welcome_message(username: Option<&str>) -> String {
    match username.filter(|name| !name.is_empty() && name.chars().count() <= MAX_USERNAME_LENGTH) {
        Some(username) => format!("Welcome back {username}!"),
        None => "Welcome back!".to_string(),
    }
}

/// Maps to: CC `getLogoDisplayData().billingType` selection.
pub(crate) fn logo_billing_type_label(
    is_claude_ai_subscriber: bool,
    subscription_type: Option<&str>,
) -> String {
    if is_claude_ai_subscriber {
        crate::utils::auth::claude_ai_subscription_name(subscription_type).to_string()
    } else {
        "API Usage Billing".to_string()
    }
}

pub(crate) fn format_model_and_billing(
    model_name: &str,
    billing_type: &str,
    available_width: usize,
) -> ModelBillingDisplay {
    let separator = " · ";
    let combined_width =
        string_width(model_name) + string_width(separator) + string_width(billing_type);
    let should_split = combined_width > available_width;

    if should_split {
        return ModelBillingDisplay {
            should_split: true,
            truncated_model: truncate_to_width(model_name, available_width),
            truncated_billing: truncate_to_width(billing_type, available_width),
        };
    }

    ModelBillingDisplay {
        should_split: false,
        truncated_model: truncate_to_width(
            model_name,
            available_width
                .saturating_sub(string_width(billing_type) + string_width(separator))
                .max(10),
        ),
        truncated_billing: billing_type.to_string(),
    }
}

pub(crate) fn format_cwd_line(data: &LogoDisplayData, available_width: usize) -> String {
    let cwd_width = cwd_available_width(data, available_width);
    let truncated_cwd = truncate_path(&data.cwd, cwd_width.max(10));
    if let Some(agent) = data.agent_name.as_deref() {
        format!("@{agent} · {truncated_cwd}")
    } else {
        truncated_cwd
    }
}

fn cwd_available_width(data: &LogoDisplayData, available_width: usize) -> usize {
    if let Some(agent) = data.agent_name.as_deref() {
        available_width
            .saturating_sub(string_width("@") + string_width(agent) + string_width(" · "))
    } else {
        available_width
    }
}

fn truncate_path(path: &str, max_length: usize) -> String {
    if string_width(path) <= max_length {
        return path.to_string();
    }

    let separator = "/";
    let ellipsis = "…";
    let ellipsis_width = 1;
    let separator_width = 1;
    let parts: Vec<&str> = path.split(separator).collect();
    let first = parts.first().copied().unwrap_or("");
    let last = parts.last().copied().unwrap_or("");
    let first_width = string_width(first);
    let last_width = string_width(last);

    if parts.len() == 1 {
        return truncate_to_width(path, max_length);
    }

    if first.is_empty() && ellipsis_width + separator_width + last_width >= max_length {
        return format!(
            "{separator}{}",
            truncate_to_width(last, max_length.saturating_sub(separator_width).max(1))
        );
    }

    if !first.is_empty() && ellipsis_width * 2 + separator_width + last_width >= max_length {
        return format!(
            "{ellipsis}{separator}{}",
            truncate_to_width(
                last,
                max_length
                    .saturating_sub(ellipsis_width + separator_width)
                    .max(1),
            )
        );
    }

    if parts.len() == 2 {
        let available_for_first =
            max_length.saturating_sub(ellipsis_width + separator_width + last_width);
        return format!(
            "{}{ellipsis}{separator}{last}",
            truncate_to_width_no_ellipsis(first, available_for_first)
        );
    }

    let mut available = max_length as isize
        - first_width as isize
        - last_width as isize
        - ellipsis_width as isize
        - (2 * separator_width) as isize;

    if available <= 0 {
        let available_for_first =
            max_length.saturating_sub(last_width + ellipsis_width + 2 * separator_width);
        return format!(
            "{}{separator}{ellipsis}{separator}{last}",
            truncate_to_width_no_ellipsis(first, available_for_first)
        );
    }

    let mut middle_parts = Vec::new();
    for part in parts
        .iter()
        .rev()
        .skip(1)
        .take(parts.len().saturating_sub(2))
    {
        let part_width = string_width(part) + separator_width;
        if !part.is_empty() && part_width as isize <= available {
            middle_parts.insert(0, *part);
            available -= part_width as isize;
        } else {
            break;
        }
    }

    if middle_parts.is_empty() {
        return format!("{first}{separator}{ellipsis}{separator}{last}");
    }

    format!(
        "{first}{separator}{ellipsis}{separator}{}{separator}{last}",
        middle_parts.join(separator)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::theme;

    /// CC `LogoV2.tsx:132-144` with `CondensedLogo.tsx:41-48`: a sighting is
    /// counted once — by CondensedLogo in condensed mode, LogoV2 skipping it
    /// there, and by LogoV2 when the full logo shows — and not at all while
    /// the project onboarding takes the feed.
    #[test]
    fn the_guest_passes_upsell_is_counted_once_whichever_logo_shows() {
        use crate::components::logo_v2::guest_passes_upsell::tests::{PassesHome, eligible_entry};
        use crate::utils::test_env::{EnvVarGuard, TempProjectDir};
        use crate::utils::test_render::{KeyBatch, play_keys};
        for (claude_md, force_full, shown, counted) in [
            (true, false, "earn $5 of extra usage · /passes", 1),
            (true, true, "3 guest passes", 1),
            (false, false, "Tips for getting started", 0),
        ] {
            let home = PassesHome::with(
                eligible_entry(0),
                serde_json::json!({ "lastReleaseNotesSeen": product::VERSION }),
            );
            // A CLAUDE.md completes the project onboarding, so it does not
            // show; an empty project shows it, which brings the full logo.
            let _project = if claude_md {
                TempProjectDir::with_files(&[("CLAUDE.md", "notes")])
            } else {
                TempProjectDir::with_files(&[])
            };
            let _force = if force_full {
                EnvVarGuard::set("CLAUDE_CODE_FORCE_FULL_LOGO", "1")
            } else {
                EnvVarGuard::unset("CLAUDE_CODE_FORCE_FULL_LOGO")
            };
            let current_theme = *theme::current();

            eprintln!("waiting for: {shown}");
            // In LogoHeader's column, as mounted: the logo is a fragment, and
            // the notices after it would stand beside it in the harness's row.
            play_keys(
                element! {
                    ContextProvider(value: Context::owned(current_theme)) {
                        crate::state::app_state::AppStateProvider(
                            children: crate::state::app_state::ProviderChildren::new(|| element! {
                                View(flex_direction: FlexDirection::Column) { Logo }
                            }.into_any()),
                        )
                    }
                }
                .into_any(),
                (120, 40),
                vec![KeyBatch::after(shown, Vec::new())],
            );

            assert_eq!(
                home.written()["passesUpsellSeenCount"]
                    .as_u64()
                    .unwrap_or(0),
                counted,
                "{shown}"
            );
        }
    }

    /// CC `LogoV2.tsx:162` / `CondensedLogo.tsx:35`: the header shows
    /// `useMainLoopModel()`, AppState's model — the one the REPL queries
    /// with — not the main loop override a resumed agent may have set.
    #[test]
    fn the_logo_shows_app_states_model_not_the_override() {
        use crate::utils::test_render::play_keys;
        let _lock = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let original = crate::bootstrap::state::get_main_loop_model_override();
        let (app_states, overrides) = ("claude-sonnet-4-5", "claude-opus-4-6");
        crate::bootstrap::state::set_main_loop_model_override(Some(Some(overrides.into())));
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState {
                main_loop_model: Some(app_states.to_string()),
                ..Default::default()
            },
            None,
        );
        let current_theme = *theme::current();
        let played = play_keys(
            element! {
                ContextProvider(value: Context::owned(current_theme)) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store),
                        children: crate::state::app_state::ProviderChildren::new(|| {
                            element!(Logo).into_any()
                        }),
                    )
                }
            }
            .into_any(),
            (100, 30),
            Vec::new(),
        );
        crate::bootstrap::state::set_main_loop_model_override(original);

        let last = played.frames.last().unwrap().to_string();
        let shown = crate::utils::model::model::render_model_name(app_states);
        let overridden = crate::utils::model::model::render_model_name(overrides);
        assert_ne!(shown, overridden);
        assert!(last.contains(&shown), "{last}");
        assert!(!last.contains(&overridden), "{last}");
    }
}
