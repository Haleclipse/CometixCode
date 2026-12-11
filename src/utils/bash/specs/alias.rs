//! Maps to: CC `utils/bash/specs/alias.ts`.

use crate::utils::bash::registry::{ARGUMENT, Argument, CommandSpec, SpecArgs};

pub static SPEC: CommandSpec = CommandSpec {
    name: "alias",
    description: Some("Create or list command aliases"),
    subcommands: &[],
    args: SpecArgs::One(Argument {
        name: Some("definition"),
        description: Some("Alias definition in the form name=value"),
        is_optional: true,
        is_variadic: true,
        ..ARGUMENT
    }),
    options: None,
};
