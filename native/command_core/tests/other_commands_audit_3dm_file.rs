//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for the offline `Audit3dmFile` V1 session (#965).
//!
//! Verifies read-only `.3dm` auditing via both service-mediated file reads
//! and direct archive byte payloads, truncated-archive offset reporting,
//! prompt/service cancellation with zero document mutation, persistent session
//! options, and strict V1 envelope/correlation validation.

use narwhal_command_core::other_commands::audit_3dm_file::v1::*;
use narwhal_pure_core::audit_3dm::{
    AuditErrorKind, ModelUnitSystem, TableKind, TCODE_ENDOFFILE, TCODE_ENDOFTABLE,
    TCODE_GROUP_TABLE, TCODE_LAYER_TABLE, TCODE_MATERIAL_TABLE, TCODE_OBJECT_RECORD,
    TCODE_OBJECT_RECORD_END, TCODE_OBJECT_RECORD_TYPE, TCODE_OBJECT_TABLE, TCODE_OPENNURBS_CLASS,
    TCODE_OPENNURBS_CLASS_DATA, TCODE_OPENNURBS_CLASS_END, TCODE_OPENNURBS_CLASS_UUID,
    TCODE_SETTINGS_TABLE, TCODE_SETTINGS_UNITSANDTOLS,
};

const SESSION: u64 = 965;
const DOCUMENT: [u8; 16] = [0x42; 16];
const REVISION: u64 = 12;

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, &b| {
        CRC_TABLE[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8)
    })
}

fn push_chunk(dst: &mut Vec<u8>, tcode: u32, payload: &[u8]) {
    dst.extend_from_slice(&tcode.to_le_bytes());
    dst.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    dst.extend_from_slice(payload);
}

fn push_short(dst: &mut Vec<u8>, tcode: u32, value: i64) {
    dst.extend_from_slice(&tcode.to_le_bytes());
    dst.extend_from_slice(&value.to_le_bytes());
}

fn push_crc_chunk(dst: &mut Vec<u8>, tcode: u32, payload: &[u8]) {
    let mut body = payload.to_vec();
    body.extend_from_slice(&crc32(payload).to_le_bytes());
    push_chunk(dst, tcode, &body);
}

fn build_fixture_3dm(corrupt_units_crc: bool) -> Vec<u8> {
    let mut archive = format!("3D Geometry File Format {:>8}", 80).into_bytes();

    let mut settings = Vec::new();
    let mut units_data = 102i32.to_le_bytes().to_vec();
    units_data.extend_from_slice(&2u32.to_le_bytes()); // Millimeters
    for tol in [0.01_f64, 0.017_453_292_519_943_295, 0.01] {
        units_data.extend_from_slice(&tol.to_le_bytes());
    }
    units_data.extend_from_slice(&0u32.to_le_bytes());
    units_data.extend_from_slice(&3u32.to_le_bytes());
    units_data.extend_from_slice(&0.001_f64.to_le_bytes());
    units_data.extend_from_slice(&0u32.to_le_bytes());
    let crc = if corrupt_units_crc {
        crc32(&units_data) ^ 0xDEAD_BEEF
    } else {
        crc32(&units_data)
    };
    units_data.extend_from_slice(&crc.to_le_bytes());
    push_chunk(&mut settings, TCODE_SETTINGS_UNITSANDTOLS, &units_data);
    push_short(&mut settings, TCODE_ENDOFTABLE, 0);
    push_chunk(&mut archive, TCODE_SETTINGS_TABLE, &settings);

    let mut layers = Vec::new();
    push_chunk(&mut layers, 0x2000_8050, b"Default");
    push_chunk(&mut layers, 0x2000_8050, b"Layer 01");
    push_short(&mut layers, TCODE_ENDOFTABLE, 0);
    push_chunk(&mut archive, TCODE_LAYER_TABLE, &layers);

    let mut materials = Vec::new();
    push_chunk(&mut materials, 0x2000_8040, b"Mat 01");
    push_short(&mut materials, TCODE_ENDOFTABLE, 0);
    push_chunk(&mut archive, TCODE_MATERIAL_TABLE, &materials);

    // Empty group table.
    let mut groups = Vec::new();
    push_short(&mut groups, TCODE_ENDOFTABLE, 0);
    push_chunk(&mut archive, TCODE_GROUP_TABLE, &groups);

    let mut objects = Vec::new();
    for (ot, tag) in [(0x04u32, b"crv".as_slice()), (0x10u32, b"brp".as_slice())] {
        let mut class_inner = Vec::new();
        push_crc_chunk(&mut class_inner, TCODE_OPENNURBS_CLASS_UUID, &[7; 16]);
        push_crc_chunk(&mut class_inner, TCODE_OPENNURBS_CLASS_DATA, tag);
        push_short(&mut class_inner, TCODE_OPENNURBS_CLASS_END, 0);
        let mut rec = Vec::new();
        push_short(&mut rec, TCODE_OBJECT_RECORD_TYPE, i64::from(ot));
        push_chunk(&mut rec, TCODE_OPENNURBS_CLASS, &class_inner);
        push_short(&mut rec, TCODE_OBJECT_RECORD_END, 0);
        rec.extend_from_slice(&crc32(&[]).to_le_bytes());
        push_chunk(&mut objects, TCODE_OBJECT_RECORD, &rec);
    }
    push_short(&mut objects, TCODE_ENDOFTABLE, 0);
    push_chunk(&mut archive, TCODE_OBJECT_TABLE, &objects);

    let total = archive.len() + 12 + 8;
    push_chunk(&mut archive, TCODE_ENDOFFILE, &(total as u64).to_le_bytes());
    archive
}

fn corr(request_id: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id: SESSION,
        request_id,
        document_id: DOCUMENT,
        document_revision: REVISION,
    }
}

struct Driver {
    session: Session,
    next_request: u64,
}

impl Driver {
    fn new(options: AuditOptionsV1) -> Self {
        let (session, step) = Session::begin(InputV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(1),
            operands: Vec::new(),
            frame: None,
            family: FamilyInputV1 {
                operation: AuditOperationV1::Audit3dmFile,
                options,
            },
        })
        .expect("begin succeeds");
        assert!(matches!(
            step.outcome,
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::File,
                diagnostic: None,
                ..
            }
        ));
        assert_eq!(FamilyPromptV1::File.text(), FILE_PROMPT);
        Self {
            session,
            next_request: 2,
        }
    }

    fn feed(&mut self, parsed: ParsedInputV1) -> StepV1 {
        let step = self
            .session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION,
                correlation: corr(self.next_request),
                value: EventValueV1::Parsed(parsed),
            })
            .expect("accepted event");
        self.next_request += 1;
        step
    }

    fn reply(&mut self, reply: ServiceReplyV1) -> StepV1 {
        let step = self
            .session
            .feed(EventV1 {
                schema_version: SCHEMA_VERSION,
                correlation: corr(self.next_request),
                value: EventValueV1::ServiceReply(reply),
            })
            .expect("accepted reply");
        self.next_request += 1;
        step
    }
}

#[test]
fn service_mediated_audit_emits_readonly_plan_with_exact_counts() {
    let mut driver = Driver::new(AuditOptionsV1::default());
    let step = driver.feed(ParsedInputV1::FilePath("models/sample.3dm".to_owned()));
    let request = match step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(request.correlation.kind, FamilyServiceKindV1::Read3dmBytes);
    assert_eq!(
        request.request,
        FamilyServiceRequestV1::Read3dmBytes {
            path: "models/sample.3dm".to_owned(),
        }
    );

    let fixture = build_fixture_3dm(false);
    let ready = driver.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result: FamilyServiceResultV1::FileBytes { bytes: fixture },
    });
    assert!(driver.session.is_closed());
    assert!(driver.session.prompt().is_none());

    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("valid plan");
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert!(plan.expected_operands.is_empty());
    assert!(plan.consume_ids.is_empty());

    let FamilyPlanV1::AuditReport {
        path,
        options,
        report,
        summary,
    } = plan.family;
    assert_eq!(path, "models/sample.3dm");
    assert_eq!(options, AuditOptionsV1::default());
    assert!(report.errors.is_empty());
    assert_eq!(report.archive_version, Some(80));
    assert_eq!(
        report.units.as_ref().map(|u| u.unit_system),
        Some(ModelUnitSystem::Millimeters)
    );
    assert_eq!(report.table_count(TableKind::Layer), 2);
    assert_eq!(report.table_count(TableKind::Material), 1);
    assert_eq!(report.table_count(TableKind::Group), 0);
    assert_eq!(report.table_count(TableKind::Object), 2);
    assert_eq!(report.objects.curve, 1);
    assert_eq!(report.objects.brep, 1);
    assert!(summary.contains("Layer: 2 record(s)"));
    assert!(summary.contains("Errors: 0"));
}

#[test]
fn truncated_file_through_session_reports_failing_chunk_offset_without_crashing() {
    let mut driver = Driver::new(AuditOptionsV1::default());
    let full = build_fixture_3dm(false);
    let obj_table_offset = full
        .windows(4)
        .position(|w| w == TCODE_OBJECT_TABLE.to_le_bytes())
        .expect("object table header present");
    let truncated = full[..obj_table_offset + 20].to_vec();

    let step = driver.feed(ParsedInputV1::FileBytes {
        path: "broken.3dm".to_owned(),
        bytes: truncated,
    });
    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready with error report, got {other:?}"),
    };
    plan.validate().expect("valid error report plan");
    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);

    let FamilyPlanV1::AuditReport {
        report, summary, ..
    } = plan.family;
    assert!(report.errors.iter().any(|e| {
        e.offset == obj_table_offset
            && e.typecode == Some(TCODE_OBJECT_TABLE)
            && e.kind == AuditErrorKind::TruncatedChunk
    }));
    assert!(summary.contains(&format!("offset {obj_table_offset}")));
}

#[test]
fn cancel_at_file_prompt_and_during_service_leaves_document_unchanged() {
    // 1. Explicit Cancel at File prompt.
    let mut d1 = Driver::new(AuditOptionsV1::default());
    let s1 = d1.feed(ParsedInputV1::Cancel);
    assert_eq!(s1.outcome, StepOutcomeV1::Cancelled);
    assert!(d1.session.is_closed());

    // 2. Enter at File prompt cancels cleanly.
    let mut d2 = Driver::new(AuditOptionsV1::default());
    let s2 = d2.feed(ParsedInputV1::Enter);
    assert_eq!(s2.outcome, StepOutcomeV1::Cancelled);
    assert!(d2.session.is_closed());

    // 3. Cancel while AwaitService is pending.
    let mut d3 = Driver::new(AuditOptionsV1::default());
    let await_step = d3.feed(ParsedInputV1::FilePath("slow.3dm".to_owned()));
    assert!(matches!(
        await_step.outcome,
        StepOutcomeV1::AwaitService { .. }
    ));
    let s3 = d3.feed(ParsedInputV1::Cancel);
    assert_eq!(s3.outcome, StepOutcomeV1::Cancelled);
    assert!(d3.session.is_closed());
    assert!(d3.session.pending_service().is_none());
}

#[test]
fn options_persist_across_updates_and_retries_into_final_plan() {
    let mut driver = Driver::new(AuditOptionsV1::default());
    assert_eq!(
        driver.session.options(),
        AuditOptionsV1 {
            verify_crc: true,
            include_empty_tables: true,
            include_object_breakdown: true,
        }
    );

    // Update options via both typed Option and Text option forms.
    let s1 = driver.feed(ParsedInputV1::Option(AuditOptionV1::VerifyCrc(false)));
    assert!(matches!(
        s1.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::File,
            diagnostic: None,
            ..
        }
    ));
    let s2 = driver.feed(ParsedInputV1::Text("IncludeEmptyTables=No".to_owned()));
    assert!(matches!(
        s2.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: None,
            ..
        }
    ));
    let s3 = driver.feed(ParsedInputV1::Text("ObjectBreakdown=No".to_owned()));
    assert!(matches!(
        s3.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: None,
            ..
        }
    ));

    // Retryable invalid inputs must NOT reset persisted options.
    let retry_pt = driver.feed(ParsedInputV1::Point([1.0, 2.0, 3.0]));
    assert!(matches!(
        retry_pt.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ErrorV1 {
                retryable: true,
                code: ErrorCodeV1::UnsupportedRoute,
                ..
            }),
            ..
        }
    ));
    let retry_empty = driver.feed(ParsedInputV1::FilePath("   ".to_owned()));
    assert!(matches!(
        retry_empty.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ErrorV1 {
                retryable: true,
                code: ErrorCodeV1::EmptyFilePath,
                ..
            }),
            ..
        }
    ));
    let retry_bad_opt = driver.feed(ParsedInputV1::Text("UnknownOpt=Yes".to_owned()));
    assert!(matches!(
        retry_bad_opt.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ErrorV1 {
                retryable: true,
                code: ErrorCodeV1::UnsupportedRoute,
                ..
            }),
            ..
        }
    ));

    let expected_opts = AuditOptionsV1 {
        verify_crc: false,
        include_empty_tables: false,
        include_object_breakdown: false,
    };
    assert_eq!(driver.session.options(), expected_opts);

    // Rejected malformed event (out-of-order request_id) leaves session state unchanged.
    let bad_req = driver.session.feed(EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(999),
        value: EventValueV1::Parsed(ParsedInputV1::Enter),
    });
    assert!(matches!(
        bad_req,
        Err(ErrorV1 {
            code: ErrorCodeV1::OutOfOrderRequest,
            ..
        })
    ));
    assert_eq!(driver.session.options(), expected_opts);

    // Feed fixture with corrupted units CRC; verify_crc=false suppresses BadCrc,
    // include_empty_tables=false hides Group, include_object_breakdown=false hides Brep line.
    let step = driver.feed(ParsedInputV1::FileBytes {
        path: "model.3dm".to_owned(),
        bytes: build_fixture_3dm(true),
    });
    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    let FamilyPlanV1::AuditReport {
        options,
        report,
        summary,
        ..
    } = plan.family;
    assert_eq!(options, expected_opts);
    assert!(report.errors.is_empty());
    assert!(!summary.contains("Group:"));
    assert!(!summary.contains("Brep:"));
}

#[test]
fn host_service_named_refusal_closes_session_terminally() {
    let mut driver = Driver::new(AuditOptionsV1::default());
    let req = match driver
        .feed(ParsedInputV1::FilePath("missing.3dm".to_owned()))
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let refusal = driver.reply(ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: req.correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1 {
                schema_version: SCHEMA_VERSION,
                code: ErrorCodeV1::InvalidFilePath,
                correlation: Some(corr(2)),
                field: FamilyFieldV1::FilePath,
                diagnostic: "Audit3dmFile: file not found".to_owned(),
                retryable: false,
            },
        }),
    });
    assert!(matches!(
        refusal.outcome,
        StepOutcomeV1::Refused { terminal: true, .. }
    ));
    assert!(driver.session.is_closed());

    let after_close = driver.session.feed(EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(driver.next_request),
        value: EventValueV1::Parsed(ParsedInputV1::Cancel),
    });
    assert!(matches!(
        after_close,
        Err(ErrorV1 {
            code: ErrorCodeV1::AlreadyComplete,
            ..
        })
    ));
}

#[test]
fn paths_with_equals_and_exact_whitespace_and_long_unknown_options_work_safely() {
    // 1. Text("models/rev=2.3dm") routes to the file reader, not option error.
    let mut d1 = Driver::new(AuditOptionsV1::default());
    let step = d1.feed(ParsedInputV1::Text("models/rev=2.3dm".to_owned()));
    match step.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(
                request.request,
                FamilyServiceRequestV1::Read3dmBytes {
                    path: "models/rev=2.3dm".to_owned(),
                }
            );
        }
        other => panic!("expected AwaitService, got {other:?}"),
    }

    // 2. Exact untrimmed path is preserved verbatim.
    let mut d2 = Driver::new(AuditOptionsV1::default());
    let step2 = d2.feed(ParsedInputV1::FilePath("  models/spaced.3dm  ".to_owned()));
    match step2.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(
                request.request,
                FamilyServiceRequestV1::Read3dmBytes {
                    path: "  models/spaced.3dm  ".to_owned(),
                }
            );
        }
        other => panic!("expected AwaitService, got {other:?}"),
    }

    // 3. Long unknown option key at MAX_TEXT_BYTES emits a bounded, valid ErrorV1.
    let mut d3 = Driver::new(AuditOptionsV1::default());
    let long_opt = format!("{}=1", "a".repeat(MAX_TEXT_BYTES - 2));
    let step3 = d3.feed(ParsedInputV1::Text(long_opt));
    match step3.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            err.validate()
                .expect("diagnostic stays within MAX_TEXT_BYTES");
            assert_eq!(err.code, ErrorCodeV1::UnsupportedRoute);
        }
        other => panic!("expected retryable AwaitInput diagnostic, got {other:?}"),
    }

    // 4. Nil request_id produces ErrorV1 that omits invalid correlation and passes validate().
    let err = d3
        .session
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: CorrelationV1 {
                session_id: SESSION,
                request_id: 0,
                document_id: DOCUMENT,
                document_revision: REVISION,
            },
            value: EventValueV1::Parsed(ParsedInputV1::Cancel),
        })
        .expect_err("nil request_id rejected");
    err.validate().expect("error record passes validate()");
    assert!(err.correlation.is_none());
}
