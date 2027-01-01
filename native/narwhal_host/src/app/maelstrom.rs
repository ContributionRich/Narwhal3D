//! SPDX-License-Identifier: GPL-3.0-or-later
//! Maelstrom (#1884): turns objects about an axis, by the full angle up to a first radius
//! and not at all from a second one on (`narwhal_pure_core::maelstrom`), as ONE Undo step.
//!
//! Points and the vertices of a mesh go exactly to their places, and so does a curve or an
//! untrimmed surface within the first radius, which turns as it is. One that reaches between
//! the radii is no NURBS in general afterwards: `PreserveStructure=No` gives one within the
//! model tolerance, `Yes` moves the control points only. Both are called approximate and say
//! how far they are off. What lies beyond the second radius is left alone. `Rigid=Yes` turns
//! each object as it is, by the angle at the middle of its exact bounding box; solids,
//! polysurfaces and trimmed surfaces move only so and are refused by name otherwise.
//!
//! OURS: the axis is the normal of the CPlane; the smooth fall of the angle between the
//! radii; the second radius must be the larger one; a picked point gives its distance from
//! the axis or its direction from the CPlane's X axis; the defaults and the wording.
use super::bend::{with_net, New};
use super::*;
use crate::app::meshcmds::drawn;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::maelstrom::{Image, Maelstrom, Refusal};
use narwhal_pure_core::mapped_fit;

const NAME: &str = "Maelstrom";

#[derive(Default)]
pub(super) struct Session {
    copy: bool,
    rigid: bool,
    structure: bool,
    /// The radii given so far.
    radii: Vec<f64>,
}

impl Session {
    pub(super) fn options(&self) -> Vec<String> {
        let mut out = vec![("Copy", self.copy), ("Rigid", self.rigid)];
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
            _ => &mut self.structure,
        };
        *flag = yes(value, *flag).ok_or(format!("{option} must be Yes or No"))?;
        Ok(())
    }

    pub(super) fn prompt(&self, points: usize) -> &'static str {
        match (points, self.radii.len()) {
            (0, _) => "Center of the axis:",
            (_, 0) => "First radius, inside which the turn is full:",
            (_, 1) => "Second radius, outside which nothing moves:",
            _ => "Angle in degrees, or a point in its direction:",
        }
    }
}

fn no(r: Refusal) -> &'static str {
    match r {
        Refusal::Axis => "the axis or the angle is not valid",
        Refusal::Radius => "a radius cannot be less than 0",
        Refusal::Order => "the second radius must be larger than the first",
    }
}

fn objects(n: usize) -> String {
    format!("{n} object{}", if n == 1 { "" } else { "s" })
}

impl App {
    /// The center, then points at the radii and in the direction of the angle.
    pub(super) fn maelstrom_point(&mut self, q: P3) -> Changed {
        let [_, x, y, _] = self.scene.camera().cplane;
        let r = self.crv_tool.as_mut().expect("running");
        let Some(center) = r.points.first().copied() else {
            r.points.push(q);
            self.ask_curve_tool();
            return quiet();
        };
        let d: P3 = std::array::from_fn(|c| q[c] - center[c]);
        let along = |v: P3| d[0] * v[0] + d[1] * v[1] + d[2] * v[2];
        let (a, b) = (along(x), along(y));
        let far = a.hypot(b);
        if r.maelstrom.radii.len() < 2 {
            return self.maelstrom_number(far);
        }
        if far < 1e-9 {
            let e = format!("{NAME}: the point is on the axis and has no direction");
            return self.curve_tool_say(e, false);
        }
        self.maelstrom_number(b.atan2(a).to_degrees())
    }

    /// The first radius, the second one, then the angle in degrees.
    pub(super) fn maelstrom_number(&mut self, v: f64) -> Changed {
        let axis = self.scene.camera().cplane[3];
        let r = self.crv_tool.as_mut().expect("running");
        let center = r.points[0];
        let radii = &mut r.maelstrom.radii;
        let (radii, angle) = match radii[..] {
            [] => ([v, f64::MAX], None),
            [first] => ([first, v], None),
            [first, second, ..] => ([first, second], Some(v)),
        };
        let made = Maelstrom::new(center, axis, radii, angle.unwrap_or(0.0).to_radians());
        match (made, angle) {
            (Err(e), _) => self.curve_tool_say(format!("{NAME}: {}", no(e)), false),
            (Ok(m), Some(degrees)) => self.maelstrom_run(&m, degrees),
            (Ok(_), None) => {
                r.maelstrom.radii.push(v);
                self.ask_curve_tool();
                quiet()
            }
        }
    }

    /// What becomes of one object, `None` when it stays as it is, and how far it is off.
    fn twisted(&self, id: hd::Id, m: &Maelstrom) -> Result<(Option<New>, f64), String> {
        let s = &self.crv_tool.as_ref().expect("running").maelstrom;
        if self.cage_binding_of(id.0).is_some() {
            return Err("is a cage, whose objects would not follow".into());
        }
        let g = self.geometry_of(id).ok_or("is gone")?;
        let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
        let err = |e: hd::Error| e.message().trim().to_string();
        if s.rigid {
            let middle = match g {
                Geometry::Point(p) => p,
                _ => {
                    let b = doc.exact_bounds(id).map_err(err)?;
                    std::array::from_fn(|c| 0.5 * (b[c] + b[c + 3]))
                }
            };
            return Ok((m.motion(middle).map(New::Motion), 0.0));
        }
        if let Geometry::Point(p) = g {
            let q = m.point(p);
            return Ok(((q != p).then_some(New::Shape(Geometry::Point(q))), 0.0));
        }
        if matches!(g, Geometry::Mesh { .. }) {
            let (from, faces) = doc.mesh_faces(id).map_err(err)?;
            let to: Vec<P3> = from.iter().map(|p| m.point(*p)).collect();
            if to == from {
                return Ok((None, 0.0));
            }
            let archive = doc.mesh_archive_deformed(id, &to).map_err(err)?;
            // As the mesh stores them (single precision, for some meshes).
            let stored = hd::display::decode(&archive).map_err(err)?;
            let hd::display::DisplayGeometry::Mesh { vertices, .. } = stored else {
                return Err("cannot be shown".into());
            };
            let shown = Geometry::Mesh {
                vertices,
                triangles: drawn(&faces),
            };
            return Ok((Some(New::Mesh(archive, shown)), 0.0));
        }
        let net = self.net_of(id, &g).ok_or(
            "is not a curve, an untrimmed surface, a mesh or a point; twisting it is not \
             implemented yet, it turns only with Rigid=Yes",
        )?;
        let image = m.image(&net, s.structure, self.model_tolerance());
        Ok(match image {
            Ok(Image::Still) => (None, 0.0),
            Ok(Image::Motion(m)) => (Some(New::Motion(m)), 0.0),
            // No control point is near enough to the axis to move.
            Ok(Image::Made(made)) if made.net == net => (None, made.deviation),
            Ok(Image::Made(made)) => (Some(New::Shape(with_net(g, made.net))), made.deviation),
            Err(mapped_fit::Refusal::Invalid) => return Err("has invalid data".into()),
            Err(mapped_fit::Refusal::TooFine) => {
                return Err("would need too many control points".into())
            }
        })
    }

    /// Twists the objects and ends the command. A refusal changes nothing, and another
    /// option or angle can be given.
    fn maelstrom_run(&mut self, m: &Maelstrom, degrees: f64) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let (ids, copy, rigid) = (r.set.clone(), r.maelstrom.copy, r.maelstrom.rigid);
        let mut new = Vec::new();
        let mut off = 0.0f64;
        for id in &ids {
            match self.twisted(*id, m) {
                Ok((n, deviation)) => {
                    off = off.max(deviation);
                    new.extend(n.map(|n| (*id, n)));
                }
                Err(e) => {
                    let name = self.label_of(*id);
                    let e = format!("{NAME}: '{name}' {e}; nothing changed");
                    return self.curve_tool_say(e, false);
                }
            }
        }
        let (n, still) = (new.len(), ids.len() - new.len());
        if n == 0 {
            let why = if off > 0.0 {
                "no control point is within the second radius; use PreserveStructure=No"
            } else {
                "this moves nothing"
            };
            return self.curve_tool_say(format!("{NAME}: {why}; nothing changed"), false);
        }
        // The caller rebuilds the scene for a changed document, which clears the selection.
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        let done = if !copy {
            self.bend_in_place(new)
        } else if new.iter().all(|(_, n)| matches!(n, New::Motion(_))) {
            let moves: Vec<_> = new
                .into_iter()
                .filter_map(|(id, n)| match n {
                    New::Motion(m) => Some((id, self.display_name(id)?, m)),
                    _ => None,
                })
                .collect();
            self.flow_copies(NAME, &moves)
        } else {
            self.bend_copies(NAME, new)
        };
        if let Err(e) = done {
            return self.curve_tool_end(format!("{NAME}: {e}"), false);
        }
        let what = if copy {
            format!("a copy of {}", objects(n))
        } else {
            objects(n)
        };
        let how = match (rigid, off > 0.0) {
            (true, _) => "each moved as it is".to_string(),
            (_, false) => "exact".to_string(),
            _ => approx_deviation(off),
        };
        let rest = match still {
            0 => String::new(),
            n => format!("; {} not moved", objects(n)),
        };
        let angle = py_format_g(degrees);
        let said = format!("{NAME}: {what} twisted by {angle} degrees; {how}{rest}");
        self.curve_tool_end(said, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    use crate::document::{Face, NurbsSurface};
    use std::f64::consts::FRAC_1_SQRT_2;

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undos(a: &App) -> usize {
        let h = a.history.authority.as_ref();
        h.map_or(0, |h| h.doc.undo_count())
    }

    fn last(a: &App) -> hd::Id {
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    fn put(a: &mut App, g: Geometry) -> hd::Id {
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        last(a)
    }

    fn select(a: &mut App, ids: &[hd::Id]) {
        let at = |id: &hd::Id| a.scene.doc.objects.iter().position(|o| o.id == id.0);
        a.scene.selected = ids.iter().map(|id| at(id).unwrap() as u32).collect();
    }

    fn run(a: &mut App, ids: &[hd::Id], answers: &str) {
        select(a, ids);
        typed(a, &format!("{NAME}\n{answers}"));
    }

    fn line(a: &mut App, ends: &str) -> hd::Id {
        typed(a, &format!("SelNone\nLine\n{ends}\n"));
        last(a)
    }

    fn curve(a: &App, id: hd::Id) -> NurbsCurve {
        match a.geometry_of(id) {
            Some(Geometry::Curve(c)) => c,
            g => panic!("{g:?}"),
        }
    }

    fn at(a: &App, id: hd::Id) -> P3 {
        match a.geometry_of(id) {
            Some(Geometry::Point(p)) => p,
            g => panic!("{g:?}"),
        }
    }

    fn near(a: P3, b: P3) {
        assert!(dist(a, b) < 1e-9, "{a:?} {b:?}");
    }

    /// The map the tests use: about the world Z axis, from radius 2 to 6, by 90 degrees.
    fn map() -> Maelstrom {
        let turn = std::f64::consts::FRAC_PI_2;
        Maelstrom::new([0.; 3], [0., 0., 1.], [2., 6.], turn).unwrap()
    }

    /// Acceptance 1, for points: full at the first radius, nothing beyond the second.
    #[test]
    fn points_turn_fully_at_the_first_radius_and_stay_beyond_the_second() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let [p, q, r, c] = [[2., 0., 1.], [6.5, 0., 1.], [4., 0., 0.], [0., 0., 5.]]
            .map(|p| put(&mut a, Geometry::Point(p)));
        let n = undos(&a);
        typed(&mut a, &format!("SelNone\n{NAME}\n"));
        assert_eq!(a.prompt(), "Select objects to twist around an axis:");
        a.key(crate::app::Key::Esc, 0, "");
        select(&mut a, &[p, q, r, c]);
        let options = " ( Copy=No  Rigid=No  PreserveStructure=No ):";
        for (answer, prompt) in [
            (NAME, "Center of the axis"),
            ("0,0,0", "First radius, inside which the turn is full"),
            ("2", "Second radius, outside which nothing moves"),
            ("6", "Angle in degrees, or a point in its direction"),
        ] {
            typed(&mut a, &format!("{answer}\n"));
            assert_eq!(a.prompt(), format!("{prompt}{options}"));
        }
        typed(&mut a, "90\n");
        assert!(a.crv_tool.is_none(), "{}", said(&a));
        let want = "Maelstrom: 2 objects twisted by 90 degrees; exact; 2 objects not moved";
        assert!(said(&a).ends_with(want), "{}", said(&a));
        near(at(&a, p), [0., 2., 1.]);
        assert_eq!(at(&a, q), [6.5, 0., 1.]);
        near(at(&a, r), [4. * FRAC_1_SQRT_2, 4. * FRAC_1_SQRT_2, 0.]);
        assert_eq!((undos(&a), a.scene.selected.len()), (n + 1, 4));
        typed(&mut a, "Undo\n");
        assert_eq!((at(&a, p), at(&a, r)), ([2., 0., 1.], [4., 0., 0.]));
        // The same by picked points: their distances, whatever their height, and a direction.
        run(&mut a, &[p, r], "0,0,0\n0,-2,0\n0,6,0\n0,3,0\n");
        near(at(&a, p), [0., 2., 1.]);
        typed(&mut a, "Undo\n");
        // Clockwise, on a copy.
        let count = a.scene.doc.objects.len();
        run(&mut a, &[p, q], "Copy=Yes\n0,0,0\n2\n6\n-90\n");
        let want = "Maelstrom: a copy of 1 object twisted by -90 degrees; exact; \
                    1 object not moved";
        assert!(said(&a).ends_with(want), "{}", said(&a));
        assert_eq!(a.scene.doc.objects.len(), count + 1);
        near(at(&a, last(&a)), [0., -2., 1.]);
        assert_eq!(at(&a, p), [2., 0., 1.]);
    }

    /// The axis is the normal of the CPlane of the active view.
    #[test]
    fn the_axis_is_the_normal_of_the_cplane() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let p = put(&mut a, Geometry::Point([2., 5., 0.]));
        typed(&mut a, "CPlane\nWorld\nFront\n");
        let z = a.scene.camera().cplane[3];
        near(z, [0., -1., 0.]);
        run(&mut a, &[p], "0,0,0\n2\n6\n90\n");
        near(at(&a, p), [0., 5., 2.]);
    }

    #[test]
    fn a_line_becomes_a_spiral_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let c = line(&mut a, "-8,0,1\n8,0,1");
        let inside = line(&mut a, "-1,0,0\n1,1,0");
        let before = curve(&a, c);
        let n = undos(&a);
        run(&mut a, &[c, inside], "0,0,0\n2\n6\n90\n");
        let text = said(&a);
        let want = "Maelstrom: 2 objects twisted by 90 degrees; approximate: largest deviation 0.0";
        assert!(text.contains(want), "{text}");
        let after = curve(&a, c);
        let after = nurbs(&after).unwrap();
        let (lo, hi) = after.domain();
        let m = map();
        let mut most = 0.0f64;
        for i in 0..=2000 {
            let t = f64::from(i) / 2000.0;
            let to = m.point([-8. + 16. * t, 0., 1.]);
            most = most.max(dist(to, after.point(lo + (hi - lo) * t)));
        }
        assert!(most > 0.0 && most <= 1.05 * a.model_tolerance(), "{most}");
        // Within the first radius the line stays a line.
        let g = curve(&a, inside);
        assert_eq!((g.order, g.cvs.len()), (2, 8));
        near([g.cvs[4], g.cvs[5], g.cvs[6]], [-1., 1., 0.]);
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, c), before);
        // Alone that is exact.
        run(&mut a, &[inside], "0,0,0\n2\n6\n90\n");
        assert!(said(&a).ends_with("1 object twisted by 90 degrees; exact"));
        typed(&mut a, "Undo\n");
        // Only the control points, which are both beyond: nothing is to be moved.
        let n = undos(&a);
        run(&mut a, &[c], "PreserveStructure=Yes\n0,0,0\n2\n6\n90\n");
        let want = "Maelstrom: no control point is within the second radius; \
                    use PreserveStructure=No; nothing changed";
        assert!(said(&a).ends_with(want), "{}", said(&a));
        assert_eq!((undos(&a), curve(&a, c)), (n, before));
        a.key(crate::app::Key::Esc, 0, "");
        let near_by = line(&mut a, "0,0,0\n4,0,0");
        run(
            &mut a,
            &[near_by],
            "PreserveStructure=Yes\n0,0,0\n2\n6\n90\n",
        );
        assert!(said(&a).contains("approximate: largest deviation "));
        let g = curve(&a, near_by);
        assert_eq!((g.order, g.cvs.len()), (2, 8));
        let h = 4. * FRAC_1_SQRT_2;
        near([g.cvs[4], g.cvs[5], g.cvs[6]], [h, h, 0.]);
    }

    #[test]
    fn surfaces_and_meshes_follow_and_can_be_copied() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let face = Face {
            surface: NurbsSurface {
                order: [2, 2],
                count: [2, 2],
                knots: [vec![0., 1.], vec![0., 1.]],
                cvs: [
                    [0., -3., 1., 1.],
                    [0., 3., 1., 1.],
                    [8., -3., 1., 1.],
                    [8., 3., 1., 1.],
                ]
                .concat(),
                rational: false,
            },
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        };
        let edges = Vec::new();
        let s = put(
            &mut a,
            Geometry::Brep {
                faces: vec![face],
                edges,
            },
        );
        typed(&mut a, "SelNone\nMeshPlane\n-7,-7,0\n7,7,0\n");
        let mesh = last(&a);
        let read = |a: &App, id| {
            let doc = &a.history.authority.as_ref().unwrap().doc;
            doc.mesh_faces(id).unwrap()
        };
        let (from, faces) = read(&a, mesh);
        let m = map();
        let (count, n) = (a.scene.doc.objects.len(), undos(&a));
        run(&mut a, &[mesh], "0,0,0\n2\n6\n90\n");
        assert!(said(&a).ends_with("1 object twisted by 90 degrees; exact"));
        let (to, same) = read(&a, mesh);
        assert_eq!(same, faces);
        let mut moved = 0;
        for (p, q) in from.iter().zip(&to) {
            assert!(dist(m.point(*p), *q) < 1e-6);
            moved += usize::from(dist(*p, *q) > 0.1);
        }
        assert!(moved > 10 && moved < from.len());
        let shown = |a: &App| match a.geometry_of(mesh) {
            Some(Geometry::Mesh { vertices, .. }) => vertices,
            g => panic!("{g:?}"),
        };
        let other = shown(&a);
        typed(&mut a, "Undo\n");
        assert!(shown(&a) != other && read(&a, mesh).0 == from);
        // Both as copies: one step.
        run(&mut a, &[mesh, s], "Copy=Yes\n0,0,0\n2\n6\n90\n");
        let text = said(&a);
        assert!(text.contains("a copy of 2 objects twisted by 90 degrees; approximate"));
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (count + 2, n + 1));
        assert_eq!(read(&a, mesh).0, from);
        let Some(Geometry::Brep { faces, .. }) = a.geometry_of(last(&a)) else {
            panic!("a surface")
        };
        let cvs = &faces[0].surface.cvs;
        near([cvs[0], cvs[1], cvs[2]], m.point([0., -3., 1.]));
        // A mesh beyond is left alone.
        run(&mut a, &[mesh], "50,0,0\n2\n6\n90\n");
        assert!(said(&a).ends_with("Maelstrom: this moves nothing; nothing changed"));
        a.key(crate::app::Key::Esc, 0, "");
    }

    /// Acceptance 2: a polysurface is refused by name, and turns as it is with Rigid=Yes.
    #[test]
    fn a_polysurface_turns_only_rigidly() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        // Its middle is at (2, 0), on the first radius; some of it is beyond.
        typed(&mut a, "Box\n1,-4,0\n3,4,0\n2\n");
        let b = last(&a);
        let label = a.label_of(b);
        let p = put(&mut a, Geometry::Point([1., 0., 0.]));
        let bounds = |a: &App, id| {
            let doc = &a.history.authority.as_ref().unwrap().doc;
            doc.exact_bounds(id).unwrap()
        };
        let volume = |a: &App, id| {
            let doc = &a.history.authority.as_ref().unwrap().doc;
            hd::brep_signed_volume(&doc.geometry_archive(id).unwrap()).unwrap()
        };
        let (before, n) = (bounds(&a, b), undos(&a));
        run(&mut a, &[p, b], "0,0,0\n2\n6\n90\n");
        let want = format!(
            "Maelstrom: '{label}' is not a curve, an untrimmed surface, a mesh or a point; \
             twisting it is not implemented yet, it turns only with Rigid=Yes; nothing changed"
        );
        assert!(said(&a).ends_with(&want), "{}", said(&a));
        assert_eq!((undos(&a), at(&a, p)), (n, [1., 0., 0.]));
        // The same run goes on with the option.
        typed(&mut a, "Rigid=Yes\n");
        let want = "Angle in degrees, or a point in its direction ( Copy=No  Rigid=Yes ):";
        assert_eq!(a.prompt(), want);
        typed(&mut a, "90\n");
        let want = "Maelstrom: 2 objects twisted by 90 degrees; each moved as it is";
        assert!(said(&a).ends_with(want), "{}", said(&a));
        let after = bounds(&a, b);
        for (x, y) in after.iter().zip([-4., 1., 0., 4., 3., 2.]) {
            assert!((x - y).abs() < 1e-9, "{after:?}");
        }
        assert!((volume(&a, b) - 32.).abs() < 1e-9);
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(bounds(&a, b), before);
        // A copy, and nothing where the middle is beyond.
        let count = a.scene.doc.objects.len();
        run(&mut a, &[b], "Rigid=Yes\nCopy=Yes\n0,0,0\n2\n6\n90\n");
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (count + 1, n + 1));
        assert!((bounds(&a, last(&a))[0] + 4.).abs() < 1e-9);
        assert_eq!(bounds(&a, b), before);
        run(&mut a, &[b], "Rigid=Yes\n9,0,0\n2\n6\n90\n");
        assert!(said(&a).ends_with("this moves nothing; nothing changed"));
        a.key(crate::app::Key::Esc, 0, "");
    }

    #[test]
    fn what_cannot_be_is_refused_and_changes_nothing() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let p = put(&mut a, Geometry::Point([1., 0., 0.]));
        let held = line(&mut a, "1,1,1\n3,2,1");
        run(&mut a, &[p], "0,0,0\n-1\n");
        assert!(said(&a).ends_with("Maelstrom: a radius cannot be less than 0"));
        typed(&mut a, "2\n2\n");
        let want = "Maelstrom: the second radius must be larger than the first";
        assert!(said(&a).ends_with(want));
        typed(&mut a, "6\n0,0,7\n");
        assert!(said(&a).ends_with("the point is on the axis and has no direction"));
        typed(&mut a, "Copy=perhaps\n");
        assert!(said(&a).ends_with("Copy must be Yes or No"));
        typed(&mut a, "0\n");
        assert!(said(&a).ends_with("Maelstrom: this moves nothing; nothing changed"));
        a.key(crate::app::Key::Esc, 0, "");
        assert_eq!(at(&a, p), [1., 0., 0.]);
        // A cage: what it holds would not follow.
        a.scene.selected.clear();
        let id = held.to_uuid_string();
        typed(&mut a, &format!("CageEdit\n{id}\n\nBoundingBox\n\n\n\n"));
        let cage = last(&a);
        assert!(a.cage_binding_of(cage.0).is_some(), "{}", said(&a));
        for options in ["", "Rigid=Yes\n"] {
            run(&mut a, &[cage], &format!("{options}0,0,0\n2\n6\n90\n"));
            let want = "is a cage, whose objects would not follow; nothing changed";
            assert!(said(&a).ends_with(want), "{}", said(&a));
            a.key(crate::app::Key::Esc, 0, "");
        }
    }

    #[test]
    fn it_has_a_help_line_and_an_enabled_menu_row() {
        use narwhal_host_chrome::content::MenuRow;
        fn row(rows: &[MenuRow]) -> Option<bool> {
            rows.iter().find_map(|r| match r {
                MenuRow::Item {
                    command: Some(c),
                    enabled,
                    ..
                } if c == "maelstrom" => Some(*enabled),
                MenuRow::Submenu { rows, .. } => row(rows),
                _ => None,
            })
        }
        assert!(crate::help_lines::help_line(NAME).is_some());
        assert!(crate::app::HOST_RUN_COMMANDS.contains(&NAME));
        let mut a = app();
        a.width = 1280;
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
        assert_eq!(menus.iter().find_map(|(_, r)| row(r)), Some(true));
        a.run_chrome_command("maelstrom");
        assert!(a
            .prompt()
            .starts_with("Select objects to twist around an axis"));
    }
}
