//! Maps to: CC `tools/PowerShellTool/clmTypes.ts`.
//!
//! PowerShell Constrained Language Mode allowed types. Microsoft's CLM
//! restricts .NET type usage to this allowlist under AppLocker/WDAC system
//! lockdown; CC inverts it: a type literal not in this set asks. Source:
//! https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_language_modes
//!
//! Entries are lowercase, short and full names where both exist (PowerShell
//! resolves accelerators like `[int]` to System.Int32 at runtime; the match is
//! against the literal text the AST emits). CC removed from Microsoft's list,
//! and so does this table: `adsi` and `adsisearcher` (casting performs an LDAP
//! bind), `wmi`, `wmiclass`, `wmisearcher` and `cimsession` (remote WMI/CIM),
//! and the fully qualified forms of all six (DirectoryEntry,
//! DirectorySearcher, ManagementObject, ManagementClass,
//! ManagementObjectSearcher, CimSession).

use std::collections::HashSet;
use std::sync::LazyLock;

use crate::utils::string_utils::JsTrim;

/// Maps to: CC `clmTypes.ts:18-170#CLM_ALLOWED_TYPES`, in CC's order.
pub static CLM_ALLOWED_TYPES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "alias",
        "allowemptycollection",
        "allowemptystring",
        "allownull",
        "argumentcompleter",
        "argumentcompletions",
        "array",
        "bigint",
        "bool",
        "byte",
        "char",
        "cimclass",
        "cimconverter",
        "ciminstance",
        "cimtype",
        "cmdletbinding",
        "cultureinfo",
        "datetime",
        "decimal",
        "double",
        "dsclocalconfigurationmanager",
        "dscproperty",
        "dscresource",
        "experimentaction",
        "experimental",
        "experimentalfeature",
        "float",
        "guid",
        "hashtable",
        "int",
        "int16",
        "int32",
        "int64",
        "ipaddress",
        "ipendpoint",
        "long",
        "mailaddress",
        "norunspaceaffinity",
        "nullstring",
        "objectsecurity",
        "ordered",
        "outputtype",
        "parameter",
        "physicaladdress",
        "pscredential",
        "pscustomobject",
        "psdefaultvalue",
        "pslistmodifier",
        "psobject",
        "psprimitivedictionary",
        "pstypenameattribute",
        "ref",
        "regex",
        "sbyte",
        "securestring",
        "semver",
        "short",
        "single",
        "string",
        "supportswildcards",
        "switch",
        "timespan",
        "uint",
        "uint16",
        "uint32",
        "uint64",
        "ulong",
        "uri",
        "ushort",
        "validatecount",
        "validatedrive",
        "validatelength",
        "validatenotnull",
        "validatenotnullorempty",
        "validatenotnullorwhitespace",
        "validatepattern",
        "validaterange",
        "validatescript",
        "validateset",
        "validatetrusteddata",
        "validateuserdrive",
        "version",
        "void",
        "wildcardpattern",
        "x500distinguishedname",
        "x509certificate",
        "xml",
        // Full names for accelerators that resolve to System.*.
        "system.array",
        "system.boolean",
        "system.byte",
        "system.char",
        "system.datetime",
        "system.decimal",
        "system.double",
        "system.guid",
        "system.int16",
        "system.int32",
        "system.int64",
        "system.numerics.biginteger",
        "system.sbyte",
        "system.single",
        "system.string",
        "system.timespan",
        "system.uint16",
        "system.uint32",
        "system.uint64",
        "system.uri",
        "system.version",
        "system.void",
        "system.collections.hashtable",
        "system.text.regularexpressions.regex",
        "system.globalization.cultureinfo",
        "system.net.ipaddress",
        "system.net.ipendpoint",
        "system.net.mail.mailaddress",
        "system.net.networkinformation.physicaladdress",
        "system.security.securestring",
        "system.security.cryptography.x509certificates.x509certificate",
        "system.security.cryptography.x509certificates.x500distinguishedname",
        "system.xml.xmldocument",
        // System.Management.Automation.*: full names of PS-specific accelerators.
        "system.management.automation.pscredential",
        "system.management.automation.pscustomobject",
        "system.management.automation.pslistmodifier",
        "system.management.automation.psobject",
        "system.management.automation.psprimitivedictionary",
        "system.management.automation.psreference",
        "system.management.automation.semanticversion",
        "system.management.automation.switchparameter",
        "system.management.automation.wildcardpattern",
        "system.management.automation.language.nullstring",
        // Microsoft.Management.Infrastructure.*: full names of CIM accelerators.
        "microsoft.management.infrastructure.cimclass",
        "microsoft.management.infrastructure.cimconverter",
        "microsoft.management.infrastructure.ciminstance",
        "microsoft.management.infrastructure.cimtype",
        // Full names of the remaining short-name accelerators.
        "system.collections.specialized.ordereddictionary",
        "system.security.accesscontrol.objectsecurity",
        // Arrays of allowed types are allowed; normalize_type_name strips `[]`.
        "object",
        "system.object",
        "microsoft.powershell.commands.modulespecification",
    ])
});

/// Maps to: CC `clmTypes.ts:176-185#normalizeTypeName`.
///
/// Lowercases, strips an array suffix (`String[]` -> `string`, arrays of
/// allowed types are allowed) and then generic arguments (`List[int]` ->
/// `list`: the outer type is what is checked), then trims. CC's regexes are
/// `/\[\]$/` and `/\[.*\]$/`, compiled here with JS semantics (`.` stops at
/// the JS line terminators).
pub fn normalize_type_name(name: &str) -> String {
    static ARRAY_SUFFIX: LazyLock<regress::Regex> =
        LazyLock::new(|| regress::Regex::new(r"\[\]$").expect("valid clmTypes.ts regex"));
    static GENERIC_ARGS: LazyLock<regress::Regex> =
        LazyLock::new(|| regress::Regex::new(r"\[.*\]$").expect("valid clmTypes.ts regex"));
    let lower = name.to_lowercase();
    let without_array = remove_first(&ARRAY_SUFFIX, &lower);
    remove_first(&GENERIC_ARGS, &without_array)
        .js_trim()
        .to_string()
}

/// JS `text.replace(regex, '')` for a non-global `regex`.
fn remove_first(regex: &regress::Regex, text: &str) -> String {
    match regex.find(text) {
        Some(found) => format!("{}{}", &text[..found.start()], &text[found.end()..]),
        None => text.to_string(),
    }
}

/// Maps to: CC `clmTypes.ts:191-193#isClmAllowedType`.
///
/// True if the type name (from the AST) is in Microsoft's CLM allowlist.
/// Types not in this set ask: they reach system APIs CLM blocks.
pub fn is_clm_allowed_type(type_name: &str) -> bool {
    CLM_ALLOWED_TYPES.contains(normalize_type_name(type_name).as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Expected: CC's `[...CLM_ALLOWED_TYPES]` (Node and Bun agree).
    #[test]
    fn allowlist_matches_official_without_the_network_binding_types() {
        let mut expected: Vec<&str> = "alias allowemptycollection allowemptystring allownull \
            argumentcompleter argumentcompletions array bigint bool byte char cimclass \
            cimconverter ciminstance cimtype cmdletbinding cultureinfo datetime decimal double \
            dsclocalconfigurationmanager dscproperty dscresource experimentaction experimental \
            experimentalfeature float guid hashtable int int16 int32 int64 ipaddress ipendpoint \
            long mailaddress norunspaceaffinity nullstring objectsecurity ordered outputtype \
            parameter physicaladdress pscredential pscustomobject psdefaultvalue pslistmodifier \
            psobject psprimitivedictionary pstypenameattribute ref regex sbyte securestring semver \
            short single string supportswildcards switch timespan uint uint16 uint32 uint64 ulong \
            uri ushort validatecount validatedrive validatelength validatenotnull \
            validatenotnullorempty validatenotnullorwhitespace validatepattern validaterange \
            validatescript validateset validatetrusteddata validateuserdrive version void \
            wildcardpattern x500distinguishedname x509certificate xml system.array system.boolean \
            system.byte system.char system.datetime system.decimal system.double system.guid \
            system.int16 system.int32 system.int64 system.numerics.biginteger system.sbyte \
            system.single system.string system.timespan system.uint16 system.uint32 system.uint64 \
            system.uri system.version system.void system.collections.hashtable \
            system.text.regularexpressions.regex system.globalization.cultureinfo \
            system.net.ipaddress system.net.ipendpoint system.net.mail.mailaddress \
            system.net.networkinformation.physicaladdress system.security.securestring \
            system.security.cryptography.x509certificates.x509certificate \
            system.security.cryptography.x509certificates.x500distinguishedname \
            system.xml.xmldocument system.management.automation.pscredential \
            system.management.automation.pscustomobject system.management.automation.pslistmodifier \
            system.management.automation.psobject system.management.automation.psprimitivedictionary \
            system.management.automation.psreference system.management.automation.semanticversion \
            system.management.automation.switchparameter system.management.automation.wildcardpattern \
            system.management.automation.language.nullstring \
            microsoft.management.infrastructure.cimclass \
            microsoft.management.infrastructure.cimconverter \
            microsoft.management.infrastructure.ciminstance \
            microsoft.management.infrastructure.cimtype \
            system.collections.specialized.ordereddictionary \
            system.security.accesscontrol.objectsecurity object system.object \
            microsoft.powershell.commands.modulespecification"
            .split_whitespace()
            .collect();
        expected.sort_unstable();
        let mut actual: Vec<&str> = CLM_ALLOWED_TYPES.iter().copied().collect();
        actual.sort_unstable();
        assert_eq!(actual, expected);
        for removed in [
            "adsi",
            "adsisearcher",
            "wmi",
            "wmiclass",
            "wmisearcher",
            "cimsession",
            "microsoft.management.infrastructure.cimsession",
            "system.directoryservices.directoryentry",
            "system.management.managementobject",
        ] {
            assert!(!is_clm_allowed_type(removed), "{removed}");
        }
    }

    /// Expected values: CC `normalizeTypeName` / `isClmAllowedType` under
    /// Node and Bun.
    #[test]
    fn normalize_type_name_matches_official() {
        for (name, normalized, allowed) in [
            ("String[]", "string", true),
            (
                "System.Collections.Generic.List[string]",
                "system.collections.generic.list",
                false,
            ),
            ("int[][]", "int", true),
            ("Dictionary[string,int][]", "dictionary", false),
            ("  Int32 ", "int32", true),
            ("a[b]c[d]", "a", false),
            ("list[a\nb]", "list[a\nb]", false),
            ("ſtring", "ſtring", false),
            ("XML", "xml", true),
            ("[]", "", false),
            ("\u{feff}int", "int", true),
        ] {
            assert_eq!(normalize_type_name(name), normalized, "{name:?}");
            assert_eq!(is_clm_allowed_type(name), allowed, "{name:?}");
        }
    }
}
