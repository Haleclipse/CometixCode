//! Maps to: CC `commands/hooks/hooks.tsx` `call`.

use crate::components::hooks::HooksConfigMenu;
use crate::types::command::LocalCommandUiDone;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct HooksCommandProps<'a> {
    pub tool_names: Vec<String>,
    pub on_done: HandlerMut<'a, LocalCommandUiDone>,
}

/// Rust component boundary for the official lazy local-JSX command call.
#[component]
pub fn HooksCommand<'a>(
    props: &mut HooksCommandProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let mut pending_done = hooks.use_state(|| Option::<LocalCommandUiDone>::None);
    let done = { pending_done.read().clone() };
    if let Some(done) = done {
        pending_done.set(None);
        (props.on_done)(done);
    }
    let mut pending_done_for_menu = pending_done;

    element! {
        HooksConfigMenu(
            tool_names: props.tool_names.clone(),
            on_exit: move |done| pending_done_for_menu.set(Some(done)),
        )
    }
}
