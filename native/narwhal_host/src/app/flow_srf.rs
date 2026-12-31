// SPDX-License-Identifier: GPL-3.0-or-later
//! FlowAlongSrf (#94): objects carried from beside a base surface to beside a target
//! surface (`narwhal_pure_core::flow_surface`), as ONE Undo step.
//!
//! * Two parallelograms with even parameters, such as two planes: the flow is one affine
//!   map, applied by the document's exact transform to every kind of object.
//! * `Rigid=Yes`: each object moves as it is, by the frames of the surfaces at the middle of
//!   its exact bounding box.
//! * Otherwise points go exactly to their places, and so does each vertex of a mesh, which
//!   stays the mesh it is. The flow of a curve or an untrimmed surface is no NURBS in
//!   general: `PreserveStructure=No` gives one within the model tolerance, `Yes` moves the
//!   control points only. Both are called approximate and say how far they are off. Solids,
//!   polysurfaces and trimmed surfaces are refused by name.
//!
//! OURS: a place is the parameters of the nearest point of the base, as fractions of its
//! domain, and the height along its normal; the corners picked belong together, and from
//! there the sides follow about the normal, so nothing is mirrored; a typed name stands for
//! the corner where both parameters start; what is beside the base is refused, not flowed on
//! beyond the target; the options' defaults and the wording. Refused by name: trimmed bases
//! and targets, and an object over the seam of a closed base when the target has none there.
use super::{Kind, Session, Step};
use crate::app::curves1::approx_deviation;
use crate::app::curves1::bend::{with_net, New};
use crate::app::curves1::quiet;
use crate::app::meshcmds::drawn;
use crate::app::{App, Changed};
use crate::commands::Effect;
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::flow_surface::{Flow, Refusal};
use narwhal_pure_core::mapped_fit::{self, Net};

const NAME: &str = "FlowAlongSrf";

pub(super) fn options(s: &Session) -> Vec<String> {
    if s.step == Step::Objects {
        return Vec::new();
    }
    let mut out = vec![("Copy", s.copy), ("Rigid", s.rigid)];
    if !s.rigid {
        out.push(("PreserveStructure", s.structure));
    }
    out.into_iter()
        .map(|(name, on)| format!("{name}={}", if on { "Yes" } else { "No" }))
        .collect()
}

pub(super) fn prompt(step: Step) -> &'static str {
    match step {
        Step::Objects => "Select objects to flow along a surface:",
        Step::FlowBase => "Select base surface near a corner:",
        _ => "Select target surface near the matching corner:",
    }
}

fn no(r: Refusal) -> &'static str {
    match r {
        Refusal::Beside => "reaches beyond the base surface",
        Refusal::Normal => "is where a surface has no normal",
        Refusal::Seam => "goes over the seam of the closed base surface",
        Refusal::Net(mapped_fit::Refusal::Invalid) => "has invalid data",
        Refusal::Net(mapped_fit::Refusal::TooFine) => "would need too many control points",
    }
}

/// The corners of a surface in the order of `flow_surface`.
fn corners(net: &Net) -> Option<[P3; 4]> {
    let [[a, b], [c, d]]: [[f64; 2]; 2] = std::array::from_fn(|d| {
        let k = &net.knots[d];
        [k[net.order[d] - 2], k[net.count[d] - 1]]
    });
    let at = |u, v| mapped_fit::point(net, [u, v]);
    Some([at(a, c)?, at(b, c)?, at(b, d)?, at(a, d)?])
}

impl App {
    fn flow_net(&self, id: hd::Id) -> Result<Net, String> {
        let g = self.geometry_of(id).ok_or("is gone")?;
        crate::app::graph_uv::uv_rectangle(&g).map_err(|e| match e.split(' ').next() {
            Some("is" | "has") => e.to_string(),
            _ => format!("cannot be used: {e}"),
        })?;
        let trimmed = "cannot be used: trimmed surfaces are not implemented yet";
        self.net_of(id, &g).ok_or(trimmed.into())
    }

    /// A click on the base or the target: the corner that is nearest in the view.
    pub(super) fn flow_surface_click(&mut self, id: hd::Id, x: f64, y: f64) -> Changed {
        let near = |p: P3| {
            let cam = self.view_camera(x, y)?;
            crate::snap::project(cam, p).map(|(a, b)| (a - x).hypot(b - y))
        };
        let at = self.flow_net(id).ok().and_then(|n| corners(&n));
        let corner = at.map_or(0, |at| {
            let far = at.map(|p| near(p).unwrap_or(f64::INFINITY));
            (1..4).fold(0, |k, i| if far[i] < far[k] { i } else { k })
        });
        self.flow_surface(id, corner)
    }

    /// The base or the target surface, picked near this corner.
    pub(super) fn flow_surface(&mut self, id: hd::Id, corner: usize) -> Changed {
        if let Err(e) = self.flow_net(id) {
            let e = format!("{NAME}: '{}' {e}", self.label_of(id));
            return self.curve_tool_say(e, false);
        }
        let s = self.xf();
        debug_assert_eq!(s.kind, Kind::FlowAlongSrf);
        if s.flow_surface.is_some_and(|(b, _)| b == id) {
            let e = format!("{NAME}: the target must be another surface");
            return self.curve_tool_say(e, false);
        }
        s.set.retain(|k| *k != id);
        if s.set.is_empty() {
            let e = format!("{NAME}: no objects to flow besides the surfaces; nothing changed");
            return self.curve_tool_end(e, false);
        }
        let Some(base) = s.flow_surface else {
            s.flow_surface = Some((id, corner));
            s.step = Step::FlowTarget;
            self.sync();
            return quiet();
        };
        match self.flow_onto(base, (id, corner)) {
            Ok(said) => self.curve_tool_end(format!("{NAME}: {said}"), true),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }

    /// What becomes of one object, and how far that is off.
    fn flowed(&self, id: hd::Id, flow: &Flow, structure: bool) -> Result<(New, f64), String> {
        let said = |e: Refusal| no(e).to_string();
        let g = self.geometry_of(id).ok_or("is gone")?;
        if self.cage_binding_of(id.0).is_some() {
            return Err("is a cage, whose objects would not follow".into());
        }
        if let Geometry::Point(p) = g {
            let (q, off) = flow.point(p).map_err(said)?;
            return Ok((New::Shape(Geometry::Point(q)), off));
        }
        if matches!(g, Geometry::Mesh { .. }) {
            let doc = &self.history.authority.as_ref().ok_or("no document")?.doc;
            let err = |e: hd::Error| e.message().trim().to_string();
            let (from, faces) = doc.mesh_faces(id).map_err(err)?;
            let (to, off) = flow.mesh(&from, &faces).map_err(said)?;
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
            return Ok((New::Mesh(archive, shown), off));
        }
        let net = self.net_of(id, &g).ok_or(
            "is not a curve, an untrimmed surface, a mesh or a point; it flows only with \
             Rigid=Yes",
        )?;
        let made = flow.net(&net, structure).map_err(said)?;
        Ok((New::Shape(with_net(g, made.net)), made.deviation))
    }

    /// The flow itself. `Ok`: what is said of it.
    fn flow_onto(
        &mut self,
        base: (hd::Id, usize),
        target: (hd::Id, usize),
    ) -> Result<String, String> {
        let s = self.xf();
        let (ids, copy, rigid, structure) = (s.set.clone(), s.copy, s.rigid, s.structure);
        let (from, to) = (self.flow_net(base.0)?, self.flow_net(target.0)?);
        let flow = Flow::new((&from, base.1), (&to, target.1), self.model_tolerance())
            .ok_or("a surface has invalid data")?;
        let n = ids.len();
        let what = format!("{n} object{}", if n == 1 { "" } else { "s" });
        let what = if copy {
            format!("a copy of {what}")
        } else {
            what
        };
        let selected = self.scene.selected_ids();
        let affine = flow.affine().filter(|_| !rigid);
        if let Some(m) = affine {
            let names = ids.iter().filter_map(|id| self.display_name(*id)).collect();
            self.perform(Effect::Transform { names, m, copy })?;
            self.scene.keep_after_rebuild = selected;
            return Ok(format!("{what} flowed; exact"));
        }
        let mut new = Vec::new();
        let mut off = 0.0f64;
        for id in &ids {
            let made = if rigid {
                self.flow_rigid(*id, &flow).map(|m| (New::Motion(m), 0.0))
            } else {
                self.flowed(*id, &flow, structure)
            };
            let (made, deviation) = made.map_err(|e| format!("'{}' {e}", self.label_of(*id)))?;
            off = off.max(deviation);
            new.push((*id, made));
        }
        match (copy, rigid) {
            (false, _) => self.bend_in_place(new)?,
            (true, false) => self.bend_copies(NAME, new)?,
            (true, true) => {
                let moves: Vec<_> = new
                    .into_iter()
                    .filter_map(|(id, n)| match n {
                        New::Motion(m) => Some((id, self.display_name(id)?, m)),
                        _ => None,
                    })
                    .collect();
                self.flow_copies(NAME, &moves)?;
            }
        }
        // The caller rebuilds the scene for a changed document, which clears the selection.
        self.scene.keep_after_rebuild = selected;
        let how = match (rigid, off > 0.0) {
            (true, _) => "each moved as it is".to_string(),
            (_, false) => "exact".to_string(),
            _ => approx_deviation(off),
        };
        Ok(format!("{what} flowed; {how}"))
    }

    /// Rigid=Yes: the motion at the middle of the object's exact bounding box.
    fn flow_rigid(&self, id: hd::Id, flow: &Flow) -> Result<[f64; 16], String> {
        if self.cage_binding_of(id.0).is_some() {
            return Err("is a cage, whose objects would not follow".into());
        }
        let middle = match self.geometry_of(id) {
            Some(Geometry::Point(p)) => p,
            _ => {
                let a = self.history.authority.as_ref().ok_or("no document")?;
                let b = a.doc.exact_bounds(id);
                let b = b.map_err(|e| e.message().trim().to_string())?;
                std::array::from_fn(|c| 0.5 * (b[c] + b[c + 3]))
            }
        };
        flow.motion(middle).map_err(|e| match e {
            Refusal::Beside => "has its middle beyond the base surface".into(),
            e => no(e).into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};
    use crate::document::{Face, NurbsCurve, NurbsSurface};
    use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2};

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
        last(a)
    }

    fn last(a: &App) -> hd::Id {
        hd::Id(a.scene.doc.objects.last().unwrap().id)
    }

    fn select(a: &mut App, ids: &[hd::Id]) {
        let at = |id: &hd::Id| a.scene.doc.objects.iter().position(|o| o.id == id.0);
        a.scene.selected = ids.iter().map(|id| at(id).unwrap() as u32).collect();
    }

    /// A surface of degree 2 or 1 by 1 from rows of points (x, y, z, w).
    fn surface(a: &mut App, rows: &[[[f64; 4]; 2]]) -> hd::Id {
        let flat = rows.len() == 2;
        let surface = NurbsSurface {
            order: [if flat { 2 } else { 3 }, 2],
            count: [rows.len(), 2],
            knots: [
                if flat {
                    vec![0., 1.]
                } else {
                    vec![0., 0., 1., 1.]
                },
                vec![0., 1.],
            ],
            cvs: rows
                .iter()
                .flatten()
                .flat_map(|[x, y, z, w]| [x * w, y * w, z * w, *w])
                .collect(),
            rational: !flat,
        };
        let face = Face {
            surface,
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        };
        put(
            a,
            Geometry::Brep {
                faces: vec![face],
                edges: Vec::new(),
            },
        )
    }

    /// 8 by 5 on the world XY plane, the normal up.
    fn base(a: &mut App) -> hd::Id {
        let at = |x, y| [x, y, 0., 1.];
        surface(a, &[[at(0., 0.), at(0., 5.)], [at(8., 0.), at(8., 5.)]])
    }

    /// A quarter of a cylinder of radius 4 about the line x = 20, y = 0, 10 high, the
    /// normal outward.
    fn round(a: &mut App) -> hd::Id {
        let row = |x, y, w| [[x, y, 0., w], [x, y, 10., w]];
        surface(
            a,
            &[
                row(24., 0., 1.),
                row(24., 4., FRAC_1_SQRT_2),
                row(20., 4., 1.),
            ],
        )
    }

    fn name(id: hd::Id) -> String {
        id.to_uuid_string()
    }

    fn run(a: &mut App, ids: &[hd::Id], options: &str, base: hd::Id, target: hd::Id) {
        select(a, ids);
        let names = format!("{}\n{}\n", name(base), name(target));
        typed(a, &format!("{NAME}\n{options}{names}"));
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
        assert!(crate::app::curves1::dist(a, b) < 1e-9, "{a:?} {b:?}");
    }

    fn line(a: &mut App, ends: &str) -> hd::Id {
        typed(a, &format!("Line\n{ends}\n"));
        last(a)
    }

    /// Where the flow from `base` to `round` puts a point.
    fn wrapped(c: &NurbsCurve, z: f64) {
        for h in c.cvs.chunks(4).step_by(c.cvs.len() / 4 - 1) {
            let r = (h[0] / h[3] - 20.).hypot(h[1] / h[3]);
            assert!((r - 4. - z).abs() < 1e-9, "{h:?}");
        }
    }

    /// A line above the base becomes an arc beside the target; one Undo step brings it back.
    #[test]
    fn a_line_goes_round_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let (b, t) = (base(&mut a), round(&mut a));
        let c = line(&mut a, "0,2.5,1\n8,2.5,1");
        let before = curve(&a, c);
        let n = undos(&a);
        typed(&mut a, &format!("SelNone\n{NAME}\n"));
        assert_eq!(a.prompt(), "Select objects to flow along a surface:");
        typed(&mut a, &format!("{}\n", name(c)));
        assert_eq!(
            a.prompt(),
            "Select base surface near a corner ( Copy=No  Rigid=No  PreserveStructure=No ):"
        );
        typed(&mut a, &format!("{}\n", name(b)));
        assert_eq!(
            a.prompt(),
            "Select target surface near the matching corner ( Copy=No  Rigid=No  \
             PreserveStructure=No ):"
        );
        typed(&mut a, &format!("{}\n", name(t)));
        assert!(a.crv_tool.is_none(), "{}", said(&a));
        assert!(
            said(&a).contains("FlowAlongSrf: 1 object flowed; approximate: largest deviation 0.0"),
            "{}",
            said(&a)
        );
        let after = curve(&a, c);
        wrapped(&after, 1.);
        let s = crate::app::curves1::nurbs(&after).unwrap();
        for i in 0..=200 {
            let q = s.point(f64::from(i) / 200.0 * s.domain().1);
            assert!(((q[0] - 20.).hypot(q[1]) - 5.).abs() <= a.model_tolerance());
            assert!((q[2] - 5.).abs() < 1e-9);
        }
        near(s.point(0.), [25., 0., 5.]);
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, c), before);
        // Moved control points only.
        run(&mut a, &[c], "PreserveStructure=Yes\n", b, t);
        assert_eq!(a.scene.selected.len(), 1, "it stays selected");
        assert_eq!(curve(&a, c).cvs.len(), before.cvs.len());
        assert!(said(&a).contains("approximate: largest deviation"));
    }

    /// Plane to plane: every kind of object, exactly.
    #[test]
    fn planes_carry_everything_exactly() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let b = base(&mut a);
        // Upright on x = 30: u along y, v up; the normal is +x. Half as large.
        let at = |y, z| [30., y, z, 1.];
        let t = surface(
            &mut a,
            &[[at(0., 0.), at(0., 2.5)], [at(4., 0.), at(4., 2.5)]],
        );
        typed(&mut a, "Box\n0,0,0\n2,4,0\n3\n");
        let solid = last(&a);
        let c = line(&mut a, "1,1,1\n7,3,2");
        let n = undos(&a);
        run(&mut a, &[solid, c], "", b, t);
        assert!(said(&a).ends_with("FlowAlongSrf: 2 objects flowed; exact"));
        assert_eq!(a.scene.selected.len(), 2, "they stay selected");
        let c = curve(&a, c).cvs;
        assert_eq!(c, [31., 0.5, 0.5, 1., 32., 3.5, 1.5, 1.]);
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let found = doc.exact_bounds(solid).unwrap();
        for (x, y) in found.iter().zip([30., 0., 0., 33., 1., 2.]) {
            assert!((x - y).abs() < 1e-6, "{found:?}");
        }
        assert_eq!(undos(&a), n + 1);
    }

    /// Rigid=Yes on a curved target: the box keeps its size, and Copy its original.
    #[test]
    fn rigid_objects_keep_their_shape() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let (b, t) = (base(&mut a), round(&mut a));
        typed(&mut a, "Box\n3,2,0\n5,3,0\n2\n");
        let solid = last(&a);
        let bounds = |a: &App, id| {
            let doc = &a.history.authority.as_ref().unwrap().doc;
            doc.exact_bounds(id).unwrap()
        };
        let before = bounds(&a, solid);
        let (count, n) = (a.scene.doc.objects.len(), undos(&a));
        run(&mut a, &[solid], "", b, t);
        assert!(said(&a).contains("it flows only with Rigid=Yes; nothing changed"));
        assert_eq!(undos(&a), n);
        run(&mut a, &[solid], "Rigid=Yes\nCopy=Yes\n", b, t);
        assert!(
            said(&a).ends_with("FlowAlongSrf: a copy of 1 object flowed; each moved as it is"),
            "{}",
            said(&a)
        );
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (count + 1, n + 1));
        assert_eq!(bounds(&a, solid), before);
        // At 45 degrees: 2 along the arc and 2 outward, 1 upright, the middle 5 from the axis.
        let after = bounds(&a, last(&a));
        let (m, h) = (5. * FRAC_1_SQRT_2, 2. * FRAC_1_SQRT_2);
        let want = [20. + m - h, m - h, 4.5, 20. + m + h, m + h, 5.5];
        for (x, y) in after.iter().zip(want) {
            assert!((x - y).abs() < 1e-6, "{after:?} {want:?}");
        }
        run(&mut a, &[solid], "Rigid=Yes\n", b, t);
        assert!(said(&a).ends_with("FlowAlongSrf: 1 object flowed; each moved as it is"));
        for (x, y) in bounds(&a, solid).iter().zip(want) {
            assert!((x - y).abs() < 1e-6);
        }
        typed(&mut a, "Undo\n");
        assert_eq!(bounds(&a, solid), before);
    }

    /// Points, a mesh of quads and a surface, moved and copied.
    #[test]
    fn meshes_points_and_surfaces() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let (b, t) = (base(&mut a), round(&mut a));
        typed(&mut a, "MeshPlane\n0,0,0\n8,5,0\n");
        let mesh = last(&a);
        let p = put(&mut a, Geometry::Point([4., 5., 3.]));
        let up = |x, y| [x, y, 2., 1.];
        let s = surface(
            &mut a,
            &[[up(0., 0.), up(0., 5.)], [up(8., 0.), up(8., 5.)]],
        );
        let read = |a: &App, id| {
            let doc = &a.history.authority.as_ref().unwrap().doc;
            doc.mesh_faces(id).unwrap()
        };
        let (from, faces) = read(&a, mesh);
        assert!(faces.iter().any(|f| f[2] != f[3]), "quads");
        let (count, n) = (a.scene.doc.objects.len(), undos(&a));
        run(&mut a, &[mesh, p, s], "Copy=Yes\n", b, t);
        assert!(
            said(&a).contains("FlowAlongSrf: a copy of 3 objects flowed; approximate"),
            "{}",
            said(&a)
        );
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (count + 3, n + 1));
        assert_eq!(read(&a, mesh), (from.clone(), faces.clone()));
        assert_eq!(at(&a, p), [4., 5., 3.]);
        typed(&mut a, "Undo\n");
        run(&mut a, &[mesh, p], "", b, t);
        assert!(said(&a).ends_with("FlowAlongSrf: 2 objects flowed; exact"));
        typed(&mut a, "Undo\n");
        run(&mut a, &[mesh, p, s], "", b, t);
        let (to, same) = read(&a, mesh);
        assert_eq!(same, faces);
        for (v, q) in from.iter().zip(&to) {
            let turn = v[0] / 8.;
            let r = (q[0] - 20.).hypot(q[1]);
            assert!((r - 4.).abs() < 1e-6 && (q[2] - 2. * v[1]).abs() < 1e-6);
            // The rational arc: half its parameter is half its angle.
            if turn == 0.5 {
                assert!((q[1].atan2(q[0] - 20.) - 0.5 * FRAC_PI_2).abs() < 1e-6);
            }
        }
        let h = 7. * FRAC_1_SQRT_2;
        near(at(&a, p), [20. + h, h, 10.]);
        let Some(Geometry::Brep { faces, .. }) = a.geometry_of(s) else {
            panic!("a surface")
        };
        let cvs = &faces[0].surface.cvs;
        near([cvs[0], cvs[1], cvs[2]], [26., 0., 0.]);
        let e = &cvs[cvs.len() - 4..];
        near([e[0], e[1], e[2]], [20., 6., 10.]);
    }

    /// The deformed mesh is lit by its own new normals.
    #[test]
    fn a_mesh_has_new_normals() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let (b, t) = (base(&mut a), round(&mut a));
        typed(&mut a, "MeshPlane\n0,0,0\n8,5,0\n");
        let mesh = last(&a);
        run(&mut a, &[mesh], "", b, t);
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let rebuilt = doc.mesh_archive_with_rebuilt_normals(mesh).unwrap();
        assert!(rebuilt.is_none(), "the stored normals agree with the faces");
    }

    /// A click takes the nearest corner of a surface: the other corner of the target turns
    /// what flows there.
    #[test]
    fn a_click_takes_the_nearest_corner() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let b = base(&mut a);
        let up = |x, y| [x, y, 0., 1.];
        let t = surface(
            &mut a,
            &[[up(10., 0.), up(10., 5.)], [up(18., 0.), up(18., 5.)]],
        );
        let p = put(&mut a, Geometry::Point([2., 1., 1.]));
        typed(&mut a, "ZE\n");
        // (corner of the base, corner of the target, where the point goes)
        for (from, to, want) in [
            ([0.3, 0.3, 0.], [10.3, 0.3, 0.], [12., 1., 1.]),
            ([0.3, 0.3, 0.], [17.7, 4.7, 0.], [16., 4., 1.]),
            ([7.7, 0.3, 0.], [17.7, 0.3, 0.], [12., 1., 1.]),
            // A quarter turn: a fourth along u is a fourth along v.
            ([0.3, 0.3, 0.], [17.7, 0.3, 0.], [16.4, 1.25, 1.]),
            ([0.3, 4.7, 0.], [10.3, 0.3, 0.], [16.4, 1.25, 1.]),
        ] {
            select(&mut a, &[p]);
            typed(&mut a, &format!("{NAME}\n"));
            for (q, id) in [(from, b), (to, t)] {
                let cam = a.view_camera(400., 300.).copied();
                let cam = cam.expect("a view");
                let (x, y) = crate::snap::project(&cam, q).unwrap();
                a.flow_surface_click(id, x, y);
            }
            assert!(a.crv_tool.is_none(), "{}", said(&a));
            near(at(&a, p), want);
            typed(&mut a, "Undo\n");
        }
    }

    /// Refused by name, with nothing changed.
    #[test]
    fn refusals_name_the_object() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        let (b, t) = (base(&mut a), round(&mut a));
        let c = line(&mut a, "1,1,0\n9,1,0");
        let label = a.label_of(c);
        let n = undos(&a);
        for options in ["", "PreserveStructure=Yes\n"] {
            run(&mut a, &[c], options, b, t);
            let want =
                format!("{NAME}: '{label}' reaches beyond the base surface; nothing changed");
            assert!(said(&a).ends_with(&want), "{}", said(&a));
            assert!(a.crv_tool.is_none());
        }
        // A point has no size, but a middle.
        let p = put(&mut a, Geometry::Point([0., 1., 2.]));
        run(&mut a, &[p], "Rigid=Yes\n", b, t);
        near(at(&a, p), [26., 0., 2.]);
        typed(&mut a, "Undo\n");
        let far = put(&mut a, Geometry::Point([30., 1., 0.]));
        run(&mut a, &[far], "Rigid=Yes\n", b, t);
        let want = "has its middle beyond the base surface; nothing changed";
        assert!(said(&a).ends_with(want), "{}", said(&a));
        // What is no surface is asked for again; so is the base itself as the target.
        select(&mut a, &[far]);
        typed(&mut a, &format!("{NAME}\n{}\n", name(c)));
        assert!(said(&a).ends_with(&format!("{NAME}: '{label}' is not a surface")));
        typed(&mut a, &format!("{}\n{}\n", name(b), name(b)));
        assert!(said(&a).ends_with("the target must be another surface"));
        typed(&mut a, "Rigid=Maybe\n");
        assert!(said(&a).ends_with("Rigid: answer Yes or No, not \"Maybe\""));
        a.key(crate::app::Key::Esc, 0, "");
        assert!(a.crv_tool.is_none());
        // Only the surfaces: nothing is left to flow.
        run(&mut a, &[b], "", b, t);
        assert!(said(&a).contains("no objects to flow besides the surfaces; nothing changed"));
        a.key(crate::app::Key::Esc, 0, "");
        // Trimmed surfaces and polysurfaces are no base.
        typed(&mut a, "Box\n0,0,0\n2,4,0\n3\n");
        let solid = last(&a);
        select(&mut a, &[far]);
        typed(&mut a, &format!("{NAME}\n{}\n", name(solid)));
        assert!(said(&a).contains("cannot be used: "), "{}", said(&a));
        a.key(crate::app::Key::Esc, 0, "");
        assert_eq!(undos(&a), n + 3);
        // Rigid=Yes has no control points to move.
        select(&mut a, &[far]);
        typed(&mut a, &format!("{NAME}\nRigid=Yes\n"));
        let want = "Select base surface near a corner ( Copy=No  Rigid=Yes ):";
        assert_eq!(a.prompt(), want);
        a.key(crate::app::Key::Esc, 0, "");
        // A cage: what it holds would not follow.
        a.scene.selected.clear();
        let held = line(&mut a, "1,1,1\n3,2,1");
        a.scene.selected.clear();
        typed(
            &mut a,
            &format!("CageEdit\n{}\n\nBoundingBox\n\n\n\n", name(held)),
        );
        let cage = last(&a);
        assert!(a.cage_binding_of(cage.0).is_some(), "{}", said(&a));
        for options in ["", "Rigid=Yes\n"] {
            run(&mut a, &[cage], options, b, t);
            let want = "is a cage, whose objects would not follow; nothing changed";
            assert!(said(&a).ends_with(want), "{}", said(&a));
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
                } if c == "flowalongsrf" => Some(*enabled),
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
        a.run_chrome_command("flowalongsrf");
        assert!(a
            .prompt()
            .starts_with("Select objects to flow along a surface"));
    }
}
