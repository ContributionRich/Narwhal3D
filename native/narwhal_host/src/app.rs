// SPDX-License-Identifier: GPL-3.0-or-later
//! The host's interaction state, shared by the window and the headless/scripted path:
//! keys and clicks in, document edits and a UI draw state out. No windowing here.

use crate::cmdline::PROMPT;
use crate::commands::{Effect, Runner, Step};
use crate::document::Geometry;
use crate::edit::{line_curve, History};
use crate::render::Mode;
use crate::snap::{self, Modes, Snapped};
use crate::tess::P3;
use crate::ui::{self, Action, Click, HostUi, Marks};
use crate::Scene;
use narwhal_command_core::engine::Input;
use narwhal_ui_core::grid_render::GridSettings;
use narwhal_ui_core::routing::Key;

/// Where copied text goes. The window uses the system clipboard when it can.
pub trait Clipboard {
    fn get(&mut self) -> Option<String>;
    fn set(&mut self, text: String);
}

/// In-process clipboard (headless runs, tests, or no system clipboard).
#[derive(Default)]
pub struct MemoryClipboard(pub Option<String>);

impl Clipboard for MemoryClipboard {
    fn get(&mut self) -> Option<String> {
        self.0.clone()
    }
    fn set(&mut self, text: String) {
        self.0 = Some(text);
    }
}

/// What the frame needs after an event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changed {
    pub redraw: bool,
    /// Document geometry changed: re-tessellate and re-upload.
    pub geometry: bool,
    /// Display mode or selection changed: re-upload colours.
    pub upload: bool,
}

pub struct App {
    pub scene: Scene,
    pub hud: HostUi,
    pub runner: Runner,
    pub history: History,
    pub mode: Mode,
    pub height: u32,
    pub clipboard: Box<dyn Clipboard>,
    cursor: Option<(f64, f64)>,
    lock: Option<P3>,
}

/// The host's own commands, ahead of the catalog. `SetDisplayMode` is Rhino's command;
/// its interactive `Mode=` prompt is not implemented, so the mode is given on the line.
fn host_command(line: &str) -> Option<Result<Mode, String>> {
    let mut words = line.split_whitespace();
    let name = words.next().unwrap_or("").trim_start_matches(['_', '-']);
    if !name.eq_ignore_ascii_case("SetDisplayMode") {
        return None;
    }
    let mode = words
        .next()
        .map(|m| m.trim_start_matches("Mode=").to_ascii_lowercase());
    Some(match mode.as_deref() {
        Some("wireframe") => Ok(Mode::Wireframe),
        Some("shaded") => Ok(Mode::Shaded),
        _ => Err("SetDisplayMode: type \"SetDisplayMode Wireframe\" or \"SetDisplayMode Shaded\" (the Mode prompt is not implemented yet)".into()),
    })
}

fn unit(v: P3) -> Option<P3> {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (n > 1e-12).then(|| v.map(|c| c / n))
}

impl App {
    pub fn new(scene: Scene, mode: Mode, height: u32) -> Self {
        let mut app = Self {
            scene,
            hud: HostUi::new(),
            runner: Runner::new(),
            history: History::default(),
            mode,
            height,
            clipboard: Box::new(MemoryClipboard::default()),
            cursor: None,
            lock: None,
        };
        app.sync();
        app
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.height = height;
        self.scene.camera.width = width as f64;
        self.scene.camera.height = ui::viewport_height(height) as f64;
        self.sync();
    }

    fn modes(&self) -> Modes {
        Modes {
            osnap: self.hud.flag("osnap"),
            grid: self.hud.flag("grid_snap"),
            ortho: self.hud.flag("ortho"),
            grid_spacing: GridSettings::default().spacing,
        }
    }

    /// The running command's previous point (Ortho / lock / rubber band reference).
    fn from(&self) -> Option<P3> {
        self.runner.preview_points().last().copied()
    }

    fn snapped(&self, x: f64, y: f64) -> Option<Snapped> {
        let in_view = y < self.scene.camera.height && x >= 0.0 && x < self.scene.camera.width;
        if !in_view {
            return None;
        }
        let from = self.runner.active_name().and(self.from());
        let lock = from.and(self.lock);
        snap::snap(
            &self.scene.camera,
            &self.scene.doc,
            x,
            y,
            self.modes(),
            from,
            lock,
        )
    }

    /// Recompute everything the UI shows from the current state.
    pub fn sync(&mut self) {
        let active = self.runner.active_name().is_some();
        self.hud.cmd.active = active;
        self.hud.prompt = self.runner.prompt().map(str::to_string);
        if !active {
            self.lock = None;
        }
        let text = self.hud.cmd.text();
        let completions = if active {
            Vec::new()
        } else {
            self.runner.completions(&text, ui::MAX_COMPLETIONS)
        };
        if completions != self.hud.completions {
            self.hud.highlight = 0;
            self.hud.completions = completions;
        }
        let cam = &self.scene.camera;
        let mut marks = Marks::default();
        for (k, o) in self.scene.doc.objects.iter().enumerate() {
            if let Geometry::Point(p) = o.geometry {
                if let Some(s) = snap::project(cam, p).filter(|s| s.1 < cam.height) {
                    let c = if self.scene.selected == Some(k as u32) {
                        crate::render::SELECTED.map(|v| v as f64)
                    } else {
                        o.color.map(|v| v as f64 / 255.0)
                    };
                    marks.points.push((s, c));
                }
            }
        }
        let snapped = self.cursor.and_then(|(x, y)| self.snapped(x, y));
        self.hud.set_coordinates(snapped.map(|s| s.point));
        if active {
            if let Some(s) = snapped {
                if let Some(k) = s.kind {
                    if let Some(p) = snap::project(cam, s.point) {
                        marks.snap = Some((p, k.label()));
                    }
                }
                if let Some(from) = self.from() {
                    if let (Some(a), Some(b)) =
                        (snap::project(cam, from), snap::project(cam, s.point))
                    {
                        marks.preview.push([a, b]);
                    }
                }
            }
        }
        self.hud.marks = marks;
    }

    fn log(&mut self, step: Step) -> Changed {
        let mut changed = Changed {
            redraw: true,
            ..Default::default()
        };
        for m in step.messages {
            self.hud.cmd.message(m);
        }
        if let Some(effect) = step.effect {
            let (geometry, label) = match effect {
                Effect::Point(p) => (Geometry::Point(p), "point"),
                Effect::Line(a, b) => (Geometry::Curve(line_curve(a, b)), "line"),
            };
            self.history.add(&mut self.scene.doc, geometry);
            changed.geometry = true;
            let next = self.runner.applied(label);
            let more = self.log(next);
            changed.upload |= more.upload;
        }
        changed
    }

    fn run_name(&mut self, line: &str) -> Changed {
        let mut changed = Changed {
            redraw: true,
            ..Default::default()
        };
        if let Some(result) = host_command(line) {
            match result {
                Ok(mode) => {
                    self.mode = mode;
                    changed.upload = true;
                }
                Err(msg) => self.hud.cmd.message(msg),
            }
            self.hud.cmd.set_last(line.trim());
            return changed;
        }
        let word = line.split_whitespace().next().unwrap_or("");
        if word.eq_ignore_ascii_case("undo") || word.eq_ignore_ascii_case("redo") {
            return self.undo(word.eq_ignore_ascii_case("redo"));
        }
        match self.runner.start(line) {
            Some(step) => {
                if let Some(name) = self.runner.active_name().map(str::to_string) {
                    self.hud.cmd.set_last(&name);
                }
                let c = self.log(step);
                changed.geometry |= c.geometry;
            }
            None => {
                let name = line.split_whitespace().next().unwrap_or(line);
                self.hud.cmd.message(format!("Unknown command: {name}"));
            }
        }
        changed
    }

    fn undo(&mut self, redo: bool) -> Changed {
        if let Some(name) = self.runner.active_name() {
            // MEASURED (ui.py UNDO/REDO): no document Undo from inside a running command.
            let msg = format!("{name} is running -- press Esc first");
            self.hud.cmd.message(msg);
            return Changed {
                redraw: true,
                ..Default::default()
            };
        }
        let done = if redo {
            self.history.redo(&mut self.scene.doc)
        } else {
            self.history.undo(&mut self.scene.doc)
        };
        // OURS: transcript wording.
        let msg = match (redo, done) {
            (false, true) => "Undo",
            (false, false) => "Nothing to undo",
            (true, true) => "Redo",
            (true, false) => "Nothing to redo",
        };
        self.hud.cmd.message(msg);
        self.scene.selected = None;
        Changed {
            redraw: true,
            geometry: done,
            upload: true,
        }
    }

    /// A key press. `mods` are ui_core routing modifier bits.
    pub fn key(&mut self, key: Key, mods: u32, text: &str) -> Changed {
        let action = self.hud.key(key, mods, text);
        let mut changed = match action {
            Action::None => return Changed::default(),
            Action::Redraw => Changed {
                redraw: true,
                ..Default::default()
            },
            Action::Run(line) => {
                if self.runner.active_name().is_some() {
                    let input = if line.is_empty() {
                        Input::Enter
                    } else {
                        Input::Text(&line)
                    };
                    let step = self.runner.feed(input);
                    self.log(step)
                } else if let Some(name) = self
                    .hud
                    .selected_completion()
                    .map(str::to_string)
                    .filter(|n| {
                        // Enter accepts the highlighted completion (ui.py SUBMIT) unless the
                        // line is already an exact name or carries arguments.
                        !line.contains(' ')
                            && self.runner.catalog().get(&line.to_lowercase()).is_none()
                            && !n.is_empty()
                    })
                {
                    self.run_name(&name)
                } else if line.is_empty() {
                    Changed::default()
                } else {
                    self.run_name(&line)
                }
            }
            Action::Cancel => {
                if self.runner.active_name().is_some() {
                    let step = self.runner.feed(Input::Cancel);
                    self.log(step)
                } else {
                    self.scene.selected = None;
                    Changed {
                        redraw: true,
                        upload: true,
                        ..Default::default()
                    }
                }
            }
            Action::Tab => self.tab(),
            Action::Clipboard(t) => {
                self.clipboard.set(t);
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
            Action::Paste => {
                if let Some(t) = self.clipboard.get() {
                    self.hud.cmd.paste(&t);
                }
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
            Action::Undo => self.undo(false),
            Action::Redo => self.undo(true),
        };
        if changed.geometry {
            self.scene.rebuild();
            changed.upload = true;
        }
        self.sync();
        changed.redraw = true;
        changed
    }

    /// Tab (MEASURED ui.py TAB): idle with text -> run the completion; during a point
    /// pick with nothing typed -> lock the direction from the previous point.
    fn tab(&mut self) -> Changed {
        let text = self.hud.cmd.text();
        if self.runner.active_name().is_none() {
            if text.trim().is_empty() {
                return Changed::default();
            }
            let name = self
                .hud
                .selected_completion()
                .map(str::to_string)
                .or_else(|| self.runner.resolve(&text));
            let Some(name) = name else {
                return Changed::default();
            };
            self.hud.cmd.clear();
            self.hud.cmd.message(format!("> {name}"));
            return self.run_name(&name);
        }
        if !text.trim().is_empty() {
            return Changed::default();
        }
        if self.lock.take().is_some() {
            self.hud.cmd.message("Direction lock off");
        } else if let (Some(from), Some(s)) = (
            self.from(),
            self.cursor.and_then(|(x, y)| self.snapped(x, y)),
        ) {
            self.lock = unit([0, 1, 2].map(|i| s.point[i] - from[i]));
            if self.lock.is_some() {
                self.hud.cmd.message("Direction locked");
            }
        }
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    pub fn cursor(&mut self, x: f64, y: f64) -> Changed {
        self.cursor = Some((x, y));
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// Left click at frame pixel (x, y).
    pub fn click(&mut self, x: f64, y: f64) -> Changed {
        self.cursor = Some((x, y));
        let mut changed = match self.hud.click(x, y, self.height) {
            Click::Band => Changed {
                redraw: true,
                ..Default::default()
            },
            Click::Option(tok) => {
                let step = self.runner.feed(Input::Text(&tok));
                self.log(step)
            }
            Click::Completion(name) => {
                self.hud.cmd.clear();
                self.hud.cmd.message(format!("> {name}"));
                self.run_name(&name)
            }
            Click::Viewport if self.runner.active_name().is_some() => match self.snapped(x, y) {
                Some(s) => {
                    let step = self.runner.feed(Input::Point(s.point));
                    self.log(step)
                }
                None => Changed::default(),
            },
            Click::Viewport => {
                let hit = if self.mode == Mode::Wireframe {
                    crate::pick::pick(
                        &self.scene.camera,
                        &Default::default(),
                        &self.scene.wires,
                        x,
                        y,
                    )
                } else {
                    self.scene.pick(x, y)
                };
                self.scene.selected = hit.map(|p| p.object);
                Changed {
                    redraw: true,
                    upload: true,
                    ..Default::default()
                }
            }
        };
        if changed.geometry {
            self.scene.rebuild();
            changed.upload = true;
        }
        self.sync();
        changed.redraw = true;
        changed
    }

    /// Scripted input: `text` typed (`\n` is Enter, `\t` Tab, `\x1b` Esc).
    pub fn type_text(&mut self, text: &str) -> Changed {
        let mut all = Changed::default();
        for ch in text.chars() {
            let (key, t) = match ch {
                '\n' => (Key::Ret, String::new()),
                '\t' => (Key::Tab, String::new()),
                '\u{1b}' => (Key::Esc, String::new()),
                ' ' => (Key::Space, " ".into()),
                c => (Key::Other, c.to_string()),
            };
            let c = self.key(key, 0, &t);
            all.redraw |= c.redraw;
            all.geometry |= c.geometry;
            all.upload |= c.upload;
        }
        all
    }

    /// Idle prompt text, for tests.
    pub fn prompt(&self) -> String {
        self.runner.prompt().unwrap_or(PROMPT).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Document, NurbsCurve};
    use narwhal_ui_core::routing::{CTRL, SHIFT};

    const W: u32 = 640;
    const H: u32 = 400;

    fn mono(t: &str, _: f64) -> f64 {
        t.chars().count() as f64 * 7.0
    }

    fn app() -> App {
        let mut scene = Scene::new(Document::default(), W as f64, ui::viewport_height(H) as f64);
        scene
            .camera
            .zoom_extents([-10.0, -10.0, 0.0], [10.0, 10.0, 2.0]);
        let mut a = App::new(scene, Mode::Shaded, H);
        a.hud.encode(W, H, &mut mono).unwrap();
        a
    }

    fn typed(a: &mut App, s: &str) {
        a.type_text(s);
        a.hud.encode(W, H, &mut mono).unwrap();
    }

    fn click_at(a: &mut App, p: P3) {
        let (x, y) = snap::project(&a.scene.camera, p).unwrap();
        a.click(x, y);
        a.hud.encode(W, H, &mut mono).unwrap();
    }

    fn line_of(a: &App, k: usize) -> (P3, P3) {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(NurbsCurve { order: 2, cvs, .. }) => {
                ([cvs[0], cvs[1], cvs[2]], [cvs[4], cvs[5], cvs[6]])
            }
            g => panic!("not a line: {g:?}"),
        }
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    #[test]
    fn line_from_two_snapped_clicks_with_one_undo_record() {
        let mut a = app();
        a.hud.toggle("grid_snap");
        typed(&mut a, "Line\n");
        assert!(a.prompt().starts_with("Start of line"));
        click_at(&mut a, [1.1, 2.2, 0.0]);
        assert!(a.prompt().starts_with("End of line"));
        // The rubber band follows the cursor.
        let (x, y) = snap::project(&a.scene.camera, [5.0, 2.0, 0.0]).unwrap();
        a.cursor(x, y);
        assert_eq!(a.hud.marks.preview.len(), 1);
        click_at(&mut a, [4.9, -2.1, 0.0]);
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(line_of(&a, 0), ([1.0, 2.0, 0.0], [5.0, -2.0, 0.0]));
        assert_eq!(last(&a), "Created line");
        assert_eq!(a.prompt(), "Command:");
        assert!(a.hud.marks.preview.is_empty());
        a.key(Key::Z, CTRL, "z");
        assert!(a.scene.doc.objects.is_empty());
        a.key(Key::Y, CTRL, "y");
        assert_eq!(a.scene.doc.objects.len(), 1);
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty());
    }

    #[test]
    fn typed_coordinates_enter_repeat_and_escape() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n3,4,0\n");
        assert_eq!(line_of(&a, 0), ([0.0; 3], [3.0, 4.0, 0.0]));
        // Enter on the empty idle line repeats Line; Esc cancels it.
        typed(&mut a, "\n");
        assert!(a.prompt().starts_with("Start of line"));
        typed(&mut a, "\u{1b}");
        assert_eq!(
            (a.prompt().as_str(), last(&a).as_str()),
            ("Command:", "Line cancelled")
        );
        typed(&mut a, "Point\n");
        click_at(&mut a, [-3.0, 1.0, 0.0]);
        assert!(matches!(
            a.scene.doc.objects[1].geometry,
            Geometry::Point(_)
        ));
        assert_eq!(a.hud.marks.points.len(), 1, "point objects are drawn");
        // Undo from inside a command is refused, as in the app.
        typed(&mut a, "Line\n");
        a.key(Key::Z, CTRL, "z");
        assert_eq!(last(&a), "Line is running -- press Esc first");
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    #[test]
    fn clicking_an_option_segment_feeds_it() {
        let mut a = app();
        typed(&mut a, "Line\n");
        // "Start of line ( " is 16 mono characters.
        let x = ui::PAD_X + 16.0 * 7.0 + 20.0;
        let y = (H - ui::STATUS_H) as f64 - ui::PAD_Y - 5.0;
        a.click(x, y);
        assert!(a.prompt().contains("BothSides=Yes"), "{}", a.prompt());
        assert_eq!(a.scene.doc.objects.len(), 0);
    }

    #[test]
    fn object_snap_end_wins_and_tab_locks_direction() {
        let mut a = app();
        typed(&mut a, "Line\n1,1,0\n4,1,0\n");
        a.hud.toggle("osnap");
        typed(&mut a, "Line\n");
        let (x, y) = snap::project(&a.scene.camera, [4.0, 1.0, 0.0]).unwrap();
        a.cursor(x + 5.0, y + 4.0);
        assert_eq!(a.hud.marks.snap.map(|s| s.1), Some("End"));
        a.click(x + 5.0, y + 4.0);
        assert_eq!(a.runner.preview_points(), vec![[4.0, 1.0, 0.0]]);
        // Tab with nothing typed locks the direction toward the cursor.
        let (x, y) = snap::project(&a.scene.camera, [6.0, 3.0, 0.0]).unwrap();
        a.cursor(x, y);
        a.key(Key::Tab, 0, "");
        assert_eq!(last(&a), "Direction locked");
        click_at(&mut a, [8.0, 3.0, 0.0]);
        let (s, e) = line_of(&a, 1);
        assert_eq!(s, [4.0, 1.0, 0.0]);
        assert!(
            ((e[0] - 4.0) - (e[1] - 1.0)).abs() < 1e-9,
            "on the 45 degree ray: {e:?}"
        );
    }

    #[test]
    fn autocomplete_tab_and_clipboard() {
        let mut a = app();
        typed(&mut a, "poi");
        assert_eq!(a.hud.completions.first().map(String::as_str), Some("Point"));
        a.key(Key::Tab, 0, "");
        assert!(
            a.prompt().starts_with("Location of point"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "\u{1b}");
        // Clipboard: copy the line, clear it, paste it back.
        typed(&mut a, "Line");
        a.key(Key::C, CTRL, "c");
        a.key(Key::Home, SHIFT, "");
        a.key(Key::BackSpace, 0, "");
        assert_eq!(a.hud.cmd.text(), "");
        a.key(Key::V, CTRL, "v");
        assert_eq!(a.hud.cmd.text(), "Line");
        // Unknown names say so; others are refused honestly.
        typed(&mut a, "\u{1b}Qqqzzz\n");
        assert_eq!(last(&a), "Unknown command: Qqqzzz");
        typed(&mut a, "Circle\n");
        assert_eq!(last(&a), "Circle: not implemented in the native host yet");
    }
}
