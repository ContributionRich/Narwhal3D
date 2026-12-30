//! Independent traces for the native `Extend`: the phases, prompts, Undo and refusals of the
//! retired `ExtendCmd`, and the exact output curves. Expected geometry is closed form (a
//! line's far end, a quarter circle's widened arc), never the code under test.
use narwhal_command_core::curve_input::{
    CurveData, CURVE_KIND_ARC, CURVE_KIND_POLYLINE, CURVE_MISSING, CURVE_NOT_A_CURVE,
};
use narwhal_command_core::curve_output::{
    OutputCurve, FLAG_SOURCE, JOIN_JOINED, JOIN_MERGE, JOIN_NEW, KIND_LINE, KIND_NURBS,
};
use narwhal_command_core::engine::{
    CommandId, EffectKind, Error, Input, Outcome, Reply, Session, StickyStore, Transition,
};
use narwhal_command_core::extend::{ROLE_ANSWER, ROLE_CURVES};
use narwhal_command_core::protocol::Value;
use narwhal_command_core::protocol::{CPlane, Context};
use narwhal_pure_core::detmath::DetMath;
use std::f64::consts::FRAC_1_SQRT_2;

struct Drive {
    session: Session,
    request: u64,
}

fn ctx() -> Context<'static> {
    Context {
        cplane: CPlane::WORLD_TOP,
        model_unit: "Millimeters",
        selection: &[],
    }
}

impl Drive {
    fn new() -> (Self, Reply) {
        let (session, reply) = Session::new(CommandId::Extend, 0, &ctx());
        let session = session.set_document_tolerance(0.001).unwrap();
        (
            Self {
                session,
                request: 0,
            },
            reply,
        )
    }

    fn input(&mut self, input: Input) -> Result<Reply, Error> {
        self.request += 1;
        let (next, reply) = self.session.feed(self.request, 0, input, &ctx())?;
        self.session = next;
        Ok(reply)
    }

    fn line(&mut self, text: &str) -> Reply {
        self.input(Input::Text(text)).unwrap()
    }

    /// An object answer and its curve, as the host sends them.
    fn pick(&mut self, curve: CurveData, at: Option<[f64; 3]>) -> Reply {
        let name = curve.name.clone();
        let r = match at {
            Some(p) => self.input(Input::TextWithCursor(&name, p)).unwrap(),
            None => self.line(&name),
        };
        assert_eq!(r.transition, Transition::Prompt);
        let state = self.session.divide_state().unwrap();
        assert_eq!((state.role, state.names.clone()), (ROLE_CURVES, vec![name]));
        self.request += 1;
        let (next, reply) = self.session.feed_curve(self.request, 0, curve).unwrap();
        self.session = next;
        reply
    }

    fn curves(&self, r: &Reply) -> Vec<OutputCurve> {
        let e = r.effect.as_ref().unwrap();
        self.session.effect_curves(r.request, e.id).unwrap()
    }

    fn apply(&mut self, r: &Reply, shown: &str) -> Reply {
        let e = r.effect.as_ref().unwrap();
        let (next, done) = self
            .session
            .resolve(
                r.request,
                e.id,
                Outcome::Applied {
                    revision: 1,
                    text: shown,
                },
            )
            .unwrap();
        self.session = next;
        done
    }
}

fn line_curve(name: &str, a: [f64; 3], b: [f64; 3]) -> CurveData {
    let cvs = [a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0];
    let len = ((b[0] - a[0]).dpowi(2) + (b[1] - a[1]).dpowi(2) + (b[2] - a[2]).dpowi(2)).sqrt();
    CurveData::new(name, CURVE_KIND_POLYLINE, 1, 0, &[0.0, len], &cvs).unwrap()
}

/// The quarter circle of radius 1 about the origin from (1,0,0) to (0,1,0), as
/// `CreateFromArc` makes it (knots are the angles).
fn quarter(name: &str) -> CurveData {
    let w = FRAC_1_SQRT_2;
    let h = std::f64::consts::FRAC_PI_2;
    let cvs = [1.0, 0.0, 0.0, 1.0, w, w, 0.0, w, 0.0, 1.0, 0.0, 1.0];
    CurveData::new(name, CURVE_KIND_ARC, 2, 1, &[0.0, 0.0, h, h], &cvs).unwrap()
}

fn missing(name: &str) -> CurveData {
    CurveData::new(name, CURVE_MISSING, 0, 0, &[], &[]).unwrap()
}

fn point_of(c: &OutputCurve, i: usize) -> [f64; 3] {
    let v = &c.cvs()[4 * i..4 * i + 4];
    [v[0] / v[3], v[1] / v[3], v[2] / v[3]]
}

fn near(a: [f64; 3], b: [f64; 3]) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() <= 1e-12)
}

#[test]
fn prompts_follow_the_phases_with_length_targets_and_undo() {
    let (mut d, first) = Drive::new();
    assert!(first.prompt.starts_with(
        "Select boundary objects or enter extension length. Press Enter for dynamic extend"
    ));
    assert!(first.prompt.contains("Type=Natural") && first.prompt.contains("Join=Merge"));
    let r = d.line("2");
    assert!(
        r.prompt.starts_with("Select curve to extend"),
        "{}",
        r.prompt
    );
    assert!(r.prompt.ends_with("  ExtensionLength=2 ):"), "{}", r.prompt);
    let r = d.pick(line_curve("L", [0.0; 3], [10.0, 0.0, 0.0]), None);
    assert!(r
        .prompt
        .starts_with("Select curve to extend. Press Enter when done"));
    assert!(
        r.prompt.ends_with("  ExtensionLength=2  Undo ):"),
        "{}",
        r.prompt
    );
    // Undo drops the last curve; the prompt goes back.
    let r = d.line("Undo");
    assert!(
        !r.prompt.contains("Undo") && !r.prompt.contains("when done"),
        "{}",
        r.prompt
    );
    // Enter with no curves cancels: nothing changes.
    let r = d.line("");
    assert_eq!(
        (r.transition, r.message.as_str()),
        (Transition::Cancelled, "Extend cancelled")
    );
    assert!(r.effect.is_none());
}

#[test]
fn a_typed_length_merges_a_line_and_widens_an_arc_in_one_effect() {
    let (mut d, _) = Drive::new();
    d.line("2");
    d.pick(
        line_curve("L", [0.0; 3], [10.0, 0.0, 0.0]),
        Some([9.0, 0.1, 0.0]),
    );
    d.pick(quarter("A"), Some([0.9, 0.1, 0.0]));
    let r = d.line("");
    assert_eq!(r.transition, Transition::Effect);
    assert_eq!(r.effect.as_ref().unwrap().kind(), EffectKind::CreateExtend);
    let out = d.curves(&r);
    assert_eq!(out.len(), 2);
    assert_eq!(
        (out[0].kind, out[0].join, out[0].group),
        (KIND_LINE, JOIN_MERGE, 0)
    );
    assert!(near(point_of(&out[0], 0), [0.0; 3]) && near(point_of(&out[0], 1), [12.0, 0.0, 0.0]));
    // The arc's start was picked: it grows backwards by 2 radians on the same circle.
    assert_eq!(
        (out[1].kind, out[1].join, out[1].group),
        (KIND_NURBS, JOIN_MERGE, 1)
    );
    let start = point_of(&out[1], 0);
    let end = point_of(&out[1], out[1].cvs().len() / 4 - 1);
    assert!(
        near(start, [2.0f64.dcos(), -(2.0f64.dsin()), 0.0]),
        "{start:?}"
    );
    assert!(near(end, [0.0, 1.0, 0.0]), "{end:?}");
    let done = d.apply(&r, "Line 1\nCurve 2");
    assert_eq!(
        done.message,
        "Extended L by 2 (Type=Natural, Join=Merge) -> Line 1 (input replaced)\n\
         Extended A by 2 (Type=Natural, Join=Merge) -> Curve 2 (input replaced)"
    );
}

#[test]
fn join_yes_orders_the_source_and_join_no_keeps_it() {
    for (join, order_source_first, kind) in [("Yes", false, JOIN_JOINED), ("No", false, JOIN_NEW)] {
        let (mut d, _) = Drive::new();
        d.line("Join");
        d.line(join);
        d.line("5");
        d.pick(
            line_curve("L", [0.0; 3], [10.0, 0.0, 0.0]),
            Some([0.2, 0.0, 0.0]),
        );
        let r = d.line("");
        let out = d.curves(&r);
        let rows = d
            .session
            .effect_points(r.request, r.effect.as_ref().unwrap().id)
            .unwrap();
        assert_eq!(rows, vec![[if join == "No" { 0.0 } else { 1.0 }, 5.0, 0.0]]);
        if join == "Yes" {
            // Start end: the extension comes first, then the untouched source.
            assert_eq!(out.len(), 2);
            assert_eq!(out[1].flags & FLAG_SOURCE != 0, !order_source_first);
            assert!(out.iter().all(|o| o.join == kind));
        } else {
            assert_eq!((out.len(), out[0].join), (1, kind));
        }
        let ext = out.iter().find(|o| o.flags & FLAG_SOURCE == 0).unwrap();
        assert!(near(point_of(ext, 0), [-5.0, 0.0, 0.0]) && near(point_of(ext, 1), [0.0; 3]));
    }
}

#[test]
fn boundaries_set_the_length_and_refusals_name_the_curve() {
    let (mut d, _) = Drive::new();
    d.pick(line_curve("B", [7.0, -5.0, 0.0], [7.0, 5.0, 0.0]), None);
    let r = d.line("");
    assert!(r.prompt.starts_with("Select curve to extend"));
    d.pick(
        line_curve("L", [0.0; 3], [4.0, 0.0, 0.0]),
        Some([4.0, 0.0, 0.0]),
    );
    d.pick(
        line_curve("Far", [0.0, 50.0, 0.0], [0.0, 60.0, 0.0]),
        Some([0.0, 60.0, 0.0]),
    );
    d.pick(
        CurveData::new("Srf", CURVE_NOT_A_CURVE, 0, 0, &[], &[]).unwrap(),
        None,
    );
    let r = d.line("");
    let out = d.curves(&r);
    assert_eq!(out.len(), 1);
    assert!(near(point_of(&out[0], 1), [7.0, 0.0, 0.0]));
    let done = d.apply(&r, "Line 1");
    assert_eq!(
        done.message,
        "Extended L by 3 (Type=Natural, Join=Merge) -> Line 1 (input replaced)\n\
         Extend: Far: the curve does not reach any boundary\n\
         Extend: 'Srf' is not a curve (extending a point, surface or edge is not implemented yet)"
    );
}

#[test]
fn when_nothing_extends_there_is_no_effect() {
    let (mut d, _) = Drive::new();
    d.line("Type");
    d.line("Smooth");
    d.line("1");
    d.pick(quarter("A"), None);
    let r = d.line("");
    assert_eq!(r.transition, Transition::Cancelled);
    assert!(r.effect.is_none());
    assert!(
        r.message
            .starts_with("Extend Type=Smooth is not implemented yet"),
        "{}",
        r.message
    );
}

#[test]
fn an_unknown_name_is_refused_and_the_prompt_stays() {
    let (mut d, _) = Drive::new();
    d.line("1");
    let r = d.pick(missing("nope"), None);
    assert_eq!(
        (r.transition, r.message.as_str()),
        (Transition::Prompt, "No object named 'nope'")
    );
    assert_eq!(d.session.divide_state().unwrap().role, ROLE_ANSWER);
}

#[test]
fn dynamic_extend_by_a_typed_length_or_a_picked_point() {
    // typed length
    let (mut d, _) = Drive::new();
    d.line("");
    d.pick(
        line_curve("L", [0.0; 3], [10.0, 0.0, 0.0]),
        Some([9.0, 0.0, 0.0]),
    );
    let r = d.line("");
    assert_eq!(r.transition, Transition::Cancelled); // Enter at the end point: cancelled
    let (mut d, _) = Drive::new();
    d.line("");
    let r = d.pick(
        line_curve("L", [0.0; 3], [10.0, 0.0, 0.0]),
        Some([9.0, 0.0, 0.0]),
    );
    assert!(r
        .prompt
        .starts_with("Pick the end of the extension or type a length"));
    let r = d.line("2.5");
    assert!(near(point_of(&d.curves(&r)[0], 1), [12.5, 0.0, 0.0]));
    // a picked point: projected on the end tangent
    let (mut d, _) = Drive::new();
    d.line("");
    d.pick(
        line_curve("L", [0.0; 3], [10.0, 0.0, 0.0]),
        Some([1.0, 0.0, 0.0]),
    );
    let r = d.input(Input::Point([-4.0, 3.0, 0.0])).unwrap();
    let out = d.curves(&r);
    assert!(near(point_of(&out[0], 0), [-4.0, 0.0, 0.0]), "{out:?}");
    // a closed curve is refused at selection
    let (mut d, _) = Drive::new();
    d.line("");
    let closed = CurveData::new(
        "C",
        narwhal_command_core::curve_input::CURVE_CLOSED,
        1,
        0,
        &[0.0, 1.0, 2.0, 3.0],
        &[
            0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0,
        ],
    )
    .unwrap();
    let r = d.pick(closed, None);
    assert_eq!(r.message, "Extend: a closed curve has no end to extend");
}

#[test]
fn the_dynamic_preview_follows_the_cursor_and_changes_nothing() {
    let (mut d, _) = Drive::new();
    // Nothing to preview before the dynamic end is asked for.
    d.session = d.session.set_preview_cursor([13.0, 4.0, 0.0]).unwrap();
    assert!(d.session.preview_curves().is_empty());
    d.line("");
    d.pick(
        line_curve("L", [0.0; 3], [10.0, 0.0, 0.0]),
        Some([9.0, 0.0, 0.0]),
    );
    let prompt = d.session.divide_state().unwrap();
    d.session = d.session.set_preview_cursor([13.0, 4.0, 0.0]).unwrap();
    let preview = d.session.preview_curves();
    // The extension alone (Join=No), from the end to the cursor's projection.
    assert_eq!(
        (preview.len(), preview[0].kind, preview[0].join),
        (1, KIND_LINE, JOIN_NEW)
    );
    assert!(near(point_of(&preview[0], 0), [10.0, 0.0, 0.0]));
    assert!(near(point_of(&preview[0], 1), [13.0, 0.0, 0.0]));
    // A cursor behind the end previews nothing; the session state is untouched.
    d.session = d.session.set_preview_cursor([5.0, 1.0, 0.0]).unwrap();
    assert!(d.session.preview_curves().is_empty());
    assert_eq!(d.session.divide_state().unwrap(), prompt);
    // The pick is still an ordinary answer, merged as Join says.
    let r = d.input(Input::Point([12.0, -1.0, 0.0])).unwrap();
    assert_eq!(r.transition, Transition::Effect);
    assert!(near(point_of(&d.curves(&r)[0], 1), [12.0, 0.0, 0.0]));
    assert_eq!(
        d.session.set_preview_cursor([0.0; 3]).err(),
        Some(Error::Busy)
    );
    assert!(d.session.preview_curves().is_empty());

    // Type=Line on an arc: the cursor is projected on the end tangent, not the circle.
    let (mut d, _) = Drive::new();
    d.line("");
    d.line("Type=Line");
    d.pick(quarter("Q"), Some([0.1, 1.0, 0.0]));
    d.session = d.session.set_preview_cursor([-2.0, 1.5, 0.0]).unwrap();
    let preview = d.session.preview_curves();
    assert_eq!(preview.len(), 1, "{preview:?}");
    assert_eq!(preview[0].kind, KIND_LINE);
    assert!(near(point_of(&preview[0], 0), [0.0, 1.0, 0.0]));
    assert!(
        near(point_of(&preview[0], 1), [-2.0, 1.0, 0.0]),
        "{preview:?}"
    );

    // Commands without a cursor preview refuse it; a bad cursor is refused.
    assert_eq!(
        d.session.set_preview_cursor([f64::NAN, 0.0, 0.0]).err(),
        Some(Error::Malformed)
    );
    let (box_session, _) = Session::new(CommandId::Point, 0, &ctx());
    assert_eq!(
        box_session.set_preview_cursor([0.0; 3]).err(),
        Some(Error::Unsupported)
    );
}

fn option(session: &Session, name: &str) -> String {
    match session.protocol().option_value(name) {
        Some(Value::Text(t)) => t.clone(),
        other => panic!("{name}: {other:?}"),
    }
}

/// MEASURED (reference Extend): Type and Join persist only when the command completes;
/// changing an option and pressing Esc discards the change.
#[test]
fn type_and_join_persist_only_when_the_command_completes() {
    let mut store = StickyStore::new();
    let start = |store: &StickyStore| {
        let (session, reply) = Session::new(CommandId::Extend, 0, &ctx());
        let (session, reply) = store.seed(session, reply);
        let session = session.set_document_tolerance(0.001).unwrap();
        (
            Drive {
                session,
                request: 0,
            },
            reply,
        )
    };
    // Completed with Type=Line Join=No: the next session starts there.
    let (mut d, first) = start(&store);
    assert!(first.prompt.contains("Type=Natural") && first.prompt.contains("Join=Merge"));
    d.line("Type=Line");
    d.line("Join=No");
    d.line("2");
    d.pick(
        line_curve("L", [0.0; 3], [10.0, 0.0, 0.0]),
        Some([9.0, 0.0, 0.0]),
    );
    let r = d.line("");
    store.record(StickyStore::completed(&d.session, &r));
    assert_eq!(
        option(&d.session, "Type"),
        "Line",
        "pending effect is not completion"
    );
    let done = d.apply(&r, "Line 1");
    assert_eq!(done.transition, Transition::Done);
    store.record(StickyStore::completed(&d.session, &done));
    let (d, first) = start(&store);
    assert_eq!(
        (option(&d.session, "Type"), option(&d.session, "Join")),
        ("Line".into(), "No".into())
    );
    assert!(
        first.prompt.contains("Type=Line") && first.prompt.contains("Join=No"),
        "{}",
        first.prompt
    );

    // Changed, then Esc: nothing is remembered.
    let (mut d, _) = start(&store);
    d.line("Type=Arc");
    let r = d.input(Input::Cancel).unwrap();
    assert_eq!(r.transition, Transition::Cancelled);
    store.record(StickyStore::completed(&d.session, &r));
    let (d, _) = start(&store);
    assert_eq!(option(&d.session, "Type"), "Line");

    // Nothing extended (no effect): not a completion either.
    let (mut d, _) = start(&store);
    d.line("Join=Yes");
    let r = d.line("");
    let r = if r.transition == Transition::Prompt {
        d.line("")
    } else {
        r
    };
    store.record(StickyStore::completed(&d.session, &r));
    let (d, _) = start(&store);
    assert_eq!(option(&d.session, "Join"), "No");
    // Only Extend's options are remembered for Extend.
    let (other, reply) = Session::new(CommandId::Divide, 0, &ctx());
    let (other, _) = store.seed(other, reply);
    assert!(other.sticky_values().is_empty());
}

#[test]
fn esc_at_any_phase_cancels_without_an_effect() {
    let (mut d, _) = Drive::new();
    d.line("3");
    d.pick(line_curve("L", [0.0; 3], [1.0, 0.0, 0.0]), None);
    let r = d.input(Input::Cancel).unwrap();
    assert_eq!(
        (r.transition, r.message.as_str()),
        (Transition::Cancelled, "Extend cancelled")
    );
    assert!(r.effect.is_none());
    assert_eq!(d.input(Input::Enter).unwrap_err(), Error::Closed);
}

/// MEASURED (live): with boundaries x=20 and x=30 the end goes to the NEAREST boundary
/// beyond it (15 -> 20); extending again from that touching end goes to the NEXT one (-> 30),
/// and the result is still one curve.
#[test]
fn several_boundaries_take_the_nearest_beyond_the_end_then_the_next() {
    for (from, to) in [(15.0, 20.0), (20.0, 30.0)] {
        let (mut d, _) = Drive::new();
        d.pick(line_curve("B20", [20.0, -5.0, 0.0], [20.0, 5.0, 0.0]), None);
        d.pick(line_curve("B30", [30.0, -5.0, 0.0], [30.0, 5.0, 0.0]), None);
        d.line("");
        d.pick(
            line_curve("L", [10.0, 0.0, 0.0], [from, 0.0, 0.0]),
            Some([from - 0.5, 0.0, 0.0]),
        );
        let r = d.line("");
        let out = d.curves(&r);
        assert_eq!(out.len(), 1, "one curve");
        assert!(near(point_of(&out[0], 0), [10.0, 0.0, 0.0]));
        assert!(near(point_of(&out[0], 1), [to, 0.0, 0.0]), "{from} -> {to}");
    }
}
