//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline Leader V1 session (#963).

use narwhal_command_core::other_commands::leader::v1::*;

const SESSION: u64 = 963;
const DOCUMENT: [u8; 16] = [0x42; 16];
const REVISION: u64 = 12;

fn correlation_for(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn input_with_options(options: LeaderOptionsV1) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, 1, REVISION),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: LeaderOperationV1::Leader,
            cplane: CPlaneFrameV1::WORLD_TOP,
            options,
        },
    }
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

struct Driver {
    session: Session,
    next_request: u64,
    revision: u64,
    session_id: u64,
}

impl Driver {
    fn new() -> Self {
        Self::with_options(LeaderOptionsV1::default())
    }

    fn with_options(options: LeaderOptionsV1) -> Self {
        let (session, step) =
            Session::begin(input_with_options(options)).expect("valid initial snapshot");
        assert_eq!(step.schema_version, SCHEMA_VERSION);
        assert_eq!(step.correlation.request_id, 1);
        Self {
            session,
            next_request: 2,
            revision: REVISION,
            session_id: SESSION,
        }
    }

    fn correlation(&self) -> CorrelationV1 {
        correlation_for(self.session_id, self.next_request, self.revision)
    }

    fn try_feed(&mut self, value: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: self.correlation(),
            value,
        });
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }

    fn feed(&mut self, value: ParsedInputV1) -> StepV1 {
        self.try_feed(value).expect("accepted event")
    }
}

fn prompt_and_diag(step: &StepV1) -> (FamilyPromptV1, Option<ErrorV1>) {
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => (*prompt, diagnostic.clone()),
        other => panic!("expected AwaitInput, got {other:?}"),
    }
}

fn ready_plan(step: &StepV1) -> PlanV1 {
    match &step.outcome {
        StepOutcomeV1::Ready { plan } => plan.clone(),
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn three_point_leader_emits_two_segments_arrow_at_first_and_text_at_last_plus_gap() {
    let gap = 1.25;
    let mut driver = Driver::with_options(LeaderOptionsV1 {
        text_gap: gap,
        ..LeaderOptionsV1::default()
    });

    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::ArrowPoint));

    let s1 = driver.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    assert_eq!(
        prompt_and_diag(&s1),
        (FamilyPromptV1::NextPoint { point_count: 1 }, None)
    );

    let s2 = driver.feed(ParsedInputV1::Point([10.0, 10.0, 0.0]));
    assert_eq!(
        prompt_and_diag(&s2),
        (FamilyPromptV1::NextPoint { point_count: 2 }, None)
    );

    let s3 = driver.feed(ParsedInputV1::Point([20.0, 10.0, 0.0]));
    assert_eq!(
        prompt_and_diag(&s3),
        (FamilyPromptV1::NextPoint { point_count: 3 }, None)
    );

    let s4 = driver.feed(ParsedInputV1::Enter);
    assert_eq!(prompt_and_diag(&s4), (FamilyPromptV1::LeaderText, None));

    let s5 = driver.feed(ParsedInputV1::LeaderText(
        "Note line 1\nNote line 2".to_owned(),
    ));
    let plan = ready_plan(&s5);
    plan.validate().expect("valid leader plan");

    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(plan.undo_transaction_count, 1);
    assert!(plan.consume_ids.is_empty());

    let FamilyPlanV1::Leader(leader_plan) = &plan.family;
    assert_eq!(
        leader_plan.producer,
        LeaderProducerV1::ExactLeaderAnnotation
    );
    assert_eq!(leader_plan.geometry.segments.len(), 2);
    assert_eq!(leader_plan.geometry.arrow_tip, [0.0, 0.0, 0.0]);
    assert_eq!(leader_plan.geometry.last_point, [20.0, 10.0, 0.0]);
    assert!(
        dist3(
            leader_plan.geometry.text_attachment_point,
            [20.0 + gap, 10.0, 0.0]
        ) < 1e-12,
        "expected attachment at (20+gap, 10, 0), got {:?}",
        leader_plan.geometry.text_attachment_point
    );
    assert_eq!(
        leader_plan.text_lines,
        vec!["Note line 1".to_owned(), "Note line 2".to_owned()]
    );

    let decoded = decode_leader_record_v1(&leader_plan.encoded_record).expect("round-trip decode");
    assert_eq!(decoded, leader_plan.geometry);
    assert!(driver.session.is_closed());
}

#[test]
fn undo_removes_last_point_and_can_return_to_arrow_point() {
    let mut driver = Driver::new();

    // Undo at ArrowPoint has nothing to undo.
    let err_step = driver.feed(ParsedInputV1::Undo);
    let (p, d) = prompt_and_diag(&err_step);
    assert_eq!(p, FamilyPromptV1::ArrowPoint);
    assert_eq!(d.expect("diag").code, ErrorCodeV1::NothingToUndo);

    driver.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::Point([5.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::Point([99.0, 99.0, 0.0]));
    assert_eq!(driver.session.points().len(), 3);

    // Undo removes (99, 99, 0).
    let s_undo = driver.feed(ParsedInputV1::Text("Undo".to_owned()));
    assert_eq!(
        prompt_and_diag(&s_undo),
        (FamilyPromptV1::NextPoint { point_count: 2 }, None)
    );
    assert_eq!(driver.session.points(), &[[0.0, 0.0, 0.0], [5.0, 0.0, 0.0]]);

    // Undo twice more returns to ArrowPoint.
    driver.feed(ParsedInputV1::Undo);
    let s_back = driver.feed(ParsedInputV1::Undo);
    assert_eq!(prompt_and_diag(&s_back), (FamilyPromptV1::ArrowPoint, None));
    assert!(driver.session.points().is_empty());

    // Pick new points and complete cleanly.
    driver.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::Point([10.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::Enter);
    let plan = ready_plan(&driver.feed(ParsedInputV1::Text("Done".to_owned())));
    let FamilyPlanV1::Leader(lp) = plan.family;
    assert_eq!(lp.geometry.points, vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]]);
}

#[test]
fn arrow_snap_requires_exact_geometry_and_refuses_mesh_proxy() {
    let mut driver = Driver::new();
    let mesh_attempt = driver.feed(ParsedInputV1::PointWithSnap {
        point: [1.0, 2.0, 3.0],
        snap: SnapSourceV1::MeshProxy,
    });
    let (p, d) = prompt_and_diag(&mesh_attempt);
    assert_eq!(p, FamilyPromptV1::ArrowPoint);
    assert_eq!(d.expect("diag").code, ErrorCodeV1::MeshProxySnapRefused);
    assert!(driver.session.points().is_empty());

    let edge_ref = OperandRefV1 {
        object_id: [0xAB; 16],
        revision: 4,
        component: Some(ComponentRefV1 {
            owner_id: [0xAB; 16],
            kind: ComponentKindV1::Edge,
            occurrence: 0,
            revision: 4,
        }),
    };
    driver.feed(ParsedInputV1::PointWithSnap {
        point: [0.0, 0.0, 0.0],
        snap: SnapSourceV1::ExactMasterEdge(edge_ref.clone()),
    });
    driver.feed(ParsedInputV1::Point([10.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::Enter);
    let plan = ready_plan(&driver.feed(ParsedInputV1::LeaderText("Edge".to_owned())));
    assert_eq!(plan.expected_operands, vec![edge_ref.clone()]);
    let FamilyPlanV1::Leader(lp) = plan.family;
    assert_eq!(lp.arrow_snap, SnapSourceV1::ExactMasterEdge(edge_ref));
}

#[test]
fn cancel_at_any_prompt_leaves_document_unchanged_and_persists_options() {
    // 1. Cancel at ArrowPoint after changing options -> Cancelled, no plan, options persisted.
    let mut d1 = Driver::new();
    d1.feed(ParsedInputV1::SetOption(LeaderOptionValueV1::TextGap(2.5)));
    d1.feed(ParsedInputV1::SetOption(LeaderOptionValueV1::FontName(
        "Liberation Mono".to_owned(),
    )));
    let cancel1 = d1.feed(ParsedInputV1::Cancel);
    assert_eq!(cancel1.outcome, StepOutcomeV1::Cancelled);
    assert!(d1.session.is_closed());

    // Caller carries persisted options into the next session.
    let persisted = d1.session.options().clone();
    assert_eq!(persisted.text_gap, 2.5);
    assert_eq!(persisted.font_name, "Liberation Mono");

    // 2. Cancel at NextPoint -> Cancelled, options persisted.
    let mut d2 = Driver::with_options(persisted.clone());
    d2.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    d2.feed(ParsedInputV1::SelectOption(LeaderOptionKeyV1::ArrowSize));
    d2.feed(ParsedInputV1::Scalar(3.0));
    let cancel2 = d2.feed(ParsedInputV1::Cancel);
    assert_eq!(cancel2.outcome, StepOutcomeV1::Cancelled);
    assert_eq!(d2.session.options().arrow_size, 3.0);

    // 3. Cancel at LeaderText -> Cancelled, options still persisted, and new session uses them.
    let mut d3 = Driver::with_options(d2.session.options().clone());
    d3.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    d3.feed(ParsedInputV1::Point([10.0, 0.0, 0.0]));
    d3.feed(ParsedInputV1::Enter);
    let cancel3 = d3.feed(ParsedInputV1::Cancel);
    assert_eq!(cancel3.outcome, StepOutcomeV1::Cancelled);

    // 4. Subsequent completed session inherits all persisted options.
    let mut d4 = Driver::with_options(d3.session.options().clone());
    d4.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    d4.feed(ParsedInputV1::Point([10.0, 0.0, 0.0]));
    d4.feed(ParsedInputV1::Enter);
    let plan = ready_plan(&d4.feed(ParsedInputV1::LeaderText("Persisted".to_owned())));
    let FamilyPlanV1::Leader(lp) = plan.family;
    assert_eq!(lp.persisted_options.text_gap, 2.5);
    assert_eq!(lp.persisted_options.font_name, "Liberation Mono");
    assert_eq!(lp.persisted_options.arrow_size, 3.0);
    assert!(dist3(lp.geometry.text_attachment_point, [12.5, 0.0, 0.0]) < 1e-12);
}

#[test]
fn invalid_and_degenerate_inputs_return_structured_errors_without_panicking() {
    // Negative text_gap on begin -> Err(InvalidTextGap).
    let begin_err = Session::begin(input_with_options(LeaderOptionsV1 {
        text_gap: -0.5,
        ..LeaderOptionsV1::default()
    }))
    .expect_err("negative text_gap must fail");
    assert_eq!(begin_err.code, ErrorCodeV1::InvalidTextGap);

    let mut driver = Driver::new();

    // NaN / Inf point -> Err(NonFinite), watermark unchanged.
    let nan_err = driver
        .try_feed(ParsedInputV1::Point([f64::NAN, 0.0, 0.0]))
        .expect_err("NaN must fail");
    assert_eq!(nan_err.code, ErrorCodeV1::NonFinite);
    assert_eq!(driver.next_request, 2);

    let inf_err = driver
        .try_feed(ParsedInputV1::Point([0.0, f64::INFINITY, 0.0]))
        .expect_err("Inf must fail");
    assert_eq!(inf_err.code, ErrorCodeV1::NonFinite);

    // Negative text_gap during session -> structured InvalidTextGap diagnostic, option unchanged.
    let neg_gap_step = driver.feed(ParsedInputV1::SetOption(LeaderOptionValueV1::TextGap(-1.0)));
    let (_, diag) = prompt_and_diag(&neg_gap_step);
    assert_eq!(diag.expect("diag").code, ErrorCodeV1::InvalidTextGap);
    assert_eq!(driver.session.options().text_gap, 0.25);

    // Pick 1 point and press Enter -> InsufficientPoints (< 2 points).
    driver.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    let short_step = driver.feed(ParsedInputV1::Enter);
    let (p, diag) = prompt_and_diag(&short_step);
    assert_eq!(p, FamilyPromptV1::NextPoint { point_count: 1 });
    assert_eq!(diag.expect("diag").code, ErrorCodeV1::InsufficientPoints);

    // Coincident consecutive point -> CoincidentPoint.
    let coin_step = driver.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    let (p, diag) = prompt_and_diag(&coin_step);
    assert_eq!(p, FamilyPromptV1::NextPoint { point_count: 1 });
    assert_eq!(diag.expect("diag").code, ErrorCodeV1::CoincidentPoint);

    // Complete second point, enter text stage, test empty text refusal.
    driver.feed(ParsedInputV1::Point([10.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::Enter);
    let empty_text_step = driver.feed(ParsedInputV1::LeaderText("   ".to_owned()));
    let (p, diag) = prompt_and_diag(&empty_text_step);
    assert_eq!(p, FamilyPromptV1::LeaderText);
    assert_eq!(diag.expect("diag").code, ErrorCodeV1::EmptyText);

    // Complete cleanly, then verify post-close calls return AlreadyComplete.
    ready_plan(&driver.feed(ParsedInputV1::LeaderText("Valid".to_owned())));
    let closed_err = driver
        .try_feed(ParsedInputV1::Cancel)
        .expect_err("closed session must reject");
    assert_eq!(closed_err.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn snap_component_revision_and_plan_validation_guards() {
    let mut driver = Driver::new();

    // Contradictory component owner rejected.
    let bad_owner = OperandRefV1 {
        object_id: [0x11; 16],
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: [0x22; 16],
            kind: ComponentKindV1::Edge,
            occurrence: 0,
            revision: 1,
        }),
    };
    let err = driver
        .try_feed(ParsedInputV1::PointWithSnap {
            point: [0.0, 0.0, 0.0],
            snap: SnapSourceV1::ExactMasterEdge(bad_owner),
        })
        .expect_err("mismatched owner must fail");
    assert_eq!(err.code, ErrorCodeV1::InvalidIdentity);

    // ExactMasterEdge with Face component rejected.
    let wrong_kind = OperandRefV1 {
        object_id: [0x11; 16],
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: [0x11; 16],
            kind: ComponentKindV1::Face,
            occurrence: 0,
            revision: 1,
        }),
    };
    let err = driver
        .try_feed(ParsedInputV1::PointWithSnap {
            point: [0.0, 0.0, 0.0],
            snap: SnapSourceV1::ExactMasterEdge(wrong_kind),
        })
        .expect_err("wrong component kind must fail");
    assert_eq!(err.code, ErrorCodeV1::InvalidIdentity);

    // Valid edge snap pins document revision.
    let good_edge = OperandRefV1 {
        object_id: [0x33; 16],
        revision: REVISION,
        component: Some(ComponentRefV1 {
            owner_id: [0x33; 16],
            kind: ComponentKindV1::Edge,
            occurrence: 0,
            revision: REVISION,
        }),
    };
    driver.feed(ParsedInputV1::PointWithSnap {
        point: [0.0, 0.0, 0.0],
        snap: SnapSourceV1::ExactMasterEdge(good_edge),
    });
    driver.revision = REVISION + 1;
    let stale_err = driver
        .try_feed(ParsedInputV1::Point([10.0, 0.0, 0.0]))
        .expect_err("document revision change after snap must fail");
    assert_eq!(stale_err.code, ErrorCodeV1::StaleRevision);

    // Plan validation rejects nonempty consume_ids, missing expected_operands, and text_lines drift.
    let mut d2 = Driver::new();
    d2.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    d2.feed(ParsedInputV1::Point([10.0, 0.0, 0.0]));
    d2.feed(ParsedInputV1::Enter);
    let base_plan = ready_plan(&d2.feed(ParsedInputV1::LeaderText("Note".to_owned())));

    let mut bad_consume = base_plan.clone();
    bad_consume.consume_ids.push([0x55; 16]);
    assert!(bad_consume.validate().is_err());

    let mut bad_lines = base_plan;
    let FamilyPlanV1::Leader(ref mut lp) = bad_lines.family;
    lp.text_lines = vec!["Tampered".to_owned()];
    assert!(bad_lines.validate().is_err());
}

#[test]
fn pending_option_mismatch_and_attachment_overflow_recovery() {
    let mut driver = Driver::new();

    // Pending TextGap prompt rejects mismatched SetOption(ArrowSize).
    driver.feed(ParsedInputV1::SelectOption(LeaderOptionKeyV1::TextGap));
    let mismatch = driver.feed(ParsedInputV1::SetOption(LeaderOptionValueV1::ArrowSize(
        3.0,
    )));
    let (p, diag) = prompt_and_diag(&mismatch);
    assert_eq!(p, FamilyPromptV1::OptionValue(LeaderOptionKeyV1::TextGap));
    assert_eq!(diag.expect("diag").code, ErrorCodeV1::InvalidOptionValue);
    assert_eq!(driver.session.options().arrow_size, 1.0);

    // Supply matching TextGap, then set huge landing_length + text_gap that overflows on build.
    driver.feed(ParsedInputV1::SetOption(LeaderOptionValueV1::TextGap(
        f64::MAX,
    )));
    driver.feed(ParsedInputV1::SetOption(
        LeaderOptionValueV1::LandingLength(f64::MAX),
    ));
    driver.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::Point([1.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::Enter);

    let overflow_step = driver.feed(ParsedInputV1::LeaderText("Recover".to_owned()));
    let (p, diag) = prompt_and_diag(&overflow_step);
    assert_eq!(p, FamilyPromptV1::NextPoint { point_count: 2 });
    assert_eq!(diag.expect("diag").code, ErrorCodeV1::NonFinite);

    // User fixes options without losing staged points and completes cleanly.
    driver.feed(ParsedInputV1::SetOption(
        LeaderOptionValueV1::LandingLength(0.0),
    ));
    driver.feed(ParsedInputV1::SetOption(LeaderOptionValueV1::TextGap(0.5)));
    driver.feed(ParsedInputV1::Enter);
    let plan = ready_plan(&driver.feed(ParsedInputV1::LeaderText("Recovered".to_owned())));
    let FamilyPlanV1::Leader(lp) = plan.family;
    assert!(dist3(lp.geometry.text_attachment_point, [1.5, 0.0, 0.0]) < 1e-12);
}
