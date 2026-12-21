// SPDX-License-Identifier: GPL-3.0-or-later
//! Application chrome for the native host, built from the existing ui_core models:
//!
//! * the menubar with dropdown menus and nested submenus (ui_core content owner, the
//!   same expanded menus the Blender host shows, disabled rows for unregistered commands);
//! * the toolbar category strip (ui_core `toolbar::build_category_scroll_snapshot`);
//! * the left tool panel: the active category's buttons (`build_context_scroll_snapshot`);
//! * the right dock: tab rail (`ui_right_dock::dock_layout`), the Layers panel
//!   (`layers_panel::list_layout`, `click_action`, ui_core glyphs) and the Properties
//!   panel (`object_properties::aggregate_values`).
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
pub mod metrics;
pub mod panels;
pub mod text_box;

use content::{Button, MenuRow};
use glyph::Glyph;
use metrics as m;
use narwhal_ui_core::draw_list::{DrawList, DrawListError};
use narwhal_ui_core::layers_panel::{self, LayersMetrics};
use narwhal_ui_core::object_properties::{aggregate_values, AggregateState};
use narwhal_ui_core::theme::{token_rgb, ThemeId};
use narwhal_ui_core::{toolbar, ui_right_dock};
pub use panels::ai::{AiField, AiPanel};
pub use panels::dialog::{Answer, Dialog, DialogInput, DialogKey, Outcome};
pub use panels::display::DisplayPanel;
pub use panels::library::{LibraryAsset, LibraryPanel};
pub use panels::report::ReportPanel;
use serde_json::json;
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
    BugReport,
    Library,
    AiAssistant,
}

impl DockTab {
    pub const ALL: [DockTab; 6] = [
        DockTab::Layers,
        DockTab::Properties,
        DockTab::Display,
        DockTab::BugReport,
        DockTab::Library,
        DockTab::AiAssistant,
    ];
    pub fn name(self) -> &'static str {
        match self {
            DockTab::Layers => "Layers",
            DockTab::Properties => "Properties",
            DockTab::Display => "Display",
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

/// One selected object's displayed properties.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SelectedObject {
    pub name: String,
    pub type_name: String,
    pub exact_summary: String,
    pub layer: String,
    /// The colour it draws with, and its source ("By Layer", "" for its own).
    pub color: [u8; 3],
    pub color_source: String,
    pub linetype: String,
    pub material: String,
    /// The print colour, and its source.
    pub print_color: [u8; 3],
    pub print_color_source: String,
    pub print_width: String,
    /// What the geometry is when that matters ("faceted legacy geometry"); "" for none.
    pub geometry_note: String,
    /// "Yes" when the object is not printed (openNURBS: a print width below 0), "No".
    pub no_print: String,
    /// The linetype pattern scale, or why it is not shown.
    pub linetype_scale: String,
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
}

/// Everything the chrome shows that the host owns.
#[derive(Clone, Debug)]
pub struct ChromeState {
    pub theme: ThemeId,
    /// UI scale (theme::chosen_scale x window scale factor).
    pub scale: f64,
    /// Active toolbar category (`None` = the first one).
    pub active_tab: Option<String>,
    pub dock_tab: DockTab,
    /// The dock's panel is shown (false: only the tab rail; the viewports take the
    /// panel's width). OURS.
    pub dock_open: bool,
    /// The dock panel is undocked: a floating panel at this rectangle, WINDOW
    /// coordinates `[x, y_top, width, height]` (None: docked). OURS.
    pub dock_float: Option<[f64; 4]>,
    pub layers: Vec<LayerRow>,
    pub current_layer: Option<u64>,
    pub selection: Vec<SelectedObject>,
    pub document_info: String,
    pub display: DisplayPanel,
    pub report: ReportPanel,
    pub library: LibraryPanel,
    pub ai: AiPanel,
    /// Layers list scroll: rows hidden above the first drawn row (wheel over the
    /// list; the reference panel is a scrolling list). Clamped when drawn.
    pub layers_scroll: usize,
    /// Library tile grid scroll, in tile rows. Clamped when drawn.
    pub library_scroll: usize,
    /// The Layers search field (the Python app's `layer_search`): its text filters the
    /// rows case-insensitively (ui_core `filter_layer_indices`); `layer_search_focused`
    /// is whether it has the keyboard.
    pub layer_query: String,
    pub layer_search_focused: bool,
    /// An in-place layer name edit (double-click a name): the row and its text.
    pub layer_edit: Option<LayerEdit>,
    /// The Properties "Details" measurements of the one selected object (the Python
    /// app's `properties_details`); empty until the Details button asks. The host
    /// clears them when the selection or the document changes.
    pub properties_details: Vec<(String, String)>,
    /// The open panel's category list is dropped down (Library, Bug Report): the
    /// Python app opens a category menu rather than cycling.
    pub dropdown_open: bool,
}

/// An in-place layer name edit (the Python app's `_layer_edit`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayerEdit {
    /// The [`LayerRow::id`] being renamed.
    pub row: u64,
    pub text: String,
    /// The whole text is selected (the edit starts that way): typing replaces it.
    pub all_selected: bool,
}

impl LayerEdit {
    /// One key in the editor, as ui_core `rename_key_step` routed it.
    pub fn apply(&mut self, action: u32, ch: Option<char>) {
        use narwhal_ui_core::layers_panel as lp;
        match action {
            lp::KEY_ACTION_BACKSPACE | lp::KEY_ACTION_DELETE if self.all_selected => {
                self.text.clear();
            }
            lp::KEY_ACTION_BACKSPACE => {
                self.text.pop();
            }
            lp::KEY_ACTION_SELECT_ALL => {
                self.all_selected = true;
                return;
            }
            lp::KEY_ACTION_INSERT => {
                if let Some(c) = ch {
                    if self.all_selected {
                        self.text.clear();
                    }
                    if self.text.chars().count() < 255 {
                        self.text.push(c);
                    }
                }
            }
            _ => {}
        }
        self.all_selected = false;
    }
}

impl ChromeState {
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
}

impl Default for ChromeState {
    fn default() -> Self {
        Self {
            theme: ThemeId::Light,
            scale: 1.0,
            active_tab: None,
            dock_tab: DockTab::Layers,
            dock_open: true,
            dock_float: None,
            layers: Vec::new(),
            current_layer: None,
            selection: Vec::new(),
            document_info: "Document".into(),
            display: DisplayPanel::default(),
            report: ReportPanel::default(),
            library: LibraryPanel::default(),
            ai: AiPanel::default(),
            layers_scroll: 0,
            library_scroll: 0,
            layer_query: String::new(),
            layer_search_focused: false,
            layer_edit: None,
            properties_details: Vec::new(),
            dropdown_open: false,
        }
    }
}

/// Where everything went, list coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Regions {
    pub menubar: Rect,
    pub category: Rect,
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
}

/// What the host should do.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Run a registered command by its key (`"line"`, `"save"` ...).
    RunCommand(String),
    /// The user chose something that is not implemented: say so (rule 4).
    NotImplemented(String),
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

/// Text width in pixels for `(text, px)`, as the painter shapes it.
pub type Measure<'a> = dyn FnMut(&str, f64) -> f64 + 'a;

/// The chrome: content, open-menu state, hover, and the last frame's hit map.
pub struct Chrome {
    menus: Vec<(String, Vec<MenuRow>)>,
    tabs: Vec<(String, Vec<Button>)>,
    registered: BTreeSet<String>,
    icon_ids: BTreeMap<String, u32>,
    icons_ready: BTreeSet<String>,
    /// `[menu, row, row, ...]`: the open menu and the open submenu chain.
    open: Option<Vec<usize>>,
    hover: Option<Target>,
    frame: Frame,
    /// Active category and its buttons, recorded at layout for event lookups.
    tool_buttons: Vec<Button>,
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
    library_max: std::cell::Cell<usize>,
}

/// First image id the chrome uses (hosts keep lower ids for their own images).
pub const ICON_ID_BASE: u32 = 1000;

fn rgba(theme: ThemeId, name: &str) -> [f64; 4] {
    let c = token_rgb(theme, name).unwrap_or([255, 0, 255]);
    [
        c[0] as f64 / 255.0,
        c[1] as f64 / 255.0,
        c[2] as f64 / 255.0,
        1.0,
    ]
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
        if registered.contains("viewcube") {
            if let Some((_, rows)) = menus.iter_mut().find(|(title, _)| title == "View") {
                rows.push(MenuRow::Submenu {
                    label: "View options".into(),
                    enabled: true,
                    rows: vec![MenuRow::Item {
                        label: "View cube (toggle)".into(),
                        command: Some("viewcube".into()),
                        enabled: true,
                    }],
                });
            }
        }

        let tabs = content::toolbar_tabs()?;
        let mut names: BTreeSet<String> = BTreeSet::new();
        for (name, buttons) in &tabs {
            if let Some(icon) = toolbar::category_icon(name) {
                names.insert(icon.to_owned());
            }
            for b in buttons {
                if let Some(icon) = &b.icon {
                    names.insert(icon.clone());
                }
            }
        }
        for tab in DockTab::ALL {
            names.insert(tab.icon().to_owned());
        }
        let icon_ids = names
            .into_iter()
            .enumerate()
            .map(|(i, n)| (n, ICON_ID_BASE + i as u32))
            .collect();
        Ok(Self {
            menus,
            tabs,
            registered: registered.clone(),
            icon_ids,
            icons_ready: BTreeSet::new(),
            open: None,
            hover: None,
            frame: Frame::default(),
            tool_buttons: Vec::new(),
            panel_body: std::cell::Cell::new(None),
            dropdown_anchor: std::cell::Cell::new(None),
            library_name_box: std::cell::Cell::new(None),
            ai_models_anchor: std::cell::Cell::new(None),
            ai_max: std::cell::Cell::new(0),
            report_rows: std::cell::RefCell::new(Vec::new()),
            layers_max: std::cell::Cell::new(0),
            library_max: std::cell::Cell::new(0),
        })
    }

    pub fn menus(&self) -> &[(String, Vec<MenuRow>)] {
        &self.menus
    }
    pub fn toolbar_tabs(&self) -> &[(String, Vec<Button>)] {
        &self.tabs
    }
    /// Every icon file the chrome may draw and the image id it draws it with.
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
    pub fn frame(&self) -> &Frame {
        &self.frame
    }
    pub fn hover(&self) -> Option<&Target> {
        self.hover.as_ref()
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
        let (w, h, s) = (width as f64, height as f64, scale);
        let menubar = [0.0, (h - m::MENUBAR_H * s).max(0.0), w, h];
        let category = [
            0.0,
            (menubar[1] - m::CATEGORY_H * s).max(0.0),
            w,
            menubar[1],
        ];
        let console_h = (m::COMMAND_BOX_H + 2.0 * m::COMMAND_MARGIN) * s;
        let console = [0.0, (category[1] - console_h).max(0.0), w, category[1]];
        let status_top = (m::STATUS_H * s).min(console[1]);
        let status = [0.0, 0.0, w, status_top];
        let left_x1 = (m::LEFT_PANEL_W * s).min(w);
        let panel_w = if dock_open { m::RIGHT_PANEL_W } else { 0.0 };
        let right_x0 = (w - (m::RIGHT_RAIL_W + panel_w) * s).max(left_x1);
        Regions {
            menubar,
            category,
            console,
            left: [0.0, status_top, left_x1, console[1]],
            right: [right_x0, status_top, w, console[1]],
            status,
            viewport: [left_x1, status_top, right_x0, console[1]],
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
        let regions = Self::regions_dock(width, height, s, state.docked_open());
        let mut hits: Vec<(Rect, Target)> = Vec::new();

        self.draw_menubar(l, &regions, state, measure, &mut hits)?;
        self.draw_category(l, &regions, state, measure, &mut hits)?;
        self.draw_left(l, &regions, state, measure, &mut hits)?;
        self.draw_right(l, &regions, state, measure, &mut hits)?;
        self.draw_float(l, width, height, state, measure, &mut hits)?;
        if self.open.is_some() {
            self.draw_dropdowns(l, width, &regions, t, s, measure, &mut hits)?;
        }
        // P-E6: Library tooltip and drag ghost, over everything.
        self.draw_library_overlay(l, state, measure)?;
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
        let (t, s) = (state.theme, state.scale);
        let bar = r.menubar;
        l.rect(bar, rgba(t, "BAR_BG"))?;
        l.rect(
            [bar[0], bar[1], bar[2], bar[1] + 1.0],
            rgba(t, "BAR_BORDER"),
        )?;
        hits.push((bar, Target::Surface));
        let font = m::MENU_FONT * s;
        let mut x = 4.0 * s;
        let open_menu = self.open.as_ref().map(|p| p[0]);
        for (i, (title, _)) in self.menus.iter().enumerate() {
            let w = measure(title, font) + 2.0 * m::MENU_TITLE_PAD_X * s;
            let b = [x, bar[1] + 1.0, x + w, bar[3]];
            let hovered = self.hover == Some(Target::MenuTitle(i));
            if open_menu == Some(i) {
                l.rect(b, rgba(t, "ACCENT_DEEP"))?;
            } else if hovered {
                l.rect(b, rgba(t, "RIBBON_HOVER"))?;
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
        &self,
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
        let Ok(snap) = toolbar::build_category_scroll_snapshot(
            0,
            self.tabs.len(),
            strip,
            0.0,
            m::CATEGORY_BUTTON_W * s,
            m::CATEGORY_GAP * s,
            m::CATEGORY_PAD_X * s,
        ) else {
            return Ok(());
        };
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
            let is_active = active == Some(name.as_str());
            if is_active {
                l.rect([x0, y0, x1, y1], rgba(t, "ACCENT_DEEP"))?;
            } else if self.hover == Some(Target::Category(name.clone())) {
                l.rect([x0, y0, x1, y1], rgba(t, "RIBBON_HOVER"))?;
            }
            let cx = (x0 + x1) / 2.0;
            let icon_top = y1 - m::CATEGORY_ICON_TOP * s;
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
                )?;
            }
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
            hits.push((cell.hit_rect, Target::Category(name.clone())));
        }
        Ok(())
    }

    fn icon(&self, l: &mut DrawList, name: &str, rect: Rect) -> Result<bool, DrawListError> {
        match self.icon_ids.get(name) {
            Some(&id) if self.icons_ready.contains(name) => {
                l.blend(true)?;
                l.image(rect.map(f64::round), [0.0, 0.0, 1.0, 1.0], id, 0)?;
                Ok(true)
            }
            _ => Ok(false),
        }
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
        let panel = r.left;
        if panel[2] <= panel[0] || panel[3] <= panel[1] {
            self.tool_buttons.clear();
            return Ok(());
        }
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
        let viewport = [panel[0], panel[1], panel[2], header[1]];
        let cell = m::TOOL_CELL * s;
        let Ok(snap) = toolbar::build_context_scroll_snapshot(
            0,
            buttons.len(),
            viewport,
            0.0,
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
            if self.hover == Some(Target::Tool(i)) {
                l.rect(c.rect, rgba(t, "TOOL_HOVER"))?;
            }
            let ix0 = (x0 + pad).round();
            let iy0 = (y0 + pad).round();
            let drew = match &b.icon {
                Some(icon) => self.icon(l, icon, [ix0, iy0, ix0 + icon_px, iy0 + icon_px])?,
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
        l.clip_pop()?;
        self.tool_buttons = buttons;
        Ok(())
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
        l.rect(at(dock.strip), rgba(t, "RAIL_BG"))?;
        let body = at(dock.body);
        if state.docked_open() {
            l.rect(body, rgba(t, "PANEL_BG"))?;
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
                l.rect(b, rgba(t, "PANEL_BG"))?;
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
            )?;
            let tw = measure(tab.name(), label_px);
            let colour = if active {
                "RAIL_ACTIVE_TEXT"
            } else {
                "TEXT_MUTED"
            };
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
        match state.dock_tab {
            DockTab::Layers => self.draw_layers(l, content, state, hits)?,
            DockTab::Properties => self.draw_properties(l, content, state, hits)?,
            DockTab::Display => self.draw_display(l, content, state, hits)?,
            DockTab::BugReport => self.draw_report(l, content, state, measure, hits)?,
            DockTab::Library => self.draw_library(l, content, state, measure, hits)?,
            DockTab::AiAssistant => self.draw_ai(l, content, state, measure, hits)?,
        }
        if state.dock_tab == DockTab::AiAssistant {
            self.dropdown_anchor.set(self.ai_models_anchor.get());
        }
        if let (true, Some(a)) = (state.dropdown_open, self.dropdown_anchor.get()) {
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
                    state.library.menu_rows(m).into_iter().map(|(l, _)| l).collect(),
                    usize::MAX,
                ),
                (None, Some(f)) => (
                    state.library.categories.iter().map(|(_, n)| n.clone()).collect(),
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
            DockTab::AiAssistant => (state.ai.models.clone(), state.ai.models.iter().position(|m| *m == state.ai.model).unwrap_or(usize::MAX)),
            _ => return Ok(()),
        };
        let row = 24.0 * s;
        let panel = self.panel_body.get().unwrap_or(anchor);
        // Rows that fit between the anchor and the panel bottom.
        let fit = (((anchor[1] - panel[1]) / row).floor().max(1.0)) as usize;
        let shown = labels.len().min(fit);
        let list = [anchor[0], anchor[1] - shown as f64 * row - 2.0, anchor[2], anchor[1]];
        l.rect(list, rgba(t, "BORDER_STRONG"))?;
        l.rect([list[0] + 1.0, list[1] + 1.0, list[2] - 1.0, list[3] - 1.0], rgba(t, "MENU_BG"))?;
        hits.push((list, Target::Surface));
        for (k, label) in labels.iter().take(shown).enumerate() {
            let top = anchor[1] - 1.0 - k as f64 * row;
            let r = [list[0] + 1.0, top - row, list[2] - 1.0, top];
            let target = Target::DropdownItem(k);
            if k == chosen || self.hover.as_ref() == Some(&target) {
                l.rect(r, rgba(t, if k == chosen { "ACCENT_SOFT" } else { "TOOL_HOVER" }))?;
            }
            l.text(r[0] + 8.0 * s, r[1] + 7.0 * s, 12.0 * s, 0, rgba(t, "TEXT"), label.as_bytes())?;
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
            DockTab::Library => {
                state.library_scroll = step(state.library_scroll, 1, self.library_max.get())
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
                (format!("{}|", state.layer_query), rgba(t, "TEXT"))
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
                    l.rect(
                        [f[0] + 1.0, f[1] + 1.0, f[2] - 1.0, f[3] - 1.0],
                        rgba(t, "FIELD_BG"),
                    )?;
                    let shown = if e.all_selected {
                        e.text.clone()
                    } else {
                        format!("{}|", e.text)
                    };
                    if e.all_selected && !e.text.is_empty() {
                        let w = (e.text.chars().count() as f64 * 6.6 * s).min(f[2] - f[0] - 8.0);
                        l.rect(
                            [f[0] + 4.0, f[1] + 3.0, f[0] + 4.0 + w, f[3] - 3.0],
                            rgba(t, "ACCENT_SOFT"),
                        )?;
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

    fn draw_properties(
        &self,
        l: &mut DrawList,
        body: Rect,
        state: &ChromeState,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let (t, s) = (state.theme, state.scale);
        let x = body[0] + m::HEADER_TEXT_X * s;
        let row_h = m::PROPS_ROW_H * s;
        let mut top = body[3] - 4.0 * s;
        let font = 12.0 * s;
        l.clip_push(
            body[0] as i32,
            body[1] as i32,
            (body[2] - body[0]) as i32,
            (body[3] - body[1]).max(0.0) as i32,
        )?;
        if state.selection.is_empty() {
            l.text(
                x,
                top - row_h + 8.0 * s,
                font,
                0,
                rgba(t, "TEXT_MUTED"),
                state.document_info.as_bytes(),
            )?;
            l.clip_pop()?;
            return Ok(());
        }
        if state.selection.len() > 1 {
            let head = format!("{} objects", state.selection.len());
            l.text(
                x,
                top - row_h + 8.0 * s,
                font,
                0,
                rgba(t, "TEXT_STRONG"),
                head.as_bytes(),
            )?;
            top -= row_h;
        }
        let agg = |f: &dyn Fn(&SelectedObject) -> serde_json::Value| {
            let values: Vec<_> = state.selection.iter().map(f).collect();
            aggregate_values(&values)
        };
        for (label, value) in [
            ("Type", agg(&|o| json!(o.type_name))),
            ("Exact geometry", agg(&|o| json!(o.exact_summary))),
        ] {
            let text = if value.state == AggregateState::Same {
                value
                    .value
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default()
            } else {
                "(varies)".into()
            };
            let y0 = top - row_h;
            l.text(
                x,
                y0 + 8.0 * s,
                font,
                0,
                rgba(t, "TEXT_MUTED"),
                label.as_bytes(),
            )?;
            l.text(
                x + m::PROPS_LABEL_W * s,
                y0 + 8.0 * s,
                font,
                0,
                rgba(t, "TEXT"),
                text.as_bytes(),
            )?;
            top -= row_h;
        }
        let swatch = |c: [u8; 3], src: &str| json!([c[0], c[1], c[2], src]);
        let fields: [(&str, PropField, _); 7] = [
            ("Name", PropField::Name, agg(&|o| json!(o.name))),
            ("Layer", PropField::Layer, agg(&|o| json!(o.layer))),
            (
                "Color",
                PropField::Color,
                agg(&|o| swatch(o.color, &o.color_source)),
            ),
            ("Linetype", PropField::Linetype, agg(&|o| json!(o.linetype))),
            ("Material", PropField::Material, agg(&|o| json!(o.material))),
            (
                "Print color",
                PropField::PrintColor,
                agg(&|o| swatch(o.print_color, &o.print_color_source)),
            ),
            (
                "Print width",
                PropField::PrintWidth,
                agg(&|o| json!(o.print_width)),
            ),
        ];
        for (label, field, value) in fields {
            let y0 = top - row_h;
            hits.push(([body[0], y0, body[2], y0 + row_h], Target::Property(field)));
            l.text(
                x,
                y0 + 8.0 * s,
                font,
                0,
                rgba(t, "TEXT_MUTED"),
                label.as_bytes(),
            )?;
            let vx = x + m::PROPS_LABEL_W * s;
            match value.state {
                AggregateState::Same
                    if matches!(field, PropField::Color | PropField::PrintColor) =>
                {
                    let c = value.value.clone().unwrap_or_default();
                    let c = [0, 1, 2].map(|k| c[k].as_u64().unwrap_or(0) as u8);
                    let sw = [vx, y0 + 6.0 * s, vx + 28.0 * s, y0 + row_h - 6.0 * s];
                    l.rect(sw, rgba(t, "BORDER_STRONG"))?;
                    l.rect(
                        [sw[0] + 1.0, sw[1] + 1.0, sw[2] - 1.0, sw[3] - 1.0],
                        rgb8(c),
                    )?;
                    let src = value
                        .value
                        .as_ref()
                        .and_then(|v| v[3].as_str())
                        .unwrap_or("");
                    let hex = format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
                    let hex = if src.is_empty() {
                        hex
                    } else {
                        format!("{hex} {src}")
                    };
                    l.text(
                        sw[2] + 6.0 * s,
                        y0 + 8.0 * s,
                        font,
                        0,
                        rgba(t, "TEXT"),
                        hex.as_bytes(),
                    )?;
                }
                AggregateState::Same => {
                    let v = value.value.clone().unwrap_or_default();
                    let text = v.as_str().unwrap_or("");
                    l.text(vx, y0 + 8.0 * s, font, 0, rgba(t, "TEXT"), text.as_bytes())?;
                }
                _ => {
                    l.text(
                        vx,
                        y0 + 8.0 * s,
                        font,
                        0,
                        rgba(t, "TEXT_MUTED"),
                        b"(varies)",
                    )?;
                }
            }
            top = y0;
        }
        // Read-only: Linetype scale and No print (the Python app's conditional rows).
        for (label, value) in [
            ("Linetype scale", agg(&|o| json!(o.linetype_scale))),
            ("No print", agg(&|o| json!(o.no_print))),
        ] {
            let text = match value.state {
                AggregateState::Same => value
                    .value
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default(),
                _ => "(varies)".to_string(),
            };
            let y0 = top - row_h;
            l.text(x, y0 + 8.0 * s, font, 0, rgba(t, "TEXT_MUTED"), label.as_bytes())?;
            l.text(x + m::PROPS_LABEL_W * s, y0 + 8.0 * s, font, 0, rgba(t, "TEXT"), text.as_bytes())?;
            top = y0;
        }
        // Read-only: what the geometry is, when the selection carries a note.
        let note = agg(&|o| json!(o.geometry_note));
        let note = match note.state {
            AggregateState::Same => note
                .value
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default(),
            _ => "(varies)".to_string(),
        };
        if !note.is_empty() {
            let y0 = top - row_h;
            hits.push(([body[0], y0, body[2], y0 + row_h], Target::Surface));
            l.text(x, y0 + 8.0 * s, font, 0, rgba(t, "TEXT_MUTED"), b"Geometry")?;
            l.text(
                x + m::PROPS_LABEL_W * s,
                y0 + 8.0 * s,
                font,
                0,
                rgba(t, "TEXT"),
                note.as_bytes(),
            )?;
            top = y0;
        }
        // One object: its Details measurements, or the button that asks for them
        // (measuring is deferred until asked, as the Python app's DETAILS_BUTTON).
        if state.selection.len() == 1 {
            top -= row_h / 2.0;
            if state.properties_details.is_empty() {
                let b = [x, top - row_h + 3.0 * s, x + 96.0 * s, top - 3.0 * s];
                let hover = self.hover == Some(Target::PropertiesDetails);
                l.rect(b, rgba(t, "BORDER"))?;
                l.rect(
                    [b[0] + 1.0, b[1] + 1.0, b[2] - 1.0, b[3] - 1.0],
                    rgba(t, if hover { "TOOL_HOVER" } else { "LIST_BG" }),
                )?;
                l.text(b[0] + 10.0 * s, b[1] + 6.0 * s, font, 0, rgba(t, "TEXT"), b"Details...")?;
                hits.push((b, Target::PropertiesDetails));
            } else {
                for (label, value) in &state.properties_details {
                    let y0 = top - row_h;
                    l.text(x, y0 + 8.0 * s, font, 0, rgba(t, "TEXT_MUTED"), label.as_bytes())?;
                    l.text(
                        x + m::PROPS_LABEL_W * s,
                        y0 + 8.0 * s,
                        font,
                        0,
                        rgba(t, "TEXT"),
                        value.as_bytes(),
                    )?;
                    top = y0;
                }
            }
        }
        let _ = top;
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
        measure: &mut Measure,
        hits: &mut Vec<(Rect, Target)>,
    ) -> Result<(), DrawListError> {
        let Some(open) = self.open.clone() else {
            return Ok(());
        };
        let font = m::MENU_FONT * s;
        // Anchor: below the menu's title.
        let title =
            self.frame_title_box(&open, hits)
                .unwrap_or([0.0, r.menubar[1], 0.0, r.menubar[3]]);
        let (mut ax, mut atop) = (title[0], title[1]);
        for depth in 1..=open.len() {
            let path = &open[..depth];
            let Some(rows) = self.rows_at(path) else {
                break;
            };
            let text_w = rows
                .iter()
                .map(|row| measure(row.label(), font))
                .fold(0.0, f64::max);
            let w = (text_w + 2.0 * m::MENU_PAD_X * s + m::MENU_ARROW_W * s).max(m::MENU_MIN_W * s);
            let h: f64 = rows
                .iter()
                .map(|row| match row {
                    MenuRow::Separator => m::MENU_SEP_H * s,
                    _ => m::MENU_ROW_H * s,
                })
                .sum::<f64>()
                + 2.0 * m::MENU_PAD_Y * s;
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
            let mut y = y1 - m::MENU_PAD_Y * s;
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
                        let b = [x0 + 1.0, y - m::MENU_ROW_H * s, x0 + w - 1.0, y];
                        let is_open_sub = open.get(depth) == Some(&i);
                        let hovered =
                            self.hover.as_ref() == Some(&Target::MenuRow(row_path.clone()));
                        if row.enabled() && (hovered || is_open_sub) {
                            l.rect(b, rgba(t, "ACCENT_SOFT"))?;
                        }
                        let colour = if row.enabled() {
                            "TEXT"
                        } else {
                            "TEXT_DISABLED"
                        };
                        l.text(
                            x0 + m::MENU_PAD_X * s,
                            b[1] + m::TEXT_BASE * s,
                            font,
                            0,
                            rgba(t, colour),
                            row.label().as_bytes(),
                        )?;
                        if matches!(row, MenuRow::Submenu { .. }) {
                            let (ax1, cy) = (b[2] - 8.0 * s, (b[1] + b[3]) / 2.0);
                            let k = 3.5 * s;
                            l.tris(
                                &[
                                    (ax1 - k) as f32,
                                    (cy + k) as f32,
                                    (ax1 - k) as f32,
                                    (cy - k) as f32,
                                    ax1 as f32,
                                    cy as f32,
                                ],
                                rgba(t, colour),
                            )?;
                            if is_open_sub {
                                next_anchor = Some((b[2], b[3] + m::MENU_PAD_Y * s));
                            }
                        }
                        hits.push((b, Target::MenuRow(row_path)));
                        y -= m::MENU_ROW_H * s;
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
            Input::Escape => match self.open.as_mut() {
                Some(path) if path.len() > 1 => {
                    path.pop();
                    vec![Action::Redraw]
                }
                Some(_) => {
                    self.open = None;
                    vec![Action::MenuClosed, Action::Redraw]
                }
                None => Vec::new(),
            },
            Input::PointerMove { x, y } => {
                let target = self.frame.hit(x, height - y).cloned();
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
                if target != self.hover {
                    let interesting = |t: &Option<Target>| {
                        !matches!(t, None | Some(Target::Surface) | Some(Target::MenuPanel))
                    };
                    let repaint = interesting(&target) || interesting(&self.hover);
                    self.hover = target;
                    if repaint && !out.contains(&Action::Redraw) {
                        out.push(Action::Redraw);
                    }
                }
                out
            }
            Input::PointerDown { x, y, button } => {
                let target = self.frame.hit(x, height - y).cloned();
                if self.open.is_some() {
                    return self.click_with_menu_open(target, button);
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
                self.click(target, button)
            }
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
                            (_, Some(c)) => Action::NotImplemented(c),
                            (_, None) => Action::NotImplemented(label),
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
                vec![Action::SetToolbarTab(name), Action::Redraw]
            }
            Target::Tool(i) => {
                let Some(b) = self.tool_buttons.get(i) else {
                    return vec![Action::Consumed];
                };
                let command = match button {
                    PointerButton::Left => b.command.clone(),
                    PointerButton::Right => b.right_command.clone(),
                    PointerButton::Middle => None,
                };
                match command {
                    Some(c) if self.registered.contains(&c) => vec![Action::RunCommand(c)],
                    Some(c) => vec![Action::NotImplemented(c)],
                    None => vec![Action::Consumed],
                }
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
                vec![Action::LibraryMenu(panels::library::LibMenu::Asset(id)), Action::Redraw]
            }
            t @ (Target::LibraryCategory
            | Target::LibraryAdd
            | Target::LibraryManage
            | Target::LibrarySearch
            | Target::LibraryAsset(_)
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
