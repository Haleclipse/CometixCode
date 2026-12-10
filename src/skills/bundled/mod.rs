//! Maps to: CC `skills/bundled/index.ts`: registers the skills that ship with
//! the CLI, in CC's order, which is the order `getBundledSkills()` returns and
//! the head of the command table. Each skill's registration takes its place
//! below as it is ported (`docs/research/bundled-skills-census-2026-12-08.md`
//! §6).

pub mod batch;
pub mod claude_api;
pub mod claude_api_content;
pub mod debug;
pub mod keybindings;
pub mod r#loop;
pub mod simplify;
pub mod update_config;

use crate::utils::feature_flags::{FeatureFlag, feature_enabled};

/// Maps to CC `initBundledSkills` (`index.ts:24-79`).
pub fn init_bundled_skills() {
    update_config::register_update_config_skill();
    keybindings::register_keybindings_skill();
    // `:27`: verify (ant).
    debug::register_debug_skill();
    // `:29-31`: lorem-ipsum (ant), skillify (ant), remember (ant).
    simplify::register_simplify_skill();
    batch::register_batch_skill();
    // `:34`: stuck (ant).
    if feature_enabled(FeatureFlag::Kairos) || feature_enabled(FeatureFlag::KairosDream) {
        // `:35-40`: dream, a generated stub in 2.1.88 (SrcRef `STUBS.md`).
    }
    if feature_enabled(FeatureFlag::ReviewArtifact) {
        // `:41-46`: hunter, a generated stub in 2.1.88.
    }
    if feature_enabled(FeatureFlag::AgentTriggers) {
        // `:51-53`: registered unconditionally; its `isEnabled` is the cron
        // tools' gate, asked on every call.
        r#loop::register_loop_skill();
    }
    // `:56-63`: schedule (AGENT_TRIGGERS_REMOTE).
    if feature_enabled(FeatureFlag::BuildingClaudeApps) {
        // `:64-69`.
        claude_api::register_claude_api_skill();
    }
    // `:70-72`: claude-in-chrome (`shouldAutoEnableClaudeInChrome()`).
    if feature_enabled(FeatureFlag::RunSkillGenerator) {
        // `:73-78`: run-skill-generator, a generated stub in 2.1.88.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{Command, find_command, get_commands};
    use crate::skills::bundled_skills::{clear_bundled_skills, get_bundled_skills};
    use crate::types::message::UserContent;
    use crate::utils::test_env::{
        EnvVarGuard, FeatureOverrideGuard, TEST_ENV_LOCK, TempProjectDir,
    };
    use serde_json::Value;

    /// CC 2.1.88's commands and prompts for these skills, Bun's output of
    /// `tests/fixtures/oracles/generators/bs1_bundled_skill_prompts_oracle.mjs`
    /// with the production build's features; without KAIROS_BRIEF, which
    /// Node cannot load, Node and Bun print the same bytes (the script's
    /// header).
    const ORACLE: &str =
        include_str!("../../../tests/fixtures/oracles/bundled-skill-prompts-2.1.88/cases.jsonl");

    fn oracle() -> Vec<Value> {
        ORACLE
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// CC 2.1.88's update-config command and prompts, from
    /// `tests/fixtures/oracles/generators/bs2_update_config_prompt_oracle.mjs`,
    /// with the embedded settings schema replaced by [`SETTINGS_SCHEMA`].
    const UPDATE_CONFIG_ORACLE: &str =
        include_str!("../../../tests/fixtures/oracles/update-config-prompt-2.1.88/cases.jsonl");
    const SETTINGS_SCHEMA: &str = "<<SETTINGS_JSON_SCHEMA>>";

    fn update_config_oracle() -> Vec<Value> {
        UPDATE_CONFIG_ORACLE
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// CC 2.1.88's claude-api command, the first record of
    /// `tests/fixtures/oracles/generators/bs3_claude_api_prompt_oracle.mjs`'s
    /// output; `claude_api.rs` tests the rest.
    const CLAUDE_API_ORACLE: &str =
        include_str!("../../../tests/fixtures/oracles/claude-api-prompt-2.1.88/cases.jsonl");

    fn claude_api_command() -> Value {
        let first = CLAUDE_API_ORACLE.lines().next().unwrap();
        let row: Value = serde_json::from_str(first).unwrap();
        assert!(row.get("command").is_some());
        row
    }

    /// CC 2.1.88's debug command for this build's audience, the first record
    /// of `tests/fixtures/oracles/generators/bs4_debug_prompt_oracle.mjs`'s
    /// output; `debug.rs` tests the rest.
    #[cfg(not(feature = "anthropic_internal"))]
    const DEBUG_ORACLE: &str =
        include_str!("../../../tests/fixtures/oracles/debug-prompt-2.1.88/external.jsonl");
    #[cfg(feature = "anthropic_internal")]
    const DEBUG_ORACLE: &str =
        include_str!("../../../tests/fixtures/oracles/debug-prompt-2.1.88/ant.jsonl");

    fn debug_command() -> Value {
        let first = DEBUG_ORACLE.lines().next().unwrap();
        let row: Value = serde_json::from_str(first).unwrap();
        assert!(row.get("command").is_some());
        row
    }

    /// `/name args`'s single text block.
    fn prompt(command: &Command, args: &str) -> String {
        let blocks = (command.get_prompt_for_command.expect("a prompt command"))(
            command,
            args,
            &crate::tool::ToolUseContext::default(),
        )
        .expect("the prompt");
        match blocks.as_slice() {
            [UserContent::Text(text)] => text.clone(),
            other => panic!("{}: {other:?}", command.name),
        }
    }

    /// CC's keybindings-help text with this port's own defaults in its
    /// actions table (`keybindings.rs` module docs); every row swapped must be
    /// in CC's text.
    fn with_port_defaults(text: &str) -> String {
        let mut text = text.to_string();
        let mut swap = |from: &str, to: &str| {
            assert!(text.contains(from), "{from}");
            text = text.replace(from, to);
        };
        swap(
            "| `app:interrupt` | `ctrl+c` | Global |",
            "| `app:interrupt` | (none) | Global |",
        );
        swap(
            "| `app:exit` | `ctrl+d` | Global |",
            "| `app:exit` | `ctrl+c`, `ctrl+d` | Global |",
        );
        #[cfg(not(feature = "voice_mode"))]
        swap(
            "| `voice:pushToTalk` | `space` | Chat |",
            "| `voice:pushToTalk` | (none) | Unknown |",
        );
        // The oracle ran on macOS; CC's Windows key (`defaultBindings.ts:15`).
        #[cfg(windows)]
        swap(
            "| `chat:imagePaste` | `ctrl+v` | Chat |",
            "| `chat:imagePaste` | `alt+v` | Chat |",
        );
        text
    }

    /// The lines where `actual` and `expected` differ, by position, for a
    /// failure message.
    fn differing_lines(actual: &str, expected: &str) -> Vec<String> {
        let (actual_lines, expected_lines): (Vec<_>, Vec<_>) =
            (actual.split('\n').collect(), expected.split('\n').collect());
        (0..actual_lines.len().max(expected_lines.len()))
            .filter(|&i| actual_lines.get(i) != expected_lines.get(i))
            .map(|i| {
                format!(
                    "line {}: {:?} != {:?}",
                    i + 1,
                    actual_lines.get(i),
                    expected_lines.get(i)
                )
            })
            .collect()
    }

    /// Every prompt case of the oracle from `cwd`, each miss listed; and how
    /// many cases there were, so an oracle without them cannot pass.
    fn prompt_misses(cwd: &str) -> (usize, Vec<String>) {
        let skills = get_bundled_skills();
        let mut missed = Vec::new();
        let oracle = oracle();
        let cases: Vec<_> = oracle
            .iter()
            .filter(|case| case.get("cwd").and_then(Value::as_str) == Some(cwd))
            .collect();
        for case in &cases {
            let (skill, args) = (
                case["skill"].as_str().unwrap(),
                case["args"].as_str().unwrap(),
            );
            let expected = case["text"].as_str().unwrap();
            let expected = if skill == "keybindings-help" {
                with_port_defaults(expected)
            } else {
                expected.to_string()
            };
            let command = find_command(skill, &skills).expect(skill);
            let actual = prompt(command, args);
            if actual != expected {
                missed.push(format!(
                    "{skill} {args:?}: {:#?}",
                    differing_lines(&actual, &expected)
                ));
            }
        }
        (cases.len(), missed)
    }

    /// CC `index.ts:24-79`: the skills register in CC's order, each command
    /// with CC's fields.
    #[test]
    fn bundled_skills_register_in_cc_order_with_cc_fields() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        init_bundled_skills();
        let skills = get_bundled_skills();
        // update-config (`index.ts:25`) ahead of the BS-1 skills, debug
        // (`:28`) right after keybindings-help, claude-api (`:64-69`) after
        // them all.
        let mut oracle: Vec<Value> = update_config_oracle()
            .into_iter()
            .chain(oracle())
            .chain([claude_api_command()])
            .collect();
        let keybindings = oracle
            .iter()
            .position(|row| row["command"]["name"] == "keybindings-help")
            .unwrap();
        oracle.insert(keybindings + 1, debug_command());
        let expected: Vec<&Value> = oracle.iter().filter_map(|row| row.get("command")).collect();
        let names = skills
            .iter()
            .map(|command| command.name.as_ref())
            .collect::<Vec<_>>();

        // The order is one miss among the fields, so a misordered table still
        // has every command's fields checked.
        let mut missed = Vec::new();
        if names
            != expected
                .iter()
                .map(|command| command["name"].as_str().unwrap())
                .collect::<Vec<_>>()
        {
            missed.push(format!("order {names:?}"));
        }
        for expected in &expected {
            let name = expected["name"].as_str().unwrap();
            let Some(command) = find_command(name, &skills) else {
                missed.push(format!("{name} missing"));
                continue;
            };
            let mut check = |ok: bool, field: &str| {
                if !ok {
                    missed.push(format!("{}.{field}", command.name));
                }
            };
            check(
                expected["description"].as_str() == Some(command.description.as_ref()),
                "description",
            );
            check(
                command.aliases.is_empty() && expected["aliases"].is_null(),
                "aliases",
            );
            check(
                command.when_to_use.as_deref() == expected["whenToUse"].as_str(),
                "when_to_use",
            );
            check(
                command.argument_hint.as_deref() == expected["argumentHint"].as_str(),
                "argument_hint",
            );
            check(
                command.allowed_tools
                    == expected["allowedTools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|tool| tool.as_str().unwrap())
                        .collect::<Vec<_>>(),
                "allowed_tools",
            );
            check(
                Value::Bool(command.disable_model_invocation) == expected["disableModelInvocation"],
                "disable_model_invocation",
            );
            check(
                Value::Bool(command.user_invocable) == expected["userInvocable"],
                "user_invocable",
            );
            check(
                Value::Bool(command.is_hidden) == expected["isHidden"],
                "is_hidden",
            );
            check(
                Value::Bool(command.is_enabled.is_some()) == expected["hasIsEnabled"],
                "is_enabled",
            );
        }
        assert!(missed.is_empty(), "{missed:?}");
    }

    /// Each prompt, in a git checkout, is CC's text for the same arguments.
    #[test]
    fn each_prompt_is_cc_s_text() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _project = TempProjectDir::with_files(&[(".git/HEAD", "ref: refs/heads/main\n")]);
        init_bundled_skills();
        let (cases, missed) = prompt_misses("git");
        assert!(missed.is_empty(), "{missed:#?}");
        assert_eq!(cases, 13);
    }

    /// CC `updateConfig.ts:452-472`: each prompt is CC's text for the same
    /// arguments. The full path embeds the settings schema projected with
    /// `{ io: 'input' }`: it must occur exactly once, byte for byte that
    /// projection, before it gives way to the oracle's placeholder — the
    /// projection itself is CC's per
    /// `settings_schema_projects_its_input_side_as_cc_s`.
    #[test]
    fn update_config_prompt_is_cc_s_text() {
        use crate::utils::zod::{Io, ToJsonSchemaParams, to_json_schema};
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _xaa = EnvVarGuard::unset("CLAUDE_CODE_ENABLE_XAA");
        init_bundled_skills();
        let skills = get_bundled_skills();
        let command = find_command("update-config", &skills).expect("update-config");
        let schema = crate::utils::slow_operations::json_stringify(
            &to_json_schema(
                crate::utils::settings::types::settings_schema(),
                Some(ToJsonSchemaParams {
                    io: Io::Input,
                    ..ToJsonSchemaParams::default()
                }),
            ),
            2,
        );
        let oracle = update_config_oracle();
        let mut missed = Vec::new();
        let mut cases = 0;
        for case in oracle.iter().filter(|row| row.get("args").is_some()) {
            cases += 1;
            let args = case["args"].as_str().unwrap();
            let actual = prompt(command, args);
            let pieces: Vec<&str> = actual.split(schema.as_str()).collect();
            if pieces.len() > 2 {
                missed.push(format!("{args:?}: the schema occurs more than once"));
                continue;
            }
            let actual = pieces.join(SETTINGS_SCHEMA);
            let expected = case["text"].as_str().unwrap();
            if actual != expected {
                missed.push(format!(
                    "{args:?}: {:#?}",
                    differing_lines(&actual, expected)
                ));
            }
        }
        assert!(missed.is_empty(), "{missed:#?}");
        assert_eq!(cases, 10);
    }

    /// CC `batch.ts:111-119`: outside a git repository /batch still answers
    /// a missing instruction with its usage, and refuses an instruction.
    #[test]
    fn batch_refuses_outside_a_git_repository() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _project = TempProjectDir::with_files(&[]);
        init_bundled_skills();
        let (cases, missed) = prompt_misses("non-git");
        assert!(missed.is_empty(), "{missed:#?}");
        assert_eq!(cases, 3);
    }

    /// CC `index.ts:47-55`: /loop is registered only under AGENT_TRIGGERS.
    #[test]
    fn loop_is_registered_under_agent_triggers() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let registered = || {
            init_bundled_skills();
            let found = find_command("loop", &get_bundled_skills()).is_some();
            clear_bundled_skills();
            found
        };
        assert!(registered());
        let _off = FeatureOverrideGuard::set(FeatureFlag::AgentTriggers, false);
        assert!(!registered());
    }

    /// CC `index.ts:64-69`: /claude-api is registered only under
    /// BUILDING_CLAUDE_APPS.
    #[test]
    fn claude_api_is_registered_under_building_claude_apps() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let registered = || {
            init_bundled_skills();
            let found = find_command("claude-api", &get_bundled_skills()).is_some();
            clear_bundled_skills();
            found
        };
        assert!(registered());
        let _off = FeatureOverrideGuard::set(FeatureFlag::BuildingClaudeApps, false);
        assert!(!registered());
    }

    /// CC `loop.ts:83`, `keybindings.ts:299`: their `isEnabled` is asked on
    /// every `getCommands` — /loop's is the cron tools' gate
    /// (`isKairosCronEnabled`), keybindings-help's the customization release.
    #[test]
    fn loop_and_keybindings_help_are_enabled_per_call() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let project = TempProjectDir::with_files(&[]);
        let _cron = EnvVarGuard::unset("CLAUDE_CODE_DISABLE_CRON");
        init_bundled_skills();
        crate::commands::clear_commands_cache();
        let listed = |name: &str| find_command(name, &get_commands(project.path())).is_some();
        assert!(listed("loop") && listed("keybindings-help"));
        {
            let _off = FeatureOverrideGuard::set(FeatureFlag::KairosCron, false);
            assert!(!listed("loop"));
        }
        {
            let _off = EnvVarGuard::set("CLAUDE_CODE_DISABLE_CRON", "1");
            assert!(!listed("loop"));
        }
        assert!(listed("loop"));
        let _off = FeatureOverrideGuard::set(FeatureFlag::KeybindingCustomization, false);
        assert!(!listed("keybindings-help"));
    }
}
