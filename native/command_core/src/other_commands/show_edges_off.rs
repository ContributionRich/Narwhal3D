//! SPDX-License-Identifier: GPL-3.0-or-later
//! Offline native V1 command-state and planning foundation for `ShowEdgesOff`
//! (Issue `#982`).
//!
//! `ShowEdgesOff` turns off the display-only `ShowEdges` topology diagnostics
//! overlay and closes the `ShowEdges` panel without prompting, without creating
//! an Undo record (`HistoryIntentV1::NoNewRecord`), and without mutating any
//! document geometry or object records (`consume_ids` is always empty).
//!
//! # Honest Activation Boundary
//!
//! This module is an **offline Rust library foundation** under
//! `other_commands::show_edges_off::v1`. It does **not** allocate a production
//! `CommandId`, set `Executor::Native`, add C ABI exports, modify `catalog.rs`
//! or `commands.py`, or mutate host UI/viewport state directly. Host catalog
//! and panel wiring remain deferred until `ShowEdgesOff` is registered in the
//! host command registry.
//!
//! # OURS Compatibility Choices
//!
//! - The V1 record shapes, correlation rules, `OverlayStateV1` snapshot model,
//!   and resource bounds (`MAX_RECORDS`, `MAX_OUTPUT_INSTANCES`,
//!   `MAX_TEXT_BYTES`, `MAX_AGGREGATE_PAYLOAD_BYTES`) are OURS contract bounds.
//! - `MSG_OVERLAY_ALREADY_OFF` is OURS status wording for an idempotent
//!   `ShowEdgesOff` invocation when the overlay and panel are already off.

/// Version 1 offline Rust contract for `ShowEdgesOff`.
pub mod v1 {
    use std::collections::BTreeSet;

    /// Required V1 schema version for all inputs, events, steps, plans, and errors.
    pub const SCHEMA_VERSION: u32 = 1;

    /// OURS V1 bound: maximum total records across nested operand, component,
    /// overlay entry, edge index, and cleared object ID lists.
    pub const MAX_RECORDS: usize = 65_536;

    /// OURS V1 bound: maximum planned geometry output instances (`ShowEdgesOff`
    /// is display-only and always emits 0).
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS V1 bound: maximum UTF-8 byte length of any single text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;

    /// OURS V1 bound: maximum aggregate text/blob/token payload bytes in one envelope.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES: usize = 33_554_432;

    /// OURS status message emitted when `ShowEdgesOff` runs while already off.
    pub const MSG_OVERLAY_ALREADY_OFF: &str = "ShowEdges overlay is already off.";

    /// Fixed 3D coordinate triple in model units.
    pub type Point3 = [f64; 3];

    /// Non-nil 16-byte stable object identifier.
    pub type ObjectIdV1 = [u8; 16];

    /// Non-nil 16-byte stable document identifier.
    pub type DocumentIdV1 = [u8; 16];

    const NIL_ID: [u8; 16] = [0u8; 16];

    /// Caller-supplied session-local correlation metadata.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: DocumentIdV1,
        pub document_revision: u64,
    }

    /// Sub-object component kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Stable reference to a sub-object component.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Stable reference to a document operand by ID and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
        /// The default construction plane used when the host reports none.
        pub const WORLD_TOP: Self = Self {
            origin: [0.0; 3],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };

        /// Returns `true` when every coordinate component is finite.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }
    }

    /// Which edge-diagnostic display mode `ShowEdges` was showing.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum EdgeOverlayModeV1 {
        AllEdges,
        NakedEdges,
        NonManifoldEdges,
    }

    /// One object's tracked edges in the display-only `ShowEdges` overlay.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ShowEdgesEntryV1 {
        pub object_id: ObjectIdV1,
        pub edge_indices: Vec<u32>,
        pub mode: EdgeOverlayModeV1,
    }

    /// Display-only `ShowEdges` overlay and diagnostic panel state.
    #[derive(Clone, Debug, PartialEq, Eq, Default)]
    pub struct OverlayStateV1 {
        pub overlay_active: bool,
        pub panel_open: bool,
        pub mode: Option<EdgeOverlayModeV1>,
        pub entries: Vec<ShowEdgesEntryV1>,
    }

    impl OverlayStateV1 {
        /// Creates a clean off-state overlay with an empty entry list and closed panel.
        pub fn new_off() -> Self {
            Self::default()
        }

        /// Builds a validated active `ShowEdges` overlay state for tests and host snapshots.
        pub fn with_show_edges(
            mode: EdgeOverlayModeV1,
            entries: Vec<ShowEdgesEntryV1>,
            panel_open: bool,
        ) -> Result<Self, ErrorV1> {
            let state = Self {
                overlay_active: true,
                panel_open,
                mode: Some(mode),
                entries,
            };
            state.validate(None)?;
            Ok(state)
        }

        /// Returns `true` if the overlay, panel, mode, or tracked entry list is currently active.
        pub fn is_on(&self) -> bool {
            self.overlay_active
                || self.panel_open
                || self.mode.is_some()
                || !self.entries.is_empty()
        }

        /// Returns `true` when the overlay is inactive, panel is closed, and entry list is empty.
        pub fn is_off_and_empty(&self) -> bool {
            !self.overlay_active
                && !self.panel_open
                && self.mode.is_none()
                && self.entries.is_empty()
        }

        /// Total number of tracked objects in the overlay.
        pub fn object_count(&self) -> usize {
            self.entries.len()
        }

        /// Total number of tracked edge indices across all overlay entries.
        pub fn edge_count(&self) -> usize {
            self.entries
                .iter()
                .map(|entry| entry.edge_indices.len())
                .sum()
        }

        /// Validates structural identities and record bounds for this overlay state.
        pub fn validate(&self, correlation: Option<CorrelationV1>) -> Result<(), ErrorV1> {
            let mut records = 0usize;
            validate_overlay_records(self, correlation, &mut records)
        }

        /// Applies one `ShowEdgesOff` step outcome to this overlay state.
        pub fn apply_clear(&mut self, step: &StepV1) -> Result<ClearTransitionReportV1, ErrorV1> {
            apply_clear(self, step)
        }
    }

    /// Report describing the result of applying a `ShowEdgesOff` step to [`OverlayStateV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ClearTransitionReportV1 {
        pub cleared_object_count: usize,
        pub cleared_edge_count: usize,
        pub panel_closed: bool,
        pub undo_records_added: u64,
        pub document_mutations: u64,
    }

    /// Operation admitted by this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ShowEdgesOffOperationV1 {
        ShowEdgesOff,
    }

    /// Family-specific initial snapshot for `ShowEdgesOff`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyInputV1 {
        pub operation: ShowEdgesOffOperationV1,
        pub overlay: OverlayStateV1,
    }

    /// Complete versioned initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Parsed interactive input variants for [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
    }

    /// Family service kind (constructible refusal control only; `ShowEdgesOff`
    /// never issues a service request).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        NoService,
    }

    /// Correlation metadata for a service request or reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: DocumentIdV1,
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Family service request variant (constructible refusal control only).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        NoService,
    }

    /// Family service reply payload (constructible refusal control only).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceResultV1 {
        Unsolicited,
    }

    /// Versioned service request envelope (never emitted by `ShowEdgesOff`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Versioned service reply envelope (constructible refusal control only).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Event payload variants for [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// Versioned event delivered to [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Family prompt enum (`ShowEdgesOff` has no prompts).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        None,
    }

    /// Family session action enum (`ShowEdgesOff` declares no session actions).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        None,
    }

    /// Reason for an idempotent no-op completion when the overlay is already off.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        OverlayAlreadyOff { history_intent: HistoryIntentV1 },
    }

    impl FamilyNoChangeV1 {
        /// OURS status text for an already-off `ShowEdges` overlay.
        pub const fn message(self) -> &'static str {
            match self {
                Self::OverlayAlreadyOff { .. } => MSG_OVERLAY_ALREADY_OFF,
            }
        }

        /// Undo history intent preserved by this no-op completion.
        pub const fn history_intent(self) -> HistoryIntentV1 {
            match self {
                Self::OverlayAlreadyOff { history_intent } => history_intent,
            }
        }
    }

    /// Document history-record intent carried by [`PlanV1`] and [`FamilyNoChangeV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Family-specific immutable display-only plan payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPlanV1 {
        ShowEdgesOff {
            clear_overlay: bool,
            close_panel: bool,
            cleared_mode: Option<EdgeOverlayModeV1>,
            cleared_object_ids: Vec<ObjectIdV1>,
            cleared_edge_count: usize,
        },
    }

    /// Complete immutable `ShowEdgesOff` plan intent.
    ///
    /// Display-only overlay clearing emits `HistoryIntentV1::NoNewRecord` and
    /// keeps `expected_operands` and `consume_ids` empty.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<ObjectIdV1>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    /// Typed error codes for the V1 contract.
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
    }

    /// Typed field locator for [`ErrorV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        SessionId,
        RequestId,
        DocumentId,
        DocumentRevision,
        Operands,
        Frame,
        Overlay,
        ClearedObjectIds,
        Event,
        Plan,
        ConsumeIds,
        HistoryIntent,
        NoChange,
        Step,
    }

    /// Structured V1 error value.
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
            diagnostic: impl Into<String>,
            retryable: bool,
        ) -> Self {
            Self {
                schema_version: SCHEMA_VERSION,
                code,
                correlation,
                field,
                diagnostic: diagnostic.into(),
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
                    format!(
                        "unsupported error schema_version {} (expected {})",
                        self.schema_version, SCHEMA_VERSION
                    ),
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Event,
                    format!(
                        "error diagnostic length {} exceeds limit {MAX_TEXT_BYTES}",
                        self.diagnostic.len()
                    ),
                    false,
                ));
            }
            if let Some(correlation) = self.correlation {
                validate_identity(&correlation)?;
            }
            Ok(())
        }
    }

    /// Typed session transition outcome.
    #[derive(Clone, Debug, PartialEq, Eq)]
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

    /// Versioned step returned by [`Session::begin`] and [`Session::feed`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    impl PlanV1 {
        /// Validates all V1 structural, version, identity, bound, and display-only invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            validate_schema_version(self.schema_version, corr)?;
            validate_identity(&self.correlation)?;
            if self.correlation.request_id == 0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::RequestId,
                    "plan request_id must be at least 1",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::NoNewRecord {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "ShowEdgesOff must use HistoryIntentV1::NoNewRecord",
                    false,
                ));
            }
            if !self.expected_operands.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Operands,
                    "ShowEdgesOff must not expect document operands",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "ShowEdgesOff must not consume document objects",
                    false,
                ));
            }

            let mut total_records = 0usize;

            // Display-only command: emits 0 geometry output instances.
            let output_instances = 0usize;
            if output_instances > MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "planned output instances exceed limit",
                    false,
                ));
            }

            let FamilyPlanV1::ShowEdgesOff {
                clear_overlay: _,
                close_panel: _,
                cleared_mode: _,
                cleared_object_ids,
                cleared_edge_count,
            } = &self.family;

            total_records = add_checked_records(
                total_records,
                cleared_object_ids.len(),
                corr,
                FamilyFieldV1::ClearedObjectIds,
                "cleared object list record count overflowed",
            )?;
            total_records = add_checked_records(
                total_records,
                *cleared_edge_count,
                corr,
                FamilyFieldV1::Plan,
                "cleared edge record count overflowed",
            )?;
            if total_records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    format!("total plan record count {total_records} exceeds limit {MAX_RECORDS}"),
                    false,
                ));
            }

            let mut seen_ids = BTreeSet::new();
            for object_id in cleared_object_ids {
                if *object_id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ClearedObjectIds,
                        "cleared object id must be non-nil",
                        false,
                    ));
                }
                if !seen_ids.insert(*object_id) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ClearedObjectIds,
                        "duplicate object id in cleared_object_ids",
                        false,
                    ));
                }
            }

            Ok(())
        }
    }

    /// Callable offline V1 session for `ShowEdgesOff`.
    ///
    /// `ShowEdgesOff` is a zero-prompt, display-only command: [`Session::begin`]
    /// validates the complete initial snapshot and completes immediately with
    /// [`StepOutcomeV1::Ready`] (clearing the overlay and closing the panel) or
    /// [`StepOutcomeV1::NoChange`] (idempotent no-op when already off). Every
    /// subsequent [`Session::feed`] returns [`ErrorCodeV1::AlreadyComplete`]
    /// without mutating session state or advancing the request watermark.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Session {
        correlation: CorrelationV1,
        operation: ShowEdgesOffOperationV1,
        last_accepted_request_id: u64,
        closed: bool,
    }

    impl Session {
        /// Validates the complete initial snapshot and completes immediately.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let corr = Some(input.correlation);
            validate_schema_version(input.schema_version, corr)?;
            validate_identity(&input.correlation)?;
            if input.correlation.request_id != 1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::RequestId,
                    format!(
                        "begin requires request_id 1 (got {})",
                        input.correlation.request_id
                    ),
                    false,
                ));
            }
            if let Some(frame) = input.frame {
                validate_frame(frame, corr)?;
            }

            let mut total_records = 0usize;
            validate_operands(&input.operands, corr, &mut total_records)?;
            validate_overlay_records(&input.family.overlay, corr, &mut total_records)?;

            match input.family.operation {
                ShowEdgesOffOperationV1::ShowEdgesOff => {}
            }

            let outcome = if input.family.overlay.is_on() {
                let cleared_object_ids: Vec<ObjectIdV1> = input
                    .family
                    .overlay
                    .entries
                    .iter()
                    .map(|entry| entry.object_id)
                    .collect();
                let cleared_edge_count = input.family.overlay.edge_count();
                let plan = PlanV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: input.correlation,
                    expected_operands: Vec::new(),
                    consume_ids: Vec::new(),
                    history_intent: HistoryIntentV1::NoNewRecord,
                    family: FamilyPlanV1::ShowEdgesOff {
                        clear_overlay: true,
                        close_panel: true,
                        cleared_mode: input.family.overlay.mode,
                        cleared_object_ids,
                        cleared_edge_count,
                    },
                };
                plan.validate()?;
                StepOutcomeV1::Ready { plan }
            } else {
                StepOutcomeV1::NoChange {
                    reason: FamilyNoChangeV1::OverlayAlreadyOff {
                        history_intent: HistoryIntentV1::NoNewRecord,
                    },
                }
            };

            let session = Self {
                correlation: input.correlation,
                operation: input.family.operation,
                last_accepted_request_id: input.correlation.request_id,
                closed: true,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation: input.correlation,
                outcome,
            };
            Ok((session, step))
        }

        /// Feeds a subsequent event to the session.
        ///
        /// Closed sessions are checked first: because `ShowEdgesOff` completes
        /// immediately in [`Session::begin`], every `feed` call returns
        /// [`ErrorCodeV1::AlreadyComplete`] without mutating session state or
        /// advancing the request watermark.
        pub fn feed(&mut self, _event: EventV1) -> Result<StepV1, ErrorV1> {
            let _ = self.closed;
            Err(ErrorV1::new(
                ErrorCodeV1::AlreadyComplete,
                Some(self.correlation),
                FamilyFieldV1::Event,
                "ShowEdgesOff session is already complete",
                false,
            ))
        }

        /// Returns the prompt the session is waiting on, if any (`ShowEdgesOff` has none).
        pub const fn prompt(&self) -> Option<FamilyPromptV1> {
            None
        }

        /// Returns `true` once the session has reached a terminal state.
        pub const fn is_closed(&self) -> bool {
            self.closed
        }

        /// Returns the session's immutable initial correlation.
        pub const fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Returns the last accepted request ID watermark.
        pub const fn last_accepted_request_id(&self) -> u64 {
            self.last_accepted_request_id
        }

        /// Returns the operation owned by this session.
        pub const fn operation(&self) -> ShowEdgesOffOperationV1 {
            self.operation
        }
    }

    /// Applies one `ShowEdgesOff` step outcome to a display-only [`OverlayStateV1`].
    ///
    /// On [`StepOutcomeV1::Ready`], clears tracked overlay entries and closes
    /// the panel strictly according to the emitted plan, recording zero Undo
    /// entries and zero document mutations. On [`StepOutcomeV1::NoChange`] or
    /// [`StepOutcomeV1::Cancelled`], performs no document or overlay mutation.
    pub fn apply_clear(
        state: &mut OverlayStateV1,
        step: &StepV1,
    ) -> Result<ClearTransitionReportV1, ErrorV1> {
        let corr = Some(step.correlation);
        validate_schema_version(step.schema_version, corr)?;
        validate_identity(&step.correlation)?;

        match &step.outcome {
            StepOutcomeV1::Ready { plan } => {
                plan.validate()?;
                if plan.correlation != step.correlation {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::ReplyMismatch,
                        corr,
                        FamilyFieldV1::Plan,
                        "step and plan correlation do not match",
                        false,
                    ));
                }
                let FamilyPlanV1::ShowEdgesOff {
                    clear_overlay,
                    close_panel,
                    cleared_mode: _,
                    cleared_object_ids: _,
                    cleared_edge_count: _,
                } = &plan.family;

                let mut cleared_object_count = 0usize;
                let mut cleared_edge_count = 0usize;
                if *clear_overlay {
                    cleared_object_count = state.object_count();
                    cleared_edge_count = state.edge_count();
                    state.entries.clear();
                    state.overlay_active = false;
                    state.mode = None;
                }
                let mut panel_closed = false;
                if *close_panel && state.panel_open {
                    state.panel_open = false;
                    panel_closed = true;
                }
                Ok(ClearTransitionReportV1 {
                    cleared_object_count,
                    cleared_edge_count,
                    panel_closed,
                    undo_records_added: 0,
                    document_mutations: 0,
                })
            }
            StepOutcomeV1::NoChange { reason } => {
                if reason.history_intent() != HistoryIntentV1::NoNewRecord {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::NoChange,
                        "ShowEdgesOff no-op must preserve HistoryIntentV1::NoNewRecord",
                        false,
                    ));
                }
                Ok(ClearTransitionReportV1 {
                    cleared_object_count: 0,
                    cleared_edge_count: 0,
                    panel_closed: false,
                    undo_records_added: 0,
                    document_mutations: 0,
                })
            }
            StepOutcomeV1::Cancelled => Ok(ClearTransitionReportV1 {
                cleared_object_count: 0,
                cleared_edge_count: 0,
                panel_closed: false,
                undo_records_added: 0,
                document_mutations: 0,
            }),
            StepOutcomeV1::AwaitInput { .. }
            | StepOutcomeV1::AwaitService { .. }
            | StepOutcomeV1::Refused { .. } => Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedRoute,
                corr,
                FamilyFieldV1::Step,
                "cannot apply non-completion ShowEdgesOff step to overlay state",
                false,
            )),
        }
    }

    fn validate_schema_version(
        schema_version: u32,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                correlation,
                FamilyFieldV1::SchemaVersion,
                format!("unsupported schema_version {schema_version} (expected {SCHEMA_VERSION})"),
                false,
            ));
        }
        Ok(())
    }

    fn validate_identity(correlation: &CorrelationV1) -> Result<(), ErrorV1> {
        if correlation.session_id == 0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(*correlation),
                FamilyFieldV1::SessionId,
                "session_id must be nonzero",
                false,
            ));
        }
        if correlation.document_id == NIL_ID {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(*correlation),
                FamilyFieldV1::DocumentId,
                "document_id must be non-nil",
                false,
            ));
        }
        if correlation.request_id == 0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(*correlation),
                FamilyFieldV1::RequestId,
                "request_id must be nonzero",
                false,
            ));
        }
        Ok(())
    }

    fn validate_frame(
        frame: CPlaneFrameV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if !frame.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                correlation,
                FamilyFieldV1::Frame,
                "construction plane frame contains a non-finite coordinate",
                false,
            ));
        }
        Ok(())
    }

    fn add_checked_records(
        current: usize,
        delta: usize,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
        overflow_msg: &str,
    ) -> Result<usize, ErrorV1> {
        let next = current.checked_add(delta).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                overflow_msg,
                false,
            )
        })?;
        if next > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                field,
                format!("total record count {next} exceeds limit {MAX_RECORDS}"),
                false,
            ));
        }
        Ok(next)
    }

    fn validate_operands(
        operands: &[OperandRefV1],
        correlation: Option<CorrelationV1>,
        total_records: &mut usize,
    ) -> Result<(), ErrorV1> {
        for operand in operands {
            *total_records = add_checked_records(
                *total_records,
                1,
                correlation,
                FamilyFieldV1::Operands,
                "operand record count overflowed",
            )?;
            if operand.object_id == NIL_ID {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Operands,
                    "operand object_id must be non-nil",
                    false,
                ));
            }
            if let Some(component) = &operand.component {
                *total_records = add_checked_records(
                    *total_records,
                    1,
                    correlation,
                    FamilyFieldV1::Operands,
                    "component record count overflowed",
                )?;
                if component.owner_id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        correlation,
                        FamilyFieldV1::Operands,
                        "component owner_id must be non-nil",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_overlay_records(
        overlay: &OverlayStateV1,
        correlation: Option<CorrelationV1>,
        total_records: &mut usize,
    ) -> Result<(), ErrorV1> {
        let mut seen_ids = BTreeSet::new();
        for entry in &overlay.entries {
            *total_records = add_checked_records(
                *total_records,
                1,
                correlation,
                FamilyFieldV1::Overlay,
                "overlay entry record count overflowed",
            )?;
            *total_records = add_checked_records(
                *total_records,
                entry.edge_indices.len(),
                correlation,
                FamilyFieldV1::Overlay,
                "overlay edge record count overflowed",
            )?;
            if entry.object_id == NIL_ID {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Overlay,
                    "overlay entry object_id must be non-nil",
                    false,
                ));
            }
            if !seen_ids.insert(entry.object_id) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Overlay,
                    "duplicate object_id in ShowEdges overlay entries",
                    false,
                ));
            }
        }
        Ok(())
    }
}
