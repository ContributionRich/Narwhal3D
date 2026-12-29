//! Independent traces for the native `Fillet` / `Chamfer` of curves: steps, options and
//! refusals as `FilletCmd` / `ChamferCmd`, and the exact output curves (the arc is a rational
//! arc through closed-form tangent points; trimmed inputs keep their direction and class;
//! joined results run end to end). Expected values are closed forms, never the code under test.
use narwhal_command_core::curve_input::{CurveData, CURVE_KIND_ARC};
use narwhal_command_core::curve_output::{OutputCurve, KIND_ARC, KIND_LINE, KIND_NURBS};
use narwhal_command_core::engine::{
    CommandId, EffectKind, Error, Input, Outcome, Reply, Session, StickyStore, Transition,
};
use narwhal_command_core::fillet::{
    ADD_CORNER, DELETE, KEEP, REPLACE, ROLE_CURVES, ROLE_SELECT, SEGMENT,
};
use narwhal_command_core::protocol::{CPlane, Context, Value};
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::nearest::search;
use std::f64::consts::FRAC_1_SQRT_2;

type P3 = [f64; 3];

struct Drive {
    session: Session,
    request: u64,
    revision: u64,
    selection: Vec<String>,
}

impl Drive {
    fn new(command: CommandId, selection: &[&str]) -> (Self, Reply) {
        let selection: Vec<String> = selection.iter().map(|s| s.to_string()).collect();
        let ctx = Context {
            cplane: CPlane::WORLD_TOP,
            model_unit: "Millimeters",
            selection: &selection,
        };
        let (session, reply) = Session::new(command, 0, &ctx);
        let d = Self {
            session,
            request: 0,
            revision: 0,
            selection,
        };
        (d, reply)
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

    fn line(&mut self, text: &str) -> Reply {
        self.input(Input::Text(text)).unwrap()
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

    fn role(&self) -> (u32, usize, Vec<String>) {
        let s = self.session.divide_state().unwrap();
        (s.role, s.curve_count, s.names)
    }

    fn effect(&self, reply: &Reply) -> (Vec<String>, [f64; 3], Vec<OutputCurve>) {
        let e = reply.effect.as_ref().expect("an effect");
        let names = self.session.effect_names(reply.request, e.id).unwrap();
        let rows = self.session.effect_points(reply.request, e.id).unwrap();
        let curves = self.session.effect_curves(reply.request, e.id).unwrap();
        (names.to_vec(), rows[0], curves)
    }

    fn applied(&mut self, reply: &Reply, text: &str) -> Reply {
        self.revision += 1;
        let e = reply.effect.as_ref().unwrap();
        let outcome = Outcome::Applied {
            revision: self.revision,
            text,
        };
        let (next, r) = self.session.resolve(reply.request, e.id, outcome).unwrap();
        self.session = next;
        r
    }
}

fn line_curve(name: &str, flags: u32, a: P3, b: P3) -> CurveData {
    let len = ((b[0] - a[0]).dpowi(2) + (b[1] - a[1]).dpowi(2) + (b[2] - a[2]).dpowi(2)).sqrt();
    let cvs = [a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0];
    CurveData::new(name, flags, 1, 0, &[0.0, len], &cvs).unwrap()
}

/// The quarter circle of radius `r` about `c` from angle 0 to 90 degrees (exact rational).
fn quarter(name: &str, c: P3, r: f64) -> CurveData {
    let w = FRAC_1_SQRT_2;
    let cvs = [
        c[0] + r,
        c[1],
        0.0,
        1.0,
        (c[0] + r) * w,
        (c[1] + r) * w,
        0.0,
        w,
        c[0],
        c[1] + r,
        0.0,
        1.0,
    ];
    CurveData::new(name, CURVE_KIND_ARC, 2, 1, &[0.0, 0.0, 1.0, 1.0], &cvs).unwrap()
}

fn close(a: P3, b: P3, tol: f64) -> bool {
    (0..3).all(|i| (a[i] - b[i]).abs() <= tol)
}

fn ends(c: &OutputCurve) -> (P3, P3) {
    let n = c.data.as_ref().unwrap().nurbs().unwrap();
    let (t0, t1) = n.domain();
    (n.point(t0), n.point(t1))
}

fn at(c: &OutputCurve, f: f64) -> P3 {
    let n = c.data.as_ref().unwrap().nurbs().unwrap();
    let (t0, t1) = n.domain();
    n.point(t0 + f * (t1 - t0))
}

fn in_group(curves: &[OutputCurve], g: u32) -> Vec<OutputCurve> {
    curves.iter().filter(|c| c.group == g).cloned().collect()
}

/// Two lines meeting at the origin, `LineA` running toward it along -X.
fn l_corner(d: &mut Drive) -> Reply {
    d.line("LineA");
    let r = d.line("LineB");
    assert_eq!(r.transition, Transition::Prompt, "{}", r.message);
    assert_eq!(
        d.role(),
        (ROLE_CURVES, 0, vec!["LineA".into(), "LineB".into()])
    );
    d.curve(line_curve("LineA", 0, [10.0, 0.0, 0.0], [0.0, 0.0, 0.0]));
    d.curve(line_curve("LineB", 0, [0.0, 0.0, 0.0], [0.0, 10.0, 0.0]))
}

#[test]
fn a_line_corner_fillet_is_an_exact_arc_and_trims_both_lines_in_their_own_direction() {
    let (mut d, first) = Drive::new(CommandId::Fillet, &[]);
    assert!(
        first.prompt.starts_with("Select first curve to fillet"),
        "{}",
        first.prompt
    );
    assert!(first.prompt.contains("Radius=1"), "{}", first.prompt);
    d.line("Radius");
    d.line("2");
    let r = l_corner(&mut d);
    assert_eq!(r.transition, Transition::Effect, "{}", r.message);
    assert_eq!(
        r.effect.as_ref().unwrap().kind(),
        EffectKind::CreateFilletCurves
    );
    let (names, row, curves) = d.effect(&r);
    assert_eq!(names, vec!["LineA", "LineB"]);
    assert_eq!(
        row,
        [
            f64::from(REPLACE),
            f64::from(REPLACE),
            f64::from(ADD_CORNER)
        ]
    );
    // R=2 in a right-angle corner: tangent points 2 from the corner, centre (2, 2).
    let arc = &in_group(&curves, 2)[0];
    assert_eq!(
        (arc.kind, arc.degree(), arc.rational()),
        (KIND_ARC, 2, true)
    );
    assert!(close(ends(arc).0, [2.0, 0.0, 0.0], 1e-12));
    assert!(close(ends(arc).1, [0.0, 2.0, 0.0], 1e-12));
    for i in 0..=8 {
        let p = at(arc, f64::from(i) / 8.0);
        let r = ((p[0] - 2.0).dpowi(2) + (p[1] - 2.0).dpowi(2)).sqrt();
        assert!((r - 2.0).abs() < 1e-12, "the arc is exact: r={r}");
    }
    let a = in_group(&curves, 0);
    assert_eq!((a.len(), a[0].kind), (1, KIND_LINE));
    assert!(
        close(ends(&a[0]).0, [10.0, 0.0, 0.0], 0.0) && close(ends(&a[0]).1, [2.0, 0.0, 0.0], 1e-12)
    );
    let b = in_group(&curves, 1);
    assert!(
        close(ends(&b[0]).0, [0.0, 2.0, 0.0], 1e-12) && close(ends(&b[0]).1, [0.0, 10.0, 0.0], 0.0)
    );
    let done = d.applied(&r, "Curve 03");
    assert_eq!(done.transition, Transition::Done);
    assert_eq!(
        done.message,
        "Fillet: fillet R2 -> Curve 03 (inputs trimmed)"
    );
    assert!(d
        .session
        .sticky_values()
        .contains(&("Radius", Value::Number(2.0))));
}

#[test]
fn a_radius_that_is_not_positive_is_refused_and_the_old_one_kept() {
    let (mut d, _) = Drive::new(CommandId::Fillet, &[]);
    d.line("Radius");
    let r = d.line("-1");
    assert_eq!(r.message, "Fillet: the radius must be positive");
    assert!(r.prompt.contains("Radius=1 "), "{}", r.prompt);
    let r = d.line("Dynamic=Yes");
    assert!(r.prompt.contains("Dynamic=Yes"), "{}", r.prompt);
    let r = d.line("Dynamic=No");
    assert!(r.prompt.contains("Dynamic=No"), "{}", r.prompt);
}

#[test]
fn join_makes_one_chain_end_to_end_and_deletes_the_second_curve() {
    let (mut d, _) = Drive::new(CommandId::Fillet, &[]);
    d.line("Radius");
    d.line("2");
    d.line("Join=Yes");
    let r = l_corner(&mut d);
    let (_, row, curves) = d.effect(&r);
    assert_eq!(row, [f64::from(REPLACE), f64::from(DELETE), 0.0]);
    let chain = in_group(&curves, 0);
    assert_eq!(chain.len(), 3);
    assert_eq!(chain[1].kind, KIND_ARC);
    assert!(close(ends(&chain[0]).0, [10.0, 0.0, 0.0], 1e-12));
    for w in chain.windows(2) {
        assert!(
            close(ends(&w[0]).1, ends(&w[1]).0, 1e-12),
            "joined end to end"
        );
    }
    assert!(close(ends(&chain[2]).1, [0.0, 10.0, 0.0], 1e-12));
    let done = d.applied(&r, "LineA");
    assert_eq!(done.message, "Fillet: fillet R2 and joined -> LineA");
}

#[test]
fn join_without_trim_and_the_same_curve_twice_are_refused() {
    let (mut d, _) = Drive::new(CommandId::Fillet, &[]);
    d.line("Join=Yes");
    d.line("Trim=No");
    let r = l_corner(&mut d);
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(
        r.message,
        "Fillet: Join needs Trim=Yes (an untrimmed curve does not end at the fillet)"
    );
    let (mut d, _) = Drive::new(CommandId::Fillet, &[]);
    d.line("LineA");
    d.line("LineA");
    d.curve(line_curve("LineA", 0, [10.0, 0.0, 0.0], [0.0, 0.0, 0.0]));
    let r = d.curve(line_curve("LineA", 0, [10.0, 0.0, 0.0], [0.0, 0.0, 0.0]));
    assert_eq!(r.message, "Fillet: select two DIFFERENT curves");
    let (mut d, _) = Drive::new(CommandId::Fillet, &[]);
    d.line("LineA");
    d.line("Ghost");
    d.curve(line_curve("LineA", 0, [10.0, 0.0, 0.0], [0.0, 0.0, 0.0]));
    let missing = CurveData::new("Ghost", 8, 0, 0, &[], &[]).unwrap();
    assert_eq!(d.curve(missing).message, "No object named 'Ghost'");
}

#[test]
fn enter_takes_the_first_selected_curve_not_already_chosen() {
    let (mut d, _) = Drive::new(CommandId::Fillet, &["LineA", "LineB"]);
    d.input(Input::Enter).unwrap();
    d.input(Input::Enter).unwrap();
    assert_eq!(d.role().2, vec!["LineA", "LineB"]);
    let (mut d, _) = Drive::new(CommandId::Fillet, &["LineA"]);
    d.input(Input::Enter).unwrap();
    assert_eq!(
        d.input(Input::Enter).unwrap().message,
        "Select a different curve"
    );
    let (mut d, _) = Drive::new(CommandId::Fillet, &[]);
    assert_eq!(d.input(Input::Enter).unwrap().message, "Nothing selected");
    assert_eq!(d.role().0, ROLE_SELECT);
}

#[test]
fn an_arc_is_trimmed_as_an_exact_arc_on_its_circle() {
    // Quarter circle r=5 about the origin, and the line y=5-ish crossing x=3: a line/arc
    // fillet whose trimmed arc must stay on the circle and stay an arc.
    let (mut d, _) = Drive::new(CommandId::Fillet, &[]);
    d.line("ArcOne");
    d.line("LineTwo");
    d.curve(quarter("ArcOne", [0.0, 0.0, 0.0], 5.0));
    let r = d.curve(line_curve("LineTwo", 0, [3.0, -2.0, 0.0], [3.0, 8.0, 0.0]));
    assert_eq!(r.transition, Transition::Effect, "{}", r.message);
    let (_, _, curves) = d.effect(&r);
    let a = in_group(&curves, 0);
    assert_eq!((a.len(), a[0].kind, a[0].rational()), (1, KIND_ARC, true));
    for i in 0..=8 {
        let p = at(&a[0], f64::from(i) / 8.0);
        assert!(((p[0].dpowi(2) + p[1].dpowi(2)).sqrt() - 5.0).abs() < 1e-12);
    }
    let arc = &in_group(&curves, 2)[0];
    let (s, e) = ends(arc);
    assert!(close(s, ends(&a[0]).1, 1e-9) || close(s, ends(&a[0]).0, 1e-9));
    assert!((e[0] - 3.0).abs() < 1e-9, "the fillet ends on the line x=3");
}

#[test]
fn a_free_form_curve_is_trimmed_as_an_exact_piece_of_itself() {
    // y = x^2/10 as an exact quadratic Bezier on [0, 10], against the vertical line x=6.
    let cvs = [0.0, 0.0, 0.0, 1.0, 5.0, 0.0, 0.0, 1.0, 10.0, 10.0, 0.0, 1.0];
    let free = CurveData::new("FreeOne", 0, 2, 0, &[0.0, 0.0, 1.0, 1.0], &cvs).unwrap();
    let (mut d, _) = Drive::new(CommandId::Fillet, &[]);
    d.line("FreeOne");
    d.line("LineTwo");
    d.curve(free.clone());
    let r = d.curve(line_curve("LineTwo", 0, [6.0, -1.0, 0.0], [6.0, 9.0, 0.0]));
    assert_eq!(r.transition, Transition::Effect, "{}", r.message);
    let (_, _, curves) = d.effect(&r);
    let a = in_group(&curves, 0);
    assert_eq!((a.len(), a[0].kind, a[0].degree()), (1, KIND_NURBS, 2));
    let whole = free.nurbs().unwrap();
    for i in 0..=8 {
        let p = at(&a[0], f64::from(i) / 8.0);
        assert!(
            search(&whole, p, false).distance < 1e-12,
            "a piece of the curve itself"
        );
        assert!((p[1] - p[0] * p[0] / 10.0).abs() < 1e-12);
    }
    let arc = &in_group(&curves, 2)[0];
    assert!(close(ends(arc).0, ends(&a[0]).1, 1e-9) || close(ends(arc).0, ends(&a[0]).0, 1e-9));
}

#[test]
fn both_picks_on_one_polyline_round_its_corner_and_keep_one_curve() {
    let poly_cvs = [
        0.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0, 10.0, 10.0, 0.0, 1.0,
    ];
    let poly = CurveData::new("PolyOne", 0, 1, 0, &[0.0, 10.0, 20.0], &poly_cvs).unwrap();
    let (mut d, _) = Drive::new(CommandId::Fillet, &[]);
    d.line("Radius");
    d.line("2");
    d.input(Input::TextWithCursor("PolyOne", [5.0, 0.1, 0.0]))
        .unwrap();
    d.input(Input::TextWithCursor("PolyOne", [9.9, 5.0, 0.0]))
        .unwrap();
    for _ in 0..2 {
        d.curve(line_curve(
            "PolyOne",
            SEGMENT,
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
        ));
        d.curve(line_curve(
            "PolyOne",
            SEGMENT,
            [10.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
        ));
        let r = d.curve(poly.clone());
        if r.transition == Transition::Effect {
            let (names, row, curves) = d.effect(&r);
            assert_eq!(names[0], "PolyOne");
            assert_eq!(row, [f64::from(REPLACE), f64::from(KEEP), 0.0]);
            let chain = in_group(&curves, 0);
            assert_eq!(chain.len(), 3);
            assert!(close(ends(&chain[0]).0, [0.0, 0.0, 0.0], 0.0));
            assert!(close(ends(&chain[0]).1, [8.0, 0.0, 0.0], 1e-12));
            assert_eq!(chain[1].kind, KIND_ARC);
            assert!(close(ends(&chain[2]).0, [10.0, 2.0, 0.0], 1e-12));
            assert!(close(ends(&chain[2]).1, [10.0, 10.0, 0.0], 1e-12));
            let done = d.applied(&r, "PolyOne");
            assert_eq!(
                done.message,
                "Fillet: fillet R2 at the corner of segments 1 and 2 of PolyOne -> PolyOne"
            );
            return;
        }
    }
    panic!("no effect");
}

#[test]
fn a_picked_segment_of_a_joined_curve_is_filleted_and_the_curve_rebuilt_around_it() {
    // PolyOne's second segment (x=10, up) against LineTwo (y=8, from x=20 to x=0): R=1 at
    // (10, 8) trims the segment to end at y=7 and keeps the polyline one chain.
    let poly_cvs = [
        0.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0, 10.0, 10.0, 0.0, 1.0,
    ];
    let poly = CurveData::new("PolyOne", 0, 1, 0, &[0.0, 10.0, 20.0], &poly_cvs).unwrap();
    let (mut d, _) = Drive::new(CommandId::Fillet, &[]);
    d.input(Input::TextWithCursor("PolyOne", [10.0, 6.0, 0.0]))
        .unwrap();
    d.line("LineTwo");
    d.curve(line_curve(
        "PolyOne",
        SEGMENT,
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
    ));
    d.curve(line_curve(
        "PolyOne",
        SEGMENT,
        [10.0, 0.0, 0.0],
        [10.0, 10.0, 0.0],
    ));
    d.curve(poly);
    let r = d.curve(line_curve("LineTwo", 0, [20.0, 8.0, 0.0], [0.0, 8.0, 0.0]));
    assert_eq!(r.transition, Transition::Effect, "{}", r.message);
    let (_, _, curves) = d.effect(&r);
    let a = in_group(&curves, 0);
    assert_eq!(
        a.len(),
        2,
        "the untouched first segment and the trimmed second"
    );
    assert_eq!(
        a[0].kind, KIND_LINE,
        "an untouched line segment stays a line"
    );
    assert!(close(ends(&a[0]).0, [0.0, 0.0, 0.0], 0.0));
    assert!(close(ends(&a[1]).1, [10.0, 7.0, 0.0], 1e-12));
}

#[test]
fn chamfer_asks_both_distances_and_cuts_the_first_on_the_first_curve() {
    let (mut d, first) = Drive::new(CommandId::Chamfer, &[]);
    assert!(
        first.prompt.contains("( Distances=1,1 "),
        "{}",
        first.prompt
    );
    let r = d.line("Distances");
    assert!(
        r.prompt.starts_with("First chamfer distance <1.000>"),
        "{}",
        r.prompt
    );
    let r = d.line("-1");
    assert_eq!(r.message, "Chamfer: a distance cannot be negative");
    assert!(
        r.prompt.starts_with("First chamfer distance"),
        "{}",
        r.prompt
    );
    let r = d.line("2");
    assert!(
        r.prompt.starts_with("Second chamfer distance <2.000>"),
        "{}",
        r.prompt
    );
    let r = d.line("3");
    assert!(
        r.prompt.starts_with("Select first curve to chamfer"),
        "{}",
        r.prompt
    );
    assert!(r.prompt.contains("Distances=2,3"), "{}", r.prompt);
    let r = l_corner(&mut d);
    assert_eq!(
        r.effect.as_ref().unwrap().kind(),
        EffectKind::CreateChamferCurves
    );
    let (_, _, curves) = d.effect(&r);
    let cut = &in_group(&curves, 2)[0];
    assert_eq!(cut.kind, KIND_LINE);
    assert!(
        close(ends(cut).0, [2.0, 0.0, 0.0], 1e-12) && close(ends(cut).1, [0.0, 3.0, 0.0], 1e-12)
    );
    let done = d.applied(&r, "Curve 04");
    assert_eq!(
        done.message,
        "Chamfer: chamfer 2,3 -> Curve 04 (inputs trimmed)"
    );
    assert!(d
        .session
        .sticky_values()
        .contains(&("Distances", Value::Text("2,3".into()))));
}

#[test]
fn a_radius_too_large_for_the_lines_is_refused_with_the_measured_message() {
    let (mut d, _) = Drive::new(CommandId::Fillet, &[]);
    d.line("Radius");
    d.line("50");
    let r = l_corner(&mut d);
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(
        r.message,
        "Unable to fillet the curves. The fillet radius may be too big or the curves may not \
         be on the same plane near the fillet. (fillet radius 50.0 too large for this corner \
         (needs 50.0000 along each arm, have 10.0000))"
    );
}

#[test]
fn a_typed_radius_or_distances_is_remembered_even_when_cancelled() {
    let (mut d, _) = Drive::new(CommandId::Fillet, &[]);
    d.line("Radius");
    let r = d.line("3");
    assert_eq!(
        StickyStore::completed(&d.session, &r),
        Some((
            CommandId::Fillet,
            vec![
                ("Radius", Value::Number(3.0)),
                ("Join", Value::Bool(false)),
                ("Trim", Value::Bool(true)),
                ("ExtendArcsBy", Value::Text("Arc".into())),
                ("ExtendOtherCurvesBy", Value::Text("Line".into())),
            ]
        ))
    );
    let r = d.input(Input::Cancel).unwrap();
    assert_eq!(r.transition, Transition::Cancelled);
    let mut store = StickyStore::new();
    store.record(StickyStore::completed(&d.session, &r));
    let ctx = Context::default();
    let (fresh, first) = Session::new(CommandId::Fillet, 0, &ctx);
    let (_, first) = store.seed(fresh, first);
    assert!(first.prompt.contains("Radius=3"), "{}", first.prompt);
    let (mut c, _) = Drive::new(CommandId::Chamfer, &[]);
    c.line("Distances");
    c.line("2");
    let r = c.input(Input::Cancel).unwrap();
    assert_eq!(
        StickyStore::completed(&c.session, &r),
        Some((
            CommandId::Chamfer,
            vec![
                ("Distances", Value::Text("2,1".into())),
                ("Join", Value::Bool(false)),
                ("Trim", Value::Bool(true)),
                ("ExtendArcsBy", Value::Text("Arc".into())),
                ("ExtendOtherCurvesBy", Value::Text("Line".into())),
            ]
        ))
    );
}

/// MEASURED (live): Fillet's and Chamfer's ExtendArcsBy, Join, Trim and
/// ExtendOtherCurvesBy carry into the next run of the same command.
#[test]
fn every_fillet_and_chamfer_option_carries_into_the_next_run() {
    for command in [CommandId::Fillet, CommandId::Chamfer] {
        let (mut d, _) = Drive::new(command, &[]);
        for set in [
            "ExtendArcsBy=Line",
            "Join=Yes",
            "Trim=No",
            "ExtendOtherCurvesBy=Smooth",
        ] {
            d.line(set);
        }
        let r = d.input(Input::Cancel).unwrap();
        let mut store = StickyStore::new();
        store.record(StickyStore::completed(&d.session, &r));
        let (fresh, first) = Session::new(command, 0, &Context::default());
        let (_, first) = store.seed(fresh, first);
        for want in [
            "ExtendArcsBy=Line",
            "Join=Yes",
            "Trim=No",
            "ExtendOtherCurvesBy=Smooth",
        ] {
            assert!(first.prompt.contains(want), "{command:?}: {}", first.prompt);
        }
    }
}

#[test]
fn dynamic_yes_two_point_preview_equals_result_and_supports_all_step2_paths() {
    let (mut d, _) = Drive::new(CommandId::Fillet, &[]);
    let r = d.line("Dynamic=Yes");
    assert!(r.prompt.contains("Dynamic=Yes"), "{}", r.prompt);

    // Before both curves are picked/fed, no dynamic preview is active.
    d.line("LineA");
    assert!(d.session.dynamic_preview(Some([2.0, 0.0, 0.0])).is_none());

    // After both curves are chosen, host feeds curves and enters step 2 (Distance prompt).
    let r2 = d.line("LineB");
    assert_eq!(r2.transition, Transition::Prompt);
    assert_eq!(
        d.role(),
        (ROLE_CURVES, 0, vec!["LineA".into(), "LineB".into()])
    );
    assert_eq!(d.input(Input::Text("2")), Err(Error::Unsupported));
    d.curve(line_curve("LineA", 0, [10.0, 0.0, 0.0], [0.0, 0.0, 0.0]));
    let r_step2 = d.curve(line_curve("LineB", 0, [0.0, 0.0, 0.0], [0.0, 10.0, 0.0]));
    assert_eq!(r_step2.transition, Transition::Prompt);
    assert!(
        r_step2
            .prompt
            .starts_with("Specify fillet radius, or pick two points <1.000>"),
        "{}",
        r_step2.prompt
    );

    // Before first radius point, typed/default Radius=1 previews even with cursor=None.
    let initial_wires = d.session.dynamic_preview(None).expect("preview active");
    assert_eq!(initial_wires.len(), 3);
    assert_eq!(initial_wires[0].len(), 65);
    for p in &initial_wires[0] {
        let dist_c = ((p[0] - 1.0).dpowi(2) + (p[1] - 1.0).dpowi(2) + p[2].dpowi(2)).sqrt();
        assert!((dist_c - 1.0).abs() < 1e-9, "dist={dist_c}");
    }

    // First radius point via Input::Point([1,1,0]) switches to second-point prompt.
    let r_p1 = d.input(Input::Point([1.0, 1.0, 0.0])).unwrap();
    assert_eq!(r_p1.transition, Transition::Prompt);
    assert!(
        r_p1.prompt.starts_with("Second point for radius"),
        "{}",
        r_p1.prompt
    );
    assert_eq!(d.session.preview_points().unwrap(), vec![[1.0, 1.0, 0.0]]);

    // Coincident cursor gives empty preview without ending command; (3.5,1,0) gives R=2.5.
    assert!(d
        .session
        .dynamic_preview(Some([1.0, 1.0, 0.0]))
        .unwrap()
        .is_empty());
    let wires = d
        .session
        .dynamic_preview(Some([3.5, 1.0, 0.0]))
        .expect("preview wires");
    assert_eq!(wires.len(), 3);
    assert_eq!(wires[0].len(), 65);
    for p in &wires[0] {
        let dist_c = ((p[0] - 2.5).dpowi(2) + (p[1] - 2.5).dpowi(2) + p[2].dpowi(2)).sqrt();
        assert!((dist_c - 2.5).abs() < 1e-9, "preview R=2.5, got {dist_c}");
    }
    assert!(close(wires[0][0], [2.5, 0.0, 0.0], 1e-9));
    assert!(close(wires[0][64], [0.0, 2.5, 0.0], 1e-9));

    // Zero-distance second pick is refused and stays at second-point prompt.
    let r_zero = d.input(Input::Point([1.0, 1.0, 0.0])).unwrap();
    assert_eq!(r_zero.message, "Fillet: the radius must be positive");
    assert_eq!(r_zero.transition, Transition::Prompt);

    // Oversized cursor radius produces empty preview without breaking the session.
    assert!(d
        .session
        .dynamic_preview(Some([51.0, 1.0, 0.0]))
        .unwrap()
        .is_empty());

    // Second point (3.5,1,0) commits exact R=2.5 NURBS arc matching the preview.
    let r_done = d.input(Input::Point([3.5, 1.0, 0.0])).unwrap();
    assert_eq!(r_done.transition, Transition::Effect, "{}", r_done.message);
    let (_, _, curves) = d.effect(&r_done);
    let arc = &in_group(&curves, 2)[0];
    assert_eq!(
        (arc.kind, arc.degree(), arc.rational()),
        (KIND_ARC, 2, true)
    );
    assert!(close(ends(arc).0, [2.5, 0.0, 0.0], 1e-12));
    assert!(close(ends(arc).1, [0.0, 2.5, 0.0], 1e-12));
    for i in 0..=8 {
        let p = at(arc, f64::from(i) / 8.0);
        let r = ((p[0] - 2.5).dpowi(2) + (p[1] - 2.5).dpowi(2)).sqrt();
        assert!((r - 2.5).abs() < 1e-12, "exact R=2.5, got {r}");
    }
    let done = d.applied(&r_done, "Curve 03");
    assert_eq!(done.transition, Transition::Done);
    assert_eq!(
        done.message,
        "Fillet: fillet R2.5 -> Curve 03 (inputs trimmed)"
    );
}

#[test]
fn dynamic_yes_typed_radius_option_trim_no_enter_toggle_no_and_cancel() {
    // 1) Dynamic=Yes + Trim=No + Radius=2 -> 1-row arc preview, bare number 2.25 commits R=2.25.
    let (mut d, _) = Drive::new(CommandId::Fillet, &[]);
    d.line("Dynamic=Yes");
    d.line("Trim=No");
    d.line("Radius=2");
    d.line("LineA");
    d.line("LineB");
    d.curve(line_curve("LineA", 0, [10.0, 0.0, 0.0], [0.0, 0.0, 0.0]));
    let r2 = d.curve(line_curve("LineB", 0, [0.0, 0.0, 0.0], [0.0, 10.0, 0.0]));
    assert!(
        r2.prompt
            .starts_with("Specify fillet radius, or pick two points <2.000>"),
        "{}",
        r2.prompt
    );
    let wires = d.session.dynamic_preview(Some([9.0, 9.0, 0.0])).unwrap();
    assert_eq!(wires.len(), 1, "Trim=No emits only the arc row");
    for p in &wires[0] {
        let dist_c = ((p[0] - 2.0).dpowi(2) + (p[1] - 2.0).dpowi(2)).sqrt();
        assert!((dist_c - 2.0).abs() < 1e-9);
    }
    let r_neg = d.line("-0.5");
    assert_eq!(r_neg.message, "Fillet: the radius must be positive");
    assert_eq!(r_neg.transition, Transition::Prompt);
    let r_num = d.line("2.25");
    assert_eq!(r_num.transition, Transition::Effect, "{}", r_num.message);
    let (_, _, curves) = d.effect(&r_num);
    let arc = &in_group(&curves, 2)[0];
    assert!(close(ends(arc).0, [2.25, 0.0, 0.0], 1e-12));
    assert!(close(ends(arc).1, [0.0, 2.25, 0.0], 1e-12));

    // 2) Enter at step 2 before picking point 1 accepts current Radius=3.
    let (mut d2, _) = Drive::new(CommandId::Fillet, &[]);
    d2.line("Dynamic=Yes");
    d2.line("LineA");
    d2.line("LineB");
    d2.curve(line_curve("LineA", 0, [10.0, 0.0, 0.0], [0.0, 0.0, 0.0]));
    d2.curve(line_curve("LineB", 0, [0.0, 0.0, 0.0], [0.0, 10.0, 0.0]));
    let r_opt = d2.line("Radius=3");
    assert!(r_opt.prompt.contains("<3.000>"), "{}", r_opt.prompt);
    let r_enter = d2.input(Input::Enter).unwrap();
    assert_eq!(
        r_enter.transition,
        Transition::Effect,
        "{}",
        r_enter.message
    );
    let (_, _, curves2) = d2.effect(&r_enter);
    assert!(close(
        ends(&in_group(&curves2, 2)[0]).0,
        [3.0, 0.0, 0.0],
        1e-12
    ));

    // 3) Toggling Dynamic=No at step 2 (even after first point) commits with Radius=1.75.
    let (mut d3, _) = Drive::new(CommandId::Fillet, &[]);
    d3.line("Dynamic=Yes");
    d3.line("Radius=1.75");
    d3.line("LineA");
    d3.line("LineB");
    d3.curve(line_curve("LineA", 0, [10.0, 0.0, 0.0], [0.0, 0.0, 0.0]));
    d3.curve(line_curve("LineB", 0, [0.0, 0.0, 0.0], [0.0, 10.0, 0.0]));
    d3.line("0,0,0");
    let r_off = d3.line("Dynamic=No");
    assert_eq!(r_off.transition, Transition::Effect, "{}", r_off.message);
    let (_, _, curves3) = d3.effect(&r_off);
    assert!(close(
        ends(&in_group(&curves3, 2)[0]).0,
        [1.75, 0.0, 0.0],
        1e-12
    ));

    // 4) Empty Enter after picking first radius point cancels cleanly.
    let (mut d4, _) = Drive::new(CommandId::Fillet, &[]);
    d4.line("Dynamic=Yes");
    d4.line("LineA");
    d4.line("LineB");
    d4.curve(line_curve("LineA", 0, [10.0, 0.0, 0.0], [0.0, 0.0, 0.0]));
    d4.curve(line_curve("LineB", 0, [0.0, 0.0, 0.0], [0.0, 10.0, 0.0]));
    d4.line("0,0,0");
    let r_cancel = d4.input(Input::Enter).unwrap();
    assert_eq!(r_cancel.transition, Transition::Cancelled);
    assert_eq!(r_cancel.message, "Fillet cancelled");
}

/// Drive one corner to its effect; the answer and its curves.
fn corner(command: CommandId, options: &[&str], a: CurveData, b: CurveData) -> (Drive, Reply) {
    let (mut d, _) = Drive::new(command, &[]);
    for o in options {
        d.line(o);
    }
    d.line(&a.name.clone());
    d.line(&b.name.clone());
    d.curve(a);
    let r = d.curve(b);
    (d, r)
}

fn on_circle(c: &OutputCurve, centre: P3, r: f64) -> bool {
    (0..=8).all(|i| {
        let p = at(c, f64::from(i) / 8.0);
        let d = ((p[0] - centre[0]).dpowi(2) + (p[1] - centre[1]).dpowi(2)).sqrt();
        (d - r).abs() < 1e-9
    })
}

/// The clockwise quarter circle: `quarter` run from its end to its start.
fn quarter_back(name: &str, r: f64) -> CurveData {
    let w = FRAC_1_SQRT_2;
    let points = [
        [0.0, r, 0.0, 1.0],
        [r * w, r * w, 0.0, w],
        [r, 0.0, 0.0, 1.0],
    ];
    let cvs = points.concat();
    CurveData::new(name, CURVE_KIND_ARC, 2, 1, &[0.0, 0.0, 1.0, 1.0], &cvs).unwrap()
}

#[test]
fn extend_arcs_by_line_runs_the_arc_on_along_its_tangent_from_either_end() {
    // The quarter circle r=10 ends at (0, 10) heading along -X, so its tangent line y=10 meets
    // the line x=-5 at (-5, 10). R=1 there: centre (-4, 11), tangent points (-4, 10), (-5, 11).
    let up = || line_curve("LineB", 0, [-5.0, 20.0, 0.0], [-5.0, 30.0, 0.0]);
    for back in [false, true] {
        let arc = || {
            if back {
                quarter_back("ArcA", 10.0)
            } else {
                quarter("ArcA", [0.0; 3], 10.0)
            }
        };
        let check = |curves: &[OutputCurve]| {
            let a = in_group(curves, 0);
            assert_eq!(a.len(), 2, "the whole arc and one line");
            let (whole, ext) = if back { (&a[1], &a[0]) } else { (&a[0], &a[1]) };
            assert_eq!((whole.kind, ext.kind), (KIND_ARC, KIND_LINE));
            assert!(on_circle(whole, [0.0; 3], 10.0));
            let (s, e) = ends(ext);
            let (near, far) = if back { (e, s) } else { (s, e) };
            assert!(close(near, [0.0, 10.0, 0.0], 1e-9), "{near:?}");
            assert!(close(far, [-4.0, 10.0, 0.0], 1e-9), "{far:?}");
            let (s, e) = ends(&in_group(curves, 1)[0]);
            assert!(
                close(s, [-5.0, 11.0, 0.0], 1e-9) && close(e, [-5.0, 30.0, 0.0], 1e-9),
                "{s:?} {e:?}"
            );
        };
        let (d, r) = corner(CommandId::Fillet, &["ExtendArcsBy=Line"], arc(), up());
        assert_eq!(r.transition, Transition::Effect, "{}", r.message);
        let (_, _, curves) = d.effect(&r);
        check(&curves);
        let c = &in_group(&curves, 2)[0];
        assert!(on_circle(c, [-4.0, 11.0, 0.0], 1.0));
        assert!(close(ends(c).0, [-4.0, 10.0, 0.0], 1e-9));
        assert!(close(ends(c).1, [-5.0, 11.0, 0.0], 1e-9));
        // Chamfer 1,1 cuts the same two points off the virtual corner (-5, 10).
        let (d, r) = corner(CommandId::Chamfer, &["ExtendArcsBy=Line"], arc(), up());
        assert_eq!(r.transition, Transition::Effect, "{}", r.message);
        let (_, _, curves) = d.effect(&r);
        check(&curves);
        let c = &in_group(&curves, 2)[0];
        assert_eq!(c.kind, KIND_LINE);
        assert!(close(ends(c).0, [-4.0, 10.0, 0.0], 1e-9));
        assert!(close(ends(c).1, [-5.0, 11.0, 0.0], 1e-9));
    }
}

#[test]
fn extend_arcs_by_arc_runs_the_arc_on_along_its_circle_or_refuses() {
    // R=3 outside the circle r=10 and right of the line x=-8: the centre is 13 from the origin
    // at x=-5, so (-5, 12) (a 5-12-13 triangle). It touches the line at (-8, 12) and the circle
    // at (-5, 12) * 10/13, past the arc's own end (0, 10).
    let touch = [-50.0 / 13.0, 120.0 / 13.0, 0.0];
    let (d, r) = corner(
        CommandId::Fillet,
        &["Radius=3"],
        quarter("ArcA", [0.0; 3], 10.0),
        line_curve("LineB", 0, [-8.0, 8.0, 0.0], [-8.0, 30.0, 0.0]),
    );
    assert_eq!(r.transition, Transition::Effect, "{}", r.message);
    let (_, _, curves) = d.effect(&r);
    let a = in_group(&curves, 0);
    assert_eq!((a.len(), a[0].kind), (1, KIND_ARC), "still one exact arc");
    assert!(on_circle(&a[0], [0.0; 3], 10.0));
    assert!(close(ends(&a[0]).0, [10.0, 0.0, 0.0], 1e-9));
    assert!(
        close(ends(&a[0]).1, touch, 1e-9),
        "{:?} {touch:?}",
        ends(&a[0])
    );
    assert!(at(&a[0], 0.5)[1] > 0.0, "the short way round, not the rest");
    let c = &in_group(&curves, 2)[0];
    assert!(on_circle(c, [-5.0, 12.0, 0.0], 3.0));
    assert!(close(ends(c).1, [-8.0, 12.0, 0.0], 1e-9));
    assert!(close(
        ends(&in_group(&curves, 1)[0]).0,
        [-8.0, 12.0, 0.0],
        1e-9
    ));
    // The circle never reaches x=-12, so there is no corner; its tangent line y=10 does.
    let far = |options: &[&str]| {
        corner(
            CommandId::Fillet,
            options,
            quarter("ArcA", [0.0; 3], 10.0),
            line_curve("LineB", 0, [-12.0, 20.0, 0.0], [-12.0, 30.0, 0.0]),
        )
    };
    let (_, r) = far(&[]);
    assert_eq!(r.transition, Transition::Cancelled, "{}", r.message);
    assert!(
        r.message.starts_with("Unable to fillet the curves."),
        "{}",
        r.message
    );
    let (d, r) = far(&["ExtendArcsBy=Line"]);
    assert_eq!(r.transition, Transition::Effect, "{}", r.message);
    let (_, _, curves) = d.effect(&r);
    assert!(on_circle(&in_group(&curves, 2)[0], [-11.0, 11.0, 0.0], 1.0));
}

/// The cubic (0,3) (1,3) (2,0) (4,0): it ends at (4, 0) heading along +X, where its
/// derivatives are 3(2, 0) and 6(1, 3), so its curvature there is |6*18| / 6^3 = 1/2.
fn cubic(name: &str) -> CurveData {
    let cvs = [
        0.0, 3.0, 0.0, 1.0, //
        1.0, 3.0, 0.0, 1.0, //
        2.0, 0.0, 0.0, 1.0, //
        4.0, 0.0, 0.0, 1.0,
    ];
    CurveData::new(name, 0, 3, 0, &[0.0, 0.0, 0.0, 1.0, 1.0, 1.0], &cvs).unwrap()
}

#[test]
fn a_free_form_curve_is_extended_by_its_tangent_line_or_smoothly() {
    // The tangent line y=0 meets the line x=7 at (7, 0). R=1: centre (6, 1), tangent points
    // (6, 0) and (7, 1). Chamfer 1,2: (6, 0) and (7, 2).
    let up = || line_curve("LineB", 0, [7.0, 0.0, 0.0], [7.0, 10.0, 0.0]);
    let extended = |curves: &[OutputCurve]| {
        let a = in_group(curves, 0);
        assert_eq!(a.len(), 2, "the curve itself and its extension");
        assert_eq!(
            a[0].data.as_ref().unwrap().cvs,
            cubic("FreeA").cvs,
            "the curve is not rebuilt"
        );
        a[1].clone()
    };
    let (d, r) = corner(CommandId::Fillet, &[], cubic("FreeA"), up());
    assert_eq!(r.transition, Transition::Effect, "{}", r.message);
    let (_, _, curves) = d.effect(&r);
    let ext = extended(&curves);
    assert_eq!(ext.kind, KIND_LINE);
    assert!(close(ends(&ext).0, [4.0, 0.0, 0.0], 1e-12));
    assert!(
        close(ends(&ext).1, [6.0, 0.0, 0.0], 1e-6),
        "{:?}",
        ends(&ext)
    );
    let c = &in_group(&curves, 2)[0];
    assert!(close(ends(c).0, [6.0, 0.0, 0.0], 1e-6) && close(ends(c).1, [7.0, 1.0, 0.0], 1e-6));
    let b = ends(&in_group(&curves, 1)[0]);
    assert!(close(b.0, [7.0, 1.0, 0.0], 1e-6) && close(b.1, [7.0, 10.0, 0.0], 1e-12));

    let (d, r) = corner(
        CommandId::Chamfer,
        &["Distances", "1", "2"],
        cubic("FreeA"),
        up(),
    );
    assert_eq!(r.transition, Transition::Effect, "{}", r.message);
    let (_, _, curves) = d.effect(&r);
    assert_eq!(extended(&curves).kind, KIND_LINE);
    let c = &in_group(&curves, 2)[0];
    assert!(
        close(ends(c).0, [6.0, 0.0, 0.0], 1e-6) && close(ends(c).1, [7.0, 2.0, 0.0], 1e-6),
        "{:?}",
        ends(c)
    );

    // Smooth: one cubic that leaves (4, 0) along +X with the same curvature, 1/2.
    for (command, options) in [
        (
            CommandId::Fillet,
            vec!["ExtendOtherCurvesBy=Smooth", "Radius=0.5"],
        ),
        (CommandId::Chamfer, vec!["ExtendOtherCurvesBy=Smooth"]),
    ] {
        let (d, r) = corner(command, &options, cubic("FreeA"), up());
        assert_eq!(r.transition, Transition::Effect, "{}", r.message);
        let (_, _, curves) = d.effect(&r);
        let ext = extended(&curves);
        assert_eq!(
            (ext.kind, ext.degree(), ext.rational()),
            (KIND_NURBS, 3, false)
        );
        let q = &ext.data.as_ref().unwrap().cvs;
        assert!(close([q[0], q[1], q[2]], [4.0, 0.0, 0.0], 1e-12));
        let (h, rise) = (q[4] - q[0], q[5] - q[1]);
        assert!(h > 0.0 && rise.abs() < 1e-12, "it leaves along +X");
        // Curvature of a cubic Bezier at its start: 2/3 * (second CV's height) / h^2.
        let k = 2.0 / 3.0 * (q[9] - q[5]).abs() / (h * h);
        assert!((k - 0.5).abs() < 1e-9, "curvature {k}");
        let c = &in_group(&curves, 2)[0];
        assert!(
            close(ends(&ext).1, ends(c).0, 1e-6),
            "the corner starts there"
        );
        assert!((ends(c).1[0] - 7.0).abs() < 1e-6, "and ends on x=7");
    }
}

#[test]
fn the_dynamic_fillet_is_drawn_through_the_shared_preview_curves() {
    let (mut d, _) = Drive::new(CommandId::Fillet, &[]);
    let look = |s: &Session, at: P3| s.set_preview_cursor(at).unwrap().preview_curves();
    assert!(look(&d.session, [3.5, 1.0, 0.0]).is_empty(), "Dynamic=No");
    d.line("Dynamic=Yes");
    assert!(
        look(&d.session, [3.5, 1.0, 0.0]).is_empty(),
        "nothing picked"
    );
    l_corner(&mut d);
    d.input(Input::Point([1.0, 1.0, 0.0])).unwrap();
    // The cursor is 2.5 from the first radius point: tangent points (2.5, 0) and (0, 2.5).
    let c = look(&d.session, [3.5, 1.0, 0.0]);
    assert_eq!(c.len(), 3, "the arc and both trimmed lines");
    assert!(close(ends(&c[0]).0, [2.5, 0.0, 0.0], 1e-9));
    assert!(close(ends(&c[0]).1, [0.0, 2.5, 0.0], 1e-9));
    assert!(close(ends(&c[1]).1, [2.5, 0.0, 0.0], 1e-9));
    assert!(close(ends(&c[2]).0, [0.0, 2.5, 0.0], 1e-9));
    assert_eq!(
        d.session.set_preview_cursor([f64::NAN, 0.0, 0.0]).err(),
        Some(Error::Malformed)
    );
}
