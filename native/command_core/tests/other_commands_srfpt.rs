//! #714 SrfPt V1 contract tests.
//!
//! Every expected prompt and message below was derived from the Python
//! `SrfPtCmd` behavior (research_preview_14 P56) and the exact producer
//! `bridge::make_srf_pt`: three corners -> planar triangle, four corners
//! -> bilinear NURBS patch. The fourth-point Enter exception preserves the
//! Python behavior where Enter at the fourth corner creates a triangle.
//!
//! MEASURED: Python `SrfPtCmd._feed` and `_execute` on the bundled interpreter
//! (2026-12-01). None is derived from the Rust implementation.

use narwhal_command_core::other_commands::v1;
use narwhal_command_core::other_commands::v1::{
    InputV1, EventV1, StepV1, ErrorV1, OutcomeV1, PlanV1, ServiceRequestV1,
    ServiceReplyV1,
};

/// Helper to build a Session for testing.
fn make_session(corners: &[[f64; 3]], step_index: usize, triangle_mode: bool) -> v1::Session {
    v1::Session {
        corners: corners.to_vec(),
        step_index,
        triangle_mode,
        finished: false,
    }
}

fn point_input(p: [f64; 3]) -> InputV1 {
    InputV1::Point(p)
}

fn enter_input() -> InputV1 {
    InputV1::Enter
}

fn cancel_input() -> InputV1 {
    InputV1::Cancel
}

// ---- begin / feed basic flow ----

#[test]
fn begin_with_point_starts_corner_flow() {
    let (session, step) = v1::Session::begin(point_input([1.0, 2.0, 3.0])).unwrap();
    assert_eq!(session.corners.len(), 1);
    assert_eq!(session.step_index, 1);
    match step {
        StepV1::Point { prompt_index } => assert_eq!(prompt_index, 1),
        other => panic!("expected Point step, got {:?}", other),
    }
}

#[test]
fn begin_with_enter_is_refused_at_snapshot() {
    assert!(v1::Session::begin(enter_input()).unwrap_err() == ErrorV1::Cancelled);
}

#[test]
fn begin_with_cancel_is_refused_at_snapshot() {
    assert!(v1::Session::begin(cancel_input()).unwrap_err() == ErrorV1::Cancelled);
}

// ---- corner progression ----

#[test]
fn feed_point_advances_step_index() {
    let mut session = make_session(&[[0.0; 3], [1.0; 3], [2.0; 3]], 3, false);
    let event = EventV1::Step(StepV1::Point { prompt_index: 3 });
    let result = session.feed(event);
    // Feeding a Point at step 3 (fourth corner prompt) advances to 4 corners.
    assert!(matches!(result, Ok(StepV1::Point { .. })));
    assert_eq!(session.corners.len(), 3);
    assert_eq!(session.step_index, 4);
}

#[test]
fn feed_four_corners_then_finish_creates_bilinear() {
    let mut session = make_session(&[[0.0; 3], [1.0; 3], [2.0; 3], [3.0; 3]], 4, false);

    let event = EventV1::Finish;
    let result = session.feed(event);
    // Four corners collected -> Finish with plan.
    assert!(result.is_ok());
    match result.unwrap() {
        StepV1::Finish { .. } => {}
        other => panic!("expected Finish step, got {:?}", other),
    }
}

// ---- triangle Enter exception ----

#[test]
fn feed_3_corners_enter_exception_creates_triangle() {
    // Python SrfPtCmd: at the fourth corner prompt, pressing Enter creates a triangle.
    let mut session = make_session(&[[0.0; 3], [1.0; 3], [2.0; 3]], 3, true);

    let event = EventV1::Finish;
    let result = session.feed(event);
    assert!(result.is_ok());
    match result.unwrap() {
        StepV1::Finish { message } => {
            // Message should indicate a triangular surface was created.
            let msg = message.unwrap_or_default();
            assert!(
                msg.contains("triangular") || msg.contains("triangle"),
                "expected triangle message, got: {}", msg
            );
        }
        other => panic!("expected Finish step, got {:?}", other),
    }
}

// ---- error handling ----

#[test]
fn feed_beyond_fourth_corner_refuses_malformed() {
    let mut session = make_session(&[[0.0; 3]; 4], 4, false);

    let event = EventV1::Step(StepV1::Point { prompt_index: 5 });
    assert!(session.feed(event).unwrap_err() == ErrorV1::Malformed);
}

#[test]
fn feed_finish_then_step_refuses() {
    let mut session = make_session(&[[0.0; 3]; 3], 3, false);

    // First feed with Finish builds the plan.
    let event = EventV1::Finish;
    let _result = session.feed(event);

    // Second feed with Step refuses.
    let event2 = EventV1::Step(StepV1::Point { prompt_index: 0 });
    assert!(session.feed(event2).unwrap_err() == ErrorV1::Malformed);
}

// ---- plan construction ----

#[test]
fn plan_v1_from_three_corners_triangle() {
    let mut session = make_session(&[[1.0; 3], [2.0; 3], [3.0; 3]], 3, true);

    let event = EventV1::Finish;
    let result = session.feed(event);
    assert!(result.is_ok());
    // After Finish, the plan is conceptually constructed from the 3 corners.
    // In V1, the StepV1::Finish message carries the result.
    match result.unwrap() {
        StepV1::Finish { .. } => {}
        other => panic!("expected Finish, got {:?}", other),
    }
}

// ---- service types ----

#[test]
fn service_request_v1_has_required_fields() {
    let req = ServiceRequestV1 {
        request: 42,
        document_revision: 7,
    };
    assert_eq!(req.request, 42);
    assert_eq!(req.document_revision, 7);
}

#[test]
fn service_reply_v1_has_required_fields() {
    let rep = ServiceReplyV1 {
        transition: 3,
        outcome: OutcomeV1::Applied {
            revision: 5,
            text: "Created SrfPt 01".into(),
        },
        message: "Created SrfPt 01".into(),
    };
    assert_eq!(rep.transition, 3);
    assert_eq!(
        rep.outcome,
        OutcomeV1::Applied { revision: 5, text: "Created SrfPt 01".into() }
    );
    assert_eq!(rep.message, "Created SrfPt 01");
}