//! Maps to: CC `components/permissions/PermissionDialog.tsx`.
//!
//! Official permission-dialog shell: top-only rounded border, `PermissionRequestTitle`
//! header, optional right-side title content, and padded body. It intentionally
//! does not own Enter/Esc/Ctrl-C handling; child request components and Select
//! controls own their own key handling just like CC call sites pass callbacks to
//! nested components.

use super::permission_request_title::PermissionRequestTitle;
use super::worker_badge::WorkerBadgeProps;
use crate::utils::theme::Theme;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct PermissionDialogProps {
    pub title: String,
    pub subtitle: Option<String>,
    pub color: Option<Color>,
    pub title_color: Option<Color>,
    pub inner_padding_x: Option<u32>,
    pub worker_badge: Option<WorkerBadgeProps>,
    /// Rust-side text equivalent of official `titleRight` ReactNode.
    pub title_right: Option<String>,
    /// Callers such as hooks/PromptDialog pass a `<Text dimColor>` node
    /// (`PromptDialog.tsx:35-37`): ThemedText's `inactive` foreground.
    pub title_right_dim: bool,
    pub children: Vec<AnyElement<'static>>,
}

/// Maps to: CC `components/permissions/PermissionDialog.tsx`
/// `PermissionDialog`.
#[component]
pub fn PermissionDialog(
    props: &mut PermissionDialogProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let border_color = props.color.unwrap_or(theme.permission);
    let title_color = props.title_color;
    let inner_padding_x = props.inner_padding_x.unwrap_or(1);
    let body = props.children.drain(..).collect::<Vec<_>>();

    element! {
        View(
            flex_direction: FlexDirection::Column,
            width: 100pct,
            border_style: BorderStyle::Round,
            border_color: border_color,
            border_left: false,
            border_right: false,
            border_bottom: false,
            margin_top: 1u32,
        ) {
            View(padding_left: 1u32, padding_right: 1u32, flex_direction: FlexDirection::Column) {
                View(width: 100pct, justify_content: JustifyContent::SPACE_BETWEEN) {
                    PermissionRequestTitle(
                        title: props.title.clone(),
                        subtitle: props.subtitle.clone(),
                        color: title_color,
                        worker_badge: props.worker_badge.clone(),
                    )
                    // CC `:46` places the caller's node as a sibling of the
                    // title column; PromptDialog's `<Text dimColor>`
                    // (`PromptDialog.tsx:35-37`) takes Ink's default `wrap`
                    // and shrinks alongside the title column, as here.
                    #(props.title_right.as_ref().map(|title_right| element! {
                        Text(content: title_right.clone(), color: props.title_right_dim.then_some(theme.inactive))
                    }))
                }
            }
            View(
                flex_direction: FlexDirection::Column,
                padding_left: inner_padding_x,
                padding_right: inner_padding_x,
            ) {
                #(body)
            }
        }
    }
}
