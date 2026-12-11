//! Status bar pane model, text formatting, layout, and click-decision logic (#370).
//!
//! Pure Rust authority for the fifteen status bar cells (14 canonical reference
//! panes plus Absolute Tolerance): pane metadata, fixed-width and compact
//! coordinate formatting, cell layout sizing, layer name resolution, left/right
//! click and context menu decisions, and unit/tolerance option validation.

use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

/// Characters reserved for each coordinate number, including sign.
pub const COORD_FIELD_WIDTH: usize = 10;

/// Default Blender `ui_units_x` multiplier per character for non-coordinate cells.
pub const STATUSBAR_UNITS_PER_CHAR: f64 = 0.42;

/// Canonical alignment names for alignment panes (Gumball, Auto CPlane).
pub const ALIGNMENTS: [&str; 4] = ["CPlane", "Object", "World", "View"];

/// Document unit options offered by the status bar Units selector.
pub const STATUS_UNIT_OPTIONS: [&str; 6] = [
    "Microns",
    "Millimeters",
    "Centimeters",
    "Meters",
    "Inches",
    "Feet",
];

/// Preset tolerance values offered by the status bar Absolute Tolerance selector.
pub const STATUS_TOLERANCES: [f64; 5] = [0.0001, 0.001, 0.01, 0.1, 1.0];

/// Panes whose underlying mode is not implemented yet.
pub const STATUSBAR_UNIMPLEMENTED: [&str; 6] = [
    "planar",
    "smarttrack",
    "auto_cplane",
    "record_history",
    "filter",
    "info",
];

/// Pane shape kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneKind {
    Toggle,
    Alignment,
    Readout,
}

impl PaneKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Toggle => "toggle",
            Self::Alignment => "alignment",
            Self::Readout => "readout",
        }
    }
}

/// Static descriptor for one status-bar pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaneSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub kind: PaneKind,
    pub clickable: bool,
    /// `None` means derived from `coordinate_text(0.0, 0.0, 0.0)`.
    width_chars: Option<usize>,
}

/// All fifteen panes in canonical left-to-right order (14 canonical + tolerance).
pub const PANES: [PaneSpec; 15] = [
    PaneSpec {
        id: "cplane",
        label: "CPlane",
        kind: PaneKind::Readout,
        clickable: true,
        width_chars: Some(6),
    },
    PaneSpec {
        id: "coordinates",
        label: "x y z",
        kind: PaneKind::Readout,
        clickable: false,
        width_chars: None,
    },
    PaneSpec {
        id: "units",
        label: "Units",
        kind: PaneKind::Readout,
        clickable: true,
        width_chars: Some(12),
    },
    PaneSpec {
        id: "layer",
        label: "Layer",
        kind: PaneKind::Readout,
        clickable: true,
        width_chars: Some(12),
    },
    PaneSpec {
        id: "grid_snap",
        label: "Grid Snap",
        kind: PaneKind::Toggle,
        clickable: true,
        width_chars: Some(9),
    },
    PaneSpec {
        id: "ortho",
        label: "Ortho",
        kind: PaneKind::Toggle,
        clickable: true,
        width_chars: Some(5),
    },
    PaneSpec {
        id: "planar",
        label: "Planar",
        kind: PaneKind::Toggle,
        clickable: true,
        width_chars: Some(6),
    },
    PaneSpec {
        id: "osnap",
        label: "Osnap",
        kind: PaneKind::Toggle,
        clickable: true,
        width_chars: Some(5),
    },
    PaneSpec {
        id: "smarttrack",
        label: "SmartTrack",
        kind: PaneKind::Toggle,
        clickable: true,
        width_chars: Some(10),
    },
    PaneSpec {
        id: "gumball",
        label: "Gumball",
        kind: PaneKind::Alignment,
        clickable: true,
        width_chars: Some(16),
    },
    PaneSpec {
        id: "auto_cplane",
        label: "Auto CPlane",
        kind: PaneKind::Alignment,
        clickable: true,
        width_chars: Some(20),
    },
    PaneSpec {
        id: "record_history",
        label: "Record History",
        kind: PaneKind::Toggle,
        clickable: true,
        width_chars: Some(14),
    },
    PaneSpec {
        id: "filter",
        label: "Filter",
        kind: PaneKind::Toggle,
        clickable: true,
        width_chars: Some(6),
    },
    PaneSpec {
        id: "info",
        label: "Info",
        kind: PaneKind::Readout,
        clickable: true,
        width_chars: Some(12),
    },
    PaneSpec {
        id: "tolerance",
        label: "Absolute Tolerance",
        kind: PaneKind::Readout,
        clickable: true,
        width_chars: Some(26),
    },
];

/// Look up a pane by id, or return the exact `KeyError` message naming valid ids.
pub fn lookup_pane(pane_id: &str) -> Result<&'static PaneSpec, String> {
    if let Some(p) = PANES.iter().find(|p| p.id == pane_id) {
        return Ok(p);
    }
    let valid = PANES.iter().map(|p| p.id).collect::<Vec<_>>().join(", ");
    Err(format!(
        "unknown status-bar pane '{}'; valid ids: {}",
        pane_id.replace('\'', "\\'"),
        valid
    ))
}

/// Fixed-width padded coordinate readout (`x 25.075     y -12.500    z 0.000     `).
pub fn coordinate_text(x: f64, y: f64, z: f64) -> String {
    let w = COORD_FIELD_WIDTH;
    format!("x {x:<w$.3} y {y:<w$.3} z {z:<w$.3}")
}

/// Idle coordinate readout padded to the same width as `coordinate_text`.
pub fn coordinate_placeholder() -> String {
    let w = COORD_FIELD_WIDTH;
    format!("x {:<w$} y {:<w$} z {:<w$}", "-", "-", "-")
}

/// Compact coordinate string for the pixel-fixed status bar slot.
pub fn compact_coordinates(coords: Option<(f64, f64, f64)>) -> String {
    match coords {
        None => "x -  y -  z -".to_string(),
        Some((x, y, z)) => format!("x {x:.3}  y {y:.3}  z {z:.3}"),
    }
}

/// Width in characters for a pane cell.
pub fn pane_width_chars(pane: &PaneSpec) -> usize {
    pane.width_chars
        .unwrap_or_else(|| coordinate_text(0.0, 0.0, 0.0).len())
}

/// Parse a JSON coordinate value (null, 3-element array, or `{"x","y","z"}` object).
pub fn parse_coords(value: Option<&Value>) -> Result<Option<(f64, f64, f64)>, ()> {
    let Some(v) = value else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    if let Some(arr) = v.as_array() {
        if arr.len() != 3 {
            return Err(());
        }
        let x = arr[0].as_f64().ok_or(())?;
        let y = arr[1].as_f64().ok_or(())?;
        let z = arr[2].as_f64().ok_or(())?;
        return Ok(Some((x, y, z)));
    }
    if let Some(obj) = v.as_object() {
        let x = obj.get("x").and_then(Value::as_f64).ok_or(())?;
        let y = obj.get("y").and_then(Value::as_f64).ok_or(())?;
        let z = obj.get("z").and_then(Value::as_f64).ok_or(())?;
        return Ok(Some((x, y, z)));
    }
    Err(())
}

fn value_as_python_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => {
            if *b {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        Value::Number(n) => n.to_string(),
        Value::Null => "None".to_string(),
        other => other.to_string(),
    }
}

fn value_is_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Render a pane's display text from a state object.
pub fn render_pane(pane: &PaneSpec, state: &Map<String, Value>) -> Result<String, ()> {
    let value = state.get(pane.id);
    match pane.kind {
        PaneKind::Toggle => Ok(pane.label.to_string()),
        PaneKind::Alignment => {
            let align_val = match value {
                Some(Value::Object(obj)) => obj.get("alignment"),
                other => other,
            };
            let alignment = match align_val {
                Some(Value::String(s)) if !s.is_empty() => s.as_str(),
                _ => "CPlane",
            };
            Ok(format!("{} ({alignment})", pane.label))
        }
        PaneKind::Readout => {
            if pane.id == "coordinates" {
                match parse_coords(value)? {
                    None => Ok(coordinate_placeholder()),
                    Some((x, y, z)) => Ok(coordinate_text(x, y, z)),
                }
            } else {
                match value {
                    None | Some(Value::Null) => Ok(pane.label.to_string()),
                    Some(v) => Ok(value_as_python_str(v)),
                }
            }
        }
    }
}

/// Determine whether a pane is lit/active for a state object.
pub fn is_pane_active(pane: &PaneSpec, state: &Map<String, Value>) -> bool {
    let value = state.get(pane.id);
    match pane.kind {
        PaneKind::Toggle => value_is_truthy(value),
        PaneKind::Alignment => match value {
            Some(Value::Object(obj)) => match obj.get("on") {
                None => true,
                Some(on_val) => value_is_truthy(Some(on_val)),
            },
            None | Some(Value::Null) => false,
            Some(_) => true,
        },
        PaneKind::Readout => false,
    }
}

/// Canonical 14-pane reference screenshot state.
pub fn screenshot_state() -> Value {
    json!({
        "cplane": "CPlane",
        "coordinates": null,
        "units": "Millimeters",
        "layer": "Default",
        "grid_snap": false,
        "ortho": false,
        "planar": false,
        "osnap": false,
        "smarttrack": false,
        "gumball": {"on": true, "alignment": "CPlane"},
        "auto_cplane": {"on": true, "alignment": "Object"},
        "record_history": false,
        "filter": false,
        "info": "Memory use",
    })
}

/// Build the static model payload (`op = 0`).
pub fn model_json() -> Value {
    let panes: Vec<Value> = PANES
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "label": p.label,
                "kind": p.kind.as_str(),
                "clickable": p.clickable,
                "width_chars": pane_width_chars(p),
            })
        })
        .collect();
    json!({
        "ok": true,
        "coord_field_width": COORD_FIELD_WIDTH,
        "alignments": ALIGNMENTS,
        "coordinate_placeholder": coordinate_placeholder(),
        "panes": panes,
        "screenshot_state": screenshot_state(),
        "unit_options": STATUS_UNIT_OPTIONS,
        "tolerances": STATUS_TOLERANCES,
        "unimplemented": STATUSBAR_UNIMPLEMENTED,
        "units_per_char": STATUSBAR_UNITS_PER_CHAR,
        "right_click_menus": {
            "gumball": "NARWHAL_MT_gumball",
        },
    })
}

/// Build layout cells for `_draw_narwhal_statusbar` (`op = 3`).
pub fn layout_cells(
    state: &Map<String, Value>,
    coordinate_slot_w: f64,
    units_per_char: f64,
    unimplemented: &BTreeSet<String>,
) -> Result<Vec<Value>, ()> {
    if !coordinate_slot_w.is_finite() || !units_per_char.is_finite() {
        return Err(());
    }
    let mut cells = Vec::with_capacity(PANES.len());
    for pane in &PANES {
        let is_coords = pane.id == "coordinates";
        let base_text = if is_coords {
            compact_coordinates(parse_coords(state.get("coordinates"))?)
        } else {
            render_pane(pane, state)?
        };
        let ui_units_x = if is_coords {
            coordinate_slot_w / 20.0
        } else {
            (pane_width_chars(pane) as f64) * units_per_char
        };
        let active = !unimplemented.contains(pane.id);
        let (widget, menu_name, text, depress) = if pane.id == "units" {
            (
                "menu",
                Some("NARWHAL_MT_status_units"),
                format!("{base_text}  \u{25be}"),
                false,
            )
        } else if pane.id == "tolerance" {
            (
                "menu",
                Some("NARWHAL_MT_status_tolerance"),
                format!("{base_text}  \u{25be}"),
                false,
            )
        } else if pane.clickable {
            ("operator", None, base_text, is_pane_active(pane, state))
        } else {
            ("label", None, base_text, false)
        };
        cells.push(json!({
            "id": pane.id,
            "widget": widget,
            "menu_name": menu_name,
            "text": text,
            "ui_units_x": ui_units_x,
            "active": active,
            "depress": depress,
            "clip": is_coords,
        }));
    }
    Ok(cells)
}

/// Left-click decision (`op = 4`).
pub fn decide_click(
    pane_id: &str,
    osnap_has_session: bool,
    osnap_panel_visible: bool,
    layer_name: Option<&str>,
    unimplemented: &BTreeSet<String>,
) -> Value {
    let pane = match lookup_pane(pane_id) {
        Ok(p) => p,
        Err(msg) => {
            return json!({
                "ok": false,
                "error": "unknown_pane",
                "message": msg,
            });
        }
    };
    if !pane.clickable {
        return json!({
            "ok": true,
            "action": "none",
            "menu_name": null,
            "message": null,
        });
    }
    if unimplemented.contains(pane.id) {
        return json!({
            "ok": true,
            "action": "message",
            "menu_name": null,
            "message": format!("{} is not implemented yet", pane.label),
        });
    }
    match pane.id {
        "units" => json!({
            "ok": true,
            "action": "call_menu",
            "menu_name": "NARWHAL_MT_status_units",
            "message": null,
        }),
        "grid_snap" => json!({
            "ok": true,
            "action": "toggle_grid_snap",
            "menu_name": null,
            "message": null,
        }),
        "tolerance" => json!({
            "ok": true,
            "action": "call_menu",
            "menu_name": "NARWHAL_MT_status_tolerance",
            "message": null,
        }),
        "cplane" => json!({
            "ok": true,
            "action": "toggle_cplane",
            "menu_name": null,
            "message": null,
        }),
        "osnap" => {
            if !osnap_has_session {
                json!({
                    "ok": true,
                    "action": "message",
                    "menu_name": null,
                    "message": "Osnap: no viewport session",
                })
            } else if !osnap_panel_visible {
                json!({
                    "ok": true,
                    "action": "show_osnap_panel",
                    "menu_name": null,
                    "message": "Osnap panel shown",
                })
            } else {
                json!({
                    "ok": true,
                    "action": "toggle_osnap_disabled",
                    "menu_name": null,
                    "message": null,
                })
            }
        }
        "gumball" => json!({
            "ok": true,
            "action": "toggle_gumball",
            "menu_name": null,
            "message": null,
        }),
        "ortho" => json!({
            "ok": true,
            "action": "toggle_ortho",
            "menu_name": null,
            "message": null,
        }),
        "layer" => {
            let current = match layer_name {
                Some(s) if !s.is_empty() => s,
                _ => "none",
            };
            json!({
                "ok": true,
                "action": "message",
                "menu_name": null,
                "message": format!("Current layer: {current} (the layer popup is not implemented yet)"),
            })
        }
        _ => json!({
            "ok": true,
            "action": "message",
            "menu_name": null,
            "message": format!("{}: not implemented yet", pane.label),
        }),
    }
}

/// Right-click decision (`op = 5`).
pub fn decide_right_click(pane_id: &str) -> Value {
    let pane = match lookup_pane(pane_id) {
        Ok(p) => p,
        Err(msg) => {
            return json!({
                "ok": false,
                "error": "unknown_pane",
                "message": msg,
            });
        }
    };
    if !pane.clickable {
        return json!({
            "ok": true,
            "action": "none",
            "menu_name": null,
            "message": null,
        });
    }
    if pane.id == "gumball" {
        return json!({
            "ok": true,
            "action": "call_menu",
            "menu_name": "NARWHAL_MT_gumball",
            "message": null,
        });
    }
    json!({
        "ok": true,
        "action": "message",
        "menu_name": null,
        "message": format!("the {} pane's right-click menu is not implemented yet", pane.label),
    })
}

/// Button context-menu decision (`op = 6`).
pub fn decide_context_menu(pane_id: &str) -> Value {
    if pane_id == "gumball" {
        return json!({
            "ok": true,
            "action": "inline_gumball_menu",
            "label": null,
        });
    }
    let pane = match lookup_pane(pane_id) {
        Ok(p) => p,
        Err(msg) => {
            return json!({
                "ok": false,
                "error": "unknown_pane",
                "message": msg,
            });
        }
    };
    if pane.clickable {
        json!({
            "ok": true,
            "action": "disabled_label",
            "label": format!("{} menu: not implemented yet", pane.label),
        })
    } else {
        json!({
            "ok": true,
            "action": "none",
            "label": null,
        })
    }
}

/// Resolve the layer name displayed by the status bar (`op = 7`).
pub fn resolve_layer_name(
    layer_names: &[String],
    selected_layer_indices: &[i64],
) -> Option<String> {
    if layer_names.is_empty() {
        return None;
    }
    let unique: BTreeSet<i64> = selected_layer_indices.iter().copied().collect();
    if unique.len() == 1 {
        if let Some(&idx) = unique.iter().next() {
            if let Ok(index) = usize::try_from(idx) {
                if let Some(name) = layer_names.get(index) {
                    return Some(name.clone());
                }
            }
        }
    } else if unique.len() > 1 {
        return Some("varies".to_string());
    }
    layer_names.first().cloned()
}

/// Validate a status-bar unit selection (`op = 8`).
pub fn decide_choose_units(
    unit: &str,
    has_active_command: bool,
    current_unit: Option<&str>,
) -> Value {
    if !STATUS_UNIT_OPTIONS.contains(&unit) {
        return json!({
            "ok": true,
            "action": "message",
            "unit": null,
            "message": "Unknown document unit",
        });
    }
    if has_active_command {
        return json!({
            "ok": true,
            "action": "message",
            "unit": null,
            "message": "Finish or cancel the current command before changing document units",
        });
    }
    if current_unit == Some(unit) {
        return json!({
            "ok": true,
            "action": "none",
            "unit": null,
            "message": null,
        });
    }
    json!({
        "ok": true,
        "action": "feed_units",
        "unit": unit,
        "message": null,
    })
}

/// Format a positive finite float matching Python's `f"{val:.{p}g}"`.
pub fn format_g(value: f64, sig_digits: usize) -> String {
    let p = sig_digits.max(1);
    if !value.is_finite() {
        return value.to_string();
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0".to_string()
        } else {
            "0".to_string()
        };
    }
    let neg = value.is_sign_negative();
    let abs = value.abs();
    // Use Rust's exact scientific formatting with p-1 fractional digits to get rounded significant digits.
    let sci = format!("{abs:.prec$e}", prec = p - 1);
    let (mantissa, exp_str) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp_str.parse().unwrap_or(0);
    let mut digits: Vec<u8> = mantissa.bytes().filter(|&b| b != b'.').collect();

    let body = if exp >= -4 && exp < (p as i32) {
        // Fixed-point representation.
        if exp >= 0 {
            let int_len = (exp as usize) + 1;
            while digits.len() < int_len {
                digits.push(b'0');
            }
            let int_part = std::str::from_utf8(&digits[..int_len]).unwrap_or("0");
            let frac_part = std::str::from_utf8(&digits[int_len..])
                .unwrap_or("")
                .trim_end_matches('0');
            if frac_part.is_empty() {
                int_part.to_string()
            } else {
                format!("{int_part}.{frac_part}")
            }
        } else {
            let leading_zeros = (-exp - 1) as usize;
            let trimmed = std::str::from_utf8(&digits)
                .unwrap_or("")
                .trim_end_matches('0');
            if trimmed.is_empty() {
                "0".to_string()
            } else {
                format!("0.{}{trimmed}", "0".repeat(leading_zeros))
            }
        }
    } else {
        // Scientific representation: strip trailing zeros after decimal point, 2+ digit exponent with sign.
        let int_ch = digits[0] as char;
        let frac = std::str::from_utf8(&digits[1..])
            .unwrap_or("")
            .trim_end_matches('0');
        let exp_sign = if exp < 0 { '-' } else { '+' };
        let exp_abs = exp.unsigned_abs();
        if frac.is_empty() {
            format!("{int_ch}e{exp_sign}{exp_abs:02}")
        } else {
            format!("{int_ch}.{frac}e{exp_sign}{exp_abs:02}")
        }
    };

    if neg {
        format!("-{body}")
    } else {
        body
    }
}

/// Validate a status-bar tolerance selection (`op = 9`).
pub fn decide_choose_tolerance(raw: Option<&Value>, has_active_command: bool) -> Value {
    let parsed: Option<f64> = match raw {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    let Some(val) = parsed.filter(|v| v.is_finite() && *v > 0.0) else {
        return json!({
            "ok": true,
            "action": "message",
            "command_arg": null,
            "message": "Absolute tolerance must be a finite positive number",
        });
    };
    if has_active_command {
        return json!({
            "ok": true,
            "action": "message",
            "command_arg": null,
            "message": "Finish or cancel the current command before changing tolerance",
        });
    }
    json!({
        "ok": true,
        "action": "feed_tolerance",
        "command_arg": format!("AbsoluteTolerance={}", format_g(val, 12)),
        "message": null,
    })
}

/// Format tolerance strings for the status bar readout (`:.6g`) and log (`:.12g`) (`op = 10`).
pub fn format_tolerance_readout(value: f64) -> Result<Value, ()> {
    if !value.is_finite() {
        return Err(());
    }
    Ok(json!({
        "ok": true,
        "readout": format!("Absolute Tolerance: {}", format_g(value, 6)),
        "log": format!("Absolute tolerance: {}", format_g(value, 12)),
    }))
}
