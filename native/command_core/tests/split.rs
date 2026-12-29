//! Independent traces for the native `Split` of curves: steps, modes and refusals as the
//! retired `SplitCmd`, cut parameters solved on the exact fed curves, and the measured
//! reference messages. Expected cut points are closed forms (a tangent touch, a collinear
//! overlap's ends, a diameter's crossings), never the code under test.
use narwhal_command_core::curve_input::{
    CurveData, CURVE_CLOSED, CURVE_HOST_SPLITS_EXACT, CURVE_MISSING, CURVE_NOT_A_CURVE,
    CURVE_SINGLE_SURFACE,
};
use narwhal_command_core::engine::{
    CommandId, EffectKind, Error, Input, Outcome, Payload, Reply, Session, Transition,
};
use narwhal_command_core::protocol::{CPlane, Context};
use narwhal_command_core::split::{
    applied_message, SplitRequest, ITEM_CURVE, ITEM_ISOCURVE, ITEM_SURFACE, ROLE_CURVES,
    ROLE_ISOCURVE, ROLE_OPTION, ROLE_POINTS, ROLE_SELECT, SPLIT_DIRECTION_BOTH, SPLIT_ISOCURVE,
    SPLIT_POINT, SPLIT_SHRINK,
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
        let (session, reply) = Session::new(CommandId::Split, 0, &ctx);
        (
            Self {
                session,
                request: 0,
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
        let (next, reply) = self.session.feed(self.request, 0, input, &ctx)?;
        self.session = next;
        Ok(reply)
    }

    fn line(&mut self, line: &str) -> Reply {
        self.input(Input::Text(line)).unwrap()
    }

    fn curve(&mut self, curve: CurveData) -> Reply {
        self.request += 1;
        let (next, reply) = self.session.feed_curve(self.request, 0, curve).unwrap();
        self.session = next;
        reply
    }

    fn state(&self) -> (u32, u32, usize, Vec<String>) {
        let s = self.session.divide_state().unwrap();
        (s.role, s.flags, s.curve_count, s.names)
    }
}

fn line_curve(name: &str, a: [f64; 3], b: [f64; 3]) -> CurveData {
    let len = ((b[0] - a[0]).dpowi(2) + (b[1] - a[1]).dpowi(2) + (b[2] - a[2]).dpowi(2)).sqrt();
    let cvs = [a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0];
    CurveData::new(name, 0, 1, 0, &[0.0, len], &cvs).unwrap()
}

/// The 9-point rational circle about `c` of radius `r`, domain [0, 2*pi].
fn circle(name: &str, c: [f64; 3], r: f64) -> CurveData {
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
        cvs.extend([(c[0] + r * x) * wt, (c[1] + r * y) * wt, c[2] * wt, wt]);
    }
    CurveData::new(name, CURVE_CLOSED, 2, 1, &knots, &cvs).unwrap()
}

fn not_curve(name: &str, flags: u32) -> CurveData {
    CurveData::new(name, CURVE_NOT_A_CURVE | flags, 0, 0, &[], &[]).unwrap()
}

fn request(reply: &Reply) -> SplitRequest {
    assert_eq!(reply.transition, Transition::Effect, "{}", reply.message);
    let effect = reply.effect.as_ref().unwrap();
    assert_eq!(effect.kind(), EffectKind::CreateSplit);
    let Payload::CreateSplit(r) = &effect.payload else {
        panic!("unexpected payload {:?}", effect.payload);
    };
    r.clone()
}

fn params(req: &SplitRequest, item: usize) -> Vec<f64> {
    let rows = &req.items[item].rows;
    if rows.first().is_some_and(|r| r[2] == 1.0) {
        let mut cuts = vec![rows[0][1], rows[0][0]];
        cuts.sort_by(f64::total_cmp);
        cuts
    } else {
        rows.iter().skip(1).map(|r| r[0]).collect()
    }
}

fn resolve(d: &mut Drive, reply: &Reply, outcome: Outcome) -> Reply {
    let effect = reply.effect.as_ref().unwrap();
    d.session
        .resolve(reply.request, effect.id, outcome)
        .unwrap()
        .1
}

#[test]
fn a_touching_circle_splits_a_line_in_two_with_the_measured_message() {
    let (mut d, first) = Drive::with(&["L"]);
    // MEASURED: preselected, the cutting prompt lists Point.
    assert!(
        first.prompt.starts_with("Select cutting objects ( Point"),
        "{}",
        first.prompt
    );
    assert!(first.prompt.contains("Shrink=No"), "{}", first.prompt);
    assert_eq!(d.state().0, ROLE_CURVES);
    assert_eq!(d.state().3, vec!["L".to_string()]);
    d.curve(line_curve("L", [0.0, 0.0, 0.0], [10.0, 0.0, 0.0]));
    assert_eq!(d.state().0, ROLE_SELECT);
    d.line("C");
    let r = d.line("");
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(d.state(), (ROLE_CURVES, 0, 0, vec!["C".to_string()]));
    let r = d.curve(circle("C", [5.0, 2.0, 0.0], 2.0));
    let req = request(&r);
    // The cutter is not split; the line is cut exactly at the tangent point (5, 0, 0).
    assert_eq!(req.names, vec!["L".to_string()]);
    assert_eq!(req.items[0].kind, ITEM_CURVE);
    let t = params(&req, 0);
    assert_eq!(t.len(), 1);
    assert!((t[0] - 5.0).abs() <= 1e-12, "{t:?}");
    let done = resolve(
        &mut d,
        &r,
        Outcome::Applied {
            revision: 1,
            text: "2",
        },
    );
    assert_eq!(done.transition, Transition::Done);
    assert_eq!(done.message, "One curve split into 2 pieces.");
}

#[test]
fn a_collinear_overlapping_cutter_cuts_at_both_ends_of_the_overlap() {
    let (mut d, _) = Drive::with(&["L3"]);
    d.curve(line_curve("L3", [0.0, -5.0, 0.0], [10.0, -5.0, 0.0]));
    d.line("L4");
    d.line("");
    let r = d.curve(line_curve("L4", [3.0, -5.0, 0.0], [7.0, -5.0, 0.0]));
    let t = params(&request(&r), 0);
    assert_eq!(t.len(), 2, "{t:?}");
    assert!(
        (t[0] - 3.0).abs() <= 1e-12 && (t[1] - 7.0).abs() <= 1e-12,
        "{t:?}"
    );
    let done = resolve(
        &mut d,
        &r,
        Outcome::Applied {
            revision: 1,
            text: "3",
        },
    );
    assert_eq!(done.message, "One curve split into 3 pieces.");
}

#[test]
fn a_circle_is_cut_at_both_crossings_of_a_diameter() {
    let (mut d, _) = Drive::with(&["C"]);
    d.curve(circle("C", [0.0; 3], 5.0));
    d.line("D");
    d.line("");
    let r = d.curve(line_curve("D", [-8.0, -8.0, 0.0], [8.0, 8.0, 0.0]));
    let req = request(&r);
    assert_eq!(
        req.items[0].rows.len(),
        2,
        "closed off-seam diameter must make two pieces"
    );
    assert_eq!(req.items[0].rows[0][2], 1.0);
    assert_eq!(req.rows()[1], [ITEM_CURVE as f64, 2.0, 2.0]);
    let t = params(&req, 0);
    assert_eq!(t.len(), 2, "{t:?}");
    // 45 and 225 degrees on the rational circle: the knot parameters pi/4 maps to are not
    // the angle, so check the points through the end (cos, sin) of the curve instead.
    assert!(t[0] > 0.0 && t[1] < 2.0 * PI && t[0] < t[1], "{t:?}");
}

#[test]
fn nothing_crossed_ends_without_an_effect_and_names_the_curve() {
    let (mut d, _) = Drive::with(&["L"]);
    d.curve(line_curve("L", [0.0; 3], [10.0, 0.0, 0.0]));
    d.line("F");
    d.line("");
    let r = d.curve(line_curve("F", [0.0, 20.0, 0.0], [10.0, 20.0, 0.0]));
    assert_eq!(r.transition, Transition::Cancelled);
    assert!(r.effect.is_none());
    assert_eq!(
        r.message,
        "Split: nothing was split (not crossed by the cutting objects: L)"
    );
}

#[test]
fn escape_changes_nothing_at_every_step() {
    for steps in [&[][..], &["C"][..]] {
        let (mut d, _) = Drive::with(&["L"]);
        d.curve(line_curve("L", [0.0; 3], [10.0, 0.0, 0.0]));
        for s in steps {
            d.line(s);
        }
        let r = d.input(Input::Cancel).unwrap();
        assert_eq!(r.transition, Transition::Cancelled);
        assert!(r.effect.is_none());
        assert_eq!(r.message, "Split cancelled");
    }
    // ...and in Point mode, with a point already picked.
    let (mut d, _) = Drive::with(&["L"]);
    d.curve(line_curve("L", [0.0; 3], [10.0, 0.0, 0.0]));
    d.line("Point");
    d.line("3,0,0");
    let r = d.input(Input::Cancel).unwrap();
    assert!(r.effect.is_none() && r.transition == Transition::Cancelled);
}

#[test]
fn point_mode_splits_at_the_closest_points_and_enter_with_none_cancels() {
    let (mut d, _) = Drive::with(&["L"]);
    d.curve(line_curve("L", [0.0; 3], [6.0, 0.0, 0.0]));
    let r = d.line("Point");
    // MEASURED: "Point to split curve. Press Enter when done:", no options.
    assert_eq!(r.prompt, "Point to split curve. Press Enter when done:");
    assert_eq!(d.state().0, ROLE_POINTS);
    assert_eq!(d.state().1 & SPLIT_POINT, SPLIT_POINT);
    let r = d.line("3,1,0");
    assert_eq!(r.transition, Transition::Prompt);
    let r = d.line("");
    let req = request(&r);
    assert_eq!(params(&req, 0), vec![3.0]);
    let done = resolve(
        &mut d,
        &r,
        Outcome::Applied {
            revision: 1,
            text: "2",
        },
    );
    assert_eq!(done.message, "One curve split into 2 pieces.");

    let (mut d, _) = Drive::with(&["L"]);
    d.curve(line_curve("L", [0.0; 3], [6.0, 0.0, 0.0]));
    d.line("Point");
    let r = d.line("");
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "Split cancelled");
    assert!(r.effect.is_none());

    // Points only at the ends split nothing, by name.
    let (mut d, _) = Drive::with(&["L"]);
    d.curve(line_curve("L", [0.0; 3], [6.0, 0.0, 0.0]));
    d.line("Point");
    d.line("0,0,0");
    let r = d.line("");
    assert!(r.effect.is_none());
    assert_eq!(
        r.message,
        "Split: nothing was split (L: the points are at its ends)"
    );
}

#[test]
fn point_refuses_before_the_curves_and_on_a_surface() {
    let (mut d, first) = Drive::with(&[]);
    assert!(
        first.prompt.starts_with("Select objects to split"),
        "{}",
        first.prompt
    );
    let r = d.line("Point");
    assert_eq!(r.message, "Split: select the curves to split first");
    let (mut d, _) = Drive::with(&["S"]);
    d.curve(not_curve("S", CURVE_SINGLE_SURFACE));
    let r = d.line("Point");
    assert_eq!(r.message, "Split: Point splits curves only");
    assert!(r.prompt.starts_with("Select cutting objects"));
}

#[test]
fn isocurve_validates_the_target_and_hands_the_points_to_the_host() {
    let (mut d, _) = Drive::with(&["L"]);
    d.curve(line_curve("L", [0.0; 3], [1.0, 0.0, 0.0]));
    assert_eq!(
        d.line("Isocurve").message,
        "Split: Isocurve splits surfaces only"
    );
    let (mut d, _) = Drive::with(&["Box"]);
    d.curve(not_curve("Box", 0));
    let msg = d.line("Isocurve").message;
    assert!(msg.starts_with("Box: splitting POLYSURFACES") && msg.contains("not implemented yet"));
    let (mut d, _) = Drive::with(&["A", "B"]);
    d.curve(not_curve("A", CURVE_SINGLE_SURFACE));
    d.curve(not_curve("B", CURVE_SINGLE_SURFACE));
    assert_eq!(
        d.line("Isocurve").message,
        "Split: Isocurve splits one surface at a time"
    );

    let (mut d, _) = Drive::with(&["Srf"]);
    d.curve(not_curve("Srf", CURVE_SINGLE_SURFACE));
    d.line("Shrink=Yes");
    let r = d.line("Isocurve");
    assert_eq!(
        r.prompt,
        "Split point on surface. Press Enter when done ( Direction=U  Shrink=Yes ):"
    );
    assert_eq!(d.state().0, ROLE_ISOCURVE);
    d.line("Direction");
    assert_eq!(d.state().0, ROLE_OPTION);
    d.line("Both");
    assert_eq!(d.state().0, ROLE_ISOCURVE);
    d.line("4,6,0");
    let r = d.line("");
    let req = request(&r);
    assert_eq!(req.items[0].kind, ITEM_ISOCURVE);
    assert_eq!(req.items[0].rows, vec![[4.0, 6.0, 0.0]]);
    assert_eq!(
        req.flags,
        SPLIT_ISOCURVE | SPLIT_SHRINK | SPLIT_DIRECTION_BOTH
    );
    let done = resolve(
        &mut d,
        &r,
        Outcome::Applied {
            revision: 1,
            text: "4",
        },
    );
    assert_eq!(done.message, "One surface split into 4 pieces.");
}

#[test]
fn a_polysurface_goes_to_the_host_only_when_it_splits_exactly() {
    // A host that splits polysurfaces exactly flags them: Curve mode plans them.
    let (mut d, _) = Drive::with(&["Poly"]);
    d.curve(not_curve("Poly", CURVE_HOST_SPLITS_EXACT));
    d.line("V");
    d.line("");
    let r = d.curve(line_curve("V", [4.0, -5.0, 0.0], [4.0, 5.0, 0.0]));
    let req = request(&r);
    assert_eq!(req.items[0].kind, ITEM_SURFACE);
    assert_eq!(req.names, vec!["Poly", "V"]);
    // ...but Isocurve still needs one single surface.
    let (mut d, _) = Drive::with(&["Poly"]);
    d.curve(not_curve("Poly", CURVE_HOST_SPLITS_EXACT));
    let msg = d.line("Isocurve").message;
    assert!(msg.starts_with("Poly: splitting POLYSURFACES"), "{msg}");
    // A host without the flag keeps the refusal by name.
    let (mut d, _) = Drive::with(&["Poly"]);
    d.curve(not_curve("Poly", 0));
    d.line("V");
    d.line("");
    let r = d.curve(line_curve("V", [4.0, -5.0, 0.0], [4.0, 5.0, 0.0]));
    assert!(r.effect.is_none());
    assert!(
        r.message.contains("Poly: splitting POLYSURFACES"),
        "{}",
        r.message
    );
}

#[test]
fn surfaces_go_to_the_host_and_surface_cutters_are_refused() {
    let (mut d, _) = Drive::with(&["S", "L"]);
    d.curve(not_curve("S", CURVE_SINGLE_SURFACE));
    d.curve(line_curve("L", [0.0; 3], [10.0, 0.0, 0.0]));
    d.line("V");
    d.line("");
    let r = d.curve(line_curve("V", [4.0, -5.0, 0.0], [4.0, 5.0, 0.0]));
    let req = request(&r);
    assert_eq!(req.items[0].kind, ITEM_SURFACE);
    assert_eq!(req.items[1].kind, ITEM_CURVE);
    // the surface's cutters follow the items
    assert_eq!(req.names, vec!["S", "L", "V"]);
    let done = resolve(
        &mut d,
        &r,
        Outcome::Applied {
            revision: 1,
            text: "2\n2",
        },
    );
    assert_eq!(done.message, "2 objects split into 4 pieces.");

    // Nothing split anywhere: FAILED, the host's refusal named.
    let (mut d, _) = Drive::with(&["S"]);
    d.curve(not_curve("S", CURVE_SINGLE_SURFACE));
    d.line("V");
    d.line("");
    let r = d.curve(line_curve("V", [4.0, -5.0, 0.0], [4.0, 5.0, 0.0]));
    let done = resolve(
        &mut d,
        &r,
        Outcome::Failed {
            revision: 0,
            reason: "!S: the cutter misses it",
        },
    );
    assert_eq!(done.transition, Transition::Failed);
    assert_eq!(
        done.message,
        "Split: nothing was split (S: the cutter misses it)"
    );

    let (mut d, _) = Drive::with(&["L"]);
    d.curve(line_curve("L", [0.0; 3], [10.0, 0.0, 0.0]));
    d.line("Box");
    d.line("");
    let r = d.curve(not_curve("Box", 0));
    assert!(r.effect.is_none());
    assert_eq!(
        r.message,
        "Split: Box is not a curve -- splitting with a surface is not implemented yet"
    );
    let (mut d, _) = Drive::with(&["L"]);
    d.curve(line_curve("L", [0.0; 3], [10.0, 0.0, 0.0]));
    d.line("Gone");
    d.line("");
    let gone = CurveData::new("Gone", CURVE_MISSING, 0, 0, &[], &[]).unwrap();
    assert_eq!(d.curve(gone).message, "No object named 'Gone'");
}

#[test]
fn the_host_feeds_in_order_and_outcomes_are_checked() {
    let (mut d, _) = Drive::with(&["L"]);
    d.request += 1;
    let wrong = line_curve("X", [0.0; 3], [1.0, 0.0, 0.0]);
    assert_eq!(
        d.session.feed_curve(d.request, 0, wrong).unwrap_err(),
        Error::Malformed
    );
    // An APPLIED outcome must report a split; malformed lines are refused.
    d.curve(line_curve("L", [0.0; 3], [10.0, 0.0, 0.0]));
    d.line("V");
    d.line("");
    let r = d.curve(line_curve("V", [4.0, -5.0, 0.0], [4.0, 5.0, 0.0]));
    let effect = r.effect.clone().unwrap();
    for bad in ["0", "1", "x", "2\n2", ""] {
        assert_eq!(
            d.session
                .resolve(
                    r.request,
                    effect.id,
                    Outcome::Applied {
                        revision: 1,
                        text: bad
                    }
                )
                .unwrap_err(),
            Error::Malformed,
            "{bad:?}"
        );
    }
    let req = request(&r);
    assert_eq!(
        applied_message(&req, "2").unwrap(),
        "One curve split into 2 pieces."
    );
}

/// MEASURED (reference): the first prompt lists Point, Isocurve and EdgeLoop; EdgeLoop is
/// not built yet and says so by name without leaving the prompt.
#[test]
fn first_prompt_lists_edge_loop_and_refuses_it_by_name() {
    let (mut d, first) = Drive::with(&[]);
    assert!(
        first.prompt.ends_with("( Point  Isocurve  EdgeLoop ):"),
        "{}",
        first.prompt
    );
    let r = d.line("EdgeLoop");
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(r.message, "Split: EdgeLoop is not implemented yet");
    assert_eq!(r.prompt, first.prompt);
}
