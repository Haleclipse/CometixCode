//! Maps to: CC `components/PromptInput/VoiceIndicator.tsx:1-71`.

use crate::utils::theme::Theme;
use iocraft::prelude::*;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VoiceState {
    #[default]
    Idle,
    Recording,
    Processing,
}

#[derive(Default, Props)]
pub struct VoiceIndicatorProps {
    pub voice_state: VoiceState,
}

#[component]
pub fn VoiceIndicator(
    props: &VoiceIndicatorProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // Every hook runs before any branch. iocraft resolves hooks by call index,
    // so calling them only in the `Processing` arm shifts the whole sequence
    // the moment `voice_state` changes, and the next render panics with
    // "Unexpected hook type!" — a render-time panic freezes the TUI. The
    // animation is still gated: a `None` period leaves the frame clock idle,
    // so the cost of hoisting is a stopped clock, not a running one.
    let reduced = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state.settings.prefers_reduced_motion.unwrap_or(false)
    });
    let is_processing = matches!(props.voice_state, VoiceState::Processing);
    let frame =
        hooks.use_animation_frame((is_processing && !reduced).then_some(Duration::from_millis(50)));
    let theme = hooks.use_context::<Theme>();

    if !cfg!(feature = "voice_mode") {
        return element! { Fragment }.into_any();
    }
    match props.voice_state {
        VoiceState::Idle => element! { Fragment }.into_any(),
        VoiceState::Recording => {
            element! { Text(content: "listening…".to_string(), color: theme.inactive) }.into_any()
        }
        VoiceState::Processing => {
            let pulse = if reduced {
                false
            } else {
                ((frame.time_ms / 500) as usize) % 2 == 0
            };
            element! { Text(content: "Voice: processing…".to_string(), color: theme.warning, dim: pulse) }.into_any()
        }
    }
}

#[component]
pub fn VoiceWarmupHint(hooks: Hooks) -> impl Into<AnyElement<'static>> {
    if cfg!(feature = "voice_mode") {
        let inactive = hooks.use_context::<Theme>().inactive;
        element! { Text(content: "keep holding…".to_string(), color: inactive) }.into_any()
    } else {
        element! { Fragment }.into_any()
    }
}
