//! Maps to: CC `utils/shell/specPrefix.ts`: how far into a command's
//! arguments a permission prefix reaches, walking its fig-style spec
//! (`utils/bash/registry.rs`). Pure over (name, arguments, spec); the
//! PowerShell extractor (`utils/powershell/static_prefix.rs`) uses it.

use crate::utils::bash::registry::CommandSpec;
use crate::utils::bash::shell_quote::is_object_prototype_key;

const URL_PROTOCOLS: [&str; 3] = ["http://", "https://", "ftp://"];

/// Maps to: `DEPTH_RULES` (`:21-34`): depths for commands whose fig specs
/// are not there at runtime (all of them; see `registry.rs`).
pub const DEPTH_RULES: [(&str, usize); 11] = [
    ("rg", 2),
    ("pre-commit", 2),
    ("gcloud", 4),
    ("gcloud compute", 6),
    ("gcloud beta", 6),
    ("aws", 4),
    ("az", 4),
    ("kubectl", 3),
    ("docker", 3),
    ("dotnet", 3),
    ("git push", 2),
];

/// `DEPTH_RULES[key]`, read off a plain object: a key every object inherits
/// (`constructor`, `__proto__`; the callers' keys are lower-cased, which
/// leaves no other) gives a function or an object. That is truthy, and as a
/// depth `parts.length >= maxDepth` compares it as `NaN`, false for every
/// count: nothing caps the prefix, `usize::MAX` here.
pub fn depth_rule(key: &str) -> Option<usize> {
    DEPTH_RULES
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, depth)| *depth)
        .or_else(|| is_object_prototype_key(key).then_some(usize::MAX))
}

/// Maps to: `isKnownSubcommand` (`:38-48`), case-insensitive.
fn is_known_subcommand(arg: &str, spec: Option<&CommandSpec>) -> bool {
    let Some(spec) = spec.filter(|spec| !spec.subcommands.is_empty()) else {
        return false;
    };
    let arg_lower = arg.to_lowercase();
    spec.subcommands
        .iter()
        .any(|sub| sub.name.to_lowercase() == arg_lower)
}

/// The spec's option named `flag`.
fn find_option<'a>(
    spec: Option<&'a CommandSpec>,
    flag: &str,
) -> Option<&'a crate::utils::bash::registry::SpecOption> {
    spec?
        .options?
        .iter()
        .find(|option| option.name.matches(flag))
}

/// Maps to: `flagTakesArg` (`:50-68`).
fn flag_takes_arg(flag: &str, next_arg: Option<&str>, spec: Option<&CommandSpec>) -> bool {
    if spec.is_some_and(|spec| spec.options.is_some())
        && let Some(option) = find_option(spec, flag)
    {
        return option.args.is_some();
    }
    // Heuristic: a next argument that is no flag and no known subcommand is
    // the flag's value.
    if spec.is_some_and(|spec| !spec.subcommands.is_empty())
        && let Some(next_arg) = next_arg.filter(|next| !next.is_empty() && !next.starts_with('-'))
    {
        return !is_known_subcommand(next_arg, spec);
    }
    false
}

/// Maps to: `findFirstSubcommand` (`:70-86`): skips flags and their values.
fn find_first_subcommand<'a>(args: &'a [String], spec: Option<&CommandSpec>) -> Option<&'a str> {
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        if arg.is_empty() {
            index += 1;
            continue;
        }
        if arg.starts_with('-') {
            if flag_takes_arg(arg, args.get(index + 1).map(String::as_str), spec) {
                index += 1;
            }
            index += 1;
            continue;
        }
        if !spec.is_some_and(|spec| !spec.subcommands.is_empty()) {
            return Some(arg);
        }
        if is_known_subcommand(arg, spec) {
            return Some(arg);
        }
        index += 1;
    }
    None
}

/// Maps to: `buildPrefix` (`:88-137`): the command, then its arguments up
/// to the depth `calculateDepth` gives, stopping at flags (past global ones
/// before a subcommand), files and URLs.
pub fn build_prefix(command: &str, args: &[String], spec: Option<&CommandSpec>) -> String {
    let max_depth = calculate_depth(command, args, spec);
    let mut parts = vec![command.to_string()];
    let has_subcommands = spec.is_some_and(|spec| !spec.subcommands.is_empty());
    let mut found_subcommand = false;

    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        if arg.is_empty() || parts.len() >= max_depth {
            break;
        }

        if arg.starts_with('-') {
            // `python -c` stops after `-c`.
            if arg == "-c" && ["python", "python3"].contains(&command.to_lowercase().as_str()) {
                break;
            }
            // A flag whose value is a command or a module is part of the
            // prefix.
            if spec.is_some_and(|spec| spec.options.is_some())
                && find_option(spec, arg).is_some_and(|option| {
                    option
                        .args
                        .as_slice()
                        .iter()
                        .any(|value| value.is_command || value.is_module)
                })
            {
                parts.push(arg.to_string());
                index += 1;
                continue;
            }
            // A command with subcommands skips its global flags to find the
            // subcommand.
            if has_subcommands && !found_subcommand {
                if flag_takes_arg(arg, args.get(index + 1).map(String::as_str), spec) {
                    index += 1;
                }
                index += 1;
                continue;
            }
            break;
        }

        if should_stop_at_arg(arg, &args[..index], spec) {
            break;
        }
        if has_subcommands && !found_subcommand {
            found_subcommand = is_known_subcommand(arg, spec);
        }
        parts.push(arg.to_string());
        index += 1;
    }

    parts.join(" ")
}

/// Maps to: `calculateDepth` (`:139-209`).
fn calculate_depth(command: &str, args: &[String], spec: Option<&CommandSpec>) -> usize {
    let first_subcommand = find_first_subcommand(args, spec);
    let command_lower = command.to_lowercase();
    let key = match first_subcommand {
        Some(first) => format!("{command_lower} {}", first.to_lowercase()),
        None => command_lower.clone(),
    };
    if let Some(depth) = depth_rule(&key) {
        return depth;
    }
    if let Some(depth) = depth_rule(&command_lower) {
        return depth;
    }
    let Some(spec) = spec else {
        return 2;
    };

    if spec.options.is_some() && args.iter().any(|arg| arg.starts_with('-')) {
        for arg in args {
            if !arg.starts_with('-') {
                continue;
            }
            if find_option(Some(spec), arg).is_some_and(|option| {
                option
                    .args
                    .as_slice()
                    .iter()
                    .any(|value| value.is_command || value.is_module)
            }) {
                return 3;
            }
        }
    }

    if let Some(first) = first_subcommand
        && !spec.subcommands.is_empty()
    {
        let first_lower = first.to_lowercase();
        if let Some(subcommand) = spec
            .subcommands
            .iter()
            .find(|sub| sub.name.to_lowercase() == first_lower)
        {
            if subcommand.args.is_some() {
                let sub_args = subcommand.args.as_slice();
                if sub_args.iter().any(|arg| arg.is_command) {
                    return 3;
                }
                if sub_args.iter().any(|arg| arg.is_variadic) {
                    return 2;
                }
            }
            if !subcommand.subcommands.is_empty() {
                return 4;
            }
            // A leaf subcommand declaring no arguments: the next word is
            // transient (a SHA, a ref).
            if !subcommand.args.is_some() {
                return 2;
            }
            return 3;
        }
    }

    if spec.args.is_some() {
        let args_array = spec.args.as_slice();
        if let Some(command_index) = args_array.iter().position(|arg| arg.is_command) {
            return match &spec.args {
                crate::utils::bash::registry::SpecArgs::One(arg) if arg.is_command => 2,
                _ => (2 + command_index).min(3),
            };
        }
        if spec.subcommands.is_empty() {
            if args_array.iter().any(|arg| arg.is_variadic) {
                return 1;
            }
            if args_array.first().is_some_and(|arg| !arg.is_optional) {
                return 2;
            }
        }
    }

    if spec.args.as_slice().iter().any(|arg| arg.is_dangerous) {
        3
    } else {
        2
    }
}

/// Maps to: `shouldStopAtArg` (`:211-241`): a file or a URL ends the
/// prefix, but for a module named after `-m`.
fn should_stop_at_arg(arg: &str, args: &[String], spec: Option<&CommandSpec>) -> bool {
    if arg.starts_with('-') {
        return true;
    }
    // `lastIndexOf('.')`: the dot is one byte, so byte positions compare as
    // UTF-16 ones do here.
    let has_extension = arg
        .rfind('.')
        .is_some_and(|dot| dot > 0 && dot < arg.len() - 1 && !arg[dot + 1..].contains(':'));
    let has_file = arg.contains('/') || has_extension;
    let has_url = URL_PROTOCOLS
        .iter()
        .any(|protocol| arg.starts_with(protocol));
    if !has_file && !has_url {
        return false;
    }
    if spec.is_some_and(|spec| spec.options.is_some())
        && args.last().is_some_and(|last| last == "-m")
        && find_option(spec, "-m")
            .is_some_and(|option| option.args.as_slice().iter().any(|value| value.is_module))
    {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::bash::registry::{
        Argument, OptionName, SpecArgs, SpecOption, get_command_spec,
    };
    use serde_json::Value;

    fn records(kind: &str) -> Vec<Value> {
        include_str!("../../../tests/fixtures/oracles/static-prefix-2.1.88/cases.jsonl")
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|record| record["kind"] == kind)
            .collect()
    }

    fn args(record: &Value) -> Vec<String> {
        record["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_str().unwrap().to_string())
            .collect()
    }

    fn leak_str(value: &Value) -> &'static str {
        Box::leak(value.as_str().unwrap().to_string().into_boxed_str())
    }

    fn argument(value: &Value) -> Argument {
        let flag = |key: &str| value[key].as_bool().unwrap_or(false);
        Argument {
            name: value.get("name").map(leak_str),
            description: None,
            is_dangerous: flag("isDangerous"),
            is_variadic: flag("isVariadic"),
            is_optional: flag("isOptional"),
            is_command: flag("isCommand"),
            is_module: flag("isModule"),
            is_script: flag("isScript"),
        }
    }

    fn spec_args(value: &Value) -> SpecArgs {
        match value {
            Value::Null => SpecArgs::None,
            Value::Array(arguments) => SpecArgs::Many(Box::leak(
                arguments
                    .iter()
                    .map(argument)
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
            )),
            argument_value => SpecArgs::One(argument(argument_value)),
        }
    }

    /// The JSON of a spec the oracle walked, as the `CommandSpec` it is.
    fn spec(value: &Value) -> CommandSpec {
        let subcommands = value["subcommands"]
            .as_array()
            .map(|subcommands| subcommands.iter().map(spec).collect::<Vec<_>>())
            .unwrap_or_default();
        let options = value["options"].as_array().map(|options| {
            let options = options
                .iter()
                .map(|option| SpecOption {
                    name: match &option["name"] {
                        Value::Array(names) => OptionName::Many(Box::leak(
                            names
                                .iter()
                                .map(leak_str)
                                .collect::<Vec<_>>()
                                .into_boxed_slice(),
                        )),
                        name => OptionName::One(leak_str(name)),
                    },
                    description: None,
                    args: spec_args(&option["args"]),
                    is_required: false,
                })
                .collect::<Vec<_>>();
            &*Box::leak(options.into_boxed_slice())
        });
        CommandSpec {
            name: leak_str(&value["name"]),
            description: None,
            subcommands: Box::leak(subcommands.into_boxed_slice()),
            args: spec_args(&value["args"]),
            options,
        }
    }

    /// CC's own `buildPrefix` over `getCommandSpec(command.toLowerCase())`
    /// (`r6a_static_prefix_oracle.mjs`): the depth rules (keys lower-cased,
    /// inherited ones uncapped), CC's seven specs (the only ones found),
    /// flags, `python -c`, files and URLs.
    #[test]
    fn a_prefix_is_built_as_official() {
        let records = records("build");
        assert_eq!(records.len(), 61);
        for record in &records {
            let command = record["command"].as_str().unwrap();
            let spec = get_command_spec(&command.to_lowercase());
            assert_eq!(
                spec.is_some(),
                record["spec"].as_bool().unwrap(),
                "{record}"
            );
            assert_eq!(
                build_prefix(command, &args(record), spec),
                record["prefix"].as_str().unwrap(),
                "{record}"
            );
        }
    }

    /// CC's own `buildPrefix` over specs shaped as none of its seven are:
    /// subcommands (known, nested, variadic, a command argument, none),
    /// global flags with and without values, a flag taking a command or a
    /// module, `-m` before a path, positional command arguments, a dangerous
    /// argument, DEPTH_RULES ahead of the spec.
    #[test]
    fn a_prefix_is_built_as_official_over_any_spec() {
        let records = records("synthetic");
        assert_eq!(records.len(), 35);
        for record in &records {
            let spec = spec(&record["spec"]);
            assert_eq!(
                build_prefix(
                    record["command"].as_str().unwrap(),
                    &args(record),
                    Some(&spec)
                ),
                record["prefix"].as_str().unwrap(),
                "{} {}",
                record["command"],
                record["args"]
            );
        }
    }
}
