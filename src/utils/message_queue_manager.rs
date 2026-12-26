//! Unified command queue.
//!
//! Maps to CC `utils/messageQueueManager.ts`.
//!
//! This is the module-level store used by the iocraft queue hook, prompt editor,
//! background task notifications, and query attachment draining. It preserves
//! the official queue semantics (priority order, task-notification defaults,
//! FIFO within priority, editable/visible projections) while keeping UI state
//! ownership in the consuming components.

#[cfg(test)]
use crate::utils::test_env::TestStateLock;
use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueuePriority {
    Now,
    Next,
    Later,
}

impl QueuePriority {
    fn rank(self) -> u8 {
        self.rank_for_query()
    }

    /// Maps to CC `PRIORITY_ORDER` numeric ordering.
    pub fn rank_for_query(self) -> u8 {
        match self {
            Self::Now => 0,
            Self::Next => 1,
            Self::Later => 2,
        }
    }
}

/// Maps to: CC `types/textInputTypes.ts:384-387` `OrphanedPermission`: an
/// SDK host's answer to a permission request this process no longer waits
/// for, and the transcript's assistant message holding the tool use it
/// answers. `permission_result` is the response's payload as sent, CC's
/// `message.response.response as PermissionResult` (`print.ts:5257`);
/// `assistant_message` is the transcript entry as loaded
/// (`findUnresolvedToolUse`), which CC spreads into the SDK message it
/// yields (`queryHelpers.ts:314-318`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrphanedPermission {
    pub permission_result: serde_json::Value,
    pub assistant_message: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedCommand {
    pub value: String,
    /// CC `value` when it is a `ContentBlockParam[]` rather than a string
    /// (`types/textInputTypes.ts:300`): the blocks as sent. `value` then holds
    /// their text; a turn's `queued_command` attachment and print's ask
    /// (`print.ts:2148-2154`) take the whole value ([`Self::prompt_value`]).
    /// SDK user messages, the prompts print queues from them and a Claude in
    /// Chrome prompt with an image (`usePromptsFromClaudeInChrome.tsx:80-95`)
    /// carry blocks.
    pub value_blocks: Option<Vec<serde_json::Value>>,
    /// Expanded input sent to the model; the raw value remains available for
    /// hook and keyword checks, matching CC `preExpansionValue`.
    pub pre_expansion_value: Option<String>,
    /// Pasted text/image metadata is carried until execution. Images are
    /// materialized only when the command reaches the query boundary.
    pub pasted_contents:
        BTreeMap<usize, crate::components::prompt_input::input_paste::PastedContent>,
    pub mode: String,
    pub priority: QueuePriority,
    pub agent_id: Option<String>,
    pub is_meta: bool,
    /// Maps to: CC `types/textInputTypes.ts:336-341` `origin`: where the
    /// command came from, stamped onto the user message it becomes; `None`
    /// is the keyboard. Only channel messages set it
    /// (`enqueue_channel_message_notification`).
    pub origin: Option<crate::types::message::MessageOrigin>,
    pub uuid: Option<String>,
    pub skip_slash_commands: bool,
    /// Maps to: CC `types/textInputTypes.ts:342-349` `workload`: the tag the
    /// turn that runs this command carries (`utils/workloadContext.ts`), for
    /// `cc_workload=` in the billing header. Set on scheduled-task fires.
    pub workload: Option<String>,
    /// Maps to: CC `types/textInputTypes.ts:305` `orphanedPermission`, on an
    /// `orphaned-permission` command (`print.ts:5288-5295`).
    pub orphaned_permission: Option<OrphanedPermission>,
}

impl QueuedCommand {
    pub fn new(value: impl Into<String>, mode: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            value_blocks: None,
            pre_expansion_value: None,
            pasted_contents: BTreeMap::new(),
            mode: mode.into(),
            priority: QueuePriority::Next,
            agent_id: None,
            is_meta: false,
            origin: None,
            uuid: None,
            skip_slash_commands: false,
            workload: None,
            orphaned_permission: None,
        }
    }

    /// CC's `value` as queued (`PromptValue`, `print.ts:417`): the blocks
    /// when it was sent as blocks, otherwise the string.
    pub fn prompt_value(&self) -> serde_json::Value {
        self.value_blocks.clone().map_or_else(
            || serde_json::Value::String(self.value.clone()),
            serde_json::Value::Array,
        )
    }
}

static COMMAND_QUEUE: LazyLock<Mutex<Vec<QueuedCommand>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));
static QUEUE_SUBSCRIBERS: LazyLock<Mutex<Vec<async_channel::Sender<()>>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

#[cfg(test)]
pub static TEST_QUEUE_LOCK: LazyLock<TestStateLock> = LazyLock::new(TestStateLock::new);

fn notify_subscribers() {
    QUEUE_SUBSCRIBERS.lock().unwrap().retain(|sender| {
        if sender.is_closed() {
            return false;
        }
        // Coalesce mutations while a component has not consumed its prior
        // notification, like useSyncExternalStore's frozen snapshot update.
        let _ = sender.try_send(());
        true
    });
}

/// Subscribes to queue mutations. Dropping the receiver unregisters lazily on
/// the next notification.
pub fn subscribe_to_command_queue() -> async_channel::Receiver<()> {
    let (sender, receiver) = async_channel::bounded(1);
    QUEUE_SUBSCRIBERS.lock().unwrap().push(sender);
    receiver
}

/// Maps to CC `messageQueueManager.ts#recheckCommandQueue`.
pub fn recheck_command_queue() {
    if get_command_queue_length() > 0 {
        notify_subscribers();
    }
}

/// Maps to: CC `messageQueueManager.ts:128-135` `enqueue` — pushes the
/// command as given. CC's `priority ?? 'next'` fallback lives in the Rust
/// constructor default (`QueuedCommand::new` → `Next`); CC never invents a
/// uuid here (the REPL submit path stamps one, notification callers leave it
/// unset and the consumed-uuid bookkeeping skips them, query.ts:1637).
pub fn enqueue(command: QueuedCommand) {
    COMMAND_QUEUE.lock().unwrap().push(command);
    notify_subscribers();
    log_operation("enqueue");
}

/// Maps to CC `messageQueueManager.ts#enqueuePendingNotification`.
/// CC `priority ?? 'later'` (:143) respects an explicit caller value — the
/// live branch: LocalShellTask stamps `'next'` on interactive-prompt
/// notifications so they drain mid-turn (LocalShellTask.tsx:125-128).
/// The Rust field is non-optional, so every caller writes its CC site's
/// value explicitly; unconditionally forcing `Later` here silently rebucketed
/// those 'next' notifications. No invented uuid either (see `enqueue`).
pub fn enqueue_pending_notification(command: QueuedCommand) {
    COMMAND_QUEUE.lock().unwrap().push(command);
    notify_subscribers();
    log_operation("enqueue");
}

/// Maps to CC `messageQueueManager.ts:97-100` `getCommandQueueLength`.
pub fn get_command_queue_length() -> usize {
    COMMAND_QUEUE.lock().unwrap().len()
}

/// Maps to CC `messageQueueManager.ts:90-93` `getCommandQueue`.
pub fn get_command_queue() -> Vec<QueuedCommand> {
    COMMAND_QUEUE.lock().unwrap().clone()
}

/// Returns the current queue snapshot for reactive consumers.
///
/// Maps to CC `messageQueueManager.ts:78-81` `getCommandQueueSnapshot`. Rust cannot
/// expose a frozen JavaScript array, so the snapshot is an owned clone; the
/// subscription notification still carries the same mutation boundary.
pub fn get_command_queue_snapshot() -> Vec<QueuedCommand> {
    get_command_queue()
}

/// Maps to CC `messageQueueManager.ts:104-106` `hasCommandsInQueue`.
pub fn has_commands_in_queue() -> bool {
    get_command_queue_length() > 0
}

/// Maps to CC `messageQueueManager.ts#peek`.
pub fn peek(filter: impl Fn(&QueuedCommand) -> bool) -> Option<QueuedCommand> {
    let queue = COMMAND_QUEUE.lock().unwrap();
    let mut best: Option<&QueuedCommand> = None;
    let mut best_priority = u8::MAX;
    for command in queue.iter() {
        if !filter(command) {
            continue;
        }
        let priority = command.priority.rank();
        if priority < best_priority {
            best_priority = priority;
            best = Some(command);
        }
    }
    best.cloned()
}

/// Maps to CC `messageQueueManager.ts#dequeue`.
pub fn dequeue(filter: impl Fn(&QueuedCommand) -> bool) -> Option<QueuedCommand> {
    let mut queue = COMMAND_QUEUE.lock().unwrap();
    let mut best_idx = None;
    let mut best_priority = u8::MAX;
    for (idx, command) in queue.iter().enumerate() {
        if !filter(command) {
            continue;
        }
        let priority = command.priority.rank();
        if priority < best_priority {
            best_priority = priority;
            best_idx = Some(idx);
        }
    }
    let idx = best_idx?;
    let command = queue.remove(idx);
    drop(queue);
    notify_subscribers();
    log_operation("dequeue");
    Some(command)
}

/// Maps to CC `messageQueueManager.ts:199-212` `dequeueAll`.
pub fn dequeue_all() -> Vec<QueuedCommand> {
    let mut queue = COMMAND_QUEUE.lock().unwrap();
    if queue.is_empty() {
        return Vec::new();
    }
    let commands = std::mem::take(&mut *queue);
    drop(queue);
    notify_subscribers();
    for _ in &commands {
        log_operation("dequeue");
    }
    commands
}

/// Maps to CC `messageQueueManager.ts#dequeueAllMatching`.
pub fn dequeue_all_matching(predicate: impl Fn(&QueuedCommand) -> bool) -> Vec<QueuedCommand> {
    let mut queue = COMMAND_QUEUE.lock().unwrap();
    let mut matched = Vec::new();
    let mut remaining = Vec::new();
    for command in queue.drain(..) {
        if predicate(&command) {
            matched.push(command);
        } else {
            remaining.push(command);
        }
    }
    *queue = remaining;
    drop(queue);
    if !matched.is_empty() {
        notify_subscribers();
    }
    for _ in &matched {
        log_operation("dequeue");
    }
    matched
}

/// Maps to CC `messageQueueManager.ts:273-295` `remove`.
///
/// The JS owner removes by object identity.  Rust's queue carrier is cloned
/// at the snapshot boundary, so equality is the stable representation-level
/// equivalent; only one matching queue row is removed for each requested
/// value, preserving duplicate rows just as identity removal does.
pub fn remove(commands_to_remove: &[QueuedCommand]) {
    if commands_to_remove.is_empty() {
        return;
    }
    let mut queue = COMMAND_QUEUE.lock().unwrap();
    let before = queue.len();
    let mut removed_count = 0;
    for command in commands_to_remove {
        if let Some(index) = queue.iter().position(|candidate| candidate == command) {
            queue.remove(index);
            removed_count += 1;
        }
    }
    let changed = queue.len() != before;
    drop(queue);
    if changed {
        notify_subscribers();
    }
    for _ in 0..removed_count {
        log_operation("remove");
    }
}

/// Maps to CC `messageQueueManager.ts:298-318` `removeByFilter`.
pub fn remove_by_filter(predicate: impl Fn(&QueuedCommand) -> bool) -> Vec<QueuedCommand> {
    let mut queue = COMMAND_QUEUE.lock().unwrap();
    let mut removed = Vec::new();
    let mut retained = Vec::with_capacity(queue.len());
    for command in queue.drain(..) {
        if predicate(&command) {
            removed.push(command);
        } else {
            retained.push(command);
        }
    }
    *queue = retained;
    drop(queue);
    if !removed.is_empty() {
        notify_subscribers();
        for _ in &removed {
            log_operation("remove");
        }
    }
    removed
}

/// Maps to: CC `messageQueueManager.ts:525-532` `getCommandsByMaxPriority` —
/// a pure peek: filters the queue by priority threshold without removing.
/// CC's `PRIORITY_ORDER[cmd.priority ?? 'next']` fallback is already baked in
/// here because the Rust field is non-optional with `Next` as the constructor
/// default. Live CC consumers: the print-mode abort-on-'now' subscription
/// (cli/print.ts:1860, `HeadlessStreaming::ask` in cli/print.rs) and the
/// mid-turn drain peek (query.ts:1569, projected in Rust as the single-step
/// `drain_queued_commands_snapshot` in query.rs).
pub fn get_commands_by_max_priority(max_priority: QueuePriority) -> Vec<QueuedCommand> {
    let threshold = max_priority.rank_for_query();
    let queue = COMMAND_QUEUE.lock().unwrap();
    queue
        .iter()
        .filter(|command| command.priority.rank_for_query() <= threshold)
        .cloned()
        .collect()
}

/// Maps to CC `messageQueueManager.ts#clearCommandQueue`.
pub fn clear_command_queue() {
    let mut queue = COMMAND_QUEUE.lock().unwrap();
    if queue.is_empty() {
        return;
    }
    queue.clear();
    drop(queue);
    notify_subscribers();
}

/// Maps to CC `messageQueueManager.ts:334-337` `resetCommandQueue`.
///
/// The JS reset also resets its frozen snapshot.  Rust snapshots are cloned
/// on demand, so clearing the queue is the complete equivalent.
pub fn reset_command_queue() {
    clear_command_queue();
}

/// Maps to CC `messageQueueManager.ts:350-356` `isPromptInputModeEditable`.
pub fn is_prompt_input_mode_editable(mode: &str) -> bool {
    mode != "task-notification"
}

/// Maps to CC `messageQueueManager.ts:359-365` `isQueuedCommandEditable`: task notifications and meta commands
/// must never leak their raw payload into the prompt editor.
pub fn is_queued_command_editable(command: &QueuedCommand) -> bool {
    is_prompt_input_mode_editable(&command.mode) && !command.is_meta
}

/// Maps to CC `messageQueueManager.ts:368-375` `isQueuedCommandVisible`: the
/// editable commands, and in a build with channels a channel message too —
/// shown so the keyboard user sees what arrived, never editable (raw XML).
pub fn is_queued_command_visible(command: &QueuedCommand) -> bool {
    use crate::utils::feature_flags::{FeatureFlag, feature_enabled};
    if (feature_enabled(FeatureFlag::Kairos) || feature_enabled(FeatureFlag::KairosChannels))
        && command
            .origin
            .as_ref()
            .and_then(|origin| origin.get("kind"))
            .and_then(serde_json::Value::as_str)
            == Some("channel")
    {
        return true;
    }
    is_queued_command_editable(command)
}

/// Maps to CC `messageQueueManager.ts:541-547` `isSlashCommand`.
///
/// This intentionally remains separate from `queue_processor::is_slash_command`:
/// CC has two source-defined predicates.  The manager predicate honors
/// `skipSlashCommands` for bridge/remote input; queueProcessor's private
/// batching predicate only checks the value shape.
pub fn is_slash_command(command: &QueuedCommand) -> bool {
    use crate::utils::string_utils::JsTrim as _;
    // CC `typeof cmd.value === 'string'`: a value sent as blocks never is.
    command.value_blocks.is_none()
        && command.value.js_trim_start().starts_with('/')
        && !command.skip_slash_commands
}

/// Maps to CC `messageQueueManager.ts:390-412` `extractImagesFromValue`: a
/// value's base64 image blocks as pasted images, numbered from `start_id`;
/// none for a string value (`None`).
fn extract_images_from_value(
    blocks: Option<&[serde_json::Value]>,
    start_id: usize,
) -> Vec<crate::components::prompt_input::input_paste::PastedContent> {
    let Some(blocks) = blocks else {
        return Vec::new();
    };
    let mut images = Vec::new();
    for block in blocks {
        if block["type"] == "image" && block["source"]["type"] == "base64" {
            images.push(
                crate::components::prompt_input::input_paste::PastedContent::Image {
                    id: start_id + images.len(),
                    media_type: block["source"]["media_type"].as_str().map(str::to_owned),
                    data: block["source"]["data"].as_str().map(str::to_owned),
                    filename: Some(format!("image{}", images.len() + 1)),
                    dimensions: None,
                    source_path: None,
                },
            );
        }
    }
    images
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopAllEditableResult {
    pub text: String,
    pub cursor_offset: usize,
    pub images: Vec<crate::components::prompt_input::input_paste::PastedContent>,
}

/// Maps to CC `popAllEditable(currentInput, currentCursorOffset)`.
pub fn pop_all_editable(
    current_input: &str,
    current_cursor_offset: usize,
) -> Option<PopAllEditableResult> {
    let mut queue = COMMAND_QUEUE.lock().unwrap();
    let mut editable = Vec::new();
    let mut retained = Vec::new();
    for command in queue.drain(..) {
        if is_queued_command_editable(&command) {
            editable.push(command);
        } else {
            retained.push(command);
        }
    }
    if editable.is_empty() {
        *queue = retained;
        return None;
    }
    let queued_text = editable
        .iter()
        .map(|command| command.value.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let text = [queued_text.as_str(), current_input]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let cursor_offset = if current_input.is_empty() {
        queued_text.len()
    } else {
        queued_text.len() + 1 + current_cursor_offset.min(current_input.len())
    };
    let mut images = Vec::new();
    // Use timestamp as base for unique IDs
    let mut next_image_id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as usize);
    for command in &editable {
        images.extend(
            command
                .pasted_contents
                .values()
                .filter(|content| {
                    matches!(
                        content,
                        crate::components::prompt_input::input_paste::PastedContent::Image {
                            data: Some(data),
                            ..
                        } if !data.is_empty()
                    )
                })
                .cloned(),
        );
        // Bridge/remote commands may embed images directly in ContentBlockParam[].
        let command_images =
            extract_images_from_value(command.value_blocks.as_deref(), next_image_id);
        next_image_id += command_images.len();
        images.extend(command_images);
    }
    *queue = retained;
    drop(queue);
    notify_subscribers();
    for _ in &editable {
        log_operation("popAll");
    }
    Some(PopAllEditableResult {
        text,
        cursor_offset,
        images,
    })
}

// Backward-compatible aliases from CC `messageQueueManager.ts:491-516`.
// Keep these in the same owner so older consumers do not recreate a second
// pending-notification queue abstraction.
/// Deprecated alias for `subscribe_to_command_queue`.
pub fn subscribe_to_pending_notifications() -> async_channel::Receiver<()> {
    subscribe_to_command_queue()
}

/// Deprecated alias for `get_command_queue_snapshot`.
pub fn get_pending_notifications_snapshot() -> Vec<QueuedCommand> {
    get_command_queue_snapshot()
}

/// Deprecated alias for `has_commands_in_queue`.
pub fn has_pending_notifications() -> bool {
    has_commands_in_queue()
}

/// Deprecated alias for `get_command_queue_length`.
pub fn get_pending_notifications_count() -> usize {
    get_command_queue_length()
}

/// Deprecated alias for `recheck_command_queue`.
pub fn recheck_pending_notifications() {
    recheck_command_queue();
}

/// Deprecated alias for `dequeue` without a filter.
pub fn dequeue_pending_notification() -> Option<QueuedCommand> {
    dequeue(|_| true)
}

/// Deprecated alias for `reset_command_queue`.
pub fn reset_pending_notifications() {
    reset_command_queue();
}

/// Deprecated alias for `clear_command_queue`.
pub fn clear_pending_notifications() {
    clear_command_queue();
}

fn log_operation(_operation: &str) {
    // Maps to CC `logOperation(...)` -> `recordQueueOperation(...)`.
    // Queue-operation persistence remains an explicit seam even though the
    // main session transcript writer is live.
}
