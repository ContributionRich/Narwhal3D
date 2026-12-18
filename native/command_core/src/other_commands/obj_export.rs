//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline OBJExport command-state and request planning (#971).
//!
//! This module is a Rust-only V1 library contract following the `other_commands`
//! offline session pattern (`v1::Session::begin` / `feed`). It never touches
//! Python, a host pointer, or a document directly: selected operands and exact
//! export geometry are supplied as owned values, and `pure_core::obj_export`
//! performs all OBJ/MTL encoding in Rust.
//!
//! # State machine
//!
//! ```text
//! SelectObjects (if no preselection) -> ConfigureOptions -> AwaitService -> Ready
//! ```
//!
//! - All export options (`Geometry`, `Trims`, `LineEndings`, `SignificantDigits`,
//!   `ExportMtl`, `MapZToY`, `Naming`, `PolylineStyle`, `WeldVertices`,
//!   `MeshTolerance`, `MeshAngleDeg`, `MtlFilename`) persist in session state
//!   across prompts and option updates.
//! - `Cancel` is accepted at every live stage (`SelectObjects`, `ConfigureOptions`,
//!   `AwaitService`) and closes the session without emitting a plan or changing
//!   document state.
//! - Completed export plans emit `HistoryIntentV1::NoNewRecord` with empty
//!   `consume_ids` and exact `.obj` + optional `.mtl` bytes.

pub mod v1 {
    pub use narwhal_pure_core::obj_export::{
        export_obj, export_obj_with_budget, ExportGeometry, ExportObject, GeometryMode,
        LineEndings, MeshData, NamingMode, NurbsCurve2dData, NurbsCurveData, NurbsSurfaceData,
        ObjColor, ObjExportError, ObjExportOptions, ObjExportStats, PolylineData, PolylineStyle,
        TrimCurveData, TrimLoopData, TrimMode,
    };

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// Maximum total records across nested operand/component lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// Maximum bytes in one UTF-8 text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// Maximum aggregate OBJ/MTL payload bytes.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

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

    /// A captured construction plane.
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
    }

    /// Session-local identity for one event.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Typed error alternatives for OBJExport.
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
        InvalidOption,
        InvalidTolerance,
        InvalidSignificantDigits,
        ExportFailed,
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
        Selection,
        Option,
        Text,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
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

        /// Structural validation of a received error record.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "OBJExport: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "OBJExport: the error diagnostic exceeds the text limit",
                    false,
                ));
            }
            if let Some(correlation) = self.correlation {
                validate_identity(&correlation)?;
            }
            Ok(())
        }
    }

    /// The one operation this family implements.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ObjExportOperationV1 {
        ObjExport,
    }

    /// The family half of the initial snapshot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: ObjExportOperationV1,
        pub options: ObjExportOptions,
    }

    impl Default for FamilyInputV1 {
        fn default() -> Self {
            Self {
                operation: ObjExportOperationV1::ObjExport,
                options: ObjExportOptions::default(),
            }
        }
    }

    /// Complete initial snapshot for `Session::begin`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Typed option updates accepted at live prompts.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ObjExportOptionV1 {
        Geometry(GeometryMode),
        Trims(TrimMode),
        LineEndings(LineEndings),
        SignificantDigits(u8),
        ExportMtl(bool),
        MapZToY(bool),
        Naming(NamingMode),
        PolylineStyle(PolylineStyle),
        WeldVertices(bool),
        MeshTolerance(f64),
        MeshAngleDeg(f64),
        MtlFilename(Option<String>),
    }

    /// Parsed user input variants accepted by `EventV1`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Select(Vec<OperandRefV1>),
        Option(ObjExportOptionV1),
        Text(String),
    }

    /// A typed service refusal.
    #[derive(Clone, Debug, PartialEq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Which service a correlation names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveExportGeometry,
    }

    /// Identity of one outstanding service exchange.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Service request emitted when the user confirms export.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceRequestV1 {
        ResolveExportGeometry {
            operands: Vec<OperandRefV1>,
            options: ObjExportOptions,
        },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ResolveExportGeometry { .. } => FamilyServiceKindV1::ResolveExportGeometry,
            }
        }
    }

    /// Service result carrying resolved export geometry or a named refusal.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        ExportGeometryResolved { objects: Vec<ExportObject> },
        NamedRefusal(NamedRefusal),
    }

    /// A bounded service request.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// A bounded service reply.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Event payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// One bounded event.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Prompts for OBJExport.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        SelectObjects,
        ConfigureOptions,
    }

    impl FamilyPromptV1 {
        /// Prompt label shown to the user.
        pub fn text(self) -> &'static str {
            match self {
                Self::SelectObjects => "Select objects to export:",
                Self::ConfigureOptions => "OBJ export options (press Enter to export):",
            }
        }
    }

    /// Declared session actions (unused in V1).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {}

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

    /// Document Undo intent. OBJExport never alters the document or creates an Undo record.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Operation-specific plan data carrying the encoded `.obj` and optional `.mtl`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        ObjExport {
            options: ObjExportOptions,
            obj_bytes: Vec<u8>,
            mtl_bytes: Option<Vec<u8>>,
            mtl_filename: Option<String>,
            stats: ObjExportStats,
        },
    }

    /// Immutable export plan ready for host file persistence.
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
        /// Structural, version, identity, bound, and family invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "OBJExport: unsupported plan schema version",
                    false,
                ));
            }
            let correlation = Some(self.correlation);
            validate_identity(&self.correlation)?;
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::ConsumeIds,
                    "OBJExport: export must not consume document objects",
                    false,
                ));
            }
            if self.history_intent != HistoryIntentV1::NoNewRecord {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    correlation,
                    FamilyFieldV1::HistoryIntent,
                    "OBJExport: export must use HistoryIntentV1::NoNewRecord",
                    false,
                ));
            }
            validate_operand_budget(
                &self.expected_operands,
                self.correlation,
                FamilyFieldV1::Plan,
                "OBJExport: plan operands exceed the record limit",
            )?;
            for operand in &self.expected_operands {
                validate_operand(operand)?;
            }
            match &self.family {
                FamilyPlanV1::ObjExport {
                    options,
                    obj_bytes,
                    mtl_bytes,
                    mtl_filename,
                    stats: _,
                } => {
                    options.validate().map_err(|e| {
                        ErrorV1::new(
                            ErrorCodeV1::InvalidOption,
                            correlation,
                            FamilyFieldV1::Option,
                            &format!("OBJExport: {e:?}"),
                            false,
                        )
                    })?;
                    if obj_bytes.is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ExportFailed,
                            correlation,
                            FamilyFieldV1::Plan,
                            "OBJExport: encoded OBJ buffer is empty",
                            false,
                        ));
                    }
                    let total_bytes = obj_bytes
                        .len()
                        .checked_add(mtl_bytes.as_ref().map_or(0, Vec::len))
                        .ok_or_else(|| {
                            ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                correlation,
                                FamilyFieldV1::Plan,
                                "OBJExport: encoded payload size overflows",
                                false,
                            )
                        })?;
                    if total_bytes > MAX_PAYLOAD_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            correlation,
                            FamilyFieldV1::Plan,
                            "OBJExport: encoded payload exceeds MAX_PAYLOAD_BYTES",
                            false,
                        ));
                    }
                    if let Some(name) = mtl_filename {
                        if name.len() > MAX_TEXT_BYTES {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                correlation,
                                FamilyFieldV1::Plan,
                                "OBJExport: MTL filename exceeds text limit",
                                false,
                            ));
                        }
                    }
                }
            }
            Ok(())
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
                "OBJExport: the correlation identity is nil",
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
                "OBJExport: an operand identity is nil",
                false,
            ));
        }
        if let Some(component) = &operand.component {
            if component.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "OBJExport: a component owner identity is nil",
                    false,
                ));
            }
            if component.owner_id != operand.object_id || component.revision != operand.revision {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    None,
                    FamilyFieldV1::Operand,
                    "OBJExport: component owner_id and revision must match its operand",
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

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum StageV1 {
        SelectObjects,
        ConfigureOptions,
        Service,
        Closed,
    }

    /// One independent OBJExport session. Options persist across prompts in
    /// `self.options`; sessions share no mutable state.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        operands: Vec<OperandRefV1>,
        options: ObjExportOptions,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validates the initial snapshot and begins at `SelectObjects` (or
        /// `ConfigureOptions` if operands are already preselected).
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            validate_input(&input)?;
            let correlation = input.correlation;
            let stage = if input.operands.is_empty() {
                StageV1::SelectObjects
            } else {
                StageV1::ConfigureOptions
            };
            let initial_prompt = match stage {
                StageV1::SelectObjects => FamilyPromptV1::SelectObjects,
                StageV1::ConfigureOptions => FamilyPromptV1::ConfigureOptions,
                StageV1::Service | StageV1::Closed => unreachable!(),
            };
            let session = Self {
                session_id: correlation.session_id,
                document_id: correlation.document_id,
                correlation,
                revision: correlation.document_revision,
                operands: input.operands,
                options: input.family.options,
                stage,
                pending: None,
                next_service_id: 1,
            };
            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: initial_prompt,
                    diagnostic: None,
                    actions: Vec::new(),
                },
            };
            Ok((session, step))
        }

        /// The prompt the session is currently waiting on, if any.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match self.stage {
                StageV1::SelectObjects => Some(FamilyPromptV1::SelectObjects),
                StageV1::ConfigureOptions => Some(FamilyPromptV1::ConfigureOptions),
                StageV1::Service | StageV1::Closed => None,
            }
        }

        /// True once the session has completed, refused terminally, or cancelled.
        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        /// Current persisted export options in this session.
        pub fn options(&self) -> &ObjExportOptions {
            &self.options
        }

        /// Selected operands currently held by this session.
        pub fn selected_operands(&self) -> &[OperandRefV1] {
            &self.operands
        }

        /// The outstanding service request, if any.
        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        /// Last accepted event correlation.
        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Progresses the session by one event. On `Err`, `self` is unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "OBJExport: the session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "OBJExport: unsupported event schema version",
                ));
            }
            validate_event_bounds(&event)?;
            self.admit(&event.correlation)?;
            let correlation = event.correlation;
            let mut next = self.clone();
            next.correlation = correlation;
            next.revision = correlation.document_revision;
            let outcome = match event.value {
                EventValueV1::Parsed(input) => next.feed_parsed(input)?,
                EventValueV1::ServiceReply(reply) => next.feed_reply(reply, &correlation)?,
            };
            match &outcome {
                StepOutcomeV1::Ready { .. }
                | StepOutcomeV1::Cancelled
                | StepOutcomeV1::Refused { terminal: true, .. } => {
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
            let prompt = self.prompt().unwrap_or(FamilyPromptV1::ConfigureOptions);
            StepOutcomeV1::AwaitInput {
                prompt,
                diagnostic: Some(ErrorV1::new(
                    code,
                    Some(self.correlation),
                    field,
                    diagnostic,
                    true,
                )),
                actions: Vec::new(),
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
                    "OBJExport: the event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "OBJExport: the document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "OBJExport: the request identity is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "OBJExport: the request was already accepted",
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
                    "OBJExport: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn apply_option(&mut self, option: ObjExportOptionV1) -> Result<StepOutcomeV1, ErrorV1> {
            let mut candidate = self.options.clone();
            match option {
                ObjExportOptionV1::Geometry(mode) => candidate.geometry_mode = mode,
                ObjExportOptionV1::Trims(mode) => candidate.trim_mode = mode,
                ObjExportOptionV1::LineEndings(eol) => candidate.line_endings = eol,
                ObjExportOptionV1::SignificantDigits(digits) => {
                    if !(1..=16).contains(&digits) {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidSignificantDigits,
                            FamilyFieldV1::Option,
                            "OBJExport: SignificantDigits must be in 1..=16",
                        ));
                    }
                    candidate.significant_digits = digits;
                }
                ObjExportOptionV1::ExportMtl(val) => candidate.export_mtl = val,
                ObjExportOptionV1::MapZToY(val) => candidate.map_z_to_y = val,
                ObjExportOptionV1::Naming(mode) => candidate.naming_mode = mode,
                ObjExportOptionV1::PolylineStyle(style) => candidate.polyline_style = style,
                ObjExportOptionV1::WeldVertices(val) => candidate.weld_vertices = val,
                ObjExportOptionV1::MeshTolerance(tol) => {
                    if !tol.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::Option,
                            "OBJExport: MeshTolerance is not finite",
                        ));
                    }
                    if tol <= 0.0 {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidTolerance,
                            FamilyFieldV1::Option,
                            "OBJExport: MeshTolerance must be greater than zero",
                        ));
                    }
                    candidate.mesh_tolerance = tol;
                }
                ObjExportOptionV1::MeshAngleDeg(deg) => {
                    if !deg.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::Option,
                            "OBJExport: MeshAngleDeg is not finite",
                        ));
                    }
                    if deg <= 0.0 || deg > 180.0 {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidTolerance,
                            FamilyFieldV1::Option,
                            "OBJExport: MeshAngleDeg must be in (0.0, 180.0]",
                        ));
                    }
                    candidate.mesh_angle_deg = deg;
                }
                ObjExportOptionV1::MtlFilename(name) => candidate.mtl_filename = name,
            }
            if let Err(err) = candidate.validate() {
                return Ok(self.retry(
                    ErrorCodeV1::InvalidOption,
                    FamilyFieldV1::Option,
                    &format!("OBJExport: invalid option ({err:?})"),
                ));
            }
            self.options = candidate;
            Ok(StepOutcomeV1::AwaitInput {
                prompt: self.prompt().unwrap_or(FamilyPromptV1::ConfigureOptions),
                diagnostic: None,
                actions: Vec::new(),
            })
        }

        fn apply_text_option(&mut self, text: &str) -> Result<StepOutcomeV1, ErrorV1> {
            let trimmed = text.trim();
            let Some((raw_key, raw_val)) = trimmed.split_once('=') else {
                return Ok(self.retry(
                    ErrorCodeV1::InvalidOption,
                    FamilyFieldV1::Text,
                    "OBJExport: expected Key=Value option or Enter/Cancel",
                ));
            };
            let key = raw_key.trim().to_ascii_lowercase();
            let val = raw_val.trim();
            let parsed = match key.as_str() {
                "geometry" | "geometrymode" => {
                    if val.eq_ignore_ascii_case("mesh") {
                        ObjExportOptionV1::Geometry(GeometryMode::Mesh)
                    } else if val.eq_ignore_ascii_case("nurbs") {
                        ObjExportOptionV1::Geometry(GeometryMode::Nurbs)
                    } else {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidOption,
                            FamilyFieldV1::Text,
                            "OBJExport: Geometry must be Mesh or Nurbs",
                        ));
                    }
                }
                "trims" | "trimmode" => {
                    if val.eq_ignore_ascii_case("polylines") {
                        ObjExportOptionV1::Trims(TrimMode::Polylines)
                    } else if val.eq_ignore_ascii_case("curves") {
                        ObjExportOptionV1::Trims(TrimMode::Curves)
                    } else {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidOption,
                            FamilyFieldV1::Text,
                            "OBJExport: Trims must be Polylines or Curves",
                        ));
                    }
                }
                "lineendings" | "eol" => {
                    if val.eq_ignore_ascii_case("lf") || val.eq_ignore_ascii_case("unix") {
                        ObjExportOptionV1::LineEndings(LineEndings::Lf)
                    } else if val.eq_ignore_ascii_case("crlf")
                        || val.eq_ignore_ascii_case("windows")
                    {
                        ObjExportOptionV1::LineEndings(LineEndings::CrLf)
                    } else {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidOption,
                            FamilyFieldV1::Text,
                            "OBJExport: LineEndings must be Lf or CrLf",
                        ));
                    }
                }
                "significantdigits" | "digits" => match val.parse::<u8>() {
                    Ok(d) => ObjExportOptionV1::SignificantDigits(d),
                    Err(_) => {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidSignificantDigits,
                            FamilyFieldV1::Text,
                            "OBJExport: SignificantDigits must be an integer in 1..=16",
                        ));
                    }
                },
                "exportmtl" | "mtl" => match parse_bool(val) {
                    Some(b) => ObjExportOptionV1::ExportMtl(b),
                    None => {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidOption,
                            FamilyFieldV1::Text,
                            "OBJExport: ExportMtl must be Yes or No",
                        ));
                    }
                },
                "mapztoy" => match parse_bool(val) {
                    Some(b) => ObjExportOptionV1::MapZToY(b),
                    None => {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidOption,
                            FamilyFieldV1::Text,
                            "OBJExport: MapZToY must be Yes or No",
                        ));
                    }
                },
                "naming" | "namingmode" => {
                    if val.eq_ignore_ascii_case("object") || val.eq_ignore_ascii_case("objectnames")
                    {
                        ObjExportOptionV1::Naming(NamingMode::ObjectNames)
                    } else if val.eq_ignore_ascii_case("layer")
                        || val.eq_ignore_ascii_case("layernames")
                    {
                        ObjExportOptionV1::Naming(NamingMode::LayerNames)
                    } else if val.eq_ignore_ascii_case("both") {
                        ObjExportOptionV1::Naming(NamingMode::Both)
                    } else if val.eq_ignore_ascii_case("none") {
                        ObjExportOptionV1::Naming(NamingMode::None)
                    } else {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidOption,
                            FamilyFieldV1::Text,
                            "OBJExport: Naming must be ObjectNames, LayerNames, Both, or None",
                        ));
                    }
                }
                "polylinestyle" | "polyline" => {
                    if val.eq_ignore_ascii_case("line") {
                        ObjExportOptionV1::PolylineStyle(PolylineStyle::Line)
                    } else if val.eq_ignore_ascii_case("curve") {
                        ObjExportOptionV1::PolylineStyle(PolylineStyle::Curve)
                    } else {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidOption,
                            FamilyFieldV1::Text,
                            "OBJExport: PolylineStyle must be Line or Curve",
                        ));
                    }
                }
                "weldvertices" | "weld" => match parse_bool(val) {
                    Some(b) => ObjExportOptionV1::WeldVertices(b),
                    None => {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidOption,
                            FamilyFieldV1::Text,
                            "OBJExport: WeldVertices must be Yes or No",
                        ));
                    }
                },
                "meshtolerance" | "tolerance" => match val.parse::<f64>() {
                    Ok(t) => ObjExportOptionV1::MeshTolerance(t),
                    Err(_) => {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidTolerance,
                            FamilyFieldV1::Text,
                            "OBJExport: MeshTolerance must be a positive number",
                        ));
                    }
                },
                "meshangle" | "meshangledeg" | "angle" => match val.parse::<f64>() {
                    Ok(a) => ObjExportOptionV1::MeshAngleDeg(a),
                    Err(_) => {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidTolerance,
                            FamilyFieldV1::Text,
                            "OBJExport: MeshAngleDeg must be a number in (0, 180]",
                        ));
                    }
                },
                _ => {
                    return Ok(self.retry(
                        ErrorCodeV1::InvalidOption,
                        FamilyFieldV1::Text,
                        "OBJExport: unrecognized option name",
                    ));
                }
            };
            self.apply_option(parsed)
        }

        fn begin_service(&mut self) -> Result<StepOutcomeV1, ErrorV1> {
            for operand in &self.operands {
                if operand.revision != self.revision {
                    return Err(self.error(
                        ErrorCodeV1::StaleRevision,
                        Some(self.correlation),
                        FamilyFieldV1::Operand,
                        "OBJExport: selected operand revision is stale",
                    ));
                }
            }
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "OBJExport: the service request counter is exhausted",
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::ResolveExportGeometry,
                },
                request: FamilyServiceRequestV1::ResolveExportGeometry {
                    operands: self.operands.clone(),
                    options: self.options.clone(),
                },
            };
            self.stage = StageV1::Service;
            self.pending = Some(request.clone());
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            if self.stage == StageV1::Service {
                return match input {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    _ => Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(self.correlation),
                        FamilyFieldV1::ServiceReply,
                        "OBJExport: a service reply is required",
                    )),
                };
            }
            match input {
                ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                ParsedInputV1::Option(opt) => self.apply_option(opt),
                ParsedInputV1::Text(text) => self.apply_text_option(&text),
                ParsedInputV1::Select(operands) => {
                    if self.stage != StageV1::SelectObjects {
                        return Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Selection,
                            "OBJExport: objects were already selected",
                        ));
                    }
                    if operands.is_empty() {
                        return Ok(self.retry(
                            ErrorCodeV1::EmptySelection,
                            FamilyFieldV1::Selection,
                            "OBJExport: select at least one object to export",
                        ));
                    }
                    self.operands = operands;
                    self.stage = StageV1::ConfigureOptions;
                    Ok(StepOutcomeV1::AwaitInput {
                        prompt: FamilyPromptV1::ConfigureOptions,
                        diagnostic: None,
                        actions: Vec::new(),
                    })
                }
                ParsedInputV1::Enter => match self.stage {
                    StageV1::SelectObjects => {
                        if self.operands.is_empty() {
                            Ok(StepOutcomeV1::Cancelled)
                        } else {
                            self.stage = StageV1::ConfigureOptions;
                            Ok(StepOutcomeV1::AwaitInput {
                                prompt: FamilyPromptV1::ConfigureOptions,
                                diagnostic: None,
                                actions: Vec::new(),
                            })
                        }
                    }
                    StageV1::ConfigureOptions => self.begin_service(),
                    StageV1::Service | StageV1::Closed => unreachable!(),
                },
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
                    "OBJExport: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "OBJExport: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "OBJExport: the service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "OBJExport: the service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "OBJExport: the service reply does not answer this request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "OBJExport: the service reply has the wrong kind",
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
                                "OBJExport: the service refusal belongs to another session or document",
                            ));
                        }
                    }
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::ExportGeometryResolved { objects } => {
                    match export_obj_with_budget(&objects, &self.options, Some(MAX_PAYLOAD_BYTES)) {
                        Ok(output) => {
                            let plan = PlanV1 {
                                schema_version: SCHEMA_VERSION,
                                correlation: *event,
                                expected_operands: self.operands.clone(),
                                consume_ids: Vec::new(),
                                history_intent: HistoryIntentV1::NoNewRecord,
                                family: FamilyPlanV1::ObjExport {
                                    options: self.options.clone(),
                                    obj_bytes: output.obj_bytes,
                                    mtl_bytes: output.mtl_bytes,
                                    mtl_filename: output.mtl_filename,
                                    stats: output.stats,
                                },
                            };
                            plan.validate()?;
                            Ok(StepOutcomeV1::Ready { plan })
                        }
                        Err(ObjExportError::LimitExceeded(msg)) => Ok(StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                Some(*event),
                                FamilyFieldV1::Plan,
                                &format!("OBJExport: {msg}"),
                                false,
                            ),
                            terminal: true,
                        }),
                        Err(err) => Ok(StepOutcomeV1::Refused {
                            error: ErrorV1::new(
                                ErrorCodeV1::ExportFailed,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                &format!("OBJExport: export failed ({err:?})"),
                                false,
                            ),
                            terminal: true,
                        }),
                    }
                }
            }
        }
    }

    fn parse_bool(val: &str) -> Option<bool> {
        if val.eq_ignore_ascii_case("yes") || val.eq_ignore_ascii_case("true") || val == "1" {
            Some(true)
        } else if val.eq_ignore_ascii_case("no") || val.eq_ignore_ascii_case("false") || val == "0"
        {
            Some(false)
        } else {
            None
        }
    }

    fn validate_input(input: &InputV1) -> Result<(), ErrorV1> {
        if input.schema_version != SCHEMA_VERSION {
            return Err(ErrorV1::new(
                ErrorCodeV1::UnsupportedVersion,
                None,
                FamilyFieldV1::SchemaVersion,
                "OBJExport: unsupported input schema version",
                false,
            ));
        }
        validate_identity(&input.correlation)?;
        if input.correlation.request_id != 1 {
            return Err(ErrorV1::new(
                ErrorCodeV1::OutOfOrderRequest,
                Some(input.correlation),
                FamilyFieldV1::RequestId,
                "OBJExport: begin uses request 1",
                false,
            ));
        }
        validate_operand_budget(
            &input.operands,
            input.correlation,
            FamilyFieldV1::Operand,
            "OBJExport: the operand list exceeds the record limit",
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
                    "OBJExport: the input frame is not finite",
                    false,
                ));
            }
        }
        if let Err(err) = input.family.options.validate() {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidOption,
                Some(input.correlation),
                FamilyFieldV1::Option,
                &format!("OBJExport: invalid initial options ({err:?})"),
                false,
            ));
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
                            "OBJExport: text exceeds MAX_TEXT_BYTES",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Select(operands) => {
                    validate_operand_budget(
                        operands,
                        correlation,
                        FamilyFieldV1::Operand,
                        "OBJExport: selection exceeds MAX_RECORDS",
                    )?;
                    for operand in operands {
                        validate_operand(operand)?;
                    }
                }
                ParsedInputV1::Option(ObjExportOptionV1::MeshTolerance(tol)) => {
                    if !tol.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::Option,
                            "OBJExport: MeshTolerance is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Option(ObjExportOptionV1::MeshAngleDeg(deg)) => {
                    if !deg.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            Some(correlation),
                            FamilyFieldV1::Option,
                            "OBJExport: MeshAngleDeg is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Option(ObjExportOptionV1::MtlFilename(Some(name))) => {
                    if name.len() > MAX_TEXT_BYTES {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Option,
                            "OBJExport: MTL filename exceeds MAX_TEXT_BYTES",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Enter | ParsedInputV1::Cancel | ParsedInputV1::Option(_) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        Some(correlation),
                        FamilyFieldV1::SchemaVersion,
                        "OBJExport: unsupported service reply schema version",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }
}
