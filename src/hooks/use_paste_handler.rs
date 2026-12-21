//! Maps to: CC `hooks/usePasteHandler.ts`.
//!
//! BaseTextInput's paste detection: text from a bracketed paste (iocraft's
//! `TerminalEvent::Paste`, CC's `keypress.isPasted`), any input longer than
//! `PASTE_THRESHOLD`, or one that names an image file is gathered into
//! chunks until `PASTE_COMPLETION_TIMEOUT_MS` passes with nothing more, then
//! handed on: image paths read as images (`onImagePaste`), the rest as text
//! (`onPaste`). Every input in that window joins the paste, Enter included
//! (its `input` is empty), as in CC. An empty paste on macOS — a Cmd+V of an
//! image in most terminals — checks the clipboard for an image instead.
//!
//! Timers: CC's resettable `setTimeout(100)` and `useDebounceCallback(…, 50)`
//! become deadlines polled while one is set (PORTING.md `Resettable one-shot
//! JS timer → deadline poll`): every 25 ms for the paste, so it completes in
//! [100, 125) ms after the last chunk, and every 12 ms for the clipboard
//! check, [50, 62) ms after the last request. File and clipboard reads run on
//! a thread and come back through a channel to this hook's future (PORTING
//! Contract C). The future and the poll end with the component, as CC's
//! `isMountedRef` stops a check of an unmounted one.
//!
//! crossterm delivers a bracketed paste as one event and other text one key
//! at a time, so the `input.length > PASTE_THRESHOLD` branch, CC's guard for
//! Node's batched stdin reads, is written as CC has it but no event this port
//! receives reaches it.

use crate::utils::image_paste::{
    ClipboardImage, ImageFromPath, PASTE_THRESHOLD, get_image_from_clipboard, is_image_file_path,
    try_read_image_from_path,
};
use crate::utils::image_resizer::ImageDimensions;
use crate::utils::platform::{Platform, get_platform};
use crate::utils::string_utils::JsTrim;
use iocraft::prelude::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

const CLIPBOARD_CHECK_DEBOUNCE_MS: u64 = 50;
const PASTE_COMPLETION_TIMEOUT_MS: u64 = 100;
const PASTE_POLL: Duration = Duration::from_millis(PASTE_COMPLETION_TIMEOUT_MS / 4);
const CLIPBOARD_POLL: Duration = Duration::from_millis(CLIPBOARD_CHECK_DEBOUNCE_MS / 4);

/// CC `onImagePaste(base64Image, mediaType?, filename?, dimensions?,
/// sourcePath?)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PastedImage {
    pub base64: String,
    pub media_type: Option<String>,
    pub filename: Option<String>,
    pub dimensions: Option<ImageDimensions>,
    pub source_path: Option<String>,
}

/// CC `PasteHandlerProps` without `onInput`, which BaseTextInput hands to
/// each [`PasteHandler::wrapped_on_input`] call instead.
#[derive(Clone, Default)]
pub struct PasteHandlerProps {
    pub on_paste: Option<Handler<String>>,
    pub on_image_paste: Option<Handler<PastedImage>>,
}

/// What a paste's thread hands back.
enum PasteWork {
    /// `Promise.all(imagePaths.map(tryReadImageFromPath))` resolved (`:136-170`).
    /// A rejection sends nothing: CC's chain has no catch.
    Images {
        results: Vec<Option<ImageFromPath>>,
        lines: Vec<String>,
        pasted_text: String,
        is_temp_screenshot: bool,
    },
    /// `getImageFromClipboard()` settled (`:66-91`).
    Clipboard(Option<ClipboardImage>),
}

/// The hook's state (`pasteState`, `isPasting`, `pastePendingRef`) and the
/// callbacks of the latest render.
#[derive(Clone, Copy)]
pub struct PasteHandler {
    chunks: State<Vec<String>>,
    /// `pasteState.timeoutId`: when the pending paste completes.
    paste_deadline: State<Option<Instant>>,
    /// `pastePendingRef`, read and written synchronously so a key in the same
    /// batch as the paste joins it (`:51-56`).
    paste_pending: Ref<bool>,
    is_pasting: State<bool>,
    /// The debounced clipboard check's trailing call.
    clipboard_deadline: State<Option<Instant>>,
    props: Ref<PasteHandlerProps>,
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.split(/ (?=\/|[A-Za-z]:\\)/).flatMap(part => part.split('\n'))`
/// (`:120-123`, `:236-238`): a space before an absolute Unix or Windows path
/// separates dragged files; spaces inside a path are escaped.
fn split_paste_lines(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b' ' {
            continue;
        }
        let rest = &bytes[index + 1..];
        let before_path = rest.first() == Some(&b'/')
            || (rest.len() >= 3
                && rest[0].is_ascii_alphabetic()
                && rest[1] == b':'
                && rest[2] == b'\\');
        if before_path {
            parts.push(&text[start..index]);
            start = index + 1;
        }
    }
    parts.push(&text[start..]);
    parts
        .into_iter()
        .flat_map(|part| part.split('\n'))
        .collect()
}

/// `/\/TemporaryItems\/.*screencaptureui.*\/Screenshot/i` (`:128-131`); JS
/// `.` stops at line terminators.
fn is_temp_screenshot(text: &str) -> bool {
    static PATTERN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    PATTERN
        .get_or_init(|| {
            regex::Regex::new(
                r"(?i)/TemporaryItems/[^\n\r\u{2028}\u{2029}]*screencaptureui[^\n\r\u{2028}\u{2029}]*/Screenshot",
            )
            .expect("temp screenshot pattern")
        })
        .is_match(text)
}

fn is_macos() -> bool {
    get_platform() == Platform::MacOS
}

impl PasteHandler {
    /// CC `isPasting`.
    pub fn is_pasting(&self) -> bool {
        self.is_pasting.get()
    }

    /// Maps to: CC `wrappedOnInput` (`:214-278`). `on_input` is
    /// BaseTextInput's own handling of the input, run when it is not taken
    /// as a paste.
    pub fn wrapped_on_input(mut self, input: &str, is_from_paste: bool, on_input: impl FnOnce()) {
        if is_from_paste {
            self.is_pasting.set(true);
        }

        let has_image_file_path = split_paste_lines(input)
            .into_iter()
            .any(|line| is_image_file_path(line.js_trim()));

        let (has_on_paste, has_on_image_paste) = {
            let props = self.props.read();
            (props.on_paste.is_some(), props.on_image_paste.is_some())
        };

        // `:245-250`: an empty paste on macOS is a Cmd+V of an image.
        if is_from_paste && input.is_empty() && is_macos() && has_on_image_paste {
            self.check_clipboard_for_image();
            self.is_pasting.set(false);
            return;
        }

        let should_handle_as_paste = has_on_paste
            && (utf16_len(input) > PASTE_THRESHOLD
                || self.paste_pending.get()
                || has_image_file_path
                || is_from_paste);
        if should_handle_as_paste {
            self.paste_pending.set(true);
            self.chunks.write().push(input.to_string());
            self.paste_deadline.set(Some(
                Instant::now() + Duration::from_millis(PASTE_COMPLETION_TIMEOUT_MS),
            ));
            return;
        }
        on_input();
        // `:270-277`: any other multi-character input ends the pasting state.
        if utf16_len(input) > 10 {
            self.is_pasting.set(false);
        }
    }

    /// `checkClipboardForImage`, the debounced call (`:94-97`).
    fn check_clipboard_for_image(mut self) {
        self.clipboard_deadline.set(Some(
            Instant::now() + Duration::from_millis(CLIPBOARD_CHECK_DEBOUNCE_MS),
        ));
    }

    /// `checkClipboardForImageImpl` (`:63-92`), once the debounce elapsed.
    fn check_clipboard_for_image_impl(self, sender: &async_channel::Sender<PasteWork>) {
        if self.props.read().on_image_paste.is_none() {
            return;
        }
        let sender = sender.clone();
        std::thread::spawn(move || {
            let _ = sender.send_blocking(PasteWork::Clipboard(get_image_from_clipboard()));
        });
    }

    /// The paste timeout's callback (`:108-194`).
    fn complete_paste(mut self, sender: &async_channel::Sender<PasteWork>) {
        self.paste_pending.set(false);
        self.paste_deadline.set(None);
        let chunks = std::mem::take(&mut *self.chunks.write());

        // Orphaned focus sequences split off during the paste.
        let joined = chunks.concat();
        let pasted_text = joined.strip_suffix("[I").unwrap_or(&joined);
        let pasted_text = pasted_text
            .strip_suffix("[O")
            .unwrap_or(pasted_text)
            .to_string();

        let lines = split_paste_lines(&pasted_text)
            .into_iter()
            .filter(|line| !line.js_trim().is_empty())
            .map(str::to_string)
            .collect::<Vec<_>>();
        let image_paths = lines
            .iter()
            .filter(|line| is_image_file_path(line))
            .cloned()
            .collect::<Vec<_>>();

        let (on_paste, has_on_image_paste) = {
            let props = self.props.read();
            (props.on_paste.clone(), props.on_image_paste.is_some())
        };

        if has_on_image_paste && !image_paths.is_empty() {
            let is_temp_screenshot = is_temp_screenshot(&pasted_text);
            let sender = sender.clone();
            std::thread::spawn(move || {
                let results = image_paths
                    .iter()
                    .map(|path| try_read_image_from_path(path))
                    .collect::<anyhow::Result<Vec<_>>>();
                if let Ok(results) = results {
                    let _ = sender.send_blocking(PasteWork::Images {
                        results,
                        lines,
                        pasted_text,
                        is_temp_screenshot,
                    });
                }
            });
            return;
        }

        // `:181-184`: an empty paste on macOS may be an image on the clipboard.
        if is_macos() && has_on_image_paste && pasted_text.is_empty() {
            self.check_clipboard_for_image();
            return;
        }

        if let Some(on_paste) = on_paste {
            on_paste(pasted_text);
        }
        self.is_pasting.set(false);
    }

    /// What a thread handed back, applied on the render thread.
    fn apply(mut self, work: PasteWork) {
        let (on_paste, on_image_paste) = {
            let props = self.props.read();
            (props.on_paste.clone(), props.on_image_paste.clone())
        };
        match work {
            PasteWork::Images {
                results,
                lines,
                pasted_text,
                is_temp_screenshot,
            } => {
                let valid_images = results.into_iter().flatten().collect::<Vec<_>>();
                if !valid_images.is_empty() {
                    if let Some(on_image_paste) = &on_image_paste {
                        for image in valid_images {
                            // `basename(imageData.path)`.
                            let filename = Some(
                                crate::utils::fs_operations::native::basename(
                                    std::path::Path::new(&image.path),
                                )
                                .to_string_lossy()
                                .into_owned(),
                            );
                            on_image_paste(PastedImage {
                                base64: image.image.base64,
                                media_type: Some(image.image.media_type),
                                filename,
                                dimensions: image.image.dimensions,
                                source_path: Some(image.path),
                            });
                        }
                    }
                    // Lines that were not images are pasted as text.
                    let non_image_lines = lines
                        .iter()
                        .filter(|line| !is_image_file_path(line))
                        .cloned()
                        .collect::<Vec<_>>();
                    if !non_image_lines.is_empty()
                        && let Some(on_paste) = &on_paste
                    {
                        on_paste(non_image_lines.join("\n"));
                    }
                    self.is_pasting.set(false);
                } else if is_temp_screenshot && is_macos() {
                    // A screenshot's temporary file that is gone: try the clipboard.
                    self.check_clipboard_for_image();
                } else {
                    if let Some(on_paste) = &on_paste {
                        on_paste(pasted_text);
                    }
                    self.is_pasting.set(false);
                }
            }
            PasteWork::Clipboard(image) => {
                if let (Some(image), Some(on_image_paste)) = (image, &on_image_paste) {
                    on_image_paste(PastedImage {
                        base64: image.base64,
                        media_type: Some(image.media_type),
                        // No filename for clipboard images.
                        filename: None,
                        dimensions: image.dimensions,
                        source_path: None,
                    });
                }
                self.is_pasting.set(false);
            }
        }
    }
}

/// Maps to: CC `usePasteHandler({ onPaste, onInput, onImagePaste })`.
pub fn use_paste_handler(hooks: &mut Hooks, props: PasteHandlerProps) -> PasteHandler {
    let chunks = hooks.use_state(Vec::<String>::new);
    let paste_deadline = hooks.use_state(|| Option::<Instant>::None);
    let paste_pending = hooks.use_ref(|| false);
    let is_pasting = hooks.use_state(|| false);
    let clipboard_deadline = hooks.use_state(|| Option::<Instant>::None);
    let mut latest_props = hooks.use_ref(PasteHandlerProps::default);
    latest_props.set(props);
    let handler = PasteHandler {
        chunks,
        paste_deadline,
        paste_pending,
        is_pasting,
        clipboard_deadline,
        props: latest_props,
    };

    let channel = hooks.use_const(|| Arc::new(async_channel::unbounded::<PasteWork>()));
    let receiver = channel.1.clone();
    hooks.use_future(async move {
        while let Ok(work) = receiver.recv().await {
            handler.apply(work);
        }
    });

    let interval = if clipboard_deadline.get().is_some() {
        Some(CLIPBOARD_POLL)
    } else if paste_deadline.get().is_some() {
        Some(PASTE_POLL)
    } else {
        None
    };
    let sender = channel.0.clone();
    hooks.use_interval(
        move || {
            let now = Instant::now();
            if handler
                .paste_deadline
                .get()
                .is_some_and(|deadline| now >= deadline)
            {
                handler.complete_paste(&sender);
            }
            if handler
                .clipboard_deadline
                .get()
                .is_some_and(|deadline| now >= deadline)
            {
                let mut clipboard_deadline = handler.clipboard_deadline;
                clipboard_deadline.set(None);
                handler.check_clipboard_for_image_impl(&sender);
            }
        },
        interval,
    );

    handler
}
