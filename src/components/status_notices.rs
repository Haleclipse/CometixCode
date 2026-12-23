//! Maps to: CC `components/StatusNotices.tsx`.

use std::sync::Arc;

use iocraft::prelude::*;

use crate::tools::agent_tool::load_agents_dir::AgentDefinitionsResult;
use crate::utils::claudemd::{ClaudeMdFile, discover_claude_md_files};
use crate::utils::config::load_global_config;
use crate::utils::status_notice_definitions::{StatusNoticeContext, get_active_notices};

#[cfg(test)]
thread_local! {
    /// How many times this thread's StatusNotices have evaluated the notice
    /// definitions (each evaluation reads the auth sources).
    pub(crate) static STATUS_NOTICES_EVALUATIONS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

#[derive(Default, Props)]
pub struct StatusNoticesProps {
    /// CC `agentDefinitions?: AgentDefinitionsResult`.
    pub agent_definitions: Option<Arc<AgentDefinitionsResult>>,
}

/// Maps to: CC `StatusNotices.tsx:21-43`. The context is put together as it
/// renders: the global config, the agent definitions it is handed and
/// `use(getMemoryFiles())`. That read runs on a thread from mount; until it
/// arrives (and, in a JetBrains terminal, the plugin has been looked for)
/// nothing is drawn, as LogoHeader's `<Suspense fallback={null}>`
/// draws nothing (`Messages.tsx:90-92`).
#[component]
pub fn StatusNotices(
    props: &StatusNoticesProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = *hooks.use_context::<crate::utils::theme::Theme>();
    let mut memory_files = hooks.use_state(|| None::<Vec<ClaudeMdFile>>);
    let memory_files_receiver = hooks.use_const(|| {
        let (sender, receiver) = async_channel::bounded(1);
        let _ = std::thread::Builder::new()
            .name("status-notices-memory-files".to_string())
            .spawn(move || {
                let _ = sender.send_blocking(discover_claude_md_files());
                #[cfg(test)]
                let _ = tests::MEMORY_FILES_SENT.0.send_blocking(());
            });
        Arc::new(receiver)
    });
    hooks.use_future(async move {
        let Ok(files) = memory_files_receiver.recv().await else {
            return;
        };
        // The notices are drawn once, and whether the JetBrains one is among
        // them is for the plugin check to say, which the REPL starts as it
        // mounts. CC does not wait for it: as a rule it is over by then, and
        // when it is slow the notice shows with the plugin there.
        if let Some(ide_type) = crate::utils::ide::get_terminal_ide_type()
            && let Some(check) = crate::utils::jetbrains::started_plugin_check(&ide_type)
        {
            check.await;
        }
        memory_files.set(Some(files));
    });

    let Some(memory_files) = memory_files.read().clone() else {
        return element! { Fragment }.into_any();
    };
    let context = StatusNoticeContext {
        config: load_global_config(),
        agent_definitions: props.agent_definitions.clone(),
        memory_files,
    };
    #[cfg(test)]
    STATUS_NOTICES_EVALUATIONS.with(|count| count.set(count.get() + 1));
    let active_notices = get_active_notices(&context);
    if active_notices.is_empty() {
        return element! { Fragment }.into_any();
    }

    let notices = active_notices
        .into_iter()
        .map(|notice| {
            element! {
                Fragment(key: notice.id) {
                    #((notice.render)(&context, theme))
                }
            }
            .into_any()
        })
        .collect::<Vec<_>>();
    element! {
        View(flex_direction: FlexDirection::Column, padding_left: 1u32) {
            #(notices)
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK, TempProjectDir};
    use futures::StreamExt;

    /// One message per memory-file read the thread has sent on.
    pub(super) static MEMORY_FILES_SENT: std::sync::LazyLock<(
        async_channel::Sender<()>,
        async_channel::Receiver<()>,
    )> = std::sync::LazyLock::new(async_channel::unbounded);

    /// A scratch config home and managed root, and none of the auth or
    /// JetBrains-terminal variables the definitions read.
    fn isolated_home(name: &str) -> (std::path::PathBuf, Vec<EnvVarGuard>) {
        let home = crate::utils::node_os::tmpdir().join(format!(
            "cometix-status-notices-{name}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(home.join("config")).unwrap();
        std::fs::create_dir_all(home.join("managed")).unwrap();
        let guards = vec![
            EnvVarGuard::set("CLAUDE_CONFIG_DIR", home.join("config")),
            EnvVarGuard::set("CLAUDE_CODE_MANAGED_SETTINGS_PATH", home.join("managed")),
            EnvVarGuard::unset("ANTHROPIC_API_KEY"),
            EnvVarGuard::unset("ANTHROPIC_AUTH_TOKEN"),
            EnvVarGuard::unset("CLAUDE_CODE_OAUTH_TOKEN"),
            EnvVarGuard::unset("TERMINAL_EMULATOR"),
            EnvVarGuard::unset("__CFBundleIdentifier"),
        ];
        (home, guards)
    }

    #[component]
    fn GapColumnProbe(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut keys = hooks.use_state(|| 0usize);
        hooks.use_terminal_events(move |event| {
            if let TerminalEvent::Key(key) = event {
                if key.kind == KeyEventKind::Press {
                    keys.set(keys.get() + 1);
                }
            }
        });
        element! {
            View(flex_direction: FlexDirection::Column, gap: 1u32) {
                Text(content: format!("above keys={}", keys.get()))
                StatusNotices
                Text(content: "below")
            }
        }
    }

    /// CC returns `null` with no active notice (`StatusNotices.tsx:30-32`),
    /// which LogoHeader's `gap={1}` column does not space around: with the
    /// memory files in and nothing to show, the two neighbours are one gap
    /// apart, not two.
    #[test]
    fn status_notices_with_none_active_take_no_room_in_a_gap_column() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (home, _guards) = isolated_home("empty");
        let _project = TempProjectDir::with_files(&[]);
        let theme = *crate::utils::theme::current();
        let (keys, events) = async_channel::unbounded();

        let last = futures::executor::block_on(async {
            let mut app = element! {
                ContextProvider(value: Context::owned(theme)) {
                    GapColumnProbe
                }
            };
            let mut render_loop = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(events).with_size(80, 10),
            ));
            render_loop.next().await.expect("first frame");
            eprintln!("waiting for: the memory files sent");
            MEMORY_FILES_SENT.1.recv().await.expect("memory files sent");
            // The files are in the channel before the receipt; the frames
            // for these two keys come after the render loop has taken them.
            let mut last = String::new();
            for expected in ["above keys=1", "above keys=2"] {
                keys.try_send(TerminalEvent::Key(KeyEvent::new(
                    KeyEventKind::Press,
                    KeyCode::F(1),
                )))
                .expect("event channel open");
                eprintln!("waiting for: {expected}");
                loop {
                    let canvas = render_loop.next().await.expect("frame");
                    last = canvas.to_string();
                    if last.contains(expected) {
                        break;
                    }
                }
            }
            last
        });

        let lines = last.lines().map(str::trim_end).collect::<Vec<_>>();
        let above = lines
            .iter()
            .position(|line| line.contains("above keys=2"))
            .expect("above line");
        assert_eq!(lines.get(above + 1), Some(&""), "canvas=\n{last}");
        assert_eq!(lines.get(above + 2), Some(&"below"), "canvas=\n{last}");

        let _ = std::fs::remove_dir_all(home);
    }
}
