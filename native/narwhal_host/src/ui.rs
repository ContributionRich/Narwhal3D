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
/// OURS: completion popup rows.
pub const MAX_COMPLETIONS: usize = 8;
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
    *THEME_CELL.get_or_init(|| {
        let env = std::env::var("NARWHAL3D_THEME").ok();
        let saved = crate::prefs::path()
            .ok()
            .map(|p| narwhal_application_core::user_settings::read_preferences(&p))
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

/// MEASURED ui_core popup.rs `layout`: a separator row is 9 px tall (items 22).
pub const POPUP_SEPARATOR_H: f64 = 9.0;

/// The window rects `[x, y, w, h]` of a choose popup's rows anchored at `at`: rows
/// are `layer_popup::menu_row` tall and wide, separators [`POPUP_SEPARATOR_H`]; the
/// popup widens to fit its longest label (estimated 0.6 em per char, + 2 x 16 px).
pub fn choose_rows(at: [f64; 2], rows: &[String]) -> Vec<[f64; 4]> {
    let longest = rows.iter().map(|r| r.chars().count()).max().unwrap_or(0) as f64;
    let w = layer_popup::MENU_W.max(longest * 0.6 * FONT_PX + 32.0);
    let mut y = at[1];
    rows.iter()
        .map(|r| {
            let h = if r == POPUP_SEPARATOR {
                POPUP_SEPARATOR_H
            } else {
                layer_popup::MENU_ROW_H
            };
            y += h;
            [at[0], y - h, w, h]
        })
        .collect()
}

/// `at` moved so a choose popup of `rows` fits a `width` x `height` window with a
/// 4 px margin (MEASURED ui_core popup.rs `layout` clamps the same way).
pub fn choose_fit(at: [f64; 2], rows: &[String], width: u32, height: u32) -> [f64; 2] {
    let r = choose_rows([0.0, 0.0], rows);
    let (w, h) = (
        r.first().map_or(0.0, |q| q[2]),
        r.last().map_or(0.0, |q| q[1] + q[3]),
    );
    let m = 4.0;
    [
        at[0].min(width as f64 - m - w).max(m),
        at[1].min(height as f64 - m - h).max(m),
    ]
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
    /// A colour swatch of the layer colour picker: layer row, colour.
    LayerColor(u64, [u8; 3]),
    /// A layer context-menu entry: layer row, entry.
    LayerMenu(u64, layer_popup::MenuItem),
    /// A row of the Osnap popup (see [`osnap_rows`]).
    Osnap(usize),
    /// A row of the "Choose object" menu.
    Choose(usize),
    /// A row of the Properties picker.
    Prop(usize),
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

/// An open Layers-panel popup: the colour picker or the context menu of `row`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerPopup {
    pub row: u64,
    pub menu: bool,
    pub at: [f64; 2],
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
    /// The keyboard row of an open property / Osnap / layer popup (drawn highlighted
    /// like a hovered row; a colour swatch gets an accent frame).
    pub popup_row: Option<usize>,
    /// The active object snap: position and its name.
    pub snap: Option<((f64, f64), &'static str)>,
    /// Visible viewports: window rect `[x0, y0, width, height]` and title.
    pub views: Vec<([f64; 4], String)>,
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
pub const BUTTON_W: f64 = 80.0;

/// One prompt piece: its text and, for an option field, the token a click feeds.
pub fn prompt_segments(prompt: &str) -> Vec<(String, Option<String>)> {
    // MEASURED (pure_core options_prompt::assemble): "Base ( F1  F2=V ):", fields
    // separated by two spaces; enum value prompts use the same brackets.
    let (Some(open), true) = (prompt.find(" ( "), prompt.ends_with(" ):")) else {
        return vec![(prompt.to_string(), None)];
    };
    let inner = &prompt[open + 3..prompt.len() - 3];
    let mut out = vec![(prompt[..open + 3].to_string(), None)];
    for (i, field) in inner.split("  ").enumerate() {
        if i > 0 {
            out.push(("  ".into(), None));
        }
        let token = field.split('=').next().unwrap_or(field).to_string();
        out.push((field.to_string(), Some(token)));
    }
    out.push((" ):".into(), None));
    out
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
    /// Where an input method's composition starts on the command line (window pixels,
    /// `[x0, y0, x1, y1]`, y down), from the last frame: the IME cursor area (I-F10).
    pub ime_caret: Option<[f64; 4]>,
    pub view_cube_enabled: bool,
    pub view_cubes: Vec<(usize, crate::view_cube::Cube)>,
    pub cmd: CommandLine,
    /// The running command's prompt; `None` shows the idle "Command:".
    pub prompt: Option<String>,
    pub completions: Vec<String>,
    pub highlight: usize,
    pub marks: Marks,
    state: Map<String, Value>,
    unimplemented: BTreeSet<String>,
    layout: Option<Layout>,
    /// The application chrome (menus, toolbars, side panels); `None` = the bare band.
    pub chrome: Option<Box<Chrome>>,
    pub chrome_state: ChromeState,
    /// The pending AI batch's approval card text, if one waits for the person.
    pub review: Option<String>,
    /// Images to register with the painter before the next paint: (id, width, height,
    /// RGBA8 rows top first). Library thumbnails use ids from [`THUMB_ID_BASE`].
    pub pending_images: Vec<(u32, u32, u32, Vec<u8>)>,
    /// Image ids the painter refused: never drawn (their tiles fall back to plain).
    pub failed_images: std::collections::BTreeSet<u32>,
    /// The open layer colour picker or layer context menu.
    pub layer_popup: Option<LayerPopup>,
    /// The open Osnap popup: its top-left and the rows it shows.
    pub osnap_popup: Option<OsnapPopup>,
    /// The open "Choose object" menu: its top-left and row labels.
    pub choose_popup: Option<([f64; 2], Vec<String>)>,
    /// The open Properties picker: its top-left and rows (label, optional swatch).
    pub prop_popup: Option<PropPopup>,
    /// The open modal dialog, over everything (see `app::dialogs`).
    pub dialog: Option<narwhal_host_chrome::Dialog>,
    /// The selection rectangle being dragged (`x0, y0, x1, y1`, window pixels).
    pub sel_rect: Option<[f64; 4]>,
    /// Viewport title widths as the painter measured them (title chip geometry).
    pub title_widths: std::collections::BTreeMap<String, f64>,
}

impl Default for HostUi {
    fn default() -> Self {
        Self::new()
    }
}

impl HostUi {
    pub fn new() -> Self {
        let state = statusbar::screenshot_state()
            .as_object()
            .cloned()
            .unwrap_or_default();
        Self {
            ime_caret: None,
            view_cube_enabled: false,
            view_cubes: Vec::new(),
            cmd: CommandLine::new(),
            prompt: None,
            completions: Vec::new(),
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
            chrome_state: ChromeState {
                theme: theme(),
                ..ChromeState::default()
            },
            review: None,
            pending_images: Vec::new(),
            failed_images: Default::default(),
            layer_popup: None,
            osnap_popup: None,
            choose_popup: None,
            prop_popup: None,
            title_widths: Default::default(),
            dialog: None,
            sel_rect: None,
        }
    }

    /// The row of the open "Choose object" menu under window pixel (x, y).
    pub fn choose_row_at(&self, x: f64, y: f64) -> Option<usize> {
        let (at, rows) = self.choose_popup.as_ref()?;
        choose_rows(*at, rows)
            .iter()
            .position(|r| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3])
            .filter(|&k| rows[k] != POPUP_SEPARATOR && !rows[k].starts_with(POPUP_GREYED))
    }

    /// Turns the chrome on; `registered` are the command keys the host can run.
    pub fn enable_chrome(&mut self, registered: &BTreeSet<String>) -> Result<(), String> {
        self.chrome = Some(Box::new(Chrome::new(registered)?));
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
            return Bands {
                status_h: r.status[3] - r.status[1],
                console: r.console,
                viewport: [
                    v[0],
                    h - v[3],
                    (v[2] - v[0]).max(1.0),
                    (v[3] - v[1]).max(1.0),
                ],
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
        let spans = golden::statusbar_spans(&cells);
        cells
            .iter()
            .zip(spans)
            .find(|(_, (a, b))| (*a..*b).contains(&x))
            .and_then(|(c, _)| c["id"].as_str().map(str::to_string))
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
            let n = self.completions.len();
            self.highlight = if key == Key::Up {
                (self.highlight + 1).min(n - 1)
            } else {
                self.highlight.saturating_sub(1)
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

    /// The highlighted completion, if the popup is open.
    pub fn selected_completion(&self) -> Option<&str> {
        self.completions.get(self.highlight).map(String::as_str)
    }

    fn cells(&self) -> Vec<Value> {
        statusbar::layout_cells(
            &self.state,
            200.0,
            statusbar::STATUSBAR_UNITS_PER_CHAR,
            &self.unimplemented,
        )
        .unwrap_or_default()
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
        let (w, h) = (CARD_W.min(v[2]), CARD_H);
        let (x, y) = (v[0] + (v[2] - w) / 2.0, v[1] + 40.0);
        let b = |k: f64| [x + w - k * (BUTTON_W + 10.0), y + h - 34.0, BUTTON_W, 24.0];
        [[x, y, w, h], b(2.0), b(1.0)]
    }

    /// Visible viewport `i`'s title chip, arrow and corner button (window pixels).
    pub fn view_chrome(&self, i: usize) -> Option<crate::viewchrome::PaneChrome> {
        let (r, name) = self.marks.views.get(i)?;
        let w = self
            .title_widths
            .get(name)
            .copied()
            .unwrap_or(name.chars().count() as f64 * 0.6 * FONT_PX);
        // HiDPI: widths are measured at FONT_PX (logical); everything scales by `k`.
        let k = self.chrome_state.scale;
        let pc = crate::viewchrome::pane_chrome(*r, w * k, FONT_PX * k, self.marks.maximized, k);
        // OURS: a pane too small for its title beside its corner button, or not half
        // as tall again as the title, has no chrome (it would cover what little shows).
        use crate::viewchrome::{CORNER_INSET, CORNER_SIZE};
        let fits = r[2] >= pc.arrow[2] - r[0] + (CORNER_SIZE + 2.0 * CORNER_INSET) * k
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

    /// The visible viewport (index into `marks.views`) whose title chip or arrow is at
    /// window pixel `x, y` (the same geometry the title is drawn with).
    pub fn view_title_at(&self, x: f64, y: f64) -> Option<usize> {
        match self.view_chrome_at(x, y)? {
            (i, crate::viewchrome::Hit::Chip | crate::viewchrome::Hit::Arrow) => Some(i),
            _ => None,
        }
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
        if let Some((at, rows)) = self.choose_popup.take() {
            for (k, r) in choose_rows(at, &rows).into_iter().enumerate() {
                if x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3] {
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
        if let Some(p) = self.layer_popup.take() {
            if p.menu {
                if let Some(item) = layer_popup::menu_hit(p.at, x, y) {
                    return Click::LayerMenu(p.row, item);
                }
            } else if let Some(k) = layer_popup::color_hit(p.at, x, y) {
                return Click::LayerColor(p.row, layer_popup::PALETTE[k]);
            }
            // Any other click closes the popup and does nothing else.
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
        let d = statusbar::decide_click(&id, true, true, Some("Default"), &self.unimplemented);
        match d["action"].as_str().unwrap_or("none") {
            "toggle_grid_snap" => self.toggle("grid_snap"),
            "toggle_ortho" => self.toggle("ortho"),
            "toggle_gumball" => self.toggle("gumball"),
            "toggle_osnap_disabled" => self.toggle("osnap"),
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

    /// ABI 4 bytes for a `width` x `height` frame; keeps the layout for hit tests.
    /// `measure(text, px)` is the text width in pixels as the painter shapes it.
    pub fn encode(
        &mut self,
        width: u32,
        height: u32,
        measure: &mut dyn FnMut(&str, f64) -> f64,
    ) -> Result<Vec<u8>, DrawListError> {
        let mut l = DrawList::new(width, height, 1)?;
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

        // Viewport titles, MEASURED ui.py `draw_viewport_label`: a filled chip (the
        // active pane's in the accent) with a down arrow, a maximize/restore button in
        // the top-right corner, and every pane outlined (the active one in the accent).
        for (_, name) in &self.marks.views {
            if !self.title_widths.contains_key(name) {
                let w = measure(name, FONT_PX);
                self.title_widths.insert(name.clone(), w);
            }
        }
        let tri_list = |pts: &[[f64; 2]]| -> Vec<f32> {
            pts.iter()
                .flat_map(|p| [p[0] as f32, (h - p[1]) as f32])
                .collect()
        };
        for i in 0..self.marks.views.len() {
            let Some(pc) = self.view_chrome(i) else {
                continue;
            };
            let (r, name) = &self.marks.views[i];
            let active = self.marks.active_view == Some(i);
            let (fill, text) = if active {
                (token("ACCENT_TITLE"), token("ACTIVE_TITLE_TEXT"))
            } else {
                (token("TITLE_CHIP_BG"), token("CHIP_TEXT"))
            };
            let bw = crate::viewchrome::BORDER_W * s;
            let frame = token(if active {
                "ACCENT_TITLE"
            } else {
                "VIEWPORT_BORDER"
            });
            let (x0, y0, x1, y1) = (r[0], r[1], r[0] + r[2], r[1] + r[3]);
            for b in [
                [x0, y0, x1, y0 + bw],
                [x0, y1 - bw, x1, y1],
                [x0, y0, x0 + bw, y1],
                [x1 - bw, y0, x1, y1],
            ] {
                l.rect(flip(b), frame)?;
            }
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
            l.lines(&glyph, token("CHIP_TEXT"))?;
            l.text(
                pc.text_at[0],
                h - pc.text_at[1],
                FONT_PX * s,
                0,
                text,
                name.as_bytes(),
            )?;
            l.tris(&tri_list(&pc.triangle), text)?;
        }

        // The viewport tab strip (MEASURED ui.py `draw_viewport_tabs`): a band along
        // the bottom of the viewport area, the active tab filled and outlined.
        if !self.marks.tabs.is_empty() && !self.view_tab_boxes().is_empty() {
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
            for (r, (label, _, active)) in self.view_tab_boxes().iter().zip(&self.marks.tabs) {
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
        for seg in &self.marks.preview {
            let [(x0, y0), (x1, y1)] = *seg;
            l.lines(
                &[x0 as f32, (h - y0) as f32, x1 as f32, (h - y1) as f32],
                token("PREVIEW"),
            )?;
        }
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
        golden::draw_statusbar(&mut l, theme(), &self.cells(), w, 0.0, b.status_h)?;

        // Command line.
        let y0 = b.console[1];
        let console_w = b.console[2] - b.console[0];
        let prompt = self.prompt.clone().unwrap_or_else(|| PROMPT.to_string());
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
            history_count: self.cmd.transcript().len() as u64,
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
                        let c = token(if tok.is_some() {
                            "PROMPT_OPTION"
                        } else {
                            "PROMPT"
                        });
                        l.text(x, base, FONT_PX, 0, c, text.as_bytes())?;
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
                    flags: completion::COMP_CLICKABLE,
                    reserved: 0,
                })
                .collect();
            let p = CompletionLayoutParams {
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
            };
            completion::build_snapshot(0, &p, &entries)
        });
        if let Some(p) = &popup {
            for item in &p.items {
                let r = if chrome { item.rect } else { flip(item.rect) };
                match item.kind {
                    completion::ITEM_BACKDROP => l.rect(r, token("CONSOLE_BG"))?,
                    completion::ITEM_ROW => {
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
            l.text(
                card[0] + 12.0,
                base,
                FONT_PX,
                0,
                token("CONSOLE_TEXT"),
                text.as_bytes(),
            )?;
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
        // The "Choose object" menu, over the chrome.
        if let Some((at, rows)) = &self.choose_popup {
            let r = |q: [f64; 4]| flip([q[0], q[1], q[0] + q[2], q[1] + q[3]]);
            let boxes = choose_rows(*at, rows);
            let last = boxes.last().copied().unwrap_or([at[0], at[1], 0.0, 0.0]);
            let frame = [at[0], at[1], last[2], last[1] + last[3] - at[1]];
            l.rect(r(frame), token("CONSOLE_BG"))?;
            for (k, label) in rows.iter().enumerate() {
                let q = boxes[k];
                if label == POPUP_SEPARATOR {
                    let m = q[1] + q[3] / 2.0;
                    l.rect(
                        r([q[0] + 6.0, m, q[2] - 12.0, 1.0]),
                        token("CONSOLE_BORDER"),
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
                    q[0] + 10.0,
                    h - (q[1] + 16.0),
                    FONT_PX,
                    0,
                    ink,
                    label.as_bytes(),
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
                l.text(
                    tx,
                    h - (q[1] + 16.0),
                    FONT_PX,
                    0,
                    ink,
                    label.as_bytes(),
                )?;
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
        // The open layer popup, over the chrome (it opens on the Layers dock).
        if let Some(p) = self.layer_popup {
            let r = |q: [f64; 4]| flip([q[0], q[1], q[0] + q[2], q[1] + q[3]]);
            if p.menu {
                l.rect(r(layer_popup::menu_frame(p.at)), token("CONSOLE_BG"))?;
                for (k, (_, label)) in layer_popup::MENU.iter().enumerate() {
                    let q = layer_popup::menu_row(p.at, k);
                    let ink = self.popup_row_ink(&mut l, r(q), k)?;
                    l.text(
                        q[0] + 10.0,
                        h - (q[1] + 16.0),
                        FONT_PX,
                        0,
                        ink,
                        label.as_bytes(),
                    )?;
                }
            } else {
                l.rect(r(layer_popup::color_frame(p.at)), token("CONSOLE_BG"))?;
                for (k, c) in layer_popup::PALETTE.iter().enumerate() {
                    let rgba = [
                        c[0] as f64 / 255.0,
                        c[1] as f64 / 255.0,
                        c[2] as f64 / 255.0,
                        1.0,
                    ];
                    let q = layer_popup::swatch_rect(p.at, k);
                    if self.marks.popup_row == Some(k) {
                        let f = [q[0] - 2.0, q[1] - 2.0, q[2] + 4.0, q[3] + 4.0];
                        l.rect(r(f), token("ACCENT"))?;
                    }
                    l.rect(r(q), rgba)?;
                }
            }
        }
        // A modal dialog over everything.
        let (theme, scale) = (self.chrome_state.theme, self.chrome_state.scale);
        if let Some(d) = self.dialog.as_mut() {
            d.paint(&mut l, width, height, theme, scale, measure)?;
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
    /// `NARWHAL_ICONS_DIR`, else the source tree's `narwhal3d/icons`.
    pub fn register_icons(&mut self, gpu: &Gpu, ui: &mut HostUi) -> usize {
        let Some(chrome) = ui.chrome.as_mut() else {
            return 0;
        };
        let dir = std::env::var_os("NARWHAL_ICONS_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../narwhal3d/icons")
            });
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
        let mut measure = |t: &str, px: f64| painter.measure(0, px as f32, t).unwrap_or(0.0) as f64;
        let bytes = ui
            .encode(width, height, &mut measure)
            .map_err(|e| format!("ui draw list: {e:?}"))?;
        Self::compose(ui, &bytes)
    }

    /// Cube bytes pass through the same validated painter decoder as the chrome.
    pub fn compose(ui: &HostUi, bytes: &[u8]) -> Result<PaintList, String> {
        let mut list = decode_v4(bytes).map_err(|e| format!("ui decode: {e:?}"))?;
        let mut ops = Vec::new();
        for (_, cube) in &ui.view_cubes {
            ops.extend(cube.list()?.ops);
        }
        ops.append(&mut list.ops);
        list.ops = ops;
        Ok(list)
    }

    /// Paints into `view` (`width` x `height`, the painter's format), loading what the
    /// viewport pass left there.
    pub fn paint(
        &mut self,
        gpu: &Gpu,
        ui: &mut HostUi,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        self.register_pending(gpu, ui);
        let list = self.list(ui, width, height)?;
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        self.painter
            .paint(&gpu.device, &gpu.queue, &mut enc, view, &list, None)
            .map_err(|e| format!("ui paint: {e:?}"))?;
        gpu.queue.submit([enc.finish()]);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!((r[0] - p as f64).abs() <= 1.0, "ime caret {r:?} vs composition at {p}");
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
