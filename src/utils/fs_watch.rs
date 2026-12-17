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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    /// How long a notification may take. Passing runs never wait this long;
    /// a regression that never notifies fails here.
    const WAIT: Duration = Duration::from_secs(20);

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "cometix-fs-watch-{name}-{}",
                uuid::Uuid::new_v4().simple()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Sends on drop: the listener carrying it has been dropped, so it can
    /// never be called again.
    struct DropSignal(mpsc::Sender<()>);

    impl Drop for DropSignal {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }

    /// Node `fs.watch` as `useTasksV2.ts:90-105` uses it: adding, rewriting
    /// and removing a file in the directory each call the listener. Each step
    /// has a watch of its own, started before the step, so the call it gets
    /// comes from that step.
    #[test]
    fn every_change_in_the_directory_calls_the_listener_like_official() {
        let dir = TempDir::new("changes");
        let file = dir.0.join("1.json");
        let steps: [(&str, Box<dyn Fn() + '_>); 3] = [
            ("add", Box::new(|| std::fs::write(&file, "{}").unwrap())),
            (
                "change",
                Box::new(|| std::fs::write(&file, r#"{"status":"done"}"#).unwrap()),
            ),
            ("remove", Box::new(|| std::fs::remove_file(&file).unwrap())),
        ];
        for (step, act) in steps {
            let (sender, receiver) = mpsc::channel();
            let step_watch = watch(&dir.0, move || {
                let _ = sender.send(());
            })
            .unwrap();
            act();
            receiver
                .recv_timeout(WAIT)
                .unwrap_or_else(|_| panic!("{step} called no listener"));
            drop(step_watch);
        }
    }

    /// libuv's inotify mask has no open or access notification, so reading
    /// the directory or a file in it calls nothing (notify reports them on
    /// Linux as `Access`). Every call records whether a sentinel written
    /// after the reads exists yet: the first must see it.
    #[test]
    fn reading_the_directory_or_a_file_calls_no_listener_like_official() {
        let dir = TempDir::new("reads");
        let read = dir.0.join("1.json");
        std::fs::write(&read, "{}").unwrap();
        let sentinel = dir.0.join("sentinel.json");
        let (sender, receiver) = mpsc::channel();
        let seen = sentinel.clone();
        let _watch = watch(&dir.0, move || {
            let _ = sender.send(seen.exists());
        })
        .unwrap();

        let _ = std::fs::read_dir(&dir.0).unwrap().count();
        let _ = std::fs::read_to_string(&read).unwrap();
        std::fs::write(&sentinel, "{}").unwrap();

        assert_eq!(
            receiver.recv_timeout(WAIT),
            Ok(true),
            "a read called the listener before the sentinel was written"
        );
    }

    /// The listener runs on a thread of its own, so it may drop the watch it
    /// belongs to (CC's `#rewatch` closes the watcher whose debounced fetch
    /// it runs in, `useTasksV2.ts:90-99`); after that nothing calls it, and
    /// the listener itself goes.
    #[test]
    fn dropping_the_watch_inside_its_listener_ends_it_like_official() {
        let dir = TempDir::new("drop-inside");
        let slot: Arc<Mutex<Option<FsWatch>>> = Arc::default();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (dropped_watch, watch_dropped) = mpsc::channel();
        let (listener_gone, listener_dropped) = mpsc::channel();
        let installed = watch(&dir.0, {
            let slot = Arc::clone(&slot);
            let calls = Arc::clone(&calls);
            let signal = DropSignal(listener_gone);
            move || {
                let _carried = &signal;
                calls.fetch_add(1, Ordering::SeqCst);
                let taken = slot.lock().unwrap().take();
                drop(taken);
                let _ = dropped_watch.send(());
            }
        })
        .unwrap();
        *slot.lock().unwrap() = Some(installed);

        std::fs::write(dir.0.join("1.json"), "{}").unwrap();
        watch_dropped
            .recv_timeout(WAIT)
            .expect("the listener dropped its watch without deadlocking");
        for index in 2..5 {
            std::fs::write(dir.0.join(format!("{index}.json")), "{}").unwrap();
        }
        listener_dropped
            .recv_timeout(WAIT)
            .expect("the listener is dropped once its watch is");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// Dropping the watch does not wait for a call under way: a dropper
    /// holding a lock the listener is waiting on does not deadlock, the call
    /// finishes once the lock is free, and the listener then goes.
    #[test]
    fn dropping_the_watch_waits_for_no_call_under_way_like_official() {
        let dir = TempDir::new("drop-outside");
        let shared = Arc::new(Mutex::new(()));
        let (entered, call_entered) = mpsc::channel();
        let (finished, call_finished) = mpsc::channel();
        let (listener_gone, listener_dropped) = mpsc::channel();
        let installed = watch(&dir.0, {
            let shared = Arc::clone(&shared);
            let signal = DropSignal(listener_gone);
            move || {
                let _carried = &signal;
                let _ = entered.send(());
                let _held = shared.lock().unwrap();
                let _ = finished.send(());
            }
        })
        .unwrap();

        let held = shared.lock().unwrap();
        std::fs::write(dir.0.join("1.json"), "{}").unwrap();
        call_entered
            .recv_timeout(WAIT)
            .expect("the listener was called");
        // A drop that waited for the call would never return here.
        drop(installed);
        drop(held);
        call_finished
            .recv_timeout(WAIT)
            .expect("the call under way finishes");
        listener_dropped
            .recv_timeout(WAIT)
            .expect("the listener is dropped once its watch is");
    }
}
