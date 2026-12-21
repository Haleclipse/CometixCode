//! Maps to: npm `chokidar` 4.0.3 (`node_modules/chokidar/esm/index.js`,
//! `handler.js`) and the `readdirp` 4.1.2 reads it makes: `watch(paths,
//! options)` with the options CC's five watchers pass
//! (docs/research/file-watch-carrier-scout-2026-12-15.md): `ignoreInitial`,
//! `depth`, `ignored`, `atomic`, `awaitWriteFinish`,
//! `ignorePermissionErrors`, `usePolling`/`interval`.
//!
//! The structure is chokidar's own: `_watched` (each directory's tracked
//! children), `_addToNodeFs`/`_handleDir`/`_handleFile`/`_handleRead`/
//! `_remove`, and `_emit`'s `atomic`, `awaitWriteFinish` and throttle
//! stages. Its limits come with it: a path that does not exist is watched
//! from the nearest existing ancestor for the original basename; a removed
//! file is watched for its return only while it is the one watched file
//! (`index.js:342-353`, `:694-697`); and of two missing paths in one
//! directory only the first is ever found, as `_handleRead`'s readdir
//! throttle keeps the first caller's target (`handler.js:450-452`, `:497`,
//! `:512-513`).
//!
//! Only the bottom layer differs. chokidar opens an `fs.watch` per file and
//! per directory; here the OS notifications come from the `notify` crate,
//! one non-recursive watch per canonical directory: a directory instance's
//! own, a file instance's real parent's. A notification goes to the
//! instances on its directory and, as their broadcast, to the instance on
//! the path it names there, and to the instances whose real path it is:
//! Node's `fs.watch` on a file follows symlinks, so a symlinked file is
//! watched through its target, except on Windows, where libuv watches a
//! file through its directory by name (`handler.js:115-123`, `:139-147`).
//! As with libuv, a lost or overflowed notification is not made up for by
//! a rescan. Polling
//! (`usePolling`) is Node's `fs.watchFile` rebuilt: a stat of each watched
//! path every `interval`, reported as libuv's `uv_fs_poll` and chokidar's
//! filter report it (`handler.js:235-290`).
//!
//! Everything, timers included, runs on one OS thread per watcher, so no
//! async runtime has to outlive it; the handler runs on that thread. The
//! notifications that queue up while the worker is busy are taken as one
//! step, the way they would pile up behind one of Node's reads, and
//! chokidar's un-awaited calls become a queue drained at the end of the
//! step: a directory's read finishes, removals included, before the entries
//! it found are added, and a directory emptied by a removal is checked after
//! the removal has emitted. A read that a stream error ends has no end: no
//! removals, no watch on the directory it was adding, and, before `ready`,
//! no `ready` (readdirp's `_onError`, `handler.js:489-515`).
//!
//! Not ported, as no CC watcher uses them: `cwd`, `followSymlinks: false`,
//! `alwaysStat`, globs, `add`/`unwatch` after start, and the `raw`/`all`
//! events. Events carry no stats; no CC listener reads them. `ready` is
//! ported for tests, which must not write before the watch is in.
//! `persistent` has no counterpart: the thread never keeps the process
//! alive, and the broadcast it turns off only repeats what a file's own
//! notifications deliver here. Polling follows libuv and Node; Bun's
//! `fs.watchFile`, which CC's skill watcher polls with under Bun, is Bun's
//! own. A FIFO is never opened, which on macOS would block Node. Each
//! watcher has its own `notify` watcher (an inotify instance on Linux),
//! where Node has one per process. No CC watcher listens to `error`, which
//! an `EventEmitter` throws when nobody does; each caller decides what
//! `WatchEvent::Error` does.

use crate::utils::fs_operations::native::realpath;
use crate::utils::fs_operations::path::SugarPath as _;
use indexmap::IndexSet;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, mpsc};
use std::time::{Duration, Instant, SystemTime};

/// Maps to: `ignored: (path, stats) => boolean`. chokidar calls it before
/// it has stats and again with them; for an entry met while reading a
/// directory, the stats are the entry's `lstat`.
pub type Ignored = Arc<dyn Fn(&Path, Option<&Metadata>) -> bool + Send + Sync>;

/// Maps to: `awaitWriteFinish` (`index.js:234`, `:249`), whose defaults are
/// `{stabilityThreshold: 2000, pollInterval: 100}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AwaitWriteFinish {
    pub stability_threshold: Duration,
    pub poll_interval: Duration,
}

impl Default for AwaitWriteFinish {
    fn default() -> Self {
        Self {
            stability_threshold: Duration::from_millis(2000),
            poll_interval: Duration::from_millis(100),
        }
    }
}

/// Maps to: the options `watch` takes, those CC passes.
#[derive(Clone)]
pub struct WatchOptions {
    pub ignore_initial: bool,
    /// `depth`: how deep below a watched directory to read; its direct
    /// children are read at depth 0. `None` is unlimited.
    pub depth: Option<usize>,
    pub await_write_finish: Option<AwaitWriteFinish>,
    pub ignored: Option<Ignored>,
    pub ignore_permission_errors: bool,
    pub use_polling: bool,
    pub interval: Duration,
    pub atomic: bool,
}

impl Default for WatchOptions {
    /// chokidar's defaults (`index.js:236-250`). `atomic` is `true` whether
    /// or not `usePolling` is: the defaults object sets it before the options
    /// spread over it, so the `opts.atomic === undefined` fallback to
    /// `!usePolling` (`:255-256`) never runs.
    fn default() -> Self {
        Self {
            ignore_initial: false,
            depth: None,
            await_write_finish: None,
            ignored: None,
            ignore_permission_errors: false,
            use_polling: false,
            interval: Duration::from_millis(100),
            atomic: true,
        }
    }
}

/// The events CC's watchers listen to, each with its path built from the
/// paths the watch was given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchEvent {
    Add(PathBuf),
    AddDir(PathBuf),
    Change(PathBuf),
    Unlink(PathBuf),
    UnlinkDir(PathBuf),
    Error(String),
    /// Maps to: `ready` (`index.js:275-283` `_emitReady`): every path, and
    /// all found under it, is in and watched. Never comes after an initial
    /// read that did not end. No CC watcher listens to it.
    Ready,
}

/// Maps to: chokidar's `FSWatcher`. Dropping it is `close()`.
pub struct FsWatcher {
    sender: mpsc::Sender<Message>,
    closed: Arc<AtomicBool>,
}

impl FsWatcher {
    /// Maps to: `close()` (`index.js:389-418`), which removes every listener
    /// at once. Here the worker starts no handler call once it sees the
    /// flag, but one it had already decided on may still start after this
    /// returns, and one under way is not waited for, which a closer holding
    /// a lock the handler wants would deadlock on. A caller that must not
    /// act after closing keeps its own flag, as CC's cron watcher does with
    /// `stopped`.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let _ = self.sender.send(Message::Close);
    }
}

impl Drop for FsWatcher {
    fn drop(&mut self) {
        self.close();
    }
}

/// Maps to: `chokidar.watch(paths, options)` (`index.js:792-796`).
pub fn watch(
    paths: Vec<PathBuf>,
    options: WatchOptions,
    handler: impl Fn(WatchEvent) + Send + Sync + 'static,
) -> FsWatcher {
    let (sender, receiver) = mpsc::channel();
    let closed = Arc::new(AtomicBool::new(false));
    let handler: Arc<dyn Fn(WatchEvent) + Send + Sync> = Arc::new(handler);
    let paths = paths.iter().map(|path| unify_path(path)).collect();
    let worker = Worker::new(
        Opts::resolve(options),
        handler.clone(),
        sender.clone(),
        receiver,
        closed.clone(),
    );
    let spawned = std::thread::Builder::new()
        .name("cometix-chokidar".to_string())
        .spawn(move || worker.run(paths));
    if let Err(error) = spawned {
        handler(WatchEvent::Error(error.to_string()));
    }
    FsWatcher { sender, closed }
}

/// Maps to: `DOT_RE` (`index.js:15`): editors' swap and backup files, which
/// `atomic` ignores (`:634-635`).
static DOT_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"\..*\.(sw[px])$|~$|\.subl.*\.tmp").expect("DOT_RE compiles")
});

/// `atomic`'s window: an `unlink` waits this long for an `add` of the same
/// path, which then becomes a `change` (`index.js:462-478`).
const ATOMIC_WINDOW: Duration = Duration::from_millis(100);
/// `_throttle(EV.CHANGE, path, 50)` (`index.js:500-504`).
const CHANGE_THROTTLE: Duration = Duration::from_millis(50);
/// `_throttle('remove', path, 100)` (`index.js:694`).
const REMOVE_THROTTLE: Duration = Duration::from_millis(100);
/// `_throttle(THROTTLE_MODE_WATCH, file, 5)` (`handler.js:350`).
const WATCH_THROTTLE: Duration = Duration::from_millis(5);
/// `_throttle('readdir', directory, 1000)` (`handler.js:450`).
const READDIR_THROTTLE: Duration = Duration::from_millis(1000);
/// `binaryInterval`'s default (`index.js:241`).
const BINARY_INTERVAL: Duration = Duration::from_millis(300);
/// libuv's poll interval and Node's timer delay are at least 1 ms.
const MIN_INTERVAL: Duration = Duration::from_millis(1);
/// Notifications taken in one step at most, so timers still run in a flood.
const MAX_STEP_MESSAGES: usize = 1024;

/// Maps to: `binaryExtensions` (`handler.js:35-68`), polled every
/// `binaryInterval`. Kept verbatim, `DS_Store` included, which the
/// lower-cased extension it is compared with never matches.
#[rustfmt::skip]
const BINARY_EXTENSIONS: &[&str] = &[
    "3dm", "3ds", "3g2", "3gp", "7z", "a", "aac", "adp", "afdesign", "afphoto", "afpub", "ai",
    "aif", "aiff", "alz", "ape", "apk", "appimage", "ar", "arj", "asf", "au", "avi", "bak",
    "baml", "bh", "bin", "bk", "bmp", "btif", "bz2", "bzip2", "cab", "caf", "cgm", "class", "cmx",
    "cpio", "cr2", "cur", "dat", "dcm", "deb", "dex", "djvu", "dll", "dmg", "dng", "doc", "docm",
    "docx", "dot", "dotm", "dra", "DS_Store", "dsk", "dts", "dtshd", "dvb", "dwg", "dxf",
    "ecelp4800", "ecelp7470", "ecelp9600", "egg", "eol", "eot", "epub", "exe", "f4v", "fbs", "fh",
    "fla", "flac", "flatpak", "fli", "flv", "fpx", "fst", "fvt", "g3", "gh", "gif", "graffle",
    "gz", "gzip", "h261", "h263", "h264", "icns", "ico", "ief", "img", "ipa", "iso", "jar",
    "jpeg", "jpg", "jpgv", "jpm", "jxr", "key", "ktx", "lha", "lib", "lvp", "lz", "lzh", "lzma",
    "lzo", "m3u", "m4a", "m4v", "mar", "mdi", "mht", "mid", "midi", "mj2", "mka", "mkv", "mmr",
    "mng", "mobi", "mov", "movie", "mp3", "mp4", "mp4a", "mpeg", "mpg", "mpga", "mxu", "nef",
    "npx", "numbers", "nupkg", "o", "odp", "ods", "odt", "oga", "ogg", "ogv", "otf", "ott",
    "pages", "pbm", "pcx", "pdb", "pdf", "pea", "pgm", "pic", "png", "pnm", "pot", "potm", "potx",
    "ppa", "ppam", "ppm", "pps", "ppsm", "ppsx", "ppt", "pptm", "pptx", "psd", "pya", "pyc", "pyo",
    "pyv", "qt", "rar", "ras", "raw", "resources", "rgb", "rip", "rlc", "rmf", "rmvb", "rpm",
    "rtf", "rz", "s3m", "s7z", "scpt", "sgi", "shar", "snap", "sil", "sketch", "slk", "smv", "snk",
    "so", "stl", "suo", "sub", "swf", "tar", "tbz", "tbz2", "tga", "tgz", "thmx", "tif", "tiff",
    "tlz", "ttc", "ttf", "txz", "udf", "uvh", "uvi", "uvm", "uvp", "uvs", "uvu", "viv", "vob",
    "war", "wav", "wax", "wbmp", "wdp", "weba", "webm", "webp", "whl", "wim", "wm", "wma", "wmv",
    "wmx", "woff", "woff2", "wrm", "wvx", "xbm", "xif", "xla", "xlam", "xls", "xlsb", "xlsm",
    "xlsx", "xlt", "xltm", "xltx", "xm", "xmind", "xpi", "xpm", "xwd", "xz", "z", "zip", "zipx",
];

/// Maps to: `isBinaryPath` (`handler.js:69`).
fn is_binary_path(path: &Path) -> bool {
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    BINARY_EXTENSIONS.contains(&extension.as_str())
}

/// Maps to: `unifyPaths` (`index.js:83-90`) and its `normalizePathToUnix`
/// (`:108`): a watched path is normalized, a `\` read as a separator even
/// on POSIX. On Windows the separators stay `\`, as `_emit` writes them
/// back (`:449-450`).
fn unify_path(path: &Path) -> PathBuf {
    let path: Cow<'_, Path> = match path.to_str() {
        Some(text) if !cfg!(windows) && text.contains('\\') => {
            Cow::Owned(PathBuf::from(text.replace('\\', "/")))
        }
        _ => Cow::Borrowed(path),
    };
    path.normalize().into_owned()
}

/// `sysPath.resolve(path)`, the key `_getWatchedDir` and `_remove` use for
/// `_watched` (`index.js:662-667`, `:687`).
fn resolve(path: &Path) -> PathBuf {
    path.try_absolutize()
        .map(Cow::into_owned)
        .unwrap_or_else(|_| path.to_path_buf())
}

/// `sysPath.dirname(path)`.
fn dirname(path: &Path) -> PathBuf {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        Some(_) => PathBuf::from("."),
        None => path.to_path_buf(),
    }
}

/// `sysPath.basename(path)`: `.` and `..` are their own basenames, which
/// `DirEntry` then leaves out.
fn basename(path: &Path) -> OsString {
    match path.components().next_back() {
        Some(Component::Normal(name)) => name.to_owned(),
        Some(Component::CurDir) => OsString::from("."),
        Some(Component::ParentDir) => OsString::from(".."),
        _ => OsString::new(),
    }
}

/// `sysPath.join(dir, item)`, where a `.` directory adds nothing.
fn join(dir: &Path, item: &OsStr) -> PathBuf {
    if dir == Path::new(".") {
        PathBuf::from(item)
    } else {
        dir.join(item)
    }
}

/// Maps to: `normalizePath` (`index.js:44-58`), the form `ignored` is
/// called with: on Windows the separators become `/`, which CC's own
/// callbacks convert back before comparing.
fn matcher_path(path: &Path) -> Cow<'_, Path> {
    if !cfg!(windows) {
        return Cow::Borrowed(path);
    }
    let raw = path.to_string_lossy().replace('\\', "/");
    let mut collapsed = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch == '/' && collapsed.ends_with('/') {
            continue;
        }
        collapsed.push(ch);
    }
    if raw.starts_with("//") {
        collapsed.insert(0, '/');
    }
    Cow::Owned(PathBuf::from(collapsed))
}

/// Maps to: readdirp's `NORMAL_FLOW_ERRORS` (`readdirp/esm/index.js:22`):
/// reported as a warning, which chokidar does not listen to. Any other
/// error destroys the stream.
fn is_normal_flow_error(error: &std::io::Error) -> bool {
    if matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
    ) {
        return true;
    }
    #[cfg(unix)]
    {
        error.raw_os_error() == Some(libc::ELOOP)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Maps to: `_hasReadPermissions(stats)`'s `stats.mode & 0o400`
/// (`index.js:673-678`); Node reports every Windows file as owner-readable.
fn owner_can_read(stats: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        stats.mode() & 0o400 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = stats;
        true
    }
}

fn inode(stats: &Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        stats.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = stats;
        0
    }
}

/// A stat's `mtimeMs`; a missing stat is libuv's zeroed one.
fn mtime_ms(stats: Option<&Metadata>) -> f64 {
    stats
        .and_then(|stats| stats.modified().ok())
        .map_or(0.0, system_time_ms)
}

fn system_time_ms(time: SystemTime) -> f64 {
    match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(since) => since.as_secs_f64() * 1000.0,
        Err(before) => -before.duration().as_secs_f64() * 1000.0,
    }
}

/// `_handleFile`'s test that a notification is more than a read: `!at || at
/// <= mt || mt !== prevStats.mtimeMs` (`handler.js:359-363`).
fn is_write(stats: &Metadata, previous: &Metadata) -> bool {
    let accessed = stats.accessed().ok().map(system_time_ms).unwrap_or(0.0);
    let modified = mtime_ms(Some(stats));
    accessed == 0.0 || accessed <= modified || modified != mtime_ms(Some(previous))
}

/// libuv's `statbuf_eq` (`src/fs-poll.c`), what makes `uv_fs_poll` report:
/// change, modification and birth times, size, mode, owner, inode, device,
/// and on macOS the flags and generation.
fn same_stat(a: &Metadata, b: &Metadata) -> bool {
    let shared = a.len() == b.len()
        && a.modified().ok() == b.modified().ok()
        && a.created().ok() == b.created().ok();
    #[cfg(unix)]
    let shared = shared && {
        use std::os::unix::fs::MetadataExt as _;
        a.ctime() == b.ctime()
            && a.ctime_nsec() == b.ctime_nsec()
            && a.mode() == b.mode()
            && a.uid() == b.uid()
            && a.gid() == b.gid()
            && a.ino() == b.ino()
            && a.dev() == b.dev()
    };
    #[cfg(target_os = "macos")]
    let shared = shared && {
        use std::os::macos::fs::MetadataExt as _;
        a.st_flags() == b.st_flags() && a.st_gen() == b.st_gen()
    };
    #[cfg(not(unix))]
    let shared = shared && a.permissions().readonly() == b.permissions().readonly();
    shared
}

/// libuv's status for a failed stat: the negated error code.
fn uv_status(error: &std::io::Error) -> i32 {
    error.raw_os_error().map_or(i32::MIN, |code| -code)
}

/// chokidar's options after its constructor (`index.js:220-288`).
struct Opts {
    ignore_initial: bool,
    depth: Option<usize>,
    await_write_finish: Option<AwaitWriteFinish>,
    ignored: Option<Ignored>,
    ignore_permission_errors: bool,
    use_polling: bool,
    interval: Duration,
    atomic: bool,
}

impl Opts {
    /// `CHOKIDAR_USEPOLLING` and `CHOKIDAR_INTERVAL` override the options for
    /// every watcher (`index.js:258-272`). A `CHOKIDAR_INTERVAL` that does not
    /// parse is ignored; Node would reject it when the first poll starts.
    fn resolve(options: WatchOptions) -> Self {
        let mut use_polling = options.use_polling;
        if let Some(env_poll) = crate::utils::process_env::var("CHOKIDAR_USEPOLLING") {
            use_polling = match env_poll.to_lowercase().as_str() {
                "false" | "0" => false,
                "true" | "1" => true,
                other => !other.is_empty(),
            };
        }
        let mut interval = options.interval;
        if let Some(env_interval) =
            crate::utils::process_env::var("CHOKIDAR_INTERVAL").filter(|value| !value.is_empty())
        {
            let parsed = crate::utils::string_utils::js_parse_int(&env_interval, Some(10));
            if parsed.is_finite() && parsed >= 0.0 {
                interval = Duration::from_millis(parsed as u64);
            }
        }
        Self {
            ignore_initial: options.ignore_initial,
            depth: options.depth,
            await_write_finish: options.await_write_finish,
            ignored: options.ignored,
            ignore_permission_errors: options.ignore_permission_errors,
            use_polling,
            interval,
            atomic: options.atomic,
        }
    }
}

enum Message {
    Fs(notify::Result<notify::Event>),
    Close,
}

type ListenerId = u64;

/// Maps to: `DirEntry` (`index.js:128-179`): the tracked children of a
/// directory, in insertion order.
#[derive(Default)]
struct DirEntry {
    items: IndexSet<OsString>,
}

impl DirEntry {
    fn add(&mut self, item: &OsStr) {
        if item != "." && item != ".." {
            self.items.insert(item.to_owned());
        }
    }

    fn has(&self, item: &OsStr) -> bool {
        self.items.contains(item)
    }
}

#[derive(Clone)]
enum Listener {
    /// `_handleFile`'s listener (`handler.js:349-385`) and its `prevStats`.
    File { file: PathBuf, previous: Metadata },
    /// `_handleDir`'s listener (`handler.js:546-551`).
    Dir {
        dir: PathBuf,
        target: Option<OsString>,
        depth: usize,
    },
}

/// What a listener gets besides the path: nothing from `fs.watch`, the
/// current stats from `fs.watchFile`, zeroed (`None`) when the path is gone.
type PolledStats = Option<Option<Metadata>>;

/// An `fs.watch` instance (`handler.js:155-225`): the listeners on one path.
struct Instance {
    listeners: Vec<ListenerId>,
    is_dir: bool,
    /// The canonical directory whose OS watch carries its notifications.
    os_dir: PathBuf,
    /// The canonical path its own notifications name. A file's resolves its
    /// symlinks: Node's `fs.watch` on a file watches what it points to.
    real: PathBuf,
}

/// An `fs.watchFile` instance (`handler.js:235-290`) with libuv's and Node's
/// poll state.
struct PollInstance {
    listeners: Vec<ListenerId>,
    interval: Duration,
    generation: u64,
    /// libuv's `busy_polling`: 0 before the first stat, 1 after a stat that
    /// succeeded, a failed one's status after it.
    busy: i32,
    /// libuv's `statbuf`, the last stat that succeeded; `None` is zeroed.
    statbuf: Option<Metadata>,
    /// Node's `kOldStatus`, -1 at the start.
    old_status: i32,
}

/// A closer `_addPathCloser` keeps: the listener's removal from its instance.
enum Closer {
    Watch { path: PathBuf, id: ListenerId },
    Poll { path: PathBuf, id: ListenerId },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WriteEvent {
    Add,
    Change,
}

/// `_pendingWrites`' entry (`index.js:617-626`).
struct PendingWrite {
    last_change: Instant,
    previous_size: Option<u64>,
    event: WriteEvent,
    generation: u64,
}

enum Timer {
    FlushUnlinks,
    AwaitWrite(PathBuf, u64),
    Poll(PathBuf, u64),
}

/// Calls chokidar leaves un-awaited, run once the current step is done.
enum Deferred {
    /// `add(paths, _origAdd, _internal)` from a promise callback.
    Add {
        paths: Vec<PathBuf>,
        orig_add: Option<OsString>,
        internal: bool,
    },
    /// `_handleRead`'s `_addToNodeFs(path, initialAdd, wh, depth + 1)`.
    AddToNodeFs {
        path: PathBuf,
        initial_add: bool,
        depth: usize,
    },
    /// `DirEntry.remove`'s `readdir` of a directory left with no tracked
    /// child (`index.js:141-155`).
    DirEmptied(PathBuf),
}

/// What `_addToNodeFs` came to.
enum Added {
    Done,
    /// The path could not be stat'ed.
    Missing(PathBuf),
    /// A read it awaited never ended.
    Hung,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadOutcome {
    Ended,
    /// A stream error ended it without an end.
    Destroyed,
    /// Merged into a read already made in this step, or held off by a read
    /// that never ended.
    Throttled,
}

/// A directory read in this step: the first caller's arguments, which a
/// merged read runs again with.
struct StepRead {
    target: Option<OsString>,
    dir: PathBuf,
    depth: usize,
    merged: bool,
    destroyed: bool,
}

enum EntryType {
    File,
    Directory,
    Other,
}

/// A readdirp entry: its name, path, and `lstat`.
struct ReadEntry {
    name: OsString,
    path: PathBuf,
    lstat: Metadata,
}

struct Worker {
    opts: Opts,
    handler: Arc<dyn Fn(WatchEvent) + Send + Sync>,
    sender: mpsc::Sender<Message>,
    receiver: mpsc::Receiver<Message>,
    closed: Arc<AtomicBool>,
    os_watcher: Option<Box<dyn notify::Watcher + Send>>,
    /// Each canonical directory an OS watch is wanted on, with the instances
    /// wanting it.
    os_refs: HashMap<PathBuf, usize>,
    /// The directories the OS watcher has been given.
    os_committed: HashSet<PathBuf>,
    instances: HashMap<PathBuf, Instance>,
    /// Each canonical path to the instances whose own notifications name it.
    by_real: HashMap<PathBuf, Vec<PathBuf>>,
    polls: HashMap<PathBuf, PollInstance>,
    listeners: HashMap<ListenerId, Listener>,
    next_listener: ListenerId,
    /// `_closers`.
    closers: HashMap<PathBuf, Vec<Closer>>,
    /// `_watched`, keyed by resolved directory.
    watched: HashMap<PathBuf, DirEntry>,
    /// `_symlinkPaths`.
    symlink_paths: HashMap<PathBuf, Option<PathBuf>>,
    /// `_throttled`: until when each action on each path is dropped; `None`
    /// is a 0 ms throttle, which lasts until the event loop turns.
    throttled: HashMap<(&'static str, PathBuf), Option<Instant>>,
    /// The readdir throttle within a step.
    step_reads: HashMap<PathBuf, StepRead>,
    /// Directories whose read never ended: no end clears their readdir
    /// throttle, which holds for its full second (`index.js:568`).
    readdir_blocked: HashMap<PathBuf, Instant>,
    /// `_pendingWrites`.
    pending_writes: HashMap<PathBuf, PendingWrite>,
    /// `_pendingUnlinks`, in insertion order.
    pending_unlinks: Vec<PathBuf>,
    timers: Vec<(Instant, Timer)>,
    deferred: VecDeque<Deferred>,
    generation: u64,
    /// `_readyEmitted`.
    ready_emitted: bool,
    /// An initial read never ended, so `ready` never comes.
    ready_blocked: bool,
}

impl Worker {
    fn new(
        opts: Opts,
        handler: Arc<dyn Fn(WatchEvent) + Send + Sync>,
        sender: mpsc::Sender<Message>,
        receiver: mpsc::Receiver<Message>,
        closed: Arc<AtomicBool>,
    ) -> Self {
        Self {
            opts,
            handler,
            sender,
            receiver,
            closed,
            os_watcher: None,
            os_refs: HashMap::new(),
            os_committed: HashSet::new(),
            instances: HashMap::new(),
            by_real: HashMap::new(),
            polls: HashMap::new(),
            listeners: HashMap::new(),
            next_listener: 0,
            closers: HashMap::new(),
            watched: HashMap::new(),
            symlink_paths: HashMap::new(),
            throttled: HashMap::new(),
            step_reads: HashMap::new(),
            readdir_blocked: HashMap::new(),
            pending_writes: HashMap::new(),
            pending_unlinks: Vec::new(),
            timers: Vec::new(),
            deferred: VecDeque::new(),
            generation: 0,
            ready_emitted: false,
            ready_blocked: false,
        }
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn next_generation(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    fn run(mut self, paths: Vec<PathBuf>) {
        if !self.opts.use_polling {
            let sender = self.sender.clone();
            match notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let _ = sender.send(Message::Fs(event));
            }) {
                Ok(os_watcher) => self.os_watcher = Some(Box::new(os_watcher)),
                Err(error) => {
                    self.notify_error(error);
                    return;
                }
            }
        }

        self.add(paths, None, false);
        self.settle();
        // `_emitReady` fires once every path, and all found under it, is in.
        self.ready_emitted = !self.ready_blocked;
        if self.ready_emitted {
            self.deliver_event(WatchEvent::Ready);
        }

        loop {
            let first = match self.timers.iter().map(|(deadline, _)| *deadline).min() {
                Some(deadline) => {
                    let timeout = deadline.saturating_duration_since(Instant::now());
                    match self.receiver.recv_timeout(timeout) {
                        Ok(message) => Some(message),
                        Err(mpsc::RecvTimeoutError::Timeout) => None,
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
                None => match self.receiver.recv() {
                    Ok(message) => Some(message),
                    Err(_) => return,
                },
            };
            if let Some(first) = first
                && !self.take_messages(first)
            {
                return;
            }
            if self.is_closed() {
                return;
            }
            self.fire_due_timers();
            self.settle();
        }
    }

    /// Handles `first` and whatever else is queued as one step. Returns
    /// `false` on `close()`.
    fn take_messages(&mut self, first: Message) -> bool {
        let mut raw_paths: IndexSet<PathBuf> = IndexSet::new();
        let mut message = Some(first);
        let mut taken = 0;
        while let Some(current) = message.take() {
            match current {
                Message::Close => return false,
                Message::Fs(Err(error)) => self.notify_error(error),
                Message::Fs(Ok(event)) => self.note_notification(event, &mut raw_paths),
            }
            taken += 1;
            if taken < MAX_STEP_MESSAGES {
                message = self.receiver.try_recv().ok();
            }
        }
        let mut calls: IndexSet<(ListenerId, PathBuf)> = IndexSet::new();
        for raw in &raw_paths {
            self.route(raw, &mut calls);
        }
        for (id, path) in calls {
            if self.is_closed() {
                break;
            }
            if self.listeners.contains_key(&id) {
                self.call_listener(id, &path, None);
            }
        }
        true
    }

    fn note_notification(&mut self, event: notify::Event, raw_paths: &mut IndexSet<PathBuf>) {
        // libuv's inotify mask has no open, access or close notification;
        // notify's adds them.
        if matches!(event.kind, notify::EventKind::Access(_)) {
            return;
        }
        // notify's inotify backend drops its watches on a directory renamed
        // away from a watched parent, and on everything under it, where
        // libuv's, tied to the inode, keep following it; those still wanted
        // are watched again. A deleted directory's watch dies in both.
        let renamed_away = cfg!(any(target_os = "linux", target_os = "android"))
            && event.tracker().is_some()
            && matches!(
                event.kind,
                notify::EventKind::Modify(notify::event::ModifyKind::Name(
                    notify::event::RenameMode::From | notify::event::RenameMode::Both
                ))
            );
        if renamed_away && let Some(from) = event.paths.first() {
            self.os_committed.retain(|dir| !dir.starts_with(from));
        }
        for raw in event.paths {
            raw_paths.insert(raw);
        }
    }

    /// Whom `fs.watch` tells about `raw` (`handler.js:115-123`): the
    /// directory instances on its parent and, as their broadcast, the
    /// instance on the path it names there; then the instances whose own
    /// path it is.
    fn route(&self, raw: &Path, calls: &mut IndexSet<(ListenerId, PathBuf)>) {
        if let Some(parent) = raw.parent()
            && let Some(dirs) = self.by_real.get(parent)
        {
            for dir in dirs {
                let Some(instance) = self.instances.get(dir).filter(|instance| instance.is_dir)
                else {
                    continue;
                };
                for id in &instance.listeners {
                    calls.insert((*id, dir.clone()));
                }
                let Some(name) = raw.file_name() else {
                    continue;
                };
                let child = join(dir, name);
                if let Some(child_instance) = self.instances.get(&child) {
                    for id in &child_instance.listeners {
                        calls.insert((*id, child.clone()));
                    }
                }
            }
        }
        if let Some(paths) = self.by_real.get(raw) {
            for path in paths {
                if let Some(instance) = self.instances.get(path) {
                    for id in &instance.listeners {
                        calls.insert((*id, path.clone()));
                    }
                }
            }
        }
    }

    /// Ends the step: runs what it left un-awaited, runs a merged read once
    /// more, then applies its OS watch changes.
    fn settle(&mut self) {
        loop {
            while let Some(deferred) = self.deferred.pop_front() {
                if self.is_closed() {
                    return;
                }
                // An awaited stat lets the event loop turn first.
                self.throttled.retain(|_, until| until.is_some());
                match deferred {
                    Deferred::Add {
                        paths,
                        orig_add,
                        internal,
                    } => self.add(paths, orig_add, internal),
                    Deferred::AddToNodeFs {
                        path,
                        initial_add,
                        depth,
                    } => {
                        self.add_to_node_fs(&path, initial_add, depth, None);
                    }
                    Deferred::DirEmptied(dir) => {
                        if std::fs::read_dir(&dir).is_err() {
                            self.remove(&dirname(&dir), &basename(&dir));
                        }
                    }
                }
            }
            // `_handleRead`'s end: a read others were merged into runs once
            // more, with the first caller's arguments.
            let reruns: Vec<(PathBuf, StepRead)> = self
                .step_reads
                .drain()
                .filter(|(_, read)| read.merged && !read.destroyed)
                .collect();
            if reruns.is_empty() {
                break;
            }
            for (directory, read) in reruns {
                self.handle_read(
                    &directory,
                    false,
                    read.target.as_deref(),
                    &read.dir,
                    read.depth,
                );
            }
        }
        self.step_reads.clear();
        self.commit_os_watches();
        let now = Instant::now();
        self.throttled
            .retain(|_, until| until.is_some_and(|until| now < until));
        self.readdir_blocked.retain(|_, until| now < *until);
    }

    /// Maps to: `add(paths_, _origAdd, _internal)` (`index.js:323-355`): a
    /// path that could not be stat'ed is watched for from its parent, under
    /// the original basename, once every path's add has settled.
    fn add(&mut self, paths: Vec<PathBuf>, orig_add: Option<OsString>, internal: bool) {
        let mut missing = Vec::new();
        let mut hung = false;
        for path in paths {
            match self.add_to_node_fs(&path, !internal, 0, orig_add.as_deref()) {
                Added::Missing(item) => missing.push(item),
                Added::Hung => hung = true,
                Added::Done => {}
            }
        }
        // `Promise.all(...).then(...)`: an add that never settles holds the
        // rest back.
        if hung {
            return;
        }
        for item in missing {
            let parent = dirname(&item);
            if parent == item {
                continue;
            }
            let target = orig_add.clone().unwrap_or_else(|| basename(&item));
            self.deferred.push_back(Deferred::Add {
                paths: vec![parent],
                orig_add: Some(target),
                internal: false,
            });
        }
    }

    /// Maps to: `_addToNodeFs(path, initialAdd, priorWh, depth, target)`
    /// (`handler.js:564-629`).
    fn add_to_node_fs(
        &mut self,
        path: &Path,
        initial_add: bool,
        depth: usize,
        target: Option<&OsStr>,
    ) -> Added {
        if self.is_ignored(path, None) || self.is_closed() {
            return Added::Done;
        }
        let stats = match std::fs::metadata(path) {
            Ok(stats) => stats,
            Err(error) => {
                self.handle_error(&error);
                return Added::Missing(path.to_path_buf());
            }
        };
        if self.is_ignored(path, Some(&stats)) {
            return Added::Done;
        }
        let closer = if stats.is_dir() {
            let absolute = resolve(path);
            let target_path = match realpath(path) {
                Ok(target_path) => target_path,
                Err(error) => {
                    self.handle_error(&error);
                    return Added::Missing(path.to_path_buf());
                }
            };
            let Ok(closer) = self.handle_dir(path, initial_add, depth, target, &target_path) else {
                return Added::Hung;
            };
            if self.is_closed() {
                return Added::Done;
            }
            if absolute != target_path {
                self.symlink_paths.insert(absolute, Some(target_path));
            }
            closer
        } else {
            self.handle_file(path, stats, initial_add)
        };
        if let Some(closer) = closer {
            self.add_path_closer(path, closer);
        }
        Added::Done
    }

    /// Maps to: `_handleDir(dir, stats, initialAdd, depth, target, wh,
    /// realpath)` (`handler.js:528-553`). `Err` is an initial read that
    /// never ended, whose `await` never returns. A directory found again by
    /// its parent's read keeps its one listener; chokidar would add another,
    /// whose reads its readdir throttle then merges.
    fn handle_dir(
        &mut self,
        dir: &Path,
        initial_add: bool,
        depth: usize,
        target: Option<&OsStr>,
        realpath: &Path,
    ) -> Result<Option<Closer>, ()> {
        let parent = dirname(dir);
        let name = basename(dir);
        let tracked = self.watched_dir(&parent).has(&name);
        if !(initial_add && self.opts.ignore_initial) && target.is_none() && !tracked {
            self.emit(WatchEvent::AddDir(dir.to_path_buf()));
        }
        self.watched_dir(&parent).add(&name);
        self.watched_dir(dir);
        if !self.opts.depth.is_none_or(|limit| depth <= limit)
            || self.symlink_paths.contains_key(realpath)
        {
            return Ok(None);
        }
        if target.is_none() {
            if self.handle_read(dir, initial_add, None, dir, depth) == ReadOutcome::Destroyed {
                if !self.ready_emitted {
                    self.ready_blocked = true;
                }
                return Err(());
            }
            if self.is_closed() {
                return Ok(None);
            }
        }
        if self.has_dir_listener(dir, target) {
            return Ok(None);
        }
        Ok(self.watch_with_node_fs(
            dir,
            Listener::Dir {
                dir: dir.to_path_buf(),
                target: target.map(OsStr::to_owned),
                depth,
            },
        ))
    }

    fn has_dir_listener(&self, dir: &Path, target: Option<&OsStr>) -> bool {
        let ids = if self.opts.use_polling {
            self.polls.get(dir).map(|poll| &poll.listeners)
        } else {
            self.instances.get(dir).map(|instance| &instance.listeners)
        };
        ids.is_some_and(|ids| {
            ids.iter().any(|id| {
                matches!(
                    self.listeners.get(id),
                    Some(Listener::Dir { target: existing, .. }) if existing.as_deref() == target
                )
            })
        })
    }

    /// Maps to: `_handleFile(file, stats, initialAdd)` (`handler.js:337-399`).
    fn handle_file(&mut self, file: &Path, stats: Metadata, initial_add: bool) -> Option<Closer> {
        if self.is_closed() {
            return None;
        }
        // The file is already watched.
        if self.watched_dir(&dirname(file)).has(&basename(file)) {
            return None;
        }
        let closer = self.watch_with_node_fs(
            file,
            Listener::File {
                file: file.to_path_buf(),
                previous: stats,
            },
        );
        if !(initial_add && self.opts.ignore_initial) && !self.is_ignored(file, None) {
            if !self.throttle("add", file, Duration::ZERO) {
                return None;
            }
            self.emit(WatchEvent::Add(file.to_path_buf()));
        }
        closer
    }

    /// Maps to: `_handleRead(directory, initialAdd, wh, target, dir, depth,
    /// throttler)` (`handler.js:447-516`). Its readdir throttle holds from
    /// the read's start to its end, which here is the end of the step: a
    /// second read of the directory in the step is merged into the first,
    /// which `settle` runs once more with the first caller's arguments.
    fn handle_read(
        &mut self,
        directory: &Path,
        initial_add: bool,
        target: Option<&OsStr>,
        dir: &Path,
        depth: usize,
    ) -> ReadOutcome {
        if self
            .readdir_blocked
            .get(directory)
            .is_some_and(|until| Instant::now() < *until)
        {
            return ReadOutcome::Throttled;
        }
        if let Some(read) = self.step_reads.get_mut(directory) {
            read.merged = true;
            return ReadOutcome::Throttled;
        }
        self.step_reads.insert(
            directory.to_path_buf(),
            StepRead {
                target: target.map(OsStr::to_owned),
                dir: dir.to_path_buf(),
                depth,
                merged: false,
                destroyed: false,
            },
        );
        let outcome = self.read_directory(directory, initial_add, target, depth);
        if outcome == ReadOutcome::Destroyed {
            if let Some(read) = self.step_reads.get_mut(directory) {
                read.destroyed = true;
            }
            self.readdir_blocked
                .insert(directory.to_path_buf(), Instant::now() + READDIR_THROTTLE);
        }
        outcome
    }

    /// The body of `_handleRead` past its throttle: each entry the stream
    /// yields, then, at its end, the removal of what is no longer there.
    fn read_directory(
        &mut self,
        directory: &Path,
        initial_add: bool,
        target: Option<&OsStr>,
        depth: usize,
    ) -> ReadOutcome {
        self.watched_dir(directory);
        let (entries, destroyed) = self.read_entries(directory);
        let mut current: HashSet<OsString> = HashSet::new();
        for entry in entries {
            if self.is_closed() {
                return ReadOutcome::Ended;
            }
            current.insert(entry.name.clone());
            if entry.lstat.file_type().is_symlink() && self.handle_symlink(directory, &entry.path) {
                continue;
            }
            let tracked = self
                .watched
                .get(&resolve(directory))
                .is_some_and(|previous| previous.has(&entry.name));
            if target == Some(entry.name.as_os_str()) || (target.is_none() && !tracked) {
                self.deferred.push_back(Deferred::AddToNodeFs {
                    path: entry.path,
                    initial_add,
                    depth: depth + 1,
                });
            }
        }
        if destroyed {
            return ReadOutcome::Destroyed;
        }
        let previous: Vec<OsString> = self.watched_dir(directory).items.iter().cloned().collect();
        for item in previous {
            if !current.contains(&item) {
                self.remove(directory, &item);
            }
        }
        ReadOutcome::Ended
    }

    /// Maps to: `_readdirp(directory, {fileFilter, directoryFilter})`
    /// (`index.js:766-784`): readdirp 4.1.2 at depth 0 with `lstat` stats
    /// (`readdirp/esm/index.js:95-125`, `:155-216`) through `WatchHelper`'s
    /// filters (`index.js:198-208`). The names come as libuv's scandir gives
    /// them, sorted with `strcmp` except on Windows; a listing that fails is
    /// readdirp's `_exploreDir` failing whole. The flag is a stream an error
    /// destroyed: the entries yielded before it, and no end. readdirp yields
    /// in batches and drops the rest of the failing one, which this keeps.
    fn read_entries(&mut self, directory: &Path) -> (Vec<ReadEntry>, bool) {
        let mut entries = Vec::new();
        let listing = std::fs::read_dir(directory).and_then(|reader| {
            reader
                .map(|dirent| dirent.map(|dirent| dirent.file_name()))
                .collect::<std::io::Result<Vec<OsString>>>()
        });
        let mut names = match listing {
            Ok(names) => names,
            Err(error) if is_normal_flow_error(&error) => return (entries, false),
            Err(error) => {
                self.handle_error(&error);
                return (entries, true);
            }
        };
        if !cfg!(windows) {
            names.sort_by(|a, b| a.as_encoded_bytes().cmp(b.as_encoded_bytes()));
        }
        for name in names {
            let path = join(directory, &name);
            let lstat = match std::fs::symlink_metadata(&path) {
                Ok(lstat) => lstat,
                Err(error) if is_normal_flow_error(&error) => continue,
                Err(error) => {
                    self.handle_error(&error);
                    return (entries, true);
                }
            };
            let entry_type = match entry_type(&path, &lstat) {
                Ok(entry_type) => entry_type,
                Err(error) => {
                    self.handle_error(&error);
                    return (entries, true);
                }
            };
            let keep = match entry_type {
                EntryType::Directory => self.filter_dir(&path, &lstat),
                // `entryType === 'file' || _includeAsFile(entry)`: whatever
                // its `lstat` does not call a directory.
                EntryType::File | EntryType::Other => self.filter_path(&path, &lstat),
            };
            if keep {
                entries.push(ReadEntry { name, path, lstat });
            }
        }
        (entries, false)
    }

    /// Maps to: `WatchHelper.filterPath(entry)` (`index.js:198-205`).
    fn filter_path(&self, path: &Path, lstat: &Metadata) -> bool {
        if lstat.file_type().is_symlink() {
            return self.filter_dir(path, lstat);
        }
        !self.is_ignored(path, Some(lstat))
            && (self.opts.ignore_permission_errors || owner_can_read(lstat))
    }

    /// Maps to: `WatchHelper.filterDir(entry)` (`index.js:206-208`).
    fn filter_dir(&self, path: &Path, lstat: &Metadata) -> bool {
        !self.is_ignored(path, Some(lstat))
    }

    /// Maps to: `_handleSymlink(entry, directory, path, item)`
    /// (`handler.js:408-445`) under `followSymlinks`, which every CC watcher
    /// keeps: a symlink is followed the first time a read meets it and
    /// skipped after.
    fn handle_symlink(&mut self, directory: &Path, path: &Path) -> bool {
        if self.is_closed() {
            return false;
        }
        self.watched_dir(directory);
        // `entry.fullPath`, resolved.
        let full = resolve(path);
        if self.symlink_paths.contains_key(&full) {
            return true;
        }
        self.symlink_paths.insert(full, None);
        false
    }

    /// Maps to: `_watchWithNodeFs(path, listener)` (`handler.js:303-332`).
    fn watch_with_node_fs(&mut self, path: &Path, listener: Listener) -> Option<Closer> {
        self.watched_dir(&dirname(path)).add(&basename(path));
        let is_dir = matches!(listener, Listener::Dir { .. });
        let id = self.next_listener;
        self.next_listener += 1;
        self.listeners.insert(id, listener);
        if self.opts.use_polling {
            let interval = if self.opts.interval != BINARY_INTERVAL && is_binary_path(path) {
                BINARY_INTERVAL
            } else {
                self.opts.interval
            };
            self.poll_listen(path, id, interval);
            return Some(Closer::Poll {
                path: path.to_path_buf(),
                id,
            });
        }
        match self.fs_watch_listen(path, id, is_dir) {
            Ok(()) => Some(Closer::Watch {
                path: path.to_path_buf(),
                id,
            }),
            Err(error) => {
                self.listeners.remove(&id);
                self.handle_error(&error);
                None
            }
        }
    }

    /// Maps to: `setFsWatchListener` (`handler.js:155-225`): the listener
    /// joins the instance on `path`. A new instance resolves its real path,
    /// throwing for a path that is not there as `fs.watch` does, and wants
    /// an OS watch on the canonical directory that carries its
    /// notifications. On Windows libuv watches a file through its directory
    /// by name and does not follow it.
    fn fs_watch_listen(
        &mut self,
        path: &Path,
        id: ListenerId,
        is_dir: bool,
    ) -> std::io::Result<()> {
        if let Some(instance) = self.instances.get_mut(path) {
            instance.listeners.push(id);
            return Ok(());
        }
        let real = if is_dir || !cfg!(windows) {
            realpath(path)?
        } else {
            std::fs::metadata(path)?;
            realpath(&dirname(path))?.join(basename(path))
        };
        let os_dir = if is_dir { real.clone() } else { dirname(&real) };
        *self.os_refs.entry(os_dir.clone()).or_insert(0) += 1;
        self.by_real
            .entry(real.clone())
            .or_default()
            .push(path.to_path_buf());
        self.instances.insert(
            path.to_path_buf(),
            Instance {
                listeners: vec![id],
                is_dir,
                os_dir,
                real,
            },
        );
        Ok(())
    }

    /// Hands the OS watcher the difference between the directories wanted
    /// and those it has, in one batch: FSEvents restarts its stream for
    /// every batch, and a directory dropped and wanted again in one step is
    /// left alone. A directory that cannot be added counts as given, so a
    /// missing one is not retried every step.
    fn commit_os_watches(&mut self) {
        let to_remove: Vec<PathBuf> = self
            .os_committed
            .iter()
            .filter(|dir| !self.os_refs.contains_key(*dir))
            .cloned()
            .collect();
        let to_add: Vec<PathBuf> = self
            .os_refs
            .keys()
            .filter(|dir| !self.os_committed.contains(*dir))
            .cloned()
            .collect();
        if to_remove.is_empty() && to_add.is_empty() {
            return;
        }
        let Some(os_watcher) = self.os_watcher.as_mut() else {
            return;
        };
        let mut errors = Vec::new();
        {
            let mut paths = os_watcher.paths_mut();
            for dir in &to_remove {
                let _ = paths.remove(dir);
            }
            for dir in &to_add {
                if let Err(error) = paths.add(dir, notify::RecursiveMode::NonRecursive) {
                    errors.push((Some(dir.clone()), error));
                }
            }
            if let Err(error) = paths.commit() {
                errors.push((None, error));
            }
        }
        for dir in to_remove {
            self.os_committed.remove(&dir);
        }
        self.os_committed.extend(to_add);
        for (dir, error) in errors {
            // A directory gone before its watch was added is `ENOENT`,
            // whatever the backend calls it.
            if dir.is_some_and(|dir| !dir.exists()) {
                continue;
            }
            self.notify_error(error);
        }
    }

    /// Maps to: `setFsWatchFileListener` (`handler.js:235-290`) over Node's
    /// `fs.watchFile`: one stat poll per path, the first at once.
    fn poll_listen(&mut self, path: &Path, id: ListenerId, interval: Duration) {
        if let Some(poll) = self.polls.get_mut(path) {
            poll.listeners.push(id);
            return;
        }
        let generation = self.next_generation();
        self.polls.insert(
            path.to_path_buf(),
            PollInstance {
                listeners: vec![id],
                interval: interval.max(MIN_INTERVAL),
                generation,
                busy: 0,
                statbuf: None,
                old_status: -1,
            },
        );
        self.timers
            .push((Instant::now(), Timer::Poll(path.to_path_buf(), generation)));
    }

    /// One `uv_fs_poll` round (`src/fs-poll.c` `poll_cb`), Node's
    /// `StatWatcher` `onchange` (`lib/internal/fs/watchers.js`), and
    /// chokidar's filter before its listeners (`handler.js:264-270`).
    fn poll(&mut self, path: PathBuf, generation: u64) {
        let stat = std::fs::metadata(&path);
        let (report, interval, listeners) = {
            let Some(poll) = self.polls.get_mut(&path) else {
                return;
            };
            if poll.generation != generation {
                return;
            }
            let report = match stat {
                Err(error) => {
                    let status = uv_status(&error);
                    (poll.busy != status).then(|| {
                        poll.busy = status;
                        (status, None, poll.statbuf.clone())
                    })
                }
                Ok(stats) => {
                    let changed = poll.busy != 0
                        && (poll.busy < 0
                            || !poll
                                .statbuf
                                .as_ref()
                                .is_some_and(|previous| same_stat(previous, &stats)));
                    let previous = poll.statbuf.replace(stats.clone());
                    poll.busy = 1;
                    changed.then_some((0, Some(stats), previous))
                }
            };
            // `onchange` drops a failure with status -1 after another: the
            // two stat fields it compares are both zero in a failed stat.
            let report = report.filter(|(status, _, _)| {
                let repeated = poll.old_status == -1 && *status == -1;
                if !repeated {
                    poll.old_status = *status;
                }
                !repeated
            });
            (report, poll.interval, poll.listeners.clone())
        };
        self.timers.push((
            Instant::now() + interval,
            Timer::Poll(path.clone(), generation),
        ));
        let Some((_, current, previous)) = report else {
            return;
        };
        let size = |stats: Option<&Metadata>| stats.map_or(0, Metadata::len);
        let current_mtime = mtime_ms(current.as_ref());
        if size(current.as_ref()) == size(previous.as_ref())
            && current_mtime <= mtime_ms(previous.as_ref())
            && current_mtime != 0.0
        {
            return;
        }
        for id in listeners {
            if self.is_closed() {
                return;
            }
            if self.listeners.contains_key(&id) {
                self.call_listener(id, &path, Some(current.clone()));
            }
        }
    }

    fn close_listener(&mut self, closer: Closer) {
        match closer {
            Closer::Watch { path, id } => {
                self.listeners.remove(&id);
                let Some(instance) = self.instances.get_mut(&path) else {
                    return;
                };
                instance.listeners.retain(|listener| *listener != id);
                if !instance.listeners.is_empty() {
                    return;
                }
                let Some(instance) = self.instances.remove(&path) else {
                    return;
                };
                if let Some(given) = self.by_real.get_mut(&instance.real) {
                    given.retain(|given| *given != path);
                    if given.is_empty() {
                        self.by_real.remove(&instance.real);
                    }
                }
                if let Some(count) = self.os_refs.get_mut(&instance.os_dir) {
                    *count -= 1;
                    if *count == 0 {
                        self.os_refs.remove(&instance.os_dir);
                    }
                }
            }
            Closer::Poll { path, id } => {
                self.listeners.remove(&id);
                let Some(poll) = self.polls.get_mut(&path) else {
                    return;
                };
                poll.listeners.retain(|listener| *listener != id);
                if poll.listeners.is_empty() {
                    self.polls.remove(&path);
                }
            }
        }
    }

    fn call_listener(&mut self, id: ListenerId, path: &Path, polled: PolledStats) {
        let Some(listener) = self.listeners.get(&id).cloned() else {
            return;
        };
        match listener {
            Listener::Dir { dir, target, depth } => {
                // A removed directory does nothing.
                if polled
                    .as_ref()
                    .is_some_and(|stats| mtime_ms(stats.as_ref()) == 0.0)
                {
                    return;
                }
                self.handle_read(path, false, target.as_deref(), &dir, depth);
            }
            Listener::File { file, previous } => {
                self.file_listener(id, path, &file, &previous, polled);
            }
        }
    }

    /// Maps to: `_handleFile`'s listener (`handler.js:349-385`).
    fn file_listener(
        &mut self,
        id: ListenerId,
        path: &Path,
        file: &Path,
        previous: &Metadata,
        polled: PolledStats,
    ) {
        if !self.throttle("watch", file, WATCH_THROTTLE) {
            return;
        }
        let parent = dirname(file);
        let name = basename(file);
        let polled = polled
            .flatten()
            .filter(|stats| mtime_ms(Some(stats)) != 0.0);
        let Some(stats) = polled else {
            match std::fs::metadata(file) {
                Ok(stats) => {
                    if self.is_closed() {
                        return;
                    }
                    if is_write(&stats, previous) {
                        self.emit(WatchEvent::Change(file.to_path_buf()));
                    }
                    let replaced = cfg!(any(
                        target_os = "macos",
                        target_os = "linux",
                        target_os = "freebsd"
                    )) && inode(previous) != inode(&stats);
                    if replaced {
                        self.close_file(path);
                        let listener = Listener::File {
                            file: file.to_path_buf(),
                            previous: stats,
                        };
                        if let Some(closer) = self.watch_with_node_fs(file, listener) {
                            self.add_path_closer(path, closer);
                        }
                    } else {
                        self.set_previous(id, stats);
                    }
                }
                Err(_) => self.remove(&parent, &name),
            }
            return;
        };
        if self
            .watched
            .get(&resolve(&parent))
            .is_some_and(|entry| entry.has(&name))
        {
            if is_write(&stats, previous) {
                self.emit(WatchEvent::Change(file.to_path_buf()));
            }
            self.set_previous(id, stats);
        }
    }

    fn set_previous(&mut self, id: ListenerId, stats: Metadata) {
        if let Some(Listener::File { previous, .. }) = self.listeners.get_mut(&id) {
            *previous = stats;
        }
    }

    /// Maps to: `_getWatchedDir(directory)` (`index.js:662-667`): created on
    /// first use, which `_remove`'s one-watched-file test counts.
    fn watched_dir(&mut self, dir: &Path) -> &mut DirEntry {
        self.watched.entry(resolve(dir)).or_default()
    }

    /// Maps to: `DirEntry.remove(item)` (`index.js:141-155`).
    fn dir_entry_remove(&mut self, dir: &Path, item: &OsStr) {
        let key = resolve(dir);
        let entry = self.watched.entry(key.clone()).or_default();
        entry.items.shift_remove(item);
        if entry.items.is_empty() {
            self.deferred.push_back(Deferred::DirEmptied(key));
        }
    }

    /// Maps to: `_remove(directory, item)` (`index.js:685-740`).
    fn remove(&mut self, directory: &Path, item: &OsStr) {
        let path = join(directory, item);
        let is_directory = self.watched.contains_key(&resolve(&path));
        // The same removal arriving by two routes.
        if !self.throttle("remove", &path, REMOVE_THROTTLE) {
            return;
        }
        // The one watched file is watched for its return.
        if !is_directory && self.watched.len() == 1 {
            self.deferred.push_back(Deferred::Add {
                paths: vec![directory.to_path_buf()],
                orig_add: Some(item.to_owned()),
                internal: true,
            });
        }
        let nested: Vec<OsString> = self.watched_dir(&path).items.iter().cloned().collect();
        for child in nested {
            self.remove(&path, &child);
        }
        let was_tracked = self.watched_dir(directory).has(item);
        self.dir_entry_remove(directory, item);
        self.symlink_paths.remove(&resolve(&path));
        // A file gone before its write settled: an `add` is never reported.
        if self.opts.await_write_finish.is_some()
            && let Some(pending) = self.pending_writes.remove(&path)
            && pending.event == WriteEvent::Add
        {
            return;
        }
        self.watched.remove(&resolve(&path));
        if was_tracked && !self.is_ignored(&path, None) {
            self.emit(if is_directory {
                WatchEvent::UnlinkDir(path.clone())
            } else {
                WatchEvent::Unlink(path.clone())
            });
        }
        self.close_path(&path);
    }

    /// Maps to: `_closePath(path)` (`index.js:741-746`).
    fn close_path(&mut self, path: &Path) {
        self.close_file(path);
        self.dir_entry_remove(&dirname(path), &basename(path));
    }

    /// Maps to: `_closeFile(path)` (`index.js:749-755`).
    fn close_file(&mut self, path: &Path) {
        let Some(closers) = self.closers.remove(path) else {
            return;
        };
        for closer in closers {
            self.close_listener(closer);
        }
    }

    /// Maps to: `_addPathCloser(path, closer)` (`index.js:756-765`).
    fn add_path_closer(&mut self, path: &Path, closer: Closer) {
        self.closers
            .entry(path.to_path_buf())
            .or_default()
            .push(closer);
    }

    /// Maps to: `_isIgnored(path, stats)` (`index.js:633-645`).
    fn is_ignored(&self, path: &Path, stats: Option<&Metadata>) -> bool {
        if self.opts.atomic && DOT_RE.is_match(&path.to_string_lossy()) {
            return true;
        }
        self.opts
            .ignored
            .as_ref()
            .is_some_and(|ignored| ignored(&matcher_path(path), stats))
    }

    /// Maps to: `_throttle(actionType, path, timeout)` (`index.js:545-572`):
    /// the first call passes, and the same action on the same path is
    /// dropped until `timeout` has passed.
    fn throttle(&mut self, action: &'static str, path: &Path, timeout: Duration) -> bool {
        let key = (action, path.to_path_buf());
        let now = Instant::now();
        if let Some(until) = self.throttled.get(&key)
            && until.is_none_or(|until| now < until)
        {
            return false;
        }
        self.throttled
            .insert(key, (!timeout.is_zero()).then(|| now + timeout));
        true
    }

    /// Maps to: `_emit(event, path, stats)` (`index.js:445-523`).
    fn emit(&mut self, event: WatchEvent) {
        if self.is_closed() {
            return;
        }
        let path = match &event {
            WatchEvent::Add(path)
            | WatchEvent::AddDir(path)
            | WatchEvent::Change(path)
            | WatchEvent::Unlink(path)
            | WatchEvent::UnlinkDir(path) => path.clone(),
            WatchEvent::Error(_) | WatchEvent::Ready => {
                self.deliver_event(event);
                return;
            }
        };
        // A path waiting for its write to settle takes the event as more
        // writing.
        if self.opts.await_write_finish.is_some()
            && let Some(pending) = self.pending_writes.get_mut(&path)
        {
            pending.last_change = Instant::now();
            return;
        }
        let mut event = event;
        if self.opts.atomic {
            if matches!(event, WatchEvent::Unlink(_)) {
                if !self.pending_unlinks.contains(&path) {
                    self.pending_unlinks.push(path);
                }
                self.timers
                    .push((Instant::now() + ATOMIC_WINDOW, Timer::FlushUnlinks));
                return;
            }
            if matches!(event, WatchEvent::Add(_))
                && let Some(position) = self.pending_unlinks.iter().position(|p| *p == path)
            {
                self.pending_unlinks.remove(position);
                event = WatchEvent::Change(path.clone());
            }
        }
        if let Some(await_write_finish) = self.opts.await_write_finish
            && self.ready_emitted
        {
            let write = match event {
                WatchEvent::Add(_) => Some(WriteEvent::Add),
                WatchEvent::Change(_) => Some(WriteEvent::Change),
                _ => None,
            };
            if let Some(write) = write {
                self.await_write_finish(path, write, await_write_finish);
                return;
            }
        }
        if matches!(event, WatchEvent::Change(_))
            && !self.throttle("change", &path, CHANGE_THROTTLE)
        {
            return;
        }
        self.deliver_event(event);
    }

    /// `emit` on the `EventEmitter`, which `close()` has emptied.
    fn deliver_event(&self, event: WatchEvent) {
        if !self.is_closed() {
            (self.handler)(event);
        }
    }

    /// Maps to: `_awaitWriteFinish(path, threshold, event, awfEmit)`
    /// (`index.js:584-630`): a stat every `pollInterval` until the size has
    /// held for `stabilityThreshold`.
    fn await_write_finish(
        &mut self,
        path: PathBuf,
        event: WriteEvent,
        await_write_finish: AwaitWriteFinish,
    ) {
        if self.pending_writes.contains_key(&path) {
            return;
        }
        let generation = self.next_generation();
        let now = Instant::now();
        self.pending_writes.insert(
            path.clone(),
            PendingWrite {
                last_change: now,
                previous_size: None,
                event,
                generation,
            },
        );
        self.timers.push((
            now + await_write_finish.poll_interval.max(MIN_INTERVAL),
            Timer::AwaitWrite(path, generation),
        ));
    }

    /// `_awaitWriteFinish`'s `awaitWriteFinishFn` (`index.js:596-614`).
    fn await_write_poll(&mut self, path: PathBuf, generation: u64) {
        let Some(await_write_finish) = self.opts.await_write_finish else {
            return;
        };
        let stats = match std::fs::metadata(&path) {
            Ok(stats) => stats,
            Err(error) => {
                // A gone file waits for its unlink to cancel the wait; any
                // other error is emitted as it is, and the wait stops.
                if error.kind() != std::io::ErrorKind::NotFound
                    && self
                        .pending_writes
                        .get(&path)
                        .is_some_and(|pending| pending.generation == generation)
                {
                    self.deliver_event(WatchEvent::Error(error.to_string()));
                }
                return;
            }
        };
        let now = Instant::now();
        let Some(pending) = self
            .pending_writes
            .get_mut(&path)
            .filter(|pending| pending.generation == generation)
        else {
            return;
        };
        if pending
            .previous_size
            .is_some_and(|previous| previous != stats.len())
        {
            pending.last_change = now;
        }
        if now.duration_since(pending.last_change) >= await_write_finish.stability_threshold {
            let event = pending.event;
            self.pending_writes.remove(&path);
            self.deliver_event(match event {
                WriteEvent::Add => WatchEvent::Add(path),
                WriteEvent::Change => WatchEvent::Change(path),
            });
        } else {
            pending.previous_size = Some(stats.len());
            self.timers.push((
                now + await_write_finish.poll_interval.max(MIN_INTERVAL),
                Timer::AwaitWrite(path, generation),
            ));
        }
    }

    fn fire_due_timers(&mut self) {
        let now = Instant::now();
        let mut due = Vec::new();
        let mut index = 0;
        while index < self.timers.len() {
            if self.timers[index].0 <= now {
                due.push(self.timers.swap_remove(index));
            } else {
                index += 1;
            }
        }
        due.sort_by_key(|(deadline, _)| *deadline);
        for (_, timer) in due {
            if self.is_closed() {
                return;
            }
            match timer {
                // Each `unlink`'s timeout flushes every pending one
                // (`index.js:465-473`).
                Timer::FlushUnlinks => {
                    for path in std::mem::take(&mut self.pending_unlinks) {
                        self.deliver_event(WatchEvent::Unlink(path));
                    }
                }
                Timer::AwaitWrite(path, generation) => self.await_write_poll(path, generation),
                Timer::Poll(path, generation) => self.poll(path, generation),
            }
        }
    }

    /// Maps to: `_handleError(error)` (`index.js:528-537`): a missing path
    /// is not an error, and permission errors are not when
    /// `ignorePermissionErrors`.
    fn handle_error(&self, error: &std::io::Error) {
        match error.kind() {
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => {}
            std::io::ErrorKind::PermissionDenied if self.opts.ignore_permission_errors => {}
            _ => self.deliver_event(WatchEvent::Error(error.to_string())),
        }
    }

    fn notify_error(&self, error: notify::Error) {
        match &error.kind {
            notify::ErrorKind::Io(io) => self.handle_error(io),
            notify::ErrorKind::PathNotFound | notify::ErrorKind::WatchNotFound => {}
            _ => self.deliver_event(WatchEvent::Error(error.to_string())),
        }
    }
}

/// Maps to: readdirp's `_getEntryType(entry)` (`readdirp/esm/index.js:177-211`):
/// a symlink is what it resolves to, and one into its own ancestor is
/// readdirp's recursive error, a normal-flow one.
fn entry_type(path: &Path, lstat: &Metadata) -> std::io::Result<EntryType> {
    if lstat.is_file() {
        return Ok(EntryType::File);
    }
    if lstat.is_dir() {
        return Ok(EntryType::Directory);
    }
    if !lstat.file_type().is_symlink() {
        return Ok(EntryType::Other);
    }
    let resolved =
        realpath(path).and_then(|real| std::fs::symlink_metadata(&real).map(|stats| (real, stats)));
    match resolved {
        Ok((_, stats)) if stats.is_file() => Ok(EntryType::File),
        Ok((real, stats)) if stats.is_dir() => {
            if path != real && path.starts_with(&real) {
                Ok(EntryType::Other)
            } else {
                Ok(EntryType::Directory)
            }
        }
        Ok(_) => Ok(EntryType::Other),
        Err(error) if is_normal_flow_error(&error) => Ok(EntryType::Other),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    //! The carrier against chokidar 4.0.3, in temp directories of their own.
    //! Every wait is for an event, or for the stream's end, bounded by
    //! [`WAIT`]; "not reported" is read off a later event that is.
    use super::*;
    use crate::utils::test_env::{EnvVarGuard, ProcessCwd, TEST_ENV_LOCK};
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, RecvTimeoutError};

    const WAIT: Duration = Duration::from_secs(10);
    /// Time for the watcher to finish the step a change started, its OS
    /// watch commit included, before the next change. A pause between
    /// actions; no test decides on it.
    const PAUSE: Duration = Duration::from_millis(300);

    fn pause() {
        std::thread::sleep(PAUSE);
    }

    /// A temp directory of its own, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("cometix-chokidar-{name}-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write(path: &Path, content: &str) {
        std::fs::write(path, content).unwrap();
    }

    /// The path the caller would give for `path`: on macOS the form through
    /// the `/var` (or `/tmp`) symlink, whose real path is under `/private`.
    fn given_form(path: &Path) -> PathBuf {
        #[cfg(target_os = "macos")]
        {
            let canonical = std::fs::canonicalize(path).unwrap();
            match canonical.strip_prefix("/private") {
                Ok(rest) => Path::new("/").join(rest),
                Err(_) => canonical,
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            path.to_path_buf()
        }
    }

    fn start(paths: Vec<PathBuf>, options: WatchOptions) -> (FsWatcher, Receiver<WatchEvent>) {
        let (sender, receiver) = mpsc::channel();
        let sender = Mutex::new(sender);
        let watcher = watch(paths, options, move |event| {
            let _ = sender.lock().unwrap().send(event);
        });
        (watcher, receiver)
    }

    /// Every event until `done` holds of those seen.
    fn until(rx: &Receiver<WatchEvent>, done: impl Fn(&[WatchEvent]) -> bool) -> Vec<WatchEvent> {
        let deadline = Instant::now() + WAIT;
        let mut seen = Vec::new();
        while !done(&seen) {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(event) => seen.push(event),
                Err(error) => panic!("{error:?} before the awaited event; saw {seen:#?}"),
            }
        }
        seen
    }

    /// Every event up to and including `event`.
    fn until_event(rx: &Receiver<WatchEvent>, event: WatchEvent) -> Vec<WatchEvent> {
        until(rx, |seen| seen.last() == Some(&event))
    }

    /// Every event until each of `events` has come.
    fn until_all(rx: &Receiver<WatchEvent>, events: &[WatchEvent]) -> Vec<WatchEvent> {
        until(rx, |seen| events.iter().all(|event| seen.contains(event)))
    }

    /// The events before `ready`.
    fn ready(rx: &Receiver<WatchEvent>) -> Vec<WatchEvent> {
        let mut seen = until_event(rx, WatchEvent::Ready);
        seen.pop();
        seen
    }

    /// Every event until the stream ends: the worker returned, dropping the
    /// handler and its sender, so its thread is gone.
    fn ended(rx: &Receiver<WatchEvent>) -> Vec<WatchEvent> {
        let deadline = Instant::now() + WAIT;
        let mut seen = Vec::new();
        loop {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(event) => seen.push(event),
                Err(RecvTimeoutError::Disconnected) => return seen,
                Err(RecvTimeoutError::Timeout) => {
                    panic!("the watcher's thread still runs; saw {seen:#?}")
                }
            }
        }
    }

    /// What has come so far, without waiting.
    fn pending(rx: &Receiver<WatchEvent>) -> Vec<WatchEvent> {
        rx.try_iter().collect()
    }

    fn event_path(event: &WatchEvent) -> Option<&Path> {
        match event {
            WatchEvent::Add(path)
            | WatchEvent::AddDir(path)
            | WatchEvent::Change(path)
            | WatchEvent::Unlink(path)
            | WatchEvent::UnlinkDir(path) => Some(path),
            WatchEvent::Error(_) | WatchEvent::Ready => None,
        }
    }

    fn mentions(events: &[WatchEvent], path: &Path) -> bool {
        events.iter().any(|event| event_path(event) == Some(path))
    }

    fn sorted(events: &[WatchEvent]) -> Vec<String> {
        let mut events: Vec<String> = events.iter().map(|event| format!("{event:?}")).collect();
        events.sort();
        events
    }

    fn ignoring_initial() -> WatchOptions {
        WatchOptions {
            ignore_initial: true,
            ..WatchOptions::default()
        }
    }

    /// Returns once the OS has handed out every change made under `root`
    /// so far: a later file's event has reached a watcher of its own. On
    /// macOS a stream started right after a write can still be handed that
    /// write (FSEvents numbers events as it processes them), which a test
    /// would read as a change it did not make.
    fn settle(root: &Path) {
        let (_watcher, rx) = start(vec![root.to_path_buf()], ignoring_initial());
        ready(&rx);
        let flush = root.join(format!(".settle-{}", uuid::Uuid::new_v4()));
        write(&flush, "f");
        until_event(&rx, WatchEvent::Add(flush));
    }

    // ---------------------------------------------------------------- FW-2

    /// chokidar `handler.js:528-553`, `:337-399`, `index.js:445-523`:
    /// without `ignoreInitial` the initial read reports the root and what is
    /// under it, before `ready`; paths keep the form the caller gave, which
    /// on macOS is `/var/…`, whose real path is `/private/var/…`.
    #[test]
    fn the_initial_read_reports_what_is_there_in_the_given_form_like_chokidar() {
        let scratch = Scratch::new("initial");
        write(&scratch.0.join("a.txt"), "a");
        std::fs::create_dir(scratch.0.join("old")).unwrap();
        write(&scratch.0.join("old/inner.txt"), "i");
        let root = given_form(&scratch.0);
        #[cfg(target_os = "macos")]
        assert_ne!(
            std::fs::canonicalize(&root).unwrap(),
            root,
            "the root is given in a form that is not its real path"
        );

        let (_watcher, rx) = start(vec![root.clone()], WatchOptions::default());
        let initial = ready(&rx);

        assert_eq!(
            sorted(&initial),
            sorted(&[
                WatchEvent::AddDir(root.clone()),
                WatchEvent::Add(root.join("a.txt")),
                WatchEvent::AddDir(root.join("old")),
                WatchEvent::Add(root.join("old/inner.txt")),
            ])
        );
    }

    /// chokidar `handler.js:447-516` (a directory's read), `:349-385` (a
    /// file's listener), `index.js:462-478` (`atomic` holds an `unlink` back
    /// 100 ms) and `:685-740` (`_remove`): a created file is `add`, a
    /// rewrite `change`, a removal `unlink` no sooner than 100 ms after it, a
    /// created directory `addDir`, and a removed directory `unlinkDir` with
    /// an `unlink` for the file it held; every path in the caller's form.
    #[test]
    fn creation_change_removal_and_directories_are_reported_like_chokidar() {
        let scratch = Scratch::new("live");
        std::fs::create_dir(scratch.0.join("old")).unwrap();
        write(&scratch.0.join("old/inner.txt"), "i");
        let root = given_form(&scratch.0);
        let (_watcher, rx) = start(vec![root.clone()], ignoring_initial());
        assert_eq!(ready(&rx), Vec::<WatchEvent>::new());

        let file = root.join("new.txt");
        write(&file, "1");
        let mut seen = until_event(&rx, WatchEvent::Add(file.clone()));
        pause();
        seen.extend(pending(&rx));
        write(&file, "two");
        seen.extend(until_event(&rx, WatchEvent::Change(file.clone())));
        pause();
        seen.extend(pending(&rx));

        let removed_at = Instant::now();
        std::fs::remove_file(&file).unwrap();
        seen.extend(until_event(&rx, WatchEvent::Unlink(file.clone())));
        assert!(
            removed_at.elapsed() >= ATOMIC_WINDOW,
            "atomic holds an unlink back {ATOMIC_WINDOW:?}"
        );

        let made = root.join("made");
        std::fs::create_dir(&made).unwrap();
        seen.extend(until_event(&rx, WatchEvent::AddDir(made)));
        pause();
        seen.extend(pending(&rx));

        std::fs::remove_dir_all(root.join("old")).unwrap();
        seen.extend(until_all(
            &rx,
            &[
                WatchEvent::Unlink(root.join("old/inner.txt")),
                WatchEvent::UnlinkDir(root.join("old")),
            ],
        ));

        assert!(
            seen.iter()
                .filter_map(event_path)
                .all(|path| path.starts_with(&root)),
            "every path in the given form: {seen:#?}"
        );
    }

    /// chokidar `index.js:685-740`: `_remove` of a directory removes what it
    /// tracked inside first, so with `atomic` off a removed directory's file
    /// is reported before the directory. (With `atomic` on, `_emit` holds the
    /// `unlink` back 100 ms and the `unlinkDir` goes out first.)
    #[test]
    fn a_removed_directory_reports_its_file_first_without_atomic_like_chokidar() {
        let scratch = Scratch::new("remove-dir");
        let root = scratch.0.clone();
        std::fs::create_dir(root.join("old")).unwrap();
        write(&root.join("old/inner.txt"), "i");
        let (_watcher, rx) = start(
            vec![root.clone()],
            WatchOptions {
                ignore_initial: true,
                atomic: false,
                ..WatchOptions::default()
            },
        );
        ready(&rx);

        std::fs::remove_dir_all(root.join("old")).unwrap();
        let seen = until_event(&rx, WatchEvent::UnlinkDir(root.join("old")));

        assert!(
            seen.contains(&WatchEvent::Unlink(root.join("old/inner.txt"))),
            "the file's unlink comes before the directory's: {seen:#?}"
        );
    }

    // ---------------------------------------------------------------- FW-3

    /// chokidar `index.js:462-478`: an `add` of a path whose `unlink` is
    /// still held back becomes a `change`, and the `unlink` is dropped.
    #[test]
    fn an_unlink_then_add_within_the_atomic_window_is_one_change_like_chokidar() {
        let scratch = Scratch::new("atomic");
        let root = scratch.0.clone();
        let file = root.join("f.txt");
        write(&file, "first");
        let (_watcher, rx) = start(vec![root.clone()], ignoring_initial());
        ready(&rx);

        std::fs::remove_file(&file).unwrap();
        write(&file, "replaced");
        let mut seen = until_event(&rx, WatchEvent::Change(file.clone()));
        // Past the atomic window, an unlink still held back would be out.
        pause();
        let sentinel = root.join("s.txt");
        write(&sentinel, "s");
        seen.extend(until_event(&rx, WatchEvent::Add(sentinel)));

        let about_file: Vec<&WatchEvent> = seen
            .iter()
            .filter(|event| event_path(event) == Some(file.as_path()))
            .collect();
        assert_eq!(about_file, [&WatchEvent::Change(file.clone())]);
    }

    /// chokidar `index.js:15` (`DOT_RE`) and `:633-645`: with `atomic`,
    /// editors' swap and backup files are ignored, found by the initial read
    /// or created later.
    #[test]
    fn editor_swap_and_backup_files_are_ignored_like_chokidar() {
        let scratch = Scratch::new("swap");
        let root = scratch.0.clone();
        write(&root.join(".x.swp"), "s");
        write(&root.join("x~"), "b");
        write(&root.join("keep.txt"), "k");
        let (_watcher, rx) = start(vec![root.clone()], WatchOptions::default());
        let initial = ready(&rx);
        assert_eq!(
            sorted(&initial),
            sorted(&[
                WatchEvent::AddDir(root.clone()),
                WatchEvent::Add(root.join("keep.txt")),
            ])
        );

        write(&root.join(".y.swp"), "s");
        write(&root.join("y~"), "b");
        pause();
        let sentinel = root.join("s.txt");
        write(&sentinel, "s");
        let seen = until_event(&rx, WatchEvent::Add(sentinel));
        for ignored in [".x.swp", "x~", ".y.swp", "y~"] {
            assert!(
                !mentions(&seen, &root.join(ignored)),
                "{ignored}: {seen:#?}"
            );
        }
    }

    /// chokidar `index.js:245`, `:254-257`: `atomic` is `true` by default
    /// whether or not polling is on, `CHOKIDAR_USEPOLLING` included — the
    /// defaults object sets it before the options spread over it.
    #[test]
    fn atomic_defaults_on_even_when_polling_like_chokidar() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _interval = EnvVarGuard::unset("CHOKIDAR_INTERVAL");
        {
            let _poll = EnvVarGuard::unset("CHOKIDAR_USEPOLLING");
            assert!(WatchOptions::default().atomic);
            let opts = Opts::resolve(WatchOptions {
                use_polling: true,
                ..WatchOptions::default()
            });
            assert!(opts.use_polling);
            assert!(opts.atomic);
        }
        let _poll = EnvVarGuard::set("CHOKIDAR_USEPOLLING", "1");
        let opts = Opts::resolve(WatchOptions::default());
        assert!(opts.use_polling);
        assert!(opts.atomic);
    }

    // ---------------------------------------------------------------- FW-4

    fn awaiting_writes(stability_threshold: Duration, poll_interval: Duration) -> WatchOptions {
        WatchOptions {
            ignore_initial: true,
            await_write_finish: Some(AwaitWriteFinish {
                stability_threshold,
                poll_interval,
            }),
            ..WatchOptions::default()
        }
    }

    /// chokidar `index.js:584-630`: a file written in pieces is reported
    /// once, after its size has held for `stabilityThreshold`.
    #[test]
    fn await_write_finish_reports_a_growing_file_once_it_settles_like_chokidar() {
        use std::io::Write as _;

        // Far above the 50 ms between pieces: the size also holds while the
        // writing or the watching thread is stalled, and chokidar reports a
        // stall as long as the threshold too.
        let threshold = Duration::from_secs(1);
        let scratch = Scratch::new("await-write");
        let root = scratch.0.clone();
        let (_watcher, rx) = start(
            vec![root.clone()],
            awaiting_writes(threshold, Duration::from_millis(50)),
        );
        ready(&rx);

        let file = root.join("grow.txt");
        let mut handle = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)
            .unwrap();
        // About 300 ms of writing, a piece every 50 ms.
        let mut last_write = Instant::now();
        for piece in 0..7 {
            if piece > 0 {
                std::thread::sleep(Duration::from_millis(50));
            }
            last_write = Instant::now();
            handle.write_all(b"piece\n").unwrap();
            handle.flush().unwrap();
        }
        drop(handle);

        let mut seen = until_event(&rx, WatchEvent::Add(file.clone()));
        assert!(
            last_write.elapsed() >= threshold,
            "reported only once the size held for the threshold"
        );
        let sentinel = root.join("s.txt");
        write(&sentinel, "s");
        seen.extend(until_event(&rx, WatchEvent::Add(sentinel)));

        let about_file: Vec<&WatchEvent> = seen
            .iter()
            .filter(|event| event_path(event) == Some(file.as_path()))
            .collect();
        assert_eq!(about_file, [&WatchEvent::Add(file.clone())]);
    }

    /// chokidar `index.js:719-726`: a file removed before its write settled
    /// is reported neither as `add` nor as `unlink`.
    #[test]
    fn a_file_removed_before_its_write_settles_is_never_reported_like_chokidar() {
        let scratch = Scratch::new("await-removed");
        let root = scratch.0.clone();
        let (_watcher, rx) = start(
            vec![root.clone()],
            awaiting_writes(Duration::from_millis(200), Duration::from_millis(50)),
        );
        ready(&rx);

        let file = root.join("brief.txt");
        write(&file, "short-lived");
        // The creation is seen; its write has not settled (200 ms).
        std::thread::sleep(Duration::from_millis(60));
        std::fs::remove_file(&file).unwrap();
        // Past the atomic window, an unlink would be out.
        pause();
        let sentinel = root.join("s.txt");
        write(&sentinel, "s");
        let seen = until_event(&rx, WatchEvent::Add(sentinel));

        assert!(!mentions(&seen, &file), "{seen:#?}");
    }

    /// chokidar `index.js:482`: `awaitWriteFinish` only holds events after
    /// `ready`, so the initial read reports at once; and under `ignoreInitial`
    /// a file that was there is not reported later either.
    #[test]
    fn the_initial_read_does_not_await_write_finish_like_chokidar() {
        let scratch = Scratch::new("await-initial");
        let root = scratch.0.clone();
        let there = root.join("there.txt");
        write(&there, "t");

        let (watcher, rx) = start(
            vec![root.clone()],
            WatchOptions {
                ignore_initial: false,
                ..awaiting_writes(Duration::from_secs(60), Duration::from_millis(100))
            },
        );
        // A held add would come 60 s later, after `ready`.
        assert!(ready(&rx).contains(&WatchEvent::Add(there.clone())));
        drop(watcher);
        settle(&root);

        let (_watcher, rx) = start(
            vec![root.clone()],
            awaiting_writes(Duration::from_millis(200), Duration::from_millis(50)),
        );
        assert_eq!(ready(&rx), Vec::<WatchEvent>::new());
        let sentinel = root.join("s.txt");
        write(&sentinel, "s");
        let seen = until_event(&rx, WatchEvent::Add(sentinel));
        assert!(!mentions(&seen, &there), "{seen:#?}");
    }

    // ---------------------------------------------------------------- FW-5

    /// chokidar `index.js:342-353`: a path that is not there is watched for
    /// from its parent under its own name, and reported as `add` when it
    /// appears, `ignoreInitial` or not.
    #[test]
    fn a_missing_file_is_found_from_its_parent_even_with_ignore_initial_like_chokidar() {
        let scratch = Scratch::new("missing-file");
        let target = scratch.0.join("settings.json");
        let (_watcher, rx) = start(vec![target.clone()], ignoring_initial());
        assert_eq!(ready(&rx), Vec::<WatchEvent>::new());

        write(&target, "{}");
        until_event(&rx, WatchEvent::Add(target));
    }

    /// chokidar `index.js:342-353`: past a missing parent, the nearest
    /// existing ancestor is watched for the ORIGINAL basename, so the file
    /// created where it was asked for is not found, and one of that name in
    /// the ancestor is.
    #[test]
    fn a_missing_parent_carries_the_original_basename_up_like_chokidar() {
        let scratch = Scratch::new("missing-parent");
        let root = scratch.0.clone();
        let target = root.join("a/b.json");
        let (_watcher, rx) = start(vec![target.clone()], ignoring_initial());
        assert_eq!(ready(&rx), Vec::<WatchEvent>::new());

        std::fs::create_dir(root.join("a")).unwrap();
        write(&target, "{}");
        pause();
        let found = root.join("b.json");
        write(&found, "{}");
        let seen = until_event(&rx, WatchEvent::Add(found));

        assert!(!mentions(&seen, &target), "{seen:#?}");
        assert!(!mentions(&seen, &root.join("a")), "{seen:#?}");
    }

    // ---------------------------------------------------------------- FW-6

    /// chokidar `index.js:694-697`: the one watched file, once removed, is
    /// watched for its return: `unlink`, then `add` when it is back.
    #[test]
    fn a_lone_watched_file_is_watched_for_its_return_like_chokidar() {
        let scratch = Scratch::new("lone-file");
        let file = scratch.0.join("f.txt");
        write(&file, "1");
        let (_watcher, rx) = start(vec![file.clone()], ignoring_initial());
        ready(&rx);

        std::fs::remove_file(&file).unwrap();
        let mut seen = until_event(&rx, WatchEvent::Unlink(file.clone()));
        write(&file, "back");
        seen.extend(until_event(&rx, WatchEvent::Add(file.clone())));

        assert_eq!(
            seen,
            [
                WatchEvent::Unlink(file.clone()),
                WatchEvent::Add(file.clone())
            ]
        );
    }

    /// chokidar `index.js:694-697`: the return watch is only for a lone
    /// file (`_watched.size === 1`); of two files in different directories,
    /// one removed and created again is reported as `unlink` only.
    #[test]
    fn of_two_watched_files_a_removed_one_is_not_watched_for_its_return_like_chokidar() {
        let scratch = Scratch::new("two-files");
        let root = scratch.0.clone();
        std::fs::create_dir(root.join("d1")).unwrap();
        std::fs::create_dir(root.join("d2")).unwrap();
        let first = root.join("d1/f1.txt");
        let second = root.join("d2/f2.txt");
        write(&first, "1");
        write(&second, "2");
        let (_watcher, rx) = start(vec![first.clone(), second.clone()], ignoring_initial());
        ready(&rx);

        std::fs::remove_file(&first).unwrap();
        let mut seen = until_event(&rx, WatchEvent::Unlink(first.clone()));
        write(&first, "back");
        pause();
        write(&second, "changed");
        seen.extend(until_event(&rx, WatchEvent::Change(second.clone())));

        assert!(!seen.contains(&WatchEvent::Add(first.clone())), "{seen:#?}");
    }

    // ---------------------------------------------------------------- FW-7

    /// chokidar `handler.js:450-452`, `:497`, `:512-513`: two missing paths
    /// in one directory are watched for by two listeners on it, whose reads
    /// the readdir throttle merges into the first caller's — so only the
    /// first is ever found.
    #[test]
    fn of_two_missing_targets_in_one_directory_only_the_first_is_found_like_chokidar() {
        let scratch = Scratch::new("two-missing");
        let root = scratch.0.clone();
        let envrc = root.join(".envrc");
        let env = root.join(".env");
        let (_watcher, rx) = start(vec![envrc.clone(), env.clone()], ignoring_initial());
        assert_eq!(ready(&rx), Vec::<WatchEvent>::new());

        write(&env, "A=1");
        pause();
        write(&envrc, "use nix");
        let seen = until_event(&rx, WatchEvent::Add(envrc));

        assert!(!mentions(&seen, &env), "{seen:#?}");
    }

    // ---------------------------------------------------------------- FW-8

    /// chokidar `handler.js:528-553`: at `depth: 0` a watched directory's
    /// children are read, a child directory's are not.
    #[test]
    fn depth_zero_reads_no_grandchildren_like_chokidar() {
        let scratch = Scratch::new("depth");
        let root = scratch.0.clone();
        write(&root.join("a.txt"), "a");
        std::fs::create_dir(root.join("sub")).unwrap();
        write(&root.join("sub/g.txt"), "g");
        let (_watcher, rx) = start(
            vec![root.clone()],
            WatchOptions {
                depth: Some(0),
                ..WatchOptions::default()
            },
        );
        let initial = ready(&rx);
        assert_eq!(
            sorted(&initial),
            sorted(&[
                WatchEvent::AddDir(root.clone()),
                WatchEvent::Add(root.join("a.txt")),
                WatchEvent::AddDir(root.join("sub")),
            ])
        );

        write(&root.join("sub/h.txt"), "h");
        pause();
        let sentinel = root.join("s.txt");
        write(&sentinel, "s");
        let seen = until_event(&rx, WatchEvent::Add(sentinel));
        assert!(!mentions(&seen, &root.join("sub/h.txt")), "{seen:#?}");
    }

    /// chokidar `handler.js:564-583` (`_addToNodeFs` asks `ignored` before
    /// it has stats, then with them) and `index.js:198-208` (readdirp's
    /// entries are filtered with their `lstat`): an entry that is a symlink
    /// comes to `ignored` as a symlink, which a filter like the settings
    /// detector's — neither a file nor a directory — leaves out.
    #[cfg(unix)]
    #[test]
    fn ignored_is_asked_without_then_with_stats_and_gets_a_links_lstat_like_chokidar() {
        let scratch = Scratch::new("ignored");
        let root = scratch.0.clone();
        write(&root.join("real.txt"), "r");
        std::os::unix::fs::symlink("real.txt", root.join("link")).unwrap();
        let asked: Arc<Mutex<Vec<(PathBuf, Option<bool>)>>> = Arc::default();
        let recorder = asked.clone();
        let ignored: Ignored = Arc::new(move |path, stats| {
            recorder.lock().unwrap().push((
                path.to_path_buf(),
                stats.map(|stats| stats.file_type().is_symlink()),
            ));
            stats.is_some_and(|stats| !stats.is_file() && !stats.is_dir())
        });
        let (_watcher, rx) = start(
            vec![root.clone()],
            WatchOptions {
                ignored: Some(ignored),
                ..WatchOptions::default()
            },
        );
        let initial = ready(&rx);

        assert!(initial.contains(&WatchEvent::Add(root.join("real.txt"))));
        assert!(!mentions(&initial, &root.join("link")), "{initial:#?}");
        let asked = asked.lock().unwrap();
        let calls = |path: &Path| -> Vec<Option<bool>> {
            asked
                .iter()
                .filter(|(asked_for, _)| asked_for == path)
                .map(|(_, stats)| *stats)
                .collect()
        };
        let root_calls = calls(&root);
        assert_eq!(root_calls.first(), Some(&None), "{asked:#?}");
        assert!(root_calls[1..].contains(&Some(false)), "{asked:#?}");
        assert_eq!(
            calls(&root.join("link")).first(),
            Some(&Some(true)),
            "the read hands over the link's lstat: {asked:#?}"
        );
    }

    /// chokidar `index.js:673-678` (`_hasReadPermissions`) through readdirp's
    /// file filter (`:198-205`): a file its owner cannot read is left out,
    /// unless `ignorePermissionErrors`.
    #[cfg(unix)]
    #[test]
    fn an_owner_unreadable_file_is_left_out_unless_permission_errors_are_ignored_like_chokidar() {
        use std::os::unix::fs::PermissionsExt as _;

        let scratch = Scratch::new("permissions");
        let root = scratch.0.clone();
        let secret = root.join("secret");
        write(&root.join("ok.txt"), "o");
        write(&secret, "s");
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o200)).unwrap();

        for ignore_permission_errors in [false, true] {
            let (watcher, rx) = start(
                vec![root.clone()],
                WatchOptions {
                    ignore_permission_errors,
                    ..WatchOptions::default()
                },
            );
            let initial = ready(&rx);
            drop(watcher);

            assert!(initial.contains(&WatchEvent::Add(root.join("ok.txt"))));
            assert_eq!(
                initial.contains(&WatchEvent::Add(secret.clone())),
                ignore_permission_errors,
                "ignorePermissionErrors: {ignore_permission_errors}: {initial:#?}"
            );
        }
    }

    // ---------------------------------------------------------------- FW-9

    /// chokidar `handler.js:126` and `:577`: a file root is watched with
    /// Node's `fs.watch`, which follows a symlink to its target's inode
    /// outside Windows: rewriting the target in place is a `change`;
    /// pointing the link elsewhere or removing it is not reported.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_symlinked_file_root_follows_its_target_like_node_fs_watch() {
        let scratch = Scratch::new("symlinked-file");
        let root = scratch.0.clone();
        for dir in ["a", "b", "c"] {
            std::fs::create_dir(root.join(dir)).unwrap();
        }
        write(&root.join("a/target.txt"), "t");
        write(&root.join("a/other.txt"), "o");
        let link = root.join("b/link.txt");
        std::os::unix::fs::symlink("../a/target.txt", &link).unwrap();
        // A file in a directory of its own, to report something afterwards.
        let sentinel = root.join("c/s.txt");
        write(&sentinel, "s");
        let (_watcher, rx) = start(vec![link.clone(), sentinel.clone()], ignoring_initial());
        ready(&rx);

        write(&root.join("a/target.txt"), "edited in place");
        until_event(&rx, WatchEvent::Change(link.clone()));
        pause();
        pending(&rx);

        let staged = root.join("b/link.tmp");
        std::os::unix::fs::symlink("../a/other.txt", &staged).unwrap();
        std::fs::rename(&staged, &link).unwrap();
        pause();
        write(&sentinel, "one");
        let seen = until_event(&rx, WatchEvent::Change(sentinel.clone()));
        assert!(!mentions(&seen, &link), "re-pointed: {seen:#?}");

        pause();
        let mut seen = pending(&rx);
        std::fs::remove_file(&link).unwrap();
        pause();
        write(&sentinel, "two two");
        seen.extend(until_event(&rx, WatchEvent::Change(sentinel.clone())));
        assert!(!mentions(&seen, &link), "removed: {seen:#?}");
    }

    // ---------------------------------------------------------------- FW-10

    /// readdirp `index.js:22` (`NORMAL_FLOW_ERRORS`), `:169-176`, and
    /// chokidar `handler.js:489-515`: an entry whose realpath fails with
    /// `ENOTDIR` destroys its directory's read, which then never ends — the
    /// directory gets no watch, so a file created in it is not reported, and
    /// `ready` never comes, so `awaitWriteFinish`, which waits only after
    /// `ready`, holds nothing back.
    #[cfg(unix)]
    #[test]
    fn a_read_a_stream_error_ends_leaves_its_directory_unwatched_and_ready_unsent_like_chokidar() {
        let scratch = Scratch::new("destroyed-read");
        let root = scratch.0.clone();
        write(&root.join("f.txt"), "f");
        std::fs::create_dir(root.join("dir")).unwrap();
        // A path through a file: its realpath fails with ENOTDIR.
        std::os::unix::fs::symlink(root.join("f.txt").join("x"), root.join("dir/bad")).unwrap();
        let (_watcher, rx) = start(
            vec![root.clone()],
            WatchOptions {
                ignore_initial: false,
                ..awaiting_writes(Duration::from_secs(60), Duration::from_millis(100))
            },
        );
        let mut seen = until_all(
            &rx,
            &[
                WatchEvent::AddDir(root.join("dir")),
                WatchEvent::Add(root.join("f.txt")),
            ],
        );
        pause();
        seen.extend(pending(&rx));

        let unwatched = root.join("dir/new.txt");
        write(&unwatched, "n");
        pause();
        let sentinel = root.join("s.txt");
        write(&sentinel, "s");
        // A held add would come 60 s later, past `WAIT`.
        seen.extend(until_event(&rx, WatchEvent::Add(sentinel)));

        assert!(!seen.contains(&WatchEvent::Ready), "{seen:#?}");
        assert!(!mentions(&seen, &unwatched), "{seen:#?}");
    }

    // ---------------------------------------------------------------- FW-11

    /// chokidar `index.js:389-418`: after `close()` no listener is called,
    /// and the watcher's thread ends.
    #[test]
    fn close_stops_every_handler_call_and_ends_the_thread_like_chokidar() {
        let scratch = Scratch::new("close");
        let root = scratch.0.clone();
        let (watcher, rx) = start(vec![root.clone()], ignoring_initial());
        ready(&rx);

        watcher.close();
        write(&root.join("after.txt"), "a");
        assert_eq!(ended(&rx), Vec::<WatchEvent>::new());
    }

    /// Dropping the watcher is `close()`.
    #[test]
    fn dropping_the_watcher_closes_it() {
        let scratch = Scratch::new("drop");
        let root = scratch.0.clone();
        let (watcher, rx) = start(vec![root.clone()], ignoring_initial());
        ready(&rx);

        drop(watcher);
        write(&root.join("after.txt"), "a");
        assert_eq!(ended(&rx), Vec::<WatchEvent>::new());
    }

    /// `close()` from the handler, on the worker's own thread, or dropping
    /// the watcher there, returns at once and ends the stream; nothing after
    /// it is reported.
    #[test]
    fn close_from_inside_the_handler_does_not_deadlock() {
        for drop_it in [false, true] {
            let scratch = Scratch::new("close-in-handler");
            let root = scratch.0.clone();
            let slot: Arc<Mutex<Option<FsWatcher>>> = Arc::default();
            let in_handler = slot.clone();
            let (sender, rx) = mpsc::channel();
            let sender = Mutex::new(sender);
            let watcher = watch(vec![root.clone()], ignoring_initial(), move |event| {
                let added = matches!(event, WatchEvent::Add(_));
                let _ = sender.lock().unwrap().send(event);
                if added {
                    let mut slot = in_handler.lock().unwrap();
                    if drop_it {
                        drop(slot.take());
                    } else if let Some(watcher) = slot.as_ref() {
                        watcher.close();
                    }
                }
            });
            *slot.lock().unwrap() = Some(watcher);
            ready(&rx);

            let first = root.join("first.txt");
            write(&first, "1");
            until_event(&rx, WatchEvent::Add(first));
            let second = root.join("second.txt");
            write(&second, "2");
            let rest = ended(&rx);

            assert!(!mentions(&rest, &second), "drop: {drop_it}: {rest:#?}");
            drop(slot);
        }
    }

    /// `close()` does not wait for a handler call under way: closing while
    /// holding a lock that call is waiting for returns.
    #[test]
    fn close_while_the_handler_waits_on_a_lock_the_closer_holds_does_not_deadlock() {
        let scratch = Scratch::new("close-under-lock");
        let root = scratch.0.clone();
        let gate: Arc<Mutex<()>> = Arc::default();
        let in_handler = gate.clone();
        let (entered, entered_rx) = mpsc::channel::<()>();
        let entered = Mutex::new(entered);
        let (sender, rx) = mpsc::channel();
        let sender = Mutex::new(sender);
        let watcher = watch(vec![root.clone()], ignoring_initial(), move |event| {
            if matches!(event, WatchEvent::Add(_)) {
                let _ = entered.lock().unwrap().send(());
                let _waited = in_handler.lock().unwrap();
            }
            let _ = sender.lock().unwrap().send(event);
        });
        ready(&rx);

        let held = gate.lock().unwrap();
        write(&root.join("f.txt"), "f");
        entered_rx
            .recv_timeout(WAIT)
            .expect("the handler is under way, waiting on the lock");
        watcher.close();
        drop(held);
        ended(&rx);
    }

    // ---------------------------------------------------------------- FW-12

    /// chokidar `index.js:258-272` and `handler.js:235-290`:
    /// `CHOKIDAR_USEPOLLING=1` turns polling on for every watcher, which
    /// reports creation, change and removal as the OS watch does.
    #[test]
    fn chokidar_usepolling_reports_creation_change_and_removal_like_chokidar() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _poll = EnvVarGuard::set("CHOKIDAR_USEPOLLING", "1");
        let _interval = EnvVarGuard::unset("CHOKIDAR_INTERVAL");
        let scratch = Scratch::new("polling");
        let root = scratch.0.clone();
        let (_watcher, rx) = start(vec![root.clone()], ignoring_initial());
        ready(&rx);
        // Each path's first poll is its baseline.
        pause();

        let file = root.join("f.txt");
        write(&file, "1");
        until_event(&rx, WatchEvent::Add(file.clone()));
        pause();
        write(&file, "twenty two");
        until_event(&rx, WatchEvent::Change(file.clone()));
        pause();
        std::fs::remove_file(&file).unwrap();
        until_event(&rx, WatchEvent::Unlink(file));
        let dir = root.join("d");
        std::fs::create_dir(&dir).unwrap();
        until_event(&rx, WatchEvent::AddDir(dir));
    }

    /// A worker that is never run, for its polling bookkeeping.
    fn idle_worker(opts: Opts) -> Worker {
        let (sender, receiver) = mpsc::channel();
        Worker::new(
            opts,
            Arc::new(|_: WatchEvent| {}),
            sender,
            receiver,
            Arc::new(AtomicBool::new(false)),
        )
    }

    /// chokidar `handler.js:235-290` with `index.js:241`, `:268-272`: a
    /// binary file is polled every `binaryInterval` (300 ms), any other
    /// every `interval`; `CHOKIDAR_INTERVAL=0` is taken, and the poll still
    /// waits libuv's and Node's 1 ms floor rather than spinning.
    #[test]
    fn poll_intervals_have_a_floor_and_binary_files_take_their_own_like_chokidar() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let _poll = EnvVarGuard::unset("CHOKIDAR_USEPOLLING");
        let scratch = Scratch::new("poll-intervals");
        let text = scratch.0.join("x.txt");
        let image = scratch.0.join("x.png");
        write(&text, "t");
        write(&image, "i");
        let polled = |opts: Opts| -> (Duration, Duration) {
            let mut worker = idle_worker(opts);
            for path in [&text, &image] {
                let previous = std::fs::metadata(path).unwrap();
                worker.watch_with_node_fs(
                    path,
                    Listener::File {
                        file: path.clone(),
                        previous,
                    },
                );
            }
            (worker.polls[&text].interval, worker.polls[&image].interval)
        };
        let polling = || WatchOptions {
            use_polling: true,
            ..WatchOptions::default()
        };

        {
            let _interval = EnvVarGuard::unset("CHOKIDAR_INTERVAL");
            assert_eq!(
                polled(Opts::resolve(polling())),
                (Duration::from_millis(100), BINARY_INTERVAL)
            );
        }
        let _interval = EnvVarGuard::set("CHOKIDAR_INTERVAL", "0");
        let opts = Opts::resolve(polling());
        assert_eq!(opts.interval, Duration::ZERO);
        assert_eq!(polled(opts), (MIN_INTERVAL, BINARY_INTERVAL));
    }

    // ---------------------------------------------------------------- FW-14

    /// chokidar `index.js:83-108` (`unifyPaths`): a watched path is
    /// normalized, so its events name `<dir>/x` for `<dir>/sub/../x`.
    #[test]
    fn a_watched_path_is_normalized_like_chokidar() {
        let scratch = Scratch::new("normalize");
        let root = scratch.0.clone();
        std::fs::create_dir(root.join("sub")).unwrap();
        let file = root.join("x");
        write(&file, "1");
        let (_watcher, rx) = start(vec![root.join("sub/../x")], WatchOptions::default());
        assert_eq!(ready(&rx), [WatchEvent::Add(file.clone())]);

        write(&file, "two");
        until_event(&rx, WatchEvent::Change(file));
    }

    /// chokidar `index.js:83-108`: a relative path is watched as given, the
    /// process cwd resolving it: a rewrite is a `change` of `x`, and nothing
    /// mistakes it for a removal.
    #[test]
    fn a_relative_file_path_reports_changes_in_its_own_form_like_chokidar() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        let scratch = Scratch::new("relative");
        write(&scratch.0.join("x"), "1");
        let _cwd = ProcessCwd::set(&scratch.0);
        let relative = PathBuf::from("x");
        let (_watcher, rx) = start(vec![relative.clone()], ignoring_initial());
        ready(&rx);

        write(&relative, "two");
        let mut seen = until_event(&rx, WatchEvent::Change(relative.clone()));
        // Past the atomic window and the change throttle.
        pause();
        write(&relative, "three!");
        seen.extend(until_event(&rx, WatchEvent::Change(relative.clone())));

        assert!(
            !seen.contains(&WatchEvent::Unlink(relative.clone())),
            "{seen:#?}"
        );
    }

    /// chokidar `index.js:83-108` with Node's `fs.watch` per path: one
    /// directory given twice, once through a symlinked parent, reports to
    /// both forms.
    #[cfg(unix)]
    #[test]
    fn one_directory_given_in_two_forms_reports_to_both_like_chokidar() {
        let scratch = Scratch::new("two-forms-dir");
        let root = scratch.0.clone();
        let real = root.join("real");
        let link = root.join("link");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink("real", &link).unwrap();
        let (_watcher, rx) = start(vec![real.clone(), link.clone()], ignoring_initial());
        ready(&rx);

        write(&real.join("new.txt"), "n");
        until_all(
            &rx,
            &[
                WatchEvent::Add(real.join("new.txt")),
                WatchEvent::Add(link.join("new.txt")),
            ],
        );
    }

    /// Two files of one directory, given through two forms of it, share
    /// that directory's OS watch: the one form's watch closing (its file
    /// removed) leaves the other's working.
    #[cfg(unix)]
    #[test]
    fn closing_one_of_two_forms_keeps_the_others_watch_like_chokidar() {
        let scratch = Scratch::new("two-forms-close");
        let root = scratch.0.clone();
        let real = root.join("real");
        let link = root.join("link");
        std::fs::create_dir(&real).unwrap();
        write(&real.join("a.txt"), "a");
        write(&real.join("b.txt"), "b");
        std::os::unix::fs::symlink("real", &link).unwrap();
        let through_real = real.join("a.txt");
        let through_link = link.join("b.txt");
        let (_watcher, rx) = start(
            vec![through_real.clone(), through_link.clone()],
            ignoring_initial(),
        );
        ready(&rx);

        write(&real.join("a.txt"), "aa");
        until_event(&rx, WatchEvent::Change(through_real.clone()));
        pause();
        write(&real.join("b.txt"), "bb");
        until_event(&rx, WatchEvent::Change(through_link.clone()));
        pause();

        std::fs::remove_file(real.join("a.txt")).unwrap();
        until_event(&rx, WatchEvent::Unlink(through_real));
        pause();
        write(&real.join("b.txt"), "bbb!");
        until_event(&rx, WatchEvent::Change(through_link));
    }

    // ---------------------------------------------------------------- FW-15

    /// notify `inotify.rs:228-230`, `:475-514`: notify drops its watch on a
    /// directory renamed away from a watched parent, where libuv's follows
    /// the inode; renamed away and back in one step, the directory is
    /// watched again and what happens in it is still reported.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_subdirectory_renamed_away_and_back_is_still_watched_like_libuv() {
        let scratch = Scratch::new("rename-back");
        let root = scratch.0.clone();
        std::fs::create_dir(root.join("sub")).unwrap();
        let (_watcher, rx) = start(vec![root.clone()], ignoring_initial());
        ready(&rx);

        std::fs::rename(root.join("sub"), root.join("sub2")).unwrap();
        std::fs::rename(root.join("sub2"), root.join("sub")).unwrap();
        // A write after the renames: its add comes once their step is done.
        let marker = root.join("marker.txt");
        write(&marker, "m");
        until_event(&rx, WatchEvent::Add(marker));
        pause();

        let inside = root.join("sub/f.txt");
        write(&inside, "f");
        until_event(&rx, WatchEvent::Add(inside));
    }

    /// notify `inotify.rs:475-514` and libuv alike: a watched subdirectory
    /// replaced by another at once (here a rename over it) keeps no watch —
    /// the old inode's died with it and the parent's read finds the name
    /// still tracked — so what happens in the new one is not reported.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_subdirectory_replaced_at_once_is_no_longer_watched_like_libuv() {
        let scratch = Scratch::new("replaced");
        let root = scratch.0.join("root");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        let fresh = scratch.0.join("fresh");
        std::fs::create_dir(&fresh).unwrap();
        let (_watcher, rx) = start(vec![root.clone()], ignoring_initial());
        ready(&rx);

        // rename(2) onto an empty directory replaces it in one step.
        std::fs::rename(&fresh, root.join("sub")).unwrap();
        pause();
        let inside = root.join("sub/g.txt");
        write(&inside, "g");
        pause();
        let sentinel = root.join("s.txt");
        write(&sentinel, "s");
        let seen = until_event(&rx, WatchEvent::Add(sentinel));

        assert!(!mentions(&seen, &inside), "{seen:#?}");
    }
}
