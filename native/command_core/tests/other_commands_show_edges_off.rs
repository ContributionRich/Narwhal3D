//! Offline V1 session/plan tests for `ShowEdgesOff` (#982).

use narwhal_command_core::other_commands::show_edges_off::v1::{
    CorrelationV1, EdgeFilterMode, ErrorCodeV1, EventV1, EventValueV1, FamilyFieldV1,
    FamilyInputV1, FamilyNoChangeV1, FamilyPlanV1, HistoryIntentV1, InputV1, OverlayStateV1,
    ParsedInputV1, PlanV1, Session, ShowEdgesOffOperationV1, ShowEdgesOptionsV1, StepOutcomeV1,
    DEFAULT_EDGE_COLOR, MAX_RECORDS, MSG_NO_OVERLAY, SCHEMA_VERSION,
};

const DOC: [u8; 16] = [17u8; 16];

fn corr(request_id: u64, revision: u64) -> CorrelationV1 {
    CorrelationV1 {
        session_id: 7,
        request_id,
        document_id: DOC,
        document_revision: revision,
    }
}

fn options() -> ShowEdgesOptionsV1 {
    ShowEdgesOptionsV1 {
        show_mode: EdgeFilterMode::All,
        edge_color: [12, 34, 56, 255],
    }
}

fn overlay(panel_open: bool, displayed_polylines: Vec<Vec<[f64; 3]>>) -> OverlayStateV1 {
    OverlayStateV1 {
        panel_open,
        displayed_polylines,
    }
}

fn input(overlay: OverlayStateV1) -> InputV1 {
    InputV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(1, 5),
        family: FamilyInputV1 {
            operation: ShowEdgesOffOperationV1::ShowEdgesOff,
            overlay,
            options: options(),
        },
    }
}

fn event(request_id: u64, revision: u64, parsed: ParsedInputV1) -> EventV1 {
    EventV1 {
        schema_version: SCHEMA_VERSION,
        correlation: corr(request_id, revision),
        value: EventValueV1::Parsed(parsed),
    }
}

fn ready_plan(step: &narwhal_command_core::other_commands::show_edges_off::v1::StepV1) -> PlanV1 {
    match &step.outcome {
        StepOutcomeV1::Ready { plan } => plan.clone(),
        other => panic!("expected Ready, got {other:?}"),
    }
}

fn cleared_overlay(plan: &PlanV1) -> &OverlayStateV1 {
    match &plan.family {
        FamilyPlanV1::OverlayCleared { overlay, .. } => overlay,
    }
}

#[test]
fn clearing_active_overlay_plans_empty_overlay_and_closed_panel() {
    let active = overlay(
        true,
        vec![
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
            vec![[0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        ],
    );
    let (session, step) = Session::begin(input(active)).expect("begin");

    // Mutation guard: carrying the input overlay through instead of clearing
    // it makes both assertions below fail.
    let plan = ready_plan(&step);
    plan.validate().expect("plan is valid");
    let cleared = cleared_overlay(&plan);
    assert!(cleared.displayed_polylines.is_empty());
    assert!(!cleared.panel_open);

    assert_eq!(plan.history_intent, HistoryIntentV1::NoNewRecord);
    assert!(plan.consume_ids.is_empty());
    assert_eq!(step.outcome, StepOutcomeV1::Ready { plan: plan.clone() });

    // The display options persist in the session state after clearing.
    let FamilyPlanV1::OverlayCleared {
        options: planned_options,
        ..
    } = plan.family;
    assert_eq!(planned_options, options());
    assert_eq!(session.options(), options());
    assert_eq!(session.correlation(), corr(1, 5));
    assert_eq!(session.last_accepted_request_id(), 1);
    assert!(session.is_closed());
}

#[test]
fn open_panel_without_polylines_still_plans_a_clear() {
    let (_, step) = Session::begin(input(overlay(true, vec![]))).expect("begin");
    let plan = ready_plan(&step);
    assert!(cleared_overlay(&plan).displayed_polylines.is_empty());
    assert!(!cleared_overlay(&plan).panel_open);
}

#[test]
fn already_cleared_is_no_change() {
    let (session, step) = Session::begin(input(overlay(false, vec![]))).expect("begin");
    assert_eq!(
        step.outcome,
        StepOutcomeV1::NoChange {
            reason: FamilyNoChangeV1::NoActiveOverlay
        }
    );
    assert_eq!(FamilyNoChangeV1::NoActiveOverlay.message(), MSG_NO_OVERLAY);
    assert!(session.is_closed());
}

#[test]
fn cancel_enter_and_stale_events_after_completion_are_refused_without_change() {
    let (mut session, step) = Session::begin(input(overlay(
        true,
        vec![vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]],
    )))
    .expect("begin");
    let plan = ready_plan(&step);

    for ev in [
        event(2, 5, ParsedInputV1::Cancel),
        event(2, 5, ParsedInputV1::Enter),
        event(2, 6, ParsedInputV1::Cancel),
    ] {
        let err = session.feed(ev).expect_err("closed session refuses events");
        assert_eq!(err.code, ErrorCodeV1::AlreadyComplete);
        assert_eq!(err.field, FamilyFieldV1::Event);
    }

    // Nothing was re-emitted, withdrawn or advanced.
    assert_eq!(session.last_accepted_request_id(), 1);
    assert_eq!(session.options(), options());
    assert_eq!(
        cleared_overlay(&plan).displayed_polylines,
        Vec::<Vec<[f64; 3]>>::new()
    );
}

#[test]
fn begin_identity_and_version_refusals() {
    let base = input(overlay(true, vec![vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]]));

    let mut wrong_version = base.clone();
    wrong_version.schema_version = 2;
    assert_eq!(
        Session::begin(wrong_version).expect_err("version").code,
        ErrorCodeV1::UnsupportedVersion
    );

    for request_id in [0, 2] {
        let mut bad = base.clone();
        bad.correlation.request_id = request_id;
        let err = Session::begin(bad).expect_err("request id");
        assert_eq!(err.code, ErrorCodeV1::InvalidIdentity);
        assert_eq!(err.field, FamilyFieldV1::RequestId);
    }

    let mut zero_session = base.clone();
    zero_session.correlation.session_id = 0;
    assert_eq!(
        Session::begin(zero_session).expect_err("session id").field,
        FamilyFieldV1::SessionId
    );

    let mut nil_document = base;
    nil_document.correlation.document_id = [0u8; 16];
    assert_eq!(
        Session::begin(nil_document).expect_err("document id").field,
        FamilyFieldV1::DocumentId
    );
}

#[test]
fn overlay_shape_and_bounds_refusals() {
    let short = overlay(false, vec![vec![[0.0, 0.0, 0.0]]]);
    let err = Session::begin(input(short)).expect_err("short polyline");
    assert_eq!(err.code, ErrorCodeV1::MalformedOverlay);
    assert_eq!(err.field, FamilyFieldV1::Polylines);

    let non_finite = overlay(false, vec![vec![[0.0, 0.0, 0.0], [f64::NAN, 0.0, 0.0]]]);
    assert_eq!(
        Session::begin(input(non_finite)).expect_err("nan").code,
        ErrorCodeV1::NonFinite
    );

    let mut huge = Vec::new();
    for i in 0..(MAX_RECORDS / 2 + 1) {
        let x = i as f64;
        huge.push(vec![[x, 0.0, 0.0], [x + 1.0, 0.0, 0.0]]);
    }
    assert_eq!(
        Session::begin(input(overlay(false, huge)))
            .expect_err("too many points")
            .code,
        ErrorCodeV1::LimitExceeded
    );
}

#[test]
fn plan_validation_refuses_invariant_violations() {
    let (_, step) = Session::begin(input(overlay(
        true,
        vec![vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]],
    )))
    .expect("begin");
    let good = ready_plan(&step);
    good.validate().expect("baseline valid");

    let mut consumed = good.clone();
    consumed.consume_ids = vec![[1u8; 16]];
    assert_eq!(
        consumed.validate().expect_err("consume ids").field,
        FamilyFieldV1::ConsumeIds
    );

    let mut undoable = good.clone();
    undoable.history_intent = HistoryIntentV1::ExistingSingleRecordOnApply;
    assert_eq!(
        undoable.validate().expect_err("history").field,
        FamilyFieldV1::HistoryIntent
    );

    let mut still_active = good.clone();
    still_active.family = FamilyPlanV1::OverlayCleared {
        overlay: overlay(true, vec![vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]]),
        options: options(),
    };
    let err = still_active.validate().expect_err("overlay stays active");
    assert_eq!(err.field, FamilyFieldV1::Overlay);

    let mut wrong_version = good.clone();
    wrong_version.schema_version = 2;
    assert_eq!(
        wrong_version.validate().expect_err("version").code,
        ErrorCodeV1::UnsupportedVersion
    );

    let mut zero_request = good;
    zero_request.correlation.request_id = 0;
    assert_eq!(
        zero_request.validate().expect_err("request id").field,
        FamilyFieldV1::RequestId
    );
}

#[test]
fn default_options_are_the_show_edges_defaults() {
    let defaults = ShowEdgesOptionsV1::default();
    assert_eq!(defaults.show_mode, EdgeFilterMode::Naked);
    assert_eq!(defaults.edge_color, DEFAULT_EDGE_COLOR);
    assert_eq!(OverlayStateV1::cleared(), overlay(false, vec![]));
    assert!(!OverlayStateV1::cleared().is_active());
}
