//! Maps to: CC `components/LogoV2/CondensedLogo.tsx`.
//!
//! The guest passes upsell is CC's: its own `useShowGuestPassesUpsell()` and
//! sighting count. The display data and the overage credit upsell are still
//! handed in by `Logo`, where CC reads them here.

use super::animated_clawd::AnimatedClawd;
use super::clawd::Clawd;
use super::cometix_logo::{COMETIX_MARK_REPLACES_CLAWD, CometixLogo};
use super::guest_passes_upsell::{
    GuestPassesUpsell, increment_guest_passes_seen_count, use_show_guest_passes_upsell,
};
use super::overage_credit_upsell::OverageCreditUpsell;
use crate::components::logo_v2::logo_v2::{
    LOGO_DISPLAY_NAME, LogoDisplayData, format_cwd_line, format_model_and_billing,
    truncate_to_width,
};
use crate::components::offscreen_freeze::OffscreenFreeze;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct CondensedLogoProps {
    pub columns: usize,
    pub data: LogoDisplayData,
    pub show_overage_credit_upsell: bool,
    pub overage_credit_amount: Option<String>,
}

#[component]
pub fn CondensedLogo(
    props: &CondensedLogoProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // CC `CondensedLogo.tsx:41-48`: its own sighting count.
    let show_guest_passes_upsell = use_show_guest_passes_upsell(&mut hooks);
    hooks.use_effect(
        move || {
            if show_guest_passes_upsell {
                increment_guest_passes_seen_count();
            }
        },
        show_guest_passes_upsell,
    );

    let inactive = hooks.use_context::<crate::utils::theme::Theme>().inactive;
    let (theme_name, _) = crate::components::design_system::theme_provider::use_theme(&hooks);
    let text_width = props.columns.saturating_sub(15).max(20);
    let version_prefix = format!("{LOGO_DISPLAY_NAME} v");
    let truncated_version = truncate_to_width(
        &props.data.version,
        text_width
            .saturating_sub(crate::components::logo_v2::logo_v2::display_width(
                &version_prefix,
            ))
            .max(6),
    );

    let model_billing = format_model_and_billing(
        &props.data.model_display_name,
        &props.data.billing_type,
        text_width,
    );
    let cwd_line = format_cwd_line(&props.data, text_width);
    let use_animated_clawd = crate::utils::fullscreen::is_fullscreen_env_enabled();
    // CC `CondensedLogo.tsx:94-97`: one `<Text>` holding the bold name, a
    // space and the dim version — a single text flow, so a narrow column
    // wraps it like CC.
    let mut title_segment = StyledSegment::new(LOGO_DISPLAY_NAME);
    title_segment.styles.bold = Some(true);
    let mut version_segment = StyledSegment::new(format!("v{truncated_version}"));
    version_segment.styles.color = Some(inactive);
    let title_line = vec![title_segment, StyledSegment::new(" "), version_segment];

    element! {
        OffscreenFreeze {
            View(flex_direction: FlexDirection::Row, column_gap: 2u32, align_items: AlignItems::CENTER) {
                #(if COMETIX_MARK_REPLACES_CLAWD {
                    // @cometix offset: the mark's design sets it one column
                    // in (its prototype's banner, `' ' + art + '  ' + text`),
                    // so the text starts at column 13; CC has no margin here.
                    element! {
                        View(margin_left: 1u32) {
                            CometixLogo
                        }
                    }
                    .into_any()
                } else if use_animated_clawd {
                    element! { AnimatedClawd }.into_any()
                } else {
                    element! { Clawd }.into_any()
                })
                View(flex_direction: FlexDirection::Column) {
                    Text(segments: Some(title_line))
                    #(if model_billing.should_split {
                        element! {
                            View(flex_direction: FlexDirection::Column) {
                                Text(content: model_billing.truncated_model.clone(), color: inactive)
                                Text(content: model_billing.truncated_billing.clone(), color: inactive)
                            }
                        }.into_any()
                    } else {
                        element! {
                            Text(content: format!("{} · {}", model_billing.truncated_model, model_billing.truncated_billing), color: inactive)
                        }.into_any()
                    })
                    Text(content: cwd_line, color: inactive)
                    #(if show_guest_passes_upsell {
                        // Its body reads the cached reward through auth and
                        // config on every render, as CC's does; iocraft
                        // re-renders this body on every frame the animated
                        // mark writes, so it is retained across those.
                        Some(element! {
                            Memo(
                                memo_key: format!("guest-passes:{theme_name:?}"),
                                compare: memo_key_eq as MemoComparator,
                            ) {
                                GuestPassesUpsell
                            }
                        }.into_any())
                    } else {
                        None
                    })
                    #(if !show_guest_passes_upsell && props.show_overage_credit_upsell {
                        Some(element! {
                            OverageCreditUpsell(
                                amount: props.overage_credit_amount.clone(),
                                max_width: Some(text_width),
                                two_line: true,
                            )
                        }.into_any())
                    } else {
                        None
                    })
                }
            }
        }
    }
}
