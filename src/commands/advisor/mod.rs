//! Maps to: CC `commands/advisor.ts`.

pub mod advisor;

/// Descriptor and deferred local-call transport for `/advisor`.
pub fn command() -> crate::commands::Command {
    crate::commands::Command::local("advisor", "Configure the advisor model")
        .argument_hint("[<model>|off]")
        .enabled_when(crate::utils::advisor::can_user_configure_advisor)
        .hidden_when(|| !crate::utils::advisor::can_user_configure_advisor())
        .supports_non_interactive()
        .executable(advisor::dispatch)
}
