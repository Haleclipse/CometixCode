//! Maps to: CC `components/agents/new-agent-creation/wizard-steps/LocationStep.tsx:1-55`.

use super::choice::WizardChoice;
use crate::components::agents::new_agent_creation::types::update;
use crate::components::custom_select::SelectOptionData;
use crate::components::wizard::{WizardDialogLayout, use_wizard};
use iocraft::prelude::*;
use serde_json::json;

#[component]
pub fn LocationStep(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let wizard = use_wizard(&mut hooks);
    // CC `LocationStep.tsx:29-40`: the footer's Byline, its Esc hint a
    // ConfigurableShortcutHint.
    let cancel_shortcut = crate::keybindings::use_shortcut_display::use_shortcut_display(
        &mut hooks,
        "confirm:no",
        crate::keybindings::types::ContextName::Confirmation,
        "Esc",
    );
    let next = wizard.clone();
    let cancel = wizard.clone();
    element! {
        WizardDialogLayout(
            subtitle: Some("Choose location".to_string()),
            footer_text: Some(format!("↑↓ to navigate · Enter to select · {cancel_shortcut} to cancel")),
        ) {
            WizardChoice(
                options: vec![
                    SelectOptionData { label: "Project (.claude/agents/)".to_string(), value: "projectSettings".to_string(), ..Default::default() },
                    SelectOptionData { label: "Personal (~/.claude/agents/)".to_string(), value: "userSettings".to_string(), ..Default::default() },
                ],
                on_select: move |value| { next.update_wizard_data(update("location", json!(value))); next.go_next(); },
                on_cancel: move |_| cancel.cancel(),
            )
        }
    }
}
