//! `rebuild.rebuild_curve` (narwhal3d/rebuild.py) in Rust: arc-length-uniform samples of the
//! exact curve, the required native least-squares fit (`fit::narwhal_pure_core_rebuild_fit`),
//! six rounds of parameter correction by exact closest points, and the two-sided maximum
//! deviation by exact closest points. Same steps, counts and order as the Python.
use crate::arclength::ArcLengthTable;
use crate::nearest::{self, Nurbs};
use narwhal_detmath::DetMath;

type P3 = [f64; 3];

/// `rebuild.MAX_DEGREE`.
pub const MAX_DEGREE: usize = 11;
/// `rebuild.PARAM_ITERATIONS`.
pub const PARAM_ITERATIONS: usize = 6;

/// A rebuilt curve: openNURBS order, knots and homogeneous CVs (weights 1).
#[derive(Clone, Debug, PartialEq)]
pub struct Rebuilt {
    pub order: usize,
    pub knots: Vec<f64>,
    pub cvs: Vec<f64>,
    pub point_count: usize,
    pub degree: usize,
    pub closed: bool,
    pub deviation: f64,
    pub notes: Vec<String>,
}

/// `rebuild.normalize_counts`.
pub fn normalize_counts(
    point_count: i64,
    degree: i64,
    last_set_point_count: bool,
) -> (usize, usize) {
    let mut p = degree.clamp(1, MAX_DEGREE as i64);
    let mut n = point_count.max(2);
    if n < p + 1 {
        if last_set_point_count {
            p = n - 1;
        } else {
            n = p + 1;
        }
    }
    (n as usize, p as usize)
}

/// `[(t, point)]` at `m` positions uniform in arc length (`rebuild._samples`).
fn samples(c: &Nurbs, m: usize, closed: bool, tol: f64) -> Result<Vec<(f64, P3)>, String> {
    let table = ArcLengthTable::new(c).ok_or("the curve could not be measured")?;
    let total = table.total();
    let (t0, t1) = c.domain();
    let count = if closed { m } else { m + 1 };
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let t = if i == 0 {
            t0
        } else if i == m {
            t1
        } else {
            table
                .param_at(c, total * i as f64 / m as f64, tol)
                .ok_or("the curve could not be measured")?
        };
        out.push((t, c.point(t)));
    }
    Ok(out)
}

fn is_closed(c: &Nurbs, _cvs: &[f64]) -> bool {
    let (t0, t1) = c.domain();
    let (a, b) = (c.point(t0), c.point(t1));
    ((a[0] - b[0]).dpowi(2) + (a[1] - b[1]).dpowi(2) + (a[2] - b[2]).dpowi(2)).sqrt() <= 1e-10
}

fn unit(v: P3) -> P3 {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 0.0 {
        [v[0] / l, v[1] / l, v[2] / l]
    } else {
        v
    }
}

/// `rebuild.max_deviation`: the larger one-sided maximum distance, by exact closest points
/// at `samples` arc-length-uniform positions on each curve.
fn max_deviation(a: &Nurbs, ac: bool, b: &Nurbs, bc: bool, tol: f64) -> Result<f64, String> {
    let mut worst: f64 = 0.0;
    for (src, sc, dst, dc) in [(a, ac, b, bc), (b, bc, a, ac)] {
        for (_t, q) in samples(src, 200, sc, tol)? {
            worst = worst.max(nearest::search(dst, q, dc).distance);
        }
    }
    Ok(worst)
}

/// `rebuild.rebuild_curve(curve, point_count, degree, preserve_tangents)`: `n` / `p`
/// already normalised by the caller; `tol` the document tolerance (arc-length solve).
/// Errors are the Python ValueError texts.
#[allow(clippy::too_many_arguments)]
pub fn rebuild_curve(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
    point_count: usize,
    degree: usize,
    preserve_tangents: bool,
    tol: f64,
) -> Result<Rebuilt, String> {
    let crv =
        Nurbs::new(order, knots, cvs, rational).ok_or("this curve has no NURBS form to rebuild")?;
    let closed = is_closed(&crv, cvs);
    let (n, p) = normalize_counts(point_count as i64, degree as i64, false);
    if closed && n < 3 {
        return Err("a closed curve needs at least 3 points".into());
    }
    let (d0, d1) = crv.domain();
    let m = (20 * n).max(400);
    let pts = samples(&crv, m, closed, tol)?;
    let flat: Vec<f64> = pts.iter().flat_map(|(_, q)| *q).collect();
    let mut notes = Vec::new();
    let mut params: Vec<f64> = pts.iter().map(|(t, _)| (t - d0) / (d1 - d0)).collect();
    let mut ends: Vec<f64> = Vec::new();
    let mut tangent = false;
    if closed {
        if preserve_tangents {
            notes.push("PreserveTangents applies to OPEN curves only (ignored)".to_string());
        }
    } else {
        let (s, e) = (crv.point(d0), crv.point(d1));
        tangent = preserve_tangents && p >= 2 && n >= 4;
        if preserve_tangents && !tangent {
            notes.push(
                "PreserveTangents needs degree >= 2 and point count >= 4 (ignored)".to_string(),
            );
        }
        ends.extend(s);
        ends.extend(e);
        if tangent {
            ends.extend(unit(crv.point_and_tangent(d0)[1]));
            ends.extend(unit(crv.point_and_tangent(d1)[1]));
        }
    }
    let mut out: Option<(Vec<f64>, Vec<f64>)> = None;
    for _ in 0..=PARAM_ITERATIONS {
        let mut ctrl = vec![0.0; (n + p) * 3];
        let mut kn = vec![0.0; n + 2 * p - 1];
        let mut count = 0usize;
        let rc = unsafe {
            crate::fit::narwhal_pure_core_rebuild_fit(
                flat.as_ptr(),
                params.as_ptr(),
                params.len(),
                n,
                p,
                u8::from(closed),
                u8::from(tangent),
                if ends.is_empty() {
                    std::ptr::NonNull::dangling().as_ptr()
                } else {
                    ends.as_ptr()
                },
                ctrl.as_mut_ptr(),
                kn.as_mut_ptr(),
                &mut count,
            )
        };
        match rc {
            0 => {}
            -4 => return Err("the rebuild fit is singular -- use fewer points".into()),
            -5 => {
                return Err(format!(
                    "a rebuild to {n} points is too large to solve -- use fewer points"
                ))
            }
            _ => return Err("the rebuilt curve is not valid".into()),
        }
        let cv: Vec<f64> = ctrl[..count * 3]
            .chunks_exact(3)
            .flat_map(|c| [c[0], c[1], c[2], 1.0])
            .collect();
        kn.truncate(count + p - 1);
        {
            let fit = Nurbs::new(p + 1, &kn, &cv, false).ok_or("the rebuilt curve is not valid")?;
            let fc = is_closed(&fit, &cv);
            let (f0, f1) = fit.domain();
            params = pts
                .iter()
                .map(|(_, q)| (nearest::search(&fit, *q, fc).t - f0) / (f1 - f0))
                .collect();
            if !closed {
                params[0] = 0.0;
                let last = params.len() - 1;
                params[last] = 1.0;
            }
        }
        out = Some((kn, cv));
    }
    let (kn, cv) = out.expect("at least one fit");
    let fit = Nurbs::new(p + 1, &kn, &cv, false).ok_or("the rebuilt curve is not valid")?;
    let deviation = max_deviation(&crv, closed, &fit, is_closed(&fit, &cv), tol)?;
    notes.sort();
    notes.dedup();
    Ok(Rebuilt {
        order: p + 1,
        knots: kn.clone(),
        cvs: cv.clone(),
        point_count: n,
        degree: p,
        closed,
        deviation,
        notes,
    })
}

/// A rebuilt surface: `(order, count, knots, homogeneous cvs with w = 1, deviation)`.
pub type RebuiltSurface = ([usize; 2], [usize; 2], [Vec<f64>; 2], Vec<f64>, f64);

/// `rebuild.rebuild_surface` on a NURBS surface given as arrays (`cvs` homogeneous
/// `[x*w, y*w, z*w, w]` at `(i * count[1] + j) * 4`), through the same fit and deviation
/// as `narwhal_pure_core_rebuild_surface_v1`. Errors are the Python ValueError texts.
#[allow(clippy::too_many_arguments)]
pub fn rebuild_surface(
    order: [usize; 2],
    count: [usize; 2],
    knots: [&[f64]; 2],
    cvs: &[f64],
    rational: bool,
    closed: [bool; 2],
    counts: [usize; 2],
    degrees: [usize; 2],
) -> Result<RebuiltSurface, String> {
    let (nu, pu) = normalize_counts(counts[0] as i64, degrees[0] as i64, false);
    let (nv, pv) = normalize_counts(counts[1] as i64, degrees[1] as i64, false);
    if closed[0] && nu < 3 {
        return Err("a closed U surface direction needs at least 3 points".into());
    }
    if closed[1] && nv < 3 {
        return Err("a closed V surface direction needs at least 3 points".into());
    }
    let cv: Vec<f64> = if rational {
        cvs.to_vec()
    } else {
        cvs.chunks_exact(4)
            .flat_map(|c| [c[0], c[1], c[2]])
            .collect()
    };
    let srf = crate::nurbs_record::SurfaceRecord {
        rational,
        order,
        count,
        knots: [knots[0].to_vec(), knots[1].to_vec()],
        cvs: cv,
    };
    match crate::fit::rebuild_surface_record(&srf, nu, pu, nv, pv, closed[0], closed[1]) {
        Ok((r, dev)) => {
            let h: Vec<f64> = r
                .cvs
                .chunks_exact(3)
                .flat_map(|c| [c[0], c[1], c[2], 1.0])
                .collect();
            Ok((r.order, r.count, r.knots, h, dev))
        }
        Err(-4) => Err("the rebuild fit is singular -- use fewer points".into()),
        Err(-5) => Err(format!(
            "a surface rebuild to {nu}x{nv} points is too large to solve -- use fewer points"
        )),
        Err(_) => Err("this surface NURBS record is not supported for rebuild".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A straight cubic rebuilt to 4 points / degree 3 stays on the line (deviation ~0);
    /// a quarter circle rebuilt to 6 points / degree 3 stays within 1e-3.
    #[test]
    fn rebuilds_lines_and_arcs() {
        let k = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let c = [
            0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0, 3.0, 0.0, 0.0, 1.0,
        ];
        let r = rebuild_curve(4, &k, &c, false, 4, 3, false, 0.001).unwrap();
        assert!(r.deviation < 1e-9, "{}", r.deviation);
        assert_eq!((r.order, r.cvs.len() / 4), (4, 4));
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let qk = [0.0, 0.0, 1.0, 1.0];
        let qc = [1.0, 0.0, 0.0, 1.0, w, w, 0.0, w, 0.0, 1.0, 0.0, 1.0];
        let r = rebuild_curve(3, &qk, &qc, true, 6, 3, false, 0.001).unwrap();
        assert!(r.deviation < 1e-3 && r.deviation > 0.0, "{}", r.deviation);
        assert_eq!(normalize_counts(2, 5, false), (6, 5));
        assert_eq!(normalize_counts(2, 5, true), (2, 1));
    }
}
