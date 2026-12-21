// SPDX-License-Identifier: GPL-3.0-or-later
//! The Print dialog: printer (file format), size, orientation, output colour, view,
//! area, scale, default line width and "Only selected objects", with a page preview.
//!
//! A port of the Python app's `printdialog.py` interaction (rows, labels, choices,
//! visibility, dropdown and field behaviour, the CorelDRAW 1:1 rule); its layout and
//! hit tests are ui_core `ui_print_dialog` (the same Rust the Python dialog calls).
//! Print returns the settings as a typed [`PrintSettings`]; Close or Esc returns
//! Cancelled and the caller changes nothing.
//!
//! Interaction (MEASURED from the Python dialog): click a setting -> its list opens
//! under it; click an item -> chosen, list closes; click anywhere else -> the list
//! closes and nothing else happens; Esc closes the list. A check box toggles. A size
//! field takes digits and one '.', Enter/Tab or a click elsewhere commits, Esc
//! abandons the edit.

use super::dialog::{DialogInput, DialogKey, Outcome};
use crate::rgba;
use narwhal_ui_core::draw_list::{DrawList, DrawListError};
use narwhal_ui_core::theme::ThemeId;
use narwhal_ui_core::ui_print_dialog as pd;

/// (label, file extension): the "printers" (MEASURED printdialog.DESTINATIONS).
pub const DESTINATIONS: [(&str, &str); 4] = [
    ("PDF", ".pdf"),
    ("CorelDRAW 2015/X7", ".cdr"),
    ("Adobe Illustrator", ".ai"),
    ("SVG", ".svg"),
];
const ORIENTATIONS: [&str; 2] = ["Landscape", "Portrait"];
const AREAS: [&str; 2] = ["Viewport", "Extents"];
const SCALES: [&str; 11] = [
    "Fit", "1:1", "1:2", "1:5", "1:10", "1:20", "1:50", "1:100", "2:1", "5:1", "10:1",
];
const COLORS: [(&str, &str); 3] = [
    ("PrintColor", "Print color"),
    ("DisplayColor", "Display color"),
    ("BlackWhite", "Black and white"),
];
/// print2d.PRINT_WIDTHS_MM.
const WIDTHS_MM: [f64; 14] = [
    0.13, 0.18, 0.25, 0.30, 0.35, 0.50, 0.60, 0.70, 0.80, 0.90, 1.00, 1.20, 1.40, 2.00,
];
/// print2d.PAGE_SIZES_MM, in its order.
const SIZES: [(&str, (f64, f64)); 8] = [
    ("Letter", (215.9, 279.4)),
    ("Legal", (215.9, 355.6)),
    ("Tabloid", (279.4, 431.8)),
    ("A4", (210.0, 297.0)),
    ("A3", (297.0, 420.0)),
    ("A2", (420.0, 594.0)),
    ("A1", (594.0, 841.0)),
    ("A0", (841.0, 1189.0)),
];
const CUSTOM: &str = "Custom";
/// print2d.HAIRLINE_MM: CorelDRAW's Hairline, 0.003 inch.
pub const HAIRLINE_MM: f64 = 0.0762;
/// printdialog.MAX_CUSTOM_MM.
const MAX_CUSTOM_MM: f64 = 5000.0;
const FIELD_DIGITS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Choice,
    Check,
    Field,
}

/// printdialog.ROWS.
const ROWS: [(&str, &str, Kind); 12] = [
    ("destination", "Printer", Kind::Choice),
    ("cdr_version", "CorelDRAW version", Kind::Choice),
    ("size", "Size", Kind::Choice),
    ("custom_w", "  Width", Kind::Field),
    ("custom_h", "  Height", Kind::Field),
    ("orientation", "Orientation", Kind::Choice),
    ("color", "Output color", Kind::Choice),
    ("view", "View", Kind::Choice),
    ("area", "Area", Kind::Choice),
    ("scale", "Scale (paper = model)", Kind::Choice),
    ("width", "Default line width", Kind::Choice),
    ("selected_only", "Only selected objects", Kind::Check),
];
const BUTTONS: [&str; 2] = ["Print", "Close"];

/// The Print dialog's answer: what to print, and where (typed values, as the Python
/// dialog's `DialogState` holds them).
#[derive(Clone, Debug, PartialEq)]
pub struct PrintSettings {
    /// Index into [`DESTINATIONS`].
    pub destination: usize,
    /// "15" or "17" (CorelDRAW only).
    pub cdr_version: String,
    /// A standard size name or "Custom".
    pub size: String,
    pub orientation: String,
    /// "PrintColor", "DisplayColor" or "BlackWhite".
    pub color: String,
    /// The viewport to print (by name).
    pub view: String,
    pub area: String,
    /// "Fit" or "paper:model".
    pub scale: String,
    /// "Hairline" or millimetres as "0.13".
    pub width: String,
    pub selected_only: bool,
    /// The Custom sheet, millimetres.
    pub custom_w_mm: f64,
    pub custom_h_mm: f64,
}

impl PrintSettings {
    /// The dialog's defaults for a document in `unit` (an openNURBS unit name) whose
    /// viewports are `views` (the first is chosen).
    pub fn new(unit: &str, views: &[String]) -> Self {
        let (w, h) = if paper_unit(unit).0 == "Inches" {
            (215.9, 279.4)
        } else {
            (210.0, 297.0)
        };
        PrintSettings {
            destination: 0,
            cdr_version: "15".into(),
            size: "Letter".into(),
            orientation: "Landscape".into(),
            color: "PrintColor".into(),
            view: views.first().cloned().unwrap_or_default(),
            area: "Viewport".into(),
            scale: "Fit".into(),
            width: format!("{:.2}", WIDTHS_MM[0]),
            selected_only: false,
            custom_w_mm: w,
            custom_h_mm: h,
        }
    }

    /// The settings as the preferences file keeps them (`print_settings`, the keys
    /// `ui.close_print_dialog` writes; sizes in mm).
    pub fn to_saved(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        m.insert("destination".into(), self.destination.into());
        for (k, v) in [
            ("cdr_version", &self.cdr_version),
            ("size", &self.size),
            ("orientation", &self.orientation),
            ("color", &self.color),
            ("area", &self.area),
            ("scale", &self.scale),
            ("width", &self.width),
            ("view", &self.view),
        ] {
            m.insert(k.into(), v.as_str().into());
        }
        m.insert("selected_only".into(), self.selected_only.into());
        m.insert("custom_w".into(), self.custom_w_mm.into());
        m.insert("custom_h".into(), self.custom_h_mm.into());
        m
    }

    /// printdialog.restore_settings: applies remembered settings. The View is
    /// contextual and never restored; a remembered Custom size that is exactly a
    /// default sheet keeps the document's own default. A value that is not one of the
    /// dialog's choices is ignored (OURS: Python applies whatever was stored).
    pub fn restore(&mut self, saved: &serde_json::Map<String, serde_json::Value>) {
        let text = |k: &str, allowed: &[&str]| {
            saved
                .get(k)
                .and_then(serde_json::Value::as_str)
                .filter(|v| allowed.contains(v))
                .map(str::to_string)
        };
        if let Some(d) = saved
            .get("destination")
            .and_then(serde_json::Value::as_u64)
            .filter(|&d| (d as usize) < DESTINATIONS.len())
        {
            self.destination = d as usize;
        }
        let sizes: Vec<&str> = SIZES.iter().map(|s| s.0).chain([CUSTOM]).collect();
        let colors: Vec<&str> = COLORS.iter().map(|c| c.0).collect();
        let widths: Vec<String> = WIDTHS_MM.iter().map(|w| format!("{w:.2}")).collect();
        let mut width_names: Vec<&str> = widths.iter().map(String::as_str).collect();
        width_names.push("Hairline");
        for (k, allowed, slot) in [
            ("cdr_version", &["15", "17"][..], &mut self.cdr_version),
            ("size", &sizes[..], &mut self.size),
            ("orientation", &ORIENTATIONS[..], &mut self.orientation),
            ("color", &colors[..], &mut self.color),
            ("area", &AREAS[..], &mut self.area),
            ("scale", &SCALES[..], &mut self.scale),
            ("width", &width_names[..], &mut self.width),
        ] {
            if let Some(v) = text(k, allowed) {
                *slot = v;
            }
        }
        if let Some(b) = saved
            .get("selected_only")
            .and_then(serde_json::Value::as_bool)
        {
            self.selected_only = b;
        }
        let mm = |k: &str| {
            saved
                .get(k)
                .and_then(serde_json::Value::as_f64)
                .filter(|v| *v > 0.0 && *v <= MAX_CUSTOM_MM)
        };
        if let (Some(w), Some(h)) = (mm("custom_w"), mm("custom_h")) {
            let default = [(210.0, 297.0), (215.9, 279.4)];
            if !default.contains(&(w, h)) {
                self.custom_w_mm = w;
                self.custom_h_mm = h;
            }
        }
    }

    /// The output file's extension (".pdf" ...).
    pub fn extension(&self) -> &'static str {
        DESTINATIONS[self.destination.min(DESTINATIONS.len() - 1)].1
    }

    /// The default line width in millimetres.
    pub fn width_mm(&self) -> f64 {
        if self.width == "Hairline" {
            HAIRLINE_MM
        } else {
            self.width.parse().unwrap_or(WIDTHS_MM[0])
        }
    }
}

/// print2d.paper_unit: (unit name, abbreviation, mm per unit) of the PAPER unit.
fn paper_unit(unit: &str) -> (&'static str, &'static str, f64) {
    match unit {
        "Millimeters" => ("Millimeters", "mm", 1.0),
        "Centimeters" => ("Centimeters", "cm", 10.0),
        "Inches" | "Feet" | "Yards" | "Miles" | "Mils" | "Microinches" => ("Inches", "in", 25.4),
        _ => ("Millimeters", "mm", 1.0),
    }
}

/// `print2d.show_length`: `round(mm / k, digits):g` (SHOW_DIGITS: mm 1, cm 2, in 2).
fn show_length(mm: f64, unit: &str) -> String {
    let (name, _, k) = paper_unit(unit);
    let digits = if name == "Millimeters" { 1 } else { 2 };
    let p = 10f64.powi(digits);
    let v = (mm / k * p).round() / p;
    let s = format!("{v}");
    s.strip_suffix(".0").map(str::to_string).unwrap_or(s)
}

/// The open Print dialog.
#[derive(Debug)]
pub struct Print {
    pub settings: PrintSettings,
    views: Vec<String>,
    unit: String,
    open_dropdown: Option<&'static str>,
    hover: Option<usize>,
    focus: Option<&'static str>,
    edit_text: String,
    /// The field's text is selected: typing replaces it (focusing selects all).
    replace: bool,
    /// The status line (a refused size ...).
    pub message: String,
    /// Window size and UI scale of the last paint (input lays out the same way).
    region: (f64, f64, f64),
    /// The page the settings print, drawn in the preview (the host rebuilds it when
    /// the settings change; None: nothing to print, the message says why).
    pub preview: Option<PreviewPage>,
    /// The settings `preview` (and the message) were built for.
    pub preview_settings: Option<PrintSettings>,
}

/// The laid-out page the Print writes, for the preview: page size in millimetres and
/// each stroke's cubic Beziers (page mm, y up), colour 0..1 and width in mm.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PreviewPage {
    pub width_mm: f64,
    pub height_mm: f64,
    pub strokes: Vec<PreviewStroke>,
}

/// A preview stroke: cubic Beziers (page mm), colour 0..1, width in mm.
pub type PreviewStroke = (Vec<[[f64; 2]; 4]>, [f64; 3], f64);

impl Print {
    /// A dialog on `settings` for a document in `unit` with these viewports.
    pub fn new(settings: PrintSettings, unit: &str, views: Vec<String>) -> Self {
        Print {
            settings,
            views,
            unit: unit.into(),
            open_dropdown: None,
            hover: None,
            focus: None,
            edit_text: String::new(),
            replace: false,
            message: String::new(),
            region: (0.0, 0.0, 1.0),
            preview: None,
            preview_settings: None,
        }
    }

    fn visible(&self) -> Vec<(&'static str, &'static str, Kind)> {
        ROWS.iter()
            .filter(|(rid, _, kind)| {
                let size_field = *kind == Kind::Field;
                let cdr_row = *rid == "cdr_version";
                (!size_field || self.settings.size == CUSTOM)
                    && (!cdr_row || self.settings.extension() == ".cdr")
            })
            .copied()
            .collect()
    }

    fn row_label(&self, label: &str, kind: Kind) -> String {
        if kind == Kind::Field {
            format!("{label} ({})", paper_unit(&self.unit).1)
        } else {
            label.to_string()
        }
    }

    fn typed(&self, mm: f64) -> String {
        let t = format!("{:.*}", FIELD_DIGITS, mm / paper_unit(&self.unit).2);
        t.trim_end_matches('0').trim_end_matches('.').to_string()
    }

    fn size_text(&self, w: f64, h: f64) -> String {
        format!(
            "{} x {} {}",
            show_length(w, &self.unit),
            show_length(h, &self.unit),
            paper_unit(&self.unit).1
        )
    }

    /// The values row `rid` offers (as stored).
    fn choices(&self, rid: &str) -> Vec<String> {
        let own = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        match rid {
            "destination" => (0..DESTINATIONS.len()).map(|i| i.to_string()).collect(),
            "cdr_version" => own(&["15", "17"]),
            "size" => SIZES
                .iter()
                .map(|(n, _)| n.to_string())
                .chain([CUSTOM.to_string()])
                .collect(),
            "orientation" => own(&ORIENTATIONS),
            "color" => COLORS.iter().map(|(c, _)| c.to_string()).collect(),
            "view" if self.views.is_empty() => vec![String::new()],
            "view" => self.views.clone(),
            "area" => own(&AREAS),
            "scale" => own(&SCALES),
            "width" => std::iter::once("Hairline".to_string())
                .chain(WIDTHS_MM.iter().map(|w| format!("{w:.2}")))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn label_of(&self, rid: &str, value: &str) -> String {
        match rid {
            "destination" => {
                let (n, e) = DESTINATIONS[value.parse::<usize>().unwrap_or(0)];
                format!("{n} ({e})")
            }
            "color" => COLORS
                .iter()
                .find(|(c, _)| *c == value)
                .map_or(value, |(_, l)| l)
                .to_string(),
            "width" if value == "Hairline" => value.into(),
            "width" => format!("{value} mm"),
            "size" if value == CUSTOM => "Custom...".into(),
            "size" => {
                let (_, (w, h)) = SIZES.iter().find(|(n, _)| *n == value).unwrap_or(&SIZES[0]);
                format!("{value}  ({})", self.size_text(*w, *h))
            }
            _ if value.is_empty() => "--".into(),
            _ => value.into(),
        }
    }

    fn value(&self, rid: &str) -> String {
        let s = &self.settings;
        match rid {
            "destination" => s.destination.to_string(),
            "cdr_version" => s.cdr_version.clone(),
            "size" => s.size.clone(),
            "orientation" => s.orientation.clone(),
            "color" => s.color.clone(),
            "view" => s.view.clone(),
            "area" => s.area.clone(),
            "scale" => s.scale.clone(),
            "width" => s.width.clone(),
            _ => String::new(),
        }
    }

    fn set(&mut self, rid: &str, v: String) {
        let s = &mut self.settings;
        match rid {
            "destination" => s.destination = v.parse().unwrap_or(0),
            "cdr_version" => s.cdr_version = v,
            "size" => s.size = v,
            "orientation" => s.orientation = v,
            "color" => s.color = v,
            "view" => s.view = v,
            "area" => s.area = v,
            "scale" => s.scale = v,
            "width" => s.width = v,
            _ => {}
        }
    }

    /// What row `rid` shows.
    fn shown(&self, rid: &str) -> String {
        let s = &self.settings;
        match rid {
            "custom_w" | "custom_h" if self.focus == Some(rid) => self.edit_text.clone(),
            "custom_w" => self.typed(s.custom_w_mm),
            "custom_h" => self.typed(s.custom_h_mm),
            "selected_only" => if s.selected_only { "Yes" } else { "No" }.into(),
            "orientation" if s.size == CUSTOM => "(from width x height)".into(),
            "size" if s.size == CUSTOM => format!(
                "Custom  ({} x {} {})",
                self.typed(s.custom_w_mm),
                self.typed(s.custom_h_mm),
                paper_unit(&self.unit).1
            ),
            _ => self.label_of(rid, &self.value(rid)),
        }
    }

    fn layout(&self, w: f64, h: f64, s: f64) -> Option<pd::Layout> {
        let rows = self.visible();
        let labels: Vec<String> = rows.iter().map(|(_, l, k)| self.row_label(l, *k)).collect();
        let values: Vec<Option<Vec<String>>> = rows
            .iter()
            .map(|(rid, _, kind)| match kind {
                Kind::Check => None,
                Kind::Field => Some(vec![self.shown(rid)]),
                Kind::Choice => Some(
                    self.choices(rid)
                        .iter()
                        .map(|v| self.label_of(rid, v))
                        .chain([self.shown(rid)])
                        .collect(),
                ),
            })
            .collect();
        let texts = pd::ColumnTexts {
            labels: &labels,
            values: &values,
        };
        let open = self.open_dropdown.and_then(|rid| {
            let i = rows.iter().position(|(r, _, _)| *r == rid)?;
            let items: Vec<String> = self
                .choices(rid)
                .iter()
                .map(|v| self.label_of(rid, v))
                .collect();
            Some((i, items))
        });
        pd::layout(
            w,
            h,
            s,
            &texts,
            rows.len(),
            open.as_ref().map(|(i, v)| (*i, v.as_slice())),
        )
    }

    fn focus_field(&mut self, rid: &'static str) {
        self.focus = Some(rid);
        self.edit_text = self.shown(rid);
        self.replace = true;
    }

    /// printdialog.commit_field.
    fn commit_field(&mut self) {
        let Some(rid) = self.focus.take() else {
            return;
        };
        let text = std::mem::take(&mut self.edit_text);
        let text = text.trim();
        let (_, abbr, k) = paper_unit(&self.unit);
        let name = if rid == "custom_w" { "Width" } else { "Height" };
        let Ok(v) = text.parse::<f64>().map(|v| v * k) else {
            self.message = format!("{name}: '{text}' is not a number");
            return;
        };
        if !(v > 0.0 && v <= MAX_CUSTOM_MM) {
            self.message = format!(
                "{name}: must be more than 0 and at most {} {abbr}",
                self.typed(MAX_CUSTOM_MM)
            );
            return;
        }
        if rid == "custom_w" {
            self.settings.custom_w_mm = v;
        } else {
            self.settings.custom_h_mm = v;
        }
    }

    fn choose(&mut self, rid: &'static str, index: usize) {
        let Some(new) = self.choices(rid).get(index).cloned() else {
            return;
        };
        let old = self.value(rid);
        self.set(rid, new.clone());
        if rid == "destination"
            && self.settings.extension() == ".cdr"
            && self.settings.scale == "Fit"
        {
            self.settings.scale = "1:1".into();
        }
        if rid == "size" && new == CUSTOM && old != CUSTOM {
            self.focus_field("custom_w");
        }
    }

    fn click(&mut self, x: f64, y: f64) -> Outcome {
        let (w, h, s) = self.region;
        let Some(lay) = self.layout(w, h, s) else {
            return Outcome::Pending;
        };
        let rows = self.visible();
        let hit = pd::hit(&lay, x, y);
        let on_focus = matches!((hit, self.focus), (Some(pd::Hit::Row(i)), Some(f)) if rows.get(i).map(|r| r.0) == Some(f));
        if self.focus.is_some() && !on_focus {
            self.commit_field();
        }
        if let Some(rid) = self.open_dropdown.take() {
            self.hover = None;
            if let Some(pd::Hit::Item(i)) = hit {
                self.choose(rid, i);
            }
            return Outcome::Pending;
        }
        match hit {
            Some(pd::Hit::Row(i)) => {
                let (rid, _, kind) = rows[i];
                match kind {
                    Kind::Choice => {
                        let cur = self.value(rid);
                        self.hover = self.choices(rid).iter().position(|v| *v == cur);
                        self.open_dropdown = Some(rid);
                    }
                    Kind::Check => self.settings.selected_only = !self.settings.selected_only,
                    Kind::Field => {
                        if self.focus != Some(rid) {
                            self.focus_field(rid);
                        }
                    }
                }
                Outcome::Pending
            }
            Some(pd::Hit::Button(0)) => Outcome::Print(self.settings.clone()),
            Some(pd::Hit::Button(_)) => Outcome::Cancelled,
            _ => Outcome::Pending,
        }
    }

    fn key(&mut self, k: &DialogKey) -> Outcome {
        if let Some(rid) = self.open_dropdown {
            match k {
                DialogKey::Escape => {
                    self.open_dropdown = None;
                    self.hover = None;
                }
                DialogKey::Enter => {
                    if let Some(i) = self.hover {
                        self.open_dropdown = None;
                        self.hover = None;
                        self.choose(rid, i);
                    }
                }
                DialogKey::Down | DialogKey::Up => {
                    let n = self.choices(rid).len();
                    let i = self.hover.unwrap_or(0);
                    self.hover = Some(if *k == DialogKey::Down {
                        (i + 1).min(n.saturating_sub(1))
                    } else {
                        i.saturating_sub(1)
                    });
                }
                _ => {}
            }
            return Outcome::Pending;
        }
        let Some(rid) = self.focus else {
            // Nothing open or focused: Esc closes the dialog (Close).
            return if *k == DialogKey::Escape {
                Outcome::Cancelled
            } else {
                Outcome::Pending
            };
        };
        match k {
            DialogKey::Char(c) if c.is_ascii_digit() || *c == '.' => {
                if std::mem::take(&mut self.replace) {
                    self.edit_text.clear();
                }
                if *c != '.' || !self.edit_text.contains('.') {
                    self.edit_text.push(*c);
                }
            }
            DialogKey::Backspace => {
                if std::mem::take(&mut self.replace) {
                    self.edit_text.clear();
                }
                self.edit_text.pop();
            }
            DialogKey::Escape => {
                self.focus = None;
                self.edit_text.clear();
            }
            DialogKey::Enter => self.commit_field(),
            DialogKey::Tab { .. } => {
                self.commit_field();
                if rid == "custom_w" {
                    self.focus_field("custom_h");
                }
            }
            _ => {}
        }
        Outcome::Pending
    }

    pub(crate) fn event(&mut self, input: &DialogInput, height: f64) -> Outcome {
        match input {
            DialogInput::Down { x, y } => {
                if self.region.0 <= 0.0 {
                    return Outcome::Pending;
                }
                self.click(*x, height - *y)
            }
            DialogInput::Move { x, y } => {
                let (w, h, s) = self.region;
                if self.open_dropdown.is_some() {
                    if let Some(lay) = self.layout(w, h, s) {
                        if let Some(pd::Hit::Item(i)) = pd::hit(&lay, *x, height - *y) {
                            self.hover = Some(i);
                        }
                    }
                }
                Outcome::Pending
            }
            DialogInput::Up { .. } => Outcome::Pending,
            DialogInput::Key(k) => self.key(k),
        }
    }

    /// The window point (y down) at the middle of a named control: a row id, an
    /// open-list item `"item:<n>"`, or a button `"Print"` / `"Close"`. For tests.
    pub fn point_of(&self, name: &str) -> Option<(f64, f64)> {
        let (w, h, s) = self.region;
        let lay = self.layout(w, h, s)?;
        let r = if let Some(i) = name.strip_prefix("item:") {
            *lay.dropdown.get(i.parse::<usize>().ok()?)?
        } else if let Some(b) = BUTTONS.iter().position(|b| *b == name) {
            *lay.buttons.get(b)?
        } else {
            let i = self.visible().iter().position(|(r, _, _)| *r == name)?;
            lay.rows[i].1
        };
        Some((r[0] + r[2] / 2.0, h - (r[1] + r[3] / 2.0)))
    }

    pub(crate) fn paint(
        &mut self,
        l: &mut DrawList,
        w: f64,
        h: f64,
        t: ThemeId,
        s: f64,
    ) -> Result<(), DrawListError> {
        self.region = (w, h, s);
        let Some(lay) = self.layout(w, h, s) else {
            return Ok(());
        };
        let b = |r: &pd::Rect| [r[0], r[1], r[0] + r[2], r[1] + r[3]];
        let fs = 13.0 * s;
        let text = |l: &mut DrawList, r: &pd::Rect, x: f64, txt: &str, c: &str| {
            l.text(
                x,
                r[1] + (r[3] - fs) / 2.0 + 0.2 * fs,
                fs,
                0,
                rgba(t, c),
                txt.as_bytes(),
            )
        };
        let mut scrim = rgba(t, "APP_BG");
        scrim[3] = 0.55;
        l.rect([0.0, 0.0, w, h], scrim)?;
        let p = b(&lay.panel);
        l.rect(p, rgba(t, "BORDER_STRONG"))?;
        l.rect(
            [p[0] + 1.0, p[1] + 1.0, p[2] - 1.0, p[3] - 1.0],
            rgba(t, "PANEL_BG"),
        )?;
        l.rect(b(&lay.title), rgba(t, "RAIL_BG"))?;
        text(
            l,
            &lay.title,
            lay.title[0] + 14.0 * s,
            "Print",
            "TEXT_STRONG",
        )?;
        let rows = self.visible();
        for ((rid, label, kind), (lr, vr)) in rows.iter().zip(&lay.rows) {
            text(l, lr, lr[0], &self.row_label(label, *kind), "TEXT")?;
            let v = b(vr);
            let edge = if self.focus == Some(rid) || self.open_dropdown == Some(rid) {
                "ACCENT"
            } else {
                "BORDER"
            };
            l.rect(v, rgba(t, edge))?;
            l.rect(
                [v[0] + 1.0, v[1] + 1.0, v[2] - 1.0, v[3] - 1.0],
                rgba(t, "LIST_BG"),
            )?;
            let shown = match kind {
                Kind::Check if self.settings.selected_only => "\u{2713}".to_string(),
                Kind::Check => String::new(),
                _ => self.shown(rid),
            };
            text(l, vr, vr[0] + 6.0 * s, &shown, "TEXT_STRONG")?;
            if *kind == Kind::Choice {
                // A down chevron (the UI font has no U+25BE glyph).
                let (cx, cy, k) = (
                    (v[2] - 10.0 * s) as f32,
                    ((v[1] + v[3]) / 2.0) as f32,
                    (3.5 * s) as f32,
                );
                l.lines(
                    &[
                        cx - k,
                        cy + k / 2.0,
                        cx,
                        cy - k / 2.0,
                        cx,
                        cy - k / 2.0,
                        cx + k,
                        cy + k / 2.0,
                    ],
                    rgba(t, "TEXT_MUTED"),
                )?;
            }
        }
        // Preview: the sheet at the page's proportions with WHAT WILL PRINT on it
        // (printdialog.preview_lines of the very page the file gets).
        let pv = lay.preview;
        l.rect(b(&pv), rgba(t, "LIST_BG"))?;
        let (pw, ph) = match &self.preview {
            Some(p) => (p.width_mm, p.height_mm),
            None => self.page_mm(),
        };
        let page = pd::page_rect(&pv, pw, ph, 16.0 * s);
        l.rect(
            [
                page[0] + 4.0,
                page[1] - 4.0,
                page[0] + page[2] + 4.0,
                page[1] + page[3] - 4.0,
            ],
            [0.3, 0.3, 0.3, 1.0],
        )?;
        l.rect(b(&page), [1.0, 1.0, 1.0, 1.0])?;
        if let Some(p) = &self.preview {
            let strokes: Vec<pd::Stroke> = p
                .strokes
                .iter()
                .map(|(beziers, _, w)| pd::Stroke {
                    beziers: beziers.clone(),
                    width_mm: *w,
                })
                .collect();
            let lines = pd::preview_lines(&strokes, p.width_mm, &page, 16);
            // One batch per colour (MEASURED in the Python app: per-stroke batches lagged).
            let mut by_color: Vec<([f64; 3], Vec<f32>)> = Vec::new();
            for ((pts, _), (_, rgb, _)) in lines.iter().zip(&p.strokes) {
                let at = match by_color.iter().position(|(c, _)| c == rgb) {
                    Some(i) => i,
                    None => {
                        by_color.push((*rgb, Vec::new()));
                        by_color.len() - 1
                    }
                };
                for w in pts.windows(2) {
                    by_color[at].1.extend([
                        w[0][0] as f32,
                        w[0][1] as f32,
                        w[1][0] as f32,
                        w[1][1] as f32,
                    ]);
                }
            }
            l.clip_push(
                page[0] as i32,
                page[1] as i32,
                page[2] as i32 + 1,
                page[3] as i32 + 1,
            )?;
            for (rgb, xy) in by_color.iter().filter(|(_, xy)| !xy.is_empty()) {
                l.lines(xy, [rgb[0], rgb[1], rgb[2], 1.0])?;
            }
            l.clip_pop()?;
        }
        let note = pd::notes_rect(&lay);
        let status = if self.message.is_empty() {
            format!("Page {}", self.size_text(pw, ph))
        } else {
            self.message.clone()
        };
        let line = [note[0], note[1] + note[3] - 20.0 * s, note[2], 20.0 * s];
        text(l, &line, line[0], &status, "TEXT_MUTED")?;
        for (i, r) in lay.buttons.iter().enumerate() {
            let rr = b(r);
            let fill = if i == 0 { "ACCENT" } else { "LIST_BG" };
            l.rect(rr, rgba(t, "BORDER_STRONG"))?;
            l.rect(
                [rr[0] + 1.0, rr[1] + 1.0, rr[2] - 1.0, rr[3] - 1.0],
                rgba(t, fill),
            )?;
            let tw = pd::text_width(BUTTONS[i], fs);
            let ink = if i == 0 {
                "ACTIVE_TITLE_TEXT"
            } else {
                "TEXT_STRONG"
            };
            text(l, r, r[0] + (r[2] - tw) / 2.0, BUTTONS[i], ink)?;
        }
        if let Some(rid) = self.open_dropdown {
            let items = self.choices(rid);
            for (i, r) in lay.dropdown.iter().enumerate() {
                let fill = if self.hover == Some(i) {
                    "TOOL_HOVER"
                } else {
                    "PANEL_BG"
                };
                l.rect(b(r), rgba(t, fill))?;
                let mark = if items.get(i) == Some(&self.value(rid)) {
                    "\u{2713} "
                } else {
                    "    "
                };
                let label = format!("{mark}{}", self.label_of(rid, &items[i]));
                text(l, r, r[0] + 6.0 * s, &label, "TEXT_STRONG")?;
            }
        }
        Ok(())
    }

    /// printdialog.page_text: the page size in the paper unit, for the status line.
    pub fn page_text(&self, width_mm: f64, height_mm: f64) -> String {
        self.size_text(width_mm, height_mm)
    }

    /// The page in millimetres as oriented (print2d.page_size).
    fn page_mm(&self) -> (f64, f64) {
        let s = &self.settings;
        if s.size == CUSTOM {
            return (s.custom_w_mm, s.custom_h_mm);
        }
        let (_, (a, b)) = SIZES
            .iter()
            .find(|(n, _)| *n == s.size)
            .unwrap_or(&SIZES[0]);
        if s.orientation == "Landscape" {
            (a.max(*b), a.min(*b))
        } else {
            (a.min(*b), a.max(*b))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn painted() -> Print {
        let mut p = Print::new(
            PrintSettings::new("Millimeters", &["Top".into(), "Front".into()]),
            "Millimeters",
            vec!["Top".into(), "Front".into()],
        );
        let mut l = DrawList::new(1280, 800, 1).unwrap();
        p.paint(&mut l, 1280.0, 800.0, ThemeId::Light, 1.0).unwrap();
        p
    }

    /// The preview draws the page it is given: one line batch per colour, clipped to
    /// the sheet (printdialog.preview_lines), on top of the sheet the page alone draws.
    #[test]
    fn preview_draws_the_page_strokes_per_colour() {
        let records = |p: &mut Print| {
            let mut l = DrawList::new(1280, 800, 1).unwrap();
            p.paint(&mut l, 1280.0, 800.0, ThemeId::Light, 1.0).unwrap();
            narwhal_ui_core::draw_list::validate(&l.finish().unwrap())
                .unwrap()
                .records
        };
        let mut p = painted();
        let bare = records(&mut p);
        let line = vec![[[10.0, 10.0], [20.0, 10.0], [30.0, 10.0], [40.0, 10.0]]];
        p.preview = Some(PreviewPage {
            width_mm: 279.4,
            height_mm: 215.9,
            strokes: vec![
                (line.clone(), [1.0, 0.0, 0.0], 0.13),
                (line.clone(), [1.0, 0.0, 0.0], 0.13),
                (line, [0.0, 0.0, 1.0], 0.13),
            ],
        });
        // clip push, a red batch, a blue batch, clip pop.
        assert_eq!(records(&mut p), bare + 4);
    }

    fn click(p: &mut Print, name: &str) -> Outcome {
        let (x, y) = p.point_of(name).unwrap_or_else(|| panic!("{name} drawn"));
        p.event(&DialogInput::Down { x, y }, 800.0)
    }

    /// Choosing from a list sets the setting; CorelDRAW turns Fit into 1:1 and shows
    /// its version row; Custom shows the size fields and focuses Width; a typed size
    /// is kept in mm; Print returns everything typed.
    #[test]
    fn choices_fields_and_print_return_typed_settings() {
        let mut p = painted();
        assert_eq!(click(&mut p, "destination"), Outcome::Pending);
        assert_eq!(click(&mut p, "item:1"), Outcome::Pending);
        assert_eq!(p.settings.extension(), ".cdr");
        assert_eq!(p.settings.scale, "1:1", "CorelDRAW prints 1:1, not Fit");
        assert!(p.point_of("cdr_version").is_some(), "version row shown");
        // A click outside an open list only closes it.
        click(&mut p, "color");
        let (x, y) = (5.0, 5.0);
        p.event(&DialogInput::Down { x, y }, 800.0);
        assert_eq!(p.settings.color, "PrintColor");
        assert!(p.open_dropdown.is_none());
        click(&mut p, "size");
        let custom = SIZES.len();
        click(&mut p, &format!("item:{custom}"));
        assert_eq!(p.settings.size, "Custom");
        assert_eq!(p.focus, Some("custom_w"));
        for c in "123.5".chars() {
            p.event(&DialogInput::Key(DialogKey::Char(c)), 800.0);
        }
        p.event(&DialogInput::Key(DialogKey::Enter), 800.0);
        assert_eq!(p.settings.custom_w_mm, 123.5);
        click(&mut p, "selected_only");
        assert!(p.settings.selected_only);
        click(&mut p, "view");
        click(&mut p, "item:1");
        let Outcome::Print(s) = click(&mut p, "Print") else {
            panic!("Print answers with the settings");
        };
        assert_eq!(
            (
                s.destination,
                s.size.as_str(),
                s.custom_w_mm,
                s.view.as_str()
            ),
            (1, "Custom", 123.5, "Front")
        );
        assert!(s.selected_only);
    }

    /// Close and Esc answer Cancelled; Esc first closes an open list.
    #[test]
    fn close_and_escape_cancel() {
        let mut p = painted();
        assert_eq!(click(&mut p, "Close"), Outcome::Cancelled);
        let mut p = painted();
        click(&mut p, "width");
        let esc = DialogInput::Key(DialogKey::Escape);
        assert_eq!(p.event(&esc, 800.0), Outcome::Pending, "closes the list");
        assert_eq!(p.event(&esc, 800.0), Outcome::Cancelled);
    }

    /// The Print button's label reads on its accent fill in both themes.
    #[test]
    fn the_print_label_reads_on_its_button() {
        for t in [ThemeId::Light, ThemeId::Dark] {
            let mut p = painted();
            let mut l = DrawList::new(1280, 800, 1).unwrap();
            p.paint(&mut l, 1280.0, 800.0, t, 1.0).unwrap();
            let c = super::super::dialog::primary_label_contrast(l, "Print", t);
            assert!(c >= 4.5, "{t:?}: contrast {c:.2}");
        }
    }

    /// A size out of range is refused with the Python message, the old size kept.
    #[test]
    fn a_bad_size_is_refused() {
        let mut p = painted();
        click(&mut p, "size");
        click(&mut p, &format!("item:{}", SIZES.len()));
        for c in "50001".chars() {
            p.event(&DialogInput::Key(DialogKey::Char(c)), 800.0);
        }
        p.event(&DialogInput::Key(DialogKey::Enter), 800.0);
        assert_eq!(p.settings.custom_w_mm, 210.0);
        assert_eq!(p.message, "Width: must be more than 0 and at most 5000 mm");
    }
}
