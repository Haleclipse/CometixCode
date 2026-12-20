//! Maps to: CC `components/MemoryUsageIndicator.tsx`.
//!
//! Sampling / thresholds live in [`crate::hooks::use_memory_usage`] (CC
//! `hooks/useMemoryUsage.ts`). This component owns the ant gate + 10s poll,
//! mounts under `Notifications`, keeps the sample in a snapshot the footer
//! height also reads, and bumps the PromptInput-scoped [`FooterLayoutWake`]
//! when the row's visibility flips (L1 `PromptInput-scoped footer layout
//! wake`, PORTING.md); new bytes while shown redraw only this component —
//! AppStore is not involved.

use crate::components::prompt_input::footer_layout_wake::FooterLayoutWake;
use crate::hooks::use_memory_usage::sample_memory_usage;
use crate::utils::format::format_file_size;
use iocraft::prelude::*;
use std::time::Duration;

pub use crate::hooks::use_memory_usage::{
    CRITICAL_MEMORY_THRESHOLD_BYTES, HIGH_MEMORY_THRESHOLD_BYTES, MemoryUsageInfo,
    MemoryUsageStatus, approximate_process_memory_bytes, memory_usage_status_for_heap,
    process_rss_bytes,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryUsageIndicatorColor {
    Warning,
    Error,
}

#[derive(Default, Props)]
pub struct MemoryUsageIndicatorProps {
    /// Test-only override for the internal-build gate. Production leaves this
    /// `None` and reads the compile-time distribution capability.
    pub ant_build: Option<bool>,
    /// Test-only override for the memory snapshot. Production leaves this
    /// `None` and self-polls.
    pub memory_usage: Option<MemoryUsageInfo>,
}

fn is_internal_build() -> bool {
    crate::utils::build_profile::has_internal_capability(
        crate::utils::build_profile::InternalCapability::Ui,
    )
}

/// Maps to: CC `MemoryUsageIndicator` render/null branches.
pub fn memory_usage_indicator_text(
    ant_build: bool,
    memory_usage: Option<&MemoryUsageInfo>,
) -> Option<(String, MemoryUsageIndicatorColor)> {
    if !ant_build {
        return None;
    }
    let memory_usage = memory_usage?;
    if memory_usage.status == MemoryUsageStatus::Normal {
        return None;
    }

    let color = if memory_usage.status == MemoryUsageStatus::Critical {
        MemoryUsageIndicatorColor::Error
    } else {
        MemoryUsageIndicatorColor::Warning
    };
    Some((
        format!(
            "High memory usage ({}) · /heapdump",
            format_file_size(memory_usage.heap_used)
        ),
        color,
    ))
}

/// Maps to: CC footer height contribution of `<MemoryUsageIndicator />`.
pub fn memory_hint_row_count(visible: bool) -> usize {
    usize::from(visible)
}

/// The poll's latest sample above Normal — CC `useMemoryUsage`'s state
/// (`hooks/useMemoryUsage.ts:19-36`). The footer height is computed before
/// this component renders, so the height and the render read this one value,
/// as the sandbox hint's `SANDBOX_HINT_RECENT` is read (S9-1).
static MEMORY_USAGE_SNAPSHOT: std::sync::Mutex<Option<MemoryUsageInfo>> =
    std::sync::Mutex::new(None);

pub fn memory_usage_snapshot() -> Option<MemoryUsageInfo> {
    MEMORY_USAGE_SNAPSHOT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Maps to: CC `useMemoryUsage.ts:29-35` `setMemoryUsage(prev => …)` — a
/// normal sample stores nothing. A visibility flip wakes the footer height
/// owner (whose re-render reaches this component); returns whether this
/// component must redraw itself: the shown sample changed without a flip
/// (new bytes — CC re-renders on each new object), or a flip had no wake.
fn set_memory_usage_snapshot(info: MemoryUsageInfo, wake: Option<&FooterLayoutWake>) -> bool {
    let next = (info.status != MemoryUsageStatus::Normal).then_some(info);
    let (changed, flipped) = {
        let mut snapshot = MEMORY_USAGE_SNAPSHOT
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let flipped = snapshot.is_some() != next.is_some();
        let changed = *snapshot != next;
        *snapshot = next;
        (changed, flipped)
    };
    if flipped {
        if let Some(wake) = wake {
            wake.bump();
        }
    }
    changed && (!flipped || wake.is_none())
}

/// Visibility for PromptInput height (ant builds + a sample above Normal),
/// read from the snapshot the render reads.
pub fn memory_hint_visible_now() -> bool {
    is_internal_build() && memory_usage_snapshot().is_some()
}

/// Maps to: CC `components/MemoryUsageIndicator.tsx#MemoryUsageIndicator`.
#[component]
pub fn MemoryUsageIndicator(
    props: &MemoryUsageIndicatorProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let footer_layout_wake = hooks
        .try_use_context::<FooterLayoutWake>()
        .map(|wake| wake.clone());

    let ant_build = props.ant_build.unwrap_or_else(is_internal_build);
    let test_override = props.memory_usage.clone();
    let skip_poll = test_override.is_some() || cfg!(test) || !ant_build;

    // Maps to: CC `useMemoryUsage` 10s interval (ant builds only). CC's first
    // sample comes 10s after mount, its state starting null; this one samples
    // at mount and the snapshot outlives a remount, since PromptInput
    // remounts on every submit here — CC remounts only around suggestions,
    // help and dialogs, after which it hides the row for those 10s.
    let mut redraw = hooks.use_state(|| 0u64);
    hooks.use_future({
        let footer_layout_wake = footer_layout_wake.clone();
        async move {
            if skip_poll {
                return;
            }
            loop {
                // CC: a normal sample stores nothing, so users who never hit
                // the threshold never wake anything.
                if set_memory_usage_snapshot(sample_memory_usage(), footer_layout_wake.as_ref()) {
                    redraw.set(redraw.get().wrapping_add(1));
                }
                futures_timer::Delay::new(Duration::from_secs(10)).await;
            }
        }
    });

    let memory_usage = test_override.or_else(memory_usage_snapshot);
    let Some((text, color)) = memory_usage_indicator_text(ant_build, memory_usage.as_ref()) else {
        return element! { View(width: 0u32, height: 0u32) }.into_any();
    };
    let color = match color {
        MemoryUsageIndicatorColor::Warning => theme.warning,
        MemoryUsageIndicatorColor::Error => theme.error,
    };

    element! {
        View(flex_direction: FlexDirection::Row, height: 1u32, overflow: Overflow::Hidden) {
            Text(content: text, color: color, wrap: TextWrap::Truncate)
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The 10s poll bumps the scoped wake only on visibility flips; new bytes
    /// while shown ask only the component to redraw (the height owner is not
    /// woken), and a repeated or normal-after-normal sample does nothing.
    #[test]
    fn memory_poll_bumps_scoped_wake_on_visibility_flips_only() {
        let wake = FooterLayoutWake::detached();
        let high = |heap_used| MemoryUsageInfo {
            heap_used,
            status: MemoryUsageStatus::High,
        };
        let normal = MemoryUsageInfo::default();
        assert!(!set_memory_usage_snapshot(normal.clone(), Some(&wake)));
        assert_eq!(wake.epoch(), 0, "hidden→hidden: no bump");
        assert!(!set_memory_usage_snapshot(high(1), Some(&wake)));
        assert_eq!(wake.epoch(), 1, "0→1 flip must bump");
        assert_eq!(memory_usage_snapshot(), Some(high(1)));
        assert!(!set_memory_usage_snapshot(high(1), Some(&wake)));
        assert_eq!(wake.epoch(), 1, "same sample: nothing");
        assert!(
            set_memory_usage_snapshot(high(2), Some(&wake)),
            "new bytes: redraw"
        );
        assert_eq!(wake.epoch(), 1, "visible→visible sample change: no bump");
        assert!(!set_memory_usage_snapshot(normal.clone(), Some(&wake)));
        assert_eq!(wake.epoch(), 2, "1→0 flip must bump");
        assert_eq!(memory_usage_snapshot(), None);
        // Absent wake (a mount outside the Footer subtree): the flip asks
        // the component to redraw itself.
        assert!(set_memory_usage_snapshot(high(3), None));
        set_memory_usage_snapshot(normal, None);
        assert_eq!(memory_usage_snapshot(), None, "leave no snapshot behind");
    }
}
