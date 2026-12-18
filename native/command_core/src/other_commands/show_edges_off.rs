//! Offline native V1 command-state/planning foundation for `ShowEdgesOff` (#982).
//!
//! Public source authority: the `ShowEdgesOff` row of the reference command
//! table and the `ShowEdges` overlay session contract (`#981`). Compatibility
//! choices not documented by the reference are explicitly marked `OURS:`.
//!
//! `ShowEdgesOff` is a display-only, zero-step command: it clears the
//! `ShowEdges` overlay, closes its panel and never creates an Undo record. The
//! session validates one immutable overlay snapshot, emits one immutable plan
//! (or `NoChange` when nothing is displayed) and refuses every later event.
//!
//! This module is an **offline Rust library foundation**, not a C ABI export,
//! production `CommandId`, document store, or runtime activation. The host
//! still owns the actual overlay display and must apply the plan.

pub mod v1 {
    /// Required V1 schema version for all inputs, events, steps, plans and errors.
    pub const SCHEMA_VERSION: u32 = 1;

    /// OURS V1 bound: maximum total records across overlay polylines and
    /// points plus consume ids.
    pub const MAX_RECORDS: usize = 65_536;

    /// OURS V1 bound: maximum UTF-8 byte length of any single text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;

    /// OURS V1 bound: maximum aggregate text/blob payload bytes.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES: usize = 33_554_432;

    /// OURS: default overlay highlight colour, matching the `ShowEdges`
    /// session default (opaque magenta).
    pub const DEFAULT_EDGE_COLOR: RgbaColorV1 = [255, 0, 255, 255];

    /// OURS: status text reported after the overlay is cleared.
    pub const MSG_OVERLAY_CLEARED: &str = "ShowEdges display turned off.";

    /// OURS: status text when there is no overlay to clear.
    pub const MSG_NO_OVERLAY: &str = "No ShowEdges display to turn off.";

    /// Three-dimensional point in model coordinates.
    pub type Point3 = [f64; 3];

    /// Non-nil stable object identifier.
    pub type ObjectIdV1 = [u8; 16];

    /// Non-nil stable document identifier.
    pub type DocumentIdV1 = [u8; 16];

    /// RGBA overlay colour with 8-bit channels.
    pub type RgbaColorV1 = [u8; 4];

    const NIL_ID: [u8; 16] = [0u8; 16];

    /// Caller-supplied session-local correlation metadata.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: DocumentIdV1,
        pub document_revision: u64,
    }

    /// `ShowEdges` edge filter the overlay was displaying.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum EdgeFilterMode {
        All,
        Naked,
        NonManifold,
    }

    /// Persistent `ShowEdges` display options retained by the session.
    ///
    /// `ShowEdgesOff` clears the overlay but keeps these options, so the next
    /// `ShowEdges` invocation can reuse the last filter and colour.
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

    /// Immutable display-only overlay state owned by the host.
    ///
    /// `displayed_polylines` are the exact-edge display polylines the
    /// `ShowEdges` session emitted; they are never document geometry.
    #[derive(Clone, Debug, PartialEq)]
    pub struct OverlayStateV1 {
        pub panel_open: bool,
        pub displayed_polylines: Vec<Vec<Point3>>,
    }

    impl OverlayStateV1 {
        /// The fully cleared overlay this command plans.
        pub fn cleared() -> Self {
            Self {
                panel_open: false,
                displayed_polylines: Vec::new(),
            }
        }

        /// Whether anything is displayed or the panel is open.
        pub fn is_active(&self) -> bool {
            self.panel_open || self.displayed_polylines.iter().any(|line| !line.is_empty())
        }
    }

    /// Operation discriminator for this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ShowEdgesOffOperationV1 {
        ShowEdgesOff,
    }

    /// Family-specific initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: ShowEdgesOffOperationV1,
        pub overlay: OverlayStateV1,
        pub options: ShowEdgesOptionsV1,
    }

    /// Complete initial snapshot validated before a session exists.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub family: FamilyInputV1,
    }

    /// Parsed interactive inputs accepted by [`Session::feed`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
    }

    /// Discriminated event payload.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
    }

    /// Bounded event fed to [`Session::feed`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Family prompt enum (zero-step commands never prompt).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        None,
    }

    /// Family session action enum (this command declares no session actions).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        None,
    }

    /// Typed reason for a zero-change outcome.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        NoActiveOverlay,
    }

    impl FamilyNoChangeV1 {
        /// OURS status text for the zero-change outcome.
        pub const fn message(self) -> &'static str {
            match self {
                Self::NoActiveOverlay => MSG_NO_OVERLAY,
            }
        }
    }

    /// Undo history intent of a plan.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        /// Clearing a display-only overlay never adds an Undo record.
        NoNewRecord,
        /// Reserved for document-changing commands; invalid for this family.
        ExistingSingleRecordOnApply,
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        /// The overlay to apply (always cleared) and the options to retain.
        OverlayCleared {
            overlay: OverlayStateV1,
            options: ShowEdgesOptionsV1,
        },
    }

    /// Immutable intent plan emitted on completion.
    #[derive(Clone, Debug, PartialEq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub consume_ids: Vec<ObjectIdV1>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    /// Typed error codes for the V1 contract.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ErrorCodeV1 {
        UnsupportedVersion,
        InvalidIdentity,
        MalformedOverlay,
        NonFinite,
        LimitExceeded,
        UnexpectedInput,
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
        Overlay,
        Polylines,
        Options,
        Event,
        Plan,
        ConsumeIds,
        HistoryIntent,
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
    }

    /// Typed session transition outcome.
    #[derive(Clone, Debug, PartialEq)]
    pub enum StepOutcomeV1 {
        AwaitInput {
            prompt: FamilyPromptV1,
            diagnostic: Option<ErrorV1>,
            actions: Vec<ActionV1>,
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
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// Callable offline V1 session for `ShowEdgesOff`.
    ///
    /// The command is zero-step and display-driven: [`Session::begin`]
    /// validates the immutable overlay snapshot and finishes immediately with
    /// [`StepOutcomeV1::Ready`] (overlay to clear) or
    /// [`StepOutcomeV1::NoChange`] (nothing displayed). Every subsequent
    /// [`Session::feed`] returns [`ErrorCodeV1::AlreadyComplete`] without
    /// re-emitting or withdrawing the immutable plan.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        correlation: CorrelationV1,
        options: ShowEdgesOptionsV1,
        last_accepted_request_id: u64,
        closed: bool,
    }

    impl Session {
        /// Validates the full initial snapshot and computes the immutable
        /// overlay-clear plan.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_schema_version(input.schema_version, Some(input.correlation))?;
            validate_begin_correlation(input.correlation)?;
            validate_overlay(&input.family.overlay, input.correlation)?;

            let options = input.family.options;
            let outcome = if input.family.overlay.is_active() {
                let plan = PlanV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: input.correlation,
                    consume_ids: Vec::new(),
                    history_intent: HistoryIntentV1::NoNewRecord,
                    family: FamilyPlanV1::OverlayCleared {
                        overlay: OverlayStateV1::cleared(),
                        options,
                    },
                };
                plan.validate()?;
                StepOutcomeV1::Ready { plan }
            } else {
                StepOutcomeV1::NoChange {
                    reason: FamilyNoChangeV1::NoActiveOverlay,
                }
            };

            let session = Self {
                correlation: input.correlation,
                options,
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
        /// Because `ShowEdgesOff` finishes in [`Session::begin`], every `feed`
        /// call - including `Cancel`, `Enter`, a stale revision or an
        /// unsolicited event - returns [`ErrorCodeV1::AlreadyComplete`] without
        /// mutating session state or advancing the request watermark.
        pub fn feed(&mut self, _event: EventV1) -> Result<StepV1, ErrorV1> {
            Err(ErrorV1::new(
                ErrorCodeV1::AlreadyComplete,
                Some(self.correlation),
                FamilyFieldV1::Event,
                "ShowEdgesOff session is already complete",
                false,
            ))
        }

        /// Returns `true` when the session has reached a terminal outcome.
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

        /// Returns the display options retained after the overlay is cleared.
        pub const fn options(&self) -> ShowEdgesOptionsV1 {
            self.options
        }
    }

    impl PlanV1 {
        /// Validates structural, version, identity, history and family
        /// invariants of this immutable plan.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            validate_schema_version(self.schema_version, Some(self.correlation))?;
            validate_identity(self.correlation)?;
            if self.correlation.request_id == 0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::RequestId,
                    "plan request_id must be nonzero",
                    false,
                ));
            }

            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::ConsumeIds,
                    "ShowEdgesOff plans must have empty consume_ids",
                    false,
                ));
            }
            if self.consume_ids.len() > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ConsumeIds,
                    format!(
                        "consume id count {} exceeds limit {MAX_RECORDS}",
                        self.consume_ids.len()
                    ),
                    false,
                ));
            }

            if self.history_intent != HistoryIntentV1::NoNewRecord {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::HistoryIntent,
                    "ShowEdgesOff must use NoNewRecord history intent",
                    false,
                ));
            }

            let FamilyPlanV1::OverlayCleared { overlay, .. } = &self.family;
            if overlay.is_active() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(self.correlation),
                    FamilyFieldV1::Overlay,
                    "ShowEdgesOff plan must clear the overlay and close the panel",
                    false,
                ));
            }

            let mut total_records = self.consume_ids.len();
            total_records = total_records
                .checked_add(
                    overlay
                        .displayed_polylines
                        .iter()
                        .map(Vec::len)
                        .sum::<usize>(),
                )
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(self.correlation),
                        FamilyFieldV1::Plan,
                        "plan record count overflowed",
                        false,
                    )
                })?;
            if total_records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    format!("plan record count {total_records} exceeds limit {MAX_RECORDS}"),
                    false,
                ));
            }

            Ok(())
        }
    }

    fn validate_schema_version(
        version: u32,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                correlation,
                FamilyFieldV1::SchemaVersion,
                format!("unsupported schema_version {version}; expected {SCHEMA_VERSION}"),
                false,
            ));
        }
        Ok(())
    }

    fn validate_identity(correlation: CorrelationV1) -> Result<(), ErrorV1> {
        if correlation.session_id == 0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(correlation),
                FamilyFieldV1::SessionId,
                "session_id must be nonzero",
                false,
            ));
        }
        if correlation.document_id == NIL_ID {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(correlation),
                FamilyFieldV1::DocumentId,
                "document_id must be non-nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_begin_correlation(correlation: CorrelationV1) -> Result<(), ErrorV1> {
        validate_identity(correlation)?;
        if correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                Some(correlation),
                FamilyFieldV1::RequestId,
                format!("begin request_id must be 1, got {}", correlation.request_id),
                false,
            ));
        }
        Ok(())
    }

    fn validate_overlay(
        overlay: &OverlayStateV1,
        correlation: CorrelationV1,
    ) -> Result<(), ErrorV1> {
        let mut total_records: usize = 0;
        let mut aggregate_bytes: usize = 0;
        for (index, line) in overlay.displayed_polylines.iter().enumerate() {
            if line.len() < 2 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::MalformedOverlay,
                    Some(correlation),
                    FamilyFieldV1::Polylines,
                    format!(
                        "overlay polyline {index} has {} point(s); at least 2 are required",
                        line.len()
                    ),
                    false,
                ));
            }
            total_records = total_records.checked_add(line.len()).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Polylines,
                    "overlay point count overflowed",
                    false,
                )
            })?;
            if total_records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Polylines,
                    format!("overlay point count {total_records} exceeds limit {MAX_RECORDS}"),
                    false,
                ));
            }
            aggregate_bytes = aggregate_bytes
                .checked_add(line.len() * std::mem::size_of::<Point3>())
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(correlation),
                        FamilyFieldV1::Polylines,
                        "overlay payload size overflowed",
                        false,
                    )
                })?;
            if aggregate_bytes > MAX_AGGREGATE_PAYLOAD_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Polylines,
                    format!(
                        "overlay payload size {aggregate_bytes} exceeds limit {MAX_AGGREGATE_PAYLOAD_BYTES}"
                    ),
                    false,
                ));
            }
            for point in line {
                if !point.iter().all(|v| v.is_finite()) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        Some(correlation),
                        FamilyFieldV1::Polylines,
                        "overlay polyline contains non-finite coordinate",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }
}
