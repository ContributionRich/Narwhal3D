use narwhal_command_core::other_commands::mode_swaps::v1::{
    CPlaneFrameV1, ComponentKindV1, ComponentRefV1, CorrelationV1, DocumentObjectFactV1,
    ErrorCodeV1, EventV1, EventValueV1, FamilyInputV1, FamilyNoChangeV1, FamilyPlanV1,
    FamilyServiceKindV1, FamilyServiceResultV1, HistoryIntentV1, InputV1, ModePatchV1,
    ModeSwapOperationV1, ObjectIdV1, ObjectModeV1, OperandRefV1, ParsedInputV1, PlanV1,
    ServiceCorrelationV1, ServiceReplyV1, Session, StepOutcomeV1, MAX_AGGREGATE_PAYLOAD_BYTES,
    MAX_OUTPUT_INSTANCES, MAX_RECORDS, MAX_TEXT_BYTES, SCHEMA_VERSION,
};

const DOC_D: [u8; 16] = [17u8; 16];
const DOC_E: [u8; 16] = [18u8; 16];

const ID_A: ObjectIdV1 = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0A,
];
const ID_B: ObjectIdV1 = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0B,
];
const ID_C: ObjectIdV1 = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0C,
];

fn corr(session_id: u64, request_id: u64, document_id: [u8; 16], revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id,
        document_revision: revision,
    }
}

fn abc_objects_same_name() -> Vec<DocumentObjectFactV1> {
    vec![
        DocumentObjectFactV1 {
            id: ID_A,
            mode: ObjectModeV1::Normal,
            display_name: "DuplicateDisplayName".to_string(),
        },
        DocumentObjectFactV1 {
            id: ID_B,
            mode: ObjectModeV1::Hidden,
            display_name: "DuplicateDisplayName".to_string(),
        },
        DocumentObjectFactV1 {
            id: ID_C,
            mode: ObjectModeV1::Locked,
            display_name: "DuplicateDisplayName".to_string(),
        },
    ]
}

fn apply_patches_to_snapshot(
    objects: &[DocumentObjectFactV1],
    patches: &[ModePatchV1],
) -> Vec<DocumentObjectFactV1> {
    objects
        .iter()
        .map(|obj| {
            let mut next = obj.clone();
            if let Some(patch) = patches.iter().find(|p| p.id == obj.id) {
                assert_eq!(
                    obj.mode, patch.expected_old_mode,
                    "patch expected_old_mode must match immutable snapshot"
                );
                next.mode = patch.new_mode;
            }
            next
        })
        .collect()
}

fn make_id(index: usize) -> ObjectIdV1 {
    let mut id = [0u8; 16];
    let n = (index as u64) + 1;
    id[8..16].copy_from_slice(&n.to_be_bytes());
    id
}

#[test]
fn hide_swap_abc_identical_names_excludes_locked_and_is_involution() {
    let initial = abc_objects_same_name();
    let c = corr(41, 1, DOC_D, 7);
    let input = InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: c,
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: initial.clone(),
        },
    };

    let (session, step) = Session::begin(input).expect("valid HideSwap begin");
    assert!(session.is_closed());
    assert_eq!(session.correlation(), c);
    assert_eq!(session.last_accepted_request_id(), 1);
    assert_eq!(session.operation(), ModeSwapOperationV1::HideSwap);
    assert_eq!(step.schema_version, SCHEMA_VERSION);
    assert_eq!(step.correlation, c);

    let StepOutcomeV1::Ready { plan } = step.outcome else {
        panic!("expected Ready outcome, got {:?}", step.outcome);
    };
    assert_eq!(plan.schema_version, SCHEMA_VERSION);
    assert_eq!(plan.correlation, c);
    assert!(plan.expected_operands.is_empty());
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    plan.validate().expect("emitted plan must validate");

    let FamilyPlanV1::ModeSwap { operation, patches } = &plan.family;
    assert_eq!(*operation, ModeSwapOperationV1::HideSwap);
    let patch_ids: Vec<ObjectIdV1> = patches.iter().map(|p| p.id).collect();
    assert_eq!(
        patch_ids,
        vec![ID_A, ID_B],
        "HideSwap must patch [A, B] and exclude Locked C"
    );
    assert_eq!(
        patches,
        &vec![
            ModePatchV1 {
                id: ID_A,
                expected_old_mode: ObjectModeV1::Normal,
                new_mode: ObjectModeV1::Hidden,
            },
            ModePatchV1 {
                id: ID_B,
                expected_old_mode: ObjectModeV1::Hidden,
                new_mode: ObjectModeV1::Normal,
            },
        ]
    );

    // Apply HideSwap a second time and confirm exact recovery of the original ID/mode table.
    let after_first = apply_patches_to_snapshot(&initial, patches);
    assert_eq!(
        after_first
            .iter()
            .map(|o| (o.id, o.mode))
            .collect::<Vec<_>>(),
        vec![
            (ID_A, ObjectModeV1::Hidden),
            (ID_B, ObjectModeV1::Normal),
            (ID_C, ObjectModeV1::Locked),
        ]
    );

    let (_, step2) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(42, 1, DOC_D, 8),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: after_first.clone(),
        },
    })
    .expect("second HideSwap begin");
    let StepOutcomeV1::Ready { plan: plan2 } = step2.outcome else {
        panic!("expected Ready on second HideSwap");
    };
    let FamilyPlanV1::ModeSwap {
        patches: patches2, ..
    } = &plan2.family;
    let after_second = apply_patches_to_snapshot(&after_first, patches2);
    assert_eq!(after_second, initial);
}

#[test]
fn lock_swap_abc_identical_names_excludes_hidden_and_is_involution() {
    let initial = abc_objects_same_name();
    let c = corr(41, 1, DOC_D, 7);
    let input = InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: c,
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::LockSwap,
            objects: initial.clone(),
        },
    };

    let (session, step) = Session::begin(input).expect("valid LockSwap begin");
    assert!(session.is_closed());
    assert_eq!(step.schema_version, SCHEMA_VERSION);

    let StepOutcomeV1::Ready { plan } = step.outcome else {
        panic!("expected Ready outcome, got {:?}", step.outcome);
    };
    assert_eq!(plan.schema_version, SCHEMA_VERSION);
    assert!(plan.consume_ids.is_empty());
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    plan.validate()
        .expect("emitted LockSwap plan must validate");

    let FamilyPlanV1::ModeSwap { operation, patches } = &plan.family;
    assert_eq!(*operation, ModeSwapOperationV1::LockSwap);
    let patch_ids: Vec<ObjectIdV1> = patches.iter().map(|p| p.id).collect();
    assert_eq!(
        patch_ids,
        vec![ID_A, ID_C],
        "LockSwap must patch [A, C] and exclude Hidden B"
    );
    assert_eq!(
        patches,
        &vec![
            ModePatchV1 {
                id: ID_A,
                expected_old_mode: ObjectModeV1::Normal,
                new_mode: ObjectModeV1::Locked,
            },
            ModePatchV1 {
                id: ID_C,
                expected_old_mode: ObjectModeV1::Locked,
                new_mode: ObjectModeV1::Normal,
            },
        ]
    );

    // Apply LockSwap a second time and confirm exact recovery of the original ID/mode table.
    let after_first = apply_patches_to_snapshot(&initial, patches);
    assert_eq!(
        after_first
            .iter()
            .map(|o| (o.id, o.mode))
            .collect::<Vec<_>>(),
        vec![
            (ID_A, ObjectModeV1::Locked),
            (ID_B, ObjectModeV1::Hidden),
            (ID_C, ObjectModeV1::Normal),
        ]
    );

    let (_, step2) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(42, 1, DOC_D, 8),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::LockSwap,
            objects: after_first.clone(),
        },
    })
    .expect("second LockSwap begin");
    let StepOutcomeV1::Ready { plan: plan2 } = step2.outcome else {
        panic!("expected Ready on second LockSwap");
    };
    let FamilyPlanV1::ModeSwap {
        patches: patches2, ..
    } = &plan2.family;
    let after_second = apply_patches_to_snapshot(&after_first, patches2);
    assert_eq!(after_second, initial);
}

#[test]
fn zero_eligible_objects_produces_no_change_and_no_plan() {
    // HideSwap with only Locked objects -> NoChange
    let (s_hide, step_hide) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 1, DOC_D, 7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: vec![DocumentObjectFactV1 {
                id: ID_C,
                mode: ObjectModeV1::Locked,
                display_name: "OnlyLocked".to_string(),
            }],
        },
    })
    .expect("HideSwap with only locked objects");
    assert!(s_hide.is_closed());
    assert_eq!(
        step_hide.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NoVisibleOrHiddenObjects
        }
    );
    assert_eq!(
        FamilyNoChangeV1::NoVisibleOrHiddenObjects.message(),
        "No visible or hidden objects to swap."
    );

    // LockSwap with only Hidden objects -> NoChange
    let (s_lock, step_lock) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(42, 1, DOC_D, 7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::LockSwap,
            objects: vec![DocumentObjectFactV1 {
                id: ID_B,
                mode: ObjectModeV1::Hidden,
                display_name: "OnlyHidden".to_string(),
            }],
        },
    })
    .expect("LockSwap with only hidden objects");
    assert!(s_lock.is_closed());
    assert_eq!(
        step_lock.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NoUnlockedOrLockedObjects
        }
    );
    assert_eq!(
        FamilyNoChangeV1::NoUnlockedOrLockedObjects.message(),
        "No unlocked or locked objects to swap."
    );

    // Empty document -> NoChange
    let (_, step_empty) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(43, 1, DOC_D, 7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: Vec::new(),
        },
    })
    .expect("empty HideSwap");
    assert_eq!(
        step_empty.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NoVisibleOrHiddenObjects
        }
    );
}

#[test]
fn two_independent_sessions_and_closed_session_refusals() {
    let c1 = corr(41, 1, DOC_D, 7);
    let c2 = corr(42, 1, DOC_E, 9);

    let (mut s1, step1) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: c1,
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: abc_objects_same_name(),
        },
    })
    .expect("session 1 begin");
    let (mut s2, step2) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: c2,
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::LockSwap,
            objects: abc_objects_same_name(),
        },
    })
    .expect("session 2 begin");

    assert_eq!(s1.correlation(), c1);
    assert_eq!(s2.correlation(), c2);
    assert_ne!(step1.outcome, step2.outcome);

    // Closed session rejects Cancel, Enter, unsolicited service reply, stale revision,
    // and version 2 with AlreadyComplete without advancing watermark or repeating Ready.
    let cancel_err = s1
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(41, 2, DOC_D, 7),
            value: EventValueV1::Parsed(ParsedInputV1::Cancel),
        })
        .expect_err("closed session must reject Cancel");
    assert_eq!(cancel_err.schema_version, SCHEMA_VERSION);
    assert_eq!(cancel_err.code, ErrorCodeV1::AlreadyComplete);
    assert_eq!(s1.last_accepted_request_id(), 1);

    let unsolicited_service_err = s1
        .feed(EventV1 {
            schema_version: SCHEMA_VERSION,
            correlation: corr(41, 2, DOC_D, 7),
            value: EventValueV1::ServiceReply(ServiceReplyV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: 41,
                    service_request_id: 1,
                    document_id: DOC_D,
                    base_revision: 7,
                    kind: FamilyServiceKindV1::NoService,
                },
                result: FamilyServiceResultV1::Unsolicited,
            }),
        })
        .expect_err("closed session must reject unsolicited service reply");
    assert_eq!(unsolicited_service_err.code, ErrorCodeV1::AlreadyComplete);
    assert_eq!(s1.last_accepted_request_id(), 1);

    let stale_err = s2
        .feed(EventV1 {
            schema_version: 2,
            correlation: corr(42, 2, DOC_E, 8),
            value: EventValueV1::Parsed(ParsedInputV1::Enter),
        })
        .expect_err("closed session is checked first");
    assert_eq!(stale_err.code, ErrorCodeV1::AlreadyComplete);
    assert_eq!(s2.last_accepted_request_id(), 1);
}

#[test]
fn v1_contract_controls_begin_validation_and_retry() {
    // schema_version = 2 -> UnsupportedVersion and no Session
    let err_v2 = Session::begin(InputV1 {
        schema_version: 2,
        correlation: corr(41, 1, DOC_D, 7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: abc_objects_same_name(),
        },
    })
    .expect_err("schema_version 2 must be refused");
    assert_eq!(err_v2.schema_version, SCHEMA_VERSION);
    assert_eq!(err_v2.code, ErrorCodeV1::UnsupportedVersion);

    // Zero session_id, nil document_id, zero request_id, out-of-order request_id
    let err_session = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(0, 1, DOC_D, 7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: abc_objects_same_name(),
        },
    })
    .expect_err("session_id 0 must be refused");
    assert_eq!(err_session.code, ErrorCodeV1::InvalidIdentity);

    let err_doc = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 1, [0u8; 16], 7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: abc_objects_same_name(),
        },
    })
    .expect_err("nil document_id must be refused");
    assert_eq!(err_doc.code, ErrorCodeV1::InvalidIdentity);

    let err_req = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 2, DOC_D, 7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: abc_objects_same_name(),
        },
    })
    .expect_err("begin request_id != 1 must be refused");
    assert_eq!(err_req.code, ErrorCodeV1::OutOfOrderRequest);

    // Non-finite CPlaneFrameV1 (NaN and Infinity) -> NonFinite
    let err_nan = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 1, DOC_D, 7),
        operands: Vec::new(),
        frame: Some(CPlaneFrameV1 {
            origin: [f64::NAN, 0.0, 0.0],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        }),
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: abc_objects_same_name(),
        },
    })
    .expect_err("NaN frame must be refused");
    assert_eq!(err_nan.code, ErrorCodeV1::NonFinite);

    let err_inf = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 1, DOC_D, 7),
        operands: Vec::new(),
        frame: Some(CPlaneFrameV1 {
            origin: [0.0, 0.0, 0.0],
            x_axis: [f64::INFINITY, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        }),
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: abc_objects_same_name(),
        },
    })
    .expect_err("infinite frame must be refused");
    assert_eq!(err_inf.code, ErrorCodeV1::NonFinite);

    // Duplicate object ID -> InvalidIdentity
    let err_dup = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 1, DOC_D, 7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: vec![
                DocumentObjectFactV1 {
                    id: ID_A,
                    mode: ObjectModeV1::Normal,
                    display_name: "First".to_string(),
                },
                DocumentObjectFactV1 {
                    id: ID_A,
                    mode: ObjectModeV1::Hidden,
                    display_name: "Second".to_string(),
                },
            ],
        },
    })
    .expect_err("duplicate object ID must be refused");
    assert_eq!(err_dup.code, ErrorCodeV1::InvalidIdentity);

    // Nil object ID -> InvalidIdentity
    let err_nil = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 1, DOC_D, 7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: vec![DocumentObjectFactV1 {
                id: [0u8; 16],
                mode: ObjectModeV1::Normal,
                display_name: "Nil".to_string(),
            }],
        },
    })
    .expect_err("nil object ID must be refused");
    assert_eq!(err_nil.code, ErrorCodeV1::InvalidIdentity);

    // Nil component owner ID in operands -> InvalidIdentity
    let err_comp = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 1, DOC_D, 7),
        operands: vec![OperandRefV1 {
            object_id: ID_A,
            revision: 7,
            component: Some(ComponentRefV1 {
                owner_id: [0u8; 16],
                kind: ComponentKindV1::Face,
                occurrence: 0,
                revision: 7,
            }),
        }],
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: abc_objects_same_name(),
        },
    })
    .expect_err("nil component owner_id must be refused");
    assert_eq!(err_comp.code, ErrorCodeV1::InvalidIdentity);

    // Retrying with corrected valid V1 input succeeds cleanly.
    let (_, step_ok) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 1, DOC_D, 7),
        operands: Vec::new(),
        frame: Some(CPlaneFrameV1 {
            origin: [0.0, 0.0, 0.0],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        }),
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: abc_objects_same_name(),
        },
    })
    .expect("corrected retry must succeed");
    assert!(matches!(step_ok.outcome, StepOutcomeV1::Ready { .. }));
}

#[test]
fn plan_v1_validate_catches_version_and_invariant_violations() {
    let (_, step) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 1, DOC_D, 7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: abc_objects_same_name(),
        },
    })
    .expect("valid HideSwap begin");
    let StepOutcomeV1::Ready { plan } = step.outcome else {
        panic!("expected Ready");
    };
    plan.validate().expect("original plan must validate");

    // Mutating schema_version to 2 -> UnsupportedVersion
    let mut bad_version = plan.clone();
    bad_version.schema_version = 2;
    assert_eq!(
        bad_version.validate().expect_err("version 2").code,
        ErrorCodeV1::UnsupportedVersion
    );

    // Non-empty consume_ids -> InvalidIdentity
    let mut bad_consume = plan.clone();
    bad_consume.consume_ids.push(ID_A);
    assert_eq!(
        bad_consume
            .validate()
            .expect_err("non-empty consume_ids")
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    // Wrong history_intent -> InvalidIdentity
    let mut bad_history = plan.clone();
    bad_history.history_intent = HistoryIntentV1::NoNewRecord;
    assert_eq!(
        bad_history
            .validate()
            .expect_err("wrong history_intent")
            .code,
        ErrorCodeV1::InvalidIdentity
    );

    // Empty patches -> InvalidIdentity
    let mut empty_patches = plan.clone();
    empty_patches.family = FamilyPlanV1::ModeSwap {
        operation: ModeSwapOperationV1::HideSwap,
        patches: Vec::new(),
    };
    assert_eq!(
        empty_patches.validate().expect_err("empty patches").code,
        ErrorCodeV1::InvalidIdentity
    );

    // No-op patch (expected_old_mode == new_mode) -> InvalidIdentity
    let mut noop_patch = plan.clone();
    noop_patch.family = FamilyPlanV1::ModeSwap {
        operation: ModeSwapOperationV1::HideSwap,
        patches: vec![ModePatchV1 {
            id: ID_A,
            expected_old_mode: ObjectModeV1::Normal,
            new_mode: ObjectModeV1::Normal,
        }],
    };
    assert_eq!(
        noop_patch.validate().expect_err("no-op patch").code,
        ErrorCodeV1::InvalidIdentity
    );

    // Duplicate patch ID -> InvalidIdentity
    let mut dup_patch = plan.clone();
    dup_patch.family = FamilyPlanV1::ModeSwap {
        operation: ModeSwapOperationV1::HideSwap,
        patches: vec![
            ModePatchV1 {
                id: ID_A,
                expected_old_mode: ObjectModeV1::Normal,
                new_mode: ObjectModeV1::Hidden,
            },
            ModePatchV1 {
                id: ID_A,
                expected_old_mode: ObjectModeV1::Hidden,
                new_mode: ObjectModeV1::Normal,
            },
        ],
    };
    assert_eq!(
        dup_patch.validate().expect_err("duplicate patch ID").code,
        ErrorCodeV1::InvalidIdentity
    );

    // Output instance bound + 1 -> LimitExceeded
    let too_many_patches: Vec<ModePatchV1> = (0..=MAX_OUTPUT_INSTANCES)
        .map(|i| ModePatchV1 {
            id: make_id(i),
            expected_old_mode: ObjectModeV1::Normal,
            new_mode: ObjectModeV1::Hidden,
        })
        .collect();
    let over_limit_plan = PlanV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 1, DOC_D, 7),
        expected_operands: Vec::new(),
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::ModeSwap {
            operation: ModeSwapOperationV1::HideSwap,
            patches: too_many_patches,
        },
    };
    assert_eq!(
        over_limit_plan
            .validate()
            .expect_err("patches > MAX_OUTPUT_INSTANCES")
            .code,
        ErrorCodeV1::LimitExceeded
    );
}

#[test]
fn plan_v1_validate_rejects_invalid_mode_transitions_for_both_operations() {
    let make_plan = |operation: ModeSwapOperationV1, patch: ModePatchV1| PlanV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 1, DOC_D, 7),
        expected_operands: Vec::new(),
        consume_ids: Vec::new(),
        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
        family: FamilyPlanV1::ModeSwap {
            operation,
            patches: vec![patch],
        },
    };

    // Valid literal transitions for both operations.
    for (op, old_mode, new_mode) in [
        (
            ModeSwapOperationV1::HideSwap,
            ObjectModeV1::Normal,
            ObjectModeV1::Hidden,
        ),
        (
            ModeSwapOperationV1::HideSwap,
            ObjectModeV1::Hidden,
            ObjectModeV1::Normal,
        ),
        (
            ModeSwapOperationV1::LockSwap,
            ObjectModeV1::Normal,
            ObjectModeV1::Locked,
        ),
        (
            ModeSwapOperationV1::LockSwap,
            ObjectModeV1::Locked,
            ObjectModeV1::Normal,
        ),
    ] {
        make_plan(
            op,
            ModePatchV1 {
                id: ID_A,
                expected_old_mode: old_mode,
                new_mode,
            },
        )
        .validate()
        .expect("valid transition must validate");
    }

    // Invalid HideSwap transitions: excluded Locked mode and wrong Locked destination.
    for (id, old_mode, new_mode, label) in [
        (
            [1u8; 16],
            ObjectModeV1::Locked,
            ObjectModeV1::Hidden,
            "HideSwap excluded Locked -> Hidden",
        ),
        (
            ID_C,
            ObjectModeV1::Locked,
            ObjectModeV1::Normal,
            "HideSwap excluded Locked -> Normal",
        ),
        (
            ID_C,
            ObjectModeV1::Locked,
            ObjectModeV1::Locked,
            "HideSwap excluded Locked -> Locked",
        ),
        (
            ID_A,
            ObjectModeV1::Normal,
            ObjectModeV1::Locked,
            "HideSwap wrong destination Normal -> Locked",
        ),
        (
            ID_B,
            ObjectModeV1::Hidden,
            ObjectModeV1::Locked,
            "HideSwap wrong destination Hidden -> Locked",
        ),
        (
            ID_B,
            ObjectModeV1::Hidden,
            ObjectModeV1::Hidden,
            "HideSwap no-op Hidden -> Hidden",
        ),
    ] {
        let err = make_plan(
            ModeSwapOperationV1::HideSwap,
            ModePatchV1 {
                id,
                expected_old_mode: old_mode,
                new_mode,
            },
        )
        .validate()
        .expect_err(label);
        assert_eq!(err.code, ErrorCodeV1::InvalidIdentity, "{label}");
    }

    // Invalid LockSwap transitions: excluded Hidden mode and wrong Hidden destination.
    for (id, old_mode, new_mode, label) in [
        (
            [1u8; 16],
            ObjectModeV1::Hidden,
            ObjectModeV1::Locked,
            "LockSwap excluded Hidden -> Locked",
        ),
        (
            ID_B,
            ObjectModeV1::Hidden,
            ObjectModeV1::Normal,
            "LockSwap excluded Hidden -> Normal",
        ),
        (
            ID_B,
            ObjectModeV1::Hidden,
            ObjectModeV1::Hidden,
            "LockSwap excluded Hidden -> Hidden",
        ),
        (
            ID_A,
            ObjectModeV1::Normal,
            ObjectModeV1::Hidden,
            "LockSwap wrong destination Normal -> Hidden",
        ),
        (
            ID_C,
            ObjectModeV1::Locked,
            ObjectModeV1::Hidden,
            "LockSwap wrong destination Locked -> Hidden",
        ),
        (
            ID_C,
            ObjectModeV1::Locked,
            ObjectModeV1::Locked,
            "LockSwap no-op Locked -> Locked",
        ),
    ] {
        let err = make_plan(
            ModeSwapOperationV1::LockSwap,
            ModePatchV1 {
                id,
                expected_old_mode: old_mode,
                new_mode,
            },
        )
        .validate()
        .expect_err(label);
        assert_eq!(err.code, ErrorCodeV1::InvalidIdentity, "{label}");
    }
}

#[test]
fn resource_bounds_exact_admission_and_plus_one_rejection() {
    // 1. Exact record bound (MAX_RECORDS = 65_536) succeeds, MAX_RECORDS + 1 fails.
    let mut exact_objects: Vec<DocumentObjectFactV1> = (0..MAX_RECORDS)
        .map(|i| DocumentObjectFactV1 {
            id: make_id(i),
            mode: if i % 2 == 0 {
                ObjectModeV1::Normal
            } else {
                ObjectModeV1::Hidden
            },
            display_name: String::new(),
        })
        .collect();

    let (_, step_exact) = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 1, DOC_D, 7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: exact_objects.clone(),
        },
    })
    .expect("exact MAX_RECORDS must be admitted");
    let StepOutcomeV1::Ready { plan } = step_exact.outcome else {
        panic!("expected Ready at exact MAX_RECORDS");
    };
    let FamilyPlanV1::ModeSwap { patches, .. } = &plan.family;
    assert_eq!(patches.len(), MAX_RECORDS);
    plan.validate()
        .expect("exact MAX_RECORDS plan must validate");

    exact_objects.push(DocumentObjectFactV1 {
        id: make_id(MAX_RECORDS),
        mode: ObjectModeV1::Normal,
        display_name: String::new(),
    });
    let err_over_records = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 1, DOC_D, 7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: exact_objects,
        },
    })
    .expect_err("MAX_RECORDS + 1 must be rejected");
    assert_eq!(err_over_records.code, ErrorCodeV1::LimitExceeded);

    // 2. Exact single text field bound (MAX_TEXT_BYTES = 16_384) succeeds, +1 fails.
    let exact_name = "x".repeat(MAX_TEXT_BYTES);
    Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 1, DOC_D, 7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: vec![DocumentObjectFactV1 {
                id: ID_A,
                mode: ObjectModeV1::Normal,
                display_name: exact_name,
            }],
        },
    })
    .expect("exact MAX_TEXT_BYTES must be admitted");

    let over_name = "x".repeat(MAX_TEXT_BYTES + 1);
    let err_over_text = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 1, DOC_D, 7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: vec![DocumentObjectFactV1 {
                id: ID_A,
                mode: ObjectModeV1::Normal,
                display_name: over_name,
            }],
        },
    })
    .expect_err("MAX_TEXT_BYTES + 1 must be rejected");
    assert_eq!(err_over_text.code, ErrorCodeV1::LimitExceeded);

    // 3. Exact aggregate payload bound (MAX_AGGREGATE_PAYLOAD_BYTES = 33_554_432 = 2048 * 16384)
    // succeeds, +1 byte fails.
    let full_chunk = "a".repeat(MAX_TEXT_BYTES);
    let chunks = MAX_AGGREGATE_PAYLOAD_BYTES / MAX_TEXT_BYTES;
    assert_eq!(chunks * MAX_TEXT_BYTES, MAX_AGGREGATE_PAYLOAD_BYTES);

    let mut exact_payload_objects: Vec<DocumentObjectFactV1> = (0..chunks)
        .map(|i| DocumentObjectFactV1 {
            id: make_id(i),
            mode: ObjectModeV1::Locked,
            display_name: full_chunk.clone(),
        })
        .collect();
    Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 1, DOC_D, 7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: exact_payload_objects.clone(),
        },
    })
    .expect("exact MAX_AGGREGATE_PAYLOAD_BYTES must be admitted");

    exact_payload_objects.push(DocumentObjectFactV1 {
        id: make_id(chunks),
        mode: ObjectModeV1::Locked,
        display_name: "b".to_string(),
    });
    let err_over_agg = Session::begin(InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(41, 1, DOC_D, 7),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            operation: ModeSwapOperationV1::HideSwap,
            objects: exact_payload_objects,
        },
    })
    .expect_err("MAX_AGGREGATE_PAYLOAD_BYTES + 1 must be rejected");
    assert_eq!(err_over_agg.code, ErrorCodeV1::LimitExceeded);
}
