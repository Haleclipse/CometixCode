//! Maps to: CC components/design-system/Pane.tsx:33-57 (modal branch
//! `:38-48`, main-screen `:49-56`).
//! Main-screen Pane shape:
//!   <Box flexDirection="column" paddingTop={1}>
//!     <Divider color={color} />
//!     <Box flexDirection="column" paddingX={2}>{children}</Box>
//!   </Box>
//! Fullscreen modal shape:
//!   <Box flexDirection="column" paddingX={1} flexShrink={0}>{children}</Box>
//! because `FullscreenLayout` already draws the modal divider.

use super::divider::Divider;
use crate::context::modal_context::ModalCtx;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct PaneProps {
    pub color: Option<Color>,
    pub children: Vec<AnyElement<'static>>,
}

#[component]
pub fn Pane(props: &mut PaneProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let color = props.color;
    let inside_modal = hooks.try_use_context::<ModalCtx>().is_some();

    if inside_modal {
        return element! {
            View(
                flex_direction: FlexDirection::Column,
                padding_left: 1u32,
                padding_right: 1u32,
                flex_shrink: 0.0f32,
            ) {
                #(props.children.drain(..))
            }
        }
        .into_any();
    }

    // CC `Pane.tsx:50` sets neither `alignSelf` nor `flexShrink` here (the
    // modal branch alone has `flexShrink={0}`). The column it sits in
    // stretches the Pane to the terminal's width, so its content wraps there.
    // Aligned to the start, it took its content's one-line width instead —
    // wider than the terminal — and a wrapping row inside (Config's
    // thinking-mode warning) laid out one line high, then drew over the rows
    // below it (UI-065). Unshrinkable, it kept that width under a row parent
    // (`play_keys` mounts apps in one; iocraft's root wrapper was one too
    // before it became a column like Ink's, FWR-16); shrinkable, its
    // terminal-wide `Divider` stops it at the terminal's width.
    element! {
        View(
            flex_direction: FlexDirection::Column,
            padding_top: 1u32,
        ) {
            Divider(color: color)
            View(
                flex_direction: FlexDirection::Column,
                padding_left: 2u32,
                padding_right: 2u32,
            ) {
                #(props.children.drain(..))
            }
        }
    }
    .into_any()
}
