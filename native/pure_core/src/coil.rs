//! Adaptive cubic NURBS planning for axis-based Helix and Spiral curves.

use std::f64::consts::TAU;

const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_SIZE: i32 = -3;
const ERR_TOLERANCE: i32 = -4;
const MAX_TURNS: f64 = 1_000.0;
const MAX_SPANS_PER_TURN: usize = 96;
const MAX_SPINE_SAMPLES: usize = 16_384;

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
        let (sin, cos) = theta.sin_cos();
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
        control[0].0[i] * s.powf(3.0)
            + control[1].0[i] * 3.0 * s * s * t
            + control[2].0[i] * 3.0 * s * t * t
            + control[3].0[i] * t.powf(3.0)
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
                control[0].0[i] * s.powf(3.0)
                    + control[1].0[i] * 3.0 * s * s * t
                    + control[2].0[i] * 3.0 * s * t * t
                    + control[3].0[i] * t.powf(3.0)
            }));
            let expected = coil.point_derivative(theta0 + h * t).0;
            maximum = maximum.max(coil_norm(actual.sub(expected)));
        }
    }
    (poles, maximum)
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

fn catenary_value(a: f64, half: f64) -> f64 {
    let z = half / a;
    if z > 700.0 {
        f64::INFINITY
    } else {
        a * (z.cosh() - 1.0)
    }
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
    if length <= 1.0e-12 || vertical.abs() > tolerance {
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
    if through_x.abs() > tolerance || off_plane > tolerance || sag <= tolerance {
        return Err(CatenaryReason::Through);
    }
    let half = length * 0.5;
    let mut low = half / 700.0;
    let mut high = half.max(sag);
    while catenary_value(high, half) > sag {
        high *= 2.0;
        if !high.is_finite() {
            return Err(CatenaryReason::Arithmetic);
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
        return Err(CatenaryReason::Arithmetic);
    }
    let resolved_sag = catenary_value(a, half);
    // A fixed bisection budget must not report success after huge finite inputs
    // lose the requested sag to cancellation or an unresolved bracket.
    if !resolved_sag.is_finite() {
        return Err(CatenaryReason::Arithmetic);
    }
    if (resolved_sag - sag).abs() > tolerance {
        return Err(CatenaryReason::Tolerance);
    }
    let analytic = |x: f64| {
        let point = middle
            .add(horizontal.scale(x))
            .add(gravity.scale(a * ((half / a).cosh() - (x / a).cosh())));
        let derivative = horizontal.sub(gravity.scale((x / a).sinh()));
        (point, derivative)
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

struct AroundCurveCoil {
    points: Vec<V3>,
    tangents: Vec<V3>,
    frames_r: Vec<V3>,
    frames_s: Vec<V3>,
    spine_length: f64,
    radius0: f64,
    radius1: f64,
    theta_total: f64,
}

impl AroundCurveCoil {
    fn hermite_second_deriv(&self, seg: usize, tau: f64) -> V3 {
        let n_seg = (self.points.len() - 1) as f64;
        let ds = self.spine_length / n_seg;
        let p0 = self.points[seg];
        let p1 = self.points[seg + 1];
        let m0 = self.tangents[seg].scale(ds);
        let m1 = self.tangents[seg + 1].scale(ds);
        let h00_dd = 12.0 * tau - 6.0;
        let h10_dd = 6.0 * tau - 4.0;
        let h01_dd = -12.0 * tau + 6.0;
        let h11_dd = 6.0 * tau - 2.0;
        let p_tt = p0
            .scale(h00_dd)
            .add(m0.scale(h10_dd))
            .add(p1.scale(h01_dd))
            .add(m1.scale(h11_dd));
        p_tt.scale(n_seg * n_seg)
    }

    fn point_derivative(&self, u: f64) -> Result<(V3, V3), AroundCurveReason> {
        let n_seg_usize = self.points.len() - 1;
        let n_seg = n_seg_usize as f64;
        let ds = self.spine_length / n_seg;
        let scaled = (u * n_seg).clamp(0.0, n_seg);
        let seg = (scaled.floor() as usize).min(n_seg_usize - 1);
        let tau = (scaled - seg as f64).clamp(0.0, 1.0);

        let p0 = self.points[seg];
        let p1 = self.points[seg + 1];
        let t0 = self.tangents[seg];
        let t1 = self.tangents[seg + 1];
        let m0 = t0.scale(ds);
        let m1 = t1.scale(ds);

        let tau2 = tau * tau;
        let tau3 = tau2 * tau;
        let h00 = 2.0 * tau3 - 3.0 * tau2 + 1.0;
        let h10 = tau3 - 2.0 * tau2 + tau;
        let h01 = -2.0 * tau3 + 3.0 * tau2;
        let h11 = tau3 - tau2;
        let spine_p = p0
            .scale(h00)
            .add(m0.scale(h10))
            .add(p1.scale(h01))
            .add(m1.scale(h11));

        let h00_d = 6.0 * tau2 - 6.0 * tau;
        let h10_d = 3.0 * tau2 - 4.0 * tau + 1.0;
        let h01_d = -6.0 * tau2 + 6.0 * tau;
        let h11_d = 3.0 * tau2 - 2.0 * tau;
        let spine_dp = p0
            .scale(h00_d)
            .add(m0.scale(h10_d))
            .add(p1.scale(h01_d))
            .add(m1.scale(h11_d))
            .scale(n_seg);

        let speed = spine_dp.norm();
        if !speed.is_finite() || speed <= 1.0e-12 {
            return Err(AroundCurveReason::SpineDegenerate);
        }
        let tangent = if tau == 0.0 {
            t0
        } else if tau == 1.0 {
            t1
        } else {
            spine_dp.scale(1.0 / speed)
        };

        let spine_ddp = if tau == 0.0 && seg > 0 {
            self.hermite_second_deriv(seg - 1, 1.0)
                .add(self.hermite_second_deriv(seg, 0.0))
                .scale(0.5)
        } else {
            self.hermite_second_deriv(seg, tau)
        };
        let t_prime = spine_ddp
            .sub(tangent.scale(spine_ddp.dot(tangent)))
            .scale(1.0 / speed);

        let (r, s) = if tau == 0.0 {
            (self.frames_r[seg], self.frames_s[seg])
        } else if tau == 1.0 {
            (self.frames_r[seg + 1], self.frames_s[seg + 1])
        } else {
            transport_frame(p0, t0, self.frames_r[seg], spine_p, tangent)
                .ok_or(AroundCurveReason::FrameDegenerate)?
        };

        let theta = self.theta_total * u;
        let (sin_t, cos_t) = theta.sin_cos();
        let radius = self.radius0 + (self.radius1 - self.radius0) * u;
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

#[allow(clippy::too_many_arguments)]
fn around_curve_plan(
    spine_points: &[f64],
    spine_tangents: &[f64],
    sample_count: usize,
    spine_length: f64,
    radial: [f64; 3],
    radius0: f64,
    radius1: f64,
    turns: f64,
    reverse: bool,
    tolerance: f64,
) -> Result<Plan, AroundCurveReason> {
    if !(2..=MAX_SPINE_SAMPLES).contains(&sample_count)
        || spine_points.len() != sample_count * 3
        || spine_tangents.len() != sample_count * 3
    {
        return Err(AroundCurveReason::Parameters);
    }
    if spine_points
        .iter()
        .chain(spine_tangents.iter())
        .chain(radial.iter())
        .any(|value| !value.is_finite())
        || !spine_length.is_finite()
        || !radius0.is_finite()
        || !radius1.is_finite()
        || !turns.is_finite()
        || !tolerance.is_finite()
        || radius0 <= 0.0
        || radius1 <= 0.0
        || turns <= 0.0
        || turns > MAX_TURNS
        || tolerance <= 0.0
    {
        return Err(AroundCurveReason::Parameters);
    }
    if spine_length <= 1.0e-12 {
        return Err(AroundCurveReason::SpineDegenerate);
    }

    let mut points = Vec::with_capacity(sample_count);
    let mut tangents = Vec::with_capacity(sample_count);
    for i in 0..sample_count {
        let p = V3([
            spine_points[3 * i],
            spine_points[3 * i + 1],
            spine_points[3 * i + 2],
        ]);
        let t_raw = V3([
            spine_tangents[3 * i],
            spine_tangents[3 * i + 1],
            spine_tangents[3 * i + 2],
        ]);
        let t = t_raw.unit().ok_or(AroundCurveReason::SpineDegenerate)?;
        points.push(p);
        tangents.push(t);
    }

    let mut chord_sum = 0.0_f64;
    for i in 0..sample_count - 1 {
        let d = points[i].distance(points[i + 1]);
        if !d.is_finite() {
            return Err(AroundCurveReason::Arithmetic);
        }
        chord_sum += d;
    }
    if !chord_sum.is_finite() || chord_sum <= 1.0e-12 {
        return Err(AroundCurveReason::SpineDegenerate);
    }

    let t0 = tangents[0];
    let radial_v = V3(radial);
    let r0 = radial_v
        .sub(t0.scale(radial_v.dot(t0)))
        .unit()
        .ok_or(AroundCurveReason::FrameDegenerate)?;
    let s0 = t0
        .cross(r0)
        .unit()
        .ok_or(AroundCurveReason::FrameDegenerate)?;

    let mut frames_r = Vec::with_capacity(sample_count);
    let mut frames_s = Vec::with_capacity(sample_count);
    frames_r.push(r0);
    frames_s.push(s0);
    for i in 0..sample_count - 1 {
        let (r_next, s_next) = transport_frame(
            points[i],
            tangents[i],
            frames_r[i],
            points[i + 1],
            tangents[i + 1],
        )
        .ok_or(AroundCurveReason::FrameDegenerate)?;
        frames_r.push(r_next);
        frames_s.push(s_next);
    }

    let theta_total = if reverse { -TAU * turns } else { TAU * turns };
    let coil = AroundCurveCoil {
        points,
        tangents,
        frames_r,
        frames_s,
        spine_length,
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
                let expected = coil.point_derivative(u0 + h * t)?.0;
                let err = actual.distance(expected);
                if !err.is_finite() {
                    return Err(AroundCurveReason::Arithmetic);
                }
                max_deviation = max_deviation.max(err);
            }
            // Also check every input spine station strictly inside (u0, u1) so a
            // localized spine excursion between the 15 fixed samples cannot pass
            // the tolerance check undetected.
            let n_seg = (sample_count - 1) as f64;
            let k_lo = (u0 * n_seg).floor() as usize + 1;
            let k_hi = ((u1 * n_seg).ceil() as usize)
                .saturating_sub(1)
                .min(sample_count - 1);
            for k in k_lo..=k_hi {
                let uk = k as f64 / n_seg;
                if uk > u0 && uk < u1 {
                    let t = (uk - u0) / h;
                    let actual = bezier_point(control, t);
                    let expected = coil.point_derivative(uk)?.0;
                    let err = actual.distance(expected);
                    if !err.is_finite() {
                        return Err(AroundCurveReason::Arithmetic);
                    }
                    max_deviation = max_deviation.max(err);
                }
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
            return Ok(Plan {
                poles,
                knots,
                max_deviation,
                spans,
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
/// wound around a sampled spine curve.
///
/// Output buffers may be uninitialized (`MaybeUninit`); this function never
/// forms `&mut [T]` over uninitialized caller memory and validates all pointer
/// spans and byte-range overlaps before any reads or writes. Pointer/overlap
/// rejections (`ERR_NULL`) leave all caller buffers untouched; capacity
/// (`ERR_SIZE`) and domain (`ERR_INPUT` / `ERR_TOLERANCE`) failures initialize
/// all scalar outputs (`0` / `0.0` / reason).
///
/// # Safety
///
/// Input spans must be readable and output spans writable for their declared
/// capacities, and no output span may overlap any input span or other output
/// span.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_coil_around_curve_plan(
    spine_points: *const f64,
    spine_tangents: *const f64,
    sample_count: usize,
    spine_length: f64,
    radial: *const f64,
    radius0: f64,
    radius1: f64,
    turns: f64,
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
    out_reason: *mut u32,
) -> i32 {
    // 1. Validate all scalar output pointers before any dereference.
    if !crate::raw_span_is_valid(out_poles.cast_const(), 1)
        || !crate::raw_span_is_valid(out_knots.cast_const(), 1)
        || !crate::raw_span_is_valid(out_spans.cast_const(), 1)
        || !crate::raw_span_is_valid(out_deviation.cast_const(), 1)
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
    let Some(spine_values) = sample_count.checked_mul(3) else {
        return ERR_INPUT;
    };
    if !crate::raw_span_is_valid(spine_points, spine_values)
        || !crate::raw_span_is_valid(spine_tangents, spine_values)
        || !crate::raw_span_is_valid(radial, 3)
    {
        return ERR_NULL;
    }

    // 4. Reject any input/output or output/output byte-range overlap BEFORE reads/writes.
    let (Some(r_pts), Some(r_tans), Some(r_rad)) = (
        byte_range(spine_points, spine_values),
        byte_range(spine_tangents, spine_values),
        byte_range(radial, 3),
    ) else {
        return ERR_NULL;
    };
    let (Some(r_poles), Some(r_knots), Some(r_op), Some(r_ok), Some(r_os), Some(r_od), Some(r_or)) = (
        byte_range(poles.cast_const(), pole_capacity),
        byte_range(knots.cast_const(), knot_capacity),
        byte_range(out_poles.cast_const(), 1),
        byte_range(out_knots.cast_const(), 1),
        byte_range(out_spans.cast_const(), 1),
        byte_range(out_deviation.cast_const(), 1),
        byte_range(out_reason.cast_const(), 1),
    ) else {
        return ERR_NULL;
    };
    let inputs = [r_pts, r_tans, r_rad];
    let outputs = [r_poles, r_knots, r_op, r_ok, r_os, r_od, r_or];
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
        std::ptr::write(out_reason, 0);
    }

    if reverse > 1 || !(2..=MAX_SPINE_SAMPLES).contains(&sample_count) {
        unsafe { std::ptr::write(out_reason, AroundCurveReason::Parameters as u32) };
        return ERR_INPUT;
    }

    let Some(pts_slice) = (unsafe { crate::checked_slice(spine_points, spine_values) }) else {
        return ERR_NULL;
    };
    let Some(tans_slice) = (unsafe { crate::checked_slice(spine_tangents, spine_values) }) else {
        return ERR_NULL;
    };
    let Some(rad_slice) = (unsafe { crate::checked_slice(radial, 3) }) else {
        return ERR_NULL;
    };
    let radial_arr = [rad_slice[0], rad_slice[1], rad_slice[2]];

    let plan = match around_curve_plan(
        pts_slice,
        tans_slice,
        sample_count,
        spine_length,
        radial_arr,
        radius0,
        radius1,
        turns,
        reverse != 0,
        tolerance,
    ) {
        Ok(value) => value,
        Err(reason) => {
            unsafe { std::ptr::write(out_reason, reason as u32) };
            return reason.status();
        }
    };

    let Some(pole_values) = plan.poles.len().checked_mul(3) else {
        return ERR_SIZE;
    };
    if pole_values > pole_capacity || plan.knots.len() > knot_capacity {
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

    fn line_spine(n: usize, length: f64) -> (Vec<f64>, Vec<f64>) {
        let mut pts = Vec::with_capacity(n * 3);
        let mut tans = Vec::with_capacity(n * 3);
        for i in 0..n {
            let u = i as f64 / (n - 1) as f64;
            pts.extend_from_slice(&[0.0, 0.0, length * u]);
            tans.extend_from_slice(&[0.0, 0.0, 1.0]);
        }
        (pts, tans)
    }

    fn circle_arc_spine(n: usize, major_r: f64, sweep: f64) -> (Vec<f64>, Vec<f64>, f64) {
        let mut pts = Vec::with_capacity(n * 3);
        let mut tans = Vec::with_capacity(n * 3);
        for i in 0..n {
            let a = sweep * i as f64 / (n - 1) as f64;
            let (s, c) = a.sin_cos();
            pts.extend_from_slice(&[major_r * c, major_r * s, 0.0]);
            tans.extend_from_slice(&[-s, c, 0.0]);
        }
        (pts, tans, major_r * sweep)
    }

    #[test]
    fn around_curve_straight_line_matches_axis_helix_and_spiral() {
        let (pts, tans) = line_spine(33, 10.0);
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
            &pts,
            &tans,
            33,
            10.0,
            [1.0, 0.0, 0.0],
            2.0,
            2.0,
            3.0,
            false,
            0.001,
        )
        .expect("around line helix");
        assert_eq!(around.poles.len(), 3 * around.spans + 1);
        assert_eq!(around.knots.len(), around.poles.len() + 2);
        assert!(around.max_deviation <= 0.001);
        assert!(around.poles[0].distance(straight.poles[0]) < 1.0e-12);
        assert!(
            around
                .poles
                .last()
                .unwrap()
                .distance(*straight.poles.last().unwrap())
                < 1.0e-10
        );

        // Variable-radius spiral + ReverseTwist
        let fwd = around_curve_plan(
            &pts,
            &tans,
            33,
            10.0,
            [1.0, 0.0, 0.0],
            1.0,
            3.0,
            2.0,
            false,
            0.001,
        )
        .expect("around spiral fwd");
        let rev = around_curve_plan(
            &pts,
            &tans,
            33,
            10.0,
            [1.0, 0.0, 0.0],
            1.0,
            3.0,
            2.0,
            true,
            0.001,
        )
        .expect("around spiral rev");
        assert!(fwd.poles[0].distance(V3([1.0, 0.0, 0.0])) < 1.0e-12);
        assert!(fwd.poles.last().unwrap().distance(V3([3.0, 0.0, 10.0])) < 1.0e-10);
        assert!(fwd.poles[1].0[1] > 0.0);
        assert!(rev.poles[1].0[1] < 0.0);
    }

    #[test]
    fn around_curve_circular_spine_has_zero_spurious_twist_and_exact_radius() {
        // OURS: Rotation-minimizing frame around a planar circle keeps the initial
        // out-of-plane radial vector (+Z) parallel to +Z throughout the full loop.
        let major_r = 10.0;
        let minor_r = 1.5;
        let (pts, tans, length) = circle_arc_spine(129, major_r, TAU);
        let result = around_curve_plan(
            &pts,
            &tans,
            129,
            length,
            [0.0, 0.0, 1.0],
            minor_r,
            minor_r,
            6.0,
            false,
            0.001,
        )
        .expect("torus coil");
        assert!(result.max_deviation <= 0.001);
        // Start and end must both sit at (major_r, 0, +minor_r) after integer turns.
        assert!(result.poles[0].distance(V3([major_r, 0.0, minor_r])) < 1.0e-11);
        assert!(
            result
                .poles
                .last()
                .unwrap()
                .distance(V3([major_r, 0.0, minor_r]))
                < 1.0e-6
        );
        // Every span endpoint sits at exact minor_r from the circular spine.
        for s in 0..=result.spans {
            let p = result.poles[3 * s];
            let rho = (p.0[0] * p.0[0] + p.0[1] * p.0[1]).sqrt();
            let dist_to_circle = ((rho - major_r).powi(2) + p.0[2].powi(2)).sqrt();
            assert!(
                (dist_to_circle - minor_r).abs() < 1.0e-4,
                "span {s}: dist_to_circle={dist_to_circle} != {minor_r}"
            );
        }

        // In-plane radial (+X) around a semicircle: RMF transports +X to -X at pi,
        // so after integer turns the endpoint sits at (-major_r - minor_r, 0, 0).
        let (semi_pts, semi_tans, semi_len) = circle_arc_spine(65, major_r, std::f64::consts::PI);
        let in_plane = around_curve_plan(
            &semi_pts,
            &semi_tans,
            65,
            semi_len,
            [1.0, 0.0, 0.0],
            minor_r,
            minor_r,
            3.0,
            false,
            0.001,
        )
        .expect("in-plane semicircle coil");
        assert!(in_plane.poles[0].distance(V3([major_r + minor_r, 0.0, 0.0])) < 1.0e-11);
        assert!(
            in_plane
                .poles
                .last()
                .unwrap()
                .distance(V3([-major_r - minor_r, 0.0, 0.0]))
                < 1.0e-6
        );
    }

    #[test]
    fn around_curve_ffi_maybe_uninit_err_size_ok_and_overlap() {
        use std::mem::MaybeUninit;
        let (pts, tans, length) = circle_arc_spine(65, 8.0, std::f64::consts::PI);
        let radial = [0.0, 0.0, 1.0];

        // 1. Uninitialized outputs with tiny buffer -> ERR_SIZE, scalar counts zeroed.
        let mut small_poles: [MaybeUninit<f64>; 3] = [MaybeUninit::uninit(); 3];
        let mut small_knots: [MaybeUninit<f64>; 3] = [MaybeUninit::uninit(); 3];
        let mut out_poles = MaybeUninit::<u64>::uninit();
        let mut out_knots = MaybeUninit::<u64>::uninit();
        let mut out_spans = MaybeUninit::<u64>::uninit();
        let mut out_dev = MaybeUninit::<f64>::uninit();
        let mut out_reason = MaybeUninit::<u32>::uninit();
        let rc = unsafe {
            narwhal_pure_core_coil_around_curve_plan(
                pts.as_ptr(),
                tans.as_ptr(),
                65,
                length,
                radial.as_ptr(),
                1.0,
                2.0,
                2.0,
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
                out_reason.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_SIZE);
        unsafe {
            assert_eq!(out_poles.assume_init(), 0);
            assert_eq!(out_knots.assume_init(), 0);
            assert_eq!(out_spans.assume_init(), 0);
            assert_eq!(out_dev.assume_init(), 0.0);
            assert_eq!(out_reason.assume_init(), 0);
        }

        // 2. Uninitialized full buffers -> OK, all published values initialized & valid.
        let mut poles_buf: Vec<MaybeUninit<f64>> = vec![MaybeUninit::uninit(); 3 * (3 * 256 + 1)];
        let mut knots_buf: Vec<MaybeUninit<f64>> = vec![MaybeUninit::uninit(); 3 * 256 + 3];
        let rc_ok = unsafe {
            narwhal_pure_core_coil_around_curve_plan(
                pts.as_ptr(),
                tans.as_ptr(),
                65,
                length,
                radial.as_ptr(),
                1.0,
                2.0,
                2.0,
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
        let mut aliased = pts.clone();
        let mut knots_ok = vec![0.0; 3 * 256 + 3];
        let mut np = 77_u64;
        let mut nk = 77_u64;
        let mut ns = 77_u64;
        let mut dev = 77.0_f64;
        let mut reason = 77_u32;
        let rc_overlap = unsafe {
            narwhal_pure_core_coil_around_curve_plan(
                aliased.as_ptr(),
                tans.as_ptr(),
                65,
                length,
                radial.as_ptr(),
                1.0,
                2.0,
                2.0,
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
                &mut reason,
            )
        };
        assert_eq!(rc_overlap, ERR_NULL);
        assert_eq!((np, nk, ns, reason), (77, 77, 77, 77));
    }

    #[test]
    fn around_curve_refuses_degenerate_spine_and_invalid_inputs() {
        let (pts, tans) = line_spine(17, 5.0);
        // Zero-length spine
        assert_eq!(
            around_curve_plan(
                &pts,
                &tans,
                17,
                0.0,
                [1.0, 0.0, 0.0],
                1.0,
                1.0,
                2.0,
                false,
                0.01
            )
            .err(),
            Some(AroundCurveReason::SpineDegenerate)
        );
        // Collapsed spine points despite positive spine_length
        let collapsed = vec![0.0; 17 * 3];
        assert_eq!(
            around_curve_plan(
                &collapsed,
                &tans,
                17,
                5.0,
                [1.0, 0.0, 0.0],
                1.0,
                1.0,
                2.0,
                false,
                0.01
            )
            .err(),
            Some(AroundCurveReason::SpineDegenerate)
        );
        // Zero radius / negative turns / NaN
        assert_eq!(
            around_curve_plan(
                &pts,
                &tans,
                17,
                5.0,
                [1.0, 0.0, 0.0],
                0.0,
                1.0,
                2.0,
                false,
                0.01
            )
            .err(),
            Some(AroundCurveReason::Parameters)
        );
        assert_eq!(
            around_curve_plan(
                &pts,
                &tans,
                17,
                5.0,
                [1.0, 0.0, 0.0],
                1.0,
                1.0,
                -1.0,
                false,
                0.01
            )
            .err(),
            Some(AroundCurveReason::Parameters)
        );
        assert_eq!(
            around_curve_plan(
                &pts,
                &tans,
                17,
                5.0,
                [f64::NAN, 0.0, 0.0],
                1.0,
                1.0,
                2.0,
                false,
                0.01
            )
            .err(),
            Some(AroundCurveReason::Parameters)
        );
        // Radial parallel to start tangent -> FrameDegenerate
        assert_eq!(
            around_curve_plan(
                &pts,
                &tans,
                17,
                5.0,
                [0.0, 0.0, 1.0],
                1.0,
                1.0,
                2.0,
                false,
                0.01
            )
            .err(),
            Some(AroundCurveReason::FrameDegenerate)
        );
    }

    #[test]
    fn around_curve_detects_localized_spine_station_excursion() {
        // 1025 stations along +Z with a 0.2-unit smooth lateral bump centered at station 5
        // (between the coarse 4-span 1/16 interior samples). The planner must detect it
        // and either refine to <= 0.01 or refuse with Tolerance, never falsely pass.
        let n = 1025usize;
        let len = 100.0;
        let mut pts = Vec::with_capacity(n * 3);
        let mut tans = Vec::with_capacity(n * 3);
        for i in 0..n {
            let z = len * i as f64 / (n - 1) as f64;
            let bump = if i > 0 && i < 10 {
                let s = i as f64 / 10.0;
                0.2 * (std::f64::consts::PI * s).sin().powi(2)
            } else {
                0.0
            };
            let dbump_dz = if i > 0 && i < 10 {
                let s = i as f64 / 10.0;
                let ds_dz = (n - 1) as f64 / (10.0 * len);
                0.2 * 2.0
                    * (std::f64::consts::PI * s).sin()
                    * (std::f64::consts::PI * s).cos()
                    * std::f64::consts::PI
                    * ds_dz
            } else {
                0.0
            };
            pts.extend_from_slice(&[bump, 0.0, z]);
            let t = V3([dbump_dz, 0.0, 1.0]).unit().unwrap();
            tans.extend_from_slice(&t.0);
        }
        match around_curve_plan(
            &pts,
            &tans,
            n,
            len,
            [1.0, 0.0, 0.0],
            1.0,
            1.0,
            1.0,
            false,
            0.01,
        ) {
            Ok(plan) => {
                assert!(plan.max_deviation <= 0.01);
                // Must have refined well beyond the initial 6 spans to capture the station-5 bump.
                assert!(
                    plan.spans > 16,
                    "expected refinement for station-5 bump, got {} spans",
                    plan.spans
                );
            }
            Err(AroundCurveReason::Tolerance) => {}
            Err(other) => panic!("unexpected error: {other:?}"),
        }
    }
}
