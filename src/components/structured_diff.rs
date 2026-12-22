//! UI-only main-screen StructuredDiff renderer.
//! This ports the official `components/StructuredDiff.tsx` native color-diff
//! path where it is safe for terminal scrollback: recorded hunks are formatted
//! in memory, syntax-highlighted with `syntect` using `bat`'s bundled syntax
//! and theme assets (dark/light), plus an ANSI palette matching official
//! `color-diff-napi` `ANSI_SCOPES`, and word-diffed as the TS port does
//! (jsdiff `diffArrays` over its tokenizer). It does not read files, execute
//! tools, or enter RawAnsi/fullscreen/NoSelect branches.

pub mod color_diff;

use crate::components::messages::user_tool_result_message::utils::{
    ToolRenderBackground, ToolRenderLine, ToolRenderSegment, ToolRenderTone,
};
use crate::components::structured_diff::color_diff::{
    ColorDiffPalette, ColorMode, DiffColor, SyntaxHighlightTheme, ansi_index_color,
};
use crate::types::message::StructuredDiffHunk;
use crate::utils::theme::ThemeName;
use crate::utils::truncate::char_width;
use bat::assets::HighlightingAssets;
use iocraft::prelude::*;
use iocraft::string_width;
use std::{collections::HashMap, path::Path, str::FromStr, sync::OnceLock};
use syntect::{
    easy::HighlightLines,
    highlighting::{
        Color as SyntectColor, ScopeSelectors, Style as SyntectStyle, StyleModifier,
        Theme as SyntectTheme, ThemeItem, ThemeSettings,
    },
    parsing::{SyntaxReference, SyntaxSet},
};

const CHANGE_THRESHOLD: f64 = 0.4;

#[derive(Clone, Debug)]
pub struct SyntaxHighlightOptions {
    pub file_path: Option<String>,
    pub first_line: Option<String>,
    pub theme: SyntaxHighlightTheme,
    /// CC `render(themeName, …)` (`native-ts/color-diff/index.ts:860-862`): the
    /// theme setting name the palette and color mode come from.
    pub theme_name: ThemeName,
    pub prefix_content: Option<String>,
}

struct SyntaxHighlighter {
    inner: HighlightLines<'static>,
    syntax_set: &'static SyntaxSet,
    /// CC `colorToEscape(…, mode)`: token colors are written in the render's
    /// color mode (`index.ts:129-145`).
    mode: ColorMode,
}

impl SyntaxHighlighter {
    fn new(options: &SyntaxHighlightOptions) -> Option<Self> {
        let syntax_set = syntax_set();
        let syntax = detect_syntax(
            syntax_set,
            options.file_path.as_deref(),
            options.first_line.as_deref(),
        )?;
        let mut highlighter = Self {
            inner: HighlightLines::new(syntax, syntect_theme(options.theme)),
            syntax_set,
            mode: ColorMode::detect(options.theme_name.setting_value()),
        };
        if let Some(prefix_content) = options
            .prefix_content
            .as_deref()
            .filter(|content| !content.is_empty())
        {
            highlighter.warm_prefix(prefix_content);
        }
        Some(highlighter)
    }

    fn warm_prefix(&mut self, prefix_content: &str) {
        for line in prefix_content.lines() {
            let line = format!("{line}\n");
            let _ = self.inner.highlight_line(&line, self.syntax_set);
        }
    }

    fn highlight_line(&mut self, code: &str) -> Vec<ToolRenderSegment> {
        let line = format!("{code}\n");
        let ranges = match self.inner.highlight_line(&line, self.syntax_set) {
            Ok(ranges) => ranges,
            Err(_) => return vec![ToolRenderSegment::new(code.to_string())],
        };
        let mut segments = Vec::new();
        for (style, text) in ranges {
            let text = text.trim_end_matches(['\r', '\n']);
            if text.is_empty() {
                continue;
            }
            push_segment_with_style(
                &mut segments,
                text,
                None,
                color_from_syntect_style(style, self.mode),
            );
        }
        if segments.is_empty() {
            vec![ToolRenderSegment::new(code.to_string())]
        } else {
            segments
        }
    }
}

fn syntax_set() -> &'static SyntaxSet {
    static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();
    SYNTAX_SET.get_or_init(|| {
        let assets = HighlightingAssets::from_binary();
        assets
            .get_syntax_set()
            .cloned()
            .unwrap_or_else(|_| SyntaxSet::load_defaults_newlines())
    })
}

#[derive(Clone, Debug)]
struct BatThemeSet {
    dark: SyntectTheme,
    light: SyntectTheme,
    ansi: SyntectTheme,
}

fn bat_themes() -> &'static BatThemeSet {
    static THEMES: OnceLock<BatThemeSet> = OnceLock::new();
    THEMES.get_or_init(|| {
        let assets = HighlightingAssets::from_binary();
        BatThemeSet {
            dark: assets.get_theme("Monokai Extended").clone(),
            light: assets.get_theme("GitHub").clone(),
            // Stock bat `ansi` uses 0–7; official color-diff-napi uses bright 8–15.
            ansi: official_ansi_syntax_theme(),
        }
    })
}

/// Syntect theme matching `rebuild/packages/color-diff-napi` `ANSI_SCOPES`
/// (+ `foreground: ansiIdx(7)`). Scope names are TextMate/syntect equivalents
/// of the highlight.js kinds the TS port colors.
fn official_ansi_syntax_theme() -> SyntectTheme {
    // color-diff-napi/index.ts ANSI_SCOPES
    const KEYWORD: u8 = 13;
    const STORAGE: u8 = 14; // _storage / built_in / type
    const LITERAL: u8 = 12; // literal / number
    const STRING: u8 = 10;
    const TITLE: u8 = 11; // title / title.function / title.class
    const COMMENT: u8 = 8; // comment / meta
    const FOREGROUND: u8 = 7;

    fn ansi_idx(index: u8) -> SyntectColor {
        SyntectColor {
            r: index,
            g: 0,
            b: 0,
            a: 0,
        }
    }

    fn item(scopes: &str, index: u8) -> ThemeItem {
        ThemeItem {
            scope: ScopeSelectors::from_str(scopes).unwrap_or_else(|err| {
                panic!("invalid ANSI syntax scope selector {scopes:?}: {err:?}")
            }),
            style: StyleModifier {
                foreground: Some(ansi_idx(index)),
                background: None,
                font_style: None,
            },
        }
    }

    SyntectTheme {
        name: Some("claude-code-ansi".to_string()),
        author: Some("color-diff-napi ANSI_SCOPES".to_string()),
        settings: ThemeSettings {
            foreground: Some(ansi_idx(FOREGROUND)),
            // alpha=1 → terminal default (bat / color-diff-napi convention)
            background: Some(SyntectColor {
                r: 0,
                g: 0,
                b: 0,
                a: 1,
            }),
            ..ThemeSettings::default()
        },
        scopes: vec![
            item("comment, punctuation.definition.comment", COMMENT),
            item("meta.preprocessor, meta.annotation, annotation", COMMENT),
            item("keyword", KEYWORD),
            item("storage, storage.type, storage.modifier", STORAGE),
            item(
                "support.type, support.class, support.function, support.constant, support.module",
                STORAGE,
            ),
            item(
                "constant.numeric, constant.language, constant.character.escape, constant",
                LITERAL,
            ),
            item("string", STRING),
            item(
                "entity.name.function, entity.name.method, entity.name.class, entity.name.type, entity.name.type.class, entity.other.inherited-class, entity.name.section",
                TITLE,
            ),
        ],
    }
}

fn syntect_theme(theme: SyntaxHighlightTheme) -> &'static SyntectTheme {
    let bat = bat_themes();
    match theme {
        SyntaxHighlightTheme::Dark => &bat.dark,
        SyntaxHighlightTheme::Light => &bat.light,
        SyntaxHighlightTheme::Ansi => &bat.ansi,
        SyntaxHighlightTheme::Named(name) => named_syntect_theme(name),
    }
}

fn named_syntect_theme(name: &'static str) -> &'static SyntectTheme {
    static NAMED_THEMES: OnceLock<std::sync::Mutex<HashMap<&'static str, &'static SyntectTheme>>> =
        OnceLock::new();
    let mut themes = NAMED_THEMES
        .get_or_init(|| std::sync::Mutex::new(HashMap::new()))
        .lock()
        .expect("syntax theme cache mutex should not be poisoned");
    if let Some(theme) = themes.get(name) {
        return *theme;
    }
    let assets = HighlightingAssets::from_binary();
    let theme = Box::leak(Box::new(assets.get_theme(name).clone()));
    themes.insert(name, theme);
    theme
}

/// Maps to: CC `native-ts/color-diff/index.ts:422-451` `detectLanguage`
/// against syntect's table: the file name (CC's `FILENAME_LANGS`; syntect's
/// extension list carries names such as `Makefile`), then the extension,
/// then CC's own first-line rules. Nothing is read from disk — syntect's
/// `find_syntax_for_file` opens the file for a first line when the name says
/// nothing, which CC never does.
fn detect_syntax(
    syntax_set: &'static SyntaxSet,
    file_path: Option<&str>,
    first_line: Option<&str>,
) -> Option<&'static SyntaxReference> {
    if let Some(path) = file_path.map(Path::new) {
        if let Some(name) = path.file_name().and_then(|value| value.to_str()) {
            if let Some(syntax) = syntax_set.find_syntax_by_extension(name) {
                return Some(syntax);
            }
        }
        if let Some(extension) = path.extension().and_then(|value| value.to_str()) {
            if let Some(syntax) = syntax_set.find_syntax_by_extension(extension) {
                return Some(syntax);
            }
        }
    }
    // CC `:437-449`: `if (firstLine)`, one BOM stripped, then fixed tests.
    let line = first_line.filter(|line| !line.is_empty())?;
    let line = line.strip_prefix('\u{feff}').unwrap_or(line);
    let language = if line.starts_with("#!") {
        if line.contains("bash") || line.contains("/sh") {
            Some("bash")
        } else if line.contains("python") {
            Some("python")
        } else if line.contains("node") {
            Some("javascript")
        } else if line.contains("ruby") {
            Some("ruby")
        } else if line.contains("perl") {
            Some("perl")
        } else {
            None
        }
    } else if line.starts_with("<?php") {
        Some("php")
    } else if line.starts_with("<?xml") {
        Some("xml")
    } else {
        None
    }?;
    syntax_set.find_syntax_by_token(language)
}

fn color_from_syntect_style(style: SyntectStyle, mode: ColorMode) -> Option<Color> {
    let color = style.foreground;
    match color.a {
        // bat / color-diff-napi ANSI themes encode palette indexes as `r` with
        // alpha 0 (including bright 8–15 used by official ANSI_SCOPES).
        0 => Some(ansi_index_color(color.r)),
        // bat/syntect use alpha 1 as a terminal-default sentinel.
        1 => None,
        _ => DiffColor::Rgb(color.r, color.g, color.b).resolve(mode),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiffLineKind {
    Add,
    Remove,
    NoChange,
}

#[derive(Clone, Debug)]
struct LineObject {
    code: String,
    kind: DiffLineKind,
    original_code: String,
}

#[derive(Clone, Debug)]
struct NumberedDiffLine {
    code: String,
    kind: DiffLineKind,
    line_number: usize,
    original_code: String,
    /// CC `ranges[i]` (`index.ts:897-909`): the word diff of the adjacent
    /// pair this line is in, shared by both of its lines; `None` outside a
    /// pair, when dim, over the change threshold, or with both lines empty.
    word_diff: Option<std::sync::Arc<Vec<WordDiffPart>>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WordDiffKind {
    Common,
    Added,
    Removed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WordDiffPart {
    kind: WordDiffKind,
    value: String,
}

#[derive(Clone, Debug)]
pub struct ColorDiff {
    hunk: StructuredDiffHunk,
    first_line: Option<String>,
    file_path: String,
    prefix_content: Option<String>,
}

impl ColorDiff {
    pub fn new(
        hunk: StructuredDiffHunk,
        first_line: Option<String>,
        file_path: impl Into<String>,
        prefix_content: Option<String>,
    ) -> Self {
        Self {
            hunk,
            first_line,
            file_path: file_path.into(),
            prefix_content,
        }
    }

    /// Maps to: CC `index.ts:860-932` `ColorDiff.render(themeName, width,
    /// dim)`; `theme` is the syntax theme `getSyntaxTheme` resolves for it.
    pub fn render(
        &self,
        theme: SyntaxHighlightTheme,
        theme_name: ThemeName,
        width: usize,
        dim: bool,
    ) -> Vec<ToolRenderLine> {
        let syntax = SyntaxHighlightOptions {
            file_path: (!self.file_path.is_empty()).then(|| self.file_path.clone()),
            first_line: self.first_line.clone(),
            theme,
            theme_name,
            prefix_content: self.prefix_content.clone(),
        };
        render_hunk(&self.hunk, dim, width.max(1), Some(&syntax))
    }
}

#[derive(Clone, Debug)]
pub struct ColorFile {
    code: String,
    file_path: String,
}

impl ColorFile {
    pub fn new(code: impl Into<String>, file_path: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            file_path: file_path.into(),
        }
    }

    /// Maps to: CC `index.ts:944-967` `ColorFile.render(themeName, width,
    /// dim)`: numbered, highlighted rows with no backgrounds
    /// (`intoLines(…, skipBg = true)`); the line number is in the palette
    /// foreground, dimmed unless the whole row is (`addLineNumber`, `:726-745`).
    pub fn render(
        &self,
        theme: SyntaxHighlightTheme,
        theme_name: ThemeName,
        width: usize,
        dim: bool,
    ) -> Vec<ToolRenderLine> {
        let lines = split_code_lines(&self.code);
        if lines.is_empty() {
            return Vec::new();
        }
        let syntax = SyntaxHighlightOptions {
            file_path: (!self.file_path.is_empty()).then(|| self.file_path.clone()),
            first_line: lines.first().cloned(),
            theme,
            theme_name,
            prefix_content: None,
        };
        let palette = ColorDiffPalette::for_theme_name(theme_name.setting_value());
        let foreground = palette.color(palette.foreground);
        let mut highlighter = SyntaxHighlighter::new(&syntax);
        let max_digits = lines.len().to_string().len();
        let content_width = width.saturating_sub(max_digits + 2).max(1);

        lines
            .iter()
            .enumerate()
            .flat_map(|(line_idx, code)| {
                let content_segments = if let Some(highlighter) = highlighter.as_mut() {
                    highlighter.highlight_line(code)
                } else {
                    vec![ToolRenderSegment::new(code.clone())]
                };
                wrap_segments(&content_segments, content_width)
                    .into_iter()
                    .enumerate()
                    .map(move |(wrap_idx, content)| {
                        let prefix = if wrap_idx == 0 {
                            format!(" {:>width$} ", line_idx + 1, width = max_digits)
                        } else {
                            " ".repeat(max_digits + 2)
                        };
                        let mut number = ToolRenderSegment::new(prefix).with_dim(!dim);
                        number.foreground = foreground;
                        let mut all_segments = vec![number];
                        // CC `highlightLine`: unscoped text is the palette
                        // foreground (`defaultStyle`, `scopeColor`).
                        all_segments.extend(content.into_iter().map(|mut segment| {
                            segment.foreground = segment.foreground.or(foreground);
                            segment
                        }));
                        ToolRenderLine::new(segments_text(&all_segments), ToolRenderTone::Normal)
                            .with_dim(dim)
                            .with_segments(all_segments)
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

fn split_code_lines(code: &str) -> Vec<String> {
    let mut lines = code.split('\n').map(str::to_string).collect::<Vec<_>>();
    if lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines
}

/// The rows of `StructuredDiff` with highlighting off, hunk after hunk with
/// `StructuredDiffList`'s dim `...` between them: each hunk is
/// `StructuredDiffFallback`'s `formatDiff` (`StructuredDiff.tsx:157-163`).
pub fn render_hunks(hunks: &[StructuredDiffHunk], dim: bool, width: usize) -> Vec<ToolRenderLine> {
    let mut rendered = Vec::new();
    for (idx, hunk) in hunks.iter().enumerate() {
        if idx > 0 {
            rendered.push(ToolRenderLine::new("...", ToolRenderTone::Inactive));
        }
        rendered.extend(crate::components::structured_diff_fallback::format_diff(
            &hunk.lines,
            hunk.old_start,
            width,
            dim,
        ));
    }
    rendered
}

pub fn render_hunks_with_syntax(
    hunks: &[StructuredDiffHunk],
    dim: bool,
    width: usize,
    syntax: SyntaxHighlightOptions,
) -> Vec<ToolRenderLine> {
    let safe_width = width.max(1);
    let mut rendered = Vec::new();
    for (idx, hunk) in hunks.iter().enumerate() {
        if idx > 0 {
            rendered.push(ToolRenderLine::new("...", ToolRenderTone::Inactive));
        }
        rendered.extend(
            render_color_diff(hunk, &syntax, safe_width, dim)
                .iter()
                .cloned(),
        );
    }
    rendered
}

/// CC's cache key beside the patch (`StructuredDiff.tsx:80`), without the
/// gutter width only fullscreen sets, and with two inputs CC leaves out: the
/// file content, which its renderer ignores (`native-ts/color-diff/index.ts:
/// 866-868`) and `warm_prefix` here reads, and the color mode, which comes
/// from the environment as the rows are made.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RenderKey {
    theme_name: ThemeName,
    syntax_theme: SyntaxHighlightTheme,
    color_mode: ColorMode,
    width: usize,
    dim: bool,
    first_line: Option<String>,
    file_path: Option<String>,
    /// The file content's length and hash.
    prefix_content: Option<(usize, u64)>,
}

type RenderedRows = std::sync::Arc<Vec<ToolRenderLine>>;

/// Rows kept over all hunks. CC's `WeakMap` drops a hunk's rows with the
/// hunk; a value has no such end, so the least recently drawn hunks go once
/// the total is over this.
const RENDER_CACHE_MAX_ROWS: usize = 20_000;

/// Maps to: CC `StructuredDiff.tsx:41-44` `RENDER_CACHE`, hunks in the order
/// they were last drawn.
#[derive(Default)]
struct RenderCache {
    hunks: indexmap::IndexMap<StructuredDiffHunk, HashMap<RenderKey, RenderedRows>>,
    rows: usize,
}

static RENDER_CACHE: std::sync::LazyLock<std::sync::Mutex<RenderCache>> =
    std::sync::LazyLock::new(Default::default);

impl RenderCache {
    fn get(&mut self, hunk: &StructuredDiffHunk, key: &RenderKey) -> Option<RenderedRows> {
        let index = self.hunks.get_index_of(hunk)?;
        let rows = self.hunks[index].get(key).cloned()?;
        self.hunks.move_index(index, self.hunks.len() - 1);
        Some(rows)
    }

    fn insert(&mut self, hunk: &StructuredDiffHunk, key: RenderKey, rows: RenderedRows) {
        let mut per_hunk = self.hunks.shift_remove(hunk).unwrap_or_default();
        self.rows -= per_hunk.values().map(|rows| rows.len()).sum::<usize>();
        // `:109-113`: two widths, dim or not, cover the steady state; past
        // that the terminal is being resized and the old widths are stale.
        if per_hunk.len() >= 4 {
            per_hunk.clear();
        }
        per_hunk.insert(key, rows);
        self.rows += per_hunk.values().map(|rows| rows.len()).sum::<usize>();
        self.hunks.insert(hunk.clone(), per_hunk);
        while self.rows > RENDER_CACHE_MAX_ROWS && self.hunks.len() > 1 {
            let Some((_, oldest)) = self.hunks.shift_remove_index(0) else {
                break;
            };
            self.rows -= oldest.values().map(|rows| rows.len()).sum::<usize>();
        }
    }
}

/// Maps to: CC `StructuredDiff.tsx:58-116` `renderColorDiff`: a hunk's rows,
/// highlighted once per key. The message tree is remounted when the
/// transcript screen opens or closes (`:21-31`). Here, unlike under CC's
/// `memo` (`:118`), a permission dialog's diff also runs again each time the
/// dialog does.
fn render_color_diff(
    hunk: &StructuredDiffHunk,
    syntax: &SyntaxHighlightOptions,
    width: usize,
    dim: bool,
) -> RenderedRows {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let key = RenderKey {
        theme_name: syntax.theme_name,
        syntax_theme: syntax.theme,
        color_mode: ColorMode::detect(syntax.theme_name.setting_value()),
        width,
        dim,
        first_line: syntax.first_line.clone(),
        file_path: syntax.file_path.clone(),
        prefix_content: syntax.prefix_content.as_ref().map(|content| {
            let mut hasher = DefaultHasher::new();
            content.hash(&mut hasher);
            (content.len(), hasher.finish())
        }),
    };
    let cached = RENDER_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(hunk, &key);
    if let Some(rows) = cached {
        return rows;
    }
    let rows = std::sync::Arc::new(
        ColorDiff::new(
            hunk.clone(),
            syntax.first_line.clone(),
            syntax.file_path.clone().unwrap_or_default(),
            syntax.prefix_content.clone(),
        )
        .render(syntax.theme, syntax.theme_name, width, dim),
    );
    RENDER_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(hunk, key, std::sync::Arc::clone(&rows));
    rows
}

pub fn render_preformatted_lines(lines: &[String], dim: bool, width: usize) -> Vec<ToolRenderLine> {
    render_preformatted_lines_inner(lines, dim, width, None)
}

pub fn render_preformatted_lines_with_syntax(
    lines: &[String],
    dim: bool,
    width: usize,
    syntax: SyntaxHighlightOptions,
) -> Vec<ToolRenderLine> {
    render_preformatted_lines_inner(lines, dim, width, Some(&syntax))
}

fn render_preformatted_lines_inner(
    lines: &[String],
    dim: bool,
    width: usize,
    syntax: Option<&SyntaxHighlightOptions>,
) -> Vec<ToolRenderLine> {
    let safe_width = width.max(1);
    let mut rendered = Vec::new();
    let mut chunk = Vec::new();

    for line in lines {
        if line == "..." {
            if !chunk.is_empty() {
                rendered.extend(render_hunk(
                    &preformatted_hunk(&chunk),
                    dim,
                    safe_width,
                    syntax,
                ));
                chunk.clear();
            }
            rendered.push(ToolRenderLine::new("...", ToolRenderTone::Inactive));
        } else {
            chunk.push(strip_preformatted_gutter(line));
        }
    }

    if !chunk.is_empty() {
        rendered.extend(render_hunk(
            &preformatted_hunk(&chunk),
            dim,
            safe_width,
            syntax,
        ));
    }

    rendered
}

/// A hunk around lines that came without a header: its ranges count the
/// lines each side's numbering advances over, so the gutter width taken from
/// the header (`maxLineNumber`) fits them.
fn preformatted_hunk(lines: &[String]) -> StructuredDiffHunk {
    let (mut old_lines, mut new_lines) = (0, 0);
    for line in lines {
        match split_diff_line(line).0 {
            DiffLineKind::Add => new_lines += 1,
            DiffLineKind::Remove => old_lines += 1,
            DiffLineKind::NoChange => {
                old_lines += 1;
                new_lines += 1;
            }
        }
    }
    StructuredDiffHunk {
        old_start: 1,
        old_lines,
        new_start: 1,
        new_lines,
        lines: lines.to_vec(),
    }
}

fn render_hunk(
    hunk: &StructuredDiffHunk,
    dim: bool,
    width: usize,
    syntax: Option<&SyntaxHighlightOptions>,
) -> Vec<ToolRenderLine> {
    let objects = transform_lines_to_objects(&hunk.lines);
    // CC `index.ts:871-892`: the counters start at the header's starts.
    let mut numbered = number_diff_lines(objects, hunk.old_start, hunk.new_start);
    // CC `:897-909`: one word diff per adjacent pair, skipped when dim.
    if !dim {
        let kinds = numbered.iter().map(|line| line.kind).collect::<Vec<_>>();
        for (del_idx, add_idx) in find_adjacent_pairs(&kinds) {
            if let Some(parts) = word_diff_strings(
                &numbered[del_idx].original_code,
                &numbered[add_idx].original_code,
            ) {
                let parts = std::sync::Arc::new(parts);
                numbered[del_idx].word_diff = Some(std::sync::Arc::clone(&parts));
                numbered[add_idx].word_diff = Some(parts);
            }
        }
    }
    let max_line_number = hunk_max_line_number(hunk);
    let max_width = max_line_number.to_string().len() + 1;

    // CC `render` builds its palette from the theme name (`index.ts:861-862`).
    // Diffs without highlighting go to `structured_diff_fallback`; this
    // engine runs without a palette only for the preformatted lines.
    let palette =
        syntax.map(|options| ColorDiffPalette::for_theme_name(options.theme_name.setting_value()));
    // CC `:924-926`: `mode === 'ansi' && marker === '-'` dims the content.
    let ansi_delete_content_dim = palette.is_some_and(|palette| palette.mode == ColorMode::Ansi);
    let mut highlighter = syntax.and_then(SyntaxHighlighter::new);
    numbered
        .into_iter()
        .flat_map(|line| {
            render_numbered_line(
                line,
                max_width,
                dim,
                width,
                &mut highlighter,
                ansi_delete_content_dim,
                palette.as_ref(),
            )
        })
        .collect()
}

fn transform_lines_to_objects(lines: &[String]) -> Vec<LineObject> {
    lines
        .iter()
        .map(|line| {
            let (kind, code) = split_diff_line(line);
            LineObject {
                code: code.to_string(),
                kind,
                original_code: code.to_string(),
            }
        })
        .collect()
}

/// Maps to: CC `native-ts/color-diff/index.ts:576-602` `findAdjacentPairs`:
/// each run of removals followed by additions pairs them in order, up to the
/// shorter run; a run of removals with no addition after it is passed over
/// whole.
fn find_adjacent_pairs(kinds: &[DiffLineKind]) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    let mut i = 0usize;
    while i < kinds.len() {
        if kinds[i] != DiffLineKind::Remove {
            i += 1;
            continue;
        }
        let del_start = i;
        let mut del_end = i;
        while del_end < kinds.len() && kinds[del_end] == DiffLineKind::Remove {
            del_end += 1;
        }
        let mut add_end = del_end;
        while add_end < kinds.len() && kinds[add_end] == DiffLineKind::Add {
            add_end += 1;
        }
        let del_count = del_end - del_start;
        let add_count = add_end - del_end;
        if del_count > 0 && add_count > 0 {
            for k in 0..del_count.min(add_count) {
                pairs.push((del_start + k, del_end + k));
            }
            i = add_end;
        } else {
            i = del_end;
        }
    }
    pairs
}

/// Maps to: CC `native-ts/color-diff/index.ts:832-836` `maxLineNumber`: the
/// header's ends alone, so a number past them (a `\ No newline` row counts on)
/// overflows the gutter as it does in CC.
fn hunk_max_line_number(hunk: &StructuredDiffHunk) -> usize {
    let old_end = hunk
        .old_start
        .saturating_add(hunk.old_lines)
        .saturating_sub(1);
    let new_end = hunk
        .new_start
        .saturating_add(hunk.new_lines)
        .saturating_sub(1);
    old_end.max(new_end)
}

fn number_diff_lines(
    lines: Vec<LineObject>,
    old_start_line: usize,
    new_start_line: usize,
) -> Vec<NumberedDiffLine> {
    let mut old_line = old_start_line;
    let mut new_line = new_start_line;
    let mut result = Vec::new();

    for current in lines {
        let line_number = match current.kind {
            DiffLineKind::Add => {
                let line_number = new_line;
                new_line = new_line.saturating_add(1);
                line_number
            }
            DiffLineKind::Remove => {
                let line_number = old_line;
                old_line = old_line.saturating_add(1);
                line_number
            }
            DiffLineKind::NoChange => {
                let line_number = new_line;
                old_line = old_line.saturating_add(1);
                new_line = new_line.saturating_add(1);
                line_number
            }
        };

        result.push(NumberedDiffLine {
            code: current.code,
            kind: current.kind,
            line_number,
            original_code: current.original_code,
            word_diff: None,
        });
    }

    result
}

fn render_numbered_line(
    line: NumberedDiffLine,
    max_width: usize,
    dim: bool,
    width: usize,
    highlighter: &mut Option<SyntaxHighlighter>,
    ansi_delete_content_dim: bool,
    palette: Option<&ColorDiffPalette>,
) -> Vec<ToolRenderLine> {
    if let Some(word_diff) = &line.word_diff {
        return render_word_diff_line(
            &line,
            word_diff,
            max_width,
            width,
            highlighter,
            ansi_delete_content_dim,
            palette,
        );
    }

    render_standard_line(
        &line,
        max_width,
        dim,
        width,
        highlighter,
        ansi_delete_content_dim,
        palette,
    )
}

fn render_word_diff_line(
    line: &NumberedDiffLine,
    word_diff: &[WordDiffPart],
    max_width: usize,
    width: usize,
    highlighter: &mut Option<SyntaxHighlighter>,
    ansi_delete_content_dim: bool,
    palette: Option<&ColorDiffPalette>,
) -> Vec<ToolRenderLine> {
    let content_width = available_content_width(width, max_width, 1);
    let mut content_segments = word_diff
        .iter()
        .filter_map(|part| segment_for_line_kind(part, line.kind))
        .collect::<Vec<_>>();
    if line.kind == DiffLineKind::Add {
        if let Some(highlighter) = highlighter.as_mut() {
            let syntax_segments = highlighter.highlight_line(&line.original_code);
            content_segments = apply_syntax_foreground(content_segments, &syntax_segments);
        }
    }
    let wrapped = wrap_segments(&content_segments, content_width);

    wrapped
        .into_iter()
        .enumerate()
        .map(|(idx, segments)| {
            let dim_content = should_dim_ansi_deleted_content(line.kind, ansi_delete_content_dim);
            if let Some(palette) = palette {
                return color_diff_row(
                    palette,
                    line.kind,
                    line_number_prefix(line.line_number, max_width, idx == 0),
                    segments,
                    content_width,
                    false,
                    dim_content,
                );
            }
            let prefix = gutter_prefix(line.line_number, max_width, line.kind, idx == 0);
            let segments = segments_with_dim(segments, dim_content);
            let content_width = segments_width(&segments);
            let mut all_segments = vec![ToolRenderSegment::new(prefix.clone())];
            all_segments.extend(segments);
            all_segments.push(
                ToolRenderSegment::new(padding_for(width, string_width(&prefix) + content_width))
                    .with_dim(dim_content),
            );

            ToolRenderLine::new(segments_text(&all_segments), ToolRenderTone::Normal)
                .with_background(line_background(line.kind).expect("word diff line background"))
                .with_segments(all_segments)
        })
        .collect()
}

fn render_standard_line(
    line: &NumberedDiffLine,
    max_width: usize,
    dim: bool,
    width: usize,
    highlighter: &mut Option<SyntaxHighlighter>,
    ansi_delete_content_dim: bool,
    palette: Option<&ColorDiffPalette>,
) -> Vec<ToolRenderLine> {
    let content_width = available_content_width(width, max_width, 1);
    let content_segments = if line.kind == DiffLineKind::Remove {
        vec![ToolRenderSegment::new(line.code.clone())]
    } else if let Some(highlighter) = highlighter.as_mut() {
        highlighter.highlight_line(&line.code)
    } else {
        vec![ToolRenderSegment::new(line.code.clone())]
    };
    let wrapped = wrap_segments(&content_segments, content_width);

    wrapped
        .into_iter()
        .enumerate()
        .map(|(idx, content)| {
            let dim_content = should_dim_ansi_deleted_content(line.kind, ansi_delete_content_dim);
            if let Some(palette) = palette {
                return color_diff_row(
                    palette,
                    line.kind,
                    line_number_prefix(line.line_number, max_width, idx == 0),
                    content,
                    content_width,
                    dim,
                    dim_content,
                );
            }
            let prefix = gutter_prefix(line.line_number, max_width, line.kind, idx == 0);
            let content = segments_with_dim(content, dim_content);
            let content_width = segments_width(&content);
            let mut all_segments = vec![ToolRenderSegment::new(prefix.clone())];
            all_segments.extend(content);
            all_segments.push(
                ToolRenderSegment::new(padding_for(width, string_width(&prefix) + content_width))
                    .with_dim(dim_content),
            );
            let mut render_line =
                ToolRenderLine::new(segments_text(&all_segments), ToolRenderTone::Normal)
                    .with_segments(all_segments);
            if let Some(background) = line_background(line.kind) {
                render_line = render_line.with_background(if dim {
                    dimmed_background(background)
                } else {
                    background
                });
            }
            if dim || line.kind == DiffLineKind::NoChange {
                render_line = render_line.with_dim(true);
            }
            render_line
        })
        .collect()
}

fn should_dim_ansi_deleted_content(kind: DiffLineKind, ansi_delete_content_dim: bool) -> bool {
    ansi_delete_content_dim && kind == DiffLineKind::Remove
}

fn segments_with_dim(mut segments: Vec<ToolRenderSegment>, dim: bool) -> Vec<ToolRenderSegment> {
    if dim {
        for segment in &mut segments {
            segment.dim = true;
        }
    }
    segments
}

fn segment_for_line_kind(
    part: &WordDiffPart,
    line_kind: DiffLineKind,
) -> Option<ToolRenderSegment> {
    match (line_kind, part.kind) {
        (DiffLineKind::Add, WordDiffKind::Added) => Some(
            ToolRenderSegment::new(part.value.clone())
                .with_background(ToolRenderBackground::DiffAddedWord),
        ),
        (DiffLineKind::Add, WordDiffKind::Common) => {
            Some(ToolRenderSegment::new(part.value.clone()))
        }
        (DiffLineKind::Remove, WordDiffKind::Removed) => Some(
            ToolRenderSegment::new(part.value.clone())
                .with_background(ToolRenderBackground::DiffRemovedWord),
        ),
        (DiffLineKind::Remove, WordDiffKind::Common) => {
            Some(ToolRenderSegment::new(part.value.clone()))
        }
        _ => None,
    }
}

/// Maps to: CC `native-ts/color-diff/index.ts:604-636` `wordDiffStrings`:
/// jsdiff `diffArrays` over `tokenize`'s tokens, each op's tokens as one part
/// (common ops carry the new side's tokens, as `buildValues` does); `None`
/// where CC returns `[[], []]`, more than `CHANGE_THRESHOLD` of the two lines
/// changed (`:632-634`, lengths in UTF-16 units as JS `.length`). Two empty
/// lines give `None` too: CC's ranges would be empty, and the pair renders as
/// standard lines.
fn word_diff_strings(old_text: &str, new_text: &str) -> Option<Vec<WordDiffPart>> {
    let old_tokens = tokenize(old_text);
    let new_tokens = tokenize(new_text);
    // CC passes no options, so no timeout: the Myers loop always finishes.
    let components =
        crate::utils::jsdiff::diff_tokens(&old_tokens, &new_tokens, None).unwrap_or_default();

    let mut parts = Vec::new();
    let (mut old_pos, mut new_pos) = (0, 0);
    for component in components {
        let (kind, value) = if component.removed {
            let value = old_tokens[old_pos..old_pos + component.count].concat();
            old_pos += component.count;
            (WordDiffKind::Removed, value)
        } else {
            let value = new_tokens[new_pos..new_pos + component.count].concat();
            new_pos += component.count;
            if component.added {
                (WordDiffKind::Added, value)
            } else {
                old_pos += component.count;
                (WordDiffKind::Common, value)
            }
        };
        push_word_part(&mut parts, kind, &value);
    }

    let total_len = old_text.encode_utf16().count() + new_text.encode_utf16().count();
    if total_len == 0 {
        return None;
    }
    let changed_len: usize = parts
        .iter()
        .filter(|part| matches!(part.kind, WordDiffKind::Added | WordDiffKind::Removed))
        .map(|part| part.value.encode_utf16().count())
        .sum();
    if (changed_len as f64 / total_len as f64) > CHANGE_THRESHOLD {
        return None;
    }
    Some(parts)
}

fn push_word_part(parts: &mut Vec<WordDiffPart>, kind: WordDiffKind, value: &str) {
    if value.is_empty() {
        return;
    }
    if let Some(last) = parts.last_mut() {
        if last.kind == kind {
            last.value.push_str(value);
            return;
        }
    }
    parts.push(WordDiffPart {
        kind,
        value: value.to_string(),
    });
}

/// Maps to: CC `index.ts:550-574` `tokenize`: runs of `[\p{L}\p{N}_]`, runs
/// of `\s`, else one code point. CC tests one UTF-16 unit at a time, so a
/// character beyond the BMP (a surrogate pair) is never a word or space
/// character and stands alone.
fn tokenize(text: &str) -> Vec<&str> {
    let is_word =
        |ch: char| ch <= '\u{FFFF}' && word_char_regex().is_match(ch.encode_utf8(&mut [0; 4]));
    let is_space = |ch: char| ch <= '\u{FFFF}' && crate::utils::string_utils::is_js_whitespace(ch);
    let mut tokens = Vec::new();
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let end = if is_word(first) {
            rest.find(|ch: char| !is_word(ch)).unwrap_or(rest.len())
        } else if is_space(first) {
            rest.find(|ch: char| !is_space(ch)).unwrap_or(rest.len())
        } else {
            first.len_utf8()
        };
        tokens.push(&rest[..end]);
        rest = &rest[end..];
    }
    tokens
}

/// `/[\p{L}\p{N}_]/u` on one character.
fn word_char_regex() -> &'static regex::Regex {
    static WORD_CHAR: OnceLock<regex::Regex> = OnceLock::new();
    WORD_CHAR.get_or_init(|| regex::Regex::new(r"^[\p{L}\p{N}_]$").expect("valid word-char regex"))
}

/// Maps to: CC `native-ts/color-diff/index.ts:663-711`, `wrapText`'s lines: a
/// segment that fits goes on whole, whatever its code points add up to; one
/// that does not is cut by code point.
fn wrap_segments(segments: &[ToolRenderSegment], width: usize) -> Vec<Vec<ToolRenderSegment>> {
    let width = width.max(1);
    let mut lines: Vec<Vec<ToolRenderSegment>> = Vec::new();
    let mut current: Vec<ToolRenderSegment> = Vec::new();
    let mut current_width = 0usize;

    for segment in segments {
        let push = |line: &mut Vec<ToolRenderSegment>, text: &str| {
            push_segment_with_style(line, text, segment.background, segment.foreground);
        };
        let mut text = segment.text.as_str();
        loop {
            let remaining = width - current_width;
            // Text that starts with more printable ASCII than fits needs no
            // measuring: over a long line, that would be once per row cut.
            let overflows = text.len() > remaining
                && text.as_bytes()[..=remaining]
                    .iter()
                    .all(|byte| (b' '..=b'~').contains(byte));
            if !overflows {
                let text_width = string_width(text);
                if text_width <= remaining {
                    push(&mut current, text);
                    current_width += text_width;
                    break;
                }
            }
            let mut taken = 0usize;
            let mut taken_width = 0usize;
            for ch in text.chars() {
                let ch_width = char_width(ch);
                if taken_width + ch_width > remaining {
                    break;
                }
                taken_width += ch_width;
                taken += ch.len_utf8();
            }
            if taken == 0 {
                if current_width > 0 {
                    // Line has content and next char doesn't fit — finish
                    // this line, take the whole segment on a fresh line
                    lines.push(std::mem::take(&mut current));
                    current_width = 0;
                    continue;
                }
                // Fresh line and first char still doesn't fit — force one
                // codepoint to guarantee forward progress
                taken = text.chars().next().map_or(0, char::len_utf8);
            }
            push(&mut current, &text[..taken]);
            lines.push(std::mem::take(&mut current));
            current_width = 0;
            text = &text[taken..];
        }
    }
    lines.push(current);
    lines
}

fn push_segment_with_style(
    line: &mut Vec<ToolRenderSegment>,
    text: &str,
    background: Option<ToolRenderBackground>,
    foreground: Option<Color>,
) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = line.last_mut() {
        if last.background == background && last.foreground == foreground {
            last.text.push_str(text);
            return;
        }
    }
    let mut segment = ToolRenderSegment::new(text.to_string());
    segment.background = background;
    segment.foreground = foreground;
    line.push(segment);
}

fn apply_syntax_foreground(
    segments: Vec<ToolRenderSegment>,
    syntax_segments: &[ToolRenderSegment],
) -> Vec<ToolRenderSegment> {
    let syntax_foregrounds = syntax_segments
        .iter()
        .flat_map(|segment| segment.text.chars().map(move |_| segment.foreground))
        .collect::<Vec<_>>();
    let mut offset = 0usize;
    let mut out = Vec::new();
    for segment in segments {
        for ch in segment.text.chars() {
            let foreground = syntax_foregrounds.get(offset).copied().flatten();
            push_segment_with_style(&mut out, &ch.to_string(), segment.background, foreground);
            offset += 1;
        }
    }
    out
}

fn gutter_prefix(
    line_number: usize,
    max_width: usize,
    kind: DiffLineKind,
    show_number: bool,
) -> String {
    let line_num_str = line_number_prefix(line_number, max_width, show_number);
    format!("{line_num_str}{}", diff_marker(kind))
}

/// Maps to: CC `index.ts:737-740` — `` ` ${lineNumber.padStart(maxDigits)} ` ``
/// on a row's first wrapped line, `maxDigits + 2` spaces on the rest
/// (`max_width` is `maxDigits + 1`).
fn line_number_prefix(line_number: usize, max_width: usize, show_number: bool) -> String {
    let number = if show_number {
        line_number.to_string()
    } else {
        String::new()
    };
    // The leading space is fixed: a number wider than `maxDigits` pushes the
    // row right rather than eating it.
    format!(
        " {:>digits$} ",
        number,
        digits = max_width.saturating_sub(1)
    )
}

fn diff_marker(kind: DiffLineKind) -> char {
    match kind {
        DiffLineKind::Add => '+',
        DiffLineKind::Remove => '-',
        DiffLineKind::NoChange => ' ',
    }
}

/// One wrapped diff row painted with color-diff's palette. Maps to: CC
/// `native-ts/color-diff/index.ts` —
/// - `applyBackground` (`:768-817`): the content on the line background, its
///   word ranges on the word background;
/// - `wrapText` (`:713-723`): a changed row padded to the content width on
///   the line background;
/// - `dimContent` (`:758-766`): an ANSI-mode deleted row's content dimmed;
/// - `addMarker` (`:747-756`) and `addLineNumber` (`:726-745`): marker and
///   number in the decoration color on the line background, a context row's
///   number dimmed unless the whole row is;
/// - `intoLines` (`:819-830`): a `dim` render dims the whole row.
///
/// Unstyled content takes the palette foreground (`defaultStyle`,
/// `scopeColor`).
fn color_diff_row(
    palette: &ColorDiffPalette,
    kind: DiffLineKind,
    number: String,
    content: Vec<ToolRenderSegment>,
    content_width: usize,
    full_dim: bool,
    dim_content: bool,
) -> ToolRenderLine {
    let (line_background, word_background, decoration) = match kind {
        DiffLineKind::Add => (palette.add_line, palette.add_word, palette.add_decoration),
        DiffLineKind::Remove => (
            palette.delete_line,
            palette.delete_word,
            palette.delete_decoration,
        ),
        DiffLineKind::NoChange => (palette.background, palette.background, palette.foreground),
    };
    let foreground = palette.color(palette.foreground);
    let line_background = palette
        .color(line_background)
        .map(ToolRenderBackground::Color);
    let word_background = palette
        .color(word_background)
        .map(ToolRenderBackground::Color);
    let decoration = palette.color(decoration);

    let mut number =
        ToolRenderSegment::new(number).with_dim(kind == DiffLineKind::NoChange && !full_dim);
    number.foreground = decoration;
    number.background = line_background;
    let mut marker = ToolRenderSegment::new(diff_marker(kind).to_string());
    marker.foreground = decoration;
    marker.background = line_background;

    let used_width = segments_width(&content);
    let mut segments = vec![number, marker];
    segments.extend(content.into_iter().map(|mut segment| {
        segment.background = match segment.background {
            Some(ToolRenderBackground::DiffAddedWord | ToolRenderBackground::DiffRemovedWord) => {
                word_background
            }
            _ => line_background,
        };
        segment.foreground = segment.foreground.or(foreground);
        segment.dim = segment.dim || dim_content;
        segment
    }));
    if kind != DiffLineKind::NoChange && used_width < content_width {
        let mut padding =
            ToolRenderSegment::new(padding_for(content_width, used_width)).with_dim(dim_content);
        padding.foreground = foreground;
        padding.background = line_background;
        segments.push(padding);
    }
    ToolRenderLine::new(segments_text(&segments), ToolRenderTone::Normal)
        .with_dim(full_dim)
        .with_segments(segments)
}

fn available_content_width(width: usize, max_width: usize, diff_prefix_width: usize) -> usize {
    width
        .saturating_sub(max_width)
        .saturating_sub(1)
        .saturating_sub(diff_prefix_width)
        .max(1)
}

fn padding_for(width: usize, used_width: usize) -> String {
    " ".repeat(width.saturating_sub(used_width))
}

fn segments_text(segments: &[ToolRenderSegment]) -> String {
    segments
        .iter()
        .map(|segment| segment.text.as_str())
        .collect()
}

fn segments_width(segments: &[ToolRenderSegment]) -> usize {
    segments
        .iter()
        .map(|segment| string_width(&segment.text))
        .sum()
}

fn line_background(kind: DiffLineKind) -> Option<ToolRenderBackground> {
    match kind {
        DiffLineKind::Add => Some(ToolRenderBackground::DiffAdded),
        DiffLineKind::Remove => Some(ToolRenderBackground::DiffRemoved),
        DiffLineKind::NoChange => None,
    }
}

fn dimmed_background(background: ToolRenderBackground) -> ToolRenderBackground {
    match background {
        ToolRenderBackground::DiffAdded => ToolRenderBackground::DiffAdded,
        ToolRenderBackground::DiffRemoved => ToolRenderBackground::DiffRemoved,
        other => other,
    }
}

/// Maps to: CC `index.ts:838-840`, `:878-879`: the marker is a leading `+` or
/// `-`, anything else is context, and every row drops its first character —
/// `\ No newline at end of file` shows as ` No newline at end of file`.
fn split_diff_line(line: &str) -> (DiffLineKind, &str) {
    let rest = line
        .chars()
        .next()
        .map_or("", |first| &line[first.len_utf8()..]);
    match line.chars().next() {
        Some('+') => (DiffLineKind::Add, rest),
        Some('-') => (DiffLineKind::Remove, rest),
        _ => (DiffLineKind::NoChange, rest),
    }
}

fn strip_preformatted_gutter(line: &str) -> String {
    let trimmed = line.trim_start();
    let digit_count = trimmed.chars().take_while(|ch| ch.is_ascii_digit()).count();
    if digit_count > 0 {
        let after_digits = &trimmed[digit_count..];
        let after_space = after_digits.trim_start();
        if let Some(sigil @ ('+' | '-' | ' ')) = after_space.chars().next() {
            return after_space
                .strip_prefix(sigil)
                .map(|rest| format!("{sigil}{rest}"))
                .unwrap_or_else(|| line.to_string());
        }
    }

    line.to_string()
}

fn component_tone_color(theme: crate::utils::theme::Theme, tone: ToolRenderTone) -> Option<Color> {
    match tone {
        ToolRenderTone::Normal => None,
        ToolRenderTone::Success => Some(theme.success),
        ToolRenderTone::Warning => Some(theme.warning),
        ToolRenderTone::Error => Some(theme.error),
        ToolRenderTone::Inactive => Some(theme.inactive),
        ToolRenderTone::Text => Some(theme.text),
    }
}

fn component_background_color(
    theme: crate::utils::theme::Theme,
    background: ToolRenderBackground,
) -> Color {
    background.resolve(&theme)
}

#[derive(Default, Props)]
pub struct StructuredDiffProps {
    pub patch: StructuredDiffHunk,
    pub dim: bool,
    pub file_path: String,
    pub first_line: Option<String>,
    pub file_content: Option<String>,
    pub width: usize,
    pub skip_highlighting: bool,
}

/// Maps to: CC `components/StructuredDiff.tsx:118-186` `StructuredDiff`.
///
/// CC's native module returns ANSI rows and uses `RawAnsi`; the Rust port owns
/// the color-diff implementation directly and projects its typed row/segment
/// styles into one segmented iocraft `Text` per row. The official safe-width and fallback
/// behavior are preserved without crossing a NAPI boundary.
#[component]
pub fn StructuredDiff(
    props: &StructuredDiffProps,
    mut hooks: Hooks,
) -> impl Into<AnyElement<'static>> {
    let theme = hooks.use_context::<crate::utils::theme::Theme>();
    // CC `:127` `const [theme] = useTheme()`, the name `renderColorDiff`
    // hands to color-diff.
    let (theme_name, _) = crate::components::design_system::theme_provider::use_theme(&hooks);
    let syntax_highlighting_disabled =
        crate::state::app_state::use_app_state(&mut hooks, |state| {
            state.settings.syntax_highlighting_disabled.unwrap_or(false)
        });
    let safe_width = props.width.max(1);
    // CC `:142-153`: color-diff renders unless highlighting is skipped or
    // disabled — by the setting, or by a falsy `CLAUDE_CODE_SYNTAX_HIGHLIGHT`
    // (`expectColorDiff`, `StructuredDiff/colorDiff.ts:18-27`); an empty path
    // only finds no language. Otherwise `:157-163` mounts the fallback, handed
    // the width as given.
    if props.skip_highlighting
        || syntax_highlighting_disabled
        || color_diff::syntax_highlighting_disabled_by_env().is_some()
    {
        return element! {
            View {
                crate::components::structured_diff_fallback::StructuredDiffFallback(
                    patch: props.patch.clone(),
                    dim: props.dim,
                    width: props.width,
                )
            }
        }
        .into_any();
    }
    let lines = render_hunks_with_syntax(
        std::slice::from_ref(&props.patch),
        props.dim,
        safe_width,
        SyntaxHighlightOptions {
            file_path: (!props.file_path.is_empty()).then(|| props.file_path.clone()),
            first_line: props.first_line.clone(),
            theme: SyntaxHighlightTheme::from_theme(*theme),
            theme_name,
            prefix_content: props.file_content.clone(),
        },
    );

    element! {
        View(flex_direction: FlexDirection::Column, width: 100pct) {
            #(lines.into_iter().map(|line| {
                let line_color = component_tone_color(*theme, line.tone);
                let line_background = line
                    .background
                    .map(|background| component_background_color(*theme, background));
                let line_dim = line.dim;
                if line.segments.is_empty() {
                    element! {
                        Text(
                            content: line.text,
                            color: line_color,
                            background_color: line_background,
                            dim: line_dim,
                            wrap: TextWrap::NoWrap,
                        )
                    }
                    .into_any()
                } else {
                    // One text per row, as CC's `RawAnsi` writes it: a tab in
                    // the code reaches the next tab stop of the screen and
                    // pushes the rest of the row along.
                    let segments = line.segments.into_iter().map(|segment| {
                        let mut styled = StyledSegment::new(segment.text);
                        styled.styles.color = segment.foreground.or(line_color);
                        styled.styles.background_color = segment
                            .background
                            .map(|background| component_background_color(*theme, background))
                            .or(line_background);
                        styled.styles.dim = Some(line_dim || segment.dim);
                        styled
                    }).collect::<Vec<_>>();
                    element! {
                        Text(segments: Some(segments), wrap: TextWrap::NoWrap)
                    }
                    .into_any()
                }
            }).collect::<Vec<_>>())
        }
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// color-diff with no path to find a language by: its own rows, uncolored.
    fn no_language() -> SyntaxHighlightOptions {
        SyntaxHighlightOptions {
            file_path: None,
            first_line: None,
            theme: SyntaxHighlightTheme::Dark,
            theme_name: ThemeName::Dark,
            prefix_content: None,
        }
    }

    #[test]
    fn structured_diff_pairs_adjacent_remove_add_lines_for_word_highlight() {
        let hunk = StructuredDiffHunk {
            old_start: 10,
            old_lines: 1,
            new_start: 10,
            new_lines: 1,
            lines: vec![
                "-function oldName(param) {".to_string(),
                "+function newName(param) {".to_string(),
            ],
        };

        let lines = render_hunks(&[hunk], false, 80);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].background, Some(ToolRenderBackground::DiffRemoved));
        assert_eq!(lines[1].background, Some(ToolRenderBackground::DiffAdded));
        assert!(
            lines[0]
                .segments
                .iter()
                .any(|segment| segment.text == "oldName"
                    && segment.background == Some(ToolRenderBackground::DiffRemovedWord))
        );
        assert!(
            lines[1]
                .segments
                .iter()
                .any(|segment| segment.text == "newName"
                    && segment.background == Some(ToolRenderBackground::DiffAddedWord))
        );
    }

    #[test]
    fn structured_diff_syntect_highlights_added_and_context_lines_without_coloring_deletes() {
        let hunk = StructuredDiffHunk {
            old_start: 1,
            old_lines: 3,
            new_start: 1,
            new_lines: 3,
            lines: vec![
                " fn main() {".to_string(),
                "-  let old_value = 1;".to_string(),
                "+  let new_value = 1;".to_string(),
                " }".to_string(),
            ],
        };

        let lines = render_hunks_with_syntax(
            &[hunk],
            false,
            80,
            SyntaxHighlightOptions {
                file_path: Some("src/main.rs".to_string()),
                first_line: Some("fn main() {".to_string()),
                theme: SyntaxHighlightTheme::Dark,
                theme_name: ThemeName::Dark,
                prefix_content: None,
            },
        );

        assert!(
            lines[0]
                .segments
                .iter()
                .any(|segment| segment.text.contains("fn") && segment.foreground.is_some())
        );
        // CC `index.ts:913-916`: a deleted line is not highlighted — its code
        // is one block in the palette foreground (`defaultStyle`).
        let palette = ColorDiffPalette::for_theme_name("dark");
        let foreground = palette.color(palette.foreground);
        assert!(
            lines[1]
                .segments
                .iter()
                .skip(2)
                .filter(|segment| !segment.text.trim().is_empty())
                .all(|segment| segment.foreground == foreground)
        );
        assert!(
            lines[2]
                .segments
                .iter()
                .any(|segment| segment.text.contains("let") && segment.foreground.is_some())
        );
    }

    /// The port's cache compares hunks by value and reads two inputs CC's key
    /// (`StructuredDiff.tsx:80`) leaves out, so a key short of one of them
    /// would show old rows: a hunk drawn again after one input changed gets
    /// that input's rows, and its own once it changes back.
    #[test]
    fn a_cached_hunk_never_shows_another_inputs_rows() {
        use crate::utils::test_env::{EnvVarGuard, TEST_ENV_LOCK};
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let _palette = EnvVarGuard::unset("COLORTERM");
        let hunk = StructuredDiffHunk {
            old_start: 1,
            old_lines: 1,
            new_start: 1,
            new_lines: 2,
            lines: vec![
                " let answer = 42; // a line long enough to wrap when narrow".to_string(),
                "+still a comment */ let next = answer;".to_string(),
            ],
        };
        let base = SyntaxHighlightOptions {
            file_path: Some("a.rs".to_string()),
            first_line: None,
            theme: SyntaxHighlightTheme::Dark,
            theme_name: ThemeName::Dark,
            prefix_content: None,
        };
        let variants = [
            (base.clone(), 80, false),
            (base.clone(), 40, false),
            (base.clone(), 80, true),
            (
                SyntaxHighlightOptions {
                    theme: SyntaxHighlightTheme::Light,
                    theme_name: ThemeName::Light,
                    ..base.clone()
                },
                80,
                false,
            ),
            (
                SyntaxHighlightOptions {
                    file_path: Some("script".to_string()),
                    ..base.clone()
                },
                80,
                false,
            ),
            (
                SyntaxHighlightOptions {
                    file_path: Some("script".to_string()),
                    first_line: Some("#!/usr/bin/env node".to_string()),
                    ..base.clone()
                },
                80,
                false,
            ),
            (
                SyntaxHighlightOptions {
                    prefix_content: Some("/* opened above\n".to_string()),
                    ..base
                },
                80,
                false,
            ),
        ];
        let rendered = |(options, width, dim): &(SyntaxHighlightOptions, usize, bool)| {
            ColorDiff::new(
                hunk.clone(),
                options.first_line.clone(),
                options.file_path.clone().unwrap(),
                options.prefix_content.clone(),
            )
            .render(options.theme, options.theme_name, *width, *dim)
        };
        let drawn = |(options, width, dim): &(SyntaxHighlightOptions, usize, bool)| {
            render_hunks_with_syntax(std::slice::from_ref(&hunk), *dim, *width, options.clone())
        };
        let uncached = variants.iter().map(rendered).collect::<Vec<_>>();
        for (index, rows) in uncached.iter().enumerate() {
            assert!(
                !uncached[..index].contains(rows),
                "variant {index} must draw rows of its own"
            );
        }
        for changed in 1..variants.len() {
            for index in [0, changed, 0] {
                assert_eq!(drawn(&variants[index]), uncached[index], "variant {index}");
            }
        }

        // The palette comes from the environment as the rows are made.
        let _palette = EnvVarGuard::set("COLORTERM", "truecolor");
        let truecolor = rendered(&variants[0]);
        assert_ne!(truecolor, uncached[0]);
        assert_eq!(drawn(&variants[0]), truecolor);
    }

    /// The bookkeeping around CC's cache: a hunk's fifth variant drops its
    /// older ones (`StructuredDiff.tsx:109-113`), and past the row limit the
    /// hunk drawn longest ago goes, where CC's `WeakMap` lets go of a hunk no
    /// message holds.
    #[test]
    fn the_render_cache_drops_old_widths_and_the_hunk_drawn_longest_ago() {
        let hunk = |start| StructuredDiffHunk {
            old_start: start,
            old_lines: 0,
            new_start: start,
            new_lines: 1,
            lines: vec!["+x".to_string()],
        };
        let key = |width| RenderKey {
            theme_name: ThemeName::Dark,
            syntax_theme: SyntaxHighlightTheme::Dark,
            color_mode: ColorMode::detect(ThemeName::Dark.setting_value()),
            width,
            dim: false,
            first_line: None,
            file_path: None,
            prefix_content: None,
        };
        let rows = |count| {
            std::sync::Arc::new(vec![
                ToolRenderLine::new("x", ToolRenderTone::Normal);
                count
            ])
        };
        let mut cache = RenderCache::default();
        for width in 1..=5 {
            cache.insert(&hunk(1), key(width), rows(2));
        }
        assert!(cache.get(&hunk(1), &key(1)).is_none());
        assert!(cache.get(&hunk(1), &key(5)).is_some());
        assert_eq!(cache.rows, 2);

        let half = RENDER_CACHE_MAX_ROWS / 2;
        cache.insert(&hunk(2), key(1), rows(half));
        // Drawn again, so the second hunk is now the older one.
        assert!(cache.get(&hunk(1), &key(5)).is_some());
        cache.insert(&hunk(3), key(1), rows(half));
        assert!(cache.get(&hunk(2), &key(1)).is_none());
        assert!(cache.get(&hunk(1), &key(5)).is_some());
        assert!(cache.get(&hunk(3), &key(1)).is_some());
        assert_eq!(cache.rows, half + 2);
    }

    #[test]
    fn structured_diff_replays_prefix_content_for_stateful_syntax() {
        let hunk = StructuredDiffHunk {
            old_start: 1,
            old_lines: 0,
            new_start: 2,
            new_lines: 1,
            lines: vec!["+inside comment */".to_string()],
        };

        let with_prefix = ColorDiff::new(
            hunk.clone(),
            None,
            "src/main.rs",
            Some("/*\n".to_string()),
        )
        .render(SyntaxHighlightTheme::Dark, ThemeName::Dark, 80, false);
        let without_prefix = ColorDiff::new(hunk, None, "src/main.rs", None).render(
            SyntaxHighlightTheme::Dark,
            ThemeName::Dark,
            80,
            false,
        );

        let foreground_for_inside = |lines: &[ToolRenderLine]| {
            lines[0]
                .segments
                .iter()
                .find(|segment| segment.text.contains("inside comment"))
                .and_then(|segment| segment.foreground)
        };
        let with_prefix_foreground = foreground_for_inside(&with_prefix);
        let without_prefix_foreground = foreground_for_inside(&without_prefix);

        assert!(with_prefix_foreground.is_some());
        assert_ne!(with_prefix_foreground, without_prefix_foreground);
    }

    #[test]
    fn color_file_uses_bat_syntect_assets_for_numbered_preview() {
        let lines = ColorFile::new("fn main() {\n    let value = 1;\n}\n", "src/main.rs").render(
            SyntaxHighlightTheme::Dark,
            ThemeName::Dark,
            80,
            false,
        );

        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text, " 1 fn main() {");
        assert_eq!(lines[1].text, " 2     let value = 1;");
        assert!(
            lines[0]
                .segments
                .iter()
                .any(|segment| segment.text.contains("fn") && segment.foreground.is_some())
        );
        assert!(
            lines[1]
                .segments
                .iter()
                .any(|segment| segment.text.contains("let") && segment.foreground.is_some())
        );
    }

    #[test]
    fn ansi_deleted_lines_dim_content_without_dimming_gutter_like_official_color_diff() {
        let hunk = StructuredDiffHunk {
            old_start: 1,
            old_lines: 1,
            new_start: 1,
            new_lines: 0,
            lines: vec!["-let old = 1;".to_string()],
        };

        let lines = render_hunks_with_syntax(
            &[hunk],
            false,
            80,
            SyntaxHighlightOptions {
                file_path: Some("src/main.rs".to_string()),
                first_line: Some("let old = 1;".to_string()),
                theme: SyntaxHighlightTheme::Ansi,
                theme_name: ThemeName::DarkAnsi,
                prefix_content: None,
            },
        );

        // Number, then marker: neither is dimmed (`dimContent` runs before
        // `addMarker`/`addLineNumber`).
        assert_eq!(lines[0].segments[1].text, "-");
        assert!(!lines[0].segments[0].dim);
        assert!(!lines[0].segments[1].dim);
        assert!(
            lines[0]
                .segments
                .iter()
                .skip(2)
                .filter(|segment| !segment.text.trim().is_empty())
                .all(|segment| segment.dim)
        );
    }

    #[test]
    fn ansi_syntax_theme_uses_official_ansi_scopes_palette_not_truecolor() {
        let lines = ColorFile::new(
            "fn main() {\n    let value = 1;\n    // c\n    return \"hi\";\n}\n",
            "src/main.rs",
        )
        .render(SyntaxHighlightTheme::Ansi, ThemeName::DarkAnsi, 80, false);

        // Code segments only: each row's first segment is its line number,
        // painted in the palette foreground.
        let foreground_for = |needle: &str| -> Option<Color> {
            lines.iter().find_map(|line| {
                line.segments.iter().skip(1).find_map(|segment| {
                    (segment.text.contains(needle))
                        .then_some(segment.foreground)
                        .flatten()
                })
            })
        };

        // `colorToEscape` writes indexes below 16 as the basic colors.
        let ansi_index = |color: Color| -> Option<u8> {
            (0..=255).find(|index| ansi_index_color(*index) == color)
        };

        // color-diff-napi ANSI_SCOPES
        assert_eq!(
            ansi_index(foreground_for("fn").expect("fn colored")),
            Some(14),
            "storage → ansi(14)"
        );
        assert_eq!(
            ansi_index(foreground_for("let").expect("let colored")),
            Some(14),
            "storage → ansi(14)"
        );
        assert_eq!(
            ansi_index(foreground_for("main").expect("main colored")),
            Some(11),
            "title.function → ansi(11)"
        );
        assert_eq!(
            ansi_index(foreground_for("1").expect("number colored")),
            Some(12),
            "number → ansi(12)"
        );
        assert_eq!(
            ansi_index(foreground_for("//").expect("comment colored")),
            Some(8),
            "comment → ansi(8)"
        );
        assert_eq!(
            ansi_index(foreground_for("return").expect("return colored")),
            Some(13),
            "keyword → ansi(13)"
        );
        assert_eq!(
            ansi_index(foreground_for("hi").expect("string colored")),
            Some(10),
            "string → ansi(10)"
        );

        let foregrounds = lines
            .iter()
            .flat_map(|line| {
                line.segments
                    .iter()
                    .filter_map(|segment| segment.foreground)
            })
            .collect::<Vec<_>>();
        assert!(
            foregrounds
                .iter()
                .all(|color| !matches!(color, Color::Rgb { .. })),
            "ansi syntax theme should keep terminal palette colors instead of RGB truecolor: {foregrounds:?}"
        );
    }

    #[test]
    fn structured_diff_word_diff_uses_official_single_punctuation_tokens() {
        let hunk = StructuredDiffHunk {
            old_start: 1,
            old_lines: 1,
            new_start: 1,
            new_lines: 1,
            lines: vec!["-a => b".to_string(), "+a -> b".to_string()],
        };

        let lines = render_hunks(&[hunk], false, 80);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].segments.iter().any(|segment| segment.text == "="
            && segment.background == Some(ToolRenderBackground::DiffRemovedWord)));
        assert!(lines[1].segments.iter().any(|segment| segment.text == "-"
            && segment.background == Some(ToolRenderBackground::DiffAddedWord)));
        assert!(!lines[0].segments.iter().any(|segment| segment.text == "=>"
            && segment.background == Some(ToolRenderBackground::DiffRemovedWord)));
        assert!(!lines[1].segments.iter().any(|segment| segment.text == "->"
            && segment.background == Some(ToolRenderBackground::DiffAddedWord)));
    }

    #[test]
    fn structured_diff_uses_new_start_for_added_lines_like_official_color_diff() {
        let hunk = StructuredDiffHunk {
            old_start: 10,
            old_lines: 0,
            new_start: 42,
            new_lines: 1,
            lines: vec!["+new line".to_string()],
        };

        let lines = render_hunks_with_syntax(&[hunk], false, 80, no_language());
        assert!(lines[0].text.contains("42 +new line"));
        assert!(!lines[0].text.contains("10 +new line"));
    }

    #[test]
    fn structured_diff_wrap_width_uses_official_gutter_width_without_extra_column_loss() {
        let hunk = StructuredDiffHunk {
            old_start: 1,
            old_lines: 0,
            new_start: 1,
            new_lines: 1,
            lines: vec!["+abcd".to_string()],
        };

        let lines = render_hunks_with_syntax(&[hunk], false, 8, no_language());
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, " 1 +abcd");
    }

    #[test]
    fn structured_diff_gutter_width_uses_full_hunk_range_like_official_color_diff() {
        let hunk = StructuredDiffHunk {
            old_start: 98,
            old_lines: 10,
            new_start: 1,
            new_lines: 1,
            lines: vec!["+x".to_string()],
        };

        let lines = render_hunks_with_syntax(&[hunk], false, 80, no_language());
        assert!(
            lines[0].text.starts_with("   1 +x"),
            "line should reserve width for old hunk end 107: {:?}",
            lines[0].text
        );
    }

    #[test]
    fn structured_diff_keeps_official_remove_numbering_for_adjacent_deletes() {
        let hunk = StructuredDiffHunk {
            old_start: 10,
            old_lines: 3,
            new_start: 10,
            new_lines: 1,
            lines: vec![
                "-one".to_string(),
                "-two".to_string(),
                " context".to_string(),
            ],
        };

        let lines = render_hunks(&[hunk], false, 80);
        assert!(lines[0].text.contains("10 -one"));
        assert!(lines[1].text.contains("11 -two"));
        assert!(lines[2].text.contains("10  context"));
    }
}
