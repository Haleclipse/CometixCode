//! Maps to: CC components/design-system/Pane.tsx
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

    element! {
        View(
            flex_direction: FlexDirection::Column,
            padding_top: 1u32,
            flex_shrink: 0.0f32,
            align_self: AlignSelf::FLEX_START,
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
