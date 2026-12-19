// SPDX-License-Identifier: GPL-3.0-or-later

//! Offline V1 command-state and request planning for `BlockManager` (Issue `#987`).
//!
//! Public source authority:
//! - `native/document_core/src/blocks.rs`: pure-Rust block definition/instance table,
//!   natural sorting, DP wildcard filtering, multi-level nesting counts, and row actions.
//! - `native/command_core/src/protocol.rs`: `Descriptor`, `Descriptor::validate`, `StepKind`,
//!   `strip`.
//!
//! # Honest Activation Boundary
//!
//! This module is an **offline Rust library foundation** under
//! `other_commands::block_manager::v1`. `BlockManager` is not yet in `catalog::BASE`,
//! `catalog::LATE`, or `command_registry_{base,final}.tsv`, so `NATIVE` catalog
//! registration, C ABI exports, and Python host wiring are deferred to preserve
//! catalog/menubar/toolbar parity. This module never touches Python, host pointers,
//! or analytic masters directly.

/// Version 1 offline Rust contract for `BlockManager`.
pub mod v1 {
    use crate::protocol::{strip, Descriptor, StepKind};
    use std::cmp::Ordering;
    use std::collections::{BTreeMap, BTreeSet};

    /// Required V1 schema version for all inputs, events, service messages, steps, plans, and errors.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 resource limit: maximum total records across nested operand/definition/instance/plan lists.
    pub const MAX_TOTAL_RECORDS: usize = 65_536;

    /// OURS V1 resource limit: maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS V1 resource limit: maximum UTF-8 bytes in one text field.
    pub const MAX_TEXT_FIELD_BYTES: usize = 16_384;

    /// OURS V1 resource limit: maximum aggregate UTF-8/token payload bytes in one envelope.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES: usize = 33_554_432;

    /// OURS V1 nesting bound to guard cycle traversal deterministically.
    pub const MAX_NESTING_DEPTH: usize = 256;

    /// Canonical command name.
    pub const COMMAND_NAME: &str = "BlockManager";

    /// OURS: panel root prompt text.
    pub const PANEL_PROMPT: &str = "BlockManager:";
    /// OURS: rename sub-prompt text.
    pub const RENAME_NAME_PROMPT: &str = "New block definition name:";
    /// OURS: duplicate sub-prompt text.
    pub const DUPLICATE_NAME_PROMPT: &str = "Duplicate block definition name <Auto>:";
    /// OURS: delete confirmation prompt text.
    pub const CONFIRM_DELETE_PROMPT: &str =
        "Delete block definition and all top-level instances? (Yes/No) <No>:";
    /// OURS: purge-unused confirmation prompt text.
    pub const CONFIRM_PURGE_PROMPT: &str = "Purge unused block definitions? (Yes/No) <Yes>:";

    /// Three-dimensional coordinate or vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

    /// Non-nil 16-byte stable object or instance identifier.
    pub type ObjectIdV1 = [u8; 16];

    /// Non-nil 16-byte stable block definition identifier.
    pub type DefinitionIdV1 = [u8; 16];

    const NIL_ID: [u8; 16] = [0u8; 16];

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

    /// Stable operand reference preserving object ID and revision.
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
        /// Default world-top construction plane.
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

    /// Builds the `protocol::Descriptor` for `BlockManager`.
    pub fn descriptor() -> Descriptor {
        Descriptor {
            name: COMMAND_NAME.to_string(),
            steps: vec![(PANEL_PROMPT.to_string(), StepKind::Text)],
            variable_points: false,
            options: Vec::new(),
            preselect_names: 0,
            cancel_on_empty_set: false,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
        }
    }

    /// Geometric member category inside a block definition.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    pub enum MemberGeometryKindV1 {
        Curve,
        Surface,
        Polysurface,
        Solid,
        Mesh,
        Point,
        Annotation,
        Other,
    }

    impl MemberGeometryKindV1 {
        pub const fn label(self) -> &'static str {
            match self {
                Self::Curve => "Curve",
                Self::Surface => "Surface",
                Self::Polysurface => "Polysurface",
                Self::Solid => "Solid",
                Self::Mesh => "Mesh",
                Self::Point => "Point",
                Self::Annotation => "Annotation",
                Self::Other => "Other",
            }
        }
    }

    /// Kind of member stored inside a block definition snapshot.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    pub enum BlockMemberKindV1 {
        Geometry(MemberGeometryKindV1),
        NestedDefinition(DefinitionIdV1),
    }

    /// Immutable member fact inside a [`BlockDefinitionFactV1`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct BlockMemberFactV1 {
        pub object_id: ObjectIdV1,
        pub kind: BlockMemberKindV1,
        pub layer: String,
        pub name: String,
    }

    /// Immutable block definition snapshot fact.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct BlockDefinitionFactV1 {
        pub definition_id: DefinitionIdV1,
        pub name: String,
        pub description: String,
        pub url: String,
        pub members: Vec<BlockMemberFactV1>,
    }

    /// Immutable top-level block instance snapshot fact.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct BlockInstanceFactV1 {
        pub operand: OperandRefV1,
        pub definition_id: DefinitionIdV1,
        pub visible: bool,
        pub locked: bool,
    }

    /// Filter and search query state for `BlockManager`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct BlockQueryV1 {
        pub search: String,
        pub show_unused: bool,
        pub show_nested_members: bool,
    }

    impl Default for BlockQueryV1 {
        fn default() -> Self {
            Self {
                search: String::new(),
                show_unused: true,
                show_nested_members: true,
            }
        }
    }

    /// Nested child usage summary on a definition row or info panel.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct NestedMemberUsageV1 {
        pub definition_id: DefinitionIdV1,
        pub name: String,
        pub count: usize,
    }

    /// Parent definition nesting summary for [`DefinitionInfoV1`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct NestedParentUsageV1 {
        pub definition_id: DefinitionIdV1,
        pub name: String,
        pub occurrences_in_parent: usize,
    }

    /// One row in the `BlockManager` table view.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct BlockRowV1 {
        pub definition_id: DefinitionIdV1,
        pub name: String,
        pub top_level_instances: usize,
        pub nested_instances: usize,
        pub total_instances: usize,
        pub member_count: usize,
        pub is_unused: bool,
        pub is_nested_in_other: bool,
        pub nested_members: Vec<NestedMemberUsageV1>,
    }

    /// Filtered and naturally sorted table view emitted by `BlockManager`.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct BlockManagerViewV1 {
        pub query: BlockQueryV1,
        pub rows: Vec<BlockRowV1>,
        pub total_definitions: usize,
    }

    /// Detailed summary returned for the `Info` row action.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct DefinitionInfoV1 {
        pub definition_id: DefinitionIdV1,
        pub name: String,
        pub description: String,
        pub url: String,
        pub top_level_instances: usize,
        pub nested_instances: usize,
        pub total_instances: usize,
        pub member_count: usize,
        pub geometry_member_count: usize,
        pub nested_member_count: usize,
        pub member_breakdown: BTreeMap<String, usize>,
        pub nested_members: Vec<NestedMemberUsageV1>,
        pub nested_in_parents: Vec<NestedParentUsageV1>,
        pub is_unused: bool,
    }

    /// Family-specific initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyInputV1 {
        pub definitions: Vec<BlockDefinitionFactV1>,
        pub top_level_instances: Vec<BlockInstanceFactV1>,
        pub query: BlockQueryV1,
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

    /// Per-definition and panel actions accepted at the `Panel` prompt.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum BlockActionV1 {
        SelectInstances {
            definition_id: DefinitionIdV1,
        },
        Insert {
            definition_id: DefinitionIdV1,
        },
        Rename {
            definition_id: DefinitionIdV1,
            new_name: Option<String>,
        },
        Delete {
            definition_id: DefinitionIdV1,
        },
        Duplicate {
            definition_id: DefinitionIdV1,
            new_name: Option<String>,
        },
        Info {
            definition_id: DefinitionIdV1,
        },
        PurgeUnused,
    }

    /// Parsed interactive input variants accepted by [`EventV1`].
    #[derive(Clone, Debug, PartialEq)]
    pub enum ParsedInputV1 {
        Enter,
        Cancel,
        Point(Point3),
        Scalar(f64),
        Text(String),
        Select(Vec<OperandRefV1>),
        SetSearch(String),
        SetShowUnused(bool),
        SetShowNestedMembers(bool),
        SelectRow(DefinitionIdV1),
        Action(BlockActionV1),
        SuppliedName(String),
        Confirm(bool),
    }

    /// Service kind discriminator for [`ServiceCorrelationV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveBlockAction,
        /// OURS: constructible refusal-control discriminator for wrong-kind tests.
        UnexpectedKindControl,
    }

    /// Which pending action triggered the live-state verification request.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ServiceActionKindV1 {
        SelectInstances,
        Insert,
        Rename,
        Delete,
        Duplicate,
        PurgeUnused,
    }

    /// Correlation header binding one pending service request to its exact reply.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ServiceCorrelationV1 {
        pub session_id: u64,
        pub service_request_id: u64,
        pub document_id: [u8; 16],
        pub base_revision: u64,
        pub kind: FamilyServiceKindV1,
    }

    /// Family-specific service request payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        ResolveBlockAction {
            action: ServiceActionKindV1,
            target_definition_id: Option<DefinitionIdV1>,
            target_instance_ids: Vec<ObjectIdV1>,
            purged_definition_ids: Vec<DefinitionIdV1>,
        },
    }

    /// Versioned service request emitted via [`StepOutcomeV1::AwaitService`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Family-specific service reply payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceResultV1 {
        BlockStateVerified {
            definitions: Vec<BlockDefinitionFactV1>,
            top_level_instances: Vec<BlockInstanceFactV1>,
        },
        NamedRefusal {
            error: ErrorV1,
        },
    }

    /// Versioned service reply fed back into [`Session::feed`].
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

    /// Versioned event fed to [`Session::feed`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct EventV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub value: EventValueV1,
    }

    /// Prompt stage of the `BlockManager` state machine.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum BlockPromptStageV1 {
        Panel,
        AwaitRenameName,
        AwaitDuplicateName,
        AwaitDeleteConfirm,
        AwaitPurgeConfirm,
    }

    /// Family prompt snapshot returned while awaiting interactive input.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyPromptV1 {
        pub stage: BlockPromptStageV1,
        pub prompt: String,
        pub view: BlockManagerViewV1,
        pub selected_definition: Option<DefinitionIdV1>,
        pub target_definition: Option<DefinitionIdV1>,
        pub last_info: Option<DefinitionInfoV1>,
        pub suggested_name: Option<String>,
        pub pending_purge_names: Vec<String>,
    }

    /// Declared session actions offered at the active prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        SelectInstances,
        Insert,
        Rename,
        Delete,
        Duplicate,
        Info,
        PurgeUnused,
        SetSearch,
        ToggleShowUnused,
        ToggleShowNestedMembers,
        Confirm,
        Cancel,
    }

    /// Explicit no-change reasons.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        NoSelectableInstances,
        NothingToPurge,
        NameUnchanged,
    }

    impl FamilyNoChangeV1 {
        pub const fn message(self) -> &'static str {
            match self {
                Self::NoSelectableInstances => {
                    "BlockManager: no visible unlocked instances to select"
                }
                Self::NothingToPurge => "BlockManager: no unused block definitions to purge",
                Self::NameUnchanged => "BlockManager: block definition name is unchanged",
            }
        }
    }

    /// Document history-record intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Family-specific immutable execution intent payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyPlanV1 {
        SelectInstances {
            definition_id: DefinitionIdV1,
            definition_name: String,
            instance_ids: Vec<ObjectIdV1>,
            skipped_hidden: usize,
            skipped_locked: usize,
        },
        Insert {
            definition_id: DefinitionIdV1,
            definition_name: String,
        },
        Rename {
            definition_id: DefinitionIdV1,
            old_name: String,
            new_name: String,
        },
        DeleteDefinition {
            definition_id: DefinitionIdV1,
            definition_name: String,
            deleted_instance_ids: Vec<ObjectIdV1>,
        },
        Duplicate {
            source_definition_id: DefinitionIdV1,
            source_name: String,
            new_name: String,
        },
        PurgeUnused {
            purged_definitions: Vec<(DefinitionIdV1, String)>,
        },
    }

    /// Immutable versioned execution intent. Never claims host application.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<ObjectIdV1>,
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
        DefinitionNotFound,
        MissingNestedDefinition,
        CyclicNesting,
        EmptyDefinitionName,
        DuplicateDefinitionName,
        DefinitionIsNested,
        InvalidConfirmation,
    }

    /// Field locator identifying which part of an envelope or state caused an error.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        Operands,
        Frame,
        Definitions,
        Instances,
        Query,
        SuppliedName,
        Confirmation,
        Input,
        ServiceReply,
        Plan,
        ConsumeIds,
        HistoryIntent,
        Session,
    }

    /// Versioned structured error returned on rejection or refusal.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ErrorV1 {
        pub schema_version: u32,
        pub code: ErrorCodeV1,
        pub correlation: Option<CorrelationV1>,
        pub field: FamilyFieldV1,
        pub diagnostic: String,
        pub retryable: bool,
    }

    /// Typed transition outcome returned inside [`StepV1`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    #[allow(clippy::large_enum_variant)] // the V1 contract fixes these records by value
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
        /// Validates schema version, identity, bounds, history intent, and family invariants.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            let corr = Some(self.correlation);
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported PlanV1 schema_version {}; expected {}",
                        self.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            if self.correlation.session_id == 0
                || is_nil_id(self.correlation.document_id)
                || self.correlation.request_id == 0
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "plan correlation requires nonzero session_id, nonzero request_id, and nonnil document_id",
                    false,
                ));
            }

            validate_operands(&self.expected_operands, corr)?;
            for &cid in &self.consume_ids {
                if is_nil_id(cid) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ConsumeIds,
                        "consume_ids must not contain nil object IDs",
                        false,
                    ));
                }
            }

            let operand_records = count_operand_records(&self.expected_operands, corr)?;
            let mut payload_bytes = 0usize;
            let family_records = match &self.family {
                FamilyPlanV1::SelectInstances {
                    definition_id,
                    definition_name,
                    instance_ids,
                    skipped_hidden: _,
                    skipped_locked: _,
                } => {
                    if is_nil_id(*definition_id) {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Plan,
                            "SelectInstances plan requires nonnil definition_id",
                            false,
                        ));
                    }
                    validate_text_field(
                        definition_name,
                        &mut payload_bytes,
                        corr,
                        FamilyFieldV1::Plan,
                    )?;
                    if !self.consume_ids.is_empty() {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::ConsumeIds,
                            "SelectInstances plan must have empty consume_ids",
                            false,
                        ));
                    }
                    if self.history_intent != HistoryIntentV1::NoNewRecord {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::HistoryIntent,
                            "SelectInstances plan requires NoNewRecord history intent",
                            false,
                        ));
                    }
                    if instance_ids.is_empty() || instance_ids.len() > MAX_OUTPUT_INSTANCES {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Plan,
                            "SelectInstances plan requires 1..=MAX_OUTPUT_INSTANCES instance IDs",
                            false,
                        ));
                    }
                    let mut seen = BTreeSet::new();
                    for &id in instance_ids {
                        if is_nil_id(id) || !seen.insert(id) {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Plan,
                                "SelectInstances instance IDs must be nonnil and unique",
                                false,
                            ));
                        }
                    }
                    let op_ids: Vec<ObjectIdV1> =
                        self.expected_operands.iter().map(|o| o.object_id).collect();
                    if &op_ids != instance_ids {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Operands,
                            "expected_operands must match SelectInstances instance_ids",
                            false,
                        ));
                    }
                    instance_ids.len()
                }
                FamilyPlanV1::Insert {
                    definition_id,
                    definition_name,
                } => {
                    if is_nil_id(*definition_id) {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Plan,
                            "Insert plan requires nonnil definition_id",
                            false,
                        ));
                    }
                    validate_text_field(
                        definition_name,
                        &mut payload_bytes,
                        corr,
                        FamilyFieldV1::Plan,
                    )?;
                    if strip(definition_name).is_empty() {
                        return Err(make_error(
                            ErrorCodeV1::EmptyDefinitionName,
                            corr,
                            FamilyFieldV1::Plan,
                            "Insert plan requires non-empty definition_name",
                            false,
                        ));
                    }
                    if !self.consume_ids.is_empty() {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::ConsumeIds,
                            "Insert plan must have empty consume_ids",
                            false,
                        ));
                    }
                    if self.history_intent != HistoryIntentV1::NoNewRecord {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::HistoryIntent,
                            "Insert intent requires NoNewRecord history intent",
                            false,
                        ));
                    }
                    1
                }
                FamilyPlanV1::Rename {
                    definition_id,
                    old_name,
                    new_name,
                } => {
                    if is_nil_id(*definition_id) {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Plan,
                            "Rename plan requires nonnil definition_id",
                            false,
                        ));
                    }
                    validate_text_field(old_name, &mut payload_bytes, corr, FamilyFieldV1::Plan)?;
                    validate_text_field(new_name, &mut payload_bytes, corr, FamilyFieldV1::Plan)?;
                    if strip(new_name).is_empty() {
                        return Err(make_error(
                            ErrorCodeV1::EmptyDefinitionName,
                            corr,
                            FamilyFieldV1::SuppliedName,
                            "Rename plan requires non-empty new_name",
                            false,
                        ));
                    }
                    if !self.consume_ids.is_empty() {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::ConsumeIds,
                            "Rename plan must have empty consume_ids",
                            false,
                        ));
                    }
                    if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::HistoryIntent,
                            "Rename plan requires ExistingSingleRecordOnApply",
                            false,
                        ));
                    }
                    1
                }
                FamilyPlanV1::DeleteDefinition {
                    definition_id,
                    definition_name,
                    deleted_instance_ids,
                } => {
                    if is_nil_id(*definition_id) {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Plan,
                            "DeleteDefinition plan requires nonnil definition_id",
                            false,
                        ));
                    }
                    validate_text_field(
                        definition_name,
                        &mut payload_bytes,
                        corr,
                        FamilyFieldV1::Plan,
                    )?;
                    if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::HistoryIntent,
                            "DeleteDefinition plan requires ExistingSingleRecordOnApply",
                            false,
                        ));
                    }
                    if deleted_instance_ids.len() > MAX_OUTPUT_INSTANCES {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Plan,
                            "DeleteDefinition deleted_instance_ids exceeds limit",
                            false,
                        ));
                    }
                    let mut seen = BTreeSet::new();
                    for &id in deleted_instance_ids {
                        if is_nil_id(id) || !seen.insert(id) {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Plan,
                                "deleted_instance_ids must be nonnil and unique",
                                false,
                            ));
                        }
                    }
                    if &self.consume_ids != deleted_instance_ids {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::ConsumeIds,
                            "consume_ids must match deleted_instance_ids",
                            false,
                        ));
                    }
                    let op_ids: Vec<ObjectIdV1> =
                        self.expected_operands.iter().map(|o| o.object_id).collect();
                    if &op_ids != deleted_instance_ids {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Operands,
                            "expected_operands must match deleted_instance_ids",
                            false,
                        ));
                    }
                    1usize.saturating_add(deleted_instance_ids.len())
                }
                FamilyPlanV1::Duplicate {
                    source_definition_id,
                    source_name,
                    new_name,
                } => {
                    if is_nil_id(*source_definition_id) {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Plan,
                            "Duplicate plan requires nonnil source_definition_id",
                            false,
                        ));
                    }
                    validate_text_field(
                        source_name,
                        &mut payload_bytes,
                        corr,
                        FamilyFieldV1::Plan,
                    )?;
                    validate_text_field(new_name, &mut payload_bytes, corr, FamilyFieldV1::Plan)?;
                    if strip(new_name).is_empty() {
                        return Err(make_error(
                            ErrorCodeV1::EmptyDefinitionName,
                            corr,
                            FamilyFieldV1::SuppliedName,
                            "Duplicate plan requires non-empty new_name",
                            false,
                        ));
                    }
                    if source_name.trim().to_lowercase() == new_name.trim().to_lowercase() {
                        return Err(make_error(
                            ErrorCodeV1::DuplicateDefinitionName,
                            corr,
                            FamilyFieldV1::SuppliedName,
                            "Duplicate plan new_name must differ case-insensitively from source_name",
                            false,
                        ));
                    }
                    if !self.consume_ids.is_empty() {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::ConsumeIds,
                            "Duplicate plan must have empty consume_ids",
                            false,
                        ));
                    }
                    if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::HistoryIntent,
                            "Duplicate plan requires ExistingSingleRecordOnApply",
                            false,
                        ));
                    }
                    1
                }
                FamilyPlanV1::PurgeUnused { purged_definitions } => {
                    if purged_definitions.is_empty() {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            corr,
                            FamilyFieldV1::Plan,
                            "PurgeUnused plan requires at least one purged definition",
                            false,
                        ));
                    }
                    if purged_definitions.len() > MAX_OUTPUT_INSTANCES {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Plan,
                            "PurgeUnused purged_definitions exceeds limit",
                            false,
                        ));
                    }
                    if !self.consume_ids.is_empty() {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::ConsumeIds,
                            "PurgeUnused plan must have empty consume_ids",
                            false,
                        ));
                    }
                    if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::HistoryIntent,
                            "PurgeUnused plan requires ExistingSingleRecordOnApply",
                            false,
                        ));
                    }
                    let mut seen = BTreeSet::new();
                    for (id, name) in purged_definitions {
                        if is_nil_id(*id) || !seen.insert(*id) {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Plan,
                                "PurgeUnused definition IDs must be nonnil and unique",
                                false,
                            ));
                        }
                        validate_text_field(name, &mut payload_bytes, corr, FamilyFieldV1::Plan)?;
                    }
                    purged_definitions.len()
                }
            };

            let total_records = checked_sum(
                &[operand_records, self.consume_ids.len(), family_records],
                corr,
                FamilyFieldV1::Plan,
            )?;
            if total_records > MAX_TOTAL_RECORDS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    format!("plan record count {total_records} exceeds limit {MAX_TOTAL_RECORDS}"),
                    false,
                ));
            }
            Ok(())
        }

        /// Verifies optimistic preconditions against the live document snapshot before host apply.
        pub fn verify_preconditions(
            &self,
            live_document_id: [u8; 16],
            live_revision: u64,
            live_definitions: &[BlockDefinitionFactV1],
            live_instances: &[BlockInstanceFactV1],
        ) -> Result<(), ErrorV1> {
            self.validate()?;
            let corr = Some(self.correlation);
            if is_nil_id(live_document_id) || live_document_id != self.correlation.document_id {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "live document_id at acknowledgement does not match plan document_id",
                    false,
                ));
            }
            if live_revision != self.correlation.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "stale document revision {} at acknowledgement; plan requires {}",
                        live_revision, self.correlation.document_revision
                    ),
                    false,
                ));
            }
            let computed = compute_snapshot(live_definitions, live_instances, corr)?;
            let live_inst_by_id: BTreeMap<ObjectIdV1, &BlockInstanceFactV1> = live_instances
                .iter()
                .map(|inst| (inst.operand.object_id, inst))
                .collect();
            for expected in &self.expected_operands {
                let Some(live_inst) = live_inst_by_id.get(&expected.object_id) else {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Operands,
                        "expected block instance vanished before acknowledgement",
                        false,
                    ));
                };
                if live_inst.operand.revision != expected.revision {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Operands,
                        "expected block instance revision changed before acknowledgement",
                        false,
                    ));
                }
            }

            match &self.family {
                FamilyPlanV1::SelectInstances {
                    definition_id,
                    instance_ids,
                    ..
                } => {
                    if !computed.definitions_by_id.contains_key(definition_id) {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            corr,
                            FamilyFieldV1::Definitions,
                            "target block definition vanished before acknowledgement",
                            false,
                        ));
                    }
                    for inst_id in instance_ids {
                        let Some(inst) = live_inst_by_id.get(inst_id) else {
                            return Err(make_error(
                                ErrorCodeV1::StaleRevision,
                                corr,
                                FamilyFieldV1::Instances,
                                "instance vanished before SelectInstances acknowledgement",
                                false,
                            ));
                        };
                        if inst.definition_id != *definition_id || !inst.visible || inst.locked {
                            return Err(make_error(
                                ErrorCodeV1::StaleRevision,
                                corr,
                                FamilyFieldV1::Instances,
                                "instance visibility/lock/definition changed before acknowledgement",
                                false,
                            ));
                        }
                    }
                }
                FamilyPlanV1::Insert { definition_id, .. } => {
                    if !computed.definitions_by_id.contains_key(definition_id) {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            corr,
                            FamilyFieldV1::Definitions,
                            "target block definition vanished before Insert acknowledgement",
                            false,
                        ));
                    }
                }
                FamilyPlanV1::Rename {
                    definition_id,
                    old_name,
                    new_name,
                } => {
                    let Some(def) = computed.definitions_by_id.get(definition_id) else {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            corr,
                            FamilyFieldV1::Definitions,
                            "target block definition vanished before Rename acknowledgement",
                            false,
                        ));
                    };
                    if def.name != *old_name {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::Definitions,
                            "block definition name changed before Rename acknowledgement",
                            false,
                        ));
                    }
                    let new_lower = new_name.trim().to_lowercase();
                    if computed.definitions_by_id.values().any(|other| {
                        other.definition_id != *definition_id
                            && other.name.trim().to_lowercase() == new_lower
                    }) {
                        return Err(make_error(
                            ErrorCodeV1::DuplicateDefinitionName,
                            corr,
                            FamilyFieldV1::SuppliedName,
                            format!(
                                "BlockManager: a block definition named '{}' already exists",
                                bounded_preview(new_name)
                            ),
                            false,
                        ));
                    }
                }
                FamilyPlanV1::DeleteDefinition {
                    definition_id,
                    deleted_instance_ids,
                    ..
                } => {
                    let Some(stats) = computed.stats_by_id.get(definition_id) else {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            corr,
                            FamilyFieldV1::Definitions,
                            "target block definition vanished before Delete acknowledgement",
                            false,
                        ));
                    };
                    if !stats.nested_in_parents.is_empty() {
                        let parent_names: Vec<&str> = stats
                            .nested_in_parents
                            .iter()
                            .map(|p| p.name.as_str())
                            .collect();
                        return Err(make_error(
                            ErrorCodeV1::DefinitionIsNested,
                            corr,
                            FamilyFieldV1::Definitions,
                            format!(
                                "BlockManager: cannot delete definition because it is nested inside: {}",
                                parent_names.join(", ")
                            ),
                            false,
                        ));
                    }
                    let live_for_def: BTreeSet<ObjectIdV1> = live_instances
                        .iter()
                        .filter(|inst| inst.definition_id == *definition_id)
                        .map(|inst| inst.operand.object_id)
                        .collect();
                    let planned_set: BTreeSet<ObjectIdV1> =
                        deleted_instance_ids.iter().copied().collect();
                    if live_for_def != planned_set {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::Instances,
                            "top-level instances changed before Delete acknowledgement",
                            false,
                        ));
                    }
                }
                FamilyPlanV1::Duplicate {
                    source_definition_id,
                    new_name,
                    ..
                } => {
                    if !computed
                        .definitions_by_id
                        .contains_key(source_definition_id)
                    {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            corr,
                            FamilyFieldV1::Definitions,
                            "source block definition vanished before Duplicate acknowledgement",
                            false,
                        ));
                    }
                    let new_lower = new_name.trim().to_lowercase();
                    if computed
                        .definitions_by_id
                        .values()
                        .any(|d| d.name.trim().to_lowercase() == new_lower)
                    {
                        return Err(make_error(
                            ErrorCodeV1::DuplicateDefinitionName,
                            corr,
                            FamilyFieldV1::SuppliedName,
                            format!(
                                "BlockManager: a block definition named '{}' already exists",
                                bounded_preview(new_name)
                            ),
                            false,
                        ));
                    }
                }
                FamilyPlanV1::PurgeUnused { purged_definitions } => {
                    let planned_ids: BTreeSet<DefinitionIdV1> =
                        purged_definitions.iter().map(|(id, _)| *id).collect();
                    let live_purgeable = compute_purgeable_definitions(
                        &computed.definitions_by_id,
                        &computed.stats_by_id,
                    );
                    let live_ids: BTreeSet<DefinitionIdV1> =
                        live_purgeable.iter().map(|(id, _)| *id).collect();
                    if planned_ids != live_ids {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::Definitions,
                            "purgeable unused definitions changed before acknowledgement",
                            false,
                        ));
                    }
                }
            }
            Ok(())
        }
    }

    #[derive(Clone, Debug)]
    struct PendingAction {
        request: ServiceRequestV1,
        action: PendingServiceAction,
    }

    #[derive(Clone, Debug)]
    enum PendingServiceAction {
        SelectInstances {
            definition_id: DefinitionIdV1,
        },
        Insert {
            definition_id: DefinitionIdV1,
        },
        Rename {
            definition_id: DefinitionIdV1,
            new_name: String,
        },
        Delete {
            definition_id: DefinitionIdV1,
        },
        Duplicate {
            source_definition_id: DefinitionIdV1,
            new_name: String,
        },
        PurgeUnused,
    }

    #[derive(Clone, Debug)]
    enum Phase {
        Panel,
        AwaitRenameName {
            definition_id: DefinitionIdV1,
        },
        AwaitDuplicateName {
            definition_id: DefinitionIdV1,
            suggested_name: String,
        },
        AwaitDeleteConfirm {
            definition_id: DefinitionIdV1,
        },
        AwaitPurgeConfirm {
            candidate_ids: Vec<DefinitionIdV1>,
            candidate_names: Vec<String>,
        },
        AwaitService(PendingAction),
        Closed,
    }

    /// Independent offline V1 command session for `BlockManager`.
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        definitions: Vec<BlockDefinitionFactV1>,
        top_level_instances: Vec<BlockInstanceFactV1>,
        query: BlockQueryV1,
        selected_definition: Option<DefinitionIdV1>,
        last_info: Option<DefinitionInfoV1>,
        phase: Phase,
    }

    impl Session {
        /// Validate the V1 initial snapshot and enter the `Panel` prompt.
        pub fn begin(input: InputV1) -> Result<(Self, StepV1), ErrorV1> {
            let corr = Some(input.correlation);
            if input.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported InputV1 schema_version {}; expected {}",
                        input.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            if input.correlation.session_id == 0 || is_nil_id(input.correlation.document_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "begin requires nonzero session_id and nonnil document_id",
                    false,
                ));
            }
            if input.correlation.request_id == 0 {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "begin request_id must be 1",
                    false,
                ));
            }
            if input.correlation.request_id != 1 {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "begin requires request_id 1, got {}",
                        input.correlation.request_id
                    ),
                    false,
                ));
            }
            if let Some(frame) = &input.frame {
                if !frame.is_finite() {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        corr,
                        FamilyFieldV1::Frame,
                        "input CPlane frame contains non-finite values",
                        false,
                    ));
                }
            }
            validate_operands(&input.operands, corr)?;
            let mut payload_bytes = 0usize;
            validate_text_field(
                &input.family.query.search,
                &mut payload_bytes,
                corr,
                FamilyFieldV1::Query,
            )?;

            let operand_records = count_operand_records(&input.operands, corr)?;
            let snapshot_records = count_snapshot_records(
                &input.family.definitions,
                &input.family.top_level_instances,
                corr,
            )?;
            let total_records = checked_sum(
                &[operand_records, snapshot_records],
                corr,
                FamilyFieldV1::Session,
            )?;
            if total_records > MAX_TOTAL_RECORDS {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Session,
                    format!("input record count {total_records} exceeds limit {MAX_TOTAL_RECORDS}"),
                    false,
                ));
            }

            if descriptor().validate().is_err() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Session,
                    "internal descriptor validation failed",
                    false,
                ));
            }

            let computed = compute_snapshot(
                &input.family.definitions,
                &input.family.top_level_instances,
                corr,
            )?;
            let view = build_view(&computed, &input.family.query);
            let selected_definition = view.rows.first().map(|r| r.definition_id);

            let session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                definitions: input.family.definitions,
                top_level_instances: input.family.top_level_instances,
                query: input.family.query,
                selected_definition,
                last_info: None,
                phase: Phase::Panel,
            };
            let prompt = session.build_prompt(&computed);
            let actions = session.current_actions();
            Ok((
                session,
                StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: input.correlation,
                    outcome: StepOutcomeV1::AwaitInput {
                        prompt,
                        diagnostic: None,
                        actions,
                    },
                },
            ))
        }

        /// Advance the session with one parsed user input or correlated service reply.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if matches!(self.phase, Phase::Closed) {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Session,
                    "BlockManager session is already complete",
                    false,
                ));
            }
            let corr = Some(event.correlation);
            if event.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    corr,
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported EventV1 schema_version {}; expected {}",
                        event.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_event_value(&event.value, corr)?;
            if event.correlation.session_id == 0 || is_nil_id(event.correlation.document_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "event correlation requires nonzero session_id and nonnil document_id",
                    false,
                ));
            }
            if event.correlation.session_id != self.session_id
                || event.correlation.document_id != self.document_id
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Correlation,
                    "event session_id or document_id does not match this session",
                    false,
                ));
            }
            if event.correlation.document_revision != self.document_revision {
                return Err(make_error(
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
            let expected_request_id = self.last_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Correlation,
                    "request_id counter overflow",
                    false,
                )
            })?;
            if event.correlation.request_id <= self.last_request_id {
                return Err(make_error(
                    ErrorCodeV1::DuplicateRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "duplicate or already-accepted request_id {} (watermark {})",
                        event.correlation.request_id, self.last_request_id
                    ),
                    false,
                ));
            }
            if event.correlation.request_id != expected_request_id {
                return Err(make_error(
                    ErrorCodeV1::OutOfOrderRequest,
                    corr,
                    FamilyFieldV1::Correlation,
                    format!(
                        "expected next request_id {}, got {}",
                        expected_request_id, event.correlation.request_id
                    ),
                    false,
                ));
            }

            match event.value {
                EventValueV1::ServiceReply(reply) => {
                    self.handle_service_reply(event.correlation, reply)
                }
                EventValueV1::Parsed(parsed) => self.handle_parsed_input(event.correlation, parsed),
            }
        }

        /// True once the session has reached a terminal state.
        pub fn is_closed(&self) -> bool {
            matches!(self.phase, Phase::Closed)
        }

        /// Immutable initial correlation at request 1.
        pub fn correlation(&self) -> CorrelationV1 {
            CorrelationV1 {
                session_id: self.session_id,
                request_id: 1,
                document_id: self.document_id,
                document_revision: self.document_revision,
            }
        }

        /// Last accepted request ID watermark.
        pub const fn last_accepted_request_id(&self) -> u64 {
            self.last_request_id
        }

        /// Outstanding service request if awaiting one.
        pub fn pending_service_request(&self) -> Option<&ServiceRequestV1> {
            match &self.phase {
                Phase::AwaitService(pending) => Some(&pending.request),
                _ => None,
            }
        }

        /// Current query state.
        pub const fn query(&self) -> &BlockQueryV1 {
            &self.query
        }

        /// Most recent `Info` inspection result, if any.
        pub const fn last_info(&self) -> Option<&DefinitionInfoV1> {
            self.last_info.as_ref()
        }

        fn last_correlation(&self) -> CorrelationV1 {
            CorrelationV1 {
                session_id: self.session_id,
                request_id: self.last_request_id,
                document_id: self.document_id,
                document_revision: self.document_revision,
            }
        }

        fn handle_parsed_input(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            if matches!(self.phase, Phase::AwaitService(_)) {
                return match parsed {
                    ParsedInputV1::Cancel => {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Cancelled,
                        })
                    }
                    _ => Err(make_error(
                        ErrorCodeV1::OutOfOrderRequest,
                        Some(correlation),
                        FamilyFieldV1::Input,
                        "BlockManager is awaiting service reply; only the reply or Cancel is accepted",
                        false,
                    )),
                };
            }

            if matches!(parsed, ParsedInputV1::Cancel) {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Closed;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::Cancelled,
                });
            }

            match self.phase.clone() {
                Phase::Panel => self.handle_panel_input(correlation, parsed),
                Phase::AwaitRenameName { definition_id } => {
                    self.handle_rename_name_input(correlation, definition_id, parsed)
                }
                Phase::AwaitDuplicateName {
                    definition_id,
                    suggested_name,
                } => self.handle_duplicate_name_input(
                    correlation,
                    definition_id,
                    suggested_name,
                    parsed,
                ),
                Phase::AwaitDeleteConfirm { definition_id } => {
                    self.handle_delete_confirm_input(correlation, definition_id, parsed)
                }
                Phase::AwaitPurgeConfirm {
                    candidate_ids,
                    candidate_names,
                } => self.handle_purge_confirm_input(
                    correlation,
                    candidate_ids,
                    candidate_names,
                    parsed,
                ),
                Phase::AwaitService(_) | Phase::Closed => Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(correlation),
                    FamilyFieldV1::Session,
                    "session is not awaiting input",
                    false,
                )),
            }
        }

        fn handle_panel_input(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            let computed = compute_snapshot(
                &self.definitions,
                &self.top_level_instances,
                Some(correlation),
            )?;
            match parsed {
                ParsedInputV1::Enter => {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    })
                }
                ParsedInputV1::SetSearch(search) => {
                    self.last_request_id = correlation.request_id;
                    self.query.search = search;
                    Ok(self.panel_step(correlation, &computed, None))
                }
                ParsedInputV1::SetShowUnused(show_unused) => {
                    self.last_request_id = correlation.request_id;
                    self.query.show_unused = show_unused;
                    Ok(self.panel_step(correlation, &computed, None))
                }
                ParsedInputV1::SetShowNestedMembers(show_nested_members) => {
                    self.last_request_id = correlation.request_id;
                    self.query.show_nested_members = show_nested_members;
                    Ok(self.panel_step(correlation, &computed, None))
                }
                ParsedInputV1::SelectRow(def_id) => {
                    self.last_request_id = correlation.request_id;
                    if !computed.definitions_by_id.contains_key(&def_id) {
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Refused {
                                error: make_error(
                                    ErrorCodeV1::DefinitionNotFound,
                                    Some(correlation),
                                    FamilyFieldV1::Definitions,
                                    "BlockManager: block definition not found",
                                    true,
                                ),
                                terminal: false,
                            },
                        });
                    }
                    self.selected_definition = Some(def_id);
                    Ok(self.panel_step(correlation, &computed, None))
                }
                ParsedInputV1::Action(action) => self.handle_action(correlation, &computed, action),
                ParsedInputV1::Text(_)
                | ParsedInputV1::Point(_)
                | ParsedInputV1::Scalar(_)
                | ParsedInputV1::Select(_)
                | ParsedInputV1::SuppliedName(_)
                | ParsedInputV1::Confirm(_) => {
                    self.last_request_id = correlation.request_id;
                    let err = make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::Input,
                        "BlockManager: choose an action, filter, or Cancel",
                        true,
                    );
                    Ok(self.panel_step(correlation, &computed, Some(err)))
                }
                ParsedInputV1::Cancel => {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    })
                }
            }
        }

        fn handle_action(
            &mut self,
            correlation: CorrelationV1,
            computed: &ComputedSnapshot,
            action: BlockActionV1,
        ) -> Result<StepV1, ErrorV1> {
            match action {
                BlockActionV1::Info { definition_id } => {
                    self.last_request_id = correlation.request_id;
                    let Some(info) = build_definition_info(computed, definition_id) else {
                        return Ok(refused_non_terminal(
                            correlation,
                            ErrorCodeV1::DefinitionNotFound,
                            FamilyFieldV1::Definitions,
                            "BlockManager: block definition not found",
                        ));
                    };
                    self.selected_definition = Some(definition_id);
                    self.last_info = Some(info);
                    Ok(self.panel_step(correlation, computed, None))
                }
                BlockActionV1::SelectInstances { definition_id } => {
                    if !computed.definitions_by_id.contains_key(&definition_id) {
                        self.last_request_id = correlation.request_id;
                        return Ok(refused_non_terminal(
                            correlation,
                            ErrorCodeV1::DefinitionNotFound,
                            FamilyFieldV1::Definitions,
                            "BlockManager: block definition not found",
                        ));
                    }
                    let selectable: Vec<ObjectIdV1> = self
                        .top_level_instances
                        .iter()
                        .filter(|inst| {
                            inst.definition_id == definition_id && inst.visible && !inst.locked
                        })
                        .map(|inst| inst.operand.object_id)
                        .collect();
                    if selectable.is_empty() {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::NoChange {
                                reason: FamilyNoChangeV1::NoSelectableInstances,
                            },
                        });
                    }
                    self.start_service(
                        correlation,
                        ServiceActionKindV1::SelectInstances,
                        Some(definition_id),
                        selectable,
                        Vec::new(),
                        PendingServiceAction::SelectInstances { definition_id },
                    )
                }
                BlockActionV1::Insert { definition_id } => {
                    if !computed.definitions_by_id.contains_key(&definition_id) {
                        self.last_request_id = correlation.request_id;
                        return Ok(refused_non_terminal(
                            correlation,
                            ErrorCodeV1::DefinitionNotFound,
                            FamilyFieldV1::Definitions,
                            "BlockManager: block definition not found",
                        ));
                    }
                    self.start_service(
                        correlation,
                        ServiceActionKindV1::Insert,
                        Some(definition_id),
                        Vec::new(),
                        Vec::new(),
                        PendingServiceAction::Insert { definition_id },
                    )
                }
                BlockActionV1::Rename {
                    definition_id,
                    new_name,
                } => {
                    if !computed.definitions_by_id.contains_key(&definition_id) {
                        self.last_request_id = correlation.request_id;
                        return Ok(refused_non_terminal(
                            correlation,
                            ErrorCodeV1::DefinitionNotFound,
                            FamilyFieldV1::Definitions,
                            "BlockManager: block definition not found",
                        ));
                    }
                    match new_name {
                        None => {
                            self.last_request_id = correlation.request_id;
                            self.selected_definition = Some(definition_id);
                            self.phase = Phase::AwaitRenameName { definition_id };
                            Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::AwaitInput {
                                    prompt: self.build_prompt(computed),
                                    diagnostic: None,
                                    actions: self.current_actions(),
                                },
                            })
                        }
                        Some(raw) => self.submit_rename(correlation, computed, definition_id, &raw),
                    }
                }
                BlockActionV1::Duplicate {
                    definition_id,
                    new_name,
                } => {
                    let Some(source) = computed.definitions_by_id.get(&definition_id) else {
                        self.last_request_id = correlation.request_id;
                        return Ok(refused_non_terminal(
                            correlation,
                            ErrorCodeV1::DefinitionNotFound,
                            FamilyFieldV1::Definitions,
                            "BlockManager: block definition not found",
                        ));
                    };
                    let existing_lower: BTreeSet<String> = computed
                        .definitions_by_id
                        .values()
                        .map(|d| d.name.trim().to_lowercase())
                        .collect();
                    let suggested = unique_duplicate_name(&source.name, &existing_lower);
                    match new_name {
                        None => {
                            self.last_request_id = correlation.request_id;
                            self.selected_definition = Some(definition_id);
                            self.phase = Phase::AwaitDuplicateName {
                                definition_id,
                                suggested_name: suggested,
                            };
                            Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::AwaitInput {
                                    prompt: self.build_prompt(computed),
                                    diagnostic: None,
                                    actions: self.current_actions(),
                                },
                            })
                        }
                        Some(raw) => {
                            self.submit_duplicate(correlation, computed, definition_id, &raw)
                        }
                    }
                }
                BlockActionV1::Delete { definition_id } => {
                    let Some(def) = computed.definitions_by_id.get(&definition_id) else {
                        self.last_request_id = correlation.request_id;
                        return Ok(refused_non_terminal(
                            correlation,
                            ErrorCodeV1::DefinitionNotFound,
                            FamilyFieldV1::Definitions,
                            "BlockManager: block definition not found",
                        ));
                    };
                    if let Some(stat) = computed.stats_by_id.get(&definition_id) {
                        if !stat.nested_in_parents.is_empty() {
                            self.last_request_id = correlation.request_id;
                            let parents: Vec<&str> = stat
                                .nested_in_parents
                                .iter()
                                .map(|p| p.name.as_str())
                                .collect();
                            return Ok(refused_non_terminal(
                                correlation,
                                ErrorCodeV1::DefinitionIsNested,
                                FamilyFieldV1::Definitions,
                                format!(
                                    "BlockManager: cannot delete '{}' because it is nested inside: {}",
                                    def.name,
                                    parents.join(", ")
                                ),
                            ));
                        }
                    }
                    self.last_request_id = correlation.request_id;
                    self.selected_definition = Some(definition_id);
                    self.phase = Phase::AwaitDeleteConfirm { definition_id };
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.build_prompt(computed),
                            diagnostic: None,
                            actions: self.current_actions(),
                        },
                    })
                }
                BlockActionV1::PurgeUnused => {
                    let purgeable = compute_purgeable_definitions(
                        &computed.definitions_by_id,
                        &computed.stats_by_id,
                    );
                    if purgeable.is_empty() {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::NoChange {
                                reason: FamilyNoChangeV1::NothingToPurge,
                            },
                        });
                    }
                    let candidate_ids = purgeable.iter().map(|(id, _)| *id).collect();
                    let candidate_names = purgeable.iter().map(|(_, n)| n.clone()).collect();
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::AwaitPurgeConfirm {
                        candidate_ids,
                        candidate_names,
                    };
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.build_prompt(computed),
                            diagnostic: None,
                            actions: self.current_actions(),
                        },
                    })
                }
            }
        }

        fn handle_rename_name_input(
            &mut self,
            correlation: CorrelationV1,
            definition_id: DefinitionIdV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            let computed = compute_snapshot(
                &self.definitions,
                &self.top_level_instances,
                Some(correlation),
            )?;
            match parsed {
                ParsedInputV1::Enter => {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    })
                }
                ParsedInputV1::SuppliedName(name) | ParsedInputV1::Text(name) => {
                    self.submit_rename(correlation, &computed, definition_id, &name)
                }
                _ => {
                    self.last_request_id = correlation.request_id;
                    let err = make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::SuppliedName,
                        "BlockManager: enter a new block definition name or Cancel",
                        true,
                    );
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.build_prompt(&computed),
                            diagnostic: Some(err),
                            actions: self.current_actions(),
                        },
                    })
                }
            }
        }

        fn handle_duplicate_name_input(
            &mut self,
            correlation: CorrelationV1,
            definition_id: DefinitionIdV1,
            suggested_name: String,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            let computed = compute_snapshot(
                &self.definitions,
                &self.top_level_instances,
                Some(correlation),
            )?;
            match parsed {
                ParsedInputV1::Enter => {
                    self.submit_duplicate(correlation, &computed, definition_id, &suggested_name)
                }
                ParsedInputV1::SuppliedName(name) | ParsedInputV1::Text(name) => {
                    let chosen = if strip(&name).is_empty() {
                        suggested_name
                    } else {
                        name
                    };
                    self.submit_duplicate(correlation, &computed, definition_id, &chosen)
                }
                _ => {
                    self.last_request_id = correlation.request_id;
                    let err = make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::SuppliedName,
                        "BlockManager: enter a duplicate name, press Enter for default, or Cancel",
                        true,
                    );
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.build_prompt(&computed),
                            diagnostic: Some(err),
                            actions: self.current_actions(),
                        },
                    })
                }
            }
        }

        fn handle_delete_confirm_input(
            &mut self,
            correlation: CorrelationV1,
            definition_id: DefinitionIdV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            let computed = compute_snapshot(
                &self.definitions,
                &self.top_level_instances,
                Some(correlation),
            )?;
            match parse_yes_no_default_no(&parsed) {
                Some(true) => {
                    let instance_ids: Vec<ObjectIdV1> = self
                        .top_level_instances
                        .iter()
                        .filter(|inst| inst.definition_id == definition_id)
                        .map(|inst| inst.operand.object_id)
                        .collect();
                    self.start_service(
                        correlation,
                        ServiceActionKindV1::Delete,
                        Some(definition_id),
                        instance_ids,
                        Vec::new(),
                        PendingServiceAction::Delete { definition_id },
                    )
                }
                Some(false) => {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Panel;
                    Ok(self.panel_step(correlation, &computed, None))
                }
                None => {
                    self.last_request_id = correlation.request_id;
                    let err = make_error(
                        ErrorCodeV1::InvalidConfirmation,
                        Some(correlation),
                        FamilyFieldV1::Confirmation,
                        "BlockManager: answer Yes or No",
                        true,
                    );
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.build_prompt(&computed),
                            diagnostic: Some(err),
                            actions: self.current_actions(),
                        },
                    })
                }
            }
        }

        fn handle_purge_confirm_input(
            &mut self,
            correlation: CorrelationV1,
            candidate_ids: Vec<DefinitionIdV1>,
            _candidate_names: Vec<String>,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            let computed = compute_snapshot(
                &self.definitions,
                &self.top_level_instances,
                Some(correlation),
            )?;
            match parse_yes_no_default_yes(&parsed) {
                Some(true) => self.start_service(
                    correlation,
                    ServiceActionKindV1::PurgeUnused,
                    None,
                    Vec::new(),
                    candidate_ids,
                    PendingServiceAction::PurgeUnused,
                ),
                Some(false) => {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Panel;
                    Ok(self.panel_step(correlation, &computed, None))
                }
                None => {
                    self.last_request_id = correlation.request_id;
                    let err = make_error(
                        ErrorCodeV1::InvalidConfirmation,
                        Some(correlation),
                        FamilyFieldV1::Confirmation,
                        "BlockManager: answer Yes or No",
                        true,
                    );
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.build_prompt(&computed),
                            diagnostic: Some(err),
                            actions: self.current_actions(),
                        },
                    })
                }
            }
        }

        fn submit_rename(
            &mut self,
            correlation: CorrelationV1,
            computed: &ComputedSnapshot,
            definition_id: DefinitionIdV1,
            raw_name: &str,
        ) -> Result<StepV1, ErrorV1> {
            let trimmed = strip(raw_name);
            if trimmed.is_empty() {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Panel;
                return Ok(refused_non_terminal(
                    correlation,
                    ErrorCodeV1::EmptyDefinitionName,
                    FamilyFieldV1::SuppliedName,
                    "BlockManager: block definition name cannot be empty",
                ));
            }
            let Some(current_def) = computed.definitions_by_id.get(&definition_id) else {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Panel;
                return Ok(refused_non_terminal(
                    correlation,
                    ErrorCodeV1::DefinitionNotFound,
                    FamilyFieldV1::Definitions,
                    "BlockManager: block definition not found",
                ));
            };
            let target_lower = trimmed.to_lowercase();
            if computed.definitions_by_id.values().any(|other| {
                other.definition_id != definition_id
                    && other.name.trim().to_lowercase() == target_lower
            }) {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Panel;
                return Ok(refused_non_terminal(
                    correlation,
                    ErrorCodeV1::DuplicateDefinitionName,
                    FamilyFieldV1::SuppliedName,
                    format!(
                        "BlockManager: a block definition named '{}' already exists",
                        bounded_preview(trimmed)
                    ),
                ));
            }
            if current_def.name == trimmed {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Closed;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::NoChange {
                        reason: FamilyNoChangeV1::NameUnchanged,
                    },
                });
            }
            self.start_service(
                correlation,
                ServiceActionKindV1::Rename,
                Some(definition_id),
                Vec::new(),
                Vec::new(),
                PendingServiceAction::Rename {
                    definition_id,
                    new_name: trimmed.to_string(),
                },
            )
        }

        fn submit_duplicate(
            &mut self,
            correlation: CorrelationV1,
            computed: &ComputedSnapshot,
            definition_id: DefinitionIdV1,
            raw_name: &str,
        ) -> Result<StepV1, ErrorV1> {
            let trimmed = strip(raw_name);
            if trimmed.is_empty() {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Panel;
                return Ok(refused_non_terminal(
                    correlation,
                    ErrorCodeV1::EmptyDefinitionName,
                    FamilyFieldV1::SuppliedName,
                    "BlockManager: duplicate block definition name cannot be empty",
                ));
            }
            if !computed.definitions_by_id.contains_key(&definition_id) {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Panel;
                return Ok(refused_non_terminal(
                    correlation,
                    ErrorCodeV1::DefinitionNotFound,
                    FamilyFieldV1::Definitions,
                    "BlockManager: block definition not found",
                ));
            }
            let target_lower = trimmed.to_lowercase();
            if computed
                .definitions_by_id
                .values()
                .any(|other| other.name.trim().to_lowercase() == target_lower)
            {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Panel;
                return Ok(refused_non_terminal(
                    correlation,
                    ErrorCodeV1::DuplicateDefinitionName,
                    FamilyFieldV1::SuppliedName,
                    format!(
                        "BlockManager: a block definition named '{}' already exists",
                        bounded_preview(trimmed)
                    ),
                ));
            }
            self.start_service(
                correlation,
                ServiceActionKindV1::Duplicate,
                Some(definition_id),
                Vec::new(),
                Vec::new(),
                PendingServiceAction::Duplicate {
                    source_definition_id: definition_id,
                    new_name: trimmed.to_string(),
                },
            )
        }

        fn start_service(
            &mut self,
            correlation: CorrelationV1,
            kind_action: ServiceActionKindV1,
            target_definition_id: Option<DefinitionIdV1>,
            target_instance_ids: Vec<ObjectIdV1>,
            purged_definition_ids: Vec<DefinitionIdV1>,
            pending_action: PendingServiceAction,
        ) -> Result<StepV1, ErrorV1> {
            let service_request_id = self.next_service_request_id;
            self.next_service_request_id = service_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(correlation),
                    FamilyFieldV1::Session,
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
                    kind: FamilyServiceKindV1::ResolveBlockAction,
                },
                request: FamilyServiceRequestV1::ResolveBlockAction {
                    action: kind_action,
                    target_definition_id,
                    target_instance_ids,
                    purged_definition_ids,
                },
            };
            self.last_request_id = correlation.request_id;
            self.phase = Phase::AwaitService(PendingAction {
                request: request.clone(),
                action: pending_action,
            });
            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitService { request },
            })
        }

        fn handle_service_reply(
            &mut self,
            correlation: CorrelationV1,
            reply: ServiceReplyV1,
        ) -> Result<StepV1, ErrorV1> {
            let pending = match &self.phase {
                Phase::AwaitService(p) => p.clone(),
                _ => {
                    return Err(make_error(
                        ErrorCodeV1::UnexpectedService,
                        Some(correlation),
                        FamilyFieldV1::ServiceReply,
                        "BlockManager: no service request is pending",
                        false,
                    ));
                }
            };
            if reply.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(correlation),
                    FamilyFieldV1::SchemaVersion,
                    "BlockManager: unsupported service reply schema_version",
                    false,
                ));
            }
            if reply.correlation.session_id != pending.request.correlation.session_id
                || reply.correlation.document_id != pending.request.correlation.document_id
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "BlockManager: service reply session_id or document_id mismatch",
                    false,
                ));
            }
            if reply.correlation.base_revision != pending.request.correlation.base_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "BlockManager: service reply base_revision is stale",
                    false,
                ));
            }
            if reply.correlation.service_request_id
                != pending.request.correlation.service_request_id
            {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "BlockManager: service_request_id mismatch",
                    false,
                ));
            }
            if reply.correlation.kind != pending.request.correlation.kind {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "BlockManager: service reply kind mismatch",
                    false,
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal { error } => {
                    if error.schema_version != SCHEMA_VERSION_V1 {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedVersion,
                            Some(correlation),
                            FamilyFieldV1::ServiceReply,
                            "BlockManager: refusal error schema_version mismatch",
                            false,
                        ));
                    }
                    if error.diagnostic.len() > MAX_TEXT_FIELD_BYTES {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::ServiceReply,
                            "BlockManager: refusal error diagnostic exceeds text limit",
                            false,
                        ));
                    }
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
                FamilyServiceResultV1::BlockStateVerified {
                    definitions,
                    top_level_instances,
                } => {
                    let live =
                        compute_snapshot(&definitions, &top_level_instances, Some(correlation))?;
                    let plan_or_no_change =
                        self.build_plan(correlation, &pending.action, &live, &top_level_instances)?;
                    match plan_or_no_change {
                        Ok(plan) => {
                            plan.validate()?;
                            self.last_request_id = correlation.request_id;
                            self.phase = Phase::Closed;
                            Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::Ready { plan },
                            })
                        }
                        Err(no_change) => {
                            self.last_request_id = correlation.request_id;
                            self.phase = Phase::Closed;
                            Ok(StepV1 {
                                schema_version: SCHEMA_VERSION_V1,
                                correlation,
                                outcome: StepOutcomeV1::NoChange { reason: no_change },
                            })
                        }
                    }
                }
            }
        }

        fn build_plan(
            &self,
            correlation: CorrelationV1,
            action: &PendingServiceAction,
            live: &ComputedSnapshot,
            live_instances: &[BlockInstanceFactV1],
        ) -> Result<Result<PlanV1, FamilyNoChangeV1>, ErrorV1> {
            let plan = match action {
                PendingServiceAction::SelectInstances { definition_id } => {
                    let Some(def) = live.definitions_by_id.get(definition_id) else {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            Some(correlation),
                            FamilyFieldV1::Definitions,
                            "BlockManager: target block definition no longer exists",
                            false,
                        ));
                    };
                    let mut operands = Vec::new();
                    let mut instance_ids = Vec::new();
                    let mut skipped_hidden = 0usize;
                    let mut skipped_locked = 0usize;
                    for inst in live_instances {
                        if inst.definition_id != *definition_id {
                            continue;
                        }
                        if !inst.visible {
                            skipped_hidden = skipped_hidden.saturating_add(1);
                            continue;
                        }
                        if inst.locked {
                            skipped_locked = skipped_locked.saturating_add(1);
                            continue;
                        }
                        operands.push(inst.operand);
                        instance_ids.push(inst.operand.object_id);
                    }
                    if instance_ids.is_empty() {
                        return Ok(Err(FamilyNoChangeV1::NoSelectableInstances));
                    }
                    PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands: operands,
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::NoNewRecord,
                        family: FamilyPlanV1::SelectInstances {
                            definition_id: *definition_id,
                            definition_name: def.name.clone(),
                            instance_ids,
                            skipped_hidden,
                            skipped_locked,
                        },
                    }
                }
                PendingServiceAction::Insert { definition_id } => {
                    let Some(def) = live.definitions_by_id.get(definition_id) else {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            Some(correlation),
                            FamilyFieldV1::Definitions,
                            "BlockManager: target block definition no longer exists",
                            false,
                        ));
                    };
                    PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands: Vec::new(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::NoNewRecord,
                        family: FamilyPlanV1::Insert {
                            definition_id: *definition_id,
                            definition_name: def.name.clone(),
                        },
                    }
                }
                PendingServiceAction::Rename {
                    definition_id,
                    new_name,
                } => {
                    let Some(def) = live.definitions_by_id.get(definition_id) else {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            Some(correlation),
                            FamilyFieldV1::Definitions,
                            "BlockManager: target block definition no longer exists",
                            false,
                        ));
                    };
                    let new_lower = new_name.trim().to_lowercase();
                    if live.definitions_by_id.values().any(|other| {
                        other.definition_id != *definition_id
                            && other.name.trim().to_lowercase() == new_lower
                    }) {
                        return Err(make_error(
                            ErrorCodeV1::DuplicateDefinitionName,
                            Some(correlation),
                            FamilyFieldV1::SuppliedName,
                            format!(
                                "BlockManager: a block definition named '{}' already exists",
                                bounded_preview(new_name)
                            ),
                            false,
                        ));
                    }
                    if def.name == *new_name {
                        return Ok(Err(FamilyNoChangeV1::NameUnchanged));
                    }
                    PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands: Vec::new(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::Rename {
                            definition_id: *definition_id,
                            old_name: def.name.clone(),
                            new_name: new_name.clone(),
                        },
                    }
                }
                PendingServiceAction::Delete { definition_id } => {
                    let Some(def) = live.definitions_by_id.get(definition_id) else {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            Some(correlation),
                            FamilyFieldV1::Definitions,
                            "BlockManager: target block definition no longer exists",
                            false,
                        ));
                    };
                    if let Some(stat) = live.stats_by_id.get(definition_id) {
                        if !stat.nested_in_parents.is_empty() {
                            let parents: Vec<&str> = stat
                                .nested_in_parents
                                .iter()
                                .map(|p| p.name.as_str())
                                .collect();
                            return Err(make_error(
                                ErrorCodeV1::DefinitionIsNested,
                                Some(correlation),
                                FamilyFieldV1::Definitions,
                                format!(
                                    "BlockManager: cannot delete '{}' because it is nested inside: {}",
                                    def.name,
                                    parents.join(", ")
                                ),
                                false,
                            ));
                        }
                    }
                    let mut operands = Vec::new();
                    let mut deleted_ids = Vec::new();
                    for inst in live_instances {
                        if inst.definition_id == *definition_id {
                            operands.push(inst.operand);
                            deleted_ids.push(inst.operand.object_id);
                        }
                    }
                    PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands: operands,
                        consume_ids: deleted_ids.clone(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::DeleteDefinition {
                            definition_id: *definition_id,
                            definition_name: def.name.clone(),
                            deleted_instance_ids: deleted_ids,
                        },
                    }
                }
                PendingServiceAction::Duplicate {
                    source_definition_id,
                    new_name,
                } => {
                    let Some(def) = live.definitions_by_id.get(source_definition_id) else {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            Some(correlation),
                            FamilyFieldV1::Definitions,
                            "BlockManager: source block definition no longer exists",
                            false,
                        ));
                    };
                    let new_lower = new_name.trim().to_lowercase();
                    if live
                        .definitions_by_id
                        .values()
                        .any(|other| other.name.trim().to_lowercase() == new_lower)
                    {
                        return Err(make_error(
                            ErrorCodeV1::DuplicateDefinitionName,
                            Some(correlation),
                            FamilyFieldV1::SuppliedName,
                            format!(
                                "BlockManager: a block definition named '{}' already exists",
                                bounded_preview(new_name)
                            ),
                            false,
                        ));
                    }
                    PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands: Vec::new(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::Duplicate {
                            source_definition_id: *source_definition_id,
                            source_name: def.name.clone(),
                            new_name: new_name.clone(),
                        },
                    }
                }
                PendingServiceAction::PurgeUnused => {
                    let purgeable =
                        compute_purgeable_definitions(&live.definitions_by_id, &live.stats_by_id);
                    if purgeable.is_empty() {
                        return Ok(Err(FamilyNoChangeV1::NothingToPurge));
                    }
                    PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands: Vec::new(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::PurgeUnused {
                            purged_definitions: purgeable,
                        },
                    }
                }
            };
            Ok(Ok(plan))
        }

        fn panel_step(
            &self,
            correlation: CorrelationV1,
            computed: &ComputedSnapshot,
            diagnostic: Option<ErrorV1>,
        ) -> StepV1 {
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: self.build_prompt(computed),
                    diagnostic,
                    actions: self.current_actions(),
                },
            }
        }

        fn build_prompt(&self, computed: &ComputedSnapshot) -> FamilyPromptV1 {
            let view = build_view(computed, &self.query);
            match &self.phase {
                Phase::Panel | Phase::AwaitService(_) | Phase::Closed => FamilyPromptV1 {
                    stage: BlockPromptStageV1::Panel,
                    prompt: PANEL_PROMPT.to_string(),
                    view,
                    selected_definition: self.selected_definition,
                    target_definition: None,
                    last_info: self.last_info.clone(),
                    suggested_name: None,
                    pending_purge_names: Vec::new(),
                },
                Phase::AwaitRenameName { definition_id } => FamilyPromptV1 {
                    stage: BlockPromptStageV1::AwaitRenameName,
                    prompt: RENAME_NAME_PROMPT.to_string(),
                    view,
                    selected_definition: self.selected_definition,
                    target_definition: Some(*definition_id),
                    last_info: self.last_info.clone(),
                    suggested_name: None,
                    pending_purge_names: Vec::new(),
                },
                Phase::AwaitDuplicateName {
                    definition_id,
                    suggested_name,
                } => FamilyPromptV1 {
                    stage: BlockPromptStageV1::AwaitDuplicateName,
                    prompt: DUPLICATE_NAME_PROMPT.to_string(),
                    view,
                    selected_definition: self.selected_definition,
                    target_definition: Some(*definition_id),
                    last_info: self.last_info.clone(),
                    suggested_name: Some(suggested_name.clone()),
                    pending_purge_names: Vec::new(),
                },
                Phase::AwaitDeleteConfirm { definition_id } => FamilyPromptV1 {
                    stage: BlockPromptStageV1::AwaitDeleteConfirm,
                    prompt: CONFIRM_DELETE_PROMPT.to_string(),
                    view,
                    selected_definition: self.selected_definition,
                    target_definition: Some(*definition_id),
                    last_info: self.last_info.clone(),
                    suggested_name: None,
                    pending_purge_names: Vec::new(),
                },
                Phase::AwaitPurgeConfirm {
                    candidate_ids: _,
                    candidate_names,
                } => FamilyPromptV1 {
                    stage: BlockPromptStageV1::AwaitPurgeConfirm,
                    prompt: CONFIRM_PURGE_PROMPT.to_string(),
                    view,
                    selected_definition: self.selected_definition,
                    target_definition: None,
                    last_info: self.last_info.clone(),
                    suggested_name: None,
                    pending_purge_names: candidate_names.clone(),
                },
            }
        }

        fn current_actions(&self) -> Vec<ActionV1> {
            match &self.phase {
                Phase::Panel => vec![
                    ActionV1::SelectInstances,
                    ActionV1::Insert,
                    ActionV1::Rename,
                    ActionV1::Delete,
                    ActionV1::Duplicate,
                    ActionV1::Info,
                    ActionV1::PurgeUnused,
                    ActionV1::SetSearch,
                    ActionV1::ToggleShowUnused,
                    ActionV1::ToggleShowNestedMembers,
                    ActionV1::Cancel,
                ],
                Phase::AwaitRenameName { .. }
                | Phase::AwaitDuplicateName { .. }
                | Phase::AwaitDeleteConfirm { .. }
                | Phase::AwaitPurgeConfirm { .. } => vec![ActionV1::Confirm, ActionV1::Cancel],
                Phase::AwaitService(_) | Phase::Closed => Vec::new(),
            }
        }
    }

    struct DefinitionStats {
        top_level_instances: usize,
        nested_instances: usize,
        total_instances: usize,
        nested_members: Vec<NestedMemberUsageV1>,
        nested_in_parents: Vec<NestedParentUsageV1>,
    }

    struct ComputedSnapshot {
        definitions_by_id: BTreeMap<DefinitionIdV1, BlockDefinitionFactV1>,
        stats_by_id: BTreeMap<DefinitionIdV1, DefinitionStats>,
    }

    fn compute_snapshot(
        definitions: &[BlockDefinitionFactV1],
        instances: &[BlockInstanceFactV1],
        corr: Option<CorrelationV1>,
    ) -> Result<ComputedSnapshot, ErrorV1> {
        let mut payload_bytes = 0usize;
        let mut definitions_by_id: BTreeMap<DefinitionIdV1, BlockDefinitionFactV1> =
            BTreeMap::new();
        let mut seen_names: BTreeSet<String> = BTreeSet::new();

        for def in definitions {
            if is_nil_id(def.definition_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Definitions,
                    "block definition_id must not be nil",
                    false,
                ));
            }
            validate_text_field(
                &def.name,
                &mut payload_bytes,
                corr,
                FamilyFieldV1::Definitions,
            )?;
            validate_text_field(
                &def.description,
                &mut payload_bytes,
                corr,
                FamilyFieldV1::Definitions,
            )?;
            validate_text_field(
                &def.url,
                &mut payload_bytes,
                corr,
                FamilyFieldV1::Definitions,
            )?;

            let trimmed = strip(&def.name);
            if trimmed.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::EmptyDefinitionName,
                    corr,
                    FamilyFieldV1::Definitions,
                    "block definition name must not be empty",
                    false,
                ));
            }
            let lower = trimmed.to_lowercase();
            if !seen_names.insert(lower) {
                return Err(make_error(
                    ErrorCodeV1::DuplicateDefinitionName,
                    corr,
                    FamilyFieldV1::Definitions,
                    format!(
                        "duplicate block definition name '{}'",
                        bounded_preview(trimmed)
                    ),
                    false,
                ));
            }
            if definitions_by_id.contains_key(&def.definition_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Definitions,
                    "duplicate block definition_id in snapshot",
                    false,
                ));
            }
            for member in &def.members {
                if is_nil_id(member.object_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Definitions,
                        "block member object_id must not be nil",
                        false,
                    ));
                }
                validate_text_field(
                    &member.layer,
                    &mut payload_bytes,
                    corr,
                    FamilyFieldV1::Definitions,
                )?;
                validate_text_field(
                    &member.name,
                    &mut payload_bytes,
                    corr,
                    FamilyFieldV1::Definitions,
                )?;
            }
            let mut stored = def.clone();
            stored.name = trimmed.to_string();
            definitions_by_id.insert(stored.definition_id, stored);
        }

        let mut seen_instance_ids: BTreeSet<ObjectIdV1> = BTreeSet::new();
        let mut top_level_counts: BTreeMap<DefinitionIdV1, usize> = BTreeMap::new();
        for inst in instances {
            if is_nil_id(inst.operand.object_id) || is_nil_id(inst.definition_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Instances,
                    "block instance ID and definition_id must not be nil",
                    false,
                ));
            }
            if inst.operand.component.is_some() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Instances,
                    "block instances cannot reference sub-object components",
                    false,
                ));
            }
            if !seen_instance_ids.insert(inst.operand.object_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Instances,
                    "duplicate block instance object_id in snapshot",
                    false,
                ));
            }
            if !definitions_by_id.contains_key(&inst.definition_id) {
                return Err(make_error(
                    ErrorCodeV1::DefinitionNotFound,
                    corr,
                    FamilyFieldV1::Instances,
                    "block instance references unknown definition_id",
                    false,
                ));
            }
            let entry = top_level_counts.entry(inst.definition_id).or_insert(0);
            *entry = entry.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Instances,
                    "top-level instance count overflow",
                    false,
                )
            })?;
        }

        let mut children_by_parent: BTreeMap<DefinitionIdV1, BTreeMap<DefinitionIdV1, usize>> =
            BTreeMap::new();
        let mut parents_by_child: BTreeMap<DefinitionIdV1, BTreeMap<DefinitionIdV1, usize>> =
            BTreeMap::new();
        for (&parent_id, def) in &definitions_by_id {
            let mut children: BTreeMap<DefinitionIdV1, usize> = BTreeMap::new();
            for member in &def.members {
                if let BlockMemberKindV1::NestedDefinition(child_id) = member.kind {
                    if !definitions_by_id.contains_key(&child_id) {
                        return Err(make_error(
                            ErrorCodeV1::MissingNestedDefinition,
                            corr,
                            FamilyFieldV1::Definitions,
                            "nested block definition is missing from snapshot",
                            false,
                        ));
                    }
                    let c_entry = children.entry(child_id).or_insert(0);
                    *c_entry = c_entry.checked_add(1).ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Definitions,
                            "nested child count overflow",
                            false,
                        )
                    })?;
                    let p_entry = parents_by_child
                        .entry(child_id)
                        .or_default()
                        .entry(parent_id)
                        .or_insert(0);
                    *p_entry = p_entry.checked_add(1).ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Definitions,
                            "nested parent count overflow",
                            false,
                        )
                    })?;
                }
            }
            children_by_parent.insert(parent_id, children);
        }

        let topo_order =
            topological_sort_definitions(&definitions_by_id, &children_by_parent, corr)?;

        let mut nested_counts: BTreeMap<DefinitionIdV1, usize> = BTreeMap::new();
        let mut total_counts: BTreeMap<DefinitionIdV1, usize> = BTreeMap::new();
        for &def_id in definitions_by_id.keys() {
            let top = top_level_counts.get(&def_id).copied().unwrap_or(0);
            nested_counts.insert(def_id, 0);
            total_counts.insert(def_id, top);
        }

        for parent_id in topo_order {
            let parent_total = total_counts.get(&parent_id).copied().unwrap_or(0);
            if let Some(children) = children_by_parent.get(&parent_id) {
                for (&child_id, &mult) in children {
                    let added = parent_total.checked_mul(mult).ok_or_else(|| {
                        make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Definitions,
                            "expanded nested instance count overflow",
                            false,
                        )
                    })?;
                    let next_nested = nested_counts
                        .get(&child_id)
                        .copied()
                        .unwrap_or(0)
                        .checked_add(added)
                        .ok_or_else(|| {
                            make_error(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::Definitions,
                                "expanded nested instance count overflow",
                                false,
                            )
                        })?;
                    nested_counts.insert(child_id, next_nested);
                    let next_total = total_counts
                        .get(&child_id)
                        .copied()
                        .unwrap_or(0)
                        .checked_add(added)
                        .ok_or_else(|| {
                            make_error(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::Definitions,
                                "total instance count overflow",
                                false,
                            )
                        })?;
                    total_counts.insert(child_id, next_total);
                }
            }
        }

        let mut stats_by_id = BTreeMap::new();
        for &def_id in definitions_by_id.keys() {
            let top_level_instances = top_level_counts.get(&def_id).copied().unwrap_or(0);
            let nested_instances = nested_counts.get(&def_id).copied().unwrap_or(0);
            let total_instances = total_counts.get(&def_id).copied().unwrap_or(0);

            let mut nested_members = Vec::new();
            if let Some(children) = children_by_parent.get(&def_id) {
                for (&child_id, &count) in children {
                    let name = definitions_by_id
                        .get(&child_id)
                        .map(|d| d.name.clone())
                        .unwrap_or_default();
                    nested_members.push(NestedMemberUsageV1 {
                        definition_id: child_id,
                        name,
                        count,
                    });
                }
                nested_members.sort_by(|a, b| {
                    natural_cmp(&a.name, &b.name)
                        .then_with(|| a.definition_id.cmp(&b.definition_id))
                });
            }

            let mut nested_in_parents = Vec::new();
            if let Some(parents) = parents_by_child.get(&def_id) {
                for (&parent_id, &occurrences_in_parent) in parents {
                    let name = definitions_by_id
                        .get(&parent_id)
                        .map(|d| d.name.clone())
                        .unwrap_or_default();
                    nested_in_parents.push(NestedParentUsageV1 {
                        definition_id: parent_id,
                        name,
                        occurrences_in_parent,
                    });
                }
                nested_in_parents.sort_by(|a, b| {
                    natural_cmp(&a.name, &b.name)
                        .then_with(|| a.definition_id.cmp(&b.definition_id))
                });
            }

            stats_by_id.insert(
                def_id,
                DefinitionStats {
                    top_level_instances,
                    nested_instances,
                    total_instances,
                    nested_members,
                    nested_in_parents,
                },
            );
        }

        Ok(ComputedSnapshot {
            definitions_by_id,
            stats_by_id,
        })
    }

    fn build_view(computed: &ComputedSnapshot, query: &BlockQueryV1) -> BlockManagerViewV1 {
        let mut rows = Vec::new();
        for (&def_id, def) in &computed.definitions_by_id {
            let Some(stat) = computed.stats_by_id.get(&def_id) else {
                continue;
            };
            let is_unused = stat.total_instances == 0;
            if !query.show_unused && is_unused {
                continue;
            }
            let is_nested_only =
                stat.top_level_instances == 0 && !stat.nested_in_parents.is_empty();
            if !query.show_nested_members && is_nested_only {
                continue;
            }
            if !query.search.is_empty()
                && !wildcard_match_case_insensitive(&query.search, &def.name)
            {
                continue;
            }
            let nested_members = if query.show_nested_members {
                stat.nested_members.clone()
            } else {
                Vec::new()
            };
            rows.push(BlockRowV1 {
                definition_id: def_id,
                name: def.name.clone(),
                top_level_instances: stat.top_level_instances,
                nested_instances: stat.nested_instances,
                total_instances: stat.total_instances,
                member_count: def.members.len(),
                is_unused,
                is_nested_in_other: !stat.nested_in_parents.is_empty(),
                nested_members,
            });
        }
        rows.sort_by(|a, b| {
            natural_cmp(&a.name, &b.name).then_with(|| a.definition_id.cmp(&b.definition_id))
        });
        BlockManagerViewV1 {
            query: query.clone(),
            rows,
            total_definitions: computed.definitions_by_id.len(),
        }
    }

    fn build_definition_info(
        computed: &ComputedSnapshot,
        definition_id: DefinitionIdV1,
    ) -> Option<DefinitionInfoV1> {
        let def = computed.definitions_by_id.get(&definition_id)?;
        let stat = computed.stats_by_id.get(&definition_id)?;
        let mut geometry_member_count = 0usize;
        let mut nested_member_count = 0usize;
        let mut member_breakdown = BTreeMap::new();
        for member in &def.members {
            let label = match member.kind {
                BlockMemberKindV1::Geometry(kind) => {
                    geometry_member_count = geometry_member_count.saturating_add(1);
                    kind.label().to_string()
                }
                BlockMemberKindV1::NestedDefinition(child_id) => {
                    nested_member_count = nested_member_count.saturating_add(1);
                    let child_name = computed
                        .definitions_by_id
                        .get(&child_id)
                        .map(|d| d.name.as_str())
                        .unwrap_or("Unknown");
                    format!("NestedBlock ({child_name})")
                }
            };
            let entry = member_breakdown.entry(label).or_insert(0usize);
            *entry = entry.saturating_add(1);
        }
        Some(DefinitionInfoV1 {
            definition_id: def.definition_id,
            name: def.name.clone(),
            description: def.description.clone(),
            url: def.url.clone(),
            top_level_instances: stat.top_level_instances,
            nested_instances: stat.nested_instances,
            total_instances: stat.total_instances,
            member_count: def.members.len(),
            geometry_member_count,
            nested_member_count,
            member_breakdown,
            nested_members: stat.nested_members.clone(),
            nested_in_parents: stat.nested_in_parents.clone(),
            is_unused: stat.total_instances == 0,
        })
    }

    fn compute_purgeable_definitions(
        definitions_by_id: &BTreeMap<DefinitionIdV1, BlockDefinitionFactV1>,
        stats_by_id: &BTreeMap<DefinitionIdV1, DefinitionStats>,
    ) -> Vec<(DefinitionIdV1, String)> {
        let mut remaining_unused: BTreeSet<DefinitionIdV1> = stats_by_id
            .iter()
            .filter_map(|(id, stat)| (stat.total_instances == 0).then_some(*id))
            .collect();
        if remaining_unused.is_empty() {
            return Vec::new();
        }
        let mut active_defs: BTreeSet<DefinitionIdV1> = definitions_by_id.keys().copied().collect();
        let mut to_purge = Vec::new();
        loop {
            let mut nested_children = BTreeSet::new();
            for def_id in &active_defs {
                if let Some(def) = definitions_by_id.get(def_id) {
                    for member in &def.members {
                        if let BlockMemberKindV1::NestedDefinition(child_id) = member.kind {
                            nested_children.insert(child_id);
                        }
                    }
                }
            }
            let mut pass_removed = Vec::new();
            for &def_id in &remaining_unused {
                if !nested_children.contains(&def_id) {
                    pass_removed.push(def_id);
                }
            }
            if pass_removed.is_empty() {
                break;
            }
            for def_id in pass_removed {
                remaining_unused.remove(&def_id);
                active_defs.remove(&def_id);
                if let Some(def) = definitions_by_id.get(&def_id) {
                    to_purge.push((def_id, def.name.clone()));
                }
            }
        }
        to_purge.sort_by(|a, b| natural_cmp(&a.1, &b.1).then_with(|| a.0.cmp(&b.0)));
        to_purge
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum VisitState {
        Visiting,
        Visited,
    }

    fn topological_sort_definitions(
        definitions: &BTreeMap<DefinitionIdV1, BlockDefinitionFactV1>,
        children_by_parent: &BTreeMap<DefinitionIdV1, BTreeMap<DefinitionIdV1, usize>>,
        corr: Option<CorrelationV1>,
    ) -> Result<Vec<DefinitionIdV1>, ErrorV1> {
        let mut state: BTreeMap<DefinitionIdV1, VisitState> = BTreeMap::new();
        let mut post_order: Vec<DefinitionIdV1> = Vec::with_capacity(definitions.len());

        for &start_id in definitions.keys() {
            if state.contains_key(&start_id) {
                continue;
            }
            let mut stack: Vec<(DefinitionIdV1, usize, Vec<DefinitionIdV1>)> = Vec::new();
            let mut active_path: Vec<DefinitionIdV1> = Vec::new();
            state.insert(start_id, VisitState::Visiting);
            active_path.push(start_id);
            let initial_children: Vec<DefinitionIdV1> = children_by_parent
                .get(&start_id)
                .map(|m| m.keys().copied().collect())
                .unwrap_or_default();
            stack.push((start_id, 0, initial_children));

            while !stack.is_empty() {
                if stack.len() > MAX_NESTING_DEPTH {
                    return Err(make_error(
                        ErrorCodeV1::CyclicNesting,
                        corr,
                        FamilyFieldV1::Definitions,
                        "BlockManager: block nesting depth exceeds limit",
                        false,
                    ));
                }
                let next_child = {
                    let Some(top) = stack.last_mut() else {
                        break;
                    };
                    let child = top.2.get(top.1).copied();
                    if child.is_some() {
                        top.1 += 1;
                    }
                    child
                };
                if let Some(child_id) = next_child {
                    match state.get(&child_id).copied() {
                        Some(VisitState::Visiting) => {
                            return Err(make_error(
                                ErrorCodeV1::CyclicNesting,
                                corr,
                                FamilyFieldV1::Definitions,
                                "BlockManager: cyclic block nesting detected",
                                false,
                            ));
                        }
                        Some(VisitState::Visited) => {}
                        None => {
                            state.insert(child_id, VisitState::Visiting);
                            active_path.push(child_id);
                            let next_children: Vec<DefinitionIdV1> = children_by_parent
                                .get(&child_id)
                                .map(|m| m.keys().copied().collect())
                                .unwrap_or_default();
                            stack.push((child_id, 0, next_children));
                        }
                    }
                } else if let Some((finished_id, _, _)) = stack.pop() {
                    active_path.pop();
                    state.insert(finished_id, VisitState::Visited);
                    post_order.push(finished_id);
                }
            }
        }

        post_order.reverse();
        Ok(post_order)
    }

    fn truncate_utf8_prefix(text: &str, max_bytes: usize) -> &str {
        if text.len() <= max_bytes {
            return text;
        }
        let mut end = 0usize;
        for (idx, ch) in text.char_indices() {
            let next = idx + ch.len_utf8();
            if next > max_bytes {
                break;
            }
            end = next;
        }
        text.get(..end).unwrap_or("")
    }

    fn unique_duplicate_name(base_name: &str, existing_lower: &BTreeSet<String>) -> String {
        let trimmed = strip(base_name);
        let copy_suffix = " Copy";
        let max_base = MAX_TEXT_FIELD_BYTES.saturating_sub(copy_suffix.len());
        let prefix = strip(truncate_utf8_prefix(trimmed, max_base));
        let candidate = if prefix.is_empty() {
            "Copy".to_string()
        } else {
            format!("{prefix}{copy_suffix}")
        };
        if !existing_lower.contains(&candidate.to_lowercase()) {
            return candidate;
        }
        let mut suffix = 2usize;
        loop {
            let numbered_suffix = format!(" Copy {suffix}");
            let max_numbered_base = MAX_TEXT_FIELD_BYTES.saturating_sub(numbered_suffix.len());
            let numbered_prefix = strip(truncate_utf8_prefix(trimmed, max_numbered_base));
            let numbered = if numbered_prefix.is_empty() {
                format!("Copy {suffix}")
            } else {
                format!("{numbered_prefix}{numbered_suffix}")
            };
            if !existing_lower.contains(&numbered.to_lowercase()) {
                return numbered;
            }
            suffix = suffix.saturating_add(1);
        }
    }

    fn parse_yes_no_default_no(parsed: &ParsedInputV1) -> Option<bool> {
        match parsed {
            ParsedInputV1::Confirm(v) => Some(*v),
            ParsedInputV1::Enter => Some(false),
            ParsedInputV1::Text(text) => {
                let word = strip(text);
                if word.is_empty() {
                    return Some(false);
                }
                if word.eq_ignore_ascii_case("yes") || word.eq_ignore_ascii_case("y") {
                    Some(true)
                } else if word.eq_ignore_ascii_case("no") || word.eq_ignore_ascii_case("n") {
                    Some(false)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn parse_yes_no_default_yes(parsed: &ParsedInputV1) -> Option<bool> {
        match parsed {
            ParsedInputV1::Confirm(v) => Some(*v),
            ParsedInputV1::Enter => Some(true),
            ParsedInputV1::Text(text) => {
                let word = strip(text);
                if word.is_empty() {
                    return Some(true);
                }
                if word.eq_ignore_ascii_case("yes") || word.eq_ignore_ascii_case("y") {
                    Some(true)
                } else if word.eq_ignore_ascii_case("no") || word.eq_ignore_ascii_case("n") {
                    Some(false)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn is_nil_id(id: [u8; 16]) -> bool {
        id == NIL_ID
    }

    fn make_error(
        code: ErrorCodeV1,
        correlation: Option<CorrelationV1>,
        field: FamilyFieldV1,
        diagnostic: impl Into<String>,
        retryable: bool,
    ) -> ErrorV1 {
        ErrorV1 {
            schema_version: SCHEMA_VERSION_V1,
            code,
            correlation,
            field,
            diagnostic: diagnostic.into(),
            retryable,
        }
    }

    fn refused_non_terminal(
        correlation: CorrelationV1,
        code: ErrorCodeV1,
        field: FamilyFieldV1,
        diagnostic: impl Into<String>,
    ) -> StepV1 {
        StepV1 {
            schema_version: SCHEMA_VERSION_V1,
            correlation,
            outcome: StepOutcomeV1::Refused {
                error: make_error(code, Some(correlation), field, diagnostic, false),
                terminal: false,
            },
        }
    }

    fn bounded_preview(text: &str) -> String {
        let mut out = String::new();
        for ch in text.chars().take(64) {
            out.push(ch);
        }
        if text.chars().count() > 64 {
            out.push_str("...");
        }
        out
    }

    fn validate_text_field(
        text: &str,
        aggregate_bytes: &mut usize,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if text.len() > MAX_TEXT_FIELD_BYTES {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!(
                    "text field length {} exceeds V1 limit {MAX_TEXT_FIELD_BYTES}",
                    text.len()
                ),
                false,
            ));
        }
        *aggregate_bytes = aggregate_bytes.checked_add(text.len()).ok_or_else(|| {
            make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                "aggregate text payload size overflow",
                false,
            )
        })?;
        if *aggregate_bytes > MAX_AGGREGATE_PAYLOAD_BYTES {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!(
                    "aggregate text payload {} exceeds V1 limit {MAX_AGGREGATE_PAYLOAD_BYTES}",
                    *aggregate_bytes
                ),
                false,
            ));
        }
        Ok(())
    }

    fn checked_sum(
        parts: &[usize],
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<usize, ErrorV1> {
        let mut sum = 0usize;
        for &part in parts {
            sum = sum.checked_add(part).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    field,
                    "record count overflow",
                    false,
                )
            })?;
        }
        Ok(sum)
    }

    fn count_operand_records(
        operands: &[OperandRefV1],
        corr: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let mut total = 0usize;
        for op in operands {
            total = total.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Operands,
                    "operand record count overflow",
                    false,
                )
            })?;
            if op.component.is_some() {
                total = total.checked_add(1).ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Operands,
                        "component record count overflow",
                        false,
                    )
                })?;
            }
        }
        Ok(total)
    }

    fn count_snapshot_records(
        definitions: &[BlockDefinitionFactV1],
        instances: &[BlockInstanceFactV1],
        corr: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let mut total = definitions.len();
        for def in definitions {
            total = total.checked_add(def.members.len()).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Definitions,
                    "definition member record count overflow",
                    false,
                )
            })?;
        }
        total = total.checked_add(instances.len()).ok_or_else(|| {
            make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                FamilyFieldV1::Instances,
                "instance record count overflow",
                false,
            )
        })?;
        Ok(total)
    }

    fn validate_operands(
        operands: &[OperandRefV1],
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        for op in operands {
            if is_nil_id(op.object_id) {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "operand object_id must not be nil",
                    false,
                ));
            }
            if let Some(comp) = &op.component {
                if is_nil_id(comp.owner_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::Operands,
                        "component owner_id must not be nil",
                        false,
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_event_value(
        value: &EventValueV1,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let mut payload_bytes = 0usize;
        match value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Point(p) => {
                    if !p.iter().all(|v| v.is_finite()) {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::Input,
                            "point input contains non-finite coordinate",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Scalar(v) => {
                    if !v.is_finite() {
                        return Err(make_error(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::Input,
                            "scalar input is not finite",
                            false,
                        ));
                    }
                }
                ParsedInputV1::Text(t)
                | ParsedInputV1::SetSearch(t)
                | ParsedInputV1::SuppliedName(t) => {
                    validate_text_field(t, &mut payload_bytes, corr, FamilyFieldV1::Input)?;
                }
                ParsedInputV1::Select(ops) => {
                    let count = count_operand_records(ops, corr)?;
                    if count > MAX_TOTAL_RECORDS {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Operands,
                            "selection exceeds V1 record limit",
                            false,
                        ));
                    }
                    validate_operands(ops, corr)?;
                }
                ParsedInputV1::Action(BlockActionV1::Rename {
                    new_name: Some(name),
                    ..
                })
                | ParsedInputV1::Action(BlockActionV1::Duplicate {
                    new_name: Some(name),
                    ..
                }) => {
                    validate_text_field(
                        name,
                        &mut payload_bytes,
                        corr,
                        FamilyFieldV1::SuppliedName,
                    )?;
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::SetShowUnused(_)
                | ParsedInputV1::SetShowNestedMembers(_)
                | ParsedInputV1::SelectRow(_)
                | ParsedInputV1::Action(_)
                | ParsedInputV1::Confirm(_) => {}
            },
            EventValueV1::ServiceReply(reply) => {
                if let FamilyServiceResultV1::BlockStateVerified {
                    definitions,
                    top_level_instances,
                } = &reply.result
                {
                    let records = count_snapshot_records(definitions, top_level_instances, corr)?;
                    if records > MAX_TOTAL_RECORDS {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::ServiceReply,
                            "service reply record count exceeds V1 limit",
                            false,
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Natural sort comparison: ASCII digit runs are compared numerically (`1, 2, 3, 10`),
    /// while non-digit chunks are compared case-insensitively; exact codepoint order breaks
    /// ties only when two strings are equal case-insensitively.
    pub fn natural_cmp(a: &str, b: &str) -> Ordering {
        let a_bytes = a.as_bytes();
        let b_bytes = b.as_bytes();
        let (mut ia, mut ib) = (0usize, 0usize);

        while let (Some(&ca), Some(&cb)) = (a_bytes.get(ia), b_bytes.get(ib)) {
            if ca.is_ascii_digit() && cb.is_ascii_digit() {
                let start_a = ia;
                while a_bytes.get(ia).is_some_and(u8::is_ascii_digit) {
                    ia += 1;
                }
                let start_b = ib;
                while b_bytes.get(ib).is_some_and(u8::is_ascii_digit) {
                    ib += 1;
                }
                let run_a = a_bytes.get(start_a..ia).unwrap_or(&[]);
                let run_b = b_bytes.get(start_b..ib).unwrap_or(&[]);
                let ord = compare_numeric_runs(run_a, run_b);
                if ord != Ordering::Equal {
                    return ord;
                }
            } else {
                let mut sub_a = a.get(ia..).unwrap_or("").chars();
                let mut sub_b = b.get(ib..).unwrap_or("").chars();
                let (Some(cha), Some(chb)) = (sub_a.next(), sub_b.next()) else {
                    break;
                };
                ia += cha.len_utf8();
                ib += chb.len_utf8();

                let ord = cha.to_lowercase().cmp(chb.to_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }

        let rem_a = a_bytes.len().saturating_sub(ia);
        let rem_b = b_bytes.len().saturating_sub(ib);
        rem_a.cmp(&rem_b).then_with(|| a.cmp(b))
    }

    fn compare_numeric_runs(a: &[u8], b: &[u8]) -> Ordering {
        let sig_a = strip_leading_zeros(a);
        let sig_b = strip_leading_zeros(b);
        sig_a
            .len()
            .cmp(&sig_b.len())
            .then_with(|| sig_a.cmp(sig_b))
            .then_with(|| a.len().cmp(&b.len()))
    }

    fn strip_leading_zeros(mut digits: &[u8]) -> &[u8] {
        while let Some((&b'0', rest)) = digits.split_first() {
            digits = rest;
        }
        digits
    }

    /// Case-insensitive wildcard matcher (`*` matches 0+ chars, `?` matches 1 char).
    ///
    /// Runs in worst-case `O(N * M)` time and `O(N + M)` space with zero exponential backtracking.
    pub fn wildcard_match_case_insensitive(pattern: &str, text: &str) -> bool {
        let pat: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
        let txt: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();

        let mut pi = 0usize;
        let mut ti = 0usize;
        let mut star_pi: Option<usize> = None;
        let mut star_ti = 0usize;

        while let Some(&tc) = txt.get(ti) {
            if let Some(&pc) = pat.get(pi) {
                if pc == '*' {
                    star_pi = Some(pi);
                    star_ti = ti;
                    pi += 1;
                    continue;
                }
                if pc == '?' || pc == tc {
                    pi += 1;
                    ti += 1;
                    continue;
                }
            }
            if let Some(sp) = star_pi {
                pi = sp + 1;
                star_ti += 1;
                ti = star_ti;
            } else {
                return false;
            }
        }

        while pat.get(pi) == Some(&'*') {
            pi += 1;
        }
        pi == pat.len()
    }
}
