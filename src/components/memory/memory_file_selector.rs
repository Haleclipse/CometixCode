//! Maps to: CC `components/memory/MemoryFileSelector.tsx:1-324`.
//!
//! The selector owns file/folder options, toggle focus, settings writes, and
//! local folder opening. Imported/nested CLAUDE.md metadata and live dream-task
//! state remain explicit upstream-service seams because Rust's current
//! `ClaudeMdFile`/`AppState` projections do not expose those fields yet.

use crate::components::custom_select::{Select, SelectLayout, SelectOptionData};
use crate::components::design_system::list_item::ListItem;
use crate::hooks::use_exit_on_ctrl_cd_with_keybindings::use_exit_on_ctrl_cd_with_keybindings;
use crate::keybindings::keybinding_context::KeybindingRuntime;
use crate::keybindings::types::ContextName;
use crate::keybindings::use_keybinding::use_keybinding;
use crate::tools::agent_tool::agent_memory::get_agent_memory_dir;
use crate::tools::agent_tool::load_agents_dir::get_agent_definitions_with_overrides;
use crate::utils::claudemd::{
    ClaudeMdFile, ClaudeMdKind, ClaudeMdSource, discover_claude_md_files,
};
use crate::utils::format::format_relative_time_ago_millis;
use crate::utils::settings::{SettingSource, update_settings_for_source};
use crate::utils::{browser::open_path, file::get_display_path};
use iocraft::prelude::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const VISIBLE_MEMORY_OPTION_COUNT: usize = 5;
pub const OPEN_FOLDER_PREFIX: &str = "__open_folder__";

static LAST_SELECTED_PATH: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

#[derive(Clone, Debug, PartialEq, Eq)]
enum MemorySelectorAction {
    Cancel,
    Select(String),
    OpenFolder(PathBuf),
    ToggleAutoMemory,
    ToggleAutoDream,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MemoryFocus {
    AutoMemory,
    AutoDream,
    Select,
}

fn project_is_in_git_repo(cwd: &Path) -> bool {
    cwd.ancestors().any(|dir| dir.join(".git").exists())
}

fn default_user_memory_path(config_home: &Path) -> PathBuf {
    config_home.join("CLAUDE.md")
}

fn default_project_memory_path(cwd: &Path) -> PathBuf {
    cwd.join("CLAUDE.md")
}

fn memory_option_description(
    source: ClaudeMdSource,
    path: &Path,
    user_memory_path: &Path,
    project_memory_path: &Path,
    cwd: &Path,
    parent: Option<&Path>,
    is_nested: bool,
) -> String {
    if source == ClaudeMdSource::UserGlobal && !is_nested && path == user_memory_path {
        "Saved in ~/.claude/CLAUDE.md".to_string()
    } else if source == ClaudeMdSource::Project && !is_nested && path == project_memory_path {
        if project_is_in_git_repo(cwd) {
            "Checked in at ./CLAUDE.md".to_string()
        } else {
            "Saved in ./CLAUDE.md".to_string()
        }
    } else if parent.is_some() {
        "@-imported".to_string()
    } else if is_nested {
        "dynamically loaded".to_string()
    } else {
        String::new()
    }
}

fn memory_option_label(
    source: ClaudeMdSource,
    path: &Path,
    user_memory_path: &Path,
    project_memory_path: &Path,
    exists: bool,
    is_nested: bool,
    depth: usize,
) -> String {
    if source == ClaudeMdSource::UserGlobal && !is_nested && path == user_memory_path {
        "User memory".to_string()
    } else if source == ClaudeMdSource::Project && !is_nested && path == project_memory_path {
        "Project memory".to_string()
    } else {
        let exists_label = if exists { "" } else { " (new)" };
        let display = get_display_path(&path.display().to_string());
        if depth > 0 {
            format!("{}L {display}{exists_label}", "  ".repeat(depth - 1))
        } else {
            format!("{display}{exists_label}")
        }
    }
}

fn memory_select_options(
    cwd: &Path,
    config_home: &Path,
    existing_files: &[ClaudeMdFile],
    auto_memory_path: Option<&Path>,
) -> Vec<SelectOptionData> {
    let user_memory_path = default_user_memory_path(config_home);
    let project_memory_path = default_project_memory_path(cwd);
    let selectable_files = existing_files
        .iter()
        .filter(|file| !matches!(file.kind, ClaudeMdKind::AutoMem | ClaudeMdKind::TeamMem))
        .collect::<Vec<_>>();
    let mut seen = selectable_files
        .iter()
        .map(|file| file.path.clone())
        .collect::<HashSet<_>>();
    let mut entries = selectable_files
        .into_iter()
        .map(|file| {
            (
                file.path.clone(),
                file.source,
                true,
                file.parent.clone(),
                file.is_nested,
            )
        })
        .collect::<Vec<_>>();

    if seen.insert(user_memory_path.clone()) {
        entries.push((
            user_memory_path.clone(),
            ClaudeMdSource::UserGlobal,
            false,
            None,
            false,
        ));
    }
    if seen.insert(project_memory_path.clone()) {
        entries.push((
            project_memory_path.clone(),
            ClaudeMdSource::Project,
            false,
            None,
            false,
        ));
    }

    let mut depths = std::collections::HashMap::<PathBuf, usize>::new();
    let mut options = entries
        .into_iter()
        .map(|(path, source, exists, parent, is_nested)| {
            let depth = parent
                .as_ref()
                .and_then(|parent| depths.get(parent))
                .copied()
                .unwrap_or(0)
                + usize::from(parent.is_some());
            depths.insert(path.clone(), depth);
            SelectOptionData {
                label: memory_option_label(
                    source,
                    &path,
                    &user_memory_path,
                    &project_memory_path,
                    exists,
                    is_nested,
                    depth,
                ),
                value: path.display().to_string(),
                description: Some(memory_option_description(
                    source,
                    &path,
                    &user_memory_path,
                    &project_memory_path,
                    cwd,
                    parent.as_deref(),
                    is_nested,
                )),
                dim_description: true,
                disabled: false,
                input: None,
            }
        })
        .collect::<Vec<_>>();

    if let Some(path) = auto_memory_path {
        options.push(SelectOptionData {
            label: "Open auto-memory folder".to_string(),
            value: format!("{OPEN_FOLDER_PREFIX}{}", path.display()),
            description: None,
            dim_description: true,
            disabled: false,
            input: None,
        });
    }

    options
}

fn append_agent_memory_folder_options(
    options: &mut Vec<SelectOptionData>,
    cwd: &Path,
    auto_memory_enabled: bool,
) {
    if !auto_memory_enabled {
        return;
    }
    let definitions = get_agent_definitions_with_overrides(cwd);
    for agent in definitions.active_agents {
        let Some(scope) = agent.memory else {
            continue;
        };
        let directory = get_agent_memory_dir(&agent.agent_type, scope, cwd);
        options.push(SelectOptionData {
            label: format!("Open {} agent memory", agent.agent_type),
            value: format!("{OPEN_FOLDER_PREFIX}{}", directory.display()),
            description: Some(format!("{} scope", scope.official_name())),
            dim_description: true,
            ..SelectOptionData::default()
        });
    }
}

fn unix_time_millis(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

fn persist_user_memory_toggle(key: &str, value: bool) {
    let updates = serde_json::Map::from_iter([(key.to_string(), serde_json::Value::Bool(value))]);
    // Official updateSettingsForSource reports through the settings subsystem;
    // the selector keeps its optimistic local state even if persistence fails.
    let _ = update_settings_for_source(SettingSource::User, &updates);
}

fn visible_from_index(focused_index: usize, count: usize, visible_count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    let visible_count = visible_count.max(1).min(count);
    focused_index
        .saturating_add(1)
        .saturating_sub(visible_count)
        .min(count.saturating_sub(visible_count))
}

#[derive(Default, Props)]
pub struct MemoryFileSelectorProps<'a> {
    pub on_select: HandlerMut<'a, String>,
    pub on_cancel: HandlerMut<'a, ()>,
}

/// Maps to: CC `MemoryFileSelector`.
#[component]
pub fn MemoryFileSelector<'a>(
    props: &mut MemoryFileSelectorProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    let cwd = crate::bootstrap::state::get_original_cwd();
    let config_home = crate::utils::env_utils::get_claude_config_home_dir();
    let resolved_auto_memory_path = crate::memdir::paths::get_auto_mem_path();
    // CC `:206-212`: the toggles' local copies of the settings, and the
    // dream row worked out at mount so it does not vanish when auto-memory
    // is toggled off mid-navigation.
    let mut auto_memory_on = hooks.use_state(crate::memdir::paths::is_auto_memory_enabled);
    let mut auto_dream_on =
        hooks.use_state(crate::services::auto_dream::config::is_auto_dream_enabled);
    let show_dream_row = hooks.use_state(crate::memdir::paths::is_auto_memory_enabled);
    // CC `:214-221`: dream status prefers the live task state (this session
    // fired it), falling back to the cross-process lock mtime.
    let dream_running = crate::state::app_state::use_app_state(&mut hooks, |state| {
        state.tasks.values().any(|task| {
            crate::tasks::dream_task::is_dream_task(task)
                .is_some_and(|task| task.status == "running")
        })
    });
    // CC `:222-226`: the lock's mtime, read again whenever the dream row
    // shows or the running state changes; `None` while the stat is in flight.
    let mut last_dream_at = hooks.use_state(|| Option::<f64>::None);
    let dream_reads = hooks.use_const(|| std::sync::Arc::new(async_channel::unbounded::<()>()));
    let dream_read_requests = dream_reads.1.clone();
    hooks.use_future(async move {
        while dream_read_requests.recv().await.is_ok() {
            let read =
                crate::services::auto_dream::consolidation_lock::read_last_consolidated_at().await;
            last_dream_at.set(Some(read));
        }
    });
    let dream_read_sender = dream_reads.0.clone();
    let shows_dream_row = show_dream_row.get();
    hooks.use_effect(
        move || {
            if shows_dream_row {
                let _ = dream_read_sender.try_send(());
            }
        },
        (shows_dream_row, dream_running),
    );
    let existing_files = hooks.use_state(discover_claude_md_files);
    // CC `:166-170`: the folder rows follow `isAutoMemoryEnabled()` as it
    // reads now, not the toggle.
    let auto_memory_enabled = crate::memdir::paths::is_auto_memory_enabled();
    let auto_memory_option_path =
        auto_memory_enabled.then_some(resolved_auto_memory_path.as_path());
    let mut options = memory_select_options(
        &cwd,
        &config_home,
        &existing_files.read(),
        auto_memory_option_path,
    );
    append_agent_memory_folder_options(&mut options, &cwd, auto_memory_enabled);

    let initial_path = LAST_SELECTED_PATH
        .lock()
        .ok()
        .and_then(|path| path.clone())
        .filter(|path| options.iter().any(|option| option.value == *path))
        .or_else(|| options.first().map(|option| option.value.clone()))
        .unwrap_or_default();
    let mut focused_index = hooks.use_state({
        let options = options.clone();
        move || {
            options
                .iter()
                .position(|option| option.value == initial_path)
                .unwrap_or(0)
        }
    });
    let focus = hooks.use_state(|| MemoryFocus::Select);
    let mut pending_action = hooks.use_state(|| Option::<MemorySelectorAction>::None);
    let option_count = options.len();
    if focused_index.get() >= option_count {
        focused_index.set(option_count.saturating_sub(1));
    }

    let action = { pending_action.read().clone() };
    if let Some(action) = action {
        pending_action.set(None);
        match action {
            MemorySelectorAction::Cancel => (props.on_cancel)(()),
            MemorySelectorAction::Select(path) => {
                if let Ok(mut last_path) = LAST_SELECTED_PATH.lock() {
                    *last_path = Some(path.clone());
                }
                (props.on_select)(path);
            }
            MemorySelectorAction::OpenFolder(path) => {
                // Official mkdir/openPath chain swallows permission/open errors.
                if std::fs::create_dir_all(&path).is_ok() {
                    let _ = open_path(&path);
                }
            }
            MemorySelectorAction::ToggleAutoMemory => {
                let next = !auto_memory_on.get();
                persist_user_memory_toggle("autoMemoryEnabled", next);
                auto_memory_on.set(next);
            }
            MemorySelectorAction::ToggleAutoDream => {
                let next = !auto_dream_on.get();
                persist_user_memory_toggle("autoDreamEnabled", next);
                auto_dream_on.set(next);
            }
        }
    }

    // Maps to the component-local useExitOnCtrlCDWithKeybindings call.
    let _ = use_exit_on_ctrl_cd_with_keybindings(&mut hooks, None, true);
    let runtime = hooks
        .try_use_context::<KeybindingRuntime>()
        .map(|runtime| runtime.clone());
    use_keybinding(
        &mut hooks,
        runtime.clone(),
        "confirm:no",
        ContextName::Confirmation,
        || true,
        {
            let mut pending_action = pending_action;
            move || {
                pending_action.set(Some(MemorySelectorAction::Cancel));
                true
            }
        },
    );
    use_keybinding(
        &mut hooks,
        runtime.clone(),
        "confirm:yes",
        ContextName::Confirmation,
        move || focus.get() != MemoryFocus::Select,
        {
            let mut pending_action = pending_action;
            move || {
                let action = match focus.get() {
                    MemoryFocus::AutoMemory => MemorySelectorAction::ToggleAutoMemory,
                    MemoryFocus::AutoDream => MemorySelectorAction::ToggleAutoDream,
                    MemoryFocus::Select => return false,
                };
                pending_action.set(Some(action));
                true
            }
        },
    );
    use_keybinding(
        &mut hooks,
        runtime.clone(),
        "select:next",
        ContextName::Select,
        || true,
        {
            let mut focus = focus;
            let mut focused_index = focused_index;
            move || {
                match focus.get() {
                    MemoryFocus::AutoMemory if show_dream_row.get() => {
                        focus.set(MemoryFocus::AutoDream)
                    }
                    MemoryFocus::AutoMemory | MemoryFocus::AutoDream => {
                        focus.set(MemoryFocus::Select)
                    }
                    MemoryFocus::Select if option_count > 0 => {
                        focused_index.set((focused_index.get() + 1) % option_count)
                    }
                    MemoryFocus::Select => {}
                }
                true
            }
        },
    );
    use_keybinding(
        &mut hooks,
        runtime.clone(),
        "select:previous",
        ContextName::Select,
        || true,
        {
            let mut focus = focus;
            let mut focused_index = focused_index;
            move || {
                match focus.get() {
                    MemoryFocus::AutoDream => focus.set(MemoryFocus::AutoMemory),
                    MemoryFocus::AutoMemory => {}
                    MemoryFocus::Select if focused_index.get() == 0 => {
                        focus.set(if show_dream_row.get() {
                            MemoryFocus::AutoDream
                        } else {
                            MemoryFocus::AutoMemory
                        })
                    }
                    MemoryFocus::Select => focused_index.set(focused_index.get().saturating_sub(1)),
                }
                true
            }
        },
    );
    let selected_options = options.clone();
    use_keybinding(
        &mut hooks,
        runtime,
        "select:accept",
        ContextName::Select,
        move || focus.get() == MemoryFocus::Select && option_count > 0,
        {
            let mut pending_action = pending_action;
            move || {
                let Some(option) = selected_options.get(focused_index.get()) else {
                    return false;
                };
                let action = option
                    .value
                    .strip_prefix(OPEN_FOLDER_PREFIX)
                    .map(|path| MemorySelectorAction::OpenFolder(PathBuf::from(path)))
                    .unwrap_or_else(|| MemorySelectorAction::Select(option.value.clone()));
                pending_action.set(Some(action));
                true
            }
        },
    );

    let focused = focused_index.get().min(option_count.saturating_sub(1));
    let visible_count = VISIBLE_MEMORY_OPTION_COUNT.min(option_count.max(1));
    // CC `:228-234` `dreamStatus`.
    let status = if dream_running {
        "running".to_string()
    } else {
        match last_dream_at.get() {
            // stat in flight
            None => String::new(),
            Some(at) if at == 0.0 => "never".to_string(),
            // `new Date(lastDreamAt)`: a time value is whole milliseconds.
            Some(at) => format!(
                "last ran {}",
                format_relative_time_ago_millis(at as i64, unix_time_millis(SystemTime::now()))
            ),
        }
    };
    let dream_suffix = if !dream_running && auto_dream_on.get() {
        format!(" · {status} · /dream to run")
    } else {
        format!(" · {status}")
    };

    element! {
        View(flex_direction: FlexDirection::Column, width: 100pct) {
            View(flex_direction: FlexDirection::Column, margin_bottom: 1u32) {
                ListItem(
                    is_focused: focus.get() == MemoryFocus::AutoMemory,
                    label: Some(format!("Auto-memory: {}", if auto_memory_on.get() { "on" } else { "off" })),
                )
                #(if show_dream_row.get() {
                    Some(element! {
                        ListItem(
                            is_focused: focus.get() == MemoryFocus::AutoDream,
                            styled: Some(false),
                        ) {
                            Text(
                                content: format!("Auto-dream: {}", if auto_dream_on.get() { "on" } else { "off" }),
                                color: (focus.get() == MemoryFocus::AutoDream).then_some(theme.suggestion),
                                wrap: TextWrap::NoWrap,
                            )
                            Text(content: dream_suffix, color: theme.inactive, wrap: TextWrap::NoWrap)
                        }
                    })
                } else { None })
            }
            Select(
                options: options,
                focused_index: focused,
                visible_from_index: visible_from_index(focused, option_count, visible_count),
                visible_option_count: visible_count,
                layout: SelectLayout::Compact,
                is_disabled: focus.get() != MemoryFocus::Select,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::settings::SettingsJson;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
    use crate::utils::theme;
    use std::sync::{Arc, Mutex};

    fn canvas_lines(canvas: &Canvas) -> Vec<String> {
        (0..canvas.height())
            .map(|y| {
                let mut line = String::new();
                for x in 0..canvas.width() {
                    if let Some(text) = canvas.cell(x, y).and_then(|cell| cell.text()) {
                        line.push_str(text);
                    } else {
                        line.push(' ');
                    }
                }
                line.trim_end().to_string()
            })
            .collect()
    }

    /// The selector with `settings` as `getInitialSettings()` and `user` as
    /// the user source's settings (where `getAutoMemPath` finds a trusted
    /// `autoMemoryDirectory`), played `batches`: its last frame and the
    /// cancel count. The caller holds `TEST_ENV_LOCK`.
    fn play_memory_selector(
        batches: Vec<crate::utils::test_render::KeyBatch>,
        settings: SettingsJson,
        user: Option<SettingsJson>,
    ) -> (Canvas, usize) {
        crate::memdir::paths::seed_settings(settings, user);
        // The REPL renders inside the runtime's `block_on` (`main.rs`), where
        // the selector's `tokio::fs` stat of the dream lock runs.
        crate::utils::process_runtime::initialize_test_process_runtime();
        let runtime = crate::utils::process_runtime::runtime_handle_for_detached_work().unwrap();
        let _runtime = runtime.enter();
        let close_count = Arc::new(Mutex::new(0usize));
        let close_for_handler = Arc::clone(&close_count);
        let current_theme = *theme::current();

        // CC mounts the selector inside the REPL's AppStateProvider; it reads
        // agent definitions and the task list (`MemoryFileSelector.tsx:165`,
        // `:216`).
        let selector = crate::state::app_state::ProviderChildren::new(move || {
            let close_for_handler = Arc::clone(&close_for_handler);
            element! {
                MemoryFileSelector(
                    on_cancel: move |_| {
                        *close_for_handler.lock().expect("close mutex") += 1;
                    },
                )
            }
            .into_any()
        });
        let app = element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings()
            )) {
                ContextProvider(value: Context::owned(current_theme)) {
                    crate::state::app_state::AppStateProvider(children: selector)
                }
            }
        }
        .into_any();
        let played = crate::utils::test_render::play_keys(app, (100, 30), batches);

        let canvas = played
            .frames
            .last()
            .expect("mock render should produce a canvas")
            .clone();
        let close_count = *close_count.lock().expect("close mutex");
        (canvas, close_count)
    }

    /// CC `:166`: the folder rows go by `isAutoMemoryEnabled()` as the
    /// selector renders, not by the toggle (`:206`). With auto-memory on the
    /// folder row shows; with the environment forcing it off, turning the
    /// toggle on shows "on" but the folder row stays hidden, the environment
    /// still winning over the setting the toggle writes.
    #[test]
    fn auto_memory_folder_row_follows_the_gate_not_the_toggle() {
        use crate::utils::test_render::KeyBatch;
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        // Only the user and project memory rows above the folder, so it is
        // within the visible window when it is there.
        let _project = crate::utils::test_env::TempProjectDir::with_files(&[]);
        let _home = crate::utils::test_env::IsolatedModelOptions::new(serde_json::json!({}));
        let _env = [
            "CLAUDE_COWORK_MEMORY_PATH_OVERRIDE",
            "CLAUDE_CODE_DISABLE_AUTO_MEMORY",
            "CLAUDE_CODE_SIMPLE",
            "CLAUDE_CODE_REMOTE",
            "CLAUDE_CODE_REMOTE_MEMORY_DIR",
        ]
        .map(EnvVarGuard::unset);
        let on = SettingsJson {
            auto_memory_enabled: Some(true),
            ..Default::default()
        };
        let key = |code| TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code));

        let (canvas, _) = play_memory_selector(Vec::new(), on.clone(), None);
        let shown = canvas_lines(&canvas).join("\n");
        assert!(
            shown.contains("Auto-memory: on") && shown.contains("Open auto-memory folder"),
            "canvas=\n{shown}"
        );

        let _disabled = EnvVarGuard::set("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1");
        let (canvas, close_count) = play_memory_selector(
            vec![
                // Up from the first option focuses the toggle; Enter flips it.
                KeyBatch::after("Auto-memory: off", vec![key(KeyCode::Up)]),
                KeyBatch::new(vec![key(KeyCode::Enter)]),
            ],
            on,
            None,
        );
        let toggled = canvas_lines(&canvas).join("\n");
        assert_eq!(close_count, 0);
        assert!(toggled.contains("Auto-memory: on"), "canvas=\n{toggled}");
        assert!(
            !toggled.contains("Open auto-memory folder"),
            "canvas=\n{toggled}"
        );
    }
}
