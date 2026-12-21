//! Maps to: CC `components/Spinner/SpinnerGlyph.tsx`.

use super::utils::{RgbColor, color_to_rgb, interpolate_color, spinner_frame, to_rgb_color};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

const REDUCED_MOTION_DOT: &str = "●";
const REDUCED_MOTION_CYCLE_MS: u64 = 2000;
const ERROR_RED: RgbColor = RgbColor {
    r: 171,
    g: 43,
    b: 63,
};

#[derive(Default, Props)]
pub struct SpinnerGlyphProps {
    pub frame: usize,
    pub color: Option<Color>,
    pub reduced_motion: bool,
    pub time_ms: u64,
    pub stalled_intensity: f32,
}

/// Single spinner glyph cell. The normal path uses official frame characters;
/// reduced motion uses the official dot branch, whose dim half is `dimColor`
/// (theme `inactive` over `color`, `SpinnerGlyph.tsx:41-50`); the stalled path
/// fades an RGB base toward the fixed `ERROR_RED` and switches an ANSI base to
/// `error` past half (`:55-79`).
#[component]
pub fn SpinnerGlyph(props: &SpinnerGlyphProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let base_color = props.color.unwrap_or(theme.claude);
    let stalled_intensity = props.stalled_intensity.clamp(0.0, 1.0);
    let color = if props.reduced_motion {
        let is_dim = (props.time_ms / (REDUCED_MOTION_CYCLE_MS / 2)) % 2 == 1;
        if is_dim { theme.inactive } else { base_color }
    } else if stalled_intensity > 0.0 {
        match color_to_rgb(base_color) {
            Some(base_rgb) => {
                to_rgb_color(interpolate_color(base_rgb, ERROR_RED, stalled_intensity))
            }
            None if stalled_intensity > 0.5 => theme.error,
            None => base_color,
        }
    } else {
        base_color
    };
    let glyph = if props.reduced_motion {
        REDUCED_MOTION_DOT
    } else {
        spinner_frame(props.frame)
    };

    element! {
        View(width: 2u32, height: 1u32, flex_shrink: 0.0f32) {
            Text(content: glyph, color: color, wrap: TextWrap::NoWrap)
        }
    }
}
