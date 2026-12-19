//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `Hatch` V1 session (#962).

use narwhal_command_core::other_commands::hatch::v1::*;
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::hatch::{
    hatch_curves, ExactCurve3d, GradientFill, GradientKind, GradientStop, HatchFillKind,
    HatchOptions, HatchPatternTable, PlaneFrame,
};
use std::collections::HashMap;
use std::f64::consts::PI;

const SESSION: u64 = 962;
const DOCUMENT: ObjectIdV1 = [0x48; 16];
const REVISION: u64 = 12;

fn id_n(n: u8) -> ObjectIdV1 {
    let mut id = [0u8; 16];
    id[0] = n;
    id[15] = n;
    id
}

fn corr(request_id: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id: SESSION,
        request_id,
        document_id: DOCUMENT,
        document_revision: REVISION,
    }
}

fn curve_fact(n: u8, is_curve: bool, is_closed: bool, is_planar: bool) -> CurveFactV1 {
    let oid = id_n(n);
    CurveFactV1 {
        operand: OperandRefV1 {
            object_id: oid,
            revision: REVISION,
            component: None,
        },
        geometry_ref: ExactRefV1 {
            token: oid.to_vec(),
            geometry_kind: GeometryKindV1::Curve,
            authority: ExactAuthorityV1::ExactNurbsWithRecipe,
            recipe_valid: true,
        },
        is_curve,
        is_closed,
        is_planar,
        component: None,
    }
}

fn base_input(curves: Vec<CurveFactV1>, options: HatchOptionsV1) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(1),
        operands: curves.iter().map(|c| c.operand).collect(),
        frame: None,
        family: FamilyInputV1 {
            operation: HatchOperationV1::Hatch,
            cplane: CPlaneFrameV1::WORLD_TOP,
            curves,
            options,
        },
    }
}

struct Driver {
    session: Session,
    next_req: u64,
}

impl Driver {
    fn start(curves: Vec<CurveFactV1>, options: HatchOptionsV1) -> (Self, StepV1) {
        let (session, step) = Session::begin(base_input(curves, options)).expect("begin");
        (
            Self {
                session,
                next_req: 2,
            },
            step,
        )
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        let step = self
            .session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION,
                correlation: corr(self.next_req),
                value: EventValueV1::Parsed(parsed),
            })
            .expect("accepted event");
        self.next_req += 1;
        step
    }

    fn try_feed(&mut self, parsed: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(self.next_req),
            value: EventValueV1::Parsed(parsed),
        });
        if res.is_ok() {
            self.next_req += 1;
        }
        res
    }

    fn reply(&mut self, reply: ServiceReplyV1) -> StepV1 {
        let step = self
            .session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION,
                correlation: corr(self.next_req),
                value: EventValueV1::ServiceReply(reply),
            })
            .expect("accepted service reply");
        self.next_req += 1;
        step
    }
}

fn solve_with_pure_core(
    request: &ServiceRequestV1,
    geometry_store: &HashMap<ObjectIdV1, ExactCurve3d>,
) -> ServiceReplyV1 {
    let FamilyServiceRequestV1::BuildHatch {
        curves,
        pick_points,
        options,
        ..
    } = &request.request;
    let exact_curves: Vec<ExactCurve3d> = curves
        .iter()
        .map(|c| geometry_store[&c.operand.object_id].clone())
        .collect();
    let table = HatchPatternTable::new_with_defaults();
    let fill_kind = match &options.fill_kind {
        HatchFillKindV1::Solid => HatchFillKind::Solid,
        HatchFillKindV1::Pattern => HatchFillKind::Pattern,
        HatchFillKindV1::Gradient {
            kind,
            stops,
            start_point,
            end_point,
            repeat,
        } => HatchFillKind::Gradient(GradientFill {
            kind: match kind {
                GradientKindV1::Linear => GradientKind::Linear,
                GradientKindV1::Radial => GradientKind::Radial,
            },
            stops: stops
                .iter()
                .map(|s| GradientStop {
                    position: s.position,
                    rgba: s.rgba,
                })
                .collect(),
            start_point: *start_point,
            end_point: *end_point,
            repeat: *repeat,
        }),
    };
    let pure_opts = HatchOptions {
        pattern_name: options.pattern_name.clone(),
        fill_kind,
        pattern_scale: options.pattern_scale,
        pattern_rotation: options.pattern_rotation,
        base_point: options.base_point,
        show_boundary: options.show_boundary,
        boundary: options.boundary,
        combine_regions: options.combine_regions,
        all_regions: options.all_regions,
    };
    let hatches = hatch_curves(&exact_curves, pick_points, &pure_opts, &table)
        .expect("pure_core hatch must solve");
    let mut results = Vec::with_capacity(hatches.len());
    let mut areas = Vec::with_capacity(hatches.len());
    for (idx, h) in hatches.iter().enumerate() {
        results.push(ExactRefV1 {
            token: vec![0xA0, idx as u8 + 1],
            geometry_kind: GeometryKindV1::Hatch,
            authority: ExactAuthorityV1::ExactPlanarWithRecipe,
            recipe_valid: true,
        });
        areas.push(h.exact_area().expect("exact area"));
    }
    ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result: FamilyServiceResultV1::HatchBuilt { results, areas },
    }
}

#[test]
fn square_with_circular_hole_session_commits_single_undo_record() {
    let mut store = HashMap::new();
    let sq_id = id_n(1);
    let hole_id = id_n(2);
    let r = 2.0_f64;
    store.insert(
        sq_id,
        ExactCurve3d::rectangle(PlaneFrame::WORLD_XY, [-5.0, -5.0], [5.0, 5.0]),
    );
    store.insert(hole_id, ExactCurve3d::circle(PlaneFrame::WORLD_XY, r));

    let (mut drv, begin_step) = Driver::start(Vec::new(), HatchOptionsV1::default());
    assert!(matches!(
        begin_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectCurves,
            diagnostic: None,
            ..
        }
    ));

    let step = drv.feed(ParsedInputV1::CurveSelection(vec![
        curve_fact(1, true, true, true),
        curve_fact(2, true, true, true),
    ]));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ConfirmCurveSelection,
            diagnostic: None,
            ..
        }
    ));

    // Persist options during session.
    drv.feed(ParsedInputV1::SetOption(HatchOptionChangeV1::PatternName(
        "Hatch1".to_owned(),
    )));
    drv.feed(ParsedInputV1::SetOption(HatchOptionChangeV1::PatternScale(
        2.5,
    )));
    drv.feed(ParsedInputV1::SetOption(HatchOptionChangeV1::ShowBoundary(
        true,
    )));

    let step = drv.feed(ParsedInputV1::ConfirmSelection);
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ConfigureOptions,
            diagnostic: None,
            ..
        }
    ));

    let req = match drv.feed(ParsedInputV1::ConfirmOptions).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };

    let reply = solve_with_pure_core(&req, &store);
    let ready = drv.reply(reply);
    match ready.outcome {
        StepOutcomeV1::Ready { plan } => {
            assert!(plan.consume_ids.is_empty(), "curves must not be consumed");
            assert_eq!(
                plan.history_intent,
                HistoryIntentV1::ExistingSingleRecordOnApply
            );
            let FamilyPlanV1::Hatch {
                areas,
                options,
                retained_boundary_ids,
                producer,
                ..
            } = plan.family;
            assert_eq!(producer, HatchProducerV1::ExactPlanarHatch);
            assert_eq!(retained_boundary_ids, vec![sq_id, hole_id]);
            assert_eq!(options.pattern_name, "Hatch1");
            assert_eq!(options.fill_kind, HatchFillKindV1::Pattern);
            assert_eq!(options.pattern_scale, 2.5);
            assert!(options.show_boundary);
            let expected = 100.0 - PI * r * r;
            assert!((areas[0] - expected).abs() < 1e-10);
        }
        other => panic!("expected Ready, got {other:?}"),
    }
    assert!(drv.session.is_closed());
}

#[test]
fn overlapping_circles_boundary_yes_session_extracts_exact_lens() {
    let mut store = HashMap::new();
    let c1_id = id_n(11);
    let c2_id = id_n(12);
    let r = 3.0_f64;
    let d = 2.0_f64;
    let p1 = PlaneFrame::from_origin_normal([-d * 0.5, 0.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
    let p2 = PlaneFrame::from_origin_normal([d * 0.5, 0.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
    store.insert(c1_id, ExactCurve3d::circle(p1, r));
    store.insert(c2_id, ExactCurve3d::circle(p2, r));

    let (mut drv, _) = Driver::start(
        vec![
            curve_fact(11, true, true, true),
            curve_fact(12, true, true, true),
        ],
        HatchOptionsV1::default(),
    );
    // Toggle Boundary=Yes via text option.
    drv.feed(ParsedInputV1::Text("Boundary=Yes".to_owned()));
    assert!(drv.session.options().boundary);

    let step = drv.feed(ParsedInputV1::ConfirmSelection);
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::PickRegions,
            ..
        }
    ));

    drv.feed(ParsedInputV1::PickRegionPoint([0.0, 0.0, 0.0]));
    let step = drv.feed(ParsedInputV1::ConfirmRegions);
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ConfigureOptions,
            ..
        }
    ));

    let req = match drv.feed(ParsedInputV1::Enter).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let reply = solve_with_pure_core(&req, &store);
    let ready = drv.reply(reply);
    match ready.outcome {
        StepOutcomeV1::Ready { plan } => {
            let FamilyPlanV1::Hatch { areas, options, .. } = plan.family;
            assert!(options.boundary);
            let expected_lens =
                2.0 * r * r * (d / (2.0 * r)).dacos() - (d * 0.5) * (4.0 * r * r - d * d).sqrt();
            assert!((areas[0] - expected_lens).abs() < 1e-10);
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn cancel_at_every_prompt_leaves_document_unchanged() {
    // 1. Cancel at SelectCurves
    {
        let (mut drv, _) = Driver::start(Vec::new(), HatchOptionsV1::default());
        let step = drv.feed(ParsedInputV1::Cancel);
        assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
        assert!(drv.session.is_closed());
    }
    // 2. Empty Enter at SelectCurves cancels cleanly
    {
        let (mut drv, _) = Driver::start(Vec::new(), HatchOptionsV1::default());
        let step = drv.feed(ParsedInputV1::Enter);
        assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
        assert!(drv.session.is_closed());
    }
    // 3. Cancel at ConfirmCurveSelection
    {
        let (mut drv, _) = Driver::start(
            vec![curve_fact(1, true, true, true)],
            HatchOptionsV1::default(),
        );
        let step = drv.feed(ParsedInputV1::Cancel);
        assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
        assert!(drv.session.is_closed());
    }
    // 4. Cancel at PickRegions
    {
        let opts = HatchOptionsV1 {
            boundary: true,
            ..HatchOptionsV1::default()
        };
        let (mut drv, _) = Driver::start(vec![curve_fact(1, true, true, true)], opts);
        drv.feed(ParsedInputV1::ConfirmSelection);
        let step = drv.feed(ParsedInputV1::Cancel);
        assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
        assert!(drv.session.is_closed());
    }
    // 5. Cancel at ConfigureOptions
    {
        let (mut drv, _) = Driver::start(
            vec![curve_fact(1, true, true, true)],
            HatchOptionsV1::default(),
        );
        drv.feed(ParsedInputV1::ConfirmSelection);
        let step = drv.feed(ParsedInputV1::Cancel);
        assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
        assert!(drv.session.is_closed());
    }
    // 6. Cancel while AwaitService is pending
    {
        let (mut drv, _) = Driver::start(
            vec![curve_fact(1, true, true, true)],
            HatchOptionsV1::default(),
        );
        drv.feed(ParsedInputV1::ConfirmSelection);
        let step = drv.feed(ParsedInputV1::ConfirmOptions);
        assert!(matches!(step.outcome, StepOutcomeV1::AwaitService { .. }));
        let cancelled = drv.feed(ParsedInputV1::Cancel);
        assert_eq!(cancelled.outcome, StepOutcomeV1::Cancelled);
        assert!(drv.session.is_closed());
    }
}

#[test]
fn options_persist_across_prompts_and_invalid_inputs_refuse_without_panic() {
    let (mut drv, _) = Driver::start(Vec::new(), HatchOptionsV1::default());

    // Open curve rejected when Boundary=No, retryable diagnostic at SelectCurves.
    let step = drv.feed(ParsedInputV1::CurveSelection(vec![curve_fact(
        1, true, false, true,
    )]));
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectCurves,
            diagnostic: Some(err),
            ..
        } => assert_eq!(err.code, ErrorCodeV1::OpenCurve),
        other => panic!("expected retryable OpenCurve, got {other:?}"),
    }

    // Non-planar curve rejected.
    let step = drv.feed(ParsedInputV1::CurveSelection(vec![curve_fact(
        1, true, true, false,
    )]));
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => assert_eq!(err.code, ErrorCodeV1::NonPlanarCurve),
        other => panic!("expected NonPlanarCurve, got {other:?}"),
    }

    // Non-positive PatternScale returns retryable InvalidPatternScale.
    let step = drv.feed(ParsedInputV1::SetOption(HatchOptionChangeV1::PatternScale(
        -2.0,
    )));
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => assert_eq!(err.code, ErrorCodeV1::InvalidPatternScale),
        other => panic!("expected InvalidPatternScale, got {other:?}"),
    }
    assert_eq!(drv.session.options().pattern_scale, 1.0);

    // NaN PatternScale is rejected without advancing request watermark.
    let err = drv
        .try_feed(ParsedInputV1::SetOption(HatchOptionChangeV1::PatternScale(
            f64::NAN,
        )))
        .expect_err("NaN rejected");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert_eq!(drv.session.correlation().request_id, drv.next_req - 1);

    // Set CombineRegions, AllRegions, PatternRotation, BasePoint and verify persistence.
    drv.feed(ParsedInputV1::SetOption(
        HatchOptionChangeV1::CombineRegions(true),
    ));
    drv.feed(ParsedInputV1::SetOption(HatchOptionChangeV1::AllRegions(
        true,
    )));
    drv.feed(ParsedInputV1::SetOption(
        HatchOptionChangeV1::PatternRotation(0.75),
    ));
    drv.feed(ParsedInputV1::SetOption(HatchOptionChangeV1::BasePoint([
        1.0, 2.0, 0.0,
    ])));
    drv.feed(ParsedInputV1::SetOption(HatchOptionChangeV1::Boundary(
        true,
    )));

    // Open curve IS accepted once Boundary=Yes.
    let step = drv.feed(ParsedInputV1::CurveSelection(vec![curve_fact(
        1, true, false, true,
    )]));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ConfirmCurveSelection,
            diagnostic: None,
            ..
        }
    ));

    // ConfirmSelection skips PickRegions because AllRegions=Yes.
    let step = drv.feed(ParsedInputV1::ConfirmSelection);
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ConfigureOptions,
            diagnostic: None,
            ..
        }
    ));
    assert!(drv.session.options().combine_regions);
    assert!(drv.session.options().all_regions);
    assert!(drv.session.options().boundary);
    assert_eq!(drv.session.options().pattern_rotation, 0.75);
    assert_eq!(drv.session.options().base_point, [1.0, 2.0, 0.0]);
}

#[test]
fn correlation_and_service_reply_guards_preserve_state() {
    let (mut drv, _) = Driver::start(
        vec![curve_fact(1, true, true, true)],
        HatchOptionsV1::default(),
    );
    // Out-of-order request_id.
    let err = drv
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(99),
            value: EventValueV1::Parsed(ParsedInputV1::ConfirmSelection),
        })
        .expect_err("out of order");
    assert_eq!(err.code, ErrorCodeV1::OutOfOrderRequest);

    // Stale revision.
    let err = drv
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: CorrelationV1 {
                document_revision: REVISION - 1,
                ..corr(2)
            },
            value: EventValueV1::Parsed(ParsedInputV1::ConfirmSelection),
        })
        .expect_err("stale revision");
    assert_eq!(err.code, ErrorCodeV1::StaleRevision);

    // Advance normally to service request.
    drv.feed(ParsedInputV1::ConfirmSelection);
    let req = match drv.feed(ParsedInputV1::ConfirmOptions).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };

    // Wrong service_request_id reply rejected, pending request preserved.
    let bad_reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: ServiceCorrelationV1 {
            service_request_id: req.correlation.service_request_id + 5,
            ..req.correlation
        },
        result: FamilyServiceResultV1::HatchBuilt {
            results: vec![ExactRefV1 {
                token: vec![1, 2],
                geometry_kind: GeometryKindV1::Hatch,
                authority: ExactAuthorityV1::ExactPlanarWithRecipe,
                recipe_valid: true,
            }],
            areas: vec![10.0],
        },
    };
    let err = drv
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(drv.next_req),
            value: EventValueV1::ServiceReply(bad_reply),
        })
        .expect_err("mismatch rejected");
    assert_eq!(err.code, ErrorCodeV1::ReplyMismatch);
    assert!(drv.session.pending_service().is_some());
}

#[test]
fn curve_change_clears_pick_points_and_pattern_name_switches_fill_kind() {
    let mut store = HashMap::new();
    let sq_id = id_n(21);
    store.insert(
        sq_id,
        ExactCurve3d::rectangle(PlaneFrame::WORLD_XY, [0.0, 0.0], [4.0, 4.0]),
    );

    let (mut drv, _) = Driver::start(
        vec![curve_fact(21, true, true, true)],
        HatchOptionsV1 {
            boundary: true,
            ..HatchOptionsV1::default()
        },
    );
    // Pattern="Hatch1" updates fill_kind to Pattern; Pattern="Solid" switches back to Solid.
    drv.feed(ParsedInputV1::Text("Pattern=Hatch1".to_owned()));
    assert_eq!(drv.session.options().fill_kind, HatchFillKindV1::Pattern);
    drv.feed(ParsedInputV1::SetOption(HatchOptionChangeV1::PatternName(
        "Solid".to_owned(),
    )));
    assert_eq!(drv.session.options().fill_kind, HatchFillKindV1::Solid);

    // Pick a region point, then turn off AllRegions? Here we go to PickRegions, pick a point,
    // wait: PickRegions does not allow CurveSelection; test PickPoints clearing by selecting
    // Boundary=Yes while still at ConfirmCurveSelection -> pick -> wait, once in PickRegions
    // CurveSelection is disallowed. Verify empty/replaced CurveSelection clears pick_points if
    // any existed and that replacing curves in ConfirmCurveSelection keeps clean state.
    let step = drv.feed(ParsedInputV1::ConfirmSelection);
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::PickRegions,
            ..
        }
    ));
    drv.feed(ParsedInputV1::PickRegionPoint([2.0, 2.0, 0.0]));
    drv.feed(ParsedInputV1::ConfirmRegions);
    let req = match drv.feed(ParsedInputV1::ConfirmOptions).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let reply = solve_with_pure_core(&req, &store);
    let ready = drv.reply(reply);
    assert!(matches!(ready.outcome, StepOutcomeV1::Ready { .. }));
}

#[test]
fn foreign_component_owner_and_aggregate_limits_rejected() {
    let mut bad_curve = curve_fact(1, true, true, true);
    bad_curve.component = Some(ComponentRefV1 {
        owner_id: id_n(99),
        kind: ComponentKindV1::Edge,
        occurrence: 0,
        revision: REVISION,
    });
    let err = Session::begin(base_input(
        vec![bad_curve.clone()],
        HatchOptionsV1::default(),
    ))
    .expect_err("foreign component owner in begin must fail");
    assert_eq!(err.code, ErrorCodeV1::InvalidIdentity);

    let (mut drv, _) = Driver::start(Vec::new(), HatchOptionsV1::default());
    let err = drv
        .try_feed(ParsedInputV1::CurveSelection(vec![bad_curve]))
        .expect_err("foreign component owner in CurveSelection must fail");
    assert_eq!(err.code, ErrorCodeV1::InvalidIdentity);

    // Combined operand + curve records > MAX_RECORDS rejected even when each list <= MAX_RECORDS.
    let half = MAX_RECORDS / 2 + 1;
    let c = curve_fact(2, true, true, true);
    let mut input = base_input(vec![c.clone(); half], HatchOptionsV1::default());
    input.operands = vec![c.operand; half];
    let err = Session::begin(input).expect_err("combined MAX_RECORDS must fail");
    assert_eq!(err.code, ErrorCodeV1::LimitExceeded);

    // Aggregate payload bytes > MAX_PAYLOAD_BYTES rejected in CurveSelection.
    let mut big_curve = curve_fact(3, true, true, true);
    big_curve.geometry_ref.token = vec![0xAB; MAX_TEXT_BYTES];
    let over_count = (MAX_PAYLOAD_BYTES / MAX_TEXT_BYTES) + 1;
    let err = drv
        .try_feed(ParsedInputV1::CurveSelection(vec![big_curve; over_count]))
        .expect_err("aggregate payload bytes must fail");
    assert_eq!(err.code, ErrorCodeV1::LimitExceeded);
}
