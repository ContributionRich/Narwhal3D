//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration, ABI, wire-packet, geometry-witness, and consumer-contract tests
//! for `narwhal_command_core::coil_command_v1` (#694).

use narwhal_command_core::coil_command_v1::*;
use narwhal_command_core::protocol::StepKind;
use std::collections::BTreeMap;
use std::f64::consts::FRAC_1_SQRT_2;
use std::mem::size_of;

const DOC_A: DocumentId = [0x31; 16];
const DOC_B: DocumentId = [0x42; 16];

fn obj_id(seed: u8) -> ObjectId {
    [seed; 16]
}

fn corr(session_id: u64, request_id: u64, doc: DocumentId, rev: u64) -> Correlation {
    Correlation {
        session_id,
        request_id,
        document_id: doc,
        document_revision: rev,
    }
}

fn straight_line_spine(seed: u8, name: &str, rev: u64, layer_id: u32, len: f64) -> SpineCurveInput {
    SpineCurveInput {
        object_id: obj_id(seed),
        revision: rev,
        display_name: name.to_string(),
        layer_id,
        missing: false,
        capability: SpineCapability::ExactNurbs {
            degree: 1,
            rational: false,
            knots: vec![0.0, 1.0],
            cvs: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, len, 1.0],
            start_point: [0.0, 0.0, 0.0],
            start_tangent: [0.0, 0.0, 1.0],
            end_point: [0.0, 0.0, len],
        },
    }
}

fn semicircle_spine(seed: u8, name: &str, rev: u64, layer_id: u32, r: f64) -> SpineCurveInput {
    let w = FRAC_1_SQRT_2;
    SpineCurveInput {
        object_id: obj_id(seed),
        revision: rev,
        display_name: name.to_string(),
        layer_id,
        missing: false,
        capability: SpineCapability::ExactNurbs {
            degree: 2,
            rational: true,
            knots: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0],
            cvs: vec![
                r,
                0.0,
                0.0,
                1.0,
                r * w,
                r * w,
                0.0,
                w,
                0.0,
                r,
                0.0,
                1.0,
                -r * w,
                r * w,
                0.0,
                w,
                -r,
                0.0,
                0.0,
                1.0,
            ],
            start_point: [r, 0.0, 0.0],
            start_tangent: [0.0, 1.0, 0.0],
            end_point: [-r, 0.0, 0.0],
        },
    }
}

/// Independent cubic C1 NURBS evaluator that verifies the transmitted compact
/// cubic knot triples directly and evaluates the corresponding span in `[u_min, u_max]`.
fn eval_cubic_c1_nurbs(nurbs: &PlannedNurbsV1, u_norm: f64) -> Point3 {
    assert_eq!(nurbs.degree, 3);
    assert!(!nurbs.rational);
    let spans = nurbs.spans as usize;
    assert!(spans >= 1);
    assert_eq!(nurbs.knots.len(), 3 * (spans + 1));
    assert_eq!(nurbs.poles.len(), 3 * spans + 1);
    let mut breaks = Vec::with_capacity(spans + 1);
    for triple in nurbs.knots.chunks_exact(3) {
        assert!((triple[0] - triple[1]).abs() <= 1.0e-12);
        assert!((triple[0] - triple[2]).abs() <= 1.0e-12);
        if let Some(&prev) = breaks.last() {
            assert!(triple[0] > prev, "knot breaks must strictly increase");
        }
        breaks.push(triple[0]);
    }
    let u_min = breaks[0];
    let u_max = breaks[spans];
    let u = u_min + u_norm.clamp(0.0, 1.0) * (u_max - u_min);
    let mut span = spans - 1;
    for i in 0..spans {
        if u <= breaks[i + 1] || i + 1 == spans {
            span = i;
            break;
        }
    }
    let denom = breaks[span + 1] - breaks[span];
    let t = ((u - breaks[span]) / denom).clamp(0.0, 1.0);
    let s = 1.0 - t;
    let b0 = s * s * s;
    let b1 = 3.0 * s * s * t;
    let b2 = 3.0 * s * t * t;
    let b3 = t * t * t;
    let base = 3 * span;
    let p0 = nurbs.poles[base];
    let p1 = nurbs.poles[base + 1];
    let p2 = nurbs.poles[base + 2];
    let p3 = nurbs.poles[base + 3];
    [
        b0 * p0[0] + b1 * p1[0] + b2 * p2[0] + b3 * p3[0],
        b0 * p0[1] + b1 * p1[1] + b2 * p2[1] + b3 * p3[1],
        b0 * p0[2] + b1 * p1[2] + b2 * p2[2] + b3 * p3[2],
    ]
}

fn dist3(a: Point3, b: Point3) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn claim_via_wire_with_capacity_retry(
    session: &mut Session,
    req: ClaimRequestC,
) -> (PacketV1, Vec<u8>) {
    let mut written: usize = 0;
    let mut tiny = [0xAAu8; 8];
    let status_short =
        unsafe { session.claim_packet_raw(&req, tiny.as_mut_ptr(), tiny.len(), &mut written) };
    assert_eq!(status_short, AbiStatus::Capacity);
    assert!(written > tiny.len());
    assert_eq!(tiny, [0xAAu8; 8]);
    assert!(!session.is_claimed());

    let mut buf = vec![0u8; written];
    let mut actual: usize = 0;
    let status_ok =
        unsafe { session.claim_packet_raw(&req, buf.as_mut_ptr(), buf.len(), &mut actual) };
    assert_eq!(status_ok, AbiStatus::Ok);
    assert_eq!(actual, written);
    assert!(session.is_claimed());

    let decoded = PacketV1::decode_bytes(&buf).expect("wire packet must decode cleanly");
    (decoded, buf)
}

#[derive(Clone, Debug, PartialEq)]
struct MockCurveObject {
    id: ObjectId,
    revision: u64,
    name: String,
    layer_id: u32,
    poles: Vec<Point3>,
    knots: Vec<f64>,
}

struct MockDocument {
    revision: u64,
    curves: BTreeMap<ObjectId, MockCurveObject>,
    undo_stack: Vec<(u64, BTreeMap<ObjectId, MockCurveObject>, String)>,
    redo_stack: Vec<(u64, BTreeMap<ObjectId, MockCurveObject>, String)>,
    next_seed: u8,
}

impl MockDocument {
    fn new(revision: u64) -> Self {
        Self {
            revision,
            curves: BTreeMap::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            next_seed: 0xB0,
        }
    }

    fn insert_spine(&mut self, spine: &SpineCurveInput) {
        if let SpineCapability::ExactNurbs { knots, cvs, .. } = &spine.capability {
            let poles = cvs
                .chunks_exact(4)
                .map(|c| [c[0] / c[3], c[1] / c[3], c[2] / c[3]])
                .collect();
            self.curves.insert(
                spine.object_id,
                MockCurveObject {
                    id: spine.object_id,
                    revision: spine.revision,
                    name: spine.display_name.clone(),
                    layer_id: spine.layer_id,
                    poles,
                    knots: knots.clone(),
                },
            );
        }
    }

    fn apply_packet(
        &mut self,
        packet: &PacketV1,
        fail_build: bool,
    ) -> Result<AcknowledgeOutcome, AcknowledgeOutcome> {
        if self.revision != packet.correlation.document_revision {
            return Err(AcknowledgeOutcome::Failed {
                revision: self.revision,
                reason: "stale document revision".to_string(),
            });
        }
        if fail_build {
            return Err(AcknowledgeOutcome::Failed {
                revision: self.revision,
                reason: "injected curve creation failure".to_string(),
            });
        }
        let snapshot = self.curves.clone();
        let prev_rev = self.revision;
        let new_id = obj_id(self.next_seed);
        self.next_seed = self.next_seed.wrapping_add(1);
        let label = format!("{}_1", packet.operation.command_name());
        self.curves.insert(
            new_id,
            MockCurveObject {
                id: new_id,
                revision: prev_rev + 1,
                name: label.clone(),
                layer_id: packet.output_layer,
                poles: packet.nurbs.poles.clone(),
                knots: packet.nurbs.knots.clone(),
            },
        );
        self.revision += 1;
        self.undo_stack.push((
            prev_rev,
            snapshot,
            packet.operation.command_name().to_string(),
        ));
        self.redo_stack.clear();
        Ok(AcknowledgeOutcome::Applied {
            new_revision: self.revision,
            created_object_ids: vec![new_id],
            created_names: vec![label],
        })
    }

    fn undo(&mut self) {
        if let Some((prev_rev, snapshot, label)) = self.undo_stack.pop() {
            let cur_rev = self.revision;
            let cur_curves = std::mem::replace(&mut self.curves, snapshot);
            self.revision = prev_rev;
            self.redo_stack.push((cur_rev, cur_curves, label));
        }
    }

    fn redo(&mut self) {
        if let Some((next_rev, snapshot, label)) = self.redo_stack.pop() {
            let cur_rev = self.revision;
            let cur_curves = std::mem::replace(&mut self.curves, snapshot);
            self.revision = next_rev;
            self.undo_stack.push((cur_rev, cur_curves, label));
        }
    }
}

fn drive_text_session(
    op: CoilOperation,
    frame: CPlaneFrame,
    lines: &[&str],
    known_spines: Vec<SpineCurveInput>,
) -> (Session, Step) {
    let rev = 10;
    let mut req = 1u64;
    let (mut sess, mut last_step) = Session::begin(Input::new(
        corr(100, req, DOC_A, rev),
        op,
        frame,
        None,
        known_spines,
    ))
    .expect("Session::begin must succeed");
    last_step.validate().expect("begin step must validate");

    for line in lines {
        if sess.is_closed() || sess.pending_packet().is_some() {
            break;
        }
        req += 1;
        last_step = sess
            .feed(Event::new(
                corr(100, req, DOC_A, rev),
                EventValue::Text((*line).to_string()),
            ))
            .expect("feed must succeed");
        last_step.validate().expect("step must validate");
    }
    (sess, last_step)
}

#[test]
fn protocol_descriptors_match_helix_and_spiral() {
    let h = CoilOperation::Helix.descriptor();
    assert!(h.validate().is_ok());
    assert_eq!(h.name, "Helix");
    assert_eq!(
        h.steps,
        vec![
            ("Start of axis:".into(), StepKind::Point),
            ("End of axis:".into(), StepKind::Point),
            ("Radius and start point:".into(), StepKind::Distance),
        ]
    );
    let h_opt_names: Vec<&str> = h.options.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(
        h_opt_names,
        vec![
            "Vertical",
            "AroundCurve",
            "Diameter/Radius",
            "Mode",
            "Turns",
            "Pitch",
            "ReverseTwist",
        ]
    );

    let s = CoilOperation::Spiral.descriptor();
    assert!(s.validate().is_ok());
    assert_eq!(s.name, "Spiral");
    assert_eq!(
        s.steps,
        vec![
            ("Start of axis:".into(), StepKind::Point),
            ("End of axis:".into(), StepKind::Point),
            ("First radius and start point:".into(), StepKind::Distance),
            ("Second radius:".into(), StepKind::Distance),
        ]
    );
    let s_opt_names: Vec<&str> = s.options.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(
        s_opt_names,
        vec![
            "Flat",
            "Vertical",
            "AroundCurve",
            "Diameter/Radius",
            "Mode",
            "Turns",
            "Pitch",
            "ReverseTwist",
        ]
    );
}

#[test]
fn witness_turns_pitch_precedence_axis_12_pitch_3_gives_4_turns_then_turns_6_gives_pitch_2() {
    // Axis (0,0,0)-(0,0,12), Pitch=3 -> 4 turns.
    let (mut sess_pitch, step_pitch) = drive_text_session(
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        &["Pitch=3", "0,0,0", "0,0,12", "2", ""],
        vec![],
    );
    let packet_pitch = match step_pitch.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim for Pitch=3, got {other:?}"),
    };
    assert_eq!(packet_pitch.options.precedence, CoilPrecedence::Pitch);
    assert!(
        (packet_pitch.options.turns - 4.0).abs() < 1.0e-12,
        "axis length 12 and Pitch=3 must yield exactly 4 turns, got {}",
        packet_pitch.options.turns
    );
    assert!((packet_pitch.options.pitch - 3.0).abs() < 1.0e-12);
    let req_p = ClaimRequestC::new(
        packet_pitch.correlation.request_id,
        packet_pitch.effect_id,
        10,
        CoilOperation::Helix,
    );
    let (decoded_pitch, _) = claim_via_wire_with_capacity_retry(&mut sess_pitch, req_p);
    assert!((decoded_pitch.options.turns - 4.0).abs() < 1.0e-12);

    // Setting Turns=6 afterwards gives pitch=2.
    let (mut sess_turns, step_turns) = drive_text_session(
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        &["Pitch=3", "Turns=6", "0,0,0", "0,0,12", "2", ""],
        vec![],
    );
    let packet_turns = match step_turns.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim for Turns=6, got {other:?}"),
    };
    assert_eq!(packet_turns.options.precedence, CoilPrecedence::Turns);
    assert!((packet_turns.options.turns - 6.0).abs() < 1.0e-12);
    assert!(
        (packet_turns.options.pitch - 2.0).abs() < 1.0e-12,
        "axis length 12 and Turns=6 must yield pitch=2, got {}",
        packet_turns.options.pitch
    );
    let req_t = ClaimRequestC::new(
        packet_turns.correlation.request_id,
        packet_turns.effect_id,
        10,
        CoilOperation::Helix,
    );
    let (decoded_turns, _) = claim_via_wire_with_capacity_retry(&mut sess_turns, req_t);
    assert!((decoded_turns.options.pitch - 2.0).abs() < 1.0e-12);
}

#[test]
fn witness_diameter_input_4_means_radius_2_and_updates_prompts() {
    let (mut sess, begin_step) = Session::begin(Input::new(
        corr(2, 1, DOC_A, 5),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    ))
    .unwrap();
    assert!(matches!(begin_step.outcome, StepOutcome::AwaitInput { .. }));

    let st_d = sess
        .feed(Event::new(
            corr(2, 2, DOC_A, 5),
            EventValue::Text("Diameter/Radius=Diameter".into()),
        ))
        .unwrap();
    assert_eq!(sess.snapshot().size_mode, SizeMode::Diameter);
    assert!(matches!(
        st_d.outcome,
        StepOutcome::AwaitInput {
            diagnostic: Some(ref msg),
            ..
        } if msg == "Helix: size input is diameter"
    ));

    sess.feed(Event::new(
        corr(2, 3, DOC_A, 5),
        EventValue::Point([0.0, 0.0, 0.0]),
    ))
    .unwrap();
    let st_rad_prompt = sess
        .feed(Event::new(
            corr(2, 4, DOC_A, 5),
            EventValue::Point([0.0, 0.0, 10.0]),
        ))
        .unwrap();
    match st_rad_prompt.outcome {
        StepOutcome::AwaitInput { prompt, .. } => {
            assert!(prompt.starts_with("Diameter and start point ("));
            assert!(
                !prompt.contains('<'),
                "Diameter mode must disable Radius sticky default"
            );
        }
        other => panic!("expected AwaitInput at diameter prompt, got {other:?}"),
    }
    // Typed 4 stays locked until bare Enter.
    let st_lock = sess
        .feed(Event::new(
            corr(2, 5, DOC_A, 5),
            EventValue::Text("4".into()),
        ))
        .unwrap();
    assert!(matches!(st_lock.outcome, StepOutcome::AwaitInput { .. }));
    assert!(sess.pending_packet().is_none());

    let st_done = sess
        .feed(Event::new(corr(2, 6, DOC_A, 5), EventValue::Enter))
        .unwrap();
    let packet = match st_done.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    assert!((packet.options.radius0 - 2.0).abs() < 1.0e-12);
    assert!((packet.options.radius0_entered - 4.0).abs() < 1.0e-12);
    assert_eq!(packet.options.radius0_size_mode, SizeMode::Diameter);
    let start_pt = eval_cubic_c1_nurbs(&packet.nurbs, 0.0);
    assert!(dist3(start_pt, [2.0, 0.0, 0.0]) < 1.0e-9);
}

#[test]
fn witness_helix_typed_radius_2_stays_at_step_with_zero_effects_until_bare_enter() {
    let (mut sess, _) = Session::begin(Input::new(
        corr(3, 1, DOC_A, 8),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    ))
    .unwrap();
    sess.feed(Event::new(
        corr(3, 2, DOC_A, 8),
        EventValue::Point([0.0, 0.0, 0.0]),
    ))
    .unwrap();
    let st_to_rad = sess
        .feed(Event::new(
            corr(3, 3, DOC_A, 8),
            EventValue::Point([0.0, 0.0, 10.0]),
        ))
        .unwrap();
    match &st_to_rad.outcome {
        StepOutcome::AwaitInput { prompt, .. } => {
            assert!(prompt.starts_with("Radius and start point <1.000>"));
        }
        other => panic!("expected AwaitInput at radius step, got {other:?}"),
    }

    // Typing "2" stays at step 2 with zero effects.
    let st_typed = sess
        .feed(Event::new(
            corr(3, 4, DOC_A, 8),
            EventValue::Text("2".into()),
        ))
        .unwrap();
    assert_eq!(st_typed.history_intent, HistoryIntent::NoNewRecord);
    assert!(sess.pending_packet().is_none());
    assert_eq!(sess.snapshot().step_index, 2);
    assert_eq!(sess.snapshot().locked_radius, Some(2.0));
    match st_typed.outcome {
        StepOutcome::AwaitInput { prompt, diagnostic } => {
            assert!(prompt.starts_with("Radius and start point <1.000>"));
            assert!(diagnostic.is_none());
        }
        other => panic!("expected AwaitInput after typing radius, got {other:?}"),
    }

    // Bare Enter commits and emits exactly one build effect.
    let st_enter = sess
        .feed(Event::new(corr(3, 5, DOC_A, 8), EventValue::Enter))
        .unwrap();
    assert_eq!(
        st_enter.history_intent,
        HistoryIntent::ExistingSingleRecordOnApply
    );
    let packet = match st_enter.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim on bare Enter, got {other:?}"),
    };
    assert_eq!(packet.effect_id, 1);
    assert!((packet.options.radius0 - 2.0).abs() < 1.0e-12);
    assert!(dist3(eval_cubic_c1_nurbs(&packet.nurbs, 0.0), [2.0, 0.0, 0.0]) < 1.0e-9);
}

#[test]
fn witness_helix_quarter_turn_and_reverse_twist_closed_form_control() {
    // Radius 2, 6 turns over height 12 -> quarter turn u = (1/4)/6 = 1/24 is (0, 2, 0.5).
    let (_sess_fwd, step_fwd) = drive_text_session(
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        &["Turns=6", "0,0,0", "0,0,12", "2", ""],
        vec![],
    );
    let pkt_fwd = match step_fwd.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    assert!((pkt_fwd.options.turns - 6.0).abs() < 1.0e-12);
    assert!((pkt_fwd.options.pitch - 2.0).abs() < 1.0e-12);
    assert!(!pkt_fwd.options.reverse_twist);
    let decoded_fwd = PacketV1::decode_bytes(&pkt_fwd.encode_bytes().unwrap()).unwrap();
    let qtr_fwd = eval_cubic_c1_nurbs(&decoded_fwd.nurbs, 1.0 / 24.0);
    let err_fwd = dist3(qtr_fwd, [0.0, 2.0, 0.5]);
    assert!(
        err_fwd <= pkt_fwd.options.tolerance,
        "quarter turn {qtr_fwd:?} must match [0, 2, 0.5] within tolerance {} (err={err_fwd})",
        pkt_fwd.options.tolerance
    );

    // ReverseTwist negates Y -> (0, -2, 0.5).
    let (_sess_rev, step_rev) = drive_text_session(
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        &["Turns=6", "ReverseTwist", "0,0,0", "0,0,12", "2", ""],
        vec![],
    );
    let pkt_rev = match step_rev.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    assert!(pkt_rev.options.reverse_twist);
    let decoded_rev = PacketV1::decode_bytes(&pkt_rev.encode_bytes().unwrap()).unwrap();
    let qtr_rev = eval_cubic_c1_nurbs(&decoded_rev.nurbs, 1.0 / 24.0);
    let err_rev = dist3(qtr_rev, [0.0, -2.0, 0.5]);
    assert!(
        err_rev <= pkt_rev.options.tolerance,
        "ReverseTwist quarter turn {qtr_rev:?} must match [0, -2, 0.5] within tolerance {} (err={err_rev})",
        pkt_rev.options.tolerance
    );
}

#[test]
fn witness_spiral_flat_rejects_pitch_precedence_with_zero_allocations() {
    for lines in [
        &["Flat", "Pitch=2", "0,0,0", "0,0,5", "1", "", "3"][..],
        &["Pitch=2", "Flat", "0,0,0", "0,0,5", "1", "", "3"][..],
    ] {
        let (sess, step) =
            drive_text_session(CoilOperation::Spiral, CPlaneFrame::WORLD_TOP, lines, vec![]);
        assert!(sess.is_closed());
        assert!(sess.pending_packet().is_none());
        assert_eq!(step.history_intent, HistoryIntent::NoNewRecord);
        match step.outcome {
            StepOutcome::Refused { error, terminal } => {
                assert!(terminal);
                assert_eq!(error.code, ErrorCode::UnsupportedOption);
                assert!(error
                    .diagnostic
                    .contains("Pitch cannot take precedence in Flat mode"));
            }
            other => panic!("expected Refused for Flat + Pitch, got {other:?}"),
        }
    }

    // Flat + Turns=2 succeeds with pitch == 0.0 and z == 0.0 everywhere.
    let (_sess_ok, step_ok) = drive_text_session(
        CoilOperation::Spiral,
        CPlaneFrame::WORLD_TOP,
        &["Flat", "Turns=2", "0,0,0", "0,0,5", "1", "", "4"],
        vec![],
    );
    let pkt = match step_ok.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim for Flat + Turns, got {other:?}"),
    };
    assert!(pkt.options.flat);
    assert_eq!(pkt.options.pitch, 0.0);
    assert!((pkt.options.turns - 2.0).abs() < 1.0e-12);
    assert!(pkt.nurbs.poles.iter().all(|p| p[2].abs() < 1.0e-12));
    assert!(dist3(eval_cubic_c1_nurbs(&pkt.nurbs, 1.0), [4.0, 0.0, 0.0]) < 1.0e-8);
}

#[test]
fn witness_around_curve_vertical_and_flat_incompatibilities_and_zero_length_axis_refusals() {
    // AroundCurve + Vertical refuses in both orders.
    let (mut s1, _) = Session::begin(Input::new(
        corr(10, 1, DOC_A, 1),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    ))
    .unwrap();
    s1.feed(Event::new(
        corr(10, 2, DOC_A, 1),
        EventValue::Text("AroundCurve".into()),
    ))
    .unwrap();
    let st1 = s1
        .feed(Event::new(
            corr(10, 3, DOC_A, 1),
            EventValue::Text("Vertical".into()),
        ))
        .unwrap();
    assert!(!s1.snapshot().vertical);
    assert!(s1.pending_packet().is_none());
    assert!(matches!(
        st1.outcome,
        StepOutcome::AwaitInput {
            diagnostic: Some(ref d),
            ..
        } if d.contains("Vertical cannot be combined with AroundCurve")
    ));

    let (mut s2, _) = Session::begin(Input::new(
        corr(11, 1, DOC_A, 1),
        CoilOperation::Spiral,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    ))
    .unwrap();
    s2.feed(Event::new(
        corr(11, 2, DOC_A, 1),
        EventValue::Text("Vertical".into()),
    ))
    .unwrap();
    let st2 = s2
        .feed(Event::new(
            corr(11, 3, DOC_A, 1),
            EventValue::Text("AroundCurve".into()),
        ))
        .unwrap();
    assert!(!s2.snapshot().around_curve);
    assert!(s2.pending_packet().is_none());
    assert!(matches!(
        st2.outcome,
        StepOutcome::AwaitInput {
            diagnostic: Some(ref d),
            ..
        } if d.contains("AroundCurve cannot be combined with Vertical")
    ));

    // Flat + AroundCurve refuses in both orders.
    let (mut s3, _) = Session::begin(Input::new(
        corr(12, 1, DOC_A, 1),
        CoilOperation::Spiral,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    ))
    .unwrap();
    s3.feed(Event::new(
        corr(12, 2, DOC_A, 1),
        EventValue::Text("AroundCurve".into()),
    ))
    .unwrap();
    let st3 = s3
        .feed(Event::new(
            corr(12, 3, DOC_A, 1),
            EventValue::Text("Flat".into()),
        ))
        .unwrap();
    assert!(!s3.snapshot().flat);
    assert!(s3.snapshot().around_curve);
    assert!(s3.pending_packet().is_none());
    assert!(matches!(
        st3.outcome,
        StepOutcome::AwaitInput {
            diagnostic: Some(ref d),
            ..
        } if d.contains("Flat cannot be combined with AroundCurve")
    ));

    let (mut s3b, _) = Session::begin(Input::new(
        corr(13, 1, DOC_A, 1),
        CoilOperation::Spiral,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    ))
    .unwrap();
    s3b.feed(Event::new(
        corr(13, 2, DOC_A, 1),
        EventValue::Text("Flat".into()),
    ))
    .unwrap();
    let st3b = s3b
        .feed(Event::new(
            corr(13, 3, DOC_A, 1),
            EventValue::Text("AroundCurve".into()),
        ))
        .unwrap();
    assert!(s3b.snapshot().flat);
    assert!(!s3b.snapshot().around_curve);
    assert!(s3b.pending_packet().is_none());
    assert!(matches!(
        st3b.outcome,
        StepOutcome::AwaitInput {
            diagnostic: Some(ref d),
            ..
        } if d.contains("AroundCurve cannot be combined with Flat")
    ));

    // Zero-length straight axis: Helix non-vertical closes silently with zero packets.
    let (s_deg_h, st_deg_h) = drive_text_session(
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        &["0,0,0", "0,0,0"],
        vec![],
    );
    assert!(s_deg_h.is_closed());
    assert!(s_deg_h.pending_packet().is_none());
    assert_eq!(st_deg_h.history_intent, HistoryIntent::NoNewRecord);
    assert!(matches!(st_deg_h.outcome, StepOutcome::Cancelled { .. }));

    // Zero-length Spiral straight axis refuses at preflight with zero packets.
    let (s_deg_s, st_deg_s) = drive_text_session(
        CoilOperation::Spiral,
        CPlaneFrame::WORLD_TOP,
        &["0,0,0", "0,0,0", "1", "", "2"],
        vec![],
    );
    assert!(s_deg_s.is_closed());
    assert!(s_deg_s.pending_packet().is_none());
    assert!(matches!(
        st_deg_s.outcome,
        StepOutcome::Refused {
            error: Error {
                code: ErrorCode::InvalidParameters,
                ..
            },
            terminal: true
        }
    ));

    // Helix Vertical zero-length axis refuses at preflight with zero packets.
    let (s_deg_v, st_deg_v) = drive_text_session(
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        &["Vertical", "0,0,0", "0", "", "2", ""],
        vec![],
    );
    assert!(s_deg_v.is_closed());
    assert!(s_deg_v.pending_packet().is_none());
    assert!(matches!(
        st_deg_v.outcome,
        StepOutcome::Refused {
            error: Error {
                code: ErrorCode::InvalidParameters,
                ..
            },
            terminal: true
        }
    ));
}

#[test]
fn helix_vertical_axis_lock_and_non_top_cplane_and_spiral_second_radius_sticky_guard() {
    let front = CPlaneFrame {
        origin: [0.0; 3],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 0.0, 1.0],
        z_axis: [0.0, -1.0, 0.0],
    };
    let (mut sess, _) = Session::begin(Input::new(
        corr(20, 1, DOC_A, 10),
        CoilOperation::Helix,
        front,
        None,
        vec![],
    ))
    .unwrap();
    sess.feed(Event::new(
        corr(20, 2, DOC_A, 10),
        EventValue::Text("Vertical".into()),
    ))
    .unwrap();
    let st_start = sess
        .feed(Event::new(
            corr(20, 3, DOC_A, 10),
            EventValue::Text("0,0,0".into()),
        ))
        .unwrap();
    assert!(matches!(
        st_start.outcome,
        StepOutcome::AwaitInput {
            prompt: ref p,
            ..
        } if p.starts_with("End of axis")
    ));
    // Typed 10 stays at step 1 until bare Enter.
    let st_lock = sess
        .feed(Event::new(
            corr(20, 4, DOC_A, 10),
            EventValue::Text("10".into()),
        ))
        .unwrap();
    assert_eq!(sess.snapshot().step_index, 1);
    assert_eq!(sess.snapshot().locked_axis, Some(10.0));
    assert!(matches!(st_lock.outcome, StepOutcome::AwaitInput { .. }));

    sess.feed(Event::new(corr(20, 5, DOC_A, 10), EventValue::Enter))
        .unwrap();
    assert_eq!(sess.snapshot().step_index, 2);
    sess.feed(Event::new(
        corr(20, 6, DOC_A, 10),
        EventValue::Text("2".into()),
    ))
    .unwrap();
    let st_done = sess
        .feed(Event::new(corr(20, 7, DOC_A, 10), EventValue::Enter))
        .unwrap();
    let pkt = match st_done.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    assert!(dist3(eval_cubic_c1_nurbs(&pkt.nurbs, 1.0), [2.0, -10.0, 0.0]) < 1.0e-8);

    // Spiral second radius default <0.000>: bare Enter must NOT build; positive sticky builds.
    let (s_zero, st_zero) = drive_text_session(
        CoilOperation::Spiral,
        CPlaneFrame::WORLD_TOP,
        &["0,0,0", "0,0,4", "1", "", ""],
        vec![],
    );
    assert!(s_zero.is_closed());
    assert!(s_zero.pending_packet().is_none());
    assert!(matches!(st_zero.outcome, StepOutcome::Cancelled { .. }));

    let mut sticky_in = Input::new(
        corr(21, 1, DOC_A, 10),
        CoilOperation::Spiral,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    );
    sticky_in.sticky_radius1 = Some(2.5);
    let (mut s_sticky, _) = Session::begin(sticky_in).unwrap();
    for (req, text) in [(2, "0,0,0"), (3, "0,0,4"), (4, ""), (5, "")] {
        let st = s_sticky
            .feed(Event::new(
                corr(21, req, DOC_A, 10),
                EventValue::Text(text.into()),
            ))
            .unwrap();
        if req == 5 {
            let pkt = match st.outcome {
                StepOutcome::AwaitClaim { packet } => packet,
                other => panic!("expected AwaitClaim from sticky radius1, got {other:?}"),
            };
            assert!((pkt.options.radius0 - 1.0).abs() < 1.0e-12);
            assert!((pkt.options.radius1 - 2.5).abs() < 1.0e-12);
        }
    }
}

#[test]
fn turns_zero_re_asks_and_mode_query_and_undo_step_semantics() {
    let (mut sess, _) = Session::begin(Input::new(
        corr(30, 1, DOC_A, 10),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    ))
    .unwrap();
    sess.feed(Event::new(
        corr(30, 2, DOC_A, 10),
        EventValue::Text("Turns".into()),
    ))
    .unwrap();
    let st_zero = sess
        .feed(Event::new(
            corr(30, 3, DOC_A, 10),
            EventValue::Text("0".into()),
        ))
        .unwrap();
    assert_eq!(sess.snapshot().pending_option.as_deref(), Some("Turns"));
    assert!((sess.snapshot().turns - DEFAULT_TURNS).abs() < 1.0e-12);
    assert!(matches!(
        st_zero.outcome,
        StepOutcome::AwaitInput {
            diagnostic: Some(ref d),
            ..
        } if d == "Number must be bigger than or equal to 1.49012e-08"
    ));
    // Re-asked value 4 is accepted.
    sess.feed(Event::new(
        corr(30, 4, DOC_A, 10),
        EventValue::Text("4".into()),
    ))
    .unwrap();
    assert!(sess.snapshot().pending_option.is_none());
    assert!((sess.snapshot().turns - 4.0).abs() < 1.0e-12);

    // Mode query & ReverseTwist toggle.
    sess.feed(Event::new(
        corr(30, 5, DOC_A, 10),
        EventValue::Text("ReverseTwist".into()),
    ))
    .unwrap();
    let st_mode = sess
        .feed(Event::new(
            corr(30, 6, DOC_A, 10),
            EventValue::Text("Mode".into()),
        ))
        .unwrap();
    assert!(matches!(
        st_mode.outcome,
        StepOutcome::AwaitInput {
            diagnostic: Some(ref d),
            ..
        } if d == "Helix: Turns takes precedence; ReverseTwist=Yes"
    ));

    // Session-local UndoStep rolls back a picked point with NoNewRecord.
    sess.feed(Event::new(
        corr(30, 7, DOC_A, 10),
        EventValue::Text("0,0,0".into()),
    ))
    .unwrap();
    assert_eq!(sess.snapshot().step_index, 1);
    let st_undo = sess
        .feed(Event::new(corr(30, 8, DOC_A, 10), EventValue::UndoStep))
        .unwrap();
    assert_eq!(st_undo.history_intent, HistoryIntent::NoNewRecord);
    assert_eq!(sess.snapshot().step_index, 0);
}

#[test]
fn around_curve_spiral_per_radius_size_modes_pitch_and_capability_refusals() {
    let arc_spine = semicircle_spine(0x55, "SpineArc", 10, 4, 8.0);
    let (mut sess, _) = Session::begin(Input::new(
        corr(40, 1, DOC_A, 10),
        CoilOperation::Spiral,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![arc_spine.clone()],
    ))
    .unwrap();
    sess.feed(Event::new(
        corr(40, 2, DOC_A, 10),
        EventValue::Text("AroundCurve".into()),
    ))
    .unwrap();
    sess.feed(Event::new(
        corr(40, 3, DOC_A, 10),
        EventValue::Text("Pitch=4".into()),
    ))
    .unwrap();
    sess.feed(Event::new(
        corr(40, 4, DOC_A, 10),
        EventValue::Text("Diameter/Radius=Diameter".into()),
    ))
    .unwrap();
    sess.feed(Event::new(
        corr(40, 5, DOC_A, 10),
        EventValue::Text("SpineArc".into()),
    ))
    .unwrap();
    // First radius in Diameter mode: 4 -> radius0 = 2.0; pick radial hint along +Z.
    sess.feed(Event::new(
        corr(40, 6, DOC_A, 10),
        EventValue::Text("4".into()),
    ))
    .unwrap();
    // Malformed radial pick keeps lock intact without crashing or completing.
    let bad_pick = sess
        .feed(Event::new(
            corr(40, 7, DOC_A, 10),
            EventValue::Text("1,notanumber".into()),
        ))
        .unwrap();
    assert!(sess.pending_packet().is_none());
    assert!(matches!(
        bad_pick.outcome,
        StepOutcome::AwaitInput {
            diagnostic: Some(ref d),
            ..
        } if d.starts_with("Spiral:")
    ));
    sess.feed(Event::new(
        corr(40, 8, DOC_A, 10),
        EventValue::Text("8,0,2".into()),
    ))
    .unwrap();
    // Switch to Radius mode for second radius: 3 -> radius1 = 3.0.
    sess.feed(Event::new(
        corr(40, 9, DOC_A, 10),
        EventValue::Text("Diameter/Radius=Radius".into()),
    ))
    .unwrap();
    let st_done = sess
        .feed(Event::new(
            corr(40, 10, DOC_A, 10),
            EventValue::Text("3".into()),
        ))
        .unwrap();
    let pkt = match st_done.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim for AroundCurve Spiral, got {other:?}"),
    };
    assert_eq!(pkt.options.precedence, CoilPrecedence::Pitch);
    assert!((pkt.options.radius0 - 2.0).abs() < 1.0e-12);
    assert!((pkt.options.radius1 - 3.0).abs() < 1.0e-12);
    assert_eq!(pkt.options.radius0_size_mode, SizeMode::Diameter);
    assert_eq!(pkt.options.radius1_size_mode, SizeMode::Radius);
    assert!(pkt.consume_ids.is_empty());
    assert_eq!(pkt.ordered_inputs.len(), 1);
    assert_eq!(pkt.ordered_inputs[0].object_id, arc_spine.object_id);
    assert_eq!(pkt.ordered_inputs[0].layer_id, 4);
    let expected_len = std::f64::consts::PI * 8.0;
    let expected_turns = expected_len / 4.0;
    assert!((pkt.options.turns - expected_turns).abs() < 1.0e-9);

    // Wire round-trip on AroundCurve packet.
    let req = ClaimRequestC::new(10, pkt.effect_id, 10, CoilOperation::Spiral);
    let (decoded, _) = claim_via_wire_with_capacity_retry(&mut sess, req);
    assert_eq!(decoded, pkt);

    // DisplayProxyOnly spine refuses explicitly by name with zero allocations.
    let proxy_spine = SpineCurveInput {
        object_id: obj_id(0x66),
        revision: 10,
        display_name: "ProxySpine".to_string(),
        layer_id: 1,
        missing: false,
        capability: SpineCapability::DisplayProxyOnly,
    };
    let (mut s_proxy, _) = Session::begin(Input::new(
        corr(41, 1, DOC_A, 10),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![proxy_spine],
    ))
    .unwrap();
    s_proxy
        .feed(Event::new(
            corr(41, 2, DOC_A, 10),
            EventValue::Text("AroundCurve".into()),
        ))
        .unwrap();
    let st_proxy = s_proxy
        .feed(Event::new(
            corr(41, 3, DOC_A, 10),
            EventValue::Text("ProxySpine".into()),
        ))
        .unwrap();
    assert!(s_proxy.is_closed());
    assert!(s_proxy.pending_packet().is_none());
    match st_proxy.outcome {
        StepOutcome::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCode::MissingExactCapability);
            assert!(error.diagnostic.contains("ProxySpine"));
        }
        other => panic!("expected MissingExactCapability refusal, got {other:?}"),
    }
}

#[test]
fn v1_envelope_errors_unexpected_service_capacity_retry_and_mock_consumer_undo_redo() {
    // UnsupportedVersion on Input.
    let mut bad_in = Input::new(
        corr(50, 1, DOC_A, 7),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    );
    bad_in.schema_version = 2;
    assert_eq!(
        Session::begin(bad_in).unwrap_err().code,
        ErrorCode::UnsupportedVersion
    );

    // NonFiniteValue on Input tolerance & frame.
    let mut nan_in = Input::new(
        corr(50, 1, DOC_A, 7),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    );
    nan_in.tolerance = f64::NAN;
    assert_eq!(
        Session::begin(nan_in).unwrap_err().code,
        ErrorCode::InvalidParameters
    );

    // Build valid AroundCurve Helix session against MockDocument.
    let spine = straight_line_spine(0x77, "LineSpine", 7, 3, 12.0);
    let mut doc = MockDocument::new(7);
    doc.insert_spine(&spine);

    let (mut sess, _) = Session::begin(Input::new(
        corr(51, 1, DOC_A, 7),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        Some(spine.clone()),
        vec![spine.clone()],
    ))
    .unwrap();
    sess.feed(Event::new(
        corr(51, 2, DOC_A, 7),
        EventValue::Text("AroundCurve".into()),
    ))
    .unwrap();
    sess.feed(Event::new(
        corr(51, 3, DOC_A, 7),
        EventValue::Text("Pitch=3".into()),
    ))
    .unwrap();
    sess.feed(Event::new(corr(51, 4, DOC_A, 7), EventValue::Enter))
        .unwrap();
    sess.feed(Event::new(
        corr(51, 5, DOC_A, 7),
        EventValue::Text("2".into()),
    ))
    .unwrap();
    let st_claim = sess
        .feed(Event::new(corr(51, 6, DOC_A, 7), EventValue::Enter))
        .unwrap();
    let pkt = match st_claim.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    assert!((pkt.options.turns - 4.0).abs() < 1.0e-12);

    // Non-mutating error paths while pending: Busy, DuplicateRequest, OutOfOrderRequest, StaleRevision, WrongDoc, UnexpectedService.
    assert_eq!(
        sess.feed(Event::new(corr(51, 7, DOC_A, 7), EventValue::Cancel))
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    assert_eq!(
        sess.feed(Event::new(corr(51, 6, DOC_A, 7), EventValue::Cancel))
            .unwrap_err()
            .code,
        ErrorCode::DuplicateRequest
    );
    assert_eq!(
        sess.feed(Event::new(corr(51, 5, DOC_A, 7), EventValue::Cancel))
            .unwrap_err()
            .code,
        ErrorCode::OutOfOrderRequest
    );
    assert_eq!(
        sess.feed(Event::new(corr(51, 7, DOC_B, 7), EventValue::Cancel))
            .unwrap_err()
            .code,
        ErrorCode::InvalidIdentity
    );
    assert_eq!(
        sess.feed(Event::new(corr(51, 7, DOC_A, 6), EventValue::Cancel))
            .unwrap_err()
            .code,
        ErrorCode::StaleRevision
    );

    // UnexpectedService on ClaimRequestC with wrong op_id or wrong family_id leaves packet unclaimed.
    let wrong_op = ClaimRequestC::new(6, pkt.effect_id, 7, CoilOperation::Spiral);
    assert_eq!(
        sess.claim_checked(&wrong_op).unwrap_err().code,
        ErrorCode::UnexpectedService
    );
    let mut wrong_family = ClaimRequestC::new(6, pkt.effect_id, 7, CoilOperation::Helix);
    wrong_family.family_id = 0x1234_5678;
    assert_eq!(
        sess.claim_checked(&wrong_family).unwrap_err().code,
        ErrorCode::UnexpectedService
    );
    assert!(!sess.is_claimed());

    // Capacity retry via wire + claim, then duplicate claim refused.
    let valid_req = ClaimRequestC::new(6, pkt.effect_id, 7, CoilOperation::Helix);
    let (decoded, wire) = claim_via_wire_with_capacity_retry(&mut sess, valid_req);
    assert_eq!(
        sess.claim_checked(&valid_req).unwrap_err().code,
        ErrorCode::DuplicateClaim
    );

    // Wire corruption tests: UnsupportedVersion, MalformedSize, NonZeroReserved, NonFiniteValue.
    let mut bad_ver = wire.clone();
    bad_ver[0] = 9;
    assert_eq!(
        PacketV1::decode_bytes(&bad_ver).unwrap_err().code,
        ErrorCode::UnsupportedVersion
    );
    let mut bad_sz = wire.clone();
    bad_sz[4] = 12;
    assert_eq!(
        PacketV1::decode_bytes(&bad_sz).unwrap_err().code,
        ErrorCode::MalformedSize
    );
    let mut bad_res = wire.clone();
    bad_res[60] = 1; // PacketHeaderC.reserved offset
    assert_eq!(
        PacketV1::decode_bytes(&bad_res).unwrap_err().code,
        ErrorCode::NonZeroReserved
    );
    let mut bad_nan = wire.clone();
    let last_start = bad_nan.len() - 8;
    bad_nan[last_start..].copy_from_slice(&f64::NAN.to_le_bytes());
    assert_eq!(
        PacketV1::decode_bytes(&bad_nan).unwrap_err().code,
        ErrorCode::NonFiniteValue
    );

    // Applied acknowledgement updates MockDocument and closes session; AlreadyComplete afterwards.
    let before_apply_curves = doc.curves.clone();
    let outcome = doc.apply_packet(&decoded, false).expect("doc apply");
    let after_apply_curves = doc.curves.clone();
    let done = sess
        .acknowledge(6, pkt.effect_id, outcome)
        .expect("acknowledge");
    done.validate().expect("done step must validate");
    assert!(sess.is_closed());
    assert_eq!(doc.curves.len(), 2);
    assert_eq!(doc.curves[&spine.object_id].revision, 7);

    assert_eq!(
        sess.feed(Event::new(corr(51, 7, DOC_A, 8), EventValue::Cancel))
            .unwrap_err()
            .code,
        ErrorCode::AlreadyComplete
    );

    // Undo / Redo restores exact curve map, IDs, geometry, and revisions.
    doc.undo();
    assert_eq!(doc.curves, before_apply_curves);
    assert_eq!(doc.revision, 7);
    doc.redo();
    assert_eq!(doc.curves, after_apply_curves);
    assert_eq!(doc.revision, 8);
}

#[test]
fn struct_sizes_and_plan_validation_guards() {
    assert_eq!(size_of::<InputHeaderC>(), 16);
    assert_eq!(size_of::<EventHeaderC>(), 16);
    assert_eq!(size_of::<ClaimRequestC>(), 48);
    assert_eq!(size_of::<InputOperandRecordC>(), 40);
    assert_eq!(size_of::<PacketHeaderC>(), 280);

    let mut plan = PlanV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(90, 2, DOC_A, 11),
        effect_id: 1,
        operation: CoilOperation::Helix,
        definition: CoilDefinitionV1::Straight {
            start: [0.0, 0.0, 0.0],
            end: [0.0, 0.0, 12.0],
            vertical: false,
            radial_dir: [1.0, 0.0, 0.0],
            axis_length: 12.0,
        },
        options: CoilOptionsV1 {
            precedence: CoilPrecedence::Turns,
            turns: 4.0,
            pitch: 3.0,
            entered_turns: 4.0,
            entered_pitch: 1.0,
            radius0: 2.0,
            radius1: 2.0,
            radius0_size_mode: SizeMode::Radius,
            radius1_size_mode: SizeMode::Radius,
            radius0_entered: 2.0,
            radius1_entered: 2.0,
            reverse_twist: false,
            flat: false,
            tolerance: 0.01,
        },
        created_object_ids: vec![obj_id(0xE1)],
        created_names: vec!["Helix_1".to_string()],
        consume_ids: Vec::new(),
        history_intent: HistoryIntent::ExistingSingleRecordOnApply,
        message: "Created Helix_1".to_string(),
    };
    assert!(plan.validate().is_ok());

    plan.schema_version = 99;
    assert_eq!(
        plan.validate().unwrap_err().code,
        ErrorCode::UnsupportedVersion
    );
    plan.schema_version = SCHEMA_VERSION;

    plan.options.turns = f64::NAN;
    assert_eq!(plan.validate().unwrap_err().code, ErrorCode::NonFiniteValue);

    // PacketV1::validate rejects zero-length straight axis directly.
    let (_s, st) = drive_text_session(
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        &["0,0,0", "0,0,12", "2", ""],
        vec![],
    );
    let mut pkt = match st.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    assert!(pkt.validate().is_ok());
    pkt.definition = CoilDefinitionV1::Straight {
        start: [1.0, 2.0, 3.0],
        end: [1.0, 2.0, 3.0],
        vertical: false,
        radial_dir: [1.0, 0.0, 0.0],
        axis_length: 0.0,
    };
    assert_eq!(
        pkt.validate().unwrap_err().code,
        ErrorCode::InvalidParameters
    );
}

#[test]
fn pitch_zero_refusal_step_validate_and_failed_cancelled_acknowledgements() {
    // Pitch <= 0 restores previous pitch and refuses without pending option lock.
    let (mut sess, _) = Session::begin(Input::new(
        corr(91, 1, DOC_A, 5),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    ))
    .unwrap();
    let st_bad_pitch = sess
        .feed(Event::new(
            corr(91, 2, DOC_A, 5),
            EventValue::Text("Pitch=0".into()),
        ))
        .unwrap();
    assert!(sess.snapshot().pending_option.is_none());
    assert!((sess.snapshot().pitch - DEFAULT_PITCH).abs() < 1.0e-12);
    assert_eq!(sess.snapshot().precedence, CoilPrecedence::Turns);
    assert!(matches!(
        st_bad_pitch.outcome,
        StepOutcome::AwaitInput {
            diagnostic: Some(ref d),
            ..
        } if d.contains("Pitch must be greater than zero")
    ));

    // Build a packet, verify serialize_packet_raw pointer/overlap/capacity guards,
    // and verify Failed and Cancelled acknowledgements.
    for (req_base, is_fail) in [(10u64, true), (20u64, false)] {
        let (mut s, mut last) = Session::begin(Input::new(
            corr(req_base, 1, DOC_A, 5),
            CoilOperation::Spiral,
            CPlaneFrame::WORLD_TOP,
            None,
            vec![],
        ))
        .unwrap();
        for (idx, line) in [(2, "0,0,0"), (3, "0,0,4"), (4, "1"), (5, ""), (6, "2")] {
            last = s
                .feed(Event::new(
                    corr(req_base, idx, DOC_A, 5),
                    EventValue::Text(line.into()),
                ))
                .unwrap();
        }
        let pkt = match last.outcome {
            StepOutcome::AwaitClaim { packet } => packet,
            other => panic!("expected AwaitClaim, got {other:?}"),
        };

        let mut written: usize = 0;
        let mut tiny = [0u8; 4];
        unsafe {
            assert_eq!(
                s.serialize_packet_raw(std::ptr::null_mut(), 4, &mut written),
                AbiStatus::Malformed
            );
            assert_eq!(
                s.serialize_packet_raw(tiny.as_mut_ptr(), tiny.len(), &mut written),
                AbiStatus::Capacity
            );
            assert!(written > tiny.len());
            let mut full = vec![0u8; written];
            assert_eq!(
                s.serialize_packet_raw(full.as_mut_ptr(), full.len(), &mut written),
                AbiStatus::Ok
            );
            assert!(!s.is_claimed());
        }

        let ack_outcome = if is_fail {
            AcknowledgeOutcome::Failed {
                revision: 5,
                reason: "kernel refused".into(),
            }
        } else {
            AcknowledgeOutcome::Cancelled { revision: 5 }
        };
        let end_step = s.acknowledge(6, pkt.effect_id, ack_outcome).unwrap();
        end_step.validate().expect("end step must validate");
        assert_eq!(end_step.history_intent, HistoryIntent::NoNewRecord);
        assert!(s.is_closed());
        if is_fail {
            assert!(matches!(
                end_step.outcome,
                StepOutcome::Refused {
                    error: Error {
                        code: ErrorCode::HostFailed,
                        ..
                    },
                    terminal: true
                }
            ));
        } else {
            assert!(matches!(end_step.outcome, StepOutcome::Cancelled { .. }));
        }
    }

    // Step::validate catches schema version mismatch.
    let mut bad_step = Step {
        schema_version: 99,
        correlation: corr(92, 1, DOC_A, 1),
        history_intent: HistoryIntent::NoNewRecord,
        actions: Vec::new(),
        outcome: StepOutcome::Cancelled {
            message: "Helix cancelled".into(),
        },
    };
    assert_eq!(
        bad_step.validate().unwrap_err().code,
        ErrorCode::UnsupportedVersion
    );
    bad_step.schema_version = SCHEMA_VERSION;
    bad_step.history_intent = HistoryIntent::ExistingSingleRecordOnApply;
    assert_eq!(
        bad_step.validate().unwrap_err().code,
        ErrorCode::InvalidIdentity
    );
}

#[test]
fn undo_checkpoints_vertical_second_radius_and_lock_rollback_regressions() {
    // 1. Vertical Spiral second radius point pick measures from resolved axis end (0,0,10),
    // not from axis start (0,0,0).
    let (mut s_vert, _) = Session::begin(Input::new(
        corr(101, 1, DOC_A, 1),
        CoilOperation::Spiral,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    ))
    .unwrap();
    s_vert
        .feed(Event::new(
            corr(101, 2, DOC_A, 1),
            EventValue::Text("Vertical".into()),
        ))
        .unwrap();
    s_vert
        .feed(Event::new(
            corr(101, 3, DOC_A, 1),
            EventValue::Point([0.0, 0.0, 0.0]),
        ))
        .unwrap();
    s_vert
        .feed(Event::new(
            corr(101, 4, DOC_A, 1),
            EventValue::Text("10".into()),
        ))
        .unwrap();
    s_vert
        .feed(Event::new(
            corr(101, 5, DOC_A, 1),
            EventValue::Text("1".into()),
        ))
        .unwrap();
    s_vert
        .feed(Event::new(corr(101, 6, DOC_A, 1), EventValue::Enter))
        .unwrap();
    let st_vert_done = s_vert
        .feed(Event::new(
            corr(101, 7, DOC_A, 1),
            EventValue::Point([3.0, 0.0, 10.0]),
        ))
        .unwrap();
    match st_vert_done.outcome {
        StepOutcome::AwaitClaim { packet } => {
            assert!((packet.options.radius1 - 3.0).abs() < 1.0e-12);
        }
        other => panic!("expected AwaitClaim, got {other:?}"),
    }

    // Also test Vertical Spiral second radius parsed via coordinate text from resolved end.
    let (mut s_vert_txt, _) = Session::begin(Input::new(
        corr(102, 1, DOC_A, 1),
        CoilOperation::Spiral,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    ))
    .unwrap();
    for (req, ev) in [
        (2, EventValue::Text("Vertical".into())),
        (3, EventValue::Point([0.0, 0.0, 0.0])),
        (4, EventValue::Text("10".into())),
        (5, EventValue::Text("1".into())),
        (6, EventValue::Enter),
        (7, EventValue::Text("0,4,10".into())),
    ] {
        let st = s_vert_txt
            .feed(Event::new(corr(102, req, DOC_A, 1), ev))
            .unwrap();
        if req == 7 {
            match st.outcome {
                StepOutcome::AwaitClaim { packet } => {
                    assert!((packet.options.radius1 - 4.0).abs() < 1.0e-12);
                }
                other => panic!("expected AwaitClaim, got {other:?}"),
            }
        }
    }

    // 2. Vertical Helix Enter on locked axis length, then UndoStep restores locked length cleanly;
    // Mode query and invalid text/point input do NOT consume undo checkpoints.
    let (mut s_lock, _) = Session::begin(Input::new(
        corr(103, 1, DOC_A, 1),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    ))
    .unwrap();
    s_lock
        .feed(Event::new(
            corr(103, 2, DOC_A, 1),
            EventValue::Text("Vertical".into()),
        ))
        .unwrap();
    s_lock
        .feed(Event::new(
            corr(103, 3, DOC_A, 1),
            EventValue::Text("0,0,0".into()),
        ))
        .unwrap();
    s_lock
        .feed(Event::new(
            corr(103, 4, DOC_A, 1),
            EventValue::Text("12".into()),
        ))
        .unwrap();
    assert_eq!(s_lock.snapshot().locked_axis, Some(12.0));
    s_lock
        .feed(Event::new(corr(103, 5, DOC_A, 1), EventValue::Enter))
        .unwrap();
    assert_eq!(s_lock.snapshot().step_index, 2);
    assert_eq!(s_lock.snapshot().locked_axis, None);

    // Query Mode and send bad input -> UndoStep must still undo the Enter commit and restore locked_axis = Some(12.0).
    s_lock
        .feed(Event::new(
            corr(103, 6, DOC_A, 1),
            EventValue::Text("Mode".into()),
        ))
        .unwrap();
    s_lock
        .feed(Event::new(
            corr(103, 7, DOC_A, 1),
            EventValue::Text("not_a_number".into()),
        ))
        .unwrap();
    s_lock
        .feed(Event::new(corr(103, 8, DOC_A, 1), EventValue::UndoStep))
        .unwrap();
    assert_eq!(s_lock.snapshot().step_index, 1);
    assert_eq!(s_lock.snapshot().locked_axis, Some(12.0));
    // Re-commit with Enter now succeeds rather than cancelling!
    let st_reenter = s_lock
        .feed(Event::new(corr(103, 9, DOC_A, 1), EventValue::Enter))
        .unwrap();
    assert!(!s_lock.is_closed());
    assert_eq!(s_lock.snapshot().step_index, 2);
    assert!(matches!(st_reenter.outcome, StepOutcome::AwaitInput { .. }));

    // 3. AroundCurve Spiral first-radius radial hint rollback on UndoStep.
    let spine = straight_line_spine(1, "Spine", 1, 10, 12.0);
    let (mut s_evict, _) = Session::begin(Input::new(
        corr(104, 1, DOC_A, 1),
        CoilOperation::Spiral,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![spine],
    ))
    .unwrap();
    s_evict
        .feed(Event::new(
            corr(104, 2, DOC_A, 1),
            EventValue::Text("AroundCurve".into()),
        ))
        .unwrap();
    s_evict
        .feed(Event::new(
            corr(104, 3, DOC_A, 1),
            EventValue::Text("Spine".into()),
        ))
        .unwrap();
    s_evict
        .feed(Event::new(
            corr(104, 4, DOC_A, 1),
            EventValue::Text("2".into()),
        ))
        .unwrap();
    // Commit radial hint along +Y, send malformed point, then UndoStep:
    // radial hint (+Y) must be cleared and locked radius 2 restored cleanly; Enter then uses CPlane +X fallback.
    s_evict
        .feed(Event::new(
            corr(104, 5, DOC_A, 1),
            EventValue::Text("0,5,0".into()),
        ))
        .unwrap();
    assert_eq!(s_evict.snapshot().step_index, 2);
    s_evict
        .feed(Event::new(
            corr(104, 6, DOC_A, 1),
            EventValue::Text("1,not_a_point".into()),
        ))
        .unwrap();
    s_evict
        .feed(Event::new(corr(104, 7, DOC_A, 1), EventValue::UndoStep))
        .unwrap();
    assert_eq!(s_evict.snapshot().step_index, 1);
    assert_eq!(s_evict.snapshot().locked_radius, Some(2.0));
    s_evict
        .feed(Event::new(corr(104, 8, DOC_A, 1), EventValue::Enter))
        .unwrap();
    let st_done = s_evict
        .feed(Event::new(
            corr(104, 9, DOC_A, 1),
            EventValue::Text("3".into()),
        ))
        .unwrap();
    match st_done.outcome {
        StepOutcome::AwaitClaim { packet } => {
            if let CoilDefinitionV1::AroundCurve { radial_dir, .. } = packet.definition {
                assert!(
                    (radial_dir[0] - 1.0).abs() < 1.0e-12
                        && radial_dir[1].abs() < 1.0e-12
                        && radial_dir[2].abs() < 1.0e-12,
                    "expected CPlane +X fallback [1,0,0] after undoing +Y pick, got {radial_dir:?}"
                );
            } else {
                panic!("expected AroundCurve packet");
            }
        }
        other => panic!("expected AwaitClaim, got {other:?}"),
    }
    // Check FIFO checkpoint eviction cap (256 retained checkpoints; 257th Undo has nothing to undo).
    let (mut s_fifo, _) = Session::begin(Input::new(
        corr(105, 1, DOC_A, 1),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    ))
    .unwrap();
    let mut r = 2u64;
    for _ in 0..260 {
        s_fifo
            .feed(Event::new(
                corr(105, r, DOC_A, 1),
                EventValue::Text("ReverseTwist".into()),
            ))
            .unwrap();
        r += 1;
    }
    s_fifo
        .feed(Event::new(
            corr(105, r, DOC_A, 1),
            EventValue::Point([0.0, 0.0, 0.0]),
        ))
        .unwrap();
    r += 1;
    assert_eq!(s_fifo.snapshot().step_index, 1);
    s_fifo
        .feed(Event::new(corr(105, r, DOC_A, 1), EventValue::UndoStep))
        .unwrap();
    r += 1;
    assert_eq!(s_fifo.snapshot().step_index, 0);
    for _ in 0..255 {
        let st_u = s_fifo
            .feed(Event::new(corr(105, r, DOC_A, 1), EventValue::UndoStep))
            .unwrap();
        r += 1;
        assert!(matches!(
            st_u.outcome,
            StepOutcome::AwaitInput {
                diagnostic: Some(ref d),
                ..
            } if d == "Undid last session step"
        ));
    }
    let st_empty = s_fifo
        .feed(Event::new(corr(105, r, DOC_A, 1), EventValue::UndoStep))
        .unwrap();
    assert!(matches!(
        st_empty.outcome,
        StepOutcome::AwaitInput {
            diagnostic: Some(ref d),
            ..
        } if d == "Nothing to undo in session"
    ));

    // Straight-axis locked radius rejects malformed coordinate text without dropping lock.
    let (mut s_bad_pt, _) = Session::begin(Input::new(
        corr(106, 1, DOC_A, 1),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    ))
    .unwrap();
    for (req, ev) in [
        (2, EventValue::Point([0.0, 0.0, 0.0])),
        (3, EventValue::Point([0.0, 0.0, 10.0])),
        (4, EventValue::Text("2".into())),
    ] {
        s_bad_pt
            .feed(Event::new(corr(106, req, DOC_A, 1), ev))
            .unwrap();
    }
    s_bad_pt
        .feed(Event::new(
            corr(106, 5, DOC_A, 1),
            EventValue::Text("1,notanumber".into()),
        ))
        .unwrap();
    assert_eq!(s_bad_pt.snapshot().locked_radius, Some(2.0));
    assert!(s_bad_pt.pending_packet().is_none());
    let st_ok_pt = s_bad_pt
        .feed(Event::new(corr(106, 6, DOC_A, 1), EventValue::Enter))
        .unwrap();
    assert!(matches!(st_ok_pt.outcome, StepOutcome::AwaitClaim { .. }));

    // Pending option value blocks SelectSpine non-terminally until option prompt clears.
    let spine_pend = straight_line_spine(7, "PendSpine", 1, 10, 12.0);
    let (mut s_pend, _) = Session::begin(Input::new(
        corr(107, 1, DOC_A, 1),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![spine_pend.clone()],
    ))
    .unwrap();
    s_pend
        .feed(Event::new(
            corr(107, 2, DOC_A, 1),
            EventValue::Text("AroundCurve".into()),
        ))
        .unwrap();
    s_pend
        .feed(Event::new(
            corr(107, 3, DOC_A, 1),
            EventValue::Text("Turns".into()),
        ))
        .unwrap();
    assert_eq!(s_pend.snapshot().pending_option.as_deref(), Some("Turns"));
    assert_eq!(
        s_pend
            .feed(Event::new(
                corr(107, 4, DOC_A, 1),
                EventValue::SelectSpine(spine_pend.clone()),
            ))
            .unwrap()
            .outcome,
        StepOutcome::Refused {
            error: Error {
                schema_version: SCHEMA_VERSION,
                code: ErrorCode::UnsupportedInput,
                diagnostic: "spine selection is not valid while an option value is pending".into(),
                retryable: true,
            },
            terminal: false,
        }
    );
    assert_eq!(s_pend.snapshot().step_index, 0);
    s_pend
        .feed(Event::new(
            corr(107, 5, DOC_A, 1),
            EventValue::Text("4".into()),
        ))
        .unwrap();
    s_pend
        .feed(Event::new(
            corr(107, 6, DOC_A, 1),
            EventValue::SelectSpine(spine_pend),
        ))
        .unwrap();
    assert_eq!(s_pend.snapshot().step_index, 1);
}

#[test]
fn validation_wire_guards_stale_refusal_ack_and_bounded_diagnostics() {
    // 1. Corrupt CV array length (not divisible by 4) rejected at begin().
    let mut bad_cv_spine = straight_line_spine(1, "BadCv", 1, 10, 10.0);
    if let SpineCapability::ExactNurbs { ref mut cvs, .. } = bad_cv_spine.capability {
        cvs.push(1.0);
    }
    let mut inp_bad_cv = Input::new(
        corr(110, 1, DOC_A, 1),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![bad_cv_spine],
    );
    assert_eq!(
        Session::begin(inp_bad_cv.clone()).unwrap_err().code,
        ErrorCode::MalformedSize
    );
    inp_bad_cv.known_spines.clear();

    // 2. Stale-document refusal on Failed / Cancelled acknowledgement at higher revision succeeds;
    // older revision (< packet revision) still refuses with StaleRevision.
    for (req_base, is_failed) in [(111u64, true), (112u64, false)] {
        let (mut sess, mut last) = Session::begin(Input::new(
            corr(req_base, 1, DOC_A, 7),
            CoilOperation::Helix,
            CPlaneFrame::WORLD_TOP,
            None,
            vec![],
        ))
        .unwrap();
        for (req, text) in [(2, "0,0,0"), (3, "0,0,10"), (4, "2"), (5, "")] {
            last = sess
                .feed(Event::new(
                    corr(req_base, req, DOC_A, 7),
                    EventValue::Text(text.into()),
                ))
                .unwrap();
        }
        let pkt = match last.outcome {
            StepOutcome::AwaitClaim { packet } => packet,
            other => panic!("expected AwaitClaim, got {other:?}"),
        };
        assert_eq!(
            sess.acknowledge(
                5,
                pkt.effect_id,
                AcknowledgeOutcome::Cancelled { revision: 6 },
            )
            .unwrap_err()
            .code,
            ErrorCode::StaleRevision
        );
        let outcome = if is_failed {
            AcknowledgeOutcome::Failed {
                revision: 8,
                reason: "document advanced past revision 7".into(),
            }
        } else {
            AcknowledgeOutcome::Cancelled { revision: 8 }
        };
        let end = sess.acknowledge(5, pkt.effect_id, outcome).unwrap();
        end.validate().unwrap();
        assert_eq!(end.correlation.document_revision, 8);
        assert!(sess.is_closed());
    }

    // 3. Contradictory metadata, empty cubic parameter domain, Step identity, and AroundCurve axis wire checks.
    let (mut sess_w, mut last_w) = Session::begin(Input::new(
        corr(113, 1, DOC_A, 7),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![straight_line_spine(1, "Line", 7, 10, 12.0)],
    ))
    .unwrap();
    for (req, text) in [(2, "0,0,0"), (3, "0,0,12"), (4, "2"), (5, "")] {
        last_w = sess_w
            .feed(Event::new(
                corr(113, req, DOC_A, 7),
                EventValue::Text(text.into()),
            ))
            .unwrap();
    }
    last_w.validate().unwrap();
    let mut bad_step_corr = last_w.clone();
    bad_step_corr.correlation.document_id = DOC_B;
    assert_eq!(
        bad_step_corr.validate().unwrap_err().code,
        ErrorCode::InvalidIdentity
    );
    let mut bad_step_action = last_w.clone();
    bad_step_action.actions = vec![ControllerAction::EmitClaimablePacket {
        effect_id: 9999,
        request_id: 5,
    }];
    assert_eq!(
        bad_step_action.validate().unwrap_err().code,
        ErrorCode::InvalidIdentity
    );

    let pkt_valid = match last_w.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        _ => unreachable!(),
    };
    let mut bad_axis_len = pkt_valid.clone();
    if let CoilDefinitionV1::Straight {
        ref mut axis_length,
        ..
    } = bad_axis_len.definition
    {
        *axis_length = 99.0;
    }
    assert_eq!(
        bad_axis_len.validate().unwrap_err().code,
        ErrorCode::InvalidParameters
    );

    let mut bad_radius_meta = pkt_valid.clone();
    bad_radius_meta.options.radius0_entered = 9.0;
    assert_eq!(
        bad_radius_meta.validate().unwrap_err().code,
        ErrorCode::InvalidParameters
    );

    let mut zero_knots = pkt_valid.clone();
    zero_knots.nurbs.knots.fill(0.0);
    assert_eq!(
        zero_knots.validate().unwrap_err().code,
        ErrorCode::InvalidParameters
    );

    // Wire AroundCurve header rejects nonzero axis_start/end.
    let (mut sess_ac, mut last_ac) = Session::begin(Input::new(
        corr(114, 1, DOC_A, 7),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![straight_line_spine(2, "Line", 7, 10, 12.0)],
    ))
    .unwrap();
    for (req, text) in [(2, "AroundCurve"), (3, "Line"), (4, "2"), (5, "")] {
        last_ac = sess_ac
            .feed(Event::new(
                corr(114, req, DOC_A, 7),
                EventValue::Text(text.into()),
            ))
            .unwrap();
    }
    let pkt_ac = match last_ac.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        _ => unreachable!(),
    };
    let mut ac_bytes = pkt_ac.encode_bytes().unwrap();
    // PacketHeaderC axis_start_or_zero[0] starts at byte offset 120 (after 16 u32s + 5 u64s + [u8;16]).
    ac_bytes[120..128].copy_from_slice(&1.0_f64.to_le_bytes());
    assert_eq!(
        PacketV1::decode_bytes(&ac_bytes).unwrap_err().code,
        ErrorCode::InvalidParameters
    );

    // 4. MAX_TEXT_BYTES NotACurve display_name and MAX_TEXT_BYTES created_name stay bounded & valid.
    let max_name = "x".repeat(MAX_TEXT_BYTES);
    let mut not_curve = straight_line_spine(9, &max_name, 1, 10, 5.0);
    not_curve.capability = SpineCapability::NotACurve;
    let (mut sess_max, _) = Session::begin(Input::new(
        corr(115, 1, DOC_A, 1),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    ))
    .unwrap();
    sess_max
        .feed(Event::new(
            corr(115, 2, DOC_A, 1),
            EventValue::Text("AroundCurve".into()),
        ))
        .unwrap();
    let st_nc = sess_max
        .feed(Event::new(
            corr(115, 3, DOC_A, 1),
            EventValue::SelectSpine(not_curve),
        ))
        .unwrap();
    st_nc
        .validate()
        .expect("NotACurve step with MAX_TEXT_BYTES name must stay bounded");

    let (mut sess_apply, mut st_apply) = Session::begin(Input::new(
        corr(116, 1, DOC_A, 1),
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        None,
        vec![],
    ))
    .unwrap();
    for (req, text) in [(2, "0,0,0"), (3, "0,0,10"), (4, "2"), (5, "")] {
        st_apply = sess_apply
            .feed(Event::new(
                corr(116, req, DOC_A, 1),
                EventValue::Text(text.into()),
            ))
            .unwrap();
    }
    let pkt_apply = match st_apply.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        _ => unreachable!(),
    };
    sess_apply.claim(5, pkt_apply.effect_id, 1).unwrap();
    let done = sess_apply
        .acknowledge(
            5,
            pkt_apply.effect_id,
            AcknowledgeOutcome::Applied {
                new_revision: 2,
                created_object_ids: vec![[9u8; 16]],
                created_names: vec![max_name.clone()],
            },
        )
        .unwrap();
    done.validate()
        .expect("Done step with MAX_TEXT_BYTES created_name must validate");
    match &done.outcome {
        StepOutcome::Done { plan } => {
            assert_eq!(plan.created_names[0], max_name);
            assert!(plan.message.len() <= MAX_TEXT_BYTES);
        }
        other => panic!("expected Done, got {other:?}"),
    }

    // 5. Short sweep (Turns=0.1 -> compact cubic knot triples) validates and evaluates,
    // while collapsed interior knots (9-fold 0.5) and mismatched pitch (99.0) are refused.
    let (_s_short, st_short) = drive_text_session(
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        &["Turns=0.1", "0,0,0", "0,0,2", "2", ""],
        vec![],
    );
    let pkt_short = match st_short.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim for Turns=0.1, got {other:?}"),
    };
    pkt_short.validate().unwrap();
    let decoded_short = PacketV1::decode_bytes(&pkt_short.encode_bytes().unwrap()).unwrap();
    let _ = eval_cubic_c1_nurbs(&decoded_short.nurbs, 0.5);

    let (_s_four, st_four) = drive_text_session(
        CoilOperation::Helix,
        CPlaneFrame::WORLD_TOP,
        &["Turns=1", "0,0,0", "0,0,12", "2", ""],
        vec![],
    );
    let pkt_four = match &st_four.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    let mut bad_pitch_meta = pkt_four.clone();
    bad_pitch_meta.options.pitch = 99.0;
    assert_eq!(
        bad_pitch_meta.validate().unwrap_err().code,
        ErrorCode::InvalidParameters
    );
    if pkt_four.nurbs.spans >= 4 {
        let mut bad_collapsed = pkt_four.clone();
        let len_k = bad_collapsed.nurbs.knots.len();
        for k in &mut bad_collapsed.nurbs.knots[3..(len_k - 3)] {
            *k = 0.5;
        }
        assert_eq!(
            bad_collapsed.validate().unwrap_err().code,
            ErrorCode::InvalidParameters
        );
    }

    // 6. Contradictory Step actions (duplicate EmitClaimablePacket on AwaitClaim, or
    // EmitClaimablePacket on Done) fail Step::validate.
    let mut dup_emit_step = st_four.clone();
    dup_emit_step
        .actions
        .push(ControllerAction::EmitClaimablePacket {
            effect_id: 9999,
            request_id: pkt_four.correlation.request_id,
        });
    assert_eq!(
        dup_emit_step.validate().unwrap_err().code,
        ErrorCode::InvalidIdentity
    );
    let mut bad_done_emit = done.clone();
    bad_done_emit
        .actions
        .push(ControllerAction::EmitClaimablePacket {
            effect_id: 1,
            request_id: 1,
        });
    assert_eq!(
        bad_done_emit.validate().unwrap_err().code,
        ErrorCode::InvalidIdentity
    );

    // 7. Applied acknowledgement returning AroundCurve spine ID as created curve ID
    // is refused BEFORE closing the session, allowing clean retry with true output ID.
    let spine_id = match pkt_ac.definition {
        CoilDefinitionV1::AroundCurve {
            spine_object_id, ..
        } => spine_object_id,
        _ => panic!("expected AroundCurve packet"),
    };
    sess_ac.claim(5, pkt_ac.effect_id, 7).unwrap();
    assert_eq!(
        sess_ac
            .acknowledge(
                5,
                pkt_ac.effect_id,
                AcknowledgeOutcome::Applied {
                    new_revision: 8,
                    created_object_ids: vec![spine_id],
                    created_names: vec!["CollidingCoil".into()],
                },
            )
            .unwrap_err()
            .code,
        ErrorCode::InvalidIdentity
    );
    assert!(!sess_ac.is_closed());
    let done_retry = sess_ac
        .acknowledge(
            5,
            pkt_ac.effect_id,
            AcknowledgeOutcome::Applied {
                new_revision: 8,
                created_object_ids: vec![[0x77; 16]],
                created_names: vec!["ValidCoil".into()],
            },
        )
        .unwrap();
    done_retry.validate().unwrap();
    assert!(sess_ac.is_closed());

    // 8. Non-orthonormal CPlaneFrame, long Log action text, jittered knot triple, and C1 corner rejection.
    let bad_frame = CPlaneFrame {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 2.0],
    };
    assert_eq!(
        Session::begin(Input::new(
            corr(117, 1, DOC_A, 1),
            CoilOperation::Helix,
            bad_frame,
            None,
            vec![],
        ))
        .unwrap_err()
        .code,
        ErrorCode::InvalidParameters
    );

    let mut bad_log_step = Step {
        schema_version: SCHEMA_VERSION,
        correlation: corr(118, 1, DOC_A, 1),
        history_intent: HistoryIntent::NoNewRecord,
        actions: vec![ControllerAction::Log("z".repeat(MAX_TEXT_BYTES + 1))],
        outcome: StepOutcome::AwaitInput {
            prompt: "Start of axis:".into(),
            diagnostic: None,
        },
    };
    assert_eq!(
        bad_log_step.validate().unwrap_err().code,
        ErrorCode::LimitExceeded
    );
    bad_log_step.actions.clear();
    assert!(bad_log_step.validate().is_ok());

    if pkt_four.nurbs.knots.len() >= 9 {
        let mut jittered_triple = pkt_four.clone();
        jittered_triple.nurbs.knots[4] += 5.0e-13;
        assert_eq!(
            jittered_triple.validate().unwrap_err().code,
            ErrorCode::InvalidParameters
        );
    }
    if pkt_four.nurbs.spans >= 2 {
        let mut corner_poles = pkt_four.clone();
        corner_poles.nurbs.poles[4][0] += 0.5;
        assert_eq!(
            corner_poles.validate().unwrap_err().code,
            ErrorCode::InvalidParameters
        );
    }
}
