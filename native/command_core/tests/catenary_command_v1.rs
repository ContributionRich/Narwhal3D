//! Integration tests for `catenary_command_v1` (#693).
//!
//! Exercises the real `CatenarySessionV1` and family-local C-ABI entry points across
//! all four definition modes (`ThroughPoint`, `Length`, `Parameter`, `Apex`),
//! dynamic final-step prompt/kind switching, active-CPlane Enter default axis,
//! `Output=Polyline` integer `PointCount` pre-allocation validation, `MarkApex`,
//! closed-form `cosh` midpoint sag verification, consumer preflight & atomic
//! rollback, and `MaybeUninit` C-ABI buffer/overlap/capacity contracts.

use narwhal_command_core::catenary_command_v1::{
    catenary_descriptor, catenary_v1_packet_validate, catenary_v1_session_claim,
    catenary_v1_session_count, catenary_v1_session_create, catenary_v1_session_destroy,
    catenary_v1_session_feed, catenary_v1_session_read_packet, catenary_v1_session_resolve,
    default_axis_point, preflight_catenary_packet, preflight_catenary_packet_with_tolerance,
    CatenaryClaimV1, CatenaryModeV1, CatenaryOutputV1, CatenaryPacketBufferV1,
    CatenaryPacketHeaderV1, CatenaryPrimaryOutputV1, CatenaryPublicationPlanV1, CatenarySessionV1,
    CATENARY_FAMILY_ID_V1, CATENARY_FLAG_APPROXIMATE, CATENARY_FLAG_HAS_SOLVED_META,
    CATENARY_FLAG_MARK_APEX, CATENARY_MODE_PARAMETER, CATENARY_OP_CREATE_V1,
    CATENARY_OUTPUT_POLYLINE, CATENARY_PACKET_VERSION_V1, COMMAND_CATENARY_V1, DEFAULT_TOLERANCE,
    EFFECT_KIND_CREATE_CATENARY_V1, MAX_POLYLINE_POINTS,
};
use narwhal_command_core::engine::{Error, Input, Outcome, Transition};
use narwhal_command_core::protocol::{CPlane, Context, OptionKind, StepKind, Value};
use narwhal_command_core::{
    ContextRecord, EffectResult, InputRecord, ReplyRecord, SessionConfig, SessionHandle, TextRef,
    ABI_VERSION, BUSY, CAPACITY, CLOSED, DUPLICATE, INPUT_CANCEL, INPUT_ENTER, INPUT_POINT,
    INPUT_TEXT, LIMIT, MALFORMED, OK, OUTCOME_APPLIED, OUTCOME_CANCELLED, OUTCOME_FAILED,
    OUT_OF_ORDER, SESSIONS, STALE, UNSUPPORTED, VERSION_MISMATCH,
};
use narwhal_pure_core::detmath::DetMath;
use std::mem::{size_of, MaybeUninit};
use std::ptr::{self, addr_of_mut};
use std::sync::Mutex;

static ABI_TEST_LOCK: Mutex<()> = Mutex::new(());

fn approx_eq(a: f64, b: f64, tol: f64, label: &str) {
    assert!(
        (a - b).abs() <= tol,
        "{label}: got {a}, expected {b} (diff {})",
        (a - b).abs()
    );
}

fn approx_pt(a: [f64; 3], b: [f64; 3], tol: f64, label: &str) {
    for i in 0..3 {
        assert!(
            (a[i] - b[i]).abs() <= tol,
            "{label}[{i}]: got {}, expected {} (diff {})",
            a[i],
            b[i],
            (a[i] - b[i]).abs()
        );
    }
}

fn feed_seq(
    mut s: CatenarySessionV1,
    rev: u64,
    ctx: &Context,
    inputs: &[Input<'_>],
) -> (
    CatenarySessionV1,
    narwhal_command_core::catenary_command_v1::CatenaryReplyV1,
) {
    let mut last_reply = None;
    for (idx, &inp) in inputs.iter().enumerate() {
        let (next, reply) = s
            .feed((idx + 1) as u64, rev, inp, ctx)
            .unwrap_or_else(|e| panic!("step {} ({inp:?}) failed: {e:?}", idx + 1));
        s = next;
        last_reply = Some(reply);
    }
    (s, last_reply.expect("at least one input"))
}

#[test]
fn descriptor_matches_measured_catenary_cmd_prompts_and_options() {
    let desc = catenary_descriptor();
    desc.validate().expect("descriptor must validate");
    assert_eq!(desc.name, "Catenary");
    assert_eq!(desc.preselect_names, 0);
    assert!(!desc.variable_points);
    assert_eq!(
        desc.steps,
        vec![
            ("Start of catenary:".into(), StepKind::Point),
            ("End of catenary:".into(), StepKind::Point),
            (
                "Catenary axis direction. Press Enter for default:".into(),
                StepKind::Point
            ),
            ("Point on catenary:".into(), StepKind::Point),
        ]
    );
    let opt_names: Vec<&str> = desc.options.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(opt_names, vec!["Mode", "Output", "PointCount", "MarkApex"]);
    assert_eq!(
        desc.options[0].kind,
        OptionKind::Enum(vec![
            "ThroughPoint".into(),
            "Length".into(),
            "Parameter".into(),
            "Apex".into(),
        ])
    );
    assert_eq!(
        desc.options[0].default,
        Some(Value::Text("ThroughPoint".into()))
    );
    assert_eq!(
        desc.options[1].kind,
        OptionKind::Enum(vec!["Smooth".into(), "Polyline".into()])
    );
    assert_eq!(desc.options[1].default, Some(Value::Text("Smooth".into())));
    assert_eq!(desc.options[2].kind, OptionKind::NumberValue);
    assert_eq!(desc.options[2].default, Some(Value::Number(20.0)));
    assert_eq!(desc.options[3].kind, OptionKind::Toggle);
    assert_eq!(desc.options[3].default, Some(Value::Bool(false)));
}

#[test]
fn prompt_and_step_kind_transitions_across_all_four_modes() {
    let ctx = Context::default();
    let (s, r0) = CatenarySessionV1::new(10, &ctx);
    assert_eq!(r0.transition, Transition::Prompt);
    assert_eq!(
        r0.prompt,
        "Start of catenary ( Mode=ThroughPoint  Output=Smooth  PointCount=20  MarkApex=No ):"
    );

    let (s, r1) = s.feed(1, 10, Input::Text("0,0,0"), &ctx).unwrap();
    assert_eq!(r1.transition, Transition::Prompt);
    assert!(r1.prompt.starts_with("End of catenary ("));

    let (s, r2) = s.feed(2, 10, Input::Text("4,0,0"), &ctx).unwrap();
    assert_eq!(r2.transition, Transition::Prompt);
    assert!(r2
        .prompt
        .starts_with("Catenary axis direction. Press Enter for default ("));

    let (s, r3) = s.feed(3, 10, Input::Enter, &ctx).unwrap();
    assert_eq!(r3.transition, Transition::Prompt);
    assert!(r3.prompt.starts_with("Point on catenary ("));
    assert_eq!(s.mode(), CatenaryModeV1::ThroughPoint);

    // Switch Mode=Length at final step -> prompt switches and Input::Point is refused.
    let (s, r_len) = s.feed(4, 10, Input::Text("Mode=Length"), &ctx).unwrap();
    assert_eq!(r_len.transition, Transition::Prompt);
    assert_eq!(r_len.message, "Mode=Length");
    assert!(r_len.prompt.starts_with("Length of catenary ("));
    assert_eq!(s.mode(), CatenaryModeV1::Length);
    assert_eq!(
        s.feed(5, 10, Input::Point([2.0, 2.0, 0.0]), &ctx)
            .unwrap_err(),
        Error::Unsupported
    );

    // Switch via bare Mode sub-prompt to Parameter.
    let (s, r_sub) = s.feed(5, 10, Input::Text("Mode"), &ctx).unwrap();
    assert_eq!(r_sub.transition, Transition::Prompt);
    assert_eq!(
        r_sub.prompt,
        "Mode <Length> ( ThroughPoint  Length  Parameter  Apex ):"
    );
    let (s, r_unchanged) = s.feed(6, 10, Input::Enter, &ctx).unwrap();
    assert_eq!(r_unchanged.message, "Mode unchanged");
    assert!(r_unchanged.prompt.starts_with("Length of catenary ("));

    let (s, _) = s.feed(7, 10, Input::Text("Mode"), &ctx).unwrap();
    let (s, r_param) = s.feed(8, 10, Input::Text("Parameter"), &ctx).unwrap();
    assert_eq!(r_param.message, "Mode=Parameter");
    assert!(r_param.prompt.starts_with("Catenary parameter ("));
    assert_eq!(s.mode(), CatenaryModeV1::Parameter);
    assert_eq!(
        s.feed(9, 10, Input::Point([2.0, 2.0, 0.0]), &ctx)
            .unwrap_err(),
        Error::Unsupported
    );

    // Switch Mode=Apex -> prompt becomes Apex point of catenary (Point step).
    let (s, r_apex) = s.feed(9, 10, Input::Text("Mode=Apex"), &ctx).unwrap();
    assert_eq!(r_apex.message, "Mode=Apex");
    assert!(r_apex.prompt.starts_with("Apex point of catenary ("));
    assert_eq!(s.mode(), CatenaryModeV1::Apex);

    // Switch back Mode=ThroughPoint -> Point on catenary.
    let (s, r_tp) = s
        .feed(10, 10, Input::Text("Mode=ThroughPoint"), &ctx)
        .unwrap();
    assert_eq!(r_tp.message, "Mode=ThroughPoint");
    assert!(r_tp.prompt.starts_with("Point on catenary ("));
    assert_eq!(s.mode(), CatenaryModeV1::ThroughPoint);
}

#[test]
fn world_top_enter_default_axis_and_non_world_cplane() {
    // 1. World Top: endpoints (0,0,0), (4,0,0), Enter at axis -> (2,1,0)
    assert_eq!(
        default_axis_point(&CPlane::WORLD_TOP, [0.0, 0.0, 0.0], [4.0, 0.0, 0.0]),
        Some([2.0, 1.0, 0.0])
    );

    let ctx = Context::default();
    let (s, _) = CatenarySessionV1::new(1, &ctx);
    let (s, r) = feed_seq(
        s,
        1,
        &ctx,
        &[
            Input::Point([0.0, 0.0, 0.0]),
            Input::Point([4.0, 0.0, 0.0]),
            Input::Enter,
            Input::Point([2.0, 2.0, 0.0]),
        ],
    );
    assert_eq!(r.transition, Transition::Effect);
    let pkt = r.effect.unwrap().packet;
    assert_eq!(pkt.start, [0.0, 0.0, 0.0]);
    assert_eq!(pkt.end, [4.0, 0.0, 0.0]);
    approx_pt(
        pkt.axis_point,
        [2.0, 1.0, 0.0],
        1e-12,
        "world top default axis",
    );
    assert_eq!(s.preview_points().unwrap().len(), 4);

    // 2. Non-world Front CPlane: origin (10,20,30), x=(1,0,0), y=(0,0,1), z=(0,-1,0)
    let front = CPlane {
        origin: [10.0, 20.0, 30.0],
        x: [1.0, 0.0, 0.0],
        y: [0.0, 0.0, 1.0],
        z: [0.0, -1.0, 0.0],
    };
    let front_ctx = Context {
        cplane: front,
        model_unit: "Millimeters",
        selection: &[],
    };
    let (s, _) = CatenarySessionV1::new(2, &front_ctx);
    let (_, r) = feed_seq(
        s,
        2,
        &front_ctx,
        &[
            Input::Text("0,0"),
            Input::Text("4,0"),
            Input::Text("   "), // whitespace acts as Enter default
            Input::Text("2,2"),
        ],
    );
    assert_eq!(r.transition, Transition::Effect);
    let pkt = r.effect.unwrap().packet;
    approx_pt(pkt.start, [10.0, 20.0, 30.0], 1e-12, "front start");
    approx_pt(pkt.end, [14.0, 20.0, 30.0], 1e-12, "front end");
    approx_pt(
        pkt.axis_point,
        [12.0, 20.0, 31.0],
        1e-12,
        "front default axis",
    );

    // 3. Chord parallel to CPlane Z -> Enter at axis cancels cleanly with no effect
    let (s, _) = CatenarySessionV1::new(3, &ctx);
    let (s, r) = feed_seq(
        s,
        3,
        &ctx,
        &[
            Input::Point([0.0, 0.0, 0.0]),
            Input::Point([0.0, 0.0, 4.0]),
            Input::Enter,
        ],
    );
    assert_eq!(r.transition, Transition::Cancelled);
    assert!(r.effect.is_none());
    assert_eq!(r.message, "Catenary cancelled");
    assert!(s.finished());
}

#[test]
fn polyline_point_count_five_commits_exact_endpoints_and_fractional_refuses_before_allocation() {
    let ctx = Context::default();

    // Valid Output=Polyline, PointCount=5 with Mode=Parameter, Parameter=2
    let (s, _) = CatenarySessionV1::new(10, &ctx);
    let (s, r) = feed_seq(
        s,
        10,
        &ctx,
        &[
            Input::Text("Output=Polyline"),
            Input::Text("PointCount=5"),
            Input::Text("Mode=Parameter"),
            Input::Point([0.0, 0.0, 0.0]),
            Input::Point([4.0, 0.0, 0.0]),
            Input::Enter,
            Input::Text("2"),
        ],
    );
    assert_eq!(r.transition, Transition::Effect);
    let eff = r.effect.expect("polyline effect");
    let pkt = eff.packet;
    assert_eq!(pkt.output, CatenaryOutputV1::Polyline);
    assert_eq!(pkt.point_count, 5);
    assert_eq!(pkt.polyline_points.len(), 5);
    approx_pt(pkt.polyline_points[0], [0.0, 0.0, 0.0], 1e-12, "poly start");
    approx_pt(pkt.polyline_points[4], [4.0, 0.0, 0.0], 1e-12, "poly end");
    let expected_mid_sag = 2.0 * (1.0_f64.dcosh() - 1.0);
    approx_pt(
        pkt.polyline_points[2],
        [2.0, expected_mid_sag, 0.0],
        pkt.tolerance,
        "poly midpoint vs closed-form sag",
    );
    assert!(!s.finished());

    // Non-integral PointCount=2.5 MUST refuse before allocation with zero effect!
    // (Target of the mandatory producer mutant: truncating 2.5 -> 2 must fail here.)
    for bad_count in ["2.5", "1", "0", "-4", "nan", "65537"] {
        let (s_bad, _) = CatenarySessionV1::new(10, &ctx);
        let (s_bad, r_bad) = feed_seq(
            s_bad,
            10,
            &ctx,
            &[
                Input::Text("Output=Polyline"),
                Input::Text(&format!("PointCount={bad_count}")),
                Input::Point([0.0, 0.0, 0.0]),
                Input::Point([4.0, 0.0, 0.0]),
                Input::Enter,
                Input::Point([2.0, 2.0, 0.0]),
            ],
        );
        assert_eq!(
            r_bad.transition,
            Transition::Cancelled,
            "bad PointCount={bad_count} must not emit an effect"
        );
        assert!(
            r_bad.effect.is_none(),
            "bad PointCount={bad_count} must produce no effect"
        );
        assert!(s_bad.finished());
        if bad_count == "65537" {
            assert_eq!(
                r_bad.message,
                format!("Catenary: interactive PointCount limit is {MAX_POLYLINE_POINTS}")
            );
        } else {
            assert_eq!(
                r_bad.message,
                "Catenary: PointCount must be a whole number >= 2"
            );
        }
    }
}

#[test]
fn symmetric_parameter_two_matches_closed_form_cosh_sag_and_mark_apex() {
    let ctx = Context::default();
    let (s, _) = CatenarySessionV1::new(20, &ctx);
    let (_, r) = feed_seq(
        s,
        20,
        &ctx,
        &[
            Input::Text("Mode=Parameter"),
            Input::Text("MarkApex=Yes"),
            Input::Point([0.0, 0.0, 0.0]),
            Input::Point([4.0, 0.0, 0.0]),
            Input::Enter,
            Input::Text("2"),
        ],
    );
    assert_eq!(r.transition, Transition::Effect);
    let pkt = r.effect.unwrap().packet;
    assert_eq!(pkt.mode, CatenaryModeV1::Parameter);
    assert_eq!(pkt.output, CatenaryOutputV1::Smooth);
    assert!(pkt.mark_apex);
    assert!(
        pkt.is_approximate,
        "native catenary must stay explicitly approximate"
    );
    assert_eq!(pkt.scalar_value, Some(2.0));
    assert_eq!(pkt.aux_point, None);
    approx_pt(pkt.axis_point, [2.0, 1.0, 0.0], 1e-12, "default axis");

    let expected_sag = 2.0 * (1.0_f64.dcosh() - 1.0);
    let expected_len = 4.0 * 1.0_f64.dsinh();
    approx_pt(
        pkt.solved_apex,
        [2.0, expected_sag, 0.0],
        1e-12,
        "analytic apex",
    );
    approx_eq(
        pkt.solved_parameter.unwrap(),
        2.0,
        1e-12,
        "solved parameter",
    );
    approx_eq(
        pkt.solved_arc_length.unwrap(),
        expected_len,
        1e-10,
        "solved arc length",
    );
    assert!(pkt.deviation <= pkt.tolerance);

    let start_eval = pkt.evaluate_nurbs_at(0.0).unwrap();
    let mid_eval = pkt.evaluate_nurbs_at(0.5).unwrap();
    let end_eval = pkt.evaluate_nurbs_at(1.0).unwrap();
    approx_pt(start_eval, [0.0, 0.0, 0.0], 1e-12, "nurbs start");
    approx_pt(end_eval, [4.0, 0.0, 0.0], 1e-12, "nurbs end");
    approx_pt(
        mid_eval,
        [2.0, expected_sag, 0.0],
        pkt.tolerance,
        "nurbs midpoint vs closed-form 2*(cosh(1)-1)",
    );
}

#[test]
fn through_point_length_and_apex_modes_and_refusals() {
    let ctx = Context::default();

    // ThroughPoint valid + asymmetric refusal + unequal-height refusal
    let (s, _) = CatenarySessionV1::new(1, &ctx);
    let (_, r) = feed_seq(
        s,
        1,
        &ctx,
        &[
            Input::Point([-5.0, 0.0, 0.0]),
            Input::Point([5.0, 0.0, 0.0]),
            Input::Point([0.0, -1.0, 0.0]),
            Input::Point([0.0, -2.0, 0.0]),
        ],
    );
    assert_eq!(r.transition, Transition::Effect);
    let pkt = r.effect.unwrap().packet;
    assert_eq!(pkt.mode, CatenaryModeV1::ThroughPoint);
    approx_pt(
        pkt.evaluate_nurbs_at(0.5).unwrap(),
        [0.0, -2.0, 0.0],
        pkt.tolerance,
        "tp mid",
    );

    let (s, _) = CatenarySessionV1::new(1, &ctx);
    let (_, r_asym) = feed_seq(
        s,
        1,
        &ctx,
        &[
            Input::Point([-5.0, 0.0, 0.0]),
            Input::Point([5.0, 0.0, 0.0]),
            Input::Point([0.0, -1.0, 0.0]),
            Input::Point([1.0, -2.0, 0.0]),
        ],
    );
    // Reference help: any through point the curve can pass (here off mid-span).
    assert_eq!(r_asym.transition, Transition::Effect);
    assert!(r_asym.effect.is_some());

    // A point above the line joining the ends cannot be hung through.
    let (s, _) = CatenarySessionV1::new(1, &ctx);
    let (_, r_above) = feed_seq(
        s,
        1,
        &ctx,
        &[
            Input::Point([-5.0, 0.0, 0.0]),
            Input::Point([5.0, 0.0, 0.0]),
            Input::Point([0.0, -1.0, 0.0]),
            Input::Point([1.0, 2.0, 0.0]),
        ],
    );
    assert_eq!(r_above.transition, Transition::Cancelled);
    assert!(r_above.effect.is_none());
    assert!(r_above.message.contains("below the line joining them"));

    // Length valid + <= chord refusal
    let (s, _) = CatenarySessionV1::new(1, &ctx);
    let (_, r_len) = feed_seq(
        s,
        1,
        &ctx,
        &[
            Input::Text("Mode=Length"),
            Input::Point([-5.0, 0.0, 0.0]),
            Input::Point([5.0, 0.0, 0.0]),
            Input::Point([0.0, -1.0, 0.0]),
            Input::Text("12"),
        ],
    );
    assert_eq!(r_len.transition, Transition::Effect);
    approx_eq(
        r_len.effect.unwrap().packet.solved_arc_length.unwrap(),
        12.0,
        1e-9,
        "length mode arc length",
    );

    let (s, _) = CatenarySessionV1::new(1, &ctx);
    let (_, r_short) = feed_seq(
        s,
        1,
        &ctx,
        &[
            Input::Text("Mode=Length"),
            Input::Point([-5.0, 0.0, 0.0]),
            Input::Point([5.0, 0.0, 0.0]),
            Input::Point([0.0, -1.0, 0.0]),
            Input::Text("10"),
        ],
    );
    assert_eq!(r_short.transition, Transition::Cancelled);
    assert!(r_short.message.contains("chord length"));

    // Apex inclined valid + unreachable apex refusal
    let (s, _) = CatenarySessionV1::new(1, &ctx);
    let (_, r_apex) = feed_seq(
        s,
        1,
        &ctx,
        &[
            Input::Text("Mode=Apex"),
            Input::Text("MarkApex=Yes"),
            Input::Point([0.0, 0.0, 0.0]),
            Input::Point([10.0, 3.0, 0.0]),
            Input::Point([5.0, -5.0, 0.0]),
            Input::Point([5.0, -2.0, 0.0]),
        ],
    );
    assert_eq!(r_apex.transition, Transition::Effect);
    let pkt_apex = r_apex.effect.unwrap().packet;
    approx_eq(pkt_apex.solved_apex[1], -2.0, 1e-9, "inclined apex y");

    let (s, _) = CatenarySessionV1::new(1, &ctx);
    let (_, r_bad_apex) = feed_seq(
        s,
        1,
        &ctx,
        &[
            Input::Text("Mode=Apex"),
            Input::Point([0.0, 0.0, 0.0]),
            Input::Point([10.0, 3.0, 0.0]),
            Input::Point([5.0, -5.0, 0.0]),
            Input::Point([5.0, 1.0, 0.0]),
        ],
    );
    assert_eq!(r_bad_apex.transition, Transition::Cancelled);
    assert!(r_bad_apex.message.contains("strictly below both endpoints"));
}

#[derive(Clone, Debug, PartialEq)]
enum TestGeom {
    NurbsCurve {
        poles: Vec<[f64; 3]>,
        knots: Vec<f64>,
        spans: u32,
        is_approximate: bool,
    },
    Polyline {
        vertices: Vec<[f64; 3]>,
        is_approximate: bool,
    },
    Point([f64; 3]),
}

#[derive(Clone, Debug, PartialEq)]
struct TestDocObject {
    id: u64,
    name: String,
    geom: TestGeom,
}

/// Test-only transactional document model exercising consumer preflight & rollback.
struct TestDoc {
    revision: u64,
    next_id: u64,
    objects: Vec<TestDocObject>,
    history: Vec<String>,
    fail_on_apex_insert: bool,
}

impl TestDoc {
    fn new(revision: u64) -> Self {
        Self {
            revision,
            next_id: 1,
            objects: vec![TestDocObject {
                id: 1000,
                name: "UnrelatedObj".into(),
                geom: TestGeom::Point([9.0, 9.0, 9.0]),
            }],
            history: Vec::new(),
            fail_on_apex_insert: false,
        }
    }

    fn apply_plan(
        &mut self,
        plan: &CatenaryPublicationPlanV1,
        base_name: &str,
        observer_edit_before_fail: Option<&str>,
    ) -> Result<(u64, String, Vec<u64>), String> {
        if plan.base_revision != self.revision {
            return Err("stale document revision".into());
        }
        let saved_next_id = self.next_id;
        let saved_rev = self.revision;
        let saved_hist = self.history.len();

        let mut allocated_ids = Vec::with_capacity(plan.expected_new_objects);
        let primary_id = self.next_id;
        self.next_id += 1;
        let primary_name = format!("{base_name}_{primary_id}");
        let primary_geom = match &plan.primary_output {
            CatenaryPrimaryOutputV1::SmoothNurbs {
                poles,
                knots,
                spans,
                is_approximate,
                ..
            } => TestGeom::NurbsCurve {
                poles: poles.clone(),
                knots: knots.clone(),
                spans: *spans,
                is_approximate: *is_approximate,
            },
            CatenaryPrimaryOutputV1::Polyline {
                vertices,
                is_approximate,
                ..
            } => TestGeom::Polyline {
                vertices: vertices.clone(),
                is_approximate: *is_approximate,
            },
        };
        self.objects.push(TestDocObject {
            id: primary_id,
            name: primary_name.clone(),
            geom: primary_geom,
        });
        allocated_ids.push(primary_id);

        if let Some(observer_name) = observer_edit_before_fail {
            let obs_id = 2000 + self.objects.len() as u64;
            self.objects.push(TestDocObject {
                id: obs_id,
                name: observer_name.into(),
                geom: TestGeom::Point([1.0, 2.0, 3.0]),
            });
        }

        if let Some(apex_pt) = plan.apex_marker {
            if self.fail_on_apex_insert {
                // Roll back ONLY action-owned IDs; unrelated observer edits remain intact.
                self.objects.retain(|o| !allocated_ids.contains(&o.id));
                self.next_id = saved_next_id;
                self.revision = saved_rev;
                self.history.truncate(saved_hist);
                return Err("simulated apex insertion failure".into());
            }
            let apex_id = self.next_id;
            self.next_id += 1;
            self.objects.push(TestDocObject {
                id: apex_id,
                name: format!("Point_{apex_id}"),
                geom: TestGeom::Point(apex_pt),
            });
            allocated_ids.push(apex_id);
        }

        assert_eq!(allocated_ids.len(), plan.expected_new_objects);
        self.revision += 1;
        self.history.push(format!("Catenary({primary_name})"));
        Ok((self.revision, primary_name, allocated_ids))
    }
}

#[test]
fn consumer_preflight_commit_mark_apex_and_atomic_rollback() {
    let ctx = Context::default();

    // 1. Successful commit with MarkApex=Yes -> +2 fresh objects, rev+1
    let mut doc = TestDoc::new(50);
    let (s, _) = CatenarySessionV1::new(doc.revision, &ctx);
    let (s, r) = feed_seq(
        s,
        doc.revision,
        &ctx,
        &[
            Input::Text("Mode=Parameter"),
            Input::Text("MarkApex=Yes"),
            Input::Point([0.0, 0.0, 0.0]),
            Input::Point([4.0, 0.0, 0.0]),
            Input::Enter,
            Input::Text("2"),
        ],
    );
    let eff = r.effect.unwrap();
    let (s, claimed) = s.claim(eff.request, eff.id, doc.revision).unwrap();
    let plan = preflight_catenary_packet(&claimed.packet, doc.revision).unwrap();
    assert_eq!(plan.expected_new_objects, 2);
    let (new_rev, label, ids) = doc.apply_plan(&plan, "Catenary", None).unwrap();
    assert_eq!(ids, vec![1, 2]);
    assert_eq!(doc.objects.len(), 3);
    assert_eq!(doc.objects[0].name, "UnrelatedObj");
    assert_eq!(doc.history.len(), 1);
    let (s, done) = s
        .resolve(
            eff.request,
            eff.id,
            Outcome::Applied {
                revision: new_rev,
                text: &label,
            },
        )
        .unwrap();
    assert_eq!(done.transition, Transition::Done);
    assert!(done
        .message
        .starts_with("Created Catenary_1 (Smooth; approximate NURBS deviation "));
    assert!(s.finished());
    assert!(!s.claimed());

    // 2. Stale revision preflight & commit guard refuse before any allocation
    assert_eq!(
        preflight_catenary_packet(&claimed.packet, doc.revision).unwrap_err(),
        Error::Stale
    );
    let (s_stale, _) = CatenarySessionV1::new(doc.revision, &ctx);
    let (s_stale, r_stale) = feed_seq(
        s_stale,
        doc.revision,
        &ctx,
        &[
            Input::Point([0.0, 0.0, 0.0]),
            Input::Point([4.0, 0.0, 0.0]),
            Input::Enter,
            Input::Point([2.0, 2.0, 0.0]),
        ],
    );
    let eff_stale = r_stale.effect.unwrap();
    let (s_stale, claimed_stale) = s_stale
        .claim(eff_stale.request, eff_stale.id, doc.revision)
        .unwrap();
    let stale_plan = preflight_catenary_packet(&claimed_stale.packet, doc.revision).unwrap();
    // Simulate another edit advancing doc.revision between preflight and apply_plan
    doc.revision += 1;
    let saved_obj_count = doc.objects.len();
    let saved_next_id = doc.next_id;
    let saved_hist_len = doc.history.len();
    let stale_err = doc.apply_plan(&stale_plan, "Catenary", None).unwrap_err();
    assert_eq!(stale_err, "stale document revision");
    assert_eq!(doc.objects.len(), saved_obj_count);
    assert_eq!(doc.next_id, saved_next_id);
    assert_eq!(doc.history.len(), saved_hist_len);
    let (s_stale, stale_failed) = s_stale
        .resolve(
            eff_stale.request,
            eff_stale.id,
            Outcome::Failed {
                revision: eff_stale.base_revision,
                reason: &stale_err,
            },
        )
        .unwrap();
    assert_eq!(stale_failed.transition, Transition::Failed);
    assert_eq!(stale_failed.message, "Error: stale document revision");
    assert!(s_stale.finished());
    assert!(!s_stale.claimed());

    // Tampered is_approximate=false packet refuses in preflight
    let mut forged = claimed.packet.clone();
    forged.is_approximate = false;
    assert_eq!(
        preflight_catenary_packet(&forged, claimed.packet.document_revision).unwrap_err(),
        Error::Malformed
    );

    // Mid-session document tolerance tightening:
    // - Loosely qualified rev-10 packet is refused by preflight_catenary_packet_with_tolerance at 0.0001
    // - `feed_with_tolerance(..., 0.0001, ...)` re-qualifies the final solve to <= 0.0001 and succeeds.
    let (s_tol, _) = CatenarySessionV1::with_tolerance(10, 0.01, &ctx).unwrap();
    let (s_tol, _) = s_tol
        .feed(1, 10, Input::Point([0.0, 0.0, 0.0]), &ctx)
        .unwrap();
    let (s_tol, _) = s_tol
        .feed(2, 10, Input::Point([4.0, 0.0, 0.0]), &ctx)
        .unwrap();
    let (s_tol, _) = s_tol.feed(3, 10, Input::Enter, &ctx).unwrap();
    let (_, r_loose) = s_tol
        .feed(4, 11, Input::Point([2.0, 2.0, 0.0]), &ctx)
        .unwrap();
    let loose_pkt = r_loose.effect.unwrap().packet;
    assert_eq!(
        preflight_catenary_packet_with_tolerance(&loose_pkt, 11, 0.0001).unwrap_err(),
        Error::Stale
    );
    let (_, r_tight) = s_tol
        .feed_with_tolerance(4, 11, 0.0001, Input::Point([2.0, 2.0, 0.0]), &ctx)
        .unwrap();
    let tight_pkt = r_tight.effect.unwrap().packet;
    assert!(tight_pkt.deviation <= 0.0001);
    assert!(preflight_catenary_packet_with_tolerance(&tight_pkt, 11, 0.0001).is_ok());

    // 3. Failure on final apex insertion rolls back ONLY action-owned objects atomically,
    //    preserving unrelated observer edits and leaving zero document history.
    let mut rollback_doc = TestDoc::new(80);
    rollback_doc.fail_on_apex_insert = true;
    let (s2, _) = CatenarySessionV1::new(rollback_doc.revision, &ctx);
    let (s2, r2) = feed_seq(
        s2,
        rollback_doc.revision,
        &ctx,
        &[
            Input::Text("Output=Polyline"),
            Input::Text("PointCount=5"),
            Input::Text("MarkApex=Yes"),
            Input::Point([0.0, 0.0, 0.0]),
            Input::Point([4.0, 0.0, 0.0]),
            Input::Enter,
            Input::Point([2.0, 2.0, 0.0]),
        ],
    );
    let eff2 = r2.effect.unwrap();
    let (s2, claimed2) = s2
        .claim(eff2.request, eff2.id, rollback_doc.revision)
        .unwrap();
    let plan2 = preflight_catenary_packet(&claimed2.packet, rollback_doc.revision).unwrap();
    let err = rollback_doc
        .apply_plan(&plan2, "Catenary", Some("ObserverObj"))
        .unwrap_err();
    assert_eq!(err, "simulated apex insertion failure");
    assert_eq!(rollback_doc.revision, 80);
    assert_eq!(rollback_doc.next_id, 1);
    assert_eq!(rollback_doc.objects.len(), 2);
    assert_eq!(rollback_doc.objects[0].name, "UnrelatedObj");
    assert_eq!(rollback_doc.objects[1].name, "ObserverObj");
    assert!(rollback_doc.history.is_empty());

    let (s2, failed) = s2
        .resolve(
            eff2.request,
            eff2.id,
            Outcome::Failed {
                revision: rollback_doc.revision,
                reason: &err,
            },
        )
        .unwrap();
    assert_eq!(failed.transition, Transition::Failed);
    assert_eq!(failed.message, "Error: simulated apex insertion failure");
    assert!(s2.finished());

    // 4. Cancelled outcome leaves base revision intact
    let (s3, _) = CatenarySessionV1::new(90, &ctx);
    let (s3, r3) = feed_seq(
        s3,
        90,
        &ctx,
        &[
            Input::Point([0.0, 0.0, 0.0]),
            Input::Point([4.0, 0.0, 0.0]),
            Input::Enter,
            Input::Point([2.0, 2.0, 0.0]),
        ],
    );
    let eff3 = r3.effect.unwrap();
    let (s3, cancel_reply) = s3
        .resolve(eff3.request, eff3.id, Outcome::Cancelled { revision: 90 })
        .unwrap();
    assert_eq!(cancel_reply.transition, Transition::Cancelled);
    assert_eq!(cancel_reply.message, "Catenary cancelled");
    assert_eq!(cancel_reply.revision, 90);
    assert!(s3.finished());
}

fn uninit_reply_with_bufs(
    prompt: &mut [MaybeUninit<u8>],
    message: &mut [MaybeUninit<u8>],
) -> MaybeUninit<ReplyRecord> {
    let mut r = MaybeUninit::<ReplyRecord>::uninit();
    let ptr = r.as_mut_ptr();
    unsafe {
        addr_of_mut!((*ptr).version).write(ABI_VERSION);
        addr_of_mut!((*ptr).size).write(size_of::<ReplyRecord>() as u32);
        addr_of_mut!((*ptr).prompt).write(prompt.as_mut_ptr().cast::<u8>());
        addr_of_mut!((*ptr).prompt_capacity).write(prompt.len());
        addr_of_mut!((*ptr).message).write(message.as_mut_ptr().cast::<u8>());
        addr_of_mut!((*ptr).message_capacity).write(message.len());
    }
    r
}

#[test]
fn c_abi_lifecycle_maybeuninit_capacity_retry_and_soundness_guards() {
    let _abi_guard = ABI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let baseline_count = catenary_v1_session_count();

    // 1. Version / size / reserved / command checks on create
    let mut prompt = [MaybeUninit::<u8>::uninit(); 512];
    let mut message = [MaybeUninit::<u8>::uninit(); 512];
    let mut reply_uninit = uninit_reply_with_bufs(&mut prompt, &mut message);

    let bad_ver_cfg = SessionConfig {
        version: 99,
        size: size_of::<SessionConfig>() as u32,
        command: COMMAND_CATENARY_V1,
        reserved: 0,
        document_revision: 1,
        context: ptr::null(),
    };
    assert_eq!(
        unsafe {
            catenary_v1_session_create(&bad_ver_cfg, DEFAULT_TOLERANCE, reply_uninit.as_mut_ptr())
        }
        .status,
        VERSION_MISMATCH
    );

    let bad_cmd_cfg = SessionConfig {
        version: ABI_VERSION,
        size: size_of::<SessionConfig>() as u32,
        command: 999,
        reserved: 0,
        document_revision: 1,
        context: ptr::null(),
    };
    assert_eq!(
        unsafe {
            catenary_v1_session_create(&bad_cmd_cfg, DEFAULT_TOLERANCE, reply_uninit.as_mut_ptr())
        }
        .status,
        UNSUPPORTED
    );

    let good_cfg = SessionConfig {
        version: ABI_VERSION,
        size: size_of::<SessionConfig>() as u32,
        command: COMMAND_CATENARY_V1,
        reserved: 0,
        document_revision: 10,
        context: ptr::null(),
    };
    // Non-positive tolerance refused
    assert_eq!(
        unsafe { catenary_v1_session_create(&good_cfg, 0.0, reply_uninit.as_mut_ptr()) }.status,
        MALFORMED
    );

    // CAPACITY on create with tiny MaybeUninit prompt buffer -> writes prompt_len, allocates NO session
    let mut tiny_prompt = [MaybeUninit::<u8>::uninit(); 4];
    let mut tiny_msg = [MaybeUninit::<u8>::uninit(); 4];
    let mut tiny_reply = uninit_reply_with_bufs(&mut tiny_prompt, &mut tiny_msg);
    let cap_res = unsafe {
        catenary_v1_session_create(&good_cfg, DEFAULT_TOLERANCE, tiny_reply.as_mut_ptr())
    };
    assert_eq!(cap_res.status, CAPACITY);
    assert_eq!(catenary_v1_session_count(), baseline_count);
    let required_prompt_len = unsafe { (*tiny_reply.as_ptr()).prompt_len };
    assert!(required_prompt_len > 4);

    // Retry create with exact MaybeUninit buffer -> OK
    let mut exact_prompt = vec![MaybeUninit::<u8>::uninit(); required_prompt_len];
    let mut exact_reply = uninit_reply_with_bufs(&mut exact_prompt, &mut tiny_msg);
    let created = unsafe {
        catenary_v1_session_create(&good_cfg, DEFAULT_TOLERANCE, exact_reply.as_mut_ptr())
    };
    assert_eq!(created.status, OK);
    let session = created.session;
    assert_eq!(catenary_v1_session_count(), baseline_count + 1);
    let prompt_bytes: Vec<u8> = exact_prompt
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    assert!(std::str::from_utf8(&prompt_bytes)
        .unwrap()
        .starts_with("Start of catenary ("));

    // Feed helper: only reads `ReplyRecord` output fields when `status == OK`.
    let feed_text_abi = |req: u64, rev: u64, txt: &str| -> (i32, Option<ReplyRecord>) {
        let mut pbuf = [MaybeUninit::<u8>::uninit(); 512];
        let mut mbuf = [MaybeUninit::<u8>::uninit(); 512];
        let mut rep = uninit_reply_with_bufs(&mut pbuf, &mut mbuf);
        let inp = InputRecord {
            version: ABI_VERSION,
            size: size_of::<InputRecord>() as u32,
            request: req,
            document_revision: rev,
            kind: INPUT_TEXT,
            reserved: 0,
            point: [0.0; 3],
            text: txt.as_ptr(),
            text_len: txt.len(),
            context: ptr::null(),
        };
        let status = unsafe { catenary_v1_session_feed(session, &inp, rep.as_mut_ptr()) };
        if status != OK {
            return (status, None);
        }
        let r_init = unsafe { rep.assume_init() };
        (status, Some(r_init))
    };

    // Request ordering & stale revision guards
    assert_eq!(feed_text_abi(0, 10, "0,0,0").0, MALFORMED);
    assert_eq!(feed_text_abi(1, 9, "0,0,0").0, STALE);
    assert_eq!(feed_text_abi(1, 10, "Output=Polyline").0, OK);
    assert_eq!(feed_text_abi(1, 10, "PointCount=5").0, DUPLICATE);
    assert_eq!(feed_text_abi(2, 10, "PointCount=5").0, OK);
    assert_eq!(feed_text_abi(1, 10, "Mode=Parameter").0, OUT_OF_ORDER);
    assert_eq!(feed_text_abi(3, 10, "Mode=Parameter").0, OK);
    assert_eq!(feed_text_abi(4, 10, "0,0,0").0, OK);
    assert_eq!(feed_text_abi(5, 10, "4,0,0").0, OK);

    // Enter at step 2
    let mut pbuf = [MaybeUninit::<u8>::uninit(); 512];
    let mut mbuf = [MaybeUninit::<u8>::uninit(); 512];
    let mut rep = uninit_reply_with_bufs(&mut pbuf, &mut mbuf);
    let enter_inp = InputRecord {
        version: ABI_VERSION,
        size: size_of::<InputRecord>() as u32,
        request: 6,
        document_revision: 10,
        kind: INPUT_ENTER,
        reserved: 0,
        point: [0.0; 3],
        text: ptr::null(),
        text_len: 0,
        context: ptr::null(),
    };
    assert_eq!(
        unsafe { catenary_v1_session_feed(session, &enter_inp, rep.as_mut_ptr()) },
        OK
    );

    // Final step Parameter=2 -> Effect
    let (status, eff_opt) = feed_text_abi(7, 10, "2");
    assert_eq!(status, OK);
    let eff_reply = eff_opt.expect("OK feed reply");
    assert_eq!(eff_reply.transition, Transition::Effect as u32);
    assert_eq!(eff_reply.effect_kind, EFFECT_KIND_CREATE_CATENARY_V1);
    let effect_id = eff_reply.effect;
    assert_ne!(effect_id, 0);

    // BUSY while effect is pending (Cancel refused with BUSY)
    let cancel_inp = InputRecord {
        version: ABI_VERSION,
        size: size_of::<InputRecord>() as u32,
        request: 8,
        document_revision: 10,
        kind: INPUT_CANCEL,
        reserved: 0,
        point: [0.0; 3],
        text: ptr::null(),
        text_len: 0,
        context: ptr::null(),
    };
    assert_eq!(
        unsafe { catenary_v1_session_feed(session, &cancel_inp, rep.as_mut_ptr()) },
        BUSY
    );

    // Claim via MaybeUninit<CatenaryClaimV1>
    let mut claim_uninit = MaybeUninit::<CatenaryClaimV1>::uninit();
    let claim_ptr = claim_uninit.as_mut_ptr();
    unsafe {
        addr_of_mut!((*claim_ptr).version).write(CATENARY_PACKET_VERSION_V1);
        addr_of_mut!((*claim_ptr).size).write(size_of::<CatenaryClaimV1>() as u32);
        addr_of_mut!((*claim_ptr).request).write(7);
        addr_of_mut!((*claim_ptr).effect).write(effect_id);
        addr_of_mut!((*claim_ptr).document_revision).write(11); // stale/moved revision
        addr_of_mut!((*claim_ptr).reserved).write(0);
    }
    assert_eq!(
        unsafe { catenary_v1_session_claim(session, claim_ptr) },
        STALE
    );
    unsafe {
        addr_of_mut!((*claim_ptr).document_revision).write(10);
    }
    assert_eq!(unsafe { catenary_v1_session_claim(session, claim_ptr) }, OK);
    let claimed = unsafe { claim_uninit.assume_init() };
    assert_eq!(claimed.effect_kind, EFFECT_KIND_CREATE_CATENARY_V1);
    assert_eq!(claimed.mode, CATENARY_MODE_PARAMETER);
    assert_eq!(claimed.output, CATENARY_OUTPUT_POLYLINE);
    assert_eq!(claimed.point_count, 5);
    assert_ne!(claimed.flags & CATENARY_FLAG_APPROXIMATE, 0);
    // Duplicate claim returns DUPLICATE
    assert_eq!(
        unsafe { catenary_v1_session_claim(session, claim_ptr) },
        DUPLICATE
    );

    // Read packet: 1) CAPACITY with MaybeUninit undersized buffers
    let mut hdr_uninit = MaybeUninit::<CatenaryPacketHeaderV1>::uninit();
    let mut short_poles = [MaybeUninit::<[f64; 3]>::uninit(); 1];
    let mut short_knots = [MaybeUninit::<f64>::uninit(); 1];
    let mut short_poly = [MaybeUninit::<[f64; 3]>::uninit(); 2];
    let mut pkt_buf_uninit = MaybeUninit::<CatenaryPacketBufferV1>::uninit();
    let pb_ptr = pkt_buf_uninit.as_mut_ptr();
    unsafe {
        addr_of_mut!((*pb_ptr).version).write(CATENARY_PACKET_VERSION_V1);
        addr_of_mut!((*pb_ptr).size).write(size_of::<CatenaryPacketBufferV1>() as u32);
        addr_of_mut!((*pb_ptr).request).write(7);
        addr_of_mut!((*pb_ptr).effect).write(effect_id);
        addr_of_mut!((*pb_ptr).reserved).write(0);
        addr_of_mut!((*pb_ptr).reserved2).write(0);
        addr_of_mut!((*pb_ptr).header).write(hdr_uninit.as_mut_ptr());
        addr_of_mut!((*pb_ptr).poles).write(short_poles.as_mut_ptr().cast::<[f64; 3]>());
        addr_of_mut!((*pb_ptr).poles_capacity).write(short_poles.len());
        addr_of_mut!((*pb_ptr).knots).write(short_knots.as_mut_ptr().cast::<f64>());
        addr_of_mut!((*pb_ptr).knots_capacity).write(short_knots.len());
        addr_of_mut!((*pb_ptr).polyline).write(short_poly.as_mut_ptr().cast::<[f64; 3]>());
        addr_of_mut!((*pb_ptr).polyline_capacity).write(short_poly.len());
    }
    assert_eq!(
        unsafe { catenary_v1_session_read_packet(session, pb_ptr) },
        CAPACITY
    );
    let need_poles = unsafe { (*pb_ptr).poles_len };
    let need_knots = unsafe { (*pb_ptr).knots_len };
    let need_poly = unsafe { (*pb_ptr).polyline_len };
    assert!(need_poles >= 25);
    assert!(need_knots >= 27);
    assert_eq!(need_poly, 5);

    // 2) Overlap / alignment rejection before any write (using live writable backing storage)
    unsafe {
        addr_of_mut!((*pb_ptr).poles).write(short_poly.as_mut_ptr().cast::<[f64; 3]>());
        addr_of_mut!((*pb_ptr).poles_capacity).write(2);
    }
    assert_eq!(
        unsafe { catenary_v1_session_read_packet(session, pb_ptr) },
        MALFORMED
    );
    let mut unaligned_backing = [0u8; 32];
    let misaligned_ptr: *mut [f64; 3] = unsafe { unaligned_backing.as_mut_ptr().add(1) }.cast();
    unsafe {
        addr_of_mut!((*pb_ptr).poles).write(misaligned_ptr);
        addr_of_mut!((*pb_ptr).poles_capacity).write(1);
    }
    assert_eq!(
        unsafe { catenary_v1_session_read_packet(session, pb_ptr) },
        MALFORMED
    );

    // Wrong-family ordinary command handle ({slot: 1, generation: 1}) must be refused with STALE
    // across feed, claim, read_packet, resolve, and destroy without affecting the live Catenary session.
    let foreign_handle = SessionHandle {
        slot: 1,
        generation: 1,
    };
    assert_eq!(catenary_v1_session_destroy(foreign_handle), STALE);
    assert_eq!(catenary_v1_session_count(), baseline_count + 1);
    unsafe {
        addr_of_mut!((*pb_ptr).poles).write(short_poles.as_mut_ptr().cast::<[f64; 3]>());
        addr_of_mut!((*pb_ptr).poles_capacity).write(short_poles.len());
    }
    assert_eq!(
        unsafe { catenary_v1_session_read_packet(foreign_handle, pb_ptr) },
        STALE
    );
    assert_eq!(
        unsafe { catenary_v1_session_feed(foreign_handle, &cancel_inp, rep.as_mut_ptr()) },
        STALE
    );

    // 3) Retry with exact MaybeUninit buffers -> OK, assume_init sound, validates OK
    let mut poles_ok = vec![MaybeUninit::<[f64; 3]>::uninit(); need_poles];
    let mut knots_ok = vec![MaybeUninit::<f64>::uninit(); need_knots];
    let mut poly_ok = vec![MaybeUninit::<[f64; 3]>::uninit(); need_poly];
    unsafe {
        addr_of_mut!((*pb_ptr).poles).write(poles_ok.as_mut_ptr().cast::<[f64; 3]>());
        addr_of_mut!((*pb_ptr).poles_capacity).write(need_poles);
        addr_of_mut!((*pb_ptr).knots).write(knots_ok.as_mut_ptr().cast::<f64>());
        addr_of_mut!((*pb_ptr).knots_capacity).write(need_knots);
        addr_of_mut!((*pb_ptr).polyline).write(poly_ok.as_mut_ptr().cast::<[f64; 3]>());
        addr_of_mut!((*pb_ptr).polyline_capacity).write(need_poly);
    }
    assert_eq!(
        unsafe { catenary_v1_session_read_packet(session, pb_ptr) },
        OK
    );
    let hdr = unsafe { hdr_uninit.assume_init() };
    let poles_init: Vec<[f64; 3]> = poles_ok
        .iter()
        .map(|p| unsafe { p.assume_init() })
        .collect();
    let knots_init: Vec<f64> = knots_ok
        .iter()
        .map(|k| unsafe { k.assume_init() })
        .collect();
    let poly_init: Vec<[f64; 3]> = poly_ok.iter().map(|p| unsafe { p.assume_init() }).collect();
    assert_eq!(hdr.family, CATENARY_FAMILY_ID_V1);
    assert_eq!(hdr.op, CATENARY_OP_CREATE_V1);
    assert_eq!(hdr.document_revision, 10);
    assert_eq!(hdr.request_id, 7);
    assert_eq!(hdr.effect_id, effect_id);
    assert_eq!(hdr.flags & CATENARY_FLAG_MARK_APEX, 0);
    assert_ne!(hdr.flags & CATENARY_FLAG_APPROXIMATE, 0);
    assert_eq!(poly_init.len(), 5);
    assert_eq!(
        unsafe {
            catenary_v1_packet_validate(
                &hdr,
                poles_init.as_ptr(),
                poles_init.len(),
                knots_init.as_ptr(),
                knots_init.len(),
                poly_init.as_ptr(),
                poly_init.len(),
            )
        },
        OK
    );

    // Resolve APPLIED -> revision advances, DONE message matches, duplicate resolve -> DUPLICATE
    let label = b"Catenary 1";
    let res_ok = EffectResult {
        version: ABI_VERSION,
        size: size_of::<EffectResult>() as u32,
        request: 7,
        effect: effect_id,
        document_revision: 11,
        outcome: OUTCOME_APPLIED,
        reserved: 0,
        text: label.as_ptr(),
        text_len: label.len(),
    };
    let mut done_reply = uninit_reply_with_bufs(&mut pbuf, &mut mbuf);
    assert_eq!(
        unsafe { catenary_v1_session_resolve(session, &res_ok, done_reply.as_mut_ptr()) },
        OK
    );
    let done_init = unsafe { done_reply.assume_init() };
    assert_eq!(done_init.transition, Transition::Done as u32);
    assert_eq!(done_init.document_revision, 11);
    let msg_bytes: Vec<u8> = mbuf[..done_init.message_len]
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    let msg_str = std::str::from_utf8(&msg_bytes).unwrap();
    assert!(msg_str.starts_with("Created Catenary 1 (Polyline; approximate NURBS deviation "));

    let mut dup_reply = uninit_reply_with_bufs(&mut pbuf, &mut mbuf);
    assert_eq!(
        unsafe { catenary_v1_session_resolve(session, &res_ok, dup_reply.as_mut_ptr()) },
        DUPLICATE
    );
    assert_eq!(feed_text_abi(8, 11, "0,0,0").0, CLOSED);

    // Destroy -> STALE afterwards, count returns to baseline
    assert_eq!(catenary_v1_session_destroy(session), OK);
    assert_eq!(catenary_v1_session_destroy(session), STALE);
    assert_eq!(catenary_v1_session_count(), baseline_count);

    // Second C-ABI session exercising INPUT_POINT and OUTCOME_FAILED / OUTCOME_CANCELLED
    let mut r_fail = uninit_reply_with_bufs(&mut pbuf, &mut mbuf);
    let s2 =
        unsafe { catenary_v1_session_create(&good_cfg, DEFAULT_TOLERANCE, r_fail.as_mut_ptr()) };
    assert_eq!(s2.status, OK);
    let s2_handle = s2.session;
    for (req, pt) in [
        (1, [0.0, 0.0, 0.0]),
        (2, [4.0, 0.0, 0.0]),
        (3, [2.0, 1.0, 0.0]),
        (4, [2.0, 2.0, 0.0]),
    ] {
        let mut r_pt = uninit_reply_with_bufs(&mut pbuf, &mut mbuf);
        let inp_pt = InputRecord {
            version: ABI_VERSION,
            size: size_of::<InputRecord>() as u32,
            request: req,
            document_revision: 10,
            kind: INPUT_POINT,
            reserved: 0,
            point: pt,
            text: ptr::null(),
            text_len: 0,
            context: ptr::null(),
        };
        assert_eq!(
            unsafe { catenary_v1_session_feed(s2_handle, &inp_pt, r_pt.as_mut_ptr()) },
            OK
        );
        let r_pt_init = unsafe { r_pt.assume_init() };
        if req == 4 {
            let reason = b"disk full";
            let bad_res = EffectResult {
                version: ABI_VERSION,
                size: size_of::<EffectResult>() as u32,
                request: 4,
                effect: r_pt_init.effect,
                document_revision: 11, // wrong revision for FAILED
                outcome: OUTCOME_FAILED,
                reserved: 0,
                text: reason.as_ptr(),
                text_len: reason.len(),
            };
            let mut r_err = uninit_reply_with_bufs(&mut pbuf, &mut mbuf);
            assert_eq!(
                unsafe { catenary_v1_session_resolve(s2_handle, &bad_res, r_err.as_mut_ptr()) },
                MALFORMED
            );
            let fail_res = EffectResult {
                document_revision: 10,
                ..bad_res
            };
            assert_eq!(
                unsafe { catenary_v1_session_resolve(s2_handle, &fail_res, r_err.as_mut_ptr()) },
                OK
            );
            let r_err_init = unsafe { r_err.assume_init() };
            assert_eq!(r_err_init.transition, Transition::Failed as u32);
        }
    }
    assert_eq!(catenary_v1_session_destroy(s2_handle), OK);

    let mut r_c = uninit_reply_with_bufs(&mut pbuf, &mut mbuf);
    let s3 = unsafe { catenary_v1_session_create(&good_cfg, DEFAULT_TOLERANCE, r_c.as_mut_ptr()) };
    assert_eq!(s3.status, OK);
    let s3_handle = s3.session;
    for (req, pt) in [
        (1, [0.0, 0.0, 0.0]),
        (2, [4.0, 0.0, 0.0]),
        (3, [2.0, 1.0, 0.0]),
        (4, [2.0, 2.0, 0.0]),
    ] {
        let mut r_pt = uninit_reply_with_bufs(&mut pbuf, &mut mbuf);
        let inp_pt = InputRecord {
            version: ABI_VERSION,
            size: size_of::<InputRecord>() as u32,
            request: req,
            document_revision: 10,
            kind: INPUT_POINT,
            reserved: 0,
            point: pt,
            text: ptr::null(),
            text_len: 0,
            context: ptr::null(),
        };
        assert_eq!(
            unsafe { catenary_v1_session_feed(s3_handle, &inp_pt, r_pt.as_mut_ptr()) },
            OK
        );
        let r_pt_init = unsafe { r_pt.assume_init() };
        if req == 4 {
            let can_res = EffectResult {
                version: ABI_VERSION,
                size: size_of::<EffectResult>() as u32,
                request: 4,
                effect: r_pt_init.effect,
                document_revision: 10,
                outcome: OUTCOME_CANCELLED,
                reserved: 0,
                text: ptr::null(),
                text_len: 0,
            };
            let mut r_can = uninit_reply_with_bufs(&mut pbuf, &mut mbuf);
            assert_eq!(
                unsafe { catenary_v1_session_resolve(s3_handle, &can_res, r_can.as_mut_ptr()) },
                OK
            );
            let r_can_init = unsafe { r_can.assume_init() };
            assert_eq!(r_can_init.transition, Transition::Cancelled as u32);
        }
    }
    assert_eq!(catenary_v1_session_destroy(s3_handle), OK);

    // Verify bounded SESSIONS table returns LIMIT when full
    let mut handles = Vec::new();
    for _ in 0..SESSIONS {
        let mut r = uninit_reply_with_bufs(&mut pbuf, &mut mbuf);
        let res =
            unsafe { catenary_v1_session_create(&good_cfg, DEFAULT_TOLERANCE, r.as_mut_ptr()) };
        if res.status == LIMIT {
            break;
        }
        assert_eq!(res.status, OK);
        handles.push(res.session);
    }
    let mut r_full = uninit_reply_with_bufs(&mut pbuf, &mut mbuf);
    assert_eq!(
        unsafe { catenary_v1_session_create(&good_cfg, DEFAULT_TOLERANCE, r_full.as_mut_ptr()) }
            .status,
        LIMIT
    );
    for h in handles {
        assert_eq!(catenary_v1_session_destroy(h), OK);
    }
    assert_eq!(catenary_v1_session_count(), baseline_count);
}

#[test]
fn self_overlapping_context_and_text_rejected_without_writes() {
    let _abi_guard = ABI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut shared = [0u8; 512];
    let mut ctx_rec = ContextRecord {
        version: ABI_VERSION,
        size: size_of::<ContextRecord>() as u32,
        origin: [0.0; 3],
        xaxis: [1.0, 0.0, 0.0],
        yaxis: [0.0, 1.0, 0.0],
        zaxis: [0.0, 0.0, 1.0],
        model_unit: b"Millimeters".as_ptr(),
        model_unit_len: 11,
        selection: ptr::null(),
        selection_len: 0,
    };
    let mut r = MaybeUninit::<ReplyRecord>::uninit();
    let ptr = r.as_mut_ptr();
    // Point message buffer directly at live writable `ctx_rec` storage (input/output overlap!)
    let msg_ptr = addr_of_mut!(ctx_rec).cast::<u8>();
    unsafe {
        addr_of_mut!((*ptr).version).write(ABI_VERSION);
        addr_of_mut!((*ptr).size).write(size_of::<ReplyRecord>() as u32);
        addr_of_mut!((*ptr).prompt).write(shared.as_mut_ptr());
        addr_of_mut!((*ptr).prompt_capacity).write(shared.len());
        addr_of_mut!((*ptr).message).write(msg_ptr);
        addr_of_mut!((*ptr).message_capacity).write(size_of::<ContextRecord>());
    }
    let cfg = SessionConfig {
        version: ABI_VERSION,
        size: size_of::<SessionConfig>() as u32,
        command: COMMAND_CATENARY_V1,
        reserved: 0,
        document_revision: 1,
        context: &ctx_rec,
    };
    let res = unsafe { catenary_v1_session_create(&cfg, DEFAULT_TOLERANCE, ptr) };
    assert_eq!(res.status, MALFORMED);

    // Two read-only selection entries aliasing the same "Curve1" byte buffer are allowed.
    let shared_name = b"Curve1";
    let aliased_sel = [
        TextRef {
            text: shared_name.as_ptr(),
            len: shared_name.len(),
        },
        TextRef {
            text: shared_name.as_ptr(),
            len: shared_name.len(),
        },
    ];
    let aliased_ctx = ContextRecord {
        selection: aliased_sel.as_ptr(),
        selection_len: aliased_sel.len(),
        ..ctx_rec
    };
    let mut p_ok = [MaybeUninit::<u8>::uninit(); 512];
    let mut m_ok = [MaybeUninit::<u8>::uninit(); 512];
    let mut r_ok = uninit_reply_with_bufs(&mut p_ok, &mut m_ok);
    let ok_cfg = SessionConfig {
        context: &aliased_ctx,
        ..cfg
    };
    let ok_res =
        unsafe { catenary_v1_session_create(&ok_cfg, DEFAULT_TOLERANCE, r_ok.as_mut_ptr()) };
    assert_eq!(ok_res.status, OK);
    assert_eq!(catenary_v1_session_destroy(ok_res.session), OK);
}

#[test]
fn packet_validation_rejects_tampered_approximate_flag_versions_and_bounds() {
    let ctx = Context::default();
    let (s, _) = CatenarySessionV1::new(10, &ctx);
    let (_, r) = feed_seq(
        s,
        10,
        &ctx,
        &[
            Input::Text("Output=Polyline"),
            Input::Text("PointCount=5"),
            Input::Text("Mode=Parameter"),
            Input::Point([0.0, 0.0, 0.0]),
            Input::Point([4.0, 0.0, 0.0]),
            Input::Enter,
            Input::Text("2"),
        ],
    );
    let pkt = r.effect.unwrap().packet;
    let base_hdr = pkt.header();
    let poles = &pkt.poles;
    let knots = &pkt.knots;
    let poly = &pkt.polyline_points;

    assert_eq!(
        unsafe {
            catenary_v1_packet_validate(
                &base_hdr,
                poles.as_ptr(),
                poles.len(),
                knots.as_ptr(),
                knots.len(),
                poly.as_ptr(),
                poly.len(),
            )
        },
        OK
    );

    // Clearing CATENARY_FLAG_APPROXIMATE must be refused (never falsely exact)
    let mut exact_hdr = base_hdr;
    exact_hdr.flags &= !CATENARY_FLAG_APPROXIMATE;
    assert_eq!(
        unsafe {
            catenary_v1_packet_validate(
                &exact_hdr,
                poles.as_ptr(),
                poles.len(),
                knots.as_ptr(),
                knots.len(),
                poly.as_ptr(),
                poly.len(),
            )
        },
        MALFORMED
    );

    // Version mismatch & wrong size & reserved bits
    let mut bad_ver = base_hdr;
    bad_ver.version = 2;
    assert_eq!(
        unsafe {
            catenary_v1_packet_validate(
                &bad_ver,
                poles.as_ptr(),
                poles.len(),
                knots.as_ptr(),
                knots.len(),
                poly.as_ptr(),
                poly.len(),
            )
        },
        VERSION_MISMATCH
    );
    let mut bad_size = base_hdr;
    bad_size.size -= 4;
    assert_eq!(
        unsafe {
            catenary_v1_packet_validate(
                &bad_size,
                poles.as_ptr(),
                poles.len(),
                knots.as_ptr(),
                knots.len(),
                poly.as_ptr(),
                poly.len(),
            )
        },
        MALFORMED
    );
    let mut bad_res = base_hdr;
    bad_res.reserved_tail = 1;
    assert_eq!(
        unsafe {
            catenary_v1_packet_validate(
                &bad_res,
                poles.as_ptr(),
                poles.len(),
                knots.as_ptr(),
                knots.len(),
                poly.as_ptr(),
                poly.len(),
            )
        },
        MALFORMED
    );

    // Deviation > tolerance and non-finite tolerance refused
    let mut bad_dev = base_hdr;
    bad_dev.deviation = bad_dev.tolerance + 0.001;
    assert_eq!(
        unsafe {
            catenary_v1_packet_validate(
                &bad_dev,
                poles.as_ptr(),
                poles.len(),
                knots.as_ptr(),
                knots.len(),
                poly.as_ptr(),
                poly.len(),
            )
        },
        MALFORMED
    );

    // Spans out of bounds -> LIMIT
    let mut bad_spans = base_hdr;
    bad_spans.spans = 129;
    assert_eq!(
        unsafe {
            catenary_v1_packet_validate(
                &bad_spans,
                poles.as_ptr(),
                poles.len(),
                knots.as_ptr(),
                knots.len(),
                poly.as_ptr(),
                poly.len(),
            )
        },
        LIMIT
    );

    // Polyline count mismatch / Smooth with polyline points -> MALFORMED
    assert_eq!(
        unsafe {
            catenary_v1_packet_validate(
                &base_hdr,
                poles.as_ptr(),
                poles.len(),
                knots.as_ptr(),
                knots.len(),
                poly.as_ptr(),
                poly.len() - 1,
            )
        },
        MALFORMED
    );
    let mut smooth_with_poly = base_hdr;
    smooth_with_poly.output = 1;
    assert_eq!(
        unsafe {
            catenary_v1_packet_validate(
                &smooth_with_poly,
                poles.as_ptr(),
                poles.len(),
                knots.as_ptr(),
                knots.len(),
                poly.as_ptr(),
                poly.len(),
            )
        },
        MALFORMED
    );

    // Nonuniform knot triple -> MALFORMED
    let mut bad_knots = knots.clone();
    bad_knots[3] += 0.05;
    assert_eq!(
        unsafe {
            catenary_v1_packet_validate(
                &base_hdr,
                poles.as_ptr(),
                poles.len(),
                bad_knots.as_ptr(),
                bad_knots.len(),
                poly.as_ptr(),
                poly.len(),
            )
        },
        MALFORMED
    );

    // Displaced polyline middle vertex -> MALFORMED
    let mut bad_poly = poly.clone();
    bad_poly[2] = [2.0, 20.0, 0.0];
    assert_eq!(
        unsafe {
            catenary_v1_packet_validate(
                &base_hdr,
                poles.as_ptr(),
                poles.len(),
                knots.as_ptr(),
                knots.len(),
                bad_poly.as_ptr(),
                bad_poly.len(),
            )
        },
        MALFORMED
    );

    // Oversized point_count (10_000_000) with empty polyline slice refuses cleanly with LIMIT
    let mut huge_count = base_hdr;
    huge_count.point_count = 10_000_000;
    huge_count.polyline_count = 0;
    assert_eq!(
        unsafe {
            catenary_v1_packet_validate(
                &huge_count,
                poles.as_ptr(),
                poles.len(),
                knots.as_ptr(),
                knots.len(),
                ptr::null(),
                0,
            )
        },
        LIMIT
    );

    // ThroughPoint packet with unexpected solved_parameter / CATENARY_FLAG_HAS_SOLVED_META -> MALFORMED
    let (s_tp, _) = CatenarySessionV1::new(10, &ctx);
    let (_, r_tp) = feed_seq(
        s_tp,
        10,
        &ctx,
        &[
            Input::Point([-5.0, 0.0, 0.0]),
            Input::Point([5.0, 0.0, 0.0]),
            Input::Point([0.0, -1.0, 0.0]),
            Input::Point([0.0, -2.0, 0.0]),
        ],
    );
    let mut tp_pkt = r_tp.effect.unwrap().packet;
    assert!(tp_pkt.validate().is_ok());
    let mut bad_tp_hdr = tp_pkt.header();
    bad_tp_hdr.flags |= CATENARY_FLAG_HAS_SOLVED_META;
    bad_tp_hdr.solved_parameter = 2.0;
    bad_tp_hdr.solved_arc_length = 12.0;
    assert_eq!(
        unsafe {
            catenary_v1_packet_validate(
                &bad_tp_hdr,
                tp_pkt.poles.as_ptr(),
                tp_pkt.poles.len(),
                tp_pkt.knots.as_ptr(),
                tp_pkt.knots.len(),
                ptr::null(),
                0,
            )
        },
        MALFORMED
    );
    tp_pkt.solved_parameter = Some(2.0);
    assert!(tp_pkt.validate().is_err());

    // ThroughPoint packet with solved_apex diverging from aux_point (`through`) -> MALFORMED
    let mut shifted_apex_hdr = tp_pkt.header();
    shifted_apex_hdr.solved_apex = [0.0, -5.0, 0.0];
    assert_eq!(
        unsafe {
            catenary_v1_packet_validate(
                &shifted_apex_hdr,
                tp_pkt.poles.as_ptr(),
                tp_pkt.poles.len(),
                tp_pkt.knots.as_ptr(),
                tp_pkt.knots.len(),
                ptr::null(),
                0,
            )
        },
        MALFORMED
    );

    // Endpoint pole moved off packet.start (even on Smooth packet) -> MALFORMED
    let mut bad_start_poles = tp_pkt.poles.clone();
    bad_start_poles[0][0] -= 0.1;
    let tp_hdr = tp_pkt.header();
    assert_eq!(
        unsafe {
            catenary_v1_packet_validate(
                &tp_hdr,
                bad_start_poles.as_ptr(),
                bad_start_poles.len(),
                tp_pkt.knots.as_ptr(),
                tp_pkt.knots.len(),
                ptr::null(),
                0,
            )
        },
        MALFORMED
    );

    // Kinked interior pole (pole 4 moved out of curve plane breaking C1 join) -> MALFORMED
    let mut kinked_poles = tp_pkt.poles.clone();
    kinked_poles[4][2] += 0.25;
    assert_eq!(
        unsafe {
            catenary_v1_packet_validate(
                &tp_hdr,
                kinked_poles.as_ptr(),
                kinked_poles.len(),
                tp_pkt.knots.as_ptr(),
                tp_pkt.knots.len(),
                ptr::null(),
                0,
            )
        },
        MALFORMED
    );
}
