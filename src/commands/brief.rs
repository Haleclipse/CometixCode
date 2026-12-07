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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::message::RenderableMessageKind;
    use crate::utils::messages::UserMessageCarrier as _;
    use crate::utils::process_user_input::process_slash_command::SlashCommandAction;
    use crate::utils::test_env::{
        EnvVarGuard, FeatureOverrideGuard, KairosActiveGuard, TEST_ENV_LOCK, UserMsgOptInGuard,
    };

    fn brief_only(context: &crate::tool::ToolUseContext) -> bool {
        context.get_app_state().is_brief_only
    }

    fn toggled_events() -> Vec<serde_json::Value> {
        crate::services::analytics::queued_events_for_test()
            .into_iter()
            .filter(|(name, _)| name == "tengu_brief_mode_toggled")
            .map(|(_, metadata)| metadata)
            .collect()
    }

    /// `/brief` run on `context`: its result and the `onDone` it carries.
    fn run(
        context: &crate::tool::ToolUseContext,
    ) -> (ProcessUserInputBaseResult, LocalCommandUiDone) {
        let command = Command::local_ui(NAME, DESCRIPTION);
        let result = call(&command, "", None, context, &[]);
        let Some(SlashCommandAction::LocalCommandUiDone { invocation, done }) =
            result.local_action.clone()
        else {
            panic!("/brief finishes through onDone");
        };
        assert_eq!(invocation.command_name, NAME);
        (result, done)
    }

    /// The rows the result shows: the system local-command rows, then one
    /// meta user row per meta message.
    fn row_kinds(result: &ProcessUserInputBaseResult) -> Vec<&'static str> {
        result
            .messages
            .iter()
            .map(|message| match &message.kind {
                RenderableMessageKind::System(_) => "system",
                RenderableMessageKind::User { message } if message.is_meta() => "meta",
                _ => "other",
            })
            .collect()
    }

    /// CC `:51-56` in the production build: KAIROS_BRIEF is on but
    /// `tengu_kairos_brief_config` defaults to `enable_slash_command: false`.
    #[test]
    fn the_production_build_does_not_enable_brief() {
        assert!(!is_enabled());
        let _config = FeatureOverrideGuard::set(FeatureFlag::KairosBriefConfig, true);
        assert!(is_enabled());
    }

    /// Without the brief build features the config is never read.
    #[test]
    fn brief_is_disabled_without_the_brief_build_features() {
        let _kairos = FeatureOverrideGuard::set(FeatureFlag::Kairos, false);
        let _brief = FeatureOverrideGuard::set(FeatureFlag::KairosBrief, false);
        let _config = FeatureOverrideGuard::set(FeatureFlag::KairosBriefConfig, true);
        assert!(!is_enabled());
    }

    /// KAIROS alone is the other arm of the build gate.
    #[test]
    fn kairos_alone_reads_the_brief_config() {
        let _kairos = FeatureOverrideGuard::set(FeatureFlag::Kairos, true);
        let _brief = FeatureOverrideGuard::set(FeatureFlag::KairosBrief, false);
        let _config = FeatureOverrideGuard::set(FeatureFlag::KairosBriefConfig, true);
        assert!(is_enabled());
    }

    /// CC `:67-80`: without the entitlement the on-transition is refused and
    /// logged as gated; nothing changes.
    #[test]
    fn turning_brief_on_needs_the_entitlement() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::unset("CLAUDE_CODE_BRIEF");
        let _opt_in = UserMsgOptInGuard::set(false);
        let context = crate::tool::ToolUseContext::default();
        let (result, done) = run(&context);
        assert_eq!(
            done.result.as_deref(),
            Some("Brief tool is not enabled for your account")
        );
        assert_eq!(done.display, Some(CommandResultDisplay::System));
        assert!(done.meta_messages.is_empty());
        assert_eq!(row_kinds(&result), ["system", "system"]);
        assert!(!result.should_query);
        assert!(!brief_only(&context));
        assert!(!crate::bootstrap::state::get_user_msg_opt_in());
        assert_eq!(
            toggled_events(),
            vec![serde_json::json!({"enabled": false, "gated": true, "source": "slash_command"})]
        );
    }

    /// Entitled through `CLAUDE_CODE_BRIEF`, with the opt-in off: `/brief`
    /// run twice on one context, on then off.
    fn toggle_on_and_off(
        context: &crate::tool::ToolUseContext,
    ) -> [(ProcessUserInputBaseResult, LocalCommandUiDone, bool, bool); 2] {
        [(), ()].map(|()| {
            let (result, done) = run(context);
            let opt_in = crate::bootstrap::state::get_user_msg_opt_in();
            (result, done, opt_in, brief_only(context))
        })
    }

    /// CC `:82-92`: entitled, `/brief` flips the opt-in and the view
    /// together; off is the mirror image.
    #[test]
    fn brief_toggles_the_view_and_the_opt_in_together() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        let _opt_in = UserMsgOptInGuard::set(false);
        let context = crate::tool::ToolUseContext::default();
        let [(_, _, on_opt_in, on_view), (_, _, off_opt_in, off_view)] =
            toggle_on_and_off(&context);
        assert!(on_opt_in);
        assert!(on_view);
        assert!(!off_opt_in);
        assert!(!off_view);
    }

    /// CC `:101-124`: each toggle tells the model in a system reminder, a
    /// meta row after the command's rows, and asks for no query.
    #[test]
    fn brief_tells_the_model_in_a_system_reminder() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        let _opt_in = UserMsgOptInGuard::set(false);
        let context = crate::tool::ToolUseContext::default();
        let [(on_result, on, ..), (_, off, ..)] = toggle_on_and_off(&context);
        assert_eq!(
            on.meta_messages,
            vec!["<system-reminder>\nBrief mode is now enabled. Use the SendUserMessage tool for all user-facing output — plain text outside it is hidden from the user's view.\n</system-reminder>".to_string()]
        );
        assert_eq!(
            off.meta_messages,
            vec!["<system-reminder>\nBrief mode is now disabled. The SendUserMessage tool is no longer available — reply with plain text.\n</system-reminder>".to_string()]
        );
        assert_eq!(row_kinds(&on_result), ["system", "system", "meta"]);
        assert!(!on_result.should_query);
    }

    /// CC `:94-99`: each toggle is logged, ungated.
    #[test]
    fn brief_logs_each_toggle() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        let _opt_in = UserMsgOptInGuard::set(false);
        let context = crate::tool::ToolUseContext::default();
        toggle_on_and_off(&context);
        assert_eq!(
            toggled_events(),
            vec![
                serde_json::json!({"enabled": true, "gated": false, "source": "slash_command"}),
                serde_json::json!({"enabled": false, "gated": false, "source": "slash_command"}),
            ]
        );
    }

    /// CC `:121-124`: the user sees the new mode as a system line.
    #[test]
    fn brief_reports_the_new_mode_to_the_user() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::set("CLAUDE_CODE_BRIEF", "1");
        let _opt_in = UserMsgOptInGuard::set(false);
        let context = crate::tool::ToolUseContext::default();
        let [(_, on, ..), (_, off, ..)] = toggle_on_and_off(&context);
        assert_eq!(on.display, Some(CommandResultDisplay::System));
        assert_eq!(on.result.as_deref(), Some("Brief-only mode enabled"));
        assert_eq!(off.display, Some(CommandResultDisplay::System));
        assert_eq!(off.result.as_deref(), Some("Brief-only mode disabled"));
    }

    /// Off needs no entitlement.
    #[test]
    fn turning_brief_off_needs_no_entitlement() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _env = EnvVarGuard::unset("CLAUDE_CODE_BRIEF");
        let _opt_in = UserMsgOptInGuard::set(true);
        let context = crate::tool::ToolUseContext::default();
        context.set_app_state(|state| state.is_brief_only = true);
        let (_, off) = run(&context);
        assert_eq!(off.result.as_deref(), Some("Brief-only mode disabled"));
        assert!(!brief_only(&context));
    }

    /// Under Kairos the tool never leaves the list: no reminder.
    #[test]
    fn kairos_needs_no_brief_reminder() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _kairos = KairosActiveGuard::set(true);
        let _opt_in = UserMsgOptInGuard::set(false);
        let context = crate::tool::ToolUseContext::default();
        let (result, on) = run(&context);
        assert_eq!(on.result.as_deref(), Some("Brief-only mode enabled"));
        assert!(on.meta_messages.is_empty());
        assert_eq!(row_kinds(&result), ["system", "system"]);
    }
}
