// SPDX-License-Identifier: GPL-3.0-or-later
//! ExtractCurvatureGraph (#1483) and CreateUVCrv (#1481), run by the host itself
//! (`shape_cmds` picks the objects).
//!
//! * ExtractCurvatureGraph: each picked curve whose curvature graph is shown
//!   (`curv_graph`) gives the graph's tip outline -- not the hairs -- at the display's
//!   Scale and Density as curve objects. The tips are the ones the display draws, each
//!   evaluated on the exact NURBS. Knot spans whose end tips meet (within 1e-6 of the
//!   graph's size) form one curve; a kink or a curvature jump starts another (MEASURED:
//!   discontinuities give several output curves).
//! * CreateUVCrv: an untrimmed surface's parameter rectangle (u0,v0)-(u1,v1) as ONE
//!   exact closed degree-1 curve on the world XY plane (x = u, y = v, z = 0).
//!
//! OURS (flagged): ExtractCurvatureGraph's curves are degree 1 exactly through the
//! displayed tips (a smooth fitted outline is not implemented yet); curves without a
//! shown graph are refused by name. CreateUVCrv: trimmed faces, polysurfaces, solids,
//! curves/points on the surface and SubCrv are not implemented yet and say so. Each run
//! is ONE Undo record; a run that makes nothing records none.
use super::App;
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;

fn dist(a: P3, b: P3) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// The tip outlines of the spans `tips`: neighbouring spans whose end tips meet join;
/// repeated points are dropped; outlines of fewer than two distinct points are dropped.
pub(super) fn outlines(tips: Vec<Vec<P3>>) -> Vec<Vec<P3>> {
    let size = tips
        .iter()
        .flatten()
        .map(|p| dist(*p, tips[0][0]))
        .fold(0.0, f64::max);
    // OURS: span ends are sampled just inside their spans (`curv_graph::INSIDE`), so the
    // tips of a smooth knot differ by far less than this; a curvature jump by far more.
    let tol = 1e-6 * (1.0 + size);
    let mut out: Vec<Vec<P3>> = Vec::new();
    for span in tips {
        let joins = out
            .last()
            .and_then(|o| o.last())
            .zip(span.first())
            .is_some_and(|(a, b)| dist(*a, *b) <= tol);
        if !joins {
            out.push(Vec::new());
        }
        let run = out.last_mut().expect("pushed");
        for p in span {
            if run.last().is_none_or(|q| dist(*q, p) > tol) {
                run.push(p);
            }
        }
    }
    out.retain(|o| o.len() >= 2);
    out
}

/// The parameter rectangle of an untrimmed surface; `Err` says why not.
pub(super) fn uv_rectangle(g: &Geometry) -> Result<[P3; 5], &'static str> {
    let face = match g {
        Geometry::Brep { faces, edges } if crate::authority::surface_object(faces, edges) => {
            &faces[0]
        }
        Geometry::Brep { faces, .. } if faces.len() == 1 => {
            return Err("trimmed surfaces are not implemented yet")
        }
        Geometry::Brep { .. } | Geometry::Solid(_) => {
            return Err("polysurfaces, solids and exact-kernel surfaces are not implemented yet")
        }
        _ => return Err("is not a surface"),
    };
    let s = &face.surface;
    let domain = |d: usize| {
        let (o, n, k) = (s.order[d], s.count[d], &s.knots[d]);
        (o >= 2 && n >= o && k.len() == n + o - 2).then(|| (k[o - 2], k[n - 1]))
    };
    let ((u0, u1), (v0, v1)) = domain(0)
        .zip(domain(1))
        .ok_or("has no valid parameter domain")?;
    Ok([
        [u0, v0, 0.0],
        [u1, v0, 0.0],
        [u1, v1, 0.0],
        [u0, v1, 0.0],
        [u0, v0, 0.0],
    ])
}

impl App {
    fn picked_geometry(&self, names: &[String]) -> Vec<(String, Option<(hd::Id, Geometry)>)> {
        names
            .iter()
            .map(|n| {
                let o = self.scene.doc.objects.iter().find(|o| &o.id_string() == n);
                (n.clone(), o.map(|o| (hd::Id(o.id), o.geometry.clone())))
            })
            .collect()
    }

    /// ExtractCurvatureGraph on `names`, as ONE Undo record.
    pub(super) fn extract_curvature_graph(&mut self, names: &[String]) -> Result<String, String> {
        let (scale, density) = (self.curv_graph.scale, self.curv_graph.density);
        let mut made: Vec<NurbsCurve> = Vec::new();
        let mut notes = Vec::new();
        for (n, found) in self.picked_geometry(names) {
            match found {
                Some((id, Geometry::Curve(c))) if self.curv_graph.ids.contains(&id) => {
                    let tips = super::curv_graph::spans(&c, scale, density)
                        .into_iter()
                        .map(|(_, t)| t)
                        .collect();
                    made.extend(outlines(tips).iter().map(|o| crate::geom::polyline(o)));
                }
                Some((_, Geometry::Curve(_))) => notes.push(format!(
                    "{n}: its curvature graph is not on (CurvatureGraph)"
                )),
                Some(_) => notes.push(format!("{n}: not a curve")),
                None => notes.push(format!("{n}: no longer in the document")),
            }
        }
        let notes = if notes.is_empty() {
            String::new()
        } else {
            format!("; {}", notes.join("; "))
        };
        if made.is_empty() {
            return Err(format!("ExtractCurvatureGraph: nothing was created{notes}"));
        }
        let k = made.len();
        self.add_curves("CurvatureGraph", made)?;
        Ok(format!(
            "ExtractCurvatureGraph: created {k} curve{}{notes}",
            if k == 1 { "" } else { "s" }
        ))
    }

    /// CreateUVCrv on `names` (one surface), as ONE Undo record.
    pub(super) fn create_uv_crv(&mut self, names: &[String]) -> Result<String, String> {
        let picked = self.picked_geometry(names);
        let [(n, found)] = &picked[..] else {
            return Err("CreateUVCrv: select one surface".into());
        };
        let Some((_, g)) = found else {
            return Err(format!("CreateUVCrv: {n} is no longer in the document"));
        };
        let r = uv_rectangle(g).map_err(|e| format!("CreateUVCrv: {n} {e}"))?;
        self.add_curves("UVCurve", vec![crate::geom::polyline(&r)])?;
        Ok(format!(
            "CreateUVCrv: created the UV rectangle {} x {}",
            super::measure::fmt_g(r[1][0] - r[0][0], 6),
            super::measure::fmt_g(r[2][1] - r[1][1], 6)
        ))
    }

    fn add_curves(&mut self, base: &str, curves: Vec<NurbsCurve>) -> Result<(), String> {
        let n = curves.len();
        let attrs = self.history.named(base, vec![None; n]);
        self.history.set_new_attrs(attrs, Vec::new());
        let r = self.history.add_all(
            &mut self.scene.doc,
            curves.into_iter().map(Geometry::Curve).collect(),
            crate::edit::DEFAULT_COLOR,
        );
        self.scene.rebuild();
        r.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use crate::document::{Face, NurbsSurface};

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    fn curve(a: &App, k: usize) -> NurbsCurve {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("not a curve: {g:?}"),
        }
    }
    fn points(c: &NurbsCurve) -> Vec<P3> {
        c.cvs.chunks(4).map(|q| [q[0], q[1], q[2]]).collect()
    }

    /// A circle r=2 with Scale=4: one closed-run outline whose every point is at radius
    /// 2 + 4/2 = 4 from the centre exactly; ONE Undo record; a curve with no graph is
    /// refused by name and makes nothing.
    #[test]
    fn a_circle_graph_is_a_curve_at_radius_r_plus_scale_over_r() {
        let mut a = app();
        typed(&mut a, "Circle\n1,1,0\n2\n");
        a.scene.selected = vec![0];
        typed(&mut a, "ExtractCurvatureGraph\n");
        assert!(
            last(&a).contains("its curvature graph is not on"),
            "{}",
            last(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), 1);
        a.scene.selected = vec![0];
        typed(&mut a, "CurvatureGraph\n");
        a.curv_graph.scale = 4.0;
        let before = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "ExtractCurvatureGraph\n");
        assert_eq!(
            last(&a),
            "ExtractCurvatureGraph: created 1 curve",
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 2);
        let c = curve(&a, 1);
        assert_eq!(c.order, 2);
        let p = points(&c);
        assert!(p.len() > 16, "{}", p.len());
        for q in &p {
            let r = dist(*q, [1.0, 1.0, 0.0]);
            assert!((r - 4.0).abs() < 1e-9, "{r}");
        }
        assert_eq!(undos(&a), before + 1, "one record");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// A curvature jump at a knot splits the outline; spans that meet join.
    #[test]
    fn outlines_join_meeting_spans_and_split_at_jumps() {
        let o = outlines(vec![
            vec![[0., 0., 0.], [1., 0., 0.]],
            vec![[1., 0., 0.], [2., 0., 0.]],
            vec![[2., 5., 0.], [3., 5., 0.]],
            vec![[4., 4., 4.], [4., 4., 4.]],
        ]);
        assert_eq!(
            o,
            vec![
                vec![[0., 0., 0.], [1., 0., 0.], [2., 0., 0.]],
                vec![[2., 5., 0.], [3., 5., 0.]],
            ]
        );
    }

    fn surface(knots: [Vec<f64>; 2], trimmed: bool) -> Geometry {
        let s = NurbsSurface {
            order: [2, 2],
            count: [2, 2],
            knots,
            cvs: vec![
                0., 0., 0., 1., 0., 4., 0., 1., 3., 0., 1., 1., 3., 4., 0., 1.,
            ],
            rational: false,
        };
        Geometry::Brep {
            faces: vec![Face {
                surface: s,
                planar: true,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: if trimmed {
                    vec![Vec::new()]
                } else {
                    Vec::new()
                },
            }],
            edges: Vec::new(),
        }
    }

    /// The domain (2..5) x (-1..3) is the closed rectangle on world XY; trimmed refused.
    #[test]
    fn the_uv_rectangle_is_the_parameter_domain() {
        let r = uv_rectangle(&surface([vec![2.0, 5.0], vec![-1.0, 3.0]], false)).unwrap();
        assert_eq!(
            r,
            [
                [2., -1., 0.],
                [5., -1., 0.],
                [5., 3., 0.],
                [2., 3., 0.],
                [2., -1., 0.]
            ]
        );
        assert_eq!(
            uv_rectangle(&surface([vec![0.0, 1.0], vec![0.0, 1.0]], true)),
            Err("trimmed surfaces are not implemented yet")
        );
        assert_eq!(
            uv_rectangle(&Geometry::Point([0.0; 3])),
            Err("is not a surface")
        );
    }

    /// The command adds the rectangle as ONE closed curve in ONE Undo record.
    #[test]
    fn createuvcrv_adds_one_closed_curve() {
        let mut a = app();
        let g = surface([vec![0.0, 6.0], vec![0.0, 2.0]], false);
        a.history
            .add_all(&mut a.scene.doc, vec![g], crate::edit::DEFAULT_COLOR)
            .unwrap();
        a.scene.rebuild();
        let before = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "CreateUVCrv\n");
        assert_eq!(
            last(&a),
            "CreateUVCrv: created the UV rectangle 6 x 2",
            "{:?}",
            a.hud.cmd.transcript()
        );
        let c = curve(&a, 1);
        let p = points(&c);
        assert_eq!(p.first(), p.last());
        assert_eq!(p[2], [6.0, 2.0, 0.0]);
        assert_eq!(undos(&a), before + 1);
        a.scene.selected.clear();
        typed(&mut a, "CreateUVCrv\nSubCrv\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l == "CreateUVCrv: SubCrv is not implemented yet"));
    }
}
