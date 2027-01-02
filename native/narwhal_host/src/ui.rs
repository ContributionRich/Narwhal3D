// SPDX-License-Identifier: GPL-3.0-or-later
//! The host's UI, encoded as one ui_core draw list (ABI 4) per frame and painted by
//! `narwhal_ui_paint_wgpu::Painter` after the viewport pass:
//!
//! * the command line below the viewport (ui_core cmdbar layout: one transcript row,
//!   the prompt with clickable option segments, the typed line with caret/selection);
//! * the command-name completion popup above it (ui_core completion layout);
//! * the status bar along the bottom (ui_core statusbar model and click decisions);
//! * viewport marks: point objects, the running command's rubber band and the active
//!   object snap. These are display only.
//!
//! Every layout is computed once per encode and kept, so clicks hit-test exactly what
//! was drawn (ui_core's draw/hit identity).

use crate::cmdline::{CommandLine, Outcome, PROMPT};
use crate::render::Gpu;
use narwhal_ui_core::cmdbar::{self, CmdbarSnapshot, LayoutParams, SegmentInput};
use narwhal_ui_core::completion::{self, CompletionEntryInput, CompletionLayoutParams};
use narwhal_ui_core::draw_list::{DrawList, DrawListError};
use narwhal_ui_core::layer_popup;
use narwhal_ui_core::routing::Key;
use narwhal_ui_core::statusbar;
use narwhal_ui_core::theme::{token_rgb, ThemeId};
use narwhal_ui_paint_wgpu::{decode_v4, golden, FontSet, PaintList, Painter};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

pub use narwhal_host_chrome::{Chrome, ChromeState};

/// Where the status bar, the command console and the viewports go in a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bands {
    /// Status bar height along the bottom.
    pub status_h: f64,
    /// Command console rect, list coordinates (y up): `[x0, y0, x1, y1]`.
    pub console: [f64; 4],
    /// Viewport area, window coordinates (y down): `[x, y, width, height]`.
    pub viewport: [f64; 4],
}

/// OURS: band geometry in physical pixels.
pub const STATUS_H: u32 = 26;
pub const COMMAND_H: u32 = 44;
pub const LINE_H: f64 = 18.0;
pub const PAD_X: f64 = 8.0;
pub const PAD_Y: f64 = 4.0;
pub const FONT_PX: f64 = 12.0;
/// MEASURED ui.py `COMPLETION_OVERLAY_MAX_ROWS`: the autocomplete list shows at most
/// 12 rows (the divider counts as one).
pub const MAX_COMPLETIONS: usize = 12;
/// MEASURED ui.py `COMPLETION_OVERLAY_WIDTH`: the floating list is 260 px wide.
pub const COMPLETION_OVERLAY_WIDTH: f64 = 260.0;
/// MEASURED cmdbar.py `LINE_H`: one autocomplete row.
pub const COMPLETION_LINE_H: f64 = 16.0;
/// MEASURED ui.py `COMPLETION_OVERLAY_FONT_SIZE`.
pub const COMPLETION_FONT_PX: f64 = 13.0;
/// MEASURED ui.py `CMD_COMPLETION`: an unhighlighted candidate's text.
pub const CMD_COMPLETION: [f64; 4] = [0.12, 0.12, 0.12, 1.0];
/// OURS: point object marker half-size in pixels.
pub const POINT_HALF_PX: f64 = 2.5;
/// MEASURED narwhal3d/pointdisplay.py: DEFAULT_SIZE_PX, CONTROL_POLYGON_DASH_PX / _GAP_PX.
/// Logical px at scale 1: `HostUi::encode` multiplies them by `chrome_state.scale`.
pub const MARKER_SIZE_PX: f64 = 7.0;
pub const POLYGON_DASH_PX: f64 = 4.0;
pub const POLYGON_GAP_PX: f64 = 4.0;
/// MEASURED narwhal3d/ui.py ACTIVE_CONTROL_POINT_COLOR (a selected control point).
pub const ACTIVE_CONTROL_POINT: [f64; 4] = [1.0, 0.85, 0.1, 1.0];
/// MEASURED narwhal3d/ui.py SNAP_MARKER_COLOR (= SNAP_LABEL_COLOR) and SNAP_MARKER_PX.
pub const SNAP_MARKER_COLOR: [f64; 4] = [0.80, 0.10, 0.40, 1.0];
pub const SNAP_MARKER_PX: f64 = 7.0;
/// MEASURED narwhal3d/ui.py HOVER_PICK_COLOR: the object a selection step would take.
pub const HOVER_PICK_COLOR: [f64; 4] = [1.0, 0.55, 0.15, 1.0];
/// MEASURED ui_core ui_hover_highlight_snapshot POINT_SQUARE_HALF_PX / FACE_FILL_ALPHA.
pub const HOVER_POINT_HALF_PX: f64 =
    narwhal_ui_core::ui_hover_highlight_snapshot::POINT_SQUARE_HALF_PX;
pub const HOVER_FACE_ALPHA: f64 = narwhal_ui_core::ui_hover_highlight_snapshot::FACE_FILL_ALPHA;
/// MEASURED narwhal3d/ui.py WINDOW_RECT_COLOR, CROSSING_RECT_COLOR,
/// SELECTION_RECT_FILL_ALPHA and SELECTION_RECT_STROKE_PX.
pub const WINDOW_RECT_COLOR: [f64; 4] = [0.20, 0.45, 0.95, 1.0];
pub const CROSSING_RECT_COLOR: [f64; 4] = [0.15, 0.70, 0.30, 1.0];
pub const SELECTION_RECT_FILL_ALPHA: f64 = 0.16;
pub const SELECTION_RECT_STROKE_PX: f64 = 2.0;
/// Baseline above a row's bottom edge.
const BASELINE: f64 = 5.0;
/// MEASURED narwhal3d/design.py `DEFAULT_THEME`: the Blender app opens Light.
pub const DEFAULT_THEME: ThemeId = ThemeId::Light;

/// The theme the Blender app chooses (narwhal3d/design.py `theme_name`): a valid
/// `NARWHAL3D_THEME` (trimmed, any case: ui_core `normalize_theme_name`, which
/// design.py calls), else the saved `theme` preference (preferences.py `get`,
/// choices exactly "light" / "dark"), else [`DEFAULT_THEME`].
pub fn resolve_theme(env: Option<&str>, saved: Option<&str>) -> ThemeId {
    if let Some(t) = env.and_then(narwhal_ui_core::theme::normalize_theme_name) {
        return t;
    }
    match saved {
        Some("light") => ThemeId::Light,
        Some("dark") => ThemeId::Dark,
        _ => DEFAULT_THEME,
    }
}

static THEME_CELL: std::sync::OnceLock<ThemeId> = std::sync::OnceLock::new();
/// View > Theme's live choice (ui.py `set_shell_theme`): 0 = none yet, 1 Light, 2 Dark.
static THEME_CHOSEN: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Switches the host theme live (View > Theme); every later paint uses it.
pub fn set_theme(t: ThemeId) {
    #[cfg(test)]
    if TEST_THEME.with(|c| c.get()).is_some() {
        TEST_THEME.with(|c| c.set(Some(t)));
        return;
    }
    let v = match t {
        ThemeId::Light => 1,
        ThemeId::Dark => 2,
    };
    THEME_CHOSEN.store(v, std::sync::atomic::Ordering::Relaxed);
}

/// Screen segments (window pixels, y down) as line records of up to
/// [`SEGMENTS_PER_RECORD`] segments each, in order: one record per segment ran into the
/// draw list's record bound on a 200-object Gumball drag (4 panes of moved wires) and
/// cost tens of ms per frame.
/// OURS: a construction guide in the accent colour, one picked for removal as a selection.
pub fn guide_color(picked: bool) -> [f64; 4] {
    if picked {
        crate::render::SELECTED.map(f64::from)
    } else {
        token("ACCENT")
    }
}

fn segment_lines(
    l: &mut DrawList,
    segs: &[[(f64, f64); 2]],
    h: f64,
    color: [f64; 4],
) -> Result<(), DrawListError> {
    let mut xy = Vec::with_capacity(segs.len().min(SEGMENTS_PER_RECORD) * 4);
    for chunk in segs.chunks(SEGMENTS_PER_RECORD) {
        xy.clear();
        for [(x0, y0), (x1, y1)] in chunk {
            xy.extend([*x0 as f32, (h - y0) as f32, *x1 as f32, (h - y1) as f32]);
        }
        l.lines(&xy, color)?;
    }
    Ok(())
}

const SEGMENTS_PER_RECORD: usize = 8192;

#[cfg(test)]
thread_local! {
    /// Tests pick a theme per thread (the process theme is chosen once).
    pub static TEST_THEME: std::cell::Cell<Option<ThemeId>> = const { std::cell::Cell::new(None) };
}

/// The host's theme, chosen once at start like design.py's module-level `THEME`.
pub fn theme() -> ThemeId {
    #[cfg(test)]
    if let Some(t) = TEST_THEME.with(|c| c.get()) {
        return t;
    }
    match THEME_CHOSEN.load(std::sync::atomic::Ordering::Relaxed) {
        1 => return ThemeId::Light,
        2 => return ThemeId::Dark,
        _ => {}
    }
    *THEME_CELL.get_or_init(|| {
        let env = std::env::var("NARWHAL3D_THEME").ok();
        let saved = crate::prefs::path()
            .ok()
            .map(|p| crate::prefs::read(&p))
            .and_then(|m| m.get("theme").and_then(|v| v.as_str()).map(str::to_owned));
        resolve_theme(env.as_deref(), saved.as_deref())
    })
}

pub fn band_height() -> u32 {
    STATUS_H + COMMAND_H
}

/// Height of the 3D viewport in a `height` px frame.
pub fn viewport_height(height: u32) -> u32 {
    height.saturating_sub(band_height()).max(1)
}

/// A choose-popup row with this label is a separator line (MEASURED today's caption
/// menu keeps its source separators); it never highlights.
pub const POPUP_SEPARATOR: &str = "-";
/// A choose-popup label starting with this mark draws greyed (MEASURED ui.py
/// `_caption_popup_rows`: rows the app cannot run are listed but disabled).
pub const POPUP_GREYED: char = '~';
/// A choose-popup label starting with this mark is a header row: small, muted, never
/// highlights or picks (MEASURED today's viewport title menu opens with the view's name).
pub const POPUP_HEADER: char = '^';

/// MEASURED ui_core popup.rs `layout`: a separator row is 9 px tall (items 22).
pub const POPUP_SEPARATOR_H: f64 = 9.0;

/// MEASURED ui_core popup.rs `layout`: a popup is at least 200 logical px wide.
pub const POPUP_MIN_W: f64 = 200.0;
/// MEASURED ui_core popup.rs `layout`: a popup taller than 80 % of the window
/// scrolls inside that height.
pub const POPUP_MAX_H_FRAC: f64 = 0.8;

/// The window rects `[x, y, w, h]` of a choose popup's rows anchored at `at`, at
/// interface scale `s`: rows are `layer_popup::MENU_ROW_H` tall, separators
/// [`POPUP_SEPARATOR_H`]; the popup is at least [`POPUP_MIN_W`] wide and widens to fit
/// its longest label (estimated 0.6 em per char, + 2 x 16 px). Unscrolled.
pub fn choose_rows(at: [f64; 2], rows: &[String], s: f64) -> Vec<[f64; 4]> {
    choose_rows_w(at, rows, s, None)
}

/// [`choose_rows`] with the popup's minimum width `min_w` in window px (None: the
/// standard [`POPUP_MIN_W`]). A pulldown opened from a button takes that button's width
/// as its minimum (Blender `ui_block_func_PULLDOWN`; MEASURED today: the Tolerance menu
/// is exactly its 273 px cell at 1.3), still widening to fit its labels.
pub fn choose_rows_w(at: [f64; 2], rows: &[String], s: f64, min_w: Option<f64>) -> Vec<[f64; 4]> {
    let longest = rows.iter().map(|r| r.chars().count()).max().unwrap_or(0) as f64;
    let content = longest * 0.6 * FONT_PX + 32.0;
    let w = match min_w {
        Some(m) => m.max((content * s).round()),
        None => (POPUP_MIN_W.max(content) * s).round(),
    };
    let mut y = at[1];
    rows.iter()
        .map(|r| {
            let h = if r == POPUP_SEPARATOR {
                POPUP_SEPARATOR_H
            } else {
                layer_popup::MENU_ROW_H
            } * s;
            y += h;
            [at[0], y - h, w, h]
        })
        .collect()
}

/// The visible height of a choose popup of `rows` in a window `height` px tall.
pub fn choose_view_h(rows: &[String], height: f64, s: f64) -> f64 {
    choose_view_h_m(rows, height, s, None)
}

/// [`choose_view_h`] for a popup drawn as a Blender menu (`menu`: see [`MenuLook`]).
pub fn choose_view_h_m(rows: &[String], height: f64, s: f64, menu: Option<&MenuLook>) -> f64 {
    let pad = menu.map_or(0.0, |_| MENU_PAD * s);
    let full = choose_rows_m([0.0, 0.0], rows, s, None, menu)
        .last()
        .map_or(0.0, |q| q[1] + q[3] + pad);
    full.min((POPUP_MAX_H_FRAC * height).floor())
}

/// A choose-popup label starting with this mark is a ticked row: a menu-look popup
/// draws Blender's CHECKMARK icon in its check column (MEASURED ui.py status menus).
pub const POPUP_CHECK: char = '\u{2713}';

/// MEASURED today's Blender menus at 2560x1348 / 1.3 (status_popups and ctx_edges
/// pairs): items 25.6 px apart (19.7 logical), separators 8.2 (6.3), a title row 3 px
/// taller than an item, 2.6 px (2) above the first and below the last row; Units' six
/// rows are 159 px, Tolerance's six and a separator 167, the Viewport menu 297.
pub const MENU_ROW_H: f64 = 19.7;
pub const MENU_SEP_H: f64 = 6.3;
pub const MENU_HEAD_H: f64 = 22.0;
pub const MENU_PAD: f64 = 2.0;
/// MEASURED: labels start 41-43 px (32 logical) right of the frame (the check/icon
/// column); a title starts at 8.
pub const MENU_INDENT: f64 = 32.0;
/// DERIVED from today's widths (Units 153 px, Viewport 228 px at 1.3; "Centimeters"
/// 79 px and "Add items to this menu..." 165 px of text at 15.6 px): a per-character
/// advance estimate in em (no font metrics at layout time), plus the indent and a
/// 21 px right margin.
fn menu_text_em(t: &str) -> f64 {
    0.93 * t
        .chars()
        .map(|c| match c {
            'i' | 'l' | 'j' | 't' | 'f' | 'r' | '.' | ',' | ':' | ';' | '!' | '\'' | '|' | 'I'
            | ' ' => 0.3,
            'm' | 'w' | 'M' | 'W' => 0.85,
            c if c.is_ascii_uppercase() => 0.66,
            c if c.is_ascii_digit() => 0.6,
            _ => 0.55,
        })
        .sum::<f64>()
}
const MENU_RIGHT: f64 = 21.0;

/// What makes a choose popup look like today's Blender menus: the row metrics above,
/// a check column, mnemonic underlines, a right-aligned shortcut column and per-row
/// hover tooltips. `pane`: the status pane whose pulldown this is (its chip draws
/// pressed while the menu is open).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuLook {
    pub pane: Option<String>,
    pub shortcuts: Vec<String>,
    pub tips: Vec<Option<String>>,
}

/// A label without its row marks (check, greyed, header).
pub fn menu_label(label: &str) -> &str {
    label
        .strip_prefix(POPUP_CHECK)
        .or_else(|| label.strip_prefix(POPUP_GREYED))
        .or_else(|| label.strip_prefix(POPUP_HEADER))
        .unwrap_or(label)
}

/// Blender's automatic menu accelerators (`ui_menu_block_set_keyaccels`): a first pass
/// gives each item the first letter of one of its words not yet taken, a second pass
/// any letter not yet taken, case-insensitively, a-z only; titles, separators and
/// disabled rows get none. `Some(char index)` into [`menu_label`] of each row.
/// MEASURED today: Microns M, Millimeters l, Centimeters C, Meters e, Inches I, Feet F;
/// Enter E, Cut C, Copy y, Paste P, Show Hidden Points H, Points Off O.
pub fn menu_accels(rows: &[String]) -> Vec<Option<usize>> {
    let mut used = [false; 26];
    let mut out = vec![None; rows.len()];
    let eligible = |r: &String| {
        r != POPUP_SEPARATOR && !r.starts_with(POPUP_GREYED) && !r.starts_with(POPUP_HEADER)
    };
    for pass in 0..2 {
        for (k, r) in rows.iter().enumerate() {
            if out[k].is_some() || !eligible(r) {
                continue;
            }
            let chars: Vec<char> = menu_label(r).chars().collect();
            for (i, c) in chars.iter().enumerate() {
                let word_start = i == 0 || chars[i - 1] == ' ';
                if pass == 0 && !word_start {
                    continue;
                }
                let l = c.to_ascii_lowercase();
                if l.is_ascii_lowercase() && !used[(l as u8 - b'a') as usize] {
                    used[(l as u8 - b'a') as usize] = true;
                    out[k] = Some(i);
                    break;
                }
            }
        }
    }
    out
}

/// The row whose accelerator is letter `ch` (case-insensitive).
pub fn menu_accel_row(rows: &[String], ch: char) -> Option<usize> {
    let want = ch.to_ascii_lowercase();
    menu_accels(rows).iter().enumerate().find_map(|(k, a)| {
        let i = (*a)?;
        (menu_label(&rows[k]).chars().nth(i)?.to_ascii_lowercase() == want).then_some(k)
    })
}

/// [`choose_rows_w`] for a popup that may be drawn as a Blender menu.
pub fn choose_rows_m(
    at: [f64; 2],
    rows: &[String],
    s: f64,
    min_w: Option<f64>,
    menu: Option<&MenuLook>,
) -> Vec<[f64; 4]> {
    let Some(look) = menu else {
        return choose_rows_w(at, rows, s, min_w);
    };
    let content = rows
        .iter()
        .enumerate()
        .map(|(k, r)| {
            if r == POPUP_SEPARATOR {
                return 0.0;
            }
            let label = menu_text_em(menu_label(r)) * FONT_PX;
            let sc = look.shortcuts.get(k).map_or("", String::as_str);
            let sc = if sc.is_empty() {
                0.0
            } else {
                16.0 + menu_text_em(sc) * FONT_PX
            };
            MENU_INDENT + label + sc + MENU_RIGHT
        })
        .fold(0.0, f64::max);
    let w = min_w.unwrap_or(0.0).max((content * s).round());
    let mut y = at[1] + MENU_PAD * s;
    rows.iter()
        .map(|r| {
            let h = if r == POPUP_SEPARATOR {
                MENU_SEP_H
            } else if r.starts_with(POPUP_HEADER) {
                MENU_HEAD_H
            } else {
                MENU_ROW_H
            } * s;
            y += h;
            [at[0], y - h, w, h]
        })
        .collect()
}

/// Where today's Blender places a context menu opened at the pointer `at`
/// (`UI_block_bounds_set_popup` with the mouse offset of `ui_popup_menu_create`): the
/// pointer at 0.8 of the menu's width and on the middle of its first item that can be
/// chosen, then kept inside the window 10 px (scaled) from its edges. MEASURED
/// ctx_edges/05 (pointer 2177,497 -> frame x 1993, top 447, 228 wide) and /01
/// (pointer 2162,1249 -> x 1977, bottom 1336: pushed up from the window bottom).
pub fn menu_fit(
    at: [f64; 2],
    rows: &[String],
    width: u32,
    height: u32,
    s: f64,
    look: &MenuLook,
) -> [f64; 2] {
    let r = choose_rows_m([0.0, 0.0], rows, s, None, Some(look));
    let w = r.first().map_or(0.0, |q| q[2]);
    let h = choose_view_h_m(rows, height as f64, s, Some(look));
    let first = rows
        .iter()
        .position(|l| {
            l != POPUP_SEPARATOR && !l.starts_with(POPUP_HEADER) && !l.starts_with(POPUP_GREYED)
        })
        .unwrap_or(0);
    let mid = r.get(first).map_or(0.0, |q| q[1] + q[3] / 2.0);
    let m = 10.0 * s;
    [
        (at[0] - 0.8 * w).min(width as f64 - m - w).max(m).round(),
        (at[1] - mid).min(height as f64 - m - h).max(m).round(),
    ]
}

/// `at` moved so a choose popup of `rows` fits a `width` x `height` window with a
/// 4 px margin (MEASURED ui_core popup.rs `layout` clamps the same way; a popup taller
/// than [`POPUP_MAX_H_FRAC`] of the window fits at that height and scrolls).
pub fn choose_fit(at: [f64; 2], rows: &[String], width: u32, height: u32, s: f64) -> [f64; 2] {
    choose_fit_w(at, rows, width, height, s, None)
}

/// [`choose_fit`] for a popup of minimum width `min_w` (see [`choose_rows_w`]).
pub fn choose_fit_w(
    at: [f64; 2],
    rows: &[String],
    width: u32,
    height: u32,
    s: f64,
    min_w: Option<f64>,
) -> [f64; 2] {
    let r = choose_rows_w([0.0, 0.0], rows, s, min_w);
    let w = r.first().map_or(0.0, |q| q[2]);
    let h = choose_view_h(rows, height as f64, s);
    let m = 4.0;
    [
        at[0].min(width as f64 - m - w).max(m),
        at[1].min(height as f64 - m - h).max(m),
    ]
}

/// The ONE placement rule for a popup anchored at window point `at` (a click, a held
/// right button, the menu ball, a selection anchor): it opens downward from `at` when
/// it fits, upward (its bottom at `at`) when it would cross the window's bottom, and is
/// then kept inside the window by [`choose_fit`]. MEASURED today: Blender clips every
/// popup inside the window (context menu at the bottom-right moves up; edge-hunt
/// ctx_edges/01 pair), so no menu ever runs off an edge.
pub fn popup_fit(at: [f64; 2], rows: &[String], width: u32, height: u32, s: f64) -> [f64; 2] {
    let h = choose_view_h(rows, height as f64, s);
    let y = if at[1] + h > height as f64 - 4.0 {
        at[1] - h
    } else {
        at[1]
    };
    choose_fit([at[0], y], rows, width, height, s)
}

pub fn token(name: &str) -> [f64; 4] {
    let c = token_rgb(theme(), name).unwrap_or([255, 0, 255]);
    [
        c[0] as f64 / 255.0,
        c[1] as f64 / 255.0,
        c[2] as f64 / 255.0,
        1.0,
    ]
}

/// What a key did, for the caller to act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    Redraw,
    /// A submitted line (idle: a command name; in a command: its input, maybe empty).
    Run(String),
    /// Esc on an empty line.
    Cancel,
    Tab,
    Clipboard(String),
    Paste,
    Undo,
    Redo,
}

/// What a left click hit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Click {
    /// Not the UI: the viewport takes it.
    Viewport,
    /// The UI band took it (status pane, prompt, nothing to do).
    Band,
    /// A prompt option segment: feed this token to the running command.
    Option(String),
    /// A completion row: run this command.
    Completion(String),
    /// The AI approval card: Allow (`true`) or Deny.
    Review(bool),

    /// A row of the Osnap popup (see [`osnap_rows`]).
    Osnap(usize),
    /// A row of the "Choose object" menu.
    Choose(usize),
    /// A row of the Properties picker.
    Prop(usize),
    /// A status-bar pane that opens a menu (ui.py `bpy.ops.wm.call_menu`): its Blender
    /// menu name (`NARWHAL_MT_status_units`, `NARWHAL_MT_status_tolerance`).
    StatusMenu(String),
}

/// An open Properties picker: its top-left and its rows (label, optional swatch).
pub type PropPopup = ([f64; 2], Vec<(String, Option<[u8; 3]>)>);

/// An open Osnap popup: its top-left and its rows.
pub type OsnapPopup = ([f64; 2], Vec<(String, bool)>);

/// The Osnap popup's rows: every mode, then Disable, Project and SnapToLocked, each
/// with its on/off state (MEASURED names: the Osnap control and help).
pub fn osnap_rows(s: &narwhal_host_snaps::Settings) -> Vec<(String, bool)> {
    let mut rows: Vec<(String, bool)> = narwhal_host_snaps::Mode::ALL
        .iter()
        .map(|m| (m.label().to_string(), s.enabled.contains(*m)))
        .collect();
    rows.push(("Disable".into(), s.disabled));
    rows.push(("Project".into(), s.project));
    rows.push(("SnapToLocked".into(), s.snap_to_locked));
    rows
}

/// Today's left Osnap panel rows (MEASURED ui.py: End Near Point Mid Cen Int Perp Tan
/// Quad Knot "Vertex *" Project Disable), each with its [`osnap_rows`] index.
pub fn osnap_panel_rows(s: &narwhal_host_snaps::Settings) -> Vec<(String, bool, usize)> {
    const ORDER: [&str; 13] = [
        "End", "Near", "Point", "Mid", "Cen", "Int", "Perp", "Tan", "Quad", "Knot", "Vertex",
        "Project", "Disable",
    ];
    let rows = osnap_rows(s);
    ORDER
        .iter()
        .filter_map(|want| {
            let k = rows.iter().position(|(l, _)| l == want)?;
            let label = if *want == "Vertex" { "Vertex *" } else { want };
            Some((label.to_string(), rows[k].1, k))
        })
        .collect()
}

/// Display-only marks over the viewport, in frame pixels (y down).
/// A linear RGBA colour.
pub type Rgba = [f64; 4];
/// A control-polygon run in window pixels (None: a point behind the camera).
pub type PolygonRun = Vec<Option<(f64, f64)>>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Marks {
    /// Point markers (point objects, control points): position, colour and the
    /// marker style (`narwhal_pure_core::pointdisplay::Style` as u32), drawn as the
    /// Blender host draws them (`pointdisplay.marker`, [`MARKER_SIZE_PX`]).
    pub points: Vec<((f64, f64), [f64; 4], u32)>,
    /// Control polygons in window pixels (None breaks a run: behind the camera),
    /// drawn dashed under the markers.
    /// Each with its view's window rect `[x0, y0, width, height]` (it clips there).
    pub polygon: Vec<([f64; 4], PolygonRun)>,
    /// Rubber-band segments of the running command.
    pub preview: Vec<[(f64, f64); 2]>,
    /// Construction guides (AddGuide), and whether RemoveGuide has one picked.
    pub guides: Vec<([(f64, f64); 2], bool)>,
    /// A Gumball move drag's moved wires, in the selection colour. MEASURED today's
    /// `_gumball_defer` (parity gum/drag 07-mid-drag): the moved object keeps its own
    /// selected (yellow) edges while it moves.
    pub moved: Vec<[(f64, f64); 2]>,
    /// A command's transform ghost (Move/Copy/Rotate/Scale/Mirror), in the selection
    /// colour. MEASURED today `_draw_transform_ghost`: the flat (aliased) shader, 1 px.
    pub ghost: Vec<[(f64, f64); 2]>,
    /// The Gumball: coloured segments and filled triangles (window pixels).
    pub gumball: Vec<(Rgba, [(f64, f64); 2])>,
    pub gumball_tris: Vec<(Rgba, [(f64, f64); 3])>,
    /// Selected sub-objects (Ctrl+Shift): edge segments, face triangles, vertices.
    pub parts: Vec<[(f64, f64); 2]>,
    pub part_tris: Vec<[(f64, f64); 3]>,
    pub part_points: Vec<(f64, f64)>,
    /// Annotation text: anchor (window pixels), colour, text.
    pub labels: Vec<((f64, f64), Rgba, String)>,
    /// The object a selection step would take, outlined (window pixels).
    pub hover: Vec<[(f64, f64); 2]>,
    /// The hovered face (Choose-object row) filled, and hovered vertices as squares, in
    /// HOVER_PICK_COLOR (ui_core `ui_hover_highlight_snapshot`).
    pub hover_tris: Vec<[(f64, f64); 3]>,
    pub hover_points: Vec<(f64, f64)>,
    /// The "Choose object" row under the cursor (drawn highlighted).
    pub choose_hover: Option<usize>,
    /// The row under a pointer that has not moved since the menu opened: MEASURED
    /// today (run9-fix rmb_hold_edges 03, ctx_edges 05) draws it in Blender's grey
    /// "not yet active" look (#D3D6D9 fill, light text), not the blue hover.
    pub choose_still: Option<usize>,
    /// The keyboard row of an open property / Osnap / layer popup (drawn highlighted
    /// like a hovered row; a colour swatch gets an accent frame).
    pub popup_row: Option<usize>,
    /// The active object snap: position and its name.
    pub snap: Option<((f64, f64), &'static str)>,
    /// Visible viewports: window rect `[x0, y0, width, height]` and title.
    pub views: Vec<([f64; 4], String)>,
    /// Each visible viewport's projection is parallel (orthogonal), in the same
    /// order as [`Marks::views`]: the pane controls' `PERSP`/`ORTHO` chip (#1617).
    pub parallel: Vec<bool>,
    /// Each visible viewport is the Perspective pane by role
    /// ([`crate::View::is_perspective_pane`]): only those show the projection chip.
    pub perspective_pane: Vec<bool>,
    /// Index into `views` of the active viewport.
    pub active_view: Option<usize>,
    /// One pane fills the viewport area (its corner button shows Restore).
    pub maximized: bool,
    /// The viewport tab strip: the viewport area (window rect `[x0, y0, w, h]`), and
    /// the tabs in order -- label, the view it switches to (None: the `+` tab), active.
    pub tab_area: [f64; 4],
    pub tabs: Vec<(String, Option<usize>, bool)>,
}

/// OURS: viewport title inset from the view's top-left corner.
pub const VIEW_TITLE_INSET: f64 = 6.0;
/// OURS: the AI approval card.
pub const CARD_W: f64 = 420.0;
pub const CARD_H: f64 = 84.0;
/// Vertical pitch of approval-card text lines (#1601 step summary); the card grows by
/// one pitch per line past the single-line height, capped (`card_text` caps its lines).
pub const REVIEW_LINE_H: f64 = 16.0;
pub const REVIEW_MAX_LINES: usize = 7;
pub const BUTTON_W: f64 = 80.0;

/// One prompt piece: its text and, for an option field, the token a click feeds.
/// A history line that asks for input: ends with ':' (a step prompt, options in
/// parentheses) or a "(Yes/No)" question; never an echoed "> command" line.
pub fn prompt_shaped(line: &str) -> bool {
    let l = line.trim_end();
    !l.starts_with('>')
        && (l.ends_with(':') || l.ends_with("(Yes/No)") || l.ends_with("(Yes/No/Cancel)"))
}

pub fn prompt_segments(prompt: &str) -> Vec<(String, Option<String>)> {
    // MEASURED (pure_core options_prompt::assemble): "Base ( F1  F2=V ):", fields
    // separated by two spaces; enum value prompts use the same brackets. Hand-written
    // command prompts also put the list mid-sentence ("Base ( Copy=Yes ). Press Enter
    // when done") or leave off the colon, and a few separate single words by one
    // space ("( Down Left Right Up )"): every such list is clickable too.
    let plain = || vec![(prompt.to_string(), None)];
    let Some(open) = prompt.find(" ( ") else {
        return plain();
    };
    let Some(close) = prompt[open + 3..].find(" )").map(|c| open + 3 + c) else {
        return plain();
    };
    let inner = &prompt[open + 3..close];
    let fields: Vec<&str> = if inner.contains("  ") {
        inner.split("  ").collect()
    } else {
        inner.split(' ').collect()
    };
    let is_field = |f: &str| {
        let f = f.trim();
        !f.is_empty() && f.chars().next().is_some_and(char::is_alphanumeric)
    };
    if !fields.iter().any(|f| is_field(f)) {
        return plain();
    }
    // Single-space lists are drawn with the usual two spaces so the chips stand apart.
    let sep = "  ";
    let mut out = vec![(prompt[..open + 3].to_string(), None)];
    for (i, field) in fields.iter().enumerate() {
        if i > 0 {
            out.push((sep.into(), None));
        }
        if is_field(field) {
            let token = field.split('=').next().unwrap_or(field).to_string();
            out.push((field.to_string(), Some(token)));
        } else if !field.is_empty() {
            out.push((field.to_string(), None));
        }
    }
    out.push((prompt[close..].to_string(), None));
    out
}

/// Whether a console line is a question waiting for an answer: it ends in a colon or
/// offers a bracketed option list.
pub fn looks_like_prompt(line: &str) -> bool {
    let t = line.trim_end();
    t.ends_with(':') || prompt_segments(t).iter().any(|(_, tok)| tok.is_some())
}

/// How a prompt option chip is drawn this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OptionLook {
    pub hovered: bool,
    pub pressed: bool,
    /// The option is a MODE in effect (old app `active_modes`): underlined.
    pub active: bool,
    /// The activation letter's character position in the option text, if any.
    pub key: Option<usize>,
}

/// Activation letters for a prompt's option tokens, in prompt order: the same
/// assignment `command_core` resolves a one-letter answer with (pure_core
/// `options_owned::assign`, MEASURED `options.py::assign_keys`: first alphabetic
/// letter no earlier option claimed). Character positions into each token.
pub fn option_keys(tokens: &[String]) -> Vec<Option<usize>> {
    use narwhal_pure_core::options_owned::{assign, Name};
    let names: Option<Vec<Name>> = tokens
        .iter()
        .map(|t| {
            let original: Vec<u32> = t.chars().map(u32::from).collect();
            let folded: Vec<u32> = t.to_ascii_lowercase().chars().map(u32::from).collect();
            let per = folded.iter().map(|c| vec![*c]).collect();
            let alpha = t.chars().map(|c| c.is_ascii_alphabetic()).collect();
            Name::new(original, folded, per, alpha).ok()
        })
        .collect();
    names
        .and_then(|n| assign(&n).ok())
        .unwrap_or_else(|| vec![None; tokens.len()])
}

/// The token a one-letter answer picks at `prompt`: exact option names win (as in
/// `command_core`'s resolver), then the option whose activation letter it is.
pub fn option_for_key(prompt: &str, line: &str) -> Option<String> {
    let t = line.trim();
    let mut chars = t.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return None;
    };
    // A free-text name prompt takes the letter as the name (owner decision 2026-12-29).
    if !c.is_ascii_alphabetic() || narwhal_command_core::protocol::free_name_prompt(prompt) {
        return None;
    }
    let tokens: Vec<String> = prompt_segments(prompt)
        .into_iter()
        .filter_map(|(_, k)| k)
        .collect();
    if tokens.iter().any(|k| k.eq_ignore_ascii_case(t)) {
        return None;
    }
    let keys = option_keys(&tokens);
    let mut hits = tokens.iter().zip(keys).filter(|(k, pos)| {
        pos.and_then(|p| k.chars().nth(p))
            .is_some_and(|ch| ch.eq_ignore_ascii_case(&c))
    });
    let first = hits.next()?.0.clone();
    hits.next().is_none().then_some(first)
}

/// The old app's activation-letter amber (MEASURED 0.4.4 `ui.py` `CMD_OPTION_KEY`
/// (0.80, 0.30, 0.00) on the light bar; OURS: a lighter amber on the dark bar).
pub fn option_key_color() -> [f64; 4] {
    match theme() {
        ThemeId::Dark => [1.0, 0.62, 0.20, 1.0],
        _ => [0.80, 0.30, 0.00, 1.0],
    }
}

/// One prompt piece at baseline `(x, base)` (y up), shared by every command's prompt.
/// The look is the old app's command line, no boxes:
/// * MEASURED 0.4.4 `narwhal3d/ui.py` (`efb0eb117`, prompt block of `draw_command_bar`):
///   option text in the option blue (`CMD_OPTION`, here ACCENT) on the plain prompt
///   text (`CMD_TEXT`, here PROMPT); an option in use underlined from `base - 3` to
///   `base - 1.5` px in the option colour.
/// * MEASURED Dec 2026 `ui_core::cmdbar_paint` / `f7e85ed9e^:narwhal3d/ui.py`: the
///   hovered option drew in ACCENT, its underline in ACCENT.
/// * OURS (keeps every state distinct with colour and underline only): hovered =
///   TEXT_STRONG and underlined; pressed = TEXT_STRONG with a 2x underline; the value
///   after `=` and a `<default>` Enter choice in TEXT_STRONG.
/// * MEASURED 0.4.4: the activation letter in amber (`CMD_OPTION_KEY`).
#[allow(clippy::too_many_arguments)]
pub fn draw_prompt_piece(
    l: &mut DrawList,
    x: f64,
    base: f64,
    font: f64,
    text: &str,
    is_option: bool,
    look: OptionLook,
    measure: &mut dyn FnMut(&str, f64) -> f64,
) -> Result<(), DrawListError> {
    let k = font / 13.0;
    if !is_option {
        let mut cur = x;
        let mut rest = text;
        while let Some(a) = rest.find('<') {
            let Some(b) = rest[a..].find('>').map(|b| a + b + 1) else {
                break;
            };
            let head = &rest[..a];
            l.text(cur, base, font, 0, token("PROMPT"), head.as_bytes())?;
            cur += measure(head, font);
            let d = &rest[a..b];
            l.text(cur, base, font, 0, token("TEXT_STRONG"), d.as_bytes())?;
            cur += measure(d, font);
            rest = &rest[b..];
        }
        if !rest.is_empty() {
            l.text(cur, base, font, 0, token("PROMPT"), rest.as_bytes())?;
        }
        return Ok(());
    }
    let ink = token(if look.hovered || look.pressed {
        "TEXT_STRONG"
    } else {
        "ACCENT"
    });
    let (name, value) = match text.split_once('=') {
        Some((n, v)) => (format!("{n}="), Some(v)),
        None => (text.to_string(), None),
    };
    // The name, its activation letter in the old amber (0.4.4 `CMD_OPTION_KEY`).
    let chars: Vec<char> = name.chars().collect();
    let mut cx = x;
    let mut run = |l: &mut DrawList, a: usize, b: usize, c: [f64; 4], cx: &mut f64| {
        if a < b {
            let part: String = chars[a..b].iter().collect();
            l.text(*cx, base, font, 0, c, part.as_bytes())?;
            *cx += measure(&part, font);
        }
        Ok::<(), DrawListError>(())
    };
    match look.key.filter(|&p| p < chars.len()) {
        Some(p) => {
            run(l, 0, p, ink, &mut cx)?;
            run(l, p, p + 1, option_key_color(), &mut cx)?;
            run(l, p + 1, chars.len(), ink, &mut cx)?;
        }
        None => run(l, 0, chars.len(), ink, &mut cx)?,
    }
    if let Some(v) = value {
        l.text(cx, base, font, 0, token("TEXT_STRONG"), v.as_bytes())?;
    }
    // MEASURED 0.4.4: an option in use is underlined base-3 .. base-1.5 px. Hover adds
    // the same underline (with the strong text), a press doubles it (OURS).
    if look.active || look.hovered || look.pressed {
        let w = measure(text, font);
        let y0 = if look.pressed {
            base - 4.5 * k
        } else {
            base - 3.0 * k
        };
        l.rect([x, y0, x + w, base - 1.5 * k], token("ACCENT"))?;
    }
    Ok(())
}

struct Layout {
    height: u32,
    cmd: CmdbarSnapshot,
    text_rows: Vec<(Option<usize>, f64, Vec<f64>)>,
    /// Option tokens by segment `option_index`.
    options: Vec<String>,
    popup: Option<completion::CompletionSnapshot>,
}

/// The first painter image id of Library thumbnails (above the chrome's icons).
pub const THUMB_ID_BASE: u32 = 50_000;

pub struct HostUi {
    /// Elements left out of the last frame for invalid coordinates (see `encode`).
    pub skipped_items: u32,
    skip_logged: bool,
    /// Where an input method's composition starts on the command line (window pixels,
    /// `[x0, y0, x1, y1]`, y down), from the last frame: the IME cursor area (I-F10).
    pub ime_caret: Option<[f64; 4]>,
    /// The axis orientation gizmo is shown (on by default; `ViewGizmo` toggles it).
    pub view_gizmo_enabled: bool,
    /// OURS (#1617): opt-in -- also show the gizmo in parallel panes (off by
    /// default: perspective panes only, the project's decision).
    pub view_gizmo_all_panes: bool,
    /// One gizmo per visible pane, keyed by the pane's view index.
    pub view_gizmos: Vec<(usize, crate::view_gizmo::Gizmo)>,
    pub cmd: CommandLine,
    /// The running command's prompt; `None` shows the idle "Command:".
    pub prompt: Option<String>,
    /// Transcript index from which a host session that posts its step prompts only
    /// into the history waits (silent-Enter fix): its newest prompt-shaped line shows
    /// in the bar, options clickable.
    pub session_from: Option<usize>,
    pub completions: Vec<String>,
    /// The completion list is laid out (clicks still reach it) but not drawn: the
    /// frame presented just before a command that may open a blocking system chooser
    /// (today's list closes when a command starts or a dialog opens).
    pub completions_hidden: bool,
    pub highlight: usize,
    pub marks: Marks,
    state: Map<String, Value>,
    unimplemented: BTreeSet<String>,
    layout: Option<Layout>,
    /// The application chrome (menus, toolbars, side panels); `None` = the bare band.
    pub chrome: Option<Box<Chrome>>,
    /// Fullscreen (#1865): `Some(true)` keeps the plain command line and status band,
    /// `Some(false)` hides them (the viewports take the whole window).
    pub fullscreen_band: Option<bool>,
    pub chrome_state: ChromeState,
    /// The pending AI batch's approval card text, if one waits for the person.
    pub review: Option<String>,
    /// Images to register with the painter before the next paint: (id, width, height,
    /// RGBA8 rows top first). Library thumbnails use ids from [`THUMB_ID_BASE`].
    pub pending_images: Vec<(u32, u32, u32, Vec<u8>)>,
    /// Image ids the painter refused: never drawn (their tiles fall back to plain).
    pub failed_images: std::collections::BTreeSet<u32>,
    /// The pointer (window pixels) while it rests on a status-bar button pane: today's
    /// Blender tooltip "Narwhal 3D status bar pane." shows above it.
    pub status_tip: Option<(f64, f64)>,
    /// The status pane a press hid the tip of: no tip there until the pointer leaves it
    /// (Blender closes a tooltip on any press, MEASURED run7 status_rclick 01/03-05,
    /// clicks_multi 08: the tip covered the pane's menu).
    pub status_tip_dismissed: Option<String>,
    /// The status pulldown pane under the pointer (drawn as today's hovered Blender
    /// menu button: ACCENT fill, strong text; MEASURED run7 hover_tips 03).
    pub hover_menu_pane: Option<String>,
    /// The visible view whose title arrow is under the pointer (today draws a white
    /// 16 % rounded box behind it, MEASURED ui.py `_draw_pane_title`, hover_tips 05).
    pub hover_title_arrow: Option<usize>,
    /// The pane control under the pointer (OURS #1617: magnifier, projection chip
    /// or its chevron), as (visible-pane index, which control); drawn hovered.
    pub hover_pane_control: Option<(usize, crate::viewchrome::ControlHit)>,
    /// The prompt option token under the pointer (old app: `hovered_option`, drawn in
    /// ACCENT by ui_core `cmdbar_paint`), and the one a mouse button is held on.
    pub hover_option: Option<String>,
    /// The status pane under the pointer: a toggle chip lightens like a hovered
    /// Blender widget (the old app's status bar was Blender buttons).
    pub hover_status_pane: Option<String>,
    /// The prompt is the newest console line (a host session's question), so the
    /// history row skips that line rather than show it twice.
    pub prompt_from_history: bool,
    /// The console line that prompt came from, and how many lines there were when
    /// the console was last idle (where a session's own lines begin).
    prompt_line: Option<usize>,
    /// The viewport tab under the pointer (index into `marks.tabs`).
    pub hover_view_tab: Option<usize>,
    /// The running command's MODE options in effect (underlined).
    pub active_modes: Vec<String>,
    pub pressed_option: Option<String>,
    /// The open Osnap popup: its top-left and the rows it shows.
    pub osnap_popup: Option<OsnapPopup>,
    /// The open "Choose object" menu: its top-left and row labels.
    pub choose_popup: Option<([f64; 2], Vec<String>)>,
    /// The choose popup's scroll: the popup anchor it belongs to and its offset in px
    /// (an offset for another anchor is stale: a new popup starts at the top).
    pub choose_scroll: ([f64; 2], f64),
    /// The choose popup's minimum width in window px and the anchor it belongs to (a
    /// status-bar pulldown is at least its cell wide); None or another anchor: the
    /// standard [`POPUP_MIN_W`].
    pub choose_min_w: Option<([f64; 2], f64)>,
    /// The choose popup's Blender-menu look and the anchor it belongs to (another
    /// anchor: stale, the plain popup).
    pub choose_menu: Option<([f64; 2], MenuLook)>,
    /// The menu row tooltip on show: row, its text and the pointer x it opened at.
    pub menu_tip: Option<(usize, String, f64)>,
    /// The menu row the pointer rests on and since when (the tooltip's delay).
    pub menu_tip_since: Option<(usize, std::time::Instant)>,
    /// The window height the popup must fit (set on every resize).
    pub win_h: f64,
    /// The open Properties picker: its top-left and rows (label, optional swatch).
    pub prop_popup: Option<PropPopup>,
    /// The open modal dialog, over everything (see `app::dialogs`).
    pub dialog: Option<narwhal_host_chrome::Dialog>,
    /// The Patch/BlendSrf pop-out tool window's current labels (None: hidden).
    /// The App syncs it from the running command's sticky state.
    pub patch_tool_view: Option<PatchToolView>,
    /// The tool window's rect in WINDOW coordinates `[x, y, w, h]` (y down),
    /// remembered between runs so the window reopens where it was left.
    pub patch_tool_rect: Option<[f64; 4]>,
    /// Title-bar drag in flight: grab offset from the rect's top-left.
    pub patch_tool_drag: Option<(f64, f64)>,
    /// The running Patch command's live preview surface (None: no preview).
    pub patch_preview: Option<PatchPreview>,
    /// Cache key of the picks/options the current preview was solved from.
    pub patch_preview_key: Option<String>,
    /// The selection rectangle being dragged (`x0, y0, x1, y1`, window pixels).
    pub sel_rect: Option<[f64; 4]>,
    /// The chrome scale follows today's interface-scale policy ([`interface_scale`]) on
    /// every resize. Windowed and headless runs turn it on; unit tests that pin a scale
    /// leave it off.
    pub follow_interface_scale: bool,
    /// The saved View > Interface Scale choice in percent (0 / None = Automatic).
    pub scale_percent: Option<i64>,
    /// View > Show Unavailable (ui.py `_show_unavailable`, saved `show_unavailable`).
    pub show_unavailable: bool,
    /// The last window size the interface scale was applied for.
    scale_window: (u32, u32),
    /// Viewport title widths as the painter measured them (title chip geometry).
    pub title_widths: std::collections::BTreeMap<String, f64>,
}

/// The [`HostUi::title_widths`] key of a pane title (measured at TITLE_FONT, logical
/// px), apart from the tab labels measured at FONT_PX.
fn title_key(name: &str) -> String {
    format!("title:{name}")
}

/// A pane title's glyph-extent height at scale `s` (today's `blf.dimensions` height):
/// the cap height, plus the descender if any letter has one.
pub fn title_text_h(label: &str, s: f64) -> f64 {
    use narwhal_host_chrome::metrics as m;
    let descends = label.chars().any(|c| "gjpqy,;".contains(c));
    m::TITLE_FONT * s * (m::CAP_HEIGHT + if descends { m::DESCENDER } else { 0.0 })
}

/// Environment override of the interface scale, read like today's app.
pub const UI_SCALE_ENV: &str = "NARWHAL3D_UI_SCALE";

/// MEASURED narwhal3d/ui.py `interface_scale_for_window`: `$NARWHAL3D_UI_SCALE` (clamped
/// to 0.6..=2.5) if it parses, else the saved percent, else Automatic -- 1.0 at a
/// 1920 x 1048 window, following the window's PHYSICAL size (today's app sets Blender's
/// effective scale, DPI included, to this value, so the OS scale factor does not
/// multiply it).
pub fn interface_scale(env: Option<&str>, percent: Option<i64>, w: u32, h: u32) -> f64 {
    use narwhal_ui_core::theme;
    if let Some(v) = env
        .and_then(|e| e.trim().parse::<f64>().ok())
        .and_then(theme::clamp_env_scale)
    {
        return v;
    }
    theme::chosen_scale(percent.unwrap_or(0), true, w as f64, h as f64)
}

/// MEASURED today's status-pane tooltip text (Blender's default for the header buttons).
pub const STATUS_TIP: &str = "Narwhal 3D status bar pane.";

/// Horizontal chip extent `[x0, x1)` of each status cell at scale `s`, the way today's
/// Blender row lays them out (DERIVED from Blender's `row(align=False)` and MEASURED on
/// a scale-1.3 capture of today's app, status_popups run0: CPlane 5..68, Default
/// 526..652, Gumball ..1245, Tolerance from 1840). Blender places widgets at integer
/// x with integer widths (uiDefBut takes `short` sizes, so `ui_units_x * UI_UNIT_X`
/// truncates, in float) STATUS_CELL_GAP apart, the first one px past STATUS_PAD_X; the chip fills
/// its cell. Summing the fractional widths drifted the Tolerance chip 4 px right.
pub fn status_chip_spans(cells: &[Value], s: f64) -> Vec<(f64, f64)> {
    use narwhal_host_chrome::metrics as m;
    let mut x = (m::STATUS_PAD_X * s).round() + 1.0;
    let gap = (m::STATUS_CELL_GAP * s).round();
    cells
        .iter()
        .map(|cell| {
            // Blender keeps `ui_units_x` as a C float and multiplies in float before
            // truncating: SmartTrack's 4.2 units are 104 px at 1.3, not 105 (MEASURED).
            let units = cell["ui_units_x"].as_f64().unwrap_or(1.0) as f32;
            let w = f64::from((units * m::blender_unit(s) as f32).floor());
            let span = (x, x + w);
            x += w + gap;
            span
        })
        .collect()
}

/// Today's status bar (MEASURED: Blender `STATUSBAR_HT_header` widgets themed by
/// ui_core `blender_theme_json`): operator panes are `wcol_tool` chips -- BAR_CHIP fill,
/// BAR_BORDER outline, ACCENT when depressed, centred text -- menus are borderless
/// pulldowns with a down arrow, readouts are plain labels; an inactive pane draws at
/// half alpha. Lengths are logical px times `s`, the band is `h` tall at the bottom.
pub fn draw_status_chips(
    l: &mut DrawList,
    cells: &[Value],
    w: f64,
    h: f64,
    s: f64,
    measure: &mut dyn FnMut(&str, f64) -> f64,
) -> Result<(), DrawListError> {
    use narwhal_host_chrome::metrics as m;
    l.rect([0.0, 0.0, w, h], token("STATUS_BG"))?;
    let font = m::STATUS_FONT * s;
    let top = h - m::STATUS_CHIP_TOP * s;
    let bottom = top - (m::STATUS_CHIP_SCALE_Y * m::blender_unit(s)).floor();
    let base = bottom + (top - bottom - font * 0.72) / 2.0;
    for (cell, (x0, x1)) in cells.iter().zip(status_chip_spans(cells, s)) {
        let alpha = if cell["active"].as_bool().unwrap_or(true) {
            1.0
        } else {
            m::STATUS_INACTIVE_ALPHA
        };
        // Blender fades an inactive widget to `alpha` over the bar: mixed opaque here so
        // the outline and fill do not stack (MEASURED #3d4c5e = BAR_CHIP half over STATUS_BG).
        let bg = token("STATUS_BG");
        let fade = |c: [f64; 4]| {
            let k = |i: usize| c[i] * alpha + bg[i] * (1.0 - alpha);
            [k(0), k(1), k(2), 1.0]
        };
        let text = cell["text"].as_str().unwrap_or("");
        let widget = cell["widget"].as_str().unwrap_or("label");
        let depress = cell["depress"].as_bool().unwrap_or(false);
        let clip = cell["clip"].as_bool().unwrap_or(false);
        if clip {
            l.clip_push(x0 as i32, 0, (x1 - x0) as i32, h as i32)?;
        }
        let ink = if depress {
            token("BAR_TEXT_STRONG")
        } else {
            token("BAR_TEXT")
        };
        match widget {
            "operator" => {
                l.rect(
                    [x0 + s, bottom - s, x1 - s, bottom],
                    [0.0, 0.0, 0.0, m::STATUS_EMBOSS_ALPHA * alpha],
                )?;
                let fill = if depress {
                    token("ACCENT")
                } else {
                    token("BAR_CHIP")
                };
                // A hovered toggle lightens toward its text colour (OURS amount, the
                // Blender widget hover the old app's status buttons had).
                let fill = if cell["hover"].as_bool().unwrap_or(false) {
                    let t = token("BAR_TEXT");
                    let k = |i: usize| fill[i] * 0.82 + t[i] * 0.18;
                    [k(0), k(1), k(2), 1.0]
                } else {
                    fill
                };
                narwhal_host_chrome::round_rect(
                    l,
                    [x0, bottom, x1, top],
                    m::STATUS_CHIP_RADIUS * s,
                    fade(fill),
                    Some(fade(token("BAR_BORDER"))),
                )?;
                let tw = measure(text, font);
                let tx = ((x0 + x1 - tw) / 2.0).max(x0 + m::STATUS_TEXT_PAD * s);
                l.text(tx, base, font, 0, fade(ink), text.as_bytes())?;
            }
            "menu" => {
                // MEASURED today (status_popups pair): while its pulldown is open the
                // pane is a pressed chip -- ACCENT filling the cell, strong text.
                let open = cell["open"].as_bool().unwrap_or(false);
                let ink = if open {
                    narwhal_host_chrome::round_rect(
                        l,
                        [x0, bottom, x1, top],
                        m::STATUS_CHIP_RADIUS * s,
                        token("ACCENT"),
                        None,
                    )?;
                    token("BAR_TEXT_STRONG")
                } else {
                    ink
                };
                // The cell text ends in "  \u{25be}"; the bundled font has no such glyph,
                // so the arrow is drawn (the two spaces stay as the gap).
                let text = text.trim_end_matches('\u{25be}');
                let half = m::STATUS_ARROW_HALF * s;
                // MEASURED today (fresh-eyes #11 pair): Blender centres the pulldown's
                // text and arrow in the cell (Units text at x 329, Tolerance at 1507).
                let tw = measure(text, font);
                let tx = ((x0 + x1 - tw - 2.0 * half) / 2.0).max(x0 + m::STATUS_TEXT_PAD * s);
                l.text(tx, base, font, 0, fade(ink), text.as_bytes())?;
                let ax = tx + tw;
                let cy = (top + bottom) / 2.0;
                l.tris(
                    &[
                        ax,
                        cy + half * 0.5,
                        ax + 2.0 * half,
                        cy + half * 0.5,
                        ax + half,
                        cy - half * 0.6,
                    ]
                    .map(|v| v as f32),
                    fade(ink),
                )?;
            }
            _ => {
                let tx = x0 + m::STATUS_TEXT_PAD * s;
                l.text(tx, base, font, 0, fade(ink), text.as_bytes())?;
            }
        }
        if clip {
            l.clip_pop()?;
        }
    }
    Ok(())
}

impl Default for HostUi {
    fn default() -> Self {
        Self::new()
    }
}

/// One clickable part of the Patch/BlendSrf pop-out tool window (OURS, in
/// the style of a floating tool palette: a modeless floating window that pops
/// out while Patch or BlendSrf runs, stays open while picking edges in the
/// viewport, and drives the same sticky options as the command line).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatchToolAct {
    /// The title bar (drag to move; clicks elsewhere on it do nothing).
    Title,
    /// The title bar's close button: hides the window, command keeps running.
    Close,
    Method,
    Continuity,
    ContinuityA,
    ContinuityB,
    BulgeAMinus,
    /// The BulgeA value box (click = step up, like the + button).
    BulgeAValue,
    BulgeAPlus,
    BulgeBMinus,
    /// The BulgeB value box (click = step up, like the + button).
    BulgeBValue,
    BulgeBPlus,
    SpansUMinus,
    /// The USpans value box (click = step up, like the + button).
    SpansUValue,
    SpansUPlus,
    SpansVMinus,
    /// The VSpans value box (click = step up, like the + button).
    SpansVValue,
    SpansVPlus,
    DegreeMinus,
    /// The Degree value box (click = step up, like the + button).
    DegreeValue,
    DegreePlus,
    /// The status line (how many edges/objects are picked); not a button.
    Status,
    Build,
    Cancel,
}

/// The tool window's labels, synced by the App from the Patch sticky state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PatchToolView {
    /// "BlendSrf" or "Patch".
    pub title: String,
    pub method: String,
    pub continuity: String,
    pub cont_a: String,
    pub cont_b: String,
    pub bulge_a: String,
    pub bulge_b: String,
    pub spans_u: String,
    pub spans_v: String,
    pub degree: String,
    /// e.g. "Edges picked: 2".
    pub status: String,
}

/// The tool window width at scale 1 (ALL rows share it).
pub const PATCH_TOOL_W: f64 = 300.0;
/// A solved-but-not-built patch surface for the live tool-window
/// preview: the CV grid the solver produced for the current picks.
#[derive(Clone, Debug)]
pub struct PatchPreview {
    /// Achieved values of the preview solve (gap, angle, curvature, ...),
    /// shown in the tool window status before the user builds.
    pub report: [f64; 9],
    pub cvs: Vec<[f64; 3]>,
    pub nu: usize,
    pub nv: usize,
    pub knots_u: Vec<f64>,
    pub knots_v: Vec<f64>,
    pub degree: (usize, usize),
}

fn patch_tool_metrics(s: f64) -> (f64, f64, f64, f64, f64, f64) {
    // (pad, title_h, row_h, status_h, btn_h, gap), all at scale `s`.
    (8.0 * s, 26.0 * s, 24.0 * s, 20.0 * s, 28.0 * s, 4.0 * s)
}

/// The tool window height at scale `s`: title + 9 option/stepper rows +
/// status + buttons, with gaps and inner padding (mirrors the layout).
pub fn patch_tool_height(s: f64) -> f64 {
    let (pad, title, row, status, btn, gap) = patch_tool_metrics(s);
    // Title + 9 rows + status + buttons, a gap after each block (11 total,
    // mirroring patch_tool_rows), plus bottom padding.
    title + 9.0 * row + status + btn + 11.0 * gap + pad
}

/// The hit rows of the tool window at `rect` `[x, y, w, h]` (WINDOW
/// coordinates, y down) and interface scale `s`, top to bottom. Pure.
pub fn patch_tool_rows(rect: [f64; 4], s: f64) -> Vec<([f64; 4], PatchToolAct)> {
    let (pad, title_h, row_h, status_h, btn_h, gap) = patch_tool_metrics(s);
    let (x, y, w) = (rect[0], rect[1], rect[2]);
    let inner_w = (w - 2.0 * pad).max(0.0);
    let mut rows: Vec<([f64; 4], PatchToolAct)> = Vec::new();
    let mut cy = y;
    rows.push(([x, cy, w, title_h], PatchToolAct::Title));
    rows.push(([x + w - title_h, cy, title_h, title_h], PatchToolAct::Close));
    cy += title_h + gap;
    for act in [
        PatchToolAct::Method,
        PatchToolAct::Continuity,
        PatchToolAct::ContinuityA,
        PatchToolAct::ContinuityB,
    ] {
        rows.push(([x + pad, cy, inner_w, row_h], act));
        cy += row_h + gap;
    }
    // Bulge rows: [-] [value] [+] steppers.
    let btn_w = 28.0 * s;
    for (minus, value, plus) in [
        (
            PatchToolAct::BulgeAMinus,
            PatchToolAct::BulgeAValue,
            PatchToolAct::BulgeAPlus,
        ),
        (
            PatchToolAct::BulgeBMinus,
            PatchToolAct::BulgeBValue,
            PatchToolAct::BulgeBPlus,
        ),
    ] {
        rows.push(([x + pad, cy, btn_w, row_h], minus));
        rows.push((
            [
                x + pad + btn_w + gap,
                cy,
                (inner_w - 2.0 * btn_w - 2.0 * gap).max(0.0),
                row_h,
            ],
            value,
        ));
        rows.push(([x + w - pad - btn_w, cy, btn_w, row_h], plus));
        cy += row_h + gap;
    }
    // Spans/Degree stepper rows: [-] [value] [+] (value click = step up).
    for (minus, value, plus) in [
        (
            PatchToolAct::SpansUMinus,
            PatchToolAct::SpansUValue,
            PatchToolAct::SpansUPlus,
        ),
        (
            PatchToolAct::SpansVMinus,
            PatchToolAct::SpansVValue,
            PatchToolAct::SpansVPlus,
        ),
        (
            PatchToolAct::DegreeMinus,
            PatchToolAct::DegreeValue,
            PatchToolAct::DegreePlus,
        ),
    ] {
        rows.push(([x + pad, cy, btn_w, row_h], minus));
        rows.push((
            [
                x + pad + btn_w + gap,
                cy,
                (inner_w - 2.0 * btn_w - 2.0 * gap).max(0.0),
                row_h,
            ],
            value,
        ));
        rows.push(([x + w - pad - btn_w, cy, btn_w, row_h], plus));
        cy += row_h + gap;
    }
    rows.push(([x + pad, cy, inner_w, status_h], PatchToolAct::Status));
    cy += status_h + gap;
    let half = (inner_w - gap).max(0.0) / 2.0;
    rows.push(([x + pad, cy, half, btn_h], PatchToolAct::Build));
    rows.push((
        [x + pad + half + gap, cy, half, btn_h],
        PatchToolAct::Cancel,
    ));
    rows
}

/// Where the tool window first appears in a `win_w` x `win_h` window (right
/// side, below the menu band), clamped inside the window when its size is
/// known. Pure.
pub fn patch_tool_default_rect(win_w: f64, win_h: f64, s: f64) -> [f64; 4] {
    let w = PATCH_TOOL_W * s;
    let h = patch_tool_height(s);
    let mut x = win_w - w - 12.0 * s;
    let mut y = 48.0 * s + 12.0;
    if win_w > 0.0 {
        x = x.clamp(0.0, (win_w - w).max(0.0));
    }
    if win_h > 0.0 {
        y = y.clamp(0.0, (win_h - h).max(0.0));
    }
    [x.max(0.0), y.max(0.0), w, h]
}

impl HostUi {
    /// The prompt-bar text: the running command's prompt; else, while a host session
    /// waits, its newest prompt-shaped history line since it began; else "Command:".
    pub fn shown_prompt(&self) -> String {
        if let Some(p) = &self.prompt {
            return p.clone();
        }
        self.session_line_prompt()
            .map_or_else(|| PROMPT.to_string(), |(_, p)| p)
    }

    pub fn new() -> Self {
        let mut state = statusbar::screenshot_state()
            .as_object()
            .cloned()
            .unwrap_or_default();
        // Today's start state (MEASURED fresh captures of the Blender host): Auto CPlane
        // is off and aligned to CPlane, and the info pane reads "Info".
        state.insert(
            "auto_cplane".into(),
            serde_json::json!({"on": false, "alignment": "CPlane"}),
        );
        state.insert("info".into(), serde_json::json!("Info"));
        Self {
            skipped_items: 0,
            skip_logged: false,
            ime_caret: None,
            view_gizmo_enabled: true,
            view_gizmo_all_panes: false,
            view_gizmos: Vec::new(),
            cmd: CommandLine::new(),
            prompt: None,
            session_from: None,
            completions: Vec::new(),
            completions_hidden: false,
            highlight: 0,
            marks: Marks::default(),
            state,
            unimplemented: statusbar::STATUSBAR_UNIMPLEMENTED
                .iter()
                .filter(|s| **s != "planar")
                .map(|s| s.to_string())
                .collect(),
            layout: None,
            chrome: None,
            fullscreen_band: None,
            chrome_state: ChromeState {
                theme: theme(),
                ..ChromeState::default()
            },
            review: None,
            pending_images: Vec::new(),
            failed_images: Default::default(),
            status_tip: None,
            status_tip_dismissed: None,
            hover_menu_pane: None,
            hover_title_arrow: None,
            hover_pane_control: None,
            hover_option: None,
            hover_status_pane: None,
            prompt_from_history: false,
            prompt_line: None,
            hover_view_tab: None,
            active_modes: Vec::new(),
            pressed_option: None,
            osnap_popup: None,
            choose_popup: None,
            choose_scroll: ([f64::NAN; 2], 0.0),
            choose_min_w: None,
            choose_menu: None,
            menu_tip: None,
            menu_tip_since: None,
            win_h: 0.0,
            prop_popup: None,
            title_widths: Default::default(),
            dialog: None,
            patch_tool_view: None,
            patch_tool_rect: None,
            patch_tool_drag: None,
            patch_preview: None,
            patch_preview_key: None,
            sel_rect: None,
            follow_interface_scale: false,
            scale_percent: None,
            show_unavailable: true,
            scale_window: (1920, 1048),
        }
    }

    /// Applies [`interface_scale`] for a `width` x `height` window when the policy is on.
    pub fn apply_interface_scale(&mut self, width: u32, height: u32) {
        self.win_h = height as f64;
        self.scale_window = (width, height);
        self.sync_view_prefs();
        if self.follow_interface_scale {
            let env = std::env::var(UI_SCALE_ENV).ok();
            self.chrome_state.scale =
                interface_scale(env.as_deref(), self.scale_percent, width, height);
        }
    }

    /// The open choose popup's visible frame `[x, y, w, h]`, its row rects scrolled
    /// into place, and the scroll offset.
    pub fn choose_layout(&self) -> Option<([f64; 4], Vec<[f64; 4]>, f64)> {
        let (at, rows) = self.choose_popup.as_ref()?;
        let s = self.chrome_state.scale;
        let min_w = self.choose_min_w.filter(|(a, _)| a == at).map(|(_, w)| w);
        let look = self.menu_look();
        let pad = look.map_or(0.0, |_| MENU_PAD * s);
        let full = choose_rows_m(*at, rows, s, min_w, look);
        let view_h = if self.win_h > 0.0 {
            choose_view_h_m(rows, self.win_h, s, look)
        } else {
            full.last().map_or(0.0, |q| q[1] + q[3] + pad - at[1])
        };
        let total = full.last().map_or(0.0, |q| q[1] + q[3] + pad - at[1]);
        let off = if self.choose_scroll.0 == *at {
            self.choose_scroll.1.clamp(0.0, (total - view_h).max(0.0))
        } else {
            0.0
        };
        let w = full.first().map_or(0.0, |q| q[2]);
        let boxes = full
            .iter()
            .map(|q| [q[0], q[1] - off, q[2], q[3]])
            .collect();
        Some(([at[0], at[1], w, view_h], boxes, off))
    }

    /// The open choose popup's Blender-menu look (None: the plain popup).
    pub fn menu_look(&self) -> Option<&MenuLook> {
        let (at, _) = self.choose_popup.as_ref()?;
        self.choose_menu
            .as_ref()
            .filter(|(a, _)| a == at)
            .map(|(_, m)| m)
    }

    /// Scrolls the open choose popup by `notches` wheel notches (positive: up) when
    /// window pixel `x, y` is over it and it scrolls; true if it consumed the wheel.
    pub fn choose_wheel(&mut self, x: f64, y: f64, notches: f64) -> bool {
        let Some((f, boxes, off)) = self.choose_layout() else {
            return false;
        };
        if !(x >= f[0] && x < f[0] + f[2] && y >= f[1] && y < f[1] + f[3]) {
            return false;
        }
        let at = [f[0], f[1]];
        let step = layer_popup::MENU_ROW_H * self.chrome_state.scale;
        let total = boxes.last().map_or(0.0, |q| q[1] + q[3] + off - at[1]);
        let max = (total - f[3]).max(0.0);
        self.choose_scroll = (at, (off - notches * step).clamp(0.0, max));
        true
    }

    /// Re-applies the interface scale for the last window size (after a View >
    /// Interface Scale choice).
    pub fn reapply_interface_scale(&mut self) {
        let (w, h) = self.scale_window;
        self.apply_interface_scale(w, h);
    }

    /// Hands the View preferences (theme, scale choice, Show Unavailable) to the chrome
    /// so its menus check the chosen rows and hide unavailable items.
    pub fn sync_view_prefs(&mut self) {
        let (w, h) = self.scale_window;
        let auto = (narwhal_ui_core::theme::chosen_scale(0, true, w as f64, h as f64) * 100.0)
            .round() as i64;
        let t = theme();
        self.chrome_state.theme = t;
        let (pct, show) = (self.scale_percent.unwrap_or(0), self.show_unavailable);
        if let Some(c) = self.chrome.as_mut() {
            c.set_view_prefs(t, pct, auto, show);
        }
    }

    /// The row of the open "Choose object" menu under window pixel (x, y).
    pub fn choose_row_at(&self, x: f64, y: f64) -> Option<usize> {
        let (_, rows) = self.choose_popup.as_ref()?;
        let (f, boxes, _) = self.choose_layout()?;
        if !(y >= f[1] && y < f[1] + f[3]) {
            return None;
        }
        boxes
            .iter()
            .position(|r| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3])
            .filter(|&k| {
                rows[k] != POPUP_SEPARATOR
                    && !rows[k].starts_with(POPUP_GREYED)
                    && !rows[k].starts_with(POPUP_HEADER)
            })
    }

    /// Turns the chrome on; `registered` are the command keys the host can run.
    pub fn enable_chrome(&mut self, registered: &BTreeSet<String>) -> Result<(), String> {
        self.chrome = Some(Box::new(Chrome::new(registered)?));
        self.sync_view_prefs();
        Ok(())
    }

    /// Band geometry for a `width` x `height` frame. With the chrome these are
    /// `Chrome::regions` (MEASURED design.py: console 65 + 2 x 5 px, status 37 px);
    /// without it, the bare band below the viewport.
    pub fn bands(&self, width: u32, height: u32) -> Bands {
        let (w, h) = (width as f64, height as f64);
        if self.chrome.is_some() {
            let r = Chrome::regions_state(width, height, &self.chrome_state);
            let v = r.viewport;
            // Today's panes stand PANE_GAP from the side panels and PANE_GAP_BOTTOM
            // above the status bar (MEASURED, see `viewchrome::PANE_GAP`).
            use crate::viewchrome::{PANE_GAP as G, PANE_GAP_BOTTOM as GB, PANE_GAP_RIGHT as GR};
            return Bands {
                status_h: r.status[3] - r.status[1],
                console: r.console,
                viewport: [
                    v[0] + G,
                    h - v[3],
                    (v[2] - v[0] - G - GR).max(1.0),
                    (v[3] - v[1] - GB).max(1.0),
                ],
            };
        }
        if self.fullscreen_band == Some(false) {
            // Fullscreen (#1865): no band; the console lies below the window.
            return Bands {
                status_h: 0.0,
                console: [0.0, -(COMMAND_H as f64), w, 0.0],
                viewport: [0.0, 0.0, w, h],
            };
        }
        let s = STATUS_H as f64;
        Bands {
            status_h: s,
            console: [0.0, s, w, s + COMMAND_H as f64],
            viewport: [0.0, 0.0, w, viewport_height(height) as f64],
        }
    }

    /// The id of the status-bar pane at frame pixel (x, y) ("gumball", "osnap", ...).
    pub fn status_pane_at(&self, x: f64, y: f64, width: u32, height: u32) -> Option<String> {
        let ly = height as f64 - y;
        if !(0.0..self.bands(width, height).status_h).contains(&ly) {
            return None;
        }
        let cells = self.cells();
        let spans = if self.chrome.is_some() {
            status_chip_spans(
                &cells,
                narwhal_host_chrome::bar_scale(self.chrome_state.scale),
            )
        } else {
            golden::statusbar_spans(&cells)
        };
        cells
            .iter()
            .zip(spans)
            .find(|(_, (a, b))| (*a..*b).contains(&x))
            .and_then(|(c, _)| c["id"].as_str().map(str::to_string))
    }

    /// The chip span `(x0, x1)` of the status pane under window x `x` (None off a pane).
    pub fn status_pane_span(&self, x: f64) -> Option<(f64, f64)> {
        let cells = self.cells();
        let spans = if self.chrome.is_some() {
            status_chip_spans(
                &cells,
                narwhal_host_chrome::bar_scale(self.chrome_state.scale),
            )
        } else {
            golden::statusbar_spans(&cells)
        };
        spans.into_iter().find(|(a, b)| (*a..*b).contains(&x))
    }

    /// Where a status-bar menu of `rows` opens when the pane under window x `x` is
    /// clicked: UPWARD, its bottom edge on the chip's top outline row and its left edge
    /// on the chip's left outline, then kept inside the window with choose_fit's 4 px
    /// margin. MEASURED today at 2560x1348 / 1.3 (Blender pulldowns in the bottom bar
    /// open up): Units frame x 390, bottom border row 1312 (chip outline 390, top 1312);
    /// Tolerance frame x 1840, bottom row 1312. Off a pane the pointer x is the left edge.
    /// `min_w`: the popup's minimum width (see [`choose_rows_w`]; None: standard).
    pub fn status_popup_at(
        &self,
        x: f64,
        rows: &[String],
        width: u32,
        height: u32,
        min_w: Option<f64>,
    ) -> [f64; 2] {
        self.status_popup_at_m(x, rows, width, height, min_w, None)
    }

    /// [`Self::status_popup_at`] for a pulldown drawn as a Blender menu.
    pub fn status_popup_at_m(
        &self,
        x: f64,
        rows: &[String],
        width: u32,
        height: u32,
        min_w: Option<f64>,
        look: Option<&MenuLook>,
    ) -> [f64; 2] {
        let s = self.chrome_state.scale;
        let status_top = height as f64 - self.bands(width, height).status_h;
        let chip_s = if self.chrome.is_some() {
            narwhal_host_chrome::bar_scale(s)
        } else {
            1.0
        };
        let bottom =
            (status_top + narwhal_host_chrome::metrics::STATUS_CHIP_TOP * chip_s).floor() + 1.0;
        let h = choose_view_h_m(rows, height as f64, s, look);
        let left = self.status_pane_span(x).map_or(x, |(a, _)| a);
        let w = choose_rows_m([0.0, 0.0], rows, s, min_w, look)
            .first()
            .map_or(0.0, |q| q[2]);
        let m = 4.0;
        [
            left.min(width as f64 - m - w).max(m),
            (bottom - h).min(height as f64 - m - h).max(m),
        ]
    }

    /// A status-bar BUTTON pane (an operator chip, not a pulldown or a readout) is at
    /// window pixel `x, y`: MEASURED today (edge hunt hover_tips 01/02 vs 03), those
    /// show Blender's tooltip, the Units pulldown does not.
    pub fn status_button_at(&self, x: f64, y: f64, width: u32, height: u32) -> bool {
        let Some(id) = self.status_pane_at(x, y, width, height) else {
            return false;
        };
        self.cells()
            .iter()
            .find(|c| c["id"].as_str() == Some(id.as_str()))
            .is_some_and(|c| c["widget"].as_str() == Some("operator"))
    }

    /// The current layer's name for the Layer pane's click message (None: no layers).
    fn current_layer_name(&self) -> Option<String> {
        let id = self.chrome_state.current_layer?;
        self.chrome_state
            .layers
            .iter()
            .find(|l| l.id == id)
            .map(|l| l.name.clone())
    }

    /// The coordinate readout is in World coordinates (status CPlane pane toggled).
    pub fn readout_world(&self) -> bool {
        self.state.get("cplane").and_then(Value::as_str) == Some("World")
    }

    pub fn flag(&self, key: &str) -> bool {
        match self.state.get(key) {
            Some(Value::Bool(b)) => *b,
            Some(Value::Object(o)) => o.get("on").and_then(Value::as_bool).unwrap_or(false),
            _ => false,
        }
    }

    pub fn toggle(&mut self, key: &str) {
        let on = !self.flag(key);
        match self.state.get_mut(key) {
            Some(Value::Object(o)) => {
                o.insert("on".into(), Value::Bool(on));
            }
            _ => {
                self.state.insert(key.into(), Value::Bool(on));
            }
        }
    }

    pub fn set_units(&mut self, units: u32) {
        let label = narwhal_host_chrome::panels::dialog::unit_name(units)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Unit system {units}"));
        self.state.insert("units".into(), label.into());
    }

    /// The status bar's Layer pane: the current layer's name.
    pub fn set_layer_name(&mut self, name: &str) {
        self.state.insert("layer".into(), name.into());
    }

    /// The status bar's Layer pane text.
    pub fn layer_pane(&self) -> Option<&str> {
        self.state.get("layer").and_then(Value::as_str)
    }

    /// MEASURED ui.py `_statusbar_state`: the pane reads "Absolute Tolerance: <.6g>".
    pub fn set_tolerance(&mut self, tol: f64) {
        if let Ok(f) = statusbar::format_tolerance_readout(tol) {
            self.state.insert("tolerance".into(), f["readout"].clone());
        }
    }

    pub fn coordinates(&self) -> Option<[f64; 3]> {
        statusbar::parse_coords(self.state.get("coordinates"))
            .ok()
            .flatten()
            .map(|(x, y, z)| [x, y, z])
    }

    /// The status bar readout (`None`: the cursor is not over the construction plane).
    pub fn set_coordinates(&mut self, p: Option<[f64; 3]>) {
        let v = p.map_or(Value::Null, |p| json!([p[0] + 0.0, p[1] + 0.0, p[2] + 0.0]));
        self.state.insert("coordinates".into(), v);
    }

    /// A key press while the command line has focus (it always does in this host).
    pub fn key(&mut self, key: Key, mods: u32, text: &str) -> Action {
        // Up/Down move the completion highlight while the popup is open (ui.py UP/DOWN).
        if !self.cmd.recalling()
            && !self.completions.is_empty()
            && matches!(key, Key::Up | Key::Down)
            && mods == 0
        {
            // The chrome's list drops downward, so Down walks down it, stepping over
            // the divider and stopping at the drawn ends (ui.py UP/DOWN through the
            // snapshot's `step`); the bare band's list rises, so Up walks up it.
            let down = if self.chrome.is_some() { 1 } else { -1 };
            let delta = if key == Key::Down { down } else { -down };
            let drawn = self.layout.as_ref().and_then(|l| l.popup.as_ref());
            self.highlight = match drawn {
                Some(p) if p.visible_rows > 0 => {
                    p.step(self.highlight as i64, delta).max(0) as usize
                }
                _ => {
                    let n = self.completions.len() as i64;
                    (self.highlight as i64 + delta).clamp(0, n - 1) as usize
                }
            };
            return Action::Redraw;
        }
        match self.cmd.key(key, mods, text) {
            Outcome::NotConsumed => Action::None,
            Outcome::Edited => Action::Redraw,
            Outcome::Run(line) => Action::Run(line),
            Outcome::Cancel => Action::Cancel,
            Outcome::Tab => Action::Tab,
            Outcome::Clipboard(t) => Action::Clipboard(t),
            Outcome::Paste => Action::Paste,
            Outcome::Undo => Action::Undo,
            Outcome::Redo => Action::Redo,
        }
    }

    /// Whether `(x, y)` (window pixels, y down) is on a row of the completion list as
    /// last drawn: a click there runs that command.
    pub fn completion_row_at(&self, x: f64, y: f64, height: u32) -> bool {
        let popup_y = if self.chrome.is_some() {
            height as f64 - y
        } else {
            y
        };
        self.layout
            .as_ref()
            .filter(|l| l.height == height)
            .and_then(|l| l.popup.as_ref())
            .is_some_and(|p| p.hit(x, popup_y).kind == completion::HIT_ROW)
    }

    /// The completion list as last drawn (what clicks and arrow keys act on).
    pub fn completion_popup(&self) -> Option<&completion::CompletionSnapshot> {
        self.layout.as_ref()?.popup.as_ref()
    }

    /// The highlighted completion, if the popup is open (never the divider).
    pub fn selected_completion(&self) -> Option<&str> {
        self.completions
            .get(self.highlight)
            .map(String::as_str)
            .filter(|n| !n.is_empty())
    }

    /// The top row of panes as today's `_completion_overlay_geometry` reads it, in
    /// list coordinates (y up): `(left, top, height)` -- the leftmost x and the top
    /// edge of the panes whose top is the viewport area's top, and the shortest of
    /// their heights. `None` with no panes.
    fn completion_pane_area(&self, h: f64) -> Option<(f64, f64, f64)> {
        let panes: Vec<[f64; 4]> = self
            .marks
            .views
            .iter()
            .map(|(r, _)| *r)
            .filter(|r| r[2] > 4.0 && r[3] > 4.0)
            .collect();
        let ceiling = panes.iter().map(|r| r[1]).fold(f64::INFINITY, f64::min);
        let row: Vec<&[f64; 4]> = panes
            .iter()
            .filter(|r| (r[1] - ceiling).abs() <= 2.0)
            .collect();
        if row.is_empty() {
            return None;
        }
        let x0 = row.iter().map(|r| r[0]).fold(f64::INFINITY, f64::min);
        let usable = row.iter().map(|r| r[3]).fold(f64::INFINITY, f64::min);
        Some((x0, h - ceiling, usable))
    }

    pub(crate) fn cells(&self) -> Vec<Value> {
        // MEASURED design.COORDINATE_SLOT_W in the chrome; the bare band keeps the golden 200.
        let coords = if self.chrome.is_some() {
            narwhal_host_chrome::metrics::COORDINATE_SLOT_W
        } else {
            200.0
        };
        let mut cells = statusbar::layout_cells(
            &self.state,
            coords,
            statusbar::STATUSBAR_UNITS_PER_CHAR,
            &self.unimplemented,
        )
        .unwrap_or_default();
        // MEASURED today: the pane whose pulldown is open draws pressed (ACCENT), and
        // so does a hovered pulldown while no popup is open (run7 hover_tips 03).
        let hovered = self
            .hover_menu_pane
            .as_deref()
            .filter(|_| self.choose_popup.is_none() && self.menu_look().is_none());
        if let Some(pane) = self.menu_look().and_then(|m| m.pane.as_deref()).or(hovered) {
            for c in &mut cells {
                if c["id"].as_str() == Some(pane) {
                    c["open"] = Value::Bool(true);
                }
            }
        }
        if let Some(pane) = self.hover_status_pane.as_deref() {
            for c in &mut cells {
                if c["id"].as_str() == Some(pane) {
                    c["hover"] = Value::Bool(true);
                }
            }
        }
        cells
    }

    /// Hit-test the same command rows and glyph widths used by painting.
    pub fn command_pointer(&mut self, x: f64, y: f64, height: u32, extend: bool) -> bool {
        let Some(layout) = self.layout.as_ref().filter(|l| l.height == height) else {
            return false;
        };
        let ly = height as f64 - y;
        let y0 = self.bands(1, height).console[1];
        let hit = layout.cmd.hit(x, ly - y0);
        let kind = match hit.kind {
            cmdbar::HIT_HISTORY_ROW => cmdbar::ITEM_HISTORY_ROW,
            cmdbar::HIT_PROMPT_LINE => cmdbar::ITEM_PROMPT_LINE,
            _ => return false,
        };
        let Some(_item) =
            layout.cmd.items.iter().find(|i| {
                i.kind == kind && (kind != cmdbar::ITEM_HISTORY_ROW || i.index == hit.index)
            })
        else {
            return false;
        };
        let row = (kind == cmdbar::ITEM_HISTORY_ROW).then_some(hit.index as usize);
        let Some((_, origin, widths)) = layout.text_rows.iter().find(|(r, _, _)| *r == row) else {
            return false;
        };
        let col = widths
            .windows(2)
            .position(|w| x - origin < (w[0] + w[1]) / 2.0)
            .unwrap_or(widths.len().saturating_sub(1));
        self.cmd.pointer(row, col, extend);
        true
    }

    /// Left click at frame pixel (x, y) in a `height` px frame.
    /// The approval card and its Allow / Deny buttons, window rects `[x, y, w, h]`
    /// (OURS: centred near the top of the viewports).
    pub fn review_rects(&self, width: u32, height: u32) -> [[f64; 4]; 3] {
        let v = self.bands(width, height).viewport;
        // #1601: the card grows with the step-summary lines in the review text
        // (buttons stay anchored to the card's bottom edge below).
        let lines = self
            .review
            .as_deref()
            .map_or(1, |t| t.lines().count().max(1))
            .min(REVIEW_MAX_LINES);
        let h = CARD_H + (lines.saturating_sub(1) as f64) * REVIEW_LINE_H;
        let (w, h) = (CARD_W.min(v[2]), h);
        let (x, y) = (v[0] + (v[2] - w) / 2.0, v[1] + 40.0);
        let b = |k: f64| [x + w - k * (BUTTON_W + 10.0), y + h - 34.0, BUTTON_W, 24.0];
        [[x, y, w, h], b(2.0), b(1.0)]
    }

    /// Visible viewport `i`'s title chip, arrow and corner button (window pixels).
    pub fn view_chrome(&self, i: usize) -> Option<crate::viewchrome::PaneChrome> {
        let (r, name) = self.marks.views.get(i)?;
        // Today's pane title (MEASURED ui.py `_draw_pane_title` and fresh captures at
        // scale 1 and 1.3): TITLE_FONT at the interface scale, its chip as tall as the
        // label's glyph extent (`blf.dimensions`: the cap height, plus the descender
        // when the label has one -- "Front" 21 px, "Top" 24 px at scale 1) plus the
        // pads, laid out in Blender's region, which is the pane's outline grown by
        // TITLE_REGION_GROW px on every side.
        use narwhal_host_chrome::metrics as m;
        let s = self.chrome_state.scale;
        let w = self
            .title_widths
            .get(&title_key(name))
            .copied()
            .unwrap_or(name.chars().count() as f64 * 0.6 * m::TITLE_FONT)
            * s;
        let text_h = title_text_h(name, s);
        let g = crate::viewchrome::TITLE_REGION_GROW;
        let region = [r[0] - g, r[1] - g, r[2] + 2.0 * g, r[3] + 2.0 * g];
        let pc = crate::viewchrome::pane_chrome(region, w, text_h, self.marks.maximized, s);
        // OURS: a pane too small for its title beside its corner button, or not half
        // as tall again as the title, has no chrome (it would cover what little shows).
        use crate::viewchrome::{CORNER_INSET, CORNER_SIZE};
        let fits = r[2] >= pc.arrow[2] - r[0] + (CORNER_SIZE + 2.0 * CORNER_INSET) * s
            && r[3] >= 1.5 * (pc.chip[3] - r[1]);
        fits.then_some(pc)
    }

    /// The visible viewport whose chrome (title chip, title arrow, corner button) is at
    /// window pixel `x, y`, and which part.
    pub fn view_chrome_at(&self, x: f64, y: f64) -> Option<(usize, crate::viewchrome::Hit)> {
        (0..self.marks.views.len()).find_map(|i| Some((i, self.view_chrome(i)?.hit(x, y)?)))
    }

    /// The viewport tabs' window rects `[x0, y0, x1, y1]`, in `marks.tabs` order.
    pub fn view_tab_boxes(&self) -> Vec<[f64; 4]> {
        // OURS: no strip on a viewport area too short to show it and a view.
        let k = self.chrome_state.scale;
        if self.marks.tab_area[3] < 4.0 * crate::viewchrome::TAB_H * k {
            return Vec::new();
        }
        let widths: Vec<f64> = self
            .marks
            .tabs
            .iter()
            .map(|(l, _, _)| {
                self.title_widths
                    .get(l)
                    .copied()
                    .unwrap_or(l.chars().count() as f64 * 0.6 * FONT_PX)
                    * k
            })
            .collect();
        let add: Vec<bool> = self.marks.tabs.iter().map(|t| t.1.is_none()).collect();
        crate::viewchrome::tab_boxes(self.marks.tab_area, &widths, &add, k)
    }

    /// The viewport tab (index into `marks.tabs`) at window pixel `x, y` (half-open
    /// on the right, as today's `hit_tab`).
    pub fn view_tab_at(&self, x: f64, y: f64) -> Option<usize> {
        self.view_tab_boxes()
            .iter()
            .position(|r| r[0] <= x && x < r[2] && r[1] <= y && y <= r[3])
    }

    /// Window pixel `x, y` is on the viewport tab strip's row (on a tab or on the empty
    /// strip after the last one).
    pub fn in_view_tab_strip(&self, x: f64, y: f64) -> bool {
        let boxes = self.view_tab_boxes();
        let a = self.marks.tab_area;
        boxes
            .first()
            .is_some_and(|b| b[1] <= y && y <= b[3] && a[0] <= x && x < a[0] + a[2])
    }

    /// Visible viewport `i`'s top-right view controls (OURS #1617: magnifier,
    /// projection chip and its chevron), left of its corner button in the title
    /// strip. `None` when the pane has no title chrome or is too narrow for them
    /// beside its title -- the same geometry the controls are drawn and hit with.
    pub fn pane_controls(&self, i: usize) -> Option<crate::viewchrome::PaneControls> {
        let pc = self.view_chrome(i)?;
        let mut c =
            crate::viewchrome::pane_controls(pc.corner, pc.arrow[2], self.chrome_state.scale)?;
        c.chip_shown = self.marks.perspective_pane.get(i).copied().unwrap_or(false);
        Some(c)
    }

    /// The visible viewport whose pane controls are at window pixel `x, y`, and
    /// which control.
    pub fn pane_control_at(
        &self,
        x: f64,
        y: f64,
    ) -> Option<(usize, crate::viewchrome::ControlHit)> {
        (0..self.marks.views.len()).find_map(|i| Some((i, self.pane_controls(i)?.hit(x, y)?)))
    }

    /// The visible viewport (index into `marks.views`) whose title chip or arrow is at
    /// window pixel `x, y` (the same geometry the title is drawn with).
    pub fn view_title_at(&self, x: f64, y: f64) -> Option<usize> {
        match self.view_chrome_at(x, y)? {
            (i, crate::viewchrome::Hit::Chip | crate::viewchrome::Hit::Arrow) => Some(i),
            _ => None,
        }
    }

    /// How many console lines the history row may show (see `prompt_from_history`).
    fn history_shown(&self) -> u64 {
        let t = self.cmd.transcript();
        let n = t.len();
        // A host session that sets its question as the prompt (`post_ask`) also posts
        // it as the newest line: shown once, at the prompt.
        let asked = self.cmd.active && self.prompt.is_some() && t.last() == self.prompt.as_ref();
        (if asked || (self.prompt_from_history && self.prompt_line == Some(n.wrapping_sub(1))) {
            n.saturating_sub(1)
        } else {
            n
        }) as u64
    }

    /// The look of the prompt option `tok` (None: plain prompt text).
    fn option_look(&self, tok: Option<&str>) -> OptionLook {
        let Some(t) = tok else {
            return OptionLook::default();
        };
        let tokens: Vec<String> = self
            .prompt
            .as_deref()
            .map(prompt_segments)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(_, k)| k)
            .collect();
        let key = tokens
            .iter()
            .position(|k| k == t)
            .and_then(|i| option_keys(&tokens)[i]);
        OptionLook {
            hovered: self.hover_option.as_deref() == Some(t),
            pressed: self.pressed_option.as_deref() == Some(t),
            active: self.active_modes.iter().any(|m| m == t),
            key,
        }
    }

    /// The history rows the last frame drew (transcript indices), for tests.
    #[cfg(test)]
    pub fn layout_history_rows(&self) -> Vec<usize> {
        self.layout.as_ref().map_or(Vec::new(), |l| {
            l.cmd
                .items
                .iter()
                .filter(|i| i.kind == cmdbar::ITEM_HISTORY_ROW)
                .map(|i| i.index as usize)
                .collect()
        })
    }

    /// The option hit rects the last frame drew, left to right, for tests.
    #[cfg(test)]
    pub fn layout_option_rects(&self) -> Vec<[f64; 4]> {
        self.layout.as_ref().map_or(Vec::new(), |l| {
            l.cmd
                .items
                .iter()
                .filter(|i| i.kind == cmdbar::ITEM_OPTION_SEGMENT)
                .map(|i| i.unclipped_rect)
                .collect()
        })
    }

    /// A host session's question posted as the newest console line, while it runs.
    /// It is the newest question posted since the session started (`session_from`), so an
    /// info line the session posts after asking does not take the prompt away.
    fn session_line_prompt(&self) -> Option<(usize, String)> {
        let from = self.session_from.filter(|_| self.cmd.active)?;
        let t = self.cmd.transcript();
        (from.min(t.len().saturating_sub(1))..t.len())
            .rev()
            .find(|&k| prompt_shaped(&t[k]) || (!t[k].starts_with('>') && looks_like_prompt(&t[k])))
            .map(|k| (k, t[k].clone()))
    }

    /// The prompt option token under window pixel `x, y` in the last frame, if any.
    pub fn option_at(&self, x: f64, y: f64, width: u32, height: u32) -> Option<String> {
        // The app re-syncs its prompt on every move; a console-line prompt comes back
        // only at the next frame, so it counts here too.
        if self.prompt.is_none() && self.session_line_prompt().is_none() {
            return None;
        }
        let b = self.bands(width, height);
        let ly = height as f64 - y;
        let c = b.console;
        if !(ly >= c[1] && ly < c[3]) {
            return None;
        }
        let l = self.layout.as_ref().filter(|l| l.height == height)?;
        let h = l.cmd.hit(x, ly - c[1]);
        (h.kind == cmdbar::HIT_OPTION)
            .then(|| l.options.get(h.index as usize).cloned())
            .flatten()
    }

    pub fn click(&mut self, x: f64, y: f64, width: u32, height: u32) -> Click {
        if self.review.is_some() {
            let [card, allow, deny] = self.review_rects(width, height);
            let inside = |r: [f64; 4]| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3];
            if inside(allow) {
                return Click::Review(true);
            }
            if inside(deny) {
                return Click::Review(false);
            }
            if inside(card) {
                return Click::Band;
            }
        }
        if let Some((at, rows)) = self.prop_popup.take() {
            for k in 0..rows.len() {
                let r = layer_popup::menu_row(at, k);
                if x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3] {
                    return Click::Prop(k);
                }
            }
            return Click::Band;
        }
        if let Some((f, boxes, _)) = self.choose_layout() {
            self.choose_popup = None;
            let inside = y >= f[1] && y < f[1] + f[3];
            for (k, r) in boxes.into_iter().enumerate() {
                if inside && x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3] {
                    return Click::Choose(k);
                }
            }
            return Click::Band;
        }
        if let Some((at, rows)) = self.osnap_popup.take() {
            // Rows use the layer menu's row geometry (OURS); a click elsewhere closes it.
            for k in 0..rows.len() {
                let r = layer_popup::menu_row(at, k);
                if x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3] {
                    return Click::Osnap(k);
                }
            }
            return Click::Band;
        }
        let b = self.bands(width, height);
        let ly = height as f64 - y;
        let popup_y = if self.chrome.is_some() { ly } else { y };
        if let Some(l) = self.layout.as_ref().filter(|l| l.height == height) {
            if let Some(p) = &l.popup {
                let h = p.hit(x, popup_y);
                if h.kind == completion::HIT_ROW {
                    if let Some(name) = self.completions.get(h.index as usize) {
                        return Click::Completion(name.clone());
                    }
                }
                if h.kind != completion::HIT_OUTSIDE {
                    return Click::Band;
                }
            }
        }
        let v = b.viewport;
        if x >= v[0] && x < v[0] + v[2] && y >= v[1] && y < v[1] + v[3] {
            return Click::Viewport;
        }
        let c = b.console;
        if ly >= c[1] && ly < c[3] {
            if let Some(l) = self.layout.as_ref().filter(|l| l.height == height) {
                let h = l.cmd.hit(x, ly - c[1]);
                if h.kind == cmdbar::HIT_OPTION {
                    if let Some(t) = l.options.get(h.index as usize) {
                        return Click::Option(t.clone());
                    }
                }
            }
            return Click::Band;
        }
        let Some(id) = self.status_pane_at(x, y, width, height) else {
            return Click::Band;
        };
        // The host always has a viewport session and no separate Osnap panel, so the
        // Osnap pane toggles object snaps directly.
        if id == "planar" {
            self.toggle("planar");
            return Click::Band;
        }
        let layer = self.current_layer_name();
        let d = statusbar::decide_click(&id, true, true, layer.as_deref(), &self.unimplemented);
        let on_off = |on: bool| if on { "on" } else { "off" };
        // MEASURED ui.py `statusbar_click`: every toggle logs its new state.
        match d["action"].as_str().unwrap_or("none") {
            "toggle_grid_snap" => {
                self.toggle("grid_snap");
                let m = format!("Grid Snap {}", on_off(self.flag("grid_snap")));
                self.cmd.message(m);
            }
            "toggle_ortho" => {
                self.toggle("ortho");
                let m = format!("Ortho {}", on_off(self.flag("ortho")));
                self.cmd.message(m);
            }
            "toggle_gumball" => {
                self.toggle("gumball");
                let m = format!("Gumball is {}", on_off(self.flag("gumball")));
                self.cmd.message(m);
            }
            "toggle_osnap_disabled" => {
                // The "osnap" flag is the pane's lit state (Osnap enabled).
                self.toggle("osnap");
                let m = format!("Osnap is {}", on_off(self.flag("osnap")));
                self.cmd.message(m);
            }
            "toggle_cplane" => {
                let world = self.state.get("cplane").and_then(Value::as_str) == Some("CPlane");
                let now = if world { "World" } else { "CPlane" };
                self.state.insert("cplane".into(), now.into());
                self.cmd.message(format!("Coordinate readout: {now}"));
            }
            "call_menu" => {
                if let Some(name) = d["menu_name"].as_str() {
                    return Click::StatusMenu(name.to_string());
                }
            }
            "none" => {}
            other => {
                let msg = d["message"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("{other}: not implemented in the native host yet"));
                self.cmd.message(msg);
            }
        }
        Click::Band
    }

    /// The rows of a popup drawn as today's Blender menu (see [`MenuLook`]): a title in
    /// the text colour at the left, separators, a check column, labels indented past it
    /// with their mnemonic letter underlined, and the shortcut right-aligned, muted.
    #[allow(clippy::too_many_arguments)]
    fn draw_menu_rows(
        &self,
        l: &mut DrawList,
        h: f64,
        rows: &[String],
        boxes: &[[f64; 4]],
        frame: [f64; 4],
        look: &MenuLook,
        measure: &mut dyn FnMut(&str, f64) -> f64,
    ) -> Result<(), DrawListError> {
        let flip = |r: [f64; 4]| [r[0], h - r[3], r[2], h - r[1]];
        let r = |q: [f64; 4]| flip([q[0], q[1], q[0] + q[2], q[1] + q[3]]);
        let ps = self.chrome_state.scale;
        let font = FONT_PX * ps;
        let accels = menu_accels(rows);
        for (k, label) in rows.iter().enumerate() {
            let q = boxes[k];
            if q[1] + q[3] <= frame[1] || q[1] >= frame[1] + frame[3] {
                continue;
            }
            let base = h - (q[1] + q[3] / 2.0 + 0.36 * font);
            if label == POPUP_SEPARATOR {
                let m = (q[1] + q[3] / 2.0).floor();
                l.rect(
                    r([q[0] + 6.0 * ps, m, q[2] - 12.0 * ps, ps.round().max(1.0)]),
                    token("CONSOLE_BORDER"),
                )?;
                continue;
            }
            if let Some(head) = label.strip_prefix(POPUP_HEADER) {
                l.text(
                    q[0] + 8.0 * ps,
                    base,
                    font,
                    0,
                    token("CONSOLE_TEXT"),
                    head.as_bytes(),
                )?;
                continue;
            }
            let greyed = label.starts_with(POPUP_GREYED);
            let text = menu_label(label);
            let ink = if self.marks.choose_still == Some(k) {
                l.rect(
                    r(q),
                    [
                        0xD3 as f64 / 255.0,
                        0xD6 as f64 / 255.0,
                        0xD9 as f64 / 255.0,
                        1.0,
                    ],
                )?;
                token("BAR_TEXT_STRONG")
            } else if greyed {
                token("TEXT_DISABLED")
            } else if self.marks.choose_hover == Some(k) {
                l.rect(r(q), token("ACCENT"))?;
                token("BAR_TEXT_STRONG")
            } else {
                token("CONSOLE_TEXT")
            };
            if label.starts_with(POPUP_CHECK) {
                // Blender's CHECKMARK icon: a short and a long stroke, 2 px (scaled).
                let (cx, cy) = (q[0] + 16.0 * ps, q[1] + q[3] / 2.0);
                let pts = [
                    [cx - 5.0 * ps, cy],
                    [cx - 1.5 * ps, cy + 3.5 * ps],
                    [cx + 5.0 * ps, cy - 4.0 * ps],
                ];
                let t = 1.0 * ps;
                let mut tris = Vec::new();
                for seg in pts.windows(2) {
                    let (a, b) = (seg[0], seg[1]);
                    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                    let n = (dx * dx + dy * dy).sqrt().max(1e-9);
                    let (nx, ny) = (-dy / n * t, dx / n * t);
                    let c = |p: [f64; 2], sx: f64| [p[0] + sx * nx, h - (p[1] + sx * ny)];
                    let (a0, a1, b0, b1) = (c(a, 1.0), c(a, -1.0), c(b, 1.0), c(b, -1.0));
                    for p in [a0, a1, b0, b0, a1, b1] {
                        tris.push(p[0] as f32);
                        tris.push(p[1] as f32);
                    }
                }
                l.tris(&tris, ink)?;
            }
            let tx = q[0] + MENU_INDENT * ps;
            l.text(tx, base, font, 0, ink, text.as_bytes())?;
            if let Some(i) = accels[k] {
                let pre: String = text.chars().take(i).collect();
                let ch: String = text.chars().skip(i).take(1).collect();
                let x0 = tx + measure(&pre, font);
                let cw = measure(&ch, font).max(ps);
                let t = ps.round().max(1.0);
                l.rect([x0, base - 2.0 * ps - t, x0 + cw, base - 2.0 * ps], ink)?;
            }
            if let Some(sc) = look.shortcuts.get(k).filter(|t| !t.is_empty()) {
                let sw = measure(sc, font);
                l.text(
                    q[0] + q[2] - 10.0 * ps - sw,
                    base,
                    font,
                    0,
                    if self.marks.choose_hover == Some(k) && !greyed {
                        ink
                    } else {
                        token("TEXT_DISABLED")
                    },
                    sc.as_bytes(),
                )?;
            }
        }
        Ok(())
    }

    /// A menu row's tooltip (MEASURED today ctx_edges/05: below the hovered row, its left
    /// edge a little left of the pointer, one line in a bordered box).
    fn draw_menu_tip(
        &self,
        l: &mut DrawList,
        h: f64,
        row: [f64; 4],
        x: f64,
        tip: &str,
        measure: &mut dyn FnMut(&str, f64) -> f64,
    ) -> Result<(), DrawListError> {
        let ps = self.chrome_state.scale;
        let font = FONT_PX * ps;
        let w = measure(tip, font) + 16.0 * ps;
        let bh = 28.0 * ps;
        let win_w = self.scale_window.0 as f64;
        let x0 = (x - 28.0 * ps).min(win_w - w - 4.0).max(4.0);
        let mut y0 = row[1] + row[3] + 9.0 * ps;
        if y0 + bh > h - 4.0 {
            y0 = row[1] - 9.0 * ps - bh;
        }
        let r = [x0, h - (y0 + bh), x0 + w, h - y0];
        l.rect(r, token("CONSOLE_BORDER"))?;
        l.rect(
            [r[0] + 1.0, r[1] + 1.0, r[2] - 1.0, r[3] - 1.0],
            token("CONSOLE_BG"),
        )?;
        l.text(
            x0 + 8.0 * ps,
            h - (y0 + bh / 2.0 + 0.36 * font),
            font,
            0,
            token("CONSOLE_TEXT"),
            tip.as_bytes(),
        )?;
        Ok(())
    }

    /// A popup row's text colour; the keyboard row is filled in ACCENT first with its
    /// label in BAR_TEXT_STRONG (MEASURED shell_popup.py theme, as the Choose menu).
    fn popup_row_ink(
        &self,
        l: &mut DrawList,
        rect: [f64; 4],
        k: usize,
    ) -> Result<[f64; 4], DrawListError> {
        if self.marks.popup_row == Some(k) {
            l.rect(rect, token("ACCENT"))?;
            return Ok(token("BAR_TEXT_STRONG"));
        }
        Ok(token("CONSOLE_TEXT"))
    }

    /// Today's command console (MEASURED narwhal3d/ui.py `_cmdbar_theme` + ui_core
    /// `cmdbar_paint::paint`): the band in COMMAND_FRAME, a rounded CONSOLE_BG box inset
    /// by COMMAND_MARGIN with a CONSOLE_BORDER outline, the newest history line on the
    /// upper row at PROMPT_FONT, the prompt at PROMPT_FONT and the typed text at
    /// CONSOLE_INPUT_FONT on the lower row, and a CONSOLE_FOCUS rule while typing. Every
    /// length is logical px times the interface scale. Returns the console bottom, the
    /// input origin, the layout snapshot, the hit-test text rows and the option tokens.
    #[allow(clippy::type_complexity)]
    fn encode_console(
        &mut self,
        l: &mut DrawList,
        b: &Bands,
        measure: &mut dyn FnMut(&str, f64) -> f64,
    ) -> Result<
        (
            f64,
            f64,
            CmdbarSnapshot,
            Vec<(Option<usize>, f64, Vec<f64>)>,
            Vec<String>,
        ),
        DrawListError,
    > {
        use narwhal_host_chrome::metrics as m;
        let s = self.chrome_state.scale;
        let y0 = b.console[1];
        let console_w = b.console[2] - b.console[0];
        let font = m::PROMPT_FONT * s;
        let input_font = m::CONSOLE_INPUT_FONT * s;
        let prompt = self.shown_prompt();
        let pieces = prompt_segments(&prompt);
        let mut options = Vec::new();
        let segments: Vec<SegmentInput> = pieces
            .iter()
            .map(|(text, tok)| SegmentInput {
                width: measure(text, font),
                option_index: tok.as_ref().map_or(-1, |t| {
                    options.push(t.clone());
                    options.len() as i64 - 1
                }),
                ..Default::default()
            })
            .collect();
        let space = measure(" ", font);
        let preedit = self.cmd.preedit().to_string();
        let before_x = measure(&self.cmd.prefix(self.cmd.caret()), input_font);
        let preedit_w = if preedit.is_empty() {
            0.0
        } else {
            measure(&preedit, input_font)
        };
        let sel = self.cmd.selection();
        let (sx0, sx1) = sel.map_or((0.0, 0.0), |(a, b)| {
            (
                measure(&self.cmd.prefix(a), input_font),
                measure(&self.cmd.prefix(b), input_font),
            )
        });
        let mut flags = cmdbar::REQ_INPUT_ACTIVE | cmdbar::REQ_CONSOLE_LAYOUT;
        if sel.is_some() {
            flags |= cmdbar::REQ_HAS_SELECTION;
        }
        let params = LayoutParams {
            flags,
            width: console_w,
            height: b.console[3] - b.console[1],
            scale: s,
            line_h: m::CONSOLE_LINE_H * s,
            pad_x: m::COMMAND_MARGIN * s,
            pad_y: input_font,
            top_inset: 0.0,
            history_count: self.history_shown(),
            prompt_x_offset: space,
            selection_x0: sx0,
            selection_x1: sx1,
            caret_x: before_x + preedit_w,
            ..Default::default()
        };
        let snap = cmdbar::build_snapshot(0, &params, &segments, &[]);
        let at = |r: [f64; 4]| [r[0], r[1] + y0, r[2], r[3] + y0];
        let input_x = snap
            .items
            .iter()
            .find(|i| i.kind == cmdbar::ITEM_INPUT_TEXT)
            .map_or(m::COMMAND_MARGIN * s, |i| i.unclipped_rect[0]);
        let mut text_rows = Vec::new();
        let widths = |text: &str, size: f64, measure: &mut dyn FnMut(&str, f64) -> f64| {
            let mut prefix = String::new();
            let mut w = vec![0.0];
            for ch in text.chars() {
                prefix.push(ch);
                w.push(measure(&prefix, size));
            }
            w
        };
        l.rect(
            [b.console[0], b.console[1], b.console[2], b.console[3]],
            token("COMMAND_FRAME"),
        )?;
        for item in &snap.items {
            let r = at(item.rect);
            match item.kind {
                cmdbar::ITEM_CONSOLE_BOX => narwhal_host_chrome::round_rect(
                    l,
                    r,
                    m::RADIUS * s,
                    token("CONSOLE_BG"),
                    Some(token("CONSOLE_BORDER")),
                )?,
                cmdbar::ITEM_FOCUS_LINE => l.rect(r, token("CONSOLE_FOCUS"))?,
                cmdbar::ITEM_HISTORY_ROW => {
                    let k = item.index as usize;
                    let line = self.cmd.transcript()[k].clone();
                    text_rows.push((Some(k), r[0], widths(&line, font, measure)));
                    if let Some((a, b)) = self.cmd.history_span(k) {
                        let prefix = |n| line.chars().take(n).collect::<String>();
                        l.rect(
                            [
                                r[0] + measure(&prefix(a), font),
                                r[1],
                                r[0] + measure(&prefix(b), font),
                                r[3],
                            ],
                            token("ACCENT_SOFT"),
                        )?;
                    }
                    l.text(r[0], r[1], font, 0, token("CONSOLE_TEXT"), line.as_bytes())?;
                }
                cmdbar::ITEM_TEXT_SEGMENT => {
                    let u = at(item.unclipped_rect);
                    let k = item.index as usize;
                    let (text, tok) = &pieces[k];
                    let look = self.option_look(tok.as_deref());
                    let x = u[0];
                    draw_prompt_piece(l, x, u[1], font, text, tok.is_some(), look, measure)?;
                }
                cmdbar::ITEM_MODE_UNDERLINE => l.rect(r, token("PROMPT"))?,
                cmdbar::ITEM_SELECTION_RECT => l.rect(r, token("ACCENT_SOFT"))?,
                cmdbar::ITEM_INPUT_TEXT => {
                    let u = at(item.unclipped_rect);
                    let (x, base) = (u[0], u[1]);
                    text_rows.push((None, x, widths(&self.cmd.text(), input_font, measure)));
                    let c = token("CONSOLE_INPUT");
                    if preedit.is_empty() {
                        l.text(x, base, input_font, 0, c, self.cmd.text().as_bytes())?;
                    } else {
                        let k = self.cmd.caret();
                        let all = self.cmd.text();
                        let head = self.cmd.prefix(k);
                        let tail = &all[head.len()..];
                        l.text(x, base, input_font, 0, c, head.as_bytes())?;
                        let px = x + before_x;
                        l.text(px, base, input_font, 0, c, preedit.as_bytes())?;
                        l.rect([px, base - 2.0 * s, px + preedit_w, base - s], c)?;
                        let tx = px + preedit_w;
                        l.text(tx, base, input_font, 0, c, tail.as_bytes())?;
                    }
                }
                cmdbar::ITEM_CARET_RECT => {
                    // The composition starts before the preedit the caret follows.
                    self.ime_caret = Some([r[0] - preedit_w, r[1], r[2] - preedit_w, r[3]]);
                    l.rect(r, token("CONSOLE_INPUT"))?
                }
                _ => {}
            }
        }
        Ok((y0, input_x, snap, text_rows, options))
    }

    /// ABI 4 bytes for a `width` x `height` frame; keeps the layout for hit tests.
    /// `measure(text, px)` is the text width in pixels as the painter shapes it.
    /// The command-name autocomplete list, floating over the panes and panels
    /// (MEASURED ui.py `draw_completion_overlay`: MENU_BG backdrop; the highlighted
    /// row filled ACCENT with white text; other names CMD_COMPLETION; the divider
    /// row left blank; text 12 px in from the row's left at 3 px above its bottom).
    fn draw_completion_list(&self, l: &mut DrawList) -> Result<(), DrawListError> {
        if let Some(p) = self.layout.as_ref().and_then(|l| l.popup.as_ref()) {
            for item in &p.items {
                let r = item.rect;
                match item.kind {
                    completion::ITEM_BACKDROP => l.rect(r, token("MENU_BG"))?,
                    completion::ITEM_ROW if item.flags & completion::ITEM_FLAG_CLICKABLE != 0 => {
                        let name = &self.completions[item.index as usize];
                        let ink = if item.flags & completion::ITEM_FLAG_HIGHLIGHTED != 0 {
                            l.rect(r, token("ACCENT"))?;
                            [1.0, 1.0, 1.0, 1.0]
                        } else {
                            CMD_COMPLETION
                        };
                        let s = self.chrome_state.scale;
                        l.text(
                            r[0] + 12.0,
                            r[1] + 3.0 * s,
                            COMPLETION_FONT_PX * s,
                            0,
                            ink,
                            name.as_bytes(),
                        )?;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// The Patch/BlendSrf pop-out tool window (OURS, floating-palette style),
    /// floating over the panes while the command runs. Rows come from
    /// [`patch_tool_rows`]; the App owns the clicks and the drag.
    fn draw_patch_tool(
        &self,
        l: &mut DrawList,
        width: u32,
        height: u32,
    ) -> Result<(), DrawListError> {
        let (Some(v), Some(rect)) = (&self.patch_tool_view, self.patch_tool_rect) else {
            return Ok(());
        };
        let hgt = height as f64;
        let s = self.chrome_state.scale.max(0.5);
        let font = 12.0 * s;
        let white: [f64; 4] = [1.0, 1.0, 1.0, 1.0];
        // Window-coords row rect -> list rect (y up), and its text baseline.
        let list_rect =
            |r: [f64; 4]| -> [f64; 4] { [r[0], hgt - (r[1] + r[3]), r[0] + r[2], hgt - r[1]] };
        let text = |l: &mut DrawList,
                    r: [f64; 4],
                    dx: f64,
                    ink: [f64; 4],
                    label: &str|
         -> Result<(), DrawListError> {
            let lr = list_rect(r);
            let ty = lr[1] + ((r[3] - font) / 2.0).max(0.0) + 2.0 * s;
            l.text(lr[0] + dx, ty, font, 0, ink, label.as_bytes())
        };
        l.rect(list_rect(rect), token("MENU_BG"))?;
        let (bw, bh) = (rect[2], rect[3]);
        let edge = 1.5 * s;
        for e in [
            [rect[0], rect[1], bw, edge],
            [rect[0], rect[1] + bh - edge, bw, edge],
            [rect[0], rect[1], edge, bh],
            [rect[0] + bw - edge, rect[1], edge, bh],
        ] {
            l.rect(list_rect(e), token("ACCENT"))?;
        }
        let row_of = |act: PatchToolAct| -> Option<[f64; 4]> {
            patch_tool_rows(rect, s)
                .into_iter()
                .find(|(_, a)| *a == act)
                .map(|(r, _)| r)
        };
        // Title bar + close button.
        if let Some(r) = row_of(PatchToolAct::Title) {
            l.rect(list_rect(r), token("ACCENT"))?;
            text(l, r, 8.0 * s, white, &v.title)?;
        }
        if let Some(r) = row_of(PatchToolAct::Close) {
            text(l, r, r[2] / 2.0 - 3.0 * s, white, "x")?;
        }
        // Cycling rows: label left, value right of centre.
        for (act, label, value) in [
            (PatchToolAct::Method, "Method", &v.method),
            (PatchToolAct::Continuity, "Continuity", &v.continuity),
            (PatchToolAct::ContinuityA, "ContinuityA", &v.cont_a),
            (PatchToolAct::ContinuityB, "ContinuityB", &v.cont_b),
        ] {
            if let Some(r) = row_of(act) {
                text(l, r, 8.0 * s, CMD_COMPLETION, label)?;
                let _ = text(l, r, r[2] * 0.52, CMD_COMPLETION, value);
            }
        }
        // Bulge stepper rows: [-] [BulgeA  value] [+].
        for (minus, value_act, plus, label, value) in [
            (
                PatchToolAct::BulgeAMinus,
                PatchToolAct::BulgeAValue,
                PatchToolAct::BulgeAPlus,
                "BulgeA",
                &v.bulge_a,
            ),
            (
                PatchToolAct::BulgeBMinus,
                PatchToolAct::BulgeBValue,
                PatchToolAct::BulgeBPlus,
                "BulgeB",
                &v.bulge_b,
            ),
            (
                PatchToolAct::SpansUMinus,
                PatchToolAct::SpansUValue,
                PatchToolAct::SpansUPlus,
                "USpans",
                &v.spans_u,
            ),
            (
                PatchToolAct::SpansVMinus,
                PatchToolAct::SpansVValue,
                PatchToolAct::SpansVPlus,
                "VSpans",
                &v.spans_v,
            ),
            (
                PatchToolAct::DegreeMinus,
                PatchToolAct::DegreeValue,
                PatchToolAct::DegreePlus,
                "Degree",
                &v.degree,
            ),
        ] {
            if let Some(r) = row_of(minus) {
                l.rect(list_rect(r), token("ACCENT"))?;
                text(l, r, r[2] / 2.0 - 3.0 * s, white, "-")?;
            }
            if let Some(r) = row_of(plus) {
                l.rect(list_rect(r), token("ACCENT"))?;
                text(l, r, r[2] / 2.0 - 3.0 * s, white, "+")?;
            }
            if let Some(r) = row_of(value_act) {
                text(l, r, 8.0 * s, CMD_COMPLETION, label)?;
                let _ = text(l, r, r[2] * 0.52, CMD_COMPLETION, value);
            }
        }
        if let Some(r) = row_of(PatchToolAct::Status) {
            text(l, r, 8.0 * s, CMD_COMPLETION, &v.status)?;
        }
        if let Some(r) = row_of(PatchToolAct::Build) {
            l.rect(list_rect(r), token("ACCENT"))?;
            text(l, r, r[2] / 2.0 - 14.0 * s, white, "Build")?;
        }
        if let Some(r) = row_of(PatchToolAct::Cancel) {
            l.rect(list_rect(r), token("CONSOLE_BG"))?;
            text(l, r, r[2] / 2.0 - 16.0 * s, CMD_COMPLETION, "Cancel")?;
        }
        let _ = width;
        Ok(())
    }

    pub fn encode(
        &mut self,
        width: u32,
        height: u32,
        measure: &mut dyn FnMut(&str, f64) -> f64,
    ) -> Result<Vec<u8>, DrawListError> {
        let mut l = DrawList::new(width, height, 1)?;
        // Host sessions (RotateCamera, CageEdit, layer and viewport commands...) post
        // their question as a console line, often after the app synced its prompt.
        // While one runs, that newest line IS the live prompt: it moves to the prompt
        // row so its options are clickable chips like every other command's (the old
        // app had one prompt renderer for all), and the history row skips it.
        if self.prompt_from_history {
            self.prompt = None;
            self.prompt_from_history = false;
        }
        self.prompt_line = None;
        if self.prompt.is_none() {
            if let Some((k, p)) = self.session_line_prompt() {
                self.prompt = Some(p);
                self.prompt_from_history = true;
                self.prompt_line = Some(k);
            }
        }
        // One element with an impossible coordinate must not blank every panel: it is
        // left out and reported once (`skipped_items`) -- the realenv hunt's float rect.
        l.skip_invalid_items(true);
        let (w, h) = (width as f64, height as f64);
        // HiDPI (bug #161): `chrome_state.scale` is the window's scale factor; marker
        // sizes, dash lengths and line widths are LOGICAL pixels and render as this
        // many PHYSICAL pixels (OURS: today's app rewrites pointdisplay.DEFAULT_SIZE_PX /
        // CONTROL_POLYGON_DASH_PX / _GAP_PX and SNAP_MARKER_PX by the interface scale --
        // `uiscale.apply` -- and a 1 px line is `pixelsize` physical px).
        let s = self.chrome_state.scale;
        // Baseline: every default-width line below is 1 logical px = s physical px.
        l.line_width(s)?;
        // Frame rect (y down) -> list rect (y up).
        let flip = |r: [f64; 4]| [r[0], h - r[3], r[2], h - r[1]];

        // Today's pane frame (MEASURED fresh captures, see `viewchrome::PANE_GAP`): the
        // panes stand apart on APP_BG with rounded corners and a 1-px-per-scale outline,
        // the active pane's in ACCENT_TITLE.
        if self.chrome.is_some() && !self.marks.views.is_empty() {
            use crate::viewchrome as vc;
            let v = self.bands(width, height).viewport;
            let area = [
                v[0] - vc::PANE_GAP,
                v[1],
                v[2] + vc::PANE_GAP + vc::PANE_GAP_RIGHT,
                v[3] + vc::PANE_GAP_BOTTOM,
            ];
            let panes: Vec<[f64; 4]> = self.marks.views.iter().map(|(r, _)| *r).collect();
            let bg = token("APP_BG");
            for g in vc::pane_gaps(area, &panes) {
                l.rect(flip(g), bg)?;
            }
            let rad = vc::PANE_RADIUS * s;
            let bw = vc::pane_border_w(s);
            let to_list = |pts: &[[f64; 2]]| -> Vec<f32> {
                pts.iter()
                    .flat_map(|p| [p[0] as f32, (h - p[1]) as f32])
                    .collect()
            };
            l.line_width(1.0)?;
            for (i, r) in panes.iter().enumerate() {
                l.tris(&to_list(&vc::pane_corner_masks(*r, rad)), bg)?;
                let frame = token(if self.marks.active_view == Some(i) {
                    "ACCENT_TITLE"
                } else {
                    "VIEWPORT_BORDER"
                });
                let (rects, segs) = vc::pane_outline(*r, rad, bw);
                for q in rects {
                    l.rect(flip(q), frame)?;
                }
                let xy: Vec<f32> = segs
                    .iter()
                    .flat_map(|g| [g[0], h - g[1], g[2], h - g[3]].map(|v| v as f32))
                    .collect();
                l.lines(&xy, frame)?;
            }
            l.line_width(s)?;
        }

        // Viewport titles, MEASURED ui.py `draw_viewport_label`: a filled chip (the
        // active pane's in the accent) with a down arrow, a maximize/restore button in
        // the top-right corner, and every pane outlined (the active one in the accent).
        for (_, name) in &self.marks.views {
            let key = title_key(name);
            self.title_widths
                .entry(key)
                .or_insert_with(|| measure(name, narwhal_host_chrome::metrics::TITLE_FONT));
        }
        let tri_list = |pts: &[[f64; 2]]| -> Vec<f32> {
            pts.iter()
                .flat_map(|p| [p[0] as f32, (h - p[1]) as f32])
                .collect()
        };
        if self.chrome.is_none() {
            // Bare frames (no chrome): the plain title text and the active outline.
            for (i, (r, name)) in self.marks.views.iter().enumerate() {
                let active = self.marks.active_view == Some(i);
                let c = token(if active {
                    "ACCENT_TITLE"
                } else {
                    "VIEWPORT_TEXT"
                });
                let base = h - (r[1] + VIEW_TITLE_INSET + FONT_PX);
                l.text(
                    r[0] + VIEW_TITLE_INSET,
                    base,
                    FONT_PX,
                    0,
                    c,
                    name.as_bytes(),
                )?;
                if active && self.marks.views.len() > 1 {
                    let q = flip([r[0], r[1], r[0] + r[2], r[1] + r[3]]);
                    let (x0, y0, x1, y1) = (q[0] + 0.5, q[1] + 0.5, q[2] - 0.5, q[3] - 0.5);
                    l.lines(
                        &[
                            x0, y0, x1, y0, x1, y0, x1, y1, x1, y1, x0, y1, x0, y1, x0, y0,
                        ]
                        .map(|v| v as f32),
                        token("ACCENT"),
                    )?;
                }
            }
        }
        for i in 0..self.marks.views.len() {
            if self.chrome.is_none() {
                break;
            }
            let Some(pc) = self.view_chrome(i) else {
                continue;
            };
            let (_, name) = &self.marks.views[i];
            let active = self.marks.active_view == Some(i);
            let (fill, text) = if active {
                (token("ACCENT_TITLE"), token("ACTIVE_TITLE_TEXT"))
            } else {
                (token("TITLE_CHIP_BG"), token("CHIP_TEXT"))
            };
            let rad = crate::viewchrome::CHIP_RADIUS * s;
            l.tris(
                &tri_list(&crate::viewchrome::round_rect_tris(pc.menu, rad)),
                fill,
            )?;
            l.tris(
                &tri_list(&crate::viewchrome::round_rect_tris(pc.corner, rad)),
                token("TITLE_CHIP_BG"),
            )?;
            let glyph: Vec<f32> = pc
                .glyph
                .iter()
                .flat_map(|g| [g[0], h - g[1], g[2], h - g[3]].map(|v| v as f32))
                .collect();
            // MEASURED ui.py `_draw_pane_title`: the corner button draws the
            // maximize / restore PNG at VIEWPORT_CONTROL_ICON_SIZE (13 px), centred.
            let icon =
                narwhal_host_chrome::VIEWPORT_CORNER_ICONS[usize::from(self.marks.maximized)];
            let k = 13.0 * s / 2.0;
            let (cx, cy) = (
                (pc.corner[0] + pc.corner[2]) / 2.0,
                (pc.corner[1] + pc.corner[3]) / 2.0,
            );
            let drawn = match self.chrome.as_ref() {
                Some(c) => c.draw_icon(
                    &mut l,
                    icon,
                    // `pc.corner` is window (y-down) pixels; the list is y-up.
                    flip([cx - k, cy - k, cx + k, cy + k]),
                    self.chrome_state.theme,
                )?,
                None => false,
            };
            if !drawn {
                l.lines(&glyph, token("CHIP_TEXT"))?;
            }
            l.text(
                pc.text_at[0],
                h - pc.text_at[1],
                narwhal_host_chrome::metrics::TITLE_FONT * s,
                0,
                text,
                name.as_bytes(),
            )?;
            if self.hover_title_arrow == Some(i) {
                l.tris(
                    &tri_list(&crate::viewchrome::round_rect_tris(pc.arrow, rad)),
                    [1.0, 1.0, 1.0, 0.16],
                )?;
            }
            l.tris(&tri_list(&pc.triangle), text)?;
            // OURS (#1617): the pane's top-right view controls, left of the corner
            // button -- magnifier (Zoom Extents), the projection chip (PERSP/ORTHO;
            // the active pane's chip is filled like its title) and its chevron.
            if let Some(ctl) = self.pane_controls(i) {
                let (chip_fill, chip_text) = if active {
                    (token("ACCENT_TITLE"), token("ACTIVE_TITLE_TEXT"))
                } else {
                    (token("TITLE_CHIP_BG"), token("CHIP_TEXT"))
                };
                l.tris(
                    &tri_list(&crate::viewchrome::round_rect_tris(ctl.zoom, rad)),
                    token("TITLE_CHIP_BG"),
                )?;
                l.tris(&tri_list(&ctl.magnifier_tris()), token("CHIP_TEXT"))?;
                if ctl.chip_shown {
                    l.tris(
                        &tri_list(&crate::viewchrome::round_rect_tris(ctl.chip, rad)),
                        chip_fill,
                    )?;
                    let label = if self.marks.parallel.get(i).copied().unwrap_or(false) {
                        "ORTHO"
                    } else {
                        "PERSP"
                    };
                    let tw_key = format!("control:{label}");
                    let tw = *self.title_widths.entry(tw_key).or_insert_with(|| {
                        measure(label, narwhal_host_chrome::metrics::TITLE_FONT)
                    }) * s;
                    let zone_w = ctl.chip[2] - ctl.chip[0];
                    let cy = (ctl.chip[1] + ctl.chip[3]) / 2.0;
                    l.text(
                        ctl.chip[0] + (zone_w - tw) / 2.0,
                        h - (cy + title_text_h(label, s) / 2.0),
                        narwhal_host_chrome::metrics::TITLE_FONT * s,
                        0,
                        chip_text,
                        label.as_bytes(),
                    )?;
                }
                if let Some((_, hit)) = self.hover_pane_control.filter(|(hi, _)| *hi == i) {
                    let (r, corners) = match hit {
                        crate::viewchrome::ControlHit::Zoom => (ctl.zoom, [true; 4]),
                        crate::viewchrome::ControlHit::Projection => (ctl.chip, [true; 4]),
                    };
                    l.tris(
                        &tri_list(&crate::viewchrome::round_rect_corners_tris(r, rad, corners)),
                        [1.0, 1.0, 1.0, 0.16],
                    )?;
                }
            }
        }

        // The viewport tab strip (MEASURED ui.py `draw_viewport_tabs`): a band along
        // the bottom of the viewport area, the active tab filled and outlined.
        if self.chrome.is_some() && !self.marks.tabs.is_empty() && !self.view_tab_boxes().is_empty()
        {
            for (label, _, _) in &self.marks.tabs {
                if !self.title_widths.contains_key(label) {
                    let w = measure(label, FONT_PX);
                    self.title_widths.insert(label.clone(), w);
                }
            }
            let a = self.marks.tab_area;
            let th = crate::viewchrome::TAB_H * s;
            let bottom = a[1] + a[3];
            l.rect(
                flip([a[0], bottom - th, a[0] + a[2], bottom]),
                token("PANEL_HEADER_BG"),
            )?;
            for (k, (r, (label, _, active))) in self
                .view_tab_boxes()
                .iter()
                .zip(&self.marks.tabs)
                .enumerate()
            {
                if !*active && self.hover_view_tab == Some(k) {
                    l.rect(flip(*r), token("TOOL_HOVER"))?;
                }
                if *active {
                    let b = token("BORDER");
                    l.rect(flip(*r), token("ACCENT_SOFT"))?;
                    l.rect(flip([r[0], r[1], r[2], r[1] + s]), b)?;
                    l.rect(flip([r[0], r[1], r[0] + s, r[3]]), b)?;
                    l.rect(flip([r[2] - s, r[1], r[2], r[3]]), b)?;
                }
                let c = token(if *active { "TEXT_STRONG" } else { "TEXT" });
                l.text(
                    r[0] + crate::viewchrome::TAB_PAD_X * s,
                    h - r[3] + 5.0 * s,
                    FONT_PX * s,
                    0,
                    c,
                    label.as_bytes(),
                )?;
            }
        }

        // Viewport marks.
        // The control polygon first (dashed, MEASURED ui.py: CONTROL_POLYGON at alpha
        // 0.9, dash 4 / gap 4 px carried across segments), then the markers on top.
        use narwhal_pure_core::pointdisplay as pd;
        for (rect, run) in &self.marks.polygon {
            let mut dashes: Vec<f32> = Vec::new();
            let valid: Vec<u8> = run.iter().map(|p| p.is_some() as u8).collect();
            let xy: Vec<f64> = run
                .iter()
                .flat_map(|p| {
                    let (x, y) = p.unwrap_or((0.0, 0.0));
                    [x, h - y]
                })
                .collect();
            if let Ok(segs) =
                pd::dashed_polyline(&xy, &valid, POLYGON_DASH_PX * s, POLYGON_GAP_PX * s)
            {
                dashes.extend(segs.iter().flat_map(|p| [p[0] as f32, p[1] as f32]));
            }
            if !dashes.is_empty() {
                let mut c = token("CONTROL_POLYGON");
                c[3] = 0.9;
                let [x0, y0, w, hh] = *rect;
                l.clip_push(x0 as i32, (h - y0 - hh) as i32, w as i32, hh as i32)?;
                l.blend(true)?;
                l.lines(&dashes, c)?;
                l.clip_pop()?;
            }
        }
        // MEASURED ui.py: curves (and so their previews) and the Gumball draw with the
        // app's anti-aliased line shader (`_line_shader`, SMOOTH_LINES); markers, snap
        // boxes and hover edges keep the flat raster shader.
        // MEASURED today `_draw_transform_ghost` (parity transform/rotate_mouse/02: a
        // one-pixel, fully yellow, un-smoothed line): the ghost first, flat, 1 px.
        l.line_width(1.0)?;
        segment_lines(
            &mut l,
            &self.marks.ghost,
            h,
            crate::render::SELECTED.map(|v| v as f64),
        )?;
        l.line_smooth(true)?;
        // MEASURED today `_line_width(shader, aa, CURVE_WIRE_WIDTH)` = 1.0: the preview
        // band and ghost are 1 PHYSICAL px at every interface scale (parity
        // transform/scale_mouse/02 at scale 1.3: native drew them 1.3 px).
        l.line_width(1.0)?;
        // Over the model (OURS).
        for (line, picked) in &self.marks.guides {
            segment_lines(&mut l, std::slice::from_ref(line), h, guide_color(*picked))?;
        }
        // MEASURED today `draw_command_preview`: the ghost first, the band on top.
        segment_lines(
            &mut l,
            &self.marks.moved,
            h,
            crate::render::SELECTED.map(|v| v as f64),
        )?;
        segment_lines(&mut l, &self.marks.preview, h, token("PREVIEW"))?;
        l.line_width(s)?;
        l.line_smooth(false)?;
        for ((x, y), c, text) in &self.marks.labels {
            for (k, line) in text.lines().enumerate() {
                l.text(
                    *x,
                    h - (y - k as f64 * (FONT_PX + 2.0)),
                    FONT_PX,
                    0,
                    *c,
                    line.as_bytes(),
                )?;
            }
        }
        // Selected sub-objects in the selection colour (faces translucent). MEASURED
        // narwhal3d/ui.py `draw_subobject_highlight`: SUBOBJECT_COLOR, faces at 0.35
        // alpha, edges 3 px, vertices 8 px squares.
        let sel = crate::render::SELECTED.map(|v| v as f64);
        for t in &self.marks.part_tris {
            let v: Vec<f32> = t
                .iter()
                .flat_map(|&(x, y)| [x as f32, (h - y) as f32])
                .collect();
            l.tris(&v, [sel[0], sel[1], sel[2], 0.35])?;
        }
        if !self.marks.parts.is_empty() {
            l.line_width(3.0 * s)?;
            for [(x0, y0), (x1, y1)] in &self.marks.parts {
                l.lines(
                    &[*x0 as f32, (h - y0) as f32, *x1 as f32, (h - y1) as f32],
                    sel,
                )?;
            }
            l.line_width(s)?;
        }
        for (x, y) in &self.marks.part_points {
            l.rect(flip([x - 4.0, y - 4.0, x + 4.0, y + 4.0]), sel)?;
        }
        l.line_smooth(true)?;
        for (c, t) in &self.marks.gumball_tris {
            let v: Vec<f32> = t
                .iter()
                .flat_map(|&(x, y)| [x as f32, (h - y) as f32])
                .collect();
            l.tris(&v, *c)?;
        }
        if !self.marks.gumball.is_empty() {
            l.line_width(2.0 * s)?;
            for (c, [(x0, y0), (x1, y1)]) in &self.marks.gumball {
                l.lines(
                    &[*x0 as f32, (h - y0) as f32, *x1 as f32, (h - y1) as f32],
                    *c,
                )?;
            }
            l.line_width(s)?;
        }
        l.line_smooth(false)?;
        // MEASURED ui_core draw_handlers: point markers are a POST_PIXEL pass, after
        // the POST_VIEW previews and Gumball, so a point draws over the Gumball centre.
        for &((x, y), c, style) in &self.marks.points {
            let Some(st) = pd::Style::from_u32(style) else {
                continue;
            };
            let Ok((fill, outline)) = pd::marker(st, x, h - y, MARKER_SIZE_PX * s) else {
                continue;
            };
            if !fill.is_empty() {
                let f: Vec<f32> = fill
                    .iter()
                    .flat_map(|p| [p[0] as f32, p[1] as f32])
                    .collect();
                l.tris(&f, if st.fill_is_white() { [1.0; 4] } else { c })?;
            }
            if !outline.is_empty() {
                let o: Vec<f32> = outline
                    .iter()
                    .flat_map(|p| [p[0] as f32, p[1] as f32])
                    .collect();
                l.lines(&o, c)?;
            }
        }
        // MEASURED ui.py draw_hover_pick (ui_core `ui_hover_highlight_snapshot`):
        // vertex squares of half POINT_SQUARE_HALF_PX, faces at FACE_FILL_ALPHA, then
        // the lines, all in HOVER_PICK_COLOR.
        for (x, y) in &self.marks.hover_points {
            let hs = HOVER_POINT_HALF_PX;
            l.rect(flip([x - hs, y - hs, x + hs, y + hs]), HOVER_PICK_COLOR)?;
        }
        if !self.marks.hover_tris.is_empty() {
            let v: Vec<f32> = self
                .marks
                .hover_tris
                .iter()
                .flatten()
                .flat_map(|&(x, y)| [x as f32, (h - y) as f32])
                .collect();
            let [r, g, b, _] = HOVER_PICK_COLOR;
            l.tris(&v, [r, g, b, HOVER_FACE_ALPHA])?;
        }
        for [(x0, y0), (x1, y1)] in &self.marks.hover {
            l.lines(
                &[*x0 as f32, (h - y0) as f32, *x1 as f32, (h - y1) as f32],
                HOVER_PICK_COLOR,
            )?;
        }
        // MEASURED narwhal3d/ui.py snap marker: SNAP_MARKER_COLOR box of half-width
        // SNAP_MARKER_PX * s (`uiscale.apply` rewrites SNAP_MARKER_PX by the interface
        // scale), the label in SNAP_LABEL_COLOR at
        // (x + h + 4, y + h - 2) y up (ui_core `ui_snap_marker::snap_marker`).
        if let Some(((x, y), label)) = self.marks.snap {
            let c = SNAP_MARKER_COLOR;
            let hs = SNAP_MARKER_PX * s;
            let r = flip([x - hs, y - hs, x + hs, y + hs]);
            l.lines(
                &[
                    r[0], r[1], r[2], r[1], r[2], r[1], r[2], r[3], r[2], r[3], r[0], r[3], r[0],
                    r[3], r[0], r[1],
                ]
                .map(|v| v as f32),
                c,
            )?;
            l.text(
                x + hs + 4.0,
                h - y + hs - 2.0,
                FONT_PX,
                0,
                c,
                label.as_bytes(),
            )?;
        }

        let b = self.bands(width, height);
        if self.chrome.is_some() {
            let bs = narwhal_host_chrome::bar_scale(s);
            draw_status_chips(&mut l, &self.cells(), w, b.status_h, bs, measure)?;
        } else if b.status_h > 0.0 {
            golden::draw_statusbar(&mut l, theme(), &self.cells(), w, 0.0, b.status_h)?;
        }

        // Command line: today's framed two-line console inside the chrome
        // ([`HostUi::encode_console`]), the bare band's plain rows without it.
        let (y0, input_x, snap, text_rows, options) = if self.chrome.is_some() {
            self.encode_console(&mut l, &b, measure)?
        } else {
            let y0 = b.console[1];
            let console_w = b.console[2] - b.console[0];
            let prompt = self.shown_prompt();
            let pieces = prompt_segments(&prompt);
            let mut options = Vec::new();
            let mut segments: Vec<SegmentInput> = pieces
                .iter()
                .map(|(text, tok)| SegmentInput {
                    width: measure(text, FONT_PX),
                    option_index: tok.as_ref().map_or(-1, |t| {
                        options.push(t.clone());
                        options.len() as i64 - 1
                    }),
                    ..Default::default()
                })
                .collect();
            segments.push(SegmentInput {
                width: measure(" ", FONT_PX),
                option_index: -1,
                ..Default::default()
            });
            let input_x = PAD_X + segments.iter().map(|s| s.width).sum::<f64>();
            // An input method's composition draws at the caret, underlined, with the caret
            // after it (OURS: the composition's own cursor is not shown).
            let preedit = self.cmd.preedit().to_string();
            let before_x = measure(&self.cmd.prefix(self.cmd.caret()), FONT_PX);
            let preedit_w = if preedit.is_empty() {
                0.0
            } else {
                measure(&preedit, FONT_PX)
            };
            let caret_x = before_x + preedit_w;
            let sel = self.cmd.selection();
            let (sx0, sx1) = sel.map_or((0.0, 0.0), |(a, b)| {
                (
                    measure(&self.cmd.prefix(a), FONT_PX),
                    measure(&self.cmd.prefix(b), FONT_PX),
                )
            });
            let mut flags = cmdbar::REQ_INPUT_ACTIVE;
            if sel.is_some() {
                flags |= cmdbar::REQ_HAS_SELECTION;
            }
            let params = LayoutParams {
                flags,
                width: console_w,
                height: b.console[3] - b.console[1],
                scale: 1.0,
                line_h: LINE_H,
                pad_x: PAD_X,
                pad_y: PAD_Y,
                history_count: self.history_shown(),
                input_x,
                selection_x0: sx0,
                selection_x1: sx1,
                caret_x,
                ..Default::default()
            };
            let snap = cmdbar::build_snapshot(0, &params, &segments, &[]);
            let mut text_rows = Vec::new();
            for item in &snap.items {
                let (row, origin, text) = match item.kind {
                    cmdbar::ITEM_HISTORY_ROW => (
                        Some(item.index as usize),
                        item.rect[0],
                        self.cmd.transcript()[item.index as usize].clone(),
                    ),
                    cmdbar::ITEM_PROMPT_LINE => (None, input_x, self.cmd.text()),
                    _ => continue,
                };
                let mut prefix = String::new();
                let mut widths = vec![0.0];
                for ch in text.chars() {
                    prefix.push(ch);
                    widths.push(measure(&prefix, FONT_PX));
                }
                text_rows.push((row, origin, widths));
            }
            let at = |r: [f64; 4]| [r[0], r[1] + y0, r[2], r[3] + y0];
            for item in &snap.items {
                let r = at(item.rect);
                match item.kind {
                    cmdbar::ITEM_BACKGROUND => {
                        l.rect(r, token("CONSOLE_BG"))?;
                        l.rect([0.0, r[3] - 1.0, console_w, r[3]], token("CONSOLE_BORDER"))?;
                    }
                    cmdbar::ITEM_HISTORY_ROW => {
                        let line = &self.cmd.transcript()[item.index as usize];
                        if let Some((a, b)) = self.cmd.history_span(item.index as usize) {
                            let prefix = |n| line.chars().take(n).collect::<String>();
                            l.rect(
                                [
                                    r[0] + measure(&prefix(a), FONT_PX),
                                    r[1],
                                    r[0] + measure(&prefix(b), FONT_PX),
                                    r[3],
                                ],
                                token("ACCENT_SOFT"),
                            )?;
                        }
                        let c = token("CONSOLE_TEXT");
                        l.text(r[0], r[1] + BASELINE, FONT_PX, 0, c, line.as_bytes())?;
                    }
                    cmdbar::ITEM_PROMPT_LINE => {
                        let base = r[1] + BASELINE;
                        let mut x = PAD_X;
                        for ((text, tok), seg) in pieces.iter().zip(&segments) {
                            let look = self.option_look(tok.as_deref());
                            let opt = tok.is_some();
                            let px = x;
                            draw_prompt_piece(&mut l, px, base, FONT_PX, text, opt, look, measure)?;
                            x += seg.width;
                        }
                        let c = token("CONSOLE_INPUT");
                        if preedit.is_empty() {
                            l.text(input_x, base, FONT_PX, 0, c, self.cmd.text().as_bytes())?;
                        } else {
                            let k = self.cmd.caret();
                            let all = self.cmd.text();
                            let head = self.cmd.prefix(k);
                            let tail = &all[head.len()..];
                            l.text(input_x, base, FONT_PX, 0, c, head.as_bytes())?;
                            let px = input_x + before_x;
                            l.text(px, base, FONT_PX, 0, c, preedit.as_bytes())?;
                            l.rect([px, base + 2.0, px + preedit_w, base + 3.0], c)?;
                            let tx = px + preedit_w;
                            l.text(tx, base, FONT_PX, 0, c, tail.as_bytes())?;
                        }
                    }
                    cmdbar::ITEM_SELECTION_RECT => l.rect(r, token("ACCENT_SOFT"))?,
                    cmdbar::ITEM_CARET_RECT => {
                        // The composition starts before the preedit the caret follows.
                        self.ime_caret = Some([r[0] - preedit_w, r[1], r[2] - preedit_w, r[3]]);
                        l.rect(r, token("CONSOLE_INPUT"))?
                    }
                    _ => {}
                }
            }
            (y0, input_x, snap, text_rows, options)
        };
        // Completion popup: rising from the top of the bare band, or dropping below the
        // chrome's console (list coordinates, so its rows run downwards).
        let chrome = self.chrome.is_some();
        let band_top = if chrome { y0 } else { h - band_height() as f64 };
        let popup = (!self.completions.is_empty()).then(|| {
            let entries: Vec<CompletionEntryInput> = self
                .completions
                .iter()
                .map(|n| CompletionEntryInput {
                    label_width: measure(n, FONT_PX),
                    flags: if n.is_empty() {
                        0
                    } else {
                        completion::COMP_CLICKABLE
                    },
                    reserved: 0,
                })
                .collect();
            let p = match self.completion_pane_area(h) {
                // MEASURED ui.py `_publish_completion_overlay`: the list hangs from the top
                // of the top-row panes at their left edge, a fixed 260 px wide, rows of
                // cmdbar.LINE_H, pad_x 12 / pad_y 3, at most 12 rows, clamp_highlight only.
                // MEASURED run6 cmdline_editing 12 at 2560 x 1348 (scale 1.3): rows 21 px
                // and 17 px text, the width still 260 px -- Blender scales the row and the
                // font with the interface scale, not the fixed overlay width.
                Some((x0, top, usable)) if chrome => CompletionLayoutParams {
                    flags: completion::REQ_CLAMP_HIGHLIGHT,
                    anchor_x: x0,
                    anchor_y: top,
                    bounds_x: x0,
                    bounds_y: top - usable,
                    bounds_width: COMPLETION_OVERLAY_WIDTH,
                    bounds_height: usable,
                    scale: 1.0,
                    line_h: COMPLETION_LINE_H * self.chrome_state.scale,
                    pad_x: 12.0,
                    pad_y: 3.0 * self.chrome_state.scale,
                    min_width: COMPLETION_OVERLAY_WIDTH,
                    max_rows: MAX_COMPLETIONS as u64,
                    highlighted_index: self.highlight as i64,
                    ..Default::default()
                },
                _ => CompletionLayoutParams {
                    flags: completion::REQ_AUTO_WIDTH
                        | completion::REQ_CLAMP_X
                        | completion::REQ_CLAMP_HIGHLIGHT,
                    anchor_x: input_x - 6.0,
                    anchor_y: band_top,
                    bounds_width: w,
                    bounds_height: band_top,
                    scale: 1.0,
                    line_h: LINE_H,
                    pad_x: 6.0,
                    min_width: 120.0,
                    max_rows: MAX_COMPLETIONS as u64,
                    highlighted_index: self.highlight as i64,
                    ..Default::default()
                },
            };
            completion::build_snapshot(0, &p, &entries)
        });
        // The bare band draws its list here; the chrome's floats over the panels and
        // panes, so it draws last (below).
        if let Some(p) = popup
            .as_ref()
            .filter(|_| !chrome && !self.completions_hidden)
        {
            for item in &p.items {
                let r = flip(item.rect);
                match item.kind {
                    completion::ITEM_BACKDROP => l.rect(r, token("CONSOLE_BG"))?,
                    completion::ITEM_ROW if item.flags & completion::ITEM_FLAG_CLICKABLE != 0 => {
                        if item.flags & completion::ITEM_FLAG_HIGHLIGHTED != 0 {
                            l.rect(r, token("ACCENT_SOFT"))?;
                        }
                        let name = &self.completions[item.index as usize];
                        let c = token("CONSOLE_TEXT");
                        l.text(r[0] + 6.0, r[1] + BASELINE, FONT_PX, 0, c, name.as_bytes())?;
                    }
                    _ => {}
                }
            }
        }
        self.layout = Some(Layout {
            height,
            cmd: snap,
            text_rows,
            options,
            popup,
        });
        // The AI approval card over the viewports.
        if let Some(text) = &self.review {
            let [card, allow, deny] = self.review_rects(width, height);
            let r = |q: [f64; 4]| flip([q[0], q[1], q[0] + q[2], q[1] + q[3]]);
            l.rect(r(card), token("CONSOLE_BG"))?;
            let base = h - (card[1] + 22.0);
            // #1601: one draw call per line (the painter has no multi-line text);
            // `review_rects` has already grown the card to fit them.
            for (i, line) in text.lines().enumerate() {
                if i >= REVIEW_MAX_LINES {
                    break;
                }
                l.text(
                    card[0] + 12.0,
                    base - i as f64 * REVIEW_LINE_H,
                    FONT_PX,
                    0,
                    token("CONSOLE_TEXT"),
                    line.as_bytes(),
                )?;
            }
            for (q, label, tok) in [(allow, "Allow", "ACCENT"), (deny, "Deny", "CONSOLE_BORDER")] {
                l.rect(r(q), token(tok))?;
                let tx = q[0] + (q[2] - measure(label, FONT_PX)) / 2.0;
                l.text(
                    tx,
                    h - (q[1] + 17.0),
                    FONT_PX,
                    0,
                    token("CONSOLE_INPUT"),
                    label.as_bytes(),
                )?;
            }
        }
        // An open menu covers the autocomplete list (MEASURED run7 menus_open 09: today
        // draws the File menu over it), so then the list goes under the chrome.
        let menu_open = self
            .chrome
            .as_ref()
            .is_some_and(|c| c.open_menu().is_some());
        if chrome && !self.completions_hidden && menu_open {
            self.draw_completion_list(&mut l)?;
        }
        // The chrome last, so its dropdowns cover everything else.
        if let Some(c) = self.chrome.as_mut() {
            c.layout(width, height, &self.chrome_state, measure, &mut l)?;
        }
        // The selection rectangle. MEASURED narwhal3d/ui.py (point marker draw, `drag`):
        // a translucent fill (SELECTION_RECT_FILL_ALPHA) then a SELECTION_RECT_STROKE_PX
        // stroke, blue for Window and green for Crossing (right to left).
        if let Some([x0, y0, x1, y1]) = self.sel_rect {
            let t = SELECTION_RECT_STROKE_PX;
            let (a, b) = (x0.min(x1), x0.max(x1));
            let (c, d) = (y0.min(y1), y0.max(y1));
            let stroke = if x1 < x0 {
                CROSSING_RECT_COLOR
            } else {
                WINDOW_RECT_COLOR
            };
            l.blend(true)?;
            l.rect(
                flip([a, c, b, d]),
                [stroke[0], stroke[1], stroke[2], SELECTION_RECT_FILL_ALPHA],
            )?;
            for q in [
                [a, c, b, c + t],
                [a, d - t, b, d],
                [a, c, a + t, d],
                [b - t, c, b, d],
            ] {
                l.rect(flip(q), stroke)?;
            }
        }
        // The command-name autocomplete list, floating over the panes and panels
        // (MEASURED ui.py `draw_completion_overlay`: MENU_BG backdrop; the highlighted
        // row filled ACCENT with white text; other names CMD_COMPLETION; the divider
        // row left blank; text 12 px in from the row's left at 3 px above its bottom).
        if chrome && !self.completions_hidden && !menu_open {
            self.draw_completion_list(&mut l)?;
        }
        // The Patch/BlendSrf tool window floats over everything while running.
        self.draw_patch_tool(&mut l, width, height)?;
        // The "Choose object" menu, over the chrome.
        if let (Some((_, rows)), Some((frame, boxes, off))) =
            (&self.choose_popup, self.choose_layout())
        {
            let r = |q: [f64; 4]| flip([q[0], q[1], q[0] + q[2], q[1] + q[3]]);
            l.rect(r(frame), token("CONSOLE_BG"))?;
            let ps = self.chrome_state.scale;
            l.clip_push(
                frame[0] as i32,
                (h - frame[1] - frame[3]) as i32,
                frame[2].ceil() as i32,
                frame[3].ceil() as i32,
            )?;
            let look = self.menu_look().cloned();
            if let Some(look) = &look {
                self.draw_menu_rows(&mut l, h, rows, &boxes, frame, look, measure)?;
            }
            for (k, label) in rows.iter().enumerate() {
                if look.is_some() {
                    break;
                }
                let q = boxes[k];
                if q[1] + q[3] <= frame[1] || q[1] >= frame[1] + frame[3] {
                    continue;
                }
                if label == POPUP_SEPARATOR {
                    let m = q[1] + q[3] / 2.0;
                    l.rect(
                        r([q[0] + 6.0 * ps, m, q[2] - 12.0 * ps, ps.round().max(1.0)]),
                        token("CONSOLE_BORDER"),
                    )?;
                    continue;
                }
                if let Some(head) = label.strip_prefix(POPUP_HEADER) {
                    // MEASURED today's caption menu: the view name, smaller and muted,
                    // left of the item column.
                    l.text(
                        q[0] + 8.0 * ps,
                        h - (q[1] + 15.0 * ps),
                        (FONT_PX - 1.0) * ps,
                        0,
                        token("TEXT_DISABLED"),
                        head.as_bytes(),
                    )?;
                    continue;
                }
                let (label, greyed) = match label.strip_prefix(POPUP_GREYED) {
                    Some(rest) => (rest, true),
                    None => (label.as_str(), false),
                };
                // MEASURED shell_popup.py theme / ui_core popup_paint_snapshot: the
                // hovered row fills in ACCENT with its label in BAR_TEXT_STRONG;
                // disabled rows use TEXT_DISABLED and do not highlight.
                let ink = if greyed {
                    token("TEXT_DISABLED")
                } else if self.marks.choose_hover == Some(k) {
                    l.rect(r(q), token("ACCENT"))?;
                    token("BAR_TEXT_STRONG")
                } else {
                    token("CONSOLE_TEXT")
                };
                l.text(
                    q[0] + 10.0 * ps,
                    h - (q[1] + 16.0 * ps),
                    FONT_PX * ps,
                    0,
                    ink,
                    label.as_bytes(),
                )?;
            }
            l.clip_pop()?;
            if let (Some(look), Some((k, tip, x))) = (&look, &self.menu_tip) {
                if let Some(q) = boxes.get(*k) {
                    self.draw_menu_tip(&mut l, h, *q, *x, tip, measure)?;
                    let _ = look;
                }
            }
            // A scrolling popup shows its position (OURS: a thin bar at the right edge).
            let total = boxes.last().map_or(0.0, |q| q[1] + q[3] + off - frame[1]);
            if total > frame[3] + 0.5 {
                let bar_h = (frame[3] * frame[3] / total).max(8.0 * ps);
                let y0 = frame[1] + off / (total - frame[3]) * (frame[3] - bar_h);
                let bw = 3.0 * ps;
                l.rect(
                    r([frame[0] + frame[2] - bw - ps, y0, bw, bar_h]),
                    token("CONSOLE_BORDER"),
                )?;
            }
        }
        // The Properties picker, over the chrome.
        if let Some((at, rows)) = &self.prop_popup {
            let r = |q: [f64; 4]| flip([q[0], q[1], q[0] + q[2], q[1] + q[3]]);
            let last = layer_popup::menu_row(*at, rows.len().saturating_sub(1));
            let frame = [at[0], at[1], last[2], last[1] + last[3] - at[1]];
            l.rect(r(frame), token("CONSOLE_BG"))?;
            for (k, (label, swatch)) in rows.iter().enumerate() {
                let q = layer_popup::menu_row(*at, k);
                let ink = self.popup_row_ink(&mut l, r(q), k)?;
                let mut tx = q[0] + 10.0;
                if let Some(c) = swatch {
                    let sw = [q[0] + 8.0, q[1] + 5.0, 14.0, q[3] - 10.0];
                    let rgba = [
                        c[0] as f64 / 255.0,
                        c[1] as f64 / 255.0,
                        c[2] as f64 / 255.0,
                        1.0,
                    ];
                    l.rect(r(sw), rgba)?;
                    tx += 20.0;
                }
                l.text(tx, h - (q[1] + 16.0), FONT_PX, 0, ink, label.as_bytes())?;
            }
        }
        // The Osnap popup, over the chrome.
        if let Some((at, rows)) = &self.osnap_popup {
            let r = |q: [f64; 4]| flip([q[0], q[1], q[0] + q[2], q[1] + q[3]]);
            let last = layer_popup::menu_row(*at, rows.len().saturating_sub(1));
            let frame = [at[0], at[1], last[2], last[1] + last[3] - at[1]];
            l.rect(r(frame), token("CONSOLE_BG"))?;
            for (k, (label, on)) in rows.iter().enumerate() {
                let q = layer_popup::menu_row(*at, k);
                let text = format!("{} {label}", if *on { "[x]" } else { "[ ]" });
                let ink = self.popup_row_ink(&mut l, r(q), k)?;
                l.text(
                    q[0] + 10.0,
                    h - (q[1] + 16.0),
                    FONT_PX,
                    0,
                    ink,
                    text.as_bytes(),
                )?;
            }
        }
        // Today's status-pane tooltip (MEASURED hover_tips 01 at 2560 x 1348, scale 1.3:
        // a white box starting 38 px left of the pointer).
        if let (Some((px, _)), true) = (self.status_tip, self.chrome.is_some()) {
            let k = narwhal_host_chrome::bar_scale(s);
            let font = 12.0 * k;
            let tw = measure(STATUS_TIP, font);
            let x0 = (px - 29.0 * k).max(0.0);
            let x1 = (x0 + tw + 16.0 * k).min(w);
            // MEASURED pair hover_tips 01: 30 px tall, its foot 3 px into the bar.
            let y0 = (b.status_h - 2.3 * k).max(0.0);
            let y1 = y0 + 23.0 * k;
            l.rect([x0, y0, x1, y1], token("MENU_BG"))?;
            l.text(
                x0 + 8.0 * k,
                y0 + 7.5 * k,
                font,
                0,
                token("TEXT"),
                STATUS_TIP.as_bytes(),
            )?;
        }
        // A modal dialog over everything.
        let (theme, scale) = (self.chrome_state.theme, self.chrome_state.scale);
        if let Some(d) = self.dialog.as_mut() {
            d.paint(&mut l, width, height, theme, scale, measure)?;
        }
        self.skipped_items = l.skipped();
        if l.skipped() > 0 && !self.skip_logged {
            self.skip_logged = true;
            eprintln!(
                "[narwhal-host] ui draw list: left out {} element(s) with invalid coordinates",
                l.skipped()
            );
        }
        l.finish()
    }
}

/// Paints the UI over an already rendered frame.
pub struct Overlay {
    painter: Painter,
}

impl Overlay {
    pub fn new(gpu: &Gpu, format: wgpu::TextureFormat) -> Result<Self, String> {
        let fonts = FontSet::bundled().map_err(|e| format!("ui fonts: {e:?}"))?;
        Ok(Self {
            painter: Painter::new(&gpu.device, &gpu.queue, format, fonts),
        })
    }

    /// Loads the chrome's packaged toolbar and panel icons (ids from
    /// `narwhal_host_chrome::ICON_ID_BASE`); returns how many loaded. The folder is
    /// `NARWHAL_ICONS_DIR`, else the packaged `narwhal3d/icons` above the executable, else
    /// the source tree's.
    pub fn register_icons(&mut self, gpu: &Gpu, ui: &mut HostUi) -> usize {
        let Some(chrome) = ui.chrome.as_mut() else {
            return 0;
        };
        let exe = std::env::current_exe().ok();
        let dir = crate::packaged::icons_dir(
            std::env::var_os("NARWHAL_ICONS_DIR"),
            exe.as_deref(),
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
        );
        chrome.register_icons(&mut self.painter, &gpu.device, &gpu.queue, &dir)
    }

    /// Registers the images the host queued ([`HostUi::pending_images`]).
    pub fn register_pending(&mut self, gpu: &Gpu, ui: &mut HostUi) {
        for (id, w, h, px) in std::mem::take(&mut ui.pending_images) {
            if self
                .painter
                .register_image(&gpu.device, &gpu.queue, id, w, h, &px)
                .is_err()
            {
                // A refused image must never fail the frame: its tile goes plain.
                ui.failed_images.insert(id);
                for a in &mut ui.chrome_state.library.assets {
                    if a.image == Some(id) {
                        a.image = None;
                    }
                }
            }
        }
    }

    pub fn list(&mut self, ui: &mut HostUi, width: u32, height: u32) -> Result<PaintList, String> {
        let painter = &mut self.painter;
        let shaped = painter.shapes();
        let mut measured = 0usize;
        let mut measure = |t: &str, px: f64| {
            measured += 1;
            painter.measure(0, px as f32, t).unwrap_or(0.0) as f64
        };
        let t = crate::perf::span("ov:encode");
        let bytes = ui
            .encode(width, height, &mut measure)
            .map_err(|e| format!("ui draw list: {e:?}"))?;
        drop(t);
        crate::perf::counts(
            "n:encode",
            &[
                ("measured", measured),
                ("shaped", (self.painter.shapes() - shaped) as usize),
                ("bytes", bytes.len()),
            ],
        );
        let _t = crate::perf::span("ov:compose");
        Self::compose(ui, &bytes)
    }

    /// Gizmo bytes pass through the same validated painter decoder as the chrome.
    pub fn compose(ui: &HostUi, bytes: &[u8]) -> Result<PaintList, String> {
        let mut list = decode_v4(bytes).map_err(|e| format!("ui decode: {e:?}"))?;
        let mut ops = Vec::new();
        for (_, gizmo) in &ui.view_gizmos {
            ops.extend(gizmo.list()?.ops);
        }
        ops.append(&mut list.ops);
        list.ops = ops;
        Ok(list)
    }

    /// Paints into `view` (`width` x `height`, the painter's format), loading what the
    /// viewport pass left there.
    pub fn paint(
        &mut self,
        dev: &Gpu,
        ui: &mut HostUi,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        let list = self.prepare(dev, ui, width, height)?;
        self.paint_list(dev, view, &list)
    }

    /// The overlay's CPU half (images registered, the paint list built): it needs no
    /// target, so a frame builds it before it waits for a window image (OURS).
    pub fn prepare(
        &mut self,
        dev: &Gpu,
        ui: &mut HostUi,
        width: u32,
        height: u32,
    ) -> Result<PaintList, String> {
        self.register_pending(dev, ui);
        self.list(ui, width, height)
    }

    /// Paints a [`Overlay::prepare`]d list into `view`.
    pub fn paint_list(
        &mut self,
        dev: &Gpu,
        view: &wgpu::TextureView,
        list: &PaintList,
    ) -> Result<(), String> {
        let _t = crate::perf::span("ov:paint");
        let mut enc = dev.device.create_command_encoder(&Default::default());
        let st = self
            .painter
            .paint(&dev.device, &dev.queue, &mut enc, view, list, None)
            .map_err(|e| format!("ui paint: {e:?}"))?;
        let _s = crate::perf::span("ov:submit");
        dev.queue.submit([enc.finish()]);
        drop(_s);
        crate::perf::counts(
            "n:overlay",
            &[
                ("ops", st.ops),
                ("vertices", st.vertices),
                ("glyph_runs", st.glyph_runs),
                ("text_prepared", st.text_prepared),
                ("vertex_bytes", st.vertex_bytes_written),
            ],
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Gumball drag of many objects marks tens of thousands of moved segments: they
    /// go in a few line records (one per segment overran the draw list's record bound),
    /// carrying the same vertices in the same order.
    #[test]
    fn many_segments_fit_the_draw_list() {
        use narwhal_ui_core::draw_list::{DrawListError, MAX_RECORDS};
        let segs: Vec<[(f64, f64); 2]> = (0..MAX_RECORDS + 10)
            .map(|k| {
                let x = (k % 900) as f64;
                [(x, 10.0), (x + 3.0, 20.0 + (k % 7) as f64)]
            })
            .collect();
        let mut one_each = DrawList::new(1000, 800, 1).unwrap();
        let per_segment = segs.iter().try_for_each(|[(x0, y0), (x1, y1)]| {
            one_each.lines(
                &[
                    *x0 as f32,
                    (800.0 - y0) as f32,
                    *x1 as f32,
                    (800.0 - y1) as f32,
                ],
                [1.0; 4],
            )
        });
        assert_eq!(
            per_segment,
            Err(DrawListError::Bound),
            "fixture: past the bound"
        );
        let mut batched = DrawList::new(1000, 800, 1).unwrap();
        segment_lines(&mut batched, &segs, 800.0, [1.0; 4]).unwrap();
        // The same vertices as the per-segment records for a short run.
        let few = &segs[..SEGMENTS_PER_RECORD];
        let mut a = DrawList::new(1000, 800, 1).unwrap();
        segment_lines(&mut a, few, 800.0, [1.0; 4]).unwrap();
        let mut b = DrawList::new(1000, 800, 1).unwrap();
        let xy: Vec<f32> = few
            .iter()
            .flat_map(|[(x0, y0), (x1, y1)]| {
                [
                    *x0 as f32,
                    (800.0 - y0) as f32,
                    *x1 as f32,
                    (800.0 - y1) as f32,
                ]
            })
            .collect();
        b.lines(&xy, [1.0; 4]).unwrap();
        assert_eq!(a.finish().unwrap(), b.finish().unwrap());
        assert!(batched.finish().is_ok());
    }

    #[test]
    fn the_osnap_panel_lists_today_s_rows() {
        let mut st = narwhal_host_snaps::Settings::default();
        st.set(narwhal_host_snaps::Mode::Near, true);
        let rows = osnap_panel_rows(&st);
        let labels: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(
            labels,
            [
                "End", "Near", "Point", "Mid", "Cen", "Int", "Perp", "Tan", "Quad", "Knot",
                "Vertex *", "Project", "Disable"
            ]
        );
        let all = osnap_rows(&st);
        for (label, on, k) in &rows {
            assert_eq!(all[*k].1, *on, "{label}");
        }
        assert!(rows[1].1, "Near is on");
    }

    #[test]
    fn the_status_bar_starts_like_today() {
        let ui = HostUi::new();
        let cells = ui.cells();
        let text = |id: &str| {
            let c = cells.iter().find(|c| c["id"] == id).unwrap();
            (
                c["text"].as_str().unwrap().to_string(),
                c["active"].as_bool().unwrap(),
            )
        };
        assert_eq!(text("auto_cplane"), ("Auto CPlane (CPlane)".into(), false));
        assert_eq!(text("info").0, "Info");
    }

    #[test]
    fn choose_popups_are_200_wide_scale_and_scroll_past_80_percent() {
        let rows: Vec<String> = (0..40).map(|k| format!("Row {k}")).collect();
        // MEASURED ui_core popup.rs: at least 200 logical px, scaled.
        assert_eq!(choose_rows([0.0, 0.0], &rows, 1.0)[0][2], 200.0);
        let r2 = choose_rows([0.0, 0.0], &rows, 2.0);
        assert_eq!((r2[0][2], r2[0][3]), (400.0, 2.0 * layer_popup::MENU_ROW_H));
        // 40 rows x 22 = 880 px, taller than 80 % of 800: fits at 640 and scrolls.
        let mut ui = HostUi {
            win_h: 800.0,
            ..Default::default()
        };
        let at = choose_fit([10.0, 500.0], &rows, 1280, 800, 1.0);
        assert_eq!(at[1], 800.0 - 4.0 - 640.0);
        ui.choose_popup = Some((at, rows.clone()));
        let (f, boxes, off) = ui.choose_layout().unwrap();
        assert_eq!((f[3], off), (640.0, 0.0));
        assert_eq!(boxes[0][1], at[1]);
        // Rows below the frame are not hit; the wheel scrolls them in.
        let below = boxes[35];
        assert_eq!(ui.choose_row_at(below[0] + 5.0, below[1] + 5.0), None);
        let (cx, cy) = (f[0] + 5.0, f[1] + 5.0);
        assert!(ui.choose_wheel(cx, cy, -100.0));
        let (_, boxes, off) = ui.choose_layout().unwrap();
        assert_eq!(off, 880.0 - 640.0, "clamped at the end");
        let last = boxes[39];
        assert_eq!(last[1] + last[3], f[1] + f[3]);
        assert_eq!(ui.choose_row_at(last[0] + 5.0, last[1] + 5.0), Some(39));
        assert!(
            !ui.choose_wheel(f[0] + f[2] + 5.0, cy, 1.0),
            "off the popup"
        );
        // A new popup starts at the top.
        ui.choose_popup = Some(([20.0, 20.0], rows));
        assert_eq!(ui.choose_layout().unwrap().2, 0.0);
    }

    /// 7 px per character: enough for layout tests.
    fn mono(t: &str, _: f64) -> f64 {
        t.chars().count() as f64 * 7.0
    }

    #[test]
    fn prompt_segments_split_options_and_values() {
        let s = prompt_segments("Start of line ( BothSides=No  Normal ):");
        let toks: Vec<_> = s.iter().filter_map(|(_, t)| t.clone()).collect();
        assert_eq!(toks, ["BothSides", "Normal"]);
        let joined: String = s.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(joined, "Start of line ( BothSides=No  Normal ):");
        assert_eq!(prompt_segments("Command:"), vec![("Command:".into(), None)]);
    }

    #[test]
    fn activation_letters_follow_the_resolver_and_pick_their_option() {
        let toks: Vec<String> = [
            "Deformable",
            "Vertical",
            "2Point",
            "3Point",
            "Tangent",
            "AroundCurve",
            "FitPoints",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        // MEASURED 0.4.4 comment: 2Point->P, 3Point->O (P taken).
        assert_eq!(
            option_keys(&toks),
            [
                Some(0),
                Some(0),
                Some(1),
                Some(2),
                Some(0),
                Some(0),
                Some(0)
            ]
        );
        let p = "Rotate the camera ( Down Left Right Up ). Press Enter when done:";
        assert_eq!(option_for_key(p, "l").as_deref(), Some("Left"));
        assert_eq!(option_for_key(p, " U ").as_deref(), Some("Up"));
        assert_eq!(option_for_key(p, "x"), None);
        assert_eq!(option_for_key(p, "Le"), None);
        assert_eq!(option_for_key("Number <3>:", "a"), None);
        let draw = |look: OptionLook| {
            let mut l = DrawList::new(400, 100, 1).unwrap();
            draw_prompt_piece(&mut l, 10.0, 20.0, 12.0, "Down", true, look, &mut mono).unwrap();
            l.finish().unwrap()
        };
        let rest = draw(OptionLook::default());
        assert_ne!(
            rest,
            draw(OptionLook {
                key: Some(0),
                ..Default::default()
            })
        );
        let amber = option_key_color().map(|c| c as f32);
        let keyed = draw(OptionLook {
            key: Some(0),
            ..Default::default()
        });
        let ops = narwhal_ui_paint_wgpu::decode_v4(&keyed).unwrap().ops;
        assert!(
            ops.iter().any(
                |o| matches!(o, narwhal_ui_paint_wgpu::PaintOp::Text { text, color, .. }
                if text == "D" && (0..3).all(|i| (color[i] - amber[i]).abs() < 1e-3))
            ),
            "the activation letter is amber: {ops:?}"
        );
        assert_ne!(
            rest,
            draw(OptionLook {
                active: true,
                ..Default::default()
            })
        );
        assert_ne!(
            draw(OptionLook {
                active: true,
                ..Default::default()
            }),
            draw(OptionLook {
                hovered: true,
                ..Default::default()
            })
        );
    }

    #[test]
    fn every_bracketed_option_list_is_clickable() {
        let toks = |p: &str| -> Vec<String> {
            prompt_segments(p)
                .into_iter()
                .filter_map(|(_, t)| t)
                .collect()
        };
        let joined =
            |p: &str| -> String { prompt_segments(p).into_iter().map(|(t, _)| t).collect() };
        for p in [
            "Center of rotation ( Copy=Yes )",
            "Model units <Millimeters>: ( AbsoluteTolerance )",
            "Select points: ( ... )",
        ] {
            assert_eq!(joined(p), p);
        }
        assert_eq!(
            joined("Rotate the camera ( Down Left Right Up ). Press Enter when done:"),
            "Rotate the camera ( Down  Left  Right  Up ). Press Enter when done:"
        );
        assert_eq!(toks("Center of rotation ( Copy=Yes )"), ["Copy"]);
        assert_eq!(
            toks("Rotate the camera ( Down Left Right Up ). Press Enter when done:"),
            ["Down", "Left", "Right", "Up"]
        );
        assert!(toks("Select points: ( ... )").is_empty());
    }

    #[test]
    fn option_states_and_default_draw_differently() {
        let draw = |text: &str, opt: bool, look: OptionLook| {
            let mut l = DrawList::new(400, 100, 1).unwrap();
            draw_prompt_piece(&mut l, 10.0, 20.0, 12.0, text, opt, look, &mut mono).unwrap();
            l.finish().unwrap()
        };
        let rest = draw("Copy=Yes", true, OptionLook::default());
        let hover = draw(
            "Copy=Yes",
            true,
            OptionLook {
                hovered: true,
                pressed: false,
                ..Default::default()
            },
        );
        let press = draw(
            "Copy=Yes",
            true,
            OptionLook {
                hovered: true,
                pressed: true,
                ..Default::default()
            },
        );
        assert_ne!(rest, hover);
        assert_ne!(hover, press);
        assert_ne!(rest, draw("Copy=Yes", false, OptionLook::default()));
        // The current value is not drawn in the option colour.
        let flat = {
            let mut l = DrawList::new(400, 100, 1).unwrap();
            l.text(10.0, 20.0, 12.0, 0, token("ACCENT"), b"Copy=")
                .unwrap();
            l.text(10.0 + 35.0, 20.0, 12.0, 0, token("ACCENT"), b"Yes")
                .unwrap();
            l.finish().unwrap()
        };
        assert_ne!(rest, flat);
        // At rest there is no box and no underline: text only.
        let ops = narwhal_ui_paint_wgpu::decode_v4(&rest).unwrap().ops;
        assert!(
            ops.iter()
                .all(|o| matches!(o, narwhal_ui_paint_wgpu::PaintOp::Text { .. })),
            "{ops:?}"
        );
        assert_ne!(
            draw("Radius <5>:", false, OptionLook::default()),
            draw("Radius  5 :", false, OptionLook::default())
        );
    }

    #[test]
    fn option_segments_and_completion_rows_hit_what_was_drawn() {
        let mut ui = HostUi::new();
        ui.prompt = Some("Start of line ( BothSides=No  Normal ):".into());
        ui.encode(640, 400, &mut mono).unwrap();
        // "Start of line ( " is 16 chars -> options start at PAD_X + 112.
        let prompt_y = 400.0 - STATUS_H as f64 - PAD_Y - 5.0;
        let click = |ui: &mut HostUi, x| ui.click(x, prompt_y, 640, 400);
        assert_eq!(
            click(&mut ui, PAD_X + 112.0 + 20.0),
            Click::Option("BothSides".into())
        );
        // "BothSides=No" (12) + "  " (2) -> Normal at +98.
        assert_eq!(
            click(&mut ui, PAD_X + 112.0 + 100.0),
            Click::Option("Normal".into())
        );
        assert_eq!(click(&mut ui, PAD_X + 5.0), Click::Band);
        ui.prompt = None;
        ui.completions = vec!["Line".into(), "LineThroughPoints".into()];
        ui.encode(640, 400, &mut mono).unwrap();
        let band_top = 400.0 - band_height() as f64;
        let x = PAD_X + 9.0 * 7.0 + 10.0;
        assert_eq!(
            ui.click(x, band_top - 5.0, 640, 400),
            Click::Completion("Line".into())
        );
        assert_eq!(
            ui.click(x, band_top - LINE_H - 5.0, 640, 400),
            Click::Completion("LineThroughPoints".into())
        );
        assert_eq!(ui.click(x, 50.0, 640, 400), Click::Viewport);
    }

    /// The frame presented before a command that may open a blocking chooser draws no
    /// completion list, yet the list stays laid out so a click on a row still runs it
    /// (today: the list closes when a command starts or a dialog opens).
    #[test]
    fn hidden_completion_list_is_not_drawn_but_still_clicks() {
        let names = |ui: &mut HostUi| -> Vec<String> {
            let list = decode_v4(&ui.encode(640, 400, &mut mono).unwrap()).unwrap();
            list.ops
                .iter()
                .filter_map(|o| match o {
                    narwhal_ui_paint_wgpu::PaintOp::Text { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .filter(|t| t == "Open" || t == "SelOpenCrv")
                .collect()
        };
        let mut ui = HostUi::new();
        ui.completions = vec!["Open".into(), "SelOpenCrv".into()];
        assert_eq!(names(&mut ui).len(), 2, "the list draws normally");
        ui.completions_hidden = true;
        assert!(names(&mut ui).is_empty(), "hidden: no rows drawn");
        let band_top = 400.0 - band_height() as f64;
        let x = PAD_X + 9.0 * 7.0 + 10.0;
        assert!(ui.completion_row_at(x, band_top - 5.0, 400));
        assert!(!ui.completion_row_at(x, 50.0, 400));
        assert_eq!(
            ui.click(x, band_top - 5.0, 640, 400),
            Click::Completion("Open".into())
        );
        // The chrome's floating list (the real app) obeys the same flag.
        let mut ui = HostUi::new();
        ui.enable_chrome(&BTreeSet::new()).unwrap();
        ui.completions = vec!["Open".into(), "SelOpenCrv".into()];
        assert_eq!(names(&mut ui).len(), 2, "the chrome list draws normally");
        ui.completions_hidden = true;
        assert!(names(&mut ui).is_empty(), "hidden: no chrome rows drawn");
    }

    /// An input method's composition draws at the caret, between the typed text before
    /// and after it, underlined; the caret moves past it.
    #[test]
    fn ime_preedit_draws_at_the_caret_underlined() {
        let mut ui = HostUi::new();
        ui.cmd.paste("ab");
        ui.cmd.key(narwhal_ui_core::routing::Key::Left, 0, "");
        ui.cmd.set_preedit("\u{3042}\u{3044}");
        let list = decode_v4(&ui.encode(640, 400, &mut mono).unwrap()).unwrap();
        let texts: Vec<(f32, String)> = list
            .ops
            .iter()
            .filter_map(|o| match o {
                narwhal_ui_paint_wgpu::PaintOp::Text { x, text, .. } => Some((*x, text.clone())),
                _ => None,
            })
            .collect();
        let at = |s: &str| texts.iter().find(|t| t.1 == s).map(|t| t.0).expect(s);
        let (a, p, b) = (at("a"), at("\u{3042}\u{3044}"), at("b"));
        assert_eq!(p - a, 7.0, "after the caret's prefix");
        assert_eq!(b - p, 14.0, "the rest follows the composition");
        let underline = list.ops.iter().any(|o| match o {
            narwhal_ui_paint_wgpu::PaintOp::Rect { rect, .. } => {
                rect[0] == p
                    && (rect[2] - rect[0] - 14.0).abs() < 1e-3
                    && (rect[3] - rect[1]).abs() <= 1.0
            }
            _ => false,
        });
        assert!(underline, "the composition is underlined");
        // I-F10: the IME cursor area starts where the composition starts.
        let r = ui.ime_caret.expect("the IME caret rectangle");
        assert!(
            (r[0] - p as f64).abs() <= 1.0,
            "ime caret {r:?} vs composition at {p}"
        );
        assert!(r[3] > r[1], "{r:?}");
        ui.cmd.set_preedit("");
        let list = decode_v4(&ui.encode(640, 400, &mut mono).unwrap()).unwrap();
        let typed = list.ops.iter().any(
            |o| matches!(o, narwhal_ui_paint_wgpu::PaintOp::Text { text, .. } if text == "ab"),
        );
        assert!(typed, "no composition: the line draws whole");
    }

    /// MEASURED narwhal3d/design.py `theme_name` / `DEFAULT_THEME`: env first (any
    /// case, trimmed), then the saved preference (exact), else Light.
    #[test]
    fn the_theme_is_chosen_like_the_blender_app() {
        use ThemeId::{Dark, Light};
        assert_eq!(resolve_theme(None, None), Light);
        assert_eq!(resolve_theme(Some(""), None), Light);
        assert_eq!(resolve_theme(Some(" DARK "), None), Dark);
        assert_eq!(resolve_theme(Some("dark"), Some("light")), Dark);
        assert_eq!(resolve_theme(Some("light"), Some("dark")), Light);
        assert_eq!(resolve_theme(Some("blue"), Some("dark")), Dark);
        assert_eq!(resolve_theme(None, Some("Dark")), Light);
        assert_eq!(resolve_theme(Some("blue"), Some("x")), Light);
    }

    /// The chrome follows the host theme: the command console's background is the
    /// theme's CONSOLE_BG (narwhal3d/design.py palettes via ui_core theme.rs: light
    /// F7F9FC, dark 262626), and the docked chrome is given the same theme.
    #[test]
    fn the_console_and_chrome_draw_in_the_chosen_theme() {
        for (t, want) in [
            (ThemeId::Light, [0xF7, 0xF9, 0xFC]),
            (ThemeId::Dark, [0x26, 0x26, 0x26]),
        ] {
            TEST_THEME.with(|c| c.set(Some(t)));
            let mut ui = HostUi::new();
            assert_eq!(ui.chrome_state.theme, t);
            let list = decode_v4(&ui.encode(640, 400, &mut mono).unwrap()).unwrap();
            let want = want.map(|v| v as f32 / 255.0);
            let found = list.ops.iter().any(|o| match o {
                narwhal_ui_paint_wgpu::PaintOp::Rect { rect, color } => {
                    rect[2] - rect[0] > 300.0 && (0..3).all(|k| (color[k] - want[k]).abs() < 1e-3)
                }
                _ => false,
            });
            assert!(found, "{t:?}: console background {want:?}");
        }
        TEST_THEME.with(|c| c.set(None));
    }

    fn pane_x(ui: &HostUi, id: &str) -> f64 {
        let cells = ui.cells();
        let spans = golden::statusbar_spans(&cells);
        let k = cells.iter().position(|c| c["id"] == id).unwrap();
        (spans[k].0 + spans[k].1) / 2.0
    }

    #[test]
    fn status_pane_clicks_toggle_modes() {
        let mut ui = HostUi::new();
        let y = 400.0 - STATUS_H as f64 / 2.0;
        for (pane, key, before) in [
            ("grid_snap", "grid_snap", false),
            ("ortho", "ortho", false),
            ("gumball", "gumball", true),
            ("osnap", "osnap", false),
        ] {
            assert_eq!(ui.flag(key), before, "{key}");
            assert_eq!(ui.click(pane_x(&ui, pane), y, 640, 400), Click::Band);
            assert_eq!(ui.flag(key), !before, "{key}");
        }
        assert_eq!(
            ui.click(pane_x(&ui, "smarttrack"), y, 640, 400),
            Click::Band
        );
        assert!(ui
            .cmd
            .transcript()
            .last()
            .unwrap()
            .contains("not implemented"));
        assert_eq!(ui.click(100.0, 100.0, 640, 400), Click::Viewport);
    }

    /// MEASURED ui_core draw_handlers (parity gum/cp 04-point): a point marker is a
    /// POST_PIXEL pass after the POST_VIEW Gumball, so it paints over a Gumball line.
    #[test]
    fn a_point_marker_draws_over_the_gumball() {
        let gpu = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
        let mut overlay = Overlay::new(&gpu, crate::render::UI_FORMAT).unwrap();
        let (w, h) = (200u32, 200u32);
        let mut ui = HostUi::new();
        ui.marks.points = vec![((100.0, 100.0), [0.0, 0.0, 1.0, 1.0], 0)];
        ui.marks.gumball = vec![([1.0, 0.0, 0.0, 1.0], [(60.0, 100.0), (140.0, 100.0)])];
        let t = crate::render::Offscreen::new(&gpu, w, h);
        overlay.paint(&gpu, &mut ui, &t.ui_view, w, h).unwrap();
        let px = t.read(&gpu);
        let at = |x: usize, y: usize| &px[(y * w as usize + x) * 4..(y * w as usize + x) * 4 + 4];
        let p = at(100, 100);
        assert!(
            p[2] > 200 && p[0] < 60,
            "the point is on top of the Gumball: {p:?}"
        );
    }

    /// HiDPI (bug #161): marker sizes, dash lengths and line widths are LOGICAL px;
    /// the host renders them `chrome_state.scale` (the window's scale factor) times
    /// larger in PHYSICAL px. Renders the same marks offscreen -- `Overlay::paint`
    /// into a fresh `render::Offscreen`, read back with `read` (the pattern the
    /// app's mark-pixel tests use; `Scene::render_readback` shows only the 3D view,
    /// never the UI marks) -- at scale 1 and scale 2 and measures the pixels:
    ///   - the point marker's solid square: MARKER_SIZE_PX = 7 is the FULL width
    ///     (`pd::marker` halves it to a +-3.5 half-size); the outline stroke centred
    ///     on the square's boundary overhangs it, so the measured run is
    ///     scale x (7 + 1) = 8 px at scale 1 and 16 px at scale 2 (MEASURED);
    ///   - the control polygon's dashes: POLYGON_DASH_PX / POLYGON_GAP_PX = 4 / 4,
    ///     so the first dash is 4 px long with an 8 px start-to-start period at
    ///     scale 1, 8 px / 16 px at scale 2;
    ///   - a selected sub-object edge: `line_width(3.0)` is 3 px tall at scale 1,
    ///     6 px at scale 2.
    ///
    /// Rasterisation covers whole pixels, so a measured run can be 1 px off its
    /// geometric length; every doubling assertion allows that.
    #[test]
    fn markers_dashes_and_line_widths_double_at_scale_2() {
        let gpu = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
        let mut overlay = Overlay::new(&gpu, crate::render::UI_FORMAT).unwrap();
        let (w, h) = (400u32, 400u32);
        let mut render = |scale: f64| -> Vec<u8> {
            let mut ui = HostUi::new();
            ui.chrome_state.scale = scale;
            // A solid red square marker (Style::Simple = 0), centre (200, 80).
            ui.marks.points = vec![((200.0, 80.0), [1.0, 0.0, 0.0, 1.0], 0)];
            // One dashed control-polygon run at y = 160, clipped to the whole frame.
            ui.marks.polygon = vec![(
                [0.0, 0.0, w as f64, h as f64],
                vec![Some((60.0, 160.0)), Some((340.0, 160.0))],
            )];
            // A selected sub-object edge: 3 logical px wide at y = 240.
            ui.marks.parts = vec![[(60.0, 240.0), (340.0, 240.0)]];
            let t = crate::render::Offscreen::new(&gpu, w, h);
            overlay.paint(&gpu, &mut ui, &t.ui_view, w, h).unwrap();
            t.read(&gpu)
        };
        // Contiguous runs of pixels within 12 of `want` along one scan line:
        // `runs` walks i = 0..n with `pick(i)` giving that pixel's RGBA.
        let runs = |n: u32, pick: &dyn Fn(u32) -> [u8; 4], want: [f64; 3]| -> Vec<(u32, u32)> {
            let mut out = Vec::new();
            let mut start: Option<u32> = None;
            for i in 0..n {
                let p = pick(i);
                let on = (0..3).all(|k| (p[k] as f64 - want[k]).abs() < 12.0);
                match (on, start) {
                    (true, None) => start = Some(i),
                    (true, Some(_)) => {}
                    (false, Some(x0)) => {
                        out.push((x0, i - x0));
                        start = None;
                    }
                    (false, None) => {}
                }
            }
            if let Some(x0) = start {
                out.push((x0, n - x0));
            }
            out
        };
        let px_at = |px: &Vec<u8>, k: usize| [px[k], px[k + 1], px[k + 2], px[k + 3]];
        // The dash colour draws at alpha 0.9 over the transparent target, so its
        // pixels are 0.9 x CONTROL_POLYGON (theme-independent: `token` reads it now).
        let poly = token("CONTROL_POLYGON");
        let poly90: [f64; 3] = [poly[0], poly[1], poly[2]].map(|v| v * 0.9 * 255.0);
        let sel = crate::render::SELECTED.map(|v| v as f64);
        let sel255: [f64; 3] = [sel[0] * 255.0, sel[1] * 255.0, sel[2] * 255.0];
        let red: [f64; 3] = [255.0, 0.0, 0.0];
        let (px1, px2) = (render(1.0), render(2.0));
        // The marker's square on row 80 (the run containing x = 200).
        let marker_width = |px: &Vec<u8>| {
            let rs = runs(w, &|x: u32| px_at(px, ((80 * w + x) as usize) * 4), red);
            rs.into_iter()
                .find(|&(x0, l)| x0 <= 200 && 200 < x0 + l)
                .map(|(_, l)| l)
                .expect("the marker is on row 80")
        };
        // The dashes on row 160: first run length and start-to-start period.
        let dashes =
            |px: &Vec<u8>| runs(w, &|x: u32| px_at(px, ((160 * w + x) as usize) * 4), poly90);
        // The edge's height in column 200 (the run containing y = 240).
        let line_height = |px: &Vec<u8>| {
            let rs = runs(
                300,
                &|y: u32| px_at(px, ((y * w + 200) as usize) * 4),
                sel255,
            );
            rs.into_iter()
                .find(|&(y0, l)| y0 <= 240 && 240 < y0 + l)
                .map(|(_, l)| l)
                .expect("the edge is in column 200")
        };
        let (mw1, mw2) = (marker_width(&px1), marker_width(&px2));
        let (d1, d2) = (dashes(&px1), dashes(&px2));
        let (lh1, lh2) = (line_height(&px1), line_height(&px2));
        assert!(
            d1.len() >= 2 && d2.len() >= 2,
            "the dashes drew: {d1:?} -> {d2:?}"
        );
        // Marker: the fill square is MARKER_SIZE_PX * scale wide (7 / 14) and the
        // outline stroke (width `scale`) overhangs its boundary, so the measured run
        // is scale x (MARKER_SIZE_PX + 1) = 8 / 16 px; +-1 px for whole-pixel
        // rasterisation.
        assert!(
            (7..=9).contains(&mw1),
            "scale 1 marker {mw1} px, expected 8 +- 1"
        );
        assert!(
            (15..=17).contains(&mw2),
            "scale 2 marker {mw2} px, expected 16 +- 1"
        );
        assert!(
            (mw2 as i64 - 2 * mw1 as i64).abs() <= 1,
            "the marker doubles: {mw1} -> {mw2}"
        );
        // Dashes: the first dash 4 -> 8 px and the period (dash + gap = 8 * scale)
        // 8 -> 16 px, each +-1 px for rasterisation.
        let (f1, f2) = (d1[0].1, d2[0].1);
        let (p1, p2) = (d1[1].0 - d1[0].0, d2[1].0 - d2[0].0);
        assert!(
            (4..=5).contains(&f1),
            "scale 1 first dash {f1} px, expected 4 +- 1"
        );
        assert!(
            (7..=9).contains(&f2),
            "scale 2 first dash {f2} px, expected 8 +- 1"
        );
        assert!(
            (f2 as i64 - 2 * f1 as i64).abs() <= 1,
            "the first dash doubles: {f1} -> {f2}"
        );
        assert!(
            (p2 as i64 - 2 * p1 as i64).abs() <= 1,
            "the dash period doubles: {p1} -> {p2}"
        );
        // Line width: 3 px at scale 1 (`line_width(3.0 * 1)`), 6 px at scale 2.
        assert!(
            (2..=4).contains(&lh1),
            "scale 1 line {lh1} px, expected 3 +- 1"
        );
        assert!(
            (5..=7).contains(&lh2),
            "scale 2 line {lh2} px, expected 6 +- 1"
        );
        assert!(
            (lh2 as i64 - 2 * lh1 as i64).abs() <= 1,
            "the line width doubles: {lh1} -> {lh2}"
        );
    }

    /// MEASURED narwhal3d/ui.py `interface_scale_for_window` + ui_core `auto_scale`.
    #[test]
    fn interface_scale_follows_today_policy() {
        // Automatic: 1.0 at 1920 x 1048, by the smaller ratio, 0.05 steps.
        assert_eq!(interface_scale(None, None, 1920, 1048), 1.0);
        assert_eq!(interface_scale(None, None, 2560, 1348), 1.3);
        assert_eq!(interface_scale(None, None, 1280, 800), 0.65);
        assert_eq!(interface_scale(None, Some(0), 3840, 2096), 2.0);
        // MEASURED on a KDE desktop (2560 x 1440 logical at 140 %): through the
        // welcome both today's Blender runtime and the native host run on Xwayland in a
        // 3584 x 1887 physical window -- today's effective Blender scale is 1.79
        // (`system.ui_scale`, view 0.9 at 129 dpi), the native host's 1.8. Launched on
        // Wayland directly the same window is 2560 x 1348 logical at 1.3 (x 1.4 = 1.82).
        assert_eq!(interface_scale(None, None, 3584, 1887), 1.8);
        // A saved percent wins over Automatic; the environment wins over both.
        assert_eq!(interface_scale(None, Some(150), 1280, 800), 1.5);
        assert_eq!(interface_scale(Some("1.25"), Some(150), 1280, 800), 1.25);
        assert_eq!(interface_scale(Some("9"), None, 1280, 800), 2.5);
        assert_eq!(interface_scale(Some("big"), None, 2560, 1348), 1.3);
        // A window that follows the policy re-scales its chrome on resize.
        let mut ui = HostUi::new();
        ui.chrome_state.scale = 1.0;
        ui.follow_interface_scale = true;
        ui.apply_interface_scale(2560, 1348);
        if std::env::var(UI_SCALE_ENV).is_err() {
            assert_eq!(ui.chrome_state.scale, 1.3);
        }
        let pinned = ui.chrome_state.scale;
        ui.follow_interface_scale = false;
        ui.apply_interface_scale(1280, 800);
        assert_eq!(
            ui.chrome_state.scale, pinned,
            "a pinned scale is left alone"
        );
    }

    /// Chip extents `[x0, x1)` MEASURED on today's 2560 x 1348 capture at scale 1.3
    /// (status_popups run0, middle row 1325; Default's outline columns are 526 and 651):
    /// CPlane 5..68, Default 526..652, Grid Snap 662..756, Ortho 766..818, SmartTrack 963..1067, Gumball
    /// 1077..1245, Units cell from 390 (its pressed fill 391..515) and Tolerance from
    /// 1840 to 2113 (pressed fill 1841..2112; its menu frame is 1840..2112, 273 wide).
    #[test]
    fn status_chips_sit_where_today_draws_them() {
        let state = statusbar::screenshot_state();
        let cells = statusbar::layout_cells(
            state.as_object().unwrap(),
            narwhal_host_chrome::metrics::COORDINATE_SLOT_W,
            statusbar::STATUSBAR_UNITS_PER_CHAR,
            &BTreeSet::new(),
        )
        .unwrap();
        let spans = status_chip_spans(&cells, 1.3);
        let at = |id: &str| {
            let k = cells.iter().position(|c| c["id"] == id).unwrap();
            spans[k]
        };
        for (id, want) in [
            ("cplane", (5.0, 68.0)),
            ("layer", (526.0, 652.0)),
            ("grid_snap", (662.0, 756.0)),
            ("ortho", (766.0, 818.0)),
            ("smarttrack", (963.0, 1067.0)),
            ("gumball", (1077.0, 1245.0)),
            ("units", (390.0, 516.0)),
            ("tolerance", (1840.0, 2113.0)),
        ] {
            assert_eq!(at(id), want, "{id} vs today");
        }
    }

    #[test]
    fn a_hovered_status_toggle_draws_lighter() {
        let state = statusbar::screenshot_state();
        let mut cells = statusbar::layout_cells(
            state.as_object().unwrap(),
            narwhal_host_chrome::metrics::COORDINATE_SLOT_W,
            statusbar::STATUSBAR_UNITS_PER_CHAR,
            &BTreeSet::new(),
        )
        .unwrap();
        let draw = |cells: &[Value]| {
            let mut l = DrawList::new(1920, 30, 1).unwrap();
            let mut measure = |t: &str, px: f64| t.chars().count() as f64 * px * 0.5;
            draw_status_chips(&mut l, cells, 1920.0, 30.0, 1.0, &mut measure).unwrap();
            l.finish().unwrap()
        };
        let rest = draw(&cells);
        let k = cells.iter().position(|c| c["id"] == "ortho").unwrap();
        assert_eq!(cells[k]["widget"], "operator");
        cells[k]["hover"] = Value::Bool(true);
        assert_ne!(rest, draw(&cells));
    }

    /// MEASURED today (fresh-eyes #11 pair): the Units / Absolute Tolerance pulldowns
    /// centre their text and arrow in the cell (Units text from x 329 in a 313..412
    /// cell at 1920 px), never left-aligned at the cell's inset.
    #[test]
    fn status_menus_centre_their_text() {
        let state = statusbar::screenshot_state();
        let cells = statusbar::layout_cells(
            state.as_object().unwrap(),
            narwhal_host_chrome::metrics::COORDINATE_SLOT_W,
            statusbar::STATUSBAR_UNITS_PER_CHAR,
            &BTreeSet::new(),
        )
        .unwrap();
        let spans = status_chip_spans(&cells, 1.0);
        let mut l = DrawList::new(1920, 30, 1).unwrap();
        let mut measure = |t: &str, px: f64| t.chars().count() as f64 * px * 0.5;
        draw_status_chips(&mut l, &cells, 1920.0, 30.0, 1.0, &mut measure).unwrap();
        let list = decode_v4(&l.finish().unwrap()).unwrap();
        for id in ["units", "tolerance"] {
            let k = cells.iter().position(|c| c["id"] == id).unwrap();
            let text = cells[k]["text"]
                .as_str()
                .unwrap()
                .trim_end_matches('\u{25be}');
            let (x0, x1) = spans[k];
            let x = list
                .ops
                .iter()
                .find_map(|o| match o {
                    narwhal_ui_paint_wgpu::PaintOp::Text { x, text: t, .. } if t == text => {
                        Some(*x as f64)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{id} text"));
            let w = measure(text, narwhal_host_chrome::metrics::STATUS_FONT)
                + 2.0 * narwhal_host_chrome::metrics::STATUS_ARROW_HALF;
            let centre = x + w / 2.0;
            assert!(
                ((x0 + x1) / 2.0 - centre).abs() <= 1.0,
                "{id}: {x} in {x0}..{x1}"
            );
        }
    }

    /// Today's framed console at scale 1.3: the box inset COMMAND_MARGIN, its newest
    /// history line on the upper row, and the prompt at PROMPT_FONT / input at
    /// CONSOLE_INPUT_FONT.
    #[test]
    fn chrome_console_is_today_framed_box() {
        let mut ui = HostUi::new();
        ui.enable_chrome(&BTreeSet::new()).unwrap();
        ui.chrome_state.scale = 1.3;
        ui.cmd.message("SelNone: Deselect all objects.".to_string());
        let (w, h) = (2560u32, 1348u32);
        let mut sizes = Vec::new();
        let mut m = |t: &str, px: f64| {
            sizes.push(px);
            mono(t, px)
        };
        let list = decode_v4(&ui.encode(w, h, &mut m).unwrap()).unwrap();
        let b = ui.bands(w, h);
        let lay = ui.layout.as_ref().unwrap();
        let boxr = lay
            .cmd
            .items
            .iter()
            .find(|i| i.kind == cmdbar::ITEM_CONSOLE_BOX)
            .expect("framed console box")
            .rect;
        assert_eq!(boxr[0], 6.5);
        assert_eq!(boxr[1], 6.5);
        assert_eq!(boxr[2], w as f64 - 6.5);
        assert_eq!(boxr[3], b.console[3] - b.console[1] - 6.5);
        let rows: Vec<_> = lay
            .cmd
            .items
            .iter()
            .filter(|i| i.kind == cmdbar::ITEM_HISTORY_ROW)
            .collect();
        assert_eq!(rows.len(), 1, "one history line, like today");
        assert!(sizes.iter().any(|&p| (p - 13.0 * 1.3).abs() < 1e-9));
        assert!(sizes.iter().any(|&p| (p - 14.0 * 1.3).abs() < 1e-9));
        // The band around the box is COMMAND_FRAME.
        let frame = [0xCF, 0xD9, 0xE5].map(|v| v as f32 / 255.0);
        let painted = list.ops.iter().any(|o| match o {
            narwhal_ui_paint_wgpu::PaintOp::Rect { rect, color } => {
                rect[2] - rect[0] > 2000.0 && (0..3).all(|k| (color[k] - frame[k]).abs() < 1e-3)
            }
            _ => false,
        });
        assert!(painted || theme() != ThemeId::Light, "COMMAND_FRAME band");
    }
}

#[cfg(test)]
mod command_selection_acceptance {
    use super::*;
    use narwhal_ui_core::routing;

    #[test]
    fn drawn_rows_map_mouse_selection_copy_and_resize() {
        let mut ui = HostUi::new();
        ui.cmd.message("Box");
        ui.cmd.message("Sphere");
        ui.cmd.paste("Circle");
        let mut mono = |s: &str, _: f64| s.chars().count() as f64 * 7.0;
        ui.encode(800, 600, &mut mono).unwrap();
        let point = |ui: &HostUi, kind, index, col: f64, height: u32| {
            let l = ui.layout.as_ref().unwrap();
            let row = l
                .cmd
                .items
                .iter()
                .find(|r| r.kind == kind && (kind != cmdbar::ITEM_HISTORY_ROW || r.index == index))
                .unwrap();
            let origin = l
                .text_rows
                .iter()
                .find(|(r, _, _)| {
                    *r == if kind == cmdbar::ITEM_HISTORY_ROW {
                        Some(index as usize)
                    } else {
                        None
                    }
                })
                .unwrap()
                .1;
            (
                origin + col * 7.0,
                height as f64
                    - ui.bands(800, height).console[1]
                    - (row.rect[1] + row.rect[3]) / 2.0,
            )
        };
        let (x, y) = point(&ui, cmdbar::ITEM_PROMPT_LINE, 0, 3.0, 600);
        assert!(ui.command_pointer(x, y, 600, false));
        let (x, y) = point(&ui, cmdbar::ITEM_PROMPT_LINE, 0, 6.0, 600);
        assert!(ui.command_pointer(x, y, 600, true));
        ui.cmd.pointer_release();
        ui.encode(420, 720, &mut mono).unwrap();
        assert_eq!(ui.cmd.caret(), 6);
        assert_eq!(ui.cmd.selection(), Some((3, 6)));
        assert_eq!(
            ui.key(Key::C, routing::CTRL, "c"),
            Action::Clipboard("cle".into())
        );
        // The bare (no chrome) band shows one history row: the newest, "Sphere".
        let (x, y) = point(&ui, cmdbar::ITEM_HISTORY_ROW, 1, 1.0, 720);
        assert!(ui.command_pointer(x, y, 720, false));
        let (x, y) = point(&ui, cmdbar::ITEM_HISTORY_ROW, 1, 6.0, 720);
        assert!(ui.command_pointer(x, y, 720, true));
        ui.cmd.pointer_release();
        let painted = ui.encode(420, 720, &mut mono).unwrap();
        assert!(!painted.is_empty());
        assert_eq!(
            ui.key(Key::C, routing::CTRL, "c"),
            Action::Clipboard("phere".into())
        );
    }
}

#[cfg(test)]
mod recall_acceptance {
    use super::*;
    #[test]
    fn recalled_prefix_does_not_steal_next_history_arrow() {
        let mut ui = HostUi::new();
        ui.cmd.set_last("Box");
        ui.cmd.set_last("Sphere");
        ui.key(Key::Up, 0, "");
        assert_eq!(ui.cmd.text(), "Sphere");
        ui.completions = vec!["Sphere".into(), "SphereOther".into()];
        ui.key(Key::Up, 0, "");
        assert_eq!(ui.cmd.text(), "Box");
        ui.key(Key::Down, 0, "");
        ui.key(Key::Down, 0, "");
        assert_eq!(ui.cmd.text(), "");
    }
}
