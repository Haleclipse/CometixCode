//! Maps to: CC `commands/diff/diff.tsx:1-7` `call`.
//! The official call lazily returns `DiffDialog`; this component preserves that
//! command boundary while REPL continues to own local-command completion.

use crate::components::diff::DiffDialog;
use crate::types::command::LocalCommandUiDone;
use crate::types::message::Message;
use iocraft::prelude::*;
use std::sync::Arc;

#[derive(Default, Props)]
pub struct DiffCommandProps<'a> {
    pub messages: Arc<Vec<Message>>,
    pub on_done: HandlerMut<'a, LocalCommandUiDone>,
}

#[component]
pub fn DiffCommand<'a>(
    props: &mut DiffCommandProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let mut pending_done = hooks.use_state(|| Option::<LocalCommandUiDone>::None);
    let done = { pending_done.read().clone() };
    if let Some(done) = done {
        pending_done.set(None);
        (props.on_done)(done);
    }
    let mut pending_for_dialog = pending_done;

    element! {
        DiffDialog(
            messages: Arc::clone(&props.messages),
            on_done: move |done| pending_for_dialog.set(Some(done)),
        )
    }
}
