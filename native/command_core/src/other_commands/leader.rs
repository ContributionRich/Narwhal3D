//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline Leader command-state and request planning (#963).
//!
//! Implements the interactive `Leader` command state machine (`v1::Session`)
//! over `narwhal_pure_core::leader`:
//! 1. Prompt for the arrow point (`ArrowPoint`), snapping only to exact
//!    master geometry or exact world coordinates (never a mesh-derived proxy).
//! 2. Prompt for further polyline points (`NextPoint`), supporting `Undo` to
//!    remove the most recently picked point and `Enter` to finish point entry
//!    once at least 2 distinct non-coincident points have been collected.
//! 3. Prompt for multi-line leader text (`LeaderText`).
//! 4. Support persistent session options (`style_name`, `font_name`,
//!    `text_height`, `text_gap`, `arrow_size`, `arrow_type`, `landing_mode`,
//!    `landing_length`) at any point prompt, both via direct typed options and
//!    interactive option selection.
//!
//! # OURS choices
//!
//! - Options modified during a session persist in `Session::options()` (and in
//!   `PlanV1::family.persisted_options`) so the caller can carry them forward
//!   across sessions even if the command is cancelled at a later prompt, while
//!   document geometry remains completely unchanged on `Cancel`.
//! - Invalid option values (such as negative `text_gap`) never mutate
//!   `Session::options()` and return structured `ErrorV1` diagnostics.
//! - Non-finite points or scalars return `Err(ErrorV1 { code: NonFinite, .. })`
//!   without mutating session state or advancing the request watermark.

pub mod v1 {
    use crate::protocol::{CPlane, Descriptor, StepKind};
    pub use narwhal_pure_core::leader::{
        build_leader, decode_leader_record_v1, encode_leader_record_v1, leader_text_lines,
        ArrowHeadGeometry, ArrowType, LandingMode, LeaderError, LeaderGeometry, LeaderPlane,
        LeaderSegment, LeaderStyle, LEADER_EPS, MAX_LEADER_POINTS, MAX_LEADER_TEXT_BYTES,
        MAX_STYLE_NAME_BYTES,
    };

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;

    /// OURS: maximum total records across nested operand/point lists.
    pub const MAX_RECORDS: usize = 65_536;

    /// OURS: maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS: maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = MAX_LEADER_TEXT_BYTES;

    /// OURS: maximum aggregate payload bytes.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    /// Prompt text for the first (arrow) point.
    pub const PROMPT_ARROW_POINT: &str = "First point of leader (arrow):";

    /// Prompt text for subsequent polyline points.
    pub const PROMPT_NEXT_POINT: &str = "Next point of leader. Press Enter when done:";

    /// Prompt text for leader annotation text.
    pub const PROMPT_LEADER_TEXT: &str = "Leader text:";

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

    /// A typed sub-object reference: owner identity, kind, occurrence and revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// An object (or one component of it) at an exact revision.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// A captured construction plane frame.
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

        /// True when every supplied coordinate is finite.
        pub fn is_finite(&self) -> bool {
            self.origin
                .iter()
                .chain(&self.x_axis)
                .chain(&self.y_axis)
                .chain(&self.z_axis)
                .all(|v| v.is_finite())
        }

        /// Convert to `protocol::CPlane`.
        pub fn to_cplane(self) -> CPlane {
            CPlane {
                origin: self.origin,
                x: self.x_axis,
                y: self.y_axis,
                z: self.z_axis,
            }
        }

        /// Convert to `LeaderPlane`.
        pub fn to_leader_plane(self) -> LeaderPlane {
            LeaderPlane {
                origin: self.origin,
                x_axis: self.x_axis,
                y_axis: self.y_axis,
                z_axis: self.z_axis,
            }
        }
    }

    /// Exact snap provenance for a picked leader point.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum SnapSourceV1 {
        /// Exact world coordinates entered or picked in the active plane.
        FreePoint,
        /// Snapped to an exact master edge (never a display mesh proxy).
        ExactMasterEdge(OperandRefV1),
        /// Snapped to an exact master vertex.
        ExactMasterVertex(OperandRefV1),
        /// Snapped to an exact master curve.
        ExactMasterCurve(OperandRefV1),
        /// Mesh-derived display proxy; always refused for exact leader snaps.
        MeshProxy,
    }

    impl SnapSourceV1 {
        fn validate(&self, correlation: Option<CorrelationV1>) -> Result<(), ErrorV1> {
            match self {
                Self::FreePoint => Ok(()),
                Self::ExactMasterEdge(op) => {
                    validate_operand(op)?;
                    if op
                        .component
                        .as_ref()
                        .is_some_and(|c| c.kind != ComponentKindV1::Edge)
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            correlation,
                            FamilyFieldV1::SnapSource,
                            "Leader: ExactMasterEdge requires an edge component",
                            false,
                        ));
                    }
                    Ok(())
                }
                Self::ExactMasterVertex(op) => {
                    validate_operand(op)?;
                    if op
                        .component
                        .as_ref()
                        .is_some_and(|c| c.kind != ComponentKindV1::Vertex)
                    {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            correlation,
                            FamilyFieldV1::SnapSource,
                            "Leader: ExactMasterVertex requires a vertex component",
                            false,
                        ));
                    }
                    Ok(())
                }
                Self::ExactMasterCurve(op) => validate_operand(op),
                Self::MeshProxy => Err(ErrorV1::new(
                    ErrorCodeV1::MeshProxySnapRefused,
                    correlation,
                    FamilyFieldV1::SnapSource,
                    "Leader: arrow tip cannot snap to a mesh-derived proxy; exact master geometry is required",
                    true,
                )),
            }
        }

        fn operand(&self) -> Option<&OperandRefV1> {
            match self {
                Self::ExactMasterEdge(op)
                | Self::ExactMasterVertex(op)
                | Self::ExactMasterCurve(op) => Some(op),
                Self::FreePoint | Self::MeshProxy => None,
            }
        }
    }

    /// Session-local identity for one event.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Typed error codes for the Leader family.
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
        InsufficientPoints,
        CoincidentPoint,
        NothingToUndo,
        EmptyText,
        InvalidTextGap,
        InvalidTextHeight,
        InvalidArrowSize,
        InvalidLandingLength,
        InvalidStyleName,
        InvalidFontName,
        InvalidOptionValue,
        InvalidPlane,
        MeshProxySnapRefused,
        InvalidRecord,
    }

    /// Which typed field an error concerns.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        RequestId,
        DocumentRevision,
        CPlane,
        Operand,
        Point,
        SnapSource,
        Scalar,
        Text,
        Option,
        TextGap,
        TextHeight,
        ArrowSize,
        LandingLength,
        StyleName,
        FontName,
        Selection,
        Plan,
        ConsumeIds,
        HistoryIntent,
        Family,
    }

    /// A typed, bounded error.
    #[derive(Clone, Debug, PartialEq)]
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

    /// The one operation this family implements.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum LeaderOperationV1 {
        Leader,
    }

    impl LeaderOperationV1 {
        /// Canonical command name.
        pub const fn command_name(self) -> &'static str {
            "Leader"
        }

        /// Builds the base `protocol::Descriptor` for `Leader`.
        pub fn descriptor(self) -> Descriptor {
            Descriptor {
                name: self.command_name().to_owned(),
                steps: vec![
                    (PROMPT_ARROW_POINT.to_owned(), StepKind::Point),
                    (PROMPT_NEXT_POINT.to_owned(), StepKind::Point),
                    (PROMPT_LEADER_TEXT.to_owned(), StepKind::Text),
                ],
                variable_points: true,
                options: Vec::new(),
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }
        }
    }

    /// Persistent session options for `Leader`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct LeaderOptionsV1 {
        pub style_name: String,
        pub font_name: String,
        pub text_height: f64,
        pub text_gap: f64,
        pub arrow_size: f64,
        pub arrow_type: ArrowType,
        pub landing_mode: LandingMode,
        pub landing_length: f64,
    }

    impl Default for LeaderOptionsV1 {
        fn default() -> Self {
            let s = LeaderStyle::default();
            Self {
                style_name: s.style_name,
                font_name: s.font_name,
                text_height: s.text_height,
                text_gap: s.text_gap,
                arrow_size: s.arrow_size,
                arrow_type: s.arrow_type,
                landing_mode: s.landing_mode,
                landing_length: s.landing_length,
            }
        }
    }

    impl LeaderOptionsV1 {
        /// Convert into a pure-core [`LeaderStyle`].
        pub fn to_style(&self) -> LeaderStyle {
            LeaderStyle {
                style_name: self.style_name.clone(),
                font_name: self.font_name.clone(),
                text_height: self.text_height,
                text_gap: self.text_gap,
                arrow_size: self.arrow_size,
                arrow_type: self.arrow_type,
                landing_mode: self.landing_mode,
                landing_length: self.landing_length,
            }
        }

        /// Validate all options via `LeaderStyle::validate`.
        pub fn validate(&self, correlation: Option<CorrelationV1>) -> Result<(), ErrorV1> {
            self.to_style()
                .validate()
                .map_err(|err| map_leader_error(err, correlation, false))
        }
    }

    /// Option keys selectable interactively at point prompts.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum LeaderOptionKeyV1 {
        StyleName,
        FontName,
        TextHeight,
        TextGap,
        ArrowSize,
        ArrowType,
        LandingMode,
        LandingLength,
    }

    impl LeaderOptionKeyV1 {
        /// Prompt shown when awaiting a value for this option.
        pub fn prompt_text(self) -> &'static str {
            match self {
                Self::StyleName => "Style name:",
                Self::FontName => "Font name:",
                Self::TextHeight => "Text height:",
                Self::TextGap => "Text gap:",
                Self::ArrowSize => "Arrow size:",
                Self::ArrowType => "Arrow type (SolidTriangle/OpenArrow/Tick/Dot/None):",
                Self::LandingMode => "Landing mode (Auto/Horizontal/Aligned):",
                Self::LandingLength => "Landing length:",
            }
        }

        fn parse_name(word: &str) -> Option<Self> {
            if word.eq_ignore_ascii_case("Style") || word.eq_ignore_ascii_case("StyleName") {
                Some(Self::StyleName)
            } else if word.eq_ignore_ascii_case("Font") || word.eq_ignore_ascii_case("FontName") {
                Some(Self::FontName)
            } else if word.eq_ignore_ascii_case("TextHeight") || word.eq_ignore_ascii_case("Height")
            {
                Some(Self::TextHeight)
            } else if word.eq_ignore_ascii_case("TextGap") || word.eq_ignore_ascii_case("Gap") {
                Some(Self::TextGap)
            } else if word.eq_ignore_ascii_case("ArrowSize") {
                Some(Self::ArrowSize)
            } else if word.eq_ignore_ascii_case("ArrowType") || word.eq_ignore_ascii_case("Arrow") {
                Some(Self::ArrowType)
            } else if word.eq_ignore_ascii_case("LandingMode")
                || word.eq_ignore_ascii_case("Landing")
            {
                Some(Self::LandingMode)
            } else if word.eq_ignore_ascii_case("LandingLength") {
                Some(Self::LandingLength)
            } else {
                None
            }
        }
    }

    /// Typed option update payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum LeaderOptionValueV1 {
        StyleName(String),
        FontName(String),
        TextHeight(f64),
        TextGap(f64),
        ArrowSize(f64),
        ArrowType(ArrowType),
        LandingMode(LandingMode),
        LandingLength(f64),
    }

    impl LeaderOptionValueV1 {
        /// Option key corresponding to this typed payload.
        pub fn key(&self) -> LeaderOptionKeyV1 {
            match self {
                Self::StyleName(_) => LeaderOptionKeyV1::StyleName,
                Self::FontName(_) => LeaderOptionKeyV1::FontName,
                Self::TextHeight(_) => LeaderOptionKeyV1::TextHeight,
                Self::TextGap(_) => LeaderOptionKeyV1::TextGap,
                Self::ArrowSize(_) => LeaderOptionKeyV1::ArrowSize,
                Self::ArrowType(_) => LeaderOptionKeyV1::ArrowType,
                Self::LandingMode(_) => LeaderOptionKeyV1::LandingMode,
                Self::LandingLength(_) => LeaderOptionKeyV1::LandingLength,
            }
        }
    }

    /// Family-specific initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: LeaderOperationV1,
        pub cplane: CPlaneFrameV1,
        pub options: LeaderOptionsV1,
    }

    /// Complete initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Parsed user input accepted by [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Undo,
        Point(Point3),
        PointWithSnap { point: Point3, snap: SnapSourceV1 },
        Scalar(f64),
        Text(String),
        LeaderText(String),
        Select(Vec<OperandRefV1>),
        SelectOption(LeaderOptionKeyV1),
        SetOption(LeaderOptionValueV1),
    }

    /// One bounded event.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: ParsedInputV1,
    }

    /// Actions advertised at a prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        UndoPoint,
        FinishPoints,
        SetOption,
        Cancel,
    }

    /// The prompt an `AwaitInput` step is waiting on.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        ArrowPoint,
        NextPoint { point_count: usize },
        LeaderText,
        OptionValue(LeaderOptionKeyV1),
    }

    impl FamilyPromptV1 {
        /// Human-readable prompt label.
        pub fn text(self) -> &'static str {
            match self {
                Self::ArrowPoint => PROMPT_ARROW_POINT,
                Self::NextPoint { .. } => PROMPT_NEXT_POINT,
                Self::LeaderText => PROMPT_LEADER_TEXT,
                Self::OptionValue(key) => key.prompt_text(),
            }
        }
    }

    /// Outcome of one accepted session step.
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
        Cancelled,
    }

    /// One reply step.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// Undo intent of a leader plan: always one single undo transaction on commit.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Exact producer tag for the planned annotation.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum LeaderProducerV1 {
        ExactLeaderAnnotation,
    }

    /// Family-specific plan payload for a completed `Leader`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct LeaderFamilyPlanV1 {
        pub geometry: LeaderGeometry,
        pub text_lines: Vec<String>,
        pub arrow_snap: SnapSourceV1,
        pub persisted_options: LeaderOptionsV1,
        pub encoded_record: Vec<u8>,
        pub producer: LeaderProducerV1,
    }

    /// Operation-specific plan data.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        Leader(LeaderFamilyPlanV1),
    }

    /// Immutable execution plan emitted once leader text is committed.
    #[derive(Clone, Debug, PartialEq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<ObjectIdV1>,
        pub history_intent: HistoryIntentV1,
        pub undo_transaction_count: u32,
        pub family: FamilyPlanV1,
    }

    impl PlanV1 {
        /// Validate version, identity, limits, undo count, and exact leader invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "Leader: unsupported plan schema version",
                    false,
                ));
            }
            let correlation = Some(self.correlation);
            validate_identity(&self.correlation)?;
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply
                || self.undo_transaction_count != 1
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidOptionValue,
                    correlation,
                    FamilyFieldV1::HistoryIntent,
                    "Leader: plan must use a single undo transaction on commit",
                    false,
                ));
            }
            let operands = operand_records(&self.expected_operands).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "Leader: the plan record count overflows",
                    false,
                )
            })?;
            let records = operands
                .checked_add(self.consume_ids.len())
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        correlation,
                        FamilyFieldV1::Plan,
                        "Leader: the plan record count overflows",
                        false,
                    )
                })?;
            if records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    correlation,
                    FamilyFieldV1::Plan,
                    "Leader: the plan exceeds the record limit",
                    false,
                ));
            }
            for operand in &self.expected_operands {
                validate_operand(operand)?;
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidOptionValue,
                    correlation,
                    FamilyFieldV1::ConsumeIds,
                    "Leader: plan must not consume existing objects",
                    false,
                ));
            }
            match &self.family {
                FamilyPlanV1::Leader(plan) => {
                    plan.persisted_options.validate(correlation)?;
                    plan.arrow_snap.validate(correlation)?;
                    match plan.arrow_snap.operand() {
                        Some(op) => {
                            if self.expected_operands.as_slice() != std::slice::from_ref(op) {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::InvalidRecord,
                                    correlation,
                                    FamilyFieldV1::Operand,
                                    "Leader: expected_operands must match the snapped arrow operand",
                                    false,
                                ));
                            }
                        }
                        None => {
                            if !self.expected_operands.is_empty() {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::InvalidRecord,
                                    correlation,
                                    FamilyFieldV1::Operand,
                                    "Leader: FreePoint plan must have empty expected_operands",
                                    false,
                                ));
                            }
                        }
                    }
                    let rebuilt = build_leader(
                        &plan.geometry.points,
                        &plan.geometry.text,
                        plan.geometry.plane,
                        &plan.persisted_options.to_style(),
                    )
                    .map_err(|err| map_leader_error(err, correlation, false))?;
                    if rebuilt != plan.geometry {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidRecord,
                            correlation,
                            FamilyFieldV1::Plan,
                            "Leader: plan geometry does not match exact pure-core invariants",
                            false,
                        ));
                    }
                    let expected_lines: Vec<String> = leader_text_lines(&plan.geometry.text)
                        .into_iter()
                        .map(str::to_owned)
                        .collect();
                    if plan.text_lines != expected_lines {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidRecord,
                            correlation,
                            FamilyFieldV1::Text,
                            "Leader: plan text_lines do not match annotation text",
                            false,
                        ));
                    }
                    let decoded = decode_leader_record_v1(&plan.encoded_record)
                        .map_err(|err| map_leader_error(err, correlation, false))?;
                    if decoded != plan.geometry {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidRecord,
                            correlation,
                            FamilyFieldV1::Plan,
                            "Leader: encoded leader record disagrees with exact geometry",
                            false,
                        ));
                    }
                }
            }
            Ok(())
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum PointReturnStage {
        ArrowPoint,
        NextPoint,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        ArrowPoint,
        NextPoint,
        LeaderText,
        OptionValue {
            key: LeaderOptionKeyV1,
            return_to: PointReturnStage,
        },
        Closed,
    }

    /// One independent `Leader` command session.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        frame: CPlaneFrameV1,
        options: LeaderOptionsV1,
        points: Vec<Point3>,
        arrow_snap: SnapSourceV1,
        arrow_snap_revision: Option<u64>,
        stage: StageV1,
    }

    impl Session {
        /// Validate the initial snapshot and start at the arrow-point prompt.
        /// A refused snapshot creates no session.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                frame: input.family.cplane,
                options: input.family.options,
                points: Vec::new(),
                arrow_snap: SnapSourceV1::FreePoint,
                arrow_snap_revision: None,
                stage: StageV1::ArrowPoint,
            };
            let actions = session.actions_for_stage();
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::ArrowPoint,
                    diagnostic: None,
                    actions,
                },
            };
            Ok((session, step))
        }

        /// The prompt the session is currently waiting on, if any.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::ArrowPoint => Some(FamilyPromptV1::ArrowPoint),
                StageV1::NextPoint => Some(FamilyPromptV1::NextPoint {
                    point_count: self.points.len(),
                }),
                StageV1::LeaderText => Some(FamilyPromptV1::LeaderText),
                StageV1::OptionValue { key, .. } => Some(FamilyPromptV1::OptionValue(key)),
                StageV1::Closed => None,
            }
        }

        /// True once the session has completed or cancelled.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// The last accepted correlation header.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// The currently collected polyline vertices (empty after `Cancel`? No:
        /// returns staged vertices; on `Cancel` no `PlanV1` is emitted so the
        /// document remains unchanged).
        pub fn points(&self) -> &[Point3] {
            &self.points
        }

        /// Current session options (retained for host persistence across runs).
        pub fn options(&self) -> &LeaderOptionsV1 {
            &self.options
        }

        /// Advance the session by one event. On `Err`, session state and request
        /// watermark remain completely unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "Leader: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "Leader: unsupported event schema version",
                ));
            }
            validate_event_bounds(&event)?;
            self.admit(&event.correlation)?;

            let correlation = event.correlation;
            let prev_correlation = self.correlation;
            let prev_revision = self.revision;
            self.correlation = correlation;
            self.revision = correlation.document_revision;

            let outcome = match self.feed_parsed(event.value) {
                Ok(outcome) => outcome,
                Err(err) => {
                    self.correlation = prev_correlation;
                    self.revision = prev_revision;
                    return Err(err);
                }
            };
            match &outcome {
                StepOutcomeV1::Ready { .. }
                | StepOutcomeV1::Cancelled
                | StepOutcomeV1::Refused { terminal: true, .. } => {
                    self.stage = StageV1::Closed;
                }
                StepOutcomeV1::AwaitInput { .. }
                | StepOutcomeV1::Refused {
                    terminal: false, ..
                } => {}
            }

            Ok(StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome,
            })
        }

        fn actions_for_stage(&self) -> Vec<ActionV1> {
            match self.stage {
                StageV1::ArrowPoint => vec![ActionV1::SetOption, ActionV1::Cancel],
                StageV1::NextPoint => {
                    let mut actions = vec![ActionV1::UndoPoint, ActionV1::SetOption];
                    if self.points.len() >= 2 {
                        actions.push(ActionV1::FinishPoints);
                    }
                    actions.push(ActionV1::Cancel);
                    actions
                }
                StageV1::LeaderText | StageV1::OptionValue { .. } => vec![ActionV1::Cancel],
                StageV1::Closed => Vec::new(),
            }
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
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: &str,
        ) -> StepOutcomeV1 {
            let Some(prompt) = self.prompt() else {
                return StepOutcomeV1::Refused {
                    error: ErrorV1::new(
                        ErrorCodeV1::AlreadyComplete,
                        Some(self.correlation),
                        FamilyFieldV1::Family,
                        "Leader: the session is already complete",
                        false,
                    ),
                    terminal: true,
                };
            };
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
                actions: self.actions_for_stage(),
            }
        }

        fn await_current(&self) -> StepOutcomeV1 {
            let Some(prompt) = self.prompt() else {
                return StepOutcomeV1::Cancelled;
            };
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: None,
                actions: self.actions_for_stage(),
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
                    "Leader: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "Leader: the document revision is stale",
                ));
            }
            if let Some(snap_rev) = self.arrow_snap_revision {
                if correlation.document_revision != snap_rev {
                    return Err(self.error(
                        ErrorCodeV1::StaleRevision,
                        Some(*correlation),
                        FamilyFieldV1::DocumentRevision,
                        "Leader: document revision changed after exact-geometry arrow snap",
                    ));
                }
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Leader: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Leader: the request was already accepted",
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
                    "Leader: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            if let ParsedInputV1::Cancel = input {
                return Ok(StepOutcomeV1::Cancelled);
            }

            if let StageV1::OptionValue { key, return_to } = self.stage {
                return self.feed_option_value(key, return_to, input);
            }

            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => self.handle_enter(),
                ParsedInputV1::Undo => Ok(self.handle_undo()),
                ParsedInputV1::Point(pt) => self.handle_point(pt, SnapSourceV1::FreePoint),
                ParsedInputV1::PointWithSnap { point, snap } => self.handle_point(point, snap),
                ParsedInputV1::Scalar(val) => {
                    if !val.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::Scalar,
                            "Leader: the scalar is not finite",
                        ));
                    }
                    Ok(self.retry(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Scalar,
                        "Leader: a bare number cannot answer this prompt",
                    ))
                }
                ParsedInputV1::Text(text) => self.handle_text(text),
                ParsedInputV1::LeaderText(text) => self.handle_leader_text(text),
                ParsedInputV1::Select(_) => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Selection,
                    "Leader: pick points rather than objects",
                )),
                ParsedInputV1::SelectOption(key) => self.enter_option_prompt(key),
                ParsedInputV1::SetOption(val) => self.apply_option_value(val),
            }
        }

        fn handle_enter(&mut self) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::ArrowPoint | StageV1::LeaderText => Ok(StepOutcomeV1::Cancelled),
                StageV1::NextPoint => {
                    if self.points.len() < 2 {
                        return Ok(self.retry(
                            ErrorCodeV1::InsufficientPoints,
                            FamilyFieldV1::Point,
                            "Leader: at least 2 distinct points are required before entering text",
                        ));
                    }
                    self.stage = StageV1::LeaderText;
                    Ok(self.await_current())
                }
                StageV1::OptionValue { return_to, .. } => {
                    self.stage = match return_to {
                        PointReturnStage::ArrowPoint => StageV1::ArrowPoint,
                        PointReturnStage::NextPoint => StageV1::NextPoint,
                    };
                    Ok(self.await_current())
                }
                StageV1::Closed => Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "Leader: the session is already complete",
                )),
            }
        }

        fn handle_undo(&mut self) -> StepOutcomeV1 {
            match self.stage {
                StageV1::ArrowPoint | StageV1::LeaderText | StageV1::OptionValue { .. } => self
                    .retry(
                        ErrorCodeV1::NothingToUndo,
                        FamilyFieldV1::Point,
                        "Leader: there is no point to undo at this prompt",
                    ),
                StageV1::NextPoint => {
                    if self.points.pop().is_none() {
                        return self.retry(
                            ErrorCodeV1::NothingToUndo,
                            FamilyFieldV1::Point,
                            "Leader: there are no points to undo",
                        );
                    }
                    if self.points.is_empty() {
                        self.arrow_snap = SnapSourceV1::FreePoint;
                        self.arrow_snap_revision = None;
                        self.stage = StageV1::ArrowPoint;
                    }
                    self.await_current()
                }
                StageV1::Closed => self.retry(
                    ErrorCodeV1::AlreadyComplete,
                    FamilyFieldV1::Family,
                    "Leader: the session is already complete",
                ),
            }
        }

        fn handle_point(
            &mut self,
            point: Point3,
            snap: SnapSourceV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if !finite3(point) {
                return Err(self.error(
                    ErrorCodeV1::NonFinite,
                    Some(self.correlation),
                    FamilyFieldV1::Point,
                    "Leader: the point is not finite",
                ));
            }
            if let Err(err) = snap.validate(Some(self.correlation)) {
                if err.retryable {
                    return Ok(StepOutcomeV1::AwaitInput {
                        prompt: self.prompt().unwrap_or(FamilyPromptV1::ArrowPoint),
                        diagnostic: Some(err),
                        actions: self.actions_for_stage(),
                    });
                }
                return Err(err);
            }

            match self.stage {
                StageV1::ArrowPoint => {
                    self.arrow_snap_revision =
                        snap.operand().map(|_| self.correlation.document_revision);
                    self.points.push(point);
                    self.arrow_snap = snap;
                    self.stage = StageV1::NextPoint;
                    Ok(self.await_current())
                }
                StageV1::NextPoint => {
                    if self.points.len() >= MAX_LEADER_POINTS {
                        return Err(self.error(
                            ErrorCodeV1::LimitExceeded,
                            Some(self.correlation),
                            FamilyFieldV1::Point,
                            "Leader: maximum number of polyline points exceeded",
                        ));
                    }
                    if let Some(&prev) = self.points.last() {
                        let dist = crate::text::dist(prev, point);
                        if !dist.is_finite() {
                            return Err(self.error(
                                ErrorCodeV1::NonFinite,
                                Some(self.correlation),
                                FamilyFieldV1::Point,
                                "Leader: segment length overflows finite range",
                            ));
                        }
                        if dist <= LEADER_EPS {
                            return Ok(self.retry(
                                ErrorCodeV1::CoincidentPoint,
                                FamilyFieldV1::Point,
                                "Leader: consecutive points must be distinct",
                            ));
                        }
                    }
                    self.points.push(point);
                    Ok(self.await_current())
                }
                StageV1::LeaderText => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Text,
                    "Leader: enter text for the leader annotation",
                )),
                StageV1::OptionValue { .. } => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Option,
                    "Leader: enter an option value",
                )),
                StageV1::Closed => Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "Leader: the session is already complete",
                )),
            }
        }

        fn handle_text(&mut self, text: String) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::ArrowPoint | StageV1::NextPoint => {
                    let word = text.trim();
                    if word.eq_ignore_ascii_case("Undo") || word.eq_ignore_ascii_case("U") {
                        return Ok(self.handle_undo());
                    }
                    if let Some(key) = LeaderOptionKeyV1::parse_name(word) {
                        return self.enter_option_prompt(key);
                    }
                    Ok(self.retry(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Text,
                        "Leader: unknown option or unsupported text at point prompt",
                    ))
                }
                StageV1::LeaderText => self.commit_with_text(text),
                StageV1::OptionValue { .. } => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Option,
                    "Leader: enter an option value",
                )),
                StageV1::Closed => Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "Leader: the session is already complete",
                )),
            }
        }

        fn handle_leader_text(&mut self, text: String) -> Result<StepOutcomeV1, ErrorV1> {
            match self.stage {
                StageV1::LeaderText => self.commit_with_text(text),
                _ => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Text,
                    "Leader: finish polyline points before entering leader text",
                )),
            }
        }

        fn enter_option_prompt(
            &mut self,
            key: LeaderOptionKeyV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            let return_to = match self.stage {
                StageV1::ArrowPoint => PointReturnStage::ArrowPoint,
                StageV1::NextPoint => PointReturnStage::NextPoint,
                _ => {
                    return Ok(self.retry(
                        ErrorCodeV1::UnsupportedRoute,
                        FamilyFieldV1::Option,
                        "Leader: options can only be changed during point entry",
                    ));
                }
            };
            self.stage = StageV1::OptionValue { key, return_to };
            Ok(self.await_current())
        }

        fn apply_option_value(
            &mut self,
            value: LeaderOptionValueV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            if !matches!(
                self.stage,
                StageV1::ArrowPoint | StageV1::NextPoint | StageV1::OptionValue { .. }
            ) {
                return Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Option,
                    "Leader: options can only be changed during point entry",
                ));
            }
            let mut candidate = self.options.clone();
            match value {
                LeaderOptionValueV1::StyleName(s) => candidate.style_name = s,
                LeaderOptionValueV1::FontName(s) => candidate.font_name = s,
                LeaderOptionValueV1::TextHeight(v) => {
                    if !v.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::TextHeight,
                            "Leader: text height is not finite",
                        ));
                    }
                    candidate.text_height = v;
                }
                LeaderOptionValueV1::TextGap(v) => {
                    if !v.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::TextGap,
                            "Leader: text gap is not finite",
                        ));
                    }
                    candidate.text_gap = v;
                }
                LeaderOptionValueV1::ArrowSize(v) => {
                    if !v.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::ArrowSize,
                            "Leader: arrow size is not finite",
                        ));
                    }
                    candidate.arrow_size = v;
                }
                LeaderOptionValueV1::ArrowType(t) => candidate.arrow_type = t,
                LeaderOptionValueV1::LandingMode(m) => candidate.landing_mode = m,
                LeaderOptionValueV1::LandingLength(v) => {
                    if !v.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::LandingLength,
                            "Leader: landing length is not finite",
                        ));
                    }
                    candidate.landing_length = v;
                }
            }
            if let Err(err) = candidate.validate(Some(self.correlation)) {
                return Ok(StepOutcomeV1::AwaitInput {
                    prompt: self.prompt().unwrap_or(FamilyPromptV1::ArrowPoint),
                    diagnostic: Some(ErrorV1 {
                        retryable: true,
                        ..err
                    }),
                    actions: self.actions_for_stage(),
                });
            }
            self.options = candidate;
            if let StageV1::OptionValue { return_to, .. } = self.stage {
                self.stage = match return_to {
                    PointReturnStage::ArrowPoint => StageV1::ArrowPoint,
                    PointReturnStage::NextPoint => StageV1::NextPoint,
                };
            }
            Ok(self.await_current())
        }

        fn feed_option_value(
            &mut self,
            key: LeaderOptionKeyV1,
            return_to: PointReturnStage,
            input: ParsedInputV1,
        ) -> Result<StepOutcomeV1, ErrorV1> {
            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Enter => {
                    self.stage = match return_to {
                        PointReturnStage::ArrowPoint => StageV1::ArrowPoint,
                        PointReturnStage::NextPoint => StageV1::NextPoint,
                    };
                    Ok(self.await_current())
                }
                ParsedInputV1::Scalar(val) => match key {
                    LeaderOptionKeyV1::TextHeight => {
                        self.apply_option_value(LeaderOptionValueV1::TextHeight(val))
                    }
                    LeaderOptionKeyV1::TextGap => {
                        self.apply_option_value(LeaderOptionValueV1::TextGap(val))
                    }
                    LeaderOptionKeyV1::ArrowSize => {
                        self.apply_option_value(LeaderOptionValueV1::ArrowSize(val))
                    }
                    LeaderOptionKeyV1::LandingLength => {
                        self.apply_option_value(LeaderOptionValueV1::LandingLength(val))
                    }
                    _ => Ok(self.retry(
                        ErrorCodeV1::InvalidOptionValue,
                        FamilyFieldV1::Option,
                        "Leader: this option expects text rather than a number",
                    )),
                },
                ParsedInputV1::Text(text) => match key {
                    LeaderOptionKeyV1::StyleName => {
                        self.apply_option_value(LeaderOptionValueV1::StyleName(text))
                    }
                    LeaderOptionKeyV1::FontName => {
                        self.apply_option_value(LeaderOptionValueV1::FontName(text))
                    }
                    LeaderOptionKeyV1::ArrowType => {
                        let Some(parsed) = parse_arrow_type(&text) else {
                            return Ok(self.retry(
                                ErrorCodeV1::InvalidOptionValue,
                                FamilyFieldV1::Option,
                                "Leader: expected SolidTriangle, OpenArrow, Tick, Dot, or None",
                            ));
                        };
                        self.apply_option_value(LeaderOptionValueV1::ArrowType(parsed))
                    }
                    LeaderOptionKeyV1::LandingMode => {
                        let Some(parsed) = parse_landing_mode(&text) else {
                            return Ok(self.retry(
                                ErrorCodeV1::InvalidOptionValue,
                                FamilyFieldV1::Option,
                                "Leader: expected Auto, Horizontal, or Aligned",
                            ));
                        };
                        self.apply_option_value(LeaderOptionValueV1::LandingMode(parsed))
                    }
                    LeaderOptionKeyV1::TextHeight
                    | LeaderOptionKeyV1::TextGap
                    | LeaderOptionKeyV1::ArrowSize
                    | LeaderOptionKeyV1::LandingLength => {
                        let Some(val) = crate::text::python_float(&text) else {
                            return Ok(self.retry(
                                ErrorCodeV1::InvalidOptionValue,
                                FamilyFieldV1::Option,
                                "Leader: expected a finite numeric value",
                            ));
                        };
                        if !val.is_finite() {
                            return Err(self.error(
                                ErrorCodeV1::NonFinite,
                                Some(self.correlation),
                                FamilyFieldV1::Scalar,
                                "Leader: option value is not finite",
                            ));
                        }
                        let opt = match key {
                            LeaderOptionKeyV1::TextHeight => LeaderOptionValueV1::TextHeight(val),
                            LeaderOptionKeyV1::TextGap => LeaderOptionValueV1::TextGap(val),
                            LeaderOptionKeyV1::ArrowSize => LeaderOptionValueV1::ArrowSize(val),
                            LeaderOptionKeyV1::LandingLength => {
                                LeaderOptionValueV1::LandingLength(val)
                            }
                            _ => LeaderOptionValueV1::TextGap(val),
                        };
                        self.apply_option_value(opt)
                    }
                },
                ParsedInputV1::SetOption(val) => {
                    if val.key() != key {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidOptionValue,
                            FamilyFieldV1::Option,
                            "Leader: typed option value does not match pending option prompt",
                        ));
                    }
                    self.apply_option_value(val)
                }
                _ => Ok(self.retry(
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Option,
                    "Leader: enter a value for the pending option",
                )),
            }
        }

        fn commit_with_text(&mut self, text: String) -> Result<StepOutcomeV1, ErrorV1> {
            let style = self.options.to_style();
            let geometry =
                match build_leader(&self.points, &text, self.frame.to_leader_plane(), &style) {
                    Ok(g) => g,
                    Err(LeaderError::EmptyText) => {
                        return Ok(self.retry(
                            ErrorCodeV1::EmptyText,
                            FamilyFieldV1::Text,
                            "Leader: text cannot be empty",
                        ));
                    }
                    Err(err) => {
                        let mapped = map_leader_error(err, Some(self.correlation), true);
                        self.stage = StageV1::NextPoint;
                        return Ok(self.retry(mapped.code, mapped.field, &mapped.diagnostic));
                    }
                };

            let encoded_record = encode_leader_record_v1(&geometry)
                .map_err(|err| map_leader_error(err, Some(self.correlation), false))?;

            let text_lines = leader_text_lines(&geometry.text)
                .into_iter()
                .map(str::to_owned)
                .collect();

            let mut expected_operands = Vec::new();
            if let Some(op) = self.arrow_snap.operand() {
                expected_operands.push(op.clone());
            }

            let plan = PlanV1 {
                schema_version: SCHEMA_VERSION,
                correlation: self.correlation,
                expected_operands,
                consume_ids: Vec::new(),
                history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                undo_transaction_count: 1,
                family: FamilyPlanV1::Leader(LeaderFamilyPlanV1 {
                    geometry,
                    text_lines,
                    arrow_snap: self.arrow_snap.clone(),
                    persisted_options: self.options.clone(),
                    encoded_record,
                    producer: LeaderProducerV1::ExactLeaderAnnotation,
                }),
            };
            plan.validate()?;
            Ok(StepOutcomeV1::Ready { plan })
        }
    }

    fn parse_arrow_type(text: &str) -> Option<ArrowType> {
        let word = text.trim();
        if word.eq_ignore_ascii_case("SolidTriangle") || word.eq_ignore_ascii_case("Solid") {
            Some(ArrowType::SolidTriangle)
        } else if word.eq_ignore_ascii_case("OpenArrow") || word.eq_ignore_ascii_case("Open") {
            Some(ArrowType::OpenArrow)
        } else if word.eq_ignore_ascii_case("Tick") {
            Some(ArrowType::Tick)
        } else if word.eq_ignore_ascii_case("Dot") {
            Some(ArrowType::Dot)
        } else if word.eq_ignore_ascii_case("None") {
            Some(ArrowType::None)
        } else {
            None
        }
    }

    fn parse_landing_mode(text: &str) -> Option<LandingMode> {
        let word = text.trim();
        if word.eq_ignore_ascii_case("Auto") {
            Some(LandingMode::Auto)
        } else if word.eq_ignore_ascii_case("Horizontal") {
            Some(LandingMode::Horizontal)
        } else if word.eq_ignore_ascii_case("Aligned") {
            Some(LandingMode::Aligned)
        } else {
            None
        }
    }

    fn finite3(p: Point3) -> bool {
        let [x, y, z] = p;
        x.is_finite() && y.is_finite() && z.is_finite()
    }

    fn map_leader_error(
        err: LeaderError,
        correlation: Option<CorrelationV1>,
        retryable: bool,
    ) -> ErrorV1 {
        let (code, field, msg) = match err {
            LeaderError::TooFewPoints => (
                ErrorCodeV1::InsufficientPoints,
                FamilyFieldV1::Point,
                "Leader: at least 2 distinct points are required",
            ),
            LeaderError::TooManyPoints => (
                ErrorCodeV1::LimitExceeded,
                FamilyFieldV1::Point,
                "Leader: too many polyline points",
            ),
            LeaderError::NonFiniteCoordinate | LeaderError::Overflow => (
                ErrorCodeV1::NonFinite,
                FamilyFieldV1::Point,
                "Leader: coordinates must be finite",
            ),
            LeaderError::CoincidentConsecutivePoints => (
                ErrorCodeV1::CoincidentPoint,
                FamilyFieldV1::Point,
                "Leader: consecutive points must be distinct",
            ),
            LeaderError::InvalidTextGap => (
                ErrorCodeV1::InvalidTextGap,
                FamilyFieldV1::TextGap,
                "Leader: text_gap must be finite and non-negative",
            ),
            LeaderError::InvalidTextHeight => (
                ErrorCodeV1::InvalidTextHeight,
                FamilyFieldV1::TextHeight,
                "Leader: text_height must be finite and positive",
            ),
            LeaderError::InvalidArrowSize => (
                ErrorCodeV1::InvalidArrowSize,
                FamilyFieldV1::ArrowSize,
                "Leader: arrow_size must be finite and non-negative",
            ),
            LeaderError::InvalidLandingLength => (
                ErrorCodeV1::InvalidLandingLength,
                FamilyFieldV1::LandingLength,
                "Leader: landing_length must be finite and non-negative",
            ),
            LeaderError::InvalidPlane => (
                ErrorCodeV1::InvalidPlane,
                FamilyFieldV1::CPlane,
                "Leader: construction plane must be finite and orthonormal",
            ),
            LeaderError::EmptyText => (
                ErrorCodeV1::EmptyText,
                FamilyFieldV1::Text,
                "Leader: text cannot be empty",
            ),
            LeaderError::TextTooLong => (
                ErrorCodeV1::LimitExceeded,
                FamilyFieldV1::Text,
                "Leader: text exceeds the byte limit",
            ),
            LeaderError::InvalidStyleName => (
                ErrorCodeV1::InvalidStyleName,
                FamilyFieldV1::StyleName,
                "Leader: style name must be non-empty and valid",
            ),
            LeaderError::InvalidFontName => (
                ErrorCodeV1::InvalidFontName,
                FamilyFieldV1::FontName,
                "Leader: font name must be non-empty and valid",
            ),
            LeaderError::InvalidSegmentIndex
            | LeaderError::InvalidParameter
            | LeaderError::InvalidRecord => (
                ErrorCodeV1::InvalidRecord,
                FamilyFieldV1::Plan,
                "Leader: invalid leader record or geometry",
            ),
        };
        ErrorV1::new(code, correlation, field, msg, retryable)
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
                "Leader: the correlation identity is nil",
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
                "Leader: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "Leader: a component owner identity is nil",
                    false,
                ));
            }
            if component.owner_id != operand.object_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "Leader: component owner differs from operand object",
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

    fn validate_input(input: &InputV1) -> Result<(), ErrorV1> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "Leader: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "Leader: begin uses request 1",
                false,
            ));
        }
        let records = operand_records(&input.operands).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::Operand,
                "Leader: the operand list overflows",
                false,
            )
        })?;
        if records > MAX_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                Some(input.correlation),
                FamilyFieldV1::Operand,
                "Leader: the operand list exceeds the record limit",
                false,
            ));
        }
        for operand in &input.operands {
            validate_operand(operand)?;
        }
        if let Some(frame) = input.frame {
            if !frame.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "Leader: the input frame is not finite",
                    false,
                ));
            }
            if frame != input.family.cplane {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    Some(input.correlation),
                    FamilyFieldV1::CPlane,
                    "Leader: the input frame disagrees with the family cplane",
                    false,
                ));
            }
        }
        if !input.family.cplane.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                Some(input.correlation),
                FamilyFieldV1::CPlane,
                "Leader: the construction plane is not finite",
                false,
            ));
        }
        input
            .family
            .cplane
            .to_leader_plane()
            .validate()
            .map_err(|err| map_leader_error(err, Some(input.correlation), false))?;
        input.family.options.validate(Some(input.correlation))?;
        match input.family.operation {
            LeaderOperationV1::Leader => {}
        }
        Ok(())
    }

    fn validate_event_bounds(event: &EventV1) -> Result<(), ErrorV1> {
        let correlation = event.correlation;
        match &event.value {
            ParsedInputV1::Text(text) | ParsedInputV1::LeaderText(text) => {
                if text.len() > MAX_TEXT_BYTES {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(correlation),
                        FamilyFieldV1::Text,
                        "Leader: the text exceeds the text limit",
                        false,
                    ));
                }
            }
            ParsedInputV1::Select(operands) => {
                let records = operand_records(operands).ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(correlation),
                        FamilyFieldV1::Operand,
                        "Leader: the selection overflows",
                        false,
                    )
                })?;
                if records > MAX_RECORDS {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        Some(correlation),
                        FamilyFieldV1::Operand,
                        "Leader: the selection exceeds the record limit",
                        false,
                    ));
                }
                for operand in operands {
                    validate_operand(operand)?;
                }
            }
            ParsedInputV1::Point(pt) | ParsedInputV1::PointWithSnap { point: pt, .. } => {
                if !finite3(*pt) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        Some(correlation),
                        FamilyFieldV1::Point,
                        "Leader: the point is not finite",
                        false,
                    ));
                }
            }
            ParsedInputV1::Scalar(v) => {
                if !v.is_finite() {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        Some(correlation),
                        FamilyFieldV1::Scalar,
                        "Leader: the scalar is not finite",
                        false,
                    ));
                }
            }
            ParsedInputV1::SetOption(opt) => match opt {
                LeaderOptionValueV1::StyleName(s) => {
                    if s.len() > MAX_STYLE_NAME_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::StyleName,
                            "Leader: the style name exceeds the length limit",
                            false,
                        ));
                    }
                }
                LeaderOptionValueV1::FontName(s) => {
                    if s.len() > MAX_STYLE_NAME_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::FontName,
                            "Leader: the font name exceeds the length limit",
                            false,
                        ));
                    }
                }
                LeaderOptionValueV1::TextHeight(v) => {
                    if !v.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::TextHeight,
                            "Leader: text_height is not finite",
                            false,
                        ));
                    }
                }
                LeaderOptionValueV1::TextGap(v) => {
                    if !v.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::TextGap,
                            "Leader: text_gap is not finite",
                            false,
                        ));
                    }
                }
                LeaderOptionValueV1::ArrowSize(v) => {
                    if !v.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::ArrowSize,
                            "Leader: arrow_size is not finite",
                            false,
                        ));
                    }
                }
                LeaderOptionValueV1::LandingLength(v) => {
                    if !v.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::LandingLength,
                            "Leader: landing_length is not finite",
                            false,
                        ));
                    }
                }
                LeaderOptionValueV1::ArrowType(_) | LeaderOptionValueV1::LandingMode(_) => {}
            },
            ParsedInputV1::Enter
            | ParsedInputV1::Cancel
            | ParsedInputV1::Undo
            | ParsedInputV1::SelectOption(_) => {}
        }
        Ok(())
    }
}
