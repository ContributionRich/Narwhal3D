//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `DimOrdinate` V1 session (Issue #959).

use narwhal_command_core::other_commands::dim_ordinate::v1::*;
use narwhal_pure_core::unitformat::DisplayMode;

const SESSION: u64 = 959;
const DOCUMENT: [u8; 16] = [59; 16];
const REVISION: u64 = 3;

fn correlation_for(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn input_with(
    session_id: u64,
    revision: u64,
    cplane: CPlaneFrameV1,
    options: PersistentOptionsV1,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(session_id, 1, revision),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: DimOrdinateOperationV1::DimOrdinate,
            cplane,
            options,
        },
    }
}

struct Driver {
    session: Session,
    next_request: u64,
    revision: u64,
    session_id: u64,
}

impl Driver {
    fn new() -> Self {
        Self::with_options(
            SESSION,
            REVISION,
            CPlaneFrameV1::WORLD_TOP,
            PersistentOptionsV1::default(),
        )
    }

    fn with_options(
        session_id: u64,
        revision: u64,
        cplane: CPlaneFrameV1,
        options: PersistentOptionsV1,
    ) -> Self {
        let (session, step) = Session::begin(input_with(session_id, revision, cplane, options))
            .expect("valid DimOrdinate begin snapshot");
        assert_eq!(step.schema_version, SCHEMA_VERSION);
        assert_eq!(step.correlation.request_id, 1);
        Self {
            session,
            next_request: 2,
            revision,
            session_id,
        }
    }

    fn correlation(&self) -> CorrelationV1 {
        correlation_for(self.session_id, self.next_request, self.revision)
    }

    fn try_feed(&mut self, parsed: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let result = self.session.feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: self.correlation(),
            value: EventValueV1::Parsed(parsed),
        });
        if result.is_ok() {
            self.next_request += 1;
        }
        result
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        self.try_feed(parsed).expect("accepted event")
    }

    fn try_reply(&mut self, reply: ServiceReplyV1) -> Result<StepV1, ErrorV1> {
        let result = self.session.feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: self.correlation(),
            value: EventValueV1::ServiceReply(reply),
        });
        if result.is_ok() {
            self.next_request += 1;
        }
        result
    }

    fn reply(&mut self, reply: ServiceReplyV1) -> StepV1 {
        self.try_reply(reply).expect("accepted service reply")
    }
}

fn prompt(step: &StepV1) -> FamilyPromptV1 {
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => {
            assert!(diagnostic.is_none(), "unexpected diagnostic {diagnostic:?}");
            *prompt
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }
}

fn ready(step: &StepV1) -> PlanV1 {
    match &step.outcome {
        StepOutcomeV1::Ready { plan } => plan.clone(),
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn acceptance_repeat_loop_base_origin_absolute_x_and_y_ordinates() {
    let mut driver = Driver::new();
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::DimensionPoint)
    );

    // (25, 10) with vertical leader -> X = 25.0
    assert_eq!(
        prompt(&driver.feed(ParsedInputV1::Point([25.0, 10.0, 0.0]))),
        FamilyPromptV1::LeaderEnd
    );
    assert_eq!(
        prompt(&driver.feed(ParsedInputV1::Point([25.0, 35.0, 0.0]))),
        FamilyPromptV1::DimensionPoint
    );

    // (-5, 40) with vertical leader -> X = 5.0 (absolute, never negative)
    driver.feed(ParsedInputV1::Point([-5.0, 40.0, 0.0]));
    driver.feed(ParsedInputV1::Point([-5.0, 65.0, 0.0]));

    // (25, 10) with horizontal leader -> Y = 10.0
    driver.feed(ParsedInputV1::Point([25.0, 10.0, 0.0]));
    driver.feed(ParsedInputV1::Point([55.0, 10.0, 0.0]));

    // (-5, 40) with horizontal leader -> Y = 40.0
    driver.feed(ParsedInputV1::Point([-5.0, 40.0, 0.0]));
    driver.feed(ParsedInputV1::Point([30.0, 40.0, 0.0]));

    assert_eq!(driver.session.placed_count(), 4);

    // Enter finishes loop and emits ONE Undo step plan
    let plan = ready(&driver.feed(ParsedInputV1::Enter));
    plan.validate().expect("valid plan");
    assert!(driver.session.is_closed());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(
        driver.session.history_intent(),
        HistoryIntentV1::ExistingSingleRecordOnApply
    );

    match &plan.family {
        FamilyPlanV1::DimOrdinate {
            basepoint_used,
            dimensions,
            producer,
            ..
        } => {
            assert_eq!(*basepoint_used, [0.0, 0.0, 0.0]);
            assert_eq!(*producer, DimOrdinateProducerV1::ExactOrdinateAnnotation);
            assert_eq!(dimensions.len(), 4);
            assert_eq!(dimensions[0].axis, OrdinateAxisV1::X);
            assert_eq!(dimensions[0].value, 25.0);
            assert_eq!(dimensions[1].axis, OrdinateAxisV1::X);
            assert_eq!(dimensions[1].value, 5.0);
            assert_eq!(dimensions[2].axis, OrdinateAxisV1::Y);
            assert_eq!(dimensions[2].value, 10.0);
            assert_eq!(dimensions[3].axis, OrdinateAxisV1::Y);
            assert_eq!(dimensions[3].value, 40.0);
        }
    }
}

#[test]
fn acceptance_basepoint_10_10_for_run_only_and_reverts_while_options_persist() {
    // Run 1: set persistent options (XDatum, KinkOffset=2.5, AnnotationStyle) AND run-only Basepoint (10, 10)
    let mut run1 = Driver::new();
    assert_eq!(
        prompt(&run1.feed(ParsedInputV1::Text("XDatum".to_owned()))),
        FamilyPromptV1::DimensionPoint
    );
    assert_eq!(
        prompt(&run1.feed(ParsedInputV1::Text("KinkOffset".to_owned()))),
        FamilyPromptV1::KinkOffset
    );
    assert_eq!(
        prompt(&run1.feed(ParsedInputV1::Scalar(2.5))),
        FamilyPromptV1::DimensionPoint
    );
    assert_eq!(
        prompt(&run1.feed(ParsedInputV1::Text("AnnotationStyle".to_owned()))),
        FamilyPromptV1::AnnotationStyle
    );
    assert_eq!(
        prompt(
            &run1.feed(ParsedInputV1::SetAnnotationStyle(AnnotationStyleV1 {
                name: "CNC_Metric".to_owned(),
                display_mode: DisplayMode::Decimal,
                precision: 3,
                text_height: 4.0,
                arrow_size: 1.5,
            }))
        ),
        FamilyPromptV1::DimensionPoint
    );
    assert_eq!(
        prompt(&run1.feed(ParsedInputV1::Text("Basepoint".to_owned()))),
        FamilyPromptV1::Basepoint
    );
    assert_eq!(
        prompt(&run1.feed(ParsedInputV1::Point([10.0, 10.0, 0.0]))),
        FamilyPromptV1::DimensionPoint
    );
    assert_eq!(run1.session.effective_basepoint(), [10.0, 10.0, 0.0]);

    // Place (25, 10): with Basepoint (10, 10) and XDatum, X ordinate = |25 - 10| = 15.0
    // Pick horizontal leader (60, 10) to verify XDatum forces X even when leader is horizontal!
    run1.feed(ParsedInputV1::Point([25.0, 10.0, 0.0]));
    run1.feed(ParsedInputV1::Point([60.0, 20.0, 0.0]));
    let plan1 = ready(&run1.feed(ParsedInputV1::Enter));

    let next_persistent = match &plan1.family {
        FamilyPlanV1::DimOrdinate {
            basepoint_used,
            dimensions,
            next_persistent,
            ..
        } => {
            assert_eq!(*basepoint_used, [10.0, 10.0, 0.0]);
            assert_eq!(dimensions[0].axis, OrdinateAxisV1::X);
            assert_eq!(dimensions[0].value, 15.0);
            assert_eq!(dimensions[0].formatted_text, "15.000");
            assert_eq!(dimensions[0].kink_offset, 2.5);
            assert_eq!(dimensions[0].leader_cplane.len(), 4);
            assert_eq!(dimensions[0].style.name, "CNC_Metric");
            next_persistent.clone()
        }
    };

    // Run 2: fresh session initialized with next_persistent MUST keep XDatum, KinkOffset, AnnotationStyle,
    // while reverting Basepoint to CPlane origin (0, 0, 0)!
    let mut run2 = Driver::with_options(
        SESSION + 1,
        REVISION + 1,
        CPlaneFrameV1::WORLD_TOP,
        next_persistent,
    );
    assert_eq!(run2.session.effective_basepoint(), [0.0, 0.0, 0.0]);
    assert_eq!(
        run2.session.persistent_options().datum_mode,
        OrdinateDatumModeV1::XDatum
    );
    assert_eq!(run2.session.persistent_options().kink_offset, 2.5);
    assert_eq!(
        run2.session.persistent_options().annotation_style.name,
        "CNC_Metric"
    );

    run2.feed(ParsedInputV1::Point([25.0, 10.0, 0.0]));
    run2.feed(ParsedInputV1::Point([60.0, 10.0, 0.0]));
    let plan2 = ready(&run2.feed(ParsedInputV1::Enter));
    match &plan2.family {
        FamilyPlanV1::DimOrdinate {
            basepoint_used,
            dimensions,
            ..
        } => {
            assert_eq!(*basepoint_used, [0.0, 0.0, 0.0]);
            assert_eq!(dimensions[0].axis, OrdinateAxisV1::X);
            assert_eq!(dimensions[0].value, 25.0);
            assert_eq!(dimensions[0].formatted_text, "25.000");
        }
    }
}

#[test]
fn acceptance_exact_cylinder_hole_via_service_and_direct_master() {
    let mut driver = Driver::new();
    let hole_op = OperandRefV1 {
        object_id: [42; 16],
        revision: 3,
        component: Some(ComponentRefV1 {
            owner_id: [42; 16],
            kind: ComponentKindV1::Face,
            occurrence: 1,
            revision: 3,
        }),
    };

    let request = match driver.feed(ParsedInputV1::Operand(hole_op.clone())).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(
        request.correlation.kind,
        FamilyServiceKindV1::ResolveExactFeatureCenter
    );

    let exact_cx = 18.75_f64;
    let exact_cy = 12.125_f64;
    let step = driver.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result: FamilyServiceResultV1::ExactCenterResolved {
            center: [exact_cx, exact_cy, 0.0],
            source_kind: ServiceFeatureKindV1::AnalyticCylinderMaster,
        },
    });
    assert_eq!(prompt(&step), FamilyPromptV1::LeaderEnd);

    driver.feed(ParsedInputV1::Point([exact_cx, 40.0, 0.0]));

    // Also add an inline ExactCylinderMaster directly in the same loop
    let exact_r2 = 7.0_f64 * std::f64::consts::SQRT_2;
    driver.feed(ParsedInputV1::ExactCylinderMaster {
        axis_origin: [exact_r2, 5.0, 10.0],
        axis_direction: [0.0, 0.0, 1.0],
        radius: 2.0,
        axial_offset: None,
    });
    driver.feed(ParsedInputV1::Point([exact_r2, 25.0, 0.0]));

    let plan = ready(&driver.feed(ParsedInputV1::Enter));
    plan.validate().expect("valid cylinder ordinate plan");
    assert_eq!(plan.expected_operands, vec![hole_op]);

    match &plan.family {
        FamilyPlanV1::DimOrdinate { dimensions, .. } => {
            assert_eq!(dimensions.len(), 2);
            assert_eq!(
                dimensions[0].source,
                ExactGeometrySourceV1::AnalyticCylinderMaster
            );
            assert!((dimensions[0].value - exact_cx).abs() <= 1e-12);
            assert_eq!(
                dimensions[1].source,
                ExactGeometrySourceV1::AnalyticCylinderMaster
            );
            let rel_err = (dimensions[1].value - exact_r2).abs() / exact_r2;
            assert!(rel_err <= 1e-9);
        }
    }
}

#[test]
fn display_proxy_mesh_is_refused_both_directly_and_from_service() {
    let mut driver = Driver::new();
    let step = driver.feed(ParsedInputV1::DisplayProxyMesh);
    match step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::DimensionPoint);
            assert_eq!(err.code, ErrorCodeV1::DisplayProxyNotExact);
            assert!(err.retryable);
        }
        other => panic!("expected retryable refusal, got {other:?}"),
    }

    let op = OperandRefV1 {
        object_id: [99; 16],
        revision: 3,
        component: None,
    };
    let request = match driver.feed(ParsedInputV1::Operand(op)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let refused = driver.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result: FamilyServiceResultV1::ExactCenterResolved {
            center: [1.0, 2.0, 0.0],
            source_kind: ServiceFeatureKindV1::DisplayProxyMesh,
        },
    });
    match refused.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert_eq!(error.code, ErrorCodeV1::DisplayProxyNotExact);
            assert!(terminal);
        }
        other => panic!("expected Refused, got {other:?}"),
    }
    assert!(driver.session.is_closed());
    assert_eq!(
        driver.session.history_intent(),
        HistoryIntentV1::NoNewRecord
    );
}

#[test]
fn acceptance_cancel_at_any_prompt_leaves_document_unchanged() {
    // 1. Cancel at initial DimensionPoint
    let mut d1 = Driver::new();
    assert_eq!(
        d1.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    );
    assert!(d1.session.is_closed());
    assert_eq!(d1.session.placed_count(), 0);
    assert_eq!(d1.session.history_intent(), HistoryIntentV1::NoNewRecord);

    // 2. Place one dimension, start a second, then cancel at LeaderEnd -> discards all!
    let mut d2 = Driver::new();
    d2.feed(ParsedInputV1::Point([10.0, 20.0, 0.0]));
    d2.feed(ParsedInputV1::Point([10.0, 40.0, 0.0]));
    assert_eq!(d2.session.placed_count(), 1);
    d2.feed(ParsedInputV1::Point([30.0, 5.0, 0.0]));
    assert_eq!(d2.session.prompt(), Some(FamilyPromptV1::LeaderEnd));
    assert_eq!(
        d2.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    );
    assert!(d2.session.is_closed());
    assert_eq!(d2.session.placed_count(), 0);
    assert_eq!(d2.session.history_intent(), HistoryIntentV1::NoNewRecord);

    // 3. Cancel while waiting on AwaitService
    let mut d3 = Driver::new();
    let op = OperandRefV1 {
        object_id: [11; 16],
        revision: 3,
        component: None,
    };
    d3.feed(ParsedInputV1::Operand(op));
    assert!(d3.session.pending_service().is_some());
    assert_eq!(
        d3.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    );
    assert!(d3.session.is_closed());
    assert_eq!(d3.session.history_intent(), HistoryIntentV1::NoNewRecord);

    // 4. Cancel inside Basepoint / KinkOffset / AnnotationStyle option prompts
    let mut d4 = Driver::new();
    d4.feed(ParsedInputV1::BeginBasepointOption);
    assert_eq!(d4.session.prompt(), Some(FamilyPromptV1::Basepoint));
    assert_eq!(
        d4.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    );
    assert_eq!(d4.session.history_intent(), HistoryIntentV1::NoNewRecord);

    // 5. Enter at DimensionPoint with 0 placed dimensions emits NoChange (no undo record)
    let mut d5 = Driver::new();
    assert_eq!(
        d5.feed(ParsedInputV1::Enter).outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NoDimensionsPlaced
        }
    );
    assert!(d5.session.is_closed());
    assert_eq!(d5.session.history_intent(), HistoryIntentV1::NoNewRecord);
}

#[test]
fn non_finite_and_invalid_correlation_are_rejected_without_advancing_session() {
    let mut driver = Driver::new();
    let err = driver
        .try_feed(ParsedInputV1::Point([f64::NAN, 0.0, 0.0]))
        .expect_err("NaN must be rejected");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert!(!err.retryable);
    // Watermark did not advance, so next_request is still valid
    assert_eq!(
        prompt(&driver.feed(ParsedInputV1::Point([5.0, 5.0, 0.0]))),
        FamilyPromptV1::LeaderEnd
    );

    // Duplicate request is rejected
    let dup = driver.session.feed(EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, 2, REVISION),
        value: EventValueV1::Parsed(ParsedInputV1::Cancel),
    });
    assert_eq!(dup.unwrap_err().code, ErrorCodeV1::DuplicateRequest);
}

#[test]
fn review_hardening_budgets_consume_ids_actions_and_refusal_retryable() {
    // 1. Sub-prompts advertise empty actions; DimensionPoint advertises all actions.
    let mut d = Driver::new();
    match d.feed(ParsedInputV1::BeginBasepointOption).outcome {
        StepOutcomeV1::AwaitInput {
            prompt, actions, ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::Basepoint);
            assert!(actions.is_empty());
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }
    d.feed(ParsedInputV1::Enter);

    // 2. NamedRefusal with retryable=true normalizes to retryable=false on terminal refusal.
    let op = OperandRefV1 {
        object_id: [7; 16],
        revision: REVISION,
        component: None,
    };
    let req = match d.feed(ParsedInputV1::Operand(op)).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    // Revision jump while operand is pending fails with StaleRevision without closing session.
    let stale = d.session.feed(EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, d.next_request, REVISION + 1),
        value: EventValueV1::Parsed(ParsedInputV1::Cancel),
    });
    assert_eq!(stale.unwrap_err().code, ErrorCodeV1::StaleRevision);

    let refused = d.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: SCHEMA_VERSION,
                code: ErrorCodeV1::InvalidExactGeometry,
                correlation: None,
                field: FamilyFieldV1::Operand,
                diagnostic: "exact geometry unavailable".to_owned(),
                retryable: true,
            },
        }),
    });
    match refused.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert!(!error.retryable);
        }
        other => panic!("expected Refused, got {other:?}"),
    }

    // 3. PlanV1::validate rejects non-empty consume_ids.
    let mut d_plan = Driver::new();
    d_plan.feed(ParsedInputV1::Point([5.0, 5.0, 0.0]));
    d_plan.feed(ParsedInputV1::Point([5.0, 20.0, 0.0]));
    let mut bad_plan = ready(&d_plan.feed(ParsedInputV1::Enter));
    bad_plan.consume_ids.push([1; 16]);
    assert_eq!(
        bad_plan.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );

    // 4. Budget check prevents staging a placement that would make Enter fail MAX_PAYLOAD_BYTES.
    let mut d_budget = Driver::new();
    let long_style = AnnotationStyleV1 {
        name: "S".repeat(MAX_TEXT_BYTES),
        display_mode: DisplayMode::Decimal,
        precision: 2,
        text_height: 3.0,
        arrow_size: 1.5,
    };
    d_budget.feed(ParsedInputV1::SetAnnotationStyle(long_style));
    let mut hit_limit = false;
    for i in 0..2050 {
        d_budget.feed(ParsedInputV1::Point([1.0, i as f64, 0.0]));
        let step = d_budget.feed(ParsedInputV1::Point([1.0, (i as f64) + 10.0, 0.0]));
        if let StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } = step.outcome
        {
            assert_eq!(err.code, ErrorCodeV1::LimitExceeded);
            assert!(err.retryable);
            hit_limit = true;
            break;
        }
    }
    assert!(
        hit_limit,
        "expected payload budget check to reject before staging"
    );
    // Earlier valid batch can still be committed via Enter!
    let committed = ready(&d_budget.feed(ParsedInputV1::Enter));
    committed.validate().expect("committed batch within budget");
}
