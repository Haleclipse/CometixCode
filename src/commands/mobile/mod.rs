//! Maps to: CC `commands/mobile/index.ts`.

pub mod mobile;

/// Maps to: CC `commands/mobile/index.ts:3-9` default descriptor.
pub fn command() -> crate::commands::Command {
    crate::commands::Command::local_ui("mobile", "Show QR code to download the Claude mobile app")
        .aliases(&["ios", "android"])
        .executable(crate::utils::process_user_input::process_slash_command::call_mobile)
}
