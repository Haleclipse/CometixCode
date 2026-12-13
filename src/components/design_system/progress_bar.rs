//! Maps to: CC `components/design-system/ProgressBar.tsx`.
//! Draws a fixed-width terminal progress bar with eighth-block precision.

use iocraft::prelude::*;

const BLOCKS: [&str; 9] = [" ", "▏", "▎", "▍", "▌", "▋", "▊", "▉", "█"];

pub fn progress_bar_text(input_ratio: f32, width: usize) -> String {
    let ratio = input_ratio.clamp(0.0, 1.0);
    let whole = (ratio * width as f32).floor() as usize;
    let mut segments = vec![BLOCKS[BLOCKS.len() - 1].repeat(whole)];

    if whole < width {
        let remainder = ratio * width as f32 - whole as f32;
        let middle = (remainder * BLOCKS.len() as f32).floor() as usize;
        segments.push(BLOCKS[middle.min(BLOCKS.len() - 1)].to_string());

        let empty = width.saturating_sub(whole + 1);
        if empty > 0 {
            segments.push(BLOCKS[0].repeat(empty));
        }
    }

    segments.join("")
}

#[derive(Default, Props)]
pub struct ProgressBarProps {
    pub ratio: f32,
    pub width: u32,
    pub fill_color: Option<Color>,
    pub empty_color: Option<Color>,
}

#[component]
pub fn ProgressBar(props: &ProgressBarProps) -> impl Into<AnyElement<'static>> {
    element! {
        Text(
            content: progress_bar_text(props.ratio, props.width as usize),
            color: props.fill_color,
            background_color: props.empty_color,
            wrap: TextWrap::NoWrap,
        )
    }
}
