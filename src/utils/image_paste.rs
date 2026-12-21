//! Maps to: CC `utils/imagePaste.ts`.
//!
//! `get_image_from_clipboard` serves the user-bound `chat:imagePaste` action
//! and a paste's clipboard check; the path helpers (`:308-416`) serve
//! `usePasteHandler`'s image-path pastes. They read the clipboard and files
//! through platform tools, perform no network access, and write no
//! session/config state.

use crate::utils::string_utils::JsTrim;
use base64::Engine as _;
use std::path::Path;
use std::process::Command;

/// Maps to: CC `imagePaste.ts:29-30`: characters past which text counts as
/// a large paste.
pub const PASTE_THRESHOLD: usize = 800;

/// Maps to: CC `ImageWithDimensions` (`:90-94`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardImage {
    pub base64: String,
    pub media_type: String,
    /// Maps to: CC `getImageFromClipboard()` resized-image metadata.
    pub dimensions: Option<crate::utils::image_resizer::ImageDimensions>,
}

fn prepare_image_bytes(bytes: Vec<u8>, media_type: &str) -> ClipboardImage {
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    if let Ok(resized) = crate::utils::image_resizer::maybe_resize_and_downsample_image_base64(
        &encoded,
        Some(media_type),
    ) {
        return ClipboardImage {
            base64: crate::utils::image_resizer::resize_result_base64(&resized),
            media_type: resized.media_type,
            dimensions: resized.dimensions,
        };
    }
    ClipboardImage {
        base64: encoded,
        media_type: media_type.to_string(),
        dimensions: None,
    }
}

#[cfg(target_os = "windows")]
fn prepare_image_base64(data: String, media_type: &str) -> ClipboardImage {
    if let Ok(resized) = crate::utils::image_resizer::maybe_resize_and_downsample_image_base64(
        &data,
        Some(media_type),
    ) {
        return ClipboardImage {
            base64: crate::utils::image_resizer::resize_result_base64(&resized),
            media_type: resized.media_type,
            dimensions: resized.dimensions,
        };
    }
    ClipboardImage {
        base64: data,
        media_type: media_type.to_string(),
        dimensions: None,
    }
}

pub fn get_image_from_clipboard() -> Option<ClipboardImage> {
    // Tests never read the host clipboard (osascript, PowerShell, xclip).
    if cfg!(test) {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        return macos_clipboard_image();
    }
    #[cfg(target_os = "windows")]
    {
        return windows_clipboard_image();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        return unix_clipboard_image();
    }
    #[allow(unreachable_code)]
    None
}

#[cfg(target_os = "macos")]
fn macos_clipboard_image() -> Option<ClipboardImage> {
    for (class, media_type) in [("PNGf", "image/png"), ("JPEG", "image/jpeg")] {
        let script =
            format!("try\nreturn the clipboard as «class {class}»\non error\nreturn \"\"\nend try");
        let mut command = Command::new("osascript");
        // CC inherits process.env (execa default); the carrier is its counterpart.
        crate::utils::subprocess_env::apply_process_env_std(&mut command);
        let output = command.args(["-e", &script]).output().ok()?;
        if !output.status.success() {
            continue;
        }
        let rendered = String::from_utf8_lossy(&output.stdout);
        let Some(data_start) = rendered.find(class).map(|index| index + class.len()) else {
            continue;
        };
        let hex = rendered[data_start..]
            .chars()
            .take_while(|ch| ch.is_ascii_hexdigit())
            .collect::<String>();
        if hex.len() < 2 || hex.len() % 2 != 0 {
            continue;
        }
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&hex[index..index + 2], 16))
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        return Some(prepare_image_bytes(bytes, media_type));
    }
    None
}

#[cfg(target_os = "windows")]
fn windows_clipboard_image() -> Option<ClipboardImage> {
    let script = r#"Add-Type -AssemblyName System.Windows.Forms; Add-Type -AssemblyName System.Drawing; $i=[Windows.Forms.Clipboard]::GetImage(); if($null -ne $i){$m=New-Object IO.MemoryStream; $i.Save($m,[Drawing.Imaging.ImageFormat]::Png); [Convert]::ToBase64String($m.ToArray())}"#;
    let mut command = Command::new("powershell.exe");
    // CC inherits process.env (execa default); the carrier is its counterpart.
    crate::utils::subprocess_env::apply_process_env_std(&mut command);
    let output = command
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .ok()?;
    let data = String::from_utf8(output.stdout).ok()?.trim().to_string();
    (!data.is_empty()).then(|| prepare_image_base64(data, "image/png"))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn unix_clipboard_image() -> Option<ClipboardImage> {
    for (program, args, media_type) in [
        (
            "wl-paste",
            vec!["--no-newline", "--type", "image/png"],
            "image/png",
        ),
        (
            "wl-paste",
            vec!["--no-newline", "--type", "image/jpeg"],
            "image/jpeg",
        ),
        (
            "xclip",
            vec!["-selection", "clipboard", "-t", "image/png", "-o"],
            "image/png",
        ),
    ] {
        let mut command = Command::new(program);
        // CC inherits process.env (execa default); the carrier is its counterpart.
        crate::utils::subprocess_env::apply_process_env_std(&mut command);
        let Ok(output) = command.args(args).output() else {
            continue;
        };
        if output.status.success() && !output.stdout.is_empty() {
            return Some(prepare_image_bytes(output.stdout, media_type));
        }
    }
    None
}

/// Maps to: CC `getClipboardCommands().commands.getPath` (`:31-88`), keyed on
/// `process.platform` (anything else takes the linux entry).
fn clipboard_get_path_command() -> &'static str {
    if cfg!(target_os = "macos") {
        "osascript -e 'get POSIX path of (the clipboard as «class furl»)'"
    } else if cfg!(target_os = "windows") {
        "powershell -NoProfile -Command \"Get-Clipboard\""
    } else {
        "xclip -selection clipboard -t text/plain -o 2>/dev/null || wl-paste 2>/dev/null"
    }
}

/// Maps to: CC `getImagePathFromClipboard` (`:276-292`): the clipboard's text
/// (a copied file's path on macOS), run as execa `shell: true` with
/// `reject: false`.
pub fn get_image_path_from_clipboard() -> Option<String> {
    // Tests never read the host clipboard.
    if cfg!(test) {
        return None;
    }
    let (shell, shell_flag) = if cfg!(target_os = "windows") {
        ("cmd", "/C")
    } else {
        ("/bin/sh", "-c")
    };
    let mut command = Command::new(shell);
    // CC inherits process.env (execa default); the carrier is its counterpart.
    crate::utils::subprocess_env::apply_process_env_std(&mut command);
    let output = match command
        .args([shell_flag, clipboard_get_path_command()])
        .output()
    {
        Ok(output) => output,
        Err(error) => {
            crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            return None;
        }
    };
    // execa strips the final newline; `!result.stdout` then `.trim()`.
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stdout = stdout.strip_suffix('\n').unwrap_or(&stdout);
    let stdout = stdout.strip_suffix('\r').unwrap_or(stdout);
    if !output.status.success() || stdout.is_empty() {
        return None;
    }
    Some(stdout.js_trim().to_string())
}

/// Maps to: CC `IMAGE_EXTENSION_REGEX` (`:301`) `/\.(png|jpe?g|gif|webp)$/i`.
fn has_image_extension(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

/// Maps to: CC `removeOuterQuotes` (`:308-316`).
fn remove_outer_quotes(text: &str) -> &str {
    let quoted = (text.starts_with('"') && text.ends_with('"'))
        || (text.starts_with('\'') && text.ends_with('\''));
    if !quoted {
        return text;
    }
    // `slice(1, -1)`: a lone quote leaves nothing.
    text.get(1..text.len().saturating_sub(1)).unwrap_or("")
}

/// Maps to: CC `stripBackslashEscapes` (`:324-347`). Off Windows, `\\` is a
/// literal backslash and `\` before any other character but a line
/// terminator (JS `.`) is a shell escape. CC protects the doubled ones with a
/// salted placeholder across two global replaces; one left-to-right scan
/// gives the same result, the leftmost pairs taken first.
fn strip_backslash_escapes(path: &str) -> String {
    if cfg!(target_os = "windows") {
        return path.to_string();
    }
    let mut out = String::with_capacity(path.len());
    let mut chars = path.chars().peekable();
    while let Some(character) = chars.next() {
        if character != '\\' {
            out.push(character);
            continue;
        }
        match chars.peek().copied() {
            Some('\\') => {
                chars.next();
                out.push('\\');
            }
            Some(next) if !matches!(next, '\n' | '\r' | '\u{2028}' | '\u{2029}') => {
                chars.next();
                out.push(next);
            }
            _ => out.push('\\'),
        }
    }
    out
}

/// Maps to: CC `isImageFilePath` (`:354-358`).
pub fn is_image_file_path(text: &str) -> bool {
    has_image_extension(&strip_backslash_escapes(remove_outer_quotes(
        text.js_trim(),
    )))
}

/// Maps to: CC `asImageFilePath` (`:365-374`).
pub fn as_image_file_path(text: &str) -> Option<String> {
    let unescaped = strip_backslash_escapes(remove_outer_quotes(text.js_trim()));
    has_image_extension(&unescaped).then_some(unescaped)
}

/// Maps to: CC `ImageWithDimensions & { path: string }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageFromPath {
    pub path: String,
    pub image: ClipboardImage,
}

/// Maps to: CC `tryReadImageFromPath` (`:381-416`), run off the render
/// thread by its caller. `Ok(None)` is CC's `null`; `Err` is the promise
/// rejecting — a BMP conversion or a resize that throws, which CC does not
/// catch here.
pub fn try_read_image_from_path(text: &str) -> anyhow::Result<Option<ImageFromPath>> {
    let Some(image_path) = as_image_file_path(text) else {
        return Ok(None);
    };
    let fs = crate::utils::fs_operations::get_fs_implementation();
    let read = if crate::utils::fs_operations::native::is_absolute(Path::new(&image_path)) {
        fs.read_file_bytes_sync(Path::new(&image_path)).map(Some)
    } else {
        // VSCode's terminal pastes only the file name of a Cmd+V'd image:
        // match it against the clipboard's file.
        match get_image_path_from_clipboard() {
            Some(clipboard_path)
                if crate::utils::fs_operations::native::basename(Path::new(&clipboard_path))
                    .to_string_lossy()
                    == image_path =>
            {
                fs.read_file_bytes_sync(Path::new(&clipboard_path))
                    .map(Some)
            }
            _ => Ok(None),
        }
    };
    let mut image_buffer = match read {
        Ok(Some(buffer)) => buffer,
        Ok(None) => return Ok(None),
        Err(error) => {
            crate::utils::log::log_error(crate::utils::log::LogError::new(error.to_string()));
            return Ok(None);
        }
    };
    if image_buffer.is_empty() {
        crate::utils::debug::log_for_debugging_with_level(
            &format!("Image file is empty: {image_path}"),
            crate::utils::debug::DebugLogLevel::Warn,
        );
        return Ok(None);
    }

    // BMP is not supported by the API: CC converts it to PNG (sharp).
    if image_buffer.len() >= 2 && image_buffer[0] == 0x42 && image_buffer[1] == 0x4d {
        image_buffer = bmp_to_png(&image_buffer)?;
    }

    let ext = crate::utils::fs_operations::native::extname(Path::new(&image_path))
        .to_string_lossy()
        .trim_start_matches('.')
        .to_lowercase();
    let ext = if ext.is_empty() {
        "png".to_string()
    } else {
        ext
    };
    let resized = crate::utils::image_resizer::maybe_resize_and_downsample_image_buffer(
        &image_buffer,
        image_buffer.len(),
        &ext,
    )?;
    let base64 = base64::engine::general_purpose::STANDARD.encode(&resized.buffer);
    // `detectImageFormatFromBase64` decodes the base64 it was handed, so the
    // resized bytes themselves are read.
    let media_type = crate::utils::image_resizer::detect_image_format_from_buffer(&resized.buffer);
    Ok(Some(ImageFromPath {
        path: image_path,
        image: ClipboardImage {
            base64,
            media_type,
            dimensions: resized.dimensions,
        },
    }))
}

/// Maps to: CC `sharp(imageBuffer).png().toBuffer()` (the `image` crate's
/// `bmp` feature); a file that does not decode errs, as sharp throws.
fn bmp_to_png(bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
    let decoded = image::load_from_memory_with_format(bytes, image::ImageFormat::Bmp)?;
    let mut out = std::io::Cursor::new(Vec::new());
    decoded.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}
