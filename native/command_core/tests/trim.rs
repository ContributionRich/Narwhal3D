//! Independent traces for the native `Trim` of curves: steps, picks and refusals as
//! `TrimCmd`, the kept spans on either side of the picked crossing pair (joined across the seam
//! of a closed curve), the continuing session, and the measured messages. Expected parameters
//! are closed forms (line lengths, the circle's quarter knots), never the code under test.
use narwhal_command_core::curve_input::{
    CurveData, CURVE_CLOSED, CURVE_HOST_SPLITS_EXACT, CURVE_NOT_A_CURVE, CURVE_SINGLE_SURFACE,
};
use narwhal_command_core::engine::{
    CommandId, EffectKind, Error, Input, Outcome, Payload, Reply, Session, Transition,
};
use narwhal_command_core::protocol::{CPlane, Context};
use narwhal_command_core::trim::{
    choose, TrimRequest, ITEM_CURVE, ITEM_SURFACE, ROLE_CURVES, ROLE_PICK, ROLE_SELECT,
    ROLE_TARGET, TRIM_JOINED, TRIM_REMOVED_WRAPS,
};
use narwhal_pure_core::detmath::DetMath;
use std::f64::consts::{FRAC_1_SQRT_2, PI};

const SURFACE_TAIL: &str = "trimming POLYSURFACES and solids is not implemented yet -- single \
surfaces, planar or curved, are exact, but the only polysurface trimmer available here is \
mesh-derived and would facet it";

struct Drive {
    session: Session,
    request: u64,
    revision: u64,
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
        let (session, reply) = Session::new(CommandId::Trim, 0, &ctx);
        (
            Self {
                session,
                request: 0,
                revision: 0,
                selection,
            },
            reply,
        )
    }

    fn input(&mut self, input: Input) -> Result<Reply, Error> {
        self.request += 1;
        let ctx = Context {
            cplane: CPlane::WORLD_TOP,
            model_unit: "Millimeters",
            selection: &self.selection,
        };
        let (next, reply) = self
            .session
            .feed(self.request, self.revision, input, &ctx)?;
        self.session = next;
        Ok(reply)
    }

    fn line(&mut self, line: &str) -> Reply {
        self.input(Input::Text(line)).unwrap()
    }

    fn curve(&mut self, curve: CurveData) -> Reply {
        self.request += 1;
        let (next, reply) = self
            .session
            .feed_curve(self.request, self.revision, curve)
            .unwrap();
        self.session = next;
        reply
    }

    fn state(&self) -> (u32, usize, Vec<String>, f64) {
        let s = self.session.divide_state().unwrap();
        (s.role, s.curve_count, s.names, s.value)
    }

    /// A clicked pick, then the object under it.
    fn pick(&mut self, at: [f64; 3], target: CurveData) -> Reply {
        let r = self.input(Input::Point(at)).unwrap();
        assert_eq!(r.transition, Transition::Prompt, "{}", r.message);
        assert_eq!(self.state().0, ROLE_TARGET);
        assert_eq!(self.session.preview_points().unwrap(), vec![at]);
        self.curve(target)
    }

    fn resolve(&mut self, reply: &Reply, outcome: Outcome) -> Result<Reply, Error> {
        let effect = reply.effect.as_ref().unwrap();
        let (next, r) = self.session.resolve(reply.request, effect.id, outcome)?;
        self.session = next;
        Ok(r)
    }

    fn applied(&mut self, reply: &Reply, text: &str) -> Reply {
        self.revision += 1;
        let revision = self.revision;
        self.resolve(reply, Outcome::Applied { revision, text })
            .unwrap()
    }
}

fn line_curve(name: &str, a: [f64; 3], b: [f64; 3]) -> CurveData {
    let len = ((b[0] - a[0]).dpowi(2) + (b[1] - a[1]).dpowi(2) + (b[2] - a[2]).dpowi(2)).sqrt();
    let cvs = [a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0];
    CurveData::new(name, 0, 1, 0, &[0.0, len], &cvs).unwrap()
}

/// The 9-point rational circle about the origin of radius `r`, domain [0, 2*pi]: its quarter
/// points (r,0), (0,r), (-r,0), (0,-r) are at the knots 0, pi/2, pi, 3pi/2.
fn circle(name: &str, r: f64) -> CurveData {
    let h = 0.5 * PI;
    let knots = [0.0, 0.0, h, h, PI, PI, 3.0 * h, 3.0 * h, 2.0 * PI, 2.0 * PI];
    let w = FRAC_1_SQRT_2;
    let dirs = [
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
    let mut cvs = Vec::new();
    for (x, y, wt) in dirs {
        cvs.extend([r * x * wt, r * y * wt, 0.0, wt]);
    }
    CurveData::new(name, CURVE_CLOSED, 2, 1, &knots, &cvs).unwrap()
}

fn surface(name: &str) -> CurveData {
    CurveData::new(
        name,
        CURVE_NOT_A_CURVE | CURVE_SINGLE_SURFACE,
        0,
        0,
        &[],
        &[],
    )
    .unwrap()
}

fn request(reply: &Reply) -> TrimRequest {
    assert_eq!(reply.transition, Transition::Effect, "{}", reply.message);
    let effect = reply.effect.as_ref().unwrap();
    assert_eq!(effect.kind(), EffectKind::TrimCurves);
    assert_eq!(EffectKind::TrimCurves as u32, 42);
    let Payload::TrimCurves(r) = &effect.payload else {
        panic!("unexpected payload {:?}", effect.payload);
    };
    r.clone()
}

fn close(a: &[[f64; 2]], b: &[[f64; 2]]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| (x[0] - y[0]).abs() <= 1e-9 && (x[1] - y[1]).abs() <= 1e-9)
}

/// Two vertical cutters through x = 3 and x = 7 of the line L from (0,0,0) to (10,0,0).
fn line_with_two_cutters() -> Drive {
    let (mut d, first) = Drive::with(&[]);
    assert_eq!(CommandId::Trim as u32, 43);
    assert_eq!(CommandId::from_raw(43), Some(CommandId::Trim));
    assert!(
        first.prompt.starts_with(
            "Select cutting objects ( ExtendCuttingLines=No  ApparentIntersections=Yes  Line )"
        ),
        "{}",
        first.prompt
    );
    assert_eq!(d.state().0, ROLE_SELECT);
    d.line("C1");
    d.line("C2");
    let r = d.line("");
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(
        d.state(),
        (
            ROLE_CURVES,
            0,
            vec!["C1".to_string(), "C2".to_string()],
            0.0
        )
    );
    d.curve(line_curve("C1", [3.0, -5.0, 0.0], [3.0, 5.0, 0.0]));
    let r = d.curve(line_curve("C2", [7.0, -5.0, 0.0], [7.0, 5.0, 0.0]));
    assert_eq!(d.state().0, ROLE_PICK);
    // The pick prompt lists the three options with their defaults (the prompt engine's spacing).
    assert_eq!(
        r.prompt,
        "Select object to trim, select pressing Shift to extend ( ExtendCuttingLines=No  \
         ApparentIntersections=Yes  Line ):"
    );
    d
}

fn line_l() -> CurveData {
    line_curve("L", [0.0, 0.0, 0.0], [10.0, 0.0, 0.0])
}

#[test]
fn a_middle_pick_keeps_both_outer_spans_and_the_session_continues() {
    let mut d = line_with_two_cutters();
    let r = d.pick([5.0, 0.2, 0.0], line_l());
    let req = request(&r);
    assert_eq!(req.names, vec!["L".to_string()]);
    assert_eq!(req.kind, ITEM_CURVE);
    assert!(close(&req.spans, &[[0.0, 3.0], [7.0, 10.0]]), "{req:?}");
    assert_eq!(req.flags, 0);
    assert!(close(&[req.removed], &[[3.0, 7.0]]), "{req:?}");
    let rows = req.rows();
    assert_eq!(rows[0], [ITEM_CURVE as f64, 2.0, 0.0]);
    assert_eq!(rows[4], [5.0, 0.2, 0.0]);
    // The new transition: the outcome is accepted and the session keeps prompting.
    let next = d.applied(&r, "Curve2\nCurve3");
    assert_eq!(next.transition, Transition::Continue);
    assert_eq!(Transition::Continue as u32, 6);
    assert_eq!(
        next.message,
        "Trimmed L -> Curve2, Curve3 | pick (5.000, 0.200, 0.000) on L; cutters C1, C2; \
         removed (3.000, 0.000, 0.000) to (7.000, 0.000, 0.000)"
    );
    assert!(
        next.prompt.starts_with(
            "Select object to trim, select pressing Shift to extend. Press Enter when done ("
        ),
        "{}",
        next.prompt
    );
    assert_eq!(d.state().0, ROLE_PICK);
    assert_eq!(d.state().3, 1.0);
    // Another pick is accepted at once (a second effect with a new id).
    let r2 = d.pick(
        [1.0, 0.0, 0.0],
        line_curve("Curve2", [0.0; 3], [3.0, 0.0, 0.0]),
    );
    assert_eq!(r2.transition, Transition::Prompt);
    assert_eq!(
        r2.message, "Trim: the cutting objects do not cross Curve2",
        "a piece ending ON a cutter is not crossed inside"
    );
    // Enter after a trim: an acknowledged finish with the measured count.
    let done = d.line("");
    assert_eq!(done.transition, Transition::Done);
    assert_eq!(done.message, "Trimmed 1 time(s)");
}

#[test]
fn an_end_pick_keeps_one_span_and_enter_without_a_trim_cancels() {
    let mut d = line_with_two_cutters();
    let req = request(&d.pick([9.0, 0.0, 0.0], line_l()));
    assert!(close(&req.spans, &[[0.0, 7.0]]), "{req:?}");
    assert!(close(&[req.removed], &[[7.0, 10.0]]), "{req:?}");
    let mut d = line_with_two_cutters();
    let req = request(&d.pick([0.5, 0.0, 0.0], line_l()));
    assert!(close(&req.spans, &[[3.0, 10.0]]), "{req:?}");
    let mut d = line_with_two_cutters();
    let r = d.line("");
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "");
}

#[test]
fn a_closed_curve_keeps_one_curve_joined_across_the_seam() {
    let (mut d, _) = Drive::with(&["V"]);
    d.curve(line_curve("V", [0.0, -8.0, 0.0], [0.0, 8.0, 0.0]));
    // The vertical diameter cuts the circle at (0, 5) and (0, -5): knots pi/2 and 3pi/2.
    let req = request(&d.pick([-5.0, 0.0, 0.0], circle("O", 5.0)));
    let (q, h) = (0.5 * PI, 1.5 * PI);
    assert!(close(&req.spans, &[[h, 2.0 * PI], [0.0, q]]), "{req:?}");
    assert_eq!(req.flags, TRIM_JOINED);
    assert!(close(&[req.removed], &[[q, h]]), "{req:?}");
    // The removed half's ends are the exact crossings.
    let [a, b] = req.removed_ends;
    assert!((a[1] - 5.0).abs() <= 1e-9 && a[0].abs() <= 1e-9, "{a:?}");
    assert!((b[1] + 5.0).abs() <= 1e-9 && b[0].abs() <= 1e-9, "{b:?}");

    // A pick on the seam side removes the piece running across the seam: one span remains.
    let (mut d, _) = Drive::with(&["V"]);
    d.curve(line_curve("V", [0.0, -8.0, 0.0], [0.0, 8.0, 0.0]));
    let req = request(&d.pick([5.0, 0.1, 0.0], circle("O", 5.0)));
    assert!(close(&req.spans, &[[q, h]]), "{req:?}");
    assert_eq!(req.flags, TRIM_REMOVED_WRAPS);
    assert!(close(&[req.removed], &[[h, q]]), "{req:?}");
}

#[test]
fn one_crossing_of_a_closed_curve_is_not_a_trim() {
    let (mut d, _) = Drive::with(&["R"]);
    d.curve(line_curve("R", [0.0, 0.0, 0.0], [0.0, 9.0, 0.0]));
    let r = d.pick([0.0, 5.0, 0.0], circle("O", 5.0));
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(r.message, "Trim: the cutting objects do not cross O");
    assert_eq!(d.state().0, ROLE_PICK);
}

#[test]
fn choose_counts_pieces_with_the_seam_rule() {
    // Closed, seam not a cut: one cut is one piece; two cuts are two.
    assert_eq!(choose(0.0, 4.0, true, true, &[1.0], || 2.0), None);
    let c = choose(0.0, 4.0, true, true, &[1.0, 3.0], || 2.0).unwrap();
    assert_eq!(c.spans, vec![[3.0, 4.0], [0.0, 1.0]]);
    // Closed with a cut on the seam: one interior cut makes two pieces, nothing to join.
    let c = choose(0.0, 4.0, true, false, &[2.0], || 1.0).unwrap();
    assert_eq!((c.spans, c.flags), (vec![[2.0, 4.0]], 0));
    // Open: the picked piece goes and nothing else is cut.
    let c = choose(0.0, 4.0, false, false, &[1.0, 2.0, 3.0], || 1.5).unwrap();
    assert_eq!(
        (c.spans, c.removed),
        (vec![[0.0, 1.0], [2.0, 4.0]], [1.0, 2.0])
    );
}

#[test]
fn refusals_by_name_keep_or_end_the_command_as_trimcmd() {
    // A lone cutter cannot cut itself; the pick step stays.
    let (mut d, _) = Drive::with(&["L"]);
    d.curve(line_l());
    let r = d.pick([5.0, 0.0, 0.0], line_l());
    assert_eq!(
        (r.transition, r.message.as_str()),
        (
            Transition::Prompt,
            "Trim: L is the only cutting object -- it cannot cut itself"
        )
    );
    assert_eq!(d.state().0, ROLE_PICK);
    // Nothing trimmable under the pick: the host's reason, refused by name.
    d.input(Input::Point([50.0, 0.0, 0.0])).unwrap();
    let r = d.line("that point is not on a curve (nearest is L, 40 away)");
    assert_eq!(
        r.message,
        format!("Trim: that point is not on a curve (nearest is L, 40 away) -- {SURFACE_TAIL}")
    );
    assert_eq!(d.state().0, ROLE_PICK);
    // A surface cutter ends the command (MEASURED done=True).
    let (mut d, _) = Drive::with(&["S"]);
    d.curve(surface("S"));
    // MEASURED `TrimCmd.execute`: the cutters are checked before the pick is resolved.
    let r = d.input(Input::Point([5.0, 0.0, 0.0])).unwrap();
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(
        r.message,
        "Trim: S is not a curve -- trimming with a surface is not implemented yet"
    );
}

#[test]
fn a_picked_polysurface_goes_to_the_host_only_when_it_trims_exactly() {
    let poly = |flags| CurveData::new("Poly", CURVE_NOT_A_CURVE | flags, 0, 0, &[], &[]).unwrap();
    let mut d = line_with_two_cutters();
    let r = d.pick([5.0, 1.0, 0.0], poly(CURVE_HOST_SPLITS_EXACT));
    let req = request(&r);
    assert_eq!(req.kind, ITEM_SURFACE);
    assert_eq!(req.names, vec!["Poly", "C1", "C2"]);
    // A host without the flag: refused by name, the picks go on.
    let mut d = line_with_two_cutters();
    let r = d.pick([5.0, 1.0, 0.0], poly(0));
    assert!(r.message.contains(SURFACE_TAIL), "{}", r.message);
    assert_eq!(d.state().0, ROLE_PICK);
}

#[test]
fn a_picked_surface_is_trimmed_by_the_host_and_its_refusal_continues() {
    let mut d = line_with_two_cutters();
    let r = d.pick([5.0, 1.0, 0.0], surface("Srf"));
    let req = request(&r);
    assert_eq!(req.kind, ITEM_SURFACE);
    assert_eq!(req.names, vec!["Srf", "C1", "C2"]);
    // FAILED: nothing changed, the refusal is the message and the picks go on.
    let base = d.revision;
    let bad = d.resolve(
        &r,
        Outcome::Failed {
            revision: base,
            reason: "",
        },
    );
    assert_eq!(bad.unwrap_err(), Error::Malformed);
    let next = d
        .resolve(
            &r,
            Outcome::Failed {
                revision: base,
                reason: "Trim: the cutting objects do not separate Srf",
            },
        )
        .unwrap();
    assert_eq!(next.transition, Transition::Continue);
    assert_eq!(
        next.message,
        "Trim: the cutting objects do not separate Srf"
    );
    assert_eq!(d.state().0, ROLE_PICK);
    let r = d.pick([5.0, 1.0, 0.0], surface("Srf"));
    let next = d.applied(&r, "Surface4");
    assert_eq!(
        (next.transition, next.message.as_str()),
        (Transition::Continue, "Trimmed Srf -> Surface4")
    );
}

#[test]
fn a_trimmed_cutter_keeps_cutting_as_its_pieces() {
    let (mut d, _) = Drive::with(&["A", "B"]);
    d.curve(line_curve("A", [0.0, 0.0, 0.0], [10.0, 0.0, 0.0]));
    d.curve(line_curve("B", [5.0, -5.0, 0.0], [5.0, 5.0, 0.0]));
    let r = d.pick([8.0, 0.0, 0.0], line_curve("A", [0.0; 3], [10.0, 0.0, 0.0]));
    let req = request(&r);
    assert!(close(&req.spans, &[[0.0, 5.0]]), "{req:?}");
    let next = d.applied(&r, "A1");
    assert_eq!(next.transition, Transition::Continue);
    // The new piece's exact data is asked for before the next pick.
    assert_eq!(
        d.state(),
        (ROLE_CURVES, 1, vec!["B".to_string(), "A1".to_string()], 1.0)
    );
    d.curve(line_curve("A1", [0.0; 3], [5.0, 0.0, 0.0]));
    assert_eq!(d.state().0, ROLE_PICK);
    // B is now trimmed by A1: its upper half goes.
    let req = request(&d.pick(
        [5.0, 3.0, 0.0],
        line_curve("B", [5.0, -5.0, 0.0], [5.0, 5.0, 0.0]),
    ));
    assert!(close(&req.spans, &[[0.0, 5.0]]), "{req:?}");
}

#[test]
fn unimplemented_options_are_refused_and_stay_at_their_defaults() {
    let mut d = line_with_two_cutters();
    let r = d.line("ApparentIntersections");
    assert_eq!(
        r.message,
        "Trim: ApparentIntersections=No is not implemented yet"
    );
    assert!(
        r.prompt.contains("ApparentIntersections=Yes"),
        "{}",
        r.prompt
    );
    let r = d.line("Line");
    assert_eq!(r.message, "Trim: the Line option is not implemented yet");
    // Esc ends without a trim.
    let r = d.input(Input::Cancel).unwrap();
    assert_eq!(
        (r.transition, r.message.as_str()),
        (Transition::Cancelled, "Trim cancelled")
    );
}

#[test]
fn a_surface_cutter_is_refused_by_name_at_the_pick_even_with_nothing_under_it() {
    let (mut d, _) = Drive::with(&["BoxCutter"]);
    let r = d.curve(surface("BoxCutter"));
    assert_eq!(r.transition, Transition::Prompt, "{}", r.message);
    let r = d.input(Input::Point([2.0, 0.0, 0.0])).unwrap();
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(
        r.message,
        "Trim: BoxCutter is not a curve -- trimming with a surface is not implemented yet"
    );
}

#[test]
fn extend_cutting_lines_extends_short_line_and_toggles_back_to_no() {
    let target = line_curve("L", [-5.0, 5.0, 0.0], [5.0, 5.0, 0.0]);
    let short_cutter = line_curve("C", [0.0, -1.0, 0.0], [0.0, 1.0, 0.0]);

    let (mut d, _) = Drive::with(&["C"]);
    d.curve(short_cutter);

    // Default ExtendCuttingLines=No: short cutter does not cross L.
    let r_no = d.pick([3.0, 5.0, 0.0], target.clone());
    assert_eq!(r_no.transition, Transition::Prompt);
    assert_eq!(r_no.message, "Trim: the cutting objects do not cross L");

    // Toggle ExtendCuttingLines=Yes at the pick step.
    let r_opt = d.line("ExtendCuttingLines");
    assert_eq!(r_opt.message, "ExtendCuttingLines=Yes");
    assert!(
        r_opt.prompt.contains("ExtendCuttingLines=Yes"),
        "{}",
        r_opt.prompt
    );

    // Extended cutter intersects L at (0, 5, 0) (parameter 5.0 on [0, 10]), removing x > 0.
    let r_yes = d.pick([3.0, 5.0, 0.0], target);
    let req = request(&r_yes);
    assert_eq!(req.names, vec!["L".to_string()]);
    assert_eq!(req.kind, ITEM_CURVE);
    assert!(close(&req.spans, &[[0.0, 5.0]]), "{req:?}");
    assert!(close(&[req.removed], &[[5.0, 10.0]]), "{req:?}");
    assert!((req.removed_ends[0][0] - 0.0).abs() <= 1e-12);
    assert!((req.removed_ends[0][1] - 5.0).abs() <= 1e-12);
    assert!((req.removed_ends[1][0] - 5.0).abs() <= 1e-12);
    assert!((req.removed_ends[1][1] - 5.0).abs() <= 1e-12);

    let cont = d.applied(&r_yes, "L1");
    assert_eq!(cont.transition, Transition::Continue);

    // Toggle back to No: a second non-crossing line is not cut.
    let r_off = d.line("ExtendCuttingLines=No");
    assert_eq!(r_off.message, "ExtendCuttingLines=No");
    assert!(
        r_off.prompt.contains("ExtendCuttingLines=No"),
        "{}",
        r_off.prompt
    );

    let target2 = line_curve("L2", [-5.0, 8.0, 0.0], [5.0, 8.0, 0.0]);
    let r_after = d.pick([3.0, 8.0, 0.0], target2);
    assert_eq!(r_after.transition, Transition::Prompt);
    assert_eq!(r_after.message, "Trim: the cutting objects do not cross L2");
}

#[test]
fn extend_cutting_lines_before_selection_cuts_circle_and_ignores_non_line_cutters() {
    // Set ExtendCuttingLines=Yes at ROLE_SELECT before choosing the short line cutter.
    let (mut d, _) = Drive::with(&[]);
    let opt = d.line("ExtendCuttingLines=Yes");
    assert_eq!(opt.message, "ExtendCuttingLines=Yes");
    d.line("V");
    let r = d.line("");
    assert_eq!(r.transition, Transition::Prompt);
    let r_fed = d.curve(line_curve("V", [0.0, -10.0, 0.0], [0.0, -7.0, 0.0]));
    assert!(
        r_fed.prompt.contains("ExtendCuttingLines=Yes"),
        "{}",
        r_fed.prompt
    );

    // Vertical line x = 0 extends across circle O (radius 5) at pi/2 and 3pi/2.
    let req = request(&d.pick([-5.0, 0.0, 0.0], circle("O", 5.0)));
    let (q, h) = (0.5 * PI, 1.5 * PI);
    assert!(close(&req.spans, &[[h, 2.0 * PI], [0.0, q]]), "{req:?}");
    assert_eq!(req.flags, TRIM_JOINED);

    // Multi-segment polyline cutter is non-line and is NOT extended even when enabled.
    let poly_cvs = [0.0, -2.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0];
    let poly_cutter = CurveData::new("Poly", 0, 1, 0, &[0.0, 2.0, 3.0], &poly_cvs).unwrap();
    let (mut d2, _) = Drive::with(&["Poly"]);
    d2.curve(poly_cutter);
    d2.line("ExtendCuttingLines=Yes");
    let target = line_curve("L", [-5.0, 5.0, 0.0], [5.0, 5.0, 0.0]);
    let r_poly = d2.pick([3.0, 5.0, 0.0], target);
    assert_eq!(r_poly.transition, Transition::Prompt);
    assert_eq!(
        r_poly.message,
        "Trim: the cutting objects do not cross L (non-line cutters are not extended)"
    );
}
