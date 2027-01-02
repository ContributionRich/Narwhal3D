//! Adaptive cubic NURBS planning for axis-based Helix and Spiral curves.
use crate::detmath::DetMath;

use std::f64::consts::TAU;

const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_SIZE: i32 = -3;
const ERR_TOLERANCE: i32 = -4;
const MAX_TURNS: f64 = 1_000.0;
const MAX_SPANS_PER_TURN: usize = 96;
const MAX_SPINE_CVS: usize = 1 << 20;
const MAX_RMF_SEGMENTS: usize = 4_096;
const SPINE_CV_STRIDE: usize = 4;

// Positive-half Gauss-Legendre quadrature nodes and weights on [-1, 1].
const GL8_HALF: [(f64, f64); 4] = [
    (0.960_289_856_497_536_3, 0.101_228_536_290_376_79),
    (0.796_666_477_413_626_8, 0.222_381_034_453_374_45),
    (0.525_532_409_916_329, 0.313_706_645_877_887_4),
    (0.183_434_642_495_649_78, 0.362_683_783_378_362),
];

const GL16_HALF: [(f64, f64); 8] = [
    (0.989_400_934_991_649_9, 0.027_152_459_411_754_058),
    (0.944_575_023_073_232_6, 0.062_253_523_938_647_776),
    (0.865_631_202_387_831_8, 0.095_158_511_682_492_9),
    (0.755_404_408_355_003, 0.124_628_971_255_533_95),
    (0.617_876_244_402_643_8, 0.149_595_988_816_576_82),
    (0.458_016_777_657_227_37, 0.169_156_519_395_002_56),
    (0.281_603_550_779_258_9, 0.182_603_415_044_923_6),
    (0.095_012_509_837_637_44, 0.189_450_610_455_068_47),
];

#[derive(Clone, Copy)]
struct V3([f64; 3]);

impl V3 {
    fn add(self, other: Self) -> Self {
        Self(std::array::from_fn(|i| self.0[i] + other.0[i]))
    }
    fn sub(self, other: Self) -> Self {
        Self(std::array::from_fn(|i| self.0[i] - other.0[i]))
    }
    fn scale(self, value: f64) -> Self {
        Self(std::array::from_fn(|i| self.0[i] * value))
    }
    fn dot(self, other: Self) -> f64 {
        self.0.iter().zip(other.0).map(|(a, b)| a * b).sum()
    }
    fn cross(self, other: Self) -> Self {
        Self([
            self.0[1] * other.0[2] - self.0[2] * other.0[1],
            self.0[2] * other.0[0] - self.0[0] * other.0[2],
            self.0[0] * other.0[1] - self.0[1] * other.0[0],
        ])
    }
    fn norm(self) -> f64 {
        self.dot(self).sqrt()
    }
    fn unit(self) -> Option<Self> {
        let length = self.norm();
        (length.is_finite() && length > 1.0e-12).then(|| self.scale(1.0 / length))
    }
    fn distance(self, other: Self) -> f64 {
        self.sub(other).norm()
    }
}

// CPython 3.12+ float sum uses compensated addition. Keep this coil-only:
// catenary's existing arithmetic and compatibility contract are independent.
fn coil_dot(a: V3, b: V3) -> f64 {
    let mut hi = 0.0_f64;
    let mut lo = 0.0_f64;
    for i in 0..3 {
        let x = a.0[i] * b.0[i];
        let t = hi + x;
        lo += if hi.abs() >= x.abs() {
            (hi - t) + x
        } else {
            (x - t) + hi
        };
        hi = t;
    }
    if lo != 0.0 && lo.is_finite() {
        hi + lo
    } else {
        hi
    }
}
fn coil_norm(v: V3) -> f64 {
    coil_dot(v, v).sqrt()
}
fn coil_unit(v: V3) -> Option<V3> {
    let length = coil_norm(v);
    (length.is_finite() && length > 1.0e-12).then(|| v.scale(1.0 / length))
}

struct Coil {
    start: V3,
    axis: V3,
    x: V3,
    y: V3,
    axis_length: f64,
    radius0: f64,
    radius1: f64,
    theta_total: f64,
}

impl Coil {
    fn point_derivative(&self, theta: f64) -> (V3, V3) {
        let fraction = theta / self.theta_total;
        let radius = self.radius0 + (self.radius1 - self.radius0) * fraction;
        let dr = (self.radius1 - self.radius0) / self.theta_total;
        let (sin, cos) = theta.dsin_cos();
        let radial = self.x.scale(cos).add(self.y.scale(sin));
        let tangent = self.x.scale(-sin).add(self.y.scale(cos));
        let point = self
            .start
            .add(radial.scale(radius))
            .add(self.axis.scale(self.axis_length * fraction));
        let derivative = radial
            .scale(dr)
            .add(tangent.scale(radius))
            .add(self.axis.scale(self.axis_length / self.theta_total));
        (point, derivative)
    }
}

struct Plan {
    poles: Vec<V3>,
    knots: Vec<f64>,
    max_deviation: f64,
    spans: usize,
}

fn bezier_point(control: [V3; 4], t: f64) -> V3 {
    let s = 1.0 - t;
    V3(std::array::from_fn(|i| {
        control[0].0[i] * s.dpowf(3.0)
            + control[1].0[i] * 3.0 * s * s * t
            + control[2].0[i] * 3.0 * s * t * t
            + control[3].0[i] * t.dpowf(3.0)
    }))
}

fn controls_and_error(coil: &Coil, spans: usize) -> (Vec<V3>, f64) {
    let h = coil.theta_total / spans as f64;
    let mut poles = Vec::with_capacity(3 * spans + 1);
    let mut maximum = 0.0_f64;
    for span in 0..spans {
        let theta0 = h * span as f64;
        let theta1 = h * (span + 1) as f64;
        let (p0, d0) = coil.point_derivative(theta0);
        let (p1, d1) = coil.point_derivative(theta1);
        let control = [p0, p0.add(d0.scale(h / 3.0)), p1.sub(d1.scale(h / 3.0)), p1];
        if span == 0 {
            poles.extend(control);
        } else {
            poles.extend_from_slice(&control[1..]);
        }
        for sample in 1..16 {
            let t = sample as f64 / 16.0;
            // Match the original per-coordinate multiplication order, not
            // pre-multiplied Bernstein weights (which round differently).
            let s = 1.0 - t;
            let actual = V3(std::array::from_fn(|i| {
                control[0].0[i] * s.dpowf(3.0)
                    + control[1].0[i] * 3.0 * s * s * t
                    + control[2].0[i] * 3.0 * s * t * t
                    + control[3].0[i] * t.dpowf(3.0)
            }));
            let expected = coil.point_derivative(theta0 + h * t).0;
            maximum = maximum.max(coil_norm(actual.sub(expected)));
        }
    }
    (poles, maximum)
}

/// Control points, openNURBS knots and the achieved deviation of a planned coil.
pub type CoilCurve = (Vec<[f64; 3]>, Vec<f64>, f64);

/// An axis-based helix or spiral (`native_coil.plan`): the cubic's control points, its
/// openNURBS knots (`3 * spans + 3`) and the achieved deviation; Err is this module's code
/// (-2 bad axis/radial or parameters, -4 tolerance not achieved).
#[allow(clippy::too_many_arguments)]
pub fn coil_curve(
    start: [f64; 3],
    end: [f64; 3],
    radial: [f64; 3],
    radius0: f64,
    radius1: f64,
    turns: f64,
    reverse: bool,
    tolerance: f64,
    flat: bool,
) -> Result<CoilCurve, i32> {
    plan(
        start, end, radial, radius0, radius1, turns, reverse, tolerance, flat,
    )
    .map(|p| {
        (
            p.poles.iter().map(|v| v.0).collect(),
            p.knots,
            p.max_deviation,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn plan(
    start: [f64; 3],
    end: [f64; 3],
    radial: [f64; 3],
    radius0: f64,
    radius1: f64,
    turns: f64,
    reverse: bool,
    tolerance: f64,
    flat: bool,
) -> Result<Plan, i32> {
    if start
        .iter()
        .chain(end.iter())
        .chain(radial.iter())
        .any(|value| !value.is_finite())
        || !radius0.is_finite()
        || !radius1.is_finite()
        || !turns.is_finite()
        || !tolerance.is_finite()
        || turns <= 0.0
        || turns > MAX_TURNS
        || tolerance <= 0.0
    {
        return Err(ERR_INPUT);
    }
    let start = V3(start);
    let axis_vector = V3(end).sub(start);
    let axis_length = coil_norm(axis_vector);
    let axis = coil_unit(axis_vector).ok_or(ERR_INPUT)?;
    let radial = V3(radial).sub(axis.scale(coil_dot(V3(radial), axis)));
    let x = coil_unit(radial).ok_or(ERR_INPUT)?;
    let y = coil_unit(axis.cross(x)).ok_or(ERR_INPUT)?;
    let theta_total = if reverse { -TAU * turns } else { TAU * turns };
    let coil = Coil {
        start,
        axis,
        x,
        y,
        axis_length: if flat { 0.0 } else { axis_length },
        radius0,
        radius1,
        theta_total,
    };
    let base = (turns * 6.0).ceil().max(1.0) as usize;
    let maximum = (turns * MAX_SPANS_PER_TURN as f64).ceil().max(1.0) as usize;
    let mut spans = base;
    loop {
        let (poles, max_deviation) = controls_and_error(&coil, spans);
        if max_deviation <= tolerance {
            let mut knots = Vec::with_capacity(3 * spans + 3);
            knots.extend([0.0; 3]);
            for boundary in 1..spans {
                let value = boundary as f64 / spans as f64;
                knots.extend([value; 3]);
            }
            knots.extend([1.0; 3]);
            return Ok(Plan {
                poles,
                knots,
                max_deviation,
                spans,
            });
        }
        if spans >= maximum {
            return Err(ERR_TOLERANCE);
        }
        spans = spans.saturating_mul(2).min(maximum);
    }
}

/// Stable catenary v2 reasons. Status remains -2 for parameter/frame failures
/// and -4 for unachieved tolerance; null/capacity errors carry reason zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum CatenaryReason {
    Parameters = 1,
    Direction = 2,
    Height = 3,
    Through = 4,
    Tolerance = 5,
    Arithmetic = 6,
}
impl CatenaryReason {
    fn status(self) -> i32 {
        if self == Self::Tolerance {
            ERR_TOLERANCE
        } else {
            ERR_INPUT
        }
    }
}

// Match the original CPython 3.13 sum and per-coordinate evaluation order.
// Keep these catenary-specific; coil21's qualified implementation is immutable.
fn catenary_dot(a: V3, b: V3) -> f64 {
    crate::fit::py_sum((0..3).map(|i| a.0[i] * b.0[i]))
}
fn catenary_norm(v: V3) -> f64 {
    catenary_dot(v, v).sqrt()
}
fn catenary_unit(v: V3) -> Result<V3, CatenaryReason> {
    let length = catenary_norm(v);
    if !length.is_finite() {
        return Err(CatenaryReason::Arithmetic);
    }
    if length <= 1.0e-12 {
        return Err(CatenaryReason::Direction);
    }
    Ok(v.scale(1.0 / length))
}

pub(crate) fn catenary_value(a: f64, half: f64) -> f64 {
    let z = half / a;
    if z > 700.0 {
        f64::INFINITY
    } else {
        a * (z.dcosh() - 1.0)
    }
}

pub(crate) fn solve_symmetric_catenary_parameter(half: f64, sag: f64) -> Option<f64> {
    if !half.is_finite() || !sag.is_finite() || half <= 0.0 || sag <= 0.0 {
        return None;
    }
    let mut low = half / 700.0;
    let mut high = half.max(sag);
    while catenary_value(high, half) > sag {
        high *= 2.0;
        if !high.is_finite() {
            return None;
        }
    }
    for _ in 0..100 {
        let mid = (low + high) * 0.5;
        if catenary_value(mid, half) > sag {
            low = mid;
        } else {
            high = mid;
        }
    }
    let a = (low + high) * 0.5;
    if !a.is_finite() || a <= 0.0 {
        return None;
    }
    Some(a)
}

/// Lowest-point offset `m` of the catenary `depth(u) = a (cosh((-h - m)/a) - cosh((u - m)/a))`
/// whose ends sit at `u = -h` (depth 0) and `u = h` (depth `vertical`).
fn general_catenary_shift(a: f64, half: f64, vertical: f64) -> f64 {
    a * (vertical / (2.0 * a * (half / a).dsinh())).dasinh()
}

/// Depth along gravity, below the start, of the general catenary at `u`.
fn general_catenary_depth(a: f64, shift: f64, half: f64, u: f64) -> f64 {
    let left = (-half - shift) / a;
    let here = (u - shift) / a;
    if left.abs() > 700.0 || here.abs() > 700.0 {
        return f64::INFINITY;
    }
    a * (left.dcosh() - here.dcosh())
}

/// Solve the catenary through both ends and the point `(through_x, depth)`.
/// For a point strictly below the chord the depth there falls monotonically as
/// `a` grows (the chord is the `a -> inf` limit), so a geometric bisection is exact
/// to the last bit of its bracket.
pub(crate) fn solve_general_catenary(
    half: f64,
    vertical: f64,
    through_x: f64,
    depth: f64,
) -> Option<(f64, f64)> {
    if !half.is_finite() || half <= 0.0 || !vertical.is_finite() || !depth.is_finite() {
        return None;
    }
    let residual = |a: f64| {
        let shift = general_catenary_shift(a, half, vertical);
        general_catenary_depth(a, shift, half, through_x) - depth
    };
    let mut low = (half + vertical.abs()) / 700.0;
    while residual(low) <= 0.0 {
        low *= 0.5;
        if low < f64::MIN_POSITIVE {
            return None;
        }
    }
    let mut high = half.max(depth.abs()).max(low * 2.0);
    while residual(high) > 0.0 {
        high *= 2.0;
        if !high.is_finite() {
            return None;
        }
    }
    for _ in 0..200 {
        let mid = (low * high).sqrt();
        if mid <= low || mid >= high {
            break;
        }
        if residual(mid) > 0.0 {
            low = mid;
        } else {
            high = mid;
        }
    }
    let a = (low * high).sqrt();
    let shift = general_catenary_shift(a, half, vertical);
    (a.is_finite() && a > 0.0 && shift.is_finite()).then_some((a, shift))
}

/// Control points, openNURBS knots and the achieved deviation of a planned catenary.
pub type CatenaryCurve = (Vec<[f64; 3]>, Vec<f64>, f64);

/// `Catenary` ThroughPoint (`native_coil.catenary_plan`): the cubic's control points, its
/// openNURBS knots (`count + 2`) and the achieved deviation; Err is the reason code.
pub fn catenary_through_curve(
    start: [f64; 3],
    end: [f64; 3],
    axis_point: [f64; 3],
    through: [f64; 3],
    tolerance: f64,
) -> Result<CatenaryCurve, u32> {
    catenary_plan(start, end, axis_point, through, tolerance)
        .map(|p| {
            (
                p.poles.iter().map(|v| v.0).collect(),
                p.knots,
                p.max_deviation,
            )
        })
        .map_err(|r| r as u32)
}

fn catenary_plan(
    start: [f64; 3],
    end: [f64; 3],
    axis_point: [f64; 3],
    through: [f64; 3],
    tolerance: f64,
) -> Result<Plan, CatenaryReason> {
    if start
        .iter()
        .chain(end.iter())
        .chain(axis_point.iter())
        .chain(through.iter())
        .any(|value| !value.is_finite())
        || !tolerance.is_finite()
        || tolerance <= 0.0
    {
        return Err(CatenaryReason::Parameters);
    }
    let start = V3(start);
    let end = V3(end);
    let middle = start.add(end).scale(0.5);
    let gravity = catenary_unit(V3(axis_point).sub(middle))?;
    let chord = end.sub(start);
    let vertical = catenary_dot(chord, gravity);
    let horizontal_vector = chord.sub(gravity.scale(vertical));
    let length = catenary_norm(horizontal_vector);
    if !length.is_finite() || !vertical.is_finite() {
        return Err(CatenaryReason::Arithmetic);
    }
    if length <= 1.0e-12 {
        return Err(CatenaryReason::Height);
    }
    let horizontal = horizontal_vector.scale(1.0 / length);
    let through_delta = V3(through).sub(middle);
    let through_x = catenary_dot(through_delta, horizontal);
    let off_plane = catenary_norm(
        through_delta
            .sub(horizontal.scale(through_x))
            .sub(gravity.scale(catenary_dot(through_delta, gravity))),
    );
    let sag = catenary_dot(through_delta, gravity);
    if !through_x.is_finite() || !off_plane.is_finite() || !sag.is_finite() {
        return Err(CatenaryReason::Arithmetic);
    }
    let half = length * 0.5;
    // Reference help: the through point may be anywhere the curve can pass, and
    // the ends need not be level. The symmetric case keeps its original
    // arithmetic exactly; every other case solves the general catenary.
    let symmetric = vertical.abs() <= tolerance && through_x.abs() <= tolerance;
    if off_plane > tolerance {
        return Err(CatenaryReason::Through);
    }
    let (a, shift) = if symmetric {
        if sag <= tolerance {
            return Err(CatenaryReason::Through);
        }
        let a = solve_symmetric_catenary_parameter(half, sag).ok_or(CatenaryReason::Arithmetic)?;
        let resolved_sag = catenary_value(a, half);
        // A fixed bisection budget must not report success after huge finite inputs
        // lose the requested sag to cancellation or an unresolved bracket.
        if !resolved_sag.is_finite() {
            return Err(CatenaryReason::Arithmetic);
        }
        if (resolved_sag - sag).abs() > tolerance {
            return Err(CatenaryReason::Tolerance);
        }
        (a, 0.0)
    } else {
        // Depth below the start, along gravity, of the through point; the chord
        // line is the limit of an infinitely taut curve, so the point must hang
        // strictly below it and inside the span.
        let depth = sag + vertical * 0.5;
        let chord_depth = vertical * (through_x + half) / length;
        if through_x.abs() >= half - tolerance || depth <= chord_depth + tolerance {
            return Err(CatenaryReason::Through);
        }
        let (a, shift) = solve_general_catenary(half, vertical, through_x, depth)
            .ok_or(CatenaryReason::Arithmetic)?;
        let reached = general_catenary_depth(a, shift, half, through_x);
        if !reached.is_finite() {
            return Err(CatenaryReason::Arithmetic);
        }
        if (reached - depth).abs() > tolerance {
            return Err(CatenaryReason::Tolerance);
        }
        (a, shift)
    };
    let analytic = |x: f64| {
        if symmetric {
            let point = middle
                .add(horizontal.scale(x))
                .add(gravity.scale(a * ((half / a).dcosh() - (x / a).dcosh())));
            let derivative = horizontal.sub(gravity.scale((x / a).dsinh()));
            (point, derivative)
        } else {
            let depth = general_catenary_depth(a, shift, half, x);
            let point = middle
                .add(horizontal.scale(x))
                .add(gravity.scale(depth - vertical * 0.5));
            let derivative = horizontal.sub(gravity.scale(((x - shift) / a).dsinh()));
            (point, derivative)
        }
    };
    let mut spans = 8usize;
    loop {
        let dx = length / spans as f64;
        let mut poles = Vec::with_capacity(3 * spans + 1);
        let mut maximum = 0.0_f64;
        for span in 0..spans {
            let x0 = -half + dx * span as f64;
            let x1 = -half + dx * (span + 1) as f64;
            let (p0, d0) = analytic(x0);
            let (p1, d1) = analytic(x1);
            // Reject overflowing finite arithmetic before publishing a span.
            if !p0.distance(p1).is_finite() {
                return Err(CatenaryReason::Arithmetic);
            }
            let control = [
                p0,
                p0.add(d0.scale(dx / 3.0)),
                p1.sub(d1.scale(dx / 3.0)),
                p1,
            ];
            if control.iter().flat_map(|v| v.0).any(|v| !v.is_finite()) {
                return Err(CatenaryReason::Arithmetic);
            }
            if span == 0 {
                poles.extend(control);
            } else {
                poles.extend_from_slice(&control[1..]);
            }
            for sample in 1..16 {
                let t = sample as f64 / 16.0;
                let error = catenary_norm(bezier_point(control, t).sub(analytic(x0 + dx * t).0));
                if !error.is_finite() {
                    return Err(CatenaryReason::Arithmetic);
                }
                maximum = maximum.max(error);
            }
        }
        if maximum <= tolerance {
            let mut knots = Vec::with_capacity(3 * spans + 3);
            knots.extend([0.0; 3]);
            for boundary in 1..spans {
                knots.extend([boundary as f64 / spans as f64; 3]);
            }
            knots.extend([1.0; 3]);
            return Ok(Plan {
                poles,
                knots,
                max_deviation: maximum,
                spans,
            });
        }
        if spans >= 128 {
            return Err(CatenaryReason::Tolerance);
        }
        spans *= 2;
    }
}

/// Sample the analytic coil locus into caller-owned xyz preview points.
/// # Safety
/// Input triples are readable and output is writable for its declared capacity.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_coil_preview(
    start: *const f64,
    end: *const f64,
    radial: *const f64,
    radius0: f64,
    radius1: f64,
    turns: f64,
    reverse: u8,
    flat: u8,
    point_count: usize,
    output: *mut f64,
    output_capacity: usize,
    out_values: *mut u64,
) -> i32 {
    if out_values.is_null() {
        return ERR_NULL;
    }
    *out_values = 0;
    if reverse > 1 || flat > 1 || !(2..=2049).contains(&point_count) {
        return ERR_INPUT;
    }
    let triple = |ptr| match crate::checked_slice(ptr, 3) {
        Some(v) => Ok([v[0], v[1], v[2]]),
        None => Err(ERR_NULL),
    };
    let s = match triple(start) {
        Ok(v) => V3(v),
        Err(e) => return e,
    };
    let e = match triple(end) {
        Ok(v) => V3(v),
        Err(e) => return e,
    };
    let rv = match triple(radial) {
        Ok(v) => V3(v),
        Err(e) => return e,
    };
    if !radius0.is_finite() || !radius1.is_finite() || !turns.is_finite() || turns <= 0.0 {
        return ERR_INPUT;
    }
    let av = e.sub(s);
    let al = av.norm();
    let axis = match av.unit() {
        Some(v) => v,
        None => return ERR_INPUT,
    };
    let x = match rv.sub(axis.scale(rv.dot(axis))).unit() {
        Some(v) => v,
        None => return ERR_INPUT,
    };
    let y = match axis.cross(x).unit() {
        Some(v) => v,
        None => return ERR_INPUT,
    };
    let total = if reverse != 0 {
        -TAU * turns
    } else {
        TAU * turns
    };
    let coil = Coil {
        start: s,
        axis,
        x,
        y,
        axis_length: if flat != 0 { 0.0 } else { al },
        radius0,
        radius1,
        theta_total: total,
    };
    let needed = match point_count.checked_mul(3) {
        Some(v) if v <= output_capacity => v,
        _ => return ERR_SIZE,
    };
    let out = match crate::checked_slice_mut(output, output_capacity) {
        Some(v) => v,
        None => return ERR_NULL,
    };
    for i in 0..point_count {
        let theta = total * i as f64 / (point_count - 1) as f64;
        out[3 * i..3 * i + 3].copy_from_slice(&coil.point_derivative(theta).0 .0)
    }
    *out_values = needed as u64;
    0
}

/// Build one cubic C1 NURBS plan for an axis-based helix or spiral.
///
/// `radial` is a direction vector, not a point. Output poles are packed xyz.
///
/// # Safety
///
/// Every input/output span is readable/writable for its declared capacity and
/// does not overlap another span. Count outputs and deviation are writable.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_coil_plan(
    start: *const f64,
    end: *const f64,
    radial: *const f64,
    radius0: f64,
    radius1: f64,
    turns: f64,
    reverse: u8,
    tolerance: f64,
    flat: u8,
    poles: *mut f64,
    pole_capacity: usize,
    knots: *mut f64,
    knot_capacity: usize,
    out_poles: *mut u64,
    out_knots: *mut u64,
    out_spans: *mut u64,
    out_deviation: *mut f64,
) -> i32 {
    if out_poles.is_null() || out_knots.is_null() || out_spans.is_null() || out_deviation.is_null()
    {
        return ERR_NULL;
    }
    *out_poles = 0;
    *out_knots = 0;
    *out_spans = 0;
    *out_deviation = 0.0;
    if reverse > 1 || flat > 1 {
        return ERR_INPUT;
    }
    let start = match crate::checked_slice(start, 3) {
        Some(values) => [values[0], values[1], values[2]],
        None => return ERR_NULL,
    };
    let end = match crate::checked_slice(end, 3) {
        Some(values) => [values[0], values[1], values[2]],
        None => return ERR_NULL,
    };
    let radial = match crate::checked_slice(radial, 3) {
        Some(values) => [values[0], values[1], values[2]],
        None => return ERR_NULL,
    };
    let plan = match plan(
        start,
        end,
        radial,
        radius0,
        radius1,
        turns,
        reverse != 0,
        tolerance,
        flat != 0,
    ) {
        Ok(value) => value,
        Err(code) => return code,
    };
    let pole_values = match plan.poles.len().checked_mul(3) {
        Some(value) if value <= pole_capacity => value,
        _ => return ERR_SIZE,
    };
    if plan.knots.len() > knot_capacity {
        return ERR_SIZE;
    }
    let pole_output = match crate::checked_slice_mut(poles, pole_capacity) {
        Some(values) => values,
        None => return ERR_NULL,
    };
    let knot_output = match crate::checked_slice_mut(knots, knot_capacity) {
        Some(values) => values,
        None => return ERR_NULL,
    };
    for (index, point) in plan.poles.iter().enumerate() {
        pole_output[3 * index..3 * index + 3].copy_from_slice(&point.0);
    }
    knot_output[..plan.knots.len()].copy_from_slice(&plan.knots);
    *out_poles = pole_values as u64;
    *out_knots = plan.knots.len() as u64;
    *out_spans = plan.spans as u64;
    *out_deviation = plan.max_deviation;
    0
}

/// Stable error reasons for `narwhal_pure_core_coil_around_curve_plan`.
/// Status remains `-2` for input/spine/frame/arithmetic failures and `-4` for
/// unachieved tolerance.
///
/// Output initialization timing: pointer-metadata and overlap rejections
/// (`ERR_NULL`) return before writing any outputs (leaving caller buffers
/// untouched; callers using `MaybeUninit` must not read outputs after
/// `ERR_NULL`). Capacity (`ERR_SIZE`) and domain (`ERR_INPUT` / `ERR_TOLERANCE`)
/// failures occur after pointer validation and leave scalar outputs initialized
/// (`0` / `0.0`, with `out_reason` set to `0` on `ERR_SIZE` or the error reason
/// on domain failures).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum AroundCurveReason {
    Parameters = 1,
    SpineDegenerate = 2,
    FrameDegenerate = 3,
    Tolerance = 4,
    Arithmetic = 5,
}

impl AroundCurveReason {
    fn status(self) -> i32 {
        if self == Self::Tolerance {
            ERR_TOLERANCE
        } else {
            ERR_INPUT
        }
    }
}

/// OURS: Rotation-minimizing (Bishop / double-reflection parallel-transport)
/// moving frame along dense arc-length spine samples. Double reflection is exact
/// for straight lines and planar circular arcs (zero spurious twist) and O(h^4)
/// accurate for smooth 3D space curves.
fn transport_frame(p0: V3, t0: V3, r0: V3, p1: V3, t1: V3) -> Option<(V3, V3)> {
    let v1 = p1.sub(p0);
    let c1 = v1.dot(v1);
    let r_next = if c1 > 1.0e-24 {
        let two_over_c1 = 2.0 / c1;
        let r_l = r0.sub(v1.scale(two_over_c1 * v1.dot(r0)));
        let t_l = t0.sub(v1.scale(two_over_c1 * v1.dot(t0)));
        let v2 = t1.sub(t_l);
        let c2 = v2.dot(v2);
        if c2 > 1.0e-24 {
            r_l.sub(v2.scale((2.0 / c2) * v2.dot(r_l)))
        } else {
            r_l
        }
    } else {
        // Coincident sample points: fall back to minimal-angle Rodrigues transport.
        let axis = t0.cross(t1);
        let sin_a = axis.norm();
        let cos_a = t0.dot(t1).clamp(-1.0, 1.0);
        if sin_a > 1.0e-12 {
            let k = axis.scale(1.0 / sin_a);
            r0.scale(cos_a)
                .add(k.cross(r0).scale(sin_a))
                .add(k.scale(k.dot(r0) * (1.0 - cos_a)))
        } else {
            r0
        }
    };
    let r_ortho = r_next.sub(t1.scale(r_next.dot(t1))).unit()?;
    let s_ortho = t1.cross(r_ortho).unit()?;
    Some((r_ortho, s_ortho))
}

struct NurbsSpine<'a> {
    curve: crate::nearest::Nurbs<'a>,
    t0: f64,
    t1: f64,
    cuts: Vec<f64>,
    cum: Vec<f64>,
    total: f64,
}

impl<'a> NurbsSpine<'a> {
    fn new(curve: crate::nearest::Nurbs<'a>) -> Result<Self, AroundCurveReason> {
        let (t0, t1) = curve.domain();
        if !t0.is_finite() || !t1.is_finite() || t1 <= t0 {
            return Err(AroundCurveReason::SpineDegenerate);
        }
        let span = t1 - t0;
        let grain = span.abs() * 1.0e-12;
        let (_, knots) = curve.degree_and_knots();
        let mut raw_cuts = Vec::with_capacity(knots.len() + 2);
        raw_cuts.push(t0);
        for &k in knots {
            if k > t0 + grain && k < t1 - grain {
                raw_cuts.push(k);
            }
        }
        raw_cuts.push(t1);
        raw_cuts.sort_by(f64::total_cmp);
        let mut cuts = Vec::with_capacity(raw_cuts.len());
        cuts.push(raw_cuts[0]);
        for &v in &raw_cuts[1..] {
            if v - *cuts.last().unwrap() > grain {
                cuts.push(v);
            }
        }
        if cuts.len() < 2 {
            cuts = vec![t0, t1];
        } else {
            *cuts.last_mut().unwrap() = t1;
        }

        let mut cum = Vec::with_capacity(cuts.len());
        cum.push(0.0);
        let mut total = 0.0_f64;
        for pair in cuts.windows(2) {
            let ds = Self::gauss16(&curve, pair[0], pair[1])
                .ok_or(AroundCurveReason::SpineDegenerate)?;
            total += ds;
            if !total.is_finite() {
                return Err(AroundCurveReason::Arithmetic);
            }
            cum.push(total);
        }
        if !total.is_finite() || total <= 1.0e-12 {
            return Err(AroundCurveReason::SpineDegenerate);
        }
        Ok(Self {
            curve,
            t0,
            t1,
            cuts,
            cum,
            total,
        })
    }

    fn speed(curve: &crate::nearest::Nurbs<'_>, t: f64) -> Option<f64> {
        let [_, d] = curve.point_and_tangent(t);
        let s = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        s.is_finite().then_some(s)
    }

    fn gauss8(curve: &crate::nearest::Nurbs<'_>, lo: f64, hi: f64) -> Option<f64> {
        let half = 0.5 * (hi - lo);
        if half <= 0.0 {
            return Some(0.0);
        }
        let mid = 0.5 * (hi + lo);
        let mut acc = 0.0;
        for &(x, w) in &GL8_HALF {
            let sp = Self::speed(curve, mid + half * x)?;
            let sm = Self::speed(curve, mid - half * x)?;
            acc += w * (sp + sm);
        }
        let val = half * acc;
        val.is_finite().then_some(val)
    }

    fn gauss16(curve: &crate::nearest::Nurbs<'_>, lo: f64, hi: f64) -> Option<f64> {
        let half = 0.5 * (hi - lo);
        if half <= 0.0 {
            return Some(0.0);
        }
        let mid = 0.5 * (hi + lo);
        let mut acc = 0.0;
        for &(x, w) in &GL16_HALF {
            let sp = Self::speed(curve, mid + half * x)?;
            let sm = Self::speed(curve, mid - half * x)?;
            acc += w * (sp + sm);
        }
        let val = half * acc;
        val.is_finite().then_some(val)
    }

    /// Exact arc length over `[lo, hi]`, splitting at any interior knot cuts.
    fn length_interval(&self, lo: f64, hi: f64) -> Option<f64> {
        if hi <= lo {
            return Some(0.0);
        }
        let first_cut = self.cuts.partition_point(|&k| k <= lo);
        let mut cur = lo;
        let mut acc = 0.0;
        let mut had_cut = false;
        for &cut in &self.cuts[first_cut..] {
            if cut >= hi {
                break;
            }
            had_cut = true;
            acc += Self::gauss16(&self.curve, cur, cut)?;
            cur = cut;
        }
        acc += if had_cut {
            Self::gauss16(&self.curve, cur, hi)?
        } else {
            Self::gauss8(&self.curve, cur, hi)?
        };
        acc.is_finite().then_some(acc)
    }

    /// Invert global arc length `s in [0, total]` to parameter `t in [t0, t1]`.
    fn param_at_length(&self, s: f64) -> Result<f64, AroundCurveReason> {
        if !s.is_finite() {
            return Err(AroundCurveReason::Arithmetic);
        }
        if s <= 0.0 {
            return Ok(self.t0);
        }
        if s >= self.total {
            return Ok(self.t1);
        }
        let idx = self.cum.partition_point(|&c| c < s);
        let span = idx.saturating_sub(1).min(self.cuts.len() - 2);
        let mut lo = self.cuts[span];
        let mut hi = self.cuts[span + 1];
        let s_base = self.cum[span];
        let span_len = (self.cum[span + 1] - s_base).max(1.0e-30);
        let target = (s - s_base).clamp(0.0, span_len);
        let tol = 1.0e-12 * self.total.max(1.0);
        let mut t = lo + (hi - lo) * (target / span_len);
        for _ in 0..60 {
            let f = Self::gauss16(&self.curve, self.cuts[span], t)
                .ok_or(AroundCurveReason::Arithmetic)?
                - target;
            if f.abs() <= tol || (hi - lo).abs() <= 1.0e-14 * (self.t1 - self.t0).max(1.0) {
                break;
            }
            if f > 0.0 {
                hi = t;
            } else {
                lo = t;
            }
            let spd = Self::speed(&self.curve, t).ok_or(AroundCurveReason::Arithmetic)?;
            let next = if spd > 1.0e-12 {
                t - f / spd
            } else {
                0.5 * (lo + hi)
            };
            t = if lo < next && next < hi {
                next
            } else {
                0.5 * (lo + hi)
            };
        }
        Ok(t.clamp(self.t0, self.t1))
    }

    /// Fast arc-length inversion inside a precomputed station bracket `[t_lo, t_hi]`.
    fn param_in_bracket(
        &self,
        s: f64,
        s_lo: f64,
        s_hi: f64,
        t_lo: f64,
        t_hi: f64,
    ) -> Result<f64, AroundCurveReason> {
        if s <= s_lo || t_hi <= t_lo {
            return Ok(t_lo);
        }
        if s >= s_hi {
            return Ok(t_hi);
        }
        let target = s - s_lo;
        let span_len = (s_hi - s_lo).max(1.0e-30);
        let tol = 1.0e-12 * self.total.max(1.0);
        let mut lo = t_lo;
        let mut hi = t_hi;
        let mut t = lo + (hi - lo) * (target / span_len);
        for _ in 0..40 {
            let f = self
                .length_interval(t_lo, t)
                .ok_or(AroundCurveReason::Arithmetic)?
                - target;
            if f.abs() <= tol || (hi - lo).abs() <= 1.0e-14 * (self.t1 - self.t0).max(1.0) {
                break;
            }
            if f > 0.0 {
                hi = t;
            } else {
                lo = t;
            }
            let spd = Self::speed(&self.curve, t).ok_or(AroundCurveReason::Arithmetic)?;
            let next = if spd > 1.0e-12 {
                t - f / spd
            } else {
                0.5 * (lo + hi)
            };
            t = if lo < next && next < hi {
                next
            } else {
                0.5 * (lo + hi)
            };
        }
        Ok(t.clamp(t_lo, t_hi))
    }

    fn eval_point_unit_tangent(&self, t: f64) -> Result<(V3, V3), AroundCurveReason> {
        let [p_arr, d_arr] = self.curve.point_and_tangent(t);
        if p_arr.iter().chain(d_arr.iter()).any(|v| !v.is_finite()) {
            return Err(AroundCurveReason::Arithmetic);
        }
        let tan = V3(d_arr).unit().ok_or(AroundCurveReason::SpineDegenerate)?;
        Ok((V3(p_arr), tan))
    }
}

struct AroundCurveCoil<'a> {
    spine: NurbsSpine<'a>,
    station_t: Vec<f64>,
    station_p: Vec<V3>,
    station_tan: Vec<V3>,
    frames_r: Vec<V3>,
    frames_s: Vec<V3>,
    radius0: f64,
    radius1: f64,
    theta_total: f64,
}

impl<'a> AroundCurveCoil<'a> {
    fn eval_exact_spine_and_frame(
        &self,
        u: f64,
    ) -> Result<(f64, V3, V3, V3, V3), AroundCurveReason> {
        let n_seg_usize = self.station_t.len() - 1;
        let n_seg = n_seg_usize as f64;
        let u_clamped = u.clamp(0.0, 1.0);
        let scaled = (u_clamped * n_seg).clamp(0.0, n_seg);
        let seg = (scaled.floor() as usize).min(n_seg_usize - 1);
        let tau = (scaled - seg as f64).clamp(0.0, 1.0);
        if tau <= 1.0e-14 {
            return Ok((
                self.station_t[seg],
                self.station_p[seg],
                self.station_tan[seg],
                self.frames_r[seg],
                self.frames_s[seg],
            ));
        }
        if tau >= 1.0 - 1.0e-14 {
            return Ok((
                self.station_t[seg + 1],
                self.station_p[seg + 1],
                self.station_tan[seg + 1],
                self.frames_r[seg + 1],
                self.frames_s[seg + 1],
            ));
        }
        let s_lo = self.spine.total * seg as f64 / n_seg;
        let s_hi = self.spine.total * (seg + 1) as f64 / n_seg;
        let s_target = u_clamped * self.spine.total;
        let t = self.spine.param_in_bracket(
            s_target,
            s_lo,
            s_hi,
            self.station_t[seg],
            self.station_t[seg + 1],
        )?;
        let (spine_p, tangent) = self.spine.eval_point_unit_tangent(t)?;
        let (r, s) = transport_frame(
            self.station_p[seg],
            self.station_tan[seg],
            self.frames_r[seg],
            spine_p,
            tangent,
        )
        .ok_or(AroundCurveReason::FrameDegenerate)?;
        Ok((t, spine_p, tangent, r, s))
    }

    fn point_only(&self, u: f64) -> Result<V3, AroundCurveReason> {
        let (_t, spine_p, _tangent, r, s) = self.eval_exact_spine_and_frame(u)?;
        let u_clamped = u.clamp(0.0, 1.0);
        let theta = self.theta_total * u_clamped;
        let (sin_t, cos_t) = theta.dsin_cos();
        let radius = self.radius0 + (self.radius1 - self.radius0) * u_clamped;
        let e_rad = r.scale(cos_t).add(s.scale(sin_t));
        let q = spine_p.add(e_rad.scale(radius));
        if q.0.iter().any(|v| !v.is_finite()) {
            return Err(AroundCurveReason::Arithmetic);
        }
        Ok(q)
    }

    fn point_derivative(&self, u: f64) -> Result<(V3, V3), AroundCurveReason> {
        let (t, spine_p, tangent, r, s) = self.eval_exact_spine_and_frame(u)?;
        let [_, d1_arr, d2_arr] = self.spine.curve.derivatives(t);
        if d1_arr.iter().chain(d2_arr.iter()).any(|v| !v.is_finite()) {
            return Err(AroundCurveReason::Arithmetic);
        }
        let speed = V3(d1_arr).norm();
        if !speed.is_finite() || speed <= 1.0e-12 {
            return Err(AroundCurveReason::SpineDegenerate);
        }
        let c2 = V3(d2_arr);
        // Exact tangent derivative w.r.t. normalized arc-length parameter u:
        // dT/dt = (C'' - T (C'' . T)) / |C'|, and dt/du = L / |C'|.
        let t_prime = c2
            .sub(tangent.scale(c2.dot(tangent)))
            .scale(self.spine.total / (speed * speed));
        let spine_dp = tangent.scale(self.spine.total);

        let u_clamped = u.clamp(0.0, 1.0);
        let theta = self.theta_total * u_clamped;
        let (sin_t, cos_t) = theta.dsin_cos();
        let radius = self.radius0 + (self.radius1 - self.radius0) * u_clamped;
        let dr = self.radius1 - self.radius0;
        let e_rad = r.scale(cos_t).add(s.scale(sin_t));
        let e_tan = r.scale(-sin_t).add(s.scale(cos_t));

        // Bishop frame derivative: dr/du = -(r . t') t, ds/du = -(s . t') t.
        let q = spine_p.add(e_rad.scale(radius));
        let dq = spine_dp
            .add(e_rad.scale(dr))
            .add(e_tan.scale(radius * self.theta_total))
            .sub(tangent.scale(radius * e_rad.dot(t_prime)));

        if q.0.iter().chain(dq.0.iter()).any(|v| !v.is_finite()) {
            return Err(AroundCurveReason::Arithmetic);
        }
        Ok((q, dq))
    }
}

struct AroundCurvePlan {
    plan: Plan,
    spine_length: f64,
    turns: f64,
}

#[allow(clippy::too_many_arguments)]
fn around_curve_plan(
    spine_order: usize,
    spine_knots: &[f64],
    spine_cvs: &[f64],
    spine_rational: bool,
    radial: [f64; 3],
    radius0: f64,
    radius1: f64,
    turns_or_pitch: f64,
    use_pitch: bool,
    reverse: bool,
    tolerance: f64,
) -> Result<AroundCurvePlan, AroundCurveReason> {
    if spine_knots
        .iter()
        .chain(spine_cvs.iter())
        .chain(radial.iter())
        .any(|v| !v.is_finite())
        || !radius0.is_finite()
        || !radius1.is_finite()
        || !turns_or_pitch.is_finite()
        || !tolerance.is_finite()
        || radius0 <= 0.0
        || radius1 <= 0.0
        || turns_or_pitch <= 0.0
        || tolerance <= 0.0
    {
        return Err(AroundCurveReason::Parameters);
    }

    let nurbs = crate::nearest::Nurbs::new(spine_order, spine_knots, spine_cvs, spine_rational)
        .ok_or(AroundCurveReason::SpineDegenerate)?;
    let spine = NurbsSpine::new(nurbs)?;

    let turns = if use_pitch {
        spine.total / turns_or_pitch
    } else {
        turns_or_pitch
    };
    if !turns.is_finite() || turns <= 0.0 || turns > MAX_TURNS {
        return Err(AroundCurveReason::Parameters);
    }

    // Build initial uniform arc-length RMF stations in Rust.
    let knot_spans = spine.cuts.len().saturating_sub(1).max(1);
    let mut n_seg = 64usize
        .max(knot_spans.saturating_mul(16))
        .max((turns * 24.0).ceil() as usize)
        .min(2048);

    let mut station_t = Vec::with_capacity(n_seg + 1);
    let mut station_p = Vec::with_capacity(n_seg + 1);
    let mut station_tan = Vec::with_capacity(n_seg + 1);
    for i in 0..=n_seg {
        let t = if i == 0 {
            spine.t0
        } else if i == n_seg {
            spine.t1
        } else {
            spine.param_at_length(spine.total * i as f64 / n_seg as f64)?
        };
        let (p, tan) = spine.eval_point_unit_tangent(t)?;
        station_t.push(t);
        station_p.push(p);
        station_tan.push(tan);
    }

    let t0 = station_tan[0];
    let radial_v = V3(radial);
    let r0 = radial_v
        .sub(t0.scale(radial_v.dot(t0)))
        .unit()
        .ok_or(AroundCurveReason::FrameDegenerate)?;
    let s0 = t0
        .cross(r0)
        .unit()
        .ok_or(AroundCurveReason::FrameDegenerate)?;

    let transport_all =
        |pts: &[V3], tans: &[V3]| -> Result<(Vec<V3>, Vec<V3>), AroundCurveReason> {
            let mut fr = Vec::with_capacity(pts.len());
            let mut fs = Vec::with_capacity(pts.len());
            fr.push(r0);
            fs.push(s0);
            for i in 0..pts.len() - 1 {
                let (rn, sn) = transport_frame(pts[i], tans[i], fr[i], pts[i + 1], tans[i + 1])
                    .ok_or(AroundCurveReason::FrameDegenerate)?;
                fr.push(rn);
                fs.push(sn);
            }
            Ok((fr, fs))
        };

    let (mut frames_r, mut frames_s) = transport_all(&station_p, &station_tan)?;

    // Adaptively refine the RMF station table in Rust until the double-reflection
    // frame discretization error scaled by max radius is well below tolerance.
    let max_radius = radius0.max(radius1);
    let rmf_target = tolerance * 0.05;
    while n_seg < MAX_RMF_SEGMENTS {
        let mut mid_t = Vec::with_capacity(n_seg);
        let mut mid_p = Vec::with_capacity(n_seg);
        let mut mid_tan = Vec::with_capacity(n_seg);
        let mut max_rmf_err = 0.0_f64;
        for i in 0..n_seg {
            let s_lo = spine.total * i as f64 / n_seg as f64;
            let s_hi = spine.total * (i + 1) as f64 / n_seg as f64;
            let s_mid = 0.5 * (s_lo + s_hi);
            let tm = spine.param_in_bracket(s_mid, s_lo, s_hi, station_t[i], station_t[i + 1])?;
            let (pm, tanm) = spine.eval_point_unit_tangent(tm)?;
            let (r_mid, _) = transport_frame(station_p[i], station_tan[i], frames_r[i], pm, tanm)
                .ok_or(AroundCurveReason::FrameDegenerate)?;
            let (r_refined, _) =
                transport_frame(pm, tanm, r_mid, station_p[i + 1], station_tan[i + 1])
                    .ok_or(AroundCurveReason::FrameDegenerate)?;
            let err = r_refined.distance(frames_r[i + 1]) * max_radius;
            if !err.is_finite() {
                return Err(AroundCurveReason::Arithmetic);
            }
            if err > max_rmf_err {
                max_rmf_err = err;
            }
            mid_t.push(tm);
            mid_p.push(pm);
            mid_tan.push(tanm);
        }
        if max_rmf_err <= rmf_target {
            break;
        }
        let mut next_t = Vec::with_capacity(2 * n_seg + 1);
        let mut next_p = Vec::with_capacity(2 * n_seg + 1);
        let mut next_tan = Vec::with_capacity(2 * n_seg + 1);
        for i in 0..n_seg {
            next_t.push(station_t[i]);
            next_p.push(station_p[i]);
            next_tan.push(station_tan[i]);
            next_t.push(mid_t[i]);
            next_p.push(mid_p[i]);
            next_tan.push(mid_tan[i]);
        }
        next_t.push(*station_t.last().unwrap());
        next_p.push(*station_p.last().unwrap());
        next_tan.push(*station_tan.last().unwrap());
        n_seg *= 2;
        station_t = next_t;
        station_p = next_p;
        station_tan = next_tan;
        let (fr, fs) = transport_all(&station_p, &station_tan)?;
        frames_r = fr;
        frames_s = fs;
    }

    // Normalized arc-length fractions of interior spine knots so localized NURBS
    // features are explicitly checked during deviation qualification.
    let interior_knot_u: Vec<f64> = spine.cum[1..spine.cum.len() - 1]
        .iter()
        .map(|&c| (c / spine.total).clamp(0.0, 1.0))
        .collect();
    let spine_length = spine.total;
    let theta_total = if reverse { -TAU * turns } else { TAU * turns };
    let coil = AroundCurveCoil {
        spine,
        station_t,
        station_p,
        station_tan,
        frames_r,
        frames_s,
        radius0,
        radius1,
        theta_total,
    };

    let base = (turns * 6.0).ceil().max(4.0) as usize;
    let maximum = (turns * MAX_SPANS_PER_TURN as f64).ceil().max(16.0) as usize;
    let mut spans = base.min(maximum);
    loop {
        let h = 1.0 / spans as f64;
        let mut poles = Vec::with_capacity(3 * spans + 1);
        let mut max_deviation = 0.0_f64;
        for span in 0..spans {
            let u0 = h * span as f64;
            let u1 = h * (span + 1) as f64;
            let (p0, d0) = coil.point_derivative(u0)?;
            let (p1, d1) = coil.point_derivative(u1)?;
            let control = [p0, p0.add(d0.scale(h / 3.0)), p1.sub(d1.scale(h / 3.0)), p1];
            if control.iter().flat_map(|v| v.0).any(|v| !v.is_finite()) {
                return Err(AroundCurveReason::Arithmetic);
            }
            if span == 0 {
                poles.extend(control);
            } else {
                poles.extend_from_slice(&control[1..]);
            }
            for sample in 1..16 {
                let t = sample as f64 / 16.0;
                let actual = bezier_point(control, t);
                let expected = coil.point_only(u0 + h * t)?;
                let err = actual.distance(expected);
                if !err.is_finite() {
                    return Err(AroundCurveReason::Arithmetic);
                }
                max_deviation = max_deviation.max(err);
            }
            // Check every interior spine knot inside (u0, u1) against the true NURBS spine.
            let k_start = interior_knot_u.partition_point(|&uk| uk <= u0);
            for &uk in &interior_knot_u[k_start..] {
                if uk >= u1 {
                    break;
                }
                let t = (uk - u0) / h;
                let actual = bezier_point(control, t);
                let expected = coil.point_only(uk)?;
                let err = actual.distance(expected);
                if !err.is_finite() {
                    return Err(AroundCurveReason::Arithmetic);
                }
                max_deviation = max_deviation.max(err);
            }
        }
        if max_deviation <= tolerance {
            let mut knots = Vec::with_capacity(3 * spans + 3);
            knots.extend([0.0; 3]);
            for boundary in 1..spans {
                let value = boundary as f64 / spans as f64;
                knots.extend([value; 3]);
            }
            knots.extend([1.0; 3]);
            return Ok(AroundCurvePlan {
                plan: Plan {
                    poles,
                    knots,
                    max_deviation,
                    spans,
                },
                spine_length,
                turns,
            });
        }
        if spans >= maximum {
            return Err(AroundCurveReason::Tolerance);
        }
        spans = spans.saturating_mul(2).min(maximum);
    }
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    let bytes = len.checked_mul(std::mem::size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn byte_ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// Build one cubic C1 NURBS plan for a rotation-minimizing Helix or Spiral
/// wound around an openNURBS spine curve `(order, knots, homogeneous cvs, rational)`.
///
/// Output buffers may be uninitialized (`MaybeUninit`); this function never
/// forms `&mut [T]` over uninitialized caller memory and validates all pointer
/// spans and byte-range overlaps before any reads or writes. Pointer/overlap
/// rejections (`ERR_NULL`) leave all caller buffers untouched. Domain failures
/// (`ERR_INPUT` / `ERR_TOLERANCE`) initialize all scalar outputs (`0` / `0.0` /
/// reason). Capacity failures (`ERR_SIZE`) initialize all scalar outputs with
/// the required `out_poles` and `out_knots` capacities (`out_reason = 0`) without
/// writing `poles` or `knots`.
///
/// # Safety
///
/// Input spans must be readable and output spans writable for their declared
/// capacities, and no output span may overlap any input span or other output
/// span.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_coil_around_curve_plan(
    spine_order: usize,
    spine_knots: *const f64,
    spine_knot_count: usize,
    spine_cvs: *const f64,
    spine_cv_count: usize,
    spine_rational: u8,
    radial: *const f64,
    radius0: f64,
    radius1: f64,
    turns_or_pitch: f64,
    use_pitch: u8,
    reverse: u8,
    tolerance: f64,
    poles: *mut f64,
    pole_capacity: usize,
    knots: *mut f64,
    knot_capacity: usize,
    out_poles: *mut u64,
    out_knots: *mut u64,
    out_spans: *mut u64,
    out_deviation: *mut f64,
    out_spine_length: *mut f64,
    out_turns: *mut f64,
    out_reason: *mut u32,
) -> i32 {
    // 1. Validate all scalar output pointers before any dereference.
    if !crate::raw_span_is_valid(out_poles.cast_const(), 1)
        || !crate::raw_span_is_valid(out_knots.cast_const(), 1)
        || !crate::raw_span_is_valid(out_spans.cast_const(), 1)
        || !crate::raw_span_is_valid(out_deviation.cast_const(), 1)
        || !crate::raw_span_is_valid(out_spine_length.cast_const(), 1)
        || !crate::raw_span_is_valid(out_turns.cast_const(), 1)
        || !crate::raw_span_is_valid(out_reason.cast_const(), 1)
    {
        return ERR_NULL;
    }

    // 2. Validate output buffer metadata (without forming &mut slices).
    if !crate::raw_span_is_valid(poles.cast_const(), pole_capacity)
        || !crate::raw_span_is_valid(knots.cast_const(), knot_capacity)
    {
        return ERR_NULL;
    }

    // 3. Validate input metadata.
    let Some(cv_values) = spine_cv_count.checked_mul(SPINE_CV_STRIDE) else {
        return ERR_NULL;
    };
    if !crate::raw_span_is_valid(spine_knots, spine_knot_count)
        || !crate::raw_span_is_valid(spine_cvs, cv_values)
        || !crate::raw_span_is_valid(radial, 3)
    {
        return ERR_NULL;
    }

    // 4. Reject any input/output or output/output byte-range overlap BEFORE reads/writes.
    let (Some(r_sk), Some(r_scv), Some(r_rad)) = (
        byte_range(spine_knots, spine_knot_count),
        byte_range(spine_cvs, cv_values),
        byte_range(radial, 3),
    ) else {
        return ERR_NULL;
    };
    let (
        Some(r_poles),
        Some(r_knots),
        Some(r_op),
        Some(r_ok),
        Some(r_os),
        Some(r_od),
        Some(r_ol),
        Some(r_ot),
        Some(r_or),
    ) = (
        byte_range(poles.cast_const(), pole_capacity),
        byte_range(knots.cast_const(), knot_capacity),
        byte_range(out_poles.cast_const(), 1),
        byte_range(out_knots.cast_const(), 1),
        byte_range(out_spans.cast_const(), 1),
        byte_range(out_deviation.cast_const(), 1),
        byte_range(out_spine_length.cast_const(), 1),
        byte_range(out_turns.cast_const(), 1),
        byte_range(out_reason.cast_const(), 1),
    )
    else {
        return ERR_NULL;
    };
    let inputs = [r_sk, r_scv, r_rad];
    let outputs = [r_poles, r_knots, r_op, r_ok, r_os, r_od, r_ol, r_ot, r_or];
    for (i, &out_r) in outputs.iter().enumerate() {
        if out_r.0 == out_r.1 {
            continue;
        }
        if inputs
            .iter()
            .any(|&in_r| in_r.0 < in_r.1 && byte_ranges_overlap(in_r, out_r))
        {
            return ERR_NULL;
        }
        for &other in &outputs[i + 1..] {
            if other.0 < other.1 && byte_ranges_overlap(out_r, other) {
                return ERR_NULL;
            }
        }
    }

    // 5. Initialize scalar outputs via ptr::write (safe for MaybeUninit).
    unsafe {
        std::ptr::write(out_poles, 0);
        std::ptr::write(out_knots, 0);
        std::ptr::write(out_spans, 0);
        std::ptr::write(out_deviation, 0.0);
        std::ptr::write(out_spine_length, 0.0);
        std::ptr::write(out_turns, 0.0);
        std::ptr::write(out_reason, 0);
    }

    if spine_rational > 1 || use_pitch > 1 || reverse > 1 || spine_cv_count > MAX_SPINE_CVS {
        unsafe { std::ptr::write(out_reason, AroundCurveReason::Parameters as u32) };
        return ERR_INPUT;
    }

    let Some(sk_slice) = (unsafe { crate::checked_slice(spine_knots, spine_knot_count) }) else {
        return ERR_NULL;
    };
    let Some(scv_slice) = (unsafe { crate::checked_slice(spine_cvs, cv_values) }) else {
        return ERR_NULL;
    };
    let Some(rad_slice) = (unsafe { crate::checked_slice(radial, 3) }) else {
        return ERR_NULL;
    };
    let radial_arr = [rad_slice[0], rad_slice[1], rad_slice[2]];

    let result = match around_curve_plan(
        spine_order,
        sk_slice,
        scv_slice,
        spine_rational != 0,
        radial_arr,
        radius0,
        radius1,
        turns_or_pitch,
        use_pitch != 0,
        reverse != 0,
        tolerance,
    ) {
        Ok(value) => value,
        Err(reason) => {
            unsafe { std::ptr::write(out_reason, reason as u32) };
            return reason.status();
        }
    };

    let plan = &result.plan;
    let Some(pole_values) = plan.poles.len().checked_mul(3) else {
        return ERR_SIZE;
    };
    if pole_values > pole_capacity || plan.knots.len() > knot_capacity {
        unsafe {
            std::ptr::write(out_poles, pole_values as u64);
            std::ptr::write(out_knots, plan.knots.len() as u64);
            std::ptr::write(out_spans, plan.spans as u64);
            std::ptr::write(out_deviation, plan.max_deviation);
            std::ptr::write(out_spine_length, result.spine_length);
            std::ptr::write(out_turns, result.turns);
            std::ptr::write(out_reason, 0);
        }
        return ERR_SIZE;
    }

    // 6. Write outputs via raw pointers (never forming &mut [f64] over MaybeUninit).
    unsafe {
        for (index, point) in plan.poles.iter().enumerate() {
            std::ptr::copy_nonoverlapping(point.0.as_ptr(), poles.add(3 * index), 3);
        }
        std::ptr::copy_nonoverlapping(plan.knots.as_ptr(), knots, plan.knots.len());
        std::ptr::write(out_poles, pole_values as u64);
        std::ptr::write(out_knots, plan.knots.len() as u64);
        std::ptr::write(out_spans, plan.spans as u64);
        std::ptr::write(out_deviation, plan.max_deviation);
        std::ptr::write(out_spine_length, result.spine_length);
        std::ptr::write(out_turns, result.turns);
        std::ptr::write(out_reason, 0);
    }
    0
}

/// Build a symmetric through-point catenary as one cubic C1 NURBS plan.
///
/// # Safety
///
/// Input triples are readable; output spans and scalar outputs are writable for
/// their declared capacities and do not overlap.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_catenary_plan(
    start: *const f64,
    end: *const f64,
    axis_point: *const f64,
    through: *const f64,
    tolerance: f64,
    poles: *mut f64,
    pole_capacity: usize,
    knots: *mut f64,
    knot_capacity: usize,
    out_poles: *mut u64,
    out_knots: *mut u64,
    out_spans: *mut u64,
    out_deviation: *mut f64,
) -> i32 {
    let mut reason = 0;
    narwhal_pure_core_catenary_plan_v2(
        start,
        end,
        axis_point,
        through,
        tolerance,
        poles,
        pole_capacity,
        knots,
        knot_capacity,
        out_poles,
        out_knots,
        out_spans,
        out_deviation,
        &mut reason,
    )
}

/// Required-native catenary planner with stable named error reasons.
/// No output counts or geometry are published on failure. Finite-input and
/// finite-result refusal intentionally fixes the original Python NaN/inf bug.
/// # Safety
/// Same disjoint readable/writable span contract as the legacy catenary export;
/// out_reason additionally points to one writable u32.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_catenary_plan_v2(
    start: *const f64,
    end: *const f64,
    axis_point: *const f64,
    through: *const f64,
    tolerance: f64,
    poles: *mut f64,
    pole_capacity: usize,
    knots: *mut f64,
    knot_capacity: usize,
    out_poles: *mut u64,
    out_knots: *mut u64,
    out_spans: *mut u64,
    out_deviation: *mut f64,
    out_reason: *mut u32,
) -> i32 {
    if !out_poles.is_null() {
        *out_poles = 0;
    }
    if !out_knots.is_null() {
        *out_knots = 0;
    }
    if !out_spans.is_null() {
        *out_spans = 0;
    }
    if !out_deviation.is_null() {
        *out_deviation = 0.0;
    }
    if !out_reason.is_null() {
        *out_reason = 0;
    }
    if out_poles.is_null()
        || out_knots.is_null()
        || out_spans.is_null()
        || out_deviation.is_null()
        || out_reason.is_null()
    {
        return ERR_NULL;
    }
    let triple = |ptr| match crate::checked_slice(ptr, 3) {
        Some(value) => Ok([value[0], value[1], value[2]]),
        None => Err(ERR_NULL),
    };
    let plan = match catenary_plan(
        match triple(start) {
            Ok(v) => v,
            Err(e) => return e,
        },
        match triple(end) {
            Ok(v) => v,
            Err(e) => return e,
        },
        match triple(axis_point) {
            Ok(v) => v,
            Err(e) => return e,
        },
        match triple(through) {
            Ok(v) => v,
            Err(e) => return e,
        },
        tolerance,
    ) {
        Ok(value) => value,
        Err(reason) => {
            *out_reason = reason as u32;
            return reason.status();
        }
    };
    let pole_values = plan.poles.len() * 3;
    if pole_values > pole_capacity || plan.knots.len() > knot_capacity {
        return ERR_SIZE;
    }
    let pole_output = match crate::checked_slice_mut(poles, pole_capacity) {
        Some(value) => value,
        None => return ERR_NULL,
    };
    let knot_output = match crate::checked_slice_mut(knots, knot_capacity) {
        Some(value) => value,
        None => return ERR_NULL,
    };
    for (index, point) in plan.poles.iter().enumerate() {
        pole_output[3 * index..3 * index + 3].copy_from_slice(&point.0);
    }
    knot_output[..plan.knots.len()].copy_from_slice(&plan.knots);
    *out_poles = pole_values as u64;
    *out_knots = plan.knots.len() as u64;
    *out_spans = plan.spans as u64;
    *out_deviation = plan.max_deviation;
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analytic_preview_has_exact_count_endpoints_and_reverse() {
        let s = [0., 0., 0.];
        let e = [0., 0., 5.];
        let r = [1., 0., 0.];
        let mut out = [0.; 15];
        let mut used = 0;
        let rc = unsafe {
            narwhal_pure_core_coil_preview(
                s.as_ptr(),
                e.as_ptr(),
                r.as_ptr(),
                2.,
                3.,
                1.,
                0,
                0,
                5,
                out.as_mut_ptr(),
                out.len(),
                &mut used,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(used, 15);
        assert_eq!(&out[..3], &[2., 0., 0.]);
        assert!((out[12] - 3.).abs() < 1e-12);
        assert!((out[14] - 5.).abs() < 1e-12);
    }

    #[test]
    fn helix_plan_has_expected_endpoints_knots_and_deviation() {
        let result = plan(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 10.0],
            [1.0, 0.0, 0.0],
            2.0,
            2.0,
            3.0,
            false,
            0.001,
            false,
        )
        .expect("helix");
        assert_eq!(result.poles.len(), 3 * result.spans + 1);
        assert_eq!(result.knots.len(), result.poles.len() + 2);
        assert!(result.max_deviation <= 0.001);
        assert!(result.poles[0].distance(V3([2.0, 0.0, 0.0])) < 1.0e-12);
        assert!(result.poles.last().unwrap().distance(V3([2.0, 0.0, 10.0])) < 1.0e-10);
    }

    #[test]
    fn spiral_radius_and_reverse_direction_are_preserved() {
        let forward = plan(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 4.0],
            [1.0, 0.0, 0.0],
            1.0,
            3.0,
            1.0,
            false,
            0.01,
            false,
        )
        .expect("spiral");
        let reverse = plan(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 4.0],
            [1.0, 0.0, 0.0],
            1.0,
            3.0,
            1.0,
            true,
            0.01,
            false,
        )
        .expect("reverse");
        assert!(forward.poles.last().unwrap().distance(V3([3.0, 0.0, 4.0])) < 1.0e-10);
        assert!(forward.poles[1].0[1] > 0.0);
        assert!(reverse.poles[1].0[1] < 0.0);
        let flat = plan(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 4.0],
            [1.0, 0.0, 0.0],
            1.0,
            3.0,
            1.0,
            false,
            0.01,
            true,
        )
        .expect("flat spiral");
        assert!(flat.poles.iter().all(|point| point.0[2].abs() < 1.0e-12));
        assert!(flat.poles.last().unwrap().distance(V3([3.0, 0.0, 0.0])) < 1.0e-10);
    }

    #[test]
    fn symmetric_catenary_has_exact_endpoints_apex_and_tolerance() {
        let result = catenary_plan(
            [-5.0, 0.0, 0.0],
            [5.0, 0.0, 0.0],
            [0.0, -1.0, 0.0],
            [0.0, -2.0, 0.0],
            0.001,
        )
        .expect("catenary");
        assert!(result.poles[0].distance(V3([-5.0, 0.0, 0.0])) < 1e-12);
        assert!(result.poles.last().unwrap().distance(V3([5.0, 0.0, 0.0])) < 1e-12);
        assert!(result.max_deviation <= 0.001);
        let apex = result.poles[3 * (result.spans / 2)];
        assert!(apex.distance(V3([0.0, -2.0, 0.0])) < 1e-10);
    }

    fn assert_passes(poles: &[V3], spans: usize, target: V3, tolerance: f64) {
        let mut best = f64::INFINITY;
        for span in 0..spans {
            let c = [
                poles[3 * span],
                poles[3 * span + 1],
                poles[3 * span + 2],
                poles[3 * span + 3],
            ];
            for i in 0..=400 {
                best = best.min(bezier_point(c, i as f64 / 400.0).distance(target));
            }
        }
        assert!(best < tolerance, "closest {best}");
    }

    #[test]
    fn catenary_passes_through_an_off_centre_point() {
        let r = catenary_plan(
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [5.0, 3.0, 0.0],
            [2.0, 3.0, 0.0],
            0.001,
        )
        .expect("off-centre catenary");
        assert!(r.poles[0].distance(V3([0.0, 0.0, 0.0])) < 1e-12);
        assert!(r.poles.last().unwrap().distance(V3([10.0, 0.0, 0.0])) < 1e-9);
        assert_passes(&r.poles, r.spans, V3([2.0, 3.0, 0.0]), 0.01);
    }

    #[test]
    fn catenary_joins_ends_at_different_heights() {
        let r = catenary_plan(
            [0.0, 0.0, 0.0],
            [10.0, 2.0, 0.0],
            [5.0, -5.0, 0.0],
            [4.0, -3.0, 0.0],
            0.001,
        )
        .expect("uneven catenary");
        assert!(r.poles[0].distance(V3([0.0, 0.0, 0.0])) < 1e-12);
        assert!(r.poles.last().unwrap().distance(V3([10.0, 2.0, 0.0])) < 1e-9);
        assert!(r.max_deviation <= 0.001);
        assert_passes(&r.poles, r.spans, V3([4.0, -3.0, 0.0]), 0.01);
        // A point above the chord cannot be hung through.
        assert_eq!(
            catenary_plan(
                [0.0, 0.0, 0.0],
                [10.0, 2.0, 0.0],
                [5.0, -5.0, 0.0],
                [4.0, 3.0, 0.0],
                0.001,
            )
            .err(),
            Some(CatenaryReason::Through)
        );
    }

    #[test]
    fn invalid_and_insufficient_outputs_publish_no_counts() {
        let start = [0.0, 0.0, 0.0];
        let end = [0.0, 0.0, 1.0];
        let radial = [1.0, 0.0, 0.0];
        let mut poles = [0.0; 3];
        let mut knots = [0.0; 3];
        let mut np = 9_u64;
        let mut nk = 9_u64;
        let mut ns = 9_u64;
        let mut dev = 9.0;
        let code = unsafe {
            narwhal_pure_core_coil_plan(
                start.as_ptr(),
                end.as_ptr(),
                radial.as_ptr(),
                1.0,
                1.0,
                1.0,
                0,
                0.01,
                0,
                poles.as_mut_ptr(),
                poles.len(),
                knots.as_mut_ptr(),
                knots.len(),
                &mut np,
                &mut nk,
                &mut ns,
                &mut dev,
            )
        };
        assert_eq!(code, ERR_SIZE);
        assert_eq!((np, nk, ns, dev), (0, 0, 0, 0.0));
        assert_eq!(
            plan(start, start, radial, 1.0, 1.0, 1.0, false, 0.01, false).err(),
            Some(ERR_INPUT)
        );
    }

    /// OpenNURBS line segment from `(0, 0, 0)` to `(0, 0, length)` (order 2, non-rational).
    fn line_nurbs(length: f64) -> (usize, Vec<f64>, Vec<f64>, bool) {
        let knots = vec![0.0, 1.0];
        let cvs = vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, length, 1.0];
        (2, knots, cvs, false)
    }

    /// Exact rational quadratic NURBS semicircle of radius `r` in XY plane (`[0, pi]`).
    fn semicircle_nurbs(r: f64) -> (usize, Vec<f64>, Vec<f64>, bool) {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        // Two 90-degree rational quadratic Bezier spans joined at knot 1.0 (openNURBS: 5 CVs, order 3 -> 6 knots).
        let knots = vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0];
        let cvs = vec![
            r,
            0.0,
            0.0,
            1.0, // P0 = (r, 0, 0)
            r * w,
            r * w,
            0.0,
            w, // P1 = (r, r, 0) * w
            0.0,
            r,
            0.0,
            1.0, // P2 = (0, r, 0)
            -r * w,
            r * w,
            0.0,
            w, // P3 = (-r, r, 0) * w
            -r,
            0.0,
            0.0,
            1.0, // P4 = (-r, 0, 0)
        ];
        (3, knots, cvs, true)
    }

    /// Exact rational quadratic NURBS full circle of radius `r` in XY plane (`[0, 2*pi]`).
    fn full_circle_nurbs(r: f64) -> (usize, Vec<f64>, Vec<f64>, bool) {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        // Four 90-degree spans: 9 CVs, order 3 -> 10 knots.
        let knots = vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
        let cvs = vec![
            r,
            0.0,
            0.0,
            1.0,
            r * w,
            r * w,
            0.0,
            w,
            0.0,
            r,
            0.0,
            1.0,
            -r * w,
            r * w,
            0.0,
            w,
            -r,
            0.0,
            0.0,
            1.0,
            -r * w,
            -r * w,
            0.0,
            w,
            0.0,
            -r,
            0.0,
            1.0,
            r * w,
            -r * w,
            0.0,
            w,
            r,
            0.0,
            0.0,
            1.0,
        ];
        (3, knots, cvs, true)
    }

    /// High-accuracy cubic C1 NURBS approximation of 3D circular helix
    /// `C(phi) = (a cos phi, a sin phi, b phi)` for `phi in [0, phi_max]`.
    fn helix_3d_nurbs(
        a: f64,
        b: f64,
        phi_max: f64,
        spans: usize,
    ) -> (usize, Vec<f64>, Vec<f64>, bool) {
        let h = phi_max / spans as f64;
        let mut poles = Vec::with_capacity(3 * spans + 1);
        for s in 0..spans {
            let p0_phi = h * s as f64;
            let p1_phi = h * (s + 1) as f64;
            let (s0, c0) = p0_phi.dsin_cos();
            let (s1, c1) = p1_phi.dsin_cos();
            let q0 = V3([a * c0, a * s0, b * p0_phi]);
            let d0 = V3([-a * s0, a * c0, b]);
            let q1 = V3([a * c1, a * s1, b * p1_phi]);
            let d1 = V3([-a * s1, a * c1, b]);
            let ctrl = [q0, q0.add(d0.scale(h / 3.0)), q1.sub(d1.scale(h / 3.0)), q1];
            if s == 0 {
                poles.extend(ctrl);
            } else {
                poles.extend_from_slice(&ctrl[1..]);
            }
        }
        let mut knots = Vec::with_capacity(3 * spans + 3);
        knots.extend([0.0; 3]);
        for boundary in 1..spans {
            let v = boundary as f64 / spans as f64;
            knots.extend([v; 3]);
        }
        knots.extend([1.0; 3]);
        let mut cvs = Vec::with_capacity(poles.len() * 4);
        for p in poles {
            cvs.extend_from_slice(&[p.0[0], p.0[1], p.0[2], 1.0]);
        }
        (4, knots, cvs, false)
    }

    #[test]
    fn around_curve_straight_line_matches_axis_helix_and_spiral() {
        let (order, knots, cvs, rat) = line_nurbs(10.0);
        let straight = plan(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 10.0],
            [1.0, 0.0, 0.0],
            2.0,
            2.0,
            3.0,
            false,
            0.001,
            false,
        )
        .expect("straight helix");
        let around = around_curve_plan(
            order,
            &knots,
            &cvs,
            rat,
            [1.0, 0.0, 0.0],
            2.0,
            2.0,
            3.0,
            false,
            false,
            0.001,
        )
        .expect("around line helix");
        assert!((around.spine_length - 10.0).abs() < 1.0e-12);
        assert!((around.turns - 3.0).abs() < 1.0e-12);
        assert_eq!(around.plan.poles.len(), 3 * around.plan.spans + 1);
        assert_eq!(around.plan.knots.len(), around.plan.poles.len() + 2);
        assert!(around.plan.max_deviation <= 0.001);
        assert!(around.plan.poles[0].distance(straight.poles[0]) < 1.0e-12);
        assert!(
            around
                .plan
                .poles
                .last()
                .unwrap()
                .distance(*straight.poles.last().unwrap())
                < 1.0e-10
        );

        // Pitch mode derives turns = spine_length / pitch inside Rust
        let pitch_res = around_curve_plan(
            order,
            &knots,
            &cvs,
            rat,
            [1.0, 0.0, 0.0],
            2.0,
            2.0,
            2.0,
            true,
            false,
            0.001,
        )
        .expect("around line pitch mode");
        assert!((pitch_res.turns - 5.0).abs() < 1.0e-12);

        // Variable-radius spiral + ReverseTwist
        let fwd = around_curve_plan(
            order,
            &knots,
            &cvs,
            rat,
            [1.0, 0.0, 0.0],
            1.0,
            3.0,
            2.0,
            false,
            false,
            0.001,
        )
        .expect("around spiral fwd");
        let rev = around_curve_plan(
            order,
            &knots,
            &cvs,
            rat,
            [1.0, 0.0, 0.0],
            1.0,
            3.0,
            2.0,
            false,
            true,
            0.001,
        )
        .expect("around spiral rev");
        assert!(fwd.plan.poles[0].distance(V3([1.0, 0.0, 0.0])) < 1.0e-12);
        assert!(
            fwd.plan
                .poles
                .last()
                .unwrap()
                .distance(V3([3.0, 0.0, 10.0]))
                < 1.0e-10
        );
        assert!(fwd.plan.poles[1].0[1] > 0.0);
        assert!(rev.plan.poles[1].0[1] < 0.0);
    }

    #[test]
    fn around_curve_circular_spine_has_zero_spurious_twist_and_exact_radius() {
        // OURS: Rotation-minimizing frame around a planar circle keeps the initial
        // out-of-plane radial vector (+Z) parallel to +Z throughout the full loop.
        let major_r = 10.0;
        let minor_r = 1.5;
        let (order, knots, cvs, rat) = full_circle_nurbs(major_r);
        let result = around_curve_plan(
            order,
            &knots,
            &cvs,
            rat,
            [0.0, 0.0, 1.0],
            minor_r,
            minor_r,
            6.0,
            false,
            false,
            0.001,
        )
        .expect("torus coil");
        assert!((result.spine_length - TAU * major_r).abs() < 1.0e-10);
        assert!(result.plan.max_deviation <= 0.001);
        // Start and end must both sit at (major_r, 0, +minor_r) after integer turns.
        assert!(result.plan.poles[0].distance(V3([major_r, 0.0, minor_r])) < 1.0e-11);
        assert!(
            result
                .plan
                .poles
                .last()
                .unwrap()
                .distance(V3([major_r, 0.0, minor_r]))
                < 1.0e-6
        );
        // Every span endpoint sits at exact minor_r from the circular spine.
        for s in 0..=result.plan.spans {
            let p = result.plan.poles[3 * s];
            let rho = (p.0[0] * p.0[0] + p.0[1] * p.0[1]).sqrt();
            let dist_to_circle = ((rho - major_r).dpowi(2) + p.0[2].dpowi(2)).sqrt();
            assert!(
                (dist_to_circle - minor_r).abs() < 1.0e-4,
                "span {s}: dist_to_circle={dist_to_circle} != {minor_r}"
            );
        }

        // In-plane radial (+X) around a semicircle: RMF transports +X to -X at pi,
        // so after integer turns the endpoint sits at (-major_r - minor_r, 0, 0).
        let (s_ord, s_knots, s_cvs, s_rat) = semicircle_nurbs(major_r);
        let in_plane = around_curve_plan(
            s_ord,
            &s_knots,
            &s_cvs,
            s_rat,
            [1.0, 0.0, 0.0],
            minor_r,
            minor_r,
            3.0,
            false,
            false,
            0.001,
        )
        .expect("in-plane semicircle coil");
        assert!((in_plane.spine_length - std::f64::consts::PI * major_r).abs() < 1.0e-10);
        assert!(in_plane.plan.poles[0].distance(V3([major_r + minor_r, 0.0, 0.0])) < 1.0e-11);
        assert!(
            in_plane
                .plan
                .poles
                .last()
                .unwrap()
                .distance(V3([-major_r - minor_r, 0.0, 0.0]))
                < 1.0e-6
        );
    }

    #[test]
    fn transport_frame_matches_closed_form_rmf_on_3d_helix() {
        // Closed-form Bishop (rotation-minimizing) frame on a 3D circular helix:
        //   C(phi) = (a cos phi, a sin phi, b phi), c = sqrt(a^2 + b^2), s = c * phi
        //   T(phi) = (-a sin phi, a cos phi, b) / c
        //   N(phi) = (-cos phi, -sin phi, 0)
        //   B(phi) = (b sin phi, -b cos phi, a) / c
        // Torsion tau = b / c^2 is constant, so Bishop phase is psi(phi) = psi0 - (b/c) * phi.
        // With initial radial r(0) = (1, 0, 0) = -N(0) (psi0 = pi):
        //   r(phi) = -cos((b/c) phi) N(phi) + sin((b/c) phi) B(phi)
        //   s(phi) = -sin((b/c) phi) N(phi) - cos((b/c) phi) B(phi)
        // Dropping the second reflection in `transport_frame` breaks O(h^4) parallel
        // transport on this non-planar curve and produces a large O(1) frame twist error.
        let a = 6.0_f64;
        let b = 4.0_f64;
        let c = (a * a + b * b).sqrt();
        let phi_max = TAU;
        let steps = 64usize;

        let helix_pt = |phi: f64| V3([a * phi.dcos(), a * phi.dsin(), b * phi]);
        let helix_tan = |phi: f64| V3([-a * phi.dsin() / c, a * phi.dcos() / c, b / c]);
        let exact_rmf = |phi: f64| {
            let n = V3([-phi.dcos(), -phi.dsin(), 0.0]);
            let bn = V3([b * phi.dsin() / c, -b * phi.dcos() / c, a / c]);
            let alpha = (b / c) * phi;
            let (sa, ca) = alpha.dsin_cos();
            let r = n.scale(-ca).add(bn.scale(sa));
            let s = n.scale(-sa).add(bn.scale(-ca));
            (r, s)
        };

        let run_rmf_steps = |steps: usize| -> (f64, f64) {
            let mut p_prev = helix_pt(0.0);
            let mut t_prev = helix_tan(0.0);
            let mut r_prev = V3([1.0, 0.0, 0.0]);
            let mut max_r_err = 0.0_f64;
            let mut max_s_err = 0.0_f64;
            for k in 1..=steps {
                let phi = phi_max * k as f64 / steps as f64;
                let p_cur = helix_pt(phi);
                let t_cur = helix_tan(phi);
                let (r_cur, s_cur) = transport_frame(p_prev, t_prev, r_prev, p_cur, t_cur)
                    .expect("3d helix RMF step");
                let (r_exact, s_exact) = exact_rmf(phi);
                max_r_err = max_r_err.max(r_cur.distance(r_exact));
                max_s_err = max_s_err.max(s_cur.distance(s_exact));
                p_prev = p_cur;
                t_prev = t_cur;
                r_prev = r_cur;
            }
            (max_r_err, max_s_err)
        };

        let (err_r_32, _) = run_rmf_steps(32);
        let (max_r_err, max_s_err) = run_rmf_steps(steps);
        // Double reflection is O(h^4) accurate (~9.6e-8 at 64 steps, ratio ~16x from 32->64).
        // Dropping the second reflection degrades to O(h^3) (~2.5e-6 at 64 steps, ratio ~7.9x).
        assert!(
            max_r_err < 2.0e-7 && max_s_err < 2.0e-7,
            "3D helix RMF drift exceeded O(h^4) bound: max_r_err={max_r_err:.3e}, max_s_err={max_s_err:.3e}"
        );
        assert!(
            err_r_32 / max_r_err > 12.0,
            "expected O(h^4) convergence ratio (~16x), got {:.2}x (err_32={err_r_32:.3e}, err_64={max_r_err:.3e})",
            err_r_32 / max_r_err
        );

        // Also pin the full NURBS around_curve_plan endpoint against the closed-form RMF
        // at phi = 2*pi after 3 integer turns (so theta = 6*pi -> cos=1, sin=0 -> C(2pi) + R * r(2pi)).
        let (order, knots, cvs, rat) = helix_3d_nurbs(a, b, phi_max, 64);
        let radius = 1.25;
        let result = around_curve_plan(
            order,
            &knots,
            &cvs,
            rat,
            [1.0, 0.0, 0.0],
            radius,
            radius,
            3.0,
            false,
            false,
            0.001,
        )
        .expect("coil around 3D helix");
        let (r_end, _) = exact_rmf(phi_max);
        let expected_end = helix_pt(phi_max).add(r_end.scale(radius));
        let end_err = result.plan.poles.last().unwrap().distance(expected_end);
        assert!(
            end_err < 1.0e-4,
            "3D helix AroundCurve coil endpoint drifted from closed-form RMF: err={end_err:.3e}"
        );
    }

    #[test]
    fn around_curve_ffi_maybe_uninit_err_size_ok_and_overlap() {
        use std::mem::MaybeUninit;
        let (order, sknots, scvs, rat) = semicircle_nurbs(8.0);
        let cv_count = scvs.len() / 4;
        let radial = [0.0, 0.0, 1.0];

        // 1. Uninitialized outputs with tiny buffer -> ERR_SIZE, required capacities reported.
        let mut small_poles: [MaybeUninit<f64>; 3] = [MaybeUninit::uninit(); 3];
        let mut small_knots: [MaybeUninit<f64>; 3] = [MaybeUninit::uninit(); 3];
        let mut out_poles = MaybeUninit::<u64>::uninit();
        let mut out_knots = MaybeUninit::<u64>::uninit();
        let mut out_spans = MaybeUninit::<u64>::uninit();
        let mut out_dev = MaybeUninit::<f64>::uninit();
        let mut out_len = MaybeUninit::<f64>::uninit();
        let mut out_turns = MaybeUninit::<f64>::uninit();
        let mut out_reason = MaybeUninit::<u32>::uninit();
        let rc = unsafe {
            narwhal_pure_core_coil_around_curve_plan(
                order,
                sknots.as_ptr(),
                sknots.len(),
                scvs.as_ptr(),
                cv_count,
                u8::from(rat),
                radial.as_ptr(),
                1.0,
                2.0,
                2.0,
                0,
                0,
                0.01,
                small_poles.as_mut_ptr().cast::<f64>(),
                small_poles.len(),
                small_knots.as_mut_ptr().cast::<f64>(),
                small_knots.len(),
                out_poles.as_mut_ptr(),
                out_knots.as_mut_ptr(),
                out_spans.as_mut_ptr(),
                out_dev.as_mut_ptr(),
                out_len.as_mut_ptr(),
                out_turns.as_mut_ptr(),
                out_reason.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_SIZE);
        let (req_poles, req_knots) = unsafe {
            let np = out_poles.assume_init() as usize;
            let nk = out_knots.assume_init() as usize;
            let ns = out_spans.assume_init() as usize;
            assert!(np > 3 && nk > 3 && ns >= 4);
            assert_eq!(np, 3 * (3 * ns + 1));
            assert_eq!(nk, 3 * ns + 3);
            assert!((out_len.assume_init() - std::f64::consts::PI * 8.0).abs() < 1.0e-10);
            assert!((out_turns.assume_init() - 2.0).abs() < 1.0e-12);
            assert_eq!(out_reason.assume_init(), 0);
            (np, nk)
        };

        // 2. Uninitialized exact-sized buffers -> OK, all published values initialized & valid.
        let mut poles_buf: Vec<MaybeUninit<f64>> = vec![MaybeUninit::uninit(); req_poles];
        let mut knots_buf: Vec<MaybeUninit<f64>> = vec![MaybeUninit::uninit(); req_knots];
        let rc_ok = unsafe {
            narwhal_pure_core_coil_around_curve_plan(
                order,
                sknots.as_ptr(),
                sknots.len(),
                scvs.as_ptr(),
                cv_count,
                u8::from(rat),
                radial.as_ptr(),
                1.0,
                2.0,
                2.0,
                0,
                0,
                0.01,
                poles_buf.as_mut_ptr().cast::<f64>(),
                poles_buf.len(),
                knots_buf.as_mut_ptr().cast::<f64>(),
                knots_buf.len(),
                out_poles.as_mut_ptr(),
                out_knots.as_mut_ptr(),
                out_spans.as_mut_ptr(),
                out_dev.as_mut_ptr(),
                out_len.as_mut_ptr(),
                out_turns.as_mut_ptr(),
                out_reason.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, 0);
        unsafe {
            let np = out_poles.assume_init() as usize;
            let nk = out_knots.assume_init() as usize;
            let ns = out_spans.assume_init() as usize;
            let dev = out_dev.assume_init();
            assert_eq!(out_reason.assume_init(), 0);
            assert_eq!(np, req_poles);
            assert_eq!(nk, req_knots);
            assert_eq!(np, 3 * (3 * ns + 1));
            assert_eq!(nk, 3 * ns + 3);
            assert!(dev <= 0.01);
            let p0 = [
                poles_buf[0].assume_init(),
                poles_buf[1].assume_init(),
                poles_buf[2].assume_init(),
            ];
            assert!(V3(p0).distance(V3([8.0, 0.0, 1.0])) < 1.0e-11);
        }

        // 3. Input/output overlap -> ERR_NULL before any writes.
        let mut aliased = scvs.clone();
        let mut knots_ok = vec![0.0; req_knots];
        let mut np = 77_u64;
        let mut nk = 77_u64;
        let mut ns = 77_u64;
        let mut dev = 77.0_f64;
        let mut slen = 77.0_f64;
        let mut turns = 77.0_f64;
        let mut reason = 77_u32;
        let rc_overlap = unsafe {
            narwhal_pure_core_coil_around_curve_plan(
                order,
                sknots.as_ptr(),
                sknots.len(),
                aliased.as_ptr(),
                cv_count,
                u8::from(rat),
                radial.as_ptr(),
                1.0,
                2.0,
                2.0,
                0,
                0,
                0.01,
                aliased.as_mut_ptr(),
                aliased.len(),
                knots_ok.as_mut_ptr(),
                knots_ok.len(),
                &mut np,
                &mut nk,
                &mut ns,
                &mut dev,
                &mut slen,
                &mut turns,
                &mut reason,
            )
        };
        assert_eq!(rc_overlap, ERR_NULL);
        assert_eq!((np, nk, ns, reason), (77, 77, 77, 77));

        // 4. Overflowing spine_cv_count (usize::MAX) with MaybeUninit outputs -> ERR_NULL before any writes.
        let mut uninit_poles: [MaybeUninit<f64>; 4] = [MaybeUninit::uninit(); 4];
        let mut uninit_knots: [MaybeUninit<f64>; 4] = [MaybeUninit::uninit(); 4];
        let mut u_op = MaybeUninit::<u64>::uninit();
        let mut u_ok = MaybeUninit::<u64>::uninit();
        let mut u_os = MaybeUninit::<u64>::uninit();
        let mut u_od = MaybeUninit::<f64>::uninit();
        let mut u_ol = MaybeUninit::<f64>::uninit();
        let mut u_ot = MaybeUninit::<f64>::uninit();
        let mut u_or = MaybeUninit::<u32>::uninit();
        let rc_overflow = unsafe {
            narwhal_pure_core_coil_around_curve_plan(
                order,
                sknots.as_ptr(),
                sknots.len(),
                scvs.as_ptr(),
                usize::MAX,
                u8::from(rat),
                radial.as_ptr(),
                1.0,
                2.0,
                2.0,
                0,
                0,
                0.01,
                uninit_poles.as_mut_ptr().cast::<f64>(),
                uninit_poles.len(),
                uninit_knots.as_mut_ptr().cast::<f64>(),
                uninit_knots.len(),
                u_op.as_mut_ptr(),
                u_ok.as_mut_ptr(),
                u_os.as_mut_ptr(),
                u_od.as_mut_ptr(),
                u_ol.as_mut_ptr(),
                u_ot.as_mut_ptr(),
                u_or.as_mut_ptr(),
            )
        };
        assert_eq!(rc_overflow, ERR_NULL);
    }

    #[test]
    fn around_curve_refuses_degenerate_spine_and_invalid_inputs() {
        let (order, knots, cvs, rat) = line_nurbs(5.0);
        // Zero-length collapsed spine
        let (z_ord, z_knots, z_cvs, z_rat) = line_nurbs(0.0);
        assert_eq!(
            around_curve_plan(
                z_ord,
                &z_knots,
                &z_cvs,
                z_rat,
                [1.0, 0.0, 0.0],
                1.0,
                1.0,
                2.0,
                false,
                false,
                0.01
            )
            .err(),
            Some(AroundCurveReason::SpineDegenerate)
        );
        // Malformed NURBS (bad knot count)
        assert_eq!(
            around_curve_plan(
                order,
                &[0.0],
                &cvs,
                rat,
                [1.0, 0.0, 0.0],
                1.0,
                1.0,
                2.0,
                false,
                false,
                0.01
            )
            .err(),
            Some(AroundCurveReason::SpineDegenerate)
        );
        // Zero radius / negative turns / NaN
        assert_eq!(
            around_curve_plan(
                order,
                &knots,
                &cvs,
                rat,
                [1.0, 0.0, 0.0],
                0.0,
                1.0,
                2.0,
                false,
                false,
                0.01
            )
            .err(),
            Some(AroundCurveReason::Parameters)
        );
        assert_eq!(
            around_curve_plan(
                order,
                &knots,
                &cvs,
                rat,
                [1.0, 0.0, 0.0],
                1.0,
                1.0,
                -1.0,
                false,
                false,
                0.01
            )
            .err(),
            Some(AroundCurveReason::Parameters)
        );
        assert_eq!(
            around_curve_plan(
                order,
                &knots,
                &cvs,
                rat,
                [f64::NAN, 0.0, 0.0],
                1.0,
                1.0,
                2.0,
                false,
                false,
                0.01
            )
            .err(),
            Some(AroundCurveReason::Parameters)
        );
        // Radial parallel to start tangent -> FrameDegenerate
        assert_eq!(
            around_curve_plan(
                order,
                &knots,
                &cvs,
                rat,
                [0.0, 0.0, 1.0],
                1.0,
                1.0,
                2.0,
                false,
                false,
                0.01
            )
            .err(),
            Some(AroundCurveReason::FrameDegenerate)
        );
    }

    #[test]
    fn around_curve_detects_localized_nurbs_spine_bump() {
        // Multi-span cubic B-spline along +Z (0..100) with a sharp 0.5-unit lateral bump
        // concentrated near z = 1.5 (between coarse initial coil spans). Because the Rust
        // planner evaluates the exact NURBS spine at interior knots and samples, it must
        // refine well beyond the initial 6 spans (or refuse with Tolerance), never falsely pass.
        let n_cvs = 64usize;
        let order = 4usize;
        let degree = order - 1;
        let interior = n_cvs - order;
        let mut knots = Vec::with_capacity(n_cvs + order - 2);
        knots.extend(std::iter::repeat_n(0.0, degree));
        for i in 1..=interior {
            knots.push(i as f64 / (interior + 1) as f64);
        }
        knots.extend(std::iter::repeat_n(1.0, degree));
        let mut cvs = Vec::with_capacity(n_cvs * 4);
        for i in 0..n_cvs {
            let z = 100.0 * i as f64 / (n_cvs - 1) as f64;
            let x = if i == 2 { 0.8 } else { 0.0 };
            cvs.extend_from_slice(&[x, 0.0, z, 1.0]);
        }
        match around_curve_plan(
            order,
            &knots,
            &cvs,
            false,
            [1.0, 0.0, 0.0],
            1.0,
            1.0,
            1.0,
            false,
            false,
            0.01,
        ) {
            Ok(res) => {
                assert!(res.plan.max_deviation <= 0.01);
                assert!(
                    res.plan.spans > 16,
                    "expected refinement for localized NURBS bump, got {} spans",
                    res.plan.spans
                );
            }
            Err(AroundCurveReason::Tolerance) => {}
            Err(other) => panic!("unexpected error: {other:?}"),
        }
    }
    #[test]
    fn catenary_value_matches_closed_form_sag() {
        // catenary_value(a, half) = a * (cosh(half / a) - 1): the sag of the
        // symmetric catenary with parameter a over half-span `half`.
        //
        // Case 1 (exact via the double-angle identity cosh(2x) = 1 + 2 sinh^2(x)):
        // with a = 4 and half = 8 * asinh(0.5), half / a = 2 * asinh(0.5), and
        //   cosh(2 asinh(0.5)) = 1 + 2 * 0.5^2 = 1.5
        //   value = 4 * (1.5 - 1) = 4 * 0.5 = 2.
        let half = 8.0 * 0.5_f64.dasinh();
        assert!((catenary_value(4.0, half) - 2.0).abs() < 1e-12);

        // Case 2 (literal closed form): a = 2, half = 1 gives half / a = 0.5 and
        //   cosh(0.5) = (e^0.5 + e^-0.5) / 2
        //            = (1.6487212707001282 + 0.6065306597126334) / 2
        //            = 2.2552519304127616 / 2 = 1.1276259652063808
        //   value = 2 * (1.1276259652063808 - 1) = 2 * 0.1276259652063808
        //         = 0.2552519304127616
        assert!((catenary_value(2.0, 1.0) - 0.2552519304127616).abs() < 1e-12);

        // Case 3 (exact zero): half = 0 gives cosh(0) - 1 = 1 - 1 = 0, so the
        // value is exactly 0.0.
        assert_eq!(catenary_value(1.0, 0.0), 0.0);

        // Case 4 (overflow guard): half / a = 701 / 1 = 701 > 700, so the guard
        // returns +INFINITY instead of evaluating cosh(701).
        assert!(catenary_value(1.0, 701.0).is_infinite());
    }

    #[test]
    fn solve_symmetric_catenary_parameter_recovers_hand_computed_a() {
        // The solver inverts catenary_value: it finds a with
        //   a * (cosh(half / a) - 1) = sag
        // by bisection (the sag is strictly decreasing in a).
        //
        // Case 1: half = 2 * asinh(1), sag = 2.0 is satisfied exactly by a = 1,
        // because cosh(2 asinh(1)) = 1 + 2 sinh^2(asinh(1)) = 1 + 2 * 1 = 3, so
        //   value(1) = 1 * (3 - 1) = 2 = sag.
        let a =
            solve_symmetric_catenary_parameter(2.0 * 1.0_f64.dasinh(), 2.0).expect("solve case 1");
        assert!((a - 1.0).abs() < 1e-9, "a = {a}");

        // Case 2: half = 8 * asinh(0.5), sag = 2.0 is satisfied exactly by a = 4
        // (cosh(2 asinh(0.5)) = 1.5, value(4) = 4 * 0.5 = 2; see the test above).
        let a =
            solve_symmetric_catenary_parameter(8.0 * 0.5_f64.dasinh(), 2.0).expect("solve case 2");
        assert!((a - 4.0).abs() < 1e-9, "a = {a}");

        // Case 3 (guards): non-finite inputs, half <= 0 and sag <= 0 are refused
        // with None: 0.0 <= 0.0, -1.0 <= 0.0, NaN and +INFINITY fail is_finite.
        assert_eq!(solve_symmetric_catenary_parameter(0.0, 2.0), None);
        assert_eq!(solve_symmetric_catenary_parameter(1.0, 0.0), None);
        assert_eq!(solve_symmetric_catenary_parameter(1.0, -1.0), None);
        assert_eq!(solve_symmetric_catenary_parameter(f64::NAN, 2.0), None);
        assert_eq!(solve_symmetric_catenary_parameter(1.0, f64::INFINITY), None);
    }
}
