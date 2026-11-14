//! Maps to: CC `tools/PowerShellTool/powershellPermissions.ts`.
//!
//! PowerShell-specific permission checking, adapted from `bashPermissions.ts`
//! for case-insensitive cmdlet matching. Ported as CC has it
//! (docs/POWERSHELL_PERMISSIONS_PS.md, PS-2): CC's comparisons are JS
//! `toLowerCase` (Rust `to_lowercase`), its trims are JS trims and its
//! `/\s+/` splits split on the JS whitespace set.

use std::collections::HashSet;
use std::sync::LazyLock;

use crate::tool::ToolPermissionContext;
use crate::types::permissions::{PermissionBehavior, PermissionRule, PermissionUpdate};
use crate::utils::permissions::permission_result::{PermissionDecisionReason, PermissionResult};
use crate::utils::permissions::permissions::{
    create_permission_request_message, get_rule_by_contents_for_tool_name,
};
use crate::utils::permissions::shell_rule_matching::{
    ShellPermissionRule, match_wildcard_pattern, parse_permission_rule,
};
use crate::utils::powershell::parser::{
    CommandNameType, PS_TOKENIZER_DASH_CHARS, ParsedCommandElement, ParsedPowerShellCommand,
    PipelineElementType, classify_command_name, derive_security_flags, get_all_command_names,
    get_file_redirections, parse_powershell_command, strip_module_prefix,
};
use crate::utils::shell::read_only_command_validation::contains_vulnerable_unc_path;
use crate::utils::string_utils::{JsTrim, is_js_whitespace};

use super::git_safety::{is_dot_git_path_ps, is_git_internal_path_ps};
use super::mode_validation::{check_permission_mode, is_symlink_creating_command};
use super::path_validation::{
    check_path_constraints, dangerous_removal_deny, is_dangerous_removal_raw_path,
};
use super::powershell_security::{PowerShellSecurityResult, powershell_command_is_safe};
use super::read_only_validation::{
    arg_leaks_value, is_allowlisted_command, is_cwd_changing_cmdlet, is_provably_safe_statement,
    is_read_only_command, is_safe_output_command, resolve_to_canonical,
};
use super::tool_name::POWERSHELL_TOOL_NAME;

/// Maps to: CC `powershellPermissions.ts:62#PS_ASSIGN_PREFIX_RE`.
///
/// Matches `$var = `, `$var += `, `$env:X = `, `$x ??= ` and the like; used
/// to strip nested assignment prefixes in the parse-failed fallback path.
static PS_ASSIGN_PREFIX_RE: LazyLock<regress::Regex> = LazyLock::new(|| {
    regress::Regex::new(r"^\$[\w:]+\s*(?:[+\-*/%]|\?\?)?\s*=\s*")
        .expect("valid powershellPermissions.ts regex")
});

/// Maps to: CC `powershellPermissions.ts:70-84#GIT_SAFETY_WRITE_CMDLETS`.
///
/// Cmdlets that can place a file at a caller-specified path. The
/// git-internal-paths guard checks whether any arg is a git-internal path.
/// Non-creating writers (remove-item, clear-content) are absent: they cannot
/// plant new hooks.
const GIT_SAFETY_WRITE_CMDLETS: [&str; 13] = [
    "new-item",
    "set-content",
    "add-content",
    "out-file",
    "copy-item",
    "move-item",
    "rename-item",
    "expand-archive",
    "invoke-webrequest",
    "invoke-restmethod",
    "tee-object",
    "export-csv",
    "export-clixml",
];

/// Maps to: CC `powershellPermissions.ts:96-112#GIT_SAFETY_ARCHIVE_EXTRACTORS`.
///
/// Archive extractors write archive-controlled paths into the cwd after the
/// bare-repo check ran, so any extraction in a compound with git asks.
/// Matched by name only (lowercase, with and without .exe).
const GIT_SAFETY_ARCHIVE_EXTRACTORS: [&str; 15] = [
    "tar",
    "tar.exe",
    "bsdtar",
    "bsdtar.exe",
    "unzip",
    "unzip.exe",
    "7z",
    "7z.exe",
    "7za",
    "7za.exe",
    "gzip",
    "gzip.exe",
    "gunzip",
    "gunzip.exe",
    "expand-archive",
];

/// JS `text.split(/\s+/)[0] ?? ''`.
fn first_word(text: &str) -> &str {
    text.split(is_js_whitespace).next().unwrap_or("")
}

/// JS `text.split(/\s+/)`: one piece per gap between whitespace runs, with an
/// empty piece for leading or trailing whitespace.
fn split_whitespace_runs(text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut in_run = false;
    for (index, ch) in text.char_indices() {
        if is_js_whitespace(ch) {
            if !in_run {
                pieces.push(&text[start..index]);
                in_run = true;
            }
        } else if in_run {
            start = index;
            in_run = false;
        }
    }
    pieces.push(if in_run { "" } else { &text[start..] });
    pieces
}

/// JS `text.replace(/^\s+/, ' ')`.
fn leading_whitespace_to_space(text: &str) -> String {
    let rest = text.js_trim_start();
    if rest.len() == text.len() {
        text.to_string()
    } else {
        format!(" {rest}")
    }
}

/// JS `text.replace(/^['"]|['"]$/g, '')`.
fn strip_edge_quotes(text: &str) -> &str {
    let text = text.strip_prefix(['\'', '"']).unwrap_or(text);
    text.strip_suffix(['\'', '"']).unwrap_or(text)
}

fn command_of(input: &serde_json::Value) -> &str {
    input
        .get("command")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
}

fn ask(
    message: String,
    decision_reason: Option<PermissionDecisionReason>,
    suggestions: Vec<PermissionUpdate>,
) -> PermissionResult {
    PermissionResult::Ask {
        message,
        updated_input: None,
        decision_reason,
        suggestions,
        blocked_path: None,
        metadata: None,
        is_bash_security_check_for_misparsing: false,
        pending_classifier_check: None,
        content_blocks: Vec::new(),
    }
}

fn allow(input: &serde_json::Value, decision_reason: PermissionDecisionReason) -> PermissionResult {
    PermissionResult::Allow {
        updated_input: Some(input.clone()),
        user_modified: None,
        decision_reason: Some(decision_reason),
        tool_use_id: None,
        accept_feedback: None,
        content_blocks: Vec::new(),
    }
}

fn denied_message(command: &str) -> String {
    format!("Permission to use {POWERSHELL_TOOL_NAME} with command {command} has been denied.")
}

fn deny_by_rule(command: &str, rule: PermissionRule) -> PermissionResult {
    PermissionResult::Deny {
        message: denied_message(command),
        decision_reason: PermissionDecisionReason::Rule { rule },
        tool_use_id: None,
    }
}

fn ask_by_rule(rule: PermissionRule) -> PermissionResult {
    ask(
        create_permission_request_message(POWERSHELL_TOOL_NAME, None),
        Some(PermissionDecisionReason::Rule { rule }),
        Vec::new(),
    )
}

/// Maps to: CC `powershellPermissions.ts:118-126#extractCommandName`.
///
/// The first command name of the parsed command, lowercased.
fn extract_command_name(command: &str) -> String {
    let trimmed = command.js_trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let parsed = parse_powershell_command(trimmed);
    get_all_command_names(&parsed)
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// Maps to: CC `powershellPermissions.ts:132-136#powershellPermissionRule`.
pub fn powershell_permission_rule(permission_rule: &str) -> ShellPermissionRule {
    parse_permission_rule(permission_rule)
}

/// Maps to: CC `powershellPermissions.ts:150-155#suggestionForExactCommand`.
///
/// No exact-command suggestion for a command that cannot round-trip: a
/// multi-line command (newlines do not survive normalization, the rule would
/// never match) or one with a literal `*` (stored verbatim it re-parses as a
/// wildcard rule).
fn suggestion_for_exact_command(command: &str) -> Vec<PermissionUpdate> {
    if command.contains('\n') || command.contains('*') {
        return Vec::new();
    }
    crate::utils::permissions::shell_rule_matching::suggestion_for_exact_command(
        POWERSHELL_TOOL_NAME,
        command,
    )
}

/// CC's `matchMode`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MatchMode {
    Exact,
    Prefix,
}

/// Maps to: CC `powershellPermissions.ts:170-333#filterRulesByContentsMatchingInput`.
///
/// Case-insensitive matching of the command, and of its canonical form (the
/// first word resolved through module prefix and aliases, whitespace after
/// it normalized to one space), against each rule; rule names resolve the
/// same way, except that allow rules keep their module prefix (an allow
/// must never over-match).
fn filter_rules_by_contents_matching_input(
    command: &str,
    rules: impl IntoIterator<Item = (String, PermissionRule)>,
    match_mode: MatchMode,
    behavior: PermissionBehavior,
) -> Vec<PermissionRule> {
    let command = command.js_trim();

    fn str_equals(a: &str, b: &str) -> bool {
        a.to_lowercase() == b.to_lowercase()
    }
    fn str_starts_with(text: &str, prefix: &str) -> bool {
        text.to_lowercase().starts_with(&prefix.to_lowercase())
    }
    let strip_module_prefix_for_rule = |name: &str| {
        if behavior == PermissionBehavior::Allow {
            name.to_string()
        } else {
            strip_module_prefix(name)
        }
    };

    let raw_cmd_name = first_word(command);
    let input_cmd_name = strip_module_prefix(raw_cmd_name);
    let input_canonical = resolve_to_canonical(&input_cmd_name);
    let rest = leading_whitespace_to_space(&command[raw_cmd_name.len()..]);
    let canonical_command = format!("{input_canonical}{rest}");

    rules
        .into_iter()
        .filter(|(rule_content, _)| {
            let rule = powershell_permission_rule(rule_content);
            let matches_command = |cmd: &str| match &rule {
                ShellPermissionRule::Exact { command } => str_equals(command, cmd),
                ShellPermissionRule::Prefix { prefix } => match match_mode {
                    MatchMode::Exact => str_equals(prefix, cmd),
                    MatchMode::Prefix => {
                        str_equals(cmd, prefix) || str_starts_with(cmd, &format!("{prefix} "))
                    }
                },
                ShellPermissionRule::Wildcard { pattern } => {
                    match_mode != MatchMode::Exact && match_wildcard_pattern(pattern, cmd, true)
                }
            };

            if matches_command(command) || matches_command(&canonical_command) {
                return true;
            }

            match &rule {
                ShellPermissionRule::Exact {
                    command: rule_command,
                } => {
                    let raw_rule_cmd_name = first_word(rule_command);
                    let rule_canonical =
                        resolve_to_canonical(&strip_module_prefix_for_rule(raw_rule_cmd_name));
                    if rule_canonical == input_canonical {
                        let rule_rest =
                            leading_whitespace_to_space(&rule_command[raw_rule_cmd_name.len()..]);
                        if str_equals(&rule_rest, &rest) {
                            return true;
                        }
                    }
                }
                ShellPermissionRule::Prefix { prefix } => {
                    let raw_rule_cmd_name = first_word(prefix);
                    let rule_canonical =
                        resolve_to_canonical(&strip_module_prefix_for_rule(raw_rule_cmd_name));
                    if rule_canonical == input_canonical {
                        let rule_rest =
                            leading_whitespace_to_space(&prefix[raw_rule_cmd_name.len()..]);
                        let canonical_prefix = format!("{input_canonical}{rule_rest}");
                        let matched = match match_mode {
                            MatchMode::Exact => str_equals(&canonical_prefix, &canonical_command),
                            MatchMode::Prefix => {
                                str_equals(&canonical_command, &canonical_prefix)
                                    || str_starts_with(
                                        &canonical_command,
                                        &format!("{canonical_prefix} "),
                                    )
                            }
                        };
                        if matched {
                            return true;
                        }
                    }
                }
                ShellPermissionRule::Wildcard { pattern } => {
                    let raw_rule_cmd_name = first_word(pattern);
                    let rule_canonical =
                        resolve_to_canonical(&strip_module_prefix_for_rule(raw_rule_cmd_name));
                    if rule_canonical == input_canonical && match_mode != MatchMode::Exact {
                        let rule_rest =
                            leading_whitespace_to_space(&pattern[raw_rule_cmd_name.len()..]);
                        let canonical_pattern = format!("{input_canonical}{rule_rest}");
                        if match_wildcard_pattern(&canonical_pattern, &canonical_command, true) {
                            return true;
                        }
                    }
                }
            }
            false
        })
        .map(|(_, rule)| rule)
        .collect()
}

struct MatchingRules {
    matching_deny_rules: Vec<PermissionRule>,
    matching_ask_rules: Vec<PermissionRule>,
    matching_allow_rules: Vec<PermissionRule>,
}

/// Maps to: CC `powershellPermissions.ts:338-380#matchingRulesForInput`.
fn matching_rules_for_input(
    command: &str,
    tool_permission_context: &ToolPermissionContext,
    match_mode: MatchMode,
) -> MatchingRules {
    let rules_for = |behavior| {
        filter_rules_by_contents_matching_input(
            command,
            get_rule_by_contents_for_tool_name(
                tool_permission_context,
                POWERSHELL_TOOL_NAME,
                behavior,
            ),
            match_mode,
            behavior,
        )
    };
    MatchingRules {
        matching_deny_rules: rules_for(PermissionBehavior::Deny),
        matching_ask_rules: rules_for(PermissionBehavior::Ask),
        matching_allow_rules: rules_for(PermissionBehavior::Allow),
    }
}

/// Maps to: CC `powershellPermissions.ts:385-430#powershellToolCheckExactMatchPermission`.
pub fn powershell_tool_check_exact_match_permission(
    input: &serde_json::Value,
    tool_permission_context: &ToolPermissionContext,
) -> PermissionResult {
    let trimmed_command = command_of(input).js_trim();
    let MatchingRules {
        matching_deny_rules,
        matching_ask_rules,
        matching_allow_rules,
    } = matching_rules_for_input(command_of(input), tool_permission_context, MatchMode::Exact);

    if let Some(rule) = matching_deny_rules.into_iter().next() {
        return deny_by_rule(trimmed_command, rule);
    }
    if let Some(rule) = matching_ask_rules.into_iter().next() {
        return ask_by_rule(rule);
    }
    if let Some(rule) = matching_allow_rules.into_iter().next() {
        return allow(input, PermissionDecisionReason::Rule { rule });
    }

    let decision_reason = PermissionDecisionReason::Other {
        reason: "This command requires approval".to_string(),
    };
    PermissionResult::Passthrough {
        message: create_permission_request_message(POWERSHELL_TOOL_NAME, Some(&decision_reason)),
        decision_reason: Some(decision_reason),
        suggestions: suggestion_for_exact_command(trimmed_command),
        blocked_path: None,
        pending_classifier_check: None,
    }
}

/// Maps to: CC `powershellPermissions.ts:435-514#powershellToolCheckPermission`.
///
/// Exact-match deny or ask first, then prefix deny, prefix ask, the exact
/// allow, a prefix allow, else passthrough.
pub fn powershell_tool_check_permission(
    input: &serde_json::Value,
    tool_permission_context: &ToolPermissionContext,
) -> PermissionResult {
    let command = command_of(input).js_trim();

    let exact_match_result =
        powershell_tool_check_exact_match_permission(input, tool_permission_context);
    if matches!(
        exact_match_result,
        PermissionResult::Deny { .. } | PermissionResult::Ask { .. }
    ) {
        return exact_match_result;
    }

    let MatchingRules {
        matching_deny_rules,
        matching_ask_rules,
        matching_allow_rules,
    } = matching_rules_for_input(
        command_of(input),
        tool_permission_context,
        MatchMode::Prefix,
    );

    if let Some(rule) = matching_deny_rules.into_iter().next() {
        return deny_by_rule(command, rule);
    }
    if let Some(rule) = matching_ask_rules.into_iter().next() {
        return ask_by_rule(rule);
    }
    if matches!(exact_match_result, PermissionResult::Allow { .. }) {
        return exact_match_result;
    }
    if let Some(rule) = matching_allow_rules.into_iter().next() {
        return allow(input, PermissionDecisionReason::Rule { rule });
    }

    let decision_reason = PermissionDecisionReason::Other {
        reason: "This command requires approval".to_string(),
    };
    PermissionResult::Passthrough {
        message: create_permission_request_message(POWERSHELL_TOOL_NAME, Some(&decision_reason)),
        decision_reason: Some(decision_reason),
        suggestions: suggestion_for_exact_command(command),
        blocked_path: None,
        pending_classifier_check: None,
    }
}

/// Maps to: CC `powershellPermissions.ts:519-524#SubCommandInfo`.
///
/// `statement` is the index of the parent statement in `parsed.statements`
/// (CC holds the statement object and compares by identity).
struct SubCommandInfo {
    text: String,
    element: ParsedCommandElement,
    statement: Option<usize>,
    is_safe_output: bool,
}

/// Maps to: CC `powershellPermissions.ts:539-624#getSubCommandsForPermissionCheck`.
///
/// One entry per CommandAst pipeline element and per nested command of each
/// statement; safe output cmdlets are flagged, not filtered (deny rules
/// still see them). With no parse or no sub-commands, one entry for the
/// whole command.
fn get_sub_commands_for_permission_check(
    parsed: &ParsedPowerShellCommand,
    original_command: &str,
) -> Vec<SubCommandInfo> {
    let fallback = || SubCommandInfo {
        text: original_command.to_string(),
        element: ParsedCommandElement {
            name: extract_command_name(original_command),
            name_type: Some(CommandNameType::Unknown),
            element_type: Some(PipelineElementType::CommandAst),
            args: Vec::new(),
            text: original_command.to_string(),
            element_types: None,
            children: None,
            redirections: None,
        },
        statement: None,
        is_safe_output: false,
    };
    if !parsed.valid {
        return vec![fallback()];
    }

    // SECURITY: an application name (scripts\Out-Null) is never safe output,
    // and only a zero-arg output cmdlet is (Out-Null -InputObject:(1 > x)
    // writes a file).
    let is_safe_output = |cmd: &ParsedCommandElement| {
        cmd.name_type != Some(CommandNameType::Application)
            && is_safe_output_command(&cmd.name)
            && cmd.args.is_empty()
    };
    let mut sub_commands = Vec::new();
    for (index, statement) in parsed.statements.iter().enumerate() {
        for cmd in &statement.commands {
            if cmd.element_type != Some(PipelineElementType::CommandAst) {
                continue;
            }
            sub_commands.push(SubCommandInfo {
                text: cmd.text.clone(),
                element: cmd.clone(),
                statement: Some(index),
                is_safe_output: is_safe_output(cmd),
            });
        }
        if let Some(nested) = statement.nested_commands.as_ref() {
            for cmd in nested {
                sub_commands.push(SubCommandInfo {
                    text: cmd.text.clone(),
                    element: cmd.clone(),
                    statement: Some(index),
                    is_safe_output: is_safe_output(cmd),
                });
            }
        }
    }

    if !sub_commands.is_empty() {
        return sub_commands;
    }
    vec![fallback()]
}

/// Maps to: CC `powershellPermissions.ts:983-984#NON_FS_PROVIDER_PATTERN`.
///
/// The short form (`env:`, `HKLM:`) and the fully qualified one
/// (`Microsoft.PowerShell.Core\Registry::HKLM\...`).
static NON_FS_PROVIDER_PATTERN: LazyLock<regress::Regex> = LazyLock::new(|| {
    regress::Regex::with_flags(
        r"^(?:[\w.]+\\)?(env|hklm|hkcu|function|alias|variable|cert|wsman|registry)::?",
        "i",
    )
    .expect("valid powershellPermissions.ts regex")
});

/// Maps to: CC `powershellPermissions.ts:985-1002#extractProviderPathFromArg`.
///
/// `-Path:env:HOME` (any tokenizer dash) yields `env:HOME`; backticks go.
fn extract_provider_path_from_arg(arg: &str) -> String {
    let mut s = arg;
    if let Some(first) = s.chars().next()
        && PS_TOKENIZER_DASH_CHARS.contains(&first)
        && let Some(colon) = s[first.len_utf8()..].find(':')
    {
        s = &s[first.len_utf8() + colon + 1..];
    }
    s.replace('`', "")
}

/// Maps to: CC `powershellPermissions.ts:1003-1018#providerOrUncDecisionForArg`.
fn provider_or_unc_decision_for_arg(arg: &str) -> Option<PermissionResult> {
    let value = extract_provider_path_from_arg(arg);
    if NON_FS_PROVIDER_PATTERN.find(&value).is_some() {
        return Some(ask(
            format!(
                "Command argument '{arg}' uses a non-filesystem provider path and requires approval"
            ),
            None,
            Vec::new(),
        ));
    }
    if contains_vulnerable_unc_path(&value) {
        return Some(ask(
            format!(
                "Command argument '{arg}' contains a UNC path that could trigger network requests"
            ),
            None,
            Vec::new(),
        ));
    }
    None
}

/// Maps to: CC `powershellPermissions.ts:639-1648#powershellToolHasPermission`.
///
/// Rule checks on the raw command first (deny returns; a prefix ask and a
/// raw UNC ask are deferred); with no parse, a fallback fragment deny scan,
/// then the deferred ask or a "malformed syntax" ask with no suggestion.
/// Otherwise every post-parse check pushes into one list reduced
/// deny > ask > allow, first of each winning; with nothing decided, each
/// sub-command is checked on its own and the ones needing approval become
/// the suggestions.
pub fn powershell_tool_has_permission(
    input: &serde_json::Value,
    tool_permission_context: &ToolPermissionContext,
) -> PermissionResult {
    let command = command_of(input).js_trim();

    if command.is_empty() {
        return allow(
            input,
            PermissionDecisionReason::Other {
                reason: "Empty command is safe".to_string(),
            },
        );
    }

    let parsed = parse_powershell_command(command);

    // SECURITY: deny and ask rules run before the parse-validity check: they
    // read the raw command, so they still block when parsing fails.
    let exact_match_result =
        powershell_tool_check_exact_match_permission(input, tool_permission_context);
    if matches!(exact_match_result, PermissionResult::Deny { .. }) {
        return exact_match_result;
    }

    let MatchingRules {
        matching_deny_rules,
        matching_ask_rules,
        ..
    } = matching_rules_for_input(
        command_of(input),
        tool_permission_context,
        MatchMode::Prefix,
    );

    if let Some(rule) = matching_deny_rules.into_iter().next() {
        return deny_by_rule(command, rule);
    }

    // The prefix ask is deferred into the decisions so a later sub-command
    // deny still beats it; so is the raw-string UNC ask.
    let mut pre_parse_ask_decision = matching_ask_rules.into_iter().next().map(ask_by_rule);
    if pre_parse_ask_decision.is_none() && contains_vulnerable_unc_path(command) {
        pre_parse_ask_decision = Some(ask(
            "Command contains a UNC path that could trigger network requests".to_string(),
            None,
            Vec::new(),
        ));
    }

    // An exact allow short-circuits only when parsing failed, no pre-parse
    // ask is pending and the first word is not an application: input-side
    // `strip_module_prefix` turns `scripts\build.exe --flag` into a name an
    // exact allow could match while PowerShell runs the local script.
    if matches!(exact_match_result, PermissionResult::Allow { .. })
        && !parsed.valid
        && pre_parse_ask_decision.is_none()
        && classify_command_name(first_word(command)) != CommandNameType::Application
    {
        return exact_match_result;
    }

    if !parsed.valid {
        // SECURITY: without the AST, a fallback sub-command deny scan over the
        // command split on separators and grouping. A backtick is an escape,
        // not a separator: line continuations join and other backticks go.
        static LINE_CONTINUATION: LazyLock<regress::Regex> = LazyLock::new(|| {
            regress::Regex::new(r"`[\r\n]+\s*").expect("valid powershellPermissions.ts regex")
        });
        let mut backtick_stripped = String::with_capacity(command.len());
        let mut last = 0;
        for found in LINE_CONTINUATION.find_iter(command) {
            backtick_stripped.push_str(&command[last..found.start()]);
            last = found.end();
        }
        backtick_stripped.push_str(&command[last..]);
        let backtick_stripped = backtick_stripped.replace('`', "");

        for fragment in backtick_stripped.split([';', '|', '\n', '\r', '{', '}', '(', ')', '&']) {
            let trimmed_frag = fragment.js_trim();
            if trimmed_frag.is_empty() {
                continue;
            }
            // The whole command was checked above, unless normalization
            // changes it (assignment prefix, invocation operator).
            let mut chars = trimmed_frag.chars();
            let starts_with_variable = chars.next() == Some('$')
                && chars
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':');
            let mut chars = trimmed_frag.chars();
            let starts_with_operator = matches!(chars.next(), Some('&' | '.'))
                && chars.next().is_some_and(is_js_whitespace);
            if trimmed_frag == command && !starts_with_variable && !starts_with_operator {
                continue;
            }
            // Strip nested assignment prefixes ($x = $y = iex -> iex), then an
            // invocation operator (& cmd, . cmd), then quotes on the name.
            let mut normalized = trimmed_frag;
            while let Some(found) = PS_ASSIGN_PREFIX_RE.find(normalized) {
                normalized = &normalized[found.end()..];
            }
            let mut chars = normalized.char_indices();
            if let Some((_, '&' | '.')) = chars.next() {
                let ws_end = chars
                    .take_while(|(_, c)| is_js_whitespace(*c))
                    .last()
                    .map(|(index, c)| index + c.len_utf8());
                if let Some(end) = ws_end {
                    normalized = &normalized[end..];
                }
            }
            let raw_first = first_word(normalized);
            let first_tok = strip_edge_quotes(raw_first);
            let normalized_frag = format!("{first_tok}{}", &normalized[raw_first.len()..]);
            // SECURITY: parse-independent dangerous-removal hard deny on the
            // positional args.
            if resolve_to_canonical(first_tok) == "remove-item" {
                for arg in split_whitespace_runs(normalized).into_iter().skip(1) {
                    if arg
                        .chars()
                        .next()
                        .is_some_and(|c| PS_TOKENIZER_DASH_CHARS.contains(&c))
                    {
                        continue;
                    }
                    if is_dangerous_removal_raw_path(arg) {
                        return dangerous_removal_deny(arg);
                    }
                }
            }
            let MatchingRules {
                matching_deny_rules: frag_deny_rules,
                ..
            } = matching_rules_for_input(
                &normalized_frag,
                tool_permission_context,
                MatchMode::Prefix,
            );
            if let Some(rule) = frag_deny_rules.into_iter().next() {
                return deny_by_rule(command, rule);
            }
        }
        if let Some(decision) = pre_parse_ask_decision {
            return decision;
        }
        let decision_reason = PermissionDecisionReason::Other {
            reason: format!(
                "Command contains malformed syntax that cannot be parsed: {}",
                parsed
                    .errors
                    .first()
                    .map_or("unknown error", |error| error.message.as_str())
            ),
        };
        return ask(
            create_permission_request_message(POWERSHELL_TOOL_NAME, Some(&decision_reason)),
            Some(decision_reason),
            Vec::new(),
        );
    }

    // COLLECT-THEN-REDUCE: deny > ask > allow, first of each behavior
    // winning, so an earlier ask cannot mask a later deny.
    let all_sub_commands = get_sub_commands_for_permission_check(&parsed, command);
    let mut decisions: Vec<PermissionResult> = Vec::new();

    if let Some(decision) = pre_parse_ask_decision {
        decisions.push(decision);
    }

    // Security check.
    if let PowerShellSecurityResult::Ask { message } = powershell_command_is_safe(command, &parsed)
    {
        let decision_reason = PermissionDecisionReason::Other { reason: message };
        decisions.push(ask(
            create_permission_request_message(POWERSHELL_TOOL_NAME, Some(&decision_reason)),
            Some(decision_reason),
            suggestion_for_exact_command(command),
        ));
    }

    // `using` statements and `#Requires` load code but are siblings of the
    // named blocks, invisible to every command walker.
    if parsed.has_using_statements {
        let decision_reason = PermissionDecisionReason::Other {
            reason: "Command contains a `using` statement that may load external code (module or assembly)".to_string(),
        };
        decisions.push(ask(
            create_permission_request_message(POWERSHELL_TOOL_NAME, Some(&decision_reason)),
            Some(decision_reason),
            suggestion_for_exact_command(command),
        ));
    }
    if parsed.has_script_requirements {
        let decision_reason = PermissionDecisionReason::Other {
            reason: "Command contains a `#Requires` directive that may trigger module loading"
                .to_string(),
        };
        decisions.push(ask(
            create_permission_request_message(POWERSHELL_TOOL_NAME, Some(&decision_reason)),
            Some(decision_reason),
            suggestion_for_exact_command(command),
        ));
    }

    // Provider and UNC paths in the resolved args (backtick escapes already
    // resolved by the parser); the first match decides.
    'provider_scan: for statement in &parsed.statements {
        for cmd in &statement.commands {
            if cmd.element_type != Some(PipelineElementType::CommandAst) {
                continue;
            }
            for arg in &cmd.args {
                if let Some(decision) = provider_or_unc_decision_for_arg(arg) {
                    decisions.push(decision);
                    break 'provider_scan;
                }
            }
        }
        if let Some(nested) = statement.nested_commands.as_ref() {
            for cmd in nested {
                for arg in &cmd.args {
                    if let Some(decision) = provider_or_unc_decision_for_arg(arg) {
                        decisions.push(decision);
                        break 'provider_scan;
                    }
                }
            }
        }
    }

    // Per-sub-command deny and ask rules, against the sub-command text and
    // against its canonical form built from the AST (name + args).
    for SubCommandInfo { text, element, .. } in &all_sub_commands {
        let canonical_sub_cmd = (!element.name.is_empty()).then(|| {
            std::iter::once(element.name.as_str())
                .chain(element.args.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" ")
        });
        let MatchingRules {
            matching_deny_rules: sub_deny_rules,
            matching_ask_rules: sub_ask_rules,
            ..
        } = matching_rules_for_input(text, tool_permission_context, MatchMode::Prefix);
        let mut matched_deny_rule = sub_deny_rules.into_iter().next();
        let mut matched_ask_rule = sub_ask_rules.into_iter().next();
        if matched_deny_rule.is_none()
            && let Some(canonical_sub_cmd) = canonical_sub_cmd
        {
            let MatchingRules {
                matching_deny_rules: canonical_deny_rules,
                matching_ask_rules: canonical_ask_rules,
                ..
            } = matching_rules_for_input(
                &canonical_sub_cmd,
                tool_permission_context,
                MatchMode::Prefix,
            );
            matched_deny_rule = canonical_deny_rules.into_iter().next();
            if matched_ask_rule.is_none() {
                matched_ask_rule = canonical_ask_rules.into_iter().next();
            }
        }
        if let Some(rule) = matched_deny_rule {
            decisions.push(deny_by_rule(command, rule));
        } else if let Some(rule) = matched_ask_rule {
            decisions.push(ask_by_rule(rule));
        }
    }

    // cd+git compound guard. Any cd-family cmdlet counts (no cd-to-cwd
    // exclusion), but only with more than one sub-command (a standalone cd is
    // not a TOCTOU risk).
    let has_cd_sub_command = all_sub_commands.len() > 1
        && all_sub_commands
            .iter()
            .any(|sub| is_cwd_changing_cmdlet(&sub.element.name));
    // Symlink-create compound guard: later writes through the link land
    // outside the validator's view.
    let has_symlink_create = all_sub_commands.len() > 1
        && all_sub_commands
            .iter()
            .any(|sub| is_symlink_creating_command(&sub.element));
    let has_git_sub_command = all_sub_commands
        .iter()
        .any(|sub| resolve_to_canonical(&sub.element.name) == "git");
    if has_cd_sub_command && has_git_sub_command {
        decisions.push(ask(
            "Compound commands with cd/Set-Location and git require approval to prevent bare repository attacks".to_string(),
            None,
            Vec::new(),
        ));
    }

    // Bare-git-repo guard (bash parity).
    if has_git_sub_command && crate::utils::git::is_current_directory_bare_git_repo() {
        decisions.push(ask(
            "Git command in a directory with bare-repository indicators (HEAD, objects/, refs/ in cwd without .git/HEAD). Git may execute hooks from cwd.".to_string(),
            None,
            Vec::new(),
        ));
    }

    // Git-internal-paths write guard: a compound that creates HEAD, objects/,
    // refs/ or hooks/ and runs git.
    if has_git_sub_command {
        let writes_to_git_internal = all_sub_commands.iter().any(|sub| {
            if sub
                .element
                .redirections
                .iter()
                .flatten()
                .any(|r| is_git_internal_path_ps(&r.target))
            {
                return true;
            }
            let canonical = resolve_to_canonical(&sub.element.name);
            if !GIT_SAFETY_WRITE_CMDLETS.contains(&canonical.as_str()) {
                return false;
            }
            // An ArrayLiteralAst (`New-Item a,hooks/pre-commit`) is one
            // comma-joined arg.
            if sub
                .element
                .args
                .iter()
                .flat_map(|a| a.split(','))
                .any(is_git_internal_path_ps)
            {
                return true;
            }
            // Pipeline input (`"hooks/pre-commit" | New-Item`) binds a
            // non-CommandAst element to -Path.
            if let Some(index) = sub.statement {
                for c in &parsed.statements[index].commands {
                    if c.element_type == Some(PipelineElementType::CommandAst) {
                        continue;
                    }
                    if is_git_internal_path_ps(&c.text) {
                        return true;
                    }
                }
            }
            false
        });
        let redir_writes_to_git_internal = get_file_redirections(&parsed)
            .into_iter()
            .any(|r| is_git_internal_path_ps(&r.target));
        if writes_to_git_internal || redir_writes_to_git_internal {
            decisions.push(ask(
                "Command writes to a git-internal path (HEAD, objects/, refs/, hooks/, .git/) and runs git. This could plant a malicious hook that git then executes.".to_string(),
                None,
                Vec::new(),
            ));
        }
        // SECURITY: archive contents are opaque, so any extraction in a
        // compound with git asks.
        let has_archive_extractor = all_sub_commands.iter().any(|sub| {
            GIT_SAFETY_ARCHIVE_EXTRACTORS.contains(&sub.element.name.to_lowercase().as_str())
        });
        if has_archive_extractor {
            decisions.push(ask(
                "Compound command extracts an archive and runs git. Archive contents may plant bare-repository indicators (HEAD, hooks/, refs/) that git then treats as the repository root.".to_string(),
                None,
                Vec::new(),
            ));
        }
    }

    // `.git/` writes are dangerous even without a git sub-command.
    {
        let found = all_sub_commands.iter().any(|sub| {
            if sub
                .element
                .redirections
                .iter()
                .flatten()
                .any(|r| is_dot_git_path_ps(&r.target))
            {
                return true;
            }
            let canonical = resolve_to_canonical(&sub.element.name);
            if !GIT_SAFETY_WRITE_CMDLETS.contains(&canonical.as_str()) {
                return false;
            }
            sub.element
                .args
                .iter()
                .flat_map(|a| a.split(','))
                .any(is_dot_git_path_ps)
        }) || get_file_redirections(&parsed)
            .into_iter()
            .any(|r| is_dot_git_path_ps(&r.target));
        if found {
            decisions.push(ask(
                "Command writes to .git/ — hooks or config planted there execute on the next git operation.".to_string(),
                None,
                Vec::new(),
            ));
        }
    }

    // Path constraints: the deny-capable check. With a cd in the compound it
    // asks for any statement with path operations.
    let path_result = check_path_constraints(&parsed, tool_permission_context, has_cd_sub_command);
    if !matches!(path_result, PermissionResult::Passthrough { .. }) {
        decisions.push(path_result);
    }

    // Exact allow (parse succeeded), only when no sub-command is an
    // application and none leaks a value.
    if matches!(exact_match_result, PermissionResult::Allow { .. })
        && !all_sub_commands.is_empty()
        && all_sub_commands.iter().all(|sub| {
            sub.element.name_type != Some(CommandNameType::Application)
                && !arg_leaks_value(Some(&sub.element))
        })
    {
        decisions.push(exact_match_result);
    }

    // Read-only allowlist.
    if is_read_only_command(command, Some(&parsed)) {
        decisions.push(allow(
            input,
            PermissionDecisionReason::Other {
                reason: "Command is read-only and safe to execute".to_string(),
            },
        ));
    }

    // File redirections write to arbitrary paths.
    if !get_file_redirections(&parsed).is_empty() {
        decisions.push(ask(
            "Command contains file redirections that could write to arbitrary paths".to_string(),
            None,
            suggestion_for_exact_command(command),
        ));
    }

    // Mode-specific handling (acceptEdits); only allow or passthrough. CC
    // `:1349` passes the whole input, which the allow hands back.
    let mode_result = check_permission_mode(input, &parsed, tool_permission_context);
    if !matches!(mode_result, PermissionResult::Passthrough { .. }) {
        decisions.push(mode_result);
    }

    for behavior in ["deny", "ask", "allow"] {
        if let Some(index) = decisions
            .iter()
            .position(|decision| decision.behavior() == behavior)
        {
            return decisions.swap_remove(index);
        }
    }

    // 5. Each sub-command on its own. Safe output cmdlets inherit the
    // permission of the preceding command, and a Set-Location to the cwd is
    // dropped; an application name stays (filtering it out would auto-allow).
    let cwd = crate::utils::cwd::get_cwd();
    let sub_commands: Vec<&SubCommandInfo> = all_sub_commands
        .iter()
        .filter(|sub| {
            if sub.is_safe_output {
                return false;
            }
            if sub.element.name_type == Some(CommandNameType::Application) {
                return true;
            }
            let canonical = resolve_to_canonical(&sub.element.name);
            if canonical == "set-location" && !sub.element.args.is_empty() {
                let target = sub.element.args.iter().find(|a| {
                    a.chars()
                        .next()
                        .is_none_or(|first| !PS_TOKENIZER_DASH_CHARS.contains(&first))
                });
                if let Some(target) = target
                    && !target.is_empty()
                    && crate::utils::fs_operations::native::resolve_path(
                        &cwd,
                        std::path::Path::new(target),
                    )
                    .is_ok_and(|resolved| resolved == cwd)
                {
                    return false;
                }
            }
            true
        })
        .collect();

    let mut sub_commands_needing_approval: Vec<String> = Vec::new();
    // Statements whose sub-commands were pushed for approval; tracked on push
    // only, so a statement whose sub-commands were all allowed is still
    // re-checked by the fail-closed gate below.
    let mut statements_seen_in_loop: HashSet<usize> = HashSet::new();

    for SubCommandInfo {
        text: sub_cmd,
        element,
        statement,
        ..
    } in sub_commands
    {
        let sub_input = serde_json::json!({ "command": sub_cmd });
        let sub_result = powershell_tool_check_permission(&sub_input, tool_permission_context);

        if let PermissionResult::Deny {
            decision_reason, ..
        } = sub_result
        {
            return PermissionResult::Deny {
                message: denied_message(command),
                decision_reason,
                tool_use_id: None,
            };
        }

        if matches!(sub_result, PermissionResult::Ask { .. }) {
            if let Some(statement) = statement {
                statements_seen_in_loop.insert(*statement);
            }
            sub_commands_needing_approval.push(sub_cmd.clone());
            continue;
        }

        // An allow rule asserts the cmdlet is safe, not an application by the
        // same stripped name, and not arbitrary value expansion through it.
        let sub_allowed = matches!(sub_result, PermissionResult::Allow { .. });
        if sub_allowed
            && element.name_type != Some(CommandNameType::Application)
            && !has_symlink_create
        {
            if arg_leaks_value(Some(element)) {
                if let Some(statement) = statement {
                    statements_seen_in_loop.insert(*statement);
                }
                sub_commands_needing_approval.push(sub_cmd.clone());
            }
            continue;
        }
        if sub_allowed {
            if let Some(statement) = statement {
                statements_seen_in_loop.insert(*statement);
            }
            sub_commands_needing_approval.push(sub_cmd.clone());
            continue;
        }

        // Fail-closed: the allowlist shortcut only for a statement that is a
        // pipeline of CommandAsts, and not when the compound changes cwd or
        // creates a symlink.
        if let Some(index) = statement
            && !has_cd_sub_command
            && !has_symlink_create
            && is_provably_safe_statement(&parsed.statements[*index])
            && is_allowlisted_command(element, sub_cmd)
        {
            continue;
        }

        // Per-sub-command acceptEdits on a single-statement AST, so every guard
        // of check_permission_mode applies.
        if let Some(index) = statement
            && !has_cd_sub_command
            && !has_symlink_create
        {
            let single = ParsedPowerShellCommand {
                valid: true,
                errors: Vec::new(),
                statements: vec![parsed.statements[*index].clone()],
                variables: parsed.variables.clone(),
                has_stop_parsing: parsed.has_stop_parsing,
                original_command: sub_cmd.clone(),
                type_literals: Vec::new(),
                has_using_statements: false,
                has_script_requirements: false,
            };
            // CC `:1555-1556`: `{ command: subCmd }`.
            if matches!(
                check_permission_mode(
                    &serde_json::json!({ "command": sub_cmd }),
                    &single,
                    tool_permission_context
                ),
                PermissionResult::Allow { .. }
            ) {
                continue;
            }
        }

        if let Some(statement) = statement {
            statements_seen_in_loop.insert(*statement);
        }
        sub_commands_needing_approval.push(sub_cmd.clone());
    }

    // Fail-closed gate, second half: statements that produced no sub-command
    // (bare `$env:SECRET`) or only filtered ones never entered the loop.
    for (index, stmt) in parsed.statements.iter().enumerate() {
        if !is_provably_safe_statement(stmt) && !statements_seen_in_loop.contains(&index) {
            sub_commands_needing_approval.push(stmt.text.clone());
        }
    }

    if sub_commands_needing_approval.is_empty() {
        // Script blocks in a pipeline of output cmdlets were never verified.
        if derive_security_flags(&parsed).has_script_blocks {
            return ask(
                create_permission_request_message(POWERSHELL_TOOL_NAME, None),
                Some(PermissionDecisionReason::Other {
                    reason: "Pipeline consists of output-formatting cmdlets with script blocks — block content cannot be verified".to_string(),
                }),
                Vec::new(),
            );
        }
        return allow(
            input,
            PermissionDecisionReason::Other {
                reason: "All pipeline commands are individually allowed".to_string(),
            },
        );
    }

    // 6. Some sub-commands need approval; build the suggestions.
    let decision_reason = PermissionDecisionReason::Other {
        reason: "This command requires approval".to_string(),
    };
    let suggestions = sub_commands_needing_approval
        .iter()
        .flat_map(|sub_cmd| suggestion_for_exact_command(sub_cmd))
        .collect();
    PermissionResult::Passthrough {
        message: create_permission_request_message(POWERSHELL_TOOL_NAME, Some(&decision_reason)),
        decision_reason: Some(decision_reason),
        suggestions,
        blocked_path: None,
        pending_classifier_check: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::permissions::{PermissionMode, PermissionRuleSource, PermissionRuleValue};
    use crate::utils::powershell::parser::pwsh_replay;
    use serde_json::{Value, json};

    /// The result as `ps_cases_driver.mjs` summarizes CC's: [behavior,
    /// reason, message, suggestions, blockedPath, updatedInput], with the cwd
    /// written `<cwd>`.
    fn summary(result: &PermissionResult, cwd: &str) -> Value {
        let norm = |text: &str| text.replace(cwd, "<cwd>");
        let reason = |reason: Option<&PermissionDecisionReason>| match reason {
            None => Value::Null,
            Some(PermissionDecisionReason::Rule { rule }) => json!([
                "rule",
                rule.rule_behavior,
                rule.rule_value.rule_content,
                rule.source
            ]),
            Some(PermissionDecisionReason::Other { reason }) => json!(["other", norm(reason)]),
            Some(PermissionDecisionReason::SafetyCheck {
                reason,
                classifier_approvable,
            }) => json!(["safetyCheck", norm(reason), classifier_approvable]),
            Some(other) => json!([serde_json::to_value(other).unwrap()["type"]]),
        };
        let suggestions = |updates: &[PermissionUpdate]| {
            Value::Array(
                updates
                    .iter()
                    .map(|update| match update {
                        PermissionUpdate::AddRules {
                            destination,
                            behavior,
                            rules,
                        } => json!([
                            "addRules",
                            behavior,
                            destination,
                            rules
                                .iter()
                                .map(|r| r.rule_content.clone())
                                .collect::<Vec<_>>()
                        ]),
                        // CC's `type`: the variant name in camelCase.
                        other => {
                            let debug = format!("{other:?}");
                            let name: String = debug
                                .chars()
                                .take_while(|c| c.is_ascii_alphanumeric())
                                .collect();
                            let mut chars = name.chars();
                            let first = chars.next().map(|c| c.to_ascii_lowercase());
                            json!([first.into_iter().chain(chars).collect::<String>()])
                        }
                    })
                    .collect(),
            )
        };
        match result {
            PermissionResult::Allow {
                updated_input,
                decision_reason,
                ..
            } => json!([
                "allow",
                reason(decision_reason.as_ref()),
                null,
                [],
                null,
                updated_input
            ]),
            PermissionResult::Ask {
                message,
                decision_reason,
                suggestions: updates,
                blocked_path,
                ..
            } => json!([
                "ask",
                reason(decision_reason.as_ref()),
                norm(message),
                suggestions(updates),
                blocked_path.as_deref().map(norm),
                null
            ]),
            PermissionResult::Deny {
                message,
                decision_reason,
                ..
            } => json!([
                "deny",
                reason(Some(decision_reason)),
                norm(message),
                [],
                null,
                null
            ]),
            PermissionResult::Passthrough {
                message,
                decision_reason,
                suggestions: updates,
                blocked_path,
                ..
            } => json!([
                "passthrough",
                reason(decision_reason.as_ref()),
                norm(message),
                suggestions(updates),
                blocked_path.as_deref().map(norm),
                null
            ]),
        }
    }

    /// Cases of `tests/fixtures/oracles/powershell-permissions-2.1.88`
    /// (`ps2_permission_cases.py`): CC's `powershellToolHasPermission` under
    /// Node and Bun (identical) over recorded pwsh output, with session rules
    /// and a mode per case. The recordings stand in for the spawn, so the
    /// test needs no pwsh on the machine.
    #[test]
    fn powershell_permissions_match_cc_2_1_88_oracle_cases() {
        let corpus = include_str!(
            "../../../tests/fixtures/oracles/powershell-permissions-2.1.88/cases.jsonl"
        );
        let rows: Vec<Value> = corpus
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let records: Vec<Value> = rows
            .iter()
            .filter(|row| !row["pwsh"].is_null())
            .map(|row| row["pwsh"].clone())
            .collect();
        let cwd = crate::utils::cwd::get_cwd().to_string_lossy().into_owned();
        let mismatches = pwsh_replay::with_recordings(pwsh_replay::recordings(&records), || {
            rows.iter()
                .filter_map(|row| {
                    let command = row["c"].as_str().unwrap();
                    let mut context = ToolPermissionContext {
                        mode: serde_json::from_value::<PermissionMode>(row["m"].clone()).unwrap(),
                        ..ToolPermissionContext::default()
                    };
                    for rule in row["r"].as_array().unwrap() {
                        let content = rule[1].as_str().unwrap().to_string();
                        let rules = match rule[0].as_str().unwrap() {
                            "allow" => &mut context.always_allow_rules,
                            "deny" => &mut context.always_deny_rules,
                            _ => &mut context.always_ask_rules,
                        };
                        rules
                            .entry(PermissionRuleSource::Session)
                            .or_default()
                            .push(PermissionRuleValue::new(
                                POWERSHELL_TOOL_NAME,
                                Some(content),
                            ));
                    }
                    let actual = summary(
                        &powershell_tool_has_permission(&json!({ "command": command }), &context),
                        &cwd,
                    );
                    (actual != row["result"]).then(|| {
                        (
                            command.to_string(),
                            row["r"].clone(),
                            row["result"].clone(),
                            actual,
                        )
                    })
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(mismatches, Vec::new());
        assert_eq!(rows.len(), 78);
    }
}
