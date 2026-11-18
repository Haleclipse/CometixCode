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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::theme;

    #[test]
    fn pr_badge_status_colors_match_official_mapping() {
        assert_eq!(
            get_pr_status_color(Some(PrReviewState::Approved)),
            Some(PrStatusColor::Success)
        );
        assert_eq!(
            get_pr_status_color(Some(PrReviewState::ChangesRequested)),
            Some(PrStatusColor::Error)
        );
        assert_eq!(
            get_pr_status_color(Some(PrReviewState::Pending)),
            Some(PrStatusColor::Warning)
        );
        assert_eq!(
            get_pr_status_color(Some(PrReviewState::Merged)),
            Some(PrStatusColor::Merged)
        );
        assert_eq!(get_pr_status_color(None), None);
    }

    #[test]
    fn pr_badge_renders_label() {
        let canvas = element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                PrBadge(number: 42u64, url: "https://github.com/org/repo/pull/42".to_string())
            }
        }
        .render(Some(80));
        let text = canvas.to_string();

        assert!(text.contains("PR #42"), "canvas=\n{text}");
    }

    /// CC `PrBadge.tsx:25-38`: `PR` and the number take `dimColor` (the
    /// inactive color) unless bold; the number links to the PR, underlined,
    /// and without hyperlinks falls back to the same label, not underlined.
    #[test]
    fn pr_badge_segments_match_official_styles_and_link_fallback() {
        let theme = *theme::current();
        let url = "https://github.com/org/repo/pull/42";
        let plain = pr_badge_segments(42, url, None, false, &theme, Some(true));
        assert_eq!(
            plain
                .iter()
                .map(|segment| segment.text.as_str())
                .collect::<String>(),
            "PR #42"
        );
        assert_eq!(plain[0].styles.color, Some(theme.inactive));
        assert_eq!(plain[2].styles.color, Some(theme.inactive));
        assert_eq!(plain[2].hyperlink.as_deref(), Some(url));
        assert_eq!(plain[2].styles.underline, Some(true));

        let bold = pr_badge_segments(
            42,
            url,
            Some(PrReviewState::Approved),
            true,
            &theme,
            Some(false),
        );
        assert_eq!(bold[0].styles.color, None);
        assert_eq!(bold[2].styles.color, Some(theme.success));
        assert_eq!(bold[2].styles.bold, Some(true));
        assert_eq!(bold[2].hyperlink, None);
        assert_eq!(bold[2].styles.underline, None);
    }
}
