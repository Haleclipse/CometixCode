//! Maps to: CC `utils/fileReadCache.ts`. Its `clear`, `invalidate` and
//! `getStats` have no caller in CC and are left out.

use crate::utils::file::{FileEncoding, detect_file_encoding};
use crate::utils::fs_operations::get_fs_implementation;
use indexmap::IndexMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};

struct CachedFileData {
    content: String,
    encoding: FileEncoding,
    mtime: f64,
}

/// CC `maxCacheSize`.
const MAX_CACHE_SIZE: usize = 1000;

/// CC `fileReadCache.cache`, in the order the files were first read.
static CACHE: LazyLock<Mutex<IndexMap<PathBuf, CachedFileData>>> = LazyLock::new(Mutex::default);

/// Maps to: CC `FileReadCache.readFile` (`:22-68`): the content and encoding of
/// a file, read again only once its modification time is another.
pub fn read_file(file_path: &Path) -> std::io::Result<(String, FileEncoding)> {
    let fs = get_fs_implementation();
    let stats = match fs.stat_sync(file_path) {
        Ok(stats) => stats,
        Err(error) => {
            // "File was deleted, remove from cache and re-throw".
            lock().shift_remove(file_path);
            return Err(error);
        }
    };
    // DEVIATION(SECURITY): as Edit's validation, which runs after this, a FIFO
    // or device is not opened: CC blocks on one until something writes to it.
    if !stats.is_file() {
        return Err(std::io::Error::other("Cannot read a non-regular file."));
    }
    if let Some(cached) = lock().get(file_path)
        && cached.mtime == stats.mtime_ms
    {
        return Ok((cached.content.clone(), cached.encoding));
    }

    let encoding = detect_file_encoding(file_path);
    let content = fs
        .read_file_sync(file_path, encoding.into())?
        .to_string_lossy()
        .replace("\r\n", "\n");
    let mut cache = lock();
    cache.insert(
        file_path.to_path_buf(),
        CachedFileData {
            content: content.clone(),
            encoding,
            mtime: stats.mtime_ms,
        },
    );
    if cache.len() > MAX_CACHE_SIZE {
        cache.shift_remove_index(0);
    }
    Ok((content, encoding))
}

fn lock() -> std::sync::MutexGuard<'static, IndexMap<PathBuf, CachedFileData>> {
    CACHE.lock().unwrap_or_else(PoisonError::into_inner)
}
