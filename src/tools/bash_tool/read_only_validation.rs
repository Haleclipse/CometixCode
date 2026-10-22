//! Read-only constraint validation for Bash commands.
//! Maps to: CC `tools/BashTool/readOnlyValidation.ts`.
//!
//! CC's `checkReadOnlyConstraints` (:1876) splits the command and asks
//! `isCommandReadOnly` (:1678) of every subcommand: first
//! `isCommandSafeViaFlagParsing` (:1246) on shell-quote words against the
//! per-flag `COMMAND_ALLOWLIST` (:128, with the shared maps of
//! `utils/shell/readOnlyCommandValidation.ts`), then the
//! `READONLY_COMMAND_REGEXES` (:1509) on the command text. The `cd`, `ls`
//! and `find` regexes are CC's; the other regex entries are still decided on
//! shell-quote words (`regex_allowlist_command`).

use crate::utils::string_utils::JsTrim;
use regex::Regex;
use std::sync::LazyLock;

#[cfg(test)]
const PRIVATE_COMMAND_NAMES: &[&str] = &[
    "xargs",
    "file",
    "sed",
    "sort",
    "man",
    "help",
    "netstat",
    "ps",
    "base64",
    "grep",
    "sha256sum",
    "sha1sum",
    "md5sum",
    "tree",
    "date",
    "hostname",
    "info",
    "lsof",
    "pgrep",
    "tput",
    "ss",
    "fd",
    "fdfind",
];
#[cfg(test)]
const ANT_PRIVATE_COMMAND_NAMES: &[&str] = &["aki"];

fn private_command_config(
    words: &[String],
) -> Option<(
    &'static str,
    usize,
    crate::utils::shell::read_only_command_validation::CommandConfig,
)> {
    use crate::utils::shell::read_only_command_validation::{CommandConfig, FlagArgType};
    if words.get(0).map(String::as_str) == Some("xargs") {
        return Some((
            "xargs",
            1,
            CommandConfig {
                flags: &[
                    ("-I", FlagArgType::Braces),
                    ("-n", FlagArgType::Number),
                    ("-P", FlagArgType::Number),
                    ("-L", FlagArgType::Number),
                    ("-s", FlagArgType::Number),
                    ("-E", FlagArgType::Eof),
                    ("-0", FlagArgType::None),
                    ("-t", FlagArgType::None),
                    ("-r", FlagArgType::None),
                    ("-x", FlagArgType::None),
                    ("-d", FlagArgType::Char),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("file") {
        return Some((
            "file",
            1,
            CommandConfig {
                flags: &[
                    ("--brief", FlagArgType::None),
                    ("-b", FlagArgType::None),
                    ("--mime", FlagArgType::None),
                    ("-i", FlagArgType::None),
                    ("--mime-type", FlagArgType::None),
                    ("--mime-encoding", FlagArgType::None),
                    ("--apple", FlagArgType::None),
                    ("--check-encoding", FlagArgType::None),
                    ("-c", FlagArgType::None),
                    ("--exclude", FlagArgType::String),
                    ("--exclude-quiet", FlagArgType::String),
                    ("--print0", FlagArgType::None),
                    ("-0", FlagArgType::None),
                    ("-f", FlagArgType::String),
                    ("-F", FlagArgType::String),
                    ("--separator", FlagArgType::String),
                    ("--help", FlagArgType::None),
                    ("--version", FlagArgType::None),
                    ("-v", FlagArgType::None),
                    ("--no-dereference", FlagArgType::None),
                    ("-h", FlagArgType::None),
                    ("--dereference", FlagArgType::None),
                    ("-L", FlagArgType::None),
                    ("--magic-file", FlagArgType::String),
                    ("-m", FlagArgType::String),
                    ("--keep-going", FlagArgType::None),
                    ("-k", FlagArgType::None),
                    ("--list", FlagArgType::None),
                    ("-l", FlagArgType::None),
                    ("--no-buffer", FlagArgType::None),
                    ("-n", FlagArgType::None),
                    ("--preserve-date", FlagArgType::None),
                    ("-p", FlagArgType::None),
                    ("--raw", FlagArgType::None),
                    ("-r", FlagArgType::None),
                    ("-s", FlagArgType::None),
                    ("--special-files", FlagArgType::None),
                    ("--uncompress", FlagArgType::None),
                    ("-z", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("sed") {
        return Some((
            "sed",
            1,
            CommandConfig {
                flags: &[
                    ("--expression", FlagArgType::String),
                    ("-e", FlagArgType::String),
                    ("--quiet", FlagArgType::None),
                    ("--silent", FlagArgType::None),
                    ("-n", FlagArgType::None),
                    ("--regexp-extended", FlagArgType::None),
                    ("-r", FlagArgType::None),
                    ("--posix", FlagArgType::None),
                    ("-E", FlagArgType::None),
                    ("--line-length", FlagArgType::Number),
                    ("-l", FlagArgType::Number),
                    ("--zero-terminated", FlagArgType::None),
                    ("-z", FlagArgType::None),
                    ("--separate", FlagArgType::None),
                    ("-s", FlagArgType::None),
                    ("--unbuffered", FlagArgType::None),
                    ("-u", FlagArgType::None),
                    ("--debug", FlagArgType::None),
                    ("--help", FlagArgType::None),
                    ("--version", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("sort") {
        return Some((
            "sort",
            1,
            CommandConfig {
                flags: &[
                    ("--ignore-leading-blanks", FlagArgType::None),
                    ("-b", FlagArgType::None),
                    ("--dictionary-order", FlagArgType::None),
                    ("-d", FlagArgType::None),
                    ("--ignore-case", FlagArgType::None),
                    ("-f", FlagArgType::None),
                    ("--general-numeric-sort", FlagArgType::None),
                    ("-g", FlagArgType::None),
                    ("--human-numeric-sort", FlagArgType::None),
                    ("-h", FlagArgType::None),
                    ("--ignore-nonprinting", FlagArgType::None),
                    ("-i", FlagArgType::None),
                    ("--month-sort", FlagArgType::None),
                    ("-M", FlagArgType::None),
                    ("--numeric-sort", FlagArgType::None),
                    ("-n", FlagArgType::None),
                    ("--random-sort", FlagArgType::None),
                    ("-R", FlagArgType::None),
                    ("--reverse", FlagArgType::None),
                    ("-r", FlagArgType::None),
                    ("--sort", FlagArgType::String),
                    ("--stable", FlagArgType::None),
                    ("-s", FlagArgType::None),
                    ("--unique", FlagArgType::None),
                    ("-u", FlagArgType::None),
                    ("--version-sort", FlagArgType::None),
                    ("-V", FlagArgType::None),
                    ("--zero-terminated", FlagArgType::None),
                    ("-z", FlagArgType::None),
                    ("--key", FlagArgType::String),
                    ("-k", FlagArgType::String),
                    ("--field-separator", FlagArgType::String),
                    ("-t", FlagArgType::String),
                    ("--check", FlagArgType::None),
                    ("-c", FlagArgType::None),
                    ("--check-char-order", FlagArgType::None),
                    ("-C", FlagArgType::None),
                    ("--merge", FlagArgType::None),
                    ("-m", FlagArgType::None),
                    ("--buffer-size", FlagArgType::String),
                    ("-S", FlagArgType::String),
                    ("--parallel", FlagArgType::Number),
                    ("--batch-size", FlagArgType::Number),
                    ("--help", FlagArgType::None),
                    ("--version", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("man") {
        return Some((
            "man",
            1,
            CommandConfig {
                flags: &[
                    ("-a", FlagArgType::None),
                    ("--all", FlagArgType::None),
                    ("-d", FlagArgType::None),
                    ("-f", FlagArgType::None),
                    ("--whatis", FlagArgType::None),
                    ("-h", FlagArgType::None),
                    ("-k", FlagArgType::None),
                    ("--apropos", FlagArgType::None),
                    ("-l", FlagArgType::String),
                    ("-w", FlagArgType::None),
                    ("-S", FlagArgType::String),
                    ("-s", FlagArgType::String),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("help") {
        return Some((
            "help",
            1,
            CommandConfig {
                flags: &[
                    ("-d", FlagArgType::None),
                    ("-m", FlagArgType::None),
                    ("-s", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("netstat") {
        return Some((
            "netstat",
            1,
            CommandConfig {
                flags: &[
                    ("-a", FlagArgType::None),
                    ("-L", FlagArgType::None),
                    ("-l", FlagArgType::None),
                    ("-n", FlagArgType::None),
                    ("-f", FlagArgType::String),
                    ("-g", FlagArgType::None),
                    ("-i", FlagArgType::None),
                    ("-I", FlagArgType::String),
                    ("-s", FlagArgType::None),
                    ("-r", FlagArgType::None),
                    ("-m", FlagArgType::None),
                    ("-v", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("ps") {
        return Some((
            "ps",
            1,
            CommandConfig {
                flags: &[
                    ("-e", FlagArgType::None),
                    ("-A", FlagArgType::None),
                    ("-a", FlagArgType::None),
                    ("-d", FlagArgType::None),
                    ("-N", FlagArgType::None),
                    ("--deselect", FlagArgType::None),
                    ("-f", FlagArgType::None),
                    ("-F", FlagArgType::None),
                    ("-l", FlagArgType::None),
                    ("-j", FlagArgType::None),
                    ("-y", FlagArgType::None),
                    ("-w", FlagArgType::None),
                    ("-ww", FlagArgType::None),
                    ("--width", FlagArgType::Number),
                    ("-c", FlagArgType::None),
                    ("-H", FlagArgType::None),
                    ("--forest", FlagArgType::None),
                    ("--headers", FlagArgType::None),
                    ("--no-headers", FlagArgType::None),
                    ("-n", FlagArgType::String),
                    ("--sort", FlagArgType::String),
                    ("-L", FlagArgType::None),
                    ("-T", FlagArgType::None),
                    ("-m", FlagArgType::None),
                    ("-C", FlagArgType::String),
                    ("-G", FlagArgType::String),
                    ("-g", FlagArgType::String),
                    ("-p", FlagArgType::String),
                    ("--pid", FlagArgType::String),
                    ("-q", FlagArgType::String),
                    ("--quick-pid", FlagArgType::String),
                    ("-s", FlagArgType::String),
                    ("--sid", FlagArgType::String),
                    ("-t", FlagArgType::String),
                    ("--tty", FlagArgType::String),
                    ("-U", FlagArgType::String),
                    ("-u", FlagArgType::String),
                    ("--user", FlagArgType::String),
                    ("--help", FlagArgType::None),
                    ("--info", FlagArgType::None),
                    ("-V", FlagArgType::None),
                    ("--version", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("base64") {
        return Some((
            "base64",
            1,
            CommandConfig {
                flags: &[
                    ("-d", FlagArgType::None),
                    ("-D", FlagArgType::None),
                    ("--decode", FlagArgType::None),
                    ("-b", FlagArgType::Number),
                    ("--break", FlagArgType::Number),
                    ("-w", FlagArgType::Number),
                    ("--wrap", FlagArgType::Number),
                    ("-i", FlagArgType::String),
                    ("--input", FlagArgType::String),
                    ("--ignore-garbage", FlagArgType::None),
                    ("-h", FlagArgType::None),
                    ("--help", FlagArgType::None),
                    ("--version", FlagArgType::None),
                ],
                respects_double_dash: false,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("grep") {
        return Some((
            "grep",
            1,
            CommandConfig {
                flags: &[
                    ("-e", FlagArgType::String),
                    ("--regexp", FlagArgType::String),
                    ("-f", FlagArgType::String),
                    ("--file", FlagArgType::String),
                    ("-F", FlagArgType::None),
                    ("--fixed-strings", FlagArgType::None),
                    ("-G", FlagArgType::None),
                    ("--basic-regexp", FlagArgType::None),
                    ("-E", FlagArgType::None),
                    ("--extended-regexp", FlagArgType::None),
                    ("-P", FlagArgType::None),
                    ("--perl-regexp", FlagArgType::None),
                    ("-i", FlagArgType::None),
                    ("--ignore-case", FlagArgType::None),
                    ("--no-ignore-case", FlagArgType::None),
                    ("-v", FlagArgType::None),
                    ("--invert-match", FlagArgType::None),
                    ("-w", FlagArgType::None),
                    ("--word-regexp", FlagArgType::None),
                    ("-x", FlagArgType::None),
                    ("--line-regexp", FlagArgType::None),
                    ("-c", FlagArgType::None),
                    ("--count", FlagArgType::None),
                    ("--color", FlagArgType::String),
                    ("--colour", FlagArgType::String),
                    ("-L", FlagArgType::None),
                    ("--files-without-match", FlagArgType::None),
                    ("-l", FlagArgType::None),
                    ("--files-with-matches", FlagArgType::None),
                    ("-m", FlagArgType::Number),
                    ("--max-count", FlagArgType::Number),
                    ("-o", FlagArgType::None),
                    ("--only-matching", FlagArgType::None),
                    ("-q", FlagArgType::None),
                    ("--quiet", FlagArgType::None),
                    ("--silent", FlagArgType::None),
                    ("-s", FlagArgType::None),
                    ("--no-messages", FlagArgType::None),
                    ("-b", FlagArgType::None),
                    ("--byte-offset", FlagArgType::None),
                    ("-H", FlagArgType::None),
                    ("--with-filename", FlagArgType::None),
                    ("-h", FlagArgType::None),
                    ("--no-filename", FlagArgType::None),
                    ("--label", FlagArgType::String),
                    ("-n", FlagArgType::None),
                    ("--line-number", FlagArgType::None),
                    ("-T", FlagArgType::None),
                    ("--initial-tab", FlagArgType::None),
                    ("-u", FlagArgType::None),
                    ("--unix-byte-offsets", FlagArgType::None),
                    ("-Z", FlagArgType::None),
                    ("--null", FlagArgType::None),
                    ("-z", FlagArgType::None),
                    ("--null-data", FlagArgType::None),
                    ("-A", FlagArgType::Number),
                    ("--after-context", FlagArgType::Number),
                    ("-B", FlagArgType::Number),
                    ("--before-context", FlagArgType::Number),
                    ("-C", FlagArgType::Number),
                    ("--context", FlagArgType::Number),
                    ("--group-separator", FlagArgType::String),
                    ("--no-group-separator", FlagArgType::None),
                    ("-a", FlagArgType::None),
                    ("--text", FlagArgType::None),
                    ("--binary-files", FlagArgType::String),
                    ("-D", FlagArgType::String),
                    ("--devices", FlagArgType::String),
                    ("-d", FlagArgType::String),
                    ("--directories", FlagArgType::String),
                    ("--exclude", FlagArgType::String),
                    ("--exclude-from", FlagArgType::String),
                    ("--exclude-dir", FlagArgType::String),
                    ("--include", FlagArgType::String),
                    ("-r", FlagArgType::None),
                    ("--recursive", FlagArgType::None),
                    ("-R", FlagArgType::None),
                    ("--dereference-recursive", FlagArgType::None),
                    ("--line-buffered", FlagArgType::None),
                    ("-U", FlagArgType::None),
                    ("--binary", FlagArgType::None),
                    ("--help", FlagArgType::None),
                    ("-V", FlagArgType::None),
                    ("--version", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("sha256sum") {
        return Some((
            "sha256sum",
            1,
            CommandConfig {
                flags: &[
                    ("-b", FlagArgType::None),
                    ("--binary", FlagArgType::None),
                    ("-t", FlagArgType::None),
                    ("--text", FlagArgType::None),
                    ("-c", FlagArgType::None),
                    ("--check", FlagArgType::None),
                    ("--ignore-missing", FlagArgType::None),
                    ("--quiet", FlagArgType::None),
                    ("--status", FlagArgType::None),
                    ("--strict", FlagArgType::None),
                    ("-w", FlagArgType::None),
                    ("--warn", FlagArgType::None),
                    ("--tag", FlagArgType::None),
                    ("-z", FlagArgType::None),
                    ("--zero", FlagArgType::None),
                    ("--help", FlagArgType::None),
                    ("--version", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("sha1sum") {
        return Some((
            "sha1sum",
            1,
            CommandConfig {
                flags: &[
                    ("-b", FlagArgType::None),
                    ("--binary", FlagArgType::None),
                    ("-t", FlagArgType::None),
                    ("--text", FlagArgType::None),
                    ("-c", FlagArgType::None),
                    ("--check", FlagArgType::None),
                    ("--ignore-missing", FlagArgType::None),
                    ("--quiet", FlagArgType::None),
                    ("--status", FlagArgType::None),
                    ("--strict", FlagArgType::None),
                    ("-w", FlagArgType::None),
                    ("--warn", FlagArgType::None),
                    ("--tag", FlagArgType::None),
                    ("-z", FlagArgType::None),
                    ("--zero", FlagArgType::None),
                    ("--help", FlagArgType::None),
                    ("--version", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("md5sum") {
        return Some((
            "md5sum",
            1,
            CommandConfig {
                flags: &[
                    ("-b", FlagArgType::None),
                    ("--binary", FlagArgType::None),
                    ("-t", FlagArgType::None),
                    ("--text", FlagArgType::None),
                    ("-c", FlagArgType::None),
                    ("--check", FlagArgType::None),
                    ("--ignore-missing", FlagArgType::None),
                    ("--quiet", FlagArgType::None),
                    ("--status", FlagArgType::None),
                    ("--strict", FlagArgType::None),
                    ("-w", FlagArgType::None),
                    ("--warn", FlagArgType::None),
                    ("--tag", FlagArgType::None),
                    ("-z", FlagArgType::None),
                    ("--zero", FlagArgType::None),
                    ("--help", FlagArgType::None),
                    ("--version", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("tree") {
        return Some((
            "tree",
            1,
            CommandConfig {
                flags: &[
                    ("-a", FlagArgType::None),
                    ("-d", FlagArgType::None),
                    ("-l", FlagArgType::None),
                    ("-f", FlagArgType::None),
                    ("-x", FlagArgType::None),
                    ("-L", FlagArgType::Number),
                    ("-P", FlagArgType::String),
                    ("-I", FlagArgType::String),
                    ("--gitignore", FlagArgType::None),
                    ("--gitfile", FlagArgType::String),
                    ("--ignore-case", FlagArgType::None),
                    ("--matchdirs", FlagArgType::None),
                    ("--metafirst", FlagArgType::None),
                    ("--prune", FlagArgType::None),
                    ("--info", FlagArgType::None),
                    ("--infofile", FlagArgType::String),
                    ("--noreport", FlagArgType::None),
                    ("--charset", FlagArgType::String),
                    ("--filelimit", FlagArgType::Number),
                    ("-q", FlagArgType::None),
                    ("-N", FlagArgType::None),
                    ("-Q", FlagArgType::None),
                    ("-p", FlagArgType::None),
                    ("-u", FlagArgType::None),
                    ("-g", FlagArgType::None),
                    ("-s", FlagArgType::None),
                    ("-h", FlagArgType::None),
                    ("--si", FlagArgType::None),
                    ("--du", FlagArgType::None),
                    ("-D", FlagArgType::None),
                    ("--timefmt", FlagArgType::String),
                    ("-F", FlagArgType::None),
                    ("--inodes", FlagArgType::None),
                    ("--device", FlagArgType::None),
                    ("-v", FlagArgType::None),
                    ("-t", FlagArgType::None),
                    ("-c", FlagArgType::None),
                    ("-U", FlagArgType::None),
                    ("-r", FlagArgType::None),
                    ("--dirsfirst", FlagArgType::None),
                    ("--filesfirst", FlagArgType::None),
                    ("--sort", FlagArgType::String),
                    ("-i", FlagArgType::None),
                    ("-A", FlagArgType::None),
                    ("-S", FlagArgType::None),
                    ("-n", FlagArgType::None),
                    ("-C", FlagArgType::None),
                    ("-X", FlagArgType::None),
                    ("-J", FlagArgType::None),
                    ("-H", FlagArgType::String),
                    ("--nolinks", FlagArgType::None),
                    ("--hintro", FlagArgType::String),
                    ("--houtro", FlagArgType::String),
                    ("-T", FlagArgType::String),
                    ("--hyperlink", FlagArgType::None),
                    ("--scheme", FlagArgType::String),
                    ("--authority", FlagArgType::String),
                    ("--fromfile", FlagArgType::None),
                    ("--fromtabfile", FlagArgType::None),
                    ("--fflinks", FlagArgType::None),
                    ("--help", FlagArgType::None),
                    ("--version", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("date") {
        return Some((
            "date",
            1,
            CommandConfig {
                flags: &[
                    ("-d", FlagArgType::String),
                    ("--date", FlagArgType::String),
                    ("-r", FlagArgType::String),
                    ("--reference", FlagArgType::String),
                    ("-u", FlagArgType::None),
                    ("--utc", FlagArgType::None),
                    ("--universal", FlagArgType::None),
                    ("-I", FlagArgType::None),
                    ("--iso-8601", FlagArgType::String),
                    ("-R", FlagArgType::None),
                    ("--rfc-email", FlagArgType::None),
                    ("--rfc-3339", FlagArgType::String),
                    ("--debug", FlagArgType::None),
                    ("--help", FlagArgType::None),
                    ("--version", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("hostname") {
        return Some((
            "hostname",
            1,
            CommandConfig {
                flags: &[
                    ("-f", FlagArgType::None),
                    ("--fqdn", FlagArgType::None),
                    ("--long", FlagArgType::None),
                    ("-s", FlagArgType::None),
                    ("--short", FlagArgType::None),
                    ("-i", FlagArgType::None),
                    ("--ip-address", FlagArgType::None),
                    ("-I", FlagArgType::None),
                    ("--all-ip-addresses", FlagArgType::None),
                    ("-a", FlagArgType::None),
                    ("--alias", FlagArgType::None),
                    ("-d", FlagArgType::None),
                    ("--domain", FlagArgType::None),
                    ("-A", FlagArgType::None),
                    ("--all-fqdns", FlagArgType::None),
                    ("-v", FlagArgType::None),
                    ("--verbose", FlagArgType::None),
                    ("-h", FlagArgType::None),
                    ("--help", FlagArgType::None),
                    ("-V", FlagArgType::None),
                    ("--version", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("info") {
        return Some((
            "info",
            1,
            CommandConfig {
                flags: &[
                    ("-f", FlagArgType::String),
                    ("--file", FlagArgType::String),
                    ("-d", FlagArgType::String),
                    ("--directory", FlagArgType::String),
                    ("-n", FlagArgType::String),
                    ("--node", FlagArgType::String),
                    ("-a", FlagArgType::None),
                    ("--all", FlagArgType::None),
                    ("-k", FlagArgType::String),
                    ("--apropos", FlagArgType::String),
                    ("-w", FlagArgType::None),
                    ("--where", FlagArgType::None),
                    ("--location", FlagArgType::None),
                    ("--show-options", FlagArgType::None),
                    ("--vi-keys", FlagArgType::None),
                    ("--subnodes", FlagArgType::None),
                    ("-h", FlagArgType::None),
                    ("--help", FlagArgType::None),
                    ("--usage", FlagArgType::None),
                    ("--version", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("lsof") {
        return Some((
            "lsof",
            1,
            CommandConfig {
                flags: &[
                    ("-?", FlagArgType::None),
                    ("-h", FlagArgType::None),
                    ("-v", FlagArgType::None),
                    ("-a", FlagArgType::None),
                    ("-b", FlagArgType::None),
                    ("-C", FlagArgType::None),
                    ("-l", FlagArgType::None),
                    ("-n", FlagArgType::None),
                    ("-N", FlagArgType::None),
                    ("-O", FlagArgType::None),
                    ("-P", FlagArgType::None),
                    ("-Q", FlagArgType::None),
                    ("-R", FlagArgType::None),
                    ("-t", FlagArgType::None),
                    ("-U", FlagArgType::None),
                    ("-V", FlagArgType::None),
                    ("-X", FlagArgType::None),
                    ("-H", FlagArgType::None),
                    ("-E", FlagArgType::None),
                    ("-F", FlagArgType::None),
                    ("-g", FlagArgType::None),
                    ("-i", FlagArgType::None),
                    ("-K", FlagArgType::None),
                    ("-L", FlagArgType::None),
                    ("-o", FlagArgType::None),
                    ("-r", FlagArgType::None),
                    ("-s", FlagArgType::None),
                    ("-S", FlagArgType::None),
                    ("-T", FlagArgType::None),
                    ("-x", FlagArgType::None),
                    ("-A", FlagArgType::String),
                    ("-c", FlagArgType::String),
                    ("-d", FlagArgType::String),
                    ("-e", FlagArgType::String),
                    ("-k", FlagArgType::String),
                    ("-p", FlagArgType::String),
                    ("-u", FlagArgType::String),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("pgrep") {
        return Some((
            "pgrep",
            1,
            CommandConfig {
                flags: &[
                    ("-d", FlagArgType::String),
                    ("--delimiter", FlagArgType::String),
                    ("-l", FlagArgType::None),
                    ("--list-name", FlagArgType::None),
                    ("-a", FlagArgType::None),
                    ("--list-full", FlagArgType::None),
                    ("-v", FlagArgType::None),
                    ("--inverse", FlagArgType::None),
                    ("-w", FlagArgType::None),
                    ("--lightweight", FlagArgType::None),
                    ("-c", FlagArgType::None),
                    ("--count", FlagArgType::None),
                    ("-f", FlagArgType::None),
                    ("--full", FlagArgType::None),
                    ("-g", FlagArgType::String),
                    ("--pgroup", FlagArgType::String),
                    ("-G", FlagArgType::String),
                    ("--group", FlagArgType::String),
                    ("-i", FlagArgType::None),
                    ("--ignore-case", FlagArgType::None),
                    ("-n", FlagArgType::None),
                    ("--newest", FlagArgType::None),
                    ("-o", FlagArgType::None),
                    ("--oldest", FlagArgType::None),
                    ("-O", FlagArgType::String),
                    ("--older", FlagArgType::String),
                    ("-P", FlagArgType::String),
                    ("--parent", FlagArgType::String),
                    ("-s", FlagArgType::String),
                    ("--session", FlagArgType::String),
                    ("-t", FlagArgType::String),
                    ("--terminal", FlagArgType::String),
                    ("-u", FlagArgType::String),
                    ("--euid", FlagArgType::String),
                    ("-U", FlagArgType::String),
                    ("--uid", FlagArgType::String),
                    ("-x", FlagArgType::None),
                    ("--exact", FlagArgType::None),
                    ("-F", FlagArgType::String),
                    ("--pidfile", FlagArgType::String),
                    ("-L", FlagArgType::None),
                    ("--logpidfile", FlagArgType::None),
                    ("-r", FlagArgType::String),
                    ("--runstates", FlagArgType::String),
                    ("--ns", FlagArgType::String),
                    ("--nslist", FlagArgType::String),
                    ("--help", FlagArgType::None),
                    ("-V", FlagArgType::None),
                    ("--version", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("tput") {
        return Some((
            "tput",
            1,
            CommandConfig {
                flags: &[
                    ("-T", FlagArgType::String),
                    ("-V", FlagArgType::None),
                    ("-x", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("ss") {
        return Some((
            "ss",
            1,
            CommandConfig {
                flags: &[
                    ("-h", FlagArgType::None),
                    ("--help", FlagArgType::None),
                    ("-V", FlagArgType::None),
                    ("--version", FlagArgType::None),
                    ("-n", FlagArgType::None),
                    ("--numeric", FlagArgType::None),
                    ("-r", FlagArgType::None),
                    ("--resolve", FlagArgType::None),
                    ("-a", FlagArgType::None),
                    ("--all", FlagArgType::None),
                    ("-l", FlagArgType::None),
                    ("--listening", FlagArgType::None),
                    ("-o", FlagArgType::None),
                    ("--options", FlagArgType::None),
                    ("-e", FlagArgType::None),
                    ("--extended", FlagArgType::None),
                    ("-m", FlagArgType::None),
                    ("--memory", FlagArgType::None),
                    ("-p", FlagArgType::None),
                    ("--processes", FlagArgType::None),
                    ("-i", FlagArgType::None),
                    ("--info", FlagArgType::None),
                    ("-s", FlagArgType::None),
                    ("--summary", FlagArgType::None),
                    ("-4", FlagArgType::None),
                    ("--ipv4", FlagArgType::None),
                    ("-6", FlagArgType::None),
                    ("--ipv6", FlagArgType::None),
                    ("-0", FlagArgType::None),
                    ("--packet", FlagArgType::None),
                    ("-t", FlagArgType::None),
                    ("--tcp", FlagArgType::None),
                    ("-M", FlagArgType::None),
                    ("--mptcp", FlagArgType::None),
                    ("-S", FlagArgType::None),
                    ("--sctp", FlagArgType::None),
                    ("-u", FlagArgType::None),
                    ("--udp", FlagArgType::None),
                    ("-d", FlagArgType::None),
                    ("--dccp", FlagArgType::None),
                    ("-w", FlagArgType::None),
                    ("--raw", FlagArgType::None),
                    ("-x", FlagArgType::None),
                    ("--unix", FlagArgType::None),
                    ("--tipc", FlagArgType::None),
                    ("--vsock", FlagArgType::None),
                    ("-f", FlagArgType::String),
                    ("--family", FlagArgType::String),
                    ("-A", FlagArgType::String),
                    ("--query", FlagArgType::String),
                    ("--socket", FlagArgType::String),
                    ("-Z", FlagArgType::None),
                    ("--context", FlagArgType::None),
                    ("-z", FlagArgType::None),
                    ("--contexts", FlagArgType::None),
                    ("-b", FlagArgType::None),
                    ("--bpf", FlagArgType::None),
                    ("-E", FlagArgType::None),
                    ("--events", FlagArgType::None),
                    ("-H", FlagArgType::None),
                    ("--no-header", FlagArgType::None),
                    ("-O", FlagArgType::None),
                    ("--oneline", FlagArgType::None),
                    ("--tipcinfo", FlagArgType::None),
                    ("--tos", FlagArgType::None),
                    ("--cgroup", FlagArgType::None),
                    ("--inet-sockopt", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("fd") {
        return Some((
            "fd",
            1,
            CommandConfig {
                flags: &[
                    ("-h", FlagArgType::None),
                    ("--help", FlagArgType::None),
                    ("-V", FlagArgType::None),
                    ("--version", FlagArgType::None),
                    ("-H", FlagArgType::None),
                    ("--hidden", FlagArgType::None),
                    ("-I", FlagArgType::None),
                    ("--no-ignore", FlagArgType::None),
                    ("--no-ignore-vcs", FlagArgType::None),
                    ("--no-ignore-parent", FlagArgType::None),
                    ("-s", FlagArgType::None),
                    ("--case-sensitive", FlagArgType::None),
                    ("-i", FlagArgType::None),
                    ("--ignore-case", FlagArgType::None),
                    ("-g", FlagArgType::None),
                    ("--glob", FlagArgType::None),
                    ("--regex", FlagArgType::None),
                    ("-F", FlagArgType::None),
                    ("--fixed-strings", FlagArgType::None),
                    ("-a", FlagArgType::None),
                    ("--absolute-path", FlagArgType::None),
                    ("-L", FlagArgType::None),
                    ("--follow", FlagArgType::None),
                    ("-p", FlagArgType::None),
                    ("--full-path", FlagArgType::None),
                    ("-0", FlagArgType::None),
                    ("--print0", FlagArgType::None),
                    ("-d", FlagArgType::Number),
                    ("--max-depth", FlagArgType::Number),
                    ("--min-depth", FlagArgType::Number),
                    ("--exact-depth", FlagArgType::Number),
                    ("-t", FlagArgType::String),
                    ("--type", FlagArgType::String),
                    ("-e", FlagArgType::String),
                    ("--extension", FlagArgType::String),
                    ("-S", FlagArgType::String),
                    ("--size", FlagArgType::String),
                    ("--changed-within", FlagArgType::String),
                    ("--changed-before", FlagArgType::String),
                    ("-o", FlagArgType::String),
                    ("--owner", FlagArgType::String),
                    ("-E", FlagArgType::String),
                    ("--exclude", FlagArgType::String),
                    ("--ignore-file", FlagArgType::String),
                    ("-c", FlagArgType::String),
                    ("--color", FlagArgType::String),
                    ("-j", FlagArgType::Number),
                    ("--threads", FlagArgType::Number),
                    ("--max-buffer-time", FlagArgType::String),
                    ("--max-results", FlagArgType::Number),
                    ("-1", FlagArgType::None),
                    ("-q", FlagArgType::None),
                    ("--quiet", FlagArgType::None),
                    ("--show-errors", FlagArgType::None),
                    ("--strip-cwd-prefix", FlagArgType::None),
                    ("--one-file-system", FlagArgType::None),
                    ("--prune", FlagArgType::None),
                    ("--search-path", FlagArgType::String),
                    ("--base-directory", FlagArgType::String),
                    ("--path-separator", FlagArgType::String),
                    ("--batch-size", FlagArgType::Number),
                    ("--no-require-git", FlagArgType::None),
                    ("--hyperlink", FlagArgType::String),
                    ("--and", FlagArgType::String),
                    ("--format", FlagArgType::String),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if words.get(0).map(String::as_str) == Some("fdfind") {
        return Some((
            "fdfind",
            1,
            CommandConfig {
                flags: &[
                    ("-h", FlagArgType::None),
                    ("--help", FlagArgType::None),
                    ("-V", FlagArgType::None),
                    ("--version", FlagArgType::None),
                    ("-H", FlagArgType::None),
                    ("--hidden", FlagArgType::None),
                    ("-I", FlagArgType::None),
                    ("--no-ignore", FlagArgType::None),
                    ("--no-ignore-vcs", FlagArgType::None),
                    ("--no-ignore-parent", FlagArgType::None),
                    ("-s", FlagArgType::None),
                    ("--case-sensitive", FlagArgType::None),
                    ("-i", FlagArgType::None),
                    ("--ignore-case", FlagArgType::None),
                    ("-g", FlagArgType::None),
                    ("--glob", FlagArgType::None),
                    ("--regex", FlagArgType::None),
                    ("-F", FlagArgType::None),
                    ("--fixed-strings", FlagArgType::None),
                    ("-a", FlagArgType::None),
                    ("--absolute-path", FlagArgType::None),
                    ("-L", FlagArgType::None),
                    ("--follow", FlagArgType::None),
                    ("-p", FlagArgType::None),
                    ("--full-path", FlagArgType::None),
                    ("-0", FlagArgType::None),
                    ("--print0", FlagArgType::None),
                    ("-d", FlagArgType::Number),
                    ("--max-depth", FlagArgType::Number),
                    ("--min-depth", FlagArgType::Number),
                    ("--exact-depth", FlagArgType::Number),
                    ("-t", FlagArgType::String),
                    ("--type", FlagArgType::String),
                    ("-e", FlagArgType::String),
                    ("--extension", FlagArgType::String),
                    ("-S", FlagArgType::String),
                    ("--size", FlagArgType::String),
                    ("--changed-within", FlagArgType::String),
                    ("--changed-before", FlagArgType::String),
                    ("-o", FlagArgType::String),
                    ("--owner", FlagArgType::String),
                    ("-E", FlagArgType::String),
                    ("--exclude", FlagArgType::String),
                    ("--ignore-file", FlagArgType::String),
                    ("-c", FlagArgType::String),
                    ("--color", FlagArgType::String),
                    ("-j", FlagArgType::Number),
                    ("--threads", FlagArgType::Number),
                    ("--max-buffer-time", FlagArgType::String),
                    ("--max-results", FlagArgType::Number),
                    ("-1", FlagArgType::None),
                    ("-q", FlagArgType::None),
                    ("--quiet", FlagArgType::None),
                    ("--show-errors", FlagArgType::None),
                    ("--strip-cwd-prefix", FlagArgType::None),
                    ("--one-file-system", FlagArgType::None),
                    ("--prune", FlagArgType::None),
                    ("--search-path", FlagArgType::String),
                    ("--base-directory", FlagArgType::String),
                    ("--path-separator", FlagArgType::String),
                    ("--batch-size", FlagArgType::Number),
                    ("--no-require-git", FlagArgType::None),
                    ("--hyperlink", FlagArgType::String),
                    ("--and", FlagArgType::String),
                    ("--format", FlagArgType::String),
                ],
                respects_double_dash: true,
            },
        ));
    }
    if cfg!(feature = "anthropic_internal") && words.get(0).map(String::as_str) == Some("aki") {
        return Some((
            "aki",
            1,
            CommandConfig {
                flags: &[
                    ("-h", FlagArgType::None),
                    ("--help", FlagArgType::None),
                    ("-k", FlagArgType::None),
                    ("--keyword", FlagArgType::None),
                    ("-s", FlagArgType::None),
                    ("--semantic", FlagArgType::None),
                    ("--no-adaptive", FlagArgType::None),
                    ("-n", FlagArgType::Number),
                    ("--limit", FlagArgType::Number),
                    ("-o", FlagArgType::Number),
                    ("--offset", FlagArgType::Number),
                    ("--source", FlagArgType::String),
                    ("--exclude-source", FlagArgType::String),
                    ("-a", FlagArgType::String),
                    ("--after", FlagArgType::String),
                    ("-b", FlagArgType::String),
                    ("--before", FlagArgType::String),
                    ("--collection", FlagArgType::String),
                    ("--drive", FlagArgType::String),
                    ("--folder", FlagArgType::String),
                    ("--descendants", FlagArgType::None),
                    ("-m", FlagArgType::String),
                    ("--meta", FlagArgType::String),
                    ("-t", FlagArgType::String),
                    ("--threshold", FlagArgType::String),
                    ("--kw-weight", FlagArgType::String),
                    ("--sem-weight", FlagArgType::String),
                    ("-j", FlagArgType::None),
                    ("--json", FlagArgType::None),
                    ("-c", FlagArgType::None),
                    ("--chunk", FlagArgType::None),
                    ("--preview", FlagArgType::None),
                    ("-d", FlagArgType::None),
                    ("--full-doc", FlagArgType::None),
                    ("-v", FlagArgType::None),
                    ("--verbose", FlagArgType::None),
                    ("--stats", FlagArgType::None),
                    ("-S", FlagArgType::Number),
                    ("--summarize", FlagArgType::Number),
                    ("--explain", FlagArgType::None),
                    ("--examine", FlagArgType::String),
                    ("--url", FlagArgType::String),
                    ("--multi-turn", FlagArgType::Number),
                    ("--multi-turn-model", FlagArgType::String),
                    ("--multi-turn-context", FlagArgType::String),
                    ("--no-rerank", FlagArgType::None),
                    ("--audit", FlagArgType::None),
                    ("--local", FlagArgType::None),
                    ("--staging", FlagArgType::None),
                ],
                respects_double_dash: true,
            },
        ));
    }
    None
}

static HOSTNAME_READ_ONLY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^hostname(?:\s+(?:-[A-Za-z]|--[A-Za-z-]+))*\s*$")
        .expect("valid hostname read-only regex")
});
/// Maps to: CC `READONLY_COMMAND_REGEXES` `find` entry
/// (`readOnlyValidation.ts:1565-1569`), tested on the command text as CC
/// does, so an operator, substitution or brace character anywhere fails it,
/// quoted or not, and so does a dangerous flag starting at any position.
/// The negative lookahead makes it an ECMAScript regex (`regress`): `\s` is
/// JS whitespace and `\b` ASCII, as in JS. Without the `u` flag JS matches
/// code units; every class here takes both halves of a surrogate pair or
/// neither, so matching characters gives the same answer.
static FIND_READ_ONLY_RE: LazyLock<regress::Regex> = LazyLock::new(|| {
    regress::Regex::new(
        r"^find(?:\s+(?:\\[()]|(?!-delete\b|-exec\b|-execdir\b|-ok\b|-okdir\b|-fprint0?\b|-fls\b|-fprintf\b)[^<>()$`|{}&;\n\r\s]|\s)+)?$",
    )
    .expect("valid find read-only regex")
});
/// Maps to: CC `READONLY_COMMAND_REGEXES` `cd` entry
/// (`readOnlyValidation.ts:1561-1562`): one single-quoted, double-quoted or
/// bare word, tested on the command text. A backslash, a quote joined to a
/// bare word and an unterminated quote all fail it. `regress`, so `\s` is JS
/// whitespace; the classes take both halves of a surrogate pair or neither,
/// so matching characters answers as JS's code units do.
static CD_READ_ONLY_RE: LazyLock<regress::Regex> = LazyLock::new(|| {
    regress::Regex::new(r#"^cd(?:\s+(?:'[^']*'|"[^"]*"|[^\s;|&`$(){}><#\\]+))?$"#)
        .expect("valid cd read-only regex")
});
/// Maps to: CC `READONLY_COMMAND_REGEXES` `ls` entry
/// (`readOnlyValidation.ts:1563-1564`), tested on the command text, so an
/// operator, substitution, brace or newline character anywhere fails it,
/// quoted or escaped. `regress` as for `cd`.
static LS_READ_ONLY_RE: LazyLock<regress::Regex> = LazyLock::new(|| {
    regress::Regex::new(r"^ls(?:\s+[^<>()$`|{}&;\n\r]*)?$").expect("valid ls read-only regex")
});
/// Maps to: CC `isCommandReadOnly`'s git flag checks
/// (`readOnlyValidation.ts:1726`, `:1734`, `:1744`), JS `\s`.
static GIT_INLINE_CONFIG_FLAG_RE: LazyLock<regress::Regex> =
    LazyLock::new(|| regress::Regex::new(r"\s-c[\s=]").expect("valid git -c regex"));
static GIT_EXEC_PATH_FLAG_RE: LazyLock<regress::Regex> = LazyLock::new(|| {
    regress::Regex::new(r"\s--exec-path[\s=]").expect("valid git --exec-path regex")
});
static GIT_CONFIG_ENV_FLAG_RE: LazyLock<regress::Regex> = LazyLock::new(|| {
    regress::Regex::new(r"\s--config-env[\s=]").expect("valid git --config-env regex")
});
static ECHO_READ_ONLY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?s)^echo(?:\s+(?:'[^']*'|"[^"$<>\n\r]*"|[^|;&`$(){}><#\\!"'\s]+))*(?:\s+2>&1)?\s*$"#,
    )
    .expect("valid echo read-only regex")
});

/// Maps to: CC `READONLY_COMMANDS` (readOnlyValidation.ts:1432) — commands
/// with no side-effecting flags at all; arbitrary arguments are safe once
/// the metacharacter gate has passed.
const READONLY_COMMANDS: &[&str] = &[
    // Time and date
    "cal", "uptime", // File content viewing
    "cat", "head", "tail", "wc", "stat", "strings", "hexdump", "od", "nl", // System info
    "id", "uname", "free", "df", "du", "locale", "groups", "nproc",
    // Path information
    "basename", "dirname", "realpath", "readlink", // Text processing
    "cut", "paste", "tr", "column", "tac", "rev", "fold", "expand", "unexpand", "fmt", "comm",
    "cmp", "numfmt", // File comparison
    "diff",   // true and false, used to silence or create errors
    "true", "false", // Misc. safe commands
    "sleep", "which", "type", "expr", "test", "getconf", "seq", "tsort", "pr",
];

/// Maps to CC `isCommandSafeViaFlagParsing(...)`'s shell-quote token
/// projection (`readOnlyValidation.ts:1250-1268`, variables kept). Compound
/// splitting remains owned by `utils/bash/commands.rs`.
fn parse_read_only_words(command: &str) -> Option<Vec<String>> {
    crate::utils::bash::shell_quote::try_parse_shell_command(
        command,
        Some(&|env: &str| Some(format!("${env}"))),
    )
    .ok()?
    .into_iter()
    .map(|entry| match entry {
        crate::utils::bash::shell_quote::ParseEntry::String(value)
        | crate::utils::bash::shell_quote::ParseEntry::Glob(value) => Some(value),
        crate::utils::bash::shell_quote::ParseEntry::Operator(_)
        | crate::utils::bash::shell_quote::ParseEntry::Comment(_) => None,
    })
    .collect()
}

/// Maps to CC `containsUnquotedExpansion(command)`.
fn contains_unquoted_expansion(command: &str) -> bool {
    let chars = command.chars().collect::<Vec<_>>();
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut escaped = false;
    for (index, character) in chars.iter().copied().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' && !in_single_quote {
            escaped = true;
            continue;
        }
        if character == '\'' && !in_double_quote {
            in_single_quote = !in_single_quote;
            continue;
        }
        if character == '"' && !in_single_quote {
            in_double_quote = !in_double_quote;
            continue;
        }
        if in_single_quote {
            continue;
        }
        if character == '$'
            && chars
                .get(index + 1)
                .is_some_and(|next| next.is_ascii_alphanumeric() || "_@*#?!$-".contains(*next))
        {
            return true;
        }
        if !in_double_quote && matches!(character, '?' | '*' | '[' | ']') {
            return true;
        }
    }
    false
}

fn private_command_is_dangerous(name: &str, raw: &str, args: &[String]) -> bool {
    match name {
        "sed" => !super::sed_validation::sed_command_is_allowed_by_allowlist(
            raw,
            super::sed_validation::SedValidationOptions {
                allow_file_writes: false,
            },
        ),
        "ps" => args.iter().any(|argument| {
            !argument.starts_with('-')
                && !argument.is_empty()
                && argument.bytes().all(|byte| byte.is_ascii_alphabetic())
                && argument.contains('e')
        }),
        "date" => {
            const FLAGS_WITH_ARGS: &[&str] = &[
                "-d",
                "--date",
                "-r",
                "--reference",
                "--iso-8601",
                "--rfc-3339",
            ];
            let mut index = 0usize;
            while index < args.len() {
                let token = args[index].as_str();
                if token.starts_with("--") && token.contains('=') {
                    index += 1;
                } else if token.starts_with('-') {
                    index += if FLAGS_WITH_ARGS.contains(&token) {
                        2
                    } else {
                        1
                    };
                } else {
                    if !token.starts_with('+') {
                        return true;
                    }
                    index += 1;
                }
            }
            false
        }
        "lsof" => args
            .iter()
            .any(|argument| argument == "+m" || argument.starts_with("+m")),
        "tput" => {
            const DANGEROUS: &[&str] = &[
                "init", "reset", "rs1", "rs2", "rs3", "is1", "is2", "is3", "iprog", "if", "rf",
                "clear", "flash", "mc0", "mc4", "mc5", "mc5i", "mc5p", "pfkey", "pfloc", "pfx",
                "pfxl", "smcup", "rmcup",
            ];
            let mut index = 0usize;
            let mut after_double_dash = false;
            while index < args.len() {
                let token = args[index].as_str();
                if token == "--" {
                    after_double_dash = true;
                    index += 1;
                } else if !after_double_dash && token.starts_with('-') {
                    if token == "-S"
                        || (!token.starts_with("--") && token.len() > 2 && token.contains('S'))
                    {
                        return true;
                    }
                    index += if token == "-T" { 2 } else { 1 };
                } else {
                    if DANGEROUS.contains(&token) {
                        return true;
                    }
                    index += 1;
                }
            }
            false
        }
        _ => false,
    }
}

fn validate_private_allowlist_command(raw: &str, words: &[String]) -> Option<bool> {
    let (name, command_tokens, config) = private_command_config(words)?;
    if cfg!(windows) && name == "xargs" {
        return Some(false);
    }
    let targets = ["echo", "printf", "wc", "grep", "head", "tail"];
    let valid = crate::utils::shell::read_only_command_validation::validate_flags(
        words,
        command_tokens,
        config,
        crate::utils::shell::read_only_command_validation::ValidateFlagsOptions {
            command_name: words.first().map(String::as_str),
            raw_command: Some(raw),
            xargs_target_commands: (name == "xargs").then_some(targets.as_slice()),
        },
    );
    if !valid {
        return Some(false);
    }
    if name == "hostname" && !HOSTNAME_READ_ONLY_RE.is_match(raw) {
        return Some(false);
    }
    Some(!private_command_is_dangerous(
        name,
        raw,
        &words[command_tokens..],
    ))
}

fn raw_make_regex_safe(command: &str, expected_name: &str) -> bool {
    let mut parts = command.splitn(2, char::is_whitespace);
    if parts.next() != Some(expected_name) {
        return false;
    }
    !command.chars().any(|character| {
        matches!(
            character,
            '<' | '>' | '(' | ')' | '$' | '`' | '|' | '{' | '}' | '&' | ';' | '\n' | '\r'
        )
    })
}

fn uniq_regex_safe(args: &[&str]) -> bool {
    let mut index = 0usize;
    while index < args.len() {
        let token = args[index];
        let short_letters = token.starts_with('-')
            && !token.starts_with("--")
            && token.len() > 1
            && token[1..].bytes().all(|byte| byte.is_ascii_alphabetic());
        let long = token.starts_with("--")
            && token.len() > 2
            && token[2..].split_once('=').map_or(
                token[2..]
                    .bytes()
                    .all(|byte| byte.is_ascii_alphabetic() || byte == b'-'),
                |(flag, value)| {
                    !value.is_empty()
                        && flag
                            .bytes()
                            .all(|byte| byte.is_ascii_alphabetic() || byte == b'-')
                },
            );
        if !short_letters && !long {
            return false;
        }
        if matches!(token, "-f" | "-s" | "-w")
            && args.get(index + 1).is_some_and(|value| {
                !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
            })
        {
            index += 2;
        } else {
            index += 1;
        }
    }
    true
}

/// The `READONLY_COMMAND_REGEXES` entries (`readOnlyValidation.ts:1509-1570`)
/// other than `cd`, `ls` and `find`, still decided on shell-quote words
/// rather than CC's regex on the command text: a command whose words do not
/// parse, or hold an operator or comment, matches none of them. The
/// differences from CC are listed in `docs/BASH_LEGACY_GATE_T10.md`, in the
/// read-only survey of the T10a-4 section.
fn regex_allowlist_command(raw: &str) -> bool {
    let Some(words) = parse_read_only_words(raw) else {
        return false;
    };
    let Some((first, rest)) = words.split_first() else {
        return false;
    };
    let first = first.as_str();
    let rest = rest.iter().map(String::as_str).collect::<Vec<_>>();
    let rest = rest.as_slice();
    for external in ["docker ps", "docker images"] {
        if (raw == external || raw.starts_with(&format!("{external} ")))
            && !raw.chars().any(|character| {
                matches!(
                    character,
                    '<' | '>' | '(' | ')' | '$' | '`' | '|' | '{' | '}' | '&' | ';' | '\n' | '\r'
                )
            })
        {
            return true;
        }
    }
    if READONLY_COMMANDS.contains(&first) {
        return raw_make_regex_safe(raw, first);
    }
    match first {
        "echo" => ECHO_READ_ONLY_RE.is_match(raw),
        "claude" => matches!(raw.trim(), "claude -h" | "claude --help"),
        "uniq" => uniq_regex_safe(rest),
        "pwd" | "whoami" | "alias" => rest.is_empty(),
        "node" => matches!(rest, ["-v"] | ["--version"]),
        "python" | "python3" => rest == ["--version"],
        "history" => {
            rest.is_empty()
                || matches!(rest, [value] if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        }
        "arch" => rest.is_empty() || matches!(rest, ["-h"] | ["--help"]),
        "ip" => rest == ["addr"],
        "ifconfig" => {
            rest.is_empty()
                || matches!(rest, [name] if name.bytes().next().is_some_and(|byte| byte.is_ascii_alphabetic())
                    && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')))
        }
        "jq" => {
            !rest.is_empty()
                && rest.iter().any(|argument| !argument.starts_with('-'))
                && !rest.iter().any(|argument| {
                    matches!(
                        *argument,
                        "-f" | "--from-file"
                            | "--rawfile"
                            | "--slurpfile"
                            | "--run-tests"
                            | "-L"
                            | "--library-path"
                            | "env"
                    ) || argument.starts_with("--from-file=")
                        || argument.starts_with("--rawfile=")
                        || argument.starts_with("--slurpfile=")
                        || argument.starts_with("--library-path=")
                        || argument.contains("$ENV")
                })
                && !raw.contains('`')
        }
        _ => false,
    }
}

/// Maps to: CC `isCommandSafeViaFlagParsing(command)`
/// (`readOnlyValidation.ts:1246-1408`): the `COMMAND_ALLOWLIST` half of the
/// read-only check. Shell-quote words with variables kept and globs as their
/// pattern (`:1250-1261`); any operator or comment fails it (`:1266-1269`),
/// as does a command no map holds (`:1302-1304`). The shared Git/GH/Docker/
/// rg/pyright maps (`utils/shell/readOnlyCommandValidation.ts`) and the
/// private ones are looked up by their owners; each runs CC's `git
/// ls-remote` and `$`/brace checks (`:1306-1369`), `validateFlags`
/// (`:1372-1381`), the `hostname` regex and the callbacks (`:1383`,
/// `:1397-1405`).
fn is_command_safe_via_flag_parsing(command: &str) -> bool {
    let Some(tokens) = parse_read_only_words(command) else {
        return false;
    };
    let Some(name) = tokens.first() else {
        return false;
    };
    let valid = match crate::utils::shell::read_only_command_validation::validate_shared_command(
        command,
        &tokens,
        cfg!(feature = "anthropic_internal"),
    ) {
        Some(valid) => valid,
        None => {
            // CC `:1351-1369`; the private maps are all single-word.
            if tokens.iter().skip(1).any(|token| {
                token.contains('$')
                    || (token.contains('{') && (token.contains(',') || token.contains("..")))
            }) {
                return false;
            }
            match validate_private_allowlist_command(command, &tokens) {
                Some(valid) => valid,
                None => return false,
            }
        }
    };
    // CC `:1386-1396`, for every map. Only `hostname` has a `regex`, which
    // admits neither a backtick nor a newline.
    valid
        && !command.contains('`')
        && !(matches!(name.as_str(), "rg" | "grep") && command.contains(['\n', '\r']))
}

/// Maps to: CC `READONLY_COMMAND_REGEXES` (`readOnlyValidation.ts:1509-1570`)
/// as the loop of `isCommandReadOnly` tests it (`:1719-1720`): does any
/// entry match the command text.
fn matches_read_only_command_regexes(command: &str) -> bool {
    CD_READ_ONLY_RE.find(command).is_some()
        || LS_READ_ONLY_RE.find(command).is_some()
        || FIND_READ_ONLY_RE.find(command).is_some()
        || regex_allowlist_command(command)
}

/// Maps to: CC `isCommandReadOnly(command)` (`readOnlyValidation.ts:1678-1752`).
fn is_command_read_only(command: &str) -> bool {
    // CC `:1682-1686`: JS trim, then a trailing ` 2>&1` comes off the text.
    let mut test_command = command.js_trim();
    if let Some(stripped) = test_command.strip_suffix(" 2>&1") {
        test_command = stripped.js_trim();
    }
    // CC `:1690-1708`.
    if crate::utils::shell::read_only_command_validation::contains_vulnerable_unc_path(test_command)
        || contains_unquoted_expansion(test_command)
    {
        return false;
    }
    // CC `:1715-1717`.
    if is_command_safe_via_flag_parsing(test_command) {
        return true;
    }
    // CC `:1719-1750`: a regex-matched command naming `git` is refused with
    // a `-c`, `--exec-path` or `--config-env` flag, whatever the command.
    matches_read_only_command_regexes(test_command)
        && !(test_command.contains("git")
            && (GIT_INLINE_CONFIG_FLAG_RE.find(test_command).is_some()
                || GIT_EXEC_PATH_FLAG_RE.find(test_command).is_some()
                || GIT_CONFIG_ENV_FLAG_RE.find(test_command).is_some()))
}

/// Maps to CC `commandHasAnyGit(command)`.
fn command_has_any_git(command: &str) -> bool {
    crate::utils::bash::commands::split_command_deprecated(command)
        .into_iter()
        .any(|subcommand| super::bash_permissions::is_normalized_git_command(subcommand.trim()))
}

/// Maps to CC `isGitInternalPath(path)`.
fn is_git_internal_path(path: &str) -> bool {
    let normalized = path
        .strip_prefix("./")
        .or_else(|| path.strip_prefix('/'))
        .unwrap_or(path);
    normalized == "HEAD"
        || ["objects", "refs", "hooks"].iter().any(|directory| {
            normalized == *directory || normalized.starts_with(&format!("{directory}/"))
        })
}

/// Maps to CC `extractWritePathsFromSubcommand(subcommand)`
/// (`readOnlyValidation.ts:1795-1822`).
fn extract_write_paths_from_subcommand(subcommand: &str) -> Vec<String> {
    let Ok(entries) = crate::utils::bash::shell_quote::try_parse_shell_command(
        subcommand,
        Some(&|env: &str| Some(format!("${env}"))),
    ) else {
        return Vec::new();
    };
    let tokens = entries
        .into_iter()
        .filter_map(|entry| match entry {
            crate::utils::bash::shell_quote::ParseEntry::String(value) => Some(value),
            _ => None,
        })
        .collect::<Vec<_>>();
    let Some(command) = tokens
        .first()
        .and_then(|command| super::path_validation::PathCommand::parse(command))
    else {
        return Vec::new();
    };
    if !matches!(
        super::path_validation::command_operation_type(command),
        crate::utils::permissions::path_validation::FileOperationType::Write
            | crate::utils::permissions::path_validation::FileOperationType::Create
    ) || matches!(
        command,
        super::path_validation::PathCommand::Rm
            | super::path_validation::PathCommand::Rmdir
            | super::path_validation::PathCommand::Sed
    ) {
        return Vec::new();
    }
    super::path_validation::extract_paths(command, &tokens[1..])
}

/// Maps to CC `commandWritesToGitInternalPaths(command)`.
fn command_writes_to_git_internal_paths(command: &str) -> bool {
    crate::utils::bash::commands::split_command_deprecated(command)
        .into_iter()
        .any(|subcommand| {
            let subcommand = subcommand.trim();
            extract_write_paths_from_subcommand(subcommand)
                .iter()
                .any(|path| is_git_internal_path(path))
                || crate::utils::bash::commands::extract_output_redirections(subcommand)
                    .redirections
                    .iter()
                    .any(|redirection| is_git_internal_path(&redirection.target))
        })
}

fn is_bare_git_repo(cwd: &std::path::Path) -> bool {
    let valid_dot_git = cwd.join(".git");
    if valid_dot_git.join("HEAD").is_file() || valid_dot_git.is_file() {
        return false;
    }
    cwd.join("HEAD").is_file() || cwd.join("objects").is_dir() || cwd.join("refs").is_dir()
}

/// Maps to CC `checkReadOnlyConstraints(...)` reduced to the
/// `behavior === 'allow'` boolean consumed by `BashTool.isReadOnly(input)`.
///
/// CC reads `getCwd()` inside, for the bare-repo check (`git.ts:878`) and for
/// `getCwd() !== getOriginalCwd()` (`readOnlyValidation.ts:1959`); `cwd` is
/// that value. Callers pass `utils::cwd::get_cwd()` or the permission check's
/// context cwd (inside an agent, the override the `utils::cwd` task-local
/// also carries), never the process cwd.
///
/// `command` is `input.command` untrimmed, as `readOnlyValidation.ts:1880`
/// reads it, so the security check sees leading and trailing characters.
pub(crate) fn check_read_only_constraints(command: &str, cwd: &std::path::Path) -> bool {
    if command.is_empty()
        // CC `:1883`, variables kept.
        || crate::utils::bash::shell_quote::try_parse_shell_command(
            command,
            Some(&|env: &str| Some(format!("${env}"))),
        )
        .is_err()
        || !matches!(
            super::bash_security::bash_command_is_safe_deprecated(command),
            crate::utils::permissions::permission_result::PermissionResult::Passthrough { .. }
        )
        || crate::utils::shell::read_only_command_validation::contains_vulnerable_unc_path(command)
    {
        return false;
    }

    let has_git = command_has_any_git(command);
    if has_git && super::bash_permissions::command_has_any_cd(command) {
        return false;
    }
    if has_git && is_bare_git_repo(cwd) {
        return false;
    }
    if has_git && command_writes_to_git_internal_paths(command) {
        return false;
    }
    // CC `readOnlyValidation.ts:1958`: `SandboxManager.isSandboxingEnabled()`
    // (platform, dependencies, enabled platforms and the setting), not the
    // setting alone.
    if has_git
        && crate::utils::sandbox::sandbox_adapter::is_sandboxing_enabled()
        && cwd != crate::bootstrap::state::get_original_cwd()
    {
        return false;
    }

    let subcommands = crate::utils::bash::commands::split_command_deprecated(command);
    !subcommands.is_empty()
        && subcommands.iter().all(|subcommand| {
            matches!(
                super::bash_security::bash_command_is_safe_deprecated(subcommand),
                crate::utils::permissions::permission_result::PermissionResult::Passthrough { .. }
            ) && is_command_read_only(subcommand)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};

    #[test]
    fn check_read_only_constraints_allows_plain_read_only_commands() {
        for command in [
            "cat foo.txt",
            "head -n 50 src/main.rs",
            "git status",
            "git diff HEAD~1",
            "git branch",
            "git branch -a --verbose",
            "grep -r pattern src",
            "rg -n pattern src",
            "docker ps",
            "docker ps -a",
            "uname -a",
            "sort file.txt",
            "date",
            "head -n 5 \"my file.txt\"",
            "rg -n \"foo|bar\" src",
            "cat a | head -n 1",
            "git status && git diff",
            "ls -la",
            "find . -name \"*.rs\"",
            "sed -n \"1,2p\" f",
            "echo -e x",
            "pwd",
        ] {
            assert!(
                check_read_only_constraints(command, &std::env::current_dir().unwrap()),
                "expected allow: {command}"
            );
        }
    }

    /// CC's `find` entry in `READONLY_COMMAND_REGEXES`
    /// (`readOnlyValidation.ts:1565-1569`) runs on the command text: an
    /// operator character anywhere (here inside the quotes shell-quote keeps
    /// apart, `"a""b" ' & 'rm '`) fails it, as does a dangerous flag starting
    /// at any position (`a-delete`), braces, and an unescaped parenthesis.
    /// Expected values are CC 2.1.88's `checkReadOnlyConstraints({ command },
    /// false)` under Bun (`allow` is `true`, `passthrough` is `false`).
    #[test]
    fn find_read_only_regex_matches_official() {
        let cases = [
            ("find . -name \"*.rs\"", true),
            ("find \"a\"\"b\" ' & 'rm '", false),
            ("find . -name a-delete", false),
            ("find . -newer x -delete", false),
            ("find . \\( -name a \\)", true),
            ("find . -name '{a,b}'", false),
            ("find . -name 'a b'", true),
            ("find . -fprint0x", true),
            ("find . -fprint0 out", false),
            ("find . -name \u{e9}", true),
            ("find .", true),
            ("find", true),
            ("find . -name x-execdir", false),
            ("find . -name 'a|b'", false),
            ("find . -name \"a;b\"", false),
            ("find . -name a\\;b", false),
            ("find . -type f -o -name '*.md'", true),
            ("find . -okdir", false),
            ("find . -oknot", true),
            ("find .\t-name a", true),
            ("find . -name a\u{a0}b", false),
        ];
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(
            cases.map(|(command, _)| (command, check_read_only_constraints(command, &cwd))),
            cases
        );
    }

    /// `isCommandReadOnly` (`readOnlyValidation.ts:1678-1752`) tests CC's
    /// `cd` and `ls` regexes (`:1561-1564`) on the command text: `cd` takes
    /// one quoted or bare word, an escape or a quote joined to a word fails
    /// it, and `ls` fails on an operator, substitution or brace character
    /// anywhere, quoted or escaped. A command those regexes (or any other
    /// entry) match is still refused when it names `git` and has a `-c`,
    /// `--exec-path` or `--config-env` flag (`:1726-1747`), whatever the
    /// command. `isCommandSafeViaFlagParsing` refuses a newline in an `rg`
    /// or `grep` command (`:1390-1396`), the shared `rg` map included.
    /// Expected values are CC 2.1.88's `checkReadOnlyConstraints({ command },
    /// commandHasAnyCd(command))` under Bun (`allow` is `true`).
    #[test]
    fn cd_ls_regexes_and_git_flag_checks_match_official() {
        let cases = [
            ("cd", true),
            ("cd a", true),
            ("cd 'a b'", true),
            ("cd \"a b\"", true),
            ("cd \"\"", true),
            ("cd ''", true),
            ("cd \\(", false),
            ("cd \\)", false),
            ("cd a\\ b", false),
            ("cd ''x", true),
            ("cd a'b c'", false),
            ("cd 'a'\"b\"", true),
            ("cd \" [a]", false),
            ("cd \" a..b", false),
            ("cd \"a b\"\"", false),
            ("cd ' \\ a", false),
            ("cd .claude/settings.json'a b'", false),
            ("cd a b", false),
            ("cd 'a b' c", false),
            ("cd \"a;b\"", true),
            ("cd 'a|b'", true),
            ("cd \"a#b\"", true),
            ("cd a#b", false),
            ("cd #x", false),
            ("cd a 2>&1", true),
            ("cd\ta", true),
            ("cd\u{a0}a", false),
            ("cd\u{feff}a", false),
            ("cd\u{85}a", false),
            ("cd a\u{85}", true),
            ("cd -", true),
            ("cd ~", true),
            ("cd ..", true),
            ("cd /tmp", true),
            ("ls", true),
            ("ls -la", true),
            ("ls \\(", false),
            ("ls \\)", false),
            ("ls 0 \\)", false),
            ("ls a..b \\)", false),
            ("ls cat \\( cd", false),
            ("ls \\( \"a\\\"b\" a", false),
            ("ls \\( 1 \"a b\"", false),
            ("ls \\( \u{1f600}", false),
            ("ls \" 2> &1\"x\" y \"a b\"", false),
            ("ls -\" 2> &1 \"a\\\"b\"", false),
            ("ls 'a;b'", false),
            ("ls \"a|b\"", false),
            ("ls a\\;b", false),
            ("ls \"{a}\"", false),
            ("ls '(x)'", false),
            ("ls a\\ b", false),
            ("ls 'a b'", true),
            ("ls a#b", false),
            ("ls #x", false),
            ("ls a #b", false),
            ("ls \"a\" #c", false),
            ("ls a 2>&1", true),
            ("ls -la 2>&1", true),
            ("ls\tfoo", true),
            ("ls\u{85}x", false),
            ("ls\u{feff}x", false),
            ("ls a\u{85}", true),
            ("ls ~", true),
            ("ls ..", true),
            ("ls 'a\nb'", false),
            ("find . #x", false),
            ("find . -name a#b", false),
            ("find . 2>&1", true),
            ("diff -c - .git", false),
            ("cat git -c x", false),
            ("cat -c=x .gitignore", false),
            ("cat x --exec-path=y git", false),
            ("cat x --config-env=a git", false),
            ("cat --exec-path git", false),
            ("ls --config-env git", false),
            ("ls -c git", false),
            ("cat x -c", true),
            ("head -c 10 .gitignore", false),
            ("rg 'a\nb' '#'", false),
            ("rg : ~/x'a\nb'", false),
            ("grep 'a\nb' f", false),
            ("rg a", true),
            ("git log 'a\nb'", true),
        ];
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(
            cases.map(|(command, _)| (command, check_read_only_constraints(command, &cwd))),
            cases
        );
    }

    /// `isCommandReadOnly` on one subcommand (`readOnlyValidation.ts:1678-1752`).
    /// A trailing ` 2>&1` comes off the text first (`:1683-1686`), which
    /// `checkReadOnlyConstraints` never shows because `splitCommand` drops the
    /// redirection; the regexes run whatever shell-quote makes of the text,
    /// so `ls #x` matches although its parse holds a comment. Expected values
    /// are CC 2.1.88's module-private `isCommandReadOnly` under Bun, exported
    /// at load time by a Bun plugin.
    #[test]
    fn is_command_read_only_matches_official() {
        let cases = [
            ("cat a 2>&1", true),
            ("ls a 2>&1", true),
            ("cd a 2>&1", true),
            ("ls a  2>&1", true),
            ("ls a 2>&1 ", true),
            ("ls a\t2>&1", false),
            ("echo hi 2>&1", true),
            ("rg x 2>&1", true),
            ("cat a 2>&1 2>&1", false),
            (" 2>&1", false),
            ("ls 2>&1", true),
            ("git status 2>&1", true),
            ("cd \\( 2>&1", false),
            ("ls #x", true),
            ("ls a#b", true),
            ("find . #x", true),
            ("cd a#b", false),
        ];
        assert_eq!(
            cases.map(|(command, _)| (command, is_command_read_only(command))),
            cases
        );
    }

    #[test]
    fn source_shaped_shell_quote_and_compound_matrix_matches_cc_2_1_88() {
        // Generated against this repository's sole reference source with
        // `checkReadOnlyConstraints({ command }, commandHasAnyCd(command))`.
        for (command, expected) in [
            ("cat file", true),
            ("cat 'my file'", true),
            ("cat \"my file\"", true),
            ("cat my\\ file", false),
            ("cat *", false),
            ("cat '*'", true),
            ("cat \"$FILE\"", false),
            ("cat '$FILE'", false),
            ("cat ${FILE}", false),
            ("cat a | head -n 1", true),
            ("cat a || head b", true),
            ("cat a && head b", true),
            ("cat a; head b", true),
            ("cat a & head b", false),
            ("cat a |& head b", false),
            ("(cat a)", false),
            ("cat < input", false),
            ("cat > output", false),
            ("cat 2>&1", true),
            ("cat a 2>errors", false),
            ("cat a 2>&1 | head", true),
            ("echo hello", true),
            ("echo 'hello world'", true),
            ("echo \"hello world\"", true),
            ("echo 'unterminated", false),
            ("echo \"unterminated", false),
            ("echo $HOME", false),
            ("echo '$HOME'", true),
            ("echo foo # comment", false),
            ("echo foo#bar", false),
            ("printf %s hello", false),
            ("pwd", true),
            ("pwd extra", false),
            ("git status", true),
            ("env git status", false),
            ("sudo git status", false),
            ("xargs git status", false),
            ("cd /tmp && git status", false),
            ("pushd /tmp && git status", false),
            ("popd && git status", false),
            ("mkdir objects && git status", false),
            ("mkdir ./refs && git status", false),
            ("touch HEAD && git status", false),
            ("cp source hooks/pre-commit && git status", false),
            ("mv source objects/x && git status", false),
            ("rm -rf objects && git status", false),
            ("sed -i s/x/y/ hooks/x && git status", false),
            ("echo x > hooks/pre-commit && git status", false),
            ("echo x > ./HEAD && git status", false),
            ("echo x > safe && git status", false),
            ("git status && mkdir hooks", false),
            ("git status && cat HEAD", true),
            ("find . -name \"*.rs\"", true),
            ("find . -name *.rs", false),
            ("find . -exec cat {} \\;", false),
            ("rg \"foo|bar\" src", true),
            ("rg foo src | head", true),
            ("rg $PATTERN src", false),
            ("sed -n \"1,2p\" file", true),
            ("sed -n \"$p\" file", false),
            ("jq \".foo\" file.json", true),
            ("jq '$ENV.HOME' file.json", false),
            ("jq \"$ENV.HOME\" file.json", false),
            ("docker ps --format \"{{.ID}}\"", false),
            ("git diff --stat", true),
            ("git diff --output=/tmp/x", false),
            ("git -c core.fsmonitor=x status", false),
            ("git --config-env=x=y status", false),
            ("timeout 5 git status", false),
            ("command git status", false),
            ("nice git status", false),
            ("FOO=bar git status", false),
            ("cat <<'EOF'\nhello\nEOF", false),
            ("cat <<EOF\n$HOME\nEOF", false),
            ("cat <<'EOF' | head\nhello\nEOF", false),
            ("echo café | head -n 1", true),
            ("echo 😀 | head -n 1", true),
            ("cat \"a|b\"", false),
            ("cat a\\|b", false),
            ("cat a\\;b", false),
            ("cat a\\&b", false),
            ("cat a\\>b", false),
            ("cat a\\ b", false),
            ("cat \"$(whoami)\"", false),
            ("cat `whoami`", false),
            ("cat $((1+1))", false),
            ("cat {a,b}", false),
            ("cat foo\\", true),
        ] {
            assert_eq!(
                check_read_only_constraints(command, &std::env::current_dir().unwrap()),
                expected,
                "CC 2.1.88 read-only differential for {command:?}"
            );
        }
    }

    #[test]
    fn private_and_shared_command_inventory_matches_cc_2_1_88() {
        assert_eq!(super::PRIVATE_COMMAND_NAMES.len(), 23);
        assert_eq!(
            super::PRIVATE_COMMAND_NAMES.len()
                + crate::utils::shell::read_only_command_validation::GIT_READ_ONLY_COMMAND_NAMES
                    .len()
                + 4,
            51,
            "Git + rg + pyright + two Docker configs complete COMMAND_ALLOWLIST"
        );
        assert_eq!(
            super::ANT_PRIVATE_COMMAND_NAMES.len()
                + crate::utils::shell::read_only_command_validation::GH_READ_ONLY_COMMAND_NAMES
                    .len(),
            23
        );
        assert_eq!(
            READONLY_COMMANDS.len()
                + crate::utils::shell::read_only_command_validation::EXTERNAL_READONLY_COMMANDS
                    .len(),
            50
        );
    }

    #[test]
    fn complete_flag_callbacks_and_parser_differentials_fail_closed() {
        for command in [
            "xargs -E= EOF echo foo",
            "xargs -rI echo sh -c id",
            "xargs sh -c id",
            "ps axe",
            "date 01011200",
            "hostname foo",
            "hostname -fs",
            "lsof +m/tmp/cache",
            "tput clear",
            "tput -xS cols",
            "pyright -- --watch",
            "git diff -S -- --output=/tmp/pwned",
            "git reflog expire --all",
            "git remote add origin url",
        ] {
            assert!(
                !check_read_only_constraints(command, &std::env::current_dir().unwrap()),
                "expected callback/parser rejection: {command}"
            );
        }
        for command in [
            "xargs -I {} echo {}",
            "ps aux",
            "date +%F",
            "hostname -f",
            "lsof -i",
            "tput cols",
            "git remote show origin",
            "git tag --list 'v*'",
        ] {
            assert!(
                check_read_only_constraints(command, &std::env::current_dir().unwrap()),
                "expected complete-map allow: {command}"
            );
        }
    }

    #[test]
    fn check_read_only_constraints_rejects_compounds_and_redirections() {
        for command in [
            "cat a.txt > b.txt",
            "ls && cargo build",
            "cat a; rm b",
            "git status | tee out.txt",
            "grep foo `whoami`",
            "cat $FILE",
        ] {
            assert!(
                !check_read_only_constraints(command, &std::env::current_dir().unwrap()),
                "expected reject: {command}"
            );
        }
    }

    #[test]
    fn check_read_only_constraints_rejects_dangerous_flags_and_mutations() {
        for command in [
            "sort -o out.txt in.txt",
            "sort -oout.txt in.txt",
            "sort -uoout.txt in.txt",
            "tree -o out.html",
            "tree -Coout .",
            "git log --output=x.patch",
            "git push",
            "git branch new-feature",
            "git branch -D main",
            "rg --pre cmd pattern",
            "git diff --ext-diff",
            "git show --textconv",
            "find . -delete",
            "sed -i s/a/b/ f",
            "uniq input output",
            "base64 -o output input",
            "date -s 20260101",
            "date -us 20260101",
        ] {
            assert!(
                !check_read_only_constraints(command, &std::env::current_dir().unwrap()),
                "expected reject: {command}"
            );
        }
    }

    #[test]
    fn sandboxed_git_outside_original_cwd_is_not_auto_allowed() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let config = std::env::temp_dir().join(format!(
            "cometix-readonly-sandbox-settings-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let cwd = std::env::temp_dir().join(format!(
            "cometix-readonly-sandbox-cwd-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::write(
            config.join("settings.json"),
            r#"{"sandbox":{"enabled":true}}"#,
        )
        .unwrap();
        let _env = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config);
        // The sandbox gate reads merged settings, which are cached
        // process-wide (`settings_cache.rs:10-12`); without the reset an
        // earlier test's snapshot hides the `sandbox.enabled` written above.
        crate::utils::settings::settings_cache::reset_settings_cache();
        assert!(!check_read_only_constraints("git status", &cwd));
        drop(_env);
        crate::utils::settings::settings_cache::reset_settings_cache();
        let _ = std::fs::remove_dir_all(config);
        let _ = std::fs::remove_dir_all(cwd);
    }

    #[test]
    fn git_read_only_commands_are_not_auto_allowed_in_bare_repo_shapes() {
        let root = std::env::temp_dir().join(format!(
            "cometix-bare-repo-readonly-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(root.join("objects")).unwrap();
        assert!(!check_read_only_constraints("git status", &root));
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert!(check_read_only_constraints("git status", &root));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn check_read_only_constraints_rejects_unlisted_commands() {
        for command in [
            "find . -delete",
            "awk -f evil.awk data",
            "sed -i s/a/b/ f",
            "",
            "   ",
        ] {
            assert!(
                !check_read_only_constraints(command, &std::env::current_dir().unwrap()),
                "expected reject: {command}"
            );
        }
    }
}
