//! Offline V1 command-state and admission session for `Purge` (`Layers`, `Groups`, `Materials`) (#728).
//!
//! Public source authority: `narwhal3d/commands.py` (`PurgeCmd.begin`, `PurgeCmd.execute`,
//! `PurgeCmd.on_mode`, `PurgeCmd._purge_layers`, `PurgeCmd._purge_groups`, `PurgeCmd._purge_materials`),
//! `native/command_core/src/protocol.rs` (`Descriptor` / `Protocol`), and
//! `native/pure_core/src/purge_groups.rs` (`unused_group_indices`).
//! Compatibility choices not documented by the reference CAD application are explicitly marked `OURS:`.
//!
//! This module is a pure-Rust, offline command-state and planning foundation local to
//! `command_core`. It owns only the type-choice lifecycle, preflight/no-op decisions,
//! typed usage-service correlation, and immutable deletion-plan admission for existing
//! `Layers`, `Groups`, and `Materials` purge routes. `Linetypes` is an external route owned
//! by its own PR and is explicitly refused without touching `Groups` or `Materials`.
//! Production activation, runtime dispatch, table deletion codecs, and Python retirement
//! remain deferred.

/// Version 1 offline Rust contract for `Purge` (`Layers`, `Groups`, `Materials`).
pub mod v1 {
    use crate::protocol::{strip, Descriptor, OptionKind, OptionSpec, Protocol};
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    /// Required V1 schema version for all inputs, events, service messages, steps, plans, and errors.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS: maximum total records across nested operand, component, table-row, and plan lists.
    pub const MAX_TOTAL_RECORDS: usize = 65_536;

    /// OURS: maximum planned deletion output instances emitted by a single [`PlanV1`].
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS: maximum UTF-8 byte length for any individual text field.
    pub const MAX_TEXT_FIELD_BYTES: usize = 16_384;

    /// OURS: maximum aggregate byte length across text/blob/token payloads in one envelope.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES: usize = 33_554_432;

    /// MEASURED (`narwhal3d/commands.py:PurgeCmd.begin`): prompt emitted when `Purge` opens with no type chosen.
    pub const PURGE_CHOOSE_TYPE_PROMPT: &str =
        "Purge: choose what to purge (Annotation Styles / Bitmaps / Block Definitions / Environments / Groups / Hatch Patterns / Layers / Linetypes / Materials / Textures). Only Layers, Groups, Linetypes and Materials are implemented.";

    /// MEASURED (`narwhal3d/commands.py:PurgeCmd.execute`): explicit no-type message on bare Enter.
    pub const MSG_NO_TYPE_CHOSEN: &str =
        "Purge: no type chosen; only the Layers, Groups, Linetypes and Materials options are implemented (the other types are not built yet)";

    /// MEASURED (`narwhal3d/commands.py:PurgeCmd._purge_layers`): message when at most one layer exists.
    pub const MSG_ONLY_ONE_LAYER: &str = "Purge Layers: there is only one layer";

    /// MEASURED (`narwhal3d/commands.py:PurgeCmd._purge_layers`): message when no empty non-current layer exists.
    pub const MSG_NO_UNUSED_LAYERS: &str = "Purge Layers: no unused layers to delete";

    /// MEASURED (`narwhal3d/commands.py:PurgeCmd._purge_groups`): message when no unused group exists.
    pub const MSG_NO_UNUSED_GROUPS: &str = "Purge Groups: no unused groups to delete";

    /// MEASURED (`narwhal3d/commands.py:PurgeCmd._purge_materials`): message when no unused material exists.
    pub const MSG_NO_UNUSED_MATERIALS: &str = "Purge Materials: no unused materials to delete";

    /// MEASURED (`narwhal3d/commands.py:PurgeCmd.on_mode`): refusal diagnostic for Block Definitions.
    pub const MSG_BLOCK_DEFINITIONS_UNIMPLEMENTED: &str =
        "Purge: the Block Definitions option is not implemented yet -- the block definition table cannot delete entries in this document model";

    /// OURS: explicit external-route refusal diagnostic for `Linetypes` in this Layers/Groups/Materials session.
    pub const MSG_LINETYPES_EXTERNAL_ROUTE: &str =
        "Purge: Linetypes is handled by an external route outside this Layers/Groups/Materials session";

    /// Three-dimensional point or axis vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

    /// Non-nil stable object identifier.
    pub type ObjectIdV1 = [u8; 16];

    /// Non-nil stable group identifier.
    pub type GroupIdV1 = [u8; 16];

    /// Non-nil stable layer identifier.
    pub type LayerIdV1 = [u8; 16];

    /// Non-nil stable material identifier.
    pub type MaterialIdV1 = [u8; 16];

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
        pub owner_id: [u8; 16],
        pub kind: ComponentKindV1,
        pub occurrence: u32,
        pub revision: u64,
    }

    /// Stable operand reference preserving object identity and revision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OperandRefV1 {
        pub object_id: [u8; 16],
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

    /// Operation admitted by this command family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum PurgeOperationV1 {
        Purge,
    }

    /// Supported purge table routes owned by this session (`Layers`, `Groups`, `Materials`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    pub enum PurgeTableTypeV1 {
        Layers,
        Groups,
        Materials,
    }

    impl PurgeTableTypeV1 {
        /// Canonical command option name (`narwhal3d/commands.py:PurgeCmd`).
        pub const fn option_name(self) -> &'static str {
            match self {
                Self::Layers => "Layers",
                Self::Groups => "Groups",
                Self::Materials => "Materials",
            }
        }

        /// Table-specific no-op message when no unused rows are eligible for deletion.
        pub const fn no_unused_message(self) -> &'static str {
            match self {
                Self::Layers => MSG_NO_UNUSED_LAYERS,
                Self::Groups => MSG_NO_UNUSED_GROUPS,
                Self::Materials => MSG_NO_UNUSED_MATERIALS,
            }
        }
    }

    /// Purge options declared by `PurgeCmd` that are outside this Layers/Groups/Materials session.
    ///
    /// `Linetypes` is an external route owned by its own PR; the remaining six options are
    /// unimplemented in the public source and refuse explicitly by name.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExcludedPurgeTypeV1 {
        Linetypes,
        AnnotationStyles,
        Bitmaps,
        BlockDefinitions,
        Environments,
        HatchPatterns,
        Textures,
    }

    impl ExcludedPurgeTypeV1 {
        /// Canonical option name (`narwhal3d/commands.py:PurgeCmd`).
        pub const fn option_name(self) -> &'static str {
            match self {
                Self::Linetypes => "Linetypes",
                Self::AnnotationStyles => "Annotation Styles",
                Self::Bitmaps => "Bitmaps",
                Self::BlockDefinitions => "Block Definitions",
                Self::Environments => "Environments",
                Self::HatchPatterns => "Hatch Patterns",
                Self::Textures => "Textures",
            }
        }

        fn refusal_code(self) -> ErrorCodeV1 {
            match self {
                Self::Linetypes => ErrorCodeV1::UnsupportedRoute,
                Self::AnnotationStyles
                | Self::Bitmaps
                | Self::BlockDefinitions
                | Self::Environments
                | Self::HatchPatterns
                | Self::Textures => ErrorCodeV1::UnsupportedPurgeType,
            }
        }

        fn refusal_diagnostic(self) -> String {
            match self {
                Self::Linetypes => MSG_LINETYPES_EXTERNAL_ROUTE.to_owned(),
                Self::BlockDefinitions => MSG_BLOCK_DEFINITIONS_UNIMPLEMENTED.to_owned(),
                other => format!(
                    "Purge: the {} option is not implemented yet",
                    other.option_name()
                ),
            }
        }
    }

    /// Typed option choice at the `Purge` type-selection prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum PurgeChoiceV1 {
        Layers,
        Groups,
        Materials,
        ExcludedType(ExcludedPurgeTypeV1),
    }

    /// Stable reference to one document table row with usage/current facts from existing services.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct TableRowRefV1 {
        pub table_type: PurgeTableTypeV1,
        pub row_id: [u8; 16],
        pub table_index: u32,
        pub used: bool,
        pub is_current: bool,
    }

    impl TableRowRefV1 {
        fn is_protected(self, current_layer_id: Option<LayerIdV1>) -> bool {
            self.used
                || self.is_current
                || (self.table_type == PurgeTableTypeV1::Layers
                    && current_layer_id == Some(self.row_id))
        }
    }

    /// Family-specific initial snapshot for `Session::begin`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyInputV1 {
        pub operation: PurgeOperationV1,
        pub selected_type: Option<PurgeTableTypeV1>,
        pub current_layer_id: Option<LayerIdV1>,
        pub table_rows: Vec<TableRowRefV1>,
    }

    /// Complete versioned initial snapshot for `Session::begin`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct InputV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub operands: Vec<OperandRefV1>,
        pub frame: Option<CPlaneFrameV1>,
        pub family: FamilyInputV1,
    }

    /// Parsed user input variants accepted by `EventV1`.
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        ChooseType(PurgeChoiceV1),
        EnterNoType,
    }

    /// Service kind discriminator for `ServiceCorrelationV1`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveUnusedRows,
        /// OURS: distinct service-kind discriminator for wrong-kind refusal control testing.
        UnexpectedKindControl,
    }

    /// Correlation header binding one outstanding service request to its exact reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Typed service request emitted to resolve unused rows from existing backend usage engines.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        ResolveUnusedRows {
            table_type: PurgeTableTypeV1,
            rows: Vec<TableRowRefV1>,
            current_layer_id: Option<LayerIdV1>,
        },
    }

    /// Versioned service request emitted via `StepOutcomeV1::AwaitService`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Typed service reply payload for unused-row resolution.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceResultV1 {
        UnusedRowsResolved {
            table_type: PurgeTableTypeV1,
            deletion_rows: Vec<TableRowRefV1>,
            protected_rows: Vec<TableRowRefV1>,
        },
        NamedRefusal {
            error: ErrorV1,
        },
    }

    /// Versioned service reply fed back into `Session::feed`.
    #[derive(Clone, Debug, PartialEq, Eq)]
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

    /// Versioned event fed to `Session::feed`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Prompt emitted while awaiting purge type selection.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPromptV1 {
        ChoosePurgeType {
            text: String,
            available_types: Vec<PurgeTableTypeV1>,
            excluded_types: Vec<ExcludedPurgeTypeV1>,
        },
    }

    /// Session-local actions declared by this family (none for `Purge`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {}

    /// Explicit non-destructive completion reason when no deletion plan is emitted.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        NoTypeChosen {
            code: ErrorCodeV1,
            message: String,
        },
        NothingToPurge {
            table_type: PurgeTableTypeV1,
            message: String,
        },
    }

    /// Document history-record intent carried by `PlanV1`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Family-specific immutable deletion plan payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPlanV1 {
        PurgeRows {
            table_type: PurgeTableTypeV1,
            current_layer_id: Option<LayerIdV1>,
            deletion_rows: Vec<TableRowRefV1>,
            protected_rows: Vec<TableRowRefV1>,
        },
    }

    /// Immutable, versioned purge intent emitted on `StepOutcomeV1::Ready`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<[u8; 16]>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    /// Typed error codes for structural, correlation, service, and purge-family rejections.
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
        NoTypeChosen,
        UnsupportedPurgeType,
        ProtectedTableRow,
    }

    /// Field discriminator identifying which envelope or family field triggered an error.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Session,
        Correlation,
        Operands,
        Frame,
        CurrentLayerId,
        TableRows,
        SelectedType,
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

    /// Outcome of one `Session::begin` or `Session::feed` transition.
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

    /// Versioned step returned by `Session::begin` and `Session::feed`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct StepV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub outcome: StepOutcomeV1,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Phase {
        AwaitTypeChoice,
        AwaitUsageService {
            table_type: PurgeTableTypeV1,
            pending: ServiceRequestV1,
        },
        Closed,
    }

    /// Offline V1 state machine for `Purge` (`Layers`, `Groups`, `Materials`).
    ///
    /// Each `Session` owns its own request watermark and service-request counter;
    /// independent sessions share no mutable state.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        operands: Vec<OperandRefV1>,
        current_layer_id: Option<LayerIdV1>,
        table_rows: Vec<TableRowRefV1>,
        descriptor: Arc<Descriptor>,
        phase: Phase,
    }

    /// Builds the `protocol::Descriptor` for `Purge` reusing the 10 declared MODE options
    /// from `narwhal3d/commands.py:PurgeCmd`.
    pub fn purge_descriptor() -> Descriptor {
        let mode_names = [
            "Annotation Styles",
            "Bitmaps",
            "Block Definitions",
            "Environments",
            "Groups",
            "Hatch Patterns",
            "Layers",
            "Linetypes",
            "Materials",
            "Textures",
        ];
        Descriptor {
            name: "Purge".to_owned(),
            steps: Vec::new(),
            variable_points: false,
            options: mode_names
                .into_iter()
                .map(|name| OptionSpec {
                    name: name.to_owned(),
                    kind: OptionKind::Mode,
                    default: None,
                })
                .collect(),
            preselect_names: 0,
            cancel_on_empty_set: false,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
        }
    }

    impl PlanV1 {
        /// Validates all V1 structural, version, identity, bounds, and row-protection invariants.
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
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Plan,
                    "purge deletion plans must use HistoryIntentV1::ExistingSingleRecordOnApply",
                    false,
                ));
            }
            if !self.consume_ids.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Plan,
                    "purge table-row plans must keep consume_ids empty",
                    false,
                ));
            }
            let mut records = 0usize;
            validate_operands(&self.expected_operands, &mut records, corr)?;

            let FamilyPlanV1::PurgeRows {
                table_type,
                current_layer_id,
                deletion_rows,
                protected_rows,
            } = &self.family;

            if let Some(cid) = current_layer_id {
                if *cid == [0u8; 16] {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::CurrentLayerId,
                        "current_layer_id must be non-nil",
                        false,
                    ));
                }
                if *table_type != PurgeTableTypeV1::Layers {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::CurrentLayerId,
                        "current_layer_id is only valid on Layers purge plans",
                        false,
                    ));
                }
            }

            if deletion_rows.is_empty() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::NoTypeChosen,
                    corr,
                    FamilyFieldV1::Plan,
                    "empty deletion_rows must emit NoChange rather than PlanV1",
                    false,
                ));
            }

            add_record_count(&mut records, deletion_rows.len(), corr, FamilyFieldV1::Plan)?;
            add_record_count(
                &mut records,
                protected_rows.len(),
                corr,
                FamilyFieldV1::Plan,
            )?;
            if deletion_rows.len() > MAX_OUTPUT_INSTANCES {
                return Err(ErrorV1::new(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    format!(
                        "planned deletion count {} exceeds MAX_OUTPUT_INSTANCES ({})",
                        deletion_rows.len(),
                        MAX_OUTPUT_INSTANCES
                    ),
                    false,
                ));
            }

            validate_resolved_row_sets(
                *table_type,
                *current_layer_id,
                deletion_rows,
                protected_rows,
                corr,
                FamilyFieldV1::Plan,
            )?;

            Ok(())
        }
    }

    impl Session {
        /// Validates the complete V1 initial snapshot and starts a `Purge` session.
        ///
        /// When `family.selected_type` is `None`, the session stays open at the
        /// type-choice prompt and emits zero deletion or service requests.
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
            if let Some(frame) = &input.frame {
                validate_frame(frame, corr)?;
            }
            validate_operands(&input.operands, &mut records, corr)?;
            validate_input_table_rows(
                &input.family.table_rows,
                input.family.current_layer_id,
                &mut records,
                corr,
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

            let descriptor = purge_descriptor();
            if descriptor.validate().is_err() {
                return Err(ErrorV1::new(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Session,
                    "internal purge descriptor validation failed",
                    false,
                ));
            }

            let mut session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                operands: input.operands,
                current_layer_id: input.family.current_layer_id,
                table_rows: input.family.table_rows,
                descriptor: Arc::new(descriptor),
                phase: Phase::Closed,
            };

            match input.family.selected_type {
                None => {
                    session.phase = Phase::AwaitTypeChoice;
                    Ok((
                        session,
                        StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: input.correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: choose_type_prompt(),
                                diagnostic: None,
                                actions: Vec::new(),
                            },
                        },
                    ))
                }
                Some(table_type) => {
                    let step = session.begin_table_purge(input.correlation, table_type)?;
                    Ok((session, step))
                }
            }
        }

        /// Advances a live session with one versioned event.
        ///
        /// A closed session is checked first. On any rejection (`Err`), neither session
        /// state nor the accepted-request watermark is modified.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);

            // 1. Closed session is always checked first.
            if matches!(self.phase, Phase::Closed) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    corr,
                    FamilyFieldV1::Session,
                    "session is already complete",
                    false,
                ));
            }

            // 2. Validate event envelope version, bounds, and finiteness before identity/sequence.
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

            // 4. Dispatch by current phase. Mutate self only after all checks succeed.
            match self.phase.clone() {
                Phase::Closed => Err(ErrorV1::new(
                    ErrorCodeV1::AlreadyComplete,
                    corr,
                    FamilyFieldV1::Session,
                    "session is already complete",
                    false,
                )),
                Phase::AwaitTypeChoice => self.feed_type_choice(event),
                Phase::AwaitUsageService {
                    table_type,
                    pending,
                } => self.feed_usage_reply(event, table_type, &pending),
            }
        }

        fn feed_type_choice(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let parsed = match event.value {
                EventValueV1::ServiceReply(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnexpectedService,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "unexpected service reply while awaiting purge type choice",
                        false,
                    ));
                }
                EventValueV1::Parsed(parsed) => parsed,
            };

            match parsed {
                ParsedInputV1::Cancel => {
                    self.last_request_id = event.correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    })
                }
                ParsedInputV1::Enter | ParsedInputV1::EnterNoType => {
                    self.finish_no_type_chosen(event.correlation)
                }
                ParsedInputV1::ChooseType(choice) => self.apply_choice(event.correlation, choice),
                ParsedInputV1::Text(raw) => {
                    let trimmed = strip(&raw);
                    if trimmed.is_empty() {
                        return self.finish_no_type_chosen(event.correlation);
                    }
                    let protocol = Protocol::new(Arc::clone(&self.descriptor));
                    match protocol.match_mode_option(trimmed) {
                        Some(Ok(option_name)) => match choice_from_option_name(option_name) {
                            Some(choice) => self.apply_choice(event.correlation, choice),
                            None => self.reprompt_invalid_choice(
                                event.correlation,
                                format!(
                                    "Purge: unknown option {:?}",
                                    bounded_option_preview(trimmed)
                                ),
                            ),
                        },
                        Some(Err(diagnostic)) => {
                            self.reprompt_invalid_choice(event.correlation, diagnostic)
                        }
                        None => self.reprompt_invalid_choice(
                            event.correlation,
                            format!(
                                "Purge: unknown option {:?}",
                                bounded_option_preview(trimmed)
                            ),
                        ),
                    }
                }
                ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) | ParsedInputV1::Select(_) => {
                    self.reprompt_invalid_choice(
                        event.correlation,
                        "Purge: choose a type option or press Enter",
                    )
                }
            }
        }

        fn finish_no_type_chosen(&mut self, correlation: CorrelationV1) -> Result<StepV1, ErrorV1> {
            self.last_request_id = correlation.request_id;
            self.phase = Phase::Closed;
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::NoChange {
                    reason: FamilyNoChangeV1::NoTypeChosen {
                        code: ErrorCodeV1::NoTypeChosen,
                        message: MSG_NO_TYPE_CHOSEN.to_owned(),
                    },
                },
            })
        }

        fn reprompt_invalid_choice(
            &mut self,
            correlation: CorrelationV1,
            diagnostic: impl Into<String>,
        ) -> Result<StepV1, ErrorV1> {
            self.last_request_id = correlation.request_id;
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: choose_type_prompt(),
                    diagnostic: Some(ErrorV1::new(
                        ErrorCodeV1::UnsupportedPurgeType,
                        Some(correlation),
                        FamilyFieldV1::SelectedType,
                        diagnostic,
                        true,
                    )),
                    actions: Vec::new(),
                },
            })
        }

        fn apply_choice(
            &mut self,
            correlation: CorrelationV1,
            choice: PurgeChoiceV1,
        ) -> Result<StepV1, ErrorV1> {
            match choice {
                PurgeChoiceV1::Layers => {
                    let step = self.begin_table_purge(correlation, PurgeTableTypeV1::Layers)?;
                    self.last_request_id = correlation.request_id;
                    Ok(step)
                }
                PurgeChoiceV1::Groups => {
                    let step = self.begin_table_purge(correlation, PurgeTableTypeV1::Groups)?;
                    self.last_request_id = correlation.request_id;
                    Ok(step)
                }
                PurgeChoiceV1::Materials => {
                    let step = self.begin_table_purge(correlation, PurgeTableTypeV1::Materials)?;
                    self.last_request_id = correlation.request_id;
                    Ok(step)
                }
                PurgeChoiceV1::ExcludedType(excluded) => {
                    let error = ErrorV1::new(
                        excluded.refusal_code(),
                        Some(correlation),
                        FamilyFieldV1::SelectedType,
                        excluded.refusal_diagnostic(),
                        false,
                    );
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Refused {
                            error,
                            terminal: true,
                        },
                    })
                }
            }
        }

        fn begin_table_purge(
            &mut self,
            correlation: CorrelationV1,
            table_type: PurgeTableTypeV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(correlation);
            let rows: Vec<TableRowRefV1> = self
                .table_rows
                .iter()
                .copied()
                .filter(|row| row.table_type == table_type)
                .collect();
            let current_layer_id = if table_type == PurgeTableTypeV1::Layers {
                self.current_layer_id
            } else {
                None
            };

            if table_type == PurgeTableTypeV1::Layers && rows.len() <= 1 {
                self.phase = Phase::Closed;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::NoChange {
                        reason: FamilyNoChangeV1::NothingToPurge {
                            table_type,
                            message: MSG_ONLY_ONE_LAYER.to_owned(),
                        },
                    },
                });
            }

            let has_deletable_candidate =
                rows.iter().any(|row| !row.is_protected(current_layer_id));
            if !has_deletable_candidate {
                self.phase = Phase::Closed;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::NoChange {
                        reason: FamilyNoChangeV1::NothingToPurge {
                            table_type,
                            message: table_type.no_unused_message().to_owned(),
                        },
                    },
                });
            }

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
                    kind: FamilyServiceKindV1::ResolveUnusedRows,
                },
                request: FamilyServiceRequestV1::ResolveUnusedRows {
                    table_type,
                    rows,
                    current_layer_id,
                },
            };
            self.next_service_request_id = next_service_id;
            self.phase = Phase::AwaitUsageService {
                table_type,
                pending: request.clone(),
            };
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitService { request },
            })
        }

        fn feed_usage_reply(
            &mut self,
            event: EventV1,
            table_type: PurgeTableTypeV1,
            pending: &ServiceRequestV1,
        ) -> Result<StepV1, ErrorV1> {
            let corr = Some(event.correlation);
            let reply = match event.value {
                EventValueV1::Parsed(ParsedInputV1::Cancel) => {
                    self.last_request_id = event.correlation.request_id;
                    self.phase = Phase::Closed;
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    });
                }
                EventValueV1::Parsed(_) => {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::OutOfOrderRequest,
                        corr,
                        FamilyFieldV1::EventValue,
                        "session is awaiting ResolveUnusedRows service reply",
                        false,
                    ));
                }
                EventValueV1::ServiceReply(reply) => reply,
            };

            if reply.correlation != pending.correlation {
                return Err(ErrorV1::new(
                    ErrorCodeV1::ReplyMismatch,
                    corr,
                    FamilyFieldV1::ServiceReply,
                    "service reply correlation does not match pending ResolveUnusedRows request",
                    false,
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal { mut error } => {
                    if let Some(err_corr) = error.correlation {
                        if err_corr != event.correlation {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::ReplyMismatch,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                "named refusal error correlation does not match accepted event",
                                false,
                            ));
                        }
                    } else {
                        error.correlation = Some(event.correlation);
                    }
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
                FamilyServiceResultV1::UnusedRowsResolved {
                    table_type: reply_table_type,
                    deletion_rows,
                    protected_rows,
                } => {
                    if reply_table_type != table_type {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::ReplyMismatch,
                            corr,
                            FamilyFieldV1::ServiceReply,
                            "service reply table_type does not match pending purge table",
                            false,
                        ));
                    }

                    let (pending_rows, current_layer_id) = match &pending.request {
                        FamilyServiceRequestV1::ResolveUnusedRows {
                            rows,
                            current_layer_id,
                            ..
                        } => (rows, *current_layer_id),
                    };
                    let pending_map: BTreeMap<[u8; 16], TableRowRefV1> =
                        pending_rows.iter().map(|r| (r.row_id, *r)).collect();

                    for row in &deletion_rows {
                        let Some(orig) = pending_map.get(&row.row_id) else {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::ReplyMismatch,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                "service reply deletion row was not in pending table snapshot",
                                false,
                            ));
                        };
                        if row.table_index != orig.table_index {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::ReplyMismatch,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                "service reply deletion row table_index does not match pending snapshot",
                                false,
                            ));
                        }
                        if orig.is_protected(current_layer_id) {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::ProtectedTableRow,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                format!(
                                    "refused deletion of snapshot-protected {} row",
                                    table_type.option_name()
                                ),
                                false,
                            ));
                        }
                    }
                    for row in &protected_rows {
                        let Some(orig) = pending_map.get(&row.row_id) else {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::ReplyMismatch,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                "service reply protected row was not in pending table snapshot",
                                false,
                            ));
                        };
                        if row.table_index != orig.table_index {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::ReplyMismatch,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                "service reply protected row table_index does not match pending snapshot",
                                false,
                            ));
                        }
                    }

                    if deletion_rows.is_empty() {
                        validate_resolved_row_sets(
                            table_type,
                            current_layer_id,
                            &deletion_rows,
                            &protected_rows,
                            corr,
                            FamilyFieldV1::ServiceReply,
                        )?;
                        self.last_request_id = event.correlation.request_id;
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation: event.correlation,
                            outcome: StepOutcomeV1::NoChange {
                                reason: FamilyNoChangeV1::NothingToPurge {
                                    table_type,
                                    message: table_type.no_unused_message().to_owned(),
                                },
                            },
                        });
                    }

                    validate_resolved_row_sets(
                        table_type,
                        current_layer_id,
                        &deletion_rows,
                        &protected_rows,
                        corr,
                        FamilyFieldV1::ServiceReply,
                    )?;

                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: event.correlation,
                        expected_operands: self.operands.clone(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::PurgeRows {
                            table_type,
                            current_layer_id,
                            deletion_rows,
                            protected_rows,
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

        /// Returns `true` when the session has reached a terminal outcome.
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

        /// Currently pending service request, if any.
        pub fn pending_service_request(&self) -> Option<&ServiceRequestV1> {
            match &self.phase {
                Phase::AwaitUsageService { pending, .. } => Some(pending),
                Phase::AwaitTypeChoice | Phase::Closed => None,
            }
        }
    }

    fn bounded_option_preview(trimmed: &str) -> String {
        const MAX_PREVIEW_BYTES: usize = 128;
        if trimmed.len() <= MAX_PREVIEW_BYTES {
            return trimmed.to_owned();
        }
        let mut end = MAX_PREVIEW_BYTES;
        while end > 0 && !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        let prefix = trimmed.get(..end).unwrap_or("");
        format!("{prefix}...")
    }

    fn choose_type_prompt() -> FamilyPromptV1 {
        FamilyPromptV1::ChoosePurgeType {
            text: PURGE_CHOOSE_TYPE_PROMPT.to_owned(),
            available_types: vec![
                PurgeTableTypeV1::Layers,
                PurgeTableTypeV1::Groups,
                PurgeTableTypeV1::Materials,
            ],
            excluded_types: vec![
                ExcludedPurgeTypeV1::Linetypes,
                ExcludedPurgeTypeV1::AnnotationStyles,
                ExcludedPurgeTypeV1::Bitmaps,
                ExcludedPurgeTypeV1::BlockDefinitions,
                ExcludedPurgeTypeV1::Environments,
                ExcludedPurgeTypeV1::HatchPatterns,
                ExcludedPurgeTypeV1::Textures,
            ],
        }
    }

    fn choice_from_option_name(name: &str) -> Option<PurgeChoiceV1> {
        match name {
            "Layers" => Some(PurgeChoiceV1::Layers),
            "Groups" => Some(PurgeChoiceV1::Groups),
            "Materials" => Some(PurgeChoiceV1::Materials),
            "Linetypes" => Some(PurgeChoiceV1::ExcludedType(ExcludedPurgeTypeV1::Linetypes)),
            "Annotation Styles" => Some(PurgeChoiceV1::ExcludedType(
                ExcludedPurgeTypeV1::AnnotationStyles,
            )),
            "Bitmaps" => Some(PurgeChoiceV1::ExcludedType(ExcludedPurgeTypeV1::Bitmaps)),
            "Block Definitions" => Some(PurgeChoiceV1::ExcludedType(
                ExcludedPurgeTypeV1::BlockDefinitions,
            )),
            "Environments" => Some(PurgeChoiceV1::ExcludedType(
                ExcludedPurgeTypeV1::Environments,
            )),
            "Hatch Patterns" => Some(PurgeChoiceV1::ExcludedType(
                ExcludedPurgeTypeV1::HatchPatterns,
            )),
            "Textures" => Some(PurgeChoiceV1::ExcludedType(ExcludedPurgeTypeV1::Textures)),
            _ => None,
        }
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
        if correlation.document_id == [0u8; 16] {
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
            if operand.object_id == [0u8; 16] {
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
                if component.owner_id == [0u8; 16] {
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

    fn validate_input_table_rows(
        rows: &[TableRowRefV1],
        current_layer_id: Option<LayerIdV1>,
        total_records: &mut usize,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        add_record_count(total_records, rows.len(), corr, FamilyFieldV1::TableRows)?;
        if let Some(cid) = current_layer_id {
            if cid == [0u8; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::CurrentLayerId,
                    "current_layer_id must be non-nil",
                    false,
                ));
            }
        }

        let mut seen_ids = BTreeSet::new();
        let mut seen_indices = BTreeSet::new();
        let mut seen_current_layer: Option<[u8; 16]> = None;

        for row in rows {
            if row.row_id == [0u8; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::TableRows,
                    "table row_id must be non-nil",
                    false,
                ));
            }
            if !seen_ids.insert((row.table_type, row.row_id)) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::TableRows,
                    "duplicate table row_id in input table_rows",
                    false,
                ));
            }
            if !seen_indices.insert((row.table_type, row.table_index)) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::TableRows,
                    "duplicate table_index in input table_rows",
                    false,
                ));
            }
            if row.is_current {
                if row.table_type != PurgeTableTypeV1::Layers {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::TableRows,
                        "is_current is only valid for Layers rows",
                        false,
                    ));
                }
                if let Some(prev) = seen_current_layer {
                    if prev != row.row_id {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::CurrentLayerId,
                            "multiple Layers rows marked is_current",
                            false,
                        ));
                    }
                }
                seen_current_layer = Some(row.row_id);
                if let Some(cid) = current_layer_id {
                    if cid != row.row_id {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::CurrentLayerId,
                            "is_current layer row does not match current_layer_id",
                            false,
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn validate_resolved_row_sets(
        table_type: PurgeTableTypeV1,
        current_layer_id: Option<LayerIdV1>,
        deletion_rows: &[TableRowRefV1],
        protected_rows: &[TableRowRefV1],
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        let mut seen_ids = BTreeSet::new();
        let mut seen_indices = BTreeSet::new();
        for row in deletion_rows {
            if row.table_type != table_type {
                return Err(ErrorV1::new(
                    ErrorCodeV1::ReplyMismatch,
                    corr,
                    field,
                    "deletion row table_type does not match purge table",
                    false,
                ));
            }
            if row.row_id == [0u8; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    field,
                    "deletion row_id must be non-nil",
                    false,
                ));
            }
            if row.is_protected(current_layer_id) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::ProtectedTableRow,
                    corr,
                    field,
                    format!(
                        "refused deletion of used or current {} row",
                        table_type.option_name()
                    ),
                    false,
                ));
            }
            if !seen_ids.insert(row.row_id) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    field,
                    "duplicate row_id in deletion_rows",
                    false,
                ));
            }
            if !seen_indices.insert(row.table_index) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    field,
                    "duplicate table_index in deletion_rows",
                    false,
                ));
            }
        }

        let mut seen_current_protected = false;
        for row in protected_rows {
            if row.table_type != table_type {
                return Err(ErrorV1::new(
                    ErrorCodeV1::ReplyMismatch,
                    corr,
                    field,
                    "protected row table_type does not match purge table",
                    false,
                ));
            }
            if row.row_id == [0u8; 16] {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    field,
                    "protected row_id must be non-nil",
                    false,
                ));
            }
            if row.is_current {
                if table_type != PurgeTableTypeV1::Layers {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        field,
                        "is_current is only valid for Layers rows",
                        false,
                    ));
                }
                if seen_current_protected {
                    return Err(ErrorV1::new(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        field,
                        "multiple protected Layers rows marked is_current",
                        false,
                    ));
                }
                seen_current_protected = true;
                if let Some(cid) = current_layer_id {
                    if cid != row.row_id {
                        return Err(ErrorV1::new(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            field,
                            "protected current layer row_id disagrees with current_layer_id",
                            false,
                        ));
                    }
                }
            }
            if !seen_ids.insert(row.row_id) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    field,
                    "duplicate or overlapping row_id between deletion_rows and protected_rows",
                    false,
                ));
            }
            if !seen_indices.insert(row.table_index) {
                return Err(ErrorV1::new(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    field,
                    "duplicate or overlapping table_index between deletion_rows and protected_rows",
                    false,
                ));
            }
        }

        if table_type == PurgeTableTypeV1::Layers
            && !deletion_rows.is_empty()
            && protected_rows.is_empty()
        {
            return Err(ErrorV1::new(
                ErrorCodeV1::ProtectedTableRow,
                corr,
                field,
                "cannot delete every layer; at least one layer must remain protected",
                false,
            ));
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
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::ChooseType(_)
                | ParsedInputV1::EnterNoType => {}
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
                    FamilyServiceResultV1::UnusedRowsResolved {
                        deletion_rows,
                        protected_rows,
                        ..
                    } => {
                        add_record_count(
                            &mut records,
                            deletion_rows.len(),
                            corr,
                            FamilyFieldV1::ServiceReply,
                        )?;
                        add_record_count(
                            &mut records,
                            protected_rows.len(),
                            corr,
                            FamilyFieldV1::ServiceReply,
                        )?;
                        if deletion_rows.len() > MAX_OUTPUT_INSTANCES {
                            return Err(ErrorV1::new(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                format!(
                                    "deletion_rows length {} exceeds MAX_OUTPUT_INSTANCES ({})",
                                    deletion_rows.len(),
                                    MAX_OUTPUT_INSTANCES
                                ),
                                false,
                            ));
                        }
                        for row in deletion_rows.iter().chain(protected_rows.iter()) {
                            if row.row_id == [0u8; 16] {
                                return Err(ErrorV1::new(
                                    ErrorCodeV1::InvalidIdentity,
                                    corr,
                                    FamilyFieldV1::ServiceReply,
                                    "service reply table row_id must be non-nil",
                                    false,
                                ));
                            }
                        }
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
                    }
                }
            }
        }
        Ok(())
    }
}
