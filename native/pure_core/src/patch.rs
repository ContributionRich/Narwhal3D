//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Continuity-matched boundary surface construction. This is the shared
//! engine for the boundary patch (2/3/4 edges) and the fitted patch (N edges
//! plus interior constraints). It owns portable mathematics only; the host
//! turns the returned control net into an exact NURBS surface through this
//! repository's existing kernel and recipe path. There is no Python solver.
//!
//! Verified public references (each confirmed to be a real publication):
//! - S. A. Coons, *Surfaces for Computer-Aided Design of Space Forms*, MIT
//!   Project MAC report MAC-TR-41, June 1967, DOI 10.21236/AD0663504. The
//!   transfinite Boolean-sum patch used for the four-sided case.
//! - W. J. Gordon, *Blending-Function Methods of Bivariate and Multivariate
//!   Interpolation and Approximation*, SIAM J. Numer. Anal. 8(1), 1971,
//!   pp. 158-177, DOI 10.1137/0708019. The interpolation-projector and
//!   Boolean-sum formulation. (Gordon's 1969 reports are different papers.)
//! - G. Farin, *Curves and Surfaces for CAGD: A Practical Guide*, 5th ed.,
//!   Morgan Kaufmann, 2001/2002, ISBN 978-1-55860-737-8, chapters 20 and 22.
//!   The geometric-continuity interpretation of G0/G1/G2 used here.
//! - L. Piegl and W. Tiller, *The NURBS Book*, 2nd ed., Springer, 1997,
//!   ISBN 978-3-540-61545-3, chapters 5, 6 and 10. Clamped knot vectors,
//!   de Boor evaluation and least-squares surface fitting.
//!
//! `OURS:` marks project choices (sample caps, span cap, collapsed-corner
//! convention, derivative magnitude rule) that are not from a reference.

// The least-squares assembly is clearer with explicit index arithmetic than
// with iterator gymnastics; the C ABI necessarily takes many flat arguments.
#![allow(
    clippy::needless_range_loop,
    clippy::too_many_arguments,
    clippy::type_complexity
)]

use crate::detmath::DetMath;
use crate::{checked_slice, checked_slice_mut, raw_span_is_valid};

pub const CONT_G0: u8 = 0;
pub const CONT_G1: u8 = 1;
pub const CONT_G2: u8 = 2;

pub const ERR_INVALID_INPUT: i32 = -1;
pub const ERR_EDGE_COUNT: i32 = -2;
pub const ERR_SAMPLE_COUNT: i32 = -3;
pub const ERR_NOT_FINITE: i32 = -4;
pub const ERR_NOT_CLOSED: i32 = -5;
pub const ERR_NEIGHBOUR_REQUIRED: i32 = -6;
pub const ERR_TOLERANCE: i32 = -7;
pub const ERR_DEGENERATE: i32 = -8;
pub const ERR_SINGULAR: i32 = -9;
pub const ERR_FOLDED: i32 = -10;

/// `OURS`: bounded work per call. 129 samples/edge and 12 spans/direction keep
/// the interior normal-equation solve below a few thousand entries.
pub const MAX_SAMPLES: usize = 129;
pub const MIN_SAMPLES: usize = 4;
pub const MAX_SPANS: usize = 12;
pub const MAX_EDGES: usize = 4;

type V3 = [f64; 3];
const ZERO: V3 = [0.0, 0.0, 0.0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Continuity {
    G0,
    G1,
    G2,
}

impl Continuity {
    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            CONT_G0 => Some(Self::G0),
            CONT_G1 => Some(Self::G1),
            CONT_G2 => Some(Self::G2),
            _ => None,
        }
    }

    pub fn code(self) -> u8 {
        match self {
            Self::G0 => CONT_G0,
            Self::G1 => CONT_G1,
            Self::G2 => CONT_G2,
        }
    }

    /// G0/G1 carry one transversal derivative per end (cubic Hermite); G2
    /// needs a second derivative as well, hence a quintic blend.
    pub fn degree(self) -> usize {
        match self {
            Self::G0 | Self::G1 => 3,
            Self::G2 => 5,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BoundaryEdge {
    pub points: Vec<V3>,
    /// Unit tangent along `points`, in the same direction.
    pub tangents: Vec<V3>,
    /// Curvature vector d²P/ds² along `points`.
    pub curvatures: Vec<V3>,
    pub continuity: Continuity,
    /// Manual direction reversal requested by the caller.
    pub flip: bool,
}

/// Cross-boundary data from the surface adjacent to an edge.
#[derive(Clone, Debug, PartialEq)]
pub struct Neighbour {
    /// Direction from the neighbour INTO the patch.
    pub cross_tangents: Vec<V3>,
    /// Second derivative in that inward direction.
    pub cross_curvatures: Vec<V3>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PatchInput {
    pub edges: Vec<BoundaryEdge>,
    /// Parallel to `edges`; `None` means no adjacent surface.
    pub neighbours: Vec<Option<Neighbour>>,
    pub tolerance: f64,
    /// Uniform samples per edge, including both ends.
    pub samples_per_edge: usize,
    pub max_spans: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EdgeReport {
    pub max_position: f64,
    pub max_tangent_angle_rad: f64,
    pub max_curvature: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PatchResult {
    pub degree_u: usize,
    pub degree_v: usize,
    pub spans_u: usize,
    pub spans_v: usize,
    /// Row-major `rows_v` rows of `rows_u` control points.
    pub control_net: Vec<V3>,
    pub knots_u: Vec<f64>,
    pub knots_v: Vec<f64>,
    /// Per input edge, in the caller's original order.
    pub edges: Vec<EdgeReport>,
    /// A three-edge patch has one collapsed side; G1/G2 at that corner is
    /// undefined and the host must report it as a documented limit.
    pub collapsed_corner: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PatchError {
    pub code: i32,
    pub message: String,
}

impl PatchError {
    fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn length(a: V3) -> f64 {
    dot(a, a).sqrt()
}
fn distance(a: V3, b: V3) -> f64 {
    length(sub(a, b))
}
fn unit(a: V3) -> Option<V3> {
    let n = length(a);
    if !n.is_finite() || n <= 1e-14 {
        None
    } else {
        Some(scale(a, 1.0 / n))
    }
}
fn angle(a: V3, b: V3) -> f64 {
    match (unit(a), unit(b)) {
        (Some(u), Some(v)) => dot(u, v).clamp(-1.0, 1.0).dacos(),
        _ => 0.0,
    }
}
fn finite_point(p: V3) -> bool {
    p.iter().all(|c| c.is_finite())
}

fn reversed(edge: BoundaryEdge) -> BoundaryEdge {
    let mut out = edge;
    out.points.reverse();
    out.tangents.reverse();
    out.curvatures.reverse();
    for tangent in &mut out.tangents {
        *tangent = scale(*tangent, -1.0);
    }
    // `flip` records the caller's request only; the running orientation is
    // tracked separately by `Oriented::reversed`.
    out
}

fn reversed_neighbour(neighbour: Option<Neighbour>) -> Option<Neighbour> {
    neighbour.map(|mut n| {
        n.cross_tangents.reverse();
        n.cross_curvatures.reverse();
        n
    })
}

fn validate(input: &PatchInput) -> Result<(), PatchError> {
    if !(2..=MAX_EDGES).contains(&input.edges.len()) {
        return Err(PatchError::new(
            ERR_EDGE_COUNT,
            "a boundary patch needs 2, 3 or 4 edges",
        ));
    }
    if input.neighbours.len() != input.edges.len() {
        return Err(PatchError::new(
            ERR_INVALID_INPUT,
            "one neighbour record is required per edge",
        ));
    }
    if !(MIN_SAMPLES..=MAX_SAMPLES).contains(&input.samples_per_edge) {
        return Err(PatchError::new(
            ERR_SAMPLE_COUNT,
            "samples per edge must be between 4 and 129",
        ));
    }
    if !(1..=MAX_SPANS).contains(&input.max_spans) {
        return Err(PatchError::new(
            ERR_INVALID_INPUT,
            "max spans must be between 1 and 12",
        ));
    }
    if !input.tolerance.is_finite() || input.tolerance <= 0.0 {
        return Err(PatchError::new(
            ERR_INVALID_INPUT,
            "tolerance must be a positive finite distance",
        ));
    }
    for (index, edge) in input.edges.iter().enumerate() {
        let n = input.samples_per_edge;
        if edge.points.len() != n || edge.tangents.len() != n || edge.curvatures.len() != n {
            return Err(PatchError::new(
                ERR_SAMPLE_COUNT,
                format!("edge {index} has a wrong sample count"),
            ));
        }
        if edge
            .points
            .iter()
            .chain(&edge.tangents)
            .chain(&edge.curvatures)
            .any(|p| !finite_point(*p))
        {
            return Err(PatchError::new(
                ERR_NOT_FINITE,
                format!("edge {index} has a non-finite sample"),
            ));
        }
        if edge.continuity != Continuity::G0 && input.neighbours[index].is_none() {
            return Err(PatchError::new(
                ERR_NEIGHBOUR_REQUIRED,
                format!(
                    "edge {index} asks for {:?} but has no adjacent surface",
                    edge.continuity
                ),
            ));
        }
        if let Some(neighbour) = &input.neighbours[index] {
            if neighbour.cross_tangents.len() != n || neighbour.cross_curvatures.len() != n {
                return Err(PatchError::new(
                    ERR_SAMPLE_COUNT,
                    format!("edge {index} neighbour has a wrong sample count"),
                ));
            }
            if neighbour
                .cross_tangents
                .iter()
                .chain(&neighbour.cross_curvatures)
                .any(|p| !finite_point(*p))
            {
                return Err(PatchError::new(
                    ERR_NOT_FINITE,
                    format!("edge {index} neighbour has a non-finite sample"),
                ));
            }
        }
    }
    Ok(())
}

/// One side of the patch loop with its running orientation.
#[derive(Clone, Debug)]
pub(crate) struct Oriented {
    pub(crate) edge: BoundaryEdge,
    pub(crate) neighbour: Option<Neighbour>,
    /// The caller's edge index, or `None` for a generated side.
    index: Option<usize>,
    /// True when this side currently runs opposite to the caller's samples.
    reversed: bool,
}

impl Oriented {
    pub(crate) fn from_input(
        edge: &BoundaryEdge,
        neighbour: &Option<Neighbour>,
        index: usize,
    ) -> Self {
        let mut side = Self {
            edge: edge.clone(),
            neighbour: neighbour.clone(),
            index: Some(index),
            reversed: false,
        };
        if edge.flip {
            side.reverse();
        }
        side
    }

    fn generated(edge: BoundaryEdge) -> Self {
        Self {
            edge,
            neighbour: None,
            index: None,
            reversed: false,
        }
    }

    pub(crate) fn reverse(&mut self) {
        self.edge = reversed(self.edge.clone());
        self.neighbour = reversed_neighbour(self.neighbour.clone());
        self.reversed = !self.reversed;
    }

    fn reversed_copy(&self) -> Self {
        let mut out = self.clone();
        out.reverse();
        out
    }

    pub(crate) fn start(&self) -> V3 {
        self.edge.points[0]
    }

    pub(crate) fn end(&self) -> V3 {
        *self.edge.points.last().unwrap()
    }
}

pub(crate) fn chain_loop(input: &PatchInput) -> Result<Vec<Oriented>, PatchError> {
    let mut items: Vec<Oriented> = input
        .edges
        .iter()
        .zip(&input.neighbours)
        .enumerate()
        .map(|(index, (edge, neighbour))| Oriented::from_input(edge, neighbour, index))
        .collect();
    let mut ordered = vec![items.remove(0)];
    while !items.is_empty() {
        let end = ordered.last().unwrap().end();
        let mut hit = None;
        for (index, item) in items.iter().enumerate() {
            if distance(end, item.start()) <= input.tolerance {
                hit = Some((index, false));
                break;
            }
            if distance(end, item.end()) <= input.tolerance {
                hit = Some((index, true));
                break;
            }
        }
        let Some((index, needs_reverse)) = hit else {
            return Err(PatchError::new(
                ERR_NOT_CLOSED,
                "the boundary edges do not meet end to end within tolerance",
            ));
        };
        let mut item = items.remove(index);
        if needs_reverse {
            item.reverse();
        }
        ordered.push(item);
    }
    if distance(ordered.last().unwrap().end(), ordered[0].start()) > input.tolerance {
        return Err(PatchError::new(
            ERR_NOT_CLOSED,
            "the boundary edges do not close into a loop within tolerance",
        ));
    }
    // Normalise the traversal so side 0 runs into side 1 at its END. A loop
    // assembled the other way would pair the wrong corners.
    let end0 = ordered[0].end();
    if distance(end0, ordered[1].start()) > distance(end0, ordered[1].end()) {
        ordered = ordered
            .into_iter()
            .rev()
            .map(|item| item.reversed_copy())
            .collect();
    }
    Ok(ordered)
}

fn connector(a: V3, b: V3, n: usize) -> BoundaryEdge {
    let step = sub(b, a);
    let tangent = unit(step).unwrap_or([1.0, 0.0, 0.0]);
    BoundaryEdge {
        points: (0..n)
            .map(|i| add(a, scale(step, i as f64 / (n - 1) as f64)))
            .collect(),
        tangents: vec![tangent; n],
        curvatures: vec![ZERO; n],
        continuity: Continuity::G0,
        flip: false,
    }
}

/// Expand the aligned input into the four sides of the parametric square:
/// bottom (u at v=0), right (v at u=1), top (u at v=1, reversed) and left
/// (v at u=0, reversed). Also returns whether the patch has a collapsed corner.
fn expand_loop(input: &PatchInput, n: usize) -> Result<([Oriented; 4], bool), PatchError> {
    match input.edges.len() {
        4 => {
            let loop_edges = chain_loop(input)?;
            // e0: A->B, e1: B->C, e2: C->D, e3: D->A.
            Ok((
                [
                    loop_edges[0].clone(),
                    loop_edges[1].clone(),
                    loop_edges[2].reversed_copy(),
                    loop_edges[3].reversed_copy(),
                ],
                false,
            ))
        }
        3 => {
            let loop_edges = chain_loop(input)?;
            // e0: A->B, e1: B->C, e2: C->A. The top side collapses at C.
            let corner = loop_edges[1].end();
            let collapsed = BoundaryEdge {
                points: vec![corner; n],
                tangents: vec![ZERO; n],
                curvatures: vec![ZERO; n],
                continuity: Continuity::G0,
                flip: false,
            };
            Ok((
                [
                    loop_edges[0].clone(),
                    loop_edges[1].clone(),
                    Oriented::generated(collapsed),
                    loop_edges[2].reversed_copy(),
                ],
                true,
            ))
        }
        2 => {
            // Two edges are opposite sides. Orient the second parallel to the
            // first, then join the ends with straight connectors.
            let first = Oriented::from_input(&input.edges[0], &input.neighbours[0], 0);
            let mut second = Oriented::from_input(&input.edges[1], &input.neighbours[1], 1);
            let a0 = first.start();
            let a1 = first.end();
            if distance(a0, second.start()) > distance(a0, second.end()) {
                second.reverse();
            }
            let b0 = second.start();
            let b1 = second.end();
            // `second` now runs left to right like `first`, so it is already
            // the top side in the same direction as the bottom.
            Ok((
                [
                    first.clone(),
                    Oriented::generated(connector(a1, b1, n)),
                    second,
                    Oriented::generated(connector(a0, b0, n)),
                ],
                false,
            ))
        }
        _ => Err(PatchError::new(
            ERR_EDGE_COUNT,
            "a boundary patch needs 2, 3 or 4 edges",
        )),
    }
}

pub(crate) fn clamped_knots(degree: usize, spans: usize) -> Vec<f64> {
    let mut knots = vec![0.0; degree + 1];
    for k in 1..spans {
        knots.push(k as f64 / spans as f64);
    }
    knots.extend(std::iter::repeat_n(1.0, degree + 1));
    knots
}

/// Cox-de Boor basis values at `t` for a clamped knot vector.
pub fn basis(degree: usize, knots: &[f64], t: f64) -> Vec<f64> {
    let count = knots.len() - degree - 1;
    let mut span = if t <= knots[degree] {
        degree
    } else if t >= knots[count] {
        count - 1
    } else {
        (degree..count)
            .find(|&k| t < knots[k + 1])
            .unwrap_or(count - 1)
    };
    span = span.min(count - 1);
    // Algorithm A2.2 of Piegl & Tiller, The NURBS Book (2nd ed., 1997).
    let mut values = vec![0.0; degree + 1];
    values[0] = 1.0;
    for order in 1..=degree {
        let mut saved = 0.0;
        for r in 0..order {
            let denominator = knots[span + r + 1] - knots[span - order + r + 1];
            let temp = if denominator.abs() > 1e-15 {
                values[r] / denominator
            } else {
                0.0
            };
            let left = t - knots[span - order + r + 1];
            let right = knots[span + r + 1] - t;
            values[r] = saved + right * temp;
            saved = left * temp;
        }
        values[order] = saved;
    }
    let mut out = vec![0.0; count];
    for (offset, value) in values.into_iter().enumerate() {
        let index = span - degree + offset;
        out[index] = value;
    }
    out
}

pub(crate) fn solve(mut matrix: Vec<Vec<f64>>, mut rhs: Vec<Vec<f64>>) -> Option<Vec<Vec<f64>>> {
    let n = matrix.len();
    if n == 0 {
        return Some(rhs);
    }
    let columns = rhs.first().map_or(0, Vec::len);
    for column in 0..n {
        let mut pivot = column;
        for row in column + 1..n {
            if matrix[row][column].abs() > matrix[pivot][column].abs() {
                pivot = row;
            }
        }
        if matrix[pivot][column].abs() < 1e-14 {
            return None;
        }
        if pivot != column {
            matrix.swap(column, pivot);
            rhs.swap(column, pivot);
        }
        let diagonal = matrix[column][column];
        for row in column + 1..n {
            let factor = matrix[row][column] / diagonal;
            if factor == 0.0 {
                continue;
            }
            for k in column..n {
                matrix[row][k] -= factor * matrix[column][k];
            }
            for k in 0..columns {
                rhs[row][k] -= factor * rhs[column][k];
            }
        }
    }
    let mut out = vec![vec![0.0; columns]; n];
    for row in (0..n).rev() {
        for k in 0..columns {
            let mut value = rhs[row][k];
            for j in row + 1..n {
                value -= matrix[row][j] * out[j][k];
            }
            out[row][k] = value / matrix[row][row];
        }
    }
    Some(out)
}

fn fit_curve(points: &[V3], degree: usize, spans: usize) -> Result<(Vec<V3>, f64), PatchError> {
    let rows = spans + degree;
    let knots = clamped_knots(degree, spans);
    let m = points.len();
    let samples: Vec<Vec<f64>> = (0..m)
        .map(|i| basis(degree, &knots, i as f64 / (m - 1) as f64))
        .collect();
    let mut matrix = vec![vec![0.0; rows]; rows];
    let mut rhs = vec![vec![0.0; 3]; rows];
    for (i, row) in samples.iter().enumerate() {
        for a in 0..rows {
            for b in a..rows {
                matrix[a][b] += row[a] * row[b];
            }
            for c in 0..3 {
                rhs[a][c] += row[a] * points[i][c];
            }
        }
    }
    for a in 0..rows {
        for b in 0..a {
            matrix[a][b] = matrix[b][a];
        }
        matrix[a][a] += 1e-12 * matrix[rows - 1][rows - 1].max(1.0);
    }
    let solved = solve(matrix, rhs)
        .ok_or_else(|| PatchError::new(ERR_SINGULAR, "the boundary curve fit is singular"))?;
    let control: Vec<V3> = solved
        .into_iter()
        .map(|row| [row[0], row[1], row[2]])
        .collect();
    let mut worst: f64 = 0.0;
    for (i, row) in samples.iter().enumerate() {
        let mut value = ZERO;
        for (point, weight) in control.iter().zip(row) {
            value = add(value, scale(*point, *weight));
        }
        worst = worst.max(distance(value, points[i]));
    }
    Ok((control, worst))
}

fn bezier_weights(degree: usize, t: f64) -> Vec<f64> {
    let mut out = vec![1.0; degree + 1];
    for k in 1..=degree {
        for j in (k..=degree).rev() {
            out[j] = out[j - 1] * t + out[j] * (1.0 - t);
        }
    }
    let q = 1.0 - t;
    for j in 0..=degree {
        for _ in 0..j {
            out[j] *= t;
        }
        for _ in 0..degree - j {
            out[j] *= q;
        }
    }
    out
}

/// Hermite-to-Bezier control points for a curve with end values `a`, `b`,
/// first derivatives `da`, `db` and second derivatives `ea`, `eb`.
fn hermite_controls(a: V3, b: V3, da: V3, db: V3, ea: V3, eb: V3, degree: usize) -> Vec<V3> {
    match degree {
        3 => vec![
            a,
            add(a, scale(da, 1.0 / 3.0)),
            sub(b, scale(db, 1.0 / 3.0)),
            b,
        ],
        5 => vec![
            a,
            add(a, scale(da, 1.0 / 5.0)),
            add(add(a, scale(da, 2.0 / 5.0)), scale(ea, 1.0 / 20.0)),
            add(sub(b, scale(db, 2.0 / 5.0)), scale(eb, 1.0 / 20.0)),
            sub(b, scale(db, 1.0 / 5.0)),
            b,
        ],
        _ => vec![a, b],
    }
}

/// Build the transversal Bezier control rows for one pair of opposite sides.
fn transversal_controls(
    self_points: &[V3],
    other_points: &[V3],
    neighbour: &Option<Neighbour>,
    inward: f64,
    degree: usize,
) -> Vec<Vec<V3>> {
    let n = self_points.len();
    let mut rows = vec![vec![ZERO; n]; degree + 1];
    for i in 0..n {
        let width = distance(self_points[i], other_points[i]);
        let first = match neighbour.as_ref().and_then(|nb| unit(nb.cross_tangents[i])) {
            Some(tangent) => scale(tangent, inward * width),
            None => sub(other_points[i], self_points[i]),
        };
        let second = neighbour
            .as_ref()
            .map(|nb| scale(nb.cross_curvatures[i], width * width))
            .unwrap_or(ZERO);
        let controls = hermite_controls(
            self_points[i],
            other_points[i],
            first,
            first,
            second,
            second,
            degree,
        );
        for (k, row) in rows.iter_mut().enumerate() {
            row[i] = controls[k];
        }
    }
    rows
}

pub(crate) fn coons_grid(sides: &[Oriented; 4]) -> Vec<Vec<V3>> {
    let n = sides[0].edge.points.len();
    let degree = sides
        .iter()
        .map(|side| side.edge.continuity.degree())
        .max()
        .unwrap_or(3);
    // bottom/top are u curves: their transversal is v. left/right are v
    // curves: their transversal is u.
    let a = transversal_controls(
        &sides[0].edge.points,
        &sides[2].edge.points,
        &sides[0].neighbour,
        1.0,
        degree,
    );
    let b = transversal_controls(
        &sides[3].edge.points,
        &sides[1].edge.points,
        &sides[3].neighbour,
        1.0,
        degree,
    );
    let p00 = sides[0].edge.points[0];
    let p10 = *sides[0].edge.points.last().unwrap();
    let p01 = sides[2].edge.points[0];
    let p11 = *sides[2].edge.points.last().unwrap();

    let mut grid = Vec::with_capacity(n);
    for j in 0..n {
        let v = j as f64 / (n - 1) as f64;
        let wv = bezier_weights(degree, v);
        let mut row = Vec::with_capacity(n);
        for i in 0..n {
            let u = i as f64 / (n - 1) as f64;
            let wu = bezier_weights(degree, u);

            // Fv: blend the v-Hermite control rows at this u.
            let mut fv = ZERO;
            for k in 0..=degree {
                fv = add(fv, scale(a[k][i], wv[k]));
            }
            // Fu: blend the u-Hermite control rows at this v.
            let mut fu = ZERO;
            for k in 0..=degree {
                fu = add(fu, scale(b[k][j], wu[k]));
            }

            // Corner correction C = sum_v(u=0,1) + sum_u(v=0,1) - bilinear.
            // Gordon Boolean sum: the two edge-family interpolants share one
            // copy of the bilinear corner extension, which is subtracted once.
            let mut c = ZERO;
            for k in 0..=degree {
                c = add(
                    c,
                    scale(add(scale(a[k][0], 1.0 - u), scale(a[k][n - 1], u)), wv[k]),
                );
                c = add(
                    c,
                    scale(add(scale(b[k][0], 1.0 - v), scale(b[k][n - 1], v)), wu[k]),
                );
            }
            let bilinear = add(
                add(scale(p00, (1.0 - u) * (1.0 - v)), scale(p10, u * (1.0 - v))),
                add(scale(p01, (1.0 - u) * v), scale(p11, u * v)),
            );
            c = sub(c, bilinear);
            row.push(add(sub(fv, c), fu));
        }
        grid.push(row);
    }
    grid
}

fn evaluate_surface(
    control: &[V3],
    rows: usize,
    degree: usize,
    knots: &[f64],
    u: f64,
    v: f64,
) -> V3 {
    let nu = basis(degree, knots, u);
    let nv = basis(degree, knots, v);
    let mut out = ZERO;
    for j in 0..rows {
        for i in 0..rows {
            out = add(out, scale(control[j * rows + i], nu[i] * nv[j]));
        }
    }
    out
}

fn evaluate_curve(control: &[V3], degree: usize, knots: &[f64], t: f64) -> V3 {
    let weights = basis(degree, knots, t);
    let mut out = ZERO;
    for (point, weight) in control.iter().zip(weights) {
        out = add(out, scale(*point, weight));
    }
    out
}

fn curve_tangent(control: &[V3], degree: usize, knots: &[f64], t: f64) -> V3 {
    let h = 1e-6;
    sub(
        evaluate_curve(control, degree, knots, (t + h).min(1.0)),
        evaluate_curve(control, degree, knots, (t - h).max(0.0)),
    )
}

fn fold_check(grid: &[Vec<V3>], collapsed: bool) -> Result<(), PatchError> {
    let n = grid.len();
    let mut reference: Option<V3> = None;
    for j in 1..n - 1 {
        for i in 1..n - 1 {
            let du = sub(grid[j][i + 1], grid[j][i - 1]);
            let dv = sub(grid[j + 1][i], grid[j - 1][i]);
            let normal = cross(du, dv);
            if length(normal) <= 1e-14 {
                if collapsed && j >= n - 2 {
                    // The collapsed top side has a zero-area Jacobian.
                    continue;
                }
                return Err(PatchError::new(
                    ERR_DEGENERATE,
                    "the boundary data collapses to zero area",
                ));
            }
            let normal = unit(normal).unwrap();
            match reference {
                None => reference = Some(normal),
                Some(r) if dot(r, normal) < -1e-6 => {
                    return Err(PatchError::new(
                        ERR_FOLDED,
                        "the boundary data folds back on itself",
                    ));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn edge_report(
    sampled: &[V3],
    tangents: &[V3],
    curve_control: &[V3],
    degree: usize,
    knots: &[f64],
    reverse: bool,
    neighbour: &Option<Neighbour>,
    curvature_scale: &[f64],
    // Surface control net plus the parametric side index: 0 bottom, 1 right,
    // 2 top, 3 left.
    surface: Option<(&[V3], usize, &[f64], usize)>,
    collapsed: bool,
) -> EdgeReport {
    let n = sampled.len();
    let mut max_position: f64 = 0.0;
    let mut max_tangent: f64 = 0.0;
    let mut max_curvature: f64 = 0.0;
    for i in 0..n {
        let t = i as f64 / (n - 1) as f64;
        let parameter = if reverse { 1.0 - t } else { t };
        let point = evaluate_curve(curve_control, degree, knots, parameter);
        max_position = max_position.max(distance(point, sampled[i]));
        if !collapsed {
            let tangent = curve_tangent(curve_control, degree, knots, parameter);
            let tangent = if reverse {
                scale(tangent, -1.0)
            } else {
                tangent
            };
            max_tangent = max_tangent.max(angle(tangent, tangents[i]));
        }
        let Some((control, rows, surface_knots, side)) = surface else {
            continue;
        };
        let Some(nb) = neighbour else {
            continue;
        };
        if collapsed {
            continue;
        }
        // The transversal is v for bottom/top and u for right/left. `at_max`
        // puts the probe just inside the patch from the high side.
        let along_u = side == 1 || side == 3;
        let at_max = side == 1 || side == 2;
        let point_at = |delta: f64| {
            if at_max {
                let q = 1.0 - delta;
                if along_u {
                    evaluate_surface(control, rows, degree, surface_knots, q, parameter)
                } else {
                    evaluate_surface(control, rows, degree, surface_knots, parameter, q)
                }
            } else if along_u {
                evaluate_surface(control, rows, degree, surface_knots, delta, parameter)
            } else {
                evaluate_surface(control, rows, degree, surface_knots, parameter, delta)
            }
        };
        let h = 1e-4;
        let edge_point = point_at(0.0);
        let inner = point_at(h);
        let inward = sub(inner, edge_point);
        if let (Some(direction), Some(wanted)) = (unit(inward), unit(nb.cross_tangents[i])) {
            max_tangent = max_tangent.max(angle(direction, wanted));
        }
        let second = sub(add(point_at(2.0 * h), edge_point), scale(inner, 2.0));
        let scale_i = curvature_scale[if reverse { n - 1 - i } else { i }];
        let wanted = scale(nb.cross_curvatures[i], scale_i);
        max_curvature = max_curvature.max(length(sub(second, wanted)));
    }
    EdgeReport {
        max_position,
        max_tangent_angle_rad: max_tangent,
        max_curvature,
    }
}

/// Build one continuity-matched boundary surface.
///
/// The result is an exact control net with clamped uniform knots. The host
/// may construct the NURBS surface directly from it and record this
/// repository's replayable exact recipe. A surface that misses tolerance is
/// never returned: spans are increased and the call finally refuses.
pub fn build_patch(input: &PatchInput) -> Result<PatchResult, PatchError> {
    validate(input)?;
    let n = input.samples_per_edge;
    let (sides, collapsed) = expand_loop(input, n)?;
    let degree = sides
        .iter()
        .map(|side| side.edge.continuity.degree())
        .max()
        .unwrap_or(3);
    let grid = coons_grid(&sides);
    fold_check(&grid, collapsed)?;

    let mut last = PatchError::new(ERR_TOLERANCE, "tolerance could not be met");
    for spans in 1..=input.max_spans {
        let knots = clamped_knots(degree, spans);
        let rows = spans + degree;
        let mut fitted = Vec::with_capacity(4);
        let mut worst_boundary: f64 = 0.0;
        for side in &sides {
            let (control, deviation) = fit_curve(&side.edge.points, degree, spans)?;
            worst_boundary = worst_boundary.max(deviation);
            fitted.push(control);
        }
        if worst_boundary > input.tolerance {
            last = PatchError::new(
                ERR_TOLERANCE,
                format!(
                    "a boundary curve deviates {worst_boundary:.3e} with {spans} span(s); tolerance is {:.3e}",
                    input.tolerance
                ),
            );
            continue;
        }

        let mut control = vec![ZERO; rows * rows];
        for j in 0..rows {
            for i in 0..rows {
                control[j * rows + i] = fitted[0][i];
                control[(rows - 1) * rows + i] = fitted[2][i];
            }
            if j > 0 && j < rows - 1 {
                control[j * rows] = fitted[3][j];
                control[j * rows + rows - 1] = fitted[1][j];
            }
        }
        // Corners belong to two fitted boundary curves. They agree when the
        // chain closed within tolerance; average only to absorb round-off.
        for (index, a, b) in [
            (0, fitted[0][0], fitted[3][0]),
            (rows - 1, fitted[0][rows - 1], fitted[1][0]),
            ((rows - 1) * rows, fitted[2][0], fitted[3][rows - 1]),
            (rows * rows - 1, fitted[2][rows - 1], fitted[1][rows - 1]),
        ] {
            control[index] = scale(add(a, b), 0.5);
        }

        // Solve the strictly interior control points against the transfinite
        // sample grid. Boundary control points are fixed, so the boundary is
        // interpolation rather than a weighted least-squares approximation.
        let mut slot_index = vec![usize::MAX; rows * rows];
        let mut interior = 0;
        for j in 1..rows - 1 {
            for i in 1..rows - 1 {
                slot_index[j * rows + i] = interior;
                interior += 1;
            }
        }
        if interior > 0 {
            let mut matrix = vec![vec![0.0; interior]; interior];
            let mut rhs = vec![vec![0.0; 3]; interior];
            for (j, sample_row) in grid.iter().enumerate() {
                let nv = basis(degree, &knots, j as f64 / (n - 1) as f64);
                for (i, sample) in sample_row.iter().enumerate() {
                    let nu = basis(degree, &knots, i as f64 / (n - 1) as f64);
                    let mut known = ZERO;
                    let mut weights = vec![0.0; interior];
                    for cj in 0..rows {
                        for ci in 0..rows {
                            let weight = nu[ci] * nv[cj];
                            if weight == 0.0 {
                                continue;
                            }
                            let index = cj * rows + ci;
                            if slot_index[index] == usize::MAX {
                                known = add(known, scale(control[index], weight));
                            } else {
                                weights[slot_index[index]] = weight;
                            }
                        }
                    }
                    let target = sub(*sample, known);
                    for a in 0..interior {
                        if weights[a] == 0.0 {
                            continue;
                        }
                        for b in a..interior {
                            matrix[a][b] += weights[a] * weights[b];
                        }
                        for c in 0..3 {
                            rhs[a][c] += weights[a] * target[c];
                        }
                    }
                }
            }
            for a in 0..interior {
                for b in 0..a {
                    matrix[a][b] = matrix[b][a];
                }
                matrix[a][a] += 1e-12;
            }
            let solved = match solve(matrix, rhs) {
                Some(value) => value,
                None => {
                    last = PatchError::new(ERR_SINGULAR, "the surface interior fit is singular");
                    continue;
                }
            };
            for j in 1..rows - 1 {
                for i in 1..rows - 1 {
                    let slot = slot_index[j * rows + i];
                    control[j * rows + i] = [solved[slot][0], solved[slot][1], solved[slot][2]];
                }
            }
        }

        // Report against the caller's original edges in their original order.
        let opposite = [2usize, 3, 0, 1];
        let mut ordered_reports: Vec<(usize, EdgeReport)> = Vec::new();
        for (slot, side) in sides.iter().enumerate() {
            let Some(original) = side.index else { continue };
            let curvature_scale: Vec<f64> = side
                .edge
                .points
                .iter()
                .zip(&sides[opposite[slot]].edge.points)
                .map(|(p, q)| distance(*p, *q).dpowi(2))
                .collect();
            let surface = Some((&control[..], rows, knots.as_slice(), slot));
            ordered_reports.push((
                original,
                edge_report(
                    &input.edges[original].points,
                    &input.edges[original].tangents,
                    &fitted[slot],
                    degree,
                    &knots,
                    side.reversed,
                    &input.neighbours[original],
                    &curvature_scale,
                    surface,
                    collapsed && slot == 2,
                ),
            ));
        }
        ordered_reports.sort_by_key(|(original, _)| *original);
        let continuities: Vec<Continuity> = ordered_reports
            .iter()
            .map(|(original, _)| input.edges[*original].continuity)
            .collect();
        let reports: Vec<EdgeReport> = ordered_reports
            .into_iter()
            .map(|(_, report)| report)
            .collect();
        // Angles are converted to an equivalent chord deviation through the
        // patch diagonal, so one document distance tolerance covers all three
        // diagnostics. `OURS:` documented conversion.
        let diagonal = sides[0]
            .edge
            .points
            .iter()
            .zip(&sides[2].edge.points)
            .map(|(p, q)| distance(*p, *q))
            .fold(0.0, f64::max)
            .max(1.0);
        // G0 enforces position only; G1 adds the tangent plane; G2 adds
        // curvature. Reporting still shows all three numbers for every edge.
        let mut worst = 0.0_f64;
        for (report, continuity) in reports.iter().zip(&continuities) {
            worst = worst.max(report.max_position);
            if *continuity != Continuity::G0 {
                worst = worst.max(report.max_tangent_angle_rad * diagonal);
            }
            if *continuity == Continuity::G2 {
                worst = worst.max(report.max_curvature);
            }
        }
        if worst > input.tolerance {
            last = PatchError::new(
                ERR_TOLERANCE,
                format!(
                    "continuity deviation {worst:.3e} exceeds tolerance {:.3e} with {spans} span(s); {}",
                    input.tolerance,
                    reports
                        .iter()
                        .map(|r| format!(
                            "p={:.1e} a={:.1e} c={:.1e}",
                            r.max_position, r.max_tangent_angle_rad, r.max_curvature
                        ))
                        .collect::<Vec<_>>()
                        .join("; ")
                ),
            );
            continue;
        }
        return Ok(PatchResult {
            degree_u: degree,
            degree_v: degree,
            spans_u: spans,
            spans_v: spans,
            control_net: control,
            knots_u: knots.clone(),
            knots_v: knots,
            edges: reports,
            collapsed_corner: collapsed,
        });
    }
    Err(last)
}

/// ABI status for a capacity query: only the two `*len` outputs are written.
pub const PATCH_ROOM: i32 = 4;
pub const PATCH_ERR_NULL: i32 = -1;
pub const PATCH_ERR_INPUT: i32 = -2;
pub const PATCH_ERR_SIZE: i32 = -3;

pub(crate) fn ranges_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_end) = a.checked_add(a_len) else {
        return true;
    };
    let Some(b_end) = b.checked_add(b_len) else {
        return true;
    };
    a < b_end && b < a_end
}

/// Build a continuity-matched boundary patch from caller-owned flat arrays.
///
/// `sample_offsets` has `edge_count + 1` entries into the per-sample arrays,
/// which each hold three doubles per sample. The first call may pass null data
/// buffers with zero capacities to learn the required control/knots lengths
/// (status `PATCH_ROOM`); the second call with those capacities returns `0`.
/// Refusals write nothing except the capacity values on a `PATCH_ROOM` call.
///
/// # Safety
///
/// Every non-null input pointer must reference its declared element count for
/// the duration of the call; every non-null output pointer must reference a
/// writable, non-overlapping buffer of the declared capacity. Capacity
/// pointers must reference one initialized `usize` each. The caller must not
/// mutate any input concurrently.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_boundary_patch_v1(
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
    tolerance: f64,
    samples_per_edge: u32,
    max_spans: u32,
    out_degree: *mut u32,
    out_spans: *mut u32,
    out_collapsed: *mut u8,
    out_control_len: *mut usize,
    out_control: *mut f64,
    out_knots_len: *mut usize,
    out_knots: *mut f64,
    out_reports: *mut f64,
) -> i32 {
    let count = edge_count as usize;
    if !(2..=MAX_EDGES).contains(&count)
        || !(MIN_SAMPLES as u32..=MAX_SAMPLES as u32).contains(&samples_per_edge)
        || !(1..=MAX_SPANS as u32).contains(&max_spans)
        || !tolerance.is_finite()
        || tolerance <= 0.0
    {
        return PATCH_ERR_INPUT;
    }
    let Some(offsets) = (unsafe { checked_slice(sample_offsets, count + 1) }) else {
        return PATCH_ERR_NULL;
    };
    if offsets[0] != 0 || offsets[count] > MAX_EDGES * MAX_SAMPLES {
        return PATCH_ERR_INPUT;
    }
    let total = offsets[count];
    let Some(codes) = (unsafe { checked_slice(continuities, count) }) else {
        return PATCH_ERR_NULL;
    };
    let Some(flags) = (unsafe { checked_slice(flips, count) }) else {
        return PATCH_ERR_NULL;
    };
    let Some(present) = (unsafe { checked_slice(has_neighbour, count) }) else {
        return PATCH_ERR_NULL;
    };
    let input_bytes = [
        (continuities as usize, count),
        (flips as usize, count),
        (has_neighbour as usize, count),
        (sample_offsets as usize, count + 1),
        (points as usize, total * 3),
        (tangents as usize, total * 3),
        (curvatures as usize, total * 3),
    ];
    for (address, bytes) in input_bytes {
        if !raw_span_is_valid(address as *const u8, bytes) {
            return PATCH_ERR_NULL;
        }
    }
    if present.iter().any(|flag| *flag != 0) {
        for pointer in [cross_tangents, cross_curvatures] {
            if !raw_span_is_valid(pointer, total * 3) {
                return PATCH_ERR_NULL;
            }
        }
    }
    // The output arrays must not alias the input arrays.
    // Ranges are byte counts, not element counts: the u8 flag arrays and the
    // f64 sample arrays have different element sizes.
    let mut input_ranges = vec![
        (continuities as usize, count),
        (flips as usize, count),
        (has_neighbour as usize, count),
        (
            sample_offsets as usize,
            (count + 1) * std::mem::size_of::<usize>(),
        ),
        (points as usize, total * 3 * std::mem::size_of::<f64>()),
        (tangents as usize, total * 3 * std::mem::size_of::<f64>()),
        (curvatures as usize, total * 3 * std::mem::size_of::<f64>()),
    ];
    if present.iter().any(|flag| *flag != 0) {
        input_ranges.push((
            cross_tangents as usize,
            total * 3 * std::mem::size_of::<f64>(),
        ));
        input_ranges.push((
            cross_curvatures as usize,
            total * 3 * std::mem::size_of::<f64>(),
        ));
    }
    let mut outputs = vec![
        (out_reports as usize, count * 3 * std::mem::size_of::<f64>()),
        (out_degree as usize, std::mem::size_of::<u32>()),
        (out_spans as usize, std::mem::size_of::<u32>()),
        (out_collapsed as usize, std::mem::size_of::<u8>()),
        (out_control_len as usize, std::mem::size_of::<usize>()),
        (out_knots_len as usize, std::mem::size_of::<usize>()),
    ];
    // The caller declares the exact capacity in the `*len` inputs; use it for
    // alias checks instead of a worst-case bound, which could overlap unrelated
    // allocations and reject a valid call.
    let control_capacity = if out_control.is_null() {
        0
    } else if crate::raw_span_is_valid(out_control_len, 1) {
        unsafe { *out_control_len }
    } else {
        return PATCH_ERR_NULL;
    };
    let knots_capacity = if out_knots.is_null() {
        0
    } else if crate::raw_span_is_valid(out_knots_len, 1) {
        unsafe { *out_knots_len }
    } else {
        return PATCH_ERR_NULL;
    };
    if !out_control.is_null() {
        outputs.push((
            out_control as usize,
            control_capacity * 3 * std::mem::size_of::<f64>(),
        ));
    }
    if !out_knots.is_null() {
        outputs.push((
            out_knots as usize,
            knots_capacity * std::mem::size_of::<f64>(),
        ));
    }
    for (output_address, output_bytes) in outputs {
        if output_address == 0 {
            continue;
        }
        for (input_address, input_bytes) in &input_ranges {
            if *input_address != 0
                && *input_bytes != 0
                && ranges_overlap(output_address, output_bytes, *input_address, *input_bytes)
            {
                return PATCH_ERR_NULL;
            }
        }
    }

    let mut edges = Vec::with_capacity(count);
    let mut neighbours = Vec::with_capacity(count);
    for edge in 0..count {
        let start = offsets[edge];
        let end = offsets[edge + 1];
        if end < start || end - start != samples_per_edge as usize {
            return PATCH_ERR_INPUT;
        }
        let slice = |array: *const f64| -> Option<Vec<V3>> {
            let raw = unsafe { checked_slice(array.add(start * 3), (end - start) * 3) }?;
            Some(raw.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect())
        };
        let (Some(edge_points), Some(edge_tangents), Some(edge_curvatures)) =
            (slice(points), slice(tangents), slice(curvatures))
        else {
            return PATCH_ERR_NULL;
        };
        let Some(continuity) = Continuity::from_code(codes[edge]) else {
            return PATCH_ERR_INPUT;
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
                return PATCH_ERR_NULL;
            };
            neighbours.push(Some(Neighbour {
                cross_tangents: ct,
                cross_curvatures: cc,
            }));
        } else {
            neighbours.push(None);
        }
    }
    let input = PatchInput {
        edges,
        neighbours,
        tolerance,
        samples_per_edge: samples_per_edge as usize,
        max_spans: max_spans as usize,
    };
    let required_degree = input
        .edges
        .iter()
        .map(|edge| edge.continuity.degree())
        .max()
        .unwrap_or(3);
    // Capacity per span is known before solving; the actual span count cannot
    // exceed `max_spans`, so publish that upper bound on the query pass.
    let capacity_controls = (input.max_spans + required_degree).pow(2);
    let capacity_knots = input.max_spans + 2 * required_degree + 1;
    if out_control.is_null() && out_knots.is_null() {
        if out_control_len.is_null() || out_knots_len.is_null() {
            return PATCH_ERR_NULL;
        }
        unsafe {
            *out_control_len = capacity_controls;
            *out_knots_len = capacity_knots;
        }
        return PATCH_ROOM;
    }
    if !crate::raw_span_is_valid(out_control_len, 1) || !crate::raw_span_is_valid(out_knots_len, 1)
    {
        return PATCH_ERR_NULL;
    }
    if control_capacity < capacity_controls || knots_capacity < capacity_knots {
        return PATCH_ERR_SIZE;
    }
    let result = match build_patch(&input) {
        Ok(value) => value,
        Err(error) => return error.code,
    };
    let actual_controls = result.control_net.len();
    let actual_knots = result.knots_u.len();
    let Some(control_out) = (unsafe { checked_slice_mut(out_control, actual_controls * 3) }) else {
        return PATCH_ERR_NULL;
    };
    let Some(knots_out) = (unsafe { checked_slice_mut(out_knots, actual_knots) }) else {
        return PATCH_ERR_NULL;
    };
    let Some(reports) = (unsafe { checked_slice_mut(out_reports, count * 3) }) else {
        return PATCH_ERR_NULL;
    };
    for (slot, point) in result.control_net.iter().enumerate() {
        control_out[slot * 3..slot * 3 + 3].copy_from_slice(point);
    }
    knots_out.copy_from_slice(&result.knots_u);
    for (edge, report) in result.edges.iter().enumerate() {
        reports[edge * 3] = report.max_position;
        reports[edge * 3 + 1] = report.max_tangent_angle_rad;
        reports[edge * 3 + 2] = report.max_curvature;
    }
    unsafe {
        *out_control_len = actual_controls;
        *out_knots_len = actual_knots;
        if !out_degree.is_null() {
            *out_degree = result.degree_u as u32;
        }
        if !out_spans.is_null() {
            *out_spans = result.spans_u as u32;
        }
        if !out_collapsed.is_null() {
            *out_collapsed = u8::from(result.collapsed_corner);
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(points: Vec<V3>, continuity: Continuity) -> BoundaryEdge {
        let n = points.len();
        let mut tangents = Vec::with_capacity(n);
        for i in 0..n {
            let a = points[i.saturating_sub(1)];
            let b = points[(i + 1).min(n - 1)];
            tangents.push(unit(sub(b, a)).unwrap_or([1.0, 0.0, 0.0]));
        }
        BoundaryEdge {
            points,
            tangents,
            curvatures: vec![ZERO; n],
            continuity,
            flip: false,
        }
    }

    fn line(a: V3, b: V3, n: usize) -> Vec<V3> {
        (0..n)
            .map(|i| add(a, scale(sub(b, a), i as f64 / (n - 1) as f64)))
            .collect()
    }

    fn edge_with_tangents(
        points: Vec<V3>,
        tangents: Vec<V3>,
        continuity: Continuity,
    ) -> BoundaryEdge {
        let n = points.len();
        BoundaryEdge {
            points,
            tangents,
            curvatures: vec![ZERO; n],
            continuity,
            flip: false,
        }
    }

    fn request(
        edges: Vec<BoundaryEdge>,
        neighbours: Vec<Option<Neighbour>>,
        tolerance: f64,
    ) -> PatchInput {
        PatchInput {
            edges,
            neighbours,
            tolerance,
            samples_per_edge: 33,
            max_spans: 4,
        }
    }

    #[test]
    fn planar_square_is_single_span_and_exact() {
        let n = 33;
        let input = request(
            vec![
                edge(line([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], n), Continuity::G0),
                edge(line([1.0, 0.0, 0.0], [1.0, 1.0, 0.0], n), Continuity::G0),
                edge(line([1.0, 1.0, 0.0], [0.0, 1.0, 0.0], n), Continuity::G0),
                edge(line([0.0, 1.0, 0.0], [0.0, 0.0, 0.0], n), Continuity::G0),
            ],
            vec![None, None, None, None],
            1e-9,
        );
        let result = build_patch(&input).expect("a planar square must build");
        assert_eq!(result.spans_u, 1);
        assert_eq!(result.spans_v, 1);
        assert!(!result.collapsed_corner);
        let rows = 4;
        for j in 0..rows {
            for i in 0..rows {
                let p = result.control_net[j * rows + i];
                assert!((p[0] - i as f64 / 3.0).abs() < 1e-9);
                assert!((p[1] - j as f64 / 3.0).abs() < 1e-9);
                assert!(p[2].abs() < 1e-9);
            }
        }
        for report in &result.edges {
            assert!(report.max_position < 1e-9);
        }
    }

    #[test]
    fn manual_flip_still_chains_into_the_same_patch() {
        let n = 33;
        let mut input = request(
            vec![
                edge(line([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], n), Continuity::G0),
                edge(line([1.0, 0.0, 0.0], [1.0, 1.0, 0.0], n), Continuity::G0),
                edge(line([1.0, 1.0, 0.0], [0.0, 1.0, 0.0], n), Continuity::G0),
                edge(line([0.0, 1.0, 0.0], [0.0, 0.0, 0.0], n), Continuity::G0),
            ],
            vec![None; 4],
            1e-9,
        );
        input.edges[0].flip = true;
        let flipped = build_patch(&input).expect("a flipped edge must still chain");
        input.edges[0].flip = false;
        let plain = build_patch(&input).expect("the unflipped square builds");
        assert_eq!(flipped.spans_u, plain.spans_u);
        // The same planar square, so the same control net up to traversal.
        let mut a: Vec<[f64; 3]> = flipped
            .control_net
            .iter()
            .map(|p| [(p[0] * 1e9).round() / 1e9, (p[1] * 1e9).round() / 1e9, 0.0])
            .collect();
        let mut b: Vec<[f64; 3]> = plain
            .control_net
            .iter()
            .map(|p| [(p[0] * 1e9).round() / 1e9, (p[1] * 1e9).round() / 1e9, 0.0])
            .collect();
        a.sort_by(|x, y| x.partial_cmp(y).unwrap());
        b.sort_by(|x, y| x.partial_cmp(y).unwrap());
        assert_eq!(a, b);
    }

    #[test]
    fn four_space_curves_build_within_tolerance() {
        let n = 33;
        let curve = |t: f64| [t, 0.2 * (t * std::f64::consts::PI).dsin(), 0.1 * t * t];
        // Analytic tangents: a coarse finite difference of the samples would
        // itself introduce a ~1e-3 rad error on the sine component.
        let tangent = |t: f64| {
            unit([
                1.0,
                0.2 * std::f64::consts::PI * (t * std::f64::consts::PI).dcos(),
                0.2 * t,
            ])
            .unwrap()
        };
        let parameter = |i: usize| i as f64 / (n - 1) as f64;
        let a: Vec<V3> = (0..n).map(|i| curve(parameter(i))).collect();
        let a_t: Vec<V3> = (0..n).map(|i| tangent(parameter(i))).collect();
        let b: Vec<V3> = (0..n)
            .map(|i| add(curve(1.0), [0.0, 0.0, 0.2 * parameter(i)]))
            .collect();
        let b_t = vec![[0.0, 0.0, 1.0]; n];
        let c_line = line([1.0, 0.0, 0.3], [0.0, 0.0, 0.1], n);
        let d_line = line([0.0, 0.0, 0.1], [0.0, 0.0, 0.0], n);
        let input = request(
            vec![
                edge_with_tangents(a, a_t, Continuity::G0),
                edge_with_tangents(b, b_t, Continuity::G0),
                edge(c_line, Continuity::G0),
                edge(d_line, Continuity::G0),
            ],
            vec![None; 4],
            1e-4,
        );
        let mut input = input;
        input.max_spans = 8;
        let result = build_patch(&input).expect("space curves must build");
        assert!(result.spans_u >= 1 && result.spans_v >= 1);
        assert!(result.edges.iter().all(|r| r.max_position < 1e-4));
    }

    #[test]
    fn three_edges_collapse_one_corner() {
        let n = 33;
        let input = request(
            vec![
                edge(line([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], n), Continuity::G0),
                edge(line([1.0, 0.0, 0.0], [0.5, 0.9, 0.0], n), Continuity::G0),
                edge(line([0.5, 0.9, 0.0], [0.0, 0.0, 0.0], n), Continuity::G0),
            ],
            vec![None, None, None],
            1e-7,
        );
        let result = build_patch(&input).expect("a triangular patch must build");
        assert!(result.collapsed_corner);
        assert_eq!(result.edges.len(), 3);
        assert!(result.edges.iter().all(|r| r.max_position < 1e-7));
    }

    #[test]
    fn two_edges_use_straight_connectors() {
        let n = 33;
        let input = request(
            vec![
                edge(line([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], n), Continuity::G0),
                edge(line([0.0, 1.0, 0.0], [1.0, 1.0, 0.0], n), Continuity::G0),
            ],
            vec![None, None],
            1e-9,
        );
        let result = build_patch(&input).expect("two edges must build");
        assert!(!result.collapsed_corner);
        assert_eq!(result.edges.len(), 2);
        assert!(result.edges.iter().all(|r| r.max_position < 1e-9));
    }

    #[test]
    fn g0_g1_g2_tolerances_are_reported_and_broken_data_refused() {
        let n = 33;
        let base = || {
            request(
                vec![
                    edge(line([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], n), Continuity::G0),
                    edge(line([1.0, 0.0, 0.0], [1.0, 1.0, 0.0], n), Continuity::G0),
                    edge(line([1.0, 1.0, 0.0], [0.0, 1.0, 0.0], n), Continuity::G0),
                    edge(line([0.0, 1.0, 0.0], [0.0, 0.0, 0.0], n), Continuity::G0),
                ],
                vec![None; 4],
                1e-9,
            )
        };
        let flat = base();
        let report = build_patch(&flat).expect("G0 must build");
        assert!(report.edges.iter().all(|r| r.max_tangent_angle_rad < 1e-6));

        let mut g1 = base();
        g1.edges[0].continuity = Continuity::G1;
        g1.neighbours[0] = Some(Neighbour {
            cross_tangents: vec![[0.0, 1.0, 0.0]; n],
            cross_curvatures: vec![ZERO; n],
        });
        let _g1_result = build_patch(&g1).expect("G1 with a matching neighbour must build");

        let mut g2 = g1.clone();
        g2.edges[0].continuity = Continuity::G2;
        g2.neighbours[0].as_mut().unwrap().cross_curvatures = vec![ZERO; n];
        let g2_result = build_patch(&g2).expect("G2 with a matching neighbour must build");
        assert_eq!(g2_result.degree_v, 5);

        // Mutation: a G1/G2 edge without a neighbour is refused, not silently
        // downgraded to G0.
        let mut broken = base();
        broken.edges[0].continuity = Continuity::G1;
        assert_eq!(
            build_patch(&broken).unwrap_err().code,
            ERR_NEIGHBOUR_REQUIRED
        );
    }

    #[test]
    fn mutation_broken_loop_is_refused_without_a_surface() {
        let n = 33;
        let mut input = request(
            vec![
                edge(line([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], n), Continuity::G0),
                edge(line([2.0, 0.0, 0.0], [2.0, 1.0, 0.0], n), Continuity::G0),
                edge(line([2.0, 1.0, 0.0], [0.0, 1.0, 0.0], n), Continuity::G0),
                edge(line([0.0, 1.0, 0.0], [0.0, 0.0, 0.0], n), Continuity::G0),
            ],
            vec![None; 4],
            1e-9,
        );
        input.max_spans = 1;
        let error = build_patch(&input).unwrap_err();
        assert_eq!(error.code, ERR_NOT_CLOSED);
    }
}
