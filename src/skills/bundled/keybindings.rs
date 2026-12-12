//! Maps to: CC `skills/bundled/keybindings.ts`: `keybindings-help`, which only
//! the model invokes, with reference tables generated from the keybinding
//! sources of truth.
//!
//! The actions table reads `default_binding_blocks()`, so it carries this
//! port's own defaults: Ctrl+C is `app:exit` (the Cometix-specific deviation
//! in `keybindings/default_bindings.rs`), which leaves `app:interrupt`
//! without a default key, and `voice:pushToTalk` has none while the
//! `voice_mode` feature is off.

use crate::keybindings::default_bindings::default_binding_blocks;
use crate::keybindings::load_user_bindings::is_keybinding_customization_enabled;
use crate::keybindings::reserved_shortcuts::{MACOS_RESERVED, NON_REBINDABLE, TERMINAL_RESERVED};
use crate::keybindings::schema::{
    KEYBINDING_ACTIONS, KEYBINDING_CONTEXT_DESCRIPTIONS, KEYBINDING_CONTEXTS,
};
use crate::keybindings::types::KeybindingWarningSeverity;
use crate::skills::bundled_skills::{BundledSkillDefinition, register_bundled_skill};
use crate::types::message::UserContent;
use crate::utils::slow_operations::json_stringify;
use serde_json::json;
use std::collections::HashMap;

/// Maps to: CC `generateContextsTable` (`:20-28`).
fn generate_contexts_table() -> String {
    markdown_table(
        &["Context", "Description"],
        KEYBINDING_CONTEXTS
            .iter()
            .map(|context| {
                let description = KEYBINDING_CONTEXT_DESCRIPTIONS
                    .iter()
                    .find(|(name, _)| name == context)
                    .map_or("", |(_, description)| description);
                vec![format!("`{context}`"), description.to_string()]
            })
            .collect(),
    )
}

/// Maps to: CC `generateActionsTable` (`:33-56`): each action's keys across
/// every default block, and the context of the first block that binds it.
fn generate_actions_table() -> String {
    let blocks = default_binding_blocks();
    let mut action_info: HashMap<&str, (Vec<&str>, &str)> = HashMap::new();
    // CC's `DEFAULT_BINDINGS` is the template blocks; the runtime-only ones
    // are Rust's own projections.
    for block in blocks.iter().filter(|block| block.include_in_template) {
        for (key, action) in &block.bindings {
            if let Some(action) = action.as_deref().filter(|action| !action.is_empty()) {
                action_info
                    .entry(action)
                    .or_insert_with(|| (Vec::new(), block.context.as_official_str()))
                    .0
                    .push(key);
            }
        }
    }

    markdown_table(
        &["Action", "Default Key(s)", "Context"],
        KEYBINDING_ACTIONS
            .iter()
            .map(|action| {
                let (keys, context) = match action_info.get(action) {
                    Some((keys, context)) => (
                        keys.iter()
                            .map(|key| format!("`{key}`"))
                            .collect::<Vec<_>>()
                            .join(", "),
                        (*context).to_string(),
                    ),
                    None => (
                        "(none)".to_string(),
                        infer_context_from_action(action).to_string(),
                    ),
                };
                vec![format!("`{action}`"), keys, context]
            })
            .collect(),
    )
}

/// Maps to: CC `inferContextFromAction` (`:61-84`).
fn infer_context_from_action(action: &str) -> &'static str {
    let prefix = action.split(':').next().unwrap_or("");
    match prefix {
        "app" => "Global",
        "history" => "Global or Chat",
        "chat" => "Chat",
        "autocomplete" => "Autocomplete",
        "confirm" => "Confirmation",
        "tabs" => "Tabs",
        "transcript" => "Transcript",
        "historySearch" => "HistorySearch",
        "task" => "Task",
        "theme" => "ThemePicker",
        "help" => "Help",
        "attachments" => "Attachments",
        "footer" => "Footer",
        "messageSelector" => "MessageSelector",
        "diff" => "DiffDialog",
        "modelPicker" => "ModelPicker",
        "select" => "Select",
        "permission" => "Confirmation",
        _ => "Unknown",
    }
}

/// Maps to: CC `generateReservedShortcuts` (`:89-112`).
fn generate_reserved_shortcuts() -> String {
    let mut lines = Vec::new();

    lines.push("### Non-rebindable (errors)".to_string());
    for shortcut in NON_REBINDABLE {
        lines.push(format!("- `{}` — {}", shortcut.key, shortcut.reason));
    }

    lines.push(String::new());
    lines.push("### Terminal reserved (errors/warnings)".to_string());
    for shortcut in TERMINAL_RESERVED {
        lines.push(format!(
            "- `{}` — {} ({})",
            shortcut.key,
            shortcut.reason,
            if shortcut.severity == KeybindingWarningSeverity::Error {
                "will not work"
            } else {
                "may conflict"
            }
        ));
    }

    lines.push(String::new());
    lines.push("### macOS reserved (errors)".to_string());
    for shortcut in MACOS_RESERVED {
        lines.push(format!("- `{}` — {}", shortcut.key, shortcut.reason));
    }

    lines.join("\n")
}

/// Maps to: CC `SECTION_INTRO` (`:149-160`).
const SECTION_INTRO: &[&str] = &[
    "# Keybindings Skill",
    "",
    "Create or modify `~/.claude/keybindings.json` to customize keyboard shortcuts.",
    "",
    "## CRITICAL: Read Before Write",
    "",
    "**Always read `~/.claude/keybindings.json` first** (it may not exist yet). Merge changes with existing bindings — never replace the entire file.",
    "",
    "- Use **Edit** tool for modifications to existing files",
    "- Use **Write** tool only if the file does not exist yet",
];

/// Maps to: CC `SECTION_FILE_FORMAT` (`:162-170`), with `FILE_FORMAT_EXAMPLE`
/// (`:114-125`).
fn section_file_format() -> String {
    let file_format_example = json!({
        "$schema": "https://www.schemastore.org/claude-code-keybindings.json",
        "$docs": "https://code.claude.com/docs/en/keybindings",
        "bindings": [
            {
                "context": "Chat",
                "bindings": {
                    "ctrl+e": "chat:externalEditor",
                },
            },
        ],
    });
    [
        "## File Format",
        "",
        "```json",
        &json_stringify(&file_format_example, 2),
        "```",
        "",
        "Always include the `$schema` and `$docs` fields.",
    ]
    .join("\n")
}

/// Maps to: CC `SECTION_KEYSTROKE_SYNTAX` (`:172-186`).
const SECTION_KEYSTROKE_SYNTAX: &[&str] = &[
    "## Keystroke Syntax",
    "",
    "**Modifiers** (combine with `+`):",
    "- `ctrl` (alias: `control`)",
    "- `alt` (aliases: `opt`, `option`) — note: `alt` and `meta` are identical in terminals",
    "- `shift`",
    "- `meta` (aliases: `cmd`, `command`)",
    "",
    "**Special keys**: `escape`/`esc`, `enter`/`return`, `tab`, `space`, `backspace`, `delete`, `up`, `down`, `left`, `right`",
    "",
    "**Chords**: Space-separated keystrokes, e.g. `ctrl+k ctrl+s` (1-second timeout between keystrokes)",
    "",
    "**Examples**: `ctrl+shift+p`, `alt+enter`, `ctrl+k ctrl+n`",
];

/// Maps to: CC `SECTION_UNBINDING` (`:188-196`), with `UNBIND_EXAMPLE`
/// (`:127-132`).
fn section_unbinding() -> String {
    let unbind_example = json!({
        "context": "Chat",
        "bindings": {
            "ctrl+s": null,
        },
    });
    [
        "## Unbinding Default Shortcuts",
        "",
        "Set a key to `null` to remove its default binding:",
        "",
        "```json",
        &json_stringify(&unbind_example, 2),
        "```",
    ]
    .join("\n")
}

/// Maps to: CC `SECTION_INTERACTION` (`:198-204`).
const SECTION_INTERACTION: &[&str] = &[
    "## How User Bindings Interact with Defaults",
    "",
    "- User bindings are **additive** — they are appended after the default bindings",
    "- To **move** a binding to a different key: unbind the old key (`null`) AND add the new binding",
    "- A context only needs to appear in the user's file if they want to change something in that context",
];

/// Maps to: CC `SECTION_COMMON_PATTERNS` (`:206-219`), with `REBIND_EXAMPLE`
/// (`:134-140`) and `CHORD_EXAMPLE` (`:142-147`).
fn section_common_patterns() -> String {
    let rebind_example = json!({
        "context": "Chat",
        "bindings": {
            "ctrl+g": null,
            "ctrl+e": "chat:externalEditor",
        },
    });
    let chord_example = json!({
        "context": "Global",
        "bindings": {
            "ctrl+k ctrl+t": "app:toggleTodos",
        },
    });
    [
        "## Common Patterns",
        "",
        "### Rebind a key",
        "To change the external editor shortcut from `ctrl+g` to `ctrl+e`:",
        "```json",
        &json_stringify(&rebind_example, 2),
        "```",
        "",
        "### Add a chord binding",
        "```json",
        &json_stringify(&chord_example, 2),
        "```",
    ]
    .join("\n")
}

/// Maps to: CC `SECTION_BEHAVIORAL_RULES` (`:221-229`).
const SECTION_BEHAVIORAL_RULES: &[&str] = &[
    "## Behavioral Rules",
    "",
    "1. Only include contexts the user wants to change (minimal overrides)",
    "2. Validate that actions and contexts are from the known lists below",
    "3. Warn the user proactively if they choose a key that conflicts with reserved shortcuts or common tools like tmux (`ctrl+b`) and screen (`ctrl+a`)",
    "4. When adding a new binding for an existing action, the new binding is additive (existing default still works unless explicitly unbound)",
    "5. To fully replace a default binding, unbind the old key AND add the new one",
];

/// Maps to: CC `SECTION_DOCTOR` (`:231-290`).
fn section_doctor() -> String {
    let issues = markdown_table(
        &["Issue", "Cause", "Fix"],
        [
            [
                r#"`keybindings.json must have a "bindings" array`"#,
                "Missing wrapper object",
                r#"Wrap bindings in `{ "bindings": [...] }`"#,
            ],
            [
                r#"`"bindings" must be an array`"#,
                "`bindings` is not an array",
                r#"Set `"bindings"` to an array: `[{ context: ..., bindings: ... }]`"#,
            ],
            [
                r#"`Unknown context "X"`"#,
                "Typo or invalid context name",
                "Use exact context names from the Available Contexts table",
            ],
            [
                r#"`Duplicate key "X" in Y bindings`"#,
                "Same key defined twice in one context",
                "Remove the duplicate; JSON uses only the last value",
            ],
            [
                r#"`"X" may not work: ...`"#,
                "Key conflicts with terminal/OS reserved shortcut",
                "Choose a different key (see Reserved Shortcuts section)",
            ],
            [
                r#"`Could not parse keystroke "X"`"#,
                "Invalid key syntax",
                "Check syntax: use `+` between modifiers, valid key names",
            ],
            [
                r#"`Invalid action for "X"`"#,
                "Action value is not a string or null",
                r#"Actions must be strings like `"app:help"` or `null` to unbind"#,
            ],
        ]
        .into_iter()
        .map(|row| row.map(str::to_string).to_vec())
        .collect(),
    );
    [
        "## Validation with /doctor",
        "",
        r#"The `/doctor` command includes a "Keybinding Configuration Issues" section that validates `~/.claude/keybindings.json`."#,
        "",
        "### Common Issues and Fixes",
        "",
        &issues,
        "",
        "### Example /doctor Output",
        "",
        "```",
        "Keybinding Configuration Issues",
        "Location: ~/.claude/keybindings.json",
        r#"  └ [Error] Unknown context "chat""#,
        "    → Valid contexts: Global, Chat, Autocomplete, ...",
        r#"  └ [Warning] "ctrl+c" may not work: Terminal interrupt (SIGINT)"#,
        "```",
        "",
        "**Errors** prevent bindings from working and must be fixed. **Warnings** indicate potential conflicts but the binding may still work.",
    ]
    .join("\n")
}

/// Maps to: CC `registerKeybindingsSkill` (`:292-327`).
pub fn register_keybindings_skill() {
    register_bundled_skill(BundledSkillDefinition {
        allowed_tools: &["Read"],
        user_invocable: false,
        is_enabled: Some(is_keybinding_customization_enabled),
        ..BundledSkillDefinition::new(
            "keybindings-help",
            r#"Use when the user wants to customize keyboard shortcuts, rebind keys, add chord bindings, or modify ~/.claude/keybindings.json. Examples: "rebind ctrl+s", "add a chord shortcut", "change the submit key", "customize keybindings"."#,
            get_prompt_for_command,
        )
    });
}

/// CC `:300-325`: the sections, the generated tables last, then any
/// arguments as the user's request.
fn get_prompt_for_command(
    args: &str,
    _context: &crate::tool::ToolUseContext,
) -> anyhow::Result<Vec<UserContent>> {
    // Generate reference tables dynamically from source-of-truth arrays
    let contexts_table = generate_contexts_table();
    let actions_table = generate_actions_table();
    let reserved_shortcuts = generate_reserved_shortcuts();

    let mut sections = vec![
        SECTION_INTRO.join("\n"),
        section_file_format(),
        SECTION_KEYSTROKE_SYNTAX.join("\n"),
        section_unbinding(),
        SECTION_INTERACTION.join("\n"),
        section_common_patterns(),
        SECTION_BEHAVIORAL_RULES.join("\n"),
        section_doctor(),
        format!("## Reserved Shortcuts\n\n{reserved_shortcuts}"),
        format!("## Available Contexts\n\n{contexts_table}"),
        format!("## Available Actions\n\n{actions_table}"),
    ];

    if !args.is_empty() {
        sections.push(format!("## User Request\n\n{args}"));
    }

    Ok(vec![UserContent::Text(sections.join("\n\n").into())])
}

/// Maps to: CC `markdownTable` (`:332-339`).
fn markdown_table(headers: &[&str], rows: Vec<Vec<String>>) -> String {
    let separator = vec!["---"; headers.len()];
    let mut lines = vec![
        format!("| {} |", headers.join(" | ")),
        format!("| {} |", separator.join(" | ")),
    ];
    lines.extend(rows.iter().map(|row| format!("| {} |", row.join(" | "))));
    lines.join("\n")
}
