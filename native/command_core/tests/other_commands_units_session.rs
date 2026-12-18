//! Integration tests for `other_commands::units_session::v1` (#726).
//!
//! Exercises the real callable `v1::Session` producer across standard-unit
//! changes, empty vs populated documents, tolerance-only updates, explicit
//! Yes/No/Enter-default scale consent, CustomUnits exclusion, cancellation,
//! independent concurrent sessions, V1 schema/correlation/service-reply
//! controls, and resource bounds.

use narwhal_command_core::other_commands::units_session::v1::{
    resolve_standard_conversion_factor, ActionV1, CPlaneFrameV1, ComponentKindV1, ComponentRefV1,
    CorrelationV1, ErrorCodeV1, ErrorV1, EventV1, EventValueV1, FamilyEventV1, FamilyFieldV1,
    FamilyInputV1, FamilyNoChangeV1, FamilyPlanV1, FamilyPromptV1, FamilyServiceKindV1,
    FamilyServiceRequestV1, FamilyServiceResultV1, HistoryIntentV1, InputV1, OperandRefV1,
    ParsedInputV1, PlanV1, ScaleConsentRecordV1, ScaleConsentV1, ServiceCorrelationV1,
    ServiceReplyV1, Session, StepOutcomeV1, UnitV1, UnitsOperationV1, UnitsOptionsV1, MAX_RECORDS,
    MAX_TEXT_BYTES, MSG_CUSTOM_UNIT_EXCLUDED, MSG_INVALID_CONSENT, MSG_INVALID_TOLERANCE,
    SCHEMA_VERSION_V1,
};

const DOC_D: [u8; 16] = [17; 16];
const DOC_OTHER: [u8; 16] = [99; 16];
const SESSION_S: u64 = 41;
const SESSION_OTHER: u64 = 42;
const REV_R: u64 = 7;

fn corr(
    session_id: u64,
    request_id: u64,
    document_id: [u8; 16],
    document_revision: u64,
) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id,
        document_revision,
    }
}

fn base_input(
    session_id: u64,
    unit: UnitV1,
    tolerance: f64,
    document_nonempty: bool,
    tolerance_option: Option<f64>,
) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(session_id, 1, DOC_D, REV_R),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: UnitsOperationV1::Units,
            current_standard_unit: unit,
            current_tolerance: tolerance,
            document_nonempty,
            options: UnitsOptionsV1 {
                absolute_tolerance: tolerance_option,
            },
        },
    }
}

fn parsed_event(session_id: u64, request_id: u64, value: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(session_id, request_id, DOC_D, REV_R),
        value: EventValueV1::Parsed(value),
    }
}

fn conversion_reply_event(
    session_id: u64,
    request_id: u64,
    service_request_id: u64,
    factor: f64,
) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION_V1,
        correlation: corr(session_id, request_id, DOC_D, REV_R),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: ServiceCorrelationV1 {
                session_id,
                service_request_id,
                document_id: DOC_D,
                base_revision: REV_R,
                kind: FamilyServiceKindV1::ResolveStandardConversion,
            },
            result: FamilyServiceResultV1::StandardConversion { factor },
        }),
    }
}

fn drive_mm_to_inches_consent_prompt(
    session_id: u64,
    tolerance_option: Option<f64>,
) -> (Session, f64) {
    let (mut session, begin_step) = Session::begin(base_input(
        session_id,
        UnitV1::Millimeters,
        0.01,
        true,
        tolerance_option,
    ))
    .expect("begin mm session");
    assert_eq!(begin_step.schema_version, SCHEMA_VERSION_V1);
    match &begin_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt:
                FamilyPromptV1::ModelUnits {
                    text,
                    current_unit,
                    staged_tolerance,
                },
            diagnostic,
            actions,
        } => {
            assert_eq!(text, "Model units <Millimeters>:");
            assert_eq!(*current_unit, UnitV1::Millimeters);
            assert_eq!(*staged_tolerance, tolerance_option.unwrap_or(0.01));
            assert!(diagnostic.is_none());
            assert!(actions.contains(&ActionV1::SetAbsoluteTolerance));
            assert!(actions.contains(&ActionV1::EnterKeepUnit));
            assert!(actions.contains(&ActionV1::Cancel));
        }
        other => panic!("expected ModelUnits prompt, got {other:?}"),
    }

    let step2 = session
        .feed(parsed_event(
            session_id,
            2,
            ParsedInputV1::Text("in".to_owned()),
        ))
        .expect("request inches");
    assert_eq!(step2.schema_version, SCHEMA_VERSION_V1);
    let pending = match step2.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(request.schema_version, SCHEMA_VERSION_V1);
            assert_eq!(request.correlation.session_id, session_id);
            assert_eq!(request.correlation.service_request_id, 1);
            assert_eq!(request.correlation.document_id, DOC_D);
            assert_eq!(request.correlation.base_revision, REV_R);
            assert_eq!(
                request.correlation.kind,
                FamilyServiceKindV1::ResolveStandardConversion
            );
            assert_eq!(
                request.request,
                FamilyServiceRequestV1::ResolveStandardConversion {
                    from: UnitV1::Millimeters,
                    to: UnitV1::Inches,
                }
            );
            request
        }
        other => panic!("expected AwaitService ResolveStandardConversion, got {other:?}"),
    };

    let factor = resolve_standard_conversion_factor(UnitV1::Millimeters, UnitV1::Inches)
        .expect("pure_core factor");
    assert_eq!(factor, 1.0_f64 / 25.4_f64);

    let step3 = session
        .feed(conversion_reply_event(
            session_id,
            3,
            pending.correlation.service_request_id,
            factor,
        ))
        .expect("conversion reply");
    assert_eq!(step3.schema_version, SCHEMA_VERSION_V1);
    assert!(session.pending_service_request().is_none());
    match &step3.outcome {
        StepOutcomeV1::AwaitInput {
            prompt:
                FamilyPromptV1::ScaleConsent {
                    text,
                    from,
                    to,
                    conversion_factor,
                    staged_tolerance,
                },
            diagnostic,
            actions,
        } => {
            assert!(text.contains("Millimeters"));
            assert!(text.contains("Inches"));
            assert!(text.contains("0.03937007874"));
            assert!(text.contains("<Yes>:"));
            assert_eq!(*from, UnitV1::Millimeters);
            assert_eq!(*to, UnitV1::Inches);
            assert_eq!(*conversion_factor, 1.0_f64 / 25.4_f64);
            assert_eq!(*staged_tolerance, tolerance_option.unwrap_or(0.01));
            assert!(diagnostic.is_none());
            assert!(actions.contains(&ActionV1::AcceptScaleConsent));
            assert!(actions.contains(&ActionV1::DeclineScaleConsent));
            assert!(actions.contains(&ActionV1::EnterDefaultYes));
        }
        other => panic!("expected ScaleConsent prompt with no commit plan, got {other:?}"),
    }

    (session, factor)
}

#[test]
fn witness_1_populated_mm_to_inches_consent_no_vs_yes_and_enter_default_yes() {
    // Explicit No -> settings change only (scale_geometry=false, conversion_factor=None),
    // keeping a 25.4 mm line's coordinate length at 25.4.
    let (mut no_session, _) = drive_mm_to_inches_consent_prompt(SESSION_S, None);
    let no_step = no_session
        .feed(parsed_event(
            SESSION_S,
            4,
            ParsedInputV1::Family(FamilyEventV1::ScaleConsent(ScaleConsentV1::No)),
        ))
        .expect("explicit No consent");
    assert_eq!(no_step.schema_version, SCHEMA_VERSION_V1);
    assert!(no_session.is_closed());
    let no_plan = match no_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan for No consent, got {other:?}"),
    };
    assert_eq!(no_plan.schema_version, SCHEMA_VERSION_V1);
    assert_eq!(no_plan.correlation, corr(SESSION_S, 4, DOC_D, REV_R));
    assert!(no_plan.consume_ids.is_empty());
    assert_eq!(
        no_plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(
        no_plan.family,
        FamilyPlanV1::Units {
            from: UnitV1::Millimeters,
            to: UnitV1::Inches,
            absolute_tolerance: 0.01,
            scale_geometry: false,
            conversion_factor: None,
            consent: ScaleConsentRecordV1::No {
                event_request_id: 4,
            },
        }
    );
    assert!(no_plan.validate().is_ok());

    // Explicit Yes -> geometry-scale intent with factor 1/25.4 and scaled tolerance,
    // transforming a 25.4 mm line to 1.0 inch.
    let (mut yes_session, factor) = drive_mm_to_inches_consent_prompt(SESSION_S, None);
    let yes_step = yes_session
        .feed(parsed_event(
            SESSION_S,
            4,
            ParsedInputV1::Family(FamilyEventV1::ScaleConsent(ScaleConsentV1::Yes)),
        ))
        .expect("explicit Yes consent");
    assert!(yes_session.is_closed());
    let yes_plan = match yes_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan for Yes consent, got {other:?}"),
    };
    assert_eq!(
        yes_plan.family,
        FamilyPlanV1::Units {
            from: UnitV1::Millimeters,
            to: UnitV1::Inches,
            absolute_tolerance: 0.01 * (1.0_f64 / 25.4_f64),
            scale_geometry: true,
            conversion_factor: Some(1.0_f64 / 25.4_f64),
            consent: ScaleConsentRecordV1::Yes {
                event_request_id: 4,
            },
        }
    );
    assert!(yes_plan.validate().is_ok());
    assert!((25.4_f64 * factor - 1.0_f64).abs() < 1e-15);

    // Enter at consent prompt defaults to Yes (UnitsCmd._enter_default).
    let (mut enter_session, _) = drive_mm_to_inches_consent_prompt(SESSION_S, None);
    let enter_step = enter_session
        .feed(parsed_event(SESSION_S, 4, ParsedInputV1::Enter))
        .expect("Enter defaults to Yes");
    assert!(enter_session.is_closed());
    let enter_plan = match enter_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan for Enter default Yes, got {other:?}"),
    };
    assert_eq!(
        enter_plan.family,
        FamilyPlanV1::Units {
            from: UnitV1::Millimeters,
            to: UnitV1::Inches,
            absolute_tolerance: 0.01 * (1.0_f64 / 25.4_f64),
            scale_geometry: true,
            conversion_factor: Some(1.0_f64 / 25.4_f64),
            consent: ScaleConsentRecordV1::EnterDefaultYes {
                event_request_id: 4,
            },
        }
    );
    assert!(enter_plan.validate().is_ok());

    // Explicit AbsoluteTolerance override stays in the new unit even when scaling.
    let (mut override_session, _) = drive_mm_to_inches_consent_prompt(SESSION_S, Some(0.002));
    let override_step = override_session
        .feed(parsed_event(
            SESSION_S,
            4,
            ParsedInputV1::Text("y".to_owned()),
        ))
        .expect("text 'y' consent");
    let override_plan = match override_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    assert_eq!(
        override_plan.family,
        FamilyPlanV1::Units {
            from: UnitV1::Millimeters,
            to: UnitV1::Inches,
            absolute_tolerance: 0.002,
            scale_geometry: true,
            conversion_factor: Some(1.0_f64 / 25.4_f64),
            consent: ScaleConsentRecordV1::Yes {
                event_request_id: 4,
            },
        }
    );
    assert!(override_plan.validate().is_ok());
}

#[test]
fn empty_document_unit_change_skips_consent_and_emits_settings_only_plan() {
    let (mut session, _) = Session::begin(base_input(
        SESSION_S,
        UnitV1::Millimeters,
        0.01,
        false,
        None,
    ))
    .expect("begin empty doc");
    let step = session
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Family(FamilyEventV1::StandardUnit(UnitV1::Inches)),
        ))
        .expect("unit change on empty doc");
    assert!(session.is_closed());
    assert!(session.pending_service_request().is_none());
    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected immediate Ready plan on empty doc, got {other:?}"),
    };
    assert_eq!(
        plan.family,
        FamilyPlanV1::Units {
            from: UnitV1::Millimeters,
            to: UnitV1::Inches,
            absolute_tolerance: 0.01,
            scale_geometry: false,
            conversion_factor: None,
            consent: ScaleConsentRecordV1::NotNeeded,
        }
    );
    assert!(plan.validate().is_ok());
}

#[test]
fn witness_2_tolerance_only_update_and_nonpositive_refusal_and_unchanged_no_change() {
    let (mut session, _) =
        Session::begin(base_input(SESSION_S, UnitV1::Millimeters, 0.1, true, None))
            .expect("begin mm session");

    // Zero and negative tolerances refuse retryably at the prompt without overwriting 0.1.
    for (req_id, bad_tol) in [(2, 0.0), (3, -0.05), (4, -0.0)] {
        let step = session
            .feed(parsed_event(
                SESSION_S,
                req_id,
                ParsedInputV1::Family(FamilyEventV1::AbsoluteTolerance(bad_tol)),
            ))
            .expect("nonpositive tolerance returns retryable diagnostic");
        assert!(!session.is_closed());
        assert_eq!(session.staged_tolerance(), 0.1);
        match step.outcome {
            StepOutcomeV1::AwaitInput {
                prompt:
                    FamilyPromptV1::ModelUnits {
                        staged_tolerance, ..
                    },
                diagnostic: Some(diag),
                ..
            } => {
                assert_eq!(staged_tolerance, 0.1);
                assert_eq!(diag.code, ErrorCodeV1::InvalidTolerance);
                assert_eq!(diag.diagnostic, MSG_INVALID_TOLERANCE);
                assert!(diag.retryable);
            }
            other => panic!("expected retryable InvalidTolerance diagnostic, got {other:?}"),
        }
    }

    // Valid tolerance 0.01 stages cleanly.
    let step5 = session
        .feed(parsed_event(
            SESSION_S,
            5,
            ParsedInputV1::Family(FamilyEventV1::AbsoluteTolerance(0.01)),
        ))
        .expect("stage 0.01 tolerance");
    assert_eq!(session.staged_tolerance(), 0.01);
    assert!(matches!(
        step5.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: None,
            ..
        }
    ));

    // Enter at unit prompt keeps Millimeters with no conversion or geometry transform.
    let step6 = session
        .feed(parsed_event(SESSION_S, 6, ParsedInputV1::Enter))
        .expect("Enter keeps Millimeters");
    assert!(session.is_closed());
    assert!(session.pending_service_request().is_none());
    let plan = match step6.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan for tolerance-only update, got {other:?}"),
    };
    assert_eq!(
        plan.family,
        FamilyPlanV1::Units {
            from: UnitV1::Millimeters,
            to: UnitV1::Millimeters,
            absolute_tolerance: 0.01,
            scale_geometry: false,
            conversion_factor: None,
            consent: ScaleConsentRecordV1::NotNeeded,
        }
    );
    assert!(plan.validate().is_ok());

    // Enter with no unit change and no tolerance change -> NoChange, no PlanV1.
    let (mut noop_session, _) =
        Session::begin(base_input(SESSION_S, UnitV1::Millimeters, 0.01, true, None))
            .expect("begin noop session");
    let noop_step = noop_session
        .feed(parsed_event(SESSION_S, 2, ParsedInputV1::Enter))
        .expect("Enter with no changes");
    assert!(noop_session.is_closed());
    match noop_step.outcome {
        StepOutcomeV1::NoChange {
            reason:
                FamilyNoChangeV1::Unchanged {
                    unit,
                    tolerance,
                    message,
                },
        } => {
            assert_eq!(unit, UnitV1::Millimeters);
            assert_eq!(tolerance, 0.01);
            assert_eq!(message, "Model Units = Millimeters (unchanged)");
        }
        other => panic!("expected NoChange, got {other:?}"),
    }
    let after_noop = noop_session
        .feed(parsed_event(SESSION_S, 3, ParsedInputV1::Enter))
        .expect_err("closed NoChange session must reject feed");
    assert_eq!(after_noop.code, ErrorCodeV1::AlreadyComplete);
}

#[test]
fn witness_3_cancel_before_consent_in_every_live_phase_leaves_no_plan() {
    // 1. Cancel at ModelUnits prompt.
    let (mut s1, _) = Session::begin(base_input(SESSION_S, UnitV1::Millimeters, 0.01, true, None))
        .expect("begin s1");
    let c1 = s1
        .feed(parsed_event(SESSION_S, 2, ParsedInputV1::Cancel))
        .expect("cancel at unit prompt");
    assert!(matches!(c1.outcome, StepOutcomeV1::Cancelled));
    assert!(s1.is_closed());
    assert_eq!(
        s1.feed(parsed_event(SESSION_S, 3, ParsedInputV1::Enter))
            .expect_err("closed cancelled")
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    // 2. Cancel while awaiting ResolveStandardConversion service reply.
    let (mut s2, _) = Session::begin(base_input(SESSION_S, UnitV1::Millimeters, 0.01, true, None))
        .expect("begin s2");
    let step2 = s2
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Family(FamilyEventV1::StandardUnit(UnitV1::Inches)),
        ))
        .expect("await service");
    assert!(matches!(step2.outcome, StepOutcomeV1::AwaitService { .. }));
    let c2 = s2
        .feed(parsed_event(SESSION_S, 3, ParsedInputV1::Cancel))
        .expect("cancel while awaiting service");
    assert!(matches!(c2.outcome, StepOutcomeV1::Cancelled));
    assert!(s2.is_closed());
    assert!(s2.pending_service_request().is_none());

    // 3. Cancel (Esc) at ScaleConsent prompt.
    let (mut s3, _) = drive_mm_to_inches_consent_prompt(SESSION_S, None);
    let c3 = s3
        .feed(parsed_event(SESSION_S, 4, ParsedInputV1::Cancel))
        .expect("cancel at consent prompt");
    assert!(matches!(c3.outcome, StepOutcomeV1::Cancelled));
    assert!(s3.is_closed());
    assert_eq!(
        s3.feed(parsed_event(
            SESSION_S,
            5,
            ParsedInputV1::Family(FamilyEventV1::ScaleConsent(ScaleConsentV1::Yes)),
        ))
        .expect_err("closed cancelled")
        .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn custom_unit_route_is_explicitly_excluded_never_silently_converted() {
    // Begin with UnitsOperationV1::CustomUnits -> terminal Refused.
    let mut begin_custom = base_input(SESSION_S, UnitV1::Millimeters, 0.01, true, None);
    begin_custom.family.operation = UnitsOperationV1::CustomUnits;
    let (mut s0, step0) = Session::begin(begin_custom).expect("begin CustomUnits refusal");
    assert!(s0.is_closed());
    match step0.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(terminal);
            assert_eq!(error.schema_version, SCHEMA_VERSION_V1);
            assert_eq!(error.code, ErrorCodeV1::CustomUnitRouteExcluded);
            assert_eq!(error.diagnostic, MSG_CUSTOM_UNIT_EXCLUDED);
            assert!(!error.retryable);
        }
        other => panic!("expected terminal CustomUnitRouteExcluded, got {other:?}"),
    }
    assert_eq!(
        s0.feed(parsed_event(SESSION_S, 2, ParsedInputV1::Enter))
            .expect_err("closed refused")
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    // Text "CustomUnits", prefix "Custom", and FamilyEventV1::CustomUnits at unit prompt.
    for unit_input in [
        ParsedInputV1::Text("CustomUnits".to_owned()),
        ParsedInputV1::Text("Custom".to_owned()),
        ParsedInputV1::Family(FamilyEventV1::CustomUnits),
    ] {
        let (mut s, _) =
            Session::begin(base_input(SESSION_S, UnitV1::Millimeters, 0.01, true, None))
                .expect("begin mm");
        let refused = s
            .feed(parsed_event(SESSION_S, 2, unit_input))
            .expect("custom unit refused");
        assert!(s.is_closed());
        assert!(s.pending_service_request().is_none());
        match refused.outcome {
            StepOutcomeV1::Refused { error, terminal } => {
                assert!(terminal);
                assert_eq!(error.code, ErrorCodeV1::CustomUnitRouteExcluded);
                assert_eq!(error.diagnostic, MSG_CUSTOM_UNIT_EXCLUDED);
            }
            other => panic!("expected CustomUnitRouteExcluded, got {other:?}"),
        }
    }
}

#[test]
fn invalid_inputs_retry_at_current_prompt_without_losing_staged_tolerance() {
    let (mut s, _) = Session::begin(base_input(
        SESSION_S,
        UnitV1::Millimeters,
        0.1,
        true,
        Some(0.05),
    ))
    .expect("begin");

    // Unknown, ambiguous, placeholder non-units ("None", "Unset"), and Point retry at unit prompt.
    for (req_id, bad_input) in [
        (2, ParsedInputV1::Text("not_a_unit".to_owned())),
        (3, ParsedInputV1::Text("p".to_owned())),
        (4, ParsedInputV1::Text("None".to_owned())),
        (5, ParsedInputV1::Text("Unset".to_owned())),
        (6, ParsedInputV1::Point([1.0, 2.0, 3.0])),
    ] {
        let step = s
            .feed(parsed_event(SESSION_S, req_id, bad_input))
            .expect("invalid unit retries");
        assert!(!s.is_closed());
        assert_eq!(s.staged_tolerance(), 0.05);
        match step.outcome {
            StepOutcomeV1::AwaitInput {
                prompt:
                    FamilyPromptV1::ModelUnits {
                        staged_tolerance, ..
                    },
                diagnostic: Some(diag),
                ..
            } => {
                assert_eq!(staged_tolerance, 0.05);
                assert_eq!(diag.code, ErrorCodeV1::UnknownStandardUnit);
                assert!(diag.retryable);
            }
            other => panic!("expected retryable UnknownStandardUnit, got {other:?}"),
        }
    }

    // Valid abbreviation "ft" proceeds to ResolveStandardConversion.
    let step7 = s
        .feed(parsed_event(
            SESSION_S,
            7,
            ParsedInputV1::Text("ft".to_owned()),
        ))
        .expect("feet accepted");
    let req_id = match step7.outcome {
        StepOutcomeV1::AwaitService { request } => {
            assert_eq!(
                request.request,
                FamilyServiceRequestV1::ResolveStandardConversion {
                    from: UnitV1::Millimeters,
                    to: UnitV1::Feet,
                }
            );
            request.correlation.service_request_id
        }
        other => panic!("expected AwaitService for Feet, got {other:?}"),
    };
    let factor = resolve_standard_conversion_factor(UnitV1::Millimeters, UnitV1::Feet)
        .expect("mm->ft factor");
    assert_eq!(factor, 1.0_f64 / 304.8_f64);
    s.feed(conversion_reply_event(SESSION_S, 8, req_id, factor))
        .expect("conversion reply");

    // Invalid consent answer "maybe" stays at ScaleConsent prompt with diagnostic.
    let step9 = s
        .feed(parsed_event(
            SESSION_S,
            9,
            ParsedInputV1::Text("maybe".to_owned()),
        ))
        .expect("invalid consent retries");
    assert!(!s.is_closed());
    match step9.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::ScaleConsent { from, to, .. },
            diagnostic: Some(diag),
            ..
        } => {
            assert_eq!(from, UnitV1::Millimeters);
            assert_eq!(to, UnitV1::Feet);
            assert_eq!(diag.diagnostic, MSG_INVALID_CONSENT);
            assert!(diag.retryable);
        }
        other => panic!("expected retryable ScaleConsent diagnostic, got {other:?}"),
    }

    // Corrected "no" succeeds and preserves staged tolerance 0.05.
    let step10 = s
        .feed(parsed_event(
            SESSION_S,
            10,
            ParsedInputV1::Text("no".to_owned()),
        ))
        .expect("no consent");
    let plan = match step10.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    assert_eq!(
        plan.family,
        FamilyPlanV1::Units {
            from: UnitV1::Millimeters,
            to: UnitV1::Feet,
            absolute_tolerance: 0.05,
            scale_geometry: false,
            conversion_factor: None,
            consent: ScaleConsentRecordV1::No {
                event_request_id: 10,
            },
        }
    );
}

#[test]
fn two_independent_sessions_do_not_share_state_or_watermarks() {
    let (mut s1, _) = Session::begin(base_input(SESSION_S, UnitV1::Millimeters, 0.01, true, None))
        .expect("begin s1");
    let (mut s2, _) = Session::begin(base_input(SESSION_OTHER, UnitV1::Meters, 0.001, true, None))
        .expect("begin s2");

    // Advance s2 tolerance only; s1 stays untouched.
    s2.feed(parsed_event(
        SESSION_OTHER,
        2,
        ParsedInputV1::Family(FamilyEventV1::AbsoluteTolerance(0.005)),
    ))
    .expect("s2 tolerance");
    assert_eq!(s1.staged_tolerance(), 0.01);
    assert_eq!(s2.staged_tolerance(), 0.005);
    assert_eq!(s1.last_request_id(), 1);
    assert_eq!(s2.last_request_id(), 2);

    // Advance s1 to AwaitService (mm -> in) while s2 advances to AwaitService (m -> cm).
    let step_s1 = s1
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Family(FamilyEventV1::StandardUnit(UnitV1::Inches)),
        ))
        .expect("s1 inches");
    let q1 = match step_s1.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected s1 AwaitService, got {other:?}"),
    };
    let step_s2 = s2
        .feed(parsed_event(
            SESSION_OTHER,
            3,
            ParsedInputV1::Family(FamilyEventV1::StandardUnit(UnitV1::Centimeters)),
        ))
        .expect("s2 cm");
    let q2 = match step_s2.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected s2 AwaitService, got {other:?}"),
    };

    // Cross-session reply is rejected without mutating either session.
    let cross = s1
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation: corr(SESSION_S, 3, DOC_D, REV_R),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: SESSION_OTHER,
                    service_request_id: q2,
                    document_id: DOC_D,
                    base_revision: REV_R,
                    kind: FamilyServiceKindV1::ResolveStandardConversion,
                },
                result: FamilyServiceResultV1::StandardConversion { factor: 100.0 },
            }),
        })
        .expect_err("cross-session service reply must be refused");
    assert_eq!(cross.code, ErrorCodeV1::ReplyMismatch);
    assert_eq!(s1.last_request_id(), 2);

    // Finish both independently.
    s1.feed(conversion_reply_event(SESSION_S, 3, q1, 1.0_f64 / 25.4_f64))
        .expect("s1 reply");
    s2.feed(conversion_reply_event(SESSION_OTHER, 4, q2, 100.0))
        .expect("s2 reply");

    let p1 = match s1
        .feed(parsed_event(
            SESSION_S,
            4,
            ParsedInputV1::Family(FamilyEventV1::ScaleConsent(ScaleConsentV1::Yes)),
        ))
        .expect("s1 yes")
        .outcome
    {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected s1 Ready, got {other:?}"),
    };
    let p2 = match s2
        .feed(parsed_event(
            SESSION_OTHER,
            5,
            ParsedInputV1::Family(FamilyEventV1::ScaleConsent(ScaleConsentV1::No)),
        ))
        .expect("s2 no")
        .outcome
    {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected s2 Ready, got {other:?}"),
    };

    assert_eq!(
        p1.family,
        FamilyPlanV1::Units {
            from: UnitV1::Millimeters,
            to: UnitV1::Inches,
            absolute_tolerance: 0.01 * (1.0_f64 / 25.4_f64),
            scale_geometry: true,
            conversion_factor: Some(1.0_f64 / 25.4_f64),
            consent: ScaleConsentRecordV1::Yes {
                event_request_id: 4,
            },
        }
    );
    assert_eq!(
        p2.family,
        FamilyPlanV1::Units {
            from: UnitV1::Meters,
            to: UnitV1::Centimeters,
            absolute_tolerance: 0.005,
            scale_geometry: false,
            conversion_factor: None,
            consent: ScaleConsentRecordV1::No {
                event_request_id: 5,
            },
        }
    );
}

#[test]
fn v1_contract_controls_begin_feed_service_correlation_and_plan_validation() {
    // 1. begin with schema_version=2 returns UnsupportedVersion and no Session.
    let mut v2_begin = base_input(SESSION_S, UnitV1::Millimeters, 0.01, true, None);
    v2_begin.schema_version = 2;
    assert_eq!(
        Session::begin(v2_begin)
            .expect_err("v2 begin must fail")
            .code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Invalid begin identities, request_id != 1, nonpositive tolerance.
    let mut bad_sess = base_input(0, UnitV1::Millimeters, 0.01, true, None);
    bad_sess.correlation.session_id = 0;
    assert_eq!(
        Session::begin(bad_sess).expect_err("zero session_id").code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_doc = base_input(SESSION_S, UnitV1::Millimeters, 0.01, true, None);
    bad_doc.correlation.document_id = [0u8; 16];
    assert_eq!(
        Session::begin(bad_doc).expect_err("nil doc").code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_req = base_input(SESSION_S, UnitV1::Millimeters, 0.01, true, None);
    bad_req.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad_req).expect_err("begin req != 1").code,
        ErrorCodeV1::OutOfOrderRequest
    );

    let bad_tol_begin = base_input(SESSION_S, UnitV1::Millimeters, 0.0, true, None);
    assert_eq!(
        Session::begin(bad_tol_begin)
            .expect_err("nonpositive current_tolerance")
            .code,
        ErrorCodeV1::InvalidTolerance
    );

    // 2. Live begin session (S=41, D=[17;16], rev=7, req=1): rejected events leave
    //    exact prior state and request watermark unchanged.
    let (mut session, begin_step) =
        Session::begin(base_input(SESSION_S, UnitV1::Millimeters, 0.01, true, None))
            .expect("admit session");
    assert_eq!(begin_step.schema_version, 1);
    let snapshot_before = session.clone();

    let mut ev_v2 = parsed_event(SESSION_S, 2, ParsedInputV1::Text("in".to_owned()));
    ev_v2.schema_version = 2;
    assert_eq!(
        session.feed(ev_v2).expect_err("v2 event").code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, snapshot_before);

    let ev_wrong_doc = EventV1 {
        schema_version: 1,
        correlation: corr(SESSION_S, 2, DOC_OTHER, REV_R),
        value: EventValueV1::Parsed(ParsedInputV1::Text("in".to_owned())),
    };
    assert_eq!(
        session.feed(ev_wrong_doc).expect_err("wrong doc").code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(session, snapshot_before);

    let ev_wrong_sess = EventV1 {
        schema_version: 1,
        correlation: corr(SESSION_OTHER, 2, DOC_D, REV_R),
        value: EventValueV1::Parsed(ParsedInputV1::Text("in".to_owned())),
    };
    assert_eq!(
        session.feed(ev_wrong_sess).expect_err("wrong sess").code,
        ErrorCodeV1::InvalidIdentity
    );
    assert_eq!(session, snapshot_before);

    let ev_stale_rev = EventV1 {
        schema_version: 1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_R + 1),
        value: EventValueV1::Parsed(ParsedInputV1::Text("in".to_owned())),
    };
    assert_eq!(
        session.feed(ev_stale_rev).expect_err("stale rev").code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(session, snapshot_before);

    assert_eq!(
        session
            .feed(parsed_event(SESSION_S, 1, ParsedInputV1::Enter))
            .expect_err("duplicate req 1")
            .code,
        ErrorCodeV1::DuplicateRequest
    );
    assert_eq!(
        session
            .feed(parsed_event(SESSION_S, 3, ParsedInputV1::Enter))
            .expect_err("out of order req 3")
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(
        session
            .feed(parsed_event(
                SESSION_S,
                2,
                ParsedInputV1::Text("x".repeat(MAX_TEXT_BYTES + 1)),
            ))
            .expect_err("oversized text")
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(session, snapshot_before);

    // Unsolicited service reply during live no-service phase -> UnexpectedService without advancement.
    let unsolicited = EventV1 {
        schema_version: 1,
        correlation: corr(SESSION_S, 2, DOC_D, REV_R),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: 1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_S,
                service_request_id: 1,
                document_id: DOC_D,
                base_revision: REV_R,
                kind: FamilyServiceKindV1::UnexpectedKindControl,
            },
            result: FamilyServiceResultV1::StandardConversion { factor: 1.0 },
        }),
    };
    assert_eq!(
        session
            .feed(unsolicited)
            .expect_err("unsolicited service in no-service phase")
            .code,
        ErrorCodeV1::UnexpectedService
    );
    assert_eq!(session, snapshot_before);

    // Corrected v1 event at the same next request ID 2 must still work!
    let step2 = session
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Family(FamilyEventV1::StandardUnit(UnitV1::Inches)),
        ))
        .expect("corrected v1 event at req 2");
    let q = match step2.outcome {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let pending_snapshot = session.clone();

    // 3. Pending service request Q: reject v2 reply, wrong Q, wrong session, wrong doc,
    //    wrong revision, wrong kind, nonpositive factor, non-Cancel parsed input.
    let mut bad_reply_v2 = conversion_reply_event(SESSION_S, 3, q, 1.0 / 25.4);
    if let EventValueV1::ServiceReply(ref mut r) = bad_reply_v2.value {
        r.schema_version = 2;
    }
    assert_eq!(
        session.feed(bad_reply_v2).expect_err("reply v2").code,
        ErrorCodeV1::UnsupportedVersion
    );
    assert_eq!(session, pending_snapshot);

    assert_eq!(
        session
            .feed(conversion_reply_event(SESSION_S, 3, q + 1, 1.0 / 25.4))
            .expect_err("wrong Q")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, pending_snapshot);

    let wrong_rev_reply = EventV1 {
        schema_version: 1,
        correlation: corr(SESSION_S, 3, DOC_D, REV_R),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: 1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_S,
                service_request_id: q,
                document_id: DOC_D,
                base_revision: REV_R + 1,
                kind: FamilyServiceKindV1::ResolveStandardConversion,
            },
            result: FamilyServiceResultV1::StandardConversion { factor: 1.0 / 25.4 },
        }),
    };
    assert_eq!(
        session.feed(wrong_rev_reply).expect_err("wrong rev").code,
        ErrorCodeV1::StaleRevision
    );
    assert_eq!(session, pending_snapshot);

    let wrong_kind_reply = EventV1 {
        schema_version: 1,
        correlation: corr(SESSION_S, 3, DOC_D, REV_R),
        value: EventValueV1::ServiceReply(ServiceReplyV1 {
            schema_version: 1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION_S,
                service_request_id: q,
                document_id: DOC_D,
                base_revision: REV_R,
                kind: FamilyServiceKindV1::UnexpectedKindControl,
            },
            result: FamilyServiceResultV1::StandardConversion { factor: 1.0 / 25.4 },
        }),
    };
    assert_eq!(
        session.feed(wrong_kind_reply).expect_err("wrong kind").code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(session, pending_snapshot);

    assert_eq!(
        session
            .feed(conversion_reply_event(SESSION_S, 3, q, 0.0))
            .expect_err("zero factor")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(
        session
            .feed(conversion_reply_event(SESSION_S, 3, q, 1.0))
            .expect_err("mismatched factor 1.0 for mm->in")
            .code,
        ErrorCodeV1::ReplyMismatch
    );
    assert_eq!(
        session
            .feed(parsed_event(SESSION_S, 3, ParsedInputV1::Enter))
            .expect_err("non-Cancel parsed while pending service")
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );
    assert_eq!(session, pending_snapshot);

    // Corrected version-1 reply at request 3 succeeds once.
    session
        .feed(conversion_reply_event(SESSION_S, 3, q, 1.0_f64 / 25.4_f64))
        .expect("corrected v1 reply succeeds");
    // Duplicate reply at request 4 cannot emit a second transition/plan.
    assert_eq!(
        session
            .feed(conversion_reply_event(SESSION_S, 4, q, 1.0_f64 / 25.4_f64))
            .expect_err("duplicate service reply")
            .code,
        ErrorCodeV1::UnexpectedService
    );

    // Complete with Yes at request 4 and validate PlanV1 invariants.
    let plan = match session
        .feed(parsed_event(
            SESSION_S,
            4,
            ParsedInputV1::Family(FamilyEventV1::ScaleConsent(ScaleConsentV1::Yes)),
        ))
        .expect("Yes consent")
        .outcome
    {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    assert_eq!(plan.schema_version, 1);
    assert!(plan.validate().is_ok());

    // Closed session always returns AlreadyComplete (checked before version/correlation).
    let mut closed_v2 = parsed_event(SESSION_S, 5, ParsedInputV1::Enter);
    closed_v2.schema_version = 2;
    assert_eq!(
        session.feed(closed_v2).expect_err("closed session").code,
        ErrorCodeV1::AlreadyComplete
    );

    // PlanV1::validate rejects schema_version=2 and tampered fields.
    let mut bad_plan = plan.clone();
    bad_plan.schema_version = 2;
    assert_eq!(
        bad_plan.validate().expect_err("v2 plan").code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut bad_scale_plan = plan.clone();
    bad_scale_plan.family = FamilyPlanV1::Units {
        from: UnitV1::Millimeters,
        to: UnitV1::Inches,
        absolute_tolerance: 0.01,
        scale_geometry: true,
        conversion_factor: Some(1.0 / 25.4),
        consent: ScaleConsentRecordV1::NotNeeded,
    };
    assert_eq!(
        bad_scale_plan
            .validate()
            .expect_err("scale without consent")
            .code,
        ErrorCodeV1::UnsupportedRoute
    );

    let mut bad_consume_plan = plan.clone();
    bad_consume_plan.consume_ids = vec![[1; 16]];
    assert_eq!(
        bad_consume_plan
            .validate()
            .expect_err("non-empty consume_ids")
            .code,
        ErrorCodeV1::UnsupportedRoute
    );

    let bad_tol_plan = PlanV1 {
        family: FamilyPlanV1::Units {
            from: UnitV1::Millimeters,
            to: UnitV1::Millimeters,
            absolute_tolerance: 0.0,
            scale_geometry: false,
            conversion_factor: None,
            consent: ScaleConsentRecordV1::NotNeeded,
        },
        ..plan
    };
    assert_eq!(
        bad_tol_plan
            .validate()
            .expect_err("zero tolerance plan")
            .code,
        ErrorCodeV1::InvalidTolerance
    );

    let bad_factor_plan = PlanV1 {
        family: FamilyPlanV1::Units {
            from: UnitV1::Millimeters,
            to: UnitV1::Inches,
            absolute_tolerance: 0.01,
            scale_geometry: true,
            conversion_factor: Some(1.0),
            consent: ScaleConsentRecordV1::Yes {
                event_request_id: 4,
            },
        },
        ..bad_tol_plan.clone()
    };
    assert_eq!(
        bad_factor_plan
            .validate()
            .expect_err("wrong conversion factor plan")
            .code,
        ErrorCodeV1::UnsupportedRoute
    );

    let bad_consent_req_plan = PlanV1 {
        family: FamilyPlanV1::Units {
            from: UnitV1::Millimeters,
            to: UnitV1::Inches,
            absolute_tolerance: 0.01,
            scale_geometry: true,
            conversion_factor: Some(1.0 / 25.4),
            consent: ScaleConsentRecordV1::Yes {
                event_request_id: 2,
            },
        },
        ..bad_tol_plan
    };
    assert_eq!(
        bad_consent_req_plan
            .validate()
            .expect_err("consent request_id != plan request_id")
            .code,
        ErrorCodeV1::OutOfOrderRequest
    );

    // NamedRefusal from service closes session terminally.
    let (mut refusal_sess, _) =
        Session::begin(base_input(SESSION_S, UnitV1::Millimeters, 0.01, true, None))
            .expect("begin refusal sess");
    let q_ref = match refusal_sess
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Family(FamilyEventV1::StandardUnit(UnitV1::Inches)),
        ))
        .expect("await service")
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let refused_step = refusal_sess
        .feed(EventV1 {
            schema_version: 1,
            correlation: corr(SESSION_S, 3, DOC_D, REV_R),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: 1,
                correlation: ServiceCorrelationV1 {
                    session_id: SESSION_S,
                    service_request_id: q_ref,
                    document_id: DOC_D,
                    base_revision: REV_R,
                    kind: FamilyServiceKindV1::ResolveStandardConversion,
                },
                result: FamilyServiceResultV1::NamedRefusal {
                    error: ErrorV1 {
                        schema_version: 1,
                        code: ErrorCodeV1::UnsupportedRoute,
                        correlation: Some(corr(SESSION_S, 3, DOC_D, REV_R)),
                        field: FamilyFieldV1::ConversionFactor,
                        diagnostic: "conversion service refused request".to_owned(),
                        retryable: false,
                    },
                },
            }),
        })
        .expect("NamedRefusal outcome");
    assert!(refusal_sess.is_closed());
    assert!(matches!(
        refused_step.outcome,
        StepOutcomeV1::Refused { terminal: true, .. }
    ));
    assert_eq!(
        refusal_sess
            .feed(parsed_event(SESSION_S, 4, ParsedInputV1::Enter))
            .expect_err("closed after NamedRefusal")
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn resource_bounds_and_non_finite_values_are_enforced_at_exact_limits() {
    // 1. Exact MAX_RECORDS (65,536) in operands (32,768 operands * 2 records each) -> admitted.
    let exact_operands: Vec<OperandRefV1> = (0..(MAX_RECORDS / 2))
        .map(|i| OperandRefV1 {
            object_id: [(i as u8).max(1); 16],
            revision: 1,
            component: Some(ComponentRefV1 {
                owner_id: [(i as u8).max(1); 16],
                kind: ComponentKindV1::Edge,
                occurrence: i as u32,
                revision: 1,
            }),
        })
        .collect();
    let mut at_limit_input = base_input(SESSION_S, UnitV1::Millimeters, 0.01, false, None);
    at_limit_input.operands = exact_operands.clone();
    assert!(Session::begin(at_limit_input).is_ok());

    // 65,537 records -> LimitExceeded.
    let mut over_limit_input = base_input(SESSION_S, UnitV1::Millimeters, 0.01, false, None);
    over_limit_input.operands = exact_operands;
    over_limit_input.operands.push(OperandRefV1 {
        object_id: [5; 16],
        revision: 1,
        component: None,
    });
    assert_eq!(
        Session::begin(over_limit_input)
            .expect_err("65,537 operand records must fail")
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // 2. Exact MAX_TEXT_BYTES (16,384) admitted by envelope (retryable unknown unit);
    //    16,385 bytes rejected with LimitExceeded without advancing watermark.
    let (mut s, _) = Session::begin(base_input(SESSION_S, UnitV1::Millimeters, 0.01, true, None))
        .expect("begin");
    let at_text_limit = s
        .feed(parsed_event(
            SESSION_S,
            2,
            ParsedInputV1::Text("a".repeat(MAX_TEXT_BYTES)),
        ))
        .expect("16,384 bytes passes envelope");
    match at_text_limit.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(diag),
            ..
        } => {
            assert_eq!(diag.code, ErrorCodeV1::UnknownStandardUnit);
            assert!(diag.retryable);
            assert!(diag.diagnostic.len() <= MAX_TEXT_BYTES);
        }
        other => panic!("expected bounded retryable diagnostic, got {other:?}"),
    }
    assert_eq!(s.last_request_id(), 2);

    assert_eq!(
        s.feed(parsed_event(
            SESSION_S,
            3,
            ParsedInputV1::Text("a".repeat(MAX_TEXT_BYTES + 1)),
        ))
        .expect_err("16,385 bytes exceeds MAX_TEXT_BYTES")
        .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(s.last_request_id(), 2);

    // 3. Non-finite frame, tolerance, point, scalar, and service factor -> NonFinite.
    let mut nonfinite_frame = base_input(SESSION_S, UnitV1::Millimeters, 0.01, true, None);
    nonfinite_frame.frame = Some(CPlaneFrameV1 {
        origin: [0.0, f64::NAN, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    });
    assert_eq!(
        Session::begin(nonfinite_frame).expect_err("NaN frame").code,
        ErrorCodeV1::NonFinite
    );

    let nonfinite_tol = base_input(SESSION_S, UnitV1::Millimeters, f64::INFINITY, true, None);
    assert_eq!(
        Session::begin(nonfinite_tol)
            .expect_err("Inf current_tolerance")
            .code,
        ErrorCodeV1::NonFinite
    );

    assert_eq!(
        s.feed(parsed_event(
            SESSION_S,
            3,
            ParsedInputV1::Family(FamilyEventV1::AbsoluteTolerance(f64::NAN)),
        ))
        .expect_err("NaN tolerance event")
        .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(s.last_request_id(), 2);

    // Non-finite conversion factor in ServiceReply -> NonFinite without advancing.
    let q = match s
        .feed(parsed_event(
            SESSION_S,
            3,
            ParsedInputV1::Family(FamilyEventV1::StandardUnit(UnitV1::Inches)),
        ))
        .expect("await service")
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request.correlation.service_request_id,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(
        s.feed(conversion_reply_event(SESSION_S, 4, q, f64::INFINITY))
            .expect_err("Inf factor")
            .code,
        ErrorCodeV1::NonFinite
    );
    assert_eq!(s.last_request_id(), 3);
}
