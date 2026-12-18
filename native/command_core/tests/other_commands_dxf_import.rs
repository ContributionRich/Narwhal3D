//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `DXFImport` V1 session (#967).

use narwhal_command_core::other_commands::dxf_import::v1::*;
use narwhal_pure_core::dxf_import::{DxfUnit, ImportedGeometry, MeshFace, PolycurveSegment};

const SESSION: u64 = 967;
const DOC: [u8; 16] = [0x96; 16];
const REV: u64 = 12;

fn corr(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC,
        document_revision: revision,
    }
}

fn begin_input(doc_units: DxfUnit, options: DxfImportOptionsV1) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, 1, REV),
        operands: Vec::new(),
        frame: Some(CPlaneFrameV1::WORLD_TOP),
        family: FamilyInputV1 {
            operation: DxfImportOperationV1::DxfImport,
            doc_units,
            options,
        },
    }
}

struct Driver {
    session: Session,
    next_req: u64,
    revision: u64,
}

impl Driver {
    fn new(doc_units: DxfUnit, options: DxfImportOptionsV1) -> Self {
        let (session, step) = Session::begin(begin_input(doc_units, options)).expect("valid begin");
        assert!(matches!(
            step.outcome,
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::FilePath,
                ..
            }
        ));
        Self {
            session,
            next_req: 2,
            revision: REV,
        }
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> Result<StepV1, ErrorV1> {
        let ev = EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(SESSION, self.next_req, self.revision),
            value: EventValueV1::Parsed(parsed),
        };
        let res = self.session.feed(ev);
        if res.is_ok() {
            self.next_req += 1;
        }
        res
    }

    fn reply_bytes(&mut self, req: &ServiceRequestV1, bytes: Vec<u8>) -> Result<StepV1, ErrorV1> {
        let ev = EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(SESSION, self.next_req, self.revision),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION,
                correlation: req.correlation,
                result: FamilyServiceResultV1::DxfFileBytes { bytes },
            }),
        };
        let res = self.session.feed(ev);
        if res.is_ok() {
            self.next_req += 1;
        }
        res
    }
}

#[test]
fn full_import_emits_exact_curves_meshes_cplanes_xdata_and_diagnostics() {
    let mut d = Driver::new(DxfUnit::Millimeters, DxfImportOptionsV1::default());
    let s1 = d
        .feed(ParsedInputV1::Text("VerboseBadObjectReport=Yes".into()))
        .expect("set verbose");
    assert!(matches!(
        s1.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::FilePath,
            ..
        }
    ));

    let s2 = d
        .feed(ParsedInputV1::FilePath("fixture.dxf".into()))
        .expect("enter path");
    assert!(matches!(
        s2.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ImportOptions,
            ..
        }
    ));

    let s3 = d
        .feed(ParsedInputV1::Option(
            DxfImportOptionV1::WidePolylinesAsSurfaces(true),
        ))
        .expect("set wide polylines");
    assert!(matches!(
        s3.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ImportOptions,
            ..
        }
    ));

    let s4 = d.feed(ParsedInputV1::Enter).expect("confirm import");
    let StepOutcomeV1::AwaitService { request } = s4.outcome else {
        panic!("expected AwaitService, got {:?}", s4.outcome);
    };

    let dxf = b"\
0\nSECTION\n2\nHEADER\n9\n$INSUNITS\n70\n4\n0\nENDSEC\n\
0\nSECTION\n2\nTABLES\n\
0\nTABLE\n2\nLAYER\n\
0\nLAYER\n2\nLayerA\n62\n7\n6\nContinuous\n\
0\nLAYER\n2\nUnused\n62\n1\n6\nDashed\n\
0\nENDTAB\n\
0\nTABLE\n2\nUCS\n\
0\nUCS\n2\nPlan1\n10\n1\n20\n2\n30\n3\n11\n1\n21\n0\n31\n0\n12\n0\n22\n1\n32\n0\n\
0\nENDTAB\n\
0\nENDSEC\n\
0\nSECTION\n2\nENTITIES\n\
0\nLINE\n8\nLayerA\n10\n0\n20\n0\n30\n0\n11\n5\n21\n0\n31\n0\n\
0\nARC\n8\nLayerA\n10\n0\n20\n0\n30\n0\n40\n3\n50\n0\n51\n180\n\
0\nCIRCLE\n8\nLayerA\n10\n1\n20\n1\n30\n0\n40\n2\n\
0\nLWPOLYLINE\n8\nLayerA\n70\n0\n10\n0\n20\n0\n42\n1.0\n10\n2\n20\n0\n\
0\nLWPOLYLINE\n8\nLayerA\n70\n0\n43\n1.5\n10\n0\n20\n0\n10\n4\n20\n0\n\
0\nSPLINE\n8\nLayerA\n70\n8\n71\n3\n72\n8\n73\n4\n40\n0\n40\n0\n40\n0\n40\n0\n40\n1\n40\n1\n40\n1\n40\n1\n10\n0\n20\n0\n30\n0\n10\n1\n20\n1\n30\n0\n10\n2\n20\n1\n30\n0\n10\n3\n20\n0\n30\n0\n\
0\n3DFACE\n8\nLayerA\n10\n0\n20\n0\n30\n0\n11\n1\n21\n0\n31\n0\n12\n0\n22\n1\n32\n0\n1001\nNotes\n1000\nTri\n\
0\nARC\n5\nBAD1\n8\nLayerA\n10\n0\n20\n0\n30\n0\n40\n-1\n50\n0\n51\n90\n\
0\nENDSEC\n0\nEOF\n";

    let s5 = d.reply_bytes(&request, dxf.to_vec()).expect("reply");
    let StepOutcomeV1::Ready { plan } = s5.outcome else {
        panic!("expected Ready, got {:?}", s5.outcome);
    };
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    let FamilyPlanV1::DxfImport {
        file_path,
        applied_options,
        result,
    } = plan.family;
    assert_eq!(file_path, "fixture.dxf");
    assert!(applied_options.wide_polylines_as_surfaces);
    assert!(applied_options.verbose_bad_object_report);
    assert_eq!(result.layers.len(), 1);
    assert_eq!(result.layers[0].resolved_rgb, [0, 0, 0]);
    assert_eq!(result.cplanes.len(), 1);
    assert_eq!(result.cplanes[0].name, "Plan1");
    assert_eq!(result.entities.len(), 7);
    assert!(matches!(
        result.entities[0].geometry,
        ImportedGeometry::Line { .. }
    ));
    assert!(matches!(
        result.entities[1].geometry,
        ImportedGeometry::Arc(_)
    ));
    assert!(matches!(
        result.entities[2].geometry,
        ImportedGeometry::Circle(_)
    ));
    assert!(matches!(
        result.entities[3].geometry,
        ImportedGeometry::Polycurve { ref segments, .. } if matches!(segments[0], PolycurveSegment::Arc(_))
    ));
    assert!(matches!(
        result.entities[4].geometry,
        ImportedGeometry::PlanarSurface(_)
    ));
    assert!(matches!(
        result.entities[5].geometry,
        ImportedGeometry::NurbsCurve(_)
    ));
    assert!(matches!(
        result.entities[6].geometry,
        ImportedGeometry::Mesh(ref m) if m.faces == vec![MeshFace::Tri([0, 1, 2])]
    ));
    assert_eq!(result.entities[6].user_text[0].key, "Notes");
    assert_eq!(result.entities[6].user_text[0].value, "Tri");
    assert_eq!(result.bad_objects.len(), 1);
    assert!(result.bad_object_report[0].contains("BAD1"));
}

#[test]
fn cancel_at_every_stage_leaves_document_unchanged_and_persists_options() {
    // 1. Cancel at FilePath after toggling options
    let mut d1 = Driver::new(DxfUnit::Millimeters, DxfImportOptionsV1::default());
    d1.feed(ParsedInputV1::Text("ImportUnreferencedLayers=Yes".into()))
        .unwrap();
    d1.feed(ParsedInputV1::Text("LightBackground=No".into()))
        .unwrap();
    let cancel1 = d1.feed(ParsedInputV1::Cancel).unwrap();
    assert_eq!(cancel1.outcome, StepOutcomeV1::Cancelled);
    assert!(d1.session.is_closed());
    assert!(d1.session.options().import_unreferenced_layers);
    assert!(!d1.session.options().light_viewport_background);

    // Next invocation seeded with persisted options keeps them!
    let next_in = d1
        .session
        .next_input(corr(SESSION + 1, 1, REV), DxfUnit::Inches);
    let (mut s2, _) = Session::begin(next_in).unwrap();
    assert!(s2.options().import_unreferenced_layers);
    assert!(!s2.options().light_viewport_background);
    assert_eq!(s2.options().doc_units, DxfUnit::Inches);

    // 2. Cancel at ImportOptions
    s2.feed(EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION + 1, 2, REV),
        value: EventValueV1::Parsed(ParsedInputV1::FilePath("part.dxf".into())),
    })
    .unwrap();
    let cancel2 = s2
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(SESSION + 1, 3, REV),
            value: EventValueV1::Parsed(ParsedInputV1::Cancel),
        })
        .unwrap();
    assert_eq!(cancel2.outcome, StepOutcomeV1::Cancelled);

    // 3. Cancel at Service stage
    let mut d3 = Driver::new(DxfUnit::Millimeters, DxfImportOptionsV1::default());
    d3.feed(ParsedInputV1::FilePath("part.dxf".into())).unwrap();
    let await_srv = d3.feed(ParsedInputV1::ConfirmImport).unwrap();
    assert!(matches!(
        await_srv.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));
    let cancel3 = d3.feed(ParsedInputV1::Cancel).unwrap();
    assert_eq!(cancel3.outcome, StepOutcomeV1::Cancelled);
}

#[test]
fn guards_reject_stale_duplicate_out_of_order_and_binary_dxf() {
    let mut d = Driver::new(DxfUnit::Millimeters, DxfImportOptionsV1::default());
    // Stale revision
    let stale = d.session.feed(EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, 2, REV - 1),
        value: EventValueV1::Parsed(ParsedInputV1::Cancel),
    });
    assert_eq!(stale.unwrap_err().code, ErrorCodeV1::StaleRevision);

    // Out-of-order request
    let ooo = d.session.feed(EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, 3, REV),
        value: EventValueV1::Parsed(ParsedInputV1::Cancel),
    });
    assert_eq!(ooo.unwrap_err().code, ErrorCodeV1::OutOfOrderRequest);

    // Binary DXF refused cleanly
    d.feed(ParsedInputV1::FilePath("bin.dxf".into())).unwrap();
    let StepOutcomeV1::AwaitService { request } = d.feed(ParsedInputV1::Enter).unwrap().outcome
    else {
        panic!("expected AwaitService");
    };
    let refused = d
        .reply_bytes(&request, b"AutoCAD Binary DXF\r\n\x1a\0".to_vec())
        .unwrap();
    assert!(matches!(
        refused.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::DxfParseFailed,
                ..
            },
            terminal: true
        }
    ));
}

#[test]
fn empty_dxf_produces_no_change_and_named_refusal_closes_session() {
    let mut d = Driver::new(DxfUnit::Millimeters, DxfImportOptionsV1::default());
    d.feed(ParsedInputV1::FilePath("empty.dxf".into())).unwrap();
    let StepOutcomeV1::AwaitService { request } = d.feed(ParsedInputV1::Enter).unwrap().outcome
    else {
        panic!("expected AwaitService");
    };
    let empty_dxf = b"0\nSECTION\n2\nENTITIES\n0\nENDSEC\n0\nEOF\n".to_vec();
    let no_change = d.reply_bytes(&request, empty_dxf).unwrap();
    assert!(matches!(
        no_change.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::EmptyDxf { .. }
        }
    ));
    assert!(d.session.is_closed());

    let mut d2 = Driver::new(DxfUnit::Millimeters, DxfImportOptionsV1::default());
    d2.feed(ParsedInputV1::FilePath("missing.dxf".into()))
        .unwrap();
    let StepOutcomeV1::AwaitService { request: req2 } =
        d2.feed(ParsedInputV1::ConfirmImport).unwrap().outcome
    else {
        panic!("expected AwaitService");
    };
    let refusal_ev = EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, 4, REV),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION,
            correlation: req2.correlation,
            result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
                error: ErrorV1 {
                    schema_version: SCHEMA_VERSION,
                    code: ErrorCodeV1::InvalidFilePath,
                    correlation: Some(corr(SESSION, 4, REV)),
                    field: FamilyFieldV1::FilePath,
                    diagnostic: "file does not exist".into(),
                    retryable: false,
                },
            }),
        }),
    };
    let refused = d2.session.feed(refusal_ev).unwrap();
    assert!(matches!(
        refused.outcome,
        StepOutcomeV1::Refused { terminal: true, .. }
    ));
    assert!(d2.session.is_closed());

    // Document revision advance while ReadDxfFile is pending must fail as StaleRevision
    let mut d3 = Driver::new(DxfUnit::Millimeters, DxfImportOptionsV1::default());
    d3.feed(ParsedInputV1::FilePath("part.dxf".into())).unwrap();
    let StepOutcomeV1::AwaitService { request: req3 } =
        d3.feed(ParsedInputV1::Enter).unwrap().outcome
    else {
        panic!("expected AwaitService");
    };
    let stale_reply = EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, d3.next_req, REV + 1),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION,
            correlation: req3.correlation,
            result: FamilyServiceResultV1::DxfFileBytes {
                bytes: b"0\nSECTION\n2\nENTITIES\n0\nLINE\n8\n0\n10\n0\n20\n0\n11\n1\n21\n0\n0\nENDSEC\n0\nEOF\n".to_vec(),
            },
        }),
    };
    assert_eq!(
        d3.session.feed(stale_reply).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );
}
