//! Commander's help text, as CC configures it.
//! Maps to: npm `commander@12.1.0`, `lib/help.js`, with the settings of CC
//! `createSortedHelpConfig` (`main.tsx:1225-1236`): subcommands and options
//! sorted. Every command inherits them and `-h, --help`.

use crate::tools::grep_tool::javascript_locale_compare;
use crate::utils::commander::{Command, CommandOption};
use crate::utils::string_utils::JsTrim as _;

/// CC `.helpOption('-h, --help', 'Display help for command')`
/// (`main.tsx:1326`).
const HELP_FLAGS: &str = "-h, --help";
const HELP_DESCRIPTION: &str = "Display help for command";

/// The implicit `help` command of a command with subcommands and no action
/// (`command.js` `_getHelpCommand`).
const HELP_COMMAND: (&str, &str) = ("help [command]", "display help for command");

/// A term and its description.
type Item = (String, String);

/// `formatHelp` (`help.js:370-454`). `ancestors` is the names of the commands
/// above this one, each followed by a space; `width` the terminal's columns,
/// or 80.
pub fn format_help(command: &Command, ancestors: &str, width: usize) -> String {
    let arguments = visible_arguments(command);
    let options = visible_options(command);
    let commands = visible_commands(command);
    let term_width = arguments
        .iter()
        .chain(&options)
        .chain(&commands)
        .map(|(term, _)| utf16_len(term))
        .max()
        .unwrap_or(0);

    let mut output = vec![
        format!("Usage: {}", command_usage(command, ancestors)),
        String::new(),
    ];
    if !command.description.is_empty() {
        output.push(wrap(command.description, width, 0));
        output.push(String::new());
    }
    for (title, items) in [
        ("Arguments:", arguments),
        ("Options:", options),
        ("Commands:", commands),
    ] {
        if items.is_empty() {
            continue;
        }
        let list = items
            .iter()
            .map(|item| format_item(item, term_width, width))
            .collect::<Vec<_>>()
            .join("\n");
        output.push(title.to_string());
        output.push(
            list.split('\n')
                .map(|line| format!("  {line}"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        output.push(String::new());
    }
    output.join("\n")
}

/// `commandUsage` (`help.js:247-262`) with `usage()` (`command.js`).
fn command_usage(command: &Command, ancestors: &str) -> String {
    let usage = command.usage.map(str::to_string).unwrap_or_else(|| {
        let mut parts = vec!["[options]"];
        if !command.commands.is_empty() {
            parts.push("[command]");
        }
        parts.extend(command.arguments.iter().map(|argument| argument.term));
        parts.join(" ")
    });
    format!("{ancestors}{} {usage}", name_and_alias(command))
}

fn name_and_alias(command: &Command) -> String {
    match command.aliases.first() {
        Some(alias) => format!("{}|{alias}", command.name),
        None => command.name.to_string(),
    }
}

/// `visibleArguments` (`help.js:126-140`): all of them once one has a
/// description.
fn visible_arguments(command: &Command) -> Vec<Item> {
    if command
        .arguments
        .iter()
        .all(|argument| argument.description.is_empty())
    {
        return Vec::new();
    }
    command
        .arguments
        .iter()
        .map(|argument| {
            let name = argument
                .term
                .trim_matches(['<', '>', '[', ']'])
                .trim_end_matches("...");
            (name.to_string(), argument.description.to_string())
        })
        .collect()
}

/// `visibleOptions` (`help.js:66-90`) and `optionDescription` (`:296-330`).
fn visible_options(command: &Command) -> Vec<Item> {
    let mut options: Vec<(&str, Item)> = command
        .options
        .iter()
        .filter(|option| !option.hidden)
        .map(|option| {
            (
                sort_key(option),
                (option.flags.to_string(), option_description(option)),
            )
        })
        .collect();
    options.push(("help", (HELP_FLAGS.into(), HELP_DESCRIPTION.into())));
    options.sort_by(|a, b| javascript_locale_compare(a.0, b.0));
    options.into_iter().map(|(_, item)| item).collect()
}

/// CC `getOptionSortKey`: the long flag's name, else the short one's.
fn sort_key(option: &CommandOption) -> &str {
    let (short, long) = option.split();
    long.map(|flag| flag.trim_start_matches("--"))
        .or_else(|| short.map(|flag| flag.trim_start_matches('-')))
        .unwrap_or_default()
}

fn option_description(option: &CommandOption) -> String {
    let mut extra = Vec::new();
    if !option.choices.is_empty() {
        let choices = option
            .choices
            .iter()
            .map(|choice| format!("\"{choice}\""))
            .collect::<Vec<_>>()
            .join(", ");
        extra.push(format!("choices: {choices}"));
    }
    if let Some(default) = option.default {
        extra.push(format!("default: {default}"));
    }
    if extra.is_empty() {
        option.description.to_string()
    } else {
        format!("{} ({})", option.description, extra.join(", "))
    }
}

/// `visibleCommands` (`help.js:27-40`), `subcommandTerm` (`:149-160`).
fn visible_commands(command: &Command) -> Vec<Item> {
    let mut commands: Vec<(&str, Item)> = command
        .commands
        .iter()
        .filter(|sub| !sub.hidden)
        .map(|sub| {
            let mut term = name_and_alias(sub);
            if !sub.options.is_empty() {
                term.push_str(" [options]");
            }
            for argument in &sub.arguments {
                term.push(' ');
                term.push_str(argument.term);
            }
            (sub.name, (term, sub.description.to_string()))
        })
        .collect();
    if command.has_help_command() {
        commands.push(("help", (HELP_COMMAND.0.into(), HELP_COMMAND.1.into())));
    }
    commands.sort_by(|a, b| javascript_locale_compare(a.0, b.0));
    commands.into_iter().map(|(_, item)| item).collect()
}

fn format_item((term, description): &Item, term_width: usize, width: usize) -> String {
    if description.is_empty() {
        return term.clone();
    }
    let padding = " ".repeat((term_width + 2).saturating_sub(utf16_len(term)));
    wrap(
        &format!("{term}{padding}{description}"),
        width.saturating_sub(2),
        term_width + 2,
    )
}

/// `wrap` (`help.js:485-517`): lines after the first are indented. A string
/// indented by hand, or with fewer than 40 columns to wrap into, is left as it
/// is.
fn wrap(text: &str, width: usize, indent: usize) -> String {
    const BREAKS: &str = "\\s\u{200b}";
    const INDENTS: &str = " \u{c}\t\u{b}\u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{202f}\u{205f}\u{3000}\u{feff}";
    let manually_indented = text
        .split('\n')
        .skip(1)
        .any(|line| line.starts_with(|c| INDENTS.contains(c)));
    if manually_indented || width < indent + 40 {
        return text.to_string();
    }
    let column = width - indent;
    // The term and its padding are ASCII, so the indent is as many bytes.
    let split = indent.min(text.len());
    let leading = &text[..split];
    let rest = text[split..].replacen("\r\n", "\n", 1);
    let pattern = format!(
        "\n|.{{1,{}}}([{BREAKS}]|$)|[^{BREAKS}]+?([{BREAKS}]|$)",
        column - 1
    );
    let Ok(regex) = regress::Regex::new(&pattern) else {
        return text.to_string();
    };
    let indent_text = " ".repeat(indent);
    let lines = regex
        .find_iter(&rest)
        // JS stops after the last match; an empty one at the end is none.
        .filter(|found| !found.range().is_empty())
        .enumerate()
        .map(|(index, found)| {
            let line = &rest[found.range()];
            if line == "\n" {
                String::new()
            } else if index > 0 {
                format!("{indent_text}{}", line.js_trim_end())
            } else {
                line.js_trim_end().to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!("{leading}{lines}")
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}
