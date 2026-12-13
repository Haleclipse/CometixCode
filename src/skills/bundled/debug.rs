//! Maps to: CC `skills/bundled/debug.ts`: `debug`, which turns debug
//! logging on for the session and hands the model the log's tail, the
//! user's issue and where the settings live. The user has to ask for it: the
//! model cannot invoke it.

use std::path::Path;

use crate::skills::bundled_skills::{BundledSkillDefinition, register_bundled_skill};
use crate::types::message::UserContent;
use crate::utils::build_profile::{InternalCapability, has_internal_capability};
use crate::utils::settings::SettingSource;

const DEFAULT_DEBUG_LINES_READ: usize = 20;
const TAIL_READ_BYTES: u64 = 64 * 1024;

/// Maps to: CC `registerDebugSkill` (`:12-24`).
pub fn register_debug_skill() {
    register_bundled_skill(BundledSkillDefinition {
        allowed_tools: &["Read", "Grep", "Glob"],
        argument_hint: Some("[issue description]"),
        // disableModelInvocation so that the user has to explicitly request it in
        // interactive mode and so the description does not take up context.
        disable_model_invocation: true,
        user_invocable: true,
        ..BundledSkillDefinition::new(
            "debug",
            if has_internal_capability(InternalCapability::Commands) {
                "Debug your current Claude Code session by reading the session debug log. Includes all event logging"
            } else {
                "Enable debug logging for this session and help diagnose issues"
            },
            get_prompt_for_command,
        )
    });
}

/// A failed step of the tail read: the error and the call it came from, as
/// Node names it in the error's message.
struct TailError {
    error: std::io::Error,
    syscall: &'static str,
}

/// CC `:32-52`: the log's size and its last [`DEFAULT_DEBUG_LINES_READ`]
/// lines, read from at most the final [`TAIL_READ_BYTES`] — `stat`, `open`,
/// one positioned `read`, decoded as UTF-8 (a tail that starts inside a
/// character decodes its stray bytes to U+FFFD, as Node's decoder does).
/// Node's `FileHandle.read` answers a zero-length read without a `read`
/// call, so an empty file reads nothing here either. CC awaits the close in
/// a `finally`, where a failing close replaces the outcome — a read that
/// succeeded included — with its own error; the file is closed on drop here,
/// and a close error is not reported.
fn read_tail(path: &Path) -> Result<(u64, String), TailError> {
    let size = std::fs::metadata(path)
        .map_err(|error| TailError {
            error,
            syscall: "stat",
        })?
        .len();
    let read_size = size.min(TAIL_READ_BYTES);
    let start_offset = size - read_size;
    let file = std::fs::File::open(path).map_err(|error| TailError {
        error,
        syscall: "open",
    })?;
    let mut buffer = vec![0; read_size as usize];
    let bytes_read = if buffer.is_empty() {
        0
    } else {
        read_at(&file, &mut buffer, start_offset).map_err(|error| TailError {
            error,
            syscall: "read",
        })?
    };
    let text = String::from_utf8_lossy(&buffer[..bytes_read]);
    let lines: Vec<&str> = text.split('\n').collect();
    let tail = lines[lines.len().saturating_sub(DEFAULT_DEBUG_LINES_READ)..].join("\n");
    Ok((size, tail))
}

/// One positioned read, as Node's `fd.read({ position })`.
fn read_at(file: &std::fs::File, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
    #[cfg(unix)]
    {
        std::os::unix::fs::FileExt::read_at(file, buffer, offset)
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::FileExt::seek_read(file, buffer, offset)
    }
}

/// CC `getSettingsFilePathForSource(source)` interpolated into a template
/// string: `undefined` when there is none.
fn settings_path(source: SettingSource) -> String {
    crate::utils::settings::get_settings_file_path_for_source(source).map_or_else(
        || "undefined".to_string(),
        |path| path.display().to_string(),
    )
}

/// CC `:25-101`.
fn get_prompt_for_command(
    args: &str,
    _context: &crate::tool::ToolUseContext,
) -> anyhow::Result<Vec<UserContent>> {
    // Non-ants don't write debug logs by default — turn logging on now so
    // subsequent activity in this session is captured.
    let was_already_logging = crate::utils::debug::enable_debug_logging();
    let debug_log_path = crate::utils::debug::get_debug_log_path();
    let path = debug_log_path.display();

    // Tail the log without reading the whole thing - debug logs grow
    // unbounded in long sessions and reading them in full spikes RSS.
    let log_info = match read_tail(&debug_log_path) {
        Ok((size, tail)) => format!(
            "Log size: {}\n\n### Last {DEFAULT_DEBUG_LINES_READ} lines\n\n```\n{tail}\n```",
            crate::utils::format::format_file_size(size)
        ),
        Err(TailError { error, .. })
            if crate::utils::errors::io_errno_code(&error) == Some("ENOENT") =>
        {
            "No debug log exists yet — logging was just enabled.".to_string()
        }
        Err(TailError { error, syscall }) => {
            // Node names the path in a path call's message, not in a read
            // on a descriptor.
            let message = crate::utils::errors::format_native_file_error(
                &error,
                syscall,
                (syscall != "read").then_some(debug_log_path.as_path()),
            );
            format!("Failed to read last {DEFAULT_DEBUG_LINES_READ} lines of debug log: {message}")
        }
    };

    let just_enabled_section = if was_already_logging {
        String::new()
    } else {
        format!(
            "
## Debug Logging Just Enabled

Debug logging was OFF for this session until now. Nothing prior to this /debug invocation was captured.

Tell the user that debug logging is now active at `{path}`, ask them to reproduce the issue, then re-read the log. If they can't reproduce, they can also restart with `claude --debug` to capture logs from startup.
"
        )
    };

    let issue = if args.is_empty() {
        "The user did not describe a specific issue. Read the debug log and summarize any errors, warnings, or notable issues."
    } else {
        args
    };
    let guide_agent_type =
        crate::tools::agent_tool::built_in::claude_code_guide_agent::CLAUDE_CODE_GUIDE_AGENT_TYPE;
    let prompt = format!(
        "# Debug Skill

Help the user debug an issue they're encountering in this current Claude Code session.
{just_enabled_section}
## Session Debug Log

The debug log for the current session is at: `{path}`

{log_info}

For additional context, grep for [ERROR] and [WARN] lines across the full file.

## Issue Description

{issue}

## Settings

Remember that settings are in:
* user - {}
* project - {}
* local - {}

## Instructions

1. Review the user's issue description
2. The last {DEFAULT_DEBUG_LINES_READ} lines show the debug file format. Look for [ERROR] and [WARN] entries, stack traces, and failure patterns across the file
3. Consider launching the {guide_agent_type} subagent to understand the relevant Claude Code features
4. Explain what you found in plain language
5. Suggest concrete fixes or next steps
",
        settings_path(SettingSource::User),
        settings_path(SettingSource::Project),
        settings_path(SettingSource::Local),
    );
    Ok(vec![UserContent::Text(prompt.into())])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::build_profile::BuildAudience;
    use crate::utils::test_env::{
        AudienceOverrideGuard, EnvVarGuard, TEST_ENV_LOCK, TempProjectDir, audience_tests,
    };
    use serde_json::Value;

    /// CC 2.1.88's debug command and prompts for the external audience, from
    /// `tests/fixtures/oracles/generators/bs4_debug_prompt_oracle.mjs`; its
    /// header gives the records and the runtimes that print the same bytes.
    const ORACLE_EXTERNAL: &str =
        include_str!("../../../tests/fixtures/oracles/debug-prompt-2.1.88/external.jsonl");
    /// The same for the internal audience.
    const ORACLE_INTERNAL: &str =
        include_str!("../../../tests/fixtures/oracles/debug-prompt-2.1.88/ant.jsonl");

    /// The oracle's records for `audience`, the command first.
    fn oracle(audience: BuildAudience) -> Vec<Value> {
        let oracle = if audience.is_internal() {
            ORACLE_INTERNAL
        } else {
            ORACLE_EXTERNAL
        };
        oracle
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// A recipe's file content, built as the generator builds it.
    fn content(recipe: &Value) -> String {
        let fill = recipe["fill"].as_str().unwrap();
        let width = recipe["width"].as_u64().unwrap() as usize;
        let eol = recipe["eol"].as_str().unwrap();
        let lines: Vec<String> = (1..=recipe["lines"].as_u64().unwrap())
            .map(|i| format!("{i} {}", fill.repeat(width)))
            .collect();
        let mut text = lines.join(eol);
        if recipe["trailing"].as_bool().unwrap() {
            text.push_str(eol);
        }
        text
    }

    /// The lines where `actual` and `expected` differ, by position.
    fn differing_lines(actual: &str, expected: &str) -> Vec<String> {
        let (actual_lines, expected_lines): (Vec<_>, Vec<_>) =
            (actual.split('\n').collect(), expected.split('\n').collect());
        (0..actual_lines.len().max(expected_lines.len()))
            .filter(|&i| actual_lines.get(i) != expected_lines.get(i))
            .map(|i| {
                format!(
                    "line {}: {:?} != {:?}",
                    i + 1,
                    actual_lines
                        .get(i)
                        .map(|line| line.chars().take(120).collect::<String>()),
                    expected_lines
                        .get(i)
                        .map(|line| line.chars().take(120).collect::<String>())
                )
            })
            .collect()
    }

    audience_tests!(#[cfg(unix)] #[test] fn each_call_is_cc_s_prompt);

    /// CC `:25-101`, call after call in one session, as the generator runs
    /// them: the first turns logging on and, for the external audience,
    /// says so; then the log's tail — empty, short, long, CRLF, past 64KB,
    /// starting inside a character — and each way reading it fails; an
    /// empty `CLAUDE_CODE_DEBUG_LOGS_DIR`, taken as the path; the issue
    /// text; and the user settings file in cowork mode. The calls go through
    /// the registered command.
    ///
    /// The oracle's paths are POSIX; on Windows CC joins with `\`
    /// (`docs/WINDOWS_TEST_CHECKLIST.md` W41).
    #[cfg(unix)]
    fn each_call_is_cc_s_prompt(audience: BuildAudience) {
        let _audience = AudienceOverrideGuard::set(audience);
        use std::os::unix::fs::PermissionsExt as _;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _env = [
            "DEBUG",
            "DEBUG_SDK",
            "CLAUDE_CODE_DEBUG",
            "CLAUDE_CODE_DEBUG_LOGS_DIR",
            "CLAUDE_CODE_USE_COWORK_PLUGINS",
        ]
        .map(EnvVarGuard::unset);
        let project = TempProjectDir::with_files(&[]);
        let base = project.path().join("tmp");
        std::fs::create_dir_all(base.join("logs")).unwrap();
        let config = crate::utils::env_utils::get_claude_config_home_dir();
        let session = crate::bootstrap::state::get_session_id().to_string();
        // Root opens a mode-000 file.
        let unreadable_applies = unsafe { libc::geteuid() } != 0;

        register_debug_skill();
        let skills = crate::skills::bundled_skills::get_bundled_skills();
        let command = crate::commands::find_command("debug", &skills).expect("debug");
        let oracle = oracle(audience);
        let mut missed = Vec::new();
        let mut cases = 0;
        let mut skipped = 0;
        assert!(!crate::utils::debug::is_debug_mode());
        for row in oracle.iter().filter(|row| row.get("case").is_some()) {
            let case = row["case"].as_str().unwrap();
            if case == "unreadable" && !unreadable_applies {
                skipped += 1;
                continue;
            }
            let path = row["logs"]
                .as_str()
                .filter(|logs| !logs.is_empty())
                .map(|logs| base.join(logs));
            let setup = &row["setup"];
            if setup["dir"] == true {
                std::fs::create_dir(path.as_ref().unwrap()).unwrap();
                // A filesystem whose empty directory has size 0 (btrfs) is
                // never read, by CC either: the oracle's EISDIR is the read's.
                if std::fs::metadata(path.as_ref().unwrap()).unwrap().len() == 0 {
                    skipped += 1;
                    continue;
                }
            }
            cases += 1;
            if let Some(recipe) = setup.get("file") {
                std::fs::write(path.as_ref().unwrap(), content(recipe)).unwrap();
                if recipe["mode"] == 0 {
                    std::fs::set_permissions(
                        path.as_ref().unwrap(),
                        std::fs::Permissions::from_mode(0o000),
                    )
                    .unwrap();
                }
            }
            if let Some(recipe) = setup.get("under_file") {
                std::fs::write(path.as_ref().unwrap().parent().unwrap(), content(recipe)).unwrap();
            }
            let _logs = match row["logs"].as_str() {
                None => EnvVarGuard::unset("CLAUDE_CODE_DEBUG_LOGS_DIR"),
                Some(_) => EnvVarGuard::set(
                    "CLAUDE_CODE_DEBUG_LOGS_DIR",
                    path.as_ref()
                        .map(|path| path.display().to_string())
                        .unwrap_or_default(),
                ),
            };
            let _cowork = (row["cowork"] == true)
                .then(|| EnvVarGuard::set("CLAUDE_CODE_USE_COWORK_PLUGINS", "1"));
            let blocks = (command.get_prompt_for_command.expect("a prompt command"))(
                command,
                row["args"].as_str().unwrap(),
                &crate::tool::ToolUseContext::default(),
            )
            .unwrap();
            if setup.get("file").is_some_and(|recipe| recipe["mode"] == 0) {
                std::fs::set_permissions(
                    path.as_ref().unwrap(),
                    std::fs::Permissions::from_mode(0o600),
                )
                .unwrap();
            }
            let [UserContent::Text(actual)] = blocks.as_slice() else {
                panic!("{case}: {blocks:?}");
            };
            let expected = row["text"]
                .as_str()
                .unwrap()
                .replace("<CONFIG>", &config.display().to_string())
                .replace("<TMP>", &base.display().to_string())
                .replace("<CWD>", &project.path().display().to_string())
                .replace("<SESSION>", &session)
                // The registered `.log` deviation (`utils/debug.rs` module docs).
                .replace(&format!("{session}.txt"), &format!("{session}.log"));
            if *actual != expected {
                missed.push(format!("{case}: {:#?}", differing_lines(actual, &expected)));
            }
            // The first call left logging on, as later calls' prompts rely on.
            assert!(crate::utils::debug::is_debug_mode(), "{case}");
        }
        assert!(missed.is_empty(), "{missed:#?}");
        assert_eq!(cases + skipped, 15);
        assert!(cases >= 13, "{cases}");
    }

    /// CC 2.1.88's first call in a session launched with `DEBUG=1`, from the
    /// generator's `external launched-with-debug` run: logging is on already,
    /// so the prompt has no "just enabled" section. The prompt does not
    /// depend on the audience.
    const LAUNCHED_WITH_DEBUG: &str = include_str!(
        "../../../tests/fixtures/oracles/debug-prompt-2.1.88/external-launched-with-debug.jsonl"
    );

    /// CC `:28`, `:59-67`, `utils/debug.ts:44-57`: a session launched with
    /// debug on is not told logging was just enabled.
    #[cfg(unix)]
    #[test]
    fn a_session_launched_with_debug_is_not_told_logging_was_just_enabled() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _env = [
            "DEBUG_SDK",
            "CLAUDE_CODE_DEBUG",
            "CLAUDE_CODE_DEBUG_LOGS_DIR",
            "CLAUDE_CODE_USE_COWORK_PLUGINS",
        ]
        .map(EnvVarGuard::unset);
        // Before anything reads the launch's switches.
        let _debug = EnvVarGuard::set("DEBUG", "1");
        assert!(crate::utils::debug::is_debug_mode());
        let project = TempProjectDir::with_files(&[]);
        let config = crate::utils::env_utils::get_claude_config_home_dir();
        let session = crate::bootstrap::state::get_session_id();
        let row: Value = serde_json::from_str(LAUNCHED_WITH_DEBUG.lines().nth(1).unwrap()).unwrap();
        assert_eq!(row["case"], "default");
        register_debug_skill();
        let skills = crate::skills::bundled_skills::get_bundled_skills();
        let command = crate::commands::find_command("debug", &skills).expect("debug");
        let blocks = (command.get_prompt_for_command.expect("a prompt command"))(
            command,
            "",
            &crate::tool::ToolUseContext::default(),
        )
        .unwrap();
        let [UserContent::Text(actual)] = blocks.as_slice() else {
            panic!("{blocks:?}");
        };
        let expected = row["text"]
            .as_str()
            .unwrap()
            .replace("<CONFIG>", &config.display().to_string())
            .replace("<CWD>", &project.path().display().to_string())
            .replace("<SESSION>", &session)
            .replace(&format!("{session}.txt"), &format!("{session}.log"));
        assert!(
            *actual == expected,
            "{:#?}",
            differing_lines(actual, &expected)
        );
    }
}
