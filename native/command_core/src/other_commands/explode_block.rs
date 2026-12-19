// SPDX-License-Identifier: GPL-3.0-or-later

//! Offline native V1 command-state and planning foundation for `ExplodeBlock`
//! (Issue `#993`).
//!
//! # Honest Activation Boundary
//!
//! This module is an **offline Rust library foundation** under
//! `other_commands::explode_block::v1`. `ExplodeBlock` is not yet registered in
//! `narwhal3d/commands.py` (`BASE` / `LATE` / `command_registry_*.tsv`), so this
//! module does **not** allocate a production `CommandId`, set `Executor::Native`,
//! add C ABI exports, modify `catalog.rs` or `engine.rs`, or touch any Python
//! files.
//!
//! # OURS Compatibility Choices
//!
//! - `AllBlocks=No` (default): explodes each selected block instance one level,
//!   emitting nested sub-instances with composed `outer * inner` transforms.
//! - `AllBlocks=Yes`: explodes each selected block instance and all nested
//!   sub-blocks recursively down to plain geometry objects.
//! - `GroupOutput=No` (default): exploded outputs are ungrouped.
//! - `GroupOutput=Yes`: each selected block instance's exploded outputs are
//!   placed in a distinct new group (one group per selected instance).
//! - Non-block-instance objects in the selection are ignored with an explicit
//!   count message; selecting zero block instances exits with `NoChange` and
//!   creates no Undo record.
//! - Cancelling at any live prompt (`AwaitInput` or `AwaitService`) leaves the
//!   document unchanged and creates no Undo record.
//! - Committing a `Ready` plan carries `HistoryIntentV1::ExistingSingleRecordOnApply`
//!   for a single Undo step.

/// Version 1 offline Rust contract for `ExplodeBlock`.
pub mod v1 {
    use crate::protocol::{strip, Descriptor, OptionKind, OptionSpec, StepKind, Value};
    use std::collections::{BTreeMap, BTreeSet};

    /// Required V1 schema version for all inputs, events, service messages,
    /// steps, plans, and errors.
    pub const SCHEMA_VERSION_V1: u32 = 1;

    /// OURS V1 resource limit: maximum total records across nested lists.
    pub const MAX_RECORDS_V1: usize = 65_536;

    /// OURS V1 resource limit: maximum planned output items across one `PlanV1`.
    pub const MAX_OUTPUT_INSTANCES_V1: usize = 65_536;

    /// OURS V1 resource limit: maximum UTF-8 byte length for any text field.
    pub const MAX_TEXT_BYTES_V1: usize = 16_384;

    /// OURS V1 resource limit: maximum aggregate UTF-8/token payload bytes.
    pub const MAX_PAYLOAD_BYTES_V1: usize = 33_554_432;

    /// Default maximum nesting depth for recursive block explosion.
    pub const DEFAULT_MAX_DEPTH_V1: usize = 64;

    /// Upper ceiling for configurable maximum nesting depth.
    pub const MAX_DEPTH_CEILING_V1: usize = 256;

    /// Determinant magnitude threshold below which a linear 3x3 block is singular.
    pub const SINGULAR_DET_THRESHOLD_V1: f64 = 1e-30;

    /// Prompt displayed while selecting block instances.
    pub const EXPLODE_BLOCK_SELECT_PROMPT: &str = "Select block instances to explode:";

    /// Three-dimensional point or vector `[x, y, z]`.
    pub type Point3 = [f64; 3];

    /// Row-major 4x4 affine transformation matrix.
    pub type TransformMatrixV1 = [f64; 16];

    /// Non-nil 16-byte stable object identifier.
    pub type ObjectIdV1 = [u8; 16];

    /// Non-nil 16-byte stable block definition identifier.
    pub type BlockDefIdV1 = [u8; 16];

    /// Non-nil 16-byte stable group identifier.
    pub type GroupIdV1 = [u8; 16];

    const NIL_ID: [u8; 16] = [0u8; 16];

    fn is_nil_id(id: [u8; 16]) -> bool {
        id == NIL_ID
    }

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

    /// Operation admitted by this family.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExplodeBlockOperationV1 {
        ExplodeBlock,
    }

    impl ExplodeBlockOperationV1 {
        /// Canonical command name.
        pub const fn command_name(self) -> &'static str {
            match self {
                Self::ExplodeBlock => "ExplodeBlock",
            }
        }

        /// Builds the matching `protocol::Descriptor` for `ExplodeBlock`.
        pub fn descriptor(self) -> Descriptor {
            Descriptor {
                name: self.command_name().to_string(),
                steps: vec![(
                    EXPLODE_BLOCK_SELECT_PROMPT.to_string(),
                    StepKind::ObjectsMulti,
                )],
                variable_points: false,
                options: vec![
                    OptionSpec {
                        name: "AllBlocks".to_string(),
                        kind: OptionKind::Toggle,
                        default: Some(Value::Bool(false)),
                    },
                    OptionSpec {
                        name: "GroupOutput".to_string(),
                        kind: OptionKind::Toggle,
                        default: Some(Value::Bool(false)),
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

    /// Command options for `ExplodeBlock`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
    pub struct ExplodeBlockOptionsV1 {
        /// When `true` (`AllBlocks=Yes`), explode all nested block instances recursively.
        /// When `false` (`AllBlocks=No`, default), explode selected instances one level.
        pub all_blocks: bool,
        /// When `true` (`GroupOutput=Yes`), assign one distinct new group per selected instance.
        pub group_output: bool,
    }

    /// Whether a document object is a block instance or a plain non-instance object.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum DocumentObjectKindV1 {
        PlainGeometry,
        BlockInstance {
            block_def_id: BlockDefIdV1,
            transform: TransformMatrixV1,
        },
    }

    /// Authoritative immutable document object fact supplied at `Session::begin`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct DocumentObjectFactV1 {
        pub operand: OperandRefV1,
        pub kind: DocumentObjectKindV1,
    }

    /// Family-specific initial snapshot for [`Session::begin`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct FamilyInputV1 {
        pub operation: ExplodeBlockOperationV1,
        pub document_objects: Vec<DocumentObjectFactV1>,
        pub preselected_ids: Vec<ObjectIdV1>,
        pub options: ExplodeBlockOptionsV1,
        pub max_depth: usize,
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

    /// Family-specific option and selection actions.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyOptionActionV1 {
        SelectIds(Vec<ObjectIdV1>),
        SetAllBlocks(bool),
        SetGroupOutput(bool),
        ConfirmSelection,
        Cancel,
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
        Family(FamilyOptionActionV1),
    }

    /// Service kind discriminator for [`ServiceCorrelationV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyServiceKindV1 {
        ResolveExplodeBlock,
        /// OURS: distinct kind discriminator for wrong-kind refusal testing.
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

    /// Family-specific service request payload.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ResolveExplodeBlockRequestV1 {
        pub instance_ids: Vec<ObjectIdV1>,
        pub all_blocks: bool,
        pub group_output: bool,
        pub max_depth: usize,
        pub ignored_non_instance_count: usize,
    }

    /// Service request wrapper emitted via [`StepOutcomeV1::AwaitService`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyServiceRequestV1 {
        ResolveExplodeBlock(ResolveExplodeBlockRequestV1),
    }

    /// Versioned service request emitted by a session.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceRequestV1 {
        pub schema_version: u32,
        pub correlation: ServiceCorrelationV1,
        pub request: FamilyServiceRequestV1,
    }

    /// Surface face topology discriminator carried by exact exploded solid summaries.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    pub enum SurfaceKindV1 {
        Plane,
        Cylinder,
        Cone,
        Sphere,
        Torus,
        BSpline,
    }

    /// Exactness facts for a transformed plain geometry output.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ExplodedGeometryFactsV1 {
        pub is_mesh: bool,
        pub is_rational_nurbs_ellipse: bool,
        pub airtight: bool,
        pub volume: Option<f64>,
        pub face_counts: BTreeMap<SurfaceKindV1, usize>,
    }

    /// Whether an exploded output item is plain geometry or a nested instance (`AllBlocks=No`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ExplodedItemKindV1 {
        PlainGeometry,
        NestedBlockInstance { block_def_id: BlockDefIdV1 },
    }

    /// One transformed output item produced by exploding a block instance.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ExplodedOutputItemV1 {
        pub source_member_id: ObjectIdV1,
        pub kind: ExplodedItemKindV1,
        pub composed_transform: TransformMatrixV1,
        pub geometry_facts: Option<ExplodedGeometryFactsV1>,
    }

    /// All exploded items produced for one selected source instance, with optional group ID.
    #[derive(Clone, Debug, PartialEq)]
    pub struct ExplodedGroupOutputV1 {
        pub source_instance_id: ObjectIdV1,
        pub group_id: Option<GroupIdV1>,
        pub items: Vec<ExplodedOutputItemV1>,
    }

    /// Family-specific service reply payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyServiceResultV1 {
        ExplodeBlockResolved {
            exploded_groups: Vec<ExplodedGroupOutputV1>,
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

    /// Event payload distinguishing parsed user input from a correlated service reply.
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

    /// Prompt snapshot returned while awaiting selection or option input.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct FamilyPromptV1 {
        pub prompt: String,
        pub all_blocks: bool,
        pub group_output: bool,
        pub staged_instance_ids: Vec<ObjectIdV1>,
        pub ignored_non_instance_count: usize,
        pub status_message: Option<String>,
    }

    /// Declared session actions offered at an interactive prompt.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum ActionV1 {
        SetAllBlocks,
        SetGroupOutput,
        ConfirmSelection,
        Cancel,
    }

    /// Explicit no-change completion reasons (no plan emitted, no Undo record).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum FamilyNoChangeV1 {
        NoInstancesSelected {
            ignored_non_instance_count: usize,
            message: String,
        },
    }

    /// Document history-record intent carried by [`PlanV1`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum HistoryIntentV1 {
        NoNewRecord,
        ExistingSingleRecordOnApply,
    }

    /// Family-specific immutable plan payload.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FamilyPlanV1 {
        ExplodeBlock {
            all_blocks: bool,
            group_output: bool,
            ignored_non_instance_count: usize,
            status_message: Option<String>,
            exploded_groups: Vec<ExplodedGroupOutputV1>,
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

    impl PlanV1 {
        /// Validates schema version, identity, single Undo intent, resource bounds,
        /// group-output invariants, exactness invariants, and affine transforms.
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
            validate_correlation(&self.correlation, corr)?;
            if self.history_intent != HistoryIntentV1::ExistingSingleRecordOnApply {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::HistoryIntent,
                    "ExplodeBlock plan requires ExistingSingleRecordOnApply history intent",
                    false,
                ));
            }
            validate_operands(&self.expected_operands, corr)?;
            if self.consume_ids.is_empty() {
                return Err(make_error(
                    ErrorCodeV1::NoInstancesSelected,
                    corr,
                    FamilyFieldV1::ConsumeIds,
                    "ExplodeBlock plan requires at least one consumed instance ID",
                    false,
                ));
            }

            let mut seen_consume = BTreeSet::new();
            for &id in &self.consume_ids {
                if is_nil_id(id) || !seen_consume.insert(id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ConsumeIds,
                        "consume_ids must be non-nil and unique",
                        false,
                    ));
                }
            }
            let operand_ids: Vec<ObjectIdV1> =
                self.expected_operands.iter().map(|o| o.object_id).collect();
            if operand_ids != self.consume_ids {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    corr,
                    FamilyFieldV1::Operands,
                    "expected_operands must match consume_ids in exact order",
                    false,
                ));
            }

            let FamilyPlanV1::ExplodeBlock {
                all_blocks,
                group_output,
                ignored_non_instance_count: _,
                status_message,
                exploded_groups,
            } = &self.family;

            if let Some(msg) = status_message {
                let mut payload_bytes = 0usize;
                validate_text_field(msg, &mut payload_bytes, corr, FamilyFieldV1::Plan)?;
            }

            if exploded_groups.len() != self.consume_ids.len() {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    corr,
                    FamilyFieldV1::Plan,
                    "exploded_groups count must match consumed instance count",
                    false,
                ));
            }

            let mut total_items: usize = 0;
            let mut seen_group_ids = BTreeSet::new();
            for (group, &expected_source_id) in exploded_groups.iter().zip(self.consume_ids.iter())
            {
                if group.source_instance_id != expected_source_id {
                    return Err(make_error(
                        ErrorCodeV1::ReplyMismatch,
                        corr,
                        FamilyFieldV1::Plan,
                        "exploded group source_instance_id does not match consume_ids",
                        false,
                    ));
                }
                if *group_output {
                    let Some(gid) = group.group_id else {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::GroupOutput,
                            "GroupOutput=Yes requires a non-nil group_id for each instance",
                            false,
                        ));
                    };
                    if is_nil_id(gid) || !seen_group_ids.insert(gid) {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::GroupOutput,
                            "GroupOutput=Yes requires distinct non-nil group_id per instance",
                            false,
                        ));
                    }
                } else if group.group_id.is_some() {
                    return Err(make_error(
                        ErrorCodeV1::ReplyMismatch,
                        corr,
                        FamilyFieldV1::GroupOutput,
                        "GroupOutput=No must not emit group IDs",
                        false,
                    ));
                }

                total_items = total_items.checked_add(group.items.len()).ok_or_else(|| {
                    make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Plan,
                        "exploded output item count overflows",
                        false,
                    )
                })?;
                if total_items > MAX_OUTPUT_INSTANCES_V1 {
                    return Err(make_error(
                        ErrorCodeV1::LimitExceeded,
                        corr,
                        FamilyFieldV1::Plan,
                        format!(
                            "exploded output item count {total_items} exceeds V1 limit {MAX_OUTPUT_INSTANCES_V1}"
                        ),
                        false,
                    ));
                }

                for item in &group.items {
                    validate_exploded_item(item, *all_blocks, corr, FamilyFieldV1::Plan)?;
                }
            }

            let operand_records = count_operand_records(&self.expected_operands, corr)?;
            let total_records = checked_sum(
                &[
                    operand_records,
                    self.consume_ids.len(),
                    exploded_groups.len(),
                    total_items,
                ],
                corr,
                FamilyFieldV1::Plan,
            )?;
            if total_records > MAX_RECORDS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Plan,
                    format!("plan record count {total_records} exceeds V1 limit {MAX_RECORDS_V1}"),
                    false,
                ));
            }

            Ok(())
        }
    }

    /// Typed error codes for structural, correlation, service, and `ExplodeBlock` rejections.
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
        InvalidTransform,
        LimitExceeded,
        UnsupportedRoute,
        AlreadyComplete,
        MissingObject,
        NoInstancesSelected,
        CycleDetected,
        MaxDepthExceeded,
        MeshFallbackForbidden,
    }

    /// Field locator identifying which part of an envelope or state caused an error.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FamilyFieldV1 {
        SchemaVersion,
        Correlation,
        Operands,
        Frame,
        DocumentObjects,
        PreselectedIds,
        Options,
        GroupOutput,
        MaxDepth,
        Transform,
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

    impl ErrorV1 {
        /// Structural validation of an error record.
        pub fn validate(&self) -> Result<(), ErrorV1> {
            if self.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    self.correlation,
                    FamilyFieldV1::SchemaVersion,
                    "ExplodeBlock: unsupported error schema version",
                    false,
                ));
            }
            if self.diagnostic.len() > MAX_TEXT_BYTES_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    self.correlation,
                    FamilyFieldV1::Session,
                    "ExplodeBlock: error diagnostic exceeds text limit",
                    false,
                ));
            }
            if let Some(c) = self.correlation {
                validate_correlation(&c, self.correlation)?;
            }
            Ok(())
        }
    }

    /// Typed transition outcome returned inside [`StepV1`].
    #[derive(Clone, Debug, PartialEq)]
    #[allow(clippy::large_enum_variant)] // V1 contract returns typed steps by value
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

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct PendingService {
        correlation: ServiceCorrelationV1,
        instance_ids: Vec<ObjectIdV1>,
        all_blocks: bool,
        group_output: bool,
        ignored_non_instance_count: usize,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Phase {
        AwaitSelection {
            staged_instance_ids: Vec<ObjectIdV1>,
            ignored_non_instance_ids: BTreeSet<ObjectIdV1>,
        },
        AwaitService(PendingService),
        Closed,
    }

    /// Independent offline state machine for `ExplodeBlock`.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Session {
        session_id: u64,
        document_id: [u8; 16],
        document_revision: u64,
        last_request_id: u64,
        next_service_request_id: u64,
        options: ExplodeBlockOptionsV1,
        max_depth: usize,
        document_objects: BTreeMap<ObjectIdV1, DocumentObjectFactV1>,
        phase: Phase,
    }

    impl Session {
        /// Validates the initial snapshot and constructs an independent `Session`
        /// together with its first [`StepV1`].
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
            validate_correlation(&input.correlation, corr)?;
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
                validate_frame(frame, corr)?;
            }
            if input.family.max_depth == 0 || input.family.max_depth > MAX_DEPTH_CEILING_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::MaxDepth,
                    format!(
                        "max_depth {} must be within 1..={MAX_DEPTH_CEILING_V1}",
                        input.family.max_depth
                    ),
                    false,
                ));
            }

            let operand_records = count_operand_records(&input.operands, corr)?;
            let fact_components = input
                .family
                .document_objects
                .iter()
                .filter(|f| f.operand.component.is_some())
                .count();
            let fact_records = checked_sum(
                &[input.family.document_objects.len(), fact_components],
                corr,
                FamilyFieldV1::DocumentObjects,
            )?;
            let total_records = checked_sum(
                &[
                    operand_records,
                    fact_records,
                    input.family.preselected_ids.len(),
                ],
                corr,
                FamilyFieldV1::Input,
            )?;
            if total_records > MAX_RECORDS_V1 {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    FamilyFieldV1::Input,
                    format!("input record count {total_records} exceeds V1 limit {MAX_RECORDS_V1}"),
                    false,
                ));
            }

            validate_operands(&input.operands, corr)?;
            let mut document_objects = BTreeMap::new();
            for fact in &input.family.document_objects {
                if is_nil_id(fact.operand.object_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::DocumentObjects,
                        "document object_id must be non-nil",
                        false,
                    ));
                }
                if fact.operand.component.is_some() {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        corr,
                        FamilyFieldV1::DocumentObjects,
                        "ExplodeBlock operates on top-level objects, not sub-object components",
                        false,
                    ));
                }
                if let DocumentObjectKindV1::BlockInstance {
                    block_def_id,
                    transform,
                } = fact.kind
                {
                    if is_nil_id(block_def_id) {
                        return Err(make_error(
                            ErrorCodeV1::InvalidIdentity,
                            corr,
                            FamilyFieldV1::DocumentObjects,
                            "block_def_id must be non-nil",
                            false,
                        ));
                    }
                    validate_affine_matrix(&transform, corr, FamilyFieldV1::Transform)?;
                }
                if document_objects
                    .insert(fact.operand.object_id, *fact)
                    .is_some()
                {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::DocumentObjects,
                        "duplicate object_id in document_objects",
                        false,
                    ));
                }
            }

            // Cross-check input.operands revisions against document_objects.
            for op in &input.operands {
                if let Some(fact) = document_objects.get(&op.object_id) {
                    if fact.operand.revision != op.revision {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            corr,
                            FamilyFieldV1::Operands,
                            "preselected operand revision disagrees with document_objects",
                            false,
                        ));
                    }
                } else {
                    return Err(make_error(
                        ErrorCodeV1::MissingObject,
                        corr,
                        FamilyFieldV1::Operands,
                        "preselected operand is missing from document_objects",
                        false,
                    ));
                }
            }

            for &id in &input.family.preselected_ids {
                if is_nil_id(id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::PreselectedIds,
                        "preselected_ids must be non-nil",
                        false,
                    ));
                }
                if !document_objects.contains_key(&id) {
                    return Err(make_error(
                        ErrorCodeV1::MissingObject,
                        corr,
                        FamilyFieldV1::PreselectedIds,
                        "preselected object ID is missing from document_objects",
                        false,
                    ));
                }
            }

            let descriptor = input.family.operation.descriptor();
            if descriptor.validate().is_err() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Session,
                    "internal descriptor validation failed",
                    false,
                ));
            }

            let mut session = Self {
                session_id: input.correlation.session_id,
                document_id: input.correlation.document_id,
                document_revision: input.correlation.document_revision,
                last_request_id: 1,
                next_service_request_id: 1,
                options: input.family.options,
                max_depth: input.family.max_depth,
                document_objects,
                phase: Phase::AwaitSelection {
                    staged_instance_ids: Vec::new(),
                    ignored_non_instance_ids: BTreeSet::new(),
                },
            };

            let initial_ids: Vec<ObjectIdV1> = if !input.family.preselected_ids.is_empty() {
                input.family.preselected_ids
            } else {
                input.operands.iter().map(|o| o.object_id).collect()
            };

            if !initial_ids.is_empty() {
                let mut staged = Vec::new();
                let mut ignored = 0usize;
                let mut seen = BTreeSet::new();
                for id in initial_ids {
                    if !seen.insert(id) {
                        continue;
                    }
                    if let Some(fact) = session.document_objects.get(&id) {
                        match fact.kind {
                            DocumentObjectKindV1::BlockInstance { .. } => staged.push(id),
                            DocumentObjectKindV1::PlainGeometry => {
                                ignored = ignored.saturating_add(1);
                            }
                        }
                    }
                }
                if staged.is_empty() {
                    session.phase = Phase::Closed;
                    let step = StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation: input.correlation,
                        outcome: StepOutcomeV1::NoChange {
                            reason: FamilyNoChangeV1::NoInstancesSelected {
                                ignored_non_instance_count: ignored,
                                message: no_instances_message(ignored),
                            },
                        },
                    };
                    return Ok((session, step));
                }
                let request = session.issue_service_request(staged, ignored)?;
                let step = StepV1 {
                    schema_version: SCHEMA_VERSION_V1,
                    correlation: input.correlation,
                    outcome: StepOutcomeV1::AwaitService { request },
                };
                return Ok((session, step));
            }

            let step = StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation: input.correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: session.prompt_snapshot(&[], 0),
                    diagnostic: None,
                    actions: default_actions(),
                },
            };
            Ok((session, step))
        }

        /// Advances the session by one event. Rejected events (`Err`) leave the
        /// session and its request watermark completely unchanged.
        pub fn feed(&mut self, event: EventV1) -> Result<StepV1, ErrorV1> {
            if matches!(self.phase, Phase::Closed) {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Session,
                    "ExplodeBlock: session is already complete",
                    false,
                ));
            }
            if event.schema_version != SCHEMA_VERSION_V1 {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedVersion,
                    Some(event.correlation),
                    FamilyFieldV1::SchemaVersion,
                    format!(
                        "unsupported EventV1 schema_version {}; expected {}",
                        event.schema_version, SCHEMA_VERSION_V1
                    ),
                    false,
                ));
            }
            validate_event_value(&event.value, Some(event.correlation))?;
            validate_correlation(&event.correlation, Some(event.correlation))?;

            if event.correlation.session_id != self.session_id
                || event.correlation.document_id != self.document_id
            {
                return Err(make_error(
                    ErrorCodeV1::InvalidIdentity,
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    "event session_id or document_id does not match this session",
                    false,
                ));
            }
            if event.correlation.document_revision != self.document_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(event.correlation),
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
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    "request_id counter overflow",
                    false,
                )
            })?;
            if event.correlation.request_id <= self.last_request_id {
                return Err(make_error(
                    ErrorCodeV1::DuplicateRequest,
                    Some(event.correlation),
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
                    Some(event.correlation),
                    FamilyFieldV1::Correlation,
                    format!(
                        "expected next request_id {}, got {}",
                        expected_request_id, event.correlation.request_id
                    ),
                    false,
                ));
            }

            let mut next = self.clone();
            next.last_request_id = event.correlation.request_id;
            let step = match event.value {
                EventValueV1::Parsed(parsed) => next.handle_parsed(event.correlation, parsed)?,
                EventValueV1::ServiceReply(reply) => {
                    next.handle_service_reply(event.correlation, reply)?
                }
            };
            *self = next;
            Ok(step)
        }

        /// True once the session is closed and cannot advance further.
        pub fn is_closed(&self) -> bool {
            matches!(self.phase, Phase::Closed)
        }

        /// Last accepted request ID watermark.
        pub const fn last_request_id(&self) -> u64 {
            self.last_request_id
        }

        fn last_correlation(&self) -> CorrelationV1 {
            CorrelationV1 {
                session_id: self.session_id,
                request_id: self.last_request_id,
                document_id: self.document_id,
                document_revision: self.document_revision,
            }
        }

        fn prompt_snapshot(
            &self,
            staged_instance_ids: &[ObjectIdV1],
            ignored_non_instance_count: usize,
        ) -> FamilyPromptV1 {
            FamilyPromptV1 {
                prompt: EXPLODE_BLOCK_SELECT_PROMPT.to_string(),
                all_blocks: self.options.all_blocks,
                group_output: self.options.group_output,
                staged_instance_ids: staged_instance_ids.to_vec(),
                ignored_non_instance_count,
                status_message: ignored_message(ignored_non_instance_count),
            }
        }

        fn issue_service_request(
            &mut self,
            instance_ids: Vec<ObjectIdV1>,
            ignored_non_instance_count: usize,
        ) -> Result<ServiceRequestV1, ErrorV1> {
            let min_plan_records = instance_ids.len().checked_mul(3);
            if min_plan_records.is_none_or(|n| n > MAX_RECORDS_V1) {
                return Err(make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Plan,
                    format!(
                        "selected instance count {} exceeds minimum plan record limit {MAX_RECORDS_V1}",
                        instance_ids.len()
                    ),
                    false,
                ));
            }
            let service_request_id = self.next_service_request_id;
            let next_id = service_request_id.checked_add(1).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    Some(self.last_correlation()),
                    FamilyFieldV1::Session,
                    "service_request_id counter overflow",
                    false,
                )
            })?;
            let correlation = ServiceCorrelationV1 {
                session_id: self.session_id,
                service_request_id,
                document_id: self.document_id,
                base_revision: self.document_revision,
                kind: FamilyServiceKindV1::ResolveExplodeBlock,
            };
            let request = ServiceRequestV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                request: FamilyServiceRequestV1::ResolveExplodeBlock(
                    ResolveExplodeBlockRequestV1 {
                        instance_ids: instance_ids.clone(),
                        all_blocks: self.options.all_blocks,
                        group_output: self.options.group_output,
                        max_depth: self.max_depth,
                        ignored_non_instance_count,
                    },
                ),
            };
            self.next_service_request_id = next_id;
            self.phase = Phase::AwaitService(PendingService {
                correlation,
                instance_ids,
                all_blocks: self.options.all_blocks,
                group_output: self.options.group_output,
                ignored_non_instance_count,
            });
            Ok(request)
        }

        fn handle_parsed(
            &mut self,
            correlation: CorrelationV1,
            parsed: ParsedInputV1,
        ) -> Result<StepV1, ErrorV1> {
            if matches!(self.phase, Phase::AwaitService(_)) {
                return match parsed {
                    ParsedInputV1::Cancel
                    | ParsedInputV1::Family(FamilyOptionActionV1::Cancel) => {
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
                        "session is awaiting a service reply; only the pending reply or Cancel is accepted",
                        false,
                    )),
                };
            }

            let Phase::AwaitSelection {
                mut staged_instance_ids,
                mut ignored_non_instance_ids,
            } = self.phase.clone()
            else {
                return Err(make_error(
                    ErrorCodeV1::AlreadyComplete,
                    Some(correlation),
                    FamilyFieldV1::Session,
                    "session is not awaiting input",
                    false,
                ));
            };
            let ignored_non_instance_count = ignored_non_instance_ids.len();

            match parsed {
                ParsedInputV1::Cancel | ParsedInputV1::Family(FamilyOptionActionV1::Cancel) => {
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Cancelled,
                    })
                }
                ParsedInputV1::Enter
                | ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection) => {
                    if staged_instance_ids.is_empty() {
                        self.phase = Phase::Closed;
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::NoChange {
                                reason: FamilyNoChangeV1::NoInstancesSelected {
                                    ignored_non_instance_count,
                                    message: no_instances_message(ignored_non_instance_count),
                                },
                            },
                        });
                    }
                    if staged_instance_ids
                        .len()
                        .checked_mul(3)
                        .is_none_or(|n| n > MAX_RECORDS_V1)
                    {
                        let diagnostic = make_error(
                            ErrorCodeV1::LimitExceeded,
                            Some(correlation),
                            FamilyFieldV1::Plan,
                            format!(
                                "selected instance count {} exceeds minimum plan record limit {MAX_RECORDS_V1}",
                                staged_instance_ids.len()
                            ),
                            true,
                        );
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.prompt_snapshot(
                                    &staged_instance_ids,
                                    ignored_non_instance_count,
                                ),
                                diagnostic: Some(diagnostic),
                                actions: default_actions(),
                            },
                        });
                    }
                    let request = self
                        .issue_service_request(staged_instance_ids, ignored_non_instance_count)?;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitService { request },
                    })
                }
                ParsedInputV1::Family(FamilyOptionActionV1::SetAllBlocks(val)) => {
                    self.options.all_blocks = val;
                    self.phase = Phase::AwaitSelection {
                        staged_instance_ids: staged_instance_ids.clone(),
                        ignored_non_instance_ids,
                    };
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self
                                .prompt_snapshot(&staged_instance_ids, ignored_non_instance_count),
                            diagnostic: None,
                            actions: default_actions(),
                        },
                    })
                }
                ParsedInputV1::Family(FamilyOptionActionV1::SetGroupOutput(val)) => {
                    self.options.group_output = val;
                    self.phase = Phase::AwaitSelection {
                        staged_instance_ids: staged_instance_ids.clone(),
                        ignored_non_instance_ids,
                    };
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self
                                .prompt_snapshot(&staged_instance_ids, ignored_non_instance_count),
                            diagnostic: None,
                            actions: default_actions(),
                        },
                    })
                }
                ParsedInputV1::Text(raw) => {
                    let word = strip(&raw);
                    if let Some(val) =
                        parse_toggle_option(word, "AllBlocks", self.options.all_blocks)
                    {
                        self.options.all_blocks = val;
                        self.phase = Phase::AwaitSelection {
                            staged_instance_ids: staged_instance_ids.clone(),
                            ignored_non_instance_ids,
                        };
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.prompt_snapshot(
                                    &staged_instance_ids,
                                    ignored_non_instance_count,
                                ),
                                diagnostic: None,
                                actions: default_actions(),
                            },
                        });
                    }
                    if let Some(val) =
                        parse_toggle_option(word, "GroupOutput", self.options.group_output)
                    {
                        self.options.group_output = val;
                        self.phase = Phase::AwaitSelection {
                            staged_instance_ids: staged_instance_ids.clone(),
                            ignored_non_instance_ids,
                        };
                        return Ok(StepV1 {
                            schema_version: SCHEMA_VERSION_V1,
                            correlation,
                            outcome: StepOutcomeV1::AwaitInput {
                                prompt: self.prompt_snapshot(
                                    &staged_instance_ids,
                                    ignored_non_instance_count,
                                ),
                                diagnostic: None,
                                actions: default_actions(),
                            },
                        });
                    }
                    let diagnostic = make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::Options,
                        "ExplodeBlock: select block instances or set AllBlocks / GroupOutput",
                        true,
                    );
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self
                                .prompt_snapshot(&staged_instance_ids, ignored_non_instance_count),
                            diagnostic: Some(diagnostic),
                            actions: default_actions(),
                        },
                    })
                }
                ParsedInputV1::Family(FamilyOptionActionV1::SelectIds(ids)) => self
                    .stage_selection(
                        correlation,
                        &mut staged_instance_ids,
                        &mut ignored_non_instance_ids,
                        &ids,
                        None,
                    ),
                ParsedInputV1::Select(operands) => {
                    let ids: Vec<ObjectIdV1> = operands.iter().map(|o| o.object_id).collect();
                    self.stage_selection(
                        correlation,
                        &mut staged_instance_ids,
                        &mut ignored_non_instance_ids,
                        &ids,
                        Some(&operands),
                    )
                }
                ParsedInputV1::Point(_) | ParsedInputV1::Scalar(_) => {
                    let diagnostic = make_error(
                        ErrorCodeV1::UnsupportedRoute,
                        Some(correlation),
                        FamilyFieldV1::Input,
                        "ExplodeBlock: select block instances, toggle options, Enter/ConfirmSelection, or Cancel",
                        true,
                    );
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::AwaitInput {
                            prompt: self
                                .prompt_snapshot(&staged_instance_ids, ignored_non_instance_count),
                            diagnostic: Some(diagnostic),
                            actions: default_actions(),
                        },
                    })
                }
            }
        }

        fn stage_selection(
            &mut self,
            correlation: CorrelationV1,
            staged_instance_ids: &mut Vec<ObjectIdV1>,
            ignored_non_instance_ids: &mut BTreeSet<ObjectIdV1>,
            candidate_ids: &[ObjectIdV1],
            operands: Option<&[OperandRefV1]>,
        ) -> Result<StepV1, ErrorV1> {
            if let Some(ops) = operands {
                for op in ops {
                    let Some(fact) = self.document_objects.get(&op.object_id) else {
                        return Err(make_error(
                            ErrorCodeV1::MissingObject,
                            Some(correlation),
                            FamilyFieldV1::Operands,
                            "selected operand is not present in document_objects",
                            false,
                        ));
                    };
                    if fact.operand.revision != op.revision {
                        return Err(make_error(
                            ErrorCodeV1::StaleRevision,
                            Some(correlation),
                            FamilyFieldV1::Operands,
                            "selected operand revision disagrees with document_objects",
                            false,
                        ));
                    }
                }
            } else {
                for &id in candidate_ids {
                    if !self.document_objects.contains_key(&id) {
                        return Err(make_error(
                            ErrorCodeV1::MissingObject,
                            Some(correlation),
                            FamilyFieldV1::Input,
                            "selected object ID is not present in document_objects",
                            false,
                        ));
                    }
                }
            }

            let mut existing: BTreeSet<ObjectIdV1> = staged_instance_ids.iter().copied().collect();
            let mut batch_ignored = 0usize;
            for &id in candidate_ids {
                if let Some(fact) = self.document_objects.get(&id) {
                    match fact.kind {
                        DocumentObjectKindV1::BlockInstance { .. } => {
                            if existing.insert(id) {
                                staged_instance_ids.push(id);
                            }
                        }
                        DocumentObjectKindV1::PlainGeometry => {
                            if ignored_non_instance_ids.insert(id) {
                                batch_ignored = batch_ignored.saturating_add(1);
                            }
                        }
                    }
                }
            }

            let ignored_non_instance_count = ignored_non_instance_ids.len();
            self.phase = Phase::AwaitSelection {
                staged_instance_ids: staged_instance_ids.clone(),
                ignored_non_instance_ids: ignored_non_instance_ids.clone(),
            };

            let diagnostic = if staged_instance_ids.is_empty() && batch_ignored > 0 {
                Some(make_error(
                    ErrorCodeV1::NoInstancesSelected,
                    Some(correlation),
                    FamilyFieldV1::Input,
                    no_instances_message(ignored_non_instance_count),
                    true,
                ))
            } else {
                None
            };

            Ok(StepV1 {
                schema_version: SCHEMA_VERSION_V1,
                correlation,
                outcome: StepOutcomeV1::AwaitInput {
                    prompt: self.prompt_snapshot(staged_instance_ids, ignored_non_instance_count),
                    diagnostic,
                    actions: default_actions(),
                },
            })
        }

        fn handle_service_reply(
            &mut self,
            correlation: CorrelationV1,
            reply: ServiceReplyV1,
        ) -> Result<StepV1, ErrorV1> {
            let pending = match &self.phase {
                Phase::AwaitService(pending) => pending.clone(),
                Phase::AwaitSelection { .. } => {
                    return Err(make_error(
                        ErrorCodeV1::UnexpectedService,
                        Some(correlation),
                        FamilyFieldV1::ServiceReply,
                        "received unsolicited service reply while no service request is pending",
                        false,
                    ));
                }
                Phase::Closed => {
                    return Err(make_error(
                        ErrorCodeV1::AlreadyComplete,
                        Some(correlation),
                        FamilyFieldV1::Session,
                        "session is already complete",
                        false,
                    ));
                }
            };

            if reply.correlation.base_revision != pending.correlation.base_revision {
                return Err(make_error(
                    ErrorCodeV1::StaleRevision,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    format!(
                        "service reply base_revision {} does not match pending revision {}",
                        reply.correlation.base_revision, pending.correlation.base_revision
                    ),
                    false,
                ));
            }
            if reply.correlation != pending.correlation {
                return Err(make_error(
                    ErrorCodeV1::ReplyMismatch,
                    Some(correlation),
                    FamilyFieldV1::ServiceReply,
                    "service reply correlation does not match pending service request",
                    false,
                ));
            }

            match reply.result {
                FamilyServiceResultV1::NamedRefusal { error } => {
                    error.validate()?;
                    if let Some(err_corr) = error.correlation {
                        if err_corr.session_id != self.session_id
                            || err_corr.document_id != self.document_id
                        {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "service refusal correlation belongs to another session or document",
                                false,
                            ));
                        }
                        if err_corr.document_revision != self.document_revision {
                            return Err(make_error(
                                ErrorCodeV1::StaleRevision,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "service refusal correlation revision is stale",
                                false,
                            ));
                        }
                    }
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
                FamilyServiceResultV1::ExplodeBlockResolved { exploded_groups } => {
                    let mut expected_operands = Vec::with_capacity(pending.instance_ids.len());
                    for &id in &pending.instance_ids {
                        let Some(fact) = self.document_objects.get(&id) else {
                            return Err(make_error(
                                ErrorCodeV1::MissingObject,
                                Some(correlation),
                                FamilyFieldV1::ServiceReply,
                                "pending instance missing from document_objects",
                                false,
                            ));
                        };
                        expected_operands.push(fact.operand);
                    }
                    let plan = PlanV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        expected_operands,
                        consume_ids: pending.instance_ids,
                        history_intent: HistoryIntentV1::ExistingSingleRecordOnApply,
                        family: FamilyPlanV1::ExplodeBlock {
                            all_blocks: pending.all_blocks,
                            group_output: pending.group_output,
                            ignored_non_instance_count: pending.ignored_non_instance_count,
                            status_message: ignored_message(pending.ignored_non_instance_count),
                            exploded_groups,
                        },
                    };
                    plan.validate()?;
                    self.phase = Phase::Closed;
                    Ok(StepV1 {
                        schema_version: SCHEMA_VERSION_V1,
                        correlation,
                        outcome: StepOutcomeV1::Ready { plan },
                    })
                }
            }
        }
    }

    fn default_actions() -> Vec<ActionV1> {
        vec![
            ActionV1::SetAllBlocks,
            ActionV1::SetGroupOutput,
            ActionV1::ConfirmSelection,
            ActionV1::Cancel,
        ]
    }

    fn ignored_message(ignored: usize) -> Option<String> {
        if ignored == 0 {
            None
        } else if ignored == 1 {
            Some("Ignored 1 non-block-instance object.".to_string())
        } else {
            Some(format!("Ignored {ignored} non-block-instance objects."))
        }
    }

    fn no_instances_message(ignored: usize) -> String {
        if ignored == 0 {
            "ExplodeBlock: no block instances selected.".to_string()
        } else if ignored == 1 {
            "ExplodeBlock: no block instances selected (ignored 1 non-instance object).".to_string()
        } else {
            format!(
                "ExplodeBlock: no block instances selected (ignored {ignored} non-instance objects)."
            )
        }
    }

    fn parse_toggle_option(word: &str, name: &str, current: bool) -> Option<bool> {
        if word.eq_ignore_ascii_case(name) {
            return Some(!current);
        }
        let (lhs, rhs) = word.split_once('=')?;
        if !lhs.trim().eq_ignore_ascii_case(name) {
            return None;
        }
        let val = rhs.trim();
        if val.eq_ignore_ascii_case("Yes") || val.eq_ignore_ascii_case("True") {
            Some(true)
        } else if val.eq_ignore_ascii_case("No") || val.eq_ignore_ascii_case("False") {
            Some(false)
        } else {
            None
        }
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

    fn validate_correlation(
        c: &CorrelationV1,
        err_corr: Option<CorrelationV1>,
    ) -> Result<(), ErrorV1> {
        if c.session_id == 0 || c.request_id == 0 || is_nil_id(c.document_id) {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                err_corr,
                FamilyFieldV1::Correlation,
                "correlation requires nonzero session_id, nonzero request_id, and non-nil document_id",
                false,
            ));
        }
        Ok(())
    }

    fn validate_point(
        p: Point3,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if p.iter().all(|v| v.is_finite()) {
            Ok(())
        } else {
            Err(make_error(
                ErrorCodeV1::NonFinite,
                corr,
                field,
                "point coordinates must be finite",
                false,
            ))
        }
    }

    fn validate_frame(frame: &CPlaneFrameV1, corr: Option<CorrelationV1>) -> Result<(), ErrorV1> {
        validate_point(frame.origin, corr, FamilyFieldV1::Frame)?;
        validate_point(frame.x_axis, corr, FamilyFieldV1::Frame)?;
        validate_point(frame.y_axis, corr, FamilyFieldV1::Frame)?;
        validate_point(frame.z_axis, corr, FamilyFieldV1::Frame)?;
        Ok(())
    }

    fn validate_affine_matrix(
        m: &TransformMatrixV1,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if !m.iter().all(|v| v.is_finite()) {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                corr,
                field,
                "transform matrix contains non-finite values",
                false,
            ));
        }
        if m[12] != 0.0 || m[13] != 0.0 || m[14] != 0.0 || m[15] != 1.0 {
            return Err(make_error(
                ErrorCodeV1::InvalidTransform,
                corr,
                field,
                "transform matrix bottom row must be [0, 0, 0, 1]",
                false,
            ));
        }
        let det = m[0] * (m[5] * m[10] - m[6] * m[9]) - m[1] * (m[4] * m[10] - m[6] * m[8])
            + m[2] * (m[4] * m[9] - m[5] * m[8]);
        if !det.is_finite() {
            return Err(make_error(
                ErrorCodeV1::NonFinite,
                corr,
                field,
                "transform determinant is non-finite",
                false,
            ));
        }
        if det.abs() <= SINGULAR_DET_THRESHOLD_V1 {
            return Err(make_error(
                ErrorCodeV1::InvalidTransform,
                corr,
                field,
                "transform linear part is singular",
                false,
            ));
        }
        Ok(())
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
                    "operand object_id must be non-nil",
                    false,
                ));
            }
            if op.component.is_some() {
                return Err(make_error(
                    ErrorCodeV1::UnsupportedRoute,
                    corr,
                    FamilyFieldV1::Operands,
                    "ExplodeBlock operates on top-level objects, not sub-object components",
                    false,
                ));
            }
        }
        Ok(())
    }

    fn count_operand_records(
        operands: &[OperandRefV1],
        corr: Option<CorrelationV1>,
    ) -> Result<usize, ErrorV1> {
        let components = operands.iter().filter(|op| op.component.is_some()).count();
        checked_sum(&[operands.len(), components], corr, FamilyFieldV1::Operands)
    }

    fn checked_sum(
        parts: &[usize],
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<usize, ErrorV1> {
        let mut total = 0usize;
        for &p in parts {
            total = total.checked_add(p).ok_or_else(|| {
                make_error(
                    ErrorCodeV1::LimitExceeded,
                    corr,
                    field,
                    "record count arithmetic overflow",
                    false,
                )
            })?;
        }
        Ok(total)
    }

    fn validate_text_field(
        text: &str,
        payload_bytes: &mut usize,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        let len = text.len();
        if len > MAX_TEXT_BYTES_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!("text field length {len} exceeds V1 limit {MAX_TEXT_BYTES_V1}"),
                false,
            ));
        }
        *payload_bytes = payload_bytes.checked_add(len).ok_or_else(|| {
            make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                "payload byte counter overflow",
                false,
            )
        })?;
        if *payload_bytes > MAX_PAYLOAD_BYTES_V1 {
            return Err(make_error(
                ErrorCodeV1::LimitExceeded,
                corr,
                field,
                format!("aggregate payload exceeds V1 limit {MAX_PAYLOAD_BYTES_V1}"),
                false,
            ));
        }
        Ok(())
    }

    fn validate_exploded_item(
        item: &ExplodedOutputItemV1,
        all_blocks: bool,
        corr: Option<CorrelationV1>,
        field: FamilyFieldV1,
    ) -> Result<(), ErrorV1> {
        if is_nil_id(item.source_member_id) {
            return Err(make_error(
                ErrorCodeV1::InvalidIdentity,
                corr,
                field,
                "exploded output item source_member_id must be non-nil",
                false,
            ));
        }
        validate_affine_matrix(&item.composed_transform, corr, FamilyFieldV1::Transform)?;
        match item.kind {
            ExplodedItemKindV1::PlainGeometry => {}
            ExplodedItemKindV1::NestedBlockInstance { block_def_id } => {
                if is_nil_id(block_def_id) {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        field,
                        "nested block_def_id must be non-nil",
                        false,
                    ));
                }
                if all_blocks {
                    return Err(make_error(
                        ErrorCodeV1::ReplyMismatch,
                        corr,
                        field,
                        "AllBlocks=Yes must explode all nested block instances down to plain objects",
                        false,
                    ));
                }
            }
        }
        if let Some(facts) = &item.geometry_facts {
            if facts.is_mesh {
                return Err(make_error(
                    ErrorCodeV1::MeshFallbackForbidden,
                    corr,
                    field,
                    "ExplodeBlock refuses mesh fallback for analytic or NURBS geometry",
                    false,
                ));
            }
            if let Some(vol) = facts.volume {
                if !vol.is_finite() || vol <= 0.0 {
                    return Err(make_error(
                        ErrorCodeV1::NonFinite,
                        corr,
                        field,
                        "exploded solid volume must be finite and positive",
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
        match value {
            EventValueV1::Parsed(parsed) => match parsed {
                ParsedInputV1::Enter
                | ParsedInputV1::Cancel
                | ParsedInputV1::Family(FamilyOptionActionV1::SetAllBlocks(_))
                | ParsedInputV1::Family(FamilyOptionActionV1::SetGroupOutput(_))
                | ParsedInputV1::Family(FamilyOptionActionV1::ConfirmSelection)
                | ParsedInputV1::Family(FamilyOptionActionV1::Cancel) => Ok(()),
                ParsedInputV1::Point(p) => validate_point(*p, corr, FamilyFieldV1::Input),
                ParsedInputV1::Scalar(v) => {
                    if v.is_finite() {
                        Ok(())
                    } else {
                        Err(make_error(
                            ErrorCodeV1::NonFinite,
                            corr,
                            FamilyFieldV1::Input,
                            "scalar must be finite",
                            false,
                        ))
                    }
                }
                ParsedInputV1::Text(text) => {
                    let mut payload = 0usize;
                    validate_text_field(text, &mut payload, corr, FamilyFieldV1::Input)
                }
                ParsedInputV1::Select(operands) => {
                    let count = count_operand_records(operands, corr)?;
                    if count > MAX_RECORDS_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Operands,
                            format!("select operands exceed V1 limit {MAX_RECORDS_V1}"),
                            false,
                        ));
                    }
                    validate_operands(operands, corr)
                }
                ParsedInputV1::Family(FamilyOptionActionV1::SelectIds(ids)) => {
                    if ids.len() > MAX_RECORDS_V1 {
                        return Err(make_error(
                            ErrorCodeV1::LimitExceeded,
                            corr,
                            FamilyFieldV1::Input,
                            format!("SelectIds count exceeds V1 limit {MAX_RECORDS_V1}"),
                            false,
                        ));
                    }
                    for &id in ids {
                        if is_nil_id(id) {
                            return Err(make_error(
                                ErrorCodeV1::InvalidIdentity,
                                corr,
                                FamilyFieldV1::Input,
                                "SelectIds entries must be non-nil",
                                false,
                            ));
                        }
                    }
                    Ok(())
                }
            },
            EventValueV1::ServiceReply(reply) => {
                if reply.schema_version != SCHEMA_VERSION_V1 {
                    return Err(make_error(
                        ErrorCodeV1::UnsupportedVersion,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        format!(
                            "unsupported ServiceReplyV1 schema_version {}; expected {}",
                            reply.schema_version, SCHEMA_VERSION_V1
                        ),
                        false,
                    ));
                }
                if reply.correlation.session_id == 0
                    || reply.correlation.service_request_id == 0
                    || is_nil_id(reply.correlation.document_id)
                {
                    return Err(make_error(
                        ErrorCodeV1::InvalidIdentity,
                        corr,
                        FamilyFieldV1::ServiceReply,
                        "service reply correlation requires nonzero session_id, service_request_id, and non-nil document_id",
                        false,
                    ));
                }
                match &reply.result {
                    FamilyServiceResultV1::NamedRefusal { error } => error.validate(),
                    FamilyServiceResultV1::ExplodeBlockResolved { exploded_groups } => {
                        if exploded_groups.len() > MAX_RECORDS_V1 {
                            return Err(make_error(
                                ErrorCodeV1::LimitExceeded,
                                corr,
                                FamilyFieldV1::ServiceReply,
                                format!(
                                    "service reply group count {} exceeds V1 record limit {MAX_RECORDS_V1}",
                                    exploded_groups.len()
                                ),
                                false,
                            ));
                        }
                        let mut total_items: usize = 0;
                        for g in exploded_groups {
                            if is_nil_id(g.source_instance_id) {
                                return Err(make_error(
                                    ErrorCodeV1::InvalidIdentity,
                                    corr,
                                    FamilyFieldV1::ServiceReply,
                                    "exploded group source_instance_id must be non-nil",
                                    false,
                                ));
                            }
                            if let Some(gid) = g.group_id {
                                if is_nil_id(gid) {
                                    return Err(make_error(
                                        ErrorCodeV1::InvalidIdentity,
                                        corr,
                                        FamilyFieldV1::ServiceReply,
                                        "exploded group group_id must be non-nil",
                                        false,
                                    ));
                                }
                            }
                            total_items =
                                total_items.checked_add(g.items.len()).ok_or_else(|| {
                                    make_error(
                                        ErrorCodeV1::LimitExceeded,
                                        corr,
                                        FamilyFieldV1::ServiceReply,
                                        "service reply item count overflow",
                                        false,
                                    )
                                })?;
                            if total_items > MAX_OUTPUT_INSTANCES_V1 {
                                return Err(make_error(
                                    ErrorCodeV1::LimitExceeded,
                                    corr,
                                    FamilyFieldV1::ServiceReply,
                                    "service reply exceeds output instance limit",
                                    false,
                                ));
                            }
                            let combined_records = exploded_groups
                                .len()
                                .checked_add(total_items)
                                .ok_or_else(|| {
                                make_error(
                                    ErrorCodeV1::LimitExceeded,
                                    corr,
                                    FamilyFieldV1::ServiceReply,
                                    "service reply record count overflow",
                                    false,
                                )
                            })?;
                            if combined_records > MAX_RECORDS_V1 {
                                return Err(make_error(
                                    ErrorCodeV1::LimitExceeded,
                                    corr,
                                    FamilyFieldV1::ServiceReply,
                                    format!(
                                        "service reply record count {combined_records} exceeds V1 limit {MAX_RECORDS_V1}"
                                    ),
                                    false,
                                ));
                            }
                            for item in &g.items {
                                validate_exploded_item(
                                    item,
                                    false,
                                    corr,
                                    FamilyFieldV1::ServiceReply,
                                )?;
                            }
                        }
                        Ok(())
                    }
                }
            }
        }
    }
}
