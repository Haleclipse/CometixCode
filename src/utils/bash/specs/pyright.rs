//! Maps to: CC `utils/bash/specs/pyright.ts`.

use crate::utils::bash::registry::{
    ARGUMENT, Argument, CommandSpec, OptionName, SpecArgs, SpecOption,
};

/// An option of pyright's, its value named `value` when it takes one.
const fn option(
    name: OptionName,
    description: &'static str,
    value: Option<&'static str>,
) -> SpecOption {
    SpecOption {
        name,
        description: Some(description),
        args: match value {
            Some(value) => SpecArgs::One(Argument {
                name: Some(value),
                ..ARGUMENT
            }),
            None => SpecArgs::None,
        },
        is_required: false,
    }
}

pub static SPEC: CommandSpec = CommandSpec {
    name: "pyright",
    description: Some("Type checker for Python"),
    subcommands: &[],
    args: SpecArgs::One(Argument {
        name: Some("files"),
        description: Some("Specify files or directories to analyze (overrides config file)"),
        is_variadic: true,
        is_optional: true,
        ..ARGUMENT
    }),
    options: Some(&[
        option(
            OptionName::Many(&["--help", "-h"]),
            "Show help message",
            None,
        ),
        option(
            OptionName::One("--version"),
            "Print pyright version and exit",
            None,
        ),
        option(
            OptionName::Many(&["--watch", "-w"]),
            "Continue to run and watch for changes",
            None,
        ),
        option(
            OptionName::Many(&["--project", "-p"]),
            "Use the configuration file at this location",
            Some("FILE OR DIRECTORY"),
        ),
        option(
            OptionName::One("-"),
            "Read file or directory list from stdin",
            None,
        ),
        option(
            OptionName::One("--createstub"),
            "Create type stub file(s) for import",
            Some("IMPORT"),
        ),
        option(
            OptionName::Many(&["--typeshedpath", "-t"]),
            "Use typeshed type stubs at this location",
            Some("DIRECTORY"),
        ),
        option(
            OptionName::One("--verifytypes"),
            "Verify completeness of types in py.typed package",
            Some("IMPORT"),
        ),
        option(
            OptionName::One("--ignoreexternal"),
            "Ignore external imports for --verifytypes",
            None,
        ),
        option(
            OptionName::One("--pythonpath"),
            "Path to the Python interpreter",
            Some("FILE"),
        ),
        option(
            OptionName::One("--pythonplatform"),
            "Analyze for platform",
            Some("PLATFORM"),
        ),
        option(
            OptionName::One("--pythonversion"),
            "Analyze for Python version",
            Some("VERSION"),
        ),
        option(
            OptionName::Many(&["--venvpath", "-v"]),
            "Directory that contains virtual environments",
            Some("DIRECTORY"),
        ),
        option(
            OptionName::One("--outputjson"),
            "Output results in JSON format",
            None,
        ),
        option(
            OptionName::One("--verbose"),
            "Emit verbose diagnostics",
            None,
        ),
        option(
            OptionName::One("--stats"),
            "Print detailed performance stats",
            None,
        ),
        option(
            OptionName::One("--dependencies"),
            "Emit import dependency information",
            None,
        ),
        option(
            OptionName::One("--level"),
            "Minimum diagnostic level",
            Some("LEVEL"),
        ),
        option(
            OptionName::One("--skipunannotated"),
            "Skip type analysis of unannotated functions",
            None,
        ),
        option(
            OptionName::One("--warnings"),
            "Use exit code of 1 if warnings are reported",
            None,
        ),
        SpecOption {
            name: OptionName::One("--threads"),
            description: Some("Use up to N threads to parallelize type checking"),
            args: SpecArgs::One(Argument {
                name: Some("N"),
                is_optional: true,
                ..ARGUMENT
            }),
            is_required: false,
        },
    ]),
};
