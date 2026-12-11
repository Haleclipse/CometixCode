//! Maps to: CC `utils/bash/specs/srun.ts`.

use crate::utils::bash::registry::{
    ARGUMENT, Argument, CommandSpec, OptionName, SpecArgs, SpecOption,
};

pub static SPEC: CommandSpec = CommandSpec {
    name: "srun",
    description: Some("Run a command on SLURM cluster nodes"),
    subcommands: &[],
    args: SpecArgs::One(Argument {
        name: Some("command"),
        description: Some("Command to run on the cluster"),
        is_command: true,
        ..ARGUMENT
    }),
    options: Some(&[
        SpecOption {
            name: OptionName::Many(&["-n", "--ntasks"]),
            description: Some("Number of tasks"),
            args: SpecArgs::One(Argument {
                name: Some("count"),
                description: Some("Number of tasks to run"),
                ..ARGUMENT
            }),
            is_required: false,
        },
        SpecOption {
            name: OptionName::Many(&["-N", "--nodes"]),
            description: Some("Number of nodes"),
            args: SpecArgs::One(Argument {
                name: Some("count"),
                description: Some("Number of nodes to allocate"),
                ..ARGUMENT
            }),
            is_required: false,
        },
    ]),
};
