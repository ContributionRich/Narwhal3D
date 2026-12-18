//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline OBJExport V1 session (#971).

use narwhal_command_core::other_commands::obj_export::v1::*;

const SESSION: u64 = 971;
const DOCUMENT: [u8; 16] = [9; 16];
const REVISION: u64 = 3;

fn corr(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOCUMENT,
        document_revision: revision,
    }
}

fn operand(tag: u8) -> OperandRefV1 {
    OperandRefV1 {
        object_id: [tag; 16],
        revision: REVISION,
        component: None,
    }
}

fn begin_input(operands: Vec<OperandRefV1>, options: ObjExportOptions) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, 1, REVISION),
        operands,
        frame: Some(CPlaneFrameV1::WORLD_TOP),
        family: FamilyInputV1 {
            operation: ObjExportOperationV1::ObjExport,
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
}

impl Driver {
    fn new(operands: Vec<OperandRefV1>, options: ObjExportOptions) -> (Self, StepV1) {
        let (session, step) =
            Session::begin(begin_input(operands, options)).expect("valid begin snapshot");
        (
            Self {
                session,
                next_request: 2,
            },
            step,
        )
    }

    fn try_feed(&mut self, parsed: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let c = corr(SESSION, self.next_request, REVISION);
        let res = self.session.feed(event(c, parsed));
        if res.is_ok() {
            self.next_request += 1;
        }
        res
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        self.try_feed(parsed).expect("accepted event")
    }

    fn reply(&mut self, reply: ServiceReplyV1) -> StepV1 {
        let c = corr(SESSION, self.next_request, REVISION);
        let res = self
            .session
            .feed(reply_event(c, reply))
            .expect("accepted reply");
        self.next_request += 1;
        res
    }
}

fn sample_cube_object() -> ExportObject {
    ExportObject {
        name: Some("Cube".into()),
        layer: Some("Solids".into()),
        color: Some(ObjColor::from_rgb_u8(200, 100, 50)),
        geometry: ExportGeometry::Mesh(MeshData {
            vertices: vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                [1.0, 0.0, 1.0],
                [1.0, 1.0, 1.0],
                [0.0, 1.0, 1.0],
            ],
            faces: vec![
                vec![0, 3, 2, 1],
                vec![4, 5, 6, 7],
                vec![0, 1, 5, 4],
                vec![1, 2, 6, 5],
                vec![2, 3, 7, 6],
                vec![3, 0, 4, 7],
            ],
        }),
    }
}

#[test]
fn select_configure_options_persist_and_emit_obj_plus_mtl_with_no_undo_record() {
    let (mut drv, initial) = Driver::new(Vec::new(), ObjExportOptions::default());
    assert!(matches!(
        initial.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObjects,
            ..
        }
    ));

    // Set an option at the selection prompt and confirm it persists.
    let step = drv.feed(ParsedInputV1::Option(ObjExportOptionV1::MapZToY(true)));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectObjects,
            diagnostic: None,
            ..
        }
    ));
    assert!(drv.session.options().map_z_to_y);

    // Select operand -> transitions to ConfigureOptions with MapZToY still persisted.
    let step = drv.feed(ParsedInputV1::Select(vec![operand(1)]));
    assert!(matches!(
        step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ConfigureOptions,
            diagnostic: None,
            ..
        }
    ));
    assert!(drv.session.options().map_z_to_y);

    // Configure additional options via typed and text inputs.
    drv.feed(ParsedInputV1::Option(ObjExportOptionV1::SignificantDigits(
        6,
    )));
    drv.feed(ParsedInputV1::Text("Naming=Both".into()));
    drv.feed(ParsedInputV1::Text("LineEndings=CrLf".into()));
    drv.feed(ParsedInputV1::Option(ObjExportOptionV1::MtlFilename(Some(
        "cube.mtl".into(),
    ))));

    assert_eq!(drv.session.options().significant_digits, 6);
    assert_eq!(drv.session.options().naming_mode, NamingMode::Both);
    assert_eq!(drv.session.options().line_endings, LineEndings::CrLf);
    assert!(drv.session.options().map_z_to_y);

    // Confirm export -> AwaitService.
    let request = match drv.feed(ParsedInputV1::Enter).outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(
        request.correlation.kind,
        FamilyServiceKindV1::ResolveExportGeometry
    );
    match &request.request {
        FamilyServiceRequestV1::ResolveExportGeometry { operands, options } => {
            assert_eq!(operands.len(), 1);
            assert!(options.map_z_to_y);
            assert_eq!(options.naming_mode, NamingMode::Both);
            assert_eq!(options.line_endings, LineEndings::CrLf);
        }
    }

    let reply = ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result: FamilyServiceResultV1::ExportGeometryResolved {
            objects: vec![sample_cube_object()],
        },
    };
    let plan = match drv.reply(reply).outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("valid plan");
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert!(plan.consume_ids.is_empty());

    match plan.family {
        FamilyPlanV1::ObjExport {
            options,
            obj_bytes,
            mtl_bytes,
            mtl_filename,
            stats,
        } => {
            assert!(options.map_z_to_y);
            assert_eq!(mtl_filename.as_deref(), Some("cube.mtl"));
            assert_eq!(stats.material_count, 1);
            let obj_text = String::from_utf8(obj_bytes).expect("utf8");
            assert!(obj_text.contains("mtllib cube.mtl\r\n"));
            assert!(obj_text.contains("o Cube\r\n"));
            assert!(obj_text.contains("g Solids\r\n"));
            assert!(obj_text.contains("v 0 1 0\r\n"));
            assert!(obj_text.contains("v 0 0 -1\r\n"));
            let mtl_text = String::from_utf8(mtl_bytes.expect("mtl")).expect("utf8");
            assert!(mtl_text.contains("newmtl mat_0\r\n"));
        }
    }
    assert!(drv.session.is_closed());
}

#[test]
fn cancel_at_every_prompt_leaves_document_unchanged_and_closes_session() {
    // Cancel at SelectObjects
    {
        let (mut drv, _) = Driver::new(Vec::new(), ObjExportOptions::default());
        let step = drv.feed(ParsedInputV1::Cancel);
        assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
        assert!(drv.session.is_closed());
    }

    // Enter on empty SelectObjects also cancels
    {
        let (mut drv, _) = Driver::new(Vec::new(), ObjExportOptions::default());
        let step = drv.feed(ParsedInputV1::Enter);
        assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
        assert!(drv.session.is_closed());
    }

    // Cancel at ConfigureOptions (with preselection)
    {
        let (mut drv, initial) = Driver::new(vec![operand(2)], ObjExportOptions::default());
        assert!(matches!(
            initial.outcome,
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::ConfigureOptions,
                ..
            }
        ));
        // Mutating an option before cancelling still cancels cleanly.
        drv.feed(ParsedInputV1::Option(ObjExportOptionV1::Geometry(
            GeometryMode::Nurbs,
        )));
        let step = drv.feed(ParsedInputV1::Cancel);
        assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
        assert!(drv.session.is_closed());
    }

    // Cancel at AwaitService
    {
        let (mut drv, _) = Driver::new(vec![operand(3)], ObjExportOptions::default());
        let await_srv = drv.feed(ParsedInputV1::Enter);
        assert!(matches!(
            await_srv.outcome,
            StepOutcomeV1::AwaitService { .. }
        ));
        let step = drv.feed(ParsedInputV1::Cancel);
        assert_eq!(step.outcome, StepOutcomeV1::Cancelled);
        assert!(drv.session.is_closed());
    }
}

#[test]
fn invalid_option_reprompts_without_losing_persisted_options() {
    let (mut drv, _) = Driver::new(vec![operand(4)], ObjExportOptions::default());
    drv.feed(ParsedInputV1::Option(ObjExportOptionV1::Geometry(
        GeometryMode::Nurbs,
    )));
    drv.feed(ParsedInputV1::Option(ObjExportOptionV1::Trims(
        TrimMode::Polylines,
    )));
    drv.feed(ParsedInputV1::Option(ObjExportOptionV1::PolylineStyle(
        PolylineStyle::Curve,
    )));
    drv.feed(ParsedInputV1::Option(ObjExportOptionV1::WeldVertices(
        false,
    )));

    let retry_step = drv.feed(ParsedInputV1::Option(ObjExportOptionV1::SignificantDigits(
        99,
    )));
    match retry_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(prompt, FamilyPromptV1::ConfigureOptions);
            assert_eq!(err.code, ErrorCodeV1::InvalidSignificantDigits);
            assert!(err.retryable);
        }
        other => panic!("expected retryable AwaitInput, got {other:?}"),
    }

    // Previous valid options remain intact after retryable invalid option.
    assert_eq!(drv.session.options().geometry_mode, GeometryMode::Nurbs);
    assert_eq!(drv.session.options().trim_mode, TrimMode::Polylines);
    assert_eq!(drv.session.options().polyline_style, PolylineStyle::Curve);
    assert!(!drv.session.options().weld_vertices);
    assert_eq!(drv.session.options().significant_digits, 6);
}

#[test]
fn nonfinite_tolerance_and_correlation_errors_leave_session_unchanged() {
    let (mut drv, _) = Driver::new(vec![operand(5)], ObjExportOptions::default());
    let err = drv
        .try_feed(ParsedInputV1::Option(ObjExportOptionV1::MeshTolerance(
            f64::NAN,
        )))
        .expect_err("non-finite tolerance rejected");
    assert_eq!(err.code, ErrorCodeV1::NonFinite);
    // Request watermark did not advance; next request with same id succeeds.
    let step = drv.feed(ParsedInputV1::Option(ObjExportOptionV1::MeshTolerance(
        0.005,
    )));
    assert!(matches!(step.outcome, StepOutcomeV1::AwaitInput { .. }));
    assert_eq!(drv.session.options().mesh_tolerance, 0.005);

    // Out-of-order request rejected without advancing.
    let bad = drv
        .session
        .feed(event(corr(SESSION, 99, REVISION), ParsedInputV1::Cancel))
        .expect_err("out-of-order rejected");
    assert_eq!(bad.code, ErrorCodeV1::OutOfOrderRequest);
    assert!(!drv.session.is_closed());

    // Mismatched component owner_id or revision is rejected at begin/select.
    let bad_comp = OperandRefV1 {
        object_id: [1; 16],
        revision: REVISION,
        component: Some(ComponentRefV1 {
            owner_id: [2; 16],
            kind: ComponentKindV1::Face,
            occurrence: 0,
            revision: REVISION,
        }),
    };
    let comp_err = Session::begin(begin_input(vec![bad_comp], ObjExportOptions::default()))
        .expect_err("mismatched component owner rejected");
    assert_eq!(comp_err.code, ErrorCodeV1::InvalidIdentity);

    // Stale operand revision when document revision advances before Enter is rejected.
    let (mut stale_drv, _) = Driver::new(vec![operand(7)], ObjExportOptions::default());
    let stale_err = stale_drv
        .session
        .feed(event(corr(SESSION, 2, REVISION + 1), ParsedInputV1::Enter))
        .expect_err("stale operand rejected");
    assert_eq!(stale_err.code, ErrorCodeV1::StaleRevision);
}
