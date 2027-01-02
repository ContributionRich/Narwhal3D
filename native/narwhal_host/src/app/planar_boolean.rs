// SPDX-License-Identifier: GPL-3.0-or-later
//! PlanarUnion (#1642): the outer and inner boundary curves of all that coplanar closed curves
//! enclose, of exact pieces of them. The geometry is `narwhal_pure_core::curve_regions`; the
//! prompt runs with the curve tools (`curves1`).
//!
//! Planar surfaces (reference help: "merges two overlapping planar surfaces into a single
//! surface", with the first one's properties): when the inputs are one-face planar
//! surfaces, the union is PlanarDifference's exact route (`planar_bool`): their exact
//! borders united, the outlines made exact planar faces.
//!
//! OURS: a curve that is a boundary already stays the object it is, whatever `DeleteInput` is;
//! new curves go on the current layer; a curve that crosses itself is refused.
use super::curve_boolean::{exact_curve, joined_outline, refused};
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_pure_core::curve_regions::{Outline, Regions};
use std::collections::BTreeSet;

const NAME: &str = "PlanarUnion";

#[derive(Clone, Copy)]
pub(super) struct Session {
    delete_input: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self { delete_input: true }
    }
}

impl Session {
    pub(super) fn shown(&self) -> Vec<String> {
        let yes = if self.delete_input { "Yes" } else { "No" };
        vec![format!("DeleteInput={yes}")]
    }

    /// Sets `DeleteInput`; no value takes the other one.
    pub(super) fn set(&mut self, option: &str, value: Option<&str>) -> Result<(), String> {
        let v = value.map(|v| v.trim_start_matches('_').to_ascii_lowercase());
        let is = |name: &str, v: &str| !v.is_empty() && name.starts_with(v);
        self.delete_input = match v.as_deref() {
            None => !self.delete_input,
            Some(v) if is("yes", v) => true,
            Some(v) if is("no", v) => false,
            Some(_) => return Err(format!("{option} must be Yes or No")),
        };
        Ok(())
    }
}

fn counted(n: usize) -> String {
    match n {
        1 => "1 curve".into(),
        n => format!("{n} curves"),
    }
}

impl App {
    /// The curves are chosen: their union, as ONE Undo record.
    pub(super) fn planar_union(&mut self, ids: &[hd::Id], s: Session) -> Changed {
        let mut inputs: Vec<hd::Id> = Vec::new();
        for id in ids {
            if !inputs.contains(id) {
                inputs.push(*id);
            }
        }
        if inputs.len() < 2 {
            return self.curve_tool_say(format!("{NAME}: select two or more curves"), false);
        }
        match self.planar_union_made(&inputs, s) {
            Ok((said, changed)) => self.curve_tool_end(format!("{NAME}: {said}"), changed),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }

    fn planar_union_made(&mut self, ids: &[hd::Id], s: Session) -> Result<(String, bool), String> {
        let surface =
            |g: Option<Geometry>| matches!(g, Some(Geometry::Solid(_) | Geometry::Brep { .. }));
        if ids.iter().any(|id| surface(self.geometry_of(*id))) {
            use narwhal_pure_core::curve_regions::Planar;
            let (n, _) = self.planar_bool_run(Planar::Union, ids, &[], s.delete_input)?;
            let what = if n == 1 {
                "1 surface".into()
            } else {
                format!("{n} surfaces")
            };
            return Ok((format!("added {what}"), true));
        }
        let tolerance = self.model_tolerance();
        let names: Vec<String> = ids.iter().map(|id| self.label_of(*id)).collect();
        let mut curves = Vec::new();
        for (id, name) in ids.iter().zip(&names) {
            let Some(Geometry::Curve(c)) = self.geometry_of(*id) else {
                return Err(format!("'{name}' is not a curve"));
            };
            curves.push(exact_curve(c));
        }
        let regions = Regions::find(&curves, tolerance);
        // Told first: an open curve can be why there is no region.
        if let Some(k) = curves.iter().position(|c| !c.is_closed(tolerance)) {
            return Err(format!("'{}' is not closed", names[k]));
        }
        let regions = regions.map_err(|e| refused(e, &names))?;
        if let Some(k) = (0..curves.len()).find(|k| regions.crosses_itself(*k)) {
            return Err(format!(
                "'{}' crosses itself; not implemented yet",
                names[k]
            ));
        }
        let covered = regions.covered();
        let picked = (0..covered.len())
            .filter(|k| !covered[*k].is_empty())
            .collect();
        let (mut made, mut stay) = (Vec::new(), BTreeSet::new());
        for outline in regions.boundaries(&picked) {
            match outline {
                Outline::Input(k) => {
                    stay.insert(k);
                }
                Outline::Made(parts) => made.push((joined_outline(parts)?, None)),
            }
        }
        let mut remove = Vec::new();
        for (k, id) in ids.iter().enumerate() {
            if s.delete_input && !stay.contains(&k) {
                let name = self.display_name(*id);
                remove.push(name.ok_or("a selected curve is not in the document any more")?);
            }
        }
        if made.is_empty() && remove.is_empty() {
            return Ok((
                "the boundary curves are there already; nothing changed".into(),
                false,
            ));
        }
        let mut said = Vec::new();
        if !made.is_empty() {
            said.push(format!("added {}", counted(made.len())));
        }
        if !remove.is_empty() {
            said.push(format!("deleted {}", counted(remove.len())));
        }
        if !stay.is_empty() {
            said.push(format!("{} stayed as before", counted(stay.len())));
        }
        self.commit_exact_layered(NAME, &remove, made)?;
        Ok((said.join(", "), true))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::document::NurbsCurve;
    use crate::tess::P3;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    /// Everything Undo has to bring back: the Undo steps, and each object with its geometry.
    fn state(a: &App) -> (usize, Vec<String>) {
        let steps = a.history.authority.as_ref().unwrap().doc.undo_count();
        let all = a.scene.doc.objects.iter();
        (
            steps,
            all.map(|o| format!("{} {:?}", o.id_string(), o.geometry))
                .collect(),
        )
    }

    /// `script` run, with everything selected after it.
    fn drawn(script: &str) -> App {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        typed(&mut a, script);
        a.scene.selected = (0..a.scene.doc.objects.len() as u32).collect();
        a
    }

    fn curves(a: &App) -> Vec<NurbsCurve> {
        let one = |o: &crate::document::Object| match &o.geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("not a curve: {g:?}"),
        };
        a.scene.doc.objects.iter().map(one).collect()
    }

    const SQUARES: &str = "Rectangle\n0,0,0\n2,2,0\nRectangle\n1,1,0\n3,3,0\n";

    #[test]
    fn planar_union_of_squares_is_one_outline_and_one_undo_restores() {
        let mut a = drawn(SQUARES);
        let before = state(&a);
        typed(&mut a, "PlanarUnion\n");
        assert_eq!(last(&a), "PlanarUnion: added 1 curve, deleted 2 curves");
        assert!(a.crv_tool.is_none());
        let made = curves(&a);
        assert_eq!((made.len(), state(&a).0), (1, before.0 + 1));
        let p: Vec<P3> = (made[0].cvs.chunks_exact(4))
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect();
        assert_eq!((made[0].order, p.len()), (2, 9), "8 segments");
        assert_eq!(p[0], p[8], "closed");
        let twice: f64 = p
            .windows(2)
            .map(|w| w[0][0] * w[1][1] - w[1][0] * w[0][1])
            .sum();
        assert!((twice.abs() - 14.0).abs() < 1e-12, "{twice}");
        a.refresh_display().unwrap();
        assert_eq!(curves(&a), made, "stored as drawn");
        typed(&mut a, "Undo\n");
        assert_eq!(state(&a), before);
    }

    #[test]
    fn planar_union_of_circles_is_two_exact_arcs_and_the_inputs_can_stay() {
        let mut a = drawn("Circle\n0,0,0\n2\nCircle\n2,0,0\n2\n");
        let before = state(&a);
        a.scene.selected.clear();
        typed(&mut a, "PlanarUnion\n");
        assert_eq!(
            a.curve_tool_prompt().unwrap(),
            "Select two or more closed planar curves to unite ( DeleteInput=Yes ):"
        );
        typed(&mut a, "DeleteInput=Maybe\n");
        assert_eq!(last(&a), "DeleteInput must be Yes or No");
        typed(&mut a, "DeleteInput=No\n");
        assert!(a.curve_tool_prompt().unwrap().contains("DeleteInput=No"));
        let ids: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        typed(&mut a, &format!("{}\n", ids.join(" ")));
        assert_eq!(last(&a), "PlanarUnion: added 1 curve");
        let all = curves(&a);
        assert_eq!((all.len(), state(&a).0), (3, before.0 + 1));
        assert_eq!(
            state(&a).1[..2],
            before.1[..],
            "the circles are as they were"
        );
        let c = &all[2];
        let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational);
        let n = n.unwrap();
        let (t0, t1) = n.domain();
        for k in 0..=200 {
            let p = n.point(t0 + (t1 - t0) * k as f64 / 200.0);
            let away = [p[0].hypot(p[1]), (p[0] - 2.0).hypot(p[1])].map(|r| r - 2.0);
            assert!(
                away[0].min(away[1]).abs() < 1e-9,
                "{p:?} is on no circle or in one"
            );
        }
        typed(&mut a, "Undo\n");
        assert_eq!(state(&a), before);
    }

    /// Acceptance: disjoint curves come back unchanged. Nothing was changed, so there is no
    /// Undo step either.
    #[test]
    fn planar_union_leaves_curves_that_are_boundaries_already() {
        let mut a = drawn("Circle\n0,0,0\n1\nRectangle\n5,0,0\n6,1,0\n");
        let before = state(&a);
        typed(&mut a, "PlanarUnion\n");
        assert_eq!(
            last(&a),
            "PlanarUnion: the boundary curves are there already; nothing changed"
        );
        assert_eq!(state(&a), before);
        // One of three is apart, and one lies in another.
        let script = format!("{SQUARES}Circle\n9,0,0\n1\nCircle\n9,0,0\n0.5\n");
        let mut a = drawn(&script);
        let before = state(&a);
        typed(&mut a, "PlanarUnion\n");
        let said = "PlanarUnion: added 1 curve, deleted 3 curves, 1 curve stayed as before";
        assert_eq!(last(&a), said);
        let after = state(&a);
        assert_eq!((after.1.len(), after.0), (2, before.0 + 1));
        assert!(after.1.contains(&before.1[2]), "the same object");
        typed(&mut a, "Undo\n");
        assert_eq!(state(&a), before);
    }

    /// Reference help: PlanarUnion merges overlapping planar SURFACES into one surface with
    /// the first one's properties. Two squares (area 4 each, overlap 1): ONE exact plane
    /// face whose border encloses 7, on the first input's layer, in one Undo step.
    #[cfg(feature = "exact")]
    #[test]
    fn planar_union_of_planar_surfaces_is_one_exact_planar_face() {
        let mut a = drawn("Plane\n0,0,0\n2,2,0\nPlane\n1,1,0\n3,3,0\n");
        let first = hd::Id(a.scene.doc.objects[0].id);
        let auth = a.history.authority.as_mut().unwrap();
        let mut o = auth.doc.object(first).unwrap().clone();
        o.attributes.name = "first".into();
        let mut tx = auth.doc.begin("name");
        tx.replace_object(o).unwrap();
        tx.commit();
        a.history.refresh(&mut a.scene.doc).unwrap();
        a.scene.selected = vec![0, 1];
        // Undo is checked on the objects and their exact shapes (a display proxy is
        // rebuilt from the shape and may list its trims another way).
        let exact = |a: &App| {
            let doc = &a.history.authority.as_ref().unwrap().doc;
            let all = a.scene.doc.objects.iter();
            all.map(|o| {
                (
                    o.id_string(),
                    doc.exact_shape_of(hd::Id(o.id)).unwrap().to_vec(),
                )
            })
            .collect::<Vec<_>>()
        };
        let (before, shapes) = (state(&a), exact(&a));
        typed(&mut a, "PlanarUnion\n");
        assert_eq!(last(&a), "PlanarUnion: added 1 surface");
        assert_eq!(a.scene.doc.objects.len(), 1, "inputs deleted");
        assert_eq!(state(&a).0, before.0 + 1, "one Undo step");
        let id = hd::Id(a.scene.doc.objects[0].id);
        let doc = &a.history.authority.as_ref().unwrap().doc;
        assert_eq!(doc.object(id).unwrap().attributes.name, "first");
        let bytes = doc.exact_shape_of(id).unwrap().to_vec();
        let i = crate::exact::inspect_brep(&bytes).unwrap();
        assert_eq!((i.face_count, i.kinds[0]), (1, 1), "one exact plane face");
        let src = crate::exact::Source::Master(bytes);
        let c = super::super::planar_bool::planar_border(&src, 1e-6).unwrap();
        let p: Vec<P3> = (c.cvs.chunks_exact(4))
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect();
        assert_eq!(c.order, 2, "straight sides");
        let twice: f64 = p
            .windows(2)
            .map(|w| w[0][0] * w[1][1] - w[1][0] * w[0][1])
            .sum();
        assert!((twice.abs() - 14.0).abs() < 1e-9, "{twice}");
        typed(&mut a, "Undo\n");
        assert_eq!((state(&a).0, exact(&a)), (before.0, shapes));
    }

    #[test]
    fn planar_union_refuses_by_name_without_a_change() {
        for (script, message) in [
            (
                "Circle\n0,0,0\n2\nCircle\n2,0,1\n2\n",
                "is 1 out of the others' plane",
            ),
            (
                "Circle\n0,0,0\n2\nPolyline\n0,0,0\n4,0,0\n4,4,0\n0,4,1\n0,0,0\n",
                "is not planar",
            ),
            ("Circle\n0,0,0\n2\nLine\n0,0,0\n4,0,0\n", "is not closed"),
            ("Line\n0,1,0\n4,0,0\nLine\n0,0,0\n4,1,0\n", "is not closed"),
            (
                "Circle\n0,0,0\n2\nPolyline\n0,0,0\n4,4,0\n4,0,0\n0,4,0\n0,0,0\n",
                "crosses itself; not implemented yet",
            ),
            ("Circle\n0,0,0\n2\nPoint\n0,0,0\n", "is not a curve"),
        ] {
            let mut a = drawn(script);
            let before = state(&a);
            assert_eq!(before.1.len(), 2, "{script}");
            typed(&mut a, "PlanarUnion\n");
            assert!(last(&a).contains(message), "{message}: {}", last(&a));
            assert!(last(&a).contains('\'') && last(&a).ends_with("nothing changed"));
            assert!(a.crv_tool.is_none());
            assert_eq!(state(&a), before);
        }
        let mut a = drawn(SQUARES);
        let one = a.scene.doc.objects[0].id_string();
        a.scene.selected.clear();
        typed(&mut a, &format!("PlanarUnion\n{one} {one}\n"));
        assert!(last(&a).ends_with("select two or more curves"));
        assert!(a.crv_tool.is_some(), "it still asks");
    }
}
