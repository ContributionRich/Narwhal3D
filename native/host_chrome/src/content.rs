//! Menus and toolbars from ui_core's content owner (`content.rs` + `content_data`).
//!
//! ui_core keeps its content module private and publishes it through the stable
//! `narwhal_ui_content_read` entry point (content ABI 1). This crate links ui_core as an
//! rlib and calls that entry point directly, so menu expansion (core menus, service
//! groups, toolbar-derived groups, the "(Not implemented)" suffix) has exactly ONE
//! source; nothing here re-derives a menu.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

extern "C" {
    fn narwhal_ui_content_abi() -> u32;
    fn narwhal_ui_content_read(
        op: u32,
        input: *const u8,
        input_len: usize,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> u32;
}

/// The content ABI this crate was written against.
pub const CONTENT_ABI: u32 = 1;
const OP_RESOURCE: u32 = 0;
const OP_EXPANDED_MENUS: u32 = 2;

fn read(op: u32, args: &Value) -> Result<Value, String> {
    // SAFETY: the entry point is ui_core's own; pointers are valid for their lengths and
    // the input/output/required buffers never alias.
    unsafe {
        if narwhal_ui_content_abi() != CONTENT_ABI {
            return Err("ui_core content ABI changed".into());
        }
        let input = serde_json::to_vec(args).map_err(|e| e.to_string())?;
        let mut required = 0usize;
        let status = narwhal_ui_content_read(
            op,
            input.as_ptr(),
            input.len(),
            std::ptr::null_mut(),
            0,
            &mut required,
        );
        if status != 0 {
            return Err(format!("content op {op}: status {status}"));
        }
        let mut out = vec![0u8; required];
        let status = narwhal_ui_content_read(
            op,
            input.as_ptr(),
            input.len(),
            out.as_mut_ptr(),
            out.len(),
            &mut required,
        );
        if status != 0 {
            return Err(format!("content op {op}: status {status}"));
        }
        let tagged: Value = serde_json::from_slice(&out[..required]).map_err(|e| e.to_string())?;
        Ok(plain(&tagged))
    }
}

/// Strip the content encoding's `{"t": "tuple"|"list"|"dict"|..., "v": ...}` tags.
fn plain(v: &Value) -> Value {
    match v {
        Value::Object(o) if o.contains_key("t") && o.contains_key("v") => {
            let items = o["v"].as_array().cloned().unwrap_or_default();
            if o["t"] == "dict" {
                let mut map = serde_json::Map::new();
                for pair in items {
                    let key = match &pair[0] {
                        Value::String(s) => s.clone(),
                        other => plain(other).to_string(),
                    };
                    map.insert(key, plain(&pair[1]));
                }
                Value::Object(map)
            } else {
                Value::Array(items.iter().map(plain).collect())
            }
        }
        Value::Array(a) => Value::Array(a.iter().map(plain).collect()),
        other => other.clone(),
    }
}

/// One dropdown row.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuRow {
    Item {
        label: String,
        command: Option<String>,
        enabled: bool,
    },
    Separator,
    Submenu {
        label: String,
        rows: Vec<MenuRow>,
        enabled: bool,
    },
}

impl MenuRow {
    pub fn label(&self) -> &str {
        match self {
            MenuRow::Item { label, .. } | MenuRow::Submenu { label, .. } => label,
            MenuRow::Separator => "",
        }
    }
    pub fn enabled(&self) -> bool {
        match self {
            MenuRow::Item { enabled, .. } | MenuRow::Submenu { enabled, .. } => *enabled,
            MenuRow::Separator => false,
        }
    }
}

/// Command keys that are not commands (`menubar_resource_data.SPECIAL_COMMANDS`).
const SPECIAL_PREFIX: &str = "__";

fn rows_from(v: &Value, registered: &BTreeSet<String>) -> Vec<MenuRow> {
    let mut out = Vec::new();
    for row in v.as_array().into_iter().flatten() {
        let kind = row[0].as_str().unwrap_or("");
        let label = crate::content::plain_label(row[1].as_str().unwrap_or(""));
        match kind {
            // collapse_separators: no leading or repeated separators.
            "sep" if !matches!(out.last(), None | Some(MenuRow::Separator)) => {
                out.push(MenuRow::Separator);
            }
            "item" => {
                let command = row[3].as_str().map(str::to_owned);
                let enabled = command
                    .as_deref()
                    .is_some_and(|c| !c.starts_with(SPECIAL_PREFIX) && registered.contains(c));
                out.push(MenuRow::Item {
                    label,
                    command,
                    enabled,
                });
            }
            "popup" => {
                let rows = rows_from(&row[3], registered);
                // MEASURED ui.py `_draw_menu_items`: a popup row is `layout.menu`, never
                // greyed, even when every row inside it is unbuilt (Edit > Visibility
                // Commands, Help > Learning and Reference open to grey rows).
                let enabled = true;
                out.push(MenuRow::Submenu {
                    label,
                    rows,
                    enabled,
                });
            }
            _ => {}
        }
    }
    while matches!(out.last(), Some(MenuRow::Separator)) {
        out.pop();
    }
    out
}

/// `menubar.plain_label`: drop `&` mnemonics, keep a doubled `&&` as `&`.
pub fn plain_label(label: &str) -> String {
    let mut out = String::new();
    let mut it = label.chars().peekable();
    while let Some(c) = it.next() {
        if c == '&' {
            if it.peek() == Some(&'&') {
                it.next();
                out.push('&');
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Keys today runs only as toolbar actions (ui.py `TOOLBAR_UI_ACTIONS`, not in
/// `COMMANDS`), so its menus do not register them: Tools > "Preferences, Extensions, and
/// Scripting" (command `options`) stays greyed (MEASURED parity pair, Tools menu).
pub const MENU_UNREGISTERED: [&str; 1] = ["options"];

/// The expanded menu bar for a command registry: `(title, rows)` left to right.
pub fn menus(registered: &BTreeSet<String>) -> Result<Vec<(String, Vec<MenuRow>)>, String> {
    let registered: BTreeSet<String> = registered
        .iter()
        .filter(|k| !MENU_UNREGISTERED.contains(&k.as_str()))
        .cloned()
        .collect();
    let registered = &registered;
    let keys: Vec<&String> = registered.iter().collect();
    let v = read(OP_EXPANDED_MENUS, &json!({ "registered": keys }))?;
    let mut out: Vec<(String, Vec<MenuRow>)> = v
        .as_array()
        .ok_or("menus: not a list")?
        .iter()
        .map(|pair| {
            (
                plain_label(pair[0].as_str().unwrap_or("")),
                rows_from(&pair[1], registered),
            )
        })
        .collect();
    // OURS: the Sketch session's commands (the Sketch tab's ribbon keys) also
    // live on the menubar, so every registered sketch key is menu-reachable.
    // Rows are enabled exactly when the key is registered, like ui_core's.
    let item = |label: &str, command: &str| MenuRow::Item {
        label: label.to_string(),
        command: Some(command.to_string()),
        enabled: registered.contains(command),
    };
    let sep = MenuRow::Separator;
    out.push((
        "Sketch".to_string(),
        vec![
            item("Create Sketch", "sketch"),
            sep.clone(),
            item("XY Plane", "sketchxy"),
            item("XZ Plane", "sketchxz"),
            item("YZ Plane", "sketchyz"),
            item("Face / Plane", "sketchplane"),
            item("Face", "sketchface"),
            sep.clone(),
            item("Line", "sketchline"),
            item("Point", "sketchpoint"),
            item("Rectangle", "sketchrectangle"),
            item("Circle", "sketchcircle"),
            item("Arc", "sketcharc"),
            item("Ellipse", "sketchellipse"),
            item("Polygon", "sketchpolygon"),
            item("Slot", "sketchslot"),
            item("Spline", "sketchspline"),
            sep.clone(),
            item("Dimension", "sketchdimension"),
            item("Drag", "sketchdrag"),
            item("Measure", "sketchmeasure"),
            item("Fillet", "sketchfillet"),
            item("Trim", "sketchtrim"),
            item("Offset", "sketchoffset"),
            sep.clone(),
            item("Coincident", "sketchcoincident"),
            item("Tangent", "sketchtangent"),
            item("Equal", "sketchequal"),
            item("Parallel", "sketchparallel"),
            item("Perpendicular", "sketchperpendicular"),
            item("Horizontal / Vertical", "sketchhorizvert"),
            item("Fix / Unfix", "sketchfix"),
            sep.clone(),
            item("AutoConstrain", "sketchautoconstrain"),
            item("Filter", "sketchfilter"),
            item("DXF", "sketchdxf"),
            sep.clone(),
            item("Finish Sketch", "sketchfinish"),
            item("Cancel Sketch", "sketchcancel"),
        ],
    ));
    Ok(out)
}

/// One toolbar button (`toolbar_data` record), as today's app presents it
/// (`toolbars.Button`): approved art applied, its macros and flyout preset attached.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Button {
    pub text: String,
    pub tooltip: String,
    pub command: Option<String>,
    pub right_command: Option<String>,
    /// The alternate (right-click) action's description.
    pub right_tooltip: String,
    pub icon: Option<String>,
    pub link: Option<String>,
    /// Command-line answers a flyout row gives after its command (`Circle: 3 points`).
    pub preset: Vec<String>,
    /// The authored left / right macros (`toolbar_macro_data.MACROS`).
    pub macros: (Option<String>, Option<String>),
    /// False when the record is authored but not routed (`available: False`).
    pub available: bool,
}

impl Button {
    /// `toolbars.Button.is_separator`.
    pub fn is_separator(&self) -> bool {
        self.text.is_empty()
            && self.tooltip.is_empty()
            && self.command.is_none()
            && self.right_command.is_none()
            && self.icon.is_none()
            && self.link.is_none()
    }
    /// `toolbars.button_key`-style identity text: a non-empty label for fallbacks.
    pub fn label(&self) -> &str {
        if !self.text.is_empty() {
            &self.text
        } else if !self.tooltip.is_empty() {
            &self.tooltip
        } else {
            self.command.as_deref().unwrap_or("?")
        }
    }
}

/// MEASURED ICON_MAPPING.csv (v4.4 delivery), ported from `ui_icon_data.TOOL_ICONS`:
/// (category, visible slot) -> (authored label, authored PNG, approved PNG).
const TOOL_ICONS: &[(&str, usize, &str, &str, &str)] = &[
    (
        "Standard",
        20,
        "Group",
        "narwhal-group.png",
        "generated-group.png",
    ),
    (
        "Standard",
        21,
        "Ungroup",
        "narwhal-group.png",
        "generated-ungroup.png",
    ),
    (
        "Standard",
        26,
        "Copy",
        "narwhal-copy.png",
        "generated-copy.png",
    ),
    (
        "CPlanes",
        0,
        "Set CPlane origin",
        "narwhal-cplane.png",
        "generated-set-cplane-origin.png",
    ),
    (
        "CPlanes",
        1,
        "Set CPlane elevation",
        "narwhal-cplane.png",
        "generated-set-cplane-elevation.png",
    ),
    (
        "CPlanes",
        2,
        "Set CPlane to object",
        "narwhal-cplane.png",
        "generated-set-cplane-to-object.png",
    ),
    (
        "CPlanes",
        3,
        "Set CPlane to surface",
        "narwhal-cplane.png",
        "generated-set-cplane-to-surface.png",
    ),
    (
        "CPlanes",
        4,
        "Set CPlane perpendicular to curve",
        "narwhal-cplane.png",
        "generated-set-cplane-perpendicular-to-curve.png",
    ),
    (
        "CPlanes",
        5,
        "Rotate CPlane",
        "narwhal-cplane.png",
        "generated-rotate-cplane.png",
    ),
    (
        "CPlanes",
        6,
        "Set CPlane:vertical",
        "narwhal-cplane.png",
        "generated-set-cplane-vertical.png",
    ),
    (
        "CPlanes",
        7,
        "Set CPlane by 3 points",
        "narwhal-cplane.png",
        "generated-set-cplane-by-3-points.png",
    ),
    (
        "CPlanes",
        8,
        "Set CPlane by X-axis",
        "narwhal-cplane.png",
        "generated-set-cplane-by-x-axis.png",
    ),
    (
        "CPlanes",
        9,
        "Set CPlane by Z-axis",
        "narwhal-cplane.png",
        "generated-set-cplane-by-z-axis.png",
    ),
    (
        "CPlanes",
        10,
        "Previous CPlane",
        "narwhal-cplane.png",
        "generated-previous-cplane.png",
    ),
    (
        "CPlanes",
        16,
        "Set CPlane to view",
        "narwhal-cplane.png",
        "generated-set-cplane-to-view.png",
    ),
    (
        "CPlanes",
        17,
        "Set CPlane World Top",
        "narwhal-cplane.png",
        "generated-set-cplane-world-top.png",
    ),
    (
        "CPlanes",
        18,
        "Set CPlane World Bottom",
        "narwhal-cplane.png",
        "generated-set-cplane-world-bottom.png",
    ),
    (
        "CPlanes",
        19,
        "Set CPlane World Front",
        "narwhal-cplane.png",
        "generated-set-cplane-world-front.png",
    ),
    (
        "CPlanes",
        20,
        "Set CPlane World Back",
        "narwhal-cplane.png",
        "generated-set-cplane-world-back.png",
    ),
    (
        "CPlanes",
        21,
        "Set CPlane World Right",
        "narwhal-cplane.png",
        "generated-set-cplane-world-right.png",
    ),
    (
        "CPlanes",
        22,
        "Set CPlane World Left",
        "narwhal-cplane.png",
        "generated-set-cplane-world-left.png",
    ),
    (
        "Set View",
        2,
        "Zoom dynamic    Ctrl+RMB",
        "narwhal-zoom.png",
        "generated-zoom-dynamic-ctrl-rmb.png",
    ),
    (
        "Set View",
        3,
        "Zoom extents",
        "narwhal-zoom.png",
        "generated-zoom-extents.png",
    ),
    (
        "Set View",
        4,
        "Zoom window",
        "narwhal-zoom.png",
        "generated-zoom-window.png",
    ),
    (
        "Set View",
        5,
        "Zoom selected",
        "narwhal-zoom.png",
        "generated-zoom-selected.png",
    ),
    (
        "Set View",
        9,
        "Top view",
        "narwhal-setview_top.png",
        "generated-top-view.png",
    ),
    (
        "Set View",
        10,
        "Bottom view",
        "narwhal-setview_top.png",
        "generated-bottom-view.png",
    ),
    (
        "Set View",
        11,
        "Front view",
        "narwhal-setview_top.png",
        "generated-front-view.png",
    ),
    (
        "Set View",
        12,
        "Right view",
        "narwhal-setview_top.png",
        "generated-right-view.png",
    ),
    (
        "Set View",
        13,
        "Left view",
        "narwhal-setview_top.png",
        "generated-left-view.png",
    ),
    (
        "Set View",
        14,
        "Back view",
        "narwhal-setview_top.png",
        "generated-back-view.png",
    ),
    (
        "Set View",
        15,
        "Perspective view",
        "narwhal-setview_top.png",
        "generated-perspective-view.png",
    ),
    (
        "Set View",
        24,
        "Plan view of CPlane",
        "narwhal-setview_top.png",
        "generated-plan-view-of-cplane.png",
    ),
    (
        "Set View",
        27,
        "Bottom view of CPlane",
        "narwhal-setview_top.png",
        "generated-bottom-view-of-cplane.png",
    ),
    (
        "Set View",
        28,
        "Top view of CPlane",
        "narwhal-setview_top.png",
        "generated-top-view-of-cplane.png",
    ),
    (
        "Set View",
        29,
        "Front view of CPlane",
        "narwhal-setview_top.png",
        "generated-front-view-of-cplane.png",
    ),
    (
        "Set View",
        30,
        "Back view of CPlane",
        "narwhal-setview_top.png",
        "generated-back-view-of-cplane.png",
    ),
    (
        "Set View",
        31,
        "Right view of CPlane",
        "narwhal-setview_top.png",
        "generated-right-view-of-cplane.png",
    ),
    (
        "Set View",
        32,
        "Left view of CPlane",
        "narwhal-setview_top.png",
        "generated-left-view-of-cplane.png",
    ),
    (
        "Display",
        2,
        "Shade",
        "narwhal-shade.png",
        "generated-shade.png",
    ),
    (
        "Display",
        15,
        "Toggle shade selected mode",
        "narwhal-shade.png",
        "generated-toggle-shade-selected-mode.png",
    ),
    (
        "Display",
        18,
        "Add Clipping plane",
        "narwhal-clippingplane.png",
        "generated-add-clipping-plane.png",
    ),
    (
        "Display",
        19,
        "Disable clipping plane",
        "narwhal-clippingplane.png",
        "generated-disable-clipping-plane.png",
    ),
    (
        "Viewport Layout",
        13,
        "New layout: 1 detail",
        "narwhal-layout.png",
        "generated-new-layout-4-details.png",
    ),
    (
        "Visibility",
        0,
        "Hide",
        "narwhal-hide.png",
        "generated-hide.png",
    ),
    (
        "Visibility",
        1,
        "Show",
        "narwhal-hide.png",
        "generated-show.png",
    ),
    (
        "Visibility",
        2,
        "Show selected objects",
        "narwhal-hide.png",
        "generated-show-selected-objects.png",
    ),
    (
        "Visibility",
        3,
        "Invert Hide",
        "narwhal-isolate.png",
        "generated-invert-hide.png",
    ),
    (
        "Visibility",
        4,
        "Swap hidden and visible objects",
        "narwhal-hide.png",
        "generated-swap-hidden-and-visible-objects.png",
    ),
    (
        "Visibility",
        6,
        "Show selected objects in active detail",
        "narwhal-detail_add.png",
        "generated-show-selected-objects-in-active-detail.png",
    ),
    (
        "Visibility",
        7,
        "Show layers in detail",
        "narwhal-detail_add.png",
        "generated-show-layers-in-detail.png",
    ),
    (
        "Visibility",
        8,
        "Lock",
        "narwhal-lock.png",
        "generated-lock.png",
    ),
    (
        "Visibility",
        9,
        "Unlock",
        "narwhal-lock.png",
        "generated-unlock.png",
    ),
    (
        "Visibility",
        10,
        "Unlock selected objects",
        "narwhal-lock.png",
        "generated-unlock-selected-objects.png",
    ),
    (
        "Visibility",
        11,
        "Invert Lock",
        "narwhal-isolate.png",
        "generated-invert-lock.png",
    ),
    (
        "Visibility",
        12,
        "Swap locked and unlocked objects",
        "narwhal-lock.png",
        "generated-swap-locked-and-unlocked-objects.png",
    ),
    (
        "Visibility",
        14,
        "Hide control points",
        "narwhal-hide.png",
        "generated-hide-control-points.png",
    ),
    (
        "Visibility",
        15,
        "Add Clipping plane",
        "narwhal-clippingplane.png",
        "generated-add-clipping-plane.png",
    ),
    (
        "Visibility",
        16,
        "Disable clipping plane",
        "narwhal-clippingplane.png",
        "generated-disable-clipping-plane.png",
    ),
    (
        "Transform",
        1,
        "Move vertical",
        "narwhal-move.png",
        "generated-move-vertical.png",
    ),
    (
        "Transform",
        28,
        "Move X+",
        "narwhal-move.png",
        "generated-move-x.png",
    ),
    (
        "Solid Tools",
        10,
        "Edit FilletEdge",
        "narwhal-filletedge.png",
        "generated-edit-filletedge.png",
    ),
    (
        "Solid Tools",
        11,
        "Variable radius fillet",
        "narwhal-filletedge.png",
        "generated-variable-radius-fillet.png",
    ),
    (
        "Solid Tools",
        14,
        "Move face",
        "narwhal-moveface.png",
        "generated-move-face.png",
    ),
    (
        "Solid Tools",
        15,
        "Move face to a boundary",
        "narwhal-moveface.png",
        "generated-move-face-to-a-boundary.png",
    ),
    (
        "Solid Tools",
        16,
        "Extrude face",
        "narwhal-extrudesrf.png",
        "generated-extrude-face.png",
    ),
    (
        "Solid Tools",
        17,
        "Extrude face to a boundary",
        "narwhal-extrudesrf.png",
        "generated-extrude-face-to-a-boundary.png",
    ),
    (
        "Render",
        0,
        "Render",
        "narwhal-render.png",
        "generated-render.png",
    ),
    (
        "Render",
        1,
        "Render preview",
        "narwhal-render.png",
        "generated-render-preview.png",
    ),
    (
        "Render",
        34,
        "Preview animation",
        "narwhal-setturntableanimation.png",
        "generated-preview-animation.png",
    ),
    (
        "Render",
        35,
        "Record animation",
        "narwhal-setturntableanimation.png",
        "generated-record-animation.png",
    ),
    (
        "Drafting",
        0,
        "New layout: 4 details",
        "narwhal-layout.png",
        "generated-new-layout-4-details.png",
    ),
    (
        "Drafting",
        1,
        "New layout",
        "narwhal-layout.png",
        "generated-new-layout.png",
    ),
    (
        "Drafting",
        3,
        "Layout properties",
        "narwhal-layout.png",
        "generated-layout-properties.png",
    ),
    (
        "Drafting",
        5,
        "Linear dimension",
        "narwhal-dim.png",
        "generated-linear-dimension.png",
    ),
    (
        "Drafting",
        6,
        "Horizontal dimension",
        "narwhal-dim.png",
        "generated-horizontal-dimension.png",
    ),
    (
        "Drafting",
        7,
        "Vertical dimension",
        "narwhal-dim.png",
        "generated-vertical-dimension.png",
    ),
    (
        "Drafting",
        19,
        "Hatch",
        "narwhal-hatch.png",
        "generated-hatch.png",
    ),
    (
        "Drafting",
        20,
        "Hatch Base",
        "narwhal-hatch.png",
        "generated-hatch-base.png",
    ),
    (
        "Drafting",
        21,
        "Hatch scaling",
        "narwhal-hatch.png",
        "generated-hatch-scaling.png",
    ),
];

/// `ui_icon_data.presentation`: approved `(text, icon)` only for an unchanged authored
/// slot (both the label and the PNG must still match).
pub fn presentation(category: &str, index: usize, b: &Button) -> Option<(String, String)> {
    let &(_, _, text, icon, approved) = TOOL_ICONS
        .iter()
        .find(|(c, i, ..)| *c == category && *i == index)?;
    if b.text != text || b.icon.as_deref() != Some(icon) {
        return None;
    }
    Some((text.into(), approved.into()))
}

fn present(category: Option<&str>, buttons: &mut [Button]) {
    let Some(category) = category else { return };
    let mut index = 0;
    for b in buttons.iter_mut().filter(|b| !b.is_separator()) {
        if let Some((text, icon)) = presentation(category, index, b) {
            b.text = text;
            b.icon = Some(icon);
        }
        index += 1;
    }
}

fn macro_key(b: &Button) -> String {
    json!([b.text, b.command, b.right_command]).to_string()
}

fn buttons_from(v: &Value, macros: &Value) -> Vec<Button> {
    let s = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    v.as_array()
        .into_iter()
        .flatten()
        .map(|b| {
            let mut button = Button {
                text: s(&b["text"]).unwrap_or_default(),
                tooltip: s(&b["tooltip"]).unwrap_or_default(),
                command: s(&b["command"]),
                right_command: s(&b["right_command"]),
                right_tooltip: s(&b["right_tooltip"]).unwrap_or_default(),
                icon: s(&b["icon"]),
                link: s(&b["link"]),
                preset: b["preset"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect(),
                macros: (None, None),
                available: b["available"].as_bool().unwrap_or(true),
            };
            let m = &macros[macro_key(&button)];
            button.macros = (s(&m[0]), s(&m[1]));
            button
        })
        .collect()
}

/// Everything the toolbars need, read once from ui_core's content owner.
#[derive(Clone, Debug, Default)]
pub struct Toolbars {
    /// Categories in display order. "Standard" holds today's favorites (`SIDEBAR`,
    /// `toolbars.context_buttons("Standard")`), not the authored Standard category.
    pub tabs: Vec<(String, Vec<Button>)>,
    /// Linked flyout toolbars by name, drawable actions only, in authored order.
    pub flyouts: BTreeMap<String, Vec<Button>>,
}

/// `toolbars.sidebar_flyout_rows` presets: the Circle flyout routes its five modes
/// through `circle`; its other rows are authored but not routed.
const CIRCLE_PRESETS: &[(&str, &[&str])] = &[
    ("Circle: center, radius", &[]),
    ("Circle: diameter", &["Radius/Diameter=Diameter"]),
    ("Circle: 3 points", &["3Point"]),
    ("Circle: tangent, tangent, radius", &["Tangent"]),
    ("Circle tangent to 3 curves", &["Tangent"]),
];

/// The Sketch tab's rows, in the grouped order of the reference sketch
/// palette: Create, Modify, Constraints, Inspect, Insert, Select, Finish.
/// Icons reuse existing approved art files (the icon set is work in
/// progress). Every row runs a `Sketch<Tool>` host command: outside a
/// sketch it opens the modal Sketch session on that tool (reopening the
/// stored definition when a finished sketch is selected); inside one it
/// feeds the tool into the live session (the host's sketch dispatch).
fn sketch_group_buttons() -> Vec<(&'static str, Vec<Button>)> {
    let b = |text: &str, tooltip: &str, command: &str, icon: &str| Button {
        text: text.to_owned(),
        tooltip: tooltip.to_owned(),
        command: Some(command.to_owned()),
        right_command: None,
        right_tooltip: String::new(),
        icon: Some(icon.to_owned()),
        link: None,
        preset: Vec::new(),
        macros: (None, None),
        available: true,
    };
    vec![
        (
            "Plane",
            vec![
                b(
                    "XY Plane",
                    "Sketch on the world XY plane (MitCad datum)",
                    "sketchxy",
                    "narwhal-plane.png",
                ),
                b(
                    "XZ Plane",
                    "Sketch on the world XZ plane (MitCad datum)",
                    "sketchxz",
                    "narwhal-plane_vertical.png",
                ),
                b(
                    "YZ Plane",
                    "Sketch on the world YZ plane (MitCad datum)",
                    "sketchyz",
                    "narwhal-plane.png",
                ),
                b(
                    "Face/Plane",
                    "Sketch on a picked planar face or made plane (1/2/3 keys for XY/XZ/YZ)",
                    "sketchplane",
                    "narwhal-plane_3pt.png",
                ),
            ],
        ),
        (
            "Create",
            vec![
                b(
                    "Line",
                    "Sketch line in the active CPlane",
                    "sketchline",
                    "narwhal-line.png",
                ),
                b(
                    "Point",
                    "Sketch point in the active CPlane",
                    "sketchpoint",
                    "narwhal-point.png",
                ),
                b(
                    "Rectangle",
                    "Sketch rectangle, corner to corner",
                    "sketchrectangle",
                    "narwhal-rectangle_corner.png",
                ),
                b(
                    "Circle",
                    "Sketch circle: center, radius",
                    "sketchcircle",
                    "narwhal-circle.png",
                ),
                b(
                    "Arc",
                    "Sketch arc: center, start, end",
                    "sketcharc",
                    "narwhal-arc.png",
                ),
                b(
                    "Ellipse",
                    "Sketch ellipse: center, major end, minor end",
                    "sketchellipse",
                    "narwhal-ellipse.png",
                ),
                b(
                    "Polygon",
                    "Sketch polygon on a construction circle",
                    "sketchpolygon",
                    "narwhal-polygon.png",
                ),
                b(
                    "Slot",
                    "Sketch slot: two centers and a radius",
                    "sketchslot",
                    "narwhal-ellipse.png",
                ),
                b(
                    "Spline",
                    "Sketch spline through fit points (Enter to finish)",
                    "sketchspline",
                    "narwhal-curve.png",
                ),
                b(
                    "Dimension",
                    "Sketch dimension: a driving value moves the geometry",
                    "sketchdimension",
                    "narwhal-dim.png",
                ),
            ],
        ),
        (
            "Modify",
            vec![
                b(
                    "Fillet",
                    "Fillet two sketch lines",
                    "sketchfillet",
                    "narwhal-fillet.png",
                ),
                b(
                    "Trim",
                    "Trim a sketch line by a cutter",
                    "sketchtrim",
                    "narwhal-trim.png",
                ),
                b(
                    "Offset",
                    "Offset a sketch curve",
                    "sketchoffset",
                    "narwhal-offset.png",
                ),
                b(
                    "Drag",
                    "Drag a sketch point with constraints held",
                    "sketchdrag",
                    "narwhal-move.png",
                ),
            ],
        ),
        (
            "Constraints",
            vec![
                b(
                    "Horiz/Vert",
                    "Horizontal or vertical constraint",
                    "sketchhorizvert",
                    "narwhal-dim_horizontal.png",
                ),
                b(
                    "Coincident",
                    "Coincident constraint between two points",
                    "sketchcoincident",
                    "narwhal-join.png",
                ),
                b(
                    "Tangent",
                    "Tangent constraint between two curves",
                    "sketchtangent",
                    "narwhal-arc_tan.png",
                ),
                b(
                    "Equal",
                    "Equal length or radius constraint",
                    "sketchequal",
                    "narwhal-dimcurvelength.png",
                ),
                b(
                    "Parallel",
                    "Parallel constraint between two lines",
                    "sketchparallel",
                    "narwhal-move.png",
                ),
                b(
                    "Perpendicular",
                    "Perpendicular constraint between two curves",
                    "sketchperpendicular",
                    "narwhal-dimangle.png",
                ),
                b(
                    "Fix/Unfix",
                    "Fix or unfix a point",
                    "sketchfix",
                    "narwhal-lock.png",
                ),
                b(
                    "AutoConstrain",
                    "Infer coincident, horizontal/vertical and equal constraints",
                    "sketchautoconstrain",
                    "narwhal-check.png",
                ),
            ],
        ),
        (
            "Inspect",
            vec![b(
                "Measure",
                "Measure distance in the sketch",
                "sketchmeasure",
                "narwhal-distance.png",
            )],
        ),
        (
            "Insert",
            vec![b(
                "DXF",
                "Insert a DXF underlay",
                "sketchdxf",
                "narwhal-open.png",
            )],
        ),
        (
            "Select",
            vec![b(
                "Filter",
                "Cycle the sketch pick filter (all/points/lines/curves)",
                "sketchfilter",
                "narwhal-selall.png",
            )],
        ),
        (
            "Finish Sketch",
            vec![
                b(
                    "Finish",
                    "Finish the sketch: keep the solved curves",
                    "sketchfinish",
                    "narwhal-check.png",
                ),
                b(
                    "Cancel",
                    "Cancel sketch editing",
                    "sketchcancel",
                    "narwhal-cancel.png",
                ),
            ],
        ),
    ]
}

fn sketch_buttons() -> Vec<Button> {
    sketch_group_buttons()
        .into_iter()
        .flat_map(|(_, buttons)| buttons)
        .collect()
}

/// The Sketch tab's buttons grouped as MitCad's ribbon groups them, for the
/// chrome's sketch ribbon (the flat tab list is the same buttons in order).
pub fn sketch_groups() -> Vec<(String, Vec<Button>)> {
    sketch_group_buttons()
        .into_iter()
        .map(|(name, buttons)| (name.to_string(), buttons))
        .collect()
}

/// Loads the toolbars as today's app shows them.
pub fn toolbars() -> Result<Toolbars, String> {
    let data = read(OP_RESOURCE, &json!({ "name": "toolbar_data" }))?;
    let macros = read(OP_RESOURCE, &json!({ "name": "toolbar_macro_data" }))?;
    let macros = &macros["MACROS"];
    let fly_icons = read(OP_RESOURCE, &json!({ "name": "flyout_icon_data" }))?;
    let fly_icons = &fly_icons["FLYOUT_SOURCES"];
    let sidebar = buttons_from(&data["SIDEBAR"]["buttons"], macros);
    if sidebar.is_empty() {
        return Err("toolbar_data.SIDEBAR missing".into());
    }
    let mut tabs = Vec::new();
    for tab in data["TABS"].as_array().ok_or("toolbar_data.TABS missing")? {
        let name = tab["name"].as_str().unwrap_or("").to_owned();
        let mut buttons = if name == "Standard" {
            let mut b = sidebar.clone();
            present(Some("Standard"), &mut b);
            b
        } else {
            let mut b = buttons_from(&tab["buttons"], macros);
            present(Some(&name), &mut b);
            b
        };
        buttons.retain(|b| !b.is_separator());
        tabs.push((name, buttons));
    }
    // OURS: the Sketch tab beside Curve Tools (not a measured reference-app
    // category). Its rows run `Sketch<Tool>` host commands: the modal
    // sketch session (`sketch_session` over the vendored mitcad-sketch),
    // started or fed by the host's sketch dispatch.
    if let Some(at) = tabs.iter().position(|(n, _)| n == "Curve Tools") {
        tabs.insert(at + 1, ("Sketch".to_owned(), sketch_buttons()));
    }
    let mut flyouts = BTreeMap::new();
    for (name, records) in data["FLYOUTS"]
        .as_object()
        .ok_or("toolbar_data.FLYOUTS missing")?
    {
        let mut buttons = buttons_from(records, macros);
        buttons.retain(|b| !b.is_separator());
        for b in &mut buttons {
            let key = json!([name, b.text]).to_string();
            if let Some(src) = fly_icons[key.as_str()].as_str() {
                b.icon = Some(format!("narwhal-{}", src.replace('+', "plus")));
            }
            if name == "Circle" {
                match CIRCLE_PRESETS.iter().find(|(t, _)| *t == b.text) {
                    Some((_, p)) => b.preset = p.iter().map(|s| s.to_string()).collect(),
                    None => {
                        b.available = false;
                        b.preset.clear();
                    }
                }
            }
        }
        flyouts.insert(name.clone(), buttons);
    }
    Ok(Toolbars { tabs, flyouts })
}

/// Toolbar categories in display order with their buttons (see [`toolbars`]).
pub fn toolbar_tabs() -> Result<Vec<(String, Vec<Button>)>, String> {
    Ok(toolbars()?.tabs)
}

/// `macro.tokenize` (pure_core) -> `toolbar::activation_plan`: the command line a
/// toolbar activation types -- the command, then its preset or macro answers -- and
/// whether the macro continues past a Pause (that part is not replayed).
pub fn activation(b: &Button, right: bool) -> (Vec<String>, bool) {
    let mac = if right { &b.macros.1 } else { &b.macros.0 };
    let steps: Option<Vec<Value>> = mac
        .as_deref()
        .filter(|_| right || b.preset.is_empty())
        .and_then(tokenize_macro);
    narwhal_ui_core::toolbar::activation_plan(
        b.command.as_deref(),
        b.right_command.as_deref(),
        &b.preset,
        steps.as_deref(),
        right,
    )
}

fn tokenize_macro(text: &str) -> Option<Vec<Value>> {
    use narwhal_pure_core::macro_parse::{
        narwhal_pure_core_macro_encode as encode, narwhal_pure_core_macro_size as size,
    };
    // SAFETY: `text` is readable for its length and `out` writable for exactly the
    // size the encoder reports, the export's documented contract.
    unsafe {
        let n = size(text.as_ptr(), text.len(), 0);
        if n < 0 {
            return None;
        }
        let mut out = vec![0u8; n as usize];
        if encode(text.as_ptr(), text.len(), 0, out.as_mut_ptr(), out.len()) != 0 {
            return None;
        }
        serde_json::from_slice(&out).ok()
    }
}
