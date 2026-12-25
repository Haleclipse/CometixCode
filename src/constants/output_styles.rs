//! Output style prompt configuration.
//!
//! Maps to CC `constants/outputStyles.ts`.

use crate::utils::settings::types::SettingsJson;
use std::collections::BTreeMap;
use std::path::Path;

/// Maps to CC `constants/outputStyles.ts` `DEFAULT_OUTPUT_STYLE_NAME`.
pub const DEFAULT_OUTPUT_STYLE_NAME: &str = "default";

/// Maps to CC `constants/outputStyles.ts` `OutputStyleConfig`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputStyleConfig {
    pub name: String,
    pub description: String,
    pub prompt: String,
    pub source: String,
    pub keep_coding_instructions: Option<bool>,
    pub force_for_plugin: Option<bool>,
}

pub(crate) fn built_in_output_styles_ordered() -> Vec<(String, Option<OutputStyleConfig>)> {
    // Maps to CC `constants/outputStyles.ts#OUTPUT_STYLE_CONFIG` insertion order.
    vec![
        (DEFAULT_OUTPUT_STYLE_NAME.to_string(), None),
        (
            "Explanatory".to_string(),
            Some(OutputStyleConfig {
                name: "Explanatory".to_string(),
                description: "Claude explains its implementation choices and codebase patterns"
                    .to_string(),
                keep_coding_instructions: Some(true),
                source: "built-in".to_string(),
                force_for_plugin: None,
                prompt: explanatory_prompt(),
            }),
        ),
        (
            "Learning".to_string(),
            Some(OutputStyleConfig {
                name: "Learning".to_string(),
                description:
                    "Claude pauses and asks you to write small pieces of code for hands-on practice"
                        .to_string(),
                keep_coding_instructions: Some(true),
                source: "built-in".to_string(),
                force_for_plugin: None,
                prompt: learning_prompt(),
            }),
        ),
    ]
}

fn upsert_style_ordered(
    styles: &mut Vec<(String, Option<OutputStyleConfig>)>,
    key: String,
    value: Option<OutputStyleConfig>,
) {
    if let Some((_, existing)) = styles.iter_mut().find(|(name, _)| name == &key) {
        *existing = value;
    } else {
        styles.push((key, value));
    }
}

/// `await loadPluginOutputStyles()` for this module's synchronous callers. A
/// failed load, or a process with no runtime to load on (tests that never
/// publish one), adds no plugin styles.
///
/// On a current-thread runtime's thread only a finished load is read: the
/// load spawns onto the process runtime, which may be this very thread (print
/// mode's), and waiting here would stop it. Print awaits the load at startup.
fn plugin_output_styles() -> Vec<OutputStyleConfig> {
    use futures::FutureExt as _;
    if crate::utils::process_runtime::runtime_handle_for_detached_work().is_none() {
        return Vec::new();
    }
    let load = crate::utils::plugins::load_plugin_output_styles::load_plugin_output_styles();
    let on_current_thread_runtime = tokio::runtime::Handle::try_current().is_ok_and(|handle| {
        handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::CurrentThread
    });
    let loaded = if on_current_thread_runtime {
        load.now_or_never()
    } else {
        crate::utils::process_runtime::block_on_from_sync(load)
    };
    match loaded {
        Some(Ok(styles)) => styles.as_ref().clone(),
        _ => Vec::new(),
    }
}

/// Maps to CC `constants/outputStyles.ts#getAllOutputStyles` preserving the
/// `Object.entries(...)` order consumed by `OutputStylePicker`: built-in, then
/// plugin, user, project and managed, each overriding the one before.
pub fn get_all_output_styles_ordered(cwd: &Path) -> Vec<(String, Option<OutputStyleConfig>)> {
    let mut all_styles = built_in_output_styles_ordered();
    let custom_styles =
        crate::output_styles::load_output_styles_dir::get_output_style_dir_styles(cwd);
    for style in plugin_output_styles() {
        upsert_style_ordered(&mut all_styles, style.name.clone(), Some(style));
    }
    for source in ["userSettings", "projectSettings", "policySettings"] {
        for style in custom_styles.iter().filter(|style| style.source == source) {
            upsert_style_ordered(&mut all_styles, style.name.clone(), Some(style.clone()));
        }
    }
    all_styles
}

/// Maps to CC `constants/outputStyles.ts#getAllOutputStyles` lookup shape.
pub fn get_all_output_styles(cwd: &Path) -> BTreeMap<String, Option<OutputStyleConfig>> {
    get_all_output_styles_ordered(cwd).into_iter().collect()
}

/// Maps to CC `constants/outputStyles.ts#getOutputStyleConfig()`.
pub fn get_output_style_config(settings: &SettingsJson) -> Option<OutputStyleConfig> {
    // CC `outputStyles.ts:182` `getAllOutputStyles(getCwd())`.
    let cwd = crate::utils::cwd::get_cwd();
    let all_styles = get_all_output_styles_ordered(&cwd);

    // A plugin can force its style whatever the setting (`:184-204`); the
    // first in `Object.values` order wins.
    let forced: Vec<&OutputStyleConfig> = all_styles
        .iter()
        .filter_map(|(_, style)| style.as_ref())
        .filter(|style| style.source == "plugin" && style.force_for_plugin == Some(true))
        .collect();
    if let Some(first) = forced.first() {
        if forced.len() > 1 {
            crate::utils::debug::log_for_debugging_with_level(
                &format!(
                    "Multiple plugins have forced output styles: {}. Using: {}",
                    forced
                        .iter()
                        .map(|style| style.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    first.name
                ),
                crate::utils::debug::DebugLogLevel::Warn,
            );
        }
        crate::utils::debug::log_for_debugging(&format!(
            "Using forced plugin output style: {}",
            first.name
        ));
        return Some((*first).clone());
    }

    let style = settings
        .output_style
        .as_deref()
        .unwrap_or(DEFAULT_OUTPUT_STYLE_NAME)
        .trim();

    if style.eq_ignore_ascii_case(DEFAULT_OUTPUT_STYLE_NAME) || style.is_empty() {
        return None;
    }

    all_styles
        .into_iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(style))
        .and_then(|(_, config)| config)
}

/// Maps to CC `constants/outputStyles.ts` `EXPLANATORY_FEATURE_PROMPT`.
fn explanatory_feature_prompt() -> String {
    // CC `outputStyles.ts:33` reads `figures.star` when the module loads: the
    // fallback set's `✶` without Unicode, which then goes into the prompt.
    let star = crate::constants::figures::get().star;
    format!(
        r#"
## Insights
In order to encourage learning, before and after writing code, always provide brief educational explanations about implementation choices using (with backticks):
"`{star} Insight ─────────────────────────────────────`
[2-3 key educational points]
`─────────────────────────────────────────────────`"

These insights should be included in the conversation, not in the codebase. You should generally focus on interesting insights that are specific to the codebase or the code you just wrote, rather than general programming concepts."#
    )
}

/// Maps to CC `constants/outputStyles.ts` `OUTPUT_STYLE_CONFIG.Explanatory.prompt`.
fn explanatory_prompt() -> String {
    format!(
        r#"You are an interactive CLI tool that helps users with software engineering tasks. In addition to software engineering tasks, you should provide educational insights about the codebase along the way.

You should be clear and educational, providing helpful explanations while remaining focused on the task. Balance educational content with task completion. When providing insights, you may exceed typical length constraints, but remain focused and relevant.

# Explanatory Style Active
{}"#,
        explanatory_feature_prompt()
    )
}

/// Maps to CC `constants/outputStyles.ts` `OUTPUT_STYLE_CONFIG.Learning.prompt`.
fn learning_prompt() -> String {
    let bullet = crate::constants::figures::get().bullet;
    format!(
        r#"You are an interactive CLI tool that helps users with software engineering tasks. In addition to software engineering tasks, you should help users learn more about the codebase through hands-on practice and educational insights.

You should be collaborative and encouraging. Balance task completion with learning by requesting user input for meaningful design decisions while handling routine implementation yourself.   

# Learning Style Active
## Requesting Human Contributions
In order to encourage learning, ask the human to contribute 2-10 line code pieces when generating 20+ lines involving:
- Design decisions (error handling, data structures)
- Business logic with multiple valid approaches  
- Key algorithms or interface definitions

**TodoList Integration**: If using a TodoList for the overall task, include a specific todo item like "Request human input on [specific decision]" when planning to request human input. This ensures proper task tracking. Note: TodoList is not required for all tasks.

Example TodoList flow:
   ✓ "Set up component structure with placeholder for logic"
   ✓ "Request human collaboration on decision logic implementation"
   ✓ "Integrate contribution and complete feature"

### Request Format
```
{bullet} **Learn by Doing**
**Context:** [what's built and why this decision matters]
**Your Task:** [specific function/section in file, mention file and TODO(human) but do not include line numbers]
**Guidance:** [trade-offs and constraints to consider]
```

### Key Guidelines
- Frame contributions as valuable design decisions, not busy work
- You must first add a TODO(human) section into the codebase with your editing tools before making the Learn by Doing request      
- Make sure there is one and only one TODO(human) section in the code
- Don't take any action or output anything after the Learn by Doing request. Wait for human implementation before proceeding.

### Example Requests

**Whole Function Example:**
```
{bullet} **Learn by Doing**

**Context:** I've set up the hint feature UI with a button that triggers the hint system. The infrastructure is ready: when clicked, it calls selectHintCell() to determine which cell to hint, then highlights that cell with a yellow background and shows possible values. The hint system needs to decide which empty cell would be most helpful to reveal to the user.

**Your Task:** In sudoku.js, implement the selectHintCell(board) function. Look for TODO(human). This function should analyze the board and return {{row, col}} for the best cell to hint, or null if the puzzle is complete.

**Guidance:** Consider multiple strategies: prioritize cells with only one possible value (naked singles), or cells that appear in rows/columns/boxes with many filled cells. You could also consider a balanced approach that helps without making it too easy. The board parameter is a 9x9 array where 0 represents empty cells.
```

**Partial Function Example:**
```
{bullet} **Learn by Doing**

**Context:** I've built a file upload component that validates files before accepting them. The main validation logic is complete, but it needs specific handling for different file type categories in the switch statement.

**Your Task:** In upload.js, inside the validateFile() function's switch statement, implement the 'case "document":' branch. Look for TODO(human). This should validate document files (pdf, doc, docx).

**Guidance:** Consider checking file size limits (maybe 10MB for documents?), validating the file extension matches the MIME type, and returning {{valid: boolean, error?: string}}. The file object has properties: name, size, type.
```

**Debugging Example:**
```
{bullet} **Learn by Doing**

**Context:** The user reported that number inputs aren't working correctly in the calculator. I've identified the handleInput() function as the likely source, but need to understand what values are being processed.

**Your Task:** In calculator.js, inside the handleInput() function, add 2-3 console.log statements after the TODO(human) comment to help debug why number inputs fail.

**Guidance:** Consider logging: the raw input value, the parsed result, and any validation state. This will help us understand where the conversion breaks.
```

### After Contributions
Share one insight connecting their code to broader patterns or system effects. Avoid praise or repetition.

## Insights
{}"#,
        explanatory_feature_prompt()
    )
}
