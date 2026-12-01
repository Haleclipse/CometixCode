//! Maps to: CC `components/ClaudeInChromeOnboarding.tsx`.
//!
//! On mount the dialog logs that it was shown, checks for the extension
//! (off the render thread; it reads the browsers' profile directories) and
//! records the onboarding as completed, as CC's mount effect does. Enter and
//! the dialog's cancel finish it.

use crate::components::design_system::dialog::Dialog;
use crate::services::analytics::log_event;
use crate::utils::claude_in_chrome::setup::is_chrome_extension_installed;
use crate::utils::config::save_global_config;
use crate::utils::theme::Theme;
use iocraft::prelude::*;
use serde_json::json;
use std::sync::Arc;

/// Maps to: CC `ClaudeInChromeOnboarding.tsx:9`.
pub const CHROME_EXTENSION_URL: &str = "https://claude.ai/chrome";
/// Maps to: CC `ClaudeInChromeOnboarding.tsx:10`.
pub const CHROME_PERMISSIONS_URL: &str = "https://clau.de/chrome/permissions";

/// Maps to: CC `ClaudeInChromeOnboarding.tsx:12-14` `Props`.
#[derive(Default, Props)]
pub struct ClaudeInChromeOnboardingProps<'a> {
    pub on_done: HandlerMut<'a, ()>,
}

/// Maps to: CC `ClaudeInChromeOnboarding.tsx:16-78`.
#[component]
pub fn ClaudeInChromeOnboarding<'a>(
    props: &mut ClaudeInChromeOnboardingProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<Theme>();
    // CC :17.
    let mut is_extension_installed = hooks.use_state(|| false);
    let (installed_sender, installed_receiver) = hooks.use_const(|| {
        let (sender, receiver) = async_channel::bounded(1);
        (sender, Arc::new(receiver))
    });

    // CC :19-25.
    hooks.use_effect(
        move || {
            log_event("tengu_claude_in_chrome_onboarding_shown", json!({}));
            // `void isChromeExtensionInstalled().then(setIsExtensionInstalled)`:
            // the call works out the paths here, the reads run on the
            // thread; a rejection is left unhandled there, so the state
            // stays false.
            let probe = is_chrome_extension_installed();
            let _ = std::thread::Builder::new()
                .name("claude-in-chrome-extension-check".to_string())
                .spawn(move || {
                    if let Ok(installed) = probe() {
                        let _ = installed_sender.send_blocking(installed);
                    }
                    #[cfg(test)]
                    let _ = tests::EXTENSION_CHECKS_DONE.0.send_blocking(());
                });
            let _ = save_global_config(|current| {
                current.has_completed_claude_in_chrome_onboarding = Some(true);
            });
        },
        (),
    );
    hooks.use_future(async move {
        if let Ok(installed) = installed_receiver.recv().await {
            is_extension_installed.set(installed);
        }
    });

    // CC :28-32, `useInput`: Enter continues. `onDone` cannot be held by the
    // handlers, so they set this and the next render calls it.
    let mut pending_done = hooks.use_state(|| false);
    hooks.use_terminal_events(move |event| {
        if let TerminalEvent::Key(KeyEvent {
            code: KeyCode::Enter,
            kind,
            ..
        }) = event
            && kind != KeyEventKind::Release
        {
            pending_done.set(true);
        }
    });

    if pending_done.get() {
        pending_done.set(false);
        (props.on_done)(());
    }

    let installed = is_extension_installed.get();

    // CC :41-54: one paragraph, the extension link after a blank line when
    // the extension is not installed.
    let mut about = vec![StyledSegment::new(
        "Claude in Chrome works with the Chrome extension to let you control your browser directly from Claude Code. You can navigate websites, fill forms, capture screenshots, record GIFs, and debug with console logs and network requests.",
    )];
    if !installed {
        about.push(StyledSegment::new(
            "\n\nRequires the Chrome extension. Get started at ",
        ));
        about.push(link_segment(
            CHROME_EXTENSION_URL.to_string(),
            None,
            None,
            None,
        ));
    }

    // CC :56-67 `<Text dimColor>`, the permissions link in parentheses when
    // the extension is installed.
    let mut permissions = vec![StyledSegment::new(
        "Site-level permissions are inherited from the Chrome extension. Manage permissions in the Chrome extension settings to control which sites Claude can browse, click, and type on",
    )];
    if installed {
        permissions.push(StyledSegment::new(" ("));
        permissions.push(link_segment(
            CHROME_PERMISSIONS_URL.to_string(),
            None,
            None,
            None,
        ));
        permissions.push(StyledSegment::new(")"));
    }
    permissions.push(StyledSegment::new("."));

    // CC :68-74 `<Text dimColor>` with `/chrome` bold in chromeYellow.
    let mut chrome_command = StyledSegment::new("/chrome");
    chrome_command.styles.color = Some(theme.chrome_yellow);
    chrome_command.styles.bold = Some(true);
    let more_info = vec![
        StyledSegment::new("For more info, use "),
        chrome_command,
        StyledSegment::new(" or visit "),
        link_segment(
            "https://code.claude.com/docs/en/chrome".to_string(),
            None,
            None,
            None,
        ),
    ];

    let mut pending_done_for_cancel = pending_done;
    // CC :34-77, `dimColor` being the theme's `inactive`.
    element! {
        Dialog(
            title: "Claude in Chrome (Beta)".to_string(),
            color: Some(theme.chrome_yellow),
            on_cancel: move |_| pending_done_for_cancel.set(true),
        ) {
            View(flex_direction: FlexDirection::Column, gap: 1u32) {
                Text(segments: Some(about), wrap: TextWrap::Wrap)
                Text(segments: Some(permissions), color: theme.inactive, wrap: TextWrap::Wrap)
                Text(segments: Some(more_info), color: theme.inactive, wrap: TextWrap::Wrap)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybindings::keybinding_context::KeybindingRuntime;
    use crate::services::analytics::queued_events_for_test;
    use crate::utils::config::{clear_global_config_cache_for_testing, load_global_config};
    use crate::utils::race;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK, TestEnvGuard};
    use crate::utils::test_render::{KeyBatch, SCRIPT_EXIT_KEY, ScriptExit, play_keys};
    use crate::utils::theme;
    use futures::StreamExt;
    use std::path::PathBuf;
    use std::sync::Mutex;

    /// A scratch home directory (and config home), so the extension check
    /// the dialog runs on mount reads it rather than the host's browsers.
    /// Fields drop in order: the variables are restored before the lock is
    /// released.
    struct ChromeHome {
        root: PathBuf,
        _vars: Vec<EnvVarGuard>,
        _lock: TestEnvGuard<'static>,
    }

    impl ChromeHome {
        fn new() -> Self {
            let lock = TEST_ENV_LOCK.lock().unwrap();
            let root =
                std::env::temp_dir().join(format!("cometix-chrome-home-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root).unwrap();
            let vars = vec![
                EnvVarGuard::set("HOME", &root),
                EnvVarGuard::set("USERPROFILE", &root),
                EnvVarGuard::set("CLAUDE_CONFIG_DIR", root.join("config")),
                EnvVarGuard::unset("COMETIX_WRITE_ENABLED"),
            ];
            clear_global_config_cache_for_testing();
            Self {
                root,
                _vars: vars,
                _lock: lock,
            }
        }

        /// Installs the extension in Chrome's default profile, at CC
        /// `common.ts` `CHROMIUM_BROWSERS.chrome`'s data path for this host.
        fn install_extension(&self) {
            let chrome = if cfg!(target_os = "macos") {
                self.root
                    .join("Library")
                    .join("Application Support")
                    .join("Google")
                    .join("Chrome")
            } else if cfg!(windows) {
                self.root
                    .join("AppData")
                    .join("Local")
                    .join("Google")
                    .join("Chrome")
                    .join("User Data")
            } else {
                self.root.join(".config").join("google-chrome")
            };
            std::fs::create_dir_all(
                chrome
                    .join("Default")
                    .join("Extensions")
                    .join("fcoeoabgfenejglbffodgkkbkcdhcgfn"),
            )
            .unwrap();
        }
    }

    impl Drop for ChromeHome {
        fn drop(&mut self) {
            clear_global_config_cache_for_testing();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// The dialog under the keybinding runtime and theme it mounts with,
    /// counting `onDone`.
    fn dialog(dones: Arc<Mutex<usize>>) -> AnyElement<'static> {
        element! {
            ContextProvider(value: Context::owned(KeybindingRuntime::with_default_bindings())) {
                ContextProvider(value: Context::owned(*theme::current())) {
                    ClaudeInChromeOnboarding(
                        on_done: move |_| *dones.lock().unwrap() += 1,
                    )
                }
            }
        }
        .into_any()
    }

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    /// One message per extension check the dialog finished, sent from its
    /// thread after the result, so a test can wait for the result to have
    /// been handed over.
    pub(super) static EXTENSION_CHECKS_DONE: std::sync::LazyLock<(
        async_channel::Sender<()>,
        async_channel::Receiver<()>,
    )> = std::sync::LazyLock::new(async_channel::unbounded);

    /// CC :41-67: without the extension, the paragraph ends with where to
    /// get it, and the permissions line has no link — once the check has
    /// answered, and on every frame before.
    #[test]
    fn chrome_onboarding_not_installed_branch_renders_extension_link() {
        let _home = ChromeHome::new();
        let mut app = element! { ScriptExit { #(dialog(Arc::default())) } };
        let frames = futures::executor::block_on(async move {
            let (keys, events) = async_channel::unbounded();
            let mut render_loop = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(300, 24),
            ));
            let mut frames = Vec::new();
            // Frames keep the dialog running until the check is done.
            eprintln!("chrome onboarding: waiting for the extension check");
            loop {
                let checked = race(
                    async {
                        let frame = render_loop.next().await.expect("the dialog ended");
                        frames.push(frame.to_string());
                        false
                    },
                    async { EXTENSION_CHECKS_DONE.1.recv().await.is_ok() },
                )
                .await;
                if checked {
                    break;
                }
            }
            // The exit key renders the dialog again, past the check's result.
            eprintln!("chrome onboarding: exiting");
            keys.send(key(SCRIPT_EXIT_KEY)).await.unwrap();
            while let Some(frame) = render_loop.next().await {
                frames.push(frame.to_string());
            }
            frames
        });
        let text = frames.last().unwrap();
        assert!(text.contains("Claude in Chrome (Beta)"), "{text}");
        assert!(text.contains("control your browser directly"), "{text}");
        assert!(
            text.contains(&format!(
                "Requires the Chrome extension. Get started at {CHROME_EXTENSION_URL}"
            )),
            "{text}"
        );
        assert!(text.contains("and type on."), "{text}");
        assert!(
            text.contains(
                "For more info, use /chrome or visit https://code.claude.com/docs/en/chrome"
            ),
            "{text}"
        );
        assert!(
            !frames
                .iter()
                .any(|frame| frame.contains(CHROME_PERMISSIONS_URL)),
            "the permissions link showed without the extension"
        );
    }

    /// CC :19-21 and :46-66: the extension found on mount turns the
    /// paragraph's link into the permissions link.
    #[test]
    fn chrome_onboarding_installed_branch_renders_permissions_link() {
        let home = ChromeHome::new();
        home.install_extension();
        assert!(
            is_chrome_extension_installed()().unwrap(),
            "the fixture's extension"
        );
        let mut app = dialog(Arc::default());
        // Wide enough that the permissions line, link included, is one line.
        let mut frames = Box::pin(app.mock_terminal_render_loop(
            MockTerminalConfig::with_events(futures::stream::pending()).with_size(300, 24),
        ));
        let text = futures::executor::block_on(async {
            eprintln!("chrome onboarding: waiting for the permissions link");
            loop {
                let text = frames.next().await.expect("the dialog ended").to_string();
                if text.contains(CHROME_PERMISSIONS_URL) {
                    break text;
                }
            }
        });
        assert!(
            text.contains(&format!("and type on ({CHROME_PERMISSIONS_URL}).")),
            "{text}"
        );
        assert!(!text.contains("Requires the Chrome extension"), "{text}");
    }

    /// CC :19-25: on mount, the dialog is logged as shown, once, and the
    /// onboarding is recorded as completed (writes on in the scratch config
    /// home).
    #[test]
    fn chrome_onboarding_logs_and_records_completion_on_mount() {
        let _home = ChromeHome::new();
        let _write = EnvVarGuard::set("COMETIX_WRITE_ENABLED", "1");
        play_keys(dialog(Arc::default()), (100, 24), Vec::new());
        let shown = queued_events_for_test()
            .into_iter()
            .filter(|(name, _)| name == "tengu_claude_in_chrome_onboarding_shown")
            .collect::<Vec<_>>();
        assert_eq!(
            shown,
            vec![(
                "tengu_claude_in_chrome_onboarding_shown".to_string(),
                json!({})
            )]
        );
        assert_eq!(
            load_global_config().has_completed_claude_in_chrome_onboarding,
            Some(true)
        );
    }

    /// CC :28-32 and :37: Enter, and the dialog's cancel, finish it once.
    #[test]
    fn chrome_onboarding_enter_and_cancel_complete_once() {
        let _home = ChromeHome::new();
        for code in [KeyCode::Enter, KeyCode::Esc] {
            let dones = Arc::new(Mutex::new(0usize));
            play_keys(
                dialog(Arc::clone(&dones)),
                (100, 24),
                KeyBatch::all_at_once(vec![key(code)]),
            );
            assert_eq!(*dones.lock().unwrap(), 1, "{code:?}");
        }
    }
}
