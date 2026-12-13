//! Maps to: CC `components/TokenWarning.tsx`.
//!
//! The official component computes token warning state from `tokenUsage` and
//! `model`, checks compact-warning suppression, optional reactive/context
//! collapse feature gates, and renders one footer row. Cometix keeps feature
//! flags and context-collapse subscriptions as explicit already-known props: no
//! GrowthBook lookup, no dynamic `require(...)`, and no context-collapse store
//! subscription are started from this render boundary.

use crate::services::compact::auto_compact::{
    calculate_token_warning_state, get_effective_context_window_size, is_auto_compact_enabled,
};
use iocraft::prelude::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CollapseLabelSnapshot {
    pub collapsed_spans: u64,
    pub staged_spans: u64,
    pub total_errors: u64,
    pub total_empty_spawns: u64,
    pub empty_spawn_warning_emitted: bool,
}

#[derive(Default, Props)]
pub struct TokenWarningProps {
    pub token_usage: i64,
    pub model: String,
    pub suppress_warning: bool,
    pub auto_compact_enabled: Option<bool>,
    pub reactive_only_mode: bool,
    pub collapse_mode: bool,
    pub collapse_label: Option<CollapseLabelSnapshot>,
    pub upgrade_message: Option<String>,
}

/// Maps to: CC `TokenWarning.tsx#CollapseLabel` render text.
pub fn collapse_label_text(
    snapshot: &CollapseLabelSnapshot,
    upgrade_message: Option<&str>,
) -> Option<(String, bool)> {
    let total = snapshot.collapsed_spans + snapshot.staged_spans;
    if snapshot.total_errors > 0 || snapshot.empty_spawn_warning_emitted {
        let problem = if snapshot.total_errors > 0 {
            format!("collapse errors: {}", snapshot.total_errors)
        } else {
            format!("collapse idle ({} empty runs)", snapshot.total_empty_spawns)
        };
        let text = if total > 0 {
            format!(
                "{} / {total} summarized · {problem}",
                snapshot.collapsed_spans
            )
        } else {
            problem
        };
        return Some((text, true));
    }

    if total == 0 {
        return None;
    }

    let label = format!("{} / {total} summarized", snapshot.collapsed_spans);
    Some((with_upgrade_message(label, upgrade_message), false))
}

/// Maps to: CC `TokenWarning.tsx` final label calculation.
pub fn token_warning_text(
    token_usage: i64,
    model: &str,
    suppress_warning: bool,
    auto_compact_enabled_override: Option<bool>,
    reactive_only_mode: bool,
    collapse_mode: bool,
    collapse_label: Option<&CollapseLabelSnapshot>,
    upgrade_message: Option<&str>,
) -> Option<(String, TokenWarningTone)> {
    let state = calculate_token_warning_state(token_usage, model);
    if !state.is_above_warning_threshold || suppress_warning {
        return None;
    }

    if collapse_mode {
        let (text, warning) = collapse_label_text(collapse_label?, upgrade_message)?;
        return Some((
            text,
            if warning {
                TokenWarningTone::Warning
            } else {
                TokenWarningTone::Dim
            },
        ));
    }

    let auto_compact_enabled =
        auto_compact_enabled_override.unwrap_or_else(is_auto_compact_enabled);
    if auto_compact_enabled {
        let mut display_percent_left = state.percent_left;
        if reactive_only_mode || collapse_mode {
            let effective_window = get_effective_context_window_size(model);
            display_percent_left =
                (((effective_window - token_usage) as f64 / effective_window as f64) * 100.0)
                    .round()
                    .max(0.0) as i64;
        }
        let label = if reactive_only_mode {
            format!(
                "{}% context used",
                100_i64.saturating_sub(display_percent_left)
            )
        } else {
            format!("{display_percent_left}% until auto-compact")
        };
        return Some((
            with_upgrade_message(label, upgrade_message),
            TokenWarningTone::Dim,
        ));
    }

    let label = if let Some(upgrade_message) = upgrade_message.filter(|value| !value.is_empty()) {
        format!(
            "Context low ({}% remaining) · {upgrade_message}",
            state.percent_left
        )
    } else {
        format!(
            "Context low ({}% remaining) · Run /compact to compact & continue",
            state.percent_left
        )
    };
    Some((
        label,
        if state.is_above_error_threshold {
            TokenWarningTone::Error
        } else {
            TokenWarningTone::Warning
        },
    ))
}

/// Maps to: CC footer height contribution of `<TokenWarning />` (`!isBriefOnly`).
pub fn token_warning_hint_row_count(token_usage: u64, model: &str, is_brief_only: bool) -> usize {
    if is_brief_only {
        return 0;
    }
    usize::from(
        token_warning_text(
            token_usage as i64,
            model,
            false,
            Some(is_auto_compact_enabled()),
            false,
            false,
            None,
            None,
        )
        .is_some(),
    )
}

fn with_upgrade_message(label: String, upgrade_message: Option<&str>) -> String {
    match upgrade_message {
        Some(message) if !message.is_empty() => format!("{label} · {message}"),
        _ => label,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenWarningTone {
    Dim,
    Warning,
    Error,
}

/// Maps to: CC `components/TokenWarning.tsx#TokenWarning`.
#[component]
pub fn TokenWarning(props: &TokenWarningProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    // CC `TokenWarning.tsx:82-86` reads `getUpgradeMessage('warning')` once
    // the warning is shown, past the threshold/suppression return.
    let upgrade_message = props.upgrade_message.clone().or_else(|| {
        let state = calculate_token_warning_state(props.token_usage, &props.model);
        (state.is_above_warning_threshold && !props.suppress_warning)
            .then(|| {
                crate::utils::model::context_window_upgrade_check::get_upgrade_message("warning")
            })
            .flatten()
    });
    let body = token_warning_text(
        props.token_usage,
        &props.model,
        props.suppress_warning,
        props.auto_compact_enabled,
        props.reactive_only_mode,
        props.collapse_mode,
        props.collapse_label.as_ref(),
        upgrade_message.as_deref(),
    )
    .map(|(text, tone)| {
        let (color, dim) = match tone {
            TokenWarningTone::Dim => (None, true),
            TokenWarningTone::Warning => (Some(theme.warning), false),
            TokenWarningTone::Error => (Some(theme.error), false),
        };
        element! {
            View(flex_direction: FlexDirection::Row) {
                Text(content: text, color: color, dim: dim, wrap: TextWrap::Truncate)
            }
        }
        .into_any()
    })
    .unwrap_or_else(|| element! { View(width: 0u32, height: 0u32) }.into_any());
    let children = vec![body];

    element! { Fragment { #(children) } }
}
