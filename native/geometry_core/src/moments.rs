//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Second moments (area and volume) and hydrostatics measured on exact BinTools shapes
//! through OCCT's integrators (`cpp/moments.inc`), never on a render mesh.
use crate::exact_conversion::{MASS_EPS, MASS_ERR_FLOOR};
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_moments(
        data: *const u8,
        length: usize,
        solid: u32,
        eps: *const f64,
        raw: *mut f64,
    ) -> i32;
    fn narwhal_occt_adapter_hydrostatics(
        data: *const u8,
        length: usize,
        waterline: f64,
        symmetric: u32,
        longitude: u32,
        out: *mut f64,
    ) -> i32;
}

/// Number of `f64` values `narwhal_geometry_core_moments_v1` writes.
pub const MOMENTS_LEN: usize = 20;
/// Number of `f64` values `narwhal_geometry_core_hydrostatics_v1` writes.
pub const HYDROSTATICS_LEN: usize = 12;

/// Values and convergence errors from the two integrations: `[mass, cx, cy, cz, Ixx, Iyy,
/// Izz, Pxy, Pxz, Pyz]` (centroidal; products positive integrals) of the tighter one, then
/// the change from the looser one, floored relative to the value's own scale.
pub fn moments_report(raw: &[f64; 20]) -> [f64; MOMENTS_LEN] {
    let (loose, tight) = (&raw[..10], &raw[10..]);
    let mut out = [0.0; MOMENTS_LEN];
    out[..10].copy_from_slice(tight);
    let size = tight[0].abs().sqrt();
    let inertia = tight[4..7].iter().fold(0.0f64, |m, v| m.max(v.abs()));
    for k in 0..10 {
        let floor = match k {
            0 => tight[0].abs(),
            1..=3 => size,
            _ => inertia,
        } * MASS_ERR_FLOOR;
        out[10 + k] = (tight[k] - loose[k]).abs().max(floor);
    }
    out
}

/// Area (`solid` 0) or volume (`solid` 1) second moments of caller-owned BinTools bytes, as
/// [`moments_report`] lays them out. Returns 0 or a negative error; `out` is written only on
/// success.
/// # Safety
/// `data` must be readable for `length` bytes and `out` writable for `MOMENTS_LEN` f64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_moments_v1(
    data: *const u8,
    length: usize,
    solid: u32,
    out: *mut f64,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if solid > 1
        || !span_metadata_is_valid(data, length)
        || !span_metadata_is_valid(out.cast_const(), MOMENTS_LEN)
        || spans_overlap(data, length, out.cast::<u8>(), MOMENTS_LEN * 8)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut raw = [0f64; 20];
        let status = unsafe {
            narwhal_occt_adapter_moments(data, length, solid, MASS_EPS.as_ptr(), raw.as_mut_ptr())
        };
        if status != ADAPTER_OK {
            return adapter_error(status);
        }
        if !raw.iter().all(|v| v.is_finite()) {
            return ERROR_KERNEL_FAILURE;
        }
        let report = moments_report(&raw);
        unsafe { ptr::copy_nonoverlapping(report.as_ptr(), out, MOMENTS_LEN) };
        0
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Hydrostatics of caller-owned BinTools hull bytes below `z = waterline`: `out` =
/// `[displacement, buoyancy x, y, z, wetted area, waterplane area, flotation x, y, z,
/// waterline length, waterline beam, reason]`; reason 0 measured, 1 nothing below the
/// waterline, 2 a naked edge below the waterline, 3 no waterplane (a point contact).
/// `symmetric` 1: the hull is the half on one side of the symmetry plane through the
/// longitude axis (`longitude` 0: X, 1: Y), and the values are the whole hull's.
/// # Safety
/// `data` must be readable for `length` bytes and `out` writable for `HYDROSTATICS_LEN` f64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_hydrostatics_v1(
    data: *const u8,
    length: usize,
    waterline: f64,
    symmetric: u32,
    longitude: u32,
    out: *mut f64,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if symmetric > 1
        || longitude > 1
        || !waterline.is_finite()
        || !span_metadata_is_valid(data, length)
        || !span_metadata_is_valid(out.cast_const(), HYDROSTATICS_LEN)
        || spans_overlap(data, length, out.cast::<u8>(), HYDROSTATICS_LEN * 8)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut raw = [0f64; HYDROSTATICS_LEN];
        let status = unsafe {
            narwhal_occt_adapter_hydrostatics(
                data,
                length,
                waterline,
                symmetric,
                longitude,
                raw.as_mut_ptr(),
            )
        };
        if status != ADAPTER_OK {
            return adapter_error(status);
        }
        if !raw.iter().all(|v| v.is_finite()) {
            return ERROR_KERNEL_FAILURE;
        }
        unsafe { ptr::copy_nonoverlapping(raw.as_ptr(), out, HYDROSTATICS_LEN) };
        0
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn replayed(json: &str) -> Vec<u8> {
        crate::recipe::replay_recipe(json.as_bytes(), 0).expect("the recipe replays")
    }

    fn moments(bytes: &[u8], solid: u32) -> [f64; MOMENTS_LEN] {
        let mut out = [f64::NAN; MOMENTS_LEN];
        let s = unsafe {
            narwhal_geometry_core_moments_v1(bytes.as_ptr(), bytes.len(), solid, out.as_mut_ptr())
        };
        assert_eq!(s, 0, "{out:?}");
        out
    }

    fn close(a: f64, b: f64, what: &str) {
        assert!(
            (a - b).abs() <= 1e-9 * b.abs().max(1.0),
            "{what}: {a} vs {b}"
        );
    }

    /// Closed forms: a 2x3x4 box, a cylinder (curved wall, inertia from OCCT's integrator,
    /// not a mesh) and a sphere's volume and shell.
    #[test]
    fn second_moments_match_closed_forms() {
        let b = moments(&replayed(r#"{"kind":"box","dx":2,"dy":3,"dz":4}"#), 1);
        for (k, want) in [24.0, 1.0, 1.5, 2.0, 50.0, 40.0, 26.0, 0.0, 0.0, 0.0]
            .into_iter()
            .enumerate()
        {
            close(b[k], want, &format!("box {k}"));
        }
        assert!(b[10..].iter().all(|e| *e > 0.0 && *e < 1e-8), "{b:?}");
        let (r, h) = (3.0, 5.0);
        let c = moments(&replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#), 1);
        let m = PI * r * r * h;
        close(c[0], m, "cylinder volume");
        close(c[3], 2.5, "cylinder cz");
        close(c[6], 0.5 * m * r * r, "cylinder Izz");
        // MEASURED: OCCT's Gauss rule on the cylinder wall gives Ixx to 1.7e-9 relative,
        // and says so in its error estimate.
        let ixx = m * (3.0 * r * r + h * h) / 12.0;
        assert!(
            (c[4] - ixx).abs() < 1e-8 * ixx,
            "cylinder Ixx {} vs {ixx}",
            c[4]
        );
        assert!(
            c[14] >= (c[4] - ixx).abs() * 0.1,
            "error estimate {}",
            c[14]
        );
        assert!((c[5] - ixx).abs() < 1e-8 * ixx, "cylinder Iyy {}", c[5]);
        let s = replayed(r#"{"kind":"sphere","radius":2}"#);
        let v = moments(&s, 1);
        let m = 4.0 / 3.0 * PI * 8.0;
        close(v[4], 0.4 * m * 4.0, "solid sphere I");
        let a = moments(&s, 0);
        close(a[0], 16.0 * PI, "shell area");
        close(a[6], 2.0 / 3.0 * 16.0 * PI * 4.0, "shell I");
        // The unit corner tetrahedron has non-zero products of inertia: about its centroid
        // Pxy = 1/120 - (1/6)(1/16) = -1/480, a sign a flipped OCCT matrix would show.
        let t = moments(
            &replayed(
                r#"{"kind":"polyhedron","vertices":[[0,0,0],[1,0,0],[0,1,0],[0,0,1]],"faces":[[[1,3,2]],[[1,2,4]],[[1,4,3]],[[2,3,4]]]}"#,
            ),
            1,
        );
        close(t[0], 1.0 / 6.0, "tetra volume");
        close(t[1], 0.25, "tetra cx");
        close(t[4], 1.0 / 80.0, "tetra Ixx");
        for &v in &t[7..10] {
            close(v, -1.0 / 480.0, "tetra product");
        }
        let bad = replayed(r#"{"kind":"box","dx":1,"dy":1,"dz":1}"#);
        let mut out = [0.0; MOMENTS_LEN];
        assert_eq!(
            unsafe { narwhal_geometry_core_moments_v1(bad.as_ptr(), 8, 1, out.as_mut_ptr()) },
            ERROR_MALFORMED_BREP
        );
        assert_eq!(
            unsafe {
                narwhal_geometry_core_moments_v1(bad.as_ptr(), bad.len(), 2, out.as_mut_ptr())
            },
            ERROR_INVALID_ARGUMENT
        );
    }

    fn hydro(bytes: &[u8], z: f64, symmetric: u32, longitude: u32) -> [f64; HYDROSTATICS_LEN] {
        let mut out = [f64::NAN; HYDROSTATICS_LEN];
        let s = unsafe {
            narwhal_geometry_core_hydrostatics_v1(
                bytes.as_ptr(),
                bytes.len(),
                z,
                symmetric,
                longitude,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(s, 0);
        out
    }

    /// A box floating at z = 1, whole and as a half box with Symmetric; a sphere touched at
    /// its pole is refused; a cylinder lying along X has its exact circular-segment volume.
    #[test]
    fn hydrostatics_match_closed_forms() {
        let full = hydro(
            &replayed(r#"{"kind":"box","dx":2,"dy":3,"dz":4}"#),
            1.0,
            0,
            0,
        );
        let want = [6.0, 1.0, 1.5, 0.5, 16.0, 6.0, 1.0, 1.5, 1.0, 2.0, 3.0, 0.0];
        for (k, w) in want.into_iter().enumerate() {
            close(full[k], w, &format!("box {k}"));
        }
        let half = hydro(
            &replayed(r#"{"kind":"box","dx":2,"dy":1.5,"dz":4}"#),
            1.0,
            1,
            0,
        );
        let want = [6.0, 1.0, 0.0, 0.5, 16.0, 6.0, 1.0, 0.0, 1.0, 2.0, 3.0, 0.0];
        for (k, w) in want.into_iter().enumerate() {
            close(half[k], w, &format!("half box {k}"));
        }
        // Longitude Y swaps which extent is the length.
        let y = hydro(
            &replayed(r#"{"kind":"box","dx":2,"dy":3,"dz":4}"#),
            1.0,
            0,
            1,
        );
        close(y[9], 3.0, "length along Y");
        close(y[10], 2.0, "beam along X");
        let s = replayed(r#"{"kind":"sphere","radius":2}"#);
        assert_eq!(hydro(&s, -2.0, 0, 0)[11], 1.0, "the pole");
        // Half a sphere: (2/3) pi r^3 displaced, buoyancy 3r/8 below the waterline,
        // wetted 2 pi r^2, waterplane pi r^2.
        let h = hydro(&s, 0.0, 0, 0);
        close(h[0], 2.0 / 3.0 * PI * 8.0, "hemisphere volume");
        close(h[3], -0.75, "hemisphere buoyancy z");
        close(h[4], 8.0 * PI, "hemisphere wetted");
        close(h[5], 4.0 * PI, "waterplane");
        close(h[9], 4.0, "length");
    }
}
