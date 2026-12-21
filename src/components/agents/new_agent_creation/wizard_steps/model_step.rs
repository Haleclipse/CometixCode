//! Maps to: CC `components/agents/new-agent-creation/wizard-steps/ModelStep.tsx:1-42`.

use crate::components::agents::model_selector::ModelSelector;
use crate::components::agents::new_agent_creation::types::{string, update};
use crate::components::wizard::{WizardDialogLayout, use_wizard};
use iocraft::prelude::*;
use serde_json::json;

#[component]
pub fn ModelStep(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let wizard = use_wizard(&mut hooks);
    // CC `ModelStep.tsx:22-33`: the footer's Byline, its Esc hint a
    // ConfigurableShortcutHint.
    let back_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "confirm:no",
        crate::keybindings::types::ContextName::Confirmation,
        "Esc",
    );
    let initial = string(&wizard.wizard_data, "selectedModel");
    let complete = wizard.clone();
    let back = wizard.clone();
    element! {
        WizardDialogLayout(
            subtitle: Some("Select model".to_string()),
            footer_text: Some(format!("↑↓ to navigate · Enter to select · {back_shortcut} to go back")),
        ) {
            ModelSelector(
                initial_model: initial,
                on_complete: move |model| { complete.update_wizard_data(update("selectedModel", json!(model))); complete.go_next(); },
                on_cancel: move |_| back.go_back(),
            )
        }
    }
}
