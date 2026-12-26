use crate::utils::fs_operations::{get_fs_implementation, safe_resolve_path};

pub use crate::utils::file_read::{FileEncoding, LineEndingType};

/// Maps to: CC `utils/file.ts:39-46` `pathExists(path)`: whether `stat`
/// succeeds (following symlinks).
pub async fn path_exists(path: &std::path::Path) -> bool {
    tokio::fs::metadata(path).await.is_ok()
}

/// Maps to: CC `utils/file.ts` `MAX_OUTPUT_SIZE` — 0.25 MiB default text-read gate.
pub const MAX_OUTPUT_SIZE: u64 = 262_144;

/// Maps to CC `getFileModificationTime(filePath)` floor-to-milliseconds rule.
pub fn get_file_modification_time_result(path: &std::path::Path) -> std::io::Result<i64> {
    Ok(get_fs_implementation().stat_sync(path)?.mtime_ms.floor() as i64)
}

pub fn get_file_modification_time(path: &std::path::Path) -> Option<i64> {
    get_file_modification_time_result(path).ok()
}

/// Maps to CC `detectFileEncoding(filePath)`.
pub fn detect_file_encoding(path: &std::path::Path) -> FileEncoding {
    let fs = get_fs_implementation();
    let resolved = safe_resolve_path(fs.as_ref(), path);
    match crate::utils::file_read::detect_encoding_for_resolved_path(&resolved.resolved_path) {
        Ok(encoding) => encoding,
        Err(error) => {
            if crate::utils::errors::is_fs_inaccessible(&error) {
                crate::utils::debug::log_for_debugging_with_level(
                    &format!(
                        "detectFileEncoding failed for expected reason: {}",
                        crate::utils::errors::io_errno_code(&error).unwrap_or("undefined")
                    ),
                    crate::utils::debug::DebugLogLevel::Debug,
                );
            } else {
                crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            }
            FileEncoding::Utf8
        }
    }
}

/// Maps to CC `detectLineEndings(filePath, encoding)` (first 4096 bytes;
/// CRLF wins only when its count is strictly greater than bare LF).
pub fn detect_line_endings(path: &std::path::Path, encoding: FileEncoding) -> LineEndingType {
    let fs = get_fs_implementation();
    let resolved = safe_resolve_path(fs.as_ref(), path);
    let sample = fs.read_sync(&resolved.resolved_path, 4096);
    match sample {
        Ok(sample) => {
            let bytes = &sample.buffer[..sample.bytes_read];
            let content = match encoding {
                FileEncoding::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
                FileEncoding::Utf16Le => String::from_utf16_lossy(
                    &bytes
                        .chunks_exact(2)
                        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                        .collect::<Vec<_>>(),
                ),
            };
            crate::utils::file_read::detect_line_endings_for_string(&content)
        }
        Err(error) => {
            crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            LineEndingType::Lf
        }
    }
}

fn encode_text_content(content: &str, encoding: FileEncoding) -> Vec<u8> {
    match encoding {
        FileEncoding::Utf8 => content.as_bytes().to_vec(),
        FileEncoding::Utf16Le => content
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    }
}

fn write_and_flush(mut file: std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    file.write_all(bytes)?;
    file.sync_all()
}

/// `mode` applies to a file this call creates, as Node's `writeFileSync`
/// `mode` option does; the platforms without Unix modes ignore it.
fn set_creation_mode(options: &mut std::fs::OpenOptions, mode: Option<u32>) {
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = (options, mode);
}

fn sync_write_new(path: &std::path::Path, bytes: &[u8], mode: Option<u32>) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    set_creation_mode(&mut options, mode);
    let file = options.open(path)?;
    write_and_flush(file, bytes)
}

/// The direct write CC falls back to (`file.ts:452-476`), whose failure it
/// throws: `writeFileSync`'s `open` with the path, or its `write`, as the
/// filesystem implementation words them.
fn sync_write_no_follow(
    path: &std::path::Path,
    bytes: &[u8],
    mode: Option<u32>,
) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    set_creation_mode(&mut options, mode);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options
        .open(path)
        .map_err(|error| crate::utils::fs_operations::native_fs_error(error, "open", path, None))?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other(
            "refusing to write to a non-regular file",
        ));
    }
    write_and_flush(file, bytes)
        .map_err(|error| crate::utils::fs_operations::native_fs_error(error, "write", path, None))
}

/// The mode the temporary file is created with: CC's `options.mode` for a
/// new target (`file.ts:418-421`).
///
/// SECURITY DEVIATION: for an existing target CC creates the temporary file
/// with the default mode and copies the target's permissions onto it only
/// after the content is written and flushed (`file.ts:409-431`), so a private
/// file (a 0600 `~/.claude.json`) has a world-readable full copy beside it
/// for that long, and for good if the process dies before the rename. It is
/// created with the target's permission bits instead; the copy afterwards
/// still sets the target's full mode, as in CC.
fn temporary_file_mode(existing_permissions: Option<u32>, mode: Option<u32>) -> Option<u32> {
    match existing_permissions {
        Some(existing) => Some(existing & 0o777),
        None => mode,
    }
}

/// Maps to CC `writeFileSyncAndFlushDeprecated(...)` (`utils/file.ts:362-478`).
///
/// The temporary file is placed beside the destination and atomically renamed.
/// If that replacement fails, CC falls back to a flushed direct write. A direct
/// symlink target is resolved first so rename does not replace the link itself.
/// `mode` is CC's `options.mode`: a new file is created with it, an existing
/// one keeps its permissions.
pub fn write_file_sync_and_flush_deprecated(
    file_path: &std::path::Path,
    bytes: &[u8],
    mode: Option<u32>,
) -> std::io::Result<()> {
    let fs = get_fs_implementation();
    let target_path = fs
        .readlink_sync(file_path)
        .ok()
        .and_then(|target| {
            if crate::utils::fs_operations::native::is_absolute(&target) {
                Some(target)
            } else {
                crate::utils::fs_operations::native::resolve_path(
                    &crate::utils::fs_operations::native::dirname(file_path),
                    &target,
                )
                .ok()
            }
        })
        .inspect(|target| {
            crate::utils::debug::log_for_debugging(&format!(
                "Writing through symlink: {} -> {}",
                file_path.display(),
                target.display()
            ));
        })
        .unwrap_or_else(|| file_path.to_path_buf());
    write_file_sync_and_flush_to_target(&target_path, bytes, mode)
}

/// Security-preserving variant for a destination pinned by the caller after
/// permission evaluation. Unlike the source-shaped wrapper above, this does
/// not re-resolve a mutable symlink immediately before replacement.
pub fn write_file_sync_and_flush_to_target(
    target_path: &std::path::Path,
    bytes: &[u8],
    mode: Option<u32>,
) -> std::io::Result<()> {
    let fs = get_fs_implementation();
    // SECURITY DEVIATION: CC uses a predictable pid/timestamp name and opens
    // it with truncation. A pre-created symlink could redirect that write.
    // Use an unguessable adjacent name plus `create_new` so no existing path
    // (including a symlink) is ever followed.
    let temporary_path = std::path::PathBuf::from(format!(
        "{}.tmp.{}.{}",
        target_path.display(),
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));

    // CC `file.ts:391-404`: anything but ENOENT is thrown.
    let existing_permissions = match fs.stat_sync(target_path) {
        Ok(metadata) => Some(metadata.mode),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    // CC `file.ts:418-421`, `:464-467`: the mode only for a new file.
    let creation_mode = mode.filter(|_| existing_permissions.is_none());
    let atomic_result = (|| {
        sync_write_new(
            &temporary_path,
            bytes,
            temporary_file_mode(existing_permissions, mode),
        )?;
        if let Some(permissions) = existing_permissions.clone() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(
                    &temporary_path,
                    std::fs::Permissions::from_mode(permissions),
                )?;
            }
            #[cfg(windows)]
            {
                let mut attributes = std::fs::metadata(&temporary_path)?.permissions();
                attributes.set_readonly(permissions & 0o200 == 0);
                std::fs::set_permissions(&temporary_path, attributes)?;
            }
        }
        fs.rename_sync(&temporary_path, target_path)
    })();

    if let Err(error) = atomic_result {
        crate::utils::debug::log_for_debugging(&format!(
            "Atomic file write failed, falling back to direct write: {error}"
        ));
        let _ = fs.unlink_sync(&temporary_path);
        return sync_write_no_follow(target_path, bytes, creation_mode);
    }
    Ok(())
}

/// Maps to CC `writeTextContent(filePath, content, encoding, endings)`.
pub fn write_text_content(
    path: &std::path::Path,
    content: &str,
    encoding: FileEncoding,
    endings: LineEndingType,
) -> std::io::Result<()> {
    let text = text_with_line_endings(content, endings);
    write_file_sync_and_flush_deprecated(path, &encode_text_content(&text, encoding), None)
}

pub fn write_text_content_to_target(
    target_path: &std::path::Path,
    content: &str,
    encoding: FileEncoding,
    endings: LineEndingType,
) -> std::io::Result<()> {
    let text = text_with_line_endings(content, endings);
    write_file_sync_and_flush_to_target(target_path, &encode_text_content(&text, encoding), None)
}

fn text_with_line_endings(content: &str, endings: LineEndingType) -> String {
    if endings == LineEndingType::CrLf {
        content.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        content.to_string()
    }
}

/// Maps to CC `utils/file.ts:335-343#isDirEmpty`.
pub fn is_dir_empty(path: &std::path::Path) -> bool {
    match get_fs_implementation().is_dir_empty_sync(path) {
        Ok(empty) => empty,
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Maps to: CC `utils/file.ts:349-352` `readFileSyncCached`.
pub fn read_file_sync_cached(file_path: &std::path::Path) -> std::io::Result<String> {
    let (content, _) = crate::utils::file_read_cache::read_file(file_path)?;
    Ok(content)
}

/// Maps to CC `utils/file.ts#findSimilarFile`.
pub fn find_similar_file(file_path: &std::path::Path) -> Option<String> {
    use crate::utils::fs_operations::native;
    let fs = get_fs_implementation();
    let directory = native::dirname(file_path);
    let requested_stem = filename_without_extension(file_path);
    let entries = match fs.readdir_sync(&directory) {
        Ok(entries) => entries,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            }
            return None;
        }
    };
    entries.into_iter().find_map(|entry| {
        let name = entry.file_name();
        let candidate = native::join_path(&directory, std::path::Path::new(&name));
        (filename_without_extension(std::path::Path::new(&name)) == requested_stem
            && candidate.as_os_str() != file_path.as_os_str())
        .then(|| name.to_string_lossy().into_owned())
    })
}

fn filename_without_extension(path: &std::path::Path) -> std::ffi::OsString {
    use crate::utils::fs_operations::native;
    let name = native::basename(path);
    let extension = native::extname(path);
    let bytes = name.as_encoded_bytes();
    // Both boundaries come from ASCII Node path delimiters in the same native
    // string. No UTF-8/WTF-8 code point is split by removing the extension.
    unsafe {
        std::ffi::OsString::from_encoded_bytes_unchecked(
            bytes[..bytes.len() - extension.as_encoded_bytes().len()].to_vec(),
        )
    }
}

/// Maps to CC `utils/file.ts#suggestPathUnderCwd`.
///
/// CC awaits `realpath`/`stat`; this synchronous projection runs during the
/// existing synchronous Rust validation boundary and preserves the same path
/// predicates and return value. The parent is resolved with `fs/promises`
/// `realpath` (Win32 spelling, no NFC) so it compares against the Node-spelled
/// cwd on Windows too.
pub fn suggest_path_under_cwd(
    requested_path: &std::path::Path,
    cwd: &std::path::Path,
) -> Option<std::path::PathBuf> {
    use crate::utils::fs_operations::native;
    let cwd_parent = cwd.parent()?;
    let resolved_path = requested_path
        .parent()
        .and_then(|parent| native::realpath(parent).ok())
        .and_then(|parent| requested_path.file_name().map(|name| parent.join(name)))
        .unwrap_or_else(|| requested_path.to_path_buf());

    if resolved_path == cwd_parent
        || !resolved_path.starts_with(cwd_parent)
        || resolved_path.starts_with(cwd)
        || resolved_path == cwd
    {
        return None;
    }
    let relative = resolved_path.strip_prefix(cwd_parent).ok()?;
    let corrected = cwd.join(relative);
    std::fs::metadata(&corrected).ok().map(|_| corrected)
}

/// Maps to: CC `utils/file.ts` `FILE_NOT_FOUND_CWD_NOTE`.
pub const FILE_NOT_FOUND_CWD_NOTE: &str = "Note: your current working directory is";

/// Maps to CC `utils/file.ts:278-285` `isCompactLinePrefixEnabled()`.
pub fn is_compact_line_prefix_enabled() -> bool {
    // 3P default: killswitch off = compact format enabled. Cometix resolves the
    // killswitch from the source-controlled switch table instead of GrowthBook.
    !crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::CompactLinePrefixKillswitch,
    )
}

/// Format file content with line numbers for the model-visible Read result.
/// Maps to: CC `utils/file.ts:290-319` `addLineNumbers` — including raw
/// JavaScript `index + startLine` coercion after authoritative hook updates.
pub fn add_line_numbers(content: &str, start_line: &serde_json::Value) -> String {
    if content.is_empty() {
        return String::new();
    }
    let lines = content
        .split(['\n'])
        .map(|line| line.strip_suffix('\r').unwrap_or(line));
    if is_compact_line_prefix_enabled() {
        return lines
            .enumerate()
            .map(|(index, line)| {
                let number = match start_line {
                    serde_json::Value::Number(number) => ryu_js::Buffer::new()
                        .format(index as f64 + number.as_f64().unwrap_or(f64::NAN))
                        .to_string(),
                    serde_json::Value::Bool(value) => ryu_js::Buffer::new()
                        .format(index as f64 + f64::from(u8::from(*value)))
                        .to_string(),
                    serde_json::Value::Null => {
                        ryu_js::Buffer::new().format(index as f64).to_string()
                    }
                    serde_json::Value::String(value) => format!("{index}{value}"),
                    serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
                        format!("{index}{}", crate::utils::zod::js_string(start_line))
                    }
                };
                format!("{number}\t{line}")
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    lines
        .enumerate()
        .map(|(index, line)| {
            let num_str = match start_line {
                serde_json::Value::Number(number) => ryu_js::Buffer::new()
                    .format(index as f64 + number.as_f64().unwrap_or(f64::NAN))
                    .to_string(),
                serde_json::Value::Bool(value) => ryu_js::Buffer::new()
                    .format(index as f64 + f64::from(u8::from(*value)))
                    .to_string(),
                serde_json::Value::Null => ryu_js::Buffer::new().format(index as f64).to_string(),
                serde_json::Value::String(value) => format!("{index}{value}"),
                serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
                    format!("{index}{}", crate::utils::zod::js_string(start_line))
                }
            };
            // `numStr.length` and `padStart(6)` count UTF-16 code units; a
            // hook-rewritten string `startLine` can carry non-ASCII text.
            let length = num_str.encode_utf16().count();
            if length >= 6 {
                format!("{num_str}→{line}")
            } else {
                format!("{}{num_str}→{line}", " ".repeat(6 - length))
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Maps to: CC `utils/file.ts:155-170` `getDisplayPath` with
/// `getAbsoluteAndRelativePaths` (`:144-153`): `relative(getCwd(),
/// expandPath(path))` when that is non-empty and does not start with `..`
/// (cwd itself gives `""`, which falls through); else `~` and the rest when
/// the path as given starts with the home directory and a separator; else the
/// path as given. No realpath and no separator rewriting. `expandPath` throws
/// on a NUL byte, which would take the render down in CC; here that case just
/// skips the relative form.
pub fn get_display_path(path: &str) -> String {
    if !path.is_empty() {
        if let Ok(absolute) = crate::utils::path::expand_path(path, None) {
            let relative =
                crate::utils::path::node_path_relative(&crate::utils::cwd::get_cwd(), &absolute);
            if !relative.is_empty() && !relative.starts_with("..") {
                return relative;
            }
        }
    }
    let home = crate::utils::node_os::homedir()
        .to_string_lossy()
        .into_owned();
    if path.starts_with(&format!("{home}{}", std::path::MAIN_SEPARATOR)) {
        return format!("~{}", &path[home.len()..]);
    }
    path.to_string()
}

/// Normalize a file path for comparison, handling platform differences. On
/// Windows, normalizes path separators and converts to lowercase for
/// case-insensitive comparison.
///
/// Maps to: CC `utils/file.ts:560-577` `normalizePathForComparison`.
pub fn normalize_path_for_comparison(file_path: &std::path::Path) -> String {
    use crate::utils::fs_operations::path::SugarPath as _;

    // `path.normalize()` cleans up redundant separators and resolves `.` and
    // `..`.
    let mut normalized = file_path.normalize().to_string_lossy().into_owned();

    // On Windows, forward slashes become backslashes (`path.normalize` only
    // does that on actual Windows) and the path is lowercased (Windows paths
    // are case-insensitive).
    if crate::utils::platform::get_platform() == crate::utils::platform::Platform::Windows {
        normalized = normalized.replace('/', "\\").to_lowercase();
    }

    normalized
}

/// Compare two file paths for equality, handling Windows case-insensitivity.
///
/// Maps to: CC `utils/file.ts:579-584` `pathsEqual`.
pub fn paths_equal(path1: &std::path::Path, path2: &std::path::Path) -> bool {
    normalize_path_for_comparison(path1) == normalize_path_for_comparison(path2)
}

#[cfg(test)]
mod tests {
    #[test]
    fn filename_without_extension_matches_official_node_literal_names() {
        for (input, expected) in [
            ("a.ts", "a"),
            ("a.", "a"),
            (".env", ".env"),
            ("..foo", "."),
            ("...", ".."),
            ("..", ".."),
            (".", "."),
            ("dir/a.ts/", "a"),
            ("dir/.env.local", ".env"),
        ] {
            assert_eq!(
                super::filename_without_extension(std::path::Path::new(input)),
                std::ffi::OsString::from(expected),
                "{input}"
            );
        }
    }

    use super::*;
    use crate::utils::test_env::TEST_ENV_LOCK;

    #[cfg(unix)]
    #[test]
    fn flushed_atomic_write_follows_symlink_without_replacing_link() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let root = std::env::temp_dir().join(format!(
            "cometix-file-atomic-symlink-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let target = root.join("target.txt");
        let link = root.join("link.txt");
        std::fs::write(&target, "old").unwrap();
        let mut permissions = std::fs::metadata(&target).unwrap().permissions();
        permissions.set_mode(0o640);
        std::fs::set_permissions(&target, permissions).unwrap();
        symlink("target.txt", &link).unwrap();

        write_text_content(&link, "new\n", FileEncoding::Utf8, LineEndingType::Lf).unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new\n");
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert!(!std::fs::read_dir(&root).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp.")
        }));
        let _ = std::fs::remove_dir_all(root);
    }

    /// CC's `options.mode` creates a new file with it, on the atomic path and
    /// on the direct-write fallback, and leaves an existing file's
    /// permissions alone (`file.ts:418-431`, `:464-467`). 0o640 is not what
    /// the pinned umask gives a file created without a mode (0o644).
    #[cfg(unix)]
    #[test]
    fn flushed_atomic_write_applies_options_mode_only_to_a_new_file() {
        use std::os::unix::fs::PermissionsExt as _;
        struct RestoreUmask(libc::mode_t);
        impl Drop for RestoreUmask {
            fn drop(&mut self) {
                unsafe { libc::umask(self.0) };
            }
        }
        let _umask = RestoreUmask(unsafe { libc::umask(0o022) });
        let mode =
            |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let root = std::env::temp_dir().join(format!(
            "cometix-file-atomic-mode-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let created = root.join("created.json");
        write_file_sync_and_flush_deprecated(&created, b"{}", Some(0o640)).unwrap();
        assert_eq!(mode(&created), 0o640);
        let fallback = root.join("fallback.json");
        crate::utils::fs_operations::force_next_replace_file_atomic_failure_for_test();
        write_file_sync_and_flush_deprecated(&fallback, b"{}", Some(0o640)).unwrap();
        assert_eq!(std::fs::read_to_string(&fallback).unwrap(), "{}");
        assert_eq!(mode(&fallback), 0o640);

        let existing = root.join("existing.json");
        std::fs::write(&existing, "old").unwrap();
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o604)).unwrap();
        write_file_sync_and_flush_deprecated(&existing, b"kept", Some(0o640)).unwrap();
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "kept");
        assert_eq!(mode(&existing), 0o604);

        // The temporary file is born with the target's permission bits, so
        // a private target never has a readable copy beside it.
        assert_eq!(temporary_file_mode(Some(0o100600), None), Some(0o600));
        assert_eq!(
            temporary_file_mode(Some(0o100600), Some(0o640)),
            Some(0o600)
        );
        assert_eq!(temporary_file_mode(None, Some(0o640)), Some(0o640));
        assert_eq!(temporary_file_mode(None, None), None);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_follows_dangling_direct_symlink_and_creates_target() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!(
            "cometix-file-atomic-dangling-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let target = root.join("created-target.txt");
        let link = root.join("link.txt");
        symlink("created-target.txt", &link).unwrap();

        write_text_content(&link, "created", FileEncoding::Utf8, LineEndingType::Lf).unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_to_string(target).unwrap(), "created");
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn exclusive_temp_and_no_follow_fallback_reject_precreated_symlinks() {
        use std::os::unix::fs::symlink;
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-file-atomic-hostile-links-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let victim = root.join("victim.txt");
        let hostile_temp = root.join("hostile.tmp");
        std::fs::write(&victim, "safe").unwrap();
        symlink(&victim, &hostile_temp).unwrap();
        assert_eq!(
            sync_write_new(&hostile_temp, b"attacker", None)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "safe");

        let hostile_target = root.join("target-link.txt");
        symlink(&victim, &hostile_target).unwrap();
        crate::utils::fs_operations::force_next_replace_file_atomic_failure_for_test();
        assert!(write_file_sync_and_flush_to_target(&hostile_target, b"attacker", None).is_err());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "safe");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn atomic_replace_failure_falls_back_to_flushed_direct_write() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-file-atomic-fallback-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let target = root.join("target.txt");
        std::fs::write(&target, "old").unwrap();
        crate::utils::fs_operations::force_next_replace_file_atomic_failure_for_test();

        write_text_content(&target, "new", FileEncoding::Utf8, LineEndingType::Lf).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert!(!std::fs::read_dir(&root).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp.")
        }));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn concurrent_reader_observes_only_complete_atomic_versions() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};
        let root = std::env::temp_dir().join(format!(
            "cometix-file-atomic-reader-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let target = root.join("target.txt");
        let first = "a".repeat(8192);
        let second = "b".repeat(16384);
        std::fs::write(&target, &first).unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let invalid = Arc::new(Mutex::new(None::<usize>));
        let reader_target = target.clone();
        let reader_stopped = Arc::clone(&stopped);
        let reader_invalid = Arc::clone(&invalid);
        let first_len = first.len();
        let second_len = second.len();
        let reader = std::thread::spawn(move || {
            while !reader_stopped.load(Ordering::Acquire) {
                if let Ok(bytes) = std::fs::read(&reader_target) {
                    if !((bytes.len() == first_len && bytes.iter().all(|byte| *byte == b'a'))
                        || (bytes.len() == second_len && bytes.iter().all(|byte| *byte == b'b')))
                    {
                        *reader_invalid.lock().unwrap() = Some(bytes.len());
                        break;
                    }
                }
            }
        });
        for index in 0..40 {
            let content = if index % 2 == 0 { &second } else { &first };
            write_text_content(&target, content, FileEncoding::Utf8, LineEndingType::Lf).unwrap();
        }
        stopped.store(true, Ordering::Release);
        reader.join().unwrap();
        assert_eq!(*invalid.lock().unwrap(), None);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn failed_atomic_and_direct_write_cleans_temporary_file() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "cometix-file-atomic-cleanup-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let target = root.join("target-dir");
        std::fs::create_dir_all(&target).unwrap();
        crate::utils::fs_operations::force_next_replace_file_atomic_failure_for_test();

        assert!(
            write_text_content(&target, "new", FileEncoding::Utf8, LineEndingType::Lf).is_err()
        );
        assert!(!std::fs::read_dir(&root).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp.")
        }));
        let _ = std::fs::remove_dir_all(root);
    }

    /// Maps to: CC `utils/file.ts:565-577` — `path.normalize` comes first on
    /// every platform: `.` and `..` resolve, repeated separators collapse, and
    /// one trailing separator survives, so `pathsEqual` tells it apart.
    #[test]
    fn normalize_path_for_comparison_applies_node_path_normalize() {
        let (lib, lib_slash) = if cfg!(windows) {
            (r"\repo\vendor\lib", r"\repo\vendor\lib\")
        } else {
            ("/repo/vendor/lib", "/repo/vendor/lib/")
        };
        assert_eq!(
            normalize_path_for_comparison(std::path::Path::new("/repo//vendor/./pkg/../lib")),
            lib
        );
        assert_eq!(
            normalize_path_for_comparison(std::path::Path::new("/repo/vendor/lib/")),
            lib_slash
        );
        assert!(paths_equal(
            std::path::Path::new("/repo/vendor/pkg/../lib"),
            std::path::Path::new("/repo//vendor/lib")
        ));
        assert!(!paths_equal(
            std::path::Path::new("/repo/vendor/lib/"),
            std::path::Path::new("/repo/vendor/lib")
        ));
    }

    /// Maps to: CC `utils/file.ts:572-574` — on Windows the normalized path
    /// takes backslashes and is lowercased, so a drive letter or a directory
    /// spelled in another case is the same path.
    #[cfg(windows)]
    #[test]
    fn normalize_path_for_comparison_folds_windows_case_and_separators() {
        assert_eq!(
            normalize_path_for_comparison(std::path::Path::new(r"C:\Proj/Vendor\..\Lib")),
            r"c:\proj\lib"
        );
        assert!(paths_equal(
            std::path::Path::new(r"C:\Proj\vendor\lib"),
            std::path::Path::new("c:/proj/Vendor/LIB")
        ));
    }
}

#[cfg(all(test, unix))]
mod phase_tp_f_tests {
    use super::*;

    /// CC `file.ts:452-476`: the direct write's failure is Node's, its
    /// `code` kept — an `ENOSPC` or `EROFS` does not lose its code to the
    /// message wrapping, so a caller reading `code` still sees it.
    #[test]
    fn a_direct_write_failure_keeps_its_errno_code_like_official() {
        let path = std::path::Path::new("/tp-f/target.txt");
        let no_space = crate::utils::fs_operations::native_fs_error(
            std::io::Error::from_raw_os_error(libc::ENOSPC),
            "write",
            path,
            None,
        );
        assert_eq!(
            crate::utils::errors::io_errno_code(&no_space),
            Some("ENOSPC")
        );
        assert_eq!(
            no_space.to_string(),
            "ENOSPC: no space left on device, write"
        );
        let read_only = crate::utils::fs_operations::native_fs_error(
            std::io::Error::from_raw_os_error(libc::EROFS),
            "open",
            path,
            None,
        );
        assert_eq!(
            crate::utils::errors::io_errno_code(&read_only),
            Some("EROFS")
        );
        assert_eq!(
            read_only.to_string(),
            "EROFS: read-only file system, open '/tp-f/target.txt'"
        );

        // A real refusal through the same fallback: a read-only file.
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "cometix-tp-f-direct-write-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("ro.txt");
        std::fs::write(&file, "keep").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o444)).unwrap();
        let result = sync_write_no_follow(&file, b"new", None);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        // Root writes past a read-only mode.
        if unsafe { libc::geteuid() } != 0 {
            let error = result.unwrap_err();
            assert_eq!(crate::utils::errors::io_errno_code(&error), Some("EACCES"));
            assert_eq!(
                error.to_string(),
                format!("EACCES: permission denied, open '{}'", file.display())
            );
        }
    }
}
