//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, frame/stage checks, and transactional C ABI tests
//! for `narwhal_pure_core_preview_torus_v1`.

use narwhal_pure_core::preview_compute_torus::{
    compute_torus_rows, narwhal_pure_core_preview_torus_v1, Point, TorusPacketMeta,
    MAX_POSITIONS_CAPACITY, MAX_ROW_OFFSETS_CAPACITY, MAX_SEGMENTS, STATUS_CAPACITY,
    STATUS_INVALID_INPUT, STATUS_OK, STATUS_POINTER_ERROR,
};

const WORLD_X: Point = [1.0, 0.0, 0.0];
const WORLD_Y: Point = [0.0, 1.0, 0.0];
const WORLD_Z: Point = [0.0, 0.0, 1.0];

const FRONT_X: Point = [1.0, 0.0, 0.0];
const FRONT_Y: Point = [0.0, 0.0, 1.0];
const FRONT_Z: Point = [0.0, -1.0, 0.0];

const TRIG_TOL: f64 = 1e-12;

fn pack(
    center: Point,
    cursor: Point,
    xaxis: Point,
    yaxis: Point,
    zaxis: Point,
    major: f64,
    minor: f64,
) -> [f64; 17] {
    [
        center[0], center[1], center[2], cursor[0], cursor[1], cursor[2], xaxis[0], xaxis[1],
        xaxis[2], yaxis[0], yaxis[1], yaxis[2], zaxis[0], zaxis[1], zaxis[2], major, minor,
    ]
}

fn assert_point_exact(actual: Point, expected: Point, label: &str) {
    assert_eq!(
        actual, expected,
        "{label}: expected exact {expected:?}, got {actual:?}"
    );
}

fn assert_point_close(actual: Point, expected: Point, tol: f64, label: &str) {
    for k in 0..3 {
        let diff = (actual[k] - expected[k]).abs();
        assert!(
            diff <= tol,
            "{label}[{k}]: expected {expected:?}, got {actual:?} (diff={diff:.3e} > {tol:.1e})"
        );
    }
}

fn bbox(rows: &[Vec<Point>]) -> (Point, Point) {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for row in rows {
        for p in row {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
    }
    (lo, hi)
}

fn call_two_pass(input: &[f64], segments: usize, stage: u32) -> (i32, Vec<Vec<Point>>) {
    let mut meta = TorusPacketMeta::default();
    let status = unsafe {
        narwhal_pure_core_preview_torus_v1(
            input.as_ptr(),
            input.len(),
            segments,
            stage,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            &mut meta,
        )
    };
    if status == STATUS_OK {
        assert_eq!(meta.rows, 0);
        assert_eq!(meta.values, 0);
        return (STATUS_OK, Vec::new());
    }
    if status != STATUS_CAPACITY {
        return (status, Vec::new());
    }

    let mut positions = vec![f64::NAN; meta.values];
    let mut offsets = vec![usize::MAX; meta.rows + 1];
    let mut meta2 = TorusPacketMeta::default();
    let status2 = unsafe {
        narwhal_pure_core_preview_torus_v1(
            input.as_ptr(),
            input.len(),
            segments,
            stage,
            positions.as_mut_ptr(),
            positions.len(),
            offsets.as_mut_ptr(),
            offsets.len(),
            &mut meta2,
        )
    };
    assert_eq!(status2, STATUS_OK);
    assert_eq!(meta2, meta);
    assert_eq!(offsets[0], 0);
    assert_eq!(offsets[meta2.rows] * 3, meta2.values);

    let mut out = Vec::with_capacity(meta2.rows);
    for r in 0..meta2.rows {
        let start = offsets[r];
        let stop = offsets[r + 1];
        assert!(start <= stop);
        let mut row = Vec::with_capacity(stop - start);
        for p in start..stop {
            row.push([positions[p * 3], positions[p * 3 + 1], positions[p * 3 + 2]]);
        }
        out.push(row);
    }
    (STATUS_OK, out)
}

#[test]
fn literal_world_xy_nine_rows_and_endpoints() {
    // Independent literal control from Issue #737:
    // center=(0,0,0), args=[center, 3], cursor=(4,0,0) => minor=1.
    // Nine rows: major r=3, outer r=4, inner r=2, two r=3 rings at z=+1,-1, four tube meridians.
    let input = pack(
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        3.0,
        0.0,
    );
    let (status, rows) = call_two_pass(&input, 64, 2);
    assert_eq!(status, STATUS_OK);
    assert_eq!(rows.len(), 9, "major=3, minor=1 must produce 9 wire rows");
    for (idx, row) in rows.iter().enumerate() {
        assert_eq!(row.len(), 65, "row {idx} must have segments+1 points");
        assert_point_close(row[0], row[64], TRIG_TOL, &format!("row {idx} closure"));
    }

    // Literal first points
    assert_point_exact(rows[0][0], [3.0, 0.0, 0.0], "row 0 major ring");
    assert_point_exact(rows[1][0], [4.0, 0.0, 0.0], "row 1 outer ring");
    assert_point_exact(rows[2][0], [2.0, 0.0, 0.0], "row 2 inner ring");
    assert_point_exact(rows[3][0], [3.0, 0.0, 1.0], "row 3 top ring z=+1");
    assert_point_exact(rows[4][0], [3.0, 0.0, -1.0], "row 4 bottom ring z=-1");
    assert_point_exact(rows[5][0], [4.0, 0.0, 0.0], "row 5 first meridian");
    assert_point_close(rows[6][0], [0.0, 4.0, 0.0], TRIG_TOL, "row 6 meridian +Y");
    assert_point_close(rows[7][0], [-4.0, 0.0, 0.0], TRIG_TOL, "row 7 meridian -X");
    assert_point_close(rows[8][0], [0.0, -4.0, 0.0], TRIG_TOL, "row 8 meridian -Y");

    // Quarter-turn checks on first meridian (u=+X, v=+Z, center=(3,0,0), r=1)
    assert_point_close(rows[5][16], [3.0, 0.0, 1.0], TRIG_TOL, "meridian 0 top");
    assert_point_close(rows[5][32], [2.0, 0.0, 0.0], TRIG_TOL, "meridian 0 inner");
    assert_point_close(rows[5][48], [3.0, 0.0, -1.0], TRIG_TOL, "meridian 0 bottom");

    // Bounding box check
    let (lo, hi) = bbox(&rows);
    assert_point_close(lo, [-4.0, -4.0, -1.0], TRIG_TOL, "bbox lo");
    assert_point_close(hi, [4.0, 4.0, 1.0], TRIG_TOL, "bbox hi");
}

#[test]
fn cursor_above_ring_measures_minor_from_major_ring() {
    // Matches spike/test_solid_previews.py: center=(0,0,0), major=5, cursor=(5,0,2) => minor=2.
    let input = pack(
        [0.0, 0.0, 0.0],
        [5.0, 0.0, 2.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        5.0,
        0.0,
    );
    let (status, rows) = call_two_pass(&input, 64, 2);
    assert_eq!(status, STATUS_OK);
    assert_eq!(rows.len(), 9);
    assert_point_exact(rows[1][0], [7.0, 0.0, 0.0], "outer ring r=7");
    assert_point_exact(rows[2][0], [3.0, 0.0, 0.0], "inner ring r=3");
    assert_point_exact(rows[3][0], [5.0, 0.0, 2.0], "top ring z=+2");
    assert_point_exact(rows[4][0], [5.0, 0.0, -2.0], "bottom ring z=-2");
    let (lo, hi) = bbox(&rows);
    assert_point_close(lo, [-7.0, -7.0, -2.0], TRIG_TOL, "bbox lo");
    assert_point_close(hi, [7.0, 7.0, 2.0], TRIG_TOL, "bbox hi");
}

#[test]
fn missing_inner_ring_when_minor_ge_major() {
    // major=1, minor=2 => major - minor = -1 <= 0, omit inner ring (8 rows total).
    let input_stage2 = pack(
        [0.0, 0.0, 0.0],
        [3.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        1.0,
        0.0,
    );
    let (status, rows) = call_two_pass(&input_stage2, 32, 2);
    assert_eq!(status, STATUS_OK);
    assert_eq!(rows.len(), 8, "major=1, minor=2 must omit inner ring");
    assert_point_exact(rows[0][0], [1.0, 0.0, 0.0], "major ring r=1");
    assert_point_exact(rows[1][0], [3.0, 0.0, 0.0], "outer ring r=3");
    assert_point_exact(rows[2][0], [1.0, 0.0, 2.0], "top ring z=+2");
    assert_point_exact(rows[3][0], [1.0, 0.0, -2.0], "bottom ring z=-2");
    assert_point_exact(
        rows[4][0],
        [3.0, 0.0, 0.0],
        "first meridian starts at outer",
    );

    // Equal radii: major=2, minor=2 (stage 3 explicit) => also 8 rows.
    let input_eq = pack(
        [0.0, 0.0, 0.0],
        [99.0, 99.0, 99.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        2.0,
        2.0,
    );
    let (status_eq, rows_eq) = call_two_pass(&input_eq, 32, 3);
    assert_eq!(status_eq, STATUS_OK);
    assert_eq!(
        rows_eq.len(),
        8,
        "major==minor must omit zero-radius inner ring"
    );
    assert_point_exact(rows_eq[1][0], [4.0, 0.0, 0.0], "outer ring r=4");
    assert_point_exact(rows_eq[2][0], [2.0, 0.0, 2.0], "top ring z=+2");
}

#[test]
fn translated_front_cplane_frame() {
    // Front frame: X=(1,0,0), Y=(0,0,1), Z=(0,-1,0).
    // Center=(10,20,30), major=5, cursor=(10,18,35):
    // v = (0, -2, 5), h = v.Z = +2, rho = 5 => minor = hypot(5 - 5, 2) = 2.
    let input = pack(
        [10.0, 20.0, 30.0],
        [10.0, 18.0, 35.0],
        FRONT_X,
        FRONT_Y,
        FRONT_Z,
        5.0,
        0.0,
    );
    let (status, rows) = call_two_pass(&input, 64, 2);
    assert_eq!(status, STATUS_OK);
    assert_eq!(rows.len(), 9);
    assert_point_exact(rows[0][0], [15.0, 20.0, 30.0], "front major");
    assert_point_exact(rows[1][0], [17.0, 20.0, 30.0], "front outer");
    assert_point_exact(rows[2][0], [13.0, 20.0, 30.0], "front inner");
    assert_point_exact(rows[3][0], [15.0, 18.0, 30.0], "front +z ring");
    assert_point_exact(rows[4][0], [15.0, 22.0, 30.0], "front -z ring");
    assert_point_exact(rows[5][0], [17.0, 20.0, 30.0], "front meridian 0");
    assert_point_close(
        rows[6][0],
        [10.0, 20.0, 37.0],
        TRIG_TOL,
        "front meridian +Y",
    );
}

#[test]
fn stages_and_ordinary_empty_cases() {
    // Stage 0: ordinary no-preview stage -> 0 rows, STATUS_OK.
    let input0 = pack(
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        0.0,
        0.0,
    );
    let (s0, r0) = call_two_pass(&input0, 64, 0);
    assert_eq!(s0, STATUS_OK);
    assert!(r0.is_empty());

    // Stage 1 with cursor == center => major == 0 => 0 rows.
    let input1_zero = pack(
        [1.0, 2.0, 3.0],
        [1.0, 2.0, 3.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        0.0,
        0.0,
    );
    let (s1z, r1z) = call_two_pass(&input1_zero, 64, 1);
    assert_eq!(s1z, STATUS_OK);
    assert!(r1z.is_empty());

    // Stage 1 with cursor at distance 5 => 1 row (major ring of radius 5).
    let input1 = pack(
        [0.0, 0.0, 0.0],
        [0.0, 3.0, 4.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        0.0,
        0.0,
    );
    let (s1, r1) = call_two_pass(&input1, 64, 1);
    assert_eq!(s1, STATUS_OK);
    assert_eq!(r1.len(), 1);
    assert_point_exact(r1[0][0], [5.0, 0.0, 0.0], "stage 1 inferred major=5");

    // Stage 2 with cursor directly on major ring => minor == 0 => 1 row (major ring only).
    let input2_on_ring = pack(
        [0.0, 0.0, 0.0],
        [3.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        3.0,
        0.0,
    );
    let (s2z, r2z) = call_two_pass(&input2_on_ring, 64, 2);
    assert_eq!(s2z, STATUS_OK);
    assert_eq!(r2z.len(), 1);
    assert_point_exact(r2z[0][0], [3.0, 0.0, 0.0], "stage 2 zero minor");

    // Stage 2 with nonpositive major => 0 rows.
    let input2_neg = pack(
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        -1.0,
        0.0,
    );
    let (s2n, r2n) = call_two_pass(&input2_neg, 64, 2);
    assert_eq!(s2n, STATUS_OK);
    assert!(r2n.is_empty());

    // Stage 3 with nonpositive minor => 1 row (major ring only).
    let input3_neg = pack(
        [0.0, 0.0, 0.0],
        [9.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        3.0,
        -0.5,
    );
    let (s3n, r3n) = call_two_pass(&input3_neg, 64, 3);
    assert_eq!(s3n, STATUS_OK);
    assert_eq!(r3n.len(), 1);
    assert_point_exact(r3n[0][0], [3.0, 0.0, 0.0], "stage 3 nonpositive minor");
}

#[test]
fn malformed_refusals_and_nonfinite_overflow() {
    let base = pack(
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        3.0,
        1.0,
    );

    // Every input slot rejects NaN and Inf.
    for slot in 0..base.len() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut mutated = base;
            mutated[slot] = bad;
            assert_eq!(
                compute_torus_rows(&mutated, 16, 2),
                Err(STATUS_INVALID_INPUT),
                "slot {slot} with {bad} must be refused"
            );
        }
    }

    // Wrong length, segments out of range, stage out of range.
    assert_eq!(
        compute_torus_rows(&base[..16], 16, 2),
        Err(STATUS_INVALID_INPUT)
    );
    assert_eq!(compute_torus_rows(&base, 0, 2), Err(STATUS_INVALID_INPUT));
    assert_eq!(
        compute_torus_rows(&base, MAX_SEGMENTS + 1, 2),
        Err(STATUS_INVALID_INPUT)
    );
    assert_eq!(compute_torus_rows(&base, 16, 4), Err(STATUS_INVALID_INPUT));

    // Non-orthonormal / zero frame axes.
    let zero_axis = pack(
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        WORLD_Y,
        WORLD_Z,
        3.0,
        1.0,
    );
    assert_eq!(
        compute_torus_rows(&zero_axis, 16, 2),
        Err(STATUS_INVALID_INPUT)
    );

    let skewed = pack(
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.5, 0.866_025_403_784_438_6, 0.0],
        WORLD_Z,
        3.0,
        1.0,
    );
    assert_eq!(
        compute_torus_rows(&skewed, 16, 2),
        Err(STATUS_INVALID_INPUT)
    );

    let scaled = pack(
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
        WORLD_Y,
        WORLD_Z,
        3.0,
        1.0,
    );
    assert_eq!(
        compute_torus_rows(&scaled, 16, 2),
        Err(STATUS_INVALID_INPUT)
    );

    // Overflowing radius sum (nonfinite computed result).
    let overflow = pack(
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        1e308,
        1e308,
    );
    assert_eq!(
        compute_torus_rows(&overflow, 16, 3),
        Err(STATUS_INVALID_INPUT)
    );
}

#[test]
fn abi_transactional_capacity_pointer_and_aliasing() {
    let input = pack(
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        3.0,
        0.0,
    );
    let segments = 16;
    let expected_rows = 9;
    let expected_values = expected_rows * (segments + 1) * 3;
    let expected_offsets = expected_rows + 1;

    let pos_canary = -98765.25_f64;
    let off_canary = 0xDEAD_BEEF_usize;
    let meta_canary = TorusPacketMeta {
        values: 777,
        rows: 555,
    };

    // 1. Undersized positions buffer: returns -3, updates metadata, leaves canaries untouched.
    let mut pos = vec![pos_canary; expected_values - 1];
    let mut off = vec![off_canary; expected_offsets];
    let mut meta = meta_canary;
    let rc = unsafe {
        narwhal_pure_core_preview_torus_v1(
            input.as_ptr(),
            input.len(),
            segments,
            2,
            pos.as_mut_ptr(),
            pos.len(),
            off.as_mut_ptr(),
            off.len(),
            &mut meta,
        )
    };
    assert_eq!(rc, STATUS_CAPACITY);
    assert_eq!(
        meta,
        TorusPacketMeta {
            values: expected_values,
            rows: expected_rows,
        }
    );
    assert!(pos.iter().all(|&v| v == pos_canary));
    assert!(off.iter().all(|&v| v == off_canary));

    // 2. Undersized row_offsets buffer: returns -3, updates metadata, leaves canaries untouched.
    let mut pos2 = vec![pos_canary; expected_values];
    let mut off2 = vec![off_canary; expected_offsets - 1];
    let mut meta2 = meta_canary;
    let rc2 = unsafe {
        narwhal_pure_core_preview_torus_v1(
            input.as_ptr(),
            input.len(),
            segments,
            2,
            pos2.as_mut_ptr(),
            pos2.len(),
            off2.as_mut_ptr(),
            off2.len(),
            &mut meta2,
        )
    };
    assert_eq!(rc2, STATUS_CAPACITY);
    assert_eq!(meta2.values, expected_values);
    assert_eq!(meta2.rows, expected_rows);
    assert!(pos2.iter().all(|&v| v == pos_canary));
    assert!(off2.iter().all(|&v| v == off_canary));

    // 3. Invalid input leaves metadata AND output buffers untouched.
    let mut bad = input;
    bad[0] = f64::NAN;
    let mut pos3 = vec![pos_canary; expected_values];
    let mut off3 = vec![off_canary; expected_offsets];
    let mut meta3 = meta_canary;
    let rc3 = unsafe {
        narwhal_pure_core_preview_torus_v1(
            bad.as_ptr(),
            bad.len(),
            segments,
            2,
            pos3.as_mut_ptr(),
            pos3.len(),
            off3.as_mut_ptr(),
            off3.len(),
            &mut meta3,
        )
    };
    assert_eq!(rc3, STATUS_INVALID_INPUT);
    assert_eq!(meta3, meta_canary);
    assert!(pos3.iter().all(|&v| v == pos_canary));
    assert!(off3.iter().all(|&v| v == off_canary));

    // 4. Excessive capacities refused with -2.
    let mut meta4 = meta_canary;
    let rc4 = unsafe {
        narwhal_pure_core_preview_torus_v1(
            input.as_ptr(),
            input.len(),
            segments,
            2,
            pos3.as_mut_ptr(),
            MAX_POSITIONS_CAPACITY + 1,
            off3.as_mut_ptr(),
            off3.len(),
            &mut meta4,
        )
    };
    assert_eq!(rc4, STATUS_INVALID_INPUT);
    assert_eq!(meta4, meta_canary);

    let rc5 = unsafe {
        narwhal_pure_core_preview_torus_v1(
            input.as_ptr(),
            input.len(),
            segments,
            2,
            pos3.as_mut_ptr(),
            pos3.len(),
            off3.as_mut_ptr(),
            MAX_ROW_OFFSETS_CAPACITY + 1,
            &mut meta4,
        )
    };
    assert_eq!(rc5, STATUS_INVALID_INPUT);
    assert_eq!(meta4, meta_canary);

    // 5. Null pointers refused with -1.
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_torus_v1(
                input.as_ptr(),
                input.len(),
                segments,
                2,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
            )
        },
        STATUS_POINTER_ERROR
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_torus_v1(
                std::ptr::null(),
                input.len(),
                segments,
                2,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0,
                &mut meta4,
            )
        },
        STATUS_POINTER_ERROR
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_torus_v1(
                input.as_ptr(),
                input.len(),
                segments,
                2,
                std::ptr::null_mut(),
                1,
                std::ptr::null_mut(),
                0,
                &mut meta4,
            )
        },
        STATUS_POINTER_ERROR
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_preview_torus_v1(
                input.as_ptr(),
                input.len(),
                segments,
                2,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                1,
                &mut meta4,
            )
        },
        STATUS_POINTER_ERROR
    );

    // 6. Overlapping input and output buffer refused with -1, zero writes.
    let mut shared = vec![0.0_f64; expected_values];
    shared[..17].copy_from_slice(&input);
    let mut meta_alias = meta_canary;
    let rc_alias = unsafe {
        narwhal_pure_core_preview_torus_v1(
            shared.as_ptr(),
            17,
            segments,
            2,
            shared.as_mut_ptr(),
            expected_values,
            off3.as_mut_ptr(),
            off3.len(),
            &mut meta_alias,
        )
    };
    assert_eq!(rc_alias, STATUS_POINTER_ERROR);
    assert_eq!(meta_alias, meta_canary);
    assert_eq!(&shared[..17], &input);
}

#[test]
fn abi_accepts_uninitialized_maybeuninit_outputs_and_preserves_short_error_sentinels() {
    use std::mem::MaybeUninit;

    let input = pack(
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        WORLD_X,
        WORLD_Y,
        WORLD_Z,
        3.0,
        0.0,
    );
    let segments = 16;
    let expected_rows = 9usize;
    let expected_points_per_row = segments + 1;
    let expected_values = expected_rows * expected_points_per_row * 3;
    let expected_offsets = expected_rows + 1;

    // 1. Size-query into uninitialized MaybeUninit<TorusPacketMeta>
    let mut query_meta = MaybeUninit::<TorusPacketMeta>::uninit();
    let q_rc = unsafe {
        narwhal_pure_core_preview_torus_v1(
            input.as_ptr(),
            input.len(),
            segments,
            2,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            query_meta.as_mut_ptr(),
        )
    };
    assert_eq!(q_rc, STATUS_CAPACITY);
    let q_meta = unsafe { query_meta.assume_init() };
    assert_eq!(
        q_meta,
        TorusPacketMeta {
            values: expected_values,
            rows: expected_rows,
        }
    );

    // 2. Write into oversized uninitialized MaybeUninit buffers (including uninit tail slots)
    let mut pos_uninit = vec![MaybeUninit::<f64>::uninit(); expected_values + 5];
    let mut off_uninit = vec![MaybeUninit::<usize>::uninit(); expected_offsets + 2];
    let mut meta_uninit = MaybeUninit::<TorusPacketMeta>::uninit();
    let rc = unsafe {
        narwhal_pure_core_preview_torus_v1(
            input.as_ptr(),
            input.len(),
            segments,
            2,
            pos_uninit.as_mut_ptr().cast::<f64>(),
            pos_uninit.len(),
            off_uninit.as_mut_ptr().cast::<usize>(),
            off_uninit.len(),
            meta_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(rc, STATUS_OK);
    let meta_out = unsafe { meta_uninit.assume_init() };
    assert_eq!(meta_out, q_meta);

    let offsets: Vec<usize> = off_uninit[..expected_offsets]
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    assert_eq!(offsets[0], 0);
    assert_eq!(offsets[expected_rows] * 3, expected_values);
    for r in 0..expected_rows {
        assert_eq!(offsets[r + 1] - offsets[r], expected_points_per_row);
    }

    let positions: Vec<f64> = pos_uninit[..expected_values]
        .iter()
        .map(|slot| unsafe { slot.assume_init() })
        .collect();
    assert_point_exact(
        [positions[0], positions[1], positions[2]],
        [3.0, 0.0, 0.0],
        "uninit row 0",
    );
    let row1_start = offsets[1] * 3;
    assert_point_exact(
        [
            positions[row1_start],
            positions[row1_start + 1],
            positions[row1_start + 2],
        ],
        [4.0, 0.0, 0.0],
        "uninit row 1 outer",
    );
    let row2_start = offsets[2] * 3;
    assert_point_exact(
        [
            positions[row2_start],
            positions[row2_start + 1],
            positions[row2_start + 2],
        ],
        [2.0, 0.0, 0.0],
        "uninit row 2 inner",
    );
    let row3_start = offsets[3] * 3;
    assert_point_exact(
        [
            positions[row3_start],
            positions[row3_start + 1],
            positions[row3_start + 2],
        ],
        [3.0, 0.0, 1.0],
        "uninit row 3 top",
    );

    // 3. Stage 0 (empty packet) into MaybeUninit<TorusPacketMeta> preserves non-null sentinel buffers
    let pos_sentinel = f64::from_bits(0x7FF8_0000_0000_1234);
    let off_sentinel = 0xCAFE_BABE_usize;
    let mut pos_stage0 = vec![pos_sentinel; 4];
    let mut off_stage0 = vec![off_sentinel; 2];
    let mut meta_stage0 = MaybeUninit::<TorusPacketMeta>::uninit();
    let rc_s0 = unsafe {
        narwhal_pure_core_preview_torus_v1(
            input.as_ptr(),
            input.len(),
            segments,
            0,
            pos_stage0.as_mut_ptr(),
            pos_stage0.len(),
            off_stage0.as_mut_ptr(),
            off_stage0.len(),
            meta_stage0.as_mut_ptr(),
        )
    };
    assert_eq!(rc_s0, STATUS_OK);
    assert_eq!(
        unsafe { meta_stage0.assume_init() },
        TorusPacketMeta { values: 0, rows: 0 }
    );
    assert!(pos_stage0
        .iter()
        .all(|v| v.to_bits() == pos_sentinel.to_bits()));
    assert!(off_stage0.iter().all(|&v| v == off_sentinel));

    // 4. Short-buffer sentinel controls with MaybeUninit<TorusPacketMeta>
    let mut short_pos = vec![pos_sentinel; expected_values - 1];
    let mut full_off = vec![off_sentinel; expected_offsets];
    let mut short_meta = MaybeUninit::<TorusPacketMeta>::uninit();
    let rc_short_pos = unsafe {
        narwhal_pure_core_preview_torus_v1(
            input.as_ptr(),
            input.len(),
            segments,
            2,
            short_pos.as_mut_ptr(),
            short_pos.len(),
            full_off.as_mut_ptr(),
            full_off.len(),
            short_meta.as_mut_ptr(),
        )
    };
    assert_eq!(rc_short_pos, STATUS_CAPACITY);
    assert_eq!(unsafe { short_meta.assume_init() }, q_meta);
    assert!(short_pos
        .iter()
        .all(|v| v.to_bits() == pos_sentinel.to_bits()));
    assert!(full_off.iter().all(|&v| v == off_sentinel));

    let mut full_pos = vec![pos_sentinel; expected_values];
    let mut short_off = vec![off_sentinel; expected_offsets - 1];
    let mut short_meta2 = MaybeUninit::<TorusPacketMeta>::uninit();
    let rc_short_off = unsafe {
        narwhal_pure_core_preview_torus_v1(
            input.as_ptr(),
            input.len(),
            segments,
            2,
            full_pos.as_mut_ptr(),
            full_pos.len(),
            short_off.as_mut_ptr(),
            short_off.len(),
            short_meta2.as_mut_ptr(),
        )
    };
    assert_eq!(rc_short_off, STATUS_CAPACITY);
    assert_eq!(unsafe { short_meta2.assume_init() }, q_meta);
    assert!(full_pos
        .iter()
        .all(|v| v.to_bits() == pos_sentinel.to_bits()));
    assert!(short_off.iter().all(|&v| v == off_sentinel));

    // 5. Error & overlap sentinel controls leave output buffers and metadata sentinels untouched
    let meta_sentinel = TorusPacketMeta {
        values: 0xDEAD,
        rows: 0xBEEF,
    };
    let mut err_meta = meta_sentinel;
    let rc_bad_len = unsafe {
        narwhal_pure_core_preview_torus_v1(
            std::ptr::null(),
            0,
            segments,
            2,
            full_pos.as_mut_ptr(),
            full_pos.len(),
            full_off.as_mut_ptr(),
            full_off.len(),
            &mut err_meta,
        )
    };
    assert_eq!(rc_bad_len, STATUS_INVALID_INPUT);
    assert_eq!(err_meta, meta_sentinel);
    assert!(full_pos
        .iter()
        .all(|v| v.to_bits() == pos_sentinel.to_bits()));
    assert!(full_off.iter().all(|&v| v == off_sentinel));

    // Overlapping positions and row_offsets buffers refused with -1, sentinels untouched
    let mut shared_out = vec![off_sentinel; expected_values + expected_offsets];
    let rc_out_overlap = unsafe {
        narwhal_pure_core_preview_torus_v1(
            input.as_ptr(),
            input.len(),
            segments,
            2,
            shared_out.as_mut_ptr().cast::<f64>(),
            expected_values,
            shared_out.as_mut_ptr(),
            expected_offsets,
            &mut err_meta,
        )
    };
    assert_eq!(rc_out_overlap, STATUS_POINTER_ERROR);
    assert_eq!(err_meta, meta_sentinel);
    assert!(shared_out.iter().all(|&v| v == off_sentinel));
}
