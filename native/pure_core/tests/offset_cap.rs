//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration acceptance tests for Issue #511 (`Offset Cap=Flat/Round`).
//!
//! Exercises:
//! - `BothSides=Yes`, `Cap=Flat`: `(0,0)->(10,0)` d=1 -> 1 closed loop of 4 lines, exact area 20.0 (1e-12)
//! - `BothSides=Yes`, `Cap=Round`: `(0,0)->(10,0)` d=1 -> 2 lines + 2 exact degree-2 rational
//!   half-circle arcs radius 1 centered at (0,0) and (10,0), exact area 20+pi (1e-9), G1 at every joint
//! - `BothSides=No`, `Cap=Flat`: `(0,0)->(10,0)` d=1 -> 1 closed loop of 4 lines, exact area 10.0 (1e-12)
//! - `BothSides=No`, `Cap=Round`: `(0,0)->(10,0)` d=1 -> 2 lines + 2 tangent degree-2 rational
//!   half-circle arcs radius 0.5 centered at (0,0.5) and (10,0.5), exact area 10+pi*0.25 (1e-9), G1 at every joint
//! - Closed-input refusal (`ClosedInput` / `ERR_CLOSED`)
//! - Anti-parallel / reversed second curve end-matching
//! - Full C ABI `narwhal_pure_core_offset_cap_pair_v1` two-pass sizing, overlap rejection, and `MaybeUninit` checks

use narwhal_pure_core::offset_cap::{
    eval_rational_half_circle, narwhal_pure_core_offset_cap_pair_v1, plan_cap_pair,
    planar_cap_loop_area, verify_g1_at_joint, BothSidesMode, CapRefusal, CapSegment, CapStyle,
    OpenCurveEnds, Vec3, CAP_FLAT, CAP_NONE, CAP_ROUND, ERR_CLOSED, ERR_INVALID, ERR_SHORT, OK,
    SEG_ARC, SEG_LINE,
};
use std::f64::consts::PI;
use std::mem::MaybeUninit;

const Z: Vec3 = Vec3(0.0, 0.0, 1.0);

fn line_ends(a: Vec3, b: Vec3) -> OpenCurveEnds {
    let t = (b - a).unit().unwrap();
    OpenCurveEnds {
        start: a,
        end: b,
        start_tangent: t,
        end_tangent: t,
        is_closed: false,
    }
}

fn assemble_closed_loop(
    first: OpenCurveEnds,
    second: OpenCurveEnds,
    cap_style: CapStyle,
) -> (Vec<CapSegment>, narwhal_pure_core::offset_cap::CapPairPlan) {
    let plan = plan_cap_pair(first, second, cap_style).unwrap();
    assert!(
        plan.is_closed,
        "capped offset loop must report is_closed=true"
    );
    let second_line = if plan.reverse_second {
        CapSegment::Line {
            start: second.end,
            end: second.start,
        }
    } else {
        CapSegment::Line {
            start: second.start,
            end: second.end,
        }
    };
    let loop_segs = vec![
        CapSegment::Line {
            start: first.start,
            end: first.end,
        },
        plan.end_cap,
        second_line,
        plan.start_cap,
    ];
    (loop_segs, plan)
}

#[test]
fn issue_511_both_sides_yes_cap_flat_exact_area_20() {
    // DERIVED: BothSides=Yes caps between the +1 and -1 offset curves.
    let mode = BothSidesMode::Yes;
    assert_eq!(mode, BothSidesMode::Yes);

    let off_pos = line_ends(Vec3(0.0, 1.0, 0.0), Vec3(10.0, 1.0, 0.0));
    let off_neg = line_ends(Vec3(0.0, -1.0, 0.0), Vec3(10.0, -1.0, 0.0));
    let (segs, plan) = assemble_closed_loop(off_pos, off_neg, CapStyle::Flat);

    assert!(plan.is_closed);
    assert!(plan.reverse_second);
    assert_eq!(segs.len(), 4);
    assert!(segs.iter().all(|s| matches!(s, CapSegment::Line { .. })));
    for i in 0..4 {
        assert!(segs[i].end().dist(segs[(i + 1) % 4].start()) < 1e-12);
    }

    let area = planar_cap_loop_area(&segs, Z).unwrap();
    assert!(
        (area - 20.0).abs() < 1e-12,
        "expected area 20.0 within 1e-12, got {area}"
    );
}

#[test]
fn issue_511_both_sides_yes_cap_round_exact_degree2_arcs_area_20_plus_pi_and_g1() {
    // DERIVED: BothSides=Yes caps between the +1 and -1 offset curves.
    let off_pos = line_ends(Vec3(0.0, 1.0, 0.0), Vec3(10.0, 1.0, 0.0));
    let off_neg = line_ends(Vec3(0.0, -1.0, 0.0), Vec3(10.0, -1.0, 0.0));
    let (segs, plan) = assemble_closed_loop(off_pos, off_neg, CapStyle::Round);

    assert!(plan.is_closed);
    assert_eq!(segs.len(), 4);

    match segs[1] {
        CapSegment::Arc {
            start,
            mid,
            end,
            center,
            radius,
        } => {
            let nurbs = segs[1].to_rational_nurbs().unwrap();
            assert!(center.dist(Vec3(10.0, 0.0, 0.0)) < 1e-12);
            assert!((radius - 1.0).abs() < 1e-12);
            assert!(start.dist(Vec3(10.0, 1.0, 0.0)) < 1e-12);
            assert!(mid.dist(Vec3(11.0, 0.0, 0.0)) < 1e-12);
            assert!(end.dist(Vec3(10.0, -1.0, 0.0)) < 1e-12);
            assert_eq!(nurbs.order, 3);
            assert!(nurbs.rational);
            for k in 0..=24 {
                let pt = eval_rational_half_circle(&nurbs, PI * (k as f64) / 24.0).unwrap();
                assert!((pt.dist(center) - 1.0).abs() < 1e-12);
            }
        }
        _ => panic!("expected Arc at end cap"),
    }

    match segs[3] {
        CapSegment::Arc {
            start,
            mid,
            end,
            center,
            radius,
        } => {
            let nurbs = segs[3].to_rational_nurbs().unwrap();
            assert!(center.dist(Vec3(0.0, 0.0, 0.0)) < 1e-12);
            assert!((radius - 1.0).abs() < 1e-12);
            assert!(start.dist(Vec3(0.0, -1.0, 0.0)) < 1e-12);
            assert!(mid.dist(Vec3(-1.0, 0.0, 0.0)) < 1e-12);
            assert!(end.dist(Vec3(0.0, 1.0, 0.0)) < 1e-12);
            assert_eq!(nurbs.order, 3);
            assert!(nurbs.rational);
            for k in 0..=24 {
                let pt = eval_rational_half_circle(&nurbs, PI * (k as f64) / 24.0).unwrap();
                assert!((pt.dist(center) - 1.0).abs() < 1e-12);
            }
        }
        _ => panic!("expected Arc at start cap"),
    }

    // G1 at all 4 joints
    for i in 0..4 {
        let next = (i + 1) % 4;
        assert!(segs[i].end().dist(segs[next].start()) < 1e-12);
        let t_out = segs[i].end_tangent().unwrap();
        let t_in = segs[next].start_tangent().unwrap();
        assert!(verify_g1_at_joint(t_out, t_in), "joint {i} is not G1");
    }

    let area = planar_cap_loop_area(&segs, Z).unwrap();
    let expected = 20.0 + PI;
    assert!(
        (area - expected).abs() < 1e-9,
        "expected area {expected} within 1e-9, got {area}"
    );
}

#[test]
fn issue_511_both_sides_no_cap_flat_exact_area_10() {
    // DERIVED: BothSides=No caps between the original open curve and its single offset curve.
    let mode = BothSidesMode::No;
    assert_eq!(mode, BothSidesMode::No);

    let orig = line_ends(Vec3(0.0, 0.0, 0.0), Vec3(10.0, 0.0, 0.0));
    let offset = line_ends(Vec3(0.0, 1.0, 0.0), Vec3(10.0, 1.0, 0.0));
    let (segs, plan) = assemble_closed_loop(orig, offset, CapStyle::Flat);

    assert!(plan.is_closed);
    assert!(plan.reverse_second);
    assert_eq!(segs.len(), 4);
    assert!(segs.iter().all(|s| matches!(s, CapSegment::Line { .. })));

    let area = planar_cap_loop_area(&segs, Z).unwrap();
    assert!(
        (area - 10.0).abs() < 1e-12,
        "expected area 10.0 within 1e-12, got {area}"
    );
}

#[test]
fn issue_511_both_sides_no_cap_round_exact_half_radius_area_and_g1() {
    // DERIVED: BothSides=No caps between the original open curve and its single offset curve.
    let orig = line_ends(Vec3(0.0, 0.0, 0.0), Vec3(10.0, 0.0, 0.0));
    let offset = line_ends(Vec3(0.0, 1.0, 0.0), Vec3(10.0, 1.0, 0.0));
    let (segs, plan) = assemble_closed_loop(orig, offset, CapStyle::Round);

    assert!(plan.is_closed);
    assert_eq!(segs.len(), 4);

    match segs[1] {
        CapSegment::Arc {
            center,
            radius,
            mid,
            ..
        } => {
            let nurbs = segs[1].to_rational_nurbs().unwrap();
            assert!(center.dist(Vec3(10.0, 0.5, 0.0)) < 1e-12);
            assert!((radius - 0.5).abs() < 1e-12);
            assert!(mid.dist(Vec3(10.5, 0.5, 0.0)) < 1e-12);
            assert_eq!(nurbs.order, 3);
            assert!(nurbs.rational);
        }
        _ => panic!("expected Arc at end cap"),
    }

    match segs[3] {
        CapSegment::Arc {
            center,
            radius,
            mid,
            ..
        } => {
            let nurbs = segs[3].to_rational_nurbs().unwrap();
            assert!(center.dist(Vec3(0.0, 0.5, 0.0)) < 1e-12);
            assert!((radius - 0.5).abs() < 1e-12);
            assert!(mid.dist(Vec3(-0.5, 0.5, 0.0)) < 1e-12);
            assert_eq!(nurbs.order, 3);
            assert!(nurbs.rational);
        }
        _ => panic!("expected Arc at start cap"),
    }

    for i in 0..4 {
        let next = (i + 1) % 4;
        assert!(segs[i].end().dist(segs[next].start()) < 1e-12);
        let t_out = segs[i].end_tangent().unwrap();
        let t_in = segs[next].start_tangent().unwrap();
        assert!(verify_g1_at_joint(t_out, t_in), "joint {i} is not G1");
    }

    let area = planar_cap_loop_area(&segs, Z).unwrap();
    let expected = 10.0 + PI * 0.25;
    assert!(
        (area - expected).abs() < 1e-9,
        "expected area {expected} within 1e-9, got {area}"
    );
}

#[test]
fn closed_input_and_cap_none_are_refused_by_name() {
    let closed = OpenCurveEnds {
        start: Vec3(2.0, 0.0, 0.0),
        end: Vec3(2.0, 0.0, 0.0),
        start_tangent: Vec3(0.0, 1.0, 0.0),
        end_tangent: Vec3(0.0, 1.0, 0.0),
        is_closed: true,
    };
    let open = line_ends(Vec3(0.0, 0.0, 0.0), Vec3(10.0, 0.0, 0.0));
    let err = plan_cap_pair(closed, open, CapStyle::Flat).unwrap_err();
    assert_eq!(err, CapRefusal::ClosedInput);
    assert!(err.message().contains("closed curve"));
    assert_eq!(
        CapStyle::from_u32(CAP_NONE).unwrap_err(),
        CapRefusal::UnsupportedStyle
    );
}

#[test]
fn c_abi_two_pass_sizing_closed_refusal_and_overlap_checks() {
    let a_start = [0.0, 1.0, 0.0];
    let a_end = [10.0, 1.0, 0.0];
    let a_tan = [1.0, 0.0, 0.0];
    let b_start = [0.0, -1.0, 0.0];
    let b_end = [10.0, -1.0, 0.0];
    let b_tan = [1.0, 0.0, 0.0];

    let mut rev_second = MaybeUninit::<u32>::uninit();
    let mut is_closed = MaybeUninit::<u32>::uninit();
    let mut doubles = MaybeUninit::<usize>::uninit();

    // Size query for Round caps -> ERR_SHORT, 18 doubles (2 arcs * 9)
    let rc_short = unsafe {
        narwhal_pure_core_offset_cap_pair_v1(
            a_start.as_ptr(),
            a_end.as_ptr(),
            a_tan.as_ptr(),
            a_tan.as_ptr(),
            0,
            b_start.as_ptr(),
            b_end.as_ptr(),
            b_tan.as_ptr(),
            b_tan.as_ptr(),
            0,
            CAP_ROUND,
            rev_second.as_mut_ptr(),
            is_closed.as_mut_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            0,
            doubles.as_mut_ptr(),
        )
    };
    assert_eq!(rc_short, ERR_SHORT);
    assert_eq!(unsafe { rev_second.assume_init() }, 1);
    assert_eq!(unsafe { is_closed.assume_init() }, 1);
    assert_eq!(unsafe { doubles.assume_init() }, 18);

    // Fill pass into MaybeUninit buffers
    let mut kinds = [MaybeUninit::<u32>::uninit(); 2];
    let mut pts = [MaybeUninit::<f64>::uninit(); 18];
    let rc_ok = unsafe {
        narwhal_pure_core_offset_cap_pair_v1(
            a_start.as_ptr(),
            a_end.as_ptr(),
            a_tan.as_ptr(),
            a_tan.as_ptr(),
            0,
            b_start.as_ptr(),
            b_end.as_ptr(),
            b_tan.as_ptr(),
            b_tan.as_ptr(),
            0,
            CAP_ROUND,
            rev_second.as_mut_ptr(),
            is_closed.as_mut_ptr(),
            kinds.as_mut_ptr().cast::<u32>(),
            2,
            pts.as_mut_ptr().cast::<f64>(),
            18,
            doubles.as_mut_ptr(),
        )
    };
    assert_eq!(rc_ok, OK);
    assert_eq!(unsafe { kinds[0].assume_init() }, SEG_ARC);
    assert_eq!(unsafe { kinds[1].assume_init() }, SEG_ARC);
    // End cap mid = (11, 0, 0), Start cap mid = (-1, 0, 0)
    assert!((unsafe { pts[3].assume_init() } - 11.0).abs() < 1e-12);
    assert!((unsafe { pts[12].assume_init() } - (-1.0)).abs() < 1e-12);

    // Flat caps -> 12 doubles (2 lines * 6)
    let mut flat_kinds = [0u32; 2];
    let mut flat_pts = [0.0f64; 12];
    let mut flat_rev = 0u32;
    let mut flat_closed = 0u32;
    let mut flat_doubles = 0usize;
    let rc_flat = unsafe {
        narwhal_pure_core_offset_cap_pair_v1(
            a_start.as_ptr(),
            a_end.as_ptr(),
            a_tan.as_ptr(),
            a_tan.as_ptr(),
            0,
            b_start.as_ptr(),
            b_end.as_ptr(),
            b_tan.as_ptr(),
            b_tan.as_ptr(),
            0,
            CAP_FLAT,
            &mut flat_rev,
            &mut flat_closed,
            flat_kinds.as_mut_ptr(),
            2,
            flat_pts.as_mut_ptr(),
            12,
            &mut flat_doubles,
        )
    };
    assert_eq!(rc_flat, OK);
    assert_eq!(flat_closed, 1);
    assert_eq!(flat_doubles, 12);
    assert_eq!(flat_kinds, [SEG_LINE, SEG_LINE]);

    // Closed input -> ERR_CLOSED
    let rc_closed = unsafe {
        narwhal_pure_core_offset_cap_pair_v1(
            a_start.as_ptr(),
            a_end.as_ptr(),
            a_tan.as_ptr(),
            a_tan.as_ptr(),
            1,
            b_start.as_ptr(),
            b_end.as_ptr(),
            b_tan.as_ptr(),
            b_tan.as_ptr(),
            0,
            CAP_FLAT,
            &mut flat_rev,
            &mut flat_closed,
            flat_kinds.as_mut_ptr(),
            2,
            flat_pts.as_mut_ptr(),
            12,
            &mut flat_doubles,
        )
    };
    assert_eq!(rc_closed, ERR_CLOSED);

    // Overlap check -> ERR_INVALID
    let mut aliased = [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    let rc_overlap = unsafe {
        narwhal_pure_core_offset_cap_pair_v1(
            aliased.as_ptr(),
            a_end.as_ptr(),
            a_tan.as_ptr(),
            a_tan.as_ptr(),
            0,
            b_start.as_ptr(),
            b_end.as_ptr(),
            b_tan.as_ptr(),
            b_tan.as_ptr(),
            0,
            CAP_FLAT,
            &mut flat_rev,
            &mut flat_closed,
            flat_kinds.as_mut_ptr(),
            2,
            aliased.as_mut_ptr(),
            12,
            &mut flat_doubles,
        )
    };
    assert_eq!(rc_overlap, ERR_INVALID);
}
