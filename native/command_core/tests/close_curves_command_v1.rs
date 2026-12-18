//! Integration tests for `close_curves_command_v1` (#696).
//!
//! Covers:
//! - Independent derived geometry witnesses for `(0,0,0), (1,0,0), (1,1,0)` under
//!   `Tolerance=0.01` (`CloseWideGapsWithLine=Yes` -> perimeter `2+sqrt(2)`; `No` -> left open),
//!   `Tolerance=0` (endpoint move preserving control count), and already-closed no-op.
//! - Multi-item batch preflight, named refusals for non-curves/display-proxies/missing capabilities,
//!   and consumer preflight + transactional rollback leaving earlier operands and unrelated
//!   observer edits untouched.
//! - Single-document Undo/Redo semantics (IDs, layers, exact geometry).
//! - Full C-ABI contract with `MaybeUninit` uninitialized output buffers, two-pass `CAPACITY`
//!   negotiation, idempotent `read_packet` retry, alignment/null/overlap rejection, stale
//!   revisions, duplicate claims, out-of-order requests, and independent concurrent sessions.

use narwhal_command_core::close_curves_command_v1::{
    close_curves_descriptor, close_curves_v1_abi_version, close_curves_v1_session_claim,
    close_curves_v1_session_count, close_curves_v1_session_create, close_curves_v1_session_destroy,
    close_curves_v1_session_feed, close_curves_v1_session_read_packet,
    close_curves_v1_session_resolve, format_outcome_message, preflight_close_packet,
    CloseCurveOperationV1, CloseCurvesClaimRecord, CloseCurvesContextRecord,
    CloseCurvesInputRecord, CloseCurvesOpRecord, CloseCurvesOperandRecord,
    CloseCurvesOutcomeRecord, CloseCurvesPacketHeader, CloseCurvesPacketV1, CloseCurvesReplyRecord,
    CloseCurvesSession, CloseCurvesSessionConfig, CloseCurvesSessionHandle, ConsumerActionKindV1,
    CurveAuthorityV1, CurveOperandFactV1, EffectOutcomeV1, HistoryIntentV1, ObjectIdV1,
    OperandGeometryKindV1, OutcomeCountsV1, PacketOpDiscriminatorV1, SessionError, SessionInputV1,
    TransitionV1, EFFECT_CLOSE_CURVES_BATCH_V1, FAMILY_DISCRIMINATOR_CLOSE_CURVES_V1,
    INPUT_UNDO_PICK, MAX_BATCH_ITEMS_V1, MAX_SESSIONS_V1, OPERAND_FLAG_IS_CLOSED,
    OPERAND_FLAG_IS_PERIODIC, OPERAND_FLAG_RECIPE_VALID, OPERAND_FLAG_SUPPORTS_ENDPOINT_EDIT,
    OPERAND_FLAG_SUPPORTS_JOIN_LINE, OP_KIND_ADD_LINE_AND_JOIN, OP_KIND_MOVE_ENDPOINT,
    PACKET_OP_MIXED_BATCH, PACKET_OP_MOVE_ENDPOINTS_ONLY, SCHEMA_VERSION_V1, TRANSITION_CANCELLED,
    TRANSITION_DONE, TRANSITION_EFFECT, TRANSITION_FAILED, TRANSITION_PROMPT,
};
use narwhal_command_core::protocol::CPlane;
use narwhal_command_core::{
    ABI_VERSION, BUSY, CAPACITY, CLOSED, DUPLICATE, INPUT_CANCEL, INPUT_ENTER, INPUT_TEXT, LIMIT,
    MALFORMED, OK, OUTCOME_APPLIED, OUTCOME_CANCELLED, OUTCOME_FAILED, OUT_OF_ORDER, STALE,
    VERSION_MISMATCH,
};
use std::collections::BTreeMap;
use std::mem::{size_of, MaybeUninit};
use std::ptr::{addr_of_mut, null, null_mut};

use std::sync::Mutex;

static C_ABI_TEST_LOCK: Mutex<()> = Mutex::new(());

fn id(byte: u8) -> ObjectIdV1 {
    [byte; 16]
}

fn open_l_curve_fact(id_byte: u8, name: &str, layer_index: u32) -> CurveOperandFactV1 {
    CurveOperandFactV1 {
        object_id: id(id_byte),
        revision: 1,
        name: name.to_owned(),
        geometry_kind: OperandGeometryKindV1::Curve,
        authority: CurveAuthorityV1::ExactPolylineMaster,
        recipe_valid: true,
        supports_in_place_endpoint_edit: true,
        supports_join_line_replace: true,
        is_closed: false,
        is_periodic: false,
        control_point_count: 3,
        start_point: [0.0, 0.0, 0.0],
        end_point: [1.0, 1.0, 0.0],
        layer_index,
    }
}

fn narrow_gap_curve_fact(id_byte: u8, name: &str, layer_index: u32) -> CurveOperandFactV1 {
    CurveOperandFactV1 {
        object_id: id(id_byte),
        revision: 1,
        name: name.to_owned(),
        geometry_kind: OperandGeometryKindV1::Curve,
        authority: CurveAuthorityV1::ExactNurbsMaster,
        recipe_valid: true,
        supports_in_place_endpoint_edit: true,
        supports_join_line_replace: true,
        is_closed: false,
        is_periodic: false,
        control_point_count: 4,
        start_point: [0.0, 0.0, 0.0],
        end_point: [0.005, 0.0, 0.0],
        layer_index,
    }
}

fn closed_curve_fact(id_byte: u8, name: &str, layer_index: u32) -> CurveOperandFactV1 {
    CurveOperandFactV1 {
        object_id: id(id_byte),
        revision: 1,
        name: name.to_owned(),
        geometry_kind: OperandGeometryKindV1::Curve,
        authority: CurveAuthorityV1::ExactPolylineMaster,
        recipe_valid: true,
        supports_in_place_endpoint_edit: true,
        supports_join_line_replace: true,
        is_closed: true,
        is_periodic: false,
        control_point_count: 4,
        start_point: [0.0, 0.0, 0.0],
        end_point: [0.0, 0.0, 0.0],
        layer_index,
    }
}

// ---------------------------------------------------------------------------
// Reference exact-polyline consumer & single-Undo document test harness
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
struct DocCurveObject {
    id: ObjectIdV1,
    revision: u64,
    name: String,
    layer_index: u32,
    geometry_kind: OperandGeometryKindV1,
    authority: CurveAuthorityV1,
    recipe_valid: bool,
    supports_in_place_endpoint_edit: bool,
    supports_join_line_replace: bool,
    is_closed: bool,
    is_periodic: bool,
    vertices: Vec<[f64; 3]>,
}

impl DocCurveObject {
    fn to_fact(&self) -> CurveOperandFactV1 {
        CurveOperandFactV1 {
            object_id: self.id,
            revision: self.revision,
            name: self.name.clone(),
            geometry_kind: self.geometry_kind,
            authority: self.authority,
            recipe_valid: self.recipe_valid,
            supports_in_place_endpoint_edit: self.supports_in_place_endpoint_edit,
            supports_join_line_replace: self.supports_join_line_replace,
            is_closed: self.is_closed,
            is_periodic: self.is_periodic,
            control_point_count: self.vertices.len() as u32,
            start_point: self.vertices.first().copied().unwrap_or([0.0; 3]),
            end_point: self.vertices.last().copied().unwrap_or([0.0; 3]),
            layer_index: self.layer_index,
        }
    }

    fn perimeter(&self) -> f64 {
        self.vertices
            .windows(2)
            .map(|w| {
                let dx = w[1][0] - w[0][0];
                let dy = w[1][1] - w[0][1];
                let dz = w[1][2] - w[0][2];
                (dx * dx + dy * dy + dz * dz).sqrt()
            })
            .sum()
    }
}

#[derive(Clone, Debug)]
struct UndoEntry {
    label: String,
    before_objects: BTreeMap<ObjectIdV1, DocCurveObject>,
    before_revision: u64,
    after_objects: BTreeMap<ObjectIdV1, DocCurveObject>,
    after_revision: u64,
}

#[derive(Clone, Debug)]
struct ReferenceDocument {
    revision: u64,
    next_fresh_id_seed: u64,
    objects: BTreeMap<ObjectIdV1, DocCurveObject>,
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
}

impl ReferenceDocument {
    fn new(revision: u64) -> Self {
        Self {
            revision,
            next_fresh_id_seed: 100,
            objects: BTreeMap::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    fn insert(&mut self, obj: DocCurveObject) {
        self.objects.insert(obj.id, obj);
    }

    fn allocate_fresh_id(&mut self, consumed_id: ObjectIdV1) -> ObjectIdV1 {
        loop {
            self.next_fresh_id_seed += 1;
            let mut out = [0u8; 16];
            out[..8].copy_from_slice(&self.next_fresh_id_seed.to_le_bytes());
            out[15] = 0xAA;
            if out != consumed_id && !self.objects.contains_key(&out) {
                return out;
            }
        }
    }

    fn live_facts(&self) -> Vec<CurveOperandFactV1> {
        self.objects.values().map(DocCurveObject::to_fact).collect()
    }

    /// Execute a claimed `CloseCrv` packet transactionally with preflight + rollback.
    /// `fail_on_op_index` simulates an exact kernel failure mid-batch (e.g. on the final item).
    fn apply_close_packet(
        &mut self,
        packet: &CloseCurvesPacketV1,
        fail_on_op_index: Option<usize>,
    ) -> Result<Vec<ObjectIdV1>, String> {
        let plan = preflight_close_packet(packet, self.revision, &self.live_facts())?;
        assert_eq!(
            plan.history_intent,
            HistoryIntentV1::ExistingSingleRecordOnApply
        );

        let baseline_objects = self.objects.clone();
        let baseline_revision = self.revision;
        let baseline_seed = self.next_fresh_id_seed;

        let mut result_ids = Vec::with_capacity(plan.actions.len());
        for (idx, (op, (_, layer, kind))) in plan
            .packet
            .operations
            .iter()
            .zip(plan.actions.iter())
            .enumerate()
        {
            if fail_on_op_index == Some(idx) {
                self.objects = baseline_objects;
                self.revision = baseline_revision;
                self.next_fresh_id_seed = baseline_seed;
                return Err(format!(
                    "kernel join/edit failed on final operand '{}'",
                    op.name()
                ));
            }
            match (op, kind) {
                (
                    CloseCurveOperationV1::MoveEndpoint { target_point, .. },
                    ConsumerActionKindV1::InPlaceMoveEndpoint {
                        retained_object_id,
                        control_point_index,
                        preserved_control_count,
                    },
                ) => {
                    let obj = self
                        .objects
                        .get_mut(retained_object_id)
                        .ok_or_else(|| "missing retained object".to_owned())?;
                    assert_eq!(obj.vertices.len() as u32, *preserved_control_count);
                    obj.vertices[*control_point_index as usize] = *target_point;
                    obj.is_closed = true;
                    obj.revision += 1;
                    result_ids.push(*retained_object_id);
                }
                (
                    CloseCurveOperationV1::AddLineAndJoin { line_end, .. },
                    ConsumerActionKindV1::ReplaceWithJoinedLine {
                        consumed_object_id,
                        requires_fresh_output_id,
                    },
                ) => {
                    assert!(*requires_fresh_output_id);
                    let mut old = self
                        .objects
                        .remove(consumed_object_id)
                        .ok_or_else(|| "missing consumed object".to_owned())?;
                    let fresh_id = self.allocate_fresh_id(*consumed_object_id);
                    old.vertices.push(*line_end);
                    let replaced = DocCurveObject {
                        id: fresh_id,
                        revision: self.revision + 1,
                        name: old.name,
                        layer_index: *layer,
                        geometry_kind: OperandGeometryKindV1::Curve,
                        authority: CurveAuthorityV1::ExactPolyCurveMaster,
                        recipe_valid: true,
                        supports_in_place_endpoint_edit: true,
                        supports_join_line_replace: true,
                        is_closed: true,
                        is_periodic: false,
                        vertices: old.vertices,
                    };
                    self.objects.insert(fresh_id, replaced);
                    result_ids.push(fresh_id);
                }
                _ => unreachable!("plan action matches op"),
            }
        }

        self.revision += 1;
        self.undo_stack.push(UndoEntry {
            label: "CloseCrv".to_owned(),
            before_objects: baseline_objects,
            before_revision: baseline_revision,
            after_objects: self.objects.clone(),
            after_revision: self.revision,
        });
        self.redo_stack.clear();
        Ok(result_ids)
    }

    fn undo(&mut self) -> bool {
        let Some(entry) = self.undo_stack.pop() else {
            return false;
        };
        assert_eq!(entry.label, "CloseCrv");
        self.objects = entry.before_objects.clone();
        self.revision = entry.before_revision;
        self.redo_stack.push(entry);
        true
    }

    fn redo(&mut self) -> bool {
        let Some(entry) = self.redo_stack.pop() else {
            return false;
        };
        self.objects = entry.after_objects.clone();
        self.revision = entry.after_revision;
        self.undo_stack.push(entry);
        true
    }
}

// ---------------------------------------------------------------------------
// 1. Literal Geometry Witnesses & Single-Undo / Redo Tests
// ---------------------------------------------------------------------------

#[test]
fn literal_witness_tolerance_001_wide_gap_yes_adds_closing_line_with_exact_perimeter() {
    let mut doc = ReferenceDocument::new(10);
    let curve_id = id(1);
    doc.insert(DocCurveObject {
        id: curve_id,
        revision: 1,
        name: "LShape".to_owned(),
        layer_index: 3,
        geometry_kind: OperandGeometryKindV1::Curve,
        authority: CurveAuthorityV1::ExactPolylineMaster,
        recipe_valid: true,
        supports_in_place_endpoint_edit: true,
        supports_join_line_replace: true,
        is_closed: false,
        is_periodic: false,
        vertices: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
    });
    assert!((doc.objects[&curve_id].perimeter() - 2.0).abs() < 1e-12);

    // Start interactive session without preselection to assert exact prompt/step transitions.
    let (session, reply) =
        CloseCurvesSession::new(doc.revision, CPlane::WORLD_TOP, "Millimeters", &[]).unwrap();
    assert_eq!(reply.transition, TransitionV1::Prompt);
    assert_eq!(
        reply.prompt,
        "Select open curves to close ( CloseWideGapsWithLine=Yes  Tolerance=0 ):"
    );

    let (session, reply) = session
        .feed(
            1,
            doc.revision,
            SessionInputV1::Text("Tolerance=0.01".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            &[],
        )
        .unwrap();
    assert_eq!(reply.transition, TransitionV1::Prompt);
    assert_eq!(reply.message, "Tolerance=0.01");
    assert_eq!(
        reply.prompt,
        "Select open curves to close ( CloseWideGapsWithLine=Yes  Tolerance=0.01 ):"
    );

    let facts = doc.live_facts();
    let (session, reply) = session
        .feed(
            2,
            doc.revision,
            SessionInputV1::Enter,
            CPlane::WORLD_TOP,
            "Millimeters",
            &facts,
        )
        .unwrap();
    assert_eq!(reply.transition, TransitionV1::Effect);
    let pending = reply.effect.expect("effect emitted");
    assert_eq!(pending.packet.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(
        pending.packet.family_id,
        FAMILY_DISCRIMINATOR_CLOSE_CURVES_V1
    );
    assert_eq!(
        pending.packet.op_discriminator,
        PacketOpDiscriminatorV1::AddLinesAndJoinOnly
    );
    assert!(pending.packet.close_wide_gaps_with_line);
    assert_eq!(pending.packet.tolerance, 0.01);
    assert_eq!(
        pending.packet.counts,
        OutcomeCountsV1 {
            added_segments: 1,
            moved_endpoints: 0,
            left_open: 0,
            not_curves: 0,
            already_closed: 0,
        }
    );
    assert_eq!(
        pending.packet.operations,
        vec![CloseCurveOperationV1::AddLineAndJoin {
            object_id: curve_id,
            object_revision: 1,
            name: "LShape".to_owned(),
            layer_index: 3,
            line_start: [1.0, 1.0, 0.0],
            line_end: [0.0, 0.0, 0.0],
            join_tolerance: 0.01,
            gap: 2.0_f64.sqrt(),
        }]
    );

    let (session, claimed) = session.claim(2, pending.id, doc.revision).unwrap();
    let result_ids = doc.apply_close_packet(&claimed.packet, None).unwrap();
    assert_eq!(result_ids.len(), 1);
    let fresh_id = result_ids[0];
    assert_ne!(fresh_id, curve_id);
    assert!(!doc.objects.contains_key(&curve_id));
    assert_eq!(doc.objects.len(), 1);
    let closed_obj = &doc.objects[&fresh_id];
    assert!(closed_obj.is_closed);
    assert_eq!(closed_obj.layer_index, 3);
    assert_eq!(
        closed_obj.vertices,
        vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 0.0, 0.0],
        ]
    );
    let expected_perimeter = 2.0 + 2.0_f64.sqrt();
    assert!(
        (closed_obj.perimeter() - expected_perimeter).abs() < 1e-12,
        "expected perimeter {expected_perimeter}, got {}",
        closed_obj.perimeter()
    );

    let (_session, done) = session
        .resolve(
            2,
            claimed.id,
            EffectOutcomeV1::Applied {
                revision: doc.revision,
                text: "LShape",
            },
        )
        .unwrap();
    assert_eq!(done.transition, TransitionV1::Done);
    assert_eq!(done.message, "Closed 1 by adding segments. (LShape)");
    assert_eq!(doc.undo_stack.len(), 1);

    // Undo restores exact original 3-vertex open curve, ID, and layer.
    assert!(doc.undo());
    assert!(doc.objects.contains_key(&curve_id));
    assert!(!doc.objects.contains_key(&fresh_id));
    assert!(!doc.objects[&curve_id].is_closed);
    assert_eq!(doc.objects[&curve_id].layer_index, 3);
    assert_eq!(
        doc.objects[&curve_id].vertices,
        vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]]
    );

    // Redo restores the exact same transaction result ID and closed perimeter.
    assert!(doc.redo());
    assert!(doc.objects.contains_key(&fresh_id));
    assert!((doc.objects[&fresh_id].perimeter() - expected_perimeter).abs() < 1e-12);
}

#[test]
fn literal_witness_tolerance_001_wide_gap_no_leaves_curve_open_and_history_unchanged() {
    let mut doc = ReferenceDocument::new(10);
    let curve_id = id(2);
    doc.insert(DocCurveObject {
        id: curve_id,
        revision: 1,
        name: "WideOpen".to_owned(),
        layer_index: 0,
        geometry_kind: OperandGeometryKindV1::Curve,
        authority: CurveAuthorityV1::ExactPolylineMaster,
        recipe_valid: true,
        supports_in_place_endpoint_edit: true,
        supports_join_line_replace: true,
        is_closed: false,
        is_periodic: false,
        vertices: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
    });

    let (session, _) =
        CloseCurvesSession::new(doc.revision, CPlane::WORLD_TOP, "Millimeters", &[]).unwrap();
    let (session, reply) = session
        .feed(
            1,
            doc.revision,
            SessionInputV1::Text("CloseWideGapsWithLine=No".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            &[],
        )
        .unwrap();
    assert_eq!(reply.message, "CloseWideGapsWithLine=No");
    let (session, reply) = session
        .feed(
            2,
            doc.revision,
            SessionInputV1::Text("Tolerance=0.01".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            &[],
        )
        .unwrap();
    assert_eq!(reply.message, "Tolerance=0.01");

    let facts = doc.live_facts();
    let (_session, reply) = session
        .feed(
            3,
            doc.revision,
            SessionInputV1::Enter,
            CPlane::WORLD_TOP,
            "Millimeters",
            &facts,
        )
        .unwrap();

    // Must emit NO geometry effect; wide-gap No leaves curve open and history unchanged.
    assert_eq!(
        reply.transition,
        TransitionV1::Done,
        "CloseWideGapsWithLine=No must not emit a geometry effect (got {:?})",
        reply.effect
    );
    assert!(reply.effect.is_none());
    assert_eq!(
        reply.message,
        "CloseCrv: no open curves closed (1 left open)"
    );
    assert_eq!(doc.revision, 10);
    assert!(doc.undo_stack.is_empty());
    assert!(!doc.objects[&curve_id].is_closed);
}

#[test]
fn literal_witness_tolerance_zero_moves_final_endpoint_preserving_control_count() {
    let mut doc = ReferenceDocument::new(20);
    let curve_id = id(3);
    doc.insert(DocCurveObject {
        id: curve_id,
        revision: 1,
        name: "MoveCurve".to_owned(),
        layer_index: 5,
        geometry_kind: OperandGeometryKindV1::Curve,
        authority: CurveAuthorityV1::ExactPolylineMaster,
        recipe_valid: true,
        supports_in_place_endpoint_edit: true,
        supports_join_line_replace: true,
        is_closed: false,
        is_periodic: false,
        vertices: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
    });

    // Preselected execution with default Tolerance=0.
    let (session, reply) = CloseCurvesSession::new(
        doc.revision,
        CPlane::WORLD_TOP,
        "Millimeters",
        &doc.live_facts(),
    )
    .unwrap();
    assert_eq!(reply.transition, TransitionV1::Effect);
    let pending = reply.effect.expect("effect emitted");
    assert_eq!(
        pending.packet.op_discriminator,
        PacketOpDiscriminatorV1::MoveEndpointsOnly
    );
    assert_eq!(pending.packet.tolerance, 0.0);
    assert_eq!(
        pending.packet.counts,
        OutcomeCountsV1 {
            added_segments: 0,
            moved_endpoints: 1,
            left_open: 0,
            not_curves: 0,
            already_closed: 0,
        }
    );
    assert_eq!(
        pending.packet.operations,
        vec![CloseCurveOperationV1::MoveEndpoint {
            object_id: curve_id,
            object_revision: 1,
            name: "MoveCurve".to_owned(),
            layer_index: 5,
            control_point_index: 2,
            preserved_control_count: 3,
            target_point: [0.0, 0.0, 0.0],
            original_end_point: [1.0, 1.0, 0.0],
            gap: 2.0_f64.sqrt(),
        }]
    );

    let (session, claimed) = session.claim(0, pending.id, doc.revision).unwrap();
    let result_ids = doc.apply_close_packet(&claimed.packet, None).unwrap();
    // In-place move retains original object ID and control count == 3.
    assert_eq!(result_ids, vec![curve_id]);
    let moved = &doc.objects[&curve_id];
    assert_eq!(moved.vertices.len(), 3);
    assert_eq!(moved.vertices[2], [0.0, 0.0, 0.0]);
    assert!(moved.is_closed);
    assert_eq!(moved.layer_index, 5);

    let (_session, done) = session
        .resolve(
            0,
            claimed.id,
            EffectOutcomeV1::Applied {
                revision: doc.revision,
                text: "",
            },
        )
        .unwrap();
    assert_eq!(done.transition, TransitionV1::Done);
    assert_eq!(done.message, "Closed 1 by moving endpoints.");

    assert!(doc.undo());
    assert_eq!(doc.objects[&curve_id].vertices[2], [1.0, 1.0, 0.0]);
    assert!(!doc.objects[&curve_id].is_closed);
}

#[test]
fn already_closed_curve_is_noop_with_zero_history() {
    let facts = [closed_curve_fact(4, "ClosedCircle", 0)];
    let (_session, reply) =
        CloseCurvesSession::new(5, CPlane::WORLD_TOP, "Millimeters", &facts).unwrap();
    assert_eq!(reply.transition, TransitionV1::Done);
    assert!(reply.effect.is_none());
    assert_eq!(
        reply.message,
        "CloseCrv: no open curves closed (1 already closed)"
    );
}

// ---------------------------------------------------------------------------
// 2. Mixed Batch, Manual Picks, Local Pick Undo, Option Rejection
// ---------------------------------------------------------------------------

#[test]
fn mixed_batch_orders_counts_and_local_pick_undo_only_changes_session_state() {
    let mut c_narrow = narrow_gap_curve_fact(11, "Narrow", 1);
    let c_wide = open_l_curve_fact(12, "Wide", 2);
    let c_closed = closed_curve_fact(13, "Already", 0);
    let non_curve = CurveOperandFactV1 {
        object_id: id(14),
        revision: 1,
        name: "Srf1".to_owned(),
        geometry_kind: OperandGeometryKindV1::Surface,
        authority: CurveAuthorityV1::ExactNurbsMaster,
        recipe_valid: true,
        supports_in_place_endpoint_edit: false,
        supports_join_line_replace: false,
        is_closed: false,
        is_periodic: false,
        control_point_count: 0,
        start_point: [0.0; 3],
        end_point: [0.0; 3],
        layer_index: 0,
    };
    c_narrow.revision = 4;

    let all = vec![c_narrow.clone(), c_wide.clone(), c_closed, non_curve];

    // Manual pick flow: set Tolerance=0.01, pick Narrow, pick Wide, UndoPick (drops Wide),
    // re-pick Wide, pick Already, pick Srf1, Enter.
    let (session, _) = CloseCurvesSession::new(10, CPlane::WORLD_TOP, "Millimeters", &[]).unwrap();
    let (session, _) = session
        .feed(
            1,
            10,
            SessionInputV1::Text("Tolerance".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            &[],
        )
        .unwrap();
    let (session, r) = session
        .feed(
            2,
            10,
            SessionInputV1::Text("-0.5".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            &[],
        )
        .unwrap();
    // Negative tolerance is refused without corrupting the option; Tolerance remains 0.
    assert_eq!(r.transition, TransitionV1::Prompt);
    assert!(r.message.contains("Tolerance"));
    assert_eq!(
        r.prompt,
        "Select open curves to close ( CloseWideGapsWithLine=Yes  Tolerance=0 ):"
    );
    let (session, _) = session
        .feed(
            3,
            10,
            SessionInputV1::Text("Tolerance".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            &[],
        )
        .unwrap();
    let (session, r_keep) = session
        .feed(
            4,
            10,
            SessionInputV1::Enter,
            CPlane::WORLD_TOP,
            "Millimeters",
            &[],
        )
        .unwrap();
    assert_eq!(r_keep.message, "Tolerance unchanged");
    assert!(r_keep.prompt.contains("Tolerance=0 "));

    let (session, _) = session
        .feed(
            5,
            10,
            SessionInputV1::Text("Tolerance=0.01".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            &[],
        )
        .unwrap();
    let (session, _) = session
        .feed(
            6,
            10,
            SessionInputV1::Text("Narrow".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            &all,
        )
        .unwrap();
    let (session, _) = session
        .feed(
            7,
            10,
            SessionInputV1::Text("Wide".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            &all,
        )
        .unwrap();
    // Local pick Undo drops "Wide" from session picks only; document revision stays 10.
    let (session, r_undo) = session
        .feed(
            8,
            10,
            SessionInputV1::UndoPick,
            CPlane::WORLD_TOP,
            "Millimeters",
            &[],
        )
        .unwrap();
    assert_eq!(r_undo.transition, TransitionV1::Prompt);
    assert_eq!(r_undo.revision, 10);
    assert!(r_undo.message.contains("1 remaining"));

    let (session, _) = session
        .feed(
            9,
            10,
            SessionInputV1::Text("Wide".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            &all,
        )
        .unwrap();
    let (session, _) = session
        .feed(
            10,
            10,
            SessionInputV1::Text("Already".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            &all,
        )
        .unwrap();
    let (session, _) = session
        .feed(
            11,
            10,
            SessionInputV1::Text("Srf1".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            &all,
        )
        .unwrap();
    let (session, r_eff) = session
        .feed(
            12,
            10,
            SessionInputV1::Enter,
            CPlane::WORLD_TOP,
            "Millimeters",
            &all,
        )
        .unwrap();
    assert_eq!(r_eff.transition, TransitionV1::Effect);
    let pending = r_eff.effect.unwrap();
    assert_eq!(
        pending.packet.op_discriminator,
        PacketOpDiscriminatorV1::MixedBatch
    );
    assert_eq!(
        pending.packet.counts,
        OutcomeCountsV1 {
            added_segments: 1,
            moved_endpoints: 1,
            left_open: 0,
            not_curves: 1,
            already_closed: 1,
        }
    );
    assert_eq!(
        format_outcome_message(&pending.packet.counts),
        "Closed 1 by adding segments and 1 by moving endpoints and 1 not a curve and 1 already closed."
    );
    let (session, _) = session.claim(12, pending.id, 10).unwrap();
    let (_, r_done) = session
        .resolve(
            12,
            pending.id,
            EffectOutcomeV1::Applied {
                revision: 11,
                text: "",
            },
        )
        .unwrap();
    assert_eq!(r_done.transition, TransitionV1::Done);
    assert!(r_done
        .message
        .starts_with("Closed 1 by adding segments and 1 by moving endpoints"));
}

// ---------------------------------------------------------------------------
// 3. Named Refusals & Multi-Item Consumer Preflight / Rollback Atomicity
// ---------------------------------------------------------------------------

#[test]
fn producer_refuses_display_proxy_and_unsupported_master_leaving_earlier_operands_untouched() {
    let c1 = narrow_gap_curve_fact(21, "GoodFirst", 0);
    let mut proxy = open_l_curve_fact(22, "TessellatedProxy", 0);
    proxy.geometry_kind = OperandGeometryKindV1::DisplayProxy;
    proxy.authority = CurveAuthorityV1::DisplayTrianglesOnly;

    let (_session, reply) =
        CloseCurvesSession::new(1, CPlane::WORLD_TOP, "Millimeters", &[c1.clone(), proxy]).unwrap();
    assert_eq!(reply.transition, TransitionV1::Failed);
    assert!(reply.effect.is_none());
    assert!(reply.message.contains("CloseCrv"));
    assert!(reply.message.contains("TessellatedProxy"));
    assert!(reply.message.contains("display proxy"));

    // Missing recipe on final curve is refused by name.
    let mut bad_recipe = open_l_curve_fact(23, "BrokenMaster", 0);
    bad_recipe.recipe_valid = false;
    let (_session, reply) = CloseCurvesSession::new(
        1,
        CPlane::WORLD_TOP,
        "Millimeters",
        &[c1.clone(), bad_recipe],
    )
    .unwrap();
    assert_eq!(reply.transition, TransitionV1::Failed);
    assert!(reply.effect.is_none());
    assert!(reply.message.contains("BrokenMaster"));

    // Unsupported periodic curve endpoint move is refused by name.
    let mut periodic = narrow_gap_curve_fact(24, "PeriodicCrv", 0);
    periodic.is_periodic = true;
    let (_session, reply) =
        CloseCurvesSession::new(1, CPlane::WORLD_TOP, "Millimeters", &[c1, periodic]).unwrap();
    assert_eq!(reply.transition, TransitionV1::Failed);
    assert!(reply.effect.is_none());
    assert!(reply.message.contains("PeriodicCrv"));
    assert!(reply.message.contains("periodic"));
}

#[test]
fn multi_item_consumer_preflight_and_rollback_preserve_earlier_operands_and_observer_edits() {
    let mut doc = ReferenceDocument::new(30);
    let c1_id = id(31);
    let c2_id = id(32);
    let c3_id = id(33);
    let observer_obj_id = id(34);

    doc.insert(DocCurveObject {
        id: c1_id,
        revision: 1,
        name: "FirstMove".to_owned(),
        layer_index: 1,
        geometry_kind: OperandGeometryKindV1::Curve,
        authority: CurveAuthorityV1::ExactNurbsMaster,
        recipe_valid: true,
        supports_in_place_endpoint_edit: true,
        supports_join_line_replace: true,
        is_closed: false,
        is_periodic: false,
        vertices: vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.002, 0.0, 0.0],
        ],
    });
    doc.insert(DocCurveObject {
        id: c2_id,
        revision: 1,
        name: "SecondLine".to_owned(),
        layer_index: 2,
        geometry_kind: OperandGeometryKindV1::Curve,
        authority: CurveAuthorityV1::ExactPolylineMaster,
        recipe_valid: true,
        supports_in_place_endpoint_edit: true,
        supports_join_line_replace: true,
        is_closed: false,
        is_periodic: false,
        vertices: vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 2.0, 0.0]],
    });
    doc.insert(DocCurveObject {
        id: c3_id,
        revision: 1,
        name: "FinalLine".to_owned(),
        layer_index: 3,
        geometry_kind: OperandGeometryKindV1::Curve,
        authority: CurveAuthorityV1::ExactPolylineMaster,
        recipe_valid: true,
        supports_in_place_endpoint_edit: true,
        supports_join_line_replace: true,
        is_closed: false,
        is_periodic: false,
        vertices: vec![[0.0, 0.0, 0.0], [3.0, 0.0, 0.0], [3.0, 3.0, 0.0]],
    });
    // Unrelated observer edit object already present in the document.
    doc.insert(DocCurveObject {
        id: observer_obj_id,
        revision: 7,
        name: "UnrelatedObserverCurve".to_owned(),
        layer_index: 9,
        geometry_kind: OperandGeometryKindV1::Curve,
        authority: CurveAuthorityV1::ExactNurbsMaster,
        recipe_valid: true,
        supports_in_place_endpoint_edit: true,
        supports_join_line_replace: true,
        is_closed: true,
        is_periodic: false,
        vertices: vec![[5.0, 0.0, 0.0], [6.0, 0.0, 0.0], [5.0, 0.0, 0.0]],
    });

    let batch_facts = vec![
        doc.objects[&c1_id].to_fact(),
        doc.objects[&c2_id].to_fact(),
        doc.objects[&c3_id].to_fact(),
    ];
    let (session, _) =
        CloseCurvesSession::new(doc.revision, CPlane::WORLD_TOP, "Millimeters", &[]).unwrap();
    let (session, _) = session
        .feed(
            1,
            doc.revision,
            SessionInputV1::Text("Tolerance=0.01".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            &[],
        )
        .unwrap();
    let (session, reply) = session
        .feed(
            2,
            doc.revision,
            SessionInputV1::Enter,
            CPlane::WORLD_TOP,
            "Millimeters",
            &batch_facts,
        )
        .unwrap();
    let pending = reply.effect.unwrap();
    let (session, claimed) = session.claim(2, pending.id, doc.revision).unwrap();

    // Case A: Mid-batch kernel failure on the FINAL operand (index 2) rolls back C1 & C2,
    // keeps unrelated observer object untouched, and records zero Undo history.
    let before_objects = doc.objects.clone();
    let err = doc
        .apply_close_packet(&claimed.packet, Some(2))
        .unwrap_err();
    assert!(err.contains("FinalLine"));
    assert_eq!(doc.objects, before_objects);
    assert_eq!(doc.revision, 30);
    assert!(doc.undo_stack.is_empty());
    assert_eq!(doc.objects[&observer_obj_id].revision, 7);

    // Resolve FAILED cleanly at the base revision.
    let (_session, failed_reply) = session
        .resolve(
            2,
            claimed.id,
            EffectOutcomeV1::Failed {
                revision: doc.revision,
                reason: &err,
            },
        )
        .unwrap();
    assert_eq!(failed_reply.transition, TransitionV1::Failed);
    assert!(failed_reply.message.contains("nothing changed"));

    // Case B: Stale name re-resolution prevention — even if a different object now has
    // name "FinalLine", preflight validates by stable `object_id`, never by name!
    let mut doc_rebound = doc.clone();
    doc_rebound.objects.remove(&c3_id);
    doc_rebound.insert(DocCurveObject {
        id: id(99), // different object ID with the same display name!
        revision: 1,
        name: "FinalLine".to_owned(),
        layer_index: 3,
        geometry_kind: OperandGeometryKindV1::Curve,
        authority: CurveAuthorityV1::ExactPolylineMaster,
        recipe_valid: true,
        supports_in_place_endpoint_edit: true,
        supports_join_line_replace: true,
        is_closed: false,
        is_periodic: false,
        vertices: vec![[0.0, 0.0, 0.0], [3.0, 0.0, 0.0], [3.0, 3.0, 0.0]],
    });
    let err = preflight_close_packet(
        &claimed.packet,
        doc_rebound.revision,
        &doc_rebound.live_facts(),
    )
    .unwrap_err();
    assert!(err.contains("stable identity"));
}

#[test]
fn non_curve_exact_object_refuses_in_consumer_preflight_and_reports_not_a_curve() {
    let non_curve = CurveOperandFactV1 {
        object_id: id(41),
        revision: 1,
        name: "BrepBox".to_owned(),
        geometry_kind: OperandGeometryKindV1::Solid,
        authority: CurveAuthorityV1::ExactNurbsMaster,
        recipe_valid: true,
        supports_in_place_endpoint_edit: false,
        supports_join_line_replace: false,
        is_closed: false,
        is_periodic: false,
        control_point_count: 0,
        start_point: [0.0; 3],
        end_point: [0.0; 3],
        layer_index: 0,
    };
    let (_session, reply) = CloseCurvesSession::new(
        1,
        CPlane::WORLD_TOP,
        "Millimeters",
        std::slice::from_ref(&non_curve),
    )
    .unwrap();
    assert_eq!(reply.transition, TransitionV1::Done);
    assert!(reply.effect.is_none());
    assert_eq!(
        reply.message,
        "CloseCrv: no open curves closed (1 not a curve)"
    );

    // If a packet somehow targeted an object that mutated into a non-curve, preflight refuses by name.
    let c1 = open_l_curve_fact(41, "BrepBox", 0);
    let (_s, r) = CloseCurvesSession::new(1, CPlane::WORLD_TOP, "Millimeters", &[c1]).unwrap();
    let packet = r.effect.unwrap().packet;
    let err = preflight_close_packet(&packet, 1, &[non_curve]).unwrap_err();
    assert!(err.contains("BrepBox"));
    assert!(err.contains("not a curve"));
}

// ---------------------------------------------------------------------------
// 4. C-ABI & Strict `MaybeUninit` FFI Soundness Tests
// ---------------------------------------------------------------------------

fn init_reply_out_uninit(
    prompt_buf: *mut u8,
    prompt_cap: usize,
    msg_buf: *mut u8,
    msg_cap: usize,
) -> MaybeUninit<CloseCurvesReplyRecord> {
    let mut rec = MaybeUninit::<CloseCurvesReplyRecord>::uninit();
    let ptr = rec.as_mut_ptr();
    unsafe {
        addr_of_mut!((*ptr).version).write(ABI_VERSION);
        addr_of_mut!((*ptr).size).write(size_of::<CloseCurvesReplyRecord>() as u32);
        addr_of_mut!((*ptr).prompt).write(prompt_buf);
        addr_of_mut!((*ptr).prompt_capacity).write(prompt_cap);
        addr_of_mut!((*ptr).message).write(msg_buf);
        addr_of_mut!((*ptr).message_capacity).write(msg_cap);
    }
    rec
}

fn c_operand(fact: &CurveOperandFactV1) -> CloseCurvesOperandRecord {
    let mut flags = 0u32;
    if fact.recipe_valid {
        flags |= OPERAND_FLAG_RECIPE_VALID;
    }
    if fact.supports_in_place_endpoint_edit {
        flags |= OPERAND_FLAG_SUPPORTS_ENDPOINT_EDIT;
    }
    if fact.supports_join_line_replace {
        flags |= OPERAND_FLAG_SUPPORTS_JOIN_LINE;
    }
    if fact.is_closed {
        flags |= OPERAND_FLAG_IS_CLOSED;
    }
    if fact.is_periodic {
        flags |= OPERAND_FLAG_IS_PERIODIC;
    }
    CloseCurvesOperandRecord {
        version: ABI_VERSION,
        size: size_of::<CloseCurvesOperandRecord>() as u32,
        reserved: 0,
        geometry_kind: fact.geometry_kind as u32,
        authority: fact.authority as u32,
        flags,
        control_point_count: fact.control_point_count,
        layer_index: fact.layer_index,
        revision: fact.revision,
        name_len: fact.name.len(),
        name: fact.name.as_ptr(),
        object_id: fact.object_id,
        start_point: fact.start_point,
        end_point: fact.end_point,
    }
}

fn c_context(unit: &[u8], ops: &[CloseCurvesOperandRecord]) -> CloseCurvesContextRecord {
    CloseCurvesContextRecord {
        version: ABI_VERSION,
        size: size_of::<CloseCurvesContextRecord>() as u32,
        reserved: 0,
        reserved2: 0,
        origin: [0.0; 3],
        xaxis: [1.0, 0.0, 0.0],
        yaxis: [0.0, 1.0, 0.0],
        zaxis: [0.0, 0.0, 1.0],
        model_unit: unit.as_ptr(),
        model_unit_len: unit.len(),
        operands: if ops.is_empty() { null() } else { ops.as_ptr() },
        operands_len: ops.len(),
    }
}

#[test]
fn c_abi_maybe_uninit_capacity_negotiation_and_idempotent_read_packet() {
    let _guard = C_ABI_TEST_LOCK.lock().unwrap();
    assert_eq!(close_curves_v1_abi_version(), ABI_VERSION);
    let before_count = close_curves_v1_session_count();

    let unit = b"Millimeters";
    let empty_ctx = c_context(unit, &[]);
    let cfg = CloseCurvesSessionConfig {
        version: ABI_VERSION,
        size: size_of::<CloseCurvesSessionConfig>() as u32,
        family_id: FAMILY_DISCRIMINATOR_CLOSE_CURVES_V1,
        reserved: 0,
        document_revision: 50,
        context: &empty_ctx,
    };

    // Pass MaybeUninit ReplyRecord with undersized prompt buffer -> CAPACITY, no session allocated!
    let mut small_prompt = [MaybeUninit::<u8>::uninit(); 4];
    let mut small_msg = [MaybeUninit::<u8>::uninit(); 4];
    let mut reply_uninit = init_reply_out_uninit(
        small_prompt.as_mut_ptr().cast::<u8>(),
        small_prompt.len(),
        small_msg.as_mut_ptr().cast::<u8>(),
        small_msg.len(),
    );
    let res = unsafe { close_curves_v1_session_create(&cfg, reply_uninit.as_mut_ptr()) };
    assert_eq!(res.status, CAPACITY);
    assert_eq!(res.session, CloseCurvesSessionHandle::default());
    assert_eq!(close_curves_v1_session_count(), before_count);
    let required_prompt = unsafe { (*reply_uninit.as_ptr()).prompt_len };
    assert!(required_prompt > 4);

    // Retry create with properly sized uninitialized buffers -> OK!
    let mut prompt_buf = vec![MaybeUninit::<u8>::uninit(); required_prompt];
    let mut msg_buf = vec![MaybeUninit::<u8>::uninit(); 256];
    let mut reply_uninit = init_reply_out_uninit(
        prompt_buf.as_mut_ptr().cast::<u8>(),
        prompt_buf.len(),
        msg_buf.as_mut_ptr().cast::<u8>(),
        msg_buf.len(),
    );
    let created = unsafe { close_curves_v1_session_create(&cfg, reply_uninit.as_mut_ptr()) };
    assert_eq!(created.status, OK);
    let handle = created.session;
    let reply = unsafe { reply_uninit.assume_init() };
    assert_eq!(reply.transition, TRANSITION_PROMPT);
    let prompt_str = std::str::from_utf8(unsafe {
        std::slice::from_raw_parts(prompt_buf.as_ptr().cast::<u8>(), reply.prompt_len)
    })
    .unwrap();
    assert_eq!(
        prompt_str,
        "Select open curves to close ( CloseWideGapsWithLine=Yes  Tolerance=0 ):"
    );

    // Feed Tolerance=0.01: first with Tolerance=0 buffer size -> CAPACITY without advancing request,
    // then retry same request=1 with 256-byte MaybeUninit buffer -> OK.
    let tol_text = b"Tolerance=0.01";
    let inp1 = CloseCurvesInputRecord {
        version: ABI_VERSION,
        size: size_of::<CloseCurvesInputRecord>() as u32,
        kind: INPUT_TEXT,
        reserved: 0,
        request: 1,
        document_revision: 50,
        text: tol_text.as_ptr(),
        text_len: tol_text.len(),
        context: &empty_ctx,
    };
    let mut reply_uninit = init_reply_out_uninit(
        prompt_buf.as_mut_ptr().cast::<u8>(),
        prompt_buf.len(),
        msg_buf.as_mut_ptr().cast::<u8>(),
        msg_buf.len(),
    );
    assert_eq!(
        unsafe { close_curves_v1_session_feed(handle, &inp1, reply_uninit.as_mut_ptr()) },
        CAPACITY
    );
    let req_prompt_2 = unsafe { (*reply_uninit.as_ptr()).prompt_len };
    let mut prompt_buf = vec![MaybeUninit::<u8>::uninit(); req_prompt_2.max(256)];
    let mut reply_uninit = init_reply_out_uninit(
        prompt_buf.as_mut_ptr().cast::<u8>(),
        prompt_buf.len(),
        msg_buf.as_mut_ptr().cast::<u8>(),
        msg_buf.len(),
    );
    assert_eq!(
        unsafe { close_curves_v1_session_feed(handle, &inp1, reply_uninit.as_mut_ptr()) },
        OK
    );

    // Feed Enter with two curves (one MoveEndpoint, one AddLineAndJoin) -> EFFECT.
    let f1 = narrow_gap_curve_fact(61, "C_Move", 2);
    let f2 = open_l_curve_fact(62, "C_Line", 7);
    let ops = [c_operand(&f1), c_operand(&f2)];
    let batch_ctx = c_context(unit, &ops);
    let inp2 = CloseCurvesInputRecord {
        version: ABI_VERSION,
        size: size_of::<CloseCurvesInputRecord>() as u32,
        kind: INPUT_ENTER,
        reserved: 0,
        request: 2,
        document_revision: 50,
        text: null(),
        text_len: 0,
        context: &batch_ctx,
    };
    let mut reply_uninit = init_reply_out_uninit(
        prompt_buf.as_mut_ptr().cast::<u8>(),
        prompt_buf.len(),
        msg_buf.as_mut_ptr().cast::<u8>(),
        msg_buf.len(),
    );
    assert_eq!(
        unsafe { close_curves_v1_session_feed(handle, &inp2, reply_uninit.as_mut_ptr()) },
        OK
    );
    let reply2 = unsafe { reply_uninit.assume_init() };
    assert_eq!(reply2.transition, TRANSITION_EFFECT);
    assert_eq!(reply2.effect_kind, EFFECT_CLOSE_CURVES_BATCH_V1);
    assert_eq!(reply2.effect, 1);
    assert_eq!(reply2.effect_revision, 50);

    // Claim via MaybeUninit<CloseCurvesClaimRecord>.
    let mut claim_uninit = MaybeUninit::<CloseCurvesClaimRecord>::uninit();
    let cp = claim_uninit.as_mut_ptr();
    unsafe {
        addr_of_mut!((*cp).version).write(ABI_VERSION);
        addr_of_mut!((*cp).size).write(size_of::<CloseCurvesClaimRecord>() as u32);
        addr_of_mut!((*cp).request).write(2);
        addr_of_mut!((*cp).effect).write(1);
        addr_of_mut!((*cp).document_revision).write(50);
        addr_of_mut!((*cp).reserved).write([0u8; 7]);
    }
    assert_eq!(unsafe { close_curves_v1_session_claim(handle, cp) }, OK);
    let claim = unsafe { claim_uninit.assume_init() };
    assert_eq!(claim.family_id, FAMILY_DISCRIMINATOR_CLOSE_CURVES_V1);
    assert_eq!(claim.effect_kind, EFFECT_CLOSE_CURVES_BATCH_V1);
    assert_eq!(claim.added_segments, 1);
    assert_eq!(claim.moved_endpoints, 1);
    assert_eq!(claim.operation_count, 2);
    assert_eq!(claim.tolerance, 0.01);
    assert_eq!(claim.close_wide_gaps_with_line, 1);

    // Duplicate claim must return DUPLICATE without mutating anything.
    assert_eq!(
        unsafe { close_curves_v1_session_claim(handle, cp) },
        DUPLICATE
    );

    // First read_packet with undersized capacity (1 op, 2 name bytes) -> CAPACITY!
    // Must leave buffers untouched and NOT consume/advance state.
    let mut ops_small = [MaybeUninit::<CloseCurvesOpRecord>::uninit(); 1];
    let mut names_small = [MaybeUninit::<u8>::uninit(); 2];
    let mut pkt_uninit = MaybeUninit::<CloseCurvesPacketHeader>::uninit();
    let pp = pkt_uninit.as_mut_ptr();
    unsafe {
        addr_of_mut!((*pp).version).write(ABI_VERSION);
        addr_of_mut!((*pp).size).write(size_of::<CloseCurvesPacketHeader>() as u32);
        addr_of_mut!((*pp).request).write(2);
        addr_of_mut!((*pp).effect).write(1);
        addr_of_mut!((*pp).reserved).write([0u8; 7]);
        addr_of_mut!((*pp).operations).write(ops_small.as_mut_ptr().cast());
        addr_of_mut!((*pp).operations_capacity).write(1);
        addr_of_mut!((*pp).names_buf).write(names_small.as_mut_ptr().cast());
        addr_of_mut!((*pp).names_capacity).write(2);
    }
    assert_eq!(
        unsafe { close_curves_v1_session_read_packet(handle, pp) },
        CAPACITY
    );
    let need_ops = unsafe { (*pp).operation_count as usize };
    let need_names = unsafe { (*pp).names_len };
    assert_eq!(need_ops, 2);
    assert_eq!(need_names, "C_MoveC_Line".len());
    assert_eq!(unsafe { (*pp).operations_written }, 0);

    // Retry read_packet with full MaybeUninit buffers -> OK!
    let mut ops_buf = vec![MaybeUninit::<CloseCurvesOpRecord>::uninit(); need_ops];
    let mut names_buf = vec![MaybeUninit::<u8>::uninit(); need_names];
    unsafe {
        addr_of_mut!((*pp).operations).write(ops_buf.as_mut_ptr().cast());
        addr_of_mut!((*pp).operations_capacity).write(need_ops);
        addr_of_mut!((*pp).names_buf).write(names_buf.as_mut_ptr().cast());
        addr_of_mut!((*pp).names_capacity).write(need_names);
    }
    assert_eq!(
        unsafe { close_curves_v1_session_read_packet(handle, pp) },
        OK
    );
    let pkt = unsafe { pkt_uninit.assume_init() };
    assert_eq!(pkt.op_discriminator, PACKET_OP_MIXED_BATCH);
    assert_eq!(pkt.operations_written, 2);
    let op0 = unsafe { ops_buf[0].assume_init() };
    let op1 = unsafe { ops_buf[1].assume_init() };
    assert_eq!(op0.op_kind, OP_KIND_MOVE_ENDPOINT);
    assert_eq!(op0.control_point_index, 3);
    assert_eq!(op0.preserved_control_count, 4);
    assert_eq!(op1.op_kind, OP_KIND_ADD_LINE_AND_JOIN);
    assert_eq!(op1.point_a, [1.0, 1.0, 0.0]);
    assert_eq!(op1.point_b, [0.0, 0.0, 0.0]);

    let names_slice =
        unsafe { std::slice::from_raw_parts(names_buf.as_ptr().cast::<u8>(), pkt.names_len) };
    assert_eq!(
        &names_slice[op0.name_offset as usize..(op0.name_offset + op0.name_len) as usize],
        b"C_Move"
    );
    assert_eq!(
        &names_slice[op1.name_offset as usize..(op1.name_offset + op1.name_len) as usize],
        b"C_Line"
    );

    // Resolve APPLIED -> DONE.
    let applied_text = b"C_Move, C_Line";
    let outcome = CloseCurvesOutcomeRecord {
        version: ABI_VERSION,
        size: size_of::<CloseCurvesOutcomeRecord>() as u32,
        outcome: OUTCOME_APPLIED,
        reserved: 0,
        request: 2,
        effect: 1,
        document_revision: 51,
        text: applied_text.as_ptr(),
        text_len: applied_text.len(),
    };
    let mut reply_uninit = init_reply_out_uninit(
        prompt_buf.as_mut_ptr().cast::<u8>(),
        prompt_buf.len(),
        msg_buf.as_mut_ptr().cast::<u8>(),
        msg_buf.len(),
    );
    assert_eq!(
        unsafe { close_curves_v1_session_resolve(handle, &outcome, reply_uninit.as_mut_ptr()) },
        OK
    );
    let final_reply = unsafe { reply_uninit.assume_init_ref() };
    assert_eq!(final_reply.transition, TRANSITION_DONE);
    assert_eq!(final_reply.document_revision, 51);

    // Post-finish calls fail closed with CLOSED.
    assert_eq!(
        unsafe { close_curves_v1_session_feed(handle, &inp2, reply_uninit.as_mut_ptr()) },
        CLOSED
    );
    assert_eq!(close_curves_v1_session_destroy(handle), OK);
    assert_eq!(close_curves_v1_session_destroy(handle), STALE);
    assert_eq!(close_curves_v1_session_count(), before_count);
}

#[test]
fn c_abi_rejects_null_unaligned_overlap_bad_headers_and_protocol_errors() {
    let _guard = C_ABI_TEST_LOCK.lock().unwrap();
    let unit = b"Millimeters";
    let empty_ctx = c_context(unit, &[]);
    let mut prompt_buf = [0u8; 256];
    let mut msg_buf = [0u8; 256];
    let mut reply_uninit = init_reply_out_uninit(
        prompt_buf.as_mut_ptr(),
        prompt_buf.len(),
        msg_buf.as_mut_ptr(),
        msg_buf.len(),
    );

    // Null config / null out_reply.
    let res_null = unsafe { close_curves_v1_session_create(null(), reply_uninit.as_mut_ptr()) };
    assert_eq!(res_null.status, MALFORMED);

    let cfg = CloseCurvesSessionConfig {
        version: ABI_VERSION,
        size: size_of::<CloseCurvesSessionConfig>() as u32,
        family_id: FAMILY_DISCRIMINATOR_CLOSE_CURVES_V1,
        reserved: 0,
        document_revision: 1,
        context: &empty_ctx,
    };
    let res_null_out = unsafe { close_curves_v1_session_create(&cfg, null_mut()) };
    assert_eq!(res_null_out.status, MALFORMED);

    // Wrong version and wrong size.
    let mut bad_ver = cfg;
    bad_ver.version = 99;
    assert_eq!(
        unsafe { close_curves_v1_session_create(&bad_ver, reply_uninit.as_mut_ptr()) }.status,
        VERSION_MISMATCH
    );
    let mut bad_size = cfg;
    bad_size.size = 4;
    assert_eq!(
        unsafe { close_curves_v1_session_create(&bad_size, reply_uninit.as_mut_ptr()) }.status,
        MALFORMED
    );

    // Unaligned output pointer (alignment > 1 for ReplyRecord): start from aligned backing storage.
    #[repr(C, align(16))]
    struct AlignedReplyStorage([u8; size_of::<CloseCurvesReplyRecord>() + 16]);
    let mut raw_bytes = AlignedReplyStorage([0u8; size_of::<CloseCurvesReplyRecord>() + 16]);
    let unaligned_ptr = unsafe { raw_bytes.0.as_mut_ptr().add(1) }.cast::<CloseCurvesReplyRecord>();
    assert_eq!(
        unsafe { close_curves_v1_session_create(&cfg, unaligned_ptr) }.status,
        MALFORMED
    );

    // Overlapping prompt and message buffers in ReplyRecord.
    let mut shared_buf = [0u8; 256];
    let mut overlap_reply = init_reply_out_uninit(
        shared_buf.as_mut_ptr(),
        128,
        unsafe { shared_buf.as_mut_ptr().add(64) },
        128,
    );
    assert_eq!(
        unsafe { close_curves_v1_session_create(&cfg, overlap_reply.as_mut_ptr()) }.status,
        MALFORMED
    );

    // Valid session to test feed/claim/resolve protocol errors and buffer overlaps.
    let created = unsafe { close_curves_v1_session_create(&cfg, reply_uninit.as_mut_ptr()) };
    assert_eq!(created.status, OK);
    let h = created.session;

    // Duplicate/out-of-order/stale revision checks.
    let f = open_l_curve_fact(70, "Curve70", 0);
    let ops = [c_operand(&f)];
    let batch_ctx = c_context(unit, &ops);
    let bad_rev_inp = CloseCurvesInputRecord {
        version: ABI_VERSION,
        size: size_of::<CloseCurvesInputRecord>() as u32,
        kind: INPUT_ENTER,
        reserved: 0,
        request: 1,
        document_revision: 0, // < 1
        text: null(),
        text_len: 0,
        context: &batch_ctx,
    };
    assert_eq!(
        unsafe { close_curves_v1_session_feed(h, &bad_rev_inp, reply_uninit.as_mut_ptr()) },
        STALE
    );

    // Input buffer overlapping output buffer is rejected as MALFORMED.
    let mut alias_buf = [0u8; 256];
    alias_buf[..14].copy_from_slice(b"Tolerance=0.01");
    let alias_inp = CloseCurvesInputRecord {
        version: ABI_VERSION,
        size: size_of::<CloseCurvesInputRecord>() as u32,
        kind: INPUT_TEXT,
        reserved: 0,
        request: 1,
        document_revision: 1,
        text: alias_buf.as_ptr(),
        text_len: 14,
        context: &empty_ctx,
    };
    let mut alias_reply =
        init_reply_out_uninit(alias_buf.as_mut_ptr(), 128, msg_buf.as_mut_ptr(), 128);
    assert_eq!(
        unsafe { close_curves_v1_session_feed(h, &alias_inp, alias_reply.as_mut_ptr()) },
        MALFORMED
    );

    // Valid feed request 1 -> Effect.
    let good_inp = CloseCurvesInputRecord {
        version: ABI_VERSION,
        size: size_of::<CloseCurvesInputRecord>() as u32,
        kind: INPUT_ENTER,
        reserved: 0,
        request: 1,
        document_revision: 1,
        text: null(),
        text_len: 0,
        context: &batch_ctx,
    };
    assert_eq!(
        unsafe { close_curves_v1_session_feed(h, &good_inp, reply_uninit.as_mut_ptr()) },
        OK
    );

    // Wait: first test INPUT_UNDO_PICK on a fresh session and OUTCOME_FAILED via C ABI too.
    let undo_sess = unsafe { close_curves_v1_session_create(&cfg, reply_uninit.as_mut_ptr()) };
    assert_eq!(undo_sess.status, OK);
    let pick_txt = b"Curve70";
    let pick_inp = CloseCurvesInputRecord {
        version: ABI_VERSION,
        size: size_of::<CloseCurvesInputRecord>() as u32,
        kind: INPUT_TEXT,
        reserved: 0,
        request: 1,
        document_revision: 1,
        text: pick_txt.as_ptr(),
        text_len: pick_txt.len(),
        context: &batch_ctx,
    };
    assert_eq!(
        unsafe {
            close_curves_v1_session_feed(undo_sess.session, &pick_inp, reply_uninit.as_mut_ptr())
        },
        OK
    );
    let undo_pick_inp = CloseCurvesInputRecord {
        version: ABI_VERSION,
        size: size_of::<CloseCurvesInputRecord>() as u32,
        kind: INPUT_UNDO_PICK,
        reserved: 0,
        request: 2,
        document_revision: 1,
        text: null(),
        text_len: 0,
        context: &empty_ctx,
    };
    assert_eq!(
        unsafe {
            close_curves_v1_session_feed(
                undo_sess.session,
                &undo_pick_inp,
                reply_uninit.as_mut_ptr(),
            )
        },
        OK
    );
    assert_eq!(
        unsafe { reply_uninit.assume_init_ref() }.transition,
        TRANSITION_PROMPT
    );
    let enter_empty = CloseCurvesInputRecord {
        request: 3,
        context: &empty_ctx,
        ..undo_pick_inp
    };
    let enter_empty = CloseCurvesInputRecord {
        kind: INPUT_ENTER,
        ..enter_empty
    };
    assert_eq!(
        unsafe {
            close_curves_v1_session_feed(undo_sess.session, &enter_empty, reply_uninit.as_mut_ptr())
        },
        OK
    );
    assert_eq!(
        unsafe { reply_uninit.assume_init_ref() }.transition,
        TRANSITION_CANCELLED
    );
    assert_eq!(close_curves_v1_session_destroy(undo_sess.session), OK);

    // Also test OUTCOME_FAILED via C ABI on a fresh session.
    let fail_sess = unsafe { close_curves_v1_session_create(&cfg, reply_uninit.as_mut_ptr()) };
    assert_eq!(fail_sess.status, OK);
    assert_eq!(
        unsafe {
            close_curves_v1_session_feed(fail_sess.session, &good_inp, reply_uninit.as_mut_ptr())
        },
        OK
    );
    let mut fc_uninit = MaybeUninit::<CloseCurvesClaimRecord>::uninit();
    let fcp = fc_uninit.as_mut_ptr();
    unsafe {
        addr_of_mut!((*fcp).version).write(ABI_VERSION);
        addr_of_mut!((*fcp).size).write(size_of::<CloseCurvesClaimRecord>() as u32);
        addr_of_mut!((*fcp).request).write(1);
        addr_of_mut!((*fcp).effect).write(1);
        addr_of_mut!((*fcp).document_revision).write(1);
        addr_of_mut!((*fcp).reserved).write([0u8; 7]);
    }
    assert_eq!(
        unsafe { close_curves_v1_session_claim(fail_sess.session, fcp) },
        OK
    );
    let mut f_ops = [MaybeUninit::<CloseCurvesOpRecord>::uninit(); 1];
    let mut f_names = [MaybeUninit::<u8>::uninit(); 32];
    let mut f_pkt = MaybeUninit::<CloseCurvesPacketHeader>::uninit();
    let fpp = f_pkt.as_mut_ptr();
    unsafe {
        addr_of_mut!((*fpp).version).write(ABI_VERSION);
        addr_of_mut!((*fpp).size).write(size_of::<CloseCurvesPacketHeader>() as u32);
        addr_of_mut!((*fpp).request).write(1);
        addr_of_mut!((*fpp).effect).write(1);
        addr_of_mut!((*fpp).reserved).write([0u8; 7]);
        addr_of_mut!((*fpp).operations).write(f_ops.as_mut_ptr().cast());
        addr_of_mut!((*fpp).operations_capacity).write(1);
        addr_of_mut!((*fpp).names_buf).write(f_names.as_mut_ptr().cast());
        addr_of_mut!((*fpp).names_capacity).write(32);
    }
    assert_eq!(
        unsafe { close_curves_v1_session_read_packet(fail_sess.session, fpp) },
        OK
    );
    assert_eq!(
        unsafe { f_pkt.assume_init_ref() }.op_discriminator,
        PACKET_OP_MOVE_ENDPOINTS_ONLY
    );
    let fail_reason = b"simulated failure";
    let fail_outcome = CloseCurvesOutcomeRecord {
        version: ABI_VERSION,
        size: size_of::<CloseCurvesOutcomeRecord>() as u32,
        outcome: OUTCOME_FAILED,
        reserved: 0,
        request: 1,
        effect: 1,
        document_revision: 1,
        text: fail_reason.as_ptr(),
        text_len: fail_reason.len(),
    };
    assert_eq!(
        unsafe {
            close_curves_v1_session_resolve(
                fail_sess.session,
                &fail_outcome,
                reply_uninit.as_mut_ptr(),
            )
        },
        OK
    );
    assert_eq!(
        unsafe { reply_uninit.assume_init_ref() }.transition,
        TRANSITION_FAILED
    );
    assert_eq!(close_curves_v1_session_destroy(fail_sess.session), OK);

    // Feed while effect pending -> BUSY.
    let inp2 = CloseCurvesInputRecord {
        request: 2,
        ..good_inp
    };
    assert_eq!(
        unsafe { close_curves_v1_session_feed(h, &inp2, reply_uninit.as_mut_ptr()) },
        BUSY
    );

    // Resolve before claim -> OUT_OF_ORDER.
    let out_cancel = CloseCurvesOutcomeRecord {
        version: ABI_VERSION,
        size: size_of::<CloseCurvesOutcomeRecord>() as u32,
        outcome: OUTCOME_CANCELLED,
        reserved: 0,
        request: 1,
        effect: 1,
        document_revision: 1,
        text: null(),
        text_len: 0,
    };
    assert_eq!(
        unsafe { close_curves_v1_session_resolve(h, &out_cancel, reply_uninit.as_mut_ptr()) },
        OUT_OF_ORDER
    );

    // Stale revision on claim -> STALE.
    let mut claim_rec = MaybeUninit::<CloseCurvesClaimRecord>::uninit();
    let cp = claim_rec.as_mut_ptr();
    unsafe {
        addr_of_mut!((*cp).version).write(ABI_VERSION);
        addr_of_mut!((*cp).size).write(size_of::<CloseCurvesClaimRecord>() as u32);
        addr_of_mut!((*cp).request).write(1);
        addr_of_mut!((*cp).effect).write(1);
        addr_of_mut!((*cp).document_revision).write(999);
        addr_of_mut!((*cp).reserved).write([0u8; 7]);
    }
    assert_eq!(unsafe { close_curves_v1_session_claim(h, cp) }, STALE);

    // Correct claim -> OK, then overlapping packet buffers -> MALFORMED, then resolve CANCELLED.
    unsafe { addr_of_mut!((*cp).document_revision).write(1) };
    assert_eq!(unsafe { close_curves_v1_session_claim(h, cp) }, OK);

    #[repr(C, align(16))]
    struct AlignedPacketStorage([u8; 512]);
    let mut shared_pkt_mem = AlignedPacketStorage([0u8; 512]);
    let mut pkt_hdr = MaybeUninit::<CloseCurvesPacketHeader>::uninit();
    let pp = pkt_hdr.as_mut_ptr();
    unsafe {
        addr_of_mut!((*pp).version).write(ABI_VERSION);
        addr_of_mut!((*pp).size).write(size_of::<CloseCurvesPacketHeader>() as u32);
        addr_of_mut!((*pp).request).write(1);
        addr_of_mut!((*pp).effect).write(1);
        addr_of_mut!((*pp).reserved).write([0u8; 7]);
        addr_of_mut!((*pp).operations).write(shared_pkt_mem.0.as_mut_ptr().cast());
        addr_of_mut!((*pp).operations_capacity).write(2);
        addr_of_mut!((*pp).names_buf).write(shared_pkt_mem.0.as_mut_ptr());
        addr_of_mut!((*pp).names_capacity).write(32);
    }
    assert_eq!(
        unsafe { close_curves_v1_session_read_packet(h, pp) },
        MALFORMED
    );

    assert_eq!(
        unsafe { close_curves_v1_session_resolve(h, &out_cancel, reply_uninit.as_mut_ptr()) },
        OK
    );
    let cancelled_reply = unsafe { reply_uninit.assume_init() };
    assert_eq!(cancelled_reply.transition, TRANSITION_CANCELLED);
    assert_eq!(close_curves_v1_session_destroy(h), OK);
}

#[test]
fn concurrent_sessions_are_independent_and_bounded() {
    let _guard = C_ABI_TEST_LOCK.lock().unwrap();
    let f1 = narrow_gap_curve_fact(81, "S1Curve", 0);
    let f2 = open_l_curve_fact(82, "S2Curve", 0);
    let (s1, _) = CloseCurvesSession::new(10, CPlane::WORLD_TOP, "Millimeters", &[]).unwrap();
    let (s2, _) = CloseCurvesSession::new(20, CPlane::WORLD_TOP, "Millimeters", &[]).unwrap();

    // s1 sets Tolerance=0.01, s2 leaves Tolerance=0.
    let (s1, _) = s1
        .feed(
            1,
            10,
            SessionInputV1::Text("Tolerance=0.01".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            &[],
        )
        .unwrap();
    let (s1, r1) = s1
        .feed(
            2,
            10,
            SessionInputV1::Enter,
            CPlane::WORLD_TOP,
            "Millimeters",
            &[f1],
        )
        .unwrap();
    let (s2, r2) = s2
        .feed(
            1,
            20,
            SessionInputV1::Enter,
            CPlane::WORLD_TOP,
            "Millimeters",
            &[f2],
        )
        .unwrap();

    assert_eq!(r1.effect.as_ref().unwrap().packet.tolerance, 0.01);
    assert_eq!(r2.effect.as_ref().unwrap().packet.tolerance, 0.0);
    assert_eq!(s1.revision(), 10);
    assert_eq!(s2.revision(), 20);

    // Duplicate/out-of-order/busy checks on Rust Session.
    assert_eq!(
        s1.feed(
            2,
            10,
            SessionInputV1::Cancel,
            CPlane::WORLD_TOP,
            "Millimeters",
            &[]
        )
        .unwrap_err(),
        SessionError::Duplicate
    );
    assert_eq!(
        s1.feed(
            3,
            10,
            SessionInputV1::Cancel,
            CPlane::WORLD_TOP,
            "Millimeters",
            &[]
        )
        .unwrap_err(),
        SessionError::Busy
    );
    assert_eq!(s2.claim(1, 1, 19).unwrap_err(), SessionError::Stale);

    // Verify descriptor and bounds constants, plus MAX_BATCH_ITEMS_V1 limit enforcement.
    let desc = close_curves_descriptor();
    assert_eq!(desc.name, "CloseCrv");
    assert_eq!(desc.options.len(), 2);
    assert_eq!(MAX_BATCH_ITEMS_V1, 65_536);
    assert_eq!(MAX_SESSIONS_V1, 64);
    let oversized: Vec<CurveOperandFactV1> = (0..=MAX_BATCH_ITEMS_V1)
        .map(|i| {
            let mut oid = [0u8; 16];
            oid[..8].copy_from_slice(&(i as u64 + 1).to_le_bytes());
            CurveOperandFactV1 {
                object_id: oid,
                ..open_l_curve_fact(1, &format!("C{i}"), 0)
            }
        })
        .collect();
    assert_eq!(
        CloseCurvesSession::new(1, CPlane::WORLD_TOP, "Millimeters", &oversized).unwrap_err(),
        SessionError::Limit
    );

    // Packet validation catches tampered discriminators, policy mismatches, counter overflow,
    // non-finite tolerance, and zero effect_id.
    let mut pkt = r1.effect.unwrap().packet;
    assert!(pkt.validate().is_ok());
    pkt.op_discriminator = PacketOpDiscriminatorV1::AddLinesAndJoinOnly;
    assert_eq!(pkt.validate().unwrap_err(), SessionError::Malformed);
    pkt.op_discriminator = PacketOpDiscriminatorV1::MoveEndpointsOnly;
    pkt.counts.left_open = MAX_BATCH_ITEMS_V1 as u32;
    assert_eq!(pkt.validate().unwrap_err(), SessionError::Limit);
    pkt.counts.left_open = 0;
    pkt.tolerance = f64::NAN;
    assert_eq!(pkt.validate().unwrap_err(), SessionError::Malformed);
    pkt.tolerance = 0.01;
    pkt.effect_id = 0;
    assert_eq!(pkt.validate().unwrap_err(), SessionError::Malformed);

    // Policy-tampering check on AddLineAndJoin packet.
    let mut line_pkt = r2.effect.unwrap().packet;
    assert!(line_pkt.validate().is_ok());
    // Set Tolerance=0.01 on a wide-gap line packet, then flip close_wide_gaps_with_line=false.
    let (s_line, _) = CloseCurvesSession::new(1, CPlane::WORLD_TOP, "Millimeters", &[]).unwrap();
    let (s_line, _) = s_line
        .feed(
            1,
            1,
            SessionInputV1::Text("Tolerance=0.01".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            &[],
        )
        .unwrap();
    let (_s_line, r_line) = s_line
        .feed(
            2,
            1,
            SessionInputV1::Enter,
            CPlane::WORLD_TOP,
            "Millimeters",
            &[open_l_curve_fact(83, "TamperLine", 0)],
        )
        .unwrap();
    line_pkt = r_line.effect.unwrap().packet;
    assert!(line_pkt.validate().is_ok());
    line_pkt.close_wide_gaps_with_line = false;
    assert_eq!(line_pkt.validate().unwrap_err(), SessionError::Malformed);

    // Establish empty registry under test lock, require all MAX_SESSIONS_V1 to succeed, then LIMIT.
    assert_eq!(close_curves_v1_session_count(), 0);
    let mut handles = Vec::new();
    let mut p = [0u8; 256];
    let mut m = [0u8; 256];
    let mut r = init_reply_out_uninit(p.as_mut_ptr(), p.len(), m.as_mut_ptr(), m.len());
    let unit = b"Millimeters";
    let ctx = c_context(unit, &[]);
    let cfg = CloseCurvesSessionConfig {
        version: ABI_VERSION,
        size: size_of::<CloseCurvesSessionConfig>() as u32,
        family_id: FAMILY_DISCRIMINATOR_CLOSE_CURVES_V1,
        reserved: 0,
        document_revision: 1,
        context: &ctx,
    };
    for _ in 0..MAX_SESSIONS_V1 {
        let res = unsafe { close_curves_v1_session_create(&cfg, r.as_mut_ptr()) };
        assert_eq!(res.status, OK);
        handles.push(res.session);
    }
    assert_eq!(close_curves_v1_session_count(), MAX_SESSIONS_V1 as u32);
    let overflow = unsafe { close_curves_v1_session_create(&cfg, r.as_mut_ptr()) };
    assert_eq!(overflow.status, LIMIT);
    let cancel_inp = CloseCurvesInputRecord {
        version: ABI_VERSION,
        size: size_of::<CloseCurvesInputRecord>() as u32,
        kind: INPUT_CANCEL,
        reserved: 0,
        request: 1,
        document_revision: 1,
        text: null(),
        text_len: 0,
        context: &ctx,
    };
    if let Some(&first_h) = handles.first() {
        assert_eq!(
            unsafe { close_curves_v1_session_feed(first_h, &cancel_inp, r.as_mut_ptr()) },
            OK
        );
        let rep = unsafe { r.assume_init() };
        assert_eq!(rep.transition, TRANSITION_CANCELLED);
    }
    for h in handles {
        assert_eq!(close_curves_v1_session_destroy(h), OK);
    }
}

#[test]
fn manual_pick_never_rebinds_by_name_and_scaled_distance_avoids_underflow() {
    // Scenario 1: Manual pick of curve A named "Wide" at revision 10; at revision 11 A is
    // deleted and a DIFFERENT curve B is named "Wide". Session must reject instead of editing B.
    let a = open_l_curve_fact(91, "Wide", 0);
    let mut b = open_l_curve_fact(92, "Wide", 0);
    b.revision = 11;
    let (s, _) = CloseCurvesSession::new(10, CPlane::WORLD_TOP, "Millimeters", &[]).unwrap();
    let (s, r) = s
        .feed(
            1,
            10,
            SessionInputV1::Text("Wide".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            std::slice::from_ref(&a),
        )
        .unwrap();
    assert_eq!(r.transition, TransitionV1::Prompt);
    let (_s, refused) = s
        .feed(
            2,
            11,
            SessionInputV1::Enter,
            CPlane::WORLD_TOP,
            "Millimeters",
            &[b],
        )
        .unwrap();
    assert_eq!(refused.transition, TransitionV1::Failed);
    assert!(refused.effect.is_none());
    assert!(refused.message.contains("Wide"));

    // Control: when A remains present at its picked identity & revision, Enter emits Effect for A.
    let (_s, ok_reply) = s
        .feed(
            2,
            10,
            SessionInputV1::Enter,
            CPlane::WORLD_TOP,
            "Millimeters",
            &[a],
        )
        .unwrap();
    assert_eq!(ok_reply.transition, TransitionV1::Effect);
    assert_eq!(
        ok_reply.effect.unwrap().packet.operations[0].object_id(),
        id(91)
    );

    // Scenario 2: Scaled distance avoids underflow (gap 2e-200 > tol 1e-200 with No stays open)
    // and avoids spurious overflow on 1e200.
    let mut tiny_gap = narrow_gap_curve_fact(93, "TinyGap", 0);
    tiny_gap.end_point = [2e-200, 0.0, 0.0];
    let (s_tiny, _) = CloseCurvesSession::new(1, CPlane::WORLD_TOP, "Millimeters", &[]).unwrap();
    let (s_tiny, _) = s_tiny
        .feed(
            1,
            1,
            SessionInputV1::Text("CloseWideGapsWithLine=No".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            &[],
        )
        .unwrap();
    let (s_tiny, _) = s_tiny
        .feed(
            2,
            1,
            SessionInputV1::Text("Tolerance=1e-200".into()),
            CPlane::WORLD_TOP,
            "Millimeters",
            &[],
        )
        .unwrap();
    let (_s_tiny, r_tiny) = s_tiny
        .feed(
            3,
            1,
            SessionInputV1::Enter,
            CPlane::WORLD_TOP,
            "Millimeters",
            &[tiny_gap],
        )
        .unwrap();
    assert_eq!(r_tiny.transition, TransitionV1::Done);
    assert_eq!(
        r_tiny.message,
        "CloseCrv: no open curves closed (1 left open)"
    );

    let mut huge_gap = open_l_curve_fact(94, "HugeGap", 0);
    huge_gap.end_point = [1e200, 0.0, 0.0];
    let (_s_huge, r_huge) =
        CloseCurvesSession::new(1, CPlane::WORLD_TOP, "Millimeters", &[huge_gap]).unwrap();
    assert_eq!(r_huge.transition, TransitionV1::Effect);

    // Scenario 3: 4,096-byte operand name preflight refusal stays <= MAX_TEXT_BYTES_V1 and
    // acknowledges cleanly via EffectOutcomeV1::Failed.
    let max_name = "N".repeat(4096);
    let long_curve = open_l_curve_fact(95, &max_name, 0);
    let (s_long, r_long) =
        CloseCurvesSession::new(1, CPlane::WORLD_TOP, "Millimeters", &[long_curve]).unwrap();
    let pend = r_long.effect.unwrap();
    let (s_long, _) = s_long.claim(0, pend.id, 1).unwrap();
    let err = preflight_close_packet(&pend.packet, 2, &[]).unwrap_err();
    assert!(err.len() <= 4096);
    let (_s_long, r_fail) = s_long
        .resolve(
            0,
            pend.id,
            EffectOutcomeV1::Failed {
                revision: 1,
                reason: &err,
            },
        )
        .unwrap();
    assert_eq!(r_fail.transition, TransitionV1::Failed);
}
