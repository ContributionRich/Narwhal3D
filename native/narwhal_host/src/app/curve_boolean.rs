// SPDX-License-Identifier: GPL-3.0-or-later
//! CurveBoolean (#1369): closed outlines of picked regions of overlapping planar curves. The
//! geometry is `narwhal_pure_core::curve_regions`; the prompts run with the curve tools
//! (`curves1`).
//!
//! MEASURED (help): DeleteInput takes None, All or Used.
//! OURS: DeleteInput starts at None and CombineRegions at No; new curves go on the current
//! layer; `DeleteInput=All` (also typed Yes) deletes every selected curve, whether its
//! regions were picked or not; `None` is also typed No; `Used` is not implemented yet.
use super::effects_curves::{joined, Made};
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g as shown;
use narwhal_pure_core::curve_regions::{Curve, Refused, Regions};
use std::collections::BTreeSet;

const NAME: &str = "CurveBoolean";

#[derive(Default)]
pub(super) struct Session {
    delete_input: bool,
    combine: bool,
    /// The curves and their regions, once the curves are chosen.
    found: Option<(Vec<hd::Id>, Regions)>,
    picked: BTreeSet<usize>,
}

impl Session {
    pub(super) fn shown(&self) -> Vec<String> {
        let yes = |on| if on { "Yes" } else { "No" };
        vec![
            format!(
                "DeleteInput={}",
                if self.delete_input { "All" } else { "None" }
            ),
            format!("CombineRegions={}", yes(self.combine)),
        ]
    }

    /// Sets an option; no value takes the other one.
    pub(super) fn set(&mut self, option: &str, value: Option<&str>) -> Result<(), String> {
        let v = value.map(|v| v.trim_start_matches('_').to_ascii_lowercase());
        let delete = option == "DeleteInput";
        let is = |name: &str, v: &str| !v.is_empty() && name.starts_with(v);
        if delete && v.as_deref().is_some_and(|v| is("used", v)) {
            return Err(format!("{NAME}: DeleteInput=Used is not implemented yet"));
        }
        if delete {
            self.delete_input = match v.as_deref() {
                None => !self.delete_input,
                Some(v) if is("all", v) || is("yes", v) => true,
                Some(v) if is("none", v) || is("no", v) => false,
                Some(_) => return Err("DeleteInput must be None, All or Used".into()),
            };
            return Ok(());
        }
        let place = &mut self.combine;
        *place = match v.as_deref() {
            None => !*place,
            Some(v) if is("yes", v) => true,
            Some(v) if is("no", v) => false,
            Some(_) => return Err(format!("{option} must be Yes or No")),
        };
        Ok(())
    }

    pub(super) fn prompt(&self) -> &'static str {
        match self.found {
            None => "Select two or more planar curves:",
            Some(_) => "Click inside regions to keep. Press Enter when done:",
        }
    }

    /// The curves are chosen; the regions are next.
    pub(super) fn wants_points(&self) -> bool {
        self.found.is_some()
    }

    /// The regions that are made into curves together.
    fn sets(&self) -> Vec<BTreeSet<usize>> {
        if self.combine {
            vec![self.picked.clone()]
        } else {
            self.picked.iter().map(|k| BTreeSet::from([*k])).collect()
        }
    }

    /// The outlines that Enter would make.
    pub(super) fn wires(&self) -> Vec<Vec<P3>> {
        let Some((_, regions)) = &self.found else {
            return Vec::new();
        };
        self.sets().iter().flat_map(|s| regions.shown(s)).collect()
    }
}

pub(super) fn exact_curve(c: NurbsCurve) -> Curve {
    Curve {
        order: c.order,
        knots: c.knots,
        cvs: c.cvs,
        rational: c.rational,
    }
}

/// The sub-curves round an outline as one curve.
pub(super) fn joined_outline(outline: Vec<Curve>) -> Result<Made, String> {
    let parts: Vec<NurbsCurve> = (outline.into_iter())
        .map(|c| NurbsCurve {
            order: c.order,
            knots: c.knots,
            cvs: c.cvs,
            rational: c.rational,
        })
        .collect();
    joined(&parts)
}

/// Why curves of these names have no regions.
pub(super) fn refused(e: Refused, names: &[String]) -> String {
    match e {
        Refused::Invalid(k) => format!("'{}' has invalid data", names[k]),
        Refused::NotPlanar(k, d) => {
            let d = shown(d);
            format!("'{}' is not planar; it is {d} out of its plane", names[k])
        }
        Refused::OtherPlane(k, d) => {
            let d = shown(d);
            format!("'{}' is {d} out of the others' plane", names[k])
        }
        Refused::NoRegion => "the curves enclose no region".into(),
    }
}

impl App {
    /// The curves are chosen: finds their regions.
    pub(super) fn curve_boolean_objects(&mut self, ids: &[hd::Id]) -> Changed {
        let mut inputs: Vec<hd::Id> = Vec::new();
        let mut names = Vec::new();
        let mut curves = Vec::new();
        for id in ids {
            if inputs.contains(id) {
                continue;
            }
            let name = self.label_of(*id);
            let Some(Geometry::Curve(c)) = self.geometry_of(*id) else {
                let said = format!("{NAME}: '{name}' is not a curve; nothing changed");
                return self.curve_tool_end(said, false);
            };
            inputs.push(*id);
            names.push(name);
            curves.push(exact_curve(c));
        }
        if names.len() < 2 {
            return self.curve_tool_say(format!("{NAME}: select two or more curves"), false);
        }
        let regions = match Regions::find(&curves, self.model_tolerance()) {
            Ok(r) => r,
            Err(e) => {
                let said = refused(e, &names);
                return self.curve_tool_end(format!("{NAME}: {said}; nothing changed"), false);
            }
        };
        self.scene.selected.clear();
        let said = match regions.count() {
            1 => format!("{NAME}: 1 region"),
            n => format!("{NAME}: {n} regions"),
        };
        self.curve_boolean_session().found = Some((inputs, regions));
        self.curve_tool_say(said, false)
    }

    /// A click picks where the mouse ray meets the curves' plane, wherever the CPlane is.
    pub(super) fn curve_boolean_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(cam) = self.view_camera(x, y).copied() else {
            return Changed::default();
        };
        let plane = (self.curve_boolean_session().found.as_ref()).map(|f| f.1.plane());
        let hit = plane.and_then(|[o, z]| crate::gumball::plane_hit(&cam, [x, y], o, z));
        match hit {
            Some(q) => self.curve_boolean_point(q),
            None => Changed::default(),
        }
    }

    /// Includes the region at `q`, or excludes it when it was included.
    pub(super) fn curve_boolean_point(&mut self, q: P3) -> Changed {
        let s = self.curve_boolean_session();
        let Some(k) = s.found.as_ref().and_then(|(_, r)| r.at(q)) else {
            return self.curve_tool_say(format!("{NAME}: no region there"), false);
        };
        let did = if s.picked.remove(&k) {
            "excluded"
        } else {
            s.picked.insert(k);
            "included"
        };
        let n = s.picked.len();
        self.curve_tool_say(format!("{NAME}: region {did} ({n} picked)"), false)
    }

    /// Enter: the outlines of the picked regions, as ONE Undo record.
    pub(super) fn curve_boolean_commit(&mut self) -> Changed {
        let s = std::mem::take(self.curve_boolean_session());
        let made = self.curve_boolean_made(&s);
        match made {
            Ok(names) => {
                let what = match names.len() {
                    1 => "1 curve".into(),
                    n => format!("{n} curves"),
                };
                self.curve_tool_end(format!("{NAME}: added {what}"), true)
            }
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}; nothing changed"), false),
        }
    }

    fn curve_boolean_made(&mut self, s: &Session) -> Result<Vec<String>, String> {
        let (inputs, regions) = s.found.as_ref().ok_or("no curves are selected")?;
        if s.picked.is_empty() {
            return Err("no region is picked".into());
        }
        let mut made = Vec::new();
        for outline in s.sets().iter().flat_map(|k| regions.outlines(k)) {
            made.push((joined_outline(outline)?, None));
        }
        let mut remove = Vec::new();
        for id in inputs.iter().filter(|_| s.delete_input) {
            let name = self.display_name(*id);
            remove.push(name.ok_or("a selected curve is not in the document any more")?);
        }
        self.commit_exact_layered(NAME, &remove, made)
    }

    fn curve_boolean_session(&mut self) -> &mut Session {
        self.crv_tool.as_mut().expect("running").curve_boolean()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn steps(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn prompt(a: &App) -> String {
        a.curve_tool_prompt().unwrap()
    }

    /// `script` run, with nothing selected after it.
    fn drawn(script: &str) -> App {
        assert!(
            hd::opennurbs_available(),
            "this test needs the openNURBS document and must not skip"
        );
        let mut a = app();
        typed(&mut a, script);
        a.scene.selected.clear();
        a
    }

    const CIRCLES: &str = "Circle\n0,0,0\n2\nCircle\n2,0,0\n2\n";

    fn all(a: &App) -> String {
        let ids: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        ids.join(" ")
    }

    fn curve(a: &App, k: usize) -> NurbsCurve {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("not a curve: {g:?}"),
        }
    }

    /// Points all along a curve.
    fn along(c: &NurbsCurve) -> Vec<P3> {
        let n = narwhal_pure_core::nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational);
        let n = n.unwrap();
        let (a, b) = n.domain();
        (0..=200)
            .map(|k| n.point(a + (b - a) * k as f64 / 200.0))
            .collect()
    }

    fn from(p: &P3, x: f64) -> f64 {
        (p[0] - x).hypot(p[1])
    }

    #[test]
    fn curve_boolean_makes_a_lens_and_one_undo_restores_the_inputs() {
        for (option, left) in [("", 3), ("DeleteInput=All\n", 1)] {
            let mut a = drawn(CIRCLES);
            // Two curves may have one name.
            for k in [0, 1] {
                a.scene.selected = vec![k];
                typed(&mut a, "SetObjectName\nround\n");
            }
            a.scene.selected.clear();
            let (n, ids) = (steps(&a), all(&a));
            typed(&mut a, "CurveBoolean\n");
            assert_eq!(
                prompt(&a),
                "Select two or more planar curves ( DeleteInput=None  CombineRegions=No ):"
            );
            typed(&mut a, &format!("{option}{ids}\n"));
            assert_eq!(last(&a), "CurveBoolean: 3 regions");
            assert!(prompt(&a).starts_with("Click inside regions to keep"));
            assert!(a.curve_tool_wires(None).is_empty());
            typed(&mut a, "1,0.1,0\n");
            assert_eq!(last(&a), "CurveBoolean: region included (1 picked)");
            assert!(!a.curve_tool_wires(None).is_empty());
            typed(&mut a, "\n");
            assert_eq!(last(&a), "CurveBoolean: added 1 curve");
            assert!(a.crv_tool.is_none());
            assert_eq!((a.scene.doc.objects.len(), steps(&a)), (left, n + 1));
            let lens = curve(&a, left - 1);
            let points = along(&lens);
            for p in &points {
                let (r, s) = (from(p, 0.0), from(p, 2.0));
                assert!(r < 2.0 + 1e-9 && s < 2.0 + 1e-9, "{p:?} is not on the lens");
                assert!((r - 2.0).abs() < 1e-9 || (s - 2.0).abs() < 1e-9);
            }
            assert_eq!(points[0], points[200], "closed");
            a.refresh_display().unwrap();
            assert_eq!(curve(&a, left - 1), lens, "stored as drawn");
            typed(&mut a, "Undo\n");
            assert_eq!((all(&a), steps(&a)), (ids, n));
        }
    }

    #[test]
    fn curve_boolean_combines_regions_or_keeps_them_apart() {
        for (combine, made) in [(true, 1), (false, 3)] {
            let mut a = drawn(CIRCLES);
            let ids = all(&a);
            typed(
                &mut a,
                &format!("CurveBoolean\n{ids}\n-1,0,0\n1,0.1,0\n3,0,0\n"),
            );
            if combine {
                typed(&mut a, "CombineRegions\n");
                assert!(prompt(&a).contains("CombineRegions=Yes"));
            }
            let inner = |p: &P3| from(p, 0.0) < 1.9 || from(p, 2.0) < 1.9;
            let wires = a.curve_tool_wires(None);
            assert_eq!(wires.iter().flatten().any(inner), !combine);
            typed(&mut a, "\n");
            assert_eq!(a.scene.doc.objects.len(), 2 + made, "{}", last(&a));
            if combine {
                assert!(!along(&curve(&a, 2)).iter().any(inner));
            } else {
                assert_eq!(last(&a), "CurveBoolean: added 3 curves");
            }
            typed(&mut a, "Undo\n");
            assert_eq!(all(&a), ids);
        }
    }

    /// Selected beforehand; clicks count in the curves' plane, and a second one excludes.
    #[test]
    fn curve_boolean_clicks_include_and_exclude_regions() {
        let mut a = drawn("Circle\n0,0,1\n2\nCircle\n2,0,1\n2\n");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "CurveBoolean\n");
        assert_eq!(last(&a), "CurveBoolean: 3 regions");
        let mut click = |at: P3| {
            let (x, y) = crate::snap::project(a.scene.camera(), at).unwrap();
            a.click(x, y);
            last(&a)
        };
        assert!(click([1.0, 0.2, 1.0]).ends_with("region included (1 picked)"));
        assert!(click([-1.0, 0.2, 1.0]).ends_with("region included (2 picked)"));
        assert!(click([0.9, -0.2, 1.0]).ends_with("region excluded (1 picked)"));
        assert!(click([-2.2, 0.0, 1.0]).ends_with("no region there"));
        typed(&mut a, "\n");
        assert_eq!(a.scene.doc.objects.len(), 3, "{}", last(&a));
        for p in along(&curve(&a, 2)) {
            assert!(from(&p, 2.0) > 2.0 - 1e-9, "the crescent: {p:?}");
            assert!((p[2] - 1.0).abs() < 1e-12, "the crescent: {p:?}");
        }
    }

    #[test]
    fn curve_boolean_refuses_by_name_without_a_change() {
        for (script, message) in [
            (
                "Circle\n0,0,0\n2\nCircle\n2,0,1\n2\n",
                "is 1 out of the others' plane",
            ),
            (
                "Circle\n0,0,0\n2\nPolyline\n0,0,0\n4,0,0\n4,4,0\n0,4,1\n\n",
                "is not planar",
            ),
            (
                "Line\n0,0,0\n2,2,0\nLine\n0,2,0\n2,0,0\n",
                "enclose no region",
            ),
            ("Circle\n0,0,0\n2\nPoint\n0,0,0\n", "is not a curve"),
        ] {
            let mut a = drawn(script);
            let (n, ids) = (steps(&a), all(&a));
            typed(&mut a, &format!("CurveBoolean\n{ids}\n"));
            assert!(last(&a).contains(message), "{message}: {}", last(&a));
            assert!(last(&a).ends_with("nothing changed"));
            assert!(a.crv_tool.is_none());
            assert_eq!((steps(&a), all(&a)), (n, ids));
        }
        let mut a = drawn(CIRCLES);
        let (n, ids) = (steps(&a), all(&a));
        let one = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("CurveBoolean\n{one} {one}\n"));
        assert!(last(&a).ends_with("select two or more curves"));
        typed(&mut a, "DeleteInput=Maybe\n");
        assert_eq!(last(&a), "DeleteInput must be None, All or Used");
        typed(&mut a, "DeleteInput=Used\n");
        assert_eq!(
            last(&a),
            "CurveBoolean: DeleteInput=Used is not implemented yet"
        );
        typed(&mut a, "DeleteInput=All\n");
        assert!(prompt(&a).contains("DeleteInput=All"));
        typed(&mut a, "DeleteInput=None\n");
        assert!(prompt(&a).contains("DeleteInput=None"));
        typed(&mut a, "DeleteInput=Yes\n");
        assert!(prompt(&a).contains("DeleteInput=All"));
        typed(&mut a, "CombineRegions=All\n");
        assert_eq!(last(&a), "CombineRegions must be Yes or No");
        typed(&mut a, &format!("{ids}\n9,9,0\n"));
        assert!(last(&a).ends_with("no region there"));
        typed(&mut a, "\n");
        assert_eq!(
            last(&a),
            "CurveBoolean: no region is picked; nothing changed"
        );
        assert_eq!((steps(&a), all(&a)), (n, ids));
    }
}
