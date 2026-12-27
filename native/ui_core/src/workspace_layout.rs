//! Workspace layout document: versioned JSON for named, shareable layouts,
//! plus the pure docking/snapping geometry.
//!
//! Rust owns the layout schema, strict parsing, validation, import/export,
//! round-tripping and the snap/dock-target predicates. Python keeps only the
//! host work: reading and writing the file, moving real Blender areas and
//! windows, and drawing the drag preview.
//!
//! Coordinates in floating rectangles are **logical** pixels. The host
//! multiplies by the per-monitor scale factor when it places a window, so a
//! layout looks the same at 100%, 150% and 200% and can be dragged between
//! monitors with different scaling. A workspace never stores a scale factor.
//!
//! Panel and toolbar ids are host-defined stable strings (for example
//! `display`, `library`, `report`, `ai`, `bug-report`, `tools`). This module
//! validates their shape and uniqueness, not which panels exist.

use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fmt;

/// Current workspace document schema version.
pub const WORKSPACE_VERSION: u32 = 1;

/// Maximum panels in one workspace.
pub const MAX_PANELS: usize = 64;

/// Maximum toolbars in one workspace.
pub const MAX_TOOLBARS: usize = 32;

/// Maximum viewport panes in one workspace.
pub const MAX_PANES: usize = 32;

/// Maximum bytes in a workspace name or panel id.
pub const MAX_ID_BYTES: usize = 64;

/// Smallest admitted panel width or height, in logical pixels.
pub const MIN_PANEL_SIZE: f64 = 16.0;

/// Default snap distance, in logical pixels.
pub const DEFAULT_SNAP: f64 = 12.0;

/// A logical-pixel rectangle with its top-left corner at `(x, y)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

impl Rect {
    /// A rectangle, admitted only when every value is finite and the size is
    /// at least [`MIN_PANEL_SIZE`].
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Option<Self> {
        let rect = Self {
            x,
            y,
            width,
            height,
        };
        rect.is_valid().then_some(rect)
    }

    /// True when every value is finite and the size is at least the minimum.
    pub fn is_valid(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width >= MIN_PANEL_SIZE
            && self.height >= MIN_PANEL_SIZE
    }

    /// Right edge.
    pub fn right(self) -> f64 {
        self.x + self.width
    }

    /// Bottom edge.
    pub fn bottom(self) -> f64 {
        self.y + self.height
    }

    /// Center point.
    pub fn center(self) -> (f64, f64) {
        (self.x + self.width * 0.5, self.y + self.height * 0.5)
    }
}

/// Where a panel lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DockArea {
    /// Left tool palette.
    Left,
    /// Right panel column.
    Right,
    /// Bottom region.
    Bottom,
    /// Top region.
    Top,
    /// A floating window.
    Floating,
}

impl DockArea {
    /// Stable lowercase id used in the document.
    pub fn id(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Bottom => "bottom",
            Self::Top => "top",
            Self::Floating => "floating",
        }
    }

    /// Parse a dock id.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "bottom" => Some(Self::Bottom),
            "top" => Some(Self::Top),
            "floating" => Some(Self::Floating),
            _ => None,
        }
    }

    /// True for a docked (non-floating) area.
    pub fn is_docked(self) -> bool {
        self != Self::Floating
    }
}

/// Viewport arrangement of the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewportLayout {
    /// One maximized view.
    One,
    /// Two views side by side.
    Two,
    /// The classic four-view arrangement.
    Four,
}

impl ViewportLayout {
    /// Number of panes.
    pub fn panes(self) -> u8 {
        match self {
            Self::One => 1,
            Self::Two => 2,
            Self::Four => 4,
        }
    }

    /// Stable lowercase id.
    pub fn id(self) -> &'static str {
        match self {
            Self::One => "one",
            Self::Two => "two",
            Self::Four => "four",
        }
    }

    /// Parse a viewport layout id.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "one" | "single" => Some(Self::One),
            "two" => Some(Self::Two),
            "four" | "quad" => Some(Self::Four),
            _ => None,
        }
    }
}

/// One panel's placement.
#[derive(Clone, Debug, PartialEq)]
pub struct PanelPlacement {
    /// Host-defined stable panel id.
    pub id: String,
    /// Dock area or floating.
    pub dock: DockArea,
    /// Order within the dock or tab group.
    pub order: u32,
    /// Panels sharing a group are tabbed together.
    pub tab_group: u32,
    /// Floating rectangle in logical pixels; required when `dock` is
    /// [`DockArea::Floating`], remembered otherwise.
    pub floating: Option<Rect>,
    /// Whether the panel is shown.
    pub visible: bool,
}

/// One toolbar's placement in the top strip.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolbarPlacement {
    /// Host-defined stable toolbar id.
    pub id: String,
    /// Top-strip tab it belongs to.
    pub tab: String,
    /// Order within the tab.
    pub order: u32,
    /// Whether the toolbar is shown.
    pub visible: bool,
}

/// One viewport pane.
#[derive(Clone, Debug, PartialEq)]
pub struct Pane {
    /// The named view it shows (`Top`, `Perspective`, ...); the camera itself is not
    /// part of a workspace.
    pub view: String,
    /// `[u0, v0, u1, v1]`, fractions of the viewport area (u right, v down).
    pub rect: [f64; 4],
    /// Display mode name; `None` keeps the one in use.
    pub mode: Option<String>,
}

/// What a host shows inside the arrangement (optional; a document without it leaves
/// these as they are).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Screen {
    /// The panel in front in its tab group.
    pub active_panel: Option<String>,
    /// The toolbar tab in front.
    pub active_tab: Option<String>,
    /// Width of the right dock, in logical pixels.
    pub right_width: Option<f64>,
    /// The exact panes, which fill the viewport area without overlap; empty: only
    /// [`WorkspaceLayout::viewports`] counts.
    pub panes: Vec<Pane>,
    /// Index of the active pane.
    pub active_pane: u32,
    /// The active pane fills the viewport area.
    pub maximized: bool,
}

/// A named, shareable workspace layout.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceLayout {
    /// Schema version.
    pub version: u32,
    /// User-visible name.
    pub name: String,
    /// Viewport arrangement.
    pub viewports: ViewportLayout,
    /// Keymap id (the keymap document itself lives in its own file).
    pub active_keymap: Option<String>,
    /// Panels.
    pub panels: Vec<PanelPlacement>,
    /// Toolbars.
    pub toolbars: Vec<ToolbarPlacement>,
    /// What is in front, and the exact panes.
    pub screen: Option<Screen>,
}

impl WorkspaceLayout {
    /// The default workspace, matching the current application layout.
    pub fn default_layout() -> Self {
        let tabs = ["display", "library", "report", "bug-report", "ai"];
        let panels = tabs
            .iter()
            .enumerate()
            .map(|(index, id)| PanelPlacement {
                id: (*id).to_string(),
                dock: DockArea::Right,
                order: index as u32,
                tab_group: 0,
                floating: None,
                visible: true,
            })
            .chain(std::iter::once(PanelPlacement {
                id: "tools".to_string(),
                dock: DockArea::Left,
                order: 0,
                tab_group: 0,
                floating: None,
                visible: true,
            }))
            .collect();
        Self {
            version: WORKSPACE_VERSION,
            name: "Default".to_string(),
            viewports: ViewportLayout::Four,
            active_keymap: Some("narwhal-default".to_string()),
            panels,
            toolbars: vec![ToolbarPlacement {
                id: "standard".to_string(),
                tab: "Standard".to_string(),
                order: 0,
                visible: true,
            }],
            screen: None,
        }
    }

    /// Strict JSON parse: unknown fields, wrong types, an unsupported version
    /// and invalid placements are named errors.
    pub fn from_json(text: &str) -> Result<Self, WorkspaceError> {
        let value: Value =
            serde_json::from_str(text).map_err(|error| WorkspaceError::InvalidJson {
                detail: error.to_string(),
            })?;
        let object = value.as_object().ok_or(WorkspaceError::NotAnObject)?;
        for field in object.keys() {
            match field.as_str() {
                "version" | "name" | "viewports" | "active_keymap" | "panels" | "toolbars"
                | "screen" => {}
                other => {
                    return Err(WorkspaceError::UnknownField {
                        field: other.to_string(),
                    });
                }
            }
        }
        for required in ["version", "name", "viewports", "panels", "toolbars"] {
            if !object.contains_key(required) {
                return Err(WorkspaceError::MissingField { field: required });
            }
        }
        let version =
            object
                .get("version")
                .and_then(Value::as_u64)
                .ok_or(WorkspaceError::WrongType {
                    field: "version",
                    expected: "an integer",
                })?;
        if version != u64::from(WORKSPACE_VERSION) {
            return Err(WorkspaceError::UnsupportedVersion { found: version });
        }
        let name = string_field(object, "name")?;
        let viewports_text = string_field(object, "viewports")?;
        let viewports =
            ViewportLayout::parse(&viewports_text).ok_or_else(|| WorkspaceError::InvalidValue {
                field: "viewports",
                value: viewports_text.clone(),
            })?;
        let active_keymap = match object.get("active_keymap") {
            None | Some(Value::Null) => None,
            Some(Value::String(id)) => Some(id.clone()),
            Some(_) => {
                return Err(WorkspaceError::WrongType {
                    field: "active_keymap",
                    expected: "a string or null",
                });
            }
        };
        let panels_value =
            object
                .get("panels")
                .and_then(Value::as_array)
                .ok_or(WorkspaceError::WrongType {
                    field: "panels",
                    expected: "an array",
                })?;
        if panels_value.len() > MAX_PANELS {
            return Err(WorkspaceError::TooManyPanels);
        }
        let mut panels = Vec::with_capacity(panels_value.len());
        for entry in panels_value {
            panels.push(parse_panel(entry)?);
        }
        let toolbars_value =
            object
                .get("toolbars")
                .and_then(Value::as_array)
                .ok_or(WorkspaceError::WrongType {
                    field: "toolbars",
                    expected: "an array",
                })?;
        if toolbars_value.len() > MAX_TOOLBARS {
            return Err(WorkspaceError::TooManyToolbars);
        }
        let mut toolbars = Vec::with_capacity(toolbars_value.len());
        for entry in toolbars_value {
            toolbars.push(parse_toolbar(entry)?);
        }
        let layout = Self {
            version: WORKSPACE_VERSION,
            name,
            viewports,
            active_keymap,
            panels,
            toolbars,
            screen: match object.get("screen") {
                None | Some(Value::Null) => None,
                Some(value) => Some(parse_screen(value)?),
            },
        };
        if let Some(first) = layout.validate().into_iter().next() {
            return Err(first);
        }
        Ok(layout)
    }

    /// Canonical JSON for saving, backup or sharing.
    pub fn to_json(&self) -> Result<String, WorkspaceError> {
        let panels: Vec<Value> = self
            .panels
            .iter()
            .map(|panel| {
                json!({
                    "id": panel.id,
                    "dock": panel.dock.id(),
                    "order": panel.order,
                    "tab_group": panel.tab_group,
                    "floating": panel.floating.map(|rect| json!({
                        "x": rect.x,
                        "y": rect.y,
                        "width": rect.width,
                        "height": rect.height,
                    })),
                    "visible": panel.visible,
                })
            })
            .collect();
        let toolbars: Vec<Value> = self
            .toolbars
            .iter()
            .map(|toolbar| {
                json!({
                    "id": toolbar.id,
                    "tab": toolbar.tab,
                    "order": toolbar.order,
                    "visible": toolbar.visible,
                })
            })
            .collect();
        let mut value = json!({
            "version": self.version,
            "name": self.name,
            "viewports": self.viewports.id(),
            "active_keymap": self.active_keymap,
            "panels": panels,
            "toolbars": toolbars,
        });
        if let Some(screen) = &self.screen {
            let panes: Vec<Value> = screen
                .panes
                .iter()
                .map(|p| json!({"view": p.view, "rect": p.rect, "mode": p.mode}))
                .collect();
            value["screen"] = json!({
                "active_panel": screen.active_panel,
                "active_tab": screen.active_tab,
                "right_width": screen.right_width,
                "panes": panes,
                "active_pane": screen.active_pane,
                "maximized": screen.maximized,
            });
        }
        serde_json::to_string_pretty(&value).map_err(|error| WorkspaceError::Serialize {
            detail: error.to_string(),
        })
    }

    /// Every validation error, so the UI can show them together.
    pub fn validate(&self) -> Vec<WorkspaceError> {
        let mut errors = Vec::new();
        if self.version != WORKSPACE_VERSION {
            errors.push(WorkspaceError::UnsupportedVersion {
                found: u64::from(self.version),
            });
        }
        if !valid_id(&self.name) {
            errors.push(WorkspaceError::InvalidName);
        }
        if self.panels.len() > MAX_PANELS {
            errors.push(WorkspaceError::TooManyPanels);
        }
        if self.toolbars.len() > MAX_TOOLBARS {
            errors.push(WorkspaceError::TooManyToolbars);
        }
        let mut panel_ids = BTreeSet::new();
        let mut panel_slots = BTreeSet::new();
        for panel in &self.panels {
            if !valid_id(&panel.id) {
                errors.push(WorkspaceError::InvalidPanelId {
                    id: panel.id.clone(),
                });
            }
            if !panel_ids.insert(panel.id.clone()) {
                errors.push(WorkspaceError::DuplicatePanel {
                    id: panel.id.clone(),
                });
            }
            if !panel_slots.insert((panel.dock, panel.tab_group, panel.order)) {
                errors.push(WorkspaceError::OrderConflict {
                    dock: panel.dock,
                    tab_group: panel.tab_group,
                    order: panel.order,
                });
            }
            if let Some(rect) = panel.floating {
                if !rect.is_valid() {
                    errors.push(WorkspaceError::InvalidRect {
                        panel: panel.id.clone(),
                    });
                }
            } else if panel.dock == DockArea::Floating {
                errors.push(WorkspaceError::FloatingPanelNeedsRect {
                    id: panel.id.clone(),
                });
            }
        }
        let mut toolbar_ids = BTreeSet::new();
        let mut toolbar_slots = BTreeSet::new();
        for toolbar in &self.toolbars {
            if !valid_id(&toolbar.id) || !valid_id(&toolbar.tab) {
                errors.push(WorkspaceError::InvalidPanelId {
                    id: toolbar.id.clone(),
                });
            }
            if !toolbar_ids.insert(toolbar.id.clone()) {
                errors.push(WorkspaceError::DuplicateToolbar {
                    id: toolbar.id.clone(),
                });
            }
            if !toolbar_slots.insert((toolbar.tab.clone(), toolbar.order)) {
                errors.push(WorkspaceError::ToolbarOrderConflict {
                    tab: toolbar.tab.clone(),
                    order: toolbar.order,
                });
            }
        }
        if let Some(keymap) = &self.active_keymap {
            if !valid_id(keymap) {
                errors.push(WorkspaceError::InvalidPanelId { id: keymap.clone() });
            }
        }
        if let Some(screen) = &self.screen {
            screen.validate(&mut errors);
        }
        errors
    }

    /// Panels of one dock, in display order (tab group, then order, then id).
    pub fn docked(&self, dock: DockArea) -> Vec<&PanelPlacement> {
        let mut out: Vec<&PanelPlacement> = self
            .panels
            .iter()
            .filter(|panel| panel.dock == dock)
            .collect();
        out.sort_by(|a, b| {
            (a.tab_group, a.order, a.id.as_str()).cmp(&(b.tab_group, b.order, b.id.as_str()))
        });
        out
    }

    /// Replace the layout with the default one, keeping the name.
    pub fn reset(&mut self) {
        let name = self.name.clone();
        *self = Self::default_layout();
        self.name = name;
    }
}

impl Screen {
    fn validate(&self, errors: &mut Vec<WorkspaceError>) {
        let ids = [&self.active_panel, &self.active_tab];
        for id in ids.into_iter().flatten() {
            if !valid_id(id) {
                errors.push(WorkspaceError::InvalidPanelId { id: id.clone() });
            }
        }
        if self
            .right_width
            .is_some_and(|w| !w.is_finite() || w < MIN_PANEL_SIZE)
        {
            errors.push(WorkspaceError::InvalidRect {
                panel: "right dock".to_string(),
            });
        }
        if self.panes.is_empty() {
            return;
        }
        let bad = |why: &'static str| WorkspaceError::InvalidPanes { why };
        if self.panes.len() > MAX_PANES {
            errors.push(bad("there are too many"));
            return;
        }
        if self.active_pane as usize >= self.panes.len() {
            errors.push(bad("the active one is not in the list"));
        }
        if self.panes.iter().any(|p| !valid_id(&p.view)) {
            errors.push(bad("a view has no valid name"));
        }
        let inside =
            |r: &[f64; 4]| r.iter().all(|v| (0.0..=1.0).contains(v)) && r[0] < r[2] && r[1] < r[3];
        if !self.panes.iter().all(|p| inside(&p.rect)) {
            errors.push(bad("one is empty or outside the viewport area"));
            return;
        }
        let area = |r: &[f64; 4]| (r[2] - r[0]) * (r[3] - r[1]);
        let shared = |a: &[f64; 4], b: &[f64; 4]| {
            let side = |k: usize| (a[k + 2].min(b[k + 2]) - a[k].max(b[k])).max(0.0);
            side(0) * side(1)
        };
        let overlap = self.panes.iter().enumerate().any(|(i, p)| {
            let later = &self.panes[i + 1..];
            later.iter().any(|q| shared(&p.rect, &q.rect) > 1e-6)
        });
        let covered: f64 = self.panes.iter().map(|p| area(&p.rect)).sum();
        if overlap {
            errors.push(bad("two overlap"));
        } else if (covered - 1.0).abs() > 1e-6 {
            errors.push(bad("they leave a gap"));
        }
    }
}

fn valid_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_ID_BYTES
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '))
        && !text.starts_with(' ')
        && !text.ends_with(' ')
}

fn string_field(
    object: &serde_json::Map<String, Value>,
    field: &'static str,
) -> Result<String, WorkspaceError> {
    object
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or(WorkspaceError::WrongType {
            field,
            expected: "a string",
        })
}

fn u32_field(
    object: &serde_json::Map<String, Value>,
    field: &'static str,
) -> Result<u32, WorkspaceError> {
    let value = object
        .get(field)
        .and_then(Value::as_u64)
        .ok_or(WorkspaceError::WrongType {
            field,
            expected: "a non-negative integer",
        })?;
    u32::try_from(value).map_err(|_| WorkspaceError::WrongType {
        field,
        expected: "an integer below 2^32",
    })
}

fn bool_field(
    object: &serde_json::Map<String, Value>,
    field: &'static str,
) -> Result<bool, WorkspaceError> {
    object
        .get(field)
        .and_then(Value::as_bool)
        .ok_or(WorkspaceError::WrongType {
            field,
            expected: "a boolean",
        })
}

fn parse_rect(value: &Value, panel: &str) -> Result<Rect, WorkspaceError> {
    let object = value.as_object().ok_or(WorkspaceError::WrongType {
        field: "floating",
        expected: "an object or null",
    })?;
    for field in object.keys() {
        match field.as_str() {
            "x" | "y" | "width" | "height" => {}
            other => {
                return Err(WorkspaceError::UnknownField {
                    field: other.to_string(),
                });
            }
        }
    }
    let number = |field: &'static str| -> Result<f64, WorkspaceError> {
        object
            .get(field)
            .and_then(Value::as_f64)
            .ok_or(WorkspaceError::WrongType {
                field,
                expected: "a number",
            })
    };
    let rect = Rect {
        x: number("x")?,
        y: number("y")?,
        width: number("width")?,
        height: number("height")?,
    };
    if rect.is_valid() {
        Ok(rect)
    } else {
        Err(WorkspaceError::InvalidRect {
            panel: panel.to_string(),
        })
    }
}

fn parse_screen(value: &Value) -> Result<Screen, WorkspaceError> {
    let object = value.as_object().ok_or(WorkspaceError::WrongType {
        field: "screen",
        expected: "an object",
    })?;
    only(
        object,
        &[
            "active_panel",
            "active_tab",
            "right_width",
            "panes",
            "active_pane",
            "maximized",
        ],
    )?;
    let given = |field: &str| object.get(field).is_some_and(|v| !v.is_null());
    let text = |field: &'static str| {
        given(field)
            .then(|| string_field(object, field))
            .transpose()
    };
    let panes = match object.get("panes") {
        None => Vec::new(),
        Some(list) => {
            let list = list.as_array().ok_or(WorkspaceError::WrongType {
                field: "panes",
                expected: "an array",
            })?;
            // One more than allowed is enough to be refused.
            let list = list.iter().take(MAX_PANES + 1);
            list.map(parse_pane).collect::<Result<_, _>>()?
        }
    };
    Ok(Screen {
        active_panel: text("active_panel")?,
        active_tab: text("active_tab")?,
        right_width: given("right_width")
            .then(|| {
                object["right_width"]
                    .as_f64()
                    .ok_or(WorkspaceError::WrongType {
                        field: "right_width",
                        expected: "a number",
                    })
            })
            .transpose()?,
        panes,
        active_pane: match given("active_pane") {
            true => u32_field(object, "active_pane")?,
            false => 0,
        },
        maximized: given("maximized") && bool_field(object, "maximized")?,
    })
}

fn parse_pane(value: &Value) -> Result<Pane, WorkspaceError> {
    let object = value.as_object().ok_or(WorkspaceError::WrongType {
        field: "panes[]",
        expected: "an object",
    })?;
    only(object, &["view", "rect", "mode"])?;
    let rect = object
        .get("rect")
        .and_then(Value::as_array)
        .and_then(|r| r.iter().map(Value::as_f64).collect::<Option<Vec<_>>>())
        .and_then(|r| <[f64; 4]>::try_from(r).ok())
        .ok_or(WorkspaceError::WrongType {
            field: "rect",
            expected: "four numbers",
        })?;
    Ok(Pane {
        view: string_field(object, "view")?,
        rect,
        mode: match object.get("mode") {
            None | Some(Value::Null) => None,
            Some(_) => Some(string_field(object, "mode")?),
        },
    })
}

/// Refuses a field that is not in `known`.
fn only(object: &serde_json::Map<String, Value>, known: &[&str]) -> Result<(), WorkspaceError> {
    match object.keys().find(|k| !known.contains(&k.as_str())) {
        None => Ok(()),
        Some(field) => Err(WorkspaceError::UnknownField {
            field: field.clone(),
        }),
    }
}

fn parse_panel(value: &Value) -> Result<PanelPlacement, WorkspaceError> {
    let object = value.as_object().ok_or(WorkspaceError::WrongType {
        field: "panels[]",
        expected: "an object",
    })?;
    for field in object.keys() {
        match field.as_str() {
            "id" | "dock" | "order" | "tab_group" | "floating" | "visible" => {}
            other => {
                return Err(WorkspaceError::UnknownField {
                    field: other.to_string(),
                });
            }
        }
    }
    let id = string_field(object, "id")?;
    let dock_text = string_field(object, "dock")?;
    let dock = DockArea::parse(&dock_text).ok_or(WorkspaceError::InvalidValue {
        field: "dock",
        value: dock_text,
    })?;
    let floating = match object.get("floating") {
        None | Some(Value::Null) => None,
        Some(value) => Some(parse_rect(value, &id)?),
    };
    Ok(PanelPlacement {
        id,
        dock,
        order: u32_field(object, "order")?,
        tab_group: object
            .get("tab_group")
            .map(|_| u32_field(object, "tab_group"))
            .transpose()?
            .unwrap_or(0),
        floating,
        visible: object
            .get("visible")
            .map(|_| bool_field(object, "visible"))
            .transpose()?
            .unwrap_or(true),
    })
}

fn parse_toolbar(value: &Value) -> Result<ToolbarPlacement, WorkspaceError> {
    let object = value.as_object().ok_or(WorkspaceError::WrongType {
        field: "toolbars[]",
        expected: "an object",
    })?;
    for field in object.keys() {
        match field.as_str() {
            "id" | "tab" | "order" | "visible" => {}
            other => {
                return Err(WorkspaceError::UnknownField {
                    field: other.to_string(),
                });
            }
        }
    }
    Ok(ToolbarPlacement {
        id: string_field(object, "id")?,
        tab: string_field(object, "tab")?,
        order: u32_field(object, "order")?,
        visible: object
            .get("visible")
            .map(|_| bool_field(object, "visible"))
            .transpose()?
            .unwrap_or(true),
    })
}

/// Snap a dragged floating rectangle to nearby rectangle edges.
///
/// Each edge independently snaps to the nearest candidate edge within
/// `threshold`, whether the edges match (left to left, right to right) or are
/// adjacent (right to left, left to right), so side-by-side panels snap flush.
/// The size is preserved, so a snapped rectangle only moves.
pub fn snap_rect(rect: Rect, candidates: &[Rect], threshold: f64) -> Rect {
    if !rect.is_valid() || !threshold.is_finite() || threshold <= 0.0 {
        return rect;
    }
    let mut best = rect;
    let mut best_x = threshold;
    let mut best_y = threshold;
    for candidate in candidates.iter().copied().filter(|c| c.is_valid()) {
        for (delta, target) in [
            (candidate.x - rect.x, candidate.x),
            (
                candidate.right() - rect.right(),
                candidate.right() - rect.width,
            ),
            (candidate.x - rect.right(), candidate.x - rect.width),
            (candidate.right() - rect.x, candidate.right()),
        ] {
            if delta.abs() < best_x {
                best_x = delta.abs();
                best.x = target;
            }
        }
        for (delta, target) in [
            (candidate.y - rect.y, candidate.y),
            (
                candidate.bottom() - rect.bottom(),
                candidate.bottom() - rect.height,
            ),
            (candidate.y - rect.bottom(), candidate.y - rect.height),
            (candidate.bottom() - rect.y, candidate.bottom()),
        ] {
            if delta.abs() < best_y {
                best_y = delta.abs();
                best.y = target;
            }
        }
    }
    best
}

/// Decide which edge a dragged rectangle would dock to.
///
/// The rectangle's center must be within `threshold` of a viewport edge; the
/// nearest edge wins. Corners prefer the side with the smaller overlap
/// distance, in the fixed order left, right, top, bottom for exact ties.
pub fn dock_target(rect: Rect, viewport: Rect, threshold: f64) -> Option<DockArea> {
    if !rect.is_valid() || !viewport.is_valid() || !threshold.is_finite() || threshold <= 0.0 {
        return None;
    }
    let (cx, cy) = rect.center();
    let mut best: Option<(f64, DockArea)> = None;
    for (distance, area) in [
        ((cx - viewport.x).abs(), DockArea::Left),
        ((viewport.right() - cx).abs(), DockArea::Right),
        ((cy - viewport.y).abs(), DockArea::Top),
        ((viewport.bottom() - cy).abs(), DockArea::Bottom),
    ] {
        if distance <= threshold && best.is_none_or(|(current, _)| distance < current) {
            best = Some((distance, area));
        }
    }
    best.map(|(_, area)| area)
}

/// Requested dock sizes, in logical pixels, and the minimum size the central
/// viewport keeps when space runs short.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockMetrics {
    /// Left dock width.
    pub left_width: f64,
    /// Right dock width.
    pub right_width: f64,
    /// Bottom dock height.
    pub bottom_height: f64,
    /// Top dock height.
    pub top_height: f64,
    /// Minimum width and height kept for the central viewport.
    pub min_viewport: f64,
}

impl Default for DockMetrics {
    fn default() -> Self {
        Self {
            left_width: 240.0,
            right_width: 280.0,
            bottom_height: 180.0,
            top_height: 120.0,
            min_viewport: 240.0,
        }
    }
}

/// Concrete rectangles for one workspace rendered into an area.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockRegions {
    /// Left dock, when a visible panel is docked there.
    pub left: Option<Rect>,
    /// Right dock.
    pub right: Option<Rect>,
    /// Bottom dock.
    pub bottom: Option<Rect>,
    /// Top dock.
    pub top: Option<Rect>,
    /// Remaining central viewport.
    pub viewport: Rect,
}

/// Lay out a workspace document in `area`.
///
/// Only visible, docked panels create a dock. Space is allocated in the fixed
/// order left, right, top, bottom, each dock clamped so the viewport keeps
/// `metrics.min_viewport`; a dock smaller than [`MIN_PANEL_SIZE`] is omitted
/// (its panels stay assigned and the host can float them). Left and right span
/// the full height; top and bottom span the width between them.
///
/// Returns `None` when `area` is not a valid rectangle.
pub fn dock_regions(
    layout: &WorkspaceLayout,
    area: Rect,
    metrics: DockMetrics,
) -> Option<DockRegions> {
    let sizes_finite = [
        metrics.left_width,
        metrics.right_width,
        metrics.top_height,
        metrics.bottom_height,
    ]
    .iter()
    .all(|value| value.is_finite() && *value >= 0.0);
    if !area.is_valid()
        || !metrics.min_viewport.is_finite()
        || metrics.min_viewport < MIN_PANEL_SIZE
        || !sizes_finite
    {
        return None;
    }
    let present = |dock: DockArea| {
        layout
            .panels
            .iter()
            .any(|panel| panel.visible && panel.dock == dock)
    };
    let mut remaining_width = area.width;
    let mut remaining_height = area.height;

    let allocate = |requested: f64, remaining: &mut f64, keep: f64| -> Option<f64> {
        let budget = (*remaining - keep).max(0.0);
        let size = requested.clamp(0.0, budget);
        if size < MIN_PANEL_SIZE {
            return None;
        }
        *remaining -= size;
        Some(size)
    };

    let left = if present(DockArea::Left) {
        allocate(
            metrics.left_width,
            &mut remaining_width,
            metrics.min_viewport,
        )
    } else {
        None
    };
    let right = if present(DockArea::Right) {
        allocate(
            metrics.right_width,
            &mut remaining_width,
            metrics.min_viewport,
        )
    } else {
        None
    };
    let top = if present(DockArea::Top) {
        allocate(
            metrics.top_height,
            &mut remaining_height,
            metrics.min_viewport,
        )
    } else {
        None
    };
    let bottom = if present(DockArea::Bottom) {
        allocate(
            metrics.bottom_height,
            &mut remaining_height,
            metrics.min_viewport,
        )
    } else {
        None
    };

    let left_width = left.unwrap_or(0.0);
    let top_height = top.unwrap_or(0.0);
    let inner_width = remaining_width;
    let inner_height = remaining_height;

    Some(DockRegions {
        left: left.map(|width| Rect {
            x: area.x,
            y: area.y,
            width,
            height: area.height,
        }),
        right: right.map(|width| Rect {
            x: area.right() - width,
            y: area.y,
            width,
            height: area.height,
        }),
        top: top.map(|height| Rect {
            x: area.x + left_width,
            y: area.y,
            width: inner_width,
            height,
        }),
        bottom: bottom.map(|height| Rect {
            x: area.x + left_width,
            y: area.bottom() - height,
            width: inner_width,
            height,
        }),
        viewport: Rect {
            x: area.x + left_width,
            y: area.y + top_height,
            width: inner_width,
            height: inner_height,
        },
    })
}

/// Reason a workspace document was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceError {
    /// The text was not JSON.
    InvalidJson {
        /// Parser detail.
        detail: String,
    },
    /// The top-level value was not an object.
    NotAnObject,
    /// A required field is absent.
    MissingField {
        /// Field name.
        field: &'static str,
    },
    /// A field has the wrong JSON type.
    WrongType {
        /// Field name.
        field: &'static str,
        /// What the field should be.
        expected: &'static str,
    },
    /// A field the schema does not define was present.
    UnknownField {
        /// Field name.
        field: String,
    },
    /// A field had a value outside its allowed set.
    InvalidValue {
        /// Field name.
        field: &'static str,
        /// Offending value.
        value: String,
    },
    /// The document version is not supported.
    UnsupportedVersion {
        /// Version found.
        found: u64,
    },
    /// Too many panels.
    TooManyPanels,
    /// Too many toolbars.
    TooManyToolbars,
    /// The workspace name is empty or malformed.
    InvalidName,
    /// A panel, toolbar or keymap id is empty or malformed.
    InvalidPanelId {
        /// Offending id.
        id: String,
    },
    /// Two panels share an id.
    DuplicatePanel {
        /// Offending id.
        id: String,
    },
    /// Two toolbars share an id.
    DuplicateToolbar {
        /// Offending id.
        id: String,
    },
    /// Two entries share a dock, tab group and order.
    OrderConflict {
        /// Dock area.
        dock: DockArea,
        /// Tab group.
        tab_group: u32,
        /// Order.
        order: u32,
    },
    /// Two toolbars share a tab and order.
    ToolbarOrderConflict {
        /// Tab name.
        tab: String,
        /// Order.
        order: u32,
    },
    /// A floating rectangle is non-finite or too small.
    InvalidRect {
        /// Panel id.
        panel: String,
    },
    /// A floating panel has no rectangle.
    FloatingPanelNeedsRect {
        /// Panel id.
        id: String,
    },
    /// The viewport panes do not fill the viewport area.
    InvalidPanes {
        /// What is wrong.
        why: &'static str,
    },
    /// The document could not be serialized.
    Serialize {
        /// Serializer detail.
        detail: String,
    },
}

impl fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson { detail } => {
                write!(f, "the workspace file is not valid JSON: {detail}")
            }
            Self::NotAnObject => write!(f, "the workspace file must contain one JSON object"),
            Self::MissingField { field } => write!(f, "the workspace file is missing `{field}`"),
            Self::WrongType { field, expected } => write!(f, "`{field}` must be {expected}"),
            Self::UnknownField { field } => {
                write!(f, "`{field}` is not a workspace field in version {WORKSPACE_VERSION}")
            }
            Self::InvalidValue { field, value } => write!(f, "`{value}` is not a valid `{field}`"),
            Self::UnsupportedVersion { found } => write!(
                f,
                "workspace version {found} is not supported (this build reads version {WORKSPACE_VERSION})"
            ),
            Self::TooManyPanels => write!(f, "the workspace has more than {MAX_PANELS} panels"),
            Self::TooManyToolbars => write!(f, "the workspace has more than {MAX_TOOLBARS} toolbars"),
            Self::InvalidPanes { why } => write!(f, "the viewport panes are not valid: {why}"),
            Self::InvalidName => write!(f, "the workspace name is empty or malformed"),
            Self::InvalidPanelId { id } => write!(f, "`{id}` is not a valid panel id"),
            Self::DuplicatePanel { id } => write!(f, "panel `{id}` appears more than once"),
            Self::DuplicateToolbar { id } => write!(f, "toolbar `{id}` appears more than once"),
            Self::OrderConflict {
                dock,
                tab_group,
                order,
            } => write!(
                f,
                "two entries share dock `{}`, tab group {tab_group}, order {order}",
                dock.id()
            ),
            Self::ToolbarOrderConflict { tab, order } => {
                write!(f, "two toolbars share tab `{tab}` at order {order}")
            }
            Self::InvalidRect { panel } => {
                write!(f, "panel `{panel}` has a non-finite or too-small rectangle")
            }
            Self::FloatingPanelNeedsRect { id } => {
                write!(f, "floating panel `{id}` has no rectangle")
            }
            Self::Serialize { detail } => write!(f, "the workspace could not be written: {detail}"),
        }
    }
}

impl std::error::Error for WorkspaceError {}
