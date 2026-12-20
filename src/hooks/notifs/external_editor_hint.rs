//! Maps to the external-editor hint in
//! `components/PromptInput/Notifications.tsx:130-166`: the notification it
//! adds. Its effect (when to add or remove it) lives in `Notifications`,
//! `components/prompt_input/notifications.rs`, as in CC.

use crate::context::notifications::{Notification, NotificationPriority, NotificationSegment};

pub const EXTERNAL_EDITOR_HINT_KEY: &str = "external-editor-hint";
pub const EXTERNAL_EDITOR_HINT_TIMEOUT_MS: u64 = 5_000;

/// `<Text dimColor><ConfigurableShortcutHint … description={`edit in
/// ${toIDEDisplayName(editor)}`} /></Text>` (`:142-153`). `editor` is
/// `getExternalEditor()` and `shortcut` the `chat:externalEditor` shortcut in
/// the Chat context (`useShortcutDisplay`, fallback `ctrl+g`).
pub fn external_editor_hint_notification(editor: &str, shortcut: &str) -> Notification {
    let text = format!(
        "{shortcut} to edit in {}",
        crate::utils::ide::to_ide_display_name(Some(editor))
    );
    Notification::text(
        EXTERNAL_EDITOR_HINT_KEY,
        text.clone(),
        NotificationPriority::Immediate,
    )
    // `dimColor` is ThemedText's `inactive` (`ThemedText.tsx:106-130`), the
    // color an uncolored notification segment already takes; no SGR dim.
    .with_segments(vec![NotificationSegment::text(text)])
    .with_timeout_ms(EXTERNAL_EDITOR_HINT_TIMEOUT_MS)
}
