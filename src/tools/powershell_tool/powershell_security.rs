//! Maps to: CC `tools/PowerShellTool/powershellSecurity.ts`.
//!
//! PowerShell-specific security analysis for command validation: code
//! injection, download cradles, privilege escalation, dynamic command names,
//! COM objects, and so on. Every check reads the AST from
//! `utils/powershell/parser.rs`; when parsing failed (`valid == false`)
//! [`powershell_command_is_safe`] asks without running them.
//!
//! Names are compared with JS `toLowerCase` (Rust `to_lowercase`, the same
//! Unicode default case mapping); CC's regexes are compiled with JS semantics.

use std::sync::LazyLock;

use crate::utils::powershell::dangerous_cmdlets::{
    DANGEROUS_SCRIPT_BLOCK_CMDLETS, FILEPATH_EXECUTION_CMDLETS, MODULE_LOADING_CMDLETS,
};
use crate::utils::powershell::parser::{
    COMMON_ALIASES, CommandElementType, ParsedCommandElement, ParsedPowerShellCommand,
    PipelineElementType, command_has_arg_abbreviation, derive_security_flags, get_all_commands,
    get_variables_by_scope, has_command_named,
};
use crate::utils::string_utils::is_js_whitespace;

use super::clm_types::is_clm_allowed_type;

/// Maps to: CC `powershellSecurity.ts:30-33#PowerShellSecurityResult`.
///
/// CC's type also admits `'allow'` and an absent message; no check in this
/// file produces either.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PowerShellSecurityResult {
    Passthrough,
    Ask { message: String },
}

fn ask(message: impl Into<String>) -> PowerShellSecurityResult {
    PowerShellSecurityResult::Ask {
        message: message.into(),
    }
}

/// Maps to: CC `powershellSecurity.ts:35-40#POWERSHELL_EXECUTABLES`.
const POWERSHELL_EXECUTABLES: [&str; 4] = ["pwsh", "pwsh.exe", "powershell", "powershell.exe"];

/// Maps to: CC `powershellSecurity.ts:46-57#isPowerShellExecutable`.
///
/// Extracts the base executable name from a command, handling full paths like
/// /usr/bin/pwsh, C:\Windows\...\powershell.exe, or .\pwsh.
fn is_power_shell_executable(name: &str) -> bool {
    let lower = name.to_lowercase();
    if POWERSHELL_EXECUTABLES.contains(&lower.as_str()) {
        return true;
    }
    match lower.rfind(['/', '\\']) {
        Some(last_sep) => POWERSHELL_EXECUTABLES.contains(&&lower[last_sep + 1..]),
        None => false,
    }
}

/// Maps to: CC `powershellSecurity.ts:67-72#PS_ALT_PARAM_PREFIXES`.
///
/// Parameter-prefix characters PowerShell accepts as equivalent to ASCII
/// hyphen-minus: Windows PowerShell 5.1's `/`, en-dash, em-dash, horizontal
/// bar. Extent.Text preserves the raw character, so these reach the args
/// unchanged.
const PS_ALT_PARAM_PREFIXES: [char; 4] = ['/', '\u{2013}', '\u{2014}', '\u{2015}'];

/// Maps to: CC `powershellSecurity.ts:83-100#psExeHasParamAbbreviation`.
///
/// `command_has_arg_abbreviation`, and again with every alternative prefix
/// normalized to `-`. Used for every PowerShell parameter check, not only
/// pwsh.exe invocations.
fn ps_exe_has_param_abbreviation(
    cmd: &ParsedCommandElement,
    full_param: &str,
    min_prefix: &str,
) -> bool {
    if command_has_arg_abbreviation(cmd, full_param, min_prefix) {
        return true;
    }
    let normalized = ParsedCommandElement {
        args: cmd
            .args
            .iter()
            .map(|arg| match arg.chars().next() {
                Some(first) if PS_ALT_PARAM_PREFIXES.contains(&first) => {
                    format!("-{}", &arg[first.len_utf8()..])
                }
                _ => arg.clone(),
            })
            .collect(),
        ..cmd.clone()
    };
    command_has_arg_abbreviation(&normalized, full_param, min_prefix)
}

/// `COMMON_ALIASES[lower]?.toLowerCase() ?? lower`.
fn resolve_alias(lower: String) -> String {
    match COMMON_ALIASES.get(lower.as_str()) {
        Some(canonical) => canonical.to_lowercase(),
        None => lower,
    }
}

/// Maps to: CC `powershellSecurity.ts:106-117#checkInvokeExpression`.
///
/// Invoke-Expression or its alias `iex`: equivalent to eval.
fn check_invoke_expression(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    if has_command_named(parsed, "Invoke-Expression") {
        return ask("Command uses Invoke-Expression which can execute arbitrary code");
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:143-160#checkDynamicCommandName`.
///
/// A command name that is an expression (`& ${function:iex}`, `& ('i'+'ex')`,
/// `& ('iex','x')[0]`) cannot be statically resolved. Legitimate names are
/// always StringConstant, so anything else in name position asks; an absent
/// `element_types` stays fail-open as in CC.
fn check_dynamic_command_name(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    for cmd in get_all_commands(parsed) {
        if cmd.element_type != Some(PipelineElementType::CommandAst) {
            continue;
        }
        let name_element_type = cmd
            .element_types
            .as_ref()
            .and_then(|types| types.first().copied());
        if name_element_type.is_some_and(|t| t != CommandElementType::StringConstant) {
            return ask(
                "Command name is a dynamic expression which cannot be statically validated",
            );
        }
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:166-180#checkEncodedCommand`.
fn check_encoded_command(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    for cmd in get_all_commands(parsed) {
        if is_power_shell_executable(&cmd.name)
            && ps_exe_has_param_abbreviation(cmd, "-encodedcommand", "-e")
        {
            return ask("Command uses encoded parameters which obscure intent");
        }
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:192-205#checkPwshCommandOrFile`.
///
/// Any PowerShell executable in command position: bare `pwsh` reading stdin
/// or a positional script runs code with none of the explicit flags present.
fn check_pwsh_command_or_file(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    for cmd in get_all_commands(parsed) {
        if is_power_shell_executable(&cmd.name) {
            return ask("Command spawns a nested PowerShell process which cannot be validated");
        }
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:216-223#DOWNLOADER_NAMES`.
const DOWNLOADER_NAMES: [&str; 6] = [
    "invoke-webrequest",
    "iwr",
    "invoke-restmethod",
    "irm",
    "new-object",
    "start-bitstransfer",
];

/// Maps to: CC `powershellSecurity.ts:225-227#isDownloader`.
fn is_downloader(name: &str) -> bool {
    DOWNLOADER_NAMES.contains(&name.to_lowercase().as_str())
}

/// Maps to: CC `powershellSecurity.ts:229-232#isIex`.
fn is_iex(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower == "invoke-expression" || lower == "iex"
}

/// Maps to: CC `powershellSecurity.ts:234-264#checkDownloadCradles`.
///
/// Per statement, a piped cradle (`IWR ... | IEX`); across statements, a split
/// one (`$r = IWR ...; IEX $r.Content`), which checkInvokeExpression already
/// asks for but with a less specific message.
fn check_download_cradles(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    for statement in &parsed.statements {
        let cmds = &statement.commands;
        if cmds.len() < 2 {
            continue;
        }
        if cmds.iter().any(|cmd| is_downloader(&cmd.name))
            && cmds.iter().any(|cmd| is_iex(&cmd.name))
        {
            return ask("Command downloads and executes remote code");
        }
    }

    let all = get_all_commands(parsed);
    if all.iter().any(|c| is_downloader(&c.name)) && all.iter().any(|c| is_iex(&c.name)) {
        return ask("Command downloads and executes remote code");
    }

    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:276-315#checkDownloadUtilities`.
///
/// Standalone LOLBAS download utilities: Start-BitsTransfer always,
/// certutil only with `-urlcache`/`/urlcache`, bitsadmin with `/transfer`.
fn check_download_utilities(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    for cmd in get_all_commands(parsed) {
        let lower = cmd.name.to_lowercase();
        if lower == "start-bitstransfer" {
            return ask("Command downloads files via BITS transfer");
        }
        if lower == "certutil" || lower == "certutil.exe" {
            let has_urlcache = cmd.args.iter().any(|a| {
                let la = a.to_lowercase();
                la == "-urlcache" || la == "/urlcache"
            });
            if has_urlcache {
                return ask("Command uses certutil to download from a URL");
            }
        }
        if (lower == "bitsadmin" || lower == "bitsadmin.exe")
            && cmd.args.iter().any(|a| a.to_lowercase() == "/transfer")
        {
            return ask("Command downloads files via BITS transfer");
        }
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:321-331#checkAddType`.
fn check_add_type(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    if has_command_named(parsed, "Add-Type") {
        return ask("Command compiles and loads .NET code");
    }
    PowerShellSecurityResult::Passthrough
}

/// JS `text.indexOf(ch)` and `lower.slice(0, thatIndex)`: CC measures the
/// index on `a` and slices `a.toLowerCase()` with it, both in UTF-16 code
/// units. `None` when the cut would fall inside a character of `lower`
/// (JS would keep a lone surrogate, which no ASCII parameter name starts
/// with).
fn lower_prefix_at_colon_of<'a>(a: &str, lower: &'a str) -> Option<(usize, &'a str)> {
    let colon_byte = a.find(':')?;
    let units = a[..colon_byte].encode_utf16().count();
    let mut seen = 0;
    for (byte, ch) in lower.char_indices() {
        if seen == units {
            return Some((colon_byte, &lower[..byte]));
        }
        seen += ch.len_utf16();
        if seen > units {
            return None;
        }
    }
    (seen == units).then_some((colon_byte, lower))
}

/// Maps to: CC `powershellSecurity.ts:343-429#checkComObject`.
///
/// `New-Object -ComObject` (COM objects have their own execution and download
/// capabilities), and `New-Object <type>` where the type, a string argument
/// that checkTypeLiterals never sees, is outside the CLM allowlist.
fn check_com_object(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    for cmd in get_all_commands(parsed) {
        if cmd.name.to_lowercase() != "new-object" {
            continue;
        }
        // -com, not -co: -co is ambiguous with -Confirm in PS 5.1.
        if ps_exe_has_param_abbreviation(cmd, "-comobject", "-com") {
            return ask("Command instantiates a COM object which may have execution capabilities");
        }
        // -TypeName: named, colon-bound, or positional-0.
        let mut type_name: Option<&str> = None;
        for (i, a) in cmd.args.iter().enumerate() {
            let lower = a.to_lowercase();
            if lower.starts_with("-t") && lower.contains(':') {
                if let Some((colon_byte, param_part)) = lower_prefix_at_colon_of(a, &lower)
                    && "-typename".starts_with(param_part)
                {
                    type_name = Some(&a[colon_byte + 1..]);
                    break;
                }
            }
            if lower.starts_with("-t")
                && "-typename".starts_with(lower.as_str())
                && let Some(next) = cmd.args.get(i + 1)
            {
                type_name = Some(next);
                break;
            }
        }
        if type_name.is_none() {
            // Named params that consume a following value, and switches.
            const VALUE_PARAMS: [&str; 3] = ["-argumentlist", "-comobject", "-property"];
            const SWITCH_PARAMS: [&str; 1] = ["-strict"];
            let mut i = 0;
            while i < cmd.args.len() {
                let a = &cmd.args[i];
                if a.starts_with('-') {
                    let lower = a.to_lowercase();
                    if lower.starts_with("-t") && "-typename".starts_with(lower.as_str()) {
                        i += 2;
                        continue;
                    }
                    if lower.contains(':') || SWITCH_PARAMS.contains(&lower.as_str()) {
                        i += 1;
                        continue;
                    }
                    if VALUE_PARAMS.contains(&lower.as_str()) {
                        i += 2;
                        continue;
                    }
                    // Unknown parameter: skipped conservatively.
                    i += 1;
                    continue;
                }
                type_name = Some(a);
                break;
            }
        }
        if let Some(type_name) = type_name
            && !is_clm_allowed_type(type_name)
        {
            return ask(format!(
                "New-Object instantiates .NET type '{type_name}' outside the ConstrainedLanguage allowlist"
            ));
        }
    }
    PowerShellSecurityResult::Passthrough
}

/// A non-dash StringConstant argument: the positional bindings of
/// checkDangerousFilePathExecution and checkForEachMemberName
/// (`argType === 'StringConstant' && arg && !arg.startsWith('-')`).
fn has_positional_string_arg(cmd: &ParsedCommandElement) -> bool {
    cmd.args.iter().enumerate().any(|(i, arg)| {
        let arg_type = cmd
            .element_types
            .as_ref()
            .and_then(|types| types.get(i + 1).copied());
        arg_type == Some(CommandElementType::StringConstant)
            && !arg.is_empty()
            && !arg.starts_with('-')
    })
}

/// Maps to: CC `powershellSecurity.ts:452-487#checkDangerousFilePathExecution`.
///
/// DANGEROUS_SCRIPT_BLOCK_CMDLETS that run a script file through -FilePath or
/// -LiteralPath (no ScriptBlockAst, so checkScriptBlockInjection never fires),
/// or through a positional string that binds to -FilePath.
fn check_dangerous_file_path_execution(
    parsed: &ParsedPowerShellCommand,
) -> PowerShellSecurityResult {
    for cmd in get_all_commands(parsed) {
        let resolved = resolve_alias(cmd.name.to_lowercase());
        if !FILEPATH_EXECUTION_CMDLETS.contains(&resolved.as_str()) {
            continue;
        }
        if ps_exe_has_param_abbreviation(cmd, "-filepath", "-f")
            || ps_exe_has_param_abbreviation(cmd, "-literalpath", "-l")
        {
            return ask(format!(
                "{} -FilePath executes an arbitrary script file",
                cmd.name
            ));
        }
        if has_positional_string_arg(cmd) {
            return ask(format!(
                "{} with positional string argument binds to -FilePath and executes a script file",
                cmd.name
            ));
        }
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:499-534#checkForEachMemberName`.
///
/// `ForEach-Object -MemberName Kill` (or positional `% Kill`) invokes a method
/// by name on every piped object with no ScriptBlockAst or member invocation
/// in the tree.
fn check_for_each_member_name(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    for cmd in get_all_commands(parsed) {
        if resolve_alias(cmd.name.to_lowercase()) != "foreach-object" {
            continue;
        }
        if ps_exe_has_param_abbreviation(cmd, "-membername", "-m") {
            return ask(
                "ForEach-Object -MemberName invokes methods by string name which cannot be validated",
            );
        }
        if has_positional_string_arg(cmd) {
            return ask(
                "ForEach-Object with positional string argument binds to -MemberName and invokes methods by name",
            );
        }
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:550-633#checkStartProcess`.
///
/// Two vectors: `-Verb RunAs` (space, colon-bound child, or quoted colon
/// syntax) elevates; a PowerShell executable as the target is a nested,
/// unvalidatable invocation (`Start-Process pwsh -ArgumentList "-e <b64>"`).
fn check_start_process(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    static VERB_COLON_RE: LazyLock<regress::Regex> = LazyLock::new(|| {
        regress::Regex::with_flags("^[-\u{2013}\u{2014}\u{2015}/]v[a-z]*:", "i")
            .expect("valid powershellSecurity.ts regex")
    });
    static VERB_RUNAS_RE: LazyLock<regress::Regex> = LazyLock::new(|| {
        regress::Regex::with_flags(
            "^[-\u{2013}\u{2014}\u{2015}/]v[a-z]*:['\"` ]*runas['\"` ]*$",
            "i",
        )
        .expect("valid powershellSecurity.ts regex")
    });
    for cmd in get_all_commands(parsed) {
        let lower = cmd.name.to_lowercase();
        if lower != "start-process" && lower != "saps" && lower != "start" {
            continue;
        }
        // Vector 1, space syntax.
        if ps_exe_has_param_abbreviation(cmd, "-Verb", "-v")
            && cmd.args.iter().any(|a| a.to_lowercase() == "runas")
        {
            return ask("Command requests elevated privileges");
        }
        // Vector 1, colon syntax: the bound value's children, quotes,
        // backticks and whitespace removed.
        if let Some(children) = cmd.children.as_ref() {
            for (i, arg) in cmd.args.iter().enumerate() {
                let arg_clean = arg.replace('`', "");
                if VERB_COLON_RE.find(&arg_clean).is_none() {
                    continue;
                }
                let Some(Some(kids)) = children.get(i) else {
                    continue;
                };
                for child in kids {
                    let text: String = child
                        .text
                        .chars()
                        .filter(|c| !matches!(c, '\'' | '"' | '`') && !is_js_whitespace(*c))
                        .collect();
                    if text.to_lowercase() == "runas" {
                        return ask("Command requests elevated privileges");
                    }
                }
            }
        }
        if cmd
            .args
            .iter()
            .any(|a| VERB_RUNAS_RE.find(&a.replace('`', "")).is_some())
        {
            return ask("Command requests elevated privileges");
        }
        // Vector 2: any PowerShell executable among the args is the target.
        for arg in &cmd.args {
            let stripped = arg.strip_prefix(['\'', '"']).unwrap_or(arg);
            let stripped = stripped.strip_suffix(['\'', '"']).unwrap_or(stripped);
            if is_power_shell_executable(stripped) {
                return ask(
                    "Start-Process launches a nested PowerShell process which cannot be validated",
                );
            }
        }
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:639-652#SAFE_SCRIPT_BLOCK_CMDLETS`.
///
/// Script blocks piped to these are predicates or projections. Not
/// foreach-object: its block is arbitrary script.
const SAFE_SCRIPT_BLOCK_CMDLETS: [&str; 8] = [
    "where-object",
    "sort-object",
    "select-object",
    "group-object",
    "format-table",
    "format-list",
    "format-wide",
    "format-custom",
];

/// Maps to: CC `powershellSecurity.ts:663-709#checkScriptBlockInjection`.
///
/// With script blocks present: any DANGEROUS_SCRIPT_BLOCK_CMDLETS asks; so
/// does any command that is not a safe filtering/output cmdlet (by name or
/// COMMON_ALIASES alias).
fn check_script_block_injection(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    if !derive_security_flags(parsed).has_script_blocks {
        return PowerShellSecurityResult::Passthrough;
    }

    let commands = get_all_commands(parsed);
    if commands
        .iter()
        .any(|cmd| DANGEROUS_SCRIPT_BLOCK_CMDLETS.contains(&cmd.name.to_lowercase().as_str()))
    {
        return ask(
            "Command contains script block with dangerous cmdlet that may execute arbitrary code",
        );
    }

    let all_commands_safe = commands.iter().all(|cmd| {
        let lower = cmd.name.to_lowercase();
        SAFE_SCRIPT_BLOCK_CMDLETS.contains(&lower.as_str())
            || COMMON_ALIASES.get(lower.as_str()).is_some_and(|alias| {
                SAFE_SCRIPT_BLOCK_CMDLETS.contains(&alias.to_lowercase().as_str())
            })
    });
    if all_commands_safe {
        return PowerShellSecurityResult::Passthrough;
    }

    ask("Command contains script block that may execute arbitrary code")
}

/// Maps to: CC `powershellSecurity.ts:714-724#checkSubExpressions`.
fn check_sub_expressions(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    if derive_security_flags(parsed).has_sub_expressions {
        return ask("Command contains subexpressions $()");
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:731-741#checkExpandableStrings`.
fn check_expandable_strings(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    if derive_security_flags(parsed).has_expandable_strings {
        return ask("Command contains expandable strings with embedded expressions");
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:746-756#checkSplatting`.
fn check_splatting(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    if derive_security_flags(parsed).has_splatting {
        return ask("Command uses splatting (@variable)");
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:761-771#checkStopParsing`.
fn check_stop_parsing(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    if derive_security_flags(parsed).has_stop_parsing {
        return ask("Command uses stop-parsing token (--%)");
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:776-786#checkMemberInvocations`.
fn check_member_invocations(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    if derive_security_flags(parsed).has_member_invocations {
        return ask("Command invokes .NET methods");
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:801-813#checkTypeLiterals`.
///
/// Type literals outside Microsoft's ConstrainedLanguage allowlist. Runs after
/// checkMemberInvocations, which flags any `::Method`/`.Method()` broadly.
fn check_type_literals(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    for t in &parsed.type_literals {
        if !is_clm_allowed_type(t) {
            return ask(format!(
                "Command uses .NET type [{t}] outside the ConstrainedLanguage allowlist"
            ));
        }
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:822-836#checkInvokeItem`.
///
/// Invoke-Item opens a file with its default handler; on an executable that
/// runs it.
fn check_invoke_item(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    for cmd in get_all_commands(parsed) {
        let lower = cmd.name.to_lowercase();
        if lower == "invoke-item" || lower == "ii" {
            return ask(
                "Invoke-Item opens files with the default handler (ShellExecute). On executable files this runs arbitrary code.",
            );
        }
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:844-849#SCHEDULED_TASK_CMDLETS`.
const SCHEDULED_TASK_CMDLETS: [&str; 4] = [
    "register-scheduledtask",
    "new-scheduledtask",
    "new-scheduledtaskaction",
    "set-scheduledtask",
];

/// Maps to: CC `powershellSecurity.ts:851-883#checkScheduledTask`.
///
/// Scheduled-task persistence: the ScheduledTasks cmdlets, and schtasks.exe
/// with create/change.
fn check_scheduled_task(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    for cmd in get_all_commands(parsed) {
        let lower = cmd.name.to_lowercase();
        if SCHEDULED_TASK_CMDLETS.contains(&lower.as_str()) {
            return ask(format!(
                "{} creates or modifies a scheduled task (persistence primitive)",
                cmd.name
            ));
        }
        if (lower == "schtasks" || lower == "schtasks.exe")
            && cmd.args.iter().any(|a| {
                let la = a.to_lowercase();
                la == "/create" || la == "/change" || la == "-create" || la == "-change"
            })
        {
            return ask(
                "schtasks with create/change modifies scheduled tasks (persistence primitive)",
            );
        }
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:888-906#ENV_WRITE_CMDLETS`.
///
/// `sc` is omitted: it collides with sc.exe on PS Core 7+.
const ENV_WRITE_CMDLETS: [&str; 16] = [
    "set-item",
    "si",
    "new-item",
    "ni",
    "remove-item",
    "ri",
    "del",
    "rm",
    "rd",
    "rmdir",
    "erase",
    "clear-item",
    "cli",
    "set-content",
    "add-content",
    "ac",
];

/// Maps to: CC `powershellSecurity.ts:908-932#checkEnvVarManipulation`.
///
/// With `$env:` variables present: a write cmdlet, or an assignment.
fn check_env_var_manipulation(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    let env_vars = get_variables_by_scope(parsed, "env");
    if env_vars.is_empty() {
        return PowerShellSecurityResult::Passthrough;
    }
    for cmd in get_all_commands(parsed) {
        if ENV_WRITE_CMDLETS.contains(&cmd.name.to_lowercase().as_str()) {
            return ask("Command modifies environment variables");
        }
    }
    if derive_security_flags(parsed).has_assignments && !env_vars.is_empty() {
        return ask("Command modifies environment variables");
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:946-960#checkModuleLoading`.
///
/// Module loading runs a .psm1's top-level body or downloads from arbitrary
/// repositories. The permission engine gates these itself because users can
/// still write allow rules NEVER_SUGGEST would not offer.
fn check_module_loading(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    for cmd in get_all_commands(parsed) {
        if MODULE_LOADING_CMDLETS.contains(&cmd.name.to_lowercase().as_str()) {
            return ask(
                "Command loads, installs, or downloads a PowerShell module or script, which can execute arbitrary code",
            );
        }
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:971-980#RUNTIME_STATE_CMDLETS`.
const RUNTIME_STATE_CMDLETS: [&str; 8] = [
    "set-alias",
    "sal",
    "new-alias",
    "nal",
    "set-variable",
    "sv",
    "new-variable",
    "nv",
];

/// Maps to: CC `powershellSecurity.ts:982-1000#checkRuntimeStateManipulation`.
///
/// Set-Alias/New-Alias hijack future command resolution; Set-Variable can
/// poison `$PSDefaultParameterValues`. A module qualifier is stripped first.
fn check_runtime_state_manipulation(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    for cmd in get_all_commands(parsed) {
        let raw = cmd.name.to_lowercase();
        let lower = match raw.rfind('\\') {
            Some(index) => &raw[index + 1..],
            None => raw.as_str(),
        };
        if RUNTIME_STATE_CMDLETS.contains(&lower) {
            return ask(
                "Command creates or modifies an alias or variable that can affect future command resolution",
            );
        }
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:1010-1014#WMI_SPAWN_CMDLETS`.
const WMI_SPAWN_CMDLETS: [&str; 3] = ["invoke-wmimethod", "iwmi", "invoke-cimmethod"];

/// Maps to: CC `powershellSecurity.ts:1016-1029#checkWmiProcessSpawn`.
///
/// Invoke-WmiMethod / Invoke-CimMethod are Start-Process equivalents via WMI.
fn check_wmi_process_spawn(parsed: &ParsedPowerShellCommand) -> PowerShellSecurityResult {
    for cmd in get_all_commands(parsed) {
        if WMI_SPAWN_CMDLETS.contains(&cmd.name.to_lowercase().as_str()) {
            return ask(format!(
                "{} can spawn arbitrary processes via WMI/CIM (Win32_Process Create)",
                cmd.name
            ));
        }
    }
    PowerShellSecurityResult::Passthrough
}

/// Maps to: CC `powershellSecurity.ts:1042-1090#powershellCommandIsSafe`.
///
/// When the AST parse failed nothing can be checked and the answer is ask;
/// otherwise the first check that asks wins, in CC's order. `_command` is
/// unused, as in CC (kept for API compatibility there).
pub fn powershell_command_is_safe(
    _command: &str,
    parsed: &ParsedPowerShellCommand,
) -> PowerShellSecurityResult {
    if !parsed.valid {
        return ask("Could not parse command for security analysis");
    }

    let validators: [fn(&ParsedPowerShellCommand) -> PowerShellSecurityResult; 24] = [
        check_invoke_expression,
        check_dynamic_command_name,
        check_encoded_command,
        check_pwsh_command_or_file,
        check_download_cradles,
        check_download_utilities,
        check_add_type,
        check_com_object,
        check_dangerous_file_path_execution,
        check_invoke_item,
        check_scheduled_task,
        check_for_each_member_name,
        check_start_process,
        check_script_block_injection,
        check_sub_expressions,
        check_expandable_strings,
        check_splatting,
        check_stop_parsing,
        check_member_invocations,
        check_type_literals,
        check_env_var_manipulation,
        check_module_loading,
        check_runtime_state_manipulation,
        check_wmi_process_spawn,
    ];

    for validator in validators {
        let result = validator(parsed);
        if matches!(result, PowerShellSecurityResult::Ask { .. }) {
            return result;
        }
    }

    PowerShellSecurityResult::Passthrough
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::powershell::parser::{parse_powershell_command, pwsh_replay};

    fn cell(result: &PowerShellSecurityResult) -> serde_json::Value {
        match result {
            PowerShellSecurityResult::Passthrough => serde_json::json!(["passthrough", null]),
            PowerShellSecurityResult::Ask { message } => serde_json::json!(["ask", message]),
        }
    }

    /// Rows of `tests/fixtures/oracles/powershell-security-2.1.88`: pwsh output
    /// recorded for each command, with what CC's `parsePowerShellCommand` and
    /// `powershellCommandIsSafe` made of it under Node and Bun (identical).
    /// The recording stands in for the spawn, so the whole parse path runs as
    /// in production and the test needs no pwsh on the machine.
    #[test]
    fn powershell_security_matches_cc_2_1_88_oracle_corpus() {
        let corpus = include_str!(
            "../../../tests/fixtures/oracles/powershell-security-2.1.88/security.jsonl"
        );
        let rows: Vec<serde_json::Value> = corpus
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let mismatches = pwsh_replay::with_recordings(pwsh_replay::recordings(&rows), || {
            rows.iter()
                .filter_map(|row| {
                    let command = row["s"].as_str().unwrap();
                    let parsed = parse_powershell_command(command);
                    let actual = (
                        pwsh_replay::cc_json(&parsed),
                        cell(&powershell_command_is_safe(command, &parsed)),
                    );
                    let expected = (row["parsed"].clone(), row["safety"].clone());
                    (actual != expected).then(|| (command.to_string(), expected, actual))
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(mismatches, Vec::new());
        assert_eq!(rows.len(), 855);
    }
}
