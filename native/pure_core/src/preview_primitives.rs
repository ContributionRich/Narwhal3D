//! Display-only fixed-count preview sampling. Never document/manufacturing geometry.
//! Arithmetic order follows independently captured CPython 3.13 originals.
use crate::detmath::DetMath;
use std::f64::consts::PI;
const MAX_SEGMENTS: usize = 100_000;
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Metadata {
    pub values: usize,
    pub rows: usize,
    pub lengths: [usize; 3],
}
type Point = [f64; 3];
fn point(v: &[f64], i: usize) -> Point {
    [v[i], v[i + 1], v[i + 2]]
}
fn sub(a: Point, b: Point) -> Point {
    std::array::from_fn(|i| a[i] - b[i])
}
fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn length(a: Point) -> f64 {
    dot(a, a).dpowf(0.5)
}
// CPython 3.12+ sum(generator) starts at integer zero, then compensates floats.
fn py_sum(values: Point) -> f64 {
    let (mut total, mut correction) = (0.0_f64, 0.0_f64);
    for value in values {
        let sum = total + value;
        correction += if total.abs() >= value.abs() {
            (total - sum) + value
        } else {
            (value - sum) + total
        };
        total = sum;
    }
    if correction != 0.0 && correction.is_finite() {
        total + correction
    } else {
        total
    }
}
fn ellipse(
    center: Point,
    u: Point,
    ru: f64,
    v: Point,
    rv: f64,
    n: usize,
    group: u32,
) -> Vec<Point> {
    (0..=n)
        .map(|i| {
            let a = 2.0 * PI * i as f64 / n as f64;
            let (c, s) = (a.dcos(), a.dsin());
            std::array::from_fn(|k| match group {
                0 => center[k] + u[k] * (c * ru) + v[k] * (s * rv),
                1 => center[k] + ru * (c * u[k] + s * v[k]),
                2 => center[k] + u[k] * c + v[k] * s,
                _ => center[k] + ru * c * u[k] + rv * s * v[k],
            })
        })
        .collect()
}
// CPython float `x % y`: C fmod moved to the divisor's sign.
fn py_mod(x: f64, y: f64) -> f64 {
    let m = x % y;
    if m == 0.0 {
        0.0_f64.copysign(y)
    } else if (y < 0.0) != (m < 0.0) {
        m + y
    } else {
        m
    }
}
// CPython `(x) ** 0.5` calls libm pow. A literal 0.5 lets LLVM lower powf to
// sqrt, which rounds differently, so the exponent is opaque to the optimiser.
fn py_length(a: Point) -> f64 {
    dot(a, a).dpowf(std::hint::black_box(0.5))
}
fn cross(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
/// Three-point arc `start -> end` through `through` (n + 1 samples), or no row
/// when the points are collinear/coincident. Arithmetic order is the retired
/// Python `preview._arc_polyline`.
fn arc_through(start: Point, end: Point, through: Point, n: usize) -> Vec<Vec<Point>> {
    let tau = 2.0 * PI;
    let (ab, ac) = (sub(end, start), sub(through, start));
    let normal = cross(ab, ac);
    let nl = py_length(normal);
    if nl < 1e-9 {
        return vec![];
    }
    let normal = normal.map(|c| c / nl);
    let l = py_length(ab);
    if l < 1e-12 {
        return vec![];
    }
    let u = ab.map(|c| c / l);
    let v = cross(normal, u);
    let (cx, cy) = (dot(ac, u), dot(ac, v));
    if cy.abs() < 1e-9 {
        return vec![];
    }
    let ox = l / 2.0;
    let oy = (cx * cx + cy * cy - 2.0 * cx * (l / 2.0)) / (2.0 * cy);
    let o: Point = std::array::from_fn(|i| start[i] + u[i] * ox + v[i] * oy);
    let r = py_length(sub(start, o));
    if r < 1e-9 {
        return vec![];
    }
    let angle = |p: Point| {
        let d = sub(p, o);
        dot(d, v).datan2(dot(d, u))
    };
    let (a0, a1, at) = (angle(start), angle(end), angle(through));
    let inside = py_mod(at - a0, tau) <= py_mod(a1 - a0, tau) + 1e-9;
    let step = if inside { 1.0 } else { -1.0 };
    let mut sweep = py_mod(a1 - a0, tau);
    if !inside {
        sweep = py_mod(tau - sweep, tau);
    }
    vec![(0..=n)
        .map(|i| {
            let a = a0 + step * (i as f64 / n as f64 * sweep);
            let (c, s) = (a.dcos() * r, a.dsin() * r);
            std::array::from_fn(|k| o[k] + u[k] * c + v[k] * s)
        })
        .collect()]
}
/// Counter-clockwise arc about `center` from `start` to the cursor's angle in
/// the plane with normal `z`: no row (zero radius), `[center, start]` (zero
/// sweep), or the arc with max(2, int(n * phi / 2pi) + 1) spans. Arithmetic
/// order is the retired Python `preview._center_arc_preview`.
fn arc_about(center: Point, start: Point, cursor: Point, z: Point, n: usize) -> Vec<Vec<Point>> {
    let tau = 2.0 * PI;
    let d0 = sub(start, center);
    let k = dot(d0, z);
    let d0: Point = std::array::from_fn(|i| d0[i] - k * z[i]);
    let r = py_length(d0);
    if r <= 1e-12 {
        return vec![];
    }
    let u = d0.map(|c| c / r);
    let v = cross(z, u);
    let de = sub(cursor, center);
    let phi = py_mod(dot(de, v).datan2(dot(de, u)), tau);
    if phi <= 1e-9 {
        return vec![vec![center, start]];
    }
    let spans = 2.max((n as f64 * phi / tau) as usize + 1);
    vec![(0..=spans)
        .map(|j| {
            let a = phi * j as f64 / spans as f64;
            let (c, s) = (a.dcos(), a.dsin());
            std::array::from_fn(|i| center[i] + r * (c * u[i] + s * v[i]))
        })
        .collect()]
}
fn unit(v: Point) -> Option<Point> {
    let l = py_length(v);
    (l > 1e-12).then(|| v.map(|c| c / l))
}
fn quadratic(p0: Point, p1: Point, p2: Point, n: usize) -> Vec<Point> {
    (0..=n)
        .map(|i| {
            let t = i as f64 / n as f64;
            let s = 1.0 - t;
            std::array::from_fn(|k| s * s * p0[k] + 2.0 * s * t * p1[k] + t * t * p2[k])
        })
        .collect()
}
/// Parabola preview from (focus, direction) or, with flags bit 0, (vertex, focus), to
/// the end point; flags bit 1 draws the half parabola. Arithmetic order is the
/// retired Python `preview.preview_parabola`.
fn parabola(p0: Point, p1: Point, end: Point, n: usize, flags: u32) -> Vec<Vec<Point>> {
    let (vertex, axis, a) = if flags & 1 != 0 {
        let Some(axis) = unit(sub(p1, p0)) else {
            return vec![vec![p0, p1, end]];
        };
        (p0, axis, py_length(sub(p1, p0)))
    } else {
        let Some(axis) = unit(sub(p1, p0)) else {
            return vec![vec![p0, p1, end]];
        };
        let delta = sub(end, p0);
        let x = dot(delta, axis);
        let y = py_length(sub(delta, axis.map(|c| x * c)));
        let a = (-x + (x * x + y * y).sqrt()) / 2.0;
        if a <= 1e-12 {
            return vec![vec![p0, p1, end]];
        }
        (std::array::from_fn(|k| p0[k] - a * axis[k]), axis, a)
    };
    let delta = sub(end, vertex);
    let axial = dot(delta, axis);
    let tv = sub(delta, axis.map(|c| axial * c));
    let transverse = py_length(tv);
    let Some(side) = unit(tv) else {
        return vec![vec![vertex, end]];
    };
    if a <= 1e-12 {
        return vec![vec![vertex, end]];
    }
    let axial = transverse * transverse / (4.0 * a);
    let endpoint = std::array::from_fn(|k| vertex[k] + axial * axis[k] + transverse * side[k]);
    let u = transverse / (2.0 * a);
    if flags & 2 != 0 {
        let control = std::array::from_fn(|k| vertex[k] + a * u * side[k]);
        return vec![quadratic(vertex, control, endpoint, n)];
    }
    let other = std::array::from_fn(|k| vertex[k] + axial * axis[k] - transverse * side[k]);
    let middle = std::array::from_fn(|k| vertex[k] - axial * axis[k]);
    vec![quadratic(other, middle, endpoint, n)]
}
/// Rational quadratic conic start -> end with apex control through the cursor
/// (barycentric weight solve), after the control polygon. Arithmetic order is the
/// retired Python `preview.preview_conic` unconstrained branch.
fn conic(start: Point, apex: Point, end: Point, q: Point, n: usize) -> Vec<Vec<Point>> {
    let polygon = vec![start, apex, end];
    let (v0, v1, v2) = (sub(apex, start), sub(end, start), sub(q, start));
    let (d00, d01, d11) = (dot(v0, v0), dot(v0, v1), dot(v1, v1));
    let den = d00 * d11 - d01 * d01;
    if den.abs() <= 1e-18 {
        return vec![polygon];
    }
    let l1 = (d11 * dot(v2, v0) - d01 * dot(v2, v1)) / den;
    let l2 = (d00 * dot(v2, v1) - d01 * dot(v2, v0)) / den;
    let l0 = 1.0 - l1 - l2;
    if l0.min(l1).min(l2) <= 0.0 {
        return vec![polygon];
    }
    let (r0, r2) = (l0.sqrt(), l2.sqrt());
    let tt = r2 / (r0 + r2);
    let base = 2.0 * tt * (1.0 - tt);
    let full = (1.0 - tt).dpowf(std::hint::black_box(2.0)) / l0;
    let w = l1 * full / base;
    let curve = (0..=n)
        .map(|i| {
            let t = i as f64 / n as f64;
            let s = 1.0 - t;
            let div = s * s + 2.0 * w * s * t + t * t;
            std::array::from_fn(|k| {
                (s * s * start[k] + 2.0 * w * s * t * apex[k] + t * t * end[k]) / div
            })
        })
        .collect();
    vec![polygon, curve]
}
/// Ellipse by `Diameter` (axis end points, then the second-axis point) or, with
/// `foci`, `FromFoci` (two foci, then a point on the curve), sampled n + 1 times;
/// `[[f1, f2]]` when the foci cannot bound the point. Arithmetic order is the
/// retired Python `preview._variant_preview` ellipse branch.
fn ellipse_variant(
    p0: Point,
    p1: Point,
    p2: Point,
    z: Point,
    n: usize,
    foci: bool,
) -> Vec<Vec<Point>> {
    let center: Point = std::array::from_fn(|i| (p0[i] + p1[i]) / 2.0);
    let (u, v) = if !foci {
        let (w, u) = (sub(p2, center), sub(p1, center));
        let uu = dot(u, u);
        let uu = if uu == 0.0 { 1.0 } else { uu };
        let k = dot(w, u);
        (u, std::array::from_fn(|i| w[i] - k / uu * u[i]))
    } else {
        let c = py_length(sub(p1, p0)) / 2.0;
        let a = (py_length(sub(p2, p0)) + py_length(sub(p2, p1))) / 2.0;
        let Some(e) = unit(sub(p1, p0)).filter(|_| a > c) else {
            return vec![vec![p0, p1]];
        };
        let normal = unit(cross(sub(p1, p0), sub(p2, p0))).unwrap_or(z);
        let b = (a * a - c * c).sqrt();
        (e.map(|x| a * x), cross(normal, e).map(|x| b * x))
    };
    vec![ellipse(center, u, 1.0, v, 1.0, n, 2)]
}
/// Star polygon in CPlane-local `(u, v)`: `d` is the centre, the outer-radius
/// point and the cursor; `n` sides. Stage 1 is the live polygon through the outer
/// point, stage 2 alternates the outer and cursor radii over 2n + 1 vertices. No
/// row when the outer radius vanishes. The host maps the points with its plane.
/// Arithmetic order is the retired Python `preview._variant_preview` star branch.
fn star_local(d: &[f64], n: usize, stage: u32) -> Vec<Vec<Point>> {
    let (cu, cv) = (d[0], d[1]);
    let r1 = crate::python_norm::hypot2(d[2] - cu, d[3] - cv);
    if r1 <= 1e-12 {
        return vec![];
    }
    let a0 = (d[3] - cv).datan2(d[2] - cu);
    let vertex = |r: f64, a: f64| [cu + r * a.dcos(), cv + r * a.dsin(), 0.0];
    if stage == 1 {
        return vec![(0..=n)
            .map(|k| vertex(r1, a0 + 2.0 * PI * k as f64 / n as f64))
            .collect()];
    }
    let r2 = crate::python_norm::hypot2(d[4] - cu, d[5] - cv);
    vec![(0..=2 * n)
        .map(|k| {
            vertex(
                if k % 2 == 0 { r1 } else { r2 },
                a0 + PI * k as f64 / n as f64,
            )
        })
        .collect()]
}
/// Edge-defined regular polygon frame in CPlane-local coordinates: `d` is the
/// first edge end `(u, v, w)`, the second end `(u, v)` and the Flip direction
/// (+1 or -1). One row `[(cu, cv, w), (radius, start angle, 0)]` for the op 3
/// polygon, or no row for a zero-length edge. Arithmetic order is the retired
/// Python `preview.preview_polygon` edge branch.
fn polygon_edge_frame(d: &[f64], n: usize) -> Vec<Vec<Point>> {
    let (au, av, aw, bu, bv, direction) = (d[0], d[1], d[2], d[3], d[4], d[5]);
    let (du, dv) = (bu - au, bv - av);
    let length = crate::python_norm::hypot2(du, dv);
    if length <= 1e-12 {
        return vec![];
    }
    let offset = direction / (2.0 * (PI / n as f64).dtan());
    let (cu, cv) = ((au + bu) / 2.0 - dv * offset, (av + bv) / 2.0 + du * offset);
    let radius = length / (2.0 * (PI / n as f64).dsin());
    vec![vec![[cu, cv, aw], [radius, (av - cv).datan2(au - cu), 0.0]]]
}
/// Operations: 1 circle, 2 ring, 3 polygon, 4 picked ellipse, 5 ellipsoid,
/// 6 rectangle in host callback coordinates, 7 three-point arc, 8 centre arc,
/// 9 parabola (flags: vertex construction, half), 10 three-point conic,
/// 11 Diameter/FromFoci ellipse (flags: foci), 12 local star polygon (flags:
/// stage 1 or 2; segments = sides), 13 local edge-polygon frame (segments = sides).
/// `flags` is inscribed/stage count.
pub fn sample(op: u32, d: &[f64], n: usize, flags: u32) -> Result<Vec<Vec<Point>>, i32> {
    let expected = match op {
        1 | 2 => 10,
        3 => 12,
        4 => 12,
        5 => 13,
        6 => 6,
        7 => 9,
        8 => 12,
        9 => 9,
        10 => 12,
        11 => 12,
        12 | 13 => 6,
        _ => return Err(-2),
    };
    if d.len() != expected || !d.iter().all(|v| v.is_finite()) {
        return Err(-2);
    }
    if op != 6 && !(1..=MAX_SEGMENTS).contains(&n) {
        return Err(-2);
    }
    if ((matches!(op, 1 | 2 | 6..=8 | 10) && flags != 0)
        || (op == 9 && flags > 3)
        || (op == 11 && flags > 1)
        || (op == 12 && !(1..=2).contains(&flags))
        || (op == 13 && (flags != 0 || n < 3 || d[5].abs() != 1.0)))
        || (op == 6 && n != 0)
    {
        return Err(-2);
    }
    let c = point(d, 0);
    let rows = match op {
        1..=3 => {
            let (u, v, r) = (point(d, 3), point(d, 6), d[9]);
            if op == 3 && flags > 1 {
                return Err(-2);
            }
            let out = if r <= 0.0 || (op == 3 && n < 3) {
                Vec::new()
            } else if op == 3 {
                let radius = if flags == 1 {
                    r
                } else {
                    r / (PI / n as f64).dcos()
                };
                let start = d[10] + if flags == 1 { 0.0 } else { PI / n as f64 };
                (0..=n)
                    .map(|i| {
                        let a = start + d[11] * 2.0 * PI * i as f64 / n as f64;
                        let (co, si) = (a.dcos() * radius, a.dsin() * radius);
                        std::array::from_fn(|k| c[k] + u[k] * co + v[k] * si)
                    })
                    .collect()
            } else {
                ellipse(c, u, r, v, r, n, if op == 1 { 0 } else { 1 })
            };
            vec![out]
        }
        4 => {
            if !(1..=3).contains(&flags) {
                return Err(-2);
            }
            let (axis, axis2, cursor) = (point(d, 3), point(d, 6), point(d, 9));
            if flags == 1 {
                vec![vec![c, cursor]]
            } else {
                let (u, w) = (sub(axis, c), sub(axis2, c));
                let uu = dot(u, u);
                let k = if uu > 1e-24 { dot(w, u) / uu } else { 0.0 };
                let v = std::array::from_fn(|i| w[i] - k * u[i]);
                if flags == 2 && length(v) <= 1e-12 {
                    vec![vec![c, axis], vec![c, cursor]]
                } else {
                    let out = ellipse(c, u, 1.0, v, 1.0, n, 2);
                    if flags == 2 {
                        vec![out, vec![c, cursor]]
                    } else {
                        vec![out]
                    }
                }
            }
        }
        5 => {
            if !(1..=3).contains(&flags) {
                return Err(-2);
            }
            let (axis, cursor, z) = (point(d, 3), point(d, 6), point(d, 9));
            if flags == 1 {
                vec![vec![c, cursor]]
            } else {
                let v = sub(axis, c);
                let k = py_sum(std::array::from_fn(|i| v[i] * z[i]));
                let v = std::array::from_fn(|i| v[i] - k * z[i]);
                let a = length(v);
                if a <= 0.0 {
                    vec![]
                } else {
                    let x = v.map(|v| v / a);
                    let y = [
                        z[1] * x[2] - z[2] * x[1],
                        z[2] * x[0] - z[0] * x[2],
                        z[0] * x[1] - z[1] * x[0],
                    ];
                    let b = if flags >= 3 {
                        d[12]
                    } else {
                        length(sub(cursor, c))
                    };
                    if b <= 0.0 {
                        vec![vec![c, axis]]
                    } else {
                        let equator = ellipse(c, x, a, y, b, n, 3);
                        let height = length(sub(cursor, c));
                        if flags == 2 || height <= 0.0 {
                            vec![equator]
                        } else {
                            vec![
                                equator,
                                ellipse(c, x, a, z, height, n, 3),
                                ellipse(c, y, b, z, height, n, 3),
                            ]
                        }
                    }
                }
            }
        }
        6 => {
            let b = point(d, 3);
            vec![vec![
                [c[0], c[1], b[2]],
                [b[0], c[1], b[2]],
                b,
                [c[0], b[1], b[2]],
                [c[0], c[1], b[2]],
            ]]
        }
        7 => arc_through(c, point(d, 3), point(d, 6), n),
        8 => arc_about(c, point(d, 3), point(d, 6), point(d, 9), n),
        9 => parabola(c, point(d, 3), point(d, 6), n, flags),
        10 => conic(c, point(d, 3), point(d, 6), point(d, 9), n),
        11 => ellipse_variant(c, point(d, 3), point(d, 6), point(d, 9), n, flags == 1),
        12 => star_local(d, n, flags),
        13 => polygon_edge_frame(d, n),
        _ => unreachable!(),
    };
    if rows.iter().flatten().flatten().any(|v| !v.is_finite()) {
        return Err(-2);
    }
    Ok(rows)
}
fn range<T>(p: *const T, n: usize) -> Option<(usize, usize)> {
    if p.is_null() || !(p as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return None;
    }
    let bytes = n.checked_mul(std::mem::size_of::<T>())?;
    if bytes > isize::MAX as usize {
        return None;
    }
    Some((p as usize, (p as usize).checked_add(bytes)?))
}
fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}
/// Caller-buffer ABI. No output writes on failure; metadata is published only on
/// success or -3 (capacity query). Inputs, output and metadata must not overlap.
/// -1 pointer/layout, -2 invalid/nonfinite/resource input, -3 capacity.
/// # Safety
/// All nonempty spans must reference live readable/writable allocations. Metadata
/// must be writable for one Metadata. Pointer validity is the caller's obligation.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_preview_sample_v1(
    op: u32,
    data: *const f64,
    data_len: usize,
    segments: usize,
    flags: u32,
    output: *mut f64,
    capacity: usize,
    metadata: *mut Metadata,
) -> i32 {
    let Some(mr) = range(metadata, 1) else {
        return -1;
    };
    let Some(dr) = range(data, data_len) else {
        return -1;
    };
    if overlaps(mr, dr) {
        return -1;
    }
    if capacity > 3 * (MAX_SEGMENTS + 1) * 3 {
        return -2;
    }
    if capacity != 0 {
        let Some(or) = range(output, capacity) else {
            return -1;
        };
        if overlaps(or, mr) || overlaps(or, dr) {
            return -1;
        }
    }
    if data_len > 13 {
        return -2;
    }
    let d = std::slice::from_raw_parts(data, data_len);
    let rows = match sample(op, d, segments, flags) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut meta = Metadata {
        rows: rows.len(),
        ..Metadata::default()
    };
    for (i, row) in rows.iter().enumerate() {
        meta.lengths[i] = row.len();
        meta.values += 3 * row.len()
    }
    if capacity < meta.values {
        *metadata = meta;
        return -3;
    }
    if meta.values != 0 {
        let out = std::slice::from_raw_parts_mut(output, meta.values);
        for (dst, value) in out.iter_mut().zip(rows.iter().flatten().flatten()) {
            *dst = *value
        }
    }
    *metadata = meta;
    0
}
