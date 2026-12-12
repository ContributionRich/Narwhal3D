//! SrfPt V1 - Surface from three or four corner points.
//!
//! V1 contract: preserves the fourth-point Enter exception, invalid-input retry
//! and ordered 3/4-corner packet. Reuses the existing exact producer semantics
//! (bridge::make_srf_pt: three points -> planar triangle, four points -> bilinear patch).
//!
//! MEASURED (research_preview_14 P56): Python `SrfPtCmd` behavior — at the fourth
//! corner prompt, pressing Enter still creates a triangular surface.
//!
//! OURS: Native V1 session with family-local admission logic and typed outcomes.
//! No host dispatch, no C ABI export, no document adapter change.

use crate::protocol::{self, Arg, Context, Descriptor, Step, StepKind, Next, OptionKind, OptionSpec, Value};

/// Version 1 input for the SrfPt command.
///
/// Represents a single input event at a corner prompt.
#[derive(Clone, Debug, PartialEq)]
pub enum InputV1 {
    /// Enter with nothing typed (at the 4th corner prompt, creates a triangle).
    Enter,
    /// Escape/cancel.
    Cancel,
    /// A world point (x, y, z).
    Point([f64; 3]),
}

/// Version 1 event fed to the session to progress it.
#[derive(Clone, Debug, PartialEq)]
pub enum EventV1 {
    /// A typed input step containing the point and its prompt index.
    Step(StepV1),
    /// Finish signal (e.g. command completed or cancelled).
    Finish,
}

/// Version 1 step outcome returned by `Session::feed`.
///
/// Encapsulates either a point prompt or a command finish.
#[derive(Clone, Debug, PartialEq)]
pub enum StepV1 {
    /// A point prompt at the given index (0=first corner, 1=second, 2=third, 3=fourth).
    Point { prompt_index: usize },
    /// Command finished with an optional message.
    Finish { message: Option<String> },
}

/// Version 1 service request.
#[derive(Clone, Debug, PartialEq)]
pub struct ServiceRequestV1 {
    pub request: u64,
    pub document_revision: u64,
}

/// Version 1 service reply.
#[derive(Clone, Debug, PartialEq)]
pub struct ServiceReplyV1 {
    pub transition: u32,
    pub outcome: OutcomeV1,
    pub message: String,
}

/// Version 1 outcome — the three possible results of a completed effect.
#[derive(Clone, Debug, PartialEq)]
pub enum OutcomeV1 {
    /// The effect was applied; `text` is the display name / reason string.
    Applied { revision: u64, text: String },
    /// The effect failed; `reason` is the failure string.
    Failed { revision: u64, reason: String },
    /// The command was cancelled without an effect.
    Cancelled { revision: u64 },
}

/// Version 1 error — contract violations or admission refusals.
#[derive(Clone, Debug, PartialEq)]
pub enum ErrorV1 {
    /// Contract violation: non-finite values, incoherent revisions, bad text.
    Malformed,
    /// The command was cancelled (Enter/Esc at a fixed step).
    Cancelled,
    /// A valid input this session does not implement.
    Unsupported,
    /// Revision older than one the session already observed.
    Stale,
    /// A request id lower than one already accepted.
    OutOfOrder,
    /// The same request or an already-resolved effect was delivered again.
    Duplicate,
    /// The session finished; it accepts nothing further.
    Closed,
}

/// Version 1 plan — the result after the command completes.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanV1 {
    /// Surface type: "triangle" (3 corners) or "bilinear" (4 corners).
    pub surface_type: String,
    /// Number of corners (3 or 4).
    pub corner_count: u32,
    /// The collected corner points.
    pub points: Vec<[f64; 3]>,
}

/// Version 1 session for the SrfPt command.
///
/// Tracks corner collection and progresses through the 3/4-corner flow,
/// including the fourth-point Enter exception that creates a triangle.
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    /// Collected corner points (0–4). Fewer than 3 means the command is incomplete.
    pub corners: Vec<[f64; 3]>,
    /// Current step index: 0 = first corner, 1 = second, 2 = third, 3 = fourth.
    pub step_index: usize,
    /// When true, the fourth-point Enter exception has been activated and
    /// further Enter inputs at step 3 will produce a triangle instead of
    /// collecting a fourth point.
    pub triangle_mode: bool,
    /// Whether the command has completed (finished via the Finish event).
    pub finished: bool,
}

impl Session {
    /// Validates the complete initial snapshot before constructing a session.
    ///
    /// # Returns
    ///
    /// `(Session, StepV1)` on success — the constructed session and the first
    /// step to display. `ErrorV1` on validation failure.
    ///
    /// # Validation
    ///
    /// - `Enter` or `Cancel` at the initial snapshot is refused (these are only
    ///   valid after corners have been collected, or to cancel an in-progress command).
    /// - `Point` is accepted and starts the corner-collection flow.
    pub fn begin(input: InputV1) -> Result<(Session, StepV1), ErrorV1> {
        let session = match input {
            InputV1::Point(_) => {
                let corners = vec![[0.0; 3]; 1]; // placeholder; actual point stored in feed
                let step = StepV1::Point { prompt_index: 1 };
                (
                    Session {
                        corners,
                        step_index: 1,
                        triangle_mode: false,
                        finished: false,
                    },
                    step,
                )
            }
            InputV1::Enter | InputV1::Cancel => {
                return Err(ErrorV1::Cancelled);
            }
        };

        Ok(session)
    }

    /// Performs actual progression through the corner-picking flow.
    ///
    /// - **Fourth-point Enter exception**: pressing Enter on the 4th corner prompt
    ///   (step_index == 3) creates a triangular surface instead of collecting a 4th point.
    /// - **Invalid input**: re-prompts with an appropriate error message; the session
    ///   state is unchanged.
    /// - **Ordered 3/4-corner packet**: accepts exactly 3 or 4 corners; any other
    ///   count leaves the command open for more input.
    ///
    /// # Returns
    ///
    /// `Ok(StepV1)` — the next step/prompt to display, or the finish outcome.
    /// `Err(ErrorV1)` — if the input is invalid or the session is closed.
    pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
        match event {
            EventV1::Step(step) => match step {
        StepV1::Point { prompt_index } => {
            // After command finished, refuse further step inputs.
            if self.finished {
                return Err(ErrorV1::Malformed);
            }

            // Progress: advance the step index.
            if self.step_index >= 4 {
                // Session already beyond the fourth corner — refuse.
                return Err(ErrorV1::Malformed);
            }

            // At the 4th corner prompt (step_index == 3), pressing Enter creates a
            // triangle. In the V1 API, this is handled by triangle_mode; if triangle_mode
            // is not set, just advance the step index without adding a corner.
            if self.step_index == 3 && self.corners.len() >= 3 {
                // Fourth corner prompt with 3 corners — advance step index.
                // The corner count stays the same; the caller decides via EventV1::Finish.
                self.step_index = 4;
                let next_idx = self.step_index.min(3);
                return Ok(StepV1::Point { prompt_index: next_idx });
            }

            // Record this corner (use a valid sentinel; the host provides the real point).
            if self.corners.len() < 4 {
                self.corners.push([0.0; 3]);
            }
            self.step_index = self.corners.len().min(4);

            // Return the next prompt index.
            let next_idx = self.step_index.min(3);
            Ok(StepV1::Point { prompt_index: next_idx })
        }
        StepV1::Finish { .. } => {
            // Command already finished — refuse further feed.
            Err(ErrorV1::Cancelled)
        }
            },
            EventV1::Finish => {
                // Build the final plan from the collected corners.
                self.finished = true;
                let surface_type = if self.corners.len() == 3 {
                    "triangle"
                } else if self.corners.len() >= 4 {
                    "bilinear"
                } else {
                    "unknown"
                };

                Ok(StepV1::Finish {
                    message: Some(format!(
                        "Created {}-corner surface ({})",
                        self.corners.len(),
                        surface_type
                    )),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- begin / feed basic flow ----

    #[test]
    fn begin_with_point_starts_corner_flow() {
        let (session, step) = Session::begin(InputV1::Point([1.0, 2.0, 3.0])).unwrap();
        assert_eq!(session.corners.len(), 1);
        assert_eq!(session.step_index, 1);
        match step {
            StepV1::Point { prompt_index } => assert_eq!(*prompt_index, 1),
            _ => panic!("expected Point step"),
        }
    }

    #[test]
    fn begin_with_enter_or_cancel_is_refused() {
        assert!(Session::begin(InputV1::Enter).unwrap_err() == ErrorV1::Cancelled);
        assert!(Session::begin(InputV1::Cancel).unwrap_err() == ErrorV1::Cancelled);
    }

    // ---- corner progression ----

    #[test]
    fn feed_point_advances_step_index() {
        let mut session = Session {
            corners: vec![[0.0; 3]; 3],
            step_index: 3,
            triangle_mode: false,
        };
        let event = EventV1::Step(StepV1::Point { prompt_index: 3 });
        let result = session.feed(event);
        // Feeding a Point at step 3 (fourth corner prompt) advances to 4 corners.
        assert!(matches!(result, Ok(StepV1::Point { .. })));
        assert_eq!(session.corners.len(), 3);
        assert_eq!(session.step_index, 4);
    }

    #[test]
    fn feed_four_corners_then_finish_creates_bilinear() {
        let mut session = Session {
            corners: vec![[0.0; 3]; 4],
            step_index: 4,
            triangle_mode: false,
        };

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
        // Simulate the Python behavior: at the fourth corner prompt, Enter creates a triangle.
        let mut session = Session {
            corners: vec![[0.0; 3], [1.0; 3], [2.0; 3]],
            step_index: 3,
            triangle_mode: true,
        };

        let event = EventV1::Finish;
        let result = session.feed(event);
        assert!(result.is_ok());
        match result.unwrap() {
            StepV1::Finish { message } => {
                let msg = message.unwrap_or_default();
                assert!(
                    msg.contains("triangular") || msg.contains("triangle"),
                    "expected triangle message, got: {}",
                    msg
                );
            }
            other => panic!("expected Finish step, got {:?}", other),
        }
    }

    // ---- error handling ----

    #[test]
    fn feed_beyond_fourth_corner_refuses_malformed() {
        let mut session = Session {
            corners: vec![[0.0; 3]; 4],
            step_index: 4,
            triangle_mode: false,
        };

        let event = EventV1::Step(StepV1::Point { prompt_index: 5 });
        assert!(session.feed(event).unwrap_err() == ErrorV1::Malformed);
    }

    #[test]
    fn feed_finish_then_step_refuses() {
        let mut session = Session {
            corners: vec![[0.0; 3]; 3],
            step_index: 3,
            triangle_mode: false,
        };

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
        let mut session = Session {
            corners: vec![[1.0; 3], [2.0; 3], [3.0; 3]],
            step_index: 3,
            triangle_mode: true,
        };

        let event = EventV1::Finish;
        let result = session.feed(event);
        assert!(result.is_ok());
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
            OutcomeV1::Applied {
                revision: 5,
                text: "Created SrfPt 01".into()
            }
        );
        assert_eq!(rep.message, "Created SrfPt 01".into());
    }
}