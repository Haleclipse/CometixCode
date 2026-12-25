//! Hook config matching.
//! Maps to: CC `utils/hooks.ts:1346-1459,1603-1880` (`matchesPattern`,
//! `prepareIfConditionMatcher`, `hookDedupKey`, and `getMatchingHooks`).
//!
//! User-authorized structural decomposition: CC keeps these functions in its
//! ~5k-line hook monolith; Rust keeps matcher policy in `services/hooks`.

use super::HookEvent;
use crate::schemas::hooks::{HookCommand, RegisteredHook, RegisteredHooks};

/// A matched hook ready for execution.
/// Maps to: CC `MatchedHook` type — `hook` carries the
/// `HookCommand | HookCallback` union the execution chain dispatches on
/// (hooks.ts:356).
#[derive(Debug, Clone)]
pub struct MatchedHook {
    pub hook: RegisteredHook,
    pub hook_source: Option<String>,
    pub plugin_root: Option<String>,
    pub plugin_id: Option<String>,
}

/// Maps to: CC `utils/hooks.ts:1440-1442` `isInternalHook`.
pub fn is_internal_hook(matched: &MatchedHook) -> bool {
    matches!(&matched.hook, RegisteredHook::Callback(callback) if callback.internal)
}

/// Maps to: CC `utils/hooks.ts:1346-1382#matchesPattern`.
///
/// User-authorized structural decomposition: the direct-transformed matcher
/// remains in the Rust hook-matching service.
pub fn matches_pattern(match_query: &str, matcher: &str) -> bool {
    if matcher.is_empty() || matcher == "*" {
        return true;
    }

    // CC's exact-match fast path accepts only ASCII letters, digits,
    // underscore, and pipe. Whitespace therefore selects RegExp semantics.
    let is_simple = matcher
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'|');
    if is_simple {
        return matcher.split('|').any(|pattern| {
            crate::utils::permissions::permission_rule_parser::normalize_legacy_tool_name(pattern)
                == match_query
        });
    }

    // CC constructs an ECMAScript RegExp without the `u` flag. `regress`
    // supplies the required syntax (including lookarounds/backreferences), and
    // its UCS-2 input path preserves JavaScript's UTF-16 code-unit matching.
    let Ok(regex) = regress::Regex::from_unicode(
        matcher.encode_utf16().map(u32::from),
        regress::Flags::default(),
    ) else {
        crate::utils::debug::log_for_debugging(&format!(
            "Invalid regex pattern in hook matcher: {matcher}"
        ));
        return false;
    };
    let matches = |candidate: &str| {
        let code_units = candidate.encode_utf16().collect::<Vec<_>>();
        regex.find_from_ucs2(&code_units, 0).next().is_some()
    };
    matches(match_query)
        || crate::utils::permissions::permission_rule_parser::get_legacy_tool_names(match_query)
            .iter()
            .any(|legacy_name| matches(legacy_name))
}

/// Maps to: CC `utils/hooks.ts:1387#IfConditionMatcher`.
type IfConditionMatcher = Box<dyn Fn(&str) -> bool + Send + Sync>;

/// Maps to: CC `utils/hooks.ts:1390-1425#prepareIfConditionMatcher`.
fn prepare_if_condition_matcher(
    event: HookEvent,
    tool_name: &str,
    tool_input: Option<&serde_json::Value>,
) -> Option<IfConditionMatcher> {
    if !matches!(
        event,
        HookEvent::PreToolUse
            | HookEvent::PostToolUse
            | HookEvent::PostToolUseFailure
            | HookEvent::PermissionRequest
    ) {
        return None;
    }

    let normalized_tool_name =
        crate::utils::permissions::permission_rule_parser::normalize_legacy_tool_name(tool_name);
    // `:1404-1408`: `tool.inputSchema.safeParse(tool_input)`, and the matcher
    // is prepared from `input.data` — the parse result, not the JSON Schema
    // the model sees, which would reject the keys a plain `z.object` strips.
    let pattern_matcher = tool_input.and_then(|tool_input| {
        let tool = crate::services::tools::tool_execution::find_tool_call(tool_name)?;
        let normalized_input = tool.normalize_input(tool_input);
        let parsed_input =
            crate::utils::zod::safe_parse(tool.input_schema(), &normalized_input).ok()?;
        tool.prepare_permission_matcher(&parsed_input)
    });

    Some(Box::new(move |if_condition| {
        let parsed =
            crate::utils::permissions::permission_rule_parser::permission_rule_value_from_string(
                if_condition,
            );
        if crate::utils::permissions::permission_rule_parser::normalize_legacy_tool_name(
            &parsed.tool_name,
        ) != normalized_tool_name
        {
            return false;
        }
        let Some(rule_content) = parsed
            .rule_content
            .as_deref()
            .filter(|content| !content.is_empty())
        else {
            return true;
        };
        pattern_matcher
            .as_ref()
            .is_some_and(|matcher| matcher(rule_content))
    }))
}

/// Get matching hooks for an event from the hooks config.
/// Maps to: CC `utils/hooks.ts:1603-1880#getMatchingHooks`.
///
/// Looks up the event key in the config, filters entries by matcher against
/// the provided match query, and filters hook `if` conditions against the
/// optional current Tool input.
pub fn get_matching_hooks(
    config: &RegisteredHooks,
    event: HookEvent,
    match_query: &str,
    tool_input: Option<&serde_json::Value>,
) -> Vec<MatchedHook> {
    crate::utils::debug::log_for_debugging(&format!(
        "Getting matching hooks for event={:?} query={match_query}",
        event
    ));
    let event_key = event.as_str();
    let entries = match config.get(event_key) {
        Some(entries) => entries,
        None => return Vec::new(),
    };

    let mut matched = Vec::new();
    for entry in entries {
        let pattern = entry.matcher.as_deref().unwrap_or("*");
        // CC skips top-level matcher filtering when `matchQuery` is falsey.
        // Events such as Stop, UserPromptSubmit, and WorktreeCreate therefore
        // retain configured matcher text rather than matching it against `""`.
        if match_query.is_empty() || matches_pattern(match_query, pattern) {
            for hook in &entry.hooks {
                matched.push(MatchedHook {
                    hook: hook.clone(),
                    hook_source: Some(if entry.plugin_root.is_some() {
                        entry
                            .plugin_name
                            .as_ref()
                            .map(|name| format!("plugin:{name}"))
                            .unwrap_or_else(|| "plugin".to_string())
                    } else {
                        "settings".to_string()
                    }),
                    plugin_root: entry.plugin_root.clone(),
                    plugin_id: entry.plugin_id.clone(),
                });
            }
        }
    }

    // Each configured type deduplicates on its own (`hooks.ts:1731-1794`), by
    // source root, its content and `if` — a command also by effective shell —
    // with Map semantics: first-key order, the last matching entry's value.
    // Callback and function hooks never dedup (`:1796-1798`).
    let mut unique = indexmap::IndexMap::<String, MatchedHook>::new();
    for (index, entry) in matched.into_iter().enumerate() {
        let key = match &entry.hook {
            RegisteredHook::Command(hook) => {
                let shell = match hook {
                    HookCommand::Command(command) => command.shell.as_deref().unwrap_or("bash"),
                    _ => "",
                };
                let payload = format!(
                    "{}\0{}\0{shell}\0{}",
                    hook.hook_type(),
                    hook.content(),
                    hook.condition().unwrap_or("")
                );
                hook_dedup_key(&entry, &payload)
            }
            RegisteredHook::Callback(_) => format!("\0callback\0{index}"),
            RegisteredHook::Function(_) => format!("\0function\0{index}"),
        };
        unique.insert(key, entry);
    }
    let mut matched = unique.into_values().collect::<Vec<_>>();
    // `:1799-1806`: grouped by type. With only callback and function hooks CC
    // returns them as matched (`:1723-1729`).
    let type_rank = |entry: &MatchedHook| match &entry.hook {
        RegisteredHook::Command(HookCommand::Command(_)) => 0,
        RegisteredHook::Command(HookCommand::Prompt(_)) => 1,
        RegisteredHook::Command(HookCommand::Agent(_)) => 2,
        RegisteredHook::Command(HookCommand::Http(_)) => 3,
        RegisteredHook::Callback(_) => 4,
        RegisteredHook::Function(_) => 5,
    };
    if matched.iter().any(|entry| type_rank(entry) < 4) {
        matched.sort_by_key(type_rank);
    }

    // `if` is a field of the configured hooks; callback and function hooks
    // always run (`:1811-1848`).
    let if_condition = |entry: &MatchedHook| -> Option<String> {
        match &entry.hook {
            RegisteredHook::Command(hook) => hook
                .condition()
                .filter(|condition| !condition.is_empty())
                .map(str::to_string),
            RegisteredHook::Callback(_) | RegisteredHook::Function(_) => None,
        }
    };
    let has_if_condition = matched.iter().any(|entry| if_condition(entry).is_some());
    if has_if_condition {
        let if_matcher = prepare_if_condition_matcher(event, match_query, tool_input);
        matched.retain(|entry| {
            let Some(condition) = if_condition(entry) else {
                return true;
            };
            if_matcher
                .as_ref()
                .is_some_and(|matcher| matcher(&condition))
        });
    }

    // `:1850-1864`: no HTTP hooks for SessionStart or Setup, whose ask callback
    // would deadlock a headless launch.
    if matches!(event, HookEvent::SessionStart | HookEvent::Setup) {
        matched.retain(|entry| {
            let RegisteredHook::Command(HookCommand::Http(hook)) = &entry.hook else {
                return true;
            };
            crate::utils::debug::log_for_debugging(&format!(
                "Skipping HTTP hook {} — HTTP hooks are not supported for {}",
                hook.url,
                event.as_str()
            ));
            false
        });
    }

    crate::utils::debug::log_for_debugging(&format!(
        "Matched {} unique hooks for event={:?}",
        matched.len(),
        event
    ));
    matched
}

/// Dedup key for a matched hook.
/// Maps to the plugin-root/settings branch of CC `hookDedupKey()`
/// (hooks.ts:1453-1460). `HooksConfig` does not yet carry `skillRoot` into
/// `MatchedHook`, so skill-root namespacing remains an explicit config seam.
pub fn hook_dedup_key(matched: &MatchedHook, payload: &str) -> String {
    let prefix = matched.plugin_root.as_deref().unwrap_or("");
    format!("{}\0{}", prefix, payload)
}

#[cfg(test)]
mod tests {
    use super::super::HookConfigEntry;
    use super::*;
    use crate::services::hooks::{
        BashCommandHook, HookCommand, HooksConfig, test_support::registered_config,
    };

    /// Test-side shim: fixtures stay in the settings-shaped `HooksConfig` (so
    /// they can be mutated field-by-field) and are folded into the
    /// execution-facing `RegisteredHooks` table at the call boundary, exactly
    /// like the loading chain. Shadows `super::get_matching_hooks`.
    fn get_matching_hooks(
        config: &HooksConfig,
        event: HookEvent,
        match_query: &str,
        tool_input: Option<&serde_json::Value>,
    ) -> Vec<MatchedHook> {
        super::get_matching_hooks(&registered_config(config), event, match_query, tool_input)
    }

    #[test]
    fn top_level_matching_matches_official_case_whitespace_pipe_regex_and_legacy_names() {
        assert!(matches_pattern("Bash", "*"));
        assert!(matches_pattern("Bash", ""));

        assert!(matches_pattern("Bash", "Bash"));
        assert!(!matches_pattern("bash", "Bash"));
        assert!(!matches_pattern("Bash", " Bash "));
        assert!(!matches_pattern("Bash", " "));

        assert!(matches_pattern("Read", "Bash|Read|Write"));
        assert!(!matches_pattern("Grep", "Bash|Read|Write"));
        assert!(matches_pattern(
            crate::tools::agent_tool::constants::AGENT_TOOL_NAME,
            "Task|Read"
        ));

        assert!(matches_pattern("Bash", "^Ba.*$"));
        assert!(!matches_pattern("bash", "^Ba.*$"));
        assert!(matches_pattern("Bash", r"^B(?=ash)ash$"));
        assert!(matches_pattern("aa", r"(?<=a)a"));
        assert!(matches_pattern("BashBash", r"^(Bash)\1$"));
        assert!(matches_pattern(
            crate::tools::agent_tool::constants::AGENT_TOOL_NAME,
            "^Task$"
        ));
        assert!(!matches_pattern("😀", r"^.$"));
        assert!(matches_pattern("😀", r"^😀$"));
        assert!(!matches_pattern("Read", "["));
    }

    fn conditional_hook_for_event(event: HookEvent, matcher: &str, condition: &str) -> HooksConfig {
        std::collections::HashMap::from([(
            event.as_str().to_string(),
            vec![HookConfigEntry {
                matcher: Some(matcher.to_string()),
                hooks: vec![HookCommand::Command(BashCommandHook {
                    command: "echo hook".to_string(),
                    shell: None,
                    timeout: None,
                    condition: Some(condition.to_string()),
                    status_message: None,
                    once: None,
                    is_async: None,
                    async_rewake: None,
                })],
                plugin_root: None,
                plugin_name: None,
                plugin_id: None,
            }],
        )])
    }

    fn conditional_hook(condition: &str) -> HooksConfig {
        conditional_hook_for_event(HookEvent::PreToolUse, "Bash", condition)
    }

    fn bash_hooks_matching(config: &HooksConfig, command: &str) -> usize {
        get_matching_hooks(
            config,
            HookEvent::PreToolUse,
            "Bash",
            Some(&serde_json::json!({ "command": command })),
        )
        .len()
    }

    /// CC `BashTool.tsx:663-681`: `TREE_SITTER_BASH_SHADOW` is on in the
    /// production build (SrcRef `scripts/build.ts:135`), so `parseForSecurity`
    /// parses in both audiences and `Bash(git *)` matches only a command with
    /// a git subcommand; an empty command matches nothing (`ast.ts:387`).
    #[test]
    fn bash_if_condition_uses_prepared_tool_matcher_on_the_parsed_subcommands() {
        let config = conditional_hook("Bash(git *)");
        assert_eq!(bash_hooks_matching(&config, "git push"), 1);
        assert_eq!(bash_hooks_matching(&config, "ls && git push"), 1);
        assert_eq!(bash_hooks_matching(&config, "ls"), 0);
        assert_eq!(bash_hooks_matching(&config, ""), 0);

        let wrong_tool = conditional_hook("Read(**)");
        assert!(
            get_matching_hooks(
                &wrong_tool,
                HookEvent::PreToolUse,
                "Bash",
                Some(&serde_json::json!({"command": "git push"})),
            )
            .is_empty()
        );
    }

    #[test]
    fn empty_rule_content_matches_official_tool_level_truthiness() {
        for condition in ["Read()", "Read(*)"] {
            let config = conditional_hook_for_event(HookEvent::PreToolUse, "Read", condition);
            assert_eq!(
                get_matching_hooks(
                    &config,
                    HookEvent::PreToolUse,
                    "Read",
                    Some(&serde_json::json!({"file_path": 5})),
                )
                .len(),
                1,
                "{condition} must remain a tool-level match"
            );
        }
    }

    #[test]
    fn falsey_match_query_keeps_configured_matchers_like_official() {
        let mut stop = conditional_hook_for_event(HookEvent::Stop, "Read", "ignored");
        let HookCommand::Command(hook) =
            &mut stop.get_mut(HookEvent::Stop.as_str()).unwrap()[0].hooks[0]
        else {
            panic!("the fixture is a command hook");
        };
        hook.condition = None;

        assert_eq!(
            get_matching_hooks(&stop, HookEvent::Stop, "", None).len(),
            1,
            "CC does not apply a top-level matcher when the event has no match query"
        );
    }

    #[test]
    fn command_dedup_uses_source_root_shell_command_condition_and_last_value() {
        let hook = |shell: Option<&str>, condition: Option<&str>, timeout: u8| {
            HookCommand::Command(BashCommandHook {
                command: "echo hook".to_string(),
                shell: shell.map(str::to_string),
                timeout: Some(f64::from(timeout)),
                condition: condition.map(str::to_string),
                status_message: None,
                once: None,
                is_async: None,
                async_rewake: None,
            })
        };
        let entry = |plugin_root: Option<&str>,
                     plugin_name: Option<&str>,
                     hooks: Vec<HookCommand>| HookConfigEntry {
            matcher: Some("Read".to_string()),
            hooks,
            plugin_root: plugin_root.map(str::to_string),
            plugin_name: plugin_name.map(str::to_string),
            plugin_id: None,
        };
        let config = std::collections::HashMap::from([(
            HookEvent::PostToolUse.as_str().to_string(),
            vec![
                entry(None, None, vec![hook(None, None, 1)]),
                entry(None, None, vec![hook(Some("bash"), None, 2)]),
                entry(None, None, vec![hook(Some("powershell"), None, 3)]),
                entry(None, None, vec![hook(None, Some("Read"), 4)]),
                entry(Some("/plugins/one"), Some("one"), vec![hook(None, None, 5)]),
                entry(Some("/plugins/two"), Some("two"), vec![hook(None, None, 6)]),
                entry(
                    Some("/plugins/one"),
                    Some("renamed-one"),
                    vec![hook(None, None, 7)],
                ),
            ],
        )]);

        let matched = get_matching_hooks(
            &config,
            HookEvent::PostToolUse,
            "Read",
            Some(&serde_json::json!({"file_path": "/tmp/source.txt"})),
        );

        assert_eq!(matched.len(), 5);
        assert_eq!(matched[0].hook.timeout(), Some(2.0));
        assert_eq!(matched[0].hook_source.as_deref(), Some("settings"));
        assert_eq!(matched[3].hook.timeout(), Some(7.0));
        assert_eq!(matched[3].plugin_root.as_deref(), Some("/plugins/one"));
        assert_eq!(
            matched[3].hook_source.as_deref(),
            Some("plugin:renamed-one")
        );
        assert_eq!(matched[4].plugin_root.as_deref(), Some("/plugins/two"));
    }
}
