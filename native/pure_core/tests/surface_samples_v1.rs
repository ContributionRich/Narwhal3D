//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Focused Rust/C-ABI tests for `narwhal_pure_core_surface_samples_v1` (Issue #637).
//! Expected values for both geometric controls are closed-form analytical literals,
//! never computed by the producer under test.

use narwhal_pure_core::surface_offset::{
    narwhal_pure_core_surface_samples_v1, MAX_SURFACE_SAMPLES,
};
use std::mem::MaybeUninit;

const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_SIZE: i32 = -3;
const NOT_RECOGNISED: i32 = 1;

const TCODE_CLASS: u32 = 0x0002_7FFA;
const TCODE_CLASS_UUID: u32 = 0x0002_FFFB;
const TCODE_CLASS_DATA: u32 = 0x0002_FFFC;
const TCODE_CLASS_END: u32 = 0x8002_7FFF;
const NURBS_SURFACE_UUID: [u8; 16] = [
    0xde, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];
const PLANE_SURFACE_UUID: [u8; 16] = [
    0xdf, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn framed(uuid: &[u8; 16], body: &[u8]) -> Vec<u8> {
    let chunk = |tcode: u32, bytes: &[u8]| {
        let mut out = tcode.to_le_bytes().to_vec();
        out.extend((bytes.len() as i64).to_le_bytes());
        out.extend(bytes);
        out
    };
    let mut id = uuid.to_vec();
    id.extend(crc32(uuid).to_le_bytes());
    let mut inner = chunk(TCODE_CLASS_UUID, &id);
    inner.extend(chunk(TCODE_CLASS_DATA, body));
    inner.extend(chunk(TCODE_CLASS_END, &[]));
    chunk(TCODE_CLASS, &inner)
}

/// Encode an `ON_NurbsSurface` record (chunk version 1.0) in openNURBS archive format.
/// Knots follow openNURBS's `count + order - 2` convention (omitting the two superfluous
/// endpoint knots). Control points are U-major: `(i, j)` at `(i * count[1] + j) * cv_dim`.
fn encode_nurbs_surface(
    rational: bool,
    order: [usize; 2],
    count: [usize; 2],
    knots_u: &[f64],
    knots_v: &[f64],
    cvs: &[f64],
) -> Vec<u8> {
    assert_eq!(knots_u.len(), count[0] + order[0] - 2);
    assert_eq!(knots_v.len(), count[1] + order[1] - 2);
    let cv_dim = if rational { 4 } else { 3 };
    assert_eq!(cvs.len(), count[0] * count[1] * cv_dim);

    let mut body = vec![0x10];
    for v in [
        3i32,
        i32::from(rational),
        order[0] as i32,
        order[1] as i32,
        count[0] as i32,
        count[1] as i32,
        0,
        0,
    ] {
        body.extend(v.to_le_bytes());
    }
    body.extend(
        [1.0f64, 0.0, 0.0, -1.0, 0.0, 0.0]
            .iter()
            .flat_map(|v| v.to_le_bytes()),
    );
    for k in [knots_u, knots_v] {
        body.extend((k.len() as i32).to_le_bytes());
        body.extend(k.iter().flat_map(|v| v.to_le_bytes()));
    }
    body.extend(((count[0] * count[1]) as i32).to_le_bytes());
    body.extend(cvs.iter().flat_map(|v| v.to_le_bytes()));
    body.extend(crc32(&body).to_le_bytes());
    framed(&NURBS_SURFACE_UUID, &body)
}

/// Encode an `ON_PlaneSurface` record (`P(u, v) = origin + u * xaxis + v * yaxis`).
fn encode_plane_surface(
    origin: [f64; 3],
    xaxis: [f64; 3],
    yaxis: [f64; 3],
    zaxis: [f64; 3],
    extents: [[f64; 2]; 2],
    domains: [[f64; 2]; 2],
) -> Vec<u8> {
    let mut body = vec![0x11];
    // ON_Plane: origin, xaxis, yaxis, zaxis, plane_equation (4 doubles)
    for v in [origin, xaxis, yaxis, zaxis] {
        for c in v {
            body.extend(c.to_le_bytes());
        }
    }
    let d = -(zaxis[0] * origin[0] + zaxis[1] * origin[1] + zaxis[2] * origin[2]);
    for c in [zaxis[0], zaxis[1], zaxis[2], d] {
        body.extend(c.to_le_bytes());
    }
    // m_domain[0], m_domain[1], m_extents[0], m_extents[1]
    for iv in [domains[0], domains[1], extents[0], extents[1]] {
        for c in iv {
            body.extend(c.to_le_bytes());
        }
    }
    body.extend(crc32(&body).to_le_bytes());
    framed(&PLANE_SURFACE_UUID, &body)
}

/// Literal asymmetric-domain plane: P(u, v) = (u, 2v, 1), u in [0, 2], v in [0, 3].
fn asymmetric_plane_record() -> Vec<u8> {
    // U-major (i, j) with i in 0..2, j in 0..2:
    // (0,0)=(0,0,1), (0,1)=(0,6,1), (1,0)=(2,0,1), (1,1)=(2,6,1)
    encode_nurbs_surface(
        false,
        [2, 2],
        [2, 2],
        &[0.0, 2.0],
        &[0.0, 3.0],
        &[
            0.0, 0.0, 1.0, // (0, 0)
            0.0, 6.0, 1.0, // (0, 1)
            2.0, 0.0, 1.0, // (1, 0)
            2.0, 6.0, 1.0, // (1, 1)
        ],
    )
}

/// Independent rational degree-(2, 1) Bezier patch control:
/// S(u, v) = (2u/(1+u), v, (2u/(1+u))^2), u, v in [0, 1].
/// Full surface knots [0,0,0,1,1,1] in U -> openNURBS [0,0,1,1];
/// [0,0,1,1] in V -> openNURBS [0,1].
/// Homogeneous U-major CPs (i=0..3, j=0..2):
/// v=0: [0,0,0,1], [1,0,0,2], [4,0,4,4]
/// v=1: [0,1,0,1], [1,2,0,2], [4,4,4,4]
fn rational_patch_record() -> Vec<u8> {
    encode_nurbs_surface(
        true,
        [3, 2],
        [3, 2],
        &[0.0, 0.0, 1.0, 1.0],
        &[0.0, 1.0],
        &[
            0.0, 0.0, 0.0, 1.0, // (0, 0)
            0.0, 1.0, 0.0, 1.0, // (0, 1)
            1.0, 0.0, 0.0, 2.0, // (1, 0)
            1.0, 2.0, 0.0, 2.0, // (1, 1)
            4.0, 0.0, 4.0, 4.0, // (2, 0)
            4.0, 4.0, 4.0, 4.0, // (2, 1)
        ],
    )
}

fn assert_vec3_close(actual: &[f64], expected: [f64; 3], tol: f64, label: &str) {
    assert_eq!(actual.len(), 3, "{label}: expected 3 components");
    for (i, (&a, &e)) in actual.iter().zip(expected.iter()).enumerate() {
        assert!(
            (a - e).abs() <= tol,
            "{label}[{i}]: expected {e:.16}, got {a:.16} (diff={:.3e})",
            (a - e).abs()
        );
    }
}

#[test]
fn literal_asymmetric_domain_plane_control() {
    let record = asymmetric_plane_record();
    // Normalized (0.25, 0.5) on u in [0, 2], v in [0, 3] maps to raw (0.5, 1.5).
    let uvs = [0.5_f64, 1.5];
    let mut out = [-999.0_f64; 12];
    let rc = unsafe {
        narwhal_pure_core_surface_samples_v1(
            record.as_ptr(),
            record.len(),
            uvs.as_ptr(),
            1,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    assert_eq!(rc, 0);
    assert_vec3_close(&out[0..3], [0.5, 3.0, 1.0], 1e-14, "plane point");
    assert_vec3_close(&out[3..6], [1.0, 0.0, 0.0], 1e-14, "plane dP/du");
    // Raw derivative_v is [0, 2, 0], NOT unit [0, 1, 0] and NOT normalized-domain [0, 6, 0].
    assert_vec3_close(&out[6..9], [0.0, 2.0, 0.0], 1e-14, "plane dP/dv");
    assert_vec3_close(&out[9..12], [0.0, 0.0, 1.0], 1e-14, "plane normal");
}

#[test]
fn literal_rational_curved_patch_control() {
    let record = rational_patch_record();
    let uvs = [0.5_f64, 0.25];
    let mut out = [-999.0_f64; 12];
    let rc = unsafe {
        narwhal_pure_core_surface_samples_v1(
            record.as_ptr(),
            record.len(),
            uvs.as_ptr(),
            1,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    assert_eq!(rc, 0);
    assert_vec3_close(
        &out[0..3],
        [2.0 / 3.0, 0.25, 4.0 / 9.0],
        1e-14,
        "rational point",
    );
    assert_vec3_close(
        &out[3..6],
        [8.0 / 9.0, 0.0, 32.0 / 27.0],
        1e-14,
        "rational dP/du",
    );
    assert_vec3_close(&out[6..9], [0.0, 1.0, 0.0], 1e-14, "rational dP/dv");
    assert_vec3_close(&out[9..12], [-0.8, 0.0, 0.6], 1e-14, "rational normal");
}

#[test]
fn analytic_plane_surface_evaluates_exact_derivatives_and_normal() {
    // ON_PlaneSurface: P(u, v) = (1, 2, 3) + u*(1,0,0) + v*(0,1,0), u in [0, 4], v in [-1, 5]
    let record = encode_plane_surface(
        [1.0, 2.0, 3.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 1.0],
        [[0.0, 4.0], [-1.0, 5.0]],
        [[0.0, 4.0], [-1.0, 5.0]],
    );
    let uvs = [1.5_f64, 2.0];
    let mut out = [-999.0_f64; 12];
    let rc = unsafe {
        narwhal_pure_core_surface_samples_v1(
            record.as_ptr(),
            record.len(),
            uvs.as_ptr(),
            1,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    assert_eq!(rc, 0);
    assert_vec3_close(&out[0..3], [2.5, 4.0, 3.0], 1e-14, "analytic plane point");
    assert_vec3_close(&out[3..6], [1.0, 0.0, 0.0], 1e-14, "analytic plane dP/du");
    assert_vec3_close(&out[6..9], [0.0, 1.0, 0.0], 1e-14, "analytic plane dP/dv");
    assert_vec3_close(&out[9..12], [0.0, 0.0, 1.0], 1e-14, "analytic plane normal");
}

#[test]
fn maximum_32_pairs_batch_succeeds_and_33_refuses_without_writes() {
    let record = rational_patch_record();
    let mut uvs = Vec::with_capacity(MAX_SURFACE_SAMPLES * 2);
    for i in 0..MAX_SURFACE_SAMPLES {
        let u = i as f64 / (MAX_SURFACE_SAMPLES - 1) as f64;
        let v = 1.0 - u;
        uvs.push(u);
        uvs.push(v);
    }
    let mut out = [-77.0_f64; MAX_SURFACE_SAMPLES * 12];
    let rc = unsafe {
        narwhal_pure_core_surface_samples_v1(
            record.as_ptr(),
            record.len(),
            uvs.as_ptr(),
            MAX_SURFACE_SAMPLES,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    assert_eq!(rc, 0);
    // Spot-check u=0, v=1 (index 0): x=0, y=1, z=0, dP/du=[2,0,0], dP/dv=[0,1,0], N=[0,0,1]
    assert_vec3_close(&out[0..3], [0.0, 1.0, 0.0], 1e-14, "batch[0] point");
    assert_vec3_close(&out[3..6], [2.0, 0.0, 0.0], 1e-14, "batch[0] dP/du");
    assert_vec3_close(&out[6..9], [0.0, 1.0, 0.0], 1e-14, "batch[0] dP/dv");
    assert_vec3_close(&out[9..12], [0.0, 0.0, 1.0], 1e-14, "batch[0] normal");

    // 33 pairs must refuse with ERR_SIZE and write nothing.
    uvs.push(0.5);
    uvs.push(0.5);
    let mut guard = [-55.0_f64; (MAX_SURFACE_SAMPLES + 1) * 12];
    let rc_over = unsafe {
        narwhal_pure_core_surface_samples_v1(
            record.as_ptr(),
            record.len(),
            uvs.as_ptr(),
            MAX_SURFACE_SAMPLES + 1,
            guard.as_mut_ptr(),
            guard.len(),
        )
    };
    assert_eq!(rc_over, ERR_SIZE);
    assert!(guard.iter().all(|&x| x == -55.0));
}

#[test]
fn refusals_count_short_buffer_null_misaligned_alias_domain_malformed_and_singular_write_nothing() {
    let record = asymmetric_plane_record();
    let valid_uvs = [0.5_f64, 1.5];
    let sentinel = -42.5_f64;

    // 1. Zero pairs -> ERR_SIZE, no writes.
    let mut out = [sentinel; 12];
    assert_eq!(
        unsafe {
            narwhal_pure_core_surface_samples_v1(
                record.as_ptr(),
                record.len(),
                valid_uvs.as_ptr(),
                0,
                out.as_mut_ptr(),
                out.len(),
            )
        },
        ERR_SIZE
    );
    assert!(out.iter().all(|&x| x == sentinel));

    // 2. Short buffer -> ERR_SIZE, no writes.
    let mut short = [sentinel; 11];
    assert_eq!(
        unsafe {
            narwhal_pure_core_surface_samples_v1(
                record.as_ptr(),
                record.len(),
                valid_uvs.as_ptr(),
                1,
                short.as_mut_ptr(),
                short.len(),
            )
        },
        ERR_SIZE
    );
    assert!(short.iter().all(|&x| x == sentinel));

    // 3. Null pointers -> ERR_NULL, no writes.
    let mut out = [sentinel; 12];
    assert_eq!(
        unsafe {
            narwhal_pure_core_surface_samples_v1(
                std::ptr::null(),
                record.len(),
                valid_uvs.as_ptr(),
                1,
                out.as_mut_ptr(),
                out.len(),
            )
        },
        ERR_NULL
    );
    assert!(out.iter().all(|&x| x == sentinel));
    assert_eq!(
        unsafe {
            narwhal_pure_core_surface_samples_v1(
                record.as_ptr(),
                record.len(),
                std::ptr::null(),
                1,
                out.as_mut_ptr(),
                out.len(),
            )
        },
        ERR_NULL
    );
    assert!(out.iter().all(|&x| x == sentinel));
    assert_eq!(
        unsafe {
            narwhal_pure_core_surface_samples_v1(
                record.as_ptr(),
                record.len(),
                valid_uvs.as_ptr(),
                1,
                std::ptr::null_mut(),
                12,
            )
        },
        ERR_NULL
    );

    // 4. Misaligned output pointer -> ERR_NULL, no writes.
    let mut raw_bytes = [0xA5u8; 12 * 8 + 1];
    let misaligned_out = unsafe { raw_bytes.as_mut_ptr().add(1) }.cast::<f64>();
    assert_eq!(
        unsafe {
            narwhal_pure_core_surface_samples_v1(
                record.as_ptr(),
                record.len(),
                valid_uvs.as_ptr(),
                1,
                misaligned_out,
                12,
            )
        },
        ERR_NULL
    );
    assert!(raw_bytes.iter().all(|&b| b == 0xA5));

    // 5. Aliasing input uvs with out_samples -> ERR_NULL, no writes.
    let mut shared = [
        0.5_f64, 1.5, sentinel, sentinel, sentinel, sentinel, sentinel, sentinel, sentinel,
        sentinel, sentinel, sentinel,
    ];
    let shared_before = shared;
    assert_eq!(
        unsafe {
            narwhal_pure_core_surface_samples_v1(
                record.as_ptr(),
                record.len(),
                shared.as_ptr(),
                1,
                shared.as_mut_ptr(),
                shared.len(),
            )
        },
        ERR_NULL
    );
    assert_eq!(shared, shared_before);

    // 6. Non-finite and out-of-domain parameters -> ERR_INPUT, no writes.
    for bad_uvs in [
        [f64::NAN, 1.5],
        [0.5, f64::INFINITY],
        [f64::NEG_INFINITY, 1.5],
        [-0.001, 1.5],
        [2.001, 1.5],
        [0.5, -0.001],
        [0.5, 3.001],
    ] {
        let mut out = [sentinel; 12];
        assert_eq!(
            unsafe {
                narwhal_pure_core_surface_samples_v1(
                    record.as_ptr(),
                    record.len(),
                    bad_uvs.as_ptr(),
                    1,
                    out.as_mut_ptr(),
                    out.len(),
                )
            },
            ERR_INPUT,
            "bad_uvs={bad_uvs:?}"
        );
        assert!(out.iter().all(|&x| x == sentinel));
    }

    // 7. Malformed / truncated record -> NOT_RECOGNISED, no writes.
    let mut bad_crc = record.clone();
    if let Some(last) = bad_crc.get_mut(record.len() - 15) {
        *last ^= 0xFF;
    }
    for bad_rec in [
        &record[..16],
        bad_crc.as_slice(),
        b"not-a-record".as_slice(),
    ] {
        let mut out = [sentinel; 12];
        assert_eq!(
            unsafe {
                narwhal_pure_core_surface_samples_v1(
                    bad_rec.as_ptr(),
                    bad_rec.len(),
                    valid_uvs.as_ptr(),
                    1,
                    out.as_mut_ptr(),
                    out.len(),
                )
            },
            NOT_RECOGNISED
        );
        assert!(out.iter().all(|&x| x == sentinel));
    }

    // 8. Degenerate / singular surface (collapsed edge => zero dP/dv) -> NOT_RECOGNISED, no writes.
    let singular = encode_nurbs_surface(
        false,
        [2, 2],
        [2, 2],
        &[0.0, 1.0],
        &[0.0, 1.0],
        &[
            0.0, 0.0, 0.0, // (0, 0)
            0.0, 0.0, 0.0, // (0, 1) collapsed to same point!
            1.0, 0.0, 0.0, // (1, 0)
            1.0, 1.0, 0.0, // (1, 1)
        ],
    );
    let mut out = [sentinel; 12];
    let pole_uv = [0.0_f64, 0.5];
    assert_eq!(
        unsafe {
            narwhal_pure_core_surface_samples_v1(
                singular.as_ptr(),
                singular.len(),
                pole_uv.as_ptr(),
                1,
                out.as_mut_ptr(),
                out.len(),
            )
        },
        NOT_RECOGNISED
    );
    assert!(out.iter().all(|&x| x == sentinel));

    // 9. Parallel derivatives (dP/du || dP/dv) -> NOT_RECOGNISED, no writes.
    let parallel_srf = encode_nurbs_surface(
        false,
        [2, 2],
        [2, 2],
        &[0.0, 1.0],
        &[0.0, 1.0],
        &[
            0.0, 0.0, 0.0, // (0, 0)
            1.0, 0.0, 0.0, // (0, 1)
            2.0, 0.0, 0.0, // (1, 0)
            3.0, 0.0, 0.0, // (1, 1)
        ],
    );
    let mut out = [sentinel; 12];
    let mid_uv = [0.5_f64, 0.5];
    assert_eq!(
        unsafe {
            narwhal_pure_core_surface_samples_v1(
                parallel_srf.as_ptr(),
                parallel_srf.len(),
                mid_uv.as_ptr(),
                1,
                out.as_mut_ptr(),
                out.len(),
            )
        },
        NOT_RECOGNISED
    );
    assert!(out.iter().all(|&x| x == sentinel));
}

#[test]
fn uninitialized_output_buffer_soundness_err_size_and_ok() {
    let record = asymmetric_plane_record();
    let uvs = [0.5_f64, 1.5];

    let mut short_uninit = [MaybeUninit::<f64>::uninit(); 11];
    let rc_short = unsafe {
        narwhal_pure_core_surface_samples_v1(
            record.as_ptr(),
            record.len(),
            uvs.as_ptr(),
            1,
            short_uninit.as_mut_ptr().cast::<f64>(),
            short_uninit.len(),
        )
    };
    assert_eq!(rc_short, ERR_SIZE);

    let mut ok_uninit = [MaybeUninit::<f64>::uninit(); 12];
    let rc_ok = unsafe {
        narwhal_pure_core_surface_samples_v1(
            record.as_ptr(),
            record.len(),
            uvs.as_ptr(),
            1,
            ok_uninit.as_mut_ptr().cast::<f64>(),
            ok_uninit.len(),
        )
    };
    assert_eq!(rc_ok, 0);
    let initialized: [f64; 12] = ok_uninit.map(|slot| unsafe { slot.assume_init() });
    assert_vec3_close(&initialized[0..3], [0.5, 3.0, 1.0], 1e-14, "uninit point");
    assert_vec3_close(&initialized[6..9], [0.0, 2.0, 0.0], 1e-14, "uninit dP/dv");
    assert_vec3_close(&initialized[9..12], [0.0, 0.0, 1.0], 1e-14, "uninit normal");
}
