//! Filesystem permission policy shared by Read/Write/Edit tools.
//!
//! Maps to: CC `utils/permissions/filesystem.ts`.
//! Matcher, safety, internal-path, working-directory, and write-policy
//! ownership lives here; `path_validation.rs` imports these primitives just
//! like the CC source instead of maintaining a compatibility implementation.

use crate::tool::ToolPermissionContext;
use crate::types::permissions::{
    PermissionBehavior, PermissionMode, PermissionRule, PermissionRuleSource, PermissionUpdate,
    PermissionUpdateDestination,
};
use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
use crate::utils::permissions::permission_result::{PermissionDecisionReason, PermissionResult};
use crate::utils::process_env::JsTruthy;
use crate::utils::settings::constants::SettingSource;
use indexmap::IndexMap;
use regex::Regex;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

pub use super::path_validation::{
    FileOperationType as FilesystemOperationType, PathCheckResult, is_path_allowed,
};

const DANGEROUS_FILES: &[&str] = &[
    ".gitconfig",
    ".gitmodules",
    ".bashrc",
    ".bash_profile",
    ".zshrc",
    ".zprofile",
    ".profile",
    ".ripgreprc",
    ".mcp.json",
    ".claude.json",
];
const DANGEROUS_DIRECTORIES: &[&str] = &[".git", ".vscode", ".idea", ".claude"];

static DOS_DEVICE_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\.(CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])$").expect("valid dos device regex")
});
static THREE_DOTS_COMPONENT_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(^|/|\\)\.{3,}(/|\\|$)").expect("valid dots regex"));
/// CC `filesystem.ts:556` `/~\d/`; JS `\d` is ASCII.
static SHORT_NAME_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"~[0-9]").expect("valid short name regex"));
/// CC `filesystem.ts:574` `/[.\s]+$/`; JS `\s` takes BOM and not NEL.
static TRAILING_DOT_SPACE_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        "[.{}]+$",
        crate::utils::string_utils::JS_WHITESPACE_CLASS
    ))
    .expect("valid trailing regex")
});

/// Maps to CC `PathSafetyForAutoEdit` in `permissions/filesystem.ts`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathSafetyForAutoEdit {
    Safe,
    Unsafe {
        message: String,
        classifier_approvable: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilePermissionType {
    Read,
    Edit,
}

pub type FilesystemPermissionType = FilePermissionType;
pub type PathSafety = PathSafetyForAutoEdit;

/// Maps to CC `filesystem.ts:90-92` `normalizeCaseForComparison`:
/// `path.toLowerCase()`, on every platform.
pub fn normalize_case_for_comparison(path: &str) -> String {
    path.to_lowercase()
}

fn normalize_permission_path_buf(path: impl AsRef<Path>) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.as_ref().components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn normalize_permission_path(path: &str) -> String {
    normalize_permission_path_buf(Path::new(path))
        .display()
        .to_string()
}

/// CC `expandPath(path)` with no `baseDir` (`utils/path.ts:32-83`): a
/// relative path resolves against `getCwd()` (`:34`). The permission matchers
/// in this file call it that way — `filesystem.ts:961`
/// (`matchingRuleForInput`), `:710-711` (`pathInWorkingPath`) and `:436`
/// (`isDangerousFilePathToAutoEdit`).
///
/// CC throws on a null byte, failing the whole permission check. These
/// matchers return a plain answer, so the path is kept as given instead —
/// untrimmed, with `~` unexpanded and a relative path unresolved; any file
/// operation on it fails on the same null byte.
fn expand_permission_path(path: &str) -> String {
    crate::utils::path::expand_path(path, None)
        .map_or_else(|_| path.to_string(), |path| path.display().to_string())
}

fn collapse_to_forward_slashes(path: &str) -> String {
    let mut result = String::with_capacity(path.len());
    let mut last_was_separator = false;
    for character in path.chars() {
        if matches!(character, '/' | '\\') {
            if !last_was_separator {
                result.push('/');
                last_was_separator = true;
            }
        } else {
            result.push(character);
            last_was_separator = false;
        }
    }
    result
}

/// The macOS aliases CC folds in `pathInWorkingPath` (`filesystem.ts:716-721`),
/// anchored at the path root: `/private/var/…` becomes `/var/…`, and
/// `/private/tmp` with or without a trailing part becomes `/tmp…`.
fn fold_private_alias(path: &str) -> String {
    if let Some(suffix) = path.strip_prefix("/private/var/") {
        format!("/var/{suffix}")
    } else if path == "/private/tmp" {
        "/tmp".to_string()
    } else if let Some(suffix) = path.strip_prefix("/private/tmp/") {
        format!("/tmp/{suffix}")
    } else {
        path.to_string()
    }
}

fn normalize_for_permission_comparison(path: &str) -> String {
    fold_private_alias(&collapse_to_forward_slashes(&normalize_permission_path(
        path,
    )))
    .to_lowercase()
}

/// CC `relativePath` (`filesystem.ts:170-179`) is `posix.relative` of the
/// POSIX forms and maps no `/private` alias. (The alias mapping a former
/// version did here was a substring replace, so `…/proj/private/tmp/x` became
/// `…/proj/tmp/x` and a deny on `./private/tmp/**` missed it.) Deny and ask
/// rules also try the aliases folded at the root ([`fold_private_alias`]) in
/// [`matching_rule_for_input`].
fn normalize_for_rule_relative(path: &str) -> String {
    collapse_to_forward_slashes(&normalize_permission_path(path))
}

fn relative_path_string(root: &str, path: &str) -> String {
    let root = normalize_for_rule_relative(root);
    let path = normalize_for_rule_relative(path);
    if path == root {
        return String::new();
    }
    let prefix = if root.ends_with('/') {
        root.clone()
    } else {
        format!("{root}/")
    };
    path.strip_prefix(&prefix)
        .map(str::to_string)
        .unwrap_or_else(|| {
            // CC `posix.relative`: the root's own parent is `..` (which
            // `ig.test` throws on); anything else outside starts with `../`.
            let parent_prefix = format!("{}/", path.trim_end_matches('/'));
            match root.strip_prefix(&parent_prefix) {
                Some(rest) if !rest.is_empty() && !rest.trim_end_matches('/').contains('/') => {
                    "..".to_string()
                }
                _ => "../".to_string(),
            }
        })
}

/// Maps to: CC `rootPathForSource(...)`.
fn root_path_for_source(source: PermissionRuleSource) -> String {
    match source {
        PermissionRuleSource::CliArg
        | PermissionRuleSource::Command
        | PermissionRuleSource::Session => crate::bootstrap::state::get_original_cwd()
            .display()
            .to_string(),
        PermissionRuleSource::UserSettings => {
            crate::utils::settings::get_settings_root_path_for_source(SettingSource::User)
                .display()
                .to_string()
        }
        PermissionRuleSource::ProjectSettings => {
            crate::utils::settings::get_settings_root_path_for_source(SettingSource::Project)
                .display()
                .to_string()
        }
        PermissionRuleSource::LocalSettings => {
            crate::utils::settings::get_settings_root_path_for_source(SettingSource::Local)
                .display()
                .to_string()
        }
        PermissionRuleSource::FlagSettings => {
            crate::utils::settings::get_settings_root_path_for_source(SettingSource::Flag)
                .display()
                .to_string()
        }
        PermissionRuleSource::PolicySettings => {
            crate::utils::settings::get_settings_root_path_for_source(SettingSource::Policy)
                .display()
                .to_string()
        }
    }
}

fn pattern_with_root(pattern: &str, source: PermissionRuleSource) -> (String, Option<String>) {
    if pattern.starts_with("//") {
        let without_double_slash = &pattern[1..];
        #[cfg(windows)]
        if without_double_slash.as_bytes().get(2) == Some(&b'/')
            && without_double_slash
                .as_bytes()
                .get(1)
                .is_some_and(u8::is_ascii_alphabetic)
        {
            let drive = (without_double_slash.as_bytes()[1] as char).to_ascii_uppercase();
            return (
                without_double_slash[3..].to_string(),
                Some(format!("{drive}:\\")),
            );
        }
        return (without_double_slash.to_string(), Some("/".to_string()));
    }
    if let Some(rest) = pattern.strip_prefix('~') {
        if rest.starts_with('/') {
            return (
                rest.to_string(),
                Some(
                    crate::utils::node_os::homedir()
                        .to_string_lossy()
                        .nfc()
                        .collect::<String>(),
                ),
            );
        }
    }
    if pattern.starts_with('/') {
        return (pattern.to_string(), Some(root_path_for_source(source)));
    }
    (
        pattern.strip_prefix("./").unwrap_or(pattern).to_string(),
        None,
    )
}

/// Maps to: CC `getPatternsByRoot(...)`.
fn get_patterns_by_root(
    context: &ToolPermissionContext,
    tool_type: FilePermissionType,
    behavior: PermissionBehavior,
) -> IndexMap<Option<String>, IndexMap<String, PermissionRule>> {
    let tool_name = match tool_type {
        FilePermissionType::Read => crate::tools::file_read_tool::prompt::FILE_READ_TOOL_NAME,
        FilePermissionType::Edit => "Edit",
    };
    let mut patterns_by_root = IndexMap::new();
    for (pattern, rule) in
        super::permissions::get_rule_by_contents_for_tool_name(context, tool_name, behavior)
    {
        let (relative_pattern, root) = pattern_with_root(&pattern, rule.source);
        patterns_by_root
            .entry(root)
            .or_insert_with(IndexMap::new)
            .insert(relative_pattern, rule);
    }
    patterns_by_root
}

/// Maps to CC `getFileReadIgnorePatterns(...)`.
pub fn get_file_read_ignore_patterns(
    context: &ToolPermissionContext,
) -> IndexMap<Option<String>, Vec<String>> {
    get_patterns_by_root(context, FilePermissionType::Read, PermissionBehavior::Deny)
        .into_iter()
        .map(|(root, patterns)| (root, patterns.into_keys().collect()))
        .collect()
}

fn posix_normalize(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut components = Vec::new();
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                if components
                    .last()
                    .is_some_and(|component| *component != "..")
                {
                    components.pop();
                } else if !absolute {
                    components.push("..");
                }
            }
            component => components.push(component),
        }
    }
    let joined = components.join("/");
    if absolute {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

fn posix_join(left: &str, right: &str) -> String {
    posix_normalize(&format!(
        "{}/{}",
        left.trim_end_matches('/'),
        right.trim_start_matches('/')
    ))
}

fn posix_relative(from: &str, to: &str) -> String {
    let from = posix_normalize(from);
    let to = posix_normalize(to);
    let from_components = from
        .trim_start_matches('/')
        .split('/')
        .filter(|component| !component.is_empty() && *component != ".")
        .collect::<Vec<_>>();
    let to_components = to
        .trim_start_matches('/')
        .split('/')
        .filter(|component| !component.is_empty() && *component != ".")
        .collect::<Vec<_>>();
    let shared = from_components
        .iter()
        .zip(&to_components)
        .take_while(|(left, right)| left == right)
        .count();
    std::iter::repeat_n("..", from_components.len().saturating_sub(shared))
        .chain(to_components[shared..].iter().copied())
        .collect::<Vec<_>>()
        .join("/")
}

fn normalize_pattern_to_path(pattern_root: &str, pattern: &str, root_path: &str) -> Option<String> {
    let full_pattern = posix_join(pattern_root, pattern);
    let normalized = if pattern_root == root_path {
        pattern.to_string()
    } else if full_pattern.starts_with(&format!("{root_path}/")) {
        full_pattern[root_path.len()..].to_string()
    } else {
        let relative_path = posix_relative(root_path, pattern_root);
        if relative_path.is_empty() || relative_path == ".." || relative_path.starts_with("../") {
            return None;
        }
        posix_join(&relative_path, pattern)
    };
    Some(posix_join("/", &normalized))
}

/// Maps to CC `normalizePatternsToPath(...)`.
pub fn normalize_patterns_to_path(
    patterns_by_root: &IndexMap<Option<String>, Vec<String>>,
    root: &str,
) -> Vec<String> {
    let mut result = indexmap::IndexSet::new();
    if let Some(patterns) = patterns_by_root.get(&None) {
        result.extend(patterns.iter().cloned());
    }
    for (pattern_root, patterns) in patterns_by_root {
        let Some(pattern_root) = pattern_root else {
            continue;
        };
        for pattern in patterns {
            if let Some(pattern) = normalize_pattern_to_path(pattern_root, pattern, root) {
                result.insert(pattern);
            }
        }
    }
    result.into_iter().collect()
}

/// Maps to CC `matchingRuleForInput(...)` (`filesystem.ts:955-1025`),
/// including npm `ignore` semantics.
///
/// CC has no `cwd` parameter: `path` is expanded against `getCwd()` (`:961`)
/// and a rootless rule is matched relative to `root ?? getCwd()` (`:993`).
/// The first read happens here, through [`expand_permission_path`]; `cwd`
/// stands for the second. Callers pass `utils::cwd::get_cwd()` read in the
/// same synchronous call, so both reads see one directory.
///
/// The matching is npm `ignore` 7.0.5 itself ([`crate::utils::ignore`]):
/// case-insensitive, parent directories first, the first positive pattern
/// reported.
///
/// DEVIATION(SECURITY): deny and ask rules are also tried against the path's
/// on-disk spelling ([`on_disk_spelling`]: links resolved, the volume's own
/// case, short and mapped names expanded). CC's candidates keep the given
/// spelling (Node's JavaScript `fs.realpathSync` only replaces links) and the
/// rule-relative path comes from a case-sensitive `relative`, so on a
/// case-insensitive volume `/users/x/proj/.env` escapes `Read(./.env)` rooted
/// at `/Users/x/proj`. UNC paths are never resolved (CC does no I/O on them
/// before approval), the lookup happens only when rules exist, and allow rules
/// keep CC's matching. Three more for deny and ask only: the gitignore-spec
/// reading of `[!…]` and `\d` is tried too; the macOS `/private/var` and
/// `/private/tmp` aliases are folded at the root of the rule root and of the
/// path ([`fold_private_alias`]), one more pair for each; and where CC's
/// `ig.test` throws the rule takes effect (a folded pair can make the path the
/// root's parent, `..`, which throws; CC has no such pair, and the rule
/// reported then is the root's first, not one about the path; so does a path
/// past [`crate::utils::ignore::MAX_PATH_DEPTH`] segments or
/// [`crate::utils::ignore::MAX_PATH_UNITS`] units, which no path that can be
/// opened reaches). Listed under PORTING Honest seams.
pub(crate) fn matching_rule_for_input(
    path: &str,
    context: &ToolPermissionContext,
    tool_type: FilePermissionType,
    behavior: PermissionBehavior,
    cwd: &Path,
) -> Option<PermissionRule> {
    let absolute_path = expand_permission_path(path);
    let deny_or_ask = matches!(behavior, PermissionBehavior::Deny | PermissionBehavior::Ask);
    let mut disk_spelling: Option<Option<String>> = None;
    for (root, pattern_map) in get_patterns_by_root(context, tool_type, behavior) {
        // CC `:978-989`: `/**` dropped (node-ignore matches a path and what
        // is inside it), then one `ignore().add(patterns)`.
        let patterns = pattern_map
            .keys()
            .map(|pattern| pattern.strip_suffix("/**").unwrap_or(pattern))
            .collect::<Vec<_>>();
        let mut ig = crate::utils::ignore::ignore();
        ig.add(&patterns);
        // DEVIATION(SECURITY): deny and ask rules are also read the way the
        // gitignore specification reads `[!…]` and `\d`
        // (`ignore_with_gitignore_spec_classes`); either reading matching is
        // enough. Built only when a pattern has a bracket or a backslash.
        let spec = (deny_or_ask
            && patterns
                .iter()
                .any(|pattern| pattern.contains('[') || pattern.contains('\\')))
        .then(|| {
            let mut spec = crate::utils::ignore::ignore_with_gitignore_spec_classes();
            spec.add(&patterns);
            spec
        });
        // CC `:1008-1018`: map the reported pattern back to its rule and
        // return, found or not.
        let lookup = |pattern: &str| {
            pattern_map
                .get(&format!("{pattern}/**"))
                .or_else(|| pattern_map.get(pattern))
                .cloned()
        };
        let match_root = root.unwrap_or_else(|| cwd.display().to_string());
        let disk = if deny_or_ask {
            disk_spelling
                .get_or_insert_with(|| on_disk_spelling(&absolute_path))
                .as_deref()
        } else {
            None
        };
        let mut pairs = std::iter::once(absolute_path.as_str())
            .chain(disk)
            .map(|spelling| (match_root.clone(), spelling.to_string()))
            .collect::<Vec<_>>();
        // DEVIATION(SECURITY): deny and ask rules are also matched with the
        // macOS `/private/var` and `/private/tmp` aliases folded at the root of
        // the rule root and of the path, as CC's `pathInWorkingPath` folds
        // them: a rule written through `/var` or `/tmp` meets a path resolved
        // under `/private`, and a root under `/private` meets a path given
        // through `/var` or `/tmp` (a `//private/…` pattern meets such a path
        // through its on-disk spelling). CC's `relativePath` maps no alias;
        // allow rules follow it.
        if deny_or_ask {
            let fold = |path: &str| fold_private_alias(&normalize_for_rule_relative(path));
            let folded = pairs
                .iter()
                .map(|(root, spelling)| (fold(root), fold(spelling)))
                .filter(|pair| !pairs.contains(pair))
                .collect::<Vec<_>>();
            pairs.extend(folded);
        }
        for (match_root, spelling) in &pairs {
            let relative = relative_path_string(match_root, spelling);
            // CC `:998-1006`: outside the root, or empty (`ig.test` throws on
            // '').
            if relative.starts_with("../") || relative.is_empty() {
                continue;
            }
            match ig.test(&relative) {
                Ok(result) => {
                    if let (true, Some(rule)) = (result.ignored, result.rule) {
                        return lookup(&rule.pattern);
                    }
                }
                // DEVIATION(SECURITY): where CC's `ig.test` throws (a bare
                // `..`, a rule whose regex source is invalid, a path too deep
                // for the engine's stack) the tool call fails; a deny or ask
                // rule takes effect here instead of being skipped, as it does
                // for a path past Rust's depth or length bound. Allow rules are
                // skipped.
                Err(error) if deny_or_ask => {
                    return match error {
                        crate::utils::ignore::IgnoreError::InvalidRegex(pattern) => {
                            lookup(&pattern)
                        }
                        crate::utils::ignore::IgnoreError::Path(_)
                        | crate::utils::ignore::IgnoreError::TooDeep
                        | crate::utils::ignore::IgnoreError::TooLong => {
                            pattern_map.values().next().cloned()
                        }
                    };
                }
                Err(_) => {}
            }
            if let Some(Ok(result)) = spec.as_ref().map(|spec| spec.test(&relative)) {
                if let (true, Some(rule)) = (result.ignored, result.rule) {
                    return lookup(&rule.pattern);
                }
            }
        }
    }
    None
}

/// The volume's own spelling of `absolute_path` (`native::realpath`, NFC),
/// for a path that does not exist yet that of its deepest existing ancestor
/// plus the rest; `None` when it is spelled that way already, nothing on the
/// way exists, or it is a UNC path (resolving one would reach the network
/// before approval, which CC never does: `fsOperations.ts:142`). Rust-only,
/// for the deny/ask matching in [`matching_rule_for_input`]. An ancestor too
/// long to open ([`can_open_path_this_long`]) is not resolved but kept in the
/// rest, so a very long path costs no `realpath` per level.
fn on_disk_spelling(absolute_path: &str) -> Option<String> {
    if absolute_path.starts_with("//") || absolute_path.starts_with("\\\\") {
        return None;
    }
    let mut current = Path::new(absolute_path);
    let mut rest = Vec::new();
    let resolved = loop {
        if can_open_path_this_long(current) {
            if let Ok(resolved) = crate::utils::fs_operations::native::realpath(current) {
                break resolved;
            }
        }
        rest.push(current.file_name()?);
        current = current.parent()?;
    };
    // NFC applies to what realpath returned, as `fsOperations.ts:525` does;
    // the part that does not exist yet stays as given.
    let mut spelling = PathBuf::from(resolved.to_string_lossy().nfc().collect::<String>());
    for part in rest.iter().rev() {
        spelling.push(part);
    }
    let spelling = spelling.to_string_lossy().into_owned();
    (spelling != absolute_path).then_some(spelling)
}

/// Whether a path this long can be opened, so that resolving it can name a
/// readable file. Unix: under `PATH_MAX` bytes (macOS `realpath` refuses a
/// longer input with ENAMETOOLONG; glibc may resolve one through links, but
/// no syscall opens a path that long). Windows: a WTF-8 length over three
/// bytes per unit of the 32,767-unit longest path holds more units than that.
fn can_open_path_this_long(path: &Path) -> bool {
    #[cfg(unix)]
    {
        path.as_os_str().len() < libc::PATH_MAX as usize
    }
    #[cfg(not(unix))]
    {
        path.as_os_str().len() <= 3 * crate::utils::ignore::MAX_PATH_UNITS
    }
}

/// Maps to CC `pathInWorkingPath(path, workingPath)`.
pub fn path_in_working_path(path: &str, working_path: &str) -> bool {
    let normalized_path = normalize_for_permission_comparison(&expand_permission_path(path));
    let normalized_working_path =
        normalize_for_permission_comparison(&expand_permission_path(working_path));
    normalized_path == normalized_working_path
        // CC filesystem.ts:731-742 relativePath treats filesystem roots as
        // ancestors too. Avoid adding a second slash to '/' or a drive root.
        || normalized_path.starts_with(&format!("{}/", normalized_working_path.trim_end_matches('/')))
}

/// Maps to CC `pathInAllowedWorkingPath(...)`.
pub fn path_in_allowed_working_path(
    path: &str,
    context: &ToolPermissionContext,
    precomputed_paths_to_check: Option<&[String]>,
) -> bool {
    // CC resolves a relative path against `getCwd()` later, in
    // `pathInWorkingPath` (`:710-711` `expandPath`); `paths_to_check` does it
    // up front, against one read for the whole synchronous call. Before
    // that, CC's `getPathsForPermissionCheck` (`fsOperations.ts:288-382`)
    // follows the symlinks of a relative path from the process cwd, as any
    // relative `fs` call does; here they are followed from this `cwd`.
    let cwd = crate::utils::cwd::get_cwd();
    let owned_paths;
    let paths = if let Some(paths) = precomputed_paths_to_check {
        paths
    } else {
        owned_paths = paths_to_check(path, &cwd);
        &owned_paths
    };
    let working_paths = all_working_directories(context)
        .into_iter()
        .flat_map(|working_directory| paths_to_check(&working_directory, &cwd))
        .collect::<Vec<_>>();
    paths.iter().all(|candidate| {
        working_paths
            .iter()
            .any(|working_path| path_in_working_path(candidate, working_path))
    })
}

fn has_suspicious_windows_path_pattern(path: &str) -> bool {
    use crate::utils::platform::{Platform, get_platform};
    if matches!(get_platform(), Platform::Windows | Platform::Wsl)
        && path.get(2..).is_some_and(|tail| tail.contains(':'))
    {
        return true;
    }
    SHORT_NAME_REGEX.is_match(path)
        || path.starts_with("\\\\?\\")
        || path.starts_with("\\\\.\\")
        || path.starts_with("//?/")
        || path.starts_with("//./")
        || TRAILING_DOT_SPACE_REGEX.is_match(path)
        || DOS_DEVICE_REGEX.is_match(path)
        || THREE_DOTS_COMPONENT_REGEX.is_match(path)
        // CC `:597`: `readOnlyCommandValidation`'s, Windows only — on POSIX a
        // leading `//` is left to the sensitive-file check (`:442`).
        || crate::utils::shell::read_only_command_validation::contains_vulnerable_unc_path(path)
}

/// Maps to CC `isClaudeSettingsPath(filePath)`.
pub fn is_claude_settings_path(file_path: &str, cwd: &Path) -> bool {
    let expanded = crate::utils::path::expand_path(file_path, Some(cwd))
        .unwrap_or_else(|_| PathBuf::from(file_path));
    let normalized = normalize_for_permission_comparison(&expanded.display().to_string());
    if normalized.ends_with("/.claude/settings.json")
        || normalized.ends_with("/.claude/settings.local.json")
    {
        return true;
    }
    crate::utils::settings::constants::get_enabled_setting_sources()
        .into_iter()
        .filter_map(crate::utils::settings::get_settings_file_path_for_source)
        .map(|path| normalize_for_permission_comparison(&path.display().to_string()))
        .any(|path| path == normalized)
}

/// Maps to: CC `isClaudeConfigFilePath(filePath)` (`filesystem.ts:225-242`).
/// `isClaudeSettingsPath` expands `filePath` against `getCwd()` (`:203`
/// `expandPath(filePath)`); the command, agent and skill directories are
/// under the original cwd (`:233-235`).
fn is_claude_config_file_path(file_path: &str) -> bool {
    if is_claude_settings_path(file_path, &crate::utils::cwd::get_cwd()) {
        return true;
    }
    let original_cwd = crate::bootstrap::state::get_original_cwd();
    ["commands", "agents", "skills"].iter().any(|directory| {
        path_in_working_path(
            file_path,
            &original_cwd
                .join(".claude")
                .join(directory)
                .display()
                .to_string(),
        )
    })
}

fn is_dangerous_file_path_to_auto_edit(path: &str) -> bool {
    // Maps to: CC filesystem.ts:435-489. Worktree storage is structural;
    // nested sensitive directories remain subject to the same check.
    if path.starts_with("\\\\") || path.starts_with("//") {
        return true;
    }
    let expanded = normalize_for_permission_comparison(&expand_permission_path(path));
    let segments: Vec<_> = expanded.split('/').collect();
    for (index, segment) in segments.iter().enumerate() {
        if DANGEROUS_DIRECTORIES.contains(segment) {
            if *segment == ".claude" && segments.get(index + 1) == Some(&"worktrees") {
                continue;
            }
            return true;
        }
    }
    segments
        .last()
        .is_some_and(|name| DANGEROUS_FILES.contains(name))
}

/// Maps to CC `checkPathSafetyForAutoEdit(...)`.
pub fn check_path_safety_for_auto_edit(
    path: &str,
    precomputed_paths_to_check: Option<&[String]>,
) -> PathSafetyForAutoEdit {
    let owned_paths;
    let paths = if let Some(paths) = precomputed_paths_to_check {
        paths
    } else {
        // CC `filesystem.ts:627-628` `getPathsForPermissionCheck(path)`.
        owned_paths = paths_to_check(path, &crate::utils::cwd::get_cwd());
        &owned_paths
    };
    if paths
        .iter()
        .any(|candidate| has_suspicious_windows_path_pattern(candidate))
    {
        return PathSafetyForAutoEdit::Unsafe {
            message: format!(
                "Claude requested permissions to write to {path}, which contains a suspicious Windows path pattern that requires manual approval."
            ),
            classifier_approvable: false,
        };
    }
    if paths
        .iter()
        .any(|candidate| is_claude_config_file_path(candidate))
    {
        return PathSafetyForAutoEdit::Unsafe {
            message: format!(
                "Claude requested permissions to write to {path}, but you haven't granted it yet."
            ),
            classifier_approvable: true,
        };
    }
    if paths
        .iter()
        .any(|candidate| is_dangerous_file_path_to_auto_edit(candidate))
    {
        return PathSafetyForAutoEdit::Unsafe {
            message: format!(
                "Claude requested permissions to edit {path} which is a sensitive file."
            ),
            classifier_approvable: true,
        };
    }
    PathSafetyForAutoEdit::Safe
}

/// Maps to CC `checkEditableInternalPath(...)`.
pub(crate) fn check_editable_internal_path(
    path: &str,
    cwd: &Path,
) -> Option<PermissionDecisionReason> {
    let normalized = normalize_permission_path_buf(Path::new(path));
    if is_session_plan_file(&normalized) {
        return Some(PermissionDecisionReason::Other {
            reason: "Plan files for current session are allowed for writing".to_string(),
        });
    }
    if is_scratchpad_path(&normalized) {
        return Some(PermissionDecisionReason::Other {
            reason: "Scratchpad files for current session are allowed for writing".to_string(),
        });
    }
    // CC `filesystem.ts:1520-1551`: the template-job carve-out exists under
    // `feature('TEMPLATES')`, off in the production build.
    if feature_enabled(FeatureFlag::Templates)
        && let Some(job_dir) = crate::utils::process_env::var_os("CLAUDE_JOB_DIR")
            .as_deref()
            .truthy()
            .map(PathBuf::from)
    {
        let jobs_root = crate::utils::env_utils::get_claude_config_home_dir().join("jobs");
        let job_forms = paths_to_check(&job_dir.display().to_string(), cwd);
        let jobs_root_forms = paths_to_check(&jobs_root.display().to_string(), cwd);
        let job_dir_is_trusted = job_forms.iter().all(|job_form| {
            jobs_root_forms.iter().any(|root_form| {
                normalize_for_permission_comparison(job_form)
                    != normalize_for_permission_comparison(root_form)
                    && path_in_working_path(job_form, root_form)
            })
        });
        if job_dir_is_trusted {
            let target_forms = paths_to_check(&normalized.display().to_string(), cwd);
            if target_forms.iter().all(|target| {
                job_forms
                    .iter()
                    .any(|job| path_in_working_path(target, job))
            }) {
                return Some(PermissionDecisionReason::Other {
                    reason: "Job directory files for current job are allowed for writing"
                        .to_string(),
                });
            }
        }
    }
    if crate::tools::agent_tool::agent_memory::is_agent_memory_path(&normalized, cwd) {
        return Some(PermissionDecisionReason::Other {
            reason: "Agent memory files are allowed for writing".to_string(),
        });
    }
    if !crate::memdir::paths::has_auto_mem_path_override()
        && crate::memdir::paths::is_auto_mem_path(&normalized)
    {
        return Some(PermissionDecisionReason::Other {
            reason: "auto memory files are allowed for writing".to_string(),
        });
    }
    if normalize_for_permission_comparison(&normalized.display().to_string())
        == normalize_for_permission_comparison(
            &crate::bootstrap::state::get_original_cwd()
                .join(".claude")
                .join("launch.json")
                .display()
                .to_string(),
        )
    {
        return Some(PermissionDecisionReason::Other {
            reason: "Preview launch config is allowed for writing".to_string(),
        });
    }
    None
}

/// Maps to CC `checkReadableInternalPath(...)` (:1611-1777).
/// Callers pass the async-context cwd; this does not consult the process cwd.
pub(crate) fn check_readable_internal_path(
    path: &str,
    cwd: &Path,
) -> Option<PermissionDecisionReason> {
    let normalized = normalize_permission_path_buf(Path::new(path));
    let session_memory_dir = normalize_permission_path_buf(
        crate::utils::session_storage::get_project_dir(&cwd.display().to_string())
            .join(crate::bootstrap::state::get_session_id())
            .join("session-memory"),
    );
    if normalized == session_memory_dir || normalized.starts_with(&session_memory_dir) {
        return Some(PermissionDecisionReason::Other {
            reason: "Session memory files are allowed for reading".to_string(),
        });
    }
    let project_dir = normalize_permission_path_buf(
        crate::utils::session_storage::get_project_dir(&cwd.display().to_string()),
    );
    if normalized == project_dir || normalized.starts_with(&project_dir) {
        return Some(PermissionDecisionReason::Other {
            reason: "Project directory files are allowed for reading".to_string(),
        });
    }
    if is_session_plan_file(&normalized) {
        return Some(PermissionDecisionReason::Other {
            reason: "Plan files for current session are allowed for reading".to_string(),
        });
    }
    let tool_results_dir =
        normalize_permission_path_buf(crate::utils::tool_result_storage::get_tool_results_dir());
    if normalized == tool_results_dir || normalized.starts_with(&tool_results_dir) {
        return Some(PermissionDecisionReason::Other {
            reason: "Tool result files are allowed for reading".to_string(),
        });
    }
    if is_scratchpad_path(&normalized) {
        return Some(PermissionDecisionReason::Other {
            reason: "Scratchpad files for current session are allowed for reading".to_string(),
        });
    }
    if normalized.starts_with(normalize_permission_path_buf(get_project_temp_dir())) {
        return Some(PermissionDecisionReason::Other {
            reason: "Project temp directory files are allowed for reading".to_string(),
        });
    }
    if crate::tools::agent_tool::agent_memory::is_agent_memory_path(&normalized, cwd) {
        return Some(PermissionDecisionReason::Other {
            reason: "Agent memory files are allowed for reading".to_string(),
        });
    }
    if crate::memdir::paths::is_auto_mem_path(&normalized) {
        return Some(PermissionDecisionReason::Other {
            reason: "auto memory files are allowed for reading".to_string(),
        });
    }

    let config_home = crate::utils::env_utils::get_claude_config_home_dir();
    let tasks_dir = normalize_permission_path_buf(config_home.join("tasks"));
    if normalized == tasks_dir || normalized.starts_with(&tasks_dir) {
        return Some(PermissionDecisionReason::Other {
            reason: "Task files are allowed for reading".to_string(),
        });
    }
    let teams_dir = normalize_permission_path_buf(config_home.join("teams"));
    if normalized == teams_dir || normalized.starts_with(&teams_dir) {
        return Some(PermissionDecisionReason::Other {
            reason: "Team files are allowed for reading".to_string(),
        });
    }
    let bundled_skills_root = normalize_permission_path_buf(get_bundled_skills_root());
    if normalized.starts_with(&bundled_skills_root) && normalized != bundled_skills_root {
        return Some(PermissionDecisionReason::Other {
            reason: "Bundled skill reference files are allowed for reading".to_string(),
        });
    }
    None
}

/// Maps to CC `isScratchpadEnabled()`.
pub fn is_scratchpad_enabled() -> bool {
    feature_enabled(FeatureFlag::Scratchpad)
}

/// Maps to CC `getClaudeTempDirName()` (`filesystem.ts:307-315`).
pub fn get_claude_temp_dir_name() -> String {
    use crate::utils::platform::{Platform, get_platform};
    if get_platform() == Platform::Windows {
        return "claude".to_string();
    }
    // Use UID to create per-user directories, preventing permission conflicts
    // when multiple users share the same /tmp directory
    format!("claude-{}", current_uid())
}

/// Cometix forward-port of CC 2.1.285's check of its per-uid temp root
/// (user, 10-03), used by `/copy` and the sandbox temp directory. Opens the
/// directory without following a symlink and requires the user's own uid,
/// fixing a mode other than 0700. A directory owned by someone else is
/// accepted, with a warning, when running as root in a container
/// (`CLAUDE_CODE_CONTAINER_ID`, trimmed as 2.1.285's environment reads are).
#[cfg(unix)]
pub(crate) fn verify_owned_temp_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
    const HINT: &str =
        "Set CLAUDE_CODE_TMPDIR to a directory you control, or ask an administrator to remove it.";
    let uid = current_uid();
    let shown = dir.display();
    // `e.replace(/[\/]+$/, "") || e`
    let bytes = dir.as_os_str().as_bytes();
    let path = match bytes.iter().rposition(|byte| *byte != b'/') {
        Some(last) => Path::new(std::ffi::OsStr::from_bytes(&bytes[..=last])),
        None => dir,
    };
    let directory = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(directory) => directory,
        Err(error) => {
            return Err(match error.raw_os_error() {
                Some(libc::ELOOP | libc::ENOTDIR) => std::io::Error::other(format!(
                    "Temp directory {shown} is not a directory (may be an attacker-planted symlink). Refusing to use it. {HINT}"
                )),
                Some(libc::EACCES) => match std::fs::symlink_metadata(path)
                    .ok()
                    .map(|metadata| metadata.uid())
                    .filter(|owner| *owner != uid)
                {
                    Some(owner) => std::io::Error::other(format!(
                        "Temp directory {shown} is owned by uid {owner}, expected {uid}. Refusing to use it \u{2014} another user may have pre-created it. {HINT}"
                    )),
                    None => std::io::Error::other(format!(
                        "Temp directory {shown} is not readable (its mode may have been altered, or a path component denies search). Refusing to use it \u{2014} restore its permissions (chmod 0700) or remove it. {HINT}"
                    )),
                },
                _ => error,
            });
        }
    };
    let metadata = directory.metadata()?;
    if metadata.uid() != uid {
        if uid == 0
            && crate::utils::process_env::var("CLAUDE_CODE_CONTAINER_ID")
                .map(|value| value.trim().to_owned())
                .truthy()
                .is_some()
        {
            // `logForDiagnosticsNoPII('warn', 'tempdir_owner_mismatch', …)`;
            // `diagLogs.ts` is not ported, so this goes to the debug log.
            crate::utils::debug::log_for_debugging(&format!(
                "tempdir_owner_mismatch: observed uid {}",
                metadata.uid()
            ));
            return Ok(());
        }
        return Err(std::io::Error::other(format!(
            "Temp directory {shown} is owned by uid {}, expected {uid}. Refusing to use it \u{2014} another user may have pre-created it. {HINT}",
            metadata.uid()
        )));
    }
    if metadata.mode() & 0o777 != 0o700 {
        directory.set_permissions(std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Maps to CC `getClaudeTempDir()` (`filesystem.ts:331-346`), memoized: the
/// per-user temp directory under `CLAUDE_CODE_TMPDIR || (Windows ? tmpdir() :
/// '/tmp')` with the base's symlinks resolved (`/tmp` is `/private/tmp` on
/// macOS), with a trailing separator.
///
/// Test builds compute it on every call: under `cargo test` a directory fixed
/// by the first test would take every later test's writes, into the real
/// per-user temp directory.
pub fn get_claude_temp_dir() -> PathBuf {
    #[cfg(not(test))]
    {
        static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        DIR.get_or_init(claude_temp_dir).clone()
    }
    #[cfg(test)]
    claude_temp_dir()
}

/// The body of [`get_claude_temp_dir`].
fn claude_temp_dir() -> PathBuf {
    use crate::utils::platform::{Platform, get_platform};
    let base_tmp_dir = crate::utils::process_env::var_os("CLAUDE_CODE_TMPDIR")
        .as_deref()
        .truthy()
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if get_platform() == Platform::Windows {
                crate::utils::node_os::tmpdir()
            } else {
                PathBuf::from("/tmp")
            }
        });
    // Resolve symlinks in the base temp directory (e.g., /tmp -> /private/tmp
    // on macOS) so the path matches resolved paths in permission checks.
    let resolved = crate::utils::fs_operations::get_fs_implementation()
        .realpath_sync(&base_tmp_dir)
        .unwrap_or(base_tmp_dir);
    let mut dir = crate::utils::fs_operations::native::join_path(
        &resolved,
        Path::new(&get_claude_temp_dir_name()),
    )
    .into_os_string();
    dir.push(std::path::MAIN_SEPARATOR_STR);
    PathBuf::from(dir)
}

/// Maps to CC `getBundledSkillsRoot()` (:365-369). The process-random nonce
/// is the load-bearing defense against pre-created shared-temp symlink trees:
/// `randomBytes(16).toString('hex')`, 128 random bits as 32 hex chars.
pub fn get_bundled_skills_root() -> PathBuf {
    static ROOT: LazyLock<PathBuf> = LazyLock::new(|| {
        let mut nonce = [0_u8; 16];
        getrandom::fill(&mut nonce).expect("crypto.randomBytes failed");
        let nonce: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
        get_claude_temp_dir()
            .join("bundled-skills")
            .join(env!("CARGO_PKG_VERSION"))
            .join(nonce)
    });
    ROOT.clone()
}

/// Maps to CC `getProjectTempDir()` (`filesystem.ts:376-378`):
/// `join(getClaudeTempDir(), sanitizePath(getOriginalCwd())) + sep`.
pub fn get_project_temp_dir() -> PathBuf {
    let mut dir = crate::utils::fs_operations::native::join_path(
        &get_claude_temp_dir(),
        Path::new(&crate::utils::session_storage::sanitize_path(
            &crate::bootstrap::state::get_original_cwd().to_string_lossy(),
        )),
    )
    .into_os_string();
    dir.push(std::path::MAIN_SEPARATOR_STR);
    PathBuf::from(dir)
}

/// Maps to CC `getScratchpadDir()`.
pub fn get_scratchpad_dir() -> PathBuf {
    get_project_temp_dir()
        .join(crate::bootstrap::state::get_session_id())
        .join("scratchpad")
}

/// Maps to CC `ensureScratchpadDir()`.
pub fn ensure_scratchpad_dir() -> anyhow::Result<PathBuf> {
    if !is_scratchpad_enabled() {
        anyhow::bail!("Scratchpad directory feature is not enabled");
    }
    let scratchpad_dir = get_scratchpad_dir();
    futures::executor::block_on(
        crate::utils::fs_operations::get_fs_implementation().mkdir(&scratchpad_dir, Some(0o700)),
    )?;
    Ok(scratchpad_dir)
}

/// Maps to CC `isScratchpadPath(...)`.
pub fn is_scratchpad_path(path: impl AsRef<Path>) -> bool {
    if !is_scratchpad_enabled() {
        return false;
    }
    let scratchpad_dir = normalize_internal_path(get_scratchpad_dir());
    let normalized_path = normalize_internal_path(path.as_ref());
    normalized_path == scratchpad_dir || normalized_path.starts_with(&scratchpad_dir)
}

/// Maps to CC `allWorkingDirectories(context)`.
pub fn all_working_directories(context: &ToolPermissionContext) -> Vec<String> {
    let mut directories = vec![
        crate::bootstrap::state::get_original_cwd()
            .display()
            .to_string(),
    ];
    for directory in context.additional_working_directories.keys() {
        if !directories.contains(directory) {
            directories.push(directory.clone());
        }
    }
    directories
}

/// Maps to CC `getSessionMemoryDir()` (`filesystem.ts:261-263`):
/// `getProjectDir(getCwd())`.
pub fn get_session_memory_dir() -> PathBuf {
    crate::utils::session_storage::get_project_dir(
        &crate::utils::cwd::get_cwd().display().to_string(),
    )
    .join(crate::bootstrap::state::get_session_id())
    .join("session-memory")
}

/// Maps to CC `getSessionMemoryPath()`.
pub fn get_session_memory_path() -> PathBuf {
    get_session_memory_dir().join("summary.md")
}

/// Maps to CC `isSessionMemoryPath(...)`.
pub fn is_session_memory_path(path: impl AsRef<Path>) -> bool {
    let directory = normalize_internal_path(get_session_memory_dir());
    let path = normalize_internal_path(path.as_ref());
    path == directory || path.starts_with(directory)
}

/// Maps to CC `isProjectDirPath(...)` (`filesystem.ts:284-291`):
/// `getProjectDir(getCwd())`.
pub fn is_project_dir_path(path: impl AsRef<Path>) -> bool {
    let directory = normalize_internal_path(crate::utils::session_storage::get_project_dir(
        &crate::utils::cwd::get_cwd().display().to_string(),
    ));
    let path = normalize_internal_path(path.as_ref());
    path == directory || path.starts_with(directory)
}

/// CC `filesystem.ts:276`, `:287`, `:419`: `normalize(absolutePath)`, Node
/// `path.normalize` — `..` segments resolve lexically and nothing is read
/// from disk. Resolving links here would grant the session-memory,
/// project-dir and scratchpad exemptions to an outside path reached through
/// a link into them, and on Windows std `canonicalize`'s `\\?\` would never
/// match the literal directory.
fn normalize_internal_path(path: impl AsRef<Path>) -> PathBuf {
    use crate::utils::fs_operations::path::SugarPath;
    path.as_ref().normalize().into_owned()
}

/// `process.getuid?.() ?? 0`.
#[cfg(unix)]
pub(crate) fn current_uid() -> u32 {
    unsafe extern "C" {
        fn getuid() -> u32;
    }
    // SAFETY: `getuid` has no preconditions.
    unsafe { getuid() }
}

#[cfg(not(unix))]
pub(crate) fn current_uid() -> u32 {
    0
}

/// Maps to: CC `getPathsForPermissionCheck(path)` (`fsOperations.ts:288-382`)
/// as the permission checks call it, on `tool.getPath(input)`.
///
/// CC keeps the path as given first, only `~` and `~/` expanded
/// (`:291-302`), and returns just that for a UNC path (`:306-308`; here a
/// narrower stop, below). The checks read that form: a leading `//` is a UNC read or a sensitive
/// file (`filesystem.ts:442`, `:1054-1063`), `hasSuspiciousWindowsPathPattern`
/// sees the trailing space of `<cwd>/a ` that `expandPath` would trim. CC's
/// other checks resolve a relative path against `getCwd()` themselves, each
/// through `expandPath`. CC follows the symlinks of a relative path from the
/// process cwd, as any relative `fs` call does; here the path is expanded
/// against `cwd` first and followed from there, and those forms come after
/// the given one.
pub(crate) fn paths_to_check(path: &str, cwd: &Path) -> Vec<String> {
    let home = || {
        PathBuf::from(
            crate::utils::node_os::homedir()
                .to_string_lossy()
                .nfc()
                .collect::<String>(),
        )
    };
    let as_given = if path == "~" {
        home().display().to_string()
    } else if let Some(rest) = path.strip_prefix("~/") {
        crate::utils::fs_operations::native::join_path(&home(), Path::new(rest))
            .display()
            .to_string()
    } else {
        path.to_string()
    };
    let expanded = crate::utils::path::expand_path(path, Some(cwd))
        .unwrap_or_else(|_| std::path::PathBuf::from(path));
    // DEVIATION(SECURITY): CC stops at the given form of any `//` or `\\`
    // path. Here only while the expanded path still names one (Windows),
    // where the stop keeps the check off the network. On POSIX `//proj/x` is
    // `/proj/x`, and its symlinks are followed as any other path's, so a deny
    // on what it links to still holds.
    let unc = |form: &str| form.starts_with("//") || form.starts_with("\\\\");
    if unc(&as_given) && unc(&expanded.display().to_string()) {
        return vec![as_given];
    }
    let mut forms = vec![as_given];
    for form in crate::utils::fs_operations::get_paths_for_permission_check(&expanded) {
        let form = form.display().to_string();
        if !forms.contains(&form) {
            forms.push(form);
        }
    }
    forms
}

fn claude_folder_session_allow_rule(
    path: &str,
    context: &ToolPermissionContext,
    cwd: &Path,
) -> Option<PermissionRule> {
    let mut session_context = context.clone();
    session_context
        .always_allow_rules
        .retain(|source, _| *source == PermissionRuleSource::Session);
    let rule = matching_rule_for_input(
        path,
        &session_context,
        FilePermissionType::Edit,
        PermissionBehavior::Allow,
        cwd,
    )?;
    let content = rule.rule_value.rule_content.as_deref()?;
    let project_prefix = "/.claude/**".trim_end_matches("**");
    let global_prefix = "~/.claude/**".trim_end_matches("**");
    ((content.starts_with(project_prefix) || content.starts_with(global_prefix))
        && !content.contains("..")
        && content.ends_with("/**"))
    .then_some(rule)
}

/// Maps to CC `getClaudeSkillScope(filePath)`.
pub fn get_claude_skill_scope(file_path: &str) -> Option<(String, String)> {
    let absolute = crate::utils::path::expand_path(file_path, None).ok()?;
    let absolute = absolute.display().to_string().replace('\\', "/");
    let bases = [
        (
            crate::bootstrap::state::get_original_cwd()
                .join(".claude")
                .join("skills"),
            "/.claude/skills/",
        ),
        (
            crate::utils::node_os::homedir()
                .join(".claude")
                .join("skills"),
            "~/.claude/skills/",
        ),
    ];
    for (base, prefix) in bases {
        let base = crate::utils::path::expand_path(&base.display().to_string(), None)
            .ok()?
            .display()
            .to_string()
            .replace('\\', "/");
        let expected_prefix = format!("{}/", base.trim_end_matches('/'));
        if !absolute
            .to_lowercase()
            .starts_with(&expected_prefix.to_lowercase())
        {
            continue;
        }
        let rest = &absolute[expected_prefix.len()..];
        let (skill_name, _) = rest.split_once('/')?;
        if skill_name.is_empty()
            || skill_name == "."
            || skill_name.contains("..")
            || skill_name
                .chars()
                .any(|character| matches!(character, '*' | '?' | '[' | ']'))
        {
            return None;
        }
        return Some((skill_name.to_string(), format!("{prefix}{skill_name}/**")));
    }
    None
}

/// Maps to: CC `utils/permissions/filesystem.ts:1414-1474#generateSuggestions`.
pub fn generate_suggestions(
    file_path: &str,
    operation_type: FilesystemOperationType,
    context: &ToolPermissionContext,
    precomputed_paths_to_check: Option<&[String]>,
) -> Vec<PermissionUpdate> {
    let is_outside_working_dir =
        !path_in_allowed_working_path(file_path, context, precomputed_paths_to_check);

    if operation_type == FilesystemOperationType::Read && is_outside_working_dir {
        // `getDirectoryForPath` is absolute (`utils/path.ts`, `expandPath`
        // against `getCwd()`), so no further cwd read resolves it.
        let directory = crate::utils::path::get_directory_for_path(file_path);
        return paths_to_check(&directory, &crate::utils::cwd::get_cwd())
            .into_iter()
            .filter_map(|directory| {
                crate::utils::permissions::permission_update::create_read_rule_suggestion(
                    &directory,
                    PermissionUpdateDestination::Session,
                )
            })
            .collect();
    }

    let should_suggest_accept_edits =
        matches!(context.mode, PermissionMode::Default | PermissionMode::Plan);
    if matches!(
        operation_type,
        FilesystemOperationType::Write | FilesystemOperationType::Create
    ) {
        let mut updates = if should_suggest_accept_edits {
            vec![PermissionUpdate::SetMode {
                destination: PermissionUpdateDestination::Session,
                mode: PermissionMode::AcceptEdits,
            }]
        } else {
            Vec::new()
        };
        if is_outside_working_dir {
            let directory = crate::utils::path::get_directory_for_path(file_path);
            updates.push(PermissionUpdate::AddDirectories {
                destination: PermissionUpdateDestination::Session,
                directories: paths_to_check(&directory, &crate::utils::cwd::get_cwd()),
            });
        }
        return updates;
    }

    if should_suggest_accept_edits {
        vec![PermissionUpdate::SetMode {
            destination: PermissionUpdateDestination::Session,
            mode: PermissionMode::AcceptEdits,
        }]
    } else {
        Vec::new()
    }
}

/// Maps to: CC `utils/permissions/filesystem.ts#checkReadPermissionForTool`.
///
/// Rust adaptation: callers pass the path already derived from the Tool's
/// `getPath(input)` together with the exact async-context cwd. The path is
/// used as given, as CC uses it (`:1041-1048`): Grep's `path || getCwd()` is
/// not expanded, so a `//` it starts with is asked about as a UNC read, and
/// the messages name the path the way the tool was given it.
pub fn check_read_permission_for_tool(
    path: &str,
    input: &serde_json::Value,
    context: &ToolPermissionContext,
    cwd: &Path,
) -> PermissionResult {
    // CC filesystem.ts:667-674: only original cwd and explicit additional
    // working directories authorize reads. Async-context cwd resolves paths;
    // carrying that value does not grant access to an additional root.
    let paths_to_check = paths_to_check(path, cwd);

    // DEVIATION(SECURITY): CC asks about a UNC path and a suspicious Windows
    // pattern (`:1050-1079`) before it looks at the deny and ask rules
    // (`:1081-1122`). Those two asks are not rule asks, so bypass mode
    // allows them, and auto mode allows Grep and Glob without the
    // classifier: a path spelled to trip them — `/proj/.env/.`, a trailing
    // space, a leading `//` — read what a rule denies. The rules come first.
    for candidate in &paths_to_check {
        if let Some(rule) = matching_rule_for_input(
            candidate,
            context,
            FilePermissionType::Read,
            PermissionBehavior::Deny,
            cwd,
        ) {
            return PermissionResult::Deny {
                message: format!("Permission to read {path} has been denied."),
                decision_reason: PermissionDecisionReason::Rule { rule },
                tool_use_id: None,
            };
        }
    }
    for candidate in &paths_to_check {
        if let Some(rule) = matching_rule_for_input(
            candidate,
            context,
            FilePermissionType::Read,
            PermissionBehavior::Ask,
            cwd,
        ) {
            return PermissionResult::Ask {
                message: format!(
                    "Claude requested permissions to read from {path}, but you haven't granted it yet."
                ),
                updated_input: None,
                suggestions: Vec::new(),
                decision_reason: Some(PermissionDecisionReason::Rule { rule }),
                blocked_path: None,
                metadata: None,
                is_bash_security_check_for_misparsing: false,
                pending_classifier_check: None,
                content_blocks: Vec::new(),
            };
        }
    }

    // CC `:1054`: the prefix itself, on every platform.
    for candidate in &paths_to_check {
        if candidate.starts_with("\\\\") || candidate.starts_with("//") {
            return PermissionResult::Ask {
                message: format!(
                    "Claude requested permissions to read from {path}, which appears to be a UNC path that could access network resources."
                ),
                updated_input: None,
                suggestions: Vec::new(),
                decision_reason: Some(PermissionDecisionReason::Other {
                    reason: "UNC path detected (defense-in-depth check)".to_string(),
                }),
                blocked_path: None,
                metadata: None,
                is_bash_security_check_for_misparsing: false,
                pending_classifier_check: None,
                content_blocks: Vec::new(),
            };
        }
    }
    for candidate in &paths_to_check {
        if has_suspicious_windows_path_pattern(candidate) {
            return PermissionResult::Ask {
                message: format!(
                    "Claude requested permissions to read from {path}, which contains a suspicious Windows path pattern that requires manual approval."
                ),
                updated_input: None,
                suggestions: Vec::new(),
                decision_reason: Some(PermissionDecisionReason::Other {
                    reason: "Path contains suspicious Windows-specific patterns (alternate data streams, short names, long path prefixes, or three or more consecutive dots) that require manual verification".to_string(),
                }),
                blocked_path: None,
                metadata: None,
                is_bash_security_check_for_misparsing: false,
                pending_classifier_check: None,
                content_blocks: Vec::new(),
            };
        }
    }

    let edit_result = check_write_permission_for_tool(path, input, context, cwd);
    if matches!(edit_result, PermissionResult::Allow { .. }) {
        return edit_result;
    }

    if path_in_allowed_working_path(path, context, Some(&paths_to_check)) {
        return PermissionResult::Allow {
            updated_input: Some(input.clone()),
            user_modified: None,
            decision_reason: Some(PermissionDecisionReason::Mode {
                mode: PermissionMode::Default,
            }),
            tool_use_id: None,
            accept_feedback: None,
            content_blocks: Vec::new(),
        };
    }

    // CC `:1154` `expandPath(path)`.
    let absolute_path = crate::utils::path::expand_path(path, Some(cwd))
        .map_or_else(|_| path.to_string(), |path| path.display().to_string());
    if let Some(decision_reason) = check_readable_internal_path(&absolute_path, cwd) {
        return PermissionResult::Allow {
            updated_input: Some(input.clone()),
            user_modified: None,
            decision_reason: Some(decision_reason),
            tool_use_id: None,
            accept_feedback: None,
            content_blocks: Vec::new(),
        };
    }

    if let Some(rule) = matching_rule_for_input(
        path,
        context,
        FilePermissionType::Read,
        PermissionBehavior::Allow,
        cwd,
    ) {
        return PermissionResult::Allow {
            updated_input: Some(input.clone()),
            user_modified: None,
            decision_reason: Some(PermissionDecisionReason::Rule { rule }),
            tool_use_id: None,
            accept_feedback: None,
            content_blocks: Vec::new(),
        };
    }

    PermissionResult::Ask {
        message: format!(
            "Claude requested permissions to read from {path}, but you haven't granted it yet."
        ),
        updated_input: None,
        suggestions: generate_suggestions(
            path,
            FilesystemOperationType::Read,
            context,
            Some(&paths_to_check),
        ),
        decision_reason: Some(PermissionDecisionReason::WorkingDir {
            reason: "Path is outside allowed working directories".to_string(),
        }),
        blocked_path: None,
        metadata: None,
        is_bash_security_check_for_misparsing: false,
        pending_classifier_check: None,
        content_blocks: Vec::new(),
    }
}

/// Maps to CC `checkWritePermissionForTool(...)`.
///
/// Rust adaptation: the source receives the generic Tool solely to call
/// `getPath(input)`. Rust callers pass that already-derived path and structured
/// input explicitly; policy ordering and the returned decision remain here.
pub fn check_write_permission_for_tool(
    path: &str,
    input: &serde_json::Value,
    context: &ToolPermissionContext,
    cwd: &Path,
) -> PermissionResult {
    let paths_to_check = paths_to_check(path, cwd);

    for path_to_check in &paths_to_check {
        if let Some(rule) = matching_rule_for_input(
            path_to_check,
            context,
            FilePermissionType::Edit,
            PermissionBehavior::Deny,
            cwd,
        ) {
            return PermissionResult::Deny {
                message: format!("Permission to edit {path} has been denied."),
                decision_reason: PermissionDecisionReason::Rule { rule },
                tool_use_id: None,
            };
        }
    }

    if let Some(decision_reason) = check_editable_internal_path(
        &crate::utils::path::expand_path(path, Some(cwd))
            .unwrap_or_else(|_| PathBuf::from(path))
            .display()
            .to_string(),
        cwd,
    ) {
        return PermissionResult::Allow {
            updated_input: Some(input.clone()),
            user_modified: None,
            decision_reason: Some(decision_reason),
            tool_use_id: None,
            accept_feedback: None,
            content_blocks: Vec::new(),
        };
    }

    if let Some(rule) = claude_folder_session_allow_rule(path, context, cwd) {
        return PermissionResult::Allow {
            updated_input: Some(input.clone()),
            user_modified: None,
            decision_reason: Some(PermissionDecisionReason::Rule { rule }),
            tool_use_id: None,
            accept_feedback: None,
            content_blocks: Vec::new(),
        };
    }

    match check_path_safety_for_auto_edit(path, Some(&paths_to_check)) {
        PathSafetyForAutoEdit::Unsafe {
            message,
            classifier_approvable,
        } => {
            let suggestions = get_claude_skill_scope(path)
                .map(|(_, pattern)| {
                    vec![PermissionUpdate::AddRules {
                        destination: PermissionUpdateDestination::Session,
                        behavior: PermissionBehavior::Allow,
                        rules: vec![crate::types::permissions::PermissionRuleValue::new(
                            "Edit",
                            Some(pattern),
                        )],
                    }]
                })
                .unwrap_or_else(|| {
                    generate_suggestions(
                        path,
                        FilesystemOperationType::Write,
                        context,
                        Some(&paths_to_check),
                    )
                });
            return PermissionResult::Ask {
                suggestions,
                updated_input: None,
                decision_reason: Some(PermissionDecisionReason::SafetyCheck {
                    reason: message.clone(),
                    classifier_approvable,
                }),
                message,
                blocked_path: None,
                metadata: None,
                is_bash_security_check_for_misparsing: false,
                pending_classifier_check: None,
                content_blocks: Vec::new(),
            };
        }
        PathSafetyForAutoEdit::Safe => {}
    }

    for path_to_check in &paths_to_check {
        if let Some(rule) = matching_rule_for_input(
            path_to_check,
            context,
            FilePermissionType::Edit,
            PermissionBehavior::Ask,
            cwd,
        ) {
            return PermissionResult::Ask {
                message: format!(
                    "Claude requested permissions to write to {path}, but you haven't granted it yet."
                ),
                updated_input: None,
                decision_reason: Some(PermissionDecisionReason::Rule { rule }),
                suggestions: Vec::new(),
                blocked_path: None,
                metadata: None,
                is_bash_security_check_for_misparsing: false,
                pending_classifier_check: None,
                content_blocks: Vec::new(),
            };
        }
    }

    let is_in_working_dir = path_in_allowed_working_path(path, context, Some(&paths_to_check));
    if context.mode == PermissionMode::AcceptEdits && is_in_working_dir {
        return PermissionResult::Allow {
            updated_input: Some(input.clone()),
            user_modified: None,
            decision_reason: Some(PermissionDecisionReason::Mode { mode: context.mode }),
            tool_use_id: None,
            accept_feedback: None,
            content_blocks: Vec::new(),
        };
    }

    if let Some(rule) = matching_rule_for_input(
        path,
        context,
        FilePermissionType::Edit,
        PermissionBehavior::Allow,
        cwd,
    ) {
        return PermissionResult::Allow {
            updated_input: Some(input.clone()),
            user_modified: None,
            decision_reason: Some(PermissionDecisionReason::Rule { rule }),
            tool_use_id: None,
            accept_feedback: None,
            content_blocks: Vec::new(),
        };
    }

    PermissionResult::Ask {
        message: format!(
            "Claude requested permissions to write to {path}, but you haven't granted it yet."
        ),
        updated_input: None,
        suggestions: generate_suggestions(
            path,
            FilesystemOperationType::Write,
            context,
            Some(&paths_to_check),
        ),
        decision_reason: (!is_in_working_dir).then(|| PermissionDecisionReason::WorkingDir {
            reason: "Path is outside allowed working directories".to_string(),
        }),
        blocked_path: None,
        metadata: None,
        is_bash_security_check_for_misparsing: false,
        pending_classifier_check: None,
        content_blocks: Vec::new(),
    }
}

/// Maps to CC `utils/permissions/filesystem.ts#isSessionPlanFile:245-255`.
pub fn is_session_plan_file(path: impl AsRef<Path>) -> bool {
    is_session_plan_file_for_session_with_settings(
        None,
        &crate::bootstrap::state::get_session_id(),
        path,
    )
}

/// Existing Rust settings/session injection adapter for the same source
/// predicate. Production uses the memoized global resolver; tests can supply
/// their settings without replacing process-wide initial settings.
fn is_session_plan_file_for_session_with_settings(
    settings: Option<&crate::utils::settings::types::SettingsJson>,
    session_id: &str,
    path: impl AsRef<Path>,
) -> bool {
    let plans_dir = match settings {
        Some(settings) => crate::utils::plans::get_plans_directory_with_settings(settings),
        None => crate::utils::plans::get_plans_directory(),
    };
    let expected_prefix = plans_dir.join(crate::utils::plans::get_plan_slug(Some(session_id)));
    let normalized_path = normalize_permission_path_buf(path);
    let normalized_text = normalized_path.to_string_lossy();
    normalized_text.starts_with(expected_prefix.to_string_lossy().as_ref())
        && normalized_text.ends_with(".md")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::permissions::PermissionRuleValue;
    use crate::utils::test_env::{EnvVarGuard, PinnedProjectDir, TEST_ENV_LOCK, TempProjectDir};

    fn session_deny(tool: &str, pattern: &str) -> ToolPermissionContext {
        let mut context = ToolPermissionContext::default();
        context.always_deny_rules.insert(
            PermissionRuleSource::Session,
            vec![PermissionRuleValue::new(tool, Some(pattern.to_string()))],
        );
        context
    }

    /// CC `filesystem.ts:989`: npm `ignore` 7.0.5 matches case-insensitively
    /// by default (Node: `ignore().add(['secrets/**']).ignores('SECRETS/a.pem')`
    /// is true), on every platform and whether or not the path exists.
    #[test]
    fn rule_matching_ignores_case_like_official_ignore_package() {
        let cwd = PathBuf::from("/workspace/project");
        let context = session_deny("Read", "secrets/**");
        for path in [
            "/workspace/project/SECRETS/key.pem",
            "/workspace/project/Secrets/a/b",
        ] {
            assert!(
                matching_rule_for_input(
                    path,
                    &context,
                    FilePermissionType::Read,
                    PermissionBehavior::Deny,
                    &cwd,
                )
                .is_some(),
                "{path}"
            );
        }
    }

    /// A Read path 1000 directories deep (the file need not exist) under
    /// deny rules, matched on a 64 KiB stack: the rule matching walks the
    /// parent directories without one stack frame per level, a rule on none
    /// of them leaves the path alone and a rule on a parent still denies it.
    #[test]
    fn deny_rules_match_a_very_deep_path_without_exhausting_the_stack() {
        let results = std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(|| {
                let cwd = PathBuf::from("/workspace/project");
                let deep = format!("/workspace/project/{}b.txt", "a/".repeat(1000));
                ["secrets/**", "a/a/**"].map(|pattern| {
                    matching_rule_for_input(
                        &deep,
                        &session_deny("Read", pattern),
                        FilePermissionType::Read,
                        PermissionBehavior::Deny,
                        &cwd,
                    )
                    .and_then(|rule| rule.rule_value.rule_content)
                })
            })
            .unwrap()
            .join()
            .unwrap();

        assert_eq!(results, [None, Some("a/a/**".to_string())]);
    }

    /// Past [`crate::utils::ignore::MAX_PATH_DEPTH`] segments, or
    /// [`crate::utils::ignore::MAX_PATH_UNITS`] units, the matching throws: a
    /// deny or ask rule takes effect, reported as the root's first (the
    /// `ig.test`-throws DEVIATION(SECURITY)), an allow rule does not.
    #[test]
    fn paths_past_the_bounds_meet_deny_and_ask_rules_but_not_allow_rules() {
        let cwd = PathBuf::from("/workspace/project");
        let deep = format!(
            "/workspace/project/{}b.txt",
            "a/".repeat(crate::utils::ignore::MAX_PATH_DEPTH)
        );
        let long = format!(
            "/workspace/project/a/{}",
            "c".repeat(crate::utils::ignore::MAX_PATH_UNITS)
        );
        let rules = |behavior: PermissionBehavior| {
            let mut context = ToolPermissionContext::default();
            let map = match behavior {
                PermissionBehavior::Allow => &mut context.always_allow_rules,
                PermissionBehavior::Deny => &mut context.always_deny_rules,
                PermissionBehavior::Ask => &mut context.always_ask_rules,
            };
            map.insert(
                PermissionRuleSource::Session,
                vec![
                    PermissionRuleValue::new("Read", Some("secrets/**".to_string())),
                    PermissionRuleValue::new("Read", Some("**".to_string())),
                ],
            );
            context
        };
        let matched = |path: &str, behavior: PermissionBehavior| {
            matching_rule_for_input(
                path,
                &rules(behavior),
                FilePermissionType::Read,
                behavior,
                &cwd,
            )
            .and_then(|rule| rule.rule_value.rule_content)
        };

        for path in [&deep, &long] {
            assert_eq!(
                matched(path, PermissionBehavior::Deny),
                Some("secrets/**".to_string())
            );
            assert_eq!(
                matched(path, PermissionBehavior::Ask),
                Some("secrets/**".to_string())
            );
            assert_eq!(matched(path, PermissionBehavior::Allow), None);
        }
    }

    /// node-ignore's case-insensitive matching (`i` RegExp, no `u`) and the
    /// pattern `ig.test` reports. The table is the output of
    /// `tests/fixtures/oracles/generators/r4b_ignore_case_oracle.mjs` (Node
    /// 24.12 and Bun print the same lines): rule patterns, path, the reported
    /// pattern (`None` when not ignored); all 31 lines.
    #[test]
    fn rule_matching_folds_case_like_official_ignore_package() {
        let cwd = PathBuf::from("/workspace/project");
        let table: &[(&[&str], &str, Option<&str>)] = &[
            (
                &["donn\u{e9}es/**"],
                "DONN\u{c9}ES/x",
                Some("donn\u{e9}es/**"),
            ),
            (
                &["\u{441}\u{435}\u{43a}\u{440}\u{435}\u{442}"],
                "\u{421}\u{415}\u{41a}\u{420}\u{415}\u{422}/a",
                Some("\u{441}\u{435}\u{43a}\u{440}\u{435}\u{442}"),
            ),
            (&["stra\u{df}e"], "STRASSE", None),
            (&["stra\u{df}e"], "STRA\u{df}E", Some("stra\u{df}e")),
            // The Kelvin sign NFC-normalizes to `K` in `expandPath`.
            (&["k"], "\u{212a}", Some("k")),
            // Unicode folding would equate these; JS `Canonicalize` does not.
            (&["s"], "\u{17f}", None),
            (&["\u{1c6}"], "\u{1c5}", Some("\u{1c6}")),
            (&["\u{1c6}"], "\u{1c4}", Some("\u{1c6}")),
            (&["\u{131}"], "I", None),
            (&["i"], "\u{130}", None),
            (&["secrets/**"], "SECRETS/a.pem", Some("secrets/**")),
            (&["[a-c]x"], "Bx", Some("[a-c]x")),
            (&["[\u{e0}-\u{e7}]x"], "\u{c1}x", Some("[\u{e0}-\u{e7}]x")),
            (&["[\u{e9}a]x"], "\u{c9}x", Some("[\u{e9}a]x")),
            (&["\u{e9}*"], "\u{c9}.txt", Some("\u{e9}*")),
            (&["\\\u{c9}"], "\u{e9}", Some("\\\u{c9}")),
            (&["\u{10428}"], "\u{10400}", None),
            (&["\u{b5}"], "\u{39c}", Some("\u{b5}")),
            (&["\u{ff}"], "\u{178}", Some("\u{ff}")),
            // ASCII ranges fold member by member.
            (&["[A-z]x"], "_x", Some("[A-z]x")),
            (&["[0-z]x"], "_x", Some("[0-z]x")),
            (&["[0-a]x"], "bx", Some("[0-a]x")),
            (&["[Z-a]x"], "ax", Some("[Z-a]x")),
            (&["[_-z]x"], "zx", Some("[_-z]x")),
            (&["[a-~]x"], "_x", None),
            (&["[a-Z]x"], "ax", None),
            (&["[a-Zx]y"], "by", None),
            (&["[a-Zx]y"], "xy", Some("[a-Zx]y")),
            // The first positive pattern that matches is the one reported.
            (&["Foo", "foo"], "foo/x", Some("Foo")),
            (&["foo", "Foo"], "FOO", Some("foo")),
            // A trailing space stays part of the reported pattern.
            (&["secret.txt "], "secret.txt", Some("secret.txt ")),
        ];
        for (patterns, path, reported) in table {
            let mut context = ToolPermissionContext::default();
            context.always_deny_rules.insert(
                PermissionRuleSource::Session,
                patterns
                    .iter()
                    .map(|pattern| PermissionRuleValue::new("Read", Some(pattern.to_string())))
                    .collect(),
            );
            let rule = matching_rule_for_input(
                &format!("/workspace/project/{path}"),
                &context,
                FilePermissionType::Read,
                PermissionBehavior::Deny,
                &cwd,
            );
            assert_eq!(
                rule.and_then(|rule| rule.rule_value.rule_content)
                    .as_deref(),
                *reported,
                "{patterns:?} vs {path}"
            );
        }
    }

    /// DEVIATION(SECURITY): deny/ask also read `[!…]` and `\d` the way the
    /// gitignore specification does (git: `[!a]x` matches `bx`, `\dx` only
    /// `dx`), on top of node-ignore's reading (`[!a]x` matches `ax` and `!x`,
    /// `\dx` matches `5x`). Allow keeps node-ignore's reading only.
    #[test]
    fn deny_rules_also_follow_the_gitignore_spec_for_brackets_and_escapes() {
        let cwd = PathBuf::from("/workspace/project");
        let matches = |pattern: &str, path: &str, behavior: PermissionBehavior| {
            let mut context = ToolPermissionContext::default();
            let rules = vec![PermissionRuleValue::new("Read", Some(pattern.to_string()))];
            match behavior {
                PermissionBehavior::Deny => context
                    .always_deny_rules
                    .insert(PermissionRuleSource::Session, rules),
                PermissionBehavior::Ask => context
                    .always_ask_rules
                    .insert(PermissionRuleSource::Session, rules),
                PermissionBehavior::Allow => context
                    .always_allow_rules
                    .insert(PermissionRuleSource::Session, rules),
            };
            matching_rule_for_input(
                &format!("/workspace/project/{path}"),
                &context,
                FilePermissionType::Read,
                behavior,
                &cwd,
            )
            .is_some()
        };
        for behavior in [PermissionBehavior::Deny, PermissionBehavior::Ask] {
            for (pattern, path) in [
                ("[!a]x", "bx"),
                ("[!a]x", "ax"),
                ("[^a]x", "bx"),
                ("\\dx", "dx"),
                ("\\dx", "5x"),
            ] {
                assert!(
                    matches(pattern, path, behavior),
                    "{behavior:?} {pattern} {path}"
                );
            }
        }
        assert!(matches("[!a]x", "ax", PermissionBehavior::Allow));
        assert!(!matches("[!a]x", "bx", PermissionBehavior::Allow));
        assert!(!matches("\\dx", "dx", PermissionBehavior::Allow));
    }

    /// DEVIATION(SECURITY): where CC's `ig.test` throws, the tool call fails;
    /// a deny rule takes effect instead of being skipped. A bare `..` (the
    /// parent of the rule root) reports the root's first rule; an invalid
    /// regex reports its own rule. Allow rules are skipped.
    #[test]
    fn deny_rules_take_effect_where_official_ignore_throws() {
        let cwd = PathBuf::from("/workspace/project");
        let parent = matching_rule_for_input(
            "/workspace",
            &session_deny("Read", ".env"),
            FilePermissionType::Read,
            PermissionBehavior::Deny,
            &cwd,
        );
        assert_eq!(
            parent
                .and_then(|rule| rule.rule_value.rule_content)
                .as_deref(),
            Some(".env")
        );
        let invalid = matching_rule_for_input(
            "/workspace/project/anything",
            &session_deny("Read", "[\u{e9}-a]x"),
            FilePermissionType::Read,
            PermissionBehavior::Deny,
            &cwd,
        );
        assert_eq!(
            invalid
                .and_then(|rule| rule.rule_value.rule_content)
                .as_deref(),
            Some("[\u{e9}-a]x")
        );
        let mut allow = ToolPermissionContext::default();
        allow.always_allow_rules.insert(
            PermissionRuleSource::Session,
            vec![PermissionRuleValue::new("Read", Some(".env".to_string()))],
        );
        assert!(
            matching_rule_for_input(
                "/workspace",
                &allow,
                FilePermissionType::Read,
                PermissionBehavior::Allow,
                &cwd,
            )
            .is_none()
        );
    }

    /// CC does no filesystem access on UNC paths before approval
    /// (`fsOperations.ts:142`); the on-disk spelling must not either, or a
    /// deny check on `\\host\share\x` would open an SMB connection first.
    #[test]
    fn on_disk_spelling_never_resolves_unc_paths() {
        for path in [
            "//host/share/x",
            r"\\host\share\x",
            r"\\?\C:\x",
            r"\\.\pipe\x",
        ] {
            assert_eq!(on_disk_spelling(path), None, "{path}");
        }
    }

    /// DEVIATION(SECURITY): CC computes the rule-relative path with a
    /// case-sensitive `relative` (Node: `relative('/Users/x/proj',
    /// '/users/x/proj/.env')` climbs out), so a case variant of the root
    /// escapes the deny rule; deny and ask also try the on-disk spelling.
    /// Allow keeps CC's matching.
    #[cfg(unix)]
    #[test]
    fn deny_rules_also_match_the_on_disk_spelling_of_a_case_variant() {
        let temp = std::env::temp_dir().join(format!(
            "cometix-case-deny-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&temp).unwrap();
        let root = temp.canonicalize().unwrap();
        std::fs::write(root.join(".env"), "SECRET=1").unwrap();
        let name = root.file_name().unwrap().to_string_lossy().to_uppercase();
        let variant = root.parent().unwrap().join(name);
        if !variant.join(".env").exists() {
            // Case-sensitive volume: the variant is another path.
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        let variant_env = variant.join(".env").display().to_string();
        for behavior in [PermissionBehavior::Deny, PermissionBehavior::Ask] {
            let mut context = ToolPermissionContext::default();
            let rules = vec![PermissionRuleValue::new("Read", Some(".env".to_string()))];
            if behavior == PermissionBehavior::Deny {
                context
                    .always_deny_rules
                    .insert(PermissionRuleSource::Session, rules);
            } else {
                context
                    .always_ask_rules
                    .insert(PermissionRuleSource::Session, rules);
            }
            assert!(
                matching_rule_for_input(
                    &variant_env,
                    &context,
                    FilePermissionType::Read,
                    behavior,
                    &root,
                )
                .is_some()
            );
        }
        // A file that does not exist yet goes through its deepest existing
        // ancestor.
        assert!(
            matching_rule_for_input(
                &variant.join("new/.env").display().to_string(),
                &session_deny("Edit", "new/.env"),
                FilePermissionType::Edit,
                PermissionBehavior::Deny,
                &root,
            )
            .is_some()
        );
        let mut allow = ToolPermissionContext::default();
        allow.always_allow_rules.insert(
            PermissionRuleSource::Session,
            vec![PermissionRuleValue::new("Read", Some(".env".to_string()))],
        );
        assert!(
            matching_rule_for_input(
                &variant_env,
                &allow,
                FilePermissionType::Read,
                PermissionBehavior::Allow,
                &root,
            )
            .is_none()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// CC `filesystem.ts:276`, `:287`: `normalize(absolutePath)` before the
    /// prefix check. `..` resolves lexically, and a link from outside into the
    /// project directory does not make the outside path an internal one.
    #[cfg(unix)]
    #[test]
    fn internal_directory_exemptions_compare_lexically_like_official() {
        let _env = TEST_ENV_LOCK.lock().unwrap();
        let project_dir = crate::utils::session_storage::get_project_dir(
            &crate::utils::cwd::get_cwd().display().to_string(),
        );
        std::fs::create_dir_all(&project_dir).unwrap();
        let outside = std::env::temp_dir().join(format!(
            "cometix-internal-link-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&project_dir, outside.join("link")).unwrap();

        assert!(is_project_dir_path(project_dir.join("a/../session.jsonl")));
        assert!(!is_project_dir_path(project_dir.join("../escape.jsonl")));
        assert!(!is_project_dir_path(outside.join("link/session.jsonl")));
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// CC `filesystem.ts:331-346` and `:376-378`: the per-user directory
    /// under the resolved `CLAUDE_CODE_TMPDIR`, and the project directory
    /// under it named by `sanitizePath`, each with a trailing separator.
    #[cfg(unix)]
    #[test]
    fn claude_temp_dirs_match_official_shape() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root =
            std::env::temp_dir().join(format!("cometix-temp-shape-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let resolved = root.canonicalize().unwrap();
        let _tmp = EnvVarGuard::set("CLAUDE_CODE_TMPDIR", &root);
        let expected = format!("{}/claude-{}/", resolved.display(), current_uid());
        assert_eq!(get_claude_temp_dir().to_string_lossy(), expected);
        let cwd = crate::bootstrap::state::get_original_cwd();
        assert_eq!(
            get_project_temp_dir().to_string_lossy(),
            format!(
                "{expected}{}/",
                crate::utils::session_storage::sanitize_path(&cwd.to_string_lossy())
            )
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[cfg(unix)]
    fn root_directory_containment_matches_official_relative_path() {
        // CC filesystem.ts:731-742: relative('/', '/nested') is 'nested'.
        assert!(path_in_working_path("/nested/child", "/"));
        assert!(path_in_working_path("/", "/"));
        assert!(!path_in_working_path("/nested-other", "/nested"));
    }

    /// CC `matchingRuleForInput` (`filesystem.ts:961`) and `pathInWorkingPath`
    /// (`:710-711`) call `expandPath(path)` with no `baseDir`, so a relative
    /// path resolves against `getCwd()` (`path.ts:34`) — after a main-thread
    /// `cd sub`, the cwd state (`Shell.ts:447-464` `setCwd`). A rootless rule
    /// is then matched from `root ?? getCwd()` (`:993`), and
    /// `pathInAllowedWorkingPath` hands the relative path to
    /// `pathInWorkingPath` against the original cwd, the only working
    /// directory here (`:683-707`). The process cwd is neither directory.
    #[test]
    #[cfg(unix)]
    fn permission_matchers_expand_relative_paths_against_the_cwd_state_like_official() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let original = Path::new("/projects/original");
        let sub = original.join("sub");
        let _project = PinnedProjectDir::at(original);
        crate::bootstrap::state::set_cwd_state(&sub);

        // `secrets/key.pem` is `/projects/original/sub/secrets/key.pem`, which
        // the rule root `/projects/original/sub` sees as `secrets/key.pem`.
        let context = context_with_rule(
            PermissionBehavior::Deny,
            PermissionRuleSource::Session,
            "secrets/**".to_string(),
        );
        assert_eq!(
            matching_rule_for_input(
                "secrets/key.pem",
                &context,
                FilePermissionType::Edit,
                PermissionBehavior::Deny,
                &crate::utils::cwd::get_cwd(),
            )
            .and_then(|rule| rule.rule_value.rule_content),
            Some("secrets/**".to_string())
        );

        assert!(path_in_working_path("notes.txt", "/projects/original/sub"));
        assert!(!path_in_working_path(
            "../notes.txt",
            "/projects/original/sub"
        ));
        assert!(path_in_working_path("../notes.txt", "/projects/original"));

        let working = ToolPermissionContext::default();
        assert_eq!(
            (
                path_in_allowed_working_path("notes.txt", &working, None),
                path_in_allowed_working_path("../../notes.txt", &working, None),
            ),
            (true, false)
        );
    }

    /// CC `checkPathSafetyForAutoEdit` (`filesystem.ts:620-665`) checks a
    /// relative path as given; `isClaudeSettingsPath` expands it against
    /// `getCwd()` (`:203`). After a main-thread `cd .claude`
    /// (`Shell.ts:447-464` `setCwd`) a bare `settings.json` is the project's
    /// Claude settings file (`:646`); the process cwd is neither directory.
    #[test]
    #[cfg(unix)]
    fn path_safety_matches_official_relative_settings_path_against_get_cwd() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _project = PinnedProjectDir::at("/projects/original");
        crate::bootstrap::state::set_cwd_state("/projects/original/.claude");

        assert_eq!(
            check_path_safety_for_auto_edit("settings.json", None),
            PathSafetyForAutoEdit::Unsafe {
                message: "Claude requested permissions to write to settings.json, but you haven't granted it yet."
                    .to_string(),
                classifier_approvable: true,
            }
        );
    }

    /// CC `checkPathSafetyForAutoEdit` checks the path as given
    /// (`filesystem.ts:627-628`: `getPathsForPermissionCheck(path)` always
    /// keeps the original path, `fsOperations.ts:301-302`), so a trailing
    /// space survives into `hasSuspiciousWindowsPathPattern`'s
    /// `/[.\s]+$/` (`:574`), whose `\s` is JS whitespace: BOM and NBSP
    /// count, NEL does not. A non-existent `<cwd>/ 2>&1 x ` is what
    /// `rm " 2>&1 x "` resolves to. Expected values are CC 2.1.88's
    /// `checkPathSafetyForAutoEdit(path)` under Bun.
    #[test]
    fn path_safety_checks_the_path_as_given_as_official() {
        let root = "/t10a4-nonexistent-root";
        let windows = |path: &str| PathSafetyForAutoEdit::Unsafe {
            message: format!(
                "Claude requested permissions to write to {path}, which contains a suspicious Windows path pattern that requires manual approval."
            ),
            classifier_approvable: false,
        };
        let cases = [
            format!("{root}/ 2>&1 x "),
            format!("{root}/a "),
            format!("{root}/a\t"),
            format!("{root}/a."),
            format!("{root}/a\u{a0}"),
            format!("{root}/a\u{feff}"),
            format!("{root}/a\u{2028}"),
            format!("{root}/a\u{85}"),
            "a ".to_string(),
            " a".to_string(),
            ".claude/settings.json ".to_string(),
            format!("{root}/b"),
        ];
        let expected = [
            windows(&cases[0]),
            windows(&cases[1]),
            windows(&cases[2]),
            windows(&cases[3]),
            windows(&cases[4]),
            windows(&cases[5]),
            windows(&cases[6]),
            PathSafetyForAutoEdit::Safe,
            windows(&cases[8]),
            PathSafetyForAutoEdit::Safe,
            windows(&cases[10]),
            PathSafetyForAutoEdit::Safe,
        ];
        assert_eq!(
            cases
                .iter()
                .map(|path| check_path_safety_for_auto_edit(path, None))
                .collect::<Vec<_>>(),
            expected
        );
    }

    #[test]
    fn private_directory_aliases_matches_official_anchored_boundaries() {
        // CC filesystem.ts:716-721: only root aliases are normalized.
        assert!(path_in_working_path("/private/tmp", "/tmp"));
        assert!(path_in_working_path("/tmp/child", "/private/tmp"));
        assert!(path_in_working_path("/private/var/child", "/var"));
        assert!(!path_in_working_path("/private/var", "/var"));
        assert!(!path_in_working_path(
            "/repo/private/tmp/child",
            "/repo/tmp"
        ));
        assert!(!path_in_working_path(
            "/repo/private/var/child",
            "/repo/var"
        ));
        assert!(!path_in_working_path("/private/tmp-other/child", "/tmp"));
    }

    /// CC `filesystem.ts:546`: the NTFS alternate-data-stream check applies
    /// on Windows and WSL. WSL is what `/proc/version` says, which a test
    /// cannot set, so this checks the current platform's answer.
    #[test]
    fn ntfs_alternate_data_stream_check_follows_the_platform() {
        use crate::utils::platform::{Platform, get_platform};
        assert_eq!(
            has_suspicious_windows_path_pattern("/mnt/c/project/file.txt:stream"),
            matches!(get_platform(), Platform::Windows | Platform::Wsl)
        );
        assert!(!has_suspicious_windows_path_pattern(
            "/mnt/c/project/file.txt"
        ));
    }

    /// CC `filesystem.ts:556` `/~\d/`: JS `\d` is ASCII, so only an ASCII
    /// digit after `~` reads as an 8.3 short name.
    #[test]
    fn short_name_digit_is_ascii_as_official() {
        assert_eq!(
            ["/repo/SETTIN~1.JSON", "/repo/SETTIN~\u{665}.JSON"]
                .map(has_suspicious_windows_path_pattern),
            [true, false]
        );
    }

    #[test]
    fn file_read_ignore_pattern_normalization_matches_official_roots() {
        let patterns = IndexMap::from([
            (None, vec!["*.pem".to_string()]),
            (Some("/repo".to_string()), vec!["private/**".to_string()]),
            (Some("/repo/sub".to_string()), vec!["secret/**".to_string()]),
            (Some("/other".to_string()), vec!["skip/**".to_string()]),
            (Some("/".to_string()), vec!["/repo/root/**".to_string()]),
        ]);
        assert_eq!(
            normalize_patterns_to_path(&patterns, "/repo"),
            vec!["*.pem", "/private/**", "/sub/secret/**", "/root/**"]
        );
    }

    #[test]
    fn read_permission_matches_official_working_dir_rule_and_suggestion_order() {
        let root = std::env::temp_dir().join(format!(
            "cometix-read-permission-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let inside = root.join("inside");
        let blocked = root.join("blocked");
        let outside = root.with_file_name(format!(
            "cometix-read-permission-outside-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&blocked).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let mut context = ToolPermissionContext::default();
        context.additional_working_directories.insert(
            root.display().to_string(),
            crate::types::permissions::AdditionalWorkingDirectory {
                path: root.display().to_string(),
                source: PermissionRuleSource::Session,
            },
        );
        let input = serde_json::json!({"pattern": "*.rs", "path": inside});
        assert!(matches!(
            check_read_permission_for_tool(
                input["path"].as_str().unwrap(),
                &input,
                &context,
                &root,
            ),
            PermissionResult::Allow { .. }
        ));

        context.always_deny_rules.insert(
            PermissionRuleSource::Session,
            vec![PermissionRuleValue::new(
                "Read",
                Some("blocked/**".to_string()),
            )],
        );
        let blocked_input = serde_json::json!({"pattern": "*", "path": blocked});
        assert!(matches!(
            check_read_permission_for_tool(
                blocked_input["path"].as_str().unwrap(),
                &blocked_input,
                &context,
                &root,
            ),
            PermissionResult::Deny {
                decision_reason: PermissionDecisionReason::Rule { .. },
                ..
            }
        ));

        context.always_deny_rules.clear();
        let outside_input = serde_json::json!({"pattern": "*", "path": outside});
        let result = check_read_permission_for_tool(
            outside_input["path"].as_str().unwrap(),
            &outside_input,
            &context,
            &root,
        );
        assert!(matches!(
            result,
            PermissionResult::Ask {
                ref suggestions,
                decision_reason: Some(PermissionDecisionReason::WorkingDir { .. }),
                ..
            } if !suggestions.is_empty() && suggestions.iter().all(|suggestion| matches!(
                suggestion,
                PermissionUpdate::AddRules { rules, .. }
                    if rules.first().is_some_and(|rule| rule.tool_name == "Read"
                        && rule.rule_content.as_deref().is_some_and(|pattern| pattern.ends_with("/**")))
            ))
        ));

        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(outside);
    }

    #[cfg(unix)]
    #[test]
    fn readable_internal_task_carve_out_uses_requested_path_like_official() {
        use std::os::unix::fs::symlink;
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = std::env::temp_dir().join(format!(
            "cometix-read-internal-symlink-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let config = root.join("config");
        let outside = root.join("outside");
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(config.join("tasks")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "secret").unwrap();
        symlink(&outside, config.join("tasks/escape")).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config);
        let escaped = config.join("tasks/escape/secret.txt");
        assert!(matches!(
            check_read_permission_for_tool(
                &escaped.display().to_string(),
                &serde_json::json!({"file_path": escaped}),
                &ToolPermissionContext::default(),
                &workspace,
            ),
            PermissionResult::Allow { .. }
        ));
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn read_permission_checks_resolved_working_path_then_requested_rules_like_official() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!(
            "cometix-read-working-symlink-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let workspace = root.join("workspace");
        let outside = root.with_file_name(format!(
            "cometix-read-working-outside-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "secret").unwrap();
        symlink(&outside, workspace.join("escape")).unwrap();
        let escaped = workspace.join("escape/secret.txt");

        assert!(matches!(
            check_read_permission_for_tool(
                &escaped.display().to_string(),
                &serde_json::json!({"file_path": escaped}),
                &ToolPermissionContext::default(),
                &workspace,
            ),
            PermissionResult::Ask { .. }
        ));

        // Like CC, explicit allow rules are matched against the requested
        // path after the resolved working-directory check.
        let mut lexical_only = ToolPermissionContext::default();
        lexical_only.always_allow_rules.insert(
            PermissionRuleSource::Session,
            vec![PermissionRuleValue::new(
                "Read",
                Some("workspace/escape/secret.txt".to_string()),
            )],
        );
        assert!(matches!(
            check_read_permission_for_tool(
                &escaped.display().to_string(),
                &serde_json::json!({"file_path": escaped}),
                &lexical_only,
                &root,
            ),
            PermissionResult::Allow { .. }
        ));

        let mut edit_lexical_only = ToolPermissionContext::default();
        edit_lexical_only.always_allow_rules.insert(
            PermissionRuleSource::Session,
            vec![PermissionRuleValue::new(
                "Edit",
                Some("workspace/escape/secret.txt".to_string()),
            )],
        );
        assert!(matches!(
            check_read_permission_for_tool(
                &escaped.display().to_string(),
                &serde_json::json!({"file_path": escaped}),
                &edit_lexical_only,
                &root,
            ),
            PermissionResult::Allow { .. }
        ));
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(outside);
    }

    #[test]
    fn claude_settings_path_detection_normalizes_structure_and_case() {
        let cwd = std::env::temp_dir().join("cometix-settings-path-detection");
        assert!(is_claude_settings_path(
            &cwd.join(".claude/./settings.json").display().to_string(),
            &cwd,
        ));
        assert!(is_claude_settings_path(
            &cwd.join(".cLaUdE/settings.local.json")
                .display()
                .to_string(),
            &cwd,
        ));
        assert!(!is_claude_settings_path(
            &cwd.join("settings.json").display().to_string(),
            &cwd,
        ));
    }

    fn context_with_rule(
        behavior: PermissionBehavior,
        source: PermissionRuleSource,
        content: String,
    ) -> ToolPermissionContext {
        let mut context = ToolPermissionContext::default();
        let map = match behavior {
            PermissionBehavior::Allow => &mut context.always_allow_rules,
            PermissionBehavior::Deny => &mut context.always_deny_rules,
            PermissionBehavior::Ask => &mut context.always_ask_rules,
        };
        map.insert(
            source,
            vec![PermissionRuleValue::new("Edit", Some(content))],
        );
        context
    }

    #[test]
    fn explicit_deny_wins_over_accept_edits() {
        let root = crate::utils::cwd::get_cwd();
        let path = root.join("blocked.txt");
        let mut context = context_with_rule(
            PermissionBehavior::Deny,
            PermissionRuleSource::Session,
            "blocked.txt".to_string(),
        );
        context.mode = PermissionMode::AcceptEdits;
        assert!(matches!(
            check_write_permission_for_tool(
                &path.display().to_string(),
                &serde_json::json!({"file_path": path}),
                &context,
                &root,
            ),
            PermissionResult::Deny { .. }
        ));
    }

    #[cfg(unix)]
    #[test]
    fn resolved_parent_symlink_destination_deny_rule_blocks_new_write() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!(
            "cometix-write-permission-symlink-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let target = root.join("outside");
        let logical = root.join("logical");
        std::fs::create_dir_all(&target).unwrap();
        symlink(&target, &logical).unwrap();
        // The rule is written once in the resolved target's canonical
        // spelling and once through its macOS `/var` or `/tmp` alias; the deny
        // meets the first through the resolved path and the second through the
        // folded pair.
        let resolved_target = target.canonicalize().unwrap().display().to_string();
        let candidate = logical.join("new.txt").display().to_string();
        for spelling in [
            resolved_target.clone(),
            fold_private_alias(&resolved_target),
        ] {
            let absolute_rule = format!("//{}/**", spelling.trim_start_matches('/'));
            let context = context_with_rule(
                PermissionBehavior::Deny,
                PermissionRuleSource::Session,
                absolute_rule.clone(),
            );
            let result = check_write_permission_for_tool(
                &candidate,
                &serde_json::json!({"file_path": &candidate}),
                &context,
                &crate::utils::cwd::get_cwd(),
            );
            assert!(
                matches!(result, PermissionResult::Deny { .. }),
                "rule={absolute_rule:?} paths={:?} result={result:?}",
                crate::utils::fs_operations::get_paths_for_permission_check(Path::new(&candidate))
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn agent_memory_path_is_an_internal_write_carve_out_before_claude_safety() {
        let cwd = std::env::temp_dir().join(format!(
            "cometix-agent-memory-permission-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let path = cwd.join(".claude/agent-memory/reviewer/MEMORY.md");
        assert!(matches!(
            check_write_permission_for_tool(
                &path.display().to_string(),
                &serde_json::json!({"file_path": path}),
                &ToolPermissionContext::default(),
                &cwd,
            ),
            PermissionResult::Allow {
                decision_reason: Some(PermissionDecisionReason::Other { ref reason }),
                ..
            } if reason == "Agent memory files are allowed for writing"
        ));
    }

    #[test]
    fn matcher_uses_ignore_negation_double_star_and_source_precedence() {
        // Matcher roots resolve against the project dir.
        let _project_dir = TempProjectDir::with_files(&[("src/main.rs", "")]);
        let cwd = crate::bootstrap::state::get_original_cwd();
        let mut context = ToolPermissionContext::default();
        context.always_deny_rules.insert(
            PermissionRuleSource::UserSettings,
            vec![PermissionRuleValue::new(
                "Edit",
                Some("src/**/secret?.txt".to_string()),
            )],
        );
        context.always_deny_rules.insert(
            PermissionRuleSource::Session,
            vec![
                PermissionRuleValue::new("Edit", Some("src/**".to_string())),
                PermissionRuleValue::new("Edit", Some("!src/generated/**".to_string())),
                PermissionRuleValue::new("Edit", Some("src/**/secret?.txt".to_string())),
            ],
        );
        let nested_secret = cwd.join("src/deep/nested/secret1.txt");
        let matched = matching_rule_for_input(
            &nested_secret.display().to_string(),
            &context,
            FilePermissionType::Edit,
            PermissionBehavior::Deny,
            &cwd,
        )
        .expect("double-star pattern matches nested path");
        assert_eq!(matched.source, PermissionRuleSource::Session);
        // node-ignore tests the parent first and an ignored parent cannot be
        // re-included, so `!src/generated` does not lift the deny (Node 24
        // and Bun: `ignore().add(['src', '!src/generated', …])
        // .test('src/generated/output.rs')` is ignored by `src`).
        let generated = matching_rule_for_input(
            &cwd.join("src/generated/output.rs").display().to_string(),
            &context,
            FilePermissionType::Edit,
            PermissionBehavior::Deny,
            &cwd,
        )
        .expect("an ignored parent cannot be re-included");
        assert_eq!(generated.rule_value.rule_content.as_deref(), Some("src/**"));
    }

    /// `relativePath` is `posix.relative` with no alias mapping: a
    /// `private/tmp` inside a path stays (a former substring replace turned
    /// `/work/…/private/tmp/x` into `/work/…/tmp/x` and the deny missed). Deny
    /// and ask also try the root-anchored macOS aliases; allow does not.
    #[cfg(unix)]
    #[test]
    fn private_aliases_fold_at_the_root_and_only_for_deny_and_ask() {
        let base = format!("cometix-alias-{}", uuid::Uuid::new_v4().simple());
        let cwd = std::path::PathBuf::from("/");
        let matches = |rule: &str, path: &str, behavior: PermissionBehavior| {
            let context = context_with_rule(behavior, PermissionRuleSource::Session, rule.into());
            matching_rule_for_input(path, &context, FilePermissionType::Edit, behavior, &cwd)
                .is_some()
        };
        let inner = format!("//work/{base}/private/tmp/**");
        let inner_path = format!("/work/{base}/private/tmp/secret");
        assert!(matches(&inner, &inner_path, PermissionBehavior::Deny));
        assert!(matches(&inner, &inner_path, PermissionBehavior::Allow));

        let through_var = format!("//var/{base}/**");
        let under_private = format!("/private/var/{base}/a.txt");
        assert!(matches(
            &through_var,
            &under_private,
            PermissionBehavior::Deny
        ));
        assert!(matches(
            &through_var,
            &under_private,
            PermissionBehavior::Ask
        ));
        assert!(!matches(
            &through_var,
            &under_private,
            PermissionBehavior::Allow
        ));

        let through_tmp = format!("//tmp/{base}/**");
        let under_private_tmp = format!("/private/tmp/{base}/a.txt");
        assert!(matches(
            &through_tmp,
            &under_private_tmp,
            PermissionBehavior::Deny
        ));
        assert!(!matches(
            &through_tmp,
            &under_private_tmp,
            PermissionBehavior::Allow
        ));
        // Only at the root: `/x/private/var/…` is no alias.
        let nested = format!("//x/var/{base}/**");
        let nested_private = format!("/x/private/var/{base}/a.txt");
        assert!(!matches(&nested, &nested_private, PermissionBehavior::Deny));

        // The rule root folds too: a relative rule rooted at a cwd under
        // `/private/var` meets a path given through `/var`. (On macOS the
        // on-disk spelling reaches it as well; elsewhere only the fold does.)
        let private_cwd = std::path::PathBuf::from(format!("/private/var/{base}"));
        let rooted = |behavior: PermissionBehavior| {
            let context = context_with_rule(behavior, PermissionRuleSource::Session, "x/**".into());
            matching_rule_for_input(
                &format!("/var/{base}/x/a"),
                &context,
                FilePermissionType::Edit,
                behavior,
                &private_cwd,
            )
            .is_some()
        };
        assert!(rooted(PermissionBehavior::Deny));
        assert!(rooted(PermissionBehavior::Ask));
        assert!(!rooted(PermissionBehavior::Allow));
    }

    #[test]
    fn root_anchored_session_pattern_does_not_match_nested_basename() {
        let cwd = crate::bootstrap::state::get_original_cwd();
        let context = context_with_rule(
            PermissionBehavior::Deny,
            PermissionRuleSource::Session,
            "/.env".to_string(),
        );
        assert!(
            matching_rule_for_input(
                &cwd.join(".env").display().to_string(),
                &context,
                FilePermissionType::Edit,
                PermissionBehavior::Deny,
                &cwd,
            )
            .is_some()
        );
        assert!(
            matching_rule_for_input(
                &cwd.join("nested/.env").display().to_string(),
                &context,
                FilePermissionType::Edit,
                PermissionBehavior::Deny,
                &cwd,
            )
            .is_none()
        );
    }

    #[test]
    fn claude_skill_scope_is_narrow_and_rejects_glob_names() {
        let root = crate::bootstrap::state::get_original_cwd();
        assert_eq!(
            get_claude_skill_scope(
                &root
                    .join(".claude/skills/reviewer/SKILL.md")
                    .display()
                    .to_string()
            ),
            Some((
                "reviewer".to_string(),
                "/.claude/skills/reviewer/**".to_string()
            ))
        );
        assert!(
            get_claude_skill_scope(&root.join(".claude/skills/*/SKILL.md").display().to_string())
                .is_none()
        );
        assert!(
            get_claude_skill_scope(&root.join(".claude/skills/direct.md").display().to_string())
                .is_none()
        );
    }

    #[test]
    fn read_rule_roots_cover_all_sources_and_duplicate_content_uses_later_metadata() {
        struct RootRestore {
            flag_path: Option<PathBuf>,
        }
        impl Drop for RootRestore {
            fn drop(&mut self) {
                crate::utils::settings::set_flag_settings_path(self.flag_path.clone());
            }
        }

        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-permission-root-matrix-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let config_home = root.join("config");
        let original_cwd = root.join("workspace");
        let flag_dir = root.join("flags");
        std::fs::create_dir_all(&config_home).unwrap();
        std::fs::create_dir_all(&original_cwd).unwrap();
        std::fs::create_dir_all(&flag_dir).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config_home);
        let _restore = RootRestore {
            flag_path: crate::utils::settings::get_flag_settings_path(),
        };
        let _project = PinnedProjectDir::at(&original_cwd);
        crate::utils::settings::set_flag_settings_path(Some(flag_dir.join("settings.json")));

        for (source, expected_root) in [
            (PermissionRuleSource::UserSettings, config_home.clone()),
            (PermissionRuleSource::ProjectSettings, original_cwd.clone()),
            (PermissionRuleSource::LocalSettings, original_cwd.clone()),
            (PermissionRuleSource::FlagSettings, flag_dir.clone()),
            (PermissionRuleSource::PolicySettings, original_cwd.clone()),
            (PermissionRuleSource::CliArg, original_cwd.clone()),
            (PermissionRuleSource::Command, original_cwd.clone()),
            (PermissionRuleSource::Session, original_cwd.clone()),
        ] {
            let mut context = ToolPermissionContext::default();
            context.always_allow_rules.insert(
                source,
                vec![PermissionRuleValue::new(
                    "Read",
                    Some("/secret/**".to_string()),
                )],
            );
            let rooted = get_patterns_by_root(
                &context,
                FilePermissionType::Read,
                PermissionBehavior::Allow,
            );
            let rules = rooted
                .get(&Some(expected_root.display().to_string()))
                .unwrap_or_else(|| panic!("missing root for {source:?}: {rooted:?}"));
            assert_eq!(rules["/secret/**"].source, source);
        }

        let mut duplicates = ToolPermissionContext::default();
        for source in crate::utils::permissions::permissions::PERMISSION_RULE_SOURCES {
            duplicates.always_allow_rules.insert(
                source,
                vec![PermissionRuleValue::new(
                    "Read",
                    Some("/secret/**".to_string()),
                )],
            );
        }
        let rooted = get_patterns_by_root(
            &duplicates,
            FilePermissionType::Read,
            PermissionBehavior::Allow,
        );
        assert_eq!(rooted.len(), 1);
        assert_eq!(
            rooted[&Some(original_cwd.display().to_string())]["/secret/**"].source,
            PermissionRuleSource::Session
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn default_write_asks_with_accept_edits_suggestion() {
        let cwd = crate::utils::cwd::get_cwd();
        let path = cwd.join("new-write.txt");
        let result = check_write_permission_for_tool(
            &path.display().to_string(),
            &serde_json::json!({"file_path": path}),
            &ToolPermissionContext::default(),
            &cwd,
        );
        let PermissionResult::Ask { suggestions, .. } = result else {
            panic!("default write should ask")
        };
        assert!(suggestions.iter().any(|update| matches!(
            update,
            PermissionUpdate::SetMode {
                mode: PermissionMode::AcceptEdits,
                destination: PermissionUpdateDestination::Session,
            }
        )));
    }

    /// CC filesystem.ts:667-674 authorizes original cwd plus explicit grants;
    /// async cwd only determines how the relative path resolves.
    #[test]
    fn read_permission_matches_official_async_cwd_without_implicit_grant() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        struct Restore {
            root: PathBuf,
        }
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.root);
            }
        }
        let root = std::env::temp_dir().join(format!("cc-read-cwd-{}", uuid::Uuid::new_v4()));
        let original = root.join("repo");
        let outside = root.join("outside");
        std::fs::create_dir_all(&original).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("a.txt"), "outside").unwrap();
        let _restore = Restore { root };
        let _project = PinnedProjectDir::at(&original);
        let mut context = ToolPermissionContext::default();
        let input = serde_json::json!({"file_path":"a.txt"});
        let result = check_read_permission_for_tool("a.txt", &input, &context, &outside);
        assert!(matches!(
            result,
            PermissionResult::Ask {
                decision_reason: Some(PermissionDecisionReason::WorkingDir { .. }),
                ..
            }
        ));
        assert!(context.additional_working_directories.is_empty());
        context.additional_working_directories.insert(
            outside.display().to_string(),
            crate::types::permissions::AdditionalWorkingDirectory {
                path: outside.display().to_string(),
                source: PermissionRuleSource::Session,
            },
        );
        assert!(
            matches!(check_read_permission_for_tool("a.txt",&input,&context,&outside),
            PermissionResult::Allow { updated_input:Some(value), .. } if value == input)
        );
        context.additional_working_directories.clear();
        assert!(matches!(
            check_read_permission_for_tool("a.txt", &input, &context, &original),
            PermissionResult::Allow { .. }
        ));
    }

    /// CC filesystem.ts:456-483 exempts only structural worktree segments and
    /// compares dangerous filenames only at the basename.
    #[test]
    fn auto_edit_safety_matches_official_worktree_and_basename_boundaries() {
        for path in [
            "/repo/.claude/worktrees/topic/src/lib.rs",
            "/repo/.ClAuDe/WORKTREES/topic/src/lib.rs",
            "/repo/.claude/worktrees/topic/.claude/worktrees/nested/file.rs",
            "/repo/.bashrc/ordinary.txt",
        ] {
            assert!(!is_dangerous_file_path_to_auto_edit(path), "{path}");
            assert_eq!(
                check_path_safety_for_auto_edit(path, Some(&[path.to_string()])),
                PathSafetyForAutoEdit::Safe,
                "{path}"
            );
        }
        for path in [
            "/repo/.claude/worktrees/topic/.claude/secrets.txt",
            "/repo/.claude/worktrees/topic/.git/config",
            "/repo/.claude/other/file.rs",
            "/repo/.claude/worktrees/topic/.BaShRc",
            "/repo/.vscode/settings.json",
            "//server/share/file.txt",
        ] {
            assert!(is_dangerous_file_path_to_auto_edit(path), "{path}");
            assert!(
                matches!(
                    check_path_safety_for_auto_edit(path, Some(&[path.to_string()])),
                    PathSafetyForAutoEdit::Unsafe { .. }
                ),
                "{path}"
            );
        }
    }
    #[test]
    fn session_plan_file_matches_main_and_agent_plan_names() {
        let _guard = crate::utils::plans::test_plan_state_lock();
        let session_id = format!("plan-match-{}", uuid::Uuid::new_v4());
        let previous_session = crate::bootstrap::state::get_session_id();
        crate::bootstrap::state::set_session_id(&session_id);
        crate::utils::plans::set_plan_slug(&session_id, "bright-maple");
        // A relative `plansDirectory` resolves against `getCwd()` and is
        // created there (`plans.ts:86-87`); keep it out of the tracked fixture.
        let project =
            std::env::temp_dir().join(format!("cometix-plan-match-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&project).unwrap();
        let pinned = crate::utils::test_env::PinnedProjectDir::at(&project);
        let settings = crate::utils::settings::types::SettingsJson {
            plans_directory: Some(".claude/plans".to_string()),
            ..crate::utils::settings::types::SettingsJson::default()
        };
        let plans_dir = crate::utils::plans::get_plans_directory_with_settings(&settings);

        assert!(is_session_plan_file_for_session_with_settings(
            Some(&settings),
            &session_id,
            plans_dir.join("bright-maple.md")
        ));
        assert!(is_session_plan_file_for_session_with_settings(
            Some(&settings),
            &session_id,
            plans_dir.join("bright-maple-agent-agent-1.md")
        ));
        assert!(!is_session_plan_file_for_session_with_settings(
            Some(&settings),
            &session_id,
            plans_dir.join("other.md")
        ));

        drop(pinned);
        let _ = std::fs::remove_dir_all(&project);
        crate::bootstrap::state::set_session_id(previous_session);
        crate::utils::plans::clear_plan_slug(Some(&session_id));
    }

    /// CC `:365-369`: `<claude temp dir>/bundled-skills/<version>/<nonce>`,
    /// the nonce 16 random bytes in hex, fixed for the process.
    #[test]
    fn the_bundled_skills_root_ends_in_a_process_nonce() {
        let root = get_bundled_skills_root();
        assert_eq!(get_bundled_skills_root(), root);
        let nonce = root.file_name().unwrap().to_str().unwrap();
        assert_eq!(nonce.len(), 32, "{nonce}");
        assert!(
            nonce
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "{nonce}"
        );
        let version = root.parent().unwrap();
        assert_eq!(version.file_name().unwrap(), env!("CARGO_PKG_VERSION"));
        assert_eq!(
            version.parent().unwrap().file_name().unwrap(),
            "bundled-skills"
        );
        assert_eq!(
            version.parent().unwrap().parent().unwrap(),
            get_claude_temp_dir().as_path()
        );
    }

    /// CC `:1759-1773`: files under the root are readable without asking;
    /// the root itself and a sibling nonce directory are not.
    #[test]
    fn bundled_skill_reference_files_are_readable() {
        let root = get_bundled_skills_root();
        let cwd = std::env::temp_dir();
        let readable = |path: &Path| {
            matches!(
                check_readable_internal_path(&path.display().to_string(), &cwd),
                Some(PermissionDecisionReason::Other { reason })
                    if reason == "Bundled skill reference files are allowed for reading"
            )
        };
        assert!(readable(&root.join("verify").join("SKILL.md")));
        assert!(!readable(&root));
        assert!(!readable(
            &root.parent().unwrap().join("0".repeat(32)).join("SKILL.md")
        ));
    }
}

/// TP-4: the file checks take each tool's path as its `getPath` gives it
/// (CC `filesystem.ts:1030-1185`, `:1205-1411`), POSIX spellings.
#[cfg(all(test, unix))]
mod phase_tp_f_tests {
    use super::*;
    use crate::tool::ToolCall as _;
    use crate::types::permissions::PermissionRuleValue;
    use crate::utils::permissions::permissions::{
        HasPermissionsToUseToolParams, HasPermissionsToUseToolResult, has_permissions_to_use_tool,
    };
    use crate::utils::test_env::{TEST_ENV_LOCK, TempProjectDir};

    fn context_with(
        mode: PermissionMode,
        behavior: PermissionBehavior,
        tool: &str,
        pattern: Option<&str>,
    ) -> ToolPermissionContext {
        let mut context = ToolPermissionContext {
            mode,
            ..Default::default()
        };
        if let Some(pattern) = pattern {
            let rules = match behavior {
                PermissionBehavior::Allow => &mut context.always_allow_rules,
                PermissionBehavior::Deny => &mut context.always_deny_rules,
                PermissionBehavior::Ask => &mut context.always_ask_rules,
            };
            rules.insert(
                PermissionRuleSource::Session,
                vec![PermissionRuleValue::new(tool, Some(pattern.to_string()))],
            );
        }
        context
    }

    fn decide(
        tool: &str,
        input: &serde_json::Value,
        context: &ToolPermissionContext,
    ) -> HasPermissionsToUseToolResult {
        has_permissions_to_use_tool(HasPermissionsToUseToolParams {
            tool_use_id: "toolu_tp_f",
            tool_name: tool,
            mcp_info: None,
            input_summary: "",
            input,
            context,
            messages: &[],
            app_store: None,
            local_denial_tracking: None,
            abort_signal: None,
        })
    }

    fn tool_context(context: ToolPermissionContext) -> crate::tool::ToolUseContext {
        crate::tool::ToolUseContext::with_permission_context(context)
    }

    /// CC `filesystem.ts:442`, `:620-665`: NotebookEdit has no
    /// `backfillObservableInput`, so its write check sees `//<cwd>/nb.ipynb`
    /// as given; the leading `//` makes it a sensitive file, asked even in
    /// acceptEdits, and the classifier may approve it.
    #[test]
    fn a_notebook_path_with_a_leading_double_slash_is_a_sensitive_file_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempProjectDir::with_files(&[("nb.ipynb", "{}")]);
        let raw = format!("/{}/nb.ipynb", project.path().display());
        let context = tool_context(context_with(
            PermissionMode::AcceptEdits,
            PermissionBehavior::Deny,
            "Edit",
            None,
        ));
        let result = crate::tools::notebook_edit_tool::NotebookEditTool.check_permissions(
            &serde_json::json!({"notebook_path": raw, "cell_id": "c", "new_source": "x"}),
            &context,
        );
        match result {
            PermissionResult::Ask {
                message,
                decision_reason:
                    Some(PermissionDecisionReason::SafetyCheck {
                        classifier_approvable,
                        ..
                    }),
                ..
            } => {
                assert_eq!(
                    message,
                    format!(
                        "Claude requested permissions to edit {raw} which is a sensitive file."
                    )
                );
                assert!(classifier_approvable);
            }
            other => panic!("{other:?}"),
        }
    }

    /// CC `GrepTool.ts:196` `path || getCwd()` and `filesystem.ts:1054`:
    /// Grep's `//<cwd>` reaches the read check as given and is asked about
    /// as a UNC path; a path of `.` ends in a dot (`:571-575`) and is asked
    /// about as a suspicious Windows pattern. The prompts name the path as
    /// written.
    #[test]
    fn grep_paths_are_asked_about_as_written_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempProjectDir::with_files(&[]);
        let context = tool_context(ToolPermissionContext::default());
        let ask = |path: &str| match crate::tools::grep_tool::GrepTool
            .check_permissions(&serde_json::json!({"pattern": "x", "path": path}), &context)
        {
            PermissionResult::Ask {
                message,
                decision_reason,
                ..
            } => (message, decision_reason),
            other => panic!("{path}: {other:?}"),
        };

        let unc = format!("/{}", project.path().display());
        let (message, reason) = ask(&unc);
        assert_eq!(
            message,
            format!(
                "Claude requested permissions to read from {unc}, which appears to be a UNC path that could access network resources."
            )
        );
        assert!(matches!(
            reason,
            Some(PermissionDecisionReason::Other { ref reason })
                if reason == "UNC path detected (defense-in-depth check)"
        ));

        let (message, _) = ask(".");
        assert_eq!(
            message,
            "Claude requested permissions to read from ., which contains a suspicious Windows path pattern that requires manual approval."
        );
    }

    /// DEVIATION(SECURITY) in `check_read_permission_for_tool`: the deny
    /// rules come before the UNC and suspicious-pattern asks, so a path
    /// spelled to trip those asks — a trailing `/.`, a trailing space, a
    /// leading `//` — is denied by `Read(./.env)` in bypass and auto mode
    /// alike (CC asks, which those modes allow). The same holds for a Glob
    /// whose absolute pattern's base is `<cwd>/secret/.`.
    #[test]
    fn spellings_that_trip_the_asks_are_denied_by_a_read_rule_in_every_mode() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempProjectDir::with_files(&[(".env", "S=1"), ("secret/a.txt", "a")]);
        let cwd = project.path().display().to_string();
        for mode in [PermissionMode::BypassPermissions, PermissionMode::Auto] {
            let env_deny = context_with(mode, PermissionBehavior::Deny, "Read", Some("./.env"));
            for path in [
                format!("{cwd}/.env/."),
                format!("{cwd}/.env "),
                format!("/{cwd}/.env"),
            ] {
                assert!(
                    matches!(
                        decide(
                            "Grep",
                            &serde_json::json!({"pattern": "x", "path": path}),
                            &env_deny
                        ),
                        HasPermissionsToUseToolResult::Deny(_)
                    ),
                    "{mode:?} {path:?}"
                );
                match crate::tools::grep_tool::GrepTool.check_permissions(
                    &serde_json::json!({"pattern": "x", "path": path}),
                    &tool_context(env_deny.clone()),
                ) {
                    PermissionResult::Deny { message, .. } => {
                        assert_eq!(
                            message,
                            format!("Permission to read {path} has been denied.")
                        )
                    }
                    other => panic!("{mode:?} {path:?}: {other:?}"),
                }
            }

            let secret_deny =
                context_with(mode, PermissionBehavior::Deny, "Read", Some("./secret"));
            assert!(
                matches!(
                    decide(
                        "Glob",
                        &serde_json::json!({"pattern": format!("{cwd}/secret/./*")}),
                        &secret_deny
                    ),
                    HasPermissionsToUseToolResult::Deny(_)
                ),
                "{mode:?} glob"
            );
        }
    }

    /// DEVIATION(SECURITY) in `paths_to_check`: on POSIX `//proj/x` is
    /// `/proj/x`, so its symlink is followed as any path's and a deny on the
    /// target holds (CC stops at the given `//` form).
    #[test]
    fn a_double_slash_notebook_through_a_link_to_a_denied_target_is_denied() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempProjectDir::with_files(&[("secret.ipynb", "{}")]);
        std::os::unix::fs::symlink(
            project.path().join("secret.ipynb"),
            project.path().join("link.ipynb"),
        )
        .unwrap();
        let raw = format!("/{}/link.ipynb", project.path().display());
        let context = tool_context(context_with(
            PermissionMode::AcceptEdits,
            PermissionBehavior::Deny,
            "Edit",
            Some("./secret.ipynb"),
        ));
        let result = crate::tools::notebook_edit_tool::NotebookEditTool.check_permissions(
            &serde_json::json!({"notebook_path": raw, "cell_id": "c", "new_source": "x"}),
            &context,
        );
        assert!(
            matches!(result, PermissionResult::Deny { .. }),
            "{result:?}"
        );
    }

    /// CC `LSPTool.ts:152-154`: `getPath` is `expandPath(filePath)`, so a
    /// relative `filePath` is checked as its absolute form and the decision
    /// is the absolute path's.
    #[test]
    fn an_lsp_relative_file_path_decides_as_its_absolute_form_like_official() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let project = TempProjectDir::with_files(&[("src/a.rs", "fn a() {}\n")]);
        let absolute = project.path().join("src/a.rs").display().to_string();
        let check = |context: &ToolPermissionContext, file_path: &str| {
            crate::tools::lsp_tool::LspTool.check_permissions(
                &serde_json::json!({
                    "operation": "hover",
                    "filePath": file_path,
                    "line": 1,
                    "character": 1
                }),
                &tool_context(context.clone()),
            )
        };

        let denied = context_with(
            PermissionMode::Default,
            PermissionBehavior::Deny,
            "Read",
            Some("./src/a.rs"),
        );
        for file_path in ["src/a.rs", absolute.as_str()] {
            match check(&denied, file_path) {
                PermissionResult::Deny { message, .. } => assert_eq!(
                    message,
                    format!("Permission to read {absolute} has been denied.")
                ),
                other => panic!("{file_path}: {other:?}"),
            }
        }
        let open = ToolPermissionContext::default();
        assert!(matches!(
            check(&open, "src/a.rs"),
            PermissionResult::Allow { .. }
        ));
        assert!(matches!(
            check(&open, &absolute),
            PermissionResult::Allow { .. }
        ));
    }
}
