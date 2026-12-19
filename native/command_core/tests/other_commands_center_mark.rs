//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `CenterMark` V1 session (Issue #952).

use narwhal_command_core::other_commands::center_mark::v1::*;
use narwhal_pure_core::detmath::DetMath;

const SESSION: u64 = 952;
const DOC: [u8; 16] = [0x95; 16];
const REV: u64 = 12;

fn id(byte: u8) -> ObjectIdV1 {
    [byte; 16]
}

fn corr(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC,
        document_revision: revision,
    }
}

fn dist3(a: Point3, b: Point3) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn rational_arc_nurbs(
    cx: f64,
    cy: f64,
    cz: f64,
    r: f64,
    spans: usize,
    sweep: f64,
) -> ExactCircularGeometryV1 {
    let d_theta = sweep / (spans as f64);
    let half_d = 0.5 * d_theta;
    let w_mid = half_d.dcos();
    let tan_half = half_d.dtan();

    let eval_pt = |theta: f64| -> Point3 { [cx + r * theta.dcos(), cy + r * theta.dsin(), cz] };

    let mut knots = Vec::with_capacity(2 * spans + 2);
    knots.push(0.0);
    knots.push(0.0);
    for i in 1..spans {
        let u = i as f64 / spans as f64;
        knots.push(u);
        knots.push(u);
    }
    knots.push(1.0);
    knots.push(1.0);

    let mut cvs = Vec::with_capacity((2 * spans + 1) * 4);
    let p0 = eval_pt(0.0);
    cvs.extend_from_slice(&[p0[0], p0[1], p0[2], 1.0]);
    for i in 0..spans {
        let a0 = (i as f64) * d_theta;
        let a1 = a0 + d_theta;
        let p_start = eval_pt(a0);
        let p_end = eval_pt(a1);
        let shoulder = [
            p_start[0] - r * tan_half * a0.dsin(),
            p_start[1] + r * tan_half * a0.dcos(),
            cz,
        ];
        cvs.extend_from_slice(&[
            shoulder[0] * w_mid,
            shoulder[1] * w_mid,
            shoulder[2] * w_mid,
            w_mid,
        ]);
        cvs.extend_from_slice(&[p_end[0], p_end[1], p_end[2], 1.0]);
    }
    ExactCircularGeometryV1::NurbsCurve {
        order: 3,
        knots,
        cvs,
        rational: true,
    }
}

fn default_input(request_id: u64) -> InputV1 {
    let style_table = AnnotationStyleTableV1 {
        styles: vec![
            AnnotationStyleV1::default(),
            AnnotationStyleV1::new("Shop", 1.0, true, 0.5, 0.25),
            AnnotationStyleV1::new("CrossOnly", 0.4, false, 0.0, 0.0),
        ],
    };
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, request_id, REV),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: CenterMarkOperationV1::CenterMark,
            cplane: CPlaneFrameV1::WORLD_TOP,
            style_table,
            initial_style: None,
            preselected: Vec::new(),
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
        Self::with_input(default_input(1))
    }

    fn with_input(input: InputV1) -> Self {
        let sid = input.correlation.session_id;
        let rev = input.correlation.document_revision;
        let (session, step) = Session::begin(input).expect("valid initial snapshot");
        step.validate().expect("valid initial step");
        Self {
            session,
            next_request: 2,
            revision: rev,
            session_id: sid,
        }
    }

    fn next_corr(&self) -> CorrelationV1 {
        corr(self.session_id, self.next_request, self.revision)
    }

    fn try_feed(&mut self, value: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: self.next_corr(),
            value,
        });
        if let Ok(step) = &res {
            step.validate().expect("emitted step must validate");
            self.next_request += 1;
        }
        res
    }

    fn feed(&mut self, value: ParsedInputV1) -> StepV1 {
        self.try_feed(value).expect("accepted event")
    }
}

#[test]
fn circle_at_5_5_r3_commits_single_undo_record_with_exact_center_and_style() {
    let mut d = Driver::new();
    assert_eq!(
        d.session.prompt(),
        Some(FamilyPromptV1::SelectCircularCurves)
    );
    assert_eq!(d.session.history_intent(), HistoryIntentV1::NoNewRecord);

    let circle_op = OperandRefV1 {
        object_id: id(1),
        revision: 1,
        component: None,
    };
    let step = d.feed(ParsedInputV1::SelectCircular(vec![CircularTargetInputV1 {
        operand: circle_op,
        geometry: rational_arc_nurbs(5.0, 5.0, 0.0, 3.0, 4, std::f64::consts::TAU),
    }]));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ConfirmSelection,
            diagnostic: None,
            ..
        }
    ));

    let done = d.feed(ParsedInputV1::Enter);
    assert!(d.session.is_closed());
    assert_eq!(
        d.session.history_intent(),
        HistoryIntentV1::ExistingSingleRecordOnApply
    );

    let StepOutcomeV1::Ready { plan } = done.outcome else {
        panic!("expected Ready plan");
    };
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert!(plan.consume_ids.is_empty());
    assert_eq!(plan.expected_operands, vec![circle_op]);

    let FamilyPlanV1::CenterMarks { style, records } = plan.family;
    assert_eq!(style.name, "Default");
    assert_eq!(records.len(), 1);
    let rec = &records[0];
    assert!(dist3(rec.center, [5.0, 5.0, 0.0]) <= 1e-12);
    assert!((rec.radius - 3.0).abs() <= 1e-12);
    assert_eq!(rec.formatted_radius, "3.000000");
    assert_eq!(rec.extension_segments.len(), 4);
}

#[test]
fn arc_90_deg_and_cylinder_master_edge_produce_exact_centers() {
    let mut d = Driver::new();
    let arc_op = OperandRefV1 {
        object_id: id(2),
        revision: 3,
        component: None,
    };
    let cyl_edge_op = OperandRefV1 {
        object_id: id(3),
        revision: 5,
        component: Some(ComponentRefV1 {
            owner_id: id(3),
            kind: ComponentKindV1::Edge,
            occurrence: 0,
            revision: 5,
        }),
    };

    // Select 90-degree arc at (5,5,0) r=3 (bbox center is (6.5, 6.5, 0))
    d.feed(ParsedInputV1::SelectCircular(vec![CircularTargetInputV1 {
        operand: arc_op,
        geometry: rational_arc_nurbs(5.0, 5.0, 0.0, 3.0, 1, std::f64::consts::FRAC_PI_2),
    }]));

    // Select tilted cylinder master edge at axis_point (2, -3, 7), r = 4
    d.feed(ParsedInputV1::SelectCircular(vec![CircularTargetInputV1 {
        operand: cyl_edge_op,
        geometry: ExactCircularGeometryV1::CylinderEdgeMaster {
            axis_point: [2.0, -3.0, 7.0],
            axis_dir: [1.0, -2.0, 2.0],
            radius: 4.0,
            ref_x_axis: None,
        },
    }]));

    // Duplicate selection of arc_op does not duplicate the emitted mark
    d.feed(ParsedInputV1::SelectCircular(vec![CircularTargetInputV1 {
        operand: arc_op,
        geometry: rational_arc_nurbs(5.0, 5.0, 0.0, 3.0, 1, std::f64::consts::FRAC_PI_2),
    }]));
    assert_eq!(d.session.selected_count(), 2);

    let done = d.feed(ParsedInputV1::Enter);
    let StepOutcomeV1::Ready { plan } = done.outcome else {
        panic!("expected Ready");
    };
    let FamilyPlanV1::CenterMarks { records, .. } = plan.family;
    assert_eq!(records.len(), 2);
    assert!(dist3(records[0].center, [5.0, 5.0, 0.0]) <= 1e-12);
    assert!(dist3(records[1].center, [2.0, -3.0, 7.0]) <= 1e-12);
    assert!((records[1].radius - 4.0).abs() <= 1e-12);
}

#[test]
fn non_circular_curve_refused_cleanly_without_losing_prior_selection() {
    let mut d = Driver::new();
    let valid_op = OperandRefV1 {
        object_id: id(10),
        revision: 1,
        component: None,
    };
    d.feed(ParsedInputV1::SelectCircular(vec![CircularTargetInputV1 {
        operand: valid_op,
        geometry: ExactCircularGeometryV1::AnalyticCircle {
            center: [1.0, 2.0, 3.0],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            radius: 2.5,
        },
    }]));
    assert_eq!(d.session.selected_count(), 1);

    // Non-circular straight line must be refused cleanly (retryable diagnostic)
    let line_op = OperandRefV1 {
        object_id: id(11),
        revision: 1,
        component: None,
    };
    let err_step = d.feed(ParsedInputV1::SelectCircular(vec![CircularTargetInputV1 {
        operand: line_op,
        geometry: ExactCircularGeometryV1::NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0],
            cvs: vec![0.0, 0.0, 0.0, 1.0, 5.0, 0.0, 0.0, 1.0],
            rational: false,
        },
    }]));
    match &err_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(diag),
            ..
        } => {
            assert_eq!(*prompt, FamilyPromptV1::ConfirmSelection);
            assert_eq!(diag.code, ErrorCodeV1::NonCircularCurve);
            assert!(diag.retryable);
        }
        other => panic!("expected retryable AwaitInput diagnostic, got {other:?}"),
    }
    assert_eq!(d.session.selected_count(), 1);

    // Bare Select (no exact geometry) also refused cleanly without changing selection
    let bare_step = d.feed(ParsedInputV1::Select(vec![line_op]));
    assert!(matches!(
        bare_step.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::UnsupportedRoute,
                retryable: true,
                ..
            }),
            ..
        }
    ));
    assert_eq!(d.session.selected_count(), 1);
}

#[test]
fn style_option_persists_across_prompts_and_rejects_unknown_styles() {
    let mut d = Driver::new();
    // Set Style option before selecting any curve
    d.feed(ParsedInputV1::Option(CenterMarkOptionV1::StyleByName(
        "shop".to_owned(),
    )));
    assert_eq!(d.session.active_style().name, "Shop");
    assert_eq!(d.session.active_style().mark_size, 1.0);

    // Unknown style is refused cleanly and keeps "Shop"
    let bad_style_step = d.feed(ParsedInputV1::Option(CenterMarkOptionV1::StyleByName(
        "MissingStyle".to_owned(),
    )));
    assert!(matches!(
        bad_style_step.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::UnknownAnnotationStyle,
                retryable: true,
                ..
            }),
            ..
        }
    ));
    assert_eq!(d.session.active_style().name, "Shop");

    // Select curve -> style persists
    d.feed(ParsedInputV1::SelectCircular(vec![CircularTargetInputV1 {
        operand: OperandRefV1 {
            object_id: id(20),
            revision: 1,
            component: None,
        },
        geometry: rational_arc_nurbs(0.0, 0.0, 0.0, 4.0, 4, std::f64::consts::TAU),
    }]));
    assert_eq!(d.session.active_style().name, "Shop");

    // Switch style via text command "Style=CrossOnly" after selecting curve
    d.feed(ParsedInputV1::Text("Style=CrossOnly".to_owned()));
    assert_eq!(d.session.active_style().name, "CrossOnly");
    assert!(!d.session.active_style().show_center_lines);

    let committed = d.feed(ParsedInputV1::ConfirmSelection);
    let StepOutcomeV1::Ready { plan } = committed.outcome else {
        panic!("expected Ready");
    };
    let FamilyPlanV1::CenterMarks { style, records } = plan.family;
    assert_eq!(style.name, "CrossOnly");
    assert_eq!(records[0].style_name, "CrossOnly");
    assert!(records[0].extension_segments.is_empty());
    assert!(dist3(records[0].cross_segments[0][0], [-0.2, 0.0, 0.0]) <= 1e-12);
    assert!(dist3(records[0].cross_segments[0][1], [0.2, 0.0, 0.0]) <= 1e-12);
}

#[test]
fn preselected_targets_and_independent_sessions_do_not_share_state() {
    let mut input_a = default_input(1);
    input_a.family.initial_style = Some("Shop".to_owned());
    input_a.family.preselected = vec![CircularTargetInputV1 {
        operand: OperandRefV1 {
            object_id: id(41),
            revision: 1,
            component: None,
        },
        geometry: ExactCircularGeometryV1::CylinderEdgeMaster {
            axis_point: [2.0, -3.0, 7.0],
            axis_dir: [0.0, 0.0, 1.0],
            radius: 4.0,
            ref_x_axis: None,
        },
    }];

    let mut input_b = default_input(1);
    input_b.correlation.session_id = SESSION + 1;

    let mut da = Driver::with_input(input_a);
    let mut db = Driver::with_input(input_b);

    assert_eq!(da.session.prompt(), Some(FamilyPromptV1::ConfirmSelection));
    assert_eq!(da.session.selected_count(), 1);
    assert_eq!(da.session.active_style().name, "Shop");

    assert_eq!(
        db.session.prompt(),
        Some(FamilyPromptV1::SelectCircularCurves)
    );
    assert_eq!(db.session.selected_count(), 0);
    assert_eq!(db.session.active_style().name, "Default");

    let ready_a = da.feed(ParsedInputV1::Enter);
    let StepOutcomeV1::Ready { plan } = ready_a.outcome else {
        panic!("expected Ready for session A");
    };
    let FamilyPlanV1::CenterMarks { style, records } = plan.family;
    assert_eq!(style.name, "Shop");
    assert_eq!(records.len(), 1);
    assert!(dist3(records[0].center, [2.0, -3.0, 7.0]) <= 1e-12);

    // Session B remains open and unaffected
    assert!(!db.session.is_closed());
    let cancelled_b = db.feed(ParsedInputV1::Cancel);
    assert_eq!(cancelled_b.outcome, StepOutcomeV1::Cancelled);
    assert_eq!(db.session.history_intent(), HistoryIntentV1::NoNewRecord);
}

#[test]
fn nil_identity_error_validates_and_non_edge_components_are_rejected() {
    let mut nil_input = default_input(1);
    nil_input.correlation.session_id = 0;
    let err = Session::begin(nil_input).expect_err("nil session_id must fail");
    assert_eq!(err.code, ErrorCodeV1::InvalidIdentity);
    assert!(err.correlation.is_none());
    err.validate().expect("returned error itself must be valid");

    let mut d = Driver::new();
    let face_op = OperandRefV1 {
        object_id: id(50),
        revision: 1,
        component: Some(ComponentRefV1 {
            owner_id: id(50),
            kind: ComponentKindV1::Face,
            occurrence: 0,
            revision: 1,
        }),
    };
    let face_err = d
        .try_feed(ParsedInputV1::SelectCircular(vec![CircularTargetInputV1 {
            operand: face_op,
            geometry: ExactCircularGeometryV1::CylinderEdgeMaster {
                axis_point: [0.0, 0.0, 0.0],
                axis_dir: [0.0, 0.0, 1.0],
                radius: 2.0,
                ref_x_axis: None,
            },
        }]))
        .expect_err("Face component must be rejected");
    assert_eq!(face_err.code, ErrorCodeV1::InvalidIdentity);
    face_err.validate().expect("face error validates");

    // Wrong history_intent on a CenterMarks plan is rejected by PlanV1::validate
    let valid_op = OperandRefV1 {
        object_id: id(51),
        revision: 1,
        component: None,
    };
    d.feed(ParsedInputV1::SelectCircular(vec![CircularTargetInputV1 {
        operand: valid_op,
        geometry: ExactCircularGeometryV1::AnalyticCircle {
            center: [0.0, 0.0, 0.0],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            radius: 2.0,
        },
    }]));
    let StepOutcomeV1::Ready { mut plan } = d.feed(ParsedInputV1::Enter).outcome else {
        panic!("expected Ready");
    };
    plan.history_intent = HistoryIntentV1::NoNewRecord;
    assert_eq!(
        plan.validate().expect_err("wrong history intent").code,
        ErrorCodeV1::InvalidIdentity
    );
    plan.history_intent = HistoryIntentV1::ExistingSingleRecordOnApply;
    let FamilyPlanV1::CenterMarks { records, .. } = &mut plan.family;
    records[0].style_name = "Other".to_owned();
    assert_eq!(
        plan.validate().expect_err("style_name mismatch").code,
        ErrorCodeV1::InvalidIdentity
    );
}

#[test]
fn opennurbs_record_stages_and_commits_cleanly_in_session() {
    const CIRCLE_HEX: &str = "fa7f0200fe01000000000000fbff02001400000000000000ddd4d74e47e9d311bfe50010830122f010f27870fcff0200c60100000000000011030000000100000003000000090000000000000000000000000000000000f03f00000000000000000000000000000000000000000000f0bf000000000000000000000000000000000a00000000000000000000000000000000000000182d4454fb21f93f182d4454fb21f93f182d4454fb210940182d4454fb210940d221337f7cd91240d221337f7cd91240182d4454fb211940182d4454fb21194009000000000000000000184000000000000000400000000000000840000000000000f03fd96cdfcc76f810405254af998acc1340d96cdfcc76f80040cc3b7f669ea0e63f000000000000f03f0000000000001c400000000000000840000000000000f03fcc3b7f669ea006c05254af998acc1340d96cdfcc76f80040cc3b7f669ea0e63f00000000000010c000000000000000400000000000000840000000000000f03fcc3b7f669ea006c0d96cdfcc76f800c0d96cdfcc76f80040cc3b7f669ea0e63f000000000000f03f00000000000008c00000000000000840000000000000f03fd96cdfcc76f81040d96cdfcc76f800c0d96cdfcc76f80040cc3b7f669ea0e63f000000000000184000000000000000400000000000000840000000000000f03f009bfbc7bdff7f02800000000000000000";
    let record_bytes: Vec<u8> = (0..CIRCLE_HEX.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&CIRCLE_HEX[i..i + 2], 16).unwrap())
        .collect();
    let mut d = Driver::new();
    let step = d.feed(ParsedInputV1::SelectCircular(vec![CircularTargetInputV1 {
        operand: OperandRefV1 {
            object_id: id(60),
            revision: 1,
            component: None,
        },
        geometry: ExactCircularGeometryV1::OpenNurbsRecord(record_bytes),
    }]));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ConfirmSelection,
            diagnostic: None,
            ..
        }
    ));
    let StepOutcomeV1::Ready { plan } = d.feed(ParsedInputV1::Enter).outcome else {
        panic!("expected Ready");
    };
    let FamilyPlanV1::CenterMarks { records, .. } = plan.family;
    assert!(dist3(records[0].center, [1.0, 2.0, 3.0]) <= 1e-12);
    assert!((records[0].radius - 5.0).abs() <= 1e-12);
}

#[test]
fn cancel_at_every_prompt_leaves_document_unchanged() {
    // 1. Cancel at initial SelectCircularCurves prompt
    let mut d1 = Driver::new();
    let s1 = d1.feed(ParsedInputV1::Cancel);
    assert_eq!(s1.outcome, StepOutcomeV1::Cancelled);
    assert!(d1.session.is_closed());
    assert_eq!(d1.session.history_intent(), HistoryIntentV1::NoNewRecord);

    // 2. Enter on empty selection cancels
    let mut d2 = Driver::new();
    let s2 = d2.feed(ParsedInputV1::Enter);
    assert_eq!(s2.outcome, StepOutcomeV1::Cancelled);
    assert_eq!(d2.session.history_intent(), HistoryIntentV1::NoNewRecord);

    // 3. Cancel after changing Style and selecting a curve leaves document unchanged
    let mut d3 = Driver::new();
    d3.feed(ParsedInputV1::Option(CenterMarkOptionV1::StyleByName(
        "Shop".to_owned(),
    )));
    d3.feed(ParsedInputV1::SelectCircular(vec![CircularTargetInputV1 {
        operand: OperandRefV1 {
            object_id: id(30),
            revision: 1,
            component: None,
        },
        geometry: ExactCircularGeometryV1::CylinderEdgeMaster {
            axis_point: [2.0, -3.0, 7.0],
            axis_dir: [0.0, 0.0, 1.0],
            radius: 4.0,
            ref_x_axis: None,
        },
    }]));
    assert_eq!(d3.session.prompt(), Some(FamilyPromptV1::ConfirmSelection));
    let s3 = d3.feed(ParsedInputV1::Cancel);
    assert_eq!(s3.outcome, StepOutcomeV1::Cancelled);
    assert!(d3.session.is_closed());
    assert_eq!(d3.session.history_intent(), HistoryIntentV1::NoNewRecord);

    // Further feed after close fails with AlreadyComplete
    let after = d3.try_feed(ParsedInputV1::Enter);
    assert!(matches!(
        after,
        Err(ErrorV1 {
            code: ErrorCodeV1::AlreadyComplete,
            ..
        })
    ));
}

#[test]
fn correlation_bounds_and_nonfinite_rejection_preserve_watermark() {
    let mut d = Driver::new();

    // Out-of-order request_id does not advance watermark
    let err_ooo = d
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(SESSION, 99, REV),
            value: ParsedInputV1::Cancel,
        })
        .expect_err("out of order must be rejected");
    assert_eq!(err_ooo.code, ErrorCodeV1::OutOfOrderRequest);

    // Stale revision rejected without advancing watermark
    let err_stale = d
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(SESSION, 2, REV - 1),
            value: ParsedInputV1::Cancel,
        })
        .expect_err("stale revision must be rejected");
    assert_eq!(err_stale.code, ErrorCodeV1::StaleRevision);

    // Non-finite style rejected without advancing watermark
    let err_nf = d
        .try_feed(ParsedInputV1::Option(CenterMarkOptionV1::StyleSpec(
            AnnotationStyleV1::new("Custom", f64::NAN, true, 0.5, 0.1),
        )))
        .expect_err("NaN style must be rejected");
    assert_eq!(err_nf.code, ErrorCodeV1::NonFinite);

    // Corrected request_id 2 still succeeds!
    let ok = d.feed(ParsedInputV1::ConfirmSelection);
    assert_eq!(
        ok.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::EmptySelectionConfirmed
        }
    );
    assert_eq!(d.session.history_intent(), HistoryIntentV1::NoNewRecord);
}
