//! Maps to: CC `hooks/useSkillsChange.ts`.
//!
//! Keeps the REPL's command list fresh when the skill change detector
//! (`utils/skills/skill_change_detector.rs`) reports a change: every cache
//! is cleared and the list loaded again from disk.
//!
//! The second trigger CC wires here, `onGrowthBookRefresh` (`:45-61`), is
//! not ported: GrowthBook is not, and the gates it would re-read are fixed
//! defaults in this port.
//!
//! React's `useEffect` cleanup becomes an RAII guard held by `use_memo`
//! keyed on the effect's dependencies: a new `cwd` replaces the
//! subscription, as the effect re-runs on a new `handleChange`. `use_memo`
//! makes the new one before it drops the old, where React cleans up first,
//! so a change in between reloads twice. `onCommandsChange` is not in the
//! key: CC's caller passes a `setState`, whose identity never changes, and
//! so does this port's.

use iocraft::prelude::*;
use std::path::PathBuf;
use std::sync::Arc;

use crate::commands::Command;

/// The unsubscribe `skillChangeDetector.subscribe` returns, run when the
/// effect is cleaned up.
struct SkillsSubscription(Option<Box<dyn FnOnce() + Send + Sync>>);

impl Drop for SkillsSubscription {
    fn drop(&mut self) {
        if let Some(unsubscribe) = self.0.take() {
            unsubscribe();
        }
    }
}

/// Maps to: CC `useSkillsChange(cwd, onCommandsChange)` (`:24-62`).
///
/// `handleChange` (`:28-41`, subscribed at `:43`) clears the caches where
/// the detector calls it, before anything awaits, as CC's async function
/// runs up to its first `await`; the reload, `await getCommands(cwd)` there,
/// runs off the calling thread here, without the caller's async context
/// (CC's runs in whichever agent's context emitted). CC's `catch` has no
/// error to catch: `get_commands` returns none; a panic in it ends that
/// reload and leaves the list as it was.
pub fn use_skills_change(
    hooks: &mut Hooks,
    cwd: Option<PathBuf>,
    on_commands_change: impl Fn(Arc<Vec<Command>>) + Send + Sync + 'static,
) {
    let on_commands_change = Arc::new(on_commands_change);
    let deps = cwd.clone();
    hooks.use_memo(
        move || {
            let unsubscribe = crate::utils::skills::skill_change_detector::subscribe(move || {
                let Some(cwd) = cwd.clone() else {
                    return;
                };
                crate::commands::clear_commands_cache();
                let on_commands_change = on_commands_change.clone();
                spawn_off_emitting_thread(move || {
                    on_commands_change(Arc::new(crate::commands::get_commands(&cwd)));
                });
            });
            Arc::new(SkillsSubscription(Some(Box::new(unsubscribe))))
        },
        deps,
    );
}

/// The reload's `await getCommands(cwd)`, off the thread that emitted: the
/// blocking pool of the runtime for detached work (PORTING A3), or a thread
/// of its own where there is none.
fn spawn_off_emitting_thread(work: impl FnOnce() + Send + 'static) {
    match crate::utils::process_runtime::runtime_handle_for_detached_work() {
        Some(handle) => {
            handle.spawn_blocking(work);
        }
        None => {
            std::thread::spawn(work);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, ProcessCwd, TEST_ENV_LOCK, TempProjectDir};
    use futures::StreamExt as _;

    #[derive(Default, Props)]
    struct ReloadedCommandsProps {
        cwd: Option<PathBuf>,
        discovered: Option<PathBuf>,
    }

    /// Holds the list `use_skills_change` hands over, seeded empty as a
    /// stand-in for the REPL's `commands` prop, and loads `discovered` once
    /// mounted, after the subscription is made.
    #[component]
    fn ReloadedCommands(
        props: &ReloadedCommandsProps,
        mut hooks: Hooks,
    ) -> impl Into<AnyElement<'static>> {
        let commands = hooks.use_state(|| Arc::new(Vec::<Command>::new()));
        use_skills_change(&mut hooks, props.cwd.clone(), move |loaded| {
            let mut commands = commands;
            commands.set(loaded);
        });
        let discovered = props.discovered.clone();
        hooks.use_effect(
            move || {
                if let Some(discovered) = discovered {
                    crate::skills::load_skills_dir::add_skill_directories(&[discovered]);
                }
            },
            (),
        );
        let commands = commands.read().clone();
        let hot = commands.iter().any(|command| command.name == "fw24-hot");
        element!(Text(content: format!("commands={} hot={hot}", commands.len())))
    }

    /// CC `useSkillsChange` (`hooks/useSkillsChange.ts:28-43`): a skill
    /// change the detector reports — here a skill directory loaded at run
    /// time, which its `onDynamicSkillsLoaded` listener reports
    /// (`skillChangeDetector.ts:91-101`) — clears the command caches and
    /// hands the caller `getCommands(cwd)` afresh, the new skill in it.
    #[test]
    fn a_skill_change_hands_over_the_reloaded_commands_like_official() {
        struct AllowedSourcesRestore(Vec<String>);
        impl Drop for AllowedSourcesRestore {
            fn drop(&mut self) {
                crate::bootstrap::state::set_allowed_setting_sources(self.0.clone());
            }
        }

        crate::utils::process_runtime::initialize_test_process_runtime();
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _dynamic = crate::skills::load_skills_dir::DynamicSkillsTestSnapshot::capture();
        let _sources =
            AllowedSourcesRestore(crate::bootstrap::state::get_allowed_setting_sources());
        crate::bootstrap::state::set_allowed_setting_sources(vec!["projectSettings".to_string()]);
        let config = std::env::temp_dir().join(format!(
            "cometix-skills-change-config-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&config).unwrap();
        let _config = EnvVarGuard::set("CLAUDE_CONFIG_DIR", &config);
        let project = TempProjectDir::with_files(&[(
            "pkg/.claude/skills/fw24-hot/SKILL.md",
            "---\ndescription: Hot-loaded fixture skill\n---\nFW24 hot body",
        )]);
        let _cwd = ProcessCwd::set(project.path());
        crate::skills::load_skills_dir::clear_dynamic_skills();
        crate::commands::clear_commands_cache();
        // Registers the detector's dynamic-skills listener. No skill or
        // command directory exists where it looks, so no watch starts.
        crate::utils::skills::skill_change_detector::reset_for_testing();
        crate::utils::skills::skill_change_detector::initialize();

        let cwd = project.path().to_path_buf();
        let discovered = project.path().join("pkg/.claude/skills");
        let frame = futures::executor::block_on(async {
            let mut app = element!(ReloadedCommands(cwd: Some(cwd), discovered: Some(discovered)));
            let mut frames = Box::pin(app.mock_terminal_render_loop(
                MockTerminalConfig::with_events(futures::stream::pending()).with_size(80, 4),
            ));
            eprintln!("skills change: waiting for the reloaded list");
            loop {
                let frame = frames
                    .next()
                    .await
                    .expect("the render loop ended before the reload landed")
                    .to_string();
                if frame.contains("hot=true") {
                    break frame;
                }
            }
        });
        crate::utils::skills::skill_change_detector::reset_for_testing();
        crate::skills::load_skills_dir::clear_dynamic_skills();
        crate::commands::clear_commands_cache();
        let _ = std::fs::remove_dir_all(&config);

        // The whole list, builtins included, replaced the empty seed.
        let count = frame
            .split("commands=")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|count| count.parse::<usize>().ok())
            .unwrap_or_default();
        assert!(count > 1, "{frame}");
    }
}
