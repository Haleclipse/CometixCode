//! Maps to: CC `commands/chrome/index.ts`.

pub mod chrome;

/// Maps to: CC `commands/chrome/index.ts:4-11` default descriptor.
pub fn command() -> crate::commands::Command {
    crate::commands::Command::local_ui("chrome", "Claude in Chrome (Beta) settings")
        .availability(&[crate::commands::CommandAvailability::ClaudeAi])
        .enabled_when(|| !crate::bootstrap::state::get_is_non_interactive_session())
        .executable(crate::utils::process_user_input::process_slash_command::call_chrome)
}
