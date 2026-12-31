//! SPDX-License-Identifier: GPL-3.0-or-later
//! Bend (#1437): bends objects along a spine (`narwhal_pure_core::bend`) as ONE Undo step.
//!
//! Points go exactly where the bend takes them, and so does an object that lies beyond the
//! spine, where the bend is a rigid motion. The bend of another curve or surface is no NURBS
//! in general: `PreserveStructure=No` gives one within the model tolerance
//! (`mapped_fit::fit`), `Yes` moves the control points only. Both are called approximate and
//! say how far they are off. `Rigid=Yes` moves each object as it is, by the motion of the
//! cross-section at the middle of its bounding box; solids and all else bend only so.
//!
//! OURS: command-line options, a typed angle in place of the last point, the defaults and
//! the wording.
use super::*;
use crate::app::curves1::approx_deviation;
use narwhal_pure_core::bend::{Bend, Refusal};
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::mapped_fit::{self, fit, move_points, Mapped, Net};

pub(super) struct Session {
    copy: bool,
    rigid: bool,
    limit: bool,
    symmetric: bool,
    structure: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            copy: false,
            rigid: false,
            limit: true,
            symmetric: false,
            structure: false,
        }
    }
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        let mut out = vec![
            ("Copy", self.copy),
            ("Rigid", self.rigid),
            ("LimitToSpine", self.limit),
            ("Symmetric", self.symmetric),
        ];
        if !self.rigid {
            out.push(("PreserveStructure", self.structure));
        }
        out.into_iter()
            .map(|(name, on)| format!("{name}={}", if on { "Yes" } else { "No" }))
            .collect()
    }

    pub(super) fn set(&mut self, option: &str, value: Option<String>) -> Result<(), String> {
        let flag = match option {
            "Copy" => &mut self.copy,
            "Rigid" => &mut self.rigid,
            "LimitToSpine" => &mut self.limit,
            "Symmetric" => &mut self.symmetric,
            _ => &mut self.structure,
        };
        *flag = yes(value, *flag).ok_or(format!("{option} must be Yes or No"))?;
        Ok(())
    }
}

pub(super) fn prompt(points: usize) -> &'static str {
    match points {
        0 => "Start of the spine:",
        1 => "End of the spine:",
        _ => "Point to bend through, or the angle:",
    }
}

fn no(r: Refusal) -> String {
    match r {
        Refusal::Spine => "Bend: the spine has no length".into(),
        Refusal::Turns => "Bend: that is more than a full turn; choose a smaller angle".into(),
    }
}

/// What becomes of one object.
pub(in crate::app) enum New {
    Shape(Geometry),
    Motion([f64; 16]),
    /// A mesh as it is stored, and as it is shown.
    Mesh(std::sync::Arc<[u8]>, Geometry),
}

const STILL: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

fn points(net: &Net) -> impl Iterator<Item = P3> + '_ {
    net.cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
}

/// The curve or surface with other numbers.
pub(in crate::app) fn with_net(g: Geometry, net: Net) -> Geometry {
    let rational = net.cvs.chunks_exact(4).any(|h| h[3] != 1.0);
    match g {
        Geometry::Brep { mut faces, edges } => {
            faces[0].planar = false;
            faces[0].surface = crate::document::NurbsSurface {
                order: net.order,
                count: net.count,
                knots: net.knots,
                cvs: net.cvs,
                rational,
            };
            Geometry::Brep { faces, edges }
        }
        _ => {
            let [knots, _] = net.knots;
            Geometry::Curve(NurbsCurve {
                order: net.order[0],
                knots,
                cvs: net.cvs,
                rational,
            })
        }
    }
}

impl App {
    /// The next point of the spine, or the one to bend through.
    pub(super) fn bend_point(&mut self, q: P3) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        match r.points[..] {
            [] => r.points.push(q),
            [start] if dist(start, q) < 1e-9 => {
                return self.curve_tool_say(no(Refusal::Spine), false)
            }
            [_] => r.points.push(q),
            [start, end, ..] => return self.bend_run(Bend::through([start, end], q)),
        }
        self.ask_curve_tool();
        quiet()
    }

    /// A typed angle in degrees, counter-clockwise in the CPlane.
    pub(super) fn bend_angle(&mut self, degrees: f64) -> Changed {
        let [_, x, _, z] = self.scene.camera().cplane;
        let p = &self.crv_tool.as_ref().expect("running").points;
        self.bend_run(Bend::by_angle([p[0], p[1]], z, x, degrees.to_radians()))
    }

    /// The numbers of a curve or an untrimmed surface.
    pub(in crate::app) fn net_of(&self, id: hd::Id, g: &Geometry) -> Option<Net> {
        match g {
            Geometry::Curve(c) => Some(Net {
                order: [c.order, 1],
                count: [c.cvs.len() / 4, 1],
                knots: [c.knots.clone(), Vec::new()],
                cvs: c.cvs.clone(),
            }),
            Geometry::Brep { faces, edges }
                if crate::authority::surface_object(faces, edges)
                    && self.trimmed_surface(&id.0).is_none() =>
            {
                let s = &faces[0].surface;
                Some(Net {
                    order: s.order,
                    count: s.count,
                    knots: s.knots.clone(),
                    cvs: s.cvs.clone(),
                })
            }
            _ => None,
        }
    }

    /// The object bent, `None` when the bend leaves it where it is, and how far it is off.
    fn bent(&self, id: hd::Id, bend: &Bend) -> Result<(Option<New>, f64), String> {
        let s = &self.crv_tool.as_ref().expect("running").bend;
        let moved = |m: [f64; 16]| (m != STILL).then_some(New::Motion(m));
        if self.cage_binding_of(id.0).is_some() {
            return Err("is a cage, whose objects would not follow".into());
        }
        let g = self.geometry_of(id).ok_or("is gone")?;
        if s.rigid {
            let (lo, hi) = crate::geom::bounds(&g).ok_or("has no bounding box")?;
            let middle = std::array::from_fn(|c| 0.5 * (lo[c] + hi[c]));
            return Ok((moved(bend.motion(middle)), 0.0));
        }
        if let Geometry::Point(p) = g {
            let q = bend.point(p);
            return Ok(((q != p).then_some(New::Shape(Geometry::Point(q))), 0.0));
        }
        let net = self.net_of(id, &g).ok_or(
            "is not a curve, an untrimmed surface or a point; it bends only with Rigid=Yes",
        )?;
        if let Some(m) = bend.rigid(points(&net)) {
            return Ok((moved(m), 0.0));
        }
        let made = if s.structure {
            move_points(&net, |p| bend.point(p))
        } else {
            fit(&net, |p| bend.point(p), self.model_tolerance())
        };
        let Mapped { net, deviation } = made.map_err(|e| match e {
            mapped_fit::Refusal::Invalid => "has invalid data",
            mapped_fit::Refusal::TooFine => "would need too many control points",
        })?;
        Ok((Some(New::Shape(with_net(g, net))), deviation))
    }

    /// Bends the objects and ends the command. A refusal changes nothing, and another point
    /// can be given.
    fn bend_run(&mut self, bend: Result<Bend, Refusal>) -> Changed {
        let mut bend = match bend {
            Ok(b) => b,
            Err(e) => return self.curve_tool_say(no(e), false),
        };
        let r = self.crv_tool.as_ref().expect("running");
        (bend.limit, bend.symmetric) = (r.bend.limit, r.bend.symmetric);
        let (ids, copy, rigid) = (r.set.clone(), r.bend.copy, r.bend.rigid);
        if copy && rigid {
            let e = "Bend: Rigid with Copy is not implemented yet; nothing changed";
            return self.curve_tool_say(e.into(), false);
        }
        let mut new = Vec::new();
        let mut off = 0.0f64;
        for id in &ids {
            match self.bent(*id, &bend) {
                Ok((n, deviation)) => {
                    off = off.max(deviation);
                    new.extend(n.map(|n| (*id, n)));
                }
                Err(e) => {
                    let name = self.label_of(*id);
                    let e = format!("Bend: '{name}' {e}; nothing changed");
                    return self.curve_tool_say(e, false);
                }
            }
        }
        if new.is_empty() {
            let e = "Bend: the bend moves nothing; nothing changed";
            return self.curve_tool_end(e.into(), false);
        }
        let n = new.len();
        // The caller rebuilds the scene for a changed document, which clears the selection.
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        let done = match copy {
            true => self.bend_copies("Bend", new),
            false => self.bend_in_place(new),
        };
        if let Err(e) = done {
            return self.curve_tool_end(format!("Bend: {e}"), false);
        }
        let what = format!("{n} object{}", if n == 1 { "" } else { "s" });
        let what = if copy {
            format!("a copy of {what}")
        } else {
            what
        };
        let how = match (rigid, off > 0.0) {
            (true, _) => "each moved as it is".to_string(),
            (_, false) => "exact".to_string(),
            _ => approx_deviation(off),
        };
        let angle = py_format_g(bend.angle.abs().to_degrees());
        self.curve_tool_end(format!("Bend: {what} bent by {angle} degrees; {how}"), true)
    }

    /// Changed objects in place, in one Undo step.
    pub(in crate::app) fn bend_in_place(&mut self, new: Vec<(hd::Id, New)>) -> Result<(), String> {
        let names: Vec<String> = new
            .iter()
            .filter_map(|(id, _)| self.display_name(*id))
            .collect();
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_xforms = new
                .iter()
                .filter_map(|(id, n)| match n {
                    New::Motion(m) => Some((id.0, *m)),
                    _ => None,
                })
                .collect();
            a.pending_edits = new
                .iter()
                .filter_map(|(id, n)| match n {
                    New::Mesh(archive, _) => Some((id.0, archive.clone())),
                    _ => None,
                })
                .collect();
        }
        let done = self
            .history
            .modify_each(&mut self.scene.doc, &names, |id, g| {
                match new.iter().find(|(k, _)| k.0 == *id) {
                    Some((_, New::Motion(m))) => crate::geom::transform(g, m)?,
                    Some((_, New::Shape(s) | New::Mesh(_, s))) => *g = s.clone(),
                    None => {}
                }
                Ok(())
            });
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_xforms.clear();
            a.pending_edits.clear();
        }
        done.map(drop)
    }

    /// Changed curves, surfaces and points as new objects, with the attributes of the old
    /// ones, in one Undo step called `what`.
    pub(in crate::app) fn bend_copies(
        &mut self,
        what: &str,
        new: Vec<(hd::Id, New)>,
    ) -> Result<(), String> {
        let names: Vec<String> = new.iter().map(|_| self.history.next_name(what)).collect();
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let said = |e: hd::Error| e.message().to_string();
        let mut made = Vec::new();
        for ((id, n), name) in new.into_iter().zip(names) {
            let twin = a.doc.duplicate_object(id).map_err(said)?;
            let mut o = match n {
                New::Motion(m) => a.doc.transformed_object(id, &m).map_err(said)?,
                New::Shape(g) => {
                    let bytes = crate::authority::encode(&g)?;
                    a.doc
                        .new_object(bytes, twin.attributes.layer)
                        .map_err(said)?
                }
                New::Mesh(archive, _) => a
                    .doc
                    .new_object(archive, twin.attributes.layer)
                    .map_err(said)?,
            };
            (o.id, o.attributes) = (twin.id, twin.attributes);
            o.attributes.name = name;
            made.push(o);
        }
        a.step(what, |t| {
            made.into_iter().try_for_each(|o| t.add_object(o).map(drop))
        })?;
        self.history.refresh_all(&mut self.scene.doc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    use std::f64::consts::PI;

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undos(a: &App) -> usize {
        let h = a.history.authority.as_ref();
        h.map_or(0, |h| h.doc.undo_count())
    }

    fn put(a: &mut App, g: Geometry) -> hd::Id {
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    fn last(a: &App) -> hd::Id {
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    fn curve(a: &App, id: hd::Id) -> NurbsCurve {
        match a.geometry_of(id) {
            Some(Geometry::Curve(c)) => c,
            g => panic!("{g:?}"),
        }
    }

    fn select(a: &mut App, ids: &[hd::Id]) {
        let at = |id: &hd::Id| a.scene.doc.objects.iter().position(|o| o.id == id.0);
        a.scene.selected = ids.iter().map(|id| at(id).unwrap() as u32).collect();
    }

    fn line(a: &mut App, ends: &str) -> hd::Id {
        typed(a, &format!("Line\n{ends}\n"));
        last(a)
    }

    fn face(at: impl Fn(f64, f64) -> P3) -> crate::document::Face {
        crate::document::Face {
            surface: crate::document::NurbsSurface {
                order: [2, 2],
                count: [2, 2],
                knots: [vec![0., 1.], vec![0., 1.]],
                cvs: [[0., 0.], [0., 1.], [1., 0.], [1., 1.]]
                    .iter()
                    .flat_map(|[u, v]| {
                        let p = at(*u, *v);
                        [p[0], p[1], p[2], 1.0]
                    })
                    .collect(),
                rational: false,
            },
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }
    }

    /// Acceptance 1: a line of length 10 along the spine, bent by 90 degrees: a quarter
    /// circle within the tolerance, as long as the line, its end where it has to be.
    #[test]
    fn bend_makes_a_quarter_arc_of_a_line_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = line(&mut a, "0,0,0\n10,0,0");
        let before = curve(&a, c);
        select(&mut a, &[c]);
        let n = undos(&a);
        typed(&mut a, "Bend\n");
        assert_eq!(
            a.prompt(),
            "Start of the spine ( Copy=No  Rigid=No  LimitToSpine=Yes  Symmetric=No  \
             PreserveStructure=No ):"
        );
        typed(&mut a, "0,0,0\n0,0,0\n");
        assert!(said(&a).ends_with("Bend: the spine has no length"));
        typed(&mut a, "10,0,0\n90\n");
        assert!(a.crv_tool.is_none(), "{}", said(&a));
        let after = curve(&a, c);
        let r = 20.0 / PI;
        let s = nurbs(&after).unwrap();
        let (lo, hi) = s.domain();
        let p: Vec<P3> = (0..=1000)
            .map(|i| s.point(lo + (hi - lo) * f64::from(i) / 1000.0))
            .collect();
        for q in &p {
            assert!((dist(*q, [0., r, 0.]) - r).abs() <= 0.01, "{q:?}");
            assert!(q[2] == 0.0);
        }
        let length: f64 = p.windows(2).map(|w| dist(w[0], w[1])).sum();
        assert!((length - 10.0).abs() < 0.01, "{length}");
        assert!(dist(p[0], [0.; 3]) < 1e-12 && dist(p[1000], [r, r, 0.]) < 1e-12);
        assert!(said(&a)
            .contains("Bend: 1 object bent by 90 degrees; approximate: largest deviation 0.0"));
        assert_eq!((a.scene.selected.len(), undos(&a)), (1, n + 1));
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, c), before);
        // The same bend by a point of the circle, and by an angle the other way.
        select(&mut a, &[c]);
        typed(&mut a, &format!("Bend\n0,0,0\n10,0,0\n0,{},0\n", 2.0 * r));
        let same = curve(&a, c);
        for (x, y) in same.cvs.iter().zip(&after.cvs) {
            assert!((x - y).abs() < 1e-12);
        }
        typed(&mut a, "Undo\n");
        select(&mut a, &[c]);
        typed(&mut a, "Bend\n0,0,0\n10,0,0\n-90\n");
        let cvs = curve(&a, c).cvs;
        assert!((cvs[cvs.len() - 3] + r).abs() < 1e-12);
    }

    /// Acceptance 2: with Rigid=Yes a box of six faces goes as it is.
    #[test]
    fn bend_rigid_keeps_a_box_as_it_is() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        // x 9 to 11, y -1 to 1, z 0 to 2.
        let at = [0.0, 2.0].map(|z| [[9., -1., z], [11., -1., z], [11., 1., z], [9., 1., z]]);
        let at: [P3; 8] = std::array::from_fn(|k| at[k / 4][k % 4]);
        a.ensure_authority().unwrap();
        let h = a.history.authority.as_mut().unwrap();
        let layer = h.doc.layers()[0].id;
        let bytes = hd::build::brep_box(at).unwrap();
        let object = h.doc.new_object(bytes, layer).unwrap();
        let b = object.id;
        h.step("Box", |t| t.add_object(object)).unwrap();
        a.history.refresh(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        let volume = |a: &App| {
            let doc = &a.history.authority.as_ref().unwrap().doc;
            hd::brep_signed_volume(&doc.geometry_archive(b).unwrap())
        };
        assert_eq!(volume(&a).ok().map(f64::round), Some(8.0));
        let corners = |a: &App| -> Vec<P3> {
            let Some(Geometry::Brep { faces, .. }) = a.geometry_of(b) else {
                panic!("a polysurface")
            };
            let of = |f: &crate::document::Face| f.surface.cvs.clone();
            let cvs: Vec<f64> = faces.iter().flat_map(of).collect();
            cvs.chunks(4).map(|h| [h[0], h[1], h[2]]).collect()
        };
        let before = corners(&a);
        select(&mut a, &[b]);
        typed(&mut a, "Bend\n0,0,0\n10,0,0\n90\n");
        assert!(said(&a).ends_with("it bends only with Rigid=Yes; nothing changed"));
        assert_eq!(corners(&a), before);
        typed(&mut a, "Rigid=Yes\n");
        assert!(!a.prompt().contains("PreserveStructure"));
        typed(&mut a, "90\n");
        assert!(said(&a).contains("Bend: 1 object bent by 90 degrees; each moved as it is"));
        let after = corners(&a);
        assert_eq!(after.len(), 24);
        // All distances between corners: the same box. Its middle is on the arc's end.
        for i in 0..24 {
            for j in 0..i {
                let (x, y) = (dist(before[i], before[j]), dist(after[i], after[j]));
                assert!((x - y).abs() < 1e-12);
            }
        }
        let r = 20.0 / PI;
        let sum = after
            .iter()
            .fold([0.0; 3], |s: P3, p| [s[0] + p[0], s[1] + p[1], s[2] + p[2]]);
        assert!(dist(sum.map(|x| x / 24.0), [r, r, 1.0]) < 1e-12);
        assert!((volume(&a).unwrap() - 8.0).abs() < 1e-9);
        // It turned with the spine: what was ahead by 1 is now up by 1.
        for (p, q) in before.iter().zip(&after) {
            let want = [r - p[1], r + p[0] - 10.0, p[2]];
            assert!(dist(*q, want) < 1e-12, "{q:?} {want:?}");
        }
    }

    /// Acceptance 3: the angle 0, or a point on the spine's line, changes nothing.
    /// `Angle=90` as a named option bends like the bare number.
    #[test]
    fn bend_angle_as_a_named_option() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = line(&mut a, "0,0,0\n10,0,0");
        select(&mut a, &[c]);
        typed(&mut a, "Bend\n0,0,0\n");
        assert!(!a.prompt().contains("Angle="), "{}", a.prompt());
        assert!(!a.prompt().contains(" Angle )"), "{}", a.prompt());
        typed(&mut a, "10,0,0\n");
        assert!(a.prompt().contains(" Angle )"), "{}", a.prompt());
        typed(&mut a, "Angle=x\n");
        assert!(
            said(&a).ends_with("Angle: type Angle=<degrees>"),
            "{}",
            said(&a)
        );
        typed(&mut a, "Angle=90\n");
        assert!(a.crv_tool.is_none(), "{}", said(&a));
        assert!(said(&a).contains("bent by 90 degrees"), "{}", said(&a));
    }

    #[test]
    fn bend_by_nothing_changes_nothing() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = line(&mut a, "0,0,0\n10,3,0");
        let before = curve(&a, c);
        let n = undos(&a);
        for (rigid, last) in [("No", "0"), ("No", "5,0,0"), ("Yes", "0")] {
            select(&mut a, &[c]);
            typed(
                &mut a,
                &format!("Bend\nRigid={rigid}\n0,0,0\n10,0,0\n{last}\n"),
            );
            assert!(said(&a).ends_with("the bend moves nothing; nothing changed"));
            assert!(a.crv_tool.is_none());
        }
        assert_eq!((curve(&a, c), undos(&a)), (before, n));
    }

    /// Objects before, on and beyond the spine, with the options.
    #[test]
    fn bend_options_say_what_bends() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let before = line(&mut a, "-5,0,0\n-1,2,0");
        let beyond = line(&mut a, "11,0,0\n14,0,3");
        let p = put(&mut a, Geometry::Point([-10., 0., 0.]));
        let r = 20.0 / PI;
        let ends = |a: &App, id| {
            let c = curve(a, id).cvs;
            let e = c.len() - 4;
            ([c[0], c[1], c[2]], [c[e], c[e + 1], c[e + 2]])
        };
        let all = [before, beyond, p];
        let (one, two) = (curve(&a, before), curve(&a, beyond));
        select(&mut a, &all);
        typed(&mut a, "Bend\n0,0,0\n10,0,0\n90\n");
        // Only what is beyond the spine moved: rigidly, so it is exact.
        assert!(said(&a).contains("Bend: 1 object bent by 90 degrees; exact"));
        assert_eq!(curve(&a, before), one);
        let (x, y) = ends(&a, beyond);
        assert!(dist(x, [r, r + 1.0, 0.]) < 1e-12 && dist(y, [r, r + 4.0, 3.]) < 1e-12);
        assert_eq!(curve(&a, beyond).order, 2);
        typed(&mut a, "Undo\n");
        select(&mut a, &all);
        typed(
            &mut a,
            "Bend\nLimitToSpine=No\nSymmetric=Yes\n0,0,0\n10,0,0\n90\n",
        );
        assert!(said(&a).contains("Bend: 3 objects bent by 90 degrees; approximate"));
        let far = |s: f64, h: f64| {
            let t = s / r;
            [(r - h) * t.sin(), r - (r - h) * t.cos()]
        };
        let (x, y) = ends(&a, before);
        let ([p5, q5], [p1, q1]) = (far(5., 0.), far(1., 2.));
        assert!(dist(x, [-p5, q5, 0.]) < 1e-12 && dist(y, [-p1, q1, 0.]) < 1e-12);
        let (_, y) = ends(&a, beyond);
        let [px, py] = far(14., 0.);
        assert!(dist(y, [px, py, 3.]) < 1e-12);
        let Some(Geometry::Point(q)) = a.geometry_of(p) else {
            panic!("a point")
        };
        assert!(dist(q, [-r, r, 0.]) < 1e-12);
        typed(&mut a, "Undo\n");
        assert_eq!((curve(&a, before), curve(&a, beyond)), (one, two));
    }

    /// PreserveStructure=Yes moves the control points of a surface; No keeps the tolerance.
    #[test]
    fn bend_surfaces_with_and_without_their_structure() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let s = put(
            &mut a,
            Geometry::Brep {
                faces: vec![face(|u, v| [10.0 * u, 0.0, 4.0 * v])],
                edges: Vec::new(),
            },
        );
        let surface = |a: &App| match a.geometry_of(s) {
            Some(Geometry::Brep { faces, .. }) => faces[0].surface.clone(),
            g => panic!("{g:?}"),
        };
        let r = 20.0 / PI;
        select(&mut a, &[s]);
        typed(&mut a, "Bend\nPreserveStructure=Yes\n0,0,0\n10,0,0\n90\n");
        let made = surface(&a);
        assert_eq!((made.order, made.count), ([2, 2], [2, 2]));
        // The chord of the quarter circle is off by its height.
        let off = r * (1.0 - 0.5f64.sqrt());
        let t = said(&a);
        let number = t
            .split("largest deviation ")
            .nth(1)
            .unwrap()
            .split(' ')
            .next()
            .unwrap();
        let number: f64 = number.parse().unwrap();
        assert!(number >= 0.99 * off && number < 1.2 * off, "{number} {off}");
        typed(&mut a, "Undo\n");
        select(&mut a, &[s]);
        typed(&mut a, "Bend\n0,0,0\n10,0,0\n90\n");
        let made = surface(&a);
        assert_eq!(made.order, [4, 4]);
        for h in made.cvs.chunks(4 * made.count[1]) {
            // Straight along z still.
            assert!(h.chunks(4).all(|p| (p[0] - h[0]).abs() < 1e-12));
        }
        let ends = &made.cvs[made.cvs.len() - 4..];
        assert!(dist([ends[0], ends[1], ends[2]], [r, r, 4.]) < 1e-12);
    }

    /// Copy=Yes: the original stays, the copy has its layer; one Undo step.
    #[test]
    fn bend_copy_leaves_the_original() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = line(&mut a, "0,0,0\n10,0,0");
        let d = line(&mut a, "12,0,0\n15,0,0");
        let (one, two, n) = (curve(&a, c), curve(&a, d), undos(&a));
        select(&mut a, &[c, d]);
        typed(&mut a, "Bend\nCopy=Yes\n0,0,0\n10,0,0\n90\n");
        assert!(said(&a).contains("Bend: a copy of 2 objects bent by 90 degrees"));
        assert_eq!(a.scene.doc.objects.len(), 4);
        assert_eq!((curve(&a, c), curve(&a, d)), (one, two));
        let r = 20.0 / PI;
        let new = last(&a);
        assert_eq!(a.label_of(new), "Bend2");
        let q = curve(&a, new).cvs;
        assert!(dist([q[0], q[1], q[2]], [r, r + 2.0, 0.]) < 1e-12);
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// Refused by name, with nothing changed and the last point asked for again.
    #[test]
    fn bend_refuses_by_name() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = line(&mut a, "0,0,0\n10,0,0");
        let mesh = put(
            &mut a,
            Geometry::Mesh {
                vertices: vec![[0.; 3], [1., 0., 0.], [0., 1., 0.]],
                triangles: vec![[0, 1, 2]],
            },
        );
        let (before, n) = (curve(&a, c), undos(&a));
        typed(&mut a, "SelNone\nBend\n");
        assert_eq!(a.prompt(), "Select objects to bend:");
        a.key(crate::app::Key::Esc, 0, "");
        for (ids, input, why) in [
            (
                &[c, mesh][..],
                "90",
                "it bends only with Rigid=Yes; nothing changed",
            ),
            (&[c], "361", "more than a full turn; choose a smaller angle"),
            (
                &[c],
                "0.1,0.1,0",
                "more than a full turn; choose a smaller angle",
            ),
            (
                &[c],
                "Copy=Yes\nRigid=Yes\n90",
                "Copy is not implemented yet; nothing changed",
            ),
            (&[c], "Rigid=Maybe", "Rigid must be Yes or No"),
        ] {
            select(&mut a, ids);
            typed(&mut a, &format!("Bend\n0,0,0\n10,0,0\n{input}\n"));
            assert!(said(&a).ends_with(why), "{why}: {}", said(&a));
            assert!(a.crv_tool.is_some(), "{why}");
            a.key(crate::app::Key::Esc, 0, "");
            assert!(a.crv_tool.is_none());
        }
        assert_eq!((curve(&a, c), undos(&a)), (before, n));
        // A cage: what it holds would not follow.
        a.scene.selected.clear();
        let name = c.to_uuid_string();
        typed(&mut a, &format!("CageEdit\n{name}\n\nBoundingBox\n\n\n\n"));
        let cage = last(&a);
        assert!(a.cage_binding_of(cage.0).is_some(), "{}", said(&a));
        select(&mut a, &[cage]);
        typed(&mut a, "Bend\n0,0,0\n10,0,0\n90\n");
        assert!(said(&a).ends_with("is a cage, whose objects would not follow; nothing changed"));
    }
}
