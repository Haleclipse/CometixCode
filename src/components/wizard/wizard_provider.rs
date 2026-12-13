//! Maps to: CC `components/wizard/WizardProvider.tsx:1-131`.

use super::types::{
    WizardAction, WizardContextValue, WizardMachine, WizardProviderProps, WizardTransition,
};
use crate::hooks::use_exit_on_ctrl_cd_with_keybindings::use_exit_on_ctrl_cd_with_keybindings;
use iocraft::prelude::*;
use std::sync::Arc;

/// Owns wizard step/data/history state and injects `WizardContextValue`.
#[component]
pub fn WizardProvider<'a>(
    props: &mut WizardProviderProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let steps_len = props.steps.len();
    let initial_data = props.initial_data.clone();
    let mut machine = hooks.use_state(move || WizardMachine::new(steps_len, initial_data));
    let mut pending_complete = hooks.use_state(|| None);
    let mut pending_cancel = hooks.use_state(|| false);
    let channel = hooks.use_const(|| Arc::new(async_channel::unbounded::<WizardAction>()));
    let action_sender = channel.0.clone();
    let action_receiver = channel.1.clone();

    // Context actions cross the retained component boundary through a channel;
    // the provider remains the sole owner of hook state, like React setState.
    hooks.use_future(async move {
        while let Ok(action) = action_receiver.recv().await {
            let mut next = machine.read().clone();
            let transition = match action {
                WizardAction::GoNext => next.go_next(),
                WizardAction::GoBack => next.go_back(),
                WizardAction::GoToStep(index) => next.go_to_step(index),
                WizardAction::Cancel => next.cancel(),
                WizardAction::SetData(data) => {
                    next.wizard_data = data;
                    WizardTransition::Changed
                }
                WizardAction::UpdateData(updates) => {
                    next.update_wizard_data(updates);
                    WizardTransition::Changed
                }
            };
            match transition {
                WizardTransition::Complete(data) => pending_complete.set(Some(data)),
                WizardTransition::Cancel => pending_cancel.set(true),
                WizardTransition::None | WizardTransition::Changed => {}
            }
            machine.set(next);
        }
    });

    let _ = use_exit_on_ctrl_cd_with_keybindings(&mut hooks, None, true);

    let completion = { pending_complete.read().clone() };
    if let Some(data) = completion {
        pending_complete.set(None);
        (props.on_complete)(data);
    }
    if pending_cancel.get() {
        pending_cancel.set(false);
        (props.on_cancel)(());
    }

    let snapshot = machine.read().clone();
    if snapshot.is_completed || snapshot.current_step_index >= props.steps.len() {
        return element! { Fragment }.into_any();
    }

    let context = WizardContextValue {
        current_step_index: snapshot.current_step_index,
        total_steps: snapshot.total_steps,
        wizard_data: snapshot.wizard_data,
        title: props.title.clone(),
        show_step_counter: props.show_step_counter.unwrap_or(true),
        action_sender,
    };
    let content = props
        .child_renderer
        .as_ref()
        .unwrap_or(&props.steps[snapshot.current_step_index])
        .render();

    element! {
        ContextProvider(value: Context::owned(context)) {
            #(vec![content])
        }
    }
    .into_any()
}
