//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration, ABI, wire-packet, consumer-contract, and independent acceptance
//! tests for `narwhal_command_core::insert_knot_command_v1` (#697).

use narwhal_command_core::insert_knot_command_v1::{
    preflight_packet_against_items, AbiStatus, AcknowledgeOutcome, CPlaneFrame, ClaimRequestC,
    ComponentKind, ComponentRef, ControllerAction, Correlation, CurveCapability,
    CurveSelectionItem, DocumentId, ErrorCode, Event, EventValue, GeometryKind, HistoryIntent,
    HomogeneousControlPoint, Input, InsertKnotActionKind, InsertKnotOperation, InsertKnotOptions,
    InsertKnotTriggerMode, ObjectId, PacketHeaderC, PacketV1, PlanV1, Point3, Session, Step,
    StepOutcome, StepV1, ACTION_INSERT_KNOTS_V1, ACTION_PLACE_MIDPOINT_MARKERS_V1,
    FAMILY_INSERT_KNOT_COMMAND_V1, MAX_TEXT_BYTES, OP_INSERT_KNOT_V1, PROMPT_PICK_LOCATION,
    PROMPT_SELECT_CURVE, SCHEMA_VERSION,
};
use narwhal_command_core::protocol::StepKind;
use narwhal_pure_core::nearest::Nurbs;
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
    p0: Point3,
    p1: Point3,
    domain: (f64, f64),
) -> CurveSelectionItem {
    CurveSelectionItem {
        object_id: obj_id(seed),
        revision: rev,
        display_name: name.to_string(),
        layer_id,
        kind: GeometryKind::Curve,
        capability: CurveCapability::ExactNurbsCurve {
            degree: 1,
            is_rational: false,
            is_closed: false,
            has_analytic_master: false,
            knots: vec![domain.0, domain.1],
            control_points: vec![
                HomogeneousControlPoint::unweighted(p0),
                HomogeneousControlPoint::unweighted(p1),
            ],
        },
        missing: false,
        component: None,
    }
}

fn knotted_quadratic_item(seed: u8, name: &str, rev: u64, layer_id: u32) -> CurveSelectionItem {
    // Degree 2, knots [0, 0, 1, 3, 3], CVs (0,0), (1,2), (3,2), (4,0).
    CurveSelectionItem {
        object_id: obj_id(seed),
        revision: rev,
        display_name: name.to_string(),
        layer_id,
        kind: GeometryKind::Curve,
        capability: CurveCapability::ExactNurbsCurve {
            degree: 2,
            is_rational: false,
            is_closed: false,
            has_analytic_master: false,
            knots: vec![0.0, 0.0, 1.0, 3.0, 3.0],
            control_points: vec![
                HomogeneousControlPoint::unweighted([0.0, 0.0, 0.0]),
                HomogeneousControlPoint::unweighted([1.0, 2.0, 0.0]),
                HomogeneousControlPoint::unweighted([3.0, 2.0, 0.0]),
                HomogeneousControlPoint::unweighted([4.0, 0.0, 0.0]),
            ],
        },
        missing: false,
        component: None,
    }
}

fn rational_circle_item(
    seed: u8,
    name: &str,
    rev: u64,
    layer_id: u32,
    radius: f64,
) -> CurveSelectionItem {
    // Standard 9-CV degree-2 rational NURBS circle on XY plane, domain [0, 4].
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let r = radius;
    let cvs = vec![
        HomogeneousControlPoint::weighted([r, 0.0, 0.0], 1.0),
        HomogeneousControlPoint::weighted([r, r, 0.0], w),
        HomogeneousControlPoint::weighted([0.0, r, 0.0], 1.0),
        HomogeneousControlPoint::weighted([-r, r, 0.0], w),
        HomogeneousControlPoint::weighted([-r, 0.0, 0.0], 1.0),
        HomogeneousControlPoint::weighted([-r, -r, 0.0], w),
        HomogeneousControlPoint::weighted([0.0, -r, 0.0], 1.0),
        HomogeneousControlPoint::weighted([r, -r, 0.0], w),
        HomogeneousControlPoint::weighted([r, 0.0, 0.0], 1.0),
    ];
    let knots = vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
    CurveSelectionItem {
        object_id: obj_id(seed),
        revision: rev,
        display_name: name.to_string(),
        layer_id,
        kind: GeometryKind::Curve,
        capability: CurveCapability::ExactNurbsCurve {
            degree: 2,
            is_rational: true,
            is_closed: true,
            has_analytic_master: false,
            knots,
            control_points: cvs,
        },
        missing: false,
        component: None,
    }
}

/// Test-only exact Narwhal NURBS Boehm knot insertion (multiplicity 1) for consumer validation.
/// Operates directly on homogeneous `(x*w, y*w, z*w, w)` control points and stripped-end
/// knot vector (`cv_count + degree - 1` knots, no superfluous end knots).
fn insert_knot_boehm(cap: &CurveCapability, t: f64) -> CurveCapability {
    let CurveCapability::ExactNurbsCurve {
        degree,
        is_rational,
        is_closed,
        has_analytic_master,
        knots,
        control_points,
    } = cap
    else {
        panic!("expected ExactNurbsCurve");
    };
    let p = *degree as usize;
    let n = control_points.len();
    // Convert stripped-end NURBS knots (len = n + p - 1) to standard clamped vector (len = n + p + 1)
    // by repeating the first and last knot once.
    let mut full_knots = Vec::with_capacity(knots.len() + 2);
    full_knots.push(knots[0]);
    full_knots.extend_from_slice(knots);
    full_knots.push(*knots.last().unwrap());

    // Find knot span index `k` such that full_knots[k] <= t < full_knots[k + 1],
    // clamping at the upper domain end.
    let mut k = p;
    for i in p..n {
        if t >= full_knots[i] && t < full_knots[i + 1] {
            k = i;
            break;
        }
        if i + 1 == n && (t - full_knots[n]).abs() <= 1e-12 {
            k = n - 1;
        }
    }

    let mut new_cvs = Vec::with_capacity(n + 1);
    for i in 0..=n {
        if i <= k - p {
            new_cvs.push(control_points[i]);
        } else if i > k {
            new_cvs.push(control_points[i - 1]);
        } else {
            let denom = full_knots[i + p] - full_knots[i];
            let alpha = if denom.abs() > 0.0 {
                (t - full_knots[i]) / denom
            } else {
                0.0
            };
            let prev = control_points[i - 1];
            let curr = control_points[i];
            new_cvs.push(HomogeneousControlPoint {
                xw: (1.0 - alpha) * prev.xw + alpha * curr.xw,
                yw: (1.0 - alpha) * prev.yw + alpha * curr.yw,
                zw: (1.0 - alpha) * prev.zw + alpha * curr.zw,
                w: (1.0 - alpha) * prev.w + alpha * curr.w,
            });
        }
    }

    let mut new_full_knots = Vec::with_capacity(full_knots.len() + 1);
    new_full_knots.extend_from_slice(&full_knots[..=k]);
    new_full_knots.push(t);
    new_full_knots.extend_from_slice(&full_knots[k + 1..]);

    // Strip the single superfluous knot on each end back to stripped-end NURBS form.
    let new_on_knots = new_full_knots[1..new_full_knots.len() - 1].to_vec();
    CurveCapability::ExactNurbsCurve {
        degree: *degree,
        is_rational: *is_rational,
        is_closed: *is_closed,
        has_analytic_master: *has_analytic_master,
        knots: new_on_knots,
        control_points: new_cvs,
    }
}

fn eval_capability_point(cap: &CurveCapability, t: f64) -> Point3 {
    let CurveCapability::ExactNurbsCurve {
        degree,
        is_rational,
        knots,
        control_points,
        ..
    } = cap
    else {
        panic!("expected ExactNurbsCurve");
    };
    let mut flat = Vec::with_capacity(control_points.len() * 4);
    for cp in control_points {
        flat.extend_from_slice(&[cp.xw, cp.yw, cp.zw, cp.w]);
    }
    let nurbs = Nurbs::new(*degree as usize + 1, knots, &flat, *is_rational).expect("valid nurbs");
    nurbs.point(t)
}

fn dist3(a: Point3, b: Point3) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

#[derive(Clone, Debug, PartialEq)]
struct DocObject {
    item: CurveSelectionItem,
    point_loc: Option<Point3>,
}

struct MockSdkDocument {
    document_id: DocumentId,
    revision: u64,
    objects: BTreeMap<ObjectId, DocObject>,
    undo_stack: Vec<(u64, BTreeMap<ObjectId, DocObject>, String)>,
    redo_stack: Vec<(u64, BTreeMap<ObjectId, DocObject>, String)>,
    next_id_counter: u64,
}

impl MockSdkDocument {
    fn new(revision: u64) -> Self {
        Self {
            document_id: DOC_A,
            revision,
            objects: BTreeMap::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            next_id_counter: 1,
        }
    }

    fn alloc_unused_id(&mut self) -> ObjectId {
        loop {
            let mut id = [0u8; 16];
            id[0] = 0xB0;
            id[8..16].copy_from_slice(&self.next_id_counter.to_le_bytes());
            self.next_id_counter = self.next_id_counter.checked_add(1).expect("id counter");
            if id != [0u8; 16] && !self.objects.contains_key(&id) {
                return id;
            }
        }
    }

    fn insert_item(&mut self, item: CurveSelectionItem) {
        self.objects.insert(
            item.object_id,
            DocObject {
                item,
                point_loc: None,
            },
        );
    }

    fn items_map(&self) -> BTreeMap<ObjectId, CurveSelectionItem> {
        self.objects
            .iter()
            .map(|(&id, obj)| (id, obj.item.clone()))
            .collect()
    }

    fn apply_packet_checked(
        &mut self,
        packet: &PacketV1,
        fail_at_step: Option<usize>,
    ) -> Result<AcknowledgeOutcome, AcknowledgeOutcome> {
        let items = self.items_map();
        if let Err(err) =
            preflight_packet_against_items(packet, self.document_id, self.revision, &items)
        {
            return Err(AcknowledgeOutcome::Failed {
                revision: self.revision,
                reason: err.diagnostic,
            });
        }

        let snapshot = self.objects.clone();
        let prev_rev = self.revision;
        let prev_counter = self.next_id_counter;

        match packet.action_kind {
            InsertKnotActionKind::InsertKnots => {
                let mut cur_cap = self
                    .objects
                    .get(&packet.curve.object_id)
                    .expect("preflighted curve exists")
                    .item
                    .capability
                    .clone();
                for (idx, &t) in packet.insertion_parameters.iter().enumerate() {
                    if fail_at_step == Some(idx) {
                        self.objects = snapshot;
                        self.revision = prev_rev;
                        self.next_id_counter = prev_counter;
                        return Err(AcknowledgeOutcome::Failed {
                            revision: prev_rev,
                            reason: format!("injected knot-insertion failure at step {idx}"),
                        });
                    }
                    cur_cap = insert_knot_boehm(&cur_cap, t);
                }
                self.revision += 1;
                let entry = self
                    .objects
                    .get_mut(&packet.curve.object_id)
                    .expect("curve exists");
                entry.item.revision = self.revision;
                entry.item.capability = cur_cap.clone();
                self.undo_stack
                    .push((prev_rev, snapshot, "InsertKnot".to_string()));
                self.redo_stack.clear();
                Ok(AcknowledgeOutcome::KnotsApplied {
                    new_revision: self.revision,
                    modified_object_id: packet.curve.object_id,
                    updated_curve: cur_cap,
                })
            }
            InsertKnotActionKind::PlaceMidpointMarkers => {
                let mut created_ids = Vec::with_capacity(packet.midpoint_markers.len());
                let mut created_names = Vec::with_capacity(packet.midpoint_markers.len());
                for (idx, m) in packet.midpoint_markers.iter().enumerate() {
                    if fail_at_step == Some(idx) {
                        self.objects = snapshot;
                        self.revision = prev_rev;
                        self.next_id_counter = prev_counter;
                        return Err(AcknowledgeOutcome::Failed {
                            revision: prev_rev,
                            reason: format!("injected marker failure at index {idx}"),
                        });
                    }
                    let new_id = self.alloc_unused_id();
                    let label = format!("Point{:02}", idx + 1);
                    let pt_item = CurveSelectionItem {
                        object_id: new_id,
                        revision: self.revision + 1,
                        display_name: label.clone(),
                        layer_id: m.layer_id,
                        kind: GeometryKind::Point,
                        capability: CurveCapability::NotACurve,
                        missing: false,
                        component: None,
                    };
                    self.objects.insert(
                        new_id,
                        DocObject {
                            item: pt_item,
                            point_loc: Some(m.point),
                        },
                    );
                    created_ids.push(new_id);
                    created_names.push(label);
                }
                self.revision += 1;
                self.undo_stack
                    .push((prev_rev, snapshot, "InsertKnot".to_string()));
                self.redo_stack.clear();
                Ok(AcknowledgeOutcome::MarkersApplied {
                    new_revision: self.revision,
                    created_object_ids: created_ids,
                    created_names,
                })
            }
        }
    }

    fn apply_packet(&mut self, packet: &PacketV1) -> AcknowledgeOutcome {
        self.apply_packet_checked(packet, None)
            .expect("unchecked apply_packet failed")
    }

    fn undo(&mut self) -> bool {
        if let Some((prev_rev, snapshot, label)) = self.undo_stack.pop() {
            let cur = (self.revision, self.objects.clone(), label);
            self.redo_stack.push(cur);
            self.revision = prev_rev;
            self.objects = snapshot;
            true
        } else {
            false
        }
    }

    fn redo(&mut self) -> bool {
        if let Some((next_rev, snapshot, label)) = self.redo_stack.pop() {
            let cur = (self.revision, self.objects.clone(), label);
            self.undo_stack.push(cur);
            self.revision = next_rev;
            self.objects = snapshot;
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
    let mut tiny = [0xAAu8; 8];
    let status_short =
        unsafe { session.claim_packet_raw(&req, tiny.as_mut_ptr(), tiny.len(), &mut written) };
    assert_eq!(status_short, AbiStatus::Capacity);
    assert!(written >= size_of::<PacketHeaderC>());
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

#[test]
fn protocol_descriptor_matches_insertknot() {
    let desc = InsertKnotOperation::InsertKnot.descriptor();
    assert!(desc.validate().is_ok());
    assert_eq!(desc.name, "InsertKnot");
    assert_eq!(
        desc.steps,
        vec![
            (PROMPT_SELECT_CURVE.to_string(), StepKind::Objects),
            (PROMPT_PICK_LOCATION.to_string(), StepKind::Point),
        ]
    );
    assert_eq!(desc.preselect_names, 1);
    assert!(!desc.cancel_on_empty_set);
    assert!(!desc.silent_empty_cancel);
    assert!(!desc.variable_points);
    assert_eq!(desc.options.len(), 3);
    assert_eq!(desc.options[0].name, "Automatic");
    assert_eq!(desc.options[1].name, "Midpoints");
    assert_eq!(desc.options[2].name, "Symmetrical");
}

#[test]
fn line_domain_0_4_symmetrical_center_automatic_midpoints_and_enter_witnesses() {
    // 1) Construct degree-1 line (0,0,0) to (4,0,0) with explicit domain [0,4].
    let line = line_item(1, "L", 1, 5, [0.0, 0.0, 0.0], [4.0, 0.0, 0.0], (0.0, 4.0));
    let mut doc = MockSdkDocument::new(1);
    doc.insert_item(line.clone());

    let (mut sess, step0) = Session::begin(Input::new(
        corr(10, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![line.clone()],
        vec![],
    ))
    .expect("begin InsertKnot");
    step0.validate().expect("step0 valid");
    assert_eq!(sess.step_index(), 1);
    assert!(sess
        .prompt()
        .starts_with("Point on curve to add knot. Press Enter when done"));

    // Toggle Symmetrical=Yes and pick (1,0,0) -> must emit [1.0, 3.0], CVs 2 -> 4,
    // and preserve points at parameters 0, 1, 2, 3, 4 on the X axis.
    let s_opt = sess
        .feed(Event::new(
            corr(10, 2, DOC_A, 1),
            EventValue::Text("Symmetrical=Yes".into()),
        ))
        .expect("Symmetrical=Yes");
    s_opt.validate().expect("sym option step valid");
    assert!(sess.options().symmetrical);

    let pick1 = sess
        .feed(Event::new(
            corr(10, 3, DOC_A, 1),
            EventValue::Point([1.0, 0.0, 0.0]),
        ))
        .expect("pick (1,0,0)");
    pick1.validate().expect("pick1 step valid");
    let pkt1 = match pick1.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    assert_eq!(pkt1.action_kind, InsertKnotActionKind::InsertKnots);
    assert_eq!(pkt1.trigger_mode, InsertKnotTriggerMode::Pick);
    assert_eq!(pkt1.curve.object_id, obj_id(1));
    assert_eq!(pkt1.curve.domain_min, 0.0);
    assert_eq!(pkt1.curve.domain_max, 4.0);
    assert_eq!(pkt1.closest_parameter, Some(1.0));
    assert_eq!(pkt1.insertion_parameters, vec![1.0, 3.0]);

    let (decoded1, _) =
        claim_via_wire_with_capacity_retry(&mut sess, ClaimRequestC::new(3, pkt1.effect_id, 1));
    assert_eq!(decoded1, pkt1);

    let ack1 = doc.apply_packet(&decoded1);
    let after1 = sess
        .acknowledge(3, pkt1.effect_id, ack1)
        .expect("acknowledge pick1");
    after1.validate().expect("after1 valid");
    assert_eq!(
        after1.history_intent,
        HistoryIntent::ExistingSingleRecordOnApply
    );
    assert!(!sess.is_closed());
    assert_eq!(doc.undo_stack.len(), 1);

    let updated_cap1 = &doc.objects[&obj_id(1)].item.capability;
    if let CurveCapability::ExactNurbsCurve {
        control_points,
        knots,
        ..
    } = updated_cap1
    {
        assert_eq!(control_points.len(), 4);
        assert_eq!(knots, &vec![0.0, 1.0, 3.0, 4.0]);
    } else {
        panic!("expected ExactNurbsCurve");
    }
    for param in [0.0, 1.0, 2.0, 3.0, 4.0] {
        let pt = eval_capability_point(updated_cap1, param);
        assert!(
            dist3(pt, [param, 0.0, 0.0]) < 1e-12,
            "parameter {param} drifted to {pt:?}"
        );
    }

    // 2) At parameter 2 with Symmetrical=Yes -> emit ONLY [2.0], never duplicate symmetry.
    let pick2 = sess
        .feed(Event::new(
            corr(10, 4, DOC_A, doc.revision),
            EventValue::Point([2.0, 0.0, 0.0]),
        ))
        .expect("pick center (2,0,0)");
    let pkt2 = match pick2.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    assert_eq!(pkt2.closest_parameter, Some(2.0));
    assert_eq!(pkt2.insertion_parameters, vec![2.0]);
    let (decoded2, _) = claim_via_wire_with_capacity_retry(
        &mut sess,
        ClaimRequestC::new(4, pkt2.effect_id, doc.revision),
    );
    let ack2 = doc.apply_packet(&decoded2);
    let after2 = sess
        .acknowledge(4, pkt2.effect_id, ack2)
        .expect("acknowledge center pick");
    assert_eq!(
        after2.history_intent,
        HistoryIntent::ExistingSingleRecordOnApply
    );
    assert_eq!(doc.undo_stack.len(), 2);

    // 3) Enter ends the pick loop without adding a history record.
    let exit = sess
        .feed(Event::new(
            corr(10, 5, DOC_A, doc.revision),
            EventValue::Enter,
        ))
        .expect("Enter exits loop");
    exit.validate().expect("exit step valid");
    assert!(sess.is_closed());
    assert_eq!(exit.history_intent, HistoryIntent::NoNewRecord);
    assert_eq!(doc.undo_stack.len(), 2);
    match exit.outcome {
        StepOutcome::Done { plan } => {
            plan.validate().expect("exit plan valid");
            assert_eq!(plan.history_intent, HistoryIntent::NoNewRecord);
            assert_eq!(plan.actions_applied_in_session, 2);
        }
        other => panic!("expected Done on Enter, got {other:?}"),
    }

    // Undo / Redo checks on document history.
    assert!(doc.undo());
    assert_eq!(doc.revision, 2);
    if let CurveCapability::ExactNurbsCurve { control_points, .. } =
        &doc.objects[&obj_id(1)].item.capability
    {
        assert_eq!(control_points.len(), 4);
    }
    assert!(doc.undo());
    assert_eq!(doc.revision, 1);
    if let CurveCapability::ExactNurbsCurve { control_points, .. } =
        &doc.objects[&obj_id(1)].item.capability
    {
        assert_eq!(control_points.len(), 2);
    }
    assert!(doc.redo());
    assert_eq!(doc.revision, 2);

    // 4) Automatic over distinct knots [0, 2, 4] emits [1, 3].
    let line_024 = CurveSelectionItem {
        object_id: obj_id(2),
        revision: 10,
        display_name: "L024".to_string(),
        layer_id: 3,
        kind: GeometryKind::Curve,
        capability: CurveCapability::ExactNurbsCurve {
            degree: 1,
            is_rational: false,
            is_closed: false,
            has_analytic_master: false,
            knots: vec![0.0, 2.0, 4.0],
            control_points: vec![
                HomogeneousControlPoint::unweighted([0.0, 0.0, 0.0]),
                HomogeneousControlPoint::unweighted([2.0, 0.0, 0.0]),
                HomogeneousControlPoint::unweighted([4.0, 0.0, 0.0]),
            ],
        },
        missing: false,
        component: None,
    };
    let mut doc_auto = MockSdkDocument::new(10);
    doc_auto.insert_item(line_024.clone());
    let (mut auto_sess, _) = Session::begin(Input::new(
        corr(11, 1, DOC_A, 10),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![line_024.clone()],
        vec![],
    ))
    .expect("begin auto");
    let auto_step = auto_sess
        .feed(Event::new(
            corr(11, 2, DOC_A, 10),
            EventValue::Text("Automatic".into()),
        ))
        .expect("Automatic");
    let auto_pkt = match auto_step.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim for Automatic, got {other:?}"),
    };
    assert_eq!(auto_pkt.action_kind, InsertKnotActionKind::InsertKnots);
    assert_eq!(auto_pkt.trigger_mode, InsertKnotTriggerMode::Automatic);
    assert_eq!(auto_pkt.curve.distinct_knots, vec![0.0, 2.0, 4.0]);
    assert_eq!(auto_pkt.insertion_parameters, vec![1.0, 3.0]);
    let (decoded_auto, _) = claim_via_wire_with_capacity_retry(
        &mut auto_sess,
        ClaimRequestC::new(2, auto_pkt.effect_id, 10),
    );
    let ack_auto = doc_auto.apply_packet(&decoded_auto);
    let _ = auto_sess
        .acknowledge(2, auto_pkt.effect_id, ack_auto)
        .expect("ack auto");
    for param in [0.0, 1.0, 2.0, 3.0, 4.0] {
        let pt = eval_capability_point(&doc_auto.objects[&obj_id(2)].item.capability, param);
        assert!(dist3(pt, [param, 0.0, 0.0]) < 1e-12);
    }

    // Bare Enter ends without adding a history record.
    let auto_exit = auto_sess
        .feed(Event::new(
            corr(11, 3, DOC_A, doc_auto.revision),
            EventValue::Enter,
        ))
        .expect("Enter exits auto loop");
    assert_eq!(auto_exit.history_intent, HistoryIntent::NoNewRecord);
    assert_eq!(doc_auto.undo_stack.len(), 1);

    // 5) Midpoints over distinct knots [0, 2, 4] emits point locations (1,0,0), (3,0,0),
    //    not knot edits, then ends (terminal OURS behavior).
    let mut doc_mid = MockSdkDocument::new(10);
    doc_mid.insert_item(line_024.clone());
    let (mut mid_sess, _) = Session::begin(Input::new(
        corr(12, 1, DOC_A, 10),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![line_024.clone()],
        vec![],
    ))
    .expect("begin mid");
    let mid_step = mid_sess
        .feed(Event::new(
            corr(12, 2, DOC_A, 10),
            EventValue::Text("Midpoints=Yes".into()),
        ))
        .expect("Midpoints=Yes");
    let mid_pkt = match mid_step.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim for Midpoints, got {other:?}"),
    };
    assert_eq!(
        mid_pkt.action_kind,
        InsertKnotActionKind::PlaceMidpointMarkers
    );
    assert_eq!(mid_pkt.trigger_mode, InsertKnotTriggerMode::Midpoints);
    assert!(mid_pkt.insertion_parameters.is_empty());
    assert_eq!(mid_pkt.midpoint_markers.len(), 2);
    assert_eq!(mid_pkt.midpoint_markers[0].parameter, 1.0);
    assert_eq!(mid_pkt.midpoint_markers[0].point, [1.0, 0.0, 0.0]);
    assert_eq!(mid_pkt.midpoint_markers[0].layer_id, 3);
    assert_eq!(mid_pkt.midpoint_markers[1].parameter, 3.0);
    assert_eq!(mid_pkt.midpoint_markers[1].point, [3.0, 0.0, 0.0]);
    assert_eq!(mid_pkt.midpoint_markers[1].layer_id, 3);

    let (decoded_mid, _) = claim_via_wire_with_capacity_retry(
        &mut mid_sess,
        ClaimRequestC::new(2, mid_pkt.effect_id, 10),
    );
    let ack_mid = doc_mid.apply_packet(&decoded_mid);
    let mid_done = mid_sess
        .acknowledge(2, mid_pkt.effect_id, ack_mid)
        .expect("ack midpoints");
    mid_done.validate().expect("mid_done valid");
    assert!(mid_sess.is_closed());
    assert_eq!(
        mid_done.history_intent,
        HistoryIntent::ExistingSingleRecordOnApply
    );
    // Curve unchanged, 2 point objects added (total 3 objects in document).
    assert_eq!(doc_mid.objects.len(), 3);
    assert_eq!(
        doc_mid.objects[&obj_id(2)].item.capability,
        line_024.capability
    );
}

#[test]
fn bare_enter_creates_zero_document_history_and_cancels_cleanly() {
    let line = line_item(1, "L", 4, 0, [0.0, 0.0, 0.0], [4.0, 0.0, 0.0], (0.0, 4.0));
    let (mut sess, _) = Session::begin(Input::new(
        corr(20, 1, DOC_A, 4),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![line],
        vec![],
    ))
    .expect("begin");
    let step = sess
        .feed(Event::new(corr(20, 2, DOC_A, 4), EventValue::Enter))
        .expect("bare Enter");
    step.validate().expect("valid step");
    assert!(sess.is_closed());
    assert_eq!(step.history_intent, HistoryIntent::NoNewRecord);
    match step.outcome {
        StepOutcome::Done { plan } => {
            assert_eq!(plan.actions_applied_in_session, 0);
            assert_eq!(plan.history_intent, HistoryIntent::NoNewRecord);
            assert_eq!(plan.message, "InsertKnot cancelled");
        }
        other => panic!("expected Done on bare Enter, got {other:?}"),
    }
}

#[test]
fn repeated_pick_loop_off_curve_projection_and_rational_circle_preservation() {
    // Line [0,4]: pick (2,0,0) -> (3,1,0) off-curve -> Automatic -> Enter
    let line = line_item(
        3,
        "Line",
        1,
        1,
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        (0.0, 4.0),
    );
    let mut doc = MockSdkDocument::new(1);
    doc.insert_item(line.clone());

    let (mut sess, _) = Session::begin(Input::new(
        corr(30, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![line],
        vec![],
    ))
    .expect("begin");

    // Pick 1: (2,0,0)
    let st1 = sess
        .feed(Event::new(
            corr(30, 2, DOC_A, 1),
            EventValue::Text("2,0,0".into()),
        ))
        .expect("pick 2,0,0");
    let pkt1 = match st1.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    assert_eq!(pkt1.insertion_parameters, vec![2.0]);
    let (dec1, _) =
        claim_via_wire_with_capacity_retry(&mut sess, ClaimRequestC::new(2, pkt1.effect_id, 1));
    let ack1 = doc.apply_packet(&dec1);
    sess.acknowledge(2, pkt1.effect_id, ack1).expect("ack 1");

    // Pick 2: off-curve (3,1,0) -> closest parameter is t = 3.0
    let st2 = sess
        .feed(Event::new(
            corr(30, 3, DOC_A, doc.revision),
            EventValue::Point([3.0, 1.0, 0.0]),
        ))
        .expect("pick 3,1,0");
    let pkt2 = match st2.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    assert_eq!(pkt2.closest_parameter, Some(3.0));
    assert_eq!(pkt2.insertion_parameters, vec![3.0]);
    let (dec2, _) = claim_via_wire_with_capacity_retry(
        &mut sess,
        ClaimRequestC::new(3, pkt2.effect_id, doc.revision),
    );
    let ack2 = doc.apply_packet(&dec2);
    sess.acknowledge(3, pkt2.effect_id, ack2).expect("ack 2");

    // Step 3: Automatic over distinct knots [0, 2, 3, 4] -> [1.0, 2.5, 3.5]
    let st3 = sess
        .feed(Event::new(
            corr(30, 4, DOC_A, doc.revision),
            EventValue::Text("A".into()),
        ))
        .expect("Automatic via A");
    let pkt3 = match st3.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    assert_eq!(pkt3.curve.distinct_knots, vec![0.0, 2.0, 3.0, 4.0]);
    assert_eq!(pkt3.insertion_parameters, vec![1.0, 2.5, 3.5]);
    let (dec3, _) = claim_via_wire_with_capacity_retry(
        &mut sess,
        ClaimRequestC::new(4, pkt3.effect_id, doc.revision),
    );
    let ack3 = doc.apply_packet(&dec3);
    sess.acknowledge(4, pkt3.effect_id, ack3).expect("ack 3");

    if let CurveCapability::ExactNurbsCurve { control_points, .. } =
        &doc.objects[&obj_id(3)].item.capability
    {
        assert_eq!(control_points.len(), 7);
    }

    // Rational circle radius 5: pick (4, 6, 0), verify 9 -> 10 CVs and exact radius preserved.
    let circle = rational_circle_item(4, "Circle", 1, 0, 5.0);
    let mut cdoc = MockSdkDocument::new(1);
    cdoc.insert_item(circle.clone());
    let (mut csess, _) = Session::begin(Input::new(
        corr(31, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![circle.clone()],
        vec![],
    ))
    .expect("begin circle");
    let cst = csess
        .feed(Event::new(
            corr(31, 2, DOC_A, 1),
            EventValue::Point([4.0, 6.0, 0.0]),
        ))
        .expect("pick circle");
    let cpkt = match cst.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    let (cdec, _) =
        claim_via_wire_with_capacity_retry(&mut csess, ClaimRequestC::new(2, cpkt.effect_id, 1));
    let cack = cdoc.apply_packet(&cdec);
    csess
        .acknowledge(2, cpkt.effect_id, cack)
        .expect("ack circle");
    let after_circle = &cdoc.objects[&obj_id(4)].item.capability;
    if let CurveCapability::ExactNurbsCurve { control_points, .. } = after_circle {
        assert_eq!(control_points.len(), 10);
    }
    for i in 0..=32 {
        let t = 4.0 * (i as f64) / 32.0;
        let p_before = eval_capability_point(&circle.capability, t);
        let p_after = eval_capability_point(after_circle, t);
        assert!(dist3(p_before, p_after) < 1e-12);
    }
}

#[test]
fn typed_flow_knotted_quadratic_midpoints_and_step0_behaviors() {
    let kcurve = knotted_quadratic_item(5, "K", 2, 4);
    let mut doc = MockSdkDocument::new(2);
    doc.insert_item(kcurve.clone());

    let (mut sess, st0) = Session::begin(Input::new(
        corr(40, 1, DOC_A, 2),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![],
        vec![kcurve.clone()],
    ))
    .expect("begin unselected");
    assert_eq!(sess.step_index(), 0);
    assert!(matches!(st0.outcome, StepOutcome::AwaitInput { .. }));

    // Automatic at Step 0 refuses politely and stays at Step 0.
    let st_auto0 = sess
        .feed(Event::new(
            corr(40, 2, DOC_A, 2),
            EventValue::Text("Automatic".into()),
        ))
        .expect("Automatic at Step 0");
    assert_eq!(sess.step_index(), 0);
    match st_auto0.outcome {
        StepOutcome::AwaitInput { diagnostic, .. } => {
            assert_eq!(
                diagnostic.as_deref(),
                Some("InsertKnot: select the curve first")
            );
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }

    // Midpoints=Yes at Step 0 stores toggle and stays at Step 0.
    let st_mid0 = sess
        .feed(Event::new(
            corr(40, 3, DOC_A, 2),
            EventValue::Text("Midpoints=Yes".into()),
        ))
        .expect("Midpoints=Yes at Step 0");
    assert_eq!(sess.step_index(), 0);
    assert!(sess.options().midpoints);
    assert!(matches!(st_mid0.outcome, StepOutcome::AwaitInput { .. }));

    // Naming "k" (case-insensitive) transitions Step 0 -> Step 1 and immediately emits Midpoints packet.
    let st_name = sess
        .feed(Event::new(
            corr(40, 4, DOC_A, 2),
            EventValue::Text("k".into()),
        ))
        .expect("name k");
    let pkt = match st_name.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim for Midpoints on K, got {other:?}"),
    };
    assert_eq!(pkt.curve.distinct_knots, vec![0.0, 1.0, 3.0]);
    assert_eq!(pkt.midpoint_markers.len(), 2);
    let want0 = eval_capability_point(&kcurve.capability, 0.5);
    let want1 = eval_capability_point(&kcurve.capability, 2.0);
    assert!(dist3(pkt.midpoint_markers[0].point, want0) < 1e-12);
    assert!(dist3(pkt.midpoint_markers[1].point, want1) < 1e-12);

    let (dec, _) =
        claim_via_wire_with_capacity_retry(&mut sess, ClaimRequestC::new(4, pkt.effect_id, 2));
    let ack = doc.apply_packet(&dec);
    let done = sess.acknowledge(4, pkt.effect_id, ack).expect("ack");
    assert!(sess.is_closed());
    assert!(matches!(done.outcome, StepOutcome::Done { .. }));
}

#[test]
fn non_curve_master_display_proxy_subobject_and_unsupported_option_refusals() {
    // 1) Surface / non-curve object refused by name
    let srf = CurveSelectionItem {
        object_id: obj_id(10),
        revision: 1,
        display_name: "Srf1".to_string(),
        layer_id: 0,
        kind: GeometryKind::Surface,
        capability: CurveCapability::NotACurve,
        missing: false,
        component: None,
    };
    let (mut s_srf, _) = Session::begin(Input::new(
        corr(50, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![srf],
        vec![],
    ))
    .expect("begin srf");
    let st_srf = s_srf
        .feed(Event::new(
            corr(50, 2, DOC_A, 1),
            EventValue::Point([0.0, 0.0, 0.0]),
        ))
        .expect("refuse srf step");
    assert!(s_srf.is_closed());
    assert_eq!(st_srf.history_intent, HistoryIntent::NoNewRecord);
    match st_srf.outcome {
        StepOutcome::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCode::NonCurveRejected);
            assert!(error.diagnostic.contains("Srf1"));
            assert!(error.diagnostic.contains("is not a curve"));
        }
        other => panic!("expected Refused, got {other:?}"),
    }

    // 2) Analytic master refused by name (both on pick and Midpoints=Yes)
    let master_curve = CurveSelectionItem {
        object_id: obj_id(11),
        revision: 1,
        display_name: "MasterCircle".to_string(),
        layer_id: 0,
        kind: GeometryKind::Curve,
        capability: CurveCapability::ExactNurbsCurve {
            degree: 1,
            is_rational: false,
            is_closed: false,
            has_analytic_master: true,
            knots: vec![0.0, 4.0],
            control_points: vec![
                HomogeneousControlPoint::unweighted([0.0, 0.0, 0.0]),
                HomogeneousControlPoint::unweighted([4.0, 0.0, 0.0]),
            ],
        },
        missing: false,
        component: None,
    };
    let (s_m, _) = Session::begin(Input::new(
        corr(51, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions {
            midpoints: true,
            symmetrical: false,
        },
        None,
        vec![master_curve],
        vec![],
    ))
    .expect("begin master");
    assert!(s_m.is_closed());

    // 3) DisplayProxyOnly refused by name
    let proxy_curve = CurveSelectionItem {
        object_id: obj_id(12),
        revision: 1,
        display_name: "ProxyOnly".to_string(),
        layer_id: 0,
        kind: GeometryKind::Curve,
        capability: CurveCapability::DisplayProxyOnly,
        missing: false,
        component: None,
    };
    let (mut s_p, _) = Session::begin(Input::new(
        corr(52, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![proxy_curve],
        vec![],
    ))
    .expect("begin proxy");
    let st_p = s_p
        .feed(Event::new(
            corr(52, 2, DOC_A, 1),
            EventValue::Point([1.0, 0.0, 0.0]),
        ))
        .expect("refuse proxy");
    match st_p.outcome {
        StepOutcome::Refused { error, .. } => {
            assert_eq!(error.code, ErrorCode::MissingExactCapability);
            assert!(error.diagnostic.contains("ProxyOnly"));
        }
        other => panic!("expected Refused, got {other:?}"),
    }

    // 4) Sub-object component refused (SubCrv excluded)
    let sub_curve = CurveSelectionItem {
        object_id: obj_id(13),
        revision: 1,
        display_name: "Edge1".to_string(),
        layer_id: 0,
        kind: GeometryKind::Curve,
        capability: CurveCapability::DisplayProxyOnly,
        missing: false,
        component: Some(ComponentRef {
            owner_id: obj_id(14),
            kind: ComponentKind::Edge,
            occurrence: 0,
            revision: 1,
        }),
    };
    let (mut s_sub, _) = Session::begin(Input::new(
        corr(53, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![sub_curve],
        vec![],
    ))
    .expect("begin sub");
    let st_sub = s_sub
        .feed(Event::new(
            corr(53, 2, DOC_A, 1),
            EventValue::Point([1.0, 0.0, 0.0]),
        ))
        .expect("refuse sub");
    match st_sub.outcome {
        StepOutcome::Refused { error, .. } => {
            assert_eq!(error.code, ErrorCode::UnsupportedInput);
            assert!(error.diagnostic.contains("SubCrv"));
        }
        other => panic!("expected Refused, got {other:?}"),
    }

    // 5) Undeclared option attempt (SubCrv / Direction / Toggle) refused without mutating session
    let line = line_item(15, "L", 1, 0, [0.0, 0.0, 0.0], [4.0, 0.0, 0.0], (0.0, 4.0));
    let (mut s_opt, _) = Session::begin(Input::new(
        corr(54, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![line],
        vec![],
    ))
    .expect("begin opt");
    for opt in ["SubCrv", "Direction", "Toggle"] {
        let err = s_opt
            .feed(Event::new(
                corr(54, 2, DOC_A, 1),
                EventValue::OptionAttempt(opt.into()),
            ))
            .expect_err("unsupported option must fail");
        assert_eq!(err.code, ErrorCode::UnsupportedOption);
        assert!(err.diagnostic.contains("not implemented yet"));
    }
    // Non-mutating refusal: request_id 2 still succeeds!
    let ok_mid_no = s_opt
        .feed(Event::new(
            corr(54, 2, DOC_A, 1),
            EventValue::Text("Midpoints=No".into()),
        ))
        .expect("Midpoints=No retry succeeds");
    assert!(!s_opt.is_closed());
    assert!(matches!(ok_mid_no.outcome, StepOutcome::AwaitInput { .. }));

    // 6) Local UndoPick does not touch document history and works before any pick
    let (mut s_undo, _) = Session::begin(Input::new(
        corr(55, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![],
        vec![line_item(
            16,
            "L16",
            1,
            0,
            [0.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
            (0.0, 4.0),
        )],
    ))
    .expect("begin undo_pick");
    s_undo
        .feed(Event::new(
            corr(55, 2, DOC_A, 1),
            EventValue::Text("L16".into()),
        ))
        .expect("select L16");
    assert_eq!(s_undo.step_index(), 1);
    let u_step = s_undo
        .feed(Event::new(corr(55, 3, DOC_A, 1), EventValue::UndoPick))
        .expect("UndoPick");
    assert_eq!(u_step.history_intent, HistoryIntent::NoNewRecord);
    assert_eq!(s_undo.step_index(), 0);
}

#[test]
fn v1_envelope_correlation_wire_abi_unexpected_service_and_rollback_controls() {
    let line = line_item(
        20,
        "L20",
        3,
        2,
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        (0.0, 4.0),
    );

    // Schema version, struct size, reserved bits, zero IDs, NaN frame
    let mut bad_ver = Input::new(
        corr(60, 1, DOC_A, 3),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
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
        corr(60, 1, DOC_A, 3),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![],
        vec![],
    );
    bad_size.struct_size = 4;
    assert_eq!(
        Session::begin(bad_size).unwrap_err().code,
        ErrorCode::MalformedSize
    );

    let mut bad_res = Input::new(
        corr(60, 1, DOC_A, 3),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![],
        vec![],
    );
    bad_res.reserved = 1;
    assert_eq!(
        Session::begin(bad_res).unwrap_err().code,
        ErrorCode::NonZeroReserved
    );

    let bad_frame = Input::new(
        corr(60, 1, DOC_A, 3),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        Some(CPlaneFrame {
            origin: [f64::NAN, 0.0, 0.0],
            ..CPlaneFrame::WORLD_TOP
        }),
        vec![],
        vec![],
    );
    assert_eq!(
        Session::begin(bad_frame).unwrap_err().code,
        ErrorCode::NonFiniteValue
    );

    let bad_text = Input::new(
        corr(60, 1, DOC_A, 3),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![CurveSelectionItem {
            display_name: "x".repeat(MAX_TEXT_BYTES + 1),
            ..line.clone()
        }],
        vec![],
    );
    assert_eq!(
        Session::begin(bad_text).unwrap_err().code,
        ErrorCode::LimitExceeded
    );

    // Active session controls
    let mut doc = MockSdkDocument::new(3);
    doc.insert_item(line.clone());
    let (mut sess, _) = Session::begin(Input::new(
        corr(60, 1, DOC_A, 3),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![line],
        vec![],
    ))
    .expect("begin");

    // Non-finite point rejected without advancing request watermark
    let err_nan = sess
        .feed(Event::new(
            corr(60, 2, DOC_A, 3),
            EventValue::Point([f64::INFINITY, 0.0, 0.0]),
        ))
        .unwrap_err();
    assert_eq!(err_nan.code, ErrorCode::NonFiniteValue);

    // UnexpectedService rejected without advancing request watermark
    let err_svc = sess
        .feed(Event::new(
            corr(60, 2, DOC_A, 3),
            EventValue::ServiceReply {
                service_request_id: 1,
            },
        ))
        .unwrap_err();
    assert_eq!(err_svc.code, ErrorCode::UnexpectedService);

    // Wrong document / session / duplicate / out-of-order / stale revision
    assert_eq!(
        sess.feed(Event::new(corr(60, 2, DOC_B, 3), EventValue::Enter))
            .unwrap_err()
            .code,
        ErrorCode::InvalidIdentity
    );
    assert_eq!(
        sess.feed(Event::new(corr(60, 1, DOC_A, 3), EventValue::Enter))
            .unwrap_err()
            .code,
        ErrorCode::DuplicateRequest
    );
    assert_eq!(
        sess.feed(Event::new(corr(60, 3, DOC_A, 3), EventValue::Enter))
            .unwrap_err()
            .code,
        ErrorCode::OutOfOrderRequest
    );
    assert_eq!(
        sess.feed(Event::new(corr(60, 2, DOC_A, 2), EventValue::Enter))
            .unwrap_err()
            .code,
        ErrorCode::StaleRevision
    );

    // Retry with valid request_id 2 succeeds
    let st_pick = sess
        .feed(Event::new(
            corr(60, 2, DOC_A, 3),
            EventValue::Point([1.0, 0.0, 0.0]),
        ))
        .expect("retry succeeds");
    let pkt = match st_pick.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };

    // Busy while awaiting acknowledgement
    assert_eq!(
        sess.feed(Event::new(corr(60, 3, DOC_A, 3), EventValue::Enter))
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );

    // Ack without prior claim fails cleanly without closing session
    let bad_ack = sess
        .acknowledge(
            2,
            pkt.effect_id,
            AcknowledgeOutcome::KnotsApplied {
                new_revision: 4,
                modified_object_id: obj_id(20),
                updated_curve: doc.objects[&obj_id(20)].item.capability.clone(),
            },
        )
        .unwrap_err();
    assert_eq!(bad_ack.code, ErrorCode::InvalidAcknowledgement);

    // Pointer overlap / null / version checks on serialize_packet_raw & claim_packet_raw
    let mut written: usize = 0;
    assert_eq!(
        unsafe { sess.serialize_packet_raw(std::ptr::null_mut(), 16, &mut written) },
        AbiStatus::Malformed
    );
    let mut buf = vec![0u8; 256];
    let overlap_out = buf.as_mut_ptr().cast::<usize>();
    assert_eq!(
        unsafe { sess.serialize_packet_raw(buf.as_mut_ptr(), buf.len(), overlap_out) },
        AbiStatus::Malformed
    );

    let mut bad_claim = ClaimRequestC::new(2, pkt.effect_id, 3);
    bad_claim.version = 2;
    assert_eq!(
        unsafe { sess.claim_packet_raw(&bad_claim, buf.as_mut_ptr(), buf.len(), &mut written) },
        AbiStatus::VersionMismatch
    );

    // Real claim with capacity retry, then duplicate claim fails
    let (decoded, mut wire_bytes) =
        claim_via_wire_with_capacity_retry(&mut sess, ClaimRequestC::new(2, pkt.effect_id, 3));
    assert_eq!(
        sess.claim(2, pkt.effect_id, 3).unwrap_err().code,
        ErrorCode::DuplicateClaim
    );

    // Corrupt wire bytes -> non-zero reserved and NaN float rejected
    wire_bytes[64] = 1; // reserved field at byte offset 64..68
    assert_eq!(
        PacketV1::decode_bytes(&wire_bytes).unwrap_err().code,
        ErrorCode::NonZeroReserved
    );
    let mut valid_wire = decoded.encode_bytes().expect("encode");
    // Corrupt domain_min (offset 120..128 in PacketHeaderC) to NaN
    valid_wire[120..128].copy_from_slice(&f64::NAN.to_le_bytes());
    assert_eq!(
        PacketV1::decode_bytes(&valid_wire).unwrap_err().code,
        ErrorCode::NonFiniteValue
    );

    // Consumer failure injection rolls back document cleanly, then Failed ack closes session
    let failed_outcome = doc
        .apply_packet_checked(&decoded, Some(0))
        .expect_err("injected failure");
    assert_eq!(doc.revision, 3);
    assert_eq!(doc.undo_stack.len(), 0);
    let fail_step = sess
        .acknowledge(2, pkt.effect_id, failed_outcome)
        .expect("Failed ack");
    assert!(sess.is_closed());
    assert_eq!(fail_step.history_intent, HistoryIntent::NoNewRecord);

    // AlreadyComplete after session closes
    assert_eq!(
        sess.feed(Event::new(corr(60, 3, DOC_A, 3), EventValue::Enter))
            .unwrap_err()
            .code,
        ErrorCode::AlreadyComplete
    );
    assert_eq!(
        sess.claim(2, pkt.effect_id, 3).unwrap_err().code,
        ErrorCode::AlreadyComplete
    );
    assert_eq!(
        sess.acknowledge(
            2,
            pkt.effect_id,
            AcknowledgeOutcome::Cancelled { revision: 3 },
        )
        .unwrap_err()
        .code,
        ErrorCode::DuplicateAck
    );

    // Check StepV1::validate and PlanV1::validate constants and error guards
    assert_eq!(SCHEMA_VERSION, 1);
    assert_eq!(FAMILY_INSERT_KNOT_COMMAND_V1, 0x494B_4E31);
    assert_eq!(OP_INSERT_KNOT_V1, 1);
    assert_eq!(ACTION_INSERT_KNOTS_V1, 1);
    assert_eq!(ACTION_PLACE_MIDPOINT_MARKERS_V1, 2);
    let mut bad_step: StepV1 = Step {
        schema_version: 2,
        correlation: corr(1, 1, DOC_A, 1),
        history_intent: HistoryIntent::NoNewRecord,
        actions: vec![ControllerAction::Cancel {
            message: "x".into(),
        }],
        outcome: StepOutcome::Cancelled {
            message: "x".into(),
        },
    };
    assert_eq!(
        bad_step.validate().unwrap_err().code,
        ErrorCode::UnsupportedVersion
    );
    bad_step.schema_version = 1;
    assert!(bad_step.validate().is_ok());

    let mut bad_plan = PlanV1 {
        schema_version: 1,
        correlation: corr(1, 1, DOC_A, 1),
        effect_id: 0,
        operation: InsertKnotOperation::InsertKnot,
        action_kind: None,
        curve_object_id: None,
        insertion_parameters: Vec::new(),
        midpoint_markers: Vec::new(),
        created_object_ids: Vec::new(),
        created_names: Vec::new(),
        consume_ids: vec![obj_id(1)],
        history_intent: HistoryIntent::NoNewRecord,
        actions_applied_in_session: 0,
        message: "InsertKnot cancelled".into(),
    };
    assert_eq!(
        bad_plan.validate().unwrap_err().code,
        ErrorCode::InvalidIdentity
    );
    bad_plan.consume_ids.clear();
    assert!(bad_plan.validate().is_ok());
}

#[test]
fn hardened_edge_cases_overflow_safe_midpoints_stale_recovery_and_strict_validation() {
    // 1) Overflow-safe midpoint on [1e308, 1.5e308]
    let huge_line = line_item(
        30,
        "Huge",
        1,
        0,
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        (1.0e308, 1.5e308),
    );
    let (mut huge_sess, _) = Session::begin(Input::new(
        corr(70, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![huge_line],
        vec![],
    ))
    .expect("begin huge");
    let huge_auto = huge_sess
        .feed(Event::new(
            corr(70, 2, DOC_A, 1),
            EventValue::Text("Automatic".into()),
        ))
        .expect("huge automatic");
    let huge_pkt = match huge_auto.outcome {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    assert!(huge_pkt.insertion_parameters[0].is_finite());
    assert!((huge_pkt.insertion_parameters[0] - 1.25e308).abs() < 1.0e295);

    // 2) SelectCurve with curve named "Automatic" advances to Step 1 without option hijack
    let auto_named = line_item(
        31,
        "Automatic",
        1,
        0,
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        (0.0, 4.0),
    );
    let (mut s_named, _) = Session::begin(Input::new(
        corr(71, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![],
        vec![],
    ))
    .expect("begin named");
    let sel_step = s_named
        .feed(Event::new(
            corr(71, 2, DOC_A, 1),
            EventValue::SelectCurve(auto_named),
        ))
        .expect("SelectCurve Automatic");
    assert_eq!(s_named.step_index(), 1);
    assert!(matches!(sel_step.outcome, StepOutcome::AwaitInput { .. }));

    // 3) Stale revision 10 -> 11 abandonment via Failed/Cancelled with revision 11
    let line10 = line_item(
        32,
        "L32",
        10,
        0,
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        (0.0, 4.0),
    );
    let mut doc11 = MockSdkDocument::new(11);
    doc11.insert_item(CurveSelectionItem {
        revision: 11,
        ..line10.clone()
    });
    let (mut s_stale, _) = Session::begin(Input::new(
        corr(72, 1, DOC_A, 10),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![line10.clone()],
        vec![],
    ))
    .expect("begin stale");
    let p_stale = match s_stale
        .feed(Event::new(
            corr(72, 2, DOC_A, 10),
            EventValue::Point([1.0, 0.0, 0.0]),
        ))
        .expect("pick")
        .outcome
    {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    let fail_11 = doc11.apply_packet_checked(&p_stale, None).unwrap_err();
    let stale_step = s_stale
        .acknowledge(2, p_stale.effect_id, fail_11)
        .expect("abandon rev-10 packet at rev-11");
    assert!(s_stale.is_closed());
    assert_eq!(stale_step.history_intent, HistoryIntent::NoNewRecord);

    // 4) Unchanged curve rejected in KnotsApplied + wrong document_id rejected in preflight
    let (mut s_unch, _) = Session::begin(Input::new(
        corr(73, 1, DOC_A, 10),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![line10.clone()],
        vec![],
    ))
    .expect("begin unch");
    let p_unch = match s_unch
        .feed(Event::new(
            corr(73, 2, DOC_A, 10),
            EventValue::Point([1.0, 0.0, 0.0]),
        ))
        .expect("pick")
        .outcome
    {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    assert_eq!(
        preflight_packet_against_items(
            &p_unch,
            DOC_B,
            10,
            &BTreeMap::from([(obj_id(32), line10.clone())]),
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidIdentity
    );
    let _ = claim_via_wire_with_capacity_retry(
        &mut s_unch,
        ClaimRequestC::new(2, p_unch.effect_id, 10),
    );
    let unch_err = s_unch
        .acknowledge(
            2,
            p_unch.effect_id,
            AcknowledgeOutcome::KnotsApplied {
                new_revision: 11,
                modified_object_id: obj_id(32),
                updated_curve: line10.capability.clone(),
            },
        )
        .unwrap_err();
    assert_eq!(unch_err.code, ErrorCode::InvalidCurveGeometry);

    // 5) Forged packet strict validation + component check before known_objects lookup
    let mut forged = p_unch.clone();
    forged.insertion_parameters = vec![0.25];
    assert_eq!(
        forged.validate().unwrap_err().code,
        ErrorCode::InvalidCurveGeometry
    );

    let edge_pre = CurveSelectionItem {
        object_id: obj_id(33),
        revision: 1,
        display_name: "EdgeCurve".to_string(),
        layer_id: 0,
        kind: GeometryKind::Curve,
        capability: CurveCapability::DisplayProxyOnly,
        missing: false,
        component: Some(ComponentRef {
            owner_id: obj_id(34),
            kind: ComponentKind::Edge,
            occurrence: 0,
            revision: 1,
        }),
    };
    let whole_curve_conflict = line_item(
        33,
        "EdgeCurve",
        1,
        0,
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        (0.0, 4.0),
    );
    let conflict_err = Session::begin(Input::new(
        corr(74, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![edge_pre.clone()],
        vec![whole_curve_conflict],
    ))
    .expect_err("conflicting preselected/known_objects rows must fail begin");
    assert_eq!(conflict_err.code, ErrorCode::InvalidIdentity);

    let whole_curve_owner = line_item(
        34,
        "EdgeCurve",
        1,
        0,
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        (0.0, 4.0),
    );
    let (mut s_edge, _) = Session::begin(Input::new(
        corr(74, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![edge_pre],
        vec![whole_curve_owner],
    ))
    .expect("begin edge");
    let edge_step = s_edge
        .feed(Event::new(
            corr(74, 2, DOC_A, 1),
            EventValue::Point([1.0, 0.0, 0.0]),
        ))
        .expect("refuse edge");
    match edge_step.outcome {
        StepOutcome::Refused { error, .. } => assert_eq!(error.code, ErrorCode::UnsupportedInput),
        other => panic!("expected Refused for preselected component, got {other:?}"),
    }

    // 6) Output curve capacity limit (65_536 CVs) refused before emitting InsertKnots packet
    let n_max = narwhal_command_core::insert_knot_command_v1::MAX_CONTROL_POINTS;
    let max_cvs: Vec<HomogeneousControlPoint> = (0..n_max)
        .map(|i| HomogeneousControlPoint::unweighted([i as f64, 0.0, 0.0]))
        .collect();
    let max_knots: Vec<f64> = (0..n_max).map(|i| i as f64).collect();
    let full_curve = CurveSelectionItem {
        object_id: obj_id(35),
        revision: 1,
        display_name: "MaxCurve".to_string(),
        layer_id: 0,
        kind: GeometryKind::Curve,
        capability: CurveCapability::ExactNurbsCurve {
            degree: 1,
            is_rational: false,
            is_closed: false,
            has_analytic_master: false,
            knots: max_knots,
            control_points: max_cvs,
        },
        missing: false,
        component: None,
    };
    let (mut s_cap, _) = Session::begin(Input::new(
        corr(75, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![full_curve],
        vec![],
    ))
    .expect("begin max curve");
    let cap_refuse = s_cap
        .feed(Event::new(
            corr(75, 2, DOC_A, 1),
            EventValue::Point([0.5, 0.0, 0.0]),
        ))
        .expect("refuse over-capacity insertion");
    match cap_refuse.outcome {
        StepOutcome::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCode::LimitExceeded);
        }
        other => panic!("expected LimitExceeded refusal, got {other:?}"),
    }

    // 7) Pin 200-byte PacketHeaderC size, RefreshKnownObjects dedup, partial-knot rejection,
    //    and preflight live pick / marker verification.
    assert_eq!(size_of::<PacketHeaderC>(), 200);

    let l_dup = line_item(
        36,
        "L36",
        1,
        0,
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        (0.0, 4.0),
    );
    let (mut s_ref, _) = Session::begin(Input::new(
        corr(76, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![],
        vec![],
    ))
    .expect("begin refresh");
    // Conflicting duplicate ID in refresh fails without mutating session
    let mut l_dup_conflict = l_dup.clone();
    l_dup_conflict.layer_id = 9;
    assert_eq!(
        s_ref
            .feed(Event::new(
                corr(76, 2, DOC_A, 1),
                EventValue::RefreshKnownObjects(vec![l_dup.clone(), l_dup_conflict]),
            ))
            .unwrap_err()
            .code,
        ErrorCode::InvalidIdentity
    );
    // Identical duplicate ID in refresh deduplicates cleanly so typing L36 succeeds
    s_ref
        .feed(Event::new(
            corr(76, 2, DOC_A, 1),
            EventValue::RefreshKnownObjects(vec![l_dup.clone(), l_dup.clone()]),
        ))
        .expect("dedup refresh");
    s_ref
        .feed(Event::new(
            corr(76, 3, DOC_A, 1),
            EventValue::Text("L36".into()),
        ))
        .expect("L36 unambiguous after dedup");

    // Partial symmetric knot insertion rejected by multiplicity check
    let quad_13 = CurveSelectionItem {
        object_id: obj_id(37),
        revision: 1,
        display_name: "Q13".to_string(),
        layer_id: 0,
        kind: GeometryKind::Curve,
        capability: CurveCapability::ExactNurbsCurve {
            degree: 2,
            is_rational: false,
            is_closed: false,
            has_analytic_master: false,
            knots: vec![0.0, 0.0, 1.0, 3.0, 4.0, 4.0],
            control_points: vec![
                HomogeneousControlPoint::unweighted([0.0, 0.0, 0.0]),
                HomogeneousControlPoint::unweighted([1.0, 1.0, 0.0]),
                HomogeneousControlPoint::unweighted([2.0, 1.0, 0.0]),
                HomogeneousControlPoint::unweighted([3.0, 1.0, 0.0]),
                HomogeneousControlPoint::unweighted([4.0, 0.0, 0.0]),
            ],
        },
        missing: false,
        component: None,
    };
    let (mut s_part, _) = Session::begin(Input::new(
        corr(77, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions {
            midpoints: false,
            symmetrical: true,
        },
        None,
        vec![quad_13.clone()],
        vec![],
    ))
    .expect("begin partial");
    let pkt_part = match s_part
        .feed(Event::new(
            corr(77, 2, DOC_A, 1),
            EventValue::Point([1.0, 0.0, 0.0]),
        ))
        .expect("pick")
        .outcome
    {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    let _ = claim_via_wire_with_capacity_retry(
        &mut s_part,
        ClaimRequestC::new(2, pkt_part.effect_id, 1),
    );
    // Insert only one of the two symmetric knots (e.g. only closest_parameter, omitting mirror)
    let only_one = insert_knot_boehm(&quad_13.capability, pkt_part.insertion_parameters[0]);
    assert_eq!(
        s_part
            .acknowledge(
                2,
                pkt_part.effect_id,
                AcknowledgeOutcome::KnotsApplied {
                    new_revision: 2,
                    modified_object_id: obj_id(37),
                    updated_curve: only_one,
                },
            )
            .unwrap_err()
            .code,
        ErrorCode::InvalidCurveGeometry
    );

    // Preflight rejects mismatched Pick parameter vs recorded pick and forged marker coords
    let (mut s_pick_bad, _) = Session::begin(Input::new(
        corr(78, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![l_dup.clone()],
        vec![],
    ))
    .expect("begin pick bad");
    let mut bad_pick_pkt = match s_pick_bad
        .feed(Event::new(
            corr(78, 2, DOC_A, 1),
            EventValue::Point([1.0, 0.0, 0.0]),
        ))
        .expect("pick")
        .outcome
    {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    bad_pick_pkt.closest_parameter = Some(3.0);
    bad_pick_pkt.insertion_parameters = vec![3.0];
    assert_eq!(
        preflight_packet_against_items(
            &bad_pick_pkt,
            DOC_A,
            1,
            &BTreeMap::from([(obj_id(36), l_dup.clone())]),
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidCurveGeometry
    );

    let (s_mid_bad, _) = Session::begin(Input::new(
        corr(79, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions {
            midpoints: true,
            symmetrical: false,
        },
        None,
        vec![l_dup.clone()],
        vec![],
    ))
    .expect("begin mid bad");
    let mut bad_mid_pkt = match s_mid_bad.pending_packet().cloned() {
        Some(p) => p,
        None => panic!("expected pending midpoint packet"),
    };
    bad_mid_pkt.midpoint_markers[0].point = [2.0, 50.0, 0.0];
    assert_eq!(
        preflight_packet_against_items(
            &bad_mid_pkt,
            DOC_A,
            1,
            &BTreeMap::from([(obj_id(36), l_dup.clone())]),
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidCurveGeometry
    );

    // 8) Shape-changing and unrequested-extra-knot KnotsApplied rejected, plus
    //    InsertKnots PlanV1 created_names rejection, Step action mismatch,
    //    Session::begin conflicting known_objects, stale SelectCurve retry,
    //    short-domain preflight, and existing marker ID rejection.
    let ik_plan_bad_names = PlanV1 {
        schema_version: 1,
        correlation: corr(1, 1, DOC_A, 2),
        effect_id: 1,
        operation: InsertKnotOperation::InsertKnot,
        action_kind: Some(InsertKnotActionKind::InsertKnots),
        curve_object_id: Some(obj_id(36)),
        insertion_parameters: vec![1.0],
        midpoint_markers: Vec::new(),
        created_object_ids: Vec::new(),
        created_names: vec!["Point01".into()],
        consume_ids: Vec::new(),
        history_intent: HistoryIntent::ExistingSingleRecordOnApply,
        actions_applied_in_session: 1,
        message: "ok".into(),
    };
    assert_eq!(
        ik_plan_bad_names.validate().unwrap_err().code,
        ErrorCode::InvalidIdentity
    );

    let bad_step_actions = Step {
        schema_version: 1,
        correlation: corr(1, 1, DOC_A, 1),
        history_intent: HistoryIntent::NoNewRecord,
        actions: vec![ControllerAction::Finish {
            message: "wrong".into(),
            changed: true,
        }],
        outcome: StepOutcome::Cancelled {
            message: "InsertKnot cancelled".into(),
        },
    };
    assert_eq!(
        bad_step_actions.validate().unwrap_err().code,
        ErrorCode::InvalidIdentity
    );

    let mut l_dup_layer = l_dup.clone();
    l_dup_layer.layer_id = 7;
    assert_eq!(
        Session::begin(Input::new(
            corr(80, 1, DOC_A, 1),
            InsertKnotOperation::InsertKnot,
            InsertKnotOptions::default(),
            None,
            vec![],
            vec![l_dup.clone(), l_dup_layer],
        ))
        .unwrap_err()
        .code,
        ErrorCode::InvalidIdentity
    );

    // Stale SelectCurve rev 10 in rev 11 event can be retried cleanly with rev 11 item
    let (mut s_sel_retry, _) = Session::begin(Input::new(
        corr(81, 1, DOC_A, 11),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![],
        vec![],
    ))
    .expect("begin sel retry");
    assert_eq!(
        s_sel_retry
            .feed(Event::new(
                corr(81, 2, DOC_A, 11),
                EventValue::SelectCurve(line_item(
                    38,
                    "L38",
                    10,
                    0,
                    [0.0, 0.0, 0.0],
                    [4.0, 0.0, 0.0],
                    (0.0, 4.0),
                )),
            ))
            .unwrap_err()
            .code,
        ErrorCode::MissingOrStaleIdentity
    );
    let l38_rev11 = line_item(
        38,
        "L38",
        11,
        0,
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        (0.0, 4.0),
    );
    s_sel_retry
        .feed(Event::new(
            corr(81, 2, DOC_A, 11),
            EventValue::SelectCurve(l38_rev11.clone()),
        ))
        .expect("retry SelectCurve rev 11");
    let pkt_l38 = match s_sel_retry
        .feed(Event::new(
            corr(81, 3, DOC_A, 11),
            EventValue::Point([1.0, 0.0, 0.0]),
        ))
        .expect("pick")
        .outcome
    {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    let _ = claim_via_wire_with_capacity_retry(
        &mut s_sel_retry,
        ClaimRequestC::new(3, pkt_l38.effect_id, 11),
    );
    // Bent CV at (1, 10, 0) rejected
    let bent_cap = CurveCapability::ExactNurbsCurve {
        degree: 1,
        is_rational: false,
        is_closed: false,
        has_analytic_master: false,
        knots: vec![0.0, 1.0, 4.0],
        control_points: vec![
            HomogeneousControlPoint::unweighted([0.0, 0.0, 0.0]),
            HomogeneousControlPoint::unweighted([1.0, 10.0, 0.0]),
            HomogeneousControlPoint::unweighted([4.0, 0.0, 0.0]),
        ],
    };
    assert_eq!(
        s_sel_retry
            .acknowledge(
                3,
                pkt_l38.effect_id,
                AcknowledgeOutcome::KnotsApplied {
                    new_revision: 12,
                    modified_object_id: obj_id(38),
                    updated_curve: bent_cap,
                },
            )
            .unwrap_err()
            .code,
        ErrorCode::InvalidCurveGeometry
    );
    // Extra unrequested knot at t=2 rejected
    let extra_cap = CurveCapability::ExactNurbsCurve {
        degree: 1,
        is_rational: false,
        is_closed: false,
        has_analytic_master: false,
        knots: vec![0.0, 1.0, 2.0, 4.0],
        control_points: vec![
            HomogeneousControlPoint::unweighted([0.0, 0.0, 0.0]),
            HomogeneousControlPoint::unweighted([1.0, 0.0, 0.0]),
            HomogeneousControlPoint::unweighted([2.0, 0.0, 0.0]),
            HomogeneousControlPoint::unweighted([4.0, 0.0, 0.0]),
        ],
    };
    assert_eq!(
        s_sel_retry
            .acknowledge(
                3,
                pkt_l38.effect_id,
                AcknowledgeOutcome::KnotsApplied {
                    new_revision: 12,
                    modified_object_id: obj_id(38),
                    updated_curve: extra_cap,
                },
            )
            .unwrap_err()
            .code,
        ErrorCode::InvalidCurveGeometry
    );

    // Existing object ID reused in MarkersApplied rejected
    let existing_pt = CurveSelectionItem {
        object_id: obj_id(99),
        revision: 1,
        display_name: "ExistingPt".to_string(),
        layer_id: 0,
        kind: GeometryKind::Point,
        capability: CurveCapability::NotACurve,
        missing: false,
        component: None,
    };
    let (mut s_reuse, _) = Session::begin(Input::new(
        corr(82, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions {
            midpoints: true,
            symmetrical: false,
        },
        None,
        vec![l_dup.clone()],
        vec![existing_pt],
    ))
    .expect("begin reuse");
    let pkt_reuse = s_reuse.pending_packet().cloned().expect("pending");
    let _ = claim_via_wire_with_capacity_retry(
        &mut s_reuse,
        ClaimRequestC::new(1, pkt_reuse.effect_id, 1),
    );
    assert_eq!(
        s_reuse
            .acknowledge(
                1,
                pkt_reuse.effect_id,
                AcknowledgeOutcome::MarkersApplied {
                    new_revision: 2,
                    created_object_ids: vec![obj_id(99)],
                    created_names: vec!["Point01".into()],
                },
            )
            .unwrap_err()
            .code,
        ErrorCode::InvalidAcknowledgement
    );

    // Short domain [0, 1e-13] forged closest_parameter rejected by exact search comparison
    let short_line = line_item(
        39,
        "Short",
        1,
        0,
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        (0.0, 1.0e-13),
    );
    let (mut s_short, _) = Session::begin(Input::new(
        corr(83, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![short_line.clone()],
        vec![],
    ))
    .expect("begin short");
    let mut pkt_short = match s_short
        .feed(Event::new(
            corr(83, 2, DOC_A, 1),
            EventValue::Point([1.0, 0.0, 0.0]),
        ))
        .expect("pick short")
        .outcome
    {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    pkt_short.closest_parameter = Some(7.5e-14);
    pkt_short.insertion_parameters = vec![7.5e-14];
    assert_eq!(
        preflight_packet_against_items(
            &pkt_short,
            DOC_A,
            1,
            &BTreeMap::from([(obj_id(39), short_line.clone())]),
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidCurveGeometry
    );

    // InsertKnots packet with Midpoints=Yes rejected by PacketV1::validate
    let (mut s_mflag, s_mflag_begin) = Session::begin(Input::new(
        corr(84, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![short_line.clone()],
        vec![],
    ))
    .expect("begin mflag");
    let mut bad_log_step = s_mflag_begin;
    bad_log_step.actions.insert(
        0,
        narwhal_command_core::insert_knot_command_v1::ControllerAction::Log(
            "x".repeat(narwhal_command_core::insert_knot_command_v1::MAX_TEXT_BYTES + 1),
        ),
    );
    assert_eq!(
        bad_log_step.validate().unwrap_err().code,
        ErrorCode::LimitExceeded
    );
    let mut pkt_mflag = match s_mflag
        .feed(Event::new(
            corr(84, 2, DOC_A, 1),
            EventValue::Point([1.0, 0.0, 0.0]),
        ))
        .expect("pick mflag")
        .outcome
    {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    pkt_mflag.options.midpoints = true;
    assert_eq!(
        pkt_mflag.validate().unwrap_err().code,
        ErrorCode::InvalidIdentity
    );
    let bad_done = s_mflag
        .feed(Event::new(corr(84, 3, DOC_A, 1), EventValue::Cancel))
        .expect_err("cancel while awaiting claim must fail busy");
    assert_eq!(bad_done.code, ErrorCode::Busy);
    let done_step = Session::begin(Input::new(
        corr(85, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![short_line],
        vec![],
    ))
    .expect("begin 85")
    .0
    .feed(Event::new(corr(85, 2, DOC_A, 1), EventValue::Enter))
    .expect("done 85");
    let mut bad_finish = done_step;
    match bad_finish.actions.first_mut() {
        Some(narwhal_command_core::insert_knot_command_v1::ControllerAction::Finish {
            message,
            ..
        }) => *message = "tampered".into(),
        other => panic!("expected Finish action, got {other:?}"),
    }
    assert_eq!(
        bad_finish.validate().unwrap_err().code,
        ErrorCode::InvalidIdentity
    );

    // Narrow span [1/32, 3/32] CV bump missed by uniform 17-point grid is caught by span-midpoint check
    let narrow_line = CurveSelectionItem {
        object_id: obj_id(40),
        revision: 1,
        display_name: "NarrowSpanLine".to_string(),
        layer_id: 0,
        kind: GeometryKind::Curve,
        capability: CurveCapability::ExactNurbsCurve {
            degree: 1,
            is_rational: false,
            is_closed: false,
            has_analytic_master: false,
            knots: vec![0.0, 1.0 / 32.0, 1.0 / 16.0, 3.0 / 32.0, 4.0],
            control_points: vec![
                HomogeneousControlPoint::unweighted([0.0, 0.0, 0.0]),
                HomogeneousControlPoint::unweighted([1.0 / 32.0, 0.0, 0.0]),
                HomogeneousControlPoint::unweighted([1.0 / 16.0, 0.0, 0.0]),
                HomogeneousControlPoint::unweighted([3.0 / 32.0, 0.0, 0.0]),
                HomogeneousControlPoint::unweighted([4.0, 0.0, 0.0]),
            ],
        },
        missing: false,
        component: None,
    };
    let (mut s_narrow, _) = Session::begin(Input::new(
        corr(86, 1, DOC_A, 1),
        InsertKnotOperation::InsertKnot,
        InsertKnotOptions::default(),
        None,
        vec![narrow_line.clone()],
        vec![],
    ))
    .expect("begin narrow");
    let pkt_narrow = match s_narrow
        .feed(Event::new(
            corr(86, 2, DOC_A, 1),
            EventValue::Point([2.0, 0.0, 0.0]),
        ))
        .expect("pick narrow")
        .outcome
    {
        StepOutcome::AwaitClaim { packet } => packet,
        other => panic!("expected AwaitClaim, got {other:?}"),
    };
    let _ = claim_via_wire_with_capacity_retry(
        &mut s_narrow,
        ClaimRequestC::new(2, pkt_narrow.effect_id, 1),
    );
    let mut bent = insert_knot_boehm(&narrow_line.capability, pkt_narrow.insertion_parameters[0]);
    if let CurveCapability::ExactNurbsCurve {
        ref mut control_points,
        ..
    } = bent
    {
        control_points[2] = HomogeneousControlPoint::unweighted([1.0 / 16.0, 1.0, 0.0]);
    }
    assert_eq!(
        s_narrow
            .acknowledge(
                2,
                pkt_narrow.effect_id,
                AcknowledgeOutcome::KnotsApplied {
                    new_revision: 2,
                    modified_object_id: obj_id(40),
                    updated_curve: bent,
                },
            )
            .unwrap_err()
            .code,
        ErrorCode::InvalidCurveGeometry
    );
}
