//! Maps to: CC `skills/bundledSkills.ts`: the registry of the skills that ship
//! with the CLI, and the on-demand extraction of their reference files.
//!
//! Deviation (`docs/research/bundled-skills-census-2026-12-08.md` §8): the
//! definition has no `model`, `hooks`, `context`, `agent` (and so no
//! `skillRoot`, which only the skill's hooks read). No 2.1.88 bundled skill
//! sets them, and
//! honouring `context: 'fork'` and skill hooks needs the fork path
//! (`tools/skill_tool::execute_forked_skill`) and the hook registration to take
//! a command rather than a disk skill. Add them with the first skill that
//! needs them.

use crate::commands::Command;
use crate::types::message::UserContent;
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// Maps to CC `BundledSkillDefinition.getPromptForCommand`.
pub type BundledSkillPrompt =
    fn(&str, &crate::tool::ToolUseContext) -> anyhow::Result<Vec<UserContent>>;

/// Maps to CC `BundledSkillDefinition` (`:15-41`), less the fields above.
#[derive(Clone, Debug)]
pub struct BundledSkillDefinition {
    pub name: &'static str,
    pub description: Cow<'static, str>,
    pub aliases: &'static [&'static str],
    pub when_to_use: Option<Cow<'static, str>>,
    pub argument_hint: Option<&'static str>,
    pub allowed_tools: &'static [&'static str],
    pub disable_model_invocation: bool,
    pub user_invocable: bool,
    pub is_enabled: Option<fn() -> bool>,
    /// Reference files extracted to disk on first invocation: relative path
    /// (forward slashes, no `..`) to content, in the object's key order.
    pub files: &'static [(&'static str, &'static str)],
    pub get_prompt_for_command: BundledSkillPrompt,
}

impl BundledSkillDefinition {
    /// The definition with CC's defaults for every optional field:
    /// `userInvocable ?? true`, the rest absent.
    pub fn new(
        name: &'static str,
        description: impl Into<Cow<'static, str>>,
        get_prompt_for_command: BundledSkillPrompt,
    ) -> Self {
        Self {
            name,
            description: description.into(),
            aliases: &[],
            when_to_use: None,
            argument_hint: None,
            allowed_tools: &[],
            disable_model_invocation: false,
            user_invocable: true,
            is_enabled: None,
            files: &[],
            get_prompt_for_command,
        }
    }
}

/// What `registerBundledSkill`'s wrapped `getPromptForCommand` closes over
/// (`:53-73`): the definition's prompt, its files and the extraction memo.
/// Clones share the memo, as every holder of CC's command shares the closure.
#[derive(Clone)]
pub struct BundledSkillBinding {
    pub(crate) get_prompt_for_command: BundledSkillPrompt,
    pub(crate) files: &'static [(&'static str, &'static str)],
    /// CC memoizes the extraction *promise* (`:64-67`), so concurrent callers
    /// await one extraction; the lock does the same.
    extraction: Arc<OnceLock<Option<PathBuf>>>,
}

impl BundledSkillBinding {
    pub(crate) fn new(
        get_prompt_for_command: BundledSkillPrompt,
        files: &'static [(&'static str, &'static str)],
    ) -> Self {
        Self {
            get_prompt_for_command,
            files,
            extraction: Arc::new(OnceLock::new()),
        }
    }
}

/// The same closure, as JS compares the command's function by reference.
impl PartialEq for BundledSkillBinding {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.extraction, &other.extraction)
    }
}

impl Eq for BundledSkillBinding {}

impl std::fmt::Debug for BundledSkillBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BundledSkillBinding")
            .field(
                "files",
                &self.files.iter().map(|(path, _)| path).collect::<Vec<_>>(),
            )
            .finish()
    }
}

/// The `getPromptForCommand` every bundled command carries: the definition's
/// own, and with reference files, those extracted once per process and the
/// prompt prefixed with their directory (`:62-73`). A builtin plugin's skill
/// carries no files (`builtinPlugins.ts:132-160` passes the definition's
/// function as is).
pub(crate) fn get_bundled_skill_prompt(
    command: &Command,
    args: &str,
    context: &crate::tool::ToolUseContext,
) -> anyhow::Result<Vec<UserContent>> {
    let Some(binding) = command.bundled_skill.as_ref() else {
        anyhow::bail!(
            "Command /{} has no bundled prompt implementation.",
            command.name
        );
    };
    if binding.files.is_empty() {
        return (binding.get_prompt_for_command)(args, context);
    }
    let extracted_dir = binding
        .extraction
        .get_or_init(|| extract_bundled_skill_files(&command.name, binding.files));
    let blocks = (binding.get_prompt_for_command)(args, context)?;
    Ok(match extracted_dir {
        None => blocks,
        Some(dir) => prepend_base_dir(blocks, dir),
    })
}

/// Maps to CC's process-level `bundledSkills` array (`:44`).
static BUNDLED_SKILLS: Mutex<Vec<Command>> = Mutex::new(Vec::new());

/// Maps to CC `registerBundledSkill` (`:53-100`).
pub fn register_bundled_skill(definition: BundledSkillDefinition) {
    BUNDLED_SKILLS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(Command::from_bundled_skill(definition));
}

/// Maps to CC `getBundledSkills` (`:106-108`): a copy.
pub fn get_bundled_skills() -> Vec<Command> {
    BUNDLED_SKILLS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// Maps to CC `clearBundledSkills` (`:113-115`), for tests.
#[cfg(test)]
pub fn clear_bundled_skills() {
    BUNDLED_SKILLS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
}

/// Maps to CC `getBundledSkillExtractDir` (`:120-122`).
pub fn get_bundled_skill_extract_dir(skill_name: &str) -> PathBuf {
    crate::utils::permissions::filesystem::get_bundled_skills_root().join(skill_name)
}

/// Maps to CC `extractBundledSkillFiles` (`:131-145`): the directory written
/// to, or `None` when writing failed — the skill still works, without the
/// base-directory prefix.
fn extract_bundled_skill_files(skill_name: &str, files: &[(&str, &str)]) -> Option<PathBuf> {
    let dir = get_bundled_skill_extract_dir(skill_name);
    match write_skill_files(&dir, files) {
        Ok(()) => Some(dir),
        Err(error) => {
            crate::utils::debug::log_for_debugging(&format!(
                "Failed to extract bundled skill '{skill_name}' to {}: {error}",
                dir.display()
            ));
            None
        }
    }
}

/// Maps to CC `writeSkillFiles` (`:147-167`): each parent directory made once
/// (owner-only), then its files written. CC writes the groups concurrently and
/// rejects on the first failure; this writes them in order and stops at the
/// first failure — the result is the same `None`, only how many files were
/// left behind can differ.
fn write_skill_files(dir: &Path, files: &[(&str, &str)]) -> std::io::Result<()> {
    let mut by_parent: Vec<(PathBuf, Vec<(PathBuf, &str)>)> = Vec::new();
    for (rel_path, content) in files {
        let target = resolve_skill_file_path(dir, rel_path)?;
        let parent = target.parent().map(Path::to_path_buf).unwrap_or_default();
        match by_parent
            .iter_mut()
            .find(|(existing, _)| *existing == parent)
        {
            Some((_, group)) => group.push((target, content)),
            None => by_parent.push((parent, vec![(target, content)])),
        }
    }
    for (parent, entries) in by_parent {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            builder.mode(0o700);
        }
        builder.create(&parent)?;
        for (path, content) in entries {
            safe_write_file(&path, content)?;
        }
    }
    Ok(())
}

/// Maps to CC `safeWriteFile` (`:169-193`): create-exclusive, owner-only, and
/// on POSIX not through a symlinked final component. An existing file is an
/// error, deliberately not unlinked and retried (unlink follows intermediate
/// symlinks too).
fn safe_write_file(path: &Path, content: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(path)?;
    file.write_all(content.as_bytes())
}

/// Maps to CC `resolveSkillFilePath` (`:196-206`): the normalized relative
/// path under `base_dir`, or an error when it escapes it — a root, as
/// `isAbsolute` rejects, or a `..` segment. A Windows drive prefix is refused
/// too, a tightening: Node's `isAbsolute('C:foo')` is false and `join` keeps
/// it under the base as `base\C:foo`, where Rust's `join` would let a prefixed
/// path replace the base.
fn resolve_skill_file_path(base_dir: &Path, rel_path: &str) -> std::io::Result<PathBuf> {
    use crate::utils::fs_operations::path::SugarPath as _;
    use std::path::Component;
    let normalized = Path::new(rel_path).normalize().into_owned();
    if normalized.components().any(|component| {
        matches!(
            component,
            Component::Prefix(_) | Component::RootDir | Component::ParentDir
        )
    }) {
        return Err(std::io::Error::other(format!(
            "bundled skill file path escapes skill dir: {rel_path}"
        )));
    }
    Ok(base_dir.join(normalized))
}

/// Maps to CC `prependBaseDir` (`:208-220`). A first block of `type: 'text'`
/// takes the prefix — in Rust a `Text` or `MetaText`, the same API block.
fn prepend_base_dir(mut blocks: Vec<UserContent>, base_dir: &Path) -> Vec<UserContent> {
    let prefix = format!("Base directory for this skill: {}\n\n", base_dir.display());
    match blocks.first_mut() {
        // `{ type: 'text', text: prefix + blocks[0].text }`: a new block,
        // without the first one's other keys.
        Some(UserContent::Text(text) | UserContent::MetaText(text)) => {
            text.insert_str(0, &prefix);
            text.rest.clear();
        }
        _ => blocks.insert(0, UserContent::Text(prefix.into())),
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{CommandKind, CommandSource};

    fn echo_prompt(
        args: &str,
        _context: &crate::tool::ToolUseContext,
    ) -> anyhow::Result<Vec<UserContent>> {
        Ok(vec![UserContent::Text(format!("prompt {args}").into())])
    }

    fn always_on() -> bool {
        true
    }

    /// `/name` run with `args`.
    fn prompt(command: &Command, args: &str) -> Vec<UserContent> {
        (command.get_prompt_for_command.expect("a prompt command"))(
            command,
            args,
            &crate::tool::ToolUseContext::default(),
        )
        .expect("the prompt")
    }

    fn text(value: &str) -> UserContent {
        UserContent::Text(value.to_string().into())
    }

    /// CC `:75-98`: a registered skill is a prompt command from the
    /// `bundled` source, with the definition's fields and CC's defaults.
    #[test]
    fn a_bundled_skill_becomes_a_prompt_command() {
        register_bundled_skill(BundledSkillDefinition {
            aliases: &["fx"],
            when_to_use: Some("when testing".into()),
            argument_hint: Some("[x]"),
            allowed_tools: &["Read"],
            is_enabled: Some(always_on),
            ..BundledSkillDefinition::new("fixture", "A fixture", echo_prompt)
        });
        register_bundled_skill(BundledSkillDefinition {
            user_invocable: false,
            disable_model_invocation: true,
            ..BundledSkillDefinition::new("model-only", "Hidden", echo_prompt)
        });
        let skills = get_bundled_skills();
        assert_eq!(
            skills
                .iter()
                .map(|command| command.name.as_ref())
                .collect::<Vec<_>>(),
            ["fixture", "model-only"]
        );

        // Every field is checked and every miss listed.
        let (command, hidden) = (&skills[0], &skills[1]);
        let mut missed = Vec::new();
        let mut check = |ok: bool, what: &str| {
            if !ok {
                missed.push(what.to_string());
            }
        };
        check(command.kind == CommandKind::Prompt, "kind");
        check(command.source == CommandSource::Bundled, "source");
        check(
            command.loaded_from == Some(crate::skills::load_skills_dir::SkillLoadedFrom::Bundled),
            "loaded_from",
        );
        check(command.description == "A fixture", "description");
        check(
            command.has_user_specified_description,
            "has_user_specified_description",
        );
        check(command.aliases == ["fx"], "aliases");
        check(
            command.argument_hint.as_deref() == Some("[x]"),
            "argument_hint",
        );
        check(
            command.when_to_use.as_deref() == Some("when testing"),
            "when_to_use",
        );
        check(command.allowed_tools == ["Read"], "allowed_tools");
        check(command.content_length == Some(0), "content_length");
        check(
            command.progress_message.as_deref() == Some("running"),
            "progress_message",
        );
        check(command.user_invocable && !command.is_hidden, "invocable");
        check(!command.disable_model_invocation, "model invocation");
        check(command.is_enabled.is_some(), "is_enabled");
        check(!hidden.user_invocable && hidden.is_hidden, "hidden");
        check(hidden.disable_model_invocation, "hidden model invocation");
        check(hidden.is_enabled.is_none(), "hidden is_enabled");
        assert!(missed.is_empty(), "{missed:?}");

        clear_bundled_skills();
        assert!(get_bundled_skills().is_empty());
    }

    /// CC `:56-58`: without files the definition's own prompt is the
    /// command's.
    #[test]
    fn a_skill_without_files_prompts_as_defined() {
        register_bundled_skill(BundledSkillDefinition::new("plain", "Plain", echo_prompt));
        let command = &get_bundled_skills()[0];
        assert_eq!(prompt(command, "a b"), [text("prompt a b")]);
    }

    const FILES: &[(&str, &str)] = &[
        ("SKILL.md", "skill body"),
        ("examples/cli.md", "cli example"),
    ];

    /// CC `:59-73`, `:147-193`: on first use the files are written, owner
    /// only, under the process's extraction root, and the prompt names their
    /// directory; extraction happens once, for clones too.
    #[test]
    fn a_skill_with_files_extracts_them_once_and_names_their_directory() {
        register_bundled_skill(BundledSkillDefinition {
            files: FILES,
            ..BundledSkillDefinition::new("with-files", "Files", echo_prompt)
        });
        let command = &get_bundled_skills()[0];
        let dir = get_bundled_skill_extract_dir("with-files");
        let prefixed = |args: &str| {
            text(&format!(
                "Base directory for this skill: {}\n\nprompt {args}",
                dir.display()
            ))
        };

        assert_eq!(prompt(command, "x"), [prefixed("x")]);
        assert_eq!(
            std::fs::read_to_string(dir.join("SKILL.md")).unwrap(),
            "skill body"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("examples").join("cli.md")).unwrap(),
            "cli example"
        );

        std::fs::remove_file(dir.join("SKILL.md")).unwrap();
        assert_eq!(prompt(command, "y"), [prefixed("y")]);
        assert_eq!(prompt(&command.clone(), "z"), [prefixed("z")]);
        assert!(!dir.join("SKILL.md").exists());
    }

    /// CC `:147-193`: the directories are made owner-only (0o700) and the
    /// files written owner-only (0o600). Both are checked, every miss listed.
    #[cfg(unix)]
    #[test]
    fn extracted_reference_files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;
        register_bundled_skill(BundledSkillDefinition {
            files: FILES,
            ..BundledSkillDefinition::new("owned", "Owned", echo_prompt)
        });
        prompt(&get_bundled_skills()[0], "x");
        let dir = get_bundled_skill_extract_dir("owned");
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let mut missed = Vec::new();
        if mode(&dir.join("examples")) != 0o700 {
            missed.push(format!("directory {:o}", mode(&dir.join("examples"))));
        }
        if mode(&dir.join("SKILL.md")) != 0o600 {
            missed.push(format!("file {:o}", mode(&dir.join("SKILL.md"))));
        }
        assert!(missed.is_empty(), "{missed:?}");
    }

    /// CC `:131-145`, `:169-193`: a file already in place is not
    /// overwritten; extraction fails and the prompt goes out unprefixed.
    #[test]
    fn a_failed_extraction_leaves_the_prompt_unprefixed() {
        register_bundled_skill(BundledSkillDefinition {
            files: &[("SKILL.md", "skill body")],
            ..BundledSkillDefinition::new("taken", "Taken", echo_prompt)
        });
        let dir = get_bundled_skill_extract_dir("taken");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "already here").unwrap();

        let command = &get_bundled_skills()[0];
        assert_eq!(prompt(command, "x"), [text("prompt x")]);
        assert_eq!(
            std::fs::read_to_string(dir.join("SKILL.md")).unwrap(),
            "already here"
        );
    }

    /// CC `:169-193`: a symlink in a file's place is not written through.
    #[cfg(unix)]
    #[test]
    fn extraction_does_not_write_through_a_symlink() {
        register_bundled_skill(BundledSkillDefinition {
            files: &[("SKILL.md", "skill body")],
            ..BundledSkillDefinition::new("linked", "Linked", echo_prompt)
        });
        let dir = get_bundled_skill_extract_dir("linked");
        std::fs::create_dir_all(&dir).unwrap();
        let outside = dir.parent().unwrap().join("outside.md");
        std::fs::write(&outside, "outside").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("SKILL.md")).unwrap();

        let command = &get_bundled_skills()[0];
        assert_eq!(prompt(command, "x"), [text("prompt x")]);
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outside");
    }

    /// CC `:196-206`: a path that leaves the skill directory is refused.
    #[test]
    fn reference_file_paths_stay_inside_the_skill_dir() {
        let base = Path::new("base");
        for escaping in ["../x.md", "a/../../x.md", "/etc/passwd", ".."] {
            assert!(
                resolve_skill_file_path(base, escaping).is_err(),
                "{escaping}"
            );
        }
        assert_eq!(
            resolve_skill_file_path(base, "a/./b.md").unwrap(),
            base.join("a").join("b.md")
        );
        assert_eq!(
            resolve_skill_file_path(base, "a/../b.md").unwrap(),
            base.join("b.md")
        );
    }

    /// CC `:208-220`: the base directory heads the first text block, or a
    /// block of its own.
    #[test]
    fn the_base_directory_heads_the_first_text_block() {
        let dir = Path::new("skills-root");
        let prefix = "Base directory for this skill: skills-root\n\n";
        assert_eq!(
            prepend_base_dir(vec![text("body"), text("more")], dir),
            [text(&format!("{prefix}body")), text("more")]
        );
        let image = UserContent::Image {
            media_type: "image/png".to_string(),
            data: "AA==".to_string(),
        };
        assert_eq!(
            prepend_base_dir(vec![image.clone()], dir),
            [text(prefix), image]
        );
        assert_eq!(prepend_base_dir(Vec::new(), dir), [text(prefix)]);
        assert_eq!(
            prepend_base_dir(vec![UserContent::MetaText("meta".to_string().into())], dir),
            [UserContent::MetaText(format!("{prefix}meta").into())]
        );
        // `{ type: 'text', text: prefix + blocks[0].text }` is a new block:
        // the first one's other keys are not on it; the rest stay as they are.
        let keyed = |text: &str| {
            crate::types::message::TextBlockParam::with_block_keys(
                text.to_string(),
                serde_json::json!({"cache_control": {"type": "ephemeral"}})
                    .as_object()
                    .unwrap(),
            )
        };
        assert_eq!(
            prepend_base_dir(
                vec![
                    UserContent::Text(keyed("body")),
                    UserContent::Text(keyed("more"))
                ],
                dir
            ),
            [
                text(&format!("{prefix}body")),
                UserContent::Text(keyed("more"))
            ]
        );
    }

    /// Windows: a backslash `..` and a drive prefix are refused.
    #[cfg(windows)]
    #[test]
    fn windows_reference_file_paths_stay_inside_the_skill_dir() {
        let base = Path::new("base");
        for escaping in [r"..\x.md", r"a\..\..\x.md", r"C:\x.md", "C:x.md", r"\x.md"] {
            assert!(
                resolve_skill_file_path(base, escaping).is_err(),
                "{escaping}"
            );
        }
    }

    /// CC `:64-67` memoizes the extraction promise: callers at once share one
    /// extraction, so none of them meets the files the other wrote.
    #[test]
    fn concurrent_first_calls_share_one_extraction() {
        register_bundled_skill(BundledSkillDefinition {
            files: FILES,
            ..BundledSkillDefinition::new("raced", "Raced", echo_prompt)
        });
        let command = get_bundled_skills().remove(0);
        let dir = get_bundled_skill_extract_dir("raced");
        let expected = text(&format!(
            "Base directory for this skill: {}\n\nprompt x",
            dir.display()
        ));
        let barrier = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            let calls = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        prompt(&command.clone(), "x")
                    })
                })
                .collect::<Vec<_>>();
            for call in calls {
                assert_eq!(call.join().unwrap(), [expected.clone()]);
            }
        });
    }

    /// CC `:106-108`: the registry hands out a copy.
    #[test]
    fn the_registry_hands_out_a_copy() {
        register_bundled_skill(BundledSkillDefinition::new("kept", "Kept", echo_prompt));
        let mut copy = get_bundled_skills();
        copy.clear();
        assert_eq!(get_bundled_skills().len(), 1);
    }
}
