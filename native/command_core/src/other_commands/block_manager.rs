// SPDX-License-Identifier: GPL-3.0-or-later

//! Offline V1 command-state and request planning for `BlockManager` (Issue `#987`).
//!
//! Public source authority:
//! - `native/document_core/src/blocks.rs`: shared document block table (`BlockTable`,
//!   `BlockDefinition`, `BlockInstance`, `BlockMember`, `BlockMemberKind`, `AffineTransform4x4`,
//!   `ObjectId`, `BlockDefinitionId`), natural sorting (`natural_cmp`), DP wildcard filtering
//!   (`wildcard_match_case_insensitive`), nesting queries, and definition management.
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
    pub use narwhal_document_core::blocks::{
        fold_definition_name, natural_cmp, normalize_definition_name,
        wildcard_match_case_insensitive, AffineTransform4x4, BlockDefinition, BlockDefinitionId,
        BlockError, BlockInstance, BlockLinkMode, BlockMember, BlockMemberKind, BlockTable,
        GroupId, LayerId, MemberGeometryKind, ObjectId, ObjectState, MAX_BLOCK_DESCRIPTION_BYTES,
        MAX_BLOCK_NAME_BYTES, MAX_NESTING_DEPTH, NIL_ID,
    };
    use std::collections::{BTreeMap, BTreeSet};

    /// Required V1 schema version for all inputs, events, service messages, steps, plans, and errors.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 resource limit: maximum total records across nested operand/definition/instance/plan lists.
    pub const MAX_TOTAL_RECORDS: usize = 65_536;

    /// OURS V1 resource limit: maximum planned output instances.
    pub const MAX_OUTPUT_INSTANCES: usize = 65_536;

    /// OURS V1 resource limit: maximum UTF-8 bytes in one general text field.
    pub const MAX_TEXT_FIELD_BYTES: usize = 16_384;

    /// OURS V1 resource limit: maximum aggregate UTF-8/token payload bytes in one envelope.
    pub const MAX_AGGREGATE_PAYLOAD_BYTES: usize = 33_554_432;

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

    /// Non-nil 64-bit stable object or instance identifier from `narwhal_document_core::blocks`.
    pub type ObjectIdV1 = ObjectId;

    /// Non-nil 64-bit stable block definition identifier from `narwhal_document_core::blocks`.
    pub type DefinitionIdV1 = BlockDefinitionId;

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

    const fn member_geometry_kind_label(kind: MemberGeometryKind) -> &'static str {
        match kind {
            MemberGeometryKind::Point => "Point",
            MemberGeometryKind::Curve => "Curve",
            MemberGeometryKind::Surface => "Surface",
            MemberGeometryKind::Polysurface => "Polysurface",
            MemberGeometryKind::Solid => "Solid",
            MemberGeometryKind::SubD => "SubD",
            MemberGeometryKind::Mesh => "Mesh",
            MemberGeometryKind::Annotation => "Annotation",
            MemberGeometryKind::Other => "Other",
        }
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
    #[derive(Clone, Debug, PartialEq)]
    pub struct DefinitionInfoV1 {
        pub definition_id: DefinitionIdV1,
        pub name: String,
        pub description: String,
        pub url: String,
        pub url_description: String,
        pub base_point: [f64; 3],
        pub link_mode: BlockLinkMode,
        pub link_path: Option<String>,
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
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub table: BlockTable,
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
    #[derive(Clone, Debug, PartialEq)]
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
        UpdateMetadata {
            definition_id: DefinitionIdV1,
            description: String,
            url: String,
            url_description: String,
            base_point: [f64; 3],
            link_mode: BlockLinkMode,
            link_path: Option<String>,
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
        UpdateMetadata,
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
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        BlockStateVerified { table: BlockTable },
        NamedRefusal { error: ErrorV1 },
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
    #[derive(Clone, Debug, PartialEq)]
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
        UpdateMetadata,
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
        MetadataUnchanged,
    }

    impl FamilyNoChangeV1 {
        pub const fn message(self) -> &'static str {
            match self {
                Self::NoSelectableInstances => {
                    "BlockManager: no visible unlocked instances to select"
                }
                Self::NothingToPurge => "BlockManager: no unused block definitions to purge",
                Self::NameUnchanged => "BlockManager: block definition name is unchanged",
                Self::MetadataUnchanged => "BlockManager: block definition metadata is unchanged",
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
    #[derive(Clone, Debug, PartialEq)]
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
        UpdateMetadata {
            definition_id: DefinitionIdV1,
            description: String,
            url: String,
            url_description: String,
            base_point: [f64; 3],
            link_mode: BlockLinkMode,
            link_path: Option<String>,
        },
        PurgeUnused {
            purged_definitions: Vec<(DefinitionIdV1, String)>,
        },
    }

    /// Immutable versioned execution intent. Never claims host application.
    #[derive(Clone, Debug, PartialEq)]
    pub struct PlanV1 {
        pub schema_version: u32,
        pub correlation: CorrelationV1,
        pub expected_operands: Vec<OperandRefV1>,
        pub consume_ids: Vec<ObjectIdV1>,
        pub history_intent: HistoryIntentV1,
        pub family: FamilyPlanV1,
    }

    /// Summary returned by [`PlanV1::apply_to_table`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum AppliedPlanV1 {
        Selection {
            instance_ids: Vec<ObjectIdV1>,
        },
        InsertIntent {
            definition_id: DefinitionIdV1,
        },
        Renamed {
            definition_id: DefinitionIdV1,
            new_name: String,
        },
        Deleted {
            definition_id: DefinitionIdV1,
        },
        Duplicated {
            new_definition_id: DefinitionIdV1,
        },
        MetadataUpdated {
            definition_id: DefinitionIdV1,
        },
        Purged {
            purged_ids: Vec<DefinitionIdV1>,
        },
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
        InvalidDefinitionName,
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
        Metadata,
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
    #[derive(Clone, Debug, PartialEq)]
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
    #[derive(Clone, Debug, PartialEq)]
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
                || is_nil_doc_id(self.correlation.document_id)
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
                if cid == NIL_ID {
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
                    if *definition_id == NIL_ID {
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
                        if id == NIL_ID || !seen.insert(id) {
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
                    if *definition_id == NIL_ID {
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
                    validate_def_name_value(definition_name, corr, FamilyFieldV1::Plan)?;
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
                    if *definition_id == NIL_ID {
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
                    validate_def_name_value(new_name, corr, FamilyFieldV1::SuppliedName)?;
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
                    if *definition_id == NIL_ID {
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
                        if id == NIL_ID || !seen.insert(id) {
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
                    if *source_definition_id == NIL_ID {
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
                    validate_def_name_value(new_name, corr, FamilyFieldV1::SuppliedName)?;
                    if fold_definition_name(source_name) == fold_definition_name(new_name) {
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
                FamilyPlanV1::UpdateMetadata {
                    definition_id,
                    description,
                    url,
                    url_description,
                    base_point,
                    link_mode: _,
                    link_path,
                } => {
                    if *definition_id == NIL_ID {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::Plan,
                            "UpdateMetadata plan requires nonnil definition_id",
                            false,
                        ));
                    }
                    validate_metadata_fields(
                        description,
                        url,
                        url_description,
                        *base_point,
                        link_path.as_deref(),
                        &mut payload_bytes,
                        corr,
                    )?;
                    if !self.consume_ids.is_empty() {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::ConsumeIds,
                            "UpdateMetadata plan must have empty consume_ids",
                            false,
                        ));
                    }
                    if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                        return Err(make_error(
                            ErrorCodeV1::UnsupportedRoute,
                            corr,
                            FamilyFieldV1::HistoryIntent,
                            "UpdateMetadata plan requires ExistingSingleRecordOnApply",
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
                        if *id == NIL_ID || !seen.insert(*id) {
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

        /// Verifies optimistic preconditions against the live shared [`BlockTable`] before apply.
        pub fn verify_preconditions(
            &self,
            live_document_id: [u8; 16],
            live_revision: u64,
            live_table: &BlockTable,
        ) -> Result<(), ErrorV1> {
            self.validate()?;
            let corr = Some(self.correlation);
            if is_nil_doc_id(live_document_id) || live_document_id != self.correlation.document_id {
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
            validate_table_bounds(live_table, corr)?;

            for expected in &self.expected_operands {
                if live_table.instance(expected.object_id).is_none() {
                    return Err(make_error(
                        ErrorCodeV1::StaleRevision,
                        corr,
                        FamilyFieldV1::Operands,
                        "expected block instance vanished before acknowledgement",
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
                    if live_table.definition(*definition_id).is_none() {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            corr,
                            FamilyFieldV1::Definitions,
                            "target block definition vanished before acknowledgement",
                            false,
                        ));
                    }
                    for inst_id in instance_ids {
                        let Some(inst) = live_table.instance(*inst_id) else {
                            return Err(make_error(
                                ErrorCodeV1::StaleRevision,
                                corr,
                                FamilyFieldV1::Instances,
                                "instance vanished before SelectInstances acknowledgement",
                                false,
                            ));
                        };
                        if inst.definition_id != *definition_id || !inst.state.is_selectable() {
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
                    if live_table.definition(*definition_id).is_none() {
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
                    let Some(def) = live_table.definition(*definition_id) else {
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
                    if let Some(other) = live_table.definition_by_name(new_name) {
                        if other.id != *definition_id {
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
                }
                FamilyPlanV1::DeleteDefinition {
                    definition_id,
                    deleted_instance_ids,
                    ..
                } => {
                    if live_table.definition(*definition_id).is_none() {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            corr,
                            FamilyFieldV1::Definitions,
                            "target block definition vanished before Delete acknowledgement",
                            false,
                        ));
                    }
                    let parent_ids = live_table.nested_parent_definitions(*definition_id);
                    if !parent_ids.is_empty() {
                        let parent_names = resolve_definition_names(live_table, &parent_ids);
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
                    let live_for_def: BTreeSet<ObjectIdV1> = live_table
                        .instances_for_definition(*definition_id)
                        .into_iter()
                        .map(|inst| inst.id)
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
                    if live_table.definition(*source_definition_id).is_none() {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            corr,
                            FamilyFieldV1::Definitions,
                            "source block definition vanished before Duplicate acknowledgement",
                            false,
                        ));
                    }
                    if live_table.definition_by_name(new_name).is_some() {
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
                FamilyPlanV1::UpdateMetadata { definition_id, .. } => {
                    if live_table.definition(*definition_id).is_none() {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            corr,
                            FamilyFieldV1::Definitions,
                            "target block definition vanished before UpdateMetadata acknowledgement",
                            false,
                        ));
                    }
                }
                FamilyPlanV1::PurgeUnused { purged_definitions } => {
                    let planned_ids: BTreeSet<DefinitionIdV1> =
                        purged_definitions.iter().map(|(id, _)| *id).collect();
                    let live_purgeable = compute_purgeable_definitions(live_table);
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

        /// Atomically applies this validated plan against a shared [`BlockTable`].
        pub fn apply_to_table(&self, table: &mut BlockTable) -> Result<AppliedPlanV1, ErrorV1> {
            self.validate()?;
            let corr = Some(self.correlation);
            let mut working = table.clone();

            let applied = match &self.family {
                FamilyPlanV1::SelectInstances {
                    definition_id,
                    instance_ids,
                    ..
                } => {
                    if working.definition(*definition_id).is_none() {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            corr,
                            FamilyFieldV1::Definitions,
                            "target block definition was not found",
                            false,
                        ));
                    }
                    for &inst_id in instance_ids {
                        let Some(inst) = working.instance(inst_id) else {
                            return Err(make_error(
                                ErrorCodeV1::StaleRevision,
                                corr,
                                FamilyFieldV1::Instances,
                                "selected block instance was not found",
                                false,
                            ));
                        };
                        if inst.definition_id != *definition_id || !inst.state.is_selectable() {
                            return Err(make_error(
                                ErrorCodeV1::StaleRevision,
                                corr,
                                FamilyFieldV1::Instances,
                                "selected block instance is no longer selectable",
                                false,
                            ));
                        }
                    }
                    AppliedPlanV1::Selection {
                        instance_ids: instance_ids.clone(),
                    }
                }
                FamilyPlanV1::Insert { definition_id, .. } => {
                    if working.definition(*definition_id).is_none() {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            corr,
                            FamilyFieldV1::Definitions,
                            "target block definition was not found",
                            false,
                        ));
                    }
                    AppliedPlanV1::InsertIntent {
                        definition_id: *definition_id,
                    }
                }
                FamilyPlanV1::Rename {
                    definition_id,
                    old_name,
                    new_name,
                } => {
                    let Some(existing) = working.definition(*definition_id) else {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            corr,
                            FamilyFieldV1::Definitions,
                            "target block definition was not found",
                            false,
                        ));
                    };
                    if existing.name != *old_name {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::Definitions,
                            "block definition name changed before Rename apply",
                            false,
                        ));
                    }
                    let applied_name = working
                        .rename_definition(*definition_id, new_name)
                        .map_err(|err| map_block_error(err, corr, FamilyFieldV1::SuppliedName))?;
                    AppliedPlanV1::Renamed {
                        definition_id: *definition_id,
                        new_name: applied_name,
                    }
                }
                FamilyPlanV1::DeleteDefinition {
                    definition_id,
                    deleted_instance_ids,
                    ..
                } => {
                    if working.definition(*definition_id).is_none() {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            corr,
                            FamilyFieldV1::Definitions,
                            "target block definition was not found",
                            false,
                        ));
                    }
                    if !working.nested_parent_definitions(*definition_id).is_empty() {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionIsNested,
                            corr,
                            FamilyFieldV1::Definitions,
                            "cannot delete definition while nested inside another definition",
                            false,
                        ));
                    }
                    for &inst_id in deleted_instance_ids {
                        let inst = working
                            .remove_instance(inst_id)
                            .map_err(|err| map_block_error(err, corr, FamilyFieldV1::Instances))?;
                        if inst.definition_id != *definition_id {
                            return Err(make_error(
                                ErrorCodeV1::StaleRevision,
                                corr,
                                FamilyFieldV1::Instances,
                                "instance definition changed before Delete apply",
                                false,
                            ));
                        }
                    }
                    working
                        .remove_definition(*definition_id)
                        .map_err(|err| map_block_error(err, corr, FamilyFieldV1::Definitions))?;
                    AppliedPlanV1::Deleted {
                        definition_id: *definition_id,
                    }
                }
                FamilyPlanV1::Duplicate {
                    source_definition_id,
                    new_name,
                    ..
                } => {
                    if working.definition_by_name(new_name).is_some() {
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
                    let new_definition_id = working
                        .clone_definition_unique(*source_definition_id, Some(new_name))
                        .map_err(|err| map_block_error(err, corr, FamilyFieldV1::SuppliedName))?;
                    AppliedPlanV1::Duplicated { new_definition_id }
                }
                FamilyPlanV1::UpdateMetadata {
                    definition_id,
                    description,
                    url,
                    url_description,
                    base_point,
                    link_mode,
                    link_path,
                } => {
                    working
                        .update_definition_metadata(
                            *definition_id,
                            description.clone(),
                            url.clone(),
                            url_description.clone(),
                            *base_point,
                            *link_mode,
                            link_path.clone(),
                        )
                        .map_err(|err| map_block_error(err, corr, FamilyFieldV1::Metadata))?;
                    AppliedPlanV1::MetadataUpdated {
                        definition_id: *definition_id,
                    }
                }
                FamilyPlanV1::PurgeUnused { purged_definitions } => {
                    let mut remaining: Vec<DefinitionIdV1> =
                        purged_definitions.iter().map(|(id, _)| *id).collect();
                    let mut purged_ids = Vec::with_capacity(remaining.len());
                    while !remaining.is_empty() {
                        let mut next_remaining = Vec::new();
                        let mut removed_any = false;
                        for def_id in remaining {
                            match working.remove_definition(def_id) {
                                Ok(_) => {
                                    purged_ids.push(def_id);
                                    removed_any = true;
                                }
                                Err(BlockError::DefinitionInUse) => {
                                    next_remaining.push(def_id);
                                }
                                Err(err) => {
                                    return Err(map_block_error(
                                        err,
                                        corr,
                                        FamilyFieldV1::Definitions,
                                    ));
                                }
                            }
                        }
                        if !removed_any {
                            return Err(make_error(
                                ErrorCodeV1::DefinitionIsNested,
                                corr,
                                FamilyFieldV1::Definitions,
                                "PurgeUnused target definition is still in use",
                                false,
                            ));
                        }
                        remaining = next_remaining;
                    }
                    AppliedPlanV1::Purged { purged_ids }
                }
            };

            *table = working;
            Ok(applied)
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
        UpdateMetadata {
            definition_id: DefinitionIdV1,
            description: String,
            url: String,
            url_description: String,
            base_point: [f64; 3],
            link_mode: BlockLinkMode,
            link_path: Option<String>,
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
        AwaitService(Box<PendingAction>),
        Closed,
    }

    /// Independent offline V1 command session for `BlockManager` backed by [`BlockTable`].
    #[derive(Clone, Debug)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        table: BlockTable,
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
            if input.correlation.session_id == 0 || is_nil_doc_id(input.correlation.document_id) {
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
            let snapshot_records = count_table_records(&input.family.table, corr)?;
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
            validate_table_bounds(&input.family.table, corr)?;

            if descriptor().validate().is_err() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Session,
                    "internal descriptor validation failed",
                    false,
                ));
            }

            let view = build_view(&input.family.table, &input.family.query);
            let selected_definition = view.rows.first().map(|r| r.definition_id);

            let session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                table: input.family.table,
                query: input.family.query,
                selected_definition,
                last_info: None,
                phase: Phase::Panel,
            };
            let prompt = session.build_prompt();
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
            if event.correlation.session_id == 0 || is_nil_doc_id(event.correlation.document_id) {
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

        /// Shared block table snapshot held by the session.
        pub const fn table(&self) -> &BlockTable {
            &self.table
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
                    Ok(self.panel_step(correlation, None))
                }
                ParsedInputV1::SetShowUnused(show_unused) => {
                    self.last_request_id = correlation.request_id;
                    self.query.show_unused = show_unused;
                    Ok(self.panel_step(correlation, None))
                }
                ParsedInputV1::SetShowNestedMembers(show_nested_members) => {
                    self.last_request_id = correlation.request_id;
                    self.query.show_nested_members = show_nested_members;
                    Ok(self.panel_step(correlation, None))
                }
                ParsedInputV1::SelectRow(def_id) => {
                    self.last_request_id = correlation.request_id;
                    if self.table.definition(def_id).is_none() {
                        return Ok(refused_non_terminal(
                            correlation,
                            ErrorCodeV1::DefinitionNotFound,
                            FamilyFieldV1::Definitions,
                            "BlockManager: block definition not found",
                        ));
                    }
                    self.selected_definition = Some(def_id);
                    Ok(self.panel_step(correlation, None))
                }
                ParsedInputV1::Action(action) => self.handle_action(correlation, action),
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
                    Ok(self.panel_step(correlation, Some(err)))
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
            action: BlockActionV1,
        ) -> Result<StepV1, ErrorV1> {
            match action {
                BlockActionV1::Info { definition_id } => {
                    self.last_request_id = correlation.request_id;
                    let Some(info) = build_definition_info(&self.table, definition_id) else {
                        return Ok(refused_non_terminal(
                            correlation,
                            ErrorCodeV1::DefinitionNotFound,
                            FamilyFieldV1::Definitions,
                            "BlockManager: block definition not found",
                        ));
                    };
                    self.selected_definition = Some(definition_id);
                    self.last_info = Some(info);
                    Ok(self.panel_step(correlation, None))
                }
                BlockActionV1::SelectInstances { definition_id } => {
                    if self.table.definition(definition_id).is_none() {
                        self.last_request_id = correlation.request_id;
                        return Ok(refused_non_terminal(
                            correlation,
                            ErrorCodeV1::DefinitionNotFound,
                            FamilyFieldV1::Definitions,
                            "BlockManager: block definition not found",
                        ));
                    }
                    let selectable: Vec<ObjectIdV1> = self
                        .table
                        .selectable_instances_for_definition(definition_id)
                        .into_iter()
                        .map(|inst| inst.id)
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
                    if self.table.definition(definition_id).is_none() {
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
                    if self.table.definition(definition_id).is_none() {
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
                                    prompt: self.build_prompt(),
                                    diagnostic: None,
                                    actions: self.current_actions(),
                                },
                            })
                        }
                        Some(raw) => self.submit_rename(correlation, definition_id, &raw),
                    }
                }
                BlockActionV1::Duplicate {
                    definition_id,
                    new_name,
                } => {
                    let Some(source) = self.table.definition(definition_id) else {
                        self.last_request_id = correlation.request_id;
                        return Ok(refused_non_terminal(
                            correlation,
                            ErrorCodeV1::DefinitionNotFound,
                            FamilyFieldV1::Definitions,
                            "BlockManager: block definition not found",
                        ));
                    };
                    let suggested = unique_duplicate_name(&source.name, &self.table);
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
                                    prompt: self.build_prompt(),
                                    diagnostic: None,
                                    actions: self.current_actions(),
                                },
                            })
                        }
                        Some(raw) => self.submit_duplicate(correlation, definition_id, &raw),
                    }
                }
                BlockActionV1::Delete { definition_id } => {
                    let Some(def) = self.table.definition(definition_id) else {
                        self.last_request_id = correlation.request_id;
                        return Ok(refused_non_terminal(
                            correlation,
                            ErrorCodeV1::DefinitionNotFound,
                            FamilyFieldV1::Definitions,
                            "BlockManager: block definition not found",
                        ));
                    };
                    let parent_ids = self.table.nested_parent_definitions(definition_id);
                    if !parent_ids.is_empty() {
                        self.last_request_id = correlation.request_id;
                        let parent_names = resolve_definition_names(&self.table, &parent_ids);
                        return Ok(refused_non_terminal(
                            correlation,
                            ErrorCodeV1::DefinitionIsNested,
                            FamilyFieldV1::Definitions,
                            format!(
                                "BlockManager: cannot delete '{}' because it is nested inside: {}",
                                def.name,
                                parent_names.join(", ")
                            ),
                        ));
                    }
                    self.last_request_id = correlation.request_id;
                    self.selected_definition = Some(definition_id);
                    self.phase = Phase::AwaitDeleteConfirm { definition_id };
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self.build_prompt(),
                            diagnostic: None,
                            actions: self.current_actions(),
                        },
                    })
                }
                BlockActionV1::UpdateMetadata {
                    definition_id,
                    description,
                    url,
                    url_description,
                    base_point,
                    link_mode,
                    link_path,
                } => {
                    let Some(def) = self.table.definition(definition_id) else {
                        self.last_request_id = correlation.request_id;
                        return Ok(refused_non_terminal(
                            correlation,
                            ErrorCodeV1::DefinitionNotFound,
                            FamilyFieldV1::Definitions,
                            "BlockManager: block definition not found",
                        ));
                    };
                    let mut payload_bytes = 0usize;
                    if let Err(err) = validate_metadata_fields(
                        &description,
                        &url,
                        &url_description,
                        base_point,
                        link_path.as_deref(),
                        &mut payload_bytes,
                        Some(correlation),
                    ) {
                        self.last_request_id = correlation.request_id;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::Refused {
                                error: err,
                                terminal: false,
                            },
                        });
                    }
                    if metadata_matches(
                        def,
                        &description,
                        &url,
                        &url_description,
                        base_point,
                        link_mode,
                        &link_path,
                    ) {
                        self.last_request_id = correlation.request_id;
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::NoChange {
                                reason: FamilyNoChangeV1::MetadataUnchanged,
                            },
                        });
                    }
                    self.start_service(
                        correlation,
                        ServiceActionKindV1::UpdateMetadata,
                        Some(definition_id),
                        Vec::new(),
                        Vec::new(),
                        PendingServiceAction::UpdateMetadata {
                            definition_id,
                            description,
                            url,
                            url_description,
                            base_point,
                            link_mode,
                            link_path,
                        },
                    )
                }
                BlockActionV1::PurgeUnused => {
                    let purgeable = compute_purgeable_definitions(&self.table);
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
                            prompt: self.build_prompt(),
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
                    self.submit_rename(correlation, definition_id, &name)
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
                            prompt: self.build_prompt(),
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
            match parsed {
                ParsedInputV1::Enter => {
                    self.submit_duplicate(correlation, definition_id, &suggested_name)
                }
                ParsedInputV1::SuppliedName(name) | ParsedInputV1::Text(name) => {
                    let chosen = if strip(&name).is_empty() {
                        suggested_name
                    } else {
                        name
                    };
                    self.submit_duplicate(correlation, definition_id, &chosen)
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
                            prompt: self.build_prompt(),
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
            match parse_yes_no_default_no(&parsed) {
                Some(true) => {
                    let instance_ids: Vec<ObjectIdV1> = self
                        .table
                        .instances_for_definition(definition_id)
                        .into_iter()
                        .map(|inst| inst.id)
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
                    Ok(self.panel_step(correlation, None))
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
                            prompt: self.build_prompt(),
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
                    Ok(self.panel_step(correlation, None))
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
                            prompt: self.build_prompt(),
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
            definition_id: DefinitionIdV1,
            raw_name: &str,
        ) -> Result<StepV1, ErrorV1> {
            let normalized = match validate_def_name_value(
                raw_name,
                Some(correlation),
                FamilyFieldV1::SuppliedName,
            ) {
                Ok(name) => name,
                Err(err) => {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Panel;
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Refused {
                            error: err,
                            terminal: false,
                        },
                    });
                }
            };
            let Some(current_def) = self.table.definition(definition_id) else {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Panel;
                return Ok(refused_non_terminal(
                    correlation,
                    ErrorCodeV1::DefinitionNotFound,
                    FamilyFieldV1::Definitions,
                    "BlockManager: block definition not found",
                ));
            };
            if current_def.name == normalized {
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
            let mut probe = self.table.clone();
            if let Err(err) = probe.rename_definition(definition_id, &normalized) {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Panel;
                return Ok(StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation,
                    outcome: StepOutcomeV1::Refused {
                        error: map_block_error(err, Some(correlation), FamilyFieldV1::SuppliedName),
                        terminal: false,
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
                    new_name: normalized,
                },
            )
        }

        fn submit_duplicate(
            &mut self,
            correlation: CorrelationV1,
            definition_id: DefinitionIdV1,
            raw_name: &str,
        ) -> Result<StepV1, ErrorV1> {
            let normalized = match validate_def_name_value(
                raw_name,
                Some(correlation),
                FamilyFieldV1::SuppliedName,
            ) {
                Ok(name) => name,
                Err(err) => {
                    self.last_request_id = correlation.request_id;
                    self.phase = Phase::Panel;
                    return Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Refused {
                            error: err,
                            terminal: false,
                        },
                    });
                }
            };
            if self.table.definition(definition_id).is_none() {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Panel;
                return Ok(refused_non_terminal(
                    correlation,
                    ErrorCodeV1::DefinitionNotFound,
                    FamilyFieldV1::Definitions,
                    "BlockManager: block definition not found",
                ));
            }
            if self.table.definition_by_name(&normalized).is_some() {
                self.last_request_id = correlation.request_id;
                self.phase = Phase::Panel;
                return Ok(refused_non_terminal(
                    correlation,
                    ErrorCodeV1::DuplicateDefinitionName,
                    FamilyFieldV1::SuppliedName,
                    format!(
                        "BlockManager: a block definition named '{}' already exists",
                        bounded_preview(&normalized)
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
                    new_name: normalized,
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
            self.phase = Phase::AwaitService(Box::new(PendingAction {
                request: request.clone(),
                action: pending_action,
            }));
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
                Phase::AwaitService(p) => p.as_ref().clone(),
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
                FamilyServiceResultV1::BlockStateVerified { table } => {
                    validate_table_bounds(&table, Some(correlation))?;
                    let plan_or_no_change =
                        self.build_plan(correlation, &pending.action, &table)?;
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
            live_table: &BlockTable,
        ) -> Result<Result<PlanV1, FamilyNoChangeV1>, ErrorV1> {
            let plan = match action {
                PendingServiceAction::SelectInstances { definition_id } => {
                    let Some(def) = live_table.definition(*definition_id) else {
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
                    for inst in live_table.instances_for_definition(*definition_id) {
                        match inst.state {
                            ObjectState::Normal => {
                                operands.push(OperandRefV1 {
                                    object_id: inst.id,
                                    revision: 1,
                                    component: None,
                                });
                                instance_ids.push(inst.id);
                            }
                            ObjectState::Hidden => {
                                skipped_hidden = skipped_hidden.saturating_add(1);
                            }
                            ObjectState::Locked => {
                                skipped_locked = skipped_locked.saturating_add(1);
                            }
                        }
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
                    let Some(def) = live_table.definition(*definition_id) else {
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
                    let Some(def) = live_table.definition(*definition_id) else {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            Some(correlation),
                            FamilyFieldV1::Definitions,
                            "BlockManager: target block definition no longer exists",
                            false,
                        ));
                    };
                    let old_name = def.name.clone();
                    if old_name == *new_name {
                        return Ok(Err(FamilyNoChangeV1::NameUnchanged));
                    }
                    let mut probe = live_table.clone();
                    probe
                        .rename_definition(*definition_id, new_name)
                        .map_err(|err| {
                            map_block_error(err, Some(correlation), FamilyFieldV1::SuppliedName)
                        })?;
                    PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands: Vec::new(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::Rename {
                            definition_id: *definition_id,
                            old_name,
                            new_name: new_name.clone(),
                        },
                    }
                }
                PendingServiceAction::Delete { definition_id } => {
                    let Some(def) = live_table.definition(*definition_id) else {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            Some(correlation),
                            FamilyFieldV1::Definitions,
                            "BlockManager: target block definition no longer exists",
                            false,
                        ));
                    };
                    let parent_ids = live_table.nested_parent_definitions(*definition_id);
                    if !parent_ids.is_empty() {
                        let parent_names = resolve_definition_names(live_table, &parent_ids);
                        return Err(make_error(
                            ErrorCodeV1::DefinitionIsNested,
                            Some(correlation),
                            FamilyFieldV1::Definitions,
                            format!(
                                "BlockManager: cannot delete '{}' because it is nested inside: {}",
                                def.name,
                                parent_names.join(", ")
                            ),
                            false,
                        ));
                    }
                    let mut operands = Vec::new();
                    let mut deleted_ids = Vec::new();
                    for inst in live_table.instances_for_definition(*definition_id) {
                        operands.push(OperandRefV1 {
                            object_id: inst.id,
                            revision: 1,
                            component: None,
                        });
                        deleted_ids.push(inst.id);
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
                    let Some(def) = live_table.definition(*source_definition_id) else {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            Some(correlation),
                            FamilyFieldV1::Definitions,
                            "BlockManager: source block definition no longer exists",
                            false,
                        ));
                    };
                    if live_table.definition_by_name(new_name).is_some() {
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
                    let mut probe = live_table.clone();
                    probe
                        .clone_definition_unique(*source_definition_id, Some(new_name))
                        .map_err(|err| {
                            map_block_error(err, Some(correlation), FamilyFieldV1::SuppliedName)
                        })?;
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
                PendingServiceAction::UpdateMetadata {
                    definition_id,
                    description,
                    url,
                    url_description,
                    base_point,
                    link_mode,
                    link_path,
                } => {
                    let Some(def) = live_table.definition(*definition_id) else {
                        return Err(make_error(
                            ErrorCodeV1::DefinitionNotFound,
                            Some(correlation),
                            FamilyFieldV1::Definitions,
                            "BlockManager: target block definition no longer exists",
                            false,
                        ));
                    };
                    if metadata_matches(
                        def,
                        description,
                        url,
                        url_description,
                        *base_point,
                        *link_mode,
                        link_path,
                    ) {
                        return Ok(Err(FamilyNoChangeV1::MetadataUnchanged));
                    }
                    let mut probe = live_table.clone();
                    probe
                        .update_definition_metadata(
                            *definition_id,
                            description.clone(),
                            url.clone(),
                            url_description.clone(),
                            *base_point,
                            *link_mode,
                            link_path.clone(),
                        )
                        .map_err(|err| {
                            map_block_error(err, Some(correlation), FamilyFieldV1::Metadata)
                        })?;
                    PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands: Vec::new(),
                        consume_ids: Vec::new(),
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::UpdateMetadata {
                            definition_id: *definition_id,
                            description: description.clone(),
                            url: url.clone(),
                            url_description: url_description.clone(),
                            base_point: *base_point,
                            link_mode: *link_mode,
                            link_path: link_path.clone(),
                        },
                    }
                }
                PendingServiceAction::PurgeUnused => {
                    let purgeable = compute_purgeable_definitions(live_table);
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

        fn panel_step(&self, correlation: CorrelationV1, diagnostic: Option<ErrorV1>) -> StepV1 {
            StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: self.build_prompt(),
                    diagnostic,
                    actions: self.current_actions(),
                },
            }
        }

        fn build_prompt(&self) -> FamilyPromptV1 {
            let view = build_view(&self.table, &self.query);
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
                    ActionV1::UpdateMetadata,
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

    fn build_nested_members(table: &BlockTable, def: &BlockDefinition) -> Vec<NestedMemberUsageV1> {
        let child_ids = table.nested_child_definitions(def.id);
        let mut usages = Vec::with_capacity(child_ids.len());
        for child_id in child_ids {
            let count = def
                .members
                .iter()
                .filter(|member| {
                    matches!(
                        member.kind,
                        BlockMemberKind::NestedInstance { definition_id, .. }
                            if definition_id == child_id
                    )
                })
                .count();
            let name = table
                .definition(child_id)
                .map(|d| d.name.clone())
                .unwrap_or_default();
            usages.push(NestedMemberUsageV1 {
                definition_id: child_id,
                name,
                count,
            });
        }
        usages.sort_by(|a, b| {
            natural_cmp(&a.name, &b.name).then_with(|| a.definition_id.cmp(&b.definition_id))
        });
        usages
    }

    fn build_nested_parents(
        table: &BlockTable,
        def_id: DefinitionIdV1,
    ) -> Vec<NestedParentUsageV1> {
        let parent_ids = table.nested_parent_definitions(def_id);
        let mut parents = Vec::with_capacity(parent_ids.len());
        for parent_id in parent_ids {
            let Some(parent) = table.definition(parent_id) else {
                continue;
            };
            let occurrences_in_parent = parent
                .members
                .iter()
                .filter(|member| {
                    matches!(
                        member.kind,
                        BlockMemberKind::NestedInstance { definition_id, .. }
                            if definition_id == def_id
                    )
                })
                .count();
            parents.push(NestedParentUsageV1 {
                definition_id: parent_id,
                name: parent.name.clone(),
                occurrences_in_parent,
            });
        }
        parents.sort_by(|a, b| {
            natural_cmp(&a.name, &b.name).then_with(|| a.definition_id.cmp(&b.definition_id))
        });
        parents
    }

    fn resolve_definition_names(table: &BlockTable, ids: &[DefinitionIdV1]) -> Vec<String> {
        let mut names: Vec<String> = ids
            .iter()
            .filter_map(|id| table.definition(*id).map(|d| d.name.clone()))
            .collect();
        names.sort_by(|a, b| natural_cmp(a, b));
        names
    }

    fn build_view(table: &BlockTable, query: &BlockQueryV1) -> BlockManagerViewV1 {
        let mut rows = Vec::new();
        for def in table.definitions() {
            let top_level_instances = table.top_level_use_count(def.id);
            let nested_instances = table.nested_use_count(def.id);
            let total_instances = table.total_use_count(def.id);
            let is_unused = total_instances == 0;
            if !query.show_unused && is_unused {
                continue;
            }
            let parent_ids = table.nested_parent_definitions(def.id);
            let is_nested_in_other = !parent_ids.is_empty();
            let is_nested_only = top_level_instances == 0 && is_nested_in_other;
            if !query.show_nested_members && is_nested_only {
                continue;
            }
            if !query.search.is_empty()
                && !wildcard_match_case_insensitive(&query.search, &def.name)
            {
                continue;
            }
            let nested_members = if query.show_nested_members {
                build_nested_members(table, def)
            } else {
                Vec::new()
            };
            rows.push(BlockRowV1 {
                definition_id: def.id,
                name: def.name.clone(),
                top_level_instances,
                nested_instances,
                total_instances,
                member_count: def.members.len(),
                is_unused,
                is_nested_in_other,
                nested_members,
            });
        }
        rows.sort_by(|a, b| {
            natural_cmp(&a.name, &b.name).then_with(|| a.definition_id.cmp(&b.definition_id))
        });
        BlockManagerViewV1 {
            query: query.clone(),
            rows,
            total_definitions: table.definition_count(),
        }
    }

    fn build_definition_info(
        table: &BlockTable,
        definition_id: DefinitionIdV1,
    ) -> Option<DefinitionInfoV1> {
        let def = table.definition(definition_id)?;
        let top_level_instances = table.top_level_use_count(definition_id);
        let nested_instances = table.nested_use_count(definition_id);
        let total_instances = table.total_use_count(definition_id);
        let nested_members = build_nested_members(table, def);
        let nested_in_parents = build_nested_parents(table, definition_id);

        let mut geometry_member_count = 0usize;
        let mut nested_member_count = 0usize;
        let mut member_breakdown = BTreeMap::new();
        for member in &def.members {
            let label = match member.kind {
                BlockMemberKind::Geometry { kind, .. } => {
                    geometry_member_count = geometry_member_count.saturating_add(1);
                    member_geometry_kind_label(kind).to_string()
                }
                BlockMemberKind::NestedInstance {
                    definition_id: child_id,
                    ..
                } => {
                    nested_member_count = nested_member_count.saturating_add(1);
                    let child_name = table
                        .definition(child_id)
                        .map(|d| d.name.as_str())
                        .unwrap_or("Unknown");
                    format!("NestedBlock ({child_name})")
                }
            };
            let entry = member_breakdown.entry(label).or_insert(0usize);
            *entry = entry.saturating_add(1);
        }
        Some(DefinitionInfoV1 {
            definition_id: def.id,
            name: def.name.clone(),
            description: def.description.clone(),
            url: def.url.clone(),
            url_description: def.url_description.clone(),
            base_point: def.base_point,
            link_mode: def.link_mode,
            link_path: def.link_path.clone(),
            top_level_instances,
            nested_instances,
            total_instances,
            member_count: def.members.len(),
            geometry_member_count,
            nested_member_count,
            member_breakdown,
            nested_members,
            nested_in_parents,
            is_unused: total_instances == 0,
        })
    }

    fn compute_purgeable_definitions(table: &BlockTable) -> Vec<(DefinitionIdV1, String)> {
        let mut scratch = table.clone();
        let mut to_purge = Vec::new();
        loop {
            let candidates: Vec<(DefinitionIdV1, String)> = scratch
                .definitions()
                .filter(|def| scratch.total_use_count(def.id) == 0)
                .map(|def| (def.id, def.name.clone()))
                .collect();
            if candidates.is_empty() {
                break;
            }
            let mut removed_any = false;
            for (def_id, name) in candidates {
                if scratch.remove_definition(def_id).is_ok() {
                    to_purge.push((def_id, name));
                    removed_any = true;
                }
            }
            if !removed_any {
                break;
            }
        }
        to_purge.sort_by(|a, b| natural_cmp(&a.1, &b.1).then_with(|| a.0.cmp(&b.0)));
        to_purge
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

    fn unique_duplicate_name(base_name: &str, table: &BlockTable) -> String {
        let trimmed = strip(base_name);
        let copy_suffix = " Copy";
        let max_base = MAX_BLOCK_NAME_BYTES.saturating_sub(copy_suffix.len());
        let prefix = strip(truncate_utf8_prefix(trimmed, max_base));
        let candidate = if prefix.is_empty() {
            "Copy".to_string()
        } else {
            format!("{prefix}{copy_suffix}")
        };
        if table.definition_by_name(&candidate).is_none() {
            return candidate;
        }
        let mut suffix = 2usize;
        loop {
            let numbered_suffix = format!(" Copy {suffix}");
            let max_numbered_base = MAX_BLOCK_NAME_BYTES.saturating_sub(numbered_suffix.len());
            let numbered_prefix = strip(truncate_utf8_prefix(trimmed, max_numbered_base));
            let numbered = if numbered_prefix.is_empty() {
                format!("Copy {suffix}")
            } else {
                format!("{numbered_prefix}{numbered_suffix}")
            };
            if table.definition_by_name(&numbered).is_none() {
                return numbered;
            }
            suffix = suffix.saturating_add(1);
        }
    }

    fn metadata_matches(
        def: &BlockDefinition,
        description: &str,
        url: &str,
        url_description: &str,
        base_point: [f64; 3],
        link_mode: BlockLinkMode,
        link_path: &Option<String>,
    ) -> bool {
        let [ax, ay, az] = def.base_point;
        let [bx, by, bz] = base_point;
        def.description == description
            && def.url == url
            && def.url_description == url_description
            && ax.to_bits() == bx.to_bits()
            && ay.to_bits() == by.to_bits()
            && az.to_bits() == bz.to_bits()
            && def.link_mode == link_mode
            && def.link_path == *link_path
    }

    fn validate_def_name_value(
        raw: &str,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<String, ErrorV1> {
        let trimmed = strip(raw);
        if trimmed.is_empty() {
            return Err(make_error(
                ErrorCodeV1::EmptyDefinitionName,
                corr,
                field,
                "BlockManager: block definition name cannot be empty",
                false,
            ));
        }
        if trimmed.len() > MAX_BLOCK_NAME_BYTES {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!(
                    "BlockManager: block definition name length {} exceeds limit {MAX_BLOCK_NAME_BYTES}",
                    trimmed.len()
                ),
                false,
            ));
        }
        normalize_definition_name(trimmed).map_err(|err| map_block_error(err, corr, field))
    }

    fn validate_metadata_fields(
        description: &str,
        url: &str,
        url_description: &str,
        base_point: [f64; 3],
        link_path: Option<&str>,
        payload_bytes: &mut usize,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if !base_point.iter().all(|v| v.is_finite()) {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                corr,
                FamilyFieldV1::Metadata,
                "BlockManager: metadata base_point contains non-finite coordinate",
                false,
            ));
        }
        for field_text in [
            Some(description),
            Some(url),
            Some(url_description),
            link_path,
        ]
        .into_iter()
        .flatten()
        {
            validate_text_field(field_text, payload_bytes, corr, FamilyFieldV1::Metadata)?;
            if field_text.len() > MAX_BLOCK_DESCRIPTION_BYTES {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Metadata,
                    format!(
                        "BlockManager: metadata text length {} exceeds limit {MAX_BLOCK_DESCRIPTION_BYTES}",
                        field_text.len()
                    ),
                    false,
                ));
            }
            if field_text.contains('\0') {
                return Err(make_error(
                    ErrorCodeV1::InvalidDefinitionName,
                    corr,
                    FamilyFieldV1::Metadata,
                    "BlockManager: metadata text must not contain NUL bytes",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn map_block_error(
        err: BlockError,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> ErrorV1 {
        let code = match err {
            BlockError::NilId | BlockError::DuplicateId => ErrorCodeV1::InvalidIdentity,
            BlockError::InvalidName => ErrorCodeV1::InvalidDefinitionName,
            BlockError::DuplicateName => ErrorCodeV1::DuplicateDefinitionName,
            BlockError::DefinitionNotFound | BlockError::InstanceNotFound => {
                ErrorCodeV1::DefinitionNotFound
            }
            BlockError::DefinitionInUse => ErrorCodeV1::DefinitionIsNested,
            BlockError::CycleDetected | BlockError::NestingDepthExceeded => {
                ErrorCodeV1::CyclicNesting
            }
            BlockError::CapacityExceeded => ErrorCodeV1::LimitExceeded,
            BlockError::InvalidTransform
            | BlockError::SingularTransform
            | BlockError::NonOrthogonalTransform
            | BlockError::InvalidMirrorNormal => ErrorCodeV1::NonFinite,
        };
        make_error(code, corr, field, format!("BlockManager: {err}"), false)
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

    fn is_nil_doc_id(id: [u8; 16]) -> bool {
        id == [0u8; 16]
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

    fn count_table_records(
        table: &BlockTable,
        corr: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let mut total = table.definition_count();
        for def in table.definitions() {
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
        total = total.checked_add(table.instance_count()).ok_or_else(|| {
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

    fn validate_table_bounds(
        table: &BlockTable,
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        let mut payload_bytes = 0usize;
        for def in table.definitions() {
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
            validate_text_field(
                &def.url_description,
                &mut payload_bytes,
                corr,
                FamilyFieldV1::Definitions,
            )?;
            if let Some(ref link_path) = def.link_path {
                validate_text_field(
                    link_path,
                    &mut payload_bytes,
                    corr,
                    FamilyFieldV1::Definitions,
                )?;
            }
            for member in &def.members {
                if let BlockMemberKind::NestedInstance {
                    definition_id: child_id,
                    ..
                } = member.kind
                {
                    if table.definition(child_id).is_none() {
                        return Err(make_error(
                            ErrorCodeV1::MissingNestedDefinition,
                            corr,
                            FamilyFieldV1::Definitions,
                            "nested block definition is missing from shared table",
                            false,
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn validate_operands(
        operands: &[OperandRefV1],
        corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        for op in operands {
            if op.object_id == NIL_ID {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "operand object_id must not be nil",
                    false,
                ));
            }
            if let Some(comp) = &op.component {
                if comp.owner_id == NIL_ID {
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
                ParsedInputV1::Action(BlockActionV1::UpdateMetadata {
                    description,
                    url,
                    url_description,
                    base_point,
                    link_path,
                    ..
                }) => {
                    validate_metadata_fields(
                        description,
                        url,
                        url_description,
                        *base_point,
                        link_path.as_deref(),
                        &mut payload_bytes,
                        corr,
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
                if let FamilyServiceResultV1::BlockStateVerified { table } = &reply.result {
                    let records = count_table_records(table, corr)?;
                    if records > MAX_TOTAL_RECORDS {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::ServiceReply,
                            "service reply record count exceeds V1 limit",
                            false,
                        ));
                    }
                    validate_table_bounds(table, corr)?;
                }
            }
        }
        Ok(())
    }
}
