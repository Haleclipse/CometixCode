//! Maps to: CC `tools/ConfigTool/prompt.ts` (the whole file).
//!
//! The `SUPPORTED_SETTINGS` registry this reads lives in
//! [`super::supported_settings`], and `CONFIG_TOOL_NAME` in
//! [`super::constants`] — one Rust file per CC file.

use super::supported_settings::{
    SettingSource, SettingType, get_options_for_setting, supported_settings,
};

/// Maps to: CC `prompt.ts:9` `DESCRIPTION`.
pub const DESCRIPTION: &str = "Get or set Claude Code configuration settings.";

/// Maps to: CC `prompt.ts:14-77` `generatePrompt`.
pub fn generate_prompt() -> String {
    let mut global_settings = Vec::new();
    let mut project_settings = Vec::new();

    for config in supported_settings() {
        // `model` gets its own section with dynamic options.
        if config.key == "model" {
            continue;
        }
        // Voice settings are registered at build time but gated by GrowthBook at
        // runtime; hide them from the prompt when the kill-switch is on.
        if cfg!(feature = "voice_mode")
            && config.key == "voiceEnabled"
            && !crate::voice::voice_mode_enabled::is_voice_growth_book_enabled()
        {
            continue;
        }

        let mut line = format!("- {}", config.key);
        if let Some(options) = get_options_for_setting(config.key) {
            line.push_str(&format!(
                ": {}",
                options
                    .iter()
                    .map(|option| format!("\"{option}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        } else if config.setting_type == SettingType::Boolean {
            line.push_str(": true/false");
        }
        line.push_str(&format!(" - {}", config.description));

        if config.source == SettingSource::Global {
            global_settings.push(line);
        } else {
            project_settings.push(line);
        }
    }

    format!(
        "Get or set Claude Code configuration settings.\n\n  View or change Claude Code settings. Use when the user requests configuration changes, asks about current settings, or when adjusting a setting would benefit them.\n\n\n## Usage\n- **Get current value:** Omit the \"value\" parameter\n- **Set new value:** Include the \"value\" parameter\n\n## Configurable settings list\nThe following settings are available for you to change:\n\n### Global Settings (stored in ~/.claude.json)\n{}\n\n### Project Settings (stored in settings.json)\n{}\n\n{}## Examples\n- Get theme: {{ \"setting\": \"theme\" }}\n- Set dark theme: {{ \"setting\": \"theme\", \"value\": \"dark\" }}\n- Enable vim mode: {{ \"setting\": \"editorMode\", \"value\": \"vim\" }}\n- Enable verbose: {{ \"setting\": \"verbose\", \"value\": true }}\n- Change model: {{ \"setting\": \"model\", \"value\": \"opus\" }}\n- Change permission mode: {{ \"setting\": \"permissions.defaultMode\", \"value\": \"plan\" }}\n",
        global_settings.join("\n"),
        project_settings.join("\n"),
        generate_model_section(),
    )
}

/// Maps to: CC `prompt.ts:79-93` `generateModelSection`. The template
/// interpolates `${modelSection}\n## Examples`, so the trailing newline here
/// belongs to the template, not the section.
///
/// Unlike `supported_settings::model_option_values` this keeps the
/// `value: null` default entry and renders it as `null/"default"` (`:83`).
///
/// The `catch` branch (`:89-92`) is reachable only through an unwind: every
/// read in the `get_model_options()` call graph is infallible here, unlike the
/// source's `getSettings_DEPRECATED`/`getModelStrings`/`getGlobalConfig`.
fn generate_model_section() -> String {
    let Ok(options) =
        std::panic::catch_unwind(|| crate::utils::model::model_options::get_model_options(false))
    else {
        return "## Model\n- model - Override the default model (sonnet, opus, haiku, best, or full model ID)\n"
            .to_string();
    };

    let lines = options
        .iter()
        .map(|option| {
            let value = match &option.value {
                Some(value) => format!("\"{value}\""),
                None => "null/\"default\"".to_string(),
            };
            let description = option
                .description_for_model
                .as_deref()
                .unwrap_or(&option.description);
            format!("  - {value}: {description}")
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!("## Model\n- model - Override the default model. Available options:\n{lines}\n")
}
