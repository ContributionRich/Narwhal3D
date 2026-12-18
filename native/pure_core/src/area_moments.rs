//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact area moments of inertia, principal moments and axes, and radii of gyration
//! for 3-D NURBS/analytic surfaces, closed planar curves, and triangle meshes.
//!
//! - Untrimmed 3-D NURBS surfaces (single or multi-face polysurfaces): exact
//!   tensor-product Gauss-Legendre quadrature per knot span (`2` vs `4` for bilinear
//!   non-rational faces, `8` vs `16` with adaptive 2x2 subdivision up to depth 4 for
//!   curved or rational faces), reusing `surface_mass` evaluators.
//! - Closed planar curves: exact Green's theorem contour integration with paired
//!   `12` vs `24` Gauss-Legendre quadrature per knot span (with adaptive bisection up to
//!   depth 4) in the fitted Newell plane, embedded into 3-D.
//! - Triangle meshes: exact closed-form quadratic integration over every triangle
//!   (`∫_T (r_a - c_a)(r_b - c_b) dA = (A_t / 12) sum_{k=0..2} d_{k,a} d_{k,b}`).
//!
//! Every part is integrated in local shifted coordinates before combining via the exact
//! parallel-axis theorem so objects translated far from the world origin retain full
//! floating-point precision in centroidal moments, principal axes, and radii of gyration.

use crate::detmath::DetMath;
use crate::nearest::{basis, region, separate, Nurbs, MAX_ORDER};
use crate::nurbs_record::{read, read_surface, SurfaceRecord, MAX_SURFACE_CVS};
use crate::nurbs_trim::span_index;
use crate::offset::knot_vector_is_valid;
use crate::planar_area::{gauss_legendre, newell_plane};
use crate::surface_mass::{eval_surface_derivs, validate_surface};

pub const OK: i32 = 0;
pub const ERR_NULL: i32 = -1;
pub const ERR_INPUT: i32 = -2;
pub const NOT_RECOGNISED: i32 = 1;
pub const NO_REGION: i32 = 3;

/// Maximum record count across C ABI staging/input paths.
pub const MAX_TOTAL_RECORDS: usize = 65_536;

/// Maximum supported B-spline order.
pub const MAX_SPLINE_ORDER: usize = MAX_ORDER;

/// Number of `f64` values written by the C ABI area moments exports.
pub const RESULT_LEN: usize = 78;

const BILINEAR_LOW_ORDER: usize = 2;
const BILINEAR_HIGH_ORDER: usize = 4;
const CURVED_LOW_ORDER: usize = 8;
const CURVED_HIGH_ORDER: usize = 16;
const CURVE_LOW_ORDER: usize = 12;
const CURVE_HIGH_ORDER: usize = 24;
const MAX_SUBDIV_DEPTH: usize = 40;
const MAX_SURFACE_CELLS: usize = 4096;
const MAX_CURVE_SPANS: usize = 2048;
const SUBDIV_REL_TOL: f64 = 1e-11;
const WEIGHT_RATIO_SPLIT_LIMIT: f64 = 8.0;
const MAX_KNOTS: usize = 1 << 16;
const JACOBI_SWEEPS: usize = 64;

pub type P3 = [f64; 3];

/// Error returned by pure-Rust area moments computations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AreaMomentsError {
    InvalidInput(&'static str),
    NoRegion(&'static str),
    NonConvergent(&'static str),
    NonFinite,
    LimitExceeded,
}

impl AreaMomentsError {
    pub fn message(&self) -> &'static str {
        match self {
            Self::InvalidInput(msg) | Self::NoRegion(msg) | Self::NonConvergent(msg) => msg,
            Self::NonFinite => "area moments computation produced non-finite values",
            Self::LimitExceeded => "input exceeds maximum supported record limit",
        }
    }
}

/// Exact 3-D NURBS surface specification for area moments computation.
#[derive(Clone, Debug, PartialEq)]
pub struct NurbsSurfaceSpec {
    pub rational: bool,
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub knots: [Vec<f64>; 2],
    /// Control points `(i, j)` in row-major `(i * count[1] + j)` order;
    /// 4 doubles per CV `(w*x, w*y, w*z, w)` if `rational`, else 3 doubles `(x, y, z)`.
    pub cvs: Vec<f64>,
}

impl NurbsSurfaceSpec {
    fn to_record(&self) -> SurfaceRecord {
        SurfaceRecord {
            rational: self.rational,
            order: self.order,
            count: self.count,
            knots: self.knots.clone(),
            cvs: self.cvs.clone(),
        }
    }
}

/// Exact 3-D NURBS curve specification for closed planar area moments.
#[derive(Clone, Debug, PartialEq)]
pub struct NurbsCurveSpec {
    pub rational: bool,
    pub order: usize,
    pub knots: Vec<f64>,
    /// 4 doubles per CV `(w*x, w*y, w*z, w)` if `rational`, else 3 doubles `(x, y, z)`.
    pub cvs: Vec<f64>,
}

/// Complete area moments report with per-value error estimates.
///
/// Tensor conventions:
/// - `*_moments`: `[Ixx, Iyy, Izz]` where `Ixx = ∫ (y^2 + z^2) dA`, etc.
/// - `*_products`: `[Ixy, Iyz, Izx]` where `Ixy = ∫ x y dA`, etc.
/// - Principal axes are orthonormal right-handed eigenvectors of the centroidal
///   inertia matrix `J_c` with diagonal `Ixx, Iyy, Izz` and off-diagonals `-Ixy, -Iyz, -Izx`,
///   ordered by ascending principal moment `I1 <= I2 <= I3`.
/// - `polar_moment`: `∫ ||r - centroid||^2 dA = 0.5 * (Ixx_c + Iyy_c + Izz_c)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AreaMoments {
    pub area: f64,
    pub area_err: f64,
    pub centroid: P3,
    pub centroid_err: P3,
    pub first_moments: P3,
    pub first_moments_err: P3,
    pub world_moments: [f64; 3],
    pub world_moments_err: [f64; 3],
    pub world_products: [f64; 3],
    pub world_products_err: [f64; 3],
    pub world_radii_of_gyration: [f64; 3],
    pub world_radii_of_gyration_err: [f64; 3],
    pub world_polar_moment: f64,
    pub world_polar_moment_err: f64,
    pub centroid_moments: [f64; 3],
    pub centroid_moments_err: [f64; 3],
    pub centroid_products: [f64; 3],
    pub centroid_products_err: [f64; 3],
    pub centroid_radii_of_gyration: [f64; 3],
    pub centroid_radii_of_gyration_err: [f64; 3],
    pub polar_moment: f64,
    pub polar_moment_err: f64,
    pub principal_moments: [f64; 3],
    pub principal_moments_err: [f64; 3],
    pub principal_axes: [P3; 3],
    pub principal_axes_err: [f64; 3],
    pub principal_radii_of_gyration: [f64; 3],
    pub principal_radii_of_gyration_err: [f64; 3],
}

impl AreaMoments {
    /// Pack all 78 values into a flat `[f64; RESULT_LEN]` array in canonical order.
    pub fn to_array(&self) -> [f64; RESULT_LEN] {
        [
            self.area,
            self.area_err,
            self.centroid[0],
            self.centroid[1],
            self.centroid[2],
            self.centroid_err[0],
            self.centroid_err[1],
            self.centroid_err[2],
            self.first_moments[0],
            self.first_moments[1],
            self.first_moments[2],
            self.first_moments_err[0],
            self.first_moments_err[1],
            self.first_moments_err[2],
            self.world_moments[0],
            self.world_moments[1],
            self.world_moments[2],
            self.world_moments_err[0],
            self.world_moments_err[1],
            self.world_moments_err[2],
            self.world_products[0],
            self.world_products[1],
            self.world_products[2],
            self.world_products_err[0],
            self.world_products_err[1],
            self.world_products_err[2],
            self.world_radii_of_gyration[0],
            self.world_radii_of_gyration[1],
            self.world_radii_of_gyration[2],
            self.world_radii_of_gyration_err[0],
            self.world_radii_of_gyration_err[1],
            self.world_radii_of_gyration_err[2],
            self.world_polar_moment,
            self.world_polar_moment_err,
            self.centroid_moments[0],
            self.centroid_moments[1],
            self.centroid_moments[2],
            self.centroid_moments_err[0],
            self.centroid_moments_err[1],
            self.centroid_moments_err[2],
            self.centroid_products[0],
            self.centroid_products[1],
            self.centroid_products[2],
            self.centroid_products_err[0],
            self.centroid_products_err[1],
            self.centroid_products_err[2],
            self.centroid_radii_of_gyration[0],
            self.centroid_radii_of_gyration[1],
            self.centroid_radii_of_gyration[2],
            self.centroid_radii_of_gyration_err[0],
            self.centroid_radii_of_gyration_err[1],
            self.centroid_radii_of_gyration_err[2],
            self.polar_moment,
            self.polar_moment_err,
            self.principal_moments[0],
            self.principal_moments[1],
            self.principal_moments[2],
            self.principal_moments_err[0],
            self.principal_moments_err[1],
            self.principal_moments_err[2],
            self.principal_axes[0][0],
            self.principal_axes[0][1],
            self.principal_axes[0][2],
            self.principal_axes[1][0],
            self.principal_axes[1][1],
            self.principal_axes[1][2],
            self.principal_axes[2][0],
            self.principal_axes[2][1],
            self.principal_axes[2][2],
            self.principal_axes_err[0],
            self.principal_axes_err[1],
            self.principal_axes_err[2],
            self.principal_radii_of_gyration[0],
            self.principal_radii_of_gyration[1],
            self.principal_radii_of_gyration[2],
            self.principal_radii_of_gyration_err[0],
            self.principal_radii_of_gyration_err[1],
            self.principal_radii_of_gyration_err[2],
        ]
    }

    /// Unpack a flat `[f64; RESULT_LEN]` array, returning `None` if any value is
    /// non-finite, area is non-positive, or any magnitude/error bound is negative.
    pub fn from_array(arr: &[f64; RESULT_LEN]) -> Option<Self> {
        let take3 = |at: usize| [arr[at], arr[at + 1], arr[at + 2]];
        let candidate = Self {
            area: arr[0],
            area_err: arr[1],
            centroid: take3(2),
            centroid_err: take3(5),
            first_moments: take3(8),
            first_moments_err: take3(11),
            world_moments: take3(14),
            world_moments_err: take3(17),
            world_products: take3(20),
            world_products_err: take3(23),
            world_radii_of_gyration: take3(26),
            world_radii_of_gyration_err: take3(29),
            world_polar_moment: arr[32],
            world_polar_moment_err: arr[33],
            centroid_moments: take3(34),
            centroid_moments_err: take3(37),
            centroid_products: take3(40),
            centroid_products_err: take3(43),
            centroid_radii_of_gyration: take3(46),
            centroid_radii_of_gyration_err: take3(49),
            polar_moment: arr[52],
            polar_moment_err: arr[53],
            principal_moments: take3(54),
            principal_moments_err: take3(57),
            principal_axes: [take3(60), take3(63), take3(66)],
            principal_axes_err: take3(69),
            principal_radii_of_gyration: take3(72),
            principal_radii_of_gyration_err: take3(75),
        };
        candidate.has_valid_fields().then_some(candidate)
    }

    fn all_finite(&self) -> bool {
        self.to_array().iter().all(|v| v.is_finite())
    }

    /// Verify finite fields, strictly positive area, and non-negative error bounds and
    /// inertial magnitudes.
    pub fn has_valid_fields(&self) -> bool {
        if !self.all_finite() || self.area <= 0.0 {
            return false;
        }
        let nonneg_scalars = [
            self.area_err,
            self.world_polar_moment,
            self.world_polar_moment_err,
            self.polar_moment,
            self.polar_moment_err,
        ];
        if nonneg_scalars.iter().any(|&v| v < 0.0) {
            return false;
        }
        let nonneg_triples = [
            self.centroid_err,
            self.first_moments_err,
            self.world_moments,
            self.world_moments_err,
            self.world_products_err,
            self.world_radii_of_gyration,
            self.world_radii_of_gyration_err,
            self.centroid_moments,
            self.centroid_moments_err,
            self.centroid_products_err,
            self.centroid_radii_of_gyration,
            self.centroid_radii_of_gyration_err,
            self.principal_moments,
            self.principal_moments_err,
            self.principal_axes_err,
            self.principal_radii_of_gyration,
            self.principal_radii_of_gyration_err,
        ];
        !nonneg_triples.iter().flatten().any(|&v| v < 0.0)
    }
}

/// Centroid-shifted second-moment state for lossless parallel-axis combination.
///
/// Storing `origin` and `rel_centroid` separately keeps parallel-axis shifts free of
/// floating-point cancellation when parts lie far from the world origin.
#[derive(Clone, Copy, Debug)]
struct LocalMoments {
    origin: P3,
    rel_centroid: P3,
    area: f64,
    area_err: f64,
    centroid_err: P3,
    /// `[Sxx, Syy, Szz, Sxy, Syz, Szx]` where `S_ab = ∫ (r_a - c_a)(r_b - c_b) dA`.
    s_c: [f64; 6],
    s_c_err: [f64; 6],
}

impl LocalMoments {
    fn from_area_moments(m: &AreaMoments) -> Self {
        let [ixx, iyy, izz] = m.centroid_moments;
        let [ixx_e, iyy_e, izz_e] = m.centroid_moments_err;
        // Sxx = 0.5 * (-Ixx + Iyy + Izz), etc.
        let sxx = 0.5 * (-ixx + iyy + izz).max(0.0);
        let syy = 0.5 * (ixx - iyy + izz).max(0.0);
        let szz = 0.5 * (ixx + iyy - izz).max(0.0);
        let sxx_e = 0.5 * (ixx_e + iyy_e + izz_e);
        let syy_e = sxx_e;
        let szz_e = sxx_e;
        Self {
            origin: m.centroid,
            rel_centroid: [0.0, 0.0, 0.0],
            area: m.area,
            area_err: m.area_err,
            centroid_err: m.centroid_err,
            s_c: [
                sxx,
                syy,
                szz,
                m.centroid_products[0],
                m.centroid_products[1],
                m.centroid_products[2],
            ],
            s_c_err: [
                sxx_e,
                syy_e,
                szz_e,
                m.centroid_products_err[0],
                m.centroid_products_err[1],
                m.centroid_products_err[2],
            ],
        }
    }
}

/// Raw local integrals about a chosen reference point `origin`.
#[derive(Clone, Copy, Debug, Default)]
struct ShiftedIntegrals {
    area: f64,
    first: P3,
    /// `[Sxx, Syy, Szz, Sxy, Syz, Szx]` about `origin`.
    second: [f64; 6],
}

impl ShiftedIntegrals {
    fn add_scaled(&mut self, other: ShiftedIntegrals, scale: f64) {
        self.area += other.area * scale;
        for k in 0..3 {
            self.first[k] += other.first[k] * scale;
        }
        for k in 0..6 {
            self.second[k] += other.second[k] * scale;
        }
    }
}

#[inline]
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn norm(v: P3) -> f64 {
    dot(v, v).sqrt()
}

#[inline]
fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn radius_of_gyration(moment: f64, moment_err: f64, area: f64, area_err: f64) -> (f64, f64) {
    if moment <= 0.0 || area <= 0.0 {
        return (0.0, (moment_err.max(0.0) / area.max(1e-300)).sqrt());
    }
    let k = (moment / area).sqrt();
    let rel = 0.5 * (moment_err / moment + area_err / area);
    let err = (k * rel).max(k * 1e-14);
    (k, err)
}

/// Shift local raw integrals `(area, first, second)` about `origin` to `LocalMoments` about
/// its own centroid, comparing paired `lo` vs `hi` evaluations for error bounds.
fn local_moments_from_pair(
    origin: P3,
    lo: ShiftedIntegrals,
    hi: ShiftedIntegrals,
) -> Result<LocalMoments, AreaMomentsError> {
    if !hi.area.is_finite()
        || !lo.area.is_finite()
        || !hi.first.iter().chain(&hi.second).all(|v| v.is_finite())
        || !lo.first.iter().chain(&lo.second).all(|v| v.is_finite())
    {
        return Err(AreaMomentsError::NonFinite);
    }
    if hi.area <= 1e-300 {
        return Err(AreaMomentsError::NoRegion("geometry has zero surface area"));
    }

    let area = hi.area;
    let area_err = (hi.area - lo.area).abs().max(area * 1e-14);
    let size = area.sqrt();

    let local_c_hi = [
        hi.first[0] / hi.area,
        hi.first[1] / hi.area,
        hi.first[2] / hi.area,
    ];
    let local_c_lo = if lo.area > 1e-300 {
        [
            lo.first[0] / lo.area,
            lo.first[1] / lo.area,
            lo.first[2] / lo.area,
        ]
    } else {
        local_c_hi
    };
    let mut centroid_err = [0.0; 3];
    for k in 0..3 {
        let first_err = (hi.first[k] - lo.first[k])
            .abs()
            .max(hi.first[k].abs() * 1e-14);
        let prop = (first_err + local_c_hi[k].abs() * area_err) / area;
        let diff = (local_c_hi[k] - local_c_lo[k]).abs();
        centroid_err[k] = prop.max(diff).max(size * 1e-12);
    }

    let shift_second = |raw: &ShiftedIntegrals, lc: P3| -> [f64; 6] {
        [
            (raw.second[0] - raw.area * lc[0] * lc[0]).max(0.0),
            (raw.second[1] - raw.area * lc[1] * lc[1]).max(0.0),
            (raw.second[2] - raw.area * lc[2] * lc[2]).max(0.0),
            raw.second[3] - raw.area * lc[0] * lc[1],
            raw.second[4] - raw.area * lc[1] * lc[2],
            raw.second[5] - raw.area * lc[2] * lc[0],
        ]
    };
    let s_c = shift_second(&hi, local_c_hi);
    let s_c_lo = shift_second(&lo, local_c_lo);
    let scale_floor = area * size * size * 1e-14;
    let mut s_c_err = [0.0; 6];
    for k in 0..6 {
        let raw_diff = (hi.second[k] - lo.second[k]).abs();
        let shifted_diff = (s_c[k] - s_c_lo[k]).abs();
        s_c_err[k] = raw_diff
            .max(shifted_diff)
            .max(s_c[k].abs() * 1e-14)
            .max(scale_floor);
    }

    Ok(LocalMoments {
        origin,
        rel_centroid: local_c_hi,
        area,
        area_err,
        centroid_err,
        s_c,
        s_c_err,
    })
}

/// Symmetric 3x3 Jacobi eigensolver.
///
/// Returns `(eigenvalues, eigenvectors_columns)` sorted ascending by eigenvalue,
/// with right-handed orthonormal eigenvectors. Scales by the tensor norm so small
/// tensors remain well-resolved without a fixed unit floor.
fn jacobi_symmetric_3x3(mut a: [[f64; 3]; 3]) -> ([f64; 3], [P3; 3]) {
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let scale = a[0][0].abs()
        + a[1][1].abs()
        + a[2][2].abs()
        + 2.0 * (a[0][1].abs() + a[0][2].abs() + a[1][2].abs());
    if !scale.is_finite() || scale <= 0.0 {
        return ([0.0; 3], v);
    }
    let inv_scale = 1.0 / scale;
    for row in &mut a {
        for x in row {
            *x *= inv_scale;
        }
    }
    let tol = 1e-15;

    for _ in 0..JACOBI_SWEEPS {
        let off = a[0][1].abs().max(a[0][2].abs()).max(a[1][2].abs());
        if off <= tol {
            break;
        }
        for (p, q) in [(0usize, 1usize), (0, 2), (1, 2)] {
            let apq = a[p][q];
            if apq.abs() <= tol * 1e-2 {
                continue;
            }
            let tau = (a[q][q] - a[p][p]) / (2.0 * apq);
            let t = if tau >= 0.0 {
                1.0 / (tau + (1.0 + tau * tau).sqrt())
            } else {
                -1.0 / (-tau + (1.0 + tau * tau).sqrt())
            };
            let c = 1.0 / (1.0 + t * t).sqrt();
            let s = t * c;

            a[p][p] -= t * apq;
            a[q][q] += t * apq;
            a[p][q] = 0.0;
            a[q][p] = 0.0;

            let r = 3 - p - q;
            let arp = a[r][p];
            let arq = a[r][q];
            a[r][p] = c * arp - s * arq;
            a[p][r] = a[r][p];
            a[r][q] = s * arp + c * arq;
            a[q][r] = a[r][q];
            for row in &mut v {
                let vrp = row[p];
                let vrq = row[q];
                row[p] = c * vrp - s * vrq;
                row[q] = s * vrp + c * vrq;
            }
        }
    }

    let mut idx = [0usize, 1, 2];
    idx.sort_by(|&i, &j| a[i][i].total_cmp(&a[j][j]));

    let vals = [
        (a[idx[0]][idx[0]] * scale).max(0.0),
        (a[idx[1]][idx[1]] * scale).max(0.0),
        (a[idx[2]][idx[2]] * scale).max(0.0),
    ];
    let mut axes = [
        [v[0][idx[0]], v[1][idx[0]], v[2][idx[0]]],
        [v[0][idx[1]], v[1][idx[1]], v[2][idx[1]]],
        [v[0][idx[2]], v[1][idx[2]], v[2][idx[2]]],
    ];
    for ax in &mut axes {
        let len = norm(*ax);
        if len > 0.0 {
            *ax = [ax[0] / len, ax[1] / len, ax[2] / len];
        }
    }
    if dot(cross(axes[0], axes[1]), axes[2]) < 0.0 {
        axes[2] = [-axes[2][0], -axes[2][1], -axes[2][2]];
    }
    (vals, axes)
}

/// Combine multiple `LocalMoments` parts relative to `parts[0].origin` without
/// world-coordinate rounding in the parallel-axis shifts.
fn combine_local_parts(parts: &[LocalMoments]) -> Result<LocalMoments, AreaMomentsError> {
    if parts.is_empty() {
        return Err(AreaMomentsError::NoRegion("no geometries to measure"));
    }

    let mut area = 0.0;
    let mut area_err = 0.0;
    for p in parts {
        if !p.area.is_finite()
            || p.area <= 0.0
            || !p.area_err.is_finite()
            || p.area_err < 0.0
            || p.centroid_err.iter().any(|&v| !v.is_finite() || v < 0.0)
            || p.s_c_err.iter().any(|&v| !v.is_finite() || v < 0.0)
        {
            return Err(AreaMomentsError::NoRegion(
                "part has non-positive or invalid area or error bounds",
            ));
        }
        area += p.area;
        area_err += p.area_err;
    }
    if !area.is_finite() || area <= 0.0 || !area_err.is_finite() {
        return Err(AreaMomentsError::NonFinite);
    }

    let anchor = parts[0].origin;
    let mut rel_centroids = Vec::with_capacity(parts.len());
    let mut rel_weighted = [0.0_f64; 3];
    for p in parts {
        let rel_p = [
            (p.origin[0] - anchor[0]) + p.rel_centroid[0],
            (p.origin[1] - anchor[1]) + p.rel_centroid[1],
            (p.origin[2] - anchor[2]) + p.rel_centroid[2],
        ];
        if !rel_p.iter().all(|v| v.is_finite()) {
            return Err(AreaMomentsError::NonFinite);
        }
        for (acc, &c) in rel_weighted.iter_mut().zip(&rel_p) {
            *acc += p.area * c;
        }
        rel_centroids.push(rel_p);
    }
    let rel_centroid = [
        rel_weighted[0] / area,
        rel_weighted[1] / area,
        rel_weighted[2] / area,
    ];

    let mut centroid_err = [0.0; 3];
    for k in 0..3 {
        let mut cm_err = 0.0;
        for (p, &rel_p) in parts.iter().zip(&rel_centroids) {
            cm_err += p.area * p.centroid_err[k] + (rel_p[k] - rel_centroid[k]).abs() * p.area_err;
        }
        centroid_err[k] = (cm_err / area).max(area.sqrt() * 1e-12);
    }

    let mut s_c = [0.0_f64; 6];
    let mut s_c_err = [0.0_f64; 6];
    let pairs = [(0usize, 0usize), (1, 1), (2, 2), (0, 1), (1, 2), (2, 0)];
    for (p, &rel_p) in parts.iter().zip(&rel_centroids) {
        let d = sub(rel_p, rel_centroid);
        let dd = [
            p.centroid_err[0] + centroid_err[0],
            p.centroid_err[1] + centroid_err[1],
            p.centroid_err[2] + centroid_err[2],
        ];
        for (m, &(a, b)) in pairs.iter().enumerate() {
            s_c[m] += p.s_c[m] + p.area * d[a] * d[b];
            let shift_err = if parts.len() == 1 {
                0.0
            } else {
                p.area_err * (d[a] * d[b]).abs()
                    + p.area * (d[a].abs() * dd[b] + d[b].abs() * dd[a])
            };
            s_c_err[m] += p.s_c_err[m] + shift_err;
        }
    }
    for v in s_c.iter_mut().take(3) {
        *v = v.max(0.0);
    }

    Ok(LocalMoments {
        origin: anchor,
        rel_centroid,
        area,
        area_err,
        centroid_err,
        s_c,
        s_c_err,
    })
}

/// Combine one or more `LocalMoments` parts via the parallel-axis theorem into a full
/// `AreaMoments` report.
fn finalize_area_moments(parts: &[LocalMoments]) -> Result<AreaMoments, AreaMomentsError> {
    let combined = combine_local_parts(parts)?;
    let area = combined.area;
    let area_err = combined.area_err;
    let centroid = [
        combined.origin[0] + combined.rel_centroid[0],
        combined.origin[1] + combined.rel_centroid[1],
        combined.origin[2] + combined.rel_centroid[2],
    ];
    let centroid_err = combined.centroid_err;
    let first_moments = [area * centroid[0], area * centroid[1], area * centroid[2]];
    let mut first_moments_err = [0.0; 3];
    for k in 0..3 {
        let mut fm_err = 0.0;
        for p in parts {
            let world_c = (p.origin[k] + p.rel_centroid[k]).abs();
            fm_err += p.area * p.centroid_err[k] + world_c * p.area_err;
        }
        first_moments_err[k] = fm_err.max(first_moments[k].abs() * 1e-14);
    }

    let s_c = combined.s_c;
    let s_c_err = combined.s_c_err;
    let centroid_moments = [s_c[1] + s_c[2], s_c[0] + s_c[2], s_c[0] + s_c[1]];
    let centroid_moments_err = [
        s_c_err[1] + s_c_err[2],
        s_c_err[0] + s_c_err[2],
        s_c_err[0] + s_c_err[1],
    ];
    let centroid_products = [s_c[3], s_c[4], s_c[5]];
    let centroid_products_err = [s_c_err[3], s_c_err[4], s_c_err[5]];
    let polar_moment = s_c[0] + s_c[1] + s_c[2];
    let polar_moment_err = s_c_err[0] + s_c_err[1] + s_c_err[2];

    // Parallel-axis shift from combined centroid to world origin.
    let pairs = [(0usize, 0usize), (1, 1), (2, 2), (0, 1), (1, 2), (2, 0)];
    let mut s_w = [0.0_f64; 6];
    let mut s_w_err = [0.0_f64; 6];
    for (m, &(a, b)) in pairs.iter().enumerate() {
        s_w[m] = s_c[m] + area * centroid[a] * centroid[b];
        let origin_shift_err = area_err * (centroid[a] * centroid[b]).abs()
            + area * (centroid[a].abs() * centroid_err[b] + centroid[b].abs() * centroid_err[a]);
        s_w_err[m] = s_c_err[m] + origin_shift_err;
    }
    for v in s_w.iter_mut().take(3) {
        *v = v.max(0.0);
    }
    let world_moments = [s_w[1] + s_w[2], s_w[0] + s_w[2], s_w[0] + s_w[1]];
    let world_moments_err = [
        s_w_err[1] + s_w_err[2],
        s_w_err[0] + s_w_err[2],
        s_w_err[0] + s_w_err[1],
    ];
    let world_products = [s_w[3], s_w[4], s_w[5]];
    let world_products_err = [s_w_err[3], s_w_err[4], s_w_err[5]];
    let world_polar_moment = s_w[0] + s_w[1] + s_w[2];
    let world_polar_moment_err = s_w_err[0] + s_w_err[1] + s_w_err[2];

    // Centroidal inertia tensor J_c and Jacobi principal decomposition.
    let j_c = [
        [
            centroid_moments[0],
            -centroid_products[0],
            -centroid_products[2],
        ],
        [
            -centroid_products[0],
            centroid_moments[1],
            -centroid_products[1],
        ],
        [
            -centroid_products[2],
            -centroid_products[1],
            centroid_moments[2],
        ],
    ];
    let (principal_moments, principal_axes) = jacobi_symmetric_3x3(j_c);

    // Weyl/Frobenius eigenvalue perturbation bound: |Δλ_k| <= ||ΔJ_c||_F.
    let frob_err = (centroid_moments_err[0].dpowi(2)
        + centroid_moments_err[1].dpowi(2)
        + centroid_moments_err[2].dpowi(2)
        + 2.0
            * (centroid_products_err[0].dpowi(2)
                + centroid_products_err[1].dpowi(2)
                + centroid_products_err[2].dpowi(2)))
    .sqrt();
    let principal_moments_err = [
        frob_err.max(principal_moments[0] * 1e-14),
        frob_err.max(principal_moments[1] * 1e-14),
        frob_err.max(principal_moments[2] * 1e-14),
    ];

    let mut principal_axes_err = [0.0; 3];
    for p in 0..3 {
        let mut min_gap = f64::INFINITY;
        for q in 0..3 {
            if p != q {
                min_gap = min_gap.min((principal_moments[p] - principal_moments[q]).abs());
            }
        }
        principal_axes_err[p] = if min_gap <= frob_err || min_gap <= 1e-14 * polar_moment {
            1.0
        } else {
            (frob_err / min_gap).min(1.0)
        };
    }

    let mut world_radii_of_gyration = [0.0; 3];
    let mut world_radii_of_gyration_err = [0.0; 3];
    let mut centroid_radii_of_gyration = [0.0; 3];
    let mut centroid_radii_of_gyration_err = [0.0; 3];
    let mut principal_radii_of_gyration = [0.0; 3];
    let mut principal_radii_of_gyration_err = [0.0; 3];
    for k in 0..3 {
        (world_radii_of_gyration[k], world_radii_of_gyration_err[k]) =
            radius_of_gyration(world_moments[k], world_moments_err[k], area, area_err);
        (
            centroid_radii_of_gyration[k],
            centroid_radii_of_gyration_err[k],
        ) = radius_of_gyration(centroid_moments[k], centroid_moments_err[k], area, area_err);
        (
            principal_radii_of_gyration[k],
            principal_radii_of_gyration_err[k],
        ) = radius_of_gyration(
            principal_moments[k],
            principal_moments_err[k],
            area,
            area_err,
        );
    }

    let out = AreaMoments {
        area,
        area_err,
        centroid,
        centroid_err,
        first_moments,
        first_moments_err,
        world_moments,
        world_moments_err,
        world_products,
        world_products_err,
        world_radii_of_gyration,
        world_radii_of_gyration_err,
        world_polar_moment,
        world_polar_moment_err,
        centroid_moments,
        centroid_moments_err,
        centroid_products,
        centroid_products_err,
        centroid_radii_of_gyration,
        centroid_radii_of_gyration_err,
        polar_moment,
        polar_moment_err,
        principal_moments,
        principal_moments_err,
        principal_axes,
        principal_axes_err,
        principal_radii_of_gyration,
        principal_radii_of_gyration_err,
    };
    if !out.has_valid_fields() {
        return Err(AreaMomentsError::NonFinite);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 1. NURBS / analytic surface quadrature
// ---------------------------------------------------------------------------

/// Strictly increasing knot breaks in `[t0, t1]`, preserving all positive-width spans.
fn strict_knot_breaks(knots: &[f64], order: usize, count: usize) -> Vec<f64> {
    let t0 = knots[order - 2];
    let t1 = knots[count - 1];
    let span = t1 - t0;
    if !span.is_finite() || span <= 0.0 {
        return Vec::new();
    }
    let mut breaks = Vec::new();
    breaks.push(t0);
    let mut prev = t0;
    for &k in &knots[order - 1..count - 1] {
        if k > prev && k < t1 {
            breaks.push(k);
            prev = k;
        }
    }
    if t1 > prev {
        breaks.push(t1);
    }
    breaks
}

#[allow(clippy::needless_range_loop)]
fn eval_surface_weight(srf: &SurfaceRecord, u: f64, v: f64) -> Option<f64> {
    if !srf.rational {
        return Some(1.0);
    }
    let [o0, o1] = srf.order;
    let si = span_index(o0, srf.count[0], &srf.knots[0], u, 1, 0);
    let ti = span_index(o1, srf.count[1], &srf.knots[1], v, 1, 0);
    let k0 = &srf.knots[0][si..si + 2 * o0 - 2];
    let k1 = &srf.knots[1][ti..ti + 2 * o1 - 2];

    let mut stack0 = [0.0_f64; MAX_ORDER * MAX_ORDER];
    let mut stack1 = [0.0_f64; MAX_ORDER * MAX_ORDER];
    let n0 = &mut stack0[..o0 * o0];
    let n1 = &mut stack1[..o1 * o1];
    basis(o0, k0, u, n0);
    basis(o1, k1, v, n1);

    let count1 = srf.count[1];
    let mut w = 0.0_f64;
    for j0 in 0..o0 {
        let b0 = n0[j0];
        let row = (si + j0) * count1;
        for j1 in 0..o1 {
            let at = (row + ti + j1) * 4 + 3;
            w += b0 * n1[j1] * srf.cvs[at];
        }
    }
    if !w.is_finite() || w <= 0.0 {
        return None;
    }
    Some(w)
}

fn quad_surface_rect_uv(
    srf: &SurfaceRecord,
    origin: P3,
    u_span: (f64, f64),
    v_span: (f64, f64),
    u_rule: (&[f64], &[f64]),
    v_rule: (&[f64], &[f64]),
) -> Option<ShiftedIntegrals> {
    let (u_nodes, u_weights) = u_rule;
    let (v_nodes, v_weights) = v_rule;
    let (u0, u1) = u_span;
    let (v0, v1) = v_span;
    let hu = 0.5 * (u1 - u0);
    let mu = 0.5 * (u0 + u1);
    let hv = 0.5 * (v1 - v0);
    let mv = 0.5 * (v0 + v1);
    let jac = hu * hv;
    let mut acc = ShiftedIntegrals::default();

    for (&xu, &wu) in u_nodes.iter().zip(u_weights) {
        let u = mu + hu * xu;
        for (&xv, &wv) in v_nodes.iter().zip(v_weights) {
            let v = mv + hv * xv;
            let [p, su, sv] = eval_surface_derivs(srf, u, v)?;
            let da = norm(cross(su, sv));
            let w_da = wu * wv * da;
            let q = sub(p, origin);
            acc.area += w_da;
            acc.first[0] += w_da * q[0];
            acc.first[1] += w_da * q[1];
            acc.first[2] += w_da * q[2];
            acc.second[0] += w_da * q[0] * q[0];
            acc.second[1] += w_da * q[1] * q[1];
            acc.second[2] += w_da * q[2] * q[2];
            acc.second[3] += w_da * q[0] * q[1];
            acc.second[4] += w_da * q[1] * q[2];
            acc.second[5] += w_da * q[2] * q[0];
        }
    }
    let mut out = ShiftedIntegrals::default();
    out.add_scaled(acc, jac);
    Some(out)
}

fn quad_surface_rect(
    srf: &SurfaceRecord,
    origin: P3,
    u_span: (f64, f64),
    v_span: (f64, f64),
    nodes: &[f64],
    weights: &[f64],
) -> Option<ShiftedIntegrals> {
    quad_surface_rect_uv(
        srf,
        origin,
        u_span,
        v_span,
        (nodes, weights),
        (nodes, weights),
    )
}

struct SurfaceRules<'a> {
    bi_lo: (&'a [f64], &'a [f64]),
    bi_hi: (&'a [f64], &'a [f64]),
    cu_lo: (&'a [f64], &'a [f64]),
    cu_hi: (&'a [f64], &'a [f64]),
}

/// Inspect a 3x3 grid of weights on `[u0, u1] x [v0, v1]`, returning `(w_max / w_min,
/// max_u_ratio, max_v_ratio)`.
fn surface_cell_weight_ratios(
    srf: &SurfaceRecord,
    u0: f64,
    um: f64,
    u1: f64,
    v0: f64,
    vm: f64,
    v1: f64,
) -> Result<(f64, f64, f64), AreaMomentsError> {
    if !srf.rational {
        return Ok((1.0, 1.0, 1.0));
    }
    let us = [u0, um, u1];
    let vs = [v0, vm, v1];
    let mut w = [[1.0_f64; 3]; 3];
    let mut w_min = f64::INFINITY;
    let mut w_max = 0.0_f64;
    for (i, &u) in us.iter().enumerate() {
        for (j, &v) in vs.iter().enumerate() {
            let val = eval_surface_weight(srf, u, v).ok_or(AreaMomentsError::InvalidInput(
                "non-positive or non-finite rational surface weight",
            ))?;
            w[i][j] = val;
            w_min = w_min.min(val);
            w_max = w_max.max(val);
        }
    }
    let mut u_ratio = 1.0_f64;
    for (&w0, (&w1, &w2)) in w[0].iter().zip(w[1].iter().zip(&w[2])) {
        let rmin = w0.min(w1).min(w2);
        let rmax = w0.max(w1).max(w2);
        u_ratio = u_ratio.max(rmax / rmin);
    }
    let mut v_ratio = 1.0_f64;
    for row in &w {
        let rmin = row[0].min(row[1]).min(row[2]);
        let rmax = row[0].max(row[1]).max(row[2]);
        v_ratio = v_ratio.max(rmax / rmin);
    }
    Ok((w_max / w_min, u_ratio, v_ratio))
}

fn integrate_surface_span(
    srf: &SurfaceRecord,
    origin: P3,
    u_span: (f64, f64),
    v_span: (f64, f64),
    bilinear: bool,
    rules: &SurfaceRules<'_>,
    cells_used: &mut usize,
) -> Result<(ShiftedIntegrals, ShiftedIntegrals), AreaMomentsError> {
    if bilinear {
        let lo = quad_surface_rect(srf, origin, u_span, v_span, rules.bi_lo.0, rules.bi_lo.1)
            .ok_or(AreaMomentsError::NonFinite)?;
        let hi = quad_surface_rect(srf, origin, u_span, v_span, rules.bi_hi.0, rules.bi_hi.1)
            .ok_or(AreaMomentsError::NonFinite)?;
        let area_tol = SUBDIV_REL_TOL * hi.area.abs();
        let trace_hi = hi.second[0] + hi.second[1] + hi.second[2];
        let trace_lo = lo.second[0] + lo.second[1] + lo.second[2];
        let mom_tol = SUBDIV_REL_TOL * trace_hi.abs();
        if (hi.area - lo.area).abs() <= area_tol && (trace_hi - trace_lo).abs() <= mom_tol {
            *cells_used = cells_used.saturating_add(1);
            return Ok((lo, hi));
        }
        // Warped bilinear surface where |S_u x S_v| is non-polynomial: continue into adaptive
        // higher-order quadrature below.
    }

    let mut stack = vec![(u_span.0, u_span.1, v_span.0, v_span.1, 0usize)];
    let mut sum_lo = ShiftedIntegrals::default();
    let mut sum_hi = ShiftedIntegrals::default();
    let mut root_area = 0.0_f64;
    let mut root_trace = 0.0_f64;

    while let Some((u0, u1, v0, v1, depth)) = stack.pop() {
        let um = 0.5 * (u0 + u1);
        let vm = 0.5 * (v0 + v1);
        let can_u = um > u0 && um < u1;
        let can_v = vm > v0 && vm < v1;

        let (w_ratio, u_ratio, v_ratio) = surface_cell_weight_ratios(srf, u0, um, u1, v0, vm, v1)?;
        if srf.rational && w_ratio > WEIGHT_RATIO_SPLIT_LIMIT {
            let split_u = can_u
                && (u_ratio > WEIGHT_RATIO_SPLIT_LIMIT || v_ratio <= WEIGHT_RATIO_SPLIT_LIMIT);
            let split_v = can_v
                && (v_ratio > WEIGHT_RATIO_SPLIT_LIMIT || u_ratio <= WEIGHT_RATIO_SPLIT_LIMIT);
            let children = match (split_u, split_v) {
                (true, true) => 4usize,
                (true, false) | (false, true) => 2,
                (false, false) => 0,
            };
            if children > 0
                && depth < MAX_SUBDIV_DEPTH
                && *cells_used + stack.len() + children <= MAX_SURFACE_CELLS
            {
                if split_u && split_v {
                    stack.push((um, u1, vm, v1, depth + 1));
                    stack.push((u0, um, vm, v1, depth + 1));
                    stack.push((um, u1, v0, vm, depth + 1));
                    stack.push((u0, um, v0, vm, depth + 1));
                } else if split_u {
                    stack.push((um, u1, v0, v1, depth + 1));
                    stack.push((u0, um, v0, v1, depth + 1));
                } else {
                    stack.push((u0, u1, vm, v1, depth + 1));
                    stack.push((u0, u1, v0, vm, depth + 1));
                }
                continue;
            }
            if w_ratio > 1e4 {
                return Err(AreaMomentsError::NonConvergent(
                    "rational surface weight gradient did not converge within work budget",
                ));
            }
        }

        let lo = quad_surface_rect(
            srf,
            origin,
            (u0, u1),
            (v0, v1),
            rules.cu_lo.0,
            rules.cu_lo.1,
        )
        .ok_or(AreaMomentsError::NonFinite)?;
        let hi = quad_surface_rect(
            srf,
            origin,
            (u0, u1),
            (v0, v1),
            rules.cu_hi.0,
            rules.cu_hi.1,
        )
        .ok_or(AreaMomentsError::NonFinite)?;
        let trace_hi = (hi.second[0] + hi.second[1] + hi.second[2]).abs();
        let trace_lo = (lo.second[0] + lo.second[1] + lo.second[2]).abs();
        root_area = root_area.max(hi.area.abs());
        root_trace = root_trace.max(trace_hi);
        let area_diff = (hi.area - lo.area).abs();
        let area_tol = (SUBDIV_REL_TOL * hi.area.abs()).max(1e-14 * root_area);
        let mom_diff = (trace_hi - trace_lo).abs();
        let mom_tol = (SUBDIV_REL_TOL * trace_hi).max(1e-14 * root_trace);

        if area_diff > area_tol || mom_diff > mom_tol {
            // Anisotropic split: split only the parameter direction driving the error when
            // one axis is already resolved, avoiding exponential 4^d blowup along ridges.
            let q_u =
                quad_surface_rect_uv(srf, origin, (u0, u1), (v0, v1), rules.cu_lo, rules.cu_hi)
                    .ok_or(AreaMomentsError::NonFinite)?;
            let q_v =
                quad_surface_rect_uv(srf, origin, (u0, u1), (v0, v1), rules.cu_hi, rules.cu_lo)
                    .ok_or(AreaMomentsError::NonFinite)?;
            let err_u = (hi.area - q_u.area).abs()
                + (trace_hi - (q_u.second[0] + q_u.second[1] + q_u.second[2]).abs()).abs();
            let err_v = (hi.area - q_v.area).abs()
                + (trace_hi - (q_v.second[0] + q_v.second[1] + q_v.second[2]).abs()).abs();
            let split_u = can_u && (err_u >= 0.125 * err_v || !can_v);
            let split_v = can_v && (err_v >= 0.125 * err_u || !can_u);
            let children = match (split_u, split_v) {
                (true, true) => 4usize,
                (true, false) | (false, true) => 2,
                (false, false) => 0,
            };
            if children > 0
                && depth < MAX_SUBDIV_DEPTH
                && *cells_used + stack.len() + children <= MAX_SURFACE_CELLS
            {
                if split_u && split_v {
                    stack.push((um, u1, vm, v1, depth + 1));
                    stack.push((u0, um, vm, v1, depth + 1));
                    stack.push((um, u1, v0, vm, depth + 1));
                    stack.push((u0, um, v0, vm, depth + 1));
                } else if split_u {
                    stack.push((um, u1, v0, v1, depth + 1));
                    stack.push((u0, um, v0, v1, depth + 1));
                } else {
                    stack.push((u0, u1, vm, v1, depth + 1));
                    stack.push((u0, u1, v0, vm, depth + 1));
                }
                continue;
            }
            if area_diff > 1e-6 * root_area.max(hi.area.abs())
                || mom_diff > 1e-6 * root_trace.max(trace_hi)
            {
                return Err(AreaMomentsError::NonConvergent(
                    "surface quadrature did not converge within work budget",
                ));
            }
        }

        *cells_used = cells_used.saturating_add(1);
        sum_lo.add_scaled(lo, 1.0);
        sum_hi.add_scaled(hi, 1.0);
    }

    Ok((sum_lo, sum_hi))
}

fn shift_surface_cvs(srf: &SurfaceRecord) -> Result<(P3, SurfaceRecord), AreaMomentsError> {
    let origin = if srf.rational {
        let w = srf.cvs[3];
        if !w.is_finite() || w <= 0.0 {
            return Err(AreaMomentsError::InvalidInput(
                "non-positive or non-finite rational surface weight",
            ));
        }
        [srf.cvs[0] / w, srf.cvs[1] / w, srf.cvs[2] / w]
    } else {
        [srf.cvs[0], srf.cvs[1], srf.cvs[2]]
    };
    if !origin.iter().all(|v| v.is_finite()) {
        return Err(AreaMomentsError::NonFinite);
    }
    let mut shifted_cvs = Vec::with_capacity(srf.cvs.len());
    if srf.rational {
        for cv in srf.cvs.chunks_exact(4) {
            let w = cv[3];
            if !w.is_finite() || w <= 0.0 {
                return Err(AreaMomentsError::InvalidInput(
                    "non-positive or non-finite rational surface weight",
                ));
            }
            shifted_cvs.extend_from_slice(&[
                cv[0] - origin[0] * w,
                cv[1] - origin[1] * w,
                cv[2] - origin[2] * w,
                w,
            ]);
        }
    } else {
        for cv in srf.cvs.chunks_exact(3) {
            shifted_cvs.extend_from_slice(&[
                cv[0] - origin[0],
                cv[1] - origin[1],
                cv[2] - origin[2],
            ]);
        }
    }
    Ok((
        origin,
        SurfaceRecord {
            rational: srf.rational,
            order: srf.order,
            count: srf.count,
            knots: srf.knots.clone(),
            cvs: shifted_cvs,
        },
    ))
}

fn surface_record_local_moments(srf: &SurfaceRecord) -> Result<LocalMoments, AreaMomentsError> {
    if !validate_surface(srf) {
        return Err(AreaMomentsError::InvalidInput("invalid NURBS surface"));
    }
    let total_cvs = srf.count[0].saturating_mul(srf.count[1]);
    if total_cvs > MAX_TOTAL_RECORDS {
        return Err(AreaMomentsError::LimitExceeded);
    }
    let u_breaks = strict_knot_breaks(&srf.knots[0], srf.order[0], srf.count[0]);
    let v_breaks = strict_knot_breaks(&srf.knots[1], srf.order[1], srf.count[1]);
    if u_breaks.len() < 2 || v_breaks.len() < 2 {
        return Err(AreaMomentsError::InvalidInput(
            "surface has degenerate parameter domain",
        ));
    }

    // Shift surface CVs into local coordinates around the first CV so far-from-origin
    // translations never introduce floating-point cancellation inside quadrature.
    let (origin, shifted) = shift_surface_cvs(srf)?;
    let local_origin = [0.0, 0.0, 0.0];

    let bilinear = shifted.order[0] <= 2 && shifted.order[1] <= 2 && !shifted.rational;
    let bi_lo = gauss_legendre(BILINEAR_LOW_ORDER);
    let bi_hi = gauss_legendre(BILINEAR_HIGH_ORDER);
    let cu_lo = gauss_legendre(CURVED_LOW_ORDER);
    let cu_hi = gauss_legendre(CURVED_HIGH_ORDER);
    let rules = SurfaceRules {
        bi_lo: (&bi_lo.0, &bi_lo.1),
        bi_hi: (&bi_hi.0, &bi_hi.1),
        cu_lo: (&cu_lo.0, &cu_lo.1),
        cu_hi: (&cu_hi.0, &cu_hi.1),
    };

    let mut total_lo = ShiftedIntegrals::default();
    let mut total_hi = ShiftedIntegrals::default();
    let mut cells_used = 0usize;
    for u_span in u_breaks.windows(2) {
        for v_span in v_breaks.windows(2) {
            let (lo, hi) = integrate_surface_span(
                &shifted,
                local_origin,
                (u_span[0], u_span[1]),
                (v_span[0], v_span[1]),
                bilinear,
                &rules,
                &mut cells_used,
            )?;
            total_lo.add_scaled(lo, 1.0);
            total_hi.add_scaled(hi, 1.0);
        }
    }

    local_moments_from_pair(origin, total_lo, total_hi)
}

/// Compute exact area moments of one untrimmed 3-D NURBS surface.
pub fn surface_area_moments(spec: &NurbsSurfaceSpec) -> Result<AreaMoments, AreaMomentsError> {
    let rec = spec.to_record();
    let local = surface_record_local_moments(&rec)?;
    finalize_area_moments(&[local])
}

/// Compute cumulative exact area moments of multiple untrimmed 3-D NURBS surfaces (e.g. a
/// polysurface).
pub fn surfaces_area_moments(specs: &[NurbsSurfaceSpec]) -> Result<AreaMoments, AreaMomentsError> {
    if specs.is_empty() {
        return Err(AreaMomentsError::NoRegion("no surfaces to measure"));
    }
    let mut locals = Vec::with_capacity(specs.len());
    for spec in specs {
        locals.push(surface_record_local_moments(&spec.to_record())?);
    }
    finalize_area_moments(&locals)
}

/// Compute exact area moments from an encoded `ON_NurbsSurface` record.
pub fn surface_record_area_moments(record: &[u8]) -> Result<AreaMoments, AreaMomentsError> {
    let Some(srf) = read_surface(record) else {
        return Err(AreaMomentsError::InvalidInput(
            "unrecognised ON_NurbsSurface record",
        ));
    };
    let local = surface_record_local_moments(&srf)?;
    finalize_area_moments(&[local])
}

// ---------------------------------------------------------------------------
// 2. Closed planar curve Green's-theorem quadrature
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
struct Green2D {
    a: f64,
    mx: f64,
    my: f64,
    sxx: f64,
    syy: f64,
    sxy: f64,
}

impl Green2D {
    fn add_assign(&mut self, other: Green2D) {
        self.a += other.a;
        self.mx += other.mx;
        self.my += other.my;
        self.sxx += other.sxx;
        self.syy += other.syy;
        self.sxy += other.sxy;
    }
}

struct PlaneBasis {
    origin: P3,
    nrm: P3,
    ex: P3,
    ey: P3,
    planarity_tol: f64,
}

fn eval_curve_weight(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
    t: f64,
) -> Option<f64> {
    if !rational {
        return Some(1.0);
    }
    let count = cvs.len() / 4;
    let si = span_index(order, count, knots, t, 1, 0);
    let k_slice = &knots[si..si + 2 * order - 2];
    let mut stack = [0.0_f64; MAX_ORDER * MAX_ORDER];
    let b = &mut stack[..order * order];
    basis(order, k_slice, t, b);
    let mut w = 0.0_f64;
    for j in 0..order {
        w += b[j] * cvs[(si + j) * 4 + 3];
    }
    if !w.is_finite() || w <= 0.0 {
        return None;
    }
    Some(w)
}

fn green_span(
    curve: &Nurbs<'_>,
    lo: f64,
    hi: f64,
    basis: &PlaneBasis,
    rule: (&[f64], &[f64]),
) -> Result<Green2D, AreaMomentsError> {
    let (nodes, weights) = rule;
    let half = 0.5 * (hi - lo);
    let mid = 0.5 * (hi + lo);
    let mut acc = Green2D::default();

    for (&xi, &w) in nodes.iter().zip(weights) {
        let t = mid + half * xi;
        let [p, dp] = curve.point_and_tangent(t);
        if !p.iter().chain(&dp).all(|v| v.is_finite()) {
            return Err(AreaMomentsError::NonFinite);
        }
        let r = sub(p, basis.origin);
        if dot(r, basis.nrm).abs() > basis.planarity_tol {
            return Err(AreaMomentsError::NoRegion(
                "curve is degenerate or non-planar",
            ));
        }
        let (x, y) = (dot(r, basis.ex), dot(r, basis.ey));
        let (dx, dy) = (dot(dp, basis.ex), dot(dp, basis.ey));
        let ww = w * half;
        acc.a += ww * 0.5 * (x * dy - y * dx);
        acc.mx += ww * 0.5 * x * x * dy;
        acc.my -= ww * 0.5 * y * y * dx;
        acc.sxx += ww * (1.0 / 3.0) * x * x * x * dy;
        acc.syy -= ww * (1.0 / 3.0) * y * y * y * dx;
        acc.sxy += ww * 0.25 * x * y * (x * dy - y * dx);
    }
    Ok(acc)
}

#[allow(clippy::too_many_arguments)]
fn integrate_green_span(
    curve: &Nurbs<'_>,
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
    span: (f64, f64),
    basis: &PlaneBasis,
    lo_rule: (&[f64], &[f64]),
    hi_rule: (&[f64], &[f64]),
    spans_used: &mut usize,
) -> Result<(Green2D, Green2D), AreaMomentsError> {
    let mut stack = vec![(span.0, span.1, 0usize)];
    let mut sum_lo = Green2D::default();
    let mut sum_hi = Green2D::default();

    while let Some((t0, t1, depth)) = stack.pop() {
        let tm = 0.5 * (t0 + t1);
        let can_split = tm > t0 && tm < t1;

        if rational {
            let w0 = eval_curve_weight(order, knots, cvs, rational, t0)
                .ok_or(AreaMomentsError::InvalidInput("invalid curve weight"))?;
            let wm = eval_curve_weight(order, knots, cvs, rational, tm)
                .ok_or(AreaMomentsError::InvalidInput("invalid curve weight"))?;
            let w1 = eval_curve_weight(order, knots, cvs, rational, t1)
                .ok_or(AreaMomentsError::InvalidInput("invalid curve weight"))?;
            let w_ratio = w0.max(wm).max(w1) / w0.min(wm).min(w1);
            if w_ratio > WEIGHT_RATIO_SPLIT_LIMIT {
                if can_split && depth < MAX_SUBDIV_DEPTH && *spans_used + 2 <= MAX_CURVE_SPANS {
                    stack.push((tm, t1, depth + 1));
                    stack.push((t0, tm, depth + 1));
                    continue;
                }
                if w_ratio > 1e4 {
                    return Err(AreaMomentsError::NonConvergent(
                        "rational curve weight gradient did not converge within work budget",
                    ));
                }
            }
        }

        let lo = green_span(curve, t0, t1, basis, lo_rule)?;
        let hi = green_span(curve, t0, t1, basis, hi_rule)?;
        let a_diff = (hi.a - lo.a).abs();
        let a_tol = SUBDIV_REL_TOL * hi.a.abs();
        let s_hi = hi.sxx.abs() + hi.syy.abs();
        let s_lo = lo.sxx.abs() + lo.syy.abs();
        let s_diff = (s_hi - s_lo).abs();
        let s_tol = SUBDIV_REL_TOL * s_hi;

        if a_diff > a_tol || s_diff > s_tol {
            if can_split && depth < MAX_SUBDIV_DEPTH && *spans_used + 2 <= MAX_CURVE_SPANS {
                stack.push((tm, t1, depth + 1));
                stack.push((t0, tm, depth + 1));
                continue;
            }
            if a_diff > 1e-6 * hi.a.abs() || s_diff > 1e-6 * s_hi {
                return Err(AreaMomentsError::NonConvergent(
                    "curve quadrature did not converge within work budget",
                ));
            }
        }

        *spans_used = spans_used.saturating_add(1);
        sum_lo.add_assign(lo);
        sum_hi.add_assign(hi);
    }

    Ok((sum_lo, sum_hi))
}

fn planar_nurbs_local_moments(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
) -> Result<LocalMoments, AreaMomentsError> {
    let count = cvs.len() / 4;
    if count == 0 {
        return Err(AreaMomentsError::InvalidInput("empty NURBS curve"));
    }
    let w0 = cvs[3];
    if !w0.is_finite() || w0 <= 0.0 {
        return Err(AreaMomentsError::InvalidInput("invalid curve weight"));
    }
    let p_ref = [cvs[0] / w0, cvs[1] / w0, cvs[2] / w0];
    if !p_ref.iter().all(|v| v.is_finite()) {
        return Err(AreaMomentsError::NonFinite);
    }
    let mut shifted_cvs = Vec::with_capacity(cvs.len());
    for cv in cvs.chunks_exact(4) {
        let w = cv[3];
        if !w.is_finite() || w <= 0.0 {
            return Err(AreaMomentsError::InvalidInput("invalid curve weight"));
        }
        shifted_cvs.extend_from_slice(&[
            cv[0] - p_ref[0] * w,
            cv[1] - p_ref[1] * w,
            cv[2] - p_ref[2] * w,
            w,
        ]);
    }
    let shifted_curve = Nurbs::new(order, knots, &shifted_cvs, rational)
        .ok_or(AreaMomentsError::InvalidInput("invalid NURBS curve"))?;
    let curve = &shifted_curve;

    let cuts = strict_knot_breaks(knots, order, count);
    if cuts.len() < 2 {
        return Err(AreaMomentsError::NoRegion("degenerate curve domain"));
    }
    let (t0, t1) = (cuts[0], cuts[cuts.len() - 1]);

    // Sample across every positive-width knot span so tiny early spans are never skipped.
    let (probe_nodes, _) = gauss_legendre(4);
    let mut pts = Vec::with_capacity(cuts.len() * 5);
    let p_start = curve.point(t0);
    if !p_start.iter().all(|v| v.is_finite()) {
        return Err(AreaMomentsError::NonFinite);
    }
    pts.push(p_start);
    for w2 in cuts.windows(2) {
        let half = 0.5 * (w2[1] - w2[0]);
        let mid = 0.5 * (w2[1] + w2[0]);
        for &xi in &probe_nodes {
            let p = curve.point(mid + half * xi);
            if !p.iter().all(|v| v.is_finite()) {
                return Err(AreaMomentsError::NonFinite);
            }
            pts.push(p);
        }
        let p_end_span = curve.point(w2[1]);
        if !p_end_span.iter().all(|v| v.is_finite()) {
            return Err(AreaMomentsError::NonFinite);
        }
        pts.push(p_end_span);
    }

    let p_end = curve.point(t1);
    if !p_end.iter().all(|v| v.is_finite()) {
        return Err(AreaMomentsError::NonFinite);
    }
    let mut extent = 0.0_f64;
    for &p in &pts {
        extent = extent.max(norm(sub(p, p_start)));
    }
    let close_tol = (extent * 1e-6).max(1e-7);
    if norm(sub(p_end, p_start)) > close_tol {
        return Err(AreaMomentsError::NoRegion("curve is not closed"));
    }

    let Some((origin, nrm)) = newell_plane(&pts) else {
        return Err(AreaMomentsError::NoRegion(
            "curve is degenerate or non-planar",
        ));
    };

    let seed = if nrm[0].abs() < 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let ex_raw = cross(seed, nrm);
    let ex_len = norm(ex_raw);
    if ex_len <= 1e-300 {
        return Err(AreaMomentsError::NoRegion("degenerate curve normal"));
    }
    let ex = [ex_raw[0] / ex_len, ex_raw[1] / ex_len, ex_raw[2] / ex_len];
    let ey = cross(nrm, ex);

    let lo_rule = gauss_legendre(CURVE_LOW_ORDER);
    let hi_rule = gauss_legendre(CURVE_HIGH_ORDER);

    let basis = PlaneBasis {
        origin,
        nrm,
        ex,
        ey,
        planarity_tol: close_tol,
    };
    let mut total_lo = Green2D::default();
    let mut total_hi = Green2D::default();
    let mut spans_used = 0usize;
    for w2 in cuts.windows(2) {
        let (lo, hi) = integrate_green_span(
            curve,
            order,
            knots,
            &shifted_cvs,
            rational,
            (w2[0], w2[1]),
            &basis,
            (&lo_rule.0, &lo_rule.1),
            (&hi_rule.0, &hi_rule.1),
            &mut spans_used,
        )?;
        total_lo.add_assign(lo);
        total_hi.add_assign(hi);
    }

    if !total_hi.a.is_finite() || total_hi.a.abs() <= 1e-300 {
        return Err(AreaMomentsError::NoRegion(
            "closed planar curve encloses zero area",
        ));
    }

    let lift = |g: &Green2D| -> Result<ShiftedIntegrals, AreaMomentsError> {
        let sign = if g.a < 0.0 { -1.0 } else { 1.0 };
        let area = g.a * sign;
        let mx = g.mx * sign;
        let my = g.my * sign;
        let sxx_2d = g.sxx * sign;
        let syy_2d = g.syy * sign;
        let sxy_2d = g.sxy * sign;
        let first = [
            mx * ex[0] + my * ey[0],
            mx * ex[1] + my * ey[1],
            mx * ex[2] + my * ey[2],
        ];
        // Embed 2-D second moments about `origin` into 3-D about `origin`:
        // S_ab = ex_a ex_b sxx + (ex_a ey_b + ey_a ex_b) sxy + ey_a ey_b syy.
        let s_ab = |a: usize, b: usize| {
            ex[a] * ex[b] * sxx_2d
                + (ex[a] * ey[b] + ey[a] * ex[b]) * sxy_2d
                + ey[a] * ey[b] * syy_2d
        };
        Ok(ShiftedIntegrals {
            area,
            first,
            second: [
                s_ab(0, 0),
                s_ab(1, 1),
                s_ab(2, 2),
                s_ab(0, 1),
                s_ab(1, 2),
                s_ab(2, 0),
            ],
        })
    };

    let lo_3d = lift(&total_lo)?;
    let hi_3d = lift(&total_hi)?;
    let mut local = local_moments_from_pair(origin, lo_3d, hi_3d)?;
    local.rel_centroid = [
        local.origin[0] + local.rel_centroid[0],
        local.origin[1] + local.rel_centroid[1],
        local.origin[2] + local.rel_centroid[2],
    ];
    local.origin = p_ref;
    Ok(local)
}

fn nurbs_curve_from_spec(spec: &NurbsCurveSpec) -> Result<Vec<f64>, AreaMomentsError> {
    if !(2..=MAX_ORDER).contains(&spec.order) {
        return Err(AreaMomentsError::InvalidInput("unsupported curve order"));
    }
    let cv_dim = if spec.rational { 4 } else { 3 };
    if !spec.cvs.len().is_multiple_of(cv_dim) {
        return Err(AreaMomentsError::InvalidInput(
            "curve CV array length mismatch",
        ));
    }
    let cv_count = spec.cvs.len() / cv_dim;
    if cv_count < spec.order || cv_count > MAX_TOTAL_RECORDS {
        return Err(AreaMomentsError::InvalidInput("invalid curve CV count"));
    }
    if spec.knots.len() != cv_count + spec.order - 2
        || spec.knots.len() > MAX_KNOTS
        || !spec.knots.iter().chain(&spec.cvs).all(|v| v.is_finite())
        || !knot_vector_is_valid(spec.order, cv_count, &spec.knots)
    {
        return Err(AreaMomentsError::InvalidInput("invalid curve knot vector"));
    }
    let mut hom = Vec::with_capacity(cv_count * 4);
    if spec.rational {
        for cv in spec.cvs.chunks_exact(4) {
            if cv[3] == 0.0 {
                return Err(AreaMomentsError::InvalidInput("zero rational CV weight"));
            }
            hom.extend_from_slice(cv);
        }
    } else {
        for cv in spec.cvs.chunks_exact(3) {
            hom.extend_from_slice(&[cv[0], cv[1], cv[2], 1.0]);
        }
    }
    Ok(hom)
}

/// Return the control point count of an encoded `ON_NurbsSurface` record if valid.
pub fn surface_record_cv_count(record: &[u8]) -> Option<usize> {
    read_surface(record).map(|s| s.count[0].saturating_mul(s.count[1]))
}

/// Return the control point count of an encoded `ON_NurbsCurve` record if valid.
pub fn curve_record_cv_count(nurbs_record: &[u8]) -> Option<usize> {
    read(nurbs_record).map(|r| r.cv_count)
}

/// Compute exact area moments of a closed planar 3-D NURBS curve via Green's theorem.
pub fn planar_nurbs_area_moments(spec: &NurbsCurveSpec) -> Result<AreaMoments, AreaMomentsError> {
    let hom = nurbs_curve_from_spec(spec)?;
    let local = planar_nurbs_local_moments(spec.order, &spec.knots, &hom, spec.rational)?;
    finalize_area_moments(&[local])
}

/// Compute exact area moments of a closed planar curve from an encoded `ON_NurbsCurve`
/// record.
pub fn planar_curve_record_area_moments(
    nurbs_record: &[u8],
) -> Result<AreaMoments, AreaMomentsError> {
    let rec = read(nurbs_record).ok_or(AreaMomentsError::InvalidInput(
        "unrecognised ON_NurbsCurve record",
    ))?;
    if rec.cv_count > MAX_TOTAL_RECORDS || rec.knot_count > MAX_KNOTS {
        return Err(AreaMomentsError::LimitExceeded);
    }
    let mut knots = vec![0.0; rec.knot_count];
    let mut cvs = vec![0.0; rec.cv_doubles()];
    rec.write(&mut knots, &mut cvs);
    if !knots.iter().chain(&cvs).all(|v| v.is_finite())
        || !knot_vector_is_valid(rec.order, rec.cv_count, &knots)
    {
        return Err(AreaMomentsError::InvalidInput(
            "invalid NURBS curve record data",
        ));
    }
    let local = planar_nurbs_local_moments(rec.order, &knots, &cvs, rec.rational)?;
    finalize_area_moments(&[local])
}

// ---------------------------------------------------------------------------
// 3. Exact triangle mesh integration
// ---------------------------------------------------------------------------

fn mesh_local_moments(
    vertices: &[P3],
    triangles: &[[usize; 3]],
) -> Result<LocalMoments, AreaMomentsError> {
    if vertices.is_empty() || triangles.is_empty() {
        return Err(AreaMomentsError::NoRegion("mesh has no triangles"));
    }
    for v in vertices {
        if !v.iter().all(|x| x.is_finite()) {
            return Err(AreaMomentsError::NonFinite);
        }
    }

    let mut tri_parts = Vec::with_capacity(triangles.len());
    for &[i0, i1, i2] in triangles {
        let Some(&v0) = vertices.get(i0) else {
            return Err(AreaMomentsError::InvalidInput(
                "mesh triangle vertex index out of bounds",
            ));
        };
        let Some(&v1) = vertices.get(i1) else {
            return Err(AreaMomentsError::InvalidInput(
                "mesh triangle vertex index out of bounds",
            ));
        };
        let Some(&v2) = vertices.get(i2) else {
            return Err(AreaMomentsError::InvalidInput(
                "mesh triangle vertex index out of bounds",
            ));
        };
        let e1 = sub(v1, v0);
        let e2 = sub(v2, v0);
        let area = 0.5 * norm(cross(e1, e2));
        if !area.is_finite() {
            return Err(AreaMomentsError::NonFinite);
        }
        if area <= 1e-300 {
            continue;
        }
        // Center using edge vectors from `v0` so large world offsets never round vertices
        // before computing centroidal second moments.
        let lc = [
            (e1[0] + e2[0]) / 3.0,
            (e1[1] + e2[1]) / 3.0,
            (e1[2] + e2[2]) / 3.0,
        ];
        let d0 = [-lc[0], -lc[1], -lc[2]];
        let d1 = sub(e1, lc);
        let d2 = sub(e2, lc);
        let scale = area / 12.0;
        let s_ab = |a: usize, b: usize| scale * (d0[a] * d0[b] + d1[a] * d1[b] + d2[a] * d2[b]);
        let s_c = [
            s_ab(0, 0).max(0.0),
            s_ab(1, 1).max(0.0),
            s_ab(2, 2).max(0.0),
            s_ab(0, 1),
            s_ab(1, 2),
            s_ab(2, 0),
        ];
        let size = area.sqrt();
        let area_err = area * 1e-14;
        let centroid_err = [size * 1e-14; 3];
        let mom_floor = area * size * size * 1e-14;
        let s_c_err = [
            (s_c[0].abs() * 1e-14).max(mom_floor),
            (s_c[1].abs() * 1e-14).max(mom_floor),
            (s_c[2].abs() * 1e-14).max(mom_floor),
            (s_c[3].abs() * 1e-14).max(mom_floor),
            (s_c[4].abs() * 1e-14).max(mom_floor),
            (s_c[5].abs() * 1e-14).max(mom_floor),
        ];
        tri_parts.push(LocalMoments {
            origin: v0,
            rel_centroid: lc,
            area,
            area_err,
            centroid_err,
            s_c,
            s_c_err,
        });
    }

    if tri_parts.is_empty() {
        return Err(AreaMomentsError::NoRegion("mesh has zero total area"));
    }

    combine_local_parts(&tri_parts)
}

/// Compute exact area moments of a triangle mesh (closed-form per triangle).
pub fn mesh_area_moments(
    vertices: &[P3],
    triangles: &[[usize; 3]],
) -> Result<AreaMoments, AreaMomentsError> {
    let local = mesh_local_moments(vertices, triangles)?;
    finalize_area_moments(&[local])
}

/// Combine multiple already-computed `AreaMoments` results cumulatively via the
/// parallel-axis theorem.
pub fn combine_area_moments(parts: &[AreaMoments]) -> Result<AreaMoments, AreaMomentsError> {
    if parts.is_empty() {
        return Err(AreaMomentsError::NoRegion("no area moments to combine"));
    }
    let mut locals = Vec::with_capacity(parts.len());
    for part in parts {
        if !part.has_valid_fields() {
            return Err(AreaMomentsError::InvalidInput(
                "area moments contain non-finite values or negative bounds",
            ));
        }
        locals.push(LocalMoments::from_area_moments(part));
    }
    finalize_area_moments(&locals)
}

// ---------------------------------------------------------------------------
// 4. C ABI exports (hardened pointer/alignment/overlap/capacity validation)
// ---------------------------------------------------------------------------

/// Compute exact area moments of an untrimmed 3-D NURBS surface via C ABI.
///
/// Writes [`RESULT_LEN`] (78) doubles to `out` on `OK` (0). Returns `ERR_NULL` (-1) for
/// null/misaligned/overlapping pointers, `ERR_INPUT` (-2) for invalid geometry or exceeding
/// `MAX_TOTAL_RECORDS`, or `NO_REGION` (3) for zero area. Never modifies `out` on error.
///
/// # Safety
/// Parameter scalar bounds (`order_*`, `cv_*_count`, `knot_*_count`, `rational`), null/alignment
/// checks, address-wrap checks, `MAX_TOTAL_RECORDS` limits, and input-vs-`out` overlap are all
/// checked before dereferencing any caller pointer. For calls passing those guards, `knots_u`,
/// `knots_v`, and `cvs` must point to initialized readable `f64` arrays of their declared element
/// counts, and `out` must point to `RESULT_LEN` writable `f64` elements (which may start
/// uninitialized).
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_nurbs_surface_area_moments_v1(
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
    out: *mut f64,
) -> i32 {
    if rational > 1
        || !(2..=MAX_ORDER).contains(&order_u)
        || !(2..=MAX_ORDER).contains(&order_v)
        || cv_u_count < order_u
        || cv_v_count < order_v
    {
        return ERR_INPUT;
    }
    let Some(total_cvs) = cv_u_count.checked_mul(cv_v_count) else {
        return ERR_INPUT;
    };
    if total_cvs > MAX_SURFACE_CVS || total_cvs > MAX_TOTAL_RECORDS {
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
    let spec = NurbsSurfaceSpec {
        rational: rational == 1,
        order: [order_u, order_v],
        count: [cv_u_count, cv_v_count],
        knots: [ku.to_vec(), kv.to_vec()],
        cvs: cv_slice.to_vec(),
    };
    match surface_area_moments(&spec) {
        Ok(m) => {
            let values = m.to_array();
            unsafe {
                std::ptr::copy_nonoverlapping(values.as_ptr(), out, RESULT_LEN);
            }
            OK
        }
        Err(AreaMomentsError::NoRegion(_)) => NO_REGION,
        Err(_) => ERR_INPUT,
    }
}

/// Compute exact area moments of a closed planar 3-D NURBS curve via C ABI.
///
/// Writes [`RESULT_LEN`] (78) doubles to `out` on `OK` (0).
///
/// # Safety
/// Scalar bounds, `MAX_TOTAL_RECORDS`/`MAX_KNOTS`, null/alignment, address-wrap, and
/// input-vs-`out` overlap are rejected before any caller pointer is dereferenced. Once those
/// checks pass, `knots` must be readable for `knot_count` `f64`s, `cvs` for `cv_count * (3 or 4)`
/// `f64`s, and `out` writable for [`RESULT_LEN`] `f64`s (which may start uninitialized).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_planar_nurbs_area_moments_v1(
    order: usize,
    knots: *const f64,
    knot_count: usize,
    cvs: *const f64,
    cv_count: usize,
    rational: u8,
    out: *mut f64,
) -> i32 {
    if rational > 1 || !(2..=MAX_ORDER).contains(&order) || cv_count < order {
        return ERR_INPUT;
    }
    if cv_count > MAX_TOTAL_RECORDS || knot_count > MAX_KNOTS {
        return ERR_INPUT;
    }
    if knot_count != cv_count + order - 2 {
        return ERR_INPUT;
    }
    let cv_dim = if rational == 1 { 4 } else { 3 };
    let Some(cv_len) = cv_count.checked_mul(cv_dim) else {
        return ERR_INPUT;
    };
    let (Some(kr), Some(cvr), Some(or)) = (
        region(knots, knot_count),
        region(cvs, cv_len),
        region(out.cast_const(), RESULT_LEN),
    ) else {
        return ERR_NULL;
    };
    if out.is_null()
        || !crate::raw_span_is_valid(out.cast_const(), RESULT_LEN)
        || !separate(&[kr, cvr], &[or])
    {
        return ERR_NULL;
    }
    let (Some(k_slice), Some(cv_slice)) =
        (unsafe { crate::checked_slice(knots, knot_count) }, unsafe {
            crate::checked_slice(cvs, cv_len)
        })
    else {
        return ERR_NULL;
    };
    let spec = NurbsCurveSpec {
        rational: rational == 1,
        order,
        knots: k_slice.to_vec(),
        cvs: cv_slice.to_vec(),
    };
    match planar_nurbs_area_moments(&spec) {
        Ok(m) => {
            let values = m.to_array();
            unsafe {
                std::ptr::copy_nonoverlapping(values.as_ptr(), out, RESULT_LEN);
            }
            OK
        }
        Err(AreaMomentsError::NoRegion(_)) => NO_REGION,
        Err(_) => ERR_INPUT,
    }
}

/// Compute exact area moments of a 3-D triangle mesh via C ABI.
///
/// `vertices` holds `vertex_count * 3` doubles; `indices` holds `triangle_count * 3`
/// `u32` vertex indices. Combined `vertex_count + triangle_count <= MAX_TOTAL_RECORDS`.
///
/// # Safety
/// `MAX_TOTAL_RECORDS` limits, checked arithmetic, null/alignment, address-wrap, and
/// input-vs-`out` overlap are rejected before any caller pointer is dereferenced. Once those
/// checks pass, `vertices` must be readable for `vertex_count * 3` `f64`s, `indices` for
/// `triangle_count * 3` `u32` values, and `out` writable for [`RESULT_LEN`] `f64`s.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_mesh_area_moments_v1(
    vertices: *const f64,
    vertex_count: usize,
    indices: *const u32,
    triangle_count: usize,
    out: *mut f64,
) -> i32 {
    let Some(total_records) = vertex_count.checked_add(triangle_count) else {
        return ERR_INPUT;
    };
    if total_records > MAX_TOTAL_RECORDS {
        return ERR_INPUT;
    }
    let Some(v_len) = vertex_count.checked_mul(3) else {
        return ERR_INPUT;
    };
    let Some(t_len) = triangle_count.checked_mul(3) else {
        return ERR_INPUT;
    };
    let (Some(vr), Some(ir), Some(or)) = (
        region(vertices, v_len),
        region(indices, t_len),
        region(out.cast_const(), RESULT_LEN),
    ) else {
        return ERR_NULL;
    };
    if out.is_null()
        || !crate::raw_span_is_valid(out.cast_const(), RESULT_LEN)
        || !separate(&[vr, ir], &[or])
    {
        return ERR_NULL;
    }
    let (Some(v_slice), Some(i_slice)) =
        (unsafe { crate::checked_slice(vertices, v_len) }, unsafe {
            crate::checked_slice(indices, t_len)
        })
    else {
        return ERR_NULL;
    };
    let verts: Vec<P3> = v_slice
        .chunks_exact(3)
        .map(|c| [c[0], c[1], c[2]])
        .collect();
    let tris: Vec<[usize; 3]> = i_slice
        .chunks_exact(3)
        .map(|c| [c[0] as usize, c[1] as usize, c[2] as usize])
        .collect();
    match mesh_area_moments(&verts, &tris) {
        Ok(m) => {
            let values = m.to_array();
            unsafe {
                std::ptr::copy_nonoverlapping(values.as_ptr(), out, RESULT_LEN);
            }
            OK
        }
        Err(AreaMomentsError::NoRegion(_)) => NO_REGION,
        Err(_) => ERR_INPUT,
    }
}

/// Combine `part_count` packed `[f64; RESULT_LEN]` area moments records via C ABI.
///
/// # Safety
/// `part_count > MAX_TOTAL_RECORDS`, checked arithmetic, `part_count == 0`, null/alignment,
/// address-wrap, and `parts`-vs-`out` overlap are rejected before any caller pointer is
/// dereferenced. Once those checks pass, `parts` must be readable for `part_count * RESULT_LEN`
/// `f64`s and `out` writable for [`RESULT_LEN`] `f64`s.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_combine_area_moments_v1(
    parts: *const f64,
    part_count: usize,
    out: *mut f64,
) -> i32 {
    if part_count > MAX_TOTAL_RECORDS {
        return ERR_INPUT;
    }
    let Some(total) = part_count.checked_mul(RESULT_LEN) else {
        return ERR_INPUT;
    };
    let (Some(pr), Some(or)) = (region(parts, total), region(out.cast_const(), RESULT_LEN)) else {
        return ERR_NULL;
    };
    if out.is_null()
        || !crate::raw_span_is_valid(out.cast_const(), RESULT_LEN)
        || !separate(&[pr], &[or])
    {
        return ERR_NULL;
    }
    let Some(raw) = (unsafe { crate::checked_slice(parts, total) }) else {
        return ERR_NULL;
    };
    if part_count == 0 {
        return NO_REGION;
    }
    let mut parsed = Vec::with_capacity(part_count);
    for chunk in raw.chunks_exact(RESULT_LEN) {
        let Ok(arr): Result<[f64; RESULT_LEN], _> = chunk.try_into() else {
            return ERR_INPUT;
        };
        let Some(m) = AreaMoments::from_array(&arr) else {
            return ERR_INPUT;
        };
        parsed.push(m);
    }
    match combine_area_moments(&parsed) {
        Ok(m) => {
            let values = m.to_array();
            unsafe {
                std::ptr::copy_nonoverlapping(values.as_ptr(), out, RESULT_LEN);
            }
            OK
        }
        Err(AreaMomentsError::NoRegion(_)) => NO_REGION,
        Err(_) => ERR_INPUT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{FRAC_1_SQRT_2, PI};
    use std::mem::MaybeUninit;

    fn unit_square_xy() -> NurbsSurfaceSpec {
        NurbsSurfaceSpec {
            rational: false,
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
            cvs: vec![0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0],
        }
    }

    fn rational_circle_curve(r: f64, center: P3) -> NurbsCurveSpec {
        let s = FRAC_1_SQRT_2;
        let ring = [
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
        let mut cvs = Vec::with_capacity(9 * 4);
        for &(cx, cy, w) in &ring {
            cvs.extend_from_slice(&[
                (center[0] + r * cx) * w,
                (center[1] + r * cy) * w,
                center[2] * w,
                w,
            ]);
        }
        NurbsCurveSpec {
            rational: true,
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
            cvs,
        }
    }

    #[test]
    fn unit_square_exact_moments_and_roundtrip() {
        let m = surface_area_moments(&unit_square_xy()).unwrap();
        assert!((m.area - 1.0).abs() < 1e-12);
        assert!((m.centroid[0] - 0.5).abs() < 1e-12);
        assert!((m.centroid[1] - 0.5).abs() < 1e-12);
        assert!(m.centroid[2].abs() < 1e-12);
        assert!((m.centroid_moments[0] - 1.0 / 12.0).abs() < 1e-12);
        assert!((m.centroid_moments[1] - 1.0 / 12.0).abs() < 1e-12);
        assert!((m.centroid_moments[2] - 1.0 / 6.0).abs() < 1e-12);
        assert!((m.polar_moment - 1.0 / 6.0).abs() < 1e-12);
        // World origin: Ixx_w = ∫ (y^2) dA = 1/3, Iyy_w = 1/3, Izz_w = 2/3, Ixy_w = 1/4
        assert!((m.world_moments[0] - 1.0 / 3.0).abs() < 1e-12);
        assert!((m.world_moments[1] - 1.0 / 3.0).abs() < 1e-12);
        assert!((m.world_moments[2] - 2.0 / 3.0).abs() < 1e-12);
        assert!((m.world_products[0] - 0.25).abs() < 1e-12);

        let unpacked = AreaMoments::from_array(&m.to_array()).unwrap();
        assert_eq!(m, unpacked);
    }

    #[test]
    fn rational_disc_curve_moments_within_1e_12() {
        let m = planar_nurbs_area_moments(&rational_circle_curve(1.0, [0.0, 0.0, 0.0])).unwrap();
        assert!((m.area - PI).abs() < 1e-12);
        assert!((m.centroid_moments[0] - PI / 4.0).abs() < 1e-12);
        assert!((m.centroid_moments[1] - PI / 4.0).abs() < 1e-12);
        assert!((m.centroid_moments[2] - PI / 2.0).abs() < 1e-12);
        assert!((m.polar_moment - PI / 2.0).abs() < 1e-12);
        assert!((m.principal_radii_of_gyration[0] - 0.5).abs() < 1e-12);
        assert!((m.principal_radii_of_gyration[2] - FRAC_1_SQRT_2).abs() < 1e-12);
    }

    #[test]
    fn encoded_nurbs_curve_record_rectangle_moments() {
        let pts = [
            [0.0, 0.0, 1.0],
            [2.0, 0.0, 1.0],
            [2.0, 3.0, 1.0],
            [0.0, 3.0, 1.0],
            [0.0, 0.0, 1.0],
        ];
        let rec = crate::nurbs_record::nurbs_record(2, &[0.0, 1.0, 2.0, 3.0, 4.0], &pts);
        let m = planar_curve_record_area_moments(&rec).unwrap();
        assert!((m.area - 6.0).abs() < 1e-12);
        assert!((m.centroid_moments[0] - 2.0 * 27.0 / 12.0).abs() < 1e-12);
        assert!((m.centroid_moments[1] - 3.0 * 8.0 / 12.0).abs() < 1e-12);
    }

    #[test]
    fn c_abi_maybe_uninit_and_overlap_safety() {
        let sq = unit_square_xy();
        let mut out = MaybeUninit::<[f64; RESULT_LEN]>::uninit();
        let code = unsafe {
            narwhal_pure_core_nurbs_surface_area_moments_v1(
                sq.order[0],
                sq.order[1],
                sq.knots[0].as_ptr(),
                sq.knots[0].len(),
                sq.knots[1].as_ptr(),
                sq.knots[1].len(),
                sq.cvs.as_ptr(),
                sq.count[0],
                sq.count[1],
                0,
                out.as_mut_ptr().cast(),
            )
        };
        assert_eq!(code, OK);
        let arr = unsafe { out.assume_init() };
        let m = AreaMoments::from_array(&arr).unwrap();
        assert!((m.centroid_moments[0] - 1.0 / 12.0).abs() < 1e-12);

        // Overlap rejection must leave buffer untouched.
        let mut overlap = [99.0_f64; RESULT_LEN];
        overlap[..sq.cvs.len()].copy_from_slice(&sq.cvs);
        let snapshot = overlap;
        let bad = unsafe {
            narwhal_pure_core_nurbs_surface_area_moments_v1(
                sq.order[0],
                sq.order[1],
                sq.knots[0].as_ptr(),
                sq.knots[0].len(),
                sq.knots[1].as_ptr(),
                sq.knots[1].len(),
                overlap.as_ptr(),
                sq.count[0],
                sq.count[1],
                0,
                overlap.as_mut_ptr(),
            )
        };
        assert_eq!(bad, ERR_NULL);
        assert_eq!(overlap, snapshot);

        // MAX_TOTAL_RECORDS bound check.
        let code = unsafe {
            narwhal_pure_core_mesh_area_moments_v1(
                std::ptr::null(),
                MAX_TOTAL_RECORDS + 1,
                std::ptr::null(),
                0,
                overlap.as_mut_ptr(),
            )
        };
        assert_eq!(code, ERR_INPUT);
        assert_eq!(overlap, snapshot);
    }
}
