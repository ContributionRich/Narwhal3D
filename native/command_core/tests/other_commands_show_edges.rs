//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `ShowEdges` V1 session (`other_commands::show_edges`).

use narwhal_command_core::other_commands::show_edges::v1::*;
use narwhal_detmath::DetMath;
use narwhal_pure_core::show_edges::{
    DisplayProxyMesh, EdgeCounts, EdgeFilterMode, ExactBrepObjectSpec, ExactEdgeSpec, Point3,
    ZoomTarget,
};
use std::collections::BTreeMap;
use std::f64::consts::TAU;

const SESSION: u64 = 981;
const DOCUMENT: [u8; 16] = [0x5A; 16];
const REVISION: u64 = 12;

fn obj_id(tag: u8) -> ObjectIdV1 {
    [tag; 16]
}

fn operand(tag: u8) -> OperandRefV1 {
    OperandRefV1 {
        object_id: obj_id(tag),
        revision: REVISION,
        component: None,
    }
}

fn correlation_for(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn box_edge(edge_id: u32, face_trims: Vec<u32>, a: Point3, b: Point3) -> ExactEdgeSpec {
    ExactEdgeSpec {
        edge_id,
        face_trims,
        is_seam: false,
        overlay_polyline: vec![a, b],
    }
}

fn closed_box_spec(id: ObjectIdV1, offset_x: f64) -> ExactBrepObjectSpec {
    let p000 = [offset_x, 0.0, 0.0];
    let p100 = [offset_x + 1.0, 0.0, 0.0];
    let p110 = [offset_x + 1.0, 1.0, 0.0];
    let p010 = [offset_x, 1.0, 0.0];
    let p001 = [offset_x, 0.0, 1.0];
    let p101 = [offset_x + 1.0, 0.0, 1.0];
    let p111 = [offset_x + 1.0, 1.0, 1.0];
    let p011 = [offset_x, 1.0, 1.0];

    ExactBrepObjectSpec {
        object_id: id,
        master_face_count: 6,
        master_edges: vec![
            box_edge(0, vec![0, 2], p000, p100),
            box_edge(1, vec![0, 5], p100, p110),
            box_edge(2, vec![0, 3], p110, p010),
            box_edge(3, vec![0, 4], p010, p000),
            box_edge(4, vec![1, 2], p001, p101),
            box_edge(5, vec![1, 5], p101, p111),
            box_edge(6, vec![1, 3], p111, p011),
            box_edge(7, vec![1, 4], p011, p001),
            box_edge(8, vec![2, 4], p000, p001),
            box_edge(9, vec![2, 5], p100, p101),
            box_edge(10, vec![3, 5], p110, p111),
            box_edge(11, vec![3, 4], p010, p011),
        ],
        display_proxy: None,
    }
}

fn open_box_spec(id: ObjectIdV1, offset_x: f64) -> ExactBrepObjectSpec {
    let p000 = [offset_x, 0.0, 0.0];
    let p100 = [offset_x + 1.0, 0.0, 0.0];
    let p110 = [offset_x + 1.0, 1.0, 0.0];
    let p010 = [offset_x, 1.0, 0.0];
    let p001 = [offset_x, 0.0, 1.0];
    let p101 = [offset_x + 1.0, 0.0, 1.0];
    let p111 = [offset_x + 1.0, 1.0, 1.0];
    let p011 = [offset_x, 1.0, 1.0];

    ExactBrepObjectSpec {
        object_id: id,
        master_face_count: 5,
        master_edges: vec![
            box_edge(0, vec![0, 1], p000, p100),
            box_edge(1, vec![0, 4], p100, p110),
            box_edge(2, vec![0, 2], p110, p010),
            box_edge(3, vec![0, 3], p010, p000),
            box_edge(4, vec![1], p001, p101),
            box_edge(5, vec![4], p101, p111),
            box_edge(6, vec![2], p111, p011),
            box_edge(7, vec![3], p011, p001),
            box_edge(8, vec![1, 3], p000, p001),
            box_edge(9, vec![1, 4], p100, p101),
            box_edge(10, vec![2, 4], p110, p111),
            box_edge(11, vec![2, 3], p010, p011),
        ],
        display_proxy: None,
    }
}

fn exact_cylinder_with_dense_proxy(id: ObjectIdV1) -> ExactBrepObjectSpec {
    let segs = 64usize;
    let mut bottom_ring = Vec::with_capacity(segs + 1);
    let mut top_ring = Vec::with_capacity(segs + 1);
    for i in 0..=segs {
        let angle = TAU * (i as f64) / (segs as f64);
        let (s, c) = angle.dsin_cos();
        bottom_ring.push([c, s, 0.0]);
        top_ring.push([c, s, 2.0]);
    }
    let mut proxy_vertices = Vec::new();
    let mut proxy_triangles = Vec::new();
    for i in 0..segs {
        let base = proxy_vertices.len() as u32;
        let p00 = bottom_ring[i];
        let p10 = bottom_ring[i + 1];
        let p01 = top_ring[i];
        let p11 = top_ring[i + 1];
        proxy_vertices.extend_from_slice(&[p00, p10, p11, p01]);
        proxy_triangles.push([base, base + 1, base + 2]);
        proxy_triangles.push([base, base + 2, base + 3]);
    }

    ExactBrepObjectSpec {
        object_id: id,
        master_face_count: 3,
        master_edges: vec![
            ExactEdgeSpec {
                edge_id: 0,
                face_trims: vec![0, 2],
                is_seam: false,
                overlay_polyline: bottom_ring,
            },
            ExactEdgeSpec {
                edge_id: 1,
                face_trims: vec![1, 2],
                is_seam: false,
                overlay_polyline: top_ring,
            },
            ExactEdgeSpec {
                edge_id: 2,
                face_trims: vec![2, 2],
                is_seam: true,
                overlay_polyline: vec![[1.0, 0.0, 0.0], [1.0, 0.0, 2.0]],
            },
        ],
        display_proxy: Some(DisplayProxyMesh {
            vertices: proxy_vertices,
            triangles: proxy_triangles,
        }),
    }
}

fn joined_boxes_sharing_face(id: ObjectIdV1) -> ExactBrepObjectSpec {
    let p000 = [0.0, 0.0, 0.0];
    let p100 = [1.0, 0.0, 0.0];
    let p200 = [2.0, 0.0, 0.0];
    let p010 = [0.0, 1.0, 0.0];
    let p110 = [1.0, 1.0, 0.0];
    let p210 = [2.0, 1.0, 0.0];
    let p001 = [0.0, 0.0, 1.0];
    let p101 = [1.0, 0.0, 1.0];
    let p201 = [2.0, 0.0, 1.0];
    let p011 = [0.0, 1.0, 1.0];
    let p111 = [1.0, 1.0, 1.0];
    let p211 = [2.0, 1.0, 1.0];

    ExactBrepObjectSpec {
        object_id: id,
        master_face_count: 11,
        master_edges: vec![
            box_edge(0, vec![1, 4], p000, p010),
            box_edge(1, vec![1, 5], p001, p011),
            box_edge(2, vec![1, 2], p000, p001),
            box_edge(3, vec![1, 3], p010, p011),
            box_edge(4, vec![2, 4], p000, p100),
            box_edge(5, vec![3, 4], p010, p110),
            box_edge(6, vec![2, 5], p001, p101),
            box_edge(7, vec![3, 5], p011, p111),
            // 4 shared-face edges -> 3 distinct faces each -> non-manifold
            box_edge(8, vec![0, 4, 9], p100, p110),
            box_edge(9, vec![0, 5, 10], p101, p111),
            box_edge(10, vec![0, 2, 7], p100, p101),
            box_edge(11, vec![0, 3, 8], p110, p111),
            box_edge(12, vec![7, 9], p100, p200),
            box_edge(13, vec![8, 9], p110, p210),
            box_edge(14, vec![7, 10], p101, p201),
            box_edge(15, vec![8, 10], p111, p211),
            box_edge(16, vec![6, 9], p200, p210),
            box_edge(17, vec![6, 10], p201, p211),
            box_edge(18, vec![6, 7], p200, p201),
            box_edge(19, vec![6, 8], p210, p211),
        ],
        display_proxy: None,
    }
}

struct Driver {
    session: Session,
    next_request: u64,
    store: BTreeMap<ObjectIdV1, ExactBrepObjectSpec>,
}

impl Driver {
    fn new(operands: Vec<OperandRefV1>, options: ShowEdgesOptionsV1) -> (Self, StepV1) {
        let mut store = BTreeMap::new();
        store.insert(obj_id(1), closed_box_spec(obj_id(1), 0.0));
        store.insert(obj_id(2), open_box_spec(obj_id(2), 0.0));
        store.insert(obj_id(3), exact_cylinder_with_dense_proxy(obj_id(3)));
        store.insert(obj_id(4), joined_boxes_sharing_face(obj_id(4)));

        let input = InputV1 {
            schema_version: SCHEMA_VERSION,
            correlation: correlation_for(SESSION, 1, REVISION),
            operands,
            frame: None,
            family: FamilyInputV1 {
                operation: ShowEdgesOperationV1::ShowEdges,
                cplane: CPlaneFrameV1::WORLD_TOP,
                options,
            },
        };
        let (session, step) = Session::begin(input).expect("begin session");
        (
            Self {
                session,
                next_request: 2,
                store,
            },
            step,
        )
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        let step = self
            .session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION,
                correlation: correlation_for(SESSION, self.next_request, REVISION),
                value: EventValueV1::Parsed(parsed),
            })
            .expect("accepted event");
        self.next_request += 1;
        step
    }

    fn try_feed(&mut self, parsed: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: correlation_for(SESSION, self.next_request, REVISION),
            value: EventValueV1::Parsed(parsed),
        });
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }

    fn resolve_service(&mut self, req: &ServiceRequestV1) -> StepV1 {
        let FamilyServiceRequestV1::AnalyzeExactEdges { operands } = &req.request;
        let objects = operands
            .iter()
            .map(|op| self.store.get(&op.object_id).unwrap().clone())
            .collect();
        let reply = ServiceReplyV1 {
            schema_version: SCHEMA_VERSION,
            correlation: req.correlation,
            result: FamilyServiceResultV1::ExactBrepAnalyzed { objects },
        };
        let step = self
            .session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION,
                correlation: correlation_for(SESSION, self.next_request, REVISION),
                value: EventValueV1::ServiceReply(reply),
            })
            .expect("accepted reply");
        self.next_request += 1;
        step
    }
}

fn overlay(step: &StepV1) -> OverlaySnapshotV1 {
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::InspectOverlay { overlay, .. },
            diagnostic,
            ..
        } => {
            assert!(
                diagnostic.is_none(),
                "unexpected diagnostic: {diagnostic:?}"
            );
            overlay.clone()
        }
        other => panic!("expected InspectOverlay, got {other:?}"),
    }
}

#[test]
fn acceptance_closed_box_open_box_cylinder_and_joined_boxes() {
    // 1. Closed box solid: 0 naked, 0 non-manifold, 12 total edges
    {
        let (mut d, step0) = Driver::new(Vec::new(), ShowEdgesOptionsV1::default());
        assert!(matches!(
            step0.outcome,
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::SelectObjects {
                    label: PROMPT_SELECT_OBJECTS,
                    ..
                },
                ..
            }
        ));
        let req = match d.feed(ParsedInputV1::Select(vec![operand(1)])).outcome {
            StepOutcomeV1::AwaitService { request } => request,
            other => panic!("expected AwaitService, got {other:?}"),
        };
        let snap = overlay(&d.resolve_service(&req));
        assert_eq!(
            snap.counts,
            EdgeCounts {
                total_edges: 12,
                interior_edges: 12,
                naked_edges: 0,
                non_manifold_edges: 0,
            }
        );
        assert_eq!(snap.report_summary, "0 naked edges, 0 non-manifold edges");
        assert_eq!(snap.displayed_edge_count, 0); // default Show=Naked

        let snap_all = overlay(&d.feed(ParsedInputV1::SetShowMode(EdgeFilterMode::All)));
        assert_eq!(snap_all.displayed_edge_count, 12);
    }

    // 2. Open box (5 faces): 4 naked edges
    {
        let (mut d, step0) = Driver::new(vec![operand(2)], ShowEdgesOptionsV1::default());
        let req = match step0.outcome {
            StepOutcomeV1::AwaitService { request } => request,
            other => panic!("expected AwaitService on preselection, got {other:?}"),
        };
        let snap = overlay(&d.resolve_service(&req));
        assert_eq!(snap.counts.naked_edges, 4);
        assert_eq!(snap.counts.non_manifold_edges, 0);
        assert_eq!(snap.report_summary, "4 naked edges, 0 non-manifold edges");
        assert_eq!(snap.displayed_edge_count, 4);
    }

    // 3. Exact 3-face cylinder with dense proxy mesh: 0 naked, 3 total exact edges
    {
        let (mut d, step0) = Driver::new(
            vec![operand(3)],
            ShowEdgesOptionsV1 {
                show_mode: EdgeFilterMode::All,
                edge_color: DEFAULT_EDGE_COLOR,
            },
        );
        let req = match step0.outcome {
            StepOutcomeV1::AwaitService { request } => request,
            other => panic!("expected AwaitService, got {other:?}"),
        };
        let snap = overlay(&d.resolve_service(&req));
        assert_eq!(snap.counts.total_edges, 3);
        assert_eq!(snap.counts.naked_edges, 0);
        assert_eq!(snap.counts.non_manifold_edges, 0);
        assert_eq!(snap.displayed_edge_count, 3);
        assert_eq!(snap.report_summary, "0 naked edges, 0 non-manifold edges");
    }

    // 4. Two boxes sharing a face joined: non-manifold edges counted (4 non-manifold)
    {
        let (mut d, step0) = Driver::new(
            vec![operand(4)],
            ShowEdgesOptionsV1 {
                show_mode: EdgeFilterMode::NonManifold,
                edge_color: DEFAULT_EDGE_COLOR,
            },
        );
        let req = match step0.outcome {
            StepOutcomeV1::AwaitService { request } => request,
            other => panic!("expected AwaitService, got {other:?}"),
        };
        let snap = overlay(&d.resolve_service(&req));
        assert_eq!(snap.counts.non_manifold_edges, 4);
        assert_eq!(snap.counts.naked_edges, 0);
        assert_eq!(snap.counts.total_edges, 20);
        assert_eq!(snap.displayed_edge_count, 4);
        assert_eq!(snap.report_summary, "0 naked edges, 4 non-manifold edges");
    }
}

#[test]
fn zoom_navigation_mark_one_undo_step_and_add_remove_objects() {
    let (mut d, step0) = Driver::new(vec![operand(1)], ShowEdgesOptionsV1::default());
    let req = match step0.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let snap1 = overlay(&d.resolve_service(&req));
    assert_eq!(snap1.counts.total_edges, 12);
    assert_eq!(snap1.counts.naked_edges, 0);

    // Add open box (obj 2) -> total becomes 24, naked becomes 4
    let req2 = match d.feed(ParsedInputV1::AddObjects(vec![operand(2)])).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let snap2 = overlay(&d.resolve_service(&req2));
    assert_eq!(snap2.counts.total_edges, 24);
    assert_eq!(snap2.counts.naked_edges, 4);
    assert_eq!(snap2.displayed_edge_count, 4);

    // Zoom All / Current / Next / Previous
    let z_all = overlay(&d.feed(ParsedInputV1::Zoom(ZoomTarget::All)));
    assert_eq!(z_all.last_zoom.unwrap().matched_count, 4);
    assert_eq!(z_all.last_zoom.unwrap().bbox_min, [0.0, 0.0, 1.0]);
    assert_eq!(z_all.last_zoom.unwrap().bbox_max, [1.0, 1.0, 1.0]);

    let z_cur = overlay(&d.feed(ParsedInputV1::Zoom(ZoomTarget::Current)));
    assert_eq!(z_cur.zoom_cursor, Some(0));

    let z_next = overlay(&d.feed(ParsedInputV1::Zoom(ZoomTarget::Next)));
    assert_eq!(z_next.zoom_cursor, Some(1));

    let z_prev = overlay(&d.feed(ParsedInputV1::Zoom(ZoomTarget::Previous)));
    assert_eq!(z_prev.zoom_cursor, Some(0));

    // Remove closed box (obj 1) -> only open box remains (12 total, 4 naked)
    let snap_removed = overlay(&d.feed(ParsedInputV1::RemoveObjects(vec![obj_id(1)])));
    assert_eq!(snap_removed.counts.total_edges, 12);
    assert_eq!(snap_removed.counts.naked_edges, 4);
    assert_eq!(d.session.selected_operands(), &[operand(2)]);

    // Mark emits 8 endpoint points for the 4 naked edges in ONE Undo step
    let mark_step = d.feed(ParsedInputV1::Mark);
    let plan = match mark_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan on Mark, got {other:?}"),
    };
    plan.validate().expect("valid Mark plan");
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        d.session.history_intent(),
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    match plan.family {
        FamilyPlanV1::MarkEdgeEnds { mark_points, .. } => {
            assert_eq!(mark_points.len(), 8);
        }
        other => panic!("expected MarkEdgeEnds, got {other:?}"),
    }
}

#[test]
fn cancel_at_every_prompt_leaves_document_unchanged_and_options_persist() {
    let custom_color = [12, 200, 255, 255];

    // 1. Cancel at SelectObjects after setting options
    {
        let (mut d, _) = Driver::new(Vec::new(), ShowEdgesOptionsV1::default());
        d.feed(ParsedInputV1::SetShowMode(EdgeFilterMode::All));
        d.feed(ParsedInputV1::SetEdgeColor(custom_color));
        let cancel_step = d.feed(ParsedInputV1::Cancel);
        assert_eq!(cancel_step.outcome, StepOutcomeV1::Cancelled);
        assert_eq!(d.session.history_intent(), HistoryIntentV1::NoNewRecord);
        assert!(d.session.is_closed());
        let persisted = d.session.options();
        assert_eq!(persisted.show_mode, EdgeFilterMode::All);
        assert_eq!(persisted.edge_color, custom_color);

        // New session initialized with persisted options retains them
        let (d2, step2) = Driver::new(Vec::new(), persisted);
        assert_eq!(d2.session.options(), persisted);
        match step2.outcome {
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::SelectObjects { options, .. },
                ..
            } => assert_eq!(options, persisted),
            other => panic!("expected SelectObjects, got {other:?}"),
        }
    }

    // 2. Cancel while AwaitService is pending
    {
        let (mut d, step0) = Driver::new(vec![operand(1)], ShowEdgesOptionsV1::default());
        assert!(matches!(step0.outcome, StepOutcomeV1::AwaitService { .. }));
        let cancel_step = d.feed(ParsedInputV1::Cancel);
        assert_eq!(cancel_step.outcome, StepOutcomeV1::Cancelled);
        assert_eq!(d.session.history_intent(), HistoryIntentV1::NoNewRecord);
        assert!(d.session.pending_service().is_none());
    }

    // 3. Cancel at InspectOverlay after changing options
    {
        let (mut d, step0) = Driver::new(vec![operand(2)], ShowEdgesOptionsV1::default());
        let req = match step0.outcome {
            StepOutcomeV1::AwaitService { request } => request,
            other => panic!("expected AwaitService, got {other:?}"),
        };
        d.resolve_service(&req);
        d.feed(ParsedInputV1::Text("Show=NonManifold".to_owned()));
        d.feed(ParsedInputV1::SetEdgeColor(custom_color));
        let cancel_step = d.feed(ParsedInputV1::Cancel);
        assert_eq!(cancel_step.outcome, StepOutcomeV1::Cancelled);
        assert_eq!(d.session.history_intent(), HistoryIntentV1::NoNewRecord);
        assert_eq!(d.session.options().show_mode, EdgeFilterMode::NonManifold);
        assert_eq!(d.session.options().edge_color, custom_color);
    }

    // 4. Enter at InspectOverlay closes with OverlayClosed and NoNewRecord
    {
        let (mut d, step0) = Driver::new(vec![operand(2)], ShowEdgesOptionsV1::default());
        let req = match step0.outcome {
            StepOutcomeV1::AwaitService { request } => request,
            other => panic!("expected AwaitService, got {other:?}"),
        };
        d.resolve_service(&req);
        let done_step = d.feed(ParsedInputV1::Enter);
        match done_step.outcome {
            StepOutcomeV1::Ready { plan } => {
                plan.validate().expect("valid OverlayClosed plan");
                assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
                assert!(matches!(plan.family, FamilyPlanV1::OverlayClosed { .. }));
            }
            other => panic!("expected Ready(OverlayClosed), got {other:?}"),
        }
        assert_eq!(d.session.history_intent(), HistoryIntentV1::NoNewRecord);
    }
}

#[test]
fn correlation_and_empty_mark_refusals_keep_session_consistent() {
    let (mut d, step0) = Driver::new(vec![operand(1)], ShowEdgesOptionsV1::default());
    let req = match step0.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    d.resolve_service(&req);

    // Mark on closed box under Show=Naked (0 naked edges) -> retryable diagnostic, session stays open
    let mark_empty = d.feed(ParsedInputV1::Mark);
    match &mark_empty.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::NoMatchingEdges);
            assert!(err.retryable);
        }
        other => panic!("expected retryable diagnostic, got {other:?}"),
    }
    assert!(!d.session.is_closed());

    // Duplicate / out-of-order request rejected without changing watermark
    let dup = d.session.feed(EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, d.next_request - 1, REVISION),
        value: EventValueV1::Parsed(ParsedInputV1::Cancel),
    });
    assert_eq!(dup.unwrap_err().code, ErrorCodeV1::DuplicateRequest);
    assert!(!d.session.is_closed());

    // Next valid request still works cleanly
    let ok = d
        .try_feed(ParsedInputV1::SetShowMode(EdgeFilterMode::All))
        .expect("watermark preserved");
    assert_eq!(overlay(&ok).displayed_edge_count, 12);
}

#[test]
fn revision_pinning_payload_budget_error_validation_and_mark_operand_ownership() {
    use narwhal_pure_core::show_edges::EdgeEndpointMark;

    // 1. PlanV1::validate rejects marks whose object_id is absent from expected_operands.
    let bad_plan = PlanV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, 3, REVISION),
        expected_operands: vec![operand(1)],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::MarkEdgeEnds {
            options: ShowEdgesOptionsV1::default(),
            counts: EdgeCounts {
                total_edges: 1,
                interior_edges: 0,
                naked_edges: 1,
                non_manifold_edges: 0,
            },
            report_summary: "1 naked edges, 0 non-manifold edges".to_owned(),
            mark_points: vec![EdgeEndpointMark {
                object_id: obj_id(2),
                edge_id: 0,
                position: [0.0, 0.0, 0.0],
            }],
        },
    };
    assert_eq!(
        bad_plan.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // 2. Nil document ID in an event emits an ErrorV1 that itself validates cleanly.
    let (mut d, step0) = Driver::new(vec![operand(2)], ShowEdgesOptionsV1::default());
    let req = match step0.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let nil_doc_err = d
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: CorrelationV1 {
                session_id: SESSION,
                request_id: d.next_request,
                document_id: [0; 16],
                document_revision: REVISION,
            },
            value: EventValueV1::Parsed(ParsedInputV1::Cancel),
        })
        .unwrap_err();
    assert_eq!(nil_doc_err.code, ErrorCodeV1::InvalidIdentity);
    assert!(nil_doc_err.correlation.is_none());
    nil_doc_err
        .validate()
        .expect("emitted error passes ErrorV1::validate");

    // 3. Oversized proxy mesh (> MAX_PAYLOAD_BYTES) in ExactBrepAnalyzed is rejected.
    let mut big_obj = open_box_spec(obj_id(2), 0.0);
    big_obj.display_proxy = Some(DisplayProxyMesh {
        vertices: vec![[0.0, 0.0, 0.0]; 1_500_000],
        triangles: Vec::new(),
    });
    let oversized_err = d
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: correlation_for(SESSION, d.next_request, REVISION),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION,
                correlation: req.correlation,
                result: FamilyServiceResultV1::ExactBrepAnalyzed {
                    objects: vec![big_obj],
                },
            }),
        })
        .unwrap_err();
    assert_eq!(oversized_err.code, ErrorCodeV1::LimitExceeded);

    // Resolve properly at REVISION.
    d.resolve_service(&req);

    // 4. Advancing document revision after analysis rejects Mark with StaleRevision,
    //    while Cancel at the newer revision still closes cleanly.
    let stale_mark = d
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: correlation_for(SESSION, d.next_request, REVISION + 1),
            value: EventValueV1::Parsed(ParsedInputV1::Mark),
        })
        .unwrap_err();
    assert_eq!(stale_mark.code, ErrorCodeV1::StaleRevision);
    assert!(!d.session.is_closed());

    let cancel_after_rev_bump = d
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: correlation_for(SESSION, d.next_request, REVISION + 1),
            value: EventValueV1::Parsed(ParsedInputV1::Cancel),
        })
        .expect("Cancel remains valid when document revision advances");
    assert_eq!(cancel_after_rev_bump.outcome, StepOutcomeV1::Cancelled);
    assert_eq!(d.session.history_intent(), HistoryIntentV1::NoNewRecord);
}
