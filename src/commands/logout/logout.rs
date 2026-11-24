//! Maps to CC `commands/logout/logout.tsx`.

use crate::commands::Command;
use crate::components::design_system::dialog::Dialog;
use crate::constants::oauth::OAuthCredentialSideEffectsUnavailable;
use crate::tool::ToolUseContext;
use crate::utils::process_user_input::ProcessUserInputBaseResult;
use crate::utils::process_user_input::process_slash_command::{
    LocalCommandUi, SlashCommandAction, SlashCommandInvocation,
};
use crate::utils::theme::Theme;
use iocraft::prelude::*;

/// Source-shaped local JSX dispatch. The actual cache/credential operation is
/// completed by the REPL-owned panel callback so its transcript and authVersion
/// update stay in one UI turn.
pub fn dispatch(
    command: &Command,
    args: &str,
    _uuid: Option<String>,
    _context: &ToolUseContext,
    _preceding_input_blocks: &[crate::types::message::UserContent],
) -> ProcessUserInputBaseResult {
    ProcessUserInputBaseResult {
        messages: Vec::new(),
        should_query: false,
        allowed_tools: None,
        local_action: Some(SlashCommandAction::OpenLocalCommandUi {
            command: LocalCommandUi::Logout {
                args: args.to_string(),
            },
            invocation: SlashCommandInvocation::new(command.name.as_ref(), args),
        }),
        query_source: crate::constants::query_source::QuerySource::Prompt,
        model: None,
        effort: None,
        result_text: None,
    }
}

/// Maps to CC `commands/logout/logout.tsx#performLogout`.
///
/// Source cache invalidations that have a concrete Rust owner are kept here;
/// secure-storage deletion is the final side-effect outlet and remains closed
/// unless the existing product gate is explicitly enabled.
pub fn perform_logout(clear_onboarding: bool) -> anyhow::Result<()> {
    let storage = crate::utils::secure_storage::get_secure_storage();
    if !crate::constants::oauth::OAUTH_CREDENTIAL_SIDE_EFFECTS_ENABLED {
        return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
    }
    storage.delete()?;
    clear_auth_related_caches();
    crate::utils::config::save_global_config(|config| {
        config.oauth_account = None;
        if clear_onboarding {
            config.has_completed_onboarding = Some(false);
        }
    })?;
    Ok(())
}

/// Maps to CC `commands/logout/logout.tsx#clearAuthRelatedCaches` for the
/// cache families that have a source-owned Rust implementation. Unsupported
/// Grove, remote-managed, policy-limit and trusted-device caches are left at
/// their existing owners until those services expose the corresponding clear
/// operation.
pub fn clear_auth_related_caches() {
    crate::utils::auth::clear_api_key_helper_cache();
    crate::utils::betas::clear_betas_caches();
    crate::utils::tool_schema_cache::clear_tool_schema_cache();
}

#[derive(Default, Props)]
pub struct LogoutCommandProps<'a> {
    pub on_done: HandlerMut<'a, crate::types::command::LocalCommandUiDone>,
    /// A `performLogout` throw rejects CC's `call`; the local-jsx `.catch`
    /// logs it and resolves with no rows (`processSlashCommand.tsx:843-855`).
    pub on_error: HandlerMut<'a, ()>,
}

/// Maps to CC `commands/logout/logout.tsx:77-89` `call`. CC never calls
/// onDone: it renders the success text and exits the process 200 ms later.
/// Cometix-specific deviation: process shutdown is not ported, so the success
/// text is reported as a system result instead and the panel does not stay
/// mounted; while the OAuth side-effect gate is closed, its refusal is
/// reported the same way. Either way the outcome is known on the first
/// render, so the dialog never waits for a key.
#[component]
pub fn LogoutCommand<'a>(
    props: &mut LogoutCommandProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<Theme>();
    let mut started = hooks.use_state(|| false);
    let mut result = hooks.use_state(|| Option::<String>::None);
    let mut failed = hooks.use_state(|| false);
    if !started.get() {
        started.set(true);
        match perform_logout(true) {
            Ok(()) => result.set(Some(
                "Successfully logged out from your Anthropic account.".to_string(),
            )),
            Err(error) if error.is::<OAuthCredentialSideEffectsUnavailable>() => {
                result.set(Some(format!("Logout unavailable: {error}")))
            }
            Err(error) => {
                crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
                failed.set(true);
            }
        }
    }
    if failed.get() {
        failed.set(false);
        (props.on_error)(());
    }
    let output = result.read().clone();
    if let Some(output) = output {
        result.set(None);
        (props.on_done)(crate::types::command::LocalCommandUiDone {
            result: Some(output),
            display: Some(crate::types::command::CommandResultDisplay::System),
            ..Default::default()
        });
    }
    element! {
        Dialog(
            title: "Logout".to_string(),
            color: Some(theme.permission),
        ) {
            Text(content: "Signing out from your Anthropic account…".to_string(), wrap: TextWrap::Wrap)
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn perform_logout_stays_closed_before_any_credential_mutation() {
        assert!(!crate::constants::oauth::OAUTH_CREDENTIAL_SIDE_EFFECTS_ENABLED);
        let error = super::perform_logout(true).expect_err("logout gate must be closed");
        assert!(
            error
                .downcast_ref::<crate::constants::oauth::OAuthCredentialSideEffectsUnavailable>()
                .is_some()
        );
    }
}
