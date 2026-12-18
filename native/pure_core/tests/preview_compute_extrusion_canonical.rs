//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent deterministic tests for `preview_compute_extrusion_canonical`:
//! control-frame derivation, rational profile signature, Python round-to-12 ties,
//! world<->canonical vertex relocation, mirror/non-uniform non-reuse, and C ABI
//! capacity/alignment/aliasing/transactional refusal guarantees.
use narwhal_pure_core::detmath::DetMath;

use std::mem::MaybeUninit;

use narwhal_pure_core::preview_compute_extrusion_canonical::{
    compute_extrusion_descriptor, narwhal_pure_core_extrusion_descriptor_v1,
    narwhal_pure_core_extrusion_relocate_points_v1, relocate_points, round_to_12,
    DescriptorOutcome, ExtrusionDescriptorMeta, DIRECTION_LOCAL_TO_WORLD, DIRECTION_WORLD_TO_LOCAL,
    ERR_CAPACITY, ERR_INPUT, ERR_NULL_OR_ALIGN, EXTRUSION_FLAG_CAPPED_BOTTOM,
    EXTRUSION_FLAG_CAPPED_TOP, EXTRUSION_FLAG_MITERED_END, EXTRUSION_FLAG_MITERED_START,
    EXTRUSION_FLAG_SOLID, FRAME_LEN, PROFILE_FLAG_CLOSED, PROFILE_FLAG_RATIONAL,
    STATUS_NOT_REUSABLE, STATUS_OK,
};

fn default_extrusion_flags() -> u32 {
    EXTRUSION_FLAG_CAPPED_BOTTOM | EXTRUSION_FLAG_CAPPED_TOP | EXTRUSION_FLAG_SOLID
}

fn assert_vec3_close(actual: [f64; 3], expected: [f64; 3], tol: f64) {
    for i in 0..3 {
        assert!(
            (actual[i] - expected[i]).abs() <= tol,
            "axis {i}: actual={} expected={} tol={tol}",
            actual[i],
            expected[i]
        );
    }
}

#[test]
fn literal_control_frame_and_point_roundtrip() {
    // Independent literal control from Issue #756:
    // origin (10,20,30), first two controls (10,20,30), (10,22,30),
    // path tangent Z=(0,0,1), path start/end (10,20,30), (10,20,35)
    // => x=(0,1,0), y=(-1,0,0), z=(0,0,1), height=5.
    // World (7,22,34) maps to local (2,3,4), and back literally.
    let path_geom = [
        10.0, 20.0, 30.0, // path_start
        10.0, 20.0, 35.0, // path_end
        0.0, 0.0, 1.0, // path_tangent
    ];
    let headers = [1u32, 0u32, 2u32, 2u32];
    let knots = [0.0, 1.0];
    let controls = [
        10.0, 20.0, 30.0, 1.0, // control 0 (origin)
        10.0, 22.0, 30.0, 1.0, // control 1 (+Y in world => +X in frame)
    ];

    let outcome = compute_extrusion_descriptor(
        &path_geom,
        2,
        default_extrusion_flags(),
        &headers,
        &knots,
        &controls,
    )
    .expect("literal control descriptor must succeed");

    let DescriptorOutcome::Reusable(desc) = outcome else {
        panic!("expected reusable descriptor");
    };

    assert_eq!(desc.frame[0..3], [10.0, 20.0, 30.0]);
    assert_eq!(desc.frame[3..6], [0.0, 1.0, 0.0]);
    assert_eq!(desc.frame[6..9], [-1.0, 0.0, 0.0]);
    assert_eq!(desc.frame[9..12], [0.0, 0.0, 1.0]);
    assert_eq!(desc.frame[12], 5.0);
    assert_eq!(desc.rounded_height, 5.0);

    // World (7, 22, 34) -> local (2, 3, 4) literally.
    let local = relocate_points(DIRECTION_WORLD_TO_LOCAL, &desc.frame, &[7.0, 22.0, 34.0])
        .expect("world->local relocation must succeed");
    assert_eq!(local, vec![2.0, 3.0, 4.0]);

    // Local (2, 3, 4) -> world (7, 22, 34) literally.
    let world = relocate_points(DIRECTION_LOCAL_TO_WORLD, &desc.frame, &local)
        .expect("local->world relocation must succeed");
    assert_eq!(world, vec![7.0, 22.0, 34.0]);
}

#[test]
#[allow(clippy::approx_constant)]
fn rational_quarter_circle_retains_degree_flags_weights_and_distinguishes_middle_weight() {
    let w_mid = 0.5_f64.sqrt();
    let path_geom = [0.0, 0.0, 0.0, 0.0, 0.0, 10.0, 0.0, 0.0, 1.0];
    // Degree 2, rational=true, closed=false, SDK-shortened knots [0, 0, 1, 1], 3 controls.
    let headers = [2u32, PROFILE_FLAG_RATIONAL, 4u32, 3u32];
    let knots = [0.0, 0.0, 1.0, 1.0];
    let controls_quarter = [
        1.0, 0.0, 0.0, 1.0, // start
        1.0, 1.0, 0.0, w_mid, // corner control with weight sqrt(0.5)
        0.0, 1.0, 0.0, 1.0, // end
    ];
    let controls_different_weight = [
        1.0, 0.0, 0.0, 1.0, // identical start
        1.0, 1.0, 0.0, 0.9, // identical XYZ, changed middle weight only
        0.0, 1.0, 0.0, 1.0, // identical end
    ];

    let DescriptorOutcome::Reusable(desc_a) =
        compute_extrusion_descriptor(&path_geom, 0, 0, &headers, &knots, &controls_quarter)
            .expect("quarter-circle descriptor must succeed")
    else {
        panic!("expected reusable quarter-circle");
    };

    let DescriptorOutcome::Reusable(desc_b) = compute_extrusion_descriptor(
        &path_geom,
        0,
        0,
        &headers,
        &knots,
        &controls_different_weight,
    )
    .expect("modified-weight descriptor must succeed") else {
        panic!("expected reusable modified-weight curve");
    };

    assert_eq!(desc_a.profiles.len(), 1);
    let p = &desc_a.profiles[0];
    assert_eq!(p.degree, 2);
    assert!(p.is_rational);
    assert!(!p.is_closed);
    assert_eq!(p.knots, vec![0.0, 0.0, 1.0, 1.0]);
    // Controls must retain exact SDK unweighted XYZ projection and exact rounded weight
    // without unweighting a second time.
    assert_eq!(p.controls[0], [0.0, 0.0, 0.0, 1.0]);
    assert_eq!(p.controls[1], [1.0, 0.0, 0.0, 0.707106781187]);
    assert_eq!(p.controls[2], [1.0, 1.0, 0.0, 1.0]);

    // Changing only the middle weight while leaving endpoints and XYZ identical MUST change key.
    assert_ne!(
        desc_a.key_bytes, desc_b.key_bytes,
        "changing middle weight must produce a distinct descriptor key"
    );
}

#[test]
fn rigid_rotation_and_translation_reuse_key_while_mirror_and_nonuniform_do_not() {
    // Asymmetric L-shaped profile in XY plane, extruded along +Z by height 7.
    let base_pts = [
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        [4.0, 1.0, 0.0],
        [1.0, 1.0, 0.0],
        [1.0, 3.0, 0.0],
        [0.0, 3.0, 0.0],
        [0.0, 0.0, 0.0],
    ];
    let knots = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
    let headers = [1u32, PROFILE_FLAG_CLOSED, 7u32, 7u32];

    let pack_controls = |pts: &[[f64; 3]]| -> Vec<f64> {
        let mut out = Vec::with_capacity(pts.len() * 4);
        for p in pts {
            out.extend_from_slice(&[p[0], p[1], p[2], 1.0]);
        }
        out
    };

    let base_path = [0.0, 0.0, 0.0, 0.0, 0.0, 7.0, 0.0, 0.0, 1.0];
    let DescriptorOutcome::Reusable(base_desc) = compute_extrusion_descriptor(
        &base_path,
        2,
        default_extrusion_flags(),
        &headers,
        &knots,
        &pack_controls(&base_pts),
    )
    .expect("base descriptor must succeed") else {
        panic!("expected reusable base");
    };

    // Apply a proper 3D rigid rotation (Rz(37 deg) * Rx(23 deg)) + translation (12, -5, 8).
    let a = 37.0_f64.to_radians();
    let b = 23.0_f64.to_radians();
    let (ca, sa) = (a.dcos(), a.dsin());
    let (cb, sb) = (b.dcos(), b.dsin());
    let rot = |p: [f64; 3]| -> [f64; 3] {
        // First Rx(b)
        let x1 = p[0];
        let y1 = cb * p[1] - sb * p[2];
        let z1 = sb * p[1] + cb * p[2];
        // Then Rz(a)
        [ca * x1 - sa * y1, sa * x1 + ca * y1, z1]
    };
    let rigid = |p: [f64; 3]| -> [f64; 3] {
        let r = rot(p);
        [r[0] + 12.0, r[1] - 5.0, r[2] + 8.0]
    };

    let rigid_pts: Vec<[f64; 3]> = base_pts.iter().map(|&p| rigid(p)).collect();
    let r_start = rigid([0.0, 0.0, 0.0]);
    let r_end = rigid([0.0, 0.0, 7.0]);
    let r_tan = rot([0.0, 0.0, 1.0]);
    let rigid_path = [
        r_start[0], r_start[1], r_start[2], r_end[0], r_end[1], r_end[2], r_tan[0], r_tan[1],
        r_tan[2],
    ];

    let DescriptorOutcome::Reusable(rigid_desc) = compute_extrusion_descriptor(
        &rigid_path,
        2,
        default_extrusion_flags(),
        &headers,
        &knots,
        &pack_controls(&rigid_pts),
    )
    .expect("rigid descriptor must succeed") else {
        panic!("expected reusable rigid extrusion");
    };

    assert_eq!(
        base_desc.key_bytes, rigid_desc.key_bytes,
        "proper rigid motion must reuse the exact same descriptor key"
    );

    // Relocate a sample vertex from base -> local -> rigid world and compare to direct rigid(p).
    let sample = [2.5, 1.25, 3.75];
    let local = relocate_points(DIRECTION_WORLD_TO_LOCAL, &base_desc.frame, &sample)
        .expect("world->local must succeed");
    let mapped = relocate_points(DIRECTION_LOCAL_TO_WORLD, &rigid_desc.frame, &local)
        .expect("local->world must succeed");
    assert_vec3_close([mapped[0], mapped[1], mapped[2]], rigid(sample), 1e-12);

    // Mirror across XZ plane (y -> -y): reflection has det = -1 and must NOT reuse key.
    let mirror_pts: Vec<[f64; 3]> = base_pts.iter().map(|&p| [p[0], -p[1], p[2]]).collect();
    let DescriptorOutcome::Reusable(mirror_desc) = compute_extrusion_descriptor(
        &base_path,
        2,
        default_extrusion_flags(),
        &headers,
        &knots,
        &pack_controls(&mirror_pts),
    )
    .expect("mirrored descriptor must succeed") else {
        panic!("expected reusable mirrored descriptor");
    };
    assert_ne!(
        base_desc.key_bytes, mirror_desc.key_bytes,
        "mirrored geometry must never spuriously reuse an incompatible frame"
    );

    // Non-uniform scale (x * 1.5, y * 1.0): must NOT reuse key.
    let nonuniform_pts: Vec<[f64; 3]> =
        base_pts.iter().map(|&p| [p[0] * 1.5, p[1], p[2]]).collect();
    let DescriptorOutcome::Reusable(nonuniform_desc) = compute_extrusion_descriptor(
        &base_path,
        2,
        default_extrusion_flags(),
        &headers,
        &knots,
        &pack_controls(&nonuniform_pts),
    )
    .expect("non-uniform descriptor must succeed") else {
        panic!("expected reusable non-uniform descriptor");
    };
    assert_ne!(
        base_desc.key_bytes, nonuniform_desc.key_bytes,
        "non-uniformly scaled geometry must never spuriously reuse an incompatible frame"
    );
}

#[test]
fn cap_miter_closed_degree_and_hole_flags_all_change_key() {
    let path_geom = [0.0, 0.0, 0.0, 0.0, 0.0, 5.0, 0.0, 0.0, 1.0];
    let knots = [0.0, 1.0, 2.0, 3.0];
    let controls = [
        0.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0, 2.0, 2.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0,
    ];

    let key_for = |cap_count: u32, ext_flags: u32, prof_flags: u32| -> Vec<u8> {
        let h = [1u32, prof_flags, 4u32, 4u32];
        let DescriptorOutcome::Reusable(d) =
            compute_extrusion_descriptor(&path_geom, cap_count, ext_flags, &h, &knots, &controls)
                .expect("descriptor must succeed")
        else {
            panic!("expected reusable");
        };
        d.key_bytes
    };

    let base = key_for(2, default_extrusion_flags(), PROFILE_FLAG_CLOSED);
    assert_ne!(
        base,
        key_for(1, default_extrusion_flags(), PROFILE_FLAG_CLOSED)
    );
    assert_ne!(
        base,
        key_for(
            2,
            default_extrusion_flags() ^ EXTRUSION_FLAG_CAPPED_BOTTOM,
            PROFILE_FLAG_CLOSED
        )
    );
    assert_ne!(
        base,
        key_for(
            2,
            default_extrusion_flags() ^ EXTRUSION_FLAG_CAPPED_TOP,
            PROFILE_FLAG_CLOSED
        )
    );
    assert_ne!(
        base,
        key_for(
            2,
            default_extrusion_flags() ^ EXTRUSION_FLAG_SOLID,
            PROFILE_FLAG_CLOSED
        )
    );
    assert_ne!(
        base,
        key_for(
            2,
            default_extrusion_flags() | EXTRUSION_FLAG_MITERED_START,
            PROFILE_FLAG_CLOSED
        )
    );
    assert_ne!(
        base,
        key_for(
            2,
            default_extrusion_flags() | EXTRUSION_FLAG_MITERED_END,
            PROFILE_FLAG_CLOSED
        )
    );
    assert_ne!(base, key_for(2, default_extrusion_flags(), 0));
    assert_ne!(
        base,
        key_for(
            2,
            default_extrusion_flags(),
            PROFILE_FLAG_CLOSED | PROFILE_FLAG_RATIONAL
        )
    );

    // Multi-profile extrusion (outer + inner hole): changing only the inner hole changes key.
    let two_headers = [
        1u32,
        PROFILE_FLAG_CLOSED,
        4u32,
        4u32,
        1u32,
        PROFILE_FLAG_CLOSED,
        4u32,
        4u32,
    ];
    let two_knots = [0.0, 1.0, 2.0, 3.0, 0.0, 1.0, 2.0, 3.0];
    let hole_a = [
        0.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0, 2.0, 2.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.5, 0.5,
        0.0, 1.0, 1.0, 0.5, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0, 0.5, 0.5, 0.0, 1.0,
    ];
    let hole_b = [
        0.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0, 2.0, 2.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.6, 0.5,
        0.0, 1.0, 1.0, 0.5, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0, 0.6, 0.5, 0.0, 1.0,
    ];
    let DescriptorOutcome::Reusable(d_hole_a) = compute_extrusion_descriptor(
        &path_geom,
        2,
        default_extrusion_flags(),
        &two_headers,
        &two_knots,
        &hole_a,
    )
    .expect("two-profile descriptor A must succeed") else {
        panic!("expected reusable");
    };
    let DescriptorOutcome::Reusable(d_hole_b) = compute_extrusion_descriptor(
        &path_geom,
        2,
        default_extrusion_flags(),
        &two_headers,
        &two_knots,
        &hole_b,
    )
    .expect("two-profile descriptor B must succeed") else {
        panic!("expected reusable");
    };
    assert_ne!(d_hole_a.key_bytes, d_hole_b.key_bytes);
}

#[test]
#[allow(clippy::approx_constant)]
fn python_round_to_12_ties_match_cpython_313() {
    assert_eq!(round_to_12(0.5e-12), Ok(0.0));
    assert_eq!(round_to_12(1.5e-12), Ok(2e-12));
    assert_eq!(round_to_12(2.5e-12), Ok(2e-12));
    assert_eq!(round_to_12(-0.5e-12), Ok(0.0));
    assert_eq!(round_to_12(-1.5e-12), Ok(-2e-12));
    assert_eq!(round_to_12(1.0000000000005), Ok(1.000000000001));
    assert_eq!(round_to_12(1.0000000000015), Ok(1.000000000001));
    assert_eq!(round_to_12(1.0000000000025), Ok(1.000000000003));
    assert_eq!(round_to_12(0.5_f64.sqrt()), Ok(0.707106781187));
    assert_eq!(round_to_12(f64::NAN), Err(ERR_INPUT));
    assert_eq!(round_to_12(f64::INFINITY), Err(ERR_INPUT));
}

#[test]
fn non_reusable_cases_return_status_not_reusable_without_mutating_outputs() {
    let mut frame_out = [99.0_f64; FRAME_LEN];
    let mut key_out = [0xA5_u8; 256];
    let mut meta = ExtrusionDescriptorMeta {
        key_bytes: 777,
        total_controls: 777,
        total_knots: 777,
        rounded_height: 777.0,
    };

    // Degenerate path tangent (zero length)
    let path_zero_tan = [0.0, 0.0, 0.0, 0.0, 0.0, 5.0, 0.0, 0.0, 0.0];
    let headers = [1u32, 0u32, 2u32, 2u32];
    let knots = [0.0, 1.0];
    let controls = [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0];
    let code = unsafe {
        narwhal_pure_core_extrusion_descriptor_v1(
            path_zero_tan.as_ptr(),
            path_zero_tan.len(),
            0,
            0,
            headers.as_ptr(),
            1,
            knots.as_ptr(),
            knots.len(),
            controls.as_ptr(),
            controls.len(),
            frame_out.as_mut_ptr(),
            frame_out.len(),
            key_out.as_mut_ptr(),
            key_out.len(),
            &mut meta,
        )
    };
    assert_eq!(code, STATUS_NOT_REUSABLE);
    assert_eq!(frame_out, [99.0_f64; FRAME_LEN]);
    assert_eq!(key_out, [0xA5_u8; 256]);
    assert_eq!(meta, ExtrusionDescriptorMeta::default());

    // Zero height
    let path_zero_height = [1.0, 2.0, 3.0, 1.0, 2.0, 3.0, 0.0, 0.0, 1.0];
    assert_eq!(
        compute_extrusion_descriptor(&path_zero_height, 0, 0, &headers, &knots, &controls),
        Ok(DescriptorOutcome::NotReusable)
    );

    // Collinear controls along path tangent
    let path_ok = [0.0, 0.0, 0.0, 0.0, 0.0, 5.0, 0.0, 0.0, 1.0];
    let controls_collinear = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 3.0, 1.0];
    assert_eq!(
        compute_extrusion_descriptor(&path_ok, 0, 0, &headers, &knots, &controls_collinear),
        Ok(DescriptorOutcome::NotReusable)
    );
}

#[test]
fn c_abi_two_pass_capacity_aliasing_and_error_transactionality() {
    let path_geom = [10.0, 20.0, 30.0, 10.0, 20.0, 35.0, 0.0, 0.0, 1.0];
    let headers = [1u32, 0u32, 2u32, 2u32];
    let knots = [0.0, 1.0];
    let controls = [10.0, 20.0, 30.0, 1.0, 10.0, 22.0, 30.0, 1.0];

    // Pass 1: zero-capacity size query
    let mut meta = ExtrusionDescriptorMeta::default();
    let code = unsafe {
        narwhal_pure_core_extrusion_descriptor_v1(
            path_geom.as_ptr(),
            path_geom.len(),
            2,
            default_extrusion_flags(),
            headers.as_ptr(),
            1,
            knots.as_ptr(),
            knots.len(),
            controls.as_ptr(),
            controls.len(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    assert_eq!(code, ERR_CAPACITY);
    assert_eq!(meta.key_bytes, 24 + 16 + 2 * 8 + 2 * 32);
    assert_eq!(meta.total_controls, 2);
    assert_eq!(meta.total_knots, 2);
    assert_eq!(meta.rounded_height, 5.0);

    // Undersized key buffer must remain completely untouched.
    let mut sentinel_frame = [42.0_f64; FRAME_LEN];
    let mut short_key = [0x5A_u8; 8];
    let code_short = unsafe {
        narwhal_pure_core_extrusion_descriptor_v1(
            path_geom.as_ptr(),
            path_geom.len(),
            2,
            default_extrusion_flags(),
            headers.as_ptr(),
            1,
            knots.as_ptr(),
            knots.len(),
            controls.as_ptr(),
            controls.len(),
            sentinel_frame.as_mut_ptr(),
            sentinel_frame.len(),
            short_key.as_mut_ptr(),
            short_key.len(),
            &mut meta,
        )
    };
    assert_eq!(code_short, ERR_CAPACITY);
    assert_eq!(sentinel_frame, [42.0_f64; FRAME_LEN]);
    assert_eq!(short_key, [0x5A_u8; 8]);

    // Pass 2: exact capacity succeeds
    let mut frame_out = [0.0_f64; FRAME_LEN];
    let mut key_out = vec![0u8; meta.key_bytes];
    let code_ok = unsafe {
        narwhal_pure_core_extrusion_descriptor_v1(
            path_geom.as_ptr(),
            path_geom.len(),
            2,
            default_extrusion_flags(),
            headers.as_ptr(),
            1,
            knots.as_ptr(),
            knots.len(),
            controls.as_ptr(),
            controls.len(),
            frame_out.as_mut_ptr(),
            frame_out.len(),
            key_out.as_mut_ptr(),
            key_out.len(),
            &mut meta,
        )
    };
    assert_eq!(code_ok, STATUS_OK);
    assert_eq!(frame_out[12], 5.0);

    // Malformed flags / nonfinite / null meta_out
    let code_null_meta = unsafe {
        narwhal_pure_core_extrusion_descriptor_v1(
            path_geom.as_ptr(),
            path_geom.len(),
            2,
            0,
            headers.as_ptr(),
            1,
            knots.as_ptr(),
            knots.len(),
            controls.as_ptr(),
            controls.len(),
            frame_out.as_mut_ptr(),
            frame_out.len(),
            key_out.as_mut_ptr(),
            key_out.len(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(code_null_meta, ERR_NULL_OR_ALIGN);

    let code_bad_flags = unsafe {
        narwhal_pure_core_extrusion_descriptor_v1(
            path_geom.as_ptr(),
            path_geom.len(),
            2,
            1 << 31,
            headers.as_ptr(),
            1,
            knots.as_ptr(),
            knots.len(),
            controls.as_ptr(),
            controls.len(),
            frame_out.as_mut_ptr(),
            frame_out.len(),
            key_out.as_mut_ptr(),
            key_out.len(),
            &mut meta,
        )
    };
    assert_eq!(code_bad_flags, ERR_INPUT);

    // Relocate C ABI: aliasing points_out == points_in must be refused with ERR_NULL_OR_ALIGN.
    let mut pts = [7.0, 22.0, 34.0];
    let mut out_count = 999usize;
    let code_alias = unsafe {
        narwhal_pure_core_extrusion_relocate_points_v1(
            DIRECTION_WORLD_TO_LOCAL,
            frame_out.as_ptr(),
            frame_out.len(),
            pts.as_ptr(),
            1,
            pts.as_mut_ptr(),
            1,
            &mut out_count,
        )
    };
    assert_eq!(code_alias, ERR_NULL_OR_ALIGN);
    assert_eq!(pts, [7.0, 22.0, 34.0]);
    assert_eq!(out_count, 999);

    // Relocate C ABI: nonfinite point refuses without touching output buffer.
    let bad_pts = [7.0, f64::NAN, 34.0];
    let mut out_pts = [123.0, 456.0, 789.0];
    let code_nan = unsafe {
        narwhal_pure_core_extrusion_relocate_points_v1(
            DIRECTION_WORLD_TO_LOCAL,
            frame_out.as_ptr(),
            frame_out.len(),
            bad_pts.as_ptr(),
            1,
            out_pts.as_mut_ptr(),
            1,
            &mut out_count,
        )
    };
    assert_eq!(code_nan, ERR_INPUT);
    assert_eq!(out_pts, [123.0, 456.0, 789.0]);

    // Relocate C ABI: valid round-trip.
    let code_reloc = unsafe {
        narwhal_pure_core_extrusion_relocate_points_v1(
            DIRECTION_WORLD_TO_LOCAL,
            frame_out.as_ptr(),
            frame_out.len(),
            pts.as_ptr(),
            1,
            out_pts.as_mut_ptr(),
            1,
            &mut out_count,
        )
    };
    assert_eq!(code_reloc, STATUS_OK);
    assert_eq!(out_count, 1);
    assert_eq!(out_pts, [2.0, 3.0, 4.0]);
}

#[test]
fn c_abi_accepts_uninitialized_maybe_uninit_outputs_and_preserves_short_and_error_sentinels() {
    let path_geom = [10.0, 20.0, 30.0, 10.0, 20.0, 35.0, 0.0, 0.0, 1.0];
    let headers = [1u32, 0u32, 2u32, 2u32];
    let knots = [0.0, 1.0];
    let controls = [10.0, 20.0, 30.0, 1.0, 10.0, 22.0, 30.0, 1.0];
    let expected_key_bytes = 24 + 16 + 2 * 8 + 2 * 32;

    // 1. Two-pass zero-capacity query into MaybeUninit<ExtrusionDescriptorMeta>.
    let mut meta_query = MaybeUninit::<ExtrusionDescriptorMeta>::uninit();
    let code_query = unsafe {
        narwhal_pure_core_extrusion_descriptor_v1(
            path_geom.as_ptr(),
            path_geom.len(),
            2,
            default_extrusion_flags(),
            headers.as_ptr(),
            1,
            knots.as_ptr(),
            knots.len(),
            controls.as_ptr(),
            controls.len(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            meta_query.as_mut_ptr(),
        )
    };
    assert_eq!(code_query, ERR_CAPACITY);
    let meta_query = unsafe { meta_query.assume_init() };
    assert_eq!(meta_query.key_bytes, expected_key_bytes);
    assert_eq!(meta_query.total_controls, 2);
    assert_eq!(meta_query.total_knots, 2);
    assert_eq!(meta_query.rounded_height, 5.0);

    // 2. Short frame buffer (even with sufficient key buffer) must not touch either sentinel.
    let frame_sentinel = f64::from_bits(0xDEAD_BEEF_CAFE_BABE);
    let mut short_frame = [frame_sentinel; 4];
    let mut key_sentinel_buf = vec![0xA5_u8; expected_key_bytes];
    let mut meta_short_frame = MaybeUninit::<ExtrusionDescriptorMeta>::uninit();
    let code_short_frame = unsafe {
        narwhal_pure_core_extrusion_descriptor_v1(
            path_geom.as_ptr(),
            path_geom.len(),
            2,
            default_extrusion_flags(),
            headers.as_ptr(),
            1,
            knots.as_ptr(),
            knots.len(),
            controls.as_ptr(),
            controls.len(),
            short_frame.as_mut_ptr(),
            short_frame.len(),
            key_sentinel_buf.as_mut_ptr(),
            key_sentinel_buf.len(),
            meta_short_frame.as_mut_ptr(),
        )
    };
    assert_eq!(code_short_frame, ERR_CAPACITY);
    assert!(short_frame
        .iter()
        .all(|v| v.to_bits() == frame_sentinel.to_bits()));
    assert!(key_sentinel_buf.iter().all(|&b| b == 0xA5));
    let meta_short_frame = unsafe { meta_short_frame.assume_init() };
    assert_eq!(meta_short_frame.key_bytes, expected_key_bytes);

    // 3. Error sentinels (ERR_INPUT and ERR_NULL_OR_ALIGN overlap) leave all outputs untouched.
    let mut full_frame_sentinel = [frame_sentinel; FRAME_LEN];
    let sentinel_meta = ExtrusionDescriptorMeta {
        key_bytes: 777,
        total_controls: 888,
        total_knots: 999,
        rounded_height: 123.5,
    };
    let mut meta_sentinel = sentinel_meta;
    let code_bad_input = unsafe {
        narwhal_pure_core_extrusion_descriptor_v1(
            path_geom.as_ptr(),
            path_geom.len(),
            2,
            1 << 30,
            headers.as_ptr(),
            1,
            knots.as_ptr(),
            knots.len(),
            controls.as_ptr(),
            controls.len(),
            full_frame_sentinel.as_mut_ptr(),
            full_frame_sentinel.len(),
            key_sentinel_buf.as_mut_ptr(),
            key_sentinel_buf.len(),
            &mut meta_sentinel,
        )
    };
    assert_eq!(code_bad_input, ERR_INPUT);
    assert!(full_frame_sentinel
        .iter()
        .all(|v| v.to_bits() == frame_sentinel.to_bits()));
    assert!(key_sentinel_buf.iter().all(|&b| b == 0xA5));
    assert_eq!(meta_sentinel, sentinel_meta);

    // Overlap between meta_out and frame_out refuses before any write.
    let code_overlap_meta = unsafe {
        narwhal_pure_core_extrusion_descriptor_v1(
            path_geom.as_ptr(),
            path_geom.len(),
            2,
            default_extrusion_flags(),
            headers.as_ptr(),
            1,
            knots.as_ptr(),
            knots.len(),
            controls.as_ptr(),
            controls.len(),
            full_frame_sentinel.as_mut_ptr(),
            full_frame_sentinel.len(),
            key_sentinel_buf.as_mut_ptr(),
            key_sentinel_buf.len(),
            full_frame_sentinel
                .as_mut_ptr()
                .cast::<ExtrusionDescriptorMeta>(),
        )
    };
    assert_eq!(code_overlap_meta, ERR_NULL_OR_ALIGN);
    assert!(full_frame_sentinel
        .iter()
        .all(|v| v.to_bits() == frame_sentinel.to_bits()));
    assert!(key_sentinel_buf.iter().all(|&b| b == 0xA5));

    // 4. STATUS_NOT_REUSABLE writes default meta to MaybeUninit while leaving buffer sentinels untouched.
    let collinear_controls = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 3.0, 1.0];
    let mut meta_non_reusable = MaybeUninit::<ExtrusionDescriptorMeta>::uninit();
    let code_not_reusable = unsafe {
        narwhal_pure_core_extrusion_descriptor_v1(
            path_geom.as_ptr(),
            path_geom.len(),
            2,
            default_extrusion_flags(),
            headers.as_ptr(),
            1,
            knots.as_ptr(),
            knots.len(),
            collinear_controls.as_ptr(),
            collinear_controls.len(),
            full_frame_sentinel.as_mut_ptr(),
            full_frame_sentinel.len(),
            key_sentinel_buf.as_mut_ptr(),
            key_sentinel_buf.len(),
            meta_non_reusable.as_mut_ptr(),
        )
    };
    assert_eq!(code_not_reusable, STATUS_NOT_REUSABLE);
    assert_eq!(
        unsafe { meta_non_reusable.assume_init() },
        ExtrusionDescriptorMeta::default()
    );
    assert!(full_frame_sentinel
        .iter()
        .all(|v| v.to_bits() == frame_sentinel.to_bits()));
    assert!(key_sentinel_buf.iter().all(|&b| b == 0xA5));

    // 5. STATUS_OK writing directly into completely uninitialized MaybeUninit storage.
    let mut frame_uninit = [MaybeUninit::<f64>::uninit(); FRAME_LEN];
    let mut key_uninit = vec![MaybeUninit::<u8>::uninit(); expected_key_bytes];
    let mut meta_uninit = MaybeUninit::<ExtrusionDescriptorMeta>::uninit();
    let code_ok = unsafe {
        narwhal_pure_core_extrusion_descriptor_v1(
            path_geom.as_ptr(),
            path_geom.len(),
            2,
            default_extrusion_flags(),
            headers.as_ptr(),
            1,
            knots.as_ptr(),
            knots.len(),
            controls.as_ptr(),
            controls.len(),
            frame_uninit.as_mut_ptr().cast::<f64>(),
            frame_uninit.len(),
            key_uninit.as_mut_ptr().cast::<u8>(),
            key_uninit.len(),
            meta_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(code_ok, STATUS_OK);

    let frame_init = frame_uninit.map(|v| unsafe { v.assume_init() });
    let key_init: Vec<u8> = key_uninit
        .into_iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    let meta_init = unsafe { meta_uninit.assume_init() };

    let DescriptorOutcome::Reusable(expected_desc) = compute_extrusion_descriptor(
        &path_geom,
        2,
        default_extrusion_flags(),
        &headers,
        &knots,
        &controls,
    )
    .expect("reference descriptor must succeed") else {
        panic!("expected reusable reference descriptor");
    };
    assert_eq!(frame_init, expected_desc.frame);
    assert_eq!(key_init, expected_desc.key_bytes);
    assert_eq!(
        meta_init,
        ExtrusionDescriptorMeta {
            key_bytes: expected_desc.key_bytes.len(),
            total_controls: 2,
            total_knots: 2,
            rounded_height: 5.0,
        }
    );

    // 6. Relocate C ABI: short capacity and error sentinels + MaybeUninit round-trip.
    let world_pts = [7.0, 22.0, 34.0, 10.0, 20.0, 30.0];
    let mut pts_sentinel = [-999.0_f64; 6];
    let mut out_count_short = MaybeUninit::<usize>::uninit();
    let code_reloc_short = unsafe {
        narwhal_pure_core_extrusion_relocate_points_v1(
            DIRECTION_WORLD_TO_LOCAL,
            frame_init.as_ptr(),
            frame_init.len(),
            world_pts.as_ptr(),
            2,
            pts_sentinel.as_mut_ptr(),
            1,
            out_count_short.as_mut_ptr(),
        )
    };
    assert_eq!(code_reloc_short, ERR_CAPACITY);
    assert_eq!(unsafe { out_count_short.assume_init() }, 2);
    assert_eq!(pts_sentinel, [-999.0_f64; 6]);

    // Invalid direction leaves both points_out and out_point_count sentinels untouched.
    let mut count_sentinel = 77usize;
    let code_reloc_bad_dir = unsafe {
        narwhal_pure_core_extrusion_relocate_points_v1(
            99,
            frame_init.as_ptr(),
            frame_init.len(),
            world_pts.as_ptr(),
            2,
            pts_sentinel.as_mut_ptr(),
            2,
            &mut count_sentinel,
        )
    };
    assert_eq!(code_reloc_bad_dir, ERR_INPUT);
    assert_eq!(pts_sentinel, [-999.0_f64; 6]);
    assert_eq!(count_sentinel, 77);

    // World -> local into uninitialized MaybeUninit buffers.
    let mut local_uninit = [MaybeUninit::<f64>::uninit(); 6];
    let mut out_count_uninit = MaybeUninit::<usize>::uninit();
    let code_w2l = unsafe {
        narwhal_pure_core_extrusion_relocate_points_v1(
            DIRECTION_WORLD_TO_LOCAL,
            frame_init.as_ptr(),
            frame_init.len(),
            world_pts.as_ptr(),
            2,
            local_uninit.as_mut_ptr().cast::<f64>(),
            2,
            out_count_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(code_w2l, STATUS_OK);
    assert_eq!(unsafe { out_count_uninit.assume_init() }, 2);
    let local_init = local_uninit.map(|v| unsafe { v.assume_init() });
    assert_eq!(local_init, [2.0, 3.0, 4.0, 0.0, 0.0, 0.0]);

    // Local -> world into uninitialized MaybeUninit buffers.
    let mut world_uninit = [MaybeUninit::<f64>::uninit(); 6];
    let mut out_count_back = MaybeUninit::<usize>::uninit();
    let code_l2w = unsafe {
        narwhal_pure_core_extrusion_relocate_points_v1(
            DIRECTION_LOCAL_TO_WORLD,
            frame_init.as_ptr(),
            frame_init.len(),
            local_init.as_ptr(),
            2,
            world_uninit.as_mut_ptr().cast::<f64>(),
            2,
            out_count_back.as_mut_ptr(),
        )
    };
    assert_eq!(code_l2w, STATUS_OK);
    assert_eq!(unsafe { out_count_back.assume_init() }, 2);
    let world_init = world_uninit.map(|v| unsafe { v.assume_init() });
    assert_eq!(world_init, world_pts);

    // Zero points with null points_out and MaybeUninit out_point_count succeeds cleanly.
    let mut zero_count = MaybeUninit::<usize>::uninit();
    let code_zero = unsafe {
        narwhal_pure_core_extrusion_relocate_points_v1(
            DIRECTION_WORLD_TO_LOCAL,
            frame_init.as_ptr(),
            frame_init.len(),
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            zero_count.as_mut_ptr(),
        )
    };
    assert_eq!(code_zero, STATUS_OK);
    assert_eq!(unsafe { zero_count.assume_init() }, 0);
}
