//! Maps to: CC `components/permissions/PermissionRequestTitle.tsx`.
//!
//! Shared title block for permission dialogs. It mirrors the official title,
//! optional subtitle, and inline worker badge shape; the richer worker badge
//! component remains in `worker_badge.rs` for call sites that render it directly.

use super::worker_badge::WorkerBadgeProps;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct PermissionRequestTitleProps {
    pub title: String,
    pub subtitle: Option<String>,
    pub color: Option<Color>,
    pub worker_badge: Option<WorkerBadgeProps>,
}

/// Maps to: CC `components/permissions/PermissionRequestTitle.tsx`
/// `PermissionRequestTitle`.
#[component]
pub fn PermissionRequestTitle(
    props: &PermissionRequestTitleProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let color = props.color.unwrap_or(theme.permission);

    // CC `:21-30`: both Texts take Ink's default `wrap` and shrink
    // (`ink/components/Text.tsx:57-63`). Only the title shrinks here (PORTING
    // `Ink row box holding wrapping text`): two shrinking texts share
    // fractional widths that iocraft measures floored and draws rounded
    // (UI-047), so the worker badge keeps its width.
    element! {
        View(flex_direction: FlexDirection::Column) {
            View(flex_direction: FlexDirection::Row, column_gap: 1u32) {
                Text(content: props.title.clone(), color: color, weight: Weight::Bold)
                #(props.worker_badge.as_ref().map(|badge| element! {
                    View(flex_shrink: 0.0f32) {
                        Text(content: format!("· @{}", badge.name), color: theme.inactive)
                    }
                }))
            }
            #(props.subtitle.as_ref().map(|subtitle| element! {
                Text(content: subtitle.clone(), color: theme.inactive, wrap: TextWrap::TruncateStart)
            }))
        }
    }
}
