//! Maps to: CC `utils/bash/specs/timeout.ts`.

use crate::utils::bash::registry::{ARGUMENT, Argument, CommandSpec, SpecArgs};

pub static SPEC: CommandSpec = CommandSpec {
    name: "timeout",
    description: Some("Run a command with a time limit"),
    subcommands: &[],
    args: SpecArgs::Many(&[
        Argument {
            name: Some("duration"),
            description: Some("Duration to wait before timing out (e.g., 10, 5s, 2m)"),
            is_optional: false,
            ..ARGUMENT
        },
        Argument {
            name: Some("command"),
            description: Some("Command to run"),
            is_command: true,
            ..ARGUMENT
        },
    ]),
    options: None,
};
