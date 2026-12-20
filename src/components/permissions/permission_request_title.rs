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

    element! {
        View(flex_direction: FlexDirection::Column) {
            View(flex_direction: FlexDirection::Row, column_gap: 1u32) {
                Text(content: props.title.clone(), color: color, weight: Weight::Bold, wrap: TextWrap::NoWrap)
                #(props.worker_badge.as_ref().map(|badge| element! {
                    Text(content: format!("· @{}", badge.name), color: theme.inactive, wrap: TextWrap::NoWrap)
                }))
            }
            #(props.subtitle.as_ref().map(|subtitle| element! {
                Text(content: subtitle.clone(), color: theme.inactive, wrap: TextWrap::TruncateStart)
            }))
        }
    }
}
