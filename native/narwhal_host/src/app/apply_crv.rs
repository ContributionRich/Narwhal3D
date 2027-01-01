// SPDX-License-Identifier: GPL-3.0-or-later
//! ApplyCrv (#1555): curves and points of the world XY plane carried onto a surface, the way
//! back from CreateUVCrv. `step_cmds` picks the objects, then the surface; the mathematics is
//! `narwhal_pure_core::apply_crv`. One run is ONE Undo step; the inputs stay and the results
//! are selected, on the current layer.
//!
//! The frame is a rectangle as CreateUVCrv draws it, as wide and as high as the domain of the
//! surface, that holds the selection or at least meets it; without one, the rectangle around
//! the selection. The message says which of the two it was.
//!
//! OURS: a rectangle of the drawing counts wherever it was moved to, and the last one drawn
//! comes first; objects off the world XY plane are left out by name. As for CreateUVCrv,
//! trimmed surfaces, polysurfaces, solids and exact-kernel surfaces are refused by name.
use super::curves1::approx_deviation;
use super::graph_uv::uv_rectangle;
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::apply_crv::{self, Frame};
use narwhal_pure_core::bounding_box::nurbs_curve_bounding_box;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::mapped_fit::{Net, Refusal};
use narwhal_pure_core::nearest::Nurbs;

const CMD: &str = "ApplyCrv";

pub(super) fn curve_net(c: &NurbsCurve) -> Net {
    Net {
        order: [c.order, 1],
        count: [c.cvs.len() / 4, 1],
        knots: [c.knots.clone(), Vec::new()],
        cvs: c.cvs.clone(),
    }
}

fn curve_of(net: Net) -> Geometry {
    let [knots, _] = net.knots;
    Geometry::Curve(NurbsCurve {
        order: net.order[0],
        knots,
        rational: net.cvs.chunks_exact(4).any(|h| h[3] != 1.0),
        cvs: net.cvs,
    })
}

/// The corners of the box around a curve or a point.
fn around(g: &Geometry) -> Option<[P3; 2]> {
    match g {
        Geometry::Point(p) => Some([*p, *p]),
        Geometry::Curve(c) => {
            let b = nurbs_curve_bounding_box(&Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)?)?;
            Some([[b[0], b[1], b[2]], [b[3], b[4], b[5]]])
        }
        _ => None,
    }
}

fn count(n: usize, what: &str) -> Option<String> {
    (n > 0).then(|| format!("{n} {what}{}", if n == 1 { "" } else { "s" }))
}

impl App {
    /// The surface was picked: the run, or why it cannot be this one.
    pub(super) fn apply_crv_surface(&mut self, picked: &[String], surface: &str) -> Changed {
        let (net, domain) = match self.apply_crv_target(surface) {
            Ok(s) => s,
            Err(e) => return self.step_say(format!("{CMD}: {e}")),
        };
        let before = self.scene.doc.objects.len();
        match self.apply_crv_make(picked, &net, domain) {
            Ok(msg) => {
                let made = self.scene.doc.objects[before..].iter().map(|o| o.id);
                self.scene.keep_after_rebuild = made.collect();
                self.shapec_end(msg, true)
            }
            Err(e) => self.shapec_end(format!("{CMD}: {e}; nothing changed"), false),
        }
    }

    fn apply_crv_target(&self, surface: &str) -> Result<(Net, [[f64; 2]; 2]), String> {
        let mut objects = self.scene.doc.objects.iter();
        let o = objects
            .find(|o| o.id_string() == surface)
            .ok_or("the surface is no longer in the document")?;
        let label = self.label_of(hd::Id(o.id));
        let r = uv_rectangle(&o.geometry).map_err(|e| match e.starts_with("is not") {
            true => format!("'{label}' {e}"),
            false => format!("'{label}': {e}"),
        })?;
        let net = self.net_of(hd::Id(o.id), &o.geometry).ok_or(format!(
            "'{label}': trimmed surfaces are not implemented yet"
        ))?;
        Ok((net, [[r[0][0], r[1][0]], [r[1][1], r[2][1]]]))
    }

    fn apply_crv_make(
        &mut self,
        picked: &[String],
        surface: &Net,
        domain: [[f64; 2]; 2],
    ) -> Result<String, String> {
        let tolerance = self.model_tolerance();
        let mut out = Vec::new();
        // What can be applied, with its ranges.
        let mut taken: Vec<(String, Geometry, [P3; 2])> = Vec::new();
        for n in picked {
            let Some(o) = self.scene.doc.objects.iter().find(|o| &o.id_string() == n) else {
                continue;
            };
            let label = self.label_of(hd::Id(o.id));
            match around(&o.geometry) {
                None => out.push(format!("'{label}' is not a curve or a point")),
                Some(b) if b.iter().any(|p| p[2].abs() > tolerance) => {
                    out.push(format!("'{label}' is not on the world XY plane"));
                }
                Some(b) => taken.push((label, o.geometry.clone(), b)),
            }
        }
        if taken.is_empty() {
            return Err(match out.is_empty() {
                true => "nothing was selected".into(),
                false => out.join("; "),
            });
        }
        let selection: [[f64; 2]; 2] = std::array::from_fn(|d| {
            taken
                .iter()
                .fold([f64::INFINITY, f64::NEG_INFINITY], |r, (_, _, b)| {
                    [r[0].min(b[0][d]), r[1].max(b[1][d])]
                })
        });
        // OURS: lengths of the drawing this much smaller than its numbers are none.
        let size = |r: &[[f64; 2]; 2]| r.iter().flatten().fold(1.0f64, |m, x| m.max(x.abs()));
        let small = 1e-9 * size(&selection).max(size(&domain));
        let drawn: Vec<_> = self
            .scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match &o.geometry {
                Geometry::Curve(c) => apply_crv::rectangle(&curve_net(c), small),
                _ => None,
            })
            .collect();
        let chosen = apply_crv::choose(&drawn, selection, domain, small);
        let from = chosen.unwrap_or(selection);
        if from.iter().any(|[a, b]| b - a <= small) {
            return Err(
                "the selection has no width or no height to fit to the surface; draw the UV \
                 rectangle first (CreateUVCrv)"
                    .into(),
            );
        }
        let frame = Frame { from, to: domain };
        let (mut curves, mut points) = (Vec::new(), Vec::new());
        let (mut off, mut exact, mut cut) = (0.0f64, true, 0);
        for (label, g, b) in &taken {
            let made = curves.len() + points.len();
            match g {
                Geometry::Curve(c) => {
                    match apply_crv::curve(&curve_net(c), &frame, surface, tolerance, small) {
                        Ok(parts) => {
                            for p in parts {
                                off = off.max(p.deviation);
                                exact &= p.exact;
                                curves.push(curve_of(p.net));
                            }
                        }
                        Err(e) => {
                            out.push(match e {
                                Refusal::Invalid => format!("'{label}' has invalid data"),
                                Refusal::TooFine => {
                                    format!("'{label}' would need too many control points")
                                }
                            });
                            continue;
                        }
                    }
                }
                Geometry::Point(p) => {
                    let on = apply_crv::point(*p, &frame, surface, small);
                    points.extend(on.map(Geometry::Point));
                }
                _ => unreachable!("only curves and points were taken"),
            }
            if curves.len() + points.len() == made {
                out.push(format!("'{label}' lies outside the surface"));
            } else if !b.iter().all(|p| frame.holds([p[0], p[1]], small)) {
                cut += 1;
            }
        }
        if curves.is_empty() && points.is_empty() {
            return Err(out.join("; "));
        }
        let what: Vec<String> = [count(curves.len(), "curve"), count(points.len(), "point")]
            .into_iter()
            .flatten()
            .collect();
        let mut msg = format!(
            "{CMD}: created {} from {}",
            what.join(" and "),
            match chosen {
                Some(_) => "the UV rectangle",
                None => "the rectangle around the selection",
            }
        );
        if !curves.is_empty() {
            msg += &match exact {
                true => format!(" (exact: largest deviation {})", py_format_g(off)),
                false => format!(" ({})", approx_deviation(off)),
            };
        }
        if cut > 0 {
            msg += &format!("; {cut} cut off at the edge of the surface");
        }
        if !out.is_empty() {
            msg += &format!("; left out: {}", out.join("; "));
        }
        let mut attrs = self.history.named("Curve", vec![None; curves.len()]);
        attrs.extend(self.history.named("Point", vec![None; points.len()]));
        self.history.set_new_attrs(attrs, Vec::new());
        curves.extend(points);
        self.history
            .add_all(&mut self.scene.doc, curves, crate::edit::DEFAULT_COLOR)?;
        Ok(msg)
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

    fn add(a: &mut App, g: Geometry) -> String {
        let n = a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        n
    }

    fn surface(order: [usize; 2], knots: [Vec<f64>; 2], cvs: Vec<f64>) -> Geometry {
        let count = [0, 1].map(|d| knots[d].len() + 2 - order[d]);
        Geometry::Brep {
            faces: vec![Face {
                surface: NurbsSurface {
                    order,
                    count,
                    knots,
                    rational: cvs.chunks(4).any(|h| h[3] != 1.0),
                    cvs,
                },
                planar: false,
                outer_loop: Vec::new(),
                inner_loops: Vec::new(),
                uv_loops: Vec::new(),
            }],
            edges: Vec::new(),
        }
    }

    /// A flat surface above the drawing: (u, v) to (20 + 2 u, v, 7) over [0, 10] x [0, 5].
    fn plane() -> Geometry {
        let at = |u: f64, v: f64| [20.0 + 2.0 * u, v, 7.0, 1.0];
        let cvs = [at(0., 0.), at(0., 5.), at(10., 0.), at(10., 5.)].concat();
        surface([2, 2], [vec![0., 10.], vec![0., 5.]], cvs)
    }

    /// Radius 2 about a line along z through (30, 0), 3 high, u from 0 to 4 around.
    fn cylinder() -> Geometry {
        let h = 0.5f64.sqrt();
        let ring = [
            (1., 0., 1.),
            (1., 1., h),
            (0., 1., 1.),
            (-1., 1., h),
            (-1., 0., 1.),
            (-1., -1., h),
            (0., -1., 1.),
            (1., -1., h),
            (1., 0., 1.),
        ];
        let place =
            |(x, y, w): (f64, f64, f64), z: f64| [(30.0 + 2.0 * x) * w, 2.0 * y * w, z * w, w];
        let cvs = ring
            .into_iter()
            .flat_map(|p| [place(p, 0.0), place(p, 3.0)].concat());
        let knots = [vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.], vec![0., 3.]];
        surface([3, 2], knots, cvs.collect())
    }

    fn line(p: &[P3]) -> Geometry {
        Geometry::Curve(crate::geom::polyline(p))
    }

    /// The control points of the object `k`.
    fn poles(a: &App, k: usize) -> Vec<P3> {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => c
                .cvs
                .chunks(4)
                .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                .collect(),
            Geometry::Point(p) => vec![*p],
            g => panic!("{g:?}"),
        }
    }

    fn near(a: &[P3], b: &[P3]) -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(p, q)| (0..3).all(|k| (p[k] - q[k]).abs() < 1e-9))
    }

    /// Runs the command on the objects `on` and the surface.
    fn apply(a: &mut App, on: &[u32], surface: &str) {
        a.scene.selected = on.to_vec();
        typed(a, "ApplyCrv\n");
        typed(a, &format!("{surface}\n"));
    }

    /// Acceptance: the lower side of the rectangle that CreateUVCrv drew becomes the edge
    /// v = 0, one Undo step, selected; the inputs stay.
    #[test]
    fn a_side_of_the_uv_rectangle_becomes_the_edge_of_the_surface() {
        let mut a = app();
        let s = add(&mut a, plane());
        a.scene.selected = vec![0];
        typed(&mut a, "CreateUVCrv\n");
        add(&mut a, line(&[[0., 0., 0.], [10., 0., 0.]]));
        let (n, before) = (a.scene.doc.objects.len(), undos(&a));
        apply(&mut a, &[2], &s);
        let said = last(&a);
        let (what, off) = said.split_once("deviation ").unwrap();
        assert_eq!(
            what,
            "ApplyCrv: created 1 curve from the UV rectangle (exact: largest "
        );
        assert!(off.trim_end_matches(')').parse::<f64>().unwrap() < 1e-9);
        assert_eq!(a.scene.doc.objects.len(), n + 1);
        assert!(near(&poles(&a, n), &[[20., 0., 7.], [40., 0., 7.]]));
        assert_eq!(a.scene.selected, [n as u32]);
        assert_eq!(undos(&a), before + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), n);
    }

    /// Acceptance: without a rectangle the one around the selection stands for all of the
    /// surface; a click picks the objects, Enter goes on.
    #[test]
    fn without_a_rectangle_the_selection_fills_the_surface() {
        let mut a = app();
        let s = add(&mut a, plane());
        add(&mut a, line(&[[0., 0., 0.], [2., 1., 0.]]));
        apply(&mut a, &[1], &s);
        assert!(near(&poles(&a, 2), &[[20., 0., 7.], [40., 5., 7.]]));
        assert!(last(&a).contains("from the rectangle around the selection"));
        // A line along x alone has no height for that.
        add(&mut a, line(&[[0., 0., 0.], [2., 0., 0.]]));
        let (n, before) = (a.scene.doc.objects.len(), undos(&a));
        apply(&mut a, &[3], &s);
        assert!(last(&a).contains("no width or no height"), "{}", last(&a));
        assert_eq!((a.scene.doc.objects.len(), undos(&a)), (n, before));
    }

    /// Acceptance: a point in the rectangle becomes the matching point of the surface; the
    /// rectangle counts where it was moved to.
    #[test]
    fn a_point_in_a_moved_rectangle_is_the_matching_point_of_the_surface() {
        let mut a = app();
        let s = add(&mut a, plane());
        let r = [[-20., 3.], [-10., 3.], [-10., 8.], [-20., 8.], [-20., 3.]];
        add(&mut a, line(&r.map(|p| [p[0], p[1], 0.0])));
        add(&mut a, Geometry::Point([-17.0, 4.0, 0.0]));
        apply(&mut a, &[2], &s);
        assert!(near(&poles(&a, 3), &[[26.0, 1.0, 7.0]]));
        assert_eq!(last(&a), "ApplyCrv: created 1 point from the UV rectangle");
    }

    /// Acceptance: a circle in the rectangle of a cylinder lies on the cylinder.
    #[test]
    fn a_circle_applied_to_a_cylinder_lies_on_it() {
        let mut a = app();
        let s = add(&mut a, cylinder());
        a.scene.selected = vec![0];
        typed(&mut a, "CreateUVCrv\n");
        typed(&mut a, "Circle\n1.5,1.5,0\n1.2\n");
        apply(&mut a, &[2], &s);
        assert!(
            last(&a).contains("(exact: largest deviation"),
            "{}",
            last(&a)
        );
        let Geometry::Curve(c) = &a.scene.doc.objects[3].geometry else {
            panic!("no curve");
        };
        let c = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
        let (t0, t1) = c.domain();
        let mut high = [f64::INFINITY, f64::NEG_INFINITY];
        for i in 0..=1000 {
            let p = c.point(t0 + (t1 - t0) * f64::from(i) / 1000.0);
            let r = ((p[0] - 30.0).powi(2) + p[1].powi(2)).sqrt();
            assert!((r - 2.0).abs() < 1e-9, "{p:?}");
            high = [high[0].min(p[2]), high[1].max(p[2])];
        }
        assert!((high[0] - 0.3).abs() < 1e-4 && (high[1] - 2.7).abs() < 1e-4);
    }

    /// Acceptance: only the part inside is applied, what lies outside is named, and one Undo
    /// takes back all of it.
    #[test]
    fn what_lies_outside_is_cut_off_or_named() {
        let mut a = app();
        let s = add(&mut a, plane());
        a.scene.selected = vec![0];
        typed(&mut a, "CreateUVCrv\n");
        add(&mut a, line(&[[5., 1., 0.], [15., 1., 0.]]));
        // Past the corner (10, 5).
        add(&mut a, line(&[[9., 7., 0.], [12., 4., 0.]]));
        add(&mut a, Geometry::Point([1.0, 1.0, 0.0]));
        add(&mut a, line(&[[1., 1., 0.], [2., 2., 1.]]));
        let before = undos(&a);
        apply(&mut a, &[0, 2, 3, 4, 5], &s);
        let said = last(&a);
        assert!(said.contains("created 1 curve and 1 point"), "{said}");
        assert!(said.contains("; 1 cut off at the edge"), "{said}");
        for why in [
            "is not a curve or a point",
            "lies outside the surface",
            "is not on the world XY plane",
        ] {
            assert_eq!(said.matches(why).count(), 1, "{said}");
        }
        assert_eq!(a.scene.doc.objects.len(), 8);
        assert!(near(&poles(&a, 6), &[[30., 1., 7.], [40., 1., 7.]]));
        assert!(near(&poles(&a, 7), &[[22.0, 1.0, 7.0]]));
        assert_eq!(undos(&a), before + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 6);
        // Alone, it changes nothing.
        apply(&mut a, &[3], &s);
        assert!(last(&a).ends_with("lies outside the surface; nothing changed"));
        assert_eq!(undos(&a), before);
    }

    /// A fit is called approximate, with the distance that was measured.
    #[test]
    fn a_fit_is_called_approximate() {
        let mut a = app();
        let k = vec![0., 0., 0., 1., 1., 1.];
        let cvs = (0..16).flat_map(|n| {
            let (i, j) = (f64::from(n / 4), f64::from(n % 4));
            [i, j, if (n * 7) % 3 == 0 { 1.5 } else { 0.0 }, 1.0]
        });
        let s = add(&mut a, surface([4, 4], [k.clone(), k], cvs.collect()));
        typed(&mut a, "Circle\n0.5,0.5,0\n0.4\n");
        apply(&mut a, &[1], &s);
        let said = last(&a);
        let (_, off) = said.split_once("(approximate: largest deviation ").unwrap();
        let off: f64 = off.trim_end_matches(')').parse().unwrap();
        assert!(off > 0.0 && off <= a.model_tolerance(), "{said}");
    }

    /// The prompts, and what is no such surface: it is named and another can be picked.
    #[test]
    fn it_asks_for_the_objects_and_for_another_surface() {
        let mut a = app();
        let s = add(&mut a, plane());
        let l = add(&mut a, line(&[[0., 0., 0.], [2., 1., 0.]]));
        a.scene.selected.clear();
        typed(&mut a, "ApplyCrv\n");
        assert!(a.prompt().starts_with("Select curves and points"));
        a.scene.selected.clear();
        typed(&mut a, "\n");
        assert_eq!(last(&a), "ApplyCrv: nothing selected");
        a.scene.selected = vec![1];
        typed(&mut a, "ApplyCrv\n");
        assert_eq!(a.prompt(), "Select the surface to apply them to");
        let before = undos(&a);
        typed(&mut a, &format!("{l}\n"));
        // The prompt comes again after it.
        let said = a.hud.cmd.transcript();
        assert!(said[said.len() - 2].ends_with("is not a surface"));
        assert_eq!(undos(&a), before);
        typed(&mut a, &format!("{s}\n"));
        assert_eq!(undos(&a), before + 1);
    }
}
