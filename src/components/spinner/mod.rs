//! Maps to: CC `components/Spinner.tsx` + `components/Spinner/`.
//! The main-screen port keeps the official component seams (glyph, glimmer
//! message, animation row responsibilities) while preserving native terminal
//! scrollback. No fullscreen, alternate screen, real model, or real tool work is
//! introduced here.

pub mod flashing_char;
pub mod glimmer_message;
pub mod shimmer_char;
pub mod spinner_animation_row;
pub mod spinner_glyph;
pub mod teammate_select_hint;
pub mod teammate_spinner_line;
pub mod teammate_spinner_tree;
pub mod use_shimmer_animation;
pub mod use_stalled_animation;
pub mod utils;

pub use spinner_glyph::SpinnerGlyph;
pub use teammate_spinner_tree::TeammateSpinnerTree;

use crate::components::message_response::MessageResponse;
use crate::constants::figures::{DOWN_ARROW, TEARDROP_ASTERISK, UP_ARROW};
use crate::utils::format::format_number;
use crate::utils::settings::SettingsJson;
use crate::utils::theme::{Theme, ThemeColorKey};
use glimmer_message::GlimmerMessage;
use iocraft::prelude::*;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use unicode_width::UnicodeWidthStr;

const THINKING_DELAY_MS: u64 = 3_000;
const THINKING_GLOW_PERIOD_MS: u64 = 2_000;
const PLAIN_SPINNER_FRAME_MS: u64 = 120;

/// Maps to: CC `components/Spinner.tsx:578` `Spinner()` — the plain inline
/// spinner (e.g. MessageSelector's "Summarizing…" row): a width-2 box whose
/// text-colored glyph advances every 120ms through the official frame cycle
/// (`SPINNER_FRAMES = [...DEFAULT_CHARACTERS, ...reverse]`); reduced motion
/// renders the static dot (CC :584-589 — no dim cycle, unlike SpinnerGlyph's
/// reduced-motion branch).
#[component]
pub fn Spinner(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks
        .try_use_context::<Theme>()
        .map(|theme| *theme)
        .unwrap_or_else(|| *crate::utils::theme::current());
    // CC reads `useSettings()`, whose provider wraps every screen. Here the
    // startup screens (main.rs's "Resuming conversation…", "Loading
    // commands…") mount outside `AppStateProvider` (Contract B), so the
    // setting is read provider-optionally and defaults to animated there.
    let reduced_motion =
        crate::state::app_state::use_app_state_maybe_outside_of_provider(&mut hooks, |state| {
            state.settings.prefers_reduced_motion.unwrap_or(false)
        })
        .unwrap_or(false);
    let frame = hooks.use_animation_frame(if reduced_motion {
        None
    } else {
        Some(Duration::from_millis(PLAIN_SPINNER_FRAME_MS))
    });
    let glyph = if reduced_motion {
        "●".to_string()
    } else {
        // CC :593 — frame derived from synced time so all spinners align.
        utils::spinner_frame((frame.time_ms as u64 / PLAIN_SPINNER_FRAME_MS) as usize).to_string()
    };

    element! {
        View(width: 2u32, height: 1u32, flex_shrink: 0.0f32) {
            Text(content: glyph, color: theme.text, wrap: TextWrap::NoWrap)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpinnerMode {
    Requesting,
    Responding,
    ToolInput,
    ToolUse,
    Thinking,
}

impl Default for SpinnerMode {
    fn default() -> Self {
        // Maps to CC `REPL.tsx`: `streamMode` starts as `'responding'`.
        Self::Responding
    }
}

#[derive(Clone, Default, Props)]
pub struct SpinnerWithVerbProps {
    pub mode: SpinnerMode,
    pub message: String,
    /// Optional suffix appended to active thinking text.
    /// Maps to CC `getEffortSuffix(...)`, e.g. ` with high effort`.
    pub effort_suffix: Option<String>,
    pub reduced_motion: bool,
    pub response_length: usize,
    /// Ref-backed live response length. Maps to CC `responseLengthRef`, which
    /// updates per stream delta without forcing `REPL`/`Messages` to rerender.
    pub response_length_ref: Option<Ref<usize>>,
    /// Maps to CC `loadingStartTimeRef`, `totalPausedMsRef` and
    /// `pauseStartTimeRef` (`Spinner.tsx:62-64`): the REPL's turn clock
    /// (`REPL.tsx:1354-1360`), read on every frame, so the elapsed time
    /// survives the spinner unmounting and stands still while a permission
    /// dialog has focus. `None` only in harnesses without a REPL, which
    /// count from this component's mount.
    pub loading_start_time_ref: Option<Ref<u64>>,
    pub total_paused_ms_ref: Option<Ref<u64>>,
    pub pause_start_time_ref: Option<Ref<Option<u64>>>,
    pub has_active_tools: bool,
    pub spinner_suffix: Option<String>,
    /// Maps to: CC `spinnerTip` prop — the REPL reads `AppState.spinnerTip`
    /// (`REPL.tsx:983`) and passes it (`:6221`).
    pub spinner_tip: Option<String>,
    /// Maps to: CC Spinner `leaderIsIdle` prop — leader row idle while
    /// teammates still run (passed from REPL, not AppState).
    pub leader_is_idle: bool,
    pub next_task: Option<String>,
    pub budget_text: Option<String>,
    pub thinking_text: Option<String>,
    /// Optional readonly snapshot of official `btwUseCount` for time-based tips.
    pub btw_use_count: Option<u32>,
    /// Maps to CC `overrideColor` / `overrideShimmerColor` (`keyof Theme`,
    /// `Spinner.tsx:67-68`), resolved against the current theme like CC's.
    pub override_color: Option<ThemeColorKey>,
    pub override_shimmer_color: Option<ThemeColorKey>,
    /// Freezes the animation clock for static message rendering and tests.
    pub disable_animation: bool,
    /// Deterministic elapsed time for mock/static spinner rows.
    pub time_ms_override: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct StalledState {
    mount_time_ms: u64,
    last_token_time_ms: u64,
    last_active_tool_time_ms: u64,
    last_response_length: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ThinkingStatusState {
    #[default]
    Idle,
    Thinking {
        started_at_ms: u64,
    },
    HoldingThinking {
        duration_ms: u64,
        switch_at_ms: u64,
        clear_at_ms: u64,
    },
    Thought {
        duration_ms: u64,
        clear_at_ms: u64,
    },
}

fn default_message(mode: SpinnerMode) -> &'static str {
    match mode {
        SpinnerMode::Requesting => "Requesting",
        SpinnerMode::Responding => "Responding",
        SpinnerMode::ToolInput => "Waiting for input",
        SpinnerMode::ToolUse => "Using tools",
        SpinnerMode::Thinking => "Thinking",
    }
}

fn spinner_verb_candidates(settings: Option<&SettingsJson>) -> Vec<String> {
    crate::constants::spinner_verbs::get_spinner_verbs(settings)
}

fn choose_spinner_verb(settings: Option<&SettingsJson>) -> String {
    let candidates = spinner_verb_candidates(settings);
    if candidates.is_empty() {
        return default_message(SpinnerMode::Thinking).to_string();
    }

    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as usize)
        .unwrap_or(0);
    candidates[seed % candidates.len()].clone()
}

fn next_thinking_status_state(
    state: ThinkingStatusState,
    mode: SpinnerMode,
    now_ms: u64,
) -> ThinkingStatusState {
    if mode == SpinnerMode::Thinking {
        return match state {
            ThinkingStatusState::Thinking { .. } => state,
            _ => ThinkingStatusState::Thinking {
                started_at_ms: now_ms,
            },
        };
    }

    match state {
        ThinkingStatusState::Idle => ThinkingStatusState::Idle,
        ThinkingStatusState::Thinking { started_at_ms } => {
            let duration_ms = now_ms.saturating_sub(started_at_ms);
            if duration_ms < 2_000 {
                ThinkingStatusState::HoldingThinking {
                    duration_ms,
                    switch_at_ms: started_at_ms.saturating_add(2_000),
                    clear_at_ms: started_at_ms.saturating_add(4_000),
                }
            } else {
                ThinkingStatusState::Thought {
                    duration_ms,
                    clear_at_ms: now_ms.saturating_add(2_000),
                }
            }
        }
        ThinkingStatusState::HoldingThinking {
            duration_ms,
            switch_at_ms,
            clear_at_ms,
        } => {
            if now_ms >= clear_at_ms {
                ThinkingStatusState::Idle
            } else if now_ms >= switch_at_ms {
                ThinkingStatusState::Thought {
                    duration_ms,
                    clear_at_ms,
                }
            } else {
                state
            }
        }
        ThinkingStatusState::Thought {
            duration_ms,
            clear_at_ms,
        } => {
            if now_ms >= clear_at_ms {
                ThinkingStatusState::Idle
            } else {
                ThinkingStatusState::Thought {
                    duration_ms,
                    clear_at_ms,
                }
            }
        }
    }
}

fn thinking_status_text(state: ThinkingStatusState) -> Option<String> {
    match state {
        ThinkingStatusState::Idle => None,
        ThinkingStatusState::Thinking { .. } | ThinkingStatusState::HoldingThinking { .. } => {
            Some("thinking".to_string())
        }
        ThinkingStatusState::Thought { duration_ms, .. } => Some(format!(
            "thought for {}s",
            1_u64.max((duration_ms.saturating_add(500)) / 1_000)
        )),
    }
}

fn spinner_mode_glyph(mode: SpinnerMode) -> &'static str {
    match mode {
        SpinnerMode::Requesting => UP_ARROW,
        SpinnerMode::Responding
        | SpinnerMode::ToolInput
        | SpinnerMode::ToolUse
        | SpinnerMode::Thinking => DOWN_ARROW,
    }
}

/// The root of every `SpinnerWithVerb` return.
///
/// CC's three returns (`Spinner.tsx:288-308`, `:310-332`, `:375-436`) all put
/// the teammate tree at index 1 of the root `Box`, so React keeps the tree and
/// its lines — their idle timers and frozen work time — when the spinner
/// switches between them. iocraft keys an element by its `element!` call site
/// rather than its position, so every return builds the root and the tree
/// here. `below` fills index 1 when the tree is not shown.
fn spinner_root(
    first_row: AnyElement<'static>,
    tree: Option<teammate_spinner_tree::TeammateSpinnerTreeProps>,
    below: Vec<AnyElement<'static>>,
) -> AnyElement<'static> {
    element! {
        View(flex_direction: FlexDirection::Column, width: 100pct, align_items: AlignItems::FLEX_START) {
            #(Some(first_row))
            #(tree.map(|tree| element! {
                TeammateSpinnerTree(
                    selected_index: tree.selected_index,
                    is_in_selection_mode: tree.is_in_selection_mode,
                    all_idle: tree.all_idle,
                    leader_verb: tree.leader_verb,
                    leader_token_count: tree.leader_token_count,
                    leader_idle_text: tree.leader_idle_text,
                )
            }))
            #(below)
        }
    }
    .into_any()
}

fn format_duration_ms(ms: u64) -> String {
    if ms < 60_000 {
        return format!("{}s", ms / 1000);
    }

    let mut seconds = ((ms % 60_000) as f64 / 1000.0).round() as u64;
    let mut minutes_total = ms / 60_000;
    if seconds == 60 {
        seconds = 0;
        minutes_total += 1;
    }

    let days = minutes_total / (24 * 60);
    let hours = (minutes_total % (24 * 60)) / 60;
    let minutes = minutes_total % 60;

    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m {seconds}s")
    } else {
        format!("{minutes}m {seconds}s")
    }
}

/// The animation row's clock interval; `None` freezes it. Reduced motion
/// still ticks once a second so wall-elapsed text refreshes (Cometix keeps
/// the timer live where CC relies on parent re-renders).
fn spinner_row_interval(mode: SpinnerMode, reduced_motion: bool, frozen: bool) -> Option<Duration> {
    if frozen {
        None
    } else if reduced_motion {
        Some(Duration::from_millis(1_000))
    } else if mode == SpinnerMode::Requesting {
        Some(Duration::from_millis(50))
    } else {
        Some(Duration::from_millis(100))
    }
}

fn compute_glimmer_index(mode: SpinnerMode, time_ms: u64, message_width: usize) -> isize {
    let glimmer_speed = if mode == SpinnerMode::Requesting {
        50
    } else {
        200
    };
    let cycle_length = message_width + 20;
    if cycle_length == 0 {
        return -100;
    }
    let cycle_position = (time_ms / glimmer_speed) as usize;
    if mode == SpinnerMode::Requesting {
        (cycle_position % cycle_length) as isize - 10
    } else {
        message_width as isize + 10 - (cycle_position % cycle_length) as isize
    }
}

fn spinner_stall_reset_activity(has_active_tools: bool, leader_is_idle: bool) -> bool {
    // Official SpinnerAnimationRow treats leader-idle teammate turns like active
    // tools so teammate foregrounding does not falsely trigger the stalled fade.
    has_active_tools || leader_is_idle
}

fn compute_stalled_intensity(
    state: StalledState,
    time_ms: u64,
    current_response_length: usize,
    has_active_tools: bool,
) -> f32 {
    let last_activity = state
        .last_token_time_ms
        .max(state.last_active_tool_time_ms)
        .max(state.mount_time_ms);
    let time_since_last_token = if has_active_tools {
        0
    } else if current_response_length > 0 {
        time_ms.saturating_sub(last_activity)
    } else {
        time_ms.saturating_sub(state.mount_time_ms)
    };

    if has_active_tools || time_since_last_token <= 3_000 {
        0.0
    } else {
        ((time_since_last_token - 3_000) as f32 / 2_000.0).clamp(0.0, 1.0)
    }
}

fn estimated_token_count_from_chars(char_count: usize) -> usize {
    // Maps to CC `SpinnerAnimationRow`: `Math.round(responseLength / 4)`.
    char_count.saturating_add(2) / 4
}

fn next_displayed_response_length(
    displayed_response_length: usize,
    current_response_length: usize,
    animation_paused: bool,
) -> usize {
    if animation_paused || current_response_length <= displayed_response_length {
        return current_response_length;
    }

    let gap = current_response_length - displayed_response_length;
    let increment = if gap < 70 {
        3
    } else if gap < 200 {
        8.max((gap.saturating_mul(15) + 99) / 100)
    } else {
        50
    };
    displayed_response_length
        .saturating_add(increment)
        .min(current_response_length)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SpinnerStatusPart {
    Text(String),
    Tokens {
        mode: SpinnerMode,
        token_count: String,
        has_running_teammates: bool,
    },
    Thinking(String),
}

#[derive(Default, Props)]
struct SpinnerStatusBylineProps {
    pub parts: Vec<SpinnerStatusPart>,
    pub thinking_color: Option<Color>,
    pub thinking_only: bool,
}

/// Maps to CC `SpinnerAnimationRow` status rendering with `Byline` parts.
#[component]
fn SpinnerStatusByline(
    props: &SpinnerStatusBylineProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let thinking_color = props.thinking_color.unwrap_or(theme.inactive);
    let mut children = Vec::<AnyElement<'static>>::new();

    if props.parts.is_empty() {
        return element! { View }.into_any();
    }

    if !props.thinking_only {
        children.push(
            element! { Text(content: "(".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap) }
                .into(),
        );
    }

    for (index, part) in props.parts.iter().enumerate() {
        if index > 0 {
            children.push(
                element! { Text(content: " · ".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap) }
                    .into(),
            );
        }

        match part {
            SpinnerStatusPart::Text(text) => children.push(
                element! { Text(content: text.clone(), color: theme.inactive, wrap: TextWrap::NoWrap) }
                    .into(),
            ),
            SpinnerStatusPart::Tokens {
                mode,
                token_count,
                has_running_teammates,
            } => {
                if *has_running_teammates {
                    children.push(
                        element! { Text(content: format!("{token_count} tokens"), color: theme.inactive, wrap: TextWrap::NoWrap) }
                            .into(),
                    );
                } else {
                    children.push(
                        element! {
                            View(flex_direction: FlexDirection::Row) {
                                View(width: 2u32) {
                                    Text(content: spinner_mode_glyph(*mode).to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
                                }
                                Text(content: format!("{token_count} tokens"), color: theme.inactive, wrap: TextWrap::NoWrap)
                            }
                        }
                        .into(),
                    );
                }
            }
            SpinnerStatusPart::Thinking(text) => {
                let content = if props.thinking_only {
                    format!("({text})")
                } else {
                    text.clone()
                };
                children.push(
                    element! { Text(content: content, color: thinking_color, wrap: TextWrap::NoWrap) }
                        .into(),
                );
            }
        }
    }

    if !props.thinking_only {
        children.push(
            element! { Text(content: ")".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap) }
                .into(),
        );
    }

    element! {
        View(flex_direction: FlexDirection::Row) {
            #(children.into_iter())
        }
    }
    .into_any()
}

fn effective_spinner_tip(
    elapsed_ms: u64,
    spinner_tip: Option<&str>,
    has_next_task: bool,
    time_based_tips_enabled: bool,
    btw_use_count: u32,
) -> Option<String> {
    if has_next_task {
        return None;
    }
    if time_based_tips_enabled && elapsed_ms > 1_800_000 {
        return Some(
            "Use /clear to start fresh when switching topics and free up context".to_string(),
        );
    }
    if time_based_tips_enabled && elapsed_ms > 30_000 && btw_use_count == 0 {
        return Some(
            "Use /btw to ask a quick side question without interrupting Claude's current work"
                .to_string(),
        );
    }
    spinner_tip.map(str::to_string)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SpinnerTasksSnapshot {
    current_verb: Option<String>,
    next_pending_subject: Option<String>,
}

/// CC `Spinner.tsx:207-209` `currentTodo?.activeForm ?? currentTodo?.subject`:
/// a nullish fallback — an empty active form is still the verb.
fn task_spinner_verb(task: &crate::utils::tasks::TaskRecord) -> String {
    task.active_form
        .clone()
        .unwrap_or_else(|| task.subject.clone())
}

fn find_next_pending_task<'a>(
    tasks: &'a [crate::utils::tasks::TaskRecord],
) -> Option<&'a crate::utils::tasks::TaskRecord> {
    let pending = tasks
        .iter()
        .filter(|task| task.status == "pending")
        .collect::<Vec<_>>();
    if pending.is_empty() {
        return None;
    }

    let unresolved_ids = tasks
        .iter()
        .filter(|task| task.status != "completed")
        .map(|task| task.id.as_str())
        .collect::<std::collections::HashSet<_>>();
    pending
        .iter()
        .copied()
        .find(|task| {
            !task
                .blocked_by
                .iter()
                .any(|id| unresolved_ids.contains(id.as_str()))
        })
        .or_else(|| pending.first().copied())
}

fn spinner_tasks_snapshot_from_tasks(
    tasks: &[crate::utils::tasks::TaskRecord],
) -> SpinnerTasksSnapshot {
    SpinnerTasksSnapshot {
        current_verb: tasks
            .iter()
            .find(|task| task.status != "pending" && task.status != "completed")
            .map(task_spinner_verb),
        // CC `:427-429`: a next task shows by its object's presence, whatever
        // its subject holds.
        next_pending_subject: find_next_pending_task(tasks).map(|task| task.subject.clone()),
    }
}

/// Row-level spinner used while a turn is in flight.
/// Maps to CC `SpinnerWithVerb` (`Spinner.tsx:77-112`): a thin wrapper that
/// branches on the brief-only view, so the two variants keep independent
/// hook chains — the inner one calls many more hooks, and flipping `/brief`
/// mid-render would change the hook order.
#[component]
pub fn SpinnerWithVerb(
    props: &SpinnerWithVerbProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
    let is_brief_only =
        crate::state::app_state::use_app_state(&mut hooks, |state| state.is_brief_only);
    // REPL overrides isBriefOnly to false while a teammate transcript is in
    // view; that prop is not threaded here, so the gate reads the store.
    let viewing_agent_task = crate::state::app_state::use_app_state(&mut hooks, |state| {
        use crate::utils::process_env::JsTruthy;
        state.viewing_agent_task_id.as_deref().truthy().is_some()
    });
    let brief_feature =
        feature_enabled(FeatureFlag::Kairos) || feature_enabled(FeatureFlag::KairosBrief);
    // Hoisted to mount time — this component re-renders at animation rate.
    let brief_env_enabled = if brief_feature {
        hooks.use_memo(
            || {
                crate::utils::env_utils::is_env_truthy(
                    crate::utils::process_env::var("CLAUDE_CODE_BRIEF").as_deref(),
                )
            },
            (),
        )
    } else {
        false
    };

    // The runtime gate is `isBriefEnabled()` inlined.
    if brief_feature
        && (crate::bootstrap::state::get_kairos_active()
            || (crate::bootstrap::state::get_user_msg_opt_in()
                && (brief_env_enabled || feature_enabled(FeatureFlag::KairosBriefEntitlement))))
        && is_brief_only
        && !viewing_agent_task
    {
        // CC passes `mode` and `overrideMessage`; here an empty `message` is
        // the latter's absence, as for the inner spinner. The Rust-only
        // `reduced_motion`, `disable_animation` and `time_ms_override` props
        // (no CC counterpart, not passed by the REPL) do not reach it: it
        // reads reduced motion from the settings, as CC's does.
        let override_message = (!props.message.trim().is_empty()).then(|| props.message.clone());
        return element! {
            BriefSpinner(mode: props.mode, override_message: override_message)
        }
        .into_any();
    }

    Element::<SpinnerWithVerbInner> {
        key: ElementKey::new("inner"),
        props: props.clone(),
    }
    .into_any()
}

/// Maps to CC `SpinnerWithVerbInner` (`Spinner.tsx:114-436`) +
/// `SpinnerAnimationRow` for the main-screen path: props plus the AppState
/// reads CC's spinner makes (settings, tasks, teammate view and selection);
/// it writes nothing.
#[component]
pub fn SpinnerWithVerbInner(
    props: &SpinnerWithVerbProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // Maps to CC `useStalledAnimation`: mutable timing values are refs and
    // must not schedule a render while being refreshed by the render itself.
    let mut stalled_state = hooks.use_ref(StalledState::default);
    // Refs, not States: CC's SpinnerAnimationRow keeps its thinking status
    // and token counter in `useRef` and steps them during render, so a step
    // never schedules a render of its own — the next one comes from the row
    // clock. As States they re-rendered on every step and, while the token
    // counter was catching up, that meant a frame every ~20ms.
    let mut thinking_status_state = hooks.use_ref(ThinkingStatusState::default);
    let settings_reduced_motion = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state.settings.prefers_reduced_motion.unwrap_or(false)
    });
    // Maps to: CC settings via `useAppState(s => s.settings)` — the slice
    // itself (an `Arc`), not a copy — and `getGlobalConfig()` cached direct
    // reads.
    let runtime_settings_snapshot =
        crate::state::app_state::use_app_state(&mut hooks, |state| state.settings.clone());
    let runtime_effort_value =
        crate::state::app_state::use_app_state(&mut hooks, |state| state.effort_value.clone());
    let time_based_tips_enabled = runtime_settings_snapshot
        .spinner_tips_enabled
        .unwrap_or(true);
    let runtime_global_config_snapshot = Some(crate::utils::config::load_global_config());
    let runtime_btw_use_count = runtime_global_config_snapshot
        .as_ref()
        .and_then(|config| config.btw_use_count)
        .unwrap_or(0);
    let runtime_settings_for_spinner_verb = runtime_settings_snapshot.clone();
    let spinner_verb = hooks
        .use_state(move || choose_spinner_verb(Some(runtime_settings_for_spinner_verb.as_ref())));
    // CC `Spinner.tsx:138` `useAppState(s => s.tasks)`; everything teammate
    // below is derived from it at render, as CC's spinner, tree and lines do.
    let tasks = crate::state::app_state::use_app_state(&mut hooks, |state| state.tasks.clone());
    // Maps to: CC Spinner reading selection + focus from AppState
    // (`Spinner.tsx:139-143`: `viewingAgentTaskId`, `expandedView`,
    // `selectedIPAgentIndex`, `viewSelectionMode`); the tree reads its own.
    // One hook per field, per CC `AppState.tsx:138-141`: "For multiple
    // independent fields, call the hook multiple times". The tuple this
    // replaced was a CONSTRUCTED selector, which the same doc block forbids at
    // `:143-148` — under `Object.is` it would report a change every render.
    // Rust's `PartialEq` made it merely wasteful rather than wrong, but it is
    // still the shape the source rules out.
    let selected_ip_agent_index =
        crate::state::app_state::use_app_state(&mut hooks, |state| state.selected_ip_agent_index);
    let view_selection_mode =
        crate::state::app_state::use_app_state(&mut hooks, |state| state.view_selection_mode);
    let viewing_agent_task_id = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state.viewing_agent_task_id.clone()
    });
    let expanded_view =
        crate::state::app_state::use_app_state(&mut hooks, |state| state.expanded_view);
    // CC `Spinner.tsx:149`. Every hook runs above the idle early returns
    // below: like React, iocraft requires the same hook sequence on every
    // render, and a hook after a return panics once the branch flips.
    let (columns, _) = hooks.use_terminal_size();
    // CC `Spinner.tsx:150`: the shared task list store, not a disk read per
    // render.
    let tasks_v2 = crate::hooks::use_tasks_v2::use_tasks_v2(&mut hooks);
    let is_in_selection_mode = view_selection_mode.is_selecting();
    let selected_index = is_in_selection_mode.then_some(selected_ip_agent_index);
    // CC `Spinner.tsx:231-236`.
    let running_teammates =
        crate::tasks::in_process_teammate_task::get_running_teammates_sorted(&tasks);
    let has_running_teammates = !running_teammates.is_empty();
    let all_teammates_idle =
        has_running_teammates && running_teammates.iter().all(|task| task.is_idle);
    // Maps to: CC `showSpinnerTree = expandedView === 'teammates'`.
    let show_teammate_tree = matches!(
        expanded_view,
        crate::state::app_state_store::ExpandedView::Teammates
    ) && has_running_teammates;
    let now_ms = crate::utils::task::framework::now_ms();
    // CC `Spinner.tsx:146-148` — `getViewedTeammateTask`, whatever its status.
    let foregrounded_teammate = viewing_agent_task_id
        .as_deref()
        .and_then(|id| tasks.get(id))
        .and_then(|task| crate::tasks::in_process_teammate_task::is_in_process_teammate_task(task));
    let foregrounded_idle_teammate = foregrounded_teammate.filter(|task| task.is_idle);
    let foregrounded_active_teammate = foregrounded_teammate.filter(|task| !task.is_idle);
    // CC `Spinner.tsx:238-248` — the running teammates' `progress.tokenCount`,
    // left out in tree mode, where each line shows its own.
    let teammate_token_count = if show_teammate_tree {
        0
    } else {
        running_teammates
            .iter()
            .filter_map(|task| task.progress.as_ref())
            .map(|progress| progress.token_count as usize)
            .sum::<usize>()
    };
    // CC `Spinner.tsx:198-201`.
    let task_snapshot = tasks_v2
        .as_deref()
        .map(|tasks| spinner_tasks_snapshot_from_tasks(tasks))
        .unwrap_or_default();
    let random_spinner_verb = spinner_verb.read().clone();
    let leader_verb = if !props.message.trim().is_empty() {
        props.message.clone()
    } else if let Some(current_verb) = &task_snapshot.current_verb {
        current_verb.clone()
    } else {
        random_spinner_verb.clone()
    };
    let tree_leader_verb = Some(leader_verb.clone());
    let leader_is_idle = props.leader_is_idle;
    let effective_next_task = props
        .next_task
        .clone()
        .or_else(|| task_snapshot.next_pending_subject.clone());
    let effective_effort_suffix = props.effort_suffix.clone().or_else(|| {
        let suffix = crate::utils::effort::get_effort_suffix(
            &crate::utils::model::model::get_main_loop_model(),
            runtime_effort_value.as_ref(),
        );
        (!suffix.is_empty()).then_some(suffix)
    });

    let reduced_motion = props.reduced_motion || settings_reduced_motion;
    // Maps to CC: animation clock (`useAnimationFrame`) vs wall-clock elapsed
    // (`Date.now() - loadingStartTimeRef`). `reduced_motion` pauses animation
    // only — elapsed must keep advancing.
    let anim_paused = reduced_motion || props.disable_animation || props.time_ms_override.is_some();
    // Still tick under reduced_motion (1s) so wall-elapsed UI can refresh;
    // official relies on parent re-renders, but we keep the timer live.
    // Row clock. CC 2.1.88 `SpinnerAnimationRow` ticks at a flat 50ms;
    // CC 2.1.280 (`chunk-dgxaxeme.js:841`) ticks at 50ms only while
    // requesting — the one mode whose glimmer steps every 50ms — and at
    // 100ms otherwise, since the glimmer then steps every 200ms and the
    // glyph every 120ms, so a 50ms clock rendered frames nothing moved in.
    // Adopted here (deliberate 2.1.280 alignment): with the streaming
    // preview coalesced at 100ms this is what puts streaming near CC's
    // ~9 frames/s. 280's `glimmerParked` prop (defaults to false) has no
    // 2.1.88 counterpart and is treated as false.
    // CC `Spinner.tsx:288` — the leader idle with teammates running, and no
    // teammate being viewed.
    let leader_idle_row =
        leader_is_idle && has_running_teammates && foregrounded_teammate.is_none();
    // The two idle rows (`:288-331`) return before `SpinnerAnimationRow`
    // mounts, and the row clock is that component's: nothing ticks while
    // they show.
    let idle_row = leader_idle_row || foregrounded_idle_teammate.is_some();
    let frame_interval = spinner_row_interval(
        props.mode,
        reduced_motion,
        props.time_ms_override.is_some() || props.disable_animation || idle_row,
    );
    let frame = hooks.use_animation_frame(frame_interval);
    let loading_start = hooks.use_const(|| Instant::now());
    // Depend on the frame tick so each interval re-samples wall time.
    let _frame_tick = frame.time_ms;
    let elapsed_ms = props.time_ms_override.unwrap_or_else(|| {
        match (
            props.loading_start_time_ref,
            props.total_paused_ms_ref,
            props.pause_start_time_ref,
        ) {
            // CC `SpinnerAnimationRow.tsx:101-106` (and `Spinner.tsx:255-259`):
            // a pause in progress freezes the clock at its start. The same
            // `now` sample also derives the turn start below, as CC's does.
            (Some(loading_start_time), Some(total_paused_ms), Some(pause_start_time)) => {
                let end = pause_start_time.get().unwrap_or(now_ms);
                end.saturating_sub(loading_start_time.get())
                    .saturating_sub(total_paused_ms.get())
            }
            _ => loading_start.elapsed().as_millis() as u64,
        }
    });
    // The turn clock above restarts with each turn and stands still in a
    // pause, so it only drives the timer and the tips (`elapsedSnapshot`,
    // `Spinner.tsx:251-259`). Thinking status (`Date.now()`, `:159-195`),
    // stall detection (`useStalledAnimation`'s `time`) and the thinking
    // glimmer delay (`SpinnerAnimationRow.tsx:251-256`) run on monotonic
    // clocks; this mount clock is the port's.
    let mount_elapsed_ms = props
        .time_ms_override
        .unwrap_or_else(|| loading_start.elapsed().as_millis() as u64);
    // CC `SpinnerAnimationRow.tsx:107-117`: while teammates run, the leader's
    // clock can jump back (a new turn restarts it, a pause holds it), so the
    // timer anchors to the earliest start seen; otherwise the anchor just
    // follows the clock.
    let derived_start = now_ms.saturating_sub(elapsed_ms);
    let mut turn_start_ref = hooks.use_ref(|| derived_start);
    if !has_running_teammates || derived_start < turn_start_ref.get() {
        turn_start_ref.set(derived_start);
    }
    // CC `SpinnerAnimationRow.tsx:179-181`.
    let effective_elapsed_ms = if has_running_teammates {
        elapsed_ms.max(now_ms.saturating_sub(turn_start_ref.get()))
    } else {
        elapsed_ms
    };
    let anim_anchor_ms = hooks.use_state(|| frame.time_ms as u64);
    let anim_ms = if anim_paused {
        0
    } else {
        (frame.time_ms as u64).saturating_sub(anim_anchor_ms.get())
    };
    let next_thinking_status =
        next_thinking_status_state(thinking_status_state.get(), props.mode, mount_elapsed_ms);
    if next_thinking_status != thinking_status_state.get() {
        thinking_status_state.set(next_thinking_status);
    }
    let current_response_length = props
        .response_length_ref
        .map(|response_length_ref| response_length_ref.get())
        .unwrap_or(props.response_length);
    // CC SpinnerAnimationRow.tsx:155-169 `tokenCounterRef` ("driven by 50ms
    // clock"): one increment per row tick, held in a ref.
    let mut displayed_response_length_state = hooks.use_ref(|| current_response_length);
    let token_animation_paused = anim_paused;
    let displayed_response_length = next_displayed_response_length(
        displayed_response_length_state.get(),
        current_response_length,
        token_animation_paused,
    );
    if displayed_response_length != displayed_response_length_state.get() {
        displayed_response_length_state.set(displayed_response_length);
    }

    let mut next_stalled = stalled_state.get();
    if next_stalled.mount_time_ms == 0 && mount_elapsed_ms > 0 {
        next_stalled.mount_time_ms = mount_elapsed_ms;
        next_stalled.last_token_time_ms = mount_elapsed_ms;
    }
    if current_response_length > next_stalled.last_response_length {
        next_stalled.last_response_length = current_response_length;
        next_stalled.last_token_time_ms = mount_elapsed_ms;
    }
    let has_stall_reset_activity =
        spinner_stall_reset_activity(props.has_active_tools, leader_is_idle);
    if has_stall_reset_activity {
        next_stalled.last_active_tool_time_ms = mount_elapsed_ms;
    }
    if next_stalled != stalled_state.get() {
        stalled_state.set(next_stalled);
    }

    let stalled_intensity = if props.override_color.is_some() {
        0.0
    } else {
        compute_stalled_intensity(
            next_stalled,
            mount_elapsed_ms,
            current_response_length,
            has_stall_reset_activity,
        )
    };

    // CC `:298-304`, `:321-328`, `:400-407`: the leader's verb while it
    // works, "Idle" once it is idle (the leader-idle return is only reached
    // idle, where CC passes the idle text alone).
    let teammate_tree =
        show_teammate_tree.then(|| teammate_spinner_tree::TeammateSpinnerTreeProps {
            selected_index,
            is_in_selection_mode,
            all_idle: all_teammates_idle,
            leader_verb: if leader_is_idle {
                None
            } else {
                tree_leader_verb.clone()
            },
            leader_idle_text: leader_is_idle.then(|| "Idle".to_string()),
            leader_token_count: Some(estimated_token_count_from_chars(current_response_length)),
        });

    // CC `Spinner.tsx:288-308` — the leader idle with teammates running;
    // CC `:310-332` — a viewed idle teammate: "Worked for" its whole run
    // (`Date.now() - startTime`) once every teammate is idle.
    let idle_text = if leader_idle_row {
        Some(if all_teammates_idle {
            format!("{TEARDROP_ASTERISK} Idle")
        } else {
            format!("{TEARDROP_ASTERISK} Idle · teammates running")
        })
    } else {
        foregrounded_idle_teammate.map(|foregrounded_teammate| {
            if all_teammates_idle {
                format!(
                    "{TEARDROP_ASTERISK} Worked for {}",
                    format_duration_ms(now_ms.saturating_sub(foregrounded_teammate.start_time_ms))
                )
            } else {
                format!("{TEARDROP_ASTERISK} Idle")
            }
        })
    };
    if let Some(idle_text) = idle_text {
        return spinner_root(
            element! {
                View(flex_direction: FlexDirection::Row, flex_wrap: FlexWrap::Wrap, margin_top: 1u32, width: 100pct) {
                    Text(content: idle_text, color: theme.inactive, wrap: TextWrap::NoWrap)
                }
            }
            .into_any(),
            teammate_tree,
            Vec::new(),
        );
    }

    let bare_message = if let Some(foregrounded_task) = foregrounded_active_teammate.as_ref() {
        // CC `Spinner.tsx:213-215` `foregroundedTeammate.spinnerVerb ??
        // randomVerb` — the mount-stable random verb, not the leader verb.
        foregrounded_task
            .spinner_verb
            .clone()
            .unwrap_or_else(|| random_spinner_verb.clone())
    } else {
        leader_verb.clone()
    };
    // CC `Spinner.tsx:217` `effectiveVerb + '…'`, unconditionally: a verb that
    // already ends in an ellipsis (the compaction hook messages, a task's
    // `activeForm`) shows two.
    let message = format!("{bare_message}…");
    let live_tip_scheduler_enabled =
        time_based_tips_enabled && !props.disable_animation && props.time_ms_override.is_none();
    let effective_tip = effective_spinner_tip(
        elapsed_ms,
        props.spinner_tip.as_deref(),
        effective_next_task.is_some(),
        live_tip_scheduler_enabled,
        props.btw_use_count.unwrap_or(runtime_btw_use_count),
    );
    // CC `Spinner.tsx:266-269`: `overrideColor ?? 'claude'`,
    // `overrideShimmerColor ?? 'claudeShimmer'`.
    let message_color = theme.color(props.override_color.unwrap_or(ThemeColorKey::Claude));
    let shimmer_color = theme.color(
        props
            .override_shimmer_color
            .unwrap_or(ThemeColorKey::ClaudeShimmer),
    );
    let message_width = UnicodeWidthStr::width(message.as_str());
    let glimmer_index = if reduced_motion || stalled_intensity > 0.0 {
        -100
    } else {
        compute_glimmer_index(props.mode, anim_ms, message_width)
    };
    let flash_opacity = if reduced_motion || props.mode != SpinnerMode::ToolUse {
        0.0
    } else {
        (((anim_ms as f32 / 1000.0) * std::f32::consts::PI).sin() + 1.0) / 2.0
    };

    // Maps to CC `SpinnerAnimationRow` progressive width gating:
    // messageWidth = glimmerMessageWidth + 2, availableSpace = columns - messageWidth - 5.
    let available_width = (columns as usize).saturating_sub(message_width + 7);
    // Cometix Special modification:
    // Official gates timer/tokens behind `AppState.verbose`, running teammates,
    // or `SHOW_TOKENS_AFTER_MS` (30s). We always offer them immediately; width
    // gating and `token_count > 0` still apply. Do not thread `verbose` here.
    let wants_timer_and_tokens = true;
    let timer = format_duration_ms(effective_elapsed_ms);
    let timer_width = UnicodeWidthStr::width(timer.as_str());
    let leader_token_count = estimated_token_count_from_chars(displayed_response_length);
    // CC `SpinnerAnimationRow.tsx:186-189`.
    let token_count = foregrounded_active_teammate
        .map(|teammate| {
            teammate
                .progress
                .as_ref()
                .map_or(0, |progress| progress.token_count as usize)
        })
        .unwrap_or_else(|| leader_token_count + teammate_token_count);
    let token_count_text = format_number(token_count as u64);
    let tokens_for_width = if has_running_teammates {
        format!("{token_count_text} tokens")
    } else {
        format!(
            "{} {token_count_text} tokens",
            spinner_mode_glyph(props.mode)
        )
    };
    let tokens_width = UnicodeWidthStr::width(tokens_for_width.as_str());
    let active_thinking_status = matches!(
        next_thinking_status,
        ThinkingStatusState::Thinking { .. } | ThinkingStatusState::HoldingThinking { .. }
    );
    let mut effective_thinking_text = props
        .thinking_text
        .clone()
        .or_else(|| thinking_status_text(next_thinking_status));
    if active_thinking_status {
        if let Some(text) = effective_thinking_text.as_mut() {
            if let Some(suffix) = effective_effort_suffix
                .as_deref()
                .filter(|suffix| !suffix.is_empty())
            {
                text.push_str(suffix);
            }
        }
    }
    let mut thinking_width = effective_thinking_text
        .as_deref()
        .map(UnicodeWidthStr::width)
        .unwrap_or(0);
    let wants_thinking = effective_thinking_text.is_some();
    let mut show_thinking = wants_thinking && available_width > thinking_width;
    if !show_thinking
        && active_thinking_status
        && effective_effort_suffix
            .as_deref()
            .is_some_and(|suffix| !suffix.is_empty())
        && available_width > UnicodeWidthStr::width("thinking")
    {
        effective_thinking_text = Some("thinking".to_string());
        thinking_width = UnicodeWidthStr::width("thinking");
        show_thinking = true;
    }
    let used_after_thinking = if show_thinking { thinking_width + 3 } else { 0 };
    let show_timer = wants_timer_and_tokens && available_width > used_after_thinking + timer_width;
    let used_after_timer = used_after_thinking + if show_timer { timer_width + 3 } else { 0 };
    let show_tokens = wants_timer_and_tokens
        && token_count > 0
        && available_width > used_after_timer + tokens_width;

    let spinner_suffix = props
        .spinner_suffix
        .as_deref()
        .map(str::trim)
        .filter(|suffix| !suffix.is_empty());
    let thinking_only = show_thinking
        && active_thinking_status
        && spinner_suffix.is_none()
        && !show_timer
        && !show_tokens;
    let mut status_parts = Vec::new();
    if let Some(suffix) = spinner_suffix {
        status_parts.push(SpinnerStatusPart::Text(suffix.to_string()));
    }
    if show_timer {
        status_parts.push(SpinnerStatusPart::Text(timer));
    }
    if show_tokens {
        status_parts.push(SpinnerStatusPart::Tokens {
            mode: props.mode,
            token_count: token_count_text,
            has_running_teammates,
        });
    }
    if show_thinking {
        if let Some(thinking_text) = &effective_thinking_text {
            status_parts.push(SpinnerStatusPart::Thinking(thinking_text.clone()));
        }
    }

    // Only a thinking part glows; without one (and so without
    // `thinking_only`) the color goes unused.
    let thinking_color = if effective_thinking_text.is_none()
        || reduced_motion
        || mount_elapsed_ms < THINKING_DELAY_MS
    {
        theme.inactive
    } else {
        utils::interpolate_terminal_color(
            theme.inactive,
            theme.inactive_shimmer,
            utils::sine_opacity(anim_ms, THINKING_DELAY_MS, THINKING_GLOW_PERIOD_MS),
        )
    };
    let has_status = !status_parts.is_empty();
    let first_row = element! {
        View(flex_direction: FlexDirection::Row, flex_wrap: FlexWrap::Wrap, margin_top: 1u32, width: 100pct) {
            SpinnerGlyph(
                frame: (anim_ms / 120) as usize,
                color: Some(message_color),
                reduced_motion: reduced_motion,
                time_ms: anim_ms,
                stalled_intensity: stalled_intensity,
            )
            GlimmerMessage(
                message: message.clone(),
                mode: props.mode,
                message_color: Some(message_color),
                glimmer_index: glimmer_index,
                flash_opacity: flash_opacity,
                shimmer_color: Some(shimmer_color),
                stalled_intensity: stalled_intensity,
            )
            #({
                let byline: Option<AnyElement<'static>> = if let Some(teammate) = &foregrounded_active_teammate {
                    Some(element! {
                        View(flex_direction: FlexDirection::Row) {
                            Text(content: "(esc to interrupt ".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
                            Text(content: teammate.identity.agent_name.clone(), color: crate::utils::iocraft_color::to_iocraft_color(teammate.identity.color.as_deref(), *theme), wrap: TextWrap::NoWrap)
                            Text(content: ")".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
                        }
                    }.into_any())
                } else if has_status {
                    Some(element! {
                        SpinnerStatusByline(
                            parts: status_parts.clone(),
                            thinking_color: Some(thinking_color),
                            thinking_only: thinking_only,
                        )
                    }.into_any())
                } else { None };
                byline
            })
        }
    }
    .into_any();
    // CC `:399-434`: index 1 is the tree; or else the expanded task list
    // (`:408-414`); or else the budget and the next task or tip.
    let show_expanded_todos = expanded_view == crate::state::app_state_store::ExpandedView::Tasks;
    let expanded_tasks = tasks_v2
        .as_ref()
        .filter(|tasks| show_expanded_todos && !tasks.is_empty());
    let below = if teammate_tree.is_some() {
        Vec::new()
    } else if let Some(tasks) = expanded_tasks {
        vec![
            element! {
                View(width: 100pct, flex_direction: FlexDirection::Column) {
                    MessageResponse {
                        crate::components::task_list_v2::TaskListV2(tasks: std::sync::Arc::clone(tasks))
                    }
                }
            }
            .into_any(),
        ]
    } else {
        let budget = props.budget_text.as_ref().map(|budget| {
            element! { MessageResponse(content: budget.clone(), color: Some(theme.inactive)) }
                .into_any()
        });
        let next_or_tip = if let Some(next) = &effective_next_task {
            Some(format!("Next: {next}"))
        } else {
            // `(nextTask || effectiveTip) &&` (`Spinner.tsx:424`): an empty
            // tip is falsy.
            effective_tip
                .as_ref()
                .filter(|tip| !tip.is_empty())
                .map(|tip| format!("Tip: {tip}"))
        }
        .map(|content| {
            element! { MessageResponse(content: content, color: Some(theme.inactive)) }.into_any()
        });
        budget.into_iter().chain(next_or_tip).collect()
    };
    spinner_root(first_row, teammate_tree, below)
}

#[derive(Default, Props)]
pub struct BriefSpinnerProps {
    pub mode: SpinnerMode,
    pub override_message: Option<String>,
}

/// Maps to CC `BriefSpinner` (`Spinner.tsx:437-535`): the brief/assistant
/// mode spinner, one status line. PromptInput drops its own top margin in the
/// brief-only view, so this owns the two rows between the messages and the
/// input: a blank row, then the status flush against the input.
///
/// Not ported: the `activityManager` CLI-activity effect (`:463-470`) — the
/// tracker is unported, and the inner spinner (`:219-226`) lacks it too.
#[component]
fn BriefSpinner(props: &BriefSpinnerProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let settings =
        crate::state::app_state::use_app_state(&mut hooks, |state| state.settings.clone());
    let reduced_motion = settings.prefers_reduced_motion.unwrap_or(false);
    let random_verb = hooks.use_state(move || {
        crate::utils::lodash::sample(&crate::constants::spinner_verbs::get_spinner_verbs(Some(
            &settings,
        )))
        .cloned()
        .unwrap_or_else(|| "Working".to_string())
    });
    let verb = props
        .override_message
        .clone()
        .unwrap_or_else(|| random_verb.read().clone());
    let conn_status =
        crate::state::app_state::use_app_state(&mut hooks, |state| state.remote_connection_status);

    // Dot cycle and shimmer run off the shared clock; the spinner unmounts at
    // turn end, so no viewport pausing.
    let frame = hooks.use_animation_frame(if reduced_motion {
        None
    } else {
        Some(Duration::from_millis(120))
    });
    let time = frame.time_ms as u64;

    // Local and remote tasks are mutually exclusive (a viewer has no local
    // tasks; local mode has no remote count), so they sum.
    let running_count = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state
            .tasks
            .values()
            .filter(|task| crate::tasks::types::is_background_task(task))
            .count()
            + state.remote_background_task_count
    });

    // Connection trouble overrides the verb.
    use crate::state::app_state_store::RemoteConnectionStatus;
    let show_conn_warning = matches!(
        conn_status,
        RemoteConnectionStatus::Reconnecting | RemoteConnectionStatus::Disconnected
    );
    let conn_text = if conn_status == RemoteConnectionStatus::Reconnecting {
        "Reconnecting"
    } else {
        "Disconnected"
    };

    // Dots padded to three columns so the right-aligned count does not
    // jitter.
    let dots = if reduced_motion {
        "…  ".to_string()
    } else {
        format!("{:<3}", ".".repeat((time / 300 % 3) as usize + 1))
    };

    // The shimmer sweeps the verb backwards; none for a connection warning.
    let verb_width = hooks.use_memo(|| verb.width(), verb.clone());
    let glimmer_index = if reduced_motion || show_conn_warning {
        -100
    } else {
        crate::bridge::bridge_status_util::compute_glimmer_index(
            time / crate::bridge::bridge_status_util::SHIMMER_INTERVAL_MS,
            verb_width,
        )
    };
    let (before, shimmer, after) =
        crate::bridge::bridge_status_util::compute_shimmer_segments(&verb, glimmer_index);

    let (columns, _) = hooks.use_terminal_size();
    let right_text = if running_count > 0 {
        format!("{running_count} in background")
    } else {
        String::new()
    };
    // Right-aligned by space padding, as CC does.
    let left_width = if show_conn_warning {
        conn_text.width()
    } else {
        verb_width
    } + 3;
    let pad = (columns as isize - 2 - left_width as isize - right_text.width() as isize).max(1);

    let mut row: Vec<AnyElement<'static>> = Vec::new();
    if show_conn_warning {
        row.push(
            element! { Text(content: format!("{conn_text}{dots}"), color: theme.error) }.into_any(),
        );
    } else {
        if !before.is_empty() {
            row.push(element! { Text(content: before, color: theme.inactive) }.into_any());
        }
        if !shimmer.is_empty() {
            row.push(element! { Text(content: shimmer) }.into_any());
        }
        if !after.is_empty() {
            row.push(element! { Text(content: after, color: theme.inactive) }.into_any());
        }
        row.push(element! { Text(content: dots, color: theme.inactive) }.into_any());
    }
    if !right_text.is_empty() {
        row.push(element! { Text(content: " ".repeat(pad as usize)) }.into_any());
        row.push(element! { Text(content: right_text, color: theme.subtle) }.into_any());
    }
    element! {
        View(flex_direction: FlexDirection::Row, width: 100pct, margin_top: 1u32, padding_left: 2u32) {
            #(row)
        }
    }
}

/// Maps to CC `BriefIdleStatus` (`Spinner.tsx:537-576`): the brief-mode idle
/// placeholder, with BriefSpinner's two-row footprint so the input never
/// jumps between working, idle and disconnected.
#[component]
pub fn BriefIdleStatus(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    use crate::state::app_state_store::RemoteConnectionStatus;
    let theme = hooks.use_context::<Theme>();
    let conn_status =
        crate::state::app_state::use_app_state(&mut hooks, |state| state.remote_connection_status);
    let running_count = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state
            .tasks
            .values()
            .filter(|task| crate::tasks::types::is_background_task(task))
            .count()
            + state.remote_background_task_count
    });
    let (columns, _) = hooks.use_terminal_size();

    let show_conn_warning = matches!(
        conn_status,
        RemoteConnectionStatus::Reconnecting | RemoteConnectionStatus::Disconnected
    );
    let conn_text = if conn_status == RemoteConnectionStatus::Reconnecting {
        "Reconnecting…"
    } else {
        "Disconnected"
    };
    let left_text = if show_conn_warning { conn_text } else { "" };
    let right_text = if running_count > 0 {
        format!("{running_count} in background")
    } else {
        String::new()
    };

    if left_text.is_empty() && right_text.is_empty() {
        return element! { View(height: 2u32) }.into_any();
    }

    let pad =
        (columns as isize - 2 - left_text.width() as isize - right_text.width() as isize).max(1);
    // One text flow of nested spans, as CC's `<Text>` around them.
    let mut contents = Vec::new();
    if !left_text.is_empty() {
        let mut left = MixedTextContent::new(left_text);
        left.color = Some(theme.error);
        contents.push(left);
    }
    if !right_text.is_empty() {
        contents.push(MixedTextContent::new(" ".repeat(pad as usize)));
        let mut right = MixedTextContent::new(right_text);
        right.color = Some(theme.subtle);
        contents.push(right);
    }
    element! {
        View(margin_top: 1u32, padding_left: 2u32) {
            MixedText(contents: contents)
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    // CC `Spinner()` (Spinner.tsx:578) advances its glyph every 120ms on the
    // shared clock. The startup screens used to mount a static
    // `SpinnerGlyph(frame: 0)` in its place, which never moved; this mounts
    // the real thing with no AppStateProvider, as main.rs's resume screen
    // does, and reads frames until the glyph has changed. A spinner that
    // never moves draws no new frame and leaves the test to the harness
    // timeout.
    #[test]
    fn plain_spinner_animates_without_an_app_state_provider() {
        use futures::StreamExt;
        let mut app = element! {
            View(flex_direction: FlexDirection::Row) {
                Spinner
                Text(content: " Resuming conversation…")
            }
        };
        futures::executor::block_on(async {
            let mut frames = Box::pin(app.mock_terminal_render_loop(MockTerminalConfig::default()));
            let mut glyphs = std::collections::BTreeSet::<String>::new();
            while glyphs.len() < 2 {
                let canvas = frames.next().await.expect("the spinner ended");
                if let Some(glyph) = canvas
                    .to_string()
                    .lines()
                    .next()
                    .and_then(|line| line.trim_start().chars().next())
                {
                    glyphs.insert(glyph.to_string());
                }
            }
        });
    }

    #[test]
    fn spinner_row_clock_matches_cc_2_1_280_cadence() {
        // chunk-dgxaxeme.js:841: `Li(t ? null : l === "requesting" && !R ? 50 : 100)`.
        assert_eq!(
            spinner_row_interval(SpinnerMode::Requesting, false, false),
            Some(Duration::from_millis(50))
        );
        for mode in [
            SpinnerMode::Responding,
            SpinnerMode::Thinking,
            SpinnerMode::ToolUse,
        ] {
            assert_eq!(
                spinner_row_interval(mode, false, false),
                Some(Duration::from_millis(100)),
                "{mode:?}"
            );
        }
        assert_eq!(
            spinner_row_interval(SpinnerMode::Responding, true, false),
            Some(Duration::from_millis(1_000))
        );
        assert_eq!(
            spinner_row_interval(SpinnerMode::Requesting, false, true),
            None
        );
    }

    fn render_text(element: impl Into<AnyElement<'static>>) -> String {
        let canvas = element.into().render(None);
        canvas.to_string().trim().to_string()
    }

    #[test]
    fn spinner_with_verb_can_render_reduced_motion_main_screen_row() {
        let text = render_text(element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                // SpinnerWithVerb reads settings, effort, spinner_tip, tasks and
                // the teammate-selection fields. Default state is the fixture
                // for every test in this module: they assert on the verb row,
                // timer and token copy, all driven by props.
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        SpinnerWithVerb(message: "Thinking".to_string(), reduced_motion: true)
                    }.into_any()),
                )
            }
        });

        // Cometix Special modification: timer shows immediately (no verbose/30s gate).
        assert!(
            text.contains("● Thinking…"),
            "reduced-motion glyph + verb; canvas=\n{text}"
        );
        assert!(
            text.contains("0s") || text.contains("1s"),
            "immediate wall-elapsed timer on first paint; canvas=\n{text}"
        );
    }

    #[component]
    fn ReducedMotionSpinnerHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let test_store = hooks.use_const(|| {
            let mut settings = crate::utils::settings::SettingsJson::default();
            settings.prefers_reduced_motion = Some(true);
            let mut initial = crate::state::app_state_store::AppState::default();
            initial.settings = std::sync::Arc::new(settings);
            crate::state::store::AppStore::new(initial, None)
        });

        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(test_store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        SpinnerWithVerb(message: "Thinking".to_string())
                    }.into_any()),
                )
            }
        }
    }

    #[test]
    fn spinner_with_verb_uses_runtime_reduced_motion_context() {
        let text = render_text(element!(ReducedMotionSpinnerHarness));

        assert!(
            text.contains("● Thinking…"),
            "settings prefers_reduced_motion; canvas=\n{text}"
        );
    }

    #[test]
    fn reduced_motion_keeps_wall_elapsed_timer_via_override() {
        // Anim clock is paused under reduced_motion; elapsed still comes from
        // wall/override so the immediate timer stays correct.
        let text = render_text(element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        SpinnerWithVerb(
                            message: "Waiting".to_string(),
                            reduced_motion: true,
                            response_length: 8_000usize,
                            time_ms_override: Some(5_000u64),
                        )
                    }.into_any()),
                )
            }
        });
        assert!(text.contains("● Waiting…"), "canvas=\n{text}");
        assert!(text.contains("5s"), "canvas=\n{text}");
        assert!(text.contains("tokens"), "canvas=\n{text}");
    }

    #[test]
    fn spinner_verb_candidates_match_official_settings_modes() {
        let mut replace_settings = SettingsJson::default();
        replace_settings.spinner_verbs =
            Some(crate::utils::settings::types::SpinnerVerbsSettings {
                mode: "replace".to_string(),
                verbs: vec!["Reviewing".to_string(), "".to_string()],
            });
        assert_eq!(
            spinner_verb_candidates(Some(&replace_settings)),
            vec!["Reviewing".to_string()]
        );

        let mut empty_replace_settings = SettingsJson::default();
        empty_replace_settings.spinner_verbs =
            Some(crate::utils::settings::types::SpinnerVerbsSettings {
                mode: "replace".to_string(),
                verbs: Vec::new(),
            });
        assert_eq!(
            spinner_verb_candidates(Some(&empty_replace_settings))[0],
            "Accomplishing"
        );

        let mut append_settings = SettingsJson::default();
        append_settings.spinner_verbs = Some(crate::utils::settings::types::SpinnerVerbsSettings {
            mode: "append".to_string(),
            verbs: vec!["Reviewing".to_string()],
        });
        let candidates = spinner_verb_candidates(Some(&append_settings));
        assert_eq!(candidates[0], "Accomplishing");
        assert_eq!(candidates.last().map(String::as_str), Some("Reviewing"));
    }

    #[component]
    fn ConfigSpinnerVerbHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut settings = SettingsJson::default();
        settings.spinner_verbs = Some(crate::utils::settings::types::SpinnerVerbsSettings {
            mode: "replace".to_string(),
            verbs: vec!["Reviewing".to_string()],
        });
        let test_store = hooks.use_const(move || {
            let mut initial = crate::state::app_state_store::AppState::default();
            initial.settings = std::sync::Arc::new(settings);
            crate::state::store::AppStore::new(initial, None)
        });

        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(test_store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        SpinnerWithVerb(reduced_motion: true)
                    }.into_any()),
                )
            }
        }
    }

    #[test]
    fn spinner_with_verb_reads_readonly_runtime_spinner_verbs_settings() {
        let _task_guard = crate::utils::tasks::TASK_TOOL_TEST_LOCK.lock().unwrap();
        crate::utils::tasks::TASK_TOOL_STORE.lock().unwrap().clear();
        let text = render_text(element!(ConfigSpinnerVerbHarness));

        // CC SpinnerAnimationRow.tsx:182 appends timerText (formatDuration(0) = "0s",
        // utils/format.ts:41) whenever width allows; tokens part stays hidden at 0.
        assert_eq!(text, "● Reviewing… (0s)");
    }

    type TeammateTask = crate::tasks::in_process_teammate_task::InProcessTeammateTaskState;

    fn teammate(id: &str, name: &str) -> TeammateTask {
        crate::tasks::in_process_teammate_task::in_process_teammate_task_state_for_test(
            id, name, "team",
        )
    }

    fn teammate_progress(
        tool_use_count: usize,
        token_count: u64,
        activity: Option<&str>,
    ) -> Option<crate::tasks::local_agent_task::AgentProgress> {
        Some(crate::tasks::local_agent_task::AgentProgress {
            tool_use_count,
            token_count,
            last_activity: activity.map(|description| {
                crate::tasks::local_agent_task::ToolActivity {
                    tool_name: "Read".to_string(),
                    input: serde_json::Value::Null,
                    activity_description: Some(description.to_string()),
                    is_search: false,
                    is_read: false,
                }
            }),
            recent_activities: Vec::new(),
            summary: None,
        })
    }

    fn seed_teammate_tasks(
        initial: &mut crate::state::app_state_store::AppState,
        tasks: Vec<TeammateTask>,
        show_tree: bool,
    ) {
        for task in tasks {
            std::sync::Arc::make_mut(&mut initial.tasks).insert(
                task.task_id.clone(),
                std::sync::Arc::new(crate::tasks::types::TaskState::InProcessTeammate(task)),
            );
        }
        if show_tree {
            initial.expanded_view = crate::state::app_state_store::ExpandedView::Teammates;
        }
    }

    #[component]
    fn TeammateSpinnerHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut alpha = teammate("task-alpha", "alpha");
        alpha.identity.color = Some("purple".to_string());
        alpha.progress = teammate_progress(2, 1_200, Some("Reviewing session restore"));
        alpha.messages = vec![crate::types::message::Message::Assistant(
            crate::types::message::AssistantMessage {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now(),
                content: vec![crate::types::message::AssistantContent::Text(
                    "Checking preview line".to_string().into(),
                )],
                model: None,
                stop_reason: None,
                usage: None,
            },
        )];
        let snapshots = vec![alpha];
        let test_store = hooks.use_const(move || {
            let mut initial = crate::state::app_state_store::AppState::default();
            seed_teammate_tasks(&mut initial, snapshots, true);
            initial.show_teammate_message_preview = true;
            crate::state::store::AppStore::new(initial, None)
        });

        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(test_store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        SpinnerWithVerb(
                            message: "Thinking".to_string(),
                            reduced_motion: true,
                            response_length: 400usize,
                        )
                    }.into_any()),
                )
            }
        }
    }

    #[component]
    fn LeaderIdleToggleHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut idler = teammate("task-idler", "idler");
        idler.is_idle = true;
        let snapshots = vec![idler, teammate("task-busy", "busy")];
        let test_store = hooks.use_const(move || {
            let mut initial = crate::state::app_state_store::AppState::default();
            seed_teammate_tasks(&mut initial, snapshots, true);
            crate::state::store::AppStore::new(initial, None)
        });
        let mut leader_is_idle = hooks.use_state(|| false);
        hooks.use_terminal_events(move |event| {
            if matches!(
                event,
                TerminalEvent::Key(KeyEvent {
                    kind: KeyEventKind::Press,
                    ..
                })
            ) {
                leader_is_idle.set(true);
            }
        });
        let leader_is_idle = leader_is_idle.get();
        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(test_store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        SpinnerWithVerb(
                            message: "Thinking".to_string(),
                            reduced_motion: true,
                            response_length: 400usize,
                            leader_is_idle: leader_is_idle,
                        )
                    }.into_any()),
                )
            }
        }
    }

    /// CC keeps the teammate tree at index 1 of every spinner return, so
    /// React keeps each line — and its idle count — when the leader goes idle
    /// (`Spinner.tsx:288` after `:375`). Frame-driven: once the idle
    /// teammate's count has passed 0s with the leader working, a key turns
    /// the leader idle, and the line must go on counting rather than restart.
    #[test]
    fn the_tree_lines_keep_their_state_when_the_leader_goes_idle() {
        use futures::StreamExt;
        let (keys, events) = futures::channel::mpsc::unbounded();
        let frames = futures::executor::block_on(async move {
            let mut app = element!(LeaderIdleToggleHarness);
            let mut render_loop = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(120, 20),
            ));
            let mut frames = Vec::new();
            let mut sent = false;
            while let Some(canvas) = render_loop.next().await {
                let text = canvas.to_string();
                let counted =
                    text.contains("@idler: Idle for ") && !text.contains("@idler: Idle for 0s");
                let leader_idle = text.contains("Idle · teammates running");
                frames.push(text);
                if !sent && counted && !leader_idle {
                    keys.unbounded_send(TerminalEvent::Key(KeyEvent::new(
                        KeyEventKind::Press,
                        KeyCode::Char('x'),
                    )))
                    .expect("send the key");
                    sent = true;
                } else if sent && leader_idle {
                    break;
                }
            }
            frames
        });
        let last = frames.last().expect("a frame");
        assert!(
            last.contains("@idler: Idle for ") && !last.contains("@idler: Idle for 0s"),
            "frames={frames:?}"
        );
    }

    #[test]
    fn spinner_with_verb_reads_app_tasks_for_tree() {
        let text = render_text(element!(TeammateSpinnerHarness));

        assert!(text.contains("Thinking…"), "canvas=\n{text}");
        assert!(text.contains("team-lead"), "canvas=\n{text}");
        assert!(text.contains("@alpha"), "canvas=\n{text}");
        assert!(
            text.contains("Reviewing session restore"),
            "canvas=\n{text}"
        );
        assert!(text.contains("2 tool uses"), "canvas=\n{text}");
        assert!(text.contains("1.2k tokens"), "canvas=\n{text}");
        assert!(text.contains("Checking preview line"), "canvas=\n{text}");
    }

    #[component]
    fn TeammateTokenSpinnerHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut beta = teammate("task-beta", "beta");
        beta.progress = teammate_progress(0, 1_200, None);
        let snapshots = vec![beta];
        let test_store = hooks.use_const(move || {
            let mut initial = crate::state::app_state_store::AppState::default();
            seed_teammate_tasks(&mut initial, snapshots, false);
            crate::state::store::AppStore::new(initial, None)
        });

        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(test_store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        SpinnerWithVerb(
                            message: "Thinking".to_string(),
                            reduced_motion: true,
                            response_length: 400usize,
                        )
                    }.into_any()),
                )
            }
        }
    }

    #[test]
    fn spinner_with_verb_counts_runtime_teammate_tokens_without_leader_arrow() {
        let text = render_text(element!(TeammateTokenSpinnerHarness));

        assert!(text.contains("1.3k tokens"), "canvas=\n{text}");
        assert!(!text.contains("↓ 1.3k tokens"), "canvas=\n{text}");
    }

    #[component]
    fn LeaderIdleTeammateSpinnerHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut gamma = teammate("task-gamma", "gamma");
        gamma.progress = teammate_progress(0, 900, Some("Checking worker state"));
        let snapshots = vec![gamma];
        let test_store = hooks.use_const(move || {
            let mut initial = crate::state::app_state_store::AppState::default();
            seed_teammate_tasks(&mut initial, snapshots, true);
            crate::state::store::AppStore::new(initial, None)
        });

        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(test_store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        SpinnerWithVerb(
                            message: "Thinking".to_string(),
                            reduced_motion: true,
                            response_length: 400usize,
                            leader_is_idle: true,
                        )
                    }.into_any()),
                )
            }
        }
    }

    #[test]
    fn spinner_with_verb_shows_static_leader_idle_when_teammates_run() {
        let text = render_text(element!(LeaderIdleTeammateSpinnerHarness));

        assert!(
            text.contains("✻ Idle · teammates running"),
            "canvas=\n{text}"
        );
        assert!(text.contains("team-lead"), "canvas=\n{text}");
        assert!(text.contains("@gamma"), "canvas=\n{text}");
        assert!(text.contains("Checking worker state"), "canvas=\n{text}");
        assert!(!text.contains("Thinking…"), "canvas=\n{text}");
    }

    #[component]
    fn LeaderIdleViewingLocalAgentHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let test_store = hooks.use_const(|| {
            let mut initial = crate::state::app_state_store::AppState::default();
            seed_teammate_tasks(&mut initial, vec![teammate("task-gamma", "gamma")], false);
            std::sync::Arc::make_mut(&mut initial.tasks).insert(
                "agent-1".to_string(),
                std::sync::Arc::new(crate::tasks::types::TaskState::LocalAgent(
                    crate::tasks::local_agent_task::local_agent_task_state_for_test(
                        "agent-1", "running",
                    ),
                )),
            );
            initial.viewing_agent_task_id = Some("agent-1".to_string());
            crate::state::store::AppStore::new(initial, None)
        });

        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(test_store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        SpinnerWithVerb(
                            message: "Thinking".to_string(),
                            reduced_motion: true,
                            leader_is_idle: true,
                        )
                    }.into_any()),
                )
            }
        }
    }

    /// CC `Spinner.tsx:288` keys the leader-idle row on `!foregroundedTeammate`
    /// (`getViewedTeammateTask`): viewing a local agent is not viewing a
    /// teammate, so the idle row still shows.
    #[test]
    fn spinner_with_verb_shows_leader_idle_while_viewing_a_local_agent() {
        let text = render_text(element!(LeaderIdleViewingLocalAgentHarness));

        assert!(
            text.contains("✻ Idle · teammates running"),
            "canvas=\n{text}"
        );
        assert!(!text.contains("Thinking…"), "canvas=\n{text}");
    }

    /// A spinner first mounted on the leader-idle early return, then switched
    /// to the verb row when the last teammate leaves. Every hook has to run on
    /// both renders: one after the return used to panic iocraft with
    /// "Unexpected hook type!" on the switch.
    #[test]
    fn spinner_with_verb_survives_leaving_the_leader_idle_branch() {
        use futures::StreamExt;

        let mut initial = crate::state::app_state_store::AppState::default();
        seed_teammate_tasks(&mut initial, vec![teammate("task-gamma", "gamma")], false);
        let store = crate::state::store::AppStore::new(initial, None);
        let store_for_tree = store.clone();

        futures::executor::block_on(async move {
            let mut app = element! {
                ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store_for_tree),
                        children: crate::state::app_state::ProviderChildren::new(|| element! {
                            SpinnerWithVerb(
                                message: "Thinking".to_string(),
                                reduced_motion: true,
                                leader_is_idle: true,
                            )
                        }.into_any()),
                    )
                }
            };
            let mut frames = Box::pin(app.mock_terminal_render_loop(MockTerminalConfig::default()));
            let first = frames.next().await.expect("the spinner ended").to_string();
            assert!(
                first.contains("✻ Idle · teammates running"),
                "canvas=\n{first}"
            );
            store.replace_with(|state| std::sync::Arc::make_mut(&mut state.tasks).clear());
            // The hook panic this guards against propagates out of the poll
            // and fails the test at once; a verb row that never comes leaves
            // the test to the harness timeout.
            while !frames
                .next()
                .await
                .expect("the verb row never replaced the idle row")
                .to_string()
                .contains("Thinking…")
            {}
        });
    }

    #[component]
    fn ForegroundedIdleTeammateSpinnerHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut delta = teammate("task-delta", "delta");
        delta.is_idle = true;
        // CC `Spinner.tsx:313` `Date.now() - startTime`: started 2m 5s ago.
        delta.start_time_ms = crate::utils::task::framework::now_ms() - 125_000;
        // Paused time is not taken off here (the tree's lines take it off).
        delta.total_paused_ms = Some(60_000);
        delta.progress = teammate_progress(0, 300, None);
        let mut epsilon = teammate("task-epsilon", "epsilon");
        epsilon.is_idle = true;
        epsilon.progress = teammate_progress(0, 450, None);
        let snapshots = vec![delta, epsilon];
        let test_store = hooks.use_const(move || {
            let mut initial = crate::state::app_state_store::AppState::default();
            seed_teammate_tasks(&mut initial, snapshots, true);
            initial.viewing_agent_task_id = Some("task-delta".to_string());
            crate::state::store::AppStore::new(initial, None)
        });

        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(test_store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        SpinnerWithVerb(
                            message: "Thinking".to_string(),
                            reduced_motion: true,
                            response_length: 400usize,
                            leader_is_idle: true,
                        )
                    }.into_any()),
                )
            }
        }
    }

    #[test]
    fn spinner_with_verb_shows_static_foregrounded_idle_teammate() {
        let text = render_text(element!(ForegroundedIdleTeammateSpinnerHarness));

        assert!(text.contains("✻ Worked for 2m"), "canvas=\n{text}");
        assert!(text.contains("team-lead: Idle"), "canvas=\n{text}");
        assert!(text.contains("@delta"), "canvas=\n{text}");
        assert!(text.contains("@epsilon"), "canvas=\n{text}");
        assert!(!text.contains("● Thinking"), "canvas=\n{text}");
    }

    #[component]
    fn ForegroundedActiveTeammateSpinnerHarness(
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let mut zeta = teammate("task-zeta", "zeta");
        zeta.progress = teammate_progress(0, 700, Some("Hidden foreground activity"));
        zeta.spinner_verb = Some("Auditing teammate work".to_string());
        let mut eta = teammate("task-eta", "eta");
        eta.progress = teammate_progress(0, 450, Some("Checking parallel work"));
        let snapshots = vec![zeta, eta];
        let test_store = hooks.use_const(move || {
            let mut initial = crate::state::app_state_store::AppState::default();
            seed_teammate_tasks(&mut initial, snapshots, true);
            initial.viewing_agent_task_id = Some("task-zeta".to_string());
            crate::state::store::AppStore::new(initial, None)
        });

        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(test_store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        SpinnerWithVerb(
                            // Maps to CC overrideMessage / leaderVerb (tree shows
                            // this while main spinner uses the foregrounded verb).
                            message: "Planning".to_string(),
                            reduced_motion: true,
                            response_length: 400usize,
                        )
                    }.into_any()),
                )
            }
        }
    }

    #[test]
    fn spinner_with_verb_uses_foregrounded_active_teammate_verb() {
        let text = render_text(element!(ForegroundedActiveTeammateSpinnerHarness));

        assert!(text.contains("Auditing teammate work…"), "canvas=\n{text}");
        assert!(text.contains("team-lead: Planning…"), "canvas=\n{text}");
        assert!(text.contains("@zeta"), "canvas=\n{text}");
        assert!(text.contains("@eta"), "canvas=\n{text}");
        assert!(text.contains("Checking parallel work…"), "canvas=\n{text}");
        assert!(text.contains("(esc to interrupt zeta)"), "canvas=\n{text}");
        assert!(!text.contains("Thinking…"), "canvas=\n{text}");
        assert!(!text.contains("(0s"), "canvas=\n{text}");
        assert!(
            !text.contains("Hidden foreground activity…"),
            "foregrounded teammate activity is represented by the main spinner verb; canvas=\n{text}"
        );
    }

    #[component]
    fn ForegroundedActiveTeammateWithoutVerbSpinnerHarness(
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let mut theta = teammate("task-theta", "theta");
        theta.progress = teammate_progress(0, 300, Some("Activity belongs in the tree"));
        let snapshots = vec![theta];
        let test_store = hooks.use_const(move || {
            let mut settings = SettingsJson::default();
            settings.spinner_verbs = Some(crate::utils::settings::types::SpinnerVerbsSettings {
                mode: "replace".to_string(),
                verbs: vec!["Reviewing".to_string()],
            });
            let mut initial = crate::state::app_state_store::AppState::default();
            initial.settings = std::sync::Arc::new(settings);
            seed_teammate_tasks(&mut initial, snapshots, true);
            initial.viewing_agent_task_id = Some("task-theta".to_string());
            crate::state::store::AppStore::new(initial, None)
        });

        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(test_store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        SpinnerWithVerb(
                            message: "Leader fallback".to_string(),
                            reduced_motion: true,
                            response_length: 400usize,
                        )
                    }.into_any()),
                )
            }
        }
    }

    #[test]
    fn spinner_with_verb_does_not_use_foregrounded_activity_as_main_verb() {
        let text = render_text(element!(
            ForegroundedActiveTeammateWithoutVerbSpinnerHarness
        ));

        assert!(text.contains("● Reviewing…"), "canvas=\n{text}");
        assert!(text.contains("@theta"), "canvas=\n{text}");
        assert!(
            !text.contains("Activity belongs in the tree…"),
            "official foregrounded teammate fallback uses spinnerVerb/random verb, not last activity; canvas=\n{text}"
        );
    }

    #[test]
    fn spinner_with_verb_prefers_current_task_active_form_and_shows_next_task() {
        let tasks = vec![
            crate::utils::tasks::TaskRecord {
                id: "1".to_string(),
                subject: "Blocked pending".to_string(),
                description: String::new(),
                active_form: None,
                status: "pending".to_string(),
                owner: None,
                blocks: Vec::new(),
                blocked_by: vec!["2".to_string()],
                metadata: None,
            },
            crate::utils::tasks::TaskRecord {
                id: "2".to_string(),
                subject: "Implement core".to_string(),
                description: String::new(),
                active_form: Some("Implementing core".to_string()),
                status: "in_progress".to_string(),
                owner: None,
                blocks: Vec::new(),
                blocked_by: Vec::new(),
                metadata: None,
            },
            crate::utils::tasks::TaskRecord {
                id: "3".to_string(),
                subject: "Write docs".to_string(),
                description: String::new(),
                active_form: None,
                status: "pending".to_string(),
                owner: None,
                blocks: Vec::new(),
                blocked_by: Vec::new(),
                metadata: None,
            },
        ];

        let snapshot = spinner_tasks_snapshot_from_tasks(&tasks);

        assert_eq!(snapshot.current_verb.as_deref(), Some("Implementing core"));
        assert_eq!(snapshot.next_pending_subject.as_deref(), Some("Write docs"));
    }

    #[component]
    fn EffortSuffixSpinnerHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let test_store = hooks.use_const(|| {
            let mut initial = crate::state::app_state_store::AppState::default();
            initial.effort_value = Some(crate::utils::effort::EffortValue::Named(
                "medium".to_string(),
            ));
            crate::state::store::AppStore::new(initial, None)
        });

        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(test_store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        SpinnerWithVerb(
                            mode: SpinnerMode::Thinking,
                            message: "Thinking".to_string(),
                            reduced_motion: true,
                            time_ms_override: Some(3_100u64),
                        )
                    }.into_any()),
                )
            }
        }
    }

    /// CC `Spinner.tsx:150`, `:198-201`, `:415-433`: the spinner takes the
    /// task list from the shared store rather than reading the directory
    /// itself — the current task's active form as its verb, the next pending
    /// task below. The tasks are created after it mounts: the store's update
    /// signal, not a render, brings them in.
    #[tokio::test]
    async fn spinner_reads_the_task_list_from_the_shared_store() {
        use futures::StreamExt;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _guard = crate::utils::tasks::TASK_TOOL_TEST_LOCK.lock().unwrap();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-spinner-tasks-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _config_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _list_guard = EnvVarGuard::set("CLAUDE_CODE_TASK_LIST_ID", "spinner");
        let _tasks_guard = EnvVarGuard::set("CLAUDE_CODE_ENABLE_TASKS", "1");
        let mut app = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        SpinnerWithVerb(reduced_motion: true)
                    }.into_any()),
                )
            }
        };
        let mut frames = Box::pin(app.mock_terminal_render_loop(MockTerminalConfig::default()));
        let first = frames.next().await.expect("the spinner ended").to_string();
        assert!(!first.contains("Next:"), "canvas=\n{first}");
        for (subject, active_form, status) in [
            ("Implement core", Some("Implementing core"), "in_progress"),
            ("Write docs", None, "pending"),
        ] {
            crate::utils::tasks::create_task(
                "spinner",
                crate::utils::tasks::NewTaskData {
                    subject: subject.to_string(),
                    description: String::new(),
                    active_form: active_form.map(str::to_string),
                    status: status.to_string(),
                    owner: None,
                    blocks: Vec::new(),
                    blocked_by: Vec::new(),
                    metadata: None,
                },
            )
            .unwrap();
        }
        loop {
            let text = frames.next().await.expect("the spinner ended").to_string();
            if text.contains("Implementing core…") && text.contains("Next: Write docs") {
                break;
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// CC `Spinner.tsx:408-414`: with the task view expanded, the spinner
    /// carries the task list instead of the next task or a tip.
    #[tokio::test]
    async fn spinner_carries_the_expanded_task_list_like_official() {
        use futures::StreamExt;
        crate::utils::process_runtime::initialize_test_process_runtime();
        let _guard = crate::utils::tasks::TASK_TOOL_TEST_LOCK.lock().unwrap();
        let _env_guard = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-spinner-expanded-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _config_guard = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &root);
        let _list_guard = EnvVarGuard::set("CLAUDE_CODE_TASK_LIST_ID", "expanded");
        let _tasks_guard = EnvVarGuard::set("CLAUDE_CODE_ENABLE_TASKS", "1");
        for (subject, status) in [("Outline", "in_progress"), ("Write docs", "pending")] {
            crate::utils::tasks::create_task(
                "expanded",
                crate::utils::tasks::NewTaskData {
                    subject: subject.to_string(),
                    description: String::new(),
                    active_form: None,
                    status: status.to_string(),
                    owner: None,
                    blocks: Vec::new(),
                    blocked_by: Vec::new(),
                    metadata: None,
                },
            )
            .unwrap();
        }
        let mut initial = crate::state::app_state_store::AppState::default();
        initial.expanded_view = crate::state::app_state_store::ExpandedView::Tasks;
        let store = crate::state::store::AppStore::new(initial, None);
        let mut app = element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(store),
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        SpinnerWithVerb(reduced_motion: true)
                    }.into_any()),
                )
            }
        };
        let mut frames = Box::pin(
            app.mock_terminal_render_loop(MockTerminalConfig::default().with_size(120, 30)),
        );
        loop {
            let text = frames.next().await.expect("the spinner ended").to_string();
            if text.contains("Write docs") {
                // The verb row reads "Outline…" too; the task row carries
                // its icon.
                let row = format!(
                    "{} Outline",
                    crate::constants::figures::get().square_small_filled
                );
                assert!(text.contains(&row), "canvas=\n{text}");
                assert!(!text.contains("Next:"), "canvas=\n{text}");
                break;
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The REPL's turn clock: the turn began 100s ago, 10s of it already
    /// paused, and a pause began 30s ago.
    #[component]
    fn TurnClockSpinnerHarness(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let now = crate::utils::task::framework::now_ms();
        let loading_start_time_ref = hooks.use_ref(move || now - 100_000);
        let total_paused_ms_ref = hooks.use_ref(|| 10_000u64);
        let pause_start_time_ref = hooks.use_ref(move || Some(now - 30_000));
        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        SpinnerWithVerb(
                            message: "Working".to_string(),
                            reduced_motion: true,
                            loading_start_time_ref: Some(loading_start_time_ref),
                            total_paused_ms_ref: Some(total_paused_ms_ref),
                            pause_start_time_ref: Some(pause_start_time_ref),
                        )
                    }.into_any()),
                )
            }
        }
    }

    /// CC `SpinnerAnimationRow.tsx:101-106`: the elapsed time comes from the
    /// REPL's refs, not from when the spinner mounted, and a pause in
    /// progress holds it at the pause's start: 100s - 30s - 10s = 1m 0s.
    #[test]
    fn spinner_reads_the_repl_turn_clock_and_holds_during_a_pause() {
        let text = render_text(element!(TurnClockSpinnerHarness));

        assert!(text.contains("1m 0s"), "canvas=\n{text}");
    }

    #[test]
    fn spinner_with_verb_appends_runtime_effort_suffix_to_active_thinking() {
        let text = render_text(element!(EffortSuffixSpinnerHarness));

        assert!(
            text.contains("thinking with medium effort"),
            "canvas=\n{text}"
        );
    }

    #[test]
    fn spinner_status_line_can_show_timer_tokens_suffix_tip_and_budget() {
        let text = render_text(element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        SpinnerWithVerb(
                            message: "Working".to_string(),
                            response_length: 8_000usize,
                            time_ms_override: Some(1_500u64),
                            spinner_suffix: Some("esc to interrupt".to_string()),
                            spinner_tip: Some("Use /clear to start fresh".to_string()),
                            budget_text: Some("Target: 2.0k / 4.0k (50%)".to_string()),
                        )
                    }.into_any()),
                )
            }
        });

        assert!(text.contains("Working…"), "canvas=\n{text}");
        assert!(text.contains("esc to interrupt"), "canvas=\n{text}");
        assert!(text.contains("↓ 2.0k tokens"), "canvas=\n{text}");
        assert!(
            text.contains("Target: 2.0k / 4.0k (50%)"),
            "canvas=\n{text}"
        );
        assert!(
            text.contains("Tip: Use /clear to start fresh"),
            "canvas=\n{text}"
        );
    }

    #[test]
    fn spinner_shows_timer_and_tokens_immediately_without_official_gate() {
        // Cometix Special modification: no verbose / 30s gate.
        let with_tokens = render_text(element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        SpinnerWithVerb(
                            message: "Waiting".to_string(),
                            response_length: 8_000usize,
                            time_ms_override: Some(1_500u64),
                            reduced_motion: true,
                        )
                    }.into_any()),
                )
            }
        });
        assert!(with_tokens.contains("Waiting…"), "canvas=\n{with_tokens}");
        assert!(with_tokens.contains("1s"), "canvas=\n{with_tokens}");
        assert!(
            with_tokens.contains("tokens"),
            "token counter should show immediately; canvas=\n{with_tokens}"
        );

        let no_tokens_yet = render_text(element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    children: crate::state::app_state::ProviderChildren::new(|| element! {
                        SpinnerWithVerb(
                            message: "Waiting".to_string(),
                            response_length: 0usize,
                            time_ms_override: Some(1_500u64),
                            reduced_motion: true,
                        )
                    }.into_any()),
                )
            }
        });
        assert!(no_tokens_yet.contains("1s"), "canvas=\n{no_tokens_yet}");
        assert!(
            !no_tokens_yet.contains("tokens"),
            "token counter stays hidden while count is 0; canvas=\n{no_tokens_yet}"
        );
    }

    #[test]
    fn effective_spinner_tip_matches_official_time_based_tip_order() {
        assert_eq!(
            effective_spinner_tip(30_001, Some("Custom tip"), false, true, 0).as_deref(),
            Some(
                "Use /btw to ask a quick side question without interrupting Claude's current work"
            )
        );
        assert_eq!(
            effective_spinner_tip(1_800_001, Some("Custom tip"), false, true, 0).as_deref(),
            Some("Use /clear to start fresh when switching topics and free up context")
        );
        assert_eq!(
            effective_spinner_tip(1_800_001, Some("Custom tip"), false, false, 0).as_deref(),
            Some("Custom tip")
        );
        assert_eq!(
            effective_spinner_tip(30_001, Some("Custom tip"), true, true, 0),
            None
        );
        assert_eq!(
            effective_spinner_tip(30_001, Some("Custom tip"), false, true, 1).as_deref(),
            Some("Custom tip")
        );
    }

    #[derive(Default, Props)]
    struct ConfigSpinnerTipHarnessProps {
        spinner_tip: Option<String>,
    }

    /// Settings carrying `spinnerTipsOverride` custom tips, which only reach
    /// the spinner through the REPL's pick (`getRelevantTips`), and an
    /// `AppState.spinnerTip`, which only reaches it through the REPL's prop.
    #[component]
    fn ConfigSpinnerTipHarness(
        mut hooks: Hooks,
        props: &ConfigSpinnerTipHarnessProps,
    ) -> impl Into<AnyElement<'static>> {
        let mut settings = SettingsJson::default();
        settings.spinner_tips_override = Some(crate::utils::settings::types::SpinnerTipsOverride {
            exclude_default: Some(true),
            tips: vec!["Custom operator tip".to_string()],
        });
        let test_store = hooks.use_const(move || {
            let mut initial = crate::state::app_state_store::AppState::default();
            initial.settings = std::sync::Arc::new(settings);
            initial.spinner_tip = Some("Tip held in app state".to_string());
            crate::state::store::AppStore::new(initial, None)
        });
        let spinner_tip = props.spinner_tip.clone();

        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: Some(test_store.clone()),
                    children: crate::state::app_state::ProviderChildren::new(move || element! {
                        SpinnerWithVerb(
                            message: "Working".to_string(),
                            reduced_motion: true,
                            spinner_tip: spinner_tip.clone(),
                        )
                    }.into_any()),
                )
            }
        }
    }

    /// CC `Spinner.tsx:343-349`, `:424-430`: the tip row is the `spinnerTip`
    /// prop, shown when truthy; the spinner neither picks a tip nor reads
    /// `AppState.spinnerTip` itself (the REPL does, `REPL.tsx:983`).
    #[test]
    fn spinner_with_verb_shows_only_the_tip_it_is_given_like_official() {
        let text = render_text(element!(ConfigSpinnerTipHarness));
        assert!(text.contains("Working…"), "canvas=\n{text}");
        assert!(!text.contains("Tip:"), "canvas=\n{text}");

        let text = render_text(element!(ConfigSpinnerTipHarness(
            spinner_tip: Some("Use /theme to change the color theme".to_string()),
        )));
        assert!(
            text.contains("Tip: Use /theme to change the color theme"),
            "canvas=\n{text}"
        );
        assert!(!text.contains("Custom operator tip"), "canvas=\n{text}");

        let text = render_text(element!(
            ConfigSpinnerTipHarness(spinner_tip: Some(String::new()))
        ));
        assert!(!text.contains("Tip:"), "canvas=\n{text}");
    }

    #[test]
    fn thinking_status_tracks_official_minimum_and_duration_windows() {
        let thinking =
            next_thinking_status_state(ThinkingStatusState::Idle, SpinnerMode::Thinking, 100);
        assert_eq!(thinking_status_text(thinking).as_deref(), Some("thinking"));

        let holding = next_thinking_status_state(thinking, SpinnerMode::Responding, 1_000);
        assert_eq!(thinking_status_text(holding).as_deref(), Some("thinking"));

        let thought = next_thinking_status_state(holding, SpinnerMode::Responding, 2_100);
        assert_eq!(
            thinking_status_text(thought).as_deref(),
            Some("thought for 1s")
        );

        let cleared = next_thinking_status_state(thought, SpinnerMode::Responding, 4_200);
        assert_eq!(thinking_status_text(cleared), None);
    }

    #[test]
    fn token_indicator_uses_official_round_response_length_div_four() {
        assert_eq!(estimated_token_count_from_chars(0), 0);
        assert_eq!(estimated_token_count_from_chars(1), 0);
        assert_eq!(estimated_token_count_from_chars(2), 1);
        assert_eq!(estimated_token_count_from_chars(6), 2);
    }

    #[test]
    fn token_counter_animation_matches_official_increment_boundaries() {
        assert_eq!(next_displayed_response_length(100, 105, false), 103);
        assert_eq!(next_displayed_response_length(100, 250, false), 123);
        assert_eq!(next_displayed_response_length(100, 500, false), 150);
        assert_eq!(next_displayed_response_length(100, 500, true), 500);
        assert_eq!(next_displayed_response_length(500, 100, false), 100);
    }

    #[test]
    fn stalled_intensity_uses_theme_error_target_without_hardcoded_color_constant() {
        let state = StalledState {
            mount_time_ms: 1,
            last_token_time_ms: 1,
            last_active_tool_time_ms: 0,
            last_response_length: 10,
        };

        assert_eq!(compute_stalled_intensity(state, 3_000, 10, false), 0.0);
        assert_eq!(compute_stalled_intensity(state, 6_001, 10, false), 1.0);
        assert_eq!(compute_stalled_intensity(state, 6_001, 10, true), 0.0);
    }

    #[test]
    fn leader_idle_teammate_turn_resets_stalled_fade_like_official_spinner() {
        let state = StalledState {
            mount_time_ms: 1,
            last_token_time_ms: 1,
            last_active_tool_time_ms: 0,
            last_response_length: 10,
        };
        let has_stall_reset_activity = spinner_stall_reset_activity(false, true);

        assert!(has_stall_reset_activity);
        assert_eq!(
            compute_stalled_intensity(state, 6_001, 10, has_stall_reset_activity),
            0.0
        );
    }

    /// A store in the brief-only view with reduced motion (dots `…  `, no
    /// shimmer), then `tweak`ed.
    fn brief_store(
        tweak: impl FnOnce(&mut crate::state::app_state_store::AppState),
    ) -> crate::state::store::AppStore {
        let mut settings = crate::utils::settings::SettingsJson::default();
        settings.prefers_reduced_motion = Some(true);
        let mut state = crate::state::app_state_store::AppState::default();
        state.settings = std::sync::Arc::new(settings);
        state.is_brief_only = true;
        tweak(&mut state);
        crate::state::store::AppStore::new(state, None)
    }

    /// `count` background tasks, running.
    fn background_tasks(
        count: usize,
    ) -> std::sync::Arc<
        std::collections::BTreeMap<String, std::sync::Arc<crate::tasks::types::TaskState>>,
    > {
        std::sync::Arc::new(
            (0..count)
                .map(|index| {
                    let id = format!("t{index}");
                    let task = crate::tasks::types::TaskState::Other(
                        crate::tasks::types::TaskStateOther {
                            id: id.clone(),
                            task_type: "remote_agent".to_string(),
                            status: "running".to_string(),
                            description: String::new(),
                            is_backgrounded: Some(true),
                            notified: false,
                        },
                    );
                    (id, std::sync::Arc::new(task))
                })
                .collect(),
        )
    }

    #[derive(Default, Props)]
    struct BriefHarnessProps {
        store: Option<crate::state::store::AppStore>,
        idle: bool,
    }

    /// SpinnerWithVerb with `Pondering` as its message, or BriefIdleStatus
    /// when `idle`, over `store`.
    #[component]
    fn BriefHarness(props: &BriefHarnessProps) -> impl Into<AnyElement<'static>> {
        let idle = props.idle;
        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                crate::state::app_state::AppStateProvider(
                    prebuilt_store: props.store.clone(),
                    children: crate::state::app_state::ProviderChildren::new(move || {
                        if idle {
                            element!(BriefIdleStatus).into_any()
                        } else {
                            element! {
                                SpinnerWithVerb(message: "Pondering".to_string())
                            }
                            .into_any()
                        }
                    }),
                )
            }
        }
    }

    /// The harness's rows once mounted in a 60-column terminal, above the
    /// `keys=0` echo `play_keys` draws under it.
    fn brief_rows(store: crate::state::store::AppStore, idle: bool) -> Vec<String> {
        let played = crate::utils::test_render::play_keys(
            element!(BriefHarness(store: Some(store), idle: idle)).into_any(),
            (60, 10),
            Vec::new(),
        );
        let frame = played
            .settled
            .last()
            .expect("the mounted frame")
            .to_string();
        frame
            .lines()
            .take_while(|line| !line.starts_with("keys="))
            .map(str::to_string)
            .collect()
    }

    /// [`brief_rows`], joined.
    fn brief_frame(store: crate::state::store::AppStore, idle: bool) -> String {
        brief_rows(store, idle).join("\n")
    }

    /// The spinner row: the brief spinner's `Pondering…`, or the inner
    /// spinner's `● Pondering…`.
    fn spinner_row(store: crate::state::store::AppStore) -> String {
        let frame = brief_frame(store, false);
        frame
            .lines()
            .find(|line| line.contains("Pondering"))
            .unwrap_or_else(|| panic!("no spinner row; frame=\n{frame}"))
            .trim_end()
            .to_string()
    }

    const BRIEF_ROW: &str = "  Pondering…";

    /// CC `Spinner.tsx:97-108` with KAIROS_BRIEF on, as in the production
    /// build: an opted-in, entitled brief-only view gets the brief spinner,
    /// a blank row over its status; otherwise the inner spinner.
    #[test]
    fn the_brief_only_view_gets_the_brief_spinner() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(true);
        let frame = brief_frame(brief_store(|_| {}), false);
        let lines = frame.lines().collect::<Vec<_>>();
        assert!(lines[0].trim().is_empty(), "frame=\n{frame}");
        assert_eq!(lines[1].trim_end(), BRIEF_ROW, "frame=\n{frame}");
    }

    /// Each condition of the gate, set before mounting: without it the
    /// inner spinner shows.
    #[test]
    fn the_brief_spinner_needs_the_opt_in() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(false);
        assert!(spinner_row(brief_store(|_| {})).contains("● Pondering…"));
    }

    #[test]
    fn the_brief_spinner_needs_an_entitlement() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::unset("CLAUDE_CODE_BRIEF");
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(true);
        assert!(spinner_row(brief_store(|_| {})).contains("● Pondering…"));
    }

    /// GrowthBook `tengu_kairos_brief` entitles as the env does.
    #[test]
    fn the_brief_spinner_takes_the_growthbook_entitlement() {
        use crate::utils::feature_flags::FeatureFlag;
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::unset("CLAUDE_CODE_BRIEF");
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(true);
        let _entitled = crate::utils::test_env::FeatureOverrideGuard::set(
            FeatureFlag::KairosBriefEntitlement,
            true,
        );
        assert_eq!(spinner_row(brief_store(|_| {})), BRIEF_ROW);
    }

    /// Kairos needs neither the opt-in nor the entitlement.
    #[test]
    fn kairos_gets_the_brief_spinner() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::unset("CLAUDE_CODE_BRIEF");
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(false);
        let _kairos = crate::utils::test_env::KairosActiveGuard::set(true);
        assert_eq!(spinner_row(brief_store(|_| {})), BRIEF_ROW);
    }

    #[test]
    fn the_brief_spinner_needs_the_brief_only_view() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(true);
        let row = spinner_row(brief_store(|state| state.is_brief_only = false));
        assert!(row.contains("● Pondering…"), "{row:?}");
    }

    /// A viewed agent gets the real spinner; an empty task id is none, by JS
    /// truthiness.
    #[test]
    fn a_viewed_agent_gets_the_inner_spinner() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(true);
        let viewing = |id: &str| {
            let id = id.to_string();
            spinner_row(brief_store(move |state| {
                state.viewing_agent_task_id = Some(id)
            }))
        };
        assert!(viewing("a").contains("● Pondering…"), "{:?}", viewing("a"));
        assert_eq!(viewing(""), BRIEF_ROW);
    }

    #[test]
    fn no_brief_spinner_without_the_brief_build_features() {
        use crate::utils::feature_flags::FeatureFlag;
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(true);
        let _kairos = crate::utils::test_env::FeatureOverrideGuard::set(FeatureFlag::Kairos, false);
        let _brief =
            crate::utils::test_env::FeatureOverrideGuard::set(FeatureFlag::KairosBrief, false);
        assert!(spinner_row(brief_store(|_| {})).contains("● Pondering…"));
    }

    /// KAIROS alone is the other arm of the build gate.
    #[test]
    fn kairos_alone_gets_the_brief_spinner() {
        use crate::utils::feature_flags::FeatureFlag;
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(true);
        let _kairos = crate::utils::test_env::FeatureOverrideGuard::set(FeatureFlag::Kairos, true);
        let _brief =
            crate::utils::test_env::FeatureOverrideGuard::set(FeatureFlag::KairosBrief, false);
        assert_eq!(spinner_row(brief_store(|_| {})), BRIEF_ROW);
    }

    /// CC `:477-484`, `:508`: the background tasks, local and remote, are
    /// counted.
    #[test]
    fn the_brief_spinner_counts_local_and_remote_background_tasks() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(true);
        let row = spinner_row(brief_store(|state| {
            state.tasks = background_tasks(2);
            state.remote_background_task_count = 1;
        }));
        assert!(row.ends_with(" 3 in background"), "{row:?}");
    }

    /// CC `:507-532`: the count sits at the right edge, padded out after
    /// the verb and its three dot columns. (A pad one column too wide is
    /// absorbed: the row's spaces shrink to fit.)
    #[test]
    fn the_brief_spinner_right_aligns_its_count() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(true);
        let row = spinner_row(brief_store(|state| state.remote_background_task_count = 1));
        assert!(row.starts_with(BRIEF_ROW), "{row:?}");
        assert_eq!(row.width(), 60, "{row:?}");
    }

    /// The brief spinner's status row, under its blank row, for `status`.
    fn brief_status_row(status: crate::state::app_state_store::RemoteConnectionStatus) -> String {
        let rows = brief_rows(
            brief_store(|state| state.remote_connection_status = status),
            false,
        );
        rows.get(1)
            .map(|row| row.trim_end().to_string())
            .unwrap_or_default()
    }

    /// CC `:486-491`, `:517-518`: connection trouble replaces the verb.
    #[test]
    fn the_brief_spinner_shows_connection_trouble_instead_of_the_verb() {
        use crate::state::app_state_store::RemoteConnectionStatus;
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(true);
        assert_eq!(
            brief_status_row(RemoteConnectionStatus::Reconnecting),
            "  Reconnecting…"
        );
        assert_eq!(
            brief_status_row(RemoteConnectionStatus::Disconnected),
            "  Disconnected…"
        );
    }

    /// A live connection is no trouble: the verb shows.
    #[test]
    fn a_live_connection_keeps_the_verb() {
        use crate::state::app_state_store::RemoteConnectionStatus;
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        let _opt_in = crate::utils::test_env::UserMsgOptInGuard::set(true);
        assert_eq!(
            brief_status_row(RemoteConnectionStatus::Connected),
            BRIEF_ROW
        );
    }

    /// CC `AppStateStore.ts:485-486`.
    #[test]
    fn the_remote_session_state_starts_connecting_with_no_tasks() {
        let state = crate::state::app_state_store::AppState::default();
        assert_eq!(
            state.remote_connection_status,
            crate::state::app_state_store::RemoteConnectionStatus::Connecting
        );
        assert_eq!(state.remote_background_task_count, 0);
    }

    /// CC `:537-557`: idle with nothing to say, two blank rows.
    #[test]
    fn the_brief_idle_status_holds_two_rows() {
        let rows = brief_rows(brief_store(|_| {}), true);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows.iter().all(|row| row.trim().is_empty()), "{rows:?}");
    }

    /// CC `:550-566`: idle, the status shows connection trouble, under a
    /// blank row.
    #[test]
    fn the_brief_idle_status_shows_connection_trouble() {
        use crate::state::app_state_store::RemoteConnectionStatus;
        let rows = |status| {
            brief_rows(
                brief_store(|state| state.remote_connection_status = status),
                true,
            )
        };
        let reconnecting = rows(RemoteConnectionStatus::Reconnecting);
        assert!(reconnecting[0].trim().is_empty(), "{reconnecting:?}");
        assert_eq!(reconnecting[1].trim_end(), "  Reconnecting…");
        assert_eq!(
            rows(RemoteConnectionStatus::Disconnected)[1].trim_end(),
            "  Disconnected"
        );
    }

    /// CC `:543-547`, `:555-572`: idle, the background tasks, local and
    /// remote, are counted at the right edge.
    #[test]
    fn the_brief_idle_status_counts_background_tasks_at_the_right_edge() {
        let rows = brief_rows(
            brief_store(|state| {
                state.tasks = background_tasks(1);
                state.remote_background_task_count = 1;
            }),
            true,
        );
        let row = rows[1].trim_end();
        assert!(row.ends_with(" 2 in background"), "{row:?}");
        assert_eq!(row.width(), 60, "{row:?}");
    }
}
