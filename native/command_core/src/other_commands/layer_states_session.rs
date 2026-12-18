//! Offline V1 command action session for non-Import `LayerStateManager` (#727).
//!
//! Public source authority: `narwhal3d/commands.py` (`LayerStateManagerCmd`),
//! `narwhal3d/layer_states.py` (`LAYER_FIELDS`, `LayerStateManager`),
//! `native/pure_core/src/units_layer_states.rs` (`canonical_layer_state_key`),
//! and `native/command_core/src/protocol.rs` (`Descriptor`, `Protocol`).
//!
//! Compatibility choices not documented by the reference CAD application are
//! explicitly marked `OURS:`. `Rename` is explicitly `OURS:` rather than a
//! fabricated reference command.
//!
//! # Honest Activation Boundary
//!
//! This module is a pure-Rust, offline command-state and planning foundation
//! local to `command_core` under [`v1`] (`other_commands::layer_states_session::v1`).
//! It does not allocate a production `CommandId`, set `Executor::Native`,
//! register a C ABI export, own a document layer table, or execute `Import`.
//! `Import` remains an explicit external route (`ErrorCodeV1::ImportRouteExcluded`).
//! Production activation and Python retirement remain deferred.

/// Version 1 offline Rust contract for non-Import `LayerStateManager` actions.
pub mod v1 {
    use crate::protocol::{strip, Descriptor, OptionKind, OptionSpec, Protocol, StepKind};
    use narwhal_pure_core::units_layer_states::canonical_layer_state_key;
    use std::collections::BTreeSet;
    use std::sync::Arc;

    /// Required V1 schema version for all inputs, events, service messages, steps,
    /// plans, and errors.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum total records
    /// across nested operand, component, state-name, layer-record, and action lists.
    pub const MAX_TOTAL_RECORDS: usize = 65_536;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum planned output
    /// layer-record instances emitted by a single [`PlanV1`].
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum UTF-8 byte
    /// length for any single text field.
    pub const MAX_TEXT_FIELD_BYTES: usize = 16_384;

    /// OURS V1 resource limit (not a reference-CAD limit): maximum aggregate
    /// text/blob/token payload bytes across one envelope.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES: usize = 33_554_432;

    /// MEASURED initial prompt from `LayerStateManagerCmd.begin`
    /// (`narwhal3d/commands.py`).
    pub const CHOOSE_ACTION_PROMPT: &str =
        "LayerStateManager: choose List, Save, Restore, Delete, Rename, or Import (panel UI pending)";

    /// MEASURED step-0 prompt from `LayerStateManagerCmd.on_mode`
    /// (`narwhal3d/commands.py`).
    pub const STATE_NAME_PROMPT: &str = "Layer state name:";

    /// MEASURED step-1 prompt for `Rename` from `LayerStateManagerCmd.on_mode`
    /// (`narwhal3d/commands.py`).
    pub const NEW_STATE_NAME_PROMPT: &str = "New layer state name:";

    /// OURS blank state name refusal text (`narwhal3d/layer_states.py`).
    pub const MSG_BLANK_STATE_NAME: &str = "a layer state needs a non-blank name";

    /// OURS explicit exclusion message for `Import` in the non-Import session.
    pub const MSG_IMPORT_EXCLUDED: &str =
        "LayerStateManager: Import is routed through the external .3dm import flow";

    const NIL_ID: [u8; 16] = [0u8; 16];

    /// Three-dimensional point or axis vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

    /// Non-nil stable 16-byte object identifier.
    pub type ObjectIdV1 = [u8; 16];

    /// Non-nil stable 16-byte group identifier.
    pub type GroupIdV1 = [u8; 16];

    /// Non-nil stable 16-byte layer identifier.
    pub type LayerIdV1 = [u8; 16];

    /// Session-local correlation header carried by inputs, events, steps, and plans.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct CorrelationV1 {
        pub session_id: u64,
        pub request_id: u64,
        pub document_id: [u8; 16],
        pub document_revision: u64,
    }

    /// Sub-object component kind.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ComponentKindV1 {
        Face,
        Edge,
        Vertex,
    }

    /// Stable component reference preserving owner identity and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ComponentRefV1 {
        pub owner_id: ObjectIdV1,
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Stable operand reference preserving object identity and revision.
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

    /// Operation admitted by this family module.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum LayerStateOperationV1 {
        LayerStateManager,
    }

    /// Non-Import actions admitted by this session (`Import` is explicitly excluded).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum LayerStateActionV1 {
        List,
        Save,
        Restore,
        Delete,
        Rename,
    }

    impl LayerStateActionV1 {
        /// Canonical command-line option label matching `LayerStateManagerCmd`.
        pub const fn label(self) -> &'static str {
            match self {
                Self::List => "List",
                Self::Save => "Save",
                Self::Restore => "Restore",
                Self::Delete => "Delete",
                Self::Rename => "Rename",
            }
        }

        fn from_option_name(name: &str) -> Option<Self> {
            match name {
                "List" => Some(Self::List),
                "Save" => Some(Self::Save),
                "Restore" => Some(Self::Restore),
                "Delete" => Some(Self::Delete),
                "Rename" => Some(Self::Rename),
                _ => None,
            }
        }
    }

    /// Immutable layer record snapshot matching the seven measured `LAYER_FIELDS`.
    ///
    /// `color` and `plot_color` map losslessly to the existing four-channel
    /// `Color` and `PlotColor` tuples at the service boundary.
    #[derive(Clone, Debug, PartialEq)]
    pub struct LayerRecordV1 {
        pub id: LayerIdV1,
        pub name: String,
        pub color: [u8; 4],
        pub visible: bool,
        pub locked: bool,
        pub plot_color: [u8; 4],
        pub plot_weight: f64,
    }

    /// Family-specific initial snapshot for `LayerStateManager` non-Import actions.
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: LayerStateOperationV1,
        pub action: Option<LayerStateActionV1>,
        pub state_names: Vec<String>,
        pub current_layer_records: Vec<LayerRecordV1>,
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

    /// Family-typed option and argument events.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyOptionActionV1 {
        Action(LayerStateActionV1),
        StateName(String),
        NewStateName(String),
    }

    /// Parsed user input variants accepted by [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        Family(FamilyOptionActionV1),
    }

    /// Service kind discriminator for [`ServiceCorrelationV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        List,
        ValidateSave,
        ResolveRestore,
        ValidateDelete,
        ValidateRename,
    }

    impl FamilyServiceKindV1 {
        fn expected_action(self) -> LayerStateActionV1 {
            match self {
                Self::List => LayerStateActionV1::List,
                Self::ValidateSave => LayerStateActionV1::Save,
                Self::ResolveRestore => LayerStateActionV1::Restore,
                Self::ValidateDelete => LayerStateActionV1::Delete,
                Self::ValidateRename => LayerStateActionV1::Rename,
            }
        }
    }

    /// Correlation header binding one pending service request to its single reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Typed service request payload sent to the existing layer-state owner.
    #[derive(Clone, Debug, PartialEq)]
    pub enum LayerStateRequestV1 {
        List,
        ValidateSave {
            name: String,
            records: Vec<LayerRecordV1>,
        },
        ResolveRestore {
            name: String,
        },
        ValidateDelete {
            name: String,
        },
        ValidateRename {
            old: String,
            new: String,
        },
    }

    /// Family service request alias matching the V1 contract.
    pub type FamilyServiceRequestV1 = LayerStateRequestV1;

    /// Versioned service request emitted via [`StepOutcomeV1::AwaitService`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Typed service reply payload returned by the existing layer-state owner.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        LayerStateValidated {
            action: LayerStateActionV1,
            records: Vec<LayerRecordV1>,
        },
        NamedRefusal {
            error: ErrorV1,
        },
    }

    /// Versioned service reply fed back into [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct ServiceReplyV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub result: FamilyServiceResultV1,
    }

    /// Event payload distinguishing parsed user input from a typed service reply.
    #[derive(Clone, Debug, PartialEq)]
    pub enum EventValueV1 {
        Parsed(ParsedInputV1),
        ServiceReply(ServiceReplyV1),
    }

    /// Versioned event fed to [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Source-compatible session actions declared at `AwaitInput` steps.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        List,
        Save,
        Restore,
        Delete,
        Rename,
    }

    const ALL_SESSION_ACTIONS: [ActionV1; 5] = [
        ActionV1::List,
        ActionV1::Save,
        ActionV1::Restore,
        ActionV1::Delete,
        ActionV1::Rename,
    ];

    /// Prompt stage within `LayerStateManager`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum LayerStateStepKindV1 {
        ChooseAction,
        EnterStateName,
        EnterNewStateName,
    }

    /// Prompt state emitted while awaiting user input.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyPromptV1 {
        pub step: LayerStateStepKindV1,
        pub active_action: Option<LayerStateActionV1>,
        pub staged_arguments: Vec<String>,
        pub text: String,
    }

    /// Reason a session ends with no state change and no emitted plan.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        NoLayerStateChange { message: String },
    }

    /// Document history-record intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Planned non-Import `LayerStateManager` action and validated payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum LayerStatePlanActionV1 {
        List,
        Save {
            name: String,
            records: Vec<LayerRecordV1>,
        },
        Restore {
            name: String,
            records: Vec<LayerRecordV1>,
        },
        Delete {
            name: String,
        },
        Rename {
            old: String,
            new: String,
        },
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        LayerState { action: LayerStatePlanActionV1 },
    }

    /// Immutable, versioned owner-intent plan emitted on [`StepOutcomeV1::Ready`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<[u8; 16]>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    /// Typed error codes for structural, correlation, service, and family rejections.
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
        MissingState,
        StateNameCollision,
        ImportRouteExcluded,
    }

    /// Field discriminator identifying which envelope or state field caused an error.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Session,
        Correlation,
        Operands,
        Frame,
        Operation,
        Action,
        StateNames,
        CurrentLayerRecords,
        StateName,
        NewStateName,
        EventValue,
        ServiceReply,
        Plan,
    }

    /// Versioned structured error returned on rejection or refusal outcomes.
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
                schema_version: SCHEMA_VERSION_V1,
                code,
                correlation,
                field,
                diagnostic: diagnostic.into(),
                retryable,
            }
        }
    }

    /// Outcome of one [`Session::begin`] or [`Session::feed`] transition.
    #[derive(Clone, Debug, PartialEq)]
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
    #[derive(Clone, Debug, PartialEq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    /// Builds the `protocol::Descriptor` for `LayerStateManager` options and optional
    /// active-action steps so option matching and validation reuse `protocol.rs`.
    pub fn descriptor_for_action(action: Option<LayerStateActionV1>) -> Descriptor {
        let steps = match action {
            None | Some(LayerStateActionV1::List) => Vec::new(),
            Some(
                LayerStateActionV1::Save | LayerStateActionV1::Restore | LayerStateActionV1::Delete,
            ) => vec![(STATE_NAME_PROMPT.to_owned(), StepKind::Text)],
            Some(LayerStateActionV1::Rename) => vec![
                (STATE_NAME_PROMPT.to_owned(), StepKind::Text),
                (NEW_STATE_NAME_PROMPT.to_owned(), StepKind::Text),
            ],
        };
        Descriptor {
            name: "LayerStateManager".to_owned(),
            steps,
            variable_points: false,
            options: vec![
                mode_option("List"),
                mode_option("Save"),
                mode_option("Restore"),
                mode_option("Delete"),
                mode_option("Rename"),
                mode_option("Import"),
            ],
            preselect_names: 0,
            cancel_on_empty_set: false,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
        }
    }

    fn mode_option(name: &str) -> OptionSpec {
        OptionSpec {
            name: name.to_owned(),
            kind: OptionKind::Mode,
            default: None,
        }
    }

    #[derive(Clone, Debug, PartialEq)]
    enum Phase {
        ChooseAction,
        CollectArgs {
            action: LayerStateActionV1,
            args: Vec<String>,
        },
        AwaitService {
            pending: ServiceRequestV1,
        },
        Closed,
    }

    /// Offline V1 state machine for non-Import `LayerStateManager` command actions.
    ///
    /// Each `Session` owns its own staged arguments, request watermark, and
    /// service-request counter; independent sessions share no mutable state.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        operands: Vec<OperandRefV1>,
        state_names: Vec<String>,
        state_keys: BTreeSet<String>,
        current_layer_records: Vec<LayerRecordV1>,
        phase: Phase,
    }

    impl PlanV1 {
        /// Validates all V1 structural, version, identity, bounds, and action invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported plan schema_version {} (expected {})",
                        self.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_identity(&self.correlation)?;
            if self.correlation.request_id == 0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    "plan request_id must be at least 1",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Plan,
                    "LayerStateManager plans must have empty consume_ids",
                    false,
                ));
            }

            let mut records = 0usize;
            let mut payload_bytes = 0usize;
            validate_operands(&self.expected_operands, &mut records, corr)?;

            let FamilyPlanV1::LayerState { action } = &self.family;
            match action {
                LayerStatePlanActionV1::List => {
                    if self.history_intent != HistoryIntentV1::NoNewRecord {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "LayerStateManager List must use HistoryIntentV1::NoNewRecord",
                            false,
                        ));
                    }
                    validate_output_instance_count(0, corr)?;
                }
                LayerStatePlanActionV1::Save {
                    name,
                    records: layer_records,
                }
                | LayerStatePlanActionV1::Restore {
                    name,
                    records: layer_records,
                } => {
                    if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "mutating LayerStateManager plan must use ExistingSingleRecordOnApply",
                            false,
                        ));
                    }
                    validate_text_field(name, &mut payload_bytes, corr, FamilyFieldV1::StateName)?;
                    if canonical_layer_state_key(name).is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::StateName,
                            MSG_BLANK_STATE_NAME,
                            false,
                        ));
                    }
                    validate_layer_records(
                        layer_records,
                        &mut records,
                        &mut payload_bytes,
                        corr,
                        FamilyFieldV1::Plan,
                    )?;
                    validate_output_instance_count(layer_records.len(), corr)?;
                }
                LayerStatePlanActionV1::Delete { name } => {
                    if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "mutating LayerStateManager plan must use ExistingSingleRecordOnApply",
                            false,
                        ));
                    }
                    validate_text_field(name, &mut payload_bytes, corr, FamilyFieldV1::StateName)?;
                    if canonical_layer_state_key(name).is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::StateName,
                            MSG_BLANK_STATE_NAME,
                            false,
                        ));
                    }
                    validate_output_instance_count(0, corr)?;
                }
                LayerStatePlanActionV1::Rename { old, new } => {
                    if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::Plan,
                            "mutating LayerStateManager plan must use ExistingSingleRecordOnApply",
                            false,
                        ));
                    }
                    validate_text_field(old, &mut payload_bytes, corr, FamilyFieldV1::StateName)?;
                    validate_text_field(
                        new,
                        &mut payload_bytes,
                        corr,
                        FamilyFieldV1::NewStateName,
                    )?;
                    if canonical_layer_state_key(old).is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::StateName,
                            MSG_BLANK_STATE_NAME,
                            false,
                        ));
                    }
                    if canonical_layer_state_key(new).is_empty() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::NewStateName,
                            MSG_BLANK_STATE_NAME,
                            false,
                        ));
                    }
                    validate_output_instance_count(0, corr)?;
                }
            }

            Ok(())
        }
    }

    impl Session {
        /// Validates the complete V1 initial snapshot and begins a session.
        ///
        /// If `family.action` is `None`, prompts the user to choose an action.
        /// If `family.action` is `Some(List)`, immediately emits the read-only
        /// `LayerStateRequestV1::List` service request. If `Some(Save | Restore | Delete | Rename)`,
        /// enters step 0 of that action.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let corr = Some(input.correlation);
            if input.schema_version != SCHEMA_VERSION_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported input schema_version {} (expected {})",
                        input.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }

            // Validate envelope bounds and finiteness before identity/sequence and family logic.
            let mut records = 0usize;
            let mut payload_bytes = 0usize;
            if let Some(frame) = &input.frame {
                validate_frame(frame, corr)?;
            }
            validate_operands(&input.operands, &mut records, corr)?;
            validate_name_list(
                &input.family.state_names,
                &mut records,
                &mut payload_bytes,
                corr,
                FamilyFieldV1::StateNames,
            )?;
            validate_layer_records(
                &input.family.current_layer_records,
                &mut records,
                &mut payload_bytes,
                corr,
                FamilyFieldV1::CurrentLayerRecords,
            )?;

            validate_identity(&input.correlation)?;
            if input.correlation.request_id != 1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "begin requires request_id 1 (got {})",
                        input.correlation.request_id
                    ),
                    false,
                ));
            }

            let LayerStateOperationV1::LayerStateManager = input.family.operation;

            let mut state_keys = BTreeSet::new();
            for name in &input.family.state_names {
                let key = canonical_layer_state_key(name);
                if key.is_empty() {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::StateNames,
                        MSG_BLANK_STATE_NAME,
                        false,
                    ));
                }
                if !state_keys.insert(key) {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::StateNameCollision,
                        corr,
                        FamilyFieldV1::StateNames,
                        format!("duplicate layer state name {name:?}"),
                        false,
                    ));
                }
            }

            let mut session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                operands: input.operands,
                state_names: input.family.state_names,
                state_keys,
                current_layer_records: input.family.current_layer_records,
                phase: Phase::ChooseAction,
            };

            let step = match input.family.action {
                None => StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: input.correlation,
                    outcome: StepOutcomeV1::AwaitInput {
                        prompt: FamilyPromptV1 {
                            step: LayerStateStepKindV1::ChooseAction,
                            active_action: None,
                            staged_arguments: Vec::new(),
                            text: CHOOSE_ACTION_PROMPT.to_owned(),
                        },
                        diagnostic: None,
                        actions: ALL_SESSION_ACTIONS.to_vec(),
                    },
                },
                Some(action) => session.enter_action(input.correlation, action)?,
            };

            Ok((session, step))
        }

        /// Advances a live session with one versioned event.
        ///
        /// A closed session is checked first. On any rejection (`Err`), neither
        /// session state nor the accepted-request watermark is modified.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);

            // 1. Closed session is checked first.
            if matches!(self.phase, Phase::Closed) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    corr,
                    FamilyFieldV1::Session,
                    "session is already complete",
                    false,
                ));
            }

            // 2. Validate event version, bounds, and finiteness before identity/sequence.
            if event.schema_version != SCHEMA_VERSION_V1 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported event schema_version {} (expected {})",
                        event.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_event_value_envelope(&event.value, corr)?;

            // 3. Validate identity, document revision, and strictly consecutive request_id.
            validate_identity(&event.correlation)?;
            if event.correlation.session_id != self.session_id
                || event.correlation.document_id != self.document_id
            {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "event session_id or document_id does not match session",
                    false,
                ));
            }
            if event.correlation.document_revision != self.document_revision {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "event document_revision {} does not match session revision {}",
                        event.correlation.document_revision, self.document_revision
                    ),
                    false,
                ));
            }
            if event.correlation.request_id == 0 {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    "request_id must be at least 1",
                    false,
                ));
            }
            if event.correlation.request_id <= self.last_request_id {
                return Err(ErrorV1::new(
                    ErrorCodeV1::DuplicateRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "duplicate request_id {} (last accepted {})",
                        event.correlation.request_id, self.last_request_id
                    ),
                    false,
                ));
            }
            let expected_next = self.last_request_id.checked_add(1).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Correlation,
                    "request_id counter overflow",
                    false,
                )
            })?;
            if event.correlation.request_id != expected_next {
                return Err(ErrorV1::new(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "out-of-order request_id {} (expected {})",
                        event.correlation.request_id, expected_next
                    ),
                    false,
                ));
            }

            // 4. Dispatch by phase. Mutate self only after checks pass.
            match self.phase.clone() {
                Phase::Closed => Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    corr,
                    FamilyFieldV1::Session,
                    "session is already complete",
                    false,
                )),
                Phase::ChooseAction => self.feed_choose_action(event),
                Phase::CollectArgs { action, args } => self.feed_collect_args(event, action, args),
                Phase::AwaitService { pending } => self.feed_service_reply(event, pending),
            }
        }

        fn feed_choose_action(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let parsed = match event.value {
                EventValueV1::ServiceReply(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnexpectedService,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "unexpected service reply while awaiting LayerStateManager action",
                        false,
                    ));
                }
                EventValueV1::Parsed(parsed) => parsed,
            };

            match parsed {
                ParsedInputV1::Cancel => self.finish_cancelled(event.correlation),
                ParsedInputV1::Enter => {
                    // MEASURED: LayerStateManagerCmd.execute defaults action to List on empty Enter.
                    let step = self.enter_action(event.correlation, LayerStateActionV1::List)?;
                    self.last_request_id = event.correlation.request_id;
                    Ok(step)
                }
                ParsedInputV1::Family(FamilyOptionActionV1::Action(action)) => {
                    let step = self.enter_action(event.correlation, action)?;
                    self.last_request_id = event.correlation.request_id;
                    Ok(step)
                }
                ParsedInputV1::Text(raw) => {
                    let text = strip(&raw);
                    if text.is_empty() {
                        let step =
                            self.enter_action(event.correlation, LayerStateActionV1::List)?;
                        self.last_request_id = event.correlation.request_id;
                        return Ok(step);
                    }
                    let proto = Protocol::new(Arc::new(descriptor_for_action(None)));
                    match proto.match_mode_option(text) {
                        Some(Ok("Import")) => self.finish_import_excluded(event.correlation),
                        Some(Ok(option_name)) => {
                            let Some(action) = LayerStateActionV1::from_option_name(option_name)
                            else {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::UnsupportedRoute,
                                    corr,
                                    FamilyFieldV1::Action,
                                    format!("unsupported action {option_name}"),
                                    false,
                                ));
                            };
                            let step = self.enter_action(event.correlation, action)?;
                            self.last_request_id = event.correlation.request_id;
                            Ok(step)
                        }
                        Some(Err(msg)) => self.retry_at_current_prompt(
                            event.correlation,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Action,
                            msg,
                        ),
                        None => {
                            // MEASURED: zero-step unknown option terminates in Command._feed.
                            self.last_request_id = event.correlation.request_id;
                            self.phase = Phase::Closed;
                            Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation: event.correlation,
                                outcome: StepOutcomeV1::Refused {
                                    error: ErrorV1::new(
                                        ErrorCodeV1::UnsupportedRoute,
                                        corr,
                                        FamilyFieldV1::Action,
                                        format!("LayerStateManager: unknown option '{text}'"),
                                        false,
                                    ),
                                    terminal: true,
                                },
                            })
                        }
                    }
                }
                ParsedInputV1::Family(
                    FamilyOptionActionV1::StateName(_) | FamilyOptionActionV1::NewStateName(_),
                )
                | ParsedInputV1::Point(_)
                | ParsedInputV1::Scalar(_)
                | ParsedInputV1::Select(_) => self.retry_at_current_prompt(
                    event.correlation,
                    ErrorCodeV1::UnsupportedRoute,
                    FamilyFieldV1::Action,
                    "LayerStateManager: choose List, Save, Restore, Delete, or Rename",
                ),
            }
        }

        fn feed_collect_args(
            &mut self,
            event: EventV1,
            action: LayerStateActionV1,
            mut args: Vec<String>,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let parsed = match event.value {
                EventValueV1::ServiceReply(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnexpectedService,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "unexpected service reply while collecting layer state arguments",
                        false,
                    ));
                }
                EventValueV1::Parsed(parsed) => parsed,
            };

            match parsed {
                ParsedInputV1::Cancel | ParsedInputV1::Enter => {
                    self.finish_cancelled(event.correlation)
                }
                ParsedInputV1::Family(FamilyOptionActionV1::Action(new_action)) => {
                    let step = self.enter_action(event.correlation, new_action)?;
                    self.last_request_id = event.correlation.request_id;
                    Ok(step)
                }
                ParsedInputV1::Family(FamilyOptionActionV1::StateName(raw_name)) => {
                    if !args.is_empty() {
                        return self.retry_at_current_prompt(
                            event.correlation,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::NewStateName,
                            "New layer state name is required at this step",
                        );
                    }
                    if canonical_layer_state_key(&raw_name).is_empty() {
                        return self.retry_at_current_prompt(
                            event.correlation,
                            ErrorCodeV1::InvalidIdentity,
                            FamilyFieldV1::StateName,
                            MSG_BLANK_STATE_NAME,
                        );
                    }
                    args.push(raw_name);
                    let step = self.advance_action_args(event.correlation, action, args)?;
                    self.last_request_id = event.correlation.request_id;
                    Ok(step)
                }
                ParsedInputV1::Family(FamilyOptionActionV1::NewStateName(raw_new)) => {
                    if action != LayerStateActionV1::Rename || args.len() != 1 {
                        return self.retry_at_current_prompt(
                            event.correlation,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::StateName,
                            "NewStateName is only valid for the second step of Rename",
                        );
                    }
                    if canonical_layer_state_key(&raw_new).is_empty() {
                        return self.retry_at_current_prompt(
                            event.correlation,
                            ErrorCodeV1::InvalidIdentity,
                            FamilyFieldV1::NewStateName,
                            MSG_BLANK_STATE_NAME,
                        );
                    }
                    args.push(raw_new);
                    let step = self.advance_action_args(event.correlation, action, args)?;
                    self.last_request_id = event.correlation.request_id;
                    Ok(step)
                }
                ParsedInputV1::Text(raw) => {
                    let text = strip(&raw);
                    if text.is_empty() {
                        // MEASURED: empty Enter on a fixed text step cancels.
                        return self.finish_cancelled(event.correlation);
                    }
                    let proto = Protocol::new(Arc::new(descriptor_for_action(Some(action))));
                    match proto.match_mode_option(text) {
                        Some(Ok("Import")) => self.finish_import_excluded(event.correlation),
                        Some(Ok(option_name)) => {
                            let Some(new_action) =
                                LayerStateActionV1::from_option_name(option_name)
                            else {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::UnsupportedRoute,
                                    corr,
                                    FamilyFieldV1::Action,
                                    format!("unsupported action {option_name}"),
                                    false,
                                ));
                            };
                            let step = self.enter_action(event.correlation, new_action)?;
                            self.last_request_id = event.correlation.request_id;
                            Ok(step)
                        }
                        Some(Err(msg)) => self.retry_at_current_prompt(
                            event.correlation,
                            ErrorCodeV1::UnsupportedRoute,
                            FamilyFieldV1::Action,
                            msg,
                        ),
                        None => {
                            args.push(text.to_owned());
                            let step = self.advance_action_args(event.correlation, action, args)?;
                            self.last_request_id = event.correlation.request_id;
                            Ok(step)
                        }
                    }
                }
                ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) | ParsedInputV1::Select(_) => {
                    let field = if args.is_empty() {
                        FamilyFieldV1::StateName
                    } else {
                        FamilyFieldV1::NewStateName
                    };
                    self.retry_at_current_prompt(
                        event.correlation,
                        ErrorCodeV1::UnsupportedRoute,
                        field,
                        "LayerStateManager: enter a layer state name or choose another action",
                    )
                }
            }
        }

        fn enter_action(
            &mut self,
            correlation: CorrelationV1,
            action: LayerStateActionV1,
        ) -> Result<StepV1, ErrorV1> {
            match action {
                LayerStateActionV1::List => self.issue_service_request(
                    correlation,
                    FamilyServiceKindV1::List,
                    LayerStateRequestV1::List,
                ),
                LayerStateActionV1::Save
                | LayerStateActionV1::Restore
                | LayerStateActionV1::Delete
                | LayerStateActionV1::Rename => {
                    // Reset staged arguments on every action entry or switch.
                    self.phase = Phase::CollectArgs {
                        action,
                        args: Vec::new(),
                    };
                    let prompt_text = format!("{} layer state name:", action.label());
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: FamilyPromptV1 {
                                step: LayerStateStepKindV1::EnterStateName,
                                active_action: Some(action),
                                staged_arguments: Vec::new(),
                                text: prompt_text,
                            },
                            diagnostic: None,
                            actions: ALL_SESSION_ACTIONS.to_vec(),
                        },
                    })
                }
            }
        }

        fn advance_action_args(
            &mut self,
            correlation: CorrelationV1,
            action: LayerStateActionV1,
            args: Vec<String>,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
            match action {
                LayerStateActionV1::List => self.issue_service_request(
                    correlation,
                    FamilyServiceKindV1::List,
                    LayerStateRequestV1::List,
                ),
                LayerStateActionV1::Save => {
                    let Some(name) = args.first().cloned() else {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::StateName,
                            MSG_BLANK_STATE_NAME,
                            false,
                        ));
                    };
                    let key = canonical_layer_state_key(&name);
                    if self.state_keys.contains(&key) {
                        return Ok(self.close_with_refusal(
                            correlation,
                            ErrorCodeV1::StateNameCollision,
                            FamilyFieldV1::StateName,
                            format!("a layer state called {name:?} already exists"),
                        ));
                    }
                    self.issue_service_request(
                        correlation,
                        FamilyServiceKindV1::ValidateSave,
                        LayerStateRequestV1::ValidateSave {
                            name,
                            records: self.current_layer_records.clone(),
                        },
                    )
                }
                LayerStateActionV1::Restore => {
                    let Some(name) = args.first().cloned() else {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::StateName,
                            MSG_BLANK_STATE_NAME,
                            false,
                        ));
                    };
                    let key = canonical_layer_state_key(&name);
                    if !self.state_keys.contains(&key) {
                        return Ok(self.close_with_refusal(
                            correlation,
                            ErrorCodeV1::MissingState,
                            FamilyFieldV1::StateName,
                            format!("there is no layer state called {name:?}"),
                        ));
                    }
                    self.issue_service_request(
                        correlation,
                        FamilyServiceKindV1::ResolveRestore,
                        LayerStateRequestV1::ResolveRestore { name },
                    )
                }
                LayerStateActionV1::Delete => {
                    let Some(name) = args.first().cloned() else {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::StateName,
                            MSG_BLANK_STATE_NAME,
                            false,
                        ));
                    };
                    let key = canonical_layer_state_key(&name);
                    if !self.state_keys.contains(&key) {
                        return Ok(self.close_with_refusal(
                            correlation,
                            ErrorCodeV1::MissingState,
                            FamilyFieldV1::StateName,
                            format!("there is no layer state called {name:?}"),
                        ));
                    }
                    self.issue_service_request(
                        correlation,
                        FamilyServiceKindV1::ValidateDelete,
                        LayerStateRequestV1::ValidateDelete { name },
                    )
                }
                LayerStateActionV1::Rename => {
                    let Some(old) = args.first().cloned() else {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::StateName,
                            MSG_BLANK_STATE_NAME,
                            false,
                        ));
                    };
                    let Some(new) = args.get(1).cloned() else {
                        self.phase = Phase::CollectArgs {
                            action,
                            args: vec![old.clone()],
                        };
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: FamilyPromptV1 {
                                    step: LayerStateStepKindV1::EnterNewStateName,
                                    active_action: Some(LayerStateActionV1::Rename),
                                    staged_arguments: vec![old],
                                    text: NEW_STATE_NAME_PROMPT.to_owned(),
                                },
                                diagnostic: None,
                                actions: ALL_SESSION_ACTIONS.to_vec(),
                            },
                        });
                    };
                    let old_key = canonical_layer_state_key(&old);
                    if !self.state_keys.contains(&old_key) {
                        return Ok(self.close_with_refusal(
                            correlation,
                            ErrorCodeV1::MissingState,
                            FamilyFieldV1::StateName,
                            format!("there is no layer state called {old:?}"),
                        ));
                    }
                    let new_key = canonical_layer_state_key(&new);
                    if new_key != old_key && self.state_keys.contains(&new_key) {
                        return Ok(self.close_with_refusal(
                            correlation,
                            ErrorCodeV1::StateNameCollision,
                            FamilyFieldV1::NewStateName,
                            format!("a layer state called {new:?} already exists"),
                        ));
                    }
                    self.issue_service_request(
                        correlation,
                        FamilyServiceKindV1::ValidateRename,
                        LayerStateRequestV1::ValidateRename { old, new },
                    )
                }
            }
        }

        fn issue_service_request(
            &mut self,
            correlation: CorrelationV1,
            kind: FamilyServiceKindV1,
            request_payload: LayerStateRequestV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
            let service_request_id = self.next_service_request_id;
            let next_service_id = service_request_id.checked_add(1).ok_or_else(|| {
                ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::ServiceReply,
                    "service_request_id counter overflow",
                    false,
                )
            })?;
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: ServiceCorrelationV1 {
                    session_id: self.session_id,
                    service_request_id,
                    document_id: self.document_id,
                    base_revision: self.document_revision,
                    kind,
                },
                request: request_payload,
            };
            self.next_service_request_id = next_service_id;
            self.phase = Phase::AwaitService {
                pending: request.clone(),
            };
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitService { request },
            })
        }

        fn feed_service_reply(
            &mut self,
            event: EventV1,
            pending: ServiceRequestV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let reply = match event.value {
                EventValueV1::Parsed(ParsedInputV1::Cancel) => {
                    return self.finish_cancelled(event.correlation);
                }
                EventValueV1::Parsed(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::OutOfOrderRequest,
                        corr,
                        FamilyFieldV1::EventValue,
                        "session is awaiting layer-state service reply",
                        false,
                    ));
                }
                EventValueV1::ServiceReply(reply) => reply,
            };

            if reply.correlation.base_revision != pending.correlation.base_revision {
                return Err(ErrorV1::new(
                    ErrorCodeV1::StaleRevision,
                    corr,
                    FamilyFieldV1::ServiceReply,
                    format!(
                        "service reply base_revision {} does not match pending revision {}",
                        reply.correlation.base_revision, pending.correlation.base_revision
                    ),
                    false,
                ));
            }
            if reply.correlation != pending.correlation {
                return Err(ErrorV1::new(
                    ErrorCodeV1::ReplyMismatch,
                    corr,
                    FamilyFieldV1::ServiceReply,
                    "service reply correlation does not match pending request",
                    false,
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal { error } => {
                    self.last_request_id = event.correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::Refused {
                            error,
                            terminal: true,
                        },
                    })
                }
                FamilyServiceResultV1::LayerStateValidated { action, records } => {
                    if action != pending.correlation.kind.expected_action() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            corr,
                            FamilyFieldV1::ServiceReply,
                            format!(
                                "service reply action {:?} does not match pending request {:?}",
                                action, pending.correlation.kind
                            ),
                            false,
                        ));
                    }

                    let (history_intent, plan_action) = match pending.request {
                        LayerStateRequestV1::List => {
                            (HistoryIntentV1::NoNewRecord, LayerStatePlanActionV1::List)
                        }
                        LayerStateRequestV1::ValidateSave { name, .. } => {
                            if !records_preserve_live_ids(&self.current_layer_records, &records) {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::ReplyMismatch,
                                    corr,
                                    FamilyFieldV1::ServiceReply,
                                    "validated Save records must preserve current layer IDs",
                                    false,
                                ));
                            }
                            if self.state_keys.contains(&canonical_layer_state_key(&name)) {
                                return Ok(self.close_with_refusal_and_watermark(
                                    event.correlation,
                                    ErrorCodeV1::StateNameCollision,
                                    FamilyFieldV1::StateName,
                                    format!("a layer state called {name:?} already exists"),
                                ));
                            }
                            (
                                HistoryIntentV1::ExistingSingleRecordOnApply,
                                LayerStatePlanActionV1::Save { name, records },
                            )
                        }
                        LayerStateRequestV1::ResolveRestore { name } => {
                            if !records_preserve_live_ids(&self.current_layer_records, &records) {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::ReplyMismatch,
                                    corr,
                                    FamilyFieldV1::ServiceReply,
                                    "resolved Restore records must preserve current layer IDs",
                                    false,
                                ));
                            }
                            if !self.state_keys.contains(&canonical_layer_state_key(&name)) {
                                return Ok(self.close_with_refusal_and_watermark(
                                    event.correlation,
                                    ErrorCodeV1::MissingState,
                                    FamilyFieldV1::StateName,
                                    format!("there is no layer state called {name:?}"),
                                ));
                            }
                            (
                                HistoryIntentV1::ExistingSingleRecordOnApply,
                                LayerStatePlanActionV1::Restore { name, records },
                            )
                        }
                        LayerStateRequestV1::ValidateDelete { name } => {
                            if !self.state_keys.contains(&canonical_layer_state_key(&name)) {
                                return Ok(self.close_with_refusal_and_watermark(
                                    event.correlation,
                                    ErrorCodeV1::MissingState,
                                    FamilyFieldV1::StateName,
                                    format!("there is no layer state called {name:?}"),
                                ));
                            }
                            (
                                HistoryIntentV1::ExistingSingleRecordOnApply,
                                LayerStatePlanActionV1::Delete { name },
                            )
                        }
                        LayerStateRequestV1::ValidateRename { old, new } => {
                            let old_key = canonical_layer_state_key(&old);
                            let new_key = canonical_layer_state_key(&new);
                            if !self.state_keys.contains(&old_key) {
                                return Ok(self.close_with_refusal_and_watermark(
                                    event.correlation,
                                    ErrorCodeV1::MissingState,
                                    FamilyFieldV1::StateName,
                                    format!("there is no layer state called {old:?}"),
                                ));
                            }
                            if new_key != old_key && self.state_keys.contains(&new_key) {
                                return Ok(self.close_with_refusal_and_watermark(
                                    event.correlation,
                                    ErrorCodeV1::StateNameCollision,
                                    FamilyFieldV1::NewStateName,
                                    format!("a layer state called {new:?} already exists"),
                                ));
                            }
                            (
                                HistoryIntentV1::ExistingSingleRecordOnApply,
                                LayerStatePlanActionV1::Rename { old, new },
                            )
                        }
                    };

                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        expected_operands: self.operands.clone(),
                        consume_ids: Vec::new(),
                        history_intent,
                        family: FamilyPlanV1::LayerState {
                            action: plan_action,
                        },
                    };
                    plan.validate()?;
                    self.last_request_id = event.correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::Ready { plan },
                    })
                }
            }
        }

        fn retry_at_current_prompt(
            &mut self,
            correlation: CorrelationV1,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: impl Into<String>,
        ) -> Result<StepV1, ErrorV1> {
            let prompt = self.current_prompt();
            self.last_request_id = correlation.request_id;
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt,
                    diagnostic: Some(ErrorV1::new(
                        code,
                        Some(correlation),
                        field,
                        diagnostic,
                        true,
                    )),
                    actions: ALL_SESSION_ACTIONS.to_vec(),
                },
            })
        }

        fn current_prompt(&self) -> FamilyPromptV1 {
            match &self.phase {
                Phase::ChooseAction => FamilyPromptV1 {
                    step: LayerStateStepKindV1::ChooseAction,
                    active_action: None,
                    staged_arguments: Vec::new(),
                    text: CHOOSE_ACTION_PROMPT.to_owned(),
                },
                Phase::CollectArgs { action, args } => {
                    if args.is_empty() {
                        FamilyPromptV1 {
                            step: LayerStateStepKindV1::EnterStateName,
                            active_action: Some(*action),
                            staged_arguments: Vec::new(),
                            text: format!("{} layer state name:", action.label()),
                        }
                    } else {
                        FamilyPromptV1 {
                            step: LayerStateStepKindV1::EnterNewStateName,
                            active_action: Some(*action),
                            staged_arguments: args.clone(),
                            text: NEW_STATE_NAME_PROMPT.to_owned(),
                        }
                    }
                }
                Phase::AwaitService { .. } | Phase::Closed => FamilyPromptV1 {
                    step: LayerStateStepKindV1::ChooseAction,
                    active_action: None,
                    staged_arguments: Vec::new(),
                    text: String::new(),
                },
            }
        }

        fn finish_cancelled(&mut self, correlation: CorrelationV1) -> Result<StepV1, ErrorV1> {
            self.last_request_id = correlation.request_id;
            self.phase = Phase::Closed;
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::Cancelled,
            })
        }

        fn finish_import_excluded(
            &mut self,
            correlation: CorrelationV1,
        ) -> Result<StepV1, ErrorV1> {
            self.last_request_id = correlation.request_id;
            self.phase = Phase::Closed;
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::Refused {
                    error: ErrorV1::new(
                        ErrorCodeV1::ImportRouteExcluded,
                        Some(correlation),
                        FamilyFieldV1::Action,
                        MSG_IMPORT_EXCLUDED,
                        false,
                    ),
                    terminal: true,
                },
            })
        }

        fn close_with_refusal(
            &mut self,
            correlation: CorrelationV1,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: impl Into<String>,
        ) -> StepV1 {
            self.phase = Phase::Closed;
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::Refused {
                    error: ErrorV1::new(code, Some(correlation), field, diagnostic, false),
                    terminal: true,
                },
            }
        }

        fn close_with_refusal_and_watermark(
            &mut self,
            correlation: CorrelationV1,
            code: ErrorCodeV1,
            field: FamilyFieldV1,
            diagnostic: impl Into<String>,
        ) -> StepV1 {
            self.last_request_id = correlation.request_id;
            self.close_with_refusal(correlation, code, field, diagnostic)
        }

        /// Returns `true` once the session has reached a terminal outcome.
        pub fn is_closed(&self) -> bool {
            matches!(self.phase, Phase::Closed)
        }

        /// Session-local caller-supplied identifier.
        pub fn session_id(&self) -> u64 {
            self.session_id
        }

        /// Bound non-nil document identifier.
        pub fn document_id(&self) -> [u8; 16] {
            self.document_id
        }

        /// Bound document revision.
        pub fn document_revision(&self) -> u64 {
            self.document_revision
        }

        /// Last accepted request identifier watermark.
        pub fn last_request_id(&self) -> u64 {
            self.last_request_id
        }

        /// Currently selected action, if one has been chosen and the session is still
        /// collecting arguments or awaiting a service reply.
        pub fn active_action(&self) -> Option<LayerStateActionV1> {
            match &self.phase {
                Phase::CollectArgs { action, .. } => Some(*action),
                Phase::AwaitService { pending } => Some(pending.correlation.kind.expected_action()),
                Phase::ChooseAction | Phase::Closed => None,
            }
        }

        /// Currently staged action arguments (empty after an action switch).
        pub fn staged_arguments(&self) -> &[String] {
            match &self.phase {
                Phase::CollectArgs { args, .. } => args.as_slice(),
                Phase::ChooseAction | Phase::AwaitService { .. } | Phase::Closed => &[],
            }
        }

        /// Currently pending service request, if any.
        pub fn pending_service_request(&self) -> Option<&ServiceRequestV1> {
            match &self.phase {
                Phase::AwaitService { pending } => Some(pending),
                Phase::ChooseAction | Phase::CollectArgs { .. } | Phase::Closed => None,
            }
        }
    }

    fn records_preserve_live_ids(live: &[LayerRecordV1], candidate: &[LayerRecordV1]) -> bool {
        live.len() == candidate.len()
            && live
                .iter()
                .zip(candidate.iter())
                .all(|(expected, actual)| expected.id == actual.id)
    }

    fn validate_identity(correlation: &CorrelationV1) -> Result<(), ErrorV1> {
        let corr = Some(*correlation);
        if correlation.session_id == 0 {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                corr,
                FamilyFieldV1::Correlation,
                "session_id must be nonzero",
                false,
            ));
        }
        if correlation.document_id == NIL_ID {
            return Err(ErrorV1::new(
                ErrorCodeV1::InvalidIdentity,
                corr,
                FamilyFieldV1::Correlation,
                "document_id must be non-nil",
                false,
            ));
        }
        Ok(())
    }

    fn validate_point3(
        point: &Point3,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if !point.iter().all(|v| v.is_finite()) {
            return Err(ErrorV1::new(
                ErrorCodeV1::NonFinite,
                corr,
                field,
                "point contains non-finite coordinate",
                false,
            ));
        }
        Ok(())
    }

    fn validate_frame(frame: &CPlaneFrameV1, corr: Option<CorrelationV1>) -> Result<(), ErrorV1> {
        validate_point3(&frame.origin, corr, FamilyFieldV1::Frame)?;
        validate_point3(&frame.x_axis, corr, FamilyFieldV1::Frame)?;
        validate_point3(&frame.y_axis, corr, FamilyFieldV1::Frame)?;
        validate_point3(&frame.z_axis, corr, FamilyFieldV1::Frame)?;
        Ok(())
    }

    fn add_record_count(
        total: &mut usize,
        add: usize,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        let next = total.checked_add(add).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                "record count overflowed",
                false,
            )
        })?;
        if next > MAX_TOTAL_RECORDS {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!(
                    "total records {} exceeds MAX_TOTAL_RECORDS ({})",
                    next, MAX_TOTAL_RECORDS
                ),
                false,
            ));
        }
        *total = next;
        Ok(())
    }

    fn validate_output_instance_count(
        count: usize,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if count > MAX_OUTPUT_INSTANCES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                FamilyFieldV1::Plan,
                format!(
                    "planned output instances {} exceed MAX_OUTPUT_INSTANCES ({})",
                    count, MAX_OUTPUT_INSTANCES
                ),
                false,
            ));
        }
        Ok(())
    }

    fn validate_text_field(
        text: &str,
        aggregate_bytes: &mut usize,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if text.len() > MAX_TEXT_FIELD_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!(
                    "text field length {} exceeds MAX_TEXT_FIELD_BYTES ({})",
                    text.len(),
                    MAX_TEXT_FIELD_BYTES
                ),
                false,
            ));
        }
        let next = aggregate_bytes.checked_add(text.len()).ok_or_else(|| {
            ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                "aggregate payload bytes overflowed",
                false,
            )
        })?;
        if next > MAX_AGGREGATE_PAYLOAD_BYTES {
            return Err(ErrorV1::new(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!(
                    "aggregate payload bytes {} exceeds MAX_AGGREGATE_PAYLOAD_BYTES ({})",
                    next, MAX_AGGREGATE_PAYLOAD_BYTES
                ),
                false,
            ));
        }
        *aggregate_bytes = next;
        Ok(())
    }

    fn validate_operands(
        operands: &[OperandRefV1],
        total_records: &mut usize,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        add_record_count(total_records, operands.len(), corr, FamilyFieldV1::Operands)?;
        for operand in operands {
            if operand.object_id == NIL_ID {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "operand object_id must be non-nil",
                    false,
                ));
            }
            if let Some(component) = &operand.component {
                add_record_count(total_records, 1, corr, FamilyFieldV1::Operands)?;
                if component.owner_id == NIL_ID {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Operands,
                        "component owner_id must be non-nil",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_name_list(
        names: &[String],
        total_records: &mut usize,
        aggregate_bytes: &mut usize,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        add_record_count(total_records, names.len(), corr, field)?;
        for name in names {
            validate_text_field(name, aggregate_bytes, corr, field)?;
        }
        Ok(())
    }

    fn validate_layer_records(
        layer_records: &[LayerRecordV1],
        total_records: &mut usize,
        aggregate_bytes: &mut usize,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        add_record_count(total_records, layer_records.len(), corr, field)?;
        let mut seen_ids = BTreeSet::new();
        for record in layer_records {
            if !record.plot_weight.is_finite() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NonFinite,
                    corr,
                    field,
                    "layer record plot_weight is not finite",
                    false,
                ));
            }
            validate_text_field(&record.name, aggregate_bytes, corr, field)?;
            if record.id == NIL_ID {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    field,
                    "layer record id must be non-nil",
                    false,
                ));
            }
            if !seen_ids.insert(record.id) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    field,
                    "layer record id values must be unique",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn validate_event_value_envelope(
        value: &EventValueV1,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let mut records = 0usize;
        let mut payload_bytes = 0usize;
        match value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Point(p) => {
                    validate_point3(p, corr, FamilyFieldV1::EventValue)?;
                }
                ParsedInputV1::Scalar(s) => {
                    if !s.is_finite() {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::EventValue,
                            "scalar value is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Text(text) => {
                    validate_text_field(text, &mut payload_bytes, corr, FamilyFieldV1::EventValue)?;
                }
                ParsedInputV1::Select(operands) => {
                    validate_operands(operands, &mut records, corr)?;
                }
                ParsedInputV1::Family(FamilyOptionActionV1::StateName(name)) => {
                    validate_text_field(name, &mut payload_bytes, corr, FamilyFieldV1::StateName)?;
                }
                ParsedInputV1::Family(FamilyOptionActionV1::NewStateName(name)) => {
                    validate_text_field(
                        name,
                        &mut payload_bytes,
                        corr,
                        FamilyFieldV1::NewStateName,
                    )?;
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::Family(FamilyOptionActionV1::Action(_)) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION_V1 {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedVersion,
                        corr,
                        FamilyFieldV1::SchemaVersion,
                        format!(
                            "unsupported service reply schema_version {} (expected {})",
                            reply.schema_version, SCHEMA_VERSION_V1
                        ),
                        false,
                    ));
                }
                match &reply.result {
                    FamilyServiceResultV1::LayerStateValidated {
                        records: layer_records,
                        ..
                    } => {
                        validate_layer_records(
                            layer_records,
                            &mut records,
                            &mut payload_bytes,
                            corr,
                            FamilyFieldV1::ServiceReply,
                        )?;
                    }
                    FamilyServiceResultV1::NamedRefusal { error } => {
                        if error.schema_version != SCHEMA_VERSION_V1 {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::UnsupportedVersion,
                                corr,
                                FamilyFieldV1::SchemaVersion,
                                format!(
                                    "unsupported refusal error schema_version {} (expected {})",
                                    error.schema_version, SCHEMA_VERSION_V1
                                ),
                                false,
                            ));
                        }
                        validate_text_field(
                            &error.diagnostic,
                            &mut payload_bytes,
                            corr,
                            FamilyFieldV1::ServiceReply,
                        )?;
                        if let Some(err_corr) = &error.correlation {
                            validate_identity(err_corr)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
