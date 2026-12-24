//! The part of commander CC's subcommands go through: `parseOptions`, the
//! dispatch down the command tree and the errors raised before an action.
//! Maps to: npm `commander@12.1.0`, `lib/command.js` and
//! `lib/suggestSimilar.js`.
//!
//! Positional options are on throughout: CC turns them on for the program and
//! every command inherits them. Not ported: help text, option defaults,
//! `choices`, argument parsers, env and implied values.

use std::collections::BTreeMap;

/// An action: what it returns is the process's exit code.
pub type Action = fn(&Invocation, &tokio::runtime::Runtime) -> i32;

/// Maps to: commander `Option`, as declared (`-s, --scope <scope>`).
#[derive(Clone, Copy, Debug)]
pub struct CommandOption {
    flags: &'static str,
    mandatory: bool,
    /// Left out of help, and so of suggestions.
    hidden: bool,
}

impl CommandOption {
    /// `splitOptionFlags`: the short and the long flag.
    fn split(&self) -> (Option<&'static str>, Option<&'static str>) {
        let mut parts = self
            .flags
            .split([' ', '|', ','])
            .filter(|part| !part.is_empty());
        let (Some(first), second) = (parts.next(), parts.next()) else {
            return (None, None);
        };
        match second.filter(|part| !part.starts_with(['[', '<'])) {
            Some(second) => (Some(first), Some(second)),
            None if first.len() == 2 && !first.starts_with("--") => (Some(first), None),
            None => (None, Some(first)),
        }
    }

    fn long(&self) -> Option<&'static str> {
        self.split().1
    }

    /// The name its value is kept under: the long flag, else the short one.
    fn key(&self) -> &'static str {
        let (short, long) = self.split();
        long.or(short).unwrap_or(self.flags)
    }

    fn is(&self, arg: &str) -> bool {
        let (short, long) = self.split();
        short == Some(arg) || long == Some(arg)
    }

    fn takes_required_value(&self) -> bool {
        self.flags.contains('<')
    }

    fn takes_optional_value(&self) -> bool {
        self.flags.contains('[')
    }

    fn is_variadic(&self) -> bool {
        self.flags.ends_with("...>") || self.flags.ends_with("...]")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum OptionValue {
    Flag,
    Text(Option<String>),
    List(Vec<String>),
}

/// What an action is given: its own options and its arguments.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Invocation {
    options: BTreeMap<&'static str, OptionValue>,
    pub args: Vec<String>,
}

impl Invocation {
    /// Whether a boolean option was given.
    pub fn flag(&self, key: &str) -> bool {
        self.options.contains_key(key)
    }

    /// The last value of a value option; `None` too when it was given without
    /// its optional value.
    pub fn value(&self, key: &str) -> Option<String> {
        match self.options.get(key) {
            Some(OptionValue::Text(value)) => value.clone(),
            _ => None,
        }
    }

    /// Every value of a variadic option.
    pub fn values(&self, key: &str) -> Vec<String> {
        match self.options.get(key) {
            Some(OptionValue::List(values)) => values.clone(),
            _ => Vec::new(),
        }
    }
}

/// How a command line ended up.
pub enum Resolution {
    Run {
        /// The command's names from the program down, `mcp xaa setup`.
        path: String,
        action: Action,
        invocation: Invocation,
    },
    /// A commander error: its line goes to stderr and the exit code is 1.
    Error(String),
    /// Commander would print this command's help.
    Help(String),
    /// A command CC has and this port does not run yet.
    Unimplemented(String),
}

/// Maps to: commander `Command`.
#[derive(Clone, Default)]
pub struct Command {
    name: &'static str,
    aliases: Vec<&'static str>,
    options: Vec<CommandOption>,
    /// As declared: `<name>`, `[target]`.
    arguments: Vec<&'static str>,
    commands: Vec<Command>,
    hidden: bool,
    action: Option<Action>,
}

impl Command {
    pub fn new(name: &'static str) -> Self {
        Self {
            name,
            ..Self::default()
        }
    }

    pub fn alias(mut self, alias: &'static str) -> Self {
        self.aliases.push(alias);
        self
    }

    pub fn option(mut self, flags: &'static str) -> Self {
        self.options.push(CommandOption {
            flags,
            mandatory: false,
            hidden: false,
        });
        self
    }

    /// An option declared with `hideHelp()`.
    pub fn hidden_option(mut self, flags: &'static str) -> Self {
        self.options.push(CommandOption {
            flags,
            mandatory: false,
            hidden: true,
        });
        self
    }

    pub fn required_option(mut self, flags: &'static str) -> Self {
        self.options.push(CommandOption {
            flags,
            mandatory: true,
            hidden: false,
        });
        self
    }

    pub fn argument(mut self, argument: &'static str) -> Self {
        self.arguments.push(argument);
        self
    }

    pub fn command(mut self, command: Command) -> Self {
        self.commands.push(command);
        self
    }

    pub fn hidden(mut self) -> Self {
        self.hidden = true;
        self
    }

    pub fn action(mut self, action: Action) -> Self {
        self.action = Some(action);
        self
    }

    /// Maps to: `_findCommand`.
    pub fn find(&self, name: &str) -> Option<&Command> {
        self.commands
            .iter()
            .find(|command| command.name == name || command.aliases.contains(&name))
    }

    /// The program's dispatch of its subcommand `name` (`_dispatchSubcommand`,
    /// `:1251-1269`), with the arguments after it as the program's parse left
    /// them. `None` when the program has no such command.
    pub fn dispatch(
        &self,
        name: &str,
        operands: &[String],
        unknown: &[String],
    ) -> Option<Resolution> {
        let command = self.find(name)?;
        Some(command.parse_command(
            command.name.to_string(),
            operands.to_vec(),
            unknown.to_vec(),
        ))
    }

    /// Maps to: `_parseCommand` (`:1448-1539`).
    fn parse_command(
        &self,
        path: String,
        mut operands: Vec<String>,
        unknown: Vec<String>,
    ) -> Resolution {
        // This port's: a command nothing is bound to yet.
        if self.action.is_none() && self.commands.is_empty() {
            return Resolution::Unimplemented(path);
        }
        let parsed = match self.parse_options(&unknown) {
            Ok(parsed) => parsed,
            Err(error) => return Resolution::Error(error),
        };
        operands.extend(parsed.operands);
        let unknown = parsed.unknown;

        if let Some(command) = operands.first().and_then(|name| self.find(name)) {
            return command.parse_command(
                format!("{path} {}", command.name),
                operands.split_off(1),
                unknown,
            );
        }
        let has_help_command =
            !self.commands.is_empty() && self.action.is_none() && self.find("help").is_none();
        if has_help_command && operands.first().is_some_and(|name| name == "help") {
            let path = match operands.get(1).and_then(|name| self.find(name)) {
                Some(command) => format!("{path} {}", command.name),
                None => path,
            };
            return Resolution::Help(path);
        }
        if !self.commands.is_empty()
            && operands.is_empty()
            && unknown.is_empty()
            && self.action.is_none()
        {
            return Resolution::Help(path);
        }
        if unknown.iter().any(|arg| arg == "-h" || arg == "--help") {
            return Resolution::Help(path);
        }
        if let Some(option) = self
            .options
            .iter()
            .find(|option| option.mandatory && !parsed.values.contains_key(option.key()))
        {
            return Resolution::Error(format!(
                "error: required option '{}' not specified",
                option.flags
            ));
        }
        if let Some(action) = self.action {
            if let Some(flag) = unknown.first() {
                return Resolution::Error(self.unknown_option(flag));
            }
            let args = operands;
            if let Some(missing) = self
                .arguments
                .iter()
                .enumerate()
                .find(|(index, argument)| argument.starts_with('<') && *index >= args.len())
                .map(|(_, argument)| argument)
            {
                let name = missing.trim_matches(['<', '>']).trim_end_matches("...");
                return Resolution::Error(format!("error: missing required argument '{name}'"));
            }
            return Resolution::Run {
                path,
                action,
                invocation: Invocation {
                    options: parsed.values,
                    args,
                },
            };
        }
        if let Some(name) = operands.first() {
            return Resolution::Error(self.unknown_command(name, has_help_command));
        }
        match unknown.first() {
            Some(flag) => Resolution::Error(self.unknown_option(flag)),
            None => Resolution::Help(path),
        }
    }

    /// Maps to: `parseOptions` (`:1644-1769`).
    fn parse_options(&self, argv: &[String]) -> Result<ParsedOptions, String> {
        fn maybe_option(arg: &str) -> bool {
            arg.len() > 1 && arg.starts_with('-')
        }

        let mut parsed = ParsedOptions::default();
        let mut to_unknown = false;
        let mut args: std::collections::VecDeque<String> = argv.iter().cloned().collect();
        let mut variadic: Option<&CommandOption> = None;

        while let Some(arg) = args.pop_front() {
            if arg == "--" {
                if to_unknown {
                    parsed.unknown.push(arg);
                    parsed.unknown.extend(args.drain(..));
                } else {
                    parsed.operands.extend(args.drain(..));
                }
                break;
            }
            if let Some(option) = variadic
                && !maybe_option(&arg)
            {
                parsed.add(option, Some(arg));
                continue;
            }
            variadic = None;

            if maybe_option(&arg)
                && let Some(option) = self.options.iter().find(|option| option.is(&arg))
            {
                if option.takes_required_value() {
                    let Some(value) = args.pop_front() else {
                        return Err(format!("error: option '{}' argument missing", option.flags));
                    };
                    parsed.add(option, Some(value));
                } else if option.takes_optional_value() {
                    let value = match args.front() {
                        Some(next) if !maybe_option(next) => args.pop_front(),
                        _ => None,
                    };
                    parsed.add(option, value);
                } else {
                    parsed.add(option, None);
                }
                variadic = option.is_variadic().then_some(option);
                continue;
            }
            // Short options combined behind one dash: the first known one is
            // taken off.
            if arg.len() > 2 && arg.starts_with('-') && !arg.starts_with("--") {
                let mut rest = arg.chars().skip(1);
                if let Some(first) = rest.next()
                    && let Some(option) = self
                        .options
                        .iter()
                        .find(|option| option.is(&format!("-{first}")))
                {
                    let rest: String = rest.collect();
                    if option.takes_required_value() || option.takes_optional_value() {
                        parsed.add(option, Some(rest));
                    } else {
                        parsed.add(option, None);
                        args.push_front(format!("-{rest}"));
                    }
                    continue;
                }
            }
            // A long flag with its value, `--foo=bar`.
            if let Some((name, value)) = arg
                .split_once('=')
                .filter(|(name, _)| name.len() > 2 && name.starts_with("--"))
                && let Some(option) = self.options.iter().find(|option| {
                    option.is(name)
                        && (option.takes_required_value() || option.takes_optional_value())
                })
            {
                parsed.add(option, Some(value.to_string()));
                continue;
            }
            // The first unknown option, and everything after it, is left for a
            // subcommand to read.
            if maybe_option(&arg) {
                to_unknown = true;
            }
            if parsed.operands.is_empty() && !to_unknown {
                if self.find(&arg).is_some() {
                    parsed.operands.push(arg);
                    parsed.unknown.extend(args.drain(..));
                    break;
                }
                if arg == "help" && !self.commands.is_empty() && self.action.is_none() {
                    parsed.operands.push(arg);
                    parsed.operands.extend(args.drain(..));
                    break;
                }
            }
            if to_unknown {
                parsed.unknown.push(arg);
            } else {
                parsed.operands.push(arg);
            }
        }
        Ok(parsed)
    }

    /// Maps to: `unknownOption` (`:1988-2011`).
    fn unknown_option(&self, flag: &str) -> String {
        let suggestion = if flag.starts_with("--") {
            let mut flags: Vec<&str> = self
                .options
                .iter()
                .filter(|option| !option.hidden)
                .filter_map(CommandOption::long)
                .collect();
            flags.push("--help");
            suggest_similar(flag, &flags)
        } else {
            String::new()
        };
        format!("error: unknown option '{flag}'{suggestion}")
    }

    /// Maps to: `unknownCommand` (`:2036-2054`).
    fn unknown_command(&self, name: &str, has_help_command: bool) -> String {
        let mut names = Vec::new();
        for command in self.commands.iter().filter(|command| !command.hidden) {
            names.push(command.name);
            names.extend(command.aliases.first());
        }
        if has_help_command {
            names.push("help");
        }
        format!(
            "error: unknown command '{name}'{}",
            suggest_similar(name, &names)
        )
    }
}

#[derive(Default)]
struct ParsedOptions {
    operands: Vec<String>,
    unknown: Vec<String>,
    values: BTreeMap<&'static str, OptionValue>,
}

impl ParsedOptions {
    fn add(&mut self, option: &CommandOption, value: Option<String>) {
        let key = option.key();
        if option.is_variadic() {
            let entry = self
                .values
                .entry(key)
                .or_insert_with(|| OptionValue::List(Vec::new()));
            if let OptionValue::List(values) = entry {
                values.extend(value);
            }
        } else if option.takes_required_value() || option.takes_optional_value() {
            self.values.insert(key, OptionValue::Text(value));
        } else {
            self.values.insert(key, OptionValue::Flag);
        }
    }
}

/// Maps to: `suggestSimilar.js` `editDistance`, the optimal string alignment
/// distance.
fn edit_distance(a: &[u16], b: &[u16]) -> usize {
    if a.len().abs_diff(b.len()) > MAX_DISTANCE {
        return a.len().max(b.len());
    }
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for j in 1..=b.len() {
        for i in 1..=a.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

const MAX_DISTANCE: usize = 3;

/// Maps to: `suggestSimilar.js` `suggestSimilar`. CC orders several matches
/// with `localeCompare`; these names are lower-case ASCII.
fn suggest_similar(word: &str, candidates: &[&str]) -> String {
    let searching_options = word.starts_with("--");
    let strip = |text: &str| -> String {
        if searching_options {
            text.get(2..).unwrap_or_default().to_string()
        } else {
            text.to_string()
        }
    };
    let word: Vec<u16> = strip(word).encode_utf16().collect();
    let mut similar: Vec<String> = Vec::new();
    let mut best = MAX_DISTANCE;
    let mut seen = std::collections::HashSet::new();
    for candidate in candidates
        .iter()
        .filter(|candidate| seen.insert(**candidate))
    {
        let candidate = strip(candidate);
        let units: Vec<u16> = candidate.encode_utf16().collect();
        if units.len() <= 1 {
            continue;
        }
        let distance = edit_distance(&word, &units);
        let length = word.len().max(units.len()) as f64;
        if (length - distance as f64) / length > 0.4 {
            if distance < best {
                best = distance;
                similar = vec![candidate];
            } else if distance == best {
                similar.push(candidate);
            }
        }
    }
    similar.sort();
    if searching_options {
        similar = similar.iter().map(|name| format!("--{name}")).collect();
    }
    match similar.as_slice() {
        [] => String::new(),
        [only] => format!("\n(Did you mean {only}?)"),
        several => format!("\n(Did you mean one of {}?)", several.join(", ")),
    }
}
