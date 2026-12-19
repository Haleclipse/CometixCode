//! Maps to: CC `components/tasks/RemoteSessionProgress.tsx:1-201`.

use super::task_status_utils::TaskStatus;
use crate::constants::figures::{DIAMOND_FILLED, DIAMOND_OPEN};
use crate::utils::theme::Theme;
use crate::utils::thinking::get_rainbow_color;
use iocraft::prelude::*;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewStage {
    Finding,
    Verifying,
    Synthesizing,
}

pub fn format_review_stage_counts(
    stage: Option<ReviewStage>,
    found: usize,
    verified: usize,
    refuted: usize,
) -> String {
    match stage {
        None => format!("{found} found · {verified} verified"),
        Some(ReviewStage::Synthesizing) => {
            let mut parts = vec![format!("{verified} verified")];
            if refuted > 0 {
                parts.push(format!("{refuted} refuted"));
            }
            parts.push("deduping".to_string());
            parts.join(" · ")
        }
        Some(ReviewStage::Verifying) => {
            let mut parts = vec![format!("{found} found"), format!("{verified} verified")];
            if refuted > 0 {
                parts.push(format!("{refuted} refuted"));
            }
            parts.join(" · ")
        }
        Some(ReviewStage::Finding) => {
            if found > 0 {
                format!("{found} found")
            } else {
                "finding".to_string()
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteSessionProgressData {
    pub status: TaskStatus,
    pub is_remote_review: bool,
    pub review_stage: Option<ReviewStage>,
    pub bugs_found: usize,
    pub bugs_verified: usize,
    pub bugs_refuted: usize,
    pub has_review_progress: bool,
    pub todo_completed: usize,
    pub todo_total: usize,
}

/// CC `RainbowText` (`:51-67`): one run per character.
fn rainbow_segments(text: &str, phase: usize, theme: &Theme) -> Vec<StyledSegment> {
    text.chars()
        .enumerate()
        .map(|(index, ch)| {
            let mut segment = StyledSegment::new(ch);
            segment.styles.color = Some(get_rainbow_color(theme, index + phase, false));
            segment
        })
        .collect()
}

/// CC `RemoteSessionProgress`'s runs (`:87-201`). CC always renders it inside
/// a `<Text>` (`BackgroundTask.tsx:40-42`, `:50-52`,
/// `RemoteSessionDetailDialog.tsx:595-598`), so it is a run list for that
/// flow (PORTING.md L1 `Explicit structured Ink text-flow carrier`). `phase`
/// is the review rainbow's offset; only the review branch reads it, and the
/// review counts are the ones to display (after `useSmoothCount`). Every
/// `dimColor` run is ThemedText's inactive foreground, which also wins over
/// `color="success"` / `color="error"`.
pub fn remote_session_progress_segments(
    session: &RemoteSessionProgressData,
    theme: &Theme,
    phase: usize,
) -> Vec<StyledSegment> {
    let tinted = |text: String, color: Color| {
        let mut segment = StyledSegment::new(text);
        segment.styles.color = Some(color);
        segment
    };
    if session.is_remote_review {
        // CC `ReviewRainbowLine` (`:87-160`).
        let (diamond, phase, tail) = match session.status {
            TaskStatus::Completed => (DIAMOND_FILLED, 0, " ready · shift+↓ to view".to_string()),
            TaskStatus::Failed => (DIAMOND_FILLED, 0, " · error".to_string()),
            // Every other status, `killed` included, takes the counts line;
            // the rainbow moves only while `running`.
            _ => {
                let tail = if session.has_review_progress {
                    format_review_stage_counts(
                        session.review_stage,
                        session.bugs_found,
                        session.bugs_verified,
                        session.bugs_refuted,
                    )
                } else {
                    "setting up".to_string()
                };
                let phase = if session.status == TaskStatus::Running {
                    phase
                } else {
                    0
                };
                (DIAMOND_OPEN, phase, format!(" · {tail}"))
            }
        };
        let mut segments = vec![tinted(format!("{diamond} "), theme.background)];
        segments.extend(rainbow_segments("ultrareview", phase, theme));
        segments.push(tinted(tail, theme.inactive));
        return segments;
    }
    let mut segment = match session.status {
        TaskStatus::Completed => tinted("done".to_string(), theme.inactive),
        TaskStatus::Failed => tinted("error".to_string(), theme.inactive),
        _ if session.todo_total == 0 => {
            return vec![tinted(
                format!("{}…", session.status.as_str()),
                theme.inactive,
            )];
        }
        _ => {
            return vec![tinted(
                format!("{}/{}", session.todo_completed, session.todo_total),
                theme.inactive,
            )];
        }
    };
    // CC `:174-188` `<Text bold color=… dimColor>`.
    segment.styles.bold = Some(true);
    vec![segment]
}

/// Maps to: CC `:75-85` `useSmoothCount`: a rising count steps up by one per
/// animation tick, a falling one — or any, while `snap` — jumps to the
/// target. `snap` covers the frozen clock (reduced motion, not running),
/// which would otherwise hold the count at its first value.
fn use_smooth_count(hooks: &mut Hooks, target: usize, time: u128, snap: bool) -> usize {
    let mut displayed = hooks.use_ref(|| target);
    let mut last_tick = hooks.use_ref(|| time);
    if snap || target < displayed.get() {
        displayed.set(target);
    } else if target > displayed.get() && time != last_tick.get() {
        displayed.set(displayed.get() + 1);
        last_tick.set(time);
    }
    displayed.get()
}

#[derive(Default, Props)]
pub struct RemoteSessionProgressProps {
    pub session: Option<RemoteSessionProgressData>,
}

#[component]
pub fn RemoteSessionProgress(
    props: &RemoteSessionProgressProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // Hooks run before the early return and before the branch: iocraft resolves
    // them by call index, so skipping them when `session` is absent or the
    // session is not a remote review shifts every later hook and panics with
    // "Unexpected hook type!" on the render after the condition flips. The
    // animation stays gated through the period argument — `None` idles the
    // clock — so hoisting costs nothing at runtime.
    let theme = hooks.use_context::<Theme>();
    let reduced = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state.settings.prefers_reduced_motion.unwrap_or(false)
    });
    // CC `:95` `running = session.status === 'running'` — `pending` does not
    // animate — and `:104` the clock.
    let running = props
        .session
        .as_ref()
        .is_some_and(|session| session.is_remote_review && session.status == TaskStatus::Running);
    // CC `:98-104` `const [, time] = useAnimationFrame(…)`: the viewport ref
    // is discarded, so `isVisible` stays true and the clock ticks even when
    // the line is scrolled off-screen. `use_animation_frame` pauses with the
    // component's own viewport, so this reads the shared clock directly — the
    // same time state and grid-aligned interval, without the visibility gate.
    let clock = hooks
        .try_use_context::<iocraft::components::Clock>()
        .map(|clock| clock.clone());
    let mut time_ms = {
        let clock = clock.clone();
        hooks.use_state(move || clock.as_ref().map_or(0, |clock| clock.now_ms()))
    };
    hooks.use_animation_interval(
        move || {
            if let Some(clock) = &clock {
                time_ms.set(clock.now_ms());
            }
        },
        (running && !reduced).then_some(Duration::from_millis(80)),
    );
    let time_ms = time_ms.get();
    // CC `:106-115`.
    let snap = reduced || !running;
    let (target_found, target_verified, target_refuted) =
        props.session.as_ref().map_or((0, 0, 0), |session| {
            (
                session.bugs_found,
                session.bugs_verified,
                session.bugs_refuted,
            )
        });
    let found = use_smooth_count(&mut hooks, target_found, time_ms, snap);
    let verified = use_smooth_count(&mut hooks, target_verified, time_ms, snap);
    let refuted = use_smooth_count(&mut hooks, target_refuted, time_ms, snap);

    let Some(session) = props.session.as_ref() else {
        return element! { Fragment }.into_any();
    };
    // CC `:117-119`: the phase steps every three ticks. With reduced motion
    // the clock stays at its mount time, so the offset is that time's, not 0.
    let phase = if running {
        ((time_ms / 240) as usize) % 7
    } else {
        0
    };
    let mut shown = session.clone();
    shown.bugs_found = found;
    shown.bugs_verified = verified;
    shown.bugs_refuted = refuted;
    element! {
        Text(segments: Some(remote_session_progress_segments(&shown, &theme, phase)))
    }
    .into_any()
}
