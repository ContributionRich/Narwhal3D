// SPDX-License-Identifier: GPL-3.0-or-later
//! BlendCrv from a surface edge (`Edges=Yes`) or from a part of a curve (`SubCrv`), #44.
//!
//! * A surface edge: the blend starts at the edge point nearest the pick and leaves the
//!   surface in its tangent plane, square to the edge. Curvature is the surface's own
//!   normal curvature in that direction, from its exact second derivatives; nothing is
//!   sampled. The surface is only read.
//! * A part of a curve: the blend goes on from the part's end, away from its start. The
//!   curve is only read; Join=Yes joins the exact part, not the whole curve.
//!
//! OURS: an edge two faces share, a seam, and G3 or G4 at an edge are refused by name.
//! Exact surfaces are taken where BlendSrf takes them (`srf_blend::srf_of_recipe`).
//! Trim=Yes changes neither an edge nor a part, and the result says so.
use super::step_geom::{domain, unit};
use super::App;
use crate::document::{Face, Geometry, NurbsCurve, NurbsSurface};
use crate::tess::P3;
use narwhal_command_core::object_cmds::{self as oc, BlendFrom, Request};
use narwhal_command_core::text::dist;
use narwhal_host_document as hd;
use narwhal_pure_core::{blend_crv, curvature, nearest};

/// How near an edge point a face has to pass to be one of the edge's faces.
const TOUCH: f64 = 0.01;

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn mul(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

/// The four borders of an untrimmed surface as exact curves.
fn borders(s: &NurbsSurface) -> Option<Vec<NurbsCurve>> {
    let mut out = Vec::new();
    for dir in 0..2 {
        let (lo, hi) = domain(s, 1 - dir);
        for at in [lo, hi] {
            out.push(NurbsCurve {
                order: s.order[dir],
                knots: s.knots[dir].clone(),
                cvs: super::dir::iso(s, dir, at)?,
                rational: s.rational,
            });
        }
    }
    Some(out)
}

fn closed(s: &NurbsSurface) -> [bool; 2] {
    let [nu, nv] = s.count;
    let at = |i: usize, j: usize| {
        let h = &s.cvs[(i * nv + j) * 4..][..4];
        [h[0] / h[3], h[1] / h[3], h[2] / h[3]]
    };
    [
        (0..nv).all(|j| dist(at(0, j), at(nu - 1, j)) <= 1e-12),
        (0..nu).all(|i| dist(at(i, 0), at(i, nv - 1)) <= 1e-12),
    ]
}

/// How a face lies at a point of an edge.
enum At {
    Away,
    /// The face goes on at both sides: a seam.
    Seam,
    /// The face ends here: `(point, unit direction out of it, curvature vector)`.
    Border([P3; 3]),
}

/// `face` at the point `p` of an edge with the direction `along`.
fn at_edge(face: &Face, p: P3, along: P3) -> Result<At, String> {
    let bad = || "the surface cannot be evaluated at that edge".to_string();
    let s = &face.surface;
    let cvs = if s.rational {
        s.cvs.clone()
    } else {
        s.cvs
            .chunks_exact(4)
            .flat_map(|h| [h[0], h[1], h[2]])
            .collect()
    };
    let [ku, kv] = s.knots.clone();
    let exact = curvature::NurbsSurface::new(s.order, ku, kv, cvs, s.rational).ok_or_else(bad)?;
    let wraps = closed(s);
    let (u, v, c) =
        curvature::surface_curvature_nearest(&exact, p, wraps[0], wraps[1]).map_err(|_| bad())?;
    if dist(c.point, p) > TOUCH {
        return Ok(At::Away);
    }
    let t = unit(along).ok_or_else(bad)?;
    let out = unit(cross(c.normal, t)).ok_or_else(bad)?;
    // `out` and `t` as steps in the surface's parameters.
    let (_, su, sv) = super::dir::surface_derivs(s, u, v).ok_or_else(bad)?;
    let (e, f, g) = (dot(su, su), dot(su, sv), dot(sv, sv));
    let det = e * g - f * f;
    let step = |d: P3| {
        let (a, b) = (dot(d, su), dot(d, sv));
        [(a * g - b * f) / det, (b * e - a * f) / det]
    };
    let (across, beside) = (step(out), step(t));
    let range = [domain(s, 0), domain(s, 1)];
    let size = |w: [f64; 2]| {
        (0..2)
            .map(|k| w[k].abs() / (range[k].1 - range[k].0))
            .fold(0.0, f64::max)
    };
    let inside = |x: f64, y: f64| {
        let mut at = [0, 1].map(|k| [u, v][k] + x * across[k] + y * beside[k]);
        for k in 0..2 {
            let (lo, hi) = range[k];
            if wraps[k] && at[k] < lo {
                at[k] += hi - lo;
            } else if wraps[k] && at[k] > hi {
                at[k] -= hi - lo;
            }
            let pad = 1e-9 * (hi - lo);
            if at[k] < lo - pad || at[k] > hi + pad {
                return false;
            }
        }
        super::curves1::points_uv::inside(face, at)
    };
    // One step to either side; a little along the edge as well, for a pick on a corner.
    for part in [1e-2, 3e-3, 1e-3] {
        let (x, y) = (part / size(across), 0.5 * part / size(beside));
        for y in [0.0, y, -y] {
            let sign = match (inside(x, y), inside(-x, y)) {
                (true, true) => return Ok(At::Seam),
                (false, true) => 1.0,
                (true, false) => -1.0,
                (false, false) => continue,
            };
            let d = mul(out, sign);
            let k = c.k1 * dot(d, c.dir1).powi(2) + c.k2 * dot(d, c.dir2).powi(2);
            return Ok(At::Border([p, d, mul(c.normal, k)]));
        }
    }
    Ok(At::Away)
}

/// The edges a pick can take of one object, and its faces or why there are none.
type Edges = (Vec<NurbsCurve>, Result<Vec<Face>, String>);

/// One end of the blend.
struct End {
    /// The point and the derivatives the blend may match.
    jet: Vec<P3>,
    /// The sign that turns the first derivative out of the input.
    out: f64,
    layer: Option<hd::Id>,
    input: Input,
}

enum Input {
    Edge,
    Part(NurbsCurve),
    Curve {
        name: String,
        kept: NurbsCurve,
        cut: bool,
    },
    Target,
}

impl App {
    fn blend_edges_of(&self, o: &crate::document::Object) -> Option<Edges> {
        match &o.geometry {
            Geometry::Brep { faces, edges } => {
                let edges = match &faces[..] {
                    [f] if edges.is_empty() && f.uv_loops.is_empty() => borders(&f.surface)?,
                    _ => edges.clone(),
                };
                Some((edges, Ok(faces.clone())))
            }
            Geometry::Solid(source) => {
                let label = self.label_of(hd::Id(o.id));
                let face = match source {
                    crate::exact::Source::Recipe(j) => serde_json::from_str(j)
                        .map_err(|e: serde_json::Error| e.to_string())
                        .and_then(|a| super::srf_blend::srf_of_recipe(&a, "BlendCrv", &label))
                        .map(|s| s.untrimmed()),
                    crate::exact::Source::Master(_) => Err(format!(
                        "BlendCrv: {label}: an exact object without a recipe is not \
                         implemented yet. Nothing was changed."
                    )),
                };
                Some(match face {
                    Ok(f) => (borders(&f.surface)?, Ok(vec![f])),
                    // Its edges as drawn, so that a pick on one says why it is refused.
                    Err(e) => {
                        let drawn = self.scene.exact.get(&o.id)?;
                        let lines = drawn.edges.iter().filter(|l| l.len() > 1);
                        (lines.map(|l| crate::geom::polyline(l)).collect(), Err(e))
                    }
                })
            }
            _ => None,
        }
    }

    /// The surface edge nearest `q`, as near as a curve has to be (5% of its size).
    fn blend_edge(&self, q: P3) -> Result<(String, [P3; 3]), String> {
        let mut best: Option<(f64, &crate::document::Object, [P3; 2], f64, Edges)> = None;
        for o in &self.scene.doc.objects {
            let Some(found) = self.blend_edges_of(o) else {
                continue;
            };
            let mut near: Option<(f64, [P3; 2], f64)> = None;
            for c in &found.0 {
                let Some(n) = nearest::Nurbs::new(c.order, &c.knots, &c.cvs, c.rational) else {
                    continue;
                };
                let hit = nearest::search(&n, q, false);
                if near.as_ref().is_none_or(|b| hit.distance < b.0) {
                    let (lo, hi) = crate::geom::bounds(&Geometry::Curve(c.clone()))
                        .unwrap_or(([0.0; 3], [0.0; 3]));
                    near = Some((hit.distance, n.point_and_tangent(hit.t), dist(lo, hi)));
                }
            }
            if let Some((d, at, size)) = near {
                if best.as_ref().is_none_or(|b| d < b.0) {
                    best = Some((d, o, at, size, found));
                }
            }
        }
        let Some((d, o, [p, along], size, (_, faces))) = best else {
            return Err("BlendCrv: there is no surface edge to pick".into());
        };
        let label = self.label_of(hd::Id(o.id));
        if d > (0.05 * size).max(1e-9) {
            return Err(format!(
                "BlendCrv: that point is not on a surface edge (nearest is one of {label}, {} away)",
                super::measure::fmt_g(d, 10)
            ));
        }
        let mut found = None;
        for f in &faces? {
            match at_edge(f, p, along).map_err(|e| format!("BlendCrv: {label}: {e}"))? {
                At::Away => {}
                At::Border(jet) if found.is_none() => found = Some(jet),
                At::Border(_) => {
                    return Err(format!(
                        "BlendCrv: {label}: two faces share that edge; a blend from a shared \
                         edge is not implemented yet (nothing changed)"
                    ))
                }
                At::Seam => {
                    return Err(format!(
                        "BlendCrv: {label}: the surface goes on across that edge, a seam \
                         (nothing changed)"
                    ))
                }
            }
        }
        let jet = found.ok_or_else(|| {
            format!("BlendCrv: {label}: no face ends at that edge (nothing changed)")
        })?;
        Ok((o.id_string(), jet))
    }

    /// [`App::objc_blend`] when a pick is on a surface edge or a part of a curve.
    pub(super) fn blend_from_ends(&mut self, r: &Request) -> Result<String, String> {
        let Request::BlendCrv {
            picks,
            cont,
            flip,
            trim,
            join,
            blend_start,
            ..
        } = r
        else {
            unreachable!()
        };
        let err = |e: String| format!("BlendCrv: {e}");
        let pick_point = blend_start == "PickPoint";
        let at = [picks.first, picks.second];
        let count = if picks.point_mode { 1 } else { 2 };
        // The curve of each pick and where on it the blend starts.
        let mut edge = [None, None];
        let mut curve = [None, None];
        let mut start = at;
        for i in 0..count {
            if picks.from[i] == BlendFrom::Edge {
                let (name, jet) = self.blend_edge(at[i])?;
                start[i] = jet[0];
                edge[i] = Some((name, jet));
                continue;
            }
            let (name, c) = self.objc_curve_under_pick(at[i]).map_err(err)?;
            let k = super::objcmds::to_core(&c);
            let on = match picks.from[i] {
                BlendFrom::Part { end, .. } => Self::objc_closest(&c, end)?,
                _ if pick_point => Self::objc_closest(&c, at[i])?,
                _ => {
                    let bad = || err("the curve cannot be evaluated".into());
                    let (lo, hi) = k.domain();
                    let end = oc::nearer_end_is_end(&k, at[i]).ok_or_else(bad)?;
                    let t = if end { hi } else { lo };
                    (t, k.point(t).ok_or_else(bad)?, [0.0; 3])
                }
            };
            start[i] = on.1;
            curve[i] = Some((name, c, k, on));
        }
        let mut ends = Vec::new();
        for i in 0..count {
            let order = oc::continuity_order(&cont[i]).unwrap_or(0);
            if let Some((name, jet)) = &edge[i] {
                if order > 2 {
                    return Err(format!(
                        "BlendCrv: {} at a surface edge is not implemented yet (Position, \
                         Tangency and Curvature are)",
                        cont[i]
                    ));
                }
                ends.push(End {
                    jet: jet[..=order].to_vec(),
                    out: 1.0,
                    layer: self.objc_layer(name),
                    input: Input::Edge,
                });
                continue;
            }
            let (name, c, k, (t, p, tangent)) = curve[i].as_ref().expect("a curve");
            let (lo, hi) = k.domain();
            let (out, input) = match picks.from[i] {
                BlendFrom::Part {
                    start: from,
                    end: to,
                } => {
                    let (s, _, _) = Self::objc_closest(c, from)?;
                    let part = super::intersect::subcrv_span(c, from, to)
                        .map_err(|_| err("the part has no length (nothing changed)".into()))?;
                    (if *t > s { 1.0 } else { -1.0 }, Input::Part(part))
                }
                _ => {
                    let (mut kept, mut cut) = (c.clone(), false);
                    let mut out = if *t == hi { 1.0 } else { -1.0 };
                    if pick_point {
                        let (a, b, sign, needs) =
                            blend_crv::plan_pick_pure(lo, hi, *t, *p, *tangent, start[1 - i])
                                .map_err(|rc| err(format!("invalid PickPoint input ({rc})")))?;
                        out = sign;
                        cut = *trim && needs;
                        if cut {
                            kept = super::effects_curves::cut(c, a, b).map_err(|_| {
                                err("could not trim the input curve (nothing changed)".into())
                            })?;
                        }
                    }
                    if (*join || cut) && self.objc_locked(name) {
                        return Err(err(format!(
                            "{name} is locked and cannot be trimmed or joined (nothing changed)"
                        )));
                    }
                    let name = name.clone();
                    (out, Input::Curve { name, kept, cut })
                }
            };
            ends.push(End {
                jet: oc::derivatives(k, *t, order)
                    .ok_or_else(|| err("the curve cannot be evaluated".into()))?,
                out,
                layer: self.objc_layer(name),
                input,
            });
        }
        if picks.point_mode {
            ends.push(End {
                jet: vec![picks.second],
                out: -1.0,
                layer: None,
                input: Input::Target,
            });
        }
        let flip = [flip[0], flip[1] && !picks.point_mode];
        // The blend runs out of the first input and into the second.
        let pts = oc::blend_ends(
            (&ends[0].jet, ends[0].out),
            (&ends[1].jet, -ends[1].out),
            flip,
        )
        .map_err(err)?;
        let what = format!(
            "BlendCrv: degree-{} {}blend",
            pts.len() - 1,
            if picks.point_mode { "point " } else { "" }
        );
        let made = super::objcmds::from_core(oc::bezier(&pts));
        let layer = ends[0].layer;
        let still = ends
            .iter()
            .any(|e| matches!(e.input, Input::Edge | Input::Part(_)));
        let still = if *trim && still {
            "; Trim changes no surface edge and no part of a curve"
        } else {
            ""
        };
        if *join {
            let (mut pieces, mut remove) = (Vec::new(), Vec::new());
            for (i, e) in ends.into_iter().enumerate() {
                if i == 1 {
                    pieces.push(made.clone());
                }
                match e.input {
                    Input::Edge => {
                        return Err(err(
                            "Join=Yes joins curves, and a surface edge is none (nothing changed)"
                                .into(),
                        ))
                    }
                    Input::Part(c) => pieces.push(c),
                    Input::Curve { name, kept, .. } => {
                        pieces.push(kept);
                        remove.push(name);
                    }
                    Input::Target => {}
                }
            }
            let tol = super::effects_sweeps::refit_tolerance(self.history.authority.as_ref());
            let joined = super::effects_curves::join_all(&pieces, tol)?.ok_or_else(|| {
                err("the blend did not join to the curves (nothing changed)".into())
            })?;
            let new = self.objc_publish_joined(joined, layer, &remove)?;
            return Ok(format!("{what}, joined -> {new}{still}"));
        }
        let (mut items, mut remove) = (Vec::new(), Vec::new());
        for e in ends {
            if let Input::Curve {
                name,
                kept,
                cut: true,
            } = e.input
            {
                items.push(("Curve", e.layer, Geometry::Curve(kept)));
                remove.push(name);
            }
        }
        items.push(("Blend", layer, Geometry::Curve(made)));
        let names = self.objc_publish(items, &remove)?;
        Ok(format!(
            "{what} -> {}{}{still}",
            names.last().cloned().unwrap_or_default(),
            if remove.is_empty() {
                ""
            } else {
                " (input trimmed)"
            }
        ))
    }
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{app, typed};
    use crate::app::App;
    use crate::document::{Face, Geometry, NurbsCurve, NurbsSurface};
    use crate::tess::P3;

    const H: f64 = std::f64::consts::FRAC_1_SQRT_2;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn near(a: P3, b: P3) {
        let d = (0..3).map(|k| (a[k] - b[k]).abs()).fold(0.0, f64::max);
        assert!(d < 1e-9, "{a:?} is not {b:?}");
    }

    fn show(a: &mut App, geometry: Geometry) {
        a.ensure_authority().unwrap();
        a.history.add(&mut a.scene.doc, geometry).unwrap();
        a.scene.rebuild();
    }

    /// An object that only the display holds, as an opened file would show it.
    fn display(a: &mut App, geometry: Geometry) {
        a.ensure_authority().unwrap();
        let id = [a.scene.doc.objects.len() as u8 + 7; 16];
        a.scene.doc.objects.push(crate::document::Object {
            id,
            color: crate::edit::DEFAULT_COLOR,
            geometry,
        });
        a.scene.rebuild();
    }

    fn face(order: [usize; 2], knots: [Vec<f64>; 2], rows: &[[f64; 4]]) -> Face {
        let count = [0, 1].map(|k| knots[k].len() + 2 - order[k]);
        Face {
            surface: NurbsSurface {
                order,
                count,
                knots,
                cvs: rows
                    .iter()
                    .flat_map(|[x, y, z, w]| [x * w, y * w, z * w, *w])
                    .collect(),
                rational: true,
            },
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }
    }

    /// A quarter of the cylinder of the radius 2 about the z axis, from z 0 to 5.
    fn quarter() -> Geometry {
        let rows = [
            [2., 0., 0., 1.],
            [2., 0., 5., 1.],
            [2., 2., 0., H],
            [2., 2., 5., H],
            [0., 2., 0., 1.],
            [0., 2., 5., 1.],
        ];
        let f = face([3, 2], [vec![0., 0., 1., 1.], vec![0., 1.]], &rows);
        Geometry::Brep {
            faces: vec![f],
            edges: Vec::new(),
        }
    }

    /// The flat face between `x` and `y` at the height `z`.
    fn flat(x: [f64; 2], y: [f64; 2], z: f64) -> Face {
        let at = |i: usize, j: usize| [x[i], y[j], z, 1.0];
        let rows = [at(0, 0), at(0, 1), at(1, 0), at(1, 1)];
        face([2, 2], [vec![0., 1.], vec![0., 1.]], &rows)
    }

    fn line(a: P3, b: P3) -> NurbsCurve {
        crate::geom::polyline(&[a, b])
    }

    /// The made Bezier's poles, the newest object.
    fn poles(a: &App) -> Vec<P3> {
        let Some(Geometry::Curve(c)) = a.scene.doc.objects.last().map(|o| &o.geometry) else {
            panic!("no curve: {}", last(a))
        };
        assert_eq!(c.cvs.len() / 4, c.order, "one span");
        c.cvs.chunks_exact(4).map(|h| [h[0], h[1], h[2]]).collect()
    }

    /// The unit tangent and the curvature vector at the start of a Bezier.
    fn start_of(p: &[P3]) -> [P3; 2] {
        let n = (p.len() - 1) as f64;
        let d = [0, 1, 2].map(|k| n * (p[1][k] - p[0][k]));
        let dd = [0, 1, 2].map(|k| n * (n - 1.0) * (p[2][k] - 2.0 * p[1][k] + p[0][k]));
        let l2 = super::dot(d, d);
        let along = super::dot(dd, d) / l2;
        [
            super::unit(d).unwrap(),
            [0, 1, 2].map(|k| (dd[k] - along * d[k]) / l2),
        ]
    }

    /// The straight border of a cylinder is left around the circle with the curvature 1/r,
    /// and the round one along the axis with none; both square to the edge.
    #[test]
    fn blend_from_a_surface_edge_follows_the_surface() {
        let mut a = app();
        show(&mut a, quarter());
        show(
            &mut a,
            Geometry::Curve(line([6., -6., 2.5], [9., -6., 2.5])),
        );
        let n = a.scene.doc.objects.len();
        typed(&mut a, "BlendCrv\nEdges\n2,0,2.5\nEdges\n6,-6,2.5\n");
        assert!(
            last(&a).starts_with("BlendCrv: degree-5 blend -> "),
            "{}",
            last(&a)
        );
        let p = poles(&a);
        near(p[0], [2., 0., 2.5]);
        near(p[5], [6., -6., 2.5]);
        let [tangent, curvature] = start_of(&p);
        near(tangent, [0., -1., 0.]);
        near(curvature, [-0.5, 0., 0.]);
        // It arrives on the line in the line's direction.
        near([p[4][1], p[3][1], p[4][2]], [-6., -6., 2.5]);
        assert!(p[4][0] < 6.0);
        // Nothing but the blend is new, and one Undo takes it away.
        assert_eq!(a.scene.doc.objects.len(), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), n);
        // From the round border at the top, to a point.
        let q = 2.0 * H;
        typed(
            &mut a,
            &format!("BlendCrv\nEdges\n{q},{q},5\nPoint\n4,4,9\n"),
        );
        assert!(
            last(&a).starts_with("BlendCrv: degree-3 point blend -> "),
            "{}",
            last(&a)
        );
        let p = poles(&a);
        near(p[0], [q, q, 5.]);
        near(p[3], [4., 4., 9.]);
        let [tangent, curvature] = start_of(&p);
        near(tangent, [0., 0., 1.]);
        near(curvature, [0.; 3]);
    }

    /// Two edges; the second is arrived at from outside. Trim and Flip.
    #[test]
    fn blend_between_two_surface_edges() {
        let mut a = app();
        let one = |f: Face| Geometry::Brep {
            faces: vec![f],
            edges: Vec::new(),
        };
        show(&mut a, one(flat([0., 4.], [0., 4.], 0.)));
        show(&mut a, one(flat([8., 12.], [0., 4.], 3.)));
        typed(&mut a, "BlendCrv\nEdges\nTrim=Yes\n4,1,0\n8,3,3\n");
        assert!(
            last(&a).ends_with("; Trim changes no surface edge and no part of a curve"),
            "{}",
            last(&a)
        );
        let p = poles(&a);
        near(p[0], [4., 1., 0.]);
        near(p[5], [8., 3., 3.]);
        assert!(p[1][0] > 4.0 && p[4][0] < 8.0, "{p:?}");
        near([p[1][1], p[1][2], 0.], [1., 0., 0.]);
        near([p[4][1], p[4][2], 0.], [3., 3., 0.]);
        typed(
            &mut a,
            "BlendCrv\nEdges\nFlip1=Yes\nTrim=No\n4,1,0\n8,3,3\n",
        );
        let p = poles(&a);
        assert!(p[1][0] < 4.0 && p[4][0] < 8.0, "{p:?}");
    }

    /// The border a trim cuts counts, not the surface's own, and a hole's edge runs inward.
    #[test]
    fn blend_from_a_trimmed_edge_leaves_the_material() {
        let ring = |p: &[[f64; 2]]| -> Vec<NurbsCurve> {
            (0..p.len())
                .map(|k| (p[k], p[(k + 1) % p.len()]))
                .map(|(a, b)| line([a[0], a[1], 0.], [b[0], b[1], 0.]))
                .collect()
        };
        let mut f = flat([0., 1.], [0., 1.], 0.);
        let outer = ring(&[[0., 0.], [0.9, 0.], [0.9, 1.], [0., 1.]]);
        let hole = ring(&[[0.3, 0.3], [0.3, 0.7], [0.7, 0.7], [0.7, 0.3]]);
        let edges = outer.iter().chain(&hole).cloned().collect();
        f.uv_loops = vec![outer, hole];
        let mut a = app();
        display(
            &mut a,
            Geometry::Brep {
                faces: vec![f],
                edges,
            },
        );
        for (pick, out) in [("0.9,0.5,0", [1., 0., 0.]), ("0.7,0.5,0", [-1., 0., 0.])] {
            typed(
                &mut a,
                &format!("BlendCrv\nEdges\n{pick}\nPoint\n0.8,0.5,4\n"),
            );
            near(start_of(&poles(&a))[0], out);
        }
    }

    /// What has no one way out is refused by name and changes nothing.
    #[test]
    fn blend_edges_refuse_by_name() {
        let mut a = app();
        let (l, r) = (flat([0., 4.], [0., 4.], 0.), flat([4., 8.], [0., 4.], 0.));
        let rim = [[0., 0., 0.], [8., 0., 0.], [8., 4., 0.], [0., 4., 0.]];
        let mut edges: Vec<_> = (0..4).map(|k| line(rim[k], rim[(k + 1) % 4])).collect();
        edges.push(line([4., 0., 0.], [4., 4., 0.]));
        display(
            &mut a,
            Geometry::Brep {
                faces: vec![l, r],
                edges,
            },
        );
        display(&mut a, Geometry::Curve(line([0., 9., 0.], [4., 9., 0.])));
        // A whole cylinder: its straight borders are one seam.
        let ring = [
            [1., 0.],
            [1., 1.],
            [0., 1.],
            [-1., 1.],
            [-1., 0.],
            [-1., -1.],
            [0., -1.],
            [1., -1.],
            [1., 0.],
        ];
        let rows: Vec<[f64; 4]> = ring
            .iter()
            .enumerate()
            .flat_map(|(k, p)| {
                let w = if k % 2 == 1 { H } else { 1.0 };
                [0.0, 3.0].map(|z| [20.0 + p[0], p[1], z, w])
            })
            .collect();
        let around = vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.];
        display(
            &mut a,
            Geometry::Brep {
                faces: vec![face([3, 2], [around, vec![0., 1.]], &rows)],
                edges: Vec::new(),
            },
        );
        let n = a.scene.doc.objects.len();
        for (keys, why) in [
            ("Edges\n4,2,0\nEdges\n0,9,0", "two faces share that edge"),
            ("Edges\n21,0,1\nEdges\n0,9,0", "a seam"),
            ("Edges\n0,40,0\nEdges\n0,9,0", "not on a surface edge"),
            (
                "Continuity1=G3\nEdges\n0,2,0\nEdges\n0,9,0",
                "G3 at a surface edge is not implemented yet",
            ),
            (
                "Continuity1=Tangency\nJoin=Yes\nEdges\n0,2,0\nEdges\n0,9,0",
                "a surface edge is none",
            ),
        ] {
            typed(&mut a, &format!("BlendCrv\n{keys}\n"));
            assert!(last(&a).contains(why), "{why}: {}", last(&a));
            assert_eq!(a.scene.doc.objects.len(), n, "{why}");
        }
    }

    /// The blend goes on from the part's end, away from its start, and the curve stays.
    #[test]
    fn blend_from_a_part_of_a_curve() {
        let mut a = app();
        show(&mut a, Geometry::Curve(line([0., 0., 0.], [10., 0., 0.])));
        show(&mut a, Geometry::Curve(line([6., 6., 0.], [9., 6., 0.])));
        let n = a.scene.doc.objects.len();
        for (from, to, sign) in [("2", "5", 1.0), ("5", "2", -1.0)] {
            typed(
                &mut a,
                &format!("BlendCrv\nSubCrv\n3,0,0\n{from},0,0\n{to},0,0\n6,6,0\n"),
            );
            let p = poles(&a);
            near(p[0], [to.parse().unwrap(), 0., 0.]);
            near(start_of(&p)[0], [sign, 0., 0.]);
            near(p[5], [6., 6., 0.]);
            typed(&mut a, "Undo\n");
            assert_eq!(a.scene.doc.objects.len(), n);
        }
        // As the second pick: the blend arrives at the part's end, against its way out.
        typed(&mut a, "BlendCrv\n6,6,0\nSubCrv\n3,0,0\n2,0,0\n5,0,0\n");
        let p = poles(&a);
        near(p[5], [5., 0., 0.]);
        assert!(p[4][0] > 5.0, "{p:?}");
        typed(&mut a, "Undo\n");
        // A part with no length.
        typed(&mut a, "BlendCrv\nSubCrv\n3,0,0\n2,0,0\n2,0,0\n6,6,0\n");
        assert!(last(&a).contains("the part has no length"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), n);
    }

    /// Join takes the exact part: the whole curve stays, the other one goes in.
    #[test]
    fn blend_joins_the_part_and_keeps_its_curve() {
        let mut a = app();
        a.ensure_authority().unwrap();
        for c in [
            line([0., 0., 0.], [10., 0., 0.]),
            line([6., 6., 0.], [9., 6., 0.]),
        ] {
            a.history.add(&mut a.scene.doc, Geometry::Curve(c)).unwrap();
        }
        a.scene.rebuild();
        typed(
            &mut a,
            "BlendCrv\nJoin=Yes\nSubCrv\n3,0,0\n2,0,0\n5,0,0\n6,6,0\n",
        );
        assert!(
            last(&a).starts_with("BlendCrv: degree-5 blend, joined -> "),
            "{}",
            last(&a)
        );
        let ends: Vec<[P3; 2]> = (a.scene.doc.objects.iter())
            .filter_map(|o| match &o.geometry {
                Geometry::Curve(c) => {
                    let p = |h: &[f64]| [h[0] / h[3], h[1] / h[3], h[2] / h[3]];
                    Some([p(&c.cvs[..4]), p(&c.cvs[c.cvs.len() - 4..])])
                }
                _ => None,
            })
            .collect();
        assert_eq!(ends.len(), 2, "{ends:?}");
        assert_eq!(ends[0], [[0., 0., 0.], [10., 0., 0.]]);
        assert!(
            ends[1].contains(&[2., 0., 0.]) && ends[1].contains(&[9., 6., 0.]),
            "{ends:?}"
        );
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "one Undo step");
    }

    /// ShowCurvature turns the graph of the blend on, which is no Undo step of its own.
    #[test]
    fn blend_show_curvature_turns_the_graph_on() {
        let mut a = app();
        a.ensure_authority().unwrap();
        for c in [
            line([0., 0., 0.], [3., 0., 0.]),
            line([6., 6., 0.], [9., 6., 0.]),
        ] {
            a.history.add(&mut a.scene.doc, Geometry::Curve(c)).unwrap();
        }
        a.scene.rebuild();
        typed(&mut a, "BlendCrv\n3,0,0\n6,6,0\n");
        assert!(!last(&a).contains("curvature graph"), "{}", last(&a));
        assert!(a.curv_graph.ids.is_empty());
        typed(&mut a, "Undo\n");
        typed(&mut a, "BlendCrv\nShowCurvature\n3,0,0\n6,6,0\n");
        assert!(
            last(&a).ends_with("; its curvature graph is on (CurvatureGraphOff turns it off)"),
            "{}",
            last(&a)
        );
        assert_eq!(a.curv_graph.ids.len(), 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2, "one Undo step");
    }

    /// Clicks: near an edge on screen the pick is on the edge, and it lights up before.
    #[test]
    fn a_click_takes_the_surface_edge() {
        let mut a = app();
        display(
            &mut a,
            Geometry::Brep {
                faces: vec![flat([0., 4.], [0., 4.], 0.)],
                edges: vec![
                    line([0., 0., 0.], [4., 0., 0.]),
                    line([4., 0., 0.], [4., 4., 0.]),
                    line([4., 4., 0.], [0., 4., 0.]),
                    line([0., 4., 0.], [0., 0., 0.]),
                ],
            },
        );
        typed(&mut a, "BlendCrv\nEdges\n");
        let (x, y) = crate::snap::project(a.scene.camera(), [4., 1.3, 0.]).unwrap();
        assert!(a.objc_wants_edge());
        a.click(x, y + 2.0);
        typed(&mut a, "Point\n8,1,3\n");
        let p = poles(&a);
        assert!(
            (p[0][0] - 4.0).abs() < 1e-9 && p[0][2].abs() < 1e-9,
            "{p:?}"
        );
        assert!((p[0][1] - 1.3).abs() < 0.2, "{p:?}");
        near(start_of(&p)[0], [1., 0., 0.]);
    }

    /// An exact plane made here, in the kernel's own form.
    #[cfg(feature = "exact")]
    #[test]
    fn blend_from_an_edge_of_an_exact_surface() {
        let mut a = app();
        a.ensure_authority().unwrap();
        let corners = [[0., 0., 0.], [4., 0., 0.], [4., 3., 0.], [0., 3., 0.]];
        let ids: Vec<String> = corners
            .into_iter()
            .map(|p| a.history.add(&mut a.scene.doc, Geometry::Point(p)).unwrap())
            .collect();
        typed(&mut a, &format!("PlaneThroughPt\n{}\n\n", ids.join("\n")));
        assert!(
            matches!(
                a.scene.doc.objects.last().unwrap().geometry,
                Geometry::Solid(_)
            ),
            "{}",
            last(&a)
        );
        typed(&mut a, "BlendCrv\nEdges\n4,1,0\nPoint\n8,1,3\n");
        let p = poles(&a);
        near(p[0], [4., 1., 0.]);
        near(start_of(&p)[0], [1., 0., 0.]);
        // A solid's edge has two faces.
        typed(&mut a, "Undo\nUndo\nBox\n0,0,0\n4,3,0\n2\n");
        let n = a.scene.doc.objects.len();
        typed(&mut a, "BlendCrv\nEdges\n4,1,0\nPoint\n8,1,3\n");
        assert!(last(&a).contains("is not implemented yet"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), n);
    }
}
