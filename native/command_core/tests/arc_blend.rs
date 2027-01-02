//! Independent traces for the native `ArcBlend`: the option surface, the end-selection
//! and travel rules, the exact two-arc output (rational degree-2 arcs, G1 with the inputs
//! and with each other), the Trim/Join layouts and the refusals. Expected values are
//! closed forms (corner bisectors, circumradii), never the code under test.
use narwhal_command_core::arc_blend::{
    AB_PLANNED, AB_SUBCRV_ACTIVE, AB_SUBCRV_FIRST, ADD_BLEND, ADD_BLEND2, DELETE, KEEP, REPLACE,
    ROLE_ADJUST, ROLE_CURVES, ROLE_FIRST, ROLE_SECOND, ROLE_SUBCRV,
};
use narwhal_command_core::curve_input::{
    CurveData, CURVE_CLOSED, CURVE_MISSING, CURVE_NOT_A_CURVE,
};
use narwhal_command_core::curve_output::{OutputCurve, JOIN_JOINED, KIND_ARC, KIND_LINE};
use narwhal_command_core::engine::{CommandId, Error, Input, Outcome, Reply, Session, Transition};
use narwhal_command_core::protocol::{CPlane, Context};
use narwhal_pure_core::detmath::DetMath;
use std::f64::consts::{FRAC_1_SQRT_2, PI};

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

    fn enter(&mut self) -> Reply {
        self.input(Input::Enter).unwrap()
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

    fn role(&self) -> (u32, usize, Vec<String>, u32) {
        let s = self.session.divide_state().unwrap();
        (s.role, s.curve_count, s.names, s.flags)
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

    /// Select both curves by name, feed both curves' exact data, return the plan reply.
    fn choose_and_feed(&mut self, ca: CurveData, cb: CurveData) -> Reply {
        let (na, nb) = (ca.name.clone(), cb.name.clone());
        let r1 = self.line(&na);
        assert_eq!(r1.transition, Transition::Prompt, "{na}: {r1:?}");
        let r2 = self.line(&nb);
        assert_eq!(r2.transition, Transition::Prompt, "{nb}: {r2:?}");
        self.curve(ca);
        self.curve(cb)
    }
}

fn line_curve(name: &str, flags: u32, a: P3, b: P3) -> CurveData {
    let len = dist(a, b);
    let cvs = [a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0];
    CurveData::new(name, flags, 1, 0, &[0.0, len], &cvs).unwrap()
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn dist(a: P3, b: P3) -> f64 {
    norm(sub(a, b))
}
fn unit(a: P3) -> P3 {
    let l = norm(a);
    [a[0] / l, a[1] / l, a[2] / l]
}

fn close(a: P3, b: P3, tol: f64) -> bool {
    (0..3).all(|i| (a[i] - b[i]).abs() <= tol)
}

/// The curve's two endpoints.
fn ends(c: &OutputCurve) -> (P3, P3) {
    let n = c.data.as_ref().unwrap().nurbs().unwrap();
    let (t0, t1) = n.domain();
    (n.point(t0), n.point(t1))
}

/// The unit tangent at the curve's start (`at_start`) or end.
fn tangent(c: &OutputCurve, at_start: bool) -> P3 {
    let n = c.data.as_ref().unwrap().nurbs().unwrap();
    let (t0, t1) = n.domain();
    let [_p, d] = n.point_and_tangent(if at_start { t0 } else { t1 });
    unit(d)
}

/// The point at half the curve's parameter span (on the curve for an arc).
fn middle(c: &OutputCurve) -> P3 {
    let n = c.data.as_ref().unwrap().nurbs().unwrap();
    let (t0, t1) = n.domain();
    n.point(0.5 * (t0 + t1))
}

/// The circumcentre and circumradius of three points on one circle (closed form).
fn circle_of(a: P3, b: P3, c: P3) -> (P3, f64) {
    let (u, v) = (sub(b, a), sub(c, a));
    let n = cross(u, v);
    let nn = dot(n, n);
    assert!(nn > 1e-18, "degenerate circle");
    let w = [
        dot(u, u) * v[0] - dot(v, v) * u[0],
        dot(u, u) * v[1] - dot(v, v) * u[1],
        dot(u, u) * v[2] - dot(v, v) * u[2],
    ];
    let k = cross(w, n);
    let o = [
        a[0] + k[0] / (2.0 * nn),
        a[1] + k[1] / (2.0 * nn),
        a[2] + k[2] / (2.0 * nn),
    ];
    (o, dist(o, a))
}

/// One arc's exact circle (centre, radius) from three of its own points.
fn arc_circle(c: &OutputCurve) -> (P3, f64) {
    let (s, e) = ends(c);
    circle_of(s, middle(c), e)
}

/// One arc's sweep from its chord and radius (every test arc turns less than a half turn).
fn sweep_of(c: &OutputCurve) -> f64 {
    let (s, e) = ends(c);
    let (_, r) = arc_circle(c);
    2.0 * (dist(s, e) / (2.0 * r)).dasin()
}

fn arc_length(c: &OutputCurve) -> f64 {
    let (_, r) = arc_circle(c);
    r * sweep_of(c)
}

// --- geometry ---------------------------------------------------------------------------

/// The right-angle corner: curve 1 ends at the origin travelling -x, curve 2 leaves the
/// origin travelling +y. extent = 2.5; the equal-radii blend is the split circle of
/// radius 2.5 about (2.5, 2.5), symmetrically split at 45 degrees.
fn corner_curves() -> (CurveData, CurveData) {
    (
        line_curve("Curve 1", 0, [10.0, 0.0, 0.0], [0.0, 0.0, 0.0]),
        line_curve("Curve 2", 0, [0.0, 0.0, 0.0], [0.0, 10.0, 0.0]),
    )
}
const QM: f64 = 2.5 * (1.0 - FRAC_1_SQRT_2); // 2.5 - 2.5/sqrt 2
const Q1: P3 = [2.5, 0.0, 0.0];
const Q2: P3 = [0.0, 2.5, 0.0];
const QM_PT: P3 = [QM, QM, 0.0];

/// The 60-degree corner with end offset w = (3.375, 1.2165) after the extent: a
/// RadiusDifference of +/-0.5 has one genuine solution each way.
fn corner60_curves() -> (CurveData, CurveData) {
    let d = 60.0_f64.to_radians();
    (
        line_curve("Curve 1", 0, [-2.0, 0.0, 0.0], [-1.0, 0.0, 0.0]),
        line_curve(
            "Curve 2",
            0,
            [2.0, 1.0, 0.0],
            [2.0 + 2.0 * d.dcos(), 1.0 + 2.0 * d.dsin(), 0.0],
        ),
    )
}

/// The 100-degree corner whose RadiusDifference=0.5 admits three blends (probe-measured
/// against the solver's closure): the shortest and the longest differ.
fn corner100_curves() -> (CurveData, CurveData) {
    let d = 100.0_f64.to_radians();
    (
        line_curve("Curve 1", 0, [-2.0, 0.0, 0.0], [0.0, 0.0, 0.0]),
        line_curve(
            "Curve 2",
            0,
            [1.0, 1.0, 0.0],
            [1.0 + 6.0 * d.dcos(), 1.0 + 6.0 * d.dsin(), 0.0],
        ),
    )
}

// --- tests --------------------------------------------------------------------------------

#[test]
fn prompts_and_the_documented_option_surface() {
    // Spec acceptance test 1: AlternateSolution, RadiusDifference, Trim, Join and the
    // SubCrv token are all accepted by the parser.
    let (mut d, reply) = Drive::new(CommandId::ArcBlend, &[]);
    assert_eq!(reply.transition, Transition::Prompt);
    assert!(
        reply
            .prompt
            .starts_with("Select the first curve near the end you want to blend"),
        "{:?}",
        reply.prompt
    );
    let r = d.line("AlternateSolution");
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(r.message, "AlternateSolution=Yes");
    let r = d.line("RadiusDifference");
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(r.prompt, "RadiusDifference:");
    let r = d.line("0.5");
    assert_eq!(r.message, "RadiusDifference=0.5");
    let r = d.line("Trim=No");
    assert_eq!(r.message, "Trim=No");
    let r = d.line("Join=Yes");
    assert_eq!(r.message, "Join=Yes");
    let (role, _, _, flags) = d.role();
    assert_eq!(role, ROLE_FIRST);
    assert_eq!(flags & AB_SUBCRV_ACTIVE, 0);
    // SubCrv starts the picker; Enter aborts it cleanly.
    let r = d.line("SubCrv");
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(d.role().0, ROLE_SUBCRV);
    let r = d.enter();
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(d.role().0, ROLE_FIRST);
    // The second prompt shows while its curve is still being chosen; after it, the
    // adjust step's prompt.
    let r = d.line("Curve 1");
    assert!(
        r.prompt
            .starts_with("Select the second curve near the end you want to blend"),
        "{:?}",
        r.prompt
    );
    let r = d.line("Curve 2");
    assert!(
        r.prompt
            .starts_with("Radius difference <0> ( AlternateSolution="),
        "{:?}",
        r.prompt
    );
}

#[test]
fn the_adjust_prompt_lists_alternate_trim_and_join() {
    let (ca, cb) = corner_curves();
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    d.choose_and_feed(ca, cb);
    let prompt = d.session.protocol().prompt();
    assert!(
        prompt.starts_with("Radius difference <0>")
            && prompt.contains("AlternateSolution=No")
            && prompt.contains("Trim=Yes")
            && prompt.contains("Join=No")
            && !prompt.contains("SubCrv"),
        "{prompt:?}"
    );
    // A listed option is taken by its prefix at the adjust step.
    let r = d.line("J");
    assert_eq!(r.transition, Transition::Prompt, "{:?}", r.message);
    assert!(
        d.session.protocol().prompt().contains("Join=Yes"),
        "{:?}",
        d.session.protocol().prompt()
    );
}

#[test]
fn basic_blend_is_two_exact_tangent_arcs_and_trims_the_inputs() {
    // Spec acceptance tests 2, 3, 6 and 10: two arcs between the curves, equal radii in
    // the type-zero case, the inputs trimmed, and the arcs exact rational quadratics.
    let (ca, cb) = corner_curves();
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    let plan = d.choose_and_feed(ca, cb);
    assert_eq!(plan.transition, Transition::Prompt);
    assert!(
        plan.message.contains("two arcs of radius 2.5"),
        "{:?}",
        plan.message
    );
    assert_eq!(d.role().0, ROLE_ADJUST);
    assert!(d.role().3 & AB_PLANNED != 0);
    let go = d.enter();
    assert_eq!(go.transition, Transition::Effect);
    let (names, row, curves) = d.effect(&go);
    assert_eq!(names, ["Curve 1", "Curve 2"]);
    // OURS default layout: both inputs replaced, both arcs new objects.
    assert_eq!(
        row,
        [
            f64::from(REPLACE),
            f64::from(REPLACE),
            f64::from(ADD_BLEND | ADD_BLEND2)
        ]
    );
    assert_eq!(curves.len(), 4);
    let (p1, p2, a1, a2) = (&curves[0], &curves[1], &curves[2], &curves[3]);
    assert_eq!((p1.group, p2.group, a1.group, a2.group), (0, 1, 2, 3));
    // The trimmed pieces keep their class and run to the tangent points.
    assert_eq!((p1.kind, p2.kind), (KIND_LINE, KIND_LINE));
    assert!(close(ends(p1).0, [10.0, 0.0, 0.0], 1e-9));
    assert!(close(ends(p1).1, Q1, 1e-9));
    assert!(close(ends(p2).0, Q2, 1e-9));
    assert!(close(ends(p2).1, [0.0, 10.0, 0.0], 1e-9));
    // The two arcs form one G1 chain Q1 -> QM -> Q2.
    assert_eq!((a1.kind, a2.kind), (KIND_ARC, KIND_ARC));
    assert!(close(ends(a1).0, Q1, 1e-9));
    assert!(close(ends(a1).1, QM_PT, 1e-9));
    assert!(close(ends(a2).0, QM_PT, 1e-9));
    assert!(close(ends(a2).1, Q2, 1e-9));
    // Tangency with the inputs: the arc leaves Q1 along curve 1's travel (-x) and
    // arrives at Q2 along curve 2's travel (+y).
    assert!(close(tangent(a1, true), [-1.0, 0.0, 0.0], 1e-9));
    assert!(close(tangent(a2, false), [0.0, 1.0, 0.0], 1e-9));
    // G1 at QM: both arcs share the tangent there, 45 degrees between the two travels.
    let t = tangent(a1, false);
    assert!(close(t, tangent(a2, true), 1e-9));
    assert!(close(t, [-FRAC_1_SQRT_2, FRAC_1_SQRT_2, 0.0], 1e-9));
    // Spec acceptance test 3: the type-zero case makes the radii equal -- and here the
    // exact split circle of radius 2.5 about (2.5, 2.5), each arc 45 degrees.
    let (o1, r1) = arc_circle(a1);
    let (o2, r2) = arc_circle(a2);
    assert!((r1 - 2.5).abs() < 1e-9, "r1={r1}");
    assert!((r2 - 2.5).abs() < 1e-9, "r2={r2}");
    assert!(close(o1, [2.5, 2.5, 0.0], 1e-9));
    assert!(close(o2, o1, 1e-9));
    assert!((sweep_of(a1) - PI / 4.0).abs() < 1e-9);
    assert!((sweep_of(a2) - PI / 4.0).abs() < 1e-9);
    // Spec acceptance test 10: exact rational degree-2 arcs, never a polygon: the
    // midpoint weight of a 45-degree arc is cos(pi/8).
    for a in [a1, a2] {
        assert!(a.rational());
        assert_eq!(a.degree(), 2);
        let d = a.data.as_ref().unwrap();
        assert_eq!(d.cvs.len(), 12);
        assert_eq!(d.knots.len(), 4);
        let w = d.cvs[7];
        assert!((w - (PI / 8.0).dcos()).abs() < 1e-9, "weight={w}");
    }
    // The applied message names the first blend object.
    let done = d.applied(&go, "ArcBlend 01");
    assert_eq!(done.transition, Transition::Done);
    assert_eq!(
        done.message,
        "ArcBlend: two-arc blend -> ArcBlend 01 (inputs trimmed)"
    );
}

#[test]
fn radius_difference_sign_and_s_shape() {
    // Spec acceptance test 4: a positive difference makes the FIRST radius bigger, a
    // negative one smaller; the geometry here yields the S-shaped blend.
    let (ca, cb) = corner60_curves();
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    d.line("RadiusDifference=0.5");
    let plan = d.choose_and_feed(ca, cb);
    assert_eq!(plan.transition, Transition::Prompt, "{:?}", plan.message);
    let go = d.enter();
    let (_names, row, curves) = d.effect(&go);
    assert_eq!(row[2], f64::from(ADD_BLEND | ADD_BLEND2));
    let r1 = arc_circle(&curves[2]).1;
    let r2 = arc_circle(&curves[3]).1;
    assert!((r1 - r2 - 0.5).abs() < 1e-9, "r1={r1} r2={r2}");
    assert!(r1 > r2);
    // S-shaped: the two centres lie on OPPOSITE sides of the Q1->Q2 chord.
    let q1 = ends(&curves[2]).0;
    let q2 = ends(&curves[3]).1;
    let n = unit(cross(tangent(&curves[2], true), tangent(&curves[3], false)));
    let side = |o: P3| dot(cross(sub(o, q1), sub(q2, q1)), n);
    let (o1, _) = arc_circle(&curves[2]);
    let (o2, _) = arc_circle(&curves[3]);
    assert!(side(o1) * side(o2) < 0.0, "o1={o1:?} o2={o2:?}");

    // Negative: the SECOND radius is bigger.
    let (ca, cb) = corner60_curves();
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    d.line("RadiusDifference=-0.5");
    let plan = d.choose_and_feed(ca, cb);
    assert_eq!(plan.transition, Transition::Prompt, "{:?}", plan.message);
    let go = d.enter();
    let (_names, _row, curves) = d.effect(&go);
    let r1 = arc_circle(&curves[2]).1;
    let r2 = arc_circle(&curves[3]).1;
    assert!((r2 - r1 - 0.5).abs() < 1e-9, "r1={r1} r2={r2}");
    assert!(r2 > r1);
}

#[test]
fn alternate_takes_the_longest_of_several_solutions() {
    // Spec acceptance test 5: with three blends on offer the default takes the shortest
    // and AlternateSolution the longest (OURS ordering: total arc length).
    let (ca, cb) = corner100_curves();
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    d.line("RadiusDifference=0.5");
    let plan = d.choose_and_feed(ca, cb);
    assert_eq!(plan.transition, Transition::Prompt, "{:?}", plan.message);
    let go = d.enter();
    let (_names, _row, short) = d.effect(&go);
    let r1 = arc_circle(&short[2]).1;
    let r2 = arc_circle(&short[3]).1;
    assert!((r1 - r2 - 0.5).abs() < 1e-9, "r1={r1} r2={r2}");
    let l_short = arc_length(&short[2]) + arc_length(&short[3]);

    let (ca, cb) = corner100_curves();
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    d.line("RadiusDifference=0.5");
    d.line("AlternateSolution=Yes");
    let plan = d.choose_and_feed(ca, cb);
    assert_eq!(plan.transition, Transition::Prompt, "{:?}", plan.message);
    let go = d.enter();
    let (_names, _row, long) = d.effect(&go);
    let r1 = arc_circle(&long[2]).1;
    let r2 = arc_circle(&long[3]).1;
    assert!((r1 - r2 - 0.5).abs() < 1e-9, "r1={r1} r2={r2}");
    let l_long = arc_length(&long[2]) + arc_length(&long[3]);
    assert!(l_long > l_short + 1e-3, "long={l_long} short={l_short}");
}

#[test]
fn the_adjust_step_resolves_again_and_commits_on_enter() {
    // The page's interactive steps 3-5 (OURS mapping): a typed number re-solves the
    // blend, Enter creates it.
    let (ca, cb) = corner60_curves();
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    let plan = d.choose_and_feed(ca, cb);
    // Type-zero auto mode: equal radii ("two arcs of radius ...").
    assert!(
        plan.message.contains("two arcs of radius"),
        "{:?}",
        plan.message
    );
    let r = d.line("0.5");
    assert_eq!(r.transition, Transition::Prompt);
    // The typed difference: unequal radii ("two arcs, radii ... and ...").
    assert!(r.message.contains("two arcs, radii"), "{:?}", r.message);
    // The label follows the typed difference (the option list follows the command's
    // instances-steps rule: narrowing applies only to the default steps).
    assert!(
        d.session
            .protocol()
            .prompt()
            .starts_with("Radius difference <0.5>"),
        "{:?}",
        d.session.protocol().prompt()
    );
    let go = d.enter();
    assert_eq!(go.transition, Transition::Effect);
    let (_names, _row, curves) = d.effect(&go);
    let r1 = arc_circle(&curves[2]).1;
    let r2 = arc_circle(&curves[3]).1;
    assert!((r1 - r2 - 0.5).abs() < 1e-9, "r1={r1} r2={r2}");

    // A non-number is refused and the session stays open.
    let (ca, cb) = corner60_curves();
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    d.choose_and_feed(ca, cb);
    let r = d.line("abc");
    assert_eq!(r.transition, Transition::Prompt);
    assert!(r.message.contains("is not a number"), "{:?}", r.message);

    // An infeasible difference ends the command by name (nothing changed).
    let (ca, cb) = corner_curves();
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    d.choose_and_feed(ca, cb);
    let r = d.line("0.5");
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "ArcBlend: no blend arc fits these curve ends");
}

#[test]
fn join_layouts_one_object() {
    // Spec acceptance test 7: Join=Yes joins the resulting curves. With Trim=Yes (the
    // OURS default) the whole chain is ONE object replacing the first input; with
    // Trim=No the two arcs alone become one object.
    let (ca, cb) = corner_curves();
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    d.line("Join=Yes");
    let plan = d.choose_and_feed(ca, cb);
    assert_eq!(plan.transition, Transition::Prompt, "{:?}", plan.message);
    let go = d.enter();
    let (names, row, curves) = d.effect(&go);
    assert_eq!(names, ["Curve 1", "Curve 2"]);
    assert_eq!(row, [f64::from(REPLACE), f64::from(DELETE), 0.0]);
    assert_eq!(curves.len(), 4);
    assert!(curves.iter().all(|c| c.group == 0 && c.join == JOIN_JOINED));
    // One end-to-end chain: piece, arc, arc, piece.
    let (s, e) = ends(&curves[0]);
    assert!(close(s, [10.0, 0.0, 0.0], 1e-9));
    assert!(close(e, Q1, 1e-9));
    assert!(close(ends(&curves[1]).0, Q1, 1e-9));
    assert!(close(ends(&curves[1]).1, QM_PT, 1e-9));
    assert!(close(ends(&curves[2]).0, QM_PT, 1e-9));
    assert!(close(ends(&curves[2]).1, Q2, 1e-9));
    assert!(close(ends(&curves[3]).0, Q2, 1e-9));
    assert!(close(ends(&curves[3]).1, [0.0, 10.0, 0.0], 1e-9));
    let done = d.applied(&go, "ArcBlend 01");
    assert_eq!(
        done.message,
        "ArcBlend: two-arc blend and joined -> ArcBlend 01"
    );

    // Join=Yes with Trim=No: the two arcs alone, one joined object, inputs kept.
    let (ca, cb) = corner_curves();
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    d.line("Trim=No");
    d.line("Join=Yes");
    let plan = d.choose_and_feed(ca, cb);
    assert_eq!(plan.transition, Transition::Prompt, "{:?}", plan.message);
    let go = d.enter();
    let (_names, row, curves) = d.effect(&go);
    assert_eq!(
        row,
        [f64::from(KEEP), f64::from(KEEP), f64::from(ADD_BLEND)]
    );
    assert_eq!(curves.len(), 2);
    assert!(curves.iter().all(|c| c.group == 2 && c.kind == KIND_ARC));
    assert!(close(ends(&curves[0]).1, ends(&curves[1]).0, 1e-9));
}

#[test]
fn subcrv_selects_part_of_a_curve_as_input() {
    // Spec acceptance test 8: typing subcrv selects part of a curve as input; the
    // chosen name becomes the blended curve.
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    let r = d.line("SubCrv");
    assert_eq!(r.transition, Transition::Prompt);
    let (role, count, names, flags) = d.role();
    assert_eq!(role, ROLE_SUBCRV);
    assert_eq!(count, 0);
    assert!(names.is_empty());
    assert!(flags & AB_SUBCRV_ACTIVE != 0);
    let r = d.line("SubCurveOne");
    assert_eq!(r.transition, Transition::Prompt);
    let (role, _, _names, flags) = d.role();
    assert_eq!(role, ROLE_SECOND);
    assert!(flags & AB_SUBCRV_FIRST != 0);
    let r = d.line("SubCurveTwo");
    assert_eq!(r.transition, Transition::Prompt);
    let (role, _, names, _) = d.role();
    assert_eq!(role, ROLE_CURVES);
    assert_eq!(names, ["SubCurveOne", "SubCurveTwo"]);
    let plan = d.curve(line_curve(
        "SubCurveOne",
        0,
        [10.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
    ));
    assert_eq!(plan.transition, Transition::Prompt);
    let plan = d.curve(line_curve(
        "SubCurveTwo",
        0,
        [0.0, 0.0, 0.0],
        [0.0, 10.0, 0.0],
    ));
    assert_eq!(plan.transition, Transition::Prompt);
    let go = d.enter();
    let (names, _row, curves) = d.effect(&go);
    assert_eq!(names, ["SubCurveOne", "SubCurveTwo"]);
    assert!(close(ends(&curves[2]).0, Q1, 1e-9));
}

#[test]
fn refusals_name_the_problem_and_change_nothing() {
    // OURS refusals, each by name (rule 4: never silently do something else).
    // The same curve twice: the second pick is refused at the prompt (owner bug
    // 2026-12-30: a later pick never re-takes an earlier one) and the command waits.
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    d.line("Curve 1");
    let r = d.line("Curve 1");
    assert_eq!(r.transition, Transition::Prompt);
    assert!(
        r.message
            .contains("Curve 1 was already selected for an earlier prompt"),
        "{}",
        r.message
    );
    // Not a curve.
    let (ca, cb) = corner_curves();
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    let na = ca.name.clone();
    let nb = cb.name.clone();
    d.line(&na);
    d.line(&nb);
    d.curve(ca);
    let r = d.curve(CurveData::new("Curve 2", CURVE_NOT_A_CURVE, 0, 0, &[], &[]).unwrap());
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "ArcBlend: Curve 2 is not a curve");
    // A closed curve.
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    let r = d.line("Ring");
    assert_eq!(r.transition, Transition::Prompt);
    d.line("Curve 2");
    d.curve(line_curve(
        "Ring",
        CURVE_CLOSED,
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
    ));
    let r = d.curve(line_curve("Curve 2", 0, [0.0, 0.0, 0.0], [0.0, 10.0, 0.0]));
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "ArcBlend: closed curves cannot be blended");
    // A missing object.
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    let na = "Curve 1".to_string();
    let nb = "Curve 2".to_string();
    d.line(&na);
    d.line(&nb);
    d.curve(line_curve("Curve 1", 0, [10.0, 0.0, 0.0], [0.0, 0.0, 0.0]));
    let r = d.curve(CurveData::new("Curve 2", CURVE_MISSING, 0, 0, &[], &[]).unwrap());
    assert_eq!(r.transition, Transition::Cancelled);
    assert!(r.message.contains("No object named"), "{:?}", r.message);
    // Collinear ends: no blend plane exists.
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    d.line("Curve 1");
    d.line("Curve 2");
    d.curve(line_curve("Curve 1", 0, [10.0, 0.0, 0.0], [0.0, 0.0, 0.0]));
    let r = d.curve(line_curve("Curve 2", 0, [0.0, 0.0, 0.0], [-10.0, 0.0, 0.0]));
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(
        r.message,
        "ArcBlend: the curve ends are collinear; a two-arc blend needs a plane"
    );
}

#[test]
fn cancel_at_every_prompt_changes_nothing() {
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    let r = d.input(Input::Cancel).unwrap();
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "ArcBlend cancelled");

    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    d.line("Curve 1");
    let r = d.input(Input::Cancel).unwrap();
    assert_eq!(r.message, "ArcBlend cancelled");

    // Enter with nothing selected cancels at the first prompt.
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    let r = d.enter();
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "ArcBlend cancelled");

    // Cancel at the adjust step.
    let (ca, cb) = corner_curves();
    let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
    d.choose_and_feed(ca, cb);
    let r = d.input(Input::Cancel).unwrap();
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "ArcBlend cancelled");
}

#[test]
fn identical_sessions_give_identical_effects() {
    // Spec acceptance test 9 (the page's "History enabled" badge, OURS semantics): the
    // request carries every rebuild input, so two identical sessions must produce
    // byte-identical effects.
    let run = || {
        let (ca, cb) = corner_curves();
        let (mut d, _reply) = Drive::new(CommandId::ArcBlend, &[]);
        d.line("RadiusDifference=0");
        d.choose_and_feed(ca, cb);
        let go = d.enter();
        d.effect(&go)
    };
    let (n1, r1, c1) = run();
    let (n2, r2, c2) = run();
    assert_eq!(n1, n2);
    assert_eq!(r1, r2);
    assert_eq!(c1, c2);
    assert!(c1.len() == 4);
}

#[test]
fn preselection_fills_both_curve_steps() {
    // OURS: a two-curve preselection at start fills both object steps (the protocol's
    // preselect_names), so the session waits for the curves straight away.
    let (mut d, reply) = Drive::new(CommandId::ArcBlend, &["Curve 1", "Curve 2"]);
    assert_eq!(reply.transition, Transition::Prompt);
    let (role, count, names, _) = d.role();
    assert_eq!(role, ROLE_CURVES);
    assert_eq!(count, 0);
    assert_eq!(names, ["Curve 1", "Curve 2"]);
    let (ca, cb) = corner_curves();
    let plan = d.curve(ca);
    assert_eq!(plan.transition, Transition::Prompt);
    let plan = d.curve(cb);
    assert_eq!(plan.transition, Transition::Prompt);
    let go = d.enter();
    assert_eq!(go.transition, Transition::Effect);
    let (names, _row, curves) = d.effect(&go);
    assert_eq!(names, ["Curve 1", "Curve 2"]);
    assert!(close(ends(&curves[2]).0, Q1, 1e-9));
}
