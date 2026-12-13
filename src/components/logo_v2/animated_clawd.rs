//! Maps to: CC `components/LogoV2/AnimatedClawd.tsx`.
//!
//! Official click animations require mouse tracking and timers. Cometix keeps
//! the frame sequences and fixed-height render boundary, while live click/timer
//! playback remains inactive in main-screen native scrollback mode.

use super::clawd::{Clawd, ClawdPose};
use iocraft::prelude::*;

pub const FRAME_MS: u64 = 60;
pub const CLAWD_HEIGHT: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClawdAnimationFrame {
    pub pose: ClawdPose,
    pub offset: u32,
}

const IDLE: ClawdAnimationFrame = ClawdAnimationFrame {
    pose: ClawdPose::Default,
    offset: 0,
};

pub fn hold(pose: ClawdPose, offset: u32, frames: usize) -> Vec<ClawdAnimationFrame> {
    vec![ClawdAnimationFrame { pose, offset }; frames]
}

pub fn jump_wave() -> Vec<ClawdAnimationFrame> {
    let mut frames = Vec::new();
    frames.extend(hold(ClawdPose::Default, 1, 2));
    frames.extend(hold(ClawdPose::ArmsUp, 0, 3));
    frames.extend(hold(ClawdPose::Default, 0, 1));
    frames.extend(hold(ClawdPose::Default, 1, 2));
    frames.extend(hold(ClawdPose::ArmsUp, 0, 3));
    frames.extend(hold(ClawdPose::Default, 0, 1));
    frames
}

pub fn look_around() -> Vec<ClawdAnimationFrame> {
    let mut frames = Vec::new();
    frames.extend(hold(ClawdPose::LookRight, 0, 5));
    frames.extend(hold(ClawdPose::LookLeft, 0, 5));
    frames.extend(hold(ClawdPose::Default, 0, 1));
    frames
}

pub fn clawd_frame_at(sequence: &[ClawdAnimationFrame], frame_index: isize) -> ClawdAnimationFrame {
    if frame_index >= 0 {
        sequence.get(frame_index as usize).copied().unwrap_or(IDLE)
    } else {
        IDLE
    }
}

#[derive(Default, Props)]
pub struct AnimatedClawdProps {
    pub pose: Option<ClawdPose>,
    pub bounce_offset: Option<u32>,
}

#[component]
pub fn AnimatedClawd(props: &AnimatedClawdProps) -> impl Into<AnyElement<'static>> {
    let pose = props.pose.unwrap_or(ClawdPose::Default);
    let bounce_offset = props.bounce_offset.unwrap_or(0);

    element! {
        View(height: CLAWD_HEIGHT, flex_direction: FlexDirection::Column, overflow: Overflow::Hidden) {
            View(margin_top: bounce_offset, flex_shrink: 0.0f32) {
                Clawd(pose: pose)
            }
        }
    }
}
