//! Maps to: CC `context/QueuedMessageContext.tsx` (complete file).
//!
//! The value had lived in `components/messages/highlighted_thinking_text.rs`
//! as a one-field struct; one Rust file per CC file puts it here.

use iocraft::prelude::*;

/// Maps to: CC `QueuedMessageContextValue` (`:4-9`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueuedMessageContextValue {
    pub is_queued: bool,
    pub is_first: bool,
    /// Width reduction for container padding (e.g., 4 for `paddingX={2}`).
    pub padding_width: u32,
}

/// Maps to: CC `useQueuedMessage` (`:15-17`): the value inside a
/// [`QueuedMessageProvider`], `None` outside one.
pub fn use_queued_message(hooks: &Hooks) -> Option<QueuedMessageContextValue> {
    hooks
        .try_use_context::<QueuedMessageContextValue>()
        .map(|value| *value)
}

const PADDING_X: u32 = 2;

/// Maps to: CC `Props` (`:21-25`).
#[derive(Default, Props)]
pub struct QueuedMessageProviderProps<'a> {
    pub is_first: bool,
    pub use_brief_layout: bool,
    pub children: Vec<AnyElement<'a>>,
}

/// Maps to: CC `QueuedMessageProvider` (`:27-45`). Brief mode already
/// indents via the label layout (HighlightedThinkingText, BriefTool UI), so
/// it drops the `paddingX` that would double-indent the queue.
#[component]
pub fn QueuedMessageProvider<'a>(
    props: &mut QueuedMessageProviderProps<'a>,
) -> impl Into<AnyElement<'a>> {
    let padding = if props.use_brief_layout { 0 } else { PADDING_X };
    let value = QueuedMessageContextValue {
        is_queued: true,
        is_first: props.is_first,
        padding_width: padding * 2,
    };
    element! {
        ContextProvider(value: Context::owned(value)) {
            View(padding_left: padding, padding_right: padding) {
                #(&mut props.children)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[component]
    fn QueuedEcho(hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let value = use_queued_message(&hooks);
        element!(Text(content: format!("{value:?}")))
    }

    /// CC `:34-38`: inside the provider the value is queued, carries
    /// `isFirst`, and the padding is two columns a side, none in brief mode.
    #[test]
    fn the_provider_pads_the_queue_unless_brief_mode_indents_it() {
        let padded = element! {
            QueuedMessageProvider(is_first: true) { QueuedEcho }
        }
        .render(Some(200))
        .to_string();
        assert!(padded.starts_with("  Some(QueuedMessageContextValue { is_queued: true, is_first: true, padding_width: 4 })"), "canvas=\n{padded}");

        let brief = element! {
            QueuedMessageProvider(use_brief_layout: true) { QueuedEcho }
        }
        .render(Some(200))
        .to_string();
        assert!(brief.starts_with("Some(QueuedMessageContextValue { is_queued: true, is_first: false, padding_width: 0 })"), "canvas=\n{brief}");

        let outside = element!(QueuedEcho).render(Some(200)).to_string();
        assert!(outside.starts_with("None"), "canvas=\n{outside}");
    }
}
