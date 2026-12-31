// SPDX-License-Identifier: GPL-3.0-or-later
//! ArrayCrvOnSrf (#1646): copies of the chosen objects along a curve that lies on a
//! surface, each turned so the reference direction follows the curve and the base Z (the
//! CPlane Z) follows the exact surface normal there (`narwhal_pure_core::array_crv_srf`).
//! The stations are at equal ARC LENGTH on the exact curve (`Number`, default 5) or every
//! `Distance`. Every copy goes through the document's exact transform (`Effect::CopyEach`:
//! control points mapped, solid recipes and masters move with their proxies), ONE Undo step.
//!
//! OURS (flagged): the prompts; Number counts every copy (the originals stay where they
//! are); of a polysurface, the face nearest the curve's start is the surface; a curve off
//! the surface (farther than the model tolerance at any station) is refused by name;
//! exact-kernel solids as the surface are not implemented yet and say so.
use super::{quiet, Step};
use crate::app::{App, Changed};
use crate::commands::Effect;
use crate::document::Geometry;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::array_crv_srf as acs;
use narwhal_pure_core::coords_message::py_format_g as shown;
use narwhal_pure_core::xform_affine as xa;

const NAME: &str = "ArrayCrvOnSrf";

/// OURS: the default number of items (the issue's spec).
pub(super) const DEFAULT_COUNT: usize = 5;

pub(super) fn options(s: &super::Session) -> Vec<String> {
    match s.step {
        Step::Count => vec!["Distance".into()],
        _ => Vec::new(),
    }
}

impl App {
    /// The base point, then the reference point.
    pub(super) fn array_srf_point(&mut self, q: P3) -> Changed {
        let [_, _, _, z] = self.scene.camera().cplane;
        let s = self.xf();
        if s.step == Step::SrfBase {
            s.base = Some(q);
            s.step = Step::SrfReference;
            self.sync();
            return quiet();
        }
        let base = s.base.expect("base point first");
        if acs::source_frame(base, q, z).is_none() {
            return self.curve_tool_say(
                format!(
                    "{NAME}: the reference point must be away from the base point in the CPlane"
                ),
                false,
            );
        }
        s.reference = Some(q);
        s.step = Step::SrfCurve;
        self.sync();
        quiet()
    }

    /// The curve on the surface (`reversed`: picked nearer its end, so the copies start
    /// there), then the surface.
    pub(super) fn array_srf_pick(&mut self, id: hd::Id, reversed: bool) -> Changed {
        let g = self.geometry_of(id);
        let s = self.xf();
        if s.step == Step::SrfCurve {
            match g {
                Some(Geometry::Curve(c)) if super::super::nurbs(&c).is_some() => {}
                _ => return self.curve_tool_say(format!("{NAME}: pick a curve"), false),
            }
            s.set.retain(|k| *k != id);
            s.path = Some((id, reversed));
            s.step = Step::SrfSurface;
        } else {
            match g {
                Some(Geometry::Brep { .. }) => {}
                Some(Geometry::Solid(_)) => {
                    return self.curve_tool_say(
                        format!("{NAME}: a solid as the surface is not implemented yet; pick a surface or polysurface"),
                        false,
                    )
                }
                _ => return self.curve_tool_say(format!("{NAME}: pick a surface"), false),
            }
            s.set.retain(|k| *k != id);
            s.surface = Some(id);
            s.step = Step::Count;
        }
        if s.set.is_empty() {
            return self.curve_tool_end(
                format!(
                    "{NAME}: no objects to array besides the curve and surface; nothing changed"
                ),
                false,
            );
        }
        self.sync();
        quiet()
    }

    /// The copies, as ONE Undo record.
    pub(super) fn array_srf_apply(
        &mut self,
        count: Option<usize>,
        distance: Option<f64>,
    ) -> Changed {
        let [_, _, _, z] = self.scene.camera().cplane;
        let tol = self.model_tolerance();
        let s = self.xf();
        let (ids, path, surface, base, reference) =
            (s.set.clone(), s.path, s.surface, s.base, s.reference);
        let (Some((path, reversed)), Some(surface), Some(base), Some(reference)) =
            (path, surface, base, reference)
        else {
            return quiet();
        };
        let end = |a: &mut App, why: String| {
            a.curve_tool_end(format!("{NAME}: {why}; nothing changed"), false)
        };
        let Some(Geometry::Curve(c)) = self.geometry_of(path) else {
            return end(self, "the curve is gone".into());
        };
        let Some(Geometry::Brep { faces, .. }) = self.geometry_of(surface) else {
            return end(self, "the surface is gone".into());
        };
        let closed = super::super::is_closed(&c);
        let curve = super::super::nurbs(&c).expect("checked");
        let Some(total) =
            narwhal_pure_core::arclength::ArcLengthTable::new(&curve).map(|t| t.total())
        else {
            return end(self, "the curve's length cannot be measured".into());
        };
        let Some(lengths) = xa::station_lengths(total, closed, count, distance) else {
            return end(self, "the curve has no length".into());
        };
        let from = acs::source_frame(base, reference, z).expect("checked at the pick");
        // The face nearest the curve's start (its end when reversed).
        let (t0, t1) = curve.domain();
        let start = curve.point(if reversed { t1 } else { t0 });
        let distance_to = |f: &crate::document::Face| {
            let n = &f.surface;
            narwhal_pure_core::nearest::closest_on_nurbs_surface(
                n.order,
                n.count,
                n.knots.clone(),
                &n.cvs,
                true,
                start,
                1e-10,
            )
            .map_or(f64::INFINITY, |r| r.distance)
        };
        let Some(face) = faces
            .iter()
            .min_by(|a, b| distance_to(a).total_cmp(&distance_to(b)))
        else {
            return end(self, "the surface has no face".into());
        };
        let n = &face.surface;
        let srf = acs::Surface {
            order: n.order,
            count: n.count,
            knots: [&n.knots[0], &n.knots[1]],
            cvs: &n.cvs,
        };
        let ms = match acs::placements(&curve, &lengths, reversed, &srf, from, tol) {
            Ok((_, ms)) => ms,
            Err(acs::Refused::OffSurface { at, distance }) => {
                let at = at.map(shown).join(",");
                return end(
                    self,
                    format!(
                        "the curve is not on the surface ({at} is {} off it)",
                        shown(distance)
                    ),
                );
            }
            Err(acs::Refused::NoNormal { at }) => {
                let at = at.map(shown).join(",");
                return end(
                    self,
                    format!("the surface has no normal across the curve at {at}"),
                );
            }
            Err(acs::Refused::NoTangent) => {
                return end(self, "the curve has no tangent somewhere".into())
            }
            Err(acs::Refused::NoLength) => {
                return end(self, "the curve's length cannot be measured".into())
            }
            Err(acs::Refused::BadSurface | acs::Refused::NoReference) => {
                return end(self, "the surface cannot be evaluated".into())
            }
        };
        let names: Vec<String> = ids
            .iter()
            .filter_map(|id| self.scene.doc.objects.iter().find(|o| o.id == id.0))
            .map(|o| o.id_string())
            .collect();
        let copies = ms.len() * names.len();
        let res = self.perform(Effect::CopyEach(names, ms));
        self.scene.rebuild();
        match res {
            Ok(_) => self.curve_tool_end(
                format!("{NAME}: {copies} copies along the curve on the surface"),
                true,
            ),
            Err(e) => self.curve_tool_end(format!("{NAME}: {e}"), false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::super::tests::{app, typed};
    use super::*;

    const H: f64 = std::f64::consts::FRAC_1_SQRT_2;

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// An open cylinder of radius 2 about Z from z = 0 to 5, U around, V up.
    fn cylinder(a: &mut App) {
        let ring = [
            (1., 0., 1.),
            (1., 1., H),
            (0., 1., 1.),
            (-1., 1., H),
            (-1., 0., 1.),
            (-1., -1., H),
            (0., -1., 1.),
            (1., -1., H),
            (1., 0., 1.),
        ];
        let mut cv = Vec::new();
        for (x, y, w) in ring {
            for z in [0.0, 5.0] {
                cv.extend([2.0 * x * w, 2.0 * y * w, z * w, w]);
            }
        }
        let around = [0., 0., 1., 1., 2., 2., 3., 3., 4., 4.];
        let bytes =
            hd::build::nurbs_surface(true, [3, 2], [9, 2], &cv, &around, &[0., 5.]).unwrap();
        add_bytes(a, bytes);
    }

    fn add_bytes(a: &mut App, bytes: std::sync::Arc<[u8]>) {
        a.ensure_authority().unwrap();
        let auth = a.history.authority.as_mut().unwrap();
        let layer = auth.doc.layers()[0].id;
        let object = auth.doc.new_object(bytes, layer).unwrap();
        auth.step("Test", |t| t.add_object(object)).unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
    }

    fn line_ends(a: &App, k: usize) -> (P3, P3) {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => {
                let v = &c.cvs;
                let e = v.len() - 4;
                ([v[0], v[1], v[2]], [v[e], v[e + 1], v[e + 2]])
            }
            g => panic!("not a curve: {g:?}"),
        }
    }

    /// Acceptance 1 and 3: a short line along the base X + Z arrayed 4 times along the circle
    /// at z = 1 on the cylinder: the copies are a quarter turn apart (equal arc length),
    /// each copy runs along the curve tangent + the cylinder normal within 1e-9, and ONE Undo removes all.
    #[test]
    fn four_along_a_cylinder_circle_follow_the_normal_in_one_undo() {
        let mut a = app();
        cylinder(&mut a);
        typed(&mut a, "Circle\n0,0,1\n2\n");
        typed(&mut a, "Line\n0,0,0\n0.5,0,0.5\n");
        let (srf, circle) = (
            a.scene.doc.objects[0].id_string(),
            a.scene.doc.objects[1].id_string(),
        );
        a.scene.selected = vec![2];
        a.sync();
        let n = undos(&a);
        typed(&mut a, "ArrayCrvOnSrf\n");
        assert!(
            a.prompt().starts_with("Base point for orientation"),
            "{}",
            a.prompt()
        );
        typed(&mut a, &format!("0,0,0\n1,0,0\n{circle}\n{srf}\n"));
        assert!(
            a.prompt().starts_with("Number of items <5>"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "4\n");
        assert!(
            said(&a).ends_with("ArrayCrvOnSrf: 4 copies along the curve on the surface"),
            "{}",
            said(&a)
        );
        assert_eq!(undos(&a), n + 1);
        assert_eq!(a.scene.doc.objects.len(), 7);
        for k in 0..4 {
            let t = std::f64::consts::FRAC_PI_2 * k as f64;
            let (p, q) = line_ends(&a, 3 + k);
            let radial = [t.cos(), t.sin(), 0.0];
            let tangent = [-t.sin(), t.cos(), 0.0];
            for i in 0..3 {
                assert!(
                    (p[i] - 2.0 * radial[i] - [0.0, 0.0, 1.0][i]).abs() < 1e-9,
                    "{k}: {p:?}"
                );
                assert!(
                    ((q[i] - p[i]) / 0.5 - radial[i] - tangent[i]).abs() < 1e-9,
                    "{k}: {q:?}"
                );
            }
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 3);
    }

    /// A path clicked nearer its end starts there: the copies run from x = 7 back.
    #[test]
    fn a_path_clicked_near_its_end_starts_there() {
        for (pick, want) in [
            (6.5, [7.0, 5.5, 4.0, 2.5, 1.0]),
            (1.5, [1.0, 2.5, 4.0, 5.5, 7.0]),
        ] {
            let mut a = app();
            typed(&mut a, "Plane\n0,0,0\n10,10,0\n");
            typed(&mut a, "Line\n1,1,0\n7,1,0\n");
            typed(&mut a, "Point\n0,0,0\n");
            let srf = a.scene.doc.objects[0].id_string();
            a.scene.selected = vec![2];
            a.sync();
            typed(&mut a, "ArrayCrvOnSrf\n0,0,0\n1,0,0\n");
            let (x, y) = crate::snap::project(a.scene.camera(), [pick, 1.0, 0.0]).unwrap();
            a.xf_path_click(1, x, y);
            typed(&mut a, &format!("{srf}\nDistance\n1.5\n"));
            assert!(
                said(&a).ends_with("5 copies along the curve on the surface"),
                "{}",
                said(&a)
            );
            let xs: Vec<f64> = (3..8)
                .map(|k| match a.scene.doc.objects[k].geometry {
                    Geometry::Point(p) => p[0],
                    ref g => panic!("{g:?}"),
                })
                .collect();
            for (x, w) in xs.iter().zip(want) {
                assert!((x - w).abs() < 1e-12, "{pick}: {xs:?}");
            }
        }
    }

    /// Acceptance 2 and 3: Distance on a line on a plane spaces the copies exactly; a
    /// curve off the surface is refused by name with no Undo step.
    #[test]
    fn distance_on_a_plane_and_a_curve_off_it() {
        let mut a = app();
        typed(&mut a, "Plane\n0,0,0\n10,10,0\n");
        typed(&mut a, "Line\n1,1,0\n7,1,0\n");
        typed(&mut a, "Line\n1,5,2\n7,5,2\n");
        typed(&mut a, "Point\n0,0,0\n");
        let id = |a: &App, k: usize| a.scene.doc.objects[k].id_string();
        let (srf, on, off) = (id(&a, 0), id(&a, 1), id(&a, 2));
        a.scene.selected = vec![3];
        a.sync();
        typed(
            &mut a,
            &format!("ArrayCrvOnSrf\n0,0,0\n1,0,0\n{on}\n{srf}\nDistance\n1.5\n"),
        );
        assert!(
            said(&a).ends_with("ArrayCrvOnSrf: 5 copies along the curve on the surface"),
            "{}",
            said(&a)
        );
        let xs: Vec<f64> = (4..9)
            .map(|k| match a.scene.doc.objects[k].geometry {
                Geometry::Point(p) => p[0],
                ref g => panic!("{g:?}"),
            })
            .collect();
        for (x, want) in xs.iter().zip([1.0, 2.5, 4.0, 5.5, 7.0]) {
            assert!((x - want).abs() < 1e-12, "{xs:?}");
        }
        let n = undos(&a);
        a.scene.selected = vec![3];
        a.sync();
        typed(
            &mut a,
            &format!("ArrayCrvOnSrf\n0,0,0\n1,0,0\n{off}\n{srf}\n\n"),
        );
        assert!(
            said(&a).ends_with("ArrayCrvOnSrf: the curve is not on the surface (1,5,2 is 2 off it); nothing changed"),
            "{}",
            said(&a)
        );
        assert_eq!(undos(&a), n);
    }
}
