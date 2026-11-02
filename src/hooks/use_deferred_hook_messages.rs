//! Maps to: CC `hooks/useDeferredHookMessages.ts`.
//!
//! Deferred SessionStart hook messages: the REPL renders at once instead of
//! waiting for the hooks, and their messages are put in front of the
//! conversation when they arrive. A submit awaits [`AwaitPendingHooks::call`]
//! before its first API request, so the model always sees hook context.

use crate::types::message::HookResultMessage;
use futures::future::{BoxFuture, FutureExt, Shared};
use iocraft::prelude::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Rust carrier for CC's `pendingHookMessages: Promise<HookResultMessage[]>`
/// (`REPL.tsx:865`): a shared future whose clones all settle to the same
/// messages. Two carriers are equal when they are the same promise.
#[derive(Clone)]
pub struct PendingHookMessages(Shared<BoxFuture<'static, Arc<Vec<HookResultMessage>>>>);

impl PendingHookMessages {
    pub fn new(
        messages: impl std::future::Future<Output = Vec<HookResultMessage>> + Send + 'static,
    ) -> Self {
        Self(messages.map(Arc::new).boxed().shared())
    }
}

impl PartialEq for PendingHookMessages {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

impl std::fmt::Debug for PendingHookMessages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("PendingHookMessages").finish()
    }
}

/// CC's returned `awaitPendingHooks` callback (`:36-45`).
#[derive(Clone)]
pub struct AwaitPendingHooks {
    /// `pendingRef`: the first render's promise.
    pending: Option<PendingHookMessages>,
    /// `resolvedRef`, shared with the mount effect.
    resolved: Arc<AtomicBool>,
    /// CC's `setMessages(prev => [...msgs, ...prev])`.
    prepend: Arc<dyn Fn(Arc<Vec<HookResultMessage>>) + Send + Sync>,
}

impl AwaitPendingHooks {
    /// Waits for the hooks unless their messages are already in, then puts
    /// them in front of the conversation if the mount effect has not.
    /// Returns whether it waited, after which state read before the call is
    /// stale (CC reads it afterwards, in `handlePromptSubmit`).
    ///
    /// Poll it on the render thread, as the mount effect is: the flag and the
    /// prepend are not one atomic step, so "the messages are in once this
    /// returns" holds only there.
    pub async fn call(&self) -> bool {
        if self.resolved.load(Ordering::SeqCst) {
            return false;
        }
        let Some(pending) = self.pending.clone() else {
            return false;
        };
        let messages = pending.0.await;
        settle(&self.resolved, &self.prepend, messages);
        true
    }

    /// Whether the hooks' messages are in (or there were none to wait for).
    pub fn is_resolved(&self) -> bool {
        self.resolved.load(Ordering::SeqCst)
    }
}

/// CC sets `resolvedRef` and prepends once, whichever of the effect's `.then`
/// and the awaited callback runs first: JavaScript runs the effect's
/// earlier-registered `.then` first. Rust gives no such order between the two
/// futures, so the flag is swapped and only the first settles.
fn settle(
    resolved: &AtomicBool,
    prepend: &Arc<dyn Fn(Arc<Vec<HookResultMessage>>) + Send + Sync>,
    messages: Arc<Vec<HookResultMessage>>,
) {
    if resolved.swap(true, Ordering::SeqCst) {
        return;
    }
    if !messages.is_empty() {
        prepend(messages);
    }
}

/// Maps to: CC `useDeferredHookMessages(pendingHookMessages, setMessages)`.
///
/// The caller supplies the prepend in place of `setMessages` (the REPL's
/// history is a `State` of `HistoryEntry` values); the empty check stays
/// here. Only the first render's promise and callback are kept, like CC's
/// refs.
pub fn use_deferred_hook_messages(
    hooks: &mut Hooks,
    pending_hook_messages: Option<PendingHookMessages>,
    prepend: impl Fn(Arc<Vec<HookResultMessage>>) + Send + Sync + 'static,
) -> AwaitPendingHooks {
    let handle = hooks.use_const(move || AwaitPendingHooks {
        resolved: Arc::new(AtomicBool::new(pending_hook_messages.is_none())),
        pending: pending_hook_messages,
        prepend: Arc::new(prepend),
    });
    // The mount effect (`:20-33`): when the promise settles while mounted.
    hooks.use_future({
        let handle = handle.clone();
        async move {
            let Some(pending) = handle.pending.clone() else {
                return;
            };
            let messages = pending.0.await;
            settle(&handle.resolved, &handle.prepend, messages);
        }
    });
    handle
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn hook_message(content: &str) -> HookResultMessage {
        HookResultMessage::new(crate::types::message::Attachment::HookAdditionalContext {
            content: vec![content.to_string()],
            hook_name: "SessionStart".to_string(),
            tool_use_id: "SessionStart".to_string(),
            hook_event: "SessionStart".to_string(),
        })
    }

    type Prepended = Arc<Mutex<Vec<Vec<String>>>>;

    fn handle(pending: Option<PendingHookMessages>) -> (AwaitPendingHooks, Prepended) {
        let prepended: Prepended = Arc::default();
        let sink = prepended.clone();
        let handle = AwaitPendingHooks {
            resolved: Arc::new(AtomicBool::new(pending.is_none())),
            pending,
            prepend: Arc::new(move |messages: Arc<Vec<HookResultMessage>>| {
                sink.lock().unwrap().push(
                    messages
                        .iter()
                        .flat_map(|message| match &message.attachment {
                            crate::types::message::Attachment::HookAdditionalContext {
                                content,
                                ..
                            } => content.clone(),
                            _ => Vec::new(),
                        })
                        .collect(),
                );
            }),
        };
        (handle, prepended)
    }

    /// CC: with no promise `resolvedRef` starts true and the callback
    /// returns at once; an empty result is not prepended.
    #[tokio::test]
    async fn nothing_pending_or_nothing_returned_prepends_nothing() {
        let (none, none_prepended) = handle(None);
        none.call().await;
        let (empty, empty_prepended) = handle(Some(PendingHookMessages::new(async { Vec::new() })));
        empty.call().await;
        empty.call().await;

        assert!(none_prepended.lock().unwrap().is_empty());
        assert!(empty_prepended.lock().unwrap().is_empty());
        assert!(empty.resolved.load(Ordering::SeqCst));
    }

    /// The messages go in front once when the mount effect and a waiting
    /// submit both see the hooks finish; the loser of the flag returns
    /// without prepending, and a later submit does not wait.
    #[tokio::test]
    async fn messages_are_prepended_once_by_whoever_settles_first() {
        let (sender, receiver) = futures::channel::oneshot::channel::<Vec<HookResultMessage>>();
        let pending = PendingHookMessages::new(async move { receiver.await.unwrap_or_default() });
        let (submit, prepended) = handle(Some(pending.clone()));
        let mut effect = std::pin::pin!({
            let effect = submit.clone();
            async move {
                let messages = effect.pending.clone().unwrap().0.await;
                settle(&effect.resolved, &effect.prepend, messages);
            }
        });
        let mut waiting = std::pin::pin!({
            let submit = submit.clone();
            async move { submit.call().await }
        });
        // Both are past the resolved check and waiting on the hooks.
        assert!(futures::poll!(effect.as_mut()).is_pending());
        assert!(futures::poll!(waiting.as_mut()).is_pending());
        sender.send(vec![hook_message("ctx")]).unwrap();
        effect.await;
        let waited = waiting.await;
        let waited_again = submit.call().await;

        assert_eq!(*prepended.lock().unwrap(), vec![vec!["ctx".to_string()]]);
        assert_eq!((waited, waited_again), (true, false));
        assert_eq!(pending, submit.pending.clone().unwrap());
    }
}
