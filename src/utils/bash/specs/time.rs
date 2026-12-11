//! Maps to: CC `utils/bash/specs/time.ts`.

use crate::utils::bash::registry::{ARGUMENT, Argument, CommandSpec, SpecArgs};

pub static SPEC: CommandSpec = CommandSpec {
    name: "time",
    description: Some("Time a command"),
    subcommands: &[],
    args: SpecArgs::One(Argument {
        name: Some("command"),
        description: Some("Command to time"),
        is_command: true,
        ..ARGUMENT
    }),
    options: None,
};
