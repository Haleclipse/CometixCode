//! Maps to: CC `components/ui/OrderedListItem.tsx`:1-23.

use iocraft::prelude::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct OrderedListItemContext {
    pub marker: String,
}

#[derive(Default, Props)]
pub struct OrderedListItemProps {
    pub children: Vec<AnyElement<'static>>,
}

#[component]
pub fn OrderedListItem(
    props: &mut OrderedListItemProps,
    hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let marker = hooks
        .try_use_context::<OrderedListItemContext>()
        .map(|context| context.marker.clone())
        .unwrap_or_default();
    // CC `<Text dimColor>`: ThemedText's `inactive` foreground, not SGR dim.
    let inactive = hooks
        .try_use_context::<crate::utils::theme::Theme>()
        .map(|theme| theme.inactive)
        .unwrap_or_else(|| crate::utils::theme::current().inactive);
    let body = props.children.drain(..).collect::<Vec<_>>();

    element! {
        View(flex_direction: FlexDirection::Row, column_gap: 1u32) {
            Text(content: marker, color: inactive, wrap: TextWrap::NoWrap)
            View(flex_direction: FlexDirection::Column) {
                #(body)
            }
        }
    }
}
