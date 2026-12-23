//! Maps to: CC `commands/agents/agents.tsx:1-16`.

use crate::components::agents::agents_menu::AgentsMenu;
use crate::components::agents::tool_selector::AgentToolOption;
use iocraft::prelude::*;

#[derive(Default, Props)]
pub struct AgentsCommandProps<'a> {
    pub tools: Vec<AgentToolOption>,
    pub on_done: HandlerMut<'a, crate::types::command::LocalCommandUiDone>,
}

#[component]
pub fn AgentsCommand<'a>(
    props: &mut AgentsCommandProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let mut pending = hooks.use_state(|| None::<crate::types::command::LocalCommandUiDone>);
    let done = { pending.read().clone() };
    if let Some(done) = done {
        pending.set(None);
        (props.on_done)(done);
    }
    let mut exit = pending;
    element! {
        AgentsMenu(
            tools: props.tools.clone(),
            on_exit: move |done| exit.set(Some(done)),
        )
    }
}
