//! Maps to the external-editor hint effect in
//! `components/PromptInput/Notifications.tsx`.
//!
//! Official Claude Code shows an immediate footer notification when the prompt
//! input wraps and an external editor is configured. This module keeps that
//! producer as a pure function over already-known UI/runtime inputs; it does not
//! detect editors, read settings, log analytics, or mutate notification state.

#![allow(dead_code)]

use crate::context::notifications::{Notification, NotificationPriority, NotificationSegment};
use std::path::Path;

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

pub fn external_editor_hint_notification_from_state(
    is_input_wrapped: bool,
    is_showing_compact_message: bool,
    api_key_status: ApiKeyVerificationStatus,
    editor: Option<&str>,
) -> Option<Notification> {
    if !is_input_wrapped
        || is_showing_compact_message
        || !api_key_status.allows_external_editor_hint()
    {
        return None;
    }

    let editor = editor.map(str::trim).filter(|value| !value.is_empty())?;
    Some(external_editor_hint_notification(editor))
}

pub fn external_editor_hint_notification(editor: &str) -> Notification {
    let text = format!("ctrl+g to edit in {}", to_ide_display_name(editor));
    Notification::text(
        EXTERNAL_EDITOR_HINT_KEY,
        text.clone(),
        NotificationPriority::Immediate,
    )
    .with_segments(vec![NotificationSegment::text(text).with_dim(true)])
    .with_timeout_ms(EXTERNAL_EDITOR_HINT_TIMEOUT_MS)
}

/// Pure counterpart of official `utils/ide.ts#toIDEDisplayName()` for the editor
/// names used by the PromptInput external-editor hint. It intentionally accepts
/// an explicit string instead of probing the environment.
pub fn to_ide_display_name(editor: &str) -> String {
    let trimmed = editor.trim();
    if trimmed.is_empty() {
        return "IDE".to_string();
    }

    if let Some(name) = editor_display_name(trimmed) {
        return name.to_string();
    }

    let command = trimmed.split_whitespace().next().unwrap_or(trimmed);
    let command_name = Path::new(command)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(command)
        .trim()
        .to_ascii_lowercase();
    if let Some(name) = editor_display_name(&command_name) {
        return name.to_string();
    }

    capitalize(&command_name)
}

fn editor_display_name(value: &str) -> Option<&'static str> {
    match value.trim().to_ascii_lowercase().as_str() {
        "code" | "vscode" => Some("VS Code"),
        "cursor" => Some("Cursor"),
        "windsurf" => Some("Windsurf"),
        "antigravity" => Some("Antigravity"),
        "pycharm" => Some("PyCharm"),
        "intellij" => Some("IntelliJ IDEA"),
        "webstorm" => Some("WebStorm"),
        "phpstorm" => Some("PhpStorm"),
        "rubymine" => Some("RubyMine"),
        "clion" => Some("CLion"),
        "goland" => Some("GoLand"),
        "rider" => Some("Rider"),
        "datagrip" => Some("DataGrip"),
        "appcode" => Some("AppCode"),
        "dataspell" => Some("DataSpell"),
        "aqua" => Some("Aqua"),
        "gateway" => Some("Gateway"),
        "fleet" => Some("Fleet"),
        "androidstudio" => Some("Android Studio"),
        "vi" | "vim" => Some("Vim"),
        "nano" => Some("nano"),
        "notepad" | "start /wait notepad" => Some("Notepad"),
        "emacs" => Some("Emacs"),
        "subl" => Some("Sublime Text"),
        "atom" => Some("Atom"),
        _ => None,
    }
}

fn capitalize(value: &str) -> String {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    first.to_uppercase().collect::<String>() + chars.as_str()
}
