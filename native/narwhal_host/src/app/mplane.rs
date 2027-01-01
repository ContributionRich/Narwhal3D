// SPDX-License-Identifier: GPL-3.0-or-later
//! MPlane (#1802): the active viewport's construction plane goes with an object. The
//! document holds the link and moves the plane in the step that moves the object
//! (`narwhal_host_document`, `viewport_mplanes`).
//!
//! OURS: the prompts. The object is the one selected or a picked one, then the plane by
//! its origin, X axis and orientation; Enter instead of the origin or the X axis takes the
//! current plane's. What the object does as a whole (move, rotate, scale, mirror...) the
//! plane does too; editing its shape or deleting it leaves the plane where it is. A copy
//! takes no plane along. A plane set by CPlane is fixed, so it ends the link. Detach (Remove
//! is taken for it too) returns to the plane from before MPlane.
//!
//! UseObjectPlane takes the object's own plane: of a planar curve or surface as
//! AutoAlignCPlane finds it, and the frame of a box, cylinder and other solid primitive at
//! its centre. Automatic=No leaves the plane where it is when the object moves, until
//! Refresh brings it there. OURS: Enter at the first prompt gives a linked plane a changed
//! Automatic, and Yes brings it to its object at once.
use super::{changed, Changed, Pending, P3};
use crate::app::gumball_object_frame::object_frame;
use crate::app::App;
use crate::document::Geometry;
use narwhal_command_core::text;
use narwhal_host_document as hd;
use narwhal_pure_core::cplane::cross;
use narwhal_pure_core::cplane_ops::cplane_3point;

pub(super) const NAME: &str = "MPlane";

/// The options of the first two prompts, and whether they are there yet.
const OPTIONS: [(&str, bool); 10] = [
    ("Vertical", false),
    ("ZAxis", false),
    ("Attach", false),
    ("UseObjectPlane", true),
    ("Automatic", true),
    ("Detach", true),
    ("Modify", false),
    ("Refresh", true),
    ("Show", false),
    // An alias of Detach, not shown.
    ("Remove", true),
];

pub(super) fn prompt(p: &Pending) -> String {
    let ask = match (p.curve, p.points.len()) {
        (None, _) if p.own_plane => "Select object whose own plane to use",
        (None, _) => "Select object for the construction plane to follow",
        (_, 0) => "Origin of the construction plane. Press Enter to use the current plane",
        (_, 1) => return "X axis direction. Press Enter to keep the current axes:".into(),
        _ => return "Orientation of the construction plane:".into(),
    };
    let yes = if p.automatic { "Yes" } else { "No" };
    let shown = OPTIONS[..9].iter().map(|(name, _)| match *name {
        "Automatic" => format!("Automatic={yes}"),
        name => name.to_string(),
    });
    format!("{ask} ( {} ):", shown.collect::<Vec<_>>().join("  "))
}

/// The option a word names, by two letters or more that fit no other.
fn option(word: &str) -> Option<(&'static str, bool)> {
    let word = word.to_ascii_lowercase();
    let mut fit = (OPTIONS.iter())
        .filter(|(name, _)| word.len() >= 2 && name.to_ascii_lowercase().starts_with(&word));
    fit.next().copied().filter(|_| fit.next().is_none())
}

impl App {
    /// The one selected object is taken; otherwise it asks for one.
    pub(super) fn mplane_start(&mut self) {
        if let [id] = self.scene.selected_ids()[..] {
            self.mplane_object(id);
        } else {
            self.cplane_prompt();
        }
    }

    pub(super) fn mplane_object(&mut self, id: [u8; 16]) -> Changed {
        let Some(p) = &mut self.cplaning else {
            return changed();
        };
        if p.own_plane {
            let name = self.label_of(hd::Id(id));
            return match self.mplane_own(id) {
                Ok(plane) => {
                    self.cplaning.as_mut().expect("running").curve = Some(id);
                    self.mplane_set(plane)
                }
                Err(e) => self.mplane_say(&format!("'{name}': {e}")),
            };
        }
        p.curve = Some(id);
        self.cplane_prompt();
        changed()
    }

    /// The object's own plane, a solid primitive's too. Without the exact kernel a solid is
    /// plain faces that do not say how it was made, so it is refused like a polysurface.
    fn mplane_own(&self, id: [u8; 16]) -> Result<[P3; 4], String> {
        let mut objects = self.scene.doc.objects.iter();
        let solid = match objects.find(|o| o.id == id).map(|o| &o.geometry) {
            Some(g @ Geometry::Solid(_)) => Some(g),
            Some(g @ Geometry::Brep { faces, .. }) if faces.len() > 1 => Some(g),
            _ => None,
        };
        if let Some((o, [x, y, z])) = solid.and_then(|g| object_frame(g).ok()) {
            return Ok([o, x, y, z]);
        }
        self.object_plane(id).map_err(|e| match solid {
            Some(_) => "a polysurface or solid of this kind has no plane of its own".into(),
            None => e,
        })
    }

    /// Whether the plane of viewport `k` follows its object by itself, or would.
    pub(super) fn mplane_automatic(&self, k: usize) -> bool {
        let a = self.history.authority.as_ref();
        a.is_none_or(|a| a.doc.viewport_mplane_due(k).is_none())
    }

    fn mplane_option(&mut self, name: &'static str, value: Option<&str>) -> Changed {
        let Some(p) = &mut self.cplaning else {
            return changed();
        };
        let k = p.viewport;
        match name {
            "Detach" | "Remove" => return self.mplane_detach(k),
            "Refresh" => return self.mplane_refresh(k),
            "UseObjectPlane" => {
                p.own_plane = true;
                let picked = p.curve.take();
                let one = match self.scene.selected_ids()[..] {
                    [id] => Some(id),
                    _ => None,
                };
                if let Some(id) = picked.or(one) {
                    return self.mplane_object(id);
                }
            }
            _ => {
                let on = match value.map(str::to_ascii_lowercase).as_deref() {
                    None => !p.automatic,
                    Some("yes" | "y") => true,
                    Some("no" | "n") => false,
                    Some(_) => return self.mplane_say("Automatic must be Yes or No"),
                };
                p.automatic = on;
            }
        }
        self.cplane_prompt();
        changed()
    }

    fn mplane_say(&mut self, why: &str) -> Changed {
        self.hud.cmd.message(format!("{NAME}: {why}"));
        self.cplane_prompt();
        changed()
    }

    fn mplane_end(&mut self, what: &str) -> Changed {
        self.cplaning = None;
        self.hud.cmd.message(format!("{NAME}: {what}"));
        self.sync();
        changed()
    }

    pub(super) fn mplane_input(&mut self, line: &str) -> Changed {
        let Some(p) = &self.cplaning else {
            return changed();
        };
        let (k, word) = (p.viewport, line.trim().trim_start_matches('_'));
        let [origin, x, y, z] = self.scene.views[k].camera.cplane;
        if p.points.is_empty() {
            let (name, value) = match word.split_once('=') {
                Some((name, value)) => (name.trim(), Some(value.trim())),
                None => (word, None),
            };
            match option(name) {
                Some((name, true)) => return self.mplane_option(name, value),
                Some((name, false)) => {
                    return self.mplane_say(&format!("{name} is not implemented yet"))
                }
                None => {}
            }
        }
        if p.curve.is_none() {
            if word.is_empty() {
                let automatic = p.automatic;
                return self.mplane_keep(k, automatic);
            }
            let mut objects = self.scene.doc.objects.iter();
            let found = objects.find(|o| o.id_string().eq_ignore_ascii_case(word));
            return match found.map(|o| o.id) {
                Some(id) => self.mplane_object(id),
                None => self.mplane_say(&format!("no object {}", text::repr(word))),
            };
        }
        if word.is_empty() {
            return match p.points[..] {
                [] => self.mplane_set([origin, x, y, z]),
                [o] => self.mplane_set([o, x, y, z]),
                _ => self.mplane_say("a point is needed for the orientation"),
            };
        }
        let plane = narwhal_command_core::protocol::CPlane { origin, x, y, z };
        match text::parse_point(word, &plane, p.points.last().copied(), "mm") {
            Ok(q) => self.mplane_point(q),
            Err(e) => self.mplane_say(&e.to_string()),
        }
    }

    pub(super) fn mplane_point(&mut self, q: P3) -> Changed {
        let Some(p) = &mut self.cplaning else {
            return changed();
        };
        match p.points[..] {
            [o, _] | [o] if q == o => self.mplane_say("that is the origin; pick another point"),
            [o, a] => match cplane_3point(o, a, q) {
                Ok(f) => {
                    let z = cross(f.xaxis, f.yaxis).expect("finite frame");
                    self.mplane_set([f.origin, f.xaxis, f.yaxis, z])
                }
                Err(_) => self.mplane_say("that point is on the X axis; pick another"),
            },
            _ => {
                p.points.push(q);
                self.cplane_prompt();
                changed()
            }
        }
    }

    fn mplane_set(&mut self, plane: [P3; 4]) -> Changed {
        let Some((k, id, automatic)) = self
            .cplaning
            .as_ref()
            .and_then(|p| Some((p.viewport, p.curve?, p.automatic)))
        else {
            return changed();
        };
        let id = hd::Id(id);
        let result = self.mplane_step(|t| t.set_viewport_mplane(k, id, plane, automatic));
        let name = self.label_of(id);
        match result {
            Ok(true) if !automatic => self.mplane_end(&format!(
                "the construction plane belongs to '{name}'; Refresh takes it along"
            )),
            Ok(true) => self.mplane_end(&format!("the construction plane follows '{name}'")),
            Ok(false) => self.mplane_end(&format!(
                "the construction plane already follows '{name}'; nothing changed"
            )),
            Err(e) => self.mplane_end(&e),
        }
    }

    /// Whether the plane of viewport `k` belongs to an object; otherwise it says so.
    fn mplane_linked(&self, k: usize) -> Result<(), &'static str> {
        let doc = self.history.authority.as_ref().map(|a| &a.doc);
        doc.and_then(|d| d.viewport_mplane(k))
            .map(|_| ())
            .ok_or("the construction plane of this viewport follows no object; nothing changed")
    }

    fn mplane_detach(&mut self, k: usize) -> Changed {
        if let Err(why) = self.mplane_linked(k) {
            return self.mplane_end(why);
        }
        match self.mplane_step(|t| t.remove_viewport_mplane(k)) {
            Ok(_) => self.mplane_end("detached; the construction plane is the fixed one again"),
            Err(e) => self.mplane_end(&e),
        }
    }

    /// The plane goes to where its object took it, and waits there again if it did before.
    fn mplane_refresh(&mut self, k: usize) -> Changed {
        if let Err(why) = self.mplane_linked(k) {
            return self.mplane_end(why);
        }
        let automatic = self.mplane_automatic(k);
        match self.mplane_step(|t| t.refresh_viewport_mplane(k, automatic)) {
            Ok(true) => self.mplane_end("the construction plane went to its object"),
            Ok(false) => {
                self.mplane_end("the construction plane is at its object already; nothing changed")
            }
            Err(e) => self.mplane_end(&e),
        }
    }

    /// Enter without an object: a linked plane takes a changed Automatic.
    fn mplane_keep(&mut self, k: usize, automatic: bool) -> Changed {
        if self.mplane_linked(k).is_err() || automatic == self.mplane_automatic(k) {
            return self.mplane_end("no object selected; nothing changed");
        }
        let what = if automatic {
            "the construction plane follows its object by itself"
        } else {
            "the construction plane stays when its object moves; Refresh takes it along"
        };
        match self.mplane_step(|t| t.refresh_viewport_mplane(k, automatic)) {
            Ok(_) => self.mplane_end(what),
            Err(e) => self.mplane_end(&e),
        }
    }

    /// ONE Undo step on the viewports' own planes. False: nothing changed, and no step.
    fn mplane_step(
        &mut self,
        edit: impl FnOnce(&mut hd::Transaction) -> hd::Result<()>,
    ) -> Result<bool, String> {
        self.ensure_authority()?;
        let own = self.own_cplanes();
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let said = |e: hd::Error| e.message().to_string();
        a.doc.bind_viewport_cplanes(&own).map_err(said)?;
        let mut t = a.doc.begin(NAME);
        if let Err(e) = edit(&mut t) {
            t.cancel();
            return Err(said(e));
        }
        let changed = t.commit();
        self.auto_cplane_pause();
        self.sync_history_cplanes();
        self.scene.refresh_wires();
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::{app, typed};
    use super::*;
    use crate::camera::{CPLANE_FRONT, CPLANE_TOP};

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().unwrap().clone()
    }

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    fn steps(a: &App) -> usize {
        doc(a).undo_count()
    }

    fn shown(a: &App) -> [P3; 4] {
        a.scene.camera().cplane
    }

    #[track_caller]
    fn same(got: [P3; 4], want: [P3; 4]) {
        let mut both = got.iter().flatten().zip(want.iter().flatten());
        assert!(both.all(|(p, q)| (p - q).abs() < 1e-9), "{got:?}: {want:?}");
    }

    fn id(a: &App, k: usize) -> [u8; 16] {
        doc(a).object_ids()[k].0
    }

    fn select(a: &mut App, ids: &[[u8; 16]]) {
        a.scene.reselect(ids);
        a.sync();
    }

    /// A box from (0,0,0) to (4,2,3) with an upright plane on its side X = 4, whose X axis
    /// is world Y and whose Y axis is world Z. Object 1 is a line.
    const SIDE: [P3; 4] = [
        [4.0, 1.0, 1.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 1.0],
        [1.0, 0.0, 0.0],
    ];
    const SIDE_POINTS: &str = "w4,1,1\nw4,2,1\nw4,1,3\n";

    fn on_a_box() -> App {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n4,2,0\n3\nLine\n9,9,0\n8,8,0\n");
        let first = id(&a, 0);
        select(&mut a, &[first]);
        typed(&mut a, &format!("MPlane\n{SIDE_POINTS}"));
        assert_eq!(last(&a), "MPlane: the construction plane follows 'Box1'");
        same(shown(&a), SIDE);
        a
    }

    /// Acceptance: the box goes 10 in x, so does the plane's origin, exactly and in the
    /// same Undo step. Other viewports and other objects have nothing to do with it.
    #[test]
    fn the_plane_goes_10_further_in_x_with_the_box() {
        let mut a = on_a_box();
        let k = a.scene.active;
        let (n, first, line) = (steps(&a), id(&a, 0), id(&a, 1));
        select(&mut a, &[line]);
        typed(&mut a, "Move\nw0,0,0\nw0,0,7\n");
        assert_eq!(shown(&a), SIDE, "another object");
        select(&mut a, &[first]);
        typed(&mut a, "Move\nw0,0,0\nw10,0,0\n");
        let there = [[14.0, 1.0, 1.0], SIDE[1], SIDE[2], SIDE[3]];
        assert_eq!(shown(&a), there);
        assert_eq!(a.runner.cplane.origin, there[0], "commands use it");
        for (i, v) in a.scene.views.iter().enumerate().filter(|(i, _)| *i != k) {
            assert_eq!(v.camera.cplane[0], [0.0; 3], "viewport {i}");
        }
        assert_eq!(steps(&a), n + 2);
        typed(&mut a, "Undo\n");
        assert_eq!(shown(&a), SIDE);
        assert_eq!(doc(&a).placement_bounds(hd::Id(first)).unwrap()[0], 0.0);
        typed(&mut a, "Redo\n");
        assert_eq!(shown(&a), there);
        typed(&mut a, "Undo\nUndo\nUndo\n");
        assert_eq!(shown(&a), CPLANE_TOP);
        assert_eq!(doc(&a).viewport_mplane(k), None);
    }

    /// By hand: a quarter turn about the world Z axis, a factor of 2, a mirror in X = 0.
    #[test]
    fn the_plane_turns_scales_and_mirrors_with_the_box_and_stays_square() {
        for (what, want) in [
            (
                "Rotate\nw0,0,0\n90\n",
                [[-1.0, 4.0, 1.0], [-1.0, 0.0, 0.0], SIDE[2], [0.0, 1.0, 0.0]],
            ),
            (
                "Scale\nw0,0,0\n2\n",
                [[8.0, 2.0, 2.0], SIDE[1], SIDE[2], SIDE[3]],
            ),
            // The normal is X times Y: the mirrored plane keeps facing +X.
            (
                "Mirror\nCopy=No\nw0,0,0\nw0,1,0\n",
                [[-4.0, 1.0, 1.0], SIDE[1], SIDE[2], SIDE[3]],
            ),
        ] {
            let mut a = on_a_box();
            typed(&mut a, "CPlane World Top\nMPlane\n");
            typed(&mut a, SIDE_POINTS);
            // The commands' own axes are the active CPlane's: run them from another view.
            let k = a.scene.active;
            let other = (0..a.scene.views.len())
                .find(|&i| i != k && a.scene.views[i].camera.cplane == CPLANE_TOP);
            a.scene.active = other.expect("a second viewport on the world plane");
            a.sync();
            let n = steps(&a);
            typed(&mut a, what);
            assert_eq!(steps(&a), n + 1, "{what}: {}", last(&a));
            same(a.scene.views[k].camera.cplane, want);
        }
    }

    /// A shear leans the plane's Y axis: it comes back square, X as the shear takes it. A
    /// map that flattens the plane only moves it.
    #[test]
    fn a_plane_stays_unit_square_and_right_handed_under_any_map() {
        let mut a = on_a_box();
        let k = a.scene.active;
        let object = hd::Id(id(&a, 0));
        let mut moved = |m: [f64; 16]| {
            let doc = &mut a.history.authority.as_mut().unwrap().doc;
            let mut t = doc.begin("Test");
            t.object_moved(object, &m).unwrap();
            t.commit();
            let got = doc.viewport_cplanes().unwrap()[k];
            assert_eq!(doc.undo().unwrap(), "Test");
            got
        };
        // X goes to -Y, Y to 3 X, Z to 4 X + 2 Z.
        #[rustfmt::skip]
        let shear = [
            0.0, 3.0, 4.0, 5.0,
            -1.0, 0.0, 0.0, 0.0,
            0.0, 0.0, 2.0, 0.0,
            0.0, 0.0, 0.0, 1.0,
        ];
        let turned = [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]];
        same(
            moved(shear),
            [[12.0, -4.0, 2.0], turned[0], turned[1], turned[2]],
        );
        // X and Y change places: a mirror.
        #[rustfmt::skip]
        let swap = [
            0.0, 1.0, 0.0, 0.0,
            1.0, 0.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            0.0, 0.0, 0.0, 1.0,
        ];
        same(
            moved(swap),
            [[1.0, 4.0, 1.0], turned[0], turned[1], turned[2]],
        );
        #[rustfmt::skip]
        let flat = [
            1.0, 0.0, 0.0, 0.0,
            0.0, 0.0, 0.0, 6.0,
            0.0, 0.0, 1.0, 0.0,
            0.0, 0.0, 0.0, 1.0,
        ];
        same(moved(flat), [[4.0, 6.0, 1.0], SIDE[1], SIDE[2], SIDE[3]]);
    }

    /// Every option is in the first prompt and the next one; those that are not there yet
    /// are refused by name, and the prompt stays.
    #[test]
    fn the_options_are_listed_and_missing_ones_refused_by_name() {
        let mut a = app();
        typed(&mut a, "Line\n9,9,0\n8,8,0\nMPlane\n");
        let n = steps(&a);
        let all = "( Vertical  ZAxis  Attach  UseObjectPlane  Automatic=Yes  Detach  Modify  \
                   Refresh  Show ):";
        for first in ["Select object for the", "Origin of the"] {
            assert!(a.prompt().starts_with(first), "{}", a.prompt());
            assert!(a.prompt().ends_with(all), "{}", a.prompt());
            for name in ["Vertical", "ZAxis", "Attach", "Modify", "Show"] {
                for word in [name.to_string(), name.to_lowercase(), format!("_{name}")] {
                    typed(&mut a, &format!("{word}\n"));
                    let log = a.hud.cmd.transcript();
                    let said = &log[log.len() - 2];
                    assert_eq!(said, &format!("MPlane: {name} is not implemented yet"));
                    assert!(a.prompt().starts_with(first), "{}", a.prompt());
                }
            }
            let line = id(&a, 0);
            typed(&mut a, &format!("{}\n", hd::Id(line).to_uuid_string()));
        }
        // "Re" may be Refresh or Remove, one letter anything.
        for word in ["Re", "D"] {
            assert!(option(word).is_none(), "{word}");
        }
        assert_eq!(steps(&a), n);
    }

    /// Detach does what Remove does.
    #[test]
    fn detach_returns_to_the_fixed_plane() {
        let mut a = on_a_box();
        let (n, k) = (steps(&a), a.scene.active);
        typed(&mut a, "MPlane Detach\n");
        assert_eq!((shown(&a), steps(&a)), (CPLANE_TOP, n + 1));
        assert!(last(&a).starts_with("MPlane: detached;"), "{}", last(&a));
        assert_eq!(doc(&a).viewport_mplane(k), None);
        let first = id(&a, 0);
        select(&mut a, &[first]);
        typed(&mut a, "Undo\nMPlane\nDetach\n");
        assert_eq!(shown(&a), CPLANE_TOP, "with the object selected too");
        typed(&mut a, "MPlane Detach\n");
        assert!(last(&a).ends_with("follows no object; nothing changed"));
    }

    /// The circle's own plane: its centre, and its axis as the normal; it follows.
    #[test]
    fn use_object_plane_takes_the_plane_of_a_curve() {
        let mut a = app();
        typed(
            &mut a,
            "CPlane World Front\nCircle\nw3,2,1\n2\nCPlane World Top\n",
        );
        let (circle, k) = (id(&a, 0), a.scene.active);
        let on = |a: &App, o: P3| {
            let [p, _, _, z] = shown(a);
            let off = (0..3).map(|i| (p[i] - o[i]).abs()).fold(0.0, f64::max);
            assert!(off < 1e-9 && (z[1].abs() - 1.0).abs() < 1e-9, "{p:?} {z:?}");
        };
        // The object selected, picked afterwards, and named at the prompt before.
        select(&mut a, &[circle]);
        let n = steps(&a);
        typed(&mut a, "MPlane UseObjectPlane\n");
        assert_eq!(last(&a), "MPlane: the construction plane follows 'Circle1'");
        on(&a, [3.0, 2.0, 1.0]);
        assert_eq!(steps(&a), n + 1);
        select(&mut a, &[circle]);
        typed(&mut a, "Undo\nMPlane\nUseObjectPlane\n");
        on(&a, [3.0, 2.0, 1.0]);
        typed(&mut a, "Undo\n");
        select(&mut a, &[]);
        typed(&mut a, "MPlane\nUseObjectPlane\n");
        assert!(a.prompt().starts_with("Select object whose own plane"));
        typed(&mut a, &format!("{}\n", hd::Id(circle).to_uuid_string()));
        on(&a, [3.0, 2.0, 1.0]);
        // An object given before the option is the one whose plane it takes.
        typed(&mut a, "Undo\nMPlane\n");
        let name = hd::Id(circle).to_uuid_string();
        typed(&mut a, &format!("{name}\nUseObjectPlane\n"));
        on(&a, [3.0, 2.0, 1.0]);
        select(&mut a, &[circle]);
        typed(&mut a, "CPlane World Top\nUndo\nMove\nw0,0,0\nw0,0,5\n");
        on(&a, [3.0, 2.0, 6.0]);
        assert_eq!(doc(&a).viewport_mplane(k).unwrap().0, hd::Id(circle));
    }

    /// A box has the frame it was made with, at its centre; without the exact kernel it is
    /// refused. What has no plane is refused by name, and another object can be given.
    #[test]
    fn use_object_plane_of_a_box_and_of_what_has_none() {
        let mut a = app();
        typed(
            &mut a,
            "Box\n0,0,0\n4,2,0\n3\nLine\n9,9,0\n8,8,0\nPoint\n5,5,5\n",
        );
        let (first, line, point) = (id(&a, 0), id(&a, 1), id(&a, 2));
        select(&mut a, &[]);
        let n = steps(&a);
        typed(&mut a, "MPlane UseObjectPlane\n");
        for (id, why) in [
            (line, "'Line1': a straight line has no plane of its own"),
            (point, "'Point1': Point has no plane of its own"),
        ] {
            typed(&mut a, &format!("{}\n", hd::Id(id).to_uuid_string()));
            let log = a.hud.cmd.transcript();
            assert_eq!(log[log.len() - 2], format!("MPlane: {why}"));
            assert!(a.prompt().starts_with("Select object whose own"));
        }
        assert_eq!((steps(&a), shown(&a)), (n, CPLANE_TOP));
        typed(&mut a, &format!("{}\n", hd::Id(first).to_uuid_string()));
        if cfg!(not(feature = "exact")) {
            let log = a.hud.cmd.transcript();
            let why = "a polysurface or solid of this kind has no plane of its own";
            assert_eq!(log[log.len() - 2], format!("MPlane: 'Box1': {why}"));
            assert_eq!((steps(&a), shown(&a)), (n, CPLANE_TOP));
            return;
        }
        let centre = [2.0, 1.0, 1.5];
        same(
            shown(&a),
            [centre, CPLANE_TOP[1], CPLANE_TOP[2], CPLANE_TOP[3]],
        );
        assert_eq!(steps(&a), n + 1);
    }

    /// Automatic=No: the plane stays when the box goes, and Refresh takes it to where the
    /// box took it, over two moves and a turn. Each is its own Undo step.
    #[test]
    fn without_automatic_the_plane_waits_for_refresh() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n4,2,0\n3\n");
        let (first, k) = (id(&a, 0), a.scene.active);
        select(&mut a, &[first]);
        typed(&mut a, &format!("MPlane\nAutomatic=No\n{SIDE_POINTS}"));
        assert_eq!(
            last(&a),
            "MPlane: the construction plane belongs to 'Box1'; Refresh takes it along"
        );
        same(shown(&a), SIDE);
        let n = steps(&a);
        typed(&mut a, "MPlane Refresh\n");
        assert!(last(&a).ends_with("at its object already; nothing changed"));
        assert_eq!(steps(&a), n);
        select(&mut a, &[first]);
        typed(&mut a, "Move\nw0,0,0\nw10,0,0\n");
        select(&mut a, &[first]);
        typed(&mut a, "Move\nw0,0,0\nw0,0,2\n");
        same(shown(&a), SIDE);
        assert_eq!(steps(&a), n + 2);
        typed(&mut a, "MPlane Refresh\n");
        let there = [[14.0, 1.0, 3.0], SIDE[1], SIDE[2], SIDE[3]];
        same(shown(&a), there);
        assert_eq!(steps(&a), n + 3);
        // It waits again. Undo takes the plane back, then the moves it was due after.
        select(&mut a, &[first]);
        typed(&mut a, "Move\nw0,0,0\nw1,0,0\n");
        same(shown(&a), there);
        typed(&mut a, "Undo\nUndo\n");
        same(shown(&a), SIDE);
        typed(&mut a, "Undo\nMPlane Refresh\n");
        same(shown(&a), [[14.0, 1.0, 1.0], SIDE[1], SIDE[2], SIDE[3]]);
        typed(&mut a, "MPlane Detach\n");
        assert_eq!(shown(&a), CPLANE_TOP);
        assert_eq!(doc(&a).viewport_mplane(k), None);
    }

    /// Automatic is shown as the viewport has it; Enter changes it for a linked plane, and
    /// Yes brings the plane to its object.
    #[test]
    fn automatic_changes_for_a_linked_plane() {
        let mut a = on_a_box();
        let first = id(&a, 0);
        let n = steps(&a);
        typed(&mut a, "MPlane Automatic=Maybe\n");
        let log = a.hud.cmd.transcript();
        assert_eq!(log[log.len() - 2], "MPlane: Automatic must be Yes or No");
        typed(&mut a, "\n");
        assert!(last(&a).ends_with("no object selected; nothing changed"));
        typed(&mut a, "MPlane Automatic=No\n");
        assert!(a.prompt().contains("  Automatic=No  "), "{}", a.prompt());
        a.cplane_cancel();
        assert!(a.mplane_automatic(a.scene.active), "Esc leaves it");
        assert_eq!(steps(&a), n);
        typed(&mut a, "MPlane Automatic=No\n\n");
        assert!(last(&a).contains("stays when its object moves"));
        assert_eq!((steps(&a), shown(&a)), (n + 1, SIDE));
        let k = a.scene.active;
        typed(&mut a, "Undo\n");
        assert!(a.mplane_automatic(k), "one Undo step");
        typed(&mut a, "Redo\n");
        assert!(!a.mplane_automatic(k));
        select(&mut a, &[first]);
        typed(&mut a, "Move\nw0,0,0\nw10,0,0\n");
        assert_eq!(shown(&a), SIDE);
        select(&mut a, &[]);
        typed(&mut a, "MPlane\n");
        assert!(a.prompt().contains("  Automatic=No  "), "{}", a.prompt());
        typed(&mut a, "Automatic\n\n");
        assert_eq!(shown(&a)[0], [14.0, 1.0, 1.0], "{}", last(&a));
        assert!(last(&a).ends_with("follows its object by itself"));
        select(&mut a, &[first]);
        typed(&mut a, "Move\nw0,0,0\nw10,0,0\n");
        assert_eq!(shown(&a)[0], [24.0, 1.0, 1.0]);
        // Another viewport has its own, and a fixed plane starts with Yes.
        a.scene.active = (a.scene.active + 1) % a.scene.views.len();
        typed(&mut a, "MPlane\n");
        assert!(a.prompt().contains("  Automatic=Yes  "), "{}", a.prompt());
        a.cplane_cancel();
        select(&mut a, &[]);
        let n = steps(&a);
        typed(&mut a, "MPlane Automatic=No\n\n");
        assert!(last(&a).ends_with("no object selected; nothing changed"));
        assert_eq!(steps(&a), n);
    }

    /// Acceptance: Remove brings the plane from before MPlane back, however often it was
    /// set since and wherever the box went; then the box leaves the plane alone.
    #[test]
    fn remove_returns_to_the_last_fixed_plane() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n4,2,0\n3\nCPlane World Front\n");
        let first = id(&a, 0);
        select(&mut a, &[first]);
        typed(&mut a, &format!("MPlane\n{SIDE_POINTS}"));
        typed(&mut a, "MPlane\nw1,1,3\n\n");
        same(shown(&a), [[1.0, 1.0, 3.0], SIDE[1], SIDE[2], SIDE[3]]);
        typed(&mut a, "Move\nw0,0,0\nw10,0,0\n");
        assert_eq!(shown(&a)[0], [11.0, 1.0, 3.0]);
        let n = steps(&a);
        typed(&mut a, "MPlane Remove\n");
        assert_eq!(shown(&a), CPLANE_FRONT);
        assert_eq!(steps(&a), n + 1);
        typed(&mut a, "Move\nw0,0,0\nw10,0,0\n");
        assert_eq!(shown(&a), CPLANE_FRONT);
        typed(&mut a, "Undo\nUndo\n");
        assert_eq!(shown(&a)[0], [11.0, 1.0, 3.0]);
        typed(&mut a, "Undo\n");
        assert_eq!(shown(&a)[0], [1.0, 1.0, 3.0], "linked again");
        typed(&mut a, "MPlane Remove\n");
        let n = steps(&a);
        typed(&mut a, "MPlane Remove\n");
        assert!(last(&a).ends_with("follows no object; nothing changed"));
        assert_eq!(steps(&a), n);
    }

    /// Each viewport has its own: two follow two objects, and only the active one's ends.
    #[test]
    fn two_viewports_follow_two_objects() {
        let mut a = on_a_box();
        let (k, first, line) = (a.scene.active, id(&a, 0), id(&a, 1));
        let other = (k + 1) % a.scene.views.len();
        a.scene.active = other;
        select(&mut a, &[line]);
        typed(&mut a, "MPlane\nw9,9,0\n\n");
        select(&mut a, &[first, line]);
        typed(&mut a, "Move\nw0,0,0\nw0,0,5\n");
        assert_eq!(a.scene.views[k].camera.cplane[0], [4.0, 1.0, 6.0]);
        assert_eq!(a.scene.views[other].camera.cplane[0], [9.0, 9.0, 5.0]);
        typed(&mut a, "MPlane Remove\n");
        assert_eq!(doc(&a).viewport_mplane(other), None);
        assert_eq!(doc(&a).viewport_mplane(k).unwrap().0, hd::Id(first));
    }

    /// CPlane sets a fixed plane: the box takes it nowhere, and there is nothing to remove.
    #[test]
    fn a_plane_set_by_cplane_is_fixed() {
        let mut a = on_a_box();
        typed(&mut a, "CPlane World Front\nMove\nw0,0,0\nw10,0,0\n");
        assert_eq!(shown(&a), CPLANE_FRONT);
        assert_eq!(doc(&a).viewport_mplane(a.scene.active), None);
        typed(&mut a, "Undo\nUndo\nMove\nw0,0,0\nw10,0,0\n");
        assert_eq!(shown(&a)[0], [14.0, 1.0, 1.0], "Undo links it again");
    }

    /// A copy, an edit of its shape and deleting it leave the plane where it is.
    #[test]
    fn only_the_object_itself_moved_whole_takes_the_plane() {
        let mut a = on_a_box();
        let first = id(&a, 0);
        typed(&mut a, "Copy\nw0,0,0\nw10,0,0\n\n");
        assert_eq!(shown(&a), SIDE);
        let copy = *doc(&a).object_ids().last().unwrap();
        select(&mut a, &[copy.0]);
        typed(&mut a, "Move\nw0,0,0\nw10,0,0\n");
        assert_eq!(shown(&a), SIDE);
        select(&mut a, &[first]);
        typed(&mut a, "Delete\n");
        assert_eq!(shown(&a), SIDE);
        typed(&mut a, "Undo\n");
        select(&mut a, &[first]);
        typed(&mut a, "Move\nw0,0,0\nw10,0,0\n");
        assert_eq!(shown(&a)[0], [14.0, 1.0, 1.0], "the link outlives Undo");
    }

    /// The commands that move objects without the shared transform path.
    #[test]
    fn set_pt_rigid_scale_scale_positions_and_units_take_the_plane_too() {
        let mut a = app();
        typed(&mut a, "Line\n1,0,0\n3,0,0\nMPlane\n");
        let line = id(&a, 0);
        typed(
            &mut a,
            &format!("{}\nw1,0,0\n\n", hd::Id(line).to_uuid_string()),
        );
        assert_eq!(shown(&a)[0], [1.0, 0.0, 0.0], "{}", last(&a));
        select(&mut a, &[line]);
        // Scale reads its points on the plane at the line's start, the other two in the world.
        let at = |a: &mut App, line: &str, x: f64, z: f64| {
            typed(a, line);
            same(
                shown(a),
                [[x, 0.0, z], CPLANE_TOP[1], CPLANE_TOP[2], CPLANE_TOP[3]],
            );
        };
        at(&mut a, "ScalePositions\n0,0,0\n2\n", 3.0, 0.0);
        at(&mut a, "Undo\n", 1.0, 0.0);
        select(&mut a, &[line]);
        at(&mut a, "Scale\nRigid=Yes\n-1,0,0\n2\n", 3.0, 0.0);
        at(&mut a, "Undo\n", 1.0, 0.0);
        select(&mut a, &[line]);
        let auth = a.history.authority.as_mut().unwrap();
        auth.step("Units", |t| t.set_units(3, true)).unwrap();
        let factor = doc(&a).units().1;
        a.sync();
        assert_ne!(shown(&a)[0], [1.0, 0.0, 0.0], "{factor}");
        let b = doc(&a).placement_bounds(hd::Id(line)).unwrap();
        assert!((shown(&a)[0][0] - b[0]).abs() < 1e-9, "{b:?}");
        // SetPt moves a block instance whole.
        let plane = hd::annotation::AnnotationPlane::WORLD_XY;
        let auth = a.history.authority.as_mut().unwrap();
        let made = auth.step("Block", |t| {
            let p = t.add_text("inside", None, &plane)?;
            Ok(t.create_block("Tag", [9.0, 8.0, 7.0], &[p])?.1)
        });
        let block = made.unwrap();
        a.history.refresh(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        select(&mut a, &[block.0]);
        typed(&mut a, "MPlane\nw9,8,7\n\n");
        assert_eq!(shown(&a)[0], [9.0, 8.0, 7.0], "{}", last(&a));
        select(&mut a, &[block.0]);
        typed(&mut a, "SetPt\nSetX=No\nSetY=No\nSetZ=Yes\n0,0,4\n");
        assert_eq!(shown(&a)[0], [9.0, 8.0, 4.0], "{}", last(&a));
    }

    /// Enter takes the current plane, or its axes at a picked origin; what cannot be a
    /// plane is asked for again; Esc and Enter without an object leave everything.
    #[test]
    fn prompts_defaults_and_refusals() {
        let mut a = app();
        typed(&mut a, "Point\n5,0,0\nCPlane World Front\n");
        let (point, n) = (id(&a, 0), steps(&a));
        typed(&mut a, "MPlane\n");
        assert!(
            a.prompt().starts_with("Select object for"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "nothing\n");
        assert!(last(&a).contains("Select object for"));
        typed(&mut a, "\n");
        assert_eq!(last(&a), "MPlane: no object selected; nothing changed");
        select(&mut a, &[point]);
        typed(&mut a, "MPlane\nw1,2,3\nw1,2,3\n");
        assert!(a.prompt().starts_with("X axis"), "{}", a.prompt());
        typed(&mut a, "w4,2,3\nw7,2,3\n\n");
        assert!(a.prompt().starts_with("Orientation"), "{}", a.prompt());
        a.cplane_cancel();
        assert_eq!((steps(&a), shown(&a)), (n, CPLANE_FRONT));
        typed(&mut a, "MPlane\n\n");
        assert_eq!((steps(&a), shown(&a)), (n + 1, CPLANE_FRONT));
        typed(&mut a, "MPlane\n\n");
        assert!(
            last(&a).ends_with("already follows 'Point1'; nothing changed"),
            "{}",
            last(&a)
        );
        assert_eq!(steps(&a), n + 1);
        typed(&mut a, "MPlane\nw1,2,3\n\n");
        same(
            shown(&a),
            [
                [1.0, 2.0, 3.0],
                CPLANE_FRONT[1],
                CPLANE_FRONT[2],
                CPLANE_FRONT[3],
            ],
        );
    }

    /// However often the object is moved, the axes stay the very numbers they are.
    #[test]
    fn moves_do_not_touch_the_axes() {
        let mut a = app();
        typed(&mut a, "Point\n0,0,0\n");
        let point = id(&a, 0);
        for tilt in ["w1,2,3\nw-3,1,7\n", "w3,1,1\nw1,7,2\n", "w-1,5,3\nw2,1,9\n"] {
            select(&mut a, &[point]);
            typed(&mut a, &format!("MPlane\nw0,0,0\n{tilt}"));
            let before = shown(&a);
            typed(&mut a, "Move\nw0,0,0\nw0.1,0.2,0.3\n");
            assert_eq!(shown(&a)[1..], before[1..]);
            assert_ne!(shown(&a)[0], before[0]);
            typed(&mut a, "Undo\n");
        }
    }

    /// The object and the plane's three points are picked in the viewport.
    #[test]
    fn the_object_and_the_points_are_picked() {
        let mut a = app();
        typed(
            &mut a,
            "Point\n1,2,0\nPoint\n1,5,0\nPoint\n-3,2,0\nMPlane\n",
        );
        let to = |a: &App, p: P3| crate::snap::project(a.scene.camera(), p).unwrap();
        let at = |a: &App| to(a, [1.0, 2.0, 0.0]);
        if !a.hud.flag("osnap") {
            a.hud.toggle("osnap");
        }
        let (x, y) = at(&a);
        a.click(x, y);
        assert!(a.prompt().starts_with("Origin of the"), "{}", a.prompt());
        a.click(x, y);
        assert!(a.prompt().starts_with("X axis"), "{}", a.prompt());
        for p in [[1.0, 5.0, 0.0], [-3.0, 2.0, 0.0]] {
            let (x, y) = to(&a, p);
            a.click(x, y);
        }
        let want = [
            [1.0, 2.0, 0.0],
            [0.0, 1.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        ];
        same(shown(&a), want);
        let first = hd::Id(id(&a, 0));
        assert_eq!(
            doc(&a).viewport_mplane(a.scene.active).unwrap().0,
            first,
            "{}",
            last(&a)
        );
    }

    /// A saved file has the plane, the link, the fixed plane and where a waiting plane is
    /// due.
    #[test]
    fn a_saved_file_keeps_the_link() {
        let mut a = on_a_box();
        let k = a.scene.active;
        let first = id(&a, 0);
        typed(&mut a, "MPlane Automatic=No\n\n");
        select(&mut a, &[first]);
        typed(&mut a, "Move\nw0,0,0\nw10,0,0\n");
        let path = std::env::temp_dir().join(format!("mplane-{}.narwhal", std::process::id()));
        let a_doc = &mut a.history.authority.as_mut().unwrap().doc;
        a_doc.save_3dm_copy(&path).unwrap();
        let again = hd::Document::open_3dm(&path);
        std::fs::remove_file(&path).unwrap();
        let again = again.unwrap();
        assert_eq!(again.viewport_mplane(k), doc(&a).viewport_mplane(k));
        assert_eq!(again.viewport_mplane(k).unwrap().1, CPLANE_TOP);
        assert_eq!(again.viewport_cplanes().unwrap()[k], SIDE);
        assert_eq!(again.viewport_mplane_due(k).unwrap()[0], [14.0, 1.0, 1.0]);
        assert!(again.document_user_text().is_empty(), "not the user's text");
    }

    /// AutoAlignCPlane shows its plane over this one, which goes with the box all the same.
    #[test]
    fn an_aligned_plane_over_it_does_not_stop_it() {
        let mut a = on_a_box();
        let (first, k) = (id(&a, 0), a.scene.active);
        typed(&mut a, "Circle\nw4,1,8\n2\nAutoAlignCPlane Enabled=Yes\n");
        let circle = doc(&a).object_ids().last().unwrap().0;
        select(&mut a, &[circle]);
        assert_ne!(shown(&a)[0], SIDE[0]);
        select(&mut a, &[circle, first]);
        typed(&mut a, "Move\nw0,0,0\nw10,0,0\n");
        select(&mut a, &[]);
        assert_eq!(shown(&a)[0], [14.0, 1.0, 1.0]);
        select(&mut a, &[circle]);
        let aligned = shown(&a);
        typed(&mut a, "MPlane\n\n");
        same(shown(&a), aligned);
        assert_eq!(doc(&a).viewport_mplane(k).unwrap().1, CPLANE_TOP);
    }

    /// Its own row under View > Construction Plane and Grid is enabled and starts it.
    #[test]
    fn mplane_is_on_the_view_menu() {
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
            } if command == "mplane" => Some((label.clone(), *enabled)),
            _ => None,
        });
        assert_eq!(row, Some(("Mobile CPlane".to_string(), true)));
        a.run_chrome_command("mplane");
        assert!(
            a.prompt().starts_with("Select object for"),
            "{}",
            a.prompt()
        );
    }
}
