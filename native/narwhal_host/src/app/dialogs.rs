// SPDX-License-Identifier: GPL-3.0-or-later
//! Modal dialogs over the whole window (host_chrome [`Dialog`]): the unsaved-changes
//! question and the Units dialog. While one is open it takes every pointer and key
//! event. Answers go to the same services the command line uses: the unsaved question
//! answers the waiting [`super::docstate::DocPrompt`], and Units changes the document
//! of record in ONE Undo step (`Transaction::set_units` + `set_tolerance`).
//!
//! MEASURED (Units help): changing the unit system asks whether to scale the geometry
//! to match. Yes scales every object about the world origin; No keeps the numbers.

use super::{App, Changed};
use crate::camera::MOD_SHIFT;
use narwhal_host_chrome::panels::dialog::unit_name;
use narwhal_host_chrome::{Answer, Dialog, DialogInput, DialogKey, Outcome};
use narwhal_ui_core::routing::Key;

/// What the open dialog's answer is for.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Purpose {
    Unsaved,
    Units,
    /// The scale question after Units: the chosen system and tolerance wait on it.
    UnitsScale {
        units: u32,
        tolerance: f64,
    },
    /// The Rebuild dialog: the running Rebuild (`tooling`) waits on it.
    Rebuild,
    /// The Print dialog.
    Print,
    /// The layer colour dialog for this Layers row.
    LayerColor(u64),
    /// The Options window (AutoSave).
    Options,
    /// The keyboard shortcuts.
    Keyboard,
    /// Status bar Absolute Tolerance > Custom…: the value dialog.
    StatusTolerance,
    /// Library "Import library — replace": Yes replaces the catalogue from this file.
    LibraryReplace(std::path::PathBuf),
    /// ViewportProperties of this viewport.
    Viewport(usize),
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// A modal dialog is open.
    pub fn dialog_open(&self) -> bool {
        self.hud.dialog.is_some()
    }

    pub(super) fn open_dialog(&mut self, dialog: Dialog, purpose: Purpose) {
        self.hud.dialog = Some(dialog);
        self.dialog_purpose = Some(purpose);
    }

    /// Units: opens the dialog on the document's units and tolerance. Typed arguments,
    /// `-Units`, or no window take today's command-line route (`units_typed`).
    pub(super) fn units_command(&mut self, rest: &str, dashed: bool) -> Result<String, String> {
        self.ensure_authority()?;
        let (units, tolerance) = self
            .history
            .authority
            .as_ref()
            .map(|a| a.doc.units())
            .ok_or("Units: no document")?;
        if dashed || !rest.trim().is_empty() || self.hud.chrome.is_none() {
            return Ok(self.units_typed(rest));
        }
        self.open_dialog(Dialog::units(units, tolerance), Purpose::Units);
        Ok(String::new())
    }

    /// Print: opens the Print dialog on the last printed settings (or the defaults
    /// for the document's units), choosing the active viewport.
    pub(super) fn print_command(&mut self) -> Result<String, String> {
        use narwhal_host_chrome::panels::print_dialog::{Print, PrintSettings};
        if self.hud.chrome.is_none() {
            return Err("Print: no Print dialog without the application window -- \
                        type \"Print <file name>\" (.pdf, .ai, .svg or .cdr)"
                .into());
        }
        let units = self
            .history
            .authority
            .as_ref()
            .map(|a| a.doc.units().0)
            .unwrap_or(2);
        let unit = unit_name(units).unwrap_or("Millimeters");
        let views: Vec<String> = self.scene.views.iter().map(|v| v.name.clone()).collect();
        let active = self
            .scene
            .views
            .get(self.scene.active)
            .map(|v| v.name.clone());
        let mut settings = self.print_settings.clone().unwrap_or_else(|| {
            // The first Print of a session opens on the preferences file's.
            let mut s = PrintSettings::new(unit, &views);
            if let Some(saved) = &self.print_saved {
                s.restore(saved);
            }
            s
        });
        // The View is contextual (Python restore_settings never restores it).
        if let Some(v) = active {
            settings.view = v;
        }
        self.open_dialog(
            Dialog::Print(Box::new(Print::new(settings, unit, views))),
            Purpose::Print,
        );
        self.print_preview_refresh();
        Ok(String::new())
    }

    /// ui._print_dialog_refresh: rebuilds the page the open Print dialog's settings
    /// print -- the preview IS this page -- and its status line, when the settings
    /// changed since the last build.
    pub(super) fn print_preview_refresh(&mut self) {
        use narwhal_host_chrome::panels::print_dialog::PreviewPage;
        let Some(Dialog::Print(p)) = self.hud.dialog.as_ref() else {
            return;
        };
        if p.preview_settings.as_ref() == Some(&p.settings) {
            return;
        }
        let s = p.settings.clone();
        let built = self.print_page(&s);
        let Some(Dialog::Print(p)) = self.hud.dialog.as_mut() else {
            return;
        };
        p.preview_settings = Some(s);
        match built {
            Ok(page) => {
                let note = page.notes.join("; ");
                p.message = format!(
                    "{} curve(s), {}{}",
                    page.strokes.len(),
                    p.page_text(page.width_mm, page.height_mm),
                    if note.is_empty() {
                        String::new()
                    } else {
                        format!(".  NOTE: {note}")
                    }
                );
                p.preview = Some(PreviewPage {
                    width_mm: page.width_mm,
                    height_mm: page.height_mm,
                    strokes: page
                        .strokes
                        .into_iter()
                        .map(|k| (k.beziers, k.rgb, k.width_mm))
                        .collect(),
                });
            }
            Err(e) => {
                p.message = e;
                p.preview = None;
            }
        }
    }

    /// Pointer and key input while a dialog is open (None: no dialog).
    pub(super) fn dialog_input(&mut self, input: DialogInput) -> Option<Changed> {
        let d = self.hud.dialog.as_mut()?;
        let outcome = d.event(&input, self.height as f64);
        if let Dialog::Keyboard(k) = d {
            if let Some(file) = k.take_request() {
                return Some(self.keymap_file(file));
            }
        }
        Some(self.dialog_outcome(outcome))
    }

    pub(super) fn dialog_key(&mut self, key: Key, mods: u32, text: &str) -> Option<Changed> {
        let rebuild = matches!(self.hud.dialog.as_ref()?, Dialog::Rebuild(_));
        let keyboard = matches!(self.hud.dialog.as_ref()?, Dialog::Keyboard(_));
        let shift = mods & MOD_SHIFT != 0;
        if rebuild {
            // P-H7: the Rebuild fields' clipboard and Shift-selection keys.
            let edit = if mods & crate::camera::MOD_CTRL != 0 {
                match key {
                    Key::A => Some(("select_all", String::new())),
                    Key::C => Some(("copy", String::new())),
                    Key::X => Some(("cut", String::new())),
                    Key::V => Some(("paste", self.clipboard.get().unwrap_or_default())),
                    _ => return Some(Changed::default()),
                }
            } else if shift {
                match key {
                    Key::Left => Some(("left", String::new())),
                    Key::Right => Some(("right", String::new())),
                    Key::Home => Some(("home", String::new())),
                    Key::End => Some(("end", String::new())),
                    _ => None,
                }
            } else {
                None
            };
            if let Some((kind, t)) = edit {
                let d = self.hud.dialog.as_mut()?;
                if let Some(c) = d.edit_key(kind, &t, shift) {
                    self.clipboard.set(c);
                }
                return Some(redraw());
            }
        }
        let k = match key {
            Key::Ret | Key::NumpadEnter => DialogKey::Enter,
            Key::Esc => DialogKey::Escape,
            Key::Tab => DialogKey::Tab {
                shift: mods & MOD_SHIFT != 0,
            },
            Key::Left => DialogKey::Left,
            Key::Right => DialogKey::Right,
            Key::BackSpace => DialogKey::Backspace,
            Key::Up if keyboard => DialogKey::Up,
            Key::Down if keyboard => DialogKey::Down,
            Key::Del if keyboard => DialogKey::Delete,
            Key::Del if rebuild => DialogKey::Delete,
            Key::Home if rebuild => DialogKey::Home,
            Key::End if rebuild => DialogKey::End,
            Key::Up if rebuild => DialogKey::Up,
            Key::Down if rebuild => DialogKey::Down,
            _ => match text.chars().next() {
                Some(c) if !c.is_control() => DialogKey::Char(c),
                _ => return Some(Changed::default()),
            },
        };
        self.dialog_input(DialogInput::Key(k))
    }

    fn dialog_outcome(&mut self, outcome: Outcome) -> Changed {
        if outcome == Outcome::Pending {
            self.print_preview_refresh();
            return redraw();
        }
        if let (Some(Purpose::Viewport(k)), Outcome::Viewport(edit)) =
            (&self.dialog_purpose, &outcome)
        {
            return self.viewport_props_ok(*k, edit);
        }
        // The Print dialog's settings as they stand: closing remembers them too
        // (ui.close_print_dialog saves 'print_settings' on every close).
        let print_state = match self.hud.dialog.as_ref() {
            Some(Dialog::Print(p)) => Some(p.settings.clone()),
            _ => None,
        };
        self.hud.dialog = None;
        let purpose = self.dialog_purpose.take();
        match (purpose, outcome) {
            (Some(Purpose::StatusTolerance), Outcome::Value(v)) => {
                let mut c = self.status_tolerance_pick(v.trim());
                c.redraw = true;
                c
            }
            (Some(Purpose::Unsaved), Outcome::Answer(a)) => {
                let word = match a {
                    Answer::Yes => "yes",
                    Answer::No => "no",
                    Answer::Cancel => "cancel",
                };
                let mut c = self.doc_prompt_input(word);
                c.redraw = true;
                c
            }
            (Some(Purpose::Units), Outcome::Units { units, tolerance }) => {
                let now = self.history.authority.as_ref().map(|a| a.doc.units().0);
                if now == Some(units) {
                    return self.apply_units(units, false, tolerance);
                }
                let to = unit_name(units).unwrap_or("the new units");
                self.open_dialog(
                    Dialog::question(
                        &format!("Scale the model to {to}?"),
                        "Yes scales every object by the unit conversion; \
                         No keeps the numbers as they are.",
                    ),
                    Purpose::UnitsScale { units, tolerance },
                );
                redraw()
            }
            (Some(Purpose::UnitsScale { units, tolerance }), Outcome::Answer(a)) => match a {
                Answer::Yes => self.apply_units(units, true, tolerance),
                Answer::No => self.apply_units(units, false, tolerance),
                Answer::Cancel => {
                    self.hud.cmd.message("Units: cancelled");
                    redraw()
                }
            },
            (Some(Purpose::LibraryReplace(path)), Outcome::Answer(Answer::Yes)) => {
                self.library_import_package(&path, true)
            }
            (Some(Purpose::LibraryReplace(_)), _) => redraw(),
            (Some(Purpose::Rebuild), Outcome::Rebuild(d)) => self.rebuild_answer(Some(d)),
            (Some(Purpose::Rebuild), _) => self.rebuild_answer(None),
            (Some(Purpose::Print), Outcome::Print(s)) => {
                let msg = self.print_to_file(&s);
                self.remember_print_settings(s);
                self.hud.cmd.message(msg);
                redraw()
            }
            (Some(Purpose::Print), _) => {
                if let Some(s) = print_state {
                    self.remember_print_settings(s);
                }
                redraw()
            }
            (Some(Purpose::LayerColor(row)), Outcome::Color(c)) => self.set_layer_color(row, c),
            (
                Some(Purpose::Options),
                Outcome::Options {
                    minutes,
                    keep,
                    gizmo,
                    gizmo_all_panes,
                    compact,
                    labels,
                },
            ) => {
                let m = self.apply_options(minutes, keep);
                self.hud.cmd.message(m);
                self.set_view_gizmo(gizmo);
                self.set_view_gizmo_all_panes(gizmo_all_panes);
                self.set_layout_preset(compact, labels);
                redraw()
            }
            (Some(Purpose::Options), Outcome::Keyboard) => self.keyboard_open(),
            (Some(Purpose::Keyboard), Outcome::Keymap(k)) => self.apply_keymap(*k),
            (Some(Purpose::Viewport(_)), _) => {
                self.hud.cmd.message("ViewportProperties: cancelled");
                redraw()
            }
            (Some(Purpose::Units), _) => {
                self.hud.cmd.message("Units: cancelled");
                redraw()
            }
            _ => redraw(),
        }
    }

    /// Keeps the Print settings for the next Print and in the preferences file
    /// (`print_settings`, restored on the next session).
    fn remember_print_settings(
        &mut self,
        s: narwhal_host_chrome::panels::print_dialog::PrintSettings,
    ) {
        self.print_saved = Some(s.to_saved());
        self.print_settings = Some(s);
        self.save_prefs_quietly();
    }

    /// print_commands.PrintCmd.execute: `Print <file name>` prints the active viewport
    /// with the command's defaults (Letter Landscape, Viewport, Fit, PrintColor,
    /// 0.13 mm, CorelDRAW 15), the format from the extension (.pdf when none).
    pub(super) fn print_typed(&mut self, typed: &std::path::Path) -> String {
        use narwhal_host_chrome::panels::print_dialog::{PrintSettings, DESTINATIONS};
        let text = typed.to_string_lossy();
        let text = text.trim().trim_matches('"');
        let expanded = match (text.strip_prefix('~'), std::env::var_os("HOME")) {
            (Some(rest), Some(h)) if rest.is_empty() || rest.starts_with('/') => {
                format!("{}{rest}", h.to_string_lossy())
            }
            _ => text.to_string(),
        };
        let mut path = std::path::PathBuf::from(expanded);
        if path.is_relative() {
            if let Ok(cwd) = std::env::current_dir() {
                path = cwd.join(path);
            }
        }
        let ext = match path.extension().and_then(|e| e.to_str()) {
            None => {
                path.set_extension("pdf");
                ".pdf".to_string()
            }
            Some(e) => format!(".{}", e.to_lowercase()),
        };
        if ext == ".dxf" {
            return "Print: DXF output is not implemented in the native host yet -- \
                    print .pdf, .ai, .svg or .cdr"
                .into();
        }
        let Some(destination) = DESTINATIONS.iter().position(|d| d.1 == ext) else {
            return format!(
                "Print writes .pdf, .ai, .svg, .dxf or .cdr -- not {ext}. \
                 (Paper printers are not implemented yet.)"
            );
        };
        let dir = path.parent().unwrap_or(std::path::Path::new("/"));
        if !dir.is_dir() {
            return format!("the folder '{}' does not exist", dir.display());
        }
        let units = self
            .history
            .authority
            .as_ref()
            .map(|a| a.doc.units().0)
            .unwrap_or(2);
        let unit = unit_name(units).unwrap_or("Millimeters");
        let active: Vec<String> = self
            .scene
            .views
            .get(self.scene.active)
            .map(|v| vec![v.name.clone()])
            .unwrap_or_default();
        let mut s = PrintSettings::new(unit, &active);
        s.destination = destination;
        let page = match self.print_page(&s) {
            Ok(p) => p,
            Err(e) => return format!("Print: {e}"),
        };
        let title = path
            .file_stem()
            .map(|t| t.to_string_lossy().into_owned())
            .unwrap_or_default();
        if let Err(e) = super::print_out::write_page(&path, &page, &title, &s.cdr_version) {
            return format!("Print: {e}");
        }
        let (uname, abbr, k) = page.unit;
        let digits = if uname == "Millimeters" { 1 } else { 2 };
        let show = |mm: f64| {
            let f = 10f64.powi(digits);
            let v = (mm / k * f).round() / f;
            format!("{v}")
        };
        let fit = ext != ".cdr";
        let mut msg = format!(
            "Printed {} curve(s) to {} -- {} {} ({} x {} {abbr}), {}, {}",
            page.strokes.len(),
            path.display(),
            s.size,
            s.orientation,
            show(page.width_mm),
            show(page.height_mm),
            s.area,
            if fit { "fit to page" } else { "1:1" },
        );
        if fit {
            msg += &format!(
                " (= {} {abbr} on paper per model unit)",
                super::measure::fmt_g(page.scale / k, 6)
            );
        }
        match ext.as_str() {
            ".cdr" => msg += ", native CorelDRAW v15 (2015/X7 compatible)",
            ".svg" => msg += &format!(", SVG in {}", uname.to_lowercase()),
            _ => {}
        }
        let notes: Vec<String> = page
            .notes
            .iter()
            .cloned()
            .chain(page.approximation_note(&ext))
            .collect();
        if !notes.is_empty() {
            msg += &format!(". NOTE: {}", notes.join("; "));
        }
        msg
    }

    /// export_commands._export_2d: `ids` (the selection) as a 2-D page of the ACTIVE
    /// parallel viewport at 1:1 on a page the size of the drawing (Drawing, Extents,
    /// PrintColor), through Print's pipeline, written as .pdf, .ai, .svg or .cdr
    /// (`cdr_version` "15" or "17"). Circles and arcs are exact SVG arcs; PDF, AI and
    /// CDR carry rational spans as cubics within 0.001 mm, NAMED in the message.
    pub(crate) fn export_2d(
        &mut self,
        path: &std::path::Path,
        cdr_version: &str,
    ) -> Result<String, String> {
        use narwhal_host_chrome::panels::print_dialog::{PrintSettings, DESTINATIONS};
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{}", e.to_lowercase()))
            .unwrap_or_default();
        let destination = DESTINATIONS
            .iter()
            .position(|d| d.1 == ext)
            .ok_or_else(|| {
                format!(
                    "{}: 2-D export writes .pdf, .ai, .svg or .cdr",
                    path.display()
                )
            })?;
        let units = self
            .history
            .authority
            .as_ref()
            .map(|a| a.doc.units().0)
            .unwrap_or(2);
        let unit = unit_name(units).unwrap_or("Millimeters");
        let active: Vec<String> = self
            .scene
            .views
            .get(self.scene.active)
            .map(|v| vec![v.name.clone()])
            .unwrap_or_default();
        let mut s = PrintSettings::new(unit, &active);
        s.destination = destination;
        s.cdr_version = cdr_version.to_string();
        s.size = "Drawing".into();
        s.area = "Extents".into();
        s.scale = "1:1".into();
        s.color = "PrintColor".into();
        s.selected_only = true;
        if self
            .scene
            .views
            .get(self.scene.active)
            .is_some_and(|v| !v.camera.parallel)
        {
            return Err(
                "a 2-D export of a PERSPECTIVE view cannot preserve scale -- \
                        export from Top, Front, Right or another parallel view"
                    .into(),
            );
        }
        let page = self.print_page(&s)?;
        if page.strokes.is_empty() {
            return Err("nothing in the export prints as curves".into());
        }
        let title = path
            .file_stem()
            .map(|t| t.to_string_lossy().into_owned())
            .unwrap_or_default();
        super::print_out::write_page(path, &page, &title, cdr_version)?;
        let (uname, abbr, k) = page.unit;
        // print2d.PAPER_DIGITS[unit] - 2 decimals.
        let digits = match uname {
            "Centimeters" => 3,
            "Inches" => 4,
            _ => 2,
        };
        let mut msg = format!(
            "Exported {} curve(s) to {} at 1:1 ({:.digits$} x {:.digits$} {abbr})",
            page.strokes.len(),
            path.display(),
            page.width_mm / k,
            page.height_mm / k,
        );
        if ext == ".cdr" {
            msg += if cdr_version == "17" {
                " as native CorelDRAW v17 (2017 compatible)"
            } else {
                " as native CorelDRAW v15 (2015/X7 compatible)"
            };
        }
        let notes: Vec<String> = page
            .notes
            .iter()
            .cloned()
            .chain(page.approximation_note(&ext))
            .collect();
        if !notes.is_empty() {
            msg += &format!(". NOTE: {}", notes.join("; "));
        }
        Ok(msg)
    }

    /// ui.print_dialog_print: lays the page out, asks for the file (or takes
    /// `print_target`), and writes it. The message for the command line.
    fn print_to_file(
        &mut self,
        s: &narwhal_host_chrome::panels::print_dialog::PrintSettings,
    ) -> String {
        let page = match self.print_page(s) {
            Ok(p) => p,
            Err(e) => return format!("Print: {e}"),
        };
        let ext = s.extension();
        let path = match self.print_target.take() {
            Some(p) => p,
            None => match super::ask_print_path(
                self.file_chooser,
                s.destination,
                &self.print_start(ext),
            ) {
                super::Chosen::Path(p) => p,
                super::Chosen::Cancelled => return "Print cancelled".into(),
                super::Chosen::Unavailable => {
                    return "No file dialog is available -- close this and use the \
                            Print command's typed file name"
                        .into()
                }
            },
        };
        let path = if path.extension().is_none() {
            path.with_extension(&ext[1..])
        } else {
            path
        };
        let title = path
            .file_stem()
            .map(|t| t.to_string_lossy().into_owned())
            .unwrap_or_default();
        match super::print_out::write_page(&path, &page, &title, &s.cdr_version) {
            Ok(_) => {
                let mut msg = format!(
                    "Printed {} curve(s) to {}",
                    page.strokes.len(),
                    path.display()
                );
                let notes: Vec<String> = page
                    .notes
                    .iter()
                    .cloned()
                    .chain(page.approximation_note(ext))
                    .collect();
                if !notes.is_empty() {
                    msg += &format!(". NOTE: {}", notes.join("; "));
                }
                msg
            }
            Err(e) => format!("Print: {e}"),
        }
    }

    /// The Print file dialog's starting file: the document's name (or Untitled) with
    /// the printer's extension, beside the document.
    fn print_start(&self, ext: &str) -> std::path::PathBuf {
        let doc = self.history.authority.as_ref().and_then(|a| a.doc.path());
        let stem = doc
            .and_then(|p| p.file_stem())
            .map_or("Untitled".into(), |n| n.to_string_lossy().into_owned());
        let dir = doc
            .and_then(|p| p.parent())
            .map(std::path::Path::to_path_buf)
            .unwrap_or_default();
        dir.join(format!("{stem}{ext}"))
    }

    /// Sets the unit system (scaling the geometry with `scale`) and the tolerance in one
    /// Undo step.
    pub(super) fn apply_units(&mut self, units: u32, scale: bool, tolerance: f64) -> Changed {
        let done = self.commit_units(units, scale, tolerance);
        let name = unit_name(units).unwrap_or("?");
        self.hud.cmd.message(match done {
            Ok(f) if f != 1.0 => {
                format!("Units: {name}, tolerance {tolerance}; the model was scaled by {f}")
            }
            Ok(_) => format!("Units: {name}, tolerance {tolerance}"),
            Err(e) => format!("Units: {e}"),
        });
        self.sync();
        Changed {
            redraw: true,
            geometry: false,
            upload: true,
        }
    }

    /// Unit system (scaling with `scale`) and tolerance in ONE Undo step; the factor.
    pub(super) fn commit_units(
        &mut self,
        units: u32,
        scale: bool,
        tolerance: f64,
    ) -> Result<f64, String> {
        self.commit_units_custom(units, scale, None, None, tolerance)
    }

    /// `commit_units` with a custom unit's metres per unit and name (unit code 11).
    pub(super) fn commit_units_custom(
        &mut self,
        units: u32,
        scale: bool,
        meters_per_custom: Option<f64>,
        custom_name: Option<&str>,
        tolerance: f64,
    ) -> Result<f64, String> {
        let done = self.ensure_authority().and_then(|()| {
            let a = self.history.authority.as_mut().expect("set above");
            let mut t = a.doc.begin("Units");
            let r = t
                .set_unit_system(units, scale, meters_per_custom, custom_name)
                .and_then(|f| t.set_tolerance(tolerance).map(|()| f));
            match r {
                Ok(f) => {
                    t.commit();
                    Ok(f)
                }
                Err(e) => {
                    t.cancel();
                    Err(e.message().to_string())
                }
            }
        });
        let done = done.and_then(|f| {
            self.history.refresh_all(&mut self.scene.doc)?;
            Ok(f)
        });
        self.scene.rebuild();
        done
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::typed;
    use super::*;
    use crate::document::Document;
    use crate::render::Mode;
    use crate::Scene;

    fn mono(t: &str, _: f64) -> f64 {
        t.chars().count() as f64 * 7.0
    }

    fn app() -> App {
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        a
    }

    fn keys(a: &mut App, s: &str) {
        for c in s.chars() {
            a.key(Key::Other, 0, &c.to_string());
        }
    }

    fn print_point(a: &mut App, name: &str) -> (f64, f64) {
        use narwhal_host_chrome::Dialog;
        a.hud.encode(a.width, a.height, &mut mono).unwrap();
        let Some(Dialog::Print(p)) = a.hud.dialog.as_ref() else {
            panic!("the Print dialog");
        };
        p.point_of(name).unwrap_or_else(|| panic!("{name} drawn"))
    }

    fn print_click(a: &mut App, name: &str) {
        let (x, y) = print_point(a, name);
        a.press_with(x, y, false, false);
        a.release(x, y);
    }

    fn print_scratch(label: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("nh-print-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Makes the Top view the active one (Print prints the active viewport).
    fn activate_top(a: &mut App) {
        a.scene.active = a.scene.views.iter().position(|v| v.name == "Top").unwrap();
    }

    /// Independent SVG 1.1 F.6.5 centre of one `A rx ry rot large sweep x y` from `from`.
    fn svg_arc_centre(from: [f64; 2], a: &[f64; 7]) -> [f64; 2] {
        let [rx, ry, rot, large, sweep, x, y] = *a;
        let (c, s) = (rot.to_radians().cos(), rot.to_radians().sin());
        let (dx, dy) = ((from[0] - x) / 2.0, (from[1] - y) / 2.0);
        let (x1, y1) = (c * dx + s * dy, -s * dx + c * dy);
        let num = (rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1).max(0.0);
        let mut co = (num / (rx * rx * y1 * y1 + ry * ry * x1 * x1)).sqrt();
        if (large != 0.0) == (sweep != 0.0) {
            co = -co;
        }
        let (cxp, cyp) = (co * rx * y1 / ry, -co * ry * x1 / rx);
        [
            c * cxp - s * cyp + (from[0] + x) / 2.0,
            s * cxp + c * cyp + (from[1] + y) / 2.0,
        ]
    }

    /// Export (#1139) is the app's export_commands._export_2d: the active parallel view
    /// at 1:1 on a page the size of the drawing. A circle (r 10 at (5, 7)) and a line
    /// from x -20 to 30 make a 50 x 20 mm page with the circle's centre at SVG (25, 10);
    /// SVG writes the circle as four EXACT arcs (radius 10 and every arc's own F.6 centre
    /// at (25, 10) to 1e-9 -- a wrong sweep flag mirrors the centre); PDF names its
    /// cubic approximation; CDR writes v15 by default and v17 with CDRVersion=17 (the
    /// app's option), which Import refuses by name; a perspective view is refused.
    #[test]
    fn export_2d_writes_exact_svg_arcs_and_names_approximations() {
        use super::super::tests::last;
        let dir = print_scratch("export2d");
        let mut a = app();
        activate_top(&mut a);
        typed(&mut a, "Circle\n5,7,0\n10\n");
        typed(&mut a, "Line\n-20,0,0\n30,0,0\n");
        typed(&mut a, "SelAll\n");
        let svg = dir.join("c.svg");
        typed(&mut a, &format!("Export {}\n", svg.display()));
        let msg = last(&a);
        assert_eq!(
            msg,
            format!(
                "Exported 2 curve(s) to {} at 1:1 (50.00 x 20.00 mm)",
                svg.display()
            )
        );
        let text = std::fs::read_to_string(&svg).unwrap();
        assert!(
            text.contains("width=\"50.0000mm\" height=\"20.0000mm\""),
            "{text}"
        );
        let d = text
            .split("d=\"")
            .skip(1)
            .map(|p| p.split('"').next().unwrap())
            .find(|d| d.contains(" A "))
            .unwrap_or_else(|| panic!("no exact arc path: {text}"));
        let t: Vec<&str> = d.split_whitespace().collect();
        assert_eq!(t[0], "M");
        let mut from = [t[1].parse::<f64>().unwrap(), t[2].parse::<f64>().unwrap()];
        let mut arcs = 0;
        let mut i = 3;
        while i < t.len() && t[i] == "A" {
            let v: Vec<f64> = t[i + 1..i + 8].iter().map(|x| x.parse().unwrap()).collect();
            let a7: [f64; 7] = v.try_into().unwrap();
            assert!(
                (a7[0] - 10.0).abs() < 1e-9 && (a7[1] - 10.0).abs() < 1e-9,
                "{d}"
            );
            let c = svg_arc_centre(from, &a7);
            assert!(
                (c[0] - 25.0).abs() < 1e-9 && (c[1] - 10.0).abs() < 1e-9,
                "{c:?} {d}"
            );
            assert!(((from[0] - 25.0).hypot(from[1] - 10.0) - 10.0).abs() < 1e-9);
            from = [a7[5], a7[6]];
            arcs += 1;
            i += 8;
        }
        assert_eq!(arcs, 4, "{d}");
        // PDF: no exact conic -- named.
        let pdf = dir.join("c.pdf");
        typed(&mut a, &format!("Export {}\n", pdf.display()));
        let msg = last(&a);
        assert!(
            msg.starts_with(&format!("Exported 2 curve(s) to {} at 1:1", pdf.display())),
            "{msg}"
        );
        assert!(msg.contains("APPROXIMATE: 4 rational span(s)"), "{msg}");
        assert!(std::fs::read(&pdf).unwrap().starts_with(b"%PDF-1.4"));
        // CDR v15 (default) and v17.
        let cdr = dir.join("c.cdr");
        typed(&mut a, &format!("Export {}\n", cdr.display()));
        let msg = last(&a);
        assert!(
            msg.contains("as native CorelDRAW v15 (2015/X7 compatible)"),
            "{msg}"
        );
        assert!(msg.contains("APPROXIMATE: 4 rational span(s)"), "{msg}");
        let bytes = std::fs::read(&cdr).unwrap();
        assert!(bytes.starts_with(b"PK"));
        assert_eq!(
            narwhal_cdr_multiversion::reopen(&bytes).map(|r| r.0),
            Err("UNSUPPORTED_VERSION:15".into())
        );
        let cdr17 = dir.join("c17.cdr");
        typed(
            &mut a,
            &format!("Export CDRVersion=17 {}\n", cdr17.display()),
        );
        let msg = last(&a);
        assert!(msg.contains("as native CorelDRAW v17"), "{msg}");
        assert_eq!(
            narwhal_cdr_multiversion::reopen(&std::fs::read(&cdr17).unwrap()),
            Ok((17, 2))
        );
        typed(
            &mut a,
            &format!("Export CDRVersion=16 {}\n", dir.join("x.cdr").display()),
        );
        assert!(
            last(&a).contains("CDRVersion must be 15 or 17"),
            "{}",
            last(&a)
        );
        assert!(!dir.join("x.cdr").exists());
        // Perspective: refused, nothing written.
        a.scene.active = a
            .scene
            .views
            .iter()
            .position(|v| !v.camera.parallel)
            .unwrap();
        let p = dir.join("p.svg");
        typed(&mut a, &format!("Export {}\n", p.display()));
        assert!(
            last(&a).contains("PERSPECTIVE view cannot preserve scale"),
            "{}",
            last(&a)
        );
        assert!(!p.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Print (#1134): the dialog returns its typed settings to the command, which
    /// writes the page (ui.print_dialog_print). Close and Esc change no document and
    /// no Undo, but keep the settings as they stand (ui.close_print_dialog remembers
    /// them on every close); the next Print opens on them.
    #[test]
    fn the_print_dialog_writes_the_file_and_close_keeps_the_settings() {
        use narwhal_host_chrome::Dialog;
        let dir = print_scratch("svg");
        let mut a = app();
        activate_top(&mut a);
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        let undos = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let n = undos(&a);
        let before = a.scene.doc.objects[0].geometry.clone();
        typed(&mut a, "Print\n");
        assert!(a.dialog_open(), "{:?}", a.hud.cmd.transcript());
        assert_eq!(a.hud.dialog.as_ref().unwrap().heading(), "Print");
        // Choose SVG, then Close: the choice is kept, nothing else changes.
        print_click(&mut a, "destination");
        print_click(&mut a, "item:3");
        print_click(&mut a, "Close");
        assert!(!a.dialog_open());
        assert_eq!(a.print_settings.as_ref().map(|s| s.destination), Some(3));
        assert_eq!(undos(&a), n);
        assert_eq!(a.scene.doc.objects[0].geometry, before);
        // Esc closes too, keeping the settings.
        typed(&mut a, "Print\n");
        print_click(&mut a, "destination");
        print_click(&mut a, "item:0");
        a.key(Key::Esc, 0, "");
        a.key(Key::Esc, 0, "");
        assert!(!a.dialog_open());
        assert_eq!(a.print_settings.as_ref().map(|s| s.destination), Some(0));
        // Print: SVG, written to the file.
        let file = dir.join("plan");
        a.print_target = Some(file.clone());
        typed(&mut a, "Print\n");
        print_click(&mut a, "destination");
        print_click(&mut a, "item:3");
        print_click(&mut a, "Print");
        assert!(!a.dialog_open());
        let s = a.print_settings.clone().expect("Print answers");
        assert_eq!(s.extension(), ".svg");
        assert_eq!(undos(&a), n, "printing changes no document");
        let written = dir.join("plan.svg");
        let said = a.hud.cmd.transcript().join("\n");
        assert!(
            said.contains(&format!("Printed 1 curve(s) to {}", written.display())),
            "{said}"
        );
        let svg = std::fs::read_to_string(&written).expect("the SVG is written");
        assert!(
            svg.contains("width=\"279.4000mm\""),
            "Letter landscape: {svg}"
        );
        assert_eq!(svg.matches("<path").count(), 1, "{svg}");
        // The next Print opens on them, on the active view.
        typed(&mut a, "Print\n");
        let Some(Dialog::Print(p)) = a.hud.dialog.as_ref() else {
            panic!("the Print dialog");
        };
        assert_eq!(p.settings.destination, 3, "reopens on the printed settings");
        assert_eq!(p.settings.view, "Top");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The page is the active parallel view at the chosen scale: a 100 mm line printed
    /// 1:1 from Top is 100 mm on the PDF page (283.4646 pt); a circle prints as its
    /// exact cubic arcs; a perspective view is refused with the Python message and
    /// writes nothing; a CorelDRAW v15 file is a CorelDRAW package.
    #[test]
    fn print_writes_pdf_cdr_and_refuses_perspective() {
        let dir = print_scratch("pdf");
        let mut a = app();
        activate_top(&mut a);
        typed(&mut a, "Line\n0,0,0\n100,0,0\n");
        typed(&mut a, "Circle\n0,50,0\n20\n");
        let mut s = narwhal_host_chrome::panels::print_dialog::PrintSettings::new(
            "Millimeters",
            &["Top".to_string()],
        );
        s.scale = "1:1".into();
        let page = a.print_page(&s).unwrap();
        assert_eq!(page.strokes.len(), 2);
        let line = page.strokes.iter().find(|k| k.beziers.len() == 1).unwrap();
        let [p0, .., p3] = line.beziers[0];
        assert!(
            ((p3[0] - p0[0]).abs() - 100.0).abs() < 1e-9,
            "{p0:?} {p3:?}"
        );
        let circle = page
            .strokes
            .iter()
            .find(|k| k.closed)
            .expect("closed circle");
        assert!(circle.beziers.len() >= 4, "{:?}", circle.beziers.len());
        let file = dir.join("plan.pdf");
        super::super::print_out::write_page(&file, &page, "plan", "15").unwrap();
        let pdf = std::fs::read(&file).unwrap();
        assert!(pdf.starts_with(b"%PDF-1.4"));
        let cdr = dir.join("plan.cdr");
        super::super::print_out::write_page(&cdr, &page, "plan", "15").unwrap();
        let bytes = std::fs::read(&cdr).unwrap();
        assert!(bytes.starts_with(b"PK"), "a CorelDRAW package");
        // Version 17: the bundled helper's writer, reopened strictly as v17 with both
        // strokes (embedded_cdr.write_v17).
        let v17 = dir.join("plan17.cdr");
        super::super::print_out::write_page(&v17, &page, "plan", "17").unwrap();
        let bytes = std::fs::read(&v17).unwrap();
        assert_eq!(narwhal_cdr_multiversion::reopen(&bytes), Ok((17, 2)));
        assert_eq!(
            narwhal_cdr_multiversion::reopen(&std::fs::read(&cdr).unwrap()).map(|r| r.0),
            Err("UNSUPPORTED_VERSION:15".into()),
            "version 15 stays the v15 writer"
        );
        // Perspective: refused, nothing written.
        a.scene.active = a
            .scene
            .views
            .iter()
            .position(|v| !v.camera.parallel)
            .unwrap();
        let mut p = s.clone();
        p.view = a.scene.views[a.scene.active].name.clone();
        let e = a.print_page(&p).unwrap_err();
        assert!(e.contains("PERSPECTIVE view is not implemented"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Exact solids print their OCCT hidden-line outlines (bridge.visible_outline_curves):
    /// from Top a cylinder is one round circle (curved Beziers on its radius, not a
    /// polygon) and a box its 20 x 20 rectangle; from Front the cylinder is its
    /// 20 x 20 silhouette. No "edges only" note.
    #[cfg(feature = "exact")]
    #[test]
    fn print_draws_exact_outlines_of_a_box_and_a_cylinder() {
        let mut a = app();
        activate_top(&mut a);
        typed(&mut a, "Cylinder\n0,0,0\n10\n20\n");
        typed(&mut a, "Box\n30,-10,0\n50,10,0\n10\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "{:?}", a.hud.cmd.transcript());
        let mut s = narwhal_host_chrome::panels::print_dialog::PrintSettings::new(
            "Millimeters",
            &["Top".to_string(), "Front".to_string()],
        );
        s.scale = "1:1".into();
        s.view = "Top".into();
        let page = a.print_page(&s).unwrap();
        assert!(page.notes.is_empty(), "{:?}", page.notes);
        let pts = |k: &narwhal_pure_core::vector_export::PageStroke| -> Vec<[f64; 2]> {
            k.beziers.iter().flatten().copied().collect()
        };
        let minx = page
            .strokes
            .iter()
            .flat_map(pts)
            .map(|p| p[0])
            .fold(f64::INFINITY, f64::min);
        let (cyl, bx): (Vec<_>, Vec<_>) = page
            .strokes
            .iter()
            .partition(|k| pts(k).iter().all(|p| p[0] < minx + 25.0));
        // The cylinder from Top: its circle, curved, every point on the radius.
        let all: Vec<[f64; 2]> = cyl.iter().flat_map(|k| pts(k)).collect();
        assert!(!all.is_empty());
        let c = [minx + 10.0, {
            let ys: Vec<f64> = all.iter().map(|p| p[1]).collect();
            (ys.iter().cloned().fold(f64::INFINITY, f64::min)
                + ys.iter().cloned().fold(f64::NEG_INFINITY, f64::max))
                / 2.0
        }];
        let mut segments = 0;
        for k in &cyl {
            for b in &k.beziers {
                segments += 1;
                for t in [0.25, 0.5, 0.75] {
                    let u = 1.0 - t;
                    let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                    let x: f64 = (0..4).map(|i| w[i] * b[i][0]).sum();
                    let y: f64 = (0..4).map(|i| w[i] * b[i][1]).sum();
                    let r = ((x - c[0]).powi(2) + (y - c[1]).powi(2)).sqrt();
                    assert!((r - 10.0).abs() < 1e-2, "on the circle: r = {r}");
                }
            }
        }
        assert!(segments <= 32, "true arcs, not facets: {segments}");
        // The box from Top: its 20 x 20 outline.
        let bp: Vec<[f64; 2]> = bx.iter().flat_map(|k| pts(k)).collect();
        let ext = |v: &[[f64; 2]], i: usize| {
            let m = v.iter().map(|p| p[i]);
            m.clone().fold(f64::NEG_INFINITY, f64::max) - m.fold(f64::INFINITY, f64::min)
        };
        assert!((ext(&bp, 0) - 20.0).abs() < 1e-6 && (ext(&bp, 1) - 20.0).abs() < 1e-6);
        // From Front, the cylinder's silhouette is 20 wide and 20 tall.
        s.view = "Front".into();
        let page = a.print_page(&s).unwrap();
        assert!(page.notes.is_empty(), "{:?}", page.notes);
        let minx = page
            .strokes
            .iter()
            .flat_map(pts)
            .map(|p| p[0])
            .fold(f64::INFINITY, f64::min);
        let cyl: Vec<[f64; 2]> = page
            .strokes
            .iter()
            .flat_map(pts)
            .filter(|p| p[0] < minx + 25.0)
            .collect();
        assert!((ext(&cyl, 0) - 20.0).abs() < 1e-6, "{}", ext(&cyl, 0));
        assert!((ext(&cyl, 1) - 20.0).abs() < 1e-6, "{}", ext(&cyl, 1));
    }

    /// The dialog previews the page Print writes (ui._print_dialog_refresh): built on
    /// open with its status "N curve(s), W x H unit", rebuilt when a setting changes
    /// (Portrait swaps the page), the very strokes print_page lays out.
    #[test]
    fn the_print_dialog_previews_the_page() {
        use narwhal_host_chrome::Dialog;
        let mut a = app();
        activate_top(&mut a);
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        typed(&mut a, "Circle\n0,20,0\n5\n");
        typed(&mut a, "Print\n");
        let shown = |a: &App| match a.hud.dialog.as_ref() {
            Some(Dialog::Print(p)) => (p.preview.clone(), p.message.clone(), p.settings.clone()),
            _ => panic!("the Print dialog"),
        };
        let (pv, msg, s) = shown(&a);
        let pv = pv.expect("a preview on open");
        assert_eq!(msg, "2 curve(s), 279.4 x 215.9 mm");
        let page = a.print_page(&s).unwrap();
        let want: Vec<_> = page.strokes.iter().map(|k| k.beziers.clone()).collect();
        let got: Vec<_> = pv.strokes.iter().map(|k| k.0.clone()).collect();
        assert_eq!(got, want, "the preview is the printed page");
        print_click(&mut a, "orientation");
        print_click(&mut a, "item:1");
        let (pv, msg, _) = shown(&a);
        assert_eq!(msg, "2 curve(s), 215.9 x 279.4 mm");
        assert_eq!(pv.unwrap().width_mm, 215.9);
    }

    /// `Print <file name>` (print_commands.PrintCmd.execute): no dialog, the
    /// command's defaults, the format from the extension (.pdf added when none), the
    /// Python message; an unknown extension and a missing folder are refused.
    #[test]
    fn typed_print_writes_the_named_file() {
        let dir = print_scratch("typed");
        let mut a = app();
        activate_top(&mut a);
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        typed(&mut a, &format!("Print {}\n", dir.join("plan").display()));
        assert!(!a.dialog_open());
        let said = a.hud.cmd.transcript().join("\n");
        let pdf = dir.join("plan.pdf");
        assert!(
            said.contains(&format!(
                "Printed 1 curve(s) to {} -- Letter Landscape (279.4 x 215.9 mm), Viewport, \
                 fit to page (= ",
                pdf.display()
            )),
            "{said}"
        );
        assert!(std::fs::read(&pdf).unwrap().starts_with(b"%PDF-1.4"));
        typed(
            &mut a,
            &format!("Print \"{}\"\n", dir.join("p.svg").display()),
        );
        let said = a.hud.cmd.transcript().join("\n");
        assert!(said.contains(", SVG in millimeters"), "{said}");
        assert!(std::fs::read_to_string(dir.join("p.svg"))
            .unwrap()
            .contains("<path"));
        typed(&mut a, &format!("Print {}\n", dir.join("p.cdr").display()));
        let said = a.hud.cmd.transcript().join("\n");
        assert!(said.contains("1:1, native CorelDRAW v15"), "{said}");
        typed(&mut a, &format!("Print {}\n", dir.join("p.png").display()));
        let said = a.hud.cmd.transcript().join("\n");
        assert!(said.contains("not .png"), "{said}");
        typed(
            &mut a,
            &format!("Print {}\n", dir.join("no/p.pdf").display()),
        );
        let said = a.hud.cmd.transcript().join("\n");
        assert!(said.contains("does not exist"), "{said}");
        assert!(!dir.join("p.png").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Print settings live in the preferences file (`print_settings`): the next
    /// session's first Print opens on them, except the View (contextual).
    #[test]
    fn print_settings_persist_between_sessions() {
        use narwhal_host_chrome::Dialog;
        let dir = print_scratch("prefs");
        let f = dir.join("preferences.json");
        std::fs::write(&f, br#"{"theme":"dark"}"#).unwrap();
        let mut a = app();
        a.load_prefs(f.clone());
        typed(&mut a, "Print\n");
        print_click(&mut a, "destination");
        print_click(&mut a, "item:2");
        print_click(&mut a, "orientation");
        print_click(&mut a, "item:1");
        print_click(&mut a, "Close");
        a.wait_for_prefs_writer();
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
        assert_eq!(saved["print_settings"]["destination"], 2, "{saved}");
        assert_eq!(saved["theme"], "dark", "other keys kept");
        let mut b = app();
        b.load_prefs(f.clone());
        activate_top(&mut b);
        typed(&mut b, "Print\n");
        let Some(Dialog::Print(p)) = b.hud.dialog.as_ref() else {
            panic!("the Print dialog");
        };
        assert_eq!(
            p.settings.destination, 2,
            "restored from the preferences file"
        );
        assert_eq!(p.settings.orientation, "Portrait");
        assert_eq!(p.settings.view, "Top", "the View is the active one");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Units: a different unit system asks to scale; Yes scales the geometry, and the
    /// units and tolerance change in ONE Undo step. Esc cancels without a change.
    #[test]
    fn the_units_dialog_changes_units_and_tolerance() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        let doc = |a: &App| a.history.authority.as_ref().unwrap().doc.units();
        let (start, _) = doc(&a);
        assert_eq!(start, 2, "a new document is in millimeters");
        let undos = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let n = undos(&a);
        typed(&mut a, "Units\n");
        assert!(a.dialog_open());
        a.hud.encode(a.width, a.height, &mut mono).unwrap();
        // Esc: nothing changes.
        a.key(Key::Esc, 0, "");
        assert!(!a.dialog_open());
        assert_eq!(undos(&a), n);
        typed(&mut a, "Units\n");
        // Centimeters (one to the right of Millimeters), tolerance 0.005, Enter.
        a.key(Key::Right, 0, "");
        for _ in 0..8 {
            a.key(Key::BackSpace, 0, "");
        }
        keys(&mut a, "0.005");
        a.key(Key::Ret, 0, "");
        let heading = a
            .hud
            .dialog
            .as_ref()
            .expect("the scale question")
            .heading()
            .to_string();
        assert_eq!(heading, "Scale the model to Centimeters?");
        assert_eq!(undos(&a), n, "nothing changes before the answer");
        keys(&mut a, "y");
        assert!(!a.dialog_open());
        assert_eq!(doc(&a), (3, 0.005));
        assert_eq!(undos(&a), n + 1, "one Undo step");
        let crate::document::Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
            panic!("a curve");
        };
        let xmax = c
            .cvs
            .chunks(4)
            .map(|p| p[0] / p[3])
            .fold(f64::MIN, f64::max);
        assert!((xmax - 1.0).abs() < 1e-12, "10 mm is 1 cm: {xmax}");
        // Undo restores both.
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).0, 2);
    }

    /// P-H7: the Rebuild fields take Ctrl+A/C/X/V and Shift-selection; a pasted count
    /// is what OK rebuilds with.
    #[test]
    fn rebuild_fields_use_the_clipboard_and_selection() {
        use crate::camera::{MOD_CTRL, MOD_SHIFT};
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        a.scene.selected.clear();
        a.sync();
        let name = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("Rebuild\n{name}\n\n"));
        assert!(a.dialog_open());
        a.hud.encode(a.width, a.height, &mut mono).unwrap();
        // The point-count field has the focus: copy its whole text.
        a.key(Key::A, MOD_CTRL, "");
        a.key(Key::C, MOD_CTRL, "");
        let count = a.clipboard.get().expect("copied the count");
        assert!(count.parse::<i64>().is_ok(), "{count}");
        // Shift+Home selects back to the start; Ctrl+X cuts it to the clipboard.
        a.key(Key::End, 0, "");
        a.key(Key::Home, MOD_SHIFT, "");
        a.key(Key::X, MOD_CTRL, "");
        assert_eq!(a.clipboard.get().as_deref(), Some(count.as_str()), "cut");
        // Cut emptied the field: Left then a pasted "7" leaves exactly "7".
        a.key(Key::Left, 0, "");
        a.clipboard.set("7".into());
        a.key(Key::V, MOD_CTRL, "");
        a.key(Key::Ret, 0, "");
        assert!(!a.dialog_open());
        let crate::document::Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
            panic!("a curve");
        };
        assert_eq!(c.cvs.len() / 4, 7 + 3, "the pasted 7 points");
    }

    /// Rebuild with the window: the chosen curve opens the Rebuild dialog. Cancel (its
    /// button) ends the command with the document unchanged; OK returns the typed
    /// settings and the curve is rebuilt with them in ONE Undo step.
    #[test]
    fn the_rebuild_dialog_returns_its_settings_and_cancel_changes_nothing() {
        use crate::document::Geometry;
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        a.scene.selected.clear();
        a.sync();
        let name = a.scene.doc.objects[0].id_string();
        let before = a.scene.doc.objects[0].geometry.clone();
        let undos = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let n = undos(&a);
        typed(&mut a, &format!("Rebuild\n{name}\n\n"));
        assert!(a.dialog_open(), "{:?}", a.hud.cmd.transcript());
        assert_eq!(a.hud.dialog.as_ref().unwrap().heading(), "Rebuild");
        a.hud.encode(a.width, a.height, &mut mono).unwrap();
        // Cancel, by pointer: nothing changes and the command ends.
        let Some(narwhal_host_chrome::Dialog::Rebuild(r)) = a.hud.dialog.as_ref() else {
            panic!("the Rebuild dialog");
        };
        let (x, y) = r.point_of("cancel").expect("Cancel drawn");
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert!(!a.dialog_open());
        assert_eq!(undos(&a), n, "Cancel leaves no Undo step");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(
            a.scene.doc.objects[0].geometry, before,
            "Cancel changes nothing"
        );
        assert_eq!(a.prompt(), "Command:");
        // OK with Point count 7 typed into the dialog (not the circle's own 8).
        typed(&mut a, &format!("Rebuild\n{name}\n\n"));
        assert!(a.dialog_open());
        a.hud.encode(a.width, a.height, &mut mono).unwrap();
        a.key(Key::BackSpace, 0, "");
        a.key(Key::BackSpace, 0, "");
        keys(&mut a, "7");
        a.key(Key::Ret, 0, "");
        assert!(!a.dialog_open());
        assert_eq!(undos(&a), n + 1, "one Undo step");
        assert_eq!(a.scene.doc.objects.len(), 1, "Delete input is on");
        let Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
            panic!("a curve");
        };
        assert_eq!(c.order, 4, "degree 3");
        // The circle is periodic: 7 points plus `degree` wrapped CVs (its own count
        // would give 11, the default 10 would give 13).
        let count = c.cvs.len() / 4;
        assert_eq!(count, 7 + 3, "7 points asked: {count} CVs");
        assert!(a
            .hud
            .cmd
            .transcript()
            .join("\n")
            .contains("Rebuilt 1 curve(s)"));
    }

    /// Keyboard focus: while a dialog is open its keys go to the dialog, never to the
    /// command line; once it closes (OK or Cancel) typing goes to the command line.
    #[test]
    fn keyboard_focus_moves_into_a_dialog_and_back() {
        let mut a = app();
        typed(&mut a, "Units\n");
        assert!(a.dialog_open());
        let before = a.hud.cmd.text();
        keys(&mut a, "7");
        assert_eq!(
            a.hud.cmd.text(),
            before,
            "a dialog key never reaches the command line"
        );
        a.key(Key::Esc, 0, "");
        assert!(!a.dialog_open());
        keys(&mut a, "Li");
        assert_eq!(a.hud.cmd.text(), "Li", "focus is back on the command line");
        // OK (Enter on the unchanged units) also hands focus back.
        for _ in 0..2 {
            a.key(Key::BackSpace, 0, "");
        }
        typed(&mut a, "Units\n");
        a.key(Key::Ret, 0, "");
        assert!(!a.dialog_open());
        keys(&mut a, "Ci");
        assert_eq!(a.hud.cmd.text(), "Ci");
    }

    /// With the window, the unsaved-changes question is a dialog: its No discards and
    /// goes on (New), its Cancel keeps the document.
    #[test]
    fn the_unsaved_question_is_a_dialog() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        assert!(a.is_dirty());
        typed(&mut a, "New\n");
        let d = a.hud.dialog.as_ref().expect("the question");
        assert!(
            d.heading().starts_with("Save changes to Untitled?"),
            "{}",
            d.heading()
        );
        a.key(Key::Esc, 0, "");
        assert!(!a.dialog_open());
        assert_eq!(a.scene.doc.objects.len(), 1, "Cancel keeps the document");
        typed(&mut a, "New\n");
        keys(&mut a, "n");
        assert!(!a.dialog_open());
        assert!(a.scene.doc.objects.is_empty(), "No discards and goes on");
    }
}
