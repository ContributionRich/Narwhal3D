//! Exact Gauss-Legendre quadrature for untrimmed NURBS surface area and divergence-theorem
//! volume (with first moments and error estimates).
//!
//! Replaces the 64x64 triangulated parameter-grid fallback in `narwhal3d/analysis.py`.
//! Each knot span `[u_a, u_b] x [v_c, v_d]` of a 3-D NURBS surface `S(u, v)` is smooth, so
//! tensor-product Gauss-Legendre quadrature integrates:
//!
//! - Surface area: `A = ∬ |S_u x S_v| du dv`
//! - Signed divergence-theorem volume: `V = (sign / 3) ∬ S · (S_u x S_v) du dv`
//! - Surface area first moment: `M_A = ∬ S |S_u x S_v| du dv`
//! - Divergence-theorem volume first moment: `M_V = (sign / 4) ∬ S (S · (S_u x S_v)) du dv`
//!
//! where `sign = -1` when the face's orientation is reversed and `+1` otherwise.
//!
//! Each knot span is evaluated with paired Gauss-Legendre orders (`2` vs `4` for non-rational
//! bilinear faces, `8` vs `16` for curved or rational faces). If the paired difference on a
//! curved span exceeds the relative target (`1e-11`), the span is subdivided 2x2 up to
//! `MAX_SUBDIV_DEPTH` so steep rational or high-degree patches still converge with an honest
//! error bound.

use crate::nearest::{basis, basis_derivatives, region, separate, MAX_ORDER};
use crate::nurbs_record::{read_surface, SurfaceRecord, MAX_SURFACE_CVS};
use crate::nurbs_trim::span_index;
use crate::offset::knot_vector_is_valid;
use crate::planar_area::gauss_legendre;
use narwhal_detmath::DetMath;

const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const NOT_RECOGNISED: i32 = 1;

/// Number of `f64` values written to `out`:
/// `[area, area_err, signed_volume, volume_err, area_mom[3], area_mom_err[3], vol_mom[3], vol_mom_err[3]]`.
pub const RESULT_LEN: usize = 16;

const BILINEAR_LOW_ORDER: usize = 2;
const BILINEAR_HIGH_ORDER: usize = 4;
const CURVED_LOW_ORDER: usize = 8;
const CURVED_HIGH_ORDER: usize = 16;
const MAX_SUBDIV_DEPTH: usize = 4;
const SUBDIV_REL_TOL: f64 = 1e-11;
const STACK_ORDER_LIMIT: usize = 8;

pub(crate) type P3 = [f64; 3];

#[derive(Clone, Copy, Debug, Default)]
struct RawIntegrals {
    area: f64,
    signed_volume: f64,
    area_moment: P3,
    volume_moment: P3,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SurfaceMass {
    pub area: f64,
    pub area_err: f64,
    pub signed_volume: f64,
    pub volume_err: f64,
    pub area_moment: P3,
    pub area_moment_err: P3,
    pub volume_moment: P3,
    pub volume_moment_err: P3,
}

impl SurfaceMass {
    fn add_assign(&mut self, other: SurfaceMass) {
        self.area += other.area;
        self.area_err += other.area_err;
        self.signed_volume += other.signed_volume;
        self.volume_err += other.volume_err;
        for k in 0..3 {
            self.area_moment[k] += other.area_moment[k];
            self.area_moment_err[k] += other.area_moment_err[k];
            self.volume_moment[k] += other.volume_moment[k];
            self.volume_moment_err[k] += other.volume_moment_err[k];
        }
    }

    fn to_array(self) -> [f64; RESULT_LEN] {
        [
            self.area,
            self.area_err,
            self.signed_volume,
            self.volume_err,
            self.area_moment[0],
            self.area_moment[1],
            self.area_moment[2],
            self.area_moment_err[0],
            self.area_moment_err[1],
            self.area_moment_err[2],
            self.volume_moment[0],
            self.volume_moment[1],
            self.volume_moment[2],
            self.volume_moment_err[0],
            self.volume_moment_err[1],
            self.volume_moment_err[2],
        ]
    }

    fn all_finite(&self) -> bool {
        self.to_array().iter().all(|v| v.is_finite())
    }
}

pub(crate) fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub(crate) fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn norm(v: P3) -> f64 {
    dot(v, v).sqrt()
}

pub(crate) fn validate_surface(srf: &SurfaceRecord) -> bool {
    if (0..2).any(|d| !(2..=MAX_ORDER).contains(&srf.order[d]) || srf.count[d] < srf.order[d]) {
        return false;
    }
    let Some(total) = srf.count[0].checked_mul(srf.count[1]) else {
        return false;
    };
    if total == 0 || total > MAX_SURFACE_CVS {
        return false;
    }
    let cv_dim = if srf.rational { 4 } else { 3 };
    if srf.cvs.len() != total * cv_dim {
        return false;
    }
    if (0..2).any(|d| {
        srf.knots[d].len() != srf.count[d] + srf.order[d] - 2
            || !srf.knots[d].iter().all(|v| v.is_finite())
            || !knot_vector_is_valid(srf.order[d], srf.count[d], &srf.knots[d])
    }) {
        return false;
    }
    srf.cvs.iter().all(|v| v.is_finite())
}

/// Distinct knot breaks in `[t0, t1]` for one parameter direction.
pub(crate) fn knot_breaks(knots: &[f64], order: usize, count: usize) -> Vec<f64> {
    let t0 = knots[order - 2];
    let t1 = knots[count - 1];
    let span = t1 - t0;
    if !span.is_finite() || span <= 0.0 {
        return Vec::new();
    }
    let eps = span * 1e-12;
    let mut breaks = Vec::new();
    breaks.push(t0);
    let mut prev = t0;
    for &k in &knots[order - 1..count - 1] {
        if k > t0 + eps && k < t1 - eps && k - prev > eps {
            breaks.push(k);
            prev = k;
        }
    }
    breaks.push(t1);
    breaks
}

/// Evaluate `[S(u, v), S_u(u, v), S_v(u, v)]` for a 3-D NURBS surface.
///
/// Uses the exact rational quotient rule:
/// `S = A / W`, `S_u = (A_u - W_u * S) / W`, `S_v = (A_v - W_v * S) / W`.
#[allow(clippy::needless_range_loop)]
pub(crate) fn eval_surface_derivs(srf: &SurfaceRecord, u: f64, v: f64) -> Option<[P3; 3]> {
    let [o0, o1] = srf.order;
    let si = span_index(o0, srf.count[0], &srf.knots[0], u, 1, 0);
    let ti = span_index(o1, srf.count[1], &srf.knots[1], v, 1, 0);
    let k0 = &srf.knots[0][si..si + 2 * o0 - 2];
    let k1 = &srf.knots[1][ti..ti + 2 * o1 - 2];

    let mut stack0 = [0.0_f64; STACK_ORDER_LIMIT * STACK_ORDER_LIMIT];
    let mut stack1 = [0.0_f64; STACK_ORDER_LIMIT * STACK_ORDER_LIMIT];
    let mut heap0 = Vec::new();
    let mut heap1 = Vec::new();
    let n0: &mut [f64] = if o0 <= STACK_ORDER_LIMIT {
        &mut stack0[..o0 * o0]
    } else {
        heap0.resize(o0 * o0, 0.0);
        &mut heap0
    };
    let n1: &mut [f64] = if o1 <= STACK_ORDER_LIMIT {
        &mut stack1[..o1 * o1]
    } else {
        heap1.resize(o1 * o1, 0.0);
        &mut heap1
    };

    basis(o0, k0, u, n0);
    basis_derivatives(o0, k0, 1, n0);
    basis(o1, k1, v, n1);
    basis_derivatives(o1, k1, 1, n1);

    let cv_dim = if srf.rational { 4 } else { 3 };
    let count1 = srf.count[1];
    let mut p = [0.0_f64; 4];
    let mut pu = [0.0_f64; 4];
    let mut pv = [0.0_f64; 4];

    for j0 in 0..o0 {
        let b0 = n0[j0];
        let d0 = n0[j0 + o0];
        let row = (si + j0) * count1;
        for j1 in 0..o1 {
            let b1 = n1[j1];
            let d1 = n1[j1 + o1];
            let at = (row + ti + j1) * cv_dim;
            let cv = &srf.cvs[at..at + cv_dim];
            let c00 = b0 * b1;
            let c10 = d0 * b1;
            let c01 = b0 * d1;
            for k in 0..cv_dim {
                let x = cv[k];
                p[k] += c00 * x;
                pu[k] += c10 * x;
                pv[k] += c01 * x;
            }
        }
    }

    let (s, su, sv) = if srf.rational {
        let w = p[3];
        if !w.is_finite() || w == 0.0 {
            return None;
        }
        let inv_w = 1.0 / w;
        let s = [p[0] * inv_w, p[1] * inv_w, p[2] * inv_w];
        let wu = pu[3];
        let wv = pv[3];
        let su = [
            (pu[0] - wu * s[0]) * inv_w,
            (pu[1] - wu * s[1]) * inv_w,
            (pu[2] - wu * s[2]) * inv_w,
        ];
        let sv = [
            (pv[0] - wv * s[0]) * inv_w,
            (pv[1] - wv * s[1]) * inv_w,
            (pv[2] - wv * s[2]) * inv_w,
        ];
        (s, su, sv)
    } else {
        (
            [p[0], p[1], p[2]],
            [pu[0], pu[1], pu[2]],
            [pv[0], pv[1], pv[2]],
        )
    };

    if !s.iter().chain(&su).chain(&sv).all(|x| x.is_finite()) {
        return None;
    }
    Some([s, su, sv])
}

/// Tensor-product Gauss-Legendre integral over `[u0, u1] x [v0, v1]`.
fn quad_rect(
    srf: &SurfaceRecord,
    u_span: (f64, f64),
    v_span: (f64, f64),
    sign: f64,
    nodes: &[f64],
    weights: &[f64],
) -> Option<RawIntegrals> {
    let (u0, u1) = u_span;
    let (v0, v1) = v_span;
    let hu = 0.5 * (u1 - u0);
    let mu = 0.5 * (u0 + u1);
    let hv = 0.5 * (v1 - v0);
    let mv = 0.5 * (v0 + v1);
    let jac = hu * hv;
    let mut acc = RawIntegrals::default();

    for (&xu, &wu) in nodes.iter().zip(weights) {
        let u = mu + hu * xu;
        for (&xv, &wv) in nodes.iter().zip(weights) {
            let v = mv + hv * xv;
            let [p, su, sv] = eval_surface_derivs(srf, u, v)?;
            let n = cross(su, sv);
            let w = wu * wv;
            let da = norm(n);
            let s_dot_n = sign * dot(p, n);

            let w_da = w * da;
            acc.area += w_da;
            acc.signed_volume += w * s_dot_n;
            for (k, &pk) in p.iter().enumerate() {
                acc.area_moment[k] += w_da * pk;
                acc.volume_moment[k] += w * s_dot_n * pk;
            }
        }
    }

    acc.area *= jac;
    acc.signed_volume *= jac / 3.0;
    for k in 0..3 {
        acc.area_moment[k] *= jac;
        acc.volume_moment[k] *= jac / 4.0;
    }
    Some(acc)
}

#[allow(clippy::too_many_arguments)]
fn integrate_rect(
    srf: &SurfaceRecord,
    u0: f64,
    u1: f64,
    v0: f64,
    v1: f64,
    sign: f64,
    lo_rule: (&[f64], &[f64]),
    hi_rule: (&[f64], &[f64]),
    depth: usize,
    allow_subdiv: bool,
) -> Option<SurfaceMass> {
    let lo = quad_rect(srf, (u0, u1), (v0, v1), sign, lo_rule.0, lo_rule.1)?;
    let hi = quad_rect(srf, (u0, u1), (v0, v1), sign, hi_rule.0, hi_rule.1)?;

    let area_diff = (hi.area - lo.area).abs();
    let vol_diff = (hi.signed_volume - lo.signed_volume).abs();

    if allow_subdiv && depth < MAX_SUBDIV_DEPTH {
        let area_bad = area_diff > SUBDIV_REL_TOL * hi.area.abs().max(1.0);
        let vol_bad = vol_diff > SUBDIV_REL_TOL * hi.signed_volume.abs().max(1.0);
        if area_bad || vol_bad {
            let um = 0.5 * (u0 + u1);
            let vm = 0.5 * (v0 + v1);
            let mut total = SurfaceMass::default();
            for &(ua, ub) in &[(u0, um), (um, u1)] {
                for &(va, vb) in &[(v0, vm), (vm, v1)] {
                    total.add_assign(integrate_rect(
                        srf,
                        ua,
                        ub,
                        va,
                        vb,
                        sign,
                        lo_rule,
                        hi_rule,
                        depth + 1,
                        true,
                    )?);
                }
            }
            return Some(total);
        }
    }

    let area_err = area_diff.max(hi.area.abs() * 1e-14);
    let volume_err = vol_diff.max(hi.signed_volume.abs() * 1e-14);
    let mut area_moment_err = [0.0; 3];
    let mut volume_moment_err = [0.0; 3];
    for k in 0..3 {
        area_moment_err[k] = (hi.area_moment[k] - lo.area_moment[k])
            .abs()
            .max(hi.area_moment[k].abs() * 1e-14);
        volume_moment_err[k] = (hi.volume_moment[k] - lo.volume_moment[k])
            .abs()
            .max(hi.volume_moment[k].abs() * 1e-14);
    }

    Some(SurfaceMass {
        area: hi.area,
        area_err,
        signed_volume: hi.signed_volume,
        volume_err,
        area_moment: hi.area_moment,
        area_moment_err,
        volume_moment: hi.volume_moment,
        volume_moment_err,
    })
}

pub(crate) fn integrate_surface(
    srf: &SurfaceRecord,
    orientation_reversed: bool,
) -> Option<SurfaceMass> {
    if !validate_surface(srf) {
        return None;
    }
    let u_breaks = knot_breaks(&srf.knots[0], srf.order[0], srf.count[0]);
    let v_breaks = knot_breaks(&srf.knots[1], srf.order[1], srf.count[1]);
    if u_breaks.len() < 2 || v_breaks.len() < 2 {
        return None;
    }

    let bilinear = srf.order[0] <= 2 && srf.order[1] <= 2 && !srf.rational;
    let (lo_n, hi_n) = if bilinear {
        (BILINEAR_LOW_ORDER, BILINEAR_HIGH_ORDER)
    } else {
        (CURVED_LOW_ORDER, CURVED_HIGH_ORDER)
    };
    let (lo_nodes, lo_weights) = gauss_legendre(lo_n);
    let (hi_nodes, hi_weights) = gauss_legendre(hi_n);
    let sign = if orientation_reversed { -1.0 } else { 1.0 };

    let mut total = SurfaceMass::default();
    for u_span in u_breaks.windows(2) {
        for v_span in v_breaks.windows(2) {
            total.add_assign(integrate_rect(
                srf,
                u_span[0],
                u_span[1],
                v_span[0],
                v_span[1],
                sign,
                (&lo_nodes, &lo_weights),
                (&hi_nodes, &hi_weights),
                0,
                !bilinear,
            )?);
        }
    }
    if !total.all_finite() {
        return None;
    }
    Some(total)
}

/// Integrate an untrimmed 3-D NURBS surface from explicit control net, knots, and weights.
///
/// `cvs` holds `cv_u_count * cv_v_count * (if rational == 1 { 4 } else { 3 })` doubles in
/// row-major `(i * cv_v_count + j)` order; when `rational == 1`, each CV is homogeneous
/// `(w*x, w*y, w*z, w)`.
///
/// Writes [`RESULT_LEN`] (16) doubles to `out`:
/// `[area, area_err, signed_volume, volume_err, area_mom[3], area_mom_err[3], vol_mom[3], vol_mom_err[3]]`.
///
/// # Safety
/// Every input pointer must be readable for its element count, and `out` must be writable
/// for `RESULT_LEN` doubles.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_nurbs_surface_mass_v1(
    order_u: usize,
    order_v: usize,
    knots_u: *const f64,
    knot_u_count: usize,
    knots_v: *const f64,
    knot_v_count: usize,
    cvs: *const f64,
    cv_u_count: usize,
    cv_v_count: usize,
    rational: u8,
    orientation_reversed: u8,
    out: *mut f64,
) -> i32 {
    if rational > 1 || orientation_reversed > 1 {
        return ERR_INPUT;
    }
    if !(2..=MAX_ORDER).contains(&order_u)
        || !(2..=MAX_ORDER).contains(&order_v)
        || cv_u_count < order_u
        || cv_v_count < order_v
    {
        return ERR_INPUT;
    }
    let Some(total_cvs) = cv_u_count.checked_mul(cv_v_count) else {
        return ERR_INPUT;
    };
    if total_cvs > MAX_SURFACE_CVS {
        return ERR_INPUT;
    }
    if knot_u_count != cv_u_count + order_u - 2 || knot_v_count != cv_v_count + order_v - 2 {
        return ERR_INPUT;
    }
    let cv_dim = if rational == 1 { 4 } else { 3 };
    let Some(cv_len) = total_cvs.checked_mul(cv_dim) else {
        return ERR_INPUT;
    };
    let (Some(kur), Some(kvr), Some(cvr), Some(or)) = (
        region(knots_u, knot_u_count),
        region(knots_v, knot_v_count),
        region(cvs, cv_len),
        region(out.cast_const(), RESULT_LEN),
    ) else {
        return ERR_NULL;
    };
    if out.is_null()
        || !crate::raw_span_is_valid(out.cast_const(), RESULT_LEN)
        || !separate(&[kur, kvr, cvr], &[or])
    {
        return ERR_NULL;
    }
    let (Some(ku), Some(kv), Some(cv_slice)) = (
        unsafe { crate::checked_slice(knots_u, knot_u_count) },
        unsafe { crate::checked_slice(knots_v, knot_v_count) },
        unsafe { crate::checked_slice(cvs, cv_len) },
    ) else {
        return ERR_NULL;
    };
    let srf = SurfaceRecord {
        rational: rational == 1,
        order: [order_u, order_v],
        count: [cv_u_count, cv_v_count],
        knots: [ku.to_vec(), kv.to_vec()],
        cvs: cv_slice.to_vec(),
    };
    let Some(mass) = integrate_surface(&srf, orientation_reversed == 1) else {
        return ERR_INPUT;
    };
    let values = mass.to_array();
    unsafe {
        std::ptr::copy_nonoverlapping(values.as_ptr(), out, RESULT_LEN);
    }
    0
}

/// Integrate an untrimmed 3-D NURBS surface from an encoded openNURBS `ON_NurbsSurface` record.
///
/// Returns `0` on success, `1` (`NOT_RECOGNISED`) if the record is not recognised by
/// `nurbs_record::read_surface`, `-1` for null/invalid pointers, or `-2` for invalid input.
///
/// # Safety
/// `record` must be readable for `record_len` bytes, and `out` must be writable for
/// `RESULT_LEN` doubles.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_nurbs_surface_mass_record_v1(
    record: *const u8,
    record_len: usize,
    orientation_reversed: u8,
    out: *mut f64,
) -> i32 {
    if orientation_reversed > 1 {
        return ERR_INPUT;
    }
    let (Some(rr), Some(or)) = (
        region(record, record_len),
        region(out.cast_const(), RESULT_LEN),
    ) else {
        return ERR_NULL;
    };
    if out.is_null()
        || !crate::raw_span_is_valid(out.cast_const(), RESULT_LEN)
        || !separate(&[rr], &[or])
    {
        return ERR_NULL;
    }
    let Some(rec) = (unsafe { crate::checked_slice(record, record_len) }) else {
        return ERR_NULL;
    };
    let Some(srf) = read_surface(rec) else {
        return NOT_RECOGNISED;
    };
    let Some(mass) = integrate_surface(&srf, orientation_reversed == 1) else {
        return ERR_INPUT;
    };
    let values = mass.to_array();
    unsafe {
        std::ptr::copy_nonoverlapping(values.as_ptr(), out, RESULT_LEN);
    }
    0
}

/// Doubles [`narwhal_pure_core_surface_mass_total_v1`] writes.
pub const TOTAL_LEN: usize = 8;
/// The faces together enclose or cover nothing, so they have no centroid.
const NO_MASS: i32 = 3;

/// `[mass, mass_err, centroid, centroid_err]` of all `faces`: their area, or with `solid`
/// the volume they enclose. The centroid is NaN when the mass is not positive.
fn total_mass(faces: &[[f64; RESULT_LEN]], solid: bool) -> [f64; TOTAL_LEN] {
    // Volume's mass, error and moments follow area's in each face's row.
    let (scalar, moment) = if solid { (2, 10) } else { (0, 4) };
    let sum = |k: usize| faces.iter().fold(0.0, |acc, f| acc + f[k]);
    let signed: f64 = sum(scalar);
    let mass = signed.abs();
    let err = sum(scalar + 1).max(mass * 1e-14);
    let mut out = [f64::NAN; TOTAL_LEN];
    (out[0], out[1]) = (mass, err);
    if mass > 0.0 {
        let size = if solid {
            mass.dpowf(1.0 / 3.0)
        } else {
            mass.sqrt()
        };
        for k in 0..3 {
            let c = sum(moment + k) / signed;
            out[2 + k] = c;
            out[5 + k] = ((sum(moment + 3 + k) + c.abs() * err) / mass).max(size * 1e-12);
        }
    }
    out
}

/// Total the [`RESULT_LEN`]-double rows of `face_count` faces: their area, or with `solid` 1
/// the volume they enclose, with its centroid and first-order errors.
///
/// Writes `[mass, mass_err, cx, cy, cz, cx_err, cy_err, cz_err]` and returns 0; NO_MASS (3)
/// when the mass is not positive (then the six centroid values are NaN); ERR_INPUT (-2) for
/// a bad flag or a value that is not finite; ERR_NULL (-1) for a bad pointer or overlapping
/// buffers. Nothing is written on an error.
///
/// # Safety
/// `faces` must be readable for `16 * face_count` doubles and `out` writable for 8, apart.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_surface_mass_total_v1(
    faces: *const f64,
    face_count: usize,
    solid: u8,
    out: *mut f64,
) -> i32 {
    let Some(len) = face_count.checked_mul(RESULT_LEN) else {
        return ERR_NULL;
    };
    if out.is_null()
        || !crate::raw_span_is_valid(faces, len)
        || !crate::raw_span_is_valid(out.cast_const(), TOTAL_LEN)
    {
        return ERR_NULL;
    }
    let (a, b) = (faces as usize, out as usize);
    let size = std::mem::size_of::<f64>();
    if len > 0 && a < b + TOTAL_LEN * size && b < a + len * size {
        return ERR_NULL;
    }
    let Some(values) = (unsafe { crate::checked_slice(faces, len) }) else {
        return ERR_NULL;
    };
    if solid > 1 || !values.iter().all(|v| v.is_finite()) {
        return ERR_INPUT;
    }
    let rows: Vec<[f64; RESULT_LEN]> = values
        .chunks_exact(RESULT_LEN)
        .map(|c| std::array::from_fn(|i| c[i]))
        .collect();
    let total = total_mass(&rows, solid == 1);
    if !total[0].is_finite() || !total[1].is_finite() {
        return ERR_INPUT;
    }
    // Safety: `out` is valid for 8 doubles and apart from `faces`.
    unsafe { std::ptr::copy_nonoverlapping(total.as_ptr(), out, TOTAL_LEN) };
    if total[0] > 0.0 {
        0
    } else {
        NO_MASS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{FRAC_1_SQRT_2, PI};

    /// Exact rational NURBS full sphere of radius `r` centred at `origin` (degree 2 x 2,
    /// 9 x 5 control net, openNURBS knot convention).
    fn rational_sphere(origin: P3, r: f64) -> SurfaceRecord {
        let s = FRAC_1_SQRT_2;
        // 9-point full circle in XY: (cos, sin, weight)
        let circle: [(f64, f64, f64); 9] = [
            (1.0, 0.0, 1.0),
            (1.0, 1.0, s),
            (0.0, 1.0, 1.0),
            (-1.0, 1.0, s),
            (-1.0, 0.0, 1.0),
            (-1.0, -1.0, s),
            (0.0, -1.0, 1.0),
            (1.0, -1.0, s),
            (1.0, 0.0, 1.0),
        ];
        // 5-point meridian from south pole (0, -r) through equator (r, 0) to north pole (0, +r)
        let meridian: [(f64, f64, f64); 5] = [
            (0.0, -1.0, 1.0),
            (1.0, -1.0, s),
            (1.0, 0.0, 1.0),
            (1.0, 1.0, s),
            (0.0, 1.0, 1.0),
        ];
        let mut cvs = Vec::with_capacity(9 * 5 * 4);
        for &(cx, cy, wu) in &circle {
            for &(mr, mz, wv) in &meridian {
                let w = wu * wv;
                let x = origin[0] + r * mr * cx;
                let y = origin[1] + r * mr * cy;
                let z = origin[2] + r * mz;
                cvs.extend_from_slice(&[x * w, y * w, z * w, w]);
            }
        }
        SurfaceRecord {
            rational: true,
            order: [3, 3],
            count: [9, 5],
            knots: [
                vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
                vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0],
            ],
            cvs,
        }
    }

    /// Exact rational NURBS cylinder wall (loft of two circles of radius `r` at `z = 0` and
    /// `z = h`, degree 2 x 1, 9 x 2 control net).
    fn rational_cylinder_wall(r: f64, h: f64) -> SurfaceRecord {
        let s = FRAC_1_SQRT_2;
        let circle: [(f64, f64, f64); 9] = [
            (1.0, 0.0, 1.0),
            (1.0, 1.0, s),
            (0.0, 1.0, 1.0),
            (-1.0, 1.0, s),
            (-1.0, 0.0, 1.0),
            (-1.0, -1.0, s),
            (0.0, -1.0, 1.0),
            (1.0, -1.0, s),
            (1.0, 0.0, 1.0),
        ];
        let mut cvs = Vec::with_capacity(9 * 2 * 4);
        for &(cx, cy, w) in &circle {
            let x = r * cx;
            let y = r * cy;
            cvs.extend_from_slice(&[x * w, y * w, 0.0, w]);
            cvs.extend_from_slice(&[x * w, y * w, h * w, w]);
        }
        SurfaceRecord {
            rational: true,
            order: [3, 2],
            count: [9, 2],
            knots: [
                vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
                vec![0.0, 1.0],
            ],
            cvs,
        }
    }

    fn bilinear_quad(p00: P3, p10: P3, p01: P3, p11: P3) -> SurfaceRecord {
        let mut cvs = Vec::with_capacity(12);
        cvs.extend_from_slice(&p00);
        cvs.extend_from_slice(&p01);
        cvs.extend_from_slice(&p10);
        cvs.extend_from_slice(&p11);
        SurfaceRecord {
            rational: false,
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
            cvs,
        }
    }

    #[test]
    fn rational_sphere_area_and_volume_match_closed_forms_within_1e_10() {
        let r = 5.0;
        let sphere = rational_sphere([1.0, -2.0, 3.0], r);
        let mass = integrate_surface(&sphere, false).unwrap();
        let exact_area = 4.0 * PI * r * r;
        let exact_vol = (4.0 / 3.0) * PI * r * r * r;

        let area_rel = (mass.area - exact_area).abs() / exact_area;
        let vol_rel = (mass.signed_volume.abs() - exact_vol).abs() / exact_vol;
        assert!(
            area_rel < 1e-10,
            "sphere area rel err {area_rel:.3e} (got {}, want {exact_area})",
            mass.area
        );
        assert!(
            vol_rel < 1e-10,
            "sphere volume rel err {vol_rel:.3e} (got {}, want {exact_vol})",
            mass.signed_volume.abs()
        );
        assert!(mass.area_err < 1e-10 * exact_area);
        assert!(mass.volume_err < 1e-10 * exact_vol);

        // Centroids match the translated centre (1, -2, 3)
        for (k, &want) in [1.0, -2.0, 3.0].iter().enumerate() {
            let ac = mass.area_moment[k] / mass.area;
            let vc = mass.volume_moment[k] / mass.signed_volume;
            assert!((ac - want).abs() < 1e-10, "area centroid[{k}]={ac}");
            assert!((vc - want).abs() < 1e-10, "vol centroid[{k}]={vc}");
        }
    }

    #[test]
    fn rational_cylinder_loft_area_matches_100_pi_within_1e_10() {
        let cyl = rational_cylinder_wall(5.0, 10.0);
        let mass = integrate_surface(&cyl, false).unwrap();
        let exact_area = 100.0 * PI;
        let rel = (mass.area - exact_area).abs() / exact_area;
        assert!(
            rel < 1e-10,
            "cylinder area rel err {rel:.3e} (got {}, want {exact_area})",
            mass.area
        );
        assert!(mass.area_err < 1e-10 * exact_area);
        assert!((mass.area_moment[2] / mass.area - 5.0).abs() < 1e-10);
    }

    #[test]
    fn box_six_faces_exact_area_volume_and_orientation_sign() {
        // [0, 2] x [0, 3] x [0, 4]: area = 2*(6+8+12) = 52, volume = 24
        let faces = [
            // z = 0 (outward -Z)
            bilinear_quad(
                [0.0, 0.0, 0.0],
                [0.0, 3.0, 0.0],
                [2.0, 0.0, 0.0],
                [2.0, 3.0, 0.0],
            ),
            // z = 4 (outward +Z)
            bilinear_quad(
                [0.0, 0.0, 4.0],
                [2.0, 0.0, 4.0],
                [0.0, 3.0, 4.0],
                [2.0, 3.0, 4.0],
            ),
            // y = 0 (outward -Y)
            bilinear_quad(
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [0.0, 0.0, 4.0],
                [2.0, 0.0, 4.0],
            ),
            // y = 3 (outward +Y)
            bilinear_quad(
                [0.0, 3.0, 0.0],
                [0.0, 3.0, 4.0],
                [2.0, 3.0, 0.0],
                [2.0, 3.0, 4.0],
            ),
            // x = 0 (outward -X)
            bilinear_quad(
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 4.0],
                [0.0, 3.0, 0.0],
                [0.0, 3.0, 4.0],
            ),
            // x = 2 (outward +X)
            bilinear_quad(
                [2.0, 0.0, 0.0],
                [2.0, 3.0, 0.0],
                [2.0, 0.0, 4.0],
                [2.0, 3.0, 4.0],
            ),
        ];
        let mut total = SurfaceMass::default();
        for f in &faces {
            total.add_assign(integrate_surface(f, false).unwrap());
        }
        assert!((total.area - 52.0).abs() < 1e-12);
        assert!((total.signed_volume - 24.0).abs() < 1e-12);

        // Orientation reversal flips signed volume sign while keeping positive area
        let rev = integrate_surface(&faces[1], true).unwrap();
        let fwd = integrate_surface(&faces[1], false).unwrap();
        assert!((rev.area - fwd.area).abs() < 1e-12);
        assert!((rev.signed_volume + fwd.signed_volume).abs() < 1e-12);
    }

    #[test]
    fn c_abi_explicit_export_matches_and_rejects_bad_inputs_without_writing_out() {
        let cyl = rational_cylinder_wall(5.0, 10.0);
        let mut out = [f64::NAN; RESULT_LEN];
        let code = unsafe {
            narwhal_pure_core_nurbs_surface_mass_v1(
                cyl.order[0],
                cyl.order[1],
                cyl.knots[0].as_ptr(),
                cyl.knots[0].len(),
                cyl.knots[1].as_ptr(),
                cyl.knots[1].len(),
                cyl.cvs.as_ptr(),
                cyl.count[0],
                cyl.count[1],
                1,
                0,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(code, 0);
        assert!((out[0] - 100.0 * PI).abs() / (100.0 * PI) < 1e-10);

        // Null pointer refused without touching sentinel output
        let mut sentinel = [42.0; RESULT_LEN];
        let bad = unsafe {
            narwhal_pure_core_nurbs_surface_mass_v1(
                3,
                2,
                std::ptr::null(),
                cyl.knots[0].len(),
                cyl.knots[1].as_ptr(),
                cyl.knots[1].len(),
                cyl.cvs.as_ptr(),
                cyl.count[0],
                cyl.count[1],
                1,
                0,
                sentinel.as_mut_ptr(),
            )
        };
        assert_eq!(bad, ERR_NULL);
        assert!(sentinel.iter().all(|&x| x == 42.0));

        // Bad rational flag refused
        let bad_rat = unsafe {
            narwhal_pure_core_nurbs_surface_mass_v1(
                cyl.order[0],
                cyl.order[1],
                cyl.knots[0].as_ptr(),
                cyl.knots[0].len(),
                cyl.knots[1].as_ptr(),
                cyl.knots[1].len(),
                cyl.cvs.as_ptr(),
                cyl.count[0],
                cyl.count[1],
                2,
                0,
                sentinel.as_mut_ptr(),
            )
        };
        assert_eq!(bad_rat, ERR_INPUT);
        assert!(sentinel.iter().all(|&x| x == 42.0));

        // Bad record returns NOT_RECOGNISED without touching output
        let junk = [0u8; 8];
        let bad_rec = unsafe {
            narwhal_pure_core_nurbs_surface_mass_record_v1(
                junk.as_ptr(),
                junk.len(),
                0,
                sentinel.as_mut_ptr(),
            )
        };
        assert_eq!(bad_rec, NOT_RECOGNISED);
        assert!(sentinel.iter().all(|&x| x == 42.0));
    }

    #[test]
    fn c_abi_rejects_overlapping_input_and_output_without_writing() {
        let mut cyl = rational_cylinder_wall(5.0, 10.0);
        let original_cvs = cyl.cvs.clone();
        // Overlap `out` with `cvs`
        let overlap_cvs = unsafe {
            narwhal_pure_core_nurbs_surface_mass_v1(
                cyl.order[0],
                cyl.order[1],
                cyl.knots[0].as_ptr(),
                cyl.knots[0].len(),
                cyl.knots[1].as_ptr(),
                cyl.knots[1].len(),
                cyl.cvs.as_ptr(),
                cyl.count[0],
                cyl.count[1],
                1,
                0,
                cyl.cvs.as_mut_ptr(),
            )
        };
        assert_eq!(overlap_cvs, ERR_NULL);
        assert_eq!(cyl.cvs, original_cvs);

        // Overlap `out` with `knots_u`
        let mut big_ku = cyl.knots[0].clone();
        big_ku.resize(RESULT_LEN, 99.0);
        let original_ku = big_ku.clone();
        let overlap_ku = unsafe {
            narwhal_pure_core_nurbs_surface_mass_v1(
                cyl.order[0],
                cyl.order[1],
                big_ku.as_ptr(),
                cyl.knots[0].len(),
                cyl.knots[1].as_ptr(),
                cyl.knots[1].len(),
                cyl.cvs.as_ptr(),
                cyl.count[0],
                cyl.count[1],
                1,
                0,
                big_ku.as_mut_ptr(),
            )
        };
        assert_eq!(overlap_ku, ERR_NULL);
        assert_eq!(big_ku, original_ku);

        // Overlap `out` with `record` in the record export
        let mut buf = [7.0_f64; RESULT_LEN];
        let original_buf = buf;
        let overlap_rec = unsafe {
            narwhal_pure_core_nurbs_surface_mass_record_v1(
                buf.as_ptr().cast::<u8>(),
                std::mem::size_of_val(&buf),
                0,
                buf.as_mut_ptr(),
            )
        };
        assert_eq!(overlap_rec, ERR_NULL);
        assert_eq!(buf, original_buf);
    }

    /// A bilinear face with the corners `p00, p01, p10, p11`.
    fn face(corners: [P3; 4]) -> [f64; RESULT_LEN] {
        let mut out = [0.0; RESULT_LEN];
        let k = [0.0, 1.0];
        let cvs = corners.concat();
        let (k, cvs) = (k.as_ptr(), cvs.as_ptr());
        let code = unsafe {
            narwhal_pure_core_nurbs_surface_mass_v1(
                2,
                2,
                k,
                2,
                k,
                2,
                cvs,
                2,
                2,
                0,
                0,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(code, 0);
        out
    }

    #[test]
    fn faces_total_to_the_hand_worked_area_volume_and_centroids() {
        // A 2 x 3 rectangle at x = 0..2, y = 0..3 and a 1 x 1 one at x = 10..11, y = 0..1,
        // both at z = 4: area 7, centroid ((6 * 1 + 10.5) / 7, (6 * 1.5 + 0.5) / 7, 4).
        let rect = |x0: f64, x1: f64, y1: f64| {
            face([[x0, 0.0, 4.0], [x0, y1, 4.0], [x1, 0.0, 4.0], [x1, y1, 4.0]])
        };
        let near = |got: &[f64], want: &[f64]| {
            assert_eq!(got.len(), want.len());
            assert!(
                got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-12),
                "{got:?} {want:?}"
            );
        };
        let two = [rect(0.0, 2.0, 3.0), rect(10.0, 11.0, 1.0)];
        let t = total_mass(&two, false);
        near(
            &[t[0], t[2], t[3], t[4]],
            &[7.0, 16.5 / 7.0, 9.5 / 7.0, 4.0],
        );
        // The six outward faces of the box 0..2 x 0..3 x 0..4 enclose 24 about (1, 1.5, 2).
        let c = |i: usize| {
            [
                [0.0, 2.0][i & 1],
                [0.0, 3.0][(i >> 1) & 1],
                [0.0, 4.0][i >> 2],
            ]
        };
        let sides = [
            [0, 2, 1, 3],
            [4, 5, 6, 7],
            [0, 1, 4, 5],
            [2, 6, 3, 7],
            [0, 4, 2, 6],
            [1, 3, 5, 7],
        ];
        let box_faces = sides.map(|s| face(s.map(c)));
        let v = total_mass(&box_faces, true);
        near(&[v[0], v[2], v[3], v[4]], &[24.0, 1.0, 1.5, 2.0]);
        near(&total_mass(&box_faces, false)[..1], &[52.0]);
    }

    #[test]
    fn a_total_carries_errors_and_refuses_bad_input_untouched() {
        // Two faces of area 3 and 1 with errors 0.1 and 0.3, moments (6, 0, 0) and (2, 0, 0)
        // with errors 0.2: centroid x = 2, error (0.4 + 2 * 0.4) / 4.
        let mut rows = [[0.0; RESULT_LEN]; 2];
        (rows[0][0], rows[0][1], rows[0][4], rows[0][7]) = (3.0, 0.1, 6.0, 0.2);
        (rows[1][0], rows[1][1], rows[1][4], rows[1][7]) = (1.0, 0.3, 2.0, 0.2);
        let call = narwhal_pure_core_surface_mass_total_v1;
        let mut out = [std::mem::MaybeUninit::<f64>::uninit(); TOTAL_LEN];
        let mut rows = rows.concat();
        let p = rows.as_ptr();
        assert_eq!(unsafe { call(p, 2, 0, out.as_mut_ptr().cast()) }, 0);
        let got = out.map(|v| unsafe { v.assume_init() });
        for (k, want) in [(0, 4.0), (1, 0.4), (2, 2.0), (5, 0.3), (3, 0.0)] {
            assert!((got[k] - want).abs() < 1e-15, "{k}: {got:?}");
        }
        let mut out = [7.0; TOTAL_LEN];
        let q = out.as_mut_ptr();
        unsafe {
            assert_eq!(call(p, 2, 2, q), ERR_INPUT);
            assert_eq!(call(p, 2, 0, std::ptr::null_mut()), ERR_NULL);
            assert_eq!(call(std::ptr::null(), 2, 0, q), ERR_NULL);
            assert_eq!(call(p, usize::MAX, 0, q), ERR_NULL);
            assert_eq!(call(p, 2, 0, p.add(20).cast_mut()), ERR_NULL);
        }
        rows[0] = f64::NAN;
        assert_eq!(unsafe { call(rows.as_ptr(), 2, 0, q) }, ERR_INPUT);
        assert_eq!(out, [7.0; TOTAL_LEN]);
        // No faces: no area and no centroid.
        assert_eq!(unsafe { call(std::ptr::null(), 0, 0, q) }, NO_MASS);
        assert!(out[..2] == [0.0, 0.0] && out[2..].iter().all(|v| v.is_nan()));
    }
}
