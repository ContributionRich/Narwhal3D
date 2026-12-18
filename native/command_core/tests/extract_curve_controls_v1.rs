//! Integration tests for `extract_curve_controls_v1` (#698).
//!
//! Drives the real callable V1 session producer, version=1/size-tagged packet
//! wire encoding, C-ABI `MaybeUninit` entry points, and concrete consumer
//! preflight/rollback contract.

use narwhal_command_core::extract_curve_controls_v1::*;
use narwhal_command_core::protocol::Context;
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::FRAC_1_SQRT_2;
use std::mem::MaybeUninit;

const DOC_ID: DocumentIdV1 = [0x6E; 16];
const DOC_OTHER: DocumentIdV1 = [0x7F; 16];
const CRV_A_ID: ObjectIdV1 = [0xA1; 16];
const CRV_B_ID: ObjectIdV1 = [0xB2; 16];
const OBSERVER_OBJ_ID: ObjectIdV1 = [0xE9; 16];

fn oid(tag: u8) -> ObjectIdV1 {
    [tag; 16]
}

fn default_ctx<'a>(selection: &'a [String]) -> Context<'a> {
    Context {
        model_unit: "Millimeters",
        selection,
        ..Context::default()
    }
}

fn quadratic_nonrational_curve(
    name: &str,
    id: ObjectIdV1,
    source_layer: u32,
) -> AuthoritativeCurveControlNetV1 {
    AuthoritativeCurveControlNetV1 {
        object_id: id,
        revision: 11,
        name: name.into(),
        source_layer,
        curve_kind: CurveKindV1::Nurbs,
        degree: 2,
        is_rational: false,
        has_master: false,
        has_authoritative_control_net: true,
        coord_kind: ControlCoordKindV1::Homogeneous4d,
        controls: vec![
            [0.0, 0.0, 0.0, 1.0],
            [1.0, 3.0, 0.0, 1.0],
            [4.0, 0.0, 0.0, 1.0],
        ],
        knots: vec![0.0, 0.0, 1.0, 1.0],
    }
}

#[derive(Clone, Debug, PartialEq)]
struct StoredPoint {
    id: ObjectIdV1,
    position: [f64; 3],
    layer: u32,
}

#[derive(Clone, Debug, PartialEq)]
struct StoredCurve {
    id: ObjectIdV1,
    revision: u64,
    layer: u32,
    controls: Vec<[f64; 4]>,
    knots: Vec<f64>,
}

/// Concrete in-memory exact document target exercising preflight, fresh IDs,
/// source-curve immutability, rollback on final allocation failure, and
/// preservation of unrelated observer edits.
struct MockExactDocument {
    document_id: DocumentIdV1,
    revision: u64,
    valid_layers: BTreeSet<u32>,
    curves: BTreeMap<ObjectIdV1, StoredCurve>,
    points: BTreeMap<ObjectIdV1, StoredPoint>,
    observer_notes: Vec<String>,
    next_id_byte: u8,
    fail_on_allocation_ordinal: Option<usize>,
    mutate_curve_rev_on_alloc_ordinal: Option<usize>,
    remove_layer_on_alloc_ordinal: Option<(usize, u32)>,
    fail_rollback: bool,
    fail_on_commit: bool,
    alloc_attempts: usize,
}

impl MockExactDocument {
    fn new(document_id: DocumentIdV1, revision: u64, layers: &[u32]) -> Self {
        Self {
            document_id,
            revision,
            valid_layers: layers.iter().copied().collect(),
            curves: BTreeMap::new(),
            points: BTreeMap::new(),
            observer_notes: vec!["observer_initial".into()],
            next_id_byte: 0x30,
            fail_on_allocation_ordinal: None,
            mutate_curve_rev_on_alloc_ordinal: None,
            remove_layer_on_alloc_ordinal: None,
            fail_rollback: false,
            fail_on_commit: false,
            alloc_attempts: 0,
        }
    }

    fn insert_curve(&mut self, curve: &AuthoritativeCurveControlNetV1) {
        self.curves.insert(
            curve.object_id,
            StoredCurve {
                id: curve.object_id,
                revision: curve.revision,
                layer: curve.source_layer,
                controls: curve.controls.clone(),
                knots: curve.knots.clone(),
            },
        );
    }
}

impl PointBatchTargetV1 for MockExactDocument {
    fn document_id(&self) -> DocumentIdV1 {
        self.document_id
    }

    fn document_revision(&self) -> u64 {
        self.revision
    }

    fn verify_source_curve(
        &self,
        object_id: ObjectIdV1,
        expected_revision: u64,
    ) -> Result<(), String> {
        let Some(curve) = self.curves.get(&object_id) else {
            return Err("ExtractPt: source curve ID no longer exists".into());
        };
        if curve.revision != expected_revision {
            return Err("ExtractPt: source curve revision is stale".into());
        }
        Ok(())
    }

    fn layer_exists(&self, layer_index: u32) -> bool {
        self.valid_layers.contains(&layer_index)
    }

    fn preflight_point(&self, position: [f64; 3], _layer_index: u32) -> Result<(), String> {
        if !position.iter().all(|v| v.is_finite()) {
            return Err("ExtractPt: non-finite point coordinate".into());
        }
        Ok(())
    }

    fn allocate_point(
        &mut self,
        position: [f64; 3],
        layer_index: u32,
    ) -> Result<ObjectIdV1, String> {
        self.alloc_attempts += 1;
        if self.mutate_curve_rev_on_alloc_ordinal == Some(self.alloc_attempts) {
            for curve in self.curves.values_mut() {
                curve.revision += 1;
            }
        }
        if let Some((ord, rm_layer)) = self.remove_layer_on_alloc_ordinal {
            if ord == self.alloc_attempts {
                self.valid_layers.remove(&rm_layer);
            }
        }
        if self.fail_on_allocation_ordinal == Some(self.alloc_attempts) {
            return Err(format!(
                "ExtractPt: simulated failure on point allocation {}",
                self.alloc_attempts
            ));
        }
        let id = oid(self.next_id_byte);
        self.next_id_byte = self.next_id_byte.wrapping_add(1);
        self.points.insert(
            id,
            StoredPoint {
                id,
                position,
                layer: layer_index,
            },
        );
        Ok(id)
    }

    fn rollback_allocated_point(&mut self, id: ObjectIdV1) -> Result<(), String> {
        if self.fail_rollback {
            return Err(format!("simulated rollback failure for {id:?}"));
        }
        self.points
            .remove(&id)
            .map(|_| ())
            .ok_or_else(|| "missing point during rollback".to_owned())
    }

    fn commit_batch_revision(
        &mut self,
        expected_inputs: &[SourceCurveSummaryV1],
        created_ids: &[ObjectIdV1],
    ) -> Result<u64, String> {
        for inp in expected_inputs {
            self.verify_source_curve(inp.object_id, inp.revision)?;
        }
        for id in created_ids {
            let Some(pt) = self.points.get(id) else {
                return Err("ExtractPt: allocated point missing before commit".into());
            };
            if !self.layer_exists(pt.layer) {
                return Err(format!(
                    "ExtractPt: destination layer {} was removed before commit",
                    pt.layer
                ));
            }
        }
        if self.fail_on_commit {
            return Err("ExtractPt: simulated commit failure".into());
        }
        self.revision += 1;
        Ok(self.revision)
    }
}

fn begin_default(
    session_id: u64,
    rev: u64,
    current_layer: u32,
    selection: &[String],
) -> (Session, StepV1) {
    Session::begin(
        SessionBeginV1 {
            schema_version: SCHEMA_VERSION_V1,
            session_id,
            document_id: DOC_ID,
            document_revision: rev,
            current_layer,
            output_layer_override: None,
        },
        &default_ctx(selection),
    )
    .expect("begin session")
}

#[test]
fn quadratic_nonrational_witness_layer_selection_prompts_and_source_immutability() {
    // Source layer 7, current layer 3.
    let curve = quadratic_nonrational_curve("QuadCrv", CRV_A_ID, 7);
    let orig_controls = curve.controls.clone();
    let orig_knots = curve.knots.clone();

    // 1. OutputLayer=Input -> every result point must be placed on source layer 7.
    let (s, step1) = begin_default(101, 5, 3, &[]);
    assert_eq!(step1.transition, TransitionV1::Prompt);
    assert_eq!(
        step1.prompt,
        "Select curves, surfaces, or meshes ( OutputLayer=Current ):"
    );
    assert_eq!(s.output_layer(), OutputLayerV1::Current);

    // Interactive option sub-prompt round-trip: OutputLayer -> Input.
    let (s, step2) = s
        .feed_input(
            FeedInputV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 2,
                document_revision: 5,
                kind: FeedInputKindV1::Text("OutputLayer".into()),
            },
            &default_ctx(&[]),
        )
        .expect("open OutputLayer sub-prompt");
    assert_eq!(step2.transition, TransitionV1::Prompt);
    assert!(
        step2.prompt.contains("OutputLayer")
            && step2.prompt.contains("Current")
            && step2.prompt.contains("Input"),
        "unexpected OutputLayer sub-prompt: {}",
        step2.prompt
    );

    let (s, step3) = s
        .feed_input(
            FeedInputV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 3,
                document_revision: 5,
                kind: FeedInputKindV1::Text("Input".into()),
            },
            &default_ctx(&[]),
        )
        .expect("set OutputLayer=Input");
    assert_eq!(step3.transition, TransitionV1::Prompt);
    assert_eq!(step3.message, "OutputLayer=Input");
    assert_eq!(
        step3.prompt,
        "Select curves, surfaces, or meshes ( OutputLayer=Input ):"
    );
    assert_eq!(s.output_layer(), OutputLayerV1::Input);

    // Add curve name, then Enter to confirm selection.
    let (s, step4) = s
        .feed_input(
            FeedInputV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 4,
                document_revision: 5,
                kind: FeedInputKindV1::Text("QuadCrv".into()),
            },
            &default_ctx(&[]),
        )
        .expect("add QuadCrv");
    assert_eq!(step4.transition, TransitionV1::Prompt);
    assert_eq!(
        step4.message,
        "QuadCrv added (1 so far) -- press Enter when done"
    );

    let (s, step5) = s
        .feed_input(
            FeedInputV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 5,
                document_revision: 5,
                kind: FeedInputKindV1::Enter,
            },
            &default_ctx(&[]),
        )
        .expect("confirm QuadCrv");
    assert_eq!(step5.transition, TransitionV1::Prompt);
    assert_eq!(s.state_kind(), SessionStateKindV1::AwaitingOperands);
    assert_eq!(s.selected_names(), &["QuadCrv".to_string()]);

    let (s, step6) = s
        .feed_operands(OperandBatchV1 {
            schema_version: SCHEMA_VERSION_V1,
            request_id: 6,
            document_revision: 5,
            current_layer: 3,
            operands: vec![OperandFactV1::Curve(curve.clone())],
        })
        .expect("feed curve operand");
    assert_eq!(step6.transition, TransitionV1::Effect);
    let effect_id = step6.effect_id.expect("effect_id");
    assert_eq!(step6.effect_revision, Some(5));

    // Serialization before/after claim must be idempotent and not consume the effect.
    let wire_before = s
        .serialize_packet(6, effect_id)
        .expect("serialize before claim");
    let (s, claimed_pkt) = s.claim(6, effect_id, 5).expect("claim packet");
    let wire_after = s
        .serialize_packet(6, effect_id)
        .expect("serialize after claim");
    assert_eq!(wire_before, wire_after);

    let decoded = ExtractCurveControlsPacketV1::decode_bytes(&wire_after).expect("decode wire");
    assert_eq!(decoded, claimed_pkt);
    assert_eq!(claimed_pkt.version, 1);
    assert_eq!(claimed_pkt.family, PACKET_FAMILY_EXTRACT_CURVE_CONTROLS_V1);
    assert_eq!(claimed_pkt.operation, PACKET_OP_CREATE_CONTROL_POINTS_V1);
    assert_eq!(claimed_pkt.output_layer, OutputLayerV1::Input);
    assert_eq!(claimed_pkt.current_layer, 3);
    assert_eq!(claimed_pkt.ordered_inputs.len(), 1);
    assert_eq!(claimed_pkt.planned_points.len(), 3);

    // Independent geometry witness: controls (0,0,0), (1,3,0), (4,0,0), NOT curve midpoint (1.5,1.5,0)!
    let positions: Vec<[f64; 3]> = claimed_pkt
        .planned_points
        .iter()
        .map(|p| p.position)
        .collect();
    assert_eq!(
        positions,
        vec![[0.0, 0.0, 0.0], [1.0, 3.0, 0.0], [4.0, 0.0, 0.0]]
    );
    assert_ne!(positions[1], [1.5, 1.5, 0.0]);

    // Source layer 7 assertion (targeted by the mandatory producer mutant).
    for pt in &claimed_pkt.planned_points {
        assert_eq!(
            pt.layer_index, 7,
            "OutputLayer=Input must assign source layer 7 to every planned point"
        );
    }

    let mut doc = MockExactDocument::new(DOC_ID, 5, &[3, 7]);
    doc.insert_curve(&curve);
    let outcome = execute_packet_with_target(&claimed_pkt, &mut doc).expect("execute batch");
    assert_eq!(outcome.new_revision, 6);
    assert_eq!(outcome.created_ids.len(), 3);
    assert_eq!(
        outcome.message,
        "ExtractPt: created 3 point object(s) for 1 object(s)"
    );
    for id in &outcome.created_ids {
        assert_ne!(
            *id, CRV_A_ID,
            "fresh output IDs must differ from source curve ID"
        );
        assert_eq!(doc.points[id].layer, 7);
    }
    // Source curve ID, knots, and weights remain untouched.
    let stored = &doc.curves[&CRV_A_ID];
    assert_eq!(stored.id, CRV_A_ID);
    assert_eq!(stored.controls, orig_controls);
    assert_eq!(stored.knots, orig_knots);

    let (s, done) = s
        .resolve(EffectAckV1 {
            schema_version: SCHEMA_VERSION_V1,
            request_id: 6,
            effect_id,
            outcome: EffectOutcomeV1::Applied {
                revision: outcome.new_revision,
                message: outcome.message.clone(),
            },
        })
        .expect("resolve applied");
    assert_eq!(done.transition, TransitionV1::Done);
    assert_eq!(done.document_revision, 6);
    assert!(s.is_closed());

    // 2. OutputLayer=Current (default) -> every result point must be placed on current layer 3.
    let sel = vec!["QuadCrv".to_string()];
    let (s2, pre_step) = begin_default(102, 10, 3, &sel);
    assert_eq!(pre_step.transition, TransitionV1::Prompt);
    assert_eq!(s2.state_kind(), SessionStateKindV1::AwaitingOperands);
    let (s2, eff_step) = s2
        .feed_operands(OperandBatchV1 {
            schema_version: SCHEMA_VERSION_V1,
            request_id: 2,
            document_revision: 10,
            current_layer: 3,
            operands: vec![OperandFactV1::Curve(curve)],
        })
        .expect("feed preselected curve");
    let (_, pkt_cur) = s2
        .claim(2, eff_step.effect_id.unwrap(), 10)
        .expect("claim current-layer packet");
    assert_eq!(pkt_cur.output_layer, OutputLayerV1::Current);
    for pt in &pkt_cur.planned_points {
        assert_eq!(
            pt.layer_index, 3,
            "OutputLayer=Current must assign current layer 3 to every planned point"
        );
    }
}

#[test]
fn rational_weighted_controls_dehomogenize_exactly_once() {
    // Fixture A: exact binary rational weight w = 0.5 -> bit-exact Euclidean controls (0,0,0), (1,3,0), (4,0,0).
    let rational_exact = AuthoritativeCurveControlNetV1 {
        object_id: CRV_A_ID,
        revision: 2,
        name: "RationalExact".into(),
        source_layer: 7,
        curve_kind: CurveKindV1::Nurbs,
        degree: 2,
        is_rational: true,
        has_master: false,
        has_authoritative_control_net: true,
        coord_kind: ControlCoordKindV1::Homogeneous4d,
        controls: vec![
            [0.0, 0.0, 0.0, 1.0],
            [1.0 * 0.5, 3.0 * 0.5, 0.0, 0.5],
            [4.0, 0.0, 0.0, 1.0],
        ],
        knots: vec![0.0, 0.0, 1.0, 1.0],
    };

    // Fixture B: quarter-circle NURBS arc with w = sqrt(2)/2; Euclidean controls are (5,0,0), (5,5,0), (0,5,0).
    let w = FRAC_1_SQRT_2;
    let quarter_circle = AuthoritativeCurveControlNetV1 {
        object_id: CRV_B_ID,
        revision: 3,
        name: "QuarterCircle".into(),
        source_layer: 9,
        curve_kind: CurveKindV1::Arc,
        degree: 2,
        is_rational: true,
        has_master: false,
        has_authoritative_control_net: true,
        coord_kind: ControlCoordKindV1::Homogeneous4d,
        controls: vec![
            [5.0, 0.0, 0.0, 1.0],
            [5.0 * w, 5.0 * w, 0.0, w],
            [0.0, 5.0, 0.0, 1.0],
        ],
        knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
    };

    // Fixture C: Euclidean3d polyline controls pass through without extra division.
    let polyline = AuthoritativeCurveControlNetV1 {
        object_id: oid(0xC3),
        revision: 4,
        name: "Poly3d".into(),
        source_layer: 2,
        curve_kind: CurveKindV1::Polyline,
        degree: 1,
        is_rational: false,
        has_master: false,
        has_authoritative_control_net: true,
        coord_kind: ControlCoordKindV1::Euclidean3d,
        controls: vec![[2.0, -4.0, 1.0, 1.0], [6.0, 8.0, -3.0, 1.0]],
        knots: Vec::new(),
    };

    let sel = vec![
        "RationalExact".into(),
        "QuarterCircle".into(),
        "Poly3d".into(),
    ];
    let (s, _) = Session::begin(
        SessionBeginV1 {
            schema_version: SCHEMA_VERSION_V1,
            session_id: 201,
            document_id: DOC_ID,
            document_revision: 1,
            current_layer: 3,
            output_layer_override: Some(OutputLayerV1::Input),
        },
        &default_ctx(&sel),
    )
    .expect("begin rational session");

    let (s, step) = s
        .feed_operands(OperandBatchV1 {
            schema_version: SCHEMA_VERSION_V1,
            request_id: 2,
            document_revision: 1,
            current_layer: 3,
            operands: vec![
                OperandFactV1::Curve(rational_exact),
                OperandFactV1::Curve(quarter_circle),
                OperandFactV1::Curve(polyline),
            ],
        })
        .expect("feed rational operands");
    let (_, pkt) = s.claim(2, step.effect_id.unwrap(), 1).expect("claim");
    assert_eq!(pkt.planned_points.len(), 8);

    // Bit-exact verification of single dehomogenization on w = 0.5:
    // 0x would be [0.5, 1.5, 0.0]; 2x would be [2.0, 6.0, 0.0].
    assert_eq!(pkt.planned_points[1].position, [1.0, 3.0, 0.0]);
    assert_eq!(pkt.planned_points[1].layer_index, 7);

    // Quarter-circle middle control: (5, 5, 0), NOT (5*w, 5*w, 0) and NOT (5/w, 5/w, 0).
    let qc_mid = pkt.planned_points[4].position;
    assert!((qc_mid[0] - 5.0).abs() < 1e-14 && (qc_mid[1] - 5.0).abs() < 1e-14 && qc_mid[2] == 0.0);
    assert_eq!(pkt.planned_points[4].layer_index, 9);

    // Euclidean3d polyline controls preserved verbatim on layer 2.
    assert_eq!(pkt.planned_points[6].position, [2.0, -4.0, 1.0]);
    assert_eq!(pkt.planned_points[7].position, [6.0, 8.0, -3.0]);
    assert_eq!(pkt.planned_points[6].layer_index, 2);

    // Zero or negative homogeneous weights are explicitly refused with zero points planned.
    for bad_w in [0.0, -0.5] {
        let mut bad = quadratic_nonrational_curve("BadWeight", CRV_A_ID, 7);
        bad.is_rational = true;
        bad.controls[1] = [1.0, 3.0, 0.0, bad_w];
        let (sb, _) = begin_default(202, 1, 3, &["BadWeight".into()]);
        let (sb, refused) = sb
            .feed_operands(OperandBatchV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 2,
                document_revision: 1,
                current_layer: 3,
                operands: vec![OperandFactV1::Curve(bad)],
            })
            .expect("bad weight returns Refused step");
        assert_eq!(refused.transition, TransitionV1::Refused);
        assert_eq!(
            refused.refusal_code,
            Some(ErrorCodeV1::InvalidControlWeight)
        );
        assert!(refused.message.contains("BadWeight"));
        assert!(sb.pending_packet().is_none());
    }
}

#[test]
fn named_refusals_for_non_curve_kinds_proxy_only_and_missing_final_input() {
    let cases = [
        (ObjectKindV1::Solid, "SolidPart", "Solid"),
        (ObjectKindV1::Brep, "PolysrfPart", "Brep"),
        (ObjectKindV1::Mesh, "MeshPart", "Mesh"),
        (ObjectKindV1::Point, "PointObj", "Point"),
        (
            ObjectKindV1::DisplayProxyOnly,
            "ProxyOnlyObj",
            "DisplayProxyOnly",
        ),
    ];
    for (idx, (kind, name, label)) in cases.iter().enumerate() {
        let (s, _) = begin_default(300 + idx as u64, 1, 3, &[(*name).into()]);
        let (s, refused) = s
            .feed_operands(OperandBatchV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 2,
                document_revision: 1,
                current_layer: 3,
                operands: vec![OperandFactV1::RefusedObject {
                    object_id: oid(0x40 + idx as u8),
                    revision: 1,
                    name: (*name).into(),
                    kind: *kind,
                }],
            })
            .expect("refused object kind returns Refused step");
        assert_eq!(refused.transition, TransitionV1::Refused);
        assert_eq!(
            refused.refusal_code,
            Some(ErrorCodeV1::UnsupportedObjectKind)
        );
        assert!(
            refused.message.contains(name) && refused.message.contains(label),
            "refusal must name both object and kind: {}",
            refused.message
        );
        assert!(s.pending_packet().is_none());
    }

    // Master-bearing curve without authoritative control-net capability must be refused
    // by name BEFORE inspecting tessellated/proxy controls (even if controls hold NaN!).
    let master_proxy_curve = AuthoritativeCurveControlNetV1 {
        object_id: CRV_A_ID,
        revision: 4,
        name: "MasterNoNet".into(),
        source_layer: 7,
        curve_kind: CurveKindV1::Nurbs,
        degree: 2,
        is_rational: false,
        has_master: true,
        has_authoritative_control_net: false,
        coord_kind: ControlCoordKindV1::Homogeneous4d,
        controls: vec![[f64::NAN, 0.0, 0.0, 1.0]],
        knots: vec![f64::INFINITY],
    };
    let (s, _) = begin_default(310, 4, 3, &["MasterNoNet".into()]);
    let (s, refused) = s
        .feed_operands(OperandBatchV1 {
            schema_version: SCHEMA_VERSION_V1,
            request_id: 2,
            document_revision: 4,
            current_layer: 3,
            operands: vec![OperandFactV1::Curve(master_proxy_curve)],
        })
        .expect("missing authoritative capability must refuse by name without inspecting controls");
    assert_eq!(refused.transition, TransitionV1::Refused);
    assert_eq!(
        refused.refusal_code,
        Some(ErrorCodeV1::MissingControlNetCapability)
    );
    assert!(refused.message.contains("MasterNoNet"));
    assert!(s.pending_packet().is_none());

    // Mixed batch with valid curve first + missing final input refuses entire batch with 0 allocations.
    let valid_first = quadratic_nonrational_curve("CrvFirst", CRV_A_ID, 7);
    let (s, _) = begin_default(311, 5, 3, &["CrvFirst".into(), "CrvFinalMissing".into()]);
    let (s, refused_missing) = s
        .feed_operands(OperandBatchV1 {
            schema_version: SCHEMA_VERSION_V1,
            request_id: 2,
            document_revision: 5,
            current_layer: 3,
            operands: vec![
                OperandFactV1::Curve(valid_first.clone()),
                OperandFactV1::MissingFinalInput {
                    name: "CrvFinalMissing".into(),
                },
            ],
        })
        .expect("missing final input refuses batch");
    assert_eq!(refused_missing.transition, TransitionV1::Refused);
    assert_eq!(
        refused_missing.refusal_code,
        Some(ErrorCodeV1::MissingFinalInput)
    );
    assert!(refused_missing.message.contains("CrvFinalMissing"));
    assert!(s.pending_packet().is_none());

    // Truncated operand batch (fewer operands than confirmed selection names) also refuses before allocation.
    let (s, _) = begin_default(312, 5, 3, &["CrvFirst".into(), "CrvSecond".into()]);
    let (s, refused_short) = s
        .feed_operands(OperandBatchV1 {
            schema_version: SCHEMA_VERSION_V1,
            request_id: 2,
            document_revision: 5,
            current_layer: 3,
            operands: vec![OperandFactV1::Curve(valid_first)],
        })
        .expect("short operand list refuses batch");
    assert_eq!(refused_short.transition, TransitionV1::Refused);
    assert_eq!(
        refused_short.refusal_code,
        Some(ErrorCodeV1::MissingFinalInput)
    );
    assert!(s.pending_packet().is_none());
}

#[test]
fn consumer_preflight_and_final_result_rollback_preserve_unrelated_observer_edits() {
    let curve = quadratic_nonrational_curve("QuadCrv", CRV_A_ID, 7);
    let (s, _) = Session::begin(
        SessionBeginV1 {
            schema_version: SCHEMA_VERSION_V1,
            session_id: 401,
            document_id: DOC_ID,
            document_revision: 12,
            current_layer: 3,
            output_layer_override: Some(OutputLayerV1::Input),
        },
        &default_ctx(&["QuadCrv".into()]),
    )
    .expect("begin");
    let (s, step) = s
        .feed_operands(OperandBatchV1 {
            schema_version: SCHEMA_VERSION_V1,
            request_id: 2,
            document_revision: 12,
            current_layer: 3,
            operands: vec![OperandFactV1::Curve(curve.clone())],
        })
        .expect("feed");
    let (s, pkt) = s.claim(2, step.effect_id.unwrap(), 12).expect("claim");

    // 1. Preflight failure (stale curve revision) causes zero allocation attempts.
    let mut doc = MockExactDocument::new(DOC_ID, 12, &[3, 7]);
    doc.curves.insert(
        CRV_A_ID,
        StoredCurve {
            id: CRV_A_ID,
            revision: 99, // stale relative to packet's revision 11
            layer: 7,
            controls: curve.controls.clone(),
            knots: curve.knots.clone(),
        },
    );
    let err = execute_packet_with_target(&pkt, &mut doc).expect_err("stale curve preflight fails");
    assert_eq!(doc.alloc_attempts, 0);
    assert_eq!(err.rolled_back_count, 0);

    // 2. Failure on the FINAL (3rd) point rolls back points 1 & 2 while keeping observer edits intact.
    let mut doc = MockExactDocument::new(DOC_ID, 12, &[3, 7]);
    doc.insert_curve(&curve);
    doc.points.insert(
        OBSERVER_OBJ_ID,
        StoredPoint {
            id: OBSERVER_OBJ_ID,
            position: [9.0, 9.0, 9.0],
            layer: 3,
        },
    );
    doc.observer_notes.push("unrelated_observer_edit".into());
    doc.fail_on_allocation_ordinal = Some(3);

    let fail = execute_packet_with_target(&pkt, &mut doc).expect_err("3rd allocation fails");
    assert_eq!(doc.alloc_attempts, 3);
    assert_eq!(fail.rolled_back_count, 2);
    assert_eq!(fail.base_revision, 12);
    assert_eq!(doc.revision, 12);
    assert_eq!(
        doc.points.keys().copied().collect::<Vec<_>>(),
        vec![OBSERVER_OBJ_ID],
        "only the unrelated observer point may remain after rollback"
    );
    assert_eq!(
        doc.observer_notes,
        vec!["observer_initial", "unrelated_observer_edit"]
    );

    // 3. Failure on commit rolls back all 3 allocated points cleanly.
    doc.fail_on_allocation_ordinal = None;
    doc.fail_on_commit = true;
    let commit_fail = execute_packet_with_target(&pkt, &mut doc).expect_err("commit fails");
    assert_eq!(commit_fail.rolled_back_count, 3);
    assert_eq!(doc.points.len(), 1);
    assert!(doc.points.contains_key(&OBSERVER_OBJ_ID));

    // Resolve FAILED back into session at base revision 12.
    let (s_failed, resolved_fail) = s
        .resolve(EffectAckV1 {
            schema_version: SCHEMA_VERSION_V1,
            request_id: 2,
            effect_id: pkt.effect_id,
            outcome: EffectOutcomeV1::Failed {
                revision: 12,
                reason: commit_fail.reason,
            },
        })
        .expect("resolve failed");
    assert_eq!(resolved_fail.transition, TransitionV1::Failed);
    assert_eq!(resolved_fail.document_revision, 12);
    assert!(s_failed.is_closed());
}

#[test]
fn envelope_correlation_bounds_and_concurrent_sessions() {
    // Bad begin version & nil document / zero session rejected.
    let bad_ver = Session::begin(
        SessionBeginV1 {
            schema_version: 2,
            session_id: 1,
            document_id: DOC_ID,
            document_revision: 0,
            current_layer: 0,
            output_layer_override: None,
        },
        &default_ctx(&[]),
    );
    assert_eq!(bad_ver.unwrap_err().code, ErrorCodeV1::UnsupportedVersion);

    let nil_doc = Session::begin(
        SessionBeginV1 {
            schema_version: SCHEMA_VERSION_V1,
            session_id: 1,
            document_id: [0u8; 16],
            document_revision: 0,
            current_layer: 0,
            output_layer_override: None,
        },
        &default_ctx(&[]),
    );
    assert_eq!(nil_doc.unwrap_err().code, ErrorCodeV1::Malformed);

    // Concurrent independent sessions do not leak OutputLayer options or state.
    let (s_in, _) = begin_default(501, 4, 3, &[]);
    let (s_cur, _) = begin_default(502, 4, 3, &[]);
    let (s_in, _) = s_in
        .feed_input(
            FeedInputV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 2,
                document_revision: 4,
                kind: FeedInputKindV1::Text("OutputLayer=Input".into()),
            },
            &default_ctx(&[]),
        )
        .expect("set s_in to Input");
    assert_eq!(s_in.output_layer(), OutputLayerV1::Input);
    assert_eq!(s_cur.output_layer(), OutputLayerV1::Current);

    // Rejected stale / duplicate / out-of-order / invalid option leave s_in unchanged.
    assert_eq!(
        s_in.feed_input(
            FeedInputV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 2,
                document_revision: 4,
                kind: FeedInputKindV1::Enter,
            },
            &default_ctx(&[]),
        )
        .unwrap_err()
        .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(
        s_in.feed_input(
            FeedInputV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 4,
                document_revision: 4,
                kind: FeedInputKindV1::Enter,
            },
            &default_ctx(&[]),
        )
        .unwrap_err()
        .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(
        s_in.feed_input(
            FeedInputV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 3,
                document_revision: 3,
                kind: FeedInputKindV1::Enter,
            },
            &default_ctx(&[]),
        )
        .unwrap_err()
        .code,
        ErrorCodeV1::StaleRevision
    );

    // Empty Enter on empty selection cancels cleanly.
    let (s_cancel, cancel_step) = s_cur
        .feed_input(
            FeedInputV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 2,
                document_revision: 4,
                kind: FeedInputKindV1::Enter,
            },
            &default_ctx(&[]),
        )
        .expect("empty enter cancels");
    assert_eq!(cancel_step.transition, TransitionV1::Cancelled);
    assert_eq!(cancel_step.message, "ExtractPt cancelled");
    assert!(s_cancel.is_closed());

    // Packet decode rejects tampered version, size, family, reserved, non-finite, and trailing bytes.
    let curve = quadratic_nonrational_curve("Q", CRV_A_ID, 7);
    let (s_pkt, _) = begin_default(503, 1, 3, &["Q".into()]);
    let (s_pkt, eff) = s_pkt
        .feed_operands(OperandBatchV1 {
            schema_version: SCHEMA_VERSION_V1,
            request_id: 2,
            document_revision: 1,
            current_layer: 3,
            operands: vec![OperandFactV1::Curve(curve)],
        })
        .expect("feed");
    let eid = eff.effect_id.unwrap();
    let (s_pkt, pkt) = s_pkt.claim(2, eid, 1).expect("claim");
    // Duplicate claim refused.
    assert_eq!(
        s_pkt.claim(2, eid, 1).unwrap_err().code,
        ErrorCodeV1::DuplicateRequest
    );

    let wire = pkt.encode_bytes().expect("encode");
    let mut bad_ver_wire = wire.clone();
    bad_ver_wire[4..8].copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(
        ExtractCurveControlsPacketV1::decode_bytes(&bad_ver_wire)
            .unwrap_err()
            .code,
        ErrorCodeV1::UnsupportedVersion
    );
    let mut bad_reserved = wire.clone();
    bad_reserved[20..24].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        ExtractCurveControlsPacketV1::decode_bytes(&bad_reserved)
            .unwrap_err()
            .code,
        ErrorCodeV1::Malformed
    );
    let mut trailing = wire.clone();
    trailing.push(0);
    assert_eq!(
        ExtractCurveControlsPacketV1::decode_bytes(&trailing)
            .unwrap_err()
            .code,
        ErrorCodeV1::Malformed
    );
    // Cancel acknowledgement at matching base revision closes cleanly.
    let (s_done, ack_cancel) = s_pkt
        .resolve(EffectAckV1 {
            schema_version: SCHEMA_VERSION_V1,
            request_id: 2,
            effect_id: eid,
            outcome: EffectOutcomeV1::Cancelled { revision: 1 },
        })
        .expect("cancel ack");
    assert_eq!(ack_cancel.transition, TransitionV1::Cancelled);
    assert!(s_done.is_closed());
    assert_eq!(
        s_done
            .resolve(EffectAckV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 2,
                effect_id: eid,
                outcome: EffectOutcomeV1::Cancelled { revision: 1 },
            })
            .unwrap_err()
            .code,
        ErrorCodeV1::DuplicateRequest
    );

    // Non-finite control coordinate in curve rejected with NonFinite and zero state change.
    let mut nan_curve = quadratic_nonrational_curve("NanCrv", CRV_A_ID, 7);
    nan_curve.controls[0][0] = f64::NAN;
    let (s_nan, _) = begin_default(504, 1, 3, &["NanCrv".into()]);
    let err = s_nan
        .feed_operands(OperandBatchV1 {
            schema_version: SCHEMA_VERSION_V1,
            request_id: 2,
            document_revision: 1,
            current_layer: 3,
            operands: vec![OperandFactV1::Curve(nan_curve)],
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert_eq!(s_nan.state_kind(), SessionStateKindV1::AwaitingOperands);
    let _ = DOC_OTHER;
}

#[test]
fn c_abi_maybeuninit_capacity_overlap_alignment_and_retry_soundness() {
    let unit = b"Millimeters";
    let sel_name = b"QuadCrv";
    let sel_ref = CTextRefV1 {
        ptr: sel_name.as_ptr(),
        len: sel_name.len(),
    };
    let cfg = CSessionConfigV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<CSessionConfigV1>() as u32,
        session_id: 777,
        document_id: DOC_ID,
        document_revision: 20,
        current_layer: 3,
        has_output_layer_override: 1,
        output_layer_override: OutputLayerV1::Input as u32,
        reserved: 0,
        model_unit: unit.as_ptr(),
        model_unit_len: unit.len(),
        selection: &sel_ref,
        selection_len: 1,
    };

    let cfg_empty_sel = CSessionConfigV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<CSessionConfigV1>() as u32,
        session_id: 777,
        document_id: DOC_ID,
        document_revision: 20,
        current_layer: 3,
        has_output_layer_override: 1,
        output_layer_override: OutputLayerV1::Input as u32,
        reserved: 0,
        model_unit: unit.as_ptr(),
        model_unit_len: unit.len(),
        selection: std::ptr::null(),
        selection_len: 0,
    };

    // 1. CAPACITY on create with MaybeUninit<CReplyV1> and 2-byte prompt buffer leaves handle uninitialized.
    let mut short_prompt = [MaybeUninit::<u8>::new(0xAA); 2];
    let mut short_msg = [MaybeUninit::<u8>::new(0xBB); 2];
    let short_bufs = CReplyBuffersV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<CReplyBuffersV1>() as u32,
        prompt: short_prompt.as_mut_ptr().cast::<u8>(),
        prompt_capacity: short_prompt.len(),
        message: short_msg.as_mut_ptr().cast::<u8>(),
        message_capacity: short_msg.len(),
        reserved: 0,
        _pad: 0,
    };
    let mut handle = MaybeUninit::<SessionHandleV1>::uninit();
    let mut reply = MaybeUninit::<CReplyV1>::uninit();
    let st = unsafe {
        ecc_v1_session_create(
            &cfg_empty_sel,
            &short_bufs,
            handle.as_mut_ptr(),
            reply.as_mut_ptr(),
        )
    };
    assert_eq!(st, CAPACITY);
    let cap_reply = unsafe { reply.assume_init() };
    assert!(cap_reply.prompt_len > 2);
    // Verify short_prompt bytes were NOT touched on CAPACITY.
    for b in &short_prompt {
        assert_eq!(unsafe { b.assume_init() }, 0xAA);
    }

    // 2. Retry create with sufficient uninitialized buffers -> OK, then feed selection with CAPACITY retry.
    let mut prompt_buf = [MaybeUninit::<u8>::uninit(); 512];
    let mut msg_buf = [MaybeUninit::<u8>::uninit(); 512];
    let bufs = CReplyBuffersV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<CReplyBuffersV1>() as u32,
        prompt: prompt_buf.as_mut_ptr().cast::<u8>(),
        prompt_capacity: prompt_buf.len(),
        message: msg_buf.as_mut_ptr().cast::<u8>(),
        message_capacity: msg_buf.len(),
        reserved: 0,
        _pad: 0,
    };
    let mut reply = MaybeUninit::<CReplyV1>::uninit();
    let st = unsafe {
        ecc_v1_session_create(
            &cfg_empty_sel,
            &bufs,
            handle.as_mut_ptr(),
            reply.as_mut_ptr(),
        )
    };
    assert_eq!(st, OK);
    let handle = unsafe { handle.assume_init() };
    let r0 = unsafe { reply.assume_init() };
    assert_eq!(r0.transition, TRANSITION_PROMPT);

    let feed_name = CInputV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<CInputV1>() as u32,
        request_id: 2,
        document_revision: 20,
        kind: INPUT_TEXT,
        reserved: 0,
        text: sel_name.as_ptr(),
        text_len: sel_name.len(),
        model_unit: unit.as_ptr(),
        model_unit_len: unit.len(),
        selection: std::ptr::null(),
        selection_len: 0,
    };
    let mut feed_cap_reply = MaybeUninit::<CReplyV1>::uninit();
    assert_eq!(
        unsafe {
            ecc_v1_session_feed_input(handle, &feed_name, &short_bufs, feed_cap_reply.as_mut_ptr())
        },
        CAPACITY
    );
    let mut feed_ok_reply = MaybeUninit::<CReplyV1>::uninit();
    assert_eq!(
        unsafe { ecc_v1_session_feed_input(handle, &feed_name, &bufs, feed_ok_reply.as_mut_ptr()) },
        OK
    );
    let feed_enter = CInputV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<CInputV1>() as u32,
        request_id: 3,
        document_revision: 20,
        kind: INPUT_ENTER,
        reserved: 0,
        text: std::ptr::null(),
        text_len: 0,
        model_unit: unit.as_ptr(),
        model_unit_len: unit.len(),
        selection: std::ptr::null(),
        selection_len: 0,
    };
    let mut enter_reply = MaybeUninit::<CReplyV1>::uninit();
    assert_eq!(
        unsafe { ecc_v1_session_feed_input(handle, &feed_enter, &bufs, enter_reply.as_mut_ptr()) },
        OK
    );
    let _ = cfg;
    let _ = sel_ref;

    // 3. Feed curve operands via C ABI.
    let controls = [
        [0.0, 0.0, 0.0, 1.0],
        [1.0, 3.0, 0.0, 1.0],
        [4.0, 0.0, 0.0, 1.0],
    ];
    let knots = [0.0, 0.0, 1.0, 1.0];
    let op = COperandV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<COperandV1>() as u32,
        object_id: CRV_A_ID,
        revision: 11,
        object_kind: ObjectKindV1::Curve as u32,
        curve_kind: CurveKindV1::Nurbs as u32,
        source_layer: 7,
        degree: 2,
        is_rational: 0,
        has_master: 0,
        has_authoritative_control_net: 1,
        coord_kind: ControlCoordKindV1::Homogeneous4d as u32,
        is_missing_final: 0,
        reserved: 0,
        name: sel_name.as_ptr(),
        name_len: sel_name.len(),
        controls: controls.as_ptr(),
        control_count: controls.len(),
        knots: knots.as_ptr(),
        knot_count: knots.len(),
    };
    let batch = COperandBatchV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<COperandBatchV1>() as u32,
        request_id: 4,
        document_revision: 20,
        current_layer: 3,
        reserved: 0,
        operands: &op,
        operand_count: 1,
    };
    let mut op_reply = MaybeUninit::<CReplyV1>::uninit();
    let st = unsafe { ecc_v1_session_feed_operands(handle, &batch, &bufs, op_reply.as_mut_ptr()) };
    assert_eq!(st, OK);
    let op_reply = unsafe { op_reply.assume_init() };
    assert_eq!(op_reply.transition, TRANSITION_EFFECT);
    let eid = op_reply.effect_id;
    assert_ne!(eid, 0);

    // 4. Claim via C ABI into MaybeUninit<CPacketHeaderV1>; reject duplicate claim & overlap.
    let claim_req = CClaimRequestV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<CClaimRequestV1>() as u32,
        request_id: 4,
        effect_id: eid,
        document_revision: 20,
        reserved: 0,
        _pad: 0,
    };
    // Null & unaligned header rejected.
    assert_eq!(
        unsafe { ecc_v1_session_claim(handle, &claim_req, std::ptr::null_mut()) },
        MALFORMED
    );
    let mut unaligned_backing = [0u64; (std::mem::size_of::<CPacketHeaderV1>() + 15) / 8];
    let unaligned_ptr =
        unsafe { unaligned_backing.as_mut_ptr().cast::<u8>().add(1) }.cast::<CPacketHeaderV1>();
    assert!(!(unaligned_ptr as usize).is_multiple_of(std::mem::align_of::<CPacketHeaderV1>()));
    assert_eq!(
        unsafe { ecc_v1_session_claim(handle, &claim_req, unaligned_ptr) },
        MALFORMED
    );

    let mut pkt_hdr = MaybeUninit::<CPacketHeaderV1>::uninit();
    assert_eq!(
        unsafe { ecc_v1_session_claim(handle, &claim_req, pkt_hdr.as_mut_ptr()) },
        OK
    );
    let pkt_hdr = unsafe { pkt_hdr.assume_init() };
    assert_eq!(pkt_hdr.version, 1);
    assert_eq!(pkt_hdr.family, PACKET_FAMILY_EXTRACT_CURVE_CONTROLS_V1);
    assert_eq!(pkt_hdr.operation, PACKET_OP_CREATE_CONTROL_POINTS_V1);
    assert_eq!(pkt_hdr.output_layer, OutputLayerV1::Input as u32);
    assert_eq!(pkt_hdr.current_layer, 3);
    assert_eq!(pkt_hdr.input_count, 1);
    assert_eq!(pkt_hdr.point_count, 3);

    // Duplicate claim fails with DUPLICATE.
    let mut dup_hdr = MaybeUninit::<CPacketHeaderV1>::uninit();
    assert_eq!(
        unsafe { ecc_v1_session_claim(handle, &claim_req, dup_hdr.as_mut_ptr()) },
        DUPLICATE
    );

    // 5. Serialize packet with MaybeUninit<usize> and MaybeUninit<u8>:
    //    test overlap rejection, CAPACITY (ERR_SHORT) untouched buffer, and idempotent OK retry.
    let mut overlap_storage = [0u64; 64];
    let out_len_overlap = overlap_storage.as_mut_ptr().cast::<usize>();
    let out_buf_overlap = overlap_storage.as_mut_ptr().cast::<u8>();
    assert_eq!(
        unsafe {
            ecc_v1_session_serialize_packet(handle, 4, eid, out_len_overlap, out_buf_overlap, 128)
        },
        MALFORMED
    );

    let mut out_len = MaybeUninit::<usize>::uninit();
    let mut small_wire = [MaybeUninit::<u8>::new(0x55); 16];
    let st_short = unsafe {
        ecc_v1_session_serialize_packet(
            handle,
            4,
            eid,
            out_len.as_mut_ptr(),
            small_wire.as_mut_ptr().cast::<u8>(),
            small_wire.len(),
        )
    };
    assert_eq!(st_short, CAPACITY);
    let required_len = unsafe { out_len.assume_init() };
    assert!(required_len > 16);
    for b in &small_wire {
        assert_eq!(
            unsafe { b.assume_init() },
            0x55,
            "CAPACITY must not touch out_buf"
        );
    }

    let mut wire_buf = vec![MaybeUninit::<u8>::uninit(); required_len];
    let mut out_len_ok = MaybeUninit::<usize>::uninit();
    assert_eq!(
        unsafe {
            ecc_v1_session_serialize_packet(
                handle,
                4,
                eid,
                out_len_ok.as_mut_ptr(),
                wire_buf.as_mut_ptr().cast::<u8>(),
                wire_buf.len(),
            )
        },
        OK
    );
    let written_len = unsafe { out_len_ok.assume_init() };
    assert_eq!(written_len, required_len);
    let wire_bytes: Vec<u8> = wire_buf[..written_len]
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    let decoded =
        ExtractCurveControlsPacketV1::decode_bytes(&wire_bytes).expect("decode C ABI wire");
    assert_eq!(decoded.planned_points.len(), 3);
    assert_eq!(decoded.planned_points[0].layer_index, 7);

    // 6. Typed record accessor with MaybeUninit: CAPACITY first, then OK, and pairwise overlap check.
    let mut hdr_rec = MaybeUninit::<CPacketHeaderV1>::uninit();
    let mut in_len = MaybeUninit::<usize>::uninit();
    let mut pt_len = MaybeUninit::<usize>::uninit();
    let mut short_pts = [MaybeUninit::<CPlannedPointV1>::uninit(); 1];
    let mut ok_inputs = [MaybeUninit::<CSourceInputV1>::uninit(); 2];
    assert_eq!(
        unsafe {
            ecc_v1_session_read_packet_records(
                handle,
                4,
                eid,
                hdr_rec.as_mut_ptr(),
                in_len.as_mut_ptr(),
                ok_inputs.as_mut_ptr().cast::<CSourceInputV1>(),
                ok_inputs.len(),
                pt_len.as_mut_ptr(),
                short_pts.as_mut_ptr().cast::<CPlannedPointV1>(),
                short_pts.len(),
            )
        },
        CAPACITY
    );
    assert_eq!(unsafe { in_len.assume_init() }, 1);
    assert_eq!(unsafe { pt_len.assume_init() }, 3);

    let mut ok_pts = [MaybeUninit::<CPlannedPointV1>::uninit(); 4];
    assert_eq!(
        unsafe {
            ecc_v1_session_read_packet_records(
                handle,
                4,
                eid,
                hdr_rec.as_mut_ptr(),
                in_len.as_mut_ptr(),
                ok_inputs.as_mut_ptr().cast::<CSourceInputV1>(),
                ok_inputs.len(),
                pt_len.as_mut_ptr(),
                ok_pts.as_mut_ptr().cast::<CPlannedPointV1>(),
                ok_pts.len(),
            )
        },
        OK
    );
    let hdr_val = unsafe { hdr_rec.assume_init() };
    assert_eq!(hdr_val.point_count, 3);
    let pt1 = unsafe { ok_pts[1].assume_init() };
    assert_eq!(pt1.position, [1.0, 3.0, 0.0]);
    assert_eq!(pt1.layer_index, 7);

    // 7. Resolve APPLIED via C ABI and destroy handle.
    let done_msg = b"ExtractPt: created 3 point object(s) for 1 object(s)";
    let res = CEffectResultV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<CEffectResultV1>() as u32,
        request_id: 4,
        effect_id: eid,
        document_revision: 21,
        outcome: OUTCOME_APPLIED,
        reserved: 0,
        text: done_msg.as_ptr(),
        text_len: done_msg.len(),
    };
    let mut final_reply = MaybeUninit::<CReplyV1>::uninit();
    assert_eq!(
        unsafe { ecc_v1_session_resolve(handle, &res, &bufs, final_reply.as_mut_ptr()) },
        OK
    );
    let final_reply = unsafe { final_reply.assume_init() };
    assert_eq!(final_reply.transition, TRANSITION_DONE);
    assert_eq!(final_reply.document_revision, 21);

    assert_eq!(ecc_v1_session_destroy(handle), OK);
    assert_eq!(ecc_v1_session_destroy(handle), STALE);
}

#[test]
fn bounds_option_validation_and_c_abi_pairwise_overlaps() {
    // 1. Invalid OutputLayer option values stay on prompt with message and keep OutputLayer unchanged.
    let (s, _) = begin_default(801, 1, 3, &[]);
    let (s, bad_opt) = s
        .feed_input(
            FeedInputV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 2,
                document_revision: 1,
                kind: FeedInputKindV1::Text("OutputLayer=Bogus".into()),
            },
            &default_ctx(&[]),
        )
        .expect("invalid option stays prompting");
    assert_eq!(bad_opt.transition, TransitionV1::Prompt);
    assert_eq!(
        bad_opt.message,
        "OutputLayer must be one of Current, Input (got 'Bogus')"
    );
    assert_eq!(s.output_layer(), OutputLayerV1::Current);

    // Sub-prompt Enter leaves OutputLayer unchanged.
    let (s, _) = s
        .feed_input(
            FeedInputV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 3,
                document_revision: 1,
                kind: FeedInputKindV1::Text("OutputLayer".into()),
            },
            &default_ctx(&[]),
        )
        .expect("open OutputLayer");
    let (s, unchanged) = s
        .feed_input(
            FeedInputV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 4,
                document_revision: 1,
                kind: FeedInputKindV1::Enter,
            },
            &default_ctx(&[]),
        )
        .expect("Enter on OutputLayer");
    assert_eq!(unchanged.message, "OutputLayer unchanged");
    assert_eq!(s.output_layer(), OutputLayerV1::Current);

    // 2. Resource bounds: > MAX_TEXT_BYTES_V1 name and > MAX_PLANNED_OUTPUTS_V1 controls refused.
    let long_name = "c".repeat(MAX_TEXT_BYTES_V1 + 1);
    let mut long_crv = quadratic_nonrational_curve("Short", CRV_A_ID, 7);
    long_crv.name = long_name;
    let (s_long, _) = begin_default(802, 1, 3, &["Short".into()]);
    assert_eq!(
        s_long
            .feed_operands(OperandBatchV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 2,
                document_revision: 1,
                current_layer: 3,
                operands: vec![OperandFactV1::Curve(long_crv)],
            })
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    let mut huge_crv = quadratic_nonrational_curve("Huge", CRV_A_ID, 7);
    huge_crv.controls = vec![[1.0, 2.0, 3.0, 1.0]; MAX_PLANNED_OUTPUTS_V1 + 1];
    let (s_huge, _) = begin_default(803, 1, 3, &["Huge".into()]);
    assert_eq!(
        s_huge
            .feed_operands(OperandBatchV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 2,
                document_revision: 1,
                current_layer: 3,
                operands: vec![OperandFactV1::Curve(huge_crv)],
            })
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // 3. C-ABI pairwise overlap checks on create & read_packet_records.
    let mut shared_buf = [0u8; 512];
    let cfg_bad_overlap = CSessionConfigV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<CSessionConfigV1>() as u32,
        session_id: 804,
        document_id: DOC_ID,
        document_revision: 1,
        current_layer: 3,
        has_output_layer_override: 0,
        output_layer_override: 0,
        reserved: 0,
        model_unit: std::ptr::null(),
        model_unit_len: 0,
        selection: std::ptr::null(),
        selection_len: 0,
    };
    let overlap_bufs = CReplyBuffersV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<CReplyBuffersV1>() as u32,
        prompt: shared_buf.as_mut_ptr(),
        prompt_capacity: 64,
        message: shared_buf.as_mut_ptr(), // overlaps prompt!
        message_capacity: 64,
        reserved: 0,
        _pad: 0,
    };
    let mut handle = MaybeUninit::<SessionHandleV1>::uninit();
    let mut reply = MaybeUninit::<CReplyV1>::uninit();
    assert_eq!(
        unsafe {
            ecc_v1_session_create(
                &cfg_bad_overlap,
                &overlap_bufs,
                handle.as_mut_ptr(),
                reply.as_mut_ptr(),
            )
        },
        MALFORMED
    );

    // Bad version on CSessionConfigV1 returns VERSION_MISMATCH.
    let mut cfg_bad_ver = cfg_bad_overlap;
    cfg_bad_ver.version = 99;
    let mut msg_buf = [0u8; 64];
    let ok_bufs = CReplyBuffersV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<CReplyBuffersV1>() as u32,
        prompt: shared_buf.as_mut_ptr(),
        prompt_capacity: 128,
        message: msg_buf.as_mut_ptr(),
        message_capacity: 64,
        reserved: 0,
        _pad: 0,
    };
    assert_eq!(
        unsafe {
            ecc_v1_session_create(
                &cfg_bad_ver,
                &ok_bufs,
                handle.as_mut_ptr(),
                reply.as_mut_ptr(),
            )
        },
        VERSION_MISMATCH
    );
}

#[test]
fn post_review_hardening_and_atomicity_coverage() {
    // 1. Live current_layer switch between Session::begin (3) and feed_operands (7)
    //    assigns layer 7 under OutputLayer=Current.
    let curve = quadratic_nonrational_curve("QuadCrv", CRV_A_ID, 9);
    let (s, _) = begin_default(901, 1, 3, &["QuadCrv".into()]);
    let (s, step) = s
        .feed_operands(OperandBatchV1 {
            schema_version: SCHEMA_VERSION_V1,
            request_id: 2,
            document_revision: 1,
            current_layer: 7,
            operands: vec![OperandFactV1::Curve(curve.clone())],
        })
        .expect("feed operands with updated current layer");
    let (s, pkt) = s.claim(2, step.effect_id.unwrap(), 1).expect("claim");
    assert_eq!(pkt.current_layer, 7);
    assert!(pkt.planned_points.iter().all(|p| p.layer_index == 7));
    let _ = s;

    // 2. feed_operands in AwaitingSelection returns OutOfOrderRequest;
    //    extra operands in AwaitingOperands return Malformed.
    let (s_wait, _) = begin_default(902, 1, 3, &[]);
    assert_eq!(
        s_wait
            .feed_operands(OperandBatchV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 2,
                document_revision: 1,
                current_layer: 3,
                operands: vec![OperandFactV1::Curve(curve.clone())],
            })
            .unwrap_err()
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    let (s_one, _) = begin_default(903, 1, 3, &["QuadCrv".into()]);
    assert_eq!(
        s_one
            .feed_operands(OperandBatchV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 2,
                document_revision: 1,
                current_layer: 3,
                operands: vec![
                    OperandFactV1::Curve(curve.clone()),
                    OperandFactV1::Curve(curve.clone()),
                ],
            })
            .unwrap_err()
            .code,
        ErrorCodeV1::Malformed
    );

    // 3. Stale target document revision failure preserves base_revision == 12 while recording
    //    observed_target_revision == 13, allowing clean Failed ack resolution.
    let (s_stale, _) = begin_default(904, 12, 3, &["QuadCrv".into()]);
    let (s_stale, eff_stale) = s_stale
        .feed_operands(OperandBatchV1 {
            schema_version: SCHEMA_VERSION_V1,
            request_id: 2,
            document_revision: 12,
            current_layer: 3,
            operands: vec![OperandFactV1::Curve(curve.clone())],
        })
        .expect("feed");
    let (s_stale, pkt_stale) = s_stale
        .claim(2, eff_stale.effect_id.unwrap(), 12)
        .expect("claim");
    let mut doc_stale = MockExactDocument::new(DOC_ID, 13, &[3, 9]);
    doc_stale.insert_curve(&curve);
    let stale_fail = execute_packet_with_target(&pkt_stale, &mut doc_stale).expect_err("stale");
    assert_eq!(stale_fail.base_revision, 12);
    assert_eq!(stale_fail.observed_target_revision, 13);
    assert!(stale_fail.rollback_complete());
    let (s_stale_done, resolved) = s_stale
        .resolve(EffectAckV1 {
            schema_version: SCHEMA_VERSION_V1,
            request_id: 2,
            effect_id: pkt_stale.effect_id,
            outcome: EffectOutcomeV1::Failed {
                revision: stale_fail.base_revision,
                reason: stale_fail.reason,
            },
        })
        .expect("resolve stale target failure with base_revision");
    assert_eq!(resolved.transition, TransitionV1::Failed);
    assert!(s_stale_done.is_closed());

    // 4. Incomplete rollback populates unrolled_ids and rollback_errors;
    //    mid-allocation source curve revision bump fails commit_batch_revision and rolls back.
    let mut doc_bad_rb = MockExactDocument::new(DOC_ID, 12, &[3, 9]);
    doc_bad_rb.insert_curve(&curve);
    doc_bad_rb.fail_on_allocation_ordinal = Some(3);
    doc_bad_rb.fail_rollback = true;
    let bad_rb_fail =
        execute_packet_with_target(&pkt_stale, &mut doc_bad_rb).expect_err("rollback failure");
    assert_eq!(bad_rb_fail.rolled_back_count, 0);
    assert_eq!(bad_rb_fail.unrolled_ids.len(), 2);
    assert_eq!(bad_rb_fail.rollback_errors.len(), 2);
    assert!(!bad_rb_fail.rollback_complete());

    let mut doc_mid_mut = MockExactDocument::new(DOC_ID, 12, &[3, 9]);
    doc_mid_mut.insert_curve(&curve);
    doc_mid_mut.mutate_curve_rev_on_alloc_ordinal = Some(2);
    let mid_mut_fail = execute_packet_with_target(&pkt_stale, &mut doc_mid_mut)
        .expect_err("mid-allocation source mutation fails commit");
    assert_eq!(mid_mut_fail.rolled_back_count, 3);
    assert!(mid_mut_fail.rollback_complete());
    assert!(doc_mid_mut.points.is_empty());

    // 5. Pass-1 semantic refusal precedes curve control inspection:
    //    [curve_with_nan, mesh] must refuse as UnsupportedObjectKind(Mesh), not NonFinite!
    let mut nan_first = quadratic_nonrational_curve("CrvNaNFirst", CRV_A_ID, 7);
    nan_first.controls[0][0] = f64::NAN;
    let (s_pass1, _) = begin_default(905, 1, 3, &["CrvNaNFirst".into(), "MeshSecond".into()]);
    let (_, refused_mesh) = s_pass1
        .feed_operands(OperandBatchV1 {
            schema_version: SCHEMA_VERSION_V1,
            request_id: 2,
            document_revision: 1,
            current_layer: 3,
            operands: vec![
                OperandFactV1::Curve(nan_first),
                OperandFactV1::RefusedObject {
                    object_id: CRV_B_ID,
                    revision: 1,
                    name: "MeshSecond".into(),
                    kind: ObjectKindV1::Mesh,
                },
            ],
        })
        .expect("semantic refusal beats finite check on earlier operand");
    assert_eq!(refused_mesh.transition, TransitionV1::Refused);
    assert_eq!(
        refused_mesh.refusal_code,
        Some(ErrorCodeV1::UnsupportedObjectKind)
    );
    assert!(refused_mesh.message.contains("MeshSecond"));

    // 6. Shared read-only CTextRefV1 pointers pass validate_reply_targets;
    //    UnknownNames diagnostic stays bounded <= MAX_TEXT_BYTES_V1;
    //    aggregate payload budget > MAX_PAYLOAD_BYTES_V1 is rejected with LimitExceeded.
    let shared_unit = b"Millimeters";
    let shared_name = b"SharedCrv";
    let shared_refs = [
        CTextRefV1 {
            ptr: shared_name.as_ptr(),
            len: shared_name.len(),
        },
        CTextRefV1 {
            ptr: shared_name.as_ptr(),
            len: shared_name.len(),
        },
    ];
    let cfg_shared = CSessionConfigV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<CSessionConfigV1>() as u32,
        session_id: 906,
        document_id: DOC_ID,
        document_revision: 1,
        current_layer: 3,
        has_output_layer_override: 0,
        output_layer_override: 0,
        reserved: 0,
        model_unit: shared_unit.as_ptr(),
        model_unit_len: shared_unit.len(),
        selection: shared_refs.as_ptr(),
        selection_len: shared_refs.len(),
    };
    let mut prompt_buf = [MaybeUninit::<u8>::uninit(); 512];
    let mut msg_buf = [MaybeUninit::<u8>::uninit(); 512];
    let bufs = CReplyBuffersV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<CReplyBuffersV1>() as u32,
        prompt: prompt_buf.as_mut_ptr().cast::<u8>(),
        prompt_capacity: prompt_buf.len(),
        message: msg_buf.as_mut_ptr().cast::<u8>(),
        message_capacity: msg_buf.len(),
        reserved: 0,
        _pad: 0,
    };
    let mut h_shared = MaybeUninit::<SessionHandleV1>::uninit();
    let mut r_shared = MaybeUninit::<CReplyV1>::uninit();
    assert_eq!(
        unsafe {
            ecc_v1_session_create(
                &cfg_shared,
                &bufs,
                h_shared.as_mut_ptr(),
                r_shared.as_mut_ptr(),
            )
        },
        OK
    );
    assert_eq!(
        ecc_v1_session_destroy(unsafe { h_shared.assume_init() }),
        OK
    );

    let many_unknowns: Vec<String> = (0..120)
        .map(|i| format!("UnknownCurveName_{i:04}"))
        .collect();
    let (s_unk, _) = begin_default(907, 1, 3, &[]);
    let (_, unk_step) = s_unk
        .feed_input(
            FeedInputV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 2,
                document_revision: 1,
                kind: FeedInputKindV1::UnknownNames(many_unknowns),
            },
            &default_ctx(&[]),
        )
        .expect("bounded unknown-names message");
    assert!(unk_step.message.len() <= MAX_TEXT_BYTES_V1);
    assert!(unk_step.message.contains("No object named"));

    let big_controls = vec![[1.0, 2.0, 3.0, 1.0]; MAX_PLANNED_OUTPUTS_V1];
    let mut big_names = Vec::new();
    let mut big_ops = Vec::new();
    for i in 0..9 {
        let name = format!("BigCrv{i}");
        big_names.push(name.clone());
        let mut c = quadratic_nonrational_curve(&name, oid(0xD0 + i as u8), 3);
        c.controls = big_controls.clone();
        big_ops.push(OperandFactV1::Curve(c));
    }
    let (s_budget, _) = begin_default(908, 1, 3, &big_names);
    assert_eq!(
        s_budget
            .feed_operands(OperandBatchV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 2,
                document_revision: 1,
                current_layer: 3,
                operands: big_ops,
            })
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // 7. Mid-allocation destination layer removal while source revisions stay unchanged
    //    must fail commit_batch_revision and roll back all allocated points cleanly.
    let mut doc_rm_layer = MockExactDocument::new(DOC_ID, 12, &[3, 9]);
    doc_rm_layer.insert_curve(&curve);
    doc_rm_layer.remove_layer_on_alloc_ordinal = Some((2, 3));
    let rm_layer_fail = execute_packet_with_target(&pkt_stale, &mut doc_rm_layer)
        .expect_err("mid-allocation destination layer removal fails commit");
    assert_eq!(rm_layer_fail.rolled_back_count, 3);
    assert!(rm_layer_fail.rollback_complete());
    assert!(doc_rm_layer.points.is_empty());

    // 8. 16,384-byte (MAX_TEXT_BYTES_V1) mesh name & typed confirmation keep reply text <= MAX_TEXT_BYTES_V1
    //    and preserve the refusal reason without causing CAPACITY on a MAX_TEXT_BYTES_V1 buffer.
    let max_mesh_name = "M".repeat(MAX_TEXT_BYTES_V1);
    let (s_max_txt, max_add_step) = begin_default(909, 1, 3, &[])
        .0
        .feed_input(
            FeedInputV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 2,
                document_revision: 1,
                kind: FeedInputKindV1::Text(max_mesh_name.clone()),
            },
            &default_ctx(&[]),
        )
        .expect("add 16KB name");
    assert!(max_add_step.message.len() <= MAX_TEXT_BYTES_V1);
    let (s_max_txt, _) = s_max_txt
        .feed_input(
            FeedInputV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 3,
                document_revision: 1,
                kind: FeedInputKindV1::Enter,
            },
            &default_ctx(&[]),
        )
        .expect("confirm 16KB name");
    let (_, max_refusal) = s_max_txt
        .feed_operands(OperandBatchV1 {
            schema_version: SCHEMA_VERSION_V1,
            request_id: 4,
            document_revision: 1,
            current_layer: 3,
            operands: vec![OperandFactV1::RefusedObject {
                object_id: CRV_B_ID,
                revision: 1,
                name: max_mesh_name,
                kind: ObjectKindV1::Mesh,
            }],
        })
        .expect("16KB mesh name refuses cleanly");
    assert_eq!(max_refusal.transition, TransitionV1::Refused);
    assert!(max_refusal.message.len() <= MAX_TEXT_BYTES_V1);
    assert!(max_refusal.message.contains("(Mesh) is not supported"));

    // 9. C ABI [ValidCurveQ, MeshSecond] preserves MeshSecond refusal even when control copy is skipped;
    //    and [EmptyCurveQ, MeshSecond] still refuses MissingFinalInput for EmptyCurveQ.
    let q_name = b"ValidCurveQ";
    let m_name = b"MeshSecond";
    let q_controls = [[0.0, 0.0, 0.0, 1.0], [1.0, 2.0, 0.0, 1.0]];
    let q_knots = [0.0, 0.0, 1.0, 1.0];
    let c_refs = [
        CTextRefV1 {
            ptr: q_name.as_ptr(),
            len: q_name.len(),
        },
        CTextRefV1 {
            ptr: m_name.as_ptr(),
            len: m_name.len(),
        },
    ];
    let cfg_cmesh = CSessionConfigV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<CSessionConfigV1>() as u32,
        session_id: 910,
        document_id: DOC_ID,
        document_revision: 1,
        current_layer: 3,
        has_output_layer_override: 0,
        output_layer_override: 0,
        reserved: 0,
        model_unit: shared_unit.as_ptr(),
        model_unit_len: shared_unit.len(),
        selection: c_refs.as_ptr(),
        selection_len: c_refs.len(),
    };
    let mut h_cmesh = MaybeUninit::<SessionHandleV1>::uninit();
    let mut r_cmesh = MaybeUninit::<CReplyV1>::uninit();
    assert_eq!(
        unsafe {
            ecc_v1_session_create(
                &cfg_cmesh,
                &bufs,
                h_cmesh.as_mut_ptr(),
                r_cmesh.as_mut_ptr(),
            )
        },
        OK
    );
    let h_cmesh = unsafe { h_cmesh.assume_init() };
    let ops_cmesh = [
        COperandV1 {
            version: SCHEMA_VERSION_V1,
            size: std::mem::size_of::<COperandV1>() as u32,
            object_id: CRV_A_ID,
            revision: 1,
            object_kind: ObjectKindV1::Curve as u32,
            curve_kind: CurveKindV1::Polyline as u32,
            source_layer: 7,
            degree: 1,
            is_rational: 0,
            has_master: 0,
            has_authoritative_control_net: 1,
            coord_kind: ControlCoordKindV1::Euclidean3d as u32,
            is_missing_final: 0,
            reserved: 0,
            name: q_name.as_ptr(),
            name_len: q_name.len(),
            controls: q_controls.as_ptr(),
            control_count: q_controls.len(),
            knots: q_knots.as_ptr(),
            knot_count: q_knots.len(),
        },
        COperandV1 {
            version: SCHEMA_VERSION_V1,
            size: std::mem::size_of::<COperandV1>() as u32,
            object_id: CRV_B_ID,
            revision: 1,
            object_kind: ObjectKindV1::Mesh as u32,
            curve_kind: CurveKindV1::Nurbs as u32,
            source_layer: 7,
            degree: 0,
            is_rational: 0,
            has_master: 0,
            has_authoritative_control_net: 0,
            coord_kind: ControlCoordKindV1::Homogeneous4d as u32,
            is_missing_final: 0,
            reserved: 0,
            name: m_name.as_ptr(),
            name_len: m_name.len(),
            controls: std::ptr::null(),
            control_count: 0,
            knots: std::ptr::null(),
            knot_count: 0,
        },
    ];
    let batch_cmesh = COperandBatchV1 {
        version: SCHEMA_VERSION_V1,
        size: std::mem::size_of::<COperandBatchV1>() as u32,
        request_id: 2,
        document_revision: 1,
        current_layer: 3,
        reserved: 0,
        operands: ops_cmesh.as_ptr(),
        operand_count: ops_cmesh.len(),
    };
    let mut r_ops_cmesh = MaybeUninit::<CReplyV1>::uninit();
    assert_eq!(
        unsafe {
            ecc_v1_session_feed_operands(h_cmesh, &batch_cmesh, &bufs, r_ops_cmesh.as_mut_ptr())
        },
        OK
    );
    let r_ops_cmesh_val = unsafe { r_ops_cmesh.assume_init() };
    assert_eq!(r_ops_cmesh_val.transition, TRANSITION_REFUSED);
    assert_eq!(
        r_ops_cmesh_val.refusal_code,
        ErrorCodeV1::UnsupportedObjectKind as u32 + 1
    );
    let cmesh_msg = std::str::from_utf8(unsafe {
        std::slice::from_raw_parts(msg_buf.as_ptr().cast::<u8>(), r_ops_cmesh_val.message_len)
    })
    .expect("utf8 refusal");
    assert!(
        cmesh_msg.contains("MeshSecond"),
        "expected MeshSecond refusal via C ABI, got: {cmesh_msg}"
    );
    assert_eq!(ecc_v1_session_destroy(h_cmesh), OK);

    // 10. Aggregate typed-selection byte limit rejects > MAX_PAYLOAD_BYTES_V1 while keeping
    //     OutputLayer and Enter functional at the limit.
    let mut s_typed = begin_default(911, 1, 3, &[]).0;
    let chunk = "k".repeat(MAX_TEXT_BYTES_V1);
    for req_id in 2u64..=2049u64 {
        let (next, _) = s_typed
            .feed_input(
                FeedInputV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    request_id: req_id,
                    document_revision: 1,
                    kind: FeedInputKindV1::Text(chunk.clone()),
                },
                &default_ctx(&[]),
            )
            .expect("within MAX_PAYLOAD_BYTES_V1");
        s_typed = next;
    }
    assert_eq!(
        s_typed
            .feed_input(
                FeedInputV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    request_id: 2050,
                    document_revision: 1,
                    kind: FeedInputKindV1::Text(chunk),
                },
                &default_ctx(&[]),
            )
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    let (s_typed, opt_step) = s_typed
        .feed_input(
            FeedInputV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 2050,
                document_revision: 1,
                kind: FeedInputKindV1::Text("OutputLayer=Input".into()),
            },
            &default_ctx(&[]),
        )
        .expect("option still works at typed byte limit");
    assert_eq!(opt_step.message, "OutputLayer=Input");
    let (s_typed, confirm_step) = s_typed
        .feed_input(
            FeedInputV1 {
                schema_version: SCHEMA_VERSION_V1,
                request_id: 2051,
                document_revision: 1,
                kind: FeedInputKindV1::Enter,
            },
            &default_ctx(&[]),
        )
        .expect("Enter still confirms at typed byte limit");
    assert_eq!(confirm_step.transition, TransitionV1::Prompt);
    assert_eq!(s_typed.state_kind(), SessionStateKindV1::AwaitingOperands);
}
