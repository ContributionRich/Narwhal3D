// SPDX-License-Identifier: GPL-3.0-or-later
//! PlanarUnion (#1642), PlanarDifference (#1643) and PlanarIntersection (#1644): 2-D
//! booleans of closed coplanar curves. The regions and their exact outlines are
//! `narwhal_pure_core::curve_regions` (CurveBoolean's arrangement); the region choice is
//! `Regions::planar`. Every result is built from exact sub-curves of the inputs.
//!
//! OURS: the prompts, DeleteInput=Yes by default, new curves on the current layer.
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g as shown;
use narwhal_pure_core::curve_regions::{first_open, Curve, Planar, Refused, Regions};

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
            Ok(n) => {
                let what = if n == 1 {
                    "1 curve".into()
                } else {
                    format!("{n} curves")
                };
                self.curve_tool_end(format!("{nm}: added {what}"), true)
            }
            Err(e) => self.curve_tool_end(format!("{nm}: {e}; nothing changed"), false),
        }
    }

    fn planar_bool_run(
        &mut self,
        op: Planar,
        first: &[hd::Id],
        rest: &[hd::Id],
        delete_input: bool,
    ) -> Result<usize, String> {
        let mut inputs: Vec<hd::Id> = Vec::new();
        let (mut names, mut curves) = (Vec::new(), Vec::new());
        let mut first_count = 0;
        for (set, ids) in [first, rest].into_iter().enumerate() {
            for id in ids {
                let name = self.label_of(*id);
                if inputs.contains(id) {
                    if set == 1 && first.contains(id) {
                        return Err(format!("'{name}' is in both sets"));
                    }
                    continue;
                }
                let Some(Geometry::Curve(c)) = self.geometry_of(*id) else {
                    return Err(format!("'{name}' is not a curve"));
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
        let tolerance = self.model_tolerance();
        if let Some(k) = first_open(&curves, tolerance) {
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
            made.push((super::effects_curves::joined(&parts)?, None));
        }
        let mut remove = Vec::new();
        for id in inputs.iter().filter(|_| delete_input) {
            let name = self.display_name(*id);
            remove.push(name.ok_or("a selected curve is not in the document any more")?);
        }
        let n = made.len();
        self.commit_exact_layered(name(op), &remove, made)?;
        Ok(n)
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

    #[test]
    fn planar_union_of_squares_and_circles_is_exact_and_one_undo() {
        let mut a = drawn(SQUARES);
        let (n, before) = (steps(&a), all(&a));
        typed(&mut a, "PlanarUnion\n");
        assert_eq!(
            a.curve_tool_prompt().unwrap(),
            "Select closed planar curves to union. Press Enter when done ( DeleteInput=Yes ):"
        );
        typed(&mut a, &format!("{before}\n"));
        assert_eq!(last(&a), "PlanarUnion: added 1 curve");
        assert_eq!((a.scene.doc.objects.len(), steps(&a)), (1, n + 1));
        let u = curve(&a, 0);
        assert_eq!(spans(&u), 8, "8 segments");
        assert!((area(&u) - 7.0).abs() < 1e-9, "{}", area(&u));
        typed(&mut a, "Undo\n");
        assert_eq!((all(&a), steps(&a)), (before, n));

        let mut a = drawn("Circle\n0,0,0\n1\nCircle\n1,0,0\n1\n");
        let t = format!("PlanarUnion\n{}\n", all(&a));
        typed(&mut a, &t);
        let u = curve(&a, 0);
        let want = 2.0 * PI - (2.0 * PI / 3.0 - 0.75f64.sqrt());
        assert!((area(&u) - want).abs() < 1e-5, "{} {want}", area(&u));
        for p in along(&u) {
            let (r, s) = (from(&p, 0.0, 0.0), from(&p, 1.0, 0.0));
            assert!(
                (r - 1.0).abs() < 1e-9 || (s - 1.0).abs() < 1e-9,
                "exact arcs: {p:?}"
            );
        }

        // Disjoint: both come back as they were; DeleteInput=No keeps the inputs.
        let mut a = drawn("Circle\n0,0,0\n1\nCircle\n5,0,0\n1\n");
        let c0 = curve(&a, 0);
        let t = format!("PlanarUnion\nDeleteInput=No\n{}\n", all(&a));
        typed(&mut a, &t);
        assert_eq!(a.scene.doc.objects.len(), 4, "{}", last(&a));
        assert!(along(&curve(&a, 2))
            .iter()
            .chain(&along(&curve(&a, 3)))
            .all(|p| {
                (from(p, 0.0, 0.0) - 1.0).abs() < 1e-9 || (from(p, 5.0, 0.0) - 1.0).abs() < 1e-9
            }));
        assert!((area(&curve(&a, 2)) - area(&c0)).abs() < 1e-12);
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
            typed(&mut a, &format!("PlanarUnion\n{before}\n"));
            assert!(last(&a).contains(message), "{message}: {}", last(&a));
            assert!(last(&a).ends_with("nothing changed"));
            assert_eq!((steps(&a), all(&a)), (n, before));
        }
        let mut a = drawn(SQUARES);
        typed(&mut a, "PlanarUnion\nDeleteInput=Maybe\n");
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
}
