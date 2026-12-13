//! Maps to: CC `components/ui/OrderedList.tsx`:1-47.

use super::ordered_list_item::OrderedListItemContext;
use iocraft::prelude::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct OrderedListContext {
    marker: String,
}

#[derive(Default, Props)]
pub struct OrderedListProps {
    pub children: Vec<AnyElement<'static>>,
}

#[component]
pub fn OrderedList(props: &mut OrderedListProps, hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let parent_marker = hooks
        .try_use_context::<OrderedListContext>()
        .map(|context| context.marker.clone())
        .unwrap_or_default();
    let children = props.children.drain(..).collect::<Vec<_>>();
    let max_marker_width = children.len().max(1).to_string().len();

    element! {
        View(flex_direction: FlexDirection::Column) {
            #(children.into_iter().enumerate().map(|(index, child)| {
                let padded_marker = format!("{:>width$}.", index + 1, width = max_marker_width);
                let marker = format!("{parent_marker}{padded_marker}");
                element! {
                    ContextProvider(value: Context::owned(OrderedListContext { marker: marker.clone() })) {
                        ContextProvider(value: Context::owned(OrderedListItemContext { marker })) {
                            #(vec![child])
                        }
                    }
                }
            }))
        }
    }
}
