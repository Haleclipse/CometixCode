//! Extracted Rust component for the nested `TurnDurationMessage` helper in
//! CC `components/messages/SystemTextMessage.tsx`.

use crate::constants::figures::TEARDROP_ASTERISK;
use crate::constants::turn_completion_verbs::TURN_COMPLETION_VERBS;
use crate::tasks::pill_label::PillTask;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// Mount-time projection of `AppState.tasks` into pill inputs.
///
/// Maps to: CC `SystemTextMessage.tsx:352-357` — `Object.values(tasks)` filtered
/// by `isBackgroundTask` and fed to `getPillLabel`; the projection enum stands
/// in for CC's `BackgroundTaskState` union (`tasks/pill_label.rs`).
fn pill_tasks_from_app_state(state: &crate::state::app_state_store::AppState) -> Vec<PillTask> {
    state
        .tasks
        .values()
        .filter(|task| crate::tasks::types::is_background_task(task))
        .filter_map(|task| crate::tasks::pill_label::pill_task(task))
        .collect()
}

#[derive(Default, Props)]
pub struct TurnDurationMessageProps {
    pub duration: String,
    pub duration_ms: Option<u64>,
    pub budget_tokens: Option<u64>,
    pub budget_limit: Option<u64>,
    pub budget_nudges: u64,
    pub add_margin: bool,
}

#[component]
pub fn TurnDurationMessage(
    props: &TurnDurationMessageProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // Maps to: CC SystemTextMessage.tsx:350 — picked once, when the row mounts.
    let verb = hooks.use_state(|| {
        crate::utils::lodash::sample(TURN_COMPLETION_VERBS)
            .copied()
            .unwrap_or("Worked")
    });
    // Maps to: CC SystemTextMessage.tsx:351-358 — a MOUNT-TIME snapshot
    // (useState initializer) of the running background tasks; the label is
    // frozen for the life of the transcript row.
    let app_store = hooks
        .try_use_context::<crate::state::store::AppStore>()
        .map(|store| store.clone());
    let background_task_summary = hooks.use_state(move || {
        let running = app_store
            .map(|store| pill_tasks_from_app_state(&store.get()))
            .unwrap_or_default();
        (!running.is_empty()).then(|| crate::tasks::pill_label::get_pill_label(&running))
    });
    // Maps to: CC SystemTextMessage.tsx:360 — the setting hides the duration
    // half; a budget still shows on its own (`:379-381`).
    let show_turn_duration = crate::utils::config::load_global_config()
        .show_turn_duration
        .unwrap_or(true);
    let duration = if props.duration.trim().is_empty() {
        props
            .duration_ms
            .map(format_duration_ms)
            .unwrap_or_default()
    } else {
        props.duration.clone()
    };
    let budget_suffix = budget_suffix(
        props.budget_tokens,
        props.budget_limit,
        props.budget_nudges,
        show_turn_duration,
    );

    if !show_turn_duration && props.budget_limit.is_none() {
        return element! { View }.into_any();
    }

    // Maps to: CC SystemTextMessage.tsx:396-397 —
    // `` ` · ${backgroundTaskSummary} still running` ``.
    let summary_suffix = background_task_summary
        .read()
        .as_ref()
        .map(|summary| format!(" · {summary} still running"))
        .unwrap_or_default();
    let text = if !show_turn_duration {
        format!("{budget_suffix}{summary_suffix}")
    } else {
        format!(
            "{} for {duration}{budget_suffix}{summary_suffix}",
            verb.get()
        )
    };

    element! {
        View(
            flex_direction: FlexDirection::Row,
            margin_top: if props.add_margin { 1u32 } else { 0u32 },
            width: 100pct,
        ) {
            View(min_width: 2u32, flex_shrink: 0.0f32) {
                Text(content: TEARDROP_ASTERISK.to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
            }
            Text(content: text, color: theme.inactive)
        }
    }
    .into_any()
}

fn budget_suffix(
    budget_tokens: Option<u64>,
    budget_limit: Option<u64>,
    budget_nudges: u64,
    show_turn_duration: bool,
) -> String {
    let Some(limit) = budget_limit else {
        return String::new();
    };
    let tokens = budget_tokens.unwrap_or(0);
    let usage = if tokens >= limit {
        // CC `SystemTextMessage.tsx:370`: `figures.tick` (`✔`, `√` without
        // Unicode).
        format!(
            "{} used ({} min {})",
            format_compact_number(tokens),
            format_compact_number(limit),
            crate::constants::figures::get().tick
        )
    } else if limit == 0 {
        format!("{} / 0 (0%)", format_compact_number(tokens))
    } else {
        let percent = ((tokens as f64 / limit as f64) * 100.0).round() as u64;
        format!(
            "{} / {} ({}%)",
            format_compact_number(tokens),
            format_compact_number(limit),
            percent
        )
    };
    let nudges = if budget_nudges > 0 {
        format!(
            " · {budget_nudges} {}",
            if budget_nudges == 1 {
                "nudge"
            } else {
                "nudges"
            }
        )
    } else {
        String::new()
    };
    format!(
        "{}{}{}",
        if show_turn_duration { " · " } else { "" },
        usage,
        nudges
    )
}

fn format_compact_number(value: u64) -> String {
    fn one_decimal(value: f64, suffix: &str) -> String {
        let rendered = format!("{value:.1}");
        format!(
            "{}{}",
            rendered.strip_suffix(".0").unwrap_or(&rendered),
            suffix
        )
    }

    if value >= 1_000_000 {
        one_decimal(value as f64 / 1_000_000.0, "M")
    } else if value >= 1_000 {
        one_decimal(value as f64 / 1_000.0, "K")
    } else {
        value.to_string()
    }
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
