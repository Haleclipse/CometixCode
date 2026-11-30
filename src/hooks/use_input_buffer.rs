//! Maps to: CC `hooks/useInputBuffer.ts` — the prompt's undo buffer.
//!
//! CC's four hook slots are four here, in its order (`:31-34`): `buffer`,
//! `currentIndex`, `lastPushTime` and `pendingPush`. CC keeps the first two
//! in `useState`; here they are `Ref`s too: nothing renders them, and some of
//! PromptInput's pushes run in its render body, where a `State` write costs
//! the frame a second update pass.
//!
//! `pushToBuffer` reads `currentIndex` and `buffer.length` from the render it
//! was created in. A push here takes them when it is called, which is the
//! render's values while the buffer has not changed since that render — so
//! for each key read on its own. A batch of keys handled before the next
//! render (CC: one stdin read in one `discreteUpdates`,
//! `ink/components/App.tsx:388-401`) that changes the buffer and then pushes
//! again reads the changed values here and the render's in CC. `undo` and
//! `canUndo` read the slots as they are too, where CC's read the render's;
//! PromptInput runs its undo as a deferred action, after the batch's keys.
//!
//! `setTimeout(pushToBuffer, debounceMs, …)` is the hook's timer future
//! running the push with the values taken when it was scheduled (the
//! scheduling render's closure); `pendingPush` holds its abort handle, and
//! `clearTimeout` aborts it, at once, as CC's does — a timer whose delay has
//! run out but which has not run yet does not run.

use std::collections::BTreeMap;
use std::time::Duration;

use futures::FutureExt as _;
use futures::future::{AbortHandle, AbortRegistration, Abortable};
use iocraft::prelude::*;

use crate::components::prompt_input::input_paste::PastedContent;

/// Maps to: CC `useInputBuffer.ts:4-9` `BufferEntry`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BufferEntry {
    pub text: String,
    pub cursor_offset: usize,
    pub pasted_contents: BTreeMap<usize, PastedContent>,
    pub timestamp: u64,
}

/// Maps to: CC `useInputBuffer.ts:11-14` `UseInputBufferProps`.
#[derive(Clone, Copy, Debug)]
pub struct UseInputBufferProps {
    pub max_buffer_size: usize,
    pub debounce_ms: u64,
}

/// What a `pushToBuffer` closure read from its render: `currentIndex` and
/// `buffer.length`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RenderValues {
    current_index: i64,
    buffer_len: usize,
}

/// A `pushToBuffer` call's arguments.
#[derive(Clone, Debug)]
struct PushArgs {
    text: String,
    cursor_offset: usize,
    pasted_contents: BTreeMap<usize, PastedContent>,
}

/// A `setTimeout(pushToBuffer, debounceMs, text, cursorOffset,
/// pastedContents)` for the timer future, with the closure's values.
struct Timeout {
    registration: AbortRegistration,
    args: PushArgs,
    render: RenderValues,
}

/// Maps to: CC `useInputBuffer.ts:16-25` `UseInputBufferResult`.
#[derive(Clone, Copy)]
pub struct UseInputBufferResult {
    /// `useState<BufferEntry[]>([])`.
    buffer: Ref<Vec<BufferEntry>>,
    /// `useState(-1)`.
    current_index: Ref<i64>,
    /// `useRef<number>(0)`, in `Date.now()` milliseconds.
    last_push_time: Ref<u64>,
    /// `useRef<ReturnType<typeof setTimeout> | null>(null)`.
    pending_push: Ref<Option<AbortHandle>>,
    set_timeout: Ref<async_channel::Sender<Timeout>>,
    props: UseInputBufferProps,
}

impl UseInputBufferResult {
    /// Maps to: CC `useInputBuffer.ts:36-96` `pushToBuffer`.
    pub fn push_to_buffer(
        self,
        text: String,
        cursor_offset: usize,
        pasted_contents: BTreeMap<usize, PastedContent>,
    ) {
        let render = RenderValues {
            current_index: self.current_index.get(),
            buffer_len: self.buffer.read().len(),
        };
        self.push_with(
            PushArgs {
                text,
                cursor_offset,
                pasted_contents,
            },
            render,
        );
    }

    /// `pushToBuffer`'s body with its closure's values.
    fn push_with(mut self, args: PushArgs, render: RenderValues) {
        let now = date_now();

        // `:44-48`: clear any pending push.
        if let Some(pending) = self.pending_push.write().take() {
            pending.abort();
        }

        // `:50-60`: debounce rapid changes.
        if is_debounced(now, self.last_push_time.get(), self.props.debounce_ms) {
            let (handle, registration) = AbortHandle::new_pair();
            self.pending_push.set(Some(handle));
            let _ = self.set_timeout.read().try_send(Timeout {
                registration,
                args,
                render,
            });
            return;
        }

        self.last_push_time.set(now);

        // `:64-87`.
        let entry = BufferEntry {
            text: args.text,
            cursor_offset: args.cursor_offset,
            pasted_contents: args.pasted_contents,
            timestamp: now,
        };
        let next = pushed_buffer(
            &self.buffer.read(),
            render.current_index,
            entry,
            self.props.max_buffer_size,
        );
        self.buffer.set(next);

        // `:89-93`.
        let next_index = pushed_index(
            self.current_index.get(),
            render.buffer_len,
            self.props.max_buffer_size,
        );
        self.current_index.set(next_index);
    }

    /// Maps to: CC `useInputBuffer.ts:98-112` `undo`.
    pub fn undo(mut self) -> Option<BufferEntry> {
        let (index, entry) = {
            let buffer = self.buffer.read();
            let index = undo_target(&buffer, self.current_index.get())?;
            (index, buffer[index].clone())
        };
        self.current_index.set(index as i64);
        Some(entry)
    }

    /// Maps to: CC `useInputBuffer.ts:124` `canUndo`.
    pub fn can_undo(self) -> bool {
        self.current_index.get() > 0 && self.buffer.read().len() > 1
    }

    /// Maps to: CC `useInputBuffer.ts:114-122` `clearBuffer`.
    pub fn clear_buffer(mut self) {
        self.buffer.set(Vec::new());
        self.current_index.set(-1);
        self.last_push_time.set(0);
        if let Some(pending) = self.pending_push.write().take() {
            pending.abort();
        }
    }
}

/// `Date.now()`.
fn date_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// `:51` `now - lastPushTime.current < debounceMs`, with JS numbers.
fn is_debounced(now: u64, last_push_time: u64, debounce_ms: u64) -> bool {
    (now as i128) - (last_push_time as i128) < debounce_ms as i128
}

/// The `setBuffer` updater (`:64-87`): past the current position the buffer
/// is cut, an entry equal in text to the last one is not added, and the
/// buffer keeps its last `max_buffer_size` entries.
fn pushed_buffer(
    prev: &[BufferEntry],
    current_index: i64,
    entry: BufferEntry,
    max_buffer_size: usize,
) -> Vec<BufferEntry> {
    let mut next = if current_index >= 0 {
        // `slice(0, currentIndex + 1)`, which stops at the end.
        prev[..prev.len().min(current_index as usize + 1)].to_vec()
    } else {
        prev.to_vec()
    };
    if next.last().is_some_and(|last| last.text == entry.text) {
        return next;
    }
    next.push(entry);
    if next.len() > max_buffer_size {
        next.drain(..next.len() - max_buffer_size);
    }
    next
}

/// The `setCurrentIndex` updater (`:89-93`), run whether or not the entry was
/// added: `buffer_len` is the closure's `buffer.length`.
fn pushed_index(prev: i64, buffer_len: usize, max_buffer_size: usize) -> i64 {
    let next = if prev >= 0 {
        prev + 1
    } else {
        buffer_len as i64
    };
    next.min(max_buffer_size as i64 - 1)
}

/// `:99-111`: the entry `undo` returns, one before the current one.
fn undo_target(buffer: &[BufferEntry], current_index: i64) -> Option<usize> {
    if current_index < 0 || buffer.is_empty() {
        return None;
    }
    let target = (current_index - 1).max(0) as usize;
    (target < buffer.len()).then_some(target)
}

/// The debounce a test build uses in place of its caller's, so a component
/// test can make several pushes without waiting out CC's second; unset
/// (`u64::MAX`) is the caller's. Per process, which nextest keeps per test.
#[cfg(test)]
static DEBOUNCE_MS_FOR_TEST: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(u64::MAX);

#[cfg(test)]
pub(crate) fn set_debounce_ms_for_test(debounce_ms: u64) {
    DEBOUNCE_MS_FOR_TEST.store(debounce_ms, std::sync::atomic::Ordering::SeqCst);
}

/// Maps to: CC `useInputBuffer.ts:27-30` `useInputBuffer`.
pub fn use_input_buffer(hooks: &mut Hooks, props: UseInputBufferProps) -> UseInputBufferResult {
    #[cfg(test)]
    let props = match DEBOUNCE_MS_FOR_TEST.load(std::sync::atomic::Ordering::SeqCst) {
        u64::MAX => props,
        debounce_ms => UseInputBufferProps {
            debounce_ms,
            ..props
        },
    };
    let timer = hooks.use_const(|| std::sync::Arc::new(async_channel::unbounded::<Timeout>()));
    let result = UseInputBufferResult {
        buffer: hooks.use_ref(Vec::new),
        current_index: hooks.use_ref(|| -1),
        last_push_time: hooks.use_ref(|| 0),
        pending_push: hooks.use_ref(|| None),
        set_timeout: hooks.use_ref(|| timer.0.clone()),
        props,
    };
    // The timers. A push clears the pending one before it sets another, so
    // a newer timer arriving finds the current one aborted.
    hooks.use_future({
        let receiver = timer.1.clone();
        async move {
            let mut next: Option<Timeout> = None;
            loop {
                let Some(Timeout {
                    registration,
                    args,
                    render,
                }) = next.take()
                else {
                    match receiver.recv().await {
                        Ok(timeout) => next = Some(timeout),
                        Err(_) => return,
                    }
                    continue;
                };
                let delay = Abortable::new(
                    futures_timer::Delay::new(Duration::from_millis(props.debounce_ms)),
                    registration,
                );
                futures::select_biased! {
                    message = receiver.recv().fuse() => match message {
                        Ok(timeout) => next = Some(timeout),
                        Err(_) => return,
                    },
                    fired = delay.fuse() => if fired.is_ok() {
                        result.push_with(args, render);
                    },
                }
            }
        }
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_render::{KeyBatch, play_keys};

    fn entry(text: &str) -> BufferEntry {
        BufferEntry {
            text: text.to_string(),
            cursor_offset: text.len(),
            pasted_contents: BTreeMap::new(),
            timestamp: 0,
        }
    }

    fn texts(buffer: &[BufferEntry]) -> Vec<&str> {
        buffer.iter().map(|entry| entry.text.as_str()).collect()
    }

    /// `:50-60`: a push inside the window from the last one is deferred; the
    /// first push compares against `lastPushTime = 0`.
    #[test]
    fn a_push_inside_the_debounce_window_is_deferred() {
        assert!(!is_debounced(5_000, 0, 1_000));
        assert!(is_debounced(5_999, 5_000, 1_000));
        assert!(!is_debounced(6_000, 5_000, 1_000));
        // A clock gone back is a negative difference, under the window.
        assert!(is_debounced(4_000, 5_000, 1_000));
    }

    /// `:64-87`: the buffer is cut past the current position, a text equal to
    /// the last entry's is not added, and only the last `max` stay.
    #[test]
    fn the_buffer_update_cuts_dedups_and_caps() {
        let prev = vec![entry("a"), entry("b"), entry("c")];
        assert_eq!(
            texts(&pushed_buffer(&prev, -1, entry("d"), 50)),
            ["a", "b", "c", "d"]
        );
        assert_eq!(texts(&pushed_buffer(&prev, 0, entry("d"), 50)), ["a", "d"]);
        // `slice` stops at the end.
        assert_eq!(
            texts(&pushed_buffer(&prev, 9, entry("d"), 50)),
            ["a", "b", "c", "d"]
        );
        // The cut buffer is what is returned when the text repeats.
        assert_eq!(texts(&pushed_buffer(&prev, 1, entry("b"), 50)), ["a", "b"]);
        assert_eq!(
            texts(&pushed_buffer(&prev, -1, entry("d"), 3)),
            ["b", "c", "d"]
        );
    }

    /// `:89-93`: the index starts at the closure's `buffer.length` and stops
    /// at `max - 1`.
    #[test]
    fn the_index_update_follows_the_closure_and_caps() {
        assert_eq!(pushed_index(-1, 0, 50), 0);
        assert_eq!(pushed_index(-1, 3, 50), 3);
        assert_eq!(pushed_index(2, 3, 50), 3);
        assert_eq!(pushed_index(49, 50, 50), 49);
    }

    /// `:99-111`: one before the current entry, the first entry at index 0,
    /// nothing with no index or no buffer, nothing past the end.
    #[test]
    fn undo_returns_the_entry_before_the_current_one() {
        let buffer = vec![entry("a"), entry("b")];
        assert_eq!(undo_target(&buffer, 1), Some(0));
        assert_eq!(undo_target(&buffer, 0), Some(0));
        assert_eq!(undo_target(&buffer, -1), None);
        assert_eq!(undo_target(&[], 1), None);
        assert_eq!(undo_target(&buffer, 5), None);
    }

    /// The hook in a component, with no debounce so every push lands at once:
    /// F1 pushes the next of `texts`, F2 undoes and shows what undo
    /// returned, F3 clears. It draws the buffer, the index and `canUndo`
    /// every render.
    #[derive(Default, Props)]
    struct ProbeProps {
        texts: Vec<&'static str>,
    }

    #[component]
    fn Probe(props: &ProbeProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let buffer = use_input_buffer(
            &mut hooks,
            UseInputBufferProps {
                max_buffer_size: 50,
                debounce_ms: 0,
            },
        );
        let mut next = hooks.use_state(|| 0usize);
        let mut undone = hooks.use_state(|| String::from("-"));
        let to_push = props.texts.clone();
        hooks.use_terminal_events(move |event| {
            let TerminalEvent::Key(KeyEvent {
                code,
                kind: KeyEventKind::Press,
                ..
            }) = event
            else {
                return;
            };
            match code {
                KeyCode::F(1) => {
                    let text = to_push[next.get()];
                    buffer.push_to_buffer(text.to_string(), text.len(), BTreeMap::new());
                    next.set(next.get() + 1);
                }
                KeyCode::F(2) => {
                    let entry = buffer.undo();
                    undone
                        .set(entry.map_or("none".to_string(), |entry| format!("<{}>", entry.text)));
                }
                KeyCode::F(3) => buffer.clear_buffer(),
                _ => {}
            }
        });
        let shown = format!(
            "[{}] i={} can={} undone={}",
            texts(&buffer.buffer.read()).join(","),
            buffer.current_index.get(),
            buffer.can_undo(),
            undone.read().as_str()
        );
        element! { Text(content: shown) }
    }

    fn key(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    /// Plays `keys` one per batch over `texts`, and returns the probe's line
    /// after each key.
    fn lines_after(texts: Vec<&'static str>, keys: Vec<KeyCode>) -> Vec<String> {
        let played = play_keys(
            element! { Probe(texts) }.into_any(),
            (80, 6),
            KeyBatch::each(keys.into_iter().map(key).collect()),
        );
        played.settled[1..]
            .iter()
            .map(|canvas| {
                let frame = canvas.to_string();
                frame
                    .lines()
                    .find(|line| line.contains(" i="))
                    .unwrap_or_else(|| panic!("no probe line in\n{frame}"))
                    .trim()
                    .to_string()
            })
            .collect()
    }

    /// Pushes are entries; undo walks back one entry at a time without
    /// dropping any and stays at the first; `canUndo` wants an index past 0
    /// and a second entry; a push after an undo cuts what came after it;
    /// `clearBuffer` empties the buffer and its index.
    #[test]
    fn pushes_undo_and_clear_follow_the_hook() {
        use KeyCode::F;
        let lines = lines_after(
            vec!["", "a", "ab", "x"],
            vec![F(1), F(1), F(1), F(2), F(2), F(2), F(1), F(3), F(2)],
        );
        assert_eq!(
            lines,
            [
                "[] i=0 can=false undone=-",
                "[,a] i=1 can=true undone=-",
                "[,a,ab] i=2 can=true undone=-",
                "[,a,ab] i=1 can=true undone=<a>",
                "[,a,ab] i=0 can=false undone=<>",
                "[,a,ab] i=0 can=false undone=<>",
                "[,x] i=1 can=true undone=<>",
                "[] i=-1 can=false undone=<>",
                "[] i=-1 can=false undone=none",
            ]
        );
    }

    /// `:89-93` run whether or not `:70-78` added the entry: after an undo,
    /// pushing the text of the entry the undo returned adds nothing but
    /// still moves the index on, past the buffer's last entry — so `canUndo`
    /// is false with the index at 1, and undo still returns entry 0.
    #[test]
    fn a_repeated_text_moves_the_index_without_an_entry() {
        use KeyCode::F;
        let lines = lines_after(vec!["", "a", ""], vec![F(1), F(1), F(2), F(1), F(2)]);
        assert_eq!(
            lines,
            [
                "[] i=0 can=false undone=-",
                "[,a] i=1 can=true undone=-",
                "[,a] i=0 can=false undone=<>",
                "[] i=1 can=false undone=<>",
                "[] i=0 can=false undone=<>",
            ]
        );
    }
}
