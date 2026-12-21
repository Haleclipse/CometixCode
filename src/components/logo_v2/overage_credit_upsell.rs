//! Maps to: CC `components/LogoV2/OverageCreditUpsell.tsx`.
//!
//! Backend eligibility and cache refresh remain outside this component. The
//! Rust port consumes an already-formatted grant amount and preserves the
//! official display strings, show gate, and homescreen feed config shape.

use super::feed::{FeedConfig, FeedCustomContent, FeedCustomLineTone, FeedLine};
use crate::utils::truncate::truncate;
use iocraft::prelude::*;

pub const OVERAGE_CREDIT_MAX_IMPRESSIONS: u32 = 3;
const FEED_SUBTITLE: &str = "On us. Works on third-party apps · /extra-usage";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverageCreditGrantInfo {
    pub available: bool,
    pub granted: bool,
    /// Already-formatted amount, matching official `formatGrantAmount(info)`.
    pub amount: Option<String>,
}

#[derive(Default, Props)]
pub struct OverageCreditUpsellProps {
    pub amount: Option<String>,
    pub max_width: Option<usize>,
    pub two_line: bool,
}

pub fn is_eligible_for_overage_credit_grant(info: Option<&OverageCreditGrantInfo>) -> bool {
    let Some(info) = info else {
        return false;
    };
    info.available
        && !info.granted
        && info
            .amount
            .as_ref()
            .is_some_and(|amount| !amount.is_empty())
}

pub fn should_show_overage_credit_upsell(
    info: Option<&OverageCreditGrantInfo>,
    has_visited_extra_usage: bool,
    overage_credit_upsell_seen_count: u32,
) -> bool {
    is_eligible_for_overage_credit_grant(info)
        && !has_visited_extra_usage
        && overage_credit_upsell_seen_count < OVERAGE_CREDIT_MAX_IMPRESSIONS
}

pub fn get_usage_text(amount: &str) -> String {
    format!("{amount} in extra usage for third-party apps · /extra-usage")
}

pub fn get_feed_title(amount: &str) -> String {
    format!("{amount} in extra usage")
}

pub fn create_overage_credit_feed(amount: Option<&str>) -> FeedConfig {
    let title = amount
        .map(get_feed_title)
        .unwrap_or_else(|| "extra usage credit".to_string());
    FeedConfig {
        title: title.clone(),
        lines: Vec::new(),
        footer: None,
        empty_message: None,
        custom_content: Some(FeedCustomContent {
            lines: vec![FeedLine::text(FEED_SUBTITLE)],
            width: title.chars().count().max(FEED_SUBTITLE.chars().count()),
            line_tones: vec![FeedCustomLineTone::Dim],
            margin_y_first_line: false,
        }),
    }
}

#[component]
pub fn OverageCreditUpsell(
    props: &OverageCreditUpsellProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let amount = props.amount.clone().filter(|amount| !amount.is_empty());

    element! {
        Fragment {
            #(amount.map(|amount| {
                if props.two_line {
                    let title = get_feed_title(&amount);
                    let title = props.max_width.map(|width| truncate(&title, width, false)).unwrap_or(title);
                    let subtitle = props.max_width.map(|width| truncate(FEED_SUBTITLE, width, false)).unwrap_or_else(|| FEED_SUBTITLE.to_string());
                    element! {
                        View(flex_direction: FlexDirection::Column) {
                            Text(content: title, color: theme.claude)
                            Text(content: subtitle, color: theme.inactive)
                        }
                    }.into_any()
                } else {
                    let text = get_usage_text(&amount);
                    let display = props.max_width.map(|width| truncate(&text, width, false)).unwrap_or(text);
                    let highlight_len = get_feed_title(&amount).chars().count().min(display.chars().count());
                    let highlight = display.chars().take(highlight_len).collect::<String>();
                    let rest = display.chars().skip(highlight_len).collect::<String>();
                    // CC `:120-123`: one `<Text dimColor>` holding the claude
                    // `<Text>` and the rest, so a narrow column wraps it as one
                    // text flow.
                    let mut highlight_segment = StyledSegment::new(highlight);
                    highlight_segment.styles.color = Some(theme.claude);
                    let mut rest_segment = StyledSegment::new(rest);
                    rest_segment.styles.color = Some(theme.inactive);
                    element! {
                        Text(segments: Some(vec![highlight_segment, rest_segment]))
                    }.into_any()
                }
            }))
        }
    }
}
