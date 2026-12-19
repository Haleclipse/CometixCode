//! Maps to the external-editor hint effect in
//! `components/PromptInput/Notifications.tsx`.
//!
//! Official Claude Code shows an immediate footer notification when the prompt
//! input wraps and an external editor is configured. This module keeps that
//! producer as a pure function over already-known UI/runtime inputs; it does not
//! detect editors, read settings, log analytics, or mutate notification state.

#![allow(dead_code)]

use crate::context::notifications::{Notification, NotificationPriority, NotificationSegment};

pub const EXTERNAL_EDITOR_HINT_KEY: &str = "external-editor-hint";
pub const EXTERNAL_EDITOR_HINT_TIMEOUT_MS: u64 = 5_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiKeyVerificationStatus {
    Valid,
    Invalid,
    Missing,
    Unknown,
}

impl ApiKeyVerificationStatus {
    fn allows_external_editor_hint(self) -> bool {
        !matches!(self, Self::Invalid | Self::Missing)
    }
}

/// Maps to: CC `Notifications.tsx:130-157`. `editor` is `getExternalEditor()`
/// and `shortcut` the hint's `chat:externalEditor` shortcut in the Chat
/// context (`useShortcutDisplay`, fallback `ctrl+g`).
pub fn external_editor_hint_notification_from_state(
    is_input_wrapped: bool,
    is_showing_compact_message: bool,
    api_key_status: ApiKeyVerificationStatus,
    editor: Option<&str>,
    shortcut: &str,
) -> Option<Notification> {
    if !is_input_wrapped
        || is_showing_compact_message
        || !api_key_status.allows_external_editor_hint()
    {
        return None;
    }

    let editor = editor.filter(|value| !value.is_empty())?;
    Some(external_editor_hint_notification(editor, shortcut))
}

/// `<Text dimColor><ConfigurableShortcutHint … description={`edit in
/// ${toIDEDisplayName(editor)}`} /></Text>` (`:142-153`).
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
