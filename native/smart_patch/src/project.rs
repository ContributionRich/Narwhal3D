//! Closest-point projection (normal) and directional ray projection onto
//! NURBS surfaces, plus parameter-space trimming helpers.

use crate::math::*;
use crate::nurbs::{NurbsCurve, NurbsSurface};
use crate::spec::{ProjectionMode, TrimLoop};

/// Closest point on `surface` to `p`.  Multi-start damped Newton with a
/// deterministic grid fallback.  Returns `(u, v, distance)`.
pub fn closest_point(surface: &NurbsSurface, p: Vec3) -> (f64, f64, f64) {
    let (u0, u1, v0, v1) = domain(surface);
    let mut best = (0.5 * (u0 + u1), 0.5 * (v0 + v1), f64::INFINITY);
    let starts = [
        (0.5, 0.5),
        (0.2, 0.2),
        (0.2, 0.8),
        (0.8, 0.2),
        (0.8, 0.8),
        (0.05, 0.5),
        (0.5, 0.05),
        (0.95, 0.5),
        (0.5, 0.95),
    ];
    for &(su, sv) in &starts {
        let u = u0 + su * (u1 - u0);
        let v = v0 + sv * (v1 - v0);
        let (cu, cv) = newton_closest(surface, p, u, v);
        let q = surface.eval(cu, cv);
        if q.is_finite() {
            let d = q.distance(p);
            if d < best.2 {
                best = (cu, cv, d);
            }
        }
    }
    if !best.2.is_finite() {
        // Brute-force grid as a last resort.
        for i in 0..=12 {
            for j in 0..=12 {
                let u = u0 + (u1 - u0) * i as f64 / 12.0;
                let v = v0 + (v1 - v0) * j as f64 / 12.0;
                let q = surface.eval(u, v);
                if q.is_finite() {
                    let d = q.distance(p);
                    if d < best.2 {
                        best = (u, v, d);
                    }
                }
            }
        }
        let (cu, cv) = newton_closest(surface, p, best.0, best.1);
        let q = surface.eval(cu, cv);
        if q.is_finite() {
            let d = q.distance(p);
            if d < best.2 {
                best = (cu, cv, d);
            }
        }
    }
    if best.2 == f64::INFINITY {
        (u0, v0, p.distance(surface.eval(u0, v0)))
    } else {
        best
    }
}

/// Closest point on a NURBS curve to `p`, by dense seeding + golden-section
/// refinement.  Returns `(parameter, distance)`.
pub fn closest_point_curve(curve: &NurbsCurve, p: Vec3) -> (f64, f64) {
    let t0 = curve.t_min();
    let t1 = curve.t_max();
    let n = 32usize;
    let mut best_t = t0;
    let mut best_d = f64::INFINITY;
    let mut vals = Vec::with_capacity(n + 1);
    for i in 0..=n {
        let t = t0 + (t1 - t0) * i as f64 / n as f64;
        let d = curve.eval(t).distance(p);
        vals.push(d);
        if d.is_finite() && d < best_d {
            best_d = d;
            best_t = t;
        }
    }
    if !best_d.is_finite() || !(t1 > t0) {
        return (best_t, best_d.max(0.0));
    }
    // Refine the best sample interval and its immediate neighbours.
    let idx = ((best_t - t0) / (t1 - t0) * n as f64).round() as usize;
    let lo_i = idx.saturating_sub(1);
    let hi_i = (idx + 1).min(n);
    let mut lo = t0 + (t1 - t0) * lo_i as f64 / n as f64;
    let mut hi = t0 + (t1 - t0) * hi_i as f64 / n as f64;
    let phi = 0.618_033_988_749_894_9_f64;
    let mut x1 = hi - phi * (hi - lo);
    let mut x2 = lo + phi * (hi - lo);
    let mut f1 = curve.eval(x1).distance(p);
    let mut f2 = curve.eval(x2).distance(p);
    for _ in 0..32 {
        if f1 < f2 {
            hi = x2;
            x2 = x1;
            f2 = f1;
            x1 = hi - phi * (hi - lo);
            f1 = curve.eval(x1).distance(p);
        } else {
            lo = x1;
            x1 = x2;
            f1 = f2;
            x2 = lo + phi * (hi - lo);
            f2 = curve.eval(x2).distance(p);
        }
    }
    let t = 0.5 * (lo + hi);
    let d = curve.eval(t).distance(p);
    if d.is_finite() && d <= best_d {
        (t, d)
    } else {
        (best_t, best_d)
    }
}

fn domain(surface: &NurbsSurface) -> (f64, f64, f64, f64) {
    let (du, dv) = (surface.degree_u, surface.degree_v);
    (
        surface.knots_u[du],
        surface.knots_u[surface.nu()],
        surface.knots_v[dv],
        surface.knots_v[surface.nv()],
    )
}

fn newton_closest(surface: &NurbsSurface, p: Vec3, u0: f64, v0: f64) -> (f64, f64) {
    let (umin, umax, vmin, vmax) = domain(surface);
    let mut u = u0.clamp(umin, umax);
    let mut v = v0.clamp(vmin, vmax);
    let mut best_d = surface.eval(u, v).distance(p);
    let mut best = (u, v);
    for _ in 0..30 {
        let d = surface.derivs(u, v);
        let r = d.p - p;
        let gu = d.su.dot(r);
        let gv = d.sv.dot(r);
        let huu = d.su.dot(d.su) + r.dot(d.suu);
        let huv = d.su.dot(d.sv) + r.dot(d.suv);
        let hvv = d.sv.dot(d.sv) + r.dot(d.svv);
        let len = (d.su.norm_sq() + d.sv.norm_sq()).sqrt().max(1e-12);
        // Levenberg-style damping keeps the 2x2 positive definite.
        let mut lambda = 1e-8 * len * len;
        let (mut du, mut dv) = (0.0, 0.0);
        let mut solved = false;
        for _ in 0..8 {
            let a = huu + lambda;
            let c = hvv + lambda;
            let det = a * c - huv * huv;
            if det > 1e-24 && det.is_finite() {
                du = -(c * gu - huv * gv) / det;
                dv = -(-huv * gu + a * gv) / det;
                solved = true;
                break;
            }
            lambda *= 10.0;
        }
        if !solved {
            break;
        }
        let step = (du * du + dv * dv).sqrt();
        let max_step = 0.25 * (umax - umin).hypot(vmax - vmin);
        let scale = if step > max_step {
            max_step / step
        } else {
            1.0
        };
        let mut alpha = 1.0;
        let mut moved = false;
        for _ in 0..8 {
            let un = (u + du * scale * alpha).clamp(umin, umax);
            let vn = (v + dv * scale * alpha).clamp(vmin, vmax);
            let dn = surface.eval(un, vn).distance(p);
            if dn.is_finite() && dn <= best_d + 1e-15 {
                let improvement = best_d - dn;
                u = un;
                v = vn;
                best_d = dn;
                best = (u, v);
                moved = improvement > 1e-15 * (1.0 + best_d);
                break;
            }
            alpha *= 0.5;
        }
        if !moved && alpha < 0.05 {
            break;
        }
        if gu.abs() + gv.abs() < 1e-13 && moved {
            break;
        }
    }
    if !best_d.is_finite() {
        (u0.clamp(umin, umax), v0.clamp(vmin, vmax))
    } else {
        best
    }
}

/// Project a point onto `surface` along `direction` (solve
/// `S(u,v) = p + t * dir`).  Returns `(u, v, point, t)` of the nearest valid
/// intersection found.
pub fn directional_projection(
    surface: &NurbsSurface,
    p: Vec3,
    direction: Vec3,
) -> Option<(f64, f64, Vec3, f64)> {
    let dir = direction.normalized()?;
    let (umin, umax, vmin, vmax) = domain(surface);
    let mut best: Option<(f64, f64, Vec3, f64, f64)> = None;
    for i in 0..=3 {
        for j in 0..=3 {
            let mut u = umin + (umax - umin) * (0.125 + 0.25 * i as f64);
            let mut v = vmin + (vmax - vmin) * (0.125 + 0.25 * j as f64);
            let q0 = surface.eval(u, v);
            let mut t = (q0 - p).dot(dir);
            let mut ok = false;
            for _ in 0..30 {
                let d = surface.derivs(u, v);
                let f = d.p - p - dir * t;
                let res = f.norm();
                if res < 1e-12 {
                    ok = true;
                    break;
                }
                let mut jac = vec![
                    vec![d.su.x, d.sv.x, -dir.x],
                    vec![d.su.y, d.sv.y, -dir.y],
                    vec![d.su.z, d.sv.z, -dir.z],
                ];
                let mut rhs = vec![vec![-f.x], vec![-f.y], vec![-f.z]];
                if solve_dense_multi(&mut jac, &mut rhs).is_none() {
                    break;
                }
                let (du, dv, dt) = (rhs[0][0], rhs[1][0], rhs[2][0]);
                if !du.is_finite() || !dv.is_finite() || !dt.is_finite() {
                    break;
                }
                let step = (du * du + dv * dv).sqrt();
                let max_step = 0.25 * (umax - umin).hypot(vmax - vmin);
                let s = if step > max_step {
                    max_step / step
                } else {
                    1.0
                };
                u = (u + du * s).clamp(umin, umax);
                v = (v + dv * s).clamp(vmin, vmax);
                t += dt * s;
            }
            if !ok {
                let d = surface.derivs(u, v);
                let f = d.p - p - dir * t;
                if f.norm() < 1e-8 {
                    ok = true;
                }
            }
            if ok {
                let q = surface.eval(u, v);
                let t2 = (q - p).dot(dir);
                let res = (q - p - dir * t2).norm();
                if res < 1e-6 {
                    let score = res + 1e-6 * t2.abs();
                    if best.map(|b| score < b.4).unwrap_or(true) {
                        best = Some((u, v, q, t2, score));
                    }
                }
            }
        }
    }
    best.map(|(u, v, q, t, _)| (u, v, q, t))
}

/// Apply the configured projection mode to a point against a target surface.
pub fn project_with_mode(target: &NurbsSurface, p: Vec3, mode: &ProjectionMode) -> Option<Vec3> {
    match mode {
        ProjectionMode::None => Some(p),
        ProjectionMode::Normal => {
            let (u, v, _) = closest_point(target, p);
            let q = target.eval(u, v);
            q.is_finite().then_some(q)
        }
        ProjectionMode::Directional { direction } => {
            directional_projection(target, p, *direction).map(|(_, _, q, _)| q)
        }
    }
}

/// Project a curve by sampling it and projecting each sample.
pub fn project_curve(
    target: &NurbsSurface,
    curve: &NurbsCurve,
    samples: usize,
    mode: &ProjectionMode,
) -> Vec<(Vec3, Option<Vec3>)> {
    let n = samples.max(2);
    (0..n)
        .map(|i| {
            let t = i as f64 / (n - 1) as f64;
            let tt = curve.t_min() + (curve.t_max() - curve.t_min()) * t;
            let p = curve.eval(tt);
            (p, project_with_mode(target, p, mode))
        })
        .collect()
}

/// Even-odd point-in-polygon in parameter space.
pub fn point_in_loop(points: &[(f64, f64)], u: f64, v: f64) -> bool {
    let n = points.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = points[i];
        let (xj, yj) = points[j];
        let crosses = (yi > v) != (yj > v);
        if crosses {
            let x = xi + (v - yi) * (xj - xi) / (yj - yi);
            if u < x {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

/// Validate a trim loop: at least three distinct points and finite coordinates.
pub fn validate_trim_loop(loop_: &TrimLoop) -> Result<(), String> {
    if loop_.points.len() < 3 {
        return Err("trim loop needs at least 3 points".into());
    }
    if loop_
        .points
        .iter()
        .any(|(u, v)| !u.is_finite() || !v.is_finite())
    {
        return Err("trim loop contains non-finite coordinates".into());
    }
    let mut area = 0.0;
    for i in 0..loop_.points.len() {
        let (u0, v0) = loop_.points[i];
        let (u1, v1) = loop_.points[(i + 1) % loop_.points.len()];
        area += u0 * v1 - u1 * v0;
    }
    if area.abs() < 1e-14 {
        return Err("trim loop has zero area".into());
    }
    Ok(())
}

/// True when `(u, v)` is inside the trimming region: inside at least one valid
/// loop, respecting even-odd for nested loops.
pub fn is_trimmed(loops: &[TrimLoop], u: f64, v: f64) -> bool {
    let mut count = 0usize;
    for l in loops {
        if validate_trim_loop(l).is_ok() && point_in_loop(&l.points, u, v) {
            count += 1;
        }
    }
    count % 2 == 1
}

/// Convert a projected curve into a trim loop if it closes in parameter space.
pub fn trim_loop_from_params(params: &[(f64, f64)]) -> Option<TrimLoop> {
    if params.len() < 4 {
        return None;
    }
    let first = params[0];
    let last = *params.last().unwrap();
    if (first.0 - last.0).hypot(first.1 - last.1) > 1e-3 {
        return None;
    }
    let mut points: Vec<(f64, f64)> = params.to_vec();
    points.pop();
    let l = TrimLoop { points };
    validate_trim_loop(&l).ok()?;
    Some(l)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nurbs::{polynomial_surface, uniform_clamped_knots};

    fn bump_surface() -> NurbsSurface {
        let knots = uniform_clamped_knots(2, 2);
        let n = knots.len() - 2 - 1;
        let mut ctrl = vec![vec![Vec3::zero(); n]; n];
        for i in 0..n {
            for j in 0..n {
                let u = i as f64 / (n - 1) as f64;
                let v = j as f64 / (n - 1) as f64;
                ctrl[i][j] = Vec3::new(u, v, 0.2 * (u * 3.0).sin() * (v * 2.0).cos());
            }
        }
        polynomial_surface(
            2,
            2,
            uniform_clamped_knots(2, 2),
            uniform_clamped_knots(2, 2),
            ctrl,
        )
    }

    #[test]
    fn closest_point_on_plane_is_exact() {
        let s = polynomial_surface(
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
        let (u, v, d) = closest_point(&s, Vec3::new(0.3, 1.5, 4.0));
        assert!((u - 0.15).abs() < 1e-9, "u={u}");
        assert!((v - 0.75).abs() < 1e-9, "v={v}");
        assert!((d - 4.0).abs() < 1e-9, "d={d}");
    }

    #[test]
    fn closest_point_on_curved_surface_stationary() {
        let s = bump_surface();
        let p = Vec3::new(0.33, 0.61, 1.3);
        let (u, v, _) = closest_point(&s, p);
        let d = s.derivs(u, v);
        let r = d.p - p;
        assert!(d.su.dot(r).abs() < 1e-7, "gu={}", d.su.dot(r));
        assert!(d.sv.dot(r).abs() < 1e-7, "gv={}", d.sv.dot(r));
    }

    #[test]
    fn directional_projection_onto_curved_surface() {
        let s = bump_surface();
        let p = Vec3::new(0.4, 0.55, 2.0);
        let dir = Vec3::new(0.0, 0.0, -1.0);
        let (u, v, q, _) = directional_projection(&s, p, dir).unwrap();
        assert!((q.x - p.x).abs() < 1e-6);
        assert!((q.y - p.y).abs() < 1e-6);
        assert!((q - s.eval(u, v)).norm() < 1e-9);
    }

    #[test]
    fn trim_loop_contains() {
        let l = TrimLoop {
            points: vec![(0.2, 0.2), (0.8, 0.2), (0.8, 0.8), (0.2, 0.8)],
        };
        assert!(validate_trim_loop(&l).is_ok());
        assert!(point_in_loop(&l.points, 0.5, 0.5));
        assert!(!point_in_loop(&l.points, 0.1, 0.5));
        assert!(is_trimmed(&[l], 0.5, 0.5));
    }
}
