//! Maps to: CC `components/design-system/Byline.tsx`.
//! Joins inline metadata children with an `inactive` middot separator.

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
    // CC `:51` `<Text dimColor> · </Text>`: ThemedText's `inactive`, the same
    // with or without a dimmed parent (UI-052), as Dialog resolves it.
    let inactive = hooks
        .try_use_context::<crate::utils::theme::Theme>()
        .map(|theme| theme.inactive)
        .unwrap_or_else(|| crate::utils::theme::current().inactive);
    let children = props.children.drain(..).collect::<Vec<_>>();

    element! {
        View(flex_direction: FlexDirection::Row, flex_shrink: 0.0f32) {
            #(children.into_iter().enumerate().flat_map(|(index, child)| {
                let mut items = Vec::new();
                if index > 0 {
                    items.push(element! {
                        Text(content: " · ".to_string(), color: inactive, italic: inherited.italic, wrap: TextWrap::NoWrap)
                    }.into_any());
                }
                items.push(child);
                items
            }).collect::<Vec<_>>())
        }
    }
}
