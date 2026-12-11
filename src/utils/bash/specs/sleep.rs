//! Maps to: CC `utils/bash/specs/sleep.ts`.

use crate::utils::bash::registry::{ARGUMENT, Argument, CommandSpec, SpecArgs};

pub static SPEC: CommandSpec = CommandSpec {
    name: "sleep",
    description: Some("Delay for a specified amount of time"),
    subcommands: &[],
    args: SpecArgs::One(Argument {
        name: Some("duration"),
        description: Some("Duration to sleep (seconds or with suffix like 5s, 2m, 1h)"),
        is_optional: false,
        ..ARGUMENT
    }),
    options: None,
};
