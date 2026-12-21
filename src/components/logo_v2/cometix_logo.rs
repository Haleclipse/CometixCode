//! Cometix-only, no CC file: the Cometix comet mark, mounted where CC mounts
//! `Clawd` (`components/LogoV2/LogoV2.tsx:298`, `:384`;
//! `components/LogoV2/CondensedLogo.tsx:90`). Those sites keep CC's
//! branches, behind [`COMETIX_MARK_REPLACES_CLAWD`].
//!
//! @cometix offset: the brand mark in place of Clawd, ported from its design
//! prototype (`cometix_logo_new.py`, kept outside the repository). Ten
//! columns by three rows, one glyph per cell, so each cell belongs to one
//! part:
//! - ball: half-block pixels (`▄ █ ▀`), foreground and background one colour
//!   each;
//! - tail: Symbols for Legacy Computing smooth mosaics, a 34° upper and a 53°
//!   lower edge closing to a point;
//! - speed line: three braille dots in two cells along the tail's lower edge;
//! - star: `✦` in warm gold, top right, where the tail points;
//! - sparkles: two braille dots right of the star, only while animating.
//!
//! Brightness rises toward the top right and the animation sweeps the same
//! way, at 30 frames a second: a diagonal highlight band crosses ball, tail
//! and dots in 0.8 s; the star then flashes white and falls back over 0.7 s
//! while the sparkles twinkle twice each; 1.8 s rest; again (0.3 s at rest
//! after mounting first). A sweep only starts with the terminal focused.
//! `prefersReducedMotion`, read once at mount as `AnimatedClawd` reads it
//! (`AnimatedClawd.tsx:66-71`), keeps the mark still.
//!
//! The colours are RGB: tail and dots are gradients and every frame mixes
//! them toward white, which theme keys cannot express. The prototype's dark
//! and light palettes follow the resolved theme's lightness; the ANSI themes
//! get them too, which iocraft lowers to the terminal's colour level as it
//! does every RGB colour. CC's Apple Terminal branch of Clawd
//! (`Clawd.tsx:52-54`, `:80-97`: that terminal leaves gaps between rows of
//! block characters) has no counterpart here, and its fonts may lack the
//! Legacy Computing glyphs.
//!
//! Playback stops before the mark leaves the screen. CC's Clawd never moves
//! by itself: `AnimatedClawd`, mounted only in fullscreen
//! (`CondensedLogo.tsx:90`), plays on a click (`AnimatedClawd.tsx:44-49`,
//! `:72-78`). Here the mark animates in the inline renderer, where a changed
//! row the inline diff can no longer reach — in scrollback, or the top row
//! Ink's cursor-restore guard protects — costs a rewrite of the whole canvas
//! (iocraft `terminal/backend.rs`, the `inline_unreachable_rows_for_diff`
//! checks), one that also clears native scrollback (`CSI 2J CSI 3J`) when
//! either frame fills the terminal. Three pieces keep it from writing such a
//! row:
//! - the mark goes still for the rest of its mount once its own viewport,
//!   read with `REST_MARGIN_ROWS` fewer rows, says the canvas could not
//!   grow that many more rows with its top row still in reach. Growth that
//!   pushes it out a few rows a frame, as streaming text does, so leaves the
//!   still mark in scrollback, where the prototype always comes to rest
//!   (`draw({})` after any interruption);
//! - an `OffscreenFreeze` around the cells alone, counting `rows - 2`
//!   terminal rows: for a box three rows tall its intersection test then
//!   reads "the top row is reachable" (see `FREEZE_ROW_ALLOWANCE`), so a
//!   jump past the margin in one frame freezes it and its draw puts the last
//!   reachable picture back over the frame rendered just before it froze
//!   (that picture may be one mid-sweep). Frozen once, it never thaws: from
//!   then on it counts one terminal row, which no row of the canvas is
//!   inside, and stops polling the cells. A thaw would draw the cells as
//!   last rendered, which need not match what the terminal shows — and the
//!   thaw itself may be a misjudgment (below);
//! - the timeline arms its next tick only once the frame it wrote has been
//!   rendered and drawn, so beneath a freeze that withholds either (this
//!   one, or the logo's own) it stops after the one render that finds it
//!   frozen: no timer wakes, no renders.
//!
//! What neither viewport test sees: blank rows a shrinking frame left below
//! the canvas (the backend's bottom gap), and a frame that shrinks in the
//! same frame the mark changes (the backend measures reach on the previous
//! frame). The viewports are also only read on frames that draw the mark,
//! none during a rest or while blurred: a permission dialog that pushed the
//! mark out while the terminal was blurred and closed before the next
//! sweep, or a slash-command menu opened and closed within a rest, leaves
//! the next sweep judged on the shrunk canvas while its rows sit in
//! scrollback. A sweep in such a blind spot costs one rewrite, after which
//! the backend and the viewports agree again; a margin of three rows covers
//! a gap of up to three. Exact reach needs iocraft to hand the backend's
//! count to the draw.
//!
//! iocraft has no React bailout: every frame the mark writes re-runs the
//! components on its path from the root — the REPL, PromptInput and the
//! rest of what no `Memo` retains, `Logo` among them. `Logo` keeps its
//! display data across such runs (`logo_v2.rs`) and CondensedLogo keeps
//! its upsell retained, so a frame reads no changelog or auth state of the
//! logo's.

use crate::components::design_system::theme_provider::use_theme;
use crate::components::offscreen_freeze::OffscreenFreeze;
use crate::utils::theme::ThemeName;
use core::pin::Pin;
use core::task::{Context as TaskContext, Poll, Waker};
use futures::FutureExt;
use futures_timer::Delay;
use iocraft::components::Clock;
use iocraft::components::clock_context::tick_interval_for_focus;
use iocraft::prelude::*;
use std::time::Duration;

/// @cometix offset: the Cometix mark takes Clawd's place at every site CC
/// mounts it; CC's `Clawd` / `AnimatedClawd` branches stay written out behind
/// this.
pub const COMETIX_MARK_REPLACES_CLAWD: bool = true;

/// Grid size in cells. The last column is the sparkles'.
pub const MARK_WIDTH: u16 = 10;
pub const MARK_HEIGHT: u16 = 3;

/// Rows taken off the terminal height handed to the freeze around the cells.
/// For a canvas `S` rows tall the freeze shows its children while
/// `top + h > max(0, S - rows) + (S > rows)` (`h` the box's height; iocraft
/// `is_drawer_visible_in_terminal_viewport`), and the inline diff can
/// rewrite row `y` of an `R`-row terminal while
/// `y >= max(0, S - R) + (S >= R)`. With `rows = R - (h - 1)` and `h >= 2`
/// the first is the second at `y = top`: at `S >= R` it reads
/// `top + h > S - R + h`; below, the diff reaches every row and the freeze's
/// boundary stays under `h`.
const FREEZE_ROW_ALLOWANCE: u16 = MARK_HEIGHT - 1;

// ── Colour layer ────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rgb(u8, u8, u8);

impl Rgb {
    const fn hex(value: u32) -> Self {
        Self((value >> 16) as u8, (value >> 8) as u8, value as u8)
    }

    fn color(self) -> Color {
        Color::Rgb {
            r: self.0,
            g: self.1,
            b: self.2,
        }
    }
}

/// The prototype's `lerp`: each channel `round(a + (b - a) * t)`, Python's
/// `round` taking ties to even.
fn lerp(a: Rgb, b: Rgb, t: f64) -> Rgb {
    let channel =
        |a: u8, b: u8| (f64::from(a) + (f64::from(b) - f64::from(a)) * t).round_ties_even() as u8;
    Rgb(channel(a.0, b.0), channel(a.1, b.1), channel(a.2, b.2))
}

struct Palette {
    /// Ball centre.
    core: Rgb,
    /// Ball rim.
    rim: Rgb,
    /// Ball leading-edge highlight.
    lead: Rgb,
    /// Tail gradient stops along the diagonal, ball end first.
    tail: [(f64, Rgb); 3],
    /// Speed-line dots, dim to bright.
    dots: (Rgb, Rgb),
    star: Rgb,
    sparkle: Rgb,
    /// What the highlight band and the star flash mix toward.
    glow: Rgb,
    /// The terminal background, roughly: sparkles fade in from it.
    backdrop: Rgb,
}

const DARK: Palette = Palette {
    core: Rgb::hex(0x0D329F),
    rim: Rgb::hex(0x2985FB),
    lead: Rgb::hex(0x5AA8FF),
    tail: [
        (0.0, Rgb::hex(0x1C85FC)),
        (0.55, Rgb::hex(0x31B3FC)),
        (1.0, Rgb::hex(0xA8FAFF)),
    ],
    dots: (Rgb::hex(0x3C96C8), Rgb::hex(0xA8FAFF)),
    star: Rgb::hex(0xFFC857),
    sparkle: Rgb::hex(0xFFE6A8),
    glow: Rgb::hex(0xFFFFFF),
    backdrop: Rgb::hex(0x101218),
};

const LIGHT: Palette = Palette {
    core: Rgb::hex(0x0D329F),
    rim: Rgb::hex(0x1F6FE5),
    lead: Rgb::hex(0x3D8BF2),
    tail: [
        (0.0, Rgb::hex(0x1C78F0)),
        (0.55, Rgb::hex(0x1E9FE6)),
        (1.0, Rgb::hex(0x19C2DE)),
    ],
    dots: (Rgb::hex(0x9CC9E6), Rgb::hex(0x1AA7E0)),
    star: Rgb::hex(0xF2A100),
    sparkle: Rgb::hex(0xE59400),
    glow: Rgb::hex(0xFFFFFF),
    backdrop: Rgb::hex(0xFFFFFF),
};

fn palette_for(theme: ThemeName) -> &'static Palette {
    match theme {
        ThemeName::Light | ThemeName::LightAnsi | ThemeName::LightDaltonized => &LIGHT,
        ThemeName::Dark | ThemeName::DarkAnsi | ThemeName::DarkDaltonized => &DARK,
    }
}

// ── Shape layer ─────────────────────────────────────────────────────

#[derive(Clone, Copy)]
enum Shade {
    Core,
    Rim,
    Lead,
}

impl Palette {
    fn shade(&self, shade: Shade) -> Rgb {
        match shade {
            Shade::Core => self.core,
            Shade::Rim => self.rim,
            Shade::Lead => self.lead,
        }
    }
}

#[derive(Clone, Copy)]
enum Part {
    /// Foreground and background shades; `▀`'s foreground is its upper
    /// pixel, its background the lower one.
    Ball(Shade, Option<Shade>),
    Tail,
    /// Brightness, 0 to 1.
    Dot(f64),
    Star,
}

#[derive(Clone, Copy)]
struct Cell {
    col: usize,
    row: usize,
    glyph: char,
    part: Part,
}

const fn cell(col: usize, row: usize, glyph: char, part: Part) -> Cell {
    Cell {
        col,
        row,
        glyph,
        part,
    }
}

/// The prototype's `LOGO`. Tail glyphs are U+1FB00 + 0x48, 0x46, 0x42, 0x5A
/// (upper edge, 34°) and 0x60, 0x57, 0x5A (lower edge, 53°).
const MARK: [Cell; 17] = [
    cell(0, 1, '▄', Part::Ball(Shade::Rim, None)),
    cell(1, 1, '▄', Part::Ball(Shade::Rim, None)),
    cell(0, 2, '█', Part::Ball(Shade::Lead, None)),
    cell(1, 2, '▀', Part::Ball(Shade::Core, Some(Shade::Lead))),
    cell(2, 2, '█', Part::Ball(Shade::Rim, None)),
    cell(3, 0, '\u{1FB48}', Part::Tail),
    cell(4, 0, '\u{1FB46}', Part::Tail),
    cell(5, 0, '\u{1FB42}', Part::Tail),
    cell(6, 0, '\u{1FB5A}', Part::Tail),
    cell(2, 1, '\u{1FB42}', Part::Tail),
    cell(3, 1, '█', Part::Tail),
    cell(4, 1, '\u{1FB60}', Part::Tail),
    cell(5, 1, '\u{1FB57}', Part::Tail),
    cell(3, 2, '\u{1FB5A}', Part::Tail),
    cell(5, 2, '⠈', Part::Dot(0.6)),
    cell(6, 1, '⡠', Part::Dot(1.0)),
    // One cell clear of the tail's point, or it reads as part of the tail.
    cell(8, 0, '✦', Part::Star),
];

/// Shown only while animating, right of the star and off the speed line's
/// 45° axis, where a lower-left one would read as a fourth dot.
const SPARKLES: [(usize, usize, char); 2] = [(9, 0, '⠁'), (9, 1, '⠁')];

/// The prototype's `k_of`: position along the flight direction, in square
/// pixels, rising from the ball (lower left) to the tail's point (upper
/// right).
fn diagonal(col: usize, row: usize) -> f64 {
    col as f64 + 0.5 + (2 * usize::from(MARK_HEIGHT) - (2 * row + 1)) as f64
}

fn part_diagonals(is_part: fn(Part) -> bool) -> impl Iterator<Item = f64> {
    MARK.iter()
        .filter(move |cell| is_part(cell.part))
        .map(|cell| diagonal(cell.col, cell.row))
}

/// The prototype's `TAIL_K0, TAIL_K1`.
fn tail_span() -> (f64, f64) {
    let is_tail = |part: Part| matches!(part, Part::Tail);
    (
        part_diagonals(is_tail).fold(f64::INFINITY, f64::min),
        part_diagonals(is_tail).fold(f64::NEG_INFINITY, f64::max),
    )
}

/// The prototype's `STAR_K`.
fn star_diagonal() -> f64 {
    part_diagonals(|part: Part| matches!(part, Part::Star))
        .next()
        .unwrap_or_default()
}

fn ramp(stops: &[(f64, Rgb)], t: f64) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    for pair in stops.windows(2) {
        let ((t0, c0), (t1, c1)) = (pair[0], pair[1]);
        if t <= t1 {
            return lerp(c0, c1, (t - t0) / (t1 - t0));
        }
    }
    stops[stops.len() - 1].1
}

fn base_colors(palette: &Palette, cell: &Cell) -> (Rgb, Option<Rgb>) {
    match cell.part {
        Part::Ball(fg, bg) => (palette.shade(fg), bg.map(|bg| palette.shade(bg))),
        Part::Tail => {
            let (k0, k1) = tail_span();
            let t = (diagonal(cell.col, cell.row) - k0) / (k1 - k0);
            (ramp(&palette.tail, t), None)
        }
        Part::Dot(level) => (lerp(palette.dots.0, palette.dots.1, level), None),
        Part::Star => (palette.star, None),
    }
}

// ── Rendering ───────────────────────────────────────────────────────

/// Half-width of the highlight band, in diagonal units.
const GLOW_HALF_WIDTH: f64 = 1.6;

fn glow(palette: &Palette, colour: Rgb, k: f64, glow_at: Option<f64>) -> Rgb {
    let Some(glow_at) = glow_at else {
        return colour;
    };
    let a = (1.0 - (k - glow_at).abs() / GLOW_HALF_WIDTH).max(0.0);
    if a > 0.0 {
        lerp(colour, palette.glow, 0.7 * a)
    } else {
        colour
    }
}

/// One frame's state; the default is the still mark.
#[derive(Clone, Copy, Default)]
struct FrameState {
    /// Where the highlight band is on the diagonal: ball, tail and dots.
    glow_at: Option<f64>,
    /// How far the star is mixed toward white.
    star_mix: f64,
    /// Each sparkle's brightness, 0 to 1; 0 hides it.
    sparkle: [f64; 2],
}

type Grid = [[Option<(char, Rgb, Option<Rgb>)>; MARK_WIDTH as usize]; MARK_HEIGHT as usize];

/// The prototype's `cells`.
fn cells(palette: &Palette, state: FrameState) -> Grid {
    let mut grid: Grid = [[None; MARK_WIDTH as usize]; MARK_HEIGHT as usize];
    for cell in &MARK {
        let k = diagonal(cell.col, cell.row);
        let (mut fg, mut bg) = base_colors(palette, cell);
        if matches!(cell.part, Part::Star) {
            fg = lerp(fg, palette.glow, state.star_mix);
        } else {
            fg = glow(palette, fg, k, state.glow_at);
            bg = bg.map(|bg| glow(palette, bg, k, state.glow_at));
        }
        grid[cell.row][cell.col] = Some((cell.glyph, fg, bg));
    }
    for (&(col, row, glyph), level) in SPARKLES.iter().zip(state.sparkle) {
        if level > 0.0 {
            grid[row][col] = Some((glyph, lerp(palette.backdrop, palette.sparkle, level), None));
        }
    }
    grid
}

fn row_contents(row: &[Option<(char, Rgb, Option<Rgb>)>]) -> Vec<MixedTextContent> {
    row.iter()
        .map(|cell| match cell {
            None => MixedTextContent::new(" "),
            Some((glyph, fg, bg)) => {
                let content = MixedTextContent::new(glyph).color(fg.color());
                match bg {
                    Some(bg) => content.background_color(bg.color()),
                    None => content,
                }
            }
        })
        .collect()
}

// ── Animation layer: the timeline as a frame sequence ───────────────

const FPS: u128 = 30;
/// `hold(0.3)`, once.
const LEAD_IN_FRAMES: u128 = 9;
/// `sweep()`'s band, `tween(-GLOW_W, STAR_K - 0.5, 0.8)`.
const GLOW_FRAMES: u8 = 24;
/// `sweep()`'s star, `tween(0.9, 0, 0.7)`.
const STAR_FRAMES: u8 = 21;
/// `hold(1.8)` after each sweep.
const REST_FRAMES: u128 = 54;
const CYCLE_FRAMES: u128 = GLOW_FRAMES as u128 + STAR_FRAMES as u128 + REST_FRAMES;

/// One twinkle's brightness, frame by frame.
const TWINKLE: [f64; 7] = [0.4, 0.8, 1.0, 1.0, 0.7, 0.4, 0.15];
/// Star frames each sparkle starts a twinkle on.
const SPARKLE_STARTS: [[u8; 2]; 2] = [[0, 10], [4, 14]];

/// The tree clock's grid this timeline ticks on. A frame lasts 33.3 ms and
/// the clock quantizes intervals up to its 16 ms base tick, so 32 ms is the
/// longest period that still lands in every frame. Blurred, the base tick
/// is 32 ms and so is this period.
const FRAME_INTERVAL: Duration = Duration::from_millis(32);

/// The band's first steps, which leave every cell as at rest (the band is
/// still left of the ball). A sweep starts only on one of them, so a late
/// tick or a thaw waits for the next cycle rather than joining one midway,
/// and their renders refresh the mark's viewport before anything on screen
/// changes.
const SILENT_GLOW_STEPS: u8 = 2;

/// Rows the canvas must be able to grow by with the mark's top row still in
/// reach for it to sweep; at `S >= R` the rows between that row and the
/// edge of reach. Short of that it goes still for good.
const REST_MARGIN_ROWS: u16 = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum MarkFrame {
    #[default]
    Rest,
    /// Band step, `0..GLOW_FRAMES`.
    Glow(u8),
    /// Star step, `0..STAR_FRAMES`.
    Star(u8),
}

/// The prototype's `tween` value at step `step` of `steps`.
fn tween(from: f64, to: f64, steps: u8, step: u8) -> f64 {
    from + (to - from) * f64::from(step + 1) / f64::from(steps)
}

/// The prototype's `pulses`: the brightest twinkle covering `step`.
fn pulse(step: u8, starts: [u8; 2]) -> f64 {
    starts
        .into_iter()
        .filter_map(|start| {
            step.checked_sub(start)
                .and_then(|offset| TWINKLE.get(usize::from(offset)))
        })
        .fold(0.0, |level: f64, &twinkle| level.max(twinkle))
}

impl MarkFrame {
    /// `hold(0.3)` then `sweep() + hold(1.8)` over and over, as
    /// `cometix_logo_new.py --loop` plays it.
    fn at(elapsed_ms: u128) -> Self {
        let index = elapsed_ms * FPS / 1000;
        let Some(index) = index.checked_sub(LEAD_IN_FRAMES) else {
            return Self::Rest;
        };
        let step = index % CYCLE_FRAMES;
        if step < u128::from(GLOW_FRAMES) {
            Self::Glow(step as u8)
        } else if step < u128::from(GLOW_FRAMES + STAR_FRAMES) {
            Self::Star(step as u8 - GLOW_FRAMES)
        } else {
            Self::Rest
        }
    }

    /// The frame to show next, given the one on screen: a sweep runs on as
    /// timed, but one starts from rest only on a silent step and with the
    /// terminal focused.
    fn next(shown: Self, elapsed_ms: u128, focused: bool) -> Self {
        let due = Self::at(elapsed_ms);
        match (shown, due) {
            (Self::Rest, Self::Glow(step)) if step < SILENT_GLOW_STEPS && focused => due,
            (Self::Rest, _) => Self::Rest,
            _ => due,
        }
    }

    /// The time left until the next sweep's first frame after the current
    /// one.
    fn until_next_sweep(elapsed_ms: u128) -> Duration {
        let index = elapsed_ms * FPS / 1000;
        let next_sweep = match index.checked_sub(LEAD_IN_FRAMES) {
            None => LEAD_IN_FRAMES,
            Some(offset) => index - offset % CYCLE_FRAMES + CYCLE_FRAMES,
        };
        // The first millisecond `at` maps to that frame.
        let next_sweep_ms = (next_sweep * 1000).div_ceil(FPS);
        Duration::from_millis(u64::try_from(next_sweep_ms - elapsed_ms).unwrap_or(u64::MAX))
    }

    fn state(self) -> FrameState {
        match self {
            Self::Rest => FrameState::default(),
            Self::Glow(step) => FrameState {
                glow_at: Some(tween(
                    -GLOW_HALF_WIDTH,
                    star_diagonal() - 0.5,
                    GLOW_FRAMES,
                    step,
                )),
                ..FrameState::default()
            },
            Self::Star(step) => FrameState {
                glow_at: None,
                star_mix: tween(0.9, 0.0, STAR_FRAMES, step),
                sparkle: SPARKLE_STARTS.map(|starts| pulse(step, starts)),
            },
        }
    }
}

/// Advances [`MarkFrame`]: through a sweep on the tree clock's grid (as
/// `use_animation_interval` arms its timer), across a rest in one wait, and
/// it writes the frame state only when the frame changes. After a write it
/// arms nothing until that frame has been both rendered and drawn. A frozen
/// `OffscreenFreeze` withholds one or the other — it does not update its
/// children, and once it holds a snapshot it does not draw them — so the
/// timeline stops beneath any freeze on its path.
struct MarkTimeline {
    clock: Option<Clock>,
    started_ms: u128,
    frame: Option<State<MarkFrame>>,
    enabled: bool,
    delay: Option<Delay>,
    /// The frame last written, until a draw follows its render.
    awaiting: Option<MarkFrame>,
    /// The frame the component last rendered.
    rendered: MarkFrame,
    /// Set for good once the mark's viewport neared the edge of reach: it
    /// shows the still mark from then on.
    still: bool,
    /// The component's wake proxy, from the last poll: a draw has no
    /// `Context` to arm the next tick with.
    waker: Option<Waker>,
}

impl Hook for MarkTimeline {
    fn poll_change(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<()> {
        let this = self.as_mut().get_mut();
        this.waker = Some(cx.waker().clone());
        let (true, false, Some(clock), Some(mut frame)) =
            (this.enabled, this.still, this.clock.clone(), this.frame)
        else {
            this.delay = None;
            return Poll::Pending;
        };
        while this.awaiting.is_none() {
            if this.delay.is_none() {
                let elapsed_ms = clock.now_ms().saturating_sub(this.started_ms);
                // `ClockProvider`'s focus policy sets the base tick.
                let focused = clock.tick_interval() <= tick_interval_for_focus(true);
                let shown = frame.get();
                let next = MarkFrame::next(shown, elapsed_ms, focused);
                if next != shown {
                    // The state cell reports the change; this hook stays
                    // pending.
                    frame.set(next);
                    this.awaiting = Some(next);
                    break;
                }
                this.delay = Some(Delay::new(if next == MarkFrame::Rest {
                    MarkFrame::until_next_sweep(elapsed_ms)
                } else {
                    clock.delay_to_next(FRAME_INTERVAL)
                }));
            }
            if let Some(delay) = this.delay.as_mut()
                && delay.poll_unpin(cx).is_pending()
            {
                return Poll::Pending;
            }
            this.delay = None;
        }
        Poll::Pending
    }

    fn pre_component_draw(&mut self, _drawer: &mut ComponentDrawer) {
        if self.awaiting == Some(self.rendered) {
            self.awaiting = None;
            if let Some(waker) = &self.waker {
                waker.wake_by_ref();
            }
        }
    }
}

#[derive(Default, Props)]
struct MarkCellsProps {
    animate: bool,
    /// Terminal rows for the viewport test that stills the mark near the
    /// edge of reach: the freeze's count less [`REST_MARGIN_ROWS`].
    margin_rows: u16,
}

#[component]
fn MarkCells(props: &MarkCellsProps, mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let (theme_name, _) = use_theme(&hooks);
    let palette = palette_for(theme_name);
    // `AnimatedClawd.tsx:66-71`: read once at mount.
    let reduced_motion = hooks
        .use_state(|| {
            crate::utils::settings::get_initial_settings()
                .prefers_reduced_motion
                .unwrap_or(false)
        })
        .get();
    // From the last draw of these cells: whether their top row was
    // `REST_MARGIN_ROWS` inside reach.
    let inside_margin = hooks
        .use_terminal_viewport_with_rows(props.margin_rows)
        .is_visible;

    let clock = hooks.try_use_context::<Clock>().map(|clock| clock.clone());
    let frame = hooks.use_state(MarkFrame::default);
    let started_ms = clock.as_ref().map_or(0, Clock::now_ms);
    let timeline = hooks.use_hook(move || MarkTimeline {
        clock: None,
        started_ms,
        frame: None,
        enabled: false,
        delay: None,
        awaiting: None,
        rendered: MarkFrame::default(),
        still: false,
        waker: None,
    });
    let enabled = props.animate && !reduced_motion;
    if enabled && !inside_margin {
        timeline.still = true;
    }
    timeline.clock = clock;
    timeline.frame = Some(frame);
    timeline.enabled = enabled;
    timeline.rendered = frame.get();
    let shown = if enabled && !timeline.still {
        frame.get()
    } else {
        MarkFrame::Rest
    };
    // A render that starts the timer must be followed by one poll to arm it
    // (`Hooks::request_poll`).
    let needs_arming =
        enabled && !timeline.still && timeline.delay.is_none() && timeline.awaiting.is_none();
    if needs_arming {
        hooks.request_poll();
    }

    let grid = cells(palette, shown.state());
    element! {
        View(
            flex_direction: FlexDirection::Column,
            flex_shrink: 0.0f32,
            width: u32::from(MARK_WIDTH),
            height: u32::from(MARK_HEIGHT),
        ) {
            #(grid.iter().map(|row| element! {
                MixedText(contents: row_contents(row), wrap: TextWrap::NoWrap)
            }))
        }
    }
}

/// Tests render on the tree's real clock: a mark that began to sweep 0.3 s
/// into a slow test would add LogoHeader renders that the render-count
/// assertions in `screens/repl.rs` (none on input frames) and
/// `components/messages_list.rs` (one across idle parent frames) rule out.
const ANIMATES: bool = !cfg!(test);

/// The mark, animated while its rows are well within the inline diff's
/// reach. See the module docs.
#[component]
pub fn CometixLogo(mut hooks: Hooks) -> impl Into<AnyElement<'static>> {
    let (_, rows) = hooks.use_terminal_size();
    let freeze_rows = rows.saturating_sub(FREEZE_ROW_ALLOWANCE);
    // The freeze's own test, read on the box below: a component's hooks see
    // its first child's layout, and with the transparent freeze wrapper as
    // that child they would see no size. Once it fails, the freeze has
    // frozen in that draw, and this render, which any later draw of the
    // freeze follows, keeps it so.
    let reachable = hooks
        .use_terminal_viewport_with_rows(freeze_rows)
        .is_visible;
    let mut left_reach = hooks.use_ref(|| false);
    if !reachable {
        left_reach.set(true);
    }
    let left_reach = left_reach.get();
    // A terminal too short to hold the mark and its margin above anything
    // stays still: the viewport tests could not tell its rows apart from
    // scrollback.
    let animate = ANIMATES && freeze_rows > REST_MARGIN_ROWS;
    element! {
        View(
            flex_shrink: 0.0f32,
            width: u32::from(MARK_WIDTH),
            height: u32::from(MARK_HEIGHT),
        ) {
            OffscreenFreeze(
                // One row: the viewport's top is the canvas's bottom.
                terminal_rows: Some(if left_reach { 1 } else { freeze_rows }),
                skip_poll: left_reach,
            ) {
                MarkCells(animate: animate, margin_rows: freeze_rows.saturating_sub(REST_MARGIN_ROWS))
            }
        }
    }
}
