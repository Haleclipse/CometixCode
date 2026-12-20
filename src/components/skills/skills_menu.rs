//! Maps to: CC `components/skills/SkillsMenu.tsx:1-205`.

use crate::components::configurable_shortcut_hint::ConfigurableShortcutHint;
use crate::components::design_system::dialog::Dialog;
use crate::components::design_system::keyboard_shortcut_hint::KeyboardShortcutHintStyleContext;
use crate::skills::load_skills_dir::{
    SkillCommand, SkillLoadedFrom, SkillSource, SkillsPathSource,
    estimate_skill_frontmatter_tokens, get_skills_path,
};
use crate::types::command::{CommandResultDisplay, LocalCommandUiDone};
use crate::utils::file::get_display_path;
use crate::utils::format::format_tokens;
use iocraft::prelude::*;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SkillMenuSource {
    PolicySettings,
    UserSettings,
    ProjectSettings,
    LocalSettings,
    FlagSettings,
    Plugin,
    Mcp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillMenuLoadedFrom {
    Skills,
    CommandsDeprecated,
    Plugin,
    Bundled,
    Mcp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillMenuCommand {
    pub name: String,
    pub display_name: Option<String>,
    pub description: String,
    pub when_to_use: Option<String>,
    pub source: SkillMenuSource,
    pub loaded_from: SkillMenuLoadedFrom,
    pub plugin_name: Option<String>,
}

impl SkillMenuCommand {
    pub fn command_name(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.name)
    }
}

impl From<&SkillCommand> for SkillMenuCommand {
    fn from(skill: &SkillCommand) -> Self {
        Self {
            name: skill.name.clone(),
            display_name: skill.display_name.clone(),
            description: skill.description.clone(),
            when_to_use: skill.when_to_use.clone(),
            source: match skill.source {
                SkillSource::PolicySettings => SkillMenuSource::PolicySettings,
                SkillSource::UserSettings => SkillMenuSource::UserSettings,
                SkillSource::ProjectSettings => SkillMenuSource::ProjectSettings,
            },
            loaded_from: match skill.loaded_from {
                SkillLoadedFrom::Skills => SkillMenuLoadedFrom::Skills,
                SkillLoadedFrom::CommandsDeprecated => SkillMenuLoadedFrom::CommandsDeprecated,
                SkillLoadedFrom::Plugin => SkillMenuLoadedFrom::Plugin,
                SkillLoadedFrom::Bundled => SkillMenuLoadedFrom::Bundled,
                SkillLoadedFrom::Mcp => SkillMenuLoadedFrom::Mcp,
            },
            plugin_name: None,
        }
    }
}

fn source_title(source: SkillMenuSource) -> &'static str {
    match source {
        SkillMenuSource::PolicySettings => "Managed skills",
        SkillMenuSource::UserSettings => "User skills",
        SkillMenuSource::ProjectSettings => "Project skills",
        SkillMenuSource::LocalSettings => "Project, gitignored skills",
        SkillMenuSource::FlagSettings => "Cli flag skills",
        SkillMenuSource::Plugin => "Plugin skills",
        SkillMenuSource::Mcp => "MCP skills",
    }
}

/// Maps to: CC `SkillsMenu.tsx:70` `getDisplayPath(getSkillsPath(source, …))`.
///
/// `getSkillsPath` itself is the loader's, imported here exactly as CC imports
/// it from `loadSkillsDir.js`. Only the UI-enum → `SettingSource` projection is
/// local. Bundled skills have no group (`SkillsMenu.tsx:80-101`).
fn skills_path(source: SkillMenuSource, directory: &str) -> String {
    use crate::utils::settings::constants::SettingSource;

    let path = match source {
        SkillMenuSource::PolicySettings => {
            get_skills_path(SkillsPathSource::Setting(SettingSource::Policy), directory)
        }
        SkillMenuSource::UserSettings => {
            get_skills_path(SkillsPathSource::Setting(SettingSource::User), directory)
        }
        SkillMenuSource::ProjectSettings => {
            get_skills_path(SkillsPathSource::Setting(SettingSource::Project), directory)
        }
        SkillMenuSource::LocalSettings => {
            get_skills_path(SkillsPathSource::Setting(SettingSource::Local), directory)
        }
        SkillMenuSource::FlagSettings => {
            get_skills_path(SkillsPathSource::Setting(SettingSource::Flag), directory)
        }
        SkillMenuSource::Plugin => get_skills_path(SkillsPathSource::Plugin, directory),
        SkillMenuSource::Mcp => PathBuf::new(),
    };
    get_display_path(&path.display().to_string())
}

fn source_subtitle(source: SkillMenuSource, skills: &[SkillMenuCommand]) -> Option<String> {
    if source == SkillMenuSource::Mcp {
        let mut servers = Vec::<String>::new();
        for server in skills.iter().filter_map(|skill| {
            skill
                .name
                .split_once(':')
                .map(|(server, _)| server.to_string())
        }) {
            if !servers.contains(&server) {
                servers.push(server);
            }
        }
        return (!servers.is_empty()).then(|| servers.join(", "));
    }
    let path = skills_path(source, "skills");
    Some(
        if skills
            .iter()
            .any(|skill| skill.loaded_from == SkillMenuLoadedFrom::CommandsDeprecated)
        {
            format!("{path}, {}", skills_path(source, "commands"))
        } else {
            path
        },
    )
}

/// Maps to: CC `SkillsMenu.tsx:138` `estimateSkillFrontmatterTokens(skill)` —
/// the row-level call. The estimator itself belongs to the loader, which is
/// where CC exports it from (`loadSkillsDir.ts:100-105`).
fn estimate_row_frontmatter_tokens(skill: &SkillMenuCommand) -> u64 {
    estimate_skill_frontmatter_tokens(
        &skill.name,
        &skill.description,
        skill.when_to_use.as_deref(),
    )
    .max(0) as u64
}

fn grouped_skills(
    commands: &[SkillMenuCommand],
) -> BTreeMap<SkillMenuSource, Vec<SkillMenuCommand>> {
    let mut groups = BTreeMap::new();
    for command in commands {
        groups
            .entry(command.source)
            .or_insert_with(Vec::new)
            .push(command.clone());
    }
    for group in groups.values_mut() {
        group.sort_by(|a, b| a.command_name().cmp(b.command_name()));
    }
    groups
}

#[derive(Default, Props)]
pub struct SkillsMenuProps<'a> {
    pub commands: Vec<SkillMenuCommand>,
    pub on_exit: HandlerMut<'a, LocalCommandUiDone>,
}

/// Maps to: CC `SkillsMenu`.
#[component]
pub fn SkillsMenu<'a>(
    props: &mut SkillsMenuProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let mut pending_done = hooks.use_state(|| Option::<LocalCommandUiDone>::None);
    // CC `<Text dimColor>` is ThemedText's `inactive` foreground, not SGR dim.
    let inactive = hooks
        .try_use_context::<crate::utils::theme::Theme>()
        .map(|theme| theme.inactive)
        .unwrap_or_else(|| crate::utils::theme::current().inactive);
    let hint_style = KeyboardShortcutHintStyleContext {
        color: Some(inactive),
        ..Default::default()
    };
    let done = { pending_done.read().clone() };
    if let Some(done) = done {
        pending_done.set(None);
        (props.on_exit)(done);
    }
    let skills = props.commands.clone();
    let groups = grouped_skills(&skills);
    let count = skills.len();
    let mut pending_done_for_cancel = pending_done;
    let cancel = move |_: ()| {
        pending_done_for_cancel.set(Some(LocalCommandUiDone {
            result: Some("Skills dialog dismissed".to_string()),
            display: Some(CommandResultDisplay::System),
            ..Default::default()
        }));
    };

    if skills.is_empty() {
        return element! {
            Dialog(
                title: "Skills".to_string(),
                subtitle: "No skills found".to_string(),
                hide_input_guide: true,
                on_cancel: cancel,
            ) {
                Text(content: "Create skills in .claude/skills/ or ~/.claude/skills/".to_string(), color: inactive)
                ContextProvider(value: Context::owned(hint_style)) {
                    ConfigurableShortcutHint(
                        action: "confirm:no".to_string(), context: "Confirmation".to_string(),
                        fallback: "Esc".to_string(), description: "close".to_string(),
                        italic: true,
                    )
                }
            }
        };
    }

    let order = [
        SkillMenuSource::ProjectSettings,
        SkillMenuSource::UserSettings,
        SkillMenuSource::PolicySettings,
        SkillMenuSource::Plugin,
        SkillMenuSource::Mcp,
    ];
    let rows = order.into_iter().filter_map(|source| {
        let group = groups.get(&source)?;
        let subtitle = source_subtitle(source, group);
        let items = group.iter().map(|skill| {
            let plugin = skill.plugin_name.as_ref().map(|name| format!(" · {name}")).unwrap_or_default();
            element! { View(flex_direction: FlexDirection::Row) {
                Text(content: skill.command_name().to_string())
                Text(content: format!("{plugin} · ~{} description tokens", format_tokens(estimate_row_frontmatter_tokens(skill))), color: inactive)
            }}
        }).collect::<Vec<_>>();
        Some(element! { View(flex_direction: FlexDirection::Column) {
            View(flex_direction: FlexDirection::Row) {
                Text(content: source_title(source).to_string(), weight: Weight::Bold, color: inactive)
                #(subtitle.map(|value| element! { Text(content: format!(" ({value})"), color: inactive) }))
            }
            #(items)
        }})
    }).collect::<Vec<_>>();

    element! {
        Dialog(
            title: "Skills".to_string(),
            subtitle: format!("{count} {}", if count == 1 { "skill" } else { "skills" }),
            hide_input_guide: true,
            on_cancel: cancel,
        ) {
            View(flex_direction: FlexDirection::Column, gap: 1) { #(rows) }
            ContextProvider(value: Context::owned(hint_style)) {
                ConfigurableShortcutHint(
                    action: "confirm:no".to_string(), context: "Confirmation".to_string(),
                    fallback: "Esc".to_string(), description: "close".to_string(),
                    italic: true,
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(
        name: &str,
        source: SkillMenuSource,
        loaded_from: SkillMenuLoadedFrom,
    ) -> SkillMenuCommand {
        SkillMenuCommand {
            name: name.to_string(),
            display_name: None,
            description: "A useful description".to_string(),
            when_to_use: Some("Use for tests".to_string()),
            source,
            loaded_from,
            plugin_name: None,
        }
    }

    #[test]
    fn token_estimate_uses_js_utf16_length_and_rounding() {
        let mut command = skill(
            "😀",
            SkillMenuSource::UserSettings,
            SkillMenuLoadedFrom::Skills,
        );
        command.description.clear();
        command.when_to_use = None;
        assert_eq!(estimate_row_frontmatter_tokens(&command), 1);
    }
}
