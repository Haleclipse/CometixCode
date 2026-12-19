//! Test support for driving an iocraft element by key presses without
//! measuring time: each batch of keys goes once the frame its predecessor led
//! to is drawn, and a run ends by exiting the render loop, so every frame the
//! element drew has been read. A verdict comes from frame content or the end
//! of the frame stream, never from a pause.
//!
//! Rust-only, with no CC counterpart; compiled only under `cfg(test)`
//! (`utils/mod.rs`). An element that stops drawing leaves the run waiting,
//! with what it waits for on stderr, until the test harness's timeout.

use futures::FutureExt as _;
use iocraft::prelude::*;

/// The key [`ScriptExit`] ends the render loop on. Nothing in the app binds
/// F24; a test must not send it as input of its own ([`play_keys`] refuses
/// a batch holding it).
pub(crate) const SCRIPT_EXIT_KEY: KeyCode = KeyCode::F(24);

#[derive(Default, Props)]
pub(crate) struct ScriptExitProps<'a> {
    pub children: Vec<AnyElement<'a>>,
}

/// On [`SCRIPT_EXIT_KEY`], asks the framework to end the render loop,
/// bypassing the app's own exit flow, which may hang on wall-clock windows
/// (the REPL's Ctrl-D is a double press within 800 ms), refuse to exit from
/// some states, or write state a test checks. A plain `use_terminal_events`
/// listener observes the key even when a focused component consumes it.
#[component]
pub(crate) fn ScriptExit<'a>(
    props: &mut ScriptExitProps<'a>,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'a>> {
    let mut exiting = hooks.use_state(|| false);
    hooks.use_terminal_events(move |event| {
        if let TerminalEvent::Key(key) = event
            && key.code == SCRIPT_EXIT_KEY
            && key.kind == KeyEventKind::Press
        {
            exiting.set(true);
        }
    });
    if exiting.get() {
        hooks.use_context_mut::<SystemContext>().exit();
    }
    element! {
        Fragment {
            #(&mut props.children)
        }
    }
}

/// Whether [`KeyCountEcho`] counts `event`: a key press or a paste, the
/// input a test plays. A resize to the same size is dropped by the terminal,
/// so counting resizes could wait for a frame that never comes.
fn counted(event: &TerminalEvent) -> bool {
    match event {
        TerminalEvent::Key(key) => key.kind == KeyEventKind::Press,
        TerminalEvent::Paste(_) => true,
        _ => false,
    }
}

/// Renders `keys=<count> pressed`, the key presses and pastes it has seen (a
/// bypass listener, so a consumed one still counts), so every batch of them
/// produces a frame.
#[component]
pub(crate) fn KeyCountEcho(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let mut keys = hooks.use_state(|| 0usize);
    hooks.use_terminal_events(move |event| {
        if counted(&event) {
            keys.set(keys.get() + 1);
        }
    });
    // Text after the count: a trailing space would be trimmed, and
    // `play_keys` matches `keys=<count> `.
    element! { Text(content: format!("keys={} pressed", keys.get())) }
}

/// What a batch waits for besides the key count: a frame `holds`, named on
/// stderr by `describe`.
pub(crate) struct FrameCondition {
    pub describe: &'static str,
    pub holds: Box<dyn Fn(&str) -> bool>,
}

/// Events sent together once a frame shows every earlier batch handled and,
/// if set, satisfies `wait_for` (for a view that loads after the key that
/// opens it, or a change a timer or another thread makes). Only key presses
/// and pastes are counted, so a batch that sends anything holds at least one
/// of them.
pub(crate) struct KeyBatch {
    pub wait_for: Option<FrameCondition>,
    pub keys: Vec<TerminalEvent>,
}

impl KeyBatch {
    pub(crate) fn new(keys: Vec<TerminalEvent>) -> Self {
        Self {
            wait_for: None,
            keys,
        }
    }

    /// Waits for a frame containing `marker`.
    pub(crate) fn after(marker: &'static str, keys: Vec<TerminalEvent>) -> Self {
        Self::until(marker, move |text| text.contains(marker), keys)
    }

    /// Waits for a frame whose text `holds`, for a change no single marker
    /// shows (text that goes away).
    pub(crate) fn until(
        describe: &'static str,
        holds: impl Fn(&str) -> bool + 'static,
        keys: Vec<TerminalEvent>,
    ) -> Self {
        Self {
            wait_for: Some(FrameCondition {
                describe,
                holds: Box::new(holds),
            }),
            keys,
        }
    }

    /// One batch per key: a frame between keys, as typing at human speed.
    pub(crate) fn each(keys: Vec<TerminalEvent>) -> Vec<Self> {
        keys.into_iter().map(|key| Self::new(vec![key])).collect()
    }

    /// All keys in one batch, so they arrive in one terminal read and the
    /// handlers take them with no render in between, which keeps a handler
    /// that reads a render-time snapshot instead of state from passing.
    pub(crate) fn all_at_once(keys: Vec<TerminalEvent>) -> Vec<Self> {
        vec![Self::new(keys)]
    }
}

/// What [`play_keys`] saw.
pub(crate) struct Played {
    /// For each batch, the frame it waited for, then the one after every
    /// batch: `batches.len() + 1` of them. Each is the last frame the render
    /// loop had drawn by then, so it shows everything that followed
    /// synchronously from the keys before it.
    pub settled: Vec<Canvas>,
    /// Every frame, up to the end of the render loop.
    pub frames: Vec<Canvas>,
}

/// Mounts `app` above a [`KeyCountEcho`] inside a [`ScriptExit`], plays
/// `batches`, each once a frame shows the keys before it handled, then exits
/// and reads the frames to their end.
pub(crate) fn play_keys(
    app: AnyElement<'static>,
    size: (u16, u16),
    batches: Vec<KeyBatch>,
) -> Played {
    futures::executor::block_on(play_keys_async(app, size, batches))
}

/// [`play_keys`], for a test already inside an executor.
pub(crate) async fn play_keys_async(
    app: AnyElement<'static>,
    size: (u16, u16),
    batches: Vec<KeyBatch>,
) -> Played {
    use futures::StreamExt as _;
    for (index, batch) in batches.iter().enumerate() {
        assert!(
            !batch.keys.iter().any(
                |event| matches!(event, TerminalEvent::Key(key) if key.code == SCRIPT_EXIT_KEY)
            ),
            "key batch {index} sends SCRIPT_EXIT_KEY, which ends the run"
        );
        assert!(
            batch.keys.is_empty() || batch.keys.iter().any(counted),
            "key batch {index} holds no key press or paste, so nothing shows it handled"
        );
    }
    // The app sits in a full-width row; the column only stacks the echo below
    // it. The row stood for the terminal's root, which is a column now, as
    // Ink's `ink-root` (iocraft FWR-16): moving this harness to match changes
    // the top-level layout of every test that goes through it (FWR-22).
    let mut app = element! {
        ScriptExit {
            View(flex_direction: FlexDirection::Column, width: 100pct) {
                View(width: 100pct) {
                    #(app)
                }
                KeyCountEcho
            }
        }
    };
    let (keys, events) = async_channel::unbounded();
    // `ignore_ctrl_c`, as production runs (CC `exitOnCtrlC: false`): a
    // Ctrl+C nothing takes leaves the loop running instead of ending it.
    let mut render_loop = Box::pin(
        app.mock_terminal_render_loop(
            MockTerminalConfig::with_events(events)
                .with_size(size.0, size.1)
                .with_ignore_ctrl_c(true),
        ),
    );
    let mut frames: Vec<Canvas> = Vec::new();
    let mut settled = Vec::new();
    let mut sent = 0usize;
    let total = batches.len();
    let exit = KeyBatch::new(vec![TerminalEvent::Key(KeyEvent::new(
        KeyEventKind::Press,
        SCRIPT_EXIT_KEY,
    ))]);
    for (index, batch) in batches.into_iter().chain(std::iter::once(exit)).enumerate() {
        let echo = format!("keys={sent} ");
        let condition = batch.wait_for.as_ref().map(|condition| condition.describe);
        let ready = |canvas: &Canvas| {
            let text = canvas.to_string();
            text.contains(&echo)
                && batch
                    .wait_for
                    .as_ref()
                    .is_none_or(|condition| (condition.holds)(&text))
        };
        if index < total {
            eprintln!("key batch {index}: waiting for {echo:?} and {condition:?}");
        } else {
            eprintln!("exit: waiting for {echo:?}");
        }
        // A frame drawn after the previous batch was sent shows its count;
        // the first frame (no keys yet) shows 0.
        while !frames.last().is_some_and(ready) {
            let canvas = render_loop.next().await.unwrap_or_else(|| {
                panic!(
                    "the render loop ended before {echo:?} and {condition:?}; last frame:\n{}",
                    frames.last().map(ToString::to_string).unwrap_or_default()
                )
            });
            frames.push(canvas);
        }
        // Frames the loop drew in the same poll, after the one matched: a
        // state change made while rendering is drawn before the loop waits
        // again. Taking them keeps the next batch from racing a render that
        // has already happened.
        while let Some(Some(canvas)) = render_loop.next().now_or_never() {
            frames.push(canvas);
        }
        settled.push(frames.last().unwrap().clone());
        sent += batch.keys.iter().filter(|event| counted(event)).count();
        for event in batch.keys {
            // The receiver goes with the render loop when the app exits.
            if keys.send(event).await.is_err() {
                panic!(
                    "the render loop ended before key batch {index} was sent; last frame:\n{}",
                    frames.last().map(ToString::to_string).unwrap_or_default()
                );
            }
        }
    }
    while let Some(canvas) = render_loop.next().await {
        frames.push(canvas);
    }
    Played { settled, frames }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode) -> TerminalEvent {
        TerminalEvent::Key(KeyEvent::new(KeyEventKind::Press, code))
    }

    /// Shows the last paste.
    #[component]
    fn PasteEcho(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut pasted = hooks.use_state(String::new);
        hooks.use_terminal_events(move |event| {
            if let TerminalEvent::Paste(text) = event {
                pasted.set(text);
            }
        });
        element! { Text(content: format!("pasted={}", *pasted.read())) }
    }

    #[test]
    fn a_paste_only_batch_is_waited_for() {
        let played = play_keys(
            element!(PasteEcho).into_any(),
            (40, 4),
            vec![KeyBatch::new(vec![TerminalEvent::Paste("hi".into())])],
        );
        let after = played.settled.last().unwrap().to_string();
        assert!(
            after.contains("pasted=hi") && after.contains("keys=1 "),
            "{after}"
        );
    }

    #[derive(Default, Props)]
    struct StagedLoadProps {
        advance: Option<async_channel::Receiver<()>>,
    }

    /// Shows `stage 0`, `stage 1`, then `done`, one step per message on
    /// `advance`, as a view that loads in the background.
    #[component]
    fn StagedLoad(props: &StagedLoadProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut stage = hooks.use_state(|| 0usize);
        let advance = props.advance.clone();
        hooks.use_future(async move {
            let Some(advance) = advance else {
                return;
            };
            while advance.recv().await.is_ok() {
                stage.set(stage.get() + 1);
            }
        });
        let text = match stage.get() {
            0 | 1 => format!("stage {}", stage.get()),
            _ => "done".to_string(),
        };
        element! { Text(content: text) }
    }

    /// The condition itself moves `StagedLoad` on, a step each time it sees
    /// a stage. A run that skipped the condition settles on `stage 0`, and
    /// one that evaluated it once but did not wait on its answer on
    /// `stage 1`, as the frames taken from the same poll are not evaluated.
    #[test]
    fn an_empty_batch_waits_for_its_condition() {
        let (advance, advanced) = async_channel::unbounded();
        let played = play_keys(
            element!(StagedLoad(advance: Some(advanced))).into_any(),
            (40, 4),
            vec![KeyBatch::until(
                "done",
                move |text| {
                    if text.contains("stage") {
                        let _ = advance.try_send(());
                    }
                    text.contains("done")
                },
                Vec::new(),
            )],
        );
        let settled = played.settled[0].to_string();
        assert!(settled.contains("done"), "{settled}");
    }

    #[test]
    fn after_waits_for_a_frame_containing_its_marker() {
        let condition = KeyBatch::after("done", Vec::new())
            .wait_for
            .expect("a condition");
        assert_eq!(condition.describe, "done");
        assert!((condition.holds)("all done here"));
        assert!(!(condition.holds)("stage 1"));
    }

    /// Exits on its first key, as an app that closes before a test is done.
    #[component]
    fn ExitsOnFirstKey(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
        let mut exiting = hooks.use_state(|| false);
        hooks.use_terminal_events(move |event| {
            if matches!(event, TerminalEvent::Key(key) if key.kind == KeyEventKind::Press) {
                exiting.set(true);
            }
        });
        if exiting.get() {
            hooks.use_context_mut::<SystemContext>().exit();
        }
        element! { Text(content: "open") }
    }

    #[test]
    #[should_panic(expected = "the render loop ended before")]
    fn an_app_that_exits_early_fails_the_run_instead_of_hanging_it() {
        play_keys(
            element!(ExitsOnFirstKey).into_any(),
            (40, 4),
            KeyBatch::each(vec![press(KeyCode::Enter), press(KeyCode::Enter)]),
        );
    }

    #[test]
    #[should_panic(expected = "sends SCRIPT_EXIT_KEY")]
    fn a_batch_may_not_send_the_exit_key() {
        play_keys(
            element!(PasteEcho).into_any(),
            (40, 4),
            vec![KeyBatch::new(vec![press(SCRIPT_EXIT_KEY)])],
        );
    }
}
