// SPDX-License-Identifier: GPL-3.0-or-later

//! Integration tests for the offline `Insert` V1 session (#994) built on `#1270`'s shared block table.

use narwhal_command_core::other_commands::insert::v1::*;
use narwhal_pure_core::detmath::DetMath;

const SESSION: u64 = 99;
const DOCUMENT: [u8; 16] = [42; 16];
const REVISION: u64 = 12;
const LAYER_ASSEMBLIES: LayerId = 10;

fn correlation_for(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn geom_member(id: ObjectId, object_id: ObjectId, kind: MemberGeometryKind) -> BlockMember {
    BlockMember {
        id,
        layer_id: LAYER_ASSEMBLIES,
        kind: BlockMemberKind::Geometry { object_id, kind },
    }
}

fn default_block_table() -> BlockTable {
    let mut table = BlockTable::new();
    table
        .add_definition(BlockDefinition {
            id: 1,
            name: "Bracket_M6".into(),
            description: String::new(),
            url: String::new(),
            url_description: String::new(),
            base_point: [1.0, -2.0, 0.5],
            link_mode: BlockLinkMode::Embedded,
            link_path: None,
            members: vec![
                geom_member(101, 1001, MemberGeometryKind::Solid),
                geom_member(102, 1002, MemberGeometryKind::Curve),
            ],
        })
        .expect("add Bracket_M6");
    table
        .add_definition(BlockDefinition {
            id: 2,
            name: "Bracket_M8".into(),
            description: String::new(),
            url: String::new(),
            url_description: String::new(),
            base_point: [0.0, 0.0, 0.0],
            link_mode: BlockLinkMode::Embedded,
            link_path: None,
            members: vec![
                geom_member(201, 2001, MemberGeometryKind::Solid),
                geom_member(202, 2002, MemberGeometryKind::Surface),
            ],
        })
        .expect("add Bracket_M8");
    table
        .add_definition(BlockDefinition {
            id: 3,
            name: "Washer_Flat".into(),
            description: String::new(),
            url: String::new(),
            url_description: String::new(),
            base_point: [0.0, 0.0, 0.0],
            link_mode: BlockLinkMode::Embedded,
            link_path: None,
            members: vec![geom_member(301, 3001, MemberGeometryKind::Solid)],
        })
        .expect("add Washer_Flat");
    table
}

fn make_input_with_table(
    request_id: u64,
    revision: u64,
    cplane: CPlaneFrameV1,
    block_table: BlockTable,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, request_id, revision),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: InsertOperationV1::Insert,
            cplane,
            block_table,
            current_layer_id: LAYER_ASSEMBLIES,
            current_layer: "Assemblies".into(),
            options: InsertOptionsV1::default(),
        },
    }
}

fn make_input(request_id: u64, revision: u64, cplane: CPlaneFrameV1) -> InputV1 {
    make_input_with_table(request_id, revision, cplane, default_block_table())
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
        Self::with_table(cplane, default_block_table())
    }

    fn with_table(cplane: CPlaneFrameV1, table: BlockTable) -> Self {
        let (session, step) =
            Session::begin(make_input_with_table(1, REVISION, cplane, table)).expect("begin");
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
) -> [[f64; 4]; 4] {
    let norm =
        (cplane_z[0] * cplane_z[0] + cplane_z[1] * cplane_z[1] + cplane_z[2] * cplane_z[2]).sqrt();
    let ux = cplane_z[0] / norm;
    let uy = cplane_z[1] / norm;
    let uz = cplane_z[2] / norm;

    let c = angle_radians.dcos();
    let s = angle_radians.dsin();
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

    fn mul(a: [[f64; 4]; 4], b: [[f64; 4]; 4]) -> [[f64; 4]; 4] {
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

fn assert_matrix_close(actual: &AffineTransform4x4, expected: &[[f64; 4]; 4], tol: f64) {
    for (r, (actual_row, expected_row)) in actual.rows.iter().zip(expected.iter()).enumerate() {
        for (c, (actual_val, expected_val)) in
            actual_row.iter().zip(expected_row.iter()).enumerate()
        {
            let diff = (actual_val - expected_val).abs();
            assert!(
                diff <= tol,
                "matrix mismatch at [{r}][{c}]: actual={actual_val}, expected={expected_val}, diff={diff}",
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
        InsertAsV1::BlockInstance,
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
    match &plan.family {
        FamilyPlanV1::Insert {
            definition_id,
            definition_name,
            source_file,
            link_mode,
            insert_as,
            current_layer_id,
            current_layer,
            transform,
            placed_instance,
            preserve_exact_analytic_members,
            ..
        } => {
            assert_eq!(*definition_id, 1);
            assert_eq!(definition_name, "Bracket_M6");
            assert!(source_file.is_none());
            assert_eq!(*link_mode, BlockLinkMode::Embedded);
            assert_eq!(*insert_as, InsertAsV1::BlockInstance);
            assert_eq!(*current_layer_id, LAYER_ASSEMBLIES);
            assert_eq!(current_layer, "Assemblies");
            assert!(*preserve_exact_analytic_members);
            assert_matrix_close(transform, &want_matrix, 1e-12);
            let inst = placed_instance
                .as_ref()
                .expect("BlockInstance mode must carry placed_instance");
            assert_eq!(inst.definition_id, 1);
            assert_eq!(inst.layer_id, LAYER_ASSEMBLIES);
            assert_eq!(inst.state, ObjectState::Normal);
            assert_matrix_close(&inst.transform, &want_matrix, 1e-12);
        }
    }

    // Apply onto #1270's BlockTable and verify the placed BlockInstance is stored.
    let mut table = default_block_table();
    let outcome = plan
        .apply_to_block_table(&mut table)
        .expect("apply BlockInstance");
    let inst = match outcome {
        PlacementOutcomeV1::BlockInstance(inst) => inst,
        other => panic!("expected BlockInstance outcome, got {other:?}"),
    };
    assert_eq!(table.instance_count(), 1);
    assert_eq!(table.top_level_use_count(1), 1);
    let stored = table.instance(inst.id).expect("stored instance");
    assert_eq!(stored, &inst);
    assert_matrix_close(&stored.transform, &want_matrix, 1e-12);
}

#[test]
fn external_file_conflict_keep_both_and_unreadable_file_refusal() {
    // Case A: Conflict resolved with KeepBoth -> BlockTable::next_unique_definition_name ("Bracket_M6_1")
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

    let ext_members = vec![
        geom_member(501, 5001, MemberGeometryKind::Solid),
        geom_member(502, 5002, MemberGeometryKind::Curve),
    ];
    let step = driver.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::ExternalModelConflict {
            incoming_name: "Bracket_M6".into(),
            existing_name: "Bracket_M6".into(),
            base_point: [0.0, 0.0, 0.0],
            members: ext_members.clone(),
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
    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("valid plan");
    match &plan.family {
        FamilyPlanV1::Insert {
            definition_id,
            definition_name,
            source_file,
            source_sha256,
            conflict_resolution,
            insert_as,
            link_mode,
            placed_instance,
            ..
        } => {
            assert_eq!(*definition_id, 4);
            assert_eq!(definition_name, "Bracket_M6_1");
            assert_eq!(source_file.as_deref(), Some("/models/bracket_m6.nwblk"));
            assert_eq!(*source_sha256, Some([7u8; 32]));
            assert_eq!(*conflict_resolution, Some(ConflictResolutionV1::KeepBoth));
            assert_eq!(*insert_as, InsertAsV1::Group);
            assert_eq!(*link_mode, BlockLinkMode::Embedded);
            assert!(placed_instance.is_none());
        }
    }

    let mut table = default_block_table();
    let outcome = plan
        .apply_to_block_table(&mut table)
        .expect("apply KeepBoth Group");
    assert_eq!(table.definition_count(), 4);
    assert_eq!(table.instance_count(), 0);
    let added = table
        .definition_by_name("Bracket_M6_1")
        .expect("KeepBoth added new definition");
    assert_eq!(added.members, ext_members);
    match outcome {
        PlacementOutcomeV1::Group {
            layer_id,
            members,
            preserve_exact_analytic_members,
        } => {
            assert_eq!(layer_id, LAYER_ASSEMBLIES);
            assert!(preserve_exact_analytic_members);
            assert_eq!(members.len(), 2);
            let pt = members[0]
                .transform
                .transform_point([0.5, -1.0, 2.0])
                .expect("transform point");
            assert!((pt[0] - 1.5).abs() < 1e-12);
            assert!((pt[1] - 1.0).abs() < 1e-12);
            assert!((pt[2] - 5.0).abs() < 1e-12);
        }
        other => panic!("expected Group outcome, got {other:?}"),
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

    // Invalid control-character or over-256-byte definition name is refused via normalize_definition_name.
    let step = driver.feed(ParsedInputV1::DefinitionName("Bad\nName".into()));
    match &step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(!terminal);
            assert_eq!(error.code, ErrorCodeV1::InvalidDefinitionName);
        }
        other => panic!("expected InvalidDefinitionName refusal, got {other:?}"),
    }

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
            members: vec![geom_member(901, 9001, MemberGeometryKind::Solid)],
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

    // 3. Plan validation catches mismatched angle_degrees vs angle_radians and tampered placed_instance.
    let mut bad_instance_plan = plan.clone();
    let FamilyPlanV1::Insert {
        ref mut placed_instance,
        ..
    } = bad_instance_plan.family;
    if let Some(ref mut inst) = placed_instance {
        inst.transform = AffineTransform4x4::IDENTITY;
    }
    assert_eq!(
        bad_instance_plan
            .validate()
            .expect_err("mismatched placed_instance transform")
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    let FamilyPlanV1::Insert {
        ref mut angle_degrees,
        ..
    } = plan.family;
    *angle_degrees = 90.0;
    assert_eq!(
        plan.validate().expect_err("mismatched angle").code,
        ErrorCodeV1::ReplyMismatch
    );

    // 4. KeepBoth on a MAX_BLOCK_NAME_BYTES-length name stays within MAX_BLOCK_NAME_BYTES.
    let long_name = "A".repeat(MAX_BLOCK_NAME_BYTES);
    let mut long_table = BlockTable::new();
    long_table
        .add_definition(BlockDefinition {
            id: 1,
            name: long_name.clone(),
            description: String::new(),
            url: String::new(),
            url_description: String::new(),
            base_point: [0.0, 0.0, 0.0],
            link_mode: BlockLinkMode::Embedded,
            link_path: None,
            members: vec![geom_member(1, 100, MemberGeometryKind::Solid)],
        })
        .expect("add max-length definition");
    let long_input = make_input_with_table(1, REVISION, CPlaneFrameV1::WORLD_TOP, long_table);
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
                    members: vec![geom_member(2, 200, MemberGeometryKind::Solid)],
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
            assert!(definition_name.len() <= MAX_BLOCK_NAME_BYTES);
            assert!(definition_name.ends_with("_1"));
        }
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn replace_conflict_updates_definition_and_objects_mode_composes_nested_transforms() {
    let mut table = default_block_table();
    let nested_xform = AffineTransform4x4::translation(4.0, 0.0, 0.0)
        .expect("translation")
        .compose(&AffineTransform4x4::scale(2.0, 2.0, 2.0).expect("scale"))
        .expect("compose");
    table
        .add_definition(BlockDefinition {
            id: 10,
            name: "Assembly".into(),
            description: String::new(),
            url: String::new(),
            url_description: String::new(),
            base_point: [0.0, 0.0, 0.0],
            link_mode: BlockLinkMode::Embedded,
            link_path: None,
            members: vec![
                geom_member(1001, 7001, MemberGeometryKind::Curve),
                BlockMember {
                    id: 1002,
                    layer_id: LAYER_ASSEMBLIES,
                    kind: BlockMemberKind::NestedInstance {
                        instance_id: 8001,
                        definition_id: 3, // Washer_Flat
                        transform: nested_xform,
                    },
                },
            ],
        })
        .expect("add nested Assembly");

    // Case A: As=Objects expands nested members with exact composed AffineTransform4x4.
    let mut driver = Driver::with_table(CPlaneFrameV1::WORLD_TOP, table.clone());
    driver.feed(ParsedInputV1::Text("As=Objects".into()));
    driver.feed(ParsedInputV1::DefinitionName("Assembly".into()));
    driver.feed(ParsedInputV1::Point([10.0, 5.0, 0.0]));
    driver.feed(ParsedInputV1::Scalar(3.0));
    let ready = driver.feed(ParsedInputV1::AngleDegrees(90.0));
    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    let mut table_for_objects = table.clone();
    let outcome = plan
        .apply_to_block_table(&mut table_for_objects)
        .expect("apply Objects");
    assert_eq!(table_for_objects.instance_count(), 0);
    match outcome {
        PlacementOutcomeV1::Objects {
            members,
            preserve_exact_analytic_members,
            ..
        } => {
            assert!(preserve_exact_analytic_members);
            assert_eq!(members.len(), 2);
            // Outer member 7001: T(10,5,0) * Rz(90) * S(3) on (1,0,0) -> (10, 8, 0).
            let p0 = members[0]
                .transform
                .transform_point([1.0, 0.0, 0.0])
                .expect("outer point");
            assert!((p0[0] - 10.0).abs() < 1e-12);
            assert!((p0[1] - 8.0).abs() < 1e-12);
            assert!(p0[2].abs() < 1e-12);
            // Nested Washer_Flat member 3001: inner S(2) then T(4,0,0), then outer S(3) * Rz(90) * T(10,5,0).
            // Local (1,0,0) -> (6,0,0) -> S(3): (18,0,0) -> Rz(90): (0,18,0) -> T(10,5,0): (10,23,0).
            let p1 = members[1]
                .transform
                .transform_point([1.0, 0.0, 0.0])
                .expect("nested point");
            assert!((p1[0] - 10.0).abs() < 1e-12);
            assert!((p1[1] - 23.0).abs() < 1e-12);
            assert!(p1[2].abs() < 1e-12);
        }
        other => panic!("expected Objects outcome, got {other:?}"),
    }

    // Case B: External Replace rejects cycle-creating nested member and updates non-cyclic Replace.
    let mut cyc_driver = Driver::with_table(CPlaneFrameV1::WORLD_TOP, table.clone());
    let req = match cyc_driver
        .feed(ParsedInputV1::Option(InsertOptionV1::File(
            "/models/assembly.nwblk".into(),
        )))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    cyc_driver.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::ExternalModelConflict {
            incoming_name: "Assembly".into(),
            existing_name: "Assembly".into(),
            base_point: [0.0, 0.0, 0.0],
            members: vec![BlockMember {
                id: 99,
                layer_id: LAYER_ASSEMBLIES,
                kind: BlockMemberKind::NestedInstance {
                    instance_id: 990,
                    definition_id: 10, // self-cycle!
                    transform: AffineTransform4x4::IDENTITY,
                },
            }],
            exact_members_preserved: true,
            source_sha256: [3u8; 32],
        },
    });
    let err = cyc_driver
        .try_feed(ParsedInputV1::ConflictResolution(
            ConflictResolutionV1::Replace,
        ))
        .expect_err("self-cycle Replace must be rejected");
    assert_eq!(err.code, ErrorCodeV1::CycleDetected);

    // Non-cyclic Replace succeeds and updates members on apply_to_block_table.
    let mut rep_driver = Driver::with_table(CPlaneFrameV1::WORLD_TOP, table.clone());
    let req = match rep_driver
        .feed(ParsedInputV1::Option(InsertOptionV1::File(
            "/models/washer.nwblk".into(),
        )))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let replacement_members = vec![
        geom_member(311, 3101, MemberGeometryKind::Solid),
        geom_member(312, 3102, MemberGeometryKind::Curve),
    ];
    rep_driver.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::ExternalModelConflict {
            incoming_name: "Washer_Flat".into(),
            existing_name: "Washer_Flat".into(),
            base_point: [2.0, 0.0, 0.0],
            members: replacement_members.clone(),
            exact_members_preserved: true,
            source_sha256: [4u8; 32],
        },
    });
    rep_driver.feed(ParsedInputV1::ConflictResolution(
        ConflictResolutionV1::Replace,
    ));
    rep_driver.feed(ParsedInputV1::Point([5.0, 0.0, 0.0]));
    rep_driver.feed(ParsedInputV1::Enter);
    let rep_ready = rep_driver.feed(ParsedInputV1::Enter);
    let rep_plan = match rep_ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    let mut rep_table = table;
    rep_plan
        .apply_to_block_table(&mut rep_table)
        .expect("apply Replace");
    assert_eq!(rep_table.definition_count(), 4);
    assert_eq!(rep_table.instance_count(), 1);
    assert_eq!(
        rep_table.definition(3).expect("Washer_Flat").members,
        replacement_members
    );
}

#[test]
fn keep_existing_preserves_embedded_and_linked_definition_link_mode() {
    let mut table = default_block_table();
    let linked_members = vec![geom_member(401, 4001, MemberGeometryKind::Solid)];
    table
        .add_definition(BlockDefinition {
            id: 20,
            name: "Linked_Gear".into(),
            description: String::new(),
            url: String::new(),
            url_description: String::new(),
            base_point: [0.0, 0.0, 0.0],
            link_mode: BlockLinkMode::EmbeddedAndLinked,
            link_path: Some("/libs/gear.3dm".into()),
            members: linked_members.clone(),
        })
        .expect("add EmbeddedAndLinked definition");

    let mut driver = Driver::with_table(CPlaneFrameV1::WORLD_TOP, table.clone());
    let req = match driver
        .feed(ParsedInputV1::Option(InsertOptionV1::File(
            "/incoming/gear.nwblk".into(),
        )))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    driver.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::ExternalModelConflict {
            incoming_name: "Linked_Gear".into(),
            existing_name: "Linked_Gear".into(),
            base_point: [5.0, 5.0, 0.0],
            members: vec![geom_member(499, 4999, MemberGeometryKind::Curve)],
            exact_members_preserved: true,
            source_sha256: [8u8; 32],
        },
    });
    driver.feed(ParsedInputV1::ConflictResolution(
        ConflictResolutionV1::KeepExisting,
    ));
    driver.feed(ParsedInputV1::Point([1.0, 2.0, 3.0]));
    driver.feed(ParsedInputV1::Enter);
    let ready = driver.feed(ParsedInputV1::Enter);
    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("KeepExisting plan must validate");
    match &plan.family {
        FamilyPlanV1::Insert {
            definition_id,
            link_mode,
            conflict_resolution,
            external_members,
            ..
        } => {
            assert_eq!(*definition_id, 20);
            assert_eq!(*link_mode, BlockLinkMode::EmbeddedAndLinked);
            assert_eq!(
                *conflict_resolution,
                Some(ConflictResolutionV1::KeepExisting)
            );
            assert!(external_members.is_empty());
        }
    }

    let outcome = plan
        .apply_to_block_table(&mut table)
        .expect("apply KeepExisting");
    assert!(matches!(outcome, PlacementOutcomeV1::BlockInstance(_)));
    let kept = table.definition(20).expect("kept definition");
    assert_eq!(kept.link_mode, BlockLinkMode::EmbeddedAndLinked);
    assert_eq!(kept.members, linked_members);
}
