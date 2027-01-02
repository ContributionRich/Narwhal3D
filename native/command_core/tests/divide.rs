//! Independent traces for the native `Divide`: steps, options and refusals as the retired
//! `DivideCmd`, and every station solved on the exact fed curve. Expected positions are
//! closed forms (a circle's angles, a line's arc lengths, a semicircle's chords), never the
//! code under test.
use narwhal_command_core::curve_input::{
    CurveData, CURVE_CLOSED, CURVE_NOT_A_CURVE, CURVE_PICKED_NEAR_END,
};
use narwhal_command_core::divide::{
    applied_message, DivideRequest, DIVIDE_CHORD, DIVIDE_HAS_VALUE, DIVIDE_LENGTH, DIVIDE_SPLIT,
    DIVIDE_SUBCRV, ROLE_CURVES, ROLE_SUBCRV, ROLE_VALUE, SPLIT_WITH_SUBCRV,
};
use narwhal_command_core::engine::{
    CommandId, EffectKind, Error, Input, Outcome, Payload, Reply, Session, Transition,
};
use narwhal_command_core::protocol::{CPlane, Context};
use narwhal_command_core::{
    nc_session_create, nc_session_destroy, nc_session_divide_state, DivideStateRecord, ReplyRecord,
    SessionConfig, ABI_VERSION, OK,
};
use narwhal_pure_core::detmath::DetMath;
use std::f64::consts::{FRAC_1_SQRT_2, PI};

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
        let (session, reply) = Session::new(CommandId::Divide, 0, &ctx);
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

    fn run(&mut self, lines: &[&str], curves: Vec<CurveData>) -> Reply {
        let mut last = None;
        for line in lines {
            last = Some(self.line(line));
        }
        for c in curves {
            last = Some(self.curve(c).unwrap());
        }
        last.unwrap()
    }
}

fn line_curve(name: &str, a: [f64; 3], b: [f64; 3]) -> CurveData {
    let cvs = [a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0];
    CurveData::new(name, 0, 1, 0, &[0.0, 1.0], &cvs).unwrap()
}

/// The 9-point rational circle of radius `r` about the origin, domain [0, 2*pi].
fn circle(name: &str, r: f64) -> CurveData {
    let h = 0.5 * PI;
    let knots = [0.0, 0.0, h, h, PI, PI, 3.0 * h, 3.0 * h, 2.0 * PI, 2.0 * PI];
    let w = FRAC_1_SQRT_2;
    let p = [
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
    let cvs: Vec<f64> = p
        .iter()
        .flat_map(|&(x, y, wt)| [r * x * wt, r * y * wt, 0.0, wt])
        .collect();
    CurveData::new(name, CURVE_CLOSED, 2, 1, &knots, &cvs).unwrap()
}

/// The upper half of `circle`, domain [0, pi].
fn semicircle(name: &str, r: f64) -> CurveData {
    let full = circle(name, r);
    let h = 0.5 * PI;
    CurveData::new(name, 0, 2, 1, &[0.0, 0.0, h, h, PI, PI], &full.cvs[..20]).unwrap()
}

fn request(reply: &Reply) -> DivideRequest {
    assert_eq!(reply.transition, Transition::Effect, "{}", reply.message);
    let effect = reply.effect.as_ref().unwrap();
    assert_eq!(effect.kind(), EffectKind::CreateDivide);
    let Payload::CreateDivide(r) = &effect.payload else {
        panic!("unexpected payload {:?}", effect.payload);
    };
    r.clone()
}

fn angle(p: [f64; 3]) -> f64 {
    p[1].datan2(p[0]).rem_euclid(2.0 * PI)
}

#[test]
fn count_places_points_at_exact_equal_arc_length_on_a_rational_circle() {
    let (mut d, first) = Drive::with(&["C"]);
    assert!(
        first.prompt.starts_with("Number of segments"),
        "{}",
        first.prompt
    );
    let r = d.run(&["7"], vec![circle("C", 10.0)]);
    let req = request(&r);
    assert_eq!(req.names, ["C"]);
    let pts = &req.plans[0].items;
    assert_eq!(pts.len(), 8);
    for (k, p) in pts[..7].iter().enumerate() {
        assert!((p[0].dhypot(p[1]) - 10.0).abs() < 1e-12, "{k}: {p:?}");
        // Equal arc length on a circle is equal angle; a parameter-uniform answer is not.
        let want = 2.0 * PI * k as f64 / 7.0;
        assert!(
            (angle(*p) - want).abs() < 1e-11,
            "{k}: {} vs {want}",
            angle(*p)
        );
    }
    let rows = req.rows();
    assert_eq!(rows[0], [1.0, 0.0, 0.0]);
    assert_eq!(rows[1], [8.0, 0.0, 0.0]);
    let effect = r.effect.unwrap();
    let (_, done) = d
        .session
        .resolve(
            r.request,
            effect.id,
            Outcome::Applied {
                revision: 1,
                text: "0",
            },
        )
        .unwrap();
    assert_eq!(done.message, "Placed 8 point(s) on 1 curve(s)");
}

#[test]
fn length_mode_relabels_and_splits_with_the_remainder_deleted() {
    let (mut d, _) = Drive::with(&["L"]);
    let r = d.line("Length");
    assert_eq!(
        r.message,
        "Divide: mode is now Length -- type a value at the next prompt."
    );
    assert!(r.prompt.starts_with("Length"), "{}", r.prompt);
    d.line("Split=Yes");
    d.line("DeleteRemainder=Yes");
    let r = d.line("3");
    assert_eq!(r.transition, Transition::Prompt);
    let state = d.session.divide_state().unwrap();
    assert_eq!(state.role, ROLE_CURVES);
    assert_eq!(
        state.flags & (DIVIDE_LENGTH | DIVIDE_SPLIT | DIVIDE_HAS_VALUE),
        133
    );
    // A 10-unit line in 3s: cuts at 3, 6, 9 and a 1-unit remainder, which is dropped.
    let r = d.curve(line_curve("L", [0.0; 3], [6.0, 8.0, 0.0])).unwrap();
    let req = request(&r);
    let cuts: Vec<f64> = req.plans[0].items.iter().map(|c| c[0]).collect();
    for (got, want) in cuts.iter().zip([0.3, 0.6, 0.9]) {
        assert!((got - want).abs() < 1e-14, "{cuts:?}");
    }
    assert_eq!(cuts.len(), 3);
    assert!(req.plans[0].delete_last && req.split);
    let effect = r.effect.unwrap();
    let (_, done) = d
        .session
        .resolve(
            r.request,
            effect.id,
            Outcome::Applied {
                revision: 1,
                text: "3",
            },
        )
        .unwrap();
    assert_eq!(
        done.message,
        "Split 1 curve(s) into 3 piece(s); deleted the shorter remainder piece of 1 curve(s)"
    );
}

/// Reference help (Divide): "Click the curve to start measuring from the other end". A
/// line 0..10 picked near x=10, Length 4: points at 10, 6, 2 (not 0, 4, 8); split with
/// DeleteRemainder drops the FIRST piece (0..2), the remainder on that side.
#[test]
fn length_and_chord_measure_from_the_picked_end() {
    let picked = |name: &str| {
        let cvs = [0.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0];
        CurveData::new(name, CURVE_PICKED_NEAR_END, 1, 0, &[0.0, 1.0], &cvs).unwrap()
    };
    let (mut d, _) = Drive::with(&["L"]);
    d.line("Length");
    let req = request(&d.run(&["4"], vec![picked("L")]));
    let xs: Vec<f64> = req.plans[0].items.iter().map(|p| p[0]).collect();
    assert_eq!(xs.len(), 3, "{xs:?}");
    for (got, want) in xs.iter().zip([2.0, 6.0, 10.0]) {
        assert!((got - want).abs() < 1e-12, "{xs:?}");
    }
    let (mut d, _) = Drive::with(&["L"]);
    d.line("Length");
    d.line("Split=Yes");
    d.line("DeleteRemainder=Yes");
    let req = request(&d.run(&["4"], vec![picked("L")]));
    let cuts: Vec<f64> = req.plans[0].items.iter().map(|c| c[0]).collect();
    assert_eq!(cuts.len(), 2, "{cuts:?}");
    for (got, want) in cuts.iter().zip([0.2, 0.6]) {
        assert!((got - want).abs() < 1e-14, "{cuts:?}");
    }
    assert!(req.plans[0].delete_last && req.plans[0].remainder_first);
    assert_eq!(req.rows()[1][2], 2.0);
    // EqualChordLength from the end of a semicircle: the first point is the end (-10, 0).
    let (mut d, _) = Drive::with(&["S"]);
    d.line("EqualChordLength");
    let s = semicircle("S", 10.0);
    let s = CurveData::new("S", CURVE_PICKED_NEAR_END, 2, 1, &s.knots, &s.cvs).unwrap();
    let req = request(&d.run(&["7"], vec![s]));
    let pts = &req.plans[0].items;
    let last = pts[pts.len() - 1];
    assert!(
        (last[0] + 10.0).abs() < 1e-12 && last[1].abs() < 1e-12,
        "{pts:?}"
    );
    let first = pts[0];
    assert!(
        (first[0] - 10.0).abs() > 1e-6,
        "the remainder is at the start: {pts:?}"
    );
    for w in pts.windows(2) {
        let chord = ((w[1][0] - w[0][0]).dpowi(2) + (w[1][1] - w[0][1]).dpowi(2)).sqrt();
        assert!((chord - 7.0).abs() < 1e-9, "{chord}");
    }
    // Count is the same set either way; a closed curve has no picked end.
    let (mut d, _) = Drive::with(&["L"]);
    let req = request(&d.run(&["2"], vec![picked("L")]));
    assert_eq!(req.plans[0].items.len(), 3);
    assert!(!req.plans[0].remainder_first);
}

#[test]
fn equal_chord_on_a_semicircle_has_exact_chords() {
    let (mut d, _) = Drive::with(&["S"]);
    d.line("EqualChordLength");
    let r = d.run(&["5"], vec![semicircle("S", 10.0)]);
    let state_flags = request(&r);
    let pts = &state_flags.plans[0].items;
    assert_eq!(pts.len(), 7);
    for w in pts.windows(2) {
        let chord = ((w[1][0] - w[0][0]).dpowi(2) + (w[1][1] - w[0][1]).dpowi(2)).sqrt();
        assert!((chord - 5.0).abs() < 1e-9, "{chord}");
        assert!((w[1][0].dhypot(w[1][1]) - 10.0).abs() < 1e-12);
    }
    let _ = DIVIDE_CHORD;
}

#[test]
fn a_closed_curve_is_cut_at_its_seam_and_marks_one_end() {
    let (mut d, _) = Drive::with(&["C"]);
    d.line("Split=Yes");
    d.line("MarkEnds=Yes");
    let r = d.run(&["4"], vec![circle("C", 2.0)]);
    let req = request(&r);
    let cuts: Vec<f64> = req.plans[0].items.iter().map(|c| c[0]).collect();
    assert_eq!(cuts.len(), 4);
    assert_eq!(cuts[0], 0.0);
    assert_eq!(req.plans[0].marks, vec![[2.0, 0.0, 0.0]]);
    // Points mode: the ends already carry division points, so MarkEnds adds nothing.
    let (mut d, _) = Drive::with(&["L"]);
    d.line("MarkEnds=Yes");
    let r = d.run(&["4"], vec![line_curve("L", [0.0; 3], [4.0, 0.0, 0.0])]);
    let req = request(&r);
    assert!(req.plans[0].marks.is_empty());
    assert_eq!(req.plans[0].items[2], [2.0, 0.0, 0.0]);
    // Split on an open line marks both ends.
    let (mut d, _) = Drive::with(&["L"]);
    d.line("Split=Yes");
    d.line("MarkEnds=Yes");
    d.line("GroupOutput=Yes");
    let r = d.run(&["2"], vec![line_curve("L", [0.0; 3], [4.0, 0.0, 0.0])]);
    let req = request(&r);
    assert_eq!(req.plans[0].marks, vec![[0.0; 3], [4.0, 0.0, 0.0]]);
    assert!(req.group);
    assert_eq!(applied_message(&req, "2"), None, "a group must be named");
    assert_eq!(
        applied_message(&req, "2 Group0").unwrap(),
        "Split 1 curve(s) into 2 piece(s); marked 2 end point(s); grouped 4 object(s) as Group0"
    );
}

#[test]
fn refusals_by_name_end_the_command_before_any_change() {
    for (lines, curve, want) in [
        (
            vec!["2.5"],
            line_curve("L", [0.0; 3], [1.0, 0.0, 0.0]),
            "Divide: the segment count must be a whole number >= 1 (got 2.5)",
        ),
        (
            vec!["0"],
            line_curve("L", [0.0; 3], [1.0, 0.0, 0.0]),
            "Divide: the segment count must be a whole number >= 1 (got 0.0)",
        ),
        (
            vec!["Length", "-2"],
            line_curve("L", [0.0; 3], [1.0, 0.0, 0.0]),
            "Divide: length must be positive (got -2.0)",
        ),
        (
            vec!["Length", "1000"],
            line_curve("L", [0.0; 3], [6.0, 8.0, 0.0]),
            "Divide: length (1000) is longer than the curve (10)",
        ),
        (
            vec!["EqualChordLength", "30"],
            line_curve("L", [0.0; 3], [6.0, 8.0, 0.0]),
            "Divide: chord (30) is longer than the curve",
        ),
    ] {
        let (mut d, _) = Drive::with(&["L"]);
        let r = d.run(&lines, vec![curve]);
        assert_eq!(r.transition, Transition::Cancelled, "{lines:?}");
        assert_eq!(r.message, want);
    }
    let not_curve = || CurveData::new("B", CURVE_NOT_A_CURVE, 0, 0, &[], &[]).unwrap();
    let (mut d, _) = Drive::with(&["B"]);
    let r = d.run(&["3"], vec![not_curve()]);
    assert_eq!(
        r.message,
        "Divide: only curves can be divided -- the selection contains no curves"
    );
    let (mut d, _) = Drive::with(&["B", "L"]);
    let r = d.run(
        &["3"],
        vec![not_curve(), line_curve("L", [0.0; 3], [3.0, 0.0, 0.0])],
    );
    let req = request(&r);
    assert_eq!(req.names, ["L"]);
    assert_eq!(
        applied_message(&req, "0").unwrap(),
        "Placed 4 point(s) on 1 curve(s) (1 non-curve(s) skipped)"
    );
}

#[test]
fn curves_are_fed_only_when_asked_and_in_order() {
    let (mut d, _) = Drive::with(&["A", "B"]);
    assert_eq!(
        d.curve(line_curve("A", [0.0; 3], [1.0, 0.0, 0.0])),
        Err(Error::Unsupported)
    );
    assert_eq!(d.session.divide_state().unwrap().role, ROLE_VALUE);
    d.line("2");
    assert_eq!(
        d.curve(line_curve("B", [0.0; 3], [1.0, 0.0, 0.0])),
        Err(Error::Malformed)
    );
    assert_eq!(d.try_input(Input::Text("3")), Err(Error::Unsupported));
    let r = d.curve(line_curve("A", [0.0; 3], [1.0, 0.0, 0.0])).unwrap();
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(d.session.divide_state().unwrap().curve_count, 1);
    let r = d.curve(line_curve("B", [0.0; 3], [0.0, 2.0, 0.0])).unwrap();
    assert_eq!(request(&r).names, ["A", "B"]);
}

#[test]
fn subcrv_hands_the_pick_to_the_host_and_refuses_split() {
    let (mut d, _) = Drive::with(&[]);
    let r = d.line("SubCrv");
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(d.session.divide_state().unwrap().role, ROLE_SUBCRV);
    let r = d.line("Split=Yes");
    assert_eq!(r.message, SPLIT_WITH_SUBCRV);
    d.line("Crv 1");
    let state = d.session.divide_state().unwrap();
    assert_eq!(
        (state.role, state.names.clone()),
        (ROLE_VALUE, vec!["Crv 1".into()])
    );
    assert_ne!(state.flags & DIVIDE_SUBCRV, 0);
    assert_eq!(state.flags & DIVIDE_SPLIT, 0);
    let r = d.run(&["2"], vec![line_curve("Crv 1", [0.0; 3], [2.0, 0.0, 0.0])]);
    assert_eq!(request(&r).plans[0].items[1], [1.0, 0.0, 0.0]);
    // Split first, then SubCrv: refused, nothing picked.
    let (mut d, _) = Drive::with(&["L"]);
    d.line("Split=Yes");
    let r = d.line("SubCrv");
    assert_eq!(r.message, SPLIT_WITH_SUBCRV);
    assert_eq!(d.session.divide_state().unwrap().role, ROLE_VALUE);
    // The picker gave up: back where it was.
    let (mut d, _) = Drive::with(&["L"]);
    d.line("SubCrv");
    d.try_input(Input::Enter).unwrap();
    assert_eq!(d.session.divide_state().unwrap().role, ROLE_VALUE);
}

#[test]
fn the_c_abi_state_record() {
    let (mut prompt, mut message) = ([0u8; 256], [0u8; 256]);
    let config = SessionConfig {
        version: ABI_VERSION,
        size: std::mem::size_of::<SessionConfig>() as u32,
        command: CommandId::Divide as u32,
        reserved: 0,
        document_revision: 1,
        context: std::ptr::null(),
    };
    let mut out = ReplyRecord {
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
    };
    let created = unsafe { nc_session_create(&config, &mut out) };
    assert_eq!(created.status, OK);
    let mut names = [0u8; 16];
    let mut record = DivideStateRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<DivideStateRecord>() as u32,
        step_index: 9,
        step_count: 0,
        role: 9,
        flags: 9,
        name_count: 9,
        curve_count: 9,
        value: 1.0,
        names: names.as_mut_ptr(),
        names_capacity: names.len(),
        names_len: 9,
    };
    assert_eq!(
        unsafe { nc_session_divide_state(created.session, &mut record) },
        OK
    );
    assert_eq!(
        (
            record.step_index,
            record.step_count,
            record.role,
            record.flags
        ),
        (0, 2, 0, 0)
    );
    assert_eq!(
        (record.name_count, record.curve_count, record.names_len),
        (0, 0, 0)
    );
    assert_eq!(record.value, 0.0);
    nc_session_destroy(created.session);
}
