//! Maps to: CC `commands/cost/index.ts`.

pub mod cost;

/// Maps to: CC `commands/cost/index.ts:8-21` default descriptor.
pub fn command() -> crate::commands::Command {
    crate::commands::Command::local(
        "cost",
        "Show the total cost and duration of the current session",
    )
    .hidden_when(is_hidden)
    .supports_non_interactive()
    .executable(cost::call)
}

/// `get isHidden()` (`:12-18`): hidden for Claude.ai subscribers, except ants,
/// who see cost breakdowns.
fn is_hidden() -> bool {
    !super::is_internal_build() && crate::utils::auth::is_claude_ai_subscriber()
}
