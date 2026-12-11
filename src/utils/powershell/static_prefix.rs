//! Maps to: CC `utils/powershell/staticPrefix.ts`: the best-guess prefix
//! the permission dialog offers in "Yes, and don't ask again for: ___",
//! from the PowerShell parse. A cmdlet's prefix is its name; an external
//! command's is what `shell/specPrefix.ts`'s spec walker makes of its
//! arguments, checked word by word against them.

use crate::utils::bash::registry::get_command_spec;
use crate::utils::powershell::dangerous_cmdlets::NEVER_SUGGEST;
use crate::utils::powershell::parser::{
    CommandElementType, CommandNameType, ParsedCommandElement, PipelineElementType,
    get_all_commands, parse_powershell_command,
};
use crate::utils::shell::spec_prefix::{build_prefix, depth_rule};

/// Maps to: `extractPrefixFromElement` (`:30-156`): `None` for a command no
/// rule should be suggested for — a path-like invocation, a shell or eval
/// cmdlet, a dynamic name or argument — or one whose prefix would not be
/// what the user approved.
fn extract_prefix_from_element(cmd: &ParsedCommandElement) -> Option<String> {
    // A name with path characters runs a file, not a named command.
    if cmd.name_type == Some(CommandNameType::Application) {
        return None;
    }
    let name = cmd.name.as_str();
    if name.is_empty() {
        return None;
    }
    if NEVER_SUGGEST.contains(name.to_lowercase().as_str()) {
        return None;
    }
    // A cmdlet (Verb-Noun) has no subcommands: its name is the prefix.
    if cmd.name_type == Some(CommandNameType::Cmdlet) {
        return Some(name.to_string());
    }

    // An external command: a literal name, and arguments that are all
    // literals or parameters, or the prefix would embed `$foo` / `$(...)`.
    let element_types = cmd.element_types.as_deref().unwrap_or_default();
    if element_types.first() != Some(&CommandElementType::StringConstant) {
        return None;
    }
    for index in 0..cmd.args.len() {
        if !matches!(
            element_types.get(index + 1),
            Some(CommandElementType::StringConstant | CommandElementType::Parameter)
        ) {
            return None;
        }
    }

    // The spec is looked up lower-cased: PowerShell is case-insensitive.
    let name_lower = name.to_lowercase();
    let spec = get_command_spec(&name_lower);
    let prefix = build_prefix(name, &cmd.args, spec);

    // Word integrity, positional: each prefix word past the name must be
    // the next non-flag argument, or `buildPrefix` split an argument
    // (`git 'push origin'`). Flags are skipped, with their value when the
    // spec says the flag takes one; a backslash makes a dead rule.
    let mut arg_index = 0;
    for word in prefix.split(' ').skip(1) {
        if word.contains('\\') {
            return None;
        }
        while arg_index < cmd.args.len() {
            let arg = cmd.args[arg_index].as_str();
            if arg == word {
                break;
            }
            if arg.starts_with('-') {
                arg_index += 1;
                if let Some(options) = spec.and_then(|spec| spec.options)
                    && arg_index < cmd.args.len()
                    && cmd.args[arg_index] != word
                    && !cmd.args[arg_index].starts_with('-')
                {
                    let flag_lower = arg.to_lowercase();
                    if options
                        .iter()
                        .find(|option| option.name.matches(&flag_lower))
                        .is_some_and(|option| option.args.is_some())
                    {
                        arg_index += 1;
                    }
                }
                continue;
            }
            // A positional argument that is not the expected word: split.
            return None;
        }
        if arg_index >= cmd.args.len() {
            return None;
        }
        arg_index += 1;
    }

    // A bare root of a command with subcommands is too broad (`git` would
    // allow `git push --force`).
    if !prefix.contains(' ')
        && (spec.is_some_and(|spec| !spec.subcommands.is_empty())
            || depth_rule(&name_lower).is_some())
    {
        return None;
    }
    Some(prefix)
}

/// Maps to: `getCommandPrefixStatic` (`:166-186`): the prefix of the first
/// command (`CommandAst`) — `None` when the command does not parse,
/// `Some(None)` when nothing safe can be suggested.
pub fn get_command_prefix_static(command: &str) -> Option<Option<String>> {
    let parsed = parse_powershell_command(command);
    if !parsed.valid {
        return None;
    }
    let first = get_all_commands(&parsed)
        .into_iter()
        .find(|cmd| cmd.element_type == Some(PipelineElementType::CommandAst));
    Some(first.and_then(extract_prefix_from_element))
}

/// Maps to: `getCompoundCommandPrefixesStatic` (`:204-284`): one prefix per
/// command, those `exclude_subcommand` takes out skipped, the prefixes of a
/// root collapsed to their word-aligned common prefix — dropped when that
/// leaves a bare root with subcommands.
pub fn get_compound_command_prefixes_static(
    command: &str,
    exclude_subcommand: Option<&dyn Fn(&ParsedCommandElement) -> bool>,
) -> Vec<String> {
    let parsed = parse_powershell_command(command);
    if !parsed.valid {
        return Vec::new();
    }
    let commands = get_all_commands(&parsed)
        .into_iter()
        .filter(|cmd| cmd.element_type == Some(PipelineElementType::CommandAst))
        .collect::<Vec<_>>();

    // A single command: nothing to collapse.
    if commands.len() <= 1 {
        return commands
            .first()
            .and_then(|cmd| extract_prefix_from_element(cmd))
            .into_iter()
            .collect();
    }

    let prefixes = commands
        .into_iter()
        .filter(|cmd| !exclude_subcommand.is_some_and(|exclude| exclude(cmd)))
        .filter_map(extract_prefix_from_element)
        .collect::<Vec<_>>();
    if prefixes.is_empty() {
        return Vec::new();
    }

    // Grouped by root, case-insensitively, in first-seen order (a JS `Map`).
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for prefix in prefixes {
        let key = prefix.split(' ').next().unwrap_or_default().to_lowercase();
        match groups.iter_mut().find(|(root, _)| *root == key) {
            Some((_, group)) => group.push(prefix),
            None => groups.push((key, vec![prefix])),
        }
    }

    let mut collapsed = Vec::new();
    for (root_lower, group) in groups {
        let lcp = word_aligned_lcp(&group);
        let lcp_word_count = if lcp.is_empty() {
            0
        } else {
            crate::utils::string_utils::count_char_in_string(&lcp, " ", 0) + 1
        };
        if lcp_word_count <= 1 {
            let root_spec = get_command_spec(&root_lower);
            if root_spec.is_some_and(|spec| !spec.subcommands.is_empty())
                || depth_rule(&root_lower).is_some()
            {
                continue;
            }
        }
        collapsed.push(lcp);
    }
    collapsed
}

/// Maps to: `wordAlignedLCP` (`:294-316`): the longest common prefix in
/// whole words, compared case-insensitively, in the first string's casing.
fn word_aligned_lcp(strings: &[String]) -> String {
    let Some(first) = strings.first() else {
        return String::new();
    };
    if strings.len() == 1 {
        return first.clone();
    }
    let first_words = first.split(' ').collect::<Vec<_>>();
    let mut common_word_count = first_words.len();
    for other in &strings[1..] {
        let words = other.split(' ').collect::<Vec<_>>();
        let mut match_count = 0;
        while match_count < common_word_count
            && match_count < words.len()
            && words[match_count].to_lowercase() == first_words[match_count].to_lowercase()
        {
            match_count += 1;
        }
        common_word_count = match_count;
        if common_word_count == 0 {
            break;
        }
    }
    first_words[..common_word_count].join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::powershell::parser::pwsh_replay;
    use serde_json::{Value, json};

    fn records(kind: &str) -> Vec<Value> {
        include_str!("../../../tests/fixtures/oracles/static-prefix-2.1.88/cases.jsonl")
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|record| record["kind"] == kind)
            .collect()
    }

    /// CC's own `getCommandPrefixStatic` and
    /// `getCompoundCommandPrefixesStatic` with the dialog's read-only filter
    /// (`PowerShellPermissionRequest.tsx:93-95`), over pwsh's recorded parses
    /// (`r6a_static_prefix_oracle.mjs`): cmdlets, never-suggested commands,
    /// path-like and dynamic invocations, split arguments and the word check,
    /// bare roots, DEPTH_RULES' inherited keys, compound commands collapsed
    /// by root case-insensitively, no command, parse errors.
    #[test]
    fn static_prefixes_are_extracted_as_official() {
        let records = records("static");
        assert_eq!(records.len(), 127);
        let recordings = records
            .iter()
            .filter(|record| !record["pwsh"].is_null())
            .map(|record| record["pwsh"].clone())
            .collect::<Vec<_>>();
        let exclude = |element: &ParsedCommandElement| {
            crate::tools::powershell_tool::read_only_validation::is_allowlisted_command(
                element,
                &element.text,
            )
        };
        pwsh_replay::with_recordings(pwsh_replay::recordings(&recordings), || {
            for record in &records {
                let command = record["command"].as_str().unwrap();
                let single = match get_command_prefix_static(command) {
                    None => Value::Null,
                    Some(prefix) => json!({ "commandPrefix": prefix }),
                };
                let compound = get_compound_command_prefixes_static(command, Some(&exclude));
                assert_eq!(
                    json!({ "single": single, "compound": compound }),
                    json!({ "single": record["single"], "compound": record["compound"] }),
                    "{command:?}"
                );
            }
        });
    }
}
