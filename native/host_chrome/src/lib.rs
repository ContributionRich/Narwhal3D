// SPDX-License-Identifier: GPL-3.0-or-later
//! Application chrome for the native host, built from the existing ui_core models:
//!
//! * the menubar with dropdown menus and nested submenus (ui_core content owner, the
//!   same expanded menus the Blender host shows, disabled rows for unregistered commands);
//! * the toolbar category strip (ui_core `toolbar::build_category_scroll_snapshot`);
//! * the left tool panel: the active category's buttons (`build_context_scroll_snapshot`);
//! * the right dock: tab rail (`ui_right_dock::dock_layout`), the Layers panel
//!   (`layers_panel::list_layout`, `click_action`, ui_core glyphs) and the Properties
//!
//! The chrome draws into a ui_core [`DrawList`] (ABI 4) that `narwhal_ui_paint_wgpu`
//! paints, records the boxes it drew, and hit-tests input against exactly those boxes,
//! returning typed [`Action`]s. It never touches the document: the host applies actions.
//!
//! Coordinates: list coordinates are physical pixels, origin BOTTOM-left, y up (the
//! draw-list convention). [`Input`] takes window coordinates (origin top-left, y down,
//! as winit reports) and flips them with the last laid-out height.
//!
//! Regions the host owns and the chrome only reserves: the command console
//! ([`Regions::console`]), the status bar ([`Regions::status`]) and the viewport.

pub mod content;
pub mod glyph;
pub mod menu_text;
pub mod metrics;
pub mod panels;
pub mod text_box;

use content::{Button, MenuRow};
use glyph::Glyph;
use metrics as m;
use narwhal_ui_core::draw_list::{DrawList, DrawListError};
use narwhal_ui_core::layers_panel::{self, LayersMetrics};
use narwhal_ui_core::theme::{token_rgb, ThemeId};
use narwhal_ui_core::{toolbar, ui_right_dock};
pub use panels::ai::{AiField, AiPanel};
pub use panels::dialog::{Answer, Dialog, DialogInput, DialogKey, Outcome};
pub use panels::display::DisplayPanel;
pub use panels::library::{LibraryAsset, LibraryPanel};
pub use panels::report::ReportPanel;
use std::collections::{BTreeMap, BTreeSet};

/// `[x0, y0, x1, y1]`, list coordinates (y up).
pub type Rect = [f64; 4];

/// Right-dock tabs in product order (`rightpanel.TABS`) with their artwork
/// (`ui_icon_data.INSPECTOR_ICONS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DockTab {
    Layers,
    Properties,
    Display,
    // OURS: the MitCad-style Sketch Palette (status, construction and show
    // toggles, finish/cancel for the modal sketch session).
    Sketch,
    BugReport,
    Library,
    AiAssistant,
}

impl DockTab {
    pub const ALL: [DockTab; 7] = [
        DockTab::Layers,
        DockTab::Properties,
        DockTab::Display,
        DockTab::Sketch,
        DockTab::BugReport,
        DockTab::Library,
        DockTab::AiAssistant,
    ];
    pub fn name(self) -> &'static str {
        match self {
            DockTab::Layers => "Layers",
            DockTab::Properties => "Properties",
            DockTab::Display => "Display",
            DockTab::Sketch => "Sketch",
            DockTab::BugReport => "Bug Report",
            DockTab::Library => "Library",
            DockTab::AiAssistant => "AI Assistant",
        }
    }
    pub fn icon(self) -> &'static str {
        match self {
            DockTab::Layers => "generated-panel-layers.png",
            DockTab::Properties => "generated-panel-properties.png",
            DockTab::Display => "generated-panel-display.png",
            DockTab::Sketch => "narwhal-dim.png",
            DockTab::BugReport => "generated-panel-bug-report.png",
            DockTab::Library => "generated-panel-library.png",
            DockTab::AiAssistant => "generated-panel-ai-assistant.png",
        }
    }
    /// Whether the native chrome builds this panel's body yet.
    pub fn built(self) -> bool {
        matches!(
            self,
            DockTab::Layers
                | DockTab::Properties
                | DockTab::Display
                | DockTab::Sketch
                | DockTab::BugReport
                | DockTab::Library
                | DockTab::AiAssistant
        )
    }
}

/// One layer row as the host's document reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerRow {
    pub id: u64,
    /// Depth in the document layer tree (0 for roots).
    pub depth: usize,
    pub name: String,
    pub color: [u8; 3],
    pub visible: bool,
    pub locked: bool,
}

/// One selected object's displayed properties, in today's words (narwhal3d
/// `ui._object_properties`): sources are `layer`/`custom`/`material`/`display`/`parent`,
/// colours `(r, g, b)`, and an empty value reads "unavailable".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SelectedObject {
    pub name: String,
    /// Today's kind word: point, curve, surface, polysurface, extrusion, mesh.
    pub type_name: String,
    pub layer: String,
    pub display_color_source: String,
    /// The colour it draws with.
    pub color: [u8; 3],
    pub linetype: String,
    pub linetype_source: String,
    pub linetype_scale: String,
    pub print_color_source: String,
    pub print_width_source: String,
    pub print_color: [u8; 3],
    pub print_width: String,
    pub no_print: String,
    /// OURS (native extra, editable): the render material; today has no Material row.
    pub material: String,
    /// The exact-geometry rows after the attributes (bridge.object_details without
    /// measuring): Description, Faces, Edges, Vertices, Face types, Airtight,
    /// Representation, Source for a solid; computed by the host from the exact kernel.
    pub geometry: Vec<(String, String)>,
}

/// `text` cut to fit `width` px at `size`, ending in an ellipsis when cut (today's
/// `ui._clip_text`).
fn clip_text(text: &str, width: f64, size: f64, measure: &mut Measure) -> String {
    if width <= 0.0 {
        return String::new();
    }
    if measure(text, size) <= width {
        return text.to_string();
    }
    let mut cut: Vec<char> = text.chars().collect();
    while !cut.is_empty() && measure(&format!("{}…", cut.iter().collect::<String>()), size) > width
    {
        cut.pop();
    }
    if cut.is_empty() {
        String::new()
    } else {
        format!("{}…", cut.iter().collect::<String>())
    }
}

/// One Properties row, as today's `ui.properties_rows` lists them.
#[derive(Clone, Debug, PartialEq)]
pub enum PropRow {
    /// A label (may be empty) and its value; `field` is what a click edits.
    Text {
        label: String,
        value: String,
        field: Option<PropField>,
    },
    /// An empty spacer row.
    Blank,
    /// The Details button (measuring is deferred until asked).
    Details,
}

/// Today's Properties rows for `selection` (`rightpanel.property_rows` + the single-object
/// geometry block of `ui.properties_rows`), `details` the measured rows once asked for.
pub fn property_rows(selection: &[SelectedObject], details: &[(String, String)]) -> Vec<PropRow> {
    let text = |l: &str, v: String, f: Option<PropField>| PropRow::Text {
        label: l.into(),
        value: v,
        field: f,
    };
    if selection.is_empty() {
        return vec![text("", "No object selected".into(), None)];
    }
    let mut rows = Vec::new();
    if selection.len() > 1 {
        rows.push(text(
            "Selected",
            format!("{} objects", selection.len()),
            None,
        ));
    }
    let agg = |f: &dyn Fn(&SelectedObject) -> String| {
        let first = f(&selection[0]);
        if selection.iter().skip(1).any(|o| f(o) != first) {
            "varies".to_string()
        } else if first.is_empty() {
            "unavailable".to_string()
        } else {
            first
        }
    };
    let rgb = |c: [u8; 3]| format!("({}, {}, {})", c[0], c[1], c[2]);
    use PropField as F;
    let ordered: [(&str, &dyn Fn(&SelectedObject) -> String, Option<PropField>); 14] = [
        ("Type", &|o| o.type_name.clone(), None),
        ("Name", &|o| o.name.clone(), Some(F::Name)),
        ("Layer", &|o| o.layer.clone(), Some(F::Layer)),
        (
            "Display Color source",
            &|o| o.display_color_source.clone(),
            Some(F::Color),
        ),
        ("Display Color", &|o| rgb(o.color), Some(F::Color)),
        ("Linetype", &|o| o.linetype.clone(), Some(F::Linetype)),
        (
            "Linetype source",
            &|o| o.linetype_source.clone(),
            Some(F::Linetype),
        ),
        ("Linetype scale", &|o| o.linetype_scale.clone(), None),
        (
            "Print source",
            &|o| o.print_color_source.clone(),
            Some(F::PrintColor),
        ),
        (
            "Print width source",
            &|o| o.print_width_source.clone(),
            Some(F::PrintWidth),
        ),
        ("Print color", &|o| rgb(o.print_color), Some(F::PrintColor)),
        (
            "Print width",
            &|o| o.print_width.clone(),
            Some(F::PrintWidth),
        ),
        ("No print", &|o| o.no_print.clone(), None),
        // OURS: native keeps its editable Material row after today's rows.
        ("Material", &|o| o.material.clone(), Some(F::Material)),
    ];
    for (label, f, field) in ordered {
        if label == "Name" && selection.iter().all(|o| o.name.is_empty()) {
            rows.push(text(label, String::new(), field));
            continue;
        }
        rows.push(text(label, agg(f), field));
    }
    if let [one] = selection {
        rows.push(PropRow::Blank);
        for (k, v) in &one.geometry {
            if !matches!(k.as_str(), "Type" | "Name" | "Layer") {
                // A light's On row toggles it (help: commands/lights "Selected light(s)
                // on/off").
                // A clipping plane's Flip Direction and Custom Depth rows edit it (help:
                // commands/clippingplane, Clipping Plane properties).
                let field = match k.as_str() {
                    "On" => Some(F::LightOn),
                    "Flip Direction" => Some(F::ClipFlip),
                    "Custom Depth" => Some(F::ClipDepth),
                    _ => None,
                };
                rows.push(text(k, v.clone(), field));
            }
        }
        rows.push(PropRow::Blank);
        if details.is_empty() {
            rows.push(PropRow::Details);
        } else {
            rows.extend(details.iter().map(|(k, v)| text(k, v.clone(), None)));
        }
    }
    rows
}

/// An editable Properties row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropField {
    Name,
    Layer,
    Color,
    Linetype,
    Material,
    PrintColor,
    PrintWidth,
    /// A light's On row: a click turns the selected light(s) on or off.
    LightOn,
    /// A clipping plane's Flip Direction row: a click swaps the clipped side.
    ClipFlip,
    /// A clipping plane's Custom Depth row: a click turns custom depth on or off.
    ClipDepth,
}

/// Everything the chrome shows that the host owns.
#[derive(Clone, Debug)]
pub struct ChromeState {
    pub theme: ThemeId,
    /// UI scale (theme::chosen_scale x window scale factor).
    pub scale: f64,
    /// Active toolbar category (`None` = the first one).
    pub active_tab: Option<String>,
    /// The user's keymap: the shortcut the menus show per command line, lowercase
    /// (`None`: the built-in shortcuts).
    pub accels: Option<std::collections::BTreeMap<String, String>>,
    pub dock_tab: DockTab,
    /// The dock's panel is shown (false: only the tab rail; the viewports take the
    /// panel's width). OURS.
    pub dock_open: bool,
    /// The dock panel is undocked: a floating panel at this rectangle, WINDOW
    /// coordinates `[x, y_top, width, height]` (None: docked). OURS.
    pub dock_float: Option<[f64; 4]>,
    /// The docked panel's width at scale 1 (its left edge drags it, as the dock area's
    /// edge does in today's app). Default `metrics::RIGHT_PANEL_W`.
    pub dock_width: f64,
    /// The compact layout preset (OURS, #1815; default on): a shorter category strip
    /// with icon-only buttons, the names shown on hover. Saved as the `compact_layout` preference.
    pub compact: bool,
    /// Category names under the toolbar icons (OURS, #1815; default off). Off, or in the
    /// compact layout, a name shows only as a tooltip on hover. Saved as the
    /// `toolbar_labels` preference.
    pub toolbar_labels: bool,
    pub layers: Vec<LayerRow>,
    pub current_layer: Option<u64>,
    pub selection: Vec<SelectedObject>,
    pub document_info: String,
    pub display: DisplayPanel,
    pub report: ReportPanel,
    pub library: LibraryPanel,
    pub ai: AiPanel,
    /// The Osnap panel under the tool grid: `(label, checked, host row index)` per
    /// row (empty: no panel). MEASURED today's `ui.py` osnap panel rows.
    pub osnap: Vec<(String, bool, usize)>,
    /// Layers list scroll: rows hidden above the first drawn row (wheel over the
    /// list; the reference panel is a scrolling list). Clamped when drawn.
    pub layers_scroll: usize,
    /// Library tile grid scroll, in tile rows. Clamped when drawn.
    /// The Library grid scroll (px at the current scale, today's `_scroll`).
    pub library_scroll: f64,
    /// The Layers search field (the Python app's `layer_search`): its text filters the
    /// rows case-insensitively (ui_core `filter_layer_indices`); `layer_search_focused`
    /// is whether it has the keyboard.
    pub layer_query: String,
    pub layer_search_focused: bool,
    /// The search field's caret, in characters (`None`: after the last one); the field
    /// is a TextField like the rename editor (Home/End/Left/Right/Delete/BackSpace).
    pub layer_search_caret: Option<usize>,
    /// An in-place layer name edit (double-click a name): the row and its text.
    pub layer_edit: Option<LayerEdit>,
    /// The Properties "Details" measurements of the one selected object (the Python
    /// app's `properties_details`); empty until the Details button asks. The host
    /// clears them when the selection or the document changes.
    pub properties_details: Vec<(String, String)>,
    /// The open panel's category list is dropped down (Library, Bug Report): the
    /// Python app opens a category menu rather than cycling.
    pub dropdown_open: bool,
    /// Sketch ribbon/palette state (OURS, MitCad-style): the active sketch
    /// tool's button label, the session prompt ([DOF n] included), the
    /// sketch plane words, construction mode, and the Show toggles.
    pub sketch_tool: Option<String>,
    pub sketch_status: Option<String>,
    pub sketch_plane: Option<String>,
    pub sketch_construction: bool,
    pub show_dimensions: bool,
    pub show_constraints: bool,
    pub show_points: bool,
    /// MitCad's floating sketch value editor, open over the viewport's
    /// bottom-left while a sketch tool waits for a typed value (a
    /// dimension, a fillet radius, ...); `None` when no value is wanted.
    pub sketch_value: Option<SketchValuePopup>,
    /// A one-letter sketch tool key pressed with an empty command line
    /// (MitCad's instant `L`/`R`/`C`/`D`/`X`): the letter and the prompt at
    /// the press, so a following Enter can tell "tool already started"
    /// from a typed-out tool word completed after it.
    pub sketch_instant: Option<(char, String)>,
}

/// MitCad's sketch value field (`SketchController::openValueEditor`): a
/// light rounded field with the measured value selected, an R/Ø switch for
/// a circle's or arc's dimension, and the error fill while invalid.
#[derive(Clone, Debug, PartialEq)]
pub struct SketchValuePopup {
    /// The session value stage this popup was opened for.
    pub epoch: u64,
    /// What the field measures, in words ("length", "diameter", ...).
    pub label: String,
    /// The field's text editor (opens with the measured value selected).
    pub text: text_box::TextBox,
    /// The text the field opened with (for the R/Ø switch follow rule).
    pub initial: String,
    /// R/Ø switch: `Some(true)` = diameter, `Some(false)` = radius.
    pub diameter: Option<bool>,
    /// The value is an angle (typed in degrees, stepped by a degree).
    pub angle: bool,
    /// An empty field accepted with Enter makes a reference dimension.
    pub allow_reference: bool,
    /// The typed text was refused: the field wears MitCad's error fill.
    pub invalid: bool,
    /// Window position (y down from the window top, as `snap::project`
    /// gives it) the field floats on -- MitCad's `toScreen(at)` of the
    /// placed value (`openValueEditor`). None: default corner.
    pub screen_at: Option<[f64; 2]>,
}

impl SketchValuePopup {
    pub fn new(
        epoch: u64,
        label: String,
        initial: &str,
        diameter: Option<bool>,
        angle: bool,
        allow_reference: bool,
    ) -> Self {
        let mut text = text_box::TextBox::new(initial, false, Some(256));
        text.key(text_box::TextKey::SelectAll);
        Self {
            epoch,
            label,
            text,
            initial: initial.to_string(),
            diameter,
            angle,
            allow_reference,
            invalid: false,
            screen_at: None,
        }
    }
}

/// An in-place layer name edit (the Python app's `_layer_edit`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayerEdit {
    /// The [`LayerRow::id`] being renamed.
    pub row: u64,
    pub text: String,
    /// The whole text is selected (the edit starts that way): typing replaces it.
    pub all_selected: bool,
    /// The caret, in characters (`None`: after the last one). Today's editor is a
    /// TextField: Home/End/Left/Right move it, typing and Delete act at it.
    pub caret: Option<usize>,
}

impl LayerEdit {
    fn at(&self) -> usize {
        let n = self.text.chars().count();
        self.caret.map_or(n, |c| c.min(n))
    }

    fn byte(&self, i: usize) -> usize {
        self.text
            .char_indices()
            .nth(i)
            .map_or(self.text.len(), |(b, _)| b)
    }

    /// The text with today's `|` caret drawn at the caret.
    pub fn shown(&self) -> String {
        let mut s = self.text.clone();
        s.insert(self.byte(self.at()), '|');
        s
    }

    /// One key in the editor, as ui_core `rename_key_step` routed it.
    pub fn apply(&mut self, action: u32, ch: Option<char>) {
        use narwhal_ui_core::layers_panel as lp;
        match action {
            lp::KEY_ACTION_BACKSPACE | lp::KEY_ACTION_DELETE if self.all_selected => {
                self.text.clear();
                self.caret = None;
            }
            lp::KEY_ACTION_BACKSPACE => {
                let at = self.at();
                if at > 0 {
                    let b = self.byte(at - 1);
                    self.text.remove(b);
                    self.caret = Some(at - 1);
                }
            }
            lp::KEY_ACTION_DELETE => {
                let at = self.at();
                if at < self.text.chars().count() {
                    let b = self.byte(at);
                    self.text.remove(b);
                }
            }
            lp::KEY_ACTION_MOVE_LEFT => {
                // A selection collapses to its start (TextField.move).
                let at = if self.all_selected { 1 } else { self.at() };
                self.caret = Some(at.saturating_sub(1));
            }
            lp::KEY_ACTION_MOVE_RIGHT => {
                let n = self.text.chars().count();
                self.caret = Some((self.at() + 1).min(n));
            }
            lp::KEY_ACTION_HOME => self.caret = Some(0),
            lp::KEY_ACTION_END => self.caret = None,
            lp::KEY_ACTION_SELECT_ALL => {
                self.all_selected = true;
                return;
            }
            // A modifier (the Shift before a capital) or other key that edits nothing
            // keeps the selection, so typing still replaces the name (parity pair
            // layers_ops 03-renamed: native appended "QA" after Shift).
            lp::KEY_ACTION_NOOP_HANDLED | lp::KEY_ACTION_UNHANDLED => return,
            lp::KEY_ACTION_INSERT => {
                if let Some(c) = ch {
                    if self.all_selected {
                        self.text.clear();
                        self.caret = None;
                    }
                    if self.text.chars().count() < 255 {
                        let at = self.at();
                        let b = self.byte(at);
                        self.text.insert(b, c);
                        self.caret = Some(at + 1);
                    }
                }
            }
            _ => {}
        }
        self.all_selected = false;
    }
}

impl ChromeState {
    /// The search field as an editor (its text and caret, nothing selected).
    pub fn layer_search_edit(&self) -> LayerEdit {
        LayerEdit {
            row: 0,
            text: self.layer_query.clone(),
            all_selected: false,
            caret: self.layer_search_caret,
        }
    }

    /// One key in the search field, as ui_core `search_key_step` routed it: the
    /// rename editor's TextField rules at the caret (80 characters at most).
    pub fn layer_search_apply(&mut self, action: u32, ch: Option<char>) {
        use narwhal_ui_core::layers_panel as lp;
        if action == lp::KEY_ACTION_INSERT && self.layer_query.chars().count() >= 80 {
            return;
        }
        let mut e = self.layer_search_edit();
        e.apply(action, ch);
        self.layer_query = e.text;
        self.layer_search_caret = e.caret;
    }

    /// Indices into `layers` the search shows, in order.
    pub fn shown_layers(&self) -> Vec<usize> {
        let names: Vec<&str> = self.layers.iter().map(|l| l.name.as_str()).collect();
        layers_panel::filter_layer_indices(&names, &self.layer_query)
            .into_iter()
            .map(|i| i as usize)
            .collect()
    }
}

/// The floating panel's resize grip side, at scale 1 (OURS).
const FLOAT_GRIP: f64 = 14.0;

impl ChromeState {
    /// The panel is open AND docked (it takes width from the viewports).
    pub fn docked_open(&self) -> bool {
        self.dock_open && self.dock_float.is_none()
    }

    /// The category names are drawn under their icons (else only on hover).
    pub fn category_labels_shown(&self) -> bool {
        self.toolbar_labels && !self.compact
    }
}

impl Default for ChromeState {
    fn default() -> Self {
        Self {
            theme: ThemeId::Light,
            scale: 1.0,
            active_tab: None,
            accels: None,
            dock_tab: DockTab::Layers,
            dock_open: true,
            dock_float: None,
            dock_width: m::RIGHT_PANEL_W,
            compact: true,
            toolbar_labels: false,
            layers: Vec::new(),
            current_layer: None,
            selection: Vec::new(),
            document_info: "Document".into(),
            display: DisplayPanel::default(),
            report: ReportPanel::default(),
            library: LibraryPanel::default(),
            ai: AiPanel::default(),
            osnap: Vec::new(),
            layers_scroll: 0,
            library_scroll: 0.0,
            layer_query: String::new(),
            layer_search_focused: false,
            layer_search_caret: None,
            layer_edit: None,
            properties_details: Vec::new(),
            dropdown_open: false,
            sketch_tool: None,
            sketch_status: None,
            sketch_plane: None,
            sketch_construction: false,
            show_dimensions: true,
            show_constraints: true,
            show_points: false,
            sketch_value: None,
            sketch_instant: None,
        }
    }
}

/// Where everything went, list coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Regions {
    pub menubar: Rect,
    pub category: Rect,
    /// The MitCad-style sketch ribbon band (zero height unless the Sketch
    /// category is active; OURS).
    pub ribbon: Rect,
    /// Reserved for the host's command console (category strip's 65 px box + margins).
    pub console: Rect,
    pub left: Rect,
    pub right: Rect,
    /// Reserved for the host's status bar.
    pub status: Rect,
    pub viewport: Rect,
}

/// What a recorded box is.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    MenuTitle(usize),
    /// Path into the menus: `[menu, row, subrow, ...]`.
    MenuRow(Vec<usize>),
    /// A dropdown's background (padding, separators): swallows clicks.
    MenuPanel,
    Category(String),
    /// Index into the active category's buttons.
    Tool(usize),
    /// The bottom-right linked-toolbar corner of a tool (`sidebar_flyout_box`).
    ToolFlyout(usize),
    /// An icon of the open flyout toolbar, and the flyout's background.
    FlyoutItem(usize),
    FlyoutPanel,
    DockTab(DockTab),
    /// The dock panel's close button (title row).
    DockClose,
    /// The docked panel's undock button (title row).
    DockUndock,
    /// The floating panel's title bar (drag to move) and its dock-back button.
    FloatTitle,
    FloatRedock,
    /// The floating panel's resize grip (bottom-right corner; drag to resize).
    FloatResize,
    /// The docked panel's left edge (drag to change the panel's width).
    DockEdge,
    /// Sketch Palette rows (OURS): construction toggle, Show toggles, and
    /// the AutoConstrain / Finish / Cancel buttons.
    SketchConstruction,
    SketchShowDimensions,
    SketchShowConstraints,
    SketchShowPoints,
    SketchAutoConstrain,
    SketchFinish,
    SketchCancel,
    /// MitCad's sketch value field over the viewport: its text field and
    /// its R/Ø switch buttons.
    SketchValueField,
    SketchValueDiameter,
    SketchValueRadius,
    /// A Layers cell: layer id and ui_core column (`layers_panel::COL_*`).
    /// A row of the open category dropdown (Library: 0 = All, then each category;
    /// Bug Report: each category).
    DropdownItem(usize),
    /// The Properties "Details" button (measure the one selected object).
    PropertiesDetails,
    /// The Layers search field.
    LayerSearch,
    /// The Layers title row's "+" (New Layer) and "..." (the current layer's menu).
    LayerNew,
    LayerTitleMenu,
    LayerCell {
        id: u64,
        column: i64,
    },
    /// A Properties row (click to edit).
    Property(PropField),
    /// Display panel: "Apply to" Active (false) / All (true).
    DisplayScope(bool),
    /// Display panel: a display-mode button, by mode name.
    DisplayMode(String),
    /// Display panel: a viewport row, by pane index.
    DisplayViewport(usize),
    /// An Osnap panel row (the host's row index).
    OsnapRow(usize),
    /// Bug Report panel: the category box, the text box, a check (ui_core order), Submit.
    ReportCategory,
    ReportText,
    ReportCheck(usize),
    ReportSubmit,
    /// Library panel: the category filter, "Add current file", an asset tile (by id).
    LibraryCategory,
    LibraryAdd,
    LibrarySearch,
    LibraryAsset(String),
    /// A Library tile's "..." button: the asset's menu.
    LibraryAssetMore(String),
    /// Library header "..." (the Library menu: packages, categories).
    LibraryManage,
    /// Library form (P-E3/E4): name box, category box, "+" new category, Submit, Cancel.
    LibraryFormName,
    LibraryFormCategory,
    LibraryFormNewCategory,
    LibraryFormSubmit,
    LibraryFormCancel,
    /// AI Assistant panel: Settings, Provider, a text field, the consent check, Save
    /// settings, Send, Approve (true) / Decline (false).
    AiSettings,
    AiProvider,
    AiField(AiField),
    AiConsent,
    AiSave,
    /// AI settings: Cancel (discard the edits).
    AiCancel,
    /// The AI panel's New Chat button.
    AiNewChat,
    AiSend,
    AiDecide(bool),
    /// AI settings: Refresh models, the discovered-models list, the reasoning and
    /// insecure-HTTP checks; the panel's Build switch.
    AiRefresh,
    AiModels,
    AiReasoning,
    AiInsecure,
    AiBuild,
    /// Any other chrome surface (panel backgrounds, headers): consumes clicks.
    Surface,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerButton {
    Left,
    Right,
    Middle,
}

/// Input in WINDOW coordinates (origin top-left, y down).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    PointerMove {
        x: f64,
        y: f64,
    },
    PointerDown {
        x: f64,
        y: f64,
        button: PointerButton,
    },
    Escape,
    /// A key while a menubar menu is open (ignored otherwise).
    MenuKey(MenuKey),
    /// One mouse-wheel notch at (x, y) (same coordinates as `PointerDown`); `down` is
    /// a wheel-down (toward the user) notch. Only the category strip takes it today.
    Wheel {
        x: f64,
        y: f64,
        down: bool,
    },
}

/// Keyboard navigation of an open menubar menu (Blender `ui_handle_menu_event`, which
/// today's menus are): arrows move the highlight (wrapping) and open / close submenus or
/// step to the neighbouring menu title; Enter or a row's underlined letter activates it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKey {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Letter(char),
}

/// What the host should do.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Run a registered command by its key (`"line"`, `"save"` ...).
    RunCommand(String),
    /// A toolbar button whose macro or preset answers the command's prompts: start
    /// `command`, then type each answer (`toolbars.activation_lines`). `has_rest`: the
    /// macro continues past a Pause, which is not replayed (the host says so).
    RunToolbar {
        command: String,
        answers: Vec<String>,
        has_rest: bool,
    },
    /// The user chose something that is not implemented: say so (rule 4).
    NotImplemented(String),
    /// An unbuilt (greyed) menu row was clicked. The payload is what to name, as
    /// ui.py `NARWHAL_OT_menu_todo` names it ([`menu_text::todo_subject`]); the host
    /// logs "<subject> is not implemented yet".
    MenuNotImplemented(String),
    /// A toolbar button with nothing bound to the clicked side; the payload is its
    /// label as ui.py `sidebar_click` names it. The host logs "<label>: nothing bound
    /// to that button".
    Unbound(String),
    MenuOpened(String),
    MenuClosed,
    SetToolbarTab(String),
    /// Show this dock panel (opening the dock if it is closed).
    SetDockTab(DockTab),
    /// Close the dock panel, leaving the tab rail.
    CloseDock,
    /// Undock the panel into a floating panel (the host places it).
    UndockPanel,
    /// Put the floating panel back in the dock.
    RedockPanel,
    /// The floating panel's title bar was pressed at this window point: the host
    /// moves the panel with the pointer until release.
    FloatGrab {
        x: f64,
        y: f64,
    },
    /// The floating panel's resize grip was pressed at this window point: the host
    /// resizes the panel with the pointer until release.
    FloatResizeGrab {
        x: f64,
        y: f64,
    },
    /// The docked panel's left edge was pressed at window x: the host changes the
    /// panel's width with the pointer until release.
    DockResizeGrab {
        x: f64,
    },
    SetCurrentLayer(u64),
    ToggleLayerVisible(u64),
    ToggleLayerLocked(u64),
    PickLayerColor(u64),
    OpenLayerMenu(u64),
    /// A left press on a layer NAME: the host times it (ui_core `press_step`): a
    /// double press starts the in-place rename, a single one sets the layer current.
    LayerNamePress(u64),
    /// Open or close the panel's category dropdown.
    ToggleDropdown,
    /// Choose row `k` of the open category dropdown.
    DropdownPick(usize),
    /// Measure the one selected object for the Properties Details rows.
    PropertiesDetails,
    /// Sketch Palette: toggle construction mode for the next entities.
    SketchConstruction,
    /// Sketch Palette: toggle dimension glyphs in the sketch preview.
    SketchShowDimensions,
    /// Sketch Palette: toggle constraint display state in the preview.
    SketchShowConstraints,
    /// Sketch Palette: toggle sketch point markers in the preview.
    SketchShowPoints,
    /// Sketch Palette: run AutoConstrain in the live sketch.
    SketchAutoConstrain,
    /// Sketch Palette: finish the sketch (keep the solved curves).
    SketchFinish,
    /// Sketch Palette: cancel the sketch (discard it).
    SketchCancel,
    /// The sketch value field's R/Ø switch: `true` measures the diameter.
    SketchValueToggle(bool),
    /// A press on the sketch value field itself (the host focuses it).
    SketchValueFocus,
    /// Give the Layers search field the keyboard (or take it away).
    LayerSearchFocus(bool),
    /// The title row's "+": a new top-level layer.
    NewLayer,
    /// The title row's "...": the current layer's context menu.
    OpenCurrentLayerMenu,
    /// Edit a Properties field of the selection (the host asks or opens a picker).
    EditProperty(PropField),
    /// Display panel: apply modes to every viewport (true) or the active one.
    SetDisplayScope(bool),
    /// Osnap panel: toggle the host's osnap row (its index in `ChromeState::osnap`'s
    /// third field).
    ToggleOsnap(usize),
    /// Display panel: set this display mode on the viewports "Apply to" names.
    SetDisplayMode(String),
    /// Display panel: make this pane (index) the active viewport.
    ActivateViewport(usize),
    /// Bug Report: the next category.
    ReportNextCategory,
    /// Bug Report: the text box takes (true) or gives back (false) the keyboard.
    ReportFocus(bool),
    /// Bug Report: toggle a check (`panels::report::CHECKS` index).
    ReportToggle(usize),
    /// Bug Report: write the report.
    ReportSubmit,
    /// Library: the next category filter (All, then each category).
    LibraryNextCategory,
    /// Library: add the current document's file to the library.
    LibraryAddCurrent,
    /// Library: insert this asset (by id) into the document.
    LibraryInsert(String),
    /// Library: the search box takes (true) or gives back (false) the keyboard.
    LibrarySearchFocus(bool),
    /// Library: open a menu (header "+" / "...", or an asset's right-click menu).
    LibraryMenu(panels::library::LibMenu),
    /// Library form controls (P-E3/E4).
    LibraryForm(panels::library::FormControl),
    /// AI panel (applied by [`AiPanel::apply`]): focus a field (None: none), open or
    /// close the settings, the next provider, toggle the document consent.
    AiFocus(Option<AiField>),
    AiToggleSettings,
    AiNextProvider,
    AiToggleConsent,
    /// AI panel (the host's): save the settings, send the message, decide the change.
    AiSaveSettings,
    /// AI panel (the host's): close the settings, discarding the edits (Cancel, or
    /// the Settings toggle while they are open).
    AiCancelSettings,
    /// Send the message, or (while a turn is in flight: the button reads Cancel)
    /// cancel the turn -- the host knows which.
    AiSend,
    /// Start a new conversation.
    AiNewChat,
    /// AI: discover the provider's models; toggle the draft checks; Build on/off.
    AiRefreshModels,
    AiToggleReasoning,
    AiToggleInsecure,
    AiToggleBuild,
    AiDecide(bool),
    /// Chrome-only state changed (hover, open submenu): repaint.
    Redraw,
    /// The chrome took the input and nothing else happens.
    Consumed,
}

/// The laid-out frame: regions plus the hit map, topmost box LAST.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub regions: Regions,
    pub hits: Vec<(Rect, Target)>,
}

impl Frame {
    /// Topmost target at a list-coordinate point (half-open boxes).
    pub fn hit(&self, x: f64, y: f64) -> Option<&Target> {
        self.hits
            .iter()
            .rev()
            .find(|(r, _)| r[0] <= x && x < r[2] && r[1] <= y && y < r[3])
            .map(|(_, t)| t)
    }
    /// The first recorded box for a target.
    pub fn rect_of(&self, target: &Target) -> Option<Rect> {
        self.hits.iter().find(|(_, t)| t == target).map(|(r, _)| *r)
    }
}

/// OURS (the usual toolkit "menu aim"): whether a pointer step `from` -> `to` heads
/// into the open submenu `sub` -- `to` lies inside the triangle from `from` to the
/// submenu's near edge -- so the parent row it crosses must not replace the submenu.
pub fn aims_at_submenu(from: [f64; 2], to: [f64; 2], sub: Rect) -> bool {
    let right = sub[0] >= from[0];
    let ex = if right { sub[0] } else { sub[2] };
    if (to[0] - from[0]) * (ex - from[0]) <= 0.0 {
        return false;
    }
    let (a, b, c) = (from, [ex, sub[1]], [ex, sub[3]]);
    let side = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    let (d1, d2, d3) = (side(a, b, to), side(b, c, to), side(c, a, to));
    let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(neg && pos)
}

/// Text width in pixels for `(text, px)`, as the painter shapes it.
pub type Measure<'a> = dyn FnMut(&str, f64) -> f64 + 'a;

/// The scale of the Blender-drawn bars (menu bar, its menus, status bar): MEASURED on
/// today's app, they never shrink below scale 1 (at 1280 x 800 the panels draw at ~0.65
/// but the menu bar and status bar at 1.0) and grow with the interface scale above it.
pub fn bar_scale(s: f64) -> f64 {
    s.max(1.0)
}

/// Today's brand mark (`launch/narwhal3d.png`), named relative to the icon directory
/// (`narwhal3d/icons`) the host registers icons from.
pub const BRAND_ICON: &str = "../../launch/narwhal3d.png";

/// The chrome: content, open-menu state, hover, and the last frame's hit map.
pub struct Chrome {
    menus: Vec<(String, Vec<MenuRow>)>,
    tabs: Vec<(String, Vec<Button>)>,
    /// Every menu, toolbar and flyout before View > Show Unavailable filtering.
    all_menus: Vec<(String, Vec<MenuRow>)>,
    all_tabs: Vec<(String, Vec<Button>)>,
    all_flyouts: BTreeMap<String, Vec<Button>>,
    /// View > Show Unavailable (ui.py `_show_unavailable`, default on).
    show_unavailable: bool,
    /// Menu commands drawn with a check mark (the View preference choices).
    checked: BTreeSet<String>,
    registered: BTreeSet<String>,
    icon_ids: BTreeMap<String, u32>,
    icons_ready: BTreeSet<String>,
    /// `[menu, row, row, ...]`: the open menu and the open submenu chain.
    open: Option<Vec<usize>>,
    hover: Option<Target>,
    frame: Frame,
    /// Active category and its buttons, recorded at layout for event lookups.
    tool_buttons: Vec<Button>,
    /// Sketch ribbon groups (MitCad layout), recorded at construction.
    sketch_groups: Vec<(String, Vec<Button>)>,
    /// The open panel's content rectangle (list coordinates) at the last layout,
    /// and the largest scroll the Layers / Library content allowed then.
    panel_body: std::cell::Cell<Option<Rect>>,
    /// The category box a dropdown opens under (Library / Bug Report), as drawn.
    dropdown_anchor: std::cell::Cell<Option<Rect>>,
    /// The Library form's name box, as drawn (a press places the caret).
    pub library_name_box: std::cell::Cell<Option<Rect>>,
    /// The AI settings' discovered-models box (its list drops down under it).
    ai_models_anchor: std::cell::Cell<Option<Rect>>,
    /// The Bug Report box's visible rows as drawn: (first char, y lo, y hi, x0, char x
    /// offsets) -- a press puts the caret under the pointer.
    report_rows: std::cell::RefCell<Vec<(usize, f64, f64, f64, Vec<f64>)>>,
    /// The AI transcript's largest scroll (lines), as drawn.
    ai_max: std::cell::Cell<usize>,
    layers_max: std::cell::Cell<usize>,
    library_max: std::cell::Cell<f64>,
    /// Category strip horizontal scroll (physical px) and the strip/limit last drawn.
    category_scroll: f64,
    category_strip: Rect,
    category_max: f64,
    category_step: f64,
    /// Left tool grid vertical scroll per category (physical px), and the grid viewport,
    /// scroll limit and wheel step last drawn (MEASURED ui.py `_tool_scroll`).
    tool_scroll: BTreeMap<String, f64>,
    tool_view: Rect,
    tool_max: f64,
    tool_step: f64,
    tool_category: Option<String>,
    /// Linked flyout toolbars by name (`toolbar_data.FLYOUTS`).
    flyouts: BTreeMap<String, Vec<Button>>,
    /// The open flyout toolbar.
    flyout: Option<Flyout>,
    /// The tool whose linked corner is held down (`ui._sidebar_pressed`): set by a left
    /// press on a corner whose toolbar cannot open, so the press stays visible.
    corner_pressed: Option<usize>,
    /// Where the pointer entered the hovered tool (tooltip anchor, list coordinates).
    tip_anchor: Option<[f64; 2]>,
    /// A press hid the hovered button's tooltip; it stays hidden until the pointer
    /// moves onto another button (Blender closes a tooltip on any press, MEASURED
    /// run7 realenv 02, buttons_nav 01/02, clicks_multi 10).
    tip_dismissed: bool,
    /// The last pointer position (frame coordinates, y up), to re-hover after a menu
    /// closes from the keyboard.
    last_pointer: Option<[f64; 2]>,
}

/// An open floating flyout toolbar (`ui._sidebar_flyout_state`).
#[derive(Clone, Debug, PartialEq)]
struct Flyout {
    /// The linked toolbar's name and the tool (index) that opened it.
    name: String,
    source: usize,
    buttons: Vec<Button>,
}

/// Today's dock card: inset from the window edge and status bar, corner radius
/// (px at scale 1; MEASURED from today's 0.8-scale screenshots: 2 px, 6 px).
/// MEASURED physical px at scale 1 and 1.3 (today's card ends 2 px from the window's
/// right edge and 2 px above the status bar).
const DOCK_CARD_INSET: f64 = 2.0;
const DOCK_CARD_RADIUS: f64 = 7.5;

/// First image id the chrome uses (hosts keep lower ids for their own images).
pub const ICON_ID_BASE: u32 = 1000;

/// A rounded rectangle (list coordinates) with an optional one-pixel `border` outside a
/// `fill` inset by one pixel -- the way today's painter draws boxes and chips
/// (ui_core `cmdbar_paint::round_rect`, same corner tessellation).
/// A 1 px outline of `r` in `c`: the shared hover/focus edge for panel controls
/// that have no hover state of their own (OURS; the old Blender panels lit every
/// widget under the pointer).
pub fn hover_edge(l: &mut DrawList, r: Rect, c: [f64; 4]) -> Result<(), DrawListError> {
    l.rect([r[0], r[1], r[2], r[1] + 1.0], c)?;
    l.rect([r[0], r[3] - 1.0, r[2], r[3]], c)?;
    l.rect([r[0], r[1], r[0] + 1.0, r[3]], c)?;
    l.rect([r[2] - 1.0, r[1], r[2], r[3]], c)
}

pub fn round_rect(
    l: &mut DrawList,
    r: Rect,
    radius: f64,
    fill: [f64; 4],
    border: Option<[f64; 4]>,
) -> Result<(), DrawListError> {
    use narwhal_ui_core::ui_popup_paint_workspace_snapshot::round_rect_tris;
    let mut r = r;
    let mut radius = radius;
    if let Some(b) = border {
        l.tris(&round_rect_tris(r, radius), b)?;
        r = [r[0] + 1.0, r[1] + 1.0, r[2] - 1.0, r[3] - 1.0];
        radius = (radius - 1.0).max(0.0);
    }
    l.tris(&round_rect_tris(r, radius), fill)
}

fn rgba(theme: ThemeId, name: &str) -> [f64; 4] {
    let c = token_rgb(theme, name).unwrap_or([255, 0, 255]);
    [
        c[0] as f64 / 255.0,
        c[1] as f64 / 255.0,
        c[2] as f64 / 255.0,
        1.0,
    ]
}

/// A highlighted dropdown row's background, for every row, built or not. MEASURED
/// today (menu_hover, NARWHAL3D_THEME light / dark): rgb(211, 214, 217) / rgb(88, 88, 88).
fn menu_hover_bg(theme: ThemeId) -> [f64; 4] {
    let c = match theme {
        ThemeId::Light => [211.0, 214.0, 217.0],
        _ => [88.0, 88.0, 88.0],
    };
    [c[0] / 255.0, c[1] / 255.0, c[2] / 255.0, 1.0]
}

/// MEASURED ui.py `_draw_pane_title`: the viewport corner button's maximize / restore
/// icons (`v4-viewport-maximize.png` / `-restore.png`).
/// MEASURED today's submenu arrow: the text colour at this opacity (#858C95 over white
/// from TEXT #253343).
pub const MENU_ARROW_ALPHA: f64 = 0.56;

/// MEASURED today's greyed menu rows (mouse_qa menus/menus 01, light theme): the
/// darkest ink of "Revert" is #8F969E over white, TEXT #253343 at half opacity
/// (Blender draws an inactive row's text at 0.5 alpha).
pub const MENU_DISABLED_ALPHA: f64 = 0.5;

/// A greyed dropdown row's label colour: the row text at [`MENU_DISABLED_ALPHA`].
pub fn menu_disabled_ink(theme: ThemeId) -> [f64; 4] {
    let mut ink = rgba(theme, "TEXT");
    ink[3] *= MENU_DISABLED_ALPHA;
    ink
}

/// The flyout mark that starts a tooltip's link line (`toolbar::sidebar_tooltip_lines`).
pub const FLYOUT_MARK: char = '\u{25E2}';
/// Its advance in em, MEASURED on today's tooltip (the mark plus its gap to the text).
pub const FLYOUT_MARK_ADVANCE: f64 = 0.62;
pub const VIEWPORT_CORNER_ICONS: [&str; 2] =
    ["v4-viewport-maximize.png", "v4-viewport-restore.png"];

/// Host command prefix of View > Theme rows (`__view_theme:light` / `:dark`).
pub const VIEW_THEME: &str = "__view_theme:";
/// Host command prefix of View > Interface Scale rows (percent, 0 = Automatic).
pub const VIEW_SCALE: &str = "__view_scale:";
/// File > Recent Files: MEASURED today's row reads "Recent Files" (the resource label).
pub const RECENT_FILES_LABEL: &str = "Recent Files";
/// Host command of the View > Show Unavailable row (toggles).
pub const VIEW_SHOW_UNAVAILABLE: &str = "__view_show_unavailable";
/// MEASURED narwhal3d/uiscale.py `CHOICES`: the fixed Interface Scale percents.
pub const SCALE_CHOICES: [i64; 8] = [75, 90, 100, 110, 125, 150, 175, 200];

/// `rows` without unavailable rows (ui.py `_todo_row` / submenu filtering), dropping
/// submenus left empty and collapsing separators (menubar.collapse_separators).
fn available_rows(rows: &[MenuRow]) -> Vec<MenuRow> {
    let mut out: Vec<MenuRow> = Vec::new();
    for r in rows {
        match r {
            MenuRow::Separator => {
                if !matches!(out.last(), None | Some(MenuRow::Separator)) {
                    out.push(MenuRow::Separator);
                }
            }
            MenuRow::Item { enabled: false, .. } | MenuRow::Submenu { enabled: false, .. } => {}
            MenuRow::Submenu {
                label,
                rows,
                enabled,
            } => {
                let sub = available_rows(rows);
                if !sub.is_empty() {
                    out.push(MenuRow::Submenu {
                        label: label.clone(),
                        rows: sub,
                        enabled: *enabled,
                    });
                }
            }
            item => out.push(item.clone()),
        }
    }
    if matches!(out.last(), Some(MenuRow::Separator)) {
        out.pop();
    }
    out
}

/// The draw-list IMAGE flags for an icon in theme `t` (ui.py `_draw_icon`).
pub fn icon_flags(t: ThemeId, enabled: bool) -> u32 {
    use narwhal_ui_core::draw_list::{IMAGE_DARK, IMAGE_TONE, IMAGE_UNAVAILABLE};
    match (t, enabled) {
        (ThemeId::Light, true) => 0,
        (ThemeId::Light, false) => IMAGE_TONE | IMAGE_UNAVAILABLE,
        (ThemeId::Dark, true) => IMAGE_TONE | IMAGE_DARK,
        (ThemeId::Dark, false) => IMAGE_TONE | IMAGE_DARK | IMAGE_UNAVAILABLE,
    }
}

fn rgb8(c: [u8; 3]) -> [f64; 4] {
    [
        c[0] as f64 / 255.0,
        c[1] as f64 / 255.0,
        c[2] as f64 / 255.0,
        1.0,
    ]
}

impl Chrome {
    /// Loads menus and toolbars for a command registry (lowercase command keys).
    pub fn new(registered: &BTreeSet<String>) -> Result<Self, String> {
        let mut menus = content::menus(registered)?;
        // OURS: native-host View options, not a measured reference-application menu extension.
        if registered.contains("viewgizmo") {
            if let Some((_, rows)) = menus.iter_mut().find(|(title, _)| title == "View") {
                rows.push(MenuRow::Submenu {
                    label: "View options".into(),
                    enabled: true,
                    rows: vec![MenuRow::Item {
                        label: "Axis gizmo (toggle)".into(),
                        command: Some("viewgizmo".into()),
                        enabled: true,
                    }],
                });
            }
        }

        // MEASURED ui.py `_draw_view_preferences`: today's View menu carries Theme,
        // Interface Scale and Show Unavailable before its first separator. Their rows
        // run host commands ([`VIEW_THEME`], [`VIEW_SCALE`], [`VIEW_SHOW_UNAVAILABLE`]).
        if let Some((_, rows)) = menus.iter_mut().find(|(title, _)| title == "View") {
            let item = |label: &str, command: String| MenuRow::Item {
                label: label.into(),
                command: Some(command),
                enabled: true,
            };
            let mut scale = vec![item("Automatic", format!("{VIEW_SCALE}0"))];
            for p in SCALE_CHOICES {
                scale.push(item(&format!("{p}%"), format!("{VIEW_SCALE}{p}")));
            }
            let block = [
                MenuRow::Separator,
                MenuRow::Submenu {
                    label: "Theme".into(),
                    rows: vec![
                        item("Light", format!("{VIEW_THEME}light")),
                        item("Dark", format!("{VIEW_THEME}dark")),
                    ],
                    enabled: true,
                },
                MenuRow::Submenu {
                    label: "Interface Scale".into(),
                    rows: scale,
                    enabled: true,
                },
                item("Show Unavailable", VIEW_SHOW_UNAVAILABLE.into()),
            ];
            let at = rows
                .iter()
                .position(|r| *r == MenuRow::Separator)
                .unwrap_or(rows.len());
            rows.splice(at..at, block);
        }
        let content::Toolbars { tabs, flyouts } = content::toolbars()?;
        let mut names: BTreeSet<String> = BTreeSet::new();
        for (name, _) in &tabs {
            if let Some(icon) = toolbar::category_icon(name) {
                names.insert(icon.to_owned());
            }
        }
        for b in tabs
            .iter()
            .flat_map(|t| &t.1)
            .chain(flyouts.values().flatten())
        {
            if let Some(icon) = &b.icon {
                names.insert(icon.clone());
            }
        }
        for tab in DockTab::ALL {
            names.insert(tab.icon().to_owned());
        }
        names.insert(BRAND_ICON.to_owned());
        for icon in VIEWPORT_CORNER_ICONS {
            names.insert(icon.to_owned());
        }
        let icon_ids = names
            .into_iter()
            .enumerate()
            .map(|(i, n)| (n, ICON_ID_BASE + i as u32))
            .collect();
        Ok(Self {
            all_menus: menus.clone(),
            all_tabs: tabs.clone(),
            all_flyouts: flyouts.clone(),
            show_unavailable: true,
            checked: BTreeSet::new(),
            menus,
            tabs,
            registered: registered.clone(),
            icon_ids,
            icons_ready: BTreeSet::new(),
            open: None,
            hover: None,
            frame: Frame::default(),
            tool_buttons: Vec::new(),
            sketch_groups: content::sketch_groups(),
            category_scroll: 0.0,
            category_strip: [0.0; 4],
            category_max: 0.0,
            category_step: 0.0,
            tool_scroll: BTreeMap::new(),
            tool_view: [0.0; 4],
            tool_max: 0.0,
            tool_step: 0.0,
            tool_category: None,
            flyouts,
            flyout: None,
            corner_pressed: None,
            tip_anchor: None,
            tip_dismissed: false,
            last_pointer: None,
            panel_body: std::cell::Cell::new(None),
            dropdown_anchor: std::cell::Cell::new(None),
            library_name_box: std::cell::Cell::new(None),
            ai_models_anchor: std::cell::Cell::new(None),
            ai_max: std::cell::Cell::new(0),
            report_rows: std::cell::RefCell::new(Vec::new()),
            layers_max: std::cell::Cell::new(0),
            library_max: std::cell::Cell::new(0.0),
        })
    }

    /// Applies the View preferences the host keeps: the chosen theme and interface
    /// scale percent (0 = Automatic, whose row reads `Automatic (auto_percent%)` as in
    /// ui.py `NARWHAL_MT_interface_scale`) are checked, and with `show_unavailable`
    /// off every unavailable menu row, tool and flyout tool is hidden (ui.py
    /// `set_show_unavailable`, whose check mark shows the hiding state).
    pub fn set_view_prefs(
        &mut self,
        theme: ThemeId,
        scale_percent: i64,
        auto_percent: i64,
        show_unavailable: bool,
    ) {
        let auto_label = format!("Automatic ({auto_percent}%)");
        let auto_cmd = format!("{VIEW_SCALE}0");
        fn relabel(rows: &mut [MenuRow], cmd: &str, label: &str) {
            for r in rows {
                match r {
                    MenuRow::Item {
                        command: Some(c),
                        label: l,
                        ..
                    } if c == cmd => {
                        *l = label.to_owned();
                    }
                    MenuRow::Submenu { rows, .. } => relabel(rows, cmd, label),
                    _ => {}
                }
            }
        }
        for (_, rows) in &mut self.all_menus {
            relabel(rows, &auto_cmd, &auto_label);
        }
        let theme_name = match theme {
            ThemeId::Light => "light",
            ThemeId::Dark => "dark",
        };
        self.checked = [
            format!("{VIEW_THEME}{theme_name}"),
            format!("{VIEW_SCALE}{scale_percent}"),
        ]
        .into_iter()
        .collect();
        if !show_unavailable {
            self.checked.insert(VIEW_SHOW_UNAVAILABLE.into());
        }
        if self.show_unavailable != show_unavailable {
            self.show_unavailable = show_unavailable;
            self.flyout = None;
            self.tool_scroll.clear();
        }
        if show_unavailable {
            self.menus = self.all_menus.clone();
            self.tabs = self.all_tabs.clone();
            self.flyouts = self.all_flyouts.clone();
        } else {
            self.menus = self
                .all_menus
                .iter()
                .map(|(t, rows)| (t.clone(), available_rows(rows)))
                .collect();
            let tabs: Vec<_>;
            let flyouts: BTreeMap<_, _>;
            {
                let keep = |v: &Vec<Button>| -> Vec<Button> {
                    v.iter()
                        .filter(|b| self.button_enabled(b, false))
                        .cloned()
                        .collect()
                };
                tabs = self
                    .all_tabs
                    .iter()
                    .map(|(n, v)| (n.clone(), keep(v)))
                    .collect();
                flyouts = self
                    .all_flyouts
                    .iter()
                    .map(|(n, v)| (n.clone(), keep(v)))
                    .collect();
            }
            self.tabs = tabs;
            self.flyouts = flyouts;
        }
        if self
            .open
            .as_ref()
            .is_some_and(|p| self.rows_at(&p[..p.len().min(1)]).is_none())
        {
            self.open = None;
        }
    }
    /// Whether View > Show Unavailable is on.
    pub fn show_unavailable(&self) -> bool {
        self.show_unavailable
    }
    /// Whether a menu command row draws a check mark.
    pub fn is_checked(&self, command: &str) -> bool {
        self.checked.contains(command)
    }

    pub fn menus(&self) -> &[(String, Vec<MenuRow>)] {
        &self.menus
    }

    /// File > Recent File (ui.NARWHAL_MT_recent_files): one row per `(label, command)`,
    /// newest first, each running its command (`Open "<path>"`). With none the submenu
    /// shows the disabled row "(no recent files)".
    pub fn set_recent_files(&mut self, files: &[(String, String)]) {
        fn walk(rows: &mut [MenuRow], files: &[(String, String)]) {
            for row in rows {
                let recent = match row {
                    MenuRow::Item { label, command, .. } => {
                        command.as_deref() == Some("__recent_files__")
                            || label == RECENT_FILES_LABEL
                    }
                    MenuRow::Submenu { label, rows, .. } => {
                        if label != RECENT_FILES_LABEL {
                            walk(rows, files);
                        }
                        label == RECENT_FILES_LABEL
                    }
                    MenuRow::Separator => false,
                };
                if recent {
                    let mut items: Vec<MenuRow> = files
                        .iter()
                        .map(|(label, command)| MenuRow::Item {
                            label: label.clone(),
                            command: Some(command.clone()),
                            enabled: true,
                        })
                        .collect();
                    if items.is_empty() {
                        items.push(MenuRow::Item {
                            label: "(no recent files)".into(),
                            command: None,
                            enabled: false,
                        });
                    }
                    *row = MenuRow::Submenu {
                        label: RECENT_FILES_LABEL.into(),
                        rows: items,
                        enabled: true,
                    };
                }
            }
        }
        // The full menus keep the list, so toggling Show Unavailable keeps it too; the
        // shown menus are then re-filtered.
        for (_, rows) in &mut self.all_menus {
            walk(rows, files);
        }
        self.menus = if self.show_unavailable {
            self.all_menus.clone()
        } else {
            self.all_menus
                .iter()
                .map(|(t, rows)| (t.clone(), available_rows(rows)))
                .collect()
        };
    }
    pub fn toolbar_tabs(&self) -> &[(String, Vec<Button>)] {
        &self.tabs
    }
    /// Linked flyout toolbars by name.
    pub fn flyouts(&self) -> &BTreeMap<String, Vec<Button>> {
        &self.flyouts
    }
    /// The open flyout toolbar's name.
    pub fn open_flyout(&self) -> Option<&str> {
        self.flyout.as_ref().map(|f| f.name.as_str())
    }
    /// Whether a button's primary (or right-click) action can run here.
    pub fn button_enabled(&self, b: &Button, right: bool) -> bool {
        let c = if right { &b.right_command } else { &b.command };
        c.as_ref().is_some_and(|c| self.registered.contains(c)) && (right || b.available)
    }
    /// `toolbars.sidebar_tooltip_lines`: the hover description of a button -- its
    /// action, the right-click alternate, the linked toolbar -- with unavailable
    /// actions marked.
    pub fn tooltip_lines(&self, b: &Button) -> Vec<String> {
        toolbar::sidebar_tooltip_lines(
            &b.text,
            &b.tooltip,
            b.command.as_deref(),
            b.right_command.as_deref(),
            &b.right_tooltip,
            None,
            b.link.as_deref(),
            self.button_enabled(b, false),
            self.button_enabled(b, true),
        )
    }
    /// What clicking a toolbar button does (`ui.sidebar_click`).
    fn activate(&self, b: &Button, right: bool) -> Vec<Action> {
        let (lines, has_rest) = content::activation(b, right);
        let Some(command) = lines.first().cloned() else {
            // MEASURED ui.py sidebar_click: `(right_tooltip if right else tooltip) or
            // text`, then "<label>: nothing bound to that button".
            let tip = if right { &b.right_tooltip } else { &b.tooltip };
            let label = if tip.is_empty() { &b.text } else { tip };
            return vec![Action::Unbound(label.clone())];
        };
        if !self.button_enabled(b, right) {
            return vec![Action::NotImplemented(command)];
        }
        if lines.len() == 1 && !has_rest {
            return vec![Action::RunCommand(command)];
        }
        vec![Action::RunToolbar {
            command,
            answers: lines[1..].to_vec(),
            has_rest,
        }]
    }
    /// Every icon file the chrome may draw and the image id it draws it with.
    /// Draws a registered icon into `l` (the host's viewport chrome uses the same
    /// painter); false when the icon is not loaded, so the caller draws its fallback.
    pub fn draw_icon(
        &self,
        l: &mut DrawList,
        name: &str,
        rect: Rect,
        t: ThemeId,
    ) -> Result<bool, DrawListError> {
        self.icon(l, name, rect, t, true)
    }
    pub fn icon_ids(&self) -> &BTreeMap<String, u32> {
        &self.icon_ids
    }
    /// Tell the chrome an icon is registered with the painter under its id. Icons not
    /// marked ready are never drawn (the painter rejects unknown image ids); their
    /// buttons draw a text label instead.
    pub fn mark_icon_ready(&mut self, name: &str) {
        if self.icon_ids.contains_key(name) {
            self.icons_ready.insert(name.to_owned());
        }
    }
    /// Loads every icon from `dir` (the packaged `narwhal3d/icons`), registers it with
    /// `painter` and marks it ready. Returns how many loaded; missing files are skipped.
    pub fn register_icons(
        &mut self,
        painter: &mut narwhal_ui_paint_wgpu::Painter,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        dir: &std::path::Path,
    ) -> usize {
        let mut loaded = 0;
        let ids: Vec<(String, u32)> = self.icon_ids.iter().map(|(n, i)| (n.clone(), *i)).collect();
        for (name, id) in ids {
            let Ok(img) = narwhal_ui_paint_wgpu::RgbaImage::load_png(&dir.join(&name)) else {
                continue;
            };
            if painter
                .register_image(device, queue, id, img.width, img.height, &img.pixels)
                .is_ok()
            {
                self.icons_ready.insert(name);
                loaded += 1;
            }
        }
        loaded
    }

    pub fn open_menu(&self) -> Option<&[usize]> {
        self.open.as_deref()
    }
    /// The open dock panel's body (below its title row) as last drawn, list
    /// coordinates.
    pub fn panel_body(&self) -> Option<Rect> {
        self.panel_body.get()
    }

    pub fn frame(&self) -> &Frame {
        &self.frame
    }
    pub fn hover(&self) -> Option<&Target> {
        self.hover.as_ref()
    }

    /// The category whose tool grid was last drawn (the one a wheel notch scrolls).
    fn tool_scroll_key(&self) -> Option<String> {
        self.tool_category.clone()
    }

    fn active_tab<'a>(&'a self, state: &'a ChromeState) -> Option<&'a str> {
        state
            .active_tab
            .as_deref()
            .filter(|t| self.tabs.iter().any(|(n, _)| n == t))
            .or_else(|| self.tabs.first().map(|(n, _)| n.as_str()))
    }

    /// Region rectangles for a window, list coordinates.
    pub fn regions(width: u32, height: u32, scale: f64) -> Regions {
        Self::regions_dock(width, height, scale, true)
    }

    /// [`Self::regions`] with the dock panel open or closed (closed: the right band is
    /// only the tab rail).
    pub fn regions_dock(width: u32, height: u32, scale: f64, dock_open: bool) -> Regions {
        let panel_w = if dock_open { m::RIGHT_PANEL_W } else { 0.0 };
        Self::regions_panel(width, height, scale, panel_w)
    }

    /// The regions for `state`: the docked panel at its own width ([`ChromeState::dock_width`]).
    pub fn regions_state(width: u32, height: u32, state: &ChromeState) -> Regions {
        let panel_w = if state.docked_open() {
            state.dock_width
        } else {
            0.0
        };
        let mut r = Self::regions_layout(width, height, state.scale, panel_w, state.compact);
        // OURS (MitCad look): with the Sketch category active, a ribbon
        // band sits under the category strip and the viewports take the
        // full width (no left tool palette column).
        if state.active_tab.as_deref() == Some("Sketch") {
            let s = state.scale;
            let rh = 92.0 * s;
            let w = r.menubar[2];
            r.ribbon = [0.0, r.category[1] - rh, w, r.category[1]];
            r.console = [0.0, r.console[1] - rh, w, r.console[3] - rh];
            let body_top = (r.console[1] + m::COMMAND_MARGIN * s - m::BODY_GAP_TOP)
                .round()
                .clamp(r.status[3], r.console[3]);
            r.left = [0.0, r.status[3], 0.0, body_top];
            r.right = [r.right[0], r.status[3], r.right[2], body_top];
            r.viewport = [0.0, r.status[3], r.right[0], body_top];
        }
        r
    }

    /// The regions with a docked panel `panel_w` wide (scale 1; 0 = closed).
    pub fn regions_panel(width: u32, height: u32, scale: f64, panel_w: f64) -> Regions {
        Self::regions_layout(width, height, scale, panel_w, false)
    }

    /// [`Self::regions_panel`] in the standard or the compact layout preset (#1815: a
    /// shorter category strip; the viewports take the height it frees).
    pub fn regions_layout(
        width: u32,
        height: u32,
        scale: f64,
        panel_w: f64,
        compact: bool,
    ) -> Regions {
        let (w, h, s) = (width as f64, height as f64, scale);
        let menubar = [0.0, (h - m::MENUBAR_H * bar_scale(s)).max(0.0), w, h];
        let strip_h = if compact {
            m::COMPACT_CATEGORY_H
        } else {
            m::CATEGORY_H
        };
        let category = [0.0, (menubar[1] - strip_h * s).max(0.0), w, menubar[1]];
        let console_h = (m::COMMAND_BOX_H + 2.0 * m::COMMAND_MARGIN) * s;
        let console = [0.0, (category[1] - console_h).max(0.0), w, category[1]];
        let status_top = (m::STATUS_H * bar_scale(s) - m::STATUS_TRIM)
            .max(0.0)
            .min(console[1]);
        let status = [0.0, 0.0, w, status_top];
        // MEASURED: the body (side panels, panes) starts BODY_GAP_TOP px under the
        // console BOX, not under its margin: 180 px down at scale 1, 232 at 1.3.
        // Blender lays its areas out in whole pixels: MEASURED 232 (not 232.2) at 1.3.
        let body_top = (console[1] + m::COMMAND_MARGIN * s - m::BODY_GAP_TOP)
            .round()
            .clamp(status_top, console[3]);
        // MEASURED: the left panel's card ends at 162 px at 1.3 (124 x 1.3 = 161.2).
        let left_x1 = (m::LEFT_PANEL_W * s).ceil().min(w);
        let right_x0 = (w - (m::RIGHT_RAIL_W + panel_w) * s).max(left_x1);
        Regions {
            menubar,
            category,
            ribbon: [0.0, 0.0, 0.0, 0.0],
            console,
            left: [0.0, status_top, left_x1, body_top],
            right: [right_x0, status_top, w, body_top],
            status,
            viewport: [left_x1, status_top, right_x0, body_top],
        }
    }

    /// Lays the chrome out for a `width` x `height` window, draws it into `l` (call it
    /// AFTER the host's own UI so dropdowns end up on top) and records the hit map.
    pub fn layout(
        &mut self,
        width: u32,
        height: u32,
        state: &ChromeState,
        measure: &mut Measure,
        l: &mut DrawList,
    ) -> Result<&Frame, DrawListError> {
        let s = state.scale;
        let t = state.theme;
        let regions = Self::regions_state(width, height, state);
        let mut hits: Vec<(Rect, Target)> = Vec::new();
        // MEASURED: the row(s) between the console band and the body are APP_BG.
        if regions.viewport[3] < regions.console[1] {
            l.rect(
                [0.0, regions.viewport[3], width as f64, regions.console[1]],
                rgba(t, "APP_BG"),
            )?;
        }

        self.draw_menubar(l, &regions, state, measure, &mut hits)?;
        self.draw_category(l, &regions, state, measure, &mut hits)?;
        self.draw_ribbon(l, &regions, state, measure, &mut hits)?;
        self.draw_left(l, &regions, state, measure, &mut hits)?;
        self.draw_right(l, &regions, state, measure, &mut hits)?;
        self.draw_float(l, width, height, state, measure, &mut hits)?;
        if state.docked_open() {
            // OURS: the grab zone, DOCK_EDGE_GRAB px either side of the panel's edge.
            let (x, r) = (regions.right[0], regions.right);
            let g = Self::DOCK_EDGE_GRAB * s;
            hits.push(([x - g, r[1], x + g, r[3]], Target::DockEdge));
        }
        self.draw_flyout(l, width, height, &regions, t, s, &mut hits)?;
        // MitCad's sketch value field floats over the viewport (its
        // bottom-left corner here), above the tools, below the tooltip.
        self.draw_sketch_value(l, height as f64, &regions, state, measure, &mut hits)?;
        self.draw_tooltip(l, width, height, t, s, measure, &hits)?;
        self.draw_category_tip(l, width, state, measure, &hits)?;
        if self.open.is_some() {
            self.draw_dropdowns(
                l,
                width,
                &regions,
                t,
                bar_scale(s),
                state.accels.as_ref(),
                measure,
                &mut hits,
            )?;
        }
        // P-E6: Library tooltip and drag ghost, over everything.
        self.draw_library_overlay(l, width, height, state, measure, &mut hits)?;
        self.frame = Frame {
            width,
            height,
            regions,
            hits,
        };
        Ok(&self.frame)
    }

    /// Convenience for hosts and tests: a fresh list with only the chrome, decoded for
    /// the painter.
    pub fn paint_list(
        &mut self,
        width: u32,
        height: u32,
        state: &ChromeState,
        measure: &mut Measure,
    ) -> Result<narwhal_ui_paint_wgpu::PaintList, DrawListError> {
        let mut l = DrawList::new(width, height, 1)?;
        self.layout(width, height, state, measure, &mut l)?;
        narwhal_ui_paint_wgpu::decode_v4(&l.finish()?)
    }

    fn draw_menubar(
        &self,
        l: &mut DrawList,
        r: &Regions,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, bar_scale(state.scale));
        let bar = r.menubar;
        l.rect(bar, rgba(t, "BAR_BG"))?;
        l.rect(
            [bar[0], bar[1], bar[2], bar[1] + 1.0],
            rgba(t, "BAR_BORDER"),
        )?;
        hits.push((bar, Target::Surface));
        let font = m::MENU_FONT * s;
        let mut x = 4.0 * s;
        // Today's app mark at the left of the bar (MEASURED ui.py `_draw_narwhal_menubar`:
        // a label with the brand icon, then the menus), when the image loaded.
        let size = m::BRAND_ICON_PX * s;
        let top = bar[3] - (bar[3] - bar[1] - size) / 2.0;
        let brand = [
            m::BRAND_ICON_X * s,
            top - size,
            m::BRAND_ICON_X * s + size,
            top,
        ];
        // The brand mark is a menubar label image, never toned (ThemeId::Light, enabled
        // gives no IMAGE flags).
        if self.icon(l, BRAND_ICON, brand, ThemeId::Light, true)? {
            x += m::BRAND_ADVANCE * s;
        }
        let open_menu = self.open.as_ref().map(|p| p[0]);
        for (i, (title, _)) in self.menus.iter().enumerate() {
            let w = measure(title, font) + 2.0 * m::MENU_TITLE_PAD_X * s;
            let b = [x, bar[1] + 1.0, x + w, bar[3]];
            let hovered = self.hover == Some(Target::MenuTitle(i));
            // MEASURED today: the open title's highlight is inset in the bar (x from
            // the title's left + 2, y 4..21 of a 25 px bar); the hit box stays full.
            let lit = [
                b[0] + m::MENU_TITLE_INSET_X * s,
                bar[1] + m::MENU_TITLE_INSET_BOTTOM * s,
                b[2] - s,
                bar[3] - m::MENU_TITLE_INSET_TOP * s,
            ];
            if open_menu == Some(i) {
                l.rect(lit, rgba(t, "ACCENT_DEEP"))?;
            } else if hovered {
                // MEASURED today (menu_hover 04): a hovered title with every menu
                // closed is lit like the open one.
                l.rect(lit, rgba(t, "ACCENT_DEEP"))?;
            }
            let base = b[1] + ((b[3] - b[1]) - font) / 2.0 + 2.0 * s;
            l.text(
                x + m::MENU_TITLE_PAD_X * s,
                base,
                font,
                0,
                rgba(t, "BAR_TEXT"),
                title.as_bytes(),
            )?;
            hits.push((b, Target::MenuTitle(i)));
            x += w;
        }
        Ok(())
    }

    fn draw_category(
        &mut self,
        l: &mut DrawList,
        r: &Regions,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        let strip = r.category;
        l.rect(strip, rgba(t, "RIBBON_BG"))?;
        l.rect(
            [strip[0], strip[1], strip[2], strip[1] + 1.0],
            rgba(t, "BAR_BORDER"),
        )?;
        hits.push((strip, Target::Surface));
        self.category_strip = strip;
        self.category_step = m::CATEGORY_WHEEL_STEP * s;
        let Ok(snap) = toolbar::build_category_scroll_snapshot(
            0,
            self.tabs.len(),
            strip,
            self.category_scroll,
            if state.compact {
                m::COMPACT_CATEGORY_BUTTON_W * s
            } else {
                m::CATEGORY_BUTTON_W * s
            },
            m::CATEGORY_GAP * s,
            m::CATEGORY_PAD_X * s,
        ) else {
            return Ok(());
        };
        // Stale offsets (window grown, scale changed) clamp to the current limit.
        self.category_max = snap.max_offset;
        self.category_scroll = snap.offset;
        let active = self.active_tab(state);
        let label_px = m::CATEGORY_LABEL_FONT * s;
        let icon_px = m::CATEGORY_ICON * s;
        for cell in &snap.cells {
            let name = &self.tabs[cell.index as usize].0;
            let [x0, _, x1, _] = cell.rect;
            let (y0, y1) = (
                strip[1] + m::CATEGORY_INSET * s,
                strip[3] - m::CATEGORY_INSET * s,
            );
            // MEASURED ui_core `cmdbar_paint::paint_tab_row` (today's strip): active and
            // hovered buttons are CHIP_RADIUS chips; every inactive button has a soft
            // BAR_BORDER separator just right of it, inset 8 px top and bottom.
            let is_active = active == Some(name.as_str());
            let radius = m::CHIP_RADIUS * s;
            if is_active {
                round_rect(l, [x0, y0, x1, y1], radius, rgba(t, "ACCENT_DEEP"), None)?;
            } else {
                if self.hover == Some(Target::Category(name.clone())) {
                    round_rect(l, [x0, y0, x1, y1], radius, rgba(t, "RIBBON_HOVER"), None)?;
                }
                let mut soft = rgba(t, "BAR_BORDER");
                soft[3] = m::CATEGORY_SEP_ALPHA;
                l.rect(
                    [
                        x1 + m::CATEGORY_SEP_X0 * s,
                        y0 + m::CATEGORY_SEP_INSET * s,
                        x1 + m::CATEGORY_SEP_X1 * s,
                        y1 - m::CATEGORY_SEP_INSET * s,
                    ],
                    soft,
                )?;
            }
            let cx = (x0 + x1) / 2.0;
            let icon_top = if state.compact {
                ((y0 + y1) / 2.0 + icon_px / 2.0).round()
            } else {
                y1 - m::CATEGORY_ICON_TOP * s
            };
            if let Some(icon) = toolbar::category_icon(name) {
                self.icon(
                    l,
                    icon,
                    [
                        cx - icon_px / 2.0,
                        icon_top - icon_px,
                        cx + icon_px / 2.0,
                        icon_top,
                    ],
                    t,
                    true,
                )?;
            }
            if state.category_labels_shown() {
                let tw = measure(name, label_px);
                let colour = if is_active {
                    "BAR_TEXT_STRONG"
                } else {
                    "BAR_TEXT"
                };
                l.text(
                    cx - tw / 2.0,
                    y0 + m::CATEGORY_LABEL_BASE * s,
                    label_px,
                    0,
                    rgba(t, colour),
                    name.as_bytes(),
                )?;
            }
            hits.push((cell.hit_rect, Target::Category(name.clone())));
        }
        Ok(())
    }

    /// Draws a registered icon. MEASURED ui.py `_image_shader` / `_draw_icon`: in Dark
    /// every icon takes the tone shader (contrast); an unavailable one (`enabled`
    /// false) is toned grey and faint in either theme.
    fn icon(
        &self,
        l: &mut DrawList,
        name: &str,
        rect: Rect,
        t: ThemeId,
        enabled: bool,
    ) -> Result<bool, DrawListError> {
        match self.icon_ids.get(name) {
            Some(&id) if self.icons_ready.contains(name) => {
                l.blend(true)?;
                l.image(
                    rect.map(f64::round),
                    [0.0, 0.0, 1.0, 1.0],
                    id,
                    icon_flags(t, enabled),
                )?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// OURS (MitCad look): the sketch ribbon under the category strip —
    /// grouped icon+label buttons with group captions, shown only while
    /// the Sketch category is active. Tool targets and order match the
    /// flat Sketch tab list, so presses resolve through `tool_buttons`.
    fn draw_ribbon(
        &mut self,
        l: &mut DrawList,
        r: &Regions,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        let band = r.ribbon;
        if band[3] - band[1] <= 0.0 {
            return Ok(());
        }
        self.tool_buttons = self
            .sketch_groups
            .iter()
            .flat_map(|(_, buttons)| buttons.clone())
            .collect();
        l.rect(band, rgba(t, "PANEL_BG"))?;
        l.rect(
            [band[0], band[1], band[2], band[1] + 1.0],
            rgba(t, "BORDER"),
        )?;
        hits.push((band, Target::Surface));
        let cell_w = 62.0 * s;
        let icon_px = 26.0 * s;
        let caption_h = 14.0 * s;
        let label_px = 9.5 * s;
        let cap_px = 9.0 * s;
        let mut x = band[0] + 8.0 * s;
        let mut idx = 0usize;
        for (gname, buttons) in self.sketch_groups.clone() {
            if buttons.is_empty() {
                continue;
            }
            let gx0 = x;
            let gw = cell_w * buttons.len() as f64;
            for b in &buttons {
                let cell = [x, band[1] + caption_h, x + cell_w, band[3]];
                let active = state.sketch_tool.as_deref() == Some(b.text.as_str());
                if active {
                    l.rect(cell, rgba(t, "ACCENT_SOFT"))?;
                } else if self.hover == Some(Target::Tool(idx)) {
                    l.rect(cell, rgba(t, "TOOL_HOVER"))?;
                }
                let enabled = self.button_enabled(b, false);
                let cx = x + cell_w / 2.0;
                let icon_top = band[3] - 7.0 * s;
                let drew = match &b.icon {
                    Some(icon) => self.icon(
                        l,
                        icon,
                        [
                            cx - icon_px / 2.0,
                            icon_top - icon_px,
                            cx + icon_px / 2.0,
                            icon_top,
                        ],
                        t,
                        enabled,
                    )?,
                    None => false,
                };
                if !drew {
                    let label = if b.text.is_empty() {
                        &b.tooltip
                    } else {
                        &b.text
                    };
                    let initial: String = label.chars().take(2).collect();
                    let tw = measure(&initial, label_px);
                    l.text(
                        cx - tw / 2.0,
                        icon_top - icon_px / 2.0,
                        label_px,
                        0,
                        rgba(t, "TEXT"),
                        initial.as_bytes(),
                    )?;
                }
                let tw = measure(&b.text, label_px);
                l.text(
                    cx - tw / 2.0,
                    band[1] + caption_h + 3.0 * s,
                    label_px,
                    0,
                    rgba(t, if enabled { "TEXT" } else { "TEXT_MUTED" }),
                    b.text.as_bytes(),
                )?;
                hits.push((cell, Target::Tool(idx)));
                idx += 1;
                x += cell_w;
                if x > band[2] {
                    break;
                }
            }
            let ctw = measure(&gname, cap_px);
            l.text(
                gx0 + gw / 2.0 - ctw / 2.0,
                band[1] + 3.0 * s,
                cap_px,
                0,
                rgba(t, "TEXT_MUTED"),
                gname.as_bytes(),
            )?;
            l.rect(
                [
                    x + 4.0 * s,
                    band[1] + 8.0 * s,
                    x + 4.0 * s + 1.0,
                    band[3] - 8.0 * s,
                ],
                rgba(t, "BORDER"),
            )?;
            x += 10.0 * s;
            if x > band[2] {
                break;
            }
        }
        Ok(())
    }

    fn draw_left(
        &mut self,
        l: &mut DrawList,
        r: &Regions,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        // OURS (MitCad look): the sketch ribbon replaces the left palette
        // while the Sketch category is active (draw_ribbon recorded the
        // tool buttons for event lookups).
        if r.ribbon[3] - r.ribbon[1] > 0.0 {
            return Ok(());
        }
        // MEASURED: today's card stands LEFT_CARD_X px in from the window edge and
        // BODY_GAP_BOTTOM px above the status bar, on APP_BG.
        let band = r.left;
        let panel = [
            (band[0] + m::LEFT_CARD_X).min(band[2]),
            (band[1] + m::BODY_GAP_BOTTOM).min(band[3]),
            band[2],
            band[3],
        ];
        if panel[2] <= panel[0] || panel[3] <= panel[1] {
            self.tool_buttons.clear();
            return Ok(());
        }
        l.rect(band, rgba(t, "APP_BG"))?;
        l.rect(panel, rgba(t, "PANEL_BG"))?;
        hits.push((panel, Target::Surface));
        let header_h = (m::CONTEXT_HEADER_H * s).min(panel[3] - panel[1]);
        let header = [panel[0], panel[3] - header_h, panel[2], panel[3]];
        l.rect(header, rgba(t, "PANEL_HEADER_BG"))?;
        l.rect(
            [header[0], header[1], header[2], header[1] + 1.0],
            rgba(t, "BORDER"),
        )?;
        let name = self.active_tab(state).unwrap_or("").to_owned();
        // MEASURED ui.py `_draw_left_sidebar`: the header is a drop-down -- a TEXT_MUTED
        // chevron HEADER_CHEVRON_X from the right edge.
        {
            let half = m::HEADER_CHEVRON_HALF * s;
            let cx = panel[2] - m::HEADER_CHEVRON_X * s;
            let cy = header[1] + header_h / 2.0;
            l.tris(
                &[
                    cx - half,
                    cy + half * 0.5,
                    cx + half,
                    cy + half * 0.5,
                    cx,
                    cy - half * 0.6,
                ]
                .map(|v| v as f32),
                rgba(t, "TEXT_MUTED"),
            )?;
        }
        l.text(
            panel[0] + m::HEADER_TEXT_X * s,
            header[1] + m::HEADER_TEXT_X * s,
            m::HEADER_TEXT_FONT * s,
            0,
            rgba(t, "TEXT_STRONG"),
            name.as_bytes(),
        )?;
        let _ = measure;
        let buttons: Vec<Button> = self
            .tabs
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, b)| b.clone())
            .unwrap_or_default();
        let osnap_top = self.draw_osnap_panel(l, panel, header[1], state, hits)?;
        let viewport = [panel[0], osnap_top, panel[2], header[1]];
        let cell = m::TOOL_CELL * s;
        self.tool_view = viewport;
        self.tool_step = m::TOOL_WHEEL_STEP * s;
        let offset = self.tool_scroll.get(&name).copied().unwrap_or(0.0);
        let Ok(snap) = toolbar::build_context_scroll_snapshot(
            0,
            buttons.len(),
            viewport,
            offset,
            cell,
            toolbar::CONTEXT_COLUMNS,
            m::TOOL_GAP * s,
            m::TOOL_PAD * s,
            0.0,
        ) else {
            self.tool_buttons = buttons;
            return Ok(());
        };
        let icon_px = m::SIDEBAR_ICON * s;
        let pad = ((cell - icon_px) / 2.0).max(m::SIDEBAR_PAD * s);
        let mut corner_hits: Vec<(Rect, Target)> = Vec::new();
        l.clip_push(
            viewport[0] as i32,
            viewport[1] as i32,
            (viewport[2] - viewport[0]) as i32,
            (viewport[3] - viewport[1]).max(0.0) as i32,
        )?;
        for c in &snap.cells {
            let i = c.index as usize;
            let b = &buttons[i];
            let [x0, y0, x1, y1] = c.rect;
            if matches!(self.hover, Some(Target::Tool(h)) | Some(Target::ToolFlyout(h)) if h == i) {
                l.rect(c.rect, rgba(t, "TOOL_HOVER"))?;
            }
            let ix0 = (x0 + pad).round();
            let iy0 = (y0 + pad).round();
            let drew = match &b.icon {
                Some(icon) => self.icon(
                    l,
                    icon,
                    [ix0, iy0, ix0 + icon_px, iy0 + icon_px],
                    t,
                    self.button_enabled(b, false),
                )?,
                None => false,
            };
            if !drew {
                let label = if b.text.is_empty() {
                    &b.tooltip
                } else {
                    &b.text
                };
                let initial: String = label.chars().take(2).collect();
                l.text(
                    x0 + 4.0 * s,
                    y0 + 12.0 * s,
                    10.0 * s,
                    0,
                    rgba(t, "TEXT"),
                    initial.as_bytes(),
                )?;
            }
            if b.link.is_some() {
                // MEASURED ui.py `_draw_left_sidebar`: the linked-toolbar corner is its
                // own selectable box (`sidebar_flyout_box`), lit on hover / while open.
                let fb = narwhal_ui_core::sidebar_layout::sidebar_flyout_box(
                    &c.rect,
                    m::SIDEBAR_PAD * s,
                    m::SIDEBAR_MARK * s,
                    m::SIDEBAR_FLYOUT_HOT * s,
                );
                // Hover is the light accent plate, a press the BORDER-filled plate; both
                // keep the one-pixel BORDER frame (`SIDEBAR_FLYOUT_HOVER/PRESSED_COLOR`).
                let pressed = self.corner_pressed == Some(i);
                if pressed || self.hover == Some(Target::ToolFlyout(i)) {
                    l.rect(fb, rgba(t, "BORDER"))?;
                    let fill = if pressed { "BORDER" } else { "ACCENT_SOFT" };
                    l.rect(
                        [fb[0] + 1.0, fb[1] + 1.0, fb[2] - 1.0, fb[3] - 1.0],
                        rgba(t, fill),
                    )?;
                }
                let h = c.hit_rect;
                let clipped = [
                    fb[0].max(h[0]),
                    fb[1].max(h[1]),
                    fb[2].min(h[2]),
                    fb[3].min(h[3]),
                ];
                if clipped[0] < clipped[2] && clipped[1] < clipped[3] {
                    corner_hits.push((clipped, Target::ToolFlyout(i)));
                }
                let mk = m::SIDEBAR_MARK * s;
                l.tris(
                    &[
                        (x1 - pad) as f32,
                        (y0 + pad) as f32,
                        (x1 - pad) as f32,
                        (y0 + pad + mk) as f32,
                        (x1 - pad - mk) as f32,
                        (y0 + pad) as f32,
                    ],
                    rgba(t, "TEXT_MUTED"),
                )?;
            }
            let _ = y1;
            hits.push((c.hit_rect, Target::Tool(i)));
        }
        hits.append(&mut corner_hits);
        l.clip_pop()?;
        // Stale offsets (window grown, scale changed) clamp to the current limit.
        self.tool_max = snap.max_offset;
        self.tool_scroll.insert(name.clone(), snap.offset);
        self.tool_category = Some(name);
        // MEASURED ui.py: the overflow indicator, CHIP_BG track and BORDER_STRONG thumb.
        if let Ok(Some(bar)) = toolbar::scroll_indicator(
            viewport,
            snap.offset,
            snap.max_offset,
            snap.content_extent,
            m::SCROLL_W * s,
            m::SCROLL_INSET * s,
            m::SCROLL_MIN * s,
        ) {
            let radius = m::SCROLL_RADIUS * s;
            round_rect(l, bar.track, radius, rgba(t, "CHIP_BG"), None)?;
            round_rect(l, bar.thumb, radius, rgba(t, "BORDER_STRONG"), None)?;
        }
        self.tool_buttons = buttons;
        Ok(())
    }

    /// Today's Osnap panel along the bottom of the left panel (MEASURED fresh captures of
    /// ui.py's left sidebar): a PANEL_HEADER_BG "Osnap" header under a BORDER line, then
    /// one checkbox row per mode. Returns the panel's top (list y), where the tool grid
    /// ends; the panel takes at most OSNAP_MAX_FRAC of the space under the header.
    fn draw_osnap_panel(
        &self,
        l: &mut DrawList,
        panel: Rect,
        grid_top: f64,
        state: &ChromeState,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<f64, DrawListError> {
        let rows = &state.osnap;
        if rows.is_empty() {
            return Ok(panel[1]);
        }
        let (t, s) = (state.theme, state.scale);
        let want =
            (m::OSNAP_HEADER_H + rows.len() as f64 * m::OSNAP_ROW_H + m::OSNAP_PAD_BOTTOM) * s;
        let h = want.min((grid_top - panel[1]) * m::OSNAP_MAX_FRAC).max(0.0);
        let top = panel[1] + h;
        let box_ = [panel[0], panel[1], panel[2], top];
        hits.push((box_, Target::Surface));
        let head_h = m::OSNAP_HEADER_H * s;
        l.rect(
            [panel[0], top - head_h, panel[2], top],
            rgba(t, "PANEL_HEADER_BG"),
        )?;
        l.rect([panel[0], top - 1.0, panel[2], top], rgba(t, "BORDER"))?;
        let font = m::OSNAP_FONT * s;
        l.text(
            panel[0] + m::OSNAP_TEXT_X * s,
            top - head_h + (head_h - font * 0.72) / 2.0,
            font,
            0,
            rgba(t, "TEXT_STRONG"),
            b"Osnap",
        )?;
        l.clip_push(
            panel[0] as i32,
            panel[1] as i32,
            (panel[2] - panel[0]) as i32,
            (top - head_h - panel[1]).max(0.0) as i32,
        )?;
        let cb = (m::OSNAP_CHECK * s).round();
        for (k, (label, on, row)) in rows.iter().enumerate() {
            let row_top = top - head_h - m::OSNAP_FIRST_Y * s - k as f64 * m::OSNAP_ROW_H * s;
            let row_bot = row_top - m::OSNAP_ROW_H * s;
            if row_bot < panel[1] {
                break;
            }
            let cy = (row_top + row_bot) / 2.0;
            let bx = (panel[0] + m::OSNAP_CHECK_X * s).round();
            let by = (cy - cb / 2.0).round();
            let b = [bx, by, bx + cb, by + cb];
            if self.hover == Some(Target::OsnapRow(*row)) {
                l.rect(
                    [panel[0], row_bot, panel[2], row_top],
                    rgba(t, "LAYER_HOVER"),
                )?;
            }
            if *on {
                round_rect(l, b, 2.0 * s, rgba(t, "ACCENT"), None)?;
                // The check mark: two strokes, white.
                let p = |u: f64, v: f64| [(bx + u * cb) as f32, (by + v * cb) as f32];
                let (a, c, d) = (p(0.22, 0.52), p(0.42, 0.30), p(0.78, 0.72));
                l.line_width((1.6 * s).max(1.0))?;
                l.lines(
                    &[a[0], a[1], c[0], c[1], c[0], c[1], d[0], d[1]],
                    [1.0, 1.0, 1.0, 1.0],
                )?;
                l.line_width(s)?;
            } else {
                round_rect(
                    l,
                    b,
                    2.0 * s,
                    rgba(t, "LIST_BG"),
                    Some(rgba(t, "BORDER_STRONG")),
                )?;
            }
            l.text(
                panel[0] + m::OSNAP_LABEL_X * s,
                cy - font * 0.36,
                font,
                0,
                rgba(t, "TEXT"),
                label.as_bytes(),
            )?;
            hits.push((
                [panel[0], row_bot, panel[2], row_top],
                Target::OsnapRow(*row),
            ));
        }
        l.clip_pop()?;
        Ok(top)
    }

    fn draw_right(
        &self,
        l: &mut DrawList,
        r: &Regions,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        let band = r.right;
        if band[2] <= band[0] || band[3] <= band[1] {
            return Ok(());
        }
        hits.push((band, Target::Surface));
        // Today's dock is one rounded card (rail + panel) on the app background,
        // 2 px in from the window's right edge and from the status bar (MEASURED
        // from today's screenshots, 1500x950 at 0.8: card x..1497, y..912).
        l.rect(band, rgba(t, "APP_BG"))?;
        let inset = DOCK_CARD_INSET;
        let band = [band[0], band[1] + inset, band[2] - inset, band[3]];
        let dock = ui_right_dock::dock_layout(
            band[2] - band[0],
            band[3] - band[1],
            0.0,
            m::RIGHT_RAIL_W * s,
            m::TAB_PITCH * s,
            DockTab::ALL.len(),
        );
        let at = |b: Rect| {
            [
                b[0] + band[0],
                b[1] + band[1],
                b[2] + band[0],
                b[3] + band[1],
            ]
        };
        let strip = at(dock.strip);
        let body = at(dock.body);
        // MEASURED: the card's left edge is 1 px inside the band, its top 1 px above it.
        let card = [strip[0] + 1.0, band[1], band[2], band[3] + 1.0];
        let radius = DOCK_CARD_RADIUS * s;
        round_rect(l, card, radius, rgba(t, "RAIL_BG"), Some(rgba(t, "BORDER")))?;
        if state.docked_open() {
            // The panel's right corners follow the card; its left edge meets the rail.
            let inner = [body[0], card[1] + 1.0, card[2] - 1.0, card[3] - 1.0];
            round_rect(l, inner, (radius - 1.0).max(0.0), rgba(t, "PANEL_BG"), None)?;
            l.rect(
                [inner[0], inner[1], inner[0] + radius, inner[3]],
                rgba(t, "PANEL_BG"),
            )?;
        }
        l.rect(
            [body[0], body[1], body[0] + 1.0, body[3]],
            rgba(t, "BORDER"),
        )?;
        let label_px = m::TAB_LABEL_FONT * s;
        let icon_px = m::TAB_ICON * s;
        for (tab, b) in DockTab::ALL.iter().zip(&dock.tabs) {
            let b = at(*b);
            let active = state.dock_open && *tab == state.dock_tab;
            if active {
                // MEASURED narwhal3d/ui.py right band: a soft accent fill (to the rail's
                // border) with a 3 px accent bar on the tab's left edge.
                l.rect([b[0], b[1], b[2] - 1.0, b[3]], rgba(t, "ACCENT_SOFT"))?;
                l.rect([b[0], b[1], b[0] + 3.0 * s, b[3]], rgba(t, "ACCENT"))?;
            } else if self.hover == Some(Target::DockTab(*tab)) {
                l.rect(b, rgba(t, "TOOL_HOVER"))?;
            }
            let cx = (b[0] + b[2]) / 2.0;
            let icon_top = b[3] - 12.0 * s; // OURS
            self.icon(
                l,
                tab.icon(),
                [
                    cx - icon_px / 2.0,
                    icon_top - icon_px,
                    cx + icon_px / 2.0,
                    icon_top,
                ],
                t,
                true,
            )?;
            let tw = measure(tab.name(), label_px);
            let colour = if active { "RAIL_ACTIVE_TEXT" } else { "TEXT" };
            l.text(
                cx - tw / 2.0,
                b[1] + m::TAB_LABEL_INSET * s + 6.0 * s,
                label_px,
                0,
                rgba(t, colour),
                tab.name().as_bytes(),
            )?;
            hits.push((b, Target::DockTab(*tab)));
        }
        if !state.docked_open() {
            return Ok(());
        }
        self.draw_panel(l, body, state, measure, hits, false)
    }

    /// The open panel inside `body` (list coordinates): its title row with the
    /// undock (docked) or dock-back (floating) button and the close button, then
    /// the panel's content.
    /// OURS: the MitCad-style Sketch Palette — session status (DOF), the
    /// sketch plane, the Construction toggle, Show toggles, and the
    /// AutoConstrain / Finish / Cancel buttons. State mirrors come from
    /// `ChromeState::sketch_*` / `show_*`, fed by the host.
    /// MitCad's sketch value editor (`openValueEditor` + `valueFieldStyle`
    /// + the R/Ø `sizeSwitchStyle`): a light, near-white rounded field
    /// (white at 240 alpha, dark surface on a dark theme) with the palette
    /// accent selection, floating at the viewport's bottom-left corner,
    /// its label above it on the view. Enter accepts, Esc cancels (the
    /// host routes the keys); the field grows with its text.
    fn draw_sketch_value(
        &self,
        l: &mut DrawList,
        win_h: f64,
        r: &Regions,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let Some(popup) = &state.sketch_value else {
            return Ok(());
        };
        let (t, s) = (state.theme, state.scale);
        let vp = r.viewport;
        if vp[2] <= vp[0] || vp[3] <= vp[1] {
            return Ok(());
        }
        let margin = 12.0 * s;
        let caption_h = 18.0 * s;
        let gap = 4.0 * s;
        let field_h = 28.0 * s;
        let pad = 8.0 * s;
        let switch_w = if popup.diameter.is_some() {
            44.0 * s
        } else {
            0.0
        };
        let px = 13.0 * s;
        let caption_px = 11.0 * s;
        let text = popup.text.text();
        let text_w = if text.is_empty() {
            0.0
        } else {
            measure(&text, px)
        };
        let hint = if popup.allow_reference {
            "Enter alone = reference"
        } else {
            "Up/Down step"
        };
        let caption_w = measure(&popup.label, caption_px) + measure(hint, caption_px) + 14.0 * s;
        // MitCad's openValueEditor starts its QLineEdit at ~110 px (plus
        // the R/Ø switch); the caption above it never widens the field, so
        // the field stays centred on its pick point (`m_editorAsked`).
        let _ = caption_w;
        let min_w = (98.0 + switch_w) * s;
        let mut field_w = (pad * 2.0 + switch_w + text_w + 2.0).max(min_w);
        field_w = field_w.min((vp[2] - vp[0] - margin * 2.0).max(80.0 * s));
        // MitCad `openValueEditor`: `m_editorAsked = QRectF(at.x() - w/2,
        // at.y() - h/2, w, h)`, kept inside the view (`editorPlace`). The
        // caption row sits above the field inside the view as well.
        let (x, field_y) = match popup.screen_at {
            Some([ax, ay]) => {
                let ly = win_h - ay;
                let x0 = ax - field_w / 2.0;
                let y0 = ly - field_h / 2.0;
                let max_x = (vp[2] - field_w - margin).max(vp[0] + margin);
                let min_y = vp[1] + margin + caption_h + gap;
                let max_y = (vp[3] - field_h - margin).max(min_y);
                (x0.clamp(vp[0] + margin, max_x), y0.clamp(min_y, max_y))
            }
            None => (vp[0] + margin, vp[1] + margin),
        };
        let field: Rect = [x, field_y, x + field_w, field_y + field_h];
        let caption_y = field_y + field_h + gap;
        // The label above the field, on the view (MitCad's field label).
        let label_at_y = caption_y + (caption_h - caption_px * 0.72) / 2.0;
        l.text(
            x + pad,
            label_at_y,
            caption_px,
            0,
            rgba(t, "VIEWPORT_TEXT"),
            popup.label.as_bytes(),
        )?;
        let label_w = measure(&popup.label, caption_px);
        l.text(
            x + pad + label_w + 8.0 * s,
            label_at_y,
            caption_px,
            0,
            rgba(t, "TEXT_MUTED"),
            hint.as_bytes(),
        )?;
        // The field: MitCad's light value field (near-white, 1 px frame,
        // 3 px radius), the error fill while invalid.
        let fill = if popup.invalid {
            [1.0, 0.92, 0.92, 0.97]
        } else if t == ThemeId::Dark {
            let mut c = rgba(t, "MENU_BG");
            c[3] = 0.94;
            c
        } else {
            [1.0, 1.0, 1.0, 240.0 / 255.0]
        };
        let border = if popup.invalid {
            [0.82, 0.16, 0.16, 1.0]
        } else {
            rgba(t, "BORDER_STRONG")
        };
        round_rect(l, field, 3.0 * s, fill, Some(border))?;
        hits.push((field, Target::SketchValueField));
        // The R/Ø switch at the field's left (MitCad's size switch): the
        // chosen one wears the accent, the other stays transparent.
        let mut tx = field[0] + pad;
        if let Some(diameter) = popup.diameter {
            for (value, glyph, target) in [
                (false, "R", Target::SketchValueRadius),
                (true, "\u{00d8}", Target::SketchValueDiameter),
            ] {
                let bw = 20.0 * s;
                let bh = 20.0 * s;
                let b: Rect = [
                    tx,
                    field[1] + (field_h - bh) / 2.0,
                    tx + bw,
                    field[1] + (field_h + bh) / 2.0,
                ];
                let on = diameter == value;
                if on {
                    round_rect(l, b, 2.0 * s, rgba(t, "ACCENT"), None)?;
                }
                let ink = if on {
                    rgba(t, "BAR_TEXT_STRONG")
                } else {
                    rgba(t, "TEXT")
                };
                let gw = measure(glyph, px);
                l.text(
                    b[0] + (bw - gw) / 2.0,
                    b[1] + (bh - px * 0.72) / 2.0,
                    px,
                    0,
                    ink,
                    glyph.as_bytes(),
                )?;
                hits.push((b, target));
                tx += bw + 2.0 * s;
            }
            tx += 2.0 * s;
        }
        // The text, its accent selection and caret, clipped to the field.
        l.clip_push(
            field[0] as i32,
            field[1] as i32,
            (field[2] - field[0]) as i32,
            (field[3] - field[1]) as i32,
        )?;
        let baseline = (field[1] + field[3]) / 2.0 - 0.36 * px;
        let at = |k: usize, measure: &mut Measure| -> f64 {
            let prefix: String = text.chars().take(k).collect();
            if prefix.is_empty() {
                0.0
            } else {
                measure(&prefix, px)
            }
        };
        if let Some((a, z)) = popup.text.selection() {
            let xa = tx + at(a, measure);
            let xz = tx + at(z, measure);
            l.rect(
                [xa, baseline - px * 0.35, xz, baseline + px * 0.95],
                rgba(t, "ACCENT"),
            )?;
        }
        l.text(tx, baseline, px, 0, rgba(t, "TEXT"), text.as_bytes())?;
        if let Some((a, z)) = popup.text.selection() {
            if z > a {
                let sel: String = text.chars().skip(a).take(z - a).collect();
                l.text(
                    tx + at(a, measure),
                    baseline,
                    px,
                    0,
                    rgba(t, "BAR_TEXT_STRONG"),
                    sel.as_bytes(),
                )?;
            }
        }
        let cx = tx + at(popup.text.caret().min(text.chars().count()), measure);
        if popup.text.selection().is_none() {
            l.rect(
                [
                    cx,
                    baseline - px * 0.3,
                    cx + (px / 11.0).max(1.0),
                    baseline + px * 0.95,
                ],
                rgba(t, "TEXT"),
            )?;
        }
        l.clip_pop()?;
        Ok(())
    }

    fn draw_sketch_panel(
        &self,
        l: &mut DrawList,
        content: Rect,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        let pad = 10.0 * s;
        let row_h = 24.0 * s;
        let width = content[2] - content[0] - 2.0 * pad;
        let mut y = content[3];
        let fit = |text: &str, px: f64, measure: &mut Measure| -> String {
            let mut t = text.to_string();
            while !t.is_empty() && measure(&t, px) > width {
                t.pop();
            }
            t
        };
        // Status (the session prompt: tool, DOF / conflicts).
        y -= row_h;
        let status = state
            .sketch_status
            .clone()
            .unwrap_or_else(|| "No sketch open — pick a Sketch tool".to_string());
        let status = fit(&status, 11.0 * s, measure);
        l.text(
            content[0] + pad,
            y + 6.0 * s,
            11.0 * s,
            0,
            rgba(t, "TEXT_STRONG"),
            status.as_bytes(),
        )?;
        // Plane words.
        y -= row_h;
        let plane = state
            .sketch_plane
            .clone()
            .unwrap_or_else(|| "On: active CPlane".to_string());
        let plane = fit(&plane, 11.0 * s, measure);
        l.text(
            content[0] + pad,
            y + 6.0 * s,
            11.0 * s,
            0,
            rgba(t, "TEXT"),
            plane.as_bytes(),
        )?;
        y -= 8.0 * s;
        let check = |l: &mut DrawList,
                     y: &mut f64,
                     label: &str,
                     checked: bool,
                     target: Target,
                     hits: &mut Vec<(Rect, Target)>|
         -> Result<(), DrawListError> {
            *y -= row_h;
            let box_px = 13.0 * s;
            let b = [
                content[0] + pad,
                *y + (row_h - box_px) / 2.0,
                content[0] + pad + box_px,
                *y + (row_h - box_px) / 2.0 + box_px,
            ];
            l.rect(b, rgba(t, "PANEL_BG"))?;
            if checked {
                l.rect(b, rgba(t, "ACCENT"))?;
            }
            // Border on top of the fill.
            l.rect([b[0], b[3] - 1.0, b[2], b[3]], rgba(t, "BORDER"))?;
            l.rect([b[0], b[1], b[2], b[1] + 1.0], rgba(t, "BORDER"))?;
            l.rect([b[0], b[1], b[0] + 1.0, b[3]], rgba(t, "BORDER"))?;
            l.rect([b[2] - 1.0, b[1], b[2], b[3]], rgba(t, "BORDER"))?;
            l.text(
                b[2] + 8.0 * s,
                *y + 6.0 * s,
                11.0 * s,
                0,
                rgba(t, "TEXT"),
                label.as_bytes(),
            )?;
            hits.push(([content[0] + pad, *y, content[2] - pad, *y + row_h], target));
            Ok(())
        };
        check(
            l,
            &mut y,
            "Construction (X)",
            state.sketch_construction,
            Target::SketchConstruction,
            hits,
        )?;
        y -= 6.0 * s;
        y -= row_h;
        l.text(
            content[0] + pad,
            y + 6.0 * s,
            11.0 * s,
            0,
            rgba(t, "TEXT_STRONG"),
            b"Show",
        )?;
        check(
            l,
            &mut y,
            "Dimensions",
            state.show_dimensions,
            Target::SketchShowDimensions,
            hits,
        )?;
        check(
            l,
            &mut y,
            "Constraints",
            state.show_constraints,
            Target::SketchShowConstraints,
            hits,
        )?;
        check(
            l,
            &mut y,
            "Points",
            state.show_points,
            Target::SketchShowPoints,
            hits,
        )?;
        y -= 10.0 * s;
        // AutoConstrain / Finish / Cancel button row.
        let gap = 8.0 * s;
        let bw = (width - 2.0 * gap) / 3.0;
        let bh = 26.0 * s;
        y -= bh;
        let buttons = [
            ("AutoConstrain", false, Target::SketchAutoConstrain),
            ("Finish", true, Target::SketchFinish),
            ("Cancel", false, Target::SketchCancel),
        ];
        for (i, (label, accent, target)) in buttons.into_iter().enumerate() {
            let x0 = content[0] + pad + i as f64 * (bw + gap);
            let b = [x0, y, x0 + bw, y + bh];
            l.rect(b, rgba(t, if accent { "ACCENT" } else { "TOOL_HOVER" }))?;
            let tw = measure(label, 11.0 * s);
            l.text(
                x0 + (bw - tw) / 2.0,
                y + 8.0 * s,
                11.0 * s,
                0,
                rgba(t, if accent { "PANEL_BG" } else { "TEXT" }),
                label.as_bytes(),
            )?;
            hits.push((b, target));
        }
        Ok(())
    }

    fn draw_panel(
        &self,
        l: &mut DrawList,
        body: Rect,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
        floating: bool,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        // Panel title row.
        let title_h = (m::PANEL_TITLE_H * s).min(body[3] - body[1]);
        let title = [body[0], body[3] - title_h, body[2], body[3]];
        if floating {
            l.rect(title, rgba(t, "RAIL_BG"))?;
            hits.push((title, Target::FloatTitle));
        }
        l.text(
            title[0] + m::HEADER_TEXT_X * s,
            title[1] + 11.0 * s,
            13.0 * s,
            0,
            rgba(t, "TEXT_STRONG"),
            state.dock_tab.name().as_bytes(),
        )?;
        // Close button: an X at the title row's right end (OURS).
        let cs = title_h;
        let close = [title[2] - cs, title[1], title[2], title[3]];
        if self.hover == Some(Target::DockClose) {
            l.rect(close, rgba(t, "TOOL_HOVER"))?;
        }
        let (cx, cy, k) = (
            ((close[0] + close[2]) / 2.0) as f32,
            ((close[1] + close[3]) / 2.0) as f32,
            (5.0 * s) as f32,
        );
        l.lines(
            &[
                cx - k,
                cy - k,
                cx + k,
                cy + k,
                cx - k,
                cy + k,
                cx + k,
                cy - k,
            ],
            rgba(t, "TEXT_MUTED"),
        )?;
        hits.push((close, Target::DockClose));
        // Undock / dock-back button, left of the close button (OURS): a small
        // window outline (undock) or a window with its right band filled (dock).
        let swap = [close[0] - cs, title[1], close[0], title[3]];
        let target = if floating {
            Target::FloatRedock
        } else {
            Target::DockUndock
        };
        if self.hover.as_ref() == Some(&target) {
            l.rect(swap, rgba(t, "TOOL_HOVER"))?;
        }
        let (cx, cy) = (
            ((swap[0] + swap[2]) / 2.0) as f32,
            ((swap[1] + swap[3]) / 2.0) as f32,
        );
        let (x0, y0, x1, y1) = (cx - k, cy - k, cx + k, cy + k);
        l.lines(
            &[
                x0, y0, x1, y0, x1, y0, x1, y1, x1, y1, x0, y1, x0, y1, x0, y0,
            ],
            rgba(t, "TEXT_MUTED"),
        )?;
        if floating {
            let band = [(cx + k / 3.0) as f64, y0 as f64, x1 as f64, y1 as f64];
            l.rect(band, rgba(t, "TEXT_MUTED"))?;
        } else {
            l.lines(&[x0, y1 - k / 2.0, x1, y1 - k / 2.0], rgba(t, "TEXT_MUTED"))?;
        }
        hits.push((swap, target));
        // Layers: "+" (New Layer) and "..." (the current layer's menu) on the title
        // row, as the Python app's `title_buttons` (22 px, 2 px apart), left of the
        // window buttons.
        if state.dock_tab == DockTab::Layers {
            let size = (22.0 * s).min(title_h);
            let cy = (title[1] + title[3]) / 2.0;
            let menu = [
                swap[0] - 6.0 * s - size,
                cy - size / 2.0,
                swap[0] - 6.0 * s,
                cy + size / 2.0,
            ];
            let new = [menu[0] - 2.0 - size, menu[1], menu[0] - 2.0, menu[3]];
            let glyph = m::GLYPH * s;
            for (b, tgt, g, k) in [
                (new, Target::LayerNew, Glyph::Plus, 0.85),
                (menu, Target::LayerTitleMenu, Glyph::Ellipsis, 1.0),
            ] {
                if self.hover.as_ref() == Some(&tgt) {
                    l.rect(b, rgba(t, "TOOL_HOVER"))?;
                }
                let (cx, cy) = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
                l.tris(&glyph::triangles(g, cx, cy, glyph * k), rgba(t, "TEXT"))?;
                hits.push((b, tgt));
            }
        }
        let content = [body[0], body[1], body[2], title[1]];
        self.panel_body.set(Some(content));
        self.dropdown_anchor.set(None);
        self.ai_models_anchor.set(None);
        // Library: today's title-row "+" (Add to Library) and "..." (Library menu),
        // ui_core plan_draw add_rect / manage_rect, left of the window buttons.
        if state.dock_tab == DockTab::Library {
            let (add, manage) = panels::library::title_buttons(title, swap[0] - 3.0 * s, s);
            self.library_title_buttons(l, add, manage, state, measure, hits)?;
        }
        match state.dock_tab {
            DockTab::Layers => self.draw_layers(l, content, state, hits)?,
            DockTab::Properties => self.draw_properties(l, content, state, measure, hits)?,
            DockTab::Display => self.draw_display(l, content, state, hits)?,
            DockTab::BugReport => self.draw_report(l, content, state, measure, hits)?,
            DockTab::Library => self.draw_library(l, content, state, measure, hits)?,
            DockTab::AiAssistant => self.draw_ai(l, content, state, measure, hits)?,
            DockTab::Sketch => self.draw_sketch_panel(l, content, state, measure, hits)?,
        }
        if state.dock_tab == DockTab::AiAssistant {
            self.dropdown_anchor.set(self.ai_models_anchor.get());
        }
        // The Library's menus draw over everything (draw_library_overlay).
        if let (true, Some(a), false) = (
            state.dropdown_open,
            self.dropdown_anchor.get(),
            state.dock_tab == DockTab::Library,
        ) {
            self.draw_dropdown(l, a, state, hits)?;
        }
        Ok(())
    }

    /// The category dropdown under `anchor`, over the panel (its rows take the clicks).
    fn draw_dropdown(
        &self,
        l: &mut DrawList,
        anchor: Rect,
        state: &ChromeState,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        let (labels, chosen): (Vec<String>, usize) = match state.dock_tab {
            DockTab::Library => match (&state.library.menu, &state.library.form) {
                (Some(m), _) => (
                    state
                        .library
                        .menu_rows(m)
                        .into_iter()
                        .map(|(l, _)| l)
                        .collect(),
                    usize::MAX,
                ),
                (None, Some(f)) => (
                    state
                        .library
                        .categories
                        .iter()
                        .map(|(_, n)| n.clone())
                        .collect(),
                    state
                        .library
                        .categories
                        .iter()
                        .position(|(id, _)| *id == f.category)
                        .unwrap_or(usize::MAX),
                ),
                _ => (
                    std::iter::once("All".to_string())
                        .chain(state.library.categories.iter().map(|(_, n)| n.clone()))
                        .collect(),
                    state.library.category.map_or(0, |k| k + 1),
                ),
            },
            DockTab::Sketch => (Vec::new(), usize::MAX),
            DockTab::BugReport => (
                panels::report::CATEGORIES
                    .iter()
                    .map(|k| {
                        narwhal_ui_core::report_panel::category_label(k)
                            .unwrap_or(k)
                            .to_string()
                    })
                    .collect(),
                state.report.category,
            ),
            DockTab::AiAssistant => (
                state.ai.models.clone(),
                state
                    .ai
                    .models
                    .iter()
                    .position(|m| *m == state.ai.model)
                    .unwrap_or(usize::MAX),
            ),
            _ => return Ok(()),
        };
        let row = 24.0 * s;
        let panel = self.panel_body.get().unwrap_or(anchor);
        // Rows that fit between the anchor and the panel bottom.
        let fit = (((anchor[1] - panel[1]) / row).floor().max(1.0)) as usize;
        let shown = labels.len().min(fit);
        let list = [
            anchor[0],
            anchor[1] - shown as f64 * row - 2.0,
            anchor[2],
            anchor[1],
        ];
        l.rect(list, rgba(t, "BORDER_STRONG"))?;
        l.rect(
            [list[0] + 1.0, list[1] + 1.0, list[2] - 1.0, list[3] - 1.0],
            rgba(t, "MENU_BG"),
        )?;
        hits.push((list, Target::Surface));
        for (k, label) in labels.iter().take(shown).enumerate() {
            let top = anchor[1] - 1.0 - k as f64 * row;
            let r = [list[0] + 1.0, top - row, list[2] - 1.0, top];
            let target = Target::DropdownItem(k);
            if k == chosen || self.hover.as_ref() == Some(&target) {
                l.rect(
                    r,
                    rgba(
                        t,
                        if k == chosen {
                            "ACCENT_SOFT"
                        } else {
                            "TOOL_HOVER"
                        },
                    ),
                )?;
            }
            l.text(
                r[0] + 8.0 * s,
                r[1] + 7.0 * s,
                12.0 * s,
                0,
                rgba(t, "TEXT"),
                label.as_bytes(),
            )?;
            hits.push((r, target));
        }
        Ok(())
    }

    /// A wheel turn at `(x, y)` (window coordinates, y down): `notches` > 0 scrolls
    /// up. True when the chrome took it -- the pointer is over chrome, so the
    /// viewport must NOT zoom. Over the open Layers / Library panel the list
    /// scrolls by three rows (Layers) or one tile row (Library) per notch.
    pub fn wheel(&self, x: f64, y: f64, notches: f64, state: &mut ChromeState) -> bool {
        let ly = self.frame.height as f64 - y;
        let inside = |r: &Rect| r[0] <= x && x < r[2] && r[1] <= ly && ly < r[3];
        let over = self.frame.hit(x, ly).is_some();
        if !state.dock_open || !self.panel_body.get().is_some_and(|r| inside(&r)) {
            return over;
        }
        let step = |cur: usize, by: usize, max: usize| {
            let n = (notches.abs().round() as usize).max(1) * by;
            if notches > 0.0 {
                cur.min(max).saturating_sub(n)
            } else {
                (cur.min(max) + n).min(max)
            }
        };
        match state.dock_tab {
            DockTab::Layers => {
                state.layers_scroll = step(state.layers_scroll, 3, self.layers_max.get())
            }
            // ui_core library_panel WHEEL_STEP_PX per notch, clamped by the layout.
            DockTab::Library => {
                let by = narwhal_ui_core::library_panel::WHEEL_STEP_PX * state.scale;
                let max = self.library_max.get();
                state.library_scroll = (state.library_scroll.min(max)
                    - notches.signum() * notches.abs().round().max(1.0) * by)
                    .clamp(0.0, max);
            }
            // The transcript: up shows older lines (scroll counts from the newest).
            DockTab::AiAssistant => {
                let max = self.ai_max.get();
                let n = (notches.abs().round() as usize).max(1) * 3;
                state.ai.scroll = if notches > 0.0 {
                    (state.ai.scroll.min(max) + n).min(max)
                } else {
                    state.ai.scroll.min(max).saturating_sub(n)
                };
            }
            _ => {}
        }
        true
    }

    /// The floating panel's smallest size, at scale 1 (OURS).
    pub const FLOAT_MIN: [f64; 2] = [180.0, 160.0];

    /// Where the floating panel draws for a `width` x `height` window: its stored
    /// rectangle, moved so its title bar stays inside the window. List coordinates.
    /// OURS: how near the docked panel's edge (px either side, scale 1) a press grabs it.
    pub const DOCK_EDGE_GRAB: f64 = 3.0;
    /// The docked panel's narrowest and the viewports' narrowest width while dragging
    /// (scale 1). DERIVED: Blender's AREAMINX (32), the smallest area today's app's dock
    /// and viewport areas can be dragged to.
    pub const DOCK_MIN_W: f64 = 32.0;

    pub fn float_rect(width: u32, height: u32, state: &ChromeState) -> Option<Rect> {
        if !state.dock_open {
            return None;
        }
        let [x, y, w, h] = state.dock_float?;
        let (ww, wh) = (width as f64, height as f64);
        let title = m::PANEL_TITLE_H * state.scale;
        let x = x.min(ww - title).max(title - w);
        let y = y.min(wh - title).max(0.0);
        Some([x, wh - y - h, x + w, wh - y])
    }

    /// The open flyout's layout (`toolbars.flyout_popup_layout`): anchored at the
    /// viewport's left edge level with the top of the tool that opened it.
    fn flyout_layout(
        &self,
        width: u32,
        height: u32,
        r: &Regions,
        s: f64,
        hits: &[(Rect, Target)],
    ) -> Option<narwhal_ui_core::sidebar_layout::FlyoutLayout> {
        let f = self.flyout.as_ref()?;
        let source = hits
            .iter()
            .find(|(_, t)| *t == Target::Tool(f.source))
            .map(|(r, _)| *r)?;
        Some(narwhal_ui_core::sidebar_layout::flyout_popup_layout(
            [r.left[2], source[3]],
            f.buttons.len() as i64,
            [width as f64, height as f64],
            narwhal_ui_core::sidebar_layout::FlyoutMetrics {
                columns: m::FLYOUT_COLUMNS,
                cell: m::FLYOUT_CELL * s,
                gap: m::FLYOUT_GAP * s,
                margin: m::FLYOUT_MARGIN * s,
                title_h: m::FLYOUT_TITLE_H * s,
                overlap: 0.0,
            },
        ))
    }

    /// MEASURED ui.py `draw_sidebar_flyout_overlay`: PANEL_BG body, PANEL_HEADER_BG
    /// title band, BORDER_STRONG frame, hovered icon on TOOL_HOVER, linked marks.
    #[allow(clippy::too_many_arguments)]
    fn draw_flyout(
        &mut self,
        l: &mut DrawList,
        width: u32,
        height: u32,
        r: &Regions,
        t: ThemeId,
        s: f64,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let Some(lay) = self.flyout_layout(width, height, r, s, hits) else {
            // The tool that opened it scrolled away or the category changed.
            self.flyout = None;
            return Ok(());
        };
        let buttons = self
            .flyout
            .as_ref()
            .map(|f| f.buttons.clone())
            .unwrap_or_default();
        let p = lay.panel;
        l.rect(p, rgba(t, "BORDER_STRONG"))?;
        l.rect(
            [p[0] + 1.0, p[1] + 1.0, p[2] - 1.0, p[3] - 1.0],
            rgba(t, "PANEL_BG"),
        )?;
        let tb = lay.title;
        l.rect(
            [tb[0] + 1.0, tb[1], tb[2] - 1.0, tb[3] - 1.0],
            rgba(t, "PANEL_HEADER_BG"),
        )?;
        hits.push((p, Target::FlyoutPanel));
        let icon_px = (m::FLYOUT_ICON * s).round();
        for (c, b) in lay.cells.iter().zip(&buttons) {
            let i = c.index as usize;
            let [x0, y0, x1, y1] = c.rect;
            if self.hover == Some(Target::FlyoutItem(i)) {
                l.rect(c.rect, rgba(t, "TOOL_HOVER"))?;
            }
            let ix0 = ((x0 + x1 - icon_px) / 2.0).round();
            let iy0 = ((y0 + y1 - icon_px) / 2.0).round();
            let drew = match &b.icon {
                Some(icon) => self.icon(
                    l,
                    icon,
                    [ix0, iy0, ix0 + icon_px, iy0 + icon_px],
                    t,
                    self.button_enabled(b, false),
                )?,
                None => false,
            };
            if !drew {
                let initial: String = b.label().chars().take(2).collect();
                l.text(
                    x0 + 4.0 * s,
                    y0 + 12.0 * s,
                    10.0 * s,
                    0,
                    rgba(t, "TEXT"),
                    initial.as_bytes(),
                )?;
            }
            if b.link.is_some() {
                l.tris(
                    &[
                        (x1 - 3.0 * s) as f32,
                        (y0 + 3.0 * s) as f32,
                        (x1 - 3.0 * s) as f32,
                        (y0 + 8.0 * s) as f32,
                        (x1 - 8.0 * s) as f32,
                        (y0 + 3.0 * s) as f32,
                    ],
                    rgba(t, "TEXT_MUTED"),
                )?;
            }
            hits.push((c.rect, Target::FlyoutItem(i)));
        }
        Ok(())
    }

    /// #1815: with the category names hidden (the setting off, or the compact layout),
    /// the hovered category button's name in a tooltip just under the button.
    fn draw_category_tip(
        &self,
        l: &mut DrawList,
        width: u32,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &[(Rect, Target)],
    ) -> Result<(), DrawListError> {
        if state.category_labels_shown() || self.open.is_some() {
            return Ok(());
        }
        let Some(Target::Category(name)) = &self.hover else {
            return Ok(());
        };
        let Some(cell) = hits
            .iter()
            .find(|(_, h)| matches!(h, Target::Category(n) if n == name))
            .map(|(r, _)| *r)
        else {
            return Ok(());
        };
        let (t, s) = (state.theme, state.scale);
        let font = m::TIP_FONT * s;
        let w = measure(name, font) + 2.0 * m::TIP_TEXT_X * s;
        let h = font + 2.0 * m::TIP_TEXT_TOP * s + 2.0 * s;
        let cx = (cell[0] + cell[2]) / 2.0;
        let x0 = (cx - w / 2.0)
            .clamp(0.0, (width as f64 - w).max(0.0))
            .round();
        let y1 = (cell[1] - m::CATEGORY_TIP_GAP * s).round();
        let box_ = [x0, (y1 - h).max(0.0), x0 + w.round(), y1];
        l.rect(box_, rgba(t, "BORDER_STRONG"))?;
        l.rect(
            [box_[0] + 1.0, box_[1] + 1.0, box_[2] - 1.0, box_[3] - 1.0],
            rgba(t, "MENU_BG"),
        )?;
        l.text(
            box_[0] + m::TIP_TEXT_X * s,
            box_[1] + m::TIP_TEXT_TOP * s + 2.0 * s,
            font,
            0,
            rgba(t, "TEXT"),
            name.as_bytes(),
        )?;
        Ok(())
    }

    /// The hovered button's description card: beside the flyout for a flyout icon
    /// (ui.py `_draw_flyout_tooltip`), else pointer-anchored (`tooltip_box_at`).
    fn draw_tooltip(
        &self,
        l: &mut DrawList,
        width: u32,
        height: u32,
        t: ThemeId,
        s: f64,
        measure: &mut Measure,
        hits: &[(Rect, Target)],
    ) -> Result<(), DrawListError> {
        let rect_of = |target: &Target| hits.iter().find(|(_, t)| t == target).map(|(r, _)| *r);
        let (b, flyout_cell) = match &self.hover {
            // The reference app and today hide a button's tooltip once its flyout is open.
            Some(Target::Tool(_)) | Some(Target::ToolFlyout(_)) if self.flyout.is_some() => {
                (None, None)
            }
            Some(Target::Tool(i)) | Some(Target::ToolFlyout(i)) => {
                (self.tool_buttons.get(*i), None)
            }
            Some(Target::FlyoutItem(i)) => (
                self.flyout.as_ref().and_then(|f| f.buttons.get(*i)),
                rect_of(&Target::FlyoutItem(*i)),
            ),
            _ => (None, None),
        };
        let Some(b) = b else { return Ok(()) };
        if self.tip_dismissed {
            return Ok(());
        }
        let lines = self.tooltip_lines(b);
        if lines.is_empty() {
            return Ok(());
        }
        let (box_, font, pad_x, top_pad, line_h) = if let Some(cell) = flyout_cell {
            let panel = rect_of(&Target::FlyoutPanel).unwrap_or(cell);
            let w = m::FLYOUT_TIP_W * s;
            let pad = m::TIP_PAD * s;
            let h = pad * 2.0 + lines.len().min(6) as f64 * m::TIP_LINE * s;
            let mut x0 = panel[2] + m::FLYOUT_TIP_GAP * s;
            if x0 + w > width as f64 {
                x0 = (panel[0] - w - m::FLYOUT_TIP_GAP * s).max(0.0);
            }
            let top = cell[3].min(height as f64);
            let y0 = (top - h).max(0.0);
            (
                [x0, y0, x0 + w, y0 + h],
                m::TIP_FONT_SMALL * s,
                pad,
                pad,
                m::TIP_LINE * s,
            )
        } else {
            let font = m::TIP_FONT * s;
            let widths: Vec<f64> = lines
                .iter()
                .map(|x| match x.strip_prefix(FLYOUT_MARK) {
                    Some(rest) => FLYOUT_MARK_ADVANCE * font + measure(rest, font),
                    None => measure(x, font),
                })
                .collect();
            let Some(anchor) = self.tip_anchor else {
                return Ok(());
            };
            let Some(bx) = narwhal_ui_core::sidebar_layout::tooltip_box_at(
                Some(anchor),
                &widths,
                lines.len() as i64,
                [width as f64, height as f64],
                s,
            ) else {
                return Ok(());
            };
            (
                bx,
                font,
                m::TIP_TEXT_X * s,
                m::TIP_TEXT_TOP * s,
                m::TIP_LINE_H * s,
            )
        };
        l.rect(box_, rgba(t, "BORDER_STRONG"))?;
        l.rect(
            [box_[0] + 1.0, box_[1] + 1.0, box_[2] - 1.0, box_[3] - 1.0],
            rgba(t, "MENU_BG"),
        )?;
        for (k, line) in lines.iter().take(6).enumerate() {
            let (x, y) = (
                box_[0] + pad_x,
                box_[3] - top_pad - font - k as f64 * line_h,
            );
            // The bundled font (Inter) has no U+25E2, so the flyout mark is drawn: a
            // lower-right triangle on the baseline band, as Blender's font draws it.
            let text = match line.strip_prefix(FLYOUT_MARK) {
                Some(rest) => {
                    let (a, b) = (x, x + 0.58 * font);
                    let (y0, y1) = (y, y + 0.52 * font);
                    l.tris(&[a, y0, b, y0, b, y1].map(|v| v as f32), rgba(t, "TEXT"))?;
                    l.text(
                        x + FLYOUT_MARK_ADVANCE * font,
                        y,
                        font,
                        0,
                        rgba(t, "TEXT"),
                        rest.as_bytes(),
                    )?;
                    continue;
                }
                None => line,
            };
            l.text(x, y, font, 0, rgba(t, "TEXT"), text.as_bytes())?;
        }
        Ok(())
    }

    fn draw_float(
        &self,
        l: &mut DrawList,
        width: u32,
        height: u32,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let Some(r) = Self::float_rect(width, height, state) else {
            return Ok(());
        };
        let t = state.theme;
        l.rect(
            [r[0] - 1.0, r[1] - 1.0, r[2] + 1.0, r[3] + 1.0],
            rgba(t, "BORDER"),
        )?;
        l.rect(r, rgba(t, "PANEL_BG"))?;
        hits.push((r, Target::Surface));
        self.draw_panel(l, r, state, measure, hits, true)?;
        // The resize grip (OURS): three diagonal strokes in the bottom-right corner,
        // over the panel's content.
        let g = FLOAT_GRIP * state.scale;
        let grip = [r[2] - g, r[1], r[2], r[1] + g];
        for k in 1..=3 {
            let d = (g * f64::from(k) / 4.0) as f32;
            let (x1, y0) = ((r[2] - 2.0) as f32, (r[1] + 2.0) as f32);
            l.lines(&[x1 - d, y0, x1, y0 + d], rgba(t, "TEXT_MUTED"))?;
        }
        hits.push((grip, Target::FloatResize));
        Ok(())
    }

    fn draw_layers(
        &self,
        l: &mut DrawList,
        body: Rect,
        state: &ChromeState,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        let metrics = LayersMetrics {
            header_h: layers_panel::DEFAULT_HEADER_H * s,
            row_h: layers_panel::DEFAULT_ROW_H * s,
            name_col_w: layers_panel::DEFAULT_NAME_COL_W * s,
            narrow_col_w: layers_panel::DEFAULT_NARROW_COL_W * s,
            search_h: layers_panel::DEFAULT_SEARCH_H * s,
            search_pad: layers_panel::DEFAULT_SEARCH_PAD * s,
            ..LayersMetrics::default()
        };
        let cols = metrics.column_count as usize;
        // The search field above the list (ui_core `layers_layout`; dropped when the
        // body is too short), as the Python app.
        let split = layers_panel::layers_layout(body, 0, &metrics);
        let body = if split.has_search {
            let sb = split.search;
            let focus = state.layer_search_focused;
            l.rect(sb, rgba(t, if focus { "ACCENT" } else { "BORDER" }))?;
            l.rect(
                [sb[0] + 1.0, sb[1] + 1.0, sb[2] - 1.0, sb[3] - 1.0],
                rgba(t, if focus { "MENU_BG" } else { "FIELD_BG" }),
            )?;
            let cy = (sb[1] + sb[3]) / 2.0;
            l.tris(
                &glyph::triangles(Glyph::Magnifier, sb[0] + 13.0 * s, cy, m::GLYPH * s * 0.9),
                rgba(t, "TEXT_MUTED"),
            )?;
            let (text, ink) = if state.layer_query.is_empty() && !focus {
                ("Search layers...".to_string(), rgba(t, "TEXT_MUTED"))
            } else if focus {
                (state.layer_search_edit().shown(), rgba(t, "TEXT"))
            } else {
                (state.layer_query.clone(), rgba(t, "TEXT"))
            };
            l.clip_push(
                sb[0] as i32,
                sb[1] as i32,
                (sb[2] - sb[0]) as i32,
                (sb[3] - sb[1]) as i32,
            )?;
            l.text(
                sb[0] + 26.0 * s,
                cy - 4.0 * s,
                11.0 * s,
                0,
                ink,
                text.as_bytes(),
            )?;
            l.clip_pop()?;
            if !focus && self.hover == Some(Target::LayerSearch) {
                hover_edge(l, sb, rgba(t, "ACCENT"))?;
            }
            hits.push((sb, Target::LayerSearch));
            [body[0], body[1], body[2], sb[1] - metrics.search_pad]
        } else {
            body
        };
        let shown = state.shown_layers();
        let n = shown.len();
        // Rows that fit under the header; the rest scroll (wheel over the list).
        let fit = if metrics.row_h > 0.0 {
            ((body[3] - body[1] - metrics.header_h).max(0.0) / metrics.row_h) as usize
        } else {
            n
        };
        let max = n.saturating_sub(fit);
        self.layers_max.set(max);
        let skip = state.layers_scroll.min(max);
        let lay = layers_panel::list_layout(body, (n - skip) as i64, &metrics);
        l.rect(lay.list, rgba(t, "LIST_BG"))?;
        let h = lay.header;
        l.rect([h[0], h[1], h[2], h[1] + 1.0], rgba(t, "BORDER"))?;
        let glyph = m::GLYPH * s;
        let centre = |row: Rect, col: i64| {
            let c = layers_panel::cell_rect(row, col, cols, &metrics);
            ((c[0] + c[2]) / 2.0, (c[1] + c[3]) / 2.0, c)
        };
        let muted = rgba(t, "TEXT_MUTED");
        let (ex, ey, _) = centre(h, layers_panel::COL_ON);
        l.tris(&glyph::triangles(Glyph::Eye(true), ex, ey, glyph), muted)?;
        let (lx, ly, _) = centre(h, layers_panel::COL_LOCK);
        l.tris(
            &glyph::triangles(Glyph::Lock(true), lx, ly, glyph * 0.9),
            muted,
        )?;
        l.text(h[0] + 8.0 * s, h[1] + 8.0 * s, 11.0 * s, 0, muted, b"Name")?;
        for d in &lay.dividers {
            l.rect([d.x, d.y0, d.x + 1.0, d.y1], rgba(t, "BORDER"))?;
        }
        let ink = rgba(t, "TEXT");
        let faint = rgba(t, "TEXT_DISABLED");
        for cell in &lay.cells {
            let layer = &state.layers[shown[cell.index as usize + skip]];
            let row = cell.rect;
            let current = state.current_layer == Some(layer.id);
            let hovered =
                matches!(&self.hover, Some(Target::LayerCell { id, .. }) if *id == layer.id);
            if current || hovered {
                l.rect(
                    [
                        row[0] + 2.0 * s,
                        row[1] + 1.0,
                        row[2] - 2.0 * s,
                        row[3] - 1.0,
                    ],
                    rgba(
                        t,
                        if current {
                            "ACCENT_SOFT"
                        } else {
                            "LAYER_HOVER"
                        },
                    ),
                )?;
            }
            let name = layers_panel::cell_rect(row, layers_panel::COL_NAME, cols, &metrics);
            l.clip_push(
                name[0] as i32,
                name[1] as i32,
                (name[2] - name[0]) as i32,
                (name[3] - name[1]) as i32,
            )?;
            match state.layer_edit.as_ref().filter(|e| e.row == layer.id) {
                // The in-place editor: a field with an accent border over the Name
                // cell, its text selected or followed by the caret.
                Some(e) => {
                    let f = [name[0] + 2.0, row[1] + 2.0, name[2] - 2.0, row[3] - 2.0];
                    l.rect(f, rgba(t, "ACCENT"))?;
                    // MEASURED today (layers_ops 02, light theme): a white field, the
                    // selected name on Blender's text-selection blue #B2D1FF, and the
                    // caret after the text while it is selected too.
                    l.rect(
                        [f[0] + 1.0, f[1] + 1.0, f[2] - 1.0, f[3] - 1.0],
                        rgba(t, "MENU_BG"),
                    )?;
                    let shown = e.shown();
                    if e.all_selected && !e.text.is_empty() {
                        let w = (e.text.chars().count() as f64 * 6.6 * s).min(f[2] - f[0] - 8.0);
                        let select = match t {
                            ThemeId::Light => rgb8([0xB2, 0xD1, 0xFF]),
                            ThemeId::Dark => rgba(t, "ACCENT_SOFT"),
                        };
                        l.rect([f[0] + 4.0, f[1] + 3.0, f[0] + 4.0 + w, f[3] - 3.0], select)?;
                    }
                    l.text(
                        f[0] + 5.0 * s,
                        row[1] + 8.0 * s,
                        12.0 * s,
                        0,
                        ink,
                        shown.as_bytes(),
                    )?;
                }
                None => l.text(
                    name[0] + (8.0 + 12.0 * layer.depth.min(32) as f64) * s,
                    row[1] + 8.0 * s,
                    12.0 * s,
                    0,
                    ink,
                    layer.name.as_bytes(),
                )?,
            }
            l.clip_pop()?;
            if current {
                let (cx, cy, _) = centre(row, layers_panel::COL_CURRENT);
                l.tris(&glyph::triangles(Glyph::Tick, cx, cy, glyph * 0.8), ink)?;
            }
            let (cx, cy, c) = centre(row, layers_panel::COL_COLOR);
            let half = (m::SWATCH_HALF * s).min((c[2] - c[0]) / 2.0 - 2.0);
            if half > 1.0 {
                let sw = [cx - half, cy - half, cx + half, cy + half];
                l.rect(sw, rgba(t, "BORDER_STRONG"))?;
                l.rect(
                    [sw[0] + 1.0, sw[1] + 1.0, sw[2] - 1.0, sw[3] - 1.0],
                    rgb8(layer.color),
                )?;
            }
            let (cx, cy, _) = centre(row, layers_panel::COL_ON);
            l.tris(
                &glyph::triangles(Glyph::Eye(layer.visible), cx, cy, glyph),
                if layer.visible { ink } else { faint },
            )?;
            let (cx, cy, _) = centre(row, layers_panel::COL_LOCK);
            l.tris(
                &glyph::triangles(Glyph::Lock(layer.locked), cx, cy, glyph * 0.9),
                if layer.locked { ink } else { faint },
            )?;
            let (cx, cy, _) = centre(row, layers_panel::COL_MENU);
            l.tris(
                &glyph::triangles(Glyph::Ellipsis, cx, cy, glyph * 0.9),
                muted,
            )?;
            for col in 0..cols as i64 {
                let c = layers_panel::cell_rect(row, col, cols, &metrics);
                hits.push((
                    c,
                    Target::LayerCell {
                        id: layer.id,
                        column: col,
                    },
                ));
            }
        }
        Ok(())
    }

    /// Today's `ui._draw_properties_panel`: label/value rows top-down at 11 px, labels
    /// in LAYER_DIM grey clipped to min(42 %, 84 px), values in TEXT_MUTED, one 26 px row
    /// each; the Details button is a grey bordered box.
    fn draw_properties(
        &self,
        l: &mut DrawList,
        body: Rect,
        state: &ChromeState,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        let size = 11.0 * s;
        let line_h = m::PROPS_ROW_H * s;
        let pad = 5.0 * s;
        let label_w = ((body[2] - body[0]) * 0.42).min(m::PROPS_LABEL_W * s);
        let dim = rgb8([0x9A, 0x9A, 0x9A]); // views.LAYER_DIM
        let ink = rgba(t, "TEXT_MUTED");
        l.clip_push(
            body[0] as i32,
            body[1] as i32,
            (body[2] - body[0]) as i32,
            (body[3] - body[1]).max(0.0) as i32,
        )?;
        let mut y = body[3] - pad - size;
        for row in property_rows(&state.selection, &state.properties_details) {
            if y < body[1] + pad {
                break;
            }
            match row {
                PropRow::Blank => y -= line_h,
                PropRow::Details => {
                    let bw = measure("Details", size) + 4.0 * pad;
                    let b = [body[0] + pad, y - pad, body[0] + pad + bw, y + size + pad];
                    let hover = self.hover == Some(Target::PropertiesDetails);
                    l.rect(b, rgb8([140, 140, 148]))?;
                    let fill = if hover {
                        rgb8([232, 232, 236])
                    } else {
                        rgb8([219, 219, 224])
                    };
                    l.rect([b[0] + 1.0, b[1] + 1.0, b[2] - 1.0, b[3] - 1.0], fill)?;
                    l.text(b[0] + 2.0 * pad, y, size, 0, rgb8([26, 26, 26]), b"Details")?;
                    hits.push((b, Target::PropertiesDetails));
                    y -= line_h + pad;
                }
                PropRow::Text {
                    label,
                    value,
                    field,
                } => {
                    if let Some(f) = field {
                        let r = [
                            body[0],
                            y - (line_h - size) / 2.0,
                            body[2],
                            y + size + (line_h - size) / 2.0,
                        ];
                        if self.hover.as_ref() == Some(&Target::Property(f.clone())) {
                            l.rect(r, rgba(t, "LAYER_HOVER"))?;
                        }
                        hits.push((r, Target::Property(f)));
                    }
                    if !label.is_empty() {
                        let lt = clip_text(&label, label_w - pad, size, measure);
                        l.text(body[0] + pad, y, size, 0, dim, lt.as_bytes())?;
                    }
                    let vx = body[0] + if label.is_empty() { pad } else { label_w };
                    let vt = clip_text(&value, body[2] - vx - pad, size, measure);
                    l.text(vx, y, size, 0, ink, vt.as_bytes())?;
                    y -= line_h;
                }
            }
        }
        l.clip_pop()?;
        Ok(())
    }

    /// Rows of the menu at `path` (`[menu]` or `[menu, row, ...]` through submenus).
    fn rows_at(&self, path: &[usize]) -> Option<&[MenuRow]> {
        let mut rows: &[MenuRow] = &self.menus.get(*path.first()?)?.1;
        for &i in &path[1..] {
            match rows.get(i)? {
                MenuRow::Submenu { rows: sub, .. } => rows = sub,
                _ => return None,
            }
        }
        Some(rows)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_dropdowns(
        &self,
        l: &mut DrawList,
        width: u32,
        r: &Regions,
        t: ThemeId,
        s: f64,
        user_keys: Option<&std::collections::BTreeMap<String, String>>,
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let Some(open) = self.open.clone() else {
            return Ok(());
        };
        let font = m::MENU_FONT * s;
        // Anchor: below the menu's title. MEASURED today's menus_click shots: the panel's
        // border is one px left of the title's highlight and overlaps the bar's last
        // MENU_OVERLAP px.
        let title =
            self.frame_title_box(&open, hits)
                .unwrap_or([0.0, r.menubar[1], 0.0, r.menubar[3]]);
        let (mut ax, mut atop) = (
            title[0] + m::MENU_TITLE_INSET_X * s - 1.0,
            title[1] + m::MENU_OVERLAP * s,
        );
        for depth in 1..=open.len() {
            let path = &open[..depth];
            let Some(rows) = self.rows_at(path) else {
                break;
            };
            let accels: Vec<Option<String>> = rows
                .iter()
                .map(|row| match row {
                    MenuRow::Item {
                        command: Some(c), ..
                    } => match user_keys {
                        Some(keys) => keys.get(&c.to_ascii_lowercase()).cloned(),
                        None => menu_text::accel_text(c),
                    },
                    _ => None,
                })
                .collect();
            let keys = menu_text::key_accels(rows);
            // MEASURED today: width = widest (label [+ gap + shortcut]) + text inset +
            // right room (File 171 px, Edit 188 px, Curve 237 px at 100 %).
            let content_w = rows
                .iter()
                .zip(&accels)
                .map(|(row, a)| {
                    let w = measure(menu_text::shown_label(row.label()), font);
                    match a {
                        Some(a) => w + m::MENU_ACCEL_GAP * s + measure(a, font),
                        None => w,
                    }
                })
                .fold(0.0, f64::max);
            let w = (content_w + (m::MENU_TEXT_X + m::MENU_RIGHT_ROOM) * s).round();
            let h: f64 = rows
                .iter()
                .map(|row| match row {
                    MenuRow::Separator => m::MENU_SEP_H * s,
                    _ => m::menu_row_h(s),
                })
                .sum::<f64>()
                + (m::MENU_PAD_TOP + m::MENU_PAD_BOTTOM) * s;
            let mut x0 = ax;
            if x0 + w > width as f64 {
                x0 = (width as f64 - w).max(0.0);
            }
            let mut y1 = atop;
            if y1 - h < 0.0 {
                y1 = h.min(r.menubar[1]);
            }
            let panel = [x0, y1 - h, x0 + w, y1];
            l.rect(panel, rgba(t, "BORDER_STRONG"))?;
            l.rect(
                [
                    panel[0] + 1.0,
                    panel[1] + 1.0,
                    panel[2] - 1.0,
                    panel[3] - 1.0,
                ],
                rgba(t, "MENU_BG"),
            )?;
            hits.push((panel, Target::MenuPanel));
            let mut y = y1 - m::MENU_PAD_TOP * s;
            let mut next_anchor = None;
            for (i, row) in rows.iter().enumerate() {
                let mut row_path = path.to_vec();
                row_path.push(i);
                match row {
                    MenuRow::Separator => {
                        let mid = (y - m::MENU_SEP_H * s / 2.0).round();
                        l.rect(
                            [x0 + 6.0 * s, mid, x0 + w - 6.0 * s, mid + 1.0],
                            rgba(t, "BORDER"),
                        )?;
                        y -= m::MENU_SEP_H * s;
                    }
                    _ => {
                        let b = [x0 + 1.0, y - m::menu_row_h(s), x0 + w - 1.0, y];
                        let is_open_sub = open.get(depth) == Some(&i);
                        let hovered =
                            self.hover.as_ref() == Some(&Target::MenuRow(row_path.clone()));
                        // MEASURED ui.py `_todo_row`: an unbuilt row is only greyed
                        // (`active = False`), so it highlights like any other row.
                        let lit = hovered || is_open_sub;
                        if lit {
                            // MEASURED today (menu_hover): the highlight is inset 3 px
                            // from the side borders and 1 px inside the row.
                            let hb = [x0 + 3.0 * s, b[1] + s, x0 + w - 3.0 * s, b[3] - s];
                            l.rect(hb, menu_hover_bg(t))?;
                        }
                        let colour = if row.enabled() {
                            "TEXT"
                        } else {
                            "TEXT_DISABLED"
                        };
                        // MEASURED today (both themes): a highlighted row's text and
                        // shortcut are Blender's `text_sel`, BAR_TEXT_STRONG.
                        let text_rgba = if lit {
                            rgba(t, "BAR_TEXT_STRONG")
                        } else if row.enabled() {
                            rgba(t, colour)
                        } else {
                            menu_disabled_ink(t)
                        };
                        let accel_rgba = if lit {
                            rgba(t, "BAR_TEXT_STRONG")
                        } else {
                            rgba(t, "TEXT_MUTED")
                        };
                        if let MenuRow::Item {
                            command: Some(c), ..
                        } = row
                        {
                            if self.checked.contains(c) {
                                // OURS geometry: a tick in the row's icon column
                                // (today's rows carry Blender's CHECKMARK icon).
                                let (cx, cy, k) = (x0 + 16.0 * s, (b[1] + b[3]) / 2.0, 2.5 * s);
                                l.line_width((1.5 * s).max(1.0))?;
                                l.lines(
                                    &[
                                        cx - k,
                                        cy,
                                        cx - k * 0.2,
                                        cy - k,
                                        cx - k * 0.2,
                                        cy - k,
                                        cx + k * 1.4,
                                        cy + k * 1.2,
                                    ]
                                    .map(|v| v as f32),
                                    rgba(t, "TEXT"),
                                )?;
                                l.line_width(1.0)?;
                            }
                        }
                        let shown = menu_text::shown_label(row.label());
                        let tx = x0 + m::MENU_TEXT_X * s;
                        let base = b[1] + m::MENU_TEXT_BASE * s;
                        l.text(tx, base, font, 0, text_rgba, shown.as_bytes())?;
                        // MEASURED today: Blender underlines each row's accelerator
                        // letter by drawing "_" at the letter, one px under the glyphs.
                        if let Some((k, _)) = keys[i] {
                            if let Some(pre) = shown.get(..k) {
                                let ux = tx + measure(pre, font);
                                let uw = measure("_", font).max(1.0);
                                let uy = (base - s).round();
                                l.rect([ux, uy, ux + uw, uy + s.max(1.0)], text_rgba)?;
                            }
                        }
                        if let Some(a) = &accels[i] {
                            let aw = measure(a, font);
                            l.text(
                                x0 + w - m::MENU_ACCEL_RIGHT * s - aw,
                                base,
                                font,
                                0,
                                accel_rgba,
                                a.as_bytes(),
                            )?;
                        }
                        if matches!(row, MenuRow::Submenu { .. }) {
                            // MEASURED today (menus/03 View, scale 1.3): Blender's
                            // right-arrow icon, ~8 px tall and ~6.5 px wide, the row's
                            // text colour at 56 % over the menu background.
                            let (ax1, cy) = (b[2] - 8.0 * s, (b[1] + b[3]) / 2.0);
                            let (k, kw) = (3.0 * s, 5.0 * s);
                            let mut ink = rgba(t, colour);
                            ink[3] *= MENU_ARROW_ALPHA;
                            l.tris(
                                &[
                                    (ax1 - kw) as f32,
                                    (cy + k) as f32,
                                    (ax1 - kw) as f32,
                                    (cy - k) as f32,
                                    ax1 as f32,
                                    cy as f32,
                                ],
                                ink,
                            )?;
                            if is_open_sub {
                                next_anchor = Some((b[2], b[3] + m::MENU_PAD_TOP * s));
                            }
                        }
                        hits.push((b, Target::MenuRow(row_path)));
                        y -= m::menu_row_h(s);
                    }
                }
            }
            match next_anchor {
                Some((x, top)) => {
                    ax = x;
                    atop = top;
                }
                None => break,
            }
        }
        Ok(())
    }

    fn frame_title_box(&self, open: &[usize], hits: &[(Rect, Target)]) -> Option<Rect> {
        hits.iter()
            .find(|(_, t)| *t == Target::MenuTitle(open[0]))
            .map(|(r, _)| *r)
    }

    /// Handles one input against the last laid-out frame. An EMPTY result means the
    /// chrome did not take the input (the viewport should).
    pub fn event(&mut self, input: Input) -> Vec<Action> {
        let height = self.frame.height as f64;
        match input {
            // MEASURED today's app (ui.py PTR_SCROLL_CATEGORY_STRIP): a wheel notch over
            // the category strip scrolls it 83 logical px, down = toward later tabs,
            // clamped to the strip's overflow; anywhere else the chrome declines it.
            // MEASURED (probe menu_wheel, today 2026-12-23): with a menu open the wheel
            // steps the highlight like Up/Down (Blender's menu handler). Resting on
            // Modeling Aids (its submenu hover-opened), the first notch closed the
            // submenu and lit the panel's FIRST row (Zoom / Frame); two more lit row 2.
            Input::Wheel { down, .. } if self.open.is_some() => {
                if let Some(Target::MenuRow(p)) = self.hover.clone() {
                    let panel = p[..p.len() - 1].to_vec();
                    if self.open.as_ref().is_some_and(|o| o.len() > panel.len()) {
                        // The next step lands on the panel's first row (MEASURED above):
                        // rest on its last row so Down wraps to the first.
                        let n = self.rows_at(&panel).map_or(0, <[MenuRow]>::len);
                        // (Up keeps its old landing, the last row: rest on the first.)
                        self.hover = (n > 0 && !panel.is_empty()).then(|| {
                            let mut p = panel.clone();
                            p.push(if down { n - 1 } else { 0 });
                            Target::MenuRow(p)
                        });
                        self.open = Some(panel);
                    }
                }
                self.menu_key(if down { MenuKey::Down } else { MenuKey::Up })
            }
            Input::Wheel { x, y, down } => {
                let [x0, y0, x1, y1] = self.category_strip;
                let fy = height - y;
                let [tx0, ty0, tx1, ty1] = self.tool_view;
                // MEASURED ui.py PTR_SCROLL_TOOL_BAND: a notch over the left tool grid
                // scrolls it `_fpx(38) * 3` px, down = later tools, clamped.
                if self.open.is_none() && x >= tx0 && x < tx1 && fy >= ty0 && fy < ty1 {
                    let Some(name) = self.tool_scroll_key() else {
                        return Vec::new();
                    };
                    let cur = self.tool_scroll.get(&name).copied().unwrap_or(0.0);
                    let next = (cur
                        + if down {
                            self.tool_step
                        } else {
                            -self.tool_step
                        })
                    .clamp(0.0, self.tool_max.max(0.0));
                    self.tool_scroll.insert(name, next);
                    return vec![Action::Redraw];
                }
                if self.open.is_some() || !(x >= x0 && x < x1 && fy >= y0 && fy < y1) {
                    return Vec::new();
                }
                let step = self.category_step;
                let next = (self.category_scroll + if down { step } else { -step })
                    .clamp(0.0, self.category_max.max(0.0));
                self.category_scroll = next;
                vec![Action::Redraw]
            }
            Input::MenuKey(key) => self.menu_key(key),
            Input::Escape if self.open.is_none() && self.flyout.is_some() => {
                self.flyout = None;
                vec![Action::Redraw]
            }
            // MEASURED (edge hunt mouse wheel_regions 10): Escape with a submenu open
            // (hover opened Modeling Aids) closes the whole menu in today's app --
            // Blender's cancel closes every level, only Left steps back one.
            Input::Escape => match self.open.as_mut() {
                Some(_) => {
                    self.open = None;
                    // MEASURED today (QA run6 keys/menus_open 06-08): the title under
                    // the pointer stays lit after Esc; a keyboard-lit row does not.
                    self.hover = self
                        .last_pointer
                        .and_then(|[x, y]| self.frame.hit(x, y).cloned())
                        .filter(|t| matches!(t, Target::MenuTitle(_)));
                    vec![Action::MenuClosed, Action::Redraw]
                }
                None => Vec::new(),
            },
            Input::PointerMove { x, y } => {
                let prev = self.last_pointer.replace([x, height - y]);
                let mut target = self.frame.hit(x, height - y).cloned();
                // Submenu aim: crossing a sibling row on the way to the open submenu
                // keeps that submenu (View > Theme > Dark passes over Interface Scale).
                if let (Some(open), Some(prev), Some(Target::MenuRow(path))) =
                    (self.open.as_ref(), prev, target.as_ref())
                {
                    let depth = path.len() - 1;
                    let panels: Vec<Rect> = self
                        .frame
                        .hits
                        .iter()
                        .filter(|(_, t)| *t == Target::MenuPanel)
                        .map(|(r, _)| *r)
                        .collect();
                    if open.len() > depth
                        && open[..depth] == path[..depth]
                        && open[depth] != path[depth]
                    {
                        if let Some(sub) = panels.get(depth) {
                            if aims_at_submenu(prev, [x, height - y], *sub) {
                                target = Some(Target::MenuRow(open[..=depth].to_vec()));
                            }
                        }
                    }
                }
                let target = target;
                let mut out = Vec::new();
                if let Some(open) = self.open.clone() {
                    match &target {
                        Some(Target::MenuTitle(i)) if open[0] != *i => {
                            self.open = Some(vec![*i]);
                            out.push(Action::MenuOpened(self.menus[*i].0.clone()));
                            out.push(Action::Redraw);
                        }
                        Some(Target::MenuRow(path)) => {
                            // Hovering a row closes deeper submenus; a submenu row opens.
                            let depth = path.len() - 1;
                            let mut next: Vec<usize> = path[..depth].to_vec();
                            if matches!(
                                self.rows_at(&path[..depth])
                                    .and_then(|r| r.get(path[depth])),
                                Some(MenuRow::Submenu { enabled: true, .. })
                            ) {
                                next.push(path[depth]);
                            }
                            if next != open {
                                self.open = Some(next);
                                out.push(Action::Redraw);
                            }
                        }
                        _ => {}
                    }
                }
                // An open menu is modal (Blender): nothing outside it hovers, so no
                // toolbar tooltip or hover shows through, and a row loses its
                // highlight when the pointer leaves it.
                let target = match target {
                    Some(Target::MenuTitle(_) | Target::MenuRow(_)) => target,
                    _ if self.open.is_some() => None,
                    _ => target,
                };
                if target != self.hover {
                    let tool = |t: &Option<Target>| match t {
                        Some(Target::Tool(i)) | Some(Target::ToolFlyout(i)) => Some(*i),
                        _ => None,
                    };
                    if tool(&target) != tool(&self.hover) {
                        self.tip_anchor = tool(&target).map(|_| [x, height - y]);
                        self.tip_dismissed = false;
                    }
                    let interesting = |t: &Option<Target>| {
                        !matches!(t, None | Some(Target::Surface) | Some(Target::MenuPanel))
                    };
                    let repaint = interesting(&target) || interesting(&self.hover);
                    self.hover = target;
                    if self.corner_pressed.take().is_some() {
                        out.push(Action::Redraw);
                    }
                    if repaint && !out.contains(&Action::Redraw) {
                        out.push(Action::Redraw);
                    }
                }
                out
            }
            Input::PointerDown { x, y, button } => {
                // OURS: no release event reaches the chrome; the held plate ends with
                // the next press (today: the release).
                self.corner_pressed = None;
                self.tip_dismissed = true;
                let target = self.frame.hit(x, height - y).cloned();
                if self.open.is_some() {
                    return self.click_with_menu_open(target, button);
                }
                // MEASURED ui.py (shell_input FLYOUT stage, PTR_CHROME_RIGHT_FLYOUT): an
                // icon runs (left: its command, right: its alternate) and closes the
                // flyout; a press on its background is taken; Esc / a right press
                // elsewhere closes it; a left press elsewhere closes it and goes through.
                if let Some(f) = self.flyout.clone() {
                    match (&target, button) {
                        (
                            Some(Target::FlyoutItem(i)),
                            PointerButton::Left | PointerButton::Right,
                        ) => {
                            self.flyout = None;
                            let mut out = match f.buttons.get(*i) {
                                Some(b) => self.activate(b, button == PointerButton::Right),
                                None => vec![Action::Consumed],
                            };
                            out.push(Action::Redraw);
                            return out;
                        }
                        (Some(Target::FlyoutItem(_)) | Some(Target::FlyoutPanel), _) => {
                            return vec![Action::Consumed];
                        }
                        (_, PointerButton::Left) => {
                            self.flyout = None;
                        }
                        _ => {
                            self.flyout = None;
                            return vec![Action::Redraw];
                        }
                    }
                    let Some(target) = target else {
                        return vec![Action::Redraw];
                    };
                    let mut out = self.click(target, button);
                    if !out.contains(&Action::Redraw) {
                        out.push(Action::Redraw);
                    }
                    return out;
                }
                let Some(target) = target else {
                    return Vec::new();
                };
                if target == Target::FloatTitle && button == PointerButton::Left {
                    return vec![Action::FloatGrab { x, y }];
                }
                if target == Target::FloatResize && button == PointerButton::Left {
                    return vec![Action::FloatResizeGrab { x, y }];
                }
                if target == Target::DockEdge && button == PointerButton::Left {
                    return vec![Action::DockResizeGrab { x }];
                }
                self.click(target, button)
            }
        }
    }

    /// [`Input::MenuKey`]: acts on the deepest open panel.
    fn menu_key(&mut self, key: MenuKey) -> Vec<Action> {
        let Some(open) = self.open.clone() else {
            return Vec::new();
        };
        let Some(rows) = self.rows_at(&open).map(<[MenuRow]>::to_vec) else {
            return vec![Action::Consumed];
        };
        let current = match &self.hover {
            Some(Target::MenuRow(p))
                if p.len() == open.len() + 1 && p[..open.len()] == open[..] =>
            {
                p.last().copied()
            }
            _ => None,
        };
        let selectable = |i: usize| !matches!(rows.get(i), None | Some(MenuRow::Separator));
        let n = rows.len();
        let path_of = |i: usize| {
            let mut p = open.clone();
            p.push(i);
            p
        };
        // Enter / a letter on row `i`: a submenu opens with its first row highlighted,
        // an item runs exactly as its click does.
        let activate = |this: &mut Self, i: usize| match rows.get(i) {
            Some(MenuRow::Submenu { rows: sub, .. }) => {
                let mut p = path_of(i);
                this.open = Some(p.clone());
                let first = sub.iter().position(|r| !matches!(r, MenuRow::Separator));
                this.hover = first.map(|f| {
                    p.push(f);
                    Target::MenuRow(p)
                });
                vec![Action::Redraw]
            }
            Some(MenuRow::Item { .. }) => {
                this.hover = None;
                this.click_with_menu_open(Some(Target::MenuRow(path_of(i))), PointerButton::Left)
            }
            _ => vec![Action::Consumed],
        };
        match key {
            MenuKey::Up | MenuKey::Down if n > 0 => {
                let down = key == MenuKey::Down;
                let mut i = match (current, down) {
                    (Some(c), true) => (c + 1) % n,
                    (Some(c), false) => (c + n - 1) % n,
                    // MEASURED today (QA run6 keys/menus_open 02, Blender's flipped
                    // pulldown): from no highlight Down lights the LAST row and wraps,
                    // so two Downs in Edit light History; Up lights the first.
                    (None, true) => n - 1,
                    (None, false) => 0,
                };
                // From no highlight the search runs inward from the end it starts at.
                let forward = down == current.is_some();
                for _ in 0..n {
                    if selectable(i) {
                        break;
                    }
                    i = if forward {
                        (i + 1) % n
                    } else {
                        (i + n - 1) % n
                    };
                }
                self.hover = Some(Target::MenuRow(path_of(i)));
                vec![Action::Redraw]
            }
            // MEASURED Blender `ui_handle_menu_event` (EVT_RIGHTARROWKEY) and today (QA
            // run9 popups/menubar_close 04): Right only opens a submenu -- the lit row,
            // or with none lit the row Down would light first (the last, today's pulldowns
            // are flipped). It never steps to the next title.
            MenuKey::Right => {
                let target = current.or_else(|| (0..n).rev().find(|&i| selectable(i)));
                match target {
                    Some(i) if matches!(rows.get(i), Some(MenuRow::Submenu { .. })) => {
                        activate(self, i)
                    }
                    _ => vec![Action::Consumed],
                }
            }
            MenuKey::Left if open.len() > 1 => {
                self.hover = Some(Target::MenuRow(open.clone()));
                let mut p = open;
                p.pop();
                self.open = Some(p);
                vec![Action::Redraw]
            }
            // MEASURED Blender `ui_handle_menu_event` (EVT_LEFTARROWKEY): a pulldown
            // opened from a button returns RETURN_OUT -- Left closes the top-level menu.
            MenuKey::Left => {
                self.open = None;
                self.hover = None;
                vec![Action::MenuClosed, Action::Redraw]
            }
            MenuKey::Enter => match current {
                Some(i) => activate(self, i),
                None => vec![Action::Consumed],
            },
            MenuKey::Letter(c) => {
                let c = c.to_ascii_lowercase();
                let keys = menu_text::key_accels(&rows);
                match keys.iter().position(|k| k.is_some_and(|(_, k)| k == c)) {
                    Some(i) => activate(self, i),
                    None => vec![Action::Consumed],
                }
            }
            _ => vec![Action::Consumed],
        }
    }

    fn click_with_menu_open(
        &mut self,
        target: Option<Target>,
        button: PointerButton,
    ) -> Vec<Action> {
        match target {
            Some(Target::MenuRow(path)) => {
                let depth = path.len() - 1;
                let row = self
                    .rows_at(&path[..depth])
                    .and_then(|r| r.get(path[depth]))
                    .cloned();
                match row {
                    Some(MenuRow::Item {
                        command,
                        enabled,
                        label,
                    }) => {
                        self.open = None;
                        let first = match (enabled, command) {
                            (true, Some(c)) => Action::RunCommand(c),
                            (_, c) => Action::MenuNotImplemented(menu_text::todo_subject(
                                &label,
                                c.as_deref().unwrap_or(""),
                            )),
                        };
                        vec![first, Action::MenuClosed, Action::Redraw]
                    }
                    Some(MenuRow::Submenu { enabled: true, .. }) => {
                        let mut p = path.clone();
                        p.truncate(depth + 1);
                        self.open = Some(p);
                        vec![Action::Redraw]
                    }
                    _ => vec![Action::Consumed],
                }
            }
            Some(Target::MenuPanel) => vec![Action::Consumed],
            Some(Target::MenuTitle(i)) if self.open.as_ref().map(|p| p[0]) == Some(i) => {
                self.open = None;
                vec![Action::MenuClosed, Action::Redraw]
            }
            Some(Target::MenuTitle(i)) => {
                self.open = Some(vec![i]);
                vec![Action::MenuOpened(self.menus[i].0.clone()), Action::Redraw]
            }
            _ => {
                // A click outside closes the menu and is consumed (no click-through).
                let _ = button;
                self.open = None;
                vec![Action::MenuClosed, Action::Redraw]
            }
        }
    }

    fn click(&mut self, target: Target, button: PointerButton) -> Vec<Action> {
        match target {
            Target::MenuTitle(i) if button == PointerButton::Left => {
                self.open = Some(vec![i]);
                vec![Action::MenuOpened(self.menus[i].0.clone()), Action::Redraw]
            }
            Target::Category(name) if button == PointerButton::Left => {
                self.flyout = None;
                vec![Action::SetToolbarTab(name), Action::Redraw]
            }
            // MEASURED ui.py PTR_SIDEBAR_ACTION / PTR_CHROME_RIGHT_SIDEBAR: a left press
            // on the linked corner opens the flyout toolbar; elsewhere a left press runs
            // the button (with its macro / preset answers), a right press its alternate.
            Target::ToolFlyout(i) if button == PointerButton::Left => {
                let Some(b) = self.tool_buttons.get(i) else {
                    return vec![Action::Consumed];
                };
                let link = b.link.clone().unwrap_or_default();
                match self.flyouts.get(&link).filter(|v| !v.is_empty()) {
                    Some(buttons) => {
                        self.flyout = Some(Flyout {
                            name: link,
                            source: i,
                            buttons: buttons.clone(),
                        });
                        vec![Action::Redraw]
                    }
                    None => {
                        self.corner_pressed = Some(i);
                        vec![
                            Action::NotImplemented(format!("{link} toolbar")),
                            Action::Redraw,
                        ]
                    }
                }
            }
            Target::Tool(i) | Target::ToolFlyout(i) => {
                let Some(b) = self.tool_buttons.get(i) else {
                    return vec![Action::Consumed];
                };
                match button {
                    PointerButton::Left => self.activate(b, false),
                    PointerButton::Right => self.activate(b, true),
                    PointerButton::Middle => vec![Action::Consumed],
                }
            }
            Target::SketchConstruction if button == PointerButton::Left => {
                vec![Action::SketchConstruction, Action::Redraw]
            }
            Target::SketchShowDimensions if button == PointerButton::Left => {
                vec![Action::SketchShowDimensions, Action::Redraw]
            }
            Target::SketchShowConstraints if button == PointerButton::Left => {
                vec![Action::SketchShowConstraints, Action::Redraw]
            }
            Target::SketchShowPoints if button == PointerButton::Left => {
                vec![Action::SketchShowPoints, Action::Redraw]
            }
            Target::SketchAutoConstrain if button == PointerButton::Left => {
                vec![Action::SketchAutoConstrain, Action::Redraw]
            }
            Target::SketchFinish if button == PointerButton::Left => {
                vec![Action::SketchFinish, Action::Redraw]
            }
            Target::SketchCancel if button == PointerButton::Left => {
                vec![Action::SketchCancel, Action::Redraw]
            }
            Target::SketchValueDiameter if button == PointerButton::Left => {
                vec![Action::SketchValueToggle(true), Action::Redraw]
            }
            Target::SketchValueRadius if button == PointerButton::Left => {
                vec![Action::SketchValueToggle(false), Action::Redraw]
            }
            Target::SketchValueField if button == PointerButton::Left => {
                vec![Action::SketchValueFocus, Action::Redraw]
            }
            Target::DockTab(tab) if button == PointerButton::Left => {
                vec![Action::SetDockTab(tab), Action::Redraw]
            }
            Target::DockClose if button == PointerButton::Left => {
                vec![Action::CloseDock, Action::Redraw]
            }
            Target::DockUndock if button == PointerButton::Left => {
                vec![Action::UndockPanel, Action::Redraw]
            }
            Target::FloatRedock if button == PointerButton::Left => {
                vec![Action::RedockPanel, Action::Redraw]
            }
            Target::LayerCell { id, column } if button == PointerButton::Left => {
                match layers_panel::click_action(
                    0,
                    column,
                    1,
                    layers_panel::DEFAULT_COLUMN_COUNT as i64,
                ) {
                    layers_panel::ACTION_SET_CURRENT if column == layers_panel::COL_NAME => {
                        vec![Action::LayerNamePress(id)]
                    }
                    layers_panel::ACTION_SET_CURRENT => vec![Action::SetCurrentLayer(id)],
                    layers_panel::ACTION_TOGGLE_VISIBLE => vec![Action::ToggleLayerVisible(id)],
                    layers_panel::ACTION_TOGGLE_LOCKED => vec![Action::ToggleLayerLocked(id)],
                    layers_panel::ACTION_PICK_COLOR => vec![Action::PickLayerColor(id)],
                    layers_panel::ACTION_OPEN_MENU => vec![Action::OpenLayerMenu(id)],
                    _ => vec![Action::Consumed],
                }
            }
            Target::DropdownItem(k) if button == PointerButton::Left => {
                vec![Action::DropdownPick(k), Action::Redraw]
            }
            Target::PropertiesDetails if button == PointerButton::Left => {
                vec![Action::PropertiesDetails, Action::Redraw]
            }
            Target::LayerSearch if button == PointerButton::Left => {
                vec![Action::LayerSearchFocus(true), Action::Redraw]
            }
            Target::LayerNew if button == PointerButton::Left => {
                vec![Action::NewLayer, Action::Redraw]
            }
            Target::LayerTitleMenu if button == PointerButton::Left => {
                vec![Action::OpenCurrentLayerMenu, Action::Redraw]
            }
            Target::LayerCell { id, .. } if button == PointerButton::Right => {
                vec![Action::OpenLayerMenu(id)]
            }
            Target::Property(field) if button == PointerButton::Left => {
                vec![Action::EditProperty(field)]
            }
            Target::OsnapRow(k) if button == PointerButton::Left => {
                vec![Action::ToggleOsnap(k), Action::Redraw]
            }
            t @ (Target::DisplayScope(_) | Target::DisplayMode(_) | Target::DisplayViewport(_))
                if button == PointerButton::Left =>
            {
                Self::display_click(t)
            }
            t @ (Target::ReportCategory
            | Target::ReportText
            | Target::ReportCheck(_)
            | Target::ReportSubmit)
                if button == PointerButton::Left =>
            {
                Self::report_click(t)
            }
            Target::LibraryAsset(id) if button == PointerButton::Right => {
                vec![
                    Action::LibraryMenu(panels::library::LibMenu::Asset(id)),
                    Action::Redraw,
                ]
            }
            t @ (Target::LibraryCategory
            | Target::LibraryAdd
            | Target::LibraryManage
            | Target::LibrarySearch
            | Target::LibraryAsset(_)
            | Target::LibraryAssetMore(_)
            | Target::LibraryFormName
            | Target::LibraryFormCategory
            | Target::LibraryFormNewCategory
            | Target::LibraryFormSubmit
            | Target::LibraryFormCancel)
                if button == PointerButton::Left =>
            {
                Self::library_click(t)
            }
            t @ (Target::AiSettings
            | Target::AiProvider
            | Target::AiField(_)
            | Target::AiConsent
            | Target::AiSave
            | Target::AiCancel
            | Target::AiSend
            | Target::AiNewChat
            | Target::AiDecide(_)
            | Target::AiRefresh
            | Target::AiModels
            | Target::AiReasoning
            | Target::AiInsecure
            | Target::AiBuild)
                if button == PointerButton::Left =>
            {
                Self::ai_click(t)
            }
            _ => vec![Action::Consumed],
        }
    }
}
