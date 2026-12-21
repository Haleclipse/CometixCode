//! Maps to: CC `components/PromptInput/Notifications.tsx` +
//! `context/notifications.tsx` for the main-screen-safe subset.
//!
//! Status rows match CC `NotificationContent`: inline overage/apiKeyHelper/auth/
//! debug/verbose; mounts of root components (`IdeStatusIndicator`, `TokenWarning`,
//! `AutoUpdaterWrapper`, `MemoryUsageIndicator`) and PromptInput-local
//! `SandboxPromptFooterHint`. No parallel `*_footer.rs` adapter layer.

use super::footer_layout_wake::FooterLayoutWake;
use super::prompt_input_footer::PromptFooterIndicator;
use crate::components::auto_updater_wrapper::{
    AutoUpdaterWrapper, auto_update_hint_row_count_from_app,
};
use crate::utils::auto_updater::InstallStatus;

/// Maps to: CC `PromptInput/Notifications.tsx:119-122` `shouldShowAutoUpdater`
/// — defined by its consumer (this file), imported by the wrapper's height
/// helper (O-2: owner direction mirrors CC).
pub fn should_show_auto_updater(
    ide_selection_visible: bool,
    is_updating: bool,
    result_status: Option<InstallStatus>,
) -> bool {
    !ide_selection_visible || is_updating || result_status != Some(InstallStatus::Success)
}
use crate::components::ide_status_indicator::{
    IdeStatusIndicator, ide_hint_row_count, ide_status_indicator_text,
};
use crate::components::token_warning::{TokenWarning, token_warning_hint_row_count};
use crate::context::notifications::use_notifications;
use crate::context::notifications::{NotificationColor, NotificationSegment};
use crate::hooks::notifs::ide_status_indicator::IdeConnectionStatus;
use crate::hooks::use_api_key_verification::VerificationStatus;
use crate::services::compact::auto_compact::is_auto_compact_enabled;
use crate::utils::auth::{
    get_api_key_helper_elapsed_ms, get_configured_api_key_helper, get_subscription_type,
};
use crate::utils::env_utils::is_env_truthy;
use crate::utils::format::format_duration;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::time::Duration;

/// Maps to: CC `Notifications.tsx:49` `FOOTER_TEMPORARY_STATUS_TIMEOUT`, in
/// milliseconds.
pub const FOOTER_TEMPORARY_STATUS_TIMEOUT: u64 = 5000;

/// Maps to: CC `Notifications.tsx` slow apiKeyHelper warning threshold.
pub const API_KEY_HELPER_SLOW_THRESHOLD_MS: u64 = 10_000;

/// Maps to: CC `Notifications.tsx:88` `useMainLoopModel()`: the model the
/// session's API requests use, resolved from AppState.
fn main_loop_model_of(state: &crate::state::app_state_store::AppState) -> String {
    crate::hooks::use_main_loop_model::use_main_loop_model(
        state.main_loop_model.as_deref(),
        state.main_loop_model_for_session.as_deref(),
    )
}

/// Maps to: CC `Notifications.tsx` overage-mode footer row.
pub fn overage_indicator(
    is_in_overage_mode: bool,
    is_team_or_enterprise: bool,
) -> Option<PromptFooterIndicator> {
    if is_in_overage_mode && !is_team_or_enterprise {
        Some(PromptFooterIndicator::dim("Now using extra usage"))
    } else {
        None
    }
}

/// Maps to: CC `Notifications.tsx` auth-error footer row.
pub fn auth_status_indicator(
    api_key_status: VerificationStatus,
    is_remote_mode: bool,
) -> Option<PromptFooterIndicator> {
    if !matches!(
        api_key_status,
        VerificationStatus::Invalid | VerificationStatus::Missing
    ) {
        return None;
    }

    Some(PromptFooterIndicator::colored(
        if is_remote_mode {
            "Authentication error · Try again"
        } else {
            "Not logged in · Run /login"
        },
        NotificationColor::Error,
    ))
}

/// Maps to: CC `Notifications.tsx:306-315` slow apiKeyHelper warning row
/// (inline), from `apiKeyHelperSlow`, the formatted duration.
pub fn api_key_helper_slow_indicator(slow: Option<&str>) -> Option<PromptFooterIndicator> {
    let duration = slow?;
    Some(PromptFooterIndicator::from_segments(vec![
        NotificationSegment::text("apiKeyHelper is taking a while ")
            .with_color(NotificationColor::Warning),
        NotificationSegment::text(format!("({duration})")).with_dim(true),
    ]))
}

/// CC `NotificationContent`'s `apiKeyHelperSlow` state (`Notifications.tsx:240`).
/// The footer height is computed before Notifications renders, so the height
/// and the render read this one value, as the sandbox hint's
/// `SANDBOX_HINT_RECENT` is read (S9-1).
static API_KEY_HELPER_SLOW: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub fn api_key_helper_slow_snapshot() -> Option<String> {
    API_KEY_HELPER_SLOW
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Maps to: CC `Notifications.tsx:246-247` `setSlow(prev => next === prev ?
/// prev : next)`. A visibility flip wakes the footer height owner (whose re-render
/// reaches Notifications); returns whether Notifications must redraw itself:
/// the shown duration changed without a flip, or a flip had no wake.
fn set_api_key_helper_slow(next: Option<String>, wake: Option<&FooterLayoutWake>) -> bool {
    let (changed, flipped) = {
        let mut slow = API_KEY_HELPER_SLOW
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let flipped = slow.is_some() != next.is_some();
        let changed = *slow != next;
        *slow = next;
        (changed, flipped)
    };
    if flipped {
        if let Some(wake) = wake {
            wake.bump();
        }
    }
    // With no wake to carry a flip (a mount outside the Footer), redraw here.
    changed && (!flipped || wake.is_none())
}

/// Height budget for Notifications rows. Wake-dependent rows (apiKeyHelper /
/// memory / sandbox) are read from the module snapshots their rows render
/// from — no mirrored bag (D9).
pub fn direct_footer_row_count(
    has_current_notification: bool,
    verbose: bool,
    is_brief_only: bool,
    main_loop_model: &str,
    api_key_status: VerificationStatus,
    token_usage: u64,
    api_key_helper_slow: bool,
    memory_visible: bool,
    sandbox_hint_visible: bool,
) -> usize {
    let mut count = usize::from(has_current_notification);
    count += usize::from(api_key_helper_slow);
    if !matches!(
        api_key_status,
        VerificationStatus::Invalid | VerificationStatus::Missing
    ) && verbose
    {
        count += 1;
    }
    count += token_warning_hint_row_count(token_usage, main_loop_model, is_brief_only);
    count += usize::from(memory_visible);
    count += usize::from(sandbox_hint_visible);
    count
}

/// CC `Notifications.tsx:89-92` `isShowingCompactMessage`.
pub(super) fn is_showing_compact_message(token_usage: u64, main_loop_model: &str) -> bool {
    crate::services::compact::auto_compact::calculate_token_warning_state(
        token_usage as i64,
        main_loop_model,
    )
    .is_above_warning_threshold
}

/// The resolved main-loop model as a subscribed AppState read.
pub(super) fn use_notifications_main_loop_model(hooks: &mut Hooks) -> String {
    crate::state::app_state::use_app_state(hooks, main_loop_model_of)
}

/// Maps to: CC `components/PromptInput/Notifications.tsx:66-190` `Notifications`
/// and `:199-359` `NotificationContent` row visibility.
/// L1 (React/Ink → iocraft): projects the same visible branches into retained
/// footer height without moving their auth, subscription, or environment policy.
/// `token_usage` is caller-derived from that caller's `messages` prop via
/// [`token_usage_from_messages`] (CC Notifications.tsx:80-83 — not AppState).
/// `auto_updater_result`/`is_auto_updating` are caller-threaded from their
/// REPL/PromptInput owners (CC Notifications.tsx:53-55 props — not AppState).
/// `ide_selection` is the REPL-owned selection state, prop-drilled through
/// PromptInput/Footer (CC Notifications.tsx:60,75 props — not AppState).
pub fn direct_footer_row_count_from_app(
    state: &crate::state::app_state_store::AppState,
    has_current_notification: bool,
    debug: bool,
    api_key_status: VerificationStatus,
    token_usage: u64,
    auto_updater_result: Option<&crate::utils::auto_updater::AutoUpdaterResult>,
    is_auto_updating: bool,
    ide_selection: Option<&crate::hooks::use_ide_selection::IdeSelection>,
) -> usize {
    let sandbox_enabled =
        crate::utils::sandbox::sandbox_adapter::get_sandbox_enabled_setting(&state.settings);
    let sandbox_hint_visible =
        sandbox_enabled && super::sandbox_prompt_footer_hint::sandbox_hint_recent_count() > 0;
    // Both read the snapshots their rows render from.
    let memory_visible = crate::components::memory_usage_indicator::memory_hint_visible_now();
    let api_key_helper_slow = api_key_helper_slow_snapshot().is_some();
    // The same gated read as the component's (`Notifications.tsx:266-270`).
    let is_brief_only = (crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::Kairos,
    ) || crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::KairosBrief,
    )) && state.is_brief_only;
    let mut count = direct_footer_row_count(
        has_current_notification,
        state.verbose,
        is_brief_only,
        &main_loop_model_of(state),
        api_key_status,
        token_usage,
        api_key_helper_slow,
        memory_visible,
        sandbox_hint_visible,
    );
    // Documented deviation from CC's operand order, identical in shape to
    // `prompt_input_footer::bridge_status_indicator_count_from_app`: CC reads
    // an in-memory `getSubscriptionType()`, while the Rust call performs real
    // token-file/keychain/settings IO. `overage_indicator` returns `None`
    // whenever `is_using_overage` is false, so gating on the cheap AppState
    // field first yields an identical result and keeps hot render frames free
    // of auth IO (pinned by `logo_header_hot_path_avoids_uncached_auth_io...`
    // in screens/repl.rs, which only reaches this path now that REPL test
    // harnesses mount a real AppStateProvider).
    if state.claude_ai_limits.is_using_overage {
        let subscription_type = get_subscription_type();
        let is_team_or_enterprise =
            matches!(subscription_type.as_deref(), Some("team" | "enterprise"));
        if overage_indicator(
            state.claude_ai_limits.is_using_overage,
            is_team_or_enterprise,
        )
        .is_some()
        {
            count += 1;
        }
    }
    let is_remote_mode =
        is_env_truthy(crate::utils::process_env::var("CLAUDE_CODE_REMOTE").as_deref());
    if auth_status_indicator(api_key_status, is_remote_mode).is_some() {
        count += 1;
    }
    if debug {
        count += 1;
    }
    let ide_connected = crate::components::ide_status_indicator::ide_client_connected(&state.mcp);
    let ide_status = ide_connected.then_some(IdeConnectionStatus::Connected);
    let ide_rows = ide_hint_row_count(ide_status, ide_selection);
    count += ide_rows;
    count += auto_update_hint_row_count_from_app(
        state,
        auto_updater_result,
        is_auto_updating,
        ide_rows > 0,
    );
    count
}

/// Maps to: CC `Notifications.tsx:80-83` `tokenUsage` useMemo body:
/// `tokenCountFromLastAPIResponse(getMessagesAfterCompactBoundary(messages))`.
pub fn token_usage_from_messages(messages: &[crate::types::message::Message]) -> u64 {
    let messages_for_token_count =
        crate::utils::messages::get_messages_after_compact_boundary(messages);
    crate::utils::tokens::token_count_from_last_api_response(&messages_for_token_count).max(0)
        as u64
}

fn notification_color(color: Option<NotificationColor>, theme: &Theme) -> Color {
    match color {
        Some(NotificationColor::Error) => theme.error,
        Some(NotificationColor::Warning) => theme.warning,
        Some(NotificationColor::Success) => theme.success,
        Some(NotificationColor::Claude) => theme.claude,
        Some(NotificationColor::Text) => theme.text,
        Some(NotificationColor::Ide) => theme.ide,
        Some(NotificationColor::Suggestion) => theme.suggestion,
        Some(NotificationColor::FastMode) => theme.fast_mode,
        None => theme.inactive,
    }
}

#[derive(Default, Props)]
pub struct NotificationsProps {
    /// Maps to: CC `NotificationsProps.apiKeyStatus`, passed from REPL through
    /// PromptInput rather than read from AppState.
    pub api_key_status: VerificationStatus,
    /// Maps to: CC `NotificationsProps.autoUpdaterResult` (Notifications.tsx:53)
    /// — REPL-owned state, prop-drilled through PromptInput/Footer.
    pub auto_updater_result: Option<crate::utils::auto_updater::AutoUpdaterResult>,
    /// Maps to: CC `NotificationsProps.isAutoUpdating` (Notifications.tsx:54)
    /// — PromptInput-owned state.
    pub is_auto_updating: bool,
    /// Maps to: CC `NotificationsProps.onAutoUpdaterResult` (Notifications.tsx:58)
    /// — REPL `setAutoUpdaterResult`, forwarded to `AutoUpdaterWrapper`.
    pub on_auto_updater_result: Handler<crate::utils::auto_updater::AutoUpdaterResult>,
    /// Maps to: CC `NotificationsProps.onChangeIsUpdating` (Notifications.tsx:59)
    /// — PromptInput `setIsAutoUpdating`, forwarded to `AutoUpdaterWrapper`.
    pub on_change_is_updating: Handler<bool>,
    /// Maps to: CC `NotificationsProps.debug`, forwarded from REPL launch props.
    pub debug: bool,
    /// Maps to: CC NotificationsProps.messages (Notifications.tsx:57,72).
    pub messages: std::sync::Arc<Vec<crate::types::message::Message>>,
    /// Maps to: CC `NotificationsProps.ideSelection` (Notifications.tsx:60,75)
    /// — REPL-owned state (REPL.tsx:1111), prop-drilled through
    /// PromptInput/Footer; never read from AppState.
    pub ide_selection: Option<crate::hooks::use_ide_selection::IdeSelection>,
    /// Maps to: CC `NotificationsProps.isInputWrapped` (Notifications.tsx:62,77,
    /// default false), from PromptInputFooter (PromptInputFooter.tsx:217), for
    /// the external-editor hint.
    pub is_input_wrapped: bool,
    /// Maps to: CC `NotificationsProps.isNarrow` (Notifications.tsx:63,78,
    /// default false), from PromptInputFooter's `columns < 80`
    /// (PromptInputFooter.tsx:218).
    pub is_narrow: bool,
}

#[component]
pub fn Notifications(
    props: &NotificationsProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // Maps to: CC `Notifications.tsx:95` `useNotifications()`.
    let notifications = use_notifications(&mut hooks);
    // Maps to: CC `Notifications.tsx:98-110`: CwdChanged/FileChanged hook
    // feedback shows as the `env-hook` notification; the notifier is set on
    // mount and cleared on unmount.
    let _env_hook_notifier = hooks.use_state({
        let notifications = notifications.clone();
        move || {
            crate::utils::hooks::file_changed_watcher::EnvHookNotifierRegistration::register(
                std::sync::Arc::new(move |text: String, is_error: bool| {
                    notifications.clone().add_notification(
                        crate::hooks::notifs::env_hook::env_hook_notification(text, is_error),
                    );
                }),
            )
        }
    });
    // Maps to: CC `useNotification()` — `useAppState(s => s.notifications.current)`.
    let notification = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state.notifications.current.clone()
    });
    let verbose = crate::state::app_state::use_app_state(&mut hooks, |state| state.verbose);
    // Maps to: CC `Notifications.tsx:266-270`: read under the brief build
    // features only (constant for the process, so the hook order is stable).
    let is_brief_only = if crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::Kairos,
    ) || crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::KairosBrief,
    ) {
        crate::state::app_state::use_app_state(&mut hooks, |state| state.is_brief_only)
    } else {
        false
    };
    let main_loop_model = use_notifications_main_loop_model(&mut hooks);
    // Maps to: CC Notifications.tsx:75 — ideSelection arrives as a prop from
    // the REPL owner; only the connected status derives from AppState.mcp
    // (CC `useIdeConnectionStatus(mcpClients)`).
    let ide_selection = props.ide_selection.clone();
    let ide_connected = crate::state::app_state::use_app_state(&mut hooks, |state| {
        crate::components::ide_status_indicator::ide_client_connected(&state.mcp)
    });
    let api_key_status = props.api_key_status;
    let is_in_overage_mode = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state.claude_ai_limits.is_using_overage
    });
    let debug = props.debug;
    // Maps to: CC Notifications.tsx:80-83 tokenUsage useMemo. Dependency is the
    // messages Arc identity, matching CC's `[messages]` reference-equality dep.
    let token_usage = hooks.use_memo(
        {
            let messages = std::sync::Arc::clone(&props.messages);
            move || token_usage_from_messages(&messages)
        },
        std::sync::Arc::as_ptr(&props.messages) as usize,
    );
    // Maps to: CC `Notifications.tsx:130-166`: the external-editor hint while
    // the input is wrapped. The compact check (a config read) last: the
    // result is the same.
    let external_editor = crate::utils::prompt_editor::get_external_editor();
    let external_editor_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "chat:externalEditor",
        crate::keybindings::types::ContextName::Chat,
        "ctrl+g",
    );
    let should_show_external_editor_hint = props.is_input_wrapped
        && external_editor.is_some()
        && !matches!(
            api_key_status,
            VerificationStatus::Invalid | VerificationStatus::Missing
        )
        && !is_showing_compact_message(token_usage, &main_loop_model);
    let external_editor_hint = external_editor
        .as_deref()
        .filter(|_| should_show_external_editor_hint)
        .map(|editor| {
            crate::hooks::notifs::external_editor_hint::external_editor_hint_notification(
                editor,
                &external_editor_shortcut,
            )
        });
    hooks.use_effect(
        {
            let mut notifications = notifications.clone();
            move || match external_editor_hint {
                Some(notification) => {
                    crate::services::analytics::log_event(
                        "tengu_external_editor_hint_shown",
                        serde_json::json!({}),
                    );
                    notifications.add_notification(notification);
                }
                None => notifications.remove_notification(
                    crate::hooks::notifs::external_editor_hint::EXTERNAL_EDITOR_HINT_KEY,
                ),
            }
        },
        (should_show_external_editor_hint, external_editor),
    );
    let is_remote_mode =
        is_env_truthy(crate::utils::process_env::var("CLAUDE_CODE_REMOTE").as_deref());
    // Same documented operand-order deviation as
    // `direct_footer_row_count_from_app` / the bridge indicator: CC's
    // `getSubscriptionType()` is an in-memory read, the Rust one performs
    // token-file/keychain/settings IO. `overage_indicator` is `None` whenever
    // `is_in_overage_mode` is false, so the cheap AppState gate runs first and
    // hot frames stay free of auth IO. Result is identical.
    let is_team_or_enterprise = is_in_overage_mode
        && matches!(
            get_subscription_type().as_deref(),
            Some("team" | "enterprise")
        );
    let theme = hooks.use_context::<Theme>();

    // Maps to: CC NotificationContent `apiKeyHelperSlow` + 1s poll
    // (Notifications.tsx:240-253). The value lives in `API_KEY_HELPER_SLOW`;
    // the PromptInput-scoped FooterLayoutWake is bumped on slow-visibility
    // flips only, so the height budget re-computes without waking AppStore,
    // and a new duration while shown redraws only this component.
    let footer_layout_wake = hooks
        .try_use_context::<FooterLayoutWake>()
        .map(|wake| wake.clone());
    let mut api_key_helper_redraw = hooks.use_state(|| 0u64);
    hooks.use_future({
        let footer_layout_wake = footer_layout_wake.clone();
        async move {
            // CC `:242`: no interval unless a helper is configured; then a
            // value left by an earlier mount is cleared. With one configured,
            // that value shows until the first tick (up to 1 s) where CC's
            // state starts null: the snapshot outlives a remount, which this
            // port does on every submit, where clearing it would flash the
            // row; CC remounts only around suggestions, help and dialogs.
            if get_configured_api_key_helper().is_none() {
                set_api_key_helper_slow(None, footer_layout_wake.as_ref());
                return;
            }
            loop {
                futures_timer::Delay::new(Duration::from_secs(1)).await;
                let ms = get_api_key_helper_elapsed_ms();
                let next =
                    (ms >= API_KEY_HELPER_SLOW_THRESHOLD_MS).then(|| format_duration(ms, None));
                if set_api_key_helper_slow(next, footer_layout_wake.as_ref()) {
                    api_key_helper_redraw.set(api_key_helper_redraw.get().wrapping_add(1));
                }
            }
        }
    });

    let api_key_helper_slow = api_key_helper_slow_snapshot();

    let mut head_rows: Vec<FooterRow> = Vec::new();
    let mut mid_rows: Vec<FooterRow> = Vec::new();
    let mut tail_rows: Vec<FooterRow> = Vec::new();

    if let Some(current) = notification {
        let segments = if current.segments.is_empty() {
            vec![NotificationSegment::text(current.text.clone())]
        } else {
            current.segments.clone()
        };
        head_rows.push(FooterRow {
            segments,
            inverse: false,
            default_color: current.color,
        });
    }

    if let Some(indicator) = overage_indicator(is_in_overage_mode, is_team_or_enterprise) {
        head_rows.push(FooterRow::from_indicator(indicator));
    }

    if let Some(indicator) = api_key_helper_slow_indicator(api_key_helper_slow.as_deref()) {
        mid_rows.push(FooterRow::from_indicator(indicator));
    }

    if let Some(indicator) = auth_status_indicator(api_key_status, is_remote_mode) {
        tail_rows.push(FooterRow::from_indicator(indicator));
    }
    if debug {
        tail_rows.push(FooterRow::from_indicator(PromptFooterIndicator::colored(
            "Debug mode",
            NotificationColor::Warning,
        )));
    }
    if !matches!(
        api_key_status,
        VerificationStatus::Invalid | VerificationStatus::Missing
    ) && verbose
    {
        tail_rows.push(FooterRow::from_indicator(PromptFooterIndicator::dim(
            format!("{token_usage} tokens"),
        )));
    }

    let ide_status = ide_connected.then_some(IdeConnectionStatus::Connected);
    let ide_visible = ide_status_indicator_text(ide_status, ide_selection.as_ref()).is_some();
    // Maps to: CC Notifications.tsx:119-122 — gate from the prop-drilled
    // REPL/PromptInput values (no AppState involvement).
    let show_auto_updater = should_show_auto_updater(
        ide_visible,
        props.is_auto_updating,
        props.auto_updater_result.as_ref().map(|r| r.status),
    );
    // Maps to: CC `showSuccessMessage={!isShowingCompactMessage}`.
    let show_success = !is_showing_compact_message(token_usage, &main_loop_model);

    element! {
        // Maps to: CC Notifications.tsx:170-175 — rows right-aligned beside
        // the left column, left-aligned below it when narrow; the column
        // keeps its width and clips only horizontally.
        View(
            flex_direction: FlexDirection::Column,
            align_items: if props.is_narrow { AlignItems::FLEX_START } else { AlignItems::FLEX_END },
            flex_shrink: 0.0f32,
            overflow_x: Overflow::Hidden,
        ) {
            // CC order: Ide → notif/overage → apiKeyHelper → auth/debug/verbose
            // → TokenWarning → AutoUpdater → Memory → Sandbox.
            IdeStatusIndicator(
                ide_status: ide_status,
                ide_selection: ide_selection,
            )
            #(head_rows.into_iter().map(|row| footer_row_view(row, &theme)))
            #(mid_rows.into_iter().map(|row| footer_row_view(row, &theme)))
            #(tail_rows.into_iter().map(|row| footer_row_view(row, &theme)))
            #(if !is_brief_only {
                Some(element! {
                    TokenWarning(
                        token_usage: token_usage as i64,
                        model: main_loop_model.clone(),
                        auto_compact_enabled: Some(is_auto_compact_enabled()),
                    )
                })
            } else {
                None
            })
            #(if show_auto_updater {
                // Maps to: CC Notifications.tsx:343-349 — forward the CC
                // callback/value props; showSuccessMessage={!isShowingCompactMessage}.
                Some(element! {
                    AutoUpdaterWrapper(
                        is_updating: props.is_auto_updating,
                        auto_updater_result: props.auto_updater_result.clone(),
                        on_auto_updater_result: props.on_auto_updater_result.clone(),
                        on_change_is_updating: props.on_change_is_updating.clone(),
                        show_success_message: show_success,
                        verbose: verbose,
                    )
                })
            } else {
                None
            })
            crate::components::memory_usage_indicator::MemoryUsageIndicator
            super::sandbox_prompt_footer_hint::SandboxPromptFooterHint
        }
    }
    .into_any()
}

fn footer_row_view(row: FooterRow, theme: &Theme) -> AnyElement<'static> {
    let FooterRow {
        segments,
        inverse,
        default_color,
    } = row;
    element! {
        View(
            flex_direction: FlexDirection::Row,
            height: 1u32,
            flex_shrink: 1.0f32,
            overflow: Overflow::Hidden,
        ) {
            #(segments.into_iter().map(|segment| {
                // A segment's `dim` is a `<Text dimColor>` span: ThemedText
                // resolves it to `inactive` over any `color`
                // (`ThemedText.tsx:108-113`), not SGR 2.
                let segment_color = if segment.dim {
                    theme.inactive
                } else {
                    notification_color(segment.color.or(default_color), theme)
                };
                // CC renders the text in an Ink `<Text>`, which passes ANSI
                // through: a result like the fast-mode toggle's colored bolt
                // or `/model`'s `chalk.bold` keeps its styling.
                element! {
                    Ansi(
                        content: segment.text.clone(),
                        color: Some(segment_color),
                        invert: inverse,
                        wrap: TextWrap::NoWrap,
                    )
                }
            }))
        }
    }
    .into_any()
}

struct FooterRow {
    segments: Vec<NotificationSegment>,
    inverse: bool,
    default_color: Option<NotificationColor>,
}

impl FooterRow {
    fn from_indicator(indicator: PromptFooterIndicator) -> Self {
        Self {
            segments: indicator.segments,
            inverse: indicator.inverse,
            default_color: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::auto_updater::{AutoUpdaterResult, InstallStatus};
    use crate::utils::secure_storage::plain_text_storage::get_storage_file_name;
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK, TestEnvGuard};
    use std::path::PathBuf;

    const NOTIFICATIONS_RUNTIME_ENV_KEYS: &[&str] = &[
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_UNIX_SOCKET",
        "CLAUDE_CODE_API_KEY_FILE_DESCRIPTOR",
        "CLAUDE_CODE_MANAGED_SETTINGS_PATH",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
        "CLAUDE_CODE_REMOTE",
        "CLAUDE_CODE_SIMPLE",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_FOUNDRY",
        "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_CONFIG_DIR",
        "NODE_ENV",
    ];

    struct NotificationsRuntimeFixture {
        _lock: TestEnvGuard<'static>,
        previous_env: Vec<EnvVarGuard>,
        previous_config: Option<crate::utils::config::GlobalConfig>,
        previous_cwd: PathBuf,
        project: Option<PinnedProjectDir>,
        previous_allowed_sources: Vec<String>,
        previous_flag_settings_path: Option<PathBuf>,
        previous_flag_settings_inline: Option<serde_json::Value>,
        root: PathBuf,
    }

    impl NotificationsRuntimeFixture {
        fn new(subscription_type: Option<&str>, remote: bool) -> Self {
            let lock = TEST_ENV_LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let previous_env = NOTIFICATIONS_RUNTIME_ENV_KEYS
                .iter()
                .map(|key| EnvVarGuard::unset(*key))
                .collect::<Vec<_>>();
            let previous_cwd = std::env::current_dir().expect("current cwd");
            let previous_allowed_sources = crate::bootstrap::state::get_allowed_setting_sources();
            let previous_flag_settings_path = crate::bootstrap::state::get_flag_settings_path();
            let previous_flag_settings_inline = crate::bootstrap::state::get_flag_settings_inline();
            let previous_config = crate::utils::config::replace_test_global_config(Some(
                crate::utils::config::GlobalConfig::default(),
            ));
            let root = std::env::temp_dir().join(format!(
                "cometix-notifications-runtime-{}",
                uuid::Uuid::new_v4().simple()
            ));
            let workspace = root.join("workspace");
            std::fs::create_dir_all(workspace.join(".claude"))
                .expect("create notifications fixture");

            crate::utils::process_env::set("CLAUDE_CONFIG_DIR", &root);
            crate::utils::process_env::set(
                "CLAUDE_CODE_MANAGED_SETTINGS_PATH",
                root.join("missing-managed-settings.json"),
            );
            if remote {
                crate::utils::process_env::set("CLAUDE_CODE_REMOTE", "1");
            }
            std::env::set_current_dir(&workspace).expect("set notifications fixture cwd");
            let project = Some(PinnedProjectDir::at(&workspace));
            crate::bootstrap::state::set_allowed_setting_sources(vec![
                "userSettings".to_string(),
                "projectSettings".to_string(),
                "localSettings".to_string(),
            ]);
            crate::bootstrap::state::set_flag_settings_path(None);
            crate::bootstrap::state::set_flag_settings_inline(None);
            crate::bootstrap::state::reset_auth_file_descriptor_caches_for_testing();
            crate::services::mock_rate_limits::reset_for_test();
            crate::utils::secure_storage::mac_os_keychain_helpers::clear_keychain_cache();
            std::fs::write(root.join("settings.json"), b"{}")
                .expect("write notifications settings fixture");
            if let Some(subscription_type) = subscription_type {
                std::fs::write(
                    root.join(get_storage_file_name()),
                    serde_json::to_vec(&serde_json::json!({
                        "claudeAiOauth": {
                            "accessToken": "notifications-test-token",
                            "refreshToken": "notifications-refresh-token",
                            "expiresAt": 4_102_444_800_000u64,
                            "scopes": ["user:inference"],
                            "subscriptionType": subscription_type,
                            "rateLimitTier": null
                        }
                    }))
                    .expect("serialize notifications credentials fixture"),
                )
                .expect("write notifications credentials fixture");
            }

            Self {
                _lock: lock,
                previous_env,
                previous_config,
                previous_cwd,
                project,
                previous_allowed_sources,
                previous_flag_settings_path,
                previous_flag_settings_inline,
                root,
            }
        }
    }

    impl Drop for NotificationsRuntimeFixture {
        fn drop(&mut self) {
            crate::bootstrap::state::set_allowed_setting_sources(
                self.previous_allowed_sources.clone(),
            );
            crate::bootstrap::state::set_flag_settings_path(
                self.previous_flag_settings_path.clone(),
            );
            crate::bootstrap::state::set_flag_settings_inline(
                self.previous_flag_settings_inline.clone(),
            );
            let _ = crate::utils::config::replace_test_global_config(self.previous_config.take());
            let _ = std::env::set_current_dir(&self.previous_cwd);
            drop(self.project.take());
            drop(std::mem::take(&mut self.previous_env));
            crate::services::mock_rate_limits::reset_for_test();
            crate::utils::secure_storage::mac_os_keychain_helpers::clear_keychain_cache();
            crate::bootstrap::state::reset_auth_file_descriptor_caches_for_testing();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn direct_footer_row_count_includes_memory_wake_channel() {
        assert_eq!(
            direct_footer_row_count(
                false,
                false,
                false,
                "claude-sonnet-4-5",
                VerificationStatus::Valid,
                0,
                false,
                true,
                false,
            ),
            1
        );
        assert_eq!(
            direct_footer_row_count(
                false,
                false,
                false,
                "claude-sonnet-4-5",
                VerificationStatus::Valid,
                0,
                false,
                false,
                false,
            ),
            0
        );
    }

    #[test]
    fn notifications_overage_gate_uses_canonical_subscription_state() {
        let _runtime = NotificationsRuntimeFixture::new(Some("team"), false);
        assert_eq!(get_subscription_type().as_deref(), Some("team"));

        let mut initial = crate::state::app_state_store::AppState::default();
        initial.claude_ai_limits =
            std::sync::Arc::new(crate::services::claude_ai_limits::ClaudeAiLimits {
                is_using_overage: true,
                ..Default::default()
            });
        let store = crate::state::store::AppStore::new(initial, None);
        let text = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        Notifications(
                            api_key_status: VerificationStatus::Valid,
                        )
                    }.into_any()),
                )
            }
        }
        .render(Some(120))
        .to_string();
        assert!(
            !text.contains("Now using extra usage"),
            "team subscription must suppress overage row; canvas=\n{text}"
        );
    }

    /// Maps to: CC Notifications.tsx:119-122 gate + the child render bodies —
    /// the height row is driven by the REPL-owned result / PromptInput-owned
    /// isAutoUpdating values (plus AppState verbose), not stale AppState. A
    /// success result renders an empty row as executed (committed-null
    /// updateSemver), so it counts 0 unless verbose adds the versions row;
    /// failure statuses and in-flight installs count 1.
    #[test]
    fn auto_update_height_counts_as_executed_rows_from_owner_threaded_values() {
        let state = crate::state::app_state_store::AppState::default();
        let success = AutoUpdaterResult {
            version: Some("1.0.0".into()),
            status: InstallStatus::Success,
            notifications: Vec::new(),
        };
        let failure = AutoUpdaterResult {
            version: Some("1.0.0".into()),
            status: InstallStatus::InstallFailed,
            notifications: Vec::new(),
        };
        assert_eq!(
            auto_update_hint_row_count_from_app(&state, Some(&success), false, false),
            0,
            "success copy never commits (CC render-phase discard)"
        );
        assert_eq!(
            auto_update_hint_row_count_from_app(&state, Some(&failure), false, false),
            1
        );
        assert_eq!(
            auto_update_hint_row_count_from_app(&state, None, true, false),
            1
        );
        assert_eq!(
            auto_update_hint_row_count_from_app(&state, None, false, false),
            0
        );

        let mut verbose_state = crate::state::app_state_store::AppState::default();
        verbose_state.verbose = true;
        assert_eq!(
            auto_update_hint_row_count_from_app(&verbose_state, Some(&success), false, false),
            1,
            "verbose renders the versions row whenever the child gate passes"
        );
        assert_eq!(
            auto_update_hint_row_count_from_app(&verbose_state, Some(&success), false, true),
            0,
            "a visible ⧉ ide row suppresses the success auto-updater row \
             (CC Notifications.tsx:119-122 shouldShowAutoUpdater)"
        );
    }
}
