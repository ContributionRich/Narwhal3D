//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for `join_curves_command_v1` (curve-only `Join` / `JoinCopy`, #695).
//!
//! Exercises the real `Session` producer, `narwhal_pure_core::joinchain` backend,
//! protocol `Descriptor` parity, C-ABI-compatible `ClaimRequestC` / `PacketHeaderC`
//! wire serialization, non-mutating capacity negotiation, strict preflight/revision/
//! capability validation, `Step::validate` / `PlanV1::validate`, and `Applied`/
//! `Failed`/`Cancelled` acknowledgements with a deterministic mock document consumer.

use narwhal_command_core::join_curves_command_v1::*;
use narwhal_command_core::protocol::StepKind;
use std::collections::BTreeMap;
use std::mem::{align_of, size_of};

const DOC_A: DocumentId = [0x11; 16];
const DOC_B: DocumentId = [0x22; 16];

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

fn line_item(
    seed: u8,
    name: &str,
    rev: u64,
    layer_id: u32,
    start: Point3,
    end: Point3,
) -> CurveSelectionItem {
    CurveSelectionItem {
        object_id: obj_id(seed),
        revision: rev,
        display_name: name.to_string(),
        layer_id,
        kind: GeometryKind::Curve,
        capability: CurveJoinCapability::ExactCurve {
            shape: CurveShapeFacts::Line { start, end },
        },
        missing: false,
        component: None,
    }
}

fn polyline_item(
    seed: u8,
    name: &str,
    rev: u64,
    layer_id: u32,
    vertices: Vec<Point3>,
) -> CurveSelectionItem {
    CurveSelectionItem {
        object_id: obj_id(seed),
        revision: rev,
        display_name: name.to_string(),
        layer_id,
        kind: GeometryKind::Curve,
        capability: CurveJoinCapability::ExactCurve {
            shape: CurveShapeFacts::Polyline { vertices },
        },
        missing: false,
        component: None,
    }
}

fn arc_item(
    seed: u8,
    name: &str,
    rev: u64,
    layer_id: u32,
    start: Point3,
    end: Point3,
    is_closed: bool,
) -> CurveSelectionItem {
    CurveSelectionItem {
        object_id: obj_id(seed),
        revision: rev,
        display_name: name.to_string(),
        layer_id,
        kind: GeometryKind::Curve,
        capability: CurveJoinCapability::ExactCurve {
            shape: CurveShapeFacts::ExactNurbsOrArc {
                start,
                end,
                is_closed,
                is_rational: true,
                degree: 2,
            },
        },
        missing: false,
        component: None,
    }
}

fn straight_polycurve_item(
    seed: u8,
    name: &str,
    rev: u64,
    layer_id: u32,
    straight_vertices: Vec<Point3>,
    segment_count: u32,
) -> CurveSelectionItem {
    let start = straight_vertices.first().copied().unwrap_or([0.0; 3]);
    let end = straight_vertices.last().copied().unwrap_or([0.0; 3]);
    CurveSelectionItem {
        object_id: obj_id(seed),
        revision: rev,
        display_name: name.to_string(),
        layer_id,
        kind: GeometryKind::Curve,
        capability: CurveJoinCapability::ExactCurve {
            shape: CurveShapeFacts::PolyCurve {
                is_all_straight: true,
                straight_vertices,
                segment_count,
                start,
                end,
            },
        },
        missing: false,
        component: None,
    }
}

fn non_curve_item(
    seed: u8,
    name: &str,
    rev: u64,
    layer_id: u32,
    kind: GeometryKind,
) -> CurveSelectionItem {
    CurveSelectionItem {
        object_id: obj_id(seed),
        revision: rev,
        display_name: name.to_string(),
        layer_id,
        kind,
        capability: CurveJoinCapability::NotACurve,
        missing: false,
        component: None,
    }
}

#[derive(Clone, Debug, PartialEq)]
struct MockDocObject {
    id: ObjectId,
    name: String,
    layer_id: u32,
    kind: GeometryKind,
    result_kind: Option<ResultCurveKind>,
    endpoints: Option<(Point3, Point3)>,
    vertices: Option<Vec<Point3>>,
    flattened_segments: u32,
}

struct MockDocument {
    revision: u64,
    objects: BTreeMap<ObjectId, MockDocObject>,
    undo_stack: Vec<(u64, BTreeMap<ObjectId, MockDocObject>, String)>,
    redo_stack: Vec<(u64, BTreeMap<ObjectId, MockDocObject>, String)>,
    next_id_seed: u8,
    counters: BTreeMap<&'static str, usize>,
}

impl MockDocument {
    fn new(revision: u64) -> Self {
        Self {
            revision,
            objects: BTreeMap::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            next_id_seed: 0xA0,
            counters: BTreeMap::new(),
        }
    }

    fn insert_item(&mut self, item: &CurveSelectionItem) {
        let (endpoints, vertices, flattened_segments) = match &item.capability {
            CurveJoinCapability::ExactCurve { shape } => match shape {
                CurveShapeFacts::Line { start, end } => {
                    (Some((*start, *end)), Some(vec![*start, *end]), 1)
                }
                CurveShapeFacts::Polyline { vertices } => (
                    Some((
                        vertices.first().copied().unwrap_or([0.0; 3]),
                        vertices.last().copied().unwrap_or([0.0; 3]),
                    )),
                    Some(vertices.clone()),
                    1,
                ),
                CurveShapeFacts::PolyCurve {
                    straight_vertices,
                    segment_count,
                    start,
                    end,
                    ..
                } => (
                    Some((*start, *end)),
                    if straight_vertices.is_empty() {
                        None
                    } else {
                        Some(straight_vertices.clone())
                    },
                    *segment_count,
                ),
                CurveShapeFacts::ExactNurbsOrArc { start, end, .. } => {
                    (Some((*start, *end)), None, 1)
                }
            },
            _ => (None, None, 0),
        };
        self.objects.insert(
            item.object_id,
            MockDocObject {
                id: item.object_id,
                name: item.display_name.clone(),
                layer_id: item.layer_id,
                kind: item.kind,
                result_kind: None,
                endpoints,
                vertices,
                flattened_segments,
            },
        );
    }

    fn apply_packet(&mut self, packet: &PacketV1) -> AcknowledgeOutcome {
        self.apply_packet_checked(packet, None)
            .unwrap_or_else(|err| err)
    }

    fn apply_packet_checked(
        &mut self,
        packet: &PacketV1,
        fail_on_group_index: Option<usize>,
    ) -> Result<AcknowledgeOutcome, AcknowledgeOutcome> {
        if self.revision != packet.correlation.document_revision {
            return Err(AcknowledgeOutcome::Failed {
                revision: packet.correlation.document_revision,
                reason: format!(
                    "stale packet revision {} != current document revision {}",
                    packet.correlation.document_revision, self.revision
                ),
            });
        }
        // Snapshot pre-action state; consumption occurs ONLY after all result groups succeed.
        let snapshot = self.objects.clone();
        let prev_rev = self.revision;
        let prev_seed = self.next_id_seed;
        let prev_counters = self.counters.clone();

        let mut created_ids = Vec::with_capacity(packet.result_groups.len());
        let mut created_names = Vec::with_capacity(packet.result_groups.len());

        for (idx, group) in packet.result_groups.iter().enumerate() {
            if fail_on_group_index == Some(idx) {
                self.objects = snapshot;
                self.revision = prev_rev;
                self.next_id_seed = prev_seed;
                self.counters = prev_counters;
                return Err(AcknowledgeOutcome::Failed {
                    revision: prev_rev,
                    reason: format!("injected publication refusal at result index {idx}"),
                });
            }
            let new_id = obj_id(self.next_id_seed);
            self.next_id_seed = self.next_id_seed.wrapping_add(1);
            let base = group.result_kind.base_name();
            let count = self.counters.entry(base).or_insert(0);
            *count += 1;
            let display = format!("{base}{count}");
            self.objects.insert(
                new_id,
                MockDocObject {
                    id: new_id,
                    name: display.clone(),
                    layer_id: group.output_layer,
                    kind: GeometryKind::Curve,
                    result_kind: Some(group.result_kind),
                    endpoints: Some((group.start, group.end)),
                    vertices: group.planned_polyline_vertices.clone(),
                    flattened_segments: group.flattened_segment_count,
                },
            );
            created_ids.push(new_id);
            created_names.push(display);
        }

        // Only after EVERY result has published do we consume source curves.
        let mut consumed = Vec::with_capacity(packet.consume_ids.len());
        for cid in &packet.consume_ids {
            if self.objects.remove(cid).is_none() {
                self.objects = snapshot;
                self.revision = prev_rev;
                self.next_id_seed = prev_seed;
                self.counters = prev_counters;
                return Err(AcknowledgeOutcome::Failed {
                    revision: prev_rev,
                    reason: "consumed source curve missing during commit".to_string(),
                });
            }
            consumed.push(*cid);
        }

        self.revision += 1;
        self.undo_stack.push((
            prev_rev,
            snapshot,
            packet.operation.command_name().to_string(),
        ));
        self.redo_stack.clear();

        Ok(AcknowledgeOutcome::Applied {
            new_revision: self.revision,
            created_object_ids: created_ids,
            created_names,
            consumed_object_ids: consumed,
        })
    }

    fn undo_last(&mut self) -> bool {
        if let Some((prev_rev, snapshot, label)) = self.undo_stack.pop() {
            let current_rev = self.revision;
            let current_objs = std::mem::replace(&mut self.objects, snapshot);
            self.redo_stack.push((current_rev, current_objs, label));
            self.revision = prev_rev;
            true
        } else {
            false
        }
    }

    fn redo_last(&mut self) -> bool {
        if let Some((next_rev, snapshot, label)) = self.redo_stack.pop() {
            let prev_rev = self.revision;
            let prev_objs = std::mem::replace(&mut self.objects, snapshot);
            self.undo_stack.push((prev_rev, prev_objs, label));
            self.revision = next_rev;
            true
        } else {
            false
        }
    }
}

fn claim_via_wire_with_capacity_retry(
    session: &mut Session,
    req: ClaimRequestC,
) -> (PacketV1, Vec<u8>) {
    let mut written: usize = 0;
    let mut tiny = [0xEEu8; 8];
    let status_short =
        unsafe { session.claim_packet_raw(&req, tiny.as_mut_ptr(), tiny.len(), &mut written) };
    assert_eq!(status_short, AbiStatus::Capacity);
    assert!(written > tiny.len());
    // Capacity refusal must write nothing and must NOT mark the packet claimed.
    assert_eq!(tiny, [0xEEu8; 8]);
    assert!(!session.is_claimed());

    // Zero-capacity probe also returns Capacity without mutating state.
    let mut probe_written: usize = 0;
    let status_zero =
        unsafe { session.claim_packet_raw(&req, std::ptr::null_mut(), 0, &mut probe_written) };
    assert_eq!(status_zero, AbiStatus::Capacity);
    assert_eq!(probe_written, written);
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

#[test]
fn protocol_descriptors_match_join_and_joincopy() {
    for (op, expected_name, expected_keep) in [
        (JoinOperation::Join, "Join", false),
        (JoinOperation::JoinCopy, "JoinCopy", true),
    ] {
        assert_eq!(op.keep_inputs(), expected_keep);
        let desc = op.descriptor();
        assert!(desc.validate().is_ok());
        assert_eq!(desc.name, expected_name);
        assert_eq!(
            desc.steps,
            vec![(
                "Select objects to join:".to_string(),
                StepKind::ObjectsMulti
            )]
        );
        assert_eq!(desc.preselect_names, 1);
        assert!(desc.cancel_on_empty_set);
        assert!(!desc.silent_empty_cancel);
        assert!(desc.options.is_empty());
    }
}

#[test]
fn literal_witness_lines_join_and_joincopy_exact_geometry_layers_and_undo_redo() {
    // Witness: Lines A:(0,0,0)-(1,0,0) on layer 3, B:(1,0,0)-(2,0,0) on layer 7
    // yield one exact Polyline with endpoints (0,0,0),(2,0,0), length 2, output layer 3.
    let a = line_item(1, "A", 10, 3, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    let b = line_item(2, "B", 10, 7, [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]);

    // --- Join ---
    let mut doc = MockDocument::new(10);
    doc.insert_item(&a);
    doc.insert_item(&b);
    let initial_snapshot = doc.objects.clone();

    let (mut session, step) = Session::begin(Input::new(
        corr(100, 1, DOC_A, 10),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![a.clone(), b.clone()],
        vec![a.clone(), b.clone()],
    ))
    .expect("begin Join");
    step.validate().expect("step validates");
    assert_eq!(
        step.history_intent,
        HistoryIntent::ExistingSingleRecordOnApply
    );
    let StepOutcome::AwaitClaim { packet } = step.outcome else {
        panic!("expected AwaitClaim");
    };
    assert_eq!(packet.result_groups.len(), 1);
    let g = &packet.result_groups[0];
    assert_eq!(g.result_kind, ResultCurveKind::Polyline);
    assert_eq!(g.output_layer, 3);
    assert!(!g.closed);
    assert_eq!(g.start, [0.0, 0.0, 0.0]);
    assert_eq!(g.end, [2.0, 0.0, 0.0]);
    assert_eq!(
        g.planned_polyline_vertices.as_deref(),
        Some(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]][..])
    );
    assert!((g.planned_polyline_length().expect("length") - 2.0).abs() < 1e-12);
    assert_eq!(packet.consume_ids, vec![obj_id(1), obj_id(2)]);
    assert!(packet.leftover_curve_ids.is_empty());

    let (wire_pkt, _) = claim_via_wire_with_capacity_retry(
        &mut session,
        ClaimRequestC::new(1, packet.effect_id, 10),
    );
    assert_eq!(wire_pkt, packet);

    let ack = doc.apply_packet(&wire_pkt);
    assert_eq!(doc.objects.len(), 1);
    assert!(!doc.objects.contains_key(&obj_id(1)));
    assert!(!doc.objects.contains_key(&obj_id(2)));
    let (created_id, created_obj) = doc.objects.iter().next().expect("created");
    assert_eq!(created_obj.layer_id, 3);
    assert_eq!(created_obj.result_kind, Some(ResultCurveKind::Polyline));
    assert_eq!(
        created_obj.endpoints,
        Some(([0.0, 0.0, 0.0], [2.0, 0.0, 0.0]))
    );
    assert_eq!(doc.undo_stack.len(), 1);

    let done = session
        .acknowledge(1, packet.effect_id, ack)
        .expect("acknowledge Join");
    done.validate().expect("done step validates");
    assert!(session.is_closed());
    let StepOutcome::Done { plan } = done.outcome else {
        panic!("expected Done");
    };
    plan.validate().expect("plan validates");
    assert!(plan
        .message
        .starts_with("Joined 2 curves into 1: Polyline1 (2 curves)"));
    assert_eq!(plan.created_object_ids, vec![*created_id]);
    assert_eq!(plan.consume_ids, vec![obj_id(1), obj_id(2)]);

    // Undo restores A and B with exact original IDs, layers, and geometry.
    let joined_snapshot = doc.objects.clone();
    assert!(doc.undo_last());
    assert_eq!(doc.revision, 10);
    assert_eq!(doc.objects, initial_snapshot);
    assert!(doc.redo_last());
    assert_eq!(doc.revision, 11);
    assert_eq!(doc.objects, joined_snapshot);

    // --- JoinCopy ---
    let mut cdoc = MockDocument::new(10);
    cdoc.insert_item(&a);
    cdoc.insert_item(&b);
    let c_before = cdoc.objects.clone();

    let (mut csession, cstep) = Session::begin(Input::new(
        corr(101, 1, DOC_A, 10),
        JoinOperation::JoinCopy,
        JoinOptions::for_operation(JoinOperation::JoinCopy, 0.01),
        None,
        vec![a.clone(), b.clone()],
        vec![a.clone(), b.clone()],
    ))
    .expect("begin JoinCopy");
    let StepOutcome::AwaitClaim { packet: cpkt } = cstep.outcome else {
        panic!("expected AwaitClaim");
    };
    assert!(cpkt.options.keep_inputs);
    assert!(cpkt.consume_ids.is_empty());
    assert_eq!(cpkt.result_groups[0].output_layer, 3);
    let (cwire, _) = claim_via_wire_with_capacity_retry(
        &mut csession,
        ClaimRequestC::new(1, cpkt.effect_id, 10),
    );
    let cack = cdoc.apply_packet(&cwire);
    assert_eq!(cdoc.objects.len(), 3);
    assert_eq!(cdoc.objects.get(&obj_id(1)), c_before.get(&obj_id(1)));
    assert_eq!(cdoc.objects.get(&obj_id(2)), c_before.get(&obj_id(2)));
    let cdone = csession
        .acknowledge(1, cpkt.effect_id, cack)
        .expect("acknowledge JoinCopy");
    cdone.validate().expect("JoinCopy done validates");
    let StepOutcome::Done { plan: cplan } = cdone.outcome else {
        panic!("expected Done");
    };
    assert!(cplan
        .message
        .starts_with("Joined copies of 2 curves into 1: Polyline1 (2 curves)"));
    assert!(cplan.consume_ids.is_empty());
}

#[test]
fn curve_policy_uses_1x_document_tolerance_not_surface_2x_tolerance() {
    // Witness: With document tolerance 0.01, gap 0.015 MUST NOT be bridged
    // (surface 2x tolerance = 0.02 does not apply), and unjoinable inputs create no history.
    let a = line_item(1, "A", 5, 0, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    let b_gap_015 = line_item(2, "B", 5, 0, [1.015, 0.0, 0.0], [2.015, 0.0, 0.0]);

    for op in [JoinOperation::Join, JoinOperation::JoinCopy] {
        let (session, step) = Session::begin(Input::new(
            corr(200, 1, DOC_A, 5),
            op,
            JoinOptions::for_operation(op, 0.01),
            None,
            vec![a.clone(), b_gap_015.clone()],
            vec![a.clone(), b_gap_015.clone()],
        ))
        .expect("begin should return Refused step");
        step.validate().expect("refusal step validates");
        assert!(session.is_closed());
        assert!(session.pending_packet().is_none());
        assert_eq!(step.history_intent, HistoryIntent::NoNewRecord);
        match step.outcome {
            StepOutcome::Refused { error, terminal } => {
                assert!(terminal);
                assert_eq!(error.code, ErrorCode::NoJoinableChains);
                assert!(error.diagnostic.contains("do not touch end-to-end"));
            }
            other => panic!("expected Refused for 0.015 gap at 0.01 tol, got {other:?}"),
        }
    }

    // Control: gap 0.009 <= 0.01 DOES bridge into one chain.
    let b_gap_009 = line_item(3, "B_close", 5, 0, [1.009, 0.0, 0.0], [2.009, 0.0, 0.0]);
    let (session_ok, step_ok) = Session::begin(Input::new(
        corr(201, 1, DOC_A, 5),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![a, b_gap_009],
        Vec::new(),
    ))
    .expect("begin within 1x tol");
    assert!(!session_ok.is_closed());
    assert!(matches!(step_ok.outcome, StepOutcome::AwaitClaim { .. }));
}

#[test]
fn last_result_publication_refusal_retains_every_original_and_creates_no_history() {
    // Two disjoint chains -> 2 result groups + 1 leftover curve E.
    // Inject publication refusal on the LAST result (index 1).
    let a = line_item(1, "A", 20, 1, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    let b = line_item(2, "B", 20, 2, [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]);
    let c = line_item(3, "C", 20, 4, [10.0, 0.0, 0.0], [11.0, 0.0, 0.0]);
    let d = line_item(4, "D", 20, 5, [11.0, 0.0, 0.0], [12.0, 0.0, 0.0]);
    let e = line_item(5, "E", 20, 6, [50.0, 0.0, 0.0], [51.0, 0.0, 0.0]);

    let mut doc = MockDocument::new(20);
    for item in [&a, &b, &c, &d, &e] {
        doc.insert_item(item);
    }
    let baseline = doc.objects.clone();

    let (mut session, step) = Session::begin(Input::new(
        corr(300, 1, DOC_A, 20),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![a.clone(), b.clone(), c.clone(), d.clone(), e.clone()],
        vec![a, b, c, d, e],
    ))
    .expect("begin");
    let StepOutcome::AwaitClaim { packet } = step.outcome else {
        panic!("expected AwaitClaim");
    };
    assert_eq!(packet.result_groups.len(), 2);
    assert_eq!(packet.leftover_curve_ids, vec![obj_id(5)]);
    assert_eq!(
        packet.consume_ids,
        vec![obj_id(1), obj_id(2), obj_id(3), obj_id(4)]
    );

    let (wire_pkt, _) = claim_via_wire_with_capacity_retry(
        &mut session,
        ClaimRequestC::new(1, packet.effect_id, 20),
    );

    let fail_outcome = doc
        .apply_packet_checked(&wire_pkt, Some(1))
        .expect_err("injected last-result failure");
    // Every original (A, B, C, D, E) must still be intact; zero partial results; zero undo records.
    assert_eq!(doc.revision, 20);
    assert_eq!(doc.objects, baseline);
    assert!(doc.undo_stack.is_empty());

    let fail_step = session
        .acknowledge(1, packet.effect_id, fail_outcome)
        .expect("acknowledge Failed");
    fail_step.validate().expect("failed step validates");
    assert!(session.is_closed());
    assert_eq!(fail_step.history_intent, HistoryIntent::NoNewRecord);
    match fail_step.outcome {
        StepOutcome::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCode::HostFailed);
            assert!(error.diagnostic.contains("inputs kept"));
        }
        other => panic!("expected Refused, got {other:?}"),
    }
}

#[test]
fn chaining_ordering_reversal_closure_polycurve_merging_and_leftovers() {
    // 1. Backwards middle segment (`b_back` drawn (5,4,0)->(5,0,0)) is reversed when seeded from `a`.
    let a_seg = line_item(1, "A", 1, 9, [0.0, 0.0, 0.0], [5.0, 0.0, 0.0]);
    let b_back = line_item(2, "B_back", 1, 2, [5.0, 4.0, 0.0], [5.0, 0.0, 0.0]); // backwards!
    let c_seg = line_item(3, "C", 1, 4, [5.0, 4.0, 0.0], [0.0, 4.0, 0.0]);

    let (_, bstep) = Session::begin(Input::new(
        corr(399, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![a_seg, b_back, c_seg],
        Vec::new(),
    ))
    .expect("begin backwards middle");
    let StepOutcome::AwaitClaim { packet: bpkt } = bstep.outcome else {
        panic!("expected AwaitClaim");
    };
    let bg = &bpkt.result_groups[0];
    assert_eq!(bg.result_kind, ResultCurveKind::Polyline);
    assert_eq!(bg.members[0].object_id, obj_id(1));
    assert!(!bg.members[0].reverse);
    assert_eq!(bg.members[1].object_id, obj_id(2));
    assert!(bg.members[1].reverse);
    assert_eq!(bg.members[2].object_id, obj_id(3));
    assert!(!bg.members[2].reverse);
    assert_eq!(bg.output_layer, 9);
    assert_eq!(
        bg.planned_polyline_vertices.as_deref(),
        Some(
            &[
                [0.0, 0.0, 0.0],
                [5.0, 0.0, 0.0],
                [5.0, 4.0, 0.0],
                [0.0, 4.0, 0.0]
            ][..]
        )
    );

    // 2. Seeded from the middle: grows both ways into [First, Mid, Last], output_layer from First (9).
    let mid = line_item(1, "Mid", 1, 2, [5.0, 0.0, 0.0], [5.0, 4.0, 0.0]);
    let first = line_item(2, "First", 1, 9, [0.0, 0.0, 0.0], [5.0, 0.0, 0.0]);
    let last = line_item(3, "Last", 1, 4, [5.0, 4.0, 0.0], [0.0, 4.0, 0.0]);

    let (_, step) = Session::begin(Input::new(
        corr(400, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![mid, first, last],
        Vec::new(),
    ))
    .expect("begin");
    let StepOutcome::AwaitClaim { packet } = step.outcome else {
        panic!("expected AwaitClaim");
    };
    assert_eq!(packet.result_groups.len(), 1);
    let g = &packet.result_groups[0];
    assert_eq!(g.result_kind, ResultCurveKind::Polyline);
    assert_eq!(g.members[0].object_id, obj_id(2));
    assert!(!g.members[0].reverse);
    assert_eq!(g.members[1].object_id, obj_id(1));
    assert!(!g.members[1].reverse);
    assert_eq!(g.members[2].object_id, obj_id(3));
    assert!(!g.members[2].reverse);
    assert_eq!(g.output_layer, 9);
    assert_eq!(
        g.planned_polyline_vertices.as_deref(),
        Some(
            &[
                [0.0, 0.0, 0.0],
                [5.0, 0.0, 0.0],
                [5.0, 4.0, 0.0],
                [0.0, 4.0, 0.0]
            ][..]
        )
    );

    // Mixed lines + arc -> PolyCurve with adjacent straight lines merged into 1 segment (total 2 segments).
    let l1 = line_item(10, "L1", 1, 3, [0.0, 0.0, 0.0], [5.0, 0.0, 0.0]);
    let l2 = line_item(11, "L2", 1, 4, [5.0, 0.0, 0.0], [5.0, 2.0, 0.0]);
    let arc = arc_item(12, "Arc", 1, 5, [5.0, 2.0, 0.0], [5.0, 4.0, 0.0], false);
    let (mut mixed_session, mstep) = Session::begin(Input::new(
        corr(401, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![l1, l2, arc],
        Vec::new(),
    ))
    .expect("begin mixed");
    let StepOutcome::AwaitClaim { packet: mpkt } = mstep.outcome else {
        panic!("expected AwaitClaim");
    };
    let mg = &mpkt.result_groups[0];
    assert_eq!(mg.result_kind, ResultCurveKind::PolyCurve);
    assert_eq!(mg.output_layer, 3);
    assert_eq!(mg.flattened_segment_count, 2);
    assert_eq!(mg.planned_polycurve_segments.len(), 2);
    assert!(matches!(
        &mg.planned_polycurve_segments[0],
        PolyCurveSegmentPlanV1::MergedStraightRun { member_indices, vertices }
            if member_indices == &[0, 1] && vertices.len() == 3
    ));
    assert!(matches!(
        &mg.planned_polycurve_segments[1],
        PolyCurveSegmentPlanV1::ExistingCurve { source_object_id, flattened_segment_count: 1, .. }
            if *source_object_id == obj_id(12)
    ));
    let (mwire, _) = claim_via_wire_with_capacity_retry(
        &mut mixed_session,
        ClaimRequestC::new(1, mpkt.effect_id, 1),
    );
    assert_eq!(mwire, mpkt);

    // Straight-only PolyCurve + Line -> Polyline!
    let straight_pc = straight_polycurve_item(
        20,
        "StraightPC",
        1,
        2,
        vec![[5.0, 0.0, 0.0], [5.0, 4.0, 0.0], [0.0, 4.0, 0.0]],
        2,
    );
    let lead = line_item(21, "Lead", 1, 8, [0.0, 0.0, 0.0], [5.0, 0.0, 0.0]);
    let (_, pstep) = Session::begin(Input::new(
        corr(402, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![lead, straight_pc],
        Vec::new(),
    ))
    .expect("begin straight polycurve");
    let StepOutcome::AwaitClaim { packet: ppkt } = pstep.outcome else {
        panic!("expected AwaitClaim");
    };
    assert_eq!(ppkt.result_groups[0].result_kind, ResultCurveKind::Polyline);
    assert_eq!(
        ppkt.result_groups[0]
            .planned_polyline_vertices
            .as_ref()
            .map(Vec::len),
        Some(4)
    );

    // Closed singleton circle is NOT spliced into a touching line.
    let circle = arc_item(30, "Circle", 1, 0, [0.0, 0.0, 0.0], [0.0, 0.0, 0.0], true);
    let tail = line_item(31, "Tail", 1, 0, [0.0, 0.0, 0.0], [9.0, 0.0, 0.0]);
    let (csess, cstep) = Session::begin(Input::new(
        corr(403, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![circle, tail],
        Vec::new(),
    ))
    .expect("begin closed singleton");
    assert!(csess.is_closed());
    assert!(matches!(
        cstep.outcome,
        StepOutcome::Refused {
            error: Error {
                code: ErrorCode::NoJoinableChains,
                ..
            },
            ..
        }
    ));

    // Closed 4-line loop reports closed == true.
    let e1 = line_item(40, "E1", 1, 1, [0.0, 0.0, 0.0], [5.0, 0.0, 0.0]);
    let e2 = line_item(41, "E2", 1, 2, [5.0, 0.0, 0.0], [5.0, 4.0, 0.0]);
    let e3 = line_item(42, "E3", 1, 3, [5.0, 4.0, 0.0], [0.0, 4.0, 0.0]);
    let e4 = line_item(43, "E4", 1, 4, [0.0, 4.0, 0.0], [0.0, 0.0, 0.0]);
    let (_, lstep) = Session::begin(Input::new(
        corr(404, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![e1, e2, e3, e4],
        Vec::new(),
    ))
    .expect("begin loop");
    let StepOutcome::AwaitClaim { packet: lpkt } = lstep.outcome else {
        panic!("expected AwaitClaim");
    };
    assert!(lpkt.result_groups[0].closed);
    assert_eq!(lpkt.result_groups[0].members.len(), 4);
}

#[test]
fn non_curves_surfaces_display_proxy_stale_and_components_refuse_honestly() {
    let a = line_item(1, "A", 1, 0, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    let b = line_item(2, "B", 1, 0, [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]);
    let pt = non_curve_item(3, "Pt", 1, 0, GeometryKind::Point);
    let srf = non_curve_item(4, "Srf", 1, 0, GeometryKind::Surface);

    // 1. Mixed >=2 curves + Point -> curves join, Point skipped & reported, Point NOT consumed.
    let (mut session, step) = Session::begin(Input::new(
        corr(500, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![a.clone(), b.clone(), pt.clone()],
        Vec::new(),
    ))
    .expect("begin with point");
    let StepOutcome::AwaitClaim { packet } = step.outcome else {
        panic!("expected AwaitClaim");
    };
    assert_eq!(packet.skipped_non_curves, 1);
    assert_eq!(packet.not_joined_categories, vec!["points".to_string()]);
    assert_eq!(packet.consume_ids, vec![obj_id(1), obj_id(2)]);
    let mut doc = MockDocument::new(1);
    doc.insert_item(&a);
    doc.insert_item(&b);
    doc.insert_item(&pt);
    let (wire, _) = claim_via_wire_with_capacity_retry(
        &mut session,
        ClaimRequestC::new(1, packet.effect_id, 1),
    );
    let ack = doc.apply_packet(&wire);
    assert!(doc.objects.contains_key(&obj_id(3)));
    let done = session.acknowledge(1, packet.effect_id, ack).expect("ack");
    let StepOutcome::Done { plan } = done.outcome else {
        panic!("expected Done");
    };
    assert!(plan
        .message
        .contains("Not joined: points are not joined yet"));

    // 2. 1 curve + Point -> refused by name with zero history.
    let (s_pt, step_pt) = Session::begin(Input::new(
        corr(501, 1, DOC_A, 1),
        JoinOperation::JoinCopy,
        JoinOptions::for_operation(JoinOperation::JoinCopy, 0.01),
        None,
        vec![a.clone(), pt],
        Vec::new(),
    ))
    .expect("begin 1 curve + point");
    assert!(s_pt.is_closed());
    assert_eq!(step_pt.history_intent, HistoryIntent::NoNewRecord);
    assert!(matches!(
        step_pt.outcome,
        StepOutcome::Refused {
            error: Error { code: ErrorCode::UnsupportedInput, ref diagnostic, .. },
            terminal: true
        } if diagnostic.contains("points are not joined yet")
    ));

    // 3. Surface or mixed curve+surface -> explicitly refused as outside curve-only V1 lane.
    let (s_srf, step_srf) = Session::begin(Input::new(
        corr(502, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![a.clone(), b.clone(), srf],
        Vec::new(),
    ))
    .expect("begin mixed surface");
    assert!(s_srf.is_closed());
    assert!(matches!(
        step_srf.outcome,
        StepOutcome::Refused {
            error: Error { code: ErrorCode::UnsupportedInput, ref diagnostic, .. },
            terminal: true
        } if diagnostic.contains("outside the curve-only V1 foundation")
    ));

    // 4. DisplayProxyOnly -> refused by name.
    let proxy = CurveSelectionItem {
        object_id: obj_id(5),
        revision: 1,
        display_name: "ProxyCurve".to_string(),
        layer_id: 0,
        kind: GeometryKind::Curve,
        capability: CurveJoinCapability::DisplayProxyOnly,
        missing: false,
        component: None,
    };
    let (s_proxy, step_proxy) = Session::begin(Input::new(
        corr(503, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![a.clone(), proxy],
        Vec::new(),
    ))
    .expect("begin proxy");
    assert!(s_proxy.is_closed());
    assert!(matches!(
        step_proxy.outcome,
        StepOutcome::Refused {
            error: Error { code: ErrorCode::MissingExactCapability, ref diagnostic, .. },
            terminal: true
        } if diagnostic.contains("display-proxy tessellation refused")
    ));

    // 5. Stale revision & missing item -> refused.
    let stale = line_item(6, "Stale", 0, 0, [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]);
    let (s_stale, step_stale) = Session::begin(Input::new(
        corr(504, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![a.clone(), stale],
        Vec::new(),
    ))
    .expect("begin stale");
    assert!(s_stale.is_closed());
    assert!(matches!(
        step_stale.outcome,
        StepOutcome::Refused {
            error: Error {
                code: ErrorCode::MissingOrStaleIdentity,
                ..
            },
            terminal: true
        }
    ));

    // 6. Sub-object component -> refused.
    let mut comp_item = b.clone();
    comp_item.component = Some(ComponentRef {
        owner_id: obj_id(2),
        kind: ComponentKind::Edge,
        occurrence: 0,
        revision: 1,
    });
    let err_comp = Session::begin(Input::new(
        corr(505, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![a.clone(), comp_item],
        Vec::new(),
    ))
    .expect_err("component must refuse");
    assert_eq!(err_comp.code, ErrorCode::UnsupportedInput);

    // 7. Duplicate object_id in selection -> refused.
    let (s_dup, step_dup) = Session::begin(Input::new(
        corr(506, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![a.clone(), a],
        Vec::new(),
    ))
    .expect("begin duplicate id");
    assert!(s_dup.is_closed());
    assert!(matches!(
        step_dup.outcome,
        StepOutcome::Refused {
            error: Error {
                code: ErrorCode::InvalidIdentity,
                ..
            },
            terminal: true
        }
    ));
}

#[test]
fn interactive_pick_loop_undo_pick_typed_names_and_retained_pick_loop() {
    let a = line_item(1, "Alpha", 1, 1, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    let b = line_item(2, "Beta", 1, 2, [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]);
    let c = polyline_item(3, "Gamma", 2, 4, vec![[10.0, 0.0, 0.0], [11.0, 0.0, 0.0]]);
    let d = polyline_item(4, "Delta", 2, 5, vec![[11.0, 0.0, 0.0], [12.0, 0.0, 0.0]]);

    let mut begin_input = Input::new(
        corr(600, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        Vec::new(),
        vec![a.clone(), b.clone(), c.clone(), d.clone()],
    );
    begin_input.retained_pick_loop = true;

    let (mut session, step1) = Session::begin(begin_input).expect("begin empty");
    assert!(matches!(step1.outcome, StepOutcome::AwaitInput { .. }));

    // Unsupported option attempt does not advance request_id or mutate picks.
    let opt_err = session
        .feed(Event::new(
            corr(600, 2, DOC_A, 1),
            EventValue::OptionAttempt("Tolerance=0.5".into()),
        ))
        .expect_err("option attempt refuses");
    assert_eq!(opt_err.code, ErrorCode::UnsupportedOption);

    // Pick Alpha, UndoPick (session-local only), pick Alpha & Beta (case-insensitive typed names).
    let s2 = session
        .feed(Event::new(
            corr(600, 2, DOC_A, 1),
            EventValue::AddItems(vec![a]),
        ))
        .expect("add Alpha");
    assert_eq!(s2.history_intent, HistoryIntent::NoNewRecord);

    let s3 = session
        .feed(Event::new(corr(600, 3, DOC_A, 1), EventValue::UndoPick))
        .expect("local pick undo");
    assert_eq!(s3.history_intent, HistoryIntent::NoNewRecord);
    assert!(matches!(
        s3.outcome,
        StepOutcome::AwaitInput {
            diagnostic: Some(ref d),
            ..
        } if d.contains("Removed last pick")
    ));

    // Empty Enter after UndoPick cancels with NoNewRecord!
    let mut cancel_sess_input = Input::new(
        corr(601, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        Vec::new(),
        Vec::new(),
    );
    let (mut csess, _) = Session::begin(cancel_sess_input.clone()).expect("begin");
    let cstep = csess
        .feed(Event::new(corr(601, 2, DOC_A, 1), EventValue::Enter))
        .expect("empty enter cancels");
    assert!(csess.is_closed());
    assert_eq!(cstep.history_intent, HistoryIntent::NoNewRecord);
    assert!(matches!(cstep.outcome, StepOutcome::Cancelled { .. }));

    // Also explicit Cancel event.
    cancel_sess_input.correlation.session_id = 602;
    let (mut csess2, _) = Session::begin(cancel_sess_input).expect("begin");
    let cstep2 = csess2
        .feed(Event::new(corr(602, 2, DOC_A, 1), EventValue::Cancel))
        .expect("cancel");
    assert!(csess2.is_closed());
    assert!(matches!(cstep2.outcome, StepOutcome::Cancelled { .. }));

    // Continue session 600 with typed names.
    session
        .feed(Event::new(
            corr(600, 4, DOC_A, 1),
            EventValue::Text("alpha".into()),
        ))
        .expect("type alpha");
    session
        .feed(Event::new(
            corr(600, 5, DOC_A, 1),
            EventValue::Text("BETA".into()),
        ))
        .expect("type BETA");
    let eff1 = session
        .feed(Event::new(corr(600, 6, DOC_A, 1), EventValue::Enter))
        .expect("confirm batch 1");
    let StepOutcome::AwaitClaim { packet: p1 } = eff1.outcome else {
        panic!("expected AwaitClaim batch 1");
    };
    let (wire1, _) =
        claim_via_wire_with_capacity_retry(&mut session, ClaimRequestC::new(6, p1.effect_id, 1));
    let cont = session
        .acknowledge(
            6,
            p1.effect_id,
            AcknowledgeOutcome::Applied {
                new_revision: 2,
                created_object_ids: vec![obj_id(0xB1)],
                created_names: vec!["Polyline1".into()],
                consumed_object_ids: wire1.consume_ids.clone(),
            },
        )
        .expect("ack batch 1");
    cont.validate().expect("ContinuePickLoop validates");
    assert!(!session.is_closed());
    assert!(matches!(cont.outcome, StepOutcome::ContinuePickLoop { .. }));

    // Batch 2 in the retained pick loop at new revision 2.
    session
        .feed(Event::new(
            corr(600, 7, DOC_A, 2),
            EventValue::AddItems(vec![c, d]),
        ))
        .expect("add Gamma, Delta");
    let eff2 = session
        .feed(Event::new(
            corr(600, 8, DOC_A, 2),
            EventValue::ConfirmSelection,
        ))
        .expect("confirm batch 2");
    let StepOutcome::AwaitClaim { packet: p2 } = eff2.outcome else {
        panic!("expected AwaitClaim batch 2");
    };
    assert_eq!(p2.effect_id, 2);
    let (wire2, _) =
        claim_via_wire_with_capacity_retry(&mut session, ClaimRequestC::new(8, p2.effect_id, 2));
    let cont2 = session
        .acknowledge(
            8,
            p2.effect_id,
            AcknowledgeOutcome::Applied {
                new_revision: 3,
                created_object_ids: vec![obj_id(0xB2)],
                created_names: vec!["Polyline2".into()],
                consumed_object_ids: wire2.consume_ids,
            },
        )
        .expect("ack batch 2");
    cont2.validate().expect("batch 2 validates");
}

#[test]
fn abi_envelope_validation_wire_corruption_and_concurrent_sessions() {
    // Check repr(C) layout alignment and expected sizes.
    assert_eq!(size_of::<InputHeaderC>(), 16);
    assert_eq!(size_of::<EventHeaderC>(), 16);
    assert_eq!(size_of::<ClaimRequestC>(), 40);
    assert_eq!(size_of::<PacketHeaderC>(), 128);
    assert_eq!(size_of::<InputOperandRecordC>(), 48);
    assert_eq!(size_of::<ResultGroupRecordC>(), 96);
    assert_eq!(size_of::<ChainMemberRecordC>(), 48);
    assert_eq!(size_of::<PolyCurvePlanEntryC>(), 56);
    assert_eq!(align_of::<PacketHeaderC>(), 8);

    let a = line_item(1, "A", 1, 0, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    let b = line_item(2, "B", 1, 0, [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]);

    // Unsupported version, malformed size, nonzero reserved, NaN tolerance, out-of-order begin.
    let mut bad = Input::new(
        corr(700, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        Vec::new(),
        Vec::new(),
    );
    bad.schema_version = 99;
    assert_eq!(
        Session::begin(bad.clone()).expect_err("bad version").code,
        ErrorCode::UnsupportedVersion
    );
    bad.schema_version = 1;
    bad.struct_size = 4;
    assert_eq!(
        Session::begin(bad.clone()).expect_err("bad size").code,
        ErrorCode::MalformedSize
    );
    bad.struct_size = size_of::<InputHeaderC>() as u32;
    bad.reserved = 1;
    assert_eq!(
        Session::begin(bad.clone())
            .expect_err("nonzero reserved")
            .code,
        ErrorCode::NonZeroReserved
    );
    bad.reserved = 0;
    bad.options.document_tolerance = f64::NAN;
    assert_eq!(
        Session::begin(bad.clone()).expect_err("nan tol").code,
        ErrorCode::NonFiniteValue
    );
    bad.options.document_tolerance = 0.01;
    bad.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad).expect_err("req != 1").code,
        ErrorCode::OutOfOrderRequest
    );

    // Concurrent sessions on DOC_A and DOC_B remain isolated.
    let (mut s_a, _) = Session::begin(Input::new(
        corr(701, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        Vec::new(),
        Vec::new(),
    ))
    .expect("begin s_a");
    let (mut s_b, _) = Session::begin(Input::new(
        corr(702, 1, DOC_B, 1),
        JoinOperation::JoinCopy,
        JoinOptions::for_operation(JoinOperation::JoinCopy, 0.01),
        None,
        Vec::new(),
        Vec::new(),
    ))
    .expect("begin s_b");

    // Wrong document/session ID, duplicate request, out-of-order request, stale revision leave state intact.
    assert_eq!(
        s_a.feed(Event::new(corr(702, 2, DOC_A, 1), EventValue::Enter))
            .expect_err("wrong session")
            .code,
        ErrorCode::InvalidIdentity
    );
    assert_eq!(
        s_a.feed(Event::new(corr(701, 2, DOC_B, 1), EventValue::Enter))
            .expect_err("wrong doc")
            .code,
        ErrorCode::InvalidIdentity
    );
    assert_eq!(
        s_a.feed(Event::new(corr(701, 1, DOC_A, 1), EventValue::Enter))
            .expect_err("dup req")
            .code,
        ErrorCode::DuplicateRequest
    );
    assert_eq!(
        s_a.feed(Event::new(corr(701, 3, DOC_A, 1), EventValue::Enter))
            .expect_err("gap req")
            .code,
        ErrorCode::OutOfOrderRequest
    );

    // Add items and emit claimable packet on s_a and s_b.
    s_a.feed(Event::new(
        corr(701, 2, DOC_A, 1),
        EventValue::AddItems(vec![a.clone(), b.clone()]),
    ))
    .expect("add a,b");
    let step_a = s_a
        .feed(Event::new(corr(701, 3, DOC_A, 1), EventValue::Enter))
        .expect("enter a");
    let StepOutcome::AwaitClaim { packet: pkt_a } = step_a.outcome else {
        panic!("expected AwaitClaim");
    };

    // Busy while awaiting acknowledgement.
    assert_eq!(
        s_a.feed(Event::new(corr(701, 4, DOC_A, 1), EventValue::Cancel))
            .expect_err("busy")
            .code,
        ErrorCode::Busy
    );

    // Applied without claim fails cleanly (retryable); stale claim fails without marking claimed.
    assert_eq!(
        s_a.acknowledge(
            3,
            pkt_a.effect_id,
            AcknowledgeOutcome::Applied {
                new_revision: 2,
                created_object_ids: vec![obj_id(0xC1)],
                created_names: vec!["Polyline1".into()],
                consumed_object_ids: pkt_a.consume_ids.clone(),
            },
        )
        .expect_err("unclaimed ack")
        .code,
        ErrorCode::InvalidAcknowledgement
    );
    assert_eq!(
        s_a.claim(3, pkt_a.effect_id, 999)
            .expect_err("stale claim")
            .code,
        ErrorCode::StaleRevision
    );
    assert!(!s_a.is_claimed());

    // Overlapping pointer check on serialize_packet_raw & claim_packet_raw.
    let mut overlap_buf = [0u8; 64];
    let overlap_out = overlap_buf.as_mut_ptr().cast::<usize>();
    let overlap_status =
        unsafe { s_a.serialize_packet_raw(overlap_buf.as_mut_ptr(), 64, overlap_out) };
    assert_eq!(overlap_status, AbiStatus::Malformed);

    let (_, wire_bytes) =
        claim_via_wire_with_capacity_retry(&mut s_a, ClaimRequestC::new(3, pkt_a.effect_id, 1));
    // Duplicate claim refused.
    let mut dup_written = 0usize;
    let mut dup_buf = vec![0u8; wire_bytes.len()];
    let dup_status = unsafe {
        s_a.claim_packet_raw(
            &ClaimRequestC::new(3, pkt_a.effect_id, 1),
            dup_buf.as_mut_ptr(),
            dup_buf.len(),
            &mut dup_written,
        )
    };
    assert_eq!(dup_status, AbiStatus::Duplicate);

    // Corrupt wire bytes at various offsets -> all rejected cleanly.
    assert_eq!(
        PacketV1::decode_bytes(&wire_bytes[..16])
            .expect_err("truncated")
            .code,
        ErrorCode::MalformedSize
    );
    let mut bad_ver = wire_bytes.clone();
    bad_ver[0..4].copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(
        PacketV1::decode_bytes(&bad_ver)
            .expect_err("bad wire version")
            .code,
        ErrorCode::UnsupportedVersion
    );
    let mut bad_res = wire_bytes.clone();
    bad_res[20..24].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        PacketV1::decode_bytes(&bad_res)
            .expect_err("nonzero wire reserved")
            .code,
        ErrorCode::NonZeroReserved
    );
    let mut trailing = wire_bytes.clone();
    trailing.push(0xAB);
    assert_eq!(
        PacketV1::decode_bytes(&trailing)
            .expect_err("trailing")
            .code,
        ErrorCode::MalformedSize
    );

    // Join must reject Applied acknowledgement that omits consume_ids.
    assert_eq!(
        s_a.acknowledge(
            3,
            pkt_a.effect_id,
            AcknowledgeOutcome::Applied {
                new_revision: 2,
                created_object_ids: vec![obj_id(0xC1)],
                created_names: vec!["Polyline1".into()],
                consumed_object_ids: Vec::new(),
            },
        )
        .expect_err("missing consume_ids")
        .code,
        ErrorCode::InvalidAcknowledgement
    );

    // Cancelled acknowledgement closes s_a cleanly; s_b still completes independently.
    let cancel_step = s_a
        .acknowledge(
            3,
            pkt_a.effect_id,
            AcknowledgeOutcome::Cancelled { revision: 1 },
        )
        .expect("cancel ack");
    assert!(s_a.is_closed());
    assert_eq!(cancel_step.history_intent, HistoryIntent::NoNewRecord);
    assert_eq!(
        s_a.acknowledge(
            3,
            pkt_a.effect_id,
            AcknowledgeOutcome::Cancelled { revision: 1 }
        )
        .expect_err("dup ack")
        .code,
        ErrorCode::DuplicateAck
    );

    s_b.feed(Event::new(
        corr(702, 2, DOC_B, 1),
        EventValue::AddItems(vec![a, b]),
    ))
    .expect("add s_b");
    let step_b = s_b
        .feed(Event::new(corr(702, 3, DOC_B, 1), EventValue::Enter))
        .expect("enter s_b");
    let StepOutcome::AwaitClaim { packet: pkt_b } = step_b.outcome else {
        panic!("expected AwaitClaim s_b");
    };
    let _ = claim_via_wire_with_capacity_retry(&mut s_b, ClaimRequestC::new(3, pkt_b.effect_id, 1));
    let done_b = s_b
        .acknowledge(
            3,
            pkt_b.effect_id,
            AcknowledgeOutcome::Applied {
                new_revision: 2,
                created_object_ids: vec![obj_id(0xD1)],
                created_names: vec!["Polyline1".into()],
                consumed_object_ids: Vec::new(),
            },
        )
        .expect("apply s_b");
    assert!(s_b.is_closed());
    done_b.validate().expect("done_b validates");

    // StepV1::validate and PlanV1::validate negative controls.
    let mut bad_step = done_b.clone();
    bad_step.schema_version = 2;
    assert_eq!(
        bad_step.validate().expect_err("bad step version").code,
        ErrorCode::UnsupportedVersion
    );
    let mut bad_history_step = done_b.clone();
    bad_history_step.history_intent = HistoryIntent::NoNewRecord;
    assert_eq!(
        bad_history_step
            .validate()
            .expect_err("bad step history")
            .code,
        ErrorCode::InvalidIdentity
    );
    if let StepOutcome::Done { mut plan } = done_b.outcome.clone() {
        plan.consume_ids.push(obj_id(1));
        assert_eq!(
            plan.validate()
                .expect_err("joincopy plan with consume_ids")
                .code,
            ErrorCode::InvalidIdentity
        );
    } else {
        panic!("expected Done");
    }

    // Mismatched outer Step correlation vs inner PlanV1 correlation is rejected.
    let mut bad_corr_step = done_b;
    bad_corr_step.correlation.request_id = 999;
    assert_eq!(
        bad_corr_step
            .validate()
            .expect_err("mismatched step correlation")
            .code,
        ErrorCode::InvalidIdentity
    );
}

#[test]
fn review_regression_guards_pick_order_refresh_bounds_and_validation() {
    // 1. Chronological UndoPick across mixed Text + AddItems removes the most recent pick.
    let a = line_item(1, "A", 1, 0, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    let b = line_item(2, "B", 1, 0, [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]);
    let c = line_item(3, "C", 1, 0, [2.0, 0.0, 0.0], [3.0, 0.0, 0.0]);
    let (mut s_mix, _) = Session::begin(Input::new(
        corr(800, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        Vec::new(),
        vec![a.clone(), b.clone(), c],
    ))
    .expect("begin s_mix");
    s_mix
        .feed(Event::new(
            corr(800, 2, DOC_A, 1),
            EventValue::Text("A".into()),
        ))
        .expect("type A");
    s_mix
        .feed(Event::new(
            corr(800, 3, DOC_A, 1),
            EventValue::AddItems(vec![b.clone(), a.clone()]),
        ))
        .expect("pick B, A");
    // UndoPick must remove the last AddItems pick (A), leaving typed A + staged B.
    s_mix
        .feed(Event::new(corr(800, 4, DOC_A, 1), EventValue::UndoPick))
        .expect("undo last AddItems");
    // UndoPick again removes staged B, leaving only typed A.
    s_mix
        .feed(Event::new(corr(800, 5, DOC_A, 1), EventValue::UndoPick))
        .expect("undo remaining AddItems");
    // Confirming now has only 1 typed name ("A"), so it refuses NotEnoughInputs (not 2!).
    let step_one = s_mix
        .feed(Event::new(corr(800, 6, DOC_A, 1), EventValue::Enter))
        .expect("enter with 1 typed");
    assert!(matches!(
        step_one.outcome,
        StepOutcome::Refused {
            error: Error {
                code: ErrorCode::NotEnoughInputs,
                ..
            },
            ..
        }
    ));

    // 2. RefreshKnownObjects after retained ContinuePickLoop enables typed names at revision 2.
    let mut loop_in = Input::new(
        corr(801, 1, DOC_A, 1),
        JoinOperation::JoinCopy,
        JoinOptions::for_operation(JoinOperation::JoinCopy, 0.01),
        None,
        vec![a.clone(), b.clone()],
        vec![a, b],
    );
    loop_in.retained_pick_loop = true;
    let (mut s_loop, st1) = Session::begin(loop_in).expect("begin loop");
    let StepOutcome::AwaitClaim { packet: lp1 } = st1.outcome else {
        panic!("expected AwaitClaim");
    };
    s_loop.claim(1, lp1.effect_id, 1).expect("claim 1");
    let st_cont = s_loop
        .acknowledge(
            1,
            lp1.effect_id,
            AcknowledgeOutcome::Applied {
                new_revision: 2,
                created_object_ids: vec![obj_id(0xE1)],
                created_names: vec!["Polyline1".into()],
                consumed_object_ids: Vec::new(),
            },
        )
        .expect("ack 1");
    assert!(matches!(
        st_cont.outcome,
        StepOutcome::ContinuePickLoop { .. }
    ));

    let c2 = line_item(10, "C2", 2, 0, [5.0, 0.0, 0.0], [6.0, 0.0, 0.0]);
    let d2 = line_item(11, "D2", 2, 0, [6.0, 0.0, 0.0], [7.0, 0.0, 0.0]);
    s_loop
        .feed(Event::new(
            corr(801, 2, DOC_A, 2),
            EventValue::RefreshKnownObjects(vec![c2, d2]),
        ))
        .expect("refresh known objects at rev 2");
    s_loop
        .feed(Event::new(
            corr(801, 3, DOC_A, 2),
            EventValue::Text("c2".into()),
        ))
        .expect("type c2");
    s_loop
        .feed(Event::new(
            corr(801, 4, DOC_A, 2),
            EventValue::Text("d2".into()),
        ))
        .expect("type d2");
    let st2 = s_loop
        .feed(Event::new(corr(801, 5, DOC_A, 2), EventValue::Enter))
        .expect("confirm rev 2");
    st2.validate().expect("rev 2 step validates");
    assert!(matches!(st2.outcome, StepOutcome::AwaitClaim { .. }));

    // 3. Contradictory straight PolyCurve endpoints are rejected.
    let bad_pc = CurveSelectionItem {
        object_id: obj_id(20),
        revision: 1,
        display_name: "BadStraightPC".into(),
        layer_id: 0,
        kind: GeometryKind::Curve,
        capability: CurveJoinCapability::ExactCurve {
            shape: CurveShapeFacts::PolyCurve {
                is_all_straight: true,
                straight_vertices: vec![[10.0, 0.0, 0.0], [11.0, 0.0, 0.0]],
                segment_count: 1,
                start: [0.0, 0.0, 0.0],
                end: [1.0, 0.0, 0.0],
            },
        },
        missing: false,
        component: None,
    };
    let good_l = line_item(21, "GoodL", 1, 0, [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]);
    let err_pc = Session::begin(Input::new(
        corr(802, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![bad_pc, good_l],
        Vec::new(),
    ))
    .expect_err("contradictory straight polycurve endpoints rejected");
    assert_eq!(err_pc.code, ErrorCode::InvalidIdentity);

    // 4. MAX_TEXT_BYTES names stay within Step::validate and PlanV1::validate bounds.
    let long_name = "x".repeat(MAX_TEXT_BYTES);
    let la = line_item(30, &long_name, 1, 0, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    let lb = line_item(31, "B", 1, 0, [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]);
    let (mut s_long, _) = Session::begin(Input::new(
        corr(803, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        Vec::new(),
        Vec::new(),
    ))
    .expect("begin s_long");
    let st_long_add = s_long
        .feed(Event::new(
            corr(803, 2, DOC_A, 1),
            EventValue::AddItems(vec![la, lb]),
        ))
        .expect("add long name");
    st_long_add
        .validate()
        .expect("long name add step validates");
    let st_long_eff = s_long
        .feed(Event::new(corr(803, 3, DOC_A, 1), EventValue::Enter))
        .expect("enter long");
    let StepOutcome::AwaitClaim { packet: lp_long } = st_long_eff.outcome else {
        panic!("expected AwaitClaim");
    };
    s_long.claim(3, lp_long.effect_id, 1).expect("claim long");
    let st_long_done = s_long
        .acknowledge(
            3,
            lp_long.effect_id,
            AcknowledgeOutcome::Applied {
                new_revision: 2,
                created_object_ids: vec![obj_id(0xF1)],
                created_names: vec![long_name],
                consumed_object_ids: lp_long.consume_ids,
            },
        )
        .expect("ack long created_name");
    st_long_done
        .validate()
        .expect("long created_name plan validates");

    // 5. PolyCurve plan missing a member is rejected by PacketV1::validate.
    let l1 = line_item(40, "L1", 1, 0, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    let l2 = line_item(41, "L2", 1, 0, [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]);
    let arc = arc_item(42, "Arc", 1, 0, [2.0, 0.0, 0.0], [3.0, 0.0, 0.0], false);
    let (_, st_pc) = Session::begin(Input::new(
        corr(804, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![l1, l2, arc],
        Vec::new(),
    ))
    .expect("begin pc");
    let StepOutcome::AwaitClaim { packet: mut pc_pkt } = st_pc.outcome else {
        panic!("expected AwaitClaim");
    };
    pc_pkt.result_groups[0].planned_polycurve_segments.pop();
    assert_eq!(
        pc_pkt
            .validate()
            .expect_err("incomplete polycurve plan rejected")
            .code,
        ErrorCode::InvalidIdentity
    );

    // 6. PolyCurve (with MergedStraightRun) followed by Polyline survives wire round-trip.
    let pc_l1 = line_item(50, "PCL1", 1, 1, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    let pc_l2 = line_item(51, "PCL2", 1, 1, [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]);
    let pc_arc = arc_item(52, "PCArc", 1, 1, [2.0, 0.0, 0.0], [3.0, 0.0, 0.0], false);
    let pl_l1 = line_item(53, "PLL1", 1, 2, [20.0, 0.0, 0.0], [21.0, 0.0, 0.0]);
    let pl_l2 = line_item(54, "PLL2", 1, 2, [21.0, 0.0, 0.0], [22.0, 0.0, 0.0]);
    let (mut s_order, st_order) = Session::begin(Input::new(
        corr(805, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![pc_l1, pc_l2, pc_arc, pl_l1, pl_l2],
        Vec::new(),
    ))
    .expect("begin mixed-order groups");
    let StepOutcome::AwaitClaim { packet: p_order } = st_order.outcome else {
        panic!("expected AwaitClaim");
    };
    assert_eq!(p_order.result_groups.len(), 2);
    assert_eq!(
        p_order.result_groups[0].result_kind,
        ResultCurveKind::PolyCurve
    );
    assert_eq!(
        p_order.result_groups[1].result_kind,
        ResultCurveKind::Polyline
    );
    let (wire_order, _) = claim_via_wire_with_capacity_retry(
        &mut s_order,
        ClaimRequestC::new(1, p_order.effect_id, 1),
    );
    assert_eq!(wire_order, p_order);

    // 7. Polyline endpoint mismatch and category mismatch fail PacketV1::validate.
    let mut bad_end = wire_order.clone();
    bad_end.result_groups[1].end = [99.0, 0.0, 0.0];
    assert_eq!(
        bad_end
            .validate()
            .expect_err("mismatched polyline end")
            .code,
        ErrorCode::InvalidIdentity
    );
    let mut bad_cat = wire_order;
    bad_cat.not_joined_categories.push("meshes".into());
    assert_eq!(
        bad_cat.validate().expect_err("unmatched category").code,
        ErrorCode::InvalidIdentity
    );

    // 8. Flattened segment count u32 overflow is rejected rather than saturated.
    let huge_pc = CurveSelectionItem {
        object_id: obj_id(60),
        revision: 1,
        display_name: "HugePC".into(),
        layer_id: 0,
        kind: GeometryKind::Curve,
        capability: CurveJoinCapability::ExactCurve {
            shape: CurveShapeFacts::PolyCurve {
                is_all_straight: false,
                straight_vertices: Vec::new(),
                segment_count: u32::MAX,
                start: [0.0, 0.0, 0.0],
                end: [1.0, 0.0, 0.0],
            },
        },
        missing: false,
        component: None,
    };
    let next_arc = arc_item(61, "NextArc", 1, 0, [1.0, 0.0, 0.0], [2.0, 0.0, 0.0], false);
    let (s_ovf, st_ovf) = Session::begin(Input::new(
        corr(806, 1, DOC_A, 1),
        JoinOperation::Join,
        JoinOptions::for_operation(JoinOperation::Join, 0.01),
        None,
        vec![huge_pc, next_arc],
        Vec::new(),
    ))
    .expect("begin overflow");
    assert!(s_ovf.is_closed());
    assert!(matches!(
        st_ovf.outcome,
        StepOutcome::Refused {
            error: Error {
                code: ErrorCode::LimitExceeded,
                ..
            },
            terminal: true
        }
    ));
}
