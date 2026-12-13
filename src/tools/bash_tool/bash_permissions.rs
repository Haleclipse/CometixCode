//! Maps to: CC `tools/BashTool/bashPermissions.ts`.
//!
//! This module owns Bash permission rule normalization, command permission
//! checks, and the safe-disabled classifier seams used by `useCanUseTool`.
//! Credentialed classifier RPCs remain in broader integration slices.

use regex::Regex;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use crate::tool::ToolPermissionContext;
use crate::types::permissions::{PermissionRule, PermissionUpdate};
use crate::utils::bash::commands::split_command_deprecated;
use crate::utils::permissions::permission_result::{PermissionDecisionReason, PermissionResult};
use crate::utils::permissions::permissions::get_rule_by_contents_for_tool_name;
use crate::utils::permissions::shell_rule_matching::{
    ShellPermissionRule, match_wildcard_pattern as shared_match_wildcard_pattern,
    parse_permission_rule, permission_rule_extract_prefix as shared_permission_rule_extract_prefix,
    suggestion_for_exact_command as shared_suggestion_for_exact_command,
    suggestion_for_prefix as shared_suggestion_for_prefix,
};
use crate::utils::string_utils::JsTrim;

/// Maps to: CC `MAX_SUBCOMMANDS_FOR_SECURITY_CHECK`.
pub const MAX_SUBCOMMANDS_FOR_SECURITY_CHECK: usize = 50;
/// Maps to: CC `MAX_SUGGESTED_RULES_FOR_COMPOUND`.
pub const MAX_SUGGESTED_RULES_FOR_COMPOUND: usize = 5;

static SPECULATIVE_CLASSIFIER_CHECKS: LazyLock<
    Mutex<HashMap<String, crate::utils::permissions::bash_classifier::ClassifierResult>>,
> = LazyLock::new(|| Mutex::new(HashMap::new()));

// The CC patterns these port use JS `\d` / `\w`, which are ASCII; Rust's are
// Unicode, so they are spelled out as `[0-9]` / `[A-Za-z0-9_]`.
/// Maps to CC `ENV_VAR_ASSIGN_RE` (`bashPermissions.ts:93`).
static ENV_VAR_ASSIGN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*=").expect("valid env assignment regex"));
static SIMPLE_SUBCOMMAND_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9]*(-[a-z0-9]+)*$").expect("valid subcommand regex"));
static SAFE_ENV_VAR_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^([A-Za-z_][A-Za-z0-9_]*)=([A-Za-z0-9_./:-]+)[ \t]+")
        .expect("valid safe env var regex")
});
static STRIP_ALL_ENV_VAR_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"^([A-Za-z_][A-Za-z0-9_]*(?:\[[^\]]*\])?)\+?=(?:'[^'\n\r]*'|"(?:\\.|[^"$`\\\n\r])*"|\\.|[^ \t\n\r$`;|&()<>\\'"])*[ \t]+"#,
    )
    .expect("valid broad env var regex")
});
static TIMEOUT_WRAPPER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^timeout[ \t]+(?:(?:--(?:foreground|preserve-status|verbose)|--(?:kill-after|signal)=[A-Za-z0-9_.+-]+|--(?:kill-after|signal)[ \t]+[A-Za-z0-9_.+-]+|-v|-[ks][ \t]+[A-Za-z0-9_.+-]+|-[ks][A-Za-z0-9_.+-]+)[ \t]+)*(?:--[ \t]+)?[0-9]+(?:\.[0-9]+)?[smhd]?[ \t]+")
        .expect("valid timeout wrapper regex")
});
static TIME_WRAPPER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^time[ \t]+(?:--[ \t]+)?").expect("valid time regex"));
static NICE_WRAPPER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^nice(?:[ \t]+-n[ \t]+-?[0-9]+|[ \t]+-[0-9]+)?[ \t]+(?:--[ \t]+)?")
        .expect("valid nice regex")
});
static STDBUF_WRAPPER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^stdbuf(?:[ \t]+-[ioe][LN0-9]+)+[ \t]+(?:--[ \t]+)?").expect("valid stdbuf regex")
});
static NOHUP_WRAPPER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^nohup[ \t]+(?:--[ \t]+)?").expect("valid nohup regex"));
static TIMEOUT_FLAG_VALUE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.+-]+$").expect("valid timeout value regex"));
static TIMEOUT_DURATION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[0-9]+(?:\.[0-9]+)?[smhd]?$").expect("valid timeout duration regex")
});
static SHORT_TIMEOUT_FLAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^-[ks][A-Za-z0-9_.+-]+$").expect("valid flag regex"));

/// Maps to CC `BINARY_HIJACK_VARS`.
pub static BINARY_HIJACK_VARS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(LD_|DYLD_|PATH$)").expect("valid hijack regex"));

const SAFE_ENV_VARS: &[&str] = &[
    "GOEXPERIMENT",
    "GOOS",
    "GOARCH",
    "CGO_ENABLED",
    "GO111MODULE",
    "RUST_BACKTRACE",
    "RUST_LOG",
    "NODE_ENV",
    "PYTHONUNBUFFERED",
    "PYTHONDONTWRITEBYTECODE",
    "PYTEST_DISABLE_PLUGIN_AUTOLOAD",
    "PYTEST_DEBUG",
    "ANTHROPIC_API_KEY",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "LC_TIME",
    "CHARSET",
    "TERM",
    "COLORTERM",
    "NO_COLOR",
    "FORCE_COLOR",
    "TZ",
    "LS_COLORS",
    "LSCOLORS",
    "GREP_COLOR",
    "GREP_COLORS",
    "GCC_COLORS",
    "TIME_STYLE",
    "BLOCK_SIZE",
    "BLOCKSIZE",
];

const ANT_ONLY_SAFE_ENV_VARS: &[&str] = &[
    "KUBECONFIG",
    "DOCKER_HOST",
    "AWS_PROFILE",
    "CLOUDSDK_CORE_PROJECT",
    "CLUSTER",
    "COO_CLUSTER",
    "COO_CLUSTER_NAME",
    "COO_NAMESPACE",
    "COO_LAUNCH_YAML_DRY_RUN",
    "SKIP_NODE_VERSION_CHECK",
    "EXPECTTEST_ACCEPT",
    "CI",
    "GIT_LFS_SKIP_SMUDGE",
    "CUDA_VISIBLE_DEVICES",
    "JAX_PLATFORMS",
    "COLUMNS",
    "TMUX",
    "POSTGRESQL_VERSION",
    "FIRESTORE_EMULATOR_HOST",
    "HARNESS_QUIET",
    "TEST_CROSSCHECK_LISTS_MATCH_UPDATE",
    "DBT_PER_DEVELOPER_ENVIRONMENTS",
    "STATSIG_FORD_DB_CHECKS",
    "ANT_ENVIRONMENT",
    "ANT_SERVICE",
    "MONOREPO_ROOT_DIR",
    "PYENV_VERSION",
    "PGPASSWORD",
    "GH_TOKEN",
    "GROWTHBOOK_API_KEY",
];

const BARE_SHELL_PREFIXES: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "fish",
    "csh",
    "tcsh",
    "ksh",
    "dash",
    "cmd",
    "powershell",
    "pwsh",
    "env",
    "xargs",
    "nice",
    "stdbuf",
    "nohup",
    "timeout",
    "time",
    "sudo",
    "doas",
    "pkexec",
];

/// Maps to: CC `getSimpleCommandPrefix(command)`.
pub fn get_simple_command_prefix(command: &str) -> Option<String> {
    let tokens = command
        .split_whitespace()
        .filter(|token| !token.is_empty())
        .collect::<Vec<_>>();
    if tokens.is_empty() {
        return None;
    }

    let mut index = 0usize;
    while index < tokens.len() && ENV_VAR_ASSIGN_RE.is_match(tokens[index]) {
        let var_name = tokens[index].split('=').next().unwrap_or_default();
        if !is_safe_env_var(var_name) {
            return None;
        }
        index += 1;
    }

    let remaining = &tokens[index..];
    if remaining.len() < 2 {
        return None;
    }
    let subcommand = remaining[1];
    SIMPLE_SUBCOMMAND_RE
        .is_match(subcommand)
        .then(|| format!("{} {}", remaining[0], remaining[1]))
}

/// Maps to: CC `getFirstWordPrefix(command)`.
pub fn get_first_word_prefix(command: &str) -> Option<String> {
    let tokens = command
        .split_whitespace()
        .filter(|token| !token.is_empty())
        .collect::<Vec<_>>();
    let mut index = 0usize;
    while index < tokens.len() && ENV_VAR_ASSIGN_RE.is_match(tokens[index]) {
        let var_name = tokens[index].split('=').next().unwrap_or_default();
        if !is_safe_env_var(var_name) {
            return None;
        }
        index += 1;
    }
    let command = *tokens.get(index)?;
    (SIMPLE_SUBCOMMAND_RE.is_match(command) && !BARE_SHELL_PREFIXES.contains(&command))
        .then(|| command.to_string())
}

/// Maps to: CC internal `suggestionForExactCommand(command)`.
pub fn suggestion_for_exact_command(command: &str) -> Vec<PermissionUpdate> {
    if let Some(prefix) = extract_prefix_before_heredoc(command) {
        return shared_suggestion_for_prefix(super::tool_name::BASH_TOOL_NAME, &prefix);
    }
    if command.contains('\n') {
        if let Some(first_line) = command
            .lines()
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return shared_suggestion_for_prefix(super::tool_name::BASH_TOOL_NAME, first_line);
        }
    }
    if let Some(prefix) = get_simple_command_prefix(command) {
        return shared_suggestion_for_prefix(super::tool_name::BASH_TOOL_NAME, &prefix);
    }
    shared_suggestion_for_exact_command(super::tool_name::BASH_TOOL_NAME, command)
}

/// Maps to: CC internal `suggestionForPrefix(prefix)`.
pub fn suggestion_for_prefix(prefix: &str) -> Vec<PermissionUpdate> {
    shared_suggestion_for_prefix(super::tool_name::BASH_TOOL_NAME, prefix)
}

/// Maps to: CC internal `extractPrefixBeforeHeredoc(command)`.
pub fn extract_prefix_before_heredoc(command: &str) -> Option<String> {
    let idx = command.find("<<")?;
    if idx == 0 {
        return None;
    }
    let before = command[..idx].trim();
    if before.is_empty() {
        return None;
    }
    if let Some(prefix) = get_simple_command_prefix(before) {
        return Some(prefix);
    }
    let tokens = before
        .split_whitespace()
        .filter(|token| !token.is_empty())
        .collect::<Vec<_>>();
    let mut index = 0usize;
    while index < tokens.len() && ENV_VAR_ASSIGN_RE.is_match(tokens[index]) {
        let var_name = tokens[index].split('=').next().unwrap_or_default();
        if !is_safe_env_var(var_name) {
            return None;
        }
        index += 1;
    }
    (index < tokens.len()).then(|| {
        tokens[index..tokens.len().min(index + 2)]
            .join(" ")
            .to_string()
    })
}

/// Maps to: CC `permissionRuleExtractPrefix` re-export.
pub fn permission_rule_extract_prefix(permission_rule: &str) -> Option<&str> {
    shared_permission_rule_extract_prefix(permission_rule)
}

/// Maps to: CC `matchWildcardPattern(pattern, command)`.
pub fn match_wildcard_pattern(pattern: &str, command: &str) -> bool {
    shared_match_wildcard_pattern(pattern, command, false)
}

/// Maps to: CC `bashPermissionRule(permissionRule)`.
pub fn bash_permission_rule(permission_rule: &str) -> ShellPermissionRule {
    parse_permission_rule(permission_rule)
}

/// Maps to: CC `stripSafeWrappers(command)`.
pub fn strip_safe_wrappers(command: &str) -> String {
    let mut stripped = command.to_string();
    let mut previous = String::new();

    while stripped != previous {
        previous = stripped.clone();
        stripped = strip_comment_lines(&stripped);
        if let Some(captures) = SAFE_ENV_VAR_PATTERN.captures(&stripped) {
            let var_name = captures.get(1).map(|m| m.as_str()).unwrap_or_default();
            if is_safe_env_var(var_name) {
                let end = captures.get(0).map(|m| m.end()).unwrap_or(0);
                stripped = stripped[end..].to_string();
            }
        }
    }

    previous.clear();
    while stripped != previous {
        previous = stripped.clone();
        stripped = strip_comment_lines(&stripped);
        for regex in [
            &*TIMEOUT_WRAPPER_RE,
            &*TIME_WRAPPER_RE,
            &*NICE_WRAPPER_RE,
            &*STDBUF_WRAPPER_RE,
            &*NOHUP_WRAPPER_RE,
        ] {
            if regex.is_match(&stripped) {
                stripped = regex.replace(&stripped, "").to_string();
            }
        }
    }

    // CC `:614` `stripped.trim()`.
    stripped.js_trim().to_string()
}

/// Maps to: CC `stripWrappersFromArgv(argv)`.
pub fn strip_wrappers_from_argv(argv: &[String]) -> Vec<String> {
    let mut args = argv.to_vec();
    loop {
        match args.first().map(String::as_str) {
            Some("time") | Some("nohup") => {
                let cut = if args.get(1).is_some_and(|arg| arg == "--") {
                    2
                } else {
                    1
                };
                args = args.into_iter().skip(cut).collect();
            }
            Some("timeout") => {
                let index = skip_timeout_flags(&args);
                if index < 0 {
                    return args;
                }
                let index = index as usize;
                if !args
                    .get(index)
                    .is_some_and(|arg| TIMEOUT_DURATION_RE.is_match(arg))
                {
                    return args;
                }
                args = args.into_iter().skip(index + 1).collect();
            }
            // CC `bashPermissions.ts:690-695`: the adjustment must match
            // `/^-?\d+$/` — an optional `-` and ASCII digits, no `+`.
            Some("nice")
                if args.get(1).is_some_and(|arg| arg == "-n")
                    && args.get(2).is_some_and(|arg| {
                        let digits = arg.strip_prefix('-').unwrap_or(arg);
                        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
                    }) =>
            {
                let cut = if args.get(3).is_some_and(|arg| arg == "--") {
                    4
                } else {
                    3
                };
                args = args.into_iter().skip(cut).collect();
            }
            _ => return args,
        }
    }
}

/// Maps to: CC `stripAllLeadingEnvVars(command, blocklist)`.
pub fn strip_all_leading_env_vars(command: &str, blocklist: Option<&Regex>) -> String {
    let mut stripped = command.to_string();
    let mut previous = String::new();
    while stripped != previous {
        previous = stripped.clone();
        stripped = strip_comment_lines(&stripped);
        let Some(captures) = STRIP_ALL_ENV_VAR_PATTERN.captures(&stripped) else {
            continue;
        };
        let var_name = captures.get(1).map(|m| m.as_str()).unwrap_or_default();
        if blocklist.is_some_and(|regex| regex.is_match(var_name)) {
            break;
        }
        let end = captures.get(0).map(|m| m.end()).unwrap_or(0);
        stripped = stripped[end..].to_string();
    }
    // CC `:775` `stripped.trim()`.
    stripped.js_trim().to_string()
}

/// Maps to: CC `bashPermissions.ts:2567-2588` `isNormalizedGitCommand(command)`.
pub fn is_normalized_git_command(command: &str) -> bool {
    use crate::utils::bash::shell_quote::ParseEntry;

    if command.starts_with("git ") || command == "git" {
        return true;
    }
    let stripped = strip_safe_wrappers(command);
    let is_word = |token: &ParseEntry, word: &str| matches!(token, ParseEntry::String(value) if value == word);
    if let Ok(tokens) = crate::utils::bash::shell_quote::try_parse_shell_command(&stripped, None)
        && !tokens.is_empty()
    {
        if is_word(&tokens[0], "git") {
            return true;
        }
        if is_word(&tokens[0], "xargs") && tokens.iter().any(|token| is_word(token, "git")) {
            return true;
        }
        return false;
    }
    // `/^git(?:\s|$)/`, JS `\s`.
    stripped.strip_prefix("git").is_some_and(|rest| {
        rest.is_empty() || rest.starts_with(crate::utils::string_utils::is_js_whitespace)
    })
}

/// Maps to: CC `bashPermissions.ts:2603-2611` `isNormalizedCdCommand(command)`.
pub fn is_normalized_cd_command(command: &str) -> bool {
    use crate::utils::bash::shell_quote::ParseEntry;

    let stripped = strip_safe_wrappers(command);
    if let Ok(tokens) = crate::utils::bash::shell_quote::try_parse_shell_command(&stripped, None)
        && !tokens.is_empty()
    {
        return matches!(&tokens[0], ParseEntry::String(cmd) if matches!(cmd.as_str(), "cd" | "pushd" | "popd"));
    }
    // `/^(?:cd|pushd|popd)(?:\s|$)/`, JS `\s`.
    ["cd", "pushd", "popd"].iter().any(|name| {
        stripped.strip_prefix(name).is_some_and(|rest| {
            rest.is_empty() || rest.starts_with(crate::utils::string_utils::is_js_whitespace)
        })
    })
}

/// Maps to: CC `commandHasAnyCd(command)`.
pub fn command_has_any_cd(command: &str) -> bool {
    split_command_deprecated(command)
        .into_iter()
        .any(|subcommand| is_normalized_cd_command(subcommand.trim()))
}

fn skip_timeout_flags(args: &[String]) -> isize {
    let mut index = 1usize;
    while index < args.len() {
        let arg = &args[index];
        let next = args.get(index + 1);
        if matches!(
            arg.as_str(),
            "--foreground" | "--preserve-status" | "--verbose"
        ) || Regex::new(r"^--(?:kill-after|signal)=[A-Za-z0-9_.+-]+$")
            .expect("valid timeout long regex")
            .is_match(arg)
        {
            index += 1;
        } else if matches!(arg.as_str(), "--kill-after" | "--signal")
            && next.is_some_and(|value| TIMEOUT_FLAG_VALUE_RE.is_match(value))
        {
            index += 2;
        } else if arg == "--" {
            index += 1;
            break;
        } else if arg.starts_with("--") {
            return -1;
        } else if arg == "-v" {
            index += 1;
        } else if matches!(arg.as_str(), "-k" | "-s")
            && next.is_some_and(|value| TIMEOUT_FLAG_VALUE_RE.is_match(value))
        {
            index += 2;
        } else if SHORT_TIMEOUT_FLAG_RE.is_match(arg) {
            index += 1;
        } else if arg.starts_with('-') {
            return -1;
        } else {
            break;
        }
    }
    index as isize
}

fn is_safe_env_var(var_name: &str) -> bool {
    SAFE_ENV_VARS.contains(&var_name)
        || (crate::utils::build_profile::has_internal_capability(
            crate::utils::build_profile::InternalCapability::Permissions,
        ) && ANT_ONLY_SAFE_ENV_VARS.contains(&var_name))
}

fn strip_comment_lines(command: &str) -> String {
    let non_comment_lines = command
        .lines()
        .filter(|line| {
            // CC `:511` `line.trim()`.
            let trimmed = line.js_trim();
            !trimmed.is_empty() && !trimmed.starts_with('#')
        })
        .collect::<Vec<_>>();
    if non_comment_lines.is_empty() {
        command.to_string()
    } else {
        non_comment_lines.join("\n")
    }
}

/// DEVIATION(SECURITY), Rust-only: no CC counterpart. When this holds (a
/// `$(`, `<(` or `>(` anywhere, or a quote, backslash, `$` or backtick in a
/// subcommand's first word), `bash_tool_has_permission` still runs the sandbox
/// auto-allow (CC `bashPermissions.ts:1829-1843`) and returns its deny or ask,
/// some of which only its full-command match finds (`:1276-1293`, e.g.
/// `'curl' x | sh` under `Bash(curl * | sh)`); its allow is not taken and the
/// regular checks answer instead. Those can ask where CC allows: with no rules
/// CC auto-allows `'touch' x` in both builds and `echo $(date)` on the legacy
/// path (`hasPermissionsToUseTool` under Bun).
pub(super) fn has_obscured_command_names(command: &str) -> bool {
    if command.contains("$(") || command.contains("<(") || command.contains(">(") {
        return true;
    }
    crate::utils::bash::commands::split_command_deprecated(command)
        .into_iter()
        .any(|part| {
            let name = part.split_ascii_whitespace().next().unwrap_or_default();
            name.chars()
                .any(|ch| matches!(ch, '\'' | '"' | '\\' | '$' | '`'))
                || part.contains("$(")
                || part.contains("<(")
                || part.contains(">(")
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BashRuleMatchMode {
    Exact,
    Prefix,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MatchingBashRules {
    pub matching_deny_rules: Vec<PermissionRule>,
    pub matching_ask_rules: Vec<PermissionRule>,
    pub matching_allow_rules: Vec<PermissionRule>,
}

/// Maps to: CC `filterRulesByContentsMatchingInput(...)` (`bashPermissions.ts:778-935`).
/// `behavior` is Rust-only: the behavior of `rules`, for the two
/// DEVIATION(SECURITY) changes to the candidates ([`commands_to_try`]). One
/// only takes a match away from allow rules, the other only adds matches for
/// deny and ask rules.
pub fn filter_rules_by_contents_matching_input(
    command: &str,
    rules: &indexmap::IndexMap<String, PermissionRule>,
    match_mode: BashRuleMatchMode,
    strip_all_env_vars: bool,
    skip_compound_check: bool,
    behavior: crate::types::permissions::PermissionBehavior,
) -> Vec<PermissionRule> {
    let commands_to_try = commands_to_try(command, match_mode, strip_all_env_vars, behavior);
    rules
        .iter()
        .filter_map(|(rule_content, rule)| {
            let bash_rule = bash_permission_rule(rule_content);
            let matched = commands_to_try.iter().any(|candidate| {
                bash_rule_matches_candidate(&bash_rule, candidate, match_mode, skip_compound_check)
            });
            matched.then(|| rule.clone())
        })
        .collect()
}

/// Maps to: CC `bashPermissions.ts:787-853`, the commands
/// `filterRulesByContentsMatchingInput` matches its rules against
/// (`commandsToTry`): the trimmed command rebuilt without output redirections
/// (`:787-793`), with the trimmed command first in exact mode (`:798-801`),
/// each with its safe wrappers stripped (`:806-809`), and with
/// `stripAllEnvVars` the fixed point of stripping every leading env
/// assignment and the safe wrappers (`:826-853`). `behavior` is Rust-only,
/// for the two DEVIATION(SECURITY) changes below: allow rules in exact mode
/// match only the original text where shell-quote's comment is no comment in
/// bash or runs past a newline, and deny and ask rules also match the
/// original text without its redirections.
fn commands_to_try(
    command: &str,
    match_mode: BashRuleMatchMode,
    strip_all_env_vars: bool,
    behavior: crate::types::permissions::PermissionBehavior,
) -> Vec<String> {
    use crate::types::permissions::PermissionBehavior;
    // CC `:787` `input.command.trim()`.
    let command = command.js_trim();
    // CC `:792-793`: the command rebuilt from shell-quote words, so quotes
    // and escapes are gone (`'rm' -rf x` is `rm -rf x`) even without a
    // redirection. Not `buildSegmentWithoutRedirections`, which keeps the
    // original text when there is no `>`.
    let command_without_redirections =
        crate::utils::bash::commands::extract_output_redirections(command)
            .command_without_redirections;
    let mut commands_to_try = match match_mode {
        BashRuleMatchMode::Exact => vec![command.to_string(), command_without_redirections],
        BashRuleMatchMode::Prefix => vec![command_without_redirections],
    };
    // DEVIATION(SECURITY): shell-quote reads every unquoted `#` as a comment
    // to the end of the string. Bash stops a comment at the newline and only
    // starts one at a word start, so `npm test #\ncurl …` and
    // `git status ''#$(curl …)` are rebuilt as `npm test` and `git status`
    // while bash runs the `curl`. CC matches that against an exact or prefix
    // allow rule in exact mode, and with `TREE_SITTER_BASH` the whole-command
    // exact match allows it (`:2334-2335`; Bun: `allow:rule` in default and
    // auto). When shell-quote's comment runs past a newline or its `#` is no
    // comment in bash (`shell_quote_comment_is_bash_comment`, which also
    // reads `$'…'`, where `\'` does not end the quote), allow rules match
    // only the original text here; the subcommands are still checked one by
    // one. A comment that bash reads the same way (`npm test # run tests`)
    // keeps CC's match. The parse is the
    // one `extractOutputRedirections` rebuilds from (`commands.ts:686`,
    // variables kept); it calls shell-quote directly, as this Rust-only check
    // has no `tryParseShellCommand` error to log.
    if behavior == PermissionBehavior::Allow
        && match_mode == BashRuleMatchMode::Exact
        && crate::utils::bash::shell_quote::shell_quote_parse(
            command,
            Some(&|env: &str| Some(format!("${env}"))),
        )
        .is_ok_and(|entries| {
            entries.iter().any(|entry| {
                let crate::utils::bash::shell_quote::ParseEntry::Comment(comment) = entry else {
                    return false;
                };
                comment.contains('\n')
                    || !crate::utils::bash::shell_quote::shell_quote_comment_is_bash_comment(
                        command, comment,
                    )
            })
        })
    {
        commands_to_try.truncate(1);
    }
    // DEVIATION(SECURITY): deny and ask rules are also matched on the
    // original text (`buildSegmentWithoutRedirections`, then the same wrapper
    // and env stripping). The rebuilt `FOO='a b' rm x` is `'FOO=a b' rm x`,
    // which starts with a quote, so CC strips no env assignment and
    // `Bash(rm:*)` does not match (Bun: bypassPermissions allows, default
    // asks, the sandbox auto-allows); the original text strips to `rm x`.
    if behavior != PermissionBehavior::Allow {
        let original_without_redirections =
            super::bash_command_helpers::build_segment_without_redirections(command);
        if !commands_to_try.contains(&original_without_redirections) {
            commands_to_try.push(original_without_redirections);
        }
    }
    let initial = commands_to_try.clone();
    for candidate in initial {
        let stripped = strip_safe_wrappers(&candidate);
        if stripped != candidate && !commands_to_try.contains(&stripped) {
            commands_to_try.push(stripped);
        }
    }

    if strip_all_env_vars {
        let mut start_index = 0usize;
        while start_index < commands_to_try.len() {
            let end = commands_to_try.len();
            for index in start_index..end {
                let candidate = commands_to_try[index].clone();
                let env_stripped = strip_all_leading_env_vars(&candidate, None);
                if !commands_to_try.contains(&env_stripped) {
                    commands_to_try.push(env_stripped);
                }
                let wrapper_stripped = strip_safe_wrappers(&candidate);
                if !commands_to_try.contains(&wrapper_stripped) {
                    commands_to_try.push(wrapper_stripped);
                }
            }
            start_index = end;
        }
    }
    commands_to_try
}

fn bash_rule_matches_candidate(
    bash_rule: &ShellPermissionRule,
    candidate: &str,
    match_mode: BashRuleMatchMode,
    skip_compound_check: bool,
) -> bool {
    match bash_rule {
        ShellPermissionRule::Exact { command } => command == candidate,
        ShellPermissionRule::Prefix { prefix } => match match_mode {
            BashRuleMatchMode::Exact => prefix == candidate,
            BashRuleMatchMode::Prefix => {
                if !skip_compound_check && split_command_deprecated(candidate).len() > 1 {
                    return false;
                }
                candidate == prefix
                    || candidate.starts_with(&format!("{prefix} "))
                    || candidate == &format!("xargs {prefix}")
                    || candidate.starts_with(&format!("xargs {prefix} "))
            }
        },
        ShellPermissionRule::Wildcard { pattern } => {
            if match_mode == BashRuleMatchMode::Exact {
                return false;
            }
            if !skip_compound_check && split_command_deprecated(candidate).len() > 1 {
                return false;
            }
            match_wildcard_pattern(pattern, candidate)
        }
    }
}

/// Maps to: CC local `matchingRulesForInput(...)`.
pub fn matching_rules_for_input(
    command: &str,
    tool_permission_context: &ToolPermissionContext,
    match_mode: BashRuleMatchMode,
    skip_compound_check: bool,
) -> MatchingBashRules {
    MatchingBashRules {
        matching_deny_rules: filter_rules_by_contents_matching_input(
            command,
            &get_rule_by_contents_for_tool_name(
                tool_permission_context,
                super::tool_name::BASH_TOOL_NAME,
                crate::types::permissions::PermissionBehavior::Deny,
            ),
            match_mode,
            true,
            true,
            crate::types::permissions::PermissionBehavior::Deny,
        ),
        matching_ask_rules: filter_rules_by_contents_matching_input(
            command,
            &get_rule_by_contents_for_tool_name(
                tool_permission_context,
                super::tool_name::BASH_TOOL_NAME,
                crate::types::permissions::PermissionBehavior::Ask,
            ),
            match_mode,
            true,
            true,
            crate::types::permissions::PermissionBehavior::Ask,
        ),
        matching_allow_rules: filter_rules_by_contents_matching_input(
            command,
            &get_rule_by_contents_for_tool_name(
                tool_permission_context,
                super::tool_name::BASH_TOOL_NAME,
                crate::types::permissions::PermissionBehavior::Allow,
            ),
            match_mode,
            false,
            skip_compound_check,
            crate::types::permissions::PermissionBehavior::Allow,
        ),
    }
}

/// Maps to: CC `bashToolCheckExactMatchPermission(...)` (`:991-1043`). The
/// trimmed `command` (`:995`) is only for the deny message and the suggestion;
/// matching takes `input` and the allow returns `updatedInput: input`.
pub fn bash_tool_check_exact_match_permission(
    input: &serde_json::Value,
    tool_permission_context: &ToolPermissionContext,
) -> PermissionResult {
    let input_command = input["command"].as_str().unwrap_or_default();
    let command = input_command.js_trim();
    let matching = matching_rules_for_input(
        input_command,
        tool_permission_context,
        BashRuleMatchMode::Exact,
        false,
    );
    if let Some(rule) = matching.matching_deny_rules.first() {
        return PermissionResult::Deny {
            message: format!("Permission to use Bash with command {command} has been denied."),
            decision_reason: PermissionDecisionReason::Rule { rule: rule.clone() },
            tool_use_id: None,
        };
    }
    if let Some(rule) = matching.matching_ask_rules.first() {
        return PermissionResult::Ask {
            message: create_permission_request_message(None),
            updated_input: None,
            decision_reason: Some(PermissionDecisionReason::Rule { rule: rule.clone() }),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_bash_security_check_for_misparsing: false,
            pending_classifier_check: None,
            content_blocks: Vec::new(),
        };
    }
    if let Some(rule) = matching.matching_allow_rules.first() {
        return PermissionResult::Allow {
            updated_input: Some(input.clone()),
            user_modified: None,
            decision_reason: Some(PermissionDecisionReason::Rule { rule: rule.clone() }),
            tool_use_id: None,
            accept_feedback: None,
            content_blocks: Vec::new(),
        };
    }
    let reason = PermissionDecisionReason::Other {
        reason: "This command requires approval".to_string(),
    };
    PermissionResult::Passthrough {
        message: create_permission_request_message(Some(&reason)),
        decision_reason: Some(reason),
        suggestions: suggestion_for_exact_command(command),
        blocked_path: None,
        pending_classifier_check: None,
    }
}

/// Maps to CC `checkEarlyExitDeny(...)` and `checkSemanticsDeny(...)`, with
/// the too-complex ask of `bashToolHasPermission` (`:1741-1768`). The caller
/// passes the answer through [`with_segment_rules`].
pub(super) fn ast_security_result(
    input: &serde_json::Value,
    tool_permission_context: &ToolPermissionContext,
    reason: &str,
    subcommands: &[crate::utils::bash::ast::SimpleCommand],
) -> PermissionResult {
    let command = input["command"].as_str().unwrap_or_default();
    let exact = bash_tool_check_exact_match_permission(input, tool_permission_context);
    if !matches!(exact, PermissionResult::Passthrough { .. }) {
        return exact;
    }
    let full = matching_rules_for_input(
        command,
        tool_permission_context,
        BashRuleMatchMode::Prefix,
        false,
    );
    let deny = full.matching_deny_rules.first().cloned().or_else(|| {
        subcommands.iter().find_map(|subcommand| {
            matching_rules_for_input(
                &subcommand.text,
                tool_permission_context,
                BashRuleMatchMode::Prefix,
                false,
            )
            .matching_deny_rules
            .first()
            .cloned()
        })
    });
    if let Some(rule) = deny {
        return PermissionResult::Deny {
            message: format!("Permission to use Bash with command {command} has been denied."),
            decision_reason: PermissionDecisionReason::Rule { rule },
            tool_use_id: None,
        };
    }
    let decision_reason = PermissionDecisionReason::Other {
        reason: reason.to_string(),
    };
    PermissionResult::Ask {
        message: create_permission_request_message(Some(&decision_reason)),
        updated_input: None,
        decision_reason: Some(decision_reason),
        suggestions: Vec::new(),
        blocked_path: None,
        metadata: None,
        is_bash_security_check_for_misparsing: false,
        pending_classifier_check: build_pending_classifier_check(command, tool_permission_context),
        content_blocks: Vec::new(),
    }
}

/// DEVIATION(SECURITY), Rust-only (CC has no such check): the deny and ask
/// rules of every subcommand, applied to the answer of
/// `bash_tool_has_permission` at each of its returns. The permissions
/// documentation (<https://code.claude.com/docs/en/permissions.md>) says
/// "Deny and ask rules apply when any subcommand matches them, including a
/// command nested inside a subshell, a command substitution, or a
/// control-flow body such as a `for` loop", "Deny rules block in every mode,
/// including `bypassPermissions`" and "An allow rule can't carve an exception
/// out of a deny rule"; the permission modes page
/// (<https://code.claude.com/docs/en/permission-modes.md>) lists "Tools
/// matched by an explicit ask rule" among what no mode auto-approves. CC
/// answers before its per-subcommand rules in several places, and each one
/// loses them (`hasPermissionsToUseTool` under Node 24.12 and Bun 1.4.2, with
/// `Bash(rm:*)` denied or `Bash(git push:*)` asked):
/// - the AST too-complex and `checkSemantics` answers (`:1741-1794`) match
///   the whole command's rules, and only each command's deny for
///   `checkSemantics`; an exact allow comes first (`echo $ && rm -rf x`,
///   `eval echo hi && git push origin`);
/// - the shell-quote pre-check (`:1811-1827`): `echo ${x:-a b}; rm -rf x`;
/// - the sandbox auto-allow (`:1829-1843`), whose `splitCommand` parts keep
///   the keyword: `if true; then rm -rf x; fi`;
/// - the operator check (`bashCommandHelpers.ts:216-240`):
///   `(echo hi) && rm -rf x`;
/// - the subcommand cap and the cd checks (`:2162-2225`):
///   `cd a && cd b && rm -rf x`;
/// - the legacy misparsing gate (`:2085-2141`): `rm -rf /tmp/x {a,b}`;
/// - the merged answer (`:2543-2556`), whose `subcommandResults` reason
///   `permissions.ts:1244-1250` does not take for an ask rule, so
///   bypassPermissions allows `git push origin && cargo build`;
/// - CC's parser reading `[a]||rm -rf x` as one `[` test, and on the legacy
///   path `splitCommand_DEPRECATED` keeping the keyword of a control-flow
///   body (`then rm -rf x`).
///
/// A deny in `result` stands. Otherwise a deny rule matching a segment
/// ([`rule_segments`]) denies; failing that, an ask rule matching one asks
/// with that rule as the reason, unless `result` already asks for an ask rule
/// or a safety check: bypassPermissions prompts for both
/// (`permissions.ts:1244-1260`), and auto mode keeps a safety check the
/// classifier may not approve from it (`:532-548`). An ask or passthrough
/// keeps its message and suggestions. With no match `result` stands, so the
/// check only ever turns an answer into a deny or an ask.
pub(super) fn with_segment_rules(
    result: PermissionResult,
    command: &str,
    ast_root: &crate::utils::bash::parser::ParseCommandRawResult<'_>,
    ast_commands: Option<&[crate::utils::bash::ast::SimpleCommand]>,
    tool_permission_context: &ToolPermissionContext,
) -> PermissionResult {
    use crate::types::permissions::PermissionBehavior;
    if matches!(result, PermissionResult::Deny { .. }) {
        return result;
    }
    let Some((behavior, rule)) =
        segment_rules(command, ast_root, ast_commands, tool_permission_context)
    else {
        return result;
    };
    if behavior == PermissionBehavior::Deny {
        return PermissionResult::Deny {
            message: format!("Permission to use Bash with command {command} has been denied."),
            decision_reason: PermissionDecisionReason::Rule { rule },
            tool_use_id: None,
        };
    }
    // The ask keeps the answer's message and suggestions (the merged answer
    // suggests rules for its other subcommands); only the reason becomes the
    // ask rule, which is what bypassPermissions reads.
    let decision_reason = Some(PermissionDecisionReason::Rule { rule });
    match result {
        PermissionResult::Ask {
            decision_reason:
                Some(
                    PermissionDecisionReason::Rule { .. }
                    | PermissionDecisionReason::SafetyCheck { .. },
                ),
            ..
        } => result,
        PermissionResult::Ask {
            message,
            updated_input,
            suggestions,
            blocked_path,
            metadata,
            is_bash_security_check_for_misparsing,
            pending_classifier_check,
            content_blocks,
            ..
        } => PermissionResult::Ask {
            message,
            updated_input,
            decision_reason,
            suggestions,
            blocked_path,
            metadata,
            is_bash_security_check_for_misparsing,
            pending_classifier_check,
            content_blocks,
        },
        PermissionResult::Passthrough {
            message,
            suggestions,
            blocked_path,
            pending_classifier_check,
            ..
        } => PermissionResult::Ask {
            message,
            updated_input: None,
            decision_reason,
            suggestions,
            blocked_path,
            metadata: None,
            is_bash_security_check_for_misparsing: false,
            pending_classifier_check,
            content_blocks: Vec::new(),
        },
        PermissionResult::Allow { .. } | PermissionResult::Deny { .. } => PermissionResult::Ask {
            message: create_permission_request_message(None),
            updated_input: None,
            decision_reason,
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_bash_security_check_for_misparsing: false,
            pending_classifier_check: None,
            content_blocks: Vec::new(),
        },
    }
}

/// The rule [`with_segment_rules`] applies: the first deny rule that matches
/// a segment of [`rule_segments`], otherwise the first ask rule. A segment is
/// matched as a subcommand is (`bashToolCheckPermission`, `:1072-1080`):
/// prefix mode, leading env assignments and safe wrappers stripped, no
/// compound re-split. Without deny and ask rules nothing is split or parsed.
fn segment_rules(
    command: &str,
    ast_root: &crate::utils::bash::parser::ParseCommandRawResult<'_>,
    ast_commands: Option<&[crate::utils::bash::ast::SimpleCommand]>,
    tool_permission_context: &ToolPermissionContext,
) -> Option<(
    crate::types::permissions::PermissionBehavior,
    PermissionRule,
)> {
    use crate::types::permissions::PermissionBehavior;
    use crate::utils::bash::parser::ParseCommandRawResult;
    let deny_rules = get_rule_by_contents_for_tool_name(
        tool_permission_context,
        super::tool_name::BASH_TOOL_NAME,
        PermissionBehavior::Deny,
    );
    let ask_rules = get_rule_by_contents_for_tool_name(
        tool_permission_context,
        super::tool_name::BASH_TOOL_NAME,
        PermissionBehavior::Ask,
    );
    if deny_rules.is_empty() && ask_rules.is_empty() {
        return None;
    }
    // The AST path's tree, or a parse of the command where that path did not
    // parse (external builds, the injection check switched off). A command
    // over `MAX_COMMAND_LENGTH`, and one the parser stopped on, have no tree.
    let parsed_here;
    let tree = match ast_root {
        ParseCommandRawResult::Parsed(root) => Some(root),
        ParseCommandRawResult::ParseAborted(_) => None,
        ParseCommandRawResult::Unavailable => {
            parsed_here = (command.encode_utf16().count()
                <= crate::utils::bash::parser::MAX_COMMAND_LENGTH)
                .then(crate::utils::bash::bash_parser::get_parser_module)
                .flatten()
                .and_then(|module| (module.parse)(command, None).ok());
            parsed_here.as_ref()
        }
    };
    let segments = rule_segments(command, tree, ast_commands);
    let first_match = |rules, behavior| {
        segments.iter().find_map(|segment| {
            filter_rules_by_contents_matching_input(
                segment,
                rules,
                BashRuleMatchMode::Prefix,
                true,
                true,
                behavior,
            )
            .into_iter()
            .next()
        })
    };
    first_match(&deny_rules, PermissionBehavior::Deny)
        .map(|rule| (PermissionBehavior::Deny, rule))
        .or_else(|| {
            first_match(&ask_rules, PermissionBehavior::Ask)
                .map(|rule| (PermissionBehavior::Ask, rule))
        })
}

/// The segments [`segment_rules`] matches, without duplicates. Rust-only;
/// each source finds subcommands bash runs that another misses:
/// 1. `splitCommand_DEPRECATED`'s parts, each without the reserved words
///    that start it ([`strip_leading_reserved_words`]). They split what CC's
///    parser reads as one `[` test (`[a]||rm -rf x`, `[a] x|rm`). A part
///    that starts with the newline placeholder of `splitCommandWithOperators`
///    also goes in without it ([`after_new_line_placeholder`]). Where the
///    text has a `<<`, so do the parts of splitting it with the heredocs
///    where a second reading puts them
///    ([`split_with_line_scan_heredocs`]): `heredoc.ts` reads some heredoc
///    bounds wrong and hides a command bash runs in a body.
///
/// [`split_with_line_scan_heredocs`]: crate::utils::bash::commands::split_with_line_scan_heredocs
/// 2. The text of every `command`, `declaration_command` and `unset_command`
///    node of `tree`, nested ones included (subshells, substitutions,
///    control-flow bodies), walked with an explicit stack, also without
///    leading reserved words (`coproc rm -rf x`). They hold what
///    shell-quote cuts off: it takes a mid-word `#` for a comment to the end
///    of the string (`sed $ a#b;\rm x`), and it cannot parse `${x:-a b}`,
///    which bash expands before it runs the `rm` of
///    `echo ${x:-a b}; rm -rf x`.
/// 3. Where shell-quote's comment is no comment in bash
///    ([`shell_quote_comment_is_bash_comment`] on the whole command), the
///    parts of the text from that comment up to the next comment shell-quote
///    finds in it, and so on along the comments; after a comment bash ends
///    at a newline, from the newline on; at the last step, the parts of the
///    whole rest. This covers a command without a tree (over
///    `MAX_COMMAND_LENGTH`, or a parse the parser stopped), and a `#` inside
///    a `[` test. [`shell_quote_comment_chain`] finds every step's comment in
///    one pass, and each character is split once: a step leaves out the part
///    shell-quote makes of its own comment, a `#` and the whole rest of the
///    command, which as one segment per step grew with the square of the
///    number of `#`s. Two things stand in for what that part matched:
///    - A step's text loses its leading newlines before it is split; a
///      part a newline starts would otherwise keep the newline placeholder
///      (`__NEW_LINE_…__ rm -rf x`), as after a `#` alone on its line.
///    - [`add_lines_after_comments`]: the lines rule matching took from that
///      part, which drops its comment lines (`strip_comment_lines`), so that
///      its text starts at the first other line after the comment.
/// 4. The AST path's commands (`SimpleCommand.text`).
///
/// [`shell_quote_comment_is_bash_comment`]: crate::utils::bash::shell_quote::shell_quote_comment_is_bash_comment
/// [`shell_quote_comment_chain`]: crate::utils::bash::shell_quote::shell_quote_comment_chain
fn rule_segments(
    command: &str,
    tree: Option<&crate::utils::bash::parser::Node<'_>>,
    ast_commands: Option<&[crate::utils::bash::ast::SimpleCommand]>,
) -> indexmap::IndexSet<String> {
    use crate::utils::bash::shell_quote::{bash_comment_starts, shell_quote_comment_chain};
    let mut segments = indexmap::IndexSet::new();
    let add_parts = |segments: &mut indexmap::IndexSet<String>, text: &str| {
        let line_scan_parts = text
            .contains("<<")
            .then(|| crate::utils::bash::commands::split_with_line_scan_heredocs(text))
            .unwrap_or_default();
        for part in split_command_deprecated(text)
            .iter()
            .chain(&line_scan_parts)
        {
            let segment = strip_leading_reserved_words(part);
            insert_segment(segments, segment);
            if let Some(rest) = after_new_line_placeholder(segment) {
                insert_segment(segments, strip_leading_reserved_words(rest));
            }
        }
    };
    add_parts(&mut segments, command);

    if let Some(tree) = tree {
        let mut stack = vec![tree];
        while let Some(node) = stack.pop() {
            if matches!(
                node.r#type,
                "command" | "declaration_command" | "unset_command"
            ) {
                let segment = strip_leading_reserved_words(node.text);
                if !segment.is_empty() && !segments.contains(segment) {
                    segments.insert(segment.to_string());
                }
            }
            stack.extend(node.children.iter().rev());
        }
    }

    // A step starts after the `#` of the comment before it (or after the
    // newline that ends a bash comment), and its text runs to the `#` of the
    // comment shell-quote finds in it, or at the last step to the end.
    if command.contains('#') {
        let mut bash_comments = bash_comment_starts(command).into_iter().peekable();
        let mut first_comment = None;
        let mut step = None;
        shell_quote_comment_chain(command, |hash| {
            first_comment.get_or_insert(hash);
            while bash_comments.next_if(|&start| start < hash).is_some() {}
            let next = if bash_comments.peek() == Some(&hash) {
                hash + command[hash..].find('\n')? + 1
            } else {
                hash + 1
            };
            if let Some(step) = step {
                add_parts(&mut segments, command[step..hash].trim_start_matches('\n'));
            }
            step = Some(next);
            Some(next)
        });
        if let (Some(step), Some(first_comment)) = (step, first_comment) {
            add_parts(&mut segments, command[step..].trim_start_matches('\n'));
            add_lines_after_comments(&mut segments, command, first_comment);
        }
    }

    for ast_command in ast_commands.unwrap_or_default() {
        if !segments.contains(ast_command.text.as_str()) {
            segments.insert(ast_command.text.clone());
        }
    }
    segments
}

/// Adds `segment` to [`rule_segments`]' set unless it is empty or there.
fn insert_segment(segments: &mut indexmap::IndexSet<String>, segment: &str) {
    if !segment.is_empty() && !segments.contains(segment) {
        segments.insert(segment.to_string());
    }
}

/// DEVIATION(SECURITY), Rust-only, for [`rule_segments`]: the rest of a
/// `splitCommand_DEPRECATED` part after the newline placeholder at its start,
/// blanks after it dropped. `splitCommandWithOperators` (`commands.ts:146-236`)
/// writes each newline as `\n<placeholder>\n` and maps back only that form;
/// the placeholder starts a part where no word comes before it, at the start
/// of the text or after an operator, and the next word joins it there with a
/// space. So `echo a &&\nrm -rf x` gives `__NEW_LINE_<salt>__ rm -rf x`,
/// which no rule matches, while bash runs the `rm`. Both go in, the part as
/// it is and without the placeholder.
fn after_new_line_placeholder(segment: &str) -> Option<&str> {
    let mut rest = segment;
    let mut found = false;
    while let Some(after) = rest.strip_prefix("__NEW_LINE_") {
        let Some((salt, after)) = after.split_at_checked(16) else {
            break;
        };
        let Some(after) = after.strip_prefix("__") else {
            break;
        };
        if !salt.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            break;
        }
        rest = after.trim_start_matches(crate::utils::string_utils::is_js_whitespace);
        found = true;
    }
    found.then_some(rest)
}

/// Source 3's lines, Rust-only, for [`rule_segments`]: what rule matching
/// took from the `#…` part shell-quote made of each step's comment. That
/// part runs to the end of the command, and the matching
/// (`filter_rules_by_contents_matching_input`) drops its comment lines, the
/// first among them (`strip_comment_lines`, which the env-var and wrapper
/// stripping run), so its text starts at the first other line after the
/// comment and goes on to the end. A prefix rule matches on that start; an
/// exact rule, and a wildcard whose match stays on one line, only where the
/// text is that one line. Each such line goes in once: for every `#` from
/// the chain's first comment on (the legacy split's comment can be another
/// `#` than the scan's, where it extracts a heredoc), the first line after
/// its line that is no comment line, and, while a line is all leading env
/// assignments and safe wrappers (with a comment after them) that the
/// stripping removes, the line after it. The lines are those of the command
/// and, where they differ, of the command with its continuation lines
/// joined, which is the text the legacy split reads.
///
/// Not covered: a rule whose match needs several of those lines at once (an
/// exact rule with a newline in it, a wildcard whose `*` takes a newline);
/// that needs the whole text after each comment, which is what grew with the
/// square of the number of `#`s.
fn add_lines_after_comments(
    segments: &mut indexmap::IndexSet<String>,
    command: &str,
    first_comment: usize,
) {
    add_first_lines_after_hashes(segments, command, first_comment);
    let joined = crate::utils::bash::commands::join_continuation_lines(command);
    if joined != command {
        // A `#` ends no continuation, so the prefix before it joins alone.
        let from =
            crate::utils::bash::commands::join_continuation_lines(&command[..first_comment]).len();
        add_first_lines_after_hashes(segments, &joined, from);
    }
}

/// [`add_lines_after_comments`] on one text, over the `#`s from `from` on,
/// each line looked at once.
fn add_first_lines_after_hashes(
    segments: &mut indexmap::IndexSet<String>,
    text: &str,
    from: usize,
) {
    let mut ends = text
        .match_indices('\n')
        .map(|(end, _)| end)
        .collect::<Vec<_>>();
    ends.push(text.len());
    // A line as `str::lines` gives it, which is what `strip_comment_lines`
    // keeps.
    let line = |index: usize| {
        let start = index
            .checked_sub(1)
            .map_or(0, |previous| ends[previous] + 1);
        let line = &text[start..ends[index]];
        line.strip_suffix('\r').unwrap_or(line)
    };
    let mut hash_line = 0;
    // The last line taken, and the first line not looked at: the lines
    // between them are comment lines.
    let mut last_taken = None;
    let mut next = 0;
    for (hash, _) in text[from..].match_indices('#') {
        let hash = from + hash;
        while ends[hash_line] < hash {
            hash_line += 1;
        }
        // Before the last line taken, the first other line after this `#`
        // is a line taken, and so are the lines its run goes on to.
        if last_taken.is_some_and(|last| hash_line < last) {
            continue;
        }
        next = next.max(hash_line + 1);
        let mut previous = None;
        while next < ends.len() {
            let candidate = line(next);
            let trimmed = candidate.js_trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                next += 1;
                continue;
            }
            if previous.is_some_and(|previous| !stripped_away_before(previous, candidate)) {
                break;
            }
            insert_segment(segments, candidate);
            insert_segment(segments, strip_leading_reserved_words(candidate));
            last_taken = Some(next);
            previous = Some(candidate);
            next += 1;
        }
    }
}

/// Whether rule matching keeps nothing of `line` when `next` follows it, as
/// with leading env assignments and safe wrappers and nothing else on the
/// line: among the candidates it matches a deny or ask rule against
/// ([`commands_to_try`], as [`segment_rules`] matches), one is a candidate
/// of `next` on its own, or the end of `next`'s text.
fn stripped_away_before(line: &str, next: &str) -> bool {
    use crate::types::permissions::PermissionBehavior;
    let candidates = |text: &str| {
        commands_to_try(
            text,
            BashRuleMatchMode::Prefix,
            true,
            PermissionBehavior::Deny,
        )
    };
    let next_text = next.js_trim();
    let own = candidates(next);
    candidates(&format!("{line}\n{next}"))
        .iter()
        .filter(|candidate| !candidate.is_empty())
        .any(|candidate| own.contains(candidate) || next_text.ends_with(candidate.as_str()))
}

/// A segment without the reserved words bash reads before the command it
/// runs: `splitCommand_DEPRECATED` keeps them, giving `do rm -rf x`,
/// `then rm -rf x` or `{ rm -rf x`, and CC's parser reads `coproc` as a
/// command name, so `coproc rm -rf x` is a `command` node (bash 5.3.20 runs
/// the `rm` as a coprocess). Rust-only, for [`rule_segments`].
fn strip_leading_reserved_words(segment: &str) -> &str {
    const BLANKS: [char; 3] = [' ', '\t', '\n'];
    let mut rest = segment.trim_start_matches(BLANKS);
    loop {
        let Some(end) = rest.find(BLANKS) else {
            return rest;
        };
        if !matches!(
            &rest[..end],
            "!" | "{"
                | "do"
                | "then"
                | "else"
                | "elif"
                | "if"
                | "while"
                | "until"
                | "time"
                | "coproc"
        ) {
            return rest;
        }
        rest = rest[end..].trim_start_matches(BLANKS);
    }
}

/// Maps to: CC `bashToolCheckPermission(...)` (`:1050-1178`). The trimmed
/// `command` (`:1056`) is only for the deny message and the suggestion; rule
/// matching, the path, sed, mode and read-only checks and every
/// `updatedInput` take `input`. With the subcommand's AST (`astCommand`),
/// prefix rules skip the compound re-split (`:1077-1080`) and the path check
/// takes its argv and redirects (`:1112-1119`).
fn bash_tool_check_permission(
    input: &serde_json::Value,
    tool_permission_context: &ToolPermissionContext,
    compound_command_has_cd: bool,
    ast_command: Option<&crate::utils::bash::ast::SimpleCommand>,
    cwd: &std::path::Path,
) -> PermissionResult {
    let input_command = input["command"].as_str().unwrap_or_default();
    let command = input_command.js_trim();
    let exact_match = bash_tool_check_exact_match_permission(input, tool_permission_context);
    if matches!(
        exact_match,
        PermissionResult::Deny { .. } | PermissionResult::Ask { .. }
    ) {
        return exact_match;
    }

    let matching = matching_rules_for_input(
        input_command,
        tool_permission_context,
        BashRuleMatchMode::Prefix,
        ast_command.is_some(),
    );
    if let Some(rule) = matching.matching_deny_rules.first() {
        return PermissionResult::Deny {
            message: format!("Permission to use Bash with command {command} has been denied."),
            decision_reason: PermissionDecisionReason::Rule { rule: rule.clone() },
            tool_use_id: None,
        };
    }
    if let Some(rule) = matching.matching_ask_rules.first() {
        return PermissionResult::Ask {
            message: create_permission_request_message(None),
            updated_input: None,
            decision_reason: Some(PermissionDecisionReason::Rule { rule: rule.clone() }),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_bash_security_check_for_misparsing: false,
            pending_classifier_check: None,
            content_blocks: Vec::new(),
        };
    }

    let cwd_string = cwd.display().to_string();
    let path_result = match ast_command {
        Some(ast_command) => super::path_validation::check_path_constraints_from_ast(
            std::slice::from_ref(ast_command),
            &cwd_string,
            tool_permission_context,
            compound_command_has_cd,
        ),
        None => super::path_validation::check_path_constraints(
            input_command,
            &cwd_string,
            tool_permission_context,
            compound_command_has_cd,
        ),
    };
    if !matches!(path_result, PermissionResult::Passthrough { .. }) {
        return path_result;
    }

    if matches!(exact_match, PermissionResult::Allow { .. }) {
        return exact_match;
    }
    if let Some(rule) = matching.matching_allow_rules.first() {
        return PermissionResult::Allow {
            updated_input: Some(input.clone()),
            user_modified: None,
            decision_reason: Some(PermissionDecisionReason::Rule { rule: rule.clone() }),
            tool_use_id: None,
            accept_feedback: None,
            content_blocks: Vec::new(),
        };
    }

    let sed_result =
        super::sed_validation::check_sed_constraints(input_command, tool_permission_context);
    if !matches!(sed_result, PermissionResult::Passthrough { .. }) {
        return sed_result;
    }

    let mode_result =
        super::mode_validation::check_permission_mode(input_command, tool_permission_context);
    if !matches!(mode_result, PermissionResult::Passthrough { .. }) {
        return mode_result;
    }

    if super::read_only_validation::check_read_only_constraints(input_command, cwd) {
        return PermissionResult::Allow {
            updated_input: Some(input.clone()),
            user_modified: None,
            decision_reason: Some(PermissionDecisionReason::Other {
                reason: "Read-only command is allowed".to_string(),
            }),
            tool_use_id: None,
            accept_feedback: None,
            content_blocks: Vec::new(),
        };
    }

    let reason = PermissionDecisionReason::Other {
        reason: "This command requires approval".to_string(),
    };
    PermissionResult::Passthrough {
        message: create_permission_request_message(Some(&reason)),
        decision_reason: Some(reason),
        suggestions: suggestion_for_exact_command(command),
        blocked_path: None,
        pending_classifier_check: build_pending_classifier_check(command, tool_permission_context),
    }
}

/// Maps to: CC `checkCommandAndSuggestRules(...)` (`:1183-1255`).
fn check_command_and_suggest_rules(
    input: &serde_json::Value,
    tool_permission_context: &ToolPermissionContext,
    command_prefix: Option<&str>,
    compound_command_has_cd: bool,
    ast_parse_succeeded: bool,
    cwd: &std::path::Path,
) -> PermissionResult {
    let command = input["command"].as_str().unwrap_or_default();
    let exact_match = bash_tool_check_exact_match_permission(input, tool_permission_context);
    if matches!(
        exact_match,
        PermissionResult::Deny { .. } | PermissionResult::Ask { .. }
    ) {
        return exact_match;
    }

    // CC `:1200-1204` passes no AST command here.
    let permission_result = bash_tool_check_permission(
        input,
        tool_permission_context,
        compound_command_has_cd,
        None,
        cwd,
    );
    if matches!(
        permission_result,
        PermissionResult::Deny { .. } | PermissionResult::Ask { .. }
    ) {
        return permission_result;
    }

    // CC `:1217-1220`: skipped when the AST parse succeeded.
    if !ast_parse_succeeded
        && !crate::utils::env_utils::is_env_truthy(
            crate::utils::process_env::var("CLAUDE_CODE_DISABLE_COMMAND_INJECTION_CHECK")
                .as_deref(),
        )
    {
        // CC `bashPermissions.ts:1221-1236`: an `'other'` reason carrying the
        // validator's message.
        let safety_result = super::bash_security::bash_command_is_safe_async_deprecated(command);
        if !matches!(safety_result, PermissionResult::Passthrough { .. }) {
            let reason = PermissionDecisionReason::Other {
                reason: match safety_result {
                    PermissionResult::Ask { message, .. } if !message.is_empty() => message,
                    _ => "This command contains patterns that could pose security risks and requires approval"
                        .to_string(),
                },
            };
            return PermissionResult::Ask {
                message: create_permission_request_message(Some(&reason)),
                updated_input: None,
                decision_reason: Some(reason),
                suggestions: Vec::new(),
                blocked_path: None,
                metadata: None,
                is_bash_security_check_for_misparsing: false,
                pending_classifier_check: None,
                content_blocks: Vec::new(),
            };
        }
    }

    if matches!(permission_result, PermissionResult::Allow { .. }) {
        return permission_result;
    }

    let suggested_updates = command_prefix
        .map(suggestion_for_prefix)
        .unwrap_or_else(|| suggestion_for_exact_command(command));
    match permission_result {
        PermissionResult::Passthrough {
            message,
            decision_reason,
            blocked_path,
            pending_classifier_check,
            ..
        } => PermissionResult::Passthrough {
            message,
            decision_reason,
            suggestions: suggested_updates,
            blocked_path,
            pending_classifier_check,
        },
        other => other,
    }
}

/// Maps to CC `checkSandboxAutoAllow(...)` (`bashPermissions.ts:1270-1359`):
/// explicit deny wins across the full command and every `splitCommand`
/// subcommand, ask is next, otherwise OS-sandbox execution is auto-allowed.
pub fn check_sandbox_auto_allow(
    input: &serde_json::Value,
    tool_permission_context: &ToolPermissionContext,
) -> PermissionResult {
    check_sandbox_auto_allow_with_subcommands(input, tool_permission_context, None)
}

/// The same CC `checkSandboxAutoAllow`, called where the AST parse
/// succeeded (CC calls it with the input alone, `:1836-1839`). The rules are
/// matched on CC's `splitCommand` subcommands first, then on every AST
/// command span.
///
/// DEVIATION(SECURITY): the AST pass is Rust-only. `splitCommand` keeps the
/// control-flow keyword in its parts (`then rm -rf x`, `do rm -rf x`), so
/// under a `Bash(rm:*)` deny with sandboxing and `autoAllowBashIfSandboxed`
/// on, CC auto-allows `if true; then rm -rf x; fi` and
/// `for f in a; do rm -rf x; done` with and without `TREE_SITTER_BASH`
/// (`hasPermissionsToUseTool` under Bun: bypassPermissions allows, default
/// and auto give `Auto-allowed with sandbox`). The AST spans (`rm -rf x`)
/// still hit the rule, so Rust denies. Without the pass Rust follows CC.
pub fn check_sandbox_auto_allow_from_ast(
    input: &serde_json::Value,
    commands: &[crate::utils::bash::ast::SimpleCommand],
    tool_permission_context: &ToolPermissionContext,
) -> PermissionResult {
    let spans = commands
        .iter()
        .map(|command| command.text.as_str())
        .collect::<Vec<_>>();
    check_sandbox_auto_allow_with_subcommands(input, tool_permission_context, Some(&spans))
}

fn check_sandbox_auto_allow_with_subcommands(
    input: &serde_json::Value,
    tool_permission_context: &ToolPermissionContext,
    ast_spans: Option<&[&str]>,
) -> PermissionResult {
    // CC `:1274` `input.command.trim()`.
    let command = input["command"].as_str().unwrap_or_default().js_trim();
    let full = matching_rules_for_input(
        command,
        tool_permission_context,
        BashRuleMatchMode::Prefix,
        false,
    );
    if let Some(rule) = full.matching_deny_rules.first() {
        return PermissionResult::Deny {
            message: format!("Permission to use Bash with command {command} has been denied."),
            decision_reason: PermissionDecisionReason::Rule { rule: rule.clone() },
            tool_use_id: None,
        };
    }

    // CC `:1303-1336`: each `splitCommand` subcommand when there are several,
    // deny first across all of them. Then, Rust-only, each AST span the same
    // way, a single one included: the only span of
    // `for f in a; do rm -rf x; done` is `rm -rf x`, not the full command.
    let mut first_ask = None;
    let split = split_command_deprecated(command);
    let subcommands = if split.len() > 1 {
        split.iter().map(String::as_str).collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    for &subcommand in subcommands.iter().chain(ast_spans.unwrap_or_default()) {
        let matching = matching_rules_for_input(
            subcommand,
            tool_permission_context,
            BashRuleMatchMode::Prefix,
            false,
        );
        if let Some(rule) = matching.matching_deny_rules.first() {
            return PermissionResult::Deny {
                message: format!("Permission to use Bash with command {command} has been denied."),
                decision_reason: PermissionDecisionReason::Rule { rule: rule.clone() },
                tool_use_id: None,
            };
        }
        first_ask = first_ask.or_else(|| matching.matching_ask_rules.first().cloned());
    }
    first_ask = first_ask.or_else(|| full.matching_ask_rules.first().cloned());
    if let Some(rule) = first_ask {
        return PermissionResult::Ask {
            message: create_permission_request_message(None),
            updated_input: None,
            decision_reason: Some(PermissionDecisionReason::Rule { rule }),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_bash_security_check_for_misparsing: false,
            pending_classifier_check: None,
            content_blocks: Vec::new(),
        };
    }

    // CC `:1351-1358` `updatedInput: input`, not the trimmed command.
    PermissionResult::Allow {
        updated_input: Some(input.clone()),
        user_modified: None,
        decision_reason: Some(PermissionDecisionReason::Other {
            reason: "Auto-allowed with sandbox (autoAllowBashIfSandboxed enabled)".to_string(),
        }),
        tool_use_id: None,
        accept_feedback: None,
        content_blocks: Vec::new(),
    }
}

fn ask_without_suggestions(reason: &str) -> PermissionResult {
    let decision_reason = PermissionDecisionReason::Other {
        reason: reason.to_string(),
    };
    PermissionResult::Ask {
        message: create_permission_request_message(Some(&decision_reason)),
        updated_input: None,
        decision_reason: Some(decision_reason),
        suggestions: Vec::new(),
        blocked_path: None,
        metadata: None,
        is_bash_security_check_for_misparsing: false,
        pending_classifier_check: None,
        content_blocks: Vec::new(),
    }
}

/// Maps to CC `filterCdCwdSubcommands(...)` (`bashPermissions.ts:1367-1382`):
/// drops the `cd <cwd>` a model likes to prepend and keeps the AST commands
/// aligned with what is left.
fn filter_cd_cwd_subcommands<'a>(
    raw_subcommands: Vec<String>,
    ast_commands: Option<&'a [crate::utils::bash::ast::SimpleCommand]>,
    cwd: &str,
    cwd_mingw: &str,
) -> (
    Vec<String>,
    Vec<Option<&'a crate::utils::bash::ast::SimpleCommand>>,
) {
    let cd_cwd = format!("cd {cwd}");
    let cd_cwd_mingw = format!("cd {cwd_mingw}");
    raw_subcommands
        .into_iter()
        .enumerate()
        .filter(|(_, command)| *command != cd_cwd && *command != cd_cwd_mingw)
        .map(|(index, command)| {
            (
                command,
                ast_commands.and_then(|commands| commands.get(index)),
            )
        })
        .unzip()
}

/// Maps to: CC `bashToolHasPermission(...)` (`bashPermissions.ts:1663-2557`),
/// all of `BashTool.checkPermissions` (`BashTool.tsx:755-757`). `input` is
/// the whole (parsed) tool input. The allows built at this level hand it back
/// as `updatedInput` (`:2374`, `:2464`, and the exact-match, sandbox and
/// pipe-segment allows passed through), so that `run_in_background`, `timeout`
/// and `dangerouslyDisableSandbox` survive the permission decision. Two CC
/// answers carry only `command`, and stay that way here: the
/// single-subcommand result (`:2406-2432`, checked with
/// `{ command: subcommands[0] }`) and acceptEdits mode validation
/// (`modeValidation.ts:44`). `command` is
/// `input.command` as the tool received it: CC trims nowhere on the way in, so
/// the security validators see the leading and trailing characters too. The
/// AST parse (CC's `bashParser.ts`, `utils/bash/bash_parser.rs`) runs in
/// internal builds only (CC `TREE_SITTER_BASH`);
/// external builds take the legacy path. The Bash prompt-rule classifiers
/// (`:1859-1971`) are disabled in both.
pub fn bash_tool_has_permission(
    input: &serde_json::Value,
    tool_permission_context: &ToolPermissionContext,
    cwd: &std::path::Path,
) -> PermissionResult {
    let command = input["command"].as_str().unwrap_or_default();
    // CC `shouldUseSandbox(input)` (`:1834`) reads it off the input.
    let dangerously_disable_sandbox = input["dangerouslyDisableSandbox"]
        .as_bool()
        .unwrap_or(false);
    let injection_check_disabled = crate::utils::env_utils::is_env_truthy(
        crate::utils::process_env::var("CLAUDE_CODE_DISABLE_COMMAND_INJECTION_CHECK").as_deref(),
    );

    // CC `:1670-1806`: parse once (`parseCommandRaw`), then
    // `parseForSecurityFromAst`; no tree (an empty or over-long command) is
    // `parse-unavailable`, the legacy path. The tree also feeds the operator
    // check below (`astRoot`, `:1981`).
    //
    // CC: under TREE_SITTER_BASH_SHADOW (on in the production build) the
    // shadow block (`:1683-1740`) also parses here, records
    // `tengu_tree_sitter_shadow`, then forces `parse-unavailable` — joins
    // with analytics; the decision is the legacy path the external audience
    // takes. The internal audience is CC with TREE_SITTER_BASH and without
    // the shadow (the corpus oracle's build), so the shadow override does
    // not reach this path.
    use crate::utils::bash::parser::{ParseCommandRawResult, parse_command_raw};
    let ast_root = if crate::utils::build_profile::build_audience().is_internal()
        && !injection_check_disabled
    {
        parse_command_raw(command)
    } else {
        ParseCommandRawResult::Unavailable
    };
    let mut ast_result = None;
    if !matches!(ast_root, ParseCommandRawResult::Unavailable) {
        let parsed = match &ast_root {
            ParseCommandRawResult::Parsed(root) => {
                crate::utils::bash::ast::parse_for_security_from_ast(command, Ok(root))
            }
            ParseCommandRawResult::ParseAborted(abort) => {
                crate::utils::bash::ast::parse_for_security_from_ast(command, Err(*abort))
            }
            ParseCommandRawResult::Unavailable => {
                crate::utils::bash::ast::ParseForSecurityResult::ParseUnavailable
            }
        };
        match parsed {
            crate::utils::bash::ast::ParseForSecurityResult::TooComplex { reason, .. } => {
                return with_segment_rules(
                    ast_security_result(input, tool_permission_context, &reason, &[]),
                    command,
                    &ast_root,
                    None,
                    tool_permission_context,
                );
            }
            crate::utils::bash::ast::ParseForSecurityResult::Simple { commands } => {
                if let crate::utils::bash::ast::SemanticCheckResult::Unsafe { reason } =
                    crate::utils::bash::ast::check_semantics(&commands)
                {
                    return with_segment_rules(
                        ast_security_result(input, tool_permission_context, &reason, &commands),
                        command,
                        &ast_root,
                        Some(&commands),
                        tool_permission_context,
                    );
                }
                ast_result = Some(commands);
            }
            crate::utils::bash::ast::ParseForSecurityResult::ParseUnavailable => {}
        }
    }
    let ast_commands = ast_result.as_deref();
    // Every answer below goes through the segment rules before it returns,
    // except an exact deny, which already denies.
    let answer = |result| {
        with_segment_rules(
            result,
            command,
            &ast_root,
            ast_commands,
            tool_permission_context,
        )
    };

    // CC `:1811-1827`: the shell-quote pre-check of the legacy path, which the
    // injection-check switch does not skip.
    if ast_commands.is_none()
        && let Err(error) = crate::utils::bash::shell_quote::try_parse_shell_command(command, None)
    {
        let decision_reason = PermissionDecisionReason::Other {
            reason: format!("Command contains malformed syntax that cannot be parsed: {error}"),
        };
        return answer(PermissionResult::Ask {
            message: create_permission_request_message(Some(&decision_reason)),
            updated_input: None,
            decision_reason: Some(decision_reason),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_bash_security_check_for_misparsing: false,
            pending_classifier_check: None,
            content_blocks: Vec::new(),
        });
    }

    // CC `:1829-1843`.
    let settings = crate::utils::settings::get_initial_settings();
    if crate::utils::sandbox::sandbox_adapter::is_auto_allow_bash_if_sandboxed_enabled(&settings)
        && super::should_use_sandbox::should_use_sandbox(&super::should_use_sandbox::SandboxInput {
            command: Some(command.to_string()),
            dangerously_disable_sandbox,
        })
    {
        let sandbox_auto_allow_result = match ast_commands {
            Some(commands) => {
                check_sandbox_auto_allow_from_ast(input, commands, tool_permission_context)
            }
            None => check_sandbox_auto_allow(input, tool_permission_context),
        };
        // `has_obscured_command_names`: its deny or ask stands as in CC; only
        // its allow gives way to the checks below.
        if !(matches!(sandbox_auto_allow_result, PermissionResult::Allow { .. })
            && has_obscured_command_names(command))
        {
            return answer(sandbox_auto_allow_result);
        }
    }

    // CC `:1846-1854`: only an exact deny returns here; an exact ask rule
    // takes effect where a subcommand matches it (`:1065-1070`).
    let exact_match_result = bash_tool_check_exact_match_permission(input, tool_permission_context);
    if matches!(exact_match_result, PermissionResult::Deny { .. }) {
        return exact_match_result;
    }
    let injection_check_enabled = !injection_check_disabled;

    // CC's `getCwd()` for the path checks (`:2047`, `:2278`).
    let cwd_string = cwd.display().to_string();
    let result = 'checks: {
        // CC `:1976-2076`: operators first, every pipe segment going through
        // this whole function. A parsed tree here is one the walk took to a
        // simple result: the other results returned above.
        let mut command_operator_result =
            super::bash_command_helpers::check_command_operator_permissions(
                input,
                |segment_input| {
                    bash_tool_has_permission(segment_input, tool_permission_context, cwd)
                },
                super::bash_command_helpers::CommandIdentityCheckers::default(),
                match &ast_root {
                    ParseCommandRawResult::Parsed(root) => Some(root),
                    _ => None,
                },
            );
        if !matches!(
            command_operator_result,
            PermissionResult::Passthrough { .. }
        ) {
            if matches!(command_operator_result, PermissionResult::Allow { .. }) {
                // CC `:2002-2036`: the segments were checked without their
                // redirections, so the original command is checked again,
                // on the legacy path only.
                if ast_commands.is_none()
                    && let PermissionResult::Ask { message, .. } =
                        super::bash_security::bash_command_is_safe_async_deprecated(command)
                {
                    let reason = PermissionDecisionReason::Other { reason: message };
                    break 'checks PermissionResult::Ask {
                        message: create_permission_request_message(Some(&reason)),
                        updated_input: None,
                        decision_reason: Some(reason),
                        suggestions: Vec::new(),
                        blocked_path: None,
                        metadata: None,
                        is_bash_security_check_for_misparsing: false,
                        pending_classifier_check: build_pending_classifier_check(
                            command,
                            tool_permission_context,
                        ),
                        content_blocks: Vec::new(),
                    };
                }
                // CC `:2045-2055`.
                let path_result = match ast_commands {
                    Some(commands) => super::path_validation::check_path_constraints_from_ast(
                        commands,
                        &cwd_string,
                        tool_permission_context,
                        command_has_any_cd(command),
                    ),
                    None => super::path_validation::check_path_constraints(
                        command,
                        &cwd_string,
                        tool_permission_context,
                        command_has_any_cd(command),
                    ),
                };
                if !matches!(path_result, PermissionResult::Passthrough { .. }) {
                    break 'checks path_result;
                }
            }
            // CC `:2060-2073`.
            if let PermissionResult::Ask {
                pending_classifier_check,
                ..
            } = &mut command_operator_result
            {
                *pending_classifier_check =
                    build_pending_classifier_check(command, tool_permission_context);
            }
            break 'checks command_operator_result;
        }

        // CC `:2085-2142`: the legacy misparsing gate, skipped when the AST
        // parse succeeded. Only a misparsing ask stops here, and only if it
        // survives the re-check of the command with its safe heredoc
        // substitutions stripped; every other ask falls through to the
        // subcommand checks.
        if ast_commands.is_none()
            && injection_check_enabled
            && let PermissionResult::Ask {
                message: gate_message,
                is_bash_security_check_for_misparsing: true,
                ..
            } = super::bash_security::bash_command_is_safe_async_deprecated(command)
        {
            let remainder_is_misparsing = super::bash_security::strip_safe_heredoc_substitutions(
                command,
            )
            .is_none_or(|remainder| {
                matches!(
                    super::bash_security::bash_command_is_safe_async_deprecated(&remainder),
                    PermissionResult::Ask {
                        is_bash_security_check_for_misparsing: true,
                        ..
                    }
                )
            });
            if remainder_is_misparsing {
                // CC `:2111-2117`: an exact allow rule is the user's choice
                // for this very command.
                if matches!(exact_match_result, PermissionResult::Allow { .. }) {
                    break 'checks exact_match_result.clone();
                }
                let decision_reason = PermissionDecisionReason::Other {
                    reason: gate_message,
                };
                break 'checks PermissionResult::Ask {
                    message: create_permission_request_message(Some(&decision_reason)),
                    updated_input: None,
                    decision_reason: Some(decision_reason),
                    suggestions: Vec::new(),
                    blocked_path: None,
                    metadata: None,
                    is_bash_security_check_for_misparsing: false,
                    pending_classifier_check: build_pending_classifier_check(
                        command,
                        tool_permission_context,
                    ),
                    content_blocks: Vec::new(),
                };
            }
        }

        // CC `:2147-2157`.
        let cwd_mingw = if matches!(
            crate::utils::platform::get_platform(),
            crate::utils::platform::Platform::Windows
        ) {
            crate::utils::windows_paths::windows_path_to_posix_path(&cwd_string)
        } else {
            cwd_string.clone()
        };
        let raw_subcommands = match ast_commands {
            Some(commands) => commands
                .iter()
                .map(|command| command.text.clone())
                .collect(),
            None => split_command_deprecated(command),
        };
        let (subcommands, ast_commands_by_index) =
            filter_cd_cwd_subcommands(raw_subcommands, ast_commands, &cwd_string, &cwd_mingw);

        // CC `:2162-2179`, legacy path only.
        if ast_commands.is_none() && subcommands.len() > MAX_SUBCOMMANDS_FOR_SECURITY_CHECK {
            let reason = PermissionDecisionReason::Other {
                reason: format!(
                    "Command splits into {} subcommands, too many to safety-check individually",
                    subcommands.len()
                ),
            };
            break 'checks PermissionResult::Ask {
                message: create_permission_request_message(Some(&reason)),
                updated_input: None,
                decision_reason: Some(reason),
                suggestions: Vec::new(),
                blocked_path: None,
                metadata: None,
                is_bash_security_check_for_misparsing: false,
                pending_classifier_check: None,
                content_blocks: Vec::new(),
            };
        }

        // CC `:2182-2200`.
        let cd_commands = subcommands
            .iter()
            .filter(|subcommand| is_normalized_cd_command(subcommand))
            .count();
        if cd_commands > 1 {
            break 'checks ask_without_suggestions(
                "Multiple directory changes in one command require approval for clarity",
            );
        }
        let compound_command_has_cd = cd_commands > 0;

        // CC `:2209-2225`.
        if compound_command_has_cd
            && subcommands
                .iter()
                .any(|subcommand| is_normalized_git_command(subcommand.js_trim()))
        {
            break 'checks ask_without_suggestions(
                "Compound commands with cd and git require approval to prevent bare repository attacks",
            );
        }

        // CC `:2239-2246`: `{ command }`, the subcommand alone.
        let subcommand_permission_decisions = subcommands
            .iter()
            .zip(&ast_commands_by_index)
            .map(|(subcommand, ast_command)| {
                bash_tool_check_permission(
                    &serde_json::json!({ "command": subcommand }),
                    tool_permission_context,
                    compound_command_has_cd,
                    *ast_command,
                    cwd,
                )
            })
            .collect::<Vec<_>>();
        let decision_reasons = || -> indexmap::IndexMap<String, Box<PermissionResult>> {
            subcommands
                .iter()
                .cloned()
                .zip(
                    subcommand_permission_decisions
                        .iter()
                        .cloned()
                        .map(Box::new),
                )
                .collect()
        };

        // CC `:2249-2266`.
        if subcommand_permission_decisions
            .iter()
            .any(|decision| matches!(decision, PermissionResult::Deny { .. }))
        {
            break 'checks PermissionResult::Deny {
                message: format!("Permission to use Bash with command {command} has been denied."),
                decision_reason: PermissionDecisionReason::SubcommandResults {
                    reasons: decision_reasons(),
                },
                tool_use_id: None,
            };
        }

        // CC `:2276-2286`: redirections were stripped from the subcommands, so
        // the original command's paths are checked here (every AST command's,
        // the dropped `cd <cwd>` included).
        let path_result = match ast_commands {
            Some(commands) => super::path_validation::check_path_constraints_from_ast(
                commands,
                &cwd_string,
                tool_permission_context,
                compound_command_has_cd,
            ),
            None => super::path_validation::check_path_constraints(
                command,
                &cwd_string,
                tool_permission_context,
                compound_command_has_cd,
            ),
        };
        if matches!(path_result, PermissionResult::Deny { .. }) {
            break 'checks path_result;
        }

        // CC `:2288-2312`.
        let ask_subresult = subcommand_permission_decisions
            .iter()
            .find(|decision| matches!(decision, PermissionResult::Ask { .. }));
        let non_allow_count = subcommand_permission_decisions
            .iter()
            .filter(|decision| !matches!(decision, PermissionResult::Allow { .. }))
            .count();
        if matches!(path_result, PermissionResult::Ask { .. }) && ask_subresult.is_none() {
            break 'checks path_result;
        }

        // CC `:2319-2331`: one subcommand needs approval, so its own answer is
        // the answer.
        if let Some(ask_subresult) = ask_subresult
            && non_allow_count == 1
        {
            let mut result = ask_subresult.clone();
            if let PermissionResult::Ask {
                pending_classifier_check,
                ..
            } = &mut result
            {
                *pending_classifier_check =
                    build_pending_classifier_check(command, tool_permission_context);
            }
            break 'checks result;
        }
        let has_ask_subresult = ask_subresult.is_some();

        // CC `:2334-2336`.
        if matches!(exact_match_result, PermissionResult::Allow { .. }) {
            break 'checks exact_match_result.clone();
        }

        // CC `:2343-2367`, legacy path only.
        let has_possible_command_injection = ast_commands.is_none()
            && injection_check_enabled
            && subcommands.iter().any(|subcommand| {
                !matches!(
                    super::bash_security::bash_command_is_safe_async_deprecated(subcommand),
                    PermissionResult::Passthrough { .. }
                )
            });

        // CC `:2368-2385`: a command that splits into no subcommands passes
        // this `every`.
        if !has_possible_command_injection
            && subcommand_permission_decisions
                .iter()
                .all(|decision| matches!(decision, PermissionResult::Allow { .. }))
        {
            break 'checks PermissionResult::Allow {
                updated_input: Some(input.clone()),
                user_modified: None,
                decision_reason: Some(PermissionDecisionReason::SubcommandResults {
                    reasons: decision_reasons(),
                }),
                tool_use_id: None,
                accept_feedback: None,
                content_blocks: Vec::new(),
            };
        }

        // CC `:2390-2402` asks a prefix function only when a test injects one;
        // the prefix stays null.
        // CC `:2406-2432`: `{ command: subcommands[0] }`.
        if subcommands.len() == 1 {
            let mut result = check_command_and_suggest_rules(
                &serde_json::json!({ "command": subcommands[0] }),
                tool_permission_context,
                None,
                compound_command_has_cd,
                ast_commands.is_some(),
                cwd,
            );
            if let PermissionResult::Ask {
                pending_classifier_check,
                ..
            }
            | PermissionResult::Passthrough {
                pending_classifier_check,
                ..
            } = &mut result
            {
                *pending_classifier_check =
                    build_pending_classifier_check(command, tool_permission_context);
            }
            break 'checks result;
        }

        // CC `:2435-2451`: a `Map` keyed by subcommand, so a repeated
        // subcommand keeps its first position and its last result. Each
        // check gets `{ ...input, command: subcommand }` ("Pass through input
        // params like `sandbox`").
        let mut subcommand_results = indexmap::IndexMap::new();
        for subcommand in &subcommands {
            let mut subcommand_input = input.clone();
            if let Some(fields) = subcommand_input.as_object_mut() {
                fields.insert("command".to_string(), subcommand.clone().into());
            }
            subcommand_results.insert(
                subcommand.clone(),
                check_command_and_suggest_rules(
                    &subcommand_input,
                    tool_permission_context,
                    None,
                    compound_command_has_cd,
                    ast_commands.is_some(),
                    cwd,
                ),
            );
        }

        // CC `:2455-2470`.
        if subcommand_results
            .values()
            .all(|result| matches!(result, PermissionResult::Allow { .. }))
        {
            break 'checks PermissionResult::Allow {
                updated_input: Some(input.clone()),
                user_modified: None,
                decision_reason: Some(PermissionDecisionReason::SubcommandResults {
                    reasons: subcommand_results
                        .into_iter()
                        .map(|(subcommand, result)| (subcommand, Box::new(result)))
                        .collect(),
                }),
                tool_use_id: None,
                accept_feedback: None,
                content_blocks: Vec::new(),
            };
        }

        // CC `:2473-2514`: a `Map` keyed by the rule string.
        let mut collected_rules = indexmap::IndexMap::new();
        let mut collect_rule = |rule: crate::types::permissions::PermissionRuleValue| {
            collected_rules.insert(
                crate::utils::permissions::permission_rule_parser::permission_rule_value_to_string(
                    &rule,
                ),
                rule,
            );
        };
        for (subcommand, permission_result) in &subcommand_results {
            let (updates, is_ask, decision_reason) = match permission_result {
                PermissionResult::Ask {
                    suggestions,
                    decision_reason,
                    ..
                } => (suggestions, true, decision_reason),
                PermissionResult::Passthrough {
                    suggestions,
                    decision_reason,
                    ..
                } => (suggestions, false, decision_reason),
                PermissionResult::Allow { .. } | PermissionResult::Deny { .. } => continue,
            };
            let rules = crate::utils::permissions::permission_update::extract_rules(updates);
            let has_rules = !rules.is_empty();
            for rule in rules {
                collect_rule(rule);
            }
            if is_ask
                && !has_rules
                && !matches!(decision_reason, Some(PermissionDecisionReason::Rule { .. }))
            {
                for rule in crate::utils::permissions::permission_update::extract_rules(
                    &suggestion_for_exact_command(subcommand),
                ) {
                    collect_rule(rule);
                }
            }
        }

        // CC `:2523-2537`.
        let capped_rules = collected_rules
            .into_values()
            .take(MAX_SUGGESTED_RULES_FOR_COMPOUND)
            .collect::<Vec<_>>();
        let suggested_updates = if capped_rules.is_empty() {
            Vec::new()
        } else {
            vec![PermissionUpdate::AddRules {
                destination: crate::types::permissions::PermissionUpdateDestination::LocalSettings,
                behavior: crate::types::permissions::PermissionBehavior::Allow,
                rules: capped_rules,
            }]
        };

        // CC `:2516-2519`, `:2543-2556`.
        let decision_reason = PermissionDecisionReason::SubcommandResults {
            reasons: subcommand_results
                .into_iter()
                .map(|(subcommand, result)| (subcommand, Box::new(result)))
                .collect(),
        };
        let message = create_permission_request_message(Some(&decision_reason));
        let pending_classifier_check =
            build_pending_classifier_check(command, tool_permission_context);
        if has_ask_subresult {
            PermissionResult::Ask {
                message,
                updated_input: None,
                decision_reason: Some(decision_reason),
                suggestions: suggested_updates,
                blocked_path: None,
                metadata: None,
                is_bash_security_check_for_misparsing: false,
                pending_classifier_check,
                content_blocks: Vec::new(),
            }
        } else {
            PermissionResult::Passthrough {
                message,
                decision_reason: Some(decision_reason),
                suggestions: suggested_updates,
                blocked_path: None,
                pending_classifier_check,
            }
        }
    };
    answer(result)
}

/// Maps to CC `peekSpeculativeClassifierCheck(command)`.
pub fn peek_speculative_classifier_check(
    command: &str,
) -> Option<crate::utils::permissions::bash_classifier::ClassifierResult> {
    SPECULATIVE_CLASSIFIER_CHECKS
        .lock()
        .unwrap()
        .get(command)
        .cloned()
}

/// Maps to CC `startSpeculativeClassifierCheck(...)`.
///
/// The external/safe-disabled classifier policy means this normally returns
/// `false` and does not start network/model work. The storage boundary is still
/// present so future classifier enablement can be wired without moving files.
pub fn start_speculative_classifier_check(
    command: &str,
    tool_permission_context: &ToolPermissionContext,
    is_non_interactive_session: bool,
) -> bool {
    if !crate::utils::permissions::bash_classifier::is_classifier_permissions_enabled() {
        return false;
    }
    if tool_permission_context.mode == crate::types::permissions::PermissionMode::BypassPermissions
    {
        return false;
    }
    let descriptions =
        crate::utils::permissions::bash_classifier::get_bash_prompt_allow_descriptions(
            tool_permission_context,
        );
    if descriptions.is_empty() {
        return false;
    }
    // CC `bashPermissions.ts:1513` `const cwd = getCwd()`.
    let cwd = crate::utils::cwd::get_cwd().display().to_string();
    let result = futures::executor::block_on(
        crate::utils::permissions::bash_classifier::classify_bash_command(
            command,
            &cwd,
            &descriptions,
            crate::utils::permissions::bash_classifier::ClassifierBehavior::Allow,
            is_non_interactive_session,
        ),
    );
    SPECULATIVE_CLASSIFIER_CHECKS
        .lock()
        .unwrap()
        .insert(command.to_string(), result);
    true
}

/// Maps to CC `consumeSpeculativeClassifierCheck(command)`.
pub fn consume_speculative_classifier_check(
    command: &str,
) -> Option<crate::utils::permissions::bash_classifier::ClassifierResult> {
    SPECULATIVE_CLASSIFIER_CHECKS
        .lock()
        .unwrap()
        .remove(command)
}

/// Maps to CC `clearSpeculativeChecks()`.
pub fn clear_speculative_checks() {
    SPECULATIVE_CLASSIFIER_CHECKS.lock().unwrap().clear();
}

/// Maps to CC `awaitClassifierAutoApproval(pendingCheck, ...)`.
pub async fn await_classifier_auto_approval(
    pending_check: crate::utils::permissions::permission_result::PendingClassifierCheck,
    is_non_interactive_session: bool,
) -> Option<PermissionDecisionReason> {
    let classifier_result =
        if let Some(result) = consume_speculative_classifier_check(&pending_check.command) {
            result
        } else {
            crate::utils::permissions::bash_classifier::classify_bash_command(
                &pending_check.command,
                &pending_check.cwd,
                &pending_check.descriptions,
                crate::utils::permissions::bash_classifier::ClassifierBehavior::Allow,
                is_non_interactive_session,
            )
            .await
        };
    classifier_auto_approval_reason(classifier_result)
}

/// Maps to CC `executeAsyncClassifierCheck(...)` as a safe-disabled async seam.
pub async fn execute_async_classifier_check(
    pending_check: crate::utils::permissions::permission_result::PendingClassifierCheck,
    is_non_interactive_session: bool,
) -> Option<PermissionDecisionReason> {
    await_classifier_auto_approval(pending_check, is_non_interactive_session).await
}

fn classifier_auto_approval_reason(
    classifier_result: crate::utils::permissions::bash_classifier::ClassifierResult,
) -> Option<PermissionDecisionReason> {
    if crate::utils::permissions::bash_classifier::is_classifier_permissions_enabled()
        && classifier_result.matches
        && classifier_result.confidence
            == crate::utils::permissions::bash_classifier::ClassifierConfidence::High
    {
        Some(PermissionDecisionReason::Classifier {
            classifier: "bash_allow".to_string(),
            reason: format!(
                "Allowed by prompt rule: \"{}\"",
                classifier_result.matched_description.unwrap_or_default()
            ),
        })
    } else {
        None
    }
}

/// Maps to CC `buildPendingClassifierCheck(...)` with the current safe-disabled
/// classifier policy: real classifier RPCs are not run, but the official
/// metadata shape is preserved when allow descriptions are configured.
pub fn build_pending_classifier_check(
    command: &str,
    tool_permission_context: &ToolPermissionContext,
) -> Option<crate::utils::permissions::permission_result::PendingClassifierCheck> {
    if tool_permission_context.mode == crate::types::permissions::PermissionMode::BypassPermissions
    {
        return None;
    }
    let descriptions =
        crate::utils::permissions::bash_classifier::get_bash_prompt_allow_descriptions(
            tool_permission_context,
        );
    if descriptions.is_empty() {
        return None;
    }
    Some(
        crate::utils::permissions::permission_result::PendingClassifierCheck {
            command: command.to_string(),
            // CC `bashPermissions.ts:1478` `cwd: getCwd()`.
            cwd: crate::utils::cwd::get_cwd().display().to_string(),
            descriptions,
        },
    )
}

// Tool-local curry only; message formatting belongs to
// `utils/permissions/permissions.ts#createPermissionRequestMessage`.
fn create_permission_request_message(reason: Option<&PermissionDecisionReason>) -> String {
    crate::utils::permissions::permissions::create_permission_request_message(
        super::tool_name::BASH_TOOL_NAME,
        reason,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::permissions::{
        PermissionBehavior, PermissionRuleSource, PermissionRuleValue, PermissionUpdateDestination,
    };
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::{AudienceOverrideGuard, TempProjectDir};

    /// The DEVIATION(SECURITY) in `filter_rules_by_contents_matching_input`
    /// for a `#` inside `$'…'`: `\'` there does not end the quote, so bash
    /// and zsh print `a' #b` and then run `curl x`. shell-quote reads `$` and
    /// `'a\'`, so its comment starts at that `#` and the rebuilt command
    /// leaves out `; curl x`. An exact allow rule equal to the rebuilt
    /// command matches only that command, not this one.
    #[test]
    fn allow_rule_equal_to_rebuild_ending_inside_ansi_c_quote_does_not_match() {
        let command = "echo $'a\\' #b' ; curl x";
        let rebuilt = crate::utils::bash::commands::extract_output_redirections(command)
            .command_without_redirections;
        assert!(!rebuilt.contains("curl"), "{rebuilt:?}");
        let rules = indexmap::IndexMap::from([(
            rebuilt.clone(),
            PermissionRule {
                source: PermissionRuleSource::Session,
                rule_behavior: PermissionBehavior::Allow,
                rule_value: PermissionRuleValue::new("Bash", Some(rebuilt.clone())),
            },
        )]);
        let matching = |command: &str| {
            filter_rules_by_contents_matching_input(
                command,
                &rules,
                BashRuleMatchMode::Exact,
                false,
                false,
                PermissionBehavior::Allow,
            )
            .len()
        };
        assert_eq!((matching(command), matching(&rebuilt)), (0, 1));
    }

    #[test]
    fn simple_and_first_word_prefixes_match_official_filters() {
        assert_eq!(
            get_simple_command_prefix("git commit -m fix"),
            Some("git commit".to_string())
        );
        assert_eq!(
            get_simple_command_prefix("NODE_ENV=prod npm run build"),
            Some("npm run".to_string())
        );
        assert_eq!(get_simple_command_prefix("MY_VAR=1 npm run build"), None);
        assert_eq!(get_simple_command_prefix("ls -la"), None);
        assert_eq!(
            get_first_word_prefix("python3 script.py 2>&1 | tail -20"),
            Some("python3".to_string())
        );
        assert_eq!(get_first_word_prefix("bash -lc echo"), None);
    }

    #[test]
    fn suggestion_for_exact_command_prefers_stable_prefixes() {
        let updates = suggestion_for_exact_command("git commit -m fix");
        assert_eq!(
            updates,
            vec![PermissionUpdate::AddRules {
                destination: PermissionUpdateDestination::LocalSettings,
                behavior: PermissionBehavior::Allow,
                rules: vec![PermissionRuleValue::new(
                    "Bash",
                    Some("git commit:*".to_string())
                )],
            }]
        );
        let heredoc = suggestion_for_exact_command("cat <<EOF\nhello\nEOF");
        assert_eq!(
            heredoc,
            vec![PermissionUpdate::AddRules {
                destination: PermissionUpdateDestination::LocalSettings,
                behavior: PermissionBehavior::Allow,
                rules: vec![PermissionRuleValue::new("Bash", Some("cat:*".to_string()))],
            }]
        );
    }

    #[test]
    fn safe_wrapper_and_env_stripping_follow_official_security_boundaries() {
        assert_eq!(
            strip_safe_wrappers("NO_COLOR=1 timeout -k 5 10s git status"),
            "git status"
        );
        assert_eq!(
            strip_safe_wrappers("RUN=/tmp/x git status"),
            "RUN=/tmp/x git status"
        );
        assert_eq!(
            strip_safe_wrappers("# comment\nnohup -- git status"),
            "git status"
        );
        assert_eq!(
            strip_all_leading_env_vars("FOO=a=b denied_command", None),
            "denied_command"
        );
        assert_eq!(
            strip_all_leading_env_vars("PATH=/tmp git status", Some(&BINARY_HIJACK_VARS)),
            "PATH=/tmp git status"
        );
    }

    #[test]
    fn bash_matching_rules_match_official_later_source_metadata_for_duplicate_contents() {
        let mut context = ToolPermissionContext::default();
        context.always_allow_rules.insert(
            PermissionRuleSource::UserSettings,
            vec![PermissionRuleValue::new(
                super::super::tool_name::BASH_TOOL_NAME,
                Some("git status".to_string()),
            )],
        );
        context.always_allow_rules.insert(
            PermissionRuleSource::Session,
            vec![PermissionRuleValue::new(
                super::super::tool_name::BASH_TOOL_NAME,
                Some("git status".to_string()),
            )],
        );

        let matching =
            matching_rules_for_input("git status", &context, BashRuleMatchMode::Exact, false);
        assert_eq!(matching.matching_allow_rules.len(), 1);
        assert_eq!(
            matching.matching_allow_rules[0].source,
            PermissionRuleSource::Session
        );
    }

    #[test]
    fn argv_wrapper_stripping_matches_timeout_and_nice_forms() {
        assert_eq!(
            strip_wrappers_from_argv(&[
                "timeout".into(),
                "-k".into(),
                "5".into(),
                "10s".into(),
                "ls".into()
            ]),
            vec!["ls".to_string()]
        );
        assert_eq!(
            strip_wrappers_from_argv(&["nohup".into(), "--".into(), "rm".into()]),
            vec!["rm".to_string()]
        );
        assert_eq!(
            strip_wrappers_from_argv(&[
                "nice".into(),
                "-n".into(),
                "5".into(),
                "git".into(),
                "status".into()
            ]),
            vec!["git".to_string(), "status".to_string()]
        );
    }

    /// The legacy gate (`bashPermissions.ts:2085-2142`) answers a misparsing
    /// ask with `{ type: 'other', reason }`, the reason being the whole
    /// command's validator message (also when the heredoc remainder still
    /// misparses for another reason), the message that reason
    /// (`createPermissionRequestMessage`) and no suggestions (`:2119-2131`).
    /// The messages are CC 2.1.88's `bashCommandIsSafeAsync_DEPRECATED` under
    /// Node and Bun. A newline ask is no misparsing: the line continuation,
    /// the joined `ls` and the two `echo`s pass the subcommand checks. With
    /// its safe heredoc stripped, the protected write no longer misparses
    /// and the path check's `safetyCheck` answers.
    ///
    /// External build only: internal builds take the AST path first.
    #[test]
    fn legacy_gate_answers_misparsing_with_the_validator_message() {
        let _audience = AudienceOverrideGuard::set(BuildAudience::External);
        let context = ToolPermissionContext::default();
        let cwd = crate::utils::cwd::get_cwd();
        let unicode = "Command contains Unicode whitespace characters that could cause parsing inconsistencies";
        let substitution = "Command contains $() command substitution";
        let outcome = |command: &'static str| {
            let input = serde_json::json!({ "command": command });
            let label = match bash_tool_has_permission(&input, &context, &cwd) {
                PermissionResult::Ask {
                    message,
                    decision_reason: Some(PermissionDecisionReason::Other { reason }),
                    suggestions,
                    ..
                } if message == reason && suggestions.is_empty() => format!("other:{reason}"),
                PermissionResult::Ask {
                    decision_reason: Some(PermissionDecisionReason::SafetyCheck { .. }),
                    ..
                } => "safetyCheck".to_string(),
                PermissionResult::Allow { .. } => "allow".to_string(),
                other => format!("{other:?}"),
            };
            (command, label)
        };
        let other = |command, reason: &str| (command, format!("other:{reason}"));
        assert_eq!(
            [
                "echo \"\u{4f60}\u{597d}\u{3000}\u{4e16}\u{754c}\"",
                "echo \"a\u{a0}b\"",
                "echo a\\ b > .claude/settings.json",
                "echo {a,b} > .claude/settings.json",
                "echo $(id)",
                "echo \"$(cat <<'EOF'\nx\nEOF\n)\" {a,b}",
                "echo \"$(cat <<'EOF'\nexport X=1\nEOF\n)\" > .claude/settings.json",
                "ls \\\n-la",
                "l\\\ns",
                "echo a\necho b",
            ]
            .map(outcome),
            [
                other("echo \"\u{4f60}\u{597d}\u{3000}\u{4e16}\u{754c}\"", unicode),
                other("echo \"a\u{a0}b\"", unicode),
                other(
                    "echo a\\ b > .claude/settings.json",
                    "Command contains backslash-escaped whitespace that could alter command parsing"
                ),
                other(
                    "echo {a,b} > .claude/settings.json",
                    "Command contains brace expansion that could alter command parsing"
                ),
                other("echo $(id)", substitution),
                other("echo \"$(cat <<'EOF'\nx\nEOF\n)\" {a,b}", substitution),
                (
                    "echo \"$(cat <<'EOF'\nexport X=1\nEOF\n)\" > .claude/settings.json",
                    "safetyCheck".to_string()
                ),
                ("ls \\\n-la", "allow".to_string()),
                ("l\\\ns", "allow".to_string()),
                ("echo a\necho b", "allow".to_string()),
            ]
        );
    }

    /// CC passes `input.command` untrimmed into the permission check
    /// (`BashTool.tsx:755-756`) and into `checkReadOnlyConstraints`
    /// (`readOnlyValidation.ts:1880`), so a leading or trailing NBSP, U+3000,
    /// BOM or tab reaches the security validators. Expected behavior and text
    /// are CC 2.1.88's `bashToolHasPermission` and `checkReadOnlyConstraints`
    /// run under Bun with an empty permission context (`ls\u{85}` is not a
    /// read-only command there, so it is a plain prompt). The asks are the
    /// legacy gate's, with `other`. External build only: internal builds take
    /// the AST path first.
    #[test]
    fn untrimmed_input_reaches_security_checks_as_official() {
        let _audience = AudienceOverrideGuard::set(BuildAudience::External);
        let context = ToolPermissionContext::default();
        let cwd = crate::utils::cwd::get_cwd();
        let unicode = "Command contains Unicode whitespace characters that could cause parsing inconsistencies";
        let outcome = |command: &'static str| {
            let read_only =
                super::super::read_only_validation::check_read_only_constraints(command, &cwd);
            let input = serde_json::json!({ "command": command });
            let (behavior, message, reason) = match bash_tool_has_permission(&input, &context, &cwd)
            {
                PermissionResult::Ask {
                    message,
                    decision_reason: Some(PermissionDecisionReason::Other { reason }),
                    ..
                } => ("ask", message, reason),
                PermissionResult::Passthrough {
                    message,
                    decision_reason: Some(PermissionDecisionReason::Other { reason }),
                    ..
                } => ("passthrough", message, reason),
                PermissionResult::Allow { .. } => ("allow", String::new(), String::new()),
                other => ("other", format!("{other:?}"), String::new()),
            };
            (command, read_only, behavior, message, reason)
        };
        let ask = |command, message: &str| {
            (
                command,
                false,
                "ask",
                message.to_string(),
                message.to_string(),
            )
        };
        assert_eq!(
            [
                "ls\u{a0}",
                "\u{3000}ls",
                "\tls",
                "\u{feff}ls",
                "ls\u{85}",
                "  ls"
            ]
            .map(outcome),
            [
                ask("ls\u{a0}", unicode),
                ask("\u{3000}ls", unicode),
                ask(
                    "\tls",
                    "Command appears to be an incomplete fragment (starts with tab)"
                ),
                ask("\u{feff}ls", unicode),
                (
                    "ls\u{85}",
                    false,
                    "passthrough",
                    "This command requires approval".to_string(),
                    "This command requires approval".to_string()
                ),
                ("  ls", true, "allow", String::new(), String::new()),
            ]
        );
    }

    /// CC matches rules against `input.command.trim()` (`:787`, JS trim) and
    /// allows with `updatedInput: input` (`:1022-1030`): surrounding spaces and
    /// a trailing NBSP still match `Bash(npm test)` and the untouched input
    /// runs; a trailing NEL is not trimmed, so it is a plain prompt. Expected
    /// values are CC 2.1.88's `bashToolHasPermission` run under Bun (legacy
    /// path; internal builds take the AST path first).
    #[test]
    fn exact_allow_rule_matches_js_trimmed_input_as_official() {
        let _audience = AudienceOverrideGuard::set(BuildAudience::External);
        let mut context = ToolPermissionContext::default();
        context.always_allow_rules.insert(
            crate::types::permissions::PermissionRuleSource::Session,
            vec![crate::types::permissions::PermissionRuleValue::new(
                "Bash",
                Some("npm test".to_string()),
            )],
        );
        let cwd = crate::utils::cwd::get_cwd();
        let outcome = |command: &'static str| match bash_tool_has_permission(
            &serde_json::json!({ "command": command }),
            &context,
            &cwd,
        ) {
            PermissionResult::Allow {
                updated_input,
                decision_reason: Some(PermissionDecisionReason::Rule { .. }),
                ..
            } => (
                command,
                "allow",
                updated_input
                    .and_then(|input| input["command"].as_str().map(str::to_string))
                    .unwrap_or_default(),
            ),
            PermissionResult::Passthrough {
                decision_reason: Some(PermissionDecisionReason::Other { reason }),
                ..
            } => (command, "passthrough", reason),
            other => (command, "other", format!("{other:?}")),
        };
        assert_eq!(
            ["npm test", " npm test ", "npm test\u{a0}", "npm test\u{85}"].map(outcome),
            [
                ("npm test", "allow", "npm test".to_string()),
                (" npm test ", "allow", " npm test ".to_string()),
                ("npm test\u{a0}", "allow", "npm test\u{a0}".to_string()),
                (
                    "npm test\u{85}",
                    "passthrough",
                    "This command requires approval".to_string()
                ),
            ]
        );
    }

    /// CC `bashPermissions.ts:690-696` strips `nice -n N` only when N matches
    /// `/^-?\d+$/`: no `+`, ASCII digits only, any length, no trailing
    /// newline. Expected values are CC 2.1.88's `stripWrappersFromArgv` run
    /// under Bun.
    #[test]
    fn argv_nice_adjustment_matches_official_digit_pattern() {
        let cases: [(&[&str], &[&str]); 8] = [
            (&["nice", "-n", "+5", "cmd"], &["nice", "-n", "+5", "cmd"]),
            (&["nice", "-n", "-5", "cmd"], &["cmd"]),
            (&["nice", "-n", "5", "cmd"], &["cmd"]),
            (&["nice", "-n", "99999999999999999999", "cmd"], &["cmd"]),
            (&["nice", "-n", "-", "cmd"], &["nice", "-n", "-", "cmd"]),
            (
                &["nice", "-n", "\u{665}", "cmd"],
                &["nice", "-n", "\u{665}", "cmd"],
            ),
            (&["nice", "-n", "5", "--", "cmd"], &["cmd"]),
            (&["nice", "-n", "5\n", "cmd"], &["nice", "-n", "5\n", "cmd"]),
        ];
        let owned = |args: &[&str]| args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert_eq!(
            cases.map(|(argv, _)| strip_wrappers_from_argv(&owned(argv))),
            cases.map(|(_, stripped)| owned(stripped))
        );
    }

    /// CC's wrapper and env-var patterns (`bashPermissions.ts:93`, `:542`,
    /// `:554`, `:688`) use JS `\d` / `\w`, which are ASCII. An Arabic-Indic
    /// digit is no nice adjustment or timeout duration: `timeout ٥` stays,
    /// and `nice -n ٥` only loses the bare `nice ` the optional group allows.
    /// `Vé=1` is no env assignment, so it is the first word of the prefix.
    /// Expected values are CC 2.1.88 run under Bun.
    #[test]
    fn wrapper_and_env_patterns_use_ascii_classes_as_official() {
        let strip = [
            ("nice -n \u{665} git status", "-n \u{665} git status"),
            ("nice -\u{665} git status", "-\u{665} git status"),
            ("timeout \u{665} git status", "timeout \u{665} git status"),
            ("nice -n 5 git status", "git status"),
            ("timeout 5 git status", "git status"),
        ];
        assert_eq!(
            strip.map(|(command, _)| (command, strip_safe_wrappers(command))),
            strip.map(|(command, stripped)| (command, stripped.to_string()))
        );
        let owned = |args: &[&str]| args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert_eq!(
            strip_wrappers_from_argv(&owned(&["timeout", "\u{665}", "git", "status"])),
            owned(&["timeout", "\u{665}", "git", "status"])
        );
        let prefixes = [
            ("V\u{e9}=1 npm run build", Some("V\u{e9}=1 npm")),
            ("VAR=1 npm run build", None),
            ("NODE_ENV=prod npm run build", Some("npm run")),
        ];
        assert_eq!(
            prefixes.map(|(command, _)| (command, get_simple_command_prefix(command))),
            prefixes.map(|(command, prefix)| (command, prefix.map(str::to_string)))
        );
    }

    #[test]
    fn normalized_git_and_cd_detection_handles_wrappers_and_quotes() {
        assert!(is_normalized_git_command("'git' status"));
        assert!(is_normalized_git_command("NO_COLOR=1 xargs git status"));
        assert!(is_normalized_cd_command("FORCE_COLOR=1 cd sub"));
        assert!(is_normalized_cd_command("pushd /tmp"));
        assert!(command_has_any_cd(
            "echo hi && NO_COLOR=1 cd sub && git status"
        ));
        assert!(!is_normalized_git_command("gitlab status"));
    }

    #[test]
    fn shared_rule_helpers_are_reexported_with_bash_names() {
        assert_eq!(permission_rule_extract_prefix("npm:*"), Some("npm"));
        assert!(match_wildcard_pattern("git *", "git status"));
        assert!(matches!(
            bash_permission_rule("git:*"),
            ShellPermissionRule::Prefix { .. }
        ));
        assert_eq!(
            suggestion_for_prefix("npm run"),
            shared_suggestion_for_prefix("Bash", "npm run")
        );
    }

    #[test]
    fn bash_permission_rule_matching_honors_deny_env_stripping_and_allow_wrappers() {
        let mut context = ToolPermissionContext::default();
        context.always_deny_rules.insert(
            PermissionRuleSource::Session,
            vec![PermissionRuleValue::new("Bash", Some("rm:*".to_string()))],
        );
        context.always_allow_rules.insert(
            PermissionRuleSource::LocalSettings,
            vec![PermissionRuleValue::new(
                "Bash",
                Some("npm run:*".to_string()),
            )],
        );

        assert!(matches!(
            bash_tool_check_permission(
                &serde_json::json!({ "command": "FOO=a=b rm -rf target" }),
                &context,
                false,
                None,
                &crate::utils::cwd::get_cwd()
            ),
            PermissionResult::Deny { decision_reason: PermissionDecisionReason::Rule { ref rule }, .. }
                if rule.rule_behavior == PermissionBehavior::Deny
        ));
        assert!(matches!(
            bash_tool_check_permission(
                &serde_json::json!({ "command": "NODE_ENV=test timeout 10 npm run build" }),
                &context,
                false,
                None,
                &crate::utils::cwd::get_cwd()
            ),
            PermissionResult::Allow { decision_reason: Some(PermissionDecisionReason::Rule { ref rule }), .. }
                if rule.rule_behavior == PermissionBehavior::Allow
        ));
    }

    #[test]
    fn sandbox_auto_allow_cannot_bypass_rules_through_pipes_or_background_ops() {
        let mut context = ToolPermissionContext::default();
        context.always_deny_rules.insert(
            PermissionRuleSource::Session,
            vec![PermissionRuleValue::new(
                "Bash",
                Some("git push:*".to_string()),
            )],
        );
        context.always_ask_rules.insert(
            PermissionRuleSource::Session,
            vec![PermissionRuleValue::new("Bash", Some("rm:*".to_string()))],
        );
        assert!(matches!(
            check_sandbox_auto_allow(
                &serde_json::json!({ "command": "printf x | git push origin main" }),
                &context
            ),
            PermissionResult::Deny { .. }
        ));
        assert!(matches!(
            check_sandbox_auto_allow(
                &serde_json::json!({ "command": "printf x & rm -f file" }),
                &context
            ),
            PermissionResult::Ask { .. }
        ));
        assert_eq!(split_command_deprecated("printf 'x|y' && echo ok").len(), 2);
        assert!(has_obscured_command_names("g\"\"it push origin main"));
        assert!(has_obscured_command_names("echo $(git push origin main)"));

        let crate::utils::bash::ast::ParseForSecurityResult::Simple { commands } =
            crate::utils::bash::ast::parse_for_security("if true; then git push origin main; fi")
        else {
            panic!("control-flow sandbox fixture parses");
        };
        assert!(matches!(
            check_sandbox_auto_allow_from_ast(
                &serde_json::json!({ "command": "if true; then git push origin main; fi" }),
                &commands,
                &context,
            ),
            PermissionResult::Deny { .. }
        ));
    }

    #[test]
    fn permission_path_resolution_uses_tool_context_cwd() {
        let root = std::env::temp_dir().join(format!(
            "cometix-bash-permission-cwd-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let child = root.join("child");
        let allowed = root.join("allowed");
        let unrelated = std::env::temp_dir()
            .join(format!(
                "cometix-bash-unrelated-{}",
                uuid::Uuid::new_v4().simple()
            ))
            .join("deeper");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(&unrelated).unwrap();
        std::fs::write(allowed.join("file"), "ok").unwrap();
        let mut context = ToolPermissionContext::default();
        context.additional_working_directories.insert(
            root.display().to_string(),
            crate::types::permissions::AdditionalWorkingDirectory {
                path: root.display().to_string(),
                source: crate::types::permissions::PermissionRuleSource::Session,
            },
        );

        assert!(matches!(
            bash_tool_has_permission(
                &serde_json::json!({ "command": "cat ../allowed/file" }),
                &context,
                &child
            ),
            PermissionResult::Allow { .. }
        ));
        assert!(!matches!(
            bash_tool_has_permission(
                &serde_json::json!({ "command": "cat ../allowed/file" }),
                &context,
                &unrelated
            ),
            PermissionResult::Allow { .. }
        ));
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(unrelated.parent().unwrap());
    }

    #[test]
    fn bash_tool_check_permission_runs_path_sed_mode_and_read_only_layers() {
        // The path layer resolves against the project dir.
        let project = TempProjectDir::with_files(&[]);
        let default_context = ToolPermissionContext::default();
        assert!(matches!(
            bash_tool_check_permission(
                &serde_json::json!({ "command": "git status" }),
                &default_context,
                false,
                None,
                project.path()
            ),
            PermissionResult::Allow { decision_reason: Some(PermissionDecisionReason::Other { ref reason }), .. }
                if reason == "Read-only command is allowed"
        ));
        assert!(matches!(
            bash_tool_check_permission(
                &serde_json::json!({ "command": "sed 's/a/b/w /tmp/out'" }),
                &default_context,
                false,
                None,
                project.path()
            ),
            PermissionResult::Ask { ref message, .. }
                if message == "sed command requires approval (contains potentially dangerous operations)"
        ));
        let accept = ToolPermissionContext {
            mode: crate::types::permissions::PermissionMode::AcceptEdits,
            ..ToolPermissionContext::default()
        };
        assert!(matches!(
            bash_tool_check_permission(
                &serde_json::json!({ "command": "mkdir target" }),
                &accept,
                false,
                None,
                project.path()
            ),
            PermissionResult::Allow {
                decision_reason: Some(PermissionDecisionReason::Mode { .. }),
                ..
            }
        ));
    }

    #[tokio::test]
    async fn speculative_classifier_seams_are_safe_disabled_like_external_build() {
        clear_speculative_checks();
        let context = ToolPermissionContext::default();
        assert!(!start_speculative_classifier_check(
            "cargo test",
            &context,
            false
        ));
        assert!(peek_speculative_classifier_check("cargo test").is_none());
        assert!(consume_speculative_classifier_check("cargo test").is_none());

        let pending = crate::utils::permissions::permission_result::PendingClassifierCheck {
            command: "cargo test".to_string(),
            cwd: ".".to_string(),
            descriptions: vec!["run tests".to_string()],
        };
        assert!(
            await_classifier_auto_approval(pending.clone(), false)
                .await
                .is_none()
        );
        assert!(
            execute_async_classifier_check(pending, false)
                .await
                .is_none()
        );
    }

    /// The AST path checks each extracted command: CC 2.1.88 with
    /// `TREE_SITTER_BASH` under Bun allows `if true; then echo hi; fi`, asks
    /// for `cat "$P"` with the blocked path, and denies with `Bash(echo:*)`.
    /// Internal build only, where the AST parse runs.
    #[test]
    fn ast_permission_path_checks_extracted_control_flow_without_legacy_resplit() {
        let _audience = AudienceOverrideGuard::set(BuildAudience::AnthropicInternal);
        let context = ToolPermissionContext::default();
        let cwd = crate::utils::cwd::get_cwd();
        assert!(matches!(
            bash_tool_has_permission(
                &serde_json::json!({ "command": "if true; then echo hi; fi" }),
                &context,
                &cwd
            ),
            PermissionResult::Allow { .. }
        ));
        assert!(matches!(
            bash_tool_has_permission(
                &serde_json::json!({ "command": "P=/etc/passwd && cat \"$P\"" }),
                &context,
                &cwd
            ),
            PermissionResult::Ask {
                blocked_path: Some(_),
                ..
            }
        ));

        let mut denied = ToolPermissionContext::default();
        denied.always_deny_rules.insert(
            PermissionRuleSource::Session,
            vec![PermissionRuleValue::new("Bash", Some("echo:*".to_string()))],
        );
        assert!(matches!(
            bash_tool_has_permission(
                &serde_json::json!({ "command": "if true; then echo hi; fi" }),
                &denied,
                &cwd
            ),
            PermissionResult::Deny { .. }
        ));
    }

    /// After a successful AST parse CC skips the legacy regex re-check of a
    /// subcommand (`bashPermissions.ts:1217-1220`, `astParseSucceeded`), so
    /// the escaped `;` of `-exec` is no ask: CC 2.1.88 with
    /// `TREE_SITTER_BASH` under Bun gives the plain passthrough, where the
    /// legacy path asks about the backslash. Internal build only.
    #[test]
    fn ast_path_skips_the_legacy_security_recheck_as_official() {
        let _audience = AudienceOverrideGuard::set(BuildAudience::AnthropicInternal);
        let context = ToolPermissionContext::default();
        let cwd = crate::utils::cwd::get_cwd();
        assert!(matches!(
            bash_tool_has_permission(
                &serde_json::json!({ "command": "find . -name x -exec echo {} \\;" }),
                &context,
                &cwd
            ),
            PermissionResult::Passthrough {
                decision_reason: Some(PermissionDecisionReason::Other { ref reason }),
                ..
            } if reason == "This command requires approval"
        ));
    }

    /// CC `checkSandboxAutoAllow` matches rules against the trimmed command
    /// but allows with `updatedInput: input` (`bashPermissions.ts:1351-1358`).
    /// Expected values are CC 2.1.88's `bashToolHasPermission` run under Bun
    /// with sandbox auto-allow on.
    #[test]
    fn sandbox_auto_allow_keeps_untrimmed_input_as_official() {
        let context = ToolPermissionContext::default();
        let updated_command = |command: &'static str| match check_sandbox_auto_allow(
            &serde_json::json!({ "command": command }),
            &context,
        ) {
            PermissionResult::Allow {
                updated_input: Some(input),
                decision_reason: Some(PermissionDecisionReason::Other { reason }),
                ..
            } => (
                command,
                input["command"].as_str().map(str::to_string),
                reason,
            ),
            other => (command, None, format!("{other:?}")),
        };
        let reason = "Auto-allowed with sandbox (autoAllowBashIfSandboxed enabled)";
        assert_eq!(
            ["  echo hi  ", "echo hi\u{a0}", " rm -rf build "].map(updated_command),
            ["  echo hi  ", "echo hi\u{a0}", " rm -rf build "].map(|command| (
                command,
                Some(command.to_string()),
                reason.to_string()
            ))
        );
        // The whole input, not just its command.
        let input = serde_json::json!({ "command": "echo hi", "timeout": 60000 });
        assert!(matches!(
            check_sandbox_auto_allow(&input, &context),
            PermissionResult::Allow { updated_input: Some(ref updated), .. } if *updated == input
        ));
    }

    /// CC checks each pipe segment through the whole of `bashToolHasPermission`
    /// (`bashPermissions.ts:1976-1982`), so a segment's answer is that
    /// function's: `echo x` comes back allowed with its own
    /// `subcommandResults`. Expected values are CC 2.1.88's
    /// `bashToolHasPermission` run under Bun.
    #[test]
    fn pipe_segments_go_through_the_whole_check_as_official() {
        let context = ToolPermissionContext::default();
        let cwd = crate::utils::cwd::get_cwd();
        let reason_type = |reason: &Option<PermissionDecisionReason>| match reason {
            Some(PermissionDecisionReason::SubcommandResults { .. }) => "subcommandResults",
            Some(PermissionDecisionReason::Other { .. }) => "other",
            Some(PermissionDecisionReason::SafetyCheck { .. }) => "safetyCheck",
            Some(_) => "another",
            None => "none",
        };
        let shape = |result: &PermissionResult| {
            let reason = match result {
                PermissionResult::Allow {
                    decision_reason, ..
                }
                | PermissionResult::Ask {
                    decision_reason, ..
                }
                | PermissionResult::Passthrough {
                    decision_reason, ..
                } => decision_reason.clone(),
                PermissionResult::Deny {
                    decision_reason, ..
                } => Some(decision_reason.clone()),
            };
            format!("{}:{}", result.behavior(), reason_type(&reason))
        };
        let result = bash_tool_has_permission(
            &serde_json::json!({ "command": "echo x | tee .bashrc" }),
            &context,
            &cwd,
        );
        let PermissionResult::Ask {
            decision_reason: Some(PermissionDecisionReason::SubcommandResults { ref reasons }),
            ..
        } = result
        else {
            panic!("expected a subcommandResults ask, got {result:?}");
        };
        assert_eq!(
            reasons
                .iter()
                .map(|(segment, result)| (segment.as_str(), shape(result)))
                .collect::<Vec<_>>(),
            vec![
                ("echo x", "allow:subcommandResults".to_string()),
                ("tee .bashrc", "passthrough:other".to_string()),
            ]
        );
    }

    /// CC's checks for several subcommands (`bashPermissions.ts:2181-2225`)
    /// and its merge of their answers (`:2435-2556`): every subcommand's own
    /// rules are kept, an ask from an ask rule adds none, the rules become one
    /// `addRules` update capped at five, and the merge is an ask only when a
    /// subcommand asked. Expected values are CC 2.1.88's
    /// `bashToolHasPermission` run under Bun, the same on the legacy and the
    /// `TREE_SITTER_BASH` path.
    #[test]
    fn compound_checks_and_merge_match_official() {
        let cwd = crate::utils::cwd::get_cwd();
        let plain = ToolPermissionContext::default();
        let mut publish_asked = ToolPermissionContext::default();
        publish_asked.always_ask_rules.insert(
            PermissionRuleSource::Session,
            vec![PermissionRuleValue::new(
                "Bash",
                Some("npm publish:*".to_string()),
            )],
        );
        let outcome =
            |command: &str, context: &ToolPermissionContext| match bash_tool_has_permission(
                &serde_json::json!({ "command": command }),
                context,
                &cwd,
            ) {
                PermissionResult::Ask {
                    decision_reason,
                    suggestions,
                    ..
                } => ("ask", format!("{decision_reason:?}"), suggestions),
                PermissionResult::Passthrough {
                    decision_reason,
                    suggestions,
                    ..
                } => ("passthrough", format!("{decision_reason:?}"), suggestions),
                other => ("other", format!("{other:?}"), Vec::new()),
            };
        let reason_kind =
            |(behavior, reason, suggestions): (&'static str, String, Vec<PermissionUpdate>)| {
                let kind = if reason.starts_with("Some(SubcommandResults") {
                    "subcommandResults".to_string()
                } else {
                    reason
                };
                (behavior, kind, suggestions)
            };
        let add_rules = |rules: &[(&str, &str)]| {
            vec![PermissionUpdate::AddRules {
                destination: PermissionUpdateDestination::LocalSettings,
                behavior: PermissionBehavior::Allow,
                rules: rules
                    .iter()
                    .map(|(tool, content)| {
                        PermissionRuleValue::new(*tool, Some(content.to_string()))
                    })
                    .collect(),
            }]
        };
        let other = |reason: &str| {
            format!(
                "{:?}",
                Some(PermissionDecisionReason::Other {
                    reason: reason.to_string()
                })
            )
        };
        // CC's `Map` keeps the subcommands in order, and the prompt lists them
        // so (`types/permissions.ts:281-282`).
        assert!(matches!(
            bash_tool_has_permission(
                &serde_json::json!({ "command": "npm test && cargo test" }),
                &plain,
                &cwd
            ),
            PermissionResult::Passthrough { ref message, .. }
                if message == "This Bash command contains multiple operations. The following parts require approval: npm test, cargo test"
        ));
        let touches = "touch a1 && touch a2 && touch a3 && touch a4 && touch a5 && touch a6";
        assert_eq!(
            [
                ("cd /usr && git status", &plain),
                ("cd a && cd b", &plain),
                ("cat /usr/share/x && npm test", &plain),
                ("npm publish && cargo test", &publish_asked),
                ("echo hi && cargo test", &plain),
                (touches, &plain),
                ("cd /usr && npm test && cargo test", &plain),
            ]
            .map(|(command, context)| (command, reason_kind(outcome(command, context)))),
            [
                (
                    "cd /usr && git status",
                    (
                        "ask",
                        other(
                            "Compound commands with cd and git require approval to prevent bare repository attacks"
                        ),
                        Vec::new()
                    )
                ),
                (
                    "cd a && cd b",
                    (
                        "ask",
                        other(
                            "Multiple directory changes in one command require approval for clarity"
                        ),
                        Vec::new()
                    )
                ),
                (
                    "cat /usr/share/x && npm test",
                    (
                        "ask",
                        "subcommandResults".to_string(),
                        add_rules(&[("Read", "//usr/share/**"), ("Bash", "npm test:*")])
                    )
                ),
                // CC's reason is `subcommandResults`, which bypassPermissions
                // allows; the segment rules make it the ask rule
                // (`with_segment_rules`, DEVIATION(SECURITY)) and keep CC's
                // suggestions.
                (
                    "npm publish && cargo test",
                    (
                        "ask",
                        format!(
                            "{:?}",
                            Some(PermissionDecisionReason::Rule {
                                rule: crate::types::permissions::PermissionRule {
                                    source: PermissionRuleSource::Session,
                                    rule_behavior: PermissionBehavior::Ask,
                                    rule_value: PermissionRuleValue::new(
                                        "Bash",
                                        Some("npm publish:*".to_string())
                                    ),
                                }
                            })
                        ),
                        add_rules(&[("Bash", "cargo test:*")])
                    )
                ),
                (
                    "echo hi && cargo test",
                    (
                        "passthrough",
                        "subcommandResults".to_string(),
                        add_rules(&[("Bash", "cargo test:*")])
                    )
                ),
                (
                    touches,
                    (
                        "ask",
                        "subcommandResults".to_string(),
                        add_rules(&[
                            ("Bash", "touch a1:*"),
                            ("Bash", "touch a2:*"),
                            ("Bash", "touch a3:*"),
                            ("Bash", "touch a4:*"),
                            ("Bash", "touch a5:*"),
                        ])
                    )
                ),
                (
                    "cd /usr && npm test && cargo test",
                    (
                        "ask",
                        "subcommandResults".to_string(),
                        add_rules(&[
                            ("Read", "//usr/**"),
                            ("Bash", "npm test:*"),
                            ("Bash", "cargo test:*"),
                        ])
                    )
                ),
            ]
        );
    }

    /// A command that splits into no subcommands passes CC's `every` check
    /// (`bashPermissions.ts:2368-2385`) and is allowed with no subcommand
    /// results, as CC 2.1.88 under Node and Bun allows `""` and `"   "`. Such a
    /// command has no tree, so both builds take the legacy path.
    #[test]
    fn empty_command_is_allowed_as_official() {
        let context = ToolPermissionContext::default();
        let cwd = crate::utils::cwd::get_cwd();
        assert_eq!(
            ["", "   "].map(|command| (
                command,
                matches!(
                    bash_tool_has_permission(
                        &serde_json::json!({ "command": command }),
                        &context,
                        &cwd
                    ),
                    PermissionResult::Allow {
                        decision_reason: Some(PermissionDecisionReason::SubcommandResults { reasons }),
                        ..
                    } if reasons.is_empty()
                )
            )),
            [("", true), ("   ", true)]
        );
    }

    /// CC's legacy aggregation (`bashPermissions.ts:2406-2556`): with one
    /// subcommand allowed and one needing a prompt and no subcommand asking,
    /// the result is a `passthrough` carrying `subcommandResults`. Expected
    /// value is CC 2.1.88's `bashToolHasPermission` run under Bun (legacy
    /// path; internal builds take the AST path first).
    #[test]
    fn bash_tool_has_permission_shapes_compound_and_security_results() {
        let _audience = AudienceOverrideGuard::set(BuildAudience::External);
        let context = ToolPermissionContext::default();
        assert!(matches!(
            bash_tool_has_permission(
                &serde_json::json!({ "command": "echo hi && cargo test" }),
                &context,
                &crate::utils::cwd::get_cwd()
            ),
            PermissionResult::Passthrough {
                decision_reason: Some(PermissionDecisionReason::SubcommandResults { .. }),
                ..
            }
        ));
        assert!(matches!(
            bash_tool_has_permission(
                &serde_json::json!({ "command": "echo $(id)" }),
                &context,
                &crate::utils::cwd::get_cwd()
            ),
            PermissionResult::Ask { ref message, ref suggestions, .. }
                if message == "Command contains $() command substitution" && suggestions.is_empty()
        ));
    }

    /// CC hands the whole tool input back as `updatedInput` on its allows
    /// (`:1027`, `:1133`, `:1157`, `:1353`, `:2374`, `:2464`,
    /// `bashCommandHelpers.ts:125`; the single-subcommand result and
    /// `modeValidation.ts:44` carry only `command`), and tool execution runs
    /// the call with it: an allow that kept only `command` would run a
    /// `run_in_background` command in the foreground with the default
    /// timeout.
    #[test]
    fn an_allow_hands_back_the_whole_input() {
        let cwd = crate::utils::cwd::get_cwd();
        let input = |command: &str| {
            serde_json::json!({
                "command": command,
                "description": "probe",
                "timeout": 60000,
                "run_in_background": true
            })
        };
        let updated_input = |result: PermissionResult| match result {
            PermissionResult::Allow { updated_input, .. } => updated_input,
            other => panic!("expected allow, got {other:?}"),
        };
        let plain = ToolPermissionContext::default();
        // A read-only command, a compound one, and a pipeline.
        for command in ["ls", "ls; pwd", "ls | head -1"] {
            assert_eq!(
                updated_input(bash_tool_has_permission(&input(command), &plain, &cwd)),
                Some(input(command)),
                "{command}"
            );
        }
        // An exact allow rule.
        let mut allowed = ToolPermissionContext::default();
        allowed.always_allow_rules.insert(
            crate::types::permissions::PermissionRuleSource::Session,
            vec![crate::types::permissions::PermissionRuleValue::new(
                "Bash",
                Some("npm test".to_string()),
            )],
        );
        assert_eq!(
            updated_input(bash_tool_has_permission(&input("npm test"), &allowed, &cwd)),
            Some(input("npm test"))
        );
    }

    /// What [`with_segment_rules`] does to each kind of answer: a deny
    /// stands; a segment's deny rule denies over anything else; a segment's
    /// ask rule asks over an allow, a passthrough and an `other` ask, and
    /// leaves an ask for a rule or a safety check (which bypassPermissions
    /// also prompts for, and which auto mode may keep from the classifier).
    #[test]
    fn segment_rules_only_turn_answers_into_denies_and_asks() {
        use crate::types::permissions::PermissionMode;
        use crate::utils::bash::parser::ParseCommandRawResult;
        let rules = |pairs: &[(PermissionBehavior, &str)]| {
            let mut context = ToolPermissionContext {
                mode: PermissionMode::BypassPermissions,
                ..ToolPermissionContext::default()
            };
            for (behavior, content) in pairs {
                let rule = PermissionRuleValue::new("Bash", Some(content.to_string()));
                let target = match behavior {
                    PermissionBehavior::Allow => &mut context.always_allow_rules,
                    PermissionBehavior::Ask => &mut context.always_ask_rules,
                    PermissionBehavior::Deny => &mut context.always_deny_rules,
                };
                target
                    .entry(PermissionRuleSource::Session)
                    .or_default()
                    .push(rule);
            }
            context
        };
        let ask = |reason: PermissionDecisionReason| PermissionResult::Ask {
            message: String::new(),
            updated_input: None,
            decision_reason: Some(reason),
            suggestions: Vec::new(),
            blocked_path: None,
            metadata: None,
            is_bash_security_check_for_misparsing: false,
            pending_classifier_check: None,
            content_blocks: Vec::new(),
        };
        let safety = ask(PermissionDecisionReason::SafetyCheck {
            reason: "s".to_string(),
            classifier_approvable: false,
        });
        let other = ask(PermissionDecisionReason::Other {
            reason: "o".to_string(),
        });
        let allow = PermissionResult::Allow {
            updated_input: None,
            user_modified: None,
            decision_reason: None,
            tool_use_id: None,
            accept_feedback: None,
            content_blocks: Vec::new(),
        };
        let passthrough = PermissionResult::Passthrough {
            message: String::new(),
            decision_reason: None,
            suggestions: Vec::new(),
            blocked_path: None,
            pending_classifier_check: None,
        };
        let deny = PermissionResult::Deny {
            message: "d".to_string(),
            decision_reason: PermissionDecisionReason::Other {
                reason: "d".to_string(),
            },
            tool_use_id: None,
        };
        let shape = |result: &PermissionResult| match result {
            PermissionResult::Deny {
                decision_reason: PermissionDecisionReason::Rule { .. },
                ..
            } => "deny:rule",
            PermissionResult::Deny { .. } => "deny:kept",
            PermissionResult::Ask {
                decision_reason: Some(PermissionDecisionReason::Rule { .. }),
                ..
            } => "ask:rule",
            PermissionResult::Ask {
                decision_reason: Some(PermissionDecisionReason::SafetyCheck { .. }),
                ..
            } => "ask:safetyCheck",
            PermissionResult::Ask { .. } => "ask:other",
            PermissionResult::Allow { .. } => "allow",
            PermissionResult::Passthrough { .. } => "passthrough",
        };
        let command = "echo a && rm -rf x && git push origin";
        let check = |result: &PermissionResult, context: &ToolPermissionContext| {
            shape(&with_segment_rules(
                result.clone(),
                command,
                &ParseCommandRawResult::Unavailable,
                None,
                context,
            ))
        };
        let rm_denied = rules(&[(PermissionBehavior::Deny, "rm:*")]);
        let push_asked = rules(&[(PermissionBehavior::Ask, "git push:*")]);
        let unrelated = rules(&[(PermissionBehavior::Deny, "curl:*")]);
        let answers = [&deny, &safety, &other, &allow, &passthrough];
        assert_eq!(
            answers.map(|answer| check(answer, &rm_denied)),
            [
                "deny:kept",
                "deny:rule",
                "deny:rule",
                "deny:rule",
                "deny:rule"
            ]
        );
        assert_eq!(
            answers.map(|answer| check(answer, &push_asked)),
            [
                "deny:kept",
                "ask:safetyCheck",
                "ask:rule",
                "ask:rule",
                "ask:rule"
            ]
        );
        assert_eq!(
            answers.map(|answer| check(answer, &unrelated)),
            [
                "deny:kept",
                "ask:safetyCheck",
                "ask:other",
                "allow",
                "passthrough"
            ]
        );
    }

    /// The segments the per-segment deny and ask rules see
    /// ([`rule_segments`], DEVIATION(SECURITY)), one source at a time. Each
    /// row is a command whose last part bash runs (bash 5.3.20 and 3.2.57,
    /// `echo RAN` in place of the command: `echo a#b; echo RAN`,
    /// `[a]||echo RAN`, `echo ${x:-a b}; echo RAN` and `echo a##c; echo RAN`
    /// print `RAN`; `FOO=1|&sed $ a#b 0 2>"a b";\echo RAN $` prints `RAN $`
    /// under bash 5.3.20, which has `|&`), or does not (`echo a # x; echo
    /// RAN` prints only `a`).
    #[test]
    fn rule_segments_reach_what_bash_runs() {
        use crate::utils::bash::bash_parser::get_parser_module;
        let parse =
            |command: &'static str| (get_parser_module().unwrap().parse)(command, None).unwrap();
        let has =
            |command: &str, tree: Option<&crate::utils::bash::parser::Node<'_>>, segment: &str| {
                rule_segments(command, tree, None).contains(segment)
            };
        // 1. The legacy split, without the reserved words.
        assert!(has("[a]||rm -rf x", None, "rm -rf x"));
        assert!(has("if true; then rm -rf x; fi", None, "rm -rf x"));
        assert!(has("for f in a; do rm -rf x; done", None, "rm -rf x"));
        assert!(has("{ rm -rf x; }", None, "rm -rf x"));
        // 2. Tree commands, nested ones included, where shell-quote stops
        // at a mid-word `#` or cannot parse.
        let command = "FOO=1|&sed $ a#b 0 2>\"a b\";\\rm x $";
        assert!(!has(command, None, "\\rm x $"));
        assert!(has(command, Some(&parse(command)), "\\rm x $"));
        let command = "echo ${x:-a b}; rm -rf x";
        assert!(!has(command, None, "rm -rf x"));
        assert!(has(command, Some(&parse(command)), "rm -rf x"));
        let command = "echo \"$(rm -rf x)\"";
        assert!(has(command, Some(&parse(command)), "rm -rf x"));
        let command = "echo a && coproc rm -rf x";
        assert!(has(command, Some(&parse(command)), "rm -rf x"));
        // 3. The comment chain, without a tree: a mid-word `#`, two in a row,
        // a bash comment that ends at a newline, and one that does not.
        assert!(has("echo a#b; rm -rf x", None, "rm -rf x"));
        assert!(has("echo a##c; rm -rf x", None, "rm -rf x"));
        assert!(has("echo a # x\nrm -rf y", None, "rm -rf y"));
        assert!(!has("echo a # x; rm -rf y", None, "rm -rf y"));
        // 4. The AST path's commands.
        let ast = crate::utils::bash::ast::SimpleCommand {
            argv: vec!["rm".to_string()],
            env_vars: Vec::new(),
            redirects: Vec::new(),
            text: "rm -rf z".to_string(),
        };
        assert!(rule_segments("true", None, Some(std::slice::from_ref(&ast))).contains("rm -rf z"));
    }

    /// Where `heredoc.ts` reads a heredoc's bounds wrong and hides a command
    /// bash runs in a body, the second reading's segments
    /// ([`crate::utils::bash::commands::split_with_line_scan_heredocs`]) still
    /// hold it. Three of the 15 commands of T10b-1's 512,672-command run where
    /// only that reading reached the command (bash 5.3.20 runs `git push`,
    /// `rm -rf y` and `rm -rf x` in them): a quoted delimiter's body that
    /// CC's extraction runs past (`<<'\x_1'` on a line the `<<'SAFE'` body
    /// holds), a heredoc skipped for a continuation whose body holds a
    /// `<<EOF` that swallows the next lines, and three heredocs on one line
    /// with a quote in a body. CC (Node and Bun) only asks for each, through
    /// the legacy gate's safety check; each rule holds in the three modes.
    #[test]
    fn line_scan_heredoc_segments_hold_where_heredoc_ts_hides_a_command() {
        use crate::types::permissions::PermissionMode;
        let cases = [
            (
                "tee out <<\\EOF && echo done\nEOF&\nEOF&\n<<'SAFE'\n EOF\nEOF\necho hi <<'\\x_1'; git push\nSAFE\n\n# note\nEO",
                PermissionBehavior::Ask,
                "git push:*",
                "git push",
            ),
            (
                "tee out <<\"A\" \\\n\nEOF|\nSAFE\n<<EOF\nA\ngrep a <<-\tEOF `x` <<\t'x_1 X' | rm -rf y <<'\\x_1' #c\n# note\nEOFx\n`id`\nEOF\n\tx_1\nx << y\nbody\nx_1}",
                PermissionBehavior::Deny,
                "rm:*",
                "rm -rf y",
            ),
            (
                "cat <<\t\\EOF 2>&1 <<B <<<x << EOF `x`\n$(id)\nx << y\n EOF\nEOF\n<<EOF\nB\nEOF`\nEOF)\na'b\n$(id)\nEOF\nrm -rf x <<\\x_1 '\nEOF;\nEOF<\nx_1\nbash <<\"E1\" '\n ",
                PermissionBehavior::Deny,
                "rm:*",
                "rm -rf x",
            ),
        ];
        let cwd = crate::utils::cwd::get_cwd();
        for (command, behavior, rule, segment_start) in cases {
            assert!(
                crate::utils::bash::commands::split_with_line_scan_heredocs(command)
                    .iter()
                    .any(|part| part.starts_with(segment_start)),
                "{command:?}"
            );
            assert!(
                !split_command_deprecated(command)
                    .iter()
                    .any(|part| part.starts_with(segment_start)),
                "{command:?}"
            );
            for mode in [
                PermissionMode::BypassPermissions,
                PermissionMode::Default,
                PermissionMode::AcceptEdits,
            ] {
                let mut context = ToolPermissionContext {
                    mode,
                    ..ToolPermissionContext::default()
                };
                let target = match behavior {
                    PermissionBehavior::Ask => &mut context.always_ask_rules,
                    _ => &mut context.always_deny_rules,
                };
                target
                    .entry(PermissionRuleSource::Session)
                    .or_default()
                    .push(PermissionRuleValue::new("Bash", Some(rule.to_string())));
                let result = bash_tool_has_permission(
                    &serde_json::json!({ "command": command }),
                    &context,
                    &cwd,
                );
                // An ask rule leaves a safety-check ask as it is, which
                // bypassPermissions prompts for too.
                let held = match behavior {
                    PermissionBehavior::Ask => matches!(
                        result,
                        PermissionResult::Deny { .. }
                            | PermissionResult::Ask {
                                decision_reason: Some(
                                    PermissionDecisionReason::Rule { .. }
                                        | PermissionDecisionReason::SafetyCheck { .. }
                                ),
                                ..
                            }
                    ),
                    _ => matches!(result, PermissionResult::Deny { .. }),
                };
                assert!(held, "{command:?} {mode:?}: {result:?}");
            }
        }
    }

    /// What stands in for the `#…` parts the comment chain no longer takes,
    /// and the parts without the newline placeholder of
    /// `splitCommandWithOperators`, each without a tree. Bash 5.3.20 runs
    /// the `rm` of every command here but the two with `${` (in the first of
    /// those the `#${` line is a comment and the `rm -rf y` runs; the second
    /// fails on the unclosed `${`), and the `rm` and `git push` after each
    /// operator and newline (`x ||` where `x` fails). Over
    /// `MAX_COMMAND_LENGTH` each command's deny or ask rule holds in the
    /// three modes.
    #[test]
    fn segments_stand_in_for_the_comment_parts_and_the_newline_placeholder() {
        use crate::types::permissions::PermissionMode;
        let segments = |command: &str| {
            rule_segments(command, None, None)
                .into_iter()
                .collect::<Vec<_>>()
        };
        // A step's text that a newline starts is split without it.
        assert_eq!(segments("x#\nrm -rf y"), ["x", "#\nrm -rf y", "rm -rf y"]);
        // The line after a comment line, where the step's text does not parse.
        let after_comment = segments("echo $(x) #c\n#${\nrm -rf y");
        assert_eq!(
            after_comment[after_comment.len() - 3..],
            ["c", "${\nrm -rf y", "rm -rf y"]
        );
        // A line the matching strips away (`FOO=1 `) and the line after it.
        let stripped_away = segments("echo $(x) #c\nFOO=1 \nrm -rf y ${");
        assert_eq!(
            stripped_away[stripped_away.len() - 3..],
            ["c\nFOO=1 \nrm -rf y ${", "FOO=1 ", "rm -rf y ${"]
        );
        // A `#` on the last line taken for an earlier `#` (`<<E#${`, which
        // the matching keeps), and the line after it past a blank line.
        let after_last_taken = segments("#\n<<E#${\n\ngit push");
        assert_eq!(
            after_last_taken[after_last_taken.len() - 2..],
            ["<<E#${", "git push"]
        );
        // A line that is all output redirection, which the matching drops,
        // and the line after it as the matching rebuilds it (`rm -rf y`).
        let redirected = segments("echo $(x) #c\n> out\nrm -rf y > f");
        assert_eq!(
            ["> out", "rm -rf y > f"].map(|line| redirected.iter().any(|segment| segment == line)),
            [true, true]
        );
        // A part the newline placeholder starts, and the part without it.
        let placeholder_parts = |command: &str| {
            segments(command)
                .into_iter()
                .filter(|segment| segment.starts_with("__NEW_LINE_") || segment == "rm -rf x")
                .map(|segment| match segment.split_once("__ ") {
                    Some((placeholder, rest)) if placeholder.len() == 27 => format!("<NL> {rest}"),
                    _ => segment,
                })
                .collect::<Vec<_>>()
        };
        let operators = ["&&", "||", "|", ";", "&", "|&"];
        assert_eq!(
            operators.map(|operator| placeholder_parts(&format!("x {operator}\nrm -rf x"))),
            operators.map(|_| vec!["<NL> rm -rf x".to_string(), "rm -rf x".to_string()])
        );
        assert_eq!(
            placeholder_parts("\nrm -rf x"),
            ["<NL> rm -rf x", "rm -rf x"]
        );

        let padding = "echo a; ".repeat(1300);
        let mut denied = vec![
            format!("{padding}x#\nrm -rf y"),
            format!("{padding}echo $(x) #c\n#${{\nrm -rf y"),
            format!("\nrm -rf x; {padding}"),
        ];
        denied.extend(operators.map(|operator| format!("{padding}x {operator}\nrm -rf x")));
        let asked = operators.map(|operator| format!("{padding}x {operator}\ngit push origin"));
        let context = |mode, behavior: PermissionBehavior, content: &str| {
            let mut context = ToolPermissionContext {
                mode,
                ..ToolPermissionContext::default()
            };
            let target = match behavior {
                PermissionBehavior::Ask => &mut context.always_ask_rules,
                _ => &mut context.always_deny_rules,
            };
            target
                .entry(PermissionRuleSource::Session)
                .or_default()
                .push(PermissionRuleValue::new("Bash", Some(content.to_string())));
            context
        };
        let cwd = crate::utils::cwd::get_cwd();
        // A deny may come from the subcommand's own check (`x ||` splits), as
        // `subcommandResults` around the rule.
        let shape = |result: PermissionResult| match result {
            PermissionResult::Deny { .. } => "deny".to_string(),
            PermissionResult::Ask {
                decision_reason:
                    Some(
                        PermissionDecisionReason::Rule { .. }
                        | PermissionDecisionReason::SafetyCheck { .. },
                    ),
                ..
            } => "ask".to_string(),
            other => format!("{other:?}"),
        };
        for mode in [
            PermissionMode::BypassPermissions,
            PermissionMode::Default,
            PermissionMode::AcceptEdits,
        ] {
            let deny = context(mode, PermissionBehavior::Deny, "rm:*");
            let ask = context(mode, PermissionBehavior::Ask, "git push:*");
            assert!(denied.iter().chain(&asked).all(|command| {
                command.encode_utf16().count() > crate::utils::bash::parser::MAX_COMMAND_LENGTH
            }));
            assert_eq!(
                denied
                    .iter()
                    .map(|command| {
                        shape(bash_tool_has_permission(
                            &serde_json::json!({ "command": command }),
                            &deny,
                            &cwd,
                        ))
                    })
                    .chain(asked.iter().map(|command| {
                        shape(bash_tool_has_permission(
                            &serde_json::json!({ "command": command }),
                            &ask,
                            &cwd,
                        ))
                    }))
                    .collect::<Vec<_>>(),
                denied
                    .iter()
                    .map(|_| "deny".to_string())
                    .chain(asked.iter().map(|_| "ask".to_string()))
                    .collect::<Vec<_>>(),
                "{mode:?}"
            );
        }
    }

    /// The comment chain ([`rule_segments`] source 3) over 800 commands
    /// with a mid-word `#` (`echo x0#0; `, run by bash 5.3.20 with the
    /// argument `x0#0`), every tenth ending in a bash comment and a newline
    /// instead (`echo x9 # note 9`), then `rm -rf y`, which bash runs: over
    /// `MAX_COMMAND_LENGTH`, so there is no tree. Each step adds the parts of
    /// its text up to the next `#`, a step after a bash comment starts after
    /// its newline, and the last adds the whole rest; the only `#…` part is
    /// the legacy split's own. The deny rule of `rm -rf y` holds in the three
    /// modes. So does the ask rule of a `git push origin` after 800 lines
    /// that end in a bash comment, which only the chain reaches: the answer
    /// is the rule's ask, or the safety-check ask the newlines already get
    /// and an ask rule leaves as it is, which bypassPermissions also prompts
    /// for.
    #[test]
    fn comment_chain_splits_each_step_up_to_the_next_comment() {
        use crate::types::permissions::PermissionMode;
        const STEPS: usize = 800;
        let comment_line = |step: usize| step % 10 == 9;
        let body = (0..STEPS)
            .map(|step| {
                if comment_line(step) {
                    format!("echo x{step} # note {step}\n")
                } else {
                    format!("echo x{step}#{step}; ")
                }
            })
            .collect::<String>();
        let command = format!("{body}rm -rf y");
        assert!(command.encode_utf16().count() > crate::utils::bash::parser::MAX_COMMAND_LENGTH);
        let first_hash = command.find('#').unwrap();
        let mut expected = vec!["echo x0".to_string(), command[first_hash..].to_string()];
        for step in 1..=STEPS {
            if !comment_line(step - 1) {
                expected.push(format!("{}", step - 1));
            }
            if step < STEPS {
                expected.push(format!("echo x{step}"));
            }
        }
        expected.push("rm -rf y".to_string());
        // The lines after each comment's line, which the legacy split's `#…`
        // part of each step matched once its comment lines were dropped.
        expected.extend(
            command
                .lines()
                .skip(1)
                .filter(|line| *line != "rm -rf y")
                .map(str::to_string),
        );
        assert_eq!(
            rule_segments(&command, None, None)
                .into_iter()
                .collect::<Vec<_>>(),
            expected
        );

        let context = |mode, behavior, content: &str| {
            let mut context = ToolPermissionContext {
                mode,
                ..ToolPermissionContext::default()
            };
            let target = match behavior {
                PermissionBehavior::Ask => &mut context.always_ask_rules,
                _ => &mut context.always_deny_rules,
            };
            target
                .entry(PermissionRuleSource::Session)
                .or_default()
                .push(PermissionRuleValue::new("Bash", Some(content.to_string())));
            context
        };
        let pushed = (0..STEPS)
            .map(|step| format!("echo x{step} # note {step}\n"))
            .chain(["git push origin".to_string()])
            .collect::<String>();
        let cwd = crate::utils::cwd::get_cwd();
        let shape = |result: PermissionResult| match result {
            PermissionResult::Deny {
                decision_reason: PermissionDecisionReason::Rule { rule },
                ..
            } => format!("deny:{}", rule.rule_value.rule_content.unwrap_or_default()),
            PermissionResult::Ask {
                decision_reason:
                    Some(
                        PermissionDecisionReason::Rule { .. }
                        | PermissionDecisionReason::SafetyCheck { .. },
                    ),
                ..
            } => "ask".to_string(),
            other => format!("{other:?}"),
        };
        let modes = [
            PermissionMode::BypassPermissions,
            PermissionMode::Default,
            PermissionMode::AcceptEdits,
        ];
        assert_eq!(
            modes.map(|mode| {
                let asked = context(mode, PermissionBehavior::Ask, "git push:*");
                [
                    shape(bash_tool_has_permission(
                        &serde_json::json!({ "command": command }),
                        &context(mode, PermissionBehavior::Deny, "rm:*"),
                        &cwd,
                    )),
                    format!(
                        "{:?}",
                        segment_rules(
                            &pushed,
                            &crate::utils::bash::parser::ParseCommandRawResult::Unavailable,
                            None,
                            &asked
                        )
                        .map(|(behavior, rule)| (behavior, rule.rule_value.rule_content))
                    ),
                    shape(bash_tool_has_permission(
                        &serde_json::json!({ "command": pushed }),
                        &asked,
                        &cwd,
                    )),
                ]
            }),
            modes.map(|_| [
                "deny:rm:*".to_string(),
                format!("{:?}", Some((PermissionBehavior::Ask, Some("git push:*")))),
                "ask".to_string()
            ])
        );
    }
}
