//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Smart Dimension core, part 2: the local driving solve.
//!
//! A request carries planar points, per-point lock flags and dimensions. Only
//! [`DimState::Driving`] dimensions are solved, one at a time, in order. Each
//! candidate is applied with a damped least-squares (Levenberg-Marquardt) step:
//! among the steps that reduce the residuals the smallest one wins, so the
//! minimum set of points moves and the remaining freedom stays as close to the
//! original geometry as possible.
//!
//! OURS, not reference-application behaviour: a candidate that conflicts with an
//! existing driving dimension, is redundant, has no free point left, or does not
//! converge is converted to [`DimState::Reference`] with a non-modal message and
//! the geometry is left as the previous accepted dimensions found it. Nothing
//! here mutates a document; the host applies returned points inside its existing
//! Undo boundary.

use narwhal_pure_core::detmath::DetMath;

use super::dimension::{
    measure, Candidate, DimError, DimKind, DimSpec, DimState, EntityKind, EntitySpan, Point2,
    Selection,
};
use std::fmt;

/// Default residual tolerance for every driving dimension.
pub const DEFAULT_TOLERANCE: f64 = 1.0e-9;

/// Default Levenberg-Marquardt iteration cap per candidate.
pub const DEFAULT_MAX_ITERATIONS: usize = 64;

/// Maximum points admitted by one request.
pub const MAX_SOLVE_POINTS: usize = 512;

/// Maximum whole constraint list admitted by one request.
pub const MAX_CONSTRAINTS: usize = 128;

/// Maximum scalar variables (two per free point).
pub const MAX_VARIABLES: usize = 128;

/// Initial Levenberg-Marquardt damping.
const INITIAL_DAMPING: f64 = 1.0e-3;

/// Damping above which a step is declared impossible.
const MAX_DAMPING: f64 = 1.0e12;

/// Numeric guard for zero-length vectors.
const GEOMETRY_EPS: f64 = 1.0e-12;

/// Solver tolerances.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolverSettings {
    /// Maximum absolute residual accepted for a driving dimension.
    pub tolerance: f64,
    /// Iteration cap per candidate.
    pub max_iterations: usize,
}

impl Default for SolverSettings {
    fn default() -> Self {
        Self {
            tolerance: DEFAULT_TOLERANCE,
            max_iterations: DEFAULT_MAX_ITERATIONS,
        }
    }
}

impl SolverSettings {
    fn validate(self) -> Result<Self, DimError> {
        if !self.tolerance.is_finite() || self.tolerance <= 0.0 {
            return Err(DimError::InvalidSettings);
        }
        if self.max_iterations == 0 {
            return Err(DimError::InvalidSettings);
        }
        Ok(self)
    }
}

/// The three flattened points of a picked arc: center, start and end.
///
/// Used to derive an implicit equal-radius row so a driving radius/diameter
/// edit keeps both arc endpoints on the solved circle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArcEnds {
    /// Index of the arc center in [`SolveRequest::points`].
    pub center: usize,
    /// Index of the arc start endpoint.
    pub start: usize,
    /// Index of the arc end endpoint.
    pub end: usize,
}

/// Geometry and dimensions submitted to [`solve`].
#[derive(Clone, Debug, PartialEq)]
pub struct SolveRequest {
    /// Points referenced by [`DimSpec::points`].
    pub points: Vec<Point2>,
    /// Per-point lock flags: a locked point is never moved.
    pub locked: Vec<bool>,
    /// Dimensions in solve order. Reference and suspended entries are ignored.
    pub constraints: Vec<DimSpec>,
    /// Picked arcs whose radius may be driven. The solver adds an implicit
    /// equal-radius row for the arc endpoint a radius/diameter dimension does
    /// not explicitly reference, so the edited arc stays consistent.
    pub arcs: Vec<ArcEnds>,
}

impl SolveRequest {
    /// A request with every point free and no arcs.
    pub fn new(points: Vec<Point2>, constraints: Vec<DimSpec>) -> Self {
        let locked = vec![false; points.len()];
        Self {
            points,
            locked,
            constraints,
            arcs: Vec::new(),
        }
    }

    /// Attach the picked arcs to this request.
    pub fn with_arcs(mut self, arcs: Vec<ArcEnds>) -> Self {
        self.arcs = arcs;
        self
    }
}

/// Why one driving dimension was not applied.
#[derive(Clone, Debug, PartialEq)]
pub enum SolveFailure {
    /// A driving dimension measures the same geometry with a different target.
    DuplicateConflict {
        /// Constraint index in the request.
        constraint: usize,
        /// Kind of the rejected dimension.
        kind: DimKind,
    },
    /// A driving dimension measures the same geometry with the same target.
    Redundant {
        /// Constraint index in the request.
        constraint: usize,
        /// Kind of the rejected dimension.
        kind: DimKind,
    },
    /// Every point the dimension could move is locked.
    NoFreedom {
        /// Constraint index in the request.
        constraint: usize,
        /// Kind of the rejected dimension.
        kind: DimKind,
    },
    /// The local solve did not reach the tolerance.
    NonConvergent {
        /// Constraint index in the request.
        constraint: usize,
        /// Kind of the rejected dimension.
        kind: DimKind,
        /// Largest remaining residual.
        residual: f64,
    },
    /// The kind measures geometry that cannot be driven exactly in v1.
    UnsupportedEdit {
        /// Constraint index in the request.
        constraint: usize,
        /// Kind of the rejected dimension.
        kind: DimKind,
    },
}

impl SolveFailure {
    /// Index of the constraint that was converted to a reference dimension.
    pub fn constraint(&self) -> usize {
        match *self {
            Self::DuplicateConflict { constraint, .. }
            | Self::Redundant { constraint, .. }
            | Self::NoFreedom { constraint, .. }
            | Self::NonConvergent { constraint, .. }
            | Self::UnsupportedEdit { constraint, .. } => constraint,
        }
    }

    /// Clear, non-modal explanation shown in the command transcript.
    pub fn message(&self) -> String {
        match *self {
            Self::DuplicateConflict { kind, .. } => format!(
                "{} was not applied: it conflicts with an existing driving dimension \
                 on the same geometry. It is now a reference dimension.",
                kind.name()
            ),
            Self::Redundant { kind, .. } => format!(
                "{} was not applied: an existing driving dimension already fixes it. \
                 It is now a reference dimension.",
                kind.name()
            ),
            Self::NoFreedom { kind, .. } => format!(
                "{} was not applied: every point it could move is locked. \
                 It is now a reference dimension.",
                kind.name()
            ),
            Self::NonConvergent { kind, residual, .. } => format!(
                "{} was not applied: the local solve did not converge \
                 (residual {residual:.3e}). It is now a reference dimension.",
                kind.name()
            ),
            Self::UnsupportedEdit { kind, .. } => format!(
                "{} was not applied: driving this geometry is not supported in this \
                 version. It is now a reference dimension.",
                kind.name()
            ),
        }
    }
}

impl fmt::Display for SolveFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

/// Result of one [`solve`] call.
#[derive(Clone, Debug, PartialEq)]
pub struct SolveReport {
    /// Points after every accepted dimension; unchanged by rejected ones.
    pub points: Vec<Point2>,
    /// Constraints with rejected driving entries converted to reference.
    pub constraints: Vec<DimSpec>,
    /// Measured current value per constraint (`None` when suspended or invalid).
    pub values: Vec<Option<f64>>,
    /// Rejections, in solve order.
    pub failures: Vec<SolveFailure>,
}

impl SolveReport {
    /// True when every driving dimension was applied.
    pub fn is_complete(&self) -> bool {
        self.failures.is_empty()
    }

    /// Non-modal messages for all rejections.
    pub fn messages(&self) -> Vec<String> {
        self.failures.iter().map(SolveFailure::message).collect()
    }

    /// Current measured value of one constraint, if it is displayable.
    pub fn measured(&self, index: usize) -> Option<f64> {
        self.values.get(index).copied().flatten()
    }
}

/// Solve every driving dimension locally, degrading failures to reference.
///
/// Input shape errors (non-finite coordinates, wrong point counts, out-of-range
/// indices, oversized requests) return [`DimError`]. Solver outcomes never do:
/// they are reported per constraint in [`SolveReport`].
pub fn solve(request: &SolveRequest, settings: SolverSettings) -> Result<SolveReport, DimError> {
    let settings = settings.validate()?;
    validate(request)?;

    let mut points = request.points.clone();
    let mut constraints = request.constraints.clone();
    let mut failures = Vec::new();
    let mut accepted: Vec<usize> = Vec::new();

    for index in 0..constraints.len() {
        if !constraints[index].state.is_driving() {
            continue;
        }
        if constraints[index].kind == DimKind::CurveChord {
            // A curve chord has no exact host edit in v1: moving its two
            // endpoints is not a defined edit to a NURBS curve. Keep it as a
            // measurement only, and let any other driving dimensions proceed.
            constraints[index].state = DimState::Reference;
            failures.push(SolveFailure::UnsupportedEdit {
                constraint: index,
                kind: constraints[index].kind,
            });
            continue;
        }
        if let Some(previous) = accepted
            .iter()
            .copied()
            .find(|&previous| same_measurement(&constraints[previous], &constraints[index]))
        {
            let same_value = (constraints[previous].value - constraints[index].value).abs()
                <= settings.tolerance;
            constraints[index].state = DimState::Reference;
            failures.push(if same_value {
                SolveFailure::Redundant {
                    constraint: index,
                    kind: constraints[index].kind,
                }
            } else {
                SolveFailure::DuplicateConflict {
                    constraint: index,
                    kind: constraints[index].kind,
                }
            });
            continue;
        }
        accepted.push(index);
        match run_solve(
            &points,
            &request.locked,
            &request.arcs,
            &constraints,
            &accepted,
            settings,
        ) {
            Ok(solved) => points = solved,
            Err(failure) => {
                accepted.pop();
                constraints[index].state = DimState::Reference;
                failures.push(match failure {
                    LocalFailure::NoFreedom => SolveFailure::NoFreedom {
                        constraint: index,
                        kind: constraints[index].kind,
                    },
                    LocalFailure::NonConvergent { residual } => SolveFailure::NonConvergent {
                        constraint: index,
                        kind: constraints[index].kind,
                        residual,
                    },
                });
            }
        }
    }

    let values = constraints
        .iter()
        .map(|spec| {
            if spec.state == DimState::Suspended {
                None
            } else {
                measure(spec.kind, &points, &spec.points).ok()
            }
        })
        .collect();

    Ok(SolveReport {
        points,
        constraints,
        values,
        failures,
    })
}

fn validate(request: &SolveRequest) -> Result<(), DimError> {
    if request.points.len() > MAX_SOLVE_POINTS {
        return Err(DimError::TooManyPoints);
    }
    if request.constraints.len() > MAX_CONSTRAINTS {
        return Err(DimError::TooManyConstraints);
    }
    if request.locked.len() != request.points.len() {
        return Err(DimError::IndexOutOfRange);
    }
    for point in &request.points {
        if !point.is_finite() {
            return Err(DimError::NonFinitePoint);
        }
    }
    let mut referenced = vec![false; request.points.len()];
    for spec in &request.constraints {
        if !spec.value.is_finite() {
            return Err(DimError::NonFiniteValue);
        }
        if spec.points.len() != spec.kind.required_points() {
            return Err(DimError::WrongPointCount {
                kind: spec.kind,
                expected: spec.kind.required_points(),
                got: spec.points.len(),
            });
        }
        if spec
            .points
            .iter()
            .any(|&index| index >= request.points.len())
        {
            return Err(DimError::IndexOutOfRange);
        }
        if spec.state.is_driving() {
            for &index in &spec.points {
                if let Some(slot) = referenced.get_mut(index) {
                    *slot = true;
                }
            }
        }
    }
    for arc in &request.arcs {
        for index in [arc.center, arc.start, arc.end] {
            if index >= request.points.len() {
                return Err(DimError::IndexOutOfRange);
            }
        }
    }
    // The implicit arc rows add points to the linear system; counting them
    // here keeps the MAX_VARIABLES bound honest for arc radius edits.
    let driving: Vec<usize> = request
        .constraints
        .iter()
        .enumerate()
        .filter(|(_, spec)| spec.state.is_driving())
        .map(|(index, _)| index)
        .collect();
    for row in implicit_arc_rows(&request.constraints, &driving, &request.arcs) {
        row_points(&row, &mut referenced);
    }
    let variables = referenced
        .iter()
        .enumerate()
        .filter(|&(index, used)| *used && !request.locked.get(index).copied().unwrap_or(true))
        .count()
        * 2;
    if variables > MAX_VARIABLES {
        return Err(DimError::TooManyPoints);
    }
    Ok(())
}

/// Canonical point order for duplicate detection, preserving each kind's roles.
fn canonical_points(kind: DimKind, points: &[usize]) -> Vec<usize> {
    let mut out = points.to_vec();
    match kind {
        DimKind::Angle => {
            if out.len() == 4 {
                if out[0] > out[1] {
                    out.swap(0, 1);
                }
                if out[2] > out[3] {
                    out.swap(2, 3);
                }
                if out[0] > out[2] {
                    out.swap(0, 2);
                    out.swap(1, 3);
                }
            }
        }
        DimKind::Tangent => {
            if out.len() == 4 {
                if out[0] > out[1] {
                    out.swap(0, 1);
                }
                if out[2] > out[3] {
                    out.swap(2, 3);
                }
            }
        }
        _ => out.sort_unstable(),
    }
    out
}

fn same_measurement(a: &DimSpec, b: &DimSpec) -> bool {
    a.kind == b.kind && canonical_points(a.kind, &a.points) == canonical_points(b.kind, &b.points)
}

enum LocalFailure {
    NoFreedom,
    NonConvergent { residual: f64 },
}

#[derive(Clone, Copy, Debug)]
enum RowKind {
    Distance {
        a: usize,
        b: usize,
    },
    HorizontalDistance {
        a: usize,
        b: usize,
    },
    VerticalDistance {
        a: usize,
        b: usize,
    },
    Horizontal {
        a: usize,
        b: usize,
    },
    Vertical {
        a: usize,
        b: usize,
    },
    CoincidentX {
        a: usize,
        b: usize,
    },
    CoincidentY {
        a: usize,
        b: usize,
    },
    Angle {
        a0: usize,
        a1: usize,
        b0: usize,
        b1: usize,
    },
    Radius {
        center: usize,
        rim: usize,
    },
    Diameter {
        center: usize,
        rim: usize,
    },
    Tangent {
        l0: usize,
        l1: usize,
        center: usize,
        rim: usize,
    },
}

#[derive(Clone, Copy, Debug)]
struct Row {
    kind: RowKind,
    target: f64,
    /// Constraint index, or `None` for an anchor row.
    constraint: Option<usize>,
}

/// Up to eight point derivatives per row (two scalars each); a tangent row
/// contributes five, the rest at most four.
#[derive(Clone, Copy, Debug)]
struct Derivatives {
    entries: [(usize, f64, f64); 8],
    len: usize,
}

impl Derivatives {
    fn new() -> Self {
        Self {
            entries: [(0, 0.0, 0.0); 8],
            len: 0,
        }
    }

    fn push(&mut self, point: usize, dx: f64, dy: f64) {
        if let Some(slot) = self.entries.get_mut(self.len) {
            *slot = (point, dx, dy);
            self.len += 1;
        }
    }
}

fn signed_angle(a0: Point2, a1: Point2, b0: Point2, b1: Point2) -> f64 {
    let ux = a1.x - a0.x;
    let uy = a1.y - a0.y;
    let vx = b1.x - b0.x;
    let vy = b1.y - b0.y;
    (ux * vy - uy * vx).datan2(ux * vx + uy * vy)
}

fn wrap_pi(angle: f64) -> f64 {
    let two_pi = std::f64::consts::TAU;
    let mut wrapped = (angle + std::f64::consts::PI).rem_euclid(two_pi) - std::f64::consts::PI;
    if wrapped <= -std::f64::consts::PI {
        wrapped += two_pi;
    }
    wrapped
}

/// Residual of an angle row. The measured angle is `|theta|` in `[0, pi]` between
/// the lines' start-to-end directions; the target keeps the current sign so the
/// rotation stays on one side and the objective has no branch switch.
fn angle_residual(theta: f64, target: f64) -> f64 {
    let target = target.rem_euclid(std::f64::consts::PI);
    let desired = if theta < 0.0 { -target } else { target };
    wrap_pi(theta - desired)
}

fn row_residual(row: &Row, points: &[Point2]) -> f64 {
    let p = |index: usize| points.get(index).copied().unwrap_or(Point2::new(0.0, 0.0));
    match row.kind {
        RowKind::Distance { a, b } => p(a).distance(p(b)) - row.target,
        RowKind::HorizontalDistance { a, b } => {
            let dx = p(b).x - p(a).x;
            let sign = if dx < 0.0 { -1.0 } else { 1.0 };
            sign * dx - row.target
        }
        RowKind::VerticalDistance { a, b } => {
            let dy = p(b).y - p(a).y;
            let sign = if dy < 0.0 { -1.0 } else { 1.0 };
            sign * dy - row.target
        }
        RowKind::Horizontal { a, b } => p(b).y - p(a).y,
        RowKind::Vertical { a, b } => p(b).x - p(a).x,
        RowKind::CoincidentX { a, b } => p(b).x - p(a).x,
        RowKind::CoincidentY { a, b } => p(b).y - p(a).y,
        RowKind::Angle { a0, a1, b0, b1 } => {
            angle_residual(signed_angle(p(a0), p(a1), p(b0), p(b1)), row.target)
        }
        RowKind::Radius { center, rim } => p(center).distance(p(rim)) - row.target,
        RowKind::Diameter { center, rim } => 2.0 * p(center).distance(p(rim)) - row.target,
        RowKind::Tangent {
            l0,
            l1,
            center,
            rim,
        } => {
            let ux = p(l1).x - p(l0).x;
            let uy = p(l1).y - p(l0).y;
            let len = ux.dhypot(uy);
            if len <= GEOMETRY_EPS {
                return -row.target;
            }
            let signed = (ux * (p(center).y - p(l0).y) - uy * (p(center).x - p(l0).x)) / len;
            signed.abs() - p(center).distance(p(rim))
        }
    }
}

fn row_derivatives(row: &Row, points: &[Point2]) -> Derivatives {
    let mut out = Derivatives::new();
    let p = |index: usize| points.get(index).copied().unwrap_or(Point2::new(0.0, 0.0));
    match row.kind {
        RowKind::Distance { a, b } | RowKind::Radius { center: a, rim: b } => {
            unit_pair(points, a, b, &mut out);
        }
        RowKind::Diameter { center, rim } => {
            let mut inner = Derivatives::new();
            unit_pair(points, center, rim, &mut inner);
            for &(point, dx, dy) in &inner.entries[..inner.len] {
                out.push(point, 2.0 * dx, 2.0 * dy);
            }
        }
        RowKind::HorizontalDistance { a, b } => {
            let dx = p(b).x - p(a).x;
            let sign = if dx < 0.0 { -1.0 } else { 1.0 };
            out.push(b, sign, 0.0);
            out.push(a, -sign, 0.0);
        }
        RowKind::VerticalDistance { a, b } => {
            let dy = p(b).y - p(a).y;
            let sign = if dy < 0.0 { -1.0 } else { 1.0 };
            out.push(b, 0.0, sign);
            out.push(a, 0.0, -sign);
        }
        RowKind::Horizontal { a, b } => {
            out.push(b, 0.0, 1.0);
            out.push(a, 0.0, -1.0);
        }
        RowKind::Vertical { a, b } => {
            out.push(b, 1.0, 0.0);
            out.push(a, -1.0, 0.0);
        }
        RowKind::CoincidentX { a, b } => {
            out.push(b, 1.0, 0.0);
            out.push(a, -1.0, 0.0);
        }
        RowKind::CoincidentY { a, b } => {
            out.push(b, 0.0, 1.0);
            out.push(a, 0.0, -1.0);
        }
        RowKind::Angle { a0, a1, b0, b1 } => {
            let ux = p(a1).x - p(a0).x;
            let uy = p(a1).y - p(a0).y;
            let vx = p(b1).x - p(b0).x;
            let vy = p(b1).y - p(b0).y;
            let lu2 = ux * ux + uy * uy;
            let lv2 = vx * vx + vy * vy;
            if lu2 > GEOMETRY_EPS && lv2 > GEOMETRY_EPS {
                let (dux, duy) = (uy / lu2, -ux / lu2);
                let (dvx, dvy) = (-vy / lv2, vx / lv2);
                out.push(a1, dux, duy);
                out.push(a0, -dux, -duy);
                out.push(b1, dvx, dvy);
                out.push(b0, -dvx, -dvy);
            }
        }
        RowKind::Tangent {
            l0,
            l1,
            center,
            rim,
        } => {
            let ux = p(l1).x - p(l0).x;
            let uy = p(l1).y - p(l0).y;
            let len = ux.dhypot(uy);
            if len > GEOMETRY_EPS {
                let wx = p(center).x - p(l0).x;
                let wy = p(center).y - p(l0).y;
                let n = ux * wy - uy * wx;
                let signed = n / len;
                let sign = if signed < 0.0 { -1.0 } else { 1.0 };
                // d(signed)/d(line direction)
                let ds_du = (
                    wy / len - signed * ux / (len * len),
                    -wx / len - signed * uy / (len * len),
                );
                // d(signed)/d(p0) = direct term plus the direction term
                let ds_dp0 = (uy / len - ds_du.0, -ux / len - ds_du.1);
                out.push(l1, sign * ds_du.0, sign * ds_du.1);
                out.push(l0, sign * ds_dp0.0, sign * ds_dp0.1);
                // d(signed)/d(center) = (-uy, ux) / L
                out.push(center, sign * (-uy / len), sign * (ux / len));
                let mut rim_deriv = Derivatives::new();
                unit_pair(points, center, rim, &mut rim_deriv);
                for &(point, dx, dy) in &rim_deriv.entries[..rim_deriv.len] {
                    out.push(point, -dx, -dy);
                }
            }
        }
    }
    out
}

fn unit_pair(points: &[Point2], a: usize, b: usize, out: &mut Derivatives) {
    let pa = points.get(a).copied().unwrap_or(Point2::new(0.0, 0.0));
    let pb = points.get(b).copied().unwrap_or(Point2::new(0.0, 0.0));
    let dx = pb.x - pa.x;
    let dy = pb.y - pa.y;
    let len = dx.dhypot(dy);
    if len > GEOMETRY_EPS {
        out.push(b, dx / len, dy / len);
        out.push(a, -dx / len, -dy / len);
    }
}

/// Mark every point a row reads, including locked or currently degenerate ones.
fn row_points(row: &Row, referenced: &mut [bool]) {
    let mut mark = |point: usize| {
        if let Some(slot) = referenced.get_mut(point) {
            *slot = true;
        }
    };
    match row.kind {
        RowKind::Distance { a, b }
        | RowKind::HorizontalDistance { a, b }
        | RowKind::VerticalDistance { a, b }
        | RowKind::Horizontal { a, b }
        | RowKind::Vertical { a, b }
        | RowKind::CoincidentX { a, b }
        | RowKind::CoincidentY { a, b }
        | RowKind::Radius { center: a, rim: b }
        | RowKind::Diameter { center: a, rim: b } => {
            mark(a);
            mark(b);
        }
        RowKind::Angle { a0, a1, b0, b1 } => {
            mark(a0);
            mark(a1);
            mark(b0);
            mark(b1);
        }
        RowKind::Tangent {
            l0,
            l1,
            center,
            rim,
        } => {
            mark(l0);
            mark(l1);
            mark(center);
            mark(rim);
        }
    }
}

/// Implicit equal-radius rows for arcs whose radius a driving dimension moves.
///
/// A radius/diameter spec names only a center and one rim point. When that rim
/// is an arc endpoint, the arc's other endpoint must land on the same solved
/// circle or the edited arc is inconsistent. The row carries the driving
/// constraint's index so it also takes part in that constraint's convergence
/// check.
fn implicit_arc_rows(constraints: &[DimSpec], accepted: &[usize], arcs: &[ArcEnds]) -> Vec<Row> {
    let mut rows = Vec::new();
    for &index in accepted {
        let spec = &constraints[index];
        if spec.points.len() != 2 || !matches!(spec.kind, DimKind::Radius | DimKind::Diameter) {
            continue;
        }
        let center = spec.points[0];
        let rim = spec.points[1];
        for arc in arcs {
            if arc.center != center {
                continue;
            }
            let other = if rim == arc.start {
                Some(arc.end)
            } else if rim == arc.end {
                Some(arc.start)
            } else {
                None
            };
            let Some(other) = other else { continue };
            let kind = if spec.kind == DimKind::Diameter {
                RowKind::Diameter { center, rim: other }
            } else {
                RowKind::Radius { center, rim: other }
            };
            rows.push(Row {
                kind,
                target: spec.value,
                constraint: Some(index),
            });
        }
    }
    rows
}

fn compile_rows(constraints: &[DimSpec], accepted: &[usize]) -> Vec<Row> {
    let mut rows = Vec::new();
    for &index in accepted {
        let spec = &constraints[index];
        let pts = &spec.points;
        let target = spec.value;
        let mut push = |kind: RowKind| {
            rows.push(Row {
                kind,
                target,
                constraint: Some(index),
            })
        };
        match spec.kind {
            DimKind::Distance => push(RowKind::Distance {
                a: pts[0],
                b: pts[1],
            }),
            // Curve chords are filtered out in `solve` before a row is built;
            // there is no exact NURBS edit to drive in v1.
            DimKind::CurveChord => {}
            DimKind::HorizontalDistance => push(RowKind::HorizontalDistance {
                a: pts[0],
                b: pts[1],
            }),
            DimKind::VerticalDistance => push(RowKind::VerticalDistance {
                a: pts[0],
                b: pts[1],
            }),
            DimKind::Angle => push(RowKind::Angle {
                a0: pts[0],
                a1: pts[1],
                b0: pts[2],
                b1: pts[3],
            }),
            DimKind::Radius => push(RowKind::Radius {
                center: pts[0],
                rim: pts[1],
            }),
            DimKind::Diameter => push(RowKind::Diameter {
                center: pts[0],
                rim: pts[1],
            }),
            DimKind::Horizontal => push(RowKind::Horizontal {
                a: pts[0],
                b: pts[1],
            }),
            DimKind::Vertical => push(RowKind::Vertical {
                a: pts[0],
                b: pts[1],
            }),
            DimKind::Coincident => {
                push(RowKind::CoincidentX {
                    a: pts[0],
                    b: pts[1],
                });
                push(RowKind::CoincidentY {
                    a: pts[0],
                    b: pts[1],
                });
            }
            DimKind::Tangent => push(RowKind::Tangent {
                l0: pts[0],
                l1: pts[1],
                center: pts[2],
                rim: pts[3],
            }),
        }
    }
    rows
}

fn run_solve(
    points: &[Point2],
    locked: &[bool],
    arcs: &[ArcEnds],
    constraints: &[DimSpec],
    accepted: &[usize],
    settings: SolverSettings,
) -> Result<Vec<Point2>, LocalFailure> {
    let mut rows = compile_rows(constraints, accepted);
    rows.extend(implicit_arc_rows(constraints, accepted, arcs));
    let mut referenced = vec![false; points.len()];
    for row in &rows {
        row_points(row, &mut referenced);
    }
    let mut var_of = vec![None; points.len()];
    let mut variables = 0usize;
    for (index, used) in referenced.iter().enumerate() {
        if *used && !locked.get(index).copied().unwrap_or(true) {
            var_of[index] = Some(variables);
            variables += 2;
        }
    }

    let constraint_rows: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(index, row)| row.constraint.map(|_| index))
        .collect();
    if constraint_rows.is_empty() {
        return Ok(points.to_vec());
    }

    let mut x: Vec<f64> = Vec::with_capacity(variables);
    for (index, slot) in var_of.iter().enumerate() {
        if slot.is_some() {
            let point = points[index];
            x.push(point.x);
            x.push(point.y);
        }
    }
    // x is indexed by variable order; read values back through var_of.
    let read = |x: &[f64], point: usize| -> Point2 {
        match var_of[point] {
            Some(base) => Point2::new(
                x.get(base).copied().unwrap_or(0.0),
                x.get(base + 1).copied().unwrap_or(0.0),
            ),
            None => points[point],
        }
    };
    let evaluate = |x: &[f64]| -> Vec<f64> {
        let current: Vec<Point2> = (0..points.len()).map(|index| read(x, index)).collect();
        rows.iter().map(|row| row_residual(row, &current)).collect()
    };

    let mut residual = evaluate(&x);
    let max_constraint = |residual: &[f64]| -> f64 {
        constraint_rows
            .iter()
            .fold(0.0f64, |acc, &index| match residual.get(index) {
                Some(value) if value.is_finite() => acc.max(value.abs()),
                Some(_) => f64::INFINITY,
                None => acc,
            })
    };
    if max_constraint(&residual) <= settings.tolerance {
        return Ok((0..points.len()).map(|index| read(&x, index)).collect());
    }
    if variables == 0 {
        return Err(LocalFailure::NoFreedom);
    }

    let mut damping = INITIAL_DAMPING;
    let mut cost: f64 = residual.iter().map(|value| value * value).sum();
    for _ in 0..settings.max_iterations {
        if max_constraint(&residual) <= settings.tolerance {
            return Ok((0..points.len()).map(|index| read(&x, index)).collect());
        }
        // Sparse Jacobian rows, then the normal equations.
        let mut jtj = vec![0.0f64; variables * variables];
        let mut jtr = vec![0.0f64; variables];
        let mut any_derivative = false;
        let current: Vec<Point2> = (0..points.len()).map(|index| read(&x, index)).collect();
        for (row_index, row) in rows.iter().enumerate() {
            let r = residual.get(row_index).copied().unwrap_or(0.0);
            let derivatives = row_derivatives(row, &current);
            let mut entries = [(0usize, 0.0f64, 0.0f64); 8];
            let mut count = 0;
            for &(point, dx, dy) in &derivatives.entries[..derivatives.len] {
                if let Some(base) = var_of[point] {
                    entries[count] = (base, dx, dy);
                    count += 1;
                }
            }
            if count > 0 {
                any_derivative = true;
            }
            for &(base_i, dx_i, dy_i) in &entries[..count] {
                for &(base_j, dx_j, dy_j) in &entries[..count] {
                    jtj[base_i * variables + base_j] += dx_i * dx_j;
                    jtj[base_i * variables + base_j + 1] += dx_i * dy_j;
                    jtj[(base_i + 1) * variables + base_j] += dy_i * dx_j;
                    jtj[(base_i + 1) * variables + base_j + 1] += dy_i * dy_j;
                }
                jtr[base_i] += dx_i * r;
                jtr[base_i + 1] += dy_i * r;
            }
        }
        if !any_derivative {
            return Err(LocalFailure::NoFreedom);
        }
        let mut step = None;
        let max_diagonal = (0..variables)
            .map(|index| jtj[index * variables + index])
            .fold(0.0f64, f64::max)
            .max(1.0e-12);
        for _ in 0..24 {
            let mut a = jtj.clone();
            for index in 0..variables {
                // Isotropic damping preserves the row space, so a
                // rank-deficient Jacobian never turns into null-space motion.
                a[index * variables + index] += damping * max_diagonal;
            }
            let mut b: Vec<f64> = jtr.iter().map(|value| -value).collect();
            if cholesky_solve(&mut a, variables, &mut b) {
                let trial: Vec<f64> = x
                    .iter()
                    .zip(&b)
                    .map(|(value, delta)| value + delta)
                    .collect();
                let trial_residual = evaluate(&trial);
                let trial_cost: f64 = trial_residual.iter().map(|value| value * value).sum();
                if trial_cost.is_finite() && trial_cost < cost {
                    step = Some((trial, trial_residual, trial_cost));
                    damping = (damping * 0.5).max(1.0e-12);
                    break;
                }
            }
            damping *= 4.0;
            if damping > MAX_DAMPING {
                break;
            }
        }
        match step {
            Some((trial, trial_residual, trial_cost)) => {
                x = trial;
                residual = trial_residual;
                cost = trial_cost;
            }
            None => break,
        }
    }
    let residual_value = max_constraint(&residual);
    if residual_value <= settings.tolerance {
        Ok((0..points.len()).map(|index| read(&x, index)).collect())
    } else {
        Err(LocalFailure::NonConvergent {
            residual: residual_value,
        })
    }
}

/// One picked entity's point coordinates after a solve.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityEdit {
    /// The entity the points belong to.
    pub span: EntitySpan,
    /// New coordinates in the span's order.
    pub points: Vec<Point2>,
}

/// Apply an inferred candidate with a typed value on top of existing dimensions.
///
/// The candidate becomes a Driving dimension appended after `existing`, which
/// keep their own states. `locked` has one flag per selection point. A candidate
/// that cannot be applied comes back as Reference in the report, exactly like
/// any other rejected dimension.
pub fn plan_candidate(
    selection: &Selection,
    candidate: &Candidate,
    value: f64,
    existing: &[DimSpec],
    locked: &[bool],
    settings: SolverSettings,
) -> Result<SolveReport, DimError> {
    let mut constraints = existing.to_vec();
    constraints.push(DimSpec::driving(
        candidate.kind,
        candidate.points.clone(),
        value,
    ));
    let arcs: Vec<ArcEnds> = selection
        .spans()
        .iter()
        .filter(|span| span.kind == EntityKind::Arc && span.count == 3)
        .map(|span| ArcEnds {
            center: span.first,
            start: span.first + 1,
            end: span.first + 2,
        })
        .collect();
    let request = SolveRequest {
        points: selection.points().to_vec(),
        locked: locked.to_vec(),
        constraints,
        arcs,
    };
    solve(&request, settings)
}

/// The picked entities whose points a solve actually moved.
pub fn edited_entities(selection: &Selection, report: &SolveReport) -> Vec<EntityEdit> {
    selection
        .spans()
        .iter()
        .filter_map(|span| {
            let end = span.first.checked_add(span.count)?;
            let range = span.first..end;
            let before = selection.points().get(range.clone())?;
            let after = report.points.get(range)?;
            (before != after).then(|| EntityEdit {
                span: *span,
                points: after.to_vec(),
            })
        })
        .collect()
}

/// In-place Cholesky solve of `a * x = b`; `a` is row-major `n * n`.
fn cholesky_solve(a: &mut [f64], n: usize, b: &mut [f64]) -> bool {
    if a.len() != n * n || b.len() != n {
        return false;
    }
    for i in 0..n {
        for j in 0..=i {
            let mut sum = a[i * n + j];
            for k in 0..j {
                sum -= a[i * n + k] * a[j * n + k];
            }
            if i == j {
                if sum <= 0.0 || !sum.is_finite() {
                    return false;
                }
                a[i * n + i] = sum.sqrt();
            } else {
                let pivot = a[j * n + j];
                if pivot == 0.0 {
                    return false;
                }
                a[i * n + j] = sum / pivot;
            }
        }
    }
    for i in 0..n {
        let mut sum = b[i];
        for k in 0..i {
            sum -= a[i * n + k] * b[k];
        }
        b[i] = sum / a[i * n + i];
    }
    for i in (0..n).rev() {
        let mut sum = b[i];
        for k in (i + 1)..n {
            sum -= a[k * n + i] * b[k];
        }
        b[i] = sum / a[i * n + i];
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(values: &[(f64, f64)]) -> Vec<Point2> {
        values.iter().map(|&(x, y)| Point2::new(x, y)).collect()
    }

    #[test]
    fn cholesky_solves_a_known_spd_system() {
        let mut a = vec![4.0, 1.0, 1.0, 3.0];
        let mut b = vec![1.0, 2.0];
        assert!(cholesky_solve(&mut a, 2, &mut b));
        assert!((b[0] - 1.0 / 11.0).abs() < 1.0e-12);
        assert!((b[1] - 7.0 / 11.0).abs() < 1.0e-12);
    }

    #[test]
    fn cholesky_refuses_a_non_spd_matrix() {
        let mut a = vec![0.0, 1.0, 1.0, 0.0];
        let mut b = vec![1.0, 1.0];
        assert!(!cholesky_solve(&mut a, 2, &mut b));
    }

    #[test]
    fn analytic_derivatives_match_finite_differences_for_every_row() {
        let pts = points(&[(0.5, -1.0), (2.0, 0.25), (-0.75, 1.5), (3.0, 2.0)]);
        let rows = [
            Row {
                kind: RowKind::Distance { a: 0, b: 1 },
                target: 2.0,
                constraint: Some(0),
            },
            Row {
                kind: RowKind::HorizontalDistance { a: 0, b: 1 },
                target: 1.0,
                constraint: Some(0),
            },
            Row {
                kind: RowKind::VerticalDistance { a: 0, b: 1 },
                target: 1.0,
                constraint: Some(0),
            },
            Row {
                kind: RowKind::Horizontal { a: 0, b: 1 },
                target: 0.0,
                constraint: Some(0),
            },
            Row {
                kind: RowKind::Vertical { a: 0, b: 1 },
                target: 0.0,
                constraint: Some(0),
            },
            Row {
                kind: RowKind::CoincidentX { a: 0, b: 1 },
                target: 0.0,
                constraint: Some(0),
            },
            Row {
                kind: RowKind::CoincidentY { a: 0, b: 1 },
                target: 0.0,
                constraint: Some(0),
            },
            Row {
                kind: RowKind::Angle {
                    a0: 0,
                    a1: 1,
                    b0: 2,
                    b1: 3,
                },
                target: 0.6,
                constraint: Some(0),
            },
            Row {
                kind: RowKind::Radius { center: 0, rim: 1 },
                target: 2.0,
                constraint: Some(0),
            },
            Row {
                kind: RowKind::Diameter { center: 0, rim: 1 },
                target: 4.0,
                constraint: Some(0),
            },
            Row {
                kind: RowKind::Tangent {
                    l0: 0,
                    l1: 1,
                    center: 2,
                    rim: 3,
                },
                target: 0.0,
                constraint: Some(0),
            },
        ];
        let h = 1.0e-6;
        for row in rows {
            let analytic = row_derivatives(&row, &pts);
            // A point can appear in several entries (a tangent row's center does);
            // the normal equations sum them, so the finite difference must see the sum.
            let mut totals: Vec<(usize, usize, f64)> = Vec::new();
            for &(point, dx, dy) in &analytic.entries[..analytic.len] {
                for (axis, value) in [(0usize, dx), (1usize, dy)] {
                    match totals
                        .iter_mut()
                        .find(|(p, a, _)| *p == point && *a == axis)
                    {
                        Some((_, _, total)) => *total += value,
                        None => totals.push((point, axis, value)),
                    }
                }
            }
            for &(point, axis, got) in &totals {
                let mut plus = pts.clone();
                let mut minus = pts.clone();
                if axis == 0 {
                    plus[point].x += h;
                    minus[point].x -= h;
                } else {
                    plus[point].y += h;
                    minus[point].y -= h;
                }
                let numeric = (row_residual(&row, &plus) - row_residual(&row, &minus)) / (2.0 * h);
                assert!(
                    (numeric - got).abs() <= 1.0e-6 * (1.0 + got.abs()),
                    "row {row:?} point {point} axis {axis}: analytic {got}, numeric {numeric}"
                );
            }
        }
    }

    #[test]
    fn angle_residual_keeps_the_current_side_and_wraps() {
        let theta = 10.0f64.to_radians();
        assert!(angle_residual(theta, 10.0f64.to_radians()).abs() < 1.0e-12);
        assert!(angle_residual(-theta, 10.0f64.to_radians()).abs() < 1.0e-12);
        // A target past pi is reduced modulo pi, like the line angle itself.
        assert!(
            angle_residual(theta, 190.0f64.to_radians()).abs()
                < angle_residual(theta, 20.0f64.to_radians()).abs() + 1.0e-12
        );
        // Wrapping keeps an angle in (-pi, pi].
        let wrapped = wrap_pi(-358.0f64.to_radians());
        assert!((wrapped - 2.0f64.to_radians()).abs() < 1.0e-12, "{wrapped}");
    }

    #[test]
    fn canonical_points_preserves_angle_line_roles() {
        assert_eq!(
            canonical_points(DimKind::Angle, &[3, 2, 1, 0]),
            vec![0, 1, 2, 3]
        );
        assert_eq!(
            canonical_points(DimKind::Tangent, &[7, 6, 9, 8]),
            vec![6, 7, 8, 9]
        );
        assert_eq!(canonical_points(DimKind::Distance, &[4, 1]), vec![1, 4]);
    }
}
