//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Fitted boundary surface. One least-squares NURBS surface across an
//! N-sided boundary, optionally guided by interior curves and points, with
//! adjustable degree, span density, fairness (thin-plate stiffness) and
//! continuity weights.
//!
//! Verified public references:
//! - L. Piegl and W. Tiller, *The NURBS Book*, 2nd ed., Springer, 1997,
//!   ISBN 978-3-540-61545-3, chapter 10 (global surface approximation) and
//!   equation 3.11 (basis derivatives).
//! - G. Farin, *Curves and Surfaces for CAGD: A Practical Guide*, 5th ed.,
//!   Morgan Kaufmann, 2001/2002, ISBN 978-1-55860-737-8, chapter 22 (Coons
//!   patches, used here only to seed the parameter assignment).
//! - W. J. Gordon, *Blending-Function Methods of Bivariate and Multivariate
//!   Interpolation and Approximation*, SIAM J. Numer. Anal. 8(1), 1971,
//!   pp. 158-177, DOI 10.1137/0708019 (boundary interpolation).
//!
//! `OURS:` project choices are marked in place: the perimeter parameter
//! assignment, nearest-seed-node parameter inversion for interior constraints,
//! the weighting defaults and the span cap.

#![allow(clippy::type_complexity, clippy::needless_range_loop)]

use crate::detmath::DetMath;
use crate::patch::{
    basis, chain_loop, clamped_knots, coons_grid, ranges_overlap, solve, BoundaryEdge, Continuity,
    EdgeReport, Neighbour, Oriented, PatchError, PatchInput,
};
use crate::{checked_slice, checked_slice_mut, raw_span_is_valid};

pub const MAX_FIT_EDGES: usize = 16;
pub const MAX_FIT_DEGREE: usize = 7;
pub const MAX_FIT_SPANS: usize = 12;
pub const MAX_FIT_CONSTRAINTS: usize = 4096;

#[derive(Clone, Debug, PartialEq)]
pub struct FitInput {
    pub edges: Vec<BoundaryEdge>,
    pub neighbours: Vec<Option<Neighbour>>,
    /// Interior point constraints.
    pub points: Vec<[f64; 3]>,
    /// Interior curve constraints, each a sample sequence.
    pub curves: Vec<Vec<[f64; 3]>>,
    pub degree_u: usize,
    pub degree_v: usize,
    /// Zero means automatic (the fewest spans that meet tolerance).
    pub spans_u: usize,
    pub spans_v: usize,
    pub max_spans: usize,
    /// Weight of the thin-plate energy. Zero is a pure least-squares fit.
    pub fairness: f64,
    /// Weights of the G1/G2 cross-boundary rows.
    pub tangent_weight: f64,
    pub curvature_weight: f64,
    pub tolerance: f64,
    pub samples_per_edge: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FitResult {
    pub degree_u: usize,
    pub degree_v: usize,
    pub spans_u: usize,
    pub spans_v: usize,
    pub control_net: Vec<[f64; 3]>,
    pub knots_u: Vec<f64>,
    pub knots_v: Vec<f64>,
    pub boundary: Vec<EdgeReport>,
    /// Worst distance of an interior point/curve constraint from the surface.
    pub interior_max: f64,
    pub collapsed_corner: bool,
}

fn v3_sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn v3_add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn v3_scale(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn v3_dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn v3_len(a: [f64; 3]) -> f64 {
    v3_dot(a, a).sqrt()
}
fn v3_dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    v3_len(v3_sub(a, b))
}
fn v3_unit(a: [f64; 3]) -> Option<[f64; 3]> {
    let n = v3_len(a);
    if n.is_finite() && n > 1e-14 {
        Some(v3_scale(a, 1.0 / n))
    } else {
        None
    }
}
fn finite(p: [f64; 3]) -> bool {
    p.iter().all(|c| c.is_finite())
}

/// Basis values and their first two derivatives (Piegl & Tiller, eq. 3.11).
pub fn basis_derivatives(degree: usize, knots: &[f64], t: f64) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let count = knots.len() - degree - 1;
    let values = basis(degree, knots, t);
    let mut first = vec![0.0; count];
    let mut second = vec![0.0; count];
    if degree >= 1 {
        let lower = basis(degree - 1, knots, t);
        for i in 0..count {
            let a = knots[i + degree] - knots[i];
            let b = knots[i + degree + 1] - knots[i + 1];
            let p = degree as f64;
            if a.abs() > 1e-15 {
                first[i] += p * lower[i] / a;
            }
            if b.abs() > 1e-15 {
                first[i] -= p * lower[i + 1] / b;
            }
        }
        if degree >= 2 {
            let lowest = basis(degree - 2, knots, t);
            for i in 0..count {
                let a = knots[i + degree] - knots[i];
                let b = knots[i + degree + 1] - knots[i + 1];
                let p = degree as f64;
                let term = |j: usize| -> f64 {
                    let aj = knots[j + degree - 1] - knots[j];
                    let bj = knots[j + degree] - knots[j + 1];
                    let mut value = 0.0;
                    if aj.abs() > 1e-15 {
                        value += lowest[j] / aj;
                    }
                    if bj.abs() > 1e-15 {
                        value -= lowest[j + 1] / bj;
                    }
                    value
                };
                let mut value = 0.0;
                if a.abs() > 1e-15 {
                    value += p * term(i) / a;
                }
                if b.abs() > 1e-15 {
                    value -= p * term(i + 1) / b;
                }
                // `term` already divides by (p-1); restore the true second
                // derivative.
                second[i] = value * (p - 1.0);
            }
        }
    }
    (values, first, second)
}

fn validate(input: &FitInput) -> Result<(), PatchError> {
    if !(2..=MAX_FIT_EDGES).contains(&input.edges.len()) {
        return Err(PatchError {
            code: crate::patch::ERR_EDGE_COUNT,
            message: "a fitted patch needs between 2 and 16 boundary edges".into(),
        });
    }
    if input.neighbours.len() != input.edges.len() {
        return Err(PatchError {
            code: crate::patch::ERR_INVALID_INPUT,
            message: "one neighbour record is required per edge".into(),
        });
    }
    if !(1..=MAX_FIT_DEGREE).contains(&input.degree_u)
        || !(1..=MAX_FIT_DEGREE).contains(&input.degree_v)
        || input.spans_u > MAX_FIT_SPANS
        || input.spans_v > MAX_FIT_SPANS
        || !(1..=MAX_FIT_SPANS).contains(&input.max_spans)
    {
        return Err(PatchError {
            code: crate::patch::ERR_INVALID_INPUT,
            message: "degree must be 1..7 and spans 1..12".into(),
        });
    }
    if !input.tolerance.is_finite() || input.tolerance <= 0.0 {
        return Err(PatchError {
            code: crate::patch::ERR_INVALID_INPUT,
            message: "tolerance must be a positive finite distance".into(),
        });
    }
    if !input.fairness.is_finite()
        || input.fairness < 0.0
        || !input.tangent_weight.is_finite()
        || input.tangent_weight < 0.0
        || !input.curvature_weight.is_finite()
        || input.curvature_weight < 0.0
    {
        return Err(PatchError {
            code: crate::patch::ERR_INVALID_INPUT,
            message: "fairness and continuity weights must be finite and non-negative".into(),
        });
    }
    if input.points.len() + input.curves.iter().map(Vec::len).sum::<usize>() > MAX_FIT_CONSTRAINTS {
        return Err(PatchError {
            code: crate::patch::ERR_INVALID_INPUT,
            message: "too many interior constraints".into(),
        });
    }
    if input.points.iter().any(|p| !finite(*p))
        || input.curves.iter().flatten().any(|p| !finite(*p))
    {
        return Err(PatchError {
            code: crate::patch::ERR_NOT_FINITE,
            message: "an interior constraint is not finite".into(),
        });
    }
    for (index, edge) in input.edges.iter().enumerate() {
        if edge.points.len() != input.samples_per_edge || edge.points.iter().any(|p| !finite(*p)) {
            return Err(PatchError {
                code: crate::patch::ERR_SAMPLE_COUNT,
                message: format!("edge {index} has invalid samples"),
            });
        }
        if edge.continuity != Continuity::G0 && input.neighbours[index].is_none() {
            return Err(PatchError {
                code: crate::patch::ERR_NEIGHBOUR_REQUIRED,
                message: format!("edge {index} asks for continuity without an adjacent surface"),
            });
        }
    }
    Ok(())
}

/// Resample a polyline to `n` points by arc length.
fn resample(points: &[[f64; 3]], n: usize) -> Vec<[f64; 3]> {
    let mut lengths = vec![0.0];
    for pair in points.windows(2) {
        lengths.push(lengths.last().unwrap() + v3_dist(pair[0], pair[1]));
    }
    let total = *lengths.last().unwrap();
    if total <= 1e-14 {
        return vec![points[0]; n];
    }
    let mut out = Vec::with_capacity(n);
    let mut segment = 0;
    for k in 0..n {
        let target = total * k as f64 / (n - 1) as f64;
        while segment + 2 < lengths.len() && lengths[segment + 1] < target {
            segment += 1;
        }
        let span = lengths[segment + 1] - lengths[segment];
        let t = if span > 1e-14 {
            (target - lengths[segment]) / span
        } else {
            0.0
        };
        let t = t.clamp(0.0, 1.0);
        out.push(v3_add(
            points[segment],
            v3_scale(v3_sub(points[segment + 1], points[segment]), t),
        ));
    }
    out
}

/// `OURS:` the boundary loop is assigned to the unit-square perimeter by
/// normalised chord length. The four corners sit at 0, 1/4, 1/2 and 3/4 of
/// the perimeter, so an arbitrary N-sided loop needs no corner pre-matching.
fn perimeter_parameters(loop_edges: &[Oriented]) -> Vec<Vec<(f64, f64)>> {
    let lengths: Vec<f64> = loop_edges
        .iter()
        .map(|side| {
            side.edge
                .points
                .windows(2)
                .map(|pair| v3_dist(pair[0], pair[1]))
                .sum()
        })
        .collect();
    let total: f64 = lengths.iter().sum();
    let mut out = Vec::with_capacity(loop_edges.len());
    let mut travelled = 0.0;
    for (edge, length) in loop_edges.iter().zip(&lengths) {
        let mut local = vec![0.0];
        for pair in edge.edge.points.windows(2) {
            local.push(local.last().unwrap() + v3_dist(pair[0], pair[1]));
        }
        let edge_total = *local.last().unwrap();
        let mut row = Vec::with_capacity(edge.edge.points.len());
        for value in local {
            let s = if edge_total > 1e-14 {
                travelled + length * value / edge_total
            } else {
                travelled
            };
            let t = if total > 1e-14 { s / total } else { 0.0 };
            row.push(perimeter_uv(t));
        }
        travelled += length;
        out.push(row);
    }
    out
}

/// Map a perimeter fraction to (u, v) on the unit square, counter-clockwise
/// from the (0, 0) corner: bottom, right, top (right to left), left (top to
/// bottom).
fn perimeter_uv(t: f64) -> (f64, f64) {
    let t = t.rem_euclid(1.0);
    let quarter = (t * 4.0).floor().min(3.0) as usize;
    let local = t * 4.0 - quarter as f64;
    match quarter {
        0 => (local, 0.0),
        1 => (1.0, local),
        2 => (1.0 - local, 1.0),
        _ => (0.0, 1.0 - local),
    }
}

/// Split the loop into four arc-length groups and build the seed grid used to
/// assign (u, v) to interior constraints.
fn seed_grid(loop_edges: &[Oriented], n: usize) -> Result<Vec<Vec<[f64; 3]>>, PatchError> {
    let mut all: Vec<[f64; 3]> = Vec::new();
    for side in loop_edges {
        let points = &side.edge.points;
        let skip = usize::from(!all.is_empty());
        all.extend(points.iter().skip(skip).copied());
    }
    if all.len() < 8 {
        return Err(PatchError {
            code: crate::patch::ERR_NOT_CLOSED,
            message: "the boundary loop is too short to parameterise".into(),
        });
    }
    let mut lengths = vec![0.0];
    for pair in all.windows(2) {
        lengths.push(lengths.last().unwrap() + v3_dist(pair[0], pair[1]));
    }
    let total = *lengths.last().unwrap();
    if total <= 1e-14 {
        return Err(PatchError {
            code: crate::patch::ERR_DEGENERATE,
            message: "the boundary loop has zero length".into(),
        });
    }
    let at = |target: f64| -> [f64; 3] {
        let mut k = 0;
        while k + 2 < lengths.len() && lengths[k + 1] < target {
            k += 1;
        }
        let span = lengths[k + 1] - lengths[k];
        let t = if span > 1e-14 {
            ((target - lengths[k]) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        v3_add(all[k], v3_scale(v3_sub(all[k + 1], all[k]), t))
    };
    let corners = [0.0, 0.25, 0.5, 0.75]
        .map(|fraction| at(total * fraction))
        .to_vec();
    let mut groups: Vec<Vec<[f64; 3]>> = Vec::new();
    for group in 0..4 {
        let start = total * group as f64 / 4.0;
        let end = if group == 3 {
            total
        } else {
            total * (group + 1) as f64 / 4.0
        };
        let mut samples: Vec<[f64; 3]> = all
            .iter()
            .zip(&lengths)
            .filter(|(_, length)| **length > start && **length < end)
            .map(|(point, _)| *point)
            .collect();
        let mut full = vec![corners[group]];
        full.append(&mut samples);
        full.push(corners[(group + 1) % 4]);
        groups.push(resample(&full, n));
    }
    let side = |points: Vec<[f64; 3]>, reverse: bool| -> Oriented {
        let mut points = points;
        if reverse {
            points.reverse();
        }
        let m = points.len();
        let edge = BoundaryEdge {
            points: points.clone(),
            tangents: (0..m)
                .map(|i| {
                    v3_unit(v3_sub(
                        points[(i + 1).min(m - 1)],
                        points[i.saturating_sub(1)],
                    ))
                    .unwrap_or([1.0, 0.0, 0.0])
                })
                .collect(),
            curvatures: vec![[0.0; 3]; m],
            continuity: Continuity::G0,
            flip: false,
        };
        Oriented::from_input(&edge, &None, 0)
    };
    let sides = [
        side(groups[0].clone(), false),
        side(groups[1].clone(), false),
        side(groups[2].clone(), true),
        side(groups[3].clone(), true),
    ];
    Ok(coons_grid(&sides))
}

fn nearest_uv(grid: &[Vec<[f64; 3]>], point: [f64; 3]) -> (f64, f64) {
    let n = grid.len();
    let mut best = (f64::INFINITY, 0.0, 0.0);
    for (j, row) in grid.iter().enumerate() {
        for (i, node) in row.iter().enumerate() {
            let d = v3_dist(*node, point);
            if d < best.0 {
                best = (d, i as f64 / (n - 1) as f64, j as f64 / (n - 1) as f64);
            }
        }
    }
    (best.1, best.2)
}

/// Four-point Gauss-Legendre rule on [-1, 1].
const GAUSS: [(f64, f64); 4] = [
    (-0.861_136_311_594_052_6, 0.347_854_845_137_453_8),
    (-0.339_981_043_584_856_3, 0.652_145_154_862_546_1),
    (0.339_981_043_584_856_3, 0.652_145_154_862_546_1),
    (0.861_136_311_594_052_6, 0.347_854_845_137_453_8),
];

/// One-dimensional mass/stiffness integrals over [0, 1].
fn axis_matrices(
    degree: usize,
    knots: &[f64],
    spans: usize,
) -> (Vec<Vec<f64>>, Vec<Vec<f64>>, Vec<Vec<f64>>) {
    let count = knots.len() - degree - 1;
    let mut mass = vec![vec![0.0; count]; count];
    let mut first = vec![vec![0.0; count]; count];
    let mut second = vec![vec![0.0; count]; count];
    for span in 0..spans {
        let lo = span as f64 / spans as f64;
        let hi = (span + 1) as f64 / spans as f64;
        for (node, weight) in GAUSS {
            let t = 0.5 * (lo + hi) + 0.5 * (hi - lo) * node;
            let w = weight * 0.5 * (hi - lo);
            let (n0, n1, n2) = basis_derivatives(degree, knots, t);
            for i in 0..count {
                for k in 0..count {
                    mass[i][k] += w * n0[i] * n0[k];
                    first[i][k] += w * n1[i] * n1[k];
                    second[i][k] += w * n2[i] * n2[k];
                }
            }
        }
    }
    (mass, first, second)
}

struct FitSystem {
    ncp_u: usize,
    ncp_v: usize,
    matrix: Vec<Vec<f64>>,
    rhs: Vec<[f64; 3]>,
}

impl FitSystem {
    fn new(ncp_u: usize, ncp_v: usize) -> Self {
        let size = ncp_u * ncp_v;
        Self {
            ncp_u,
            ncp_v,
            matrix: vec![vec![0.0; size]; size],
            rhs: vec![[0.0; 3]; size],
        }
    }

    /// Add one row `sum Bu_i Bv_j P_ij ~= target` with `weight`.
    fn row(&mut self, bu: &[f64], bv: &[f64], target: [f64; 3], weight: f64) {
        if weight <= 0.0 {
            return;
        }
        let columns = self.ncp_v;
        let entries: Vec<(usize, f64)> = bu
            .iter()
            .enumerate()
            .flat_map(|(i, a)| {
                bv.iter()
                    .enumerate()
                    .filter(|(_, b)| **b != 0.0 && *a != 0.0)
                    .map(move |(j, b)| (i * columns + j, a * b))
            })
            .collect();
        for (a, wa) in &entries {
            for (b, wb) in &entries {
                self.matrix[*a][*b] += weight * wa * wb;
            }
            for c in 0..3 {
                self.rhs[*a][c] += weight * wa * target[c];
            }
        }
    }
}

fn evaluate(control: &[[f64; 3]], _ncp_u: usize, ncp_v: usize, bu: &[f64], bv: &[f64]) -> [f64; 3] {
    let mut out = [0.0; 3];
    for (i, a) in bu.iter().enumerate() {
        for (j, b) in bv.iter().enumerate() {
            out = v3_add(out, v3_scale(control[i * ncp_v + j], a * b));
        }
    }
    out
}

/// Add the thin-plate energy (Farin, 5th ed., section on fairness) and solve.
/// `mu`/`mv` are the axis mass matrices, `ku`/`kv` first-derivative stiffness,
/// `k2u`/`k2v` second-derivative stiffness.
#[allow(clippy::too_many_arguments)]
fn solve_fit(
    mut system: FitSystem,
    fairness: f64,
    mu: &[Vec<f64>],
    ku: &[Vec<f64>],
    k2u: &[Vec<f64>],
    mv: &[Vec<f64>],
    kv: &[Vec<f64>],
    k2v: &[Vec<f64>],
) -> Option<Vec<[f64; 3]>> {
    let n = system.ncp_u;
    let m = system.ncp_v;
    if fairness > 0.0 {
        for i in 0..n {
            for k in 0..n {
                for j in 0..m {
                    for l in 0..m {
                        system.matrix[i * m + j][k * m + l] += fairness
                            * (k2u[i][k] * mv[j][l]
                                + 2.0 * ku[i][k] * kv[j][l]
                                + mu[i][k] * k2v[j][l]);
                    }
                }
            }
        }
    }
    for i in 0..n * m {
        system.matrix[i][i] += 1e-12;
    }
    let rhs = system.rhs;
    let solved = solve(system.matrix, rhs.iter().map(|row| row.to_vec()).collect())?;
    Some(
        (0..n * m)
            .map(|k| [solved[k][0], solved[k][1], solved[k][2]])
            .collect(),
    )
}

/// Build one fitted patch.
pub fn build_fit(input: &FitInput) -> Result<FitResult, PatchError> {
    validate(input)?;
    let n = input.samples_per_edge;
    let pseudo = PatchInput {
        edges: input.edges.clone(),
        neighbours: input.neighbours.clone(),
        tolerance: input.tolerance,
        samples_per_edge: n,
        max_spans: input.max_spans,
    };
    let loop_edges = chain_loop(&pseudo)?;
    let parameters = perimeter_parameters(&loop_edges);
    let grid = seed_grid(&loop_edges, n)?;
    let interior: Vec<(f64, f64, [f64; 3])> = input
        .points
        .iter()
        .copied()
        .chain(input.curves.iter().flatten().copied())
        .map(|point| {
            let (u, v) = nearest_uv(&grid, point);
            (u, v, point)
        })
        .collect();

    let mut last = PatchError {
        code: crate::patch::ERR_TOLERANCE,
        message: "tolerance could not be met".into(),
    };
    let fixed_u = input.spans_u > 0;
    let fixed_v = input.spans_v > 0;
    let iterations = if fixed_u && fixed_v {
        1
    } else {
        input.max_spans
    };
    for step in 1..=iterations {
        let spans_u = if fixed_u { input.spans_u } else { step };
        let spans_v = if fixed_v { input.spans_v } else { step };
        let knots_u = clamped_knots(input.degree_u, spans_u);
        let knots_v = clamped_knots(input.degree_v, spans_v);
        let ncp_u = spans_u + input.degree_u;
        let ncp_v = spans_v + input.degree_v;
        let mut system = FitSystem::new(ncp_u, ncp_v);

        // Boundary position rows plus soft G1/G2 rows against the neighbour.
        let width_u: Vec<f64> = (0..n)
            .map(|i| v3_dist(grid[0][i], grid[n - 1][i]).max(1e-6))
            .collect();
        let width_v: Vec<f64> = (0..n)
            .map(|j| v3_dist(grid[j][0], grid[j][n - 1]).max(1e-6))
            .collect();
        for (side_index, side) in loop_edges.iter().enumerate() {
            let neighbour = &side.neighbour;
            for (i, point) in side.edge.points.iter().enumerate() {
                let (u, v) = parameters[side_index][i];
                let (bu, du, ddu) = basis_derivatives(input.degree_u, &knots_u, u);
                let (bv, dv, ddv) = basis_derivatives(input.degree_v, &knots_v, v);
                system.row(&bu, &bv, *point, 1.0);
                let Some(nb) = neighbour else { continue };
                let on_u_side = v == 0.0 || v == 1.0;
                let (first_u, first_v) = if on_u_side {
                    (bu.clone(), dv.clone())
                } else {
                    (du.clone(), bv.clone())
                };
                let width = if on_u_side { width_u[i] } else { width_v[i] };
                system.row(
                    &first_u,
                    &first_v,
                    v3_scale(nb.cross_tangents[i], width),
                    input.tangent_weight,
                );
                if side.edge.continuity == Continuity::G2 {
                    let (second_u, second_v) = if on_u_side {
                        (bu.clone(), ddv.clone())
                    } else {
                        (ddu.clone(), bv.clone())
                    };
                    system.row(
                        &second_u,
                        &second_v,
                        v3_scale(nb.cross_curvatures[i], width * width),
                        input.curvature_weight,
                    );
                }
            }
        }
        for (u, v, point) in &interior {
            let bu = basis(input.degree_u, &knots_u, *u);
            let bv = basis(input.degree_v, &knots_v, *v);
            system.row(&bu, &bv, *point, 1.0);
        }

        let (mu, ku, k2u) = axis_matrices(input.degree_u, &knots_u, spans_u);
        let (mv, kv, k2v) = axis_matrices(input.degree_v, &knots_v, spans_v);
        let control = match solve_fit(system, input.fairness, &mu, &ku, &k2u, &mv, &kv, &k2v) {
            Some(value) => value,
            None => {
                last = PatchError {
                    code: crate::patch::ERR_SINGULAR,
                    message: "the fitted patch system is singular".into(),
                };
                continue;
            }
        };

        // Measure: boundary position, tangent and curvature, plus interior.
        let mut boundary = Vec::with_capacity(loop_edges.len());
        let mut worst: f64 = 0.0;
        for (side_index, side) in loop_edges.iter().enumerate() {
            let (mut position, mut tangent, mut curvature): (f64, f64, f64) = (0.0, 0.0, 0.0);
            for (i, point) in side.edge.points.iter().enumerate() {
                let (u, v) = parameters[side_index][i];
                let (bu, du, ddu) = basis_derivatives(input.degree_u, &knots_u, u);
                let (bv, dv, ddv) = basis_derivatives(input.degree_v, &knots_v, v);
                let at = evaluate(&control, ncp_u, ncp_v, &bu, &bv);
                position = position.max(v3_dist(at, *point));
                let Some(nb) = &side.neighbour else { continue };
                let on_u_side = v == 0.0 || v == 1.0;
                let inward = if on_u_side {
                    evaluate(&control, ncp_u, ncp_v, &bu, &dv)
                } else {
                    evaluate(&control, ncp_u, ncp_v, &du, &bv)
                };
                if let (Some(got), Some(want)) = (v3_unit(inward), v3_unit(nb.cross_tangents[i])) {
                    tangent = tangent.max(v3_dot(got, want).clamp(-1.0, 1.0).dacos());
                }
                if side.edge.continuity == Continuity::G2 {
                    let second = if on_u_side {
                        evaluate(&control, ncp_u, ncp_v, &bu, &ddv)
                    } else {
                        evaluate(&control, ncp_u, ncp_v, &ddu, &bv)
                    };
                    let width = if on_u_side { width_u[i] } else { width_v[i] };
                    curvature = curvature.max(v3_len(v3_sub(
                        second,
                        v3_scale(nb.cross_curvatures[i], width * width),
                    )));
                }
            }
            boundary.push(EdgeReport {
                max_position: position,
                max_tangent_angle_rad: tangent,
                max_curvature: curvature,
            });
            worst = worst.max(position);
            if side.neighbour.is_some() {
                worst = worst.max(tangent);
                if side.edge.continuity == Continuity::G2 {
                    worst = worst.max(curvature);
                }
            }
        }
        let mut interior_max: f64 = 0.0;
        for (u, v, point) in &interior {
            let at = evaluate(
                &control,
                ncp_u,
                ncp_v,
                &basis(input.degree_u, &knots_u, *u),
                &basis(input.degree_v, &knots_v, *v),
            );
            interior_max = interior_max.max(v3_dist(at, *point));
        }
        worst = worst.max(interior_max);
        if worst > input.tolerance {
            last = PatchError {
                code: crate::patch::ERR_TOLERANCE,
                message: format!(
                    "fitted deviation {worst:.3e} exceeds tolerance {:.3e} with {spans_u} x {spans_v} spans",
                    input.tolerance
                ),
            };
            continue;
        }
        return Ok(FitResult {
            degree_u: input.degree_u,
            degree_v: input.degree_v,
            spans_u,
            spans_v,
            control_net: control,
            knots_u,
            knots_v,
            boundary,
            interior_max,
            collapsed_corner: false,
        });
    }
    Err(last)
}

/// ABI capacity query status: only the `*len` outputs are written.
pub const FIT_ROOM: i32 = 4;
pub const FIT_ERR_NULL: i32 = -1;
pub const FIT_ERR_INPUT: i32 = -2;
pub const FIT_ERR_SIZE: i32 = -3;

/// Build a fitted patch from caller-owned flat arrays.
///
/// A first call with null control/knot buffers returns `FIT_ROOM` and writes
/// the required capacities. Refusals from the solve (for example an
/// unreachable tolerance) are the `patch::ERR_*` codes and write nothing.
///
/// # Safety
///
/// Every non-null input pointer must reference its declared element count for
/// the call; output buffers must be writable, non-overlapping and at least the
/// declared capacity. Capacity pointers must reference one initialized
/// `usize`.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_fit_patch_v1(
    edge_count: u32,
    continuities: *const u8,
    flips: *const u8,
    has_neighbour: *const u8,
    sample_offsets: *const usize,
    points: *const f64,
    tangents: *const f64,
    curvatures: *const f64,
    cross_tangents: *const f64,
    cross_curvatures: *const f64,
    point_count: u32,
    interior_points: *const f64,
    curve_count: u32,
    curve_offsets: *const usize,
    curve_points: *const f64,
    degree_u: u32,
    degree_v: u32,
    spans_u: u32,
    spans_v: u32,
    max_spans: u32,
    fairness: f64,
    tangent_weight: f64,
    curvature_weight: f64,
    tolerance: f64,
    samples_per_edge: u32,
    out_degree_u: *mut u32,
    out_degree_v: *mut u32,
    out_spans_u: *mut u32,
    out_spans_v: *mut u32,
    out_collapsed: *mut u8,
    out_rows_u: *mut usize,
    out_rows_v: *mut usize,
    out_control: *mut f64,
    out_knots_len_u: *mut usize,
    out_knots_len_v: *mut usize,
    out_knots_u: *mut f64,
    out_knots_v: *mut f64,
    out_reports: *mut f64,
    out_interior_max: *mut f64,
) -> i32 {
    let count = edge_count as usize;
    if !(2..=MAX_FIT_EDGES).contains(&count)
        || !(1..=MAX_FIT_DEGREE as u32).contains(&degree_u)
        || !(1..=MAX_FIT_DEGREE as u32).contains(&degree_v)
        || spans_u > MAX_FIT_SPANS as u32
        || spans_v > MAX_FIT_SPANS as u32
        || !(1..=MAX_FIT_SPANS as u32).contains(&max_spans)
        || !(4..=crate::patch::MAX_SAMPLES as u32).contains(&samples_per_edge)
        || !tolerance.is_finite()
        || tolerance <= 0.0
        || !fairness.is_finite()
        || fairness < 0.0
        || !tangent_weight.is_finite()
        || tangent_weight < 0.0
        || !curvature_weight.is_finite()
        || curvature_weight < 0.0
    {
        return FIT_ERR_INPUT;
    }
    let Some(offsets) = (unsafe { checked_slice(sample_offsets, count + 1) }) else {
        return FIT_ERR_NULL;
    };
    let total = offsets[count];
    if offsets[0] != 0 || total > MAX_FIT_EDGES * crate::patch::MAX_SAMPLES {
        return FIT_ERR_INPUT;
    }
    let (Some(codes), Some(flags), Some(present)) = (
        unsafe { checked_slice(continuities, count) },
        unsafe { checked_slice(flips, count) },
        unsafe { checked_slice(has_neighbour, count) },
    ) else {
        return FIT_ERR_NULL;
    };
    let any_neighbour = present.iter().any(|flag| *flag != 0);
    for (address, elements) in [
        (points as usize, total * 3),
        (tangents as usize, total * 3),
        (curvatures as usize, total * 3),
        (sample_offsets as usize, count + 1),
    ] {
        if !raw_span_is_valid(address as *const u8, elements * std::mem::size_of::<f64>()) {
            return FIT_ERR_NULL;
        }
    }
    if any_neighbour
        && (!raw_span_is_valid(cross_tangents, total * 3)
            || !raw_span_is_valid(cross_curvatures, total * 3))
    {
        return FIT_ERR_NULL;
    }
    let point_total = point_count as usize;
    if point_total > 0 && !raw_span_is_valid(interior_points, point_total * 3) {
        return FIT_ERR_NULL;
    }
    let curve_total = curve_count as usize;
    if curve_total > 0 {
        let Some(curve_starts) = (unsafe { checked_slice(curve_offsets, curve_total + 1) }) else {
            return FIT_ERR_NULL;
        };
        if curve_starts[0] != 0 || curve_starts[curve_total] > MAX_FIT_CONSTRAINTS {
            return FIT_ERR_INPUT;
        }
        if !raw_span_is_valid(curve_points, curve_starts[curve_total] * 3) {
            return FIT_ERR_NULL;
        }
    }
    // Outputs must not alias inputs.
    let curve_sample_total = if curve_total > 0 {
        (unsafe { checked_slice(curve_offsets, curve_total + 1).unwrap() })[curve_total]
    } else {
        0
    };
    let mut input_ranges: Vec<(usize, usize)> = vec![
        (points as usize, total * 3 * 8),
        (tangents as usize, total * 3 * 8),
        (curvatures as usize, total * 3 * 8),
        (sample_offsets as usize, (count + 1) * 8),
        (interior_points as usize, point_total * 3 * 8),
        (curve_points as usize, curve_sample_total * 3 * 8),
    ];
    if any_neighbour {
        input_ranges.push((cross_tangents as usize, total * 3 * 8));
        input_ranges.push((cross_curvatures as usize, total * 3 * 8));
    }
    for output in [
        (out_control as usize, 0usize),
        (out_knots_u as usize, 0usize),
        (out_knots_v as usize, 0usize),
        (out_reports as usize, count * 3 * 8),
        (out_interior_max as usize, 8),
        (out_degree_u as usize, 4),
        (out_degree_v as usize, 4),
        (out_spans_u as usize, 4),
        (out_spans_v as usize, 4),
        (out_collapsed as usize, 1),
    ] {
        if output.0 == 0 {
            continue;
        }
        for (start, length) in &input_ranges {
            if *start != 0 && *length != 0 && ranges_overlap(output.0, output.1, *start, *length) {
                return FIT_ERR_NULL;
            }
        }
    }

    let mut edges = Vec::with_capacity(count);
    let mut neighbours = Vec::with_capacity(count);
    for edge in 0..count {
        let start = offsets[edge];
        let end = offsets[edge + 1];
        if end < start || end - start != samples_per_edge as usize {
            return FIT_ERR_INPUT;
        }
        let slice = |array: *const f64| -> Option<Vec<[f64; 3]>> {
            let raw = unsafe { checked_slice(array.add(start * 3), (end - start) * 3) }?;
            Some(raw.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect())
        };
        let (Some(edge_points), Some(edge_tangents), Some(edge_curvatures)) =
            (slice(points), slice(tangents), slice(curvatures))
        else {
            return FIT_ERR_NULL;
        };
        let Some(continuity) = Continuity::from_code(codes[edge]) else {
            return FIT_ERR_INPUT;
        };
        edges.push(BoundaryEdge {
            points: edge_points,
            tangents: edge_tangents,
            curvatures: edge_curvatures,
            continuity,
            flip: flags[edge] != 0,
        });
        if present[edge] != 0 {
            let (Some(ct), Some(cc)) = (slice(cross_tangents), slice(cross_curvatures)) else {
                return FIT_ERR_NULL;
            };
            neighbours.push(Some(Neighbour {
                cross_tangents: ct,
                cross_curvatures: cc,
            }));
        } else {
            neighbours.push(None);
        }
    }
    let interior_point_list: Vec<[f64; 3]> = if point_total > 0 {
        let raw = unsafe { checked_slice(interior_points, point_total * 3) }.unwrap();
        raw.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect()
    } else {
        Vec::new()
    };
    let mut interior_curves = Vec::new();
    if curve_total > 0 {
        let curve_starts = unsafe { checked_slice(curve_offsets, curve_total + 1) }.unwrap();
        let raw = unsafe { checked_slice(curve_points, curve_starts[curve_total] * 3).unwrap() };
        for curve in 0..curve_total {
            let start = curve_starts[curve] * 3;
            let end = curve_starts[curve + 1] * 3;
            if end <= start {
                return FIT_ERR_INPUT;
            }
            interior_curves.push(
                raw[start..end]
                    .chunks_exact(3)
                    .map(|c| [c[0], c[1], c[2]])
                    .collect(),
            );
        }
    }
    let input = FitInput {
        edges,
        neighbours,
        points: interior_point_list,
        curves: interior_curves,
        degree_u: degree_u as usize,
        degree_v: degree_v as usize,
        spans_u: spans_u as usize,
        spans_v: spans_v as usize,
        max_spans: max_spans as usize,
        fairness,
        tangent_weight,
        curvature_weight,
        tolerance,
        samples_per_edge: samples_per_edge as usize,
    };
    let rows_u_max = max_spans as usize + degree_u as usize;
    let rows_v_max = max_spans as usize + degree_v as usize;
    if out_control.is_null() && out_knots_u.is_null() && out_knots_v.is_null() {
        if out_rows_u.is_null() || out_rows_v.is_null() {
            return FIT_ERR_NULL;
        }
        unsafe {
            *out_rows_u = rows_u_max;
            *out_rows_v = rows_v_max;
            if !out_knots_len_u.is_null() {
                *out_knots_len_u = rows_u_max + 1;
            }
            if !out_knots_len_v.is_null() {
                *out_knots_len_v = rows_v_max + 1;
            }
        }
        return FIT_ROOM;
    }
    if !raw_span_is_valid(out_rows_u, 1)
        || !raw_span_is_valid(out_rows_v, 1)
        || !raw_span_is_valid(out_knots_len_u, 1)
        || !raw_span_is_valid(out_knots_len_v, 1)
    {
        return FIT_ERR_NULL;
    }
    let (rows_u_cap, rows_v_cap, knots_u_cap, knots_v_cap) =
        unsafe { (*out_rows_u, *out_rows_v, *out_knots_len_u, *out_knots_len_v) };
    if rows_u_cap < rows_u_max
        || rows_v_cap < rows_v_max
        || knots_u_cap < rows_u_max + 1
        || knots_v_cap < rows_v_max + 1
    {
        return FIT_ERR_SIZE;
    }
    let result = match build_fit(&input) {
        Ok(value) => value,
        Err(error) => return error.code,
    };
    let rows_u = result.spans_u + result.degree_u;
    let rows_v = result.spans_v + result.degree_v;
    let Some(control) = (unsafe { checked_slice_mut(out_control, rows_u * rows_v * 3) }) else {
        return FIT_ERR_NULL;
    };
    let Some(knots_u_out) =
        (unsafe { checked_slice_mut(out_knots_u, rows_u + result.degree_u + 1) })
    else {
        return FIT_ERR_NULL;
    };
    let Some(knots_v_out) =
        (unsafe { checked_slice_mut(out_knots_v, rows_v + result.degree_v + 1) })
    else {
        return FIT_ERR_NULL;
    };
    let Some(reports) = (unsafe { checked_slice_mut(out_reports, count * 3) }) else {
        return FIT_ERR_NULL;
    };
    for (slot, point) in result.control_net.iter().enumerate() {
        control[slot * 3..slot * 3 + 3].copy_from_slice(point);
    }
    knots_u_out.copy_from_slice(&result.knots_u);
    knots_v_out.copy_from_slice(&result.knots_v);
    for (edge, report) in result.boundary.iter().enumerate() {
        reports[edge * 3] = report.max_position;
        reports[edge * 3 + 1] = report.max_tangent_angle_rad;
        reports[edge * 3 + 2] = report.max_curvature;
    }
    unsafe {
        *out_rows_u = rows_u;
        *out_rows_v = rows_v;
        *out_degree_u = result.degree_u as u32;
        *out_degree_v = result.degree_v as u32;
        *out_spans_u = result.spans_u as u32;
        *out_spans_v = result.spans_v as u32;
        if !out_collapsed.is_null() {
            *out_collapsed = u8::from(result.collapsed_corner);
        }
        if !out_interior_max.is_null() {
            *out_interior_max = result.interior_max;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(a: [f64; 3], b: [f64; 3], n: usize) -> Vec<[f64; 3]> {
        (0..n)
            .map(|i| v3_add(a, v3_scale(v3_sub(b, a), i as f64 / (n - 1) as f64)))
            .collect()
    }

    fn edge(points: Vec<[f64; 3]>) -> BoundaryEdge {
        let n = points.len();
        BoundaryEdge {
            tangents: (0..n)
                .map(|i| {
                    v3_unit(v3_sub(
                        points[(i + 1).min(n - 1)],
                        points[i.saturating_sub(1)],
                    ))
                    .unwrap_or([1.0, 0.0, 0.0])
                })
                .collect(),
            curvatures: vec![[0.0; 3]; n],
            continuity: Continuity::G0,
            flip: false,
            points,
        }
    }

    fn quad(n: usize) -> Vec<BoundaryEdge> {
        vec![
            edge(line([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], n)),
            edge(line([1.0, 0.0, 0.0], [1.0, 1.0, 0.0], n)),
            edge(line([1.0, 1.0, 0.0], [0.0, 1.0, 0.0], n)),
            edge(line([0.0, 1.0, 0.0], [0.0, 0.0, 0.0], n)),
        ]
    }

    fn input(edges: Vec<BoundaryEdge>, n: usize) -> FitInput {
        let count = edges.len();
        FitInput {
            edges,
            neighbours: vec![None; count],
            points: Vec::new(),
            curves: Vec::new(),
            degree_u: 3,
            degree_v: 3,
            spans_u: 0,
            spans_v: 0,
            max_spans: 4,
            fairness: 0.0,
            tangent_weight: 1.0,
            curvature_weight: 1.0,
            tolerance: 1e-6,
            samples_per_edge: n,
        }
    }

    #[test]
    fn planar_square_fits_exactly() {
        let result = build_fit(&input(quad(17), 17)).expect("a planar square must fit");
        assert!(result.boundary.iter().all(|r| r.max_position < 1e-9));
        assert!(result.interior_max == 0.0);
        assert_eq!(result.boundary.len(), 4);
    }

    #[test]
    fn interior_point_is_honoured() {
        let mut request = input(quad(17), 17);
        request.points = vec![[0.5, 0.5, 0.25]];
        let result = build_fit(&request).expect("an interior point must fit");
        assert!(result.interior_max < 1e-6);
        let ncp = result.spans_u + result.degree_u;
        let at = evaluate(
            &result.control_net,
            ncp,
            ncp,
            &basis(result.degree_u, &result.knots_u, 0.5),
            &basis(result.degree_v, &result.knots_v, 0.5),
        );
        assert!(v3_dist(at, [0.5, 0.5, 0.25]) < 1e-6);
    }

    #[test]
    fn interior_curve_is_honoured() {
        let mut request = input(quad(17), 17);
        request.max_spans = 8;
        request.curves = vec![(0..9)
            .map(|i| {
                let t = i as f64 / 8.0;
                [t, 0.5, 0.2 * (t * std::f64::consts::PI).dsin()]
            })
            .collect()];
        let result = build_fit(&request).expect("an interior curve must fit");
        assert!(result.interior_max < 1e-4);
    }

    #[test]
    fn fairness_and_degree_change_the_answer() {
        let base = build_fit(&input(quad(17), 17)).expect("planar fit");
        let mut fair = input(quad(17), 17);
        fair.tolerance = 0.05;
        fair.points = vec![[0.5, 0.5, 0.1]];
        let plain = build_fit(&fair).expect("point fit");
        fair.fairness = 1e-2;
        let stiff = build_fit(&fair).expect("stiffened fit");
        assert_ne!(plain.control_net, stiff.control_net);
        let mut quadratic = input(quad(17), 17);
        quadratic.degree_u = 2;
        quadratic.degree_v = 2;
        let result = build_fit(&quadratic).expect("degree 2 fit");
        assert_eq!((result.degree_u, result.degree_v), (2, 2));
        assert_ne!(result.control_net, base.control_net);
    }

    #[test]
    fn g1_against_a_neighbour_is_measured() {
        let n = 17;
        let mut edges = quad(n);
        edges[0].continuity = Continuity::G1;
        let mut request = input(edges, n);
        request.neighbours[0] = Some(Neighbour {
            cross_tangents: vec![[0.0, 1.0, 0.0]; n],
            cross_curvatures: vec![[0.0; 3]; n],
        });
        let result = build_fit(&request).expect("G1 fit");
        assert!(result.boundary[0].max_tangent_angle_rad < 1e-3);
        request.neighbours[0] = None;
        assert_eq!(
            build_fit(&request).unwrap_err().code,
            crate::patch::ERR_NEIGHBOUR_REQUIRED
        );
    }

    #[test]
    fn derivative_basis_matches_finite_differences() {
        let knots = clamped_knots(3, 3);
        let h1 = 1e-6;
        let h2 = 1e-4;
        for t in [0.1, 0.3, 0.55, 0.8] {
            let (n0, n1, n2) = basis_derivatives(3, &knots, t);
            let plus = basis(3, &knots, t + h1);
            let minus = basis(3, &knots, t - h1);
            let fd1: Vec<f64> = plus
                .iter()
                .zip(&minus)
                .map(|(a, b)| (a - b) / (2.0 * h1))
                .collect();
            let plus2 = basis(3, &knots, t + h2);
            let minus2 = basis(3, &knots, t - h2);
            for i in 0..n0.len() {
                assert!((n1[i] - fd1[i]).abs() < 1e-5, "first derivative {i} at {t}");
                let fd2 = (plus2[i] - 2.0 * n0[i] + minus2[i]) / (h2 * h2);
                assert!((n2[i] - fd2).abs() < 1e-2, "second derivative {i} at {t}");
            }
        }
    }
}
