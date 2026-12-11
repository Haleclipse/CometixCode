//! Maps to: CC `utils/bash/specs/nohup.ts`.

use crate::utils::bash::registry::{ARGUMENT, Argument, CommandSpec, SpecArgs};

pub static SPEC: CommandSpec = CommandSpec {
    name: "nohup",
    description: Some("Run a command immune to hangups"),
    subcommands: &[],
    args: SpecArgs::One(Argument {
        name: Some("command"),
        description: Some("Command to run with nohup"),
        is_command: true,
        ..ARGUMENT
    }),
    options: None,
};
