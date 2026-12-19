//! Maps to: CC `components/MessageResponse.tsx`.
//! In CC this component wraps arbitrary children and prefixes them with the
//! subdued `⎿` response marker. The current Rust UI uses the same chrome for
//! simple system/auxiliary text; richer child composition can be added here
//! without changing message-type components.

use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// Maps to: CC's private `MessageResponseContext`
/// (`components/MessageResponse.tsx:35-47`) — "a context that is used to
/// determine if the message response is rendered as a descendant of another
/// MessageResponse. We use it to avoid rendering nested ⎿ characters."
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MessageResponseContext;

#[derive(Default, Props)]
pub struct MessageResponseProps {
    pub content: String,
    pub color: Option<Color>,
    pub use_default_color: bool,
    /// Maps to: CC `height?: number` (`MessageResponse.tsx:8`) — applied to the
    /// row Box together with `overflowY="hidden"` (`:18`), which clamps a
    /// multi-line child to its first line. `AgentTool/UI.tsx` uses it on every
    /// single-line response row (`:304`, `:534`, `:584`, `:647`).
    pub height: Option<u32>,
    pub children: Vec<AnyElement<'static>>,
}

#[component]
pub fn MessageResponse(
    props: &mut MessageResponseProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    // CC `:12-15`: a nested response renders its children bare — no second
    // gutter, and no height clamp either, since both live on the Box this
    // branch skips.
    let is_nested = hooks.try_use_context::<MessageResponseContext>().is_some();
    let color = props.color;
    let children = props.children.drain(..).collect::<Vec<_>>();
    let has_children = !children.is_empty();
    let body = if has_children {
        element! { Fragment { #(children) } }.into_any()
    } else if props.use_default_color || color.is_none() {
        element! { Text(content: props.content.clone()) }.into_any()
    } else {
        element! { Text(content: props.content.clone(), color: color) }.into_any()
    };

    if is_nested {
        return element! { Fragment { #(Some(body)) } }.into_any();
    }

    element! {
        ContextProvider(value: Context::owned(MessageResponseContext)) {
            View(
                flex_direction: FlexDirection::Row,
                // CC `:18` `height={height} overflowY="hidden"`: a vertical
                // clip only, as Ink clips per axis (`render-node-to-output.ts`).
                // CC sets it with or without `height`; without one it clips
                // only when a fixed-height ancestor squeezes the box, which
                // taffy's automatic minimum size never does (UI-075), so it
                // is set only with `height` here.
                height: props.height.map_or(Size::Auto, Size::Length),
                overflow_y: if props.height.is_some() { Overflow::Hidden } else { Overflow::Visible },
            ) {
                // CC `:19-21` `<Text dimColor>{'  '}⎿ &nbsp;</Text>`: five
                // columns, the last a no-break space.
                Text(content: "  ⎿ \u{a0}".to_string(), color: theme.inactive, wrap: TextWrap::NoWrap)
                // CC `:22-24` `<Box flexShrink={1} flexGrow={1}>`: the children
                // share the width left of the gutter as one row box.
                View(flex_shrink: 1.0f32, flex_grow: 1.0f32) {
                    #(Some(body))
                }
            }
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(element: AnyElement<'static>) -> String {
        element! {
            ContextProvider(value: Context::owned(*crate::utils::theme::current())) {
                #(Some(element))
            }
        }
        .render(Some(40))
        .to_string()
    }

    /// Maps to: CC `MessageResponse.tsx:8`, `:18` — `height` plus
    /// `overflowY="hidden"` clamps a multi-line child to its first line.
    #[test]
    fn the_height_prop_clamps_a_multi_line_child() {
        let clamped = render(
            element! {
                MessageResponse(height: Some(1u32)) {
                    View(flex_direction: FlexDirection::Column) {
                        Text(content: "first".to_string())
                        Text(content: "second".to_string())
                    }
                }
            }
            .into_any(),
        );
        assert!(clamped.contains("first"), "{clamped:?}");
        assert!(!clamped.contains("second"), "{clamped:?}");

        let unclamped = render(
            element! {
                MessageResponse {
                    View(flex_direction: FlexDirection::Column) {
                        Text(content: "first".to_string())
                        Text(content: "second".to_string())
                    }
                }
            }
            .into_any(),
        );
        assert!(unclamped.contains("second"), "{unclamped:?}");
    }
}
