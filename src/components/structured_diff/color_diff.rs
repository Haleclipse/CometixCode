//! Official-shaped syntax theme seam for StructuredDiff color rendering.
//! Maps to `components/StructuredDiff/colorDiff.ts` and the native
//! `color-diff-napi.getSyntaxTheme` boundary. This module only resolves theme
//! metadata in memory; it does not write settings or session files.

use crate::utils::env_utils::is_env_defined_falsy;
use crate::utils::theme::Theme;
use iocraft::Color;
use std::{collections::HashMap, sync::OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SyntaxHighlightTheme {
    Dark,
    Light,
    Ansi,
    Named(&'static str),
}

impl SyntaxHighlightTheme {
    pub fn from_theme(theme: Theme) -> Self {
        if is_ansi_theme(theme) {
            return Self::Ansi;
        }
        if matches!(theme.text, Color::Black | Color::DarkGrey)
            || theme.text == crate::utils::theme::LIGHT.text
            || theme.text == crate::utils::theme::LIGHT_DALTONIZED.text
        {
            Self::Light
        } else {
            Self::Dark
        }
    }

    pub fn from_theme_name(theme_name: &str) -> Self {
        match default_syntax_theme_name(theme_name) {
            "ansi" => Self::Ansi,
            "Monokai Extended" => Self::Dark,
            _ => Self::Light,
        }
    }

    pub fn from_bat_theme_name(theme_name: &str) -> Self {
        match theme_name {
            "ansi" | "ansi-dark" | "ansi-light" => Self::Ansi,
            "Monokai Extended" => Self::Dark,
            "GitHub" => Self::Light,
            _ => Self::Named(intern_syntax_theme_name(theme_name)),
        }
    }

    pub fn bat_theme_name(self) -> &'static str {
        match self {
            Self::Dark => "Monokai Extended",
            Self::Light => "GitHub",
            // Display/env name stays `ansi`; rendering uses official ANSI_SCOPES
            // (bright 8–15), not bat's stock 0–7 `ansi` theme.
            Self::Ansi => "ansi",
            Self::Named(name) => name,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxTheme {
    pub theme: String,
    pub source: Option<&'static str>,
}

impl SyntaxTheme {
    pub fn highlight_theme(&self) -> SyntaxHighlightTheme {
        SyntaxHighlightTheme::from_bat_theme_name(&self.theme)
    }
}

pub fn default_syntax_theme_name(theme_name: &str) -> &'static str {
    let normalized = theme_name.to_ascii_lowercase();
    if normalized.contains("ansi") {
        "ansi"
    } else if normalized.contains("dark") {
        "Monokai Extended"
    } else {
        "GitHub"
    }
}

pub fn get_syntax_theme(theme_name: &str) -> SyntaxTheme {
    let claude_code = crate::utils::process_env::var("CLAUDE_CODE_SYNTAX_HIGHLIGHT");
    let bat_theme = crate::utils::process_env::var("BAT_THEME");
    get_syntax_theme_with_env(theme_name, claude_code.as_deref(), bat_theme.as_deref())
}

pub fn get_syntax_theme_with_env(
    theme_name: &str,
    claude_code_syntax_highlight: Option<&str>,
    bat_theme: Option<&str>,
) -> SyntaxTheme {
    if let Some(value) = claude_code_syntax_highlight {
        if !is_env_defined_falsy(Some(value)) && !value.is_empty() {
            return SyntaxTheme {
                theme: value.to_string(),
                source: Some("CLAUDE_CODE_SYNTAX_HIGHLIGHT"),
            };
        }
    }
    if let Some(value) = bat_theme {
        if !value.is_empty() {
            return SyntaxTheme {
                theme: value.to_string(),
                source: Some("BAT_THEME"),
            };
        }
    }
    SyntaxTheme {
        theme: default_syntax_theme_name(theme_name).to_string(),
        source: None,
    }
}

pub fn syntax_highlighting_disabled_by_env() -> Option<String> {
    let claude_code = crate::utils::process_env::var("CLAUDE_CODE_SYNTAX_HIGHLIGHT");
    syntax_highlighting_disabled_by_env_value(claude_code.as_deref())
}

pub fn syntax_highlighting_disabled_by_env_value(value: Option<&str>) -> Option<String> {
    value
        .filter(|value| is_env_defined_falsy(Some(value)))
        .map(ToString::to_string)
}

fn intern_syntax_theme_name(name: &str) -> &'static str {
    static INTERNED: OnceLock<std::sync::Mutex<HashMap<String, &'static str>>> = OnceLock::new();
    let mut interned = INTERNED
        .get_or_init(|| std::sync::Mutex::new(HashMap::new()))
        .lock()
        .expect("syntax theme intern cache mutex should not be poisoned");
    if let Some(value) = interned.get(name) {
        return *value;
    }
    let leaked = Box::leak(name.to_string().into_boxed_str());
    interned.insert(name.to_string(), leaked);
    leaked
}

fn is_ansi_theme(theme: Theme) -> bool {
    let dark = crate::utils::theme::DARK_ANSI;
    let light = crate::utils::theme::LIGHT_ANSI;
    (theme.text == dark.text
        && theme.diff_added == dark.diff_added
        && theme.diff_removed == dark.diff_removed
        && theme.diff_added_word == dark.diff_added_word
        && theme.diff_removed_word == dark.diff_removed_word)
        || (theme.text == light.text
            && theme.diff_added == light.diff_added
            && theme.diff_removed == light.diff_removed
            && theme.diff_added_word == light.diff_added_word
            && theme.diff_removed_word == light.diff_removed_word)
}

// ─── color-diff palette ──────────────────────────────────────────────────
// Maps to: CC `native-ts/color-diff/index.ts:75-399` — the palette color-diff
// paints diffs and file previews with. It is color-diff's own, built from the
// theme setting's NAME (`render(themeName, …)`), not the app theme's
// `diffAdded`/`diffRemoved` keys (those belong to `StructuredDiffFallback`).
// The syntax scope colors stay with the syntect themes above.

/// Maps to: CC `index.ts:78` `ColorMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColorMode {
    Truecolor,
    Color256,
    Ansi,
}

impl ColorMode {
    /// Maps to: CC `index.ts:95-99` `detectColorMode`.
    pub fn detect(theme_name: &str) -> Self {
        if theme_name.contains("ansi") {
            return Self::Ansi;
        }
        let color_term = crate::utils::process_env::var("COLORTERM").unwrap_or_default();
        if color_term == "truecolor" || color_term == "24bit" {
            Self::Truecolor
        } else {
            Self::Color256
        }
    }
}

/// Maps to: CC `index.ts:75` `Color` — an RGB value (`a: 255`), a palette
/// index (`a: 0`, `ansiIdx`) or the terminal default (`a: 1`, `DEFAULT_BG`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffColor {
    Rgb(u8, u8, u8),
    AnsiIndex(u8),
    Default,
}

impl DiffColor {
    /// Maps to: CC `index.ts:129-145` `colorToEscape` — the color the escape
    /// it writes selects; `None` is the terminal default (`39`/`49`).
    pub fn resolve(self, mode: ColorMode) -> Option<Color> {
        match self {
            Self::AnsiIndex(index) => Some(ansi_index_color(index)),
            Self::Default => None,
            Self::Rgb(r, g, b) if mode == ColorMode::Truecolor => Some(Color::Rgb { r, g, b }),
            Self::Rgb(r, g, b) => Some(Color::AnsiValue(ansi256_from_rgb(r, g, b))),
        }
    }
}

/// CC `colorToEscape`'s palette branch (`index.ts:131-136`): indexes below 16
/// are written as the basic `30–37`/`90–97` colors, the rest as `38;5;n`.
pub fn ansi_index_color(index: u8) -> Color {
    match index {
        0 => Color::Black,
        1 => Color::DarkRed,
        2 => Color::DarkGreen,
        3 => Color::DarkYellow,
        4 => Color::DarkBlue,
        5 => Color::DarkMagenta,
        6 => Color::DarkCyan,
        7 => Color::Grey,
        8 => Color::DarkGrey,
        9 => Color::Red,
        10 => Color::Green,
        11 => Color::Yellow,
        12 => Color::Blue,
        13 => Color::Magenta,
        14 => Color::Cyan,
        15 => Color::White,
        index => Color::AnsiValue(index),
    }
}

/// Maps to: CC `index.ts:104-127` `ansi256FromRgb`, the port of
/// `ansi_colours::ansi256_from_rgb`.
pub fn ansi256_from_rgb(r: u8, g: u8, b: u8) -> u8 {
    const CUBE_LEVELS: [i32; 6] = [0, 95, 135, 175, 215, 255];
    // JS `Math.round`: halves round toward +∞.
    let js_round = |value: f64| (value + 0.5).floor() as i32;
    let q = |c: u8| match c {
        0..48 => 0usize,
        48..115 => 1,
        115..155 => 2,
        155..195 => 3,
        195..235 => 4,
        _ => 5,
    };
    let (qr, qg, qb) = (q(r), q(g), q(b));
    let cube_idx = (16 + 36 * qr + 6 * qg + qb) as u8;
    let (r, g, b) = (i32::from(r), i32::from(g), i32::from(b));
    let grey = js_round(f64::from(r + g + b) / 3.0);
    if grey < 5 {
        return 16;
    }
    if grey > 244 && qr == qg && qg == qb {
        return cube_idx;
    }
    let grey_level = js_round(f64::from(grey - 8) / 10.0).clamp(0, 23);
    let grey_idx = (232 + grey_level) as u8;
    let grey_rgb = 8 + grey_level * 10;
    let (cr, cg, cb) = (CUBE_LEVELS[qr], CUBE_LEVELS[qg], CUBE_LEVELS[qb]);
    let d_cube = (r - cr).pow(2) + (g - cg).pow(2) + (b - cb).pow(2);
    let d_grey = (r - grey_rgb).pow(2) + (g - grey_rgb).pow(2) + (b - grey_rgb).pow(2);
    if d_grey < d_cube { grey_idx } else { cube_idx }
}

/// Maps to: CC `index.ts:170-180` `Theme`, less `scopes`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorDiffPalette {
    pub add_line: DiffColor,
    pub add_word: DiffColor,
    pub add_decoration: DiffColor,
    pub delete_line: DiffColor,
    pub delete_word: DiffColor,
    pub delete_decoration: DiffColor,
    pub foreground: DiffColor,
    pub background: DiffColor,
    /// The mode the colors are written in (`render`'s `detectColorMode`).
    pub mode: ColorMode,
}

impl ColorDiffPalette {
    /// Maps to: CC `index.ts:282-362` `buildTheme`, with
    /// `detectColorMode(themeName)` as `render` calls it (`:861-862`).
    pub fn for_theme_name(theme_name: &str) -> Self {
        Self::build(theme_name, ColorMode::detect(theme_name))
    }

    /// Maps to: CC `index.ts:282-362` `buildTheme`.
    pub fn build(theme_name: &str, mode: ColorMode) -> Self {
        use DiffColor::{AnsiIndex, Default as DefaultBg, Rgb};
        let is_dark = theme_name.contains("dark");
        let is_ansi = theme_name.contains("ansi");
        let is_daltonized = theme_name.contains("daltonized");
        let tc = mode == ColorMode::Truecolor;
        // (addLine, addWord, addDecoration), then the delete triple and the
        // foreground; `background` is `DEFAULT_BG` in every branch.
        let ((add_line, add_word, add_decoration), deletes, foreground) = if is_ansi {
            (
                (DefaultBg, DefaultBg, AnsiIndex(10)),
                (DefaultBg, DefaultBg, AnsiIndex(9)),
                AnsiIndex(7),
            )
        } else if is_dark {
            let deletes = (Rgb(61, 1, 0), Rgb(92, 2, 0), Rgb(220, 90, 90));
            let adds = if is_daltonized {
                (
                    if tc { Rgb(0, 27, 41) } else { AnsiIndex(17) },
                    if tc { Rgb(0, 48, 71) } else { AnsiIndex(24) },
                    Rgb(81, 160, 200),
                )
            } else {
                (
                    if tc { Rgb(2, 40, 0) } else { AnsiIndex(22) },
                    if tc { Rgb(4, 71, 0) } else { AnsiIndex(28) },
                    Rgb(80, 200, 80),
                )
            };
            (adds, deletes, Rgb(248, 248, 242))
        } else {
            let deletes = (Rgb(255, 220, 220), Rgb(255, 199, 199), Rgb(207, 34, 46));
            let adds = if is_daltonized {
                (Rgb(219, 237, 255), Rgb(179, 217, 255), Rgb(36, 87, 138))
            } else {
                (Rgb(220, 255, 220), Rgb(178, 255, 178), Rgb(36, 138, 61))
            };
            (adds, deletes, Rgb(51, 51, 51))
        };
        let (delete_line, delete_word, delete_decoration) = deletes;
        Self {
            add_line,
            add_word,
            add_decoration,
            delete_line,
            delete_word,
            delete_decoration,
            foreground,
            background: DefaultBg,
            mode,
        }
    }

    /// `colorToEscape` in this palette's mode.
    pub fn color(&self, color: DiffColor) -> Option<Color> {
        color.resolve(self.mode)
    }
}
