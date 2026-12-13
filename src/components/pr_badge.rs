//! Maps to: CC `components/PrBadge.tsx`.

use iocraft::prelude::*;

/// Maps to: CC `utils/ghPrStatus.ts#PrReviewState` values consumed by PrBadge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrReviewState {
    Approved,
    ChangesRequested,
    Pending,
    Merged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrStatusColor {
    Success,
    Error,
    Warning,
    Merged,
}

#[derive(Default, Props)]
pub struct PrBadgeProps {
    pub number: u64,
    pub url: String,
    pub review_state: Option<PrReviewState>,
    pub bold: bool,
}

/// Maps to: CC `PrBadge.tsx#getPrStatusColor`.
pub fn get_pr_status_color(state: Option<PrReviewState>) -> Option<PrStatusColor> {
    match state {
        Some(PrReviewState::Approved) => Some(PrStatusColor::Success),
        Some(PrReviewState::ChangesRequested) => Some(PrStatusColor::Error),
        Some(PrReviewState::Pending) => Some(PrStatusColor::Warning),
        Some(PrReviewState::Merged) => Some(PrStatusColor::Merged),
        None => None,
    }
}

fn status_color(theme: &crate::utils::theme::Theme, color: PrStatusColor) -> Color {
    match color {
        PrStatusColor::Success => theme.success,
        PrStatusColor::Error => theme.error,
        PrStatusColor::Warning => theme.warning,
        PrStatusColor::Merged => theme.merged,
    }
}

/// Maps to: CC `components/PrBadge.tsx#PrBadge:12-39` as the segments of its
/// `<Text>`, so a parent text flow can hold the badge (PORTING
/// `Explicit structured Ink text-flow carrier`; `CollapsedReadSearchContent`
/// puts one in its summary line). `dimColor` resolves to the theme's inactive
/// color. `<Link url fallback={label}>` is `link_segment`: with hyperlinks the
/// number is a linked, underlined segment; without, the fallback label, which
/// CC styles the same minus the underline. `link_enabled` is the Link owner's
/// override (`None` = terminal detection), as for `FilePathLink`.
pub fn pr_badge_segments(
    number: u64,
    url: &str,
    review_state: Option<PrReviewState>,
    bold: bool,
    theme: &crate::utils::theme::Theme,
    link_enabled: Option<bool>,
) -> Vec<StyledSegment> {
    let status_color = get_pr_status_color(review_state).map(|status| status_color(theme, status));
    let mut pr = StyledSegment::new("PR");
    if !bold {
        pr.styles.color = Some(theme.inactive);
    }
    let mut label = link_segment(
        url.to_string(),
        Some(format!("#{number}")),
        None,
        link_enabled,
    );
    label.styles.color = if status_color.is_none() && !bold {
        Some(theme.inactive)
    } else {
        status_color
    };
    label.styles.bold = bold.then_some(true);
    label.styles.underline = label.hyperlink.is_some().then_some(true);
    vec![pr, StyledSegment::new(" "), label]
}

/// Maps to: CC `components/PrBadge.tsx#PrBadge`.
#[component]
pub fn PrBadge(props: &PrBadgeProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let segments = pr_badge_segments(
        props.number,
        &props.url,
        props.review_state,
        props.bold,
        &theme,
        None,
    );
    element! {
        Text(segments: Some(segments), wrap: TextWrap::NoWrap)
    }
}
