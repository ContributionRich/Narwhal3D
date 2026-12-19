//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `ExportWithOrigin` V1 command session (#968).
//!
//! Exercises full session flow, Enter-default base point, rotated CPlane alignment,
//! option persistence across cancelled/completed sessions, read-only document
//! preservation (`HistoryIntentV1::NoNewRecord`), STEP coordinate re-import
//! verification from transformed exact master geometry, and structured error
//! handling on degenerate/invalid inputs.

use narwhal_command_core::other_commands::export_with_origin::v1::*;
use narwhal_pure_core::export_with_origin::{
    export_with_origin, parse_step_verification, AnalyticBox, AnalyticFrame, BuildRecipe,
    ExactMaster, ExportObject, StepSchema, StepSurfaceKind,
};

const SESSION: u64 = 968;
const DOCUMENT: [u8; 16] = [0x42; 16];
const REVISION: u64 = 12;

fn corr(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn operand(id_byte: u8) -> OperandRefV1 {
    OperandRefV1 {
        object_id: [id_byte; 16],
        revision: REVISION,
        component: None,
    }
}

fn base_input(operands: Vec<OperandRefV1>, cplane: CPlaneFrameV1) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, 1, REVISION),
        operands,
        frame: None,
        family: FamilyInputV1 {
            operation: ExportWithOriginOperationV1::ExportWithOrigin,
            cplane,
            options: ExportWithOriginOptionsV1::default(),
        },
    }
}

fn ev(correlation: CorrelationV1, parsed: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation,
        value: EventValueV1::Parsed(parsed),
    }
}

fn reply_ev(correlation: CorrelationV1, reply: ServiceReplyV1) -> EventV1 {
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
    fn begin(input: InputV1) -> Self {
        let rev = input.correlation.document_revision;
        let (session, step) = Session::begin(input).expect("valid begin");
        assert_eq!(step.schema_version, SCHEMA_VERSION);
        assert_eq!(step.correlation.request_id, 1);
        Self {
            session,
            next_request: 2,
            revision: rev,
        }
    }

    fn begin_with_store(input: InputV1, store: &PersistentOptionsStoreV1) -> Self {
        let rev = input.correlation.document_revision;
        let (session, _) = Session::begin_with_store(input, store).expect("valid begin_with_store");
        Self {
            session,
            next_request: 2,
            revision: rev,
        }
    }

    fn next_corr(&self) -> CorrelationV1 {
        corr(SESSION, self.next_request, self.revision)
    }

    fn try_feed(&mut self, parsed: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(ev(self.next_corr(), parsed));
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        self.try_feed(parsed).expect("accepted event")
    }

    fn try_reply(&mut self, reply: ServiceReplyV1) -> Result<StepV1, ErrorV1> {
        let res = self.session.feed(reply_ev(self.next_corr(), reply));
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }

    fn reply(&mut self, reply: ServiceReplyV1) -> StepV1 {
        self.try_reply(reply).expect("accepted reply")
    }
}

fn vec3_close(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
    (a[0] - b[0]).abs() <= tol && (a[1] - b[1]).abs() <= tol && (a[2] - b[2]).abs() <= tol
}

#[test]
fn end_to_end_export_box_at_100_50_0_to_step_origin_without_mutating_document() {
    // Live document holds a box with corner at (100, 50, 0).
    let live_box =
        AnalyticBox::new_axis_aligned([100.0, 50.0, 0.0], 10.0, 20.0, 30.0).expect("valid box");
    let live_doc = vec![
        ExportObject::box_object([1u8; 16], "MountBlock", "Default", live_box).expect("box obj"),
    ];
    let live_doc_before = live_doc.clone();

    let mut driver = Driver::begin(base_input(vec![operand(1)], CPlaneFrameV1::WORLD_TOP));
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::BasePoint));

    let step = driver.feed(ParsedInputV1::BasePoint([100.0, 50.0, 0.0]));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::FilePath,
            diagnostic: None,
            ..
        }
    ));

    let req = match driver
        .feed(ParsedInputV1::FilePath("mount_origin.step".to_owned()))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };

    let FamilyServiceRequestV1::ExportSnapshot {
        operands,
        base_point,
        cplane,
        origin_matrix,
        file_path,
        options,
    } = &req.request;
    assert_eq!(operands.len(), 1);
    assert_eq!(*base_point, [100.0, 50.0, 0.0]);
    assert_eq!(file_path, "mount_origin.step");
    assert_eq!(
        origin_matrix,
        &[
            1.0, 0.0, 0.0, -100.0, //
            0.0, 1.0, 0.0, -50.0, //
            0.0, 0.0, 1.0, 0.0, //
            0.0, 0.0, 0.0, 1.0,
        ]
    );

    // Execute pure-core read-only export snapshot from live_doc.
    let export_out = export_with_origin(
        &live_doc,
        *base_point,
        cplane.to_pure_cplane(),
        file_path,
        &options.to_pure(),
    )
    .expect("pure export succeeds");

    // Verify live_doc was never mutated.
    assert_eq!(live_doc, live_doc_before);

    // Re-parse STEP bytes and verify exact face & vertex coordinates from transformed master.
    let verified = parse_step_verification(&export_out.bytes).expect("valid STEP");
    assert_eq!(verified.schema, StepSchema::Ap214);
    assert_eq!(verified.solid_count, 1);
    assert_eq!(verified.faces.len(), 6);
    assert!(verified
        .faces
        .iter()
        .all(|f| f.surface_kind == StepSurfaceKind::Plane));
    assert!(verified
        .vertices
        .iter()
        .any(|v| vec3_close(*v, [0.0, 0.0, 0.0], 1e-9)));
    assert!(verified
        .vertices
        .iter()
        .any(|v| vec3_close(*v, [10.0, 20.0, 30.0], 1e-9)));

    // Verify master & recipe of exported object are both at (0, 0, 0).
    match &export_out.transformed_objects[0].master {
        ExactMaster::Box(b) => assert!(vec3_close(b.frame.origin, [0.0, 0.0, 0.0], 1e-12)),
        other => panic!("expected Box master, got {other:?}"),
    }
    match &export_out.transformed_objects[0].recipe {
        BuildRecipe::Box { frame, .. } => {
            assert!(vec3_close(frame.origin, [0.0, 0.0, 0.0], 1e-12))
        }
        other => panic!("expected Box recipe, got {other:?}"),
    }

    let step = driver.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::ExportCompleted {
            bytes_written: export_out.bytes.len(),
            object_count: export_out.object_count,
            analytic_solid_count: export_out.analytic_solid_count,
            verified_from_master: true,
        },
    });
    match step.outcome {
        StepOutcomeV1::Ready { plan } => {
            plan.validate().expect("valid plan");
            assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
            assert!(plan.consume_ids.is_empty());
            match plan.family {
                FamilyPlanV1::ExportWithOrigin {
                    read_only_snapshot,
                    history_mutated,
                    object_count,
                    analytic_solid_count,
                    ..
                } => {
                    assert!(read_only_snapshot);
                    assert!(!history_mutated);
                    assert_eq!(object_count, 1);
                    assert_eq!(analytic_solid_count, 1);
                }
            }
        }
        other => panic!("expected Ready, got {other:?}"),
    }
    assert!(driver.session.is_closed());
}

#[test]
fn rotated_cplane_90_deg_about_z_produces_axis_aligned_export_plan_and_step() {
    let cplane = CPlaneFrameV1 {
        origin: [10.0, 20.0, 0.0],
        x_axis: [0.0, 1.0, 0.0],
        y_axis: [-1.0, 0.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };
    let box_frame =
        AnalyticFrame::from_xy([10.0, 20.0, 0.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]).expect("f");
    let live_doc = vec![ExportObject::box_object(
        [2u8; 16],
        "CPlaneBox",
        "Default",
        AnalyticBox::new_in_frame(box_frame, 15.0, 5.0, 3.0).expect("box"),
    )
    .expect("obj")];

    let mut driver = Driver::begin(base_input(vec![operand(2)], cplane));
    driver.feed(ParsedInputV1::Point([10.0, 20.0, 0.0]));
    let req = match driver
        .feed(ParsedInputV1::FilePath("rotated.step".to_owned()))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let FamilyServiceRequestV1::ExportSnapshot {
        base_point,
        cplane: req_cp,
        file_path,
        options,
        ..
    } = &req.request;

    let out = export_with_origin(
        &live_doc,
        *base_point,
        req_cp.to_pure_cplane(),
        file_path,
        &options.to_pure(),
    )
    .expect("export");
    let verified = parse_step_verification(&out.bytes).expect("step");
    assert!(verified
        .vertices
        .iter()
        .any(|v| vec3_close(*v, [0.0, 0.0, 0.0], 1e-9)));
    assert!(verified
        .vertices
        .iter()
        .any(|v| vec3_close(*v, [15.0, 5.0, 3.0], 1e-9)));
}

#[test]
fn enter_on_base_point_defaults_to_world_origin() {
    let mut driver = Driver::begin(base_input(vec![operand(3)], CPlaneFrameV1::WORLD_TOP));
    assert_eq!(driver.session.prompt(), Some(FamilyPromptV1::BasePoint));

    let step = driver.feed(ParsedInputV1::Enter);
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::FilePath,
            diagnostic: None,
            ..
        }
    ));
    assert_eq!(driver.session.base_point(), Some([0.0, 0.0, 0.0]));

    let req = match driver
        .feed(ParsedInputV1::Text("world_origin.stl".to_owned()))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    match req.request {
        FamilyServiceRequestV1::ExportSnapshot {
            base_point,
            options,
            ..
        } => {
            assert_eq!(base_point, [0.0, 0.0, 0.0]);
            assert_eq!(options.format, ExportFormatV1::Stl);
        }
    }
}

#[test]
fn cancel_at_every_prompt_leaves_document_unchanged_and_persists_options() {
    let mut store = PersistentOptionsStoreV1::default();

    // 1. Begin without preselection -> SelectObjects prompt -> set options -> Cancel.
    let mut d1 = Driver::begin_with_store(base_input(Vec::new(), CPlaneFrameV1::WORLD_TOP), &store);
    assert_eq!(d1.session.prompt(), Some(FamilyPromptV1::SelectObjects));
    d1.feed(ParsedInputV1::Option(ExportOptionUpdateV1::StepSchema(
        StepSchemaV1::Ap203,
    )));
    d1.feed(ParsedInputV1::Text("MeshTolerance=0.0025".to_owned()));
    d1.feed(ParsedInputV1::Option(ExportOptionUpdateV1::SaveSmall(true)));
    let cancel1 = d1.feed(ParsedInputV1::Cancel);
    assert_eq!(cancel1.outcome, StepOutcomeV1::Cancelled);
    assert!(d1.session.is_closed());
    store.record_from(&d1.session);

    // 2. Next session inherits persisted options; advance to BasePoint -> edit -> Cancel.
    let mut d2 = Driver::begin_with_store(base_input(Vec::new(), CPlaneFrameV1::WORLD_TOP), &store);
    assert_eq!(d2.session.options().step_schema, StepSchemaV1::Ap203);
    assert_eq!(d2.session.options().mesh_tolerance, 0.0025);
    assert!(d2.session.options().save_small);

    d2.feed(ParsedInputV1::Select(vec![operand(10)]));
    assert_eq!(d2.session.prompt(), Some(FamilyPromptV1::BasePoint));
    d2.feed(ParsedInputV1::Option(ExportOptionUpdateV1::Unit(
        ModelUnitV1::Inches,
    )));
    let cancel2 = d2.feed(ParsedInputV1::Cancel);
    assert_eq!(cancel2.outcome, StepOutcomeV1::Cancelled);
    store.record_from(&d2.session);

    // 3. Next session inherits Inches too; advance to FilePath -> Cancel.
    let mut d3 = Driver::begin_with_store(
        base_input(vec![operand(10)], CPlaneFrameV1::WORLD_TOP),
        &store,
    );
    assert_eq!(d3.session.options().unit, ModelUnitV1::Inches);
    d3.feed(ParsedInputV1::Enter);
    assert_eq!(d3.session.prompt(), Some(FamilyPromptV1::FilePath));
    d3.feed(ParsedInputV1::Option(ExportOptionUpdateV1::BinaryStl(
        false,
    )));
    let cancel3 = d3.feed(ParsedInputV1::Cancel);
    assert_eq!(cancel3.outcome, StepOutcomeV1::Cancelled);
    store.record_from(&d3.session);

    // 4. Next session inherits BinaryStl=false; advance to Service -> Cancel.
    let mut d4 = Driver::begin_with_store(
        base_input(vec![operand(10)], CPlaneFrameV1::WORLD_TOP),
        &store,
    );
    assert!(!d4.session.options().binary_stl);
    d4.feed(ParsedInputV1::Enter);
    let _req = d4.feed(ParsedInputV1::FilePath("part.step".to_owned()));
    let cancel4 = d4.feed(ParsedInputV1::Cancel);
    assert_eq!(cancel4.outcome, StepOutcomeV1::Cancelled);
}

#[test]
fn invalid_and_degenerate_inputs_return_structured_errors_without_panicking() {
    // Degenerate CPlane at begin
    let bad_zero_cp = CPlaneFrameV1 {
        origin: [0.0; 3],
        x_axis: [0.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };
    let err = Session::begin(base_input(vec![operand(1)], bad_zero_cp)).unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::DegenerateCPlane);

    // Non-orthogonal CPlane at begin
    let bad_ortho_cp = CPlaneFrameV1 {
        origin: [0.0; 3],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.5, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };
    let err = Session::begin(base_input(vec![operand(1)], bad_ortho_cp)).unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::NonOrthogonalCPlane);

    // Left-handed CPlane at begin
    let bad_lh_cp = CPlaneFrameV1 {
        origin: [0.0; 3],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, -1.0],
    };
    let err = Session::begin(base_input(vec![operand(1)], bad_lh_cp)).unwrap_err();
    assert_eq!(err.code, ErrorCodeV1::LeftHandedCPlane);

    // Empty selection at SelectObjects -> structured EmptySelection refusal
    let mut d_empty = Driver::begin(base_input(Vec::new(), CPlaneFrameV1::WORLD_TOP));
    let empty_step = d_empty.feed(ParsedInputV1::Select(Vec::new()));
    match empty_step.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert_eq!(error.code, ErrorCodeV1::EmptySelection);
            assert!(terminal);
        }
        other => panic!("expected terminal Refused(EmptySelection), got {other:?}"),
    }

    // Non-finite base point rejected without advancing watermark
    let mut d = Driver::begin(base_input(vec![operand(1)], CPlaneFrameV1::WORLD_TOP));
    let nan_err = d
        .try_feed(ParsedInputV1::BasePoint([f64::NAN, 0.0, 0.0]))
        .unwrap_err();
    assert_eq!(nan_err.code, ErrorCodeV1::NonFinite);
    assert_eq!(d.session.correlation().request_id, 1);

    // Negative mesh tolerance returns retryable InvalidOptionValue
    let neg_tol = d.feed(ParsedInputV1::Option(ExportOptionUpdateV1::MeshTolerance(
        -0.5,
    )));
    match neg_tol.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(diag),
            ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::BasePoint);
            assert_eq!(diag.code, ErrorCodeV1::InvalidOptionValue);
            assert!(diag.retryable);
        }
        other => panic!("expected retryable InvalidOptionValue, got {other:?}"),
    }

    // Enter advances to FilePath; invalid path and unsupported extension re-prompt cleanly
    d.feed(ParsedInputV1::Enter);
    for bad_path in ["", "   ", "folder/", ".step", "bad\0file.step"] {
        let step = d.feed(ParsedInputV1::FilePath(bad_path.to_owned()));
        match step.outcome {
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::FilePath,
                diagnostic: Some(diag),
                ..
            } => {
                assert_eq!(diag.code, ErrorCodeV1::InvalidFilePath);
                assert!(diag.retryable);
            }
            other => panic!("expected retryable InvalidFilePath for {bad_path:?}, got {other:?}"),
        }
    }

    let bad_ext = d.feed(ParsedInputV1::FilePath("model.dwg".to_owned()));
    match bad_ext.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::FilePath,
            diagnostic: Some(diag),
            ..
        } => {
            assert_eq!(diag.code, ErrorCodeV1::UnsupportedFormat);
            assert!(diag.retryable);
        }
        other => panic!("expected retryable UnsupportedFormat, got {other:?}"),
    }

    // Valid path moves to Service; bogus service reply fails closed without closing session
    let req = match d
        .feed(ParsedInputV1::FilePath("valid.3dm".to_owned()))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let bad_reply_err = d
        .try_reply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION,
            correlation: ServiceCorrelationV1 {
                service_request_id: req.correlation.service_request_id + 99,
                ..req.correlation
            },
            result: FamilyServiceResultV1::ExportCompleted {
                bytes_written: 128,
                object_count: 1,
                analytic_solid_count: 1,
                verified_from_master: true,
            },
        })
        .unwrap_err();
    assert_eq!(bad_reply_err.code, ErrorCodeV1::ReplyMismatch);
    assert!(!d.session.is_closed());

    // Unverified-master reply is rejected
    let unverified_err = d
        .try_reply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION,
            correlation: req.correlation,
            result: FamilyServiceResultV1::ExportCompleted {
                bytes_written: 128,
                object_count: 1,
                analytic_solid_count: 1,
                verified_from_master: false,
            },
        })
        .unwrap_err();
    assert_eq!(unverified_err.code, ErrorCodeV1::ReplyMismatch);
}
