//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline native `ShowEdges` command-state and diagnostic planning foundation (Issue #981).
//!
//! Public source authority:
//! - Issue #981 specification (`ShowEdges: Highlight all, naked or non-manifold edges of
//!   selected objects and report counts`).
//! - Exact B-rep edge classification and Zoom/Mark helpers in `narwhal_pure_core::show_edges`.
//!
//! # Honest Activation Boundary
//!
//! This module is an **offline Rust library foundation** under
//! `other_commands::show_edges::v1`. It does **not** allocate a production `CommandId`,
//! alter `catalog::NATIVE`, add C ABI exports, modify `narwhal3d/commands.py`, or mutate
//! any document directly. Production host registration remains deferred until `ShowEdges`
//! is added to the host registry, menubar, and UI content.
//!
//! # State machine
//!
//! ```text
//! SelectObjects -> AwaitService (AnalyzeExactEdges) -> InspectOverlay
//!   ^                                                       |
//!   |--- Cancel at any prompt -> Cancelled (NoNewRecord)    |--- SetShowMode / SetEdgeColor / Zoom / RemoveObjects -> InspectOverlay
//!                                                           |--- AddObjects -> AwaitService -> InspectOverlay
//!                                                           |--- Enter -> Ready (OverlayClosed, NoNewRecord)
//!                                                           |--- Mark  -> Ready (MarkEdgeEnds, ExistingSingleRecordOnApply)
//! ```
//!
//! # OURS choices
//!
//! - Default `Show` filter mode is `EdgeFilterMode::Naked`, and default overlay `edge_color`
//!   is opaque magenta `[255, 0, 255, 255]`. Both persist in session state and across
//!   session restarts when the caller passes `session.options()` into `Session::begin`.
//! - Typed V1 correlation, resource limits (`MAX_RECORDS`, `MAX_OUTPUT_INSTANCES`,
//!   `MAX_TEXT_BYTES`, `MAX_PAYLOAD_BYTES`), and transactional error rules follow the
//!   `other_commands::tube::v1` contract.

pub mod v1 {
    use narwhal_pure_core::show_edges::{
        analyze_brep_objects, EdgeCounts, EdgeEndpointMark, EdgeFilterMode, ExactBrepObjectSpec,
        ShowEdgesReport, ZoomResult, ZoomTarget, MAX_TOTAL_POLYLINE_POINTS,
    };
    use std::collections::{BTreeMap, BTreeSet};
    use std::mem::size_of;

    /// Only schema version accepted or emitted by this module.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across operand/object/output lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum planned mark-point output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// OURS: maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// OURS: maximum aggregate payload bytes across one envelope.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    /// Prompt text for object selection.
    pub const PROMPT_SELECT_OBJECTS: &str = "Select objects:";
    /// Prompt text for interactive overlay inspection mode.
    pub const PROMPT_INSPECT_OVERLAY: &str =
        "Edge analysis options (Show, Color, AddObjects, RemoveObjects, Zoom, Mark):";

    /// Three-dimensional point `[x, y, z]`.
    pub type Point3 = [f64; 3];
    /// Stable non-nil 16-byte object identity.
    pub type ObjectIdV1 = [u8; 16];
    /// RGBA overlay edge color `[r, g, b, a]`.
    pub type RgbaColorV1 = [u8; 4];

    /// Default overlay highlight color (OURS: opaque magenta).
    pub const DEFAULT_EDGE_COLOR: RgbaColorV1 = [255, 0, 255, 255];

    /// Sub-object component kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Typed sub-object reference.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Object operand at an exact document revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Captured construction-plane frame facts.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    impl CPlaneFrameV1 {
        /// Default world-top construction plane.
        pub const WORLD_TOP: Self = Self {
            origin: [0.0; 3],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };

        /// True when all coordinates are finite.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }
    }

    /// Session-local correlation envelope.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Typed error codes for `ShowEdges`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ErrorCodeV1 {
        UnsupportedVersion,
        InvalidIdentity,
        StaleRevision,
        DuplicateRequest,
        OutOfOrderRequest,
        ReplyMismatch,
        UnexpectedService,
        NonFinite,
        LimitExceeded,
        UnsupportedRoute,
        AlreadyComplete,
        EmptySelection,
        InvalidTopology,
        NoMatchingEdges,
    }

    /// Typed field discriminator for diagnostics.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        RequestId,
        DocumentRevision,
        CPlane,
        Operand,
        Selection,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        Option,
        Text,
        Plan,
        ConsumeIds,
        Family,
    }

    /// Bounded error record.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ErrorV1 {
        pub schema_version: u32,
        pub code: ErrorCodeV1,
        pub correlation: Option<CorrelationV1>,
        pub field: FamilyFieldV1,
        pub diagnostic: String,
        pub retryable: bool,
    }

    impl ErrorV1 {
        fn new(
            code: ErrorCodeV1,
            correlation: Option<CorrelationV1>,
            field: FamilyFieldV1,
            diagnostic: &str,
            retryable: bool,
        ) -> Self {
            let valid_correlation = correlation
                .filter(|c| c.session_id != 0 && c.request_id != 0 && c.document_id != [0; 16]);
            Self {
                schema_version: SCHEMA_VERSION,
                code,
                correlation: valid_correlation,
                field,
                diagnostic: diagnostic.to_owned(),
                retryable,
            }
        }

        /// Structural validation of a received error record.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "ShowEdges: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "ShowEdges: the error diagnostic exceeds the text limit",
                    false,
                ));
            }
            if let Some(correlation) = self.correlation {
                validate_identity(&correlation)?;
            }
            Ok(())
        }
    }

    /// The one operation implemented by this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ShowEdgesOperationV1 {
        ShowEdges,
    }

    /// Persistent `ShowEdges` session options.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ShowEdgesOptionsV1 {
        pub show_mode: EdgeFilterMode,
        pub edge_color: RgbaColorV1,
    }

    impl Default for ShowEdgesOptionsV1 {
        fn default() -> Self {
            Self {
                show_mode: EdgeFilterMode::Naked,
                edge_color: DEFAULT_EDGE_COLOR,
            }
        }
    }

    /// Family-specific initial snapshot for `ShowEdges`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: ShowEdgesOperationV1,
        pub cplane: CPlaneFrameV1,
        pub options: ShowEdgesOptionsV1,
    }

    /// Complete initial snapshot validated before a session exists.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Parsed interactive inputs accepted by [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Select(Vec<OperandRefV1>),
        AddObjects(Vec<OperandRefV1>),
        RemoveObjects(Vec<ObjectIdV1>),
        SetShowMode(EdgeFilterMode),
        SetEdgeColor(RgbaColorV1),
        Zoom(ZoomTarget),
        Mark,
        Text(String),
    }

    /// Typed service refusal.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Exact-topology service request for `ShowEdges`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        /// Request exact master B-rep edge-face adjacency and sampled exact edge curves
        /// for `operands` (never proxy mesh triangle edges).
        AnalyzeExactEdges { operands: Vec<OperandRefV1> },
    }

    impl FamilyServiceRequestV1 {
        pub const fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::AnalyzeExactEdges { .. } => FamilyServiceKindV1::AnalyzeExactEdges,
            }
        }
    }

    /// Service kind discriminator.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        AnalyzeExactEdges,
    }

    /// Correlation binding one service request to its reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Bounded service request.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Exact-topology service reply payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        ExactBrepAnalyzed { objects: Vec<ExactBrepObjectSpec> },
        NamedRefusal(NamedRefusal),
    }

    /// Bounded service reply.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Discriminated event payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// Bounded event fed to [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Interactive actions offered at prompts.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        SetShowMode,
        SetEdgeColor,
        AddObjects,
        RemoveObjects,
        ZoomAll,
        ZoomCurrent,
        ZoomNext,
        ZoomPrevious,
        Mark,
        Done,
        Cancel,
    }

    /// Display-only overlay state emitted while inspecting analyzed objects.
    #[derive(Clone, Debug, PartialEq)]
    pub struct OverlaySnapshotV1 {
        pub show_mode: EdgeFilterMode,
        pub edge_color: RgbaColorV1,
        pub counts: EdgeCounts,
        pub report_summary: String,
        pub displayed_edge_count: usize,
        pub displayed_polylines: Vec<Vec<Point3>>,
        pub zoom_cursor: Option<usize>,
        pub last_zoom: Option<ZoomResult>,
    }

    /// Prompt the session is waiting on.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPromptV1 {
        SelectObjects {
            label: &'static str,
            options: ShowEdgesOptionsV1,
        },
        InspectOverlay {
            label: &'static str,
            options: ShowEdgesOptionsV1,
            overlay: OverlaySnapshotV1,
        },
    }

    /// Why an accepted event produced no change (unused directly; `Cancelled` / `NoNewRecord` used).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// Undo history intent of a plan.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        /// Overlay inspection and cancellation never add an Undo record.
        NoNewRecord,
        /// `Mark` creates all endpoint point objects in one Undo step.
        ExistingSingleRecordOnApply,
    }

    /// Operation-specific plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        /// `Enter` closed the overlay panel without creating objects (`NoNewRecord`).
        OverlayClosed {
            options: ShowEdgesOptionsV1,
            counts: EdgeCounts,
            report_summary: String,
        },
        /// `Mark` emits exact edge-end point objects in one Undo step.
        MarkEdgeEnds {
            options: ShowEdgesOptionsV1,
            counts: EdgeCounts,
            report_summary: String,
            mark_points: Vec<EdgeEndpointMark>,
        },
    }

    /// Immutable intent plan emitted on completion (`Enter` or `Mark`).
    #[derive(Clone, Debug, PartialEq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<ObjectIdV1>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    impl PlanV1 {
        /// Validates version, identity, bounds, history intent, and family invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "ShowEdges: unsupported plan schema version",
                    false,
                ));
            }
            let correlation = Some(self.correlation);
            validate_identity(&self.correlation)?;
            let operands = operand_records(&self.expected_operands).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "ShowEdges: the plan record count overflows",
                    false,
                )
            })?;
            let output_instances = match &self.family {
                FamilyPlanV1::OverlayClosed { .. } => 0usize,
                FamilyPlanV1::MarkEdgeEnds { mark_points, .. } => mark_points.len(),
            };
            if output_instances > MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "ShowEdges: mark point count exceeds output-instance limit",
                    false,
                ));
            }
            let records = operands
                .checked_add(self.consume_ids.len())
                .and_then(|v| v.checked_add(output_instances))
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Plan,
                        "ShowEdges: the plan record count overflows",
                        false,
                    )
                })?;
            if records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "ShowEdges: the plan exceeds the record limit",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::ConsumeIds,
                    "ShowEdges: diagnostic command never consumes source objects",
                    false,
                ));
            }
            for operand in &self.expected_operands {
                validate_operand(operand)?;
            }
            match &self.family {
                FamilyPlanV1::OverlayClosed { report_summary, .. } => {
                    if self.history_intent != HistoryIntentV1::NoNewRecord {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            correlation,
                            FamilyFieldV1::Plan,
                            "ShowEdges: OverlayClosed requires NoNewRecord history intent",
                            false,
                        ));
                    }
                    if report_summary.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Plan,
                            "ShowEdges: report summary exceeds text limit",
                            false,
                        ));
                    }
                }
                FamilyPlanV1::MarkEdgeEnds {
                    report_summary,
                    mark_points,
                    ..
                } => {
                    if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            correlation,
                            FamilyFieldV1::Plan,
                            "ShowEdges: Mark requires ExistingSingleRecordOnApply history intent",
                            false,
                        ));
                    }
                    if mark_points.is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NoMatchingEdges,
                            correlation,
                            FamilyFieldV1::Plan,
                            "ShowEdges: Mark requires at least one endpoint",
                            false,
                        ));
                    }
                    if report_summary.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Plan,
                            "ShowEdges: report summary exceeds text limit",
                            false,
                        ));
                    }
                    let expected_ids: BTreeSet<ObjectIdV1> = self
                        .expected_operands
                        .iter()
                        .map(|op| op.object_id)
                        .collect();
                    for mark in mark_points {
                        if mark.object_id == [0; 16] {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                correlation,
                                FamilyFieldV1::Plan,
                                "ShowEdges: mark object identity is nil",
                                false,
                            ));
                        }
                        if !expected_ids.contains(&mark.object_id) {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                correlation,
                                FamilyFieldV1::Plan,
                                "ShowEdges: mark object identity is not in expected_operands",
                                false,
                            ));
                        }
                        if !mark.position.iter().all(|v| v.is_finite()) {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::NonFinite,
                                correlation,
                                FamilyFieldV1::Plan,
                                "ShowEdges: mark point coordinate is non-finite",
                                false,
                            ));
                        }
                    }
                }
            }
            Ok(())
        }
    }

    /// Typed outcome of one step.
    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)]
    pub enum StepOutcomeV1 {
        AwaitInput {
            prompt: FamilyPromptV1,
            diagnostic: Option<ErrorV1>,
            actions: Vec<ActionV1>,
        },
        AwaitService {
            request: ServiceRequestV1,
        },
        Ready {
            plan: PlanV1,
        },
        NoChange {
            reason: FamilyNoChangeV1,
        },
        Refused {
            error: ErrorV1,
            terminal: bool,
        },
        Cancelled,
    }

    /// One step reply. Always schema version 1.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        SelectObjects,
        AwaitService,
        InspectOverlay,
        Closed,
    }

    /// One independent `ShowEdges` session.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        options: ShowEdgesOptionsV1,
        selected_operands: Vec<OperandRefV1>,
        analyzed_objects: Vec<ExactBrepObjectSpec>,
        report: ShowEdgesReport,
        zoom_cursor: Option<usize>,
        last_zoom: Option<ZoomResult>,
        history_intent: HistoryIntentV1,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate initial snapshot and begin `ShowEdges`.
        ///
        /// If `input.operands` is empty, prompts `"Select objects:"`.
        /// If `input.operands` is non-empty (preselection), requests exact B-rep
        /// topology analysis immediately via `StepOutcomeV1::AwaitService`.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let empty_report = ShowEdgesReport {
                counts: EdgeCounts::default(),
                edges: Vec::new(),
            };
            let mut session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                options: input.family.options,
                selected_operands: Vec::new(),
                analyzed_objects: Vec::new(),
                report: empty_report,
                zoom_cursor: None,
                last_zoom: None,
                history_intent: HistoryIntentV1::NoNewRecord,
                stage: StageV1::SelectObjects,
                pending: None,
                next_service_id: 1,
            };

            let outcome = if input.operands.is_empty() {
                StepOutcomeV1::AwaitInput {
                    prompt: session.select_prompt(),
                    diagnostic: None,
                    actions: vec![
                        ActionV1::SetShowMode,
                        ActionV1::SetEdgeColor,
                        ActionV1::Cancel,
                    ],
                }
            } else {
                let unique = deduplicate_operands(input.operands);
                session.selected_operands = unique;
                let request = session.begin_analysis_request()?;
                StepOutcomeV1::AwaitService { request }
            };

            Ok((
                session,
                StepV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation,
                    outcome,
                },
            ))
        }

        /// Current persistent options (`Show` mode and overlay edge color).
        pub fn options(&self) -> ShowEdgesOptionsV1 {
            self.options
        }

        /// Current aggregate edge counts.
        pub fn counts(&self) -> EdgeCounts {
            self.report.counts
        }

        /// Canonical `"N naked edges, M non-manifold edges"` report string.
        pub fn report_summary(&self) -> String {
            self.report.summary()
        }

        /// Detailed diagnostic summary including total exact edges.
        pub fn detailed_summary(&self) -> String {
            self.report.detailed_summary()
        }

        /// Document history intent (`NoNewRecord` unless `Mark` emitted a plan).
        pub fn history_intent(&self) -> HistoryIntentV1 {
            self.history_intent
        }

        /// Selected object operands currently tracked in this session.
        pub fn selected_operands(&self) -> &[OperandRefV1] {
            &self.selected_operands
        }

        /// True once the session is closed (cancelled, refused terminally, or ready).
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// Outstanding service request, if awaiting exact-topology analysis.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// Last accepted event correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Current overlay snapshot (if inspected).
        pub fn overlay_snapshot(&self) -> OverlaySnapshotV1 {
            let polylines = self
                .report
                .overlay_polylines(self.options.show_mode)
                .into_iter()
                .map(|p| p.to_vec())
                .collect::<Vec<_>>();
            OverlaySnapshotV1 {
                show_mode: self.options.show_mode,
                edge_color: self.options.edge_color,
                counts: self.report.counts,
                report_summary: self.report.summary(),
                displayed_edge_count: polylines.len(),
                displayed_polylines: polylines,
                zoom_cursor: self.zoom_cursor,
                last_zoom: self.last_zoom,
            }
        }

        /// Advance the session by one event. On `Err`, session state and request watermark are unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "ShowEdges: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "ShowEdges: unsupported event schema version",
                ));
            }
            validate_event_bounds(&event)?;
            let is_cancel = matches!(&event.value, EventValueV1::Parsed(ParsedInputV1::Cancel));
            self.admit(&event.correlation, is_cancel)?;
            let correlation = event.correlation;
            let mut next = self.clone();
            next.correlation = correlation;
            let outcome = match event.value {
                EventValueV1::Parsed(input) => next.feed_parsed(input)?,
                EventValueV1::ServiceReply(reply) => next.feed_reply(reply, &correlation)?,
            };
            match &outcome {
                StepOutcomeV1::Ready { plan } => {
                    next.history_intent = plan.history_intent;
                    next.stage = StageV1::Closed;
                    next.pending = None;
                }
                StepOutcomeV1::NoChange { .. }
                | StepOutcomeV1::Cancelled
                | StepOutcomeV1::Refused { terminal: true, .. } => {
                    next.history_intent = HistoryIntentV1::NoNewRecord;
                    next.stage = StageV1::Closed;
                    next.pending = None;
                }
                StepOutcomeV1::AwaitInput { .. }
                | StepOutcomeV1::AwaitService { .. }
                | StepOutcomeV1::Refused {
                    terminal: false, ..
                } => {}
            }
            *self = next;
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome,
            })
        }

        fn select_prompt(&self) -> FamilyPromptV1 {
            FamilyPromptV1::SelectObjects {
                label: PROMPT_SELECT_OBJECTS,
                options: self.options,
            }
        }

        fn inspect_prompt(&self) -> FamilyPromptV1 {
            FamilyPromptV1::InspectOverlay {
                label: PROMPT_INSPECT_OVERLAY,
                options: self.options,
                overlay: self.overlay_snapshot(),
            }
        }

        fn overlay_actions() -> Vec<ActionV1> {
            vec![
                ActionV1::SetShowMode,
                ActionV1::SetEdgeColor,
                ActionV1::AddObjects,
                ActionV1::RemoveObjects,
                ActionV1::ZoomAll,
                ActionV1::ZoomCurrent,
                ActionV1::ZoomNext,
                ActionV1::ZoomPrevious,
                ActionV1::Mark,
                ActionV1::Done,
                ActionV1::Cancel,
            ]
        }

        fn error(
            &self,
            code: ErrorCodeV1,
            correlation: Option<CorrelationV1>,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> ErrorV1 {
            ErrorV1::new(code, correlation, field, diagnostic, false)
        }

        fn retry_select(
            &self,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt: self.select_prompt(),
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
                actions: vec![
                    ActionV1::SetShowMode,
                    ActionV1::SetEdgeColor,
                    ActionV1::Cancel,
                ],
            }
        }

        fn retry_inspect(
            &self,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt: self.inspect_prompt(),
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
                actions: Self::overlay_actions(),
            }
        }

        fn admit(&self, correlation: &CorrelationV1, is_cancel: bool) -> Result<(), ErrorV1> {
            if correlation.session_id != self.session_id
                || correlation.document_id != self.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "ShowEdges: the event belongs to another session or document",
                ));
            }
            if is_cancel {
                if correlation.document_revision < self.revision {
                    return Err(self.error(
                        ErrorCodeV1::StaleRevision,
                        Some(*correlation),
                        FamilyFieldV1::DocumentRevision,
                        "ShowEdges: the document revision is stale",
                    ));
                }
            } else if correlation.document_revision != self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "ShowEdges: the document revision changed since analysis began",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "ShowEdges: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "ShowEdges: the request was already accepted",
                ));
            }
            if self
                .correlation
                .request_id
                .checked_add(1)
                .is_none_or(|next| next != correlation.request_id)
            {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "ShowEdges: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn begin_analysis_request(&mut self) -> Result<ServiceRequestV1, ErrorV1> {
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "ShowEdges: the service request counter is exhausted",
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::AnalyzeExactEdges,
                },
                request: FamilyServiceRequestV1::AnalyzeExactEdges {
                    operands: self.selected_operands.clone(),
                },
            };
            self.stage = StageV1::AwaitService;
            self.pending = Some(request.clone());
            Ok(request)
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::AwaitService {
                return match input {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    _ => Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(self.correlation),
                        FamilyFieldV1::ServiceReply,
                        "ShowEdges: a service reply is required",
                    )),
                };
            }

            // Map `Text` into structured commands when possible.
            let mapped = match input {
                ParsedInputV1::Text(ref raw) => match parse_text_command(raw) {
                    Some(cmd) => cmd,
                    None => {
                        return Ok(match self.stage {
                            StageV1::SelectObjects => self.retry_select(
                                ErrorCodeV1::UnsupportedRoute,
                                FamilyFieldV1::Text,
                                "ShowEdges: unrecognized option text at selection prompt",
                            ),
                            StageV1::InspectOverlay => self.retry_inspect(
                                ErrorCodeV1::UnsupportedRoute,
                                FamilyFieldV1::Text,
                                "ShowEdges: unrecognized option text",
                            ),
                            StageV1::AwaitService | StageV1::Closed => unreachable!(),
                        });
                    }
                },
                other => other,
            };

            match self.stage {
                StageV1::SelectObjects => self.feed_select_stage(mapped),
                StageV1::InspectOverlay => self.feed_inspect_stage(mapped),
                StageV1::AwaitService | StageV1::Closed => unreachable!(),
            }
        }

        fn feed_select_stage(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            match input {
                ParsedInputV1::Cancel | ParsedInputV1::Enter => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Select(operands) | ParsedInputV1::AddObjects(operands) => {
                    if operands.is_empty() {
                        return Ok(self.retry_select(
                            ErrorCodeV1::EmptySelection,
                            FamilyFieldV1::Selection,
                            "ShowEdges: select at least one object",
                        ));
                    }
                    self.selected_operands = deduplicate_operands(operands);
                    let request = self.begin_analysis_request()?;
                    Ok(StepOutcomeV1::AwaitService { request })
                }
                ParsedInputV1::SetShowMode(mode) => {
                    self.options.show_mode = mode;
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: self.select_prompt(),
                        diagnostic: None,
                        actions: vec![
                            ActionV1::SetShowMode,
                            ActionV1::SetEdgeColor,
                            ActionV1::Cancel,
                        ],
                    })
                }
                ParsedInputV1::SetEdgeColor(color) => {
                    self.options.edge_color = color;
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: self.select_prompt(),
                        diagnostic: None,
                        actions: vec![
                            ActionV1::SetShowMode,
                            ActionV1::SetEdgeColor,
                            ActionV1::Cancel,
                        ],
                    })
                }
                ParsedInputV1::RemoveObjects(_) | ParsedInputV1::Zoom(_) | ParsedInputV1::Mark => {
                    Ok(self.retry_select(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Selection,
                        "ShowEdges: select objects first",
                    ))
                }
                ParsedInputV1::Text(_) => unreachable!("Text handled in feed_parsed"),
            }
        }

        fn feed_inspect_stage(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => {
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation: self.correlation,
                        expected_operands: self.selected_operands.clone(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::NoNewRecord,
                        family: FamilyPlanV1::OverlayClosed {
                            options: self.options,
                            counts: self.report.counts,
                            report_summary: self.report.summary(),
                        },
                    };
                    plan.validate()?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
                ParsedInputV1::SetShowMode(mode) => {
                    self.options.show_mode = mode;
                    self.zoom_cursor = None;
                    self.last_zoom = None;
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: self.inspect_prompt(),
                        diagnostic: None,
                        actions: Self::overlay_actions(),
                    })
                }
                ParsedInputV1::SetEdgeColor(color) => {
                    self.options.edge_color = color;
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: self.inspect_prompt(),
                        diagnostic: None,
                        actions: Self::overlay_actions(),
                    })
                }
                ParsedInputV1::AddObjects(operands) | ParsedInputV1::Select(operands) => {
                    if operands.is_empty() {
                        return Ok(self.retry_inspect(
                            ErrorCodeV1::EmptySelection,
                            FamilyFieldV1::Selection,
                            "ShowEdges: select at least one object to add",
                        ));
                    }
                    let mut merged = self.selected_operands.clone();
                    let mut index_by_id: BTreeMap<ObjectIdV1, usize> = merged
                        .iter()
                        .enumerate()
                        .map(|(idx, op)| (op.object_id, idx))
                        .collect();
                    for op in operands {
                        if let Some(&idx) = index_by_id.get(&op.object_id) {
                            if let Some(slot) = merged.get_mut(idx) {
                                *slot = op;
                            }
                        } else {
                            let idx = merged.len();
                            index_by_id.insert(op.object_id, idx);
                            merged.push(op);
                        }
                    }
                    validate_operand_budget(
                        &merged,
                        self.correlation,
                        FamilyFieldV1::Operand,
                        "ShowEdges: combined selection exceeds the record limit",
                    )?;
                    self.selected_operands = merged;
                    let request = self.begin_analysis_request()?;
                    Ok(StepOutcomeV1::AwaitService { request })
                }
                ParsedInputV1::RemoveObjects(remove_ids) => {
                    if remove_ids.is_empty() {
                        return Ok(self.retry_inspect(
                            ErrorCodeV1::EmptySelection,
                            FamilyFieldV1::Selection,
                            "ShowEdges: specify at least one object to remove",
                        ));
                    }
                    let remove_set: BTreeSet<ObjectIdV1> = remove_ids.into_iter().collect();
                    self.selected_operands
                        .retain(|op| !remove_set.contains(&op.object_id));
                    self.analyzed_objects
                        .retain(|obj| !remove_set.contains(&obj.object_id));
                    self.report = analyze_brep_objects(&self.analyzed_objects).map_err(|e| {
                        self.error(
                            ErrorCodeV1::InvalidTopology,
                            Some(self.correlation),
                            FamilyFieldV1::ServiceReply,
                            &format!("ShowEdges: failed to recompute edge diagnostics ({e:?})"),
                        )
                    })?;
                    self.zoom_cursor = None;
                    self.last_zoom = None;
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: self.inspect_prompt(),
                        diagnostic: None,
                        actions: Self::overlay_actions(),
                    })
                }
                ParsedInputV1::Zoom(target) => {
                    match self
                        .report
                        .zoom(self.options.show_mode, target, self.zoom_cursor)
                    {
                        Some(zoom) => {
                            self.zoom_cursor = zoom.cursor;
                            self.last_zoom = Some(zoom);
                            Ok(StepOutcomeV1::AwaitInput {
                                prompt: self.inspect_prompt(),
                                diagnostic: None,
                                actions: Self::overlay_actions(),
                            })
                        }
                        None => Ok(self.retry_inspect(
                            ErrorCodeV1::NoMatchingEdges,
                            FamilyFieldV1::Option,
                            "ShowEdges: no matching edges to zoom",
                        )),
                    }
                }
                ParsedInputV1::Mark => {
                    let marks = self.report.mark_endpoints(self.options.show_mode);
                    if marks.is_empty() {
                        return Ok(self.retry_inspect(
                            ErrorCodeV1::NoMatchingEdges,
                            FamilyFieldV1::Option,
                            "ShowEdges: no matching edges to mark",
                        ));
                    }
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION,
                        correlation: self.correlation,
                        expected_operands: self.selected_operands.clone(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::MarkEdgeEnds {
                            options: self.options,
                            counts: self.report.counts,
                            report_summary: self.report.summary(),
                            mark_points: marks,
                        },
                    };
                    plan.validate()?;
                    Ok(StepOutcomeV1::Ready { plan })
                }
                ParsedInputV1::Text(_) => unreachable!("Text handled in feed_parsed"),
            }
        }

        fn feed_reply(
            &mut self,
            reply: ServiceReplyV1,
            event: &CorrelationV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(request) = self.pending.clone() else {
                return Err(self.error(
                    ErrorCodeV1::UnexpectedService,
                    Some(*event),
                    FamilyFieldV1::ServiceReply,
                    "ShowEdges: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "ShowEdges: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "ShowEdges: the service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "ShowEdges: the service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "ShowEdges: the service reply does not answer this request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "ShowEdges: the service reply has the wrong kind",
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    refusal.error.validate()?;
                    if let Some(error_correlation) = refusal.error.correlation {
                        if error_correlation.session_id != self.session_id
                            || error_correlation.document_id != self.document_id
                        {
                            return Err(self.error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "ShowEdges: the service refusal belongs to another session or document",
                            ));
                        }
                    }
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::ExactBrepAnalyzed { mut objects } => {
                    let expected_ids: BTreeSet<ObjectIdV1> = self
                        .selected_operands
                        .iter()
                        .map(|op| op.object_id)
                        .collect();
                    let mut seen_ids = BTreeSet::new();
                    for obj in &objects {
                        if obj.object_id == [0; 16] || !seen_ids.insert(obj.object_id) {
                            return Err(self.error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "ShowEdges: analyzed objects contain nil or duplicate identity",
                            ));
                        }
                    }
                    if seen_ids != expected_ids {
                        return Err(self.error(
                            ErrorCodeV1::ReplyMismatch,
                            Some(*event),
                            FamilyFieldV1::ServiceReply,
                            "ShowEdges: analyzed objects do not match requested operands",
                        ));
                    }

                    let report = analyze_brep_objects(&objects).map_err(|err| {
                        let code = match err {
                            narwhal_pure_core::show_edges::ShowEdgesError::LimitExceeded => {
                                ErrorCodeV1::LimitExceeded
                            }
                            narwhal_pure_core::show_edges::ShowEdgesError::NonFiniteCoordinate => {
                                ErrorCodeV1::NonFinite
                            }
                            narwhal_pure_core::show_edges::ShowEdgesError::NilObjectId => {
                                ErrorCodeV1::InvalidIdentity
                            }
                            _ => ErrorCodeV1::InvalidTopology,
                        };
                        self.error(
                            code,
                            Some(*event),
                            FamilyFieldV1::ServiceReply,
                            &format!("ShowEdges: exact edge analysis refused ({err:?})"),
                        )
                    })?;

                    // Drop ignored display proxies after exact-topology validation so
                    // interactive overlay updates never retain or clone proxy meshes.
                    for obj in &mut objects {
                        obj.display_proxy = None;
                    }
                    self.analyzed_objects = objects;
                    self.report = report;
                    self.zoom_cursor = None;
                    self.last_zoom = None;
                    self.pending = None;
                    self.stage = StageV1::InspectOverlay;
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: self.inspect_prompt(),
                        diagnostic: None,
                        actions: Self::overlay_actions(),
                    })
                }
            }
        }
    }

    fn parse_text_command(raw: &str) -> Option<ParsedInputV1> {
        let word = raw.trim();
        if word.eq_ignore_ascii_case("All") || word.eq_ignore_ascii_case("Show=All") {
            return Some(ParsedInputV1::SetShowMode(EdgeFilterMode::All));
        }
        if word.eq_ignore_ascii_case("Naked") || word.eq_ignore_ascii_case("Show=Naked") {
            return Some(ParsedInputV1::SetShowMode(EdgeFilterMode::Naked));
        }
        if word.eq_ignore_ascii_case("NonManifold") || word.eq_ignore_ascii_case("Show=NonManifold")
        {
            return Some(ParsedInputV1::SetShowMode(EdgeFilterMode::NonManifold));
        }
        if word.eq_ignore_ascii_case("ZoomAll") || word.eq_ignore_ascii_case("Zoom=All") {
            return Some(ParsedInputV1::Zoom(ZoomTarget::All));
        }
        if word.eq_ignore_ascii_case("ZoomCurrent") || word.eq_ignore_ascii_case("Zoom=Current") {
            return Some(ParsedInputV1::Zoom(ZoomTarget::Current));
        }
        if word.eq_ignore_ascii_case("ZoomNext") || word.eq_ignore_ascii_case("Zoom=Next") {
            return Some(ParsedInputV1::Zoom(ZoomTarget::Next));
        }
        if word.eq_ignore_ascii_case("ZoomPrevious") || word.eq_ignore_ascii_case("Zoom=Previous") {
            return Some(ParsedInputV1::Zoom(ZoomTarget::Previous));
        }
        if word.eq_ignore_ascii_case("Mark") {
            return Some(ParsedInputV1::Mark);
        }
        None
    }

    fn deduplicate_operands(operands: Vec<OperandRefV1>) -> Vec<OperandRefV1> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::with_capacity(operands.len());
        for op in operands {
            if seen.insert(op.object_id) {
                out.push(op);
            }
        }
        out
    }

    fn validate_identity(correlation: &CorrelationV1) -> Result<(), ErrorV1> {
        if correlation.session_id == 0
            || correlation.request_id == 0
            || correlation.document_id == [0; 16]
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(*correlation),
                FamilyFieldV1::Correlation,
                "ShowEdges: the correlation identity is nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operand(operand: &OperandRefV1) -> Result<(), ErrorV1> {
        if operand.object_id == [0; 16] {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                None,
                FamilyFieldV1::Operand,
                "ShowEdges: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "ShowEdges: a component owner identity is nil",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn operand_records(operands: &[OperandRefV1]) -> Option<usize> {
        let mut records = 0usize;
        for operand in operands {
            records = records.checked_add(1)?;
            if operand.component.is_some() {
                records = records.checked_add(1)?;
            }
        }
        Some(records)
    }

    fn validate_operand_budget(
        operands: &[OperandRefV1],
        correlation: CorrelationV1,
        field: FamilyFieldV1,
        diagnostic: &str,
    ) -> Result<(), ErrorV1> {
        let records = operand_records(operands).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                field,
                diagnostic,
                false,
            )
        })?;
        if records > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(correlation),
                field,
                diagnostic,
                false,
            ));
        }
        Ok(())
    }

    fn validate_input(input: &InputV1) -> Result<(), ErrorV1> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "ShowEdges: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "ShowEdges: begin uses request 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "ShowEdges: the operand list exceeds the record limit",
        )?;
        for operand in &input.operands {
            validate_operand(operand)?;
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "ShowEdges: the input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "ShowEdges: the input frame disagrees with the family cplane",
                    false,
                ));
            }
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "ShowEdges: the construction plane is not finite",
                false,
            ));
        }
        match input.family.operation {
            ShowEdgesOperationV1::ShowEdges => {}
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let correlation = event.correlation;
        match &event.value {
            EventValueV1::Parsed(input) => match input {
                ParsedInputV1::Text(text) => {
                    if text.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Text,
                            "ShowEdges: the text exceeds the text limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) | ParsedInputV1::AddObjects(operands) => {
                    validate_operand_budget(
                        operands,
                        correlation,
                        FamilyFieldV1::Operand,
                        "ShowEdges: the selection exceeds the record limit",
                    )?;
                    for operand in operands {
                        validate_operand(operand)?;
                    }
                }
                ParsedInputV1::RemoveObjects(ids) => {
                    if ids.len() > MAX_RECORDS {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Operand,
                            "ShowEdges: the removal list exceeds the record limit",
                            false,
                        ));
                    }
                    for id in ids {
                        if *id == [0; 16] {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::InvalidIdentity,
                                Some(correlation),
                                FamilyFieldV1::Operand,
                                "ShowEdges: a removal object identity is nil",
                                false,
                            ));
                        }
                    }
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::SetShowMode(_)
                | ParsedInputV1::SetEdgeColor(_)
                | ParsedInputV1::Zoom(_)
                | ParsedInputV1::Mark => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "ShowEdges: unsupported service reply schema version",
                        false,
                    ));
                }
                if let FamilyServiceResultV1::ExactBrepAnalyzed { objects } = &reply.result {
                    let mut total_records = objects.len();
                    let mut total_poly_points = 0usize;
                    let mut payload_bytes = 0usize;
                    let over_limit = || {
                        ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::ServiceReply,
                            "ShowEdges: analyzed objects exceed the record or payload limit",
                            false,
                        )
                    };
                    if total_records > MAX_RECORDS {
                        return Err(over_limit());
                    }
                    for obj in objects {
                        total_records = total_records
                            .checked_add(obj.master_edges.len())
                            .ok_or_else(over_limit)?;
                        if total_records > MAX_RECORDS {
                            return Err(over_limit());
                        }
                        for edge in &obj.master_edges {
                            total_records = total_records
                                .checked_add(edge.face_trims.len())
                                .ok_or_else(over_limit)?;
                            if total_records > MAX_RECORDS {
                                return Err(over_limit());
                            }
                            total_poly_points = total_poly_points
                                .checked_add(edge.overlay_polyline.len())
                                .ok_or_else(over_limit)?;
                            if total_poly_points > MAX_TOTAL_POLYLINE_POINTS {
                                return Err(over_limit());
                            }
                            let trim_bytes = edge
                                .face_trims
                                .len()
                                .checked_mul(size_of::<u32>())
                                .ok_or_else(over_limit)?;
                            let poly_bytes = edge
                                .overlay_polyline
                                .len()
                                .checked_mul(size_of::<Point3>())
                                .ok_or_else(over_limit)?;
                            payload_bytes = payload_bytes
                                .checked_add(trim_bytes)
                                .and_then(|v| v.checked_add(poly_bytes))
                                .ok_or_else(over_limit)?;
                            if payload_bytes > MAX_PAYLOAD_BYTES {
                                return Err(over_limit());
                            }
                        }
                        if let Some(proxy) = &obj.display_proxy {
                            let vert_bytes = proxy
                                .vertices
                                .len()
                                .checked_mul(size_of::<Point3>())
                                .ok_or_else(over_limit)?;
                            let tri_bytes = proxy
                                .triangles
                                .len()
                                .checked_mul(size_of::<[u32; 3]>())
                                .ok_or_else(over_limit)?;
                            payload_bytes = payload_bytes
                                .checked_add(vert_bytes)
                                .and_then(|v| v.checked_add(tri_bytes))
                                .ok_or_else(over_limit)?;
                            if payload_bytes > MAX_PAYLOAD_BYTES {
                                return Err(over_limit());
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
