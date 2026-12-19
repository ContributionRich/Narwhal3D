// SPDX-License-Identifier: GPL-3.0-or-later

//! Integration tests for the offline `Insert` V1 session (#994).

use narwhal_command_core::other_commands::insert::v1::*;

const SESSION: u64 = 99;
const DOCUMENT: [u8; 16] = [42; 16];
const REVISION: u64 = 12;

fn correlation_for(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn default_definitions() -> Vec<DefinitionSummaryV1> {
    vec![
        DefinitionSummaryV1 {
            name: "Bracket_M6".into(),
            base_point: [1.0, -2.0, 0.5],
            member_count: 2,
        },
        DefinitionSummaryV1 {
            name: "Bracket_M8".into(),
            base_point: [0.0, 0.0, 0.0],
            member_count: 2,
        },
        DefinitionSummaryV1 {
            name: "Washer_Flat".into(),
            base_point: [0.0, 0.0, 0.0],
            member_count: 1,
        },
    ]
}

fn make_input(request_id: u64, revision: u64, cplane: CPlaneFrameV1) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, request_id, revision),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: InsertOperationV1::Insert,
            cplane,
            existing_definitions: default_definitions(),
            current_layer: "Assemblies".into(),
            options: InsertOptionsV1::default(),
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
}

impl Driver {
    fn new(cplane: CPlaneFrameV1) -> Self {
        let (session, step) = Session::begin(make_input(1, REVISION, cplane)).expect("begin");
        assert_eq!(step.schema_version, SCHEMA_VERSION);
        assert_eq!(step.correlation.request_id, 1);
        Self {
            session,
            next_request: 2,
            revision: REVISION,
        }
    }

    fn correlation(&self) -> CorrelationV1 {
        correlation_for(SESSION, self.next_request, self.revision)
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

    fn reply(&mut self, reply: ServiceReplyV1) -> StepV1 {
        let step = self
            .session
            .feed(reply_event(self.correlation(), reply))
            .expect("accepted reply");
        self.next_request += 1;
        step
    }
}

fn reference_transform(
    base: Point3,
    insertion: Point3,
    scale: [f64; 3],
    angle_radians: f64,
    cplane_z: Point3,
) -> Matrix4 {
    let norm =
        (cplane_z[0] * cplane_z[0] + cplane_z[1] * cplane_z[1] + cplane_z[2] * cplane_z[2]).sqrt();
    let ux = cplane_z[0] / norm;
    let uy = cplane_z[1] / norm;
    let uz = cplane_z[2] / norm;

    let c = angle_radians.cos();
    let s = angle_radians.sin();
    let t = 1.0 - c;

    let r = [
        [
            c + ux * ux * t,
            ux * uy * t - uz * s,
            ux * uz * t + uy * s,
            0.0,
        ],
        [
            uy * ux * t + uz * s,
            c + uy * uy * t,
            uy * uz * t - ux * s,
            0.0,
        ],
        [
            uz * ux * t - uy * s,
            uz * uy * t + ux * s,
            c + uz * uz * t,
            0.0,
        ],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let s_mat = [
        [scale[0], 0.0, 0.0, 0.0],
        [0.0, scale[1], 0.0, 0.0],
        [0.0, 0.0, scale[2], 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let t_neg_base = [
        [1.0, 0.0, 0.0, -base[0]],
        [0.0, 1.0, 0.0, -base[1]],
        [0.0, 0.0, 1.0, -base[2]],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let t_ins = [
        [1.0, 0.0, 0.0, insertion[0]],
        [0.0, 1.0, 0.0, insertion[1]],
        [0.0, 0.0, 1.0, insertion[2]],
        [0.0, 0.0, 0.0, 1.0],
    ];

    fn mul(a: Matrix4, b: Matrix4) -> Matrix4 {
        let mut out = [[0.0; 4]; 4];
        for i in 0..4 {
            for j in 0..4 {
                out[i][j] =
                    a[i][0] * b[0][j] + a[i][1] * b[1][j] + a[i][2] * b[2][j] + a[i][3] * b[3][j];
            }
        }
        out
    }

    mul(t_ins, mul(r, mul(s_mat, t_neg_base)))
}

fn assert_matrix_close(actual: &Matrix4, expected: &Matrix4, tol: f64) {
    for r in 0..4 {
        for c in 0..4 {
            let diff = (actual[r][c] - expected[r][c]).abs();
            assert!(
                diff <= tol,
                "matrix mismatch at [{r}][{c}]: actual={}, expected={}, diff={diff}",
                actual[r][c],
                expected[r][c]
            );
        }
    }
}

#[test]
fn descriptor_validates_and_carries_expected_options() {
    let desc = descriptor();
    desc.validate().expect("valid descriptor");
    assert_eq!(desc.name, "Insert");
    let option_names: Vec<&str> = desc.options.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(option_names, vec!["As", "Scale", "Angle", "File"]);
}

#[test]
fn full_flow_tilted_cplane_xyz_scale_and_plan_transform_within_1e12() {
    let tilted_cplane = CPlaneFrameV1 {
        origin: [2.0, 3.0, 4.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [1.0, 2.0, 3.0],
    };
    let mut driver = Driver::new(tilted_cplane);
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::DefinitionOrFile)
    );

    let step = driver.feed(ParsedInputV1::Option(InsertOptionV1::As(
        InsertAsV1::Objects,
    )));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::DefinitionOrFile,
            ..
        }
    ));

    let step = driver.feed(ParsedInputV1::DefinitionName("bracket_m6".into()));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::InsertionPoint,
            ..
        }
    ));

    let insertion = [10.0, 20.0, -5.0];
    let step = driver.feed(ParsedInputV1::InsertionPoint(insertion));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ScaleUniform,
            ..
        }
    ));

    let scale = [2.0, 0.5, 3.0];
    let step = driver.feed(ParsedInputV1::ScaleXyz(scale));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::RotationAngle,
            ..
        }
    ));

    let angle_deg = 42.5;
    let step = driver.feed(ParsedInputV1::AngleDegrees(angle_deg));
    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("valid plan");
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert!(driver.session.is_closed());

    let want_matrix = reference_transform(
        [1.0, -2.0, 0.5],
        insertion,
        scale,
        angle_deg.to_radians(),
        tilted_cplane.z_axis,
    );
    match plan.family {
        FamilyPlanV1::Insert {
            definition_name,
            source_file,
            link_mode,
            insert_as,
            current_layer,
            transform,
            preserve_exact_analytic_members,
            ..
        } => {
            assert_eq!(definition_name, "Bracket_M6");
            assert!(source_file.is_none());
            assert_eq!(link_mode, DefinitionLinkModeV1::Embedded);
            assert_eq!(insert_as, InsertAsV1::Objects);
            assert_eq!(current_layer, "Assemblies");
            assert!(preserve_exact_analytic_members);
            assert_matrix_close(&transform, &want_matrix, 1e-12);
        }
    }
}

#[test]
fn external_file_conflict_keep_both_and_unreadable_file_refusal() {
    // Case A: Conflict resolved with KeepBoth -> deterministic "Bracket_M6 01"
    let mut driver = Driver::new(CPlaneFrameV1::WORLD_TOP);
    driver.feed(ParsedInputV1::Text("As=Group".into()));
    driver.feed(ParsedInputV1::Text("File".into()));
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::ExternalFilePath)
    );
    let step = driver.feed(ParsedInputV1::FilePath("/models/bracket_m6.nwblk".into()));
    let req = match step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(
        req.request,
        FamilyServiceRequestV1::LoadExternalModel {
            path: "/models/bracket_m6.nwblk".into()
        }
    );

    let step = driver.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::ExternalModelConflict {
            incoming_name: "Bracket_M6".into(),
            existing_name: "Bracket_M6".into(),
            base_point: [0.0, 0.0, 0.0],
            member_count: 3,
            exact_members_preserved: true,
            source_sha256: [7u8; 32],
        },
    });
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ConflictResolution,
            ..
        }
    ));

    let step = driver.feed(ParsedInputV1::ConflictResolution(
        ConflictResolutionV1::KeepBoth,
    ));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::InsertionPoint,
            ..
        }
    ));

    driver.feed(ParsedInputV1::Point([1.0, 2.0, 3.0]));
    driver.feed(ParsedInputV1::Enter); // default uniform scale 1.0
    let ready = driver.feed(ParsedInputV1::Enter); // default angle 0.0
    match ready.outcome {
        StepOutcomeV1::Ready { plan } => {
            plan.validate().expect("valid plan");
            match plan.family {
                FamilyPlanV1::Insert {
                    definition_name,
                    source_file,
                    source_sha256,
                    conflict_resolution,
                    insert_as,
                    link_mode,
                    ..
                } => {
                    assert_eq!(definition_name, "Bracket_M6 01");
                    assert_eq!(source_file.as_deref(), Some("/models/bracket_m6.nwblk"));
                    assert_eq!(source_sha256, Some([7u8; 32]));
                    assert_eq!(conflict_resolution, Some(ConflictResolutionV1::KeepBoth));
                    assert_eq!(insert_as, InsertAsV1::Group);
                    assert_eq!(link_mode, DefinitionLinkModeV1::Embedded);
                }
            }
        }
        other => panic!("expected Ready, got {other:?}"),
    }

    // Case B: Unreadable external file refuses cleanly and closes session.
    let mut bad_file = Driver::new(CPlaneFrameV1::WORLD_TOP);
    let step = bad_file.feed(ParsedInputV1::Option(InsertOptionV1::File(
        "/missing/model.nwblk".into(),
    )));
    let req = match step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let step = bad_file.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: SCHEMA_VERSION,
                code: ErrorCodeV1::FileReadFailed,
                correlation: None,
                field: FamilyFieldV1::FilePath,
                diagnostic: "Insert: cannot read file '/missing/model.nwblk': No such file".into(),
                retryable: false,
            },
        }),
    });
    match step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::FileReadFailed);
        }
        other => panic!("expected terminal Refused, got {other:?}"),
    }
    assert!(bad_file.session.is_closed());
}

#[test]
fn unknown_definition_lists_close_matches_and_zero_or_nonfinite_scale_refused() {
    let mut driver = Driver::new(CPlaneFrameV1::WORLD_TOP);

    // Unknown definition refuses with close matches and stays on DefinitionOrFile prompt.
    let step = driver.feed(ParsedInputV1::DefinitionName("Braket_M6".into()));
    match &step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(!terminal);
            assert_eq!(error.code, ErrorCodeV1::UnknownDefinition);
            assert!(error.diagnostic.contains("Bracket_M6"));
            assert!(error.diagnostic.contains("Bracket_M8"));
        }
        other => panic!("expected Refused, got {other:?}"),
    }
    assert_eq!(
        driver.session.prompt(),
        Some(FamilyPromptV1::DefinitionOrFile)
    );

    // Zero scale option is also refused without closing.
    let step = driver.feed(ParsedInputV1::Option(InsertOptionV1::ScaleXyz([
        1.0, 0.0, 1.0,
    ])));
    match &step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(!terminal);
            assert_eq!(error.code, ErrorCodeV1::InvalidScale);
        }
        other => panic!("expected InvalidScale refusal, got {other:?}"),
    }

    // Recover with a valid definition and reach Scale prompt.
    driver.feed(ParsedInputV1::DefinitionName("Bracket_M6".into()));
    driver.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));

    // Scale 0.0 at Scale prompt is refused cleanly.
    let step = driver.feed(ParsedInputV1::Scalar(0.0));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::InvalidScale,
                ..
            },
            terminal: false
        }
    ));

    // NaN scale is rejected without advancing request watermark.
    let saved_req = driver.next_request;
    let err = driver
        .try_feed(ParsedInputV1::Scalar(f64::NAN))
        .expect_err("NaN rejected");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert_eq!(driver.next_request, saved_req);

    // Valid scale then angle succeeds.
    driver.feed(ParsedInputV1::Scalar(2.0));
    let step = driver.feed(ParsedInputV1::Enter);
    assert!(matches!(step.outcome, StepOutcomeV1::Ready { .. }));
}

#[test]
fn cancel_at_every_prompt_leaves_session_closed_with_no_plan() {
    // 1. Cancel at DefinitionOrFile
    let mut d1 = Driver::new(CPlaneFrameV1::WORLD_TOP);
    assert!(matches!(
        d1.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    ));
    assert!(d1.session.is_closed());

    // 2. Cancel at ExternalFilePath
    let mut d2 = Driver::new(CPlaneFrameV1::WORLD_TOP);
    d2.feed(ParsedInputV1::Text("File".into()));
    assert_eq!(d2.session.prompt(), Some(FamilyPromptV1::ExternalFilePath));
    assert!(matches!(
        d2.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    ));
    assert!(d2.session.is_closed());

    // 3. Cancel while AwaitService is pending
    let mut d3 = Driver::new(CPlaneFrameV1::WORLD_TOP);
    d3.feed(ParsedInputV1::Option(InsertOptionV1::File(
        "/tmp/part.nwblk".into(),
    )));
    assert!(d3.session.pending_service().is_some());
    assert!(matches!(
        d3.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    ));
    assert!(d3.session.is_closed());

    // 4. Cancel at ConflictResolution
    let mut d4 = Driver::new(CPlaneFrameV1::WORLD_TOP);
    let req = match d4
        .feed(ParsedInputV1::Option(InsertOptionV1::File(
            "/tmp/part.nwblk".into(),
        )))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    d4.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::ExternalModelConflict {
            incoming_name: "Bracket_M6".into(),
            existing_name: "Bracket_M6".into(),
            base_point: [0.0, 0.0, 0.0],
            member_count: 2,
            exact_members_preserved: true,
            source_sha256: [9u8; 32],
        },
    });
    assert_eq!(
        d4.session.prompt(),
        Some(FamilyPromptV1::ConflictResolution)
    );
    assert!(matches!(
        d4.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    ));
    assert!(d4.session.is_closed());

    // 5. Cancel at InsertionPoint
    let mut d5 = Driver::new(CPlaneFrameV1::WORLD_TOP);
    d5.feed(ParsedInputV1::DefinitionName("Bracket_M6".into()));
    assert_eq!(d5.session.prompt(), Some(FamilyPromptV1::InsertionPoint));
    assert!(matches!(
        d5.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    ));
    assert!(d5.session.is_closed());

    // 6. Cancel at Scale
    let mut d6 = Driver::new(CPlaneFrameV1::WORLD_TOP);
    d6.feed(ParsedInputV1::DefinitionName("Bracket_M6".into()));
    d6.feed(ParsedInputV1::Point([1.0, 2.0, 3.0]));
    assert_eq!(d6.session.prompt(), Some(FamilyPromptV1::ScaleUniform));
    assert!(matches!(
        d6.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    ));
    assert!(d6.session.is_closed());

    // 7. Cancel at RotationAngle
    let mut d7 = Driver::new(CPlaneFrameV1::WORLD_TOP);
    d7.feed(ParsedInputV1::DefinitionName("Bracket_M6".into()));
    d7.feed(ParsedInputV1::Point([1.0, 2.0, 3.0]));
    d7.feed(ParsedInputV1::Scalar(2.0));
    assert_eq!(d7.session.prompt(), Some(FamilyPromptV1::RotationAngle));
    assert!(matches!(
        d7.feed(ParsedInputV1::Cancel).outcome,
        StepOutcomeV1::Cancelled
    ));
    assert!(d7.session.is_closed());
}

#[test]
fn newer_or_older_document_revision_is_rejected_as_stale() {
    let mut driver = Driver::new(CPlaneFrameV1::WORLD_TOP);
    let newer_corr = correlation_for(SESSION, driver.next_request, REVISION + 1);
    let err = driver
        .session
        .feed(event(
            newer_corr,
            ParsedInputV1::DefinitionName("Bracket_M6".into()),
        ))
        .expect_err("revision mismatch must reject");
    assert_eq!(err.code, ErrorCodeV1::StaleRevision);

    let older_corr = correlation_for(SESSION, driver.next_request, REVISION - 1);
    let err = driver
        .session
        .feed(event(
            older_corr,
            ParsedInputV1::DefinitionName("Bracket_M6".into()),
        ))
        .expect_err("older revision must reject");
    assert_eq!(err.code, ErrorCodeV1::StaleRevision);
}

#[test]
fn validation_and_edge_cases_nonfinite_text_keepboth_limit_and_prompt_defaults() {
    // 1. Non-finite family cplane rejected at begin even when frame is None.
    let mut bad_input = make_input(1, REVISION, CPlaneFrameV1::WORLD_TOP);
    bad_input.family.cplane.origin = [f64::NAN, 0.0, 0.0];
    assert_eq!(
        Session::begin(bad_input)
            .expect_err("non-finite origin")
            .code,
        ErrorCodeV1::NonFinite
    );

    // 2. Non-finite scale text ("Scale=inf" and "1,inf,1") preserves request_id for retry.
    let mut driver = Driver::new(CPlaneFrameV1::WORLD_TOP);
    let saved = driver.next_request;
    let err = driver
        .try_feed(ParsedInputV1::Text("Scale=inf".into()))
        .expect_err("Scale=inf must error NonFinite");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert_eq!(driver.next_request, saved);

    driver.feed(ParsedInputV1::Option(InsertOptionV1::ScaleXyz([
        2.0, 3.0, 4.0,
    ])));
    driver.feed(ParsedInputV1::Option(InsertOptionV1::Angle(30.0)));
    driver.feed(ParsedInputV1::DefinitionName("Bracket_M6".into()));
    driver.feed(ParsedInputV1::Point([0.0, 0.0, 0.0]));
    assert_eq!(
        driver.session.prompt_text().as_deref(),
        Some("Scale X, Y, Z <2, 3, 4>:")
    );

    let saved_scale_req = driver.next_request;
    let err = driver
        .try_feed(ParsedInputV1::Text("1,inf,1".into()))
        .expect_err("1,inf,1 must error NonFinite");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    assert_eq!(driver.next_request, saved_scale_req);

    // Switching back to Uniform resets scale uniformly and updates live prompt_text.
    driver.feed(ParsedInputV1::Option(InsertOptionV1::ScaleMode(
        ScaleModeV1::Uniform,
    )));
    assert_eq!(
        driver.session.prompt_text().as_deref(),
        Some("Scale factor <2>:")
    );
    driver.feed(ParsedInputV1::Enter);
    assert_eq!(
        driver.session.prompt_text().as_deref(),
        Some("Rotation angle <30>:")
    );
    let ready = driver.feed(ParsedInputV1::Enter);
    let mut plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("valid plan");

    // 3. Plan validation catches mismatched angle_degrees vs angle_radians.
    let FamilyPlanV1::Insert {
        ref mut angle_degrees,
        ..
    } = plan.family;
    *angle_degrees = 90.0;
    assert_eq!(
        plan.validate().expect_err("mismatched angle").code,
        ErrorCodeV1::ReplyMismatch
    );

    // 4. KeepBoth on a MAX_TEXT_BYTES-length name stays within MAX_TEXT_BYTES.
    let long_name = "A".repeat(MAX_TEXT_BYTES);
    let mut long_input = make_input(1, REVISION, CPlaneFrameV1::WORLD_TOP);
    long_input.family.existing_definitions = vec![DefinitionSummaryV1 {
        name: long_name.clone(),
        base_point: [0.0, 0.0, 0.0],
        member_count: 1,
    }];
    let (mut long_sess, _) = Session::begin(long_input).expect("begin long");
    let step = long_sess
        .feed(event(
            correlation_for(SESSION, 2, REVISION),
            ParsedInputV1::Option(InsertOptionV1::File("/tmp/long.nwblk".into())),
        ))
        .expect("file");
    let req = match step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    long_sess
        .feed(reply_event(
            correlation_for(SESSION, 3, REVISION),
            ServiceReplyV1 {
                schema_version: SCHEMA_VERSION,
                correlation: req.correlation,
                result: FamilyServiceResultV1::ExternalModelConflict {
                    incoming_name: long_name.clone(),
                    existing_name: long_name,
                    base_point: [0.0, 0.0, 0.0],
                    member_count: 1,
                    exact_members_preserved: true,
                    source_sha256: [5u8; 32],
                },
            },
        ))
        .expect("conflict");
    long_sess
        .feed(event(
            correlation_for(SESSION, 4, REVISION),
            ParsedInputV1::ConflictResolution(ConflictResolutionV1::KeepBoth),
        ))
        .expect("keep both");
    long_sess
        .feed(event(
            correlation_for(SESSION, 5, REVISION),
            ParsedInputV1::Point([0.0, 0.0, 0.0]),
        ))
        .expect("point");
    long_sess
        .feed(event(
            correlation_for(SESSION, 6, REVISION),
            ParsedInputV1::Enter,
        ))
        .expect("scale");
    let long_ready = long_sess
        .feed(event(
            correlation_for(SESSION, 7, REVISION),
            ParsedInputV1::Enter,
        ))
        .expect("angle");
    match long_ready.outcome {
        StepOutcomeV1::Ready { plan } => {
            plan.validate()
                .expect("bounded KeepBoth plan must validate");
            let FamilyPlanV1::Insert {
                definition_name, ..
            } = plan.family;
            assert!(definition_name.len() <= MAX_TEXT_BYTES);
            assert!(definition_name.ends_with(" 01"));
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}
