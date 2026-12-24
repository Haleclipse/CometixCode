//! Maps to: CC `cli/exit.ts`, the exit helpers of the subcommand handlers.
//! A handler returns what these give and the dispatcher ends the process.

use crate::utils::process_env::JsTruthy;

/// Maps to: CC `cliError`: the message on stderr, exit code 1.
pub fn cli_error(message: Option<&str>) -> i32 {
    if let Some(message) = message.truthy() {
        eprintln!("{message}");
    }
    1
}

/// Maps to: CC `cliOk`: the message on stdout, exit code 0.
pub fn cli_ok(message: Option<&str>) -> i32 {
    if let Some(message) = message.truthy() {
        println!("{message}");
    }
    0
}
