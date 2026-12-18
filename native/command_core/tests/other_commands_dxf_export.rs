//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `DXFExport` V1 session (#966).

use narwhal_command_core::other_commands::dxf_export::v1::*;

const SESSION: u64 = 966;
const DOCUMENT: [u8; 16] = [0x66; 16];
const REVISION: u64 = 11;

fn id(tag: u8) -> ObjectIdV1 {
    [tag; 16]
}

fn corr(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn op(tag: u8) -> OperandRefV1 {
    OperandRefV1 {
        object_id: id(tag),
        revision: 1,
        component: None,
    }
}

fn circle_record(tag: u8, layer: &str, center: [f64; 3], radius: f64) -> ExportObjectRecordV1 {
    ExportObjectRecordV1 {
        operand: op(tag),
        export: DxfExportObject {
            layer: layer.to_string(),
            color: None,
            geometry: DxfGeometry::Curve(DxfCurve::circle_xy(center, radius)),
        },
    }
}

fn mesh_record(tag: u8, layer: &str) -> ExportObjectRecordV1 {
    ExportObjectRecordV1 {
        operand: op(tag),
        export: DxfExportObject {
            layer: layer.to_string(),
            color: None,
            geometry: DxfGeometry::SurfaceMesh(DxfMesh {
                vertices: vec![[0.0, 0.0, 4.0], [3.0, 0.0, 4.0], [0.0, 3.0, 4.0]],
                faces: vec![vec![0, 1, 2]],
            }),
        },
    }
}

fn spline_record(tag: u8, layer: &str) -> ExportObjectRecordV1 {
    let spline = DxfSpline::from_cubic_bezier_chain(
        vec![
            [0.0, 0.0, 3.0],
            [1.0, 4.0, 3.0],
            [4.0, -4.0, 3.0],
            [5.0, 0.0, 3.0],
        ],
        false,
    )
    .unwrap();
    ExportObjectRecordV1 {
        operand: op(tag),
        export: DxfExportObject {
            layer: layer.to_string(),
            color: None,
            geometry: DxfGeometry::Curve(DxfCurve::Spline(spline)),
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
    fn start(
        operands: Vec<OperandRefV1>,
        catalog_objects: Vec<ExportObjectRecordV1>,
        persisted_options: SchemeOptions,
    ) -> (Self, StepV1) {
        let layers = vec![DxfLayer {
            name: "Cut".to_string(),
            color: LayerColor::Rgb([255, 0, 0]),
        }];
        let input = InputV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(SESSION, 1, REVISION),
            operands,
            frame: None,
            family: FamilyInputV1 {
                operation: DxfExportOperationV1::DxfExport,
                cplane: CPlaneFrameV1::WORLD_TOP,
                layers,
                catalog_objects,
                persisted_options,
            },
        };
        let (session, step) = Session::begin(input).expect("valid initial input");
        (
            Self {
                session,
                next_request: 2,
                revision: REVISION,
                session_id: SESSION,
            },
            step,
        )
    }

    fn feed(&mut self, value: ParsedInputV1) -> StepV1 {
        self.try_feed(value).expect("event should be accepted")
    }

    fn try_feed(&mut self, value: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let ev = EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(self.session_id, self.next_request, self.revision),
            value,
        };
        let res = self.session.feed(ev);
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }
}

#[test]
fn select_choose_scheme_and_export_circle_natural_and_lines() {
    let cat = vec![
        circle_record(1, "Cut", [10.0, 20.0, 0.0], 5.0),
        spline_record(2, "Cut"),
    ];
    let (mut d, step) = Driver::start(Vec::new(), cat.clone(), SchemeOptions::default());
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObjects,
            ..
        }
    ));

    let s2 = d.feed(ParsedInputV1::Select(vec![op(1)]));
    assert!(matches!(
        s2.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ChooseOptions,
            ..
        }
    ));

    let s3 = d.feed(ParsedInputV1::SetScheme(ExportScheme::R12Natural));
    assert!(matches!(s3.outcome, StepOutcomeV1::AwaitInput { .. }));
    let done = d.feed(ParsedInputV1::Enter);
    let StepOutcomeV1::Ready { plan } = done.outcome else {
        panic!("expected Ready plan");
    };
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert!(plan.consume_ids.is_empty());
    let FamilyPlanV1::DxfExport {
        report,
        applied_options,
    } = plan.family;
    assert_eq!(applied_options.scheme, ExportScheme::R12Natural);
    assert_eq!(report.max_deviation, 0.0);
    assert_eq!(report.exact_entity_count, 1);
    let text = std::str::from_utf8(&report.dxf_bytes).unwrap();
    assert!(text.contains("0\nCIRCLE\n"));
    assert!(text.contains("1\nAC1009\n"));
    assert!(d.session.is_closed());

    // Now export circle + spline using Lines scheme with tight tolerance.
    let (mut d2, step2) = Driver::start(vec![op(1), op(2)], cat, applied_options);
    assert!(matches!(
        step2.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ChooseOptions,
            ..
        }
    ));
    d2.feed(ParsedInputV1::SetScheme(ExportScheme::R12Lines));
    d2.feed(ParsedInputV1::SetTolerance(0.002));
    let done2 = d2.feed(ParsedInputV1::ConfirmExport);
    let StepOutcomeV1::Ready { plan: plan2 } = done2.outcome else {
        panic!("expected Ready plan");
    };
    let FamilyPlanV1::DxfExport { report: r2, .. } = plan2.family;
    assert_eq!(r2.approximated_count, 2);
    assert!(r2.max_deviation > 0.0 && r2.max_deviation <= 0.002);
    let text2 = std::str::from_utf8(&r2.dxf_bytes).unwrap();
    assert!(text2.contains("0\nLINE\n"));
    assert!(!text2.contains("0\nCIRCLE\n"));
}

#[test]
fn cam_preset_filters_non_curves_and_projects_to_z_zero() {
    let cat = vec![
        mesh_record(1, "Cut"),
        circle_record(2, "Cut", [3.0, 4.0, 12.0], 2.0),
    ];
    let (mut d, _) = Driver::start(vec![op(1), op(2)], cat, ExportScheme::CamImperial.options());
    let done = d.feed(ParsedInputV1::Enter);
    let StepOutcomeV1::Ready { plan } = done.outcome else {
        panic!("expected Ready plan");
    };
    let FamilyPlanV1::DxfExport { report, .. } = plan.family;
    assert_eq!(report.insunits, 1);
    assert_eq!(report.skipped_non_curves, 1);
    assert_eq!(report.mesh_entity_count, 0);
    assert_eq!(report.entity_count, 1);
    let text = std::str::from_utf8(&report.dxf_bytes).unwrap();
    assert!(text.contains("30\n0\n"));
}

#[test]
fn empty_polycurve_returns_no_change_and_does_not_fail() {
    let cat = vec![ExportObjectRecordV1 {
        operand: op(1),
        export: DxfExportObject {
            layer: "Cut".to_string(),
            color: None,
            geometry: DxfGeometry::Curve(DxfCurve::PolyCurve { segments: vec![] }),
        },
    }];
    let (mut d, _) = Driver::start(vec![op(1)], cat, SchemeOptions::default());
    let res = d.feed(ParsedInputV1::Enter);
    assert_eq!(
        res.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NothingToExport {
                skipped_non_curves: 0,
                skipped_empty: 1,
            }
        }
    );
    assert!(d.session.is_closed());
}

#[test]
fn cancel_at_any_prompt_leaves_document_unchanged_and_options_persist() {
    let cat = vec![circle_record(1, "Cut", [0.0, 0.0, 0.0], 1.0)];

    // Cancel at SelectObjects
    let (mut d1, _) = Driver::start(Vec::new(), cat.clone(), SchemeOptions::default());
    let s1 = d1.feed(ParsedInputV1::Cancel);
    assert_eq!(s1.outcome, StepOutcomeV1::Cancelled);
    assert!(d1.session.is_closed());

    // Enter at SelectObjects also cancels
    let (mut d_enter, _) = Driver::start(Vec::new(), cat.clone(), SchemeOptions::default());
    let s_enter = d_enter.feed(ParsedInputV1::Enter);
    assert_eq!(s_enter.outcome, StepOutcomeV1::Cancelled);

    // Edit options at ChooseOptions, verify persistence in session state, then cancel
    let (mut d2, _) = Driver::start(vec![op(1)], cat.clone(), SchemeOptions::default());
    d2.feed(ParsedInputV1::Text("Scheme=R2013Natural".to_string()));
    d2.feed(ParsedInputV1::Text("Unit=Inches".to_string()));
    d2.feed(ParsedInputV1::Text("Tolerance=0.025".to_string()));
    let persisted = d2.session.options();
    assert_eq!(persisted.version, DxfVersion::R2013);
    assert_eq!(persisted.unit, ExportUnit::Inches);
    assert_eq!(persisted.tolerance, 0.025);

    let s2 = d2.feed(ParsedInputV1::Cancel);
    assert_eq!(s2.outcome, StepOutcomeV1::Cancelled);
    assert!(d2.session.is_closed());
    // Persisted options remain intact in session state and can seed the next session.
    assert_eq!(d2.session.options(), persisted);

    let (mut d3, _) = Driver::start(vec![op(1)], cat, d2.session.options());
    let done = d3.feed(ParsedInputV1::Enter);
    let StepOutcomeV1::Ready { plan } = done.outcome else {
        panic!("expected Ready plan");
    };
    let FamilyPlanV1::DxfExport {
        report,
        applied_options,
    } = plan.family;
    assert_eq!(applied_options, persisted);
    assert_eq!(report.version, DxfVersion::R2013);
    assert_eq!(report.insunits, 1);
}

#[test]
fn invalid_inputs_and_correlation_errors_preserve_session_and_watermark() {
    let cat = vec![circle_record(1, "Cut", [0.0, 0.0, 0.0], 1.0)];
    let (mut d, _) = Driver::start(vec![op(1)], cat, SchemeOptions::default());

    // Non-finite tolerance rejected without advancing watermark.
    let err = d
        .try_feed(ParsedInputV1::SetTolerance(f64::NAN))
        .unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert!(!err.retryable);

    // Non-positive tolerance gives retryable diagnostic at ChooseOptions.
    let retry = d.feed(ParsedInputV1::SetTolerance(-0.5));
    match retry.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ChooseOptions,
            diagnostic: Some(diag),
            ..
        } => {
            assert_eq!(diag.code, ErrorCodeV1::InvalidTolerance);
            assert!(diag.retryable);
        }
        other => panic!("unexpected outcome: {other:?}"),
    }

    // Unknown text option retries without mutating options.
    let before = d.session.options();
    let retry_text = d.feed(ParsedInputV1::Text("BogusOption=1".to_string()));
    assert!(matches!(
        retry_text.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::UnknownOption,
                retryable: true,
                ..
            }),
            ..
        }
    ));
    assert_eq!(d.session.options(), before);

    // Duplicate / out-of-order / wrong session id rejected cleanly.
    let dup = d.session.feed(EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, d.next_request - 1, REVISION),
        value: ParsedInputV1::Enter,
    });
    assert_eq!(dup.unwrap_err().code, ErrorCodeV1::DuplicateRequest);

    let ooo = d.session.feed(EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, d.next_request + 5, REVISION),
        value: ParsedInputV1::Enter,
    });
    assert_eq!(ooo.unwrap_err().code, ErrorCodeV1::OutOfOrderRequest);

    let wrong_sess = d.session.feed(EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION + 1, d.next_request, REVISION),
        value: ParsedInputV1::Enter,
    });
    assert_eq!(wrong_sess.unwrap_err().code, ErrorCodeV1::InvalidIdentity);

    // Document revision mismatch (even newer) is rejected to prevent stale snapshot export.
    let changed_rev = d.session.feed(EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, d.next_request, REVISION + 1),
        value: ParsedInputV1::Enter,
    });
    assert_eq!(changed_rev.unwrap_err().code, ErrorCodeV1::StaleRevision);

    // Typed option edit before object selection stays at SelectObjects prompt.
    let cat2 = vec![circle_record(1, "Cut", [0.0, 0.0, 0.0], 1.0)];
    let (mut d_sel, _) = Driver::start(Vec::new(), cat2, SchemeOptions::default());
    let early_opt = d_sel.feed(ParsedInputV1::SetVersion(DxfVersion::R2018));
    assert!(matches!(
        early_opt.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObjects,
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::UnsupportedRoute,
                retryable: true,
                ..
            }),
            ..
        }
    ));
    // Stale operand revision in Select is refused cleanly.
    let stale_op = d_sel.feed(ParsedInputV1::Select(vec![OperandRefV1 {
        object_id: id(1),
        revision: 99,
        component: None,
    }]));
    assert!(matches!(
        stale_op.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObjects,
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::UnsupportedRoute,
                retryable: true,
                ..
            }),
            ..
        }
    ));

    // When tolerance cannot be met on ConfirmExport, session remains open at ChooseOptions.
    let (mut d_tol, _) = Driver::start(
        vec![op(1)],
        vec![circle_record(1, "Cut", [0.0, 0.0, 0.0], 1.0)],
        SchemeOptions {
            tolerance: 1e-12,
            ..ExportScheme::R12Lines.options()
        },
    );
    let tol_retry = d_tol.feed(ParsedInputV1::Enter);
    assert!(matches!(
        tol_retry.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ChooseOptions,
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::InvalidTolerance,
                retryable: true,
                ..
            }),
            ..
        }
    ));
    assert!(!d_tol.session.is_closed());
    d_tol.feed(ParsedInputV1::SetTolerance(0.01));
    assert!(matches!(
        d_tol.feed(ParsedInputV1::Enter).outcome,
        StepOutcomeV1::Ready { .. }
    ));
}

#[test]
fn explicit_surface_style_after_cam_clears_curves_only_and_plan_rejects_empty_bytes() {
    let (mut d, _) = Driver::start(
        vec![op(1)],
        vec![mesh_record(1, "Mesh")],
        ExportScheme::R12Natural.options(),
    );
    d.feed(ParsedInputV1::SetScheme(ExportScheme::CamMetric));
    d.feed(ParsedInputV1::SetSurfaceStyle(SurfaceStyle::Faces3D));
    let out = d.feed(ParsedInputV1::Enter);
    let StepOutcomeV1::Ready { mut plan } = out.outcome else {
        panic!("expected Ready after SetSurfaceStyle(Faces3D), got {out:?}");
    };
    let FamilyPlanV1::DxfExport { report, .. } = &mut plan.family;
    assert_eq!(report.mesh_entity_count, 1);
    assert_eq!(report.skipped_non_curves, 0);
    report.dxf_bytes.clear();
    assert!(matches!(
        plan.validate(),
        Err(ErrorV1 {
            code: ErrorCodeV1::UnsupportedRoute,
            ..
        })
    ));

    // Text `surfaces=3dface` after `CamMetric` behaves identically.
    let (mut d2, _) = Driver::start(
        vec![op(1)],
        vec![mesh_record(1, "Mesh")],
        ExportScheme::R12Natural.options(),
    );
    d2.feed(ParsedInputV1::Text("scheme=CamMetric".to_string()));
    d2.feed(ParsedInputV1::Text("surfaces=3dface".to_string()));
    assert!(matches!(
        d2.feed(ParsedInputV1::Enter).outcome,
        StepOutcomeV1::Ready { .. }
    ));
}
