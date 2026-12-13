//! Maps to: CC `components/design-system/Byline.tsx`.
//! Joins inline metadata children with a dim middot separator.

use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct BylineProps {
    pub children: Vec<AnyElement<'static>>,
}

#[component]
pub fn Byline(props: &mut BylineProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let inherited = hooks
        .try_use_context::<super::keyboard_shortcut_hint::KeyboardShortcutHintStyleContext>()
        .map(|context| *context)
        .unwrap_or_default();
    let children = props.children.drain(..).collect::<Vec<_>>();

    element! {
        View(flex_direction: FlexDirection::Row, flex_shrink: 0.0f32) {
            #(children.into_iter().enumerate().flat_map(|(index, child)| {
                let mut items = Vec::new();
                if index > 0 {
                    items.push(element! {
                        Text(content: " · ".to_string(), dim: true, italic: inherited.italic, wrap: TextWrap::NoWrap)
                    }.into_any());
                }
                items.push(child);
                items
            }).collect::<Vec<_>>())
        }
    }
}
