//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline `DimDiameter` command-state and planning (`#957`), following the
//! `other_commands/tube.rs` V1 session pattern.
//!
//! # State machine
//!
//! `Session::begin` validates the initial snapshot (including the initial
//! `AnnotationStyle` option and optional preselected circular target). If no valid
//! preselected circular curve/edge is supplied, it prompts for one:
//!
//! ```text
//! SelectCircularCurve -> DimensionLocation -> Ready
//! ```
//!
//! - Prompt 1 (`SelectCircularCurve`): accepts a circular curve, circular arc,
//!   or circular solid master edge. Non-circular curves and display-proxy-only
//!   meshes are refused cleanly by name with a retryable diagnostic.
//! - Prompt 2 (`DimensionLocation`): accepts the 3D dimension text location and
//!   computes the exact diameter (`2.0 * radius`), diametric dimension-line
//!   endpoints, and `unitformat`-formatted `"Ø<value>"` annotation text,
//!   emitting a single `PlanV1` with `HistoryIntentV1::ExistingSingleRecordOnApply`
//!   (one Undo step).
//! - Option `AnnotationStyle`: accepted at any live prompt and persisted in
//!   session state across steps and into the emitted `PlanV1`.
//! - `Cancel` or `Enter` at any live prompt closes the session cleanly with
//!   `HistoryIntentV1::NoNewRecord` (document unchanged).
//!
//! `NATIVE` catalog registration in `catalog.rs` is deferred until `DimDiameter`
//! is added to the host command registry, menubar, and UI content.

pub mod v1 {
    use narwhal_pure_core::dim_diameter::{
        compute_diameter_dimension, recognize_circular_target, validate_style, AnnotationStyleSpec,
        DiameterTarget, DimDiameterError, RecognizedCircle,
    };
    use narwhal_pure_core::unitformat::DisplayMode;

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// OURS: maximum total records across nested operand/result lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// OURS: maximum UTF-8 bytes in one text/style-name field.
    pub const MAX_TEXT_BYTES: usize = 16_384;

    /// A world point in model units.
    pub type Point3 = [f64; 3];

    /// A stable 16-byte object identity. The all-zero value is never an identity.
    pub type ObjectIdV1 = [u8; 16];

    /// Which sub-object of an owner a component reference names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// A typed sub-object reference: owner identity, kind, occurrence, and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// An operand reference preserving object identity and optional sub-object ref.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// A captured construction plane.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    impl CPlaneFrameV1 {
        /// Default World Top construction plane.
        pub const WORLD_TOP: Self = Self {
            origin: [0.0; 3],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };

        /// True when every coordinate is finite.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }
    }

    /// Session-local identity for one event.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: ObjectIdV1,
        pub document_revision: u64,
    }

    /// Length display mode for `AnnotationStyleV1` (maps 1:1 to `unitformat::DisplayMode`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum DisplayModeV1 {
        Decimal,
        Fractional,
        FeetInch,
    }

    impl DisplayModeV1 {
        pub const fn to_pure(self) -> DisplayMode {
            match self {
                Self::Decimal => DisplayMode::Decimal,
                Self::Fractional => DisplayMode::Fractional,
                Self::FeetInch => DisplayMode::FeetInch,
            }
        }
    }

    /// Annotation style option persisted in `DimDiameter` session state.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct AnnotationStyleV1 {
        pub name: String,
        pub display_mode: DisplayModeV1,
        pub precision: i64,
        pub suppress_trailing_zeros: bool,
    }

    impl Default for AnnotationStyleV1 {
        fn default() -> Self {
            Self {
                name: "Default".to_string(),
                display_mode: DisplayModeV1::Decimal,
                precision: 2,
                suppress_trailing_zeros: true,
            }
        }
    }

    impl AnnotationStyleV1 {
        /// Convert to `narwhal_pure_core::dim_diameter::AnnotationStyleSpec`.
        pub fn to_pure_spec(&self) -> AnnotationStyleSpec {
            AnnotationStyleSpec {
                name: self.name.clone(),
                display_mode: self.display_mode.to_pure(),
                precision: self.precision,
                suppress_trailing_zeros: self.suppress_trailing_zeros,
            }
        }
    }

    /// Persistent `DimDiameter` command options.
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct DimDiameterOptionsV1 {
        pub annotation_style: AnnotationStyleV1,
    }

    /// Selected curve or solid edge with its exact geometry target.
    #[derive(Clone, Debug, PartialEq)]
    pub struct SelectedCurveOperandV1 {
        pub operand: OperandRefV1,
        pub geometry: DiameterTarget,
    }

    /// Family-specific initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub cplane: CPlaneFrameV1,
        pub options: DimDiameterOptionsV1,
        pub preselected: Option<SelectedCurveOperandV1>,
    }

    /// Complete initial snapshot validated by [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Typed error codes for `DimDiameter`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ErrorCodeV1 {
        UnsupportedVersion,
        InvalidIdentity,
        StaleRevision,
        DuplicateRequest,
        OutOfOrderRequest,
        NonFinite,
        LimitExceeded,
        UnsupportedRoute,
        AlreadyComplete,
        NonCircularCurve,
        ProxyOnlyGeometry,
        DegenerateGeometry,
        InvalidStyle,
    }

    /// Typed field locator for errors.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        RequestId,
        DocumentRevision,
        Operand,
        CPlane,
        SelectedTarget,
        DimensionLocation,
        AnnotationStyle,
        Text,
        Selection,
        Plan,
        ConsumeIds,
        Family,
    }

    /// Bounded diagnostic error record.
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
            Self {
                schema_version: SCHEMA_VERSION,
                code,
                correlation,
                field,
                diagnostic: diagnostic.to_owned(),
                retryable,
            }
        }
    }

    /// Prompt stages of `DimDiameter`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectCircularCurve,
        DimensionLocation,
    }

    impl FamilyPromptV1 {
        /// Prompt text presented to the caller.
        pub const fn text(self) -> &'static str {
            match self {
                Self::SelectCircularCurve => "Select curve or edge for diameter dimension",
                Self::DimensionLocation => "Dimension location",
            }
        }
    }

    /// Declared session actions available at input prompts.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        SetAnnotationStyle,
        Cancel,
    }

    /// Parsed user/host inputs accepted by [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        SelectCircularTarget(SelectedCurveOperandV1),
        DimensionLocation(Point3),
        Point(Point3),
        AnnotationStyle(AnnotationStyleV1),
        Text(String),
        Select(Vec<OperandRefV1>),
    }

    /// Event payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
    }

    /// One bounded session event.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Undo history boundary intent.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Output plan payload for `DimDiameter`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        DimDiameter {
            annotation_style: AnnotationStyleV1,
            target_operand: OperandRefV1,
            radius: f64,
            diameter: f64,
            center: Point3,
            normal: Point3,
            line_start: Point3,
            circle_point: Point3,
            line_end: Point3,
            text_location: Point3,
            formatted_text: String,
        },
    }

    /// Immutable command plan staged on completion.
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
        /// Validate structural, identity, and geometric invariants of the plan.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "DimDiameter: unsupported plan schema version",
                    false,
                ));
            }
            let correlation = Some(self.correlation);
            validate_identity(&self.correlation)?;
            let records = operand_records(&self.expected_operands)
                .and_then(|n| n.checked_add(self.consume_ids.len()))
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Plan,
                        "DimDiameter: plan record count overflows",
                        false,
                    )
                })?;
            if records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DimDiameter: plan exceeds record limit",
                    false,
                ));
            }
            for op in &self.expected_operands {
                validate_operand(op, correlation)?;
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::ConsumeIds,
                    "DimDiameter: dimension plans must not consume operands",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::Plan,
                    "DimDiameter: plan must record one Undo step (ExistingSingleRecordOnApply)",
                    false,
                ));
            }
            match &self.family {
                FamilyPlanV1::DimDiameter {
                    annotation_style,
                    target_operand,
                    radius,
                    diameter,
                    center,
                    normal,
                    line_start,
                    circle_point,
                    line_end,
                    text_location,
                    formatted_text,
                } => {
                    validate_operand(target_operand, correlation)?;
                    validate_style(&annotation_style.to_pure_spec()).map_err(|err| {
                        ErrorV1::new(
                            ErrorCodeV1::InvalidStyle,
                            correlation,
                            FamilyFieldV1::AnnotationStyle,
                            &err.to_string(),
                            false,
                        )
                    })?;
                    let all_pts = [
                        center,
                        normal,
                        line_start,
                        circle_point,
                        line_end,
                        text_location,
                    ];
                    if !radius.is_finite()
                        || !diameter.is_finite()
                        || !all_pts.iter().flat_map(|p| p.iter()).all(|v| v.is_finite())
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimDiameter: plan geometry contains non-finite values",
                            false,
                        ));
                    }
                    if *radius <= 0.0 || *diameter <= 0.0 {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::DegenerateGeometry,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimDiameter: planned radius and diameter must be positive",
                            false,
                        ));
                    }
                    let expected_diameter = 2.0 * *radius;
                    if (*diameter - expected_diameter).abs() > 1e-12 * expected_diameter.abs() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::DegenerateGeometry,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimDiameter: planned diameter must equal 2.0 * radius",
                            false,
                        ));
                    }
                    if matches!(target_operand.component, Some(c) if c.kind != ComponentKindV1::Edge)
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            correlation,
                            FamilyFieldV1::Operand,
                            "DimDiameter: solid sub-object target must be an Edge",
                            false,
                        ));
                    }
                    if formatted_text.is_empty() || formatted_text.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Plan,
                            "DimDiameter: formatted annotation text is empty or exceeds limit",
                            false,
                        ));
                    }
                }
            }
            Ok(())
        }
    }

    /// Typed outcome of a single session step.
    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)]
    pub enum StepOutcomeV1 {
        AwaitInput {
            prompt: FamilyPromptV1,
            diagnostic: Option<ErrorV1>,
            actions: Vec<ActionV1>,
        },
        Ready {
            plan: PlanV1,
        },
        Refused {
            error: ErrorV1,
            terminal: bool,
        },
        Cancelled {
            history_intent: HistoryIntentV1,
        },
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
        SelectCircularCurve,
        DimensionLocation,
        Closed,
    }

    /// One independent `DimDiameter` session.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: ObjectIdV1,
        correlation: CorrelationV1,
        revision: u64,
        #[allow(dead_code)]
        frame: CPlaneFrameV1,
        options: DimDiameterOptionsV1,
        selected: Option<SelectedCurveOperandV1>,
        selection_revision: Option<u64>,
        recognized: Option<RecognizedCircle>,
        stage: StageV1,
        history_intent: HistoryIntentV1,
        produced_plan: Option<PlanV1>,
    }

    impl Session {
        /// Validate initial snapshot and begin at Prompt 1 (or Prompt 2 if a valid
        /// circular curve/edge is preselected).
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let mut session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                frame: input.family.cplane,
                options: input.family.options,
                selected: None,
                selection_revision: None,
                recognized: None,
                stage: StageV1::SelectCircularCurve,
                history_intent: HistoryIntentV1::NoNewRecord,
                produced_plan: None,
            };

            let outcome = if let Some(preselected) = input.family.preselected {
                match session.try_accept_target(preselected)? {
                    Ok(()) => StepOutcomeV1::AwaitInput {
                        prompt: FamilyPromptV1::DimensionLocation,
                        diagnostic: None,
                        actions: default_actions(),
                    },
                    Err(err) => StepOutcomeV1::AwaitInput {
                        prompt: FamilyPromptV1::SelectCircularCurve,
                        diagnostic: Some(err),
                        actions: default_actions(),
                    },
                }
            } else {
                StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::SelectCircularCurve,
                    diagnostic: None,
                    actions: default_actions(),
                }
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

        /// The active prompt, if the session is awaiting input.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::SelectCircularCurve => Some(FamilyPromptV1::SelectCircularCurve),
                StageV1::DimensionLocation => Some(FamilyPromptV1::DimensionLocation),
                StageV1::Closed => None,
            }
        }

        /// True once the session has completed, been cancelled, or suffered a terminal refusal.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// The last accepted correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Current persistent session options (`AnnotationStyle`).
        pub fn options(&self) -> &DimDiameterOptionsV1 {
            &self.options
        }

        /// Selected circular operand, once accepted.
        pub fn selected_target(&self) -> Option<&SelectedCurveOperandV1> {
            self.selected.as_ref()
        }

        /// Undo history intent (`ExistingSingleRecordOnApply` on `Ready`, `NoNewRecord` otherwise).
        pub fn history_intent(&self) -> HistoryIntentV1 {
            self.history_intent
        }

        /// Staged plan if the session finished with `Ready`.
        pub fn produced_plan(&self) -> Option<&PlanV1> {
            self.produced_plan.as_ref()
        }

        /// Advance the session by one event. On `Err`, the session is unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "DimDiameter: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "DimDiameter: unsupported event schema version",
                ));
            }
            validate_event_bounds(&event)?;
            self.admit(&event.correlation)?;

            let correlation = event.correlation;
            let mut next = self.clone();
            next.correlation = correlation;
            next.revision = correlation.document_revision;

            let outcome = match event.value {
                EventValueV1::Parsed(parsed) => {
                    if let Some(sel_rev) = next.selection_revision {
                        if correlation.document_revision != sel_rev
                            && !matches!(parsed, ParsedInputV1::Cancel | ParsedInputV1::Enter)
                        {
                            next.selected = None;
                            next.selection_revision = None;
                            next.recognized = None;
                            next.stage = StageV1::SelectCircularCurve;
                            StepOutcomeV1::AwaitInput {
                                prompt: FamilyPromptV1::SelectCircularCurve,
                                diagnostic: Some(ErrorV1::new(
                                    ErrorCodeV1::StaleRevision,
                                    Some(correlation),
                                    FamilyFieldV1::DocumentRevision,
                                    "DimDiameter: document revision changed after edge selection; re-select circular curve or edge",
                                    true,
                                )),
                                actions: default_actions(),
                            }
                        } else {
                            next.feed_parsed(parsed)?
                        }
                    } else {
                        next.feed_parsed(parsed)?
                    }
                }
            };

            match &outcome {
                StepOutcomeV1::Ready { plan } => {
                    next.stage = StageV1::Closed;
                    next.history_intent = plan.history_intent;
                    next.produced_plan = Some(plan.clone());
                }
                StepOutcomeV1::Cancelled { history_intent } => {
                    next.stage = StageV1::Closed;
                    next.history_intent = *history_intent;
                    next.produced_plan = None;
                }
                StepOutcomeV1::Refused { terminal: true, .. } => {
                    next.stage = StageV1::Closed;
                    next.history_intent = HistoryIntentV1::NoNewRecord;
                    next.produced_plan = None;
                }
                StepOutcomeV1::AwaitInput { .. }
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

        fn error(
            &self,
            code: ErrorCodeV1,
            correlation: Option<CorrelationV1>,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> ErrorV1 {
            ErrorV1::new(code, correlation, field, diagnostic, false)
        }

        fn retry(
            &self,
            prompt: FamilyPromptV1,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
                actions: default_actions(),
            }
        }

        fn admit(&self, correlation: &CorrelationV1) -> Result<(), ErrorV1> {
            if correlation.session_id != self.session_id
                || correlation.document_id != self.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::Correlation,
                    "DimDiameter: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "DimDiameter: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DimDiameter: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "DimDiameter: the request was already accepted",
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
                    "DimDiameter: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn current_prompt(&self) -> Result<FamilyPromptV1, ErrorV1> {
            self.prompt().ok_or_else(|| {
                self.error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "DimDiameter: the session is already complete",
                )
            })
        }

        fn try_accept_target(
            &mut self,
            target: SelectedCurveOperandV1,
        ) -> Result<Result<(), ErrorV1>, ErrorV1> {
            validate_operand(&target.operand, Some(self.correlation))?;
            if let DiameterTarget::SolidMasterEdge { .. } = &target.geometry {
                if let Some(comp) = target.operand.component {
                    if comp.kind != ComponentKindV1::Edge {
                        return Ok(Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            Some(self.correlation),
                            FamilyFieldV1::SelectedTarget,
                            "DimDiameter: solid master edge geometry requires an Edge component reference",
                            true,
                        )));
                    }
                }
            }
            match recognize_circular_target(&target.geometry) {
                Ok(circle) => {
                    self.selected = Some(target);
                    self.selection_revision = Some(self.revision);
                    self.recognized = Some(circle);
                    self.stage = StageV1::DimensionLocation;
                    Ok(Ok(()))
                }
                Err(DimDiameterError::NonFiniteInput(msg)) => Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::SelectedTarget,
                    &msg,
                )),
                Err(err) => {
                    let code = map_pure_error_code(&err);
                    Ok(Err(ErrorV1::new(
                        code,
                        Some(self.correlation),
                        FamilyFieldV1::SelectedTarget,
                        &err.to_string(),
                        true,
                    )))
                }
            }
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            let prompt = self.current_prompt()?;
            match input {
                ParsedInputV1::Enter | ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled {
                    history_intent: HistoryIntentV1::NoNewRecord,
                }),
                ParsedInputV1::AnnotationStyle(style) => {
                    if let Err(err) = validate_style(&style.to_pure_spec()) {
                        return Ok(self.retry(
                            prompt,
                            ErrorCodeV1::InvalidStyle,
                            FamilyFieldV1::AnnotationStyle,
                            &err.to_string(),
                        ));
                    }
                    self.options.annotation_style = style;
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt,
                        diagnostic: None,
                        actions: default_actions(),
                    })
                }
                ParsedInputV1::Text(text) => Ok(self.handle_text(prompt, &text)),
                ParsedInputV1::Select(_) => Ok(self.retry(
                    prompt,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "DimDiameter: curve selection requires resolved exact geometry",
                )),
                ParsedInputV1::SelectCircularTarget(target) => {
                    if self.stage != StageV1::SelectCircularCurve {
                        return Ok(self.retry(
                            prompt,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::SelectedTarget,
                            "DimDiameter: a circular curve or edge was already selected",
                        ));
                    }
                    match self.try_accept_target(target)? {
                        Ok(()) => Ok(StepOutcomeV1::AwaitInput {
                            prompt: FamilyPromptV1::DimensionLocation,
                            diagnostic: None,
                            actions: default_actions(),
                        }),
                        Err(err) => Ok(StepOutcomeV1::AwaitInput {
                            prompt: FamilyPromptV1::SelectCircularCurve,
                            diagnostic: Some(err),
                            actions: default_actions(),
                        }),
                    }
                }
                ParsedInputV1::DimensionLocation(pt) | ParsedInputV1::Point(pt) => {
                    if self.stage != StageV1::DimensionLocation {
                        return Ok(self.retry(
                            prompt,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::DimensionLocation,
                            "DimDiameter: select a circular curve or edge before picking dimension location",
                        ));
                    }
                    self.complete_at_location(pt)
                }
            }
        }

        fn handle_text(&mut self, prompt: FamilyPromptV1, text: &str) -> StepOutcomeV1 {
            let trimmed = text.trim();
            if let Some(rest) = trimmed
                .strip_prefix("AnnotationStyle=")
                .or_else(|| trimmed.strip_prefix("AnnotationStyle:"))
            {
                let mut candidate = self.options.annotation_style.clone();
                candidate.name = rest.trim().to_string();
                if let Err(err) = validate_style(&candidate.to_pure_spec()) {
                    return self.retry(
                        prompt,
                        ErrorCodeV1::InvalidStyle,
                        FamilyFieldV1::AnnotationStyle,
                        &err.to_string(),
                    );
                }
                self.options.annotation_style = candidate;
                return StepOutcomeV1::AwaitInput {
                    prompt,
                    diagnostic: None,
                    actions: default_actions(),
                };
            }
            if trimmed.eq_ignore_ascii_case("AnnotationStyle") {
                return self.retry(
                    prompt,
                    ErrorCodeV1::InvalidStyle,
                    FamilyFieldV1::AnnotationStyle,
                    "DimDiameter: provide an AnnotationStyle value",
                );
            }
            self.retry(
                prompt,
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Text,
                "DimDiameter: unrecognized text input at this prompt",
            )
        }

        fn complete_at_location(&self, location: Point3) -> Result<StepOutcomeV1, ErrorV1> {
            let Some(selected) = &self.selected else {
                return Err(self.error(
                    ErrorCodeV1::OutOfOrderRequest,
                    Some(self.correlation),
                    FamilyFieldV1::SelectedTarget,
                    "DimDiameter: no circular target selected",
                ));
            };
            let style_spec = self.options.annotation_style.to_pure_spec();
            let dim = compute_diameter_dimension(&selected.geometry, location, &style_spec)
                .map_err(|err| {
                    self.error(
                        map_pure_error_code(&err),
                        Some(self.correlation),
                        FamilyFieldV1::DimensionLocation,
                        &err.to_string(),
                    )
                })?;

            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation: self.correlation,
                expected_operands: vec![selected.operand],
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                family: FamilyPlanV1::DimDiameter {
                    annotation_style: self.options.annotation_style.clone(),
                    target_operand: selected.operand,
                    radius: dim.circle.radius,
                    diameter: dim.diameter,
                    center: dim.circle.center,
                    normal: dim.circle.normal,
                    line_start: dim.line_start,
                    circle_point: dim.circle_point,
                    line_end: dim.line_end,
                    text_location: dim.text_location,
                    formatted_text: dim.formatted_text,
                },
            };
            plan.validate()?;
            Ok(StepOutcomeV1::Ready { plan })
        }
    }

    fn default_actions() -> Vec<ActionV1> {
        vec![ActionV1::SetAnnotationStyle, ActionV1::Cancel]
    }

    fn map_pure_error_code(err: &DimDiameterError) -> ErrorCodeV1 {
        match err {
            DimDiameterError::NonFiniteInput(_) => ErrorCodeV1::NonFinite,
            DimDiameterError::NonCircularCurve { .. }
            | DimDiameterError::InvalidNurbs(_)
            | DimDiameterError::UnrecognizedRecord(_) => ErrorCodeV1::NonCircularCurve,
            DimDiameterError::ProxyOnlyGeometry(_) => ErrorCodeV1::ProxyOnlyGeometry,
            DimDiameterError::DegenerateGeometry(_) => ErrorCodeV1::DegenerateGeometry,
            DimDiameterError::InvalidStyle(_) | DimDiameterError::FormatFailed(_) => {
                ErrorCodeV1::InvalidStyle
            }
        }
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
                "DimDiameter: the correlation identity is nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_operand(
        operand: &OperandRefV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if operand.object_id == [0; 16] {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                correlation,
                FamilyFieldV1::Operand,
                "DimDiameter: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Operand,
                    "DimDiameter: a component owner identity is nil",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn operand_records(operands: &[OperandRefV1]) -> Option<usize> {
        let mut records = 0usize;
        for op in operands {
            records = records.checked_add(1)?;
            if op.component.is_some() {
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
                "DimDiameter: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "DimDiameter: begin uses request 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "DimDiameter: operand list exceeds record limit",
        )?;
        for op in &input.operands {
            validate_operand(op, Some(input.correlation))?;
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "DimDiameter: construction plane is not finite",
                false,
            ));
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "DimDiameter: input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "DimDiameter: input frame disagrees with family cplane",
                    false,
                ));
            }
        }
        validate_style(&input.family.options.annotation_style.to_pure_spec()).map_err(|err| {
            ErrorV1::new(
                ErrorCodeV1::InvalidStyle,
                Some(input.correlation),
                FamilyFieldV1::AnnotationStyle,
                &err.to_string(),
                false,
            )
        })?;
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
                            "DimDiameter: text exceeds byte limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(
                        operands,
                        correlation,
                        FamilyFieldV1::Operand,
                        "DimDiameter: selection exceeds record limit",
                    )?;
                    for op in operands {
                        validate_operand(op, Some(correlation))?;
                    }
                }
                ParsedInputV1::DimensionLocation(pt) | ParsedInputV1::Point(pt) => {
                    if !pt.iter().all(|v| v.is_finite()) {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::DimensionLocation,
                            "DimDiameter: dimension location is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::AnnotationStyle(style) => {
                    if style.name.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::AnnotationStyle,
                            "DimDiameter: annotation style name exceeds byte limit",
                            false,
                        ));
                    }
                }
                ParsedInputV1::SelectCircularTarget(sel) => {
                    validate_operand(&sel.operand, Some(correlation))?;
                }
                ParsedInputV1::Enter | ParsedInputV1::Cancel => {}
            },
        }
        Ok(())
    }
}
