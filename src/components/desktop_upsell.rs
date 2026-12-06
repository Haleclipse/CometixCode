//! Maps to: CC `components/DesktopUpsell/DesktopUpsellStartup.tsx`.
//!
//! The startup dialog's gate reads the platform, the dynamic config and the
//! global config itself (`shouldShowDesktopUpsellStartup`), and the dialog
//! counts itself seen on mount and writes the dismissal for "Don't ask
//! again", as CC's does. "Open in Claude Code Desktop" enters
//! `DesktopHandoff`, whose install probe, download, deep link and exit are
//! not ported: its state comes through the `handoff_*` props.

use crate::components::custom_select::{
    Select, SelectInputOptionMeta, SelectOptionData, UseSelectInputOptions, UseSelectStateProps,
    use_select_input, use_select_state,
};
use crate::components::desktop_handoff::{DesktopHandoff, DesktopHandoffDone, DesktopHandoffState};
use crate::components::permissions::permission_dialog::PermissionDialog;
use iocraft::prelude::*;

/// Maps to CC `DesktopUpsellConfig`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DesktopUpsellConfig {
    pub enable_shortcut_tip: bool,
    pub enable_startup_dialog: bool,
}

impl Default for DesktopUpsellConfig {
    fn default() -> Self {
        Self {
            enable_shortcut_tip: false,
            enable_startup_dialog: false,
        }
    }
}

fn bool_field(value: &serde_json::Value, snake_case: &str, camel_case: &str) -> Option<bool> {
    value
        .get(snake_case)
        .or_else(|| value.get(camel_case))
        .and_then(serde_json::Value::as_bool)
}

/// Maps to CC `getDesktopUpsellConfig()` default/dynamic-config value parsing.
pub fn desktop_upsell_config_from_value(value: Option<&serde_json::Value>) -> DesktopUpsellConfig {
    let Some(value) = value else {
        return DesktopUpsellConfig::default();
    };
    DesktopUpsellConfig {
        enable_shortcut_tip: bool_field(value, "enable_shortcut_tip", "enableShortcutTip")
            .unwrap_or(false),
        enable_startup_dialog: bool_field(value, "enable_startup_dialog", "enableStartupDialog")
            .unwrap_or(false),
    }
}

/// Maps to CC `getDynamicConfig_CACHED_MAY_BE_STALE('tengu_desktop_upsell', ...)`.
///
/// Cometix resolves the dynamic-config payload from the source-controlled switch
/// table instead of GrowthBook, so it never initializes GrowthBook, logs
/// exposure events, contacts the network, or writes config.
pub fn get_desktop_upsell_config() -> DesktopUpsellConfig {
    let value = crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::DesktopUpsell,
    )
    .then(|| serde_json::Value::Object(serde_json::Map::new()));
    desktop_upsell_config_from_value(value.as_ref())
}

/// `process.platform`.
fn process_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

/// `process.arch`.
fn process_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    }
}

/// Maps to CC `DesktopUpsellStartup.tsx:28-33` `isSupportedPlatform()`.
fn is_supported_platform() -> bool {
    process_platform() == "darwin" || (process_platform() == "win32" && process_arch() == "x64")
}

/// Maps to CC `DesktopUpsellStartup.tsx:35-42` `shouldShowDesktopUpsellStartup()`.
pub fn should_show_desktop_upsell_startup() -> bool {
    if !is_supported_platform() {
        return false;
    }
    if !get_desktop_upsell_config().enable_startup_dialog {
        return false;
    }
    let config = crate::utils::config::load_global_config();
    if config.desktop_upsell_dismissed == Some(true) {
        return false;
    }
    if config.desktop_upsell_seen_count.unwrap_or(0) >= 3 {
        return false;
    }
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopUpsellSelection {
    Try,
    NotNow,
    Never,
}

impl DesktopUpsellSelection {
    fn value(self) -> &'static str {
        match self {
            Self::Try => "try",
            Self::NotNow => "not-now",
            Self::Never => "never",
        }
    }
}

fn selection_from_value(value: &str) -> DesktopUpsellSelection {
    match value {
        "try" => DesktopUpsellSelection::Try,
        "never" => DesktopUpsellSelection::Never,
        _ => DesktopUpsellSelection::NotNow,
    }
}

/// Maps to CC `DesktopUpsellStartup` `options`.
pub fn desktop_upsell_options() -> Vec<SelectOptionData> {
    vec![
        SelectOptionData {
            label: "Open in Claude Code Desktop".to_string(),
            value: DesktopUpsellSelection::Try.value().to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "Not now".to_string(),
            value: DesktopUpsellSelection::NotNow.value().to_string(),
            ..SelectOptionData::default()
        },
        SelectOptionData {
            label: "Don't ask again".to_string(),
            value: DesktopUpsellSelection::Never.value().to_string(),
            ..SelectOptionData::default()
        },
    ]
}

/// Maps to CC `DesktopUpsellStartup.tsx:46-48` `Props`, with the state of the
/// unported `DesktopHandoff`.
#[derive(Default, Props)]
pub struct DesktopUpsellStartupProps<'a> {
    pub on_done: HandlerMut<'a, ()>,
    pub handoff_state: DesktopHandoffState,
    pub handoff_error: Option<String>,
    pub handoff_download_message: Option<String>,
}

/// Maps to CC `DesktopUpsellStartup.tsx:50-108` `DesktopUpsellStartup`.
#[component]
pub fn DesktopUpsellStartup<'a>(
    props: &mut DesktopUpsellStartupProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    // `:51`.
    let mut show_handoff = hooks.use_state(|| false);

    // `:53-61`: count the dialog seen on mount.
    hooks.use_effect(
        || {
            let new_count = crate::utils::config::load_global_config()
                .desktop_upsell_seen_count
                .unwrap_or(0)
                + 1;
            let _ = crate::utils::config::save_global_config(|prev| {
                if prev.desktop_upsell_seen_count.unwrap_or(0) >= new_count {
                    return;
                }
                prev.desktop_upsell_seen_count = Some(new_count);
            });
            crate::services::analytics::log_event(
                "tengu_desktop_upsell_shown",
                serde_json::json!({ "seen_count": new_count }),
            );
        },
        (),
    );

    // `handleSelect`'s argument, handed from the Select's handlers to this
    // body, which holds `onDone`.
    let mut pending_selection = hooks.use_state(|| Option::<DesktopUpsellSelection>::None);
    let mut pending_done = hooks.use_state(|| false);

    // `:67-83` `handleSelect`.
    let selected = { *pending_selection.read() };
    if let Some(selection) = selected {
        pending_selection.set(None);
        match selection {
            DesktopUpsellSelection::Try => show_handoff.set(true),
            DesktopUpsellSelection::Never => {
                let _ = crate::utils::config::save_global_config(|prev| {
                    if prev.desktop_upsell_dismissed == Some(true) {
                        return;
                    }
                    prev.desktop_upsell_dismissed = Some(true);
                });
                pending_done.set(true);
            }
            DesktopUpsellSelection::NotNow => pending_done.set(true),
        }
    }

    if pending_done.get() {
        pending_done.set(false);
        (props.on_done)(());
    }

    // `:63-65`: the handoff's `onDone` is the dialog's.
    if show_handoff.get() {
        let mut pending_done_for_handoff = pending_done;
        return element! {
            DesktopHandoff(
                state: props.handoff_state,
                error: props.handoff_error.clone(),
                download_message: props.handoff_download_message.clone(),
                on_done: move |_: DesktopHandoffDone| pending_done_for_handoff.set(true),
            )
        }
        .into_any();
    }

    // `:91-107`.
    element! {
        PermissionDialog(title: "Try Claude Code Desktop".to_string()) {
            View(flex_direction: FlexDirection::Column, padding_x: 2u32, padding_y: 1u32) {
                View(margin_bottom: 1u32) {
                    Text(
                        content: "Same Claude Code with visual diffs, live app preview, parallel sessions, and more.".to_string(),
                        wrap: TextWrap::Wrap,
                    )
                }
                DesktopUpsellStartupSelect(
                    on_change: move |value: String| {
                        pending_selection.set(Some(selection_from_value(&value)));
                    },
                    on_cancel: move |_| {
                        pending_selection.set(Some(DesktopUpsellSelection::NotNow));
                    },
                )
            }
        }
    }
    .into_any()
}

#[derive(Default, Props)]
struct DesktopUpsellStartupSelectProps<'a> {
    on_change: HandlerMut<'a, String>,
    on_cancel: HandlerMut<'a, ()>,
}

/// Maps to CC `DesktopUpsellStartup.tsx:100-104`, the `<Select>`: the
/// default viewport, indexes and layout, `onChange={handleSelect}` and
/// `onCancel={() => handleSelect('not-now')}`.
/// L1 (inline Select state carrier, PORTING.md): the Select is written
/// inline and unmounts when the dialog turns into `DesktopHandoff`
/// (`:63-65`), so its hooks live here, where its keybindings and its
/// `select` overlay go with it. No navigation policy lives here.
#[component]
fn DesktopUpsellStartupSelect<'a>(
    props: &mut DesktopUpsellStartupSelectProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let options = desktop_upsell_options();
    let state = use_select_state(
        &mut hooks,
        UseSelectStateProps {
            visible_option_count: Some(5),
            values: options.iter().map(|option| option.value.clone()).collect(),
            default_value: None,
            focus_value: None,
        },
    );
    let events = use_select_input(
        &mut hooks,
        state,
        UseSelectInputOptions {
            has_on_cancel: true,
            option_metas: options
                .iter()
                .map(|option| SelectInputOptionMeta {
                    value: option.value.clone(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );
    if let Some(value) = events.take_accepted() {
        (props.on_change)(value);
    }
    if events.take_cancelled() {
        (props.on_cancel)(());
    }
    let navigation = state.navigation.snapshot();
    element! {
        Select(
            options: options,
            focused_index: navigation.focused_index().unwrap_or(0),
            selected_value: state.committed_value(),
            visible_option_count: navigation.visible_option_count,
            visible_from_index: navigation.visible_from_index,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
    use crate::utils::test_render::{KeyBatch, play_keys};
    use crate::utils::theme;
    use std::sync::{Arc, Mutex};

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    fn render_dialog() -> String {
        element! {
            ContextProvider(value: Context::owned(*theme::current())) {
                DesktopUpsellStartup
            }
        }
        .render(Some(100))
        .to_string()
    }

    /// Writes on, in a config home of its own whose global config starts as
    /// `initial`, for the life of the guard. Fields drop in order: the
    /// isolation is undone before the lock goes.
    struct ConfigHome {
        _writes: EnvVarGuard,
        _home: crate::utils::test_env::IsolatedModelOptions,
        _lock: crate::utils::test_env::TestEnvGuard<'static>,
    }

    impl ConfigHome {
        fn with(initial: serde_json::Value) -> Self {
            let lock = TEST_ENV_LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let home = crate::utils::test_env::IsolatedModelOptions::new(serde_json::json!({}));
            crate::utils::config::set_test_global_config(None);
            std::fs::write(
                crate::utils::env::get_global_claude_file(),
                initial.to_string(),
            )
            .expect("global config");
            crate::utils::config::clear_global_config_cache_for_testing();
            Self {
                _writes: EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1"),
                _home: home,
                _lock: lock,
            }
        }

        fn written(&self) -> serde_json::Value {
            crate::utils::config::clear_global_config_cache_for_testing();
            serde_json::from_str(
                &std::fs::read_to_string(crate::utils::env::get_global_claude_file())
                    .expect("global config"),
            )
            .expect("global config JSON")
        }
    }

    /// Draws the registered overlays.
    #[component]
    fn OverlayProbe(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let overlays = crate::state::app_state::use_app_state(&mut hooks, |state| {
            state
                .active_overlays
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(",")
        });
        element! { Text(content: format!("overlays=[{overlays}]")) }
    }

    /// Plays `batches` on the dialog, under the keybinding runtime and the
    /// store it mounts with in the REPL and above an [`OverlayProbe`], and
    /// returns the settled frames and how many times it called `onDone`.
    fn drive(batches: Vec<KeyBatch>, handoff_state: DesktopHandoffState) -> (Vec<String>, usize) {
        let dones = Arc::new(Mutex::new(0usize));
        let dones_for_handler = Arc::clone(&dones);
        let store = crate::state::store::AppStore::new(
            crate::state::app_state_store::AppState::default(),
            None,
        );
        let app = element! {
            ContextProvider(value: Context::owned(
                crate::keybindings::keybinding_context::KeybindingRuntime::with_default_bindings(),
            )) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    crate::state::app_state::AppStateProvider(
                        prebuilt_store: Some(store),
                        children: crate::state::app_state::ProviderChildren::new(move || {
                            let dones = Arc::clone(&dones_for_handler);
                            element! {
                                View(flex_direction: FlexDirection::Column, width: 100pct) {
                                    View(width: 100pct) {
                                        DesktopUpsellStartup(
                                            handoff_state: handoff_state,
                                            handoff_download_message: Some(
                                                "Claude Desktop is not installed.".to_string(),
                                            ),
                                            on_done: move |_| *dones.lock().unwrap() += 1,
                                        )
                                    }
                                    OverlayProbe
                                }
                            }
                            .into_any()
                        }),
                    )
                }
            }
        }
        .into_any();
        let played = play_keys(app, (100, 24), batches);
        let settled = played.settled.iter().map(ToString::to_string).collect();
        let dones = *dones.lock().unwrap();
        (settled, dones)
    }

    #[test]
    fn desktop_upsell_config_parser_accepts_both_official_field_casings() {
        let snake = desktop_upsell_config_from_value(Some(&serde_json::json!({
            "enable_startup_dialog": true,
            "enable_shortcut_tip": false
        })));
        assert!(snake.enable_startup_dialog);
        assert!(!snake.enable_shortcut_tip);

        let camel = desktop_upsell_config_from_value(Some(&serde_json::json!({
            "enableStartupDialog": false,
            "enableShortcutTip": true
        })));
        assert!(!camel.enable_startup_dialog);
        assert!(camel.enable_shortcut_tip);

        assert_eq!(
            desktop_upsell_config_from_value(None),
            DesktopUpsellConfig::default()
        );
    }

    #[test]
    fn desktop_upsell_config_ignores_growthbook_delivery() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        let mut config = crate::utils::config::GlobalConfig::default();
        config.cached_growth_book_features = Some(std::collections::HashMap::from([(
            "tengu_desktop_upsell".to_string(),
            serde_json::json!({"enable_startup_dialog": true, "enable_shortcut_tip": true}),
        )]));
        config.growth_book_overrides = Some(std::collections::HashMap::from([(
            "tengu_desktop_upsell".to_string(),
            serde_json::json!({"enable_startup_dialog": true, "enable_shortcut_tip": true}),
        )]));
        crate::utils::config::set_test_global_config(Some(config));
        let _overrides = EnvVarGuard::set(
            "CLAUDE_INTERNAL_FC_OVERRIDES",
            r#"{"tengu_desktop_upsell":{"enableStartupDialog":true}}"#,
        );

        assert_eq!(get_desktop_upsell_config(), DesktopUpsellConfig::default());

        drop(_overrides);
        crate::utils::config::set_test_global_config(None);
    }

    /// CC `:28-33`: macOS on any architecture, Windows on x64 only. The
    /// expectation is the build target's, so a wrong `process.platform` /
    /// `process.arch` mapping fails on the host that has it.
    #[test]
    fn desktop_upsell_supported_platform_is_macos_or_x64_windows() {
        let expected = cfg!(target_os = "macos")
            || (cfg!(target_os = "windows") && cfg!(target_arch = "x86_64"));
        assert_eq!(is_supported_platform(), expected);
    }

    /// CC `:35-42`: with `tengu_desktop_upsell` frozen off (the Cometix
    /// switch table), the dialog does not show, even with a global config
    /// that would let it. On a supported platform this is the config check.
    #[test]
    fn desktop_upsell_startup_gate_is_off_with_the_config_off() {
        let _env_lock = TEST_ENV_LOCK.lock().unwrap();
        crate::utils::config::set_test_global_config(Some(
            crate::utils::config::GlobalConfig::default(),
        ));
        assert!(!should_show_desktop_upsell_startup());
        crate::utils::config::set_test_global_config(None);
    }

    /// CC `:91-107`, with the Select's defaults (`select.tsx:204-215`):
    /// numbered options.
    #[test]
    fn desktop_upsell_startup_renders_official_copy_and_options() {
        let text = render_dialog();
        assert!(text.contains("Try Claude Code Desktop"), "canvas=\n{text}");
        assert!(text.contains("visual diffs"), "canvas=\n{text}");
        assert!(
            text.contains("1. Open in Claude Code Desktop"),
            "canvas=\n{text}"
        );
        assert!(text.contains("2. Not now"), "canvas=\n{text}");
        assert!(text.contains("3. Don't ask again"), "canvas=\n{text}");
    }

    /// CC `:53-61`: mounting counts the dialog seen once more and logs the
    /// new count.
    #[test]
    fn desktop_upsell_startup_counts_itself_seen_on_mount() {
        let home = ConfigHome::with(serde_json::json!({ "desktopUpsellSeenCount": 1 }));
        let (_, dones) = drive(Vec::new(), DesktopHandoffState::Checking);
        assert_eq!(dones, 0);
        assert_eq!(home.written()["desktopUpsellSeenCount"], 2);
        let shown: Vec<_> = crate::services::analytics::queued_events_for_test()
            .into_iter()
            .filter(|(name, _)| name == "tengu_desktop_upsell_shown")
            .map(|(_, metadata)| metadata)
            .collect();
        assert_eq!(shown, vec![serde_json::json!({ "seen_count": 2 })]);
    }

    /// CC `:67-83`: "Not now" and the Select's cancel (`:103`) close;
    /// "Don't ask again" writes the dismissal and closes. The Select is the
    /// `select` overlay while it is shown (`use-select-input.ts:99-101`).
    /// Each Enter waits for the arrows' frame: read with them, it would
    /// take the option focused before them, as CC's does.
    #[test]
    fn desktop_upsell_startup_not_now_closes_and_never_also_dismisses() {
        let home = ConfigHome::with(serde_json::json!({}));
        let (_, dones) = drive(
            vec![
                KeyBatch::after("overlays=[select]", vec![key(KeyCode::Down)]),
                KeyBatch::after("❯ 2.", vec![key(KeyCode::Enter)]),
            ],
            DesktopHandoffState::Checking,
        );
        assert_eq!(dones, 1);
        assert_ne!(home.written()["desktopUpsellDismissed"], true);
        drop(home);

        let home = ConfigHome::with(serde_json::json!({}));
        let (_, dones) = drive(
            vec![KeyBatch::after(
                "overlays=[select]",
                vec![key(KeyCode::Esc)],
            )],
            DesktopHandoffState::Checking,
        );
        assert_eq!(dones, 1);
        assert_ne!(home.written()["desktopUpsellDismissed"], true);
        drop(home);

        let home = ConfigHome::with(serde_json::json!({}));
        let (_, dones) = drive(
            vec![
                KeyBatch::after(
                    "overlays=[select]",
                    vec![key(KeyCode::Down), key(KeyCode::Down)],
                ),
                KeyBatch::after("❯ 3.", vec![key(KeyCode::Enter)]),
            ],
            DesktopHandoffState::Checking,
        );
        assert_eq!(dones, 1);
        assert_eq!(home.written()["desktopUpsellDismissed"], true);
    }

    /// CC `:63-65`: "Open in Claude Code Desktop" turns the dialog into
    /// `DesktopHandoff`, and the Select goes with it: the `select` overlay
    /// is released and Escape, which the handoff ignores
    /// (`DesktopHandoff.tsx:46-65`), no longer cancels.
    #[test]
    fn desktop_upsell_startup_try_switches_to_desktop_handoff() {
        let (settled, dones) = drive(
            vec![
                KeyBatch::after("overlays=[select]", vec![key(KeyCode::Enter)]),
                KeyBatch::until(
                    "the handoff without the select overlay",
                    |text| text.contains("Download now? (y/n)") && text.contains("overlays=[]"),
                    vec![key(KeyCode::Esc)],
                ),
            ],
            DesktopHandoffState::PromptDownload,
        );
        assert!(
            settled[2].contains("Download now? (y/n)"),
            "canvas=\n{}",
            settled[2]
        );
        assert_eq!(dones, 0);
    }
}
