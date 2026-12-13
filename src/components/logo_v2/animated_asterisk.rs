//! Maps to: CC `components/LogoV2/AnimatedAsterisk.tsx`.
//!
//! Official uses the shared animation-frame clock for a two-pass hue sweep and
//! settles to grey. Cometix keeps the component boundary and settled rendering;
//! live hue animation remains deferred until LogoV2 onboarding notices are
//! wired into the shared animation clock.

use crate::constants::figures::TEARDROP_ASTERISK;
use iocraft::prelude::*;

pub const SWEEP_DURATION_MS: u64 = 1500;
pub const SWEEP_COUNT: u64 = 2;
pub const TOTAL_ANIMATION_MS: u64 = SWEEP_DURATION_MS * SWEEP_COUNT;
pub const SETTLED_GREY: Color = Color::Rgb {
    r: 153,
    g: 153,
    b: 153,
};

#[derive(Default, Props)]
pub struct AnimatedAsteriskProps {
    pub ch: Option<String>,
}

#[component]
pub fn AnimatedAsterisk(props: &AnimatedAsteriskProps) -> impl Into<AnyElement<'static>> {
    let ch = props
        .ch
        .clone()
        .unwrap_or_else(|| TEARDROP_ASTERISK.to_string());
    element! {
        View {
            Text(content: ch, color: SETTLED_GREY, wrap: TextWrap::NoWrap)
        }
    }
}
