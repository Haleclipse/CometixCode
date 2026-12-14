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
