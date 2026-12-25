//! Maps to: CC `utils/pasteStore.ts`: pasted text kept by its content hash
//! under the config home, persistent across sessions. Prompt history writes
//! long pastes here and keeps only the hash (`history.ts:380-392`).
//!
//! CC imports `fs/promises` directly, so this uses the native filesystem
//! calls with Node's error text, not the injectable `FsOperations`.

use crate::utils::debug::log_for_debugging;
use crate::utils::fs_operations::native::join_path;
use crate::utils::fs_operations::native_fs_error;
use sha2::{Digest, Sha256};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const PASTE_STORE_DIR: &str = "paste-cache";

/// Maps to: CC `utils/pasteStore.ts:10-15` `getPasteStoreDir`.
fn get_paste_store_dir() -> PathBuf {
    join_path(
        &crate::utils::env_utils::get_claude_config_home_dir(),
        Path::new(PASTE_STORE_DIR),
    )
}

/// Maps to: CC `utils/pasteStore.ts:17-23` `hashPastedText`: the first 16 hex
/// digits of the SHA-256 of the text's UTF-8 bytes.
pub fn hash_pasted_text(content: &str) -> String {
    let mut hash = Sha256::digest(content.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    hash.truncate(16);
    hash
}

/// Maps to: CC `utils/pasteStore.ts:25-30` `getPastePath`, joined as Node's
/// `path.join` does: the hash comes from a history line.
fn get_paste_path(hash: &str) -> PathBuf {
    paste_path_in(&get_paste_store_dir(), hash)
}

fn paste_path_in(dir: &Path, hash: &str) -> PathBuf {
    join_path(dir, Path::new(&format!("{hash}.txt")))
}

/// Maps to: CC `utils/pasteStore.ts:32-53` `storePastedText`, which CC calls
/// without awaiting (`void storePastedText(…)`, `history.ts:392`). The store
/// directory is taken at the call, as CC's is before its first `await`
/// (`:42`); the writes then run detached — on the process runtime, or a
/// thread without one — so the caller does not wait. Content addressed, so
/// overwriting is safe; a failure is logged for debugging and dropped.
pub fn store_pasted_text(hash: &str, content: &str) {
    let dir = get_paste_store_dir();
    let hash = hash.to_owned();
    let content = content.to_owned();
    let write = move || {
        if let Err(error) = write_pasted_text(&dir, &hash, &content) {
            log_for_debugging(&format!("Failed to store paste: Error: {error}"));
        }
    };
    match crate::utils::process_runtime::runtime_handle_for_detached_work() {
        Some(runtime) => {
            runtime.spawn_blocking(write);
        }
        None => {
            if let Err(error) = std::thread::Builder::new().spawn(write) {
                log_for_debugging(&format!("Failed to store paste: Error: {error}"));
            }
        }
    }
}

fn write_pasted_text(dir: &Path, hash: &str, content: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir).map_err(|error| native_fs_error(error, "mkdir", dir, None))?;
    let paste_path = paste_path_in(dir, hash);
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .open(&paste_path)
        .map_err(|error| native_fs_error(error, "open", &paste_path, None))?;
    file.write_all(content.as_bytes())
        .map_err(|error| native_fs_error(error, "write", &paste_path, None))?;
    log_for_debugging(&format!("Stored paste {hash} to {}", paste_path.display()));
    Ok(())
}

/// Maps to: CC `utils/pasteStore.ts:55-70` `retrievePastedText`: `None` when
/// the paste is missing (ENOENT, expected and not logged) or cannot be read.
/// The file is decoded as Node's `readFile(…, 'utf8')` decodes it.
pub fn retrieve_pasted_text(hash: &str) -> Option<String> {
    let paste_path = get_paste_path(hash);
    match crate::utils::fs_operations::native::read_file_sync(
        &paste_path,
        crate::utils::fs_operations::BufferEncoding::Utf8,
    ) {
        Ok(text) => Some(text.to_string_lossy()),
        Err(error) => {
            if crate::utils::errors::io_errno_code(&error) != Some("ENOENT") {
                log_for_debugging(&format!("Failed to retrieve paste {hash}: Error: {error}"));
            }
            None
        }
    }
}

/// Maps to: CC `utils/pasteStore.ts:72-104` `cleanupOldPastes`: removes the
/// `.txt` files modified before `cutoff`, ignoring per-file errors. CC calls
/// it from `utils/cleanup.ts:594`, which is not ported; a caller deleting
/// from this directory, which CC shares, must honor the write gate.
pub fn cleanup_old_pastes(cutoff: SystemTime) {
    let paste_dir = get_paste_store_dir();
    let Ok(entries) = std::fs::read_dir(&paste_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        if !file_name.to_string_lossy().ends_with(".txt") {
            continue;
        }
        let file_path = join_path(&paste_dir, Path::new(&file_name));
        let Ok(modified) = std::fs::metadata(&file_path).and_then(|stats| stats.modified()) else {
            continue;
        };
        if modified < cutoff && std::fs::remove_file(&file_path).is_ok() {
            log_for_debugging(&format!("Cleaned up old paste: {}", file_path.display()));
        }
    }
}
