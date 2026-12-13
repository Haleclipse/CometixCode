//! Maps to CC `commands/logout/index.ts` and `commands/logout/logout.tsx`.

pub mod logout;

/// Maps to CC `commands/logout/index.ts`.
pub fn command() -> crate::commands::Command {
    crate::commands::Command::local_ui("logout", "Sign out from your Anthropic account")
        .executable(crate::commands::logout::logout::dispatch)
}
