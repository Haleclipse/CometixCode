//! Maps to: CC `hooks/useQueueProcessor.ts:10-68`.
//!
//! Processes queued commands when conditions are met. The unified command
//! queue is a module-level store; `dequeue` handles priority ordering
//! ('now' > 'next' > 'later'). Processing triggers when no query is active
//! (the query guard, subscribed), the queue has items, and no local command
//! UI blocks input.

use crate::utils::message_queue_manager::{QueuedCommand, subscribe_to_command_queue};
use crate::utils::query_guard::QueryGuard;
use crate::utils::queue_processor::process_queue_if_ready;
use iocraft::prelude::*;
use std::sync::Arc;

/// Maps to: CC `UseQueueProcessorParams` (`:10-14`).
pub struct UseQueueProcessorParams {
    pub execute_queued_input: Handler<Vec<QueuedCommand>>,
    /// CC `hasActiveLocalJsxUI`: a local command UI is open.
    pub has_active_local_command_ui: bool,
    /// The port's: the REPL pump holds every query's events while a
    /// permission row is queued, so a turn dequeued under a worker's request
    /// would stall until it is answered, where CC streams it behind the dialog.
    pub permission_request_queued: bool,
    /// The port's: a typed submit decides queueing before it waits for the
    /// SessionStart hooks (CC decides after, `REPL.tsx:4664` →
    /// `handlePromptSubmit.ts:313`), so it has not reserved the guard yet.
    /// Holding the queue keeps a submit queued behind it from overtaking it.
    pub submit_waiting_on_session_start_hooks: bool,
    pub query_guard: Arc<QueryGuard>,
}

/// Maps to: CC `useQueueProcessor` (`:28-68`).
pub fn use_queue_processor(hooks: &mut Hooks<'_, '_>, params: UseQueueProcessorParams) {
    let UseQueueProcessorParams {
        execute_queued_input,
        has_active_local_command_ui,
        permission_request_queued,
        submit_waiting_on_session_start_hooks,
        query_guard,
    } = params;

    // Subscribe to the query guard. Re-renders when a query starts or ends
    // (or when reserve/cancel_reservation transitions dispatching state).
    let mut guard_revision = hooks.use_state(|| 0u64);
    let guard_changes = hooks.use_const(|| {
        let (sender, receiver) = async_channel::bounded::<()>(1);
        // The guard belongs to the component calling this hook, so the
        // listener drops with it and needs no unsubscribe.
        let _ = query_guard.subscribe(move || {
            let _ = sender.try_send(());
        });
        Arc::new(receiver)
    });
    hooks.use_future({
        let receiver = Arc::clone(&guard_changes);
        async move {
            while receiver.recv().await.is_ok() {
                guard_revision += 1;
            }
        }
    });
    let _ = guard_revision.get();
    let is_query_active = query_guard.get_snapshot();

    // Subscribe to the unified command queue, as CC's
    // `useSyncExternalStore(subscribeToCommandQueue, getCommandQueueSnapshot)`
    // does; the revision stands for the snapshot's identity in the effect's
    // dependencies.
    let mut queue_revision = hooks.use_state(|| 0u64);
    let queue_changes = hooks.use_const(|| Arc::new(subscribe_to_command_queue()));
    hooks.use_future({
        let receiver = Arc::clone(&queue_changes);
        async move {
            while receiver.recv().await.is_ok() {
                queue_revision += 1;
            }
        }
    });
    let queue_length = crate::utils::message_queue_manager::get_command_queue_length();

    let effect_guard = Arc::clone(&query_guard);
    hooks.use_effect(
        move || {
            // The port's: iocraft runs this effect after the children's
            // update, and PromptInput submits from its own render, so a typed
            // submit may have reserved since this render's snapshot. CC's
            // effect runs before the next input event can submit.
            if is_query_active || effect_guard.is_active() {
                return;
            }
            if has_active_local_command_ui {
                return;
            }
            if permission_request_queued || submit_waiting_on_session_start_hooks {
                return;
            }
            if queue_length == 0 {
                return;
            }
            // Reservation is owned by the executor: `execute_queued_input`
            // reserves the guard synchronously, before its first await (CC
            // `executeUserInput`'s `queryGuard.reserve()`), so by the time
            // this effect runs again for the dequeue-triggered snapshot change
            // the guard is dispatching and the check above returns early. Its
            // end releases the reservation (no-op once the query ran `end`).
            if let Some(commands) = process_queue_if_ready() {
                execute_queued_input(commands);
            }
        },
        (
            queue_revision.get(),
            is_query_active,
            has_active_local_command_ui,
            permission_request_queued,
            submit_waiting_on_session_start_hooks,
        ),
    );
}
