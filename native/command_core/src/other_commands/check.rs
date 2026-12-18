//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Offline Check command-state and validity-report session (#976).
//!
//! This module is a Rust-only V1 library contract under `other_commands::check::v1`.
//! It evaluates exact geometry (`narwhal_pure_core::check_report`) without ever
//! mutating the document (`HistoryIntentV1::NoNewRecord`, `consume_ids = []`).
//! Production `catalog.rs` / host registration remains deferred until `Check` is
//! wired into the host registry, menubar, and UI content.
//!
//! # State machine
//!
//! ```text
//! SelectObjects -> (AwaitService if host resolution needed) -> (ReportDisposition if interactive) -> Ready
//! ```
//!
//! - `SelectObjects` accepts `Select`, `SetOption`, `Text` (option toggles/values),
//!   `ConfirmSelection` / `Enter` (cancels if selection is empty), and `Cancel`.
//! - Options persist in session state across prompts and retries and are exposed
//!   via [`Session::options`] and included in the emitted [`PlanV1`].
//! - `Cancel` is accepted at every live prompt (including while waiting for a
//!   service reply or at `ReportDisposition`), leaving the document unchanged.

pub mod v1 {
    use crate::protocol::{strip, Descriptor, OptionKind, OptionSpec, StepKind, Value};
    use narwhal_pure_core::check_report::{
        check_objects, CheckObjectInput, CheckOptions, CheckReport, DEFAULT_TOLERANCE,
    };
    use std::collections::{BTreeMap, BTreeSet, HashSet};
    use std::sync::Arc;

    /// The only schema version this module accepts or emits.
    pub const SCHEMA_VERSION: u32 = 1;
    /// Maximum total records across nested operand/object/master lists.
    pub const MAX_RECORDS: usize = 65_536;
    /// Maximum planned output instances (`Check` creates 0 document objects).
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;
    /// Maximum bytes in one UTF-8 input text field.
    pub const MAX_TEXT_BYTES: usize = 16_384;
    /// Maximum aggregate text payload bytes across one envelope.
    pub const MAX_PAYLOAD_BYTES: usize = 33_554_432;

    /// Prompt displayed while selecting objects to validate.
    pub const SELECT_PROMPT: &str = "Select objects to check:";
    /// Optional post-check disposition prompt when interactive copy/save confirmation is enabled.
    pub const DISPOSITION_PROMPT: &str =
        "Check report ready. Copy, Save, or press Enter when done:";

    /// World point in model units.
    pub type Point3 = [f64; 3];
    /// Stable 16-byte object identity. All-zero is never valid.
    pub type ObjectIdV1 = [u8; 16];

    /// Sub-object component kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Typed sub-object reference.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Object (or sub-object) reference at an exact revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub struct OperandRefV1 {
        pub object_id: ObjectIdV1,
        pub revision: u64,
        pub component: Option<ComponentRefV1>,
    }

    /// Captured construction plane frame.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct CPlaneFrameV1 {
        pub origin: Point3,
        pub x_axis: Point3,
        pub y_axis: Point3,
        pub z_axis: Point3,
    }

    impl CPlaneFrameV1 {
        pub const WORLD_TOP: Self = Self {
            origin: [0.0; 3],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        };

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

    /// Typed error codes for `Check`.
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
        InvalidTolerance,
        MissingObject,
        InvalidSavePath,
    }

    /// Which typed field an error concerns.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        RequestId,
        DocumentRevision,
        Operands,
        Objects,
        RegisteredMasters,
        Options,
        Tolerance,
        SavePath,
        CPlane,
        Selection,
        Text,
        ServiceRequestId,
        ServiceKind,
        ServiceReply,
        Plan,
        ConsumeIds,
        HistoryIntent,
        Family,
    }

    /// Bounded structured error.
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

        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "Check: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Family,
                    "Check: error diagnostic exceeds text limit",
                    false,
                ));
            }
            if let Some(correlation) = self.correlation {
                validate_identity(&correlation)?;
            }
            Ok(())
        }
    }

    /// The operation implemented by this module.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum CheckOperationV1 {
        Check,
    }

    impl CheckOperationV1 {
        pub const fn command_name(self) -> &'static str {
            match self {
                Self::Check => "Check",
            }
        }

        /// Protocol descriptor aligned with `protocol.rs`.
        pub fn descriptor(self) -> Descriptor {
            Descriptor {
                name: self.command_name().to_string(),
                steps: vec![(SELECT_PROMPT.to_string(), StepKind::ObjectsMulti)],
                variable_points: false,
                options: vec![
                    OptionSpec {
                        name: "Copy".to_string(),
                        kind: OptionKind::Toggle,
                        default: Some(Value::Bool(false)),
                    },
                    OptionSpec {
                        name: "Save".to_string(),
                        kind: OptionKind::TextValue,
                        default: None,
                    },
                    OptionSpec {
                        name: "Tolerance".to_string(),
                        kind: OptionKind::NumberValue,
                        default: Some(Value::Number(DEFAULT_TOLERANCE)),
                    },
                ],
                preselect_names: 1,
                cancel_on_empty_set: true,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }
        }
    }

    /// Session-persistent options for `Check`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct CheckOptionsV1 {
        pub check_nurbs: bool,
        pub check_trims: bool,
        pub check_brep_topology: bool,
        pub check_master_coherence: bool,
        pub check_mesh: bool,
        pub tolerance: f64,
        pub copy_to_clipboard: bool,
        pub save_text_path: Option<String>,
    }

    impl Default for CheckOptionsV1 {
        fn default() -> Self {
            Self {
                check_nurbs: true,
                check_trims: true,
                check_brep_topology: true,
                check_master_coherence: true,
                check_mesh: true,
                tolerance: DEFAULT_TOLERANCE,
                copy_to_clipboard: false,
                save_text_path: None,
            }
        }
    }

    impl CheckOptionsV1 {
        pub fn to_pure_options(&self) -> CheckOptions {
            CheckOptions {
                check_nurbs: self.check_nurbs,
                check_trims: self.check_trims,
                check_brep_topology: self.check_brep_topology,
                check_master_coherence: self.check_master_coherence,
                check_mesh: self.check_mesh,
                tolerance: self.tolerance,
            }
        }
    }

    /// Exact model snapshot for one object keyed by its [`OperandRefV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct CheckObjectSnapshotV1 {
        pub operand: OperandRefV1,
        pub input: CheckObjectInput,
    }

    /// Family-specific initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: CheckOperationV1,
        pub options: CheckOptionsV1,
        pub registered_masters: Vec<[u8; 16]>,
        pub object_snapshots: Vec<CheckObjectSnapshotV1>,
        pub require_service_resolution: bool,
        pub confirm_report_disposition: bool,
    }

    /// Complete initial snapshot. Validated before a session is constructed.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Option mutation payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum CheckOptionUpdateV1 {
        CheckNurbs(bool),
        CheckTrims(bool),
        CheckBrepTopology(bool),
        CheckMasterCoherence(bool),
        CheckMesh(bool),
        Tolerance(f64),
        CopyToClipboard(bool),
        SaveTextPath(Option<String>),
    }

    /// Parsed user input variants accepted by [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Select(Vec<OperandRefV1>),
        ConfirmSelection,
        SetOption(CheckOptionUpdateV1),
        Text(String),
    }

    /// Typed service refusal.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct NamedRefusal {
        pub error: ErrorV1,
    }

    /// Which service a correlation names.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveCheckObjects,
    }

    /// Correlation header binding one outstanding service exchange.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Request emitted when the host must resolve exact geometry/masters for selected objects.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        ResolveCheckObjects { operands: Vec<OperandRefV1> },
    }

    impl FamilyServiceRequestV1 {
        pub fn kind(&self) -> FamilyServiceKindV1 {
            match self {
                Self::ResolveCheckObjects { .. } => FamilyServiceKindV1::ResolveCheckObjects,
            }
        }
    }

    /// Versioned service request.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Exact-resolution reply payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        CheckObjectsResolved {
            registered_masters: Vec<[u8; 16]>,
            objects: Vec<CheckObjectSnapshotV1>,
        },
        NamedRefusal(NamedRefusal),
    }

    /// Versioned service reply.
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

    /// Versioned event.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Declared session actions.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        CopyReport,
        SaveReport,
    }

    /// Active prompt state.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPromptV1 {
        SelectObjects {
            text: String,
            staged_count: usize,
            options: CheckOptionsV1,
        },
        ReportDisposition {
            text: String,
            formatted_text: String,
            options: CheckOptionsV1,
        },
    }

    /// Read-only command never changes the document.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {}

    /// Step transition outcome.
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

    /// Reply step.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// `Check` is read-only: it never opens or writes an Undo record.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
    }

    /// Check report plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        Check {
            report: CheckReport,
            formatted_text: String,
            options: CheckOptionsV1,
        },
    }

    /// Immutable read-only report plan.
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
        /// Validate plan invariants, bounds, and read-only Undo guarantees.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    None,
                    FamilyFieldV1::SchemaVersion,
                    "Check: unsupported plan schema version",
                    false,
                ));
            }
            let corr = Some(self.correlation);
            validate_identity(&self.correlation)?;
            if self.history_intent != HistoryIntentV1::NoNewRecord {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "Check: read-only Check plan must carry NoNewRecord",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "Check: read-only Check plan must not consume document objects",
                    false,
                ));
            }
            let op_records = operand_records(&self.expected_operands).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "Check: operand record count overflows",
                    false,
                )
            })?;
            if op_records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "Check: plan exceeds record limit",
                    false,
                ));
            }
            for op in &self.expected_operands {
                validate_operand(op, corr)?;
            }
            let FamilyPlanV1::Check {
                report,
                formatted_text,
                options,
            } = &self.family;
            if report.objects.len() != self.expected_operands.len() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Plan,
                    "Check: report object count does not match expected_operands",
                    false,
                ));
            }
            if formatted_text.len() > MAX_PAYLOAD_BYTES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    "Check: formatted report exceeds payload limit",
                    false,
                ));
            }
            validate_options(options, corr)?;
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
                "Check: correlation identity must be non-nil",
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
                FamilyFieldV1::Operands,
                "Check: operand object_id is nil",
                false,
            ));
        }
        if let Some(comp) = &operand.component {
            if comp.owner_id == [0; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    correlation,
                    FamilyFieldV1::Operands,
                    "Check: component owner_id is nil",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn operand_records(operands: &[OperandRefV1]) -> Option<usize> {
        let mut total = 0usize;
        for op in operands {
            total = total.checked_add(1)?;
            if op.component.is_some() {
                total = total.checked_add(1)?;
            }
        }
        Some(total)
    }

    fn validate_save_path(path: &str, correlation: Option<CorrelationV1>) -> Result<(), ErrorV1> {
        if path.len() > MAX_TEXT_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                correlation,
                FamilyFieldV1::SavePath,
                "Check: save path exceeds text limit",
                false,
            ));
        }
        if path.trim().is_empty() {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidSavePath,
                correlation,
                FamilyFieldV1::SavePath,
                "Check: save path must not be empty",
                true,
            ));
        }
        Ok(())
    }

    fn validate_options(
        options: &CheckOptionsV1,
        correlation: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if !options.tolerance.is_finite() {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                correlation,
                FamilyFieldV1::Tolerance,
                "Check: tolerance must be finite",
                false,
            ));
        }
        if options.tolerance <= 0.0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidTolerance,
                correlation,
                FamilyFieldV1::Tolerance,
                "Check: tolerance must be positive",
                true,
            ));
        }
        if let Some(path) = &options.save_text_path {
            validate_save_path(path, correlation)?;
        }
        Ok(())
    }

    #[derive(Clone, Debug, PartialEq)]
    enum StageV1 {
        SelectObjects,
        Service,
        ReportDisposition {
            report: Arc<CheckReport>,
            formatted_text: Arc<String>,
            evaluated_revision: u64,
        },
        Closed,
    }

    /// Independent offline state machine for `Check`.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        correlation: CorrelationV1,
        revision: u64,
        options: CheckOptionsV1,
        registered_masters: Arc<HashSet<[u8; 16]>>,
        snapshots: Arc<BTreeMap<OperandRefV1, Arc<CheckObjectSnapshotV1>>>,
        staged_operands: Vec<OperandRefV1>,
        staged_record_count: usize,
        require_service_resolution: bool,
        confirm_report_disposition: bool,
        stage: StageV1,
        pending: Option<ServiceRequestV1>,
        next_service_id: u64,
    }

    impl Session {
        /// Validate initial snapshot and begin `Check` session.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let corr = Some(input.correlation);
            if input.schema_version != SCHEMA_VERSION {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    "Check: unsupported input schema version",
                    false,
                ));
            }
            validate_identity(&input.correlation)?;
            if input.correlation.request_id != 1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    "Check: begin request_id must be 1",
                    false,
                ));
            }
            if let Some(frame) = &input.frame {
                if !frame.is_finite() {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::CPlane,
                        "Check: input frame contains non-finite coordinate",
                        false,
                    ));
                }
            }
            let op_records = operand_records(&input.operands).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Operands,
                    "Check: operand record count overflows",
                    false,
                )
            })?;
            let total_records = op_records
                .checked_add(input.family.object_snapshots.len())
                .and_then(|v| v.checked_add(input.family.registered_masters.len()))
                .ok_or_else(|| {
                    ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Family,
                        "Check: input record count overflows",
                        false,
                    )
                })?;
            if total_records > MAX_RECORDS {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Family,
                    "Check: input exceeds record limit",
                    false,
                ));
            }
            for op in &input.operands {
                validate_operand(op, corr)?;
            }
            validate_options(&input.family.options, corr)?;
            let desc = input.family.operation.descriptor();
            if desc.validate().is_err() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Family,
                    "Check: internal descriptor validation failed",
                    false,
                ));
            }

            let mut snapshots = BTreeMap::new();
            for snap in input.family.object_snapshots {
                validate_operand(&snap.operand, corr)?;
                if snap.input.name.len() > MAX_TEXT_BYTES {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Objects,
                        "Check: object name exceeds text limit",
                        false,
                    ));
                }
                let op = snap.operand;
                snapshots.insert(op, Arc::new(snap));
            }

            let registered_masters: Arc<HashSet<[u8; 16]>> =
                Arc::new(input.family.registered_masters.into_iter().collect());

            let mut session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                correlation: input.correlation,
                revision: input.correlation.document_revision,
                options: input.family.options,
                registered_masters,
                snapshots: Arc::new(snapshots),
                staged_operands: Vec::new(),
                staged_record_count: 0,
                require_service_resolution: input.family.require_service_resolution,
                confirm_report_disposition: input.family.confirm_report_disposition,
                stage: StageV1::SelectObjects,
                pending: None,
                next_service_id: 1,
            };

            if !input.operands.is_empty() {
                session.stage_operands(&input.operands, corr)?;
                let outcome = session.execute_or_request_service()?;
                match &outcome {
                    StepOutcomeV1::Ready { .. } => {
                        session.stage = StageV1::Closed;
                    }
                    StepOutcomeV1::AwaitService { .. }
                    | StepOutcomeV1::AwaitInput { .. }
                    | StepOutcomeV1::Refused {
                        terminal: false, ..
                    } => {}
                    StepOutcomeV1::NoChange { .. }
                    | StepOutcomeV1::Cancelled
                    | StepOutcomeV1::Refused { terminal: true, .. } => {
                        session.stage = StageV1::Closed;
                    }
                }
                let step = StepV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: input.correlation,
                    outcome,
                };
                return Ok((session, step));
            }

            let step = StepV1 {
                schema_version: SCHEMA_VERSION,
                correlation: input.correlation,
                outcome: session.select_prompt_outcome(None),
            };
            Ok((session, step))
        }

        /// Current persisted options in session state.
        pub fn options(&self) -> &CheckOptionsV1 {
            &self.options
        }

        /// Currently staged operands.
        pub fn staged_operands(&self) -> &[OperandRefV1] {
            &self.staged_operands
        }

        /// Active prompt, if awaiting user input.
        pub fn prompt(&self) -> Option<FamilyPromptV1> {
            match &self.stage {
                StageV1::SelectObjects => Some(FamilyPromptV1::SelectObjects {
                    text: SELECT_PROMPT.to_string(),
                    staged_count: self.staged_operands.len(),
                    options: self.options.clone(),
                }),
                StageV1::ReportDisposition { formatted_text, .. } => {
                    Some(FamilyPromptV1::ReportDisposition {
                        text: DISPOSITION_PROMPT.to_string(),
                        formatted_text: formatted_text.as_ref().clone(),
                        options: self.options.clone(),
                    })
                }
                StageV1::Service | StageV1::Closed => None,
            }
        }

        pub fn is_closed(&self) -> bool {
            self.stage == StageV1::Closed
        }

        pub fn pending_service(&self) -> Option<&ServiceRequestV1> {
            self.pending.as_ref()
        }

        pub fn correlation(&self) -> CorrelationV1 {
            self.correlation
        }

        /// Progress the session by one event. On `Err`, session state and watermarks are unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if self.stage == StageV1::Closed {
                return Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    None,
                    FamilyFieldV1::Family,
                    "Check: session is already complete",
                ));
            }
            if event.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    "Check: unsupported event schema version",
                ));
            }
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
                | StepOutcomeV1::NoChange { .. }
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
            diagnostic: impl Into<String>,
        ) -> ErrorV1 {
            ErrorV1::new(code, correlation, field, diagnostic, false)
        }

        fn retry(
            &self,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: impl Into<String>,
        ) -> StepOutcomeV1 {
            let err = Some(ErrorV1::new(
                code,
                Some(self.correlation),
                field,
                diagnostic,
                true,
            ));
            match &self.stage {
                StageV1::SelectObjects => self.select_prompt_outcome(err),
                StageV1::ReportDisposition {
                    report: _,
                    formatted_text,
                    ..
                } => StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::ReportDisposition {
                        text: DISPOSITION_PROMPT.to_string(),
                        formatted_text: formatted_text.as_ref().clone(),
                        options: self.options.clone(),
                    },
                    diagnostic: err,
                    actions: vec![ActionV1::CopyReport, ActionV1::SaveReport],
                },
                StageV1::Service | StageV1::Closed => StepOutcomeV1::Cancelled,
            }
        }

        fn select_prompt_outcome(&self, diagnostic: Option<ErrorV1>) -> StepOutcomeV1 {
            StepOutcomeV1::AwaitInput {
                prompt: FamilyPromptV1::SelectObjects {
                    text: SELECT_PROMPT.to_string(),
                    staged_count: self.staged_operands.len(),
                    options: self.options.clone(),
                },
                diagnostic,
                actions: vec![ActionV1::CopyReport, ActionV1::SaveReport],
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
                    "Check: event belongs to another session or document",
                ));
            }
            if correlation.document_revision < self.revision {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*correlation),
                    FamilyFieldV1::DocumentRevision,
                    "Check: document revision is stale",
                ));
            }
            if correlation.request_id == 0 {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Check: request_id is nil",
                ));
            }
            if correlation.request_id == self.correlation.request_id {
                return Err(self.error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(*correlation),
                    FamilyFieldV1::RequestId,
                    "Check: request was already accepted",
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
                    "Check: requests must be consecutive",
                ));
            }
            Ok(())
        }

        fn stage_operands(
            &mut self,
            operands: &[OperandRefV1],
            corr: Option<CorrelationV1>,
        ) -> Result<(), ErrorV1> {
            let mut seen: BTreeSet<OperandRefV1> = self.staged_operands.iter().copied().collect();
            let mut new_operands = Vec::new();
            let mut new_records = self.staged_record_count;
            for op in operands {
                validate_operand(op, corr)?;
                if seen.insert(*op) {
                    let op_cost = 1usize
                        .checked_add(usize::from(op.component.is_some()))
                        .ok_or_else(|| {
                            self.error(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::Selection,
                                "Check: selection record count overflows",
                            )
                        })?;
                    new_records = new_records.checked_add(op_cost).ok_or_else(|| {
                        self.error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Selection,
                            "Check: selection record count overflows",
                        )
                    })?;
                    if new_records > MAX_RECORDS {
                        return Err(self.error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Selection,
                            "Check: selection exceeds record limit",
                        ));
                    }
                    new_operands.push(*op);
                }
            }
            self.staged_operands.extend(new_operands);
            self.staged_record_count = new_records;
            Ok(())
        }

        fn apply_option(&mut self, update: CheckOptionUpdateV1) -> Result<StepOutcomeV1, ErrorV1> {
            let affects_check = !matches!(
                update,
                CheckOptionUpdateV1::CopyToClipboard(_) | CheckOptionUpdateV1::SaveTextPath(_)
            );
            match update {
                CheckOptionUpdateV1::CheckNurbs(v) => self.options.check_nurbs = v,
                CheckOptionUpdateV1::CheckTrims(v) => self.options.check_trims = v,
                CheckOptionUpdateV1::CheckBrepTopology(v) => self.options.check_brep_topology = v,
                CheckOptionUpdateV1::CheckMasterCoherence(v) => {
                    self.options.check_master_coherence = v
                }
                CheckOptionUpdateV1::CheckMesh(v) => self.options.check_mesh = v,
                CheckOptionUpdateV1::Tolerance(tol) => {
                    if !tol.is_finite() {
                        return Err(self.error(
                            ErrorCodeV1::NonFinite,
                            Some(self.correlation),
                            FamilyFieldV1::Tolerance,
                            "Check: tolerance must be finite",
                        ));
                    }
                    if tol <= 0.0 {
                        return Ok(self.retry(
                            ErrorCodeV1::InvalidTolerance,
                            FamilyFieldV1::Tolerance,
                            "Check: tolerance must be positive",
                        ));
                    }
                    self.options.tolerance = tol;
                }
                CheckOptionUpdateV1::CopyToClipboard(v) => self.options.copy_to_clipboard = v,
                CheckOptionUpdateV1::SaveTextPath(path) => {
                    if let Some(ref p) = path {
                        if let Err(err) = validate_save_path(p, Some(self.correlation)) {
                            if err.retryable {
                                return Ok(self.retry(err.code, err.field, err.diagnostic));
                            }
                            return Err(err);
                        }
                    }
                    self.options.save_text_path = path;
                }
            }
            if affects_check {
                if let StageV1::ReportDisposition {
                    evaluated_revision, ..
                } = &self.stage
                {
                    if self.revision != *evaluated_revision {
                        return self.request_service();
                    }
                    return self.finalize_report();
                }
            }
            Ok(self.current_prompt_outcome(None))
        }

        fn current_prompt_outcome(&self, diagnostic: Option<ErrorV1>) -> StepOutcomeV1 {
            match &self.stage {
                StageV1::SelectObjects => self.select_prompt_outcome(diagnostic),
                StageV1::ReportDisposition { formatted_text, .. } => StepOutcomeV1::AwaitInput {
                    prompt: FamilyPromptV1::ReportDisposition {
                        text: DISPOSITION_PROMPT.to_string(),
                        formatted_text: formatted_text.as_ref().clone(),
                        options: self.options.clone(),
                    },
                    diagnostic,
                    actions: vec![ActionV1::CopyReport, ActionV1::SaveReport],
                },
                StageV1::Service | StageV1::Closed => StepOutcomeV1::Cancelled,
            }
        }

        fn apply_text_command(&mut self, raw: &str) -> Result<StepOutcomeV1, ErrorV1> {
            if raw.len() > MAX_TEXT_BYTES {
                return Err(self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Text,
                    "Check: text input exceeds byte limit",
                ));
            }
            let word = strip(raw);
            if word.eq_ignore_ascii_case("Copy") {
                return self.apply_option(CheckOptionUpdateV1::CopyToClipboard(
                    !self.options.copy_to_clipboard,
                ));
            }
            if word.eq_ignore_ascii_case("ClearSave") {
                return self.apply_option(CheckOptionUpdateV1::SaveTextPath(None));
            }
            if let Some((key, val)) = word.split_once('=') {
                let k = strip(key);
                let v = strip(val);
                if k.eq_ignore_ascii_case("Copy") {
                    if v.eq_ignore_ascii_case("Yes") || v.eq_ignore_ascii_case("True") {
                        return self.apply_option(CheckOptionUpdateV1::CopyToClipboard(true));
                    }
                    if v.eq_ignore_ascii_case("No") || v.eq_ignore_ascii_case("False") {
                        return self.apply_option(CheckOptionUpdateV1::CopyToClipboard(false));
                    }
                }
                if k.eq_ignore_ascii_case("Save") {
                    return self.apply_option(CheckOptionUpdateV1::SaveTextPath(if v.is_empty() {
                        None
                    } else {
                        Some(v.to_string())
                    }));
                }
                if k.eq_ignore_ascii_case("Tolerance") {
                    if let Ok(tol) = v.parse::<f64>() {
                        return self.apply_option(CheckOptionUpdateV1::Tolerance(tol));
                    }
                    return Ok(self.retry(
                        ErrorCodeV1::InvalidTolerance,
                        FamilyFieldV1::Tolerance,
                        "Check: invalid numeric tolerance",
                    ));
                }
            }
            Ok(self.retry(
                ErrorCodeV1::UnsupportedRoute,
                FamilyFieldV1::Text,
                "Check: unrecognized option or text input",
            ))
        }

        fn execute_or_request_service(&mut self) -> Result<StepOutcomeV1, ErrorV1> {
            let all_present = self
                .staged_operands
                .iter()
                .all(|op| self.snapshots.contains_key(op));

            if !self.require_service_resolution && all_present {
                return self.finalize_report();
            }

            self.request_service()
        }

        fn request_service(&mut self) -> Result<StepOutcomeV1, ErrorV1> {
            let service_request_id = self.next_service_id;
            self.next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::ServiceRequestId,
                    "Check: service request counter exhausted",
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.revision,
                    kind: FamilyServiceKindV1::ResolveCheckObjects,
                },
                request: FamilyServiceRequestV1::ResolveCheckObjects {
                    operands: self.staged_operands.clone(),
                },
            };
            self.stage = StageV1::Service;
            self.pending = Some(request.clone());
            Ok(StepOutcomeV1::AwaitService { request })
        }

        fn finalize_report(&mut self) -> Result<StepOutcomeV1, ErrorV1> {
            let mut inputs = Vec::with_capacity(self.staged_operands.len());
            for op in &self.staged_operands {
                let Some(snap) = self.snapshots.get(op) else {
                    return Ok(StepOutcomeV1::Refused {
                        error: ErrorV1::new(
                            ErrorCodeV1::MissingObject,
                            Some(self.correlation),
                            FamilyFieldV1::Objects,
                            "Check: selected object is missing from exact model snapshot",
                            false,
                        ),
                        terminal: true,
                    });
                };
                inputs.push(snap.input.clone());
            }

            let pure_opts = self.options.to_pure_options();
            let report = check_objects(&inputs, &self.registered_masters, &pure_opts);
            let formatted_text = report.format_text();
            if formatted_text.len() > MAX_PAYLOAD_BYTES {
                return Err(self.error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.correlation),
                    FamilyFieldV1::Plan,
                    "Check: formatted report exceeds payload limit",
                ));
            }

            if self.confirm_report_disposition {
                self.stage = StageV1::ReportDisposition {
                    report: Arc::new(report),
                    formatted_text: Arc::new(formatted_text),
                    evaluated_revision: self.revision,
                };
                return Ok(self.current_prompt_outcome(None));
            }

            Ok(self.build_ready_outcome(report, formatted_text))
        }

        fn build_ready_outcome(
            &self,
            report: CheckReport,
            formatted_text: String,
        ) -> StepOutcomeV1 {
            StepOutcomeV1::Ready {
                plan: PlanV1 {
                    schema_version: SCHEMA_VERSION,
                    correlation: self.correlation,
                    expected_operands: self.staged_operands.clone(),
                    consume_ids: Vec::new(),
                    history_intent: HistoryIntentV1::NoNewRecord,
                    family: FamilyPlanV1::Check {
                        report,
                        formatted_text,
                        options: self.options.clone(),
                    },
                },
            }
        }

        fn feed_parsed(&mut self, input: ParsedInputV1) -> Result<StepOutcomeV1, ErrorV1> {
            match &self.stage {
                StageV1::Service => match input {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    _ => Err(self.error(
                        ErrorCodeV1::ReplyMismatch,
                        Some(self.correlation),
                        FamilyFieldV1::ServiceReply,
                        "Check: service reply is required before continuing",
                    )),
                },
                StageV1::SelectObjects => match input {
                    ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                    ParsedInputV1::SetOption(opt) => self.apply_option(opt),
                    ParsedInputV1::Text(text) => self.apply_text_command(&text),
                    ParsedInputV1::Select(operands) => {
                        let rec = operand_records(&operands).ok_or_else(|| {
                            self.error(
                                ErrorCodeV1::LimitExceeded,
                                Some(self.correlation),
                                FamilyFieldV1::Selection,
                                "Check: selection record count overflows",
                            )
                        })?;
                        if rec > MAX_RECORDS {
                            return Err(self.error(
                                ErrorCodeV1::LimitExceeded,
                                Some(self.correlation),
                                FamilyFieldV1::Selection,
                                "Check: selection exceeds record limit",
                            ));
                        }
                        self.stage_operands(&operands, Some(self.correlation))?;
                        Ok(self.select_prompt_outcome(None))
                    }
                    ParsedInputV1::Enter | ParsedInputV1::ConfirmSelection => {
                        if self.staged_operands.is_empty() {
                            return Ok(StepOutcomeV1::Cancelled);
                        }
                        self.execute_or_request_service()
                    }
                },
                StageV1::ReportDisposition {
                    report,
                    formatted_text,
                    evaluated_revision,
                } => {
                    let report = Arc::clone(report);
                    let formatted_text = Arc::clone(formatted_text);
                    let evaluated_revision = *evaluated_revision;
                    match input {
                        ParsedInputV1::Cancel => Ok(StepOutcomeV1::Cancelled),
                        ParsedInputV1::SetOption(opt) => self.apply_option(opt),
                        ParsedInputV1::Text(text) => self.apply_text_command(&text),
                        ParsedInputV1::Select(_) => Ok(self.retry(
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Selection,
                            "Check: selection is already complete",
                        )),
                        ParsedInputV1::Enter | ParsedInputV1::ConfirmSelection => {
                            if self.revision != evaluated_revision {
                                return self.request_service();
                            }
                            Ok(self
                                .build_ready_outcome((*report).clone(), (*formatted_text).clone()))
                        }
                    }
                }
                StageV1::Closed => Err(self.error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.correlation),
                    FamilyFieldV1::Family,
                    "Check: session is already complete",
                )),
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
                    "Check: no service request is pending",
                ));
            };
            if reply.schema_version != SCHEMA_VERSION {
                return Err(self.error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(*event),
                    FamilyFieldV1::SchemaVersion,
                    "Check: unsupported service reply schema version",
                ));
            }
            if reply.correlation.session_id != request.correlation.session_id
                || reply.correlation.document_id != request.correlation.document_id
            {
                return Err(self.error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(*event),
                    FamilyFieldV1::Correlation,
                    "Check: service reply belongs to another session or document",
                ));
            }
            if reply.correlation.base_revision != request.correlation.base_revision
                || event.document_revision != request.correlation.base_revision
            {
                return Err(self.error(
                    ErrorCodeV1::StaleRevision,
                    Some(*event),
                    FamilyFieldV1::DocumentRevision,
                    "Check: service reply is stale",
                ));
            }
            if reply.correlation.service_request_id != request.correlation.service_request_id {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceRequestId,
                    "Check: service reply does not match pending request",
                ));
            }
            if reply.correlation.kind != request.correlation.kind {
                return Err(self.error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(*event),
                    FamilyFieldV1::ServiceKind,
                    "Check: service reply has wrong kind",
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal(refusal) => {
                    refusal.error.validate()?;
                    self.pending = None;
                    Ok(StepOutcomeV1::Refused {
                        error: refusal.error,
                        terminal: true,
                    })
                }
                FamilyServiceResultV1::CheckObjectsResolved {
                    registered_masters,
                    objects,
                } => {
                    if objects.len().saturating_add(registered_masters.len()) > MAX_RECORDS {
                        return Err(self.error(
                            ErrorCodeV1::LimitExceeded,
                            Some(*event),
                            FamilyFieldV1::ServiceReply,
                            "Check: service reply exceeds record limit",
                        ));
                    }
                    let mut reply_map: BTreeMap<OperandRefV1, Arc<CheckObjectSnapshotV1>> =
                        BTreeMap::new();
                    for snap in objects {
                        validate_operand(&snap.operand, Some(*event))?;
                        if snap.input.name.len() > MAX_TEXT_BYTES {
                            return Err(self.error(
                                ErrorCodeV1::LimitExceeded,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "Check: resolved object name exceeds text limit",
                            ));
                        }
                        let op = snap.operand;
                        reply_map.insert(op, Arc::new(snap));
                    }
                    // Verify the reply covers every staged operand at its exact OperandRefV1
                    // before mutating session state or falling back to any cached entry.
                    for op in &self.staged_operands {
                        if !reply_map.contains_key(op) {
                            return Err(self.error(
                                ErrorCodeV1::MissingObject,
                                Some(*event),
                                FamilyFieldV1::ServiceReply,
                                "Check: service reply is missing a requested operand at exact revision",
                            ));
                        }
                    }

                    self.pending = None;
                    self.registered_masters = Arc::new(registered_masters.into_iter().collect());
                    let snapshots_mut = Arc::make_mut(&mut self.snapshots);
                    for (op, snap) in reply_map {
                        snapshots_mut.insert(op, snap);
                    }
                    self.finalize_report()
                }
            }
        }
    }
}
