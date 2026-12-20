//! Maps to: CC `components/PromptInput/PromptInputFooter.tsx`.
//!
//! Cometix keeps this footer in normal document flow for the main-screen /
//! native-scrollback path. It mirrors the official layout (a left column of
//! the optional status line over the left-side mode/hints, beside — or, under
//! 80 columns, above — the notifications) while keeping status-line command
//! execution as the only command-hook special case, with no fullscreen/overlay
//! behavior.

use super::{
    input_modes::PromptInputMode, notifications,
    prompt_input_footer_left_side::PromptInputFooterLeftSide,
};
use crate::components::status_line::{
    StatusLine, status_line_should_display, status_line_should_render,
};
use crate::context::notifications::{NotificationColor, NotificationSegment};
use crate::hooks::use_api_key_verification::VerificationStatus;
use crate::state::app_state::use_app_state;
use crate::types::permissions::PermissionMode;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// Shared segmented footer-row payload (Notifications inline rows + Bridge).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptFooterIndicator {
    pub text: String,
    pub segments: Vec<NotificationSegment>,
    /// Official footer pills can use inverse styling when selected.
    pub inverse: bool,
}

impl PromptFooterIndicator {
    pub(crate) fn from_segments(segments: Vec<NotificationSegment>) -> Self {
        Self::from_segments_with_inverse(segments, false)
    }

    pub(crate) fn from_segments_with_inverse(
        segments: Vec<NotificationSegment>,
        inverse: bool,
    ) -> Self {
        let text = segments
            .iter()
            .map(|segment| segment.text.as_str())
            .collect();
        Self {
            text,
            segments,
            inverse,
        }
    }

    pub(crate) fn dim(text: impl Into<String>) -> Self {
        let text = text.into();
        Self::from_segments(vec![NotificationSegment::text(text).with_dim(true)])
    }

    pub(crate) fn inactive(text: impl Into<String>) -> Self {
        Self::from_segments(vec![NotificationSegment::text(text)])
    }

    pub(crate) fn colored(text: impl Into<String>, color: NotificationColor) -> Self {
        Self::from_segments(vec![NotificationSegment::text(text).with_color(color)])
    }
}

#[derive(Default, Props)]
pub struct FooterProps {
    /// Maps to: CC `PromptInputFooter.apiKeyStatus` → `Notifications`.
    pub api_key_status: VerificationStatus,
    /// Maps to: CC `PromptInputFooter.tsx:46` `autoUpdaterResult` (REPL-owned),
    /// forwarded to `Notifications` (`:208`).
    pub auto_updater_result: Option<crate::utils::auto_updater::AutoUpdaterResult>,
    /// Maps to: CC `PromptInputFooter.tsx:47` `isAutoUpdating` (PromptInput-owned).
    pub is_auto_updating: bool,
    /// Maps to: CC `PromptInputFooter.tsx:49` `onAutoUpdaterResult`.
    pub on_auto_updater_result: Handler<crate::utils::auto_updater::AutoUpdaterResult>,
    /// Maps to: CC `PromptInputFooter.tsx:50` `onChangeIsUpdating`.
    pub on_change_is_updating: Handler<bool>,
    /// Maps to: CC `PromptInputFooter.tsx:63` `ideSelection` (REPL-owned),
    /// forwarded to `Notifications` (`:215`).
    pub ide_selection: Option<crate::hooks::use_ide_selection::IdeSelection>,
    /// Maps to: CC `PromptInputFooter.tsx:67` `messages` prop, forwarded to
    /// `Notifications` (`:212`) for its component-local tokenUsage derivation.
    pub messages: std::sync::Arc<Vec<crate::types::message::Message>>,
    /// Maps to: CC `PromptInputFooter.tsx:66` `isInputWrapped`, forwarded to
    /// `Notifications` (`:217`) for the external-editor hint.
    pub is_input_wrapped: bool,
    /// Maps to: CC `PromptInputFooter` → `Notifications.debug` prop flow.
    pub debug: bool,
    pub exit_hint: Option<String>,
    pub suppress_hint: bool,
    pub is_searching: bool,
    /// Maps to: CC `PromptInputFooter` `historyQuery` + `setHistoryQuery`
    /// (PromptInput.tsx:3075-3076), passed through to the left side.
    pub history_query: Option<State<String>>,
    pub history_failed_match: bool,
    pub is_loading: bool,
    pub permission_mode: PermissionMode,
    pub status_indicator_count: usize,
    pub teammate_count: usize,
    /// Maps to: CC `PromptInputFooter.tsx:58-60` `tasksSelected` /
    /// `teamsSelected` / `bridgeSelected`, which PromptInput derives from the
    /// effective `footerItemSelected` (`PromptInput.tsx:663-682`), so a pill
    /// that stopped rendering is never drawn selected. `tmuxSelected` is
    /// ant-only (Tungsten) and has no footer item here.
    pub tasks_selected: bool,
    pub teams_selected: bool,
    pub bridge_selected: bool,
    /// Maps to: CC `PromptInputFooter.tsx` `teammateFooterIndex`, passed to the
    /// left side (`:194`).
    pub teammate_footer_index: usize,
    pub vim_mode: Option<String>,
    pub mode: PromptInputMode,
    pub is_pasting: bool,
}

/// CC's footer has fullscreen-only branches for its `flexShrink:0` bottom
/// slot: the status line dropped on a short terminal
/// (`PromptInputFooter.tsx:118-122`), `Notifications` left out of the footer
/// (`:205`), and an empty mode indicator holding its row
/// (`PromptInputFooterLeftSide.tsx:609-611`). Cometix renders inline even
/// when the fullscreen env is on (the internal audience's default), so each
/// keeps its call behind this stub. The suggestions overlay (`:137-157`) is
/// PromptInput's own branch.
pub(super) const FULLSCREEN_FOOTER: bool = false;

/// Maps to: CC `PromptInputFooter.tsx:117` `isNarrow`.
pub fn footer_is_narrow(columns: u16) -> bool {
    columns < 80
}

/// Maps to: CC `PromptInputFooter.tsx:121-122` `isShort`.
pub fn footer_is_short(rows: u16) -> bool {
    FULLSCREEN_FOOTER && crate::utils::fullscreen::is_fullscreen_env_enabled() && rows < 24
}

/// Maps to: CC `PromptInputFooter.tsx:205` `isFullscreen ? null :
/// <Notifications …/>`.
fn footer_shows_notifications() -> bool {
    !(FULLSCREEN_FOOTER && crate::utils::fullscreen::is_fullscreen_env_enabled())
}

/// The footer's fixed height, from CC's layout (`PromptInputFooter.tsx:167-226`):
/// a left column of the status line over the left side, and a right box of
/// `Notifications` beside the bridge indicator. Wide, the two sit side by
/// side; narrow (`isNarrow`), the right box goes below the left column.
///
/// The height budget in `prompt_input/mod.rs` MUST call this with the same
/// arguments: a row the component renders that the budget does not count
/// squeezes the input out (the 2026-08-07 collapse, "2 tasks" under a status
/// line).
///
/// `status_line_rows` follows the MOUNT (`status_line_should_render`), not the
/// text: Cometix's `StatusLine` reserves its row while the command has not
/// produced text yet, as CC does only in fullscreen (`StatusLine.tsx:393-406`,
/// "a 0→1 row change when the command finishes steals a row"; inline CC
/// renders nothing then — a deviation, see `StatusLine`). The hint is
/// suppressed on SETTINGS (`PromptInputFooter.tsx:135-136`), so counting the
/// text instead collapsed the prompt box while a configured status line was
/// loading.
///
/// `left_side_rows` is `prompt_input_footer_left_side::left_side_row_count`.
pub fn footer_height_for(
    is_narrow: bool,
    status_line_rows: usize,
    left_side_rows: usize,
    notification_row_count: usize,
    status_indicator_count: usize,
) -> usize {
    let left = status_line_rows + left_side_rows;
    let notification_row_count = if footer_shows_notifications() {
        notification_row_count
    } else {
        0
    };
    let right = notification_row_count.max(status_indicator_count);
    if is_narrow {
        left + right
    } else {
        left.max(right)
    }
}

#[component]
pub fn Footer(props: &FooterProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    // Maps to: CC `Notifications.tsx:98-110`: CwdChanged/FileChanged hook
    // feedback shows as the `env-hook` notification, the notifier set while
    // `Notifications` is mounted. CC mounts it with every footer body
    // (`PromptInputFooter.tsx:205-206`); this port mounts `Notifications`
    // only while it has a row to show, so the notifier lives here, set on
    // this footer's mount and cleared on its unmount.
    let notifications = crate::context::notifications::use_notifications(&mut hooks);
    // The external-editor hint's writer (below); `notifications` moves into
    // the notifier.
    let mut notifications_for_hint = notifications.clone();
    let _env_hook_notifier = hooks.use_state(move || {
        crate::utils::hooks::file_changed_watcher::EnvHookNotifierRegistration::register(
            std::sync::Arc::new(move |text: String, is_error: bool| {
                let notification = crate::context::notifications::Notification::text(
                    "env-hook",
                    text,
                    if is_error {
                        crate::context::notifications::NotificationPriority::Medium
                    } else {
                        crate::context::notifications::NotificationPriority::Low
                    },
                )
                .with_timeout_ms(if is_error { 8000 } else { 5000 });
                let notification = if is_error {
                    notification.with_color(crate::context::notifications::NotificationColor::Error)
                } else {
                    notification
                };
                notifications.clone().add_notification(notification);
            }),
        )
    });
    // Maps to: CC `Notifications.tsx:80-92`, `:130-163`: the external-editor
    // hint, kept here for the notifier's reason above.
    let hint_main_loop_model = notifications::use_notifications_main_loop_model(&mut hooks);
    // Maps to: CC Notifications.tsx:80-83 tokenUsage useMemo ([messages]
    // identity dep); the hint and the retained footer height budget below
    // read the same value.
    let token_usage = hooks.use_memo(
        {
            let messages = std::sync::Arc::clone(&props.messages);
            move || notifications::token_usage_from_messages(&messages)
        },
        std::sync::Arc::as_ptr(&props.messages) as usize,
    );
    let external_editor = crate::utils::prompt_editor::get_external_editor();
    let external_editor_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "chat:externalEditor",
        crate::keybindings::types::ContextName::Chat,
        "ctrl+g",
    );
    // The compact check (a config read) last: the result is the same.
    let should_show_external_editor_hint = props.is_input_wrapped
        && external_editor.is_some()
        && !matches!(
            props.api_key_status,
            VerificationStatus::Invalid | VerificationStatus::Missing
        )
        && !notifications::is_showing_compact_message(token_usage, &hint_main_loop_model);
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
        move || match external_editor_hint {
            Some(notification) => {
                crate::services::analytics::log_event(
                    "tengu_external_editor_hint_shown",
                    serde_json::json!({}),
                );
                notifications_for_hint.add_notification(notification);
            }
            None => notifications_for_hint.remove_notification(
                crate::hooks::notifs::external_editor_hint::EXTERNAL_EDITOR_HINT_KEY,
            ),
        },
        (should_show_external_editor_hint, external_editor),
    );
    // Maps to: CC StatusLine.tsx:195 `useAppState(s => s.statusLineText)` +
    // PromptInputFooter.tsx:136 `statusLineShouldDisplay(settings)` — both
    // re-derived from live AppState per render, never snapshotted.
    let status_line_text =
        use_app_state(&mut hooks, |state| state.status_line_text.clone()).unwrap_or_default();
    let status_line_configured = use_app_state(&mut hooks, |state| {
        status_line_should_display(&state.settings)
    });
    // Rows `Notifications` renders directly (CC NotificationContent). Computed
    // here (component-owned) from the same contexts Notifications reads, so
    // every mount point — production or test harness — stays consistent.
    // Maps to: CC `useNotification()` reading `AppState.notifications.current`.
    // Read through the subscribed selector, not through `use_notifications`:
    // that writer carries no subscription, so a notification arriving from a
    // background task would not wake this footer.
    let has_current_notification = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state.notifications.current.is_some()
    });
    // Height computers read the PromptInput-scoped wake epoch (L1
    // `PromptInput-scoped footer layout wake`, PORTING.md): the flip bump
    // wakes the PromptInput owner, which re-renders this Footer; the epoch
    // read keeps both height sites (this one and prompt_input/mod.rs) on the
    // same carrier.
    let _footer_layout_epoch = hooks
        .try_use_context::<super::footer_layout_wake::FooterLayoutWake>()
        .map(|wake| wake.epoch())
        .unwrap_or(0);
    // The non-AppState inputs are captured by value: the selector is retained
    // by the subscription hook so it can re-project off-render, and it is
    // re-boxed every render, so each pass still closes over that pass's props.
    let notification_row_count = {
        let debug = props.debug;
        let api_key_status = props.api_key_status;
        let auto_updater_result = props.auto_updater_result.clone();
        let is_auto_updating = props.is_auto_updating;
        let ide_selection = props.ide_selection.clone();
        crate::state::app_state::use_app_state(&mut hooks, move |state| {
            notifications::direct_footer_row_count_from_app(
                state,
                has_current_notification,
                debug,
                api_key_status,
                token_usage,
                auto_updater_result.as_ref(),
                is_auto_updating,
                ide_selection.as_ref(),
            )
        })
    };
    // Maps to: CC `PromptInputFooter.tsx:110-122`.
    let (columns, rows) = hooks.use_terminal_size();
    let is_narrow = footer_is_narrow(columns);
    let is_short = footer_is_short(rows);
    // CC `:135-136`.
    let suppress_hint = props.suppress_hint || status_line_configured || props.is_searching;
    let exit_hint_visible = props.exit_hint.is_some();
    // CC `:174-178`.
    let has_status_line = status_line_should_render(
        props.mode,
        is_short,
        exit_hint_visible,
        props.is_pasting,
        status_line_configured,
    );
    // The left side's tasks part and hints, read as `ModeIndicator` reads
    // them.
    let tasks_state = use_app_state(
        &mut hooks,
        super::prompt_input_footer_left_side::tasks_footer_state,
    );
    let has_task_items =
        crate::hooks::use_tasks_v2::use_tasks_v2(&mut hooks).is_some_and(|tasks| !tasks.is_empty());
    // The left side's own flags (`PromptInputFooterLeftSide.tsx:162`, `:181`).
    let show_vim = props.vim_mode.as_deref() == Some("INSERT") && !props.is_searching;
    let status_line_rows = if has_status_line {
        crate::components::status_line::status_line_row_count(Some(status_line_text.as_str()))
    } else {
        0
    };
    let left_side_rows = super::prompt_input_footer_left_side::left_side_row_count(
        &tasks_state,
        exit_hint_visible,
        props.is_pasting,
        props.is_searching,
        show_vim,
        props.mode,
        props.permission_mode,
        props.teammate_count,
        !suppress_hint && !show_vim,
        props.is_loading,
        has_task_items,
    );
    let footer_body_height = footer_height_for(
        is_narrow,
        status_line_rows,
        left_side_rows,
        notification_row_count,
        props.status_indicator_count,
    );
    let has_footer_row = footer_body_height > 0;
    let show_notifications = footer_shows_notifications() && notification_row_count > 0;
    let has_right_side = show_notifications || props.status_indicator_count > 0;
    // Maps to: CC `PromptInputFooter.tsx:124-132` — the pill un-highlights
    // once the pointer has moved into CoordinatorTaskPanel; a count of 0 is
    // the bash-only case, where the pill is the only selectable item.
    let coordinator_task_count =
        crate::components::coordinator_agent_status::use_coordinator_task_count(&mut hooks);
    let coordinator_task_index = use_app_state(&mut hooks, |state| state.coordinator_task_index);
    let pill_selected =
        props.tasks_selected && (coordinator_task_count == 0 || coordinator_task_index < 0);
    // `:227` `"external" === 'ant' && <CoordinatorTaskPanel />`: mounted even
    // while it renders null, since its tick is what evicts a task dismissed
    // with `x`, which no longer counts as visible.
    let mount_coordinator_panel = crate::utils::build_profile::build_audience().is_internal();

    if !has_footer_row && !mount_coordinator_panel {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    }

    element! {
        View(flex_direction: FlexDirection::Column, width: 100pct) {
            #(if has_footer_row {
                // Maps to: CC `PromptInputFooter.tsx:167-226`.
                Some(element! {
                    View(
                        flex_direction: if is_narrow { FlexDirection::Column } else { FlexDirection::Row },
                        justify_content: if is_narrow { JustifyContent::FLEX_START } else { JustifyContent::SPACE_BETWEEN },
                        column_gap: if is_narrow { 0u32 } else { 1u32 },
                        width: 100pct,
                        height: footer_body_height as u32,
                        padding_left: 2u32,
                        padding_right: 2u32,
                        overflow: Overflow::Hidden,
                    ) {
                        // CC `:173`. Its height is the budget's, so a left
                        // side that renders no text for a row it was counted
                        // (the loading hint) still holds that row above the
                        // narrow layout's notifications.
                        View(
                            flex_direction: FlexDirection::Column,
                            flex_shrink: if is_narrow { 0.0f32 } else { 1.0f32 },
                            height: (status_line_rows + left_side_rows) as u32,
                            overflow: Overflow::Hidden,
                        ) {
                            #(if has_status_line {
                                // Maps to: CC `PromptInputFooter.tsx:179-183` —
                                // the source passes `messagesRef`,
                                // `lastAssistantMessageId` and `vimMode`;
                                // StatusLine reads permission mode / model from
                                // AppState itself.
                                Some(element! {
                                    StatusLine(
                                        text: status_line_text.clone(),
                                        messages: Some(std::sync::Arc::clone(&props.messages)),
                                        last_assistant_message_id: crate::components::status_line::get_last_assistant_message_id(&props.messages),
                                        vim_mode: props.vim_mode.clone(),
                                    )
                                })
                            } else {
                                None
                            })
                            PromptInputFooterLeftSide(
                                exit_hint: props.exit_hint.clone(),
                                is_pasting: props.is_pasting,
                                vim_mode: props.vim_mode.clone(),
                                mode: props.mode,
                                suppress_hint: suppress_hint,
                                is_searching: props.is_searching,
                                history_query: props.history_query,
                                history_failed_match: props.history_failed_match,
                                is_loading: props.is_loading,
                                permission_mode: props.permission_mode,
                                teammate_count: props.teammate_count,
                                // CC :193 `tasksSelected={pillSelected}`.
                                tasks_selected: pill_selected,
                                teams_selected: props.teams_selected,
                                teammate_footer_index: props.teammate_footer_index,
                            )
                        }
                        #(if has_right_side {
                            // CC `:204`: `Notifications` beside the bridge
                            // indicator, so the box is as tall as the taller.
                            // Seam: CC's ant-only `isUndercover()` text between
                            // them (`:221-223`) — `utils/undercover.ts` is not
                            // ported yet; neither side counts that row.
                            Some(element! {
                                View(flex_direction: FlexDirection::Row, column_gap: 1u32, flex_shrink: 1.0f32, overflow: Overflow::Hidden) {
                                    #(if show_notifications {
                                        // Maps to: CC PromptInputFooter.tsx:205-220
                                        // — forward the auto-updater value/callback
                                        // props to Notifications.
                                        Some(element! {
                                            notifications::Notifications(
                                                api_key_status: props.api_key_status,
                                                auto_updater_result: props.auto_updater_result.clone(),
                                                is_auto_updating: props.is_auto_updating,
                                                on_auto_updater_result: props.on_auto_updater_result.clone(),
                                                on_change_is_updating: props.on_change_is_updating.clone(),
                                                debug: props.debug,
                                                messages: props.messages.clone(),
                                                ide_selection: props.ide_selection.clone(),
                                                suppressed: false,
                                                inline: true,
                                                is_narrow: is_narrow,
                                            )
                                        })
                                    } else {
                                        None
                                    })
                                    #(if props.status_indicator_count > 0 {
                                        Some(element! { BridgeStatusIndicator(bridge_selected: props.bridge_selected) })
                                    } else {
                                        None
                                    })
                                }
                            })
                        } else {
                            None
                        })
                    }
                })
            } else {
                None
            })
            #(mount_coordinator_panel.then(|| element! {
                crate::components::coordinator_agent_status::CoordinatorTaskPanel
            }))
        }
    }
    .into_any()
}

/// Maps to: CC `PromptInputFooter.tsx` `BridgeStatusIndicator`. Reads the
/// flat `AppState.repl_bridge_*` fields and delegates the status label/color
/// to the canonical `bridge_status_util::get_bridge_status` port (CC calls
/// `bridgeStatusUtil.getBridgeStatus`, PromptInputFooter.tsx:257-262);
/// `selected` is the component's `bridgeSelected` prop.
///
/// The gates are explicit params because they are NOT AppState in CC either:
/// `feature_enabled` mirrors PromptInputFooter.tsx:241 `feature('BRIDGE_MODE')`
/// and `entitlement_enabled` mirrors :255 `isBridgeEnabled()` — both evaluated
/// live at the call sites (`FeatureFlag::BridgeMode` /
/// `bridge::bridge_enabled::is_bridge_enabled`).
pub fn bridge_status_indicator(
    state: &crate::state::app_state_store::AppState,
    feature_enabled: bool,
    entitlement_enabled: bool,
    selected: bool,
) -> Option<PromptFooterIndicator> {
    if !feature_enabled || !entitlement_enabled || !state.repl_bridge_enabled {
        return None;
    }

    // Maps to: CC PromptInputFooter.tsx:257-262 — the footer calls the
    // canonical `bridgeStatusUtil.getBridgeStatus` with `error: undefined`
    // (failed state is surfaced via notification, not a footer pill), so the
    // failed branch is unreachable here.
    let status = crate::bridge::bridge_status_util::get_bridge_status(
        None,
        state.repl_bridge_connected,
        state.repl_bridge_session_active,
        state.repl_bridge_reconnecting,
    );

    // Maps to: CC PromptInputFooter.tsx:265-267 — implicit (config-driven)
    // remote shows only the reconnecting state.
    if !state.repl_bridge_explicit && status.label != "Remote Control reconnecting" {
        return None;
    }

    let mut segments =
        vec![NotificationSegment::text(status.label).with_color(bridge_status_color(status.color))];
    if selected {
        segments.push(NotificationSegment::text(" · Enter to view").with_dim(true));
    }
    Some(PromptFooterIndicator::from_segments_with_inverse(
        segments, selected,
    ))
}

/// Consumer-side mapping from the canonical bridge status color
/// (`bridge/bridge_status_util.rs`, CC `bridgeStatusUtil.ts` color keys) to
/// the footer's segment color vocabulary.
fn bridge_status_color(
    color: crate::bridge::bridge_status_util::BridgeStatusColor,
) -> NotificationColor {
    match color {
        crate::bridge::bridge_status_util::BridgeStatusColor::Error => NotificationColor::Error,
        crate::bridge::bridge_status_util::BridgeStatusColor::Warning => NotificationColor::Warning,
        crate::bridge::bridge_status_util::BridgeStatusColor::Success => NotificationColor::Success,
    }
}

/// Bridge-only right-side stack count (CC `BridgeStatusIndicator`). The
/// feature gate is a cheap constant; the entitlement is lazy.
///
/// Documented deviation from CC's operand order: CC evaluates
/// `!isBridgeEnabled() || !enabled` (PromptInputFooter.tsx:255) with an
/// in-memory-cached `isBridgeEnabled`. The Rust entitlement read performs
/// real config/token-file/keychain IO per call, so the cheap
/// `repl_bridge_enabled` AppState gate short-circuits first — the conjunction
/// result is identical, and hot render frames stay free of auth IO (pinned by
/// `logo_header_hot_path_avoids_uncached_auth_io...` in screens/repl.rs).
pub fn bridge_status_indicator_count_from_app(
    state: &crate::state::app_state_store::AppState,
    feature_enabled: bool,
    entitlement_enabled: impl FnOnce() -> bool,
) -> usize {
    if !feature_enabled || !state.repl_bridge_enabled {
        return 0;
    }
    // Selection only styles the pill (CC :270-276); it never decides whether
    // one renders.
    usize::from(
        bridge_status_indicator(state, feature_enabled, entitlement_enabled(), false).is_some(),
    )
}

fn indicator_color(color: Option<NotificationColor>, theme: &Theme) -> Color {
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

/// Maps to: CC `PromptInputFooter.tsx:234-236` `BridgeStatusProps`.
#[derive(Default, Props)]
pub struct BridgeStatusIndicatorProps {
    pub bridge_selected: bool,
}

/// Maps to: CC `PromptInputFooter.tsx:238-279` `BridgeStatusIndicator`.
#[component]
pub fn BridgeStatusIndicator(
    props: &BridgeStatusIndicatorProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // Maps to: CC PromptInputFooter.tsx:241 `if (!feature('BRIDGE_MODE'))
    // return null` — build gate checked before any state read.
    if !crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::BridgeMode,
    ) {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    }
    let theme = hooks.use_context::<Theme>();
    let bridge_selected = props.bridge_selected;
    let indicator = use_app_state(&mut hooks, move |state| {
        // Cheap AppState gate first, then the CC PromptInputFooter.tsx:255
        // `isBridgeEnabled()` entitlement. Same documented operand-order
        // deviation as `bridge_status_indicator_count_from_app`: the Rust
        // entitlement read does real config/keychain IO, and `&&` keeps the
        // result identical.
        if !state.repl_bridge_enabled {
            return None;
        }
        bridge_status_indicator(
            state,
            true,
            crate::bridge::bridge_enabled::is_bridge_enabled(),
            bridge_selected,
        )
    });

    let Some(indicator) = indicator else {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    };

    element! {
        View(flex_direction: FlexDirection::Row, height: 1u32, overflow: Overflow::Hidden) {
            #(indicator.segments.iter().map(|segment| {
                // Maps to: CC PromptInputFooter.tsx:270-277 — the selected
                // pill renders `color={bridgeSelected ? 'background' :
                // status.color}` with `inverse`; the nested dim suffix sits
                // inside the same background-keyed inverse Text.
                let segment_color = if indicator.inverse {
                    theme.background
                } else {
                    indicator_color(segment.color, &theme)
                };
                element! {
                    Text(
                        content: segment.text.clone(),
                        color: segment_color,
                        dim: segment.dim,
                        invert: indicator.inverse,
                        wrap: TextWrap::NoWrap,
                    )
                }
            }))
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::settings::types::{SettingsJson, StatusLineSettings};
    use crate::utils::theme;

    /// The left side's rows with no exit/paste notice, search or vim INSERT.
    fn left_rows(
        tasks: &super::super::prompt_input_footer_left_side::TasksFooterState,
        mode: PromptInputMode,
        permission_mode: PermissionMode,
        show_hint: bool,
        is_loading: bool,
    ) -> usize {
        super::super::prompt_input_footer_left_side::left_side_row_count(
            tasks,
            false,
            false,
            false,
            false,
            mode,
            permission_mode,
            0,
            show_hint,
            is_loading,
            false,
        )
    }

    /// CC `PromptInputFooter.tsx:167-226`: the status line sits in the left
    /// column, the notifications in the right box from the top, so wide they
    /// share the status line's row; under 80 columns they go below it.
    #[test]
    fn footer_height_matches_statusline_hint_and_notification_rows() {
        use super::super::prompt_input_footer_left_side::TasksFooterState;
        let none = TasksFooterState::default();
        let (prompt, default) = (PromptInputMode::Prompt, PermissionMode::Default);
        // A configured status line suppresses the hint; with nothing else the
        // left side shows nothing (`PromptInputFooterLeftSide.tsx:609-611`).
        assert_eq!(left_rows(&none, prompt, default, false, false), 0);
        assert_eq!(
            footer_height_for(false, 1, 0, 0, 0),
            1,
            "configured status line owns one row"
        );
        assert_eq!(
            footer_height_for(false, 1, 0, 1, 0),
            1,
            "a notification shares the status line's row"
        );
        assert_eq!(
            footer_height_for(true, 1, 0, 1, 0),
            2,
            "narrow: the notification goes below the status line"
        );
        // The hint keeps its row while loading (CC's "esc to interrupt").
        assert_eq!(left_rows(&none, prompt, default, true, true), 1);
        assert_eq!(
            footer_height_for(false, 0, 1, 1, 0),
            1,
            "loading hint and notification share the official footer row"
        );
        assert_eq!(
            left_rows(&none, prompt, PermissionMode::Plan, false, false),
            1,
            "active permission mode renders even when shortcut hints are suppressed"
        );
        assert_eq!(
            footer_height_for(false, 0, 0, 1, 1),
            1,
            "CC `:204`: the bridge indicator sits beside the notifications"
        );
    }

    #[test]
    fn footer_height_budgets_the_pill_row_alongside_a_status_line() {
        // Regression: the 2026-08-07 prompt-box collapse. A configured status
        // line suppresses hints (budget row 1 = status line), and the tasks
        // pill renders a row the old budget did not count — the input row got
        // squeezed out. The pill must add its row under the status line.
        use super::super::prompt_input_footer_left_side::TasksFooterState;
        let tasks = TasksFooterState {
            running_task_count: 2,
            ..Default::default()
        };
        let (prompt, default) = (PromptInputMode::Prompt, PermissionMode::Default);
        let pill_rows = left_rows(&tasks, prompt, default, false, false);
        assert_eq!(pill_rows, 1);
        assert_eq!(
            footer_height_for(false, 1, pill_rows, 0, 0),
            2,
            "status line row + footer-pill row must both be budgeted"
        );
        assert_eq!(
            footer_height_for(false, 0, pill_rows, 0, 0),
            1,
            "footer pills alone own one row"
        );
        assert_eq!(
            footer_height_for(false, 0, 2, 0, 0),
            2,
            "teammate pills above the mode take two rows"
        );
        let none = TasksFooterState::default();
        assert_eq!(
            left_rows(&none, PromptInputMode::Bash, default, false, false),
            1
        );
        // CC `PromptInputFooterLeftSide.tsx:165-189`: history search and vim
        // INSERT share the mode indicator's row.
        for (is_searching, show_vim) in [(true, false), (false, true)] {
            assert_eq!(
                super::super::prompt_input_footer_left_side::left_side_row_count(
                    &none,
                    false,
                    false,
                    is_searching,
                    show_vim,
                    prompt,
                    default,
                    0,
                    false,
                    false,
                    false,
                ),
                1,
                "{is_searching} {show_vim}"
            );
        }
    }

    #[component]
    fn FooterWithMixedStatusLine(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let status_line_store = hooks.use_state(|| {
            let mut initial = crate::state::app_state_store::AppState::default();
            initial.status_line_text = Some("plain \u{1b}[32mgreen\u{1b}[0m".to_string());
            // Configured status line with no padding of its own (CC
            // StatusLine.tsx:391 `?? 0`), so the text starts at the footer's
            // column 2.
            initial.settings = std::sync::Arc::new(SettingsJson {
                status_line: Some(StatusLineSettings {
                    kind: Some("command".to_string()),
                    command: "printf ok".to_string(),
                    padding: None,
                }),
                ..Default::default()
            });
            crate::state::store::AppStore::new(initial, None)
        });
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(status_line_store.read().clone()),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        Footer(
                            suppress_hint: true,
                            permission_mode: PermissionMode::Default,
                        )
                    }.into_any()),
                )
            }
        }
    }

    #[test]
    fn footer_statusline_uses_inactive_default_color_without_forcing_dim() {
        let theme = *theme::current();
        let canvas = element!(FooterWithMixedStatusLine).render(Some(80));
        let text = canvas.to_string();

        // CC `PromptInputFooter.tsx:167-173`: the status line sits inside the
        // footer's `paddingX={2}`.
        assert!(text.starts_with("  plain green"), "canvas=\n{text}");
        let plain_style = canvas.resolved_text_style(2, 0).expect("plain style");
        assert_eq!(plain_style.color, Some(theme.inactive));
        assert_eq!(plain_style.weight, Weight::Normal);

        let green_style = canvas.resolved_text_style(8, 0).expect("green style");
        assert_eq!(green_style.color, Some(Color::DarkGreen));
        assert_eq!(green_style.weight, Weight::Normal);
    }

    #[component]
    fn FooterLoadingWithPermissionMode(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let store = hooks.use_state(|| {
            crate::state::store::AppStore::new(
                crate::state::app_state_store::AppState::default(),
                None,
            )
        });
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store.read().clone()),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        Footer(
                            suppress_hint: false,
                            is_loading: true,
                            permission_mode: PermissionMode::AcceptEdits,
                        )
                    }.into_any()),
                )
            }
        }
    }

    #[test]
    fn footer_renders_loading_and_permission_mode_without_interrupt_hint() {
        let text = element!(FooterLoadingWithPermissionMode)
            .render(Some(100))
            .to_string();

        // Cometix-specific deviation (product requirement — skip in parity
        // audits): CC renders "accept edits on"; Cometix drops the " on".
        assert!(text.contains("⏵⏵ accept edits"), "canvas=\n{text}");
        assert!(!text.contains("accept edits on"), "canvas=\n{text}");
        assert!(text.contains("shift+tab to cycle"), "canvas=\n{text}");
        // Cometix-specific deviation (product requirement — skip in parity
        // audits): CC appends "esc to interrupt" while loading
        // (PromptInputFooterLeftSide hintParts); Cometix does not clone it.
        assert!(!text.contains("esc to interrupt"), "canvas=\n{text}");
        assert!(!text.contains("? for shortcuts"), "canvas=\n{text}");
    }

    #[derive(Default, Props)]
    struct FooterWithTasksPillProps {
        raw_selection: Option<crate::state::app_state_store::FooterItem>,
        tasks_selected: bool,
    }

    /// A tasks pill under an AppState whose raw `footer_selection` may
    /// disagree with the `tasks_selected` prop.
    #[component]
    fn FooterWithTasksPill(
        props: &FooterWithTasksPillProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let raw_selection = props.raw_selection;
        let store = hooks.use_const(move || {
            let mut initial = crate::state::app_state_store::AppState::default();
            initial.footer_selection = raw_selection;
            // A main-session agent: the pill counts it in every build.
            let mut agent = crate::tasks::local_agent_task::local_agent_task_state_for_test(
                "agent-1", "running",
            );
            agent.agent_type = "main-session".to_string();
            std::sync::Arc::make_mut(&mut initial.tasks).insert(
                "agent-1".to_string(),
                std::sync::Arc::new(crate::tasks::types::TaskState::LocalAgent(agent)),
            );
            crate::state::store::AppStore::new(initial, None)
        });
        let tasks_selected = props.tasks_selected;
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        Footer(
                            suppress_hint: false,
                            tasks_selected: tasks_selected,
                        )
                    }.into_any()),
                )
            }
        }
    }

    /// Whether the tasks pill's first cell is drawn selected: CC's
    /// `SummaryPill` inverts it (`BackgroundTaskStatus.tsx:285-289`).
    fn tasks_pill_selected(
        raw_selection: Option<crate::state::app_state_store::FooterItem>,
        tasks_selected: bool,
    ) -> bool {
        let canvas = element!(
            FooterWithTasksPill(raw_selection: raw_selection, tasks_selected: tasks_selected)
        )
        .render(Some(100));
        let text = canvas.to_string();
        let (y, line) = text
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains("1 local agent"))
            .unwrap_or_else(|| panic!("no pill in canvas=\n{text}"));
        let x = line[..line.find("1 local agent").unwrap()].chars().count();
        canvas
            .cell(x, y)
            .is_some_and(|cell| cell.text_style().is_some_and(|style| style.invert))
    }

    #[test]
    fn footer_pills_follow_the_owners_selection_not_the_raw_app_state() {
        use crate::state::app_state_store::FooterItem;
        // CC PromptInput.tsx:663-682 hands the pills the owner's effective
        // selection as props; the raw AppState value does not decide it.
        assert!(!tasks_pill_selected(Some(FooterItem::Tasks), false));
        assert!(tasks_pill_selected(None, true));
    }
}
