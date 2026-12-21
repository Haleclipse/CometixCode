//! Maps to: CC `components/messages/UserToolResultMessage/utils.tsx`.
//! Rust keeps these line/segment DTOs at the UserToolResultMessage boundary so
//! per-tool UI ports can return main-screen render data without a separate
//! aggregate renderer layer.

use crate::components::structured_diff::color_diff::SyntaxHighlightTheme;
use iocraft::Color;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolRenderTone {
    Normal,
    Success,
    Warning,
    Error,
    Inactive,
    /// The theme's `text` key, as a `color='text'` row
    /// (`StructuredDiff/Fallback.tsx:352`, `:457`).
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolRenderBackground {
    DiffAdded,
    DiffRemoved,
    DiffAddedDimmed,
    DiffRemovedDimmed,
    DiffAddedWord,
    DiffRemovedWord,
    /// A color the producer resolved itself — color-diff paints with its own
    /// palette (`native-ts/color-diff/index.ts:282-362`), not the theme's
    /// diff keys.
    Color(Color),
}

impl ToolRenderBackground {
    /// The theme's diff keys for the semantic backgrounds (the colors
    /// `StructuredDiffFallback` paints with); a resolved color as it is.
    pub fn resolve(self, theme: &crate::utils::theme::Theme) -> Color {
        match self {
            Self::DiffAdded => theme.diff_added,
            Self::DiffRemoved => theme.diff_removed,
            Self::DiffAddedDimmed => theme.diff_added_dimmed,
            Self::DiffRemovedDimmed => theme.diff_removed_dimmed,
            Self::DiffAddedWord => theme.diff_added_word,
            Self::DiffRemovedWord => theme.diff_removed_word,
            Self::Color(color) => color,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolRenderSegment {
    pub text: String,
    pub foreground: Option<Color>,
    pub background: Option<ToolRenderBackground>,
    /// SGR dim (`\x1b[2m`), as color-diff writes it.
    pub dim: bool,
    /// CC `<Text dimColor>`: ThemedText resolves it to the theme's `inactive`
    /// color (`ThemedText.tsx:106-112`), not to SGR dim.
    pub dim_color: bool,
    pub bold: bool,
}

impl ToolRenderSegment {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            foreground: None,
            background: None,
            dim: false,
            dim_color: false,
            bold: false,
        }
    }

    pub fn with_dim_color(mut self, dim_color: bool) -> Self {
        self.dim_color = dim_color;
        self
    }

    pub fn with_background(mut self, background: ToolRenderBackground) -> Self {
        self.background = Some(background);
        self
    }

    pub fn with_dim(mut self, dim: bool) -> Self {
        self.dim = dim;
        self
    }

    pub fn with_bold(mut self, bold: bool) -> Self {
        self.bold = bold;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolRenderLine {
    pub text: String,
    pub tone: ToolRenderTone,
    pub background: Option<ToolRenderBackground>,
    pub dim: bool,
    pub segments: Vec<ToolRenderSegment>,
    /// Maps to: CC `<MessageResponse height={n}>` (`MessageResponse.tsx:8`,
    /// `:18`) around this line — the row box is `n` rows tall with
    /// `overflowY="hidden"`, so a line that wraps past it shows its first
    /// rows only. `None` is a response without `height`: the line wraps in
    /// full.
    pub height: Option<u32>,
}

impl ToolRenderLine {
    pub fn new(text: impl Into<String>, tone: ToolRenderTone) -> Self {
        Self {
            text: text.into(),
            tone,
            background: None,
            dim: false,
            segments: Vec::new(),
            height: None,
        }
    }

    pub fn with_height(mut self, height: u32) -> Self {
        self.height = Some(height);
        self
    }

    pub fn with_background(mut self, background: ToolRenderBackground) -> Self {
        self.background = Some(background);
        self
    }

    pub fn with_dim(mut self, dim: bool) -> Self {
        self.dim = dim;
        self
    }

    pub fn with_segments(mut self, segments: Vec<ToolRenderSegment>) -> Self {
        self.segments = segments;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolRenderOptions {
    pub verbose: bool,
    pub is_transcript_mode: bool,
    pub terminal_width: usize,
    pub syntax_highlighting: bool,
    pub syntax_theme: SyntaxHighlightTheme,
    /// CC `useTheme()`'s theme name as the drawing component read it — what
    /// color-diff's `render(themeName, …)` builds its palette from.
    pub theme_name: crate::utils::theme::ThemeName,
    /// CC `useShortcutDisplay('app:toggleTranscript', 'Global', 'ctrl+o')` as
    /// the drawing component reads it — the shortcut the tool components that
    /// call the hook themselves show (TaskOutput, the fallback error).
    pub transcript_shortcut: String,
    /// What CC's `<CtrlOToExpand />` renders where the drawing component sits:
    /// `None` inside a sub-agent (`SubAgentProvider`) or virtual list.
    pub ctrl_o_to_expand: Option<String>,
    /// CC `InVirtualListContext` as `OutputLine` reads it — its
    /// `renderTruncatedContent(…, inVirtualList)` drops the expand hint.
    pub in_virtual_list: bool,
    /// CC `style?: 'condensed'`, the `{ style, verbose }` every
    /// `renderToolResultMessage` receives.
    pub style: Option<String>,
}

impl Default for ToolRenderOptions {
    fn default() -> Self {
        Self {
            verbose: false,
            is_transcript_mode: false,
            terminal_width: 80,
            syntax_highlighting: true,
            syntax_theme: SyntaxHighlightTheme::Dark,
            theme_name: crate::utils::theme::ThemeName::Dark,
            transcript_shortcut: "ctrl+o".to_string(),
            ctrl_o_to_expand: Some("(ctrl+o to expand)".to_string()),
            in_virtual_list: false,
            style: None,
        }
    }
}

impl ToolRenderOptions {
    pub fn show_full(&self) -> bool {
        self.verbose || self.is_transcript_mode
    }
}

// ─── Shared tool-result parsing/formatting helpers ───────────────────────
// Deliberate deviation: CC inlines these small helpers inside each tool's
// UI.tsx; the Rust ports share one copy at the UserToolResultMessage
// boundary. File sizes come from `utils::format::format_file_size`, CC's
// `utils/format.ts#formatFileSize`.

pub(crate) fn pretty_json_for_display(value: &serde_json::Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| json_stringify_for_display(value))
}

pub(crate) fn first_string(value: &serde_json::Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        value
            .get(*key)
            .and_then(|value| value.as_str())
            .map(String::from)
    })
}

pub(crate) fn first_bool(value: &serde_json::Value, keys: &[&str]) -> Option<bool> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(|value| value.as_bool()))
}

pub(crate) fn first_i64(value: &serde_json::Value, keys: &[&str]) -> Option<i64> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(|value| value.as_i64()))
}

pub(crate) fn json_stringify_for_display(value: &serde_json::Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| value.to_string())
}

pub(crate) fn value_to_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(items) => items
            .iter()
            .map(block_content_text)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        serde_json::Value::Object(_) => block_content_text(value),
        _ => String::new(),
    }
}

pub(crate) fn block_content_text(block: &serde_json::Value) -> String {
    if let Some(text) = first_string(block, &["text", "thinking", "content"]) {
        return text;
    }
    match block.get("content") {
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .map(block_content_text)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Some(value) => value_to_text(value),
        None => String::new(),
    }
}
