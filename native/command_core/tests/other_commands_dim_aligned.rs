//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `DimAligned` V1 session (#953).
//!
//! Verifies all mandatory acceptance tests:
//! - `(0, 0, 0)` to `(3, 4, 0)` gives exact `5.0`.
//! - `Continue` with points `0, 10, 25` on X gives two dimensions `10.0` and `15.0`.
//! - `Baseline` with points `0, 10, 25` on X gives two dimensions `10.0` and `25.0`.
//! - In-command `Undo` removes ONLY the last chained dimension.
//! - Off-CPlane point (`z = 7` on one point) is projected to CPlane before measuring -> `5.0`.
//! - Cancel at any prompt leaves the document unchanged; options persist in session state.
//! - `Object` exact-service endpoint resolution, single Undo step (`ExistingSingleRecordOnApply`),
//!   distinct output object records per dimension, and V1 envelope/correlation guards.

use narwhal_command_core::other_commands::dim_aligned::v1::*;
use narwhal_pure_core::dim_aligned::AnnotationStyle;
use narwhal_pure_core::unitformat::DisplayMode;

const SESSION: u64 = 953;
const DOCUMENT: [u8; 16] = [53; 16];
const REVISION: u64 = 12;

fn correlation_for(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn input_with_styles(cplane: CPlaneFrameV1, styles: Vec<AnnotationStyle>) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, 1, REVISION),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: DimAlignedOperationV1::DimAligned,
            cplane,
            options: DimAlignedOptionsV1::default(),
            styles,
        },
    }
}

fn event(correlation: CorrelationV1, parsed: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation,
        value: EventValueV1::Parsed(parsed),
    }
}

fn reply_event(correlation: CorrelationV1, reply: ServiceReplyV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation,
        value: EventValueV1::ServiceReply(reply),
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
        Self::with_input(input_with_styles(
            CPlaneFrameV1::WORLD_TOP,
            vec![AnnotationStyle::default()],
        ))
    }

    fn with_input(input: InputV1) -> Self {
        let session_id = input.correlation.session_id;
        let revision = input.correlation.document_revision;
        let (session, step) = Session::begin(input).expect("valid initial snapshot");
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
        let res = self.session.feed(event(self.correlation(), parsed));
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        self.try_feed(parsed).expect("accepted event")
    }

    fn try_reply(&mut self, reply: ServiceReplyV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(reply_event(self.correlation(), reply));
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }

    fn reply(&mut self, reply: ServiceReplyV1) -> StepV1 {
        self.try_reply(reply).expect("accepted reply")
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

fn diagnostic(step: &StepV1) -> (FamilyPromptV1, ErrorV1) {
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => (*prompt, diagnostic.clone().expect("expected diagnostic")),
        other => panic!("expected AwaitInput, got {other:?}"),
    }
}

fn ready(step: &StepV1) -> PlanV1 {
    match &step.outcome {
        StepOutcomeV1::Ready { plan } => {
            plan.validate().expect("plan must validate");
            plan.clone()
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn acceptance_three_four_five_gives_exact_five() {
    let mut driver = Driver::new();
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::FirstPoint));

    let s1 = driver.feed(ParsedInputV1::FirstPoint([0.0, 0.0, 0.0]));
    assert_eq!(prompt(&s1), FamilyPromptV1::SecondPoint);

    let s2 = driver.feed(ParsedInputV1::SecondPoint([3.0, 4.0, 0.0]));
    assert_eq!(prompt(&s2), FamilyPromptV1::DimensionLineLocation);

    let plan = ready(&driver.feed(ParsedInputV1::DimensionLineLocation([0.0, 5.0, 0.0])));
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert!(plan.consume_ids.is_empty());

    let FamilyPlanV1::DimAligned { dimensions, .. } = plan.family;
    assert_eq!(dimensions.len(), 1);
    assert!((dimensions[0].record.geometry.measurement - 5.0).abs() <= 1e-12);
    assert_eq!(dimensions[0].record.formatted_text, "5.00");
    assert!(driver.session.is_closed());
}

#[test]
fn acceptance_off_cplane_z_seven_projects_before_measuring() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::Point([3.0, 4.0, 7.0]));
    let plan = ready(&driver.feed(ParsedInputV1::Point([0.0, 5.0, -3.0])));

    let FamilyPlanV1::DimAligned { dimensions, .. } = plan.family;
    assert_eq!(dimensions.len(), 1);
    // Must be 5.0 (projected into XY CPlane), NOT sqrt(3^2 + 4^2 + 7^2) = 8.6023...
    assert!(
        (dimensions[0].record.geometry.measurement - 5.0).abs() <= 1e-12,
        "expected projected 5.0, got {}",
        dimensions[0].record.geometry.measurement
    );
    assert_eq!(dimensions[0].record.geometry.ext2_origin, [3.0, 4.0, 0.0]);
    assert_eq!(dimensions[0].record.formatted_text, "5.00");
}

#[test]
fn acceptance_continue_points_0_10_25_gives_10_and_15() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::Option(DimAlignedOptionV1::Continue));
    driver.feed(ParsedInputV1::FirstPoint([0.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::SecondPoint([10.0, 0.0, 0.0]));
    let s3 = driver.feed(ParsedInputV1::DimensionLineLocation([5.0, 4.0, 0.0]));
    assert_eq!(prompt(&s3), FamilyPromptV1::NextChainPoint);
    assert_eq!(driver.session.staged_dimensions().len(), 1);

    let s4 = driver.feed(ParsedInputV1::NextPoint([25.0, 0.0, 0.0]));
    assert_eq!(prompt(&s4), FamilyPromptV1::NextChainPoint);
    assert_eq!(driver.session.staged_dimensions().len(), 2);

    let plan = ready(&driver.feed(ParsedInputV1::Enter));
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    let FamilyPlanV1::DimAligned { dimensions, .. } = plan.family;
    assert_eq!(dimensions.len(), 2);
    assert!((dimensions[0].record.geometry.measurement - 10.0).abs() <= 1e-12);
    assert!((dimensions[1].record.geometry.measurement - 15.0).abs() <= 1e-12);
    assert_eq!(dimensions[0].source_p1, [0.0, 0.0, 0.0]);
    assert_eq!(dimensions[0].source_p2, [10.0, 0.0, 0.0]);
    assert_eq!(dimensions[1].source_p1, [10.0, 0.0, 0.0]);
    assert_eq!(dimensions[1].source_p2, [25.0, 0.0, 0.0]);
}

#[test]
fn acceptance_baseline_points_0_10_25_gives_10_and_25() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::Option(DimAlignedOptionV1::Baseline));
    driver.feed(ParsedInputV1::FirstPoint([0.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::SecondPoint([10.0, 0.0, 0.0]));
    let s3 = driver.feed(ParsedInputV1::DimensionLineLocation([5.0, 4.0, 0.0]));
    assert_eq!(prompt(&s3), FamilyPromptV1::NextChainPoint);

    let s4 = driver.feed(ParsedInputV1::NextPoint([25.0, 0.0, 0.0]));
    assert_eq!(prompt(&s4), FamilyPromptV1::NextChainPoint);

    let plan = ready(&driver.feed(ParsedInputV1::Enter));
    let FamilyPlanV1::DimAligned { dimensions, .. } = plan.family;
    assert_eq!(dimensions.len(), 2);
    assert!((dimensions[0].record.geometry.measurement - 10.0).abs() <= 1e-12);
    assert!((dimensions[1].record.geometry.measurement - 25.0).abs() <= 1e-12);
    assert_eq!(dimensions[0].source_p1, [0.0, 0.0, 0.0]);
    assert_eq!(dimensions[0].source_p2, [10.0, 0.0, 0.0]);
    assert_eq!(dimensions[1].source_p1, [0.0, 0.0, 0.0]);
    assert_eq!(dimensions[1].source_p2, [25.0, 0.0, 0.0]);
    // Baseline steps outward by default baseline_spacing (3.0): 4.0 -> 7.0.
    assert!((dimensions[0].record.geometry.signed_offset - 4.0).abs() <= 1e-12);
    assert!((dimensions[1].record.geometry.signed_offset - 7.0).abs() <= 1e-12);
}

#[test]
fn acceptance_in_command_undo_removes_only_last_chained_dimension() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::Option(DimAlignedOptionV1::Continue));
    driver.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::Point([10.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::Point([5.0, 4.0, 0.0]));
    driver.feed(ParsedInputV1::Point([25.0, 0.0, 0.0]));
    assert_eq!(driver.session.staged_dimensions().len(), 2);

    // Undo removes ONLY the second dimension (15.0), leaving the first (10.0) intact.
    let after_undo = driver.feed(ParsedInputV1::Option(DimAlignedOptionV1::Undo));
    assert_eq!(prompt(&after_undo), FamilyPromptV1::NextChainPoint);
    assert_eq!(driver.session.staged_dimensions().len(), 1);
    assert!(
        (driver.session.staged_dimensions()[0]
            .record
            .geometry
            .measurement
            - 10.0)
            .abs()
            <= 1e-12
    );

    // Pick a replacement next point (30.0) -> chains from 10.0 to 30.0 = 20.0.
    driver.feed(ParsedInputV1::Point([30.0, 0.0, 0.0]));
    let plan = ready(&driver.feed(ParsedInputV1::Enter));
    let FamilyPlanV1::DimAligned { dimensions, .. } = plan.family;
    assert_eq!(dimensions.len(), 2);
    assert!((dimensions[0].record.geometry.measurement - 10.0).abs() <= 1e-12);
    assert!((dimensions[1].record.geometry.measurement - 20.0).abs() <= 1e-12);

    // Undo when nothing is staged gives a retryable diagnostic.
    let mut empty_driver = Driver::new();
    let step = empty_driver.feed(ParsedInputV1::Option(DimAlignedOptionV1::Undo));
    let (p, err) = diagnostic(&step);
    assert_eq!(p, FamilyPromptV1::FirstPoint);
    assert_eq!(err.code, ErrorCodeV1::NothingToUndo);
    assert!(err.retryable);

    // Undoing the very first dimension returns to DimensionLineLocation with p1/p2 intact.
    let mut full_undo = Driver::new();
    full_undo.feed(ParsedInputV1::Option(DimAlignedOptionV1::Continue));
    full_undo.feed(ParsedInputV1::FirstPoint([0.0, 0.0, 0.0]));
    full_undo.feed(ParsedInputV1::SecondPoint([6.0, 8.0, 0.0]));
    full_undo.feed(ParsedInputV1::DimensionLineLocation([0.0, 5.0, 0.0]));
    let back = full_undo.feed(ParsedInputV1::Option(DimAlignedOptionV1::Undo));
    assert_eq!(prompt(&back), FamilyPromptV1::DimensionLineLocation);
    assert!(full_undo.session.staged_dimensions().is_empty());
    full_undo.feed(ParsedInputV1::DimensionLineLocation([0.0, -5.0, 0.0]));
    let plan = ready(&full_undo.feed(ParsedInputV1::Enter));
    let FamilyPlanV1::DimAligned { dimensions, .. } = plan.family;
    assert_eq!(dimensions.len(), 1);
    assert!((dimensions[0].record.geometry.measurement - 10.0).abs() <= 1e-12);
}

#[test]
fn acceptance_cancel_at_any_prompt_leaves_document_unchanged_and_options_persist() {
    let arch = AnnotationStyle {
        name: "Arch".to_owned(),
        display_mode: DisplayMode::FeetInch,
        precision: 16,
        baseline_spacing: 6.0,
        ..AnnotationStyle::default()
    };
    let styles = vec![AnnotationStyle::default(), arch];

    // Cancel at FirstPoint, SecondPoint, DimensionLineLocation, and NextChainPoint (with staged dims).
    for cancel_after in 0..=4 {
        let mut driver =
            Driver::with_input(input_with_styles(CPlaneFrameV1::WORLD_TOP, styles.clone()));
        driver.feed(ParsedInputV1::Option(DimAlignedOptionV1::AnnotationStyle(
            "Arch".to_owned(),
        )));
        driver.feed(ParsedInputV1::Option(DimAlignedOptionV1::Baseline));
        if cancel_after >= 1 {
            driver.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
        }
        if cancel_after >= 2 {
            driver.feed(ParsedInputV1::Point([10.0, 0.0, 0.0]));
        }
        if cancel_after >= 3 {
            driver.feed(ParsedInputV1::Point([5.0, 4.0, 0.0]));
        }
        if cancel_after >= 4 {
            driver.feed(ParsedInputV1::Point([25.0, 0.0, 0.0]));
        }

        let step = driver.feed(ParsedInputV1::Cancel);
        assert!(matches!(step.outcome, StepOutcomeV1::Cancelled));
        assert!(driver.session.is_closed());
        assert!(driver.session.staged_dimensions().is_empty());

        // Persisted options remain intact in session state and can seed the next session.
        assert_eq!(driver.session.options().annotation_style, "Arch");
        assert_eq!(driver.session.options().chain_mode, ChainModeV1::Baseline);
        let remembered = driver.session.remembered_options();

        let next_input = InputV1 {
            schema_version: SCHEMA_VERSION,
            correlation: correlation_for(SESSION + 1, 1, REVISION),
            operands: Vec::new(),
            frame: None,
            family: FamilyInputV1 {
                operation: DimAlignedOperationV1::DimAligned,
                cplane: CPlaneFrameV1::WORLD_TOP,
                options: remembered,
                styles: styles.clone(),
            },
        };
        let mut next = Driver::with_input(next_input);
        assert_eq!(next.session.options().annotation_style, "Arch");
        assert_eq!(next.session.options().chain_mode, ChainModeV1::Baseline);
        next.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
        next.feed(ParsedInputV1::Point([30.5, 0.0, 0.0]));
        next.feed(ParsedInputV1::Point([10.0, 2.0, 0.0]));
        let plan = ready(&next.feed(ParsedInputV1::Enter));
        let FamilyPlanV1::DimAligned { dimensions, .. } = plan.family;
        assert_eq!(dimensions[0].record.formatted_text, "2'-6 1/2\"");
    }
}

#[test]
fn object_option_resolves_exact_edge_endpoints_and_refuses_inexact_proxy() {
    let mut driver = Driver::new();
    let s1 = driver.feed(ParsedInputV1::Option(DimAlignedOptionV1::Object));
    assert_eq!(prompt(&s1), FamilyPromptV1::SelectObject);

    let edge_operand = OperandRefV1 {
        object_id: [3; 16],
        revision: 4,
        component: Some(ComponentRefV1 {
            owner_id: [9; 16],
            kind: ComponentKindV1::Edge,
            occurrence: 1,
            revision: 4,
        }),
    };
    let req = match driver
        .feed(ParsedInputV1::Select(vec![edge_operand.clone()]))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(
        req.correlation.kind,
        FamilyServiceKindV1::ResolveObjectEndpoints
    );

    // Non-exact / invalid recipe reply is rejected before advancing.
    let bad_reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::ObjectEndpointsResolved {
            p1: [0.0, 0.0, 0.0],
            p2: [3.0, 4.0, 0.0],
            authority: ExactAuthorityV1::OcctMasterWithRecipe,
            recipe_valid: false,
        },
    };
    assert_eq!(
        driver.try_reply(bad_reply).unwrap_err().code,
        ErrorCodeV1::InexactGeometry
    );
    assert!(driver.session.pending_service().is_some());

    // Valid exact master-edge endpoints proceed to DimensionLineLocation.
    let good_reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::ObjectEndpointsResolved {
            p1: [0.0, 0.0, 0.0],
            p2: [3.0, 4.0, 7.0],
            authority: ExactAuthorityV1::OcctMasterWithRecipe,
            recipe_valid: true,
        },
    };
    let s2 = driver.reply(good_reply);
    assert_eq!(prompt(&s2), FamilyPromptV1::DimensionLineLocation);

    let plan = ready(&driver.feed(ParsedInputV1::Point([0.0, 5.0, 0.0])));
    assert_eq!(plan.expected_operands, vec![edge_operand]);
    let FamilyPlanV1::DimAligned { dimensions, .. } = plan.family;
    assert_eq!(dimensions.len(), 1);
    assert!((dimensions[0].record.geometry.measurement - 5.0).abs() <= 1e-12);
}

#[test]
fn correlation_bounds_and_nonfinite_guards_leave_session_intact() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    let accepted = driver.session.correlation().request_id;

    let err = driver
        .try_feed(ParsedInputV1::Point([f64::NAN, 1.0, 0.0]))
        .expect_err("non-finite point rejected");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert_eq!(driver.session.correlation().request_id, accepted);
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::SecondPoint));

    // Coincident projected point at SecondPoint retries at SecondPoint.
    let retry_step = driver.feed(ParsedInputV1::Point([0.0, 0.0, 9.0]));
    let (p, diag) = diagnostic(&retry_step);
    assert_eq!(p, FamilyPromptV1::SecondPoint);
    assert_eq!(diag.code, ErrorCodeV1::CoincidentPoints);
    assert!(diag.retryable);
}

#[test]
fn baseline_reversed_direction_stays_on_same_side() {
    let mut driver = Driver::new();
    driver.feed(ParsedInputV1::Option(DimAlignedOptionV1::Baseline));
    driver.feed(ParsedInputV1::FirstPoint([0.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::SecondPoint([10.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::DimensionLineLocation([5.0, 4.0, 0.0]));
    // Next point on -X: baseline dimension line must remain at Y = +7, not flip to -7.
    driver.feed(ParsedInputV1::NextPoint([-25.0, 0.0, 0.0]));

    let plan = ready(&driver.feed(ParsedInputV1::Enter));
    let FamilyPlanV1::DimAligned { dimensions, .. } = plan.family;
    assert_eq!(dimensions.len(), 2);
    assert!((dimensions[1].record.geometry.measurement - 25.0).abs() <= 1e-12);
    assert!((dimensions[1].record.geometry.dim_line_start[1] - 7.0).abs() <= 1e-12);
    assert!((dimensions[1].record.geometry.dim_line_end[1] - 7.0).abs() <= 1e-12);
}

#[test]
fn plan_validation_unknown_style_diagnostic_and_stale_service_revision() {
    // 1. Long unknown style name keeps diagnostic within MAX_TEXT_BYTES.
    let mut driver = Driver::new();
    let long_name = "S".repeat(MAX_TEXT_BYTES);
    let step = driver.feed(ParsedInputV1::Option(DimAlignedOptionV1::AnnotationStyle(
        long_name,
    )));
    let (_, diag) = diagnostic(&step);
    diag.validate().expect("diagnostic within text limit");
    assert_eq!(diag.code, ErrorCodeV1::InvalidStyle);

    // 2. PlanV1::validate rejects tampered non-finite geometry coordinates.
    driver.feed(ParsedInputV1::FirstPoint([0.0, 0.0, 0.0]));
    driver.feed(ParsedInputV1::SecondPoint([3.0, 4.0, 0.0]));
    let mut plan = ready(&driver.feed(ParsedInputV1::DimensionLineLocation([0.0, 5.0, 0.0])));
    let FamilyPlanV1::DimAligned { dimensions, .. } = &mut plan.family;
    dimensions[0].record.geometry.dim_line_end[0] = f64::NAN;
    assert_eq!(plan.validate().unwrap_err().code, ErrorCodeV1::NonFinite);

    // 3. Document revision advancing during AwaitService rejects stale ServiceReply; Cancel succeeds.
    let mut svc = Driver::new();
    svc.feed(ParsedInputV1::Option(DimAlignedOptionV1::Object));
    let op = OperandRefV1 {
        object_id: [4; 16],
        revision: 1,
        component: None,
    };
    let req = match svc.feed(ParsedInputV1::Select(vec![op])).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    svc.revision += 1;
    let stale_reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::ObjectEndpointsResolved {
            p1: [0.0, 0.0, 0.0],
            p2: [3.0, 4.0, 0.0],
            authority: ExactAuthorityV1::OcctMasterWithRecipe,
            recipe_valid: true,
        },
    };
    assert_eq!(
        svc.try_reply(stale_reply).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );
    let cancelled = svc.feed(ParsedInputV1::Cancel);
    assert!(matches!(cancelled.outcome, StepOutcomeV1::Cancelled));
}
