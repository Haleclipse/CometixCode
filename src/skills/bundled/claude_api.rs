//! Maps to: CC `skills/bundled/claudeApi.ts`: `claude-api`, the Claude API
//! and Anthropic SDK reference. Its prompt is SKILL.md's text with the docs of
//! the project's language (or, when none is detected, every doc) inlined in
//! `<doc>` tags; the content is [`super::claude_api_content`].

use std::sync::LazyLock;

use regex::Regex;

use super::claude_api_content::{SKILL_FILES, SKILL_MODEL_VARS, SKILL_PROMPT};
use crate::skills::bundled_skills::{BundledSkillDefinition, register_bundled_skill};
use crate::types::message::UserContent;
use crate::utils::string_utils::JsTrim as _;

/// Maps to: CC `DetectedLanguage` (`:9-17`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetectedLanguage {
    Python,
    Typescript,
    Java,
    Go,
    Ruby,
    Csharp,
    Php,
    Curl,
}

impl DetectedLanguage {
    fn as_str(self) -> &'static str {
        match self {
            Self::Python => "python",
            Self::Typescript => "typescript",
            Self::Java => "java",
            Self::Go => "go",
            Self::Ruby => "ruby",
            Self::Csharp => "csharp",
            Self::Php => "php",
            Self::Curl => "curl",
        }
    }
}

/// Maps to: CC `LANGUAGE_INDICATORS` (`:19-28`), in its key order, which is
/// the order `detectLanguage` tries them.
const LANGUAGE_INDICATORS: &[(DetectedLanguage, &[&str])] = &[
    (
        DetectedLanguage::Python,
        &[
            ".py",
            "requirements.txt",
            "pyproject.toml",
            "setup.py",
            "Pipfile",
        ],
    ),
    (
        DetectedLanguage::Typescript,
        &[".ts", ".tsx", "tsconfig.json", "package.json"],
    ),
    (
        DetectedLanguage::Java,
        &[".java", "pom.xml", "build.gradle"],
    ),
    (DetectedLanguage::Go, &[".go", "go.mod"]),
    (DetectedLanguage::Ruby, &[".rb", "Gemfile"]),
    (DetectedLanguage::Csharp, &[".cs", ".csproj"]),
    (DetectedLanguage::Php, &[".php", "composer.json"]),
    (DetectedLanguage::Curl, &[]),
];

/// Maps to: CC `detectLanguage` (`:30-53`): the first language, in
/// [`LANGUAGE_INDICATORS`] order, one of whose indicators names an entry of
/// the cwd — a leading-dot indicator as the entry's suffix, any other as the
/// whole name. A cwd that cannot be listed detects nothing. CC reads it with
/// `fs/promises`' `readdir`, which fails as a whole, so an entry that cannot
/// be read fails the listing here too.
fn detect_language() -> Option<DetectedLanguage> {
    let cwd = crate::utils::cwd::get_cwd();
    // Node decodes each name as UTF-8, invalid bytes as U+FFFD.
    let entries: Vec<String> = std::fs::read_dir(cwd)
        .and_then(|dir| {
            dir.map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
                .collect()
        })
        .ok()?;

    for &(lang, indicators) in LANGUAGE_INDICATORS {
        if indicators.is_empty() {
            continue;
        }
        for indicator in indicators {
            if indicator.starts_with('.') {
                if entries.iter().any(|e| e.ends_with(indicator)) {
                    return Some(lang);
                }
            } else if entries.iter().any(|e| e == indicator) {
                return Some(lang);
            }
        }
    }
    None
}

/// Maps to: CC `getFilesForLanguage` (`:55-62`): the language's docs and the
/// shared ones.
fn get_files_for_language(lang: DetectedLanguage) -> Vec<&'static str> {
    let prefix = format!("{}/", lang.as_str());
    SKILL_FILES
        .iter()
        .map(|&(path, _)| path)
        .filter(|path| path.starts_with(&prefix) || path.starts_with("shared/"))
        .collect()
}

/// CC `:70`, `/<!--[\s\S]*?-->\n?/g`.
static HTML_COMMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<!--[\s\S]*?-->\n?").expect("valid regex"));

/// CC `:74`, `/\{\{(\w+)\}\}/g`: JS `\w` without the `u` flag is ASCII only.
static MODEL_VAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{([0-9A-Za-z_]+)\}\}").expect("valid regex"));

/// Maps to: CC `processContent` (`:64-79`): HTML comments stripped until none
/// is left, then each `{{KEY}}` of [`SKILL_MODEL_VARS`] replaced by its value
/// and any other kept as written. CC looks the key up on a plain object, so a
/// key naming an inherited property would be replaced by it —
/// `{{constructor}}` by the `Object` function's source text; the content
/// holds only the keys above, and no other text reaches here.
fn process_content(md: &str) -> String {
    // Strip HTML comments. Loop to handle nested comments.
    let mut out = md.to_string();
    loop {
        let next = HTML_COMMENT.replace_all(&out, "").into_owned();
        if next == out {
            break;
        }
        out = next;
    }

    MODEL_VAR
        .replace_all(&out, |caps: &regex::Captures<'_>| {
            SKILL_MODEL_VARS
                .iter()
                .find(|&&(key, _)| key == &caps[1])
                .map_or_else(|| caps[0].to_string(), |&(_, value)| value.to_string())
        })
        .into_owned()
}

/// Maps to: CC `buildInlineReference` (`:81-94`): each doc, in path order,
/// processed and trimmed inside a `<doc path>` tag. CC's `sort()` compares
/// UTF-16 code units; the paths are ASCII, where that is byte order.
fn build_inline_reference(mut file_paths: Vec<&str>) -> String {
    let mut sections = Vec::new();
    file_paths.sort();
    for file_path in file_paths {
        let Some(&(_, md)) = SKILL_FILES.iter().find(|&&(path, _)| path == file_path) else {
            continue;
        };
        if md.is_empty() {
            continue;
        }
        sections.push(format!(
            "<doc path=\"{file_path}\">\n{}\n</doc>",
            process_content(md).js_trim()
        ));
    }
    sections.join("\n\n")
}

/// Maps to: CC `INLINE_READING_GUIDE` (`:96-130`).
const INLINE_READING_GUIDE: &str = r#"## Reference Documentation

The relevant documentation for your detected language is included below in `<doc>` tags. Each tag has a `path` attribute showing its original file path. Use this to find the right section:

### Quick Task Reference

**Single text classification/summarization/extraction/Q&A:**
→ Refer to `{lang}/claude-api/README.md`

**Chat UI or real-time response display:**
→ Refer to `{lang}/claude-api/README.md` + `{lang}/claude-api/streaming.md`

**Long-running conversations (may exceed context window):**
→ Refer to `{lang}/claude-api/README.md` — see Compaction section

**Prompt caching / optimize caching / "why is my cache hit rate low":**
→ Refer to `shared/prompt-caching.md` + `{lang}/claude-api/README.md` (Prompt Caching section)

**Function calling / tool use / agents:**
→ Refer to `{lang}/claude-api/README.md` + `shared/tool-use-concepts.md` + `{lang}/claude-api/tool-use.md`

**Batch processing (non-latency-sensitive):**
→ Refer to `{lang}/claude-api/README.md` + `{lang}/claude-api/batches.md`

**File uploads across multiple requests:**
→ Refer to `{lang}/claude-api/README.md` + `{lang}/claude-api/files-api.md`

**Agent with built-in tools (file/web/terminal) (Python & TypeScript only):**
→ Refer to `{lang}/agent-sdk/README.md` + `{lang}/agent-sdk/patterns.md`

**Error handling:**
→ Refer to `shared/error-codes.md`

**Latest docs via WebFetch:**
→ Refer to `shared/live-sources.md` for URLs"#;

/// Maps to: CC `buildPrompt` (`:132-178`).
fn build_prompt(lang: Option<DetectedLanguage>, args: &str) -> String {
    // Take the SKILL.md content up to the "Reading Guide" section
    let clean_prompt = process_content(SKILL_PROMPT);
    let base_prompt = match clean_prompt.find("## Reading Guide") {
        Some(reading_guide_idx) => clean_prompt[..reading_guide_idx].js_trim_end(),
        None => clean_prompt.as_str(),
    };

    let mut parts: Vec<String> = vec![base_prompt.to_string()];

    if let Some(lang) = lang {
        let file_paths = get_files_for_language(lang);
        let reading_guide = INLINE_READING_GUIDE.replace("{lang}", lang.as_str());
        parts.push(reading_guide);
        parts.push(format!(
            "---\n\n## Included Documentation\n\n{}",
            build_inline_reference(file_paths)
        ));
    } else {
        // No language detected — include all docs and let the model ask
        parts.push(INLINE_READING_GUIDE.replace("{lang}", "unknown"));
        parts.push(
            "No project language was auto-detected. Ask the user which language they are using, then refer to the matching docs below."
                .to_string(),
        );
        parts.push(format!(
            "---\n\n## Included Documentation\n\n{}",
            build_inline_reference(SKILL_FILES.iter().map(|&(path, _)| path).collect())
        ));
    }

    // Preserve the "When to Use WebFetch" and "Common Pitfalls" sections
    if let Some(web_fetch_idx) = clean_prompt.find("## When to Use WebFetch") {
        parts.push(clean_prompt[web_fetch_idx..].js_trim_end().to_string());
    }

    if !args.is_empty() {
        parts.push(format!("## User Request\n\n{args}"));
    }

    parts.join("\n\n")
}

/// Maps to: CC `registerClaudeApiSkill` (`:180-196`).
pub fn register_claude_api_skill() {
    register_bundled_skill(BundledSkillDefinition {
        allowed_tools: &["Read", "Grep", "Glob", "WebFetch"],
        user_invocable: true,
        ..BundledSkillDefinition::new(
            "claude-api",
            concat!(
                "Build apps with the Claude API or Anthropic SDK.\n",
                "TRIGGER when: code imports `anthropic`/`@anthropic-ai/sdk`/`claude_agent_sdk`, or user asks to use Claude API, Anthropic SDKs, or Agent SDK.\n",
                "DO NOT TRIGGER when: code imports `openai`/other AI SDK, general programming, or ML/data-science tasks.",
            ),
            get_prompt_for_command,
        )
    });
}

/// CC `:189-194`: the content (lazily imported in CC, embedded here), the
/// cwd's language, and the prompt built from both.
fn get_prompt_for_command(
    args: &str,
    _context: &crate::tool::ToolUseContext,
) -> anyhow::Result<Vec<UserContent>> {
    let lang = detect_language();
    let prompt = build_prompt(lang, args);
    Ok(vec![UserContent::Text(prompt.into())])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{PinnedProjectDir, TEST_ENV_LOCK, TempProjectDir};
    use serde_json::{Map, Value};
    use std::path::{Path, PathBuf};

    /// CC 2.1.88's claude-api command, prompts and `processContent`, from
    /// `tests/fixtures/oracles/generators/bs3_claude_api_prompt_oracle.mjs`;
    /// its header gives the records and the runtimes that print the same
    /// bytes.
    const ORACLE: &str =
        include_str!("../../../tests/fixtures/oracles/claude-api-prompt-2.1.88/cases.jsonl");

    fn oracle() -> Vec<Value> {
        ORACLE
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn blocks(oracle: &[Value]) -> &Map<String, Value> {
        oracle
            .iter()
            .find_map(|row| row.get("blocks"))
            .and_then(Value::as_object)
            .expect("the blocks record")
    }

    /// A prompt record's text with its blocks put back.
    fn expand(text: &str, blocks: &Map<String, Value>) -> String {
        static PLACEHOLDER: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"<<(HEAD|TAIL|DOC [^>]+)>>").unwrap());
        PLACEHOLDER
            .replace_all(text, |caps: &regex::Captures<'_>| {
                blocks
                    .get(&caps[1])
                    .and_then(Value::as_str)
                    .unwrap_or_else(|| panic!("no block {}", &caps[1]))
                    .to_string()
            })
            .into_owned()
    }

    fn strings(value: &Value) -> Vec<&str> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry.as_str().unwrap())
            .collect()
    }

    /// The case's cwd, made as the generator makes it: `kind` `dir` holds
    /// `entries` (a trailing `/` makes a directory), `missing` is absent,
    /// `file` is a file, `unreadable` a mode-000 `dir`.
    fn cwd_for(base: &Path, case: usize, kind: &str, entries: &[&str]) -> PathBuf {
        let cwd = base.join(format!("case-{case}"));
        match kind {
            "missing" => {}
            "file" => std::fs::write(&cwd, "").unwrap(),
            "dir" | "unreadable" => {
                std::fs::create_dir(&cwd).unwrap();
                for entry in entries {
                    match entry.strip_suffix('/') {
                        Some(dir) => std::fs::create_dir(cwd.join(dir)).unwrap(),
                        None => std::fs::write(cwd.join(entry), "").unwrap(),
                    }
                }
                #[cfg(unix)]
                if kind == "unreadable" {
                    use std::os::unix::fs::PermissionsExt as _;
                    std::fs::set_permissions(&cwd, std::fs::Permissions::from_mode(0o000)).unwrap();
                }
            }
            other => panic!("kind {other}"),
        }
        cwd
    }

    /// The skill's prompt from wherever the cwd is.
    fn prompt(args: &str) -> String {
        let blocks = get_prompt_for_command(args, &crate::tool::ToolUseContext::default()).unwrap();
        match blocks.as_slice() {
            [UserContent::Text(text)] => text.text.clone(),
            other => panic!("{other:?}"),
        }
    }

    /// The skill's prompt with the cwd at `cwd`.
    fn prompt_in(cwd: &Path, args: &str) -> String {
        let _cwd = PinnedProjectDir::at(cwd);
        prompt(args)
    }

    /// The oracle's prompt for `lang` with no arguments, expanded.
    fn prompt_of(oracle: &[Value], lang: &Value) -> String {
        let row = oracle
            .iter()
            .find(|row| row.get("text").is_some() && row["lang"] == *lang && row["args"] == "")
            .unwrap_or_else(|| panic!("no {lang} prompt"));
        expand(row["text"].as_str().unwrap(), blocks(oracle))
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
                    actual_lines.get(i),
                    expected_lines.get(i)
                )
            })
            .collect()
    }

    /// CC `:132-178`: each language's prompt — its docs and the shared ones —
    /// and the no-language prompt with every doc, with and without
    /// arguments, byte for byte.
    #[test]
    fn each_prompt_is_cc_s_text() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let base = TempProjectDir::with_files(&[]);
        let oracle = oracle();
        let blocks = blocks(&oracle);
        let mut missed = Vec::new();
        let mut cases = 0;
        for (case, row) in oracle
            .iter()
            .filter(|row| row.get("text").is_some())
            .enumerate()
        {
            cases += 1;
            let args = row["args"].as_str().unwrap();
            let cwd = cwd_for(base.path(), case, "dir", &strings(&row["entries"]));
            let actual = prompt_in(&cwd, args);
            let expected = expand(row["text"].as_str().unwrap(), blocks);
            if actual != expected {
                missed.push(format!(
                    "{} {args:?}: {:#?}",
                    row["lang"],
                    differing_lines(&actual, &expected)
                ));
            }
        }
        assert!(missed.is_empty(), "{missed:#?}");
        assert_eq!(cases, 11);
    }

    /// CC `detectLanguage` (`:30-53`): the language order beats the listing
    /// order, each language against the next; a leading-dot indicator
    /// matches a suffix (not a substring), directories included, and any
    /// other the whole name (not a suffix), case-sensitively; curl is never
    /// detected; a cwd that cannot be listed detects nothing. Each cwd gets,
    /// byte for byte, the prompt of the language CC detected there.
    #[test]
    fn each_cwd_gets_the_prompt_cc_detects() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let base = TempProjectDir::with_files(&[]);
        let oracle = oracle();
        // Root reads a mode-000 directory.
        #[cfg(unix)]
        let unreadable_applies = unsafe { libc::geteuid() } != 0;
        #[cfg(not(unix))]
        let unreadable_applies = false;
        let mut missed = Vec::new();
        let mut cases = 0;
        for (case, row) in oracle
            .iter()
            .filter(|row| row.get("kind").is_some())
            .enumerate()
        {
            let kind = row["kind"].as_str().unwrap();
            if kind == "unreadable" && !unreadable_applies {
                continue;
            }
            cases += 1;
            let entries = strings(&row["entries"]);
            let cwd = cwd_for(base.path(), case, kind, &entries);
            let actual = prompt_in(&cwd, "");
            #[cfg(unix)]
            if kind == "unreadable" {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&cwd, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
            if actual != prompt_of(&oracle, &row["lang"]) {
                missed.push(format!(
                    "{kind} {entries:?}: not the {} prompt",
                    row["lang"]
                ));
            }
        }
        assert!(missed.is_empty(), "{missed:#?}");
        assert_eq!(cases, if unreadable_applies { 33 } else { 32 });
    }

    /// CC `getCwd()` (`utils/cwd.ts:16-32`): the language comes from the
    /// agent's override if any, else the cwd state — not the original cwd
    /// or the project root, which a `cd` in Bash leaves where they were.
    #[test]
    fn the_cwd_is_the_override_else_the_cwd_state() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let base = TempProjectDir::with_files(&[]);
        let oracle = oracle();
        let launched = cwd_for(base.path(), 0, "dir", &["package.json"]);
        let moved = cwd_for(base.path(), 1, "dir", &["main.py"]);
        let overridden = cwd_for(base.path(), 2, "dir", &["go.mod"]);
        let _project = PinnedProjectDir::at(&launched);
        crate::bootstrap::state::set_cwd_state(&moved);
        assert!(prompt("") == prompt_of(&oracle, &Value::from("python")));
        let in_agent = futures::executor::block_on(crate::utils::cwd::run_with_cwd_override(
            overridden,
            async { prompt("") },
        ));
        assert!(in_agent == prompt_of(&oracle, &Value::from("go")));
    }

    /// CC `registerClaudeApiSkill` (`:180-196`) through the registry
    /// (`bundledSkills.ts`): the command the table holds answers with the
    /// skill's own prompt — no reference files extracted, so no base
    /// directory ahead of it.
    #[test]
    fn the_registered_command_answers_with_the_prompt() {
        use crate::commands::find_command;
        use crate::skills::bundled_skills::get_bundled_skills;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _base = TempProjectDir::with_files(&[]);
        let oracle = oracle();
        register_claude_api_skill();
        let skills = get_bundled_skills();
        let command = find_command("claude-api", &skills).expect("claude-api");
        let blocks = (command.get_prompt_for_command.expect("a prompt command"))(
            command,
            "",
            &crate::tool::ToolUseContext::default(),
        )
        .unwrap();
        let [UserContent::Text(text)] = blocks.as_slice() else {
            panic!("{blocks:?}");
        };
        assert!(*text == prompt_of(&oracle, &Value::Null));
    }

    /// CC `processContent` (`:64-79`), trimmed as `buildInlineReference`
    /// trims it: comments stripped until none is left — before the
    /// placeholders, so a comment can join one — and only ASCII-word keys of
    /// the model variables replaced.
    #[test]
    fn process_content_is_cc_s() {
        let mut missed = Vec::new();
        let mut cases = 0;
        for row in oracle().iter().filter(|row| row.get("probe").is_some()) {
            cases += 1;
            let probe = row["probe"].as_str().unwrap();
            let actual = process_content(probe);
            if Some(actual.js_trim()) != row["processed"].as_str() {
                missed.push(format!("{probe:?} -> {actual:?} != {}", row["processed"]));
            }
        }
        assert!(missed.is_empty(), "{missed:#?}");
        assert_eq!(cases, 14);
    }
}
