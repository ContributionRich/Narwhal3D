//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Contract and session tests for native `CrvDeviation`: curve selection flow,
//! `SubCrv` option and persistence, cancel-at-every-prompt safety, exact NURBS
//! deviation reporting with markers until Enter, and `MaybeUninit` C ABI checks.

use narwhal_command_core::crv_deviation::{
    CRV_DEV_HAS_RESULT, CRV_DEV_SUBCRV_ACTIVE, CRV_DEV_SUBCRV_FIRST, CRV_DEV_SUBCRV_SECOND,
    ROLE_CURVES, ROLE_FIRST, ROLE_SECOND, ROLE_SHOWING, ROLE_SUBCRV, SHOWING_PROMPT,
};
use narwhal_command_core::curve_input::{CurveData, CURVE_CLOSED, CURVE_NOT_A_CURVE};
use narwhal_command_core::engine::{CommandId, Error, Input, Reply, Session, Transition};
use narwhal_command_core::protocol::{CPlane, Context};
use narwhal_command_core::{
    nc_session_create, nc_session_crv_deviation_state, nc_session_destroy, nc_session_feed,
    nc_session_feed_curve, CrvDeviationIntervalRecord, CrvDeviationStateRecord, CurveInputRecord,
    InputRecord, ReplyRecord, SessionConfig, ABI_VERSION, CAPACITY, INPUT_ENTER, INPUT_NURBS_CURVE,
    INPUT_TEXT, MALFORMED, OK,
};
use narwhal_detmath::DetMath;
use std::f64::consts::{FRAC_1_SQRT_2, PI};
use std::mem::{size_of, MaybeUninit};
use std::ptr;

struct Drive {
    session: Session,
    request: u64,
    selection: Vec<String>,
}

impl Drive {
    fn with(selection: &[&str]) -> (Self, Reply) {
        let selection: Vec<String> = selection.iter().map(|s| s.to_string()).collect();
        let ctx = Context {
            cplane: CPlane::WORLD_TOP,
            model_unit: "Millimeters",
            selection: &selection,
        };
        let (session, reply) = Session::new(CommandId::CrvDeviation, 0, &ctx);
        (
            Self {
                session,
                request: 0,
                selection,
            },
            reply,
        )
    }

    fn line(&mut self, line: &str) -> Reply {
        self.try_input(Input::Text(line)).unwrap()
    }

    fn enter(&mut self) -> Reply {
        self.try_input(Input::Enter).unwrap()
    }

    fn cancel(&mut self) -> Reply {
        self.try_input(Input::Cancel).unwrap()
    }

    fn try_input(&mut self, input: Input) -> Result<Reply, Error> {
        self.request += 1;
        let ctx = Context {
            cplane: CPlane::WORLD_TOP,
            model_unit: "Millimeters",
            selection: &self.selection,
        };
        let (next, reply) = self.session.feed(self.request, 0, input, &ctx)?;
        self.session = next;
        Ok(reply)
    }

    fn curve(&mut self, curve: CurveData) -> Result<Reply, Error> {
        self.request += 1;
        let (next, reply) = self.session.feed_curve(self.request, 0, curve)?;
        self.session = next;
        Ok(reply)
    }
}

fn line_curve(name: &str, a: [f64; 3], b: [f64; 3]) -> CurveData {
    let cvs = [a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0];
    CurveData::new(name, 0, 1, 0, &[0.0, 1.0], &cvs).unwrap()
}

fn rational_circle(name: &str, r: f64) -> CurveData {
    let h = 0.5 * PI;
    let knots = [0.0, 0.0, h, h, PI, PI, 3.0 * h, 3.0 * h, 2.0 * PI, 2.0 * PI];
    let w = FRAC_1_SQRT_2;
    let pts = [
        (1.0, 0.0, 1.0),
        (1.0, 1.0, w),
        (0.0, 1.0, 1.0),
        (-1.0, 1.0, w),
        (-1.0, 0.0, 1.0),
        (-1.0, -1.0, w),
        (0.0, -1.0, 1.0),
        (1.0, -1.0, w),
        (1.0, 0.0, 1.0),
    ];
    let cvs: Vec<f64> = pts
        .iter()
        .flat_map(|&(x, y, wt)| [r * x * wt, r * y * wt, 0.0, wt])
        .collect();
    CurveData::new(name, CURVE_CLOSED, 2, 1, &knots, &cvs).unwrap()
}

fn quadratic_parabola(name: &str, y_shift: f64) -> CurveData {
    let knots = [0.0, 0.0, 1.0, 1.0];
    let cvs = [
        -1.0,
        1.0 + y_shift,
        0.0,
        1.0,
        0.0,
        -1.0 + y_shift,
        0.0,
        1.0,
        1.0,
        1.0 + y_shift,
        0.0,
        1.0,
    ];
    CurveData::new(name, 0, 2, 0, &knots, &cvs).unwrap()
}

#[test]
fn concentric_rational_circles_report_exact_0_5_with_markers_until_enter() {
    let (mut d, first) = Drive::with(&[]);
    assert_eq!(first.transition, Transition::Prompt);
    assert_eq!(first.prompt, "Select first curve ( SubCrv ):");
    assert!(first.effect.is_none());

    let r2 = d.line("CircleA");
    assert_eq!(r2.transition, Transition::Prompt);
    assert_eq!(r2.prompt, "Select second curve ( SubCrv ):");
    assert!(r2.effect.is_none());

    let r3 = d.line("CircleB");
    assert_eq!(r3.transition, Transition::Prompt);
    assert_eq!(d.session.crv_deviation_state().unwrap().role, ROLE_CURVES);
    assert!(r3.effect.is_none());

    let r4 = d.curve(rational_circle("CircleA", 10.0)).unwrap();
    assert_eq!(r4.transition, Transition::Prompt);
    assert!(r4.effect.is_none());

    let r5 = d.curve(rational_circle("CircleB", 10.5)).unwrap();
    assert_eq!(r5.transition, Transition::Prompt);
    assert_eq!(r5.prompt, SHOWING_PROMPT);
    assert!(r5.effect.is_none());
    assert!(
        r5.message.contains("Minimum deviation = 0.5"),
        "{}",
        r5.message
    );
    assert!(
        r5.message.contains("Maximum deviation = 0.5"),
        "{}",
        r5.message
    );

    let snap = d.session.crv_deviation_state().unwrap();
    assert_eq!(snap.role, ROLE_SHOWING);
    assert_eq!(snap.flags & CRV_DEV_HAS_RESULT, CRV_DEV_HAS_RESULT);
    assert!(
        (snap.min_distance - 0.5).abs() < 1e-12,
        "{}",
        snap.min_distance
    );
    assert!(
        (snap.max_distance - 0.5).abs() < 1e-12,
        "{}",
        snap.max_distance
    );
    assert_eq!(snap.intervals.len(), 1);
    let iv = &snap.intervals[0];
    let min_gap = ((iv.min_a[0] - iv.min_b[0]).dpowi(2)
        + (iv.min_a[1] - iv.min_b[1]).dpowi(2)
        + (iv.min_a[2] - iv.min_b[2]).dpowi(2))
    .sqrt();
    assert!((min_gap - 0.5).abs() < 1e-12, "{min_gap}");

    // Non-empty text keeps markers active; Enter closes cleanly with zero document effects.
    let keep = d.line("something");
    assert_eq!(keep.transition, Transition::Prompt);
    assert_eq!(d.session.crv_deviation_state().unwrap().role, ROLE_SHOWING);
    assert!(keep.effect.is_none());

    let done = d.enter();
    assert_eq!(done.transition, Transition::Done);
    assert!(done.effect.is_none());
    assert_eq!(done.revision, 0);
}

#[test]
fn offset_lines_report_exact_2_and_crossing_curves_report_zero() {
    let (mut d, _) = Drive::with(&["LineA", "LineB"]);
    assert_eq!(d.session.crv_deviation_state().unwrap().role, ROLE_CURVES);
    d.curve(line_curve("LineA", [0.0, 0.0, 0.0], [10.0, 0.0, 0.0]))
        .unwrap();
    let res = d
        .curve(line_curve("LineB", [0.0, 2.0, 0.0], [10.0, 2.0, 0.0]))
        .unwrap();
    assert_eq!(res.transition, Transition::Prompt);
    assert!(
        res.message.contains("Minimum deviation = 2"),
        "{}",
        res.message
    );
    assert!(
        res.message.contains("Maximum deviation = 2"),
        "{}",
        res.message
    );
    // The interval ends are reported on each curve.
    assert!(
        res.message.contains(
            "Overlap: (0,0,0) to (10,0,0) on the first curve, (0,2,0) to (10,2,0) on the second"
        ),
        "{}",
        res.message
    );
    let snap = d.session.crv_deviation_state().unwrap();
    assert_eq!(snap.intervals.len(), 1);
    assert!((snap.min_distance - 2.0).abs() < 1e-12);
    assert!((snap.max_distance - 2.0).abs() < 1e-12);
    assert!((snap.intervals[0].start_a[0] - 0.0).abs() < 1e-12);
    assert!((snap.intervals[0].end_a[0] - 10.0).abs() < 1e-12);
    assert_eq!(d.enter().transition, Transition::Done);

    // Crossing curves: line x-axis vs parabola y = x^2 - 0.25 crossing at x = +/- 0.5, min = 0.
    let (mut d2, _) = Drive::with(&["LineX", "Para"]);
    d2.curve(line_curve("LineX", [-2.0, 0.0, 0.0], [2.0, 0.0, 0.0]))
        .unwrap();
    let res2 = d2.curve(quadratic_parabola("Para", -0.25)).unwrap();
    assert_eq!(res2.transition, Transition::Prompt);
    assert!(
        res2.message.contains("Minimum deviation = 0"),
        "{}",
        res2.message
    );
    let snap2 = d2.session.crv_deviation_state().unwrap();
    assert!(snap2.min_distance < 1e-12, "{}", snap2.min_distance);
    assert!(snap2.max_distance > 0.0);

    // Tangency case: parabola y = x^2 touches x-axis at origin, min = 0.
    let (mut d3, _) = Drive::with(&["LineX", "TangentPara"]);
    d3.curve(line_curve("LineX", [-2.0, 0.0, 0.0], [2.0, 0.0, 0.0]))
        .unwrap();
    d3.curve(quadratic_parabola("TangentPara", 0.0)).unwrap();
    assert!(d3.session.crv_deviation_state().unwrap().min_distance < 1e-12);
}

#[test]
fn partial_overlap_and_non_overlapping_curves() {
    // Staggered parallel lines: [0, 8] vs [3, 12] offset by y = 1.5 -> overlap [3, 8].
    let (mut d, _) = Drive::with(&["A", "B"]);
    d.curve(line_curve("A", [0.0, 0.0, 0.0], [8.0, 0.0, 0.0]))
        .unwrap();
    let res = d
        .curve(line_curve("B", [3.0, 1.5, 0.0], [12.0, 1.5, 0.0]))
        .unwrap();
    assert_eq!(res.transition, Transition::Prompt);
    let snap = d.session.crv_deviation_state().unwrap();
    assert_eq!(snap.intervals.len(), 1);
    let iv = &snap.intervals[0];
    assert!((iv.start_a[0] - 3.0).abs() < 1e-10, "{:?}", iv.start_a);
    assert!((iv.end_a[0] - 8.0).abs() < 1e-10, "{:?}", iv.end_a);
    assert!((iv.min_distance - 1.5).abs() < 1e-12);
    assert!((iv.max_distance - 1.5).abs() < 1e-12);

    // Non-overlapping curves report message and finish immediately without markers.
    let (mut d2, _) = Drive::with(&["DisjointA", "DisjointB"]);
    d2.curve(line_curve("DisjointA", [0.0, 0.0, 0.0], [2.0, 0.0, 0.0]))
        .unwrap();
    let res2 = d2
        .curve(line_curve("DisjointB", [5.0, 1.0, 0.0], [8.0, 1.0, 0.0]))
        .unwrap();
    assert_eq!(res2.transition, Transition::Done);
    assert_eq!(res2.message, "CrvDeviation: curves do not overlap");
    assert!(res2.effect.is_none());
}

#[test]
fn subcrv_option_persists_flags_and_aborts_cleanly() {
    let (mut d, _) = Drive::with(&[]);
    let sub1 = d.line("SubCrv");
    assert_eq!(sub1.transition, Transition::Prompt);
    let s1 = d.session.crv_deviation_state().unwrap();
    assert_eq!(s1.role, ROLE_SUBCRV);
    assert_eq!(s1.flags & CRV_DEV_SUBCRV_ACTIVE, CRV_DEV_SUBCRV_ACTIVE);

    // Aborting SubCrv via Enter returns cleanly to ROLE_FIRST without marking CRV_DEV_SUBCRV_FIRST.
    let abort = d.enter();
    assert_eq!(abort.transition, Transition::Prompt);
    assert_eq!(abort.prompt, "Select first curve ( SubCrv ):");
    let s2 = d.session.crv_deviation_state().unwrap();
    assert_eq!(s2.role, ROLE_FIRST);
    assert_eq!(s2.flags & (CRV_DEV_SUBCRV_ACTIVE | CRV_DEV_SUBCRV_FIRST), 0);

    // Re-enter SubCrv for curve 1 and complete pick -> CRV_DEV_SUBCRV_FIRST persists.
    d.line("SubCrv");
    let after1 = d.line("SubCurveOne");
    assert_eq!(after1.transition, Transition::Prompt);
    assert_eq!(after1.prompt, "Select second curve ( SubCrv ):");
    let s3 = d.session.crv_deviation_state().unwrap();
    assert_eq!(s3.role, ROLE_SECOND);
    assert_eq!(s3.flags & CRV_DEV_SUBCRV_FIRST, CRV_DEV_SUBCRV_FIRST);

    // Unique prefix 's' selects SubCrv at ROLE_SECOND; aborting keeps CRV_DEV_SUBCRV_FIRST.
    let prefix_sub = d.line("s");
    assert_eq!(prefix_sub.transition, Transition::Prompt);
    assert_eq!(d.session.crv_deviation_state().unwrap().role, ROLE_SUBCRV);
    d.enter();
    let after_abort2 = d.session.crv_deviation_state().unwrap();
    assert_eq!(after_abort2.role, ROLE_SECOND);
    assert_eq!(
        after_abort2.flags & (CRV_DEV_SUBCRV_FIRST | CRV_DEV_SUBCRV_SECOND),
        CRV_DEV_SUBCRV_FIRST
    );

    // Enter SubCrv for curve 2 and complete pick -> both flags persist into ROLE_CURVES.
    d.line("SubCrv");
    let after2 = d.line("SubCurveTwo");
    assert_eq!(after2.transition, Transition::Prompt);
    let s4 = d.session.crv_deviation_state().unwrap();
    assert_eq!(s4.role, ROLE_CURVES);
    assert_eq!(
        s4.flags & (CRV_DEV_SUBCRV_FIRST | CRV_DEV_SUBCRV_SECOND),
        CRV_DEV_SUBCRV_FIRST | CRV_DEV_SUBCRV_SECOND
    );
    assert_eq!(s4.names, ["SubCurveOne", "SubCurveTwo"]);

    d.curve(line_curve("SubCurveOne", [0.0, 0.0, 0.0], [5.0, 0.0, 0.0]))
        .unwrap();
    let final_r = d
        .curve(line_curve("SubCurveTwo", [0.0, 3.0, 0.0], [5.0, 3.0, 0.0]))
        .unwrap();
    assert_eq!(final_r.transition, Transition::Prompt);
    let s5 = d.session.crv_deviation_state().unwrap();
    assert_eq!(
        s5.flags & (CRV_DEV_SUBCRV_FIRST | CRV_DEV_SUBCRV_SECOND | CRV_DEV_HAS_RESULT),
        CRV_DEV_SUBCRV_FIRST | CRV_DEV_SUBCRV_SECOND | CRV_DEV_HAS_RESULT
    );
}

#[test]
fn subcrv_named_curve_clear_selection_trimmed_span_and_revision_pin() {
    // 1. Curve literally named "SubCrv" is accepted when picking finishes ROLE_SUBCRV.
    let (mut d, _) = Drive::with(&[]);
    d.line("SubCrv");
    assert_eq!(d.session.crv_deviation_state().unwrap().role, ROLE_SUBCRV);
    let picked = d.line("SubCrv");
    assert_eq!(picked.transition, Transition::Prompt);
    assert!(picked.clear_selection);
    let s1 = d.session.crv_deviation_state().unwrap();
    assert_eq!(s1.role, ROLE_SECOND);
    assert_eq!(s1.names, ["SubCrv"]);
    assert_eq!(s1.flags & CRV_DEV_SUBCRV_FIRST, CRV_DEV_SUBCRV_FIRST);

    // 2. Viewport selection at ROLE_FIRST clears selection so second selection picks B cleanly.
    let (mut dv, _) = Drive::with(&[]);
    dv.selection = vec!["SelA".into()];
    let r_sel1 = dv.enter();
    assert!(r_sel1.clear_selection);
    dv.selection = vec!["SelB".into()];
    let r_sel2 = dv.enter();
    assert_eq!(r_sel2.transition, Transition::Prompt);
    let sv = dv.session.crv_deviation_state().unwrap();
    assert_eq!(sv.role, ROLE_CURVES);
    assert_eq!(sv.names, ["SelA", "SelB"]);

    // Cross-revision curve feed is refused cleanly with Error::Stale.
    let (next_a, _) = dv
        .session
        .feed_curve(10, 0, line_curve("SelA", [0.0, 0.0, 0.0], [2.0, 0.0, 0.0]))
        .unwrap();
    assert_eq!(
        next_a
            .feed_curve(11, 1, line_curve("SelB", [5.0, 1.0, 0.0], [10.0, 1.0, 0.0]))
            .unwrap_err(),
        Error::Stale
    );

    // Feeding trimmed span [0, 2] vs [5, 10] at matching revision reports no overlap.
    let (_, res) = next_a
        .feed_curve(12, 0, line_curve("SelB", [5.0, 1.0, 0.0], [10.0, 1.0, 0.0]))
        .unwrap();
    assert_eq!(res.transition, Transition::Done);
    assert_eq!(res.message, "CrvDeviation: curves do not overlap");
}

#[test]
fn cancel_at_every_prompt_leaves_document_unchanged() {
    // 1. Cancel at ROLE_FIRST
    let (mut d1, _) = Drive::with(&[]);
    let c1 = d1.cancel();
    assert_eq!(c1.transition, Transition::Cancelled);
    assert_eq!(c1.message, "CrvDeviation cancelled");
    assert!(c1.effect.is_none());
    assert_eq!(c1.revision, 0);

    // 2. Empty Enter at ROLE_FIRST with empty selection
    let (mut d1e, _) = Drive::with(&[]);
    let c1e = d1e.enter();
    assert_eq!(c1e.transition, Transition::Cancelled);
    assert!(c1e.effect.is_none());

    // 3. Cancel at ROLE_SUBCRV
    let (mut d_sub, _) = Drive::with(&[]);
    d_sub.line("SubCrv");
    let c_sub = d_sub.cancel();
    assert_eq!(c_sub.transition, Transition::Cancelled);
    assert_eq!(c_sub.message, "CrvDeviation cancelled");
    assert!(c_sub.effect.is_none());

    // 4. Cancel at ROLE_SECOND (also via one preselected curve)
    let (mut d2, r2) = Drive::with(&["OnlyFirst"]);
    assert_eq!(r2.prompt, "Select second curve ( SubCrv ):");
    assert_eq!(d2.session.crv_deviation_state().unwrap().role, ROLE_SECOND);
    let c2 = d2.cancel();
    assert_eq!(c2.transition, Transition::Cancelled);
    assert!(c2.effect.is_none());

    // 5. Empty Enter at ROLE_SECOND with empty selection
    let (mut d2e, _) = Drive::with(&[]);
    d2e.line("FirstOnly");
    let c2e = d2e.enter();
    assert_eq!(c2e.transition, Transition::Cancelled);
    assert!(c2e.effect.is_none());

    // 6. Cancel at ROLE_SHOWING (markers active)
    let (mut d_show, _) = Drive::with(&["A", "B"]);
    d_show
        .curve(line_curve("A", [0.0, 0.0, 0.0], [4.0, 0.0, 0.0]))
        .unwrap();
    d_show
        .curve(line_curve("B", [0.0, 1.0, 0.0], [4.0, 1.0, 0.0]))
        .unwrap();
    assert_eq!(
        d_show.session.crv_deviation_state().unwrap().role,
        ROLE_SHOWING
    );
    let c_show = d_show.cancel();
    assert_eq!(c_show.transition, Transition::Cancelled);
    assert_eq!(c_show.message, "CrvDeviation cancelled");
    assert!(c_show.effect.is_none());
    assert_eq!(c_show.revision, 0);
}

#[test]
fn refuses_non_curve_and_degenerate_inputs_cleanly() {
    let (mut d, _) = Drive::with(&["NotCurve", "Good"]);
    d.curve(CurveData::new("NotCurve", CURVE_NOT_A_CURVE, 0, 0, &[], &[]).unwrap())
        .unwrap();
    let bad = d
        .curve(line_curve("Good", [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]))
        .unwrap();
    assert_eq!(bad.transition, Transition::Cancelled);
    assert!(bad.message.contains("is not a curve"), "{}", bad.message);
    assert!(bad.effect.is_none());

    let (mut d2, _) = Drive::with(&["Zero", "Good"]);
    d2.curve(line_curve("Zero", [1.0, 2.0, 3.0], [1.0, 2.0, 3.0]))
        .unwrap();
    let bad2 = d2
        .curve(line_curve("Good", [0.0, 0.0, 0.0], [5.0, 0.0, 0.0]))
        .unwrap();
    assert_eq!(bad2.transition, Transition::Cancelled);
    assert!(bad2.effect.is_none());
}

#[test]
fn c_abi_crv_deviation_state_maybe_uninit_capacity_ok_and_overlap_checks() {
    let mut prompt = vec![0u8; 256];
    let mut message = vec![0u8; 512];
    let make_reply = |p: &mut Vec<u8>, m: &mut Vec<u8>| ReplyRecord {
        version: ABI_VERSION,
        size: size_of::<ReplyRecord>() as u32,
        request: 0,
        document_revision: 0,
        transition: 0,
        effect_kind: 0,
        flags: 0,
        reserved: 0,
        effect: 0,
        effect_revision: 0,
        point: [0.0; 3],
        prompt: p.as_mut_ptr(),
        prompt_capacity: p.len(),
        prompt_len: 0,
        message: m.as_mut_ptr(),
        message_capacity: m.len(),
        message_len: 0,
    };

    let cfg = SessionConfig {
        version: ABI_VERSION,
        size: size_of::<SessionConfig>() as u32,
        command: CommandId::CrvDeviation as u32,
        reserved: 0,
        document_revision: 7,
        context: ptr::null(),
    };
    let mut r = make_reply(&mut prompt, &mut message);
    let created = unsafe { nc_session_create(&cfg, &mut r) };
    assert_eq!(created.status, OK);
    let s = created.session;

    let name_a = b"CircleA";
    let in_a = InputRecord {
        version: ABI_VERSION,
        size: size_of::<InputRecord>() as u32,
        request: 1,
        document_revision: 7,
        kind: INPUT_TEXT,
        reserved: 0,
        point: [0.0; 3],
        text: name_a.as_ptr(),
        text_len: name_a.len(),
        context: ptr::null(),
    };
    assert_eq!(unsafe { nc_session_feed(s, &in_a, &mut r) }, OK);

    let name_b = b"CircleB";
    let in_b = InputRecord {
        request: 2,
        text: name_b.as_ptr(),
        text_len: name_b.len(),
        ..in_a
    };
    assert_eq!(unsafe { nc_session_feed(s, &in_b, &mut r) }, OK);

    let ca = rational_circle("CircleA", 10.0);
    let cb = rational_circle("CircleB", 10.5);
    for (req_id, (name, c)) in (3u64..).zip([(name_a.as_slice(), &ca), (name_b.as_slice(), &cb)]) {
        let cin = CurveInputRecord {
            version: ABI_VERSION,
            size: size_of::<CurveInputRecord>() as u32,
            request: req_id,
            document_revision: 7,
            kind: INPUT_NURBS_CURVE,
            flags: CURVE_CLOSED,
            degree: c.degree as u32,
            rational: u32::from(c.rational),
            name: name.as_ptr(),
            name_len: name.len(),
            knots: c.knots.as_ptr(),
            knot_count: c.knots.len(),
            cvs: c.cvs.as_ptr(),
            cv_count: c.cvs.len() / 4,
            context: ptr::null(),
        };
        assert_eq!(unsafe { nc_session_feed_curve(s, &cin, &mut r) }, OK);
    }

    // 1. Capacity query with uninitialized output fields in MaybeUninit.
    let mut uninit_state = MaybeUninit::<CrvDeviationStateRecord>::uninit();
    let ptr_s = uninit_state.as_mut_ptr();
    unsafe {
        ptr::write(ptr::addr_of_mut!((*ptr_s).version), ABI_VERSION);
        ptr::write(
            ptr::addr_of_mut!((*ptr_s).size),
            size_of::<CrvDeviationStateRecord>() as u32,
        );
        ptr::write(ptr::addr_of_mut!((*ptr_s).reserved), 0);
        ptr::write(ptr::addr_of_mut!((*ptr_s).names), ptr::null_mut());
        ptr::write(ptr::addr_of_mut!((*ptr_s).names_capacity), 0);
        ptr::write(ptr::addr_of_mut!((*ptr_s).intervals), ptr::null_mut());
        ptr::write(ptr::addr_of_mut!((*ptr_s).intervals_capacity), 0);
    }
    assert_eq!(
        unsafe { nc_session_crv_deviation_state(s, ptr_s) },
        CAPACITY
    );
    let names_len = unsafe { ptr::read(ptr::addr_of!((*ptr_s).names_len)) };
    let iv_count = unsafe { ptr::read(ptr::addr_of!((*ptr_s).interval_count)) } as usize;
    assert_eq!(names_len, b"CircleA\0CircleB".len());
    assert_eq!(iv_count, 1);

    // 2. OK read into uninitialized MaybeUninit buffers.
    let mut names_buf = vec![MaybeUninit::<u8>::uninit(); names_len];
    let mut iv_buf = vec![MaybeUninit::<CrvDeviationIntervalRecord>::uninit(); iv_count];
    unsafe {
        ptr::write(
            ptr::addr_of_mut!((*ptr_s).names),
            names_buf.as_mut_ptr().cast(),
        );
        ptr::write(ptr::addr_of_mut!((*ptr_s).names_capacity), names_buf.len());
        ptr::write(
            ptr::addr_of_mut!((*ptr_s).intervals),
            iv_buf.as_mut_ptr().cast(),
        );
        ptr::write(ptr::addr_of_mut!((*ptr_s).intervals_capacity), iv_buf.len());
    }
    assert_eq!(unsafe { nc_session_crv_deviation_state(s, ptr_s) }, OK);
    let state = unsafe { uninit_state.assume_init() };
    assert_eq!(state.role, ROLE_SHOWING);
    assert_eq!(state.flags & CRV_DEV_HAS_RESULT, CRV_DEV_HAS_RESULT);
    assert!((state.min_distance - 0.5).abs() < 1e-12);
    assert!((state.max_distance - 0.5).abs() < 1e-12);
    let got_names: Vec<u8> = names_buf
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    assert_eq!(got_names, b"CircleA\0CircleB");
    let iv = unsafe { iv_buf[0].assume_init() };
    assert!((iv.min_distance - 0.5).abs() < 1e-12);
    assert!((iv.max_distance - 0.5).abs() < 1e-12);

    // 3. Reject null, reserved != 0, excess capacity, and overlapping pointers cleanly.
    assert_eq!(
        unsafe { nc_session_crv_deviation_state(s, ptr::null_mut()) },
        MALFORMED
    );
    let mut bad = state;
    bad.reserved = 1;
    assert_eq!(
        unsafe { nc_session_crv_deviation_state(s, &mut bad) },
        MALFORMED
    );
    bad.reserved = 0;
    bad.intervals_capacity = 65_537;
    assert_eq!(
        unsafe { nc_session_crv_deviation_state(s, &mut bad) },
        MALFORMED
    );
    #[repr(C, align(16))]
    struct Aligned([u8; 512]);
    let mut overlap_buf = Aligned([0u8; 512]);
    let overlap_state_ptr = overlap_buf.0.as_mut_ptr().cast::<CrvDeviationStateRecord>();
    unsafe {
        ptr::write(overlap_state_ptr, state);
        (*overlap_state_ptr).names = overlap_buf.0.as_mut_ptr();
        (*overlap_state_ptr).names_capacity = 64;
    }
    assert_eq!(
        unsafe { nc_session_crv_deviation_state(s, overlap_state_ptr) },
        MALFORMED
    );

    // Enter dismisses markers cleanly.
    let enter = InputRecord {
        request: 5,
        kind: INPUT_ENTER,
        text: ptr::null(),
        text_len: 0,
        ..in_a
    };
    assert_eq!(unsafe { nc_session_feed(s, &enter, &mut r) }, OK);
    assert_eq!(nc_session_destroy(s), OK);
}
