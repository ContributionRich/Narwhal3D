// SPDX-License-Identifier: GPL-3.0-or-later
//! PlanarDifference (#1643) and PlanarIntersection (#1644): 2-D
//! booleans of closed coplanar curves. The regions and their exact outlines are
//! `narwhal_pure_core::curve_regions` (CurveBoolean's arrangement); the region choice is
//! `Regions::planar`. Every result is built from exact sub-curves of the inputs.
//!
//! Planar surfaces (MEASURED help: "closed planar curves or surfaces"): a one-face PLANE
//! surface takes part through its exact border (its naked edges joined); the results are
//! then exact planar faces (PlanarSrf's, nested outlines are holes). A surface with holes,
//! a non-planar or multi-face surface, and a mix of curves and surfaces are refused by name.
//! The results take the FIRST input's attributes (layer, colour, name...; MEASURED help).
//!
//! OURS: the prompts, DeleteInput=Yes by default.
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g as shown;
use narwhal_pure_core::curve_regions::{Curve, Planar, Refused, Regions};

pub(super) struct Session {
    delete_input: bool,
    /// The first set, once chosen (PlanarDifference, PlanarIntersection).
    first: Option<Vec<hd::Id>>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            delete_input: true,
            first: None,
        }
    }
}

pub(super) fn name(op: Planar) -> &'static str {
    match op {
        Planar::Union => "PlanarUnion",
        Planar::Difference => "PlanarDifference",
        Planar::Intersection => "PlanarIntersection",
    }
}

impl Session {
    /// A new run starting from the remembered DeleteInput.
    pub(super) fn with_delete(delete_input: bool) -> Self {
        Self {
            delete_input,
            first: None,
        }
    }

    pub(super) fn delete_input(&self) -> bool {
        self.delete_input
    }

    pub(super) fn shown(&self) -> Vec<String> {
        let yes = if self.delete_input { "Yes" } else { "No" };
        vec![format!("DeleteInput={yes}")]
    }

    /// Sets DeleteInput; no value takes the other one.
    pub(super) fn set(&mut self, option: &str, value: Option<&str>) -> Result<(), String> {
        if option != "DeleteInput" {
            return Err(format!("Unknown option: {option}"));
        }
        let v = value.map(|v| v.trim_start_matches('_').to_ascii_lowercase());
        let is = |name: &str, v: &str| !v.is_empty() && name.starts_with(v);
        self.delete_input = match v.as_deref() {
            None => !self.delete_input,
            Some(v) if is("yes", v) => true,
            Some(v) if is("no", v) => false,
            Some(_) => return Err("DeleteInput must be Yes or No".into()),
        };
        Ok(())
    }

    pub(super) fn prompt(&self, op: Planar) -> &'static str {
        match (op, self.first.is_some()) {
            (Planar::Union, _) => "Select closed planar curves to union. Press Enter when done:",
            (Planar::Difference, false) => "Select closed planar curves to subtract from:",
            (Planar::Difference, true) => "Select closed planar curves to subtract:",
            (Planar::Intersection, false) => "Select first set of closed planar curves:",
            (Planar::Intersection, true) => "Select second set of closed planar curves:",
        }
    }
}

/// The exact border of a one-face planar surface, joined into one closed curve.
pub(super) fn planar_border(
    src: &crate::exact::Source,
    tolerance: f64,
) -> Result<NurbsCurve, String> {
    let i = crate::exact::inspect_brep(&crate::exact::brep_bytes(src)?)?;
    if i.face_count != 1 || i.kinds[0] != 1 {
        return Err("is not a planar surface (one plane face)".into());
    }
    let naked = crate::exact::naked_edge_ids(src)?;
    let edges: Vec<NurbsCurve> = crate::exact::edge_curves_indexed(src)?
        .into_iter()
        .filter(|(id, _)| naked.contains(id))
        .map(|(_, c)| c)
        .collect();
    let mut borders = super::effects_curves::join_chains(&edges, tolerance)?;
    if borders.len() != 1 {
        return Err(
            "has holes: planar booleans of surfaces with holes are not implemented yet".into(),
        );
    }
    match borders.remove(0).parts().0 {
        Geometry::Curve(c) => Ok(c),
        _ => Err("has a border that is not a curve".into()),
    }
}

impl App {
    /// An object step answered: the first set is kept, or the boolean runs.
    pub(super) fn planar_bool_objects(&mut self, op: Planar, ids: &[hd::Id]) -> Changed {
        let s = self.planar_bool_session();
        if op != Planar::Union && s.first.is_none() {
            s.first = Some(ids.to_vec());
            self.scene.selected.clear();
            return self.curve_tool_say(String::new(), false);
        }
        let s = std::mem::take(self.planar_bool_session());
        let (first, rest) = match s.first {
            Some(f) => (f, ids.to_vec()),
            None => (ids.to_vec(), Vec::new()),
        };
        let done = self.planar_bool_run(op, &first, &rest, s.delete_input);
        let nm = name(op);
        match done {
            Ok((n, srf)) => {
                let kind = if srf { "surface" } else { "curve" };
                let what = if n == 1 {
                    format!("1 {kind}")
                } else {
                    format!("{n} {kind}s")
                };
                self.curve_tool_end(format!("{nm}: added {what}"), true)
            }
            Err(e) => self.curve_tool_end(format!("{nm}: {e}; nothing changed"), false),
        }
    }

    pub(super) fn planar_bool_run(
        &mut self,
        op: Planar,
        first: &[hd::Id],
        rest: &[hd::Id],
        delete_input: bool,
    ) -> Result<(usize, bool), String> {
        let mut inputs: Vec<hd::Id> = Vec::new();
        let (mut names, mut curves) = (Vec::new(), Vec::new());
        let (mut first_count, mut surfaces, mut lines) = (0, 0, 0);
        let tolerance = self.model_tolerance();
        for (set, ids) in [first, rest].into_iter().enumerate() {
            for id in ids {
                let name = self.label_of(*id);
                if inputs.contains(id) {
                    if set == 1 && first.contains(id) {
                        return Err(format!("'{name}' is in both sets"));
                    }
                    continue;
                }
                let c = match self.geometry_of(*id) {
                    Some(Geometry::Curve(c)) => {
                        lines += 1;
                        c
                    }
                    Some(Geometry::Solid(_) | Geometry::Brep { .. }) => {
                        surfaces += 1;
                        let a = self.history.authority.as_ref().ok_or("no document")?;
                        let bytes = (a.doc.exact_shape_of(*id))
                            .map_err(|e| format!("'{name}' has no exact shape: {}", e.message()))?;
                        let src = crate::exact::Source::Master(bytes.to_vec());
                        planar_border(&src, tolerance).map_err(|e| format!("'{name}' {e}"))?
                    }
                    _ => return Err(format!("'{name}' is not a curve or a planar surface")),
                };
                inputs.push(*id);
                names.push(name);
                curves.push(Curve {
                    order: c.order,
                    knots: c.knots,
                    cvs: c.cvs,
                    rational: c.rational,
                });
            }
            if set == 0 {
                first_count = inputs.len();
            }
        }
        if surfaces > 0 && lines > 0 {
            return Err("a mix of curves and surfaces is not implemented yet".into());
        }
        match op {
            Planar::Union if inputs.len() < 2 => return Err("select two or more curves".into()),
            _ if inputs.is_empty() || first_count == 0 => {
                return Err("select curves for both sets".into())
            }
            Planar::Difference | Planar::Intersection if inputs.len() == first_count => {
                return Err("select curves for both sets".into())
            }
            _ => {}
        }
        if let Some(k) = curves.iter().position(|c| !c.is_closed(tolerance)) {
            return Err(format!("'{}' is not closed", names[k]));
        }
        let regions = Regions::find(&curves, tolerance).map_err(|e| match e {
            Refused::Invalid(k) => format!("'{}' has invalid data", names[k]),
            Refused::NotPlanar(k, d) => {
                format!(
                    "'{}' is not planar; it is {} out of its plane",
                    names[k],
                    shown(d)
                )
            }
            Refused::OtherPlane(k, d) => {
                format!("'{}' is {} out of the others' plane", names[k], shown(d))
            }
            Refused::NoRegion => "the curves enclose no region".into(),
        })?;
        let keep = regions.planar(op, first_count);
        if keep.is_empty() {
            return Err(match op {
                Planar::Intersection => "no overlap".into(),
                _ => "nothing is left".into(),
            });
        }
        let mut made = Vec::new();
        for outline in regions.outlines(&keep) {
            let parts: Vec<NurbsCurve> = (outline.into_iter())
                .map(|c| NurbsCurve {
                    order: c.order,
                    knots: c.knots,
                    cvs: c.cvs,
                    rational: c.rational,
                })
                .collect();
            made.push(super::effects_curves::joined(&parts)?);
        }
        let remove: Vec<hd::Id> = if delete_input {
            inputs.clone()
        } else {
            Vec::new()
        };
        let n = made.len();
        let solids = if surfaces > 0 {
            // The kept outlines as PlanarSrf's exact faces (an outline inside another is
            // its hole).
            let mut picked = std::collections::HashMap::new();
            let mut keys = Vec::new();
            for (k, m) in made.into_iter().enumerate() {
                let Geometry::Curve(c) = m.parts().0 else {
                    return Err("an outline that is not a curve".into());
                };
                keys.push(format!("outline {k}"));
                picked.insert(format!("outline {k}"), c);
            }
            made = Vec::new();
            let (faces, _) =
                super::effects_surfaces::planar_srf_faces(&self.scene.doc, &keys, &picked)?;
            faces
        } else {
            Vec::new()
        };
        let n = if surfaces > 0 { solids.len() } else { n };
        self.planar_bool_commit(name(op), &remove, made, solids, inputs[0])?;
        Ok((n, surfaces > 0))
    }

    /// `made` curves and `solids` added with `like`'s attributes and `remove` deleted, as
    /// ONE Undo record named `label`.
    fn planar_bool_commit(
        &mut self,
        label: &str,
        remove: &[hd::Id],
        made: Vec<super::effects_curves::Made>,
        solids: Vec<Geometry>,
        like: hd::Id,
    ) -> Result<(), String> {
        let a = self
            .history
            .authority
            .as_mut()
            .ok_or("no document: edits need the native document")?;
        let attrs = a
            .doc
            .object(like)
            .ok_or("a selected object is not in the document any more")?
            .attributes
            .clone();
        let mut objects = Vec::new();
        for m in made {
            let mut o = (a.doc.new_object(m.parts().1, attrs.layer))
                .map_err(|e| e.message().to_string())?;
            o.attributes = attrs.clone();
            objects.push(o);
        }
        for g in solids {
            let Geometry::Solid(src) = g else {
                return Err("a result that is not a surface".into());
            };
            let mut o = a.master_object(&src, attrs.layer)?;
            o.attributes = attrs.clone();
            objects.push(o);
        }
        let mut tx = a.doc.begin(label);
        let done = (|| {
            for id in remove {
                tx.delete_object(*id)?;
            }
            for o in objects {
                tx.add_object(o)?;
            }
            Ok::<_, hd::Error>(())
        })();
        if let Err(e) = done {
            tx.cancel();
            return Err(e.message().to_string());
        }
        tx.commit();
        self.history.refresh(&mut self.scene.doc)?;
        self.scene.rebuild();
        Ok(())
    }

    fn planar_bool_session(&mut self) -> &mut Session {
        self.crv_tool.as_mut().expect("running").planar_bool()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::tess::P3;
    use std::f64::consts::PI;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn steps(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn drawn(script: &str) -> App {
        assert!(
            hd::opennurbs_available(),
            "needs the openNURBS document; must not skip"
        );
        let mut a = app();
        typed(&mut a, script);
        a.scene.selected.clear();
        a
    }

    fn ids(a: &App, from: usize, to: usize) -> String {
        let o = &a.scene.doc.objects[from..to];
        o.iter()
            .map(|o| o.id_string())
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn all(a: &App) -> String {
        ids(a, 0, a.scene.doc.objects.len())
    }

    fn curve(a: &App, k: usize) -> NurbsCurve {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("not a curve: {g:?}"),
        }
    }

    /// Points along a curve, many per knot span.
    fn along(c: &NurbsCurve) -> Vec<P3> {
        let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational);
        let n = n.unwrap();
        let (a, b) = n.domain();
        (0..=4000)
            .map(|k| n.point(a + (b - a) * k as f64 / 4000.0))
            .collect()
    }

    /// Exact for a polyline (its control points), sampled otherwise.
    fn area(c: &NurbsCurve) -> f64 {
        let p: Vec<P3> = if c.order == 2 {
            c.cvs
                .chunks(4)
                .map(|h| [h[0] / h[3], h[1] / h[3], 0.0])
                .collect()
        } else {
            along(c)
        };
        let s: f64 = p
            .windows(2)
            .map(|w| w[0][0] * w[1][1] - w[1][0] * w[0][1])
            .sum();
        (s / 2.0).abs()
    }

    /// Distinct knot spans: the pieces the outline is made of.
    fn spans(c: &NurbsCurve) -> usize {
        let mut k = c.knots[c.order - 2..=c.cvs.len() / 4 - 1].to_vec();
        k.dedup();
        k.len() - 1
    }

    fn from(p: &P3, x: f64, y: f64) -> f64 {
        (p[0] - x).hypot(p[1] - y)
    }

    const SQUARES: &str = "Rectangle\n0,0,0\n2,2,0\nRectangle\n1,1,0\n3,3,0\n";

    /// Parity B36: DeleteInput=No set in one run is the next run's default.
    #[test]
    fn delete_input_is_remembered_for_the_next_run() {
        let mut a = drawn("Rectangle\n0,0,0\n2,2,0\nCircle\n2,1,0\n1\n");
        typed(&mut a, "PlanarDifference\nDeleteInput=No\n\x1b");
        typed(&mut a, "PlanarDifference\n");
        assert_eq!(
            a.curve_tool_prompt().unwrap(),
            "Select closed planar curves to subtract from ( DeleteInput=No ):"
        );
    }

    #[test]
    fn planar_difference_cuts_an_arc_or_leaves_a_hole() {
        // Square minus an overlapping circle.
        let mut a = drawn("Rectangle\n0,0,0\n2,2,0\nCircle\n2,1,0\n1\n");
        let n = steps(&a);
        typed(&mut a, "PlanarDifference\n");
        let t = format!("{}\n", ids(&a, 0, 1));
        typed(&mut a, &t);
        assert_eq!(
            a.curve_tool_prompt().unwrap(),
            "Select closed planar curves to subtract ( DeleteInput=Yes ):"
        );
        let t = format!("{}\n", ids(&a, 1, 2));
        typed(&mut a, &t);
        assert_eq!(last(&a), "PlanarDifference: added 1 curve");
        let d = curve(&a, 0);
        assert!((area(&d) - (4.0 - PI / 2.0)).abs() < 1e-5, "{}", area(&d));
        assert!(along(&d)
            .iter()
            .any(|p| (from(p, 2.0, 1.0) - 1.0).abs() < 1e-9 && p[0] < 1.5));
        assert_eq!(steps(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);

        // A contained cutter: the square and a hole.
        let mut a = drawn("Rectangle\n0,0,0\n4,4,0\nCircle\n2,2,0\n1\n");
        let t = format!("PlanarDifference\n{}\n{}\n", ids(&a, 0, 1), ids(&a, 1, 2));
        typed(&mut a, &t);
        assert_eq!(last(&a), "PlanarDifference: added 2 curves");
        let areas = [area(&curve(&a, 0)), area(&curve(&a, 1))];
        assert!(areas.iter().any(|x| (x - 16.0).abs() < 1e-9), "{areas:?}");
        assert!(areas.iter().any(|x| (x - PI).abs() < 1e-5), "{areas:?}");

        // A cutter outside: the first set unchanged.
        let mut a = drawn("Rectangle\n0,0,0\n2,2,0\nCircle\n9,0,0\n1\n");
        let t = format!("PlanarDifference\n{}\n{}\n", ids(&a, 0, 1), ids(&a, 1, 2));
        typed(&mut a, &t);
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        assert!((area(&curve(&a, 0)) - 4.0).abs() < 1e-12);
    }

    #[test]
    fn planar_intersection_is_the_overlap_or_no_change() {
        let mut a = drawn(SQUARES);
        let t = format!("PlanarIntersection\n{}\n{}\n", ids(&a, 0, 1), ids(&a, 1, 2));
        typed(&mut a, &t);
        assert_eq!(last(&a), "PlanarIntersection: added 1 curve");
        let i = curve(&a, 0);
        assert!((area(&i) - 1.0).abs() < 1e-12);
        assert!(along(&i)
            .iter()
            .all(|p| (1.0 - 1e-12..=2.0 + 1e-12).contains(&p[0])));

        let mut a = drawn("Circle\n0,0,0\n1\nCircle\n1,0,0\n1\n");
        let t = format!("PlanarIntersection\n{}\n{}\n", ids(&a, 0, 1), ids(&a, 1, 2));
        typed(&mut a, &t);
        let l = curve(&a, 0);
        assert_eq!(spans(&l) % 2, 0, "two exact arcs");
        let want = 2.0 * PI / 3.0 - 0.75f64.sqrt();
        assert!((area(&l) - want).abs() < 1e-5, "{}", area(&l));
        for p in along(&l) {
            let (r, s) = (from(&p, 0.0, 0.0), from(&p, 1.0, 0.0));
            assert!(
                (r - 1.0).abs() < 1e-9 || (s - 1.0).abs() < 1e-9,
                "exact arcs: {p:?}"
            );
        }

        let mut a = drawn("Circle\n0,0,0\n1\nCircle\n5,0,0\n1\n");
        let (n, before) = (steps(&a), all(&a));
        let t = format!("PlanarIntersection\n{}\n{}\n", ids(&a, 0, 1), ids(&a, 1, 2));
        typed(&mut a, &t);
        assert_eq!(last(&a), "PlanarIntersection: no overlap; nothing changed");
        assert_eq!((steps(&a), all(&a)), (n, before));
    }

    #[test]
    fn planar_booleans_refuse_by_name_and_honour_preselection() {
        for (script, message) in [
            (
                "Circle\n0,0,0\n1\nCircle\n1,0,1\n1\n",
                "out of the others' plane",
            ),
            ("Circle\n0,0,0\n1\nLine\n0,0,0\n3,0,0\n", "is not closed"),
            ("Circle\n0,0,0\n1\nPoint\n0,0,0\n", "is not a curve"),
        ] {
            let mut a = drawn(script);
            let (n, before) = (steps(&a), all(&a));
            let t = format!("PlanarIntersection\n{}\n{}\n", ids(&a, 0, 1), ids(&a, 1, 2));
            typed(&mut a, &t);
            assert!(last(&a).contains(message), "{message}: {}", last(&a));
            assert!(last(&a).ends_with("nothing changed"));
            assert_eq!((steps(&a), all(&a)), (n, before));
        }
        let mut a = drawn(SQUARES);
        typed(&mut a, "PlanarDifference\nDeleteInput=Maybe\n");
        assert_eq!(last(&a), "DeleteInput must be Yes or No");
        typed(&mut a, "Esc\n");
        // Preselected: the first set of PlanarDifference.
        a.crv_tool = None;
        a.scene.selected = vec![0];
        typed(&mut a, "PlanarDifference\n");
        assert!(a
            .curve_tool_prompt()
            .unwrap()
            .starts_with("Select closed planar curves to subtract ("));
        let t = format!("{}\n", ids(&a, 1, 2));
        typed(&mut a, &t);
        assert!((area(&curve(&a, 0)) - 3.0).abs() < 1e-12, "{}", last(&a));
    }

    fn named(a: &mut App, k: usize, name: &str) {
        let id = hd::Id(a.scene.doc.objects[k].id);
        let auth = a.history.authority.as_mut().unwrap();
        let mut o = auth.doc.object(id).unwrap().clone();
        o.attributes.name = name.into();
        o.attributes.color_source = 1;
        o.attributes.color = [10, 20, 30, 255];
        let mut tx = auth.doc.begin("name");
        tx.replace_object(o).unwrap();
        tx.commit();
        a.history.refresh(&mut a.scene.doc).unwrap();
    }

    fn attrs(a: &App, k: usize) -> hd::Attributes {
        let id = hd::Id(a.scene.doc.objects[k].id);
        a.history
            .authority
            .as_ref()
            .unwrap()
            .doc
            .object(id)
            .unwrap()
            .attributes
            .clone()
    }

    /// The exact border of the surface `k` (a one-face plane).
    #[cfg(feature = "exact")]
    fn border(a: &App, k: usize) -> Result<NurbsCurve, String> {
        let id = hd::Id(a.scene.doc.objects[k].id);
        let auth = a.history.authority.as_ref().unwrap();
        let bytes = auth.doc.exact_shape_of(id).unwrap().to_vec();
        planar_border(&crate::exact::Source::Master(bytes), 1e-6)
    }

    /// MEASURED help: closed planar curves OR SURFACES. Two planar squares: the
    /// difference is ONE exact planar face whose border encloses area 3, the
    /// intersection one of area 1; a contained cutter leaves a face with a hole; a
    /// surface with holes, and a mix of curves and surfaces, are refused by name.
    #[cfg(feature = "exact")]
    #[test]
    fn planar_booleans_of_planar_surfaces_make_exact_planar_faces() {
        let planes = "Plane\n0,0,0\n2,2,0\nPlane\n1,1,0\n3,3,0\n";
        for (op, want) in [("PlanarDifference", 3.0), ("PlanarIntersection", 1.0)] {
            let mut a = drawn(planes);
            let n = steps(&a);
            let t = format!("{op}\n{}\n{}\n", ids(&a, 0, 1), ids(&a, 1, 2));
            typed(&mut a, &t);
            assert_eq!(last(&a), format!("{op}: added 1 surface"));
            assert_eq!(a.scene.doc.objects.len(), 1, "inputs deleted");
            assert_eq!(steps(&a), n + 1);
            let id = hd::Id(a.scene.doc.objects[0].id);
            let bytes = (a.history.authority.as_ref().unwrap().doc.exact_shape_of(id)).unwrap();
            let i = crate::exact::inspect_brep(&bytes).unwrap();
            assert_eq!((i.face_count, i.kinds[0]), (1, 1), "one exact plane face");
            let b = border(&a, 0).unwrap();
            assert!((area(&b) - want).abs() < 1e-9, "{op}: {}", area(&b));
            typed(&mut a, "Undo\n");
            assert_eq!(a.scene.doc.objects.len(), 2);
        }
        // A contained cutter: one face with a hole, which is then refused as an input.
        let mut a = drawn("Plane\n0,0,0\n4,4,0\nPlane\n1,1,0\n3,3,0\nPlane\n5,0,0\n6,1,0\n");
        let t = format!("PlanarDifference\n{}\n{}\n", ids(&a, 0, 1), ids(&a, 1, 2));
        typed(&mut a, &t);
        assert_eq!(last(&a), "PlanarDifference: added 1 surface");
        let k = a.scene.doc.objects.len() - 1;
        assert!(border(&a, k).unwrap_err().contains("has holes"));
        let (n, before) = (steps(&a), all(&a));
        let t = format!(
            "PlanarIntersection\n{}\n{}\n",
            ids(&a, k, k + 1),
            ids(&a, 0, 1)
        );
        typed(&mut a, &t);
        assert!(last(&a).contains("has holes"), "{}", last(&a));
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
        assert_eq!((steps(&a), all(&a)), (n, before));
        // A curve and a surface together.
        let mut a = drawn("Plane\n0,0,0\n2,2,0\nRectangle\n1,1,0\n3,3,0\n");
        let (n, before) = (steps(&a), all(&a));
        let t = format!("PlanarDifference\n{}\n{}\n", ids(&a, 0, 1), ids(&a, 1, 2));
        typed(&mut a, &t);
        assert!(
            last(&a).contains("mix of curves and surfaces"),
            "{}",
            last(&a)
        );
        assert_eq!((steps(&a), all(&a)), (n, before));
    }

    /// MEASURED help: the result takes the FIRST object's attributes (here its name and
    /// colour), for curves and for surfaces.
    #[test]
    fn the_result_takes_the_first_objects_attributes() {
        let mut a = drawn(SQUARES);
        named(&mut a, 0, "first");
        let want = attrs(&a, 0);
        let t = format!("PlanarIntersection\n{}\n{}\n", ids(&a, 0, 1), ids(&a, 1, 2));
        typed(&mut a, &t);
        assert_eq!(last(&a), "PlanarIntersection: added 1 curve");
        let got = attrs(&a, 0);
        assert_eq!(
            (got.name.as_str(), got.color, got.color_source, got.layer),
            (
                want.name.as_str(),
                want.color,
                want.color_source,
                want.layer
            )
        );
        #[cfg(feature = "exact")]
        {
            let mut a = drawn("Plane\n0,0,0\n2,2,0\nPlane\n1,1,0\n3,3,0\n");
            named(&mut a, 0, "first");
            let t = format!("PlanarDifference\n{}\n{}\n", ids(&a, 0, 1), ids(&a, 1, 2));
            typed(&mut a, &t);
            let got = attrs(&a, 0);
            assert_eq!((got.name.as_str(), got.color), ("first", [10, 20, 30, 255]));
        }
    }
}
