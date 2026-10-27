//! Maps to: CC `utils/powershell/dangerousCmdlets.ts`.
//!
//! Shared constants for PowerShell cmdlets that execute arbitrary code. CC's
//! consumers are the permission-engine validators
//! (`tools/PowerShellTool/powershellSecurity.ts`, ported) and the UI
//! suggestion gate (`utils/powershell/staticPrefix.ts`, not ported yet), so
//! the suggestion-only sets here have no Rust reader until that file lands.
//! CC's `Set`s are lowercase name lists; lookups are `.contains`.

use std::collections::HashSet;
use std::sync::LazyLock;

use super::parser::COMMON_ALIASES;
use crate::utils::permissions::dangerous_patterns::CROSS_PLATFORM_CODE_EXEC;

/// Maps to: CC `dangerousCmdlets.ts:17-22#FILEPATH_EXECUTION_CMDLETS`.
///
/// Cmdlets that accept a -FilePath (or positional path) and execute the file's
/// contents as a script.
pub const FILEPATH_EXECUTION_CMDLETS: &[&str] = &[
    "invoke-command",
    "start-job",
    "start-threadjob",
    "register-scheduledjob",
];

/// Maps to: CC `dangerousCmdlets.ts:28-39#DANGEROUS_SCRIPT_BLOCK_CMDLETS`.
///
/// Cmdlets where a scriptblock argument executes arbitrary code (not just
/// filtering/transforming pipeline input like Where-Object).
pub const DANGEROUS_SCRIPT_BLOCK_CMDLETS: &[&str] = &[
    "invoke-command",
    "invoke-expression",
    "start-job",
    "start-threadjob",
    "register-scheduledjob",
    "register-engineevent",
    "register-objectevent",
    "register-wmievent",
    "new-pssession",
    "enter-pssession",
];

/// Maps to: CC `dangerousCmdlets.ts:45-53#MODULE_LOADING_CMDLETS`.
///
/// Cmdlets that load and execute module/script code. `.psm1` files run their
/// top-level body on import, the same code-execution risk as iex.
pub const MODULE_LOADING_CMDLETS: &[&str] = &[
    "import-module",
    "ipmo",
    "install-module",
    "save-module",
    "update-module",
    "install-script",
    "save-script",
];

/// Maps to: CC `dangerousCmdlets.ts:59-70#SHELLS_AND_SPAWNERS`.
///
/// Shells and process spawners. Small, stable; add here only for cmdlets not
/// covered by the validator lists above.
const SHELLS_AND_SPAWNERS: &[&str] = &[
    "pwsh",
    "powershell",
    "cmd",
    "bash",
    "wsl",
    "sh",
    "start-process",
    "start",
    "add-type",
    "new-object",
];

/// Maps to: CC `dangerousCmdlets.ts:72-76#aliasesOf`.
fn aliases_of(targets: &HashSet<&'static str>) -> Vec<&'static str> {
    COMMON_ALIASES
        .iter()
        .filter(|(_, target)| targets.contains(target.to_lowercase().as_str()))
        .map(|(alias, _)| *alias)
        .collect()
}

/// Maps to: CC `dangerousCmdlets.ts:82-85#NETWORK_CMDLETS`.
///
/// Network cmdlets: wildcard rules for these enable exfil/download without a
/// prompt. No legitimate narrow prefix exists.
pub const NETWORK_CMDLETS: &[&str] = &["invoke-webrequest", "invoke-restmethod"];

/// Maps to: CC `dangerousCmdlets.ts:92-101#ALIAS_HIJACK_CMDLETS`.
///
/// Alias/variable mutation cmdlets: Set-Alias rebinds command resolution,
/// Set-Variable can poison `$PSDefaultParameterValues`. The
/// checkRuntimeStateManipulation validator independently gates them on the
/// permission path. `sal`, `nal`, `sv` and `nv` are listed explicitly (CC's
/// note: not in COMMON_ALIASES).
pub const ALIAS_HIJACK_CMDLETS: &[&str] = &[
    "set-alias",
    "sal",
    "new-alias",
    "nal",
    "set-variable",
    "sv",
    "new-variable",
    "nv",
];

/// Maps to: CC `dangerousCmdlets.ts:110-114#WMI_CIM_CMDLETS`.
///
/// WMI/CIM process spawn: `Invoke-WmiMethod -Class Win32_Process -Name Create`
/// is a Start-Process equivalent that bypasses checkStartProcess.
pub const WMI_CIM_CMDLETS: &[&str] = &["invoke-wmimethod", "iwmi", "invoke-cimmethod"];

/// Maps to: CC `dangerousCmdlets.ts:129-149#ARG_GATED_CMDLETS`.
///
/// Cmdlets in CMDLET_ALLOWLIST with additionalCommandIsDangerousCallback. The
/// permission dialog only fires when the callback rejected, so accepting a
/// `Cmdlet:*` wildcard at that point would match every future invocation and
/// bypass the callback forever.
pub const ARG_GATED_CMDLETS: &[&str] = &[
    "select-object",
    "sort-object",
    "group-object",
    "where-object",
    "measure-object",
    "write-output",
    "write-host",
    "start-sleep",
    "format-table",
    "format-list",
    "format-wide",
    "format-custom",
    "out-string",
    "out-host",
    "ipconfig",
    "hostname",
    "route",
];

/// Maps to: CC `dangerousCmdlets.ts:158-185#NEVER_SUGGEST`.
///
/// Commands never to suggest as a wildcard prefix in the permission dialog:
/// the validator lists above, the shells list, `foreach-object` (its
/// positional -MemberName resolves against the runtime pipeline object), and
/// the single-word entries of `CROSS_PLATFORM_CODE_EXEC`, plus every
/// COMMON_ALIASES alias of any of those.
pub static NEVER_SUGGEST: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    let mut core: HashSet<&'static str> = HashSet::new();
    for list in [
        SHELLS_AND_SPAWNERS,
        FILEPATH_EXECUTION_CMDLETS,
        DANGEROUS_SCRIPT_BLOCK_CMDLETS,
        MODULE_LOADING_CMDLETS,
        NETWORK_CMDLETS,
        ALIAS_HIJACK_CMDLETS,
        WMI_CIM_CMDLETS,
        ARG_GATED_CMDLETS,
    ] {
        core.extend(list.iter().copied());
    }
    core.insert("foreach-object");
    core.extend(
        CROSS_PLATFORM_CODE_EXEC
            .iter()
            .copied()
            .filter(|pattern| !pattern.contains(' ')),
    );
    let aliases = aliases_of(&core);
    core.extend(aliases);
    core
});

#[cfg(test)]
mod tests {
    use super::*;

    /// Expected: CC's `[...NEVER_SUGGEST].sort()`, the same under Node and Bun.
    #[test]
    fn never_suggest_matches_official_set() {
        let expected: Vec<&str> = "% ? add-type bash bunx cmd deno echo enter-pssession etsn \
            fl foreach foreach-object format-custom format-list format-table format-wide ft fw \
            group-object hostname icm iex import-module install-module install-script \
            invoke-cimmethod invoke-command invoke-expression invoke-restmethod invoke-webrequest \
            invoke-wmimethod ipconfig ipmo irm iwmi iwr lua measure measure-object nal new-alias \
            new-object new-pssession new-variable node npx nsn nv oh out-host out-string perl php \
            powershell pwsh python python2 python3 register-engineevent register-objectevent \
            register-scheduledjob register-wmievent route ruby sajb sal saps save-module \
            save-script select select-object set-alias set-variable sh sleep sort-object ssh start \
            start-job start-process start-sleep start-threadjob sv tsx update-module where \
            where-object write write-host write-output wsl"
            .split_whitespace()
            .collect();
        let mut actual: Vec<&str> = NEVER_SUGGEST.iter().copied().collect();
        actual.sort_unstable();
        assert_eq!(actual, expected);
    }
}
