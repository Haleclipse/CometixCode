//! Maps to: Node `fs.watch(dir, listener)` as CC's task-list watchers use it
//! (`hooks/useTasksV2.ts:90-105`, `hooks/useTaskListWatcher.ts`): the
//! listener runs on every change in the directory, whose event type and file
//! name those callers never read. The notifications come from the `notify`
//! crate; the listener runs on a thread of its own, so it may drop the watch
//! it belongs to.
//!
//! As Node's, `watch` fails at once for a missing directory, and the callers
//! retry on their next fetch. An unreadable one fails on Linux, as Node's
//! does everywhere; notify's FSEvents and Windows backends watch it anyway,
//! and the fetch then reads an empty list just the same.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

/// Maps to: Node's `FSWatcher`. Dropping it is `close()`; nothing here keeps
/// the process alive, so `unref()` has no counterpart.
pub struct FsWatch {
    _watcher: notify::RecommendedWatcher,
    closed: Arc<AtomicBool>,
}

impl Drop for FsWatch {
    /// Maps to: `close()`. The listener thread starts no call once it sees
    /// the flag, but one it had already decided on may still start, and one
    /// under way is not waited for, which a dropper holding a lock the
    /// listener wants would deadlock on.
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

/// Maps to: `fs.watch(dir, listener)`, not recursive, as Node's default.
pub fn watch(dir: &Path, listener: impl Fn() + Send + 'static) -> notify::Result<FsWatch> {
    use notify::Watcher as _;
    let (sender, receiver) = mpsc::channel::<()>();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        // libuv's inotify mask has no open, access or close notification;
        // notify's adds them, and the callers' own reads of the directory
        // would wake them again. Node reports a watch error on the watcher's
        // `error` event, which neither caller listens to.
        if let Ok(event) = event
            && !matches!(event.kind, notify::EventKind::Access(_))
        {
            let _ = sender.send(());
        }
    })?;
    watcher.watch(dir, notify::RecursiveMode::NonRecursive)?;
    let closed = Arc::new(AtomicBool::new(false));
    let listener_closed = closed.clone();
    std::thread::Builder::new()
        .name("cometix-fs-watch".to_string())
        .spawn(move || {
            while receiver.recv().is_ok() {
                if listener_closed.load(Ordering::SeqCst) {
                    return;
                }
                listener();
            }
        })
        .map_err(notify::Error::io)?;
    Ok(FsWatch {
        _watcher: watcher,
        closed,
    })
}
