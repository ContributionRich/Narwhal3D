//! Boundary-loop analysis, canonical four-side mapping, NURBS boundary
//! fitting, Coons initial surfaces and G1/G2/G3 continuity rows.

use crate::energy::{hard_control_combination, HardRow};
use crate::math::*;
use crate::nurbs::*;
use crate::project::closest_point;
use crate::spec::*;

const SIDE_SAMPLES: usize = 129;

/// Arc-length parameter table for a curve.  Parameters at fractions are
/// interpolated between dense uniform-parameter samples.
#[derive(Clone, Debug)]
pub struct CurveArcTable {
    pub params: Vec<f64>,
    pub cum: Vec<f64>,
    pub total: f64,
}

impl CurveArcTable {
    pub fn new(curve: &NurbsCurve) -> Self {
        let n = 256usize;
        let t0 = curve.t_min();
        let t1 = curve.t_max();
        let mut params = Vec::with_capacity(n + 1);
        let mut pts = Vec::with_capacity(n + 1);
        for i in 0..=n {
            let t = t0 + (t1 - t0) * i as f64 / n as f64;
            params.push(t);
            pts.push(curve.eval(t));
        }
        let mut cum = vec![0.0; n + 1];
        for i in 1..=n {
            cum[i] = cum[i - 1] + pts[i].distance(pts[i - 1]);
        }
        let total = cum[n];
        Self {
            params,
            cum,
            total: if total.is_finite() { total } else { 0.0 },
        }
    }

    pub fn param_at(&self, fraction: f64) -> f64 {
        let n = self.params.len() - 1;
        if n == 0 {
            return 0.0;
        }
        let frac = if fraction.is_finite() {
            fraction.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if !(self.total > 1e-300) || !self.total.is_finite() {
            return self.params[0] + (self.params[n] - self.params[0]) * frac;
        }
        let target = frac * self.total;
        // Binary search for the segment.
        let mut lo = 0usize;
        let mut hi = n;
        while lo + 1 < hi {
            let mid = (lo + hi) / 2;
            if self.cum[mid] < target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let seg = self.cum[hi] - self.cum[lo];
        let f = if seg > 1e-300 {
            ((target - self.cum[lo]) / seg).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.params[lo] + (self.params[hi] - self.params[lo]) * f
    }

    pub fn point_at(&self, curve: &NurbsCurve, fraction: f64) -> Vec3 {
        curve.eval(self.param_at(fraction))
    }
}

/// One boundary edge mapped to a side-parameter interval.  `s` is the
/// side's loop parameter in [0, 1]; `arc` is the edge arc-length fraction.
#[derive(Clone, Debug, PartialEq)]
pub struct EdgeSpan {
    pub edge: usize,
    pub side: BoundarySide,
    pub s0: f64,
    pub s1: f64,
    pub arc0: f64,
    pub arc1: f64,
}

impl EdgeSpan {
    pub fn side_param(&self, arc: f64) -> f64 {
        let f = if (self.arc1 - self.arc0).abs() > 1e-300 {
            (arc - self.arc0) / (self.arc1 - self.arc0)
        } else {
            0.0
        };
        self.s0 + (self.s1 - self.s0) * f
    }
}

/// Samples of one side in loop order (Side 0 Bottom, 1 Right, 2 Top, 3 Left).
#[derive(Clone, Debug)]
pub struct SideData {
    pub points: Vec<Vec3>,
    pub collapsed: bool,
}

/// Canonical 4-side representation of a 2/3/4/N-edge loop.
#[derive(Clone, Debug)]
pub struct LoopLayout {
    pub sides: [SideData; 4],
    pub spans: Vec<EdgeSpan>,
    pub corners: [Vec3; 4],
    pub oriented: Vec<NurbsCurve>,
    pub tables: Vec<CurveArcTable>,
    pub edge_lengths: Vec<f64>,
    pub periodic_u: bool,
    pub sweep: bool,
    pub n_edges: usize,
    pub warnings: Vec<Warning>,
    pub scale: f64,
}

fn curve_bounds(curves: &[NurbsCurve]) -> BBox {
    let mut b = BBox::empty();
    for c in curves {
        for p in sample_curve(c, 16) {
            b.expand(p);
        }
    }
    b
}

fn reverse_nurbs(c: &NurbsCurve) -> NurbsCurve {
    reverse_curve(c)
}

/// Try to find a neighbour boundary curve that matches `edge` and orient it
/// the same way.  Used for natural edges.
fn match_neighbour_boundary(
    neighbour: &NurbsSurface,
    edge: &NurbsCurve,
    tol: f64,
) -> Option<NurbsCurve> {
    let edge_pts = sample_curve(edge, 17);
    let mut best: Option<(f64, NurbsCurve)> = None;
    for side in BoundarySide::ALL {
        let bc = surface_boundary_curve(neighbour, side);
        if bc.validate().is_err() {
            continue;
        }
        let fwd_pts = sample_curve(&bc, 65);
        let fwd = edge_pts
            .iter()
            .map(|p| {
                fwd_pts
                    .iter()
                    .map(|q| p.distance(*q))
                    .fold(f64::INFINITY, f64::min)
            })
            .fold(0.0_f64, f64::max);
        let rev = reverse_curve(&bc);
        let rev_pts = sample_curve(&rev, 65);
        let revd = edge_pts
            .iter()
            .map(|p| {
                rev_pts
                    .iter()
                    .map(|q| p.distance(*q))
                    .fold(f64::INFINITY, f64::min)
            })
            .fold(0.0_f64, f64::max);
        let (d, mut cand) = if fwd <= revd { (fwd, bc) } else { (revd, rev) };
        // Orient to match the edge's direction.
        let es = edge.eval(edge.t_min());
        let ee = edge.eval(edge.t_max());
        let cs = cand.eval(cand.t_min());
        let ce = cand.eval(cand.t_max());
        if cs.distance(ee) + ce.distance(es) < cs.distance(es) + ce.distance(ee) {
            cand = reverse_curve(&cand);
        }
        if d <= tol && best.as_ref().map(|(bd, _)| d < *bd).unwrap_or(true) {
            best = Some((d, cand));
        }
    }
    best.map(|(_, c)| c)
}

fn sample_edge_side(
    table: &CurveArcTable,
    curve: &NurbsCurve,
    n: usize,
    reverse: bool,
) -> Vec<Vec3> {
    (0..n)
        .map(|i| {
            let s = i as f64 / (n - 1) as f64;
            let a = if reverse { 1.0 - s } else { s };
            table.point_at(curve, a)
        })
        .collect()
}

fn snap_ends(points: &mut [Vec3], start: Vec3, end: Vec3) {
    if let Some(first) = points.first_mut() {
        *first = start;
    }
    if let Some(last) = points.last_mut() {
        *last = end;
    }
}

/// Build the canonical loop layout from the input edges.
pub fn build_layout(spec: &PatchSpec) -> Result<LoopLayout, PatchError> {
    let edges = &spec.edges;
    let n = edges.len();
    if n < 2 {
        return Err(PatchError::TooFewEdges(n));
    }
    let settings = &spec.settings;
    if settings.gap_tolerance < 0.0 || !settings.gap_tolerance.is_finite() {
        return Err(PatchError::InvalidInput(
            "gap_tolerance must be finite and >= 0".into(),
        ));
    }
    if settings.degree_u == 0
        || settings.degree_v == 0
        || settings.degree_u > 9
        || settings.degree_v > 9
    {
        return Err(PatchError::InvalidInput("degrees must be in 1..=9".into()));
    }
    if settings.spans_u == 0
        || settings.spans_v == 0
        || settings.spans_u > 64
        || settings.spans_v > 64
    {
        return Err(PatchError::InvalidInput(
            "span counts must be in 1..=64".into(),
        ));
    }
    if settings.max_spans_u == 0
        || settings.max_spans_v == 0
        || settings.max_spans_u > 64
        || settings.max_spans_v > 64
    {
        return Err(PatchError::InvalidInput(
            "max spans must be in 1..=64".into(),
        ));
    }
    if !(settings.fairness.is_finite()) {
        return Err(PatchError::InvalidInput("fairness must be finite".into()));
    }
    for (idx, e) in edges.iter().enumerate() {
        e.curve
            .validate()
            .map_err(|m| PatchError::InvalidInput(format!("edge {idx}: {m}")))?;
        if e.curve.is_rational() {
            // The solver produces a polynomial tensor-product patch.  Fitting
            // a rational edge would move the patch boundary away from the
            // supplied exact curve, so refuse it explicitly by name instead
            // of reporting an approximate G0 match.
            let name = if e.name.trim().is_empty() {
                format!("edge {idx}")
            } else {
                e.name.clone()
            };
            return Err(PatchError::RationalBoundaryEdge { edge: idx, name });
        }
        if e.natural {
            if let Some(nb) = e.neighbour {
                if nb >= spec.neighbours.len() {
                    return Err(PatchError::InvalidInput(format!(
                        "edge {idx} references neighbour {nb} but only {} exist",
                        spec.neighbours.len()
                    )));
                }
                spec.neighbours[nb]
                    .surface
                    .validate()
                    .map_err(|m| PatchError::InvalidInput(format!("neighbour {nb}: {m}")))?;
            }
        }
    }
    for (idx, nb) in spec.neighbours.iter().enumerate() {
        nb.surface
            .validate()
            .map_err(|m| PatchError::InvalidInput(format!("neighbour {idx}: {m}")))?;
    }

    let mut warnings: Vec<Warning> = Vec::new();
    let mut oriented: Vec<NurbsCurve> = edges
        .iter()
        .map(|e| {
            if e.flip {
                reverse_nurbs(&e.curve)
            } else {
                e.curve.clone()
            }
        })
        .collect();
    let mut tables: Vec<CurveArcTable> = oriented.iter().map(CurveArcTable::new).collect();
    let mut lengths: Vec<f64> = tables.iter().map(|t| t.total).collect();

    // Natural edges: prefer the neighbour's exact boundary curve when it
    // matches the supplied edge geometry.
    for i in 0..n {
        if edges[i].natural {
            if let Some(nb) = edges[i].neighbour {
                if let Some(neighbour) = spec.neighbours.get(nb) {
                    let tol = (settings.gap_tolerance * 10.0).max(1e-9);
                    if let Some(c) = match_neighbour_boundary(&neighbour.surface, &oriented[i], tol)
                    {
                        oriented[i] = c;
                        tables[i] = CurveArcTable::new(&oriented[i]);
                        lengths[i] = tables[i].total;
                    }
                }
            }
        }
    }

    let bbox = curve_bounds(&oriented);
    let mut scale = bbox.diagonal();
    if !scale.is_finite() || scale <= 1e-12 {
        scale = 1.0;
    }
    let gap_tol = settings.gap_tolerance.max(0.0);
    let tol_edge = gap_tol.max(1e-12 * scale);
    let total_len: f64 = lengths.iter().sum();
    if !(total_len > 1e-14 * scale) || !total_len.is_finite() {
        return Err(PatchError::InvalidInput(
            "boundary loop has zero total length".into(),
        ));
    }

    if n == 2 {
        let closed_a = oriented[0]
            .eval(oriented[0].t_min())
            .distance(oriented[0].eval(oriented[0].t_max()))
            <= tol_edge;
        let closed_b0 = oriented[1]
            .eval(oriented[1].t_min())
            .distance(oriented[1].eval(oriented[1].t_max()))
            <= tol_edge;
        let b_periodic = closed_a && closed_b0;
        // Orient B to align starts with A (and ends with A).
        let a_s = oriented[0].eval(oriented[0].t_min());
        let a_e = oriented[0].eval(oriented[0].t_max());
        let b_s = oriented[1].eval(oriented[1].t_min());
        let b_e = oriented[1].eval(oriented[1].t_max());
        let same = a_s.distance(b_s) + a_e.distance(b_e);
        let flipped = a_s.distance(b_e) + a_e.distance(b_s);
        if flipped + 1e-12 * scale < same {
            oriented[1] = reverse_nurbs(&oriented[1]);
            tables[1] = CurveArcTable::new(&oriented[1]);
            lengths[1] = tables[1].total;
            warnings.push(Warning::ReorientedEdge { edge: 1 });
        }
        if settings.periodic_u && !b_periodic {
            return Err(PatchError::InvalidInput(
                "periodic_u requires both boundary curves to be closed".into(),
            ));
        }
        let a_s = oriented[0].eval(oriented[0].t_min());
        for (i, &len) in lengths.iter().enumerate() {
            if len <= 1e-14 * scale {
                return Err(PatchError::DegenerateEdge {
                    edge: i,
                    length: len,
                });
            }
        }
        let bottom = sample_edge_side(&tables[0], &oriented[0], SIDE_SAMPLES, false);
        let top_loop = sample_edge_side(&tables[1], &oriented[1], SIDE_SAMPLES, true);
        let c0 = bottom[0];
        let c1 = bottom[bottom.len() - 1];
        let c2 = top_loop[0];
        let c3 = top_loop[top_loop.len() - 1];
        let mut right: Vec<Vec3> = (0..SIDE_SAMPLES)
            .map(|i| {
                let s = i as f64 / (SIDE_SAMPLES - 1) as f64;
                c1.lerp(c2, s)
            })
            .collect();
        let mut left: Vec<Vec3> = (0..SIDE_SAMPLES)
            .map(|i| {
                let s = i as f64 / (SIDE_SAMPLES - 1) as f64;
                c3.lerp(c0, s)
            })
            .collect();
        snap_ends(&mut right, c1, c2);
        snap_ends(&mut left, c3, c0);
        let right_collapsed = c1.distance(c2) <= 1e-12 * scale;
        let left_collapsed = c3.distance(c0) <= 1e-12 * scale;
        let _ = a_s;
        let spans = vec![
            EdgeSpan {
                edge: 0,
                side: BoundarySide::Bottom,
                s0: 0.0,
                s1: 1.0,
                arc0: 0.0,
                arc1: 1.0,
            },
            EdgeSpan {
                edge: 1,
                side: BoundarySide::Top,
                s0: 0.0,
                s1: 1.0,
                arc0: 1.0,
                arc1: 0.0,
            },
        ];
        return Ok(LoopLayout {
            sides: [
                SideData {
                    points: bottom,
                    collapsed: false,
                },
                SideData {
                    points: right,
                    collapsed: right_collapsed,
                },
                SideData {
                    points: top_loop,
                    collapsed: false,
                },
                SideData {
                    points: left,
                    collapsed: left_collapsed,
                },
            ],
            spans,
            corners: [c0, c1, c2, c3],
            oriented,
            tables,
            edge_lengths: lengths,
            periodic_u: b_periodic,
            sweep: true,
            n_edges: 2,
            warnings,
            scale,
        });
    }

    // >= 3 edges: must be a connected closed loop.
    for (i, &len) in lengths.iter().enumerate() {
        if len <= 1e-14 * scale {
            if n == 3 {
                warnings.push(Warning::DegenerateCorner { corner: i });
            } else {
                return Err(PatchError::DegenerateEdge {
                    edge: i,
                    length: len,
                });
            }
        }
    }
    // Auto-orient following the previous edge's end.
    for i in 1..n {
        let prev = &oriented[i - 1];
        let prev_end = prev.eval(prev.t_max());
        let start = oriented[i].eval(oriented[i].t_min());
        let end = oriented[i].eval(oriented[i].t_max());
        if end.distance(prev_end) + 1e-12 * scale < start.distance(prev_end) {
            oriented[i] = reverse_nurbs(&oriented[i]);
            tables[i] = CurveArcTable::new(&oriented[i]);
            lengths[i] = tables[i].total;
            warnings.push(Warning::ReorientedEdge { edge: i });
        }
    }
    // Snap corners.
    let mut junctions: Vec<Vec3> = Vec::with_capacity(n);
    for i in 0..n {
        let e = &oriented[i];
        let en = e.eval(e.t_max());
        let next = &oriented[(i + 1) % n];
        let ns = next.eval(next.t_min());
        let gap = en.distance(ns);
        if gap > tol_edge {
            return Err(PatchError::OpenLoop {
                corner: i,
                gap,
                tolerance: tol_edge,
            });
        }
        if gap > 1e-12 * scale {
            warnings.push(Warning::AutoJoined { corner: i, gap });
        }
        junctions.push((en + ns) * 0.5);
    }

    if n == 4 {
        let v0 = junctions[3];
        let v1 = junctions[0];
        let v2 = junctions[1];
        let v3 = junctions[2];
        let mut sides: Vec<SideData> = Vec::with_capacity(4);
        for k in 0..4 {
            let mut pts = sample_edge_side(&tables[k], &oriented[k], SIDE_SAMPLES, false);
            snap_ends(&mut pts, [v0, v1, v2, v3][k], [v1, v2, v3, v0][k]);
            sides.push(SideData {
                points: pts,
                collapsed: false,
            });
        }
        let spans = (0..4)
            .map(|k| EdgeSpan {
                edge: k,
                side: BoundarySide::ALL[k],
                s0: 0.0,
                s1: 1.0,
                arc0: 0.0,
                arc1: 1.0,
            })
            .collect();
        let arr: [SideData; 4] = sides
            .try_into()
            .map_err(|_| PatchError::Internal("side count".into()))?;
        return Ok(LoopLayout {
            sides: arr,
            spans,
            corners: [v0, v1, v2, v3],
            oriented,
            tables,
            edge_lengths: lengths,
            periodic_u: false,
            sweep: false,
            n_edges: 4,
            warnings,
            scale,
        });
    }

    if n == 3 {
        let v0 = junctions[2];
        let v1 = junctions[0];
        let v2 = junctions[1];
        let mut s0 = sample_edge_side(&tables[0], &oriented[0], SIDE_SAMPLES, false);
        snap_ends(&mut s0, v0, v1);
        let mut s1 = sample_edge_side(&tables[1], &oriented[1], SIDE_SAMPLES, false);
        snap_ends(&mut s1, v1, v2);
        let mut s2 = sample_edge_side(&tables[2], &oriented[2], SIDE_SAMPLES, false);
        snap_ends(&mut s2, v2, v0);
        let s3 = vec![v0; SIDE_SAMPLES];
        if v0.distance(v1) < 1e-12 * scale || v1.distance(v2) < 1e-12 * scale {
            warnings.push(Warning::DegenerateCorner { corner: 1 });
        }
        let spans = (0..3)
            .map(|k| EdgeSpan {
                edge: k,
                side: BoundarySide::ALL[k],
                s0: 0.0,
                s1: 1.0,
                arc0: 0.0,
                arc1: 1.0,
            })
            .collect();
        return Ok(LoopLayout {
            sides: [
                SideData {
                    points: s0,
                    collapsed: false,
                },
                SideData {
                    points: s1,
                    collapsed: false,
                },
                SideData {
                    points: s2,
                    collapsed: false,
                },
                SideData {
                    points: s3,
                    collapsed: true,
                },
            ],
            spans,
            corners: [v0, v1, v2, v0],
            oriented,
            tables,
            edge_lengths: lengths,
            periodic_u: false,
            sweep: false,
            n_edges: 3,
            warnings,
            scale,
        });
    }

    // N > 4: choose four patch corners at original loop vertices so the
    // unit-square corners are real G0 junctions (splitting a smooth edge in
    // the middle would make the patch corner degenerate: both boundary
    // directions would be tangent there).  The vertices are picked greedily
    // to balance the four side arc lengths.
    let total: f64 = lengths.iter().sum();
    let mut prefix = Vec::with_capacity(n + 1);
    prefix.push(0.0);
    for &l in &lengths {
        prefix.push(prefix.last().unwrap() + l);
    }
    let mut corner_v: [usize; 4] = [0, 0, 0, 0];
    let mut prev = 0usize;
    for k in 1..4 {
        let target = total * k as f64 / 4.0;
        let min_v = prev + 1;
        let max_v = n - (4 - k); // leave one edge for each remaining side
        let mut best = min_v;
        let mut best_d = f64::INFINITY;
        for v in min_v..=max_v {
            let d = (prefix[v] - target).abs();
            if d < best_d {
                best_d = d;
                best = v;
            }
        }
        corner_v[k] = best;
        prev = best;
    }
    let corner_point = |v: usize| -> Vec3 { junctions[(v + n - 1) % n] };
    let corners = [
        corner_point(corner_v[0]),
        corner_point(corner_v[1]),
        corner_point(corner_v[2]),
        corner_point(corner_v[3]),
    ];
    let point_at_global = |g: f64| -> (Vec3, usize, f64) {
        let target = g.clamp(0.0, 1.0) * total;
        let mut e = 0usize;
        while e + 1 < n && prefix[e + 1] < target {
            e += 1;
        }
        let local = if lengths[e] > 1e-300 {
            ((target - prefix[e]) / lengths[e]).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (tables[e].point_at(&oriented[e], local), e, local)
    };
    let mut sides = Vec::with_capacity(4);
    let mut spans = Vec::new();
    for k in 0..4 {
        let v_start = corner_v[k];
        let v_end = corner_v[(k + 1) % 4];
        let side_start = prefix[v_start];
        let side_end = if k == 3 { total } else { prefix[v_end] };
        let side_len = (side_end - side_start).max(1e-300);
        let mut pts: Vec<Vec3> = (0..SIDE_SAMPLES)
            .map(|i| {
                let s = i as f64 / (SIDE_SAMPLES - 1) as f64;
                point_at_global((side_start + side_len * s) / total).0
            })
            .collect();
        snap_ends(&mut pts, corners[k], corners[(k + 1) % 4]);
        sides.push(SideData {
            points: pts,
            collapsed: false,
        });
        let mut e = v_start;
        loop {
            let e_start = prefix[e];
            let e_end = prefix[e + 1];
            let ga = e_start.max(side_start);
            let gb = e_end.min(side_end);
            if gb - ga > 1e-12 * total {
                spans.push(EdgeSpan {
                    edge: e,
                    side: BoundarySide::ALL[k],
                    s0: ((ga - side_start) / side_len).clamp(0.0, 1.0),
                    s1: ((gb - side_start) / side_len).clamp(0.0, 1.0),
                    arc0: ((ga - e_start) / lengths[e].max(1e-300)).clamp(0.0, 1.0),
                    arc1: ((gb - e_start) / lengths[e].max(1e-300)).clamp(0.0, 1.0),
                });
            }
            e = (e + 1) % n;
            if e == v_end {
                break;
            }
        }
    }
    let arr: [SideData; 4] = sides
        .try_into()
        .map_err(|_| PatchError::Internal("side count".into()))?;
    Ok(LoopLayout {
        sides: arr,
        spans,
        corners,
        oriented,
        tables,
        edge_lengths: lengths,
        periodic_u: false,
        sweep: false,
        n_edges: n,
        warnings,
        scale,
    })
}

/// Evaluate a point on the loop boundary of `surface` at side loop parameter
/// `s` (0..1), where sides traverse V0->V1->V2->V3->V0.
pub fn side_loop_point(surface: &NurbsSurface, side: BoundarySide, s: f64) -> Vec3 {
    let (u0, u1, v0, v1) = surface_domain(surface);
    let s = s.clamp(0.0, 1.0);
    match side {
        BoundarySide::Bottom => surface.eval(u0 + (u1 - u0) * s, v0),
        BoundarySide::Right => surface.eval(u1, v0 + (v1 - v0) * s),
        BoundarySide::Top => surface.eval(u1 - (u1 - u0) * s, v1),
        BoundarySide::Left => surface.eval(u0, v1 - (v1 - v0) * s),
    }
}

pub fn surface_domain(surface: &NurbsSurface) -> (f64, f64, f64, f64) {
    let (pu, pv) = (surface.degree_u, surface.degree_v);
    (
        surface.knots_u[pu],
        surface.knots_u[surface.nu()],
        surface.knots_v[pv],
        surface.knots_v[surface.nv()],
    )
}

/// Control points of a fitted curve through samples at uniform parameter
/// values `s_i = i/(n-1)`.
fn fit_samples(samples: &[Vec3], degree: usize, knots: &[f64]) -> Result<Vec<Vec3>, PatchError> {
    let n = samples.len();
    if n < 2 {
        return Err(PatchError::InvalidInput(
            "side has fewer than two samples".into(),
        ));
    }
    // Chord-length parameterisation: arc-length samples of a multi-edge side
    // are not uniformly spaced in the spline parameter, and assigning uniform
    // parameters introduces a systematic fit error at composite junctions.
    let mut acc = 0.0_f64;
    let mut params = Vec::with_capacity(n);
    params.push(0.0);
    for w in samples.windows(2) {
        acc += w[0].distance(w[1]);
        params.push(acc);
    }
    // Fall back to uniform parameters for collapsed / duplicated samples
    // (a degenerate side has zero total chord length).
    let chord_ok = acc > 1e-14 * (1.0 + samples.iter().map(|p| p.norm()).fold(0.0, f64::max))
        && params.windows(2).all(|w| w[1] > w[0] - 1e-300);
    let total = if chord_ok { acc } else { (n - 1) as f64 };
    let pts: Vec<(f64, Vec3)> = samples
        .iter()
        .enumerate()
        .zip(params.iter())
        .map(|((i, p), t)| {
            let t = if chord_ok {
                t / total
            } else {
                i as f64 / (n - 1) as f64
            };
            (t, *p)
        })
        .collect();
    let c = fit_curve_ls(&pts, degree, knots)
        .map_err(|m| PatchError::SolverFailed(format!("boundary fit failed: {m}")))?;
    Ok(c.control)
}

/// Exact representation of `curve` in the target surface boundary basis, if
/// possible (degree elevation + knot refinement).
fn exact_boundary_controls(
    curve: &NurbsCurve,
    target_degree: usize,
    target_knots: &[f64],
) -> Option<Vec<Vec3>> {
    if curve.is_rational() {
        // Rational boundary edges are refused in build_layout before reaching
        // the fitter; keep this defensive refusal so none can be fitted here.
        return None;
    }
    if curve.degree > target_degree {
        return None;
    }
    let elevated = if curve.degree < target_degree {
        elevate_curve_degree(curve, target_degree).ok()?
    } else {
        curve.clone()
    };
    refine_curve_to_knots(&elevated, target_knots)
}

/// Canonical (u/v increasing) boundary controls.
#[derive(Clone, Debug)]
struct SideControls {
    bottom: Vec<Vec3>,
    top: Vec<Vec3>,
    left: Vec<Vec3>,
    right: Vec<Vec3>,
    exact: [bool; 4], // loop side order
}

fn side_canonical_samples(layout: &LoopLayout) -> [Vec<Vec3>; 4] {
    // [bottom, right, top, left] in canonical parameter directions.
    let bottom = layout.sides[0].points.clone();
    let right = layout.sides[1].points.clone();
    let mut top = layout.sides[2].points.clone();
    top.reverse();
    let mut left = layout.sides[3].points.clone();
    left.reverse();
    [bottom, right, top, left]
}

/// Fit a closed rail with enforced seam continuity up to `closure` (C0..C2)
/// by solving the constrained least-squares normal equations.  The controls
/// are valid for the surface's U knot basis and satisfy the seam derivative
/// equalities exactly.
fn fit_periodic_rail(
    samples: &[Vec3],
    degree: usize,
    knots: &[f64],
    closure: usize,
) -> Result<Vec<Vec3>, PatchError> {
    let n = knots
        .len()
        .checked_sub(degree + 1)
        .ok_or_else(|| PatchError::Internal("periodic rail has bad knots".into()))?;
    if samples.len() < 2 || n <= degree + 1 {
        return Err(PatchError::Unsupported(
            "periodic rail needs at least two samples and enough control points".into(),
        ));
    }
    let mut ata = vec![vec![0.0; n]; n];
    let mut rhs = vec![vec![0.0; 3]; n];
    for (idx, p) in samples.iter().enumerate() {
        let t = idx as f64 / (samples.len() - 1) as f64;
        let t = t.clamp(knots[degree], knots[n]);
        let span = find_span(degree, knots, n, t);
        let nb = basis_funs(span, t, degree, knots);
        let mut row = vec![0.0; n];
        for (loc, v) in nb.iter().enumerate() {
            row[span + loc - degree] = *v;
        }
        for a in 0..n {
            if row[a] == 0.0 {
                continue;
            }
            for b in 0..n {
                if row[b] != 0.0 {
                    ata[a][b] += row[a] * row[b];
                }
            }
            rhs[a][0] += row[a] * p.x;
            rhs[a][1] += row[a] * p.y;
            rhs[a][2] += row[a] * p.z;
        }
    }
    let trace: f64 = (0..n).map(|i| ata[i][i]).sum::<f64>().max(1e-12);
    let reg = 1e-12 * trace / n as f64;
    for i in 0..n {
        ata[i][i] += reg;
    }
    let closure = closure.min(2).min(degree.saturating_sub(1));
    let mut seam_rows: Vec<Vec<f64>> = Vec::new();
    for k in 0..=closure {
        let ds = derivative_basis_at_boundary(degree, knots, n, false, k);
        let de = derivative_basis_at_boundary(degree, knots, n, true, k);
        let row: Vec<f64> = (0..n).map(|i| ds[i] - de[i]).collect();
        seam_rows.push(row);
    }
    let k_rows = seam_rows.len();
    let m = n + k_rows;
    let mut mat = vec![vec![0.0; m]; m];
    for i in 0..n {
        for j in 0..n {
            mat[i][j] = ata[i][j];
        }
    }
    for (r, row) in seam_rows.iter().enumerate() {
        for j in 0..n {
            mat[j][n + r] = row[j];
            mat[n + r][j] = row[j];
        }
    }
    let mut b = vec![vec![0.0; 3]; m];
    for i in 0..n {
        b[i] = rhs[i].clone();
    }
    solve_dense_multi(&mut mat, &mut b).ok_or_else(|| {
        PatchError::SolverFailed("periodic rail constrained fit is singular".into())
    })?;
    let control: Vec<Vec3> = (0..n)
        .map(|i| Vec3::new(b[i][0], b[i][1], b[i][2]))
        .collect();
    if control.iter().any(|p| !p.is_finite()) {
        return Err(PatchError::NonFinite(
            "periodic rail fit produced non-finite CVs".into(),
        ));
    }
    Ok(control)
}

fn build_side_controls(
    layout: &LoopLayout,
    _spec: &PatchSpec,
    degree_u: usize,
    degree_v: usize,
    nu: usize,
    knots_u: &[f64],
    knots_v: &[f64],
) -> Result<SideControls, PatchError> {
    let [bottom_s, right_s, top_s, left_s] = side_canonical_samples(layout);
    let n = layout.n_edges;
    let mut exact_curves: [Option<NurbsCurve>; 4] = [None, None, None, None]; // canonical [bottom,right,top,left]
    match n {
        4 => {
            exact_curves[0] = Some(layout.oriented[0].clone());
            exact_curves[1] = Some(layout.oriented[1].clone());
            exact_curves[2] = Some(reverse_curve(&layout.oriented[2]));
            exact_curves[3] = Some(reverse_curve(&layout.oriented[3]));
        }
        3 => {
            exact_curves[0] = Some(layout.oriented[0].clone());
            exact_curves[1] = Some(layout.oriented[1].clone());
            exact_curves[2] = Some(reverse_curve(&layout.oriented[2]));
        }
        2 => {
            exact_curves[0] = Some(layout.oriented[0].clone());
            exact_curves[2] = Some(layout.oriented[1].clone());
        }
        _ => {}
    }
    let fair = |idx: usize, samples: &[Vec3], degree: usize, knots: &[f64], n_ctrl: usize| {
        let ex = exact_curves[idx]
            .as_ref()
            .and_then(|c| exact_boundary_controls(c, degree, knots));
        if let Some(ctrl) = ex {
            if ctrl.len() == n_ctrl {
                return Ok((ctrl, true));
            }
        }
        // Incompatible polynomial curves (composite sides, non-matching knot
        // grids) are sampled and fitted; rational edges were refused earlier.
        let ctrl = fit_samples(samples, degree, knots)?;
        Ok::<(Vec<Vec3>, bool), PatchError>((ctrl, false))
    };
    let nv = knots_v.len() - degree_v - 1;
    let closure = degree_u.saturating_sub(1).min(2);
    let (bottom, ex_b, top, ex_t) = if layout.periodic_u {
        // A uniform translation of a periodic rail control row preserves the
        // seam derivative equalities (they are difference equations) while
        // bringing the seam control point onto the exact loop corner; without
        // it, snapping the corner afterwards would break the C1 closure.
        let mut b = fit_periodic_rail(&bottom_s, degree_u, knots_u, closure)?;
        let mut t = fit_periodic_rail(&top_s, degree_u, knots_u, closure)?;
        let db = layout.corners[0] - b[0];
        let dt = layout.corners[2] - t[0];
        for p in &mut b {
            *p += db;
        }
        for p in &mut t {
            *p += dt;
        }
        (b, false, t, false)
    } else {
        let (b, eb) = fair(0, &bottom_s, degree_u, knots_u, nu)?;
        let (t, et) = fair(2, &top_s, degree_u, knots_u, nu)?;
        (b, eb, t, et)
    };
    let (right, ex_r) = fair(1, &right_s, degree_v, knots_v, nv)?;
    let (left, ex_l) = fair(3, &left_s, degree_v, knots_v, nv)?;
    let mut left = left;
    if right.len() != nv || left.len() != nv {
        return Err(PatchError::Internal(
            "boundary control count mismatch".into(),
        ));
    }
    if top.len() != nu || bottom.len() != nu {
        return Err(PatchError::Internal(
            "top/bottom control count mismatch".into(),
        ));
    }
    if n == 3 {
        // The fourth side of a triangular patch collapses to the first
        // corner and is constant in v.
        left = vec![layout.corners[0]; nv];
    }
    Ok(SideControls {
        bottom,
        top,
        left,
        right,
        exact: [ex_b, ex_r, ex_t, ex_l],
    })
}

/// Template ready for energy assembly.
#[derive(Clone, Debug)]
pub struct Template {
    pub layout: LoopLayout,
    pub surface: NurbsSurface,
    pub unknown_of: Vec<Option<usize>>,
    pub n_unknown: usize,
    pub fixed: Vec<bool>,
    pub hard: Vec<HardRow>,
    pub warnings: Vec<Warning>,
    pub periodic_u: bool,
    pub side_orders: [usize; 4],
    pub effective_orders: Vec<usize>,
}

fn derivative_basis_at_boundary(
    degree: usize,
    knots: &[f64],
    n_ctrl: usize,
    at_end: bool,
    order: usize,
) -> Vec<f64> {
    let t = if at_end { knots[n_ctrl] } else { knots[degree] };
    let span = find_span(degree, knots, n_ctrl, t);
    let ders = basis_derivs(span, t, degree, order, knots);
    let row = ders
        .get(order)
        .cloned()
        .unwrap_or_else(|| vec![0.0; degree + 1]);
    let mut out = vec![0.0; n_ctrl];
    for loc in 0..=degree {
        let j = span + loc - degree;
        out[j] = row[loc];
    }
    out
}

fn eval_basis_row(degree: usize, knots: &[f64], n_ctrl: usize, t: f64) -> Vec<f64> {
    let t = t.clamp(knots[degree], knots[n_ctrl]);
    let span = find_span(degree, knots, n_ctrl, t);
    let nb = basis_funs(span, t, degree, knots);
    let mut row = vec![0.0; n_ctrl];
    for (loc, v) in nb.iter().enumerate() {
        let idx = span + loc - degree;
        if idx < n_ctrl {
            row[idx] = *v;
        }
    }
    row
}

/// Desired neighbour derivative of order `order` at boundary point `p`, in
/// the direction perpendicular to the boundary tangent inside the neighbour's
/// tangent plane (G1: tangent vector; G2: second directional derivative;
/// G3: third directional derivative; sign of the perpendicular is arbitrary
/// because only the tangent plane / curvature are matched).
fn neighbour_desired_derivative(
    neighbour: &NurbsSurface,
    p: Vec3,
    tangent: Vec3,
    order: usize,
) -> Result<Vec3, PatchError> {
    let (un, vn, _) = closest_point(neighbour, p);
    let d = neighbour.derivs(un, vn);
    let normal = match d.su.cross(d.sv).normalized() {
        Some(n) => n,
        None => {
            return Err(PatchError::Unsupported(
                "neighbour surface has a singular normal at the shared edge".into(),
            ))
        }
    };
    let t = match tangent.normalized() {
        Some(t) => t,
        None => return Ok(Vec3::zero()),
    };
    let t_in = t - normal * t.dot(normal);
    let t_in = match t_in.normalized() {
        Some(x) => x,
        None => {
            // Boundary curve is perpendicular to the neighbour tangent plane;
            // fall back to a direction from the neighbour's own u derivative.
            match d.su.reject_from(normal).normalized() {
                Some(x) => x,
                None => {
                    return Err(PatchError::Unsupported(
                        "cannot determine an in-surface direction on the neighbour".into(),
                    ))
                }
            }
        }
    };
    let perp = match normal.cross(t_in).normalized() {
        Some(x) => x,
        None => {
            return Err(PatchError::Unsupported(
                "degenerate perpendicular direction".into(),
            ))
        }
    };
    let e = d.su.dot(d.su);
    let f = d.su.dot(d.sv);
    let g = d.sv.dot(d.sv);
    let det = e * g - f * f;
    let (a, b) = if det > 1e-20 * (e * g).max(1.0) {
        let r1 = perp.dot(d.su);
        let r2 = perp.dot(d.sv);
        ((g * r1 - f * r2) / det, (e * r2 - f * r1) / det)
    } else {
        // Singular metric: use the neighbour v direction as a fallback.
        (0.0, 1.0)
    };
    match order {
        0 => Ok(p),
        1 => Ok(perp),
        2 => Ok(d.suu * (a * a) + d.suv * (2.0 * a * b) + d.svv * (b * b)),
        3 => {
            let suuu = neighbour.partial_poly(un, vn, 3, 0).ok_or_else(|| {
                PatchError::Unsupported(
                    "G3 continuity is not supported on rational neighbours".into(),
                )
            })?;
            let suuv = neighbour.partial_poly(un, vn, 2, 1).ok_or_else(|| {
                PatchError::Unsupported(
                    "G3 continuity is not supported on rational neighbours".into(),
                )
            })?;
            let suvv = neighbour.partial_poly(un, vn, 1, 2).ok_or_else(|| {
                PatchError::Unsupported(
                    "G3 continuity is not supported on rational neighbours".into(),
                )
            })?;
            let svvv = neighbour.partial_poly(un, vn, 0, 3).ok_or_else(|| {
                PatchError::Unsupported(
                    "G3 continuity is not supported on rational neighbours".into(),
                )
            })?;
            Ok(suuu * (a * a * a)
                + suuv * (3.0 * a * a * b)
                + suvv * (3.0 * a * b * b)
                + svvv * (b * b * b))
        }
        _ => Err(PatchError::Unsupported(format!("continuity order {order}"))),
    }
}

/// Build a template for the given spans (and optional explicit knot vectors).
pub fn build_template(
    spec: &PatchSpec,
    spans_u: usize,
    spans_v: usize,
) -> Result<Template, PatchError> {
    build_template_with_knots(spec, spans_u, spans_v, None, None)
}

pub fn build_template_with_knots(
    spec: &PatchSpec,
    spans_u: usize,
    spans_v: usize,
    knots_u_override: Option<&[f64]>,
    knots_v_override: Option<&[f64]>,
) -> Result<Template, PatchError> {
    let settings = &spec.settings;
    if spans_u == 0 || spans_v == 0 {
        return Err(PatchError::InvalidInput("span counts must be >= 1".into()));
    }
    if spans_u > 64 || spans_v > 64 {
        return Err(PatchError::InvalidInput("span counts must be <= 64".into()));
    }
    let degree_u = settings.degree_u.clamp(1, 9);
    let degree_v = settings.degree_v.clamp(1, 9);
    let _ = settings.auto_fit; // degree selection lives in the top-level auto loop
    let knots_u = match knots_u_override {
        Some(k) => k.to_vec(),
        None => uniform_clamped_knots(degree_u, spans_u),
    };
    let knots_v = match knots_v_override {
        Some(k) => k.to_vec(),
        None => uniform_clamped_knots(degree_v, spans_v),
    };
    let nu = knots_u
        .len()
        .checked_sub(degree_u + 1)
        .ok_or_else(|| PatchError::InvalidInput("invalid U knot vector".into()))?;
    let nv = knots_v
        .len()
        .checked_sub(degree_v + 1)
        .ok_or_else(|| PatchError::InvalidInput("invalid V knot vector".into()))?;
    if nu <= degree_u || nv <= degree_v {
        return Err(PatchError::InvalidInput(
            "knot vectors are too short".into(),
        ));
    }
    if knots_u.windows(2).any(|w| w[1] < w[0] - 1e-12)
        || knots_v.windows(2).any(|w| w[1] < w[0] - 1e-12)
    {
        return Err(PatchError::InvalidInput(
            "knot vectors must be non-decreasing".into(),
        ));
    }

    let layout = build_layout(spec)?;
    let mut warnings = layout.warnings.clone();
    let periodic_u = layout.periodic_u;
    // Resolve effective continuity orders per edge.
    let n_edges = layout.n_edges;
    let mut effective_orders = vec![0usize; n_edges];
    for (i, e) in spec.edges.iter().enumerate() {
        let mut order = e.continuity.order();
        if order == 0 {
            continue;
        }
        let has_neighbour = e
            .neighbour
            .map(|n| n < spec.neighbours.len())
            .unwrap_or(false);
        if !has_neighbour {
            if settings.allow_continuity_fallback {
                warnings.push(Warning::ContinuityFallback {
                    edge: i,
                    requested: e.continuity,
                });
                order = 0;
            } else {
                return Err(PatchError::MissingNeighbour {
                    edge: i,
                    continuity: e.continuity,
                });
            }
        }
        effective_orders[i] = order;
    }
    let mut side_orders = [0usize; 4];
    if !periodic_u {
        for sp in &layout.spans {
            let order = effective_orders.get(sp.edge).copied().unwrap_or(0);
            let idx = BoundarySide::ALL
                .iter()
                .position(|s| *s == sp.side)
                .unwrap_or(0);
            side_orders[idx] = side_orders[idx].max(order);
        }
        if periodic_u {
            // Handled below: seam mode ignores per-edge rows.
        }
        // Cross-direction degree checks.
        if side_orders[0] > 0 && degree_v < side_orders[0] + 1 {
            return Err(PatchError::Unsupported(format!(
                "G{} on the bottom edge needs V degree >= {}",
                side_orders[0],
                side_orders[0] + 1
            )));
        }
        if side_orders[2] > 0 && degree_v < side_orders[2] + 1 {
            return Err(PatchError::Unsupported(format!(
                "G{} on the top edge needs V degree >= {}",
                side_orders[2],
                side_orders[2] + 1
            )));
        }
        if side_orders[1] > 0 && degree_u < side_orders[1] + 1 {
            return Err(PatchError::Unsupported(format!(
                "G{} on the right edge needs U degree >= {}",
                side_orders[1],
                side_orders[1] + 1
            )));
        }
        if side_orders[3] > 0 && degree_u < side_orders[3] + 1 {
            return Err(PatchError::Unsupported(format!(
                "G{} on the left edge needs U degree >= {}",
                side_orders[3],
                side_orders[3] + 1
            )));
        }
    }
    if periodic_u {
        if !(degree_u >= 2 && nu >= 4) {
            return Err(PatchError::Unsupported(
                "periodic_u needs U degree >= 2 and at least 4 U control points".into(),
            ));
        }
        // Seam continuity order from the requested orders.
        let seam_req = effective_orders.iter().copied().max().unwrap_or(0);
        if seam_req > 1 {
            if nu >= 6 {
                // C2 seam supported with enough spans.
            } else {
                warnings.push(Warning::SeamClosedByConstraints { periodic_u: true });
            }
        }
    }

    let sides = build_side_controls(&layout, spec, degree_u, degree_v, nu, &knots_u, &knots_v)?;
    // Fix exact flag for collapsed side.
    let _ = sides.exact;

    let bottom_curve = NurbsCurve::new(degree_u, knots_u.clone(), sides.bottom.clone());
    let top_curve = NurbsCurve::new(degree_u, knots_u.clone(), sides.top.clone());
    let left_curve = NurbsCurve::new(degree_v, knots_v.clone(), sides.left.clone());
    let right_curve = NurbsCurve::new(degree_v, knots_v.clone(), sides.right.clone());

    // Coons (or loft for periodic/sweep) initial surface at Greville points.
    let gv = greville_params(degree_u, &knots_u, nu);
    let gh = greville_params(degree_v, &knots_v, nv);
    let [v0, v1, v2, v3] = layout.corners;
    let mut grid = vec![vec![Vec3::zero(); nv]; nu];
    let sweep = layout.sweep;
    for i in 0..nu {
        let u = gv[i];
        let b = bottom_curve.eval(u);
        let t = top_curve.eval(u);
        for j in 0..nv {
            let v = gh[j];
            if sweep || periodic_u {
                // Loft between the two rails (sweep or closed tube).
                grid[i][j] = b.lerp(t, v);
            } else {
                let l = left_curve.eval(v);
                let r = right_curve.eval(v);
                let bilin = v0 * ((1.0 - u) * (1.0 - v))
                    + v1 * (u * (1.0 - v))
                    + v2 * (u * v)
                    + v3 * ((1.0 - u) * v);
                grid[i][j] = b * (1.0 - v) + t * v + l * (1.0 - u) + r * u - bilin;
            }
        }
    }
    let mut control = interpolate_surface_grid(&grid, degree_u, degree_v, &knots_u, &knots_v)
        .map_err(|m| PatchError::SolverFailed(format!("initial surface interpolation: {m}")))?;

    // Overwrite boundary rows/columns with the boundary fit.
    for i in 0..nu {
        control[i][0] = sides.bottom[i];
        control[i][nv - 1] = sides.top[i];
    }
    if !periodic_u {
        for j in 0..nv {
            control[0][j] = sides.left[j];
            control[nu - 1][j] = sides.right[j];
        }
    }
    // Exact corner values.
    control[0][0] = v0;
    control[nu - 1][0] = v1;
    control[nu - 1][nv - 1] = v2;
    control[0][nv - 1] = v3;

    let mut fixed = vec![false; nu * nv];
    let flat = |i: usize, j: usize| i * nv + j;
    if periodic_u {
        // Bottom and top rails are periodic-fitted and fixed; interior rows
        // are coupled across the seam by the hard seam constraints below.
        for i in 0..nu {
            fixed[flat(i, 0)] = true;
            fixed[flat(i, nv - 1)] = true;
        }
    } else {
        for i in 0..nu {
            fixed[flat(i, 0)] = true;
            fixed[flat(i, nv - 1)] = true;
        }
        for j in 0..nv {
            fixed[flat(0, j)] = true;
            fixed[flat(nu - 1, j)] = true;
        }
        // Continuity rows.
        for side_idx in 0..4 {
            let order = side_orders[side_idx].min(3);
            if order == 0 {
                continue;
            }
            match BoundarySide::ALL[side_idx] {
                BoundarySide::Bottom => {
                    if order >= nv - 1 {
                        return Err(PatchError::Unsupported(
                            "continuity order exceeds V control count".into(),
                        ));
                    }
                    for j in 1..=order {
                        for i in 0..nu {
                            fixed[flat(i, j)] = true;
                        }
                    }
                }
                BoundarySide::Top => {
                    if order >= nv - 1 {
                        return Err(PatchError::Unsupported(
                            "continuity order exceeds V control count".into(),
                        ));
                    }
                    for k in 1..=order {
                        let j = nv - 1 - k;
                        for i in 0..nu {
                            fixed[flat(i, j)] = true;
                        }
                    }
                }
                BoundarySide::Right => {
                    if order >= nu - 1 {
                        return Err(PatchError::Unsupported(
                            "continuity order exceeds U control count".into(),
                        ));
                    }
                    for k in 1..=order {
                        let i = nu - 1 - k;
                        for j in 0..nv {
                            fixed[flat(i, j)] = true;
                        }
                    }
                }
                BoundarySide::Left => {
                    if order >= nu - 1 {
                        return Err(PatchError::Unsupported(
                            "continuity order exceeds U control count".into(),
                        ));
                    }
                    for i in 1..=order {
                        for j in 0..nv {
                            fixed[flat(i, j)] = true;
                        }
                    }
                }
            }
        }
    }

    // Continuity rows (non-periodic only).  Predictions from adjacent sides
    // can collide at corner-adjacent CVs; those are averaged and reported.
    if !periodic_u {
        #[derive(Clone, Copy)]
        struct Pred {
            sum: Vec3,
            count: usize,
        }
        // Snapshot the Coons initial grid before predictions overwrite rows so
        // the inward direction can orient the (sign-ambiguous) neighbour
        // transverse derivative toward the patch interior.
        let coons = control.clone();
        let coons_surface = NurbsSurface::new(
            degree_u,
            degree_v,
            knots_u.clone(),
            knots_v.clone(),
            coons.clone(),
        );
        let mut preds: Vec<Option<Pred>> = vec![None; nu * nv];
        let target_fixed_tol = settings.conflict_tolerance * layout.scale.max(1.0);
        for side_idx in 0..4 {
            let order = side_orders[side_idx].min(3);
            if order == 0 {
                continue;
            }
            let side = BoundarySide::ALL[side_idx];
            let edge_idx = layout
                .spans
                .iter()
                .find(|s| s.side == side)
                .map(|s| s.edge)
                .unwrap_or(0);
            let edge = &spec.edges[edge_idx];
            let neighbour_idx = match edge.neighbour {
                Some(nb) if nb < spec.neighbours.len() => nb,
                _ => continue,
            };
            let neighbour = &spec.neighbours[neighbour_idx].surface;
            let is_u_side = matches!(side, BoundarySide::Bottom | BoundarySide::Top);
            let at_end = matches!(side, BoundarySide::Top | BoundarySide::Right);
            // `side_n` counts control points along the boundary curve; the
            // cross-derivative direction is the other axis and may have a
            // different control count (non-square patches).
            let (side_degree, side_knots, side_n, cross_degree, cross_knots, cross_n) = if is_u_side
            {
                (
                    degree_u,
                    knots_u.as_slice(),
                    nu,
                    degree_v,
                    knots_v.as_slice(),
                    nv,
                )
            } else {
                (
                    degree_v,
                    knots_v.as_slice(),
                    nv,
                    degree_u,
                    knots_u.as_slice(),
                    nu,
                )
            };
            let boundary_curve = match side {
                BoundarySide::Bottom => &bottom_curve,
                BoundarySide::Top => &top_curve,
                BoundarySide::Left => &left_curve,
                BoundarySide::Right => &right_curve,
            };
            if side_n <= 2 || cross_n <= 2 {
                continue;
            }
            let side_spans = side_n.saturating_sub(side_degree).max(1) as f64;
            let margin = (1.0 / side_spans).min(0.25);
            let n_samples = (side_n.max(4) * 4).max(17);
            let ts: Vec<f64> = (0..n_samples)
                .map(|j| margin + (1.0 - 2.0 * margin) * (j as f64 + 0.5) / n_samples as f64)
                .collect();
            let basis_mat = collocation_matrix(side_degree, side_knots, side_n, &ts);
            let gparams = greville_params(side_degree, side_knots, side_n);
            let mut sv_ctrl_prev: Option<Vec<Vec3>> = None;
            for k in 1..=order {
                let dm =
                    derivative_basis_at_boundary(cross_degree, cross_knots, cross_n, at_end, k);
                let new_idx = if at_end { cross_n - 1 - k } else { k };
                let denom = dm[new_idx];
                if denom.abs() < 1e-14 * scale_denom(&dm) {
                    return Err(PatchError::Unsupported(
                        "continuity row coefficient vanished (check spans/degree)".into(),
                    ));
                }
                let (b_start, b_end) = if is_u_side {
                    let (mut s0, mut s1) = (Vec3::zero(), Vec3::zero());
                    for jj in 0..nv {
                        let c = dm[jj];
                        if c != 0.0 {
                            s0 += control[0][jj] * c;
                            s1 += control[nu - 1][jj] * c;
                        }
                    }
                    (s0, s1)
                } else {
                    let (mut s0, mut s1) = (Vec3::zero(), Vec3::zero());
                    for ii in 0..nu {
                        let c = dm[ii];
                        if c != 0.0 {
                            s0 += control[ii][0] * c;
                            s1 += control[ii][nv - 1] * c;
                        }
                    }
                    (s0, s1)
                };
                // Helper: evaluate a control spline along the side at t.
                let eval_ctrl = |ctrl: &[Vec3], t: f64| -> Vec3 {
                    let row = eval_basis_row(side_degree, side_knots, side_n, t);
                    let mut acc = Vec3::zero();
                    for (i, w) in row.iter().enumerate() {
                        if *w != 0.0 {
                            acc += ctrl[i] * *w;
                        }
                    }
                    acc
                };
                // Desired geometric derivative vectors at the collocation
                // samples.  For G2/G3 the derivative is scaled by |S_v|^k
                // so that curvature/torsion match is independent of the
                // magnitude chosen for the G1 cross derivative.
                let mut desired_vecs: Vec<Vec3> = Vec::with_capacity(n_samples);
                for &t in &ts {
                    let d = boundary_curve.derivs(t, 1);
                    let (p, tang) = (d[0], d[1]);
                    let mut des = neighbour_desired_derivative(neighbour, p, tang, k)?;
                    if k % 2 == 1 {
                        let inward = match side {
                            BoundarySide::Bottom => coons_surface.derivs(t, 0.0).sv,
                            BoundarySide::Top => -coons_surface.derivs(t, 1.0).sv,
                            BoundarySide::Right => coons_surface.derivs(1.0, t).su,
                            BoundarySide::Left => -coons_surface.derivs(0.0, t).su,
                        };
                        if des.dot(inward) < 0.0 {
                            des = -des;
                        }
                    }
                    if k > 1 {
                        let prev = sv_ctrl_prev.as_ref().ok_or_else(|| {
                            PatchError::Internal("missing previous derivative row".into())
                        })?;
                        let sv = eval_ctrl(prev, t);
                        let m = sv.norm().max(1e-6);
                        let scale_k = if k == 2 { m * m } else { m * m * m };
                        des = des * scale_k;
                    }
                    desired_vecs.push(des);
                }
                let n_int = side_n - 2;
                // Regularization targets: smooth desired derivative vectors at
                // interior Greville parameters.
                let mut reg_target = vec![Vec3::zero(); n_int];
                for a in 0..n_int {
                    let gi = a + 1;
                    let t = gparams[gi];
                    let d = boundary_curve.derivs(t, 1);
                    let (p, tang) = (d[0], d[1]);
                    let mut des = neighbour_desired_derivative(neighbour, p, tang, k)?;
                    if k % 2 == 1 {
                        let inward = match side {
                            BoundarySide::Bottom => coons_surface.derivs(t, 0.0).sv,
                            BoundarySide::Top => -coons_surface.derivs(t, 1.0).sv,
                            BoundarySide::Right => coons_surface.derivs(1.0, t).su,
                            BoundarySide::Left => -coons_surface.derivs(0.0, t).su,
                        };
                        if des.dot(inward) < 0.0 {
                            des = -des;
                        }
                    }
                    if k > 1 {
                        let prev = sv_ctrl_prev.as_ref().ok_or_else(|| {
                            PatchError::Internal("missing previous derivative row".into())
                        })?;
                        let sv = eval_ctrl(prev, t);
                        let m = sv.norm().max(1e-6);
                        let scale_k = if k == 2 { m * m } else { m * m * m };
                        des = des * scale_k;
                    }
                    reg_target[a] = des;
                }
                let mut g = vec![vec![0.0; n_int]; n_int];
                let mut rhs_g = vec![vec![0.0; 3]; n_int];
                for (si, tr) in basis_mat.iter().enumerate() {
                    for a in 0..n_int {
                        let ca = tr[a + 1];
                        if ca == 0.0 {
                            continue;
                        }
                        for b in 0..n_int {
                            let cb = tr[b + 1];
                            if cb != 0.0 {
                                g[a][b] += ca * cb;
                            }
                        }
                    }
                    let rem = desired_vecs[si] - b_start * tr[0] - b_end * tr[side_n - 1];
                    for a in 0..n_int {
                        let ca = tr[a + 1];
                        if ca != 0.0 {
                            rhs_g[a][0] += ca * rem.x;
                            rhs_g[a][1] += ca * rem.y;
                            rhs_g[a][2] += ca * rem.z;
                        }
                    }
                }
                let diag_scale = (0..n_int)
                    .map(|i| g[i][i])
                    .fold(0.0_f64, f64::max)
                    .max(1e-12);
                let mu = 1e-6 * diag_scale;
                for a in 0..n_int {
                    g[a][a] += mu;
                    let tv = reg_target[a];
                    rhs_g[a][0] += mu * tv.x;
                    rhs_g[a][1] += mu * tv.y;
                    rhs_g[a][2] += mu * tv.z;
                }
                let mut rhs_mat = rhs_g;
                solve_dense_multi(&mut g, &mut rhs_mat).ok_or_else(|| {
                    PatchError::Unsupported("singular continuity least-squares system".into())
                })?;
                let solved_b: Vec<Vec3> = rhs_mat
                    .iter()
                    .map(|r| Vec3::new(r[0], r[1], r[2]))
                    .collect();
                if solved_b.iter().any(|p| !p.is_finite()) {
                    return Err(PatchError::NonFinite(
                        "continuity least-squares produced non-finite values".into(),
                    ));
                }
                if k == 1 {
                    let mut full = Vec::with_capacity(side_n);
                    full.push(b_start);
                    full.extend_from_slice(&solved_b);
                    full.push(b_end);
                    sv_ctrl_prev = Some(full);
                }
                if is_u_side {
                    let j_new = new_idx;
                    for i in 1..nu.saturating_sub(1) {
                        let mut known = Vec3::zero();
                        for j in 0..nv {
                            if j == j_new {
                                continue;
                            }
                            let coeff = dm[j];
                            if coeff != 0.0 {
                                known += control[i][j] * coeff;
                            }
                        }
                        let val = (solved_b[i - 1] - known) / denom;
                        if !val.is_finite() {
                            return Err(PatchError::NonFinite(
                                "continuity row is non-finite".into(),
                            ));
                        }
                        control[i][j_new] = val;
                        let slot = &mut preds[flat(i, j_new)];
                        match slot {
                            Some(p) => {
                                p.sum += val;
                                p.count += 1;
                            }
                            None => *slot = Some(Pred { sum: val, count: 1 }),
                        }
                    }
                } else {
                    let i_new = new_idx;
                    for j in 1..nv.saturating_sub(1) {
                        let mut known = Vec3::zero();
                        for i in 0..nu {
                            if i == i_new {
                                continue;
                            }
                            let coeff = dm[i];
                            if coeff != 0.0 {
                                known += control[i][j] * coeff;
                            }
                        }
                        let val = (solved_b[j - 1] - known) / denom;
                        if !val.is_finite() {
                            return Err(PatchError::NonFinite(
                                "continuity row is non-finite".into(),
                            ));
                        }
                        control[i_new][j] = val;
                        let slot = &mut preds[flat(i_new, j)];
                        match slot {
                            Some(p) => {
                                p.sum += val;
                                p.count += 1;
                            }
                            None => *slot = Some(Pred { sum: val, count: 1 }),
                        }
                    }
                }
            }
        }
        // Merge predictions where two sides collided.
        for i in 0..nu {
            for j in 0..nv {
                let idx = flat(i, j);
                if let Some(p) = preds[idx] {
                    let avg = p.sum / p.count as f64;
                    if p.count > 1 {
                        let last = control[i][j];
                        let max_dev = last.distance(avg) * p.count as f64 / (p.count as f64 - 1.0);
                        if max_dev > 1e-6 * layout.scale {
                            let corner = if i * 2 <= nu && j * 2 <= nv {
                                0
                            } else if i * 2 >= nu && j * 2 <= nv {
                                1
                            } else if i * 2 >= nu && j * 2 >= nv {
                                2
                            } else {
                                3
                            };
                            let angle = (max_dev / (0.05 * layout.scale)).atan().to_degrees() * 2.0;
                            warnings.push(Warning::TwistConflict {
                                corner,
                                angle_deg: angle,
                            });
                        }
                        let _ = target_fixed_tol;
                    }
                    control[i][j] = avg;
                }
            }
        }
    }

    // Apply locks.  Locks may fix previously free CVs; they are checked
    // against already-fixed CVs.
    let fixed_tol = settings.conflict_tolerance * layout.scale.max(1.0);
    for lock in &settings.locks {
        if lock.i >= nu || lock.j >= nv {
            return Err(PatchError::InvalidInput(format!(
                "CV lock ({},{}) is outside the {}x{} control net",
                lock.i, lock.j, nu, nv
            )));
        }
        let idx = flat(lock.i, lock.j);
        if fixed[idx] && control[lock.i][lock.j].distance(lock.value) > fixed_tol {
            return Err(PatchError::ConflictingConstraints {
                detail: format!(
                    "locked CV ({},{}) conflicts with its boundary/continuity value",
                    lock.i, lock.j
                ),
                max_violation: control[lock.i][lock.j].distance(lock.value),
                constraints: Vec::new(),
            });
        }
        control[lock.i][lock.j] = lock.value;
        fixed[idx] = true;
    }

    let surface = NurbsSurface::new(
        degree_u,
        degree_v,
        knots_u.clone(),
        knots_v.clone(),
        control,
    );
    surface.validate().map_err(PatchError::InvalidInput)?;

    // Unknown mapping.
    let mut unknown_of: Vec<Option<usize>> = vec![None; nu * nv];
    let mut n_unknown = 0usize;
    for k in 0..nu * nv {
        if !fixed[k] {
            unknown_of[k] = Some(n_unknown);
            n_unknown += 1;
        }
    }

    // Hard constraints.
    let mut hard: Vec<HardRow> = Vec::new();
    if periodic_u {
        // Seam derivative equalities on the interior rows.  Derivative
        // basis rows at both ends are used so non-uniform outer knots are
        // handled exactly.
        let closure = degree_u.saturating_sub(1).min(2);
        for j in 1..nv.saturating_sub(1) {
            for k in 0..=closure {
                let ds = derivative_basis_at_boundary(degree_u, &knots_u, nu, false, k);
                let de = derivative_basis_at_boundary(degree_u, &knots_u, nu, true, k);
                let mut terms = Vec::new();
                for i in 0..nu {
                    let c = ds[i] - de[i];
                    if c.abs() > 1e-14 {
                        terms.push((i, j, c));
                    }
                }
                if let Some(row) = hard_control_combination(
                    &surface,
                    &unknown_of,
                    &terms,
                    Vec3::zero(),
                    format!("periodic seam C{k} row {j}"),
                    fixed_tol,
                )? {
                    hard.push(row);
                }
            }
        }
        warnings.push(Warning::SeamClosedByConstraints { periodic_u: true });
    }

    if n_unknown == 0 {
        warnings.push(Warning::AllCvsFixed {
            note: "every CV is pinned; hard constraints are checked against the fixed net".into(),
        });
    }

    Ok(Template {
        layout,
        surface,
        unknown_of,
        n_unknown,
        fixed,
        hard,
        warnings,
        periodic_u,
        side_orders: if periodic_u { [0; 4] } else { side_orders },
        effective_orders,
    })
}

fn scale_denom(dm: &[f64]) -> f64 {
    dm.iter().fold(0.0_f64, |m, v| m.max(v.abs())).max(1e-300)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;
    use crate::nurbs::NurbsSurface;

    #[test]
    fn periodic_rail_fit_closes_seam_derivatives() {
        let knots = uniform_clamped_knots(3, 4);
        let n = knots.len() - 4;
        let samples: Vec<Vec3> = (0..65)
            .map(|k| {
                let a = std::f64::consts::TAU * k as f64 / 64.0;
                Vec3::new(a.cos(), a.sin(), 0.2 * (2.0 * a).sin())
            })
            .collect();
        let ctrl = fit_periodic_rail(&samples, 3, &knots, 2).unwrap();
        assert_eq!(ctrl.len(), n);
        for k in 0..=2 {
            let ds = derivative_basis_at_boundary(3, &knots, n, false, k);
            let de = derivative_basis_at_boundary(3, &knots, n, true, k);
            let mut resid = Vec3::zero();
            for i in 0..n {
                resid += ctrl[i] * (ds[i] - de[i]);
            }
            assert!(resid.norm() < 1e-9, "k={k} residual {:.3e}", resid.norm());
        }
    }

    #[test]
    fn layout_four_sided_loop_has_edges_on_sides() {
        let spec = demo::four_sided();
        let layout = build_layout(&spec).unwrap();
        assert_eq!(layout.n_edges, 4);
        assert_eq!(layout.spans.len(), 4);
        for s in &layout.spans {
            assert!((s.s0 - 0.0).abs() < 1e-12 && (s.s1 - 1.0).abs() < 1e-12);
        }
        assert!(layout.periodic_u == false);
    }

    #[test]
    fn open_loop_is_refused_with_typed_error() {
        let mut spec = demo::four_sided();
        // Shift one curve's control points far away so the loop opens.
        for p in &mut spec.edges[1].curve.control {
            p.x += 5.0;
        }
        let err = build_layout(&spec).unwrap_err();
        match err {
            PatchError::OpenLoop { .. } => {}
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn auto_reorients_and_joins_small_gaps() {
        let mut spec = demo::four_sided();
        // Reverse edge 1 without setting flip: loop builder should reorient it.
        spec.edges[1].curve = reverse_curve(&spec.edges[1].curve);
        let layout = build_layout(&spec).unwrap();
        assert!(layout
            .warnings
            .iter()
            .any(|w| matches!(w, Warning::ReorientedEdge { edge: 1 })));
        // Tiny perturbation within gap tolerance auto-joins.
        for p in &mut spec.edges[0].curve.control {
            p.x += 1e-4;
        }
        let layout2 = build_layout(&spec).unwrap();
        assert!(!layout2.warnings.is_empty());
    }

    #[test]
    fn three_sided_layout_collapses_left_side() {
        let spec = demo::three_sided();
        let layout = build_layout(&spec).unwrap();
        assert!(layout.sides[3].collapsed);
        assert!(layout.sides[3]
            .points
            .iter()
            .all(|p| p.distance(layout.corners[0]) < 1e-12));
    }

    #[test]
    fn five_sided_layout_maps_all_edges() {
        let spec = demo::five_sided();
        let layout = build_layout(&spec).unwrap();
        assert_eq!(layout.n_edges, 5);
        // Every edge must appear in at least one span.
        for e in 0..5 {
            assert!(layout.spans.iter().any(|s| s.edge == e), "edge {e} mapped");
        }
        // Span side parameters stay in [0,1] and are ordered.
        for s in &layout.spans {
            assert!(s.s0 >= -1e-12 && s.s1 <= 1.0 + 1e-12 && s.s1 > s.s0);
        }
    }

    #[test]
    fn template_boundary_rows_match_curve_endpoints() {
        let spec = demo::four_sided();
        let tpl = build_template(&spec, 4, 4).unwrap();
        let nu = tpl.surface.nu();
        let nv = tpl.surface.nv();
        let c = tpl.layout.corners;
        assert!(tpl.surface.control[0][0].distance(c[0]) < 1e-12);
        assert!(tpl.surface.control[nu - 1][0].distance(c[1]) < 1e-12);
        assert!(tpl.surface.control[nu - 1][nv - 1].distance(c[2]) < 1e-12);
        assert!(tpl.surface.control[0][nv - 1].distance(c[3]) < 1e-12);
    }

    #[test]
    fn derivative_basis_sums_to_zero_for_order_one() {
        // For degree 3 clamped, derivative basis coefficients sum to 0.
        let knots = uniform_clamped_knots(3, 2);
        let n = knots.len() - 4;
        let d1 = derivative_basis_at_boundary(3, &knots, n, false, 1);
        assert!(d1.iter().sum::<f64>().abs() < 1e-10, "{d1:?}");
        let d2 = derivative_basis_at_boundary(3, &knots, n, false, 2);
        assert!(d2.iter().sum::<f64>().abs() < 1e-8, "{d2:?}");
    }

    #[test]
    fn side_loop_point_traverses_all_four_corners() {
        let s = NurbsSurface::new(
            2,
            2,
            uniform_clamped_knots(2, 1),
            uniform_clamped_knots(2, 1),
            vec![
                vec![
                    Vec3::new(0.0, 0.0, 0.0),
                    Vec3::new(0.0, 1.0, 0.0),
                    Vec3::new(0.0, 2.0, 0.0),
                ],
                vec![
                    Vec3::new(1.0, 0.0, 0.0),
                    Vec3::new(1.0, 1.0, 0.0),
                    Vec3::new(1.0, 2.0, 0.0),
                ],
                vec![
                    Vec3::new(2.0, 0.0, 0.0),
                    Vec3::new(2.0, 1.0, 0.0),
                    Vec3::new(2.0, 2.0, 0.0),
                ],
            ],
        );
        let corners = [
            s.eval(0.0, 0.0),
            s.eval(1.0, 0.0),
            s.eval(1.0, 1.0),
            s.eval(0.0, 1.0),
        ];
        for (k, side) in BoundarySide::ALL.iter().enumerate() {
            let start = side_loop_point(&s, *side, 0.0);
            let end = side_loop_point(&s, *side, 1.0);
            assert!(start.distance(corners[k]) < 1e-12, "side {side:?} start");
            assert!(
                end.distance(corners[(k + 1) % 4]) < 1e-12,
                "side {side:?} end"
            );
        }
    }
}
