//! Maps to: CC `utils/lockfile.ts`, the lazy accessor for the npm
//! `proper-lockfile` 4.1.2 (`package.json:99`), together with the package
//! itself — `index.js`, `lib/lockfile.js`, `lib/mtime-precision.js`,
//! `lib/adapter.js` — and the `retry` 0.12.0 operation its `retries` option
//! goes through (`lib/retry.js`, `lib/retry_operation.js`).
//!
//! A lock on a file is the directory `<file>.lock`, made with `mkdir`, which
//! is atomic. Its holder refreshes the directory's mtime every `update`
//! milliseconds; a lock whose mtime is older than `stale` milliseconds is
//! taken over. With CC's protocol, this port and Claude Code exclude each
//! other on a shared path.
//!
//! The 2.1.88 callers set `stale`, `update` (none), `realpath`,
//! `lockfilePath`, `onCompromised` and `retries` as a count or as
//! `{ retries, minTimeout, maxTimeout }`; `retry`'s `factor` (2),
//! `randomize`, `forever`, `unref` and `maxRetryTime` are left at their
//! defaults, as every caller leaves them.
//!
//! Rust-specific: the refresh timer is a thread of its own (a Node timer
//! lives apart from whoever awaits the lock); dropping a [`LockRelease`]
//! releases the lock, since a Rust future can be cancelled where CC's
//! `finally` always runs; the filesystem calls run on the caller's thread,
//! where Node's go to the libuv pool, and they are short.

use crate::utils::errors::{format_native_file_error, io_errno_code};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, LazyLock, Mutex, Once, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The failure of a lock operation: proper-lockfile's own codes (`ELOCKED`,
/// `ECOMPROMISED`, `ERELEASED`, `ENOTACQUIRED`, `ESYNC`), or the errno code
/// and Node message of a filesystem error it passes on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockError {
    code: Option<&'static str>,
    message: String,
    file: Option<PathBuf>,
}

impl LockError {
    fn new(code: Option<&'static str>, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            file: None,
        }
    }

    fn io(error: &std::io::Error, syscall: &str, path: &Path) -> Self {
        Self::new(
            io_errno_code(error),
            format_native_file_error(error, syscall, Some(path)),
        )
    }

    fn locked(file: &Path) -> Self {
        Self {
            file: Some(file.to_path_buf()),
            ..Self::new(Some("ELOCKED"), "Lock file is already being held")
        }
    }

    /// The error's `code`, as CC's callers test it.
    pub fn code(&self) -> Option<&'static str> {
        self.code
    }

    /// The `file` of an `ELOCKED` error.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }
}

impl std::fmt::Display for LockError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for LockError {}

/// `onCompromised`: called with an `ECOMPROMISED` error when the lock could
/// not be kept fresh.
pub type OnCompromised = Arc<dyn Fn(LockError) + Send + Sync>;

/// The `retries` option: a count, or `retry`'s options.
#[derive(Clone, Debug, PartialEq)]
pub enum Retries {
    Count(u32),
    Options(RetryOptions),
}

/// The `retry` 0.12.0 options the 2.1.88 callers set; an absent one takes
/// `retry`'s default (`lib/retry.js:17-23`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RetryOptions {
    /// 10 when absent.
    pub retries: Option<u32>,
    /// 1000 ms when absent.
    pub min_timeout: Option<f64>,
    /// Unbounded when absent.
    pub max_timeout: Option<f64>,
}

/// The options of `lock` and `lockSync`.
#[derive(Clone, Default)]
pub struct LockOptions {
    /// Milliseconds after which a lock is stale: 10 s when absent, at least
    /// 2 s.
    pub stale: Option<f64>,
    /// Milliseconds between refreshes: half of `stale` when absent, within
    /// [1 s, `stale` / 2].
    pub update: Option<f64>,
    /// Resolve symlinks, the file then having to exist: true when absent.
    pub realpath: Option<bool>,
    /// 0 when absent.
    pub retries: Option<Retries>,
    /// `<file>.lock` when absent.
    pub lockfile_path: Option<PathBuf>,
    /// Throws when absent: in CC an uncaught exception from a timer, which
    /// its handler records (`utils/gracefulShutdown.ts:301-309`); logged as
    /// an error here.
    pub on_compromised: Option<OnCompromised>,
}

/// The options of `unlock`.
#[derive(Clone, Debug, Default)]
pub struct UnlockOptions {
    pub realpath: Option<bool>,
    pub lockfile_path: Option<PathBuf>,
}

/// The options of `check`.
#[derive(Clone, Debug, Default)]
pub struct CheckOptions {
    pub stale: Option<f64>,
    pub realpath: Option<bool>,
    pub lockfile_path: Option<PathBuf>,
}

/// `lock`'s options as `lib/lockfile.js:207-221` settles them.
struct Settled {
    stale: f64,
    update: f64,
    realpath: bool,
    retries: RetryOptions,
    lockfile_path: Option<PathBuf>,
    on_compromised: Option<OnCompromised>,
}

/// JS `x || 0` for a number.
fn or_zero(value: f64) -> f64 {
    if value.is_nan() { 0.0 } else { value }
}

/// proper-lockfile's staleness when `stale` is absent, in milliseconds.
pub(crate) const DEFAULT_STALE_MS: f64 = 10_000.0;

/// `Math.max(stale || 0, 2000)`, 10 s when absent.
fn settle_stale(stale: Option<f64>) -> f64 {
    or_zero(stale.unwrap_or(DEFAULT_STALE_MS)).max(2000.0)
}

fn settle(options: LockOptions) -> Settled {
    let stale = settle_stale(options.stale);
    let update = match options.update {
        None => stale / 2.0,
        Some(update) => or_zero(update),
    };
    let retries = match options.retries {
        None => RetryOptions {
            retries: Some(0),
            ..RetryOptions::default()
        },
        Some(Retries::Count(count)) => RetryOptions {
            retries: Some(count),
            ..RetryOptions::default()
        },
        Some(Retries::Options(options)) => options,
    };
    Settled {
        stale,
        update: update.min(stale / 2.0).max(1000.0),
        realpath: options.realpath.unwrap_or(true),
        retries,
        lockfile_path: options.lockfile_path,
        on_compromised: options.on_compromised,
    }
}

/// `retry.timeouts` (`lib/retry.js:12-47`): `minTimeout * 2^attempt`,
/// rounded and capped at `maxTimeout`, ascending.
pub(crate) fn retry_timeouts(options: &RetryOptions) -> Result<Vec<f64>, LockError> {
    let min_timeout = options.min_timeout.unwrap_or(1000.0);
    let max_timeout = options.max_timeout.unwrap_or(f64::INFINITY);
    if min_timeout > max_timeout {
        return Err(LockError::new(
            None,
            "minTimeout is greater than maxTimeout",
        ));
    }
    let mut timeouts = (0..options.retries.unwrap_or(10))
        .map(|attempt| {
            (min_timeout * 2_f64.powi(attempt as i32))
                .round()
                .min(max_timeout)
        })
        .collect::<Vec<_>>();
    timeouts.sort_by(f64::total_cmp);
    Ok(timeouts)
}

/// `RetryOperation.mainError` (`lib/retry_operation.js:135-158`): the error
/// whose message came most often, the later one on a tie.
fn main_error(errors: Vec<LockError>) -> Option<LockError> {
    let mut counts = HashMap::<String, usize>::new();
    let mut main = None;
    let mut main_count = 0;
    for error in errors {
        let count = counts.entry(error.message.clone()).or_default();
        *count += 1;
        if *count >= main_count {
            main_count = *count;
            main = Some(error);
        }
    }
    main
}

fn lockfile_path_for(file: &Path, lockfile_path: Option<&Path>) -> PathBuf {
    lockfile_path.map(Path::to_path_buf).unwrap_or_else(|| {
        let mut path = file.as_os_str().to_owned();
        path.push(".lock");
        PathBuf::from(path)
    })
}

/// `resolveCanonicalPath` (`lib/lockfile.js:15-23`): graceful-fs's
/// `realpath`, which is Node's JavaScript walk — `path.resolve` first, then
/// each component, so `link/..` is the link's own parent where realpath(3)
/// gives its target's — or `path.resolve` alone. The walk's errors carry
/// Node's message (the failing `lstat` and its absolute prefix).
fn resolve_canonical_path(file: &Path, realpath: bool) -> Result<PathBuf, LockError> {
    let native = |error: std::io::Error| LockError::new(io_errno_code(&error), error.to_string());
    if realpath {
        return crate::utils::fs_operations::native::realpath_sync(file).map_err(native);
    }
    let cwd = std::env::current_dir().map_err(|error| LockError::io(&error, "uv_cwd", file))?;
    crate::utils::fs_operations::native::resolve_path(&cwd, file).map_err(native)
}

/// `Date.now()`.
fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_millis() as f64)
}

/// A stat's `mtime.getTime()`: Node makes the `Date` from `mtimeMs` rounded
/// to the millisecond (a 123 ms mtime written by Node reads back as
/// 122.999 ms and 123 here alike).
fn mtime_ms(metadata: &std::fs::Metadata) -> f64 {
    metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .map_or(0.0, |elapsed| (elapsed.as_nanos() as f64 / 1e6).round())
}

/// `fs.utimes(path, mtime, mtime)`, by path as libuv does it: `utimensat`,
/// which needs no read access to the directory; on Windows a handle with
/// only `FILE_WRITE_ATTRIBUTES`, as libuv opens it.
pub(crate) fn set_mtime(path: &Path, mtime: f64) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(path.as_os_str().as_bytes())
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        let millis = mtime as i64;
        let time = libc::timespec {
            tv_sec: millis.div_euclid(1000) as libc::time_t,
            tv_nsec: (millis.rem_euclid(1000) * 1_000_000) as _,
        };
        let times = [time, time];
        // SAFETY: `path` is a NUL-terminated string and `times` two valid
        // timespecs, both alive for the call.
        if unsafe { libc::utimensat(libc::AT_FDCWD, path.as_ptr(), times.as_ptr(), 0) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let time = UNIX_EPOCH + Duration::from_millis(mtime as u64);
        let times = std::fs::FileTimes::new()
            .set_accessed(time)
            .set_modified(time);
        // FILE_WRITE_ATTRIBUTES, and FILE_FLAG_BACKUP_SEMANTICS, without
        // which a directory cannot be opened.
        std::fs::OpenOptions::new()
            .access_mode(0x0100)
            .custom_flags(0x0200_0000)
            .open(path)?
            .set_times(times)
    }
}

/// The mtime resolution `lib/mtime-precision.js` finds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Precision {
    Seconds,
    Milliseconds,
}

/// The resolution cached on the `fs` the probe is given: graceful-fs's,
/// shared by every async `lock`. `lockSync` builds a fresh `fs` each call
/// (`lib/adapter.js:5-27`, `:63-79`), so it probes every time.
static PRECISION: OnceLock<Precision> = OnceLock::new();

/// `mtimePrecision.probe` (`lib/mtime-precision.js:5-42`): unless `cache`
/// already has it, an mtime 5 ms past the next whole second, read back, and
/// the resolution it shows returned and cached.
fn probe(
    lockfile_path: &Path,
    cache: Option<&OnceLock<Precision>>,
) -> Result<(f64, Precision), LockError> {
    let stat =
        |path: &Path| std::fs::metadata(path).map_err(|error| LockError::io(&error, "stat", path));
    if let Some(precision) = cache.and_then(OnceLock::get) {
        return Ok((mtime_ms(&stat(lockfile_path)?), *precision));
    }
    let mtime = (now_ms() / 1000.0).ceil() * 1000.0 + 5.0;
    set_mtime(lockfile_path, mtime)
        .map_err(|error| LockError::io(&error, "utime", lockfile_path))?;
    let mtime = mtime_ms(&stat(lockfile_path)?);
    let precision = if mtime % 1000.0 == 0.0 {
        Precision::Seconds
    } else {
        Precision::Milliseconds
    };
    if let Some(cache) = cache {
        let _ = cache.set(precision);
    }
    Ok((mtime, precision))
}

/// `mtimePrecision.getMtime` (`:44-52`).
fn precise_now(precision: Precision) -> f64 {
    let now = now_ms();
    match precision {
        Precision::Seconds => (now / 1000.0).ceil() * 1000.0,
        Precision::Milliseconds => now,
    }
}

fn is_lock_stale(metadata: &std::fs::Metadata, stale: f64) -> bool {
    mtime_ms(metadata) < now_ms() - stale
}

/// `removeLock` (`lib/lockfile.js:88-97`): `rmdir`, a missing lock fine.
fn remove_lock(lockfile_path: &Path) -> Result<(), LockError> {
    match std::fs::remove_dir(lockfile_path) {
        Err(error) if io_errno_code(&error) != Some("ENOENT") => {
            Err(LockError::io(&error, "rmdir", lockfile_path))
        }
        _ => Ok(()),
    }
}

/// `acquireLock` (`lib/lockfile.js:25-82`): `mkdir`; on `EEXIST`, a stale
/// lock is removed and the attempt made once more without the stale check.
fn acquire_lock(
    file: &Path,
    lockfile_path: &Path,
    stale: f64,
    cache: Option<&OnceLock<Precision>>,
) -> Result<(f64, Precision), LockError> {
    match std::fs::create_dir(lockfile_path) {
        Ok(()) => {
            return probe(lockfile_path, cache).inspect_err(|_| {
                let _ = std::fs::remove_dir(lockfile_path);
            });
        }
        Err(error) if io_errno_code(&error) != Some("EEXIST") => {
            return Err(LockError::io(&error, "mkdir", lockfile_path));
        }
        Err(_) => {}
    }
    if stale <= 0.0 {
        return Err(LockError::locked(file));
    }
    match std::fs::metadata(lockfile_path) {
        Err(error) if io_errno_code(&error) == Some("ENOENT") => {
            return acquire_lock(file, lockfile_path, 0.0, cache);
        }
        Err(error) => return Err(LockError::io(&error, "stat", lockfile_path)),
        Ok(metadata) if !is_lock_stale(&metadata, stale) => {
            return Err(LockError::locked(file));
        }
        Ok(_) => {}
    }
    remove_lock(lockfile_path)?;
    acquire_lock(file, lockfile_path, 0.0, cache)
}

/// A lock this process holds: an entry of the package's `locks`.
struct HeldLock {
    /// The canonical path the lock is keyed by.
    file: PathBuf,
    lockfile_path: PathBuf,
    precision: Precision,
    stale: f64,
    update: f64,
    on_compromised: Option<OnCompromised>,
    state: Mutex<HeldState>,
    wake: Condvar,
    #[cfg(test)]
    refresher: Mutex<Option<std::thread::JoinHandle<()>>>,
}

/// The lock order is [`LOCKS`] before a lock's state, and neither is held
/// while `onCompromised` runs.
struct HeldState {
    mtime: f64,
    last_update: f64,
    /// `updateDelay`: `update`, or 1 s after a failed refresh.
    update_delay: Option<f64>,
    released: bool,
}

impl HeldLock {
    fn state(&self) -> std::sync::MutexGuard<'_, HeldState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

static LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<HeldLock>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn locks() -> std::sync::MutexGuard<'static, HashMap<PathBuf, Arc<HeldLock>>> {
    LOCKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What one refresh leaves the timer to do.
#[derive(Debug, PartialEq, Eq)]
enum Refreshed {
    Again,
    Stop,
}

/// One tick of `updateLock` (`lib/lockfile.js:99-183`): if the lock's mtime
/// is still the one this process wrote, write a new one; a missing lock, a
/// foreign mtime, or a failure past the stale threshold compromises it, any
/// other failure retries in 1 s.
fn refresh(lock: &Arc<HeldLock>) -> Refreshed {
    let held_mtime = lock.state().mtime;
    match std::fs::metadata(&lock.lockfile_path) {
        Err(error) => {
            let mut state = lock.state();
            let over_threshold = state.last_update + lock.stale < now_ms();
            if io_errno_code(&error) == Some("ENOENT") || over_threshold {
                drop(state);
                let error = LockError {
                    code: Some("ECOMPROMISED"),
                    ..LockError::io(&error, "stat", &lock.lockfile_path)
                };
                set_lock_as_compromised(lock, error);
                return Refreshed::Stop;
            }
            state.update_delay = Some(1000.0);
            return Refreshed::Again;
        }
        Ok(metadata) if mtime_ms(&metadata) != held_mtime => {
            let error = LockError::new(
                Some("ECOMPROMISED"),
                "Unable to update lock within the stale threshold",
            );
            set_lock_as_compromised(lock, error);
            return Refreshed::Stop;
        }
        Ok(_) => {}
    }

    let mtime = precise_now(lock.precision);
    let written = set_mtime(&lock.lockfile_path, mtime);
    let mut state = lock.state();
    let over_threshold = state.last_update + lock.stale < now_ms();
    // Ignore if the lock was released
    if state.released {
        return Refreshed::Stop;
    }
    match written {
        Err(error) if io_errno_code(&error) == Some("ENOENT") || over_threshold => {
            drop(state);
            let error = LockError {
                code: Some("ECOMPROMISED"),
                ..LockError::io(&error, "utime", &lock.lockfile_path)
            };
            set_lock_as_compromised(lock, error);
            Refreshed::Stop
        }
        Err(_) => {
            state.update_delay = Some(1000.0);
            Refreshed::Again
        }
        Ok(()) => {
            state.mtime = mtime;
            state.last_update = now_ms();
            state.update_delay = None;
            Refreshed::Again
        }
    }
}

/// `setLockAsCompromised` (`lib/lockfile.js:185-201`). The lock directory is
/// left as it is. A lock released meanwhile is left alone: in JS the release
/// clears the timer, so the two cannot meet.
fn set_lock_as_compromised(lock: &Arc<HeldLock>, error: LockError) {
    {
        let mut locks = locks();
        if std::mem::replace(&mut lock.state().released, true) {
            return;
        }
        lock.wake.notify_all();
        if locks
            .get(&lock.file)
            .is_some_and(|held| Arc::ptr_eq(held, lock))
        {
            locks.remove(&lock.file);
        }
    }
    match &lock.on_compromised {
        Some(on_compromised) => on_compromised(error),
        None => crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string())),
    }
}

/// The refresh timer. A Node timer lives apart from whoever awaits the lock,
/// so it runs on a thread of its own, which also serves sync and async
/// callers alike; a release wakes it to stop.
fn start_refreshing(lock: &Arc<HeldLock>) -> std::io::Result<()> {
    let timer = Arc::clone(lock);
    let spawned = std::thread::Builder::new()
        .name("lockfile-refresh".to_string())
        .spawn(move || {
            let lock = timer;
            loop {
                let state = lock.state();
                let delay = state.update_delay.unwrap_or(lock.update);
                let (state, _) = lock
                    .wake
                    .wait_timeout_while(state, Duration::from_secs_f64(delay / 1000.0), |state| {
                        !state.released
                    })
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if state.released {
                    return;
                }
                drop(state);
                if refresh(&lock) == Refreshed::Stop {
                    return;
                }
            }
        });
    let handle = spawned?;
    #[cfg(test)]
    {
        *lock
            .refresher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handle);
    }
    #[cfg(not(test))]
    drop(handle);
    Ok(())
}

/// signal-exit's handler (`lib/lockfile.js:331-337`): the locks still held
/// are removed when the process exits. `process_signals` emits `'exit'` on
/// the exits and SIGINT, SIGTERM and SIGHUP; signal-exit also covers
/// SIGQUIT, SIGABRT, SIGALRM, SIGUSR2, SIGTRAP, SIGSYS, SIGXCPU, SIGXFSZ and
/// SIGVTALRM, whose locks are left here to go stale.
fn remove_held_locks() {
    for lock in locks().values() {
        let _ = std::fs::remove_dir(&lock.lockfile_path);
    }
}

static EXIT_HANDLER: Once = Once::new();

/// Records the newly acquired lock (`lib/lockfile.js:243-252`) and starts
/// keeping it fresh. A lock nothing would refresh goes stale under its
/// holder, so a timer that cannot start gives the lock back and fails.
fn hold(
    file: PathBuf,
    lockfile_path: PathBuf,
    acquired: (f64, Precision),
    settled: &Settled,
) -> Result<LockRelease, LockError> {
    EXIT_HANDLER.call_once(|| crate::utils::process_signals::on_exit(remove_held_locks));
    let (mtime, precision) = acquired;
    let lock = Arc::new(HeldLock {
        file: file.clone(),
        lockfile_path,
        precision,
        stale: settled.stale,
        update: settled.update,
        on_compromised: settled.on_compromised.clone(),
        state: Mutex::new(HeldState {
            mtime,
            last_update: now_ms(),
            update_delay: None,
            released: false,
        }),
        wake: Condvar::new(),
        #[cfg(test)]
        refresher: Mutex::new(None),
    });
    locks().insert(file, Arc::clone(&lock));
    let release = LockRelease {
        lock,
        detached: false,
    };
    if let Err(error) = start_refreshing(&release.lock) {
        let _ = release.release_sync();
        return Err(LockError::new(
            io_errno_code(&error),
            format!("lockfile refresh timer: {error}"),
        ));
    }
    Ok(release)
}

/// The release function `lock` resolves with (`lib/lockfile.js:254-262`).
///
/// Deviation: a JS promise cannot be cancelled, so CC's `finally { await
/// release() }` always runs; a Rust future can be dropped at an await, so
/// dropping this releases the lock, its result ignored. [`Self::detach`]
/// keeps the lock held instead, as `cleanup.ts` keeps one it later unlocks
/// by path.
pub struct LockRelease {
    lock: Arc<HeldLock>,
    detached: bool,
}

impl LockRelease {
    /// Releases the lock: `ERELEASED` once it has been released or
    /// compromised, otherwise `unlock` without `realpath`.
    pub async fn release(&self) -> Result<(), LockError> {
        self.release_sync()
    }

    /// The release function `lockSync` returns.
    pub fn release_sync(&self) -> Result<(), LockError> {
        let mut locks = locks();
        if self.lock.state().released {
            return Err(LockError::new(
                Some("ERELEASED"),
                "Lock is already released",
            ));
        }
        unlock_held(&mut locks, &self.lock.file, Some(&self.lock.lockfile_path))
    }

    /// Keeps the lock held after the handle is gone, until `unlock` or the
    /// process exits.
    pub fn detach(mut self) {
        self.detached = true;
    }

    #[cfg(test)]
    fn held(&self) -> &Arc<HeldLock> {
        &self.lock
    }
}

impl Drop for LockRelease {
    fn drop(&mut self) {
        if !self.detached {
            let _ = self.release_sync();
        }
    }
}

/// Maps to: CC `utils/lockfile.ts` `lock` → proper-lockfile `lock`
/// (`index.js:6-10`, `lib/lockfile.js:205-266`).
pub async fn lock(file: &Path, options: LockOptions) -> Result<LockRelease, LockError> {
    let settled = settle(options);
    let file = resolve_canonical_path(file, settled.realpath)?;
    let lockfile_path = lockfile_path_for(&file, settled.lockfile_path.as_deref());
    let mut timeouts = retry_timeouts(&settled.retries)?.into_iter();
    let mut errors = Vec::new();
    loop {
        match acquire_lock(&file, &lockfile_path, settled.stale, Some(&PRECISION)) {
            Ok(acquired) => return hold(file, lockfile_path, acquired, &settled),
            Err(error) => {
                errors.push(error);
                let Some(timeout) = timeouts.next() else {
                    return Err(main_error(errors).expect("an attempt failed"));
                };
                tokio::time::sleep(Duration::from_secs_f64(timeout / 1000.0)).await;
            }
        }
    }
}

/// Maps to: CC `utils/lockfile.ts` `lockSync` → proper-lockfile `lockSync`
/// (`index.js:12-16`, `lib/adapter.js:63-79`): no retries, and the mtime
/// resolution probed afresh.
pub fn lock_sync(file: &Path, options: LockOptions) -> Result<LockRelease, LockError> {
    let retries = match &options.retries {
        Some(Retries::Count(count)) => *count,
        Some(Retries::Options(options)) => options.retries.unwrap_or(0),
        None => 0,
    };
    if retries > 0 {
        return Err(LockError::new(
            Some("ESYNC"),
            "Cannot use retries with the sync api",
        ));
    }
    let settled = settle(options);
    let file = resolve_canonical_path(file, settled.realpath)?;
    let lockfile_path = lockfile_path_for(&file, settled.lockfile_path.as_deref());
    let acquired = acquire_lock(&file, &lockfile_path, settled.stale, None)?;
    hold(file, lockfile_path, acquired, &settled)
}

/// Maps to: CC `utils/lockfile.ts` `unlock` → proper-lockfile `unlock`
/// (`lib/lockfile.js:268-294`): the lock held under the path, its directory
/// being the one these options name.
pub async fn unlock(file: &Path, options: UnlockOptions) -> Result<(), LockError> {
    let file = resolve_canonical_path(file, options.realpath.unwrap_or(true))?;
    unlock_held(&mut locks(), &file, options.lockfile_path.as_deref())
}

fn unlock_held(
    locks: &mut HashMap<PathBuf, Arc<HeldLock>>,
    file: &Path,
    lockfile_path: Option<&Path>,
) -> Result<(), LockError> {
    let Some(lock) = locks.remove(file) else {
        return Err(LockError::new(
            Some("ENOTACQUIRED"),
            "Lock is not acquired/owned by you",
        ));
    };
    lock.state().released = true;
    lock.wake.notify_all();
    remove_lock(&lockfile_path_for(file, lockfile_path))
}

/// Maps to: CC `utils/lockfile.ts` `check` → proper-lockfile `check`
/// (`lib/lockfile.js:296-323`): whether a live, not stale, lock is there.
pub async fn check(file: &Path, options: CheckOptions) -> Result<bool, LockError> {
    let stale = settle_stale(options.stale);
    let file = resolve_canonical_path(file, options.realpath.unwrap_or(true))?;
    let lockfile_path = lockfile_path_for(&file, options.lockfile_path.as_deref());
    match std::fs::metadata(&lockfile_path) {
        Err(error) if io_errno_code(&error) == Some("ENOENT") => Ok(false),
        Err(error) => Err(LockError::io(&error, "stat", &lockfile_path)),
        Ok(metadata) => Ok(!is_lock_stale(&metadata, stale)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A temporary directory, its path canonical as `realpath` makes it.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("cometix-lockfile-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path).unwrap();
            Self(std::fs::canonicalize(path).unwrap())
        }

        /// An existing file in the directory.
        fn file(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, "").unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    fn lock_now(file: &Path, options: LockOptions) -> Result<LockRelease, LockError> {
        block_on(lock(file, options))
    }

    fn is_locked(file: &Path) -> bool {
        block_on(check(file, CheckOptions::default())).unwrap()
    }

    fn code(result: Result<LockRelease, LockError>) -> Option<&'static str> {
        result.err().and_then(|error| error.code())
    }

    /// A lock is `<file>.lock`, made by `mkdir`; another lock on the file is
    /// `ELOCKED` while it is held; releasing removes it, and a second
    /// release is `ERELEASED`.
    #[test]
    fn a_lock_is_a_directory_held_until_released() {
        let dir = TempDir::new();
        let file = dir.file("f");
        let release = lock_now(&file, LockOptions::default()).unwrap();
        let lock_dir = dir.0.join("f.lock");
        assert!(lock_dir.is_dir());
        assert!(PRECISION.get().is_some());

        let held = lock_now(&file, LockOptions::default()).err().unwrap();
        assert_eq!(held.code(), Some("ELOCKED"));
        assert_eq!(held.to_string(), "Lock file is already being held");
        assert_eq!(held.file(), Some(file.as_path()));
        assert!(is_locked(&file));

        block_on(release.release()).unwrap();
        assert!(!lock_dir.exists());
        assert!(!is_locked(&file));
        let again = block_on(release.release()).unwrap_err();
        assert_eq!(again.code(), Some("ERELEASED"));
        assert_eq!(again.to_string(), "Lock is already released");
    }

    /// `acquireLock` (`lib/lockfile.js:50-82`): a lock whose mtime is older
    /// than `stale` is removed and taken; a fresh one is not.
    #[test]
    fn a_stale_lock_is_taken_over_and_a_fresh_one_is_not() {
        let dir = TempDir::new();
        let file = dir.file("f");
        let lock_dir = dir.0.join("f.lock");
        std::fs::create_dir(&lock_dir).unwrap();
        assert_eq!(
            code(lock_now(&file, LockOptions::default())),
            Some("ELOCKED")
        );

        set_mtime(&lock_dir, now_ms() - 20_000.0).unwrap();
        assert!(!is_locked(&file));
        let release = lock_now(&file, LockOptions::default()).unwrap();
        assert!(is_locked(&file));
        release.release_sync().unwrap();
    }

    /// `realpath` needs the file; without it the lock sits beside the path
    /// as given; `lockfilePath` puts it elsewhere.
    #[test]
    fn realpath_and_lockfile_path_place_the_lock() {
        let dir = TempDir::new();
        let missing = dir.0.join("missing");
        let not_found = lock_now(&missing, LockOptions::default()).err().unwrap();
        assert_eq!(not_found.code(), Some("ENOENT"));
        assert_eq!(
            not_found.to_string(),
            format!(
                "ENOENT: no such file or directory, lstat '{}'",
                missing.display()
            )
        );

        let options = LockOptions {
            realpath: Some(false),
            ..LockOptions::default()
        };
        let release = lock_now(&missing, options).unwrap();
        assert!(dir.0.join("missing.lock").is_dir());
        release.release_sync().unwrap();

        let file = dir.file("f");
        let custom = dir.0.join("custom");
        let options = LockOptions {
            lockfile_path: Some(custom.clone()),
            ..LockOptions::default()
        };
        let release = lock_now(&file, options).unwrap();
        assert!(custom.is_dir());
        assert!(!dir.0.join("f.lock").exists());
        release.release_sync().unwrap();
        assert!(!custom.exists());
    }

    /// `lib/lockfile.js:207-221`, against the same expressions run under
    /// Node and Bun.
    #[test]
    fn options_settle_like_proper_lockfile() {
        let settled = |stale, update| {
            let settled = settle(LockOptions {
                stale,
                update,
                ..LockOptions::default()
            });
            (settled.stale, settled.update)
        };
        assert_eq!(settled(None, None), (10_000.0, 5_000.0));
        assert_eq!(settled(Some(500.0), None), (2_000.0, 1_000.0));
        assert_eq!(settled(Some(0.0), Some(0.0)), (2_000.0, 1_000.0));
        assert_eq!(settled(None, Some(99_999.0)), (10_000.0, 5_000.0));
        assert_eq!(settled(None, Some(3_000.0)), (10_000.0, 3_000.0));
        assert_eq!(
            settled(Some(2_592_000_000.0), None),
            (2_592_000_000.0, 1_296_000_000.0)
        );
        let defaults = settle(LockOptions::default());
        assert!(defaults.realpath);
        assert_eq!(defaults.retries.retries, Some(0));
        let counted = settle(LockOptions {
            retries: Some(Retries::Count(3)),
            ..LockOptions::default()
        });
        assert_eq!(counted.retries.retries, Some(3));
    }

    /// `retry.timeouts` for the 2.1.88 callers' options, as `retry` 0.12.0
    /// gives them under Node and Bun.
    #[test]
    fn retry_timeouts_match_retry() {
        let timeouts = |retries, min_timeout, max_timeout| {
            retry_timeouts(&RetryOptions {
                retries,
                min_timeout,
                max_timeout,
            })
        };
        // history.ts:308-314
        assert_eq!(
            timeouts(Some(3), Some(50.0), None).unwrap(),
            [50.0, 100.0, 200.0]
        );
        // nativeInstaller/installer.ts:255-262, with and without retries
        assert_eq!(
            timeouts(Some(4), Some(1000.0), Some(5000.0)).unwrap(),
            [1000.0, 2000.0, 4000.0, 5000.0]
        );
        assert_eq!(
            timeouts(Some(2), Some(100.0), Some(500.0)).unwrap(),
            [100.0, 200.0]
        );
        assert_eq!(
            timeouts(None, None, None).unwrap(),
            [
                1000.0, 2000.0, 4000.0, 8000.0, 16000.0, 32000.0, 64000.0, 128000.0, 256000.0,
                512000.0
            ]
        );
        assert!(timeouts(Some(0), None, None).unwrap().is_empty());
        assert_eq!(
            timeouts(None, Some(10.0), Some(5.0))
                .unwrap_err()
                .to_string(),
            "minTimeout is greater than maxTimeout"
        );
    }

    /// `mainError`: the most frequent message, the later error on a tie
    /// (`retry` 0.12.0 under Node and Bun).
    #[test]
    fn the_main_error_is_the_most_frequent_and_the_later_on_a_tie() {
        let error = |code, message| LockError::new(Some(code), message);
        let main = |errors| main_error(errors).and_then(|error: LockError| error.code());
        assert_eq!(main(vec![error("A", "a"), error("B", "b")]), Some("B"));
        assert_eq!(
            main(vec![error("A", "a"), error("B", "b"), error("A2", "a")]),
            Some("A2")
        );
        assert_eq!(main(Vec::new()), None);
    }

    /// With retries a held lock is tried again and still fails `ELOCKED`;
    /// `lockSync` refuses retries.
    #[test]
    fn retries_try_again_and_lock_sync_refuses_them() {
        let dir = TempDir::new();
        let file = dir.file("f");
        let release = lock_now(&file, LockOptions::default()).unwrap();
        let retried = LockOptions {
            retries: Some(Retries::Options(RetryOptions {
                retries: Some(2),
                min_timeout: Some(1.0),
                max_timeout: None,
            })),
            ..LockOptions::default()
        };
        assert_eq!(code(lock_now(&file, retried.clone())), Some("ELOCKED"));
        let refused = lock_sync(&file, retried).err().unwrap();
        assert_eq!(refused.code(), Some("ESYNC"));
        assert_eq!(refused.to_string(), "Cannot use retries with the sync api");
        let counted = LockOptions {
            retries: Some(Retries::Count(1)),
            ..LockOptions::default()
        };
        assert_eq!(code(lock_sync(&file, counted)), Some("ESYNC"));
        assert_eq!(
            code(lock_sync(&file, LockOptions::default())),
            Some("ELOCKED")
        );
        release.release_sync().unwrap();
        lock_sync(&file, LockOptions::default())
            .unwrap()
            .release_sync()
            .unwrap();
    }

    /// One tick of the timer rewrites the lock's mtime and records it.
    #[test]
    fn a_refresh_rewrites_its_own_mtime() {
        let dir = TempDir::new();
        let file = dir.file("f");
        let release = lock_now(&file, LockOptions::default()).unwrap();
        let held = release.held();
        assert_eq!(refresh(held), Refreshed::Again);
        let on_disk = mtime_ms(&std::fs::metadata(dir.0.join("f.lock")).unwrap());
        assert_eq!(held.state().mtime, on_disk);
        assert_eq!(held.state().update_delay, None);
        release.release_sync().unwrap();
    }

    /// A foreign mtime, or a missing lock, compromises it: `onCompromised`
    /// gets `ECOMPROMISED`, the lock leaves the held set and its release is
    /// `ERELEASED`; the directory is left as it is.
    #[test]
    fn a_foreign_mtime_or_a_missing_lock_compromises_it() {
        let dir = TempDir::new();
        let file = dir.file("f");
        let lock_dir = dir.0.join("f.lock");
        let seen = Arc::new(Mutex::new(Vec::<LockError>::new()));
        let observed = Arc::clone(&seen);
        let options = LockOptions {
            on_compromised: Some(Arc::new(move |error| {
                observed.lock().unwrap().push(error);
            })),
            ..LockOptions::default()
        };

        let release = lock_now(&file, options.clone()).unwrap();
        let foreign = release.held().state().mtime - 5_000.0;
        set_mtime(&lock_dir, foreign).unwrap();
        assert_eq!(refresh(release.held()), Refreshed::Stop);
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen[0].code(), Some("ECOMPROMISED"));
            assert_eq!(
                seen[0].to_string(),
                "Unable to update lock within the stale threshold"
            );
        }
        assert!(!locks().contains_key(&file));
        assert_eq!(
            release.release_sync().unwrap_err().code(),
            Some("ERELEASED")
        );
        assert!(lock_dir.is_dir());

        std::fs::remove_dir(&lock_dir).unwrap();
        let release = lock_now(&file, options).unwrap();
        std::fs::remove_dir(&lock_dir).unwrap();
        assert_eq!(refresh(release.held()), Refreshed::Stop);
        let seen = seen.lock().unwrap();
        assert_eq!(seen[1].code(), Some("ECOMPROMISED"));
        assert_eq!(
            seen[1].to_string(),
            format!(
                "ENOENT: no such file or directory, stat '{}'",
                lock_dir.display()
            )
        );
    }

    /// `unlock` of a lock this process does not hold is `ENOTACQUIRED`; of a
    /// held one, it removes it and its release is then `ERELEASED`.
    #[test]
    fn unlock_needs_a_held_lock() {
        let dir = TempDir::new();
        let file = dir.file("f");
        let not_held = block_on(unlock(&file, UnlockOptions::default())).unwrap_err();
        assert_eq!(not_held.code(), Some("ENOTACQUIRED"));
        assert_eq!(not_held.to_string(), "Lock is not acquired/owned by you");

        let release = lock_now(&file, LockOptions::default()).unwrap();
        block_on(unlock(&file, UnlockOptions::default())).unwrap();
        assert!(!dir.0.join("f.lock").exists());
        assert_eq!(
            release.release_sync().unwrap_err().code(),
            Some("ERELEASED")
        );
    }

    /// Counts the `onCompromised` calls of the options it returns.
    fn counted_compromises() -> (LockOptions, Arc<Mutex<Vec<LockError>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let observed = Arc::clone(&seen);
        let options = LockOptions {
            on_compromised: Some(Arc::new(move |error| {
                observed.lock().unwrap().push(error);
            })),
            ..LockOptions::default()
        };
        (options, seen)
    }

    /// Node's realpath walk: `link/..` is the link's own parent (Node and
    /// Bun alike), where realpath(3) would give its target's.
    #[cfg(unix)]
    #[test]
    fn realpath_walks_the_path_like_node() {
        let dir = TempDir::new();
        std::fs::create_dir_all(dir.0.join("a")).unwrap();
        std::fs::create_dir_all(dir.0.join("x/y")).unwrap();
        std::os::unix::fs::symlink(dir.0.join("x/y"), dir.0.join("a/link")).unwrap();
        dir.file("a/f");
        dir.file("x/f");
        let release = lock_now(&dir.0.join("a/link/../f"), LockOptions::default()).unwrap();
        assert!(dir.0.join("a/f.lock").is_dir());
        assert!(!dir.0.join("x/f.lock").exists());
        release.release_sync().unwrap();
    }

    /// Dropping the handle releases the lock; a detached one stays held
    /// until it is unlocked by path.
    #[test]
    fn dropping_the_handle_releases_and_detaching_keeps_the_lock() {
        let dir = TempDir::new();
        let file = dir.file("f");
        let lock_dir = dir.0.join("f.lock");
        drop(lock_now(&file, LockOptions::default()).unwrap());
        assert!(!lock_dir.exists());
        assert!(!locks().contains_key(&file));

        lock_now(&file, LockOptions::default()).unwrap().detach();
        assert!(lock_dir.is_dir());
        assert!(locks().contains_key(&file));
        block_on(unlock(&file, UnlockOptions::default())).unwrap();
        assert!(!lock_dir.exists());
    }

    /// The timer itself rewrites the lock's mtime every `update` (1 s for a
    /// 2 s `stale`), and stops quietly once the lock is released.
    #[test]
    fn the_timer_keeps_the_lock_fresh_until_it_is_released() {
        let dir = TempDir::new();
        let file = dir.file("f");
        let lock_dir = dir.0.join("f.lock");
        let (options, seen) = counted_compromises();
        let options = LockOptions {
            stale: Some(2000.0),
            ..options
        };
        let release = lock_now(&file, options).unwrap();
        assert_eq!(release.held().update, 1000.0);
        let acquired = mtime_ms(&std::fs::metadata(&lock_dir).unwrap());
        loop {
            let on_disk = mtime_ms(&std::fs::metadata(&lock_dir).unwrap());
            if on_disk != acquired && on_disk == release.held().state().mtime {
                break;
            }
            std::thread::yield_now();
            std::thread::sleep(Duration::from_millis(10));
        }
        let timer = release.held().refresher.lock().unwrap().take().unwrap();
        release.release_sync().unwrap();
        timer.join().unwrap();
        // A compromise arriving after the release is dropped.
        set_lock_as_compromised(release.held(), LockError::new(None, "late"));
        assert!(seen.lock().unwrap().is_empty());
    }

    /// A failed `stat` within the stale threshold is tried again in 1 s;
    /// past it, the lock is compromised.
    #[cfg(unix)]
    #[test]
    fn a_failure_compromises_the_lock_only_past_the_stale_threshold() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new();
        let file = dir.file("f");
        let (options, seen) = counted_compromises();
        let release = lock_now(&file, options).unwrap();
        let held = release.held();
        std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o000)).unwrap();
        let within = refresh(held);
        let delay = held.state().update_delay;
        held.state().last_update = now_ms() - held.stale - 1.0;
        let past = refresh(held);
        std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(within, Refreshed::Again);
        assert_eq!(delay, Some(1000.0));
        assert_eq!(past, Refreshed::Stop);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].code(), Some("ECOMPROMISED"));
        assert_eq!(
            seen[0].to_string(),
            format!(
                "EACCES: permission denied, stat '{}'",
                dir.0.join("f.lock").display()
            )
        );
    }

    /// A successful refresh resets the delay after a failure; a release that
    /// lands between the `stat` and the write keeps the lock's state as it
    /// was.
    #[test]
    fn a_refresh_resets_the_delay_and_honours_a_release_in_between() {
        let dir = TempDir::new();
        let file = dir.file("f");
        let release = lock_now(&file, LockOptions::default()).unwrap();
        let held = release.held();
        held.state().update_delay = Some(1000.0);
        assert_eq!(refresh(held), Refreshed::Again);
        assert_eq!(held.state().update_delay, None);

        let before = held.state().mtime;
        held.state().released = true;
        std::thread::sleep(Duration::from_millis(2));
        assert_eq!(refresh(held), Refreshed::Stop);
        assert_eq!(held.state().mtime, before);
        held.state().released = false;
        release.release_sync().unwrap();
    }

    /// A compromised lock leaves the held set only if it is still the one
    /// held under its path.
    #[test]
    fn a_compromise_spares_a_newer_lock_under_the_same_path() {
        let dir = TempDir::new();
        let file = dir.file("f");
        let first_dir = dir.0.join("first");
        let (options, _seen) = counted_compromises();
        let first = lock_now(
            &file,
            LockOptions {
                lockfile_path: Some(first_dir.clone()),
                ..options.clone()
            },
        )
        .unwrap();
        let second = lock_now(
            &file,
            LockOptions {
                lockfile_path: Some(dir.0.join("second")),
                ..options
            },
        )
        .unwrap();
        set_mtime(&first_dir, first.held().state().mtime - 5_000.0).unwrap();
        assert_eq!(refresh(first.held()), Refreshed::Stop);
        assert!(Arc::ptr_eq(&locks()[&file], second.held()));
        second.release_sync().unwrap();
    }

    /// Releasing a lock whose directory is already gone succeeds; a `mkdir`
    /// failure other than `EEXIST` is passed on as Node reports it.
    #[test]
    fn a_missing_directory_on_release_and_a_failed_mkdir() {
        let dir = TempDir::new();
        let file = dir.file("f");
        let release = lock_now(&file, LockOptions::default()).unwrap();
        std::fs::remove_dir(dir.0.join("f.lock")).unwrap();
        release.release_sync().unwrap();

        let orphan = dir.0.join("missing/f");
        let options = LockOptions {
            realpath: Some(false),
            ..LockOptions::default()
        };
        let failed = lock_now(&orphan, options).err().unwrap();
        assert_eq!(failed.code(), Some("ENOENT"));
        assert_eq!(
            failed.to_string(),
            format!(
                "ENOENT: no such file or directory, mkdir '{}.lock'",
                orphan.display()
            )
        );
    }

    /// Whole-second precision rounds the time up to the next second.
    #[test]
    fn whole_second_precision_rounds_up() {
        let before = now_ms();
        let rounded = precise_now(Precision::Seconds);
        assert_eq!(rounded % 1000.0, 0.0);
        assert!(rounded >= before && rounded < before + 1000.0 + 1.0);
    }

    /// `lockSync` probes the mtime resolution every time, leaving each lock
    /// 5 ms past a whole second; only the async `lock` caches it.
    #[test]
    fn lock_sync_probes_every_time_and_lock_caches() {
        let dir = TempDir::new();
        for name in ["a", "b"] {
            let file = dir.file(name);
            let release = lock_sync(&file, LockOptions::default()).unwrap();
            let lock_dir = dir.0.join(format!("{name}.lock"));
            assert_eq!(
                mtime_ms(&std::fs::metadata(lock_dir).unwrap()) % 1000.0,
                5.0
            );
            release.release_sync().unwrap();
        }
        assert!(PRECISION.get().is_none());
        let release = lock_now(&dir.file("c"), LockOptions::default()).unwrap();
        assert!(PRECISION.get().is_some());
        release.release_sync().unwrap();
    }

    /// The locks still held are removed when the process exits.
    #[test]
    fn held_locks_are_removed_when_the_process_exits() {
        let dir = TempDir::new();
        let file = dir.file("f");
        let _release = lock_now(&file, LockOptions::default()).unwrap();
        crate::utils::process_signals::emit_exit();
        assert!(!dir.0.join("f.lock").exists());
    }
}
