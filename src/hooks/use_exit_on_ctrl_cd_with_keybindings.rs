//! Maps to: CC `hooks/useExitOnCtrlCDWithKeybindings.ts`.
//!
//! CC's file exists only to hand `useKeybindings` to `useExitOnCtrlCD`
//! (`:6-11`); the Rust [`use_exit_on_ctrl_cd`] calls it itself, so this is
//! the same call with CC's argument order.

use super::use_exit_on_ctrl_cd::use_exit_on_ctrl_cd;
pub use super::use_exit_on_ctrl_cd::{ExitHandler, ExitState};
use iocraft::prelude::*;

/// Maps to: CC `hooks/useExitOnCtrlCDWithKeybindings.ts:18-24`
/// `useExitOnCtrlCDWithKeybindings(onExit?, onInterrupt?, isActive?)`, with
/// `onInterrupt` not ported (no caller passes it) and `isActive` explicit.
pub fn use_exit_on_ctrl_cd_with_keybindings(
    hooks: &mut Hooks,
    on_exit: Option<ExitHandler>,
    is_active: bool,
) -> ExitState {
    use_exit_on_ctrl_cd(hooks, on_exit, is_active)
}
