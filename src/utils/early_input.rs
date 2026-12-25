//! Maps to: CC `utils/earlyInput.ts`: what is typed between `cometix` and the
//! prompt appearing, kept for the prompt instead of lost.
//!
//! Capture starts in `entrypoints/cli.rs` and stops before any interactive
//! render loop reads the terminal, as CC's stops when Ink's App mounts
//! (`ink/components/App.tsx:292-295`). The reader polls with a short timeout
//! so stopping can wait for it: no read of this thread may race the render
//! loop's.
//!
//! The render loop here starts earlier than CC's Ink does: it already draws
//! "Loading commands…" and `--resume`'s "Resuming conversation…", which CC
//! shows no Ink frame for, so its capture is still on then. Those screens
//! mount [`EarlyInputCollector`], which keeps what is typed in the same
//! buffer.
//!
//! @cometix offset: unix only. Windows console input is not captured.
//! `seedEarlyInput` (for the deep link's `--prefill`), `hasEarlyInput` and
//! `isCapturingEarlyInput` have no caller in this port.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// Maps to: CC `earlyInputBuffer`.
static BUFFER: Mutex<String> = Mutex::new(String::new());

/// Ctrl+D ended the capture; nothing typed after it is kept.
static ENDED: AtomicBool = AtomicBool::new(false);

struct Capture {
    stop: Arc<AtomicBool>,
    reader: std::thread::JoinHandle<()>,
}

/// Maps to: CC `isCapturing` and `readableHandler`.
static CAPTURE: Mutex<Option<Capture>> = Mutex::new(None);

/// What a chunk asks of the capture.
#[derive(Debug, PartialEq, Eq)]
enum ChunkOutcome {
    Continue,
    /// Ctrl+D.
    Stop,
    /// Ctrl+C.
    Exit,
}

/// Maps to: CC `startCapturingEarlyInput()`: only with a terminal on stdin,
/// and not for `-p`, where raw mode would turn Ctrl+C off.
pub fn start_capturing_early_input(args: &[String]) {
    #[cfg(unix)]
    {
        use std::io::IsTerminal as _;
        let mut capture = CAPTURE.lock().unwrap_or_else(PoisonError::into_inner);
        if !std::io::stdin().is_terminal()
            || capture.is_some()
            || args.iter().any(|arg| arg == "-p" || arg == "--print")
        {
            return;
        }
        BUFFER
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        ENDED.store(false, Ordering::Release);
        if !enter_raw_mode() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let reader_stop = Arc::clone(&stop);
        let reader = std::thread::Builder::new()
            .name("cometix-early-input".to_string())
            .spawn(move || read_until_stopped(&reader_stop));
        if let Ok(reader) = reader {
            *capture = Some(Capture { stop, reader });
        }
    }
    #[cfg(not(unix))]
    let _ = args;
}

/// The terminal's mode before the capture, while the capture's raw mode is
/// on.
#[cfg(unix)]
static ORIGINAL_MODE: Mutex<Option<libc::termios>> = Mutex::new(None);

/// `process.stdin.setRawMode(true)` as libuv sets it (`uv_tty_set_mode`,
/// `UV_TTY_MODE_RAW`): unlike crossterm's `cfmakeraw`, output processing
/// stays on, so what a subcommand prints during the capture still ends its
/// lines.
#[cfg(unix)]
fn enter_raw_mode() -> bool {
    // SAFETY: a zeroed termios is filled by `tcgetattr` before use.
    let mut original: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: fd 0 and a valid termios.
    if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut original) } != 0 {
        return false;
    }
    let mut raw = original;
    raw.c_iflag &= !(libc::BRKINT | libc::ICRNL | libc::INPCK | libc::ISTRIP | libc::IXON);
    raw.c_cflag |= libc::CS8;
    raw.c_lflag &= !(libc::ECHO | libc::ICANON | libc::IEXTEN | libc::ISIG);
    raw.c_cc[libc::VMIN] = 1;
    raw.c_cc[libc::VTIME] = 0;
    // SAFETY: fd 0 and a valid termios.
    if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSADRAIN, &raw) } != 0 {
        return false;
    }
    *ORIGINAL_MODE.lock().unwrap_or_else(PoisonError::into_inner) = Some(original);
    static AT_EXIT: std::sync::Once = std::sync::Once::new();
    AT_EXIT.call_once(|| {
        extern "C" fn restore_at_exit() {
            restore_mode();
        }
        // SAFETY: a plain `extern "C"` function with no arguments.
        unsafe { libc::atexit(restore_at_exit) };
    });
    true
}

/// Back to the mode before the capture. Node resets its terminal at exit; a
/// Rust process that ends with the capture on gets this from `atexit`.
#[cfg(unix)]
fn restore_mode() {
    let original = ORIGINAL_MODE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some(original) = original {
        // SAFETY: fd 0 and the termios read from it.
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &original) };
    }
}

#[cfg(unix)]
fn read_until_stopped(stop: &AtomicBool) {
    let mut pending = Vec::<u8>::new();
    let mut chunk = [0u8; 4096];
    while !stop.load(Ordering::Acquire) {
        let mut poll = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd, alive for the call.
        let ready = unsafe { libc::poll(&mut poll, 1, 20) };
        if ready <= 0 || stop.load(Ordering::Acquire) {
            continue;
        }
        // SAFETY: `chunk` is valid for its length.
        let read =
            unsafe { libc::read(libc::STDIN_FILENO, chunk.as_mut_ptr().cast(), chunk.len()) };
        if read <= 0 {
            return;
        }
        pending.extend_from_slice(&chunk[..read as usize]);
        // `setEncoding('utf8')`: a character split across reads waits for
        // the rest.
        let complete = match std::str::from_utf8(&pending) {
            Ok(_) => pending.len(),
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            Err(_) => pending.len(),
        };
        let text = String::from_utf8_lossy(&pending[..complete]).into_owned();
        pending.drain(..complete);
        let outcome = process_chunk(
            &text,
            &mut BUFFER.lock().unwrap_or_else(PoisonError::into_inner),
        );
        match outcome {
            ChunkOutcome::Continue => {}
            ChunkOutcome::Stop => {
                ENDED.store(true, Ordering::Release);
                return;
            }
            // `process.exit(130)`: the shutdown machinery is not up yet.
            ChunkOutcome::Exit => crate::utils::graceful_shutdown::force_exit(130),
        }
    }
}

/// Maps to: CC `processChunk(str)`.
fn process_chunk(text: &str, buffer: &mut String) -> ChunkOutcome {
    let mut chars = text.chars().peekable();
    while let Some(char) = chars.next() {
        let code = char as u32;
        match code {
            3 => return ChunkOutcome::Exit,
            4 => return ChunkOutcome::Stop,
            // Backspace removes the last grapheme cluster.
            127 | 8 => {
                let last = crate::utils::intl::last_grapheme(buffer).len();
                let remove = if last == 0 {
                    buffer.chars().next_back().map_or(0, char::len_utf8)
                } else {
                    last
                };
                buffer.truncate(buffer.len() - remove);
            }
            // An escape sequence (arrows, function keys, focus reports) runs
            // to its first byte in `@`..=`~`. As in CC, the `[` of a CSI
            // sequence is such a byte.
            27 => {
                while let Some(next) = chars.next() {
                    if (64..=126).contains(&(next as u32)) {
                        break;
                    }
                }
            }
            13 => buffer.push('\n'),
            code if code < 32 && code != 9 && code != 10 => {}
            _ => buffer.push(char),
        }
    }
    ChunkOutcome::Continue
}

/// Maps to: CC `stopCapturingEarlyInput()`. CC leaves raw mode on for Ink to
/// take over; here the mode goes back first, so the render loop's
/// `enable_raw_mode` saves, and at its end restores, the terminal's own.
pub fn stop_capturing_early_input() {
    let capture = CAPTURE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some(capture) = capture {
        capture.stop.store(true, Ordering::Release);
        let _ = capture.reader.join();
        #[cfg(unix)]
        restore_mode();
    }
}

/// Maps to: CC `consumeEarlyInput()`: the text typed so far, trimmed.
pub fn consume_early_input() -> String {
    use crate::utils::string_utils::JsTrim as _;
    stop_capturing_early_input();
    ENDED.store(true, Ordering::Release);
    let mut buffer = BUFFER.lock().unwrap_or_else(PoisonError::into_inner);
    let input = buffer.js_trim().to_string();
    buffer.clear();
    input
}

/// Rust-only: [`process_chunk`] for a key the render loop has already
/// parsed. An escape sequence arrives as one key and keeps nothing.
fn collect_event(event: &iocraft::TerminalEvent) -> ChunkOutcome {
    use iocraft::{KeyCode, KeyEventKind, KeyModifiers, TerminalEvent};
    let text = match event {
        TerminalEvent::Key(key) if key.kind != KeyEventKind::Release => match key.code {
            KeyCode::Char(char) if key.modifiers.contains(KeyModifiers::CONTROL) => {
                match char.to_ascii_lowercase() {
                    'c' => "\x03".to_string(),
                    'd' => "\x04".to_string(),
                    _ => return ChunkOutcome::Continue,
                }
            }
            KeyCode::Char(char) => char.to_string(),
            KeyCode::Enter => "\r".to_string(),
            KeyCode::Tab => "\t".to_string(),
            KeyCode::Backspace => "\x7f".to_string(),
            _ => return ChunkOutcome::Continue,
        },
        // No bracketed paste is on during CC's capture: a paste is its text.
        TerminalEvent::Paste(text) => text.clone(),
        _ => return ChunkOutcome::Continue,
    };
    process_chunk(
        &text,
        &mut BUFFER.lock().unwrap_or_else(PoisonError::into_inner),
    )
}

/// Rust-only: keeps what is typed while a startup screen that CC draws no
/// Ink frame for is up (see the module docs). Renders nothing.
#[iocraft::component]
pub fn EarlyInputCollector(mut hooks: iocraft::Hooks) -> impl Into<iocraft::AnyElement<'static>> {
    use iocraft::prelude::*;
    hooks.use_terminal_events(|event| {
        if ENDED.load(Ordering::Acquire) {
            return;
        }
        match collect_event(&event) {
            ChunkOutcome::Continue => {}
            ChunkOutcome::Stop => ENDED.store(true, Ordering::Release),
            ChunkOutcome::Exit => crate::utils::graceful_shutdown::force_exit(130),
        }
    });
    element! { View }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_keep_text_and_drop_keys_like_official() {
        let run = |text: &str| {
            let mut buffer = String::new();
            let outcome = process_chunk(text, &mut buffer);
            (buffer, outcome)
        };
        assert_eq!(run("fix\rtests").0, "fix\ntests");
        // `[` is already in `@`..=`~`, so CC's skip ends there and an arrow
        // key's letter is kept.
        assert_eq!(run("ab\x1b[A\x1bOc\td").0, "abAc\td");
        assert_eq!(run("café👍\x7f\x7f").0, "caf");
        assert_eq!(run("x\x01y").0, "xy");
        assert_eq!(run("a\x04b"), ("a".to_string(), ChunkOutcome::Stop));
        assert_eq!(run("a\x03b"), ("a".to_string(), ChunkOutcome::Exit));
    }

    #[test]
    fn parsed_keys_map_to_the_bytes_the_capture_would_read() {
        use iocraft::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, TerminalEvent};
        let key = |code, modifiers| {
            let mut event = KeyEvent::new(KeyEventKind::Press, code);
            event.modifiers = modifiers;
            TerminalEvent::Key(event)
        };
        BUFFER.lock().unwrap().clear();
        for event in [
            key(KeyCode::Char('h'), KeyModifiers::NONE),
            key(KeyCode::Char('x'), KeyModifiers::NONE),
            key(KeyCode::Backspace, KeyModifiers::NONE),
            key(KeyCode::Up, KeyModifiers::NONE),
            key(KeyCode::Char('i'), KeyModifiers::NONE),
            key(KeyCode::Enter, KeyModifiers::NONE),
            TerminalEvent::Paste("there".into()),
        ] {
            assert_eq!(collect_event(&event), ChunkOutcome::Continue);
        }
        assert_eq!(*BUFFER.lock().unwrap(), "hi\nthere");
        let ctrl = |char| key(KeyCode::Char(char), KeyModifiers::CONTROL);
        assert_eq!(collect_event(&ctrl('d')), ChunkOutcome::Stop);
        assert_eq!(collect_event(&ctrl('c')), ChunkOutcome::Exit);
        BUFFER.lock().unwrap().clear();
    }
}
