//! Integration tests for the offline `Sweep1` / `Sweep2` V1 session (#720).
//!
//! Every expected value is a DERIVED control from the V1 contract and the
//! measured source behavior (`narwhal3d/solid_commands.py` `_SweepCmd`,
//! `Sweep1Cmd`, `Sweep2Cmd`; `native/pure_core/src/sweep_options.rs`), not a
//! claimed reference-application experiment.

use narwhal_command_core::other_commands::sweep_sessions::v1::*;

const SESSION: u64 = 41;
const DOC: [u8; 16] = [17; 16];
const REV: u64 = 7;

fn corr(session_id: u64, request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC,
        document_revision: revision,
    }
}

fn curve_fact(byte_id: u8, token: &[u8], role: OperandRoleV1) -> SweepOperandFactV1 {
    SweepOperandFactV1 {
        operand: OperandRefV1 {
            object_id: [byte_id; 16],
            revision: REV,
            component: None,
        },
        geometry_ref: ExactRefV1 {
            token: token.to_vec(),
            geometry_kind: GeometryKindV1::Curve,
            authority: ExactAuthorityV1::ExactNurbsWithRecipe,
            recipe_valid: true,
        },
        role,
        is_curve: true,
    }
}

fn edge_fact(
    byte_id: u8,
    occurrence: u32,
    token: &[u8],
    role: OperandRoleV1,
) -> SweepOperandFactV1 {
    SweepOperandFactV1 {
        operand: OperandRefV1 {
            object_id: [byte_id; 16],
            revision: REV,
            component: Some(ComponentRefV1 {
                owner_id: [byte_id; 16],
                kind: ComponentKindV1::Edge,
                occurrence,
                revision: REV,
            }),
        },
        geometry_ref: ExactRefV1 {
            token: token.to_vec(),
            geometry_kind: GeometryKindV1::Curve,
            authority: ExactAuthorityV1::OcctMasterWithRecipe,
            recipe_valid: true,
        },
        role,
        is_curve: true,
    }
}

fn surface_ref(token: &[u8]) -> ExactRefV1 {
    ExactRefV1 {
        token: token.to_vec(),
        geometry_kind: GeometryKindV1::Surface,
        authority: ExactAuthorityV1::OcctMasterWithRecipe,
        recipe_valid: true,
    }
}

fn base_input(operation: SweepOperationV1, session_id: u64) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(session_id, 1, REV),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation,
            cplane: CPlaneFrameV1::WORLD_TOP,
            options: SweepOptionsV1::default_for(operation),
            rails: Vec::new(),
            sections: Vec::new(),
        },
    }
}

fn parsed_event(session_id: u64, request_id: u64, value: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(session_id, request_id, REV),
        value: EventValueV1::Parsed(value),
    }
}

fn reply_event(session_id: u64, request_id: u64, reply: ServiceReplyV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(session_id, request_id, REV),
        value: EventValueV1::ServiceReply(reply),
    }
}

fn build_reply(request: &ServiceRequestV1, surface: ExactRefV1) -> ServiceReplyV1 {
    let FamilyServiceRequestV1::ValidateSweepAndBuild { options, .. } = &request.request;
    ServiceReplyV1 {
        schema_version: SCHEMA_VERSION,
        correlation: request.correlation,
        result: FamilyServiceResultV1::SweepBuilt {
            surface,
            option_plan: SweepOptionPlanV1 {
                rail_count: options.rail_count,
                maintain_height: options.maintain_height,
                refit_enabled: options.refit_tolerance > 0.0,
                refit_tolerance: if options.refit_tolerance > 0.0 {
                    options.refit_tolerance
                } else {
                    0.0
                },
            },
        },
    }
}

#[test]
fn descriptors_validate_and_keep_preselect_names_zero() {
    for op in [SweepOperationV1::Sweep1, SweepOperationV1::Sweep2] {
        let desc = op.descriptor();
        desc.validate().expect("sweep descriptor validates");
        assert_eq!(desc.preselect_names, 0);
        assert_eq!(desc.name, op.command_name());
    }
    assert_eq!(SweepOperationV1::Sweep1.descriptor().steps.len(), 2);
    assert_eq!(SweepOperationV1::Sweep2.descriptor().steps.len(), 3);
}

#[test]
fn sweep1_rail_then_section_emits_clear_selection_and_prevents_viewport_leak() {
    let rail_r = curve_fact(1, b"R", OperandRoleV1::Rail);
    let sec_s = curve_fact(2, b"S", OperandRoleV1::Section);

    // Preselected viewport operands in InputV1 must NOT auto-populate rails or sections.
    let mut inp = base_input(SweepOperationV1::Sweep1, SESSION);
    inp.operands = vec![rail_r.operand, sec_s.operand];
    let (mut session, step1) = Session::begin(inp).expect("Sweep1 begin succeeds");
    step1.validate().expect("step1 validates");
    assert_eq!(step1.schema_version, SCHEMA_VERSION);
    assert_eq!(step1.correlation, corr(SESSION, 1, REV));
    assert!(session.rails().is_empty());
    assert!(session.sections().is_empty());
    assert_eq!(session.options().section_count, 0);
    match &step1.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic,
            actions,
        } => {
            assert_eq!(*prompt, FamilyPromptV1::SelectRail);
            assert_eq!(prompt.text(), "Select rail:");
            assert!(diagnostic.is_none());
            assert!(actions.is_empty());
        }
        other => panic!("expected SelectRail AwaitInput, got {other:?}"),
    }

    // Simulate viewport selection holding R during rail selection.
    let mut viewport_selection = vec![rail_r.clone()];
    let step2 = session
        .feed(parsed_event(
            SESSION,
            2,
            ParsedInputV1::RailSelection(viewport_selection.clone()),
        ))
        .expect("rail R accepted");
    step2.validate().expect("step2 validates");
    match &step2.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic,
            actions,
        } => {
            assert_eq!(*prompt, FamilyPromptV1::SelectSections);
            assert_eq!(
                prompt.text(),
                "Select cross-section curves. Press Enter when done:"
            );
            assert!(diagnostic.is_none());
            // Explicit ClearSelection action must precede section collection.
            assert_eq!(actions, &[ActionV1::ClearSelection]);
            if actions.contains(&ActionV1::ClearSelection) {
                viewport_selection.clear();
            }
        }
        other => panic!("expected SelectSections with ClearSelection, got {other:?}"),
    }

    // User selects section S in the cleared viewport.
    viewport_selection.push(sec_s.clone());
    let step3 = session
        .feed(parsed_event(
            SESSION,
            3,
            ParsedInputV1::SectionSelection(viewport_selection),
        ))
        .expect("section S accepted");
    step3.validate().expect("step3 validates");
    match &step3.outcome {
        StepOutcomeV1::AwaitInput {
            prompt, diagnostic, ..
        } => {
            assert_eq!(*prompt, FamilyPromptV1::SelectSections);
            assert!(diagnostic.is_none());
        }
        other => panic!("expected SelectSections AwaitInput, got {other:?}"),
    }

    let step4 = session
        .feed(parsed_event(SESSION, 4, ParsedInputV1::ConfirmPhase))
        .expect("confirm phase emits service request");
    step4.validate().expect("step4 validates");
    let request = match &step4.outcome {
        StepOutcomeV1::AwaitService { request } => request.clone(),
        other => panic!("expected AwaitService, got {other:?}"),
    };
    assert_eq!(request.schema_version, SCHEMA_VERSION);
    assert_eq!(
        request.correlation,
        ServiceCorrelationV1 {
            session_id: SESSION,
            service_request_id: 1,
            document_id: DOC,
            base_revision: REV,
            kind: FamilyServiceKindV1::ValidateSweepAndBuild,
        }
    );
    match &request.request {
        FamilyServiceRequestV1::ValidateSweepAndBuild {
            rails,
            sections,
            style,
            options,
        } => {
            assert_eq!(rails, std::slice::from_ref(&rail_r));
            assert_eq!(sections, std::slice::from_ref(&sec_s));
            assert_eq!(*style, SweepStyleV1::Freeform);
            assert_eq!(options.rail_count, 1);
            assert_eq!(options.section_count, 1);
        }
    }

    let reply = build_reply(&request, surface_ref(b"SURF_1"));
    let step5 = session
        .feed(reply_event(SESSION, 5, reply))
        .expect("service reply emits Ready");
    step5.validate().expect("step5 validates");
    assert!(session.is_closed());
    let plan = match &step5.outcome {
        StepOutcomeV1::Ready { plan } => plan.clone(),
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("plan validates");
    assert_eq!(plan.schema_version, SCHEMA_VERSION);
    assert_eq!(plan.consume_ids, Vec::<[u8; 16]>::new());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    assert_eq!(plan.expected_operands, vec![rail_r.operand, sec_s.operand]);
    match &plan.family {
        FamilyPlanV1::Sweep {
            rails,
            sections,
            style,
            option_plan,
            surface,
        } => {
            assert_eq!(rails, &[rail_r]);
            assert_eq!(sections, &[sec_s]);
            assert_eq!(*style, SweepStyleV1::Freeform);
            assert_eq!(
                *option_plan,
                SweepOptionPlanV1 {
                    rail_count: 1,
                    maintain_height: false,
                    refit_enabled: false,
                    refit_tolerance: 0.0,
                }
            );
            assert_eq!(surface, &surface_ref(b"SURF_1"));
        }
    }
}

#[test]
fn retained_rail_in_section_selection_is_refused_with_role_leak() {
    let rail_r = curve_fact(1, b"R", OperandRoleV1::Rail);
    let rail_r_as_sec = curve_fact(1, b"R", OperandRoleV1::Section);
    let sec_s_as_rail = curve_fact(2, b"S", OperandRoleV1::Rail);
    let sec_s = curve_fact(2, b"S", OperandRoleV1::Section);

    let (mut session, _) = Session::begin(base_input(SweepOperationV1::Sweep1, SESSION)).unwrap();
    let step2 = session
        .feed(parsed_event(
            SESSION,
            2,
            ParsedInputV1::RailSelection(vec![rail_r.clone()]),
        ))
        .unwrap();
    assert!(matches!(
        &step2.outcome,
        StepOutcomeV1::AwaitInput { actions, .. } if actions == &[ActionV1::ClearSelection]
    ));

    // Even if a caller injects R into SectionSelection, Session blocks the role leak.
    let leak_same_id = session
        .feed(parsed_event(
            SESSION,
            3,
            ParsedInputV1::SectionSelection(vec![rail_r_as_sec, sec_s.clone()]),
        ))
        .unwrap();
    match &leak_same_id.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic: Some(diag),
            ..
        } => {
            assert_eq!(*prompt, FamilyPromptV1::SelectSections);
            assert_eq!(diag.code, ErrorCodeV1::RailSectionRoleLeak);
            assert!(diag.retryable);
        }
        other => panic!("expected RailSectionRoleLeak diagnostic, got {other:?}"),
    }
    assert!(session.sections().is_empty());

    // Passing a Rail-tagged curve to SectionSelection is also blocked.
    let leak_role_tag = session
        .feed(parsed_event(
            SESSION,
            4,
            ParsedInputV1::SectionSelection(vec![sec_s_as_rail]),
        ))
        .unwrap();
    assert!(matches!(
        &leak_role_tag.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::RailSectionRoleLeak,
                ..
            }),
            ..
        }
    ));
    assert!(session.sections().is_empty());

    // Passing RailSelection after rails are complete is also blocked.
    let extra_rail = session
        .feed(parsed_event(
            SESSION,
            5,
            ParsedInputV1::RailSelection(vec![curve_fact(3, b"R2", OperandRoleV1::Rail)]),
        ))
        .unwrap();
    assert!(matches!(
        &extra_rail.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::RailSectionRoleLeak,
                ..
            }),
            ..
        }
    ));
    assert_eq!(session.rails(), &[rail_r]);

    // Selecting clean section S succeeds and synchronizes options().section_count.
    let ok_sec = session
        .feed(parsed_event(
            SESSION,
            6,
            ParsedInputV1::SectionSelection(vec![sec_s.clone()]),
        ))
        .unwrap();
    assert!(matches!(
        &ok_sec.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: None,
            ..
        }
    ));
    assert_eq!(session.sections(), std::slice::from_ref(&sec_s));
    assert_eq!(session.options().section_count, 1);
}

#[test]
fn sweep2_collects_two_rails_clears_each_and_rejects_duplicate_or_stale_rails() {
    let r0 = edge_fact(10, 1, b"R0", OperandRoleV1::Rail);
    let r1 = edge_fact(10, 2, b"R1", OperandRoleV1::Rail);
    let sec = curve_fact(11, b"S", OperandRoleV1::Section);

    let (mut session, step1) =
        Session::begin(base_input(SweepOperationV1::Sweep2, SESSION)).unwrap();
    assert!(matches!(
        &step1.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectFirstRail,
            actions,
            ..
        } if actions.is_empty()
    ));

    // Empty or 2-rail selection at rail 1 retries cleanly.
    let empty = session
        .feed(parsed_event(
            SESSION,
            2,
            ParsedInputV1::RailSelection(vec![]),
        ))
        .unwrap();
    assert!(matches!(
        &empty.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectFirstRail,
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::WrongRailCount,
                retryable: true,
                ..
            }),
            ..
        }
    ));
    let two_at_once = session
        .feed(parsed_event(
            SESSION,
            3,
            ParsedInputV1::RailSelection(vec![r0.clone(), r1.clone()]),
        ))
        .unwrap();
    assert!(matches!(
        &two_at_once.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectFirstRail,
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::WrongRailCount,
                retryable: true,
                ..
            }),
            ..
        }
    ));

    // Accept R0 -> SelectSecondRail with ClearSelection.
    let got_r0 = session
        .feed(parsed_event(
            SESSION,
            4,
            ParsedInputV1::RailSelection(vec![r0.clone()]),
        ))
        .unwrap();
    match &got_r0.outcome {
        StepOutcomeV1::AwaitInput {
            prompt,
            diagnostic,
            actions,
        } => {
            assert_eq!(*prompt, FamilyPromptV1::SelectSecondRail);
            assert_eq!(prompt.text(), "Select second rail:");
            assert!(diagnostic.is_none());
            assert_eq!(actions, &[ActionV1::ClearSelection]);
        }
        other => panic!("expected SelectSecondRail with ClearSelection, got {other:?}"),
    }

    // Duplicate R0 at second rail fails before advancing or issuing exact request.
    let dup_r0 = session
        .feed(parsed_event(
            SESSION,
            5,
            ParsedInputV1::RailSelection(vec![r0.clone()]),
        ))
        .unwrap();
    assert!(matches!(
        &dup_r0.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectSecondRail,
            diagnostic: Some(ErrorV1 {
                code: ErrorCodeV1::InvalidIdentity,
                retryable: true,
                ..
            }),
            ..
        }
    ));
    assert!(session.pending_request().is_none());

    // Stale rail component revision or stale owner revision fails before exact request.
    let mut stale_comp = r1.clone();
    if let Some(comp) = stale_comp.operand.component.as_mut() {
        comp.revision = REV - 1;
    }
    let stale_err = session
        .feed(parsed_event(
            SESSION,
            6,
            ParsedInputV1::RailSelection(vec![stale_comp]),
        ))
        .unwrap_err();
    assert_eq!(stale_err.code, ErrorCodeV1::StaleRevision);
    assert_eq!(session.next_request_id(), 6);
    assert!(session.pending_request().is_none());

    // Stale owner revision against pinned snapshot of object 10 also fails at request 6.
    let mut stale_owner = r1.clone();
    stale_owner.operand.revision = REV - 1;
    if let Some(comp) = stale_owner.operand.component.as_mut() {
        comp.revision = REV - 1;
    }
    let stale_owner_err = session
        .feed(parsed_event(
            SESSION,
            6,
            ParsedInputV1::RailSelection(vec![stale_owner]),
        ))
        .unwrap_err();
    assert_eq!(stale_owner_err.code, ErrorCodeV1::StaleRevision);
    assert_eq!(session.next_request_id(), 6);

    // Valid distinct edge occurrence R1 advances to SelectSections with ClearSelection.
    let got_r1 = session
        .feed(parsed_event(
            SESSION,
            6,
            ParsedInputV1::RailSelection(vec![r1.clone()]),
        ))
        .unwrap();
    assert!(matches!(
        &got_r1.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::SelectSections,
            diagnostic: None,
            actions,
        } if actions == &[ActionV1::ClearSelection]
    ));

    // Toggle MaintainHeight=Yes and RefitRails=0.02 on Sweep2.
    session
        .feed(parsed_event(
            SESSION,
            7,
            ParsedInputV1::SupportedOptionChange(SweepOptionChangeV1::MaintainHeight(true)),
        ))
        .unwrap();
    session
        .feed(parsed_event(
            SESSION,
            8,
            ParsedInputV1::SupportedOptionChange(SweepOptionChangeV1::RefitTolerance(0.02)),
        ))
        .unwrap();
    session
        .feed(parsed_event(
            SESSION,
            9,
            ParsedInputV1::SectionSelection(vec![sec.clone()]),
        ))
        .unwrap();
    let req_step = session
        .feed(parsed_event(SESSION, 10, ParsedInputV1::ConfirmPhase))
        .unwrap();
    let request = match &req_step.outcome {
        StepOutcomeV1::AwaitService { request } => request.clone(),
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let reply = build_reply(&request, surface_ref(b"SURF_2"));
    let ready_step = session.feed(reply_event(SESSION, 11, reply)).unwrap();
    let plan = match ready_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("Sweep2 plan validates");
    match &plan.family {
        FamilyPlanV1::Sweep {
            rails,
            sections,
            option_plan,
            ..
        } => {
            assert_eq!(rails, &[r0, r1]);
            assert_eq!(sections, &[sec]);
            assert_eq!(
                *option_plan,
                SweepOptionPlanV1 {
                    rail_count: 2,
                    maintain_height: true,
                    refit_enabled: true,
                    refit_tolerance: 0.02,
                }
            );
        }
    }
}

#[test]
fn unsupported_section_counts_yield_named_refusals_not_single_section_default() {
    // 1. Sweep2 with 2 sections -> terminal UnsupportedSectionCount, no service request.
    let mut s2 = Session::begin(base_input(SweepOperationV1::Sweep2, SESSION))
        .unwrap()
        .0;
    s2.feed(parsed_event(
        SESSION,
        2,
        ParsedInputV1::RailSelection(vec![curve_fact(1, b"R0", OperandRoleV1::Rail)]),
    ))
    .unwrap();
    s2.feed(parsed_event(
        SESSION,
        3,
        ParsedInputV1::RailSelection(vec![curve_fact(2, b"R1", OperandRoleV1::Rail)]),
    ))
    .unwrap();
    s2.feed(parsed_event(
        SESSION,
        4,
        ParsedInputV1::SectionSelection(vec![
            curve_fact(3, b"S0", OperandRoleV1::Section),
            curve_fact(4, b"S1", OperandRoleV1::Section),
        ]),
    ))
    .unwrap();
    let refused2 = s2
        .feed(parsed_event(SESSION, 5, ParsedInputV1::ConfirmPhase))
        .unwrap();
    refused2.validate().expect("refusal validates");
    assert!(s2.is_closed());
    assert!(s2.pending_request().is_none());
    match &refused2.outcome {
        StepOutcomeV1::Refused { error, terminal } => {
            assert!(*terminal);
            assert_eq!(error.code, ErrorCodeV1::UnsupportedSectionCount);
            assert!(error.diagnostic.contains("2 cross-sections"));
        }
        other => panic!("expected terminal Refused, got {other:?}"),
    }

    // 2. Sweep1 Roadlike with 2 sections -> terminal UnsupportedSectionCount.
    let mut s1_road = Session::begin(base_input(SweepOperationV1::Sweep1, SESSION))
        .unwrap()
        .0;
    s1_road
        .feed(parsed_event(
            SESSION,
            2,
            ParsedInputV1::RailSelection(vec![curve_fact(1, b"R", OperandRoleV1::Rail)]),
        ))
        .unwrap();
    s1_road
        .feed(parsed_event(
            SESSION,
            3,
            ParsedInputV1::SupportedOptionChange(SweepOptionChangeV1::Style(
                SweepStyleV1::Roadlike,
            )),
        ))
        .unwrap();
    s1_road
        .feed(parsed_event(
            SESSION,
            4,
            ParsedInputV1::SectionSelection(vec![
                curve_fact(2, b"S0", OperandRoleV1::Section),
                curve_fact(3, b"S1", OperandRoleV1::Section),
            ]),
        ))
        .unwrap();
    let refused_road = s1_road
        .feed(parsed_event(SESSION, 5, ParsedInputV1::ConfirmPhase))
        .unwrap();
    assert!(s1_road.is_closed());
    assert!(matches!(
        &refused_road.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::UnsupportedSectionCount,
                ..
            },
            terminal: true,
        }
    ));

    // 3. Sweep1 Freeform with 5 sections -> terminal UnsupportedSectionCount.
    let mut s1_five = Session::begin(base_input(SweepOperationV1::Sweep1, SESSION))
        .unwrap()
        .0;
    s1_five
        .feed(parsed_event(
            SESSION,
            2,
            ParsedInputV1::RailSelection(vec![curve_fact(1, b"R", OperandRoleV1::Rail)]),
        ))
        .unwrap();
    let five_sections: Vec<SweepOperandFactV1> = (2..7u8)
        .map(|id| curve_fact(id, format!("S{id}").as_bytes(), OperandRoleV1::Section))
        .collect();
    s1_five
        .feed(parsed_event(
            SESSION,
            3,
            ParsedInputV1::SectionSelection(five_sections),
        ))
        .unwrap();
    let refused_five = s1_five
        .feed(parsed_event(SESSION, 4, ParsedInputV1::ConfirmPhase))
        .unwrap();
    assert!(s1_five.is_closed());
    assert!(matches!(
        &refused_five.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::UnsupportedSectionCount,
                ..
            },
            terminal: true,
        }
    ));

    // 4. Sweep1 Freeform with RefitRail + 2 sections -> terminal SweepOptionRefused.
    let mut s1_refit = Session::begin(base_input(SweepOperationV1::Sweep1, SESSION))
        .unwrap()
        .0;
    s1_refit
        .feed(parsed_event(
            SESSION,
            2,
            ParsedInputV1::RailSelection(vec![curve_fact(1, b"R", OperandRoleV1::Rail)]),
        ))
        .unwrap();
    s1_refit
        .feed(parsed_event(
            SESSION,
            3,
            ParsedInputV1::SupportedOptionChange(SweepOptionChangeV1::RefitTolerance(0.05)),
        ))
        .unwrap();
    s1_refit
        .feed(parsed_event(
            SESSION,
            4,
            ParsedInputV1::SectionSelection(vec![
                curve_fact(2, b"S0", OperandRoleV1::Section),
                curve_fact(3, b"S1", OperandRoleV1::Section),
            ]),
        ))
        .unwrap();
    let refused_refit = s1_refit
        .feed(parsed_event(SESSION, 5, ParsedInputV1::ConfirmPhase))
        .unwrap();
    assert!(s1_refit.is_closed());
    assert!(matches!(
        &refused_refit.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::SweepOptionRefused,
                ..
            },
            terminal: true,
        }
    ));

    // 5. Sweep1 Freeform bounded 4 whole-curve sections (no refit) succeeds.
    let mut s1_four = Session::begin(base_input(SweepOperationV1::Sweep1, SESSION))
        .unwrap()
        .0;
    s1_four
        .feed(parsed_event(
            SESSION,
            2,
            ParsedInputV1::RailSelection(vec![curve_fact(1, b"R", OperandRoleV1::Rail)]),
        ))
        .unwrap();
    let four_sections: Vec<SweepOperandFactV1> = (2..6u8)
        .map(|id| curve_fact(id, format!("S{id}").as_bytes(), OperandRoleV1::Section))
        .collect();
    s1_four
        .feed(parsed_event(
            SESSION,
            3,
            ParsedInputV1::SectionSelection(four_sections.clone()),
        ))
        .unwrap();
    let svc_step = s1_four
        .feed(parsed_event(SESSION, 4, ParsedInputV1::ConfirmPhase))
        .unwrap();
    let req = match svc_step.outcome {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService for bounded Freeform 4 sections, got {other:?}"),
    };
    let reply = build_reply(&req, surface_ref(b"FREEFORM4"));
    let ready = s1_four.feed(reply_event(SESSION, 5, reply)).unwrap();
    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("bounded 4-section plan validates");
    match &plan.family {
        FamilyPlanV1::Sweep { sections, .. } => assert_eq!(sections, &four_sections),
    }
}

#[test]
fn unsupported_and_invalid_options_refuse_by_name_without_mutating_state() {
    // At begin, sweep_options validation rejects unsupported options immediately.
    let mut closed_inp = base_input(SweepOperationV1::Sweep1, SESSION);
    closed_inp.family.options.closed_sweep = true;
    assert_eq!(
        Session::begin(closed_inp).unwrap_err().code,
        ErrorCodeV1::SweepOptionRefused
    );

    let mut point_inp = base_input(SweepOperationV1::Sweep2, SESSION);
    point_inp.family.options.has_start_point = true;
    assert_eq!(
        Session::begin(point_inp).unwrap_err().code,
        ErrorCodeV1::SweepOptionRefused
    );

    let mut mh_sweep1 = base_input(SweepOperationV1::Sweep1, SESSION);
    mh_sweep1.family.options.maintain_height = true;
    assert_eq!(
        Session::begin(mh_sweep1).unwrap_err().code,
        ErrorCodeV1::SweepOptionRefused
    );

    let mut bad_rail = base_input(SweepOperationV1::Sweep1, SESSION);
    bad_rail.family.options.rail_count = 2;
    assert_eq!(
        Session::begin(bad_rail).unwrap_err().code,
        ErrorCodeV1::WrongRailCount
    );

    // Live Sweep1: unbuilt options refuse non-terminally by name and keep options intact.
    let (mut session, _) = Session::begin(base_input(SweepOperationV1::Sweep1, SESSION)).unwrap();
    let mut next_req = 2u64;
    for opt in [
        UnsupportedSweepOptionV1::ChainEdges,
        UnsupportedSweepOptionV1::Point,
        UnsupportedSweepOptionV1::ClosedSweep,
        UnsupportedSweepOptionV1::ShapeBlending,
        UnsupportedSweepOptionV1::UntrimmedMiters,
    ] {
        let step = session
            .feed(parsed_event(
                SESSION,
                next_req,
                ParsedInputV1::SupportedOptionChange(SweepOptionChangeV1::Unsupported(opt)),
            ))
            .unwrap();
        next_req += 1;
        assert!(!session.is_closed());
        match &step.outcome {
            StepOutcomeV1::Refused { error, terminal } => {
                assert!(!*terminal);
                assert_eq!(error.code, ErrorCodeV1::UnsupportedRoute);
                assert!(error.diagnostic.contains(opt.name()));
            }
            other => panic!(
                "expected non-terminal Refused for {}, got {other:?}",
                opt.name()
            ),
        }
    }

    // MaintainHeight on Sweep1 refuses via validate_sweep_options without changing options.
    let mh_step = session
        .feed(parsed_event(
            SESSION,
            next_req,
            ParsedInputV1::SupportedOptionChange(SweepOptionChangeV1::MaintainHeight(true)),
        ))
        .unwrap();
    next_req += 1;
    assert!(matches!(
        &mh_step.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::SweepOptionRefused,
                ..
            },
            terminal: false,
        }
    ));
    assert!(!session.options().maintain_height);

    // Negative / above-max refit tolerance refuses; exact 1e6 max succeeds.
    for bad_tol in [-0.1, 1.0e6 + 1.0] {
        let bad_step = session
            .feed(parsed_event(
                SESSION,
                next_req,
                ParsedInputV1::SupportedOptionChange(SweepOptionChangeV1::RefitTolerance(bad_tol)),
            ))
            .unwrap();
        next_req += 1;
        assert!(matches!(
            &bad_step.outcome,
            StepOutcomeV1::Refused {
                error: ErrorV1 {
                    code: ErrorCodeV1::SweepOptionRefused,
                    ..
                },
                terminal: false,
            }
        ));
        assert_eq!(session.options().refit_tolerance, 0.0);
    }
    let ok_tol = session
        .feed(parsed_event(
            SESSION,
            next_req,
            ParsedInputV1::SupportedOptionChange(SweepOptionChangeV1::RefitTolerance(1.0e6)),
        ))
        .unwrap();
    next_req += 1;
    assert!(matches!(
        &ok_tol.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: None,
            ..
        }
    ));
    assert_eq!(session.options().refit_tolerance, 1.0e6);

    // Generic Select / Point / Scalar / non-option Text refuse non-terminally without leaking.
    for generic in [
        ParsedInputV1::Select(vec![OperandRefV1 {
            object_id: [99; 16],
            revision: REV,
            component: None,
        }]),
        ParsedInputV1::Point([1.0, 2.0, 3.0]),
        ParsedInputV1::Scalar(4.0),
        ParsedInputV1::Text("arbitrary_curve_name".to_owned()),
    ] {
        let s = session
            .feed(parsed_event(SESSION, next_req, generic))
            .unwrap();
        next_req += 1;
        assert!(matches!(
            &s.outcome,
            StepOutcomeV1::Refused {
                error: ErrorV1 {
                    code: ErrorCodeV1::UnsupportedRoute,
                    ..
                },
                terminal: false,
            }
        ));
    }
    assert!(session.rails().is_empty());
    assert!(session.sections().is_empty());
    assert_eq!(session.options().section_count, 0);
}

#[test]
fn two_independent_sessions_and_cancellation_isolate_state_and_watermarks() {
    let (mut s1, _) = Session::begin(base_input(SweepOperationV1::Sweep1, 41)).unwrap();
    let (mut s2, _) = Session::begin(base_input(SweepOperationV1::Sweep2, 42)).unwrap();

    let r1 = curve_fact(1, b"R1", OperandRoleV1::Rail);
    let r2_a = curve_fact(2, b"R2A", OperandRoleV1::Rail);
    let sec1 = curve_fact(3, b"S1", OperandRoleV1::Section);

    s1.feed(parsed_event(
        41,
        2,
        ParsedInputV1::RailSelection(vec![r1.clone()]),
    ))
    .unwrap();
    s2.feed(parsed_event(
        42,
        2,
        ParsedInputV1::RailSelection(vec![r2_a.clone()]),
    ))
    .unwrap();

    // Cancel s2 at SelectSecondRail; s1 must remain completely unaffected.
    let cancel_s2 = s2.feed(parsed_event(42, 3, ParsedInputV1::Cancel)).unwrap();
    assert_eq!(cancel_s2.outcome, StepOutcomeV1::Cancelled);
    assert!(s2.is_closed());
    assert_eq!(
        s2.feed(parsed_event(42, 4, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );

    assert!(!s1.is_closed());
    assert_eq!(s1.next_request_id(), 3);
    assert_eq!(s1.rails(), &[r1]);
    s1.feed(parsed_event(
        41,
        3,
        ParsedInputV1::SectionSelection(vec![sec1]),
    ))
    .unwrap();
    let svc = s1
        .feed(parsed_event(41, 4, ParsedInputV1::ConfirmPhase))
        .unwrap();
    assert!(matches!(svc.outcome, StepOutcomeV1::AwaitService { .. }));

    // Cancelling while AwaitService is pending closes cleanly without emitting a plan.
    let cancel_s1 = s1.feed(parsed_event(41, 5, ParsedInputV1::Cancel)).unwrap();
    assert_eq!(cancel_s1.outcome, StepOutcomeV1::Cancelled);
    assert!(s1.is_closed());
    assert!(s1.pending_request().is_none());
    assert_eq!(
        s1.feed(parsed_event(41, 6, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn v1_contract_controls_versions_correlation_service_replies_and_closed_behavior() {
    // 1. begin with schema_version=2 -> UnsupportedVersion and no Session.
    let mut bad_begin = base_input(SweepOperationV1::Sweep1, SESSION);
    bad_begin.schema_version = 2;
    assert_eq!(
        Session::begin(bad_begin).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut bad_req = base_input(SweepOperationV1::Sweep1, SESSION);
    bad_req.correlation.request_id = 2;
    assert_eq!(
        Session::begin(bad_req).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );

    let mut zero_sess = base_input(SweepOperationV1::Sweep1, 0);
    zero_sess.correlation.session_id = 0;
    assert_eq!(
        Session::begin(zero_sess).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut nil_doc = base_input(SweepOperationV1::Sweep1, SESSION);
    nil_doc.correlation.document_id = [0; 16];
    assert_eq!(
        Session::begin(nil_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // 2. Live session rejects bad versions, identities, stale revisions, out-of-order,
    //    duplicate, oversized text, and unsolicited service replies without advancing watermark.
    let (mut session, begin_step) =
        Session::begin(base_input(SweepOperationV1::Sweep1, SESSION)).unwrap();
    assert_eq!(begin_step.schema_version, 1);

    let mut v2_ev = parsed_event(SESSION, 2, ParsedInputV1::Cancel);
    v2_ev.schema_version = 2;
    assert_eq!(
        session.feed(v2_ev).unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    let wrong_sess = parsed_event(SESSION + 1, 2, ParsedInputV1::Cancel);
    assert_eq!(
        session.feed(wrong_sess).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut wrong_doc = parsed_event(SESSION, 2, ParsedInputV1::Cancel);
    wrong_doc.correlation.document_id = [99; 16];
    assert_eq!(
        session.feed(wrong_doc).unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut stale_rev = parsed_event(SESSION, 2, ParsedInputV1::Cancel);
    stale_rev.correlation.document_revision = REV - 1;
    assert_eq!(
        session.feed(stale_rev).unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    let dup_req = parsed_event(SESSION, 1, ParsedInputV1::Cancel);
    assert_eq!(
        session.feed(dup_req).unwrap_err().code,
        ErrorCodeV1::DuplicateRequest
    );

    let ooo_req = parsed_event(SESSION, 3, ParsedInputV1::Cancel);
    assert_eq!(
        session.feed(ooo_req).unwrap_err().code,
        ErrorCodeV1::OutOfOrderRequest
    );

    let oversized_text = parsed_event(
        SESSION,
        2,
        ParsedInputV1::Text("x".repeat(MAX_TEXT_BYTES + 1)),
    );
    assert_eq!(
        session.feed(oversized_text).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // Unsolicited NamedRefusal service reply on a live no-service phase -> UnexpectedService.
    let unsolicited = reply_event(
        SESSION,
        2,
        ServiceReplyV1 {
            schema_version: 1,
            correlation: ServiceCorrelationV1 {
                session_id: SESSION,
                service_request_id: 1,
                document_id: DOC,
                base_revision: REV,
                kind: FamilyServiceKindV1::ValidateSweepAndBuild,
            },
            result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
                error: ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    Some(corr(SESSION, 2, REV)),
                    FamilyFieldV1::Surface,
                    "unsolicited refusal",
                    false,
                ),
            }),
        },
    );
    assert_eq!(
        session.feed(unsolicited).unwrap_err().code,
        ErrorCodeV1::UnexpectedService
    );

    // Exact watermark 2 is still unused and accepts the corrected version-1 event!
    assert_eq!(session.next_request_id(), 2);
    let rail = curve_fact(1, b"R", OperandRoleV1::Rail);
    let sec = curve_fact(2, b"S", OperandRoleV1::Section);
    session
        .feed(parsed_event(
            SESSION,
            2,
            ParsedInputV1::RailSelection(vec![rail]),
        ))
        .unwrap();
    session
        .feed(parsed_event(
            SESSION,
            3,
            ParsedInputV1::SectionSelection(vec![sec]),
        ))
        .unwrap();
    let req = match session
        .feed(parsed_event(SESSION, 4, ParsedInputV1::ConfirmPhase))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };

    // 3. Pending service request Q: reject version 2, wrong Q, session, document, revision,
    //    bad surface authority/kind/recipe, and mismatched option_plan before use.
    let mut r_v2 = build_reply(&req, surface_ref(b"SURF"));
    r_v2.schema_version = 2;
    assert_eq!(
        session
            .feed(reply_event(SESSION, 5, r_v2))
            .unwrap_err()
            .code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut r_q = build_reply(&req, surface_ref(b"SURF"));
    r_q.correlation.service_request_id = 99;
    assert_eq!(
        session.feed(reply_event(SESSION, 5, r_q)).unwrap_err().code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut r_sess = build_reply(&req, surface_ref(b"SURF"));
    r_sess.correlation.session_id = SESSION + 1;
    assert_eq!(
        session
            .feed(reply_event(SESSION, 5, r_sess))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut r_doc = build_reply(&req, surface_ref(b"SURF"));
    r_doc.correlation.document_id = [88; 16];
    assert_eq!(
        session
            .feed(reply_event(SESSION, 5, r_doc))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    let mut r_rev = build_reply(&req, surface_ref(b"SURF"));
    r_rev.correlation.base_revision = REV - 1;
    assert_eq!(
        session
            .feed(reply_event(SESSION, 5, r_rev))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    // Invalid ExactRefV1 facts in reply are refused before emitting a plan.
    let bad_curve_surf = ExactRefV1 {
        token: b"BAD".to_vec(),
        geometry_kind: GeometryKindV1::Curve,
        authority: ExactAuthorityV1::OcctMasterWithRecipe,
        recipe_valid: true,
    };
    assert_eq!(
        session
            .feed(reply_event(SESSION, 5, build_reply(&req, bad_curve_surf)))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    let bad_recipe_surf = ExactRefV1 {
        token: b"BAD".to_vec(),
        geometry_kind: GeometryKindV1::Surface,
        authority: ExactAuthorityV1::OcctMasterWithRecipe,
        recipe_valid: false,
    };
    assert_eq!(
        session
            .feed(reply_event(SESSION, 5, build_reply(&req, bad_recipe_surf)))
            .unwrap_err()
            .code,
        ErrorCodeV1::ReplyMismatch
    );

    // Corrected version-1 reply succeeds once; duplicate returns AlreadyComplete.
    assert_eq!(session.next_request_id(), 5);
    assert!(session.pending_request().is_some());
    let valid_reply = build_reply(&req, surface_ref(b"SURF_OK"));
    let ready_step = session
        .feed(reply_event(SESSION, 5, valid_reply.clone()))
        .unwrap();
    let plan = match ready_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("valid plan");

    // Mutating cloned plan version to 2 makes PlanV1::validate return UnsupportedVersion.
    let mut bad_plan = plan.clone();
    bad_plan.schema_version = 2;
    assert_eq!(
        bad_plan.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Duplicate reply or any further feed on closed session returns AlreadyComplete.
    assert_eq!(
        session
            .feed(reply_event(SESSION, 6, valid_reply))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );
    let mut closed_v2 = parsed_event(SESSION, 6, ParsedInputV1::Cancel);
    closed_v2.schema_version = 2;
    assert_eq!(
        session.feed(closed_v2).unwrap_err().code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn service_named_refusal_closes_session_terminally() {
    let mut session = Session::begin(base_input(SweepOperationV1::Sweep1, SESSION))
        .unwrap()
        .0;
    session
        .feed(parsed_event(
            SESSION,
            2,
            ParsedInputV1::RailSelection(vec![curve_fact(1, b"R", OperandRoleV1::Rail)]),
        ))
        .unwrap();
    session
        .feed(parsed_event(
            SESSION,
            3,
            ParsedInputV1::SectionSelection(vec![curve_fact(2, b"S", OperandRoleV1::Section)]),
        ))
        .unwrap();
    let req = match session
        .feed(parsed_event(SESSION, 4, ParsedInputV1::ConfirmPhase))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };

    let refusal_reply = ServiceReplyV1 {
        schema_version: 1,
        correlation: req.correlation,
        result: FamilyServiceResultV1::NamedRefusal(NamedRefusal {
            error: ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                Some(corr(SESSION, 5, REV)),
                FamilyFieldV1::Surface,
                "Sweep1: exact sweep refused: degenerate section",
                false,
            ),
        }),
    };
    let step = session
        .feed(reply_event(SESSION, 5, refusal_reply))
        .unwrap();
    assert!(session.is_closed());
    assert!(matches!(
        &step.outcome,
        StepOutcomeV1::Refused {
            terminal: true,
            error: ErrorV1 {
                code: ErrorCodeV1::UnsupportedRoute,
                ..
            },
        }
    ));
    assert_eq!(
        session
            .feed(parsed_event(SESSION, 6, ParsedInputV1::Cancel))
            .unwrap_err()
            .code,
        ErrorCodeV1::AlreadyComplete
    );
}

#[test]
fn resource_bounds_and_nonfinite_inputs_enforce_exact_limits() {
    // 1. MAX_RECORDS (65,536) exact bound admission and 65,537 rejection in InputV1.operands.
    let mut exact_records = base_input(SweepOperationV1::Sweep1, SESSION);
    exact_records.operands = (0..MAX_RECORDS)
        .map(|i| OperandRefV1 {
            object_id: {
                let mut id = [0u8; 16];
                id[..8].copy_from_slice(&(i as u64 + 1).to_le_bytes());
                id
            },
            revision: REV,
            component: None,
        })
        .collect();
    let (mut rec_session, _) =
        Session::begin(exact_records.clone()).expect("65,536 operand records admitted");
    assert_eq!(rec_session.next_request_id(), 2);

    let mut over_records = exact_records;
    over_records.operands.push(OperandRefV1 {
        object_id: [0xFF; 16],
        revision: REV,
        component: None,
    });
    assert_eq!(
        Session::begin(over_records).unwrap_err().code,
        ErrorCodeV1::LimitExceeded
    );

    // Select with 65,536 operands passes envelope bound -> UnsupportedRoute; 65,537 -> LimitExceeded.
    let max_select: Vec<OperandRefV1> = (0..MAX_RECORDS)
        .map(|i| OperandRefV1 {
            object_id: {
                let mut id = [0u8; 16];
                id[..8].copy_from_slice(&(i as u64 + 1).to_le_bytes());
                id
            },
            revision: REV,
            component: None,
        })
        .collect();
    let max_step = rec_session
        .feed(parsed_event(
            SESSION,
            2,
            ParsedInputV1::Select(max_select.clone()),
        ))
        .unwrap();
    assert!(matches!(
        &max_step.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::UnsupportedRoute,
                ..
            },
            terminal: false,
        }
    ));
    assert_eq!(rec_session.next_request_id(), 3);

    let mut over_select = max_select;
    over_select.push(OperandRefV1 {
        object_id: [0xFE; 16],
        revision: REV,
        component: None,
    });
    assert_eq!(
        rec_session
            .feed(parsed_event(SESSION, 3, ParsedInputV1::Select(over_select)))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(rec_session.next_request_id(), 3);

    // The 65,536-operand snapshot session still has capacity to complete a rail + section sweep.
    rec_session
        .feed(parsed_event(
            SESSION,
            3,
            ParsedInputV1::RailSelection(vec![curve_fact(1, b"R", OperandRoleV1::Rail)]),
        ))
        .unwrap();
    rec_session
        .feed(parsed_event(
            SESSION,
            4,
            ParsedInputV1::SectionSelection(vec![curve_fact(2, b"S", OperandRoleV1::Section)]),
        ))
        .unwrap();
    assert!(matches!(
        rec_session
            .feed(parsed_event(SESSION, 5, ParsedInputV1::ConfirmPhase))
            .unwrap()
            .outcome,
        StepOutcomeV1::AwaitService { .. }
    ));

    // 2. MAX_TEXT_BYTES (16,384) exact bound vs 16,385 rejection.
    let (mut text_sess, _) = Session::begin(base_input(SweepOperationV1::Sweep1, SESSION)).unwrap();
    let exact_text = text_sess
        .feed(parsed_event(
            SESSION,
            2,
            ParsedInputV1::Text("a".repeat(MAX_TEXT_BYTES)),
        ))
        .unwrap();
    assert!(matches!(
        &exact_text.outcome,
        StepOutcomeV1::Refused {
            error: ErrorV1 {
                code: ErrorCodeV1::UnsupportedRoute,
                ..
            },
            terminal: false,
        }
    ));
    assert_eq!(text_sess.next_request_id(), 3);
    assert_eq!(
        text_sess
            .feed(parsed_event(
                SESSION,
                3,
                ParsedInputV1::Text("a".repeat(MAX_TEXT_BYTES + 1)),
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(text_sess.next_request_id(), 3);

    // 3. MAX_PAYLOAD_BYTES (33,554,432) exact bound vs +1 rejection and output-token reservation.
    let (mut pay_sess, _) = Session::begin(base_input(SweepOperationV1::Sweep1, SESSION)).unwrap();
    let half = MAX_PAYLOAD_BYTES / 2;
    let r_big = curve_fact(1, &vec![b'R'; half], OperandRoleV1::Rail);
    let s_too_big = curve_fact(2, &vec![b'S'; half + 1], OperandRoleV1::Section);
    let s_exact = curve_fact(2, &vec![b'S'; half], OperandRoleV1::Section);
    pay_sess
        .feed(parsed_event(
            SESSION,
            2,
            ParsedInputV1::RailSelection(vec![r_big]),
        ))
        .unwrap();
    assert_eq!(
        pay_sess
            .feed(parsed_event(
                SESSION,
                3,
                ParsedInputV1::SectionSelection(vec![s_too_big]),
            ))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );
    assert_eq!(pay_sess.next_request_id(), 3);
    pay_sess
        .feed(parsed_event(
            SESSION,
            3,
            ParsedInputV1::SectionSelection(vec![s_exact]),
        ))
        .unwrap();
    assert_eq!(pay_sess.next_request_id(), 4);
    // Confirming at MAX_PAYLOAD_BYTES input tokens reserves 1 byte for the output token -> LimitExceeded.
    assert_eq!(
        pay_sess
            .feed(parsed_event(SESSION, 4, ParsedInputV1::ConfirmPhase))
            .unwrap_err()
            .code,
        ErrorCodeV1::LimitExceeded
    );

    // 1 byte of headroom allows a 1-byte surface token to complete Ready.
    let (mut pay_room, _) = Session::begin(base_input(SweepOperationV1::Sweep1, SESSION)).unwrap();
    pay_room
        .feed(parsed_event(
            SESSION,
            2,
            ParsedInputV1::RailSelection(vec![curve_fact(
                1,
                &vec![b'R'; half],
                OperandRoleV1::Rail,
            )]),
        ))
        .unwrap();
    pay_room
        .feed(parsed_event(
            SESSION,
            3,
            ParsedInputV1::SectionSelection(vec![curve_fact(
                2,
                &vec![b'S'; half - 1],
                OperandRoleV1::Section,
            )]),
        ))
        .unwrap();
    let pay_req = match pay_room
        .feed(parsed_event(SESSION, 4, ParsedInputV1::ConfirmPhase))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService with 1-byte headroom, got {other:?}"),
    };
    assert!(matches!(
        pay_room
            .feed(reply_event(
                SESSION,
                5,
                build_reply(&pay_req, surface_ref(b"X")),
            ))
            .unwrap()
            .outcome,
        StepOutcomeV1::Ready { .. }
    ));

    // 4. NonFinite checks at begin and feed leave watermark intact.
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut nf_inp = base_input(SweepOperationV1::Sweep1, SESSION);
        nf_inp.family.options.refit_tolerance = bad;
        assert_eq!(
            Session::begin(nf_inp).unwrap_err().code,
            ErrorCodeV1::NonFinite
        );

        let mut nf_cplane = base_input(SweepOperationV1::Sweep1, SESSION);
        nf_cplane.family.cplane.origin[0] = bad;
        assert_eq!(
            Session::begin(nf_cplane).unwrap_err().code,
            ErrorCodeV1::NonFinite
        );

        assert_eq!(
            text_sess
                .feed(parsed_event(
                    SESSION,
                    3,
                    ParsedInputV1::Point([bad, 0.0, 0.0])
                ))
                .unwrap_err()
                .code,
            ErrorCodeV1::NonFinite
        );
        assert_eq!(
            text_sess
                .feed(parsed_event(SESSION, 3, ParsedInputV1::Scalar(bad)))
                .unwrap_err()
                .code,
            ErrorCodeV1::NonFinite
        );
        assert_eq!(
            text_sess
                .feed(parsed_event(
                    SESSION,
                    3,
                    ParsedInputV1::SupportedOptionChange(SweepOptionChangeV1::RefitTolerance(bad)),
                ))
                .unwrap_err()
                .code,
            ErrorCodeV1::NonFinite
        );
        assert_eq!(text_sess.next_request_id(), 3);
    }

    // CurveFrameFactsV1 validation.
    let valid_curve_facts = CurveFrameFactsV1 {
        curve: OperandRefV1 {
            object_id: [1; 16],
            revision: REV,
            component: None,
        },
        point: [0.0, 0.0, 0.0],
        tangent: [1.0, 0.0, 0.0],
    };
    valid_curve_facts
        .validate()
        .expect("finite curve facts validate");
    let bad_curve_facts = CurveFrameFactsV1 {
        tangent: [f64::NAN, 0.0, 0.0],
        ..valid_curve_facts
    };
    assert_eq!(
        bad_curve_facts.validate().unwrap_err().code,
        ErrorCodeV1::NonFinite
    );
}

#[test]
fn rail_to_section_clear_selection_prevents_retained_rail_in_sections() {
    let rail_r = curve_fact(1, b"R", OperandRoleV1::Rail);
    let sec_s = curve_fact(2, b"S", OperandRoleV1::Section);

    let (mut session, _) = Session::begin(base_input(SweepOperationV1::Sweep1, SESSION)).unwrap();
    let mut viewport_selection = vec![rail_r.clone()];
    let step2 = session
        .feed(parsed_event(
            SESSION,
            2,
            ParsedInputV1::RailSelection(viewport_selection.clone()),
        ))
        .unwrap();
    if let StepOutcomeV1::AwaitInput { actions, .. } = &step2.outcome {
        if actions.contains(&ActionV1::ClearSelection) {
            viewport_selection.clear();
        }
    }
    // Retained items in viewport_selection after rail phase now carry Section role
    // when re-read as section picks unless ClearSelection emptied the viewport.
    let mut section_picks: Vec<SweepOperandFactV1> = viewport_selection
        .into_iter()
        .map(|mut item| {
            item.role = OperandRoleV1::Section;
            item
        })
        .collect();
    section_picks.push(sec_s.clone());
    session
        .feed(parsed_event(
            SESSION,
            3,
            ParsedInputV1::SectionSelection(section_picks),
        ))
        .unwrap();
    assert_eq!(session.sections(), std::slice::from_ref(&sec_s));
    let req = match session
        .feed(parsed_event(SESSION, 4, ParsedInputV1::ConfirmPhase))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let reply = build_reply(&req, surface_ref(b"SURF_CLEAR"));
    let plan = match session
        .feed(reply_event(SESSION, 5, reply))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    match &plan.family {
        FamilyPlanV1::Sweep {
            rails, sections, ..
        } => {
            assert_eq!(rails, &[rail_r]);
            assert_eq!(sections, &[sec_s]);
        }
    }
}

#[test]
fn plan_and_envelope_validation_rejects_corrupted_invariants() {
    let rail_r = curve_fact(1, b"R", OperandRoleV1::Rail);
    let sec_s = curve_fact(2, b"S", OperandRoleV1::Section);
    let (mut session, _) = Session::begin(base_input(SweepOperationV1::Sweep1, SESSION)).unwrap();
    session
        .feed(parsed_event(
            SESSION,
            2,
            ParsedInputV1::RailSelection(vec![rail_r.clone()]),
        ))
        .unwrap();
    session
        .feed(parsed_event(
            SESSION,
            3,
            ParsedInputV1::SectionSelection(vec![sec_s.clone()]),
        ))
        .unwrap();
    let req = match session
        .feed(parsed_event(SESSION, 4, ParsedInputV1::ConfirmPhase))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    req.validate().expect("valid service request");
    let reply = build_reply(&req, surface_ref(b"SURF_PLAN"));
    reply.validate().expect("valid service reply");
    let plan = match session
        .feed(reply_event(SESSION, 5, reply))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("valid plan");

    let mut non_empty_consume = plan.clone();
    non_empty_consume.consume_ids = vec![[1; 16]];
    assert_eq!(
        non_empty_consume.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut bad_history = plan.clone();
    bad_history.history_intent = HistoryIntentV1::NoNewRecord;
    assert_eq!(
        bad_history.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    let mut leaked_plan = plan.clone();
    let FamilyPlanV1::Sweep { sections, .. } = &mut leaked_plan.family;
    *sections = vec![SweepOperandFactV1 {
        role: OperandRoleV1::Section,
        ..rail_r.clone()
    }];
    leaked_plan.expected_operands = vec![rail_r.operand, rail_r.operand];
    assert_eq!(
        leaked_plan.validate().unwrap_err().code,
        ErrorCodeV1::RailSectionRoleLeak
    );

    let mut mh_sweep1_plan = plan.clone();
    let FamilyPlanV1::Sweep { option_plan, .. } = &mut mh_sweep1_plan.family;
    option_plan.maintain_height = true;
    assert_eq!(
        mh_sweep1_plan.validate().unwrap_err().code,
        ErrorCodeV1::SweepOptionRefused
    );

    let mut bad_surface_plan = plan.clone();
    let FamilyPlanV1::Sweep { surface, .. } = &mut bad_surface_plan.family;
    surface.token.clear();
    assert_eq!(
        bad_surface_plan.validate().unwrap_err().code,
        ErrorCodeV1::InvalidIdentity
    );

    // Standalone request & plan validators reject conflicting source revisions across roles,
    // future revisions, multi-section refit, and multi-section edge components.
    let mut cross_rev_req = req.clone();
    let mut rail_rev6 = edge_fact(10, 1, b"E1", OperandRoleV1::Rail);
    rail_rev6.operand.revision = REV - 1;
    if let Some(c) = rail_rev6.operand.component.as_mut() {
        c.revision = REV - 1;
    }
    let sec_rev7 = edge_fact(10, 1, b"E1", OperandRoleV1::Section);
    cross_rev_req.request = FamilyServiceRequestV1::ValidateSweepAndBuild {
        rails: vec![rail_rev6],
        sections: vec![sec_rev7],
        style: SweepStyleV1::Freeform,
        options: SweepOptionsV1::default_for(SweepOperationV1::Sweep1),
    };
    assert_eq!(
        cross_rev_req.validate().unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    let mut future_plan = plan.clone();
    let FamilyPlanV1::Sweep { rails, .. } = &mut future_plan.family;
    rails[0].operand.revision = REV + 1;
    future_plan.expected_operands[0].revision = REV + 1;
    assert_eq!(
        future_plan.validate().unwrap_err().code,
        ErrorCodeV1::StaleRevision
    );

    let mut multi_refit_req = req.clone();
    multi_refit_req.request = FamilyServiceRequestV1::ValidateSweepAndBuild {
        rails: vec![curve_fact(1, b"R", OperandRoleV1::Rail)],
        sections: vec![
            curve_fact(2, b"S0", OperandRoleV1::Section),
            curve_fact(3, b"S1", OperandRoleV1::Section),
        ],
        style: SweepStyleV1::Freeform,
        options: SweepOptionsV1 {
            section_count: 2,
            refit_tolerance: 0.05,
            ..SweepOptionsV1::default_for(SweepOperationV1::Sweep1)
        },
    };
    assert_eq!(
        multi_refit_req.validate().unwrap_err().code,
        ErrorCodeV1::SweepOptionRefused
    );

    let mut multi_comp_req = req;
    multi_comp_req.request = FamilyServiceRequestV1::ValidateSweepAndBuild {
        rails: vec![edge_fact(10, 1, b"E1", OperandRoleV1::Rail)],
        sections: vec![
            curve_fact(2, b"S0", OperandRoleV1::Section),
            curve_fact(3, b"S1", OperandRoleV1::Section),
        ],
        style: SweepStyleV1::Freeform,
        options: SweepOptionsV1 {
            section_count: 2,
            ..SweepOptionsV1::default_for(SweepOperationV1::Sweep1)
        },
    };
    assert_eq!(
        multi_comp_req.validate().unwrap_err().code,
        ErrorCodeV1::UnsupportedRoute
    );
}

#[test]
fn sweep1_roadlike_style_propagates_to_service_request_and_plan() {
    let rail_r = curve_fact(1, b"R", OperandRoleV1::Rail);
    let sec_s = curve_fact(2, b"S", OperandRoleV1::Section);

    let (mut session, _) = Session::begin(base_input(SweepOperationV1::Sweep1, SESSION)).unwrap();
    session
        .feed(parsed_event(
            SESSION,
            2,
            ParsedInputV1::SupportedOptionChange(SweepOptionChangeV1::Style(
                SweepStyleV1::Roadlike,
            )),
        ))
        .unwrap();
    session
        .feed(parsed_event(
            SESSION,
            3,
            ParsedInputV1::RailSelection(vec![rail_r]),
        ))
        .unwrap();
    session
        .feed(parsed_event(
            SESSION,
            4,
            ParsedInputV1::SectionSelection(vec![sec_s]),
        ))
        .unwrap();
    let req = match session
        .feed(parsed_event(SESSION, 5, ParsedInputV1::ConfirmPhase))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::AwaitService { request } => request,
        other => panic!("expected AwaitService, got {other:?}"),
    };
    let FamilyServiceRequestV1::ValidateSweepAndBuild { style, .. } = &req.request;
    assert_eq!(*style, SweepStyleV1::Roadlike);

    let reply = build_reply(&req, surface_ref(b"SURF_ROAD"));
    let plan = match session
        .feed(reply_event(SESSION, 6, reply))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    plan.validate().expect("Roadlike plan validates");
    let FamilyPlanV1::Sweep { style, .. } = &plan.family;
    assert_eq!(*style, SweepStyleV1::Roadlike);
}
