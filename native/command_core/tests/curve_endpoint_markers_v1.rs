//! Integration tests for `curve_endpoint_markers_v1` (`CrvStart` / `CrvEnd`, #700).
//!
//! Exercises the real `Session` producer, protocol `Descriptor` parity,
//! C-ABI-compatible `ClaimRequestC` / `PacketHeaderC` / `MarkerRecordC` wire
//! serialization, capacity negotiation without state advancement, strict
//! preflight/authority/revision validation, and `Applied`/`Failed`/`Cancelled`
//! acknowledgements with a deterministic test-only document consumer.

use narwhal_command_core::curve_endpoint_markers_v1::*;
use narwhal_command_core::protocol::StepKind;
use std::collections::BTreeMap;
use std::mem::size_of;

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
        capability: EndpointCapability::ExactCurveEndpoints {
            start,
            end,
            is_closed: false,
            is_rational: false,
        },
        missing: false,
        component: None,
    }
}

fn circle_item(seed: u8, name: &str, rev: u64, layer_id: u32, seam: Point3) -> CurveSelectionItem {
    CurveSelectionItem {
        object_id: obj_id(seed),
        revision: rev,
        display_name: name.to_string(),
        layer_id,
        kind: GeometryKind::Curve,
        capability: EndpointCapability::ExactCurveEndpoints {
            start: seam,
            end: seam,
            is_closed: true,
            is_rational: true,
        },
        missing: false,
        component: None,
    }
}

fn point_item(seed: u8, name: &str, rev: u64, layer_id: u32) -> CurveSelectionItem {
    CurveSelectionItem {
        object_id: obj_id(seed),
        revision: rev,
        display_name: name.to_string(),
        layer_id,
        kind: GeometryKind::Point,
        capability: EndpointCapability::NotACurve,
        missing: false,
        component: None,
    }
}

/// Test-only mock document consumer verifying object counts, exact coordinates,
/// layers, unchanged source curves, and single-record Undo/Redo state.
#[derive(Clone, Debug, PartialEq)]
struct MockDocObject {
    id: ObjectId,
    name: String,
    layer_id: u32,
    kind: GeometryKind,
    point: Option<Point3>,
    curve_ends: Option<(Point3, Point3)>,
}

struct MockDocument {
    revision: u64,
    objects: BTreeMap<ObjectId, MockDocObject>,
    undo_stack: Vec<(u64, BTreeMap<ObjectId, MockDocObject>, String)>,
    next_id_seed: u8,
}

impl MockDocument {
    fn new(revision: u64) -> Self {
        Self {
            revision,
            objects: BTreeMap::new(),
            undo_stack: Vec::new(),
            next_id_seed: 0xA0,
        }
    }

    fn insert_curve(&mut self, item: &CurveSelectionItem) {
        if let EndpointCapability::ExactCurveEndpoints { start, end, .. } = item.capability {
            self.objects.insert(
                item.object_id,
                MockDocObject {
                    id: item.object_id,
                    name: item.display_name.clone(),
                    layer_id: item.layer_id,
                    kind: GeometryKind::Curve,
                    point: None,
                    curve_ends: Some((start, end)),
                },
            );
        }
    }

    fn apply_packet(&mut self, packet: &PacketV1) -> AcknowledgeOutcome {
        self.apply_packet_checked(packet, None)
            .expect("unchecked apply_packet failed")
    }

    fn apply_packet_checked(
        &mut self,
        packet: &PacketV1,
        fail_on_index: Option<usize>,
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
        let snapshot = self.objects.clone();
        let prev_rev = self.revision;
        let prev_seed = self.next_id_seed;
        let mut created_ids = Vec::with_capacity(packet.markers.len());
        let mut created_names = Vec::with_capacity(packet.markers.len());
        for (idx, marker) in packet.markers.iter().enumerate() {
            if fail_on_index == Some(idx) {
                self.objects = snapshot;
                self.revision = prev_rev;
                self.next_id_seed = prev_seed;
                return Err(AcknowledgeOutcome::Failed {
                    revision: prev_rev,
                    reason: format!("injected marker creation failure at index {idx}"),
                });
            }
            let new_id = obj_id(self.next_id_seed);
            self.next_id_seed = self.next_id_seed.wrapping_add(1);
            let label = format!("Point {}", idx + 1);
            self.objects.insert(
                new_id,
                MockDocObject {
                    id: new_id,
                    name: label.clone(),
                    layer_id: marker.source_layer_id,
                    kind: GeometryKind::Point,
                    point: Some(marker.point),
                    curve_ends: None,
                },
            );
            created_ids.push(new_id);
            created_names.push(label);
        }
        self.revision += 1;
        self.undo_stack.push((
            prev_rev,
            snapshot,
            packet.operation.command_name().to_string(),
        ));
        Ok(AcknowledgeOutcome::Applied {
            new_revision: self.revision,
            created_object_ids: created_ids,
            created_names,
        })
    }

    fn undo_last(&mut self) {
        if let Some((prev_rev, snapshot, _)) = self.undo_stack.pop() {
            self.revision = prev_rev;
            self.objects = snapshot;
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
fn protocol_descriptors_match_crvstart_and_crvend() {
    for (op, expected_name) in [
        (EndpointOperation::CrvStart, "CrvStart"),
        (EndpointOperation::CrvEnd, "CrvEnd"),
    ] {
        let desc = op.descriptor();
        assert!(desc.validate().is_ok());
        assert_eq!(desc.name, expected_name);
        assert_eq!(
            desc.steps,
            vec![("Select curves:".to_string(), StepKind::ObjectsMulti)]
        );
        assert_eq!(desc.preselect_names, 1);
        assert!(desc.cancel_on_empty_set);
        assert!(!desc.silent_empty_cancel);
        assert!(desc.options.is_empty());
    }
}

#[test]
fn line_endpoints_and_source_layer_witness_for_crvstart_and_crvend() {
    let line = line_item(1, "Line 1", 7, 7, [1.0, 2.0, 3.0], [4.0, 6.0, 3.0]);

    // CrvStart on (1,2,3)-(4,6,3), layer 7 -> adds (1,2,3) on layer 7
    let mut doc = MockDocument::new(7);
    doc.insert_curve(&line);
    let (mut start_sess, start_step) = Session::begin(Input::new(
        corr(10, 1, DOC_A, 7),
        EndpointOperation::CrvStart,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvStart),
        None,
        vec![line.clone()],
        vec![],
    ))
    .expect("begin CrvStart");
    let start_packet = match start_step.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim for preselected line, got {other:?}"),
    };
    assert_eq!(start_packet.operation, EndpointOperation::CrvStart);
    assert_eq!(start_packet.options.endpoint, EndpointChoice::Start);
    assert_eq!(start_packet.markers.len(), 1);
    assert_eq!(start_packet.markers[0].point, [1.0, 2.0, 3.0]);
    assert_eq!(start_packet.markers[0].source_layer_id, 7);
    assert!(start_packet.consume_ids.is_empty());

    let (decoded_start, _) = claim_via_wire_with_capacity_retry(
        &mut start_sess,
        ClaimRequestC::new(1, start_packet.effect_id, 7),
    );
    assert_eq!(decoded_start, start_packet);
    let outcome = doc.apply_packet(&decoded_start);
    let done = start_sess
        .acknowledge(1, start_packet.effect_id, outcome)
        .expect("acknowledge CrvStart");
    assert!(start_sess.is_closed());
    assert_eq!(
        done.history_intent,
        HistoryIntent::ExistingSingleRecordOnApply
    );
    match done.outcome {
        StepOutcome::Done { plan } => {
            assert_eq!(
                plan.message,
                "CrvStart: placed 1 point object(s) at the start of 1 curve(s)"
            );
            assert_eq!(plan.markers[0].point, [1.0, 2.0, 3.0]);
            assert_eq!(plan.markers[0].source_layer_id, 7);
        }
        other => panic!("expected Done, got {other:?}"),
    }
    assert_eq!(doc.objects.len(), 2);
    assert_eq!(
        doc.objects[&line.object_id].curve_ends,
        Some(([1.0, 2.0, 3.0], [4.0, 6.0, 3.0]))
    );
    doc.undo_last();
    assert_eq!(doc.objects.len(), 1);
    assert_eq!(doc.revision, 7);

    // CrvEnd on (1,2,3)-(4,6,3), layer 7 -> adds (4,6,3) on layer 7
    let (mut end_sess, end_step) = Session::begin(Input::new(
        corr(11, 1, DOC_A, 7),
        EndpointOperation::CrvEnd,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvEnd),
        None,
        vec![line.clone()],
        vec![],
    ))
    .expect("begin CrvEnd");
    let end_packet = match end_step.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim for preselected CrvEnd, got {other:?}"),
    };
    assert_eq!(end_packet.operation, EndpointOperation::CrvEnd);
    assert_eq!(end_packet.options.endpoint, EndpointChoice::End);
    assert_eq!(end_packet.markers.len(), 1);
    assert_eq!(
        end_packet.markers[0].point,
        [4.0, 6.0, 3.0],
        "CrvEnd must serialize End endpoint (4,6,3)"
    );
    assert_eq!(end_packet.markers[0].source_layer_id, 7);

    let (decoded_end, _) = claim_via_wire_with_capacity_retry(
        &mut end_sess,
        ClaimRequestC::new(1, end_packet.effect_id, 7),
    );
    assert_eq!(
        decoded_end.markers[0].point,
        [4.0, 6.0, 3.0],
        "wire-decoded CrvEnd packet must carry End endpoint (4,6,3)"
    );
    assert_eq!(decoded_end.markers[0].endpoint, EndpointChoice::End);
    let outcome = doc.apply_packet(&decoded_end);
    let done = end_sess
        .acknowledge(1, end_packet.effect_id, outcome)
        .expect("acknowledge CrvEnd");
    assert!(done.to_controller_step().done);
    match done.outcome {
        StepOutcome::Done { plan } => {
            assert_eq!(
                plan.message,
                "CrvEnd: placed 1 point object(s) at the end of 1 curve(s)"
            );
            assert_eq!(plan.markers[0].point, [4.0, 6.0, 3.0]);
        }
        other => panic!("expected Done, got {other:?}"),
    }
}

#[test]
fn closed_rational_circle_emits_coincident_endpoint_markers() {
    let seam = [5.0, -1.0, 5.0];
    let circle = circle_item(2, "Circle 1", 3, 4, seam);

    for op in [EndpointOperation::CrvStart, EndpointOperation::CrvEnd] {
        let (mut sess, step) = Session::begin(Input::new(
            corr(20, 1, DOC_A, 3),
            op,
            EndpointMarkerOptions::for_operation(op),
            None,
            vec![circle.clone()],
            vec![],
        ))
        .expect("begin closed circle");
        let packet = match step.outcome {
            StepOutcome::AwaitClaim { packet } => packet,
            other => panic!("expected AwaitClaim, got {other:?}"),
        };
        assert_eq!(packet.markers.len(), 1);
        assert_eq!(packet.markers[0].point, seam);
        assert_eq!(packet.markers[0].source_layer_id, 4);
        assert_eq!(packet.markers[0].endpoint, op.endpoint_choice());

        let (decoded, _) = claim_via_wire_with_capacity_retry(
            &mut sess,
            ClaimRequestC::new(1, packet.effect_id, 3),
        );
        assert_eq!(decoded.markers[0].point, seam);
    }
}

#[test]
fn point_only_and_mixed_selections_match_retained_source_behavior() {
    let pt = point_item(3, "Point 1", 5, 2);
    let line = line_item(4, "Line 2", 5, 9, [-2.0, 0.0, 1.5], [3.5, 4.25, -1.0]);

    // Point-only selection -> terminal refusal, zero packet, zero history.
    let (sess_pt, step_pt) = Session::begin(Input::new(
        corr(30, 1, DOC_A, 5),
        EndpointOperation::CrvStart,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvStart),
        None,
        vec![pt.clone()],
        vec![],
    ))
    .expect("begin point-only");
    assert!(sess_pt.is_closed());
    assert!(sess_pt.pending_packet().is_none());
    assert_eq!(step_pt.history_intent, HistoryIntent::NoNewRecord);
    match step_pt.outcome {
        StepOutcome::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCode::NoCurvesSelected);
            assert_eq!(
                error.diagnostic,
                "CrvStart: only curves can be marked -- the selection contains no curves"
            );
        }
        other => panic!("expected NoCurvesSelected refusal, got {other:?}"),
    }

    // Mixed curve + point -> 1 marker created on layer 9, 1 non-curve skipped.
    let (mut sess_mix, step_mix) = Session::begin(Input::new(
        corr(31, 1, DOC_A, 5),
        EndpointOperation::CrvEnd,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvEnd),
        None,
        vec![pt, line],
        vec![],
    ))
    .expect("begin mixed");
    let packet = match step_mix.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    assert_eq!(packet.ordered_inputs.len(), 2);
    assert_eq!(packet.markers.len(), 1);
    assert_eq!(packet.skipped_non_curves, 1);
    assert_eq!(packet.markers[0].point, [3.5, 4.25, -1.0]);
    assert_eq!(packet.markers[0].source_layer_id, 9);

    let (decoded, _) = claim_via_wire_with_capacity_retry(
        &mut sess_mix,
        ClaimRequestC::new(1, packet.effect_id, 5),
    );
    assert_eq!(decoded.skipped_non_curves, 1);
    let ack = sess_mix
        .acknowledge(
            1,
            packet.effect_id,
            AcknowledgeOutcome::Applied {
                new_revision: 6,
                created_object_ids: vec![obj_id(0xB1)],
                created_names: vec!["Point 1".to_string()],
            },
        )
        .expect("ack mixed");
    match ack.outcome {
        StepOutcome::Done { plan } => {
            assert_eq!(
                plan.message,
                "CrvEnd: placed 1 point object(s) at the end of 1 curve(s) (1 non-curve(s) skipped)"
            );
        }
        other => panic!("expected Done, got {other:?}"),
    }
}

#[test]
fn interactive_pick_loop_typed_names_and_empty_cancel() {
    let line = line_item(5, "CurveA", 12, 3, [0.0, 0.0, 0.0], [10.0, 0.0, 0.0]);
    let (mut sess, begin_step) = Session::begin(Input::new(
        corr(40, 1, DOC_A, 12),
        EndpointOperation::CrvStart,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvStart),
        None,
        vec![],
        vec![line.clone()],
    ))
    .expect("begin interactive");
    assert!(!sess.is_closed());
    match &begin_step.outcome {
        StepOutcome::AwaitInput { prompt, diagnostic } => {
            assert_eq!(prompt, "Select curves:");
            assert!(diagnostic.is_none());
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }

    // Unsupported option attempt & point pick leave session intact without advancing request watermark.
    let opt_err = sess
        .feed(Event::new(
            corr(40, 2, DOC_A, 12),
            EventValue::OptionAttempt("UnknownOpt=Yes".to_string()),
        ))
        .expect_err("unknown option must refuse");
    assert_eq!(opt_err.code, ErrorCode::UnsupportedOption);

    let pt_err = sess
        .feed(Event::new(
            corr(40, 2, DOC_A, 12),
            EventValue::Point([1.0, 2.0, 3.0]),
        ))
        .expect_err("point pick at curve selection must refuse");
    assert_eq!(pt_err.code, ErrorCode::UnsupportedInput);

    // Unknown typed name clears invalid typed set and keeps selection prompt open for correction.
    sess.feed(Event::new(
        corr(40, 2, DOC_A, 12),
        EventValue::Text("CurvA_typo".to_string()),
    ))
    .expect("stage unknown typed name");
    let retry_step = sess
        .feed(Event::new(corr(40, 3, DOC_A, 12), EventValue::Enter))
        .expect("unknown name keeps session open");
    assert!(!sess.is_closed());
    match retry_step.outcome {
        StepOutcome::AwaitInput { prompt, diagnostic } => {
            assert_eq!(prompt, "Select curves:");
            assert!(diagnostic
                .as_deref()
                .unwrap_or_default()
                .contains("CurvA_typo"));
        }
        other => panic!("expected non-terminal AwaitInput, got {other:?}"),
    }

    // Typed name accumulates and stays in pick loop.
    let step2 = sess
        .feed(Event::new(
            corr(40, 4, DOC_A, 12),
            EventValue::Text("CurveA".to_string()),
        ))
        .expect("typed curve name");
    match step2.outcome {
        StepOutcome::AwaitInput { prompt, diagnostic } => {
            assert_eq!(prompt, "Select curves:");
            assert_eq!(
                diagnostic.as_deref(),
                Some("CurveA added (1 so far) -- press Enter when done")
            );
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }

    // Enter confirms and emits claimable packet.
    let step3 = sess
        .feed(Event::new(corr(40, 5, DOC_A, 12), EventValue::Enter))
        .expect("confirm");
    match step3.outcome {
        StepOutcome::AwaitClaim { packet } => {
            assert_eq!(packet.markers.len(), 1);
            assert_eq!(packet.markers[0].point, [0.0, 0.0, 0.0]);
            assert_eq!(packet.markers[0].source_layer_id, 3);
        }
        other => panic!("expected AwaitClaim, got {other:?}"),
    }

    // Empty Enter cancels cleanly with no document history.
    let (mut cancel_sess, _) = Session::begin(Input::new(
        corr(41, 1, DOC_A, 12),
        EndpointOperation::CrvEnd,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvEnd),
        None,
        vec![],
        vec![],
    ))
    .expect("begin cancel");
    let cancel_step = cancel_sess
        .feed(Event::new(corr(41, 2, DOC_A, 12), EventValue::Enter))
        .expect("empty enter cancels");
    assert!(cancel_sess.is_closed());
    assert_eq!(cancel_step.history_intent, HistoryIntent::NoNewRecord);
    assert_eq!(
        cancel_step.outcome,
        StepOutcome::Cancelled {
            message: "CrvEnd cancelled".to_string()
        }
    );
}

#[test]
fn missing_stale_ambiguous_and_display_proxy_refuse_at_preflight() {
    // Missing flag
    let mut missing = line_item(6, "CurveMissing", 4, 1, [0.0; 3], [1.0; 3]);
    missing.missing = true;
    let (s1, st1) = Session::begin(Input::new(
        corr(50, 1, DOC_A, 4),
        EndpointOperation::CrvStart,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvStart),
        None,
        vec![missing],
        vec![],
    ))
    .expect("begin missing");
    assert!(s1.is_closed());
    assert!(matches!(
        st1.outcome,
        StepOutcome::Refused {
            error: Error {
                code: ErrorCode::MissingOrStaleIdentity,
                ..
            },
            terminal: true
        }
    ));

    // Stale item revision
    let stale_item = line_item(7, "CurveStale", 3, 1, [0.0; 3], [1.0; 3]);
    let (s2, st2) = Session::begin(Input::new(
        corr(51, 1, DOC_A, 4),
        EndpointOperation::CrvStart,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvStart),
        None,
        vec![stale_item],
        vec![],
    ))
    .expect("begin stale item");
    assert!(s2.is_closed());
    assert!(matches!(
        st2.outcome,
        StepOutcome::Refused {
            error: Error {
                code: ErrorCode::MissingOrStaleIdentity,
                ..
            },
            terminal: true
        }
    ));

    // DisplayProxyOnly master -> named refusal, zero markers, no tessellation fallback
    let proxy_master = CurveSelectionItem {
        object_id: obj_id(8),
        revision: 4,
        display_name: "MasterCurve".to_string(),
        layer_id: 2,
        kind: GeometryKind::Curve,
        capability: EndpointCapability::DisplayProxyOnly,
        missing: false,
        component: None,
    };
    let (s3, st3) = Session::begin(Input::new(
        corr(52, 1, DOC_A, 4),
        EndpointOperation::CrvEnd,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvEnd),
        None,
        vec![proxy_master],
        vec![],
    ))
    .expect("begin display proxy");
    assert!(s3.is_closed());
    assert!(s3.pending_packet().is_none());
    match st3.outcome {
        StepOutcome::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCode::MissingExactCapability);
            assert!(error.diagnostic.contains("CrvEnd"));
            assert!(error.diagnostic.contains("MasterCurve"));
        }
        other => panic!("expected MissingExactCapability refusal, got {other:?}"),
    }

    // Ambiguous same-name objects when fed by display name
    let dup1 = line_item(9, "SharedName", 4, 1, [0.0; 3], [1.0, 0.0, 0.0]);
    let dup2 = line_item(10, "SharedName", 4, 2, [0.0; 3], [2.0, 0.0, 0.0]);
    let (mut s4, _) = Session::begin(Input::new(
        corr(53, 1, DOC_A, 4),
        EndpointOperation::CrvEnd,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvEnd),
        None,
        vec![],
        vec![dup1, dup2],
    ))
    .expect("begin ambiguous");
    s4.feed(Event::new(
        corr(53, 2, DOC_A, 4),
        EventValue::Text("SharedName".to_string()),
    ))
    .expect("stage typed name");
    let st4 = s4
        .feed(Event::new(corr(53, 3, DOC_A, 4), EventValue::Enter))
        .expect("confirm ambiguous");
    assert!(s4.is_closed());
    assert!(matches!(
        st4.outcome,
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
fn abi_validation_duplicate_claims_stale_revisions_and_wire_corruption() {
    let line = line_item(11, "Line ABI", 10, 5, [1.0, 1.0, 1.0], [2.0, 3.0, 4.0]);
    let (mut sess, step) = Session::begin(Input::new(
        corr(60, 1, DOC_A, 10),
        EndpointOperation::CrvEnd,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvEnd),
        None,
        vec![line],
        vec![],
    ))
    .expect("begin");
    let packet = match step.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        _ => panic!("expected AwaitClaim"),
    };

    // Busy while pending
    let busy_err = sess
        .feed(Event::new(corr(60, 2, DOC_A, 10), EventValue::Cancel))
        .expect_err("must be Busy while packet pending");
    assert_eq!(busy_err.code, ErrorCode::Busy);

    // Null pointers / bad ClaimRequestC header / stale claim leave pending packet intact
    let mut out_len: usize = 0;
    let valid_req = ClaimRequestC::new(1, packet.effect_id, 10);
    unsafe {
        assert_eq!(
            sess.claim_packet_raw(std::ptr::null(), std::ptr::null_mut(), 0, &mut out_len),
            AbiStatus::Malformed
        );
        assert_eq!(
            sess.claim_packet_raw(&valid_req, std::ptr::null_mut(), 16, &mut out_len),
            AbiStatus::Malformed
        );
        let mut bad_ver = valid_req;
        bad_ver.version = 2;
        assert_eq!(
            sess.claim_packet_raw(&bad_ver, std::ptr::null_mut(), 0, &mut out_len),
            AbiStatus::VersionMismatch
        );
        let mut bad_size = valid_req;
        bad_size.size = 4;
        assert_eq!(
            sess.claim_packet_raw(&bad_size, std::ptr::null_mut(), 0, &mut out_len),
            AbiStatus::Malformed
        );
        let mut bad_res = valid_req;
        bad_res.reserved = 1;
        assert_eq!(
            sess.claim_packet_raw(&bad_res, std::ptr::null_mut(), 0, &mut out_len),
            AbiStatus::Malformed
        );
        let stale_req = ClaimRequestC::new(1, packet.effect_id, 11);
        assert_eq!(
            sess.claim_packet_raw(&stale_req, std::ptr::null_mut(), 0, &mut out_len),
            AbiStatus::Stale
        );
    }
    assert!(!sess.is_claimed());

    // Valid capacity retry + claim, then duplicate claim is refused
    let (_decoded, mut wire_bytes) = claim_via_wire_with_capacity_retry(&mut sess, valid_req);
    unsafe {
        let mut dummy = vec![0u8; 512];
        assert_eq!(
            sess.claim_packet_raw(&valid_req, dummy.as_mut_ptr(), dummy.len(), &mut out_len),
            AbiStatus::Duplicate
        );
    }

    // Wire corruption checks (header version, size, reserved, payload_bytes, non-finite float)
    let mut bad_version = wire_bytes.clone();
    bad_version[0] = 9;
    assert_eq!(
        PacketV1::decode_bytes(&bad_version).unwrap_err().code,
        ErrorCode::UnsupportedVersion
    );

    let mut bad_header_size = wire_bytes.clone();
    bad_header_size[4] = 12;
    assert_eq!(
        PacketV1::decode_bytes(&bad_header_size).unwrap_err().code,
        ErrorCode::MalformedSize
    );

    let mut bad_reserved = wire_bytes.clone();
    bad_reserved[24] = 1; // PacketHeaderC.reserved offset
    assert_eq!(
        PacketV1::decode_bytes(&bad_reserved).unwrap_err().code,
        ErrorCode::NonZeroReserved
    );

    let mut bad_nan = wire_bytes.clone();
    // Corrupt marker coordinate to NaN (PacketHeaderC=104 + InputOperandRecordC=48 + MarkerRecordC point offset 40 = 192)
    let nan_bytes = f64::NAN.to_le_bytes();
    bad_nan[192..200].copy_from_slice(&nan_bytes);
    assert_eq!(
        PacketV1::decode_bytes(&bad_nan).unwrap_err().code,
        ErrorCode::NonFiniteValue
    );

    wire_bytes.truncate(size_of::<PacketHeaderC>() - 1);
    assert_eq!(
        PacketV1::decode_bytes(&wire_bytes).unwrap_err().code,
        ErrorCode::MalformedSize
    );

    // Failed acknowledgement requires base revision and emits no history; duplicate ack fails
    let bad_fail_rev = sess
        .acknowledge(
            1,
            packet.effect_id,
            AcknowledgeOutcome::Failed {
                revision: 11,
                reason: "boom".to_string(),
            },
        )
        .expect_err("Failed with moved revision must be rejected");
    assert_eq!(bad_fail_rev.code, ErrorCode::InvalidAcknowledgement);

    let failed_step = sess
        .acknowledge(
            1,
            packet.effect_id,
            AcknowledgeOutcome::Failed {
                revision: 10,
                reason: "kernel refused point creation".to_string(),
            },
        )
        .expect("valid Failed ack");
    assert!(sess.is_closed());
    assert_eq!(failed_step.history_intent, HistoryIntent::NoNewRecord);
    assert!(matches!(
        failed_step.outcome,
        StepOutcome::Refused {
            error: Error {
                code: ErrorCode::HostFailed,
                ..
            },
            terminal: true
        }
    ));

    let dup_ack = sess
        .acknowledge(
            1,
            packet.effect_id,
            AcknowledgeOutcome::Cancelled { revision: 10 },
        )
        .expect_err("duplicate ack must fail");
    assert_eq!(dup_ack.code, ErrorCode::DuplicateAck);
}

#[test]
fn independent_concurrent_sessions_and_cancelled_acknowledgement() {
    let line_a = line_item(21, "A", 1, 1, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    let line_b = line_item(22, "B", 8, 2, [0.0, 1.0, 0.0], [0.0, 5.0, 0.0]);

    let (mut s_a, _) = Session::begin(Input::new(
        corr(100, 1, DOC_A, 1),
        EndpointOperation::CrvStart,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvStart),
        None,
        vec![],
        vec![],
    ))
    .expect("begin A");
    let (mut s_b, st_b) = Session::begin(Input::new(
        corr(200, 1, DOC_B, 8),
        EndpointOperation::CrvEnd,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvEnd),
        None,
        vec![line_b],
        vec![],
    ))
    .expect("begin B");

    // Stale revision or out-of-order request on session A leaves it unaffected
    assert_eq!(
        s_a.feed(Event::new(corr(100, 3, DOC_A, 1), EventValue::Enter))
            .unwrap_err()
            .code,
        ErrorCode::OutOfOrderRequest
    );
    assert_eq!(
        s_a.feed(Event::new(corr(100, 2, DOC_A, 0), EventValue::Enter))
            .unwrap_err()
            .code,
        ErrorCode::StaleRevision
    );

    s_a.feed(Event::new(
        corr(100, 2, DOC_A, 1),
        EventValue::AddItems(vec![line_a]),
    ))
    .expect("add A");
    let st_a = s_a
        .feed(Event::new(corr(100, 3, DOC_A, 2), EventValue::Enter))
        .expect("preflight returns terminal Refused step");
    assert!(s_a.is_closed());
    assert!(s_a.pending_packet().is_none());
    assert!(matches!(
        st_a.outcome,
        StepOutcome::Refused {
            error: Error {
                code: ErrorCode::MissingOrStaleIdentity,
                ..
            },
            terminal: true
        }
    ));

    // Verify st_b Cancelled acknowledgement while s_a failed preflight independently
    let pkt_b = match st_b.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        _ => panic!("expected AwaitClaim for B"),
    };
    let cancel_b = s_b
        .acknowledge(
            1,
            pkt_b.effect_id,
            AcknowledgeOutcome::Cancelled { revision: 8 },
        )
        .expect("cancel B");
    assert!(s_b.is_closed());
    assert_eq!(cancel_b.history_intent, HistoryIntent::NoNewRecord);
    assert_eq!(
        cancel_b.outcome,
        StepOutcome::Cancelled {
            message: "CrvEnd cancelled".to_string()
        }
    );
}

#[test]
fn options_serialize_raw_and_applied_ack_validation() {
    let pt = point_item(30, "PtOpt", 2, 7);
    let line = line_item(31, "LineOpt", 2, 7, [1.0, 2.0, 3.0], [4.0, 6.0, 3.0]);

    // skip_non_curves = false refuses mixed input
    let opts_strict = EndpointMarkerOptions {
        endpoint: EndpointChoice::Start,
        preserve_source_layer: false,
        skip_non_curves: false,
    };
    let (sess_strict, step_strict) = Session::begin(Input::new(
        corr(300, 1, DOC_A, 2),
        EndpointOperation::CrvStart,
        opts_strict,
        None,
        vec![pt, line.clone()],
        vec![],
    ))
    .expect("begin strict");
    assert!(sess_strict.is_closed());
    assert!(matches!(
        step_strict.outcome,
        StepOutcome::Refused {
            error: Error {
                code: ErrorCode::NonCurveRejected,
                ..
            },
            terminal: true
        }
    ));

    // preserve_source_layer = false maps marker layer to 0; serialize_packet_raw negotiates capacity
    let opts_layer0 = EndpointMarkerOptions {
        endpoint: EndpointChoice::End,
        preserve_source_layer: false,
        skip_non_curves: true,
    };
    let (mut sess, step) = Session::begin(Input::new(
        corr(301, 1, DOC_A, 2),
        EndpointOperation::CrvEnd,
        opts_layer0,
        None,
        vec![line.clone()],
        vec![],
    ))
    .expect("begin layer0");
    let pkt = match step.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        _ => panic!("expected AwaitClaim"),
    };
    assert_eq!(pkt.markers[0].source_layer_id, 0);
    assert_eq!(pkt.markers[0].point, [4.0, 6.0, 3.0]);

    let mut needed = 0usize;
    unsafe {
        assert_eq!(
            sess.serialize_packet_raw(std::ptr::null_mut(), 0, &mut needed),
            AbiStatus::Capacity
        );
        let mut buf = vec![0u8; needed];
        let mut written = 0usize;
        assert_eq!(
            sess.serialize_packet_raw(buf.as_mut_ptr(), buf.len(), &mut written),
            AbiStatus::Ok
        );
        assert_eq!(written, needed);
        let decoded = PacketV1::decode_bytes(&buf).expect("decode serialized");
        assert_eq!(decoded, pkt);
    }

    // Unclaimed Applied must be refused without settling the packet
    assert_eq!(
        sess.acknowledge(
            1,
            pkt.effect_id,
            AcknowledgeOutcome::Applied {
                new_revision: 3,
                created_object_ids: vec![obj_id(0xC1)],
                created_names: vec!["Point 1".to_string()],
            },
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidAcknowledgement
    );
    assert!(!sess.is_closed());

    // Claim before testing remaining Applied ack invariants
    sess.claim(1, pkt.effect_id, 2).expect("claim pkt");

    // Applied ack rejects unchanged revision, reused source ID, and empty name
    assert_eq!(
        sess.acknowledge(
            1,
            pkt.effect_id,
            AcknowledgeOutcome::Applied {
                new_revision: 2,
                created_object_ids: vec![obj_id(0xC1)],
                created_names: vec!["Point 1".to_string()],
            },
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidAcknowledgement
    );
    assert_eq!(
        sess.acknowledge(
            1,
            pkt.effect_id,
            AcknowledgeOutcome::Applied {
                new_revision: 3,
                created_object_ids: vec![line.object_id],
                created_names: vec!["Point 1".to_string()],
            },
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidAcknowledgement
    );
    assert_eq!(
        sess.acknowledge(
            1,
            pkt.effect_id,
            AcknowledgeOutcome::Applied {
                new_revision: 3,
                created_object_ids: vec![obj_id(0xC1)],
                created_names: vec![String::new()],
            },
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidAcknowledgement
    );
}

#[test]
fn repr_c_packet_layout_and_envelope_version_size_checks() {
    assert_eq!(size_of::<InputHeaderC>(), 16);
    assert_eq!(size_of::<EventHeaderC>(), 16);
    assert_eq!(size_of::<ClaimRequestC>(), 40);
    assert_eq!(size_of::<PacketHeaderC>(), 104);
    assert_eq!(size_of::<InputOperandRecordC>(), 48);
    assert_eq!(size_of::<MarkerRecordC>(), 72);

    let mut bad_ver = Input::new(
        corr(400, 1, DOC_A, 1),
        EndpointOperation::CrvStart,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvStart),
        None,
        vec![],
        vec![],
    );
    bad_ver.schema_version = 99;
    assert_eq!(
        Session::begin(bad_ver).unwrap_err().code,
        ErrorCode::UnsupportedVersion
    );

    let mut bad_size = Input::new(
        corr(400, 1, DOC_A, 1),
        EndpointOperation::CrvStart,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvStart),
        None,
        vec![],
        vec![],
    );
    bad_size.struct_size = 4;
    assert_eq!(
        Session::begin(bad_size).unwrap_err().code,
        ErrorCode::MalformedSize
    );

    let mut bad_frame = Input::new(
        corr(400, 1, DOC_A, 1),
        EndpointOperation::CrvStart,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvStart),
        Some(CPlaneFrame {
            origin: [0.0, 0.0, f64::INFINITY],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        }),
        vec![],
        vec![],
    );
    assert_eq!(
        Session::begin(bad_frame.clone()).unwrap_err().code,
        ErrorCode::NonFiniteValue
    );
    bad_frame.frame = None;
    bad_frame.reserved = 1;
    assert_eq!(
        Session::begin(bad_frame).unwrap_err().code,
        ErrorCode::NonZeroReserved
    );
}

#[test]
fn typed_name_with_equals_overrides_staged_picks_and_components_refused() {
    let picked_a = line_item(40, "CurveA", 6, 1, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    let rail_eq = line_item(41, "Rail=Left", 6, 4, [2.0, 3.0, 4.0], [5.0, 6.0, 7.0]);

    let (mut sess, _) = Session::begin(Input::new(
        corr(500, 1, DOC_A, 6),
        EndpointOperation::CrvEnd,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvEnd),
        None,
        vec![],
        vec![picked_a.clone(), rail_eq],
    ))
    .expect("begin");

    // Pick CurveA, then type "Rail=Left": typed set takes precedence over staged picks.
    sess.feed(Event::new(
        corr(500, 2, DOC_A, 6),
        EventValue::AddItems(vec![picked_a]),
    ))
    .expect("stage pick");
    sess.feed(Event::new(
        corr(500, 3, DOC_A, 6),
        EventValue::Text("Rail=Left".to_string()),
    ))
    .expect("stage typed name containing =");
    let step = sess
        .feed(Event::new(corr(500, 4, DOC_A, 6), EventValue::Enter))
        .expect("confirm");
    match step.outcome {
        StepOutcome::AwaitClaim { packet } => {
            assert_eq!(packet.markers.len(), 1);
            assert_eq!(packet.markers[0].source_object_id, obj_id(41));
            assert_eq!(packet.markers[0].point, [5.0, 6.0, 7.0]);
            assert_eq!(packet.markers[0].source_layer_id, 4);
        }
        other => panic!("expected AwaitClaim for Rail=Left only, got {other:?}"),
    }

    // Component selection is explicitly refused before building a whole-object packet.
    let mut comp_item = line_item(42, "EdgePick", 6, 1, [0.0; 3], [1.0, 0.0, 0.0]);
    comp_item.component = Some(ComponentRef {
        owner_id: obj_id(42),
        kind: ComponentKind::Edge,
        occurrence: 0,
        revision: 6,
    });
    let err = Session::begin(Input::new(
        corr(501, 1, DOC_A, 6),
        EndpointOperation::CrvStart,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvStart),
        None,
        vec![comp_item],
        vec![],
    ))
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::UnsupportedInput);
}

#[test]
fn mesh_display_proxy_skipped_and_packet_cross_field_validation() {
    let mesh_proxy = CurveSelectionItem {
        object_id: obj_id(50),
        revision: 9,
        display_name: "Mesh1".to_string(),
        layer_id: 2,
        kind: GeometryKind::Mesh,
        capability: EndpointCapability::DisplayProxyOnly,
        missing: false,
        component: None,
    };
    let line = line_item(51, "Curve1", 9, 7, [1.0, 2.0, 3.0], [4.0, 6.0, 3.0]);
    let (_sess, step) = Session::begin(Input::new(
        corr(600, 1, DOC_A, 9),
        EndpointOperation::CrvStart,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvStart),
        None,
        vec![mesh_proxy, line],
        vec![],
    ))
    .expect("begin mixed mesh+curve");
    let pkt = match step.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    assert_eq!(pkt.markers.len(), 1);
    assert_eq!(pkt.skipped_non_curves, 1);

    // Cross-field packet validation rejects orphan marker, stale marker rev, wrong layer, bad skipped count, and combined record limit
    let mut orphan_pkt = pkt.clone();
    orphan_pkt.markers[0].source_object_id = obj_id(99);
    assert_eq!(
        orphan_pkt.validate().unwrap_err().code,
        ErrorCode::InvalidIdentity
    );

    let mut stale_marker_pkt = pkt.clone();
    stale_marker_pkt.markers[0].source_revision = 8;
    assert_eq!(
        stale_marker_pkt.validate().unwrap_err().code,
        ErrorCode::StaleRevision
    );

    let mut wrong_layer_pkt = pkt.clone();
    wrong_layer_pkt.markers[0].source_layer_id = 99;
    assert_eq!(
        wrong_layer_pkt.validate().unwrap_err().code,
        ErrorCode::InvalidIdentity
    );

    let mut bad_skip_pkt = pkt.clone();
    bad_skip_pkt.skipped_non_curves = 2;
    assert_eq!(
        bad_skip_pkt.validate().unwrap_err().code,
        ErrorCode::InvalidIdentity
    );

    // Combined MAX_RECORDS limit: 32,768 operands + 32,768 markers = 65,536 OK; 32,769 + 32,769 = LimitExceeded
    let items_ok: Vec<CurveSelectionItem> = (0..32_768u32)
        .map(|i| {
            let mut id = [0u8; 16];
            id[..4].copy_from_slice(&(i + 1).to_le_bytes());
            CurveSelectionItem {
                object_id: id,
                revision: 1,
                display_name: format!("C{i}"),
                layer_id: 1,
                kind: GeometryKind::Curve,
                capability: EndpointCapability::ExactCurveEndpoints {
                    start: [1.0, 2.0, 3.0],
                    end: [4.0, 6.0, 3.0],
                    is_closed: false,
                    is_rational: false,
                },
                missing: false,
                component: None,
            }
        })
        .collect();
    let (_s_ok, st_ok) = Session::begin(Input::new(
        corr(601, 1, DOC_A, 1),
        EndpointOperation::CrvEnd,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvEnd),
        None,
        items_ok.clone(),
        vec![],
    ))
    .expect("32768 curves must succeed");
    assert!(matches!(st_ok.outcome, StepOutcome::AwaitClaim { .. }));

    let mut items_over = items_ok;
    items_over.push(line_item(0xFE, "Extra", 1, 1, [0.0; 3], [1.0; 3]));
    let (s_over, st_over) = Session::begin(Input::new(
        corr(602, 1, DOC_A, 1),
        EndpointOperation::CrvEnd,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvEnd),
        None,
        items_over,
        vec![],
    ))
    .expect("32769 curves returns terminal refusal");
    assert!(s_over.is_closed());
    assert!(matches!(
        st_over.outcome,
        StepOutcome::Refused {
            error: Error {
                code: ErrorCode::LimitExceeded,
                ..
            },
            terminal: true
        }
    ));
}

#[test]
fn consumer_batch_rollback_and_intervening_edit_atomicity() {
    let l1 = line_item(60, "L1", 10, 1, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    let l2 = line_item(61, "L2", 10, 2, [0.0, 1.0, 0.0], [0.0, 2.0, 0.0]);
    let mut doc = MockDocument::new(10);
    doc.insert_curve(&l1);
    doc.insert_curve(&l2);

    let (mut sess, step) = Session::begin(Input::new(
        corr(700, 1, DOC_A, 10),
        EndpointOperation::CrvEnd,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvEnd),
        None,
        vec![l1.clone(), l2.clone()],
        vec![],
    ))
    .expect("begin 2-curve batch");
    let pkt = match step.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        _ => panic!("expected AwaitClaim"),
    };
    let (claimed, _) =
        claim_via_wire_with_capacity_retry(&mut sess, ClaimRequestC::new(1, pkt.effect_id, 10));

    // Failure on 2nd marker inside MockDocument::apply_packet_checked rolls back 1st marker and settles session cleanly.
    let err_ack = doc
        .apply_packet_checked(&claimed, Some(1))
        .expect_err("injected failure on 2nd marker must roll back");
    assert_eq!(doc.objects.len(), 2);
    assert_eq!(doc.revision, 10);
    assert!(doc.undo_stack.is_empty());
    let failed_step = sess
        .acknowledge(1, pkt.effect_id, err_ack)
        .expect("Failed settles claimed batch");
    assert!(sess.is_closed());
    assert_eq!(failed_step.history_intent, HistoryIntent::NoNewRecord);

    // Intervening source edit after claim: consumer refuses stale write without creating markers or reverting edit.
    let (mut sess2, step2) = Session::begin(Input::new(
        corr(701, 1, DOC_A, 10),
        EndpointOperation::CrvEnd,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvEnd),
        None,
        vec![l1.clone(), l2.clone()],
        vec![],
    ))
    .expect("begin 2nd batch");
    let pkt2 = match step2.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        _ => panic!("expected AwaitClaim"),
    };
    let (claimed2, _) =
        claim_via_wire_with_capacity_retry(&mut sess2, ClaimRequestC::new(1, pkt2.effect_id, 10));

    // External edit moves L1 and advances document revision to 11.
    doc.revision = 11;
    doc.objects.get_mut(&obj_id(60)).unwrap().curve_ends =
        Some(([9.0, 9.0, 9.0], [10.0, 9.0, 9.0]));
    let stale_err = doc
        .apply_packet_checked(&claimed2, None)
        .expect_err("intervening revision bump must be rejected");
    assert_eq!(doc.objects.len(), 2);
    assert_eq!(doc.revision, 11);
    assert_eq!(
        doc.objects[&obj_id(60)].curve_ends,
        Some(([9.0, 9.0, 9.0], [10.0, 9.0, 9.0]))
    );
    assert!(doc.undo_stack.is_empty());
    let settle_stale = sess2
        .acknowledge(1, pkt2.effect_id, stale_err)
        .expect("stale failure settles session cleanly");
    assert!(sess2.is_closed());
    assert_eq!(settle_stale.history_intent, HistoryIntent::NoNewRecord);
}

#[test]
fn unicode_case_insensitive_lookup_conflicting_ids_and_overlap_guard() {
    let epure = line_item(70, "Épure", 4, 3, [1.0, 1.0, 1.0], [4.0, 5.0, 6.0]);
    let (mut sess, _) = Session::begin(Input::new(
        corr(710, 1, DOC_A, 4),
        EndpointOperation::CrvEnd,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvEnd),
        None,
        vec![],
        vec![epure.clone()],
    ))
    .expect("begin unicode");
    sess.feed(Event::new(
        corr(710, 2, DOC_A, 4),
        EventValue::Text("épure".to_string()),
    ))
    .expect("stage lowercase unicode");
    let step = sess
        .feed(Event::new(corr(710, 3, DOC_A, 4), EventValue::Enter))
        .expect("confirm unicode");
    let pkt = match step.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim for Épure, got {other:?}"),
    };
    assert_eq!(pkt.markers[0].point, [4.0, 5.0, 6.0]);

    // Conflicting facts for same object_id are rejected
    let pt_same_id = point_item(70, "Épure", 4, 7);
    let (s_conflict, st_conflict) = Session::begin(Input::new(
        corr(711, 1, DOC_A, 4),
        EndpointOperation::CrvStart,
        EndpointMarkerOptions::for_operation(EndpointOperation::CrvStart),
        None,
        vec![epure, pt_same_id],
        vec![],
    ))
    .expect("begin conflict");
    assert!(s_conflict.is_closed());
    assert!(matches!(
        st_conflict.outcome,
        StepOutcome::Refused {
            error: Error {
                code: ErrorCode::InvalidIdentity,
                ..
            },
            terminal: true
        }
    ));

    // Overlapping out_written and out_buf rejected as Malformed; MaybeUninit<usize> succeeds
    let mut buf = vec![0usize; 64];
    let byte_cap = buf.len() * size_of::<usize>();
    let req = ClaimRequestC::new(3, pkt.effect_id, 4);
    unsafe {
        let out_ptr = buf.as_mut_ptr().cast::<u8>();
        let written_ptr = buf.as_mut_ptr();
        assert_eq!(
            sess.serialize_packet_raw(out_ptr, byte_cap, written_ptr),
            AbiStatus::Malformed
        );
        assert_eq!(
            sess.claim_packet_raw(&req, out_ptr, byte_cap, written_ptr),
            AbiStatus::Malformed
        );
        assert!(!sess.is_claimed());

        let mut uninit_written = std::mem::MaybeUninit::<usize>::uninit();
        let mut exact = vec![0u8; 512];
        assert_eq!(
            sess.claim_packet_raw(
                &req,
                exact.as_mut_ptr(),
                exact.len(),
                uninit_written.as_mut_ptr(),
            ),
            AbiStatus::Ok
        );
        assert!(uninit_written.assume_init() > 0);
        assert!(sess.is_claimed());
    }
}
