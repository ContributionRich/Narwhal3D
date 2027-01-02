// SPDX-License-Identifier: GPL-3.0-or-later
//! Flow (NEW in the native host; #1438): objects carried from a base curve to a target
//! curve. A point at arc length `s` along the base (measured from the end picked near)
//! goes to arc length `s` along the target (`s * target / base` with Stretch=Yes), its
//! offset kept in the curves' moving frames (`pure_core::xform_affine::flow_maps`: the
//! rotation-minimising frames ArrayCrv's Freeform orientation uses).
//!
//! Exact by construction, never a deformed mesh:
//! * both curves straight: the flow is ONE affine map (rigid, plus a scale along the
//!   target with Stretch=Yes) applied through the document's exact transform, so every
//!   object -- curves, surfaces, solids -- keeps its exact geometry;
//! * Rigid=Yes: each object moves by the rigid frame-to-frame map at the station of its
//!   exact bounding-box centre (the closest base point), so a cylinder stays three exact
//!   faces with its volume;
//! * otherwise (Rigid=No along a curved base or target) points move exactly to their
//!   flowed place, and curves and untrimmed surfaces are refitted within the model
//!   tolerance (`narwhal_pure_core::flow_curve`), the largest deviation measured and said;
//!   never a faceted result.
//!
//! OURS (intended, reported): Copy=No, Rigid=No and Stretch=No to start; deforming solids,
//! polysurfaces, trimmed surfaces or meshes along a curved base or target (Rigid=No) is not
//! implemented yet and refuses the run by name, as does a curve or surface that cannot be
//! refitted within the tolerance; an object whose station would fall past the target's end
//! (Stretch=No) is refused by name; Line, Local, PreserveStructure, TargetSurface,
//! RigidGroups and Roadlike are not implemented yet. A run is ONE Undo record.
use super::super::quiet;
use super::{Kind, Step};
use crate::app::{App, Changed};
use crate::commands::Effect;
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::nearest::{search, Nurbs};
use narwhal_pure_core::xform_affine as xa;

/// A curve is straight when every control point lies on the segment between its ends,
/// in order (so the curve is that segment, traversed once).
pub(super) fn straight(c: &NurbsCurve) -> bool {
    let pts: Vec<P3> = c
        .cvs
        .chunks_exact(4)
        .map(|p| [p[0] / p[3], p[1] / p[3], p[2] / p[3]])
        .collect();
    let (Some(&a), Some(&b)) = (pts.first(), pts.last()) else {
        return false;
    };
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if len <= 1e-12 {
        return false;
    }
    let along = |q: P3| ((q[0] - a[0]) * d[0] + (q[1] - a[1]) * d[1] + (q[2] - a[2]) * d[2]) / len;
    let off = |q: P3| {
        let v = [q[0] - a[0], q[1] - a[1], q[2] - a[2]];
        let x = [
            v[1] * d[2] - v[2] * d[1],
            v[2] * d[0] - v[0] * d[2],
            v[0] * d[1] - v[1] * d[0],
        ];
        (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt() / len
    };
    pts.iter().all(|&q| off(q) <= 1e-12 * len) && pts.windows(2).all(|w| along(w[1]) >= along(w[0]))
}

fn length(n: &Nurbs<'_>) -> Option<f64> {
    narwhal_pure_core::arclength::ArcLengthTable::new(n)
        .map(|t| t.total())
        .filter(|l| l.is_finite() && *l > 0.0)
}

impl App {
    /// A base or target curve picked (`reversed`: picked near its end).
    pub(super) fn flow_curve(&mut self, id: hd::Id, reversed: bool) -> Changed {
        match self.geometry_of(id) {
            Some(Geometry::Curve(c)) if super::super::nurbs(&c).is_some() => {}
            _ => return self.curve_tool_say("Flow: pick a curve".into(), false),
        }
        let s = self.xf();
        debug_assert_eq!(s.kind, Kind::Flow);
        if s.step == Step::FlowBase {
            s.set.retain(|k| *k != id);
            if s.set.is_empty() {
                return self.curve_tool_end(
                    "Flow: no objects to flow besides the base curve; nothing changed".into(),
                    false,
                );
            }
            s.flow_base = Some((id, reversed));
            s.step = Step::FlowTarget;
            self.sync();
            return quiet();
        }
        if s.flow_base.is_some_and(|(b, _)| b == id) {
            return self.curve_tool_say("Flow: the target must be another curve".into(), false);
        }
        s.set.retain(|k| *k != id);
        if s.set.is_empty() {
            return self.curve_tool_end(
                "Flow: no objects to flow besides the curves; nothing changed".into(),
                false,
            );
        }
        let r = self.flow_apply((id, reversed));
        match r {
            Ok(msg) => self.curve_tool_end(msg, true),
            Err(e) => self.curve_tool_end(format!("Flow: {e}; nothing changed"), false),
        }
    }

    /// The flow itself, as ONE Undo record. `Ok`: the report.
    fn flow_apply(&mut self, target: (hd::Id, bool)) -> Result<String, String> {
        let s = self.xf();
        let (ids, copy, rigid, stretch) = (s.set.clone(), s.copy, s.rigid, s.stretch);
        let base = s.flow_base.expect("the base is picked first");
        let curve = |a: &App, id: hd::Id| match a.geometry_of(id) {
            Some(Geometry::Curve(c)) => Ok(c),
            _ => Err("the curves are gone".to_string()),
        };
        let (cb, ct) = (curve(self, base.0)?, curve(self, target.0)?);
        let (nb, nt) = (
            super::super::nurbs(&cb).ok_or("the base is not a curve")?,
            super::super::nurbs(&ct).ok_or("the target is not a curve")?,
        );
        let lb = length(&nb).ok_or("the base curve has no length")?;
        let lt = length(&nt).ok_or("the target curve has no length")?;
        let k = if stretch { lt / lb } else { 1.0 };
        let [_, _, y, z] = self.scene.camera().cplane;
        let names: Vec<(hd::Id, String)> = ids
            .iter()
            .filter_map(|id| self.display_name(*id).map(|n| (*id, n)))
            .collect();
        if names.is_empty() {
            return Err("no objects".into());
        }
        // Both curves straight: one exact affine map for everything.
        if !rigid && straight(&cb) && straight(&ct) {
            let m = xa::flow_maps((&nb, base.1), (&nt, target.1), &[(0.0, 0.0)], k, z, y)
                .and_then(|m| m.into_iter().next())
                .ok_or("the curves have no frame")?;
            let all: Vec<String> = names.iter().map(|(_, n)| n.clone()).collect();
            self.perform(Effect::Transform {
                names: all,
                m,
                copy,
            })?;
            self.scene.rebuild();
            let verb = if copy { "Copied" } else { "Flowed" };
            return Ok(format!(
                "Flow: {verb} {} object(s) along the curve",
                names.len()
            ));
        }
        let closed = super::super::is_closed(&cb);
        if !rigid {
            return self.flow_deform(&names, (&nb, base.1), (&nt, target.1), k, closed, copy);
        }
        // Rigid=Yes: each object moved as it is at its own station.
        let mut stations = Vec::new();
        for (id, _) in &names {
            let label = self.label_of(*id);
            let g = self.geometry_of(*id).ok_or("an object is gone")?;
            let centre = match g {
                Geometry::Point(p) => p,
                _ => {
                    let a = self.history.authority.as_ref().ok_or("no document")?;
                    let b = a
                        .doc
                        .exact_bounds(*id)
                        .map_err(|e| e.message().to_string())?;
                    [
                        (b[0] + b[3]) / 2.0,
                        (b[1] + b[4]) / 2.0,
                        (b[2] + b[5]) / 2.0,
                    ]
                }
            };
            let t = search(&nb, centre, closed).t;
            let sb = xa::length_to(&nb, t, base.1).ok_or("the base cannot be measured")?;
            let st = sb * k;
            if st > lt * (1.0 + 1e-9) + 1e-9 {
                return Err(format!(
                    "'{label}' would land past the target curve's end (Stretch=Yes fits it); \
                     flowing past the end is not implemented yet"
                ));
            }
            stations.push((sb, st.min(lt)));
        }
        let maps = xa::flow_maps((&nb, base.1), (&nt, target.1), &stations, 1.0, z, y)
            .ok_or("the curves have no frame somewhere")?;
        let moves: Vec<(hd::Id, String, [f64; 16])> = names
            .into_iter()
            .zip(maps)
            .map(|((id, n), m)| (id, n, m))
            .collect();
        let count = moves.len();
        if copy {
            self.flow_copies("Flow", &moves)?;
        } else {
            if let Some(a) = self.history.authority.as_mut() {
                a.pending_xforms = moves.iter().map(|(id, _, m)| (id.0, *m)).collect();
            }
            let all: Vec<String> = moves.iter().map(|(_, n, _)| n.clone()).collect();
            let res = self
                .history
                .modify_each(&mut self.scene.doc, &all, |id, g| {
                    let m = moves
                        .iter()
                        .find(|(k, _, _)| k.0 == *id)
                        .map(|(_, _, m)| *m);
                    crate::geom::transform(g, &m.unwrap_or(xa::IDENTITY))
                });
            if let Some(a) = self.history.authority.as_mut() {
                a.pending_xforms.clear();
            }
            res?;
        }
        self.scene.rebuild();
        let verb = if copy { "Copied" } else { "Flowed" };
        Ok(format!("Flow: {verb} {count} object(s) along the curve"))
    }

    /// Rigid=No along a curved base or target: points go exactly to their place; curves
    /// and untrimmed surfaces are refitted within the model tolerance (the reference help
    /// describes Flow as a refit), saying the largest deviation measured; anything else,
    /// or anything that cannot be fitted, is refused by name. ONE Undo record.
    fn flow_deform(
        &mut self,
        names: &[(hd::Id, String)],
        base: (&Nurbs<'_>, bool),
        target: (&Nurbs<'_>, bool),
        stretch: f64,
        closed: bool,
        copy: bool,
    ) -> Result<String, String> {
        use crate::app::curves1::bend::{with_net, New};
        use narwhal_pure_core::flow_curve::{CurveFlow, Refusal};
        let [_, _, y, z] = self.scene.camera().cplane;
        let flow = CurveFlow::new(base, target, stretch, closed, z, y)
            .ok_or("the curves have no frame somewhere")?;
        let tolerance = self.model_tolerance();
        let mut new = Vec::new();
        let mut off = 0.0f64;
        for (id, _) in names {
            let label = self.label_of(*id);
            let no = |e: Refusal| match e {
                Refusal::Past => format!(
                    "'{label}' would land past the target curve's end (Stretch=Yes fits it); \
                     flowing past the end is not implemented yet"
                ),
                Refusal::TooFine => {
                    format!("'{label}' cannot be refitted within the model tolerance {tolerance}")
                }
                Refusal::Invalid => format!("'{label}' has invalid data"),
            };
            if self.cage_binding_of(id.0).is_some() {
                return Err(format!(
                    "'{label}' is a cage, whose objects would not follow"
                ));
            }
            let g = self.geometry_of(*id).ok_or("an object is gone")?;
            if let Geometry::Point(p) = g {
                new.push((*id, New::Shape(Geometry::Point(flow.point(p).map_err(no)?))));
                continue;
            }
            let net = self.net_of(*id, &g).ok_or_else(|| {
                format!(
                    "'{label}': deforming a solid, polysurface, trimmed surface or mesh \
                     along a curved base or target is not implemented yet (Rigid=Yes moves \
                     objects exactly)"
                )
            })?;
            let made = flow.net(&net, tolerance).map_err(no)?;
            off = off.max(made.deviation);
            new.push((*id, New::Shape(with_net(g, made.net))));
        }
        let count = new.len();
        if copy {
            self.bend_copies("Flow", new)?;
        } else {
            self.bend_in_place(new)?;
        }
        self.scene.rebuild();
        let verb = if copy { "Copied" } else { "Flowed" };
        let how = if off > 0.0 {
            crate::app::curves1::approx_deviation(off)
        } else {
            "exact".to_string()
        };
        Ok(format!(
            "Flow: {verb} {count} object(s) along the curve; {how}"
        ))
    }

    /// Copy=Yes at each object's own station: every copy from its source's exact archive
    /// under its own map, as ONE Undo record.
    pub(in crate::app) fn flow_copies(
        &mut self,
        what: &str,
        moves: &[(hd::Id, String, [f64; 16])],
    ) -> Result<(), String> {
        let mut copies = Vec::new();
        let mut sources = Vec::new();
        let mut color = crate::edit::DEFAULT_COLOR;
        for (id, _, m) in moves {
            let o = self
                .scene
                .doc
                .objects
                .iter()
                .find(|o| o.id == id.0)
                .ok_or("an object is gone")?;
            color = o.color;
            let mut g = o.geometry.clone();
            crate::geom::transform(&mut g, m)?;
            // Every copy, solid or not, names ITS OWN source (in copy order): the
            // authority pairs added objects with this queue one for one.
            sources.push((*id, *m));
            copies.push(g);
        }
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_copies = sources;
        }
        let attrs = self.history.named(what, vec![None; copies.len()]);
        self.history.set_new_attrs(attrs, Vec::new());
        let made = self.history.add_all(&mut self.scene.doc, copies, color);
        if let Some(a) = self.history.authority.as_mut() {
            a.pending_copies.clear();
            a.pending_attrs.clear();
        }
        made.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::super::tests::{app, typed};
    use super::*;

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    fn log(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }
    fn said(a: &App, text: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.contains(text))
            || a.prompts_seen.iter().any(|l| l.contains(text))
    }
    fn name(a: &App, k: usize) -> String {
        a.scene.doc.objects[k].id_string()
    }
    /// The object named `n` (ids are kept by an edit; positions are not).
    fn geometry(a: &App, n: &str) -> Geometry {
        let o = a.scene.doc.objects.iter().find(|o| o.id_string() == n);
        o.expect("the object").geometry.clone()
    }
    fn bounds(a: &App, n: &str) -> [f64; 6] {
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let o = a.scene.doc.objects.iter().find(|o| o.id_string() == n);
        doc.exact_bounds(hd::Id(o.expect("the object").id)).unwrap()
    }
    /// The exact quarter circle of radius 10 about the z axis at height `z`, from
    /// (10,0) to (0,10).
    fn arc(a: &mut App, z: f64) {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let c = NurbsCurve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![10., 0., z, 1., 10. * w, 10. * w, z * w, w, 0., 10., z, 1.],
            rational: true,
        };
        a.history.add(&mut a.scene.doc, Geometry::Curve(c)).unwrap();
        a.scene.rebuild();
    }
    fn near(a: &[f64], b: &[f64]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9)
    }

    /// Base and target identical lines, the target 5 up in y: the curve flowed is the
    /// input translated, exactly; one Undo restores it.
    #[test]
    fn line_to_translated_line_is_the_translation() {
        let mut a = app();
        typed(&mut a, "Curve\n1,1,0\n3,4,0\n6,2,1\n8,3,0\n\n");
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        typed(&mut a, "Line\n0,5,0\n10,5,0\n");
        let before = geometry(&a, &name(&a, 0));
        let n = undos(&a);
        let (o, b, t) = (name(&a, 0), name(&a, 1), name(&a, 2));
        a.scene.selected.clear();
        typed(&mut a, &format!("Flow\n{o}\n"));
        assert!(said(&a, "Select base curve near the end"), "{}", log(&a));
        assert!(said(&a, "Copy=No  Rigid=No  Stretch=No"), "{}", log(&a));
        typed(&mut a, &format!("{b}\n{t}\n"));
        assert!(said(&a, "Flow: Flowed 1 object(s)"), "{}", log(&a));
        assert_eq!(undos(&a), n + 1);
        let after = geometry(&a, &o);
        let (Geometry::Curve(c0), Geometry::Curve(c1)) = (&before, &after) else {
            panic!("curves")
        };
        let moved: Vec<f64> = c0
            .cvs
            .chunks(4)
            .flat_map(|p| [p[0], p[1] + 5.0, p[2], p[3]])
            .collect();
        assert!(near(&c1.cvs, &moved), "{:?}", c1.cvs);
        assert_eq!(c1.knots, c0.knots);
        typed(&mut a, "Undo\n");
        assert_eq!(geometry(&a, &o), before);
    }

    /// Stretch=No onto a shorter target keeps the object's length; Stretch=Yes scales it
    /// with the curves.
    #[test]
    fn stretch_no_keeps_length_and_yes_scales() {
        let mut a = app();
        typed(&mut a, "Line\n2,1,0\n6,1,0\n");
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        typed(&mut a, "Line\n0,3,0\n5,3,0\n");
        let (o, b, t) = (name(&a, 0), name(&a, 1), name(&a, 2));
        a.scene.selected.clear();
        typed(&mut a, &format!("Flow\n{o}\n{b}\n{t}\n"));
        let x = bounds(&a, &o);
        assert!(
            near(&[x[0], x[3], x[1]], &[2.0, 6.0, 4.0]),
            "{x:?} {}",
            log(&a)
        );
        typed(&mut a, "Undo\n");
        a.scene.selected.clear();
        typed(&mut a, &format!("Flow\n{o}\nStretch=Yes\n{b}\n{t}\n"));
        let x = bounds(&a, &o);
        assert!(
            near(&[x[0], x[3], x[1]], &[1.0, 3.0, 4.0]),
            "{x:?} {}",
            log(&a)
        );
    }

    /// Rigid=Yes carries a cylinder onto a quarter-circle target: still three exact faces
    /// {CYLINDER:1, PLANE:2}, same volume, at the matching station. Rigid=No refuses a
    /// solid on a curved target by name and changes nothing.
    #[cfg(feature = "exact")]
    #[test]
    fn rigid_cylinder_along_an_arc_stays_exact() {
        let mut a = app();
        let bytes = crate::exact::replay(r#"{"kind":"cylinder","radius":1,"height":2}"#).unwrap();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Solid(crate::exact::Source::Master(bytes)),
            )
            .unwrap();
        a.scene.rebuild();
        let q = std::f64::consts::FRAC_PI_2 * 10.0;
        typed(&mut a, &format!("Line\n0,0,1\n{q},0,1\n"));
        arc(&mut a, 1.0);
        let (o, b, t) = (name(&a, 0), name(&a, 1), name(&a, 2));
        let n = undos(&a);
        a.scene.selected.clear();
        typed(&mut a, &format!("Flow\n{o}\n{b}\n{t}\n"));
        assert!(
            said(
                &a,
                "along a curved base or target is not implemented yet (Rigid=Yes"
            ),
            "{}",
            log(&a)
        );
        assert_eq!(undos(&a), n);
        a.scene.selected.clear();
        typed(&mut a, &format!("Flow\n{o}\nRigid=Yes\n{b}\n{t}\n"));
        assert!(said(&a, "Flow: Flowed 1 object(s)"), "{}", log(&a));
        assert_eq!(undos(&a), n + 1);
        let doc = &a.history.authority.as_ref().unwrap().doc;
        let m = doc
            .object(hd::Id(
                a.scene
                    .doc
                    .objects
                    .iter()
                    .find(|x| x.id_string() == o)
                    .unwrap()
                    .id,
            ))
            .unwrap()
            .master
            .clone()
            .expect("master");
        assert_eq!(
            m.summary["face_types"],
            serde_json::json!({"CYLINDER": 1, "PLANE": 2})
        );
        assert_eq!(m.summary["airtight"], serde_json::json!(true));
        let vol = m.summary["volume"].as_f64().expect("volume");
        assert!((vol - 2.0 * std::f64::consts::PI).abs() < 1e-9, "{vol}");
        // The cylinder's centre (0,0,1) is at the base's start: it lands at the arc's
        // start (10,0,1), its axis turned with the tangent (still +z: in-plane turn).
        let x = bounds(&a, &o);
        let c = [
            (x[0] + x[3]) / 2.0,
            (x[1] + x[4]) / 2.0,
            (x[2] + x[5]) / 2.0,
        ];
        assert!(near(&c, &[10.0, 0.0, 1.0]), "{c:?}");
        typed(&mut a, "Undo\n");
        let x = bounds(&a, &o);
        assert!(near(&[x[0], x[3]], &[-1.0, 1.0]), "{x:?}");
    }

    /// Rigid=No, curved target: a line 2 beside a straight base becomes the concentric arc
    /// of radius 8, a smooth refit within the model tolerance whose measured deviation is
    /// said; a flat surface beside it wraps round the same way; one Undo each.
    #[test]
    fn curves_and_surfaces_deform_along_an_arc_within_the_tolerance() {
        let mut a = app();
        let q = std::f64::consts::FRAC_PI_2 * 10.0;
        typed(&mut a, &format!("Line\n0,2,0\n{q},2,0\n"));
        typed(&mut a, &format!("Line\n0,0,0\n{q},0,0\n"));
        arc(&mut a, 0.0);
        let (o, b, t) = (name(&a, 0), name(&a, 1), name(&a, 2));
        let before = geometry(&a, &o);
        let n = undos(&a);
        a.scene.selected.clear();
        typed(&mut a, &format!("Flow\n{o}\n{b}\n{t}\n"));
        assert!(
            said(
                &a,
                "Flow: Flowed 1 object(s) along the curve; approximate: largest deviation"
            ),
            "{}",
            log(&a)
        );
        assert_eq!(undos(&a), n + 1);
        let tol = a.model_tolerance();
        let Geometry::Curve(c) = geometry(&a, &o) else {
            panic!("still a curve")
        };
        assert!(c.order >= 4, "a smooth refit, not a polyline: {}", c.order);
        let nc = super::super::super::nurbs(&c).unwrap();
        let (t0, t1) = nc.domain();
        for i in 0..=100 {
            let p = nc.point(t0 + (t1 - t0) * i as f64 / 100.0);
            assert!((p[0].hypot(p[1]) - 8.0).abs() <= tol, "{p:?}");
        }
        typed(&mut a, "Undo\n");
        assert_eq!(geometry(&a, &o), before);
        // A flat surface beside the base, from 1 to 3 across it.
        let mut cvs = Vec::new();
        for x in [0.0, q] {
            for y in [1.0, 3.0] {
                cvs.extend([x, y, 0.0, 1.0]);
            }
        }
        let s = crate::document::NurbsSurface {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
            cvs,
            rational: false,
        };
        let g = Geometry::Brep {
            faces: vec![crate::document::Face {
                surface: s,
                planar: true,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        };
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        let srf = a.scene.doc.objects.last().unwrap().id_string();
        a.scene.selected.clear();
        typed(&mut a, &format!("Flow\n{srf}\n{b}\n{t}\n"));
        assert!(said(&a, "approximate: largest deviation"), "{}", log(&a));
        let Geometry::Brep { faces, .. } = geometry(&a, &srf) else {
            panic!("still a surface")
        };
        assert!(!faces[0].planar && faces[0].surface.order[0] >= 4);
        let sf = &faces[0].surface;
        let net = narwhal_pure_core::mapped_fit::Net {
            order: sf.order,
            count: sf.count,
            knots: sf.knots.clone(),
            cvs: sf.cvs.clone(),
        };
        let mid = |d: usize| 0.5 * (sf.knots[d][0] + sf.knots[d].last().unwrap());
        let p = narwhal_pure_core::mapped_fit::point(&net, [mid(0), sf.knots[1][0]]).unwrap();
        assert!((p[0].hypot(p[1]) - 9.0).abs() <= tol, "{p:?}");
    }

    /// Copy=Yes leaves the original and adds the flowed copy in one record; a point on
    /// a curved target lands exactly at the matching station; an unimplemented option
    /// says so.
    #[test]
    fn copies_points_and_options() {
        let mut a = app();
        let q = std::f64::consts::FRAC_PI_2 * 10.0;
        typed(&mut a, &format!("Point\n{},1,0\n", q / 2.0));
        typed(&mut a, &format!("Line\n0,0,0\n{q},0,0\n"));
        arc(&mut a, 0.0);
        let (o, b, t) = (name(&a, 0), name(&a, 1), name(&a, 2));
        let n = undos(&a);
        a.scene.selected.clear();
        typed(&mut a, &format!("Flow\n{o}\nLocal\nCopy=Yes\n"));
        assert!(said(&a, "Flow Local is not implemented yet"), "{}", log(&a));
        typed(&mut a, &format!("{b}\n{t}\n"));
        assert!(said(&a, "Flow: Copied 1 object(s)"), "{}", log(&a));
        assert_eq!(undos(&a), n + 1);
        assert_eq!(a.scene.doc.objects.len(), 4);
        let Geometry::Point(p) = a.scene.doc.objects[3].geometry else {
            panic!("a point")
        };
        let th = std::f64::consts::FRAC_PI_4;
        assert!(near(&p, &[9.0 * th.cos(), 9.0 * th.sin(), 0.0]), "{p:?}");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 3);
    }
}
