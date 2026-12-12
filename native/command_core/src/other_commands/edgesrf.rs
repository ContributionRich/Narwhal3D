//! `EdgeSrf` family-local command state (#716).
//!
//! This is the offline V1 foundation for the `EdgeSrf` command: it admits
//! resolved exact edge records, keeps the pick order and edge occurrence IDs,
//! and emits exactly one exact-surface request. It does not create or edit
//! curves, run the Coons solver, generate previews or mutate a document.
//!
//! Compatibility source (READ, not modified): `narwhal3d/commands.py`
//! `EdgeSrfCmd` and `narwhal3d/bridge.py` `make_edge_srf`. `make_edge_srf`
//! already chains the boundary curves into a loop and builds the exact patch,
//! so the session only decides whether a boundary set may be sent to it and
//! which exact curves, in pick order, the request carries. Exact curve and
//! surface identities are owned values from the existing curve-input and
//! exact-service boundary: no Python object, borrowed SDK pointer or callback
//! is retained.
//!
//! OURS (not documented by the reference): the typed records, request/reply
//! correlation, the "no state change on refusal" rule, and confirming a
//! preselection instead of running it at once (Python's `OBJECTS_MULTI` step
//! executes immediately when a preselection filled it).

pub mod v1 {
    use std::fmt;

    /// The smallest boundary set the exact surface service accepts.
    pub const MIN_BOUNDARIES_V1: usize = 2;
    /// The largest boundary set the exact surface service accepts.
    pub const MAX_BOUNDARIES_V1: usize = 4;
    /// One request per session, so the correlation ID is fixed.
    const REQUEST_V1: u64 = 1;

    /// Stable identity of one picked edge occurrence.
    ///
    /// The picker assigns it and the session only retains it. Two picks of the
    /// same exact geometry still have distinct occurrence IDs, and the request
    /// keeps them in pick order.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
    pub struct EdgeOccurrenceV1(pub u64);

    /// Which part of an owner the curve-input boundary resolved.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ExactCurvePartV1 {
        /// A whole curve object.
        Whole,
        /// A zero-based segment of a polycurve, polyline or degree-1 NURBS.
        Segment { index: u32 },
        /// A one-based topology edge of a surface or BRep.
        Edge { topology_id: u32 },
    }

    /// Owned identity of one exact curve handed over by the existing
    /// curve-input exact-subobject boundary.
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub struct ExactCurveV1 {
        /// Document object that owns the exact geometry.
        pub owner: String,
        /// The resolved part of `owner`.
        pub part: ExactCurvePartV1,
        /// Content fingerprint of the exact geometry at resolution time.
        pub fingerprint: String,
    }

    /// One resolved exact edge record.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EdgeRecordV1 {
        /// Pick identity, retained verbatim in the plan and request.
        pub occurrence: EdgeOccurrenceV1,
        /// Exact curve the boundary resolved.
        pub curve: ExactCurveV1,
        /// Whether the exact curve is closed. A closed curve can never bound
        /// an open patch.
        pub closed: bool,
        /// Exact start point.
        pub start: [f64; 3],
        /// Exact end point.
        pub end: [f64; 3],
    }

    /// The complete initial snapshot: resolved exact edges already picked, in
    /// pick order.
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct InputV1 {
        /// Resolved exact edges, in pick order.
        pub preselected: Vec<EdgeRecordV1>,
    }

    /// One boundary entry of the exact surface request.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct BoundaryEdgeV1 {
        /// The pick identity from the resolved record.
        pub occurrence: EdgeOccurrenceV1,
        /// The exact curve the service must consume.
        pub curve: ExactCurveV1,
    }

    /// The one exact surface request this session emits.
    ///
    /// It is a Rust library value only: it is not a runtime ABI record, a
    /// production command ID, a geometry store or an effect acknowledgement.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        request: u64,
        boundary: Vec<BoundaryEdgeV1>,
    }

    impl ServiceRequestV1 {
        /// The correlation ID the matching reply must carry.
        pub fn request(&self) -> u64 {
            self.request
        }

        /// Boundary edges in pick order, occurrence IDs retained.
        pub fn boundary(&self) -> &[BoundaryEdgeV1] {
            &self.boundary
        }
    }

    /// Opaque owned identity of the created exact surface.
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub struct SurfaceIdV1(pub String);

    /// The exact surface service's answer to a pending request.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum ServiceReplyV1 {
        /// The exact patch was created; `surface` identifies it.
        Created {
            /// The request this reply answers.
            request: u64,
            /// Owned identity of the created surface.
            surface: SurfaceIdV1,
        },
        /// The exact service refused the boundary; the command ends with
        /// `reason`, exactly as `make_edge_srf`'s `ValueError` text does.
        Refused {
            /// The request this reply answers.
            request: u64,
            /// The service's refusal text.
            reason: String,
        },
    }

    impl ServiceReplyV1 {
        /// The request this reply answers.
        pub fn request(&self) -> u64 {
            match self {
                Self::Created { request, .. } | Self::Refused { request, .. } => *request,
            }
        }
    }

    /// The immutable admitted plan: exactly one exact surface request derived
    /// from the ordered boundary.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct PlanV1 {
        request: ServiceRequestV1,
    }

    impl PlanV1 {
        /// The one exact surface request.
        pub fn request(&self) -> &ServiceRequestV1 {
            &self.request
        }

        /// Boundary edges in pick order, occurrence IDs retained.
        pub fn boundary(&self) -> &[BoundaryEdgeV1] {
            self.request.boundary()
        }
    }

    /// One input to a running session.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventV1 {
        /// A resolved exact edge pick.
        Pick(EdgeRecordV1),
        /// Confirm the collected boundary set (Enter).
        Confirm,
        /// Cancel before a request is emitted (Escape).
        Cancel,
        /// The exact surface service's reply to the pending request.
        ServiceReply(ServiceReplyV1),
    }

    /// The typed state after one accepted transition.
    #[derive(Clone, Debug, PartialEq)]
    pub enum StepV1 {
        /// More edges may be picked; `accepted` are held in pick order.
        Collecting {
            /// Number of edges held so far.
            accepted: usize,
        },
        /// Exactly one exact surface request is pending.
        AwaitingService(PlanV1),
        /// The exact surface was created.
        Created {
            /// The admitted plan the service executed.
            plan: PlanV1,
            /// Owned identity of the created surface.
            surface: SurfaceIdV1,
        },
        /// The exact surface service refused the boundary.
        Refused {
            /// The admitted plan the service refused.
            plan: PlanV1,
            /// The service's refusal text.
            reason: String,
        },
        /// The command was cancelled before a request was emitted.
        Cancelled {
            /// Number of edges that were held.
            accepted: usize,
        },
    }

    /// A refused transition.
    ///
    /// The session state never changes when a transition is refused.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum ErrorV1 {
        /// The record is not a resolved exact curve: an empty owner or a
        /// non-finite endpoint.
        MalformedEdge,
        /// A closed exact curve can never bound an open patch.
        ClosedEdge(EdgeOccurrenceV1),
        /// The same occurrence was already accepted.
        DuplicateOccurrence(EdgeOccurrenceV1),
        /// More than four boundaries.
        TooManyBoundaries {
            /// The count that was offered.
            count: usize,
        },
        /// A confirm with fewer than two boundaries.
        TooFewBoundaries {
            /// The count that was held.
            count: usize,
        },
        /// A request is pending: only its matching reply is accepted.
        Busy,
        /// The session already finished.
        Finished,
        /// A service reply arrived with no matching pending request.
        StaleReply {
            /// The pending request ID, or `None` when nothing is pending.
            expected: Option<u64>,
            /// The reply's request ID.
            got: u64,
        },
        /// A created reply carries no surface identity.
        MalformedReply,
    }

    impl fmt::Display for ErrorV1 {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                Self::MalformedEdge => {
                    write!(f, "EdgeSrf: the edge record is not a resolved exact curve")
                }
                Self::ClosedEdge(occurrence) => write!(
                    f,
                    "EdgeSrf: edge occurrence {} is closed; select 2, 3 or 4 open curves",
                    occurrence.0
                ),
                Self::DuplicateOccurrence(occurrence) => {
                    write!(
                        f,
                        "EdgeSrf: edge occurrence {} was already picked",
                        occurrence.0
                    )
                }
                Self::TooManyBoundaries { count } | Self::TooFewBoundaries { count } => {
                    write!(f, "EdgeSrf: {count} edges; select 2, 3 or 4 open curves")
                }
                Self::Busy => write!(f, "EdgeSrf: the exact surface request is pending"),
                Self::Finished => write!(f, "EdgeSrf: the command already finished"),
                Self::StaleReply { expected, got } => match expected {
                    Some(expected) => write!(
                        f,
                        "EdgeSrf: reply to request {got} does not match request {expected}"
                    ),
                    None => write!(f, "EdgeSrf: reply to request {got} has no pending request"),
                },
                Self::MalformedReply => {
                    write!(f, "EdgeSrf: the created surface has no identity")
                }
            }
        }
    }

    impl std::error::Error for ErrorV1 {}

    fn validate(record: &EdgeRecordV1) -> Result<(), ErrorV1> {
        if record.curve.owner.is_empty()
            || !record
                .start
                .iter()
                .chain(record.end.iter())
                .all(|value| value.is_finite())
        {
            return Err(ErrorV1::MalformedEdge);
        }
        if record.closed {
            return Err(ErrorV1::ClosedEdge(record.occurrence));
        }
        Ok(())
    }

    impl From<&EdgeRecordV1> for BoundaryEdgeV1 {
        fn from(record: &EdgeRecordV1) -> Self {
            Self {
                occurrence: record.occurrence,
                curve: record.curve.clone(),
            }
        }
    }

    #[derive(Clone, Debug)]
    enum State {
        Collecting,
        Awaiting(PlanV1),
        Finished,
    }

    /// One `EdgeSrf` command session.
    ///
    /// `begin` validates the complete snapshot first and only then constructs
    /// the session. `feed` is the only mutator, and every refusal leaves the
    /// session untouched.
    ///
    /// Transitions:
    ///
    /// - `Collecting` + `Pick` (up to four unique open occurrences) stays
    ///   `Collecting`.
    /// - `Collecting` + `Confirm` with 2, 3 or 4 edges admits the plan and
    ///   becomes `AwaitingService`.
    /// - `Collecting` + `Confirm` with no edges cancels, matching the Python
    ///   step's `cancel_on_empty_set`.
    /// - `Collecting` + `Cancel` cancels.
    /// - `AwaitingService` + the matching `Created` reply finishes with the
    ///   plan and the surface; the matching `Refused` reply finishes with the
    ///   plan and the service reason. Any other event is refused.
    /// - A finished session refuses every further event.
    #[derive(Clone, Debug)]
    pub struct Session {
        accepted: Vec<EdgeRecordV1>,
        state: State,
    }

    impl Session {
        /// Validates `input` completely, then constructs the session.
        ///
        /// Every preselected record must be a resolved exact open curve with a
        /// non-empty owner and finite endpoints, occurrences must be unique,
        /// and at most four edges may be held. The snapshot seeds the
        /// collection; `EventV1::Confirm` admits 2, 3 or 4 of them and emits
        /// the one request.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let mut accepted: Vec<EdgeRecordV1> = Vec::new();
            for record in input.preselected {
                validate(&record)?;
                if accepted
                    .iter()
                    .any(|held| held.occurrence == record.occurrence)
                {
                    return Err(ErrorV1::DuplicateOccurrence(record.occurrence));
                }
                accepted.push(record);
            }
            if accepted.len() > MAX_BOUNDARIES_V1 {
                return Err(ErrorV1::TooManyBoundaries {
                    count: accepted.len(),
                });
            }
            let step = StepV1::Collecting {
                accepted: accepted.len(),
            };
            Ok((
                Self {
                    accepted,
                    state: State::Collecting,
                },
                step,
            ))
        }

        /// Performs one transition.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            match event {
                EventV1::Pick(record) => self.pick(record),
                EventV1::Confirm => self.confirm(),
                EventV1::Cancel => self.cancel(),
                EventV1::ServiceReply(reply) => self.service(reply),
            }
        }

        fn pick(&mut self, record: EdgeRecordV1) -> Result<StepV1, ErrorV1> {
            match self.state {
                State::Collecting => {}
                State::Awaiting(_) => return Err(ErrorV1::Busy),
                State::Finished => return Err(ErrorV1::Finished),
            }
            validate(&record)?;
            if self
                .accepted
                .iter()
                .any(|held| held.occurrence == record.occurrence)
            {
                return Err(ErrorV1::DuplicateOccurrence(record.occurrence));
            }
            if self.accepted.len() == MAX_BOUNDARIES_V1 {
                return Err(ErrorV1::TooManyBoundaries {
                    count: MAX_BOUNDARIES_V1 + 1,
                });
            }
            self.accepted.push(record);
            Ok(StepV1::Collecting {
                accepted: self.accepted.len(),
            })
        }

        fn confirm(&mut self) -> Result<StepV1, ErrorV1> {
            match self.state {
                State::Collecting => {}
                State::Awaiting(_) => return Err(ErrorV1::Busy),
                State::Finished => return Err(ErrorV1::Finished),
            }
            if self.accepted.is_empty() {
                self.state = State::Finished;
                return Ok(StepV1::Cancelled { accepted: 0 });
            }
            if self.accepted.len() < MIN_BOUNDARIES_V1 {
                return Err(ErrorV1::TooFewBoundaries {
                    count: self.accepted.len(),
                });
            }
            let plan = PlanV1 {
                request: ServiceRequestV1 {
                    request: REQUEST_V1,
                    boundary: self.accepted.iter().map(BoundaryEdgeV1::from).collect(),
                },
            };
            self.state = State::Awaiting(plan.clone());
            Ok(StepV1::AwaitingService(plan))
        }

        fn cancel(&mut self) -> Result<StepV1, ErrorV1> {
            match self.state {
                State::Collecting => {
                    self.state = State::Finished;
                    Ok(StepV1::Cancelled {
                        accepted: self.accepted.len(),
                    })
                }
                State::Awaiting(_) => Err(ErrorV1::Busy),
                State::Finished => Err(ErrorV1::Finished),
            }
        }

        fn service(&mut self, reply: ServiceReplyV1) -> Result<StepV1, ErrorV1> {
            let plan = match &self.state {
                State::Awaiting(plan) => plan.clone(),
                State::Collecting => {
                    return Err(ErrorV1::StaleReply {
                        expected: None,
                        got: reply.request(),
                    })
                }
                State::Finished => return Err(ErrorV1::Finished),
            };
            if reply.request() != plan.request().request() {
                return Err(ErrorV1::StaleReply {
                    expected: Some(plan.request().request()),
                    got: reply.request(),
                });
            }
            match reply {
                ServiceReplyV1::Created { surface, .. } => {
                    if surface.0.is_empty() {
                        return Err(ErrorV1::MalformedReply);
                    }
                    self.state = State::Finished;
                    Ok(StepV1::Created { plan, surface })
                }
                ServiceReplyV1::Refused { reason, .. } => {
                    self.state = State::Finished;
                    Ok(StepV1::Refused { plan, reason })
                }
            }
        }
    }
}
