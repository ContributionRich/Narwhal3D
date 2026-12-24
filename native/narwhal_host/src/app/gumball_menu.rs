// SPDX-License-Identifier: GPL-3.0-or-later
//! The Gumball menu (the menu ball, "bunny tail") and the settings it controls.
//!
//! MEASURED (help: commands/gumball, "Gumball menu"), the entries in the help's order:
//! Relocate Gumball, Reset Gumball, AutoReset Gumball, Gumball On, Gumball Off, Align to
//! CPlane / Object / World / View, Snappy Dragging, Smooth Dragging, Merge faces after
//! extrude, Rotate View Around Gumball, Drag Strength, Settings.... "Click on the circle
//! to show the Gumball menu." Every entry is shown; the ones the native host lacks
//! report themselves by name instead of doing something else.
//!
//! * Relocate: "Drag to relocate gumball widget away from its default position" -- a
//!   toggle (OURS: ticked while on); a Move, Move-2D or origin drag then moves the
//!   widget, not the objects. The relocation is an offset from the default centre and
//!   lasts until Reset (the Blender host's reading).
//! * Reset: "Restores the default placement and orientation".
//! * AutoReset: "When an object is rotated, resets Gumball to align with CPlane or World
//!   axes based on the initial alignment." Off by default (the Blender host's
//!   `DEFAULT_AUTORESET`), so after a Rotate drag the widget keeps the turned axes.
//! * Align to CPlane / World / View: the widget's axes (MEASURED wording), and the
//!   origin is the centre of the selection's box taken in that frame (MEASURED for
//!   CPlane and World; View the same rule, OURS). Control-point and sub-object
//!   selections keep their own centres.
//! * Snappy / Smooth Dragging: object snaps used / ignored while dragging.
//! * Drag Strength: "the amount of the gumball drag as a percentage of mouse movement";
//!   default 100 %, clamped to 1..1000 % (host_gumball).
use super::{App, Changed};
use narwhal_host_gumball as hg;

type P3 = [f64; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Align {
    CPlane,
    World,
    View,
    /// The single selected object's own frame (`gumball_object_frame`).
    Object,
}

/// The Gumball settings the menu changes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct State {
    /// Relocation from the default centre (world units).
    pub offset: P3,
    pub align: Align,
    pub autoreset: bool,
    /// Axes a Rotate drag turned the widget to (AutoReset off), until Reset.
    pub turn: Option<[P3; 3]>,
    pub snappy: bool,
    /// Drag strength, percent of mouse movement.
    pub strength: f64,
    /// Relocate mode: translation drags move the widget.
    pub relocating: bool,
    /// The command line is asking for the drag strength.
    pub strength_prompt: bool,
    /// "Rotate View Around Gumball": orbit about the visible widget's origin.
    pub rotate_view_around: bool,
    /// The selection the Object-alignment fallback was last reported for.
    pub object_refusal_noted: Option<Vec<u32>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            offset: [0.0; 3],
            align: Align::CPlane,
            autoreset: false,
            turn: None,
            snappy: true,
            strength: hg::DEFAULT_DRAG_STRENGTH,
            relocating: false,
            strength_prompt: false,
            // OURS: off by default (gumball.DEFAULT_ROTATE_VIEW_AROUND).
            rotate_view_around: false,
            object_refusal_noted: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Entry {
    Relocate,
    Reset,
    AutoReset,
    On,
    Off,
    AlignCPlane,
    AlignObject,
    AlignWorld,
    AlignView,
    Snappy,
    Smooth,
    MergeFaces,
    RotateViewAround,
    DragStrength,
    Settings,
}

pub(crate) const ENTRIES: [Entry; 15] = [
    Entry::Relocate,
    Entry::Reset,
    Entry::AutoReset,
    Entry::On,
    Entry::Off,
    Entry::AlignCPlane,
    Entry::AlignObject,
    Entry::AlignWorld,
    Entry::AlignView,
    Entry::Snappy,
    Entry::Smooth,
    Entry::MergeFaces,
    Entry::RotateViewAround,
    Entry::DragStrength,
    Entry::Settings,
];

impl Entry {
    /// MEASURED label.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Entry::Relocate => "Relocate Gumball",
            Entry::Reset => "Reset Gumball",
            Entry::AutoReset => "AutoReset Gumball",
            Entry::On => "Gumball On",
            Entry::Off => "Gumball Off",
            Entry::AlignCPlane => "Align to CPlane",
            Entry::AlignObject => "Align to Object",
            Entry::AlignWorld => "Align to World",
            Entry::AlignView => "Align to View",
            Entry::Snappy => "Snappy Dragging",
            Entry::Smooth => "Smooth Dragging",
            Entry::MergeFaces => "Merge faces after extrude",
            Entry::RotateViewAround => "Rotate View Around Gumball",
            Entry::DragStrength => "Drag Strength",
            Entry::Settings => "Settings...",
        }
    }

    /// Why the native host cannot perform this entry yet (`None`: it can).
    fn missing(self) -> Option<&'static str> {
        match self {
            Entry::MergeFaces => Some("Merge faces after extrude"),
            Entry::Settings => Some("Gumball Settings (the options page)"),
            _ => None,
        }
    }
}

/// The widget axes for `align` in a view with construction plane axes `cplane` and
/// camera rotation `q` (View: screen right, screen up, toward the eye).
pub(crate) fn align_axes(align: Align, cplane: [P3; 3], q: [f64; 4]) -> [P3; 3] {
    match align {
        Align::CPlane => cplane,
        Align::World => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        Align::View => [
            crate::camera::rotate(q, [1.0, 0.0, 0.0]),
            crate::camera::rotate(q, [0.0, 1.0, 0.0]),
            crate::camera::rotate(q, [0.0, 0.0, 1.0]),
        ],
        // The caller resolves the object frame; without one, the CPlane.
        Align::Object => cplane,
    }
}

/// The linear part of row-major `m` applied to direction `v`.
pub(crate) fn turn_dir(m: &[f64; 16], v: P3) -> P3 {
    [0, 1, 2].map(|r| m[r * 4] * v[0] + m[r * 4 + 1] * v[1] + m[r * 4 + 2] * v[2])
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// The menu's rows (toggles and the current alignment ticked).
    fn gumball_menu_rows(&self) -> Vec<String> {
        let s = &self.gum_menu;
        let on = self.hud.flag("gumball");
        ENTRIES
            .iter()
            .map(|e| {
                let ticked = match e {
                    Entry::Relocate => s.relocating,
                    Entry::AutoReset => s.autoreset,
                    Entry::On => on,
                    Entry::Off => !on,
                    Entry::AlignCPlane => s.align == Align::CPlane,
                    Entry::AlignWorld => s.align == Align::World,
                    Entry::AlignView => s.align == Align::View,
                    Entry::AlignObject => s.align == Align::Object,
                    Entry::RotateViewAround => s.rotate_view_around,
                    Entry::Snappy => s.snappy,
                    Entry::Smooth => !s.snappy,
                    _ => false,
                };
                let label = match e {
                    Entry::DragStrength => format!("Drag Strength ({}%)", s.strength),
                    _ => e.label().to_string(),
                };
                format!("{}{label}", if ticked { "* " } else { "  " })
            })
            .collect()
    }

    /// A click on the menu ball: the Gumball menu at the cursor.
    pub(super) fn gumball_menu(&mut self, at: [f64; 2]) {
        let rows = self.gumball_menu_rows();
        let s = self.hud.chrome_state.scale;
        let at = crate::ui::popup_fit(at, &rows, self.width, self.height, s);
        self.hud.choose_popup = Some((at, rows));
        self.hud.choose_menu = None;
        self.popup_actions = Some(
            (0..ENTRIES.len())
                .map(super::ctxmenu::Action::Gumball)
                .collect(),
        );
    }

    /// Runs Gumball menu row `row`.
    pub(super) fn gumball_menu_pick(&mut self, row: usize) -> Changed {
        let Some(&e) = ENTRIES.get(row) else {
            return redraw();
        };
        if let Some(what) = e.missing() {
            self.hud.cmd.message(format!(
                "Gumball: {what} is not implemented in the native host yet"
            ));
            self.sync();
            return redraw();
        }
        let s = &mut self.gum_menu;
        let msg = match e {
            Entry::Relocate => {
                s.relocating = !s.relocating;
                if s.relocating {
                    "Gumball: drag a move handle or the origin to relocate the Gumball"
                } else {
                    "Gumball: relocate off"
                }
            }
            Entry::Reset => {
                s.offset = [0.0; 3];
                s.turn = None;
                s.relocating = false;
                "Gumball: reset"
            }
            Entry::AutoReset => {
                s.autoreset = !s.autoreset;
                if s.autoreset {
                    s.turn = None;
                    "Gumball: AutoReset on"
                } else {
                    "Gumball: AutoReset off"
                }
            }
            Entry::On | Entry::Off => {
                if self.hud.flag("gumball") != (e == Entry::On) {
                    self.hud.toggle("gumball");
                }
                if e == Entry::On {
                    "Gumball: on"
                } else {
                    "Gumball: off"
                }
            }
            Entry::AlignObject => {
                // MEASURED ui.py set_gumball_alignment: with a selection the object
                // frame must exist, else the alignment is refused (not stored).
                if let Err(reason) = self.object_alignment_frame() {
                    let m = narwhal_ui_core::gumball_policy::alignment_not_implemented_message(
                        Some("Object"),
                        reason.as_deref(),
                    );
                    self.hud.cmd.message(m);
                    self.sync();
                    return redraw();
                }
                let s = &mut self.gum_menu;
                s.align = Align::Object;
                s.turn = None;
                s.object_refusal_noted = None;
                "Gumball aligned to Object"
            }
            Entry::RotateViewAround => {
                s.rotate_view_around = !s.rotate_view_around;
                if s.rotate_view_around {
                    "Rotate View Around Gumball on: orbiting uses the Gumball origin when visible"
                } else {
                    "Rotate View Around Gumball off: orbiting uses the view center"
                }
            }
            Entry::AlignCPlane | Entry::AlignWorld | Entry::AlignView => {
                s.align = match e {
                    Entry::AlignCPlane => Align::CPlane,
                    Entry::AlignWorld => Align::World,
                    _ => Align::View,
                };
                s.turn = None;
                "Gumball: alignment set"
            }
            Entry::Snappy | Entry::Smooth => {
                s.snappy = e == Entry::Snappy;
                if s.snappy {
                    "Gumball: snappy dragging"
                } else {
                    "Gumball: smooth dragging"
                }
            }
            Entry::DragStrength => {
                s.strength_prompt = true;
                let p = format!("Drag strength percent <{}>:", s.strength);
                self.hud.cmd.message(p);
                self.sync();
                return redraw();
            }
            _ => unreachable!("missing() covers the rest"),
        };
        self.hud.cmd.message(msg);
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    /// The Object alignment's frame for the selection: `Ok(None)` with nothing
    /// selected (the alignment is still stored), `Err(reason)` when the selection has
    /// no frame (`ui._selected_object_frame_status`).
    pub(super) fn object_alignment_frame(&self) -> Result<Option<(P3, [P3; 3])>, Option<String>> {
        if !self.sel_points.is_empty() {
            return Err(Some("control point selection".into()));
        }
        if !self.sel_parts.is_empty() {
            return Err(Some("sub-object selection".into()));
        }
        match self.scene.selected.as_slice() {
            [] => Ok(None),
            [i] => {
                let g = &self.scene.doc.objects[*i as usize].geometry;
                super::gumball_object_frame::object_frame(g)
                    .map(Some)
                    .map_err(Some)
            }
            _ => Err(Some(
                "multiple selected objects (select one supported object)".into(),
            )),
        }
    }

    /// MEASURED ui._note_gumball_object_refusal: once per selection, say that the
    /// Object alignment cannot frame it and the widget uses the CPlane instead.
    pub(super) fn note_object_alignment_fallback(&mut self) {
        if self.gum_menu.align != Align::Object || !self.hud.flag("gumball") {
            return;
        }
        let Err(reason) = self.object_alignment_frame() else {
            self.gum_menu.object_refusal_noted = None;
            return;
        };
        let key = self.scene.selected.clone();
        if self.gum_menu.object_refusal_noted.as_ref() == Some(&key) {
            return;
        }
        self.gum_menu.object_refusal_noted = Some(key);
        let m = narwhal_ui_core::gumball_policy::alignment_not_implemented_message(
            Some("Object"),
            reason.as_deref(),
        );
        self.hud
            .cmd
            .message(format!("{m} -- the Gumball uses the CPlane instead"));
    }

    /// The view pivot for an orbit drag (`ui_core::orbit_pivot`): the Gumball origin
    /// while "Rotate View Around Gumball" is on and the widget shows, else `None`
    /// (the view's own target).
    pub fn orbit_pivot(&self) -> Option<P3> {
        if !self.gum_menu.rotate_view_around {
            return None;
        }
        let k = self.scene.active;
        let origin = self.gumball_widget(k).map(|w| w.frame.origin);
        let cam = &self.scene.views[k].camera;
        narwhal_ui_core::orbit_pivot::resolve_orbit_pivot(
            true,
            origin.is_some(),
            origin.unwrap_or([0.0; 3]),
            cam.target,
        )
        .filter(|d| d.use_gumball_pivot)
        .map(|d| d.pivot)
    }

    /// The typed drag strength (empty keeps it).
    pub(super) fn gumball_strength_typed(&mut self, line: &str) -> Changed {
        self.gum_menu.strength_prompt = false;
        let line = line.trim().trim_end_matches('%');
        if !line.is_empty() {
            match line.parse::<f64>().ok().and_then(hg::clamp_drag_strength) {
                Some(v) => {
                    self.gum_menu.strength = v;
                    self.hud.cmd.message(format!("Gumball: drag strength {v}%"));
                }
                None => self
                    .hud
                    .cmd
                    .message(format!("Gumball: {line:?} is not a percentage")),
            }
        }
        self.sync();
        redraw()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, last, typed};
    use super::*;
    use crate::document::Geometry;
    use crate::snap;
    use narwhal_ui_core::layer_popup::menu_row;

    fn close(p: P3, q: P3) -> bool {
        (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9)
    }

    /// Top view, line (0,0,0)-(4,0,0) selected.
    fn selected_line() -> App {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        a.scene.selected = vec![0];
        a.sync();
        a
    }

    fn widget(a: &App) -> crate::gumball::Widget {
        a.gumball_widget(0).expect("the Gumball")
    }

    /// Screen point of the handle (`kind`, `axis`) of the current widget.
    fn handle(a: &App, kind: u32, axis: i32) -> (f64, f64) {
        let w = widget(a);
        let h = w
            .handles
            .iter()
            .find(|h| h.kind == kind && h.axis == axis)
            .expect("handle");
        let line = &h.hot[0];
        snap::project(&a.scene.views[0].camera, line[line.len() / 2]).unwrap()
    }

    fn open_menu(a: &mut App) {
        let (x, y) = handle(a, hg::KIND_MENU, -1);
        a.press_with(x, y, false, false);
        a.release(x, y);
    }

    fn pick(a: &mut App, e: Entry) {
        open_menu(a);
        let (at, rows) = a.hud.choose_popup.clone().expect("the Gumball menu");
        assert_eq!(rows.len(), ENTRIES.len());
        let k = ENTRIES.iter().position(|x| *x == e).unwrap();
        let r = menu_row(at, k);
        a.press_with(r[0] + 5.0, r[1] + r[3] / 2.0, false, false);
    }

    fn curve_start(a: &App) -> P3 {
        let Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
            panic!("not a curve")
        };
        [
            c.cvs[0] / c.cvs[3],
            c.cvs[1] / c.cvs[3],
            c.cvs[2] / c.cvs[3],
        ]
    }

    /// The menu ball opens the MEASURED menu; Relocate moves the widget (not the line)
    /// and Reset brings it back; a missing entry reports itself.
    #[test]
    fn relocate_and_reset_move_the_widget_not_the_objects() {
        let mut a = selected_line();
        open_menu(&mut a);
        let rows = a.hud.choose_popup.clone().unwrap().1;
        assert_eq!(rows[0], "  Relocate Gumball");
        assert_eq!(rows[5], "* Align to CPlane");
        assert_eq!(rows[13], "  Drag Strength (100%)");
        a.press_with(2.0, 2.0, false, false); // closes it
        pick(&mut a, Entry::Relocate);
        assert!(a.gum_menu.relocating);
        let upp =
            crate::gumball::world_per_pixel(&a.scene.views[0].camera, [2.0, 0.0, 0.0]).unwrap();
        let (x, y) = handle(&a, hg::KIND_MOVE, 0);
        a.press_with(x, y, false, false);
        a.cursor(x + 30.0, y);
        a.release(x + 30.0, y);
        assert!(close(curve_start(&a), [0.0; 3]), "the line did not move");
        let o = widget(&a).frame.origin;
        assert!(close(o, [2.0 + 30.0 * upp, 0.0, 0.0]), "{o:?}");
        pick(&mut a, Entry::Reset);
        assert!(!a.gum_menu.relocating);
        assert!(close(widget(&a).frame.origin, [2.0, 0.0, 0.0]));
        pick(&mut a, Entry::MergeFaces);
        let t = a.hud.cmd.transcript().last().unwrap().clone();
        assert!(t.contains("not implemented"), "{t}");
    }

    /// Align to World / View set the widget axes; a Rotate drag leaves the widget
    /// turned (AutoReset off) and AutoReset on re-aligns it.
    #[test]
    fn alignment_and_autoreset() {
        let mut a = selected_line();
        // Tilt the active view's CPlane so CPlane and World differ.
        let r = std::f64::consts::FRAC_1_SQRT_2;
        a.scene.views[0].camera.cplane = [[0.0; 3], [r, r, 0.0], [-r, r, 0.0], [0.0, 0.0, 1.0]];
        assert!(
            close(widget(&a).frame.axes[0], [r, r, 0.0]),
            "CPlane by default"
        );
        pick(&mut a, Entry::AlignWorld);
        assert!(close(widget(&a).frame.axes[0], [1.0, 0.0, 0.0]));
        pick(&mut a, Entry::AlignView);
        let f = a.scene.views[0].camera.forward();
        let z = widget(&a).frame.axes[2];
        assert!(close(z, [-f[0], -f[1], -f[2]]), "toward the eye: {z:?}");
        pick(&mut a, Entry::AlignWorld);
        // Type a 90 degree rotation about Z (click the Z arc, type 90): the selection
        // turns and the Gumball stays on it, still aligned (a typed value is no drag).
        let (x, y) = handle(&a, hg::KIND_ROTATE, 2);
        a.press_with(x, y, false, false);
        a.release(x, y);
        typed(&mut a, "90\n");
        assert_eq!(
            a.scene.selected,
            vec![0],
            "the typed turn keeps the selection"
        );
        assert!(close(widget(&a).frame.axes[0], [1.0, 0.0, 0.0]));
        // A Rotate drag turns it (AutoReset off by default).
        let (x, y) = handle(&a, hg::KIND_ROTATE, 2);
        let c = snap::project(&a.scene.views[0].camera, widget(&a).frame.origin).unwrap();
        a.press_with(x, y, false, false);
        // Sweep a quarter turn around the centre on screen.
        let (dx, dy) = (x - c.0, y - c.1);
        for k in 1..=9 {
            let t = (k as f64 / 9.0) * std::f64::consts::FRAC_PI_2;
            let (s, co) = t.sin_cos();
            a.cursor(c.0 + dx * co - dy * s, c.1 + dx * s + dy * co);
        }
        let (s, co) = (1.0, 0.0);
        a.release(c.0 + dx * co - dy * s, c.1 + dx * s + dy * co);
        let x_axis = widget(&a).frame.axes[0];
        assert!(x_axis[0].abs() < 0.5, "turned with the drag: {x_axis:?}");
        assert!(a.gum_menu.turn.is_some());
        pick(&mut a, Entry::AutoReset);
        assert!(
            close(widget(&a).frame.axes[0], [1.0, 0.0, 0.0]),
            "re-aligned"
        );
    }

    /// Smooth Dragging ignores object snaps; Drag Strength scales the drag.
    #[test]
    fn smooth_dragging_and_drag_strength() {
        let mut a = selected_line();
        pick(&mut a, Entry::DragStrength);
        assert!(a.gum_menu.strength_prompt);
        typed(&mut a, "50\n");
        assert_eq!(a.gum_menu.strength, 50.0);
        let upp =
            crate::gumball::world_per_pixel(&a.scene.views[0].camera, [2.0, 0.0, 0.0]).unwrap();
        let (x, y) = handle(&a, hg::KIND_MOVE, 0);
        a.press_with(x, y, false, false);
        a.cursor(x + 40.0, y);
        a.release(x + 40.0, y);
        let s = curve_start(&a);
        assert!(
            close(s, [20.0 * upp, 0.0, 0.0]),
            "half the mouse movement: {s:?}"
        );
        pick(&mut a, Entry::Smooth);
        assert!(!a.gum_menu.snappy);
        pick(&mut a, Entry::DragStrength);
        typed(&mut a, "abc\n");
        assert_eq!(a.gum_menu.strength, 50.0, "refused, unchanged");
    }

    /// A centre drag lands EXACTLY on an object snap with Snappy Dragging and not with
    /// Smooth Dragging.
    #[test]
    fn smooth_dragging_ignores_object_snaps() {
        for snappy in [true, false] {
            let mut a = selected_line();
            typed(&mut a, "Line\n10,5,0\n14,5,0\n");
            a.scene.selected = vec![0];
            if !a.hud.flag("osnap") {
                a.hud.toggle("osnap");
            }
            a.gum_menu.snappy = snappy;
            a.sync();
            let cam = a.scene.views[0].camera;
            let (x, y) = snap::project(&cam, [2.0, 0.0, 0.0]).unwrap();
            let (tx, ty) = snap::project(&cam, [14.0, 5.0, 0.0]).unwrap();
            a.press_with(x, y, false, false);
            a.cursor(tx + 3.0, ty - 2.0);
            a.release(tx + 3.0, ty - 2.0);
            // The line's centre (start + 2 along x) is where the widget centre went.
            // (The edited line may be re-listed: find the one that is not (10,5)-(14,5).)
            let s = a
                .scene
                .doc
                .objects
                .iter()
                .filter_map(|o| match &o.geometry {
                    Geometry::Curve(c) => Some([c.cvs[0] / c.cvs[3], c.cvs[1] / c.cvs[3], 0.0]),
                    _ => None,
                })
                .find(|p| !close(*p, [10.0, 5.0, 0.0]))
                .unwrap();
            let centre = [s[0] + 2.0, s[1], s[2]];
            assert_eq!(close(centre, [14.0, 5.0, 0.0]), snappy, "{centre:?}");
        }
    }

    /// MEASURED: right-clicking the status bar's Gumball pane shows the Gumball menu
    /// (a left click still toggles the Gumball).
    #[test]
    fn the_status_pane_opens_the_menu_on_a_right_click() {
        let mut a = selected_line();
        // A frame wide enough for the whole status bar (App::new sets only the height).
        a.width = 2000;
        let (w, h) = (a.width, a.height);
        let y = h as f64 - 3.0;
        let x = (0..w)
            .map(|x| x as f64)
            .find(|&x| a.hud.status_pane_at(x, y, w, h).as_deref() == Some("gumball"))
            .expect("a Gumball pane");
        a.cursor(x, y);
        a.right_click();
        let rows = a.hud.choose_popup.clone().expect("the Gumball menu").1;
        assert_eq!(rows.len(), ENTRIES.len());
        a.hud.choose_popup = None;
        a.popup_actions = None;
        // MEASURED: another clickable pane shows its disabled "menu: not implemented yet"
        // row (ui.py `_statusbar_button_context_menu`), never the Gumball menu.
        let other = (0..w)
            .map(|x| x as f64)
            .find(|&x| matches!(a.hud.status_pane_at(x, y, w, h).as_deref(), Some(p) if p != "gumball"))
            .unwrap();
        a.cursor(other, y);
        a.right_click();
        let rows = a.hud.choose_popup.clone().expect("the pane's label menu").1;
        // MEASURED today: Blender's button context menu rows around it.
        assert_eq!(rows.len(), 7, "{rows:?}");
        assert!(rows[0].starts_with(crate::ui::POPUP_HEADER), "{rows:?}");
        assert!(rows.iter().any(|r| r == "Online Manual"), "{rows:?}");
        assert!(rows.iter().any(|r| r == "Header"), "{rows:?}");
        assert!(
            rows.iter().any(|r| r.ends_with("Add to Quick Favorites")),
            "{rows:?}"
        );
        assert!(rows[6].ends_with(" menu: not implemented yet"), "{rows:?}");
        // The title is the pane's shown text (the Layer pane shows the layer name).
        let layer = (0..w)
            .map(|x| x as f64)
            .find(|&x| a.hud.status_pane_at(x, y, w, h).as_deref() == Some("layer"))
            .unwrap();
        a.hud.choose_popup = None;
        a.popup_actions = None;
        a.cursor(layer, y);
        a.right_click();
        let rows = a.hud.choose_popup.clone().expect("the Layer pane menu").1;
        assert_eq!(
            rows[0],
            format!("{}Default", crate::ui::POPUP_HEADER),
            "{rows:?}"
        );
    }

    /// MEASURED: the origin is the box centre in the alignment's frame. An L polyline
    /// (0,0)-(4,0)-(4,4) with the CPlane turned 45 degrees: the CPlane-oriented box
    /// centre is (3,1,0); the World box centre is (2,2,0).
    #[test]
    fn the_origin_is_the_oriented_box_centre() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,4,0\n\n");
        a.scene.selected = vec![0];
        let r = std::f64::consts::FRAC_1_SQRT_2;
        a.scene.views[0].camera.cplane = [[0.0; 3], [r, r, 0.0], [-r, r, 0.0], [0.0, 0.0, 1.0]];
        a.sync();
        let o = widget(&a).frame.origin;
        assert!(close(o, [3.0, 1.0, 0.0]), "CPlane box: {o:?}");
        pick(&mut a, Entry::AlignWorld);
        let o = widget(&a).frame.origin;
        assert!(close(o, [2.0, 2.0, 0.0]), "World box: {o:?}");
    }

    /// I-F3: Align to Object takes the selected line's own frame (X along it); with
    /// two objects selected it refuses by name and keeps the CPlane alignment.
    #[test]
    fn align_to_object_uses_the_objects_frame_or_refuses_by_name() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Line\n0,0,0\n0,4,0\n");
        typed(&mut a, "Line\n5,0,0\n6,0,0\n");
        a.scene.selected = vec![0, 1];
        a.sync();
        pick(&mut a, Entry::AlignObject);
        assert_eq!(a.gum_menu.align, Align::CPlane);
        assert!(last(&a).contains("multiple selected"));
        a.scene.selected = vec![0];
        a.sync();
        pick(&mut a, Entry::AlignObject);
        assert_eq!(a.gum_menu.align, Align::Object);
        let w = widget(&a);
        assert!(
            close(w.frame.axes[0], [0.0, 1.0, 0.0]),
            "{:?}",
            w.frame.axes
        );
        // A selection the alignment cannot frame: CPlane, said once.
        a.scene.selected = vec![0, 1];
        a.sync();
        assert!(close(widget(&a).frame.axes[0], [1.0, 0.0, 0.0]));
        assert!(last(&a).contains("uses the CPlane instead"));
    }

    /// I-F3: Rotate View Around Gumball orbits about the widget's origin, which keeps
    /// its screen position; off, the view orbits its own target.
    #[test]
    fn rotate_view_around_gumball_orbits_the_widget_origin() {
        let mut a = selected_line();
        a.scene.active = 0;
        assert_eq!(a.orbit_pivot(), None);
        pick(&mut a, Entry::RotateViewAround);
        assert!(a.gum_menu.rotate_view_around);
        let p = a.orbit_pivot().expect("pivot");
        assert!(close(p, widget(&a).frame.origin));
        let k = a.scene.active;
        let before = snap::project(&a.scene.views[k].camera, p).unwrap();
        a.scene.views[k].camera.orbit_about(p, 40.0, 15.0);
        let after = snap::project(&a.scene.views[k].camera, p).unwrap();
        assert!((before.0 - after.0).abs() < 1e-6 && (before.1 - after.1).abs() < 1e-6);
        a.scene.selected.clear();
        a.sync();
        assert_eq!(a.orbit_pivot(), None, "no visible Gumball, no pivot");
    }

    /// I-F12: a large selection (1500 curves) dragged by the Gumball's plane handle:
    /// the widget and the objects move together, release is ONE Undo, and Undo brings
    /// both back together. Latency is printed (cold = first drag, warm = second), not
    /// asserted: this is a coherence test, not a performance claim.
    #[test]
    fn large_selection_gumball_drag_stays_coherent_with_one_undo() {
        let mut a = four_views();
        a.scene.active = 0;
        let n = 1500;
        for i in 0..n {
            let (x, y) = ((i % 50) as f64 * 0.2, (i / 50) as f64 * 0.2);
            let c = crate::document::NurbsCurve {
                order: 2,
                knots: vec![0.0, 1.0],
                cvs: vec![x, y, 0.0, 1.0, x + 0.1, y, 0.0, 1.0],
                rational: false,
            };
            a.history.add(&mut a.scene.doc, Geometry::Curve(c)).unwrap();
        }
        a.scene.rebuild();
        a.scene.selected = (0..n as u32).collect();
        a.sync();
        let start = widget(&a).frame.origin;
        let first = |a: &App| {
            let Geometry::Curve(c) = &a.scene.doc.objects[0].geometry else {
                panic!()
            };
            [c.cvs[0], c.cvs[1], c.cvs[2]]
        };
        let p0 = first(&a);
        // The widget sits at the selection's box centre (CPlane = World Top here).
        let centre = |a: &App| {
            let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
            for o in &a.scene.doc.objects {
                let Geometry::Curve(c) = &o.geometry else {
                    continue;
                };
                for h in c.cvs.chunks_exact(4) {
                    for k in 0..3 {
                        lo[k] = lo[k].min(h[k] / h[3]);
                        hi[k] = hi[k].max(h[k] / h[3]);
                    }
                }
            }
            [0, 1, 2].map(|k| 0.5 * (lo[k] + hi[k]))
        };
        assert!(close(start, centre(&a)), "{start:?} vs {:?}", centre(&a));
        let upp = crate::gumball::world_per_pixel(&a.scene.views[0].camera, start).unwrap();
        for round in ["cold", "warm"] {
            let o = widget(&a).frame.origin;
            let q = first(&a);
            let (x, y) = handle(&a, hg::KIND_MOVE, 0);
            let t = std::time::Instant::now();
            a.press_with(x, y, false, false);
            a.cursor(x + 40.0, y);
            let drag_ms = t.elapsed().as_secs_f64() * 1e3;
            a.release(x + 40.0, y);
            let total_ms = t.elapsed().as_secs_f64() * 1e3;
            eprintln!("I-F12 {round}: {n} curves, drag frame {drag_ms:.1} ms, drag+release {total_ms:.1} ms");
            let d = 40.0 * upp;
            let (o2, q2) = (widget(&a).frame.origin, first(&a));
            assert!(
                (o2[0] - o[0] - d).abs() < 1e-6,
                "{round}: widget {o:?} -> {o2:?}"
            );
            assert!(
                (q2[0] - q[0] - d).abs() < 1e-6,
                "{round}: objects {q:?} -> {q2:?}"
            );
            assert_eq!(a.scene.selected.len(), n, "{round}: selection kept");
            let c = centre(&a);
            assert!(
                (0..3).all(|k| (o2[k] - c[k]).abs() < 1e-6),
                "{round}: {o2:?} vs {c:?}"
            );
        }
        typed(&mut a, "Undo\n");
        typed(&mut a, "Undo\n");
        a.scene.selected = (0..n as u32).collect();
        a.sync();
        assert!(close(first(&a), p0), "two Undos restore the objects");
        assert!(
            close(widget(&a).frame.origin, start),
            "...and the widget with them"
        );
    }
}
