//! MCP environment-variable expansion helpers.
//!
//! Maps to: CC `services/mcp/envExpansion.ts`.

/// Maps to CC `envExpansion.ts#expandEnvVarsInString` (`:10-38`): each match
/// of `/\$\{([^}]+)\}/g`, so `${}` is no match and stays as written. The
/// default is `varContent.split(':-', 2)[1]`; JS `split`'s limit truncates,
/// so `${VAR:-a:-b}` defaults to `a`, whatever the source comment says.
///
/// Cometix-specific deviation: `process.env[name]` also reads the
/// `Object.prototype` members (`constructor`, `toString`, `valueOf`,
/// `hasOwnProperty`, `isPrototypeOf`, `propertyIsEnumerable`,
/// `toLocaleString`, `__proto__`, `__defineGetter__`, `__defineSetter__`,
/// `__lookupGetter__`, `__lookupSetter__`) when no variable has that name, and
/// `replace` stringifies them: `function toString() { [native code] }`,
/// `[object Object]` for `__proto__`, and for `constructor`
/// `function () { [native code] }` under Node but
/// `function Object() { [native code] }` under Bun. So in CC `${constructor}`
/// expands to that text, `${toString:-x}` ignores its default, and neither
/// counts as missing. That is a JS runtime artifact with no single value
/// across CC's two runtimes, so it is not reproduced: those names are unset
/// here unless a variable has the name.
pub fn expand_env_vars_in_string(value: &str) -> (String, Vec<String>) {
    const PREFIX: &str = "${";
    let mut missing_vars = Vec::new();
    let mut out = String::with_capacity(value.len());
    let mut rest = value;

    while let Some(start) = rest.find(PREFIX) {
        out.push_str(&rest[..start]);
        let after_prefix = &rest[start + PREFIX.len()..];
        let Some(end) = after_prefix.find('}') else {
            out.push_str(&rest[start..]);
            return (out, missing_vars);
        };
        if end == 0 {
            // `[^}]+` needs a character: the regex moves on past this `${`.
            out.push_str(PREFIX);
            rest = after_prefix;
            continue;
        }
        let var_content = &after_prefix[..end];
        let original = &rest[start..start + PREFIX.len() + end + 1];
        let mut parts = var_content.split(":-");
        let name = parts.next().unwrap_or_default();
        let default_value = parts.next();
        if let Some(env_value) = crate::utils::process_env::var(name) {
            out.push_str(&env_value);
        } else if let Some(default_value) = default_value {
            out.push_str(default_value);
        } else {
            missing_vars.push(name.to_string());
            out.push_str(original);
        }
        rest = &after_prefix[end + 1..];
    }

    out.push_str(rest);
    (out, missing_vars)
}
