//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for `other_commands::text_annotation::v1` (Issue #964).

use narwhal_command_core::other_commands::text_annotation::v1::*;

const SESSION: u64 = 964;
const DOC: [u8; 16] = [42; 16];
const REV: u64 = 3;

fn corr(session_id: u64, request_id: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id,
        request_id,
        document_id: DOC,
        document_revision: REV,
    }
}

fn begin_input(mode: TextCommandModeV1, options: TextOptionsV1) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, 1),
        operands: Vec::new(),
        frame: None,
        family: FamilyInputV1 {
            mode,
            cplane: CPlaneFrameV1::WORLD_TOP,
            options,
        },
    }
}

fn event(request_id: u64, parsed: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(SESSION, request_id),
        value: EventValueV1::Parsed(parsed),
    }
}

#[test]
fn interactive_multiline_a_newline_b_and_height_override_commits_single_undo() {
    let opts = TextOptionsV1 {
        style: TextStyle {
            name: "Annotation".to_owned(),
            default_height: 2.5,
            default_font: PACKAGED_DEFAULT_FONT.to_owned(),
            line_spacing_factor: 1.25,
        },
        ..Default::default()
    };

    let (mut session, begin_step) =
        Session::begin(begin_input(TextCommandModeV1::Interactive, opts)).expect("begin");
    assert_eq!(session.prompt(), Some(FamilyPromptV1::TextContent));
    assert!(matches!(
        begin_step.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::TextContent,
            diagnostic: None,
            ..
        }
    ));

    // Set height override to "5 mm" in Millimeters -> cap_height 5.0.
    let step2 = session
        .feed(event(
            2,
            ParsedInputV1::SetOption(TextOptionChangeV1::HeightSpec("5 mm".to_owned())),
        ))
        .expect("set height 5 mm");
    assert_eq!(session.prompt(), Some(FamilyPromptV1::TextContent));
    assert!(matches!(
        step2.outcome,
        StepOutcomeV1::AwaitInput {
            diagnostic: None,
            ..
        }
    ));

    // Set mask and frame.
    let mask = TextMask {
        enabled: true,
        margin: 0.75,
        color: MaskColor::Rgba([240, 240, 240, 255]),
        border: true,
    };
    session
        .feed(event(
            3,
            ParsedInputV1::SetOption(TextOptionChangeV1::Mask(mask)),
        ))
        .expect("set mask");
    session
        .feed(event(
            4,
            ParsedInputV1::SetOption(TextOptionChangeV1::Frame(TextFrame::Rectangle)),
        ))
        .expect("set frame");

    // Enter multi-line text 'A\nB'.
    let step5 = session
        .feed(event(5, ParsedInputV1::Text("A\nB".to_owned())))
        .expect("enter text");
    assert_eq!(session.prompt(), Some(FamilyPromptV1::Location));
    assert!(matches!(
        step5.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::Location,
            diagnostic: None,
            ..
        }
    ));

    // Pick location point in active CPlane.
    let step6 = session
        .feed(event(6, ParsedInputV1::Point([10.0, 20.0, 0.0])))
        .expect("pick location");
    assert!(session.is_closed());
    let plan = match step6.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    assert_eq!(
        plan.history_intent,
        HistoryIntentV1::ExistingSingleRecordOnApply
    );
    let FamilyPlanV1::CreateTextAnnotation {
        annotation,
        producer,
        ..
    } = &plan.family;
    assert_eq!(*producer, TextProducerV1::StructuredTextEntity);
    assert!(annotation.is_structured_text_entity());
    assert_eq!(annotation.lines.len(), 2);
    assert_eq!(annotation.lines, vec!["A".to_owned(), "B".to_owned()]);
    assert!((annotation.cap_height - 5.0).abs() < 1e-12);
    assert_eq!(annotation.to_dxf_entity().exploded_curves, 0);
    assert_eq!(annotation.to_pdf_entity().exploded_curves, 0);

    // Apply in single undo transaction, verify Undo removes it and Redo restores it.
    let mut doc = OfflineTextDocumentV1::new();
    doc.apply_plan(&plan).expect("apply plan");
    assert_eq!(doc.annotations().len(), 1);
    assert_eq!(doc.undo_depth(), 1);

    assert!(doc.undo());
    assert_eq!(doc.annotations().len(), 0);
    assert_eq!(doc.redo_depth(), 1);

    assert!(doc.redo());
    assert_eq!(doc.annotations().len(), 1);
}

#[test]
fn scriptable_dash_text_unescapes_quotes_newlines_and_braces() {
    let (mut session, _) = Session::begin(begin_input(
        TextCommandModeV1::Scriptable,
        TextOptionsV1::default(),
    ))
    .expect("begin scriptable");

    let step2 = session
        .feed(event(
            2,
            ParsedInputV1::Text(r#""Hello \"World\"\n\{Note\}""#.to_owned()),
        ))
        .expect("scriptable text");
    assert_eq!(session.prompt(), Some(FamilyPromptV1::Location));
    assert!(matches!(
        step2.outcome,
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::Location,
            ..
        }
    ));

    let step3 = session
        .feed(event(3, ParsedInputV1::Location([0.0, 0.0, 0.0])))
        .expect("location");
    let plan = match step3.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    let FamilyPlanV1::CreateTextAnnotation { annotation, .. } = &plan.family;
    assert_eq!(
        annotation.lines,
        vec!["Hello \"World\"".to_owned(), "{Note}".to_owned()]
    );
}

#[test]
fn missing_font_triggers_packaged_fallback_and_reports_diagnostic() {
    let opts = TextOptionsV1 {
        font: "Missing Studio Font".to_owned(),
        ..Default::default()
    };
    let (mut session, begin_step) =
        Session::begin(begin_input(TextCommandModeV1::Interactive, opts)).expect("begin");

    match &begin_step.outcome {
        StepOutcomeV1::AwaitInput { notice, .. } => {
            let msg = notice.as_deref().expect("begin notice reports fallback");
            assert!(msg.contains("Missing Studio Font"));
            assert!(msg.contains(PACKAGED_DEFAULT_FONT));
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }

    session
        .feed(event(2, ParsedInputV1::Text("Note".to_owned())))
        .expect("text");
    let step3 = session
        .feed(event(3, ParsedInputV1::Point([1.0, 2.0, 0.0])))
        .expect("point");
    let plan = match step3.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    let FamilyPlanV1::CreateTextAnnotation {
        annotation,
        diagnostics,
        ..
    } = &plan.family;
    assert!(annotation.font_resolution.used_fallback);
    assert_eq!(
        annotation.font_resolution.resolved_font,
        PACKAGED_DEFAULT_FONT
    );
    assert_eq!(diagnostics.len(), 1);
    assert!(diagnostics[0].contains("Missing Studio Font"));
}

#[test]
fn save_reopen_roundtrip_keeps_text_style_height_font_mask_and_frame_intact() {
    let opts = TextOptionsV1 {
        style: TextStyle {
            name: "TitleBlock".to_owned(),
            default_height: 3.0,
            default_font: "Ubuntu Light".to_owned(),
            line_spacing_factor: 1.5,
        },
        height_override: Some(5.0),
        font: "Missing Custom Font".to_owned(),
        mask: TextMask {
            enabled: true,
            margin: 1.25,
            color: MaskColor::Rgba([20, 30, 40, 220]),
            border: true,
        },
        frame: TextFrame::Capsule,
        ..Default::default()
    };

    let (mut session, _) =
        Session::begin(begin_input(TextCommandModeV1::Interactive, opts)).expect("begin");
    let step = session
        .feed(event(
            2,
            ParsedInputV1::DialogSubmit {
                text: "A\nB".to_owned(),
                location: [3.0, 4.0, 5.0],
            },
        ))
        .expect("dialog submit");
    let plan = match step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };

    let mut doc = OfflineTextDocumentV1::new();
    doc.apply_plan(&plan).expect("apply plan");
    let wire = doc.save_wire().expect("save wire");
    let reopened = OfflineTextDocumentV1::load_wire(&wire).expect("load wire");
    assert_eq!(reopened.annotations(), doc.annotations());

    let restored = &reopened.annotations()[0];
    assert_eq!(restored.lines, vec!["A".to_owned(), "B".to_owned()]);
    assert_eq!(restored.style.name, "TitleBlock");
    assert_eq!(restored.height_override, Some(5.0));
    assert!((restored.cap_height - 5.0).abs() < 1e-12);
    assert_eq!(
        restored.font_resolution.requested_font,
        "Missing Custom Font"
    );
    assert_eq!(
        restored.font_resolution.resolved_font,
        PACKAGED_DEFAULT_FONT
    );
    assert!(restored.font_resolution.used_fallback);
    assert!(restored.mask.enabled);
    assert_eq!(restored.mask.margin, 1.25);
    assert!(restored.mask.border);
    assert_eq!(restored.frame, TextFrame::Capsule);
}

#[test]
fn cancel_at_any_prompt_leaves_document_unchanged_and_persists_options() {
    let mut doc = OfflineTextDocumentV1::new();

    // Cancel at TextContent prompt after modifying options.
    let (mut session1, _) = Session::begin(begin_input(
        TextCommandModeV1::Interactive,
        TextOptionsV1::default(),
    ))
    .expect("begin 1");
    session1
        .feed(event(
            2,
            ParsedInputV1::SetOption(TextOptionChangeV1::HeightOverride(Some(6.5))),
        ))
        .expect("set height");
    session1
        .feed(event(
            3,
            ParsedInputV1::SetOption(TextOptionChangeV1::Frame(TextFrame::Capsule)),
        ))
        .expect("set frame");
    let cancel1 = session1
        .feed(event(4, ParsedInputV1::Cancel))
        .expect("cancel at text prompt");
    assert!(matches!(cancel1.outcome, StepOutcomeV1::Cancelled));
    assert!(session1.is_closed());
    assert_eq!(doc.annotations().len(), 0);
    assert_eq!(doc.undo_depth(), 0);

    // Next session inherits persisted options and cancels at Location prompt.
    let persisted = session1.into_persisted_options();
    assert_eq!(persisted.height_override, Some(6.5));
    assert_eq!(persisted.frame, TextFrame::Capsule);

    let (mut session2, _) =
        Session::begin(begin_input(TextCommandModeV1::Interactive, persisted)).expect("begin 2");
    session2
        .feed(event(2, ParsedInputV1::Text("Draft".to_owned())))
        .expect("enter text");
    assert_eq!(session2.prompt(), Some(FamilyPromptV1::Location));
    let cancel2 = session2
        .feed(event(3, ParsedInputV1::Cancel))
        .expect("cancel at location prompt");
    assert!(matches!(cancel2.outcome, StepOutcomeV1::Cancelled));
    assert!(session2.is_closed());
    assert_eq!(doc.annotations().len(), 0);
    assert_eq!(doc.undo_depth(), 0);

    // Persisted options still survive into a third session that commits.
    let (mut session3, _) = Session::begin(begin_input(
        TextCommandModeV1::Interactive,
        session2.into_persisted_options(),
    ))
    .expect("begin 3");
    session3
        .feed(event(2, ParsedInputV1::Text("Final".to_owned())))
        .expect("text");
    let ready = session3
        .feed(event(3, ParsedInputV1::Point([0.0, 0.0, 0.0])))
        .expect("point");
    let plan = match ready.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };
    doc.apply_plan(&plan).expect("apply");
    assert_eq!(doc.annotations().len(), 1);
    assert!((doc.annotations()[0].cap_height - 6.5).abs() < 1e-12);
    assert_eq!(doc.annotations()[0].frame, TextFrame::Capsule);
}

#[test]
fn invalid_and_degenerate_inputs_return_structured_errors_without_panicking() {
    // Non-finite CPlane at begin
    let mut bad_plane_input = begin_input(TextCommandModeV1::Interactive, TextOptionsV1::default());
    bad_plane_input.family.cplane.origin = [f64::NAN, 0.0, 0.0];
    assert_eq!(
        Session::begin(bad_plane_input).unwrap_err().code,
        ErrorCodeV1::NonFinite
    );

    // Collinear/degenerate CPlane at begin
    let mut col_plane = begin_input(TextCommandModeV1::Interactive, TextOptionsV1::default());
    col_plane.family.cplane.y_axis = [1.0, 0.0, 0.0];
    assert_eq!(
        Session::begin(col_plane).unwrap_err().code,
        ErrorCodeV1::InvalidPlane
    );

    // Non-positive height override at begin
    let bad_opts = TextOptionsV1 {
        height_override: Some(-1.0),
        ..Default::default()
    };
    assert_eq!(
        Session::begin(begin_input(TextCommandModeV1::Interactive, bad_opts))
            .unwrap_err()
            .code,
        ErrorCodeV1::InvalidHeight
    );

    // Retryable invalid height spec and non-finite location during live session
    let (mut session, _) = Session::begin(begin_input(
        TextCommandModeV1::Interactive,
        TextOptionsV1::default(),
    ))
    .expect("begin");

    let bad_spec = session
        .feed(event(
            2,
            ParsedInputV1::SetOption(TextOptionChangeV1::HeightSpec("0 mm".to_owned())),
        ))
        .expect("retryable invalid height");
    match bad_spec.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::InvalidHeight);
            assert!(err.retryable);
        }
        other => panic!("expected retryable AwaitInput, got {other:?}"),
    }

    // Non-finite point leaves session and watermark untouched.
    let err_nan = session
        .feed(event(3, ParsedInputV1::Point([f64::INFINITY, 0.0, 0.0])))
        .unwrap_err();
    assert_eq!(err_nan.code, ErrorCodeV1::NonFinite);

    // Watermark did not advance, so request_id 3 is still expected.
    session
        .feed(event(3, ParsedInputV1::Text("Recovered".to_owned())))
        .expect("request 3 still accepted after rejected non-finite event");
}

#[test]
fn coderabbit_regressions_separator_line_count_actions_and_plan_tamper() {
    // 1. Prompt-specific actions and immediate line-count validation.
    let (mut session, begin_step) = Session::begin(begin_input(
        TextCommandModeV1::Interactive,
        TextOptionsV1::default(),
    ))
    .expect("begin");
    match &begin_step.outcome {
        StepOutcomeV1::AwaitInput { actions, .. } => {
            assert_eq!(
                actions,
                &vec![ActionV1::EnterText, ActionV1::EditOptions, ActionV1::Cancel]
            );
        }
        other => panic!("expected AwaitInput, got {other:?}"),
    }

    let too_many_lines = format!("A{}", "\nB".repeat(4096));
    let retry_lines = session
        .feed(event(2, ParsedInputV1::Text(too_many_lines)))
        .expect("retryable line-count error");
    assert_eq!(session.prompt(), Some(FamilyPromptV1::TextContent));
    match retry_lines.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            actions,
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::LimitExceeded);
            assert_eq!(err.field, FamilyFieldV1::Text);
            assert_eq!(
                actions,
                vec![ActionV1::EnterText, ActionV1::EditOptions, ActionV1::Cancel]
            );
        }
        other => panic!("expected retryable AwaitInput, got {other:?}"),
    }

    // Non-finite line spacing maps to FamilyFieldV1::Style.
    let bad_style = TextStyle {
        name: "Bad".to_owned(),
        default_height: 2.5,
        default_font: PACKAGED_DEFAULT_FONT.to_owned(),
        line_spacing_factor: f64::NAN,
    };
    let style_step = session
        .feed(event(
            3,
            ParsedInputV1::SetOption(TextOptionChangeV1::Style(bad_style)),
        ))
        .expect("retryable style error");
    match style_step.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::NonFinite);
            assert_eq!(err.field, FamilyFieldV1::Style);
        }
        other => panic!("expected retryable style error, got {other:?}"),
    }

    // Advancing to Location updates advertised actions.
    let loc_step = session
        .feed(event(
            4,
            ParsedInputV1::Text("---TEXT_ENTITY---".to_owned()),
        ))
        .expect("text");
    match &loc_step.outcome {
        StepOutcomeV1::AwaitInput {
            prompt: FamilyPromptV1::Location,
            actions,
            ..
        } => {
            assert_eq!(
                actions,
                &vec![
                    ActionV1::PickLocation,
                    ActionV1::EditOptions,
                    ActionV1::Cancel
                ]
            );
        }
        other => panic!("expected Location prompt, got {other:?}"),
    }
    let ready1 = session
        .feed(event(5, ParsedInputV1::Point([0.0, 0.0, 0.0])))
        .expect("point");
    let mut plan1 = match ready1.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready, got {other:?}"),
    };

    // 2. PlanV1::validate rejects NaN cap_height or tampered world_corners.
    let mut doc = OfflineTextDocumentV1::new();
    let mut tampered = plan1.clone();
    match &mut tampered.family {
        FamilyPlanV1::CreateTextAnnotation { annotation, .. } => {
            annotation.cap_height = f64::NAN;
        }
    }
    assert!(tampered.validate().is_err());

    match &mut plan1.family {
        FamilyPlanV1::CreateTextAnnotation { annotation, .. } => {
            annotation.layout.world_corners[0][0] += 5.0;
        }
    }
    assert!(plan1.validate().is_err());

    // Restore valid plan1 and add a second annotation, testing multi-entry save/reopen
    // when the first annotation's text literally equals the separator marker.
    let (mut s_a, _) = Session::begin(begin_input(
        TextCommandModeV1::Interactive,
        TextOptionsV1::default(),
    ))
    .unwrap();
    let p_a = match s_a
        .feed(event(
            2,
            ParsedInputV1::DialogSubmit {
                text: "---TEXT_ENTITY---".to_owned(),
                location: [0.0, 0.0, 0.0],
            },
        ))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::Ready { plan } => plan,
        _ => unreachable!(),
    };
    let (mut s_b, _) = Session::begin(begin_input(
        TextCommandModeV1::Interactive,
        TextOptionsV1::default(),
    ))
    .unwrap();
    let p_b = match s_b
        .feed(event(
            2,
            ParsedInputV1::DialogSubmit {
                text: "Second".to_owned(),
                location: [1.0, 2.0, 0.0],
            },
        ))
        .unwrap()
        .outcome
    {
        StepOutcomeV1::Ready { plan } => plan,
        _ => unreachable!(),
    };

    doc.apply_plan(&p_a).expect("apply A");
    doc.apply_plan(&p_b).expect("apply B");
    assert_eq!(doc.annotations().len(), 2);
    assert_eq!(doc.undo_depth(), 2);

    let wire = doc.save_wire().expect("save 2 annotations");
    let reopened = OfflineTextDocumentV1::load_wire(&wire).expect("load 2 annotations");
    assert_eq!(reopened.annotations(), doc.annotations());
    assert_eq!(reopened.annotations()[0].raw_text, "---TEXT_ENTITY---");
    assert_eq!(reopened.annotations()[1].raw_text, "Second");

    assert!(doc.undo());
    assert_eq!(doc.annotations().len(), 1);
    assert!(doc.redo());
    assert_eq!(doc.annotations().len(), 2);
}

#[test]
fn rejects_empty_style_name_and_preserves_wide_glyph_layout_widths() {
    // Empty and whitespace-only style names are rejected at Session::begin and SetOption.
    for empty_name in ["", "   \t "] {
        let bad_opts = TextOptionsV1 {
            style: TextStyle {
                name: empty_name.to_owned(),
                ..Default::default()
            },
            ..Default::default()
        };
        let err = Session::begin(begin_input(TextCommandModeV1::Interactive, bad_opts))
            .expect_err("empty style name must fail begin");
        assert_eq!(err.code, ErrorCodeV1::InvalidStyle);
        assert_eq!(err.field, FamilyFieldV1::Style);
    }

    let (mut session, _) = Session::begin(begin_input(
        TextCommandModeV1::Interactive,
        TextOptionsV1::default(),
    ))
    .expect("begin");

    let empty_style_step = session
        .feed(event(
            2,
            ParsedInputV1::SetOption(TextOptionChangeV1::Style(TextStyle {
                name: String::new(),
                ..Default::default()
            })),
        ))
        .expect("retryable empty style name");
    match empty_style_step.outcome {
        StepOutcomeV1::AwaitInput {
            diagnostic: Some(err),
            ..
        } => {
            assert_eq!(err.code, ErrorCodeV1::InvalidStyle);
            assert_eq!(err.field, FamilyFieldV1::Style);
            assert!(err.retryable);
        }
        other => panic!("expected retryable AwaitInput, got {other:?}"),
    }

    // Set height override to 10.0 and verify each of m, w, M, W uses the 0.85 width factor.
    session
        .feed(event(
            3,
            ParsedInputV1::SetOption(TextOptionChangeV1::HeightOverride(Some(10.0))),
        ))
        .expect("set height 10.0");

    let ready_step = session
        .feed(event(
            4,
            ParsedInputV1::DialogSubmit {
                text: "m\nw\nM\nW".to_owned(),
                location: [0.0, 0.0, 0.0],
            },
        ))
        .expect("dialog submit wide glyphs");
    let mut plan = match ready_step.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    let FamilyPlanV1::CreateTextAnnotation { annotation, .. } = &plan.family;
    assert_eq!(annotation.layout.line_widths.len(), 4);
    for (idx, &w) in annotation.layout.line_widths.iter().enumerate() {
        assert!(
            (w - 8.5).abs() < 1e-12,
            "line {idx} width expected 8.5, got {w}"
        );
    }
    assert!((annotation.layout.text_width - 8.5).abs() < 1e-12);
    assert!((annotation.layout.world_corners[1][0] - 8.5).abs() < 1e-12);

    // Tampering style name to empty inside PlanV1 fails PlanV1::validate with InvalidStyle.
    match &mut plan.family {
        FamilyPlanV1::CreateTextAnnotation { annotation, .. } => {
            annotation.style.name.clear();
        }
    }
    let err = plan
        .validate()
        .expect_err("tampered empty style name must fail validation");
    assert_eq!(err.code, ErrorCodeV1::InvalidStyle);
    assert_eq!(err.field, FamilyFieldV1::Style);

    // Combined wide glyphs "mwMW" at height 5.0 -> 5.0 * 4 * 0.85 = 17.0.
    let (mut s2, _) = Session::begin(begin_input(
        TextCommandModeV1::Interactive,
        TextOptionsV1 {
            height_override: Some(5.0),
            ..Default::default()
        },
    ))
    .expect("begin s2");
    s2.feed(event(2, ParsedInputV1::Text("mwMW".to_owned())))
        .expect("text mwMW");
    let ready2 = s2
        .feed(event(3, ParsedInputV1::Point([0.0, 0.0, 0.0])))
        .expect("point");
    let plan2 = match ready2.outcome {
        StepOutcomeV1::Ready { plan } => plan,
        other => panic!("expected Ready plan, got {other:?}"),
    };
    let FamilyPlanV1::CreateTextAnnotation { annotation, .. } = &plan2.family;
    assert!((annotation.layout.text_width - 17.0).abs() < 1e-12);
}
