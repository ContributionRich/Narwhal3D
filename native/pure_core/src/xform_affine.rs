//! Affine matrices for the non-uniform scale (ScaleNU), Shear and array-along-curve
//! (ArrayCrv) commands. Row-major 4x4, applied to column points (`p' = M p`).
//!
//! Every matrix here is affine, so the host applies it exactly: NURBS control points are
//! mapped (weights unchanged) and solids go through the exact kernel transform.
//!
//! OURS: the frame conventions (documented per function) and the refusals.
use crate::nearest::Nurbs;
use narwhal_detmath::DetMath;

pub type P3 = [f64; 3];
pub type M4 = [f64; 16];

pub const IDENTITY: M4 = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn scale(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit(a: P3) -> Option<P3> {
    let l = dot(a, a).sqrt();
    (l > 1e-12 && l.is_finite()).then(|| scale(a, 1.0 / l))
}

/// `M p` for a point.
pub fn apply(m: &M4, p: P3) -> P3 {
    [0, 1, 2].map(|r| m[4 * r] * p[0] + m[4 * r + 1] * p[1] + m[4 * r + 2] * p[2] + m[4 * r + 3])
}

/// The affine map with linear part `a` (row-major 3x3) that keeps `origin` fixed.
fn about(origin: P3, a: [[f64; 3]; 3]) -> M4 {
    let mut m = IDENTITY;
    for r in 0..3 {
        for c in 0..3 {
            m[4 * r + c] = a[r][c];
        }
        m[4 * r + 3] = origin[r] - dot(a[r], origin);
    }
    m
}

/// The determinant of the linear part.
pub fn determinant(m: &M4) -> f64 {
    let a = |r: usize, c: usize| m[4 * r + c];
    a(0, 0) * (a(1, 1) * a(2, 2) - a(1, 2) * a(2, 1))
        - a(0, 1) * (a(1, 0) * a(2, 2) - a(1, 2) * a(2, 0))
        + a(0, 2) * (a(1, 0) * a(2, 1) - a(1, 1) * a(2, 0))
}

/// Non-uniform scale by `factors` along the orthonormal `axes` (x, y, z) about `origin`:
/// `T(o) F diag(s) F^T T(-o)`. `None` for axes that are not orthonormal or a factor that
/// is not finite.
pub fn scale_nu(origin: P3, axes: [P3; 3], factors: P3) -> Option<M4> {
    for (i, a) in axes.iter().enumerate() {
        for (j, b) in axes.iter().enumerate() {
            let want = if i == j { 1.0 } else { 0.0 };
            if (dot(*a, *b) - want).abs() > 1e-9 {
                return None;
            }
        }
    }
    if !factors.iter().chain(origin.iter()).all(|v| v.is_finite()) {
        return None;
    }
    let mut a = [[0.0; 3]; 3];
    for (r, row) in a.iter_mut().enumerate() {
        for (c, v) in row.iter_mut().enumerate() {
            *v = (0..3).map(|k| factors[k] * axes[k][r] * axes[k][c]).sum();
        }
    }
    Some(about(origin, a))
}

/// Why a shear was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShearError {
    /// The reference point is the origin (or lies along the plane normal from it).
    NoDirection,
    /// The angle is not finite or its size is 90 degrees or more.
    Angle,
}

/// The in-plane shear about `origin`: `u` is the reference direction (`reference - origin`
/// projected into the plane with unit `normal`), `v = normal x u`, and every point moves
/// along `v` by `tan(angle) * ((p - origin) . u)`. Lines along `v` keep their length; the
/// determinant is 1, so volume is preserved. OURS: `angle` (radians) is positive toward
/// `v`; `|angle| >= 90` degrees is refused.
pub fn shear(origin: P3, reference: P3, normal: P3, angle: f64) -> Result<M4, ShearError> {
    if !angle.is_finite() || angle.abs() >= std::f64::consts::FRAC_PI_2 - 1e-12 {
        return Err(ShearError::Angle);
    }
    let n = unit(normal).ok_or(ShearError::NoDirection)?;
    let d = sub(reference, origin);
    let u = unit(sub(d, scale(n, dot(d, n)))).ok_or(ShearError::NoDirection)?;
    let v = cross(n, u);
    let k = angle.dtan();
    let mut a = [[0.0; 3]; 3];
    for (r, row) in a.iter_mut().enumerate() {
        for (c, x) in row.iter_mut().enumerate() {
            *x = if r == c { 1.0 } else { 0.0 } + k * v[r] * u[c];
        }
    }
    Ok(about(origin, a))
}

/// The angle (radians) of `pick` about `origin`, measured from the reference direction
/// `u` toward `v = normal x u` in the plane: the angle the third Shear pick gives.
pub fn shear_angle_of_pick(origin: P3, reference: P3, normal: P3, pick: P3) -> Option<f64> {
    let n = unit(normal)?;
    let d = sub(reference, origin);
    let u = unit(sub(d, scale(n, dot(d, n))))?;
    let v = cross(n, u);
    let q = sub(pick, origin);
    let (x, y) = (dot(q, u), dot(q, v));
    (x.dhypot(y) > 1e-12).then(|| y.datan2(x))
}

/// `Rigid=Yes`: the translation that carries `centre` to where `m` maps it, so the object
/// moves with the transform without deforming.
pub fn rigid_part(m: &M4, centre: P3) -> M4 {
    let d = sub(apply(m, centre), centre);
    let mut t = IDENTITY;
    t[3] = d[0];
    t[7] = d[1];
    t[11] = d[2];
    t
}

/// The sine and cosine of an angle in degrees; a quarter turn is exact.
fn sin_cos_degrees(angle: f64) -> (f64, f64) {
    let a = angle.rem_euclid(360.0);
    match a {
        0.0 => (0.0, 1.0),
        90.0 => (1.0, 0.0),
        180.0 => (0.0, -1.0),
        270.0 => (-1.0, 0.0),
        _ => (a.to_radians().dsin(), a.to_radians().dcos()),
    }
}

/// BoxEdit: the affine map that takes a box with its centre at `from` to one with its
/// centre at `to`. `frame` is the origin and the orthonormal axes both are given in: the box
/// is scaled by `factors` along the axes, then turned by `degrees` about x, y and z in that
/// order, about its centre. `None` for a value that is not finite, a factor that is not
/// positive or axes that are not orthonormal.
pub fn box_edit(frame: &[P3; 4], from: P3, factors: P3, degrees: P3, to: P3) -> Option<M4> {
    let [origin, x, y, z] = *frame;
    let axes = [x, y, z];
    if !factors.iter().all(|f| *f > 0.0)
        || !from
            .iter()
            .chain(&to)
            .chain(&degrees)
            .all(|v| v.is_finite())
    {
        return None;
    }
    let world = |p: P3| [0, 1, 2].map(|r| origin[r] + p[0] * x[r] + p[1] * y[r] + p[2] * z[r]);
    // Checks the axes, too. What the turns move are the columns.
    let scaled = scale_nu([0.0; 3], axes, factors)?;
    let mut columns = [0, 1, 2].map(|k| [scaled[k], scaled[4 + k], scaled[8 + k]]);
    for (axis, angle) in axes.iter().zip(degrees) {
        let (s, c) = sin_cos_degrees(angle);
        if (s, c) == (0.0, 1.0) {
            continue;
        }
        columns = columns.map(|v| {
            let (w, along) = (cross(*axis, v), dot(*axis, v) * (1.0 - c));
            [0, 1, 2].map(|r| v[r] * c + w[r] * s + axis[r] * along)
        });
    }
    let a = [0, 1, 2].map(|r| columns.map(|v| v[r]));
    let (p, q) = (world(from), world(to));
    let mut m = about(p, a);
    for r in 0..3 {
        m[4 * r + 3] += q[r] - p[r];
    }
    m.iter().all(|v| v.is_finite()).then_some(m)
}

/// ScalePositions: how far each of `centres` moves when the distances to `base` are scaled
/// by `factor`. Only translations, so nothing that moves by them changes size or turns.
/// `None` unless the factor is positive and every value is finite.
pub fn scale_positions(base: P3, factor: f64, centres: &[P3]) -> Option<Vec<P3>> {
    if !(factor.is_finite() && factor > 0.0) {
        return None;
    }
    let moves: Vec<P3> = centres
        .iter()
        .map(|c| scale(sub(*c, base), factor - 1.0))
        .collect();
    moves
        .iter()
        .flatten()
        .all(|v| v.is_finite())
        .then_some(moves)
}

/// ArrayCrv's orientation of each copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    /// Translate only.
    NoRotation,
    /// The copies follow the curve's rotation-minimising frame (roll, pitch and yaw).
    Freeform,
    /// Pitch and yaw: the frame's y axis stays parallel to the plane.
    Roadlike,
    /// Yaw only: the frame's x and y axes stay parallel to the plane.
    Stairlike,
}

impl Orientation {
    pub const ALL: [(&'static str, Orientation); 4] = [
        ("NoRotation", Orientation::NoRotation),
        ("Freeform", Orientation::Freeform),
        ("Roadlike", Orientation::Roadlike),
        ("Stairlike", Orientation::Stairlike),
    ];
    pub fn name(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(_, o)| *o == self)
            .map_or("", |(n, _)| n)
    }
}

/// The arc lengths of the ArrayCrv stations on a curve of length `total`. OURS: an open
/// curve with `count` items includes both ends (spacing `total / (count - 1)`); a closed
/// curve spaces `total / count` with no copy doubled at the seam. With `distance`, items
/// sit every `distance` from the start (`floor(total / distance) + 1` on an open curve,
/// none repeated at a closed curve's seam). `None` for a count of 0 or a non-positive
/// distance.
pub fn station_lengths(
    total: f64,
    closed: bool,
    count: Option<usize>,
    distance: Option<f64>,
) -> Option<Vec<f64>> {
    if !total.is_finite() || total <= 0.0 {
        return None;
    }
    if let Some(d) = distance {
        if !d.is_finite() || d <= 0.0 {
            return None;
        }
        let tol = 1e-9 * total.max(1.0);
        let mut n = ((total + tol) / d).floor() as usize + 1;
        if closed && (n - 1) as f64 * d >= total - tol {
            n -= 1;
        }
        return Some((0..n).map(|i| i as f64 * d).collect());
    }
    let n = count?;
    match (n, closed) {
        (0, _) => None,
        (1, _) => Some(vec![0.0]),
        (_, true) => Some((0..n).map(|i| total * i as f64 / n as f64).collect()),
        (_, false) => Some(
            (0..n)
                .map(|i| {
                    if i == n - 1 {
                        total
                    } else {
                        total * i as f64 / (n - 1) as f64
                    }
                })
                .collect(),
        ),
    }
}

/// A frame: origin and orthonormal x, y, z.
pub(crate) type Frame = [P3; 4];

pub(crate) fn frame_matrix(to: Frame, from: Frame) -> M4 {
    // M = To * From^-1, From^-1 = [R^T, -R^T o].
    let mut a = [[0.0; 3]; 3];
    for (r, row) in a.iter_mut().enumerate() {
        for (c, x) in row.iter_mut().enumerate() {
            *x = (0..3).map(|k| to[k + 1][r] * from[k + 1][c]).sum();
        }
    }
    let mut m = IDENTITY;
    for r in 0..3 {
        for c in 0..3 {
            m[4 * r + c] = a[r][c];
        }
        m[4 * r + 3] = to[0][r] - dot(a[r], from[0]);
    }
    m
}

/// Rotation-minimising-frame sub-steps between two stations (double reflection).
const RMF_STEPS: usize = 64;

/// The ArrayCrv placements: one rigid matrix per station, carrying the start frame (origin
/// `base`, or the curve start without one) to the frame at the station. `lengths` are arc
/// lengths from the start (from [`station_lengths`]); `reversed` runs from the curve's end.
/// `normal` and `fallback_y` are the CPlane's z and y axes. OURS: the start frame's x axis
/// is the tangent and its y axis `normal x tangent` (the CPlane y when the tangent is along
/// the normal).
pub fn placements(
    curve: &Nurbs<'_>,
    lengths: &[f64],
    reversed: bool,
    orientation: Orientation,
    base: Option<P3>,
    normal: P3,
    fallback_y: P3,
) -> Option<Vec<M4>> {
    let (start, frames) = frames(
        curve,
        lengths,
        reversed,
        orientation,
        base,
        normal,
        fallback_y,
    )?;
    Some(frames.into_iter().map(|f| frame_matrix(f, start)).collect())
}

/// [`placements`]' frames: the start frame (origin `base` or the curve start) and the
/// absolute frame at each station.
pub(crate) fn frames(
    curve: &Nurbs<'_>,
    lengths: &[f64],
    reversed: bool,
    orientation: Orientation,
    base: Option<P3>,
    normal: P3,
    fallback_y: P3,
) -> Option<(Frame, Vec<Frame>)> {
    let table = crate::arclength::ArcLengthTable::new(curve)?;
    let total = table.total();
    let (t0, t1) = curve.domain();
    let tol = 1e-12 * total.max(1.0);
    let n = unit(normal)?;
    let param = |s: f64| -> Option<f64> {
        let s = if reversed { total - s } else { s }.clamp(0.0, total);
        if s <= 0.0 {
            return Some(t0);
        }
        if s >= total {
            return Some(t1);
        }
        table.param_at(curve, s, tol)
    };
    let at = |s: f64| -> Option<(P3, P3)> {
        let [p, d] = curve.point_and_tangent(param(s)?);
        let t = unit(if reversed { scale(d, -1.0) } else { d })?;
        Some((p, t))
    };
    let side = |t: P3, prev: Option<P3>| -> Option<P3> {
        unit(cross(n, t)).or(prev).or_else(|| unit(fallback_y))
    };
    let (p0, x0) = at(0.0)?;
    let y0 = side(x0, None)?;
    let start: Frame = [base.unwrap_or(p0), x0, y0, cross(x0, y0)];
    let mut out = Vec::with_capacity(lengths.len());
    // Freeform state: the propagated frame (point, tangent, y) at arc length `s_prev`.
    let (mut s_prev, mut pp, mut tp, mut rp) = (0.0, p0, x0, y0);
    let mut y_prev = y0;
    let mut x_prev = x0;
    for &s in lengths {
        let (p, t) = at(s)?;
        let frame: Frame = match orientation {
            Orientation::NoRotation => [p, start[1], start[2], start[3]],
            Orientation::Roadlike => {
                let y = side(t, Some(y_prev))?;
                y_prev = y;
                let x = cross(y, cross(t, y));
                let x = unit(x)?;
                [p, x, y, cross(x, y)]
            }
            Orientation::Stairlike => {
                let x = unit(sub(t, scale(n, dot(t, n)))).unwrap_or(x_prev);
                x_prev = x;
                let y = cross(n, x);
                [p, x, y, n]
            }
            Orientation::Freeform => {
                if s < s_prev {
                    return None;
                }
                for k in 1..=RMF_STEPS {
                    let sk = s_prev + (s - s_prev) * k as f64 / RMF_STEPS as f64;
                    let (pk, tk) = at(sk)?;
                    let v1 = sub(pk, pp);
                    let c1 = dot(v1, v1);
                    let (rl, tl) = if c1 > 0.0 {
                        (
                            sub(rp, scale(v1, 2.0 / c1 * dot(v1, rp))),
                            sub(tp, scale(v1, 2.0 / c1 * dot(v1, tp))),
                        )
                    } else {
                        (rp, tp)
                    };
                    let v2 = sub(tk, tl);
                    let c2 = dot(v2, v2);
                    let r = if c2 > 0.0 {
                        sub(rl, scale(v2, 2.0 / c2 * dot(v2, rl)))
                    } else {
                        rl
                    };
                    // Re-orthonormalise against roundoff.
                    rp = unit(sub(r, scale(tk, dot(r, tk))))?;
                    pp = pk;
                    tp = tk;
                }
                s_prev = s;
                [p, tp, rp, cross(tp, rp)]
            }
        };
        out.push(frame);
    }
    Some((start, out))
}

/// The arc length from the start of `curve` (its end when `reversed`) to parameter `t`,
/// by bisection on the exact arc-length inversion. `None` when the curve cannot be
/// measured.
pub fn length_to(curve: &Nurbs<'_>, t: f64, reversed: bool) -> Option<f64> {
    let table = crate::arclength::ArcLengthTable::new(curve)?;
    let total = table.total();
    let (t0, t1) = curve.domain();
    let t = t.clamp(t0, t1);
    let tol = 1e-13 * total.max(1.0);
    let (mut lo, mut hi) = (0.0, total);
    if t <= t0 {
        return Some(if reversed { total } else { 0.0 });
    }
    if t >= t1 {
        return Some(if reversed { 0.0 } else { total });
    }
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if hi - lo <= tol {
            break;
        }
        if table.param_at(curve, mid, tol)? < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let s = 0.5 * (lo + hi);
    Some(if reversed { total - s } else { s })
}

/// Flow: one rigid map per station pair `(s_base, s_target)` (arc lengths from each
/// curve's start, its end when reversed) carrying the base curve's frame at `s_base` to
/// the target curve's frame at `s_target`, the frames as [`placements`]' Freeform ones
/// (rotation-minimising from the same start convention). `stretch` scales the base
/// frame's tangent axis by that factor (1: rigid). `None` when a frame is undefined.
#[allow(clippy::too_many_arguments)]
pub fn flow_maps(
    base: (&Nurbs<'_>, bool),
    target: (&Nurbs<'_>, bool),
    stations: &[(f64, f64)],
    stretch: f64,
    normal: P3,
    fallback_y: P3,
) -> Option<Vec<M4>> {
    let sorted = |pick: fn(&(f64, f64)) -> f64| -> (Vec<usize>, Vec<f64>) {
        let mut order: Vec<usize> = (0..stations.len()).collect();
        order.sort_by(|&a, &b| pick(&stations[a]).total_cmp(&pick(&stations[b])));
        let lengths = order.iter().map(|&k| pick(&stations[k])).collect();
        (order, lengths)
    };
    let at = |curve: (&Nurbs<'_>, bool), pick: fn(&(f64, f64)) -> f64| -> Option<Vec<Frame>> {
        let (order, lengths) = sorted(pick);
        let (_, fs) = frames(
            curve.0,
            &lengths,
            curve.1,
            Orientation::Freeform,
            None,
            normal,
            fallback_y,
        )?;
        let mut out = vec![[[0.0; 3]; 4]; stations.len()];
        for (k, f) in order.into_iter().zip(fs) {
            out[k] = f;
        }
        Some(out)
    };
    let fb = at(base, |s| s.0)?;
    let ft = at(target, |s| s.1)?;
    Some(
        fb.into_iter()
            .zip(ft)
            .map(|(b, mut t)| {
                t[1] = scale(t[1], stretch);
                frame_matrix(t, b)
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: P3, b: P3) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-9)
    }
    const W: [P3; 3] = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];

    #[test]
    fn scale_nu_scales_each_axis_about_the_origin() {
        let m = scale_nu([1., 1., 1.], W, [2., 3., 4.]).unwrap();
        assert!(near(apply(&m, [2., 2., 2.]), [3., 4., 5.]));
        assert!(near(apply(&m, [1., 1., 1.]), [1., 1., 1.]));
        assert!((determinant(&m) - 24.0).abs() < 1e-12);
        // Along rotated axes: x' = (1,1)/sqrt2 scaled by 2 only.
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let r = [[s, s, 0.], [-s, s, 0.], [0., 0., 1.]];
        let m = scale_nu([0.; 3], r, [2., 1., 1.]).unwrap();
        assert!(near(apply(&m, [1., 1., 0.]), [2., 2., 0.]));
        assert!(near(apply(&m, [-1., 1., 0.]), [-1., 1., 0.]));
        assert!(scale_nu([0.; 3], [[1., 0., 0.], [1., 0., 0.], [0., 0., 1.]], [1.; 3]).is_none());
    }

    /// By hand: from the base (1,2,3), centres 2 along x and (0,-4,6) away.
    #[test]
    fn scale_positions_scales_the_distances_to_the_base() {
        let base = [1., 2., 3.];
        let centres = [[3., 2., 3.], [1., -2., 9.], base];
        let by = |f: f64| scale_positions(base, f, &centres).unwrap();
        assert_eq!(by(3.), [[4., 0., 0.], [0., -8., 12.], [0.; 3]]);
        assert_eq!(by(0.5), [[-1., 0., 0.], [0., 2., -3.], [0.; 3]]);
        assert_eq!(by(1.), [[0.; 3]; 3]);
        for bad in [0., -2., f64::NAN, f64::INFINITY] {
            assert_eq!(scale_positions(base, bad, &centres), None, "{bad}");
        }
        assert_eq!(scale_positions(base, 1e300, &[[1e300, 0., 0.]]), None);
    }

    #[test]
    fn shear_moves_along_v_by_the_u_coordinate_and_keeps_volume() {
        let z = [0., 0., 1.];
        // Reference along y: u = y, v = z x y = -x.
        let m = shear([0.; 3], [0., 5., 0.], z, std::f64::consts::FRAC_PI_4).unwrap();
        assert!(near(apply(&m, [0., 1., 0.]), [-1., 1., 0.]));
        assert!(near(apply(&m, [1., 1., 0.]), [0., 1., 0.]));
        assert!(near(apply(&m, [1., 0., 0.]), [1., 0., 0.]));
        assert!((determinant(&m) - 1.0).abs() < 1e-12);
        let neg = shear([0.; 3], [0., 5., 0.], z, -std::f64::consts::FRAC_PI_4).unwrap();
        assert!(near(apply(&neg, [0., 1., 0.]), [1., 1., 0.]));
        assert_eq!(
            shear([0.; 3], [0., 5., 0.], z, std::f64::consts::FRAC_PI_2),
            Err(ShearError::Angle)
        );
        assert_eq!(
            shear([0.; 3], [0., 0., 3.], z, 0.3),
            Err(ShearError::NoDirection)
        );
        let a = shear_angle_of_pick([0.; 3], [0., 5., 0.], z, [-1., 1., 0.]).unwrap();
        assert!((a - std::f64::consts::FRAC_PI_4).abs() < 1e-12);
    }

    #[test]
    fn station_lengths_open_closed_and_distance() {
        assert_eq!(
            station_lengths(10.0, false, Some(5), None).unwrap(),
            vec![0.0, 2.5, 5.0, 7.5, 10.0]
        );
        assert_eq!(
            station_lengths(8.0, true, Some(4), None).unwrap(),
            vec![0.0, 2.0, 4.0, 6.0]
        );
        assert_eq!(
            station_lengths(10.0, false, None, Some(3.0)).unwrap(),
            vec![0.0, 3.0, 6.0, 9.0]
        );
        assert_eq!(
            station_lengths(8.0, true, None, Some(2.0)).unwrap(),
            vec![0.0, 2.0, 4.0, 6.0]
        );
        assert!(station_lengths(8.0, false, Some(0), None).is_none());
    }

    /// The line from (0,0,0) to (10,0,0), degree 1.
    fn line() -> (Vec<f64>, Vec<f64>) {
        (vec![0.0, 10.0], vec![0., 0., 0., 1., 10., 0., 0., 1.])
    }

    #[test]
    fn placements_on_a_line_translate_and_reverse() {
        let (k, c) = line();
        let curve = Nurbs::new(2, &k, &c, false).unwrap();
        let l = station_lengths(10.0, false, Some(5), None).unwrap();
        let z = [0., 0., 1.];
        let y = [0., 1., 0.];
        let m = placements(&curve, &l, false, Orientation::Freeform, None, z, y).unwrap();
        assert_eq!(m.len(), 5);
        assert!(near(apply(&m[0], [0., 1., 0.]), [0., 1., 0.]));
        assert!(near(apply(&m[1], [0., 1., 0.]), [2.5, 1., 0.]));
        let m = placements(&curve, &l, true, Orientation::NoRotation, None, z, y).unwrap();
        // From the end: the start frame is at (10,0,0) and runs back to the origin.
        assert!(near(apply(&m[0], [10., 1., 0.]), [10., 1., 0.]));
        assert!(near(apply(&m[1], [10., 1., 0.]), [7.5, 1., 0.]));
        assert!(near(apply(&m[4], [10., 1., 0.]), [0., 1., 0.]));
        let b = placements(
            &curve,
            &l,
            false,
            Orientation::NoRotation,
            Some([0., 5., 0.]),
            z,
            y,
        )
        .unwrap();
        assert!(near(apply(&b[2], [0., 5., 0.]), [5., 0., 0.]));
    }

    /// A rational quarter circle of radius 1 from (1,0) to (0,1): Freeform turns the copy
    /// with the tangent (90 degrees at the end); NoRotation does not.
    #[test]
    fn placements_on_a_quarter_arc_follow_the_tangent() {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let k = vec![0., 0., 1., 1.];
        let c = vec![1., 0., 0., 1., w, w, 0., w, 0., 1., 0., 1.];
        let curve = Nurbs::new(3, &k, &c, true).unwrap();
        let total = std::f64::consts::FRAC_PI_2;
        let l = station_lengths(total, false, Some(3), None).unwrap();
        let (z, y) = ([0., 0., 1.], [0., 1., 0.]);
        for o in [
            Orientation::Freeform,
            Orientation::Roadlike,
            Orientation::Stairlike,
        ] {
            let m = placements(&curve, &l, false, o, None, z, y).unwrap();
            // A point one unit ahead along the start tangent (+y) ends one unit along the
            // end tangent (-x) from (0,1).
            assert!(near(apply(&m[2], [1., 1., 0.]), [-1., 1., 0.]), "{o:?}");
            let s = w;
            assert!(near(apply(&m[1], [1., 0., 0.]), [s, s, 0.]), "{o:?}");
        }
        let m = placements(&curve, &l, false, Orientation::NoRotation, None, z, y).unwrap();
        assert!(near(apply(&m[2], [1., 1., 0.]), [0., 2., 0.]));
    }

    /// Flow between two lines: a pure translation, and Stretch scales along the target.
    #[test]
    fn flow_maps_between_lines_translate_and_stretch() {
        let (k, c) = line();
        let base = Nurbs::new(2, &k, &c, false).unwrap();
        let c2 = vec![0., 5., 0., 1., 20., 5., 0., 1.];
        let target = Nurbs::new(2, &k, &c2, false).unwrap();
        let (z, y) = ([0., 0., 1.], [0., 1., 0.]);
        let m = flow_maps(
            (&base, false),
            (&target, false),
            &[(3.0, 3.0), (0.0, 0.0)],
            1.0,
            z,
            y,
        )
        .unwrap();
        assert!(near(apply(&m[0], [3., 1., 0.]), [3., 6., 0.]));
        assert!(near(apply(&m[1], [4., 0., 2.]), [4., 5., 2.]));
        let m = flow_maps((&base, false), (&target, false), &[(0.0, 0.0)], 2.0, z, y).unwrap();
        assert!(near(apply(&m[0], [10., 1., 0.]), [20., 6., 0.]));
        // The target from its end: the frame runs back along -x and its left side is -y.
        let m = flow_maps((&base, false), (&target, true), &[(0.0, 0.0)], 1.0, z, y).unwrap();
        assert!(near(apply(&m[0], [1., 1., 0.]), [19., 4., 0.]));
    }

    /// A line flowed onto a quarter circle of radius 10: a point one unit to the left of
    /// the line lands one unit inside the circle at the matching arc length.
    #[test]
    fn flow_maps_onto_an_arc_keep_the_offset_in_the_moving_frame() {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let r = 10.0;
        let total = r * std::f64::consts::FRAC_PI_2;
        let kb = vec![0.0, total];
        let cb = vec![0., 0., 0., 1., total, 0., 0., 1.];
        let base = Nurbs::new(2, &kb, &cb, false).unwrap();
        let ka = vec![0., 0., 1., 1.];
        let ca = vec![r, 0., 0., 1., r * w, r * w, 0., w, 0., r, 0., 1.];
        let arc = Nurbs::new(3, &ka, &ca, true).unwrap();
        let (z, y) = ([0., 0., 1.], [0., 1., 0.]);
        let s = total / 3.0;
        let m = flow_maps((&base, false), (&arc, false), &[(s, s)], 1.0, z, y).unwrap();
        let q = apply(&m[0], [s, 1., 0.]);
        let theta = s / r;
        assert!(
            near(q, [9.0 * theta.dcos(), 9.0 * theta.dsin(), 0.]),
            "{q:?}"
        );
    }

    #[test]
    fn length_to_measures_from_either_end() {
        let k = vec![0.0, 1.0];
        let c = vec![0., 0., 0., 1., 10., 0., 0., 1.];
        let curve = Nurbs::new(2, &k, &c, false).unwrap();
        assert!((length_to(&curve, 0.3, false).unwrap() - 3.0).abs() < 1e-9);
        assert!((length_to(&curve, 0.3, true).unwrap() - 7.0).abs() < 1e-9);
        assert!((length_to(&curve, 1.0, false).unwrap() - 10.0).abs() < 1e-9);
        assert_eq!(length_to(&curve, 0.0, false), Some(0.0));
    }

    /// By hand: a 10 x 4 x 2 box about (5,2,1), twice as long in x, turned a quarter about
    /// z and moved to (0,0,1): its corner (10,4,2) is 5,2,1 from the centre, so 10,2,1, so
    /// -2,10,1 once turned.
    #[test]
    fn box_edit_scales_then_turns_about_the_centre_then_moves() {
        let world = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
        let (c, to) = ([5., 2., 1.], [0., 0., 1.]);
        let m = box_edit(&world, c, [2., 1., 1.], [0., 0., 90.], to).unwrap();
        assert_eq!(apply(&m, c), to);
        assert_eq!(apply(&m, [10., 4., 2.]), [-2., 10., 2.]);
        assert_eq!(determinant(&m), 2.0);
        // X first, then Z: y goes to z and stays there; the other way round it would not.
        let m = box_edit(&world, [0.; 3], [1.; 3], [90., 0., 90.], [0.; 3]).unwrap();
        assert_eq!(apply(&m, [0., 1., 0.]), [0., 0., 1.]);
        assert_eq!(apply(&m, [1., 0., 0.]), [0., 1., 0.]);
        // A turn that is no quarter: 30 degrees.
        let m = box_edit(&world, [0.; 3], [2.; 3], [0., 0., 30.], [0.; 3]).unwrap();
        let h = 3.0_f64.sqrt();
        assert!(near(apply(&m, [1., 0., 5.]), [h, 1., 10.]));
        // Untouched values are the identity to the last bit, a whole turn too.
        let still = box_edit(&world, c, [1.; 3], [360., 0., -720.], c).unwrap();
        assert_eq!(still, IDENTITY);
    }

    /// In a frame at (10,0,0) whose x is the world's z, y the world's x and z the world's y.
    #[test]
    fn box_edit_works_along_its_frame() {
        let frame = [[10., 0., 0.], [0., 0., 1.], [1., 0., 0.], [0., 1., 0.]];
        let m = box_edit(&frame, [1., 2., 3.], [3., 1., 1.], [0.; 3], [1., 2., 4.]).unwrap();
        // The centre is (12,3,1) in the world and goes one along the world's y.
        assert_eq!(apply(&m, [12., 3., 1.]), [12., 4., 1.]);
        assert_eq!(apply(&m, [13., 3., 2.]), [13., 4., 4.]);
    }

    #[test]
    fn box_edit_refuses_what_makes_no_box() {
        let w = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
        let o = [0.0; 3];
        for f in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(box_edit(&w, o, [1., f, 1.], o, o), None, "{f}");
        }
        assert_eq!(box_edit(&w, o, [1.; 3], [f64::NAN, 0., 0.], o), None);
        assert_eq!(box_edit(&w, o, [1.; 3], o, [f64::INFINITY, 0., 0.]), None);
        let skew = [w[0], w[1], [1., 1., 0.], w[3]];
        assert_eq!(box_edit(&skew, o, [1.; 3], o, o), None);
    }
}
