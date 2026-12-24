//! Maps to: CC `components/Settings/Usage.tsx`.
//!
//! The `/extra-usage` hint and `OverageCreditUpsell` sit behind closed
//! branches: that command is not ported.

use crate::components::design_system::keyboard_shortcut_hint::keyboard_shortcut_hint_segments;
use crate::components::design_system::progress_bar::ProgressBar;
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::use_keybinding;
use crate::services::api::usage::{
    ExtraUsage, RateLimit, Utilization, UtilizationError, fetch_utilization,
};
use crate::utils::process_env::JsTruthy;
use crate::utils::theme::Theme;
use chrono::{Datelike, TimeZone};
use iocraft::prelude::*;

#[derive(Default, Props)]
struct LimitBarProps {
    title: String,
    limit: RateLimit,
    max_width: usize,
    show_time_in_reset: bool,
    extra_subtext: Option<String>,
}

/// Maps to: CC `LimitBar` (`Usage.tsx:34-102`).
#[component]
fn LimitBar(props: &LimitBarProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    let Some(utilization) = props.limit.utilization else {
        return element! { Fragment }.into_any();
    };
    // Calculate usage percentage
    let used = format!("{}% used", utilization.floor());
    let mut subtext = props.limit.resets_at.as_deref().truthy().map(|resets_at| {
        format!(
            "Resets {}",
            crate::utils::format::format_reset_text(resets_at, true, props.show_time_in_reset)
        )
    });
    if let Some(extra) = &props.extra_subtext {
        subtext = Some(match subtext {
            Some(subtext) => format!("{extra} · {subtext}"),
            None => extra.clone(),
        });
    }
    let ratio = (utilization / 100.0) as f32;
    let max_bar_width = 50;
    let used_label_space = 12;

    if props.max_width >= max_bar_width + used_label_space {
        element! {
            View(flex_direction: FlexDirection::Column) {
                Text(content: props.title.clone(), weight: Weight::Bold)
                View(flex_direction: FlexDirection::Row, column_gap: 1u32) {
                    ProgressBar(
                        ratio: ratio,
                        width: max_bar_width as u32,
                        fill_color: Some(theme.rate_limit_fill),
                        empty_color: Some(theme.rate_limit_empty),
                    )
                    Text(content: used)
                }
                #(subtext.map(|subtext| element! { Text(content: subtext, color: theme.inactive) }))
            }
        }
        .into_any()
    } else {
        let mut title = StyledSegment::new(props.title.clone());
        title.styles.bold = Some(true);
        let mut heading = vec![title];
        if let Some(subtext) = subtext {
            let mut dimmed = StyledSegment::new(format!("· {subtext}"));
            dimmed.styles.color = Some(theme.inactive);
            heading.push(StyledSegment::new(" "));
            heading.push(dimmed);
        }
        element! {
            View(flex_direction: FlexDirection::Column) {
                Text(segments: Some(heading))
                ProgressBar(
                    ratio: ratio,
                    width: props.max_width as u32,
                    fill_color: Some(theme.rate_limit_fill),
                    empty_color: Some(theme.rate_limit_empty),
                )
                Text(content: used)
            }
        }
        .into_any()
    }
}

#[derive(Default, Props)]
struct ExtraUsageSectionProps {
    extra_usage: ExtraUsage,
    max_width: usize,
}

const EXTRA_USAGE_SECTION_TITLE: &str = "Extra usage";

/// Maps to: CC `ExtraUsageSection` (`Usage.tsx:264-321`).
#[component]
fn ExtraUsageSection(
    props: &ExtraUsageSectionProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let inactive = hooks.use_context::<Theme>().inactive;
    // CC reads the plan on each render from memoized tokens; the read here is not.
    let subscription = hooks.use_const(crate::utils::auth::get_subscription_type);
    let nothing = || element! { Fragment }.into_any();
    // Only show to Pro and Max, consistent with claude.ai non-admin usage settings
    if !matches!(subscription.as_deref(), Some("pro" | "max")) {
        return nothing();
    }
    let extra = &props.extra_usage;
    let titled = |line: &str| {
        element! {
            View(flex_direction: FlexDirection::Column) {
                Text(content: EXTRA_USAGE_SECTION_TITLE, weight: Weight::Bold)
                Text(content: line.to_string(), color: inactive)
            }
        }
        .into_any()
    };

    if !extra.is_enabled.unwrap_or(false) {
        // @cometix offset: `extraUsageCommand.isEnabled()` (`:276`) is off, the
        // command is not ported.
        const EXTRA_USAGE_COMMAND_ENABLED: bool = false;
        if EXTRA_USAGE_COMMAND_ENABLED {
            return titled("Extra usage not enabled · /extra-usage to enable");
        }
        return nothing();
    }
    let Some(monthly_limit) = extra.monthly_limit else {
        return titled("Unlimited");
    };
    let (Some(used_credits), Some(utilization)) = (extra.used_credits, extra.utilization) else {
        return nothing();
    };

    let spent = format!(
        "{} / {} spent",
        crate::cost_tracker::format_cost(used_credits / 100.0, 2),
        crate::cost_tracker::format_cost(monthly_limit / 100.0, 2),
    );
    let now = chrono::Local::now();
    let (year, month) = if now.month() == 12 {
        (now.year() + 1, 1)
    } else {
        (now.year(), now.month() + 1)
    };
    element! {
        LimitBar(
            title: EXTRA_USAGE_SECTION_TITLE.to_string(),
            limit: RateLimit {
                utilization: Some(utilization),
                // Not applicable for enterprises, but for now we don't render this for them
                resets_at: chrono::Local
                    .with_ymd_and_hms(year, month, 1, 0, 0, 0)
                    .earliest()
                    .map(|reset| reset.to_rfc3339()),
            },
            show_time_in_reset: false,
            extra_subtext: Some(spent),
            max_width: props.max_width,
        )
    }
    .into_any()
}

/// CC `jsonStringify(axiosError.response.data)` over the body as received.
fn response_data_text(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .map(|data| data.to_string())
        .unwrap_or_else(|_| serde_json::Value::from(body).to_string())
}

/// Maps to: CC `Usage` (`Usage.tsx:104-255`).
#[component]
pub fn Usage(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    let utilization = hooks.use_state(|| Option::<Utilization>::None);
    let error = hooks.use_state(|| Option::<String>::None);
    let is_loading = hooks.use_state(|| true);
    let columns = hooks.use_terminal_size().0 as usize;
    // 2 for screen padding
    let max_width = columns.saturating_sub(2).min(80);
    let subscription = hooks.use_const(crate::utils::auth::get_subscription_type);

    let load_utilization = hooks.use_async_handler(move |(): ()| {
        let mut utilization = utilization;
        let mut error = error;
        let mut is_loading = is_loading;
        let async_context = crate::utils::process_runtime::AsyncContextSnapshot::capture();
        async_context.clone().scope(async move {
            is_loading.set(true);
            error.set(None);
            let result = match crate::utils::process_runtime::runtime_handle_for_detached_work() {
                Some(runtime) => runtime
                    .spawn(async_context.scope(fetch_utilization()))
                    .await
                    .unwrap_or_else(|failed| {
                        Err(UtilizationError {
                            message: failed.to_string(),
                            response_body: None,
                        })
                    }),
                None => fetch_utilization().await,
            };
            match result {
                Ok(data) => utilization.set(data),
                Err(failure) => {
                    crate::utils::log::log_error(crate::utils::log::LogError::new(failure.message));
                    error.set(Some(match failure.response_body {
                        Some(body) => {
                            format!("Failed to load usage data: {}", response_data_text(&body))
                        }
                        None => "Failed to load usage data".to_string(),
                    }));
                }
            }
            is_loading.set(false);
        })
    });

    let mut started = hooks.use_state(|| false);
    if !started.get() {
        started.set(true);
        load_utilization(());
    }

    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|value| value.clone());
    use_keybinding(
        &mut hooks,
        runtime,
        "settings:retry",
        ContextName::Settings,
        move || error.read().is_some() && !is_loading.get(),
        {
            let load_utilization = load_utilization.clone();
            move || {
                load_utilization(());
                true
            }
        },
    );

    let retry_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "settings:retry",
        ContextName::Settings,
        "r",
    );
    let cancel_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "confirm:no",
        ContextName::Settings,
        "Esc",
    );
    let cancel = keyboard_shortcut_hint_segments(&cancel_shortcut, "cancel", false, false);

    let failure = error.read().clone();
    if let Some(failure) = failure {
        let mut footer = keyboard_shortcut_hint_segments(&retry_shortcut, "retry", false, false);
        footer.push(StyledSegment::new(" · "));
        footer.extend(cancel);
        return element! {
            View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
                Text(content: format!("Error: {failure}"), color: theme.error, wrap: TextWrap::Wrap)
                Text(segments: Some(footer), color: theme.inactive)
            }
        }
        .into_any();
    }

    let Some(data) = utilization.read().clone() else {
        return element! {
            View(flex_direction: FlexDirection::Column, row_gap: 1u32) {
                Text(content: "Loading usage data…", color: theme.inactive)
                Text(segments: Some(cancel), color: theme.inactive)
            }
        }
        .into_any();
    };

    // Only Max and Team plans have a Sonnet limit that differs from the weekly
    // limit; shown for an unknown plan too.
    let show_sonnet_bar = matches!(subscription.as_deref(), Some("max" | "team") | None);
    let mut limits = vec![
        ("Current session", data.five_hour),
        ("Current week (all models)", data.seven_day),
    ];
    if show_sonnet_bar {
        limits.push(("Current week (Sonnet only)", data.seven_day_sonnet));
    }
    let any_limit = limits.iter().any(|(_, limit)| limit.is_some());
    // @cometix offset: says the figures are samples (`fetch_utilization`).
    let sample = data.is_sample;
    // @cometix offset: `OverageCreditUpsell` (`:241-243`) leads to
    // `/extra-usage`, which is not ported.
    const OVERAGE_CREDIT_UPSELL: bool = false;
    let overage_upsell = OVERAGE_CREDIT_UPSELL
        && crate::components::logo_v2::overage_credit_upsell::is_eligible_for_overage_credit_grant(
            None,
        );

    element! {
        View(flex_direction: FlexDirection::Column, row_gap: 1u32, width: 100pct) {
            #(sample.then(|| element! {
                Text(content: "Sample figures: this account has no usage to read.", color: theme.inactive)
            }))
            #((!any_limit).then(|| element! {
                Text(content: "/usage is only available for subscription plans.", color: theme.inactive)
            }))
            #(limits.into_iter().filter_map(|(title, limit)| {
                limit.map(|limit| element! {
                    LimitBar(
                        key: title,
                        title: title.to_string(),
                        limit: limit,
                        max_width: max_width,
                        show_time_in_reset: true,
                    )
                })
            }))
            #(data.extra_usage.map(|extra_usage| element! {
                ExtraUsageSection(extra_usage: extra_usage, max_width: max_width)
            }))
            #(overage_upsell.then(|| element! { Fragment }))
            Text(segments: Some(cancel), color: theme.inactive)
        }
    }
    .into_any()
}
