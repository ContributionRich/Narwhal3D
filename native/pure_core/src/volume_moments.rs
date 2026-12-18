//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact volume moments of inertia, products of inertia, principal moments/axes,
//! and radii of gyration for closed NURBS/analytic solids and closed manifold meshes.
//!
//! Unit density (`m = V`) is used throughout.
//!
//! # Mathematical Formulation (Divergence Theorem)
//!
//! For a closed solid `Omega` with outward boundary `dOmega`, let `q = r - a` be the
//! position relative to a common solid anchor `a`:
//!
//! - Volume: `V = (1 / 3) ∬ q · dA`
//! - First volume moments about `a`: `M_i = (1 / 4) ∬ q_i (q · dA)`
//! - Second volume moments about `a`: `J_ij = (1 / 5) ∬ q_i q_j (q · dA)`
//!
//! For closed NURBS boundaries, each knot span is integrated with paired Gauss-Legendre
//! quadrature (`2` vs `4` for non-rational bilinear faces, `8` vs `16` with adaptive `2x2`
//! subdivision up to depth 4 for curved or rational faces), reusing the evaluators and
//! quadrature rules in `surface_mass` and `planar_area`.
//!
//! For closed manifold triangle meshes, exact tetrahedral divergence formulas are used
//! per triangle `(A, B, C)` relative to anchor `a`:
//!
//! - `V_t = (1 / 6) p · (q x r)`
//! - `M_t = (V_t / 4) (p + q + r)`
//! - `J_t,ij = (V_t / 20) (p_i p_j + q_i q_j + r_i r_j + s_i s_j)` where `s = p + q + r`.
//!
//! # Inertia Tensor & Products Convention
//!
//! About any reference point (world origin or centroid `c`):
//!
//! - Moments of inertia:
//!   `I_xx = ∫ (y'^2 + z'^2) dV`, `I_yy = ∫ (x'^2 + z'^2) dV`, `I_zz = ∫ (x'^2 + y'^2) dV`
//! - Products of inertia (positive integral convention):
//!   `P_xy = ∫ x' y' dV`, `P_xz = ∫ x' z' dV`, `P_yz = ∫ y' z' dV`
//! - Symmetric centroidal inertia tensor (off-diagonal `-P_ij`):
//!   `I = [[I_xx_c, -P_xy_c, -P_xz_c], [-P_xy_c, I_yy_c, -P_yz_c], [-P_xz_c, -P_yz_c, I_zz_c]]`
//!
//! Principal moments `[I_1, I_2, I_3]` (sorted ascending) and right-handed orthonormal
//! principal axes `[e_0, e_1, e_2]` are computed via symmetric 3x3 Jacobi iteration.
//! Principal radii of gyration are `k_i = sqrt(I_i / V)`.

use crate::detmath::DetMath;
use crate::nearest::{region, separate};
use crate::nurbs_record::SurfaceRecord;
use crate::planar_area::gauss_legendre;
use crate::surface_mass::{
    cross, dot, eval_surface_derivs, knot_breaks, norm, validate_surface, P3,
};

const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_OPEN: i32 = 2;

/// Maximum total records accepted across combined staging/output FFI buffers.
pub const MAX_TOTAL_RECORDS: usize = 65_536;
/// Maximum vertices accepted by [`mesh_volume_moments`].
pub const MAX_MESH_VERTICES: usize = 1_000_000;
/// Maximum triangles accepted by [`mesh_volume_moments`].
pub const MAX_MESH_TRIANGLES: usize = 2_000_000;
/// Maximum NURBS faces accepted in one closed boundary solid.
pub const MAX_NURBS_FACES: usize = 16_384;
/// Maximum parts accepted by [`combine_volume_moments`].
pub const MAX_COMBINE_PARTS: usize = 65_536;

/// Number of `f64` values written by the FFI volume-moments exports:
/// `[volume, volume_err, centroid[3], centroid_err[3], world_moments[3], world_moments_err[3],
///   world_products[3], centroid_moments[3], centroid_moments_err[3], centroid_products[3],
///   principal_moments[3], principal_radii[3], principal_axes[9]]`.
pub const RESULT_LEN: usize = 41;

const BILINEAR_LOW_ORDER: usize = 2;
const BILINEAR_HIGH_ORDER: usize = 4;
const CURVED_LOW_ORDER: usize = 8;
const CURVED_HIGH_ORDER: usize = 16;
const MAX_SUBDIV_DEPTH: usize = 4;
const SUBDIV_REL_TOL: f64 = 1e-11;
const JACOBI_MAX_SWEEPS: usize = 50;

/// Symmetric 6-component second-moment storage: `[J_xx, J_yy, J_zz, J_xy, J_xz, J_yz]`.
type J6 = [f64; 6];

/// Public untrimmed NURBS surface descriptor for [`nurbs_solid_volume_moments`].
#[derive(Clone, Copy, Debug)]
pub struct NurbsFaceInput<'a> {
    pub rational: bool,
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub knots_u: &'a [f64],
    pub knots_v: &'a [f64],
    pub cvs: &'a [f64],
    pub orientation_reversed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeMomentsError {
    /// Input list of faces, triangles, or parts is empty.
    EmptyInput,
    /// Boundary surface or mesh is open, non-manifold, or has non-zero net flux.
    OpenSurfaceOrSolid,
    /// Enclosed volume is zero or degenerate.
    ZeroOrDegenerateVolume,
    /// A NURBS surface failed structural or knot validation.
    InvalidSurface,
    /// A mesh buffer has invalid length, degenerate triangle, or out-of-range index.
    MalformedMesh,
    /// An input coordinate or computed integral is non-finite.
    NonFinite,
    /// A resource bound was exceeded.
    LimitExceeded,
}

/// Complete volume mass-property results for one closed solid or cumulative selection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VolumeMomentsResult {
    pub volume: f64,
    pub volume_err: f64,
    pub centroid: P3,
    pub centroid_err: P3,
    /// `[I_xx, I_yy, I_zz]` about the world origin.
    pub world_moments: P3,
    pub world_moments_err: P3,
    /// `[P_xy, P_xz, P_yz]` about the world origin (`P_ij = ∫ r_i r_j dV`).
    pub world_products: P3,
    pub world_products_err: P3,
    /// `[I_xx_c, I_yy_c, I_zz_c]` about the volume centroid.
    pub centroid_moments: P3,
    pub centroid_moments_err: P3,
    /// `[P_xy_c, P_xz_c, P_yz_c]` about the volume centroid (`P_ij_c = ∫ (r_i - c_i)(r_j - c_j) dV`).
    pub centroid_products: P3,
    pub centroid_products_err: P3,
    /// Principal moments `[I_1, I_2, I_3]` sorted ascending (`I_1 <= I_2 <= I_3`).
    pub principal_moments: P3,
    /// Orthonormal right-handed principal axes corresponding to `principal_moments`.
    pub principal_axes: [P3; 3],
    /// Principal radii of gyration `[sqrt(I_1/V), sqrt(I_2/V), sqrt(I_3/V)]`.
    pub principal_radii_of_gyration: P3,
    /// Centroidal coordinate-axis radii of gyration `[sqrt(I_xx_c/V), sqrt(I_yy_c/V), sqrt(I_zz_c/V)]`.
    pub centroid_radii_of_gyration: P3,
    /// World coordinate-axis radii of gyration `[sqrt(I_xx/V), sqrt(I_yy/V), sqrt(I_zz/V)]`.
    pub world_radii_of_gyration: P3,
}

impl VolumeMomentsResult {
    /// True when every scalar field in the complete result is finite and positive volume holds.
    pub fn is_valid(&self) -> bool {
        self.volume.is_finite()
            && self.volume > 0.0
            && self.volume_err.is_finite()
            && all_finite(&self.centroid)
            && all_finite(&self.centroid_err)
            && all_finite(&self.world_moments)
            && all_finite(&self.world_moments_err)
            && all_finite(&self.world_products)
            && all_finite(&self.world_products_err)
            && all_finite(&self.centroid_moments)
            && all_finite(&self.centroid_moments_err)
            && all_finite(&self.centroid_products)
            && all_finite(&self.centroid_products_err)
            && all_finite(&self.principal_moments)
            && self.principal_axes.iter().all(|ax| all_finite(ax))
            && all_finite(&self.principal_radii_of_gyration)
            && all_finite(&self.centroid_radii_of_gyration)
            && all_finite(&self.world_radii_of_gyration)
    }

    /// Pack the primary fields into the fixed 41-double C ABI layout.
    pub fn to_array(self) -> [f64; RESULT_LEN] {
        [
            self.volume,
            self.volume_err,
            self.centroid[0],
            self.centroid[1],
            self.centroid[2],
            self.centroid_err[0],
            self.centroid_err[1],
            self.centroid_err[2],
            self.world_moments[0],
            self.world_moments[1],
            self.world_moments[2],
            self.world_moments_err[0],
            self.world_moments_err[1],
            self.world_moments_err[2],
            self.world_products[0],
            self.world_products[1],
            self.world_products[2],
            self.centroid_moments[0],
            self.centroid_moments[1],
            self.centroid_moments[2],
            self.centroid_moments_err[0],
            self.centroid_moments_err[1],
            self.centroid_moments_err[2],
            self.centroid_products[0],
            self.centroid_products[1],
            self.centroid_products[2],
            self.principal_moments[0],
            self.principal_moments[1],
            self.principal_moments[2],
            self.principal_radii_of_gyration[0],
            self.principal_radii_of_gyration[1],
            self.principal_radii_of_gyration[2],
            self.principal_axes[0][0],
            self.principal_axes[0][1],
            self.principal_axes[0][2],
            self.principal_axes[1][0],
            self.principal_axes[1][1],
            self.principal_axes[1][2],
            self.principal_axes[2][0],
            self.principal_axes[2][1],
            self.principal_axes[2][2],
        ]
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct RawMomentIntegrals {
    area: f64,
    flux: P3,
    signed_volume: f64,
    mom1: P3,
    mom2: J6,
}

#[derive(Clone, Copy, Debug, Default)]
struct AccumWithErr {
    val: RawMomentIntegrals,
    vol_err: f64,
    mom1_err: P3,
    mom2_err: J6,
}

impl AccumWithErr {
    fn add_assign(&mut self, other: Self) {
        self.val.area += other.val.area;
        self.val.signed_volume += other.val.signed_volume;
        self.vol_err += other.vol_err;
        for k in 0..3 {
            self.val.flux[k] += other.val.flux[k];
            self.val.mom1[k] += other.val.mom1[k];
            self.mom1_err[k] += other.mom1_err[k];
        }
        for k in 0..6 {
            self.val.mom2[k] += other.val.mom2[k];
            self.mom2_err[k] += other.mom2_err[k];
        }
    }
}

fn sub3(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add3(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn dist3(a: P3, b: P3) -> f64 {
    norm(sub3(a, b))
}

fn all_finite(vals: &[f64]) -> bool {
    vals.iter().all(|v| v.is_finite())
}

/// Convert second volume moments `[J_xx, J_yy, J_zz, J_xy, J_xz, J_yz]`
/// into `(moments_of_inertia [I_xx, I_yy, I_zz], products_of_inertia [P_xy, P_xz, P_yz])`.
#[inline]
fn inertia_from_j6(j: J6) -> (P3, P3) {
    let i_xx = j[1] + j[2];
    let i_yy = j[0] + j[2];
    let i_zz = j[0] + j[1];
    let products = [j[3], j[4], j[5]];
    ([i_xx, i_yy, i_zz], products)
}

#[inline]
fn inertia_err_from_j6_err(j_err: J6) -> (P3, P3) {
    (
        [
            j_err[1] + j_err[2],
            j_err[0] + j_err[2],
            j_err[0] + j_err[1],
        ],
        [j_err[3], j_err[4], j_err[5]],
    )
}

/// Reconstruct second-moment tensor `J6` from `(I_moments, P_products)`:
/// `J_xx = (I_yy + I_zz - I_xx)/2`, etc.
#[inline]
fn j6_from_inertia(moments: P3, products: P3) -> J6 {
    let j_xx = 0.5 * (moments[1] + moments[2] - moments[0]);
    let j_yy = 0.5 * (moments[0] + moments[2] - moments[1]);
    let j_zz = 0.5 * (moments[0] + moments[1] - moments[2]);
    [j_xx, j_yy, j_zz, products[0], products[1], products[2]]
}

/// Overflow-safe `sqrt(inertia / volume)` for representable radii of gyration.
#[inline]
fn safe_radius_of_gyration(inertia: f64, volume: f64) -> Result<f64, VolumeMomentsError> {
    if !inertia.is_finite() || !volume.is_finite() || volume <= 0.0 {
        return Err(VolumeMomentsError::NonFinite);
    }
    let clamped = inertia.max(0.0);
    let ratio = clamped / volume;
    let r = if ratio.is_finite() {
        ratio.sqrt()
    } else {
        clamped.sqrt() / volume.sqrt()
    };
    if !r.is_finite() {
        return Err(VolumeMomentsError::NonFinite);
    }
    Ok(r)
}

/// Symmetric 3x3 Jacobi eigensolver for the centroidal inertia tensor.
/// Returns `(sorted_eigenvalues_ascending, right_handed_orthonormal_axes)`.
fn jacobi_principal_inertia(
    moments: P3,
    products: P3,
) -> Result<(P3, [P3; 3]), VolumeMomentsError> {
    let scale = moments[0]
        .abs()
        .max(moments[1].abs())
        .max(moments[2].abs())
        .max(products[0].abs())
        .max(products[1].abs())
        .max(products[2].abs());
    if !scale.is_finite() {
        return Err(VolumeMomentsError::NonFinite);
    }
    if scale == 0.0 {
        return Err(VolumeMomentsError::ZeroOrDegenerateVolume);
    }

    // Normalize each tensor entry by direct division so subnormal scales never overflow `1/scale`.
    let mut a = [
        [
            moments[0] / scale,
            -products[0] / scale,
            -products[1] / scale,
        ],
        [
            -products[0] / scale,
            moments[1] / scale,
            -products[2] / scale,
        ],
        [
            -products[1] / scale,
            -products[2] / scale,
            moments[2] / scale,
        ],
    ];
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let tol = 1e-15;

    for _ in 0..JACOBI_MAX_SWEEPS {
        let mut max_off = 0.0_f64;
        for (p, q) in [(0usize, 1usize), (0, 2), (1, 2)] {
            let apq = a[p][q];
            if apq.abs() > max_off {
                max_off = apq.abs();
            }
            if apq.abs() <= tol {
                continue;
            }
            let app = a[p][p];
            let aqq = a[q][q];
            let tau = (aqq - app) / (2.0 * apq);
            let t = if tau >= 0.0 {
                1.0 / (tau + (1.0 + tau * tau).sqrt())
            } else {
                -1.0 / (-tau + (1.0 + tau * tau).sqrt())
            };
            let c = 1.0 / (1.0 + t * t).sqrt();
            let s = t * c;

            a[p][p] = app - t * apq;
            a[q][q] = aqq + t * apq;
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
        if max_off <= tol {
            break;
        }
    }

    let mut pairs = [
        (a[0][0] * scale, [v[0][0], v[1][0], v[2][0]]),
        (a[1][1] * scale, [v[0][1], v[1][1], v[2][1]]),
        (a[2][2] * scale, [v[0][2], v[1][2], v[2][2]]),
    ];

    if pairs[0].0 > pairs[1].0 {
        pairs.swap(0, 1);
    }
    if pairs[1].0 > pairs[2].0 {
        pairs.swap(1, 2);
    }
    if pairs[0].0 > pairs[1].0 {
        pairs.swap(0, 1);
    }

    let mut vals = [pairs[0].0, pairs[1].0, pairs[2].0];
    for val in &mut vals {
        if !val.is_finite() {
            return Err(VolumeMomentsError::NonFinite);
        }
        if *val < 0.0 {
            if *val >= -1e-13 * scale {
                *val = 0.0;
            } else {
                return Err(VolumeMomentsError::ZeroOrDegenerateVolume);
            }
        }
    }

    let mut axes = [pairs[0].1, pairs[1].1, pairs[2].1];
    for ax in &mut axes {
        let len = norm(*ax);
        if !len.is_finite() || len <= 1e-300 {
            return Err(VolumeMomentsError::NonFinite);
        }
        *ax = [ax[0] / len, ax[1] / len, ax[2] / len];
    }
    if dot(cross(axes[0], axes[1]), axes[2]) < 0.0 {
        axes[2] = [-axes[2][0], -axes[2][1], -axes[2][2]];
    }

    Ok((vals, axes))
}

fn finalize_from_centroid_j6(
    volume: f64,
    volume_err: f64,
    centroid: P3,
    centroid_err: P3,
    j_c: J6,
    j_c_err: J6,
    j_w_err: J6,
) -> Result<VolumeMomentsResult, VolumeMomentsError> {
    if !volume.is_finite()
        || !volume_err.is_finite()
        || volume <= 0.0
        || !all_finite(&centroid)
        || !all_finite(&centroid_err)
        || !all_finite(&j_c)
        || !all_finite(&j_c_err)
        || !all_finite(&j_w_err)
    {
        return Err(VolumeMomentsError::NonFinite);
    }

    let (centroid_moments, centroid_products) = inertia_from_j6(j_c);
    let (centroid_moments_err, centroid_products_err) = inertia_err_from_j6_err(j_c_err);

    // Parallel-axis theorem from centroid to world origin:
    // J_world_ij = J_c_ij + V * c_i * c_j
    let j_w: J6 = [
        j_c[0] + volume * centroid[0] * centroid[0],
        j_c[1] + volume * centroid[1] * centroid[1],
        j_c[2] + volume * centroid[2] * centroid[2],
        j_c[3] + volume * centroid[0] * centroid[1],
        j_c[4] + volume * centroid[0] * centroid[2],
        j_c[5] + volume * centroid[1] * centroid[2],
    ];
    let (world_moments, world_products) = inertia_from_j6(j_w);
    let (world_moments_err, world_products_err) = inertia_err_from_j6_err(j_w_err);

    let (principal_moments, principal_axes) =
        jacobi_principal_inertia(centroid_moments, centroid_products)?;

    let principal_radii_of_gyration = [
        safe_radius_of_gyration(principal_moments[0], volume)?,
        safe_radius_of_gyration(principal_moments[1], volume)?,
        safe_radius_of_gyration(principal_moments[2], volume)?,
    ];
    let centroid_radii_of_gyration = [
        safe_radius_of_gyration(centroid_moments[0], volume)?,
        safe_radius_of_gyration(centroid_moments[1], volume)?,
        safe_radius_of_gyration(centroid_moments[2], volume)?,
    ];
    let world_radii_of_gyration = [
        safe_radius_of_gyration(world_moments[0], volume)?,
        safe_radius_of_gyration(world_moments[1], volume)?,
        safe_radius_of_gyration(world_moments[2], volume)?,
    ];

    let res = VolumeMomentsResult {
        volume,
        volume_err,
        centroid,
        centroid_err,
        world_moments,
        world_moments_err,
        world_products,
        world_products_err,
        centroid_moments,
        centroid_moments_err,
        centroid_products,
        centroid_products_err,
        principal_moments,
        principal_axes,
        principal_radii_of_gyration,
        centroid_radii_of_gyration,
        world_radii_of_gyration,
    };

    if !res.is_valid() {
        return Err(VolumeMomentsError::NonFinite);
    }
    Ok(res)
}

/// Finalize from anchor-shifted integrals `(volume, mom1_a, mom2_a)` relative to `anchor`.
fn finalize_anchored(
    acc: AccumWithErr,
    anchor: P3,
    scale: f64,
) -> Result<VolumeMomentsResult, VolumeMomentsError> {
    if !scale.is_finite() || scale <= 0.0 {
        return Err(VolumeMomentsError::ZeroOrDegenerateVolume);
    }
    let signed_vol = acc.val.signed_volume;
    let abs_vol = signed_vol.abs();
    let min_vol = 1e-15 * scale.dpowi(3);
    if !abs_vol.is_finite() || abs_vol <= min_vol {
        return Err(VolumeMomentsError::ZeroOrDegenerateVolume);
    }

    // If overall boundary orientation was consistently inward, flip integral signs together.
    let orient = if signed_vol < 0.0 { -1.0 } else { 1.0 };
    let v = abs_vol;
    let v_err = acc.vol_err.max(v * 1e-14);

    let m1_a = [
        orient * acc.val.mom1[0],
        orient * acc.val.mom1[1],
        orient * acc.val.mom1[2],
    ];
    let j_a: J6 = [
        orient * acc.val.mom2[0],
        orient * acc.val.mom2[1],
        orient * acc.val.mom2[2],
        orient * acc.val.mom2[3],
        orient * acc.val.mom2[4],
        orient * acc.val.mom2[5],
    ];

    // Local centroid offset d = c - anchor = M_a / V
    let d = [m1_a[0] / v, m1_a[1] / v, m1_a[2] / v];
    let centroid = add3(anchor, d);
    let size = det_cbrt(v);
    let centroid_err = [
        ((acc.mom1_err[0] + d[0].abs() * v_err) / v).max(size * 1e-13),
        ((acc.mom1_err[1] + d[1].abs() * v_err) / v).max(size * 1e-13),
        ((acc.mom1_err[2] + d[2].abs() * v_err) / v).max(size * 1e-13),
    ];

    // Exact parallel-axis shift from anchor to centroid:
    // J_c_ij = J_a_ij - V * d_i * d_j
    let j_c: J6 = [
        j_a[0] - v * d[0] * d[0],
        j_a[1] - v * d[1] * d[1],
        j_a[2] - v * d[2] * d[2],
        j_a[3] - v * d[0] * d[1],
        j_a[4] - v * d[0] * d[2],
        j_a[5] - v * d[1] * d[2],
    ];

    let mut j_c_err = [0.0_f64; 6];
    let mut j_w_err = [0.0_f64; 6];
    let pairs = [(0usize, 0usize), (1, 1), (2, 2), (0, 1), (0, 2), (1, 2)];
    for (idx, &(i, k)) in pairs.iter().enumerate() {
        let j_a_err = acc.mom2_err[idx].max(j_a[idx].abs() * 1e-14);
        let shift_c_err = (v * d[i].abs()) * centroid_err[k]
            + (v * d[k].abs()) * centroid_err[i]
            + (v_err * d[i].abs()) * d[k].abs();
        j_c_err[idx] = (j_a_err + shift_c_err).max(j_c[idx].abs() * 1e-14);

        let j_w_i_k = j_c[idx] + (v * centroid[i]) * centroid[k];
        let shift_w_err = (v * centroid[i].abs()) * centroid_err[k]
            + (v * centroid[k].abs()) * centroid_err[i]
            + (v_err * centroid[i].abs()) * centroid[k].abs();
        j_w_err[idx] = (j_c_err[idx] + shift_w_err).max(j_w_i_k.abs() * 1e-14);
    }

    finalize_from_centroid_j6(v, v_err, centroid, centroid_err, j_c, j_c_err, j_w_err)
}

/// First unweighted control point of a NURBS surface, used as a common shift anchor.
fn surface_first_point(srf: &SurfaceRecord) -> Option<P3> {
    if srf.rational {
        let w = *srf.cvs.get(3)?;
        if !w.is_finite() || w == 0.0 {
            return None;
        }
        Some([
            *srf.cvs.first()? / w,
            *srf.cvs.get(1)? / w,
            *srf.cvs.get(2)? / w,
        ])
    } else {
        Some([*srf.cvs.first()?, *srf.cvs.get(1)?, *srf.cvs.get(2)?])
    }
}

#[derive(Clone, Copy, Debug)]
struct EdgeRef {
    face_idx: usize,
    u_fixed: Option<f64>,
    v_fixed: Option<f64>,
    t0: f64,
    t1: f64,
    pts: [P3; 5],
    bmin: P3,
    bmax: P3,
    diag: f64,
}

impl EdgeRef {
    fn eval_at(self, faces: &[(&SurfaceRecord, bool)], s: f64) -> Option<P3> {
        let (srf, _) = *faces.get(self.face_idx)?;
        let t = self.t0 + s.clamp(0.0, 1.0) * (self.t1 - self.t0);
        let (u, v) = match (self.u_fixed, self.v_fixed) {
            (Some(uf), None) => (uf, t),
            (None, Some(vf)) => (t, vf),
            _ => return None,
        };
        let [p, _, _] = eval_surface_derivs(srf, u, v)?;
        Some(p)
    }

    #[inline]
    fn lo_x(self) -> f64 {
        self.bmin[0] - 0.5 * self.diag
    }

    #[inline]
    fn hi_x(self) -> f64 {
        self.bmax[0] + 0.5 * self.diag
    }
}

fn sample_edge(
    face_idx: usize,
    srf: &SurfaceRecord,
    u_fixed: Option<f64>,
    v_fixed: Option<f64>,
    t0: f64,
    t1: f64,
) -> Option<EdgeRef> {
    let ts = [0.0, 0.25, 0.5, 0.75, 1.0];
    let mut pts = [[0.0; 3]; 5];
    let mut bmin = [f64::INFINITY; 3];
    let mut bmax = [f64::NEG_INFINITY; 3];
    for (idx, &s) in ts.iter().enumerate() {
        let t = t0 + s * (t1 - t0);
        let (u, v) = match (u_fixed, v_fixed) {
            (Some(uf), None) => (uf, t),
            (None, Some(vf)) => (t, vf),
            _ => return None,
        };
        let [p, _, _] = eval_surface_derivs(srf, u, v)?;
        pts[idx] = p;
        for k in 0..3 {
            if p[k] < bmin[k] {
                bmin[k] = p[k];
            }
            if p[k] > bmax[k] {
                bmax[k] = p[k];
            }
        }
    }
    let diag = dist3(bmin, bmax);
    Some(EdgeRef {
        face_idx,
        u_fixed,
        v_fixed,
        t0,
        t1,
        pts,
        bmin,
        bmax,
        diag,
    })
}

fn edge_is_degenerate(e: &EdgeRef, tol: f64) -> bool {
    let p0 = e.pts[0];
    e.pts.iter().skip(1).all(|&p| dist3(p0, p) <= tol)
}

#[inline]
fn edges_aabb_near(a: &EdgeRef, b: &EdgeRef, tol: f64) -> bool {
    let margin = 0.5 * a.diag + 0.5 * b.diag + tol;
    for k in 0..3 {
        if a.bmax[k] + margin < b.bmin[k] || b.bmax[k] + margin < a.bmin[k] {
            return false;
        }
    }
    true
}

#[inline]
fn edges_match_opposite_fast(a: &EdgeRef, b: &EdgeRef, tol: f64) -> bool {
    (0..5).all(|k| dist3(a.pts[k], b.pts[4 - k]) <= tol)
}

#[inline]
fn edges_match_same_fast(a: &EdgeRef, b: &EdgeRef, tol: f64) -> bool {
    (0..5).all(|k| dist3(a.pts[k], b.pts[k]) <= tol)
}

/// Project point `p` onto edge `e` (`s in [0, 1]`), returning `(s_best, dist)`.
fn project_point_onto_edge(
    e: EdgeRef,
    faces: &[(&SurfaceRecord, bool)],
    p: P3,
) -> Option<(f64, f64)> {
    const COARSE: usize = 16;
    let mut best_k = 0usize;
    let mut best_d = f64::INFINITY;
    for k in 0..=COARSE {
        let s = k as f64 / COARSE as f64;
        let q = e.eval_at(faces, s)?;
        let d = dist3(p, q);
        if d < best_d {
            best_d = d;
            best_k = k;
        }
    }
    let mut lo = if best_k == 0 {
        0.0
    } else {
        (best_k - 1) as f64 / COARSE as f64
    };
    let mut hi = if best_k == COARSE {
        1.0
    } else {
        (best_k + 1) as f64 / COARSE as f64
    };
    let phi = 0.5 * (5.0_f64.sqrt() - 1.0);
    let mut c = hi - phi * (hi - lo);
    let mut d = lo + phi * (hi - lo);
    let mut fc = dist3(p, e.eval_at(faces, c)?);
    let mut fd = dist3(p, e.eval_at(faces, d)?);
    for _ in 0..56 {
        if hi - lo <= 1e-13 {
            break;
        }
        if fc < fd {
            hi = d;
            d = c;
            fd = fc;
            c = hi - phi * (hi - lo);
            fc = dist3(p, e.eval_at(faces, c)?);
        } else {
            lo = c;
            c = d;
            fc = fd;
            d = lo + phi * (hi - lo);
            fd = dist3(p, e.eval_at(faces, d)?);
        }
    }
    let s_mid = 0.5 * (lo + hi);
    let dist = dist3(p, e.eval_at(faces, s_mid)?);
    Some((s_mid, dist))
}

/// Collect interior `(s in [0, 1], point)` samples across every knot span of an edge.
/// Straight single-span non-rational order-2 segments return empty (determined by endpoints).
fn edge_interior_span_samples(
    e: EdgeRef,
    faces: &[(&SurfaceRecord, bool)],
) -> Option<Vec<(f64, P3)>> {
    let (srf, _) = *faces.get(e.face_idx)?;
    let (knots, ord, cnt, span_a, span_b) = match (e.u_fixed, e.v_fixed) {
        (Some(_), None) => (&srf.knots[1], srf.order[1], srf.count[1], e.t0, e.t1),
        (None, Some(_)) => (&srf.knots[0], srf.order[0], srf.count[0], e.t0, e.t1),
        _ => return None,
    };
    let breaks = knot_breaks(knots, ord, cnt);
    let total = span_b - span_a;
    if !total.is_finite() || total.abs() <= 0.0 {
        return None;
    }
    if !srf.rational && ord <= 2 && breaks.len() == 2 {
        return Some(Vec::new());
    }
    let mut out = Vec::with_capacity(breaks.len().saturating_sub(1) * 3);
    for w in breaks.windows(2) {
        for frac in [0.25_f64, 0.5, 0.75] {
            let t = w[0] + frac * (w[1] - w[0]);
            let s = ((t - span_a) / total).clamp(0.0, 1.0);
            let p = e.eval_at(faces, s)?;
            out.push((s, p));
        }
    }
    Some(out)
}

/// Check if edge `sub` lies monotonically inside `host`, returning
/// `Some((same_direction, s_lo, s_hi))` on `[0, 1]`.
fn sub_edge_coverage_dir(
    host: EdgeRef,
    sub: EdgeRef,
    faces: &[(&SurfaceRecord, bool)],
    tol: f64,
) -> Option<(bool, f64, f64)> {
    let mut params = [0.0_f64; 5];
    // Test midpoint first so corner-touching perpendicular edges reject on the first probe.
    for idx in [2usize, 1, 3, 0, 4] {
        let (s, dist) = project_point_onto_edge(host, faces, sub.pts[idx])?;
        if dist > tol {
            return None;
        }
        params[idx] = s;
    }
    // Disambiguate endpoint parameter on closed-loop edges (P(0) == P(1)).
    if dist3(host.pts[0], host.pts[4]) <= tol {
        if params[0] < 1e-4 && params[1] > 0.5 {
            params[0] = 1.0;
        } else if params[0] > 1.0 - 1e-4 && params[1] < 0.5 {
            params[0] = 0.0;
        }
        if params[4] < 1e-4 && params[3] > 0.5 {
            params[4] = 1.0;
        } else if params[4] > 1.0 - 1e-4 && params[3] < 0.5 {
            params[4] = 0.0;
        }
    }
    let inc = params.windows(2).all(|w| w[1] > w[0] + 1e-7);
    let dec = params.windows(2).all(|w| w[1] < w[0] - 1e-7);
    if !inc && !dec {
        return None;
    }
    let lo = params[0].min(params[4]).clamp(0.0, 1.0);
    let hi = params[0].max(params[4]).clamp(0.0, 1.0);
    if hi - lo <= 1e-6 {
        return None;
    }

    // Verify all knot-span interior points of `sub` lie on `host`, and any `host` knot-span
    // points inside `[lo, hi]` lie on `sub` (preventing multi-span ridges from slipping past 5 probes).
    let sub_spans = edge_interior_span_samples(sub, faces)?;
    for (_, p) in sub_spans {
        let (_, dist) = project_point_onto_edge(host, faces, p)?;
        if dist > tol {
            return None;
        }
    }
    let host_spans = edge_interior_span_samples(host, faces)?;
    for (s_h, p_h) in host_spans {
        if s_h >= lo + 1e-6 && s_h <= hi - 1e-6 {
            let (_, dist) = project_point_onto_edge(sub, faces, p_h)?;
            if dist > tol {
                return None;
            }
        }
    }

    Some((inc, lo, hi))
}

fn edges_match_opposite(
    a: EdgeRef,
    b: EdgeRef,
    faces: &[(&SurfaceRecord, bool)],
    tol: f64,
) -> bool {
    if !edges_aabb_near(&a, &b, tol) {
        return false;
    }
    if edges_match_opposite_fast(&a, &b, tol) {
        let Ok(a_spans) = edge_interior_span_samples(a, faces).ok_or(()) else {
            return false;
        };
        let Ok(b_spans) = edge_interior_span_samples(b, faces).ok_or(()) else {
            return false;
        };
        if a_spans.is_empty() && b_spans.is_empty() {
            return true;
        }
        let a_ok = a_spans.iter().all(|&(s, pa)| {
            b.eval_at(faces, 1.0 - s)
                .is_some_and(|pb| dist3(pa, pb) <= tol)
        });
        let b_ok = b_spans.iter().all(|&(s, pb)| {
            a.eval_at(faces, 1.0 - s)
                .is_some_and(|pa| dist3(pa, pb) <= tol)
        });
        if a_ok && b_ok {
            return true;
        }
    }
    if dist3(a.pts[0], b.pts[4]) > tol || dist3(a.pts[4], b.pts[0]) > tol {
        return false;
    }
    let Some((false, lo1, hi1)) = sub_edge_coverage_dir(a, b, faces, tol) else {
        return false;
    };
    let Some((false, lo2, hi2)) = sub_edge_coverage_dir(b, a, faces, tol) else {
        return false;
    };
    lo1 <= 1e-5 && hi1 >= 1.0 - 1e-5 && lo2 <= 1e-5 && hi2 >= 1.0 - 1e-5
}

fn edges_match_same_verified(
    a: EdgeRef,
    b: EdgeRef,
    faces: &[(&SurfaceRecord, bool)],
    tol: f64,
) -> bool {
    if !edges_aabb_near(&a, &b, tol) {
        return false;
    }
    if edges_match_same_fast(&a, &b, tol) {
        if let (Some(a_spans), Some(b_spans)) = (
            edge_interior_span_samples(a, faces),
            edge_interior_span_samples(b, faces),
        ) {
            if a_spans.is_empty() && b_spans.is_empty() {
                return true;
            }
            let a_ok = a_spans
                .iter()
                .all(|&(s, pa)| b.eval_at(faces, s).is_some_and(|pb| dist3(pa, pb) <= tol));
            let b_ok = b_spans
                .iter()
                .all(|&(s, pb)| a.eval_at(faces, s).is_some_and(|pa| dist3(pa, pb) <= tol));
            if a_ok && b_ok {
                return true;
            }
        }
    }
    matches!(sub_edge_coverage_dir(a, b, faces, tol), Some((true, _, _)))
        || matches!(sub_edge_coverage_dir(b, a, faces, tol), Some((true, _, _)))
}

/// Attempt to cover unmatched edge `host_idx` using two or more disjoint, opposite-oriented
/// sub-edges from `neighbors`. Rejects any overlapping/excess incidence on the seam.
fn try_cover_split_edge(
    host_idx: usize,
    active: &[EdgeRef],
    neighbors: &[usize],
    matched: &mut [bool],
    faces: &[(&SurfaceRecord, bool)],
    tol: f64,
) -> bool {
    let Some(host) = active.get(host_idx).copied() else {
        return false;
    };
    let mut pieces: Vec<(f64, f64, usize)> = Vec::new();
    for &j in neighbors {
        if j == host_idx || matched.get(j).copied().unwrap_or(true) {
            continue;
        }
        let Some(&cand) = active.get(j) else {
            continue;
        };
        if let Some((same_dir, lo, hi)) = sub_edge_coverage_dir(host, cand, faces, tol) {
            if same_dir {
                return false;
            }
            pieces.push((lo, hi, j));
        }
    }
    if pieces.len() < 2 {
        return false;
    }
    pieces.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));

    // Require every opposite piece along this host to form a single exact partition of [0, 1].
    let mut cursor = 0.0_f64;
    let mut chosen: Vec<usize> = Vec::with_capacity(pieces.len());
    for (lo, hi, j) in pieces {
        if (lo - cursor).abs() <= 1e-5 && hi > cursor + 1e-6 {
            chosen.push(j);
            cursor = hi;
        } else {
            return false;
        }
    }
    if chosen.len() < 2 || (cursor - 1.0).abs() > 1e-5 {
        return false;
    }
    if let Some(slot) = matched.get_mut(host_idx) {
        *slot = true;
    }
    for j in chosen {
        if let Some(slot) = matched.get_mut(j) {
            *slot = true;
        }
    }
    true
}

/// Verify that the untrimmed NURBS boundary faces form an oriented closed 2-manifold boundary
/// without duplicate faces, excess seam incidences, or unpaired edges (supporting 1-to-1,
/// differently parameterized, and split-seam edges).
fn check_nurbs_boundary_closed(
    faces: &[(&SurfaceRecord, bool)],
    anchor: P3,
) -> Result<f64, VolumeMomentsError> {
    let mut raw_edges = Vec::with_capacity(faces.len() * 4);
    let mut max_extent = 0.0_f64;

    for (face_idx, &(srf, reversed)) in faces.iter().enumerate() {
        let u_breaks = knot_breaks(&srf.knots[0], srf.order[0], srf.count[0]);
        let v_breaks = knot_breaks(&srf.knots[1], srf.order[1], srf.count[1]);
        let (Some(&u0), Some(&u1), Some(&v0), Some(&v1)) = (
            u_breaks.first(),
            u_breaks.last(),
            v_breaks.first(),
            v_breaks.last(),
        ) else {
            return Err(VolumeMomentsError::InvalidSurface);
        };
        if u_breaks.len() < 2 || v_breaks.len() < 2 {
            return Err(VolumeMomentsError::InvalidSurface);
        }

        // Oriented CCW parameter-domain boundary loop, reversed if `orientation_reversed` is true.
        let oriented = if reversed {
            [
                (None, Some(v0), u1, u0),
                (Some(u1), None, v1, v0),
                (None, Some(v1), u0, u1),
                (Some(u0), None, v0, v1),
            ]
        } else {
            [
                (None, Some(v0), u0, u1),
                (Some(u1), None, v0, v1),
                (None, Some(v1), u1, u0),
                (Some(u0), None, v1, v0),
            ]
        };
        for (uf, vf, ta, tb) in oriented {
            let e = sample_edge(face_idx, srf, uf, vf, ta, tb)
                .ok_or(VolumeMomentsError::InvalidSurface)?;
            for &p in &e.pts {
                let d = dist3(p, anchor);
                if d > max_extent {
                    max_extent = d;
                }
            }
            raw_edges.push(e);
        }
    }

    if !max_extent.is_finite() || max_extent <= 0.0 {
        return Err(VolumeMomentsError::ZeroOrDegenerateVolume);
    }

    // Separate collapsed-pole detection (floating roundoff) from seam tolerance bounded by shortest edge.
    let degen_tol = 1e-12 * max_extent;
    let mut active: Vec<EdgeRef> = raw_edges
        .into_iter()
        .filter(|e| !edge_is_degenerate(e, degen_tol))
        .collect();
    if active.is_empty() {
        return Err(VolumeMomentsError::ZeroOrDegenerateVolume);
    }
    let min_edge_diag = active
        .iter()
        .map(|e| e.diag)
        .filter(|d| *d > 0.0 && d.is_finite())
        .fold(f64::INFINITY, f64::min);
    let tol = if min_edge_diag.is_finite() {
        (1e-8 * max_extent)
            .min(1e-3 * min_edge_diag)
            .max(1e-12 * max_extent)
    } else {
        1e-8 * max_extent
    };

    active.sort_by(|a, b| a.lo_x().total_cmp(&b.lo_x()));
    let n = active.len();

    // Reject duplicate faces, conflicting orientations, or >2-way seams (only scan j > i in X window).
    for (i, &ei) in active.iter().enumerate() {
        let hi_limit = active.partition_point(|e| e.lo_x() <= ei.hi_x() + tol);
        for &ej in active.iter().take(hi_limit).skip(i + 1) {
            if !edges_aabb_near(&ei, &ej, tol) {
                continue;
            }
            if edges_match_same_verified(ei, ej, faces, tol) {
                return Err(VolumeMomentsError::OpenSurfaceOrSolid);
            }
        }
    }

    let mut matched = vec![false; n];

    // Pass 1: 1-to-1 opposite-direction pairing (only scan j > i in X window).
    for i in 0..n {
        if matched.get(i).copied().unwrap_or(true) {
            continue;
        }
        let Some(ei) = active.get(i).copied() else {
            continue;
        };
        let hi_limit = active.partition_point(|e| e.lo_x() <= ei.hi_x() + tol);
        for (offset, &ej) in active.iter().take(hi_limit).skip(i + 1).enumerate() {
            let j = i + 1 + offset;
            if matched.get(j).copied().unwrap_or(true) || !edges_aabb_near(&ei, &ej, tol) {
                continue;
            }
            if edges_match_opposite(ei, ej, faces, tol) {
                if let Some(slot_i) = matched.get_mut(i) {
                    *slot_i = true;
                }
                if let Some(slot_j) = matched.get_mut(j) {
                    *slot_j = true;
                }
                break;
            }
        }
    }

    // Pass 2: sweep-line AABB adjacency + split-seam coverage over remaining unmatched edges.
    let unmatched_indices: Vec<usize> = (0..n)
        .filter(|&i| !matched.get(i).copied().unwrap_or(true))
        .collect();
    if !unmatched_indices.is_empty() {
        let mut sweep_active: Vec<usize> = Vec::new();
        let mut neighbors: Vec<Vec<usize>> = vec![Vec::new(); n];
        for &idx in &unmatched_indices {
            let cur = active[idx];
            sweep_active.retain(|&u| active[u].hi_x() + tol >= cur.lo_x());
            for &u in &sweep_active {
                if edges_aabb_near(&cur, &active[u], tol) {
                    if let Some(slot) = neighbors.get_mut(idx) {
                        slot.push(u);
                    }
                    if let Some(slot) = neighbors.get_mut(u) {
                        slot.push(idx);
                    }
                }
            }
            sweep_active.push(idx);
        }

        let mut unmatched_order = unmatched_indices;
        unmatched_order.sort_by(|&a, &b| active[b].diag.total_cmp(&active[a].diag));
        for i in unmatched_order {
            if matched.get(i).copied().unwrap_or(true) {
                continue;
            }
            let cand_list = neighbors.get(i).map(Vec::as_slice).unwrap_or(&[]);
            try_cover_split_edge(i, &active, cand_list, &mut matched, faces, tol);
        }
    }

    if matched.iter().any(|&m| !m) {
        return Err(VolumeMomentsError::OpenSurfaceOrSolid);
    }

    Ok(max_extent)
}

#[allow(clippy::too_many_arguments)]
fn quad_rect_moments(
    srf: &SurfaceRecord,
    u_span: (f64, f64),
    v_span: (f64, f64),
    sign: f64,
    anchor: P3,
    nodes: &[f64],
    weights: &[f64],
) -> Option<RawMomentIntegrals> {
    let (u0, u1) = u_span;
    let (v0, v1) = v_span;
    let hu = 0.5 * (u1 - u0);
    let mu = 0.5 * (u0 + u1);
    let hv = 0.5 * (v1 - v0);
    let mv = 0.5 * (v0 + v1);
    let jac = hu * hv;
    let mut acc = RawMomentIntegrals::default();

    for (&xu, &wu) in nodes.iter().zip(weights) {
        let u = mu + hu * xu;
        for (&xv, &wv) in nodes.iter().zip(weights) {
            let v = mv + hv * xv;
            let [p, su, sv] = eval_surface_derivs(srf, u, v)?;
            let q = sub3(p, anchor);
            let n = cross(su, sv);
            let w = wu * wv;
            let da = norm(n);
            let q_dot_n = sign * dot(q, n);

            acc.area += w * da;
            acc.signed_volume += w * q_dot_n;
            for k in 0..3 {
                acc.flux[k] += w * sign * n[k];
                acc.mom1[k] += w * q_dot_n * q[k];
            }
            acc.mom2[0] += w * q_dot_n * q[0] * q[0];
            acc.mom2[1] += w * q_dot_n * q[1] * q[1];
            acc.mom2[2] += w * q_dot_n * q[2] * q[2];
            acc.mom2[3] += w * q_dot_n * q[0] * q[1];
            acc.mom2[4] += w * q_dot_n * q[0] * q[2];
            acc.mom2[5] += w * q_dot_n * q[1] * q[2];
        }
    }

    acc.area *= jac;
    acc.signed_volume *= jac / 3.0;
    for k in 0..3 {
        acc.flux[k] *= jac;
        acc.mom1[k] *= jac / 4.0;
    }
    for m2 in &mut acc.mom2 {
        *m2 *= jac / 5.0;
    }
    Some(acc)
}

#[allow(clippy::too_many_arguments)]
fn integrate_rect_moments(
    srf: &SurfaceRecord,
    u0: f64,
    u1: f64,
    v0: f64,
    v1: f64,
    sign: f64,
    anchor: P3,
    lo_rule: (&[f64], &[f64]),
    hi_rule: (&[f64], &[f64]),
    depth: usize,
    allow_subdiv: bool,
) -> Option<AccumWithErr> {
    let lo = quad_rect_moments(srf, (u0, u1), (v0, v1), sign, anchor, lo_rule.0, lo_rule.1)?;
    let hi = quad_rect_moments(srf, (u0, u1), (v0, v1), sign, anchor, hi_rule.0, hi_rule.1)?;

    let vol_diff = (hi.signed_volume - lo.signed_volume).abs();
    let mut mom1_diff = [0.0; 3];
    let mut mom2_diff = [0.0; 6];
    let mut bad = vol_diff > SUBDIV_REL_TOL * hi.signed_volume.abs().max(1e-30);
    for (diff, (&h, &l)) in mom1_diff.iter_mut().zip(hi.mom1.iter().zip(lo.mom1.iter())) {
        let d = (h - l).abs();
        *diff = d;
        if d > SUBDIV_REL_TOL * h.abs().max(1e-30) {
            bad = true;
        }
    }
    for (diff, (&h, &l)) in mom2_diff.iter_mut().zip(hi.mom2.iter().zip(lo.mom2.iter())) {
        let d = (h - l).abs();
        *diff = d;
        if d > SUBDIV_REL_TOL * h.abs().max(1e-30) {
            bad = true;
        }
    }

    if allow_subdiv && depth < MAX_SUBDIV_DEPTH && bad {
        let um = 0.5 * (u0 + u1);
        let vm = 0.5 * (v0 + v1);
        let mut total = AccumWithErr::default();
        for &(ua, ub) in &[(u0, um), (um, u1)] {
            for &(va, vb) in &[(v0, vm), (vm, v1)] {
                total.add_assign(integrate_rect_moments(
                    srf,
                    ua,
                    ub,
                    va,
                    vb,
                    sign,
                    anchor,
                    lo_rule,
                    hi_rule,
                    depth + 1,
                    true,
                )?);
            }
        }
        return Some(total);
    }

    let vol_err = vol_diff.max(hi.signed_volume.abs() * 1e-14);
    let mut mom1_err = [0.0; 3];
    let mut mom2_err = [0.0; 6];
    for ((err, &diff), &h) in mom1_err
        .iter_mut()
        .zip(mom1_diff.iter())
        .zip(hi.mom1.iter())
    {
        *err = diff.max(h.abs() * 1e-14);
    }
    for ((err, &diff), &h) in mom2_err
        .iter_mut()
        .zip(mom2_diff.iter())
        .zip(hi.mom2.iter())
    {
        *err = diff.max(h.abs() * 1e-14);
    }

    Some(AccumWithErr {
        val: hi,
        vol_err,
        mom1_err,
        mom2_err,
    })
}

/// Compute exact volume moments for a closed solid bounded by untrimmed NURBS faces.
///
/// Refuses open surfaces, open polysurfaces, invalid NURBS surfaces, or zero-volume solids.
pub fn nurbs_solid_volume_moments(
    faces: &[NurbsFaceInput<'_>],
) -> Result<VolumeMomentsResult, VolumeMomentsError> {
    if faces.is_empty() {
        return Err(VolumeMomentsError::EmptyInput);
    }
    if faces.len() > MAX_NURBS_FACES {
        return Err(VolumeMomentsError::LimitExceeded);
    }
    // Validate declared orders, counts, and slice lengths before allocating owned buffers.
    for f in faces {
        if f.order[0] < 2 || f.order[1] < 2 || f.count[0] < f.order[0] || f.count[1] < f.order[1] {
            return Err(VolumeMomentsError::InvalidSurface);
        }
        let expected_ku = f.count[0]
            .checked_add(f.order[0])
            .and_then(|n| n.checked_sub(2))
            .ok_or(VolumeMomentsError::InvalidSurface)?;
        let expected_kv = f.count[1]
            .checked_add(f.order[1])
            .and_then(|n| n.checked_sub(2))
            .ok_or(VolumeMomentsError::InvalidSurface)?;
        if f.knots_u.len() != expected_ku || f.knots_v.len() != expected_kv {
            return Err(VolumeMomentsError::InvalidSurface);
        }
        let cv_dim = if f.rational { 4usize } else { 3usize };
        let expected_cvs = f.count[0]
            .checked_mul(f.count[1])
            .and_then(|n| n.checked_mul(cv_dim))
            .ok_or(VolumeMomentsError::InvalidSurface)?;
        if f.cvs.len() != expected_cvs {
            return Err(VolumeMomentsError::InvalidSurface);
        }
    }
    let records: Vec<(SurfaceRecord, bool)> = faces
        .iter()
        .map(|f| {
            (
                SurfaceRecord {
                    rational: f.rational,
                    order: f.order,
                    count: f.count,
                    knots: [f.knots_u.to_vec(), f.knots_v.to_vec()],
                    cvs: f.cvs.to_vec(),
                },
                f.orientation_reversed,
            )
        })
        .collect();
    let refs: Vec<(&SurfaceRecord, bool)> = records.iter().map(|(s, rev)| (s, *rev)).collect();
    nurbs_records_volume_moments(&refs)
}

pub(crate) fn nurbs_records_volume_moments(
    faces: &[(&SurfaceRecord, bool)],
) -> Result<VolumeMomentsResult, VolumeMomentsError> {
    if faces.is_empty() {
        return Err(VolumeMomentsError::EmptyInput);
    }
    if faces.len() > MAX_NURBS_FACES {
        return Err(VolumeMomentsError::LimitExceeded);
    }
    for &(srf, _) in faces {
        if !validate_surface(srf) {
            return Err(VolumeMomentsError::InvalidSurface);
        }
    }
    let anchor = surface_first_point(faces[0].0).ok_or(VolumeMomentsError::InvalidSurface)?;
    let scale = check_nurbs_boundary_closed(faces, anchor)?;

    let (bi_lo_n, bi_lo_w) = gauss_legendre(BILINEAR_LOW_ORDER);
    let (bi_hi_n, bi_hi_w) = gauss_legendre(BILINEAR_HIGH_ORDER);
    let (cu_lo_n, cu_lo_w) = gauss_legendre(CURVED_LOW_ORDER);
    let (cu_hi_n, cu_hi_w) = gauss_legendre(CURVED_HIGH_ORDER);

    let mut total = AccumWithErr::default();
    for &(srf, reversed) in faces {
        let u_breaks = knot_breaks(&srf.knots[0], srf.order[0], srf.count[0]);
        let v_breaks = knot_breaks(&srf.knots[1], srf.order[1], srf.count[1]);
        if u_breaks.len() < 2 || v_breaks.len() < 2 {
            return Err(VolumeMomentsError::InvalidSurface);
        }
        let bilinear = srf.order[0] <= 2 && srf.order[1] <= 2 && !srf.rational;
        let (lo_rule, hi_rule) = if bilinear {
            (
                (bi_lo_n.as_slice(), bi_lo_w.as_slice()),
                (bi_hi_n.as_slice(), bi_hi_w.as_slice()),
            )
        } else {
            (
                (cu_lo_n.as_slice(), cu_lo_w.as_slice()),
                (cu_hi_n.as_slice(), cu_hi_w.as_slice()),
            )
        };
        let sign = if reversed { -1.0 } else { 1.0 };

        for u_span in u_breaks.windows(2) {
            for v_span in v_breaks.windows(2) {
                let piece = integrate_rect_moments(
                    srf, u_span[0], u_span[1], v_span[0], v_span[1], sign, anchor, lo_rule,
                    hi_rule, 0, !bilinear,
                )
                .ok_or(VolumeMomentsError::NonFinite)?;
                total.add_assign(piece);
            }
        }
    }

    // Closed boundary surfaces must have zero net outward flux ∬ dA = 0.
    let flux_norm = norm(total.val.flux);
    if !flux_norm.is_finite() || !total.val.area.is_finite() {
        return Err(VolumeMomentsError::NonFinite);
    }
    if total.val.area <= 0.0 {
        return Err(VolumeMomentsError::ZeroOrDegenerateVolume);
    }
    if flux_norm > 1e-6 * total.val.area {
        return Err(VolumeMomentsError::OpenSurfaceOrSolid);
    }

    finalize_anchored(total, anchor, scale)
}

#[inline]
fn read_vertex(vertices: &[f64], idx: u32, vertex_count: usize) -> Result<P3, VolumeMomentsError> {
    let i = idx as usize;
    if i >= vertex_count {
        return Err(VolumeMomentsError::MalformedMesh);
    }
    let base = i.checked_mul(3).ok_or(VolumeMomentsError::MalformedMesh)?;
    let x = *vertices
        .get(base)
        .ok_or(VolumeMomentsError::MalformedMesh)?;
    let y = *vertices
        .get(base + 1)
        .ok_or(VolumeMomentsError::MalformedMesh)?;
    let z = *vertices
        .get(base + 2)
        .ok_or(VolumeMomentsError::MalformedMesh)?;
    Ok([x, y, z])
}

/// Verify that a triangle mesh is a closed, consistently oriented 2-manifold without
/// boundary edges or pinched non-manifold vertices.
fn check_mesh_closed_manifold(
    triangles: &[u32],
    vertex_count: usize,
) -> Result<(), VolumeMomentsError> {
    let tri_count = triangles.len() / 3;
    let edge_count = tri_count
        .checked_mul(3)
        .ok_or(VolumeMomentsError::LimitExceeded)?;
    let mut edges: Vec<(u32, u32, bool)> = Vec::with_capacity(edge_count);
    let mut corners: Vec<(u32, u32, u32)> = Vec::with_capacity(edge_count);
    let mut deg = vec![0usize; vertex_count];

    for tri in triangles.chunks_exact(3) {
        let a = tri[0];
        let b = tri[1];
        let c = tri[2];
        if a as usize >= vertex_count || b as usize >= vertex_count || c as usize >= vertex_count {
            return Err(VolumeMomentsError::MalformedMesh);
        }
        if a == b || b == c || c == a {
            return Err(VolumeMomentsError::MalformedMesh);
        }
        for &(u, v, w) in &[(a, b, c), (b, c, a), (c, a, b)] {
            if u < v {
                edges.push((u, v, true));
            } else {
                edges.push((v, u, false));
            }
            corners.push((u, v, w));
            if let Some(d) = deg.get_mut(u as usize) {
                *d += 1;
            }
        }
    }

    if !edges.len().is_multiple_of(2) {
        return Err(VolumeMomentsError::OpenSurfaceOrSolid);
    }
    edges.sort_unstable();

    let mut idx = 0usize;
    while idx < edges.len() {
        let e0 = edges
            .get(idx)
            .ok_or(VolumeMomentsError::OpenSurfaceOrSolid)?;
        let e1 = edges
            .get(idx + 1)
            .ok_or(VolumeMomentsError::OpenSurfaceOrSolid)?;
        if e0.0 != e1.0 || e0.1 != e1.1 || e0.2 == e1.2 {
            return Err(VolumeMomentsError::OpenSurfaceOrSolid);
        }
        if let Some(e2) = edges.get(idx + 2) {
            if e2.0 == e0.0 && e2.1 == e0.1 {
                return Err(VolumeMomentsError::OpenSurfaceOrSolid);
            }
        }
        idx += 2;
    }

    // Check single connected triangle fan around every referenced vertex.
    corners.sort_unstable();
    let mut ci = 0usize;
    while ci < corners.len() {
        let (v, first_out, mut prev_in) = *corners
            .get(ci)
            .ok_or(VolumeMomentsError::OpenSurfaceOrSolid)?;
        let expected_deg = *deg
            .get(v as usize)
            .ok_or(VolumeMomentsError::OpenSurfaceOrSolid)?;
        let mut visited = 1usize;
        while visited < expected_deg {
            let Ok(pos) = corners.binary_search_by_key(&(v, prev_in), |&(u, out, _)| (u, out))
            else {
                return Err(VolumeMomentsError::OpenSurfaceOrSolid);
            };
            let (_, _, next_prev) = *corners
                .get(pos)
                .ok_or(VolumeMomentsError::OpenSurfaceOrSolid)?;
            prev_in = next_prev;
            visited += 1;
            if prev_in == first_out && visited < expected_deg {
                return Err(VolumeMomentsError::OpenSurfaceOrSolid);
            }
        }
        if prev_in != first_out {
            return Err(VolumeMomentsError::OpenSurfaceOrSolid);
        }
        ci += expected_deg;
    }

    Ok(())
}

struct DisjointSet {
    parent: Vec<usize>,
}

impl DisjointSet {
    fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while let Some(&p) = self.parent.get(x) {
            if p == x {
                break;
            }
            let gp = self.parent.get(p).copied().unwrap_or(p);
            if let Some(slot) = self.parent.get_mut(x) {
                *slot = gp;
            }
            x = gp;
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
            if let Some(slot) = self.parent.get_mut(hi) {
                *slot = lo;
            }
        }
    }
}

struct ShellMoments {
    anchor: P3,
    d: P3,
    signed_vol: f64,
    vol_err: f64,
    centroid_err: P3,
    j_c: J6,
    j_c_err: J6,
    extent: f64,
}

fn integrate_mesh_shell(
    vertices: &[f64],
    triangles: &[u32],
    tri_indices: &[usize],
    vertex_count: usize,
) -> Result<(ShellMoments, AccumWithErr, P3), VolumeMomentsError> {
    let first_tri = *tri_indices.first().ok_or(VolumeMomentsError::EmptyInput)?;
    let first_vert = *triangles
        .get(first_tri * 3)
        .ok_or(VolumeMomentsError::MalformedMesh)?;
    let anchor = read_vertex(vertices, first_vert, vertex_count)?;
    let mut extent = 0.0_f64;
    let mut acc = AccumWithErr::default();

    for &t_idx in tri_indices {
        let base = t_idx * 3;
        let va = read_vertex(
            vertices,
            *triangles
                .get(base)
                .ok_or(VolumeMomentsError::MalformedMesh)?,
            vertex_count,
        )?;
        let vb = read_vertex(
            vertices,
            *triangles
                .get(base + 1)
                .ok_or(VolumeMomentsError::MalformedMesh)?,
            vertex_count,
        )?;
        let vc = read_vertex(
            vertices,
            *triangles
                .get(base + 2)
                .ok_or(VolumeMomentsError::MalformedMesh)?,
            vertex_count,
        )?;
        // Reject geometrically degenerate (zero-area / collinear) triangles even with distinct indices.
        let e1 = sub3(vb, va);
        let e2 = sub3(vc, va);
        let e3 = sub3(vc, vb);
        let max_e = norm(e1).max(norm(e2)).max(norm(e3));
        if !max_e.is_finite() || max_e <= 0.0 {
            return Err(VolumeMomentsError::MalformedMesh);
        }
        let u1 = [e1[0] / max_e, e1[1] / max_e, e1[2] / max_e];
        let u2 = [e2[0] / max_e, e2[1] / max_e, e2[2] / max_e];
        if norm(cross(u1, u2)) <= 1e-14 {
            return Err(VolumeMomentsError::MalformedMesh);
        }

        let p = sub3(va, anchor);
        let q = sub3(vb, anchor);
        let r = sub3(vc, anchor);
        extent = extent.max(norm(p)).max(norm(q)).max(norm(r));

        let vt = dot(p, cross(q, r)) / 6.0;
        let s = add3(add3(p, q), r);
        let w1 = vt / 4.0;
        let w2 = vt / 20.0;

        acc.val.signed_volume += vt;
        for (acc_m, &sk) in acc.val.mom1.iter_mut().zip(s.iter()) {
            *acc_m += w1 * sk;
        }
        acc.val.mom2[0] += w2 * (p[0] * p[0] + q[0] * q[0] + r[0] * r[0] + s[0] * s[0]);
        acc.val.mom2[1] += w2 * (p[1] * p[1] + q[1] * q[1] + r[1] * r[1] + s[1] * s[1]);
        acc.val.mom2[2] += w2 * (p[2] * p[2] + q[2] * q[2] + r[2] * r[2] + s[2] * s[2]);
        acc.val.mom2[3] += w2 * (p[0] * p[1] + q[0] * q[1] + r[0] * r[1] + s[0] * s[1]);
        acc.val.mom2[4] += w2 * (p[0] * p[2] + q[0] * q[2] + r[0] * r[2] + s[0] * s[2]);
        acc.val.mom2[5] += w2 * (p[1] * p[2] + q[1] * q[2] + r[1] * r[2] + s[1] * s[2]);
    }

    if !extent.is_finite()
        || extent <= 0.0
        || !acc.val.signed_volume.is_finite()
        || !all_finite(&acc.val.mom1)
        || !all_finite(&acc.val.mom2)
    {
        return Err(VolumeMomentsError::NonFinite);
    }
    let min_vol = 1e-15 * extent.dpowi(3);
    let abs_vol = acc.val.signed_volume.abs();
    if abs_vol <= min_vol {
        return Err(VolumeMomentsError::ZeroOrDegenerateVolume);
    }

    let sv = acc.val.signed_volume;
    let d = [
        acc.val.mom1[0] / sv,
        acc.val.mom1[1] / sv,
        acc.val.mom1[2] / sv,
    ];
    let j_c: J6 = [
        acc.val.mom2[0] - sv * d[0] * d[0],
        acc.val.mom2[1] - sv * d[1] * d[1],
        acc.val.mom2[2] - sv * d[2] * d[2],
        acc.val.mom2[3] - sv * d[0] * d[1],
        acc.val.mom2[4] - sv * d[0] * d[2],
        acc.val.mom2[5] - sv * d[1] * d[2],
    ];
    let v_err = abs_vol * 1e-14;
    let size = det_cbrt(abs_vol);
    let centroid_err = [size * 1e-13; 3];
    let j_c_err = [
        j_c[0].abs() * 1e-14,
        j_c[1].abs() * 1e-14,
        j_c[2].abs() * 1e-14,
        j_c[3].abs() * 1e-14,
        j_c[4].abs() * 1e-14,
        j_c[5].abs() * 1e-14,
    ];
    Ok((
        ShellMoments {
            anchor,
            d,
            signed_vol: sv,
            vol_err: v_err,
            centroid_err,
            j_c,
            j_c_err,
            extent,
        },
        acc,
        anchor,
    ))
}

fn combine_mesh_shells(shells: &[ShellMoments]) -> Result<VolumeMomentsResult, VolumeMomentsError> {
    let ref_anchor = shells[0].anchor;
    let mut total_signed_vol = 0.0_f64;
    let mut sum_abs_vol = 0.0_f64;
    let mut total_v_err = 0.0_f64;
    let mut max_extent = 0.0_f64;
    for s in shells {
        total_signed_vol += s.signed_vol;
        sum_abs_vol += s.signed_vol.abs();
        total_v_err += s.vol_err;
        if s.extent > max_extent {
            max_extent = s.extent;
        }
    }
    let min_vol = (1e-15 * max_extent.dpowi(3)).max(1e-15 * sum_abs_vol);
    if !total_signed_vol.is_finite() || total_signed_vol.abs() <= min_vol {
        return Err(VolumeMomentsError::ZeroOrDegenerateVolume);
    }

    let orient = if total_signed_vol < 0.0 { -1.0 } else { 1.0 };
    let total_v = total_signed_vol.abs();

    // Retain anchor + local offset `d` separately until after parallel-axis shifting so large
    // world coordinates (e.g. ~2^53) never lose sub-ULP precision before subtracting shells.
    let mut m1_local = [0.0_f64; 3];
    for s in shells {
        let p_local = add3(sub3(s.anchor, ref_anchor), s.d);
        let sv = orient * s.signed_vol;
        for (acc, &pk) in m1_local.iter_mut().zip(p_local.iter()) {
            *acc += sv * pk;
        }
    }
    let delta = [
        m1_local[0] / total_v,
        m1_local[1] / total_v,
        m1_local[2] / total_v,
    ];
    let centroid = add3(ref_anchor, delta);
    if !all_finite(&centroid) {
        return Err(VolumeMomentsError::NonFinite);
    }

    let mut centroid_err = [0.0_f64; 3];
    for (axis, cerr) in centroid_err.iter_mut().enumerate() {
        let mut num = 0.0_f64;
        for s in shells {
            let offset = (s.anchor[axis] - ref_anchor[axis]) - delta[axis] + s.d[axis];
            num += s.signed_vol.abs() * s.centroid_err[axis] + offset.abs() * s.vol_err;
        }
        *cerr = (num / total_v).max(det_cbrt(total_v) * 1e-13);
    }

    let mut j_c = [0.0_f64; 6];
    let mut j_c_err = [0.0_f64; 6];
    let mut j_w_err = [0.0_f64; 6];
    let pairs = [(0usize, 0usize), (1, 1), (2, 2), (0, 1), (0, 2), (1, 2)];
    for s in shells {
        let sv = orient * s.signed_vol;
        let sv_abs = sv.abs();
        let d = add3(sub3(sub3(s.anchor, ref_anchor), delta), s.d);
        let d_err = [
            s.centroid_err[0] + centroid_err[0],
            s.centroid_err[1] + centroid_err[1],
            s.centroid_err[2] + centroid_err[2],
        ];
        for (idx, &(i, k)) in pairs.iter().enumerate() {
            j_c[idx] += orient * s.j_c[idx] + (sv * d[i]) * d[k];
            let shift_err = (sv_abs * d[i].abs()) * d_err[k]
                + (sv_abs * d[k].abs()) * d_err[i]
                + (s.vol_err * d[i].abs()) * d[k].abs();
            j_c_err[idx] += s.j_c_err[idx] + shift_err;
        }
    }

    for (idx, &(i, k)) in pairs.iter().enumerate() {
        j_c_err[idx] = j_c_err[idx].max(j_c[idx].abs() * 1e-14);
        let j_w_ik = j_c[idx] + (total_v * centroid[i]) * centroid[k];
        let shift_w = (total_v * centroid[i].abs()) * centroid_err[k]
            + (total_v * centroid[k].abs()) * centroid_err[i]
            + (total_v_err * centroid[i].abs()) * centroid[k].abs();
        j_w_err[idx] = (j_c_err[idx] + shift_w).max(j_w_ik.abs() * 1e-14);
    }

    finalize_from_centroid_j6(
        total_v,
        total_v_err,
        centroid,
        centroid_err,
        j_c,
        j_c_err,
        j_w_err,
    )
}

/// Compute exact volume moments for a closed manifold triangle mesh via tetrahedral divergence.
///
/// Decomposes disconnected shells cleanly so inter-shell distances never distort degeneracy
/// checks or cause cancellation, while preserving signed cavity shell contributions.
///
/// `vertices` is a flat `[x0, y0, z0, ...]` buffer and `triangles` is a flat
/// 0-based `[i0, i1, i2, ...]` index buffer.
pub fn mesh_volume_moments(
    vertices: &[f64],
    triangles: &[u32],
) -> Result<VolumeMomentsResult, VolumeMomentsError> {
    if !vertices.len().is_multiple_of(3) || !triangles.len().is_multiple_of(3) {
        return Err(VolumeMomentsError::MalformedMesh);
    }
    let vertex_count = vertices.len() / 3;
    let tri_count = triangles.len() / 3;
    if vertex_count == 0 || tri_count == 0 {
        return Err(VolumeMomentsError::EmptyInput);
    }
    if vertex_count > MAX_MESH_VERTICES || tri_count > MAX_MESH_TRIANGLES {
        return Err(VolumeMomentsError::LimitExceeded);
    }
    if !all_finite(vertices) {
        return Err(VolumeMomentsError::NonFinite);
    }

    check_mesh_closed_manifold(triangles, vertex_count)?;

    let mut dsu = DisjointSet::new(vertex_count);
    for tri in triangles.chunks_exact(3) {
        dsu.union(tri[0] as usize, tri[1] as usize);
        dsu.union(tri[1] as usize, tri[2] as usize);
    }
    let mut grouped: Vec<(usize, usize)> = Vec::with_capacity(tri_count);
    for (t_idx, tri) in triangles.chunks_exact(3).enumerate() {
        grouped.push((dsu.find(tri[0] as usize), t_idx));
    }
    grouped.sort_unstable();

    let mut shells: Vec<ShellMoments> = Vec::new();
    let mut single: Option<(AccumWithErr, P3, f64)> = None;
    let mut start = 0usize;
    while start < grouped.len() {
        let root = grouped[start].0;
        let mut end = start + 1;
        while end < grouped.len() && grouped[end].0 == root {
            end += 1;
        }
        let tri_indices: Vec<usize> = grouped[start..end].iter().map(|&(_, ti)| ti).collect();
        let (shell, acc, anchor) =
            integrate_mesh_shell(vertices, triangles, &tri_indices, vertex_count)?;
        if start == 0 && end == grouped.len() {
            single = Some((acc, anchor, shell.extent));
        }
        shells.push(shell);
        start = end;
    }

    if let Some((acc, anchor, extent)) = single {
        return finalize_anchored(acc, anchor, extent);
    }
    if shells.is_empty() {
        return Err(VolumeMomentsError::EmptyInput);
    }
    combine_mesh_shells(&shells)
}

/// Combine multiple closed solids' volume moments via the exact parallel-axis theorem.
pub fn combine_volume_moments(
    parts: &[VolumeMomentsResult],
) -> Result<VolumeMomentsResult, VolumeMomentsError> {
    if parts.is_empty() {
        return Err(VolumeMomentsError::EmptyInput);
    }
    if parts.len() > MAX_COMBINE_PARTS {
        return Err(VolumeMomentsError::LimitExceeded);
    }

    let origin = parts[0].centroid;
    if !all_finite(&origin) {
        return Err(VolumeMomentsError::NonFinite);
    }

    let mut total_v = 0.0_f64;
    let mut total_v_err = 0.0_f64;
    let mut m1_local = [0.0_f64; 3];
    for part in parts {
        if !part.is_valid() {
            return Err(VolumeMomentsError::NonFinite);
        }
        total_v += part.volume;
        total_v_err += part.volume_err;
        let d_local = sub3(part.centroid, origin);
        for (acc, (&dk, &v)) in m1_local
            .iter_mut()
            .zip(d_local.iter().zip(std::iter::repeat(&part.volume)))
        {
            *acc += v * dk;
        }
    }
    if !total_v.is_finite() || total_v <= 0.0 || !total_v_err.is_finite() {
        return Err(VolumeMomentsError::NonFinite);
    }

    let delta = [
        m1_local[0] / total_v,
        m1_local[1] / total_v,
        m1_local[2] / total_v,
    ];
    let centroid = add3(origin, delta);
    if !all_finite(&centroid) {
        return Err(VolumeMomentsError::NonFinite);
    }

    let mut centroid_err = [0.0_f64; 3];
    for (axis, cerr) in centroid_err.iter_mut().enumerate() {
        let mut num = 0.0_f64;
        for part in parts {
            let offset = (part.centroid[axis] - origin[axis]) - delta[axis];
            num += part.volume * part.centroid_err[axis] + offset.abs() * part.volume_err;
        }
        *cerr = (num / total_v).max(det_cbrt(total_v) * 1e-13);
    }

    let mut j_c = [0.0_f64; 6];
    let mut j_c_err = [0.0_f64; 6];
    let mut j_w_err = [0.0_f64; 6];
    let pairs = [(0usize, 0usize), (1, 1), (2, 2), (0, 1), (0, 2), (1, 2)];

    for part in parts {
        let part_jc = j6_from_inertia(part.centroid_moments, part.centroid_products);
        let part_jc_err = [
            0.5 * (part.centroid_moments_err[1]
                + part.centroid_moments_err[2]
                + part.centroid_moments_err[0]),
            0.5 * (part.centroid_moments_err[0]
                + part.centroid_moments_err[2]
                + part.centroid_moments_err[1]),
            0.5 * (part.centroid_moments_err[0]
                + part.centroid_moments_err[1]
                + part.centroid_moments_err[2]),
            part.centroid_products_err[0],
            part.centroid_products_err[1],
            part.centroid_products_err[2],
        ];
        // Compute offset relative to `origin` before subtracting `delta` to avoid cancellation.
        let d = sub3(sub3(part.centroid, origin), delta);
        let d_err = [
            part.centroid_err[0] + centroid_err[0],
            part.centroid_err[1] + centroid_err[1],
            part.centroid_err[2] + centroid_err[2],
        ];

        for (idx, &(i, k)) in pairs.iter().enumerate() {
            j_c[idx] += part_jc[idx] + (part.volume * d[i]) * d[k];
            let shift_err = (part.volume * d[i].abs()) * d_err[k]
                + (part.volume * d[k].abs()) * d_err[i]
                + (part.volume_err * d[i].abs()) * d[k].abs();
            j_c_err[idx] += part_jc_err[idx] + shift_err;
        }
    }

    for (idx, &(i, k)) in pairs.iter().enumerate() {
        j_c_err[idx] = j_c_err[idx].max(j_c[idx].abs() * 1e-14);
        let j_w_ik = j_c[idx] + (total_v * centroid[i]) * centroid[k];
        let shift_w = (total_v * centroid[i].abs()) * centroid_err[k]
            + (total_v * centroid[k].abs()) * centroid_err[i]
            + (total_v_err * centroid[i].abs()) * centroid[k].abs();
        j_w_err[idx] = (j_c_err[idx] + shift_w).max(j_w_ik.abs() * 1e-14);
    }

    finalize_from_centroid_j6(
        total_v,
        total_v_err,
        centroid,
        centroid_err,
        j_c,
        j_c_err,
        j_w_err,
    )
}

/// Compute exact volume moments for a closed manifold triangle mesh via the C ABI.
///
/// Enforces `MAX_TOTAL_RECORDS` (`65_536`) across `vertex_count + triangle_count + RESULT_LEN`.
/// Returns `0` on success, `ERR_NULL` (`-1`) on null/misaligned/overlapping/wrapping spans,
/// `ERR_INPUT` (`-2`) on malformed/non-finite/zero-volume/limit-exceeded inputs, and
/// `ERR_OPEN` (`2`) if the mesh is open or non-manifold.
///
/// `out` is untouched on any error and written via `std::ptr::copy_nonoverlapping` only on `0`.
///
/// # Safety
/// `vertices` must be readable for `vertex_count * 3` `f64` values, `triangles` must be
/// readable for `triangle_count * 3` `u32` values, and `out` must be writable for
/// `RESULT_LEN` (`41`) `f64` values and disjoint from all input buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_mesh_volume_moments_v1(
    vertices: *const f64,
    vertex_count: usize,
    triangles: *const u32,
    triangle_count: usize,
    out: *mut f64,
) -> i32 {
    if out.is_null() || !crate::raw_span_is_valid(out.cast_const(), RESULT_LEN) {
        return ERR_NULL;
    }
    let Some(vertex_coords_len) = vertex_count.checked_mul(3) else {
        return ERR_NULL;
    };
    let Some(tri_indices_len) = triangle_count.checked_mul(3) else {
        return ERR_NULL;
    };
    if !crate::raw_span_is_valid(vertices, vertex_coords_len)
        || !crate::raw_span_is_valid(triangles, tri_indices_len)
    {
        return ERR_NULL;
    }
    let (Some(vr), Some(tr), Some(or)) = (
        region(vertices, vertex_coords_len),
        region(triangles, tri_indices_len),
        region(out.cast_const(), RESULT_LEN),
    ) else {
        return ERR_NULL;
    };
    if !separate(&[vr, tr], &[or]) {
        return ERR_NULL;
    }
    let Some(total_records) = vertex_count
        .checked_add(triangle_count)
        .and_then(|n| n.checked_add(RESULT_LEN))
    else {
        return ERR_INPUT;
    };
    if total_records > MAX_TOTAL_RECORDS {
        return ERR_INPUT;
    }

    let (Some(verts), Some(tris)) = (
        unsafe { crate::checked_slice(vertices, vertex_coords_len) },
        unsafe { crate::checked_slice(triangles, tri_indices_len) },
    ) else {
        return ERR_NULL;
    };

    match mesh_volume_moments(verts, tris) {
        Ok(res) => {
            let packed = res.to_array();
            unsafe {
                std::ptr::copy_nonoverlapping(packed.as_ptr(), out, RESULT_LEN);
            }
            0
        }
        Err(VolumeMomentsError::OpenSurfaceOrSolid) => ERR_OPEN,
        Err(_) => ERR_INPUT,
    }
}

/// OURS: real cube root through detmath (the determinism lint forbids `f64::cbrt`). Used only
/// for the error-floor length scale, so the 1-ulp-level difference from `cbrt` is immaterial.
fn det_cbrt(x: f64) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    x.signum() * x.abs().dpowf(1.0 / 3.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{FRAC_1_SQRT_2, PI};
    use std::mem::MaybeUninit;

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

    fn box_faces(min: P3, max: P3) -> [SurfaceRecord; 6] {
        let [x0, y0, z0] = min;
        let [x1, y1, z1] = max;
        [
            bilinear_quad([x0, y0, z0], [x0, y1, z0], [x1, y0, z0], [x1, y1, z0]),
            bilinear_quad([x0, y0, z1], [x1, y0, z1], [x0, y1, z1], [x1, y1, z1]),
            bilinear_quad([x0, y0, z0], [x1, y0, z0], [x0, y0, z1], [x1, y0, z1]),
            bilinear_quad([x0, y1, z0], [x0, y1, z1], [x1, y1, z0], [x1, y1, z1]),
            bilinear_quad([x0, y0, z0], [x0, y0, z1], [x0, y1, z0], [x0, y1, z1]),
            bilinear_quad([x1, y0, z0], [x1, y1, z0], [x1, y0, z1], [x1, y1, z1]),
        ]
    }

    fn rational_sphere(origin: P3, r: f64) -> SurfaceRecord {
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

    fn rational_cylinder_wall(r: f64, z0: f64, z1: f64) -> SurfaceRecord {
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
            cvs.extend_from_slice(&[x * w, y * w, z0 * w, w]);
            cvs.extend_from_slice(&[x * w, y * w, z1 * w, w]);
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

    fn rational_disk_cap(r: f64, z: f64) -> SurfaceRecord {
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
            cvs.extend_from_slice(&[0.0, 0.0, z * w, w]);
            cvs.extend_from_slice(&[r * cx * w, r * cy * w, z * w, w]);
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

    #[test]
    fn box_a_b_c_exact_moments_axes_and_radii() {
        let faces = box_faces([1.0, 2.0, -1.0], [3.0, 5.0, 4.0]);
        let refs: Vec<(&SurfaceRecord, bool)> = faces.iter().map(|f| (f, false)).collect();
        let res = nurbs_records_volume_moments(&refs).unwrap();

        let (a, b, c) = (2.0_f64, 3.0_f64, 5.0_f64);
        let m = a * b * c;
        let want_c = [2.0, 3.5, 1.5];
        let want_ic = [
            m * (b * b + c * c) / 12.0,
            m * (a * a + c * c) / 12.0,
            m * (a * a + b * b) / 12.0,
        ];
        assert!((res.volume - m).abs() < 1e-11);
        for k in 0..3 {
            assert!((res.centroid[k] - want_c[k]).abs() < 1e-11);
            assert!(
                (res.centroid_moments[k] - want_ic[k]).abs() < 1e-9,
                "I_{k}: got {}, want {}",
                res.centroid_moments[k],
                want_ic[k]
            );
            assert!(res.centroid_products[k].abs() < 1e-11);
        }
        assert!((res.principal_moments[0] - want_ic[2]).abs() < 1e-9);
        assert!((res.principal_moments[1] - want_ic[1]).abs() < 1e-9);
        assert!((res.principal_moments[2] - want_ic[0]).abs() < 1e-9);
        assert!((res.principal_radii_of_gyration[0] - (want_ic[2] / m).sqrt()).abs() < 1e-11);
    }

    #[test]
    fn sphere_exact_rational_moments() {
        let r = 3.5_f64;
        let sphere = rational_sphere([1.0, -2.0, 4.0], r);
        let res = nurbs_records_volume_moments(&[(&sphere, false)]).unwrap();
        let m = (4.0 / 3.0) * PI * r * r * r;
        let want_ic = 0.4 * m * r * r;
        assert!((res.volume - m).abs() / m < 1e-10);
        for k in 0..3 {
            assert!((res.centroid_moments[k] - want_ic).abs() / want_ic < 1e-9);
            assert!(res.centroid_products[k].abs() / want_ic < 1e-10);
        }
    }

    #[test]
    fn cylinder_exact_rational_moments() {
        let (r, h) = (2.5_f64, 7.0_f64);
        let wall = rational_cylinder_wall(r, 0.0, h);
        let bot = rational_disk_cap(r, 0.0);
        let top = rational_disk_cap(r, h);
        let res =
            nurbs_records_volume_moments(&[(&wall, false), (&bot, false), (&top, true)]).unwrap();
        let m = PI * r * r * h;
        let want_iz = 0.5 * m * r * r;
        let want_ixy = m * (3.0 * r * r + h * h) / 12.0;

        assert!((res.volume - m).abs() / m < 1e-10);
        assert!((res.centroid[2] - 0.5 * h).abs() < 1e-10);
        assert!((res.centroid_moments[0] - want_ixy).abs() / want_ixy < 1e-9);
        assert!((res.centroid_moments[1] - want_ixy).abs() / want_ixy < 1e-9);
        assert!((res.centroid_moments[2] - want_iz).abs() / want_iz < 1e-9);
    }

    #[test]
    fn open_nurbs_and_open_mesh_refused() {
        let wall = rational_cylinder_wall(2.0, 0.0, 5.0);
        assert_eq!(
            nurbs_records_volume_moments(&[(&wall, false)]),
            Err(VolumeMomentsError::OpenSurfaceOrSolid)
        );
        let faces = box_faces([0.0, 0.0, 0.0], [1.0, 1.0, 1.0]);
        let open_box: Vec<(&SurfaceRecord, bool)> =
            faces.iter().take(5).map(|f| (f, false)).collect();
        assert_eq!(
            nurbs_records_volume_moments(&open_box),
            Err(VolumeMomentsError::OpenSurfaceOrSolid)
        );
    }

    #[test]
    fn c_abi_mesh_moments_maybe_uninit_and_overlap_checks() {
        let verts = [
            0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 2.0, 3.0, 0.0, 0.0, 3.0, 0.0, 0.0, 0.0, 5.0, 2.0, 0.0,
            5.0, 2.0, 3.0, 5.0, 0.0, 3.0, 5.0,
        ];
        let tris: [u32; 36] = [
            0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7, 0, 1, 5, 0, 5, 4, 2, 3, 7, 2, 7, 6, 0, 4, 7, 0, 7,
            3, 1, 2, 6, 1, 6, 5,
        ];

        let mut out = MaybeUninit::<[f64; RESULT_LEN]>::uninit();
        let rc = unsafe {
            narwhal_pure_core_mesh_volume_moments_v1(
                verts.as_ptr(),
                8,
                tris.as_ptr(),
                12,
                out.as_mut_ptr().cast::<f64>(),
            )
        };
        assert_eq!(rc, 0);
        let vals = unsafe { out.assume_init() };
        assert!((vals[0] - 30.0).abs() < 1e-11);

        let mut overlap = [9.0_f64; RESULT_LEN];
        let orig = overlap;
        let rc_overlap = unsafe {
            narwhal_pure_core_mesh_volume_moments_v1(
                overlap.as_ptr(),
                8,
                tris.as_ptr(),
                12,
                overlap.as_mut_ptr(),
            )
        };
        assert_eq!(rc_overlap, ERR_NULL);
        assert_eq!(overlap, orig);

        let mut out_open = [7.0_f64; RESULT_LEN];
        let rc_open = unsafe {
            narwhal_pure_core_mesh_volume_moments_v1(
                verts.as_ptr(),
                8,
                tris.as_ptr(),
                11,
                out_open.as_mut_ptr(),
            )
        };
        assert_eq!(rc_open, ERR_OPEN);
        assert!(out_open.iter().all(|&x| x == 7.0));
    }
}
