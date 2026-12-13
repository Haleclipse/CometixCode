//! Maps to: CC `commands/brief.ts` (complete file): `/brief`, the slash
//! toggle of the brief-only view.

use crate::commands::Command;
use crate::types::command::{CommandResultDisplay, LocalCommandUiDone};
use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
use crate::utils::process_user_input::ProcessUserInputBaseResult;
use crate::utils::process_user_input::process_slash_command::{
    SlashCommandInvocation, local_command_ui_done_messages,
};

pub const NAME: &str = "brief";
pub const DESCRIPTION: &str = "Toggle brief-only mode";

/// Maps to CC `isEnabled` (`:51-56`). `getBriefConfig().enable_slash_command`
/// (`:20-45`) is GrowthBook `tengu_kairos_brief_config`, whose default — also
/// what a malformed value falls back to — is `false`.
pub fn is_enabled() -> bool {
    if feature_enabled(FeatureFlag::Kairos) || feature_enabled(FeatureFlag::KairosBrief) {
        return feature_enabled(FeatureFlag::KairosBriefConfig);
    }
    false
}

/// Maps to CC `call` (`:60-126`).
pub fn call(
    command: &Command,
    args: &str,
    uuid: Option<String>,
    context: &crate::tool::ToolUseContext,
    _preceding_input_blocks: &[crate::types::message::UserContent],
) -> ProcessUserInputBaseResult {
    let invocation = SlashCommandInvocation::new(command.name.as_ref(), args);
    let on_done = move |done| local_command_ui_done_messages(uuid, invocation, done);
    let current = context.get_app_state().is_brief_only;
    let new_state = !current;

    // Entitlement gates only the on-transition — off is always allowed, so a
    // user whose gate flipped mid-session is not stuck.
    if new_state && !crate::tools::brief_tool::is_brief_entitled() {
        crate::services::analytics::log_event(
            "tengu_brief_mode_toggled",
            serde_json::json!({
                "enabled": false,
                "gated": true,
                "source": "slash_command",
            }),
        );
        return on_done(LocalCommandUiDone {
            result: Some("Brief tool is not enabled for your account".to_string()),
            display: Some(CommandResultDisplay::System),
            ..Default::default()
        });
    }

    // Two-way: the opt-in tracks the view, so the tool is available exactly
    // when brief mode is on.
    crate::bootstrap::state::set_user_msg_opt_in(new_state);
    context.set_app_state_decided(|prev| {
        use crate::state::store::UpdateDecision;
        if prev.is_brief_only == new_state {
            return UpdateDecision::Same(());
        }
        let mut next = (**prev).clone();
        next.is_brief_only = new_state;
        UpdateDecision::Replace {
            next: std::sync::Arc::new(next),
            result: (),
        }
    });
    crate::services::analytics::log_event(
        "tengu_brief_mode_toggled",
        serde_json::json!({
            "enabled": new_state,
            "gated": false,
            "source": "slash_command",
        }),
    );

    // An explicit reminder makes the transition unambiguous to the model;
    // none under Kairos, whose tool never leaves the list and whose system
    // prompt already mandates it.
    let brief_tool_name = crate::tools::brief_tool::prompt::BRIEF_TOOL_NAME;
    let meta_messages = if crate::bootstrap::state::get_kairos_active() {
        Vec::new()
    } else {
        let reminder = if new_state {
            format!(
                "Brief mode is now enabled. Use the {brief_tool_name} tool for all user-facing output — plain text outside it is hidden from the user's view."
            )
        } else {
            format!(
                "Brief mode is now disabled. The {brief_tool_name} tool is no longer available — reply with plain text."
            )
        };
        vec![format!("<system-reminder>\n{reminder}\n</system-reminder>")]
    };

    on_done(LocalCommandUiDone {
        result: Some(
            if new_state {
                "Brief-only mode enabled"
            } else {
                "Brief-only mode disabled"
            }
            .to_string(),
        ),
        display: Some(CommandResultDisplay::System),
        meta_messages,
        ..Default::default()
    })
}
