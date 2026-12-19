//! Exact curve input (`nc_session_feed_curve`): validation by name and the session contract.
use narwhal_command_core::curve_input::{
    CurveData, CurveRefusal, CURVE_CLOSED, CURVE_NOT_A_CURVE, CURVE_NO_NURBS, MAX_CURVE_CVS,
};
use narwhal_command_core::*;
use narwhal_pure_core::detmath::DetMath;
use std::ptr;

/// A quarter circle of radius 2: degree 2, rational, three control points.
fn quarter() -> (Vec<f64>, Vec<f64>) {
    let w = std::f64::consts::FRAC_1_SQRT_2;
    (
        vec![0.0, 0.0, 1.0, 1.0],
        vec![
            2.0,
            0.0,
            0.0,
            1.0,
            2.0 * w,
            2.0 * w,
            0.0,
            w,
            0.0,
            2.0,
            0.0,
            1.0,
        ],
    )
}

#[test]
fn an_exact_rational_arc_is_accepted_and_evaluates_on_the_circle() {
    let (knots, cvs) = quarter();
    let curve = CurveData::new("Arc 1", CURVE_CLOSED, 2, 1, &knots, &cvs).unwrap();
    assert!(curve.closed() && curve.is_curve());
    let nurbs = curve.nurbs().unwrap();
    for i in 0..=16 {
        let p = nurbs.point(f64::from(i) / 16.0);
        assert!(
            (p[0].dhypot(p[1]) - 2.0).abs() < 1e-14,
            "{p:?} off the circle"
        );
    }
}

#[test]
fn every_malformed_record_is_refused_by_name() {
    let (knots, cvs) = quarter();
    let bad = |name: &str, flags, degree, rational, k: &[f64], c: &[f64]| {
        CurveData::new(name, flags, degree, rational, k, c).unwrap_err()
    };
    assert_eq!(bad("", 0, 2, 1, &knots, &cvs), CurveRefusal::EmptyName);
    assert_eq!(
        bad("a", 1024, 2, 1, &knots, &cvs),
        CurveRefusal::UnknownFlags
    );
    assert_eq!(
        bad("a", CURVE_NOT_A_CURVE, 2, 1, &knots, &cvs),
        CurveRefusal::UnexpectedData
    );
    assert_eq!(bad("a", 0, 0, 1, &knots, &cvs), CurveRefusal::Degree);
    assert_eq!(bad("a", 0, 32, 1, &knots, &cvs), CurveRefusal::Degree);
    assert_eq!(bad("a", 0, 2, 2, &knots, &cvs), CurveRefusal::RationalFlag);
    assert_eq!(
        bad("a", 0, 2, 1, &knots, &cvs[..11]),
        CurveRefusal::TooManyControlPoints
    );
    let huge = vec![1.0; (MAX_CURVE_CVS + 1) * 4];
    assert_eq!(
        bad("a", 0, 1, 0, &knots, &huge),
        CurveRefusal::TooManyControlPoints
    );
    assert_eq!(
        bad("a", 0, 3, 1, &[0.0; 5], &cvs),
        CurveRefusal::ControlPointCount
    );
    assert_eq!(
        bad("a", 0, 2, 1, &knots[..3], &cvs),
        CurveRefusal::KnotCount
    );
    assert_eq!(
        bad("a", 0, 2, 1, &[0.0, f64::NAN, 1.0, 1.0], &cvs),
        CurveRefusal::NonFiniteKnot
    );
    assert_eq!(
        bad("a", 0, 2, 1, &[0.0, 1.0, 0.5, 1.0], &cvs),
        CurveRefusal::DecreasingKnots
    );
    assert_eq!(
        bad("a", 0, 2, 1, &[1.0; 4], &cvs),
        CurveRefusal::DegenerateDomain
    );
    let mut c = cvs.clone();
    c[1] = f64::INFINITY;
    assert_eq!(
        bad("a", 0, 2, 1, &knots, &c),
        CurveRefusal::NonFiniteControlPoint
    );
    c = cvs.clone();
    c[7] = 0.0;
    assert_eq!(
        bad("a", 0, 2, 1, &knots, &c),
        CurveRefusal::NonPositiveWeight
    );
    assert_eq!(
        bad("a", 0, 2, 0, &knots, &cvs),
        CurveRefusal::WeightedNonRational
    );
    for r in [CurveRefusal::EmptyName, CurveRefusal::WeightedNonRational] {
        assert!(!r.message().is_empty());
    }
}

#[test]
fn a_non_curve_carries_no_geometry() {
    for flags in [CURVE_NOT_A_CURVE, CURVE_NO_NURBS] {
        let curve = CurveData::new("Box 1", flags, 0, 0, &[], &[]).unwrap();
        assert!(curve.nurbs().is_none());
        assert_eq!(curve.is_curve(), flags == CURVE_NO_NURBS);
    }
}

fn reply(prompt: &mut [u8], message: &mut [u8]) -> ReplyRecord {
    ReplyRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<ReplyRecord>() as u32,
        request: 0,
        document_revision: 0,
        transition: 0,
        effect_kind: 0,
        flags: 0,
        reserved: 0,
        effect: 0,
        effect_revision: 0,
        point: [0.0; 3],
        prompt: prompt.as_mut_ptr(),
        prompt_capacity: prompt.len(),
        prompt_len: 0,
        message: message.as_mut_ptr(),
        message_capacity: message.len(),
        message_len: 0,
    }
}

#[test]
fn the_c_abi_refuses_by_name_and_a_session_that_wants_no_curves_is_unsupported() {
    let (mut prompt, mut message) = ([0u8; 256], [0u8; 256]);
    let config = SessionConfig {
        version: ABI_VERSION,
        size: std::mem::size_of::<SessionConfig>() as u32,
        command: 1,
        reserved: 0,
        document_revision: 1,
        context: ptr::null(),
    };
    let mut out = reply(&mut prompt, &mut message);
    let created = unsafe { nc_session_create(&config, &mut out) };
    assert_eq!(created.status, OK);
    let (knots, cvs) = quarter();
    let name = "Arc 1";
    let mut input = CurveInputRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<CurveInputRecord>() as u32,
        request: 1,
        document_revision: 1,
        kind: INPUT_NURBS_CURVE,
        flags: 0,
        degree: 2,
        rational: 0,
        name: name.as_ptr(),
        name_len: name.len(),
        knots: knots.as_ptr(),
        knot_count: knots.len(),
        cvs: cvs.as_ptr(),
        cv_count: 3,
        context: ptr::null(),
    };
    let mut out = reply(&mut prompt, &mut message);
    assert_eq!(
        unsafe { nc_session_feed_curve(created.session, &input, &mut out) },
        MALFORMED
    );
    let why = "curve Arc 1: non-rational curve with a weight other than 1";
    assert_eq!(&message[..out.message_len], why.as_bytes());
    input.rational = 1;
    let mut out = reply(&mut prompt, &mut message);
    assert_eq!(
        unsafe { nc_session_feed_curve(created.session, &input, &mut out) },
        UNSUPPORTED
    );
    input.cvs = ptr::null();
    assert_eq!(
        unsafe { nc_session_feed_curve(created.session, &input, &mut out) },
        MALFORMED
    );
    nc_session_destroy(created.session);
}
