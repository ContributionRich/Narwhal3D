// SPDX-License-Identifier: GPL-3.0-or-later
//! AutoAlignCPlane (#1801): the active viewport's construction plane goes to the selected
//! planar object by itself, and back when nothing planar is selected. Run by
//! `viewport_cmds` (its `Running::AutoCPlane`).
//!
//! MEASURED (help): `Enabled` turns it on or off. `Mode=Object` aligns the CPlane with the
//! plane of the selected curve or surface; `World` keeps the X and Y axes along the
//! closest world axes; `View` keeps Y along the camera's up. `Sticky` keeps the plane when
//! the selection goes; without it the previous plane comes back.
//! OURS: Sticky is not implemented yet. Exactly one planar curve, planar surface or picked
//! planar face of a solid counts; anything else (a straight line too) has no plane of its
//! own. The mode turns the axes in that plane only, never the normal or the origin. Both
//! settings last for the session.
//!
//! OURS: the plane shown lies over the viewport's own (`Over`), which the document keeps:
//! selecting is no Undo step, so neither is what follows from it, and a save writes the
//! viewport's own plane. A construction plane set in another way (CPlane, Undo, SetView)
//! is shown until the selection changes. While a command runs the plane does not move.
use super::viewport_cmds::Running;
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_select::PartKind;
use narwhal_pure_core::cplane::cross;

const NAME: &str = "AutoAlignCPlane";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Mode {
    #[default]
    Object,
    World,
    View,
}

const MODES: [(&str, Mode); 3] = [
    ("Object", Mode::Object),
    ("World", Mode::World),
    ("View", Mode::View),
];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Settings {
    enabled: bool,
    mode: Mode,
}

/// The picked parts and the selected objects.
type Selected = (Vec<(u128, PartKind, u32)>, Vec<[u8; 16]>);

#[derive(Debug, Default)]
pub(super) struct Auto {
    pub(super) settings: Settings,
    /// The selection and document revision `plane` was worked out for.
    seen: Option<(Selected, u64)>,
    plane: Option<[P3; 4]>,
    /// The selection during which a plane was set in another way.
    paused: Option<Selected>,
}

/// A viewport's own plane while the aligned one is shown over it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Over {
    own: [P3; 4],
    shown: [P3; 4],
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

fn dot(a: P3, b: P3) -> f64 {
    (0..3).map(|i| a[i] * b[i]).sum()
}

fn sub(a: P3, b: P3) -> P3 {
    [0, 1, 2].map(|i| a[i] - b[i])
}

/// `v` without its part along the unit normal `z`, as a unit vector.
fn in_plane(v: P3, z: P3) -> Option<P3> {
    let d = dot(v, z);
    let p = [0, 1, 2].map(|i| v[i] - d * z[i]);
    let n = dot(p, p).sqrt();
    (n > 1e-9).then(|| p.map(|c| c / n))
}

/// The plane through `o` with normal `z` whose X (or else Y) axis is along `v`.
fn framed(o: P3, z: P3, v: P3, along_x: bool) -> Option<[P3; 4]> {
    let v = in_plane(v, z)?;
    if along_x {
        Some([o, v, cross(z, v)?, z])
    } else {
        Some([o, cross(v, z)?, v, z])
    }
}

/// Mode=World: the world axis closest to the plane gives an axis. A plane facing one of
/// the six world directions gets that world CPlane's axes, and Y never points down (in a
/// level plane: never toward world -Y).
fn world_axes([o, _, _, z]: [P3; 4]) -> Option<[P3; 4]> {
    let tilt = z.map(f64::abs);
    let least = tilt[0].min(tilt[1]).min(tilt[2]);
    let k = (0..3).find(|&k| tilt[k] <= least + 1e-9)?;
    let mut axis = [0.0; 3];
    axis[k] = 1.0;
    let level = tilt[2] >= tilt[0].max(tilt[1]);
    let along_x = k == 0 || (k == 1 && !level);
    let [_, x, y, _] = framed(o, z, axis, along_x)?;
    let up = if level { y[1] } else { y[2] };
    Some(if up < 0.0 {
        [o, x.map(|c| -c), y.map(|c| -c), z]
    } else {
        [o, x, y, z]
    })
}

fn curve_plane(c: &NurbsCurve) -> Result<[P3; 4], String> {
    let cvs: Vec<P3> = c
        .cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect();
    let first = *cvs.first().ok_or("an empty curve")?;
    let far = |p: &P3| dot(sub(*p, first), sub(*p, first));
    let end = cvs.iter().copied().max_by(|a, b| far(a).total_cmp(&far(b)));
    let end = sub(end.unwrap_or(first), first);
    let size = dot(end, end).sqrt();
    let near = 1e-6 * size.max(1.0);
    let straight = cvs.iter().all(|p| {
        let n = cross(sub(*p, first), end).unwrap_or([f64::NAN; 3]);
        dot(n, n).sqrt() <= near * size
    });
    if straight {
        return Err("a straight line has no plane of its own".into());
    }
    let (o, [x, y, z]) = super::gumball_object_frame::object_frame(&Geometry::Curve(c.clone()))?;
    // The curve lies in the hull of its control points.
    if cvs.iter().any(|p| dot(sub(*p, o), z).abs() > near) {
        return Err("the curve is not planar".into());
    }
    Ok([o, x, y, z])
}

impl App {
    pub(super) fn auto_cplane_prompt(&self) -> String {
        format!("Automatic CPlane alignment ( {} ):", self.auto_options())
    }

    fn auto_options(&self) -> String {
        let s = self.auto_cplane.settings;
        let mode = MODES.iter().find(|m| m.1 == s.mode).map_or("", |m| m.0);
        let enabled = if s.enabled { "Yes" } else { "No" };
        format!("Enabled={enabled}  Mode={mode}")
    }

    /// `Enabled[=Yes|No]` or `Mode[=Object|World|View]` (the mode's name alone too).
    fn auto_option(&mut self, word: &str) -> Result<(), String> {
        let (option, value) = word.split_once('=').unwrap_or((word, ""));
        let (option, value) = (option.trim(), value.trim());
        let named = |v: &str| MODES.iter().find(|m| m.0.eq_ignore_ascii_case(v));
        let s = &mut self.auto_cplane.settings;
        if option.eq_ignore_ascii_case("Enabled") {
            s.enabled = match value.to_ascii_lowercase().as_str() {
                "" => !s.enabled,
                "yes" | "y" => true,
                "no" | "n" => false,
                _ => return Err("Enabled must be Yes or No".into()),
            };
        } else if option.eq_ignore_ascii_case("Mode") && value.is_empty() {
            let k = MODES.iter().position(|m| m.1 == s.mode).unwrap_or(0);
            s.mode = MODES[(k + 1) % MODES.len()].1;
        } else if option.eq_ignore_ascii_case("Mode") {
            let m = named(value).ok_or("Mode must be Object, World or View")?;
            s.mode = m.1;
        } else if let Some(m) = named(word) {
            s.mode = m.1;
        } else if option.eq_ignore_ascii_case("Sticky") {
            return Err("Sticky is not implemented yet".into());
        } else {
            let word = narwhal_command_core::text::repr(word);
            return Err(format!("unknown option {word}"));
        }
        Ok(())
    }

    /// Options on the command's line apply and end it; at the prompt it asks again until
    /// Enter. Esc takes back what was set since `start`.
    pub(super) fn auto_cplane_input(&mut self, start: Settings, text: &str, line: bool) -> Changed {
        let refused = text
            .split_whitespace()
            .find_map(|word| self.auto_option(word).err());
        self.auto_cplane.paused = None;
        self.vpc = None;
        if let Some(why) = &refused {
            self.hud.cmd.message(format!("{NAME}: {why}"));
        }
        if refused.is_some() || !(line || text.is_empty()) {
            self.vpc = Some(Running::AutoCPlane(start));
            self.vpc_ask();
            return quiet();
        }
        let mut msg = format!("{NAME}: {}", self.auto_options());
        let some = !self.sel_parts.is_empty() || !self.scene.selected.is_empty();
        if self.auto_cplane.settings.enabled && some {
            if let Err(why) = self.auto_object_plane() {
                msg += &format!("; the CPlane stays: {why}");
            }
        }
        self.hud.cmd.message(msg);
        self.sync();
        quiet()
    }

    pub(super) fn auto_cplane_cancel(&mut self, start: Settings) {
        self.auto_cplane.settings = start;
    }

    fn auto_selected(&self) -> Selected {
        (self.sel_parts.clone(), self.scene.selected_ids())
    }

    fn geometry_for_plane(&self, id: [u8; 16]) -> Result<&Geometry, String> {
        let mut all = self.scene.doc.objects.iter();
        let found = all.find(|o| o.id == id).map(|o| &o.geometry);
        found.ok_or_else(|| "the selected object is gone".to_string())
    }

    fn solid_face_plane(&self, id: [u8; 16], face: u32) -> Result<[P3; 4], String> {
        match self.geometry_for_plane(id)? {
            Geometry::Solid(s) => crate::exact::face_plane(s, face)?
                .ok_or_else(|| "the selected face is not planar".to_string()),
            _ => Err("pick a face of an exact solid".into()),
        }
    }

    /// The object's own plane: of a planar curve or surface, or of a solid with one face.
    pub(super) fn object_plane(&self, id: [u8; 16]) -> Result<[P3; 4], String> {
        match self.geometry_for_plane(id)? {
            Geometry::Curve(c) => curve_plane(c),
            Geometry::Solid(_) => match self.scene.exact.get(&id).map(|d| d.faces.len()) {
                Some(1) => self.solid_face_plane(id, 0),
                _ => Err("select one of its planar faces".into()),
            },
            g => super::gumball_object_frame::object_frame(g)
                .map(|(o, [x, y, z])| [o, x, y, z])
                .map_err(|kind| format!("{kind} has no plane of its own")),
        }
    }

    /// The plane of the one selected planar curve, surface or face.
    fn auto_object_plane(&self) -> Result<[P3; 4], String> {
        let ids = self.scene.selected_ids();
        match (self.sel_parts.as_slice(), ids.as_slice()) {
            ([], [id]) => self.object_plane(*id),
            ([(id, PartKind::Face, index)], []) => self.solid_face_plane(id.to_le_bytes(), *index),
            _ => Err("select one planar curve, surface or face".into()),
        }
    }

    /// The selected object's plane with the axes of the mode, for viewport `pane`.
    fn auto_target(&self, pane: usize) -> Option<[P3; 4]> {
        let p = self.auto_cplane.plane?;
        match self.auto_cplane.settings.mode {
            Mode::Object => framed(p[0], p[3], p[1], true),
            Mode::World => world_axes(p),
            Mode::View => {
                let camera = &self.scene.views.get(pane)?.camera;
                let along = |v: P3| framed(p[0], p[3], v, false);
                along(camera.view_axes()[1]).or_else(|| along(camera.forward()))
            }
        }
    }

    /// Every viewport shows its own plane again (until the next `sync`).
    pub(super) fn auto_cplane_lift(&mut self) {
        let mut set = false;
        for v in &mut self.scene.views {
            if let Some(over) = v.auto_cplane.take() {
                if v.camera.cplane == over.shown {
                    v.camera.cplane = over.own;
                } else {
                    set = true; // a view command set another one
                }
            }
        }
        if set {
            self.auto_cplane_pause();
        }
    }

    /// A plane set in another way is shown until the selection changes.
    pub(super) fn auto_cplane_pause(&mut self) {
        self.auto_cplane.paused = Some(self.auto_selected());
    }

    /// The viewports' own planes, whatever is shown over them.
    pub(super) fn own_cplanes(&self) -> Vec<[P3; 4]> {
        let views = self.scene.views.iter();
        views
            .map(|v| v.auto_cplane.map_or(v.camera.cplane, |o| o.own))
            .collect()
    }

    /// The views' planes: the document's, and over the active one's the aligned plane.
    pub(super) fn auto_cplane_refresh(&mut self) {
        let before: Vec<_> = self.scene.views.iter().map(|v| v.auto_cplane).collect();
        self.auto_cplane_lift();
        let planes = self.history.authority.as_ref();
        if let Some(planes) = planes.and_then(|a| a.doc.viewport_cplanes()) {
            for (pane, plane) in self.scene.views.iter_mut().zip(planes) {
                pane.camera.cplane = plane;
            }
        }
        if self.auto_cplane.settings.enabled {
            self.auto_cplane_show(&before);
        }
        self.sync_cplane();
    }

    fn auto_cplane_show(&mut self, before: &[Option<Over>]) {
        let k = self.scene.active;
        let own = self.scene.views[k].camera.cplane;
        // Up to rounding: the document keeps its planes as text.
        let same = |a: &[P3; 4]| {
            let mut both = a.iter().flatten().zip(own.iter().flatten());
            both.all(|(p, q)| (p - q).abs() <= 1e-9 * p.abs().max(1.0))
        };
        if before
            .get(k)
            .copied()
            .flatten()
            .is_some_and(|o| !same(&o.own))
        {
            self.auto_cplane_pause(); // Undo or Redo brought another one
        }
        if self.running_label().is_none() {
            let selected = self.auto_selected();
            if self.auto_cplane.paused.as_ref() != Some(&selected) {
                self.auto_cplane.paused = None;
            }
            let revision = self.history.authority.as_ref();
            let seen = (selected, revision.map_or(0, |a| a.doc.revision()));
            if self.auto_cplane.seen.as_ref() != Some(&seen) {
                self.auto_cplane.plane = self.auto_object_plane().ok();
                self.auto_cplane.seen = Some(seen);
            }
        }
        if self.auto_cplane.paused.is_some() {
            return;
        }
        if let Some(shown) = self.auto_target(k) {
            let v = &mut self.scene.views[k];
            v.auto_cplane = Some(Over { own, shown });
            v.camera.cplane = shown;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::cplane::WORLD;
    use super::super::tests::{app, typed};
    use super::*;
    use crate::buttons::Button;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().unwrap().clone()
    }

    fn steps(a: &App) -> usize {
        let a = a.history.authority.as_ref();
        a.map_or(0, |a| a.doc.undo_count())
    }

    fn shown(a: &App) -> [P3; 4] {
        a.scene.camera().cplane
    }

    fn close(a: &[P3], b: &[P3]) -> bool {
        let mut both = a.iter().flatten().zip(b.iter().flatten());
        both.all(|(p, q)| (p - q).abs() < 1e-9)
    }

    fn select(a: &mut App, objects: &[u32]) {
        a.scene.selected = objects.to_vec();
        a.sync();
    }

    /// Circle 0 is level about (5, 0, 0), circle 1 upright about (1, 2, 3), 2 is a line.
    fn circles() -> App {
        let mut a = app();
        typed(&mut a, "Circle\nw5,0,0\n2\n");
        typed(&mut a, "CPlane World Front\nCircle\nw1,2,3\n2\n");
        typed(&mut a, "CPlane World Top\nLine\nw0,0,0\nw3,4,0\n");
        select(&mut a, &[]);
        a
    }

    /// The plane goes to the selected circle and to the next one, and the viewport's own
    /// comes back with nothing, two objects or a line selected. No Undo step.
    #[test]
    fn the_plane_goes_to_the_selected_object_and_back() {
        let mut a = circles();
        let (own, n) = (shown(&a), steps(&a));
        let others: Vec<_> = a.scene.views.iter().map(|v| v.camera.cplane).collect();
        select(&mut a, &[0]);
        assert_eq!(shown(&a), own, "off until it is turned on");
        typed(&mut a, "AutoAlignCPlane Enabled=Yes\n");
        assert_eq!(last(&a), "AutoAlignCPlane: Enabled=Yes  Mode=Object");
        assert!(
            close(&shown(&a)[..1], &[[5.0, 0.0, 0.0]]),
            "{:?}",
            shown(&a)
        );
        assert!((shown(&a)[3][2].abs() - 1.0).abs() < 1e-9);
        select(&mut a, &[1]);
        let p = shown(&a);
        assert!(close(&p[..1], &[[1.0, 2.0, 3.0]]), "{p:?}");
        assert!((p[3][1].abs() - 1.0).abs() < 1e-9, "{p:?}");
        assert!(
            close(&[cross(p[1], p[2]).unwrap()], &[p[3]]),
            "right-handed"
        );
        assert_eq!(a.runner.cplane.origin, p[0], "commands use it");
        let k = a.scene.active;
        for (i, v) in a.scene.views.iter().enumerate().filter(|(i, _)| *i != k) {
            assert_eq!(v.camera.cplane, others[i], "only the active viewport");
        }
        for none in [&[][..], &[0, 1], &[2]] {
            select(&mut a, &[1]);
            assert_eq!(shown(&a), p);
            select(&mut a, none);
            assert_eq!(shown(&a), own, "{none:?}");
        }
        assert_eq!(steps(&a), n);
        select(&mut a, &[1]);
        typed(&mut a, "AutoAlignCPlane Enabled=No\n");
        assert_eq!(shown(&a), own);
    }

    /// The viewport made active takes the plane; the one left has its own again.
    #[test]
    fn the_active_viewport_is_the_aligned_one() {
        let mut a = circles();
        typed(&mut a, "AutoAlignCPlane Enabled=Yes\n");
        let (k, own) = (a.scene.active, shown(&a));
        select(&mut a, &[1]);
        a.scene.active = (k + 1) % a.scene.views.len();
        a.sync();
        assert_eq!(a.scene.views[k].camera.cplane, own);
        assert!(close(&shown(&a)[..1], &[[1.0, 2.0, 3.0]]));
    }

    /// What was drawn on the aligned plane is there; the plane holds while a command runs
    /// and goes with the object when that moves.
    #[test]
    fn the_plane_holds_while_a_command_runs_and_moves_with_the_object() {
        let mut a = circles();
        typed(&mut a, "AutoAlignCPlane Enabled=Yes\n");
        select(&mut a, &[1]);
        let p = shown(&a);
        typed(&mut a, "Line\n");
        select(&mut a, &[]);
        assert_eq!(shown(&a), p);
        typed(&mut a, "0,0,0\n1,0,0\n");
        let Geometry::Curve(c) = &a.scene.doc.objects.last().unwrap().geometry else {
            panic!("a line");
        };
        let end = [0, 1, 2].map(|i| p[0][i] + p[1][i]);
        assert!(close(&[[c.cvs[4], c.cvs[5], c.cvs[6]]], &[end]), "{c:?}");
        select(&mut a, &[1]);
        let id = a.scene.doc.objects[1].id;
        typed(&mut a, "Move\nw0,0,0\nw10,0,0\n");
        a.scene.reselect(&[id]); // Move lists it last
        a.sync();
        assert!(
            close(&shown(&a)[..1], &[[11.0, 2.0, 3.0]]),
            "{:?}",
            shown(&a)
        );
    }

    /// A CPlane command, its Undo and a view command that sets a plane are shown at once
    /// and until the selection changes; the viewport's own plane is what they set.
    #[test]
    fn a_plane_set_in_another_way_wins_until_the_selection_changes() {
        let mut a = circles();
        typed(&mut a, "AutoAlignCPlane Enabled=Yes\n");
        let own = shown(&a);
        select(&mut a, &[1]);
        let p = shown(&a);
        let n = steps(&a);
        typed(&mut a, "CPlane World Right\n");
        assert_eq!(shown(&a), crate::camera::CPLANE_RIGHT);
        assert_eq!(steps(&a), n + 1);
        select(&mut a, &[]);
        assert_eq!(shown(&a), crate::camera::CPLANE_RIGHT);
        select(&mut a, &[1]);
        assert_eq!(shown(&a), p);
        typed(&mut a, "CPlane Undo\n");
        assert_eq!(last(&a), "CPlane: restored previous construction plane");
        assert_eq!(shown(&a), own, "not the aligned plane");
        // The plane it already had, over an aligned one.
        select(&mut a, &[0]);
        assert_ne!(shown(&a), own);
        typed(&mut a, "CPlane World Top\n");
        assert_eq!(shown(&a), own);
        // CopyCPlaneToAll copies the plane shown.
        select(&mut a, &[1]);
        typed(&mut a, "CopyCPlaneToAll\n");
        assert!(a.scene.views.iter().all(|v| close(&v.camera.cplane, &p)));
        typed(&mut a, "Undo\n");
        select(&mut a, &[]);
        assert_eq!(shown(&a), own);
        // Another viewport's step is not taken for this one's.
        let k = a.scene.active;
        a.scene.active = (k + 1) % a.scene.views.len();
        typed(&mut a, "CPlane World Left\n");
        a.scene.active = k;
        select(&mut a, &[1]);
        assert_eq!(shown(&a), p);
        typed(&mut a, "CPlane Undo\n");
        assert!(last(&a).ends_with("another viewport"), "{}", last(&a));
        assert_eq!(shown(&a), p);
    }

    #[test]
    fn a_view_command_that_sets_a_plane_wins_too() {
        let mut a = app();
        typed(&mut a, "Circle\nw5,0,3\n2\nAutoAlignCPlane Enabled=Yes\n");
        select(&mut a, &[0]);
        assert!(close(&shown(&a)[..1], &[[5.0, 0.0, 3.0]]));
        typed(&mut a, "SetView World Front\n");
        let front = crate::camera::CPLANE_FRONT;
        assert!(close(&shown(&a)[1..], &front[1..]), "{:?}", shown(&a));
        select(&mut a, &[]);
        assert!(close(&shown(&a)[1..], &front[1..]), "{:?}", shown(&a));
    }

    /// Mode=World gives each of the six world directions its world CPlane's axes, and a
    /// sloping plane a level X axis with Y going up.
    #[test]
    fn world_mode_keeps_the_axes_along_the_closest_world_axes() {
        let o = [1.0, 2.0, 3.0];
        for (name, w) in WORLD {
            let (c, s) = (0.6, 0.8); // the object's own axes are turned
            let x = [0, 1, 2].map(|i| c * w[1][i] + s * w[2][i]);
            let y = [0, 1, 2].map(|i| c * w[2][i] - s * w[1][i]);
            let got = world_axes([o, x, y, w[3]]).unwrap();
            assert!(close(&got, &[o, w[1], w[2], w[3]]), "{name}: {got:?}");
        }
        for (z, x, y) in [
            // A roof seen from above, both ways, and along X.
            ([0.0, -0.6, 0.8], [1.0, 0.0, 0.0], [0.0, 0.8, 0.6]),
            ([0.0, 0.6, 0.8], [1.0, 0.0, 0.0], [0.0, 0.8, -0.6]),
            ([0.6, 0.0, 0.8], [0.8, 0.0, -0.6], [0.0, 1.0, 0.0]),
            // Upright, turned about Z: Y is world Z.
            ([0.8, -0.6, 0.0], [0.6, 0.8, 0.0], [0.0, 0.0, 1.0]),
            // Steep: Y goes up.
            ([0.0, 0.8, 0.6], [-1.0, 0.0, 0.0], [0.0, -0.6, 0.8]),
        ] {
            let got = world_axes([o, x, y, z]).unwrap();
            assert!(close(&got, &[o, x, y, z]), "{z:?}: {got:?}");
        }
    }

    /// The modes turn the axes in the object's plane; Mode=View follows the view.
    #[test]
    fn the_modes_turn_the_axes_in_the_objects_plane() {
        let mut a = circles();
        select(&mut a, &[1]);
        typed(&mut a, "AutoAlignCPlane Enabled=Yes Mode=World\n");
        let p = shown(&a);
        assert!(close(&p[2..3], &[[0.0, 0.0, 1.0]]), "{p:?}");
        typed(&mut a, "AutoAlignCPlane Mode=View\n");
        for _ in 0..2 {
            a.nav_drag(Button::Right, 37.0, 21.0, 0);
            let q = shown(&a);
            assert!(close(&[q[0], q[3]], &[p[0], p[3]]), "{q:?}");
            let [_, up, _] = a.scene.camera().view_axes();
            assert!(dot(q[1], up).abs() < 1e-9, "X is level on screen");
            assert!(dot(q[2], up) > 0.0, "Y goes up on screen");
        }
        // A level plane in a front view: Y goes away from the viewer.
        let level = [[0.0; 3], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        a.scene.camera_mut().set_named("Front");
        a.auto_cplane.plane = Some(level);
        let q = a.auto_target(a.scene.active).unwrap();
        assert!(close(&q, &crate::camera::CPLANE_TOP), "{q:?}");
    }

    #[test]
    fn the_prompt_sets_options_until_enter_and_esc_takes_them_back() {
        let mut a = app();
        typed(&mut a, "AutoAlignCPlane\nEnabled\nMode\n");
        let asked = "Automatic CPlane alignment ( Enabled=Yes  Mode=World ):";
        assert_eq!(a.prompt(), asked);
        typed(&mut a, "view\n\n");
        assert_eq!(last(&a), "AutoAlignCPlane: Enabled=Yes  Mode=View");
        typed(&mut a, "AutoAlignCPlane\nEnabled=No\nMode=Object\n\u{1b}");
        assert_eq!(last(&a), "AutoAlignCPlane cancelled");
        typed(&mut a, "AutoAlignCPlane\n\n");
        assert_eq!(last(&a), "AutoAlignCPlane: Enabled=Yes  Mode=View");
        for (bad, why) in [
            ("Enabled=Maybe", "Enabled must be Yes or No"),
            ("Mode=Camera", "Mode must be Object, World or View"),
            ("Sticky=Yes", "Sticky is not implemented yet"),
            ("Please", "unknown option 'Please'"),
        ] {
            typed(&mut a, &format!("AutoAlignCPlane {bad}\n"));
            let said = format!("AutoAlignCPlane: {why}");
            assert!(a.hud.cmd.transcript().contains(&said), "{said}");
            assert!(a.prompt().starts_with("Automatic CPlane"), "asks again");
            typed(&mut a, "\u{1b}");
        }
        assert_eq!(steps(&a), 0);
    }

    /// A line, a curve that is not planar and a mesh are named and leave the plane.
    #[test]
    fn what_has_no_plane_is_refused_by_name() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n3,4,0\n");
        typed(&mut a, "Curve\nw0,0,0\nw1,0,0\nw1,1,0\nw1,1,1\n\n");
        typed(
            &mut a,
            "MeshBox\nXCount=1\nYCount=1\nZCount=1\n0,0,0\n2,2,0\n2\n",
        );
        let own = shown(&a);
        for (k, why) in [
            (0, "a straight line has no plane of its own"),
            (1, "the curve is not planar"),
            (2, "Mesh has no plane of its own"),
        ] {
            select(&mut a, &[k]);
            typed(&mut a, "AutoAlignCPlane Enabled=Yes\n");
            let said = last(&a);
            assert!(
                said.ends_with(&format!("; the CPlane stays: {why}")),
                "{said}"
            );
            assert_eq!(shown(&a), own);
        }
    }

    /// A picked planar face of a solid and a one-face surface; a round face and a whole
    /// solid have no plane.
    #[test]
    #[cfg(feature = "exact")]
    fn a_picked_planar_face_and_a_planar_surface_have_one() {
        let mut a = app();
        typed(&mut a, "Cylinder\n0,0,0\n2\n5\nPlane\nw0,0,7\nw3,2,7\n");
        typed(&mut a, "Box\nw9,0,0\nw11,2,0\n2\n");
        typed(&mut a, "AutoAlignCPlane Enabled=Yes\n");
        let id = u128::from_le_bytes(a.scene.doc.objects[0].id);
        let Geometry::Solid(s) = a.scene.doc.objects[0].geometry.clone() else {
            panic!("an exact solid");
        };
        let faces: Vec<_> = (0..3)
            .map(|k| crate::exact::face_plane(&s, k).unwrap())
            .collect();
        let top = faces.iter().position(|f| f.is_some_and(|p| p[0][2] == 5.0));
        let round = faces.iter().position(Option::is_none);
        select(&mut a, &[]);
        let own = shown(&a);
        a.sel_parts = vec![(id, PartKind::Face, top.unwrap() as u32)];
        a.sync();
        assert!(close(&shown(&a), &faces[top.unwrap()].unwrap()));
        a.sel_parts = vec![(id, PartKind::Face, round.unwrap() as u32)];
        a.sync();
        assert_eq!(shown(&a), own);
        a.sel_parts.clear();
        select(&mut a, &[0]);
        assert_eq!(shown(&a), own);
        select(&mut a, &[1]);
        assert_eq!(shown(&a)[0][2], 7.0, "{:?}", shown(&a));
        assert!((shown(&a)[3][2].abs() - 1.0).abs() < 1e-9);
        select(&mut a, &[2]);
        assert_eq!(shown(&a), own, "a box is more than one plane");
    }

    /// A save writes the viewport's own plane, and the aligned one stays shown.
    #[test]
    fn a_save_keeps_the_viewports_own_plane() {
        let mut a = circles();
        typed(&mut a, "CPlane w0,0,4\nAutoAlignCPlane Enabled=Yes\n");
        let own = shown(&a);
        select(&mut a, &[1]);
        let p = shown(&a);
        let dir = std::env::temp_dir().join(format!("nw-auto-cplane-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.narwhal");
        typed(&mut a, &format!("SaveAs {}\n", file.display()));
        assert!(file.exists(), "{}", last(&a));
        assert_eq!(shown(&a), p);
        typed(&mut a, "IncrementalSave\n");
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        let files: Vec<_> = files
            .iter()
            .map(|f| f.path())
            .filter(|f| f.extension().is_some_and(|e| e == "narwhal"))
            .collect();
        assert_eq!(files.len(), 2, "{files:?} {}", last(&a));
        for file in files {
            let mut b = app();
            typed(&mut b, &format!("Open {}\n", file.display()));
            let layout = b.history.authority.as_ref().unwrap().doc.viewport_layout();
            let layout: serde_json::Value = serde_json::from_str(layout.unwrap()).unwrap();
            let plane = &layout["views"][a.scene.active]["cplane"];
            let plane: [P3; 4] = serde_json::from_value(plane.clone()).unwrap();
            assert!(close(&plane, &own), "{}: {plane:?}", file.display());
            assert!(close(&b.scene.views[a.scene.active].camera.cplane, &own));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// SwapView swaps the viewports' own planes, not the aligned one.
    #[test]
    fn swapped_views_take_their_own_planes() {
        let mut a = app();
        typed(
            &mut a,
            "4View\nCircle\nw5,0,3\n2\nAutoAlignCPlane Enabled=Yes\n",
        );
        select(&mut a, &[]);
        let own = shown(&a);
        select(&mut a, &[0]);
        assert_ne!(shown(&a), own);
        let k = a.scene.active;
        let front = a.scene.views.iter().position(|v| v.name == "Front");
        typed(&mut a, "SwapView\nFront\n");
        assert_eq!(a.scene.active, k);
        assert_eq!(a.scene.views[front.unwrap()].camera.cplane, own);
        assert!(close(&shown(&a)[..1], &[[5.0, 0.0, 3.0]]));
        select(&mut a, &[]);
        assert_eq!(shown(&a), crate::camera::CPLANE_FRONT);
    }

    /// View > Construction Plane and Grid has its own enabled row, which starts it.
    #[test]
    fn auto_align_cplane_is_on_the_view_menu() {
        use narwhal_host_chrome::content::MenuRow;
        let mut a = app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let menus = a.hud.chrome.as_ref().unwrap().menus();
        let (_, view) = menus.iter().find(|(name, _)| name == "View").unwrap();
        let planes = view.iter().find_map(|row| match row {
            MenuRow::Submenu { label, rows, .. } if label == "Construction Plane and Grid" => {
                Some(rows)
            }
            _ => None,
        });
        let row = planes.unwrap().iter().find_map(|row| match row {
            MenuRow::Item {
                label,
                command: Some(command),
                enabled,
                ..
            } if command == "autoaligncplane" => Some((label.clone(), *enabled)),
            _ => None,
        });
        assert_eq!(row, Some(("Auto-align CPlane".to_string(), true)));
        a.run_chrome_command("autoaligncplane");
        assert!(a.prompt().starts_with("Automatic CPlane"), "{}", a.prompt());
    }
}
