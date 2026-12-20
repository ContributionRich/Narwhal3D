//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `DimAngle` V1 session (#954).

use narwhal_pure_core::detmath::DetMath;
use std::f64::consts::PI;

use narwhal_command_core::other_commands::dim_angle::v1::*;
use narwhal_pure_core::dim_angle::{
    AnalyticArc, AnalyticLine, AngleFormat, AnnotationStyle, AnnotationStyleTable, ExactCurveInput,
    NurbsCurveSpec,
};

const SESSION: u64 = 954;
const DOC_ID: [u8; 16] = [0x95; 16];
const REVISION: u64 = 11;

fn id(tag: u8) -> ObjectIdV1 {
    [tag; 16]
}

fn operand(tag: u8) -> OperandRefV1 {
    OperandRefV1 {
        object_id: id(tag),
        revision: 1,
        component: None,
    }
}

fn box_edge(owner_tag: u8, occurrence: u32) -> OperandRefV1 {
    OperandRefV1 {
        object_id: id(owner_tag),
        revision: 3,
        component: Some(ComponentRefV1 {
            owner_id: id(owner_tag),
            kind: ComponentKindV1::Edge,
            occurrence,
            revision: 3,
        }),
    }
}

fn corr(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC_ID,
        document_revision: revision,
    }
}

fn default_input(options: DimAngleOptionsV1, style_table: AnnotationStyleTable) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, 1, REVISION),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: DimAngleOperationV1::DimAngle,
            cplane: CPlaneFrameV1::WORLD_TOP,
            options,
            style_table,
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
            DimAngleOptionsV1::default(),
            AnnotationStyleTable::default(),
        )
    }

    fn with_options(options: DimAngleOptionsV1, style_table: AnnotationStyleTable) -> Self {
        let (session, step) =
            Session::begin(default_input(options, style_table)).expect("valid DimAngle input");
        assert_eq!(step.schema_version, SCHEMA_VERSION);
        Self {
            session,
            next_request: 2,
            revision: REVISION,
            session_id: SESSION,
        }
    }

    fn c(&self) -> CorrelationV1 {
        corr(self.session_id, self.next_request, self.revision)
    }

    fn try_feed(&mut self, parsed: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let ev = EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: self.c(),
            value: EventValueV1::Parsed(parsed),
        };
        let res = self.session.feed(ev);
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        self.try_feed(parsed).expect("accepted event")
    }

    fn select_and_resolve(
        &mut self,
        op: OperandRefV1,
        authority: ExactAuthorityV1,
        geometry: ExactCurveInput,
    ) -> StepV1 {
        let step = self.feed(ParsedInputV1::Select(vec![op.clone()]));
        let req = match step.outcome {
            StepOutcomeV1::AwaitService { request } => request,
            other => panic!("expected AwaitService, got {other:?}"),
        };
        let reply = ServiceReplyV1 {
            schema_version: SCHEMA_VERSION,
            correlation: req.correlation,
            result: FamilyServiceResultV1::CurveResolved {
                operand: op,
                authority,
                geometry,
            },
        };
        let ev = EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: self.c(),
            value: EventValueV1::ServiceReply(reply),
        };
        let out = self.session.feed(ev).expect("accepted service reply");
        self.next_request += 1;
        out
    }
}

fn assert_await_prompt(step: &StepV1, expected: FamilyPromptV1) {
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => {
            assert!(diagnostic.is_none(), "unexpected diagnostic {diagnostic:?}");
            assert_eq!(*prompt, expected);
        }
        other => panic!("expected AwaitInput({expected:?}), got {other:?}"),
    }
}

fn assert_retry_code(step: &StepV1, expected_prompt: FamilyPromptV1, expected_code: ErrorCodeV1) {
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => {
            assert_eq!(*prompt, expected_prompt);
            let err = diagnostic.as_ref().expect("expected diagnostic");
            assert_eq!(err.code, expected_code);
            assert!(err.retryable);
        }
        other => panic!("expected retryable AwaitInput, got {other:?}"),
    }
}

fn extract_ready_plan(step: StepV1) -> PlanV1 {
    match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    }
}

fn assert_close(actual: f64, expected: f64, tol: f64, label: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{label}: actual={actual}, expected={expected}"
    );
}

#[test]
fn lines_x_and_1_1_give_45_and_opposite_quadrant_gives_135() {
    let line_x = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 0.0, 0.0],
        end: [10.0, 0.0, 0.0],
    });
    let line_diag = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 0.0, 0.0],
        end: [6.0, 6.0, 0.0],
    });

    // Acute quadrant -> 45 deg.
    let mut d45 = Driver::new();
    let s1 = d45.select_and_resolve(
        operand(1),
        ExactAuthorityV1::ExactAnalyticCurve,
        line_x.clone(),
    );
    assert_await_prompt(&s1, FamilyPromptV1::SelectSecondLine);
    let s2 = d45.select_and_resolve(
        operand(2),
        ExactAuthorityV1::ExactAnalyticCurve,
        line_diag.clone(),
    );
    assert_await_prompt(&s2, FamilyPromptV1::PickDimensionLocation);
    let plan45 = extract_ready_plan(d45.feed(ParsedInputV1::Point([2.0, 1.0, 0.0])));
    plan45.validate().unwrap();
    assert_eq!(
        plan45.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(plan45.expected_operands, vec![operand(1), operand(2)]);
    assert!(plan45.consume_ids.is_empty());
    let FamilyPlanV1::DimAngle {
        record,
        formatted_text,
        ..
    } = plan45.family;
    assert_close(record.measurement.angle_deg, 45.0, 1e-12, "45 deg");
    assert_close(record.measurement.angle_rad, PI / 4.0, 1e-12, "pi/4 rad");
    assert_eq!(formatted_text, "45°");
    assert!(d45.session.is_closed());

    // Supplementary / opposite quadrant -> 135 deg.
    let mut d135 = Driver::new();
    d135.select_and_resolve(operand(1), ExactAuthorityV1::ExactAnalyticCurve, line_x);
    d135.select_and_resolve(operand(2), ExactAuthorityV1::ExactAnalyticCurve, line_diag);
    let plan135 = extract_ready_plan(d135.feed(ParsedInputV1::Point([-1.0, 0.5, 0.0])));
    let FamilyPlanV1::DimAngle {
        record: rec135,
        formatted_text: text135,
        ..
    } = plan135.family;
    assert_close(rec135.measurement.angle_deg, 135.0, 1e-12, "135 deg");
    assert_close(
        rec135.measurement.angle_rad,
        3.0 * PI / 4.0,
        1e-12,
        "3pi/4 rad",
    );
    assert_eq!(text135, "135°");
}

#[test]
fn arc_120_degree_sweep_gives_120_without_second_curve_prompt() {
    let half = (60.0_f64).to_radians();
    let w = half.dcos();
    let r = 8.0;
    let arc_nurbs = ExactCurveInput::Nurbs(NurbsCurveSpec {
        degree: 2,
        rational: true,
        knots: vec![0.0, 0.0, 1.0, 1.0],
        cvs: vec![
            [r, 0.0, 0.0, 1.0],
            [r * w, r * half.dtan() * w, 0.0, w],
            [
                r * (120.0_f64).to_radians().dcos(),
                r * (120.0_f64).to_radians().dsin(),
                0.0,
                1.0,
            ],
        ],
    });

    let mut d = Driver::new();
    let s1 = d.select_and_resolve(operand(3), ExactAuthorityV1::ExactNurbsCurve, arc_nurbs);
    // Selecting an arc jumps straight to dimension-line location.
    assert_await_prompt(&s1, FamilyPromptV1::PickDimensionLocation);
    let plan = extract_ready_plan(d.feed(ParsedInputV1::Point([3.0, 6.0, 0.0])));
    assert_eq!(plan.expected_operands, vec![operand(3)]);
    let FamilyPlanV1::DimAngle {
        record,
        formatted_text,
        ..
    } = plan.family;
    assert_close(record.measurement.angle_deg, 120.0, 1e-11, "arc 120 deg");
    assert_eq!(formatted_text, "120°");

    // Also verify AnalyticArc reflex sector -> 240 deg.
    let analytic = ExactCurveInput::Arc(
        AnalyticArc::new(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0],
            5.0,
            2.0 * PI / 3.0,
        )
        .unwrap(),
    );
    let mut d_ref = Driver::new();
    d_ref.select_and_resolve(operand(4), ExactAuthorityV1::ExactAnalyticCurve, analytic);
    let plan_ref = extract_ready_plan(d_ref.feed(ParsedInputV1::Point([0.0, -5.0, 0.0])));
    let FamilyPlanV1::DimAngle {
        record: rec_ref, ..
    } = plan_ref.family;
    assert_close(
        rec_ref.measurement.angle_deg,
        240.0,
        1e-12,
        "reflex arc 240 deg",
    );
}

#[test]
fn box_corner_master_edges_give_90_and_mesh_proxy_is_refused() {
    let e1 = ExactCurveInput::Line(AnalyticLine {
        start: [5.0, 5.0, 0.0],
        end: [15.0, 5.0, 0.0],
    });
    let e2 = ExactCurveInput::Line(AnalyticLine {
        start: [5.0, 5.0, 0.0],
        end: [5.0, 15.0, 0.0],
    });

    let mut d = Driver::new();
    // Display mesh proxy must be refused cleanly.
    let refused = d.select_and_resolve(
        box_edge(9, 0),
        ExactAuthorityV1::DisplayMeshProxy,
        e1.clone(),
    );
    assert_retry_code(
        &refused,
        FamilyPromptV1::SelectArcOrFirstLine,
        ErrorCodeV1::MeshProxyRefused,
    );

    // Master B-rep edges succeed with exact 90 deg.
    let s1 = d.select_and_resolve(box_edge(9, 0), ExactAuthorityV1::OcctMasterEdge, e1);
    assert_await_prompt(&s1, FamilyPromptV1::SelectSecondLine);
    let s2 = d.select_and_resolve(box_edge(9, 1), ExactAuthorityV1::OcctMasterEdge, e2);
    assert_await_prompt(&s2, FamilyPromptV1::PickDimensionLocation);
    let plan = extract_ready_plan(d.feed(ParsedInputV1::Point([8.0, 8.0, 0.0])));
    let FamilyPlanV1::DimAngle {
        record,
        formatted_text,
        ..
    } = plan.family;
    assert_close(record.measurement.angle_deg, 90.0, 1e-12, "box corner 90");
    assert_eq!(formatted_text, "90°");
}

#[test]
fn points_mode_and_option_persistence_and_cancel_at_every_prompt() {
    // Prepare custom style table with Radians + Fixed2 styles.
    let mut table = AnnotationStyleTable::new();
    let mut rad_style = AnnotationStyle::default_style();
    rad_style.id = [7; 16];
    rad_style.name = "Radians4".to_owned();
    rad_style.angle_format = AngleFormat::Radians;
    rad_style.angle_precision = 4;
    table.upsert(rad_style).unwrap();

    // 1. Choose Points via option + AnnotationStyle option, verify Points flow and formatting.
    let mut d = Driver::with_options(DimAngleOptionsV1::default(), table.clone());
    let s_opt = d.feed(ParsedInputV1::Option(DimAngleOptionV1::AnnotationStyle(
        "Radians4".to_owned(),
    )));
    assert_await_prompt(&s_opt, FamilyPromptV1::SelectArcOrFirstLine);
    assert_eq!(d.session.options().style_name, "Radians4");

    let s_pts = d.feed(ParsedInputV1::Text("Points".to_owned()));
    assert_await_prompt(&s_pts, FamilyPromptV1::PickApex);
    assert_await_prompt(
        &d.feed(ParsedInputV1::Point([0.0, 0.0, 0.0])),
        FamilyPromptV1::PickFirstPoint,
    );
    assert_await_prompt(
        &d.feed(ParsedInputV1::Point([4.0, 0.0, 0.0])),
        FamilyPromptV1::PickSecondPoint,
    );
    assert_await_prompt(
        &d.feed(ParsedInputV1::Point([4.0, 4.0, 0.0])),
        FamilyPromptV1::PickDimensionLocation,
    );
    let plan = extract_ready_plan(d.feed(ParsedInputV1::Point([2.0, 1.0, 0.0])));
    let FamilyPlanV1::DimAngle {
        record,
        formatted_text,
        input_mode,
        ..
    } = plan.family;
    assert_eq!(input_mode, DimAngleInputModeV1::Points);
    assert_close(record.measurement.angle_deg, 45.0, 1e-12, "points 45 deg");
    assert_eq!(formatted_text, "0.7854 rad");

    // 2. Options persist when carried into a new session.
    let persisted = d.session.options().clone();
    let d2 = Driver::with_options(persisted, table.clone());
    assert_eq!(d2.session.options().style_name, "Radians4");
    assert_eq!(d2.session.options().input_mode, DimAngleInputModeV1::Points);

    // 3. Cancel at every prompt leaves document unchanged (NoNewRecord) and closes session.
    assert_eq!(
        Session::cancel_history_intent(),
        HistoryIntentV1::NoNewRecord
    );

    // Cancel at SelectArcOrFirstLine.
    let mut c1 = Driver::new();
    assert_eq!(
        c1.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    );
    assert!(c1.session.is_closed());

    // Cancel while AwaitService is pending.
    let mut c_svc = Driver::new();
    let _ = c_svc.feed(ParsedInputV1::Select(vec![operand(1)]));
    assert_eq!(
        c_svc.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    );
    assert!(c_svc.session.is_closed());

    // Cancel at SelectSecondLine and PickDimensionLocation (via Enter).
    let line_x = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 0.0, 0.0],
        end: [5.0, 0.0, 0.0],
    });
    let line_y = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 0.0, 0.0],
        end: [0.0, 5.0, 0.0],
    });
    let mut c2 = Driver::new();
    c2.select_and_resolve(
        operand(1),
        ExactAuthorityV1::ExactAnalyticCurve,
        line_x.clone(),
    );
    assert_eq!(
        c2.feed(ParsedInputV1::Enter).outcome,
        StepOutcomeV1::Cancelled
    );

    let mut c3 = Driver::new();
    c3.select_and_resolve(operand(1), ExactAuthorityV1::ExactAnalyticCurve, line_x);
    c3.select_and_resolve(operand(2), ExactAuthorityV1::ExactAnalyticCurve, line_y);
    assert_eq!(
        c3.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    );

    // Cancel at PickApex / PickFirstPoint / PickSecondPoint.
    for cancel_after in [0usize, 1, 2] {
        let mut cp = Driver::new();
        cp.feed(ParsedInputV1::Option(DimAngleOptionV1::Points));
        if cancel_after >= 1 {
            cp.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
        }
        if cancel_after >= 2 {
            cp.feed(ParsedInputV1::Point([1.0, 0.0, 0.0]));
        }
        assert_eq!(
            cp.feed(ParsedInputV1::Cancel).outcome,
            StepOutcomeV1::Cancelled
        );
        assert!(cp.session.is_closed());
    }
}

#[test]
fn parallel_and_skew_lines_refused_cleanly_with_retry() {
    let l1 = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 0.0, 0.0],
        end: [5.0, 0.0, 0.0],
    });
    let l_par = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 3.0, 0.0],
        end: [5.0, 3.0, 0.0],
    });
    let l_skew = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 0.0, 4.0],
        end: [0.0, 5.0, 4.0],
    });
    let l_good = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 0.0, 0.0],
        end: [0.0, 5.0, 0.0],
    });

    let mut d = Driver::new();
    d.select_and_resolve(operand(1), ExactAuthorityV1::ExactAnalyticCurve, l1);
    let r_par = d.select_and_resolve(operand(2), ExactAuthorityV1::ExactAnalyticCurve, l_par);
    assert_retry_code(
        &r_par,
        FamilyPromptV1::SelectSecondLine,
        ErrorCodeV1::ParallelLines,
    );

    let r_skew = d.select_and_resolve(operand(3), ExactAuthorityV1::ExactAnalyticCurve, l_skew);
    assert_retry_code(
        &r_skew,
        FamilyPromptV1::SelectSecondLine,
        ErrorCodeV1::SkewLines,
    );

    // Session recovers cleanly when a valid coplanar line is selected next.
    let ok = d.select_and_resolve(operand(4), ExactAuthorityV1::ExactAnalyticCurve, l_good);
    assert_await_prompt(&ok, FamilyPromptV1::PickDimensionLocation);
    let plan = extract_ready_plan(d.feed(ParsedInputV1::Point([1.0, 1.0, 0.0])));
    let FamilyPlanV1::DimAngle { record, .. } = plan.family;
    assert_close(
        record.measurement.angle_deg,
        90.0,
        1e-12,
        "recovered 90 deg",
    );
}

#[test]
fn plan_validation_stale_revision_after_selection_and_bounded_diagnostics() {
    let line_x = ExactCurveInput::Line(AnalyticLine {
        start: [0.0, 0.0, 0.0],
        end: [5.0, 0.0, 0.0],
    });

    // 1. Curve plan with cleared expected_operands is rejected by PlanV1::validate.
    let mut d = Driver::new();
    let arc = ExactCurveInput::Arc(
        AnalyticArc::new(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0],
            4.0,
            PI / 2.0,
        )
        .unwrap(),
    );
    d.select_and_resolve(operand(1), ExactAuthorityV1::ExactAnalyticCurve, arc);
    let mut bad_plan = extract_ready_plan(d.feed(ParsedInputV1::Point([2.0, 2.0, 0.0])));
    bad_plan.expected_operands.clear();
    assert_eq!(
        bad_plan.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // 2. Document revision advancing after curve resolution is rejected as StaleRevision.
    let mut d_stale = Driver::new();
    d_stale.select_and_resolve(operand(1), ExactAuthorityV1::ExactAnalyticCurve, line_x);
    let stale_ev = EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, d_stale.next_request, REVISION + 1),
        value: EventValueV1::Parsed(ParsedInputV1::Point([1.0, 1.0, 0.0])),
    };
    let err = d_stale.session.feed(stale_ev).unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::StaleRevision);

    // 3. Oversized unknown text/style name keeps retry diagnostic within MAX_TEXT_BYTES.
    let mut d_text = Driver::new();
    let huge = "x".repeat(MAX_TEXT_BYTES);
    let step = d_text.feed(ParsedInputV1::Text(huge));
    match &step.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(diag),
            ..
        } => {
            assert_eq!(diag.code, ErrorCodeV1::UnsupportedRoute);
            diag.validate().expect("diagnostic must fit MAX_TEXT_BYTES");
        }
        other => panic!("expected retry diagnostic, got {other:?}"),
    }
}

#[test]
fn stale_service_reply_at_newer_outer_revision_is_rejected_without_adopting_curve() {
    let arc = ExactCurveInput::Arc(
        AnalyticArc::new(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0],
            4.0,
            PI / 2.0,
        )
        .unwrap(),
    );

    let mut d = Driver::new();
    let step = d.feed(ParsedInputV1::Select(vec![operand(1)]));
    let req = match step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(req.correlation.base_revision, REVISION);

    // Deliver rev-11 reply inside an outer event at rev-12 -> must reject as StaleRevision.
    let stale_reply_ev = EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, d.next_request, REVISION + 1),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION,
            correlation: req.correlation,
            result: FamilyServiceResultV1::CurveResolved {
                operand: operand(1),
                authority: ExactAuthorityV1::ExactAnalyticCurve,
                geometry: arc.clone(),
            },
        }),
    };
    let err = d.session.feed(stale_reply_ev).unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::StaleRevision);
    assert!(d.session.pending_service().is_some());

    // Control: matching rev-11 reply succeeds cleanly.
    let ok_reply_ev = EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, d.next_request, REVISION),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION,
            correlation: req.correlation,
            result: FamilyServiceResultV1::CurveResolved {
                operand: operand(1),
                authority: ExactAuthorityV1::ExactAnalyticCurve,
                geometry: arc,
            },
        }),
    };
    let ok_step = d.session.feed(ok_reply_ev).unwrap();
    d.next_request += 1;
    assert_await_prompt(&ok_step, FamilyPromptV1::PickDimensionLocation);
}
