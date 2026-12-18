//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `STLImport` V1 session (#974).

use narwhal_command_core::other_commands::stl_import::v1::*;

const SESSION: u64 = 974;
const DOCUMENT: [u8; 16] = [9; 16];
const REVISION: u64 = 3;

fn correlation_for(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn begin_input(
    request_id: u64,
    revision: u64,
    doc_units: StlUnitV1,
    options: StlImportOptionsV1,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, request_id, revision),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: StlImportOperationV1::StlImport,
            doc_units,
            cplane: CPlaneFrameV1::WORLD_TOP,
            options,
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
    fn new(doc_units: StlUnitV1, options: StlImportOptionsV1) -> Self {
        let (session, step) =
            Session::begin(begin_input(1, REVISION, doc_units, options)).expect("valid begin");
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

    fn import_bytes(&mut self, path: &str, bytes: Vec<u8>) -> StepV1 {
        let step = self.feed(ParsedInputV1::FilePath(path.to_owned()));
        assert!(matches!(
            step.outcome,
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::ImportOptions,
                ..
            }
        ));
        let request = match self.feed(ParsedInputV1::Enter).outcome {
            StepOutcomeV1::AwaitService { request } => request,
            other => panic!("expected AwaitService, got {other:?}"),
        };
        let reply = ServiceReplyV1 {
            schema_version: SCHEMA_VERSION,
            correlation: request.correlation,
            result: FamilyServiceResultV1::StlFileLoaded { bytes },
        };
        self.reply(reply)
    }
}

fn cube_tris(offset: [f64; 3]) -> Vec<[[f64; 3]; 3]> {
    let [ox, oy, oz] = offset;
    let v000 = [ox, oy, oz];
    let v100 = [ox + 1.0, oy, oz];
    let v010 = [ox, oy + 1.0, oz];
    let v110 = [ox + 1.0, oy + 1.0, oz];
    let v001 = [ox, oy, oz + 1.0];
    let v101 = [ox + 1.0, oy, oz + 1.0];
    let v011 = [ox, oy + 1.0, oz + 1.0];
    let v111 = [ox + 1.0, oy + 1.0, oz + 1.0];
    vec![
        [v001, v101, v111],
        [v001, v111, v011],
        [v100, v000, v010],
        [v100, v010, v110],
        [v100, v110, v111],
        [v100, v111, v101],
        [v010, v000, v001],
        [v010, v001, v011],
        [v110, v010, v011],
        [v110, v011, v111],
        [v000, v100, v101],
        [v000, v101, v001],
    ]
}

fn ascii_stl(name: &str, tris: &[[[f64; 3]; 3]]) -> Vec<u8> {
    let mut out = format!("solid {name}\n");
    for [a, b, c] in tris {
        out.push_str("  facet normal 0 0 1\n    outer loop\n");
        for [x, y, z] in [a, b, c] {
            out.push_str(&format!("      vertex {x} {y} {z}\n"));
        }
        out.push_str("    endloop\n  endfacet\n");
    }
    out.push_str(&format!("endsolid {name}\n"));
    out.into_bytes()
}

fn binary_stl(header: &[u8], tris: &[[[f64; 3]; 3]]) -> Vec<u8> {
    let mut out = vec![b' '; 80];
    let n = header.len().min(80);
    out[..n].copy_from_slice(&header[..n]);
    out.extend_from_slice(&(tris.len() as u32).to_le_bytes());
    for tri in tris {
        out.extend_from_slice(&[0u8; 12]);
        for pt in tri {
            for c in pt {
                out.extend_from_slice(&(*c as f32).to_le_bytes());
            }
        }
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    out
}

fn ready_plan(step: StepV1) -> PlanV1 {
    match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    }
}

#[test]
fn ascii_and_binary_cube_emit_12_face_mesh_plans() {
    let cube = cube_tris([0.0, 0.0, 0.0]);
    for (bytes, expected_format) in [
        (ascii_stl("cube", &cube), StlFormatV1::Ascii),
        (binary_stl(b"binary", &cube), StlFormatV1::Binary),
        (binary_stl(b"solid binary", &cube), StlFormatV1::Binary),
    ] {
        let mut driver = Driver::new(
            StlUnitV1::Millimeters,
            StlImportOptionsV1 {
                weld_angle_deg: 180.0,
                split_disjoint: false,
                file_units: None,
            },
        );
        let plan = ready_plan(driver.import_bytes("cube.stl", bytes));
        plan.validate().expect("valid plan");
        assert_eq!(
            plan.history_intent,
            HistoryIntentV1::ExistingSingleRecordOnApply
        );
        assert_eq!(
            driver.session.history_intent(),
            HistoryIntentV1::ExistingSingleRecordOnApply
        );
        let FamilyPlanV1::StlImport {
            format,
            meshes,
            weld_angle_deg,
            ..
        } = plan.family;
        assert_eq!(format, expected_format);
        assert_eq!(weld_angle_deg, 180.0);
        assert_eq!(meshes.len(), 1);
        assert_eq!(meshes[0].geometry_kind, ImportedGeometryKindV1::Mesh);
        assert_eq!(meshes[0].producer, StlMeshProducerV1::PureCoreStlImport);
        assert_eq!(meshes[0].faces.len(), 12);
        assert_eq!(meshes[0].vertices.len(), 8);
    }
}

#[test]
fn split_disjoint_splits_two_cubes_into_two_12_face_meshes() {
    let mut two = cube_tris([0.0, 0.0, 0.0]);
    two.extend(cube_tris([10.0, 0.0, 0.0]));
    let bytes = binary_stl(b"two cubes", &two);

    let mut driver_split = Driver::new(
        StlUnitV1::Millimeters,
        StlImportOptionsV1 {
            weld_angle_deg: 180.0,
            split_disjoint: true,
            file_units: None,
        },
    );
    let plan_split = ready_plan(driver_split.import_bytes("two.stl", bytes.clone()));
    let FamilyPlanV1::StlImport { meshes, .. } = plan_split.family;
    assert_eq!(meshes.len(), 2);
    assert_eq!(meshes[0].faces.len(), 12);
    assert_eq!(meshes[1].faces.len(), 12);
    assert_eq!(meshes[0].geometry_kind, ImportedGeometryKindV1::Mesh);
    assert_eq!(meshes[1].geometry_kind, ImportedGeometryKindV1::Mesh);

    let mut driver_merged = Driver::new(
        StlUnitV1::Millimeters,
        StlImportOptionsV1 {
            weld_angle_deg: 180.0,
            split_disjoint: false,
            file_units: None,
        },
    );
    let plan_merged = ready_plan(driver_merged.import_bytes("two.stl", bytes));
    let FamilyPlanV1::StlImport { meshes, .. } = plan_merged.family;
    assert_eq!(meshes.len(), 1);
    assert_eq!(meshes[0].faces.len(), 24);
}

#[test]
fn weld_angle_and_unit_scaling_options_persist_across_prompts() {
    let cube = cube_tris([0.0, 0.0, 0.0]);
    let bytes = ascii_stl("cube", &cube);

    let mut driver = Driver::new(StlUnitV1::Meters, StlImportOptionsV1::default());
    // Set WeldAngle at SelectFile prompt
    let s1 = driver.feed(ParsedInputV1::Option(StlImportOptionV1::WeldAngle(180.0)));
    assert!(matches!(
        s1.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectFile,
            diagnostic: None,
            ..
        }
    ));
    // Set FileUnits via Text option at SelectFile prompt
    let s2 = driver.feed(ParsedInputV1::Text("FileUnits=Millimeters".to_owned()));
    assert!(matches!(
        s2.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectFile,
            diagnostic: None,
            ..
        }
    ));
    // Pick file path
    let s3 = driver.feed(ParsedInputV1::FilePath("cube.stl".to_owned()));
    assert!(matches!(
        s3.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ImportOptions,
            diagnostic: None,
            ..
        }
    ));
    // Set SplitDisjoint at ImportOptions prompt
    let s4 = driver.feed(ParsedInputV1::Text("SplitDisjoint=yes".to_owned()));
    assert!(matches!(
        s4.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ImportOptions,
            diagnostic: None,
            ..
        }
    ));
    // Verify options persisted in session
    let opts = driver.session.options();
    assert_eq!(opts.weld_angle_deg, 180.0);
    assert!(opts.split_disjoint);
    assert_eq!(opts.file_units, Some(StlUnitV1::Millimeters));

    let req = match driver.feed(ParsedInputV1::Enter).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let plan = ready_plan(driver.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::StlFileLoaded { bytes },
    }));
    plan.validate().expect("valid plan");
    let FamilyPlanV1::StlImport {
        file_units,
        doc_units,
        weld_angle_deg,
        split_disjoint,
        meshes,
        ..
    } = plan.family;
    assert_eq!(file_units, StlUnitV1::Millimeters);
    assert_eq!(doc_units, StlUnitV1::Meters);
    assert_eq!(weld_angle_deg, 180.0);
    assert!(split_disjoint);
    assert_eq!(meshes[0].vertices.len(), 8);
    for v in &meshes[0].vertices {
        for &c in v {
            assert!(c == 0.0 || (c - 0.001).abs() < 1e-15);
        }
    }
}

#[test]
fn cancel_at_any_prompt_leaves_document_unchanged_and_preserves_options() {
    // 1. Cancel at SelectFile after changing an option
    let mut d1 = Driver::new(StlUnitV1::Millimeters, StlImportOptionsV1::default());
    d1.feed(ParsedInputV1::Option(StlImportOptionV1::WeldAngle(180.0)));
    let cancel1 = d1.feed(ParsedInputV1::Cancel);
    assert_eq!(cancel1.outcome, StepOutcomeV1::Cancelled);
    assert!(d1.session.is_closed());
    assert_eq!(d1.session.history_intent(), HistoryIntentV1::NoNewRecord);
    assert_eq!(d1.session.options().weld_angle_deg, 180.0);

    // 2. Enter at SelectFile cancels
    let mut d_enter = Driver::new(StlUnitV1::Millimeters, StlImportOptionsV1::default());
    let cancel_enter = d_enter.feed(ParsedInputV1::Enter);
    assert_eq!(cancel_enter.outcome, StepOutcomeV1::Cancelled);
    assert_eq!(
        d_enter.session.history_intent(),
        HistoryIntentV1::NoNewRecord
    );

    // 3. Cancel at ImportOptions after changing options
    let mut d2 = Driver::new(StlUnitV1::Millimeters, StlImportOptionsV1::default());
    d2.feed(ParsedInputV1::FilePath("cube.stl".to_owned()));
    d2.feed(ParsedInputV1::Option(StlImportOptionV1::SplitDisjoint(
        true,
    )));
    d2.feed(ParsedInputV1::Option(StlImportOptionV1::FileUnits(Some(
        StlUnitV1::Inches,
    ))));
    let cancel2 = d2.feed(ParsedInputV1::Cancel);
    assert_eq!(cancel2.outcome, StepOutcomeV1::Cancelled);
    assert!(d2.session.is_closed());
    assert_eq!(d2.session.history_intent(), HistoryIntentV1::NoNewRecord);
    assert!(d2.session.options().split_disjoint);
    assert_eq!(d2.session.options().file_units, Some(StlUnitV1::Inches));

    // 4. Cancel while AwaitService is pending
    let mut d3 = Driver::new(StlUnitV1::Millimeters, StlImportOptionsV1::default());
    d3.feed(ParsedInputV1::FilePath("cube.stl".to_owned()));
    assert!(matches!(
        d3.feed(ParsedInputV1::Enter).outcome,
        StepOutcomeV1::AwaitService { .. }
    ));
    let cancel3 = d3.feed(ParsedInputV1::Cancel);
    assert_eq!(cancel3.outcome, StepOutcomeV1::Cancelled);
    assert!(d3.session.pending_service().is_none());
    assert_eq!(d3.session.history_intent(), HistoryIntentV1::NoNewRecord);
}

#[test]
fn malformed_and_empty_stl_leave_document_unchanged() {
    let mut d_bad = Driver::new(StlUnitV1::Millimeters, StlImportOptionsV1::default());
    let step_bad = d_bad.import_bytes("bad.stl", b"not an stl file".to_vec());
    match step_bad.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.code, ErrorCodeV1::MalformedStl);
        }
        other => panic!("expected Refused, got {other:?}"),
    }
    assert!(d_bad.session.is_closed());
    assert_eq!(d_bad.session.history_intent(), HistoryIntentV1::NoNewRecord);

    let mut d_empty = Driver::new(StlUnitV1::Millimeters, StlImportOptionsV1::default());
    let step_empty = d_empty.import_bytes("empty.stl", b"solid e\nendsolid e\n".to_vec());
    assert_eq!(
        step_empty.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::EmptyStl
        }
    );
    assert!(d_empty.session.is_closed());
    assert_eq!(
        d_empty.session.history_intent(),
        HistoryIntentV1::NoNewRecord
    );
}

#[test]
fn invalid_weld_angle_reprompts_or_rejects_without_mutating_options() {
    let mut d = Driver::new(StlUnitV1::Millimeters, StlImportOptionsV1::default());
    let out_of_range = d.feed(ParsedInputV1::Option(StlImportOptionV1::WeldAngle(200.0)));
    match out_of_range.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::SelectFile);
            assert_eq!(err.code, ErrorCodeV1::InvalidWeldAngle);
            assert!(err.retryable);
        }
        other => panic!("expected retryable AwaitInput, got {other:?}"),
    }
    assert_eq!(d.session.options().weld_angle_deg, 45.0);

    let non_finite = d
        .try_feed(ParsedInputV1::Option(StlImportOptionV1::WeldAngle(
            f64::NAN,
        )))
        .expect_err("non-finite rejected");
    assert_eq!(non_finite.code, ErrorCodeV1::NonFinite);
    // Watermark did not advance on Err.
    assert_eq!(d.session.correlation().request_id, 2);
}

#[test]
fn session_rejects_stale_duplicate_and_out_of_order_requests() {
    let mut d = Driver::new(StlUnitV1::Millimeters, StlImportOptionsV1::default());
    let dup = d.session.feed(event(
        correlation_for(SESSION, 1, REVISION),
        ParsedInputV1::Cancel,
    ));
    assert_eq!(
        dup.expect_err("duplicate").code,
        ErrorCodeV1::DuplicateRequest
    );

    let ooo = d.session.feed(event(
        correlation_for(SESSION, 3, REVISION),
        ParsedInputV1::Cancel,
    ));
    assert_eq!(
        ooo.expect_err("out of order").code,
        ErrorCodeV1::OutOfOrderRequest
    );

    let stale = d.session.feed(event(
        correlation_for(SESSION, 2, REVISION - 1),
        ParsedInputV1::Cancel,
    ));
    assert_eq!(stale.expect_err("stale").code, ErrorCodeV1::StaleRevision);

    let bad_ver = d.session.feed(EventV1 {
        schema_version: 99,
        correlation: d.correlation(),
        value: EventValueV1::Parsed(ParsedInputV1::Cancel),
    });
    assert_eq!(
        bad_ver.expect_err("unsupported version").code,
        ErrorCodeV1::UnsupportedVersion
    );
}

#[test]
fn preserves_file_path_validates_errors_and_guards_revision_and_plan_limits() {
    // 1. Exact non-blank FilePath with leading space is preserved in ReadStlFile and PlanV1.
    let mut d = Driver::new(StlUnitV1::Millimeters, StlImportOptionsV1::default());
    d.feed(ParsedInputV1::FilePath(" cube.stl".to_owned()));
    let req = match d.feed(ParsedInputV1::Enter).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(
        req.request,
        FamilyServiceRequestV1::ReadStlFile {
            path: " cube.stl".to_owned()
        }
    );

    // 2. Revision advance rejects reply/non-cancel events without advancing watermark,
    // while Cancel at a higher revision remains valid.
    let rev_adv = req.correlation;
    let reply_err = d
        .session
        .feed(reply_event(
            correlation_for(SESSION, d.next_request, REVISION + 1),
            ServiceReplyV1 {
                schema_version: SCHEMA_VERSION,
                correlation: rev_adv,
                result: FamilyServiceResultV1::StlFileLoaded {
                    bytes: ascii_stl("c", &cube_tris([0.0; 3])),
                },
            },
        ))
        .expect_err("revision advance before reply must be rejected");
    assert_eq!(reply_err.code, ErrorCodeV1::StaleRevision);
    reply_err.validate().expect("error passes validate");

    let cancel_after_adv = d
        .session
        .feed(event(
            correlation_for(SESSION, d.next_request, REVISION + 1),
            ParsedInputV1::Cancel,
        ))
        .expect("cancel remains valid across revision advance");
    assert_eq!(cancel_after_adv.outcome, StepOutcomeV1::Cancelled);
    assert_eq!(d.session.history_intent(), HistoryIntentV1::NoNewRecord);

    // 3. Zero request_id error passes ErrorV1::validate (correlation stripped to None).
    let mut d2 = Driver::new(StlUnitV1::Millimeters, StlImportOptionsV1::default());
    let nil_err = d2
        .session
        .feed(event(
            correlation_for(SESSION, 0, REVISION),
            ParsedInputV1::Cancel,
        ))
        .expect_err("nil request id");
    assert_eq!(nil_err.code, ErrorCodeV1::InvalidIdentity);
    assert!(nil_err.correlation.is_none());
    nil_err.validate().expect("nil correlation error validates");

    // 4. PlanV1::validate enforces aggregate MAX_RECORDS (operands + meshes) and MAX_PAYLOAD_BYTES.
    let small_mesh = ImportedMeshObjectV1 {
        geometry_kind: ImportedGeometryKindV1::Mesh,
        vertices: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        faces: vec![[0, 1, 2]],
        producer: StlMeshProducerV1::PureCoreStlImport,
    };
    let over_records = PlanV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, 2, REVISION),
        expected_operands: vec![OperandRefV1 {
            object_id: [1; 16],
            revision: 1,
            component: None,
        }],
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::StlImport {
            file_path: "a.stl".to_owned(),
            format: StlFormatV1::Ascii,
            file_units: StlUnitV1::Millimeters,
            doc_units: StlUnitV1::Millimeters,
            weld_angle_deg: 45.0,
            split_disjoint: false,
            meshes: vec![small_mesh; MAX_OUTPUT_INSTANCES],
        },
    };
    assert_eq!(
        over_records
            .validate()
            .expect_err("exceeds MAX_RECORDS")
            .code,
        ErrorCodeV1::LimitExceeded
    );

    let over_payload = PlanV1 {
        schema_version: SCHEMA_VERSION,
        correlation: correlation_for(SESSION, 2, REVISION),
        expected_operands: Vec::new(),
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::StlImport {
            file_path: "big.stl".to_owned(),
            format: StlFormatV1::Binary,
            file_units: StlUnitV1::Millimeters,
            doc_units: StlUnitV1::Millimeters,
            weld_angle_deg: 0.0,
            split_disjoint: false,
            meshes: vec![ImportedMeshObjectV1 {
                geometry_kind: ImportedGeometryKindV1::Mesh,
                vertices: vec![[0.0, 0.0, 0.0]; 1_400_000],
                faces: vec![[0, 1, 2]],
                producer: StlMeshProducerV1::PureCoreStlImport,
            }],
        },
    };
    assert_eq!(
        over_payload
            .validate()
            .expect_err("exceeds MAX_PAYLOAD_BYTES")
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // 5. NamedRefusal correlated to another session/document is rejected without clearing pending read.
    let mut d3 = Driver::new(StlUnitV1::Millimeters, StlImportOptionsV1::default());
    d3.feed(ParsedInputV1::FilePath("cube.stl".to_owned()));
    let req3 = match d3.feed(ParsedInputV1::Enter).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let wrong_refusal = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req3.correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: SCHEMA_VERSION,
                code: ErrorCodeV1::MalformedStl,
                correlation: Some(CorrelationV1 {
                    session_id: SESSION + 1,
                    request_id: 2,
                    document_id: [1; 16],
                    document_revision: REVISION,
                }),
                field: FamilyFieldV1::StlBytes,
                diagnostic: "wrong session".to_owned(),
                retryable: false,
            },
        }),
    };
    assert_eq!(
        d3.try_reply(wrong_refusal)
            .expect_err("mismatched refusal correlation")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert!(d3.session.pending_service().is_some());
    // Subsequent valid reply still succeeds.
    let ok_step = d3.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req3.correlation,
        result: FamilyServiceResultV1::StlFileLoaded {
            bytes: ascii_stl("ok", &cube_tris([0.0; 3])),
        },
    });
    assert!(matches!(ok_step.outcome, StepOutcomeV1::Ready { .. }));
}
